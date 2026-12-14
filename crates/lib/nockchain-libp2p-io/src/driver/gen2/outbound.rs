use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Instant;

use libp2p::{request_response, PeerId};
use nockapp::NockAppError;
use tokio::sync::{mpsc, Mutex};
use tracing::{debug, info, trace, warn};

use crate::driver::gen2::*;
use crate::driver::{
    record_local_peer_abuse, LocalPeerAbuseAddress, LocalPeerAbuseKind, LocalPeerAbuseSeverity,
    SwarmAction, SwarmActionDispatcher,
};
use crate::ip_block::PeerExclusions;
use crate::messages::{
    block_by_height_message, BatchResultItem, BatchResultStatus, EnvelopeKind,
    NockchainDataRequest, NockchainFact, NockchainRequest, NockchainResponse, ResponseEnvelope,
};
use crate::metrics::NockchainP2PMetrics;
use crate::p2p_state::{OutboundRequestContext, P2PState};
use crate::traffic_cop;

#[allow(clippy::too_many_arguments)]
pub(super) async fn handle_outbound_response(
    peer: PeerId,
    request_id: request_response::OutboundRequestId,
    response: NockchainResponse,
    response_bytes: usize,
    swarm_tx: mpsc::Sender<SwarmAction>,
    equix_builder: &mut equix::EquiXBuilder,
    local_peer_id: PeerId,
    traffic: traffic_cop::TrafficCop,
    metrics: Arc<NockchainP2PMetrics>,
    driver_state: Arc<Mutex<P2PState>>,
    peer_exclusions: PeerExclusions,
) -> Result<(), NockAppError> {
    let request_context = {
        let state_guard = driver_state.lock().await;
        state_guard.outbound_request_context(request_id).cloned()
    };
    let response_item_count = match &response {
        NockchainResponse::BatchResult { results } => results.len(),
        NockchainResponse::Result { .. } | NockchainResponse::Ack { .. } => 1,
    };
    let response_failure_count = match &response {
        NockchainResponse::BatchResult { results } => count_batch_result_item_failures(results),
        NockchainResponse::Result { .. } | NockchainResponse::Ack { .. } => 0,
    };
    let response_composition = ResponseComposition::from_response(&response);
    if let Some(request_context) = request_context.as_ref() {
        debug!(
            peer = %peer,
            request_id = %request_id,
            request_shape = outbound_request_shape(&request_context.request),
            batch_items = batch_request_item_count(&request_context.request),
            retry_count = request_context.retry_count,
            response_bytes,
            response_items = response_item_count,
            response_failures = response_failure_count,
            batch_result_items = response_composition.batch_result_items,
            batch_result_success_items = response_composition.batch_result_success_items,
            batch_result_ack_items = response_composition.batch_result_ack_items,
            batch_result_not_found_items = response_composition.batch_result_not_found_items,
            batch_result_error_items = response_composition.batch_result_error_items,
            bundle_items = response_composition.bundle_items,
            bundle_block_bytes = response_composition.bundle_block_bytes,
            bundle_payload_bytes = response_composition.bundle_payload_bytes,
            bundle_envelope_bytes = response_composition.bundle_envelope_bytes,
            bundled_tx_count = response_composition.bundled_tx_count,
            bundled_tx_bytes = response_composition.bundled_tx_bytes,
            unincluded_tx_count = response_composition.unincluded_tx_count,
            "Nous req-res exchange completed"
        );
    }

    let mut useful_response = false;
    let mut exhausted_height_error_at = None;
    let response_result: Result<u64, NockAppError> = async {
                let mut semantic_failure_count = 0u64;
                if let Err(err) = response.validate() {
                    record_response_validation_abuse(
                        &swarm_tx,
                        &driver_state,
                        &metrics,
                        &peer_exclusions,
                        peer,
                        request_id,
                        request_context.as_ref(),
                    )
                    .await?;
                    if let Some(request_context) = request_context.as_ref() {
                        if let Err(retry_err) = schedule_request_context_retry(
                            &swarm_tx,
                            &metrics,
                            request_context,
                            &local_peer_id,
                            equix_builder,
                            None,
                        )
                        .await
                        {
                            warn!(
                                peer = %peer,
                                request_id = %request_id,
                                error = %retry_err,
                                "Failed to schedule retry after invalid response"
                            );
                        }
                    }
                    return Err(err);
                }

                let response_shape_valid = matches!(
                    (
                        request_context.as_ref().map(|context| &context.request),
                        &response,
                    ),
                    (
                        Some(NockchainRequest::BatchRequest { .. }),
                        NockchainResponse::BatchResult { .. },
                    ) | (
                        Some(NockchainRequest::AuthenticatedGossip { .. }),
                        NockchainResponse::Ack { .. },
                    )
                );
                if !response_shape_valid {
                    record_response_validation_abuse(
                        &swarm_tx,
                        &driver_state,
                        &metrics,
                        &peer_exclusions,
                        peer,
                        request_id,
                        request_context.as_ref(),
                    )
                    .await?;
                    if let Some(request_context) = request_context.as_ref() {
                        if let Err(retry_err) = schedule_request_context_retry(
                            &swarm_tx,
                            &metrics,
                            request_context,
                            &local_peer_id,
                            equix_builder,
                            None,
                        )
                        .await
                        {
                            warn!(
                                peer = %peer,
                                request_id = %request_id,
                                error = %retry_err,
                                "Failed to schedule retry after an unexpected response shape"
                            );
                        }
                    }
                    return Err(NockAppError::OtherError(String::from(
                        "unexpected response shape for gen2 request",
                    )));
                }

                match response {
                    NockchainResponse::Result { .. } => unreachable!(
                        "internal single-item results cannot pass gen2 response-shape validation"
                    ),
                    NockchainResponse::Ack { acked } => {
                        trace!("Received acknowledgement from peer {}", peer);
                        if !acked {
                            warn!("Peer {} did not acknowledge the response", peer);
                        }
                        useful_response = acked;
                    }
                    NockchainResponse::BatchResult { results } => {
                        record_batch_result_item_errors(&metrics, &results);
                        let Some(expected_item_ids) =
                            batch_request_item_ids(request_context.as_ref())
                        else {
                            warn!(
                                peer = %peer,
                                request_id = %request_id,
                                item_count = results.len(),
                                "Dropping batch result without retained batch request context"
                            );
                            return Ok(response_failure_count.saturating_add(semantic_failure_count));
                        };

                        let mut retry_item_ids = BTreeSet::new();
                        let mut observed_item_ids = BTreeSet::new();
                        let mut result_iter = results.into_iter().peekable();

                        while let Some(result) = result_iter.next() {
                            if !expected_item_ids.contains(&result.item_id) {
                                semantic_failure_count =
                                    semantic_failure_count.saturating_add(1);
                                metrics.gen2_batch_result_unexpected_item_id.increment();
                                warn!(
                                    peer = %peer,
                                    request_id = %request_id,
                                    item_id = result.item_id,
                                    "Skipping batch result item with no matching outbound request item_id"
                                );
                                continue;
                            }
                            observed_item_ids.insert(result.item_id);

                            // Ack, NotFound and Error are terminal answers for the item.
                            // An elders item must free the peer's slot on any of them, not
                            // only on a decoded HeardElders (which route_response_fact
                            // releases), or an honest NotFound holds the slot for its TTL.
                            if result.status != BatchResultStatus::Result
                                && elders_batch_item(request_context.as_ref(), result.item_id)
                            {
                                driver_state.lock().await.clear_elders_inflight(&peer);
                            }

                            match result.status {
                                BatchResultStatus::Result => {
                                    let Some(envelope) = result.envelope.as_ref() else {
                                        semantic_failure_count =
                                            semantic_failure_count.saturating_add(1);
                                        warn!(
                                            peer = %peer,
                                            request_id = %request_id,
                                            item_id = result.item_id,
                                            "Retrying batch result item without response envelope"
                                        );
                                        retry_item_ids.insert(result.item_id);
                                        continue;
                                    };
                                    let data_request =
                                        data_request_batch_item(request_context.as_ref(), result.item_id);
                                    let decoded = match &data_request {
                                        Some(request) => validate_response_envelope_for_request(request, envelope),
                                        None if envelope.kind == EnvelopeKind::HeardBlockRangeWithTxs => Ok(None),
                                        None => {
                                            // An undecodable local request has no height to check.
                                            // Still check the response's own metadata when routing.
                                            let started = Instant::now();
                                            let fact = if envelope.kind == EnvelopeKind::HeardBlockWithTxs {
                                                response_fact_from_result_message(&envelope.message)
                                            } else {
                                                response_fact_from_envelope(envelope)
                                            };
                                            fact.map(|fact| Some((fact, started.elapsed())))
                                        }
                                    };
                                    let singleton = match decoded {
                                        Ok(singleton) => singleton,
                                        Err(err) => {
                                            semantic_failure_count =
                                                semantic_failure_count.saturating_add(1);
                                            record_response_validation_abuse(
                                                &swarm_tx,
                                                &driver_state,
                                                &metrics,
                                                &peer_exclusions,
                                                peer,
                                                request_id,
                                                request_context.as_ref(),
                                            )
                                            .await?;
                                            warn!(
                                                peer = %peer,
                                                request_id = %request_id,
                                                item_id = result.item_id,
                                                error = %err,
                                                "Retrying batch result item with mismatched response envelope"
                                            );
                                            if let Some(NockchainDataRequest::BlockRangeWithTxs {
                                                start_height,
                                                ..
                                            }) = data_request
                                            {
                                                driver_state
                                                    .lock()
                                                    .await
                                                    .mark_peer_non_range_capable(peer);
                                                queue_classic_block_by_height_fallback(
                                                    &swarm_tx,
                                                    peer,
                                                    request_id,
                                                    result.item_id,
                                                    start_height,
                                                    "invalid_range_response",
                                                )
                                                .await;
                                            }
                                            retry_item_ids.insert(result.item_id);
                                            continue;
                                        }
                                    };
                                    if let Some(data_request) = data_request {
                                        // Stamp the entire validated range before any transaction
                                        // or block can wait for kernel admission. Per-item route
                                        // timestamps would count earlier pokes as network delay.
                                        if let NockchainDataRequest::BlockRangeWithTxs {
                                            start_height, ..
                                        } = data_request
                                        {
                                            let range_validated_us = traffic_cop::observation_time_us();
                                            for (index, block) in envelope
                                                .range_blocks
                                                .iter()
                                                .flatten()
                                                .enumerate()
                                            {
                                                // Validation checked each height and overflow.
                                                info!(
                                                    target: "nockchain::kernel_timing",
                                                    peer = %peer,
                                                    request_id = %request_id,
                                                    item_id = result.item_id,
                                                    range_validated_us,
                                                    block_id = %block.block_id,
                                                    block_height = ?Some(start_height + index as u64),
                                                    "Decoded range block response fact"
                                                );
                                            }
                                        }
                                        record_batch_result_response_hint(
                                            &driver_state,
                                            data_request,
                                            result.item_id,
                                            envelope,
                                        )
                                        .await;
                                    }

                                    let route_outcome = match singleton {
                                        None => {
                                            trace!(
                                                peer = %peer,
                                                request_id = %request_id,
                                                item_id = result.item_id,
                                                range_block_count = envelope
                                                    .range_blocks
                                                    .as_ref()
                                                    .map(Vec::len)
                                                    .unwrap_or(0),
                                                "Unpacking block-range batch result item"
                                            );
                                            let mut range_swarm_actions =
                                                SwarmActionDispatcher::Channel(&swarm_tx);
                                            route_block_range_envelope_with_dispatcher(
                                                peer,
                                                envelope,
                                                &traffic,
                                                &metrics,
                                                &driver_state,
                                                &mut range_swarm_actions,
                                            )
                                            .await
                                        }
                                        Some((response, decode_elapsed))
                                            if envelope.kind == EnvelopeKind::HeardBlockWithTxs =>
                                        {
                                            trace!(
                                                peer = %peer,
                                                request_id = %request_id,
                                                item_id = result.item_id,
                                                requested_block_height = ?block_height_batch_item(
                                                    request_context.as_ref(),
                                                    result.item_id
                                                ),
                                                block_id = ?envelope.block_id,
                                                bundled_tx_count = envelope
                                                    .tx_envelopes
                                                    .as_ref()
                                                    .map(Vec::len)
                                                    .unwrap_or(0),
                                                unincluded_tx_count = envelope
                                                    .unincluded_tx_ids
                                                    .as_ref()
                                                    .map(Vec::len)
                                                    .unwrap_or(0),
                                                "Unpacking bundle batch result item"
                                            );
                                            if let NockchainFact::HeardBlock(_, fact_poke) = &response {
                                                info!(
                                                    target: "nockchain::kernel_timing",
                                                    peer = %peer,
                                                    request_id = %request_id,
                                                    item_id = result.item_id,
                                                    block_id = %envelope.block_id.as_deref().unwrap_or(""),
                                                    block_height = ?heard_block_height_from_fact_poke(fact_poke).ok(),
                                                    decode_ms = decode_elapsed.as_secs_f64() * 1_000.0,
                                                    bundled_tx_count = envelope
                                                        .tx_envelopes
                                                        .as_ref()
                                                        .map(Vec::len)
                                                        .unwrap_or(0),
                                                    "Decoded bundle block response fact"
                                                );
                                            }
                                            route_bundle_envelope(
                                                peer,
                                                envelope,
                                                response,
                                                &traffic,
                                                &metrics,
                                                &driver_state,
                                                &swarm_tx,
                                            )
                                            .await
                                        }
                                        Some((response, decode_elapsed)) => {
                                            if let NockchainFact::HeardBlock(_, fact_poke) =
                                                &response
                                            {
                                                info!(
                                                    target: "nockchain::kernel_timing",
                                                    peer = %peer,
                                                    request_id = %request_id,
                                                    item_id = result.item_id,
                                                    block_id = %envelope.block_id.as_deref().unwrap_or(""),
                                                    block_height = ?heard_block_height_from_fact_poke(fact_poke).ok(),
                                                    decode_ms = decode_elapsed.as_secs_f64() * 1_000.0,
                                                    "Decoded req-res response fact"
                                                );
                                            }
                                            trace!(
                                                peer = %peer,
                                                request_id = %request_id,
                                                item_id = result.item_id,
                                                requested_block_height = ?block_height_batch_item(
                                                    request_context.as_ref(),
                                                    result.item_id
                                                ),
                                                response = %response_fact_trace_summary(&response),
                                                "Decoded batch req-res result item fact"
                                            );
                                            route_response_fact(
                                                peer,
                                                response,
                                                &traffic,
                                                &metrics,
                                                &driver_state,
                                                &swarm_tx,
                                            )
                                            .await
                                        }
                                    };

                                    match route_outcome {
                                        // A kernel Ack means it handled the response, even when
                                        // it rejected the block. Only the height-bearing %seen
                                        // %block effect proves acceptance and clears this height's
                                        // attempted-peer history.
                                        Ok(()) => useful_response = true,
                                        Err(NockAppError::MPSCFullError(_)) => {
                                            semantic_failure_count =
                                                semantic_failure_count.saturating_add(1);
                                            retry_item_ids.insert(result.item_id);
                                            for tail in result_iter {
                                                if expected_item_ids.contains(&tail.item_id) {
                                                    semantic_failure_count =
                                                        semantic_failure_count.saturating_add(1);
                                                    retry_item_ids.insert(tail.item_id);
                                                }
                                            }
                                            break;
                                        }
                                        Err(err) => {
                                            semantic_failure_count =
                                                semantic_failure_count.saturating_add(1);
                                            record_response_validation_abuse(
                                                &swarm_tx,
                                                &driver_state,
                                                &metrics,
                                                &peer_exclusions,
                                                peer,
                                                request_id,
                                                request_context.as_ref(),
                                            )
                                            .await?;
                                            warn!(
                                                peer = %peer,
                                                request_id = %request_id,
                                                item_id = result.item_id,
                                                error = %err,
                                                "Retrying malformed batch result item"
                                            );
                                            retry_item_ids.insert(result.item_id);
                                            continue;
                                        }
                                    }
                                }
                                BatchResultStatus::Ack => {
                                    semantic_failure_count =
                                        semantic_failure_count.saturating_add(1);
                                    trace!(
                                        peer = %peer,
                                        request_id = %request_id,
                                        item_id = result.item_id,
                                        "Received batch ack item"
                                    );
                                }
                                BatchResultStatus::NotFound => {
                                    semantic_failure_count =
                                        semantic_failure_count.saturating_add(1);
                                    trace!(
                                        peer = %peer,
                                        request_id = %request_id,
                                        item_id = result.item_id,
                                        "Received batch not-found item"
                                    );
                                    if let Some((height, request_message)) =
                                        block_height_batch_item_message(
                                            request_context.as_ref(),
                                            result.item_id,
                                        )
                                    {
                                        let queued_retry = queue_block_height_retry_to_alternate_peer(
                                            &swarm_tx,
                                            &driver_state,
                                            &peer_exclusions,
                                            height,
                                            request_message,
                                        )
                                        .await?;
                                        trace!(
                                            peer = %peer,
                                            request_id = %request_id,
                                            item_id = result.item_id,
                                            height,
                                            queued_retry,
                                            "Handled batch block-by-height not-found item"
                                        );
                                    }
                                }
                                BatchResultStatus::Error => {
                                    // Exhausting height retries says nothing about this peer's
                                    // ability to supply a transaction or answer other requests.
                                    if exhausted_height_error_at.is_none()
                                        && result.error == Some(BatchErrorClass::Internal)
                                        && request_context.as_ref().is_some_and(|ctx| {
                                            ctx.retry_count >= GEN2_RETRY_MAX_ATTEMPTS
                                        })
                                        && block_height_batch_item(request_context.as_ref(), result.item_id)
                                            .is_some()
                                    {
                                        exhausted_height_error_at = Some(Instant::now());
                                    }
                                    if retryable_batch_error_class(result.error) {
                                        retry_item_ids.insert(result.item_id);
                                    }
                                    if bundle_error_triggers_classic_fallback(result.error) {
                                        if let Some(NockchainDataRequest::BlockRangeWithTxs {
                                            start_height,
                                            ..
                                        }) = data_request_batch_item(
                                            request_context.as_ref(),
                                            result.item_id,
                                        ) {
                                            driver_state
                                                .lock()
                                                .await
                                                .mark_peer_non_range_capable(peer);
                                            queue_classic_block_by_height_fallback(
                                                &swarm_tx,
                                                peer,
                                                request_id,
                                                result.item_id,
                                                start_height,
                                                "range_error",
                                            )
                                            .await;
                                        }
                                        if let Some(height) = bundle_request_batch_item_height(
                                            request_context.as_ref(),
                                            result.item_id,
                                        ) {
                                            driver_state
                                                .lock()
                                                .await
                                                .mark_peer_non_bundle_capable(peer);
                                            queue_classic_block_by_height_fallback(
                                                &swarm_tx,
                                                peer,
                                                request_id,
                                                result.item_id,
                                                height,
                                                "bundle_error",
                                            )
                                            .await;
                                        }
                                    }
                                    warn!(
                                        peer = %peer,
                                        request_id = %request_id,
                                        item_id = result.item_id,
                                        error_class = ?result.error,
                                        "Received batch error item"
                                    );
                                }
                            }
                        }

                        let missing_item_ids =
                            missing_batch_result_item_ids(&expected_item_ids, &observed_item_ids);
                        if !missing_item_ids.is_empty() {
                            semantic_failure_count = semantic_failure_count
                                .saturating_add(missing_item_ids.len() as u64);
                            warn!(
                                peer = %peer,
                                request_id = %request_id,
                                missing_item_ids = ?missing_item_ids,
                                "Retrying missing batch result items"
                            );
                            retry_item_ids.extend(missing_item_ids);
                        }

                        if !retry_item_ids.is_empty() {
                            if let Some(request_context) = request_context.as_ref() {
                                if let Err(err) = schedule_request_context_retry(
                                    &swarm_tx,
                                    &metrics,
                                    request_context,
                                    &local_peer_id,
                                    equix_builder,
                                    Some(&retry_item_ids),
                                )
                                .await
                                {
                                    warn!(
                                        peer = %peer,
                                        request_id = %request_id,
                                        error = %err,
                                        "Failed to schedule selective batch retry"
                                    );
                                }
                            }
                        }
                    }
                }

                Ok(response_failure_count.saturating_add(semantic_failure_count))
            }
            .await;
    let recorded_failure_count = match response_result.as_ref() {
        Ok(failure_count) => *failure_count,
        Err(_) => response_failure_count,
    };
    if response_result.is_ok() {
        if useful_response {
            peer_exclusions.record_peer_request_success(&peer);
        }
        if let Some(request_context) = request_context.as_ref() {
            let mut state_guard = driver_state.lock().await;
            if useful_response {
                state_guard.record_request_success(peer);
            }
            if let Some(at) = exhausted_height_error_at {
                state_guard.record_exhausted_height_error(peer, at);
            }
            state_guard.record_outbound_response(
                request_context,
                response_bytes,
                request_context.started_at.elapsed(),
                recorded_failure_count,
            );
        } else if useful_response {
            driver_state.lock().await.record_request_success(peer);
        }
    }
    driver_state
        .lock()
        .await
        .remove_outbound_request(request_id);
    response_result?;

    Ok(())
}

async fn queue_classic_block_by_height_fallback(
    swarm_tx: &mpsc::Sender<SwarmAction>,
    peer: PeerId,
    request_id: request_response::OutboundRequestId,
    item_id: u32,
    height: u64,
    reason: &'static str,
) {
    let classic_message = block_by_height_message(height);
    if let Err(send_err) = swarm_tx
        .send(SwarmAction::QueueKernelRequest {
            peer_id: peer,
            request_message: classic_message,
        })
        .await
    {
        warn!(
            peer = %peer,
            request_id = %request_id,
            item_id,
            height,
            reason,
            error = %send_err,
            "Failed to queue classic block-by-height fallback"
        );
    } else {
        trace!(
            peer = %peer,
            request_id = %request_id,
            item_id,
            height,
            reason,
            "Queued classic block-by-height fallback"
        );
    }
}

#[derive(Debug, Default)]
struct ResponseComposition {
    batch_result_items: usize,
    batch_result_success_items: usize,
    batch_result_ack_items: usize,
    batch_result_not_found_items: usize,
    batch_result_error_items: usize,
    bundle_items: usize,
    bundle_block_bytes: usize,
    bundle_payload_bytes: usize,
    bundle_envelope_bytes: usize,
    bundled_tx_count: usize,
    bundled_tx_bytes: usize,
    unincluded_tx_count: usize,
}

impl ResponseComposition {
    fn from_response(response: &NockchainResponse) -> Self {
        let mut composition = Self::default();
        let NockchainResponse::BatchResult { results } = response else {
            return composition;
        };

        for result in results {
            composition.record_batch_result_item(result);
        }

        composition
    }

    fn record_batch_result_item(&mut self, result: &BatchResultItem) {
        self.batch_result_items += 1;
        match result.status {
            BatchResultStatus::Result => {
                self.batch_result_success_items += 1;
                if let Some(envelope) = result.envelope.as_ref() {
                    self.record_envelope(envelope);
                }
            }
            BatchResultStatus::Ack => {
                self.batch_result_ack_items += 1;
            }
            BatchResultStatus::NotFound => {
                self.batch_result_not_found_items += 1;
            }
            BatchResultStatus::Error => {
                self.batch_result_error_items += 1;
            }
        }
    }

    fn record_envelope(&mut self, envelope: &ResponseEnvelope) {
        match envelope.kind {
            EnvelopeKind::HeardBlockWithTxs => {
                let tx_envelopes = envelope.tx_envelopes.as_deref().unwrap_or(&[]);
                let tx_bytes = tx_envelopes
                    .iter()
                    .map(|tx| tx.message.len())
                    .sum::<usize>();
                self.record_bundle_payload(
                    envelope.message.len(),
                    tx_envelopes.len(),
                    tx_bytes,
                    envelope.unincluded_tx_ids.as_deref().unwrap_or(&[]).len(),
                );
            }
            EnvelopeKind::HeardBlockRangeWithTxs => {
                for block in envelope.range_blocks.as_deref().unwrap_or(&[]) {
                    let tx_bytes = block
                        .tx_envelopes
                        .iter()
                        .map(|tx| tx.message.len())
                        .sum::<usize>();
                    self.record_bundle_payload(
                        block.block_message.len(),
                        block.tx_envelopes.len(),
                        tx_bytes,
                        block.unincluded_tx_ids.len(),
                    );
                }
            }
            EnvelopeKind::HeardBlock | EnvelopeKind::HeardTx | EnvelopeKind::HeardElders => return,
        }

        self.bundle_envelope_bytes = self
            .bundle_envelope_bytes
            .saturating_add(response_envelope_encoded_bytes(envelope));
    }

    fn record_bundle_payload(
        &mut self,
        block_bytes: usize,
        tx_count: usize,
        tx_bytes: usize,
        unincluded_tx_count: usize,
    ) {
        self.bundle_items = self.bundle_items.saturating_add(1);
        self.bundle_block_bytes = self.bundle_block_bytes.saturating_add(block_bytes);
        self.bundled_tx_count = self.bundled_tx_count.saturating_add(tx_count);
        self.bundled_tx_bytes = self.bundled_tx_bytes.saturating_add(tx_bytes);
        self.unincluded_tx_count = self.unincluded_tx_count.saturating_add(unincluded_tx_count);
        self.bundle_payload_bytes = self
            .bundle_payload_bytes
            .saturating_add(block_bytes)
            .saturating_add(tx_bytes);
    }
}

fn response_envelope_encoded_bytes(envelope: &ResponseEnvelope) -> usize {
    match req_res_message_encoded_bytes(envelope) {
        Ok(bytes) => bytes,
        Err(err) => {
            trace!(
                error = %err,
                "Failed to encode response envelope for bundle composition stats"
            );
            0
        }
    }
}

async fn record_batch_result_response_hint(
    driver_state: &Arc<Mutex<P2PState>>,
    mut data_request: NockchainDataRequest,
    item_id: u32,
    envelope: &ResponseEnvelope,
) {
    if let NockchainDataRequest::BlockRangeWithTxs { start_height, .. } = data_request {
        let actual_len = envelope.range_blocks.as_ref().map(Vec::len).unwrap_or(0);
        if actual_len == 0 {
            return;
        }
        let Ok(len) = u8::try_from(actual_len) else {
            warn!(
                item_id,
                actual_len, "Skipping response-size hint for overlong block range"
            );
            return;
        };
        data_request = NockchainDataRequest::BlockRangeWithTxs { start_height, len };
    }

    driver_state.lock().await.record_response_message_hint(
        &data_request,
        batch_result_item_response_bytes(item_id, envelope),
    );
}

fn batch_result_item_response_bytes(item_id: u32, envelope: &ResponseEnvelope) -> usize {
    match batch_result_encoded_bytes(&[BatchResultItem {
        item_id,
        status: BatchResultStatus::Result,
        error: None,
        envelope: Some(envelope.clone()),
    }]) {
        Ok(bytes) => bytes,
        Err(err) => {
            trace!(
                error = %err,
                "Failed to encode batch result item for response-size hint"
            );
            response_envelope_encoded_bytes(envelope)
        }
    }
}

async fn record_response_validation_abuse(
    swarm_tx: &mpsc::Sender<SwarmAction>,
    driver_state: &Arc<Mutex<P2PState>>,
    metrics: &NockchainP2PMetrics,
    peer_exclusions: &PeerExclusions,
    peer: PeerId,
    request_id: request_response::OutboundRequestId,
    request_context: Option<&OutboundRequestContext>,
) -> Result<(), NockAppError> {
    let selected = request_context.and_then(|context| context.response_endpoint);
    debug!(monotonic_us = traffic_cop::observation_time_us(), peer = %peer,
        request_id = %request_id, connection_id = ?selected.map(|endpoint| endpoint.connection_id),
        endpoint = ?selected.map(|endpoint| endpoint.endpoint),
        "Response validation failure attribution");
    let address = selected.map_or(LocalPeerAbuseAddress::Unattributed, |selected| {
        let mut address = libp2p::Multiaddr::empty();
        address.push(match selected.endpoint.ip() {
            std::net::IpAddr::V4(ip) => libp2p::multiaddr::Protocol::Ip4(ip),
            std::net::IpAddr::V6(ip) => libp2p::multiaddr::Protocol::Ip6(ip),
        });
        address.push(libp2p::multiaddr::Protocol::Udp(selected.endpoint.port()));
        address.push(libp2p::multiaddr::Protocol::QuicV1);
        LocalPeerAbuseAddress::Address(address)
    });
    record_local_peer_abuse(
        swarm_tx,
        driver_state,
        metrics,
        peer_exclusions,
        peer,
        address,
        LocalPeerAbuseKind::ResponseValidationMismatch,
        LocalPeerAbuseSeverity::Strong,
        false,
    )
    .await
}
