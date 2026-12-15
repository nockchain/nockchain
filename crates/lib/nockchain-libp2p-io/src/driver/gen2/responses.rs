use std::collections::BTreeSet;
use std::sync::Arc;

use libp2p::PeerId;
use nockapp::noun::slab::NounSlab;
use nockapp::NockAppError;
use tokio::sync::Mutex;
use tracing::trace;

use crate::driver::gen2::*;
use crate::messages::{
    BundledTxEnvelope, EnvelopeKind, NockchainDataRequest, NockchainFact, NockchainRequest,
    ResponseEnvelope, NETWORK_CUE_MAX_NODES,
};
use crate::metrics::NockchainP2PMetrics;
use crate::p2p_state::{BlockSource, OutboundRequestContext, P2PState};
use crate::traffic_cop;

// An individual bundle has the same allowance as a fact; a range may draw
// from the larger batch pool, which is shared across all result items.
pub(super) const BATCH_RESPONSE_CUE_MAX_NODES: usize = NETWORK_CUE_MAX_NODES * 4;

pub(super) fn response_item_cue_budget(kind: EnvelopeKind, batch_remaining: usize) -> usize {
    match kind {
        EnvelopeKind::HeardBlockRangeWithTxs => batch_remaining,
        _ => batch_remaining.min(NETWORK_CUE_MAX_NODES),
    }
}

pub(crate) enum ValidatedResponse<'a> {
    Fact(NockchainFact),
    Bundle(ValidatedBundle<'a>),
    Range(Vec<ValidatedBundle<'a>>),
}

pub(crate) struct ValidatedBundle<'a> {
    pub(super) block_fact: NockchainFact,
    height: u64,
    tx_envelopes: &'a [BundledTxEnvelope],
    unincluded_tx_ids: &'a [String],
}

impl ValidatedResponse<'_> {
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn route(
        self,
        peer: PeerId,
        traffic: &traffic_cop::TrafficCop,
        metrics: &Arc<NockchainP2PMetrics>,
        driver_state: &Arc<Mutex<P2PState>>,
        swarm_actions: &mut SwarmActionDispatcher<'_>,
        remaining_nodes: &mut usize,
        fallback_height: &mut Option<u64>,
    ) -> Result<(), NockAppError> {
        match self {
            Self::Fact(fact) => {
                route_response_fact_with_dispatcher(
                    peer, fact, traffic, metrics, driver_state, swarm_actions,
                )
                .await
            }
            Self::Bundle(bundle) => {
                bundle
                    .route(
                        peer,
                        traffic,
                        metrics,
                        driver_state,
                        swarm_actions,
                        BlockSource::Gossip,
                        remaining_nodes,
                    )
                    .await
            }
            Self::Range(blocks) => {
                for bundle in blocks {
                    *fallback_height = Some(bundle.height);
                    bundle
                        .route(
                            peer,
                            traffic,
                            metrics,
                            driver_state,
                            swarm_actions,
                            BlockSource::Prefetch,
                            remaining_nodes,
                        )
                        .await?;
                }
                Ok(())
            }
        }
    }
}

impl ValidatedBundle<'_> {
    #[allow(clippy::too_many_arguments)]
    async fn route(
        self,
        peer: PeerId,
        traffic: &traffic_cop::TrafficCop,
        metrics: &Arc<NockchainP2PMetrics>,
        driver_state: &Arc<Mutex<P2PState>>,
        swarm_actions: &mut SwarmActionDispatcher<'_>,
        block_source: BlockSource,
        remaining_nodes: &mut usize,
    ) -> Result<(), NockAppError> {
        // Stream txs rather than retaining every decoded slab. They must
        // reach the kernel before the block, or it will request them again.
        for bundled in self.tx_envelopes {
            let tx_fact =
                NockchainFact::from_message_bytes_with_budget(&bundled.message, remaining_nodes)?;
            match &tx_fact {
                NockchainFact::HeardTx(decoded_id, _) if decoded_id == &bundled.tx_id => {}
                _ => {
                    return Err(NockAppError::OtherError(format!(
                        "bundled tx envelope id {} did not match decoded heard-tx",
                        bundled.tx_id
                    )));
                }
            }
            route_response_fact_with_dispatcher(
                peer, tx_fact, traffic, metrics, driver_state, swarm_actions,
            )
            .await?;
        }

        route_response_fact_with_source_with_dispatcher(
            peer, self.block_fact, traffic, metrics, driver_state, swarm_actions, block_source,
        )
        .await?;

        if !self.unincluded_tx_ids.is_empty() {
            driver_state
                .lock()
                .await
                .track_tx_ids_and_peer(self.unincluded_tx_ids.iter().cloned(), peer);
            trace!(
                peer = %peer,
                unincluded_count = self.unincluded_tx_ids.len(),
                "Recorded source hints for bundle remainder"
            );
        }
        Ok(())
    }
}

pub(crate) fn response_envelope_from_result_message(
    message: &[u8],
) -> Result<ResponseEnvelope, NockAppError> {
    // This jam is from a local kernel scry, not a peer's response.
    let mut slab = NounSlab::new();
    let mut remaining_nodes = NETWORK_CUE_MAX_NODES;
    slab.cue_into_with_node_budget(message, &mut remaining_nodes, usize::MAX)?;
    let fact = NockchainFact::from_owned_noun_slab(slab)?;
    let envelope = match fact {
        NockchainFact::HeardBlock(block_id, _) => ResponseEnvelope::heard_block(block_id, message),
        NockchainFact::HeardTx(tx_id, _) => ResponseEnvelope::heard_tx(tx_id, message),
        NockchainFact::HeardElders(_, _, _) => ResponseEnvelope::heard_elders(message),
    };
    envelope.validate()?;
    Ok(envelope)
}

#[cfg(test)]
pub(crate) fn response_fact_from_result_message(
    message: &[u8],
) -> Result<NockchainFact, NockAppError> {
    NockchainFact::from_message_bytes(message)
}

fn response_envelope_matches_fact(envelope: &ResponseEnvelope, fact: &NockchainFact) -> bool {
    match fact {
        NockchainFact::HeardBlock(block_id, _) => {
            envelope.kind == EnvelopeKind::HeardBlock
                && envelope.block_id.as_deref() == Some(block_id.as_str())
                && envelope.tx_id.is_none()
        }
        NockchainFact::HeardTx(tx_id, _) => {
            envelope.kind == EnvelopeKind::HeardTx
                && envelope.tx_id.as_deref() == Some(tx_id.as_str())
                && envelope.block_id.is_none()
        }
        NockchainFact::HeardElders(_, _, _) => {
            envelope.kind == EnvelopeKind::HeardElders
                && envelope.block_id.is_none()
                && envelope.tx_id.is_none()
        }
    }
}

#[cfg(test)]
pub(crate) fn response_fact_from_envelope(
    envelope: &ResponseEnvelope,
) -> Result<NockchainFact, NockAppError> {
    envelope.validate()?;
    let mut remaining_nodes = NETWORK_CUE_MAX_NODES;
    decode_matching_fact(envelope, &mut remaining_nodes)
}

fn decode_matching_fact(
    envelope: &ResponseEnvelope,
    remaining_nodes: &mut usize,
) -> Result<NockchainFact, NockAppError> {
    let fact = NockchainFact::from_message_bytes_with_budget(&envelope.message, remaining_nodes)?;
    if !response_envelope_matches_fact(envelope, &fact) {
        return Err(NockAppError::OtherError(String::from(
            "response envelope metadata did not match payload",
        )));
    }
    Ok(fact)
}

fn validate_response_fact_for_request(
    request: &NockchainDataRequest,
    fact: &NockchainFact,
) -> Result<(), NockAppError> {
    match request {
        NockchainDataRequest::BlockByHeight(expected_height)
        | NockchainDataRequest::BlockWithTxsByHeight(expected_height) => {
            let NockchainFact::HeardBlock(_, slab) = fact else {
                return Err(response_kind_mismatch(request));
            };
            let actual_height = heard_block_height_from_fact_poke(slab)?;
            if actual_height != *expected_height {
                return Err(NockAppError::OtherError(format!(
                    "heard-block response height {actual_height} did not match requested height {expected_height}",
                )));
            }
            Ok(())
        }
        NockchainDataRequest::RawTransactionById(expected_tx_id, _) => {
            let NockchainFact::HeardTx(tx_id, _) = fact else {
                return Err(response_kind_mismatch(request));
            };
            if tx_id != expected_tx_id {
                return Err(NockAppError::OtherError(format!(
                    "heard-tx response id {tx_id} did not match requested tx {expected_tx_id}",
                )));
            }
            Ok(())
        }
        NockchainDataRequest::EldersById(_, _, _) => match fact {
            NockchainFact::HeardElders(_, _, _) => Ok(()),
            _ => Err(response_kind_mismatch(request)),
        },
        NockchainDataRequest::BlockRangeWithTxs { .. } => Err(response_kind_mismatch(request)),
    }
}

fn response_kind_mismatch(request: &NockchainDataRequest) -> NockAppError {
    NockAppError::OtherError(format!(
        "response fact kind did not match request kind {:?}",
        request
    ))
}

pub(crate) fn validate_response_envelope_for_request(
    request: &NockchainDataRequest,
    envelope: &ResponseEnvelope,
) -> Result<(), NockAppError> {
    envelope.validate()?;
    let mut remaining_nodes = response_item_cue_budget(envelope.kind, BATCH_RESPONSE_CUE_MAX_NODES);
    decode_response_envelope_for_request(request, envelope, &mut remaining_nodes).map(|_| ())
}

/// Decode and match an envelope whose container shape has already been
/// validated. Retain block facts so height validation and routing share a cue.
pub(crate) fn decode_response_envelope_for_request<'a>(
    request: &NockchainDataRequest,
    envelope: &'a ResponseEnvelope,
    remaining_nodes: &mut usize,
) -> Result<ValidatedResponse<'a>, NockAppError> {
    let expected_kind = expected_envelope_kind(request);
    if envelope.kind != expected_kind {
        return Err(NockAppError::OtherError(format!(
            "response envelope kind {:?} did not match requested kind {:?}",
            envelope.kind, expected_kind
        )));
    }

    match request {
        NockchainDataRequest::BlockWithTxsByHeight(height) => {
            Ok(ValidatedResponse::Bundle(decode_bundle_block(
                envelope.block_id.as_deref().ok_or_else(|| {
                    NockAppError::OtherError(String::from(
                        "heard-block-with-txs envelope missing block_id",
                    ))
                })?,
                &envelope.message,
                envelope.tx_envelopes.as_deref().ok_or_else(|| {
                    NockAppError::OtherError(String::from(
                        "heard-block-with-txs envelope missing tx_envelopes",
                    ))
                })?,
                envelope.unincluded_tx_ids.as_deref().ok_or_else(|| {
                    NockAppError::OtherError(String::from(
                        "heard-block-with-txs envelope missing unincluded_tx_ids",
                    ))
                })?,
                *height,
                remaining_nodes,
            )?))
        }
        NockchainDataRequest::BlockRangeWithTxs { start_height, len } => {
            let blocks = envelope.range_blocks.as_deref().ok_or_else(|| {
                NockAppError::OtherError(String::from(
                    "heard-block-range-with-txs envelope missing range_blocks",
                ))
            })?;
            if blocks.len() > usize::from(*len) {
                return Err(NockAppError::OtherError(format!(
                    "range response length {} exceeded requested length {len}",
                    blocks.len(),
                )));
            }
            let mut validated = Vec::with_capacity(blocks.len());
            for (offset, block) in blocks.iter().enumerate() {
                // The validated wire list contains at most u8::MAX blocks.
                let height = start_height.checked_add(offset as u64).ok_or_else(|| {
                    NockAppError::OtherError(String::from("range response height overflowed"))
                })?;
                validated.push(decode_bundle_block(
                    &block.block_id, &block.block_message, &block.tx_envelopes,
                    &block.unincluded_tx_ids, height, remaining_nodes,
                )?);
            }
            Ok(ValidatedResponse::Range(validated))
        }
        _ => {
            let fact = decode_matching_fact(envelope, remaining_nodes)?;
            validate_response_fact_for_request(request, &fact)?;
            Ok(ValidatedResponse::Fact(fact))
        }
    }
}

fn expected_envelope_kind(request: &NockchainDataRequest) -> EnvelopeKind {
    match request {
        NockchainDataRequest::BlockByHeight(_) => EnvelopeKind::HeardBlock,
        NockchainDataRequest::RawTransactionById(_, _) => EnvelopeKind::HeardTx,
        NockchainDataRequest::EldersById(_, _, _) => EnvelopeKind::HeardElders,
        NockchainDataRequest::BlockWithTxsByHeight(_) => EnvelopeKind::HeardBlockWithTxs,
        NockchainDataRequest::BlockRangeWithTxs { .. } => EnvelopeKind::HeardBlockRangeWithTxs,
    }
}

fn decode_bundle_block<'a>(
    block_id: &str,
    message: &[u8],
    tx_envelopes: &'a [BundledTxEnvelope],
    unincluded_tx_ids: &'a [String],
    height: u64,
    remaining_nodes: &mut usize,
) -> Result<ValidatedBundle<'a>, NockAppError> {
    let block_fact = NockchainFact::from_message_bytes_with_budget(message, remaining_nodes)?;
    let NockchainFact::HeardBlock(decoded_id, fact_poke) = &block_fact else {
        return Err(NockAppError::OtherError(String::from(
            "bundle block message did not decode as heard-block",
        )));
    };
    if decoded_id != block_id {
        return Err(NockAppError::OtherError(format!(
            "bundle block id {block_id} did not match decoded block id {decoded_id}",
        )));
    }
    let actual_height = heard_block_height_from_fact_poke(fact_poke)?;
    if actual_height != height {
        return Err(NockAppError::OtherError(format!(
            "bundle block height {actual_height} did not match expected height {height}",
        )));
    }
    if !tx_envelopes.is_empty() || !unincluded_tx_ids.is_empty() {
        let committed_tx_ids: BTreeSet<String> = heard_block_tx_ids_from_fact_poke(fact_poke)?
            .into_iter()
            .collect();
        for bundled in tx_envelopes {
            if !committed_tx_ids.contains(&bundled.tx_id) {
                return Err(NockAppError::OtherError(format!(
                    "bundled tx_id {} is not committed in block {block_id}",
                    bundled.tx_id
                )));
            }
        }
        for tx_id in unincluded_tx_ids {
            if !committed_tx_ids.contains(tx_id) {
                return Err(NockAppError::OtherError(format!(
                    "unincluded tx_id {tx_id} is not committed in block {block_id}"
                )));
            }
        }
    }
    Ok(ValidatedBundle {
        block_fact,
        height,
        tx_envelopes,
        unincluded_tx_ids,
    })
}

pub(crate) fn response_fact_trace_summary(response: &NockchainFact) -> String {
    match response {
        NockchainFact::HeardBlock(block_id, _) => {
            format!("heard-block block_id={block_id}")
        }
        NockchainFact::HeardTx(tx_id, _) => {
            format!("heard-tx tx_id={tx_id}")
        }
        NockchainFact::HeardElders(oldest_height, block_ids, _) => {
            let head_block_id = block_ids.first().map(String::as_str).unwrap_or("-");
            format!(
                "heard-elders oldest_height={oldest_height} ancestor_count={} head_block_id={head_block_id}",
                block_ids.len()
            )
        }
    }
}
pub(crate) fn batch_request_item_ids(
    request_context: Option<&OutboundRequestContext>,
) -> Option<BTreeSet<u32>> {
    match request_context.map(|context| &context.request) {
        Some(NockchainRequest::BatchRequest { items, .. }) => {
            Some(items.iter().map(|item| item.item_id).collect())
        }
        Some(NockchainRequest::AuthenticatedGossip { .. }) | None => None,
    }
}

pub(crate) fn missing_batch_result_item_ids(
    expected_item_ids: &BTreeSet<u32>,
    observed_item_ids: &BTreeSet<u32>,
) -> BTreeSet<u32> {
    expected_item_ids
        .difference(observed_item_ids)
        .copied()
        .collect()
}
