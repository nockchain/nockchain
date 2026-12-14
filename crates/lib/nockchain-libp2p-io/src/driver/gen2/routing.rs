use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use libp2p::PeerId;
use nockapp::driver::{NativePokeObserver, PokeResult};
use nockapp::noun::slab::NounSlab;
use nockapp::NockAppError;
use nockvm::noun::NounHandle;
use noun_serde::NounSerdeDecodeExt;
use tokio::sync::{mpsc, oneshot, Mutex};
use tracing::{debug, info, trace, warn};

use crate::driver::gen2::*;
use crate::driver::{Libp2pWire, SwarmAction, SwarmActionDispatcher};
use crate::messages::{block_id_from_page, NockchainFact, FACT_POKE_VERSION};
use crate::metrics::NockchainP2PMetrics;
use crate::p2p_state::{BlockSource, P2PState};
use crate::traffic_cop;

struct RouteDispatchState {
    active: AtomicBool,
    processing_started: AtomicBool,
}

struct RouteDispatchLifetime(Arc<RouteDispatchState>);

impl Drop for RouteDispatchLifetime {
    fn drop(&mut self) {
        self.0.active.store(false, Ordering::Release);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ResponseProcessingGate {
    HeardBlock(String),
    HeardTx(String),
    HeardElders,
}
pub(crate) fn response_processing_gate_name(
    response_gate: &ResponseProcessingGate,
) -> &'static str {
    match response_gate {
        ResponseProcessingGate::HeardBlock(_) => "heard-block",
        ResponseProcessingGate::HeardTx(_) => "heard-tx",
        ResponseProcessingGate::HeardElders => "heard-elders",
    }
}

impl From<&NockchainFact> for ResponseProcessingGate {
    fn from(response: &NockchainFact) -> Self {
        match response {
            NockchainFact::HeardBlock(id, _) => Self::HeardBlock(id.clone()),
            NockchainFact::HeardTx(id, _) => Self::HeardTx(id.clone()),
            NockchainFact::HeardElders(_, _, _) => Self::HeardElders,
        }
    }
}

#[cfg(test)]
pub(crate) fn checkpoint_route_trace_enabled() -> bool {
    std::env::var_os("REQ_RES_GEN2_ROUTE_TRACE").is_some()
}

#[cfg(test)]
pub(crate) fn checkpoint_route_trace(event: &str, block_id: &str, detail: String) {
    if checkpoint_route_trace_enabled() {
        eprintln!("req-res-route-trace: {event} block_id={block_id} {detail}");
    }
}
pub(crate) fn should_process_response(
    response_gate: &ResponseProcessingGate,
    state: &mut P2PState,
    metrics: &NockchainP2PMetrics,
    allow_seen_block_replay: bool,
) -> bool {
    match response_gate {
        ResponseProcessingGate::HeardBlock(block_id) => {
            let should_process = if allow_seen_block_replay {
                state.try_start_processing_block_with_seen_replay(block_id, true)
            } else {
                state.try_start_processing_block(block_id)
            };
            if !should_process {
                trace!("Block already seen, not processing: {:?}", block_id);
                metrics.block_seen_cache_hits.increment();
                #[cfg(test)]
                checkpoint_route_trace(
                    "gate",
                    block_id,
                    format!("allowed=false seen_blocks={}", state.seen_blocks.len()),
                );
                false
            } else {
                trace!("block not seen, processing: {:?}", block_id);
                metrics.block_seen_cache_misses.increment();
                #[cfg(test)]
                checkpoint_route_trace(
                    "gate",
                    block_id,
                    format!("allowed=true seen_blocks={}", state.seen_blocks.len()),
                );
                true
            }
        }
        ResponseProcessingGate::HeardTx(tx_id) => {
            if !state.try_start_processing_tx(tx_id) {
                trace!("Tx already seen, not processing: {:?}", tx_id);
                metrics.tx_seen_cache_hits.increment();
                false
            } else {
                trace!("tx not seen, processing: {:?}", tx_id);
                metrics.tx_seen_cache_misses.increment();
                true
            }
        }
        // heard-elders is a recovery trigger, not a content cache. The kernel
        // can legitimately emit the same follow-up request again until it
        // makes progress, so dropping identical elders responses here changes
        // recovery semantics.
        ResponseProcessingGate::HeardElders => true,
    }
}

pub(crate) async fn cancel_response_processing_gate(
    driver_state: &Arc<Mutex<P2PState>>,
    response_gate: &ResponseProcessingGate,
) {
    let mut state_guard = driver_state.lock().await;
    match response_gate {
        ResponseProcessingGate::HeardBlock(block_id) => {
            state_guard.cancel_processing_block(block_id);
        }
        ResponseProcessingGate::HeardTx(tx_id) => {
            state_guard.cancel_processing_tx(tx_id);
        }
        ResponseProcessingGate::HeardElders => {}
    }
}

pub(crate) async fn route_response_fact_with_dispatcher(
    peer: PeerId,
    response: NockchainFact,
    traffic: &traffic_cop::TrafficCop,
    metrics: &Arc<NockchainP2PMetrics>,
    driver_state: &Arc<Mutex<P2PState>>,
    swarm_actions: &mut SwarmActionDispatcher<'_>,
) -> Result<(), NockAppError> {
    route_response_fact_with_source_with_dispatcher(
        peer,
        response,
        traffic,
        metrics,
        driver_state,
        swarm_actions,
        BlockSource::Gossip,
    )
    .await
}

pub(crate) async fn route_response_fact_with_source_with_dispatcher(
    peer: PeerId,
    mut response: NockchainFact,
    traffic: &traffic_cop::TrafficCop,
    metrics: &Arc<NockchainP2PMetrics>,
    driver_state: &Arc<Mutex<P2PState>>,
    _swarm_actions: &mut SwarmActionDispatcher<'_>,
    block_source: BlockSource,
) -> Result<(), NockAppError> {
    // A future block can be deferred before its kernel poke. Retain its
    // source now so a later gossip effect can avoid sending it back.
    let received_block_id = match &response {
        NockchainFact::HeardBlock(block_id, _) => Some(block_id.clone()),
        _ => None,
    };
    if let Some(block_id) = received_block_id.as_deref() {
        driver_state
            .lock()
            .await
            .record_block_echo_source(peer, block_id);
    }
    if let Some((block_id, height)) = future_heard_block_details(&response)? {
        let heard_block_tx_ids = match &response {
            NockchainFact::HeardBlock(_, fact_poke) => {
                match heard_block_tx_ids_from_fact_poke(fact_poke) {
                    Ok(tx_ids) => Some(tx_ids),
                    Err(err) => {
                        warn!(
                            peer = %peer,
                            error = ?err,
                            "failed to extract tx source hints from deferred heard-block response"
                        );
                        None
                    }
                }
            }
            _ => None,
        };
        let mut state_guard = driver_state.lock().await;
        let frontier = state_guard.first_negative;
        if height > frontier {
            let tx_hint_count = if let Some(tx_ids) = heard_block_tx_ids.as_ref() {
                state_guard.track_tx_ids_and_peer(tx_ids.iter().cloned(), peer);
                tx_ids.len()
            } else {
                0
            };
            let inserted = state_guard.defer_heard_block_with_source(
                peer,
                height,
                block_id.clone(),
                response,
                block_source,
            );
            drop(state_guard);
            trace!(
                peer = %peer,
                block_id = %block_id,
                height,
                frontier,
                inserted,
                tx_hint_count,
                "Deferred future heard-block until seen frontier advances"
            );
            return Ok(());
        }
    }
    let mut retirement = None;
    route_ready_response_fact_with_dispatcher(
        peer, &mut response, traffic, metrics, driver_state, None, &mut retirement,
    )
    .await
}

fn page_digest(page: NounHandle<'_>) -> Option<[u64; 5]> {
    block_id_from_page(page)
        .ok()?
        .noun()
        .decode(page.space())
        .ok()
}

// Borrow the selected page from this poke's effects, before historical
// gossip suppression. A pending head, a side branch or an Ack is not enough.
fn selected_head_page(effect: NounHandle<'_>) -> Option<NounHandle<'_>> {
    let effect = effect.as_cell().ok()?;
    if !effect.head().eq_bytes(b"gossip") {
        return None;
    }
    let envelope = effect.tail().as_cell().ok()?;
    let context = envelope.head().as_cell().ok()?;
    let phase = context.tail().as_cell().ok()?;
    if !context.head().eq_bytes(b"chain")
        || !phase.head().eq_bytes(b"new-head")
        || phase.tail().as_atom().ok()?.as_u64().ok()? != 0
    {
        return None;
    }
    let fact = envelope.tail().as_cell().ok()?;
    let payload = fact.tail().as_cell().ok()?;
    (fact.head().as_atom().ok()?.as_u64().ok()? == FACT_POKE_VERSION
        && payload.head().eq_bytes(b"heard-block"))
    .then(|| payload.tail())
}

fn block_selection_observer(
    poke: &NounSlab,
    height: u64,
) -> Option<((u64, Arc<OnceLock<Instant>>), NativePokeObserver)> {
    let space = poke.noun_space();
    let fact = unsafe { *poke.root() }.in_space(&space).as_cell().ok()?;
    let payload = fact.tail().as_cell().ok()?.tail().as_cell().ok()?;
    let digest = page_digest(payload.tail())?;
    let selection = Arc::new(OnceLock::new());
    let confirmed = Arc::clone(&selection);
    let observer =
        NativePokeObserver::new(traffic_cop::observation_time_us, move |_, _, result| {
            let Ok(effects) = result else { return };
            let space = effects.noun_space();
            let mut list = unsafe { *effects.root() }.in_space(&space);
            while let Ok(cell) = list.as_cell() {
                list = cell.tail();
                if let Some(page) = selected_head_page(cell.head()) {
                    if page_digest(page) == Some(digest)
                        && super::frontier::block_height_from_page_noun(page).ok() == Some(height)
                    {
                        let _ = confirmed.set(Instant::now());
                        break;
                    }
                }
            }
        });
    Some(((height, selection), observer))
}

/// Route a fact already admitted at the current frontier. An exclusive loan
/// keeps the original Send-only noun slab available if routing is cancelled.
pub(crate) async fn route_ready_response_fact_with_dispatcher(
    peer: PeerId,
    response: &mut NockchainFact,
    traffic: &traffic_cop::TrafficCop,
    metrics: &Arc<NockchainP2PMetrics>,
    driver_state: &Arc<Mutex<P2PState>>,
    deferred_lease_height: Option<u64>,
    retirement: &mut Option<oneshot::Receiver<Duration>>,
) -> Result<(), NockAppError> {
    let received_block_id = match response {
        NockchainFact::HeardBlock(block_id, _) => Some(block_id.clone()),
        _ => None,
    };
    #[cfg(test)]
    let trace_block_id = received_block_id.clone();
    // The peer answered, so free its elders slot for the walk's next step.
    if matches!(response, NockchainFact::HeardElders(..)) {
        driver_state.lock().await.clear_elders_inflight(&peer);
    }
    let received_block_height = match response {
        NockchainFact::HeardBlock(_, fact_poke) => {
            heard_block_height_from_fact_poke(fact_poke).ok()
        }
        _ => None,
    };
    let response_summary = response_fact_trace_summary(response);
    let heard_block_tx_ids = match response {
        NockchainFact::HeardBlock(_, fact_poke) => {
            match heard_block_tx_ids_from_fact_poke(fact_poke) {
                Ok(tx_ids) => Some(tx_ids),
                Err(err) => {
                    warn!(
                        peer = %peer,
                        error = ?err,
                        "failed to extract tx source hints from heard-block response"
                    );
                    None
                }
            }
        }
        _ => None,
    };
    let state_arc = driver_state.clone();
    let metrics_arc = metrics.clone();
    let response_gate = ResponseProcessingGate::from(&*response);
    let response_gate_name = response_processing_gate_name(&response_gate);
    let response_gate_for_enable = response_gate.clone();
    // A seen block may be replayed to the kernel when the kernel has asked
    // for its height, or when it sits exactly at the driver's frontier
    // (`first_negative` is the next height the kernel has not validated).
    // The frontier block is the one the kernel needs to make progress; if
    // it was marked seen by a null-height `%seen %block` (pending on
    // missing txs) and the kernel went idle, gating it permanently freezes
    // the frontier and defers every later block.
    let allow_seen_block_replay = if let Some(height) = received_block_height {
        let state_guard = driver_state.lock().await;
        state_guard.has_kernel_block_height_request(height) || height == state_guard.first_negative
    } else {
        false
    };
    let (selection, observer) = received_block_height
        .and_then(|height| block_selection_observer(response.fact_poke(), height))
        .unzip();
    let dispatch_lifetime = RouteDispatchLifetime(Arc::new(RouteDispatchState {
        active: AtomicBool::new(true),
        processing_started: AtomicBool::new(false),
    }));
    let dispatch_for_enable = Arc::clone(&dispatch_lifetime.0);
    trace!(
        peer = %peer,
        response = %response_summary,
        response_gate = response_gate_name,
        "Routing req-res response fact to kernel"
    );
    let enable: Pin<Box<dyn Future<Output = bool> + Send>> = Box::pin(async move {
        let mut state_guard = state_arc.lock().await;
        // Check after acquiring the lock: cancellation may have happened
        // while this queued action waited for state.
        if !dispatch_for_enable.active.load(Ordering::Acquire) {
            return false;
        }
        if let Some(height) = deferred_lease_height {
            let ResponseProcessingGate::HeardBlock(block_id) = &response_gate_for_enable else {
                return false;
            };
            if !state_guard.has_deferred_heard_block_lease(height, block_id) {
                return false;
            }
        }
        let should_process = should_process_response(
            &response_gate_for_enable, &mut state_guard, &metrics_arc, allow_seen_block_replay,
        );
        if should_process {
            if let (Some((height, selection)), ResponseProcessingGate::HeardBlock(block_id)) =
                (selection, &response_gate_for_enable)
            {
                state_guard.watch_direct_block_selection(peer, block_id, height, selection);
            }
            dispatch_for_enable
                .processing_started
                .store(true, Ordering::Relaxed);
        }
        should_process
    });

    let wire = if deferred_lease_height.is_some() {
        traffic_cop::HighPriorityWire::DeferredBlock(peer)
    } else {
        traffic_cop::HighPriorityWire::Peer(Libp2pWire::Response(peer))
    };
    let poke_slab = response.fact_poke().clone();

    let (timing, timing_rx) = tokio::sync::oneshot::channel();
    *retirement = Some(timing_rx);
    let route_started = Instant::now();
    let poke_result = traffic
        .poke_high_priority_observed(wire, poke_slab, enable, Some(timing), observer)
        .await;
    // Timing channel drop is not a task-level error: the traffic cop may
    // have gated the poke before dispatch, in which case `poke_result` is
    // `Ok(Nack)` and the downstream gate-hit / nack accounting still needs
    // to run. Treat a missing timing value as "unknown" and keep going.
    let elapsed = match retirement
        .take()
        .expect("queued route retirement receiver")
        .await
    {
        Ok(elapsed) => elapsed,
        Err(err) => {
            trace!(
                peer = %peer,
                response = %response_summary,
                response_gate = response_gate_name,
                error = ?err,
                "Req-res response fact timing channel dropped before completion"
            );
            Duration::from_nanos(0)
        }
    };
    let route_elapsed = route_started.elapsed();
    let traffic_cop_wait = route_elapsed
        .checked_sub(elapsed)
        .unwrap_or_else(|| Duration::from_nanos(0));
    let poke_result_label = match &poke_result {
        Ok(PokeResult::Ack) => "ack",
        Ok(PokeResult::Nack) => "nack",
        Err(NockAppError::MPSCFullError(_)) => "backpressure",
        Err(_) => "error",
    };
    info!(
        target: "nockchain::kernel_timing",
        monotonic_us = traffic_cop::observation_time_us(),
        peer = %peer,
        response = %response_summary,
        response_gate = response_gate_name,
        block_id = %received_block_id.as_deref().unwrap_or(""),
        block_height = ?received_block_height,
        route_total_ms = route_elapsed.as_secs_f64() * 1_000.0,
        traffic_cop_wait_ms = traffic_cop_wait.as_secs_f64() * 1_000.0,
        kernel_poke_ms = elapsed.as_secs_f64() * 1_000.0,
        poke_result = poke_result_label,
        "Req-res response fact kernel timing"
    );
    trace!(
        peer = %peer,
        response = %response_summary,
        response_gate = response_gate_name,
        elapsed_ms = elapsed.as_secs_f64() * 1_000.0,
        "Completed req-res response fact kernel poke"
    );
    #[cfg(test)]
    if let Some(block_id) = trace_block_id.as_deref() {
        checkpoint_route_trace(
            "poke-complete",
            block_id,
            format!("elapsed_ms={:.3}", elapsed.as_secs_f64() * 1_000.0),
        );
    }

    match response {
        NockchainFact::HeardBlock(..) => {
            metrics.heard_block_poke_time.add_timing(&elapsed);
        }
        NockchainFact::HeardTx(..) => {
            metrics.heard_tx_poke_time.add_timing(&elapsed);
        }
        NockchainFact::HeardElders(..) => {
            metrics.heard_elders_poke_time.add_timing(&elapsed);
        }
    }

    match poke_result {
        Ok(PokeResult::Ack) => {
            // Release the processing claim for heard-tx as well as
            // heard-block. The kernel acks a heard-tx without emitting
            // `%seen %tx` whenever it discards the tx (inputs not in
            // heaviest balance, inputs spent, context-invalid). Holding the
            // claim past the ack turns any such discard into a permanent
            // gate: the tx can never be redelivered, and a pending block
            // waiting on it can never complete.
            // Seen dedupe stays driven by `%seen` effects only.
            if dispatch_lifetime
                .0
                .processing_started
                .load(Ordering::Relaxed)
            {
                cancel_response_processing_gate(driver_state, &response_gate).await;
            }
            trace!(
                peer = %peer,
                response = %response_summary,
                "Req-res response fact accepted by kernel"
            );
            #[cfg(test)]
            if let Some(block_id) = trace_block_id.as_deref() {
                checkpoint_route_trace("poke-result", block_id, String::from("result=ack"));
            }
            match response {
                NockchainFact::HeardBlock(..) => {
                    metrics.responses_acked_heard_block.increment();
                }
                NockchainFact::HeardTx(..) => {
                    metrics.responses_acked_heard_tx.increment();
                }
                NockchainFact::HeardElders(..) => {
                    metrics.responses_acked_heard_elders.increment();
                }
            }
            if let Some(block_id) = received_block_id.as_deref() {
                let mut state_guard = driver_state.lock().await;
                state_guard.record_block_received(peer, block_id);
                if let Some(tx_ids) = heard_block_tx_ids.as_ref() {
                    state_guard.track_tx_ids_and_peer(tx_ids.iter().cloned(), peer);
                }
                // Phase 5: a successful kernel-acked block at this height
                // resets the per-height retry budget; future failures
                // start fresh.
                if let Some(height) = received_block_height {
                    state_guard.clear_block_height_failure(height);
                }
            }
        }
        Ok(PokeResult::Nack) => {
            if dispatch_lifetime
                .0
                .processing_started
                .load(Ordering::Relaxed)
            {
                cancel_response_processing_gate(driver_state, &response_gate).await;
            }
            trace!(
                peer = %peer,
                response = %response_summary,
                "Req-res response fact nacked before kernel processing"
            );
            #[cfg(test)]
            if let Some(block_id) = trace_block_id.as_deref() {
                checkpoint_route_trace("poke-result", block_id, String::from("result=nack"));
            }
            match response {
                NockchainFact::HeardBlock(..) => {
                    metrics.responses_nacked_heard_block.increment();
                }
                NockchainFact::HeardTx(id, _) => {
                    debug!("Poke response nacked for heard-tx id: {:?}", id);
                    metrics.responses_nacked_heard_tx.increment();
                }
                NockchainFact::HeardElders(oldest, block_ids, _) => {
                    debug!(
                        "Poke response heard-elders nacked for block height {:?} with ancestors {:?}",
                        oldest, block_ids
                    );
                    metrics.responses_nacked_heard_elders.increment();
                }
            }
            trace!("handle_request_response: Poke failed");
            return Ok(());
        }
        Err(NockAppError::MPSCFullError(act)) => {
            if dispatch_lifetime
                .0
                .processing_started
                .load(Ordering::Relaxed)
            {
                cancel_response_processing_gate(driver_state, &response_gate).await;
            }
            #[cfg(test)]
            if let Some(block_id) = trace_block_id.as_deref() {
                checkpoint_route_trace(
                    "poke-result",
                    block_id,
                    String::from("result=backpressure"),
                );
            }
            trace!(
                peer = %peer,
                response = %response_summary,
                decision = queue_saturation_decision(QueueSaturationPath::ResponseRoute),
                saturation_path = queue_saturation_path(QueueSaturationPath::ResponseRoute),
                "handle_request_response: Response dropped due to backpressure."
            );
            metrics.responses_dropped.increment();
            return Err(NockAppError::MPSCFullError(act));
        }
        Err(err) => {
            if dispatch_lifetime
                .0
                .processing_started
                .load(Ordering::Relaxed)
            {
                cancel_response_processing_gate(driver_state, &response_gate).await;
            }
            #[cfg(test)]
            if let Some(block_id) = trace_block_id.as_deref() {
                checkpoint_route_trace("poke-result", block_id, String::from("result=error"));
            }
            trace!(
                peer = %peer,
                response = %response_summary,
                error = ?err,
                "Error routing req-res response fact to kernel"
            );
            match response {
                NockchainFact::HeardBlock(height, _) => {
                    debug!(
                        "Poke response error for heard-block at height: {:?}",
                        height
                    );
                    metrics.responses_erred_heard_block.increment();
                }
                NockchainFact::HeardTx(id, _) => {
                    debug!("Poke response error for heard-tx id: {:?}", id);
                    metrics.responses_erred_heard_tx.increment();
                }
                NockchainFact::HeardElders(oldest, block_ids, _) => {
                    debug!(
                        "Poke response error for heard-elders for block height {:?} with ancestors {:?}",
                        oldest, block_ids
                    );
                    metrics.responses_erred_heard_elders.increment();
                }
            }
            trace!("Error sending poke");
        }
    }
    trace!("handle_request_response: Poke successful");
    Ok(())
}

pub(crate) async fn route_response_fact(
    peer: PeerId,
    response: NockchainFact,
    traffic: &traffic_cop::TrafficCop,
    metrics: &Arc<NockchainP2PMetrics>,
    driver_state: &Arc<Mutex<P2PState>>,
    swarm_tx: &mpsc::Sender<SwarmAction>,
) -> Result<(), NockAppError> {
    let mut swarm_actions = SwarmActionDispatcher::Channel(swarm_tx);
    route_response_fact_with_dispatcher(
        peer, response, traffic, metrics, driver_state, &mut swarm_actions,
    )
    .await
}
