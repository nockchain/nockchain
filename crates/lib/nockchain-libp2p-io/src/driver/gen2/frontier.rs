use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use libp2p::PeerId;
use nockapp::noun::slab::NounSlab;
use nockapp::NockAppError;
use nockvm::noun::{NounAllocator, NounHandle};
use tokio::sync::Mutex;
use tokio::time::Instant;
use tracing::{info, warn};

use super::routing::{route_ready_response_fact_with_dispatcher, PreparedBlock, RouteRetirement};
use crate::messages::NockchainFact;
use crate::metrics::NockchainP2PMetrics;
use crate::p2p_state::{DeferredFlushEntry, P2PState};
use crate::tip5_util::tip5_hash_to_base58;
use crate::traffic_cop;

const TIP5_ZSET_MAX_ITEMS: usize = 65_536;
const TIP5_ZSET_MAX_STACK: usize = 65_536;
const DEFERRED_RETRY_DELAY: Duration = Duration::from_millis(100);

pub(crate) async fn track_future_heard_block_tx_hints(
    peer: PeerId,
    tx_ids: &[String],
    driver_state: &Arc<Mutex<P2PState>>,
) -> Result<usize, NockAppError> {
    let mut state_guard = driver_state.lock().await;
    state_guard.track_tx_ids_and_peer(tx_ids.iter().cloned(), peer);
    Ok(tx_ids.len())
}
pub(crate) fn heard_block_tx_ids_from_fact_poke(
    fact_poke: &NounSlab,
) -> Result<Vec<String>, NockAppError> {
    let space = fact_poke.noun_space();
    let fact = unsafe { *fact_poke.root() }.in_space(&space);
    let fact_cell = fact.as_cell()?;
    if !fact_cell.head().eq_bytes(b"fact") {
        return Err(NockAppError::OtherError(String::from(
            "fact poke missing %fact tag",
        )));
    }

    let response = fact_cell.tail().as_cell()?.tail();
    let response_cell = response.as_cell()?;
    if !response_cell.head().eq_bytes(b"heard-block") {
        return Err(NockAppError::OtherError(String::from(
            "fact poke missing %heard-block tag",
        )));
    }

    let tx_ids = page_tx_ids_noun(response_cell.tail())?;
    let mut tx_id_strings = Vec::new();
    collect_tip5_zset_strings(tx_ids, &mut tx_id_strings)?;
    Ok(tx_id_strings)
}

pub(crate) fn heard_block_height_from_fact_poke(fact_poke: &NounSlab) -> Result<u64, NockAppError> {
    let space = fact_poke.noun_space();
    let fact = unsafe { *fact_poke.root() }.in_space(&space);
    let fact_cell = fact.as_cell()?;
    if !fact_cell.head().eq_bytes(b"fact") {
        return Err(NockAppError::OtherError(String::from(
            "fact poke missing %fact tag",
        )));
    }

    let response = fact_cell.tail().as_cell()?.tail();
    let response_cell = response.as_cell()?;
    if !response_cell.head().eq_bytes(b"heard-block") {
        return Err(NockAppError::OtherError(String::from(
            "fact poke missing %heard-block tag",
        )));
    }

    block_height_from_page_noun(response_cell.tail())
}
pub(crate) fn block_height_from_page_noun(page: NounHandle<'_>) -> Result<u64, NockAppError> {
    let (height_index, version_label) = match page
        .as_cell()
        .ok()
        .and_then(|cell| cell.head().as_atom().ok())
        .and_then(|atom| atom.as_u64().ok())
    {
        Some(1) => (10usize, "v1"),
        Some(version) => {
            return Err(NockAppError::OtherError(format!(
                "unsupported page version {version}",
            )));
        }
        None => (9usize, "v0"),
    };

    let mut list = page;
    for index in 0..=height_index {
        let cell = list.as_cell().map_err(|_| {
            NockAppError::OtherError(format!(
                "page {version_label} missing height field at index {height_index}",
            ))
        })?;
        if index == height_index {
            return cell.head().as_atom()?.as_u64().map_err(Into::into);
        }
        list = cell.tail();
    }

    Err(NockAppError::OtherError(format!(
        "page {version_label} missing height field at index {height_index}",
    )))
}

pub(crate) fn future_heard_block_details(
    response: &NockchainFact,
) -> Result<Option<(String, u64)>, NockAppError> {
    let NockchainFact::HeardBlock(block_id, fact_poke) = response else {
        return Ok(None);
    };

    let height = heard_block_height_from_fact_poke(fact_poke)?;
    Ok(Some((block_id.clone(), height)))
}

/// One worker owns all deferred routes. Notify retains a permit when a
/// producer makes more work eligible while a batch is in the kernel.
pub(crate) async fn run_deferred_worker(
    traffic: traffic_cop::TrafficCop,
    metrics: Arc<NockchainP2PMetrics>,
    state: Arc<Mutex<P2PState>>,
) -> Result<(), NockAppError> {
    let ready = state.lock().await.deferred_ready();
    loop {
        ready.notified().await;
        if flush_ready_deferred_heard_blocks(&traffic, &metrics, &state)
            .await
            .is_err()
        {
            // Restoration can already have supplied the next permit. Don't
            // spin on a full traffic queue, even if more blocks arrive.
            tokio::time::sleep(DEFERRED_RETRY_DELAY).await;
        }
    }
}

/// The first pending entry owns the current route until its lease is
/// released. Cancellation can also land between routing and taking the lock.
struct DeferredFlushRecovery<'a> {
    state: &'a Arc<Mutex<P2PState>>,
    pending: std::vec::IntoIter<DeferredFlushEntry>,
    retirement: Option<RouteRetirement>,
    completed: bool,
}

impl Drop for DeferredFlushRecovery<'_> {
    fn drop(&mut self) {
        if self.pending.len() == 0 {
            return;
        }
        let state = Arc::clone(self.state);
        let mut pending = std::mem::take(&mut self.pending);
        let mut retirement = self.retirement.take();
        let completed = self.completed;
        tokio::spawn(async move {
            if let Some(route) = retirement.as_mut() {
                let _ = route.wait().await;
            }
            let mut state = state.lock().await;
            if let Some(route) = retirement {
                route.release_claim(&mut state);
            }
            if completed {
                state.complete_deferred_heard_block_entry(
                    &pending.next().expect("completed entry still leased"),
                );
            }
            if pending.len() != 0 {
                state.requeue_deferred_heard_block_entries(pending);
            }
            state.wake_deferred_if_ready();
        });
    }
}

pub(crate) async fn flush_ready_deferred_heard_blocks(
    traffic: &traffic_cop::TrafficCop,
    metrics: &Arc<NockchainP2PMetrics>,
    driver_state: &Arc<Mutex<P2PState>>,
) -> Result<usize, NockAppError> {
    let mut state = driver_state.lock().await;
    let frontier_start = state.first_negative;
    let backlog_start = state.deferred_heard_block_total();
    let ready = state.take_ready_deferred_heard_block_entries();
    if ready.is_empty() {
        return Ok(0);
    }
    let ready_len = ready.len();
    let mut recovery = DeferredFlushRecovery {
        state: driver_state,
        pending: ready.into_iter(),
        retirement: None,
        completed: false,
    };
    static FLUSH_SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let flush_id = FLUSH_SEQUENCE.fetch_add(1, Ordering::Relaxed) + 1;
    let flush_start = Instant::now();
    info!(
        target: "nockchain::deferred_flush",
        monotonic_us = traffic_cop::observation_time_us(),
        flush_id, count = ready_len, frontier = frontier_start, backlog = backlog_start,
        "Flushing deferred heard-blocks at current frontier"
    );
    let mut completed = 0usize;
    while let Some(entry) = recovery.pending.as_mut_slice().first_mut() {
        if !state.has_deferred_heard_block_lease(entry.height, &entry.block_id) {
            state.complete_deferred_heard_block_entry(entry);
            recovery.pending.next();
            continue;
        }
        drop(state);
        let route_start = Instant::now();
        // A bad page is terminal; retrying the same decode error forever
        // would prevent every later ready entry from reaching its consumer.
        let validation = PreparedBlock::decode(entry.peer_id, entry.fact.fact_poke());
        let permanent_error = validation.is_err();
        let result = match validation {
            Ok(block) => {
                route_ready_response_fact_with_dispatcher(
                    entry.peer_id,
                    &mut entry.fact,
                    traffic,
                    metrics,
                    driver_state,
                    Some(block),
                    Some(entry.height),
                    &mut recovery.retirement,
                )
                .await
            }
            Err(error) => Err(error),
        };
        info!(
            target: "nockchain::deferred_flush",
            monotonic_us = traffic_cop::observation_time_us(),
            flush_id, index = completed, peer = %entry.peer_id,
            block_id = %entry.block_id, height = entry.height,
            route_total_ms = route_start.elapsed().as_secs_f64() * 1_000.0,
            outcome = if result.is_ok() { "completed" } else { "error" },
            "Completed deferred heard-block route"
        );
        recovery.completed = result.is_ok() || permanent_error;
        state = driver_state.lock().await;
        if recovery.completed {
            state.complete_deferred_heard_block_entry(entry);
            recovery.pending.next();
            recovery.completed = false;
        }
        if let Err(error) = result {
            let restored = recovery.pending.len();
            if restored != 0 {
                state.requeue_deferred_heard_block_entries(std::mem::take(&mut recovery.pending));
            }
            state.wake_deferred_if_ready();
            warn!(
                target: "nockchain::deferred_flush",
                monotonic_us = traffic_cop::observation_time_us(),
                flush_id, count = ready_len, completed, restored,
                failed_retryable = !permanent_error, error = %error,
                frontier = state.first_negative,
                frontier_delta = state.first_negative.saturating_sub(frontier_start),
                backlog = state.deferred_heard_block_total(),
                elapsed_ms = flush_start.elapsed().as_secs_f64() * 1_000.0,
                "Restored deferred heard-blocks after route error"
            );
            return Err(error);
        }
        completed += 1;
    }
    state.wake_deferred_if_ready();
    info!(
        target: "nockchain::deferred_flush",
        monotonic_us = traffic_cop::observation_time_us(),
        flush_id, count = ready_len, completed,
        frontier = state.first_negative,
        frontier_delta = state.first_negative.saturating_sub(frontier_start),
        backlog = state.deferred_heard_block_total(),
        elapsed_ms = flush_start.elapsed().as_secs_f64() * 1_000.0,
        "Completed deferred heard-block flush"
    );
    Ok(completed)
}

pub(crate) fn page_tx_ids_noun<'a>(page: NounHandle<'a>) -> Result<NounHandle<'a>, NockAppError> {
    let page_cell = page.as_cell()?;
    match page_cell.head().as_atom() {
        Ok(version_atom) => {
            let version = version_atom.as_u64()?;
            if version != 1 {
                return Err(NockAppError::OtherError(format!(
                    "unsupported page version {version}",
                )));
            }
            Ok(page_cell
                .tail()
                .as_cell()?
                .tail()
                .as_cell()?
                .tail()
                .as_cell()?
                .tail()
                .as_cell()?
                .head())
        }
        Err(_) => Ok(page_cell
            .tail()
            .as_cell()?
            .tail()
            .as_cell()?
            .tail()
            .as_cell()?
            .head()),
    }
}
pub(crate) fn collect_tip5_zset_strings(
    noun: NounHandle<'_>,
    out: &mut Vec<String>,
) -> Result<(), NockAppError> {
    let mut stack = vec![(noun, false)];
    while let Some((node, emit_value)) = stack.pop() {
        if let Ok(atom) = node.as_atom() {
            if atom.as_u64() == Ok(0) {
                continue;
            }
            return Err(NockAppError::OtherError(String::from(
                "unexpected non-zero atom in tx-id set",
            )));
        }

        let cell = node.as_cell()?;
        if emit_value {
            if out.len() >= TIP5_ZSET_MAX_ITEMS {
                return Err(NockAppError::OtherError(format!(
                    "tx-id set exceeded item budget {TIP5_ZSET_MAX_ITEMS}",
                )));
            }
            out.push(tip5_hash_to_base58(
                cell.head().noun(),
                cell.head().space(),
            )?);
            continue;
        }

        if stack.len().saturating_add(3) > TIP5_ZSET_MAX_STACK {
            return Err(NockAppError::OtherError(format!(
                "tx-id set exceeded traversal stack budget {TIP5_ZSET_MAX_STACK}",
            )));
        }
        let branches = cell.tail().as_cell()?;
        stack.push((branches.tail(), false));
        stack.push((node, true));
        stack.push((branches.head(), false));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use futures::FutureExt;
    use nockapp::driver::{IOAction, NockAppHandle, PokeResult};
    use nockapp::nockapp::test::setup_nockapp;
    use nockvm::noun::{D, T};
    use nockvm_macros::tas;
    use tokio::sync::mpsc;

    use super::*;
    use crate::config::LibP2PConfig;
    use crate::p2p_state::BlockSource;
    use crate::tracked_join_set::TrackedJoinSet;

    fn metrics() -> Arc<NockchainP2PMetrics> {
        let registry = gnort::MetricsRegistry::new(gnort::RegistryConfig::default());
        Arc::new(NockchainP2PMetrics::register(&registry).expect("metrics should register"))
    }

    fn fact(id: &str, height: u64) -> NockchainFact {
        let mut slab = NounSlab::new();
        let page = T(
            &mut slab,
            &[D(1), D(0), D(0), D(0), D(0), D(0), D(0), D(0), D(0), D(0), D(height), D(0)],
        );
        let heard_block = nockapp::utils::make_tas(&mut slab, "heard-block").as_noun();
        let response = T(&mut slab, &[heard_block, page]);
        let poke = T(&mut slab, &[D(tas!(b"fact")), D(0), response]);
        slab.set_root(poke);
        NockchainFact::HeardBlock(id.to_owned(), slab)
    }

    fn malformed(id: &str) -> NockchainFact {
        let mut slab = NounSlab::new();
        slab.set_root(D(0));
        NockchainFact::HeardBlock(id.to_owned(), slab)
    }

    async fn traffic() -> (
        traffic_cop::TrafficCop,
        TrackedJoinSet<Result<(), NockAppError>>,
        mpsc::Receiver<IOAction>,
    ) {
        let (_home, app) = setup_nockapp("test-ker.jam").await;
        let base = app.get_handle();
        let (io_sender, io_receiver) = mpsc::channel(16);
        let handle = NockAppHandle {
            io_sender,
            effect_sender: base.effect_sender.clone(),
            effect_receiver: Mutex::new(base.effect_sender.subscribe()),
            metrics: base.metrics.clone(),
            exit: base.exit.clone(),
        };
        let mut tasks = TrackedJoinSet::new();
        let traffic =
            traffic_cop::TrafficCop::new(handle, &mut tasks, std::time::Duration::from_secs(2));
        (traffic, tasks, io_receiver)
    }

    #[tokio::test]
    async fn queued_block_rechecks_acceptance_and_renewed_demand_at_dispatch() {
        use crate::driver::gen2::route_response_fact;

        let metrics = metrics();
        let state = Arc::new(Mutex::new(P2PState::new(Arc::clone(&metrics), 100)));
        let (traffic, _tasks, mut kernel) = traffic().await;
        let (swarm_tx, _swarm_rx) = mpsc::channel(1);
        let peer = PeerId::random();
        for (height, leased) in [(1, false), (2, true)] {
            let winner = if leased { "prefetched" } else { "direct" };
            let submit = |id| {
                route_response_fact(
                    peer,
                    fact(id, height),
                    &traffic,
                    &metrics,
                    &state,
                    &swarm_tx,
                )
            };
            let mut active = {
                let mut state = state.lock().await;
                state.first_negative = height;
                state.note_kernel_block_height_requested(height);
                leased.then(|| {
                    assert!(state.defer_heard_block_with_source(
                        peer,
                        height,
                        winner.into(),
                        fact(winner, height),
                        BlockSource::Prefetch,
                    ));
                    state.take_ready_deferred_heard_block_entries()
                })
            };

            // Queue a second copy, then publish the first copy's acceptance
            // before yielding to the single-threaded TrafficCop.
            let mut duplicate = std::pin::pin!(submit(winner));
            assert!(duplicate.as_mut().now_or_never().is_none());
            {
                let mut state = state.try_lock().expect("route released the claim lock");
                state.finish_processing_block_seen(winner);
                state.record_accepted_chain_progress(winner, height);
                assert!(state.advance_seen_frontier(height));
            }
            tokio::select! {
                result = &mut duplicate => result.expect("duplicate should be gated"),
                _ = kernel.recv() => panic!("accepted copy reached the kernel twice"),
            }

            // A different digest still needs validation, as does a replay
            // requested after the response entered the queue.
            for id in ["fork", winner] {
                let mut route = std::pin::pin!(submit(id));
                assert!(route.as_mut().now_or_never().is_none());
                if id == winner {
                    let mut state = state.try_lock().expect("queued route");
                    state.note_kernel_block_height_requested(height);
                    // Cancellation of the old, accepted lease must not consume
                    // the renewed request before this replay is dispatched.
                    if let Some(active) = active.take() {
                        state.requeue_deferred_heard_block_entries(active);
                        assert_eq!(state.deferred_heard_block_total(), 0);
                    }
                }
                let action = tokio::select! {
                    _ = &mut route => panic!("needed block was gated"),
                    action = kernel.recv() => action.expect("kernel should stay open"),
                };
                let IOAction::Poke { ack_channel, .. } = action else {
                    panic!("expected a block poke");
                };
                assert!(state.lock().await.is_processing_block(id));
                ack_channel
                    .send(PokeResult::Ack)
                    .expect("route awaiting ack");
                route.await.expect("block should be delivered");
            }
        }
    }

    #[tokio::test]
    async fn peer_lanes_dispatch_ready_prefetch_before_same_peer_gossip() {
        use crate::driver::Libp2pWire;

        let metrics = metrics();
        let state = Arc::new(Mutex::new(P2PState::new(
            Arc::clone(&metrics),
            LibP2PConfig::default().seen_tx_clear_interval,
        )));
        let peer = PeerId::from_bytes(&[0, 1, 1]).expect("one-byte identity multihash");
        {
            let mut state = state.lock().await;
            state.first_negative = 2;
            for (id, height) in [("ready", 2), ("future", 3)] {
                state.note_kernel_block_height_requested(height);
                assert!(state.defer_heard_block_with_source(
                    peer,
                    height,
                    id.to_owned(),
                    fact(id, height),
                    BlockSource::Prefetch,
                ));
            }
        }
        let (traffic, _tasks, mut kernel) = traffic().await;
        let mut gossip = std::pin::pin!(traffic.poke_high_priority(
            traffic_cop::HighPriorityWire::Peer(Libp2pWire::Gossip(peer)),
            fact("gossip", 1).fact_poke().clone(),
            Box::pin(async { true }),
            None,
        ));
        let mut flush = std::pin::pin!(flush_ready_deferred_heard_blocks(
            &traffic, &metrics, &state
        ));
        // Poll both producers before yielding to the single-threaded dispatcher.
        assert!(gossip.as_mut().now_or_never().is_none());
        assert!(flush.as_mut().now_or_never().is_none());
        for height in [2, 1] {
            let action = tokio::time::timeout(std::time::Duration::from_secs(2), kernel.recv())
                .await
                .expect("both lanes should have service")
                .expect("kernel channel should stay open");
            let IOAction::Poke {
                poke, ack_channel, ..
            } = action
            else {
                panic!("expected a block poke");
            };
            assert_eq!(
                heard_block_height_from_fact_poke(&poke).expect("height"),
                height
            );
            ack_channel.send(PokeResult::Ack).expect("waiting for ack");
        }
        assert!(matches!(gossip.await, Ok(PokeResult::Ack)));
        assert_eq!(flush.await.expect("ready route should retire"), 1);
        let state = state.lock().await;
        assert!(!state.has_deferred_block_at_height(2));
        assert!(state.has_deferred_block_at_height(3));
    }

    #[tokio::test]
    async fn malformed_ready_page_keeps_requested_tail_deliverable() {
        let metrics = metrics();
        let state = Arc::new(Mutex::new(P2PState::new(
            Arc::clone(&metrics),
            LibP2PConfig::default().seen_tx_clear_interval,
        )));
        let peer = PeerId::random();
        {
            let mut state = state.lock().await;
            state.first_negative = 3;
            assert!(state.defer_heard_block(peer, 1, "bad".to_owned(), malformed("bad")));
            assert!(state.defer_heard_block_with_source(
                peer,
                2,
                "requested".to_owned(),
                fact("requested", 2),
                BlockSource::Prefetch,
            ));
            state.note_kernel_block_height_requested(2);
            assert!(state.defer_heard_block(peer, 3, "later".to_owned(), fact("later", 3)));
        }
        let (traffic, _tasks, mut kernel) = traffic().await;
        let ready = state.lock().await.deferred_ready();
        assert!(ready.notified().now_or_never().is_some());
        assert!(
            flush_ready_deferred_heard_blocks(&traffic, &metrics, &state)
                .await
                .is_err()
        );
        {
            let state = state.lock().await;
            assert_eq!(state.deferred_heard_block_total(), 2);
            assert!(!state.has_deferred_block_at_height(1));
            assert!(state.has_ready_deferred_block_at_height(2));
            assert!(state.has_kernel_block_height_request(2));
            assert!(state.has_ready_deferred_block_at_height(3));
        }
        assert!(ready.notified().now_or_never().is_some());
        let consumer = tokio::spawn(async move {
            let mut delivered = Vec::new();
            for _ in 0..2 {
                match kernel
                    .recv()
                    .await
                    .expect("tail should reach kernel consumer")
                {
                    IOAction::Poke {
                        poke, ack_channel, ..
                    } => {
                        delivered
                            .push(heard_block_height_from_fact_poke(&poke).expect("page height"));
                        ack_channel
                            .send(PokeResult::Ack)
                            .expect("route should await result");
                    }
                    IOAction::Peek { .. } => panic!("tail delivery should poke"),
                }
            }
            delivered
        });
        assert_eq!(
            flush_ready_deferred_heard_blocks(&traffic, &metrics, &state)
                .await
                .expect("restored tail should drain"),
            2,
        );
        assert_eq!(consumer.await.expect("consumer should finish"), vec![2, 3]);
        assert_eq!(state.lock().await.deferred_heard_block_total(), 0);
    }

    #[tokio::test]
    async fn deferred_worker_delays_retry_until_backpressure_clears() {
        let metrics = metrics();
        let state = Arc::new(Mutex::new(P2PState::new(
            Arc::clone(&metrics),
            LibP2PConfig::default().seen_tx_clear_interval,
        )));
        let peer = PeerId::random();
        {
            let mut state = state.lock().await;
            state.first_negative = 1;
            assert!(state.defer_heard_block(peer, 1, "retry".to_owned(), fact("retry", 1)));
        }
        let (traffic, _tasks, mut kernel) = traffic().await;
        tokio::time::pause();
        // Fill even the reserved deferred slot before yielding to the cop.
        // Dropping the queued futures lets it drain them without kernel I/O.
        let full = loop {
            let mut cause = NounSlab::new();
            cause.set_root(D(0));
            let poke = traffic.poke_high_priority(
                traffic_cop::HighPriorityWire::DeferredBlock(peer),
                cause,
                Box::pin(async { false }),
                None,
            );
            if let Some(result) = tokio::task::unconstrained(poke).now_or_never() {
                break result;
            }
        };
        assert!(matches!(full, Err(NockAppError::MPSCFullError(_))));
        let mut worker = Box::pin(run_deferred_worker(traffic, metrics, Arc::clone(&state)));
        assert!(worker.as_mut().now_or_never().is_none());
        assert!(state.lock().await.has_ready_deferred_block_at_height(1));
        let worker = tokio::spawn(worker);
        assert!(
            tokio::time::timeout(DEFERRED_RETRY_DELAY / 2, kernel.recv())
                .await
                .is_err()
        );
        let action = tokio::time::timeout(Duration::from_secs(2), kernel.recv())
            .await
            .expect("restored work should retry without another producer")
            .expect("kernel channel should stay open");
        let IOAction::Poke {
            poke, ack_channel, ..
        } = action
        else {
            panic!("expected a block poke");
        };
        assert_eq!(heard_block_height_from_fact_poke(&poke).expect("height"), 1);
        ack_channel
            .send(PokeResult::Ack)
            .expect("retry should wait");
        tokio::time::timeout(Duration::from_secs(2), async {
            while state.lock().await.deferred_heard_block_total() != 0 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .expect("acknowledged retry should release its lease");
        assert!(
            kernel.try_recv().is_err(),
            "retry must deliver exactly once"
        );
        worker.abort();
        assert!(worker.await.expect_err("worker should stop").is_cancelled());
    }

    async fn cancelled_dispatched_route_waits_for_retirement(kernel_error: bool, replay: bool) {
        let metrics = metrics();
        let state = Arc::new(Mutex::new(P2PState::new(
            Arc::clone(&metrics),
            LibP2PConfig::default().seen_tx_clear_interval,
        )));
        let peer = PeerId::random();
        {
            let mut state = state.lock().await;
            state.first_negative = 2;
            assert!(state.defer_heard_block(peer, 1, "active".to_owned(), fact("active", 1)));
            assert!(state.defer_heard_block(peer, 2, "tail".to_owned(), fact("tail", 2)));
        }
        let (traffic, _tasks, mut kernel) = traffic().await;
        let ready = state.lock().await.deferred_ready();
        let worker = tokio::spawn(run_deferred_worker(traffic, metrics, Arc::clone(&state)));
        let ack_channel = match kernel
            .recv()
            .await
            .expect("active route should reach consumer")
        {
            IOAction::Poke { ack_channel, .. } => ack_channel,
            IOAction::Peek { .. } => panic!("active route should poke"),
        };
        let state_guard = state.lock().await;
        assert!(state_guard.is_processing_block("active"));
        worker.abort();
        assert!(worker
            .await
            .expect_err("worker should be cancelled")
            .is_cancelled());
        drop(state_guard);
        tokio::task::yield_now().await;
        assert!(ready.notified().now_or_never().is_none());
        let replacement = {
            let mut state = state.lock().await;
            assert!(state.is_processing_block("active"));
            assert!(!state.has_ready_deferred_heard_blocks());
            if replay {
                state.finish_processing_block_seen("active");
                assert!(state.try_start_processing_block_with_seen_replay("active", true));
                Some(
                    state
                        .processing_block_claim("active")
                        .expect("replay claim"),
                )
            } else {
                None
            }
        };
        if kernel_error {
            drop(ack_channel);
        } else {
            ack_channel
                .send(PokeResult::Nack)
                .expect("dispatched poke should still await kernel result");
        }
        tokio::time::timeout(Duration::from_secs(2), ready.notified())
            .await
            .expect("retired worker should restore its leases");
        let state_guard = state.lock().await;
        assert_eq!(state_guard.deferred_heard_block_total(), 2);
        assert!(state_guard.has_ready_deferred_block_at_height(1));
        assert!(state_guard.has_ready_deferred_block_at_height(2));
        assert_eq!(state_guard.processing_block_claim("active"), replacement);
        drop(state_guard);
    }

    #[tokio::test]
    async fn cancelled_route_restores_active_and_tail_after_dispatched_nack() {
        cancelled_dispatched_route_waits_for_retirement(false, false).await;
    }

    #[tokio::test]
    async fn cancelled_route_restores_active_and_tail_after_dispatched_error() {
        cancelled_dispatched_route_waits_for_retirement(true, false).await;
    }

    #[tokio::test]
    async fn cancelled_route_does_not_release_a_newer_claim_after_kernel_error() {
        cancelled_dispatched_route_waits_for_retirement(true, true).await;
    }

    async fn cancelled_queued_route_keeps_active_and_tail_deliverable(
        blocking_error: bool,
        other_claim: bool,
    ) {
        use nockapp::wire::{SystemWire, Wire};

        let metrics = metrics();
        let state = Arc::new(Mutex::new(P2PState::new(
            Arc::clone(&metrics),
            LibP2PConfig::default().seen_tx_clear_interval,
        )));
        let peer = PeerId::random();
        {
            let mut state = state.lock().await;
            state.first_negative = 2;
            assert!(state.defer_heard_block(peer, 1, "active".to_owned(), fact("active", 1)));
            assert!(state.defer_heard_block(peer, 2, "tail".to_owned(), fact("tail", 2)));
        }
        let (traffic, _tasks, mut kernel) = traffic().await;
        let blocking_traffic = traffic.clone();
        let blocking = tokio::spawn(async move {
            let mut cause = NounSlab::new();
            cause.set_root(D(0));
            blocking_traffic
                .poke_high_priority(
                    traffic_cop::HighPriorityWire::System(SystemWire.to_wire()),
                    cause,
                    Box::pin(async { true }),
                    None,
                )
                .await
        });
        let ack_channel = match kernel
            .recv()
            .await
            .expect("blocking poke should reach kernel")
        {
            IOAction::Poke { ack_channel, .. } => ack_channel,
            IOAction::Peek { .. } => panic!("blocking operation should poke"),
        };
        let ready = state.lock().await.deferred_ready();
        let existing_claim = if other_claim {
            let mut state = state.lock().await;
            assert!(state.try_start_processing_block("active"));
            Some(
                state
                    .processing_block_claim("active")
                    .expect("existing claim"),
            )
        } else {
            None
        };
        let mut worker = Box::pin(run_deferred_worker(
            traffic.clone(),
            Arc::clone(&metrics),
            Arc::clone(&state),
        ));
        // All state locks are free. Polling until Pending queues the actual
        // deferred route behind the kernel operation held by this consumer.
        assert!(worker.as_mut().now_or_never().is_none());
        {
            let state = state.lock().await;
            assert!(!state.has_ready_deferred_heard_blocks());
            assert!(state.has_deferred_heard_block_lease(1, "active"));
            assert_eq!(state.processing_block_claim("active"), existing_claim);
        }
        drop(worker);
        tokio::task::yield_now().await;
        assert!(
            ready.notified().now_or_never().is_none(),
            "cancelled queued work has not retired yet"
        );
        if blocking_error {
            drop(ack_channel);
            assert!(blocking
                .await
                .expect("blocking task should finish")
                .is_err());
        } else {
            ack_channel
                .send(PokeResult::Nack)
                .expect("blocking consumer should still await result");
            assert!(matches!(
                blocking.await.expect("blocking task should finish"),
                Ok(PokeResult::Nack)
            ));
        }
        tokio::time::timeout(Duration::from_secs(2), ready.notified())
            .await
            .expect("retired queued route should restore its leases");
        assert!(ready.notified().now_or_never().is_none());
        {
            let mut state = state.lock().await;
            assert_eq!(state.processing_block_claim("active"), existing_claim);
            if let Some(claim) = existing_claim {
                state.cancel_processing_block_claim("active", claim);
            }
            assert!(state.has_ready_deferred_block_at_height(1));
            assert!(state.has_ready_deferred_block_at_height(2));
        }
        let consumer = tokio::spawn(async move {
            let mut delivered = Vec::new();
            for _ in 0..2 {
                match kernel
                    .recv()
                    .await
                    .expect("restored page should reach consumer")
                {
                    IOAction::Poke {
                        poke, ack_channel, ..
                    } => {
                        delivered
                            .push(heard_block_height_from_fact_poke(&poke).expect("page height"));
                        ack_channel
                            .send(PokeResult::Ack)
                            .expect("restored route should await result");
                    }
                    IOAction::Peek { .. } => panic!("restored page should poke"),
                }
            }
            delivered
        });
        assert_eq!(
            flush_ready_deferred_heard_blocks(&traffic, &metrics, &state)
                .await
                .expect("restored routes should complete"),
            2,
        );
        assert_eq!(consumer.await.expect("consumer should finish"), vec![1, 2]);
        let state = state.lock().await;
        assert_eq!(state.deferred_heard_block_total(), 0);
        assert!(!state.is_processing_block("active"));
        assert!(!state.is_processing_block("tail"));
    }

    #[tokio::test]
    async fn cancelled_queued_route_is_deliverable_after_blocking_nack_without_seen() {
        cancelled_queued_route_keeps_active_and_tail_deliverable(false, false).await;
    }

    #[tokio::test]
    async fn cancelled_queued_route_is_deliverable_after_blocking_error_without_seen() {
        cancelled_queued_route_keeps_active_and_tail_deliverable(true, false).await;
    }

    #[tokio::test]
    async fn cancelled_queued_route_preserves_an_unrelated_processing_claim() {
        cancelled_queued_route_keeps_active_and_tail_deliverable(true, true).await;
    }

    async fn invalidated_leased_material_is_not_replayed(peer_disconnect: bool) {
        use libp2p::core::ConnectedPoint;
        use libp2p::swarm::ConnectionId;
        use libp2p::Multiaddr;

        let metrics = metrics();
        let state = Arc::new(Mutex::new(P2PState::new(
            Arc::clone(&metrics),
            LibP2PConfig::default().seen_tx_clear_interval,
        )));
        let peer = PeerId::random();
        let address: Multiaddr = "/ip4/127.0.0.1/udp/4611/quic-v1"
            .parse()
            .expect("fixture endpoint");
        {
            let mut state = state.lock().await;
            state.track_connection(
                ConnectionId::new_unchecked(71),
                peer,
                &address,
                ConnectedPoint::Listener {
                    local_addr: address.clone(),
                    send_back_addr: address.clone(),
                },
            );
            state.first_negative = 2;
            assert!(state.defer_heard_block(peer, 1, "active".to_owned(), fact("active", 1)));
            assert!(state.defer_heard_block(peer, 2, "discarded".to_owned(), fact("discarded", 2)));
        }
        let (traffic, _tasks, mut kernel) = traffic().await;
        let ready = state.lock().await.deferred_ready();
        let worker = tokio::spawn(run_deferred_worker(
            traffic.clone(),
            Arc::clone(&metrics),
            Arc::clone(&state),
        ));
        let ack_channel = match kernel
            .recv()
            .await
            .expect("active page should reach consumer")
        {
            IOAction::Poke { ack_channel, .. } => ack_channel,
            IOAction::Peek { .. } => panic!("page delivery should poke"),
        };
        {
            let mut state = state.lock().await;
            if peer_disconnect {
                state.lost_connection(ConnectionId::new_unchecked(71));
                state.track_connection(
                    ConnectionId::new_unchecked(72),
                    peer,
                    &address,
                    ConnectedPoint::Listener {
                        local_addr: address.clone(),
                        send_back_addr: address.clone(),
                    },
                );
                assert!(!state.has_deferred_heard_block_lease(1, "active"));
            } else {
                assert!(state.invalidate_deferred_block_id("discarded"));
                assert!(state.has_deferred_heard_block_lease(1, "active"));
            }
            assert!(!state.has_deferred_heard_block_lease(2, "discarded"));
            assert_eq!(
                state.deferred_heard_block_total(),
                2,
                "worker still owns both slabs"
            );
        }
        worker.abort();
        assert!(worker
            .await
            .expect_err("worker should be cancelled")
            .is_cancelled());
        assert!(state.lock().await.is_processing_block("active"));
        assert!(ready.notified().now_or_never().is_none());
        // Exercise an actual failed kernel reply without any seen effect.
        drop(ack_channel);
        tokio::time::timeout(std::time::Duration::from_secs(2), async {
            while state.lock().await.is_processing_block("active") {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("retired action should release cancellation guard");
        {
            let mut state = state.lock().await;
            assert!(!state.has_deferred_block_at_height(2));
            assert!(!state.is_processing_block("active"));
            if peer_disconnect {
                assert_eq!(state.deferred_heard_block_total(), 0);
                assert!(!state.has_ready_deferred_heard_blocks());
                assert!(
                    ready.notified().now_or_never().is_none(),
                    "discarded session must not rearm"
                );
                assert!(state.defer_heard_block(peer, 1, "fresh".to_owned(), fact("fresh", 1)));
            } else {
                assert_eq!(state.deferred_heard_block_total(), 1);
                assert!(state.has_ready_deferred_block_at_height(1));
            }
        }
        if !peer_disconnect {
            assert!(ready.notified().now_or_never().is_some());
            assert!(ready.notified().now_or_never().is_none());
        }
        let consumer = tokio::spawn(async move {
            match kernel
                .recv()
                .await
                .expect("remaining valid page should reach consumer")
            {
                IOAction::Poke {
                    poke, ack_channel, ..
                } => {
                    let height = heard_block_height_from_fact_poke(&poke).expect("page height");
                    ack_channel
                        .send(PokeResult::Ack)
                        .expect("replacement route should await result");
                    assert!(
                        kernel.try_recv().is_err(),
                        "discarded tail must not be delivered"
                    );
                    height
                }
                IOAction::Peek { .. } => panic!("page delivery should poke"),
            }
        });
        assert_eq!(
            flush_ready_deferred_heard_blocks(&traffic, &metrics, &state)
                .await
                .expect("remaining valid material should drain"),
            1,
        );
        assert_eq!(consumer.await.expect("consumer should finish"), 1);
        assert_eq!(state.lock().await.deferred_heard_block_total(), 0);
    }

    #[tokio::test]
    async fn disconnected_and_reconnected_supplier_does_not_resurrect_cancelled_lease() {
        invalidated_leased_material_is_not_replayed(true).await;
    }

    #[tokio::test]
    async fn invalidated_tail_is_not_restored_after_cancelled_kernel_error() {
        invalidated_leased_material_is_not_replayed(false).await;
    }
}
