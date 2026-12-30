use rand::{rng, Rng};

use super::*;
use crate::messages::{block_by_height_message, BatchErrorClass};

mod batch;
mod frontier;
mod inbound;
mod outbound;
mod request_exec;
mod responses;
mod routing;

pub(crate) use batch::*;
#[cfg(test)]
pub(crate) use frontier::flush_ready_deferred_heard_blocks;
pub(crate) use frontier::{
    collect_tip5_zset_strings, future_heard_block_details, heard_block_height_from_fact_poke,
    heard_block_tx_ids_from_fact_poke, run_deferred_worker, track_future_heard_block_tx_hints,
};
use inbound::handle_inbound_request;
pub(super) use outbound::handle_outbound_response;
pub(super) use request_exec::execute_request_item;
pub(crate) use responses::{
    batch_request_item_ids, missing_batch_result_item_ids, response_envelope_from_result_message,
    response_fact_trace_summary, validate_response_envelope_for_request,
};
#[cfg(test)]
pub(crate) use responses::{
    decode_response_envelope_for_request, response_fact_from_envelope,
    response_fact_from_result_message,
};
pub(crate) use routing::{
    cancel_response_processing_gate, route_response_fact_with_dispatcher,
    route_response_fact_with_source_with_dispatcher, should_process_response,
    ResponseProcessingGate,
};
#[cfg(test)]
pub(crate) use routing::{checkpoint_route_trace, route_response_fact};

pub(super) async fn outbound_request_message_estimated_response_bytes(
    message: &[u8],
    limits: ReqResRuntimeLimits,
    driver_state: &Arc<Mutex<P2PState>>,
) -> usize {
    let Ok(data_request) = decode_request_item_message(message) else {
        return limits.gen2_item_max_bytes;
    };
    let fallback_message_bytes = response_estimate_fallback_message_bytes(limits);

    let state_guard = driver_state.lock().await;
    state_guard
        .estimated_response_message_bytes(&data_request, fallback_message_bytes)
        .0
}

pub(super) fn take_pending_batch_request(
    pending_gen2_batches: &mut BTreeMap<PeerId, PendingGen2Batch>,
    peer_id: PeerId,
    local_peer_id: &PeerId,
    equix_builder: &mut equix::EquiXBuilder,
) -> Result<Option<OutboundRequestContext>, NockAppError> {
    let Some(pending_batch) = pending_gen2_batches.get_mut(&peer_id) else {
        return Ok(None);
    };
    if pending_batch.is_empty() {
        pending_gen2_batches.remove(&peer_id);
        return Ok(None);
    }

    let items = pending_batch.take_items();
    pending_gen2_batches.remove(&peer_id);
    let request =
        NockchainRequest::new_batch_request(equix_builder, local_peer_id, &peer_id, items)?;
    Ok(Some(OutboundRequestContext::new(peer_id, request)))
}
pub(super) async fn send_outbound_request_now(
    swarm: &mut Swarm<NockchainBehaviour>,
    driver_state: &Arc<Mutex<P2PState>>,
    metrics: &NockchainP2PMetrics,
    mut request_context: OutboundRequestContext,
) {
    let peer_id = request_context.peer_id;
    let prefetch_range = request_context.prefetch_range();
    let is_prefetch = prefetch_range.is_some();
    if is_prefetch {
        let Some(endpoints) = swarm.behaviour().recovery.request_endpoints(&peer_id) else {
            debug!(monotonic_us = traffic_cop::observation_time_us(), peer = %peer_id,
                "Prefetch endpoints awaiting numeric resolution");
            return;
        };
        let state = driver_state.lock().await;
        if state.inflight_prefetch_count_for_peer(&peer_id) >= state.prefetch_inflight_limit() {
            debug!(monotonic_us = traffic_cop::observation_time_us(), peer = %peer_id,
                peer_inflight = state.inflight_prefetch_count_for_peer(&peer_id),
                limit = state.prefetch_inflight_limit(), "Prefetch peer inflight limit reached");
            return;
        }
        if let Some((connection, budget)) =
            state.prefetch_throttle(&peer_id, endpoints.iter().copied())
        {
            debug!(monotonic_us = traffic_cop::observation_time_us(), peer = %peer_id,
                connection_id = ?connection.connection_id, endpoint = %budget.endpoint,
                bucket = %budget.bucket, peer_window_bytes = budget.peer_window_bytes,
                bucket_window_bytes = budget.bucket_window_bytes, peer_inflight = budget.peer_inflight,
                peer_cap_bytes = state.prefetch_bandwidth_cap_per_peer_bytes_per_min(),
                bucket_cap_bytes = state.prefetch_bucket_bandwidth_cap(),
                "Prefetch peer bandwidth window exhausted");
            return;
        }
        drop(state);
        request_context.request_endpoints = endpoints;
    } else {
        request_context.request_endpoints = swarm
            .behaviour()
            .recovery
            .numeric_request_endpoints(&peer_id);
    }
    request_context.issued_prefetch_range = Some(prefetch_range);
    let request = request_context.request.clone();
    if let Some(item_count) = batch_request_item_count(&request_context.request) {
        metrics.gen2_batch_requests_sent.increment();
        metrics.gen2_batch_items_sent.fetch_add(item_count);
    }
    if matches!(
        &request_context.request,
        NockchainRequest::AuthenticatedGossip { .. }
    ) {
        metrics.authenticated_gossip_sent.increment();
    }
    let batch_payload_bytes = match &request_context.request {
        NockchainRequest::BatchRequest { items, .. } => batch_request_payload_bytes(items).ok(),
        _ => None,
    };
    let request_id = swarm
        .behaviour_mut()
        .request_response
        .send_request(&peer_id, request);
    debug!(
        monotonic_us = traffic_cop::observation_time_us(),
        is_prefetch,
        candidate_connections = ?request_context.request_endpoints,
        peer = %peer_id,
        request_id = %request_id,
        request_shape = outbound_request_shape(&request_context.request),
        request_keys = %outbound_request_keys_csv(&request_context.request),
        request_block_heights = %outbound_request_block_heights_csv(&request_context.request),
        batch_items = batch_request_item_count(&request_context.request),
        batch_payload_bytes,
        retry_count = request_context.retry_count,
        "Nous req-res outbound request sent"
    );
    if tracing::enabled!(tracing::Level::DEBUG) {
        if let NockchainRequest::AuthenticatedGossip { message, .. } = &request_context.request {
            if tracing::Span::current()
                .metadata()
                .is_some_and(|meta| meta.name() == "gossip_payload")
            {
                debug!(
                    monotonic_us = traffic_cop::observation_time_us(),
                    destination_peer = %peer_id,
                    request_id = %request_id,
                    message_bytes = message.len(),
                    candidate_connections = ?request_context.request_endpoints,
                    "Gossip payload sent"
                );
            }
        }
    }
    driver_state
        .lock()
        .await
        .record_outbound_request(request_id, request_context);
}

pub(super) async fn queue_retry_requests_with_dispatcher(
    swarm_actions: &mut SwarmActionDispatcher<'_>,
    metrics: &NockchainP2PMetrics,
    requests: Vec<OutboundRequestContext>,
    delay: Duration,
) -> Result<(), NockAppError> {
    if requests.is_empty() {
        return Ok(());
    }
    metrics
        .req_res_retry_scheduled_total
        .fetch_add(requests.len());
    swarm_actions
        .dispatch(SwarmAction::RetryRequests { requests, delay })
        .await
        .map_err(|_| NockAppError::OtherError(String::from("Failed to schedule retry requests")))
}

#[cfg(test)]
pub(super) async fn queue_retry_requests(
    swarm_tx: &mpsc::Sender<SwarmAction>,
    metrics: &NockchainP2PMetrics,
    requests: Vec<OutboundRequestContext>,
    delay: Duration,
) -> Result<(), NockAppError> {
    let mut swarm_actions = SwarmActionDispatcher::Channel(swarm_tx);
    queue_retry_requests_with_dispatcher(&mut swarm_actions, metrics, requests, delay).await
}
pub(super) async fn handle_outbound_request_failure_with_dispatcher(
    swarm_actions: &mut SwarmActionDispatcher<'_>,
    driver_state: Arc<Mutex<P2PState>>,
    metrics: Arc<NockchainP2PMetrics>,
    local_peer_id: PeerId,
    equix_builder: &mut equix::EquiXBuilder,
    peer_exclusions: PeerExclusions,
    peer: PeerId,
    request_id: request_response::OutboundRequestId,
    error: request_response::OutboundFailure,
) {
    let request_context = driver_state
        .lock()
        .await
        .remove_outbound_request(request_id);
    let local_resource_limit = is_local_resource_limit_error(&error);
    if !local_resource_limit {
        driver_state.lock().await.record_request_failure(peer);
    }
    // Only an elders request failure releases the elders slot.
    let failed_elders_request = request_context.as_ref().is_some_and(|context| {
        matches!(&context.request, NockchainRequest::BatchRequest { items, .. }
        if items.iter().any(|item| matches!(
            decode_request_item_message(&item.message),
            Ok(NockchainDataRequest::EldersById(..))
        )))
    });
    if failed_elders_request {
        driver_state.lock().await.clear_elders_inflight(&peer);
    }
    if !local_resource_limit && peer_exclusions.record_peer_request_failure(peer) {
        metrics.request_peer_cooldowns_created.increment();
    }
    let timed_out = matches!(&error, request_response::OutboundFailure::Timeout);
    let malformed_response = matches!(
        &error,
        request_response::OutboundFailure::Io(io_err)
            if matches!(
                io_err.kind(),
                std::io::ErrorKind::InvalidData | std::io::ErrorKind::Unsupported
            )
    );
    let transient_failure = transient_outbound_failure(&error);
    let exhausted_transient_retry = transient_failure
        && request_context
            .as_ref()
            .is_some_and(|context| context.retry_count >= GEN2_RETRY_MAX_ATTEMPTS);
    let mut skip_transient_retry = false;
    let mut retry_item_filter = None;

    if timed_out || exhausted_transient_retry || malformed_response {
        if let Some(request_context) = request_context.as_ref() {
            match &request_context.request {
                NockchainRequest::BatchRequest { items, .. } => {
                    let mut retry_item_ids = BTreeSet::new();
                    for item in items {
                        let Some((height, request_message)) =
                            block_range_singleton_fallback_message(&item.message).or_else(|| {
                                block_height_from_request_message(&item.message)
                                    .map(|height| (height, item.message.clone()))
                            })
                        else {
                            if request_message_block_range_start(&item.message).is_none() {
                                retry_item_ids.insert(item.item_id);
                            }
                            continue;
                        };
                        match queue_block_height_retry_to_alternate_peer_with_dispatcher(
                            swarm_actions, &driver_state, &peer_exclusions, height, request_message,
                        )
                        .await
                        {
                            Ok(true) => {}
                            Ok(false) => {
                                if request_message_block_range_start(&item.message).is_none() {
                                    retry_item_ids.insert(item.item_id);
                                }
                            }
                            Err(err) => {
                                warn!(
                                    peer = %peer,
                                    request_id = %request_id,
                                    item_id = item.item_id,
                                    height,
                                    error = %err,
                                    "Failed to queue alternate peer retry after batch block-by-height failure"
                                );
                                retry_item_ids.insert(item.item_id);
                            }
                        }
                    }
                    if items.is_empty() || retry_item_ids.len() == items.len() {
                        retry_item_filter = None;
                    } else {
                        retry_item_filter = Some(retry_item_ids);
                        if retry_item_filter.as_ref().is_some_and(BTreeSet::is_empty) {
                            skip_transient_retry = true;
                        }
                    }
                }
                NockchainRequest::AuthenticatedGossip { .. } => {}
            }
        }
    }

    if transient_failure && !skip_transient_retry {
        if let Some(request_context) = request_context.as_ref() {
            match build_retry_request_contexts(
                request_context,
                &local_peer_id,
                equix_builder,
                retry_item_filter.as_ref(),
            ) {
                Ok(retry_requests) if !retry_requests.is_empty() => {
                    let delay = retry_delay_for_attempt(retry_requests[0].retry_count);
                    if let Err(err) = queue_retry_requests_with_dispatcher(
                        swarm_actions,
                        metrics.as_ref(),
                        retry_requests,
                        delay,
                    )
                    .await
                    {
                        warn!(
                            peer = %peer,
                            request_id = %request_id,
                            error = %err,
                            "Failed to schedule transient req-res retry"
                        );
                    }
                }
                Ok(_) => {}
                Err(err) => {
                    warn!(
                        peer = %peer,
                        request_id = %request_id,
                        error = %err,
                        "Failed to build transient req-res retry request"
                    );
                }
            }
        }
    }

    if let Some(request_context) = request_context.as_ref() {
        driver_state.lock().await.record_outbound_failure(
            request_context,
            timed_out,
            request_context.logical_request_count().unwrap_or(0),
        );
    }

    log_outbound_failure(peer, request_id, error, request_context.as_ref(), metrics);
    driver_state
        .lock()
        .await
        .retire_disconnected_peer_session(&peer);
}

pub(crate) async fn handle_outbound_request_failure(
    swarm_tx: &mpsc::Sender<SwarmAction>,
    driver_state: Arc<Mutex<P2PState>>,
    metrics: Arc<NockchainP2PMetrics>,
    local_peer_id: PeerId,
    equix_builder: &mut equix::EquiXBuilder,
    peer_exclusions: PeerExclusions,
    peer: PeerId,
    request_id: request_response::OutboundRequestId,
    error: request_response::OutboundFailure,
) {
    let mut swarm_actions = SwarmActionDispatcher::Channel(swarm_tx);
    handle_outbound_request_failure_with_dispatcher(
        &mut swarm_actions, driver_state, metrics, local_peer_id, equix_builder, peer_exclusions,
        peer, request_id, error,
    )
    .await
}
pub(super) fn request_message_can_join_batch(
    request_message: &[u8],
    gen2_item_max_bytes: usize,
    gen2_batch_max_bytes: usize,
) -> bool {
    request_message.len() <= gen2_item_max_bytes
        && (std::mem::size_of::<u32>()
            + std::mem::size_of::<u32>()
            + std::mem::size_of::<u32>()
            + request_message.len())
            <= gen2_batch_max_bytes
}

pub(super) fn request_message_uses_response_budget(message: &[u8]) -> bool {
    matches!(
        decode_request_item_message(message),
        Ok(NockchainDataRequest::BlockByHeight(_)
            | NockchainDataRequest::BlockWithTxsByHeight(_)
            | NockchainDataRequest::BlockRangeWithTxs { .. }
            | NockchainDataRequest::RawTransactionById(_, _))
    )
}

pub(super) fn request_message_is_raw_tx_by_id(message: &[u8]) -> bool {
    matches!(
        decode_request_item_message(message),
        Ok(NockchainDataRequest::RawTransactionById(_, _))
    )
}

pub(super) fn request_message_block_range_start(message: &[u8]) -> Option<u64> {
    match decode_request_item_message(message) {
        Ok(NockchainDataRequest::BlockRangeWithTxs { start_height, .. }) => Some(start_height),
        Ok(NockchainDataRequest::BlockByHeight(_))
        | Ok(NockchainDataRequest::BlockWithTxsByHeight(_))
        | Ok(NockchainDataRequest::EldersById(_, _, _))
        | Ok(NockchainDataRequest::RawTransactionById(_, _))
        | Err(_) => None,
    }
}

pub(super) fn block_range_singleton_fallback_message(message: &[u8]) -> Option<(u64, ByteBuf)> {
    request_message_block_range_start(message)
        .map(|height| (height, block_by_height_message(height)))
}

pub(super) fn block_height_from_request_message(message: &[u8]) -> Option<u64> {
    match decode_request_item_message(message) {
        Ok(NockchainDataRequest::BlockByHeight(height))
        | Ok(NockchainDataRequest::BlockWithTxsByHeight(height)) => Some(height),
        Ok(NockchainDataRequest::BlockRangeWithTxs { .. }) => None,
        Ok(NockchainDataRequest::EldersById(_, _, _))
        | Ok(NockchainDataRequest::RawTransactionById(_, _))
        | Err(_) => None,
    }
}
pub(super) fn block_height_batch_item_message(
    request_context: Option<&OutboundRequestContext>,
    item_id: u32,
) -> Option<(u64, ByteBuf)> {
    let NockchainRequest::BatchRequest { items, .. } = &request_context?.request else {
        return None;
    };
    let item = items.iter().find(|item| item.item_id == item_id)?;
    block_height_from_request_message(&item.message).map(|height| (height, item.message.clone()))
}

pub(super) fn data_request_batch_item(
    request_context: Option<&OutboundRequestContext>,
    item_id: u32,
) -> Option<NockchainDataRequest> {
    let NockchainRequest::BatchRequest { items, .. } = &request_context?.request else {
        return None;
    };
    let item = items.iter().find(|item| item.item_id == item_id)?;
    decode_request_item_message(&item.message).ok()
}

/// Return `Some(height)` only when the outbound batch item at `item_id` was a
/// `BlockWithTxsByHeight` request (the bundle variant). Used by the
/// Decode-fallback arm to distinguish "peer can't decode bundle" from "peer
/// can't decode an ordinary by-height request" before downgrading the item.
pub(super) fn bundle_request_batch_item_height(
    request_context: Option<&OutboundRequestContext>,
    item_id: u32,
) -> Option<u64> {
    let NockchainRequest::BatchRequest { items, .. } = &request_context?.request else {
        return None;
    };
    let item = items.iter().find(|item| item.item_id == item_id)?;
    match decode_request_item_message(&item.message) {
        Ok(NockchainDataRequest::BlockWithTxsByHeight(height)) => Some(height),
        _ => None,
    }
}
/// True when the outbound batch item at `item_id` was an `EldersById`
/// request, i.e. the one that claimed the peer's elders slot.
pub(super) fn elders_batch_item(
    request_context: Option<&OutboundRequestContext>,
    item_id: u32,
) -> bool {
    matches!(
        data_request_batch_item(request_context, item_id),
        Some(NockchainDataRequest::EldersById(..))
    )
}

pub(super) async fn queue_block_height_retry_to_alternate_peer_with_dispatcher(
    swarm_actions: &mut SwarmActionDispatcher<'_>,
    driver_state: &Arc<Mutex<P2PState>>,
    peer_exclusions: &PeerExclusions,
    height: u64,
    request_message: ByteBuf,
) -> Result<bool, NockAppError> {
    let retry_peer = {
        let mut state_guard = driver_state.lock().await;
        // Every entry to this function is triggered by an upstream
        // failure (timeout / abort / decode error). Account it against the
        // height before deciding whether to retry. Once the rolling
        // failure count crosses the configured budget the height enters
        // backoff and we let the kernel timer arm reissue at its own
        // cadence rather than spraying alternates.
        let budget = state_guard.prefetch_height_failure_budget();
        let backoff = state_guard.prefetch_stuck_backoff();
        let failures = state_guard.record_block_height_failure(height, budget, backoff);
        if failures >= budget {
            trace!(
                height, failures, budget,
                "Block-height retries exhausted: marking stuck and backing off"
            );
            return Ok(false);
        }
        if state_guard.is_block_height_stuck(height) {
            trace!(height, "Skipping alternate-peer retry: height is stuck");
            return Ok(false);
        }
        let attempted_peers = state_guard
            .get_block_height_attempted_peers(height)
            .into_iter()
            .collect::<BTreeSet<_>>();
        let attempted_peer_count = attempted_peers.len();
        let connected_peer_count = state_guard.peer_connections.len();
        let candidate_peers = state_guard
            .peer_connections
            .keys()
            .filter(|peer_id| !attempted_peers.contains(*peer_id))
            .copied()
            .collect::<Vec<_>>();
        let candidate_peer_count = candidate_peers.len();
        // A candidate rejected by eligibility still counts as untried.
        if candidate_peer_count == 0 && connected_peer_count > 0 {
            state_guard.clear_block_height_attempted_peers(height);
            trace!(
                height,
                attempted_peer_count,
                connected_peer_count,
                recycled_attempts = true,
                "Recycled block-by-height retry peer history after exhausting alternates"
            );
            return Ok(false);
        }
        let retry_peer = if candidate_peer_count == 0 {
            None
        } else {
            state_guard.select_block_height_request_peer(height, candidate_peers, peer_exclusions)
        };
        if let Some(peer) = retry_peer {
            state_guard.track_block_height_attempted_peers(height, [peer]);
        }
        trace!(
            height,
            attempted_peer_count,
            connected_peer_count,
            candidate_peer_count,
            recycled_attempts = false,
            selected_peer = ?retry_peer,
            "Evaluated alternate peer retry for block-by-height request"
        );
        retry_peer
    };

    let Some(peer_id) = retry_peer else {
        return Ok(false);
    };

    swarm_actions
        .dispatch(SwarmAction::QueueKernelRequest {
            peer_id,
            request_message,
        })
        .await
        .map_err(|_| {
            NockAppError::OtherError(String::from(
                "Failed to queue alternate peer block-by-height retry",
            ))
        })?;
    Ok(true)
}

pub(super) async fn queue_block_height_retry_to_alternate_peer(
    swarm_tx: &mpsc::Sender<SwarmAction>,
    driver_state: &Arc<Mutex<P2PState>>,
    peer_exclusions: &PeerExclusions,
    height: u64,
    request_message: ByteBuf,
) -> Result<bool, NockAppError> {
    let mut swarm_actions = SwarmActionDispatcher::Channel(swarm_tx);
    queue_block_height_retry_to_alternate_peer_with_dispatcher(
        &mut swarm_actions, driver_state, peer_exclusions, height, request_message,
    )
    .await
}
pub(super) fn is_local_resource_limit_error(error: &request_response::OutboundFailure) -> bool {
    let request_response::OutboundFailure::Io(io_err) = error else {
        return false;
    };
    if matches!(
        io_err.kind(),
        std::io::ErrorKind::InvalidData
            | std::io::ErrorKind::UnexpectedEof
            | std::io::ErrorKind::InvalidInput
            | std::io::ErrorKind::Unsupported
    ) {
        return false;
    }
    let lower = io_err.to_string().to_ascii_lowercase();
    if io_err.kind() == std::io::ErrorKind::TimedOut
        && lower.contains("global codec")
        && (lower.contains("budget exhausted") || lower.contains("upgrade queue full"))
    {
        return true;
    }
    lower.contains("max") && (lower.contains("sub-stream") || lower.contains("stream"))
}

pub(super) fn transient_outbound_failure(error: &request_response::OutboundFailure) -> bool {
    match error {
        request_response::OutboundFailure::Timeout
        | request_response::OutboundFailure::ConnectionClosed => true,
        request_response::OutboundFailure::Io(io_err) => !matches!(
            io_err.kind(),
            std::io::ErrorKind::InvalidData | std::io::ErrorKind::Unsupported
        ),
        _ => false,
    }
}
pub(super) fn retryable_batch_error_class(error: Option<BatchErrorClass>) -> bool {
    matches!(
        error,
        Some(BatchErrorClass::Backpressure) | Some(BatchErrorClass::Internal)
    )
}

pub(super) fn bundle_error_triggers_classic_fallback(error: Option<BatchErrorClass>) -> bool {
    matches!(
        error,
        Some(BatchErrorClass::Decode) | Some(BatchErrorClass::TooLarge)
    )
}

pub(super) fn retry_delay_for_attempt(retry_count: u8) -> Duration {
    let exponent = retry_count.saturating_sub(1).min(4);
    let base_delay_ms = GEN2_RETRY_BASE_DELAY_MS.saturating_mul(1u64 << exponent);
    let jitter_ms = rng().random_range(0..=GEN2_RETRY_MAX_JITTER_MS);
    Duration::from_millis((base_delay_ms + jitter_ms).min(GEN2_RETRY_MAX_DELAY_MS))
}
pub(super) fn retry_chunk_size(item_count: usize, retry_count: u8) -> usize {
    let divisor = 1usize << retry_count.saturating_sub(1).min(4);
    item_count.div_ceil(divisor).max(1)
}

pub(crate) fn build_retry_request_contexts(
    request_context: &OutboundRequestContext,
    local_peer_id: &PeerId,
    equix_builder: &mut equix::EquiXBuilder,
    retry_item_ids: Option<&BTreeSet<u32>>,
) -> Result<Vec<OutboundRequestContext>, NockAppError> {
    let next_retry_count = request_context.retry_count.saturating_add(1);
    if next_retry_count > GEN2_RETRY_MAX_ATTEMPTS {
        return Ok(Vec::new());
    }

    match &request_context.request {
        NockchainRequest::BatchRequest { items, .. } => {
            let selected_items = items
                .iter()
                .filter(|item| {
                    if request_message_block_range_start(&item.message).is_some() {
                        return false;
                    }
                    retry_item_ids
                        .map(|item_ids| item_ids.contains(&item.item_id))
                        .unwrap_or(true)
                })
                .cloned()
                .collect::<Vec<_>>();
            if selected_items.is_empty() {
                return Ok(Vec::new());
            }

            let chunk_size = retry_chunk_size(selected_items.len(), next_retry_count);
            selected_items
                .chunks(chunk_size)
                .map(|chunk| {
                    let request = NockchainRequest::new_batch_request(
                        equix_builder,
                        local_peer_id,
                        &request_context.peer_id,
                        chunk.to_vec(),
                    )?;
                    Ok(OutboundRequestContext::with_attempt(
                        request_context.peer_id, request, next_retry_count,
                    ))
                })
                .collect()
        }
        NockchainRequest::AuthenticatedGossip { .. } => Ok(Vec::new()),
    }
}

pub(super) async fn schedule_request_context_retry_with_dispatcher(
    swarm_actions: &mut SwarmActionDispatcher<'_>,
    metrics: &NockchainP2PMetrics,
    request_context: &OutboundRequestContext,
    local_peer_id: &PeerId,
    equix_builder: &mut equix::EquiXBuilder,
    retry_item_ids: Option<&BTreeSet<u32>>,
) -> Result<bool, NockAppError> {
    let retry_requests = build_retry_request_contexts(
        request_context, local_peer_id, equix_builder, retry_item_ids,
    )?;
    if retry_requests.is_empty() {
        return Ok(false);
    }

    let delay = retry_delay_for_attempt(retry_requests[0].retry_count);
    queue_retry_requests_with_dispatcher(swarm_actions, metrics, retry_requests, delay).await?;
    Ok(true)
}

pub(super) async fn schedule_request_context_retry(
    swarm_tx: &mpsc::Sender<SwarmAction>,
    metrics: &NockchainP2PMetrics,
    request_context: &OutboundRequestContext,
    local_peer_id: &PeerId,
    equix_builder: &mut equix::EquiXBuilder,
    retry_item_ids: Option<&BTreeSet<u32>>,
) -> Result<bool, NockAppError> {
    let mut swarm_actions = SwarmActionDispatcher::Channel(swarm_tx);
    schedule_request_context_retry_with_dispatcher(
        &mut swarm_actions, metrics, request_context, local_peer_id, equix_builder, retry_item_ids,
    )
    .await
}
#[allow(clippy::too_many_arguments)]
pub(super) async fn process_queue_kernel_request_action(
    peer_id: PeerId,
    request_message: ByteBuf,
    swarm: &mut Swarm<NockchainBehaviour>,
    driver_state: &Arc<Mutex<P2PState>>,
    metrics: &Arc<NockchainP2PMetrics>,
    equix_builder: &mut equix::EquiXBuilder,
    pending_gen2_batches: &mut BTreeMap<PeerId, PendingGen2Batch>,
    req_res_limits: ReqResRuntimeLimits,
) -> Result<(), NockAppError> {
    if suppress_duplicate_active_outbound_request(
        driver_state, metrics, peer_id, "batch-request", &request_message,
    )
    .await
    {
        return Ok(());
    }

    if !request_message_can_join_batch(
        &request_message, req_res_limits.gen2_item_max_bytes, req_res_limits.gen2_batch_max_bytes,
    ) {
        metrics.requests_dropped.increment();
        warn!(
            peer = %peer_id,
            observed_bytes = request_message.len(),
            item_cap = req_res_limits.gen2_item_max_bytes,
            batch_cap = req_res_limits.gen2_batch_max_bytes,
            "Dropping outbound request that cannot fit the gen2 wire limits"
        );
        return Ok(());
    }

    let local_peer_id = *swarm.local_peer_id();
    let contains_response_budget_item = request_message_uses_response_budget(&request_message);
    let estimated_response_bytes = outbound_request_message_estimated_response_bytes(
        &request_message, req_res_limits, driver_state,
    )
    .await;

    if request_message_block_range_start(&request_message).is_some() {
        if let Some(flushed_batch) = take_pending_batch_request(
            pending_gen2_batches, peer_id, &local_peer_id, equix_builder,
        )? {
            send_outbound_request_now(swarm, driver_state, metrics, flushed_batch).await;
        }
        queue_pending_gen2_batch_request(
            metrics, pending_gen2_batches, peer_id, &request_message, estimated_response_bytes,
            contains_response_budget_item,
        )?;
        if let Some(range_batch) = take_pending_batch_request(
            pending_gen2_batches, peer_id, &local_peer_id, equix_builder,
        )? {
            send_outbound_request_now(swarm, driver_state, metrics, range_batch).await;
        }
        update_pending_batch_metrics(metrics, pending_gen2_batches);
        return Ok(());
    }

    let flush_reason = pending_gen2_batches
        .get(&peer_id)
        .map(|pending_batch| {
            pending_batch_pre_insert_flush_reason(
                pending_batch,
                request_message.len(),
                estimated_response_bytes,
                contains_response_budget_item,
                req_res_limits,
            )
        })
        .transpose()?
        .flatten();
    if let Some(flush_reason) = flush_reason {
        if let Some(pending_batch) = pending_gen2_batches.get(&peer_id) {
            log_pending_gen2_batch_flush(&peer_id, flush_reason, pending_batch, req_res_limits);
        }
        if let Some(flushed_batch) = take_pending_batch_request(
            pending_gen2_batches, peer_id, &local_peer_id, equix_builder,
        )? {
            send_outbound_request_now(swarm, driver_state, metrics, flushed_batch).await;
        }
        update_pending_batch_metrics(metrics, pending_gen2_batches);
    }

    let insert_outcome = queue_pending_gen2_batch_request(
        metrics, pending_gen2_batches, peer_id, &request_message, estimated_response_bytes,
        contains_response_budget_item,
    )?;
    match insert_outcome {
        PendingBatchInsertOutcome::Duplicate => {
            log_pending_gen2_batch_duplicate(&peer_id, "batch-request", &request_message);
        }
        PendingBatchInsertOutcome::Inserted {
            item_count,
            payload_bytes,
            estimated_response_bytes,
            contains_response_budget_item,
        } => {
            if let Some(flush_reason) = inserted_batch_flush_reason(
                item_count, payload_bytes, estimated_response_bytes, contains_response_budget_item,
                req_res_limits,
            ) {
                if let Some(pending_batch) = pending_gen2_batches.get(&peer_id) {
                    log_pending_gen2_batch_flush(
                        &peer_id, flush_reason, pending_batch, req_res_limits,
                    );
                }
                if let Some(flushed_batch) = take_pending_batch_request(
                    pending_gen2_batches, peer_id, &local_peer_id, equix_builder,
                )? {
                    send_outbound_request_now(swarm, driver_state, metrics, flushed_batch).await;
                }
                update_pending_batch_metrics(metrics, pending_gen2_batches);
            }
        }
    }
    Ok(())
}

pub(super) async fn process_send_request_action(
    peer_id: PeerId,
    request: NockchainRequest,
    request_context: Option<OutboundRequestContext>,
    swarm: &mut Swarm<NockchainBehaviour>,
    driver_state: &Arc<Mutex<P2PState>>,
    metrics: &Arc<NockchainP2PMetrics>,
) -> Result<(), NockAppError> {
    let request_context =
        request_context.unwrap_or_else(|| OutboundRequestContext::new(peer_id, request));
    send_outbound_request_now(swarm, driver_state, metrics, request_context).await;
    Ok(())
}

pub(super) fn spawn_retry_requests(
    join_set: &mut TrackedJoinSet<Result<(), NockAppError>>,
    swarm_tx: &mpsc::Sender<SwarmAction>,
    requests: Vec<OutboundRequestContext>,
    delay: Duration,
) {
    let swarm_tx = swarm_tx.clone();
    join_set.spawn("req_res_retry".to_string(), async move {
        tokio::time::sleep(delay).await;
        for request_context in requests {
            let request = request_context.request.clone();
            swarm_tx
                .send(SwarmAction::SendRequest {
                    peer_id: request_context.peer_id,
                    request,
                    request_context: Some(request_context),
                })
                .await
                .map_err(|_| {
                    NockAppError::OtherError(String::from("Failed to queue retry request"))
                })?;
        }
        Ok(())
    });
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn handle_request_response(
    peer: PeerId,
    connection_id: ConnectionId,
    message: request_response::Message<NockchainRequest, crate::behaviour::TransportResponse>,
    swarm_tx: mpsc::Sender<SwarmAction>,
    equix_builder: &mut equix::EquiXBuilder,
    local_peer_id: PeerId,
    traffic: traffic_cop::TrafficCop,
    metrics: Arc<NockchainP2PMetrics>,
    driver_state: Arc<Mutex<P2PState>>,
    req_res_limits: ReqResRuntimeLimits,
    peer_exclusions: PeerExclusions,
) -> Result<(), NockAppError> {
    trace!("handle_request_response peer: {peer}");
    match message {
        Request {
            request_id,
            request,
            channel,
        } => {
            handle_inbound_request(
                peer,
                connection_id,
                request_id,
                request,
                channel,
                swarm_tx,
                equix_builder,
                local_peer_id,
                traffic,
                metrics,
                driver_state,
                req_res_limits,
                peer_exclusions.clone(),
            )
            .await?;
        }
        Response {
            request_id,
            response,
        } => {
            let Some(response_bytes) = response.received_bytes else {
                warn!(peer = %peer, request_id = %request_id,
                    "Ignoring response without transport byte measurement");
                driver_state
                    .lock()
                    .await
                    .remove_outbound_request(request_id);
                return Ok(());
            };
            handle_outbound_response(
                peer,
                request_id,
                response.message,
                response_bytes,
                swarm_tx,
                equix_builder,
                local_peer_id,
                traffic,
                metrics,
                driver_state,
                peer_exclusions,
                responses::BATCH_RESPONSE_CUE_MAX_NODES,
            )
            .await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_data_cannot_spoof_local_resource_limit_or_transient_retry() {
        for spoofed in [
            "unknown variant `global codec budget exhausted`, expected `Ack` or `BatchResult`",
            "unknown variant `global codec large-read upgrade queue full`",
            "unknown variant `max sub-stream`",
        ] {
            let err = request_response::OutboundFailure::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                spoofed,
            ));
            assert!(
                !is_local_resource_limit_error(&err),
                "InvalidData must never classify as local resource limit: {spoofed}"
            );
            assert!(
                !transient_outbound_failure(&err),
                "InvalidData must not retry back to the same peer: {spoofed}"
            );
        }

        let local_codec_budget = request_response::OutboundFailure::Io(std::io::Error::new(
            std::io::ErrorKind::TimedOut,
            "global codec large-read budget exhausted",
        ));
        assert!(is_local_resource_limit_error(&local_codec_budget));
        assert!(transient_outbound_failure(&local_codec_budget));

        let local_substream =
            request_response::OutboundFailure::Io(std::io::Error::other("reached max sub-streams"));
        assert!(is_local_resource_limit_error(&local_substream));
        assert!(transient_outbound_failure(&local_substream));
    }
}
