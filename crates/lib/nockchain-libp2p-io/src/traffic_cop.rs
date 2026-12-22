use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use libp2p::PeerId;
use nockapp::driver::{IOAction, NativePokeObserver, NockAppHandle, PokeResult};
use nockapp::noun::slab::NounSlab;
use nockapp::wire::{Wire, WireRepr};
use nockapp::NockAppError;
use tokio::select;
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::oneshot;
use tracing::{debug, error, trace, warn};

use crate::driver::Libp2pWire;
use crate::key_fair_queue;
use crate::tracked_join_set::TrackedJoinSet;

const PEER_HIGH_BURST_BEFORE_LOW: usize = 8;
const HIGH_PRIORITY_QUEUE_MAX_TOTAL: usize = 16_384;
const HIGH_PRIORITY_QUEUE_MAX_PER_KEY: usize = 512;
const LOW_PRIORITY_QUEUE_MAX_TOTAL: usize = 8_192;
const LOW_PRIORITY_QUEUE_MAX_PER_KEY: usize = 256;
const GOSSIP_MAX_QUEUED_BYTES_TOTAL: usize = 64 * 1024 * 1024;
const GOSSIP_MAX_QUEUED_BYTES_PER_PEER: usize = 16 * 1024 * 1024;
const RESPONSE_MAX_QUEUED_BYTES_TOTAL: usize = 256 * 1024 * 1024;
const RESPONSE_MAX_QUEUED_BYTES_PER_PEER: usize = 128 * 1024 * 1024;
const DEFERRED_BLOCK_MAX_QUEUED_BYTES_TOTAL: usize = 96 * 1024 * 1024;
const DEFERRED_BLOCK_MAX_QUEUED_BYTES_PER_PEER: usize = 96 * 1024 * 1024;
const LOW_PRIORITY_MAX_QUEUED_BYTES_TOTAL: usize = 64 * 1024 * 1024;
const LOW_PRIORITY_MAX_QUEUED_BYTES_PER_PEER: usize = 16 * 1024 * 1024;
const MIN_SLAB_CHARGE_BYTES: usize = 256;

#[derive(Default)]
struct QueueByteUsage {
    total_bytes: usize,
    per_peer_bytes: HashMap<PeerId, usize>,
}

struct QueueByteBudget {
    max_total_bytes: usize,
    max_per_peer_bytes: usize,
    usage: Mutex<QueueByteUsage>,
}

impl QueueByteBudget {
    fn new(max_total_bytes: usize, max_per_peer_bytes: usize) -> Self {
        Self {
            max_total_bytes,
            max_per_peer_bytes,
            usage: Mutex::new(QueueByteUsage::default()),
        }
    }

    fn try_reserve(self: &Arc<Self>, peer: Option<PeerId>, bytes: usize) -> Option<QueueByteLease> {
        let charged = bytes.max(MIN_SLAB_CHARGE_BYTES);
        let mut usage = self.usage.lock().unwrap_or_else(|e| e.into_inner());
        let next_total = usage.total_bytes.saturating_add(charged);
        if next_total > self.max_total_bytes {
            return None;
        }
        if let Some(peer_id) = peer {
            let current_peer = usage.per_peer_bytes.get(&peer_id).copied().unwrap_or(0);
            let next_peer = current_peer.saturating_add(charged);
            if next_peer > self.max_per_peer_bytes {
                return None;
            }
            usage.per_peer_bytes.insert(peer_id, next_peer);
        }
        usage.total_bytes = next_total;
        Some(QueueByteLease {
            budget: Arc::clone(self),
            peer,
            bytes: charged,
        })
    }
}

struct QueueByteLease {
    budget: Arc<QueueByteBudget>,
    peer: Option<PeerId>,
    bytes: usize,
}

impl Drop for QueueByteLease {
    fn drop(&mut self) {
        let mut usage = self.budget.usage.lock().unwrap_or_else(|e| e.into_inner());
        usage.total_bytes = usage.total_bytes.saturating_sub(self.bytes);
        if let Some(peer_id) = self.peer {
            if let Some(entry) = usage.per_peer_bytes.get_mut(&peer_id) {
                *entry = entry.saturating_sub(self.bytes);
                if *entry == 0 {
                    usage.per_peer_bytes.remove(&peer_id);
                }
            }
        }
    }
}

/// A shared process-local monotonic clock for native service, queue and flush events.
///
/// Values share one epoch within this process only, not across processes or restarts.
pub fn observation_time_us() -> u64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    START.elapsed().as_micros() as u64
}

#[derive(Clone, Copy)]
struct DispatchContext {
    sequence: u64,
    priority: &'static str,
    peer: Option<PeerId>,
    peer_high_since_low: usize,
}

fn log_kernel_service(
    dispatch: DispatchContext,
    operation: &'static str,
    queued_at: Instant,
    started_at: Instant,
    outcome: &'static str,
) {
    debug!(
        target: "nockchain::kernel_queue",
        monotonic_us = observation_time_us(),
        dispatch_seq = dispatch.sequence,
        priority = dispatch.priority,
        peer = ?dispatch.peer,
        peer_high_since_low = dispatch.peer_high_since_low,
        operation,
        queue_wait_ms = started_at.duration_since(queued_at).as_secs_f64() * 1_000.0,
        kernel_ms = started_at.elapsed().as_secs_f64() * 1_000.0,
        outcome,
        "Completed queued kernel operation"
    );
}

/// Timestamp (seconds since UNIX epoch) of the last successful TrafficCop
/// kernel operation. Bumped after high/low-priority pokes return from
/// `handle.poke` and after low-priority peeks return from `handle.peek`. The
/// watchdog compares kernel-completion progress with the independent driver
/// heartbeat and dumps thread stacks if progress stops. Consensus pokes have
/// no wall-clock timeout, so slow validation is not converted into a Nack.
fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default()
}

enum TrafficCopAction {
    Poke(TrafficCopPoke),
    Peek {
        path: NounSlab,
        queued_at: Instant,
        _byte_lease: Option<QueueByteLease>,
        result: oneshot::Sender<Result<Option<NounSlab>, NockAppError>>,
    },
}

struct TrafficCopPoke {
    queued_at: Instant,
    wire: WireRepr,
    cause: NounSlab,
    _byte_lease: Option<QueueByteLease>,
    timing: Option<oneshot::Sender<Duration>>,
    observer: Option<NativePokeObserver>,
    enable: Pin<Box<dyn Future<Output = bool> + Send>>,
    result: oneshot::Sender<Result<PokeResult, NockAppError>>,
}

pub(crate) enum HighPriorityWire {
    System(WireRepr),
    Peer(Libp2pWire),
    DeferredBlock(PeerId),
}

struct PeerPokes {
    responses: key_fair_queue::Receiver<PeerId, TrafficCopPoke>,
    gossip: key_fair_queue::Receiver<PeerId, TrafficCopPoke>,
    response_turn: bool,
}

impl PeerPokes {
    // Reserve every other peer turn for each busy lane. An idle lane keeps
    // first refusal on the next turn, without making its sibling wait.
    async fn recv(&mut self) -> Option<(PeerId, TrafficCopPoke)> {
        let (first, second) = if self.response_turn {
            (&mut self.responses, &mut self.gossip)
        } else {
            (&mut self.gossip, &mut self.responses)
        };
        select! { biased;
            Some(poke) = first.recv() => {
                self.response_turn = !self.response_turn;
                Some(poke)
            }
            Some(poke) = second.recv() => Some(poke),
            else => None,
        }
    }
}

struct TrafficCopQueues {
    system_high: key_fair_queue::Receiver<(), TrafficCopPoke>,
    peer_high: PeerPokes,
    low: key_fair_queue::Receiver<Option<PeerId>, TrafficCopAction>,
}

#[derive(Clone)]
pub(crate) struct TrafficCop {
    system_high_priority_pokes: key_fair_queue::Sender<(), TrafficCopPoke>,
    responses: key_fair_queue::Sender<PeerId, TrafficCopPoke>,
    gossip: key_fair_queue::Sender<PeerId, TrafficCopPoke>,
    low_priority: key_fair_queue::Sender<Option<PeerId>, TrafficCopAction>,
    response_budget: Arc<QueueByteBudget>,
    gossip_budget: Arc<QueueByteBudget>,
    deferred_block_budget: Arc<QueueByteBudget>,
    low_priority_budget: Arc<QueueByteBudget>,
    /// Unix timestamp of the last successful TrafficCop kernel operation.
    /// See `unix_now` docstring above. Exposed via `last_poke_completed_at()`
    /// for libp2p-watchdog stall detection independent of the driver
    /// heartbeat. The reader (`spawn_deadlock_watchdog`) is Linux-only; on
    /// other platforms the field is still populated but goes unread, suppress
    /// the dead-code warning rather than cfg-gate the whole struct.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    last_poke_completed_at: Arc<AtomicU64>,
}

impl TrafficCop {
    #[cfg(test)]
    pub(crate) fn new(
        handle: NockAppHandle,
        join_set: &mut TrackedJoinSet<Result<(), NockAppError>>,
        peek_timeout: Duration,
    ) -> Self {
        Self::new_with_peek_timeout(handle, join_set, peek_timeout)
    }

    pub(crate) fn new_with_peek_timeout(
        handle: NockAppHandle,
        join_set: &mut TrackedJoinSet<Result<(), NockAppError>>,
        peek_timeout: Duration,
    ) -> Self {
        let (traffic, queues) = Self::channels(
            HIGH_PRIORITY_QUEUE_MAX_TOTAL, HIGH_PRIORITY_QUEUE_MAX_PER_KEY,
        );
        join_set.spawn(
            "traffic_cop".to_string(),
            traffic_cop_task(
                handle,
                queues,
                peek_timeout,
                Arc::clone(&traffic.last_poke_completed_at),
            ),
        );
        traffic
    }

    fn channels(peer_total: usize, per_peer: usize) -> (Self, TrafficCopQueues) {
        let (system_high_priority_pokes, system_high) = key_fair_queue::channel_with_limits(
            HIGH_PRIORITY_QUEUE_MAX_TOTAL, HIGH_PRIORITY_QUEUE_MAX_PER_KEY,
        );
        // Split, rather than double, both bounds. Keep requested transactions
        // and elders with their blocks: a bundle awaits its txs before even
        // queueing its block. Unsolicited gossip cannot consume these slots.
        let (responses, response_rx) =
            key_fair_queue::channel_with_limits(peer_total / 2, per_peer / 2);
        let (gossip, gossip_rx) = key_fair_queue::channel_with_limits(peer_total / 2, per_peer / 2);
        let (low_priority, low) = key_fair_queue::channel_with_limits(
            LOW_PRIORITY_QUEUE_MAX_TOTAL, LOW_PRIORITY_QUEUE_MAX_PER_KEY,
        );
        (
            Self {
                system_high_priority_pokes,
                responses,
                gossip,
                low_priority,
                response_budget: Arc::new(QueueByteBudget::new(
                    RESPONSE_MAX_QUEUED_BYTES_TOTAL, RESPONSE_MAX_QUEUED_BYTES_PER_PEER,
                )),
                gossip_budget: Arc::new(QueueByteBudget::new(
                    GOSSIP_MAX_QUEUED_BYTES_TOTAL, GOSSIP_MAX_QUEUED_BYTES_PER_PEER,
                )),
                deferred_block_budget: Arc::new(QueueByteBudget::new(
                    DEFERRED_BLOCK_MAX_QUEUED_BYTES_TOTAL, DEFERRED_BLOCK_MAX_QUEUED_BYTES_PER_PEER,
                )),
                low_priority_budget: Arc::new(QueueByteBudget::new(
                    LOW_PRIORITY_MAX_QUEUED_BYTES_TOTAL, LOW_PRIORITY_MAX_QUEUED_BYTES_PER_PEER,
                )),
                last_poke_completed_at: Arc::new(unix_now().into()),
            },
            TrafficCopQueues {
                system_high,
                peer_high: PeerPokes {
                    responses: response_rx,
                    gossip: gossip_rx,
                    response_turn: true,
                },
                low,
            },
        )
    }

    /// Hand to the watchdog thread for kernel-side liveness tracking separate
    /// from the driver heartbeat. Returns the seconds-since-epoch of the last
    /// observed successful TrafficCop kernel operation. Only called on Linux
    /// (where the watchdog thread exists); marked because the dead-code lint
    /// would otherwise fire on other platforms.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) fn last_poke_completed_at(&self) -> Arc<AtomicU64> {
        self.last_poke_completed_at.clone()
    }

    /// enable: Future which is polled just prior to poking, intended to allow checking block/tx caches
    pub(crate) async fn poke_high_priority(
        &self,
        wire: HighPriorityWire,
        cause: NounSlab,
        enable: Pin<Box<dyn Future<Output = bool> + Send>>,
        timing: Option<oneshot::Sender<std::time::Duration>>,
    ) -> Result<PokeResult, NockAppError> {
        self.poke_high_priority_observed(wire, cause, enable, timing, None)
            .await
    }

    pub(crate) async fn poke_high_priority_observed(
        &self,
        wire: HighPriorityWire,
        cause: NounSlab,
        enable: Pin<Box<dyn Future<Output = bool> + Send>>,
        timing: Option<oneshot::Sender<Duration>>,
        observer: Option<NativePokeObserver>,
    ) -> Result<PokeResult, NockAppError> {
        let (result_tx, result_rx) = oneshot::channel();
        let queued_at = Instant::now();
        let slab_bytes = cause.allocated_bytes() as usize;
        let (peer_id, lane) = match wire {
            HighPriorityWire::Peer(wire) => {
                // One serial flush worker can have one leased block queued.
                // Keep room for it so a full response lane cannot repeatedly
                // restore and immediately rearm the same deferred batch.
                let (peer, queue, budget, lane, reserve) = match wire {
                    Libp2pWire::Response(peer) => {
                        (peer, &self.responses, &self.response_budget, "response", 1)
                    }
                    Libp2pWire::Gossip(peer) => {
                        (peer, &self.gossip, &self.gossip_budget, "gossip", 0)
                    }
                };
                let wire_repr = wire.to_wire();
                let Some(byte_lease) = budget.try_reserve(Some(peer), slab_bytes) else {
                    return Err(NockAppError::MPSCFullError(IOAction::Poke {
                        wire: wire_repr,
                        poke: cause,
                        ack_channel: oneshot::channel().0,
                        timeout: None,
                        observer: None,
                    }));
                };
                queue
                    .send_reserving(
                        peer,
                        TrafficCopPoke {
                            queued_at,
                            wire: wire_repr,
                            cause,
                            _byte_lease: Some(byte_lease),
                            timing,
                            observer,
                            enable,
                            result: result_tx,
                        },
                        reserve,
                    )
                    .map_err(peer_poke_error)?;
                (Some(peer), lane)
            }
            HighPriorityWire::DeferredBlock(peer) => {
                let wire_repr = Libp2pWire::Response(peer).to_wire();
                let Some(byte_lease) = self
                    .deferred_block_budget
                    .try_reserve(Some(peer), slab_bytes)
                else {
                    return Err(NockAppError::MPSCFullError(IOAction::Poke {
                        wire: wire_repr,
                        poke: cause,
                        ack_channel: oneshot::channel().0,
                        timeout: None,
                        observer: None,
                    }));
                };
                self.responses
                    .send(
                        peer,
                        TrafficCopPoke {
                            queued_at,
                            wire: wire_repr,
                            cause,
                            _byte_lease: Some(byte_lease),
                            timing,
                            observer,
                            enable,
                            result: result_tx,
                        },
                    )
                    .map_err(peer_poke_error)?;
                (Some(peer), "deferred")
            }
            HighPriorityWire::System(wire_repr) => {
                self.system_high_priority_pokes
                    .send(
                        (),
                        TrafficCopPoke {
                            queued_at,
                            wire: wire_repr,
                            cause,
                            _byte_lease: None,
                            timing,
                            observer,
                            enable,
                            result: result_tx,
                        },
                    )
                    .map_err(key_fair_queue_error_to_nockapp)?;
                (None, "system")
            }
        };
        debug!(
            target: "nockchain::kernel_queue",
            monotonic_us = observation_time_us(),
            priority = if peer_id.is_some() { "peer_high" } else { "system_high" },
            lane,
            peer = ?peer_id,
            operation = "poke",
            "Queued kernel operation"
        );
        result_rx.await?
    }

    #[allow(dead_code)]
    pub(crate) async fn poke_low_priority(
        &self,
        peer_id: Option<PeerId>,
        wire: WireRepr,
        cause: NounSlab,
        enable: Pin<Box<dyn Future<Output = bool> + Send>>,
        timing: Option<oneshot::Sender<std::time::Duration>>,
    ) -> Result<PokeResult, NockAppError> {
        let (result_tx, result_rx) = oneshot::channel();
        let queued_at = Instant::now();
        let byte_lease = match peer_id {
            Some(peer) => {
                let slab_bytes = cause.allocated_bytes() as usize;
                let Some(lease) = self.low_priority_budget.try_reserve(Some(peer), slab_bytes)
                else {
                    return Err(NockAppError::OtherError(String::from(
                        "traffic cop byte budget is full",
                    )));
                };
                Some(lease)
            }
            None => None,
        };
        let action = TrafficCopAction::Poke(TrafficCopPoke {
            queued_at,
            wire,
            cause,
            _byte_lease: byte_lease,
            timing,
            observer: None,
            enable,
            result: result_tx,
        });
        self.low_priority
            .send(peer_id, action)
            .map_err(key_fair_queue_error_to_nockapp)?;
        debug!(
            target: "nockchain::kernel_queue",
            monotonic_us = observation_time_us(),
            priority = "low",
            peer = ?peer_id,
            operation = "poke",
            "Queued kernel operation"
        );
        result_rx.await?
    }

    pub(crate) async fn peek(
        &self,
        peer_id: Option<PeerId>,
        path: NounSlab,
    ) -> Result<Option<NounSlab>, NockAppError> {
        let (result_tx, result_rx) = oneshot::channel();
        let byte_lease = match peer_id {
            Some(peer) => {
                let slab_bytes = path.allocated_bytes() as usize;
                let Some(lease) = self.low_priority_budget.try_reserve(Some(peer), slab_bytes)
                else {
                    return Err(NockAppError::OtherError(String::from(
                        "traffic cop byte budget is full",
                    )));
                };
                Some(lease)
            }
            None => None,
        };
        let action = TrafficCopAction::Peek {
            path,
            queued_at: Instant::now(),
            _byte_lease: byte_lease,
            result: result_tx,
        };
        self.low_priority
            .send(peer_id, action)
            .map_err(key_fair_queue_error_to_nockapp)?;
        debug!(
            target: "nockchain::kernel_queue",
            monotonic_us = observation_time_us(),
            priority = "low",
            peer = ?peer_id,
            operation = "peek",
            "Queued kernel operation"
        );
        result_rx.await?
    }
}

fn peer_poke_error(error: TrySendError<TrafficCopPoke>) -> NockAppError {
    match error {
        TrySendError::Closed(_) => NockAppError::ChannelClosedError,
        // Preserve the full-channel contract of NockAppHandle::try_poke.
        // Response routing retries this case; a generic error retires the
        // deferred block as if it had been delivered. No ack is awaited.
        TrySendError::Full(poke) => NockAppError::MPSCFullError(IOAction::Poke {
            wire: poke.wire,
            poke: poke.cause,
            ack_channel: oneshot::channel().0,
            timeout: None,
            observer: None,
        }),
    }
}

fn key_fair_queue_error_to_nockapp<V>(error: TrySendError<V>) -> NockAppError {
    match error {
        TrySendError::Closed(_) => NockAppError::ChannelClosedError,
        TrySendError::Full(_) => {
            NockAppError::OtherError(String::from("traffic cop queue is full"))
        }
    }
}

async fn traffic_cop_task(
    handle: NockAppHandle,
    TrafficCopQueues {
        mut system_high,
        mut peer_high,
        mut low,
    }: TrafficCopQueues,
    peek_timeout: Duration,
    last_poke_completed_at: Arc<AtomicU64>,
) -> Result<(), NockAppError> {
    let mut system_high_open = true;
    let mut peer_high_open = true;
    let mut low_open = true;
    let mut peer_high_since_low = 0usize;
    let mut dispatch_sequence = 0u64;
    loop {
        if !system_high_open && !peer_high_open && !low_open {
            error!("Traffic cop channels closed");
            break Err(NockAppError::ChannelClosedError);
        }

        // System work does not replenish the peer burst allowance. Once it
        // is spent, queued low-priority work precedes both high queues.
        if peer_high_since_low >= PEER_HIGH_BURST_BEFORE_LOW {
            select! { biased;
                low_priority_action = low.recv(), if low_open => match low_priority_action {
                    Some((peer, action)) => {
                        dispatch_sequence += 1;
                        let dispatch = DispatchContext {
                            sequence: dispatch_sequence,
                            priority: "low",
                            peer,
                            peer_high_since_low,
                        };
                        peer_high_since_low = 0;
                        process_low_priority_action(
                            &handle, peek_timeout, action, dispatch, &last_poke_completed_at,
                        ).await;
                    }
                    None => low_open = false,
                },
                system_high_priority_poke = system_high.recv(), if system_high_open => match system_high_priority_poke {
                    Some((_, poke)) => {
                        dispatch_sequence += 1;
                        process_poke(
                            &handle, poke,
                            DispatchContext {
                                sequence: dispatch_sequence, priority: "system_high",
                                peer: None, peer_high_since_low,
                            },
                            &last_poke_completed_at,
                        ).await;
                    }
                    None => system_high_open = false,
                },
                peer_high_priority_poke = peer_high.recv(), if peer_high_open => match peer_high_priority_poke {
                    Some((peer, poke)) => {
                        dispatch_sequence += 1;
                        peer_high_since_low = peer_high_since_low.saturating_add(1);
                        process_poke(
                            &handle, poke,
                            DispatchContext {
                                sequence: dispatch_sequence, priority: "peer_high",
                                peer: Some(peer), peer_high_since_low,
                            },
                            &last_poke_completed_at,
                        ).await;
                    }
                    None => peer_high_open = false,
                },
                _ = handle.next_effect() => {
                    // Drain the broadcast channel so it does not lag.
                }
            }
        } else {
            select! { biased;
                system_high_priority_poke = system_high.recv(), if system_high_open => match system_high_priority_poke {
                    Some((_, poke)) => {
                        dispatch_sequence += 1;
                        process_poke(
                            &handle, poke,
                            DispatchContext {
                                sequence: dispatch_sequence, priority: "system_high",
                                peer: None, peer_high_since_low,
                            },
                            &last_poke_completed_at,
                        ).await;
                    }
                    None => system_high_open = false,
                },
                peer_high_priority_poke = peer_high.recv(), if peer_high_open => match peer_high_priority_poke {
                    Some((peer, poke)) => {
                        dispatch_sequence += 1;
                        peer_high_since_low = peer_high_since_low.saturating_add(1);
                        process_poke(
                            &handle, poke,
                            DispatchContext {
                                sequence: dispatch_sequence, priority: "peer_high",
                                peer: Some(peer), peer_high_since_low,
                            },
                            &last_poke_completed_at,
                        ).await;
                    }
                    None => peer_high_open = false,
                },
                low_priority_action = low.recv(), if low_open => match low_priority_action {
                    Some((peer, action)) => {
                        dispatch_sequence += 1;
                        let dispatch = DispatchContext {
                            sequence: dispatch_sequence, priority: "low", peer,
                            peer_high_since_low,
                        };
                        peer_high_since_low = 0;
                        process_low_priority_action(
                            &handle, peek_timeout, action, dispatch, &last_poke_completed_at,
                        ).await;
                    }
                    None => low_open = false,
                },
                _ = handle.next_effect() => {
                    // Drain the broadcast channel so it does not lag.
                }
            }
        }
    }
}

async fn process_poke(
    handle: &NockAppHandle,
    TrafficCopPoke {
        queued_at,
        wire,
        cause,
        timing,
        observer,
        enable,
        result,
        _byte_lease,
    }: TrafficCopPoke,
    dispatch: DispatchContext,
    last_poke_completed_at: &Arc<AtomicU64>,
) {
    if result.is_closed() {
        if let Some(timing) = timing {
            let _ = timing.send(Duration::ZERO);
        }
        log_kernel_service(dispatch, "poke", queued_at, Instant::now(), "cancelled");
        return;
    }
    let enabled = enable.await;
    let started_at = Instant::now();
    debug!(
        target: "nockchain::kernel_queue",
        monotonic_us = observation_time_us(),
        dispatch_seq = dispatch.sequence,
        priority = dispatch.priority,
        peer = ?dispatch.peer,
        peer_high_since_low = dispatch.peer_high_since_low,
        operation = "poke",
        queue_wait_ms = started_at.duration_since(queued_at).as_secs_f64() * 1_000.0,
        enabled,
        "Dispatching queued kernel operation"
    );
    if !enabled {
        trace!(
            priority = dispatch.priority,
            had_timing_channel = timing.is_some(),
            "Traffic cop gated poke before dispatch"
        );
        if let Some(timing) = timing {
            let _ = timing.send(Duration::ZERO);
        }
        let _ = result.send(Ok(PokeResult::Nack)).inspect_err(|_e| {
            error!(priority = dispatch.priority, "Failed to send poke result");
        });
        // A gated Nack is not a kernel round trip.
        log_kernel_service(dispatch, "poke", queued_at, started_at, "gated");
        return;
    }
    if result.is_closed() {
        if let Some(timing) = timing {
            let _ = timing.send(Duration::ZERO);
        }
        log_kernel_service(dispatch, "poke", queued_at, started_at, "cancelled");
        return;
    }

    // No wall-clock timeout: slow consensus validation runs to completion.
    let res = match observer {
        Some(observer) => handle.poke_observed(wire, cause, observer).await,
        None => handle.poke(wire, cause).await,
    };
    last_poke_completed_at.store(unix_now(), Ordering::Relaxed);
    let outcome = match &res {
        Ok(PokeResult::Ack) => "ack",
        Ok(PokeResult::Nack) => "nack",
        Err(_) => "error",
    };
    log_kernel_service(dispatch, "poke", queued_at, started_at, outcome);
    if let Some(timing) = timing {
        let _ = timing.send(started_at.elapsed());
    }
    let _ = result.send(res).inspect_err(|_e| {
        error!(priority = dispatch.priority, "Failed to send poke result");
    });
}

async fn process_low_priority_action(
    handle: &NockAppHandle,
    peek_timeout: Duration,
    action: TrafficCopAction,
    dispatch: DispatchContext,
    last_poke_completed_at: &Arc<AtomicU64>,
) {
    match action {
        TrafficCopAction::Poke(poke) => {
            process_poke(handle, poke, dispatch, last_poke_completed_at).await;
        }
        TrafficCopAction::Peek {
            path,
            queued_at,
            result,
            _byte_lease,
        } => {
            let started_at = Instant::now();
            debug!(
                target: "nockchain::kernel_queue",
                monotonic_us = observation_time_us(),
                dispatch_seq = dispatch.sequence,
                priority = dispatch.priority,
                peer = ?dispatch.peer,
                peer_high_since_low = dispatch.peer_high_since_low,
                operation = "peek",
                queue_wait_ms = started_at.duration_since(queued_at).as_secs_f64() * 1_000.0,
                "Dispatching queued kernel operation"
            );
            let res = match tokio::time::timeout(peek_timeout, handle.peek(path)).await {
                Ok(res) => {
                    last_poke_completed_at.store(unix_now(), Ordering::Relaxed);
                    res
                }
                Err(_) => {
                    warn!(
                        timeout_ms = peek_timeout.as_secs_f64() * 1_000.0,
                        "Low priority peek timed out"
                    );
                    Err(NockAppError::Timeout)
                }
            };
            let outcome = match &res {
                Ok(Some(_)) => "some",
                Ok(None) => "none",
                Err(NockAppError::Timeout) => "timeout",
                Err(_) => "error",
            };
            log_kernel_service(dispatch, "peek", queued_at, started_at, outcome);
            let _ = result.send(res).inspect_err(|_e| {
                error!("Failed to send low priority peek result");
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use nockapp::nockapp::test::setup_nockapp;
    use nockapp::wire::SystemWire;
    use nockvm::noun::{NounAllocator, D};

    use super::*;

    fn slab(value: u64) -> NounSlab {
        let mut slab = NounSlab::new();
        slab.set_root(D(value));
        slab
    }

    fn poke(
        value: u64,
    ) -> (
        TrafficCopPoke,
        oneshot::Receiver<Result<PokeResult, NockAppError>>,
    ) {
        let (result, receiver) = oneshot::channel();
        (
            TrafficCopPoke {
                queued_at: Instant::now(),
                wire: SystemWire.to_wire(),
                cause: slab(value),
                timing: None,
                observer: None,
                enable: Box::pin(async { true }),
                result,
                _byte_lease: None,
            },
            receiver,
        )
    }

    fn peer_id(tag: u8) -> PeerId {
        PeerId::from_bytes(&[0, 1, tag]).expect("one-byte identity multihash")
    }

    #[tokio::test]
    async fn peer_lanes_reserve_capacity_and_return_undelivered_work() {
        use futures::FutureExt;

        let (traffic, mut queues) = TrafficCop::channels(8, 4);
        let gossip = |tag| HighPriorityWire::Peer(Libp2pWire::Gossip(peer_id(tag)));
        let response = |tag| HighPriorityWire::Peer(Libp2pWire::Response(peer_id(tag)));
        let submit =
            |wire| traffic.poke_high_priority(wire, slab(1), Box::pin(async { true }), None);
        let admit = |wire| {
            let mut pending = Box::pin(submit(wire));
            assert!(pending.as_mut().now_or_never().is_none());
            pending
        };
        let reject = |wire| {
            assert!(matches!(
                submit(wire).now_or_never(),
                Some(Err(NockAppError::MPSCFullError(IOAction::Poke { .. })))
            ));
        };

        let first = admit(gossip(1));
        let _second = admit(gossip(1));
        reject(gossip(1));
        let _third = admit(gossip(2));
        let _fourth = admit(gossip(2));
        reject(gossip(3));

        // Neither same-peer nor global gossip pressure consumes response
        // admission. Ordinary responses in turn leave the flush slot free.
        let first_response = admit(response(1));
        reject(response(1));
        let _b = admit(response(2));
        let _c = admit(response(3));
        reject(response(4));
        let _flush = admit(HighPriorityWire::DeferredBlock(peer_id(1)));
        reject(HighPriorityWire::DeferredBlock(peer_id(4)));

        let (_, poke) = queues.peer_high.recv().await.expect("response queued");
        poke.result
            .send(Ok(PokeResult::Ack))
            .expect("live receiver");
        assert!(matches!(
            first_response.now_or_never(),
            Some(Ok(PokeResult::Ack))
        ));
        let (_, poke) = queues.peer_high.recv().await.expect("gossip queued");
        poke.result
            .send(Ok(PokeResult::Ack))
            .expect("live receiver");
        assert!(matches!(first.now_or_never(), Some(Ok(PokeResult::Ack))));
        let _retry = admit(gossip(1));
    }

    #[tokio::test]
    async fn peer_lanes_alternate_and_rotate_peers_without_waiting_for_an_idle_lane() {
        use futures::FutureExt;

        let (traffic, mut queues) = TrafficCop::channels(16, 8);
        let a = peer_id(1);
        let b = peer_id(2);
        let mut receipts = Vec::new();
        for (queue, peer) in [
            (&traffic.gossip, a),
            (&traffic.gossip, a),
            (&traffic.gossip, b),
            (&traffic.responses, a),
            (&traffic.responses, a),
            (&traffic.responses, b),
            (&traffic.responses, b),
            (&traffic.responses, b),
        ] {
            let (action, receipt) = poke(1);
            queue.send(peer, action).expect("queue has room");
            receipts.push(receipt);
        }
        // Each lane rotates A, B, A. The two remaining responses can run
        // consecutively without waiting for gossip.
        for index in [3usize, 0, 5, 2, 4, 1, 6, 7] {
            let (_, action) = queues
                .peer_high
                .recv()
                .now_or_never()
                .flatten()
                .expect("a peer turn must be available");
            action
                .result
                .send(Ok(PokeResult::Ack))
                .expect("live receiver");
            assert!(matches!(
                receipts[index].try_recv(),
                Ok(Ok(PokeResult::Ack))
            ));
        }
    }

    async fn queued_low_work_survives_interleaved_system_work(low_is_peek: bool) {
        let (_home, app) = setup_nockapp("test-ker.jam").await;
        let base = app.get_handle();
        let (io_sender, mut io_receiver) = tokio::sync::mpsc::channel(16);
        let handle = NockAppHandle {
            io_sender,
            effect_sender: base.effect_sender.clone(),
            effect_receiver: tokio::sync::Mutex::new(base.effect_sender.subscribe()),
            metrics: base.metrics.clone(),
            exit: base.exit.clone(),
        };
        let (traffic, queues) = TrafficCop::channels(32, 32);
        let mut receipts = Vec::new();
        let peer = PeerId::random();
        for index in 0..12 {
            let (action, receipt) = poke(2);
            receipts.push(receipt);
            let queue = if index % 2 == 0 {
                &traffic.responses
            } else {
                &traffic.gossip
            };
            queue.send(peer, action).expect("peer work should queue");
        }
        let (peek_result, peek_receipt) = oneshot::channel();
        let (low_poke, low_poke_receipt) = poke(3);
        if low_is_peek {
            traffic
                .low_priority
                .send(
                    Some(peer),
                    TrafficCopAction::Peek {
                        path: slab(0),
                        queued_at: Instant::now(),
                        result: peek_result,
                        _byte_lease: None,
                    },
                )
                .expect("peek should queue");
        } else {
            traffic
                .low_priority
                .send(Some(peer), TrafficCopAction::Poke(low_poke))
                .expect("low poke should queue");
        }
        let worker = tokio::spawn(traffic_cop_task(
            handle,
            queues,
            Duration::from_secs(2),
            Arc::new(AtomicU64::new(0)),
        ));
        let mut peer_dispatches = 0;
        loop {
            let action = tokio::time::timeout(Duration::from_secs(2), io_receiver.recv())
                .await
                .expect("queued work should reach its consumer")
                .expect("kernel channel should stay open");
            match action {
                IOAction::Poke {
                    poke: cause,
                    ack_channel,
                    ..
                } => {
                    let space = cause.noun_space();
                    let value = unsafe { *cause.root() }
                        .in_space(&space)
                        .as_atom()
                        .expect("fixture cause should be an atom")
                        .as_u64()
                        .expect("fixture cause should fit u64");
                    if value == 3 {
                        assert!(!low_is_peek);
                        assert_eq!(peer_dispatches, 8);
                        ack_channel
                            .send(PokeResult::Ack)
                            .expect("low consumer should be waiting");
                        assert!(matches!(low_poke_receipt.await, Ok(Ok(PokeResult::Ack))));
                        break;
                    }
                    if value == 2 {
                        peer_dispatches += 1;
                        // Timer/system work is available after every peer
                        // completion. It must not reset the peer allowance.
                        let (system, receipt) = poke(1);
                        receipts.push(receipt);
                        traffic
                            .system_high_priority_pokes
                            .send((), system)
                            .expect("system work should queue");
                    }
                    ack_channel
                        .send(PokeResult::Ack)
                        .expect("poke consumer should be waiting");
                }
                IOAction::Peek { result_channel, .. } => {
                    assert!(low_is_peek);
                    assert_eq!(peer_dispatches, 8);
                    result_channel
                        .send(Some(slab(99)))
                        .expect("peek consumer should be waiting");
                    assert!(matches!(peek_receipt.await, Ok(Ok(Some(_)))));
                    break;
                }
            }
        }
        worker.abort();
        let _ = worker.await;
    }

    #[tokio::test]
    async fn queued_peek_is_served_after_eight_peer_pokes_despite_system_pokes() {
        queued_low_work_survives_interleaved_system_work(true).await;
    }

    #[tokio::test]
    async fn queued_low_poke_is_served_after_eight_peer_pokes_despite_system_pokes() {
        queued_low_work_survives_interleaved_system_work(false).await;
    }

    #[test]
    fn queue_byte_budget_enforces_per_peer_and_total_caps_and_releases_on_drop() {
        let budget = Arc::new(QueueByteBudget::new(4096, 2048));
        let peer_a = PeerId::random();
        let peer_b = PeerId::random();
        let peer_c = PeerId::random();

        let lease_a1 = budget
            .try_reserve(Some(peer_a), 1536)
            .expect("peer_a under cap should reserve");
        assert!(
            budget.try_reserve(Some(peer_a), 1024).is_none(),
            "peer_a exceeding per-peer cap must be rejected"
        );
        let lease_b1 = budget
            .try_reserve(Some(peer_b), 2048)
            .expect("peer_b under both caps should reserve");
        assert!(
            budget.try_reserve(Some(peer_c), 1024).is_none(),
            "peer_c exceeding global cap must be rejected"
        );

        drop(lease_a1);
        let lease_a2 = budget
            .try_reserve(Some(peer_a), 1536)
            .expect("released peer_a bytes must be reusable");
        drop(lease_a2);
        drop(lease_b1);

        let usage = budget.usage.lock().expect("lock usage");
        assert_eq!(usage.total_bytes, 0);
        assert!(usage.per_peer_bytes.is_empty());
    }
}
