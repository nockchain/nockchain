use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use libp2p::request_response::ResponseChannel;
use libp2p::swarm::ConnectionId;
use libp2p::PeerId;
use nockapp::driver::PokeResult;
use nockapp::NockAppError;
use tokio::sync::{mpsc, Mutex};
use tracing::{debug, trace, warn};

use crate::driver::gen2::*;
use crate::driver::{
    record_local_peer_abuse, Libp2pWire, LocalPeerAbuseAddress, LocalPeerAbuseKind,
    LocalPeerAbuseSeverity, SwarmAction,
};
use crate::ip_block::PeerExclusions;
use crate::messages::{
    decode_request_item_message, request_slab_from_message, BatchErrorClass, BatchResultStatus,
    NockchainDataRequest, NockchainFact, NockchainRequest, NockchainResponse,
};
use crate::metrics::NockchainP2PMetrics;
use crate::p2p_state::{
    GossipBucketAdmission, InboundReplayAdmission, IpBucketAdmission, P2PState,
};
use crate::p2p_util::MultiaddrExt;
use crate::traffic_cop;

#[allow(clippy::too_many_arguments)]
pub(super) async fn handle_inbound_request(
    peer: PeerId,
    connection_id: ConnectionId,
    request_id: libp2p::request_response::InboundRequestId,
    request: NockchainRequest,
    channel: ResponseChannel<crate::behaviour::TransportResponse>,
    swarm_tx: mpsc::Sender<SwarmAction>,
    equix_builder: &mut equix::EquiXBuilder,
    local_peer_id: PeerId,
    traffic: traffic_cop::TrafficCop,
    metrics: Arc<NockchainP2PMetrics>,
    driver_state: Arc<Mutex<P2PState>>,
    req_res_limits: ReqResRuntimeLimits,
    peer_exclusions: PeerExclusions,
) -> Result<(), NockAppError> {
    match &request {
        NockchainRequest::BatchRequest { .. } => {
            let admission = driver_state.lock().await.admit_request_from_connection(
                connection_id, req_res_limits.ip_bucket_request_admission_limit,
            );
            match admission {
                IpBucketAdmission::Rejected {
                    bucket,
                    count,
                    limit,
                } => {
                    metrics.ip_bucket_request_rejected.increment();
                    metrics.requests_dropped.increment();
                    warn!(
                        peer = %peer,
                        bucket = %bucket,
                        count,
                        limit,
                        "Rejecting request because IP bucket request cap is exceeded"
                    );
                    record_local_peer_abuse(
                        &swarm_tx,
                        &driver_state,
                        &metrics,
                        &peer_exclusions,
                        peer,
                        LocalPeerAbuseAddress::Connection(connection_id),
                        LocalPeerAbuseKind::IpBucketRequestCap,
                        LocalPeerAbuseSeverity::Strong,
                        false,
                    )
                    .await?;
                    return Ok(());
                }
                IpBucketAdmission::UnknownConnection => {
                    metrics.requests_dropped.increment();
                    warn!(
                        peer = %peer,
                        connection_id = ?connection_id,
                        "Rejecting batch request from unknown connection before PoW verification"
                    );
                    return Ok(());
                }
                IpBucketAdmission::MissingIp => {
                    metrics.requests_dropped.increment();
                    warn!(
                        peer = %peer,
                        connection_id = ?connection_id,
                        "Rejecting batch request from connection without canonical IP before PoW verification"
                    );
                    return Ok(());
                }
                IpBucketAdmission::Admitted { .. } => {}
            }
        }
        NockchainRequest::AuthenticatedGossip { .. } => {}
    }

    if let NockchainRequest::BatchRequest { items, .. } = &request {
        metrics.gen2_batch_requests_received.increment();
        metrics.gen2_batch_items_received.fetch_add(items.len());
        debug!(
            peer = %peer,
            item_count = items.len(),
            "Nous req-res inbound gen2 batch received"
        );
        if let Err(err) = validate_batch_request_items(items) {
            record_batch_rejection(&metrics, BatchRejectReason::Malformed);
            warn!(
                peer = %peer,
                reject_reason = "malformed",
                error = %err,
                "Rejecting malformed batch request"
            );
            record_local_peer_abuse(
                &swarm_tx,
                &driver_state,
                &metrics,
                &peer_exclusions,
                peer,
                LocalPeerAbuseAddress::Connection(connection_id),
                LocalPeerAbuseKind::InboundAdmissionRejected,
                LocalPeerAbuseSeverity::Weak,
                false,
            )
            .await?;
            return Ok(());
        }
        if let Err(violation) = validate_batch_request_top_level_limits(items, req_res_limits) {
            match violation {
                BatchTopLevelLimitViolation::TooManyItems {
                    item_count,
                    max_items,
                } => {
                    record_batch_rejection(&metrics, BatchRejectReason::TooManyItems);
                    warn!(
                        peer = %peer,
                        generation = "gen2",
                        reject_reason = "too_many_items",
                        item_count,
                        configured_cap = max_items,
                        "Rejecting over-limit batch request before execution"
                    );
                }
                BatchTopLevelLimitViolation::TooManyBytes {
                    payload_bytes,
                    max_bytes,
                } => {
                    record_batch_rejection(&metrics, BatchRejectReason::TooManyBytes);
                    warn!(
                        peer = %peer,
                        generation = "gen2",
                        reject_reason = "too_many_bytes",
                        item_count = items.len(),
                        observed_bytes = payload_bytes,
                        configured_cap = max_bytes,
                        "Rejecting over-limit batch request before execution"
                    );
                }
            }
            record_local_peer_abuse(
                &swarm_tx,
                &driver_state,
                &metrics,
                &peer_exclusions,
                peer,
                LocalPeerAbuseAddress::Connection(connection_id),
                LocalPeerAbuseKind::InboundAdmissionRejected,
                LocalPeerAbuseSeverity::Weak,
                false,
            )
            .await?;
            return Ok(());
        }
    }

    match &request {
        NockchainRequest::BatchRequest { .. } => {}
        NockchainRequest::AuthenticatedGossip { .. } => {
            let admission = driver_state.lock().await.admit_gossip_from_connection(
                connection_id, req_res_limits.gossip_bucket_capacity,
                req_res_limits.gossip_bucket_refill_per_second,
            );
            match admission {
                GossipBucketAdmission::Rejected { bucket } => {
                    metrics.gossip_ip_bucket_rejected.increment();
                    metrics.gossip_dropped.increment();
                    warn!(
                        peer = %peer,
                        bucket = %bucket,
                        "Rejecting gossip before PoW verification because IP bucket is over budget"
                    );
                    record_local_peer_abuse(
                        &swarm_tx,
                        &driver_state,
                        &metrics,
                        &peer_exclusions,
                        peer,
                        LocalPeerAbuseAddress::Connection(connection_id),
                        LocalPeerAbuseKind::GossipBucketCap,
                        LocalPeerAbuseSeverity::Strong,
                        false,
                    )
                    .await?;
                    return Ok(());
                }
                GossipBucketAdmission::UnknownConnection => {
                    metrics.gossip_dropped.increment();
                    warn!(
                        peer = %peer,
                        connection_id = ?connection_id,
                        "Rejecting gossip from unknown connection before PoW verification"
                    );
                    return Ok(());
                }
                GossipBucketAdmission::MissingIp => {
                    metrics.gossip_dropped.increment();
                    warn!(
                        peer = %peer,
                        connection_id = ?connection_id,
                        "Rejecting gossip from connection without canonical IP before PoW verification"
                    );
                    return Ok(());
                }
                GossipBucketAdmission::Admitted { .. } => {}
            }
        }
    }

    let replay_key = request.replay_key()?;
    if let Some(replay_key) = replay_key {
        if driver_state
            .lock()
            .await
            .has_inbound_replay(peer, replay_key, req_res_limits.request_replay_cache_ttl)
        {
            metrics.request_replay_rejected.increment();
            metrics.requests_dropped.increment();
            warn!(
                peer = %peer,
                replay_kind = ?replay_key.kind,
                nonce = replay_key.nonce,
                "Rejecting inbound request replay before PoW verification"
            );
            return Ok(());
        }
    }

    let Ok(()) = request.verify_pow(equix_builder, &local_peer_id, &peer) else {
        warn!("bad libp2p powork from {peer}, blocking!");
        record_local_peer_abuse(
            &swarm_tx,
            &driver_state,
            &metrics,
            &peer_exclusions,
            peer,
            LocalPeerAbuseAddress::Connection(connection_id),
            LocalPeerAbuseKind::BadRequestPow,
            LocalPeerAbuseSeverity::Strong,
            true,
        )
        .await?;
        return Ok(());
    };
    trace!("handle_request_response: powork verified");
    if let Some(replay_key) = replay_key {
        let replay_admission = driver_state.lock().await.admit_inbound_replay_key(
            peer, replay_key, req_res_limits.request_replay_cache_ttl,
            req_res_limits.request_replay_cache_max_per_peer,
        );
        if replay_admission == InboundReplayAdmission::Replayed {
            metrics.request_replay_rejected.increment();
            metrics.requests_dropped.increment();
            warn!(
                peer = %peer,
                replay_kind = ?replay_key.kind,
                nonce = replay_key.nonce,
                "Rejecting inbound request replay after PoW verification"
            );
            return Ok(());
        }
    }
    if matches!(&request, NockchainRequest::AuthenticatedGossip { .. }) {
        metrics.authenticated_gossip_verified.increment();
    }
    let addr = {
        driver_state
            .lock()
            .await
            .connection_or_recent_address(connection_id)
    };
    let endpoint = addr.as_ref().and_then(crate::p2p_util::quic_socket_addr);
    if let Some(addr) = addr {
        let addr_str = addr.to_string();
        debug!("Request received from peer at address {addr_str} with id {peer}");
        if let Some(ip) = addr.canonical_ip_addr() {
            let threshold_exceeded = driver_state
                .lock()
                .await
                .requested(ip, req_res_limits.request_high_threshold);
            if let Some(count) = threshold_exceeded {
                trace!("IP address {ip} exceeded the request-per-interval threshold with {count} requests");
            }
        }
    } else {
        trace!("Request received but connection not tracked. Please inform the developers.");
    }
    let admitted = {
        let mut state_guard = driver_state.lock().await;
        state_guard.try_admit_inbound_req_res(peer, req_res_limits.gen2_max_inflight_per_peer)
    };
    if !admitted {
        if matches!(&request, NockchainRequest::BatchRequest { .. }) {
            record_batch_rejection(&metrics, BatchRejectReason::Backpressure);
        }
        warn!(
            peer = %peer,
            decision = queue_saturation_decision(QueueSaturationPath::InflightAdmission),
            saturation_path = queue_saturation_path(QueueSaturationPath::InflightAdmission),
            reject_reason = "inflight_backpressure",
            max_inflight = req_res_limits.gen2_max_inflight_per_peer,
            "Rejecting request before execution because peer inflight cap is full"
        );
        metrics.requests_dropped.increment();
        record_local_peer_abuse(
            &swarm_tx,
            &driver_state,
            &metrics,
            &peer_exclusions,
            peer,
            LocalPeerAbuseAddress::Connection(connection_id),
            LocalPeerAbuseKind::InboundAdmissionRejected,
            LocalPeerAbuseSeverity::Weak,
            false,
        )
        .await?;
        return Ok(());
    }
    debug!(monotonic_us = traffic_cop::observation_time_us(), peer = %peer,
        request_id = %request_id, connection_id = ?connection_id, endpoint = ?endpoint,
        nonce = match &request {
            NockchainRequest::BatchRequest { nonce, .. }
            | NockchainRequest::AuthenticatedGossip { nonce, .. } => *nonce,
        },
        "Nous req-res inbound request admitted");

    let driver_state_for_release = Arc::clone(&driver_state);
    let request_result: Result<(), NockAppError> = async move {
        match request {
            NockchainRequest::AuthenticatedGossip { message, .. } => {
                trace!("handle_request_response: Gossip received");
                let request_slab = request_slab_from_message(&message)?;
                trace!("handle_request_response: Gossip noun parsed");
                let driver_state_for_poke = driver_state.clone();
                let metrics_for_poke = metrics.clone();

                let send_response: tokio::task::JoinHandle<Result<(), NockAppError>> =
                    tokio::spawn(async move {
                        let response = NockchainResponse::Ack { acked: true };
                        swarm_tx
                            .send(SwarmAction::SendResponse { channel, response })
                            .await
                            .map_err(|_| {
                                NockAppError::OtherError(String::from(
                                    "Failed to send SwarmAction response",
                                ))
                            })?;
                        Ok(())
                    });

                let poke_kernel = tokio::task::spawn(async move {
                    let mut gossip = NockchainFact::from_owned_noun_slab(request_slab)?;
                    let state_arc = driver_state_for_poke;
                    let track_state_arc = state_arc.clone();
                    // Kernel effects can be dispatched before the poke Ack is
                    // observed. Keep the source hint before the poke, but do
                    // not count it as an accepted block receipt.
                    if let NockchainFact::HeardBlock(block_id, _) = &gossip {
                        track_state_arc
                            .lock()
                            .await
                            .record_block_echo_source(peer, block_id);
                    }
                    let metrics_arc = metrics_for_poke.clone();
                    let response_gate = ResponseProcessingGate::from(&gossip);
                    let response_gate_for_enable = response_gate.clone();
                    let processing_started = Arc::new(AtomicBool::new(false));
                    let processing_started_for_enable = Arc::clone(&processing_started);
                    let heard_block_tx_ids = match &gossip {
                        NockchainFact::HeardBlock(_, fact_poke) => {
                            match heard_block_tx_ids_from_fact_poke(fact_poke) {
                                Ok(tx_ids) => Some(tx_ids),
                                Err(err) => {
                                    warn!(
                                        peer = %peer,
                                        error = ?err,
                                        "failed to extract tx source hints from heard-block gossip"
                                    );
                                    None
                                }
                            }
                        }
                        _ => None,
                    };
                    if matches!(&gossip, NockchainFact::HeardElders(..)) {
                        warn!("Heard elders over gossip, should not happen!");
                    }
                    let enable_fut: Pin<Box<dyn Future<Output = bool> + Send>> =
                        Box::pin(async move {
                            let mut state_guard = state_arc.lock().await;
                            let should_process = should_process_response(
                                &response_gate_for_enable,
                                &mut state_guard,
                                &metrics_arc,
                                false,
                            );
                            if should_process {
                                processing_started_for_enable.store(true, Ordering::Relaxed);
                            }
                            should_process
                        });

                    let wire = Libp2pWire::Gossip(peer);

                    trace!(
                        wire = ?wire,
                        response = %response_fact_trace_summary(&gossip),
                        "Poking kernel with gossip fact"
                    );

                    if let Some((block_id, height)) = future_heard_block_details(&gossip)? {
                        let mut state_guard = track_state_arc.lock().await;
                        let frontier = state_guard.first_negative;
                        if height > frontier {
                            let inserted =
                                state_guard.defer_heard_block(peer, height, block_id.clone(), gossip);
                            drop(state_guard);
                            let tx_hint_count = if let Some(tx_ids) = heard_block_tx_ids.as_ref() {
                                track_future_heard_block_tx_hints(peer, tx_ids, &track_state_arc)
                                    .await?
                            } else {
                                0
                            };
                            trace!(
                                peer = %peer,
                                block_id = %block_id,
                                height,
                                frontier,
                                inserted,
                                tx_hint_count,
                                "Deferred future heard-block gossip before kernel poke"
                            );
                            return Ok(());
                        }
                    }

                    let poke = super::routing::take_immediate_poke(&mut gossip);
                    let (timing, timing_rx) = tokio::sync::oneshot::channel();
                    let poke_result = traffic
                        .poke_high_priority(
                            traffic_cop::HighPriorityWire::Peer(wire),
                            poke,
                            enable_fut,
                            Some(timing),
                        )
                        .await;
                    // Timing channel drop is not a task-level error;
                    // the traffic cop may have gated this gossip and
                    // returned Nack without recording timing.
                    let elapsed = match timing_rx.await {
                        Ok(elapsed) => elapsed,
                        Err(err) => {
                            trace!(
                                peer = %peer,
                                error = ?err,
                                "Gossip poke timing channel dropped before completion"
                            );
                            Duration::from_nanos(0)
                        }
                    };
                    match gossip {
                        NockchainFact::HeardBlock(_, _) => {
                            metrics.heard_block_poke_time.add_timing(&elapsed);
                        }
                        NockchainFact::HeardTx(_, _) => {
                            metrics.heard_tx_poke_time.add_timing(&elapsed);
                        }
                        _ => {}
                    }
                    match poke_result {
                        Ok(PokeResult::Ack) => {
                            // Release the processing claim on ack, matching
                            // the req-res routing path. The kernel acks
                            // gossip without emitting `%seen` whenever it
                            // discards the item (missing-parent blocks
                            // during a fork race, txs whose inputs are not
                            // in the heaviest balance). Holding the claim
                            // past the ack gates every future delivery of
                            // the same item and freezes the catch-up
                            // frontier (livenet wedge, 2026-06-11). Seen
                            // dedupe stays driven by `%seen` effects only.
                            if processing_started.load(Ordering::Relaxed) {
                                cancel_response_processing_gate(&track_state_arc, &response_gate)
                                    .await;
                            }
                            match gossip {
                                NockchainFact::HeardBlock(..) => {
                                    metrics.gossip_acked_heard_block.increment();
                                }
                                NockchainFact::HeardTx(..) => {
                                    metrics.gossip_acked_heard_tx.increment();
                                }
                                NockchainFact::HeardElders(..) => {
                                    metrics.gossip_acked_heard_elders.increment();
                                }
                            }
                            if let Some(tx_ids) = heard_block_tx_ids {
                                track_state_arc
                                    .lock()
                                    .await
                                    .track_tx_ids_and_peer(tx_ids, peer);
                            }
                            Ok(())
                        }
                        Ok(PokeResult::Nack) => {
                            if processing_started.load(Ordering::Relaxed) {
                                cancel_response_processing_gate(&track_state_arc, &response_gate)
                                    .await;
                            }
                            match gossip {
                                NockchainFact::HeardBlock(height, _) => {
                                    debug!(
                                        "Poke gossip nacked for heard-block at height: {:?}",
                                        height
                                    );
                                    metrics.gossip_nacked_heard_block.increment();
                                }
                                NockchainFact::HeardTx(id, _) => {
                                    debug!("Poke gossip nacked for heard-tx id: {:?}", id);
                                    metrics.gossip_nacked_heard_tx.increment();
                                }
                                NockchainFact::HeardElders(oldest, block_ids, _) => {
                                    debug!(
                                        "Poke heard-elders nacked for block height {:?} with ancestors {:?}",
                                        oldest, block_ids
                                    );
                                    metrics.gossip_nacked_heard_elders.increment();
                                }
                            };
                            trace!("handle_request_response: gossip poke nacked");
                            Ok(())
                        }
                        Err(NockAppError::MPSCFullError(act)) => {
                            if processing_started.load(Ordering::Relaxed) {
                                cancel_response_processing_gate(&track_state_arc, &response_gate)
                                    .await;
                            }
                            metrics.gossip_dropped.increment();
                            trace!(
                                decision =
                                    queue_saturation_decision(QueueSaturationPath::GossipRoute),
                                saturation_path =
                                    queue_saturation_path(QueueSaturationPath::GossipRoute),
                                "handle_request_response: gossip poke dropped due to backpressure"
                            );
                            Err(NockAppError::MPSCFullError(act))
                        }
                        Err(err) => {
                            if processing_started.load(Ordering::Relaxed) {
                                cancel_response_processing_gate(&track_state_arc, &response_gate)
                                    .await;
                            }
                            match gossip {
                                NockchainFact::HeardBlock(height, _) => {
                                    debug!(
                                        "Poke gossip erred for heard-block at height: {:?}",
                                        height
                                    );
                                    metrics.gossip_erred_heard_block.increment();
                                }
                                NockchainFact::HeardTx(id, _) => {
                                    debug!("Poke gossip erred for heard-tx id: {:?}", id);
                                    metrics.gossip_erred_heard_tx.increment();
                                }
                                NockchainFact::HeardElders(oldest, block_ids, _) => {
                                    debug!(
                                        "Poke heard-elders erred for block height {:?} with ancestors {:?}",
                                        oldest, block_ids
                                    );
                                    metrics.gossip_erred_heard_elders.increment();
                                }
                            };
                            trace!("handle_request_response: Poke errored");
                            Err(err)
                        }
                    }?;
                    trace!("handle_request_response: Poke successful");
                    Ok(())
                });
                send_response.await??;
                poke_kernel.await?
            }
            NockchainRequest::BatchRequest { nonce, items, .. } => {
                trace!(
                    peer = %peer,
                    item_count = items.len(),
                    nonce,
                    "handle_request_response: BatchRequest received"
                );
                // Decode each BatchRequestItem once and hand the decoded
                // request directly from estimation into execution.
                let decoded_cache: Arc<
                    std::sync::Mutex<Option<(u32, Result<NockchainDataRequest, BatchErrorClass>)>>,
                > = Arc::new(std::sync::Mutex::new(None));
                let results = execute_batch_request_items(
                    &items,
                    req_res_limits.gen2_batch_max_bytes,
                    |item| {
                        let driver_state = driver_state.clone();
                        let decoded_cache = Arc::clone(&decoded_cache);
                        let item_id = item.item_id;
                        let decoded = if batch_request_item_too_large(item, req_res_limits) {
                            warn!(
                                peer = %peer,
                                generation = "gen2",
                                item_id,
                                observed_bytes = item.message.len(),
                                configured_cap = req_res_limits.gen2_item_max_bytes,
                                "Batch request item exceeded per-item byte limit"
                            );
                            Err(BatchErrorClass::TooLarge)
                        } else {
                            match decode_request_item_message(&item.message) {
                                Ok(req) => Ok(req),
                                Err(err) => {
                                    debug!(
                                        peer = %peer,
                                        item_id,
                                        error = %err,
                                        "Batch request item failed to decode"
                                    );
                                    Err(BatchErrorClass::Decode)
                                }
                            }
                        };
                        async move {
                            let (estimate, decoded) = match decoded {
                                Ok(req) => {
                                    let (est, req) = estimate_decoded_request_item_response(
                                        req,
                                        req_res_limits,
                                        &driver_state,
                                    )
                                    .await?;
                                    (Some(est), Ok(req))
                                }
                                Err(err) => (None, Err(err)),
                            };
                            *decoded_cache
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner()) =
                                Some((item_id, decoded));
                            Ok(estimate)
                        }
                    },
                    |item| {
                        let traffic = traffic.clone();
                        let metrics = metrics.clone();
                        let driver_state = driver_state.clone();
                        let decoded_cache = Arc::clone(&decoded_cache);
                        let item_id = item.item_id;
                        let item_clone = item.clone();
                        async move {
                            let cached = decoded_cache
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner())
                                .take();
                            let decoded = match cached {
                                Some((cached_id, res)) if cached_id == item_id => res,
                                _ => {
                                    if batch_request_item_too_large(&item_clone, req_res_limits) {
                                        Err(BatchErrorClass::TooLarge)
                                    } else {
                                        decode_request_item_message(&item_clone.message)
                                            .map_err(|_| BatchErrorClass::Decode)
                                    }
                                }
                            };
                            match decoded {
                                Ok(data_request) => {
                                    execute_decoded_batch_request_item(
                                        peer,
                                        item_id,
                                        data_request,
                                        req_res_limits,
                                        &traffic,
                                        &metrics,
                                        &driver_state,
                                    )
                                    .await
                                }
                                Err(err_class) => BatchItemExecutionOutcome::Failed(err_class),
                            }
                        }
                    },
                )
                .await?;
                record_batch_result_item_errors(&metrics, &results);
                let response_bytes = batch_result_encoded_bytes(&results)?;
                let result_items = results
                    .iter()
                    .filter(|result| result.status == BatchResultStatus::Result)
                    .count();
                let not_found_items = results
                    .iter()
                    .filter(|result| result.status == BatchResultStatus::NotFound)
                    .count();
                let backpressure_items = results
                    .iter()
                    .filter(|result| matches!(result.error, Some(BatchErrorClass::Backpressure)))
                    .count();
                let too_large_items = results
                    .iter()
                    .filter(|result| matches!(result.error, Some(BatchErrorClass::TooLarge)))
                    .count();
                let response_cap_bytes = req_res_limits.gen2_batch_max_bytes;
                let cap_utilization_ratio = if response_cap_bytes == 0 {
                    0.0
                } else {
                    response_bytes as f64 / response_cap_bytes as f64
                };
                debug!(
                    peer = %peer,
                    request_items = items.len(),
                    result_items,
                    not_found_items,
                    backpressure_items,
                    too_large_items,
                    response_bytes,
                    response_cap_bytes,
                    cap_utilization_ratio,
                    "Nous req-res inbound gen2 batch response prepared"
                );
                let response = NockchainResponse::BatchResult { results };
                response.validate()?;
                swarm_tx
                    .send(SwarmAction::SendResponse { channel, response })
                    .await
                    .map_err(|_| {
                        NockAppError::OtherError(String::from("Failed to send SwarmAction response"))
                    })
            }
        }
    }
    .await;

    driver_state_for_release
        .lock()
        .await
        .release_inbound_req_res(peer);
    request_result?;

    Ok(())
}
