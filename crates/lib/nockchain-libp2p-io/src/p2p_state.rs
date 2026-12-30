use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use libp2p::core::ConnectedPoint;
use libp2p::request_response::OutboundRequestId;
use libp2p::swarm::ConnectionId;
use libp2p::{Multiaddr, PeerId, Swarm};
use nockapp::noun::slab::NounSlab;
use nockapp::NockAppError;
#[cfg(test)]
use nockvm::noun::NounAllocator;
use nockvm::noun::{Noun, NounSpace};
use rand::prelude::SliceRandom;
use smallvec::SmallVec;
use tracing::{debug, info, trace, warn};

use crate::ip_block::PeerExclusions;
use crate::messages::{NockchainDataRequest, NockchainFact, NockchainRequest, RequestReplayKey};
use crate::metrics::NockchainP2PMetrics;
use crate::p2p_util::{multiaddr_without_p2p, same_endpoint_without_p2p, MultiaddrExt};
use crate::peer_stats::{
    global_peer_stats_registry, unix_timestamp_millis, PeerReqResGeneration, PeerStatsEntry,
    PeerStatsRegistry, PeerStatsSnapshot,
};
use crate::tip5_util::tip5_hash_to_base58;

const TX_SOURCE_HINT_CAP: usize = 65_536;
const BLOCK_HEIGHT_ATTEMPT_CAP: usize = 65_536;
const KERNEL_BLOCK_HEIGHT_REQUEST_CAP: usize = 65_536;
const SEEN_BLOCKS_CAP: usize = 65_536;
const SEEN_TXS_CAP: usize = 65_536;
const RESPONSE_CACHE_MAX_BYTES: u64 = 100 * 1024 * 1024;
const RESPONSE_CACHE_MAX_ENTRIES: usize = 4_096;
const REJECTED_POW_BLOCKS_CAP: usize = 65_536;
const BLOCK_RECEIPT_CAP: usize = 65_536;
const BLOCK_ECHO_SOURCE_CAP: usize = 65_536;
const ELDERS_NEGATIVE_CACHE_CAP: usize = 8_192;
const ELDERS_REQUEST_COOLDOWN_CAP: usize = 8_192;
const RECENT_ADDRESS_CAP: usize = 16_384;
const RECENT_ADDRESS_TTL: Duration = Duration::from_secs(120);
const MAX_IDLE_IP_BUCKETS: usize = 16_384;
const IP_BUCKET_SWEEP_INTERVAL: Duration = Duration::from_secs(30);
const INBOUND_CODEC_FAILURE_WINDOW: Duration = Duration::from_secs(60);
const INBOUND_CODEC_FAILURE_CLOSE_THRESHOLD: usize = 3;
const INBOUND_CODEC_CLOSE_STRIKE_WINDOW: Duration = Duration::from_secs(300);
const INBOUND_CODEC_BLOCK_STRIKE_THRESHOLD: usize = 2;
const INBOUND_CODEC_TRACKER_CAP: usize = 4_096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InboundCodecFailureAction {
    WeakAbuseOnly,
    CloseAndStrongAbuse,
    CloseStrongAbuseAndBlockPeer,
}

#[derive(Default)]
struct InboundCodecFailureTracker {
    recent_failures: VecDeque<(Instant, bool)>,
    closed_connections: VecDeque<(ConnectionId, Instant, bool)>,
    last_seen: Option<Instant>,
}

fn record_bounded_recent_address<K: Ord + Copy>(
    entries: &mut BTreeMap<K, (Multiaddr, Instant, u64)>,
    order: &mut VecDeque<(u64, K)>,
    next_generation: &mut u64,
    key: K,
    addr: &Multiaddr,
    now: Instant,
    ttl: Duration,
    cap: usize,
) {
    let generation = *next_generation;
    *next_generation = next_generation.wrapping_add(1);
    entries.insert(key, (addr.clone(), now, generation));
    order.push_back((generation, key));

    while let Some(&(entry_gen, entry_key)) = order.front() {
        let should_remove = match entries.get(&entry_key) {
            None => {
                order.pop_front();
                continue;
            }
            Some((_, _, current_gen)) if *current_gen != entry_gen => {
                order.pop_front();
                continue;
            }
            Some((_, recorded_at, _)) => {
                now.saturating_duration_since(*recorded_at) > ttl || entries.len() > cap
            }
        };
        if should_remove {
            order.pop_front();
            entries.remove(&entry_key);
        } else {
            break;
        }
    }

    if order.len() > cap.saturating_mul(2) {
        order.retain(|(entry_gen, entry_key)| {
            entries
                .get(entry_key)
                .is_some_and(|(_, _, current_gen)| current_gen == entry_gen)
        });
    }
}
/// Minimum spacing between identical outbound elders requests (same block
/// id, same target peer). A repeat inside this window is always redundant:
/// the previous response is either in flight or was just processed. During
/// a deep reorg the kernel legitimately re-emits the same elders request on
/// every duplicate-block poke, which without damping turns into a burst of
/// redundant outbound requests.
pub(crate) const ELDERS_REQUEST_COOLDOWN: Duration = Duration::from_secs(5);
/// Upper bound on how long one peer's elders slot is held.
///
/// A peer gets at most one elders request in flight, independently of the
/// block id named by the request.
///
/// The recovery walk is sequential -- each response drives the next request --
/// so it never wants two at once and is not slowed. This exceeds the req-res
/// timeout so a live request is never double-issued, and expiring the slot
/// keeps a peer that never answers from wedging recovery.
pub(crate) const ELDERS_INFLIGHT_TTL: Duration = Duration::from_secs(35);
/// Upper bound on how long an in-flight processing claim is honored. A
/// kernel poke completes in milliseconds, so any claim older than this was
/// leaked by a delivery path that never released it. Expiring stale claims
/// turns such a leak into a short delivery delay instead of a permanent
/// gate on that block or tx (and a frozen catch-up frontier).
pub(crate) const PROCESSING_CLAIM_TTL: Duration = Duration::from_secs(60);
const RESPONSE_SIZE_HINT_CAP: usize = 16_384;
const DEFERRED_HEARD_BLOCK_TOTAL_CAP: usize = 65_536;
pub(crate) const DEFERRED_HEARD_BLOCK_PER_PEER_CAP: usize = 4_096;
const DEFERRED_HEARD_BLOCK_TOTAL_BYTES_CAP: u64 = 256 * 1024 * 1024;
pub(crate) const DEFERRED_HEARD_BLOCK_PER_PEER_BYTES_CAP: u64 = 64 * 1024 * 1024;
const INBOUND_REPLAY_TOTAL_CAP: usize = 65_536;

#[derive(Default)]
struct IpInfo {
    request_count: u64,
    connections: BTreeSet<ConnectionId>,
}

struct ConnectionInfo {
    peer_id: PeerId,
    ping_failure_count: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct IpBucket(IpAddr);

impl IpBucket {
    pub(crate) fn from_ip(ip: IpAddr) -> Self {
        match crate::p2p_util::canonical_ip(ip) {
            IpAddr::V4(ip) => Self(IpAddr::V4(ip)),
            IpAddr::V6(ip) => {
                let masked = u128::from(ip) & (!0u128 << 64);
                Self(IpAddr::V6(masked.into()))
            }
        }
    }
}

impl fmt::Display for IpBucket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            IpAddr::V4(ip) => write!(f, "{ip}/32"),
            IpAddr::V6(ip) => write!(f, "{ip}/64"),
        }
    }
}

#[derive(Debug, Clone)]
struct GossipBucketState {
    tokens: u32,
    last_refill: Instant,
    // Fractional tokens in billionths, retained between subsecond arrivals.
    refill_remainder: u32,
}

fn refill_gossip_bucket(
    gossip: &mut GossipBucketState,
    capacity: u32,
    refill_per_second: u32,
    now: Instant,
) {
    const NANOS_PER_SECOND: u128 = 1_000_000_000;
    let elapsed_nanos = now.saturating_duration_since(gossip.last_refill).as_nanos();
    let accrued = elapsed_nanos
        .saturating_mul(u128::from(refill_per_second))
        .saturating_add(u128::from(gossip.refill_remainder));
    let whole_tokens = accrued / NANOS_PER_SECOND;
    gossip.tokens = u128::from(gossip.tokens)
        .saturating_add(whole_tokens)
        .min(u128::from(capacity)) as u32;
    // Time spent full cannot fund a later burst above the configured rate.
    gossip.refill_remainder = if gossip.tokens == capacity {
        0
    } else {
        (accrued % NANOS_PER_SECOND) as u32
    };
    gossip.last_refill = gossip.last_refill.max(now);
}

#[derive(Default)]
struct IpBucketInfo {
    request_count: u64,
    connections: BTreeSet<ConnectionId>,
    gossip: Option<GossipBucketState>,
    gossip_capacity: u32,
    gossip_refill_per_second: u32,
    last_activity: Option<Instant>,
    idle_gen: u64,
}

fn clear_if_idle_and_full_gossip(info: &mut IpBucketInfo, now: Instant) {
    if !info.connections.is_empty() {
        return;
    }
    let Some(gossip) = info.gossip.as_mut() else {
        return;
    };
    if info.gossip_capacity == 0 {
        info.gossip = None;
        return;
    }
    refill_gossip_bucket(
        gossip, info.gossip_capacity, info.gossip_refill_per_second, now,
    );
    if gossip.tokens >= info.gossip_capacity {
        info.gossip = None;
    }
}

fn ip_bucket_is_evictable(info: &IpBucketInfo) -> bool {
    info.connections.is_empty() && info.request_count == 0 && info.gossip.is_none()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InboundReplayAdmission {
    Accepted,
    Replayed,
    Disabled,
}

#[derive(Default)]
struct PeerReplayCache {
    entries: BTreeMap<RequestReplayKey, Instant>,
    order: VecDeque<RequestReplayKey>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum IpBucketAdmission {
    UnknownConnection,
    MissingIp,
    Admitted {
        bucket: IpBucket,
        count: u64,
        limit: u64,
    },
    Rejected {
        bucket: IpBucket,
        count: u64,
        limit: u64,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum GossipBucketAdmission {
    UnknownConnection,
    MissingIp,
    Admitted {
        bucket: IpBucket,
        remaining_tokens: u32,
    },
    Rejected {
        bucket: IpBucket,
    },
}

#[derive(Default)]
struct PeerRequestHealth {
    successes: u64,
    failures: u64,
    last_success: Option<Instant>,
    last_failure: Option<Instant>,
    last_exhausted_height_error: Option<Instant>,
    last_chain_progress: Option<(Instant, u64)>,
    direct_selection: Option<(Arc<OnceLock<Instant>>, u64)>,
}

impl PeerRequestHealth {
    fn latest_progress(&self) -> Option<(Instant, u64)> {
        let direct = self
            .direct_selection
            .as_ref()
            .and_then(|(selection, height)| selection.get().map(|at| (*at, *height)));
        self.last_chain_progress.max(direct)
    }

    fn recent_progress_height(&self, now: Instant) -> Option<u64> {
        let (at, height) = self.latest_progress()?;
        (now.duration_since(at) < PREFETCH_BANDWIDTH_WINDOW).then_some(height)
    }

    fn has_recent_height_error(&self, now: Instant) -> bool {
        self.last_exhausted_height_error.is_some_and(|failed_at| {
            now.duration_since(failed_at) < PREFETCH_BANDWIDTH_WINDOW
                && self.latest_progress().is_none_or(|(at, _)| at <= failed_at)
        })
    }
}

#[derive(Default)]
struct ResponseSizeHints {
    block_message_bytes_by_height: BTreeMap<u64, usize>,
    bundle_message_bytes_by_height: BTreeMap<u64, usize>,
    tx_message_bytes_by_id: BTreeMap<String, usize>,
    elders_message_bytes_by_id: BTreeMap<String, usize>,
}

/// Phase 5 per-height retry budget record. `failures` is the running
/// consecutive-failure count; once it hits the configured budget,
/// `stuck_until` is set and further retries skip until the backoff
/// elapses. Cleared on a successful response that routes the height
/// to the kernel.
#[derive(Debug, Clone)]
pub struct HeightFailureRecord {
    pub failures: u8,
    pub stuck_until: Option<Instant>,
    pub last_observed: Instant,
}

/// Bandwidth window length for the prefetch peer and IP-bucket caps.
const PREFETCH_BANDWIDTH_WINDOW: Duration = Duration::from_secs(60);
const PREFETCH_BANDWIDTH_BUCKET_MULTIPLIER: usize = 4;
const PREFETCH_BANDWIDTH_BUCKET_COUNT_CAP: usize = 4096;
const PREFETCH_BANDWIDTH_BUCKET_BIN_WIDTH: Duration = Duration::from_secs(1);
const PREFETCH_PEER_COOLDOWN_INITIAL: Duration = Duration::from_secs(2);
const PREFETCH_PEER_COOLDOWN_MAX: Duration = Duration::from_secs(60);
const PREFETCH_PEER_ACTIVE_REQUEST_BIAS: f64 = 1.5;
const PREFETCH_PEER_EWMA_ALPHA: f64 = 0.2;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RangeCapability {
    #[default]
    Unknown,
    Supported,
    Unsupported,
}

#[derive(Debug, Clone, Default)]
struct PrefetchPeerRangeStats {
    capability: RangeCapability,
    success_count: u64,
    failure_count: u64,
    timeout_count: u64,
    response_bytes_ewma: Option<f64>,
    rtt_ms_ewma: Option<f64>,
    cooldown_until: Option<Instant>,
}

/// Phase 4 prefetch context tracked alongside an `OutboundRequestId`.
/// Recorded on dispatch via `register_prefetch` and cleared on response or
/// failure via `clear_prefetch`. Carries enough metadata to maintain the
/// covered-heights set and per-peer counts. `started_at` is wired up
/// today so Phase 5 watchdog instrumentation can flag stuck prefetches
/// without changing the field surface.
#[derive(Debug, Clone)]
pub struct InflightPrefetch {
    pub peer_id: PeerId,
    pub start_height: u64,
    pub len: u8,
    #[allow(dead_code)]
    pub started_at: Instant,
}

fn height_in_prefetch(height: u64, prefetch: &InflightPrefetch) -> bool {
    let end_exclusive = prefetch.start_height + u64::from(prefetch.len);
    height >= prefetch.start_height && height < end_exclusive
}

/// Extract the (start_height, len) of a `BlockRangeWithTxs` request, or
/// `None` for any other request shape. Used by `record_outbound_request`
/// to register catch-up prefetches without changing the SwarmAction
/// surface.
fn prefetch_range_from_request(request: &NockchainRequest) -> Option<(u64, u8)> {
    let items: &[crate::messages::BatchRequestItem] = match request {
        NockchainRequest::BatchRequest { items, .. } => items.as_slice(),
        NockchainRequest::AuthenticatedGossip { .. } => return None,
    };
    if let [item] = items {
        if let Ok(NockchainDataRequest::BlockRangeWithTxs { start_height, len }) =
            crate::messages::decode_request_item_message(&item.message)
        {
            return Some((start_height, len));
        }
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockSource {
    /// Block arrived via inbound gossip / request-response with a height
    /// above the current frontier. The original deferred-block flow.
    Gossip,
    /// Explicit catch-up prefetch. Delivery also requires kernel demand.
    Prefetch,
}

#[derive(Debug, Clone)]
struct DeferredHeardBlock {
    peer_id: PeerId,
    fact: NockchainFact,
    retained_bytes: u64,
    source: BlockSource,
}

impl DeferredHeardBlock {
    fn eligible_at_frontier(&self, requested: bool) -> bool {
        match self.source {
            BlockSource::Gossip => true,
            BlockSource::Prefetch => requested,
        }
    }
}

pub(crate) struct DeferredFlushEntry {
    pub height: u64,
    pub block_id: String,
    pub peer_id: PeerId,
    pub fact: NockchainFact,
    pub source: BlockSource,
    pub retained_bytes: u64,
}

struct DeferredFlushLease {
    peer_id: PeerId,
    retained_bytes: u64,
    request_generation: Option<u64>,
    valid: bool,
}

impl ResponseSizeHints {
    const BLOCK_HEIGHT_WINDOW: u64 = 16;
    const BLOCK_FORWARD_SAMPLE_COUNT: usize = 16;
    const RANGE_RESPONSE_TARGET_NUMERATOR: usize = 31;
    const RANGE_RESPONSE_TARGET_DENOMINATOR: usize = 32;

    fn estimate(
        &self,
        request: &NockchainDataRequest,
        fallback_message_bytes: usize,
    ) -> (usize, &'static str) {
        match request {
            NockchainDataRequest::BlockByHeight(height) => {
                self.estimate_block_message_bytes(*height, fallback_message_bytes)
            }
            NockchainDataRequest::BlockWithTxsByHeight(height) => {
                self.estimate_bundle_message_bytes(*height, fallback_message_bytes)
            }
            NockchainDataRequest::BlockRangeWithTxs { start_height, len } => {
                // Per-block estimate scaled by the requested length. The
                // caller-supplied `fallback_message_bytes` is sized for a
                // single-bundle worst case (gen2_item_max_bytes around 2 MiB);
                // multiplying that ceiling by `len` would project a cold-
                // cache range well past the batch cap and cause the
                // responder to reject the request as TooLarge before
                // any real bundle data was ever observed. Divide the
                // single-bundle fallback by `len`, with response-budget
                // headroom for CBOR envelope overhead, to admit the
                // request and let the actual packing budget enforce the
                // real ceiling.
                let len_usize = usize::from(*len).max(1);
                let cold_target = fallback_message_bytes
                    .saturating_mul(Self::RANGE_RESPONSE_TARGET_NUMERATOR)
                    .checked_div(Self::RANGE_RESPONSE_TARGET_DENOMINATOR)
                    .unwrap_or(fallback_message_bytes)
                    .max(1);
                let cold_fallback = cold_target.checked_div(len_usize).unwrap_or(1).max(1);
                let (per_block, basis) =
                    self.estimate_bundle_message_bytes(*start_height, cold_fallback);
                let uncapped_total = per_block.saturating_mul(len_usize);
                let total = uncapped_total.min(cold_target);
                let source = match basis {
                    "configured_bundle_cap" => "range_cold_budget_scaled",
                    _ if total < uncapped_total => "range_bundle_capped",
                    _ => "range_bundle_scaled",
                };
                (total, source)
            }
            NockchainDataRequest::EldersById(id, _, _) => self.estimate_id_message_bytes(
                &self.elders_message_bytes_by_id, id, fallback_message_bytes,
            ),
            NockchainDataRequest::RawTransactionById(id, _) => self.estimate_id_message_bytes(
                &self.tx_message_bytes_by_id, id, fallback_message_bytes,
            ),
        }
    }

    fn estimate_id_message_bytes(
        &self,
        hints: &BTreeMap<String, usize>,
        id: &str,
        fallback_message_bytes: usize,
    ) -> (usize, &'static str) {
        hints
            .get(id)
            .copied()
            .map(|message_bytes| (message_bytes, "exact_request"))
            .unwrap_or((fallback_message_bytes, "configured_fallback"))
    }

    fn estimate_block_message_bytes(
        &self,
        height: u64,
        fallback_message_bytes: usize,
    ) -> (usize, &'static str) {
        if let Some(message_bytes) = self.block_message_bytes_by_height.get(&height).copied() {
            return (message_bytes, "exact_request");
        }

        if let Some((highest_height, _)) = self.block_message_bytes_by_height.last_key_value() {
            if height > *highest_height {
                if let Some(message_bytes) = self
                    .block_message_bytes_by_height
                    .iter()
                    .rev()
                    .take(Self::BLOCK_FORWARD_SAMPLE_COUNT)
                    .map(|(_, message_bytes)| *message_bytes)
                    .max()
                {
                    return (message_bytes, "block_forward_tail");
                }
            }
        }

        let window_start = height.saturating_sub(Self::BLOCK_HEIGHT_WINDOW);
        let window_end = height.saturating_add(Self::BLOCK_HEIGHT_WINDOW);
        self.block_message_bytes_by_height
            .range(window_start..=window_end)
            .map(|(_, message_bytes)| *message_bytes)
            .max()
            .map(|message_bytes| (message_bytes, "block_height_window"))
            .unwrap_or((fallback_message_bytes, "configured_fallback"))
    }

    fn estimate_bundle_message_bytes(
        &self,
        height: u64,
        fallback_message_bytes: usize,
    ) -> (usize, &'static str) {
        if let Some(message_bytes) = self.bundle_message_bytes_by_height.get(&height).copied() {
            return (message_bytes, "exact_bundle_request");
        }

        if let Some((highest_height, _)) = self.bundle_message_bytes_by_height.last_key_value() {
            if height > *highest_height {
                if let Some(message_bytes) = self
                    .bundle_message_bytes_by_height
                    .iter()
                    .rev()
                    .take(Self::BLOCK_FORWARD_SAMPLE_COUNT)
                    .map(|(_, message_bytes)| *message_bytes)
                    .max()
                {
                    return (message_bytes, "bundle_forward_tail");
                }
            }
        }

        let window_start = height.saturating_sub(Self::BLOCK_HEIGHT_WINDOW);
        let window_end = height.saturating_add(Self::BLOCK_HEIGHT_WINDOW);
        self.bundle_message_bytes_by_height
            .range(window_start..=window_end)
            .map(|(_, message_bytes)| *message_bytes)
            .max()
            .map(|message_bytes| (message_bytes, "bundle_height_window"))
            .unwrap_or((fallback_message_bytes, "configured_bundle_cap"))
    }

    fn record_max<K: Clone + Ord>(hints: &mut BTreeMap<K, usize>, key: K, message_bytes: usize) {
        hints
            .entry(key)
            .and_modify(|existing| *existing = (*existing).max(message_bytes))
            .or_insert(message_bytes);
        while hints.len() > RESPONSE_SIZE_HINT_CAP {
            let Some(oldest_key) = hints.keys().next().cloned() else {
                break;
            };
            hints.remove(&oldest_key);
        }
    }

    fn record(&mut self, request: &NockchainDataRequest, message_bytes: usize) {
        match request {
            NockchainDataRequest::BlockByHeight(height) => {
                Self::record_max(
                    &mut self.block_message_bytes_by_height, *height, message_bytes,
                );
            }
            NockchainDataRequest::BlockWithTxsByHeight(height) => {
                Self::record_max(
                    &mut self.bundle_message_bytes_by_height, *height, message_bytes,
                );
            }
            NockchainDataRequest::EldersById(id, _, _) => {
                Self::record_max(
                    &mut self.elders_message_bytes_by_id,
                    id.clone(),
                    message_bytes,
                );
            }
            NockchainDataRequest::RawTransactionById(id, _) => {
                Self::record_max(&mut self.tx_message_bytes_by_id, id.clone(), message_bytes);
            }
            NockchainDataRequest::BlockRangeWithTxs { start_height, len } => {
                let len_usize = usize::from(*len).max(1);
                let per_height = message_bytes.div_ceil(len_usize).max(1);
                for offset in 0..u64::from(*len) {
                    Self::record_max(
                        &mut self.bundle_message_bytes_by_height,
                        start_height.saturating_add(offset),
                        per_height,
                    );
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct RequestEndpoint {
    pub connection_id: ConnectionId,
    pub endpoint: SocketAddr,
}

pub(crate) type RequestEndpoints = SmallVec<[RequestEndpoint; 2]>;

pub(crate) struct PrefetchBudgetObservation {
    pub endpoint: SocketAddr,
    pub bucket: IpBucket,
    pub peer_window_bytes: usize,
    pub bucket_window_bytes: usize,
    pub peer_inflight: usize,
}
#[derive(Debug, Clone)]
pub struct OutboundRequestContext {
    pub peer_id: PeerId,
    pub request: NockchainRequest,
    pub retry_count: u8,
    pub started_at: Instant,
    pub(crate) request_endpoints: RequestEndpoints,
    pub(crate) response_endpoint: Option<RequestEndpoint>,
    // Cache both range and non-range classification once issued; response
    // accounting must not cue the original request again.
    pub(crate) issued_prefetch_range: Option<Option<(u64, u8)>>,
    response_received_at: Option<Instant>,
    session_closed: bool,
}

impl OutboundRequestContext {
    pub fn new(peer_id: PeerId, request: NockchainRequest) -> Self {
        Self::with_attempt(peer_id, request, 0)
    }

    pub fn with_attempt(peer_id: PeerId, request: NockchainRequest, retry_count: u8) -> Self {
        Self {
            peer_id,
            request,
            retry_count,
            started_at: Instant::now(),
            request_endpoints: RequestEndpoints::new(),
            response_endpoint: None,
            issued_prefetch_range: None,
            response_received_at: None,
            session_closed: false,
        }
    }

    pub fn logical_request_count(&self) -> Option<u64> {
        match &self.request {
            NockchainRequest::BatchRequest { items, .. } => Some(items.len() as u64),
            NockchainRequest::AuthenticatedGossip { .. } => None,
        }
    }

    pub(crate) fn prefetch_range(&self) -> Option<(u64, u8)> {
        self.issued_prefetch_range
            .unwrap_or_else(|| prefetch_range_from_request(&self.request))
    }

    pub fn mark_started(&mut self) {
        self.started_at = Instant::now();
    }
}

fn request_item_messages(request: &NockchainRequest) -> Vec<&[u8]> {
    match request {
        NockchainRequest::BatchRequest { items, .. } => {
            items.iter().map(|item| item.message.as_ref()).collect()
        }
        NockchainRequest::AuthenticatedGossip { .. } => Vec::new(),
    }
}

#[derive(Debug, Clone, Default)]
struct PeerStatsAccumulator {
    connected_at: Option<Instant>,
    request_count: u64,
    request_exchange_count: u64,
    bytes_sent: u64,
    bytes_received: u64,
    round_trip_total_ms: f64,
    round_trip_samples: u64,
    failure_count: u64,
    timeout_count: u64,
    blocks_received: u64,
    block_propagation_total_ms: f64,
    block_propagation_samples: u64,
}

impl PeerStatsAccumulator {
    fn connection_duration_seconds(&self) -> u64 {
        self.connected_at
            .map(|connected_at| connected_at.elapsed().as_secs())
            .unwrap_or(0)
    }
    fn average_round_trip_ms(&self) -> f64 {
        if self.round_trip_samples == 0 {
            0.0
        } else {
            self.round_trip_total_ms / self.round_trip_samples as f64
        }
    }

    fn average_batch_size(&self) -> f64 {
        if self.request_exchange_count == 0 {
            0.0
        } else {
            self.request_count as f64 / self.request_exchange_count as f64
        }
    }

    fn average_block_propagation_ms(&self) -> f64 {
        if self.block_propagation_samples == 0 {
            0.0
        } else {
            self.block_propagation_total_ms / self.block_propagation_samples as f64
        }
    }
}

pub(crate) enum BlockProgress<'a> {
    Seen {
        block_id: &'a str,
        height: Option<u64>,
    },
    Sampled(u64),
}

pub struct P2PState {
    metrics: Arc<NockchainP2PMetrics>,
    peer_stats_registry: Arc<PeerStatsRegistry>,
    block_id_to_peers: BTreeMap<String, BTreeSet<PeerId>>,
    block_first_seen_at: BTreeMap<String, Instant>,
    block_receipts: BTreeMap<String, BTreeSet<PeerId>>,
    block_receipt_order: VecDeque<String>,
    // A bounded hint for suppressing the full-block gossip echo to the peer
    // that supplied it. This is deliberately separate from block_receipts:
    // receipt accounting is recorded only after the kernel acknowledges a poke.
    block_echo_sources: BTreeMap<String, BTreeSet<PeerId>>,
    block_echo_source_order: VecDeque<(String, PeerId)>,
    validated_block_sources: BTreeMap<String, BTreeSet<PeerId>>,
    validated_block_source_order: VecDeque<(String, PeerId)>,
    peer_to_block_ids: BTreeMap<PeerId, BTreeSet<String>>,
    // It's stupid that we must track this state locally. libp2p does not expose
    // the lookup shape this driver needs.
    block_height_attempted_peers: BTreeMap<u64, BTreeSet<PeerId>>,
    peer_to_block_height_attempts: BTreeMap<PeerId, BTreeSet<u64>>,
    block_height_attempt_order: VecDeque<u64>,
    tx_id_to_peers: BTreeMap<String, BTreeSet<PeerId>>,
    peer_to_tx_ids: BTreeMap<PeerId, BTreeSet<String>>,
    tx_source_hint_order: VecDeque<String>,
    peer_stats: BTreeMap<PeerId, PeerStatsAccumulator>,
    outbound_requests: BTreeMap<OutboundRequestId, OutboundRequestContext>,
    peer_to_outbound_requests: BTreeMap<PeerId, BTreeSet<OutboundRequestId>>,
    peer_to_outbound_request_items: BTreeMap<PeerId, BTreeMap<Vec<u8>, usize>>,
    inbound_req_res_inflight: BTreeMap<PeerId, usize>,
    // libp2p does not expose the lookup shape this driver needs; keep it locally.
    connections: BTreeMap<ConnectionId, ConnectionInfo>,
    // subset of connections: all inbound connections
    inbound_connections: BTreeMap<ConnectionId, PeerId>,
    // subset of connections: connections we dialed. Inbound peers must
    // not make the bootstrap recovery loop think outbound links are healthy.
    outbound_connections: BTreeMap<ConnectionId, PeerId>,
    pub(crate) peer_connections: BTreeMap<PeerId, BTreeMap<ConnectionId, Multiaddr>>,
    outbound_connection_aliases: BTreeMap<ConnectionId, Multiaddr>,
    recent_connection_addresses: BTreeMap<ConnectionId, (Multiaddr, Instant, u64)>,
    recent_connection_address_order: VecDeque<(u64, ConnectionId)>,
    recent_peer_addresses: BTreeMap<PeerId, (Multiaddr, Instant, u64)>,
    recent_peer_address_order: VecDeque<(u64, PeerId)>,
    next_recent_address_generation: u64,
    configured_initial_peers: Arc<[Multiaddr]>,
    configured_backbone_peers: Arc<[Multiaddr]>,
    ip_info: BTreeMap<IpAddr, IpInfo>,
    ip_bucket_info: BTreeMap<IpBucket, IpBucketInfo>,
    ip_bucket_idle_order: VecDeque<(u64, IpBucket)>,
    ip_bucket_next_gen: u64,
    last_ip_bucket_sweep: Option<Instant>,
    inbound_replay_by_peer: BTreeMap<PeerId, PeerReplayCache>,
    inbound_replay_order: VecDeque<(PeerId, RequestReplayKey)>,
    inbound_replay_total_count: usize,
    inbound_codec_failures: BTreeMap<PeerId, InboundCodecFailureTracker>,
    pub seen_blocks: BTreeSet<String>,
    seen_block_order: VecDeque<String>,
    /// Block ids the kernel reported as `%failed-pow-check`. That verdict is
    /// content-determined and permanent (the verifier setup table is
    /// consensus-pinned), so a redelivery of identical bytes — from a fresh
    /// endpoint after the senders were banned — is dropped at the ingress
    /// gate instead of re-paying the recursive verification.
    pub rejected_pow_blocks: BTreeSet<String>,
    rejected_pow_block_order: VecDeque<String>,
    pub seen_txs: BTreeSet<String>,
    seen_tx_order: VecDeque<(u64, String)>,
    seen_tx_generation: BTreeMap<String, u64>,
    next_seen_tx_generation: u64,
    processing_blocks: BTreeMap<String, (Instant, u64)>,
    block_claim_generation: u64,
    processing_txs: BTreeMap<String, Instant>,
    pub block_cache: BTreeMap<u64, NounSlab>,
    pub tx_cache: BTreeMap<String, NounSlab>,
    pub elders_cache: BTreeMap<String, NounSlab>,
    response_cache_bytes: u64,
    pub elders_negative_cache: BTreeSet<String>,
    elders_negative_cache_order: VecDeque<String>,
    elders_request_last_sent: BTreeMap<String, Instant>,
    elders_request_last_sent_order: VecDeque<String>,
    /// Peers with an elders request outstanding, and when it was issued.
    /// Bounded by the connected peer set.
    elders_inflight: BTreeMap<PeerId, Instant>,
    peer_request_health: BTreeMap<PeerId, PeerRequestHealth>,
    /// Independent round-robin positions for progress, configured, ordinary and fallback peers.
    block_height_peer_cursors: [AtomicUsize; 4],
    deferred_heard_blocks: BTreeMap<u64, BTreeMap<String, DeferredHeardBlock>>,
    deferred_ready: Arc<tokio::sync::Notify>,
    /// Leased worker entries still occupy buffer capacity until completed.
    deferred_flush_inflight: BTreeMap<u64, BTreeMap<String, DeferredFlushLease>>,
    deferred_heard_block_count_by_peer: BTreeMap<PeerId, usize>,
    deferred_heard_block_total_count: usize,
    deferred_heard_block_bytes_by_peer: BTreeMap<PeerId, u64>,
    deferred_heard_block_total_bytes: u64,
    deferred_heard_block_total_bytes_cap: u64,
    deferred_heard_block_per_peer_bytes_cap: u64,
    kernel_block_height_request_order: VecDeque<u64>,
    kernel_requested_block_heights: BTreeMap<u64, u64>,
    kernel_request_generation: u64,
    /// Peers that returned a `Decode` error for a block-with-txs bundle
    /// request. We stick them on this set so subsequent `by-height` requests
    /// to the same peer fall back to the classic `%block %by-height` shape
    /// rather than eating another per-request round-trip.
    non_bundle_capable_peers: BTreeSet<PeerId>,
    /// Peers that returned a `Decode` error for a block-range bundle
    /// request. Mirror of `non_bundle_capable_peers` for the Phase 3 range
    /// path: once a peer signals it does not understand the wire shape, we
    /// fall back to per-height singleton requests and avoid repeated decode
    /// failures.
    non_range_capable_peers: BTreeSet<PeerId>,
    /// Phase 4 prefetch tracking. Each currently-inflight catch-up
    /// prefetch is keyed by the libp2p `OutboundRequestId` it was
    /// registered under, mirroring `outbound_requests`. The set of
    /// heights currently covered by inflight prefetches is precomputed
    /// in `prefetched_heights` so the kernel-singleton suppression
    /// check is O(log n).
    inflight_prefetches: BTreeMap<OutboundRequestId, InflightPrefetch>,
    /// Per-peer count of inflight prefetches. Used to enforce
    /// `prefetch_max_inflight_per_peer` without scanning
    /// `inflight_prefetches`.
    inflight_prefetch_count_per_peer: BTreeMap<PeerId, u8>,
    /// Heights currently covered by any inflight prefetch. Maintained
    /// alongside `inflight_prefetches` so the
    /// `is_prefetch_inflight_covering_height` lookup is a single
    /// `BTreeSet::contains`.
    prefetched_heights: BTreeSet<u64>,
    /// Phase 5: per-height retry budget. Each entry tracks consecutive
    /// fetch failures for a height; once the count hits the configured
    /// budget the height is marked stuck until the backoff window passes.
    /// Cleared when a successful response routes the height to the kernel.
    block_height_failures: BTreeMap<u64, HeightFailureRecord>,
    /// Phase 5: sliding-window prefetch byte counter per peer. Each entry
    /// is `VecDeque<(observed_at, response_bytes)>`; entries older than
    /// 60s are pruned on each insertion. Used to cap bad-peer amplification.
    prefetch_bandwidth_window: BTreeMap<PeerId, VecDeque<(Instant, usize)>>,
    /// Aggregate accounting survives identity churn within an IP bucket.
    /// Entries are `(fixed_bin_end, response_bytes)`. One-second bins retain
    /// bytes for at most one extra second, without refreshing old debt.
    prefetch_bandwidth_bucket_window: BTreeMap<IpBucket, VecDeque<(Instant, usize)>>,
    prefetch_peer_range_stats: BTreeMap<PeerId, PrefetchPeerRangeStats>,
    /// Phase 5: per-height failure budget; if `None` use the
    /// `PREFETCH_HEIGHT_FAILURE_BUDGET` constant. Set by the driver at
    /// startup from the active `LibP2PConfig`.
    prefetch_height_failure_budget: u8,
    prefetch_stuck_backoff: Duration,
    prefetch_bandwidth_cap_per_peer_bytes_per_min: usize,
    prefetch_max_inflight_per_peer: u8,
    response_size_hints: ResponseSizeHints,
    // First height beyond the kernel-accepted frontier; never moves backward.
    pub first_negative: u64,
    seen_frontier_advanced_at: Instant,
    pub seen_tx_clear_interval: u64,
    pub last_tx_cache_clear_height: u64,
}

impl P2PState {
    pub fn new(metrics: Arc<NockchainP2PMetrics>, seen_tx_clear_interval: u64) -> Self {
        Self::with_peer_stats_registry(
            metrics,
            seen_tx_clear_interval,
            global_peer_stats_registry(),
        )
    }

    pub fn with_peer_stats_registry(
        metrics: Arc<NockchainP2PMetrics>,
        seen_tx_clear_interval: u64,
        peer_stats_registry: Arc<PeerStatsRegistry>,
    ) -> Self {
        let state = Self {
            metrics,
            peer_stats_registry,
            block_id_to_peers: BTreeMap::new(),
            block_first_seen_at: BTreeMap::new(),
            block_receipts: BTreeMap::new(),
            block_receipt_order: VecDeque::new(),
            block_echo_sources: BTreeMap::new(),
            block_echo_source_order: VecDeque::new(),
            validated_block_sources: BTreeMap::new(),
            validated_block_source_order: VecDeque::new(),
            peer_to_block_ids: BTreeMap::new(),
            block_height_attempted_peers: BTreeMap::new(),
            peer_to_block_height_attempts: BTreeMap::new(),
            block_height_attempt_order: VecDeque::new(),
            tx_id_to_peers: BTreeMap::new(),
            peer_to_tx_ids: BTreeMap::new(),
            tx_source_hint_order: VecDeque::new(),
            peer_stats: BTreeMap::new(),
            outbound_requests: BTreeMap::new(),
            peer_to_outbound_requests: BTreeMap::new(),
            peer_to_outbound_request_items: BTreeMap::new(),
            inbound_req_res_inflight: BTreeMap::new(),
            connections: BTreeMap::new(),
            inbound_connections: BTreeMap::new(),
            outbound_connections: BTreeMap::new(),
            peer_connections: BTreeMap::new(),
            outbound_connection_aliases: BTreeMap::new(),
            recent_connection_addresses: BTreeMap::new(),
            recent_connection_address_order: VecDeque::new(),
            recent_peer_addresses: BTreeMap::new(),
            recent_peer_address_order: VecDeque::new(),
            next_recent_address_generation: 0,
            configured_initial_peers: Arc::default(),
            configured_backbone_peers: Arc::default(),
            ip_info: BTreeMap::new(),
            ip_bucket_info: BTreeMap::new(),
            ip_bucket_idle_order: VecDeque::new(),
            ip_bucket_next_gen: 0,
            last_ip_bucket_sweep: None,
            inbound_replay_by_peer: BTreeMap::new(),
            inbound_replay_order: VecDeque::new(),
            inbound_replay_total_count: 0,
            inbound_codec_failures: BTreeMap::new(),
            seen_blocks: BTreeSet::new(),
            seen_block_order: VecDeque::new(),
            rejected_pow_blocks: BTreeSet::new(),
            rejected_pow_block_order: VecDeque::new(),
            seen_txs: BTreeSet::new(),
            seen_tx_order: VecDeque::new(),
            seen_tx_generation: BTreeMap::new(),
            next_seen_tx_generation: 0,
            processing_blocks: BTreeMap::new(),
            block_claim_generation: 0,
            processing_txs: BTreeMap::new(),
            block_cache: BTreeMap::new(),
            tx_cache: BTreeMap::new(),
            elders_cache: BTreeMap::new(),
            response_cache_bytes: 0,
            elders_negative_cache: BTreeSet::new(),
            elders_negative_cache_order: VecDeque::new(),
            elders_request_last_sent: BTreeMap::new(),
            elders_request_last_sent_order: VecDeque::new(),
            elders_inflight: BTreeMap::new(),
            peer_request_health: BTreeMap::new(),
            block_height_peer_cursors: std::array::from_fn(|_| AtomicUsize::new(0)),
            deferred_heard_blocks: BTreeMap::new(),
            deferred_ready: Arc::new(tokio::sync::Notify::new()),
            deferred_flush_inflight: BTreeMap::new(),
            deferred_heard_block_count_by_peer: BTreeMap::new(),
            deferred_heard_block_total_count: 0,
            deferred_heard_block_bytes_by_peer: BTreeMap::new(),
            deferred_heard_block_total_bytes: 0,
            deferred_heard_block_total_bytes_cap: DEFERRED_HEARD_BLOCK_TOTAL_BYTES_CAP,
            deferred_heard_block_per_peer_bytes_cap: DEFERRED_HEARD_BLOCK_PER_PEER_BYTES_CAP,
            kernel_block_height_request_order: VecDeque::new(),
            kernel_requested_block_heights: BTreeMap::new(),
            kernel_request_generation: 0,
            non_bundle_capable_peers: BTreeSet::new(),
            non_range_capable_peers: BTreeSet::new(),
            inflight_prefetches: BTreeMap::new(),
            inflight_prefetch_count_per_peer: BTreeMap::new(),
            prefetched_heights: BTreeSet::new(),
            block_height_failures: BTreeMap::new(),
            prefetch_bandwidth_window: BTreeMap::new(),
            prefetch_bandwidth_bucket_window: BTreeMap::new(),
            prefetch_peer_range_stats: BTreeMap::new(),
            prefetch_height_failure_budget: 4,
            prefetch_stuck_backoff: Duration::from_secs(60),
            prefetch_bandwidth_cap_per_peer_bytes_per_min: 50 * 1024 * 1024,
            prefetch_max_inflight_per_peer: 4,
            response_size_hints: ResponseSizeHints::default(),
            first_negative: 0,
            seen_frontier_advanced_at: Instant::now(),
            seen_tx_clear_interval,
            last_tx_cache_clear_height: 0,
        };
        state.publish_deferred_metrics();
        state
    }

    fn ensure_peer_stats(&mut self, peer_id: PeerId) -> &mut PeerStatsAccumulator {
        self.peer_stats.entry(peer_id).or_default()
    }

    fn encoded_request_bytes(request: &NockchainRequest) -> u64 {
        let mut encoded = Vec::new();
        cbor4ii::serde::to_writer(&mut encoded, request)
            .map(|_| encoded.len() as u64)
            .unwrap_or(0)
    }

    fn peer_stats_snapshot(&self) -> PeerStatsSnapshot {
        let peers = self
            .peer_connections
            .keys()
            .copied()
            .map(|peer_id| {
                let stats = self.peer_stats.get(&peer_id).cloned().unwrap_or_default();
                PeerStatsEntry {
                    peer_id: peer_id.to_base58(),
                    protocol_generation: PeerReqResGeneration::Gen2,
                    request_count: stats.request_count,
                    bytes_sent: stats.bytes_sent,
                    bytes_received: stats.bytes_received,
                    average_round_trip_ms: stats.average_round_trip_ms(),
                    average_batch_size: stats.average_batch_size(),
                    failure_count: stats.failure_count,
                    timeout_count: stats.timeout_count,
                    blocks_received: stats.blocks_received,
                    average_block_propagation_ms: stats.average_block_propagation_ms(),
                    connection_duration_seconds: stats.connection_duration_seconds(),
                }
            })
            .collect();

        PeerStatsSnapshot {
            collected_at_unix_ms: unix_timestamp_millis(),
            peers,
        }
    }

    fn refresh_peer_stats_snapshot(&self) {
        self.peer_stats_registry
            .replace_snapshot(self.peer_stats_snapshot());
    }

    fn update_req_res_inflight_metrics(&self) {
        let total_outbound = self.outbound_requests.len();
        let total_inbound: usize = self.inbound_req_res_inflight.values().copied().sum();
        let mut peers = self
            .peer_to_outbound_requests
            .keys()
            .copied()
            .collect::<BTreeSet<_>>();
        peers.extend(self.inbound_req_res_inflight.keys().copied());
        let max_per_peer = peers
            .into_iter()
            .map(|peer_id| self.req_res_inflight_for_peer(peer_id))
            .max()
            .unwrap_or(0);

        let _ = self
            .metrics
            .req_res_inflight_total
            .swap((total_outbound + total_inbound) as f64);
        let _ = self
            .metrics
            .req_res_inflight_max_per_peer
            .swap(max_per_peer as f64);
    }

    pub(crate) fn track_connection(
        &mut self,
        connection_id: ConnectionId,
        peer_id: PeerId,
        addr: &Multiaddr,
        endpoint: ConnectedPoint,
    ) {
        self.connections.insert(
            connection_id,
            ConnectionInfo {
                peer_id,
                ping_failure_count: 0,
            },
        );
        match endpoint {
            ConnectedPoint::Listener { .. } => {
                self.inbound_connections.insert(connection_id, peer_id);
            }
            ConnectedPoint::Dialer { .. } => {
                self.outbound_connections.insert(connection_id, peer_id);
            }
        }
        if let Some(c) = self.peer_connections.get_mut(&peer_id) {
            c.insert(connection_id, addr.clone());
        } else {
            let mut new_map = BTreeMap::new();
            new_map.insert(connection_id, addr.clone());
            self.peer_connections.insert(peer_id, new_map);
        }
        if let Some(ip) = addr.canonical_ip_addr() {
            self.add_connection_ip(connection_id, ip);
        }
        let now = Instant::now();
        self.record_recent_addresses_at(connection_id, peer_id, addr, now);
        let peer_count = self.peer_connections.len() as f64;
        let _ = self.metrics.peer_count.swap(peer_count);
        let stats = self.ensure_peer_stats(peer_id);
        if stats.connected_at.is_none() {
            stats.connected_at = Some(now);
        }
        self.refresh_peer_stats_snapshot();
    }

    fn record_recent_addresses_at(
        &mut self,
        connection_id: ConnectionId,
        peer_id: PeerId,
        addr: &Multiaddr,
        now: Instant,
    ) {
        record_bounded_recent_address(
            &mut self.recent_connection_addresses, &mut self.recent_connection_address_order,
            &mut self.next_recent_address_generation, connection_id, addr, now, RECENT_ADDRESS_TTL,
            RECENT_ADDRESS_CAP,
        );
        record_bounded_recent_address(
            &mut self.recent_peer_addresses, &mut self.recent_peer_address_order,
            &mut self.next_recent_address_generation, peer_id, addr, now, RECENT_ADDRESS_TTL,
            RECENT_ADDRESS_CAP,
        );
    }

    fn touch_ip_bucket_activity(&mut self, bucket: IpBucket, now: Instant) {
        let pushed_idle = if let Some(info) = self.ip_bucket_info.get_mut(&bucket) {
            info.last_activity = Some(now);
            if info.connections.is_empty() {
                let generation = self.ip_bucket_next_gen;
                self.ip_bucket_next_gen = self.ip_bucket_next_gen.wrapping_add(1);
                info.idle_gen = generation;
                self.ip_bucket_idle_order.push_back((generation, bucket));
                true
            } else {
                false
            }
        } else {
            false
        };
        if pushed_idle && self.ip_bucket_idle_order.len() > MAX_IDLE_IP_BUCKETS.saturating_mul(2) {
            self.ip_bucket_idle_order
                .retain(|(entry_gen, entry_bucket)| {
                    self.ip_bucket_info.get(entry_bucket).is_some_and(|info| {
                        info.connections.is_empty() && info.idle_gen == *entry_gen
                    })
                });
        }
    }

    fn ensure_ip_bucket_capacity_at(&mut self, bucket: IpBucket, now: Instant) {
        if self.ip_bucket_info.contains_key(&bucket)
            || self.ip_bucket_info.len() < MAX_IDLE_IP_BUCKETS
        {
            return;
        }
        let should_sweep = self
            .last_ip_bucket_sweep
            .is_none_or(|last| now.saturating_duration_since(last) >= IP_BUCKET_SWEEP_INTERVAL);
        if should_sweep {
            self.last_ip_bucket_sweep = Some(now);
            self.ip_bucket_info.retain(|_, info| {
                clear_if_idle_and_full_gossip(info, now);
                !ip_bucket_is_evictable(info)
            });
        }
        while self.ip_bucket_info.len() >= MAX_IDLE_IP_BUCKETS {
            let Some((entry_gen, candidate)) = self.ip_bucket_idle_order.pop_front() else {
                break;
            };
            let is_current_idle = self
                .ip_bucket_info
                .get(&candidate)
                .is_some_and(|info| info.connections.is_empty() && info.idle_gen == entry_gen);
            if is_current_idle {
                self.ip_bucket_info.remove(&candidate);
            }
        }
        if self.ip_bucket_info.len() >= MAX_IDLE_IP_BUCKETS && should_sweep {
            let oldest_idle = self
                .ip_bucket_info
                .iter()
                .filter(|(_, info)| info.connections.is_empty())
                .min_by_key(|(_, info)| info.last_activity)
                .map(|(candidate, _)| *candidate);
            if let Some(evict) = oldest_idle {
                self.ip_bucket_info.remove(&evict);
            }
        }
    }

    fn add_connection_ip(&mut self, connection_id: ConnectionId, ip: IpAddr) {
        let now = Instant::now();
        self.ip_info
            .entry(ip)
            .or_insert_with(|| IpInfo {
                connections: BTreeSet::new(),
                request_count: 0,
            })
            .connections
            .insert(connection_id);
        let bucket = IpBucket::from_ip(ip);
        self.ensure_ip_bucket_capacity_at(bucket, now);
        self.ip_bucket_info
            .entry(bucket)
            .or_default()
            .connections
            .insert(connection_id);
        self.touch_ip_bucket_activity(bucket, now);
    }

    fn remove_connection_ip(&mut self, connection_id: ConnectionId, ip: IpAddr) {
        let now = Instant::now();
        if let Some(info) = self.ip_info.get_mut(&ip) {
            info.connections.remove(&connection_id);
            if info.connections.is_empty() {
                self.ip_info.remove(&ip);
            }
        }
        let bucket = IpBucket::from_ip(ip);
        let mut retained = false;
        if let Some(info) = self.ip_bucket_info.get_mut(&bucket) {
            info.connections.remove(&connection_id);
            clear_if_idle_and_full_gossip(info, now);
            if ip_bucket_is_evictable(info) {
                self.ip_bucket_info.remove(&bucket);
            } else {
                retained = true;
            }
        }
        if retained {
            self.touch_ip_bucket_activity(bucket, now);
        }
    }

    pub(crate) fn update_connection_address(
        &mut self,
        connection_id: ConnectionId,
        address: &Multiaddr,
    ) {
        let Some(peer_id) = self
            .connections
            .get(&connection_id)
            .map(|info| info.peer_id)
        else {
            return;
        };
        let Some(current) = self
            .peer_connections
            .get_mut(&peer_id)
            .and_then(|connections| connections.get_mut(&connection_id))
        else {
            return;
        };
        if current == address {
            return;
        }
        let previous = std::mem::replace(current, address.clone());
        let now = Instant::now();
        self.record_recent_addresses_at(connection_id, peer_id, address, now);
        let old_ip = previous.canonical_ip_addr();
        let new_ip = address.canonical_ip_addr();
        if old_ip != new_ip {
            if let Some(ip) = old_ip {
                self.remove_connection_ip(connection_id, ip);
            }
            if let Some(ip) = new_ip {
                self.add_connection_ip(connection_id, ip);
            }
        }
        if old_ip.is_none()
            && self.outbound_connections.contains_key(&connection_id)
            && !self
                .outbound_connection_aliases
                .contains_key(&connection_id)
        {
            self.outbound_connection_aliases
                .insert(connection_id, previous);
        }
    }

    pub(crate) fn lost_connection(&mut self, connection_id: ConnectionId) -> usize {
        if let Some(ConnectionInfo { peer_id, .. }) = self.connections.remove(&connection_id) {
            self.inbound_connections.remove(&connection_id);
            self.outbound_connections.remove(&connection_id);
            self.outbound_connection_aliases.remove(&connection_id);
            if let Some(c) = self.peer_connections.get_mut(&peer_id) {
                let addr = c.remove(&connection_id);
                if c.is_empty() {
                    self.peer_connections.remove(&peer_id);
                    self.clear_peer_session_state(&peer_id, false);
                }
                if let Some(addr) = addr {
                    // Refresh bounded attribution entries on disconnect so rapid
                    // hit-and-run peers remain attributable to their IP/bucket.
                    self.record_recent_addresses_at(connection_id, peer_id, &addr, Instant::now());
                    if let Some(ip) = addr.canonical_ip_addr() {
                        self.remove_connection_ip(connection_id, ip);
                    }
                }
            }
        }
        let peer_count = self.peer_connections.len();
        let _ = self.metrics.peer_count.swap(peer_count as f64);
        peer_count
    }

    /// Count distinct peers reached by our own dials. Raw connected-peer
    /// cardinality includes inbound sockets that need not speak the protocol.
    pub(crate) fn outbound_peer_count(&self) -> usize {
        self.outbound_connections
            .values()
            .collect::<BTreeSet<_>>()
            .len()
    }

    /// Numeric configured peers often omit a PeerId. Match their actual
    /// outbound endpoint.
    pub(crate) fn has_outbound_connection_at_address(&self, address: &Multiaddr) -> bool {
        self.outbound_connections
            .iter()
            .any(|(id, peer)| self.outbound_connection_matches_address(*id, peer, address))
    }

    fn outbound_connection_matches_address(
        &self,
        id: ConnectionId,
        peer: &PeerId,
        address: &Multiaddr,
    ) -> bool {
        self.peer_connections
            .get(peer)
            .and_then(|connections| connections.get(&id))
            .is_some_and(|connected| same_endpoint_without_p2p(connected, address))
            || self
                .outbound_connection_aliases
                .get(&id)
                .is_some_and(|alias| same_endpoint_without_p2p(alias, address))
    }

    /// Returns true when a connection belongs to any configured initial, backbone,
    /// or force peer (matching either an explicit `/p2p/<peer_id>`, an outbound
    /// dial target / DNS alias, or an inbound connection from a configured IP).
    pub(crate) fn is_configured_peer_connection(
        &self,
        connection_id: ConnectionId,
        peer_id: PeerId,
        initial: &[Multiaddr],
        backbone: &[Multiaddr],
        force: &[Multiaddr],
    ) -> bool {
        let is_outbound = self.outbound_connections.contains_key(&connection_id);
        let current_addr = self
            .peer_connections
            .get(&peer_id)
            .and_then(|connections| connections.get(&connection_id));
        let alias_addr = self.outbound_connection_aliases.get(&connection_id);
        let current_ip = current_addr.and_then(|addr| addr.canonical_ip_addr());
        initial
            .iter()
            .chain(backbone)
            .chain(force)
            .any(|configured| {
                let mut has_p2p = false;
                let mut p2p_matches = true;
                for protocol in configured.iter() {
                    if let libp2p::multiaddr::Protocol::P2p(expected) = protocol {
                        has_p2p = true;
                        if expected != peer_id {
                            p2p_matches = false;
                        }
                    }
                }
                if !p2p_matches {
                    return false;
                }
                if has_p2p {
                    return true;
                }
                if is_outbound
                    && (current_addr
                        .is_some_and(|addr| same_endpoint_without_p2p(configured, addr))
                        || alias_addr
                            .is_some_and(|alias| same_endpoint_without_p2p(configured, alias)))
                {
                    return true;
                }
                // Protect inbound connections from configured IP-based peers without
                // `/p2p/<peer_id>` (whose inbound source port is ephemeral).
                current_ip.is_some() && configured.canonical_ip_addr() == current_ip
            })
    }

    /// Transport outages at an intended endpoint use configured redial backoff,
    /// not discovery quarantine. A matching PeerId alone is insufficient.
    pub(crate) fn is_configured_transport_endpoint(
        &self,
        address: &Multiaddr,
        peer: Option<PeerId>,
        initial: &[Multiaddr],
        backbone: &[Multiaddr],
    ) -> bool {
        if address.iter().any(|protocol| {
            matches!(protocol, libp2p::multiaddr::Protocol::P2p(expected) if peer != Some(expected))
        }) {
            return false;
        }
        initial.iter().chain(backbone).any(|configured| {
            let identity_matches = configured.iter().all(|protocol| match protocol {
                libp2p::multiaddr::Protocol::P2p(expected) => peer == Some(expected),
                _ => true,
            });
            identity_matches
                && (same_endpoint_without_p2p(configured, address)
                    || self.outbound_connection_aliases.iter().any(|(id, alias)| {
                        same_endpoint_without_p2p(configured, alias)
                            && self
                                .outbound_connections
                                .get(id)
                                .is_some_and(|connected_peer| {
                                    peer.is_none_or(|expected| expected == *connected_peer)
                                        && self
                                            .peer_connections
                                            .get(connected_peer)
                                            .and_then(|connections| connections.get(id))
                                            .is_some_and(|connected| {
                                                same_endpoint_without_p2p(connected, address)
                                            })
                                })
                    }))
        })
    }

    /// Preserve configured connections and peers supplying newly accepted
    /// chain progress, not peers merely acknowledging our gossip.
    pub(crate) fn recovery_connection_to_reclaim(
        &self,
        initial: &[Multiaddr],
        backbone: &[Multiaddr],
    ) -> Option<ConnectionId> {
        let now = Instant::now();
        self.outbound_connections.iter().find_map(|(id, peer)| {
            self.peer_connections.get(peer)?.get(id)?;
            let protected = initial.iter().chain(backbone).any(|configured| {
                configured.iter().any(|protocol| {
                    matches!(protocol, libp2p::multiaddr::Protocol::P2p(expected) if expected == *peer)
                }) || self.outbound_connection_matches_address(*id, peer, configured)
            });
            let useful = self
                .peer_request_health
                .get(peer)
                .and_then(|health| health.recent_progress_height(now))
                .is_some();
            (!protected && !useful).then_some(*id)
        })
    }

    pub(crate) fn peer_has_connection_at_address(
        &self,
        peer_id: &PeerId,
        address: &Multiaddr,
    ) -> bool {
        let address_without_peer_id = multiaddr_without_p2p(address);
        self.peer_connections
            .get(peer_id)
            .is_some_and(|connections| {
                connections
                    .values()
                    .any(|addr| multiaddr_without_p2p(addr) == address_without_peer_id)
            })
    }

    pub(crate) fn prune_inbound_connections(
        &mut self,
        metrics: Arc<NockchainP2PMetrics>,
        swarm: &mut Swarm<crate::behaviour::NockchainBehaviour>,
        prune_n: usize,
    ) {
        let mut inbound_connections_vec = self
            .inbound_connections
            .keys()
            .cloned()
            .collect::<Vec<ConnectionId>>();
        inbound_connections_vec.shuffle(&mut rand::rng());
        let prune_actual = std::cmp::min(prune_n, inbound_connections_vec.len());
        for connection_id in &inbound_connections_vec[0..prune_actual] {
            metrics.incoming_connections_pruned.increment();
            swarm.close_connection(*connection_id);
        }
    }

    pub(crate) fn requested(&mut self, ip: IpAddr, threshhold: u64) -> Option<u64> {
        if let Some(info) = self.ip_info.get_mut(&ip) {
            info.request_count += 1;
            if info.request_count >= threshhold {
                Some(info.request_count)
            } else {
                None
            }
        } else {
            trace!("Not tracking {ip} but it is connected. Please inform the developers.");
            None
        }
    }

    fn remove_inbound_replay_key(&mut self, peer_id: PeerId, key: RequestReplayKey) -> bool {
        let Some(cache) = self.inbound_replay_by_peer.get_mut(&peer_id) else {
            return false;
        };
        let removed = cache.entries.remove(&key).is_some();
        let cache_empty = cache.entries.is_empty();
        if cache_empty {
            self.inbound_replay_by_peer.remove(&peer_id);
        }
        if removed {
            self.inbound_replay_total_count = self.inbound_replay_total_count.saturating_sub(1);
        }
        removed
    }

    fn expire_inbound_replay_entries(&mut self, now: Instant, ttl: Duration) {
        while let Some((peer_id, key)) = self.inbound_replay_order.front().copied() {
            let Some(observed_at) = self
                .inbound_replay_by_peer
                .get(&peer_id)
                .and_then(|cache| cache.entries.get(&key))
                .copied()
            else {
                self.inbound_replay_order.pop_front();
                continue;
            };
            if now.duration_since(observed_at) < ttl {
                break;
            }
            self.inbound_replay_order.pop_front();
            self.remove_inbound_replay_key(peer_id, key);
        }
    }

    fn prune_inbound_replay_cache_for_peer(&mut self, peer_id: PeerId, max_per_peer: usize) {
        loop {
            let over_limit = self
                .inbound_replay_by_peer
                .get(&peer_id)
                .is_some_and(|cache| cache.entries.len() > max_per_peer);
            if !over_limit {
                break;
            }

            let Some(key) = self
                .inbound_replay_by_peer
                .get_mut(&peer_id)
                .and_then(|cache| cache.order.pop_front())
            else {
                break;
            };
            self.remove_inbound_replay_key(peer_id, key);
        }
    }

    fn prune_inbound_replay_total_cap(&mut self) {
        while self.inbound_replay_total_count > INBOUND_REPLAY_TOTAL_CAP {
            let Some((peer_id, key)) = self.inbound_replay_order.pop_front() else {
                self.inbound_replay_total_count = 0;
                break;
            };
            self.remove_inbound_replay_key(peer_id, key);
        }
    }

    pub(crate) fn has_inbound_replay(
        &mut self,
        peer_id: PeerId,
        key: RequestReplayKey,
        ttl: Duration,
    ) -> bool {
        if ttl.is_zero() {
            return false;
        }
        let now = Instant::now();
        self.expire_inbound_replay_entries(now, ttl);
        self.inbound_replay_by_peer
            .get(&peer_id)
            .is_some_and(|cache| cache.entries.contains_key(&key))
    }

    pub(crate) fn admit_inbound_replay_key(
        &mut self,
        peer_id: PeerId,
        key: RequestReplayKey,
        ttl: Duration,
        max_per_peer: usize,
    ) -> InboundReplayAdmission {
        if ttl.is_zero() || max_per_peer == 0 {
            return InboundReplayAdmission::Disabled;
        }

        let now = Instant::now();
        self.expire_inbound_replay_entries(now, ttl);
        if self
            .inbound_replay_by_peer
            .get(&peer_id)
            .is_some_and(|cache| cache.entries.contains_key(&key))
        {
            return InboundReplayAdmission::Replayed;
        }

        let cache = self.inbound_replay_by_peer.entry(peer_id).or_default();
        cache.entries.insert(key, now);
        cache.order.push_back(key);
        self.inbound_replay_order.push_back((peer_id, key));
        self.inbound_replay_total_count = self.inbound_replay_total_count.saturating_add(1);
        self.prune_inbound_replay_cache_for_peer(peer_id, max_per_peer);
        self.prune_inbound_replay_total_cap();
        InboundReplayAdmission::Accepted
    }

    pub(crate) fn record_inbound_codec_failure(
        &mut self,
        peer_id: PeerId,
        connection_id: ConnectionId,
        kind: std::io::ErrorKind,
    ) -> InboundCodecFailureAction {
        self.record_inbound_codec_failure_at(peer_id, connection_id, kind, Instant::now())
    }

    pub(crate) fn record_inbound_codec_failure_at(
        &mut self,
        peer_id: PeerId,
        connection_id: ConnectionId,
        kind: std::io::ErrorKind,
        now: Instant,
    ) -> InboundCodecFailureAction {
        let is_corrupt_framing = matches!(
            kind,
            std::io::ErrorKind::InvalidData | std::io::ErrorKind::Unsupported
        );
        if !self.inbound_codec_failures.contains_key(&peer_id)
            && self.inbound_codec_failures.len() >= INBOUND_CODEC_TRACKER_CAP
        {
            self.inbound_codec_failures.retain(|_, tracker| {
                tracker.last_seen.is_some_and(|seen| {
                    now.saturating_duration_since(seen) <= INBOUND_CODEC_CLOSE_STRIKE_WINDOW
                })
            });
            if self.inbound_codec_failures.len() >= INBOUND_CODEC_TRACKER_CAP {
                if let Some(oldest_peer) = self
                    .inbound_codec_failures
                    .iter()
                    .min_by_key(|(_, tracker)| tracker.last_seen)
                    .map(|(peer, _)| *peer)
                {
                    self.inbound_codec_failures.remove(&oldest_peer);
                }
            }
        }

        let tracker = self.inbound_codec_failures.entry(peer_id).or_default();
        tracker.last_seen = Some(now);

        while tracker
            .closed_connections
            .front()
            .is_some_and(|(_, closed_at, _)| {
                now.saturating_duration_since(*closed_at) > INBOUND_CODEC_CLOSE_STRIKE_WINDOW
            })
        {
            tracker.closed_connections.pop_front();
        }
        while tracker
            .recent_failures
            .front()
            .is_some_and(|(failed_at, _)| {
                now.saturating_duration_since(*failed_at) > INBOUND_CODEC_FAILURE_WINDOW
            })
        {
            tracker.recent_failures.pop_front();
        }

        if tracker
            .closed_connections
            .iter()
            .any(|(closed_conn, _, _)| *closed_conn == connection_id)
        {
            return InboundCodecFailureAction::WeakAbuseOnly;
        }

        tracker.recent_failures.push_back((now, is_corrupt_framing));
        if tracker.recent_failures.len() < INBOUND_CODEC_FAILURE_CLOSE_THRESHOLD {
            return InboundCodecFailureAction::WeakAbuseOnly;
        }

        let batch_had_corrupt_framing = tracker.recent_failures.iter().any(|(_, corrupt)| *corrupt);
        tracker.recent_failures.clear();
        tracker
            .closed_connections
            .push_back((connection_id, now, batch_had_corrupt_framing));
        let corrupt_framing_strikes = tracker
            .closed_connections
            .iter()
            .filter(|(_, _, corrupt)| *corrupt)
            .count();
        if batch_had_corrupt_framing
            && corrupt_framing_strikes >= INBOUND_CODEC_BLOCK_STRIKE_THRESHOLD
        {
            InboundCodecFailureAction::CloseStrongAbuseAndBlockPeer
        } else {
            InboundCodecFailureAction::CloseAndStrongAbuse
        }
    }

    pub(crate) fn admit_request_from_connection(
        &mut self,
        connection_id: ConnectionId,
        limit: u64,
    ) -> IpBucketAdmission {
        self.admit_request_from_connection_at(connection_id, limit, Instant::now())
    }

    pub(crate) fn admit_request_from_connection_at(
        &mut self,
        connection_id: ConnectionId,
        limit: u64,
        now: Instant,
    ) -> IpBucketAdmission {
        let Some(addr) = self.connection_or_recent_address_at(connection_id, now) else {
            return IpBucketAdmission::UnknownConnection;
        };
        let Some(ip) = addr.canonical_ip_addr() else {
            return IpBucketAdmission::MissingIp;
        };
        let bucket = IpBucket::from_ip(ip);
        self.ensure_ip_bucket_capacity_at(bucket, now);
        let count = {
            let info = self.ip_bucket_info.entry(bucket).or_default();
            info.request_count = info.request_count.saturating_add(1);
            info.request_count
        };
        self.touch_ip_bucket_activity(bucket, now);
        if limit != 0 && count > limit {
            IpBucketAdmission::Rejected {
                bucket,
                count,
                limit,
            }
        } else {
            IpBucketAdmission::Admitted {
                bucket,
                count,
                limit,
            }
        }
    }

    pub(crate) fn admit_gossip_from_connection(
        &mut self,
        connection_id: ConnectionId,
        capacity: u32,
        refill_per_second: u32,
    ) -> GossipBucketAdmission {
        self.admit_gossip_from_connection_at(
            connection_id,
            capacity,
            refill_per_second,
            Instant::now(),
        )
    }

    pub(crate) fn admit_gossip_from_connection_at(
        &mut self,
        connection_id: ConnectionId,
        capacity: u32,
        refill_per_second: u32,
        now: Instant,
    ) -> GossipBucketAdmission {
        let Some(addr) = self.connection_or_recent_address_at(connection_id, now) else {
            return GossipBucketAdmission::UnknownConnection;
        };
        let Some(ip) = addr.canonical_ip_addr() else {
            return GossipBucketAdmission::MissingIp;
        };
        let bucket = IpBucket::from_ip(ip);
        if capacity == 0 {
            return GossipBucketAdmission::Admitted {
                bucket,
                remaining_tokens: 0,
            };
        }

        self.ensure_ip_bucket_capacity_at(bucket, now);
        let admission = {
            let info = self.ip_bucket_info.entry(bucket).or_default();
            info.gossip_capacity = capacity;
            info.gossip_refill_per_second = refill_per_second;
            let gossip = info.gossip.get_or_insert(GossipBucketState {
                tokens: capacity,
                last_refill: now,
                refill_remainder: 0,
            });
            refill_gossip_bucket(gossip, capacity, refill_per_second, now);

            if gossip.tokens == 0 {
                GossipBucketAdmission::Rejected { bucket }
            } else {
                gossip.tokens -= 1;
                GossipBucketAdmission::Admitted {
                    bucket,
                    remaining_tokens: gossip.tokens,
                }
            }
        };
        self.touch_ip_bucket_activity(bucket, now);
        admission
    }

    pub(crate) fn ip_bucket_connection_count(
        &self,
        connection_id: ConnectionId,
    ) -> Option<(IpBucket, usize)> {
        let addr = self.connection_address(connection_id)?;
        let bucket = IpBucket::from_ip(addr.canonical_ip_addr()?);
        let count = self
            .ip_bucket_info
            .get(&bucket)
            .map(|info| info.connections.len())
            .unwrap_or(0);
        Some((bucket, count))
    }

    pub(crate) fn reset_requests(&mut self) {
        self.reset_requests_at(Instant::now());
    }

    pub(crate) fn reset_requests_at(&mut self, now: Instant) {
        self.ip_info.retain(|_, info| {
            info.request_count = 0;
            !info.connections.is_empty()
        });
        self.last_ip_bucket_sweep = Some(now);
        self.ip_bucket_info.retain(|_, info| {
            info.request_count = 0;
            clear_if_idle_and_full_gossip(info, now);
            !ip_bucket_is_evictable(info)
        });
        if self.ip_bucket_idle_order.len() > MAX_IDLE_IP_BUCKETS {
            self.ip_bucket_idle_order
                .retain(|(entry_gen, entry_bucket)| {
                    self.ip_bucket_info.get(entry_bucket).is_some_and(|info| {
                        info.connections.is_empty() && info.idle_gen == *entry_gen
                    })
                });
        }
    }

    pub(crate) fn record_request_success(&mut self, peer_id: PeerId) {
        let now = Instant::now();
        let health = self.peer_request_health.entry(peer_id).or_default();
        health.successes = health.successes.saturating_add(1);
        health.last_success = Some(now);
    }

    pub(crate) fn record_request_failure(&mut self, peer_id: PeerId) {
        let now = Instant::now();
        let health = self.peer_request_health.entry(peer_id).or_default();
        health.failures = health.failures.saturating_add(1);
        health.last_failure = Some(now);
    }

    pub(crate) fn record_exhausted_height_response(
        &mut self,
        request_id: OutboundRequestId,
        peer_id: PeerId,
        received_at: Instant,
    ) {
        // Recheck the retained entry under the same lock as the health update:
        // the consumer may have cloned its context before the last socket closed.
        if let Some(context) = self.current_outbound_request(request_id, peer_id) {
            self.record_exhausted_height_error(
                peer_id,
                context.response_received_at.unwrap_or(received_at),
            );
        }
    }

    pub(crate) fn record_exhausted_height_error(&mut self, peer_id: PeerId, at: Instant) {
        // A delayed response must not recreate health for a closed session.
        if self.peer_connections.contains_key(&peer_id) {
            let health = self.peer_request_health.entry(peer_id).or_default();
            health.last_exhausted_height_error = health.last_exhausted_height_error.max(Some(at));
        }
    }

    pub(crate) fn set_configured_recovery_peers(
        &mut self,
        initial: Arc<[Multiaddr]>,
        backbone: Arc<[Multiaddr]>,
    ) {
        self.configured_initial_peers = initial;
        self.configured_backbone_peers = backbone;
    }

    /// Height demand and alternate retries rank only after the caller removes
    /// attempted peers and the shared health policy removes ineligible peers.
    /// Progress favors extending the chain, not fetching a competing block at
    /// an accepted height. Direct selection can precede the frontier's %seen.
    pub(crate) fn select_block_height_request_peer(
        &self,
        height: u64,
        target_peers: Vec<PeerId>,
        exclusions: &PeerExclusions,
    ) -> Option<PeerId> {
        let now = Instant::now();
        let mut eligible = self
            .eligible_request_peers(target_peers, exclusions)
            .into_iter()
            .map(|peer| {
                let health = self.peer_request_health.get(&peer);
                let priority = if health.is_some_and(|health| health.has_recent_height_error(now)) {
                    3
                } else if height >= self.first_negative
                    && health
                        .and_then(|health| health.recent_progress_height(now))
                        .is_some_and(|supplied| height > supplied)
                {
                    0
                } else if self.has_configured_recovery_connection(&peer) {
                    1
                } else {
                    2
                };
                (priority, peer)
            })
            .collect::<Vec<_>>();
        eligible.sort_unstable();
        eligible.dedup();
        let tier = eligible.first()?.0;
        let tier_len = eligible.iter().take_while(|entry| entry.0 == tier).count();
        let position = self.block_height_peer_cursors[tier].fetch_add(1, Ordering::Relaxed);
        Some(eligible[position % tier_len].1)
    }

    fn has_configured_recovery_connection(&self, peer: &PeerId) -> bool {
        let Some(connections) = self.peer_connections.get(peer) else {
            return false;
        };
        connections.keys().any(|id| {
            self.outbound_connections.get(id) == Some(peer)
                && self
                    .configured_initial_peers
                    .iter()
                    .chain(self.configured_backbone_peers.iter())
                    .any(|configured| {
                        configured.iter().all(|protocol| match protocol {
                            libp2p::multiaddr::Protocol::P2p(expected) => expected == *peer,
                            _ => true,
                        }) && self.outbound_connection_matches_address(*id, peer, configured)
                    })
        })
    }

    pub(crate) fn select_request_peers_with_preferences(
        &self,
        target_peers: Vec<PeerId>,
        limit: usize,
        exclusions: &PeerExclusions,
        preserve_peer_order: bool,
        preferred_peers: &[PeerId],
    ) -> Vec<PeerId> {
        let selected_from = self.eligible_request_peers(target_peers, exclusions);
        self.order_request_peers(selected_from, limit, preserve_peer_order, preferred_peers)
    }

    fn eligible_request_peers(
        &self,
        target_peers: Vec<PeerId>,
        exclusions: &PeerExclusions,
    ) -> Vec<PeerId> {
        let mut healthy = Vec::new();
        let mut fallback = Vec::new();

        for peer_id in target_peers {
            if self.peer_has_only_excluded_ips(&peer_id, exclusions) {
                self.metrics.fast_sync_peers_skipped_for_health.increment();
                continue;
            }

            fallback.push(peer_id);
            if exclusions.is_peer_request_cooled_down(&peer_id) {
                self.metrics.fast_sync_peers_skipped_for_health.increment();
                continue;
            }
            healthy.push(peer_id);
        }

        if healthy.is_empty() {
            fallback
        } else {
            healthy
        }
    }

    fn order_request_peers(
        &self,
        mut selected_from: Vec<PeerId>,
        limit: usize,
        preserve_peer_order: bool,
        preferred_peers: &[PeerId],
    ) -> Vec<PeerId> {
        let available_peers = selected_from.iter().copied().collect::<BTreeSet<_>>();
        let mut selected = Vec::new();
        let mut selected_set = BTreeSet::new();

        for preferred_peer in preferred_peers {
            if selected.len() >= limit {
                return selected;
            }
            if available_peers.contains(preferred_peer) && selected_set.insert(*preferred_peer) {
                selected.push(*preferred_peer);
            }
        }

        selected_from.retain(|peer| !selected_set.contains(peer));
        if preserve_peer_order {
            selected_from.sort_unstable_by_key(|peer| peer.to_base58());
        } else {
            selected_from.shuffle(&mut rand::rng());
            selected_from.sort_by_key(|peer_id| Reverse(self.request_score(peer_id)));
        }
        selected.extend(
            self.bucket_fair_peer_order(selected_from)
                .into_iter()
                .take(limit.saturating_sub(selected.len())),
        );
        selected
    }

    fn bucket_fair_peer_order(&self, peers: Vec<PeerId>) -> Vec<PeerId> {
        let mut buckets: BTreeMap<Option<IpBucket>, VecDeque<PeerId>> = BTreeMap::new();
        for peer in peers {
            buckets
                .entry(self.peer_ip_bucket(&peer))
                .or_default()
                .push_back(peer);
        }

        let mut ordered = Vec::new();
        loop {
            let mut made_progress = false;
            for queue in buckets.values_mut() {
                if let Some(peer) = queue.pop_front() {
                    ordered.push(peer);
                    made_progress = true;
                }
            }
            if !made_progress {
                break;
            }
        }
        ordered
    }

    fn peer_ip_bucket(&self, peer_id: &PeerId) -> Option<IpBucket> {
        self.peer_first_address(peer_id)
            .and_then(|address| address.canonical_ip_addr())
            .map(IpBucket::from_ip)
    }

    pub(crate) fn request_score(&self, peer_id: &PeerId) -> i64 {
        self.peer_request_health
            .get(peer_id)
            .map(|health| health.successes as i64 * 2 - health.failures as i64)
            .unwrap_or_default()
    }

    fn peer_has_only_excluded_ips(&self, peer_id: &PeerId, exclusions: &PeerExclusions) -> bool {
        let Some(connections) = self.peer_connections.get(peer_id) else {
            return false;
        };
        let mut saw_ip = false;
        for addr in connections.values() {
            let Some(ip) = addr.canonical_ip_addr() else {
                continue;
            };
            saw_ip = true;
            if !exclusions.is_ip_excluded(&ip) {
                return false;
            }
        }
        saw_ip
    }

    pub(crate) fn ping_succeeded(&mut self, connection: ConnectionId, peer: PeerId) -> bool {
        let Some(info) = self.connections.get_mut(&connection) else {
            return false;
        };
        if info.peer_id != peer {
            return false;
        }
        info.ping_failure_count = 0;
        true
    }

    pub(crate) fn ping_failed(&mut self, connection: ConnectionId, peer: PeerId) -> Option<u64> {
        let info = self.connections.get_mut(&connection)?;
        if info.peer_id != peer {
            return None;
        }
        info.ping_failure_count = info.ping_failure_count.saturating_add(1);
        Some(info.ping_failure_count)
    }

    pub(crate) fn connection_address(&self, connection_id: ConnectionId) -> Option<Multiaddr> {
        self.connections.get(&connection_id).and_then(|info| {
            self.peer_connections
                .get(&info.peer_id)
                .and_then(|map| map.get(&connection_id))
                .cloned()
        })
    }

    pub(crate) fn peer_first_address(&self, peer_id: &PeerId) -> Option<Multiaddr> {
        self.peer_connections
            .get(peer_id)
            .and_then(|connections| connections.values().next())
            .cloned()
    }

    pub(crate) fn connection_or_recent_address(
        &self,
        connection_id: ConnectionId,
    ) -> Option<Multiaddr> {
        self.connection_or_recent_address_at(connection_id, Instant::now())
    }

    pub(crate) fn connection_or_recent_address_at(
        &self,
        connection_id: ConnectionId,
        now: Instant,
    ) -> Option<Multiaddr> {
        self.connection_address(connection_id).or_else(|| {
            self.recent_connection_addresses
                .get(&connection_id)
                .filter(|(_, recorded_at, _)| {
                    now.saturating_duration_since(*recorded_at) <= RECENT_ADDRESS_TTL
                })
                .map(|(addr, _, _)| addr.clone())
        })
    }

    pub(crate) fn peer_abuse_address(&self, peer_id: &PeerId) -> Option<Multiaddr> {
        self.peer_abuse_address_at(peer_id, Instant::now())
    }

    pub(crate) fn peer_abuse_address_at(
        &self,
        peer_id: &PeerId,
        now: Instant,
    ) -> Option<Multiaddr> {
        self.peer_first_address(peer_id).or_else(|| {
            self.recent_peer_addresses
                .get(peer_id)
                .filter(|(_, recorded_at, _)| {
                    now.saturating_duration_since(*recorded_at) <= RECENT_ADDRESS_TTL
                })
                .map(|(addr, _, _)| addr.clone())
        })
    }

    pub(crate) fn track_block_id_str_and_peer(&mut self, block_id_str: String, peer_id: PeerId) {
        self.block_id_to_peers
            .entry(block_id_str.clone())
            .or_default()
            .insert(peer_id);

        self.peer_to_block_ids
            .entry(peer_id)
            .or_default()
            .insert(block_id_str);
    }

    fn track_block_height_attempt_peer(&mut self, height: u64, peer_id: PeerId) {
        if !self.block_height_attempted_peers.contains_key(&height) {
            self.block_height_attempt_order.push_back(height);
        }

        self.block_height_attempted_peers
            .entry(height)
            .or_default()
            .insert(peer_id);

        self.peer_to_block_height_attempts
            .entry(peer_id)
            .or_default()
            .insert(height);

        self.evict_block_height_attempts();
    }

    pub(crate) fn remove_block_id_str(&mut self, block_id: &str) {
        let Some(peers) = self.block_id_to_peers.remove(block_id) else {
            return;
        };

        for peer_id in peers {
            let Some(block_ids) = self.peer_to_block_ids.get_mut(&peer_id) else {
                continue;
            };

            block_ids.remove(block_id);
            if block_ids.is_empty() {
                self.peer_to_block_ids.remove(&peer_id);
            }
        }
    }

    /// The kernel emits %track remove after validating the page's digest and
    /// proof. Retain that source provenance until actual height acceptance.
    pub(crate) fn validate_and_untrack_block_sources(&mut self, block_id: String) {
        let Some(peers) = self.block_id_to_peers.remove(&block_id) else {
            return;
        };
        for peer in peers {
            if let Some(blocks) = self.peer_to_block_ids.get_mut(&peer) {
                blocks.remove(&block_id);
                if blocks.is_empty() {
                    self.peer_to_block_ids.remove(&peer);
                }
            }
            if self
                .validated_block_sources
                .entry(block_id.clone())
                .or_default()
                .insert(peer)
            {
                self.validated_block_source_order
                    .push_back((block_id.clone(), peer));
            }
        }
        while self.validated_block_source_order.len() > BLOCK_ECHO_SOURCE_CAP {
            let Some((old_block, old_peer)) = self.validated_block_source_order.pop_front() else {
                break;
            };
            if let Some(peers) = self.validated_block_sources.get_mut(&old_block) {
                peers.remove(&old_peer);
                if peers.is_empty() {
                    self.validated_block_sources.remove(&old_block);
                }
            }
        }
    }

    /// Directly accepted pages skip %track. The native result can publish
    /// their source before %request for the next height, without locking the
    /// async driver state from the kernel callback. The traffic cop dispatches
    /// one poke at a time, so the preceding observation has already retired.
    pub(crate) fn watch_direct_block_selection(
        &mut self,
        peer: PeerId,
        block_id: &str,
        height: u64,
        selection: Arc<OnceLock<Instant>>,
    ) {
        if height < self.first_negative
            || !self.peer_connections.contains_key(&peer)
            || self.validated_block_sources.contains_key(block_id)
        {
            return;
        }
        let health = self.peer_request_health.entry(peer).or_default();
        health.last_chain_progress = health.latest_progress();
        health.direct_selection = Some((selection, height));
    }

    pub(crate) fn record_accepted_chain_progress(&mut self, block_id: &str, height: u64) {
        if height < self.first_negative {
            return;
        }
        // A height-bearing %seen can arrive before or after the worker retires
        // its lease. A direct response has no lease cleanup at all. Retire the
        // accepted digest in either case, not competing material at this height.
        if self.remove_deferred_entry(height, block_id).is_some() {
            self.note_deferred_changed();
        }
        let other_leases = self
            .deferred_flush_inflight
            .get_mut(&height)
            .is_some_and(|leases| {
                let Some(lease) = leases.get_mut(block_id) else {
                    return true;
                };
                // Keep charging this slab until retirement, including on cancellation.
                lease.valid = false;
                leases.len() > 1
            });
        if !other_leases && !self.has_deferred_block_at_height(height) {
            self.forget_kernel_block_height_request(height);
        }

        let Some(peers) = self.validated_block_sources.get(block_id) else {
            return;
        };
        let now = Instant::now();
        for peer in peers {
            if self.peer_connections.contains_key(peer) {
                self.peer_request_health
                    .entry(*peer)
                    .or_default()
                    .last_chain_progress = Some((now, height));
                debug!(peer_id = %peer, block_id, height, "Peer supplied newly accepted chain data");
            }
        }
    }

    fn remove_block_height_attempt(&mut self, height: u64) {
        let Some(peers) = self.block_height_attempted_peers.remove(&height) else {
            return;
        };

        for peer_id in peers {
            let Some(heights) = self.peer_to_block_height_attempts.get_mut(&peer_id) else {
                continue;
            };

            heights.remove(&height);
            if heights.is_empty() {
                self.peer_to_block_height_attempts.remove(&peer_id);
            }
        }
    }

    fn track_tx_id_str_and_peer(&mut self, tx_id_str: String, peer_id: PeerId) {
        if !self.tx_id_to_peers.contains_key(&tx_id_str) {
            self.tx_source_hint_order.push_back(tx_id_str.clone());
        }

        self.tx_id_to_peers
            .entry(tx_id_str.clone())
            .or_default()
            .insert(peer_id);

        self.peer_to_tx_ids
            .entry(peer_id)
            .or_default()
            .insert(tx_id_str);

        self.evict_tx_source_hints();
    }

    fn remove_tx_id_str(&mut self, tx_id: &str) {
        let Some(peers) = self.tx_id_to_peers.remove(tx_id) else {
            return;
        };

        for peer_id in peers {
            let Some(tx_ids) = self.peer_to_tx_ids.get_mut(&peer_id) else {
                continue;
            };

            tx_ids.remove(tx_id);
            if tx_ids.is_empty() {
                self.peer_to_tx_ids.remove(&peer_id);
            }
        }
    }

    fn evict_tx_source_hints(&mut self) {
        // Gate on the order queue's own length: transaction ids leave the
        // live map through paths that never pop the queue (per-id removal,
        // peer disconnect), so a live-map gate can stay below the cap
        // forever while stale queue entries strand memory. A queue-length
        // gate bounds both structures regardless of which path removed
        // entries.
        while self.tx_source_hint_order.len() > TX_SOURCE_HINT_CAP {
            let Some(oldest_tx_id) = self.tx_source_hint_order.pop_front() else {
                break;
            };
            self.remove_tx_id_str(&oldest_tx_id);
        }
    }

    fn evict_block_height_attempts(&mut self) {
        while self.block_height_attempted_peers.len() > BLOCK_HEIGHT_ATTEMPT_CAP {
            let Some(oldest_height) = self.block_height_attempt_order.pop_front() else {
                break;
            };
            self.remove_block_height_attempt(oldest_height);
        }
    }

    fn evict_kernel_block_height_requests(&mut self) {
        while self.kernel_requested_block_heights.len() > KERNEL_BLOCK_HEIGHT_REQUEST_CAP {
            let Some(oldest_height) = self.kernel_block_height_request_order.pop_front() else {
                break;
            };
            self.kernel_requested_block_heights.remove(&oldest_height);
        }
    }

    fn forget_kernel_block_height_request(&mut self, height: u64) {
        if self
            .kernel_requested_block_heights
            .remove(&height)
            .is_some()
        {
            self.kernel_block_height_request_order
                .retain(|requested_height| *requested_height != height);
        }
    }

    fn discard_deferred_blocks_for_peer(&mut self, peer_id: &PeerId) {
        for entries in self.deferred_flush_inflight.values_mut() {
            for lease in entries.values_mut() {
                if &lease.peer_id == peer_id {
                    lease.valid = false;
                }
            }
        }
        let mut removed_count = 0usize;
        let mut removed_bytes = 0u64;
        self.deferred_heard_blocks.retain(|_, blocks| {
            blocks.retain(|_, block| {
                if &block.peer_id == peer_id {
                    removed_count = removed_count.saturating_add(1);
                    removed_bytes = removed_bytes.saturating_add(block.retained_bytes);
                    false
                } else {
                    true
                }
            });
            !blocks.is_empty()
        });
        if removed_count > 0 {
            self.deferred_heard_block_total_count = self
                .deferred_heard_block_total_count
                .saturating_sub(removed_count);
            self.deferred_heard_block_total_bytes = self
                .deferred_heard_block_total_bytes
                .saturating_sub(removed_bytes);
            if let Some(count) = self.deferred_heard_block_count_by_peer.get_mut(peer_id) {
                *count = count.saturating_sub(removed_count);
                if *count == 0 {
                    self.deferred_heard_block_count_by_peer.remove(peer_id);
                }
            }
            if let Some(bytes) = self.deferred_heard_block_bytes_by_peer.get_mut(peer_id) {
                *bytes = bytes.saturating_sub(removed_bytes);
                if *bytes == 0 {
                    self.deferred_heard_block_bytes_by_peer.remove(peer_id);
                }
            }
            self.publish_deferred_metrics();
        }
    }

    fn clear_peer_session_state(&mut self, peer_id: &PeerId, clear_replay_cache: bool) {
        // Request-response emits actual response/failure events for closing
        // streams. Retain their issued endpoint snapshots until that terminal
        // event (and any already-running response consumer) retires them.
        if let Some(requests) = self.peer_to_outbound_requests.get(peer_id) {
            for id in requests {
                if let Some(context) = self.outbound_requests.get_mut(id) {
                    context.session_closed = true;
                }
            }
        }
        self.inbound_req_res_inflight.remove(peer_id);
        self.peer_stats.remove(peer_id);
        self.peer_request_health.remove(peer_id);
        self.non_bundle_capable_peers.remove(peer_id);
        self.non_range_capable_peers.remove(peer_id);
        self.prefetch_peer_range_stats.remove(peer_id);
        if !self.peer_to_outbound_requests.contains_key(peer_id) {
            self.prefetch_bandwidth_window.remove(peer_id);
        }
        self.elders_inflight.remove(peer_id);
        self.discard_deferred_blocks_for_peer(peer_id);
        if clear_replay_cache {
            self.clear_inbound_replay_cache_for_peer(peer_id);
        }
        self.update_req_res_inflight_metrics();
        if let Some(block_ids) = self.peer_to_block_ids.remove(peer_id) {
            for block_id in block_ids {
                let Some(peers) = self.block_id_to_peers.get_mut(&block_id) else {
                    continue;
                };

                peers.remove(peer_id);
                if peers.is_empty() {
                    self.block_id_to_peers.remove(&block_id);
                }
            }
        }

        if let Some(tx_ids) = self.peer_to_tx_ids.remove(peer_id) {
            for tx_id in tx_ids {
                let Some(peers) = self.tx_id_to_peers.get_mut(&tx_id) else {
                    continue;
                };

                peers.remove(peer_id);
                if peers.is_empty() {
                    self.tx_id_to_peers.remove(&tx_id);
                }
            }
        }

        if let Some(heights) = self.peer_to_block_height_attempts.remove(peer_id) {
            for height in heights {
                let Some(peers) = self.block_height_attempted_peers.get_mut(&height) else {
                    continue;
                };

                peers.remove(peer_id);
                if peers.is_empty() {
                    self.block_height_attempted_peers.remove(&height);
                }
            }
        }
        self.refresh_peer_stats_snapshot();
    }

    fn clear_inbound_replay_cache_for_peer(&mut self, peer_id: &PeerId) {
        if let Some(cache) = self.inbound_replay_by_peer.remove(peer_id) {
            self.inbound_replay_total_count = self
                .inbound_replay_total_count
                .saturating_sub(cache.entries.len());
        }
    }

    /// Removes a peer from the tracker after a ban or an explicit cleanup.
    pub fn remove_peer(&mut self, peer_id: &PeerId) {
        info!("Removing peer: {}", peer_id);
        self.clear_peer_session_state(peer_id, true);
    }

    /// Adds a block ID and peer to the tracker.
    /// implements [%track %add block-id peer-id] effect
    #[cfg(test)]
    pub fn track_block_id_and_peer(
        &mut self,
        block_id: Noun,
        peer_id: PeerId,
        space: &NounSpace,
    ) -> Result<(), NockAppError> {
        let block_id_str = tip5_hash_to_base58(block_id, space)?;
        self.track_block_id_str_and_peer(block_id_str, peer_id);
        Ok(())
    }

    /// Adds a peer to an existing block ID. Returns true if the block ID exists and the peer was added,
    /// false if the block ID doesn't exist in the tracker.
    #[allow(dead_code)]
    pub fn add_peer_if_tracking_block_id(
        &mut self,
        block_id: Noun,
        peer_id: PeerId,
        space: &NounSpace,
    ) -> Result<bool, NockAppError> {
        let block_id_str = tip5_hash_to_base58(block_id, space)?;

        if self.block_id_to_peers.contains_key(&block_id_str) {
            self.track_block_id_str_and_peer(block_id_str, peer_id);
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Removes a block ID from the tracker.
    /// implements [%track %remove block-id] effect
    #[cfg(test)]
    pub fn remove_block_id(
        &mut self,
        block_id: Noun,
        space: &NounSpace,
    ) -> Result<(), NockAppError> {
        let block_id_str = tip5_hash_to_base58(block_id, space)?;
        self.remove_block_id_str(&block_id_str);
        Ok(())
    }

    /// Returns a list of peers that have sent us a given block ID.
    #[allow(dead_code)]
    pub fn get_peers_for_block_id(&self, block_id: Noun, space: &NounSpace) -> Vec<PeerId> {
        let Ok(block_id_str) = tip5_hash_to_base58(block_id, space) else {
            panic!("Invalid block ID");
        };
        self.block_id_to_peers
            .get(&block_id_str)
            .map(|peers| peers.iter().cloned().collect::<Vec<_>>())
            .unwrap_or_default()
    }

    /// Returns a list of block IDs that a given peer has sent us.
    #[allow(dead_code)]
    pub fn get_block_ids_for_peer(&self, peer_id: PeerId) -> Vec<String> {
        self.peer_to_block_ids
            .get(&peer_id)
            .map(|block_ids| block_ids.iter().cloned().collect::<Vec<_>>())
            .unwrap_or_default()
    }

    pub fn track_tx_ids_and_peer<I>(&mut self, tx_ids: I, peer_id: PeerId)
    where
        I: IntoIterator<Item = String>,
    {
        for tx_id in tx_ids {
            self.track_tx_id_str_and_peer(tx_id, peer_id);
        }
    }

    pub fn remove_tx_id_hint(&mut self, tx_id: &str) {
        self.remove_tx_id_str(tx_id);
    }

    /// Mark a peer as non-bundle-capable so future `%block %by-height`
    /// requests to this peer skip the `%block-with-txs` upgrade. Called by
    /// the batch-result handler when a bundle request item fails in a way
    /// that makes the classic block-only request shape the next viable path.
    pub fn mark_peer_non_bundle_capable(&mut self, peer_id: PeerId) {
        self.non_bundle_capable_peers.insert(peer_id);
    }

    #[allow(dead_code)]
    pub fn is_peer_non_bundle_capable(&self, peer_id: &PeerId) -> bool {
        self.non_bundle_capable_peers.contains(peer_id)
    }

    pub fn non_bundle_capable_peers_snapshot(&self) -> BTreeSet<PeerId> {
        self.non_bundle_capable_peers.clone()
    }

    fn ensure_prefetch_peer_range_stats(&mut self, peer_id: PeerId) -> &mut PrefetchPeerRangeStats {
        self.prefetch_peer_range_stats.entry(peer_id).or_default()
    }

    fn update_range_ewma(value: &mut Option<f64>, sample: f64) {
        *value = Some(match *value {
            Some(current) => current.mul_add(
                1.0 - PREFETCH_PEER_EWMA_ALPHA,
                sample * PREFETCH_PEER_EWMA_ALPHA,
            ),
            None => sample,
        });
    }

    pub fn mark_peer_range_supported(&mut self, peer_id: PeerId) {
        let changed = self.peer_range_capability(&peer_id) != RangeCapability::Supported;
        {
            let stats = self.ensure_prefetch_peer_range_stats(peer_id);
            stats.capability = RangeCapability::Supported;
            stats.cooldown_until = None;
        }
        self.non_range_capable_peers.remove(&peer_id);
        if changed {
            self.metrics
                .prefetch_peer_capability_supported_total
                .increment();
        }
    }

    /// Mark a peer as non-range-capable so the catch-up prefetch path
    /// skips the `block-with-txs by-range` shape and falls back to
    /// per-height singleton requests for that peer. Called when a range
    /// request item returns a decode error.
    #[allow(dead_code)]
    pub fn mark_peer_non_range_capable(&mut self, peer_id: PeerId) {
        let changed = self.peer_range_capability(&peer_id) != RangeCapability::Unsupported;
        self.ensure_prefetch_peer_range_stats(peer_id).capability = RangeCapability::Unsupported;
        self.non_range_capable_peers.insert(peer_id);
        if changed {
            self.metrics
                .prefetch_peer_capability_unsupported_total
                .increment();
        }
    }

    #[allow(dead_code)]
    pub fn is_peer_non_range_capable(&self, peer_id: &PeerId) -> bool {
        self.non_range_capable_peers.contains(peer_id)
    }

    pub fn peer_range_capability(&self, peer_id: &PeerId) -> RangeCapability {
        if self.non_range_capable_peers.contains(peer_id) {
            return RangeCapability::Unsupported;
        }
        self.prefetch_peer_range_stats
            .get(peer_id)
            .map(|stats| stats.capability)
            .unwrap_or_default()
    }

    pub fn is_peer_prefetch_cooldown_active(&self, peer_id: &PeerId) -> bool {
        self.prefetch_peer_range_stats
            .get(peer_id)
            .and_then(|stats| stats.cooldown_until)
            .is_some_and(|deadline| deadline > Instant::now())
    }

    pub fn prefetch_peer_selection_weight(&self, peer_id: &PeerId) -> f64 {
        let Some(stats) = self.prefetch_peer_range_stats.get(peer_id) else {
            return 1.0;
        };
        let attempts = stats.success_count.saturating_add(stats.failure_count);
        let success_probability =
            (stats.success_count.saturating_add(2) as f64) / (attempts.saturating_add(4) as f64);
        let rtt_weight = stats
            .rtt_ms_ewma
            .map(|ms| (500.0 / ms.max(1.0)).clamp(0.25, 4.0))
            .unwrap_or(1.0);
        let payload_weight = stats
            .response_bytes_ewma
            .map(|bytes| (bytes.max(1.0).log2() / 20.0).clamp(0.5, 2.0))
            .unwrap_or(1.0);
        let inflight_penalty = (1.0 + f64::from(self.inflight_prefetch_count_for_peer(peer_id)))
            .powf(PREFETCH_PEER_ACTIVE_REQUEST_BIAS);
        (success_probability * rtt_weight * payload_weight / inflight_penalty).max(0.01)
    }

    #[allow(dead_code)]
    pub fn non_range_capable_peers_snapshot(&self) -> BTreeSet<PeerId> {
        self.non_range_capable_peers.clone()
    }

    /// Phase 4: register a freshly-dispatched catch-up prefetch. The
    /// covered heights `[start_height, start_height + len)` go into
    /// `prefetched_heights` so subsequent `BlockByHeight` requests for
    /// those heights are suppressed and ride the prefetch response. The
    /// per-peer count gates further prefetch issuance against
    /// `prefetch_max_inflight_per_peer`.
    pub fn register_prefetch(
        &mut self,
        request_id: OutboundRequestId,
        peer_id: PeerId,
        start_height: u64,
        len: u8,
    ) {
        if len == 0 {
            return;
        }
        let prefetch = InflightPrefetch {
            peer_id,
            start_height,
            len,
            started_at: Instant::now(),
        };
        // Replace any prior entry under the same request_id (defensive; the
        // outbound layer should never reuse ids).
        if let Some(prior) = self.inflight_prefetches.insert(request_id, prefetch) {
            self.release_prefetch_coverage(&prior);
        }
        for offset in 0..u64::from(len) {
            self.prefetched_heights.insert(start_height + offset);
        }
        let counter = self
            .inflight_prefetch_count_per_peer
            .entry(peer_id)
            .or_insert(0);
        *counter = counter.saturating_add(1);
    }

    /// Phase 4: clear a prefetch entry on response or failure. Returns the
    /// removed entry so callers can attribute timing or restore state.
    pub fn clear_prefetch(&mut self, request_id: OutboundRequestId) -> Option<InflightPrefetch> {
        let prefetch = self.inflight_prefetches.remove(&request_id)?;
        self.release_prefetch_coverage(&prefetch);
        Some(prefetch)
    }

    fn release_prefetch_coverage(&mut self, prefetch: &InflightPrefetch) {
        for offset in 0..u64::from(prefetch.len) {
            // Only remove the height if no other inflight prefetch still
            // covers it. Defensive scan; in steady state with one prefetch
            // per peer the cost is bounded by `prefetch_max_inflight_per_peer
            // * peer_count`.
            let still_covered = self
                .inflight_prefetches
                .values()
                .any(|other| height_in_prefetch(prefetch.start_height + offset, other));
            if !still_covered {
                self.prefetched_heights
                    .remove(&(prefetch.start_height + offset));
            }
        }
        if let Some(counter) = self
            .inflight_prefetch_count_per_peer
            .get_mut(&prefetch.peer_id)
        {
            *counter = counter.saturating_sub(1);
            if *counter == 0 {
                self.inflight_prefetch_count_per_peer
                    .remove(&prefetch.peer_id);
            }
        }
    }

    /// Phase 4: returns true iff some currently-inflight prefetch covers
    /// `height`. Used by the kernel-singleton suppression path.
    pub fn is_prefetch_inflight_covering_height(&self, height: u64) -> bool {
        self.prefetched_heights.contains(&height)
    }

    /// Phase 4: count of currently-inflight prefetches to `peer_id`.
    pub fn inflight_prefetch_count_for_peer(&self, peer_id: &PeerId) -> u8 {
        self.inflight_prefetch_count_per_peer
            .get(peer_id)
            .copied()
            .unwrap_or(0)
    }

    #[cfg(test)]
    #[allow(dead_code)]
    pub fn inflight_prefetch_total(&self) -> usize {
        self.inflight_prefetches.len()
    }

    /// Phase 5: configure the per-height failure budget, the stuck-height
    /// backoff window, and the per-peer prefetch bandwidth cap. Called
    /// once at driver startup from `LibP2PConfig`. Defaults are the
    /// `PREFETCH_*` constants if never configured.
    pub fn set_prefetch_safety_config(
        &mut self,
        budget: u8,
        backoff: Duration,
        bandwidth_cap_bytes_per_min: usize,
    ) {
        self.prefetch_height_failure_budget = budget;
        self.prefetch_stuck_backoff = backoff;
        self.prefetch_bandwidth_cap_per_peer_bytes_per_min = bandwidth_cap_bytes_per_min;
    }

    pub(crate) fn set_prefetch_inflight_limit(&mut self, limit: u8) {
        self.prefetch_max_inflight_per_peer = limit;
    }

    pub(crate) fn prefetch_inflight_limit(&self) -> u8 {
        self.prefetch_max_inflight_per_peer
    }

    pub(crate) fn prefetch_throttle(
        &self,
        peer: &PeerId,
        endpoints: impl IntoIterator<Item = RequestEndpoint>,
    ) -> Option<(RequestEndpoint, PrefetchBudgetObservation)> {
        self.prefetch_throttle_at(peer, endpoints, Instant::now())
    }

    fn prefetch_throttle_at(
        &self,
        peer: &PeerId,
        endpoints: impl IntoIterator<Item = RequestEndpoint>,
        now: Instant,
    ) -> Option<(RequestEndpoint, PrefetchBudgetObservation)> {
        let cap = self.prefetch_bandwidth_cap_per_peer_bytes_per_min;
        if cap == 0 {
            return None;
        }
        let peer_window_bytes = self.prefetch_bandwidth_window_bytes_at(peer, now);
        let mut checked = SmallVec::<[IpBucket; 2]>::new();
        for connection in endpoints {
            let bucket = IpBucket::from_ip(connection.endpoint.ip());
            if checked.contains(&bucket) {
                continue;
            }
            checked.push(bucket);
            let bucket_window_bytes = self.prefetch_bucket_window_bytes_at(bucket, now);
            if peer_window_bytes >= cap
                || bucket_window_bytes >= self.prefetch_bucket_bandwidth_cap()
            {
                return Some((
                    connection,
                    PrefetchBudgetObservation {
                        endpoint: connection.endpoint,
                        bucket,
                        peer_window_bytes,
                        bucket_window_bytes,
                        peer_inflight: self.uncharged_prefetch_count(peer),
                    },
                ));
            }
        }
        None
    }

    fn uncharged_prefetch_count(&self, peer: &PeerId) -> usize {
        self.peer_to_outbound_requests
            .get(peer)
            .into_iter()
            .flat_map(|requests| requests.iter())
            .filter(|id| {
                self.inflight_prefetches.contains_key(*id)
                    && self
                        .outbound_requests
                        .get(*id)
                        .is_some_and(|context| context.response_received_at.is_none())
            })
            .count()
    }

    pub fn prefetch_height_failure_budget(&self) -> u8 {
        self.prefetch_height_failure_budget
    }

    pub fn prefetch_stuck_backoff(&self) -> Duration {
        self.prefetch_stuck_backoff
    }

    pub fn prefetch_bandwidth_cap_per_peer_bytes_per_min(&self) -> usize {
        self.prefetch_bandwidth_cap_per_peer_bytes_per_min
    }

    /// Phase 5: record a fetch failure at `height`. Returns the new
    /// failure count. The caller compares against the configured
    /// `prefetch_height_failure_budget`; once we hit it, mark the height
    /// stuck for `backoff` time so retries back off rather than amplify.
    pub fn record_block_height_failure(
        &mut self,
        height: u64,
        budget: u8,
        backoff: Duration,
    ) -> u8 {
        let now = Instant::now();
        let entry = self
            .block_height_failures
            .entry(height)
            .or_insert(HeightFailureRecord {
                failures: 0,
                stuck_until: None,
                last_observed: now,
            });
        entry.failures = entry.failures.saturating_add(1);
        entry.last_observed = now;
        if entry.failures >= budget {
            entry.stuck_until = Some(now + backoff);
        }
        entry.failures
    }

    /// Phase 5: clear the per-height failure record after a successful
    /// fetch. Lets the height re-enter the eligible set for future
    /// re-requests (e.g. after a reorg).
    pub fn clear_block_height_failure(&mut self, height: u64) {
        self.block_height_failures.remove(&height);
    }

    /// Phase 5: returns true if the per-height retry budget has been
    /// exhausted and the backoff window has not yet elapsed. The
    /// alternate-peer retry path skips stuck heights so the kernel timer
    /// arm, not the driver, drives the next attempt.
    pub fn is_block_height_stuck(&self, height: u64) -> bool {
        let Some(record) = self.block_height_failures.get(&height) else {
            return false;
        };
        record
            .stuck_until
            .is_some_and(|deadline| deadline > Instant::now())
    }

    /// Phase 5: snapshot of currently-stuck heights for observability and
    /// the watchdog stack dump.
    #[allow(dead_code)]
    pub fn stuck_block_heights(&self) -> Vec<u64> {
        let now = Instant::now();
        self.block_height_failures
            .iter()
            .filter_map(|(height, record)| {
                record
                    .stuck_until
                    .filter(|deadline| *deadline > now)
                    .map(|_| *height)
            })
            .collect()
    }

    /// Phase 5: record `bytes` of prefetch response from `peer_id` and
    /// return the rolling 60s total *after* this insertion. Used to
    /// enforce `prefetch_bandwidth_cap_per_peer_bytes_per_min`.
    #[cfg(test)]
    fn record_prefetch_bandwidth(&mut self, peer_id: PeerId, bytes: usize) -> usize {
        let bucket = self.peer_ip_bucket(&peer_id);
        self.record_prefetch_bandwidth_for_bucket(peer_id, bucket, bytes)
    }

    fn record_prefetch_bandwidth_for_bucket(
        &mut self,
        peer_id: PeerId,
        bucket: Option<IpBucket>,
        bytes: usize,
    ) -> usize {
        self.record_prefetch_bandwidth_for_bucket_at(peer_id, bucket, bytes, Instant::now())
    }

    fn record_prefetch_bandwidth_for_bucket_at(
        &mut self,
        peer_id: PeerId,
        bucket: Option<IpBucket>,
        bytes: usize,
        now: Instant,
    ) -> usize {
        let cutoff = now.checked_sub(PREFETCH_BANDWIDTH_WINDOW);
        let entry = self.prefetch_bandwidth_window.entry(peer_id).or_default();
        if let Some(cutoff) = cutoff {
            while let Some((stamp, _)) = entry.front() {
                if *stamp < cutoff {
                    entry.pop_front();
                } else {
                    break;
                }
            }
        }
        entry.push_back((now, bytes));
        let total = entry.iter().map(|(_, b)| *b).sum();
        if let Some(bucket) = bucket {
            if !self.prefetch_bandwidth_bucket_window.contains_key(&bucket)
                && self.prefetch_bandwidth_bucket_window.len()
                    >= PREFETCH_BANDWIDTH_BUCKET_COUNT_CAP
            {
                self.prefetch_bandwidth_bucket_window.retain(|_, entries| {
                    entries
                        .back()
                        .is_some_and(|(stamp, _)| cutoff.is_none_or(|cutoff| *stamp >= cutoff))
                });
                if self.prefetch_bandwidth_bucket_window.len()
                    >= PREFETCH_BANDWIDTH_BUCKET_COUNT_CAP
                {
                    if let Some(oldest) = self
                        .prefetch_bandwidth_bucket_window
                        .iter()
                        .min_by_key(|(_, entries)| entries.back().map(|(stamp, _)| *stamp))
                        .map(|(bucket, _)| *bucket)
                    {
                        self.prefetch_bandwidth_bucket_window.remove(&oldest);
                    }
                }
            }
            let bucket_entry = self
                .prefetch_bandwidth_bucket_window
                .entry(bucket)
                .or_default();
            if let Some(cutoff) = cutoff {
                while bucket_entry
                    .front()
                    .is_some_and(|(stamp, _)| *stamp < cutoff)
                {
                    bucket_entry.pop_front();
                }
            }
            match bucket_entry.back_mut() {
                Some((bin_end, bin_bytes)) if now <= *bin_end => {
                    *bin_bytes = bin_bytes.saturating_add(bytes);
                }
                _ => {
                    // Fixed upper bounds never forget recent bytes early. Bin ends
                    // are more than one second apart, so at most 61 survive pruning.
                    bucket_entry.push_back((now + PREFETCH_BANDWIDTH_BUCKET_BIN_WIDTH, bytes));
                }
            }
        }
        total
    }

    /// Phase 5: 60s prefetch byte total for `peer_id`. Read-only check
    /// used before issuing a prefetch so we can throttle abusive peers
    /// without first recording another burst.
    pub fn prefetch_bandwidth_window_bytes(&self, peer_id: &PeerId) -> usize {
        self.prefetch_bandwidth_window_bytes_at(peer_id, Instant::now())
    }

    fn prefetch_bandwidth_window_bytes_at(&self, peer_id: &PeerId, now: Instant) -> usize {
        let Some(entry) = self.prefetch_bandwidth_window.get(peer_id) else {
            return 0;
        };
        let cutoff = now.checked_sub(PREFETCH_BANDWIDTH_WINDOW);
        entry
            .iter()
            .filter(|(stamp, _)| cutoff.is_none_or(|cutoff| *stamp >= cutoff))
            .map(|(_, b)| *b)
            .sum()
    }

    /// The same short-lived budget applies across peer identities on an IP
    /// bucket, including identities that have already disconnected.
    pub fn prefetch_bucket_bandwidth_exhausted(&self, peer_id: &PeerId) -> bool {
        let cap = self.prefetch_bucket_bandwidth_cap();
        if cap == 0 {
            return false;
        }
        self.peer_connections
            .get(peer_id)
            .is_some_and(|connections| {
                connections.values().any(|address| {
                    address.canonical_ip_addr().is_none_or(|ip| {
                        self.prefetch_bucket_window_bytes(IpBucket::from_ip(ip)) >= cap
                    })
                })
            })
    }

    pub(crate) fn prefetch_bucket_bandwidth_cap(&self) -> usize {
        self.prefetch_bandwidth_cap_per_peer_bytes_per_min
            .saturating_mul(PREFETCH_BANDWIDTH_BUCKET_MULTIPLIER)
    }

    pub(crate) fn prefetch_bucket_window_bytes(&self, bucket: IpBucket) -> usize {
        self.prefetch_bucket_window_bytes_at(bucket, Instant::now())
    }

    fn prefetch_bucket_window_bytes_at(&self, bucket: IpBucket, now: Instant) -> usize {
        let Some(entry) = self.prefetch_bandwidth_bucket_window.get(&bucket) else {
            return 0;
        };
        let cutoff = now.checked_sub(PREFETCH_BANDWIDTH_WINDOW);
        entry
            .iter()
            .filter(|(stamp, _)| cutoff.is_none_or(|cutoff| *stamp >= cutoff))
            .fold(0usize, |sum, (_, bytes)| sum.saturating_add(*bytes))
    }

    fn record_prefetch_range_success(
        &mut self,
        peer_id: PeerId,
        response_bytes: usize,
        round_trip: Duration,
    ) {
        self.mark_peer_range_supported(peer_id);
        let stats = self.ensure_prefetch_peer_range_stats(peer_id);
        stats.success_count = stats.success_count.saturating_add(1);
        stats.cooldown_until = None;
        Self::update_range_ewma(&mut stats.response_bytes_ewma, response_bytes as f64);
        Self::update_range_ewma(&mut stats.rtt_ms_ewma, round_trip.as_secs_f64() * 1_000.0);
    }

    fn record_prefetch_range_failure(
        &mut self,
        peer_id: PeerId,
        timeout: bool,
        failure_count: u64,
    ) {
        let bounded_failures = failure_count.max(1);
        let stats = self.ensure_prefetch_peer_range_stats(peer_id);
        stats.failure_count = stats.failure_count.saturating_add(bounded_failures);
        if timeout {
            stats.timeout_count = stats.timeout_count.saturating_add(bounded_failures);
        }
        if stats.capability != RangeCapability::Unsupported {
            let exponent = stats.failure_count.saturating_sub(1).min(5);
            let multiplier = 1u32.checked_shl(exponent as u32).unwrap_or(u32::MAX);
            let cooldown = PREFETCH_PEER_COOLDOWN_INITIAL
                .saturating_mul(multiplier)
                .min(PREFETCH_PEER_COOLDOWN_MAX);
            stats.cooldown_until = Some(Instant::now() + cooldown);
            self.metrics.prefetch_peer_cooldown_total.increment();
        }
    }

    fn increment_deferred_accounting(&mut self, peer_id: PeerId, retained_bytes: u64) {
        self.deferred_heard_block_total_count =
            self.deferred_heard_block_total_count.saturating_add(1);
        *self
            .deferred_heard_block_count_by_peer
            .entry(peer_id)
            .or_default() += 1;
        self.deferred_heard_block_total_bytes = self
            .deferred_heard_block_total_bytes
            .saturating_add(retained_bytes);
        let peer_bytes = self
            .deferred_heard_block_bytes_by_peer
            .entry(peer_id)
            .or_default();
        *peer_bytes = peer_bytes.saturating_add(retained_bytes);
    }

    fn decrement_deferred_accounting(&mut self, peer_id: PeerId, retained_bytes: u64) {
        self.deferred_heard_block_total_count =
            self.deferred_heard_block_total_count.saturating_sub(1);
        if let Some(count) = self.deferred_heard_block_count_by_peer.get_mut(&peer_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.deferred_heard_block_count_by_peer.remove(&peer_id);
            }
        }
        self.deferred_heard_block_total_bytes = self
            .deferred_heard_block_total_bytes
            .saturating_sub(retained_bytes);
        if let Some(bytes) = self.deferred_heard_block_bytes_by_peer.get_mut(&peer_id) {
            *bytes = bytes.saturating_sub(retained_bytes);
            if *bytes == 0 {
                self.deferred_heard_block_bytes_by_peer.remove(&peer_id);
            }
        }
    }

    fn remove_deferred_entry(&mut self, height: u64, block_id: &str) -> Option<DeferredHeardBlock> {
        let removed = {
            let blocks = self.deferred_heard_blocks.get_mut(&height)?;
            blocks.remove(block_id)
        }?;
        if self
            .deferred_heard_blocks
            .get(&height)
            .is_some_and(BTreeMap::is_empty)
        {
            self.deferred_heard_blocks.remove(&height);
        }
        self.decrement_deferred_accounting(removed.peer_id, removed.retained_bytes);
        Some(removed)
    }

    /// When the shared buffer is full, trim the peer holding the most of it.
    /// Within the heaviest holders, evict the farthest height first to retain
    /// near-frontier entries while maintaining each peer's fair share.
    fn enforce_deferred_total_cap(&mut self) {
        while self.deferred_heard_block_total_count > DEFERRED_HEARD_BLOCK_TOTAL_CAP
            || self.deferred_heard_block_total_bytes > self.deferred_heard_block_total_bytes_cap
        {
            let over_count = self.deferred_heard_block_total_count > DEFERRED_HEARD_BLOCK_TOTAL_CAP;
            let heaviest = self.heaviest_deferred_peers(over_count);
            if !self.evict_farthest_deferred_entry_where(|peer_id| heaviest.contains(&peer_id))
                && !self.evict_farthest_deferred_entry_where(|_| true)
            {
                break;
            }
        }
    }

    /// Peers tied for the most deferred entries (by count when the count cap
    /// is exceeded, otherwise by retained bytes).
    fn heaviest_deferred_peers(&self, by_count: bool) -> BTreeSet<PeerId> {
        fn tied_max<V: Ord + Copy>(loads: &BTreeMap<PeerId, V>) -> BTreeSet<PeerId> {
            let Some(max) = loads.values().copied().max() else {
                return BTreeSet::new();
            };
            loads
                .iter()
                .filter(|(_, load)| **load == max)
                .map(|(peer_id, _)| *peer_id)
                .collect()
        }
        if by_count {
            tied_max(&self.deferred_heard_block_count_by_peer)
        } else {
            tied_max(&self.deferred_heard_block_bytes_by_peer)
        }
    }

    fn enforce_deferred_peer_cap(&mut self, peer_id: PeerId) {
        while self
            .deferred_heard_block_count_by_peer
            .get(&peer_id)
            .copied()
            .unwrap_or_default()
            > DEFERRED_HEARD_BLOCK_PER_PEER_CAP
            || self
                .deferred_heard_block_bytes_by_peer
                .get(&peer_id)
                .copied()
                .unwrap_or_default()
                > self.deferred_heard_block_per_peer_bytes_cap
        {
            if !self.evict_farthest_deferred_entry_where(|held_by| held_by == peer_id) {
                break;
            }
        }
    }

    fn evict_farthest_deferred_entry_where(&mut self, eligible: impl Fn(PeerId) -> bool) -> bool {
        let candidate = self
            .deferred_heard_blocks
            .iter()
            .rev()
            .find_map(|(height, blocks)| {
                blocks.iter().find_map(|(block_id, block)| {
                    if !eligible(block.peer_id) {
                        return None;
                    }
                    Some((*height, block_id.clone()))
                })
            });
        let Some((height, block_id)) = candidate else {
            return false;
        };
        self.remove_deferred_entry(height, &block_id).is_some()
    }

    /// Discard buffered copies and invalidate leased copies of this block.
    /// A worker's retained slab continues occupying capacity until retirement.
    pub fn invalidate_deferred_block_id(&mut self, block_id: &str) -> bool {
        let mut removed_any = false;
        let heights = self
            .deferred_heard_blocks
            .iter()
            .filter_map(|(height, blocks)| blocks.contains_key(block_id).then_some(*height))
            .collect::<Vec<_>>();
        for height in heights {
            if self.remove_deferred_entry(height, block_id).is_some() {
                removed_any = true;
            }
        }
        for entries in self.deferred_flush_inflight.values_mut() {
            if let Some(lease) = entries.get_mut(block_id) {
                removed_any |= lease.valid;
                lease.valid = false;
            }
        }
        if removed_any {
            self.publish_deferred_metrics();
        }
        removed_any
    }

    pub fn get_peers_for_tx_id(&self, tx_id: &str) -> Vec<PeerId> {
        self.tx_id_to_peers
            .get(tx_id)
            .map(|peers| peers.iter().cloned().collect::<Vec<_>>())
            .unwrap_or_default()
    }

    pub fn track_block_height_attempted_peers<I>(&mut self, height: u64, peers: I)
    where
        I: IntoIterator<Item = PeerId>,
    {
        for peer_id in peers {
            self.track_block_height_attempt_peer(height, peer_id);
        }
    }

    pub fn clear_block_height_attempted_peers(&mut self, height: u64) {
        self.remove_block_height_attempt(height);
    }

    pub fn get_block_height_attempted_peers(&self, height: u64) -> Vec<PeerId> {
        self.block_height_attempted_peers
            .get(&height)
            .map(|peers| peers.iter().copied().collect::<Vec<_>>())
            .unwrap_or_default()
    }

    /// Record that the kernel explicitly asked for `height`.
    ///
    /// Prefetch range responses can arrive before the kernel is ready to
    /// validate every height in the window. This ledger keeps those range
    /// fills demand-driven: a prefetched deferred block is flushable only
    /// after the matching `%request %block %by-height` has been observed.
    pub fn note_kernel_block_height_requested(&mut self, height: u64) {
        // Repeated demand supersedes outstanding leases without growing the FIFO.
        self.kernel_request_generation = self.kernel_request_generation.wrapping_add(1);
        if self
            .kernel_requested_block_heights
            .insert(height, self.kernel_request_generation)
            .is_none()
        {
            self.kernel_block_height_request_order.push_back(height);
            self.evict_kernel_block_height_requests();
        }
    }

    pub fn has_kernel_block_height_request(&self, height: u64) -> bool {
        self.kernel_requested_block_heights.contains_key(&height)
    }

    /// Returns true when an elders request identified by `key` (block id +
    /// target peer) may be sent to `peer_id` now, claiming that peer's elders
    /// slot and recording the send time.
    ///
    /// Identical requests share a cooldown, and distinct requests share one
    /// in-flight slot per peer. The sequential recovery walk issues its next
    /// request after the previous response releases the slot.
    pub fn should_send_elders_request(
        &mut self,
        peer_id: PeerId,
        key: &str,
        now: Instant,
        cooldown: Duration,
        inflight_ttl: Duration,
    ) -> bool {
        if let Some(claimed_at) = self.elders_inflight.get(&peer_id) {
            if now.duration_since(*claimed_at) < inflight_ttl {
                return false;
            }
            trace!(
                peer = %peer_id,
                "Expiring stale elders slot; the peer never answered"
            );
        }
        if let Some(last_sent) = self.elders_request_last_sent.get(key) {
            if now.duration_since(*last_sent) < cooldown {
                return false;
            }
        } else {
            self.elders_request_last_sent_order
                .push_back(key.to_owned());
            while self.elders_request_last_sent_order.len() > ELDERS_REQUEST_COOLDOWN_CAP {
                let Some(evicted) = self.elders_request_last_sent_order.pop_front() else {
                    break;
                };
                self.elders_request_last_sent.remove(&evicted);
            }
        }
        self.elders_request_last_sent.insert(key.to_owned(), now);
        self.elders_inflight.insert(peer_id, now);
        true
    }

    /// Release `peer_id`'s elders slot: its response landed, or the session
    /// ended. Idempotent.
    pub fn clear_elders_inflight(&mut self, peer_id: &PeerId) {
        self.elders_inflight.remove(peer_id);
    }

    #[cfg(test)]
    pub(crate) fn elders_inflight_len(&self) -> usize {
        self.elders_inflight.len()
    }

    pub fn try_start_processing_block(&mut self, block_id: &str) -> bool {
        self.try_start_processing_block_with_seen_replay(block_id, false)
    }

    pub fn try_start_processing_block_with_seen_replay(
        &mut self,
        block_id: &str,
        allow_seen_replay: bool,
    ) -> bool {
        self.try_start_processing_block_with_seen_replay_at(
            block_id,
            allow_seen_replay,
            Instant::now(),
        )
    }

    pub(crate) fn try_start_processing_block_with_seen_replay_at(
        &mut self,
        block_id: &str,
        allow_seen_replay: bool,
        now: Instant,
    ) -> bool {
        if let Some((claimed_at, _)) = self.processing_blocks.get(block_id) {
            // A poke completes in milliseconds; a claim this old means some
            // delivery path failed to release it (livenet wedges 2026-06-06
            // and 2026-06-11 were exactly this). Expire it so the leak
            // degrades into a short delay instead of a permanent gate.
            if now.duration_since(*claimed_at) < PROCESSING_CLAIM_TTL {
                return false;
            }
            warn!(
                block_id,
                "Expiring stale block processing claim; a delivery path leaked it"
            );
        }
        if self.rejected_pow_blocks.contains(block_id) {
            // A failed-PoW block can never validate on any honest node, so
            // the negative cache gates even kernel-requested replays.
            self.processing_blocks.remove(block_id);
            return false;
        }
        if self.seen_blocks.contains(block_id) && !allow_seen_replay {
            self.processing_blocks.remove(block_id);
            return false;
        }
        self.block_claim_generation = self.block_claim_generation.wrapping_add(1);
        self.processing_blocks
            .insert(block_id.to_owned(), (now, self.block_claim_generation));
        true
    }

    pub fn record_rejected_pow_block(&mut self, block_id: &str) {
        if self.rejected_pow_blocks.insert(block_id.to_owned()) {
            self.rejected_pow_block_order.push_back(block_id.to_owned());
            self.evict_rejected_pow_blocks();
        }
    }

    fn evict_rejected_pow_blocks(&mut self) {
        while self.rejected_pow_blocks.len() > REJECTED_POW_BLOCKS_CAP {
            let Some(block_id) = self.rejected_pow_block_order.pop_front() else {
                break;
            };
            self.rejected_pow_blocks.remove(&block_id);
        }
    }

    pub fn try_start_processing_tx(&mut self, tx_id: &str) -> bool {
        self.try_start_processing_tx_at(tx_id, Instant::now())
    }

    pub(crate) fn try_start_processing_tx_at(&mut self, tx_id: &str, now: Instant) -> bool {
        if let Some(claimed_at) = self.processing_txs.get(tx_id) {
            if now.duration_since(*claimed_at) < PROCESSING_CLAIM_TTL {
                return false;
            }
            warn!(
                tx_id,
                "Expiring stale tx processing claim; a delivery path leaked it"
            );
        }
        if self.seen_txs.contains(tx_id) {
            self.processing_txs.remove(tx_id);
            return false;
        }
        self.processing_txs.insert(tx_id.to_owned(), now);
        true
    }

    pub fn finish_processing_block_seen(&mut self, block_id: &str) {
        self.processing_blocks.remove(block_id);
        if self.seen_blocks.insert(block_id.to_owned()) {
            self.seen_block_order.push_back(block_id.to_owned());
            self.evict_seen_blocks();
        }
    }

    pub fn finish_processing_tx_seen(&mut self, tx_id: &str) {
        self.processing_txs.remove(tx_id);
        if self.seen_txs.insert(tx_id.to_owned()) {
            self.next_seen_tx_generation = self.next_seen_tx_generation.wrapping_add(1);
            let generation = self.next_seen_tx_generation;
            self.seen_tx_generation.insert(tx_id.to_owned(), generation);
            self.seen_tx_order.push_back((generation, tx_id.to_owned()));
            self.evict_seen_txs();
        }
    }

    pub(crate) fn reopen_seen_tx(&mut self, tx_id: &str) {
        self.seen_txs.remove(tx_id);
        self.seen_tx_generation.remove(tx_id);
        self.cancel_processing_tx(tx_id);
    }

    pub(crate) fn clear_seen_txs(&mut self) {
        self.seen_txs.clear();
        self.seen_tx_generation.clear();
        self.seen_tx_order.clear();
    }

    /// Apply kernel progress and recheck deferred readiness, even if the
    /// frontier did not move. Returns whether the frontier advanced.
    pub(crate) fn apply_block_progress(&mut self, progress: BlockProgress<'_>) -> bool {
        let advanced = match progress {
            BlockProgress::Seen { block_id, height } => {
                self.finish_processing_block_seen(block_id);
                height.is_some_and(|height| {
                    self.clear_block_height_attempted_peers(height);
                    // Credit acceptance against the frontier before it advances.
                    self.record_accepted_chain_progress(block_id, height);
                    self.advance_seen_frontier(height)
                })
            }
            BlockProgress::Sampled(height) => self.advance_seen_frontier(height),
        };
        self.wake_deferred_if_ready();
        advanced
    }

    /// Advance only from kernel-accepted heights. Height-only reconciliation
    /// cannot attribute acceptance to a peer or create kernel prefetch demand.
    pub(crate) fn advance_seen_frontier(&mut self, height: u64) -> bool {
        let frontier = height.saturating_add(1);
        if frontier <= self.first_negative {
            return false;
        }
        self.first_negative = frontier;
        self.seen_frontier_advanced_at = Instant::now();
        self.metrics.highest_block_height_seen.swap(height as f64);
        if height.saturating_sub(self.last_tx_cache_clear_height) >= self.seen_tx_clear_interval {
            self.clear_seen_txs();
            self.last_tx_cache_clear_height = height;
        }
        true
    }

    pub(crate) fn deferred_above_frontier(&self, now: Instant) -> Option<(u64, usize, Duration)> {
        let mut heights = self
            .deferred_heard_blocks
            .iter()
            .filter(|(height, blocks)| **height > self.first_negative && !blocks.is_empty());
        let (&lowest, _) = heights.next()?;
        Some((
            lowest,
            1 + heights.count(),
            now.saturating_duration_since(self.seen_frontier_advanced_at),
        ))
    }

    fn evict_seen_txs(&mut self) {
        while self.seen_tx_order.len() > SEEN_TXS_CAP || self.seen_txs.len() > SEEN_TXS_CAP {
            let Some((generation, tx_id)) = self.seen_tx_order.pop_front() else {
                break;
            };
            if self.seen_tx_generation.get(&tx_id) == Some(&generation) {
                self.seen_txs.remove(&tx_id);
                self.seen_tx_generation.remove(&tx_id);
            }
        }
    }

    pub(crate) fn processing_block_claim(&self, block_id: &str) -> Option<u64> {
        self.processing_blocks
            .get(block_id)
            .map(|(_, generation)| *generation)
    }

    // Retirement can race a new claim for the same digest, even in one clock tick.
    pub(crate) fn cancel_processing_block_claim(&mut self, block_id: &str, claim: u64) {
        if self.processing_block_claim(block_id) == Some(claim) {
            self.cancel_processing_block(block_id);
        }
    }

    pub fn cancel_processing_block(&mut self, block_id: &str) {
        self.processing_blocks.remove(block_id);
    }

    pub fn cancel_processing_tx(&mut self, tx_id: &str) {
        self.processing_txs.remove(tx_id);
    }

    fn evict_seen_blocks(&mut self) {
        while self.seen_blocks.len() > SEEN_BLOCKS_CAP {
            let Some(block_id) = self.seen_block_order.pop_front() else {
                break;
            };
            self.seen_blocks.remove(&block_id);
        }
    }

    fn evict_block_receipts(&mut self) {
        while self.block_receipts.len() > BLOCK_RECEIPT_CAP {
            let Some(block_id) = self.block_receipt_order.pop_front() else {
                break;
            };
            self.block_receipts.remove(&block_id);
            self.block_first_seen_at.remove(&block_id);
        }
    }

    pub(crate) fn record_block_echo_source(&mut self, peer_id: PeerId, block_id: &str) {
        if !self
            .block_echo_sources
            .entry(block_id.to_owned())
            .or_default()
            .insert(peer_id)
        {
            return;
        }
        self.block_echo_source_order
            .push_back((block_id.to_owned(), peer_id));
        while self.block_echo_source_order.len() > BLOCK_ECHO_SOURCE_CAP {
            let Some((oldest_block, oldest_peer)) = self.block_echo_source_order.pop_front() else {
                break;
            };
            if let Some(sources) = self.block_echo_sources.get_mut(&oldest_block) {
                sources.remove(&oldest_peer);
                if sources.is_empty() {
                    self.block_echo_sources.remove(&oldest_block);
                }
            }
        }
    }

    pub(crate) fn block_echo_sources(&self, block_id: &str) -> Option<&BTreeSet<PeerId>> {
        self.block_echo_sources.get(block_id)
    }

    pub fn record_elders_negative_cache(&mut self, id: String) {
        if self.elders_negative_cache.insert(id.clone()) {
            self.elders_negative_cache_order.push_back(id);
            self.evict_elders_negative_cache();
        }
    }

    pub fn clear_elders_negative_cache(&mut self) {
        self.elders_negative_cache.clear();
        self.elders_negative_cache_order.clear();
    }

    fn evict_elders_negative_cache(&mut self) {
        while self.elders_negative_cache.len() > ELDERS_NEGATIVE_CACHE_CAP {
            let Some(id) = self.elders_negative_cache_order.pop_front() else {
                break;
            };
            self.elders_negative_cache.remove(&id);
        }
    }

    pub fn defer_heard_block(
        &mut self,
        peer_id: PeerId,
        height: u64,
        block_id: String,
        fact: NockchainFact,
    ) -> bool {
        self.defer_heard_block_with_source(peer_id, height, block_id, fact, BlockSource::Gossip)
    }

    /// Insert a heard-block into the deferred buffer with explicit
    /// provenance. Phase 4's prefetch path uses
    /// `BlockSource::Prefetch` so we can distinguish prefetch-driven
    /// fills from gossip arrivals for invalidation and metrics. The
    /// existing gossip path keeps using `defer_heard_block`, which
    /// defaults to `BlockSource::Gossip`.
    #[allow(dead_code)]
    pub fn defer_heard_block_with_source(
        &mut self,
        peer_id: PeerId,
        height: u64,
        block_id: String,
        fact: NockchainFact,
        source: BlockSource,
    ) -> bool {
        if self
            .deferred_flush_inflight
            .get(&height)
            .is_some_and(|entries| entries.contains_key(&block_id))
        {
            return false;
        }
        if self
            .deferred_heard_blocks
            .get(&height)
            .is_some_and(|deferred| deferred.contains_key(&block_id))
        {
            return false;
        }
        let retained_bytes = fact
            .retained_bytes()
            .saturating_add(block_id.capacity() as u64)
            .saturating_add(std::mem::size_of::<String>() as u64)
            .saturating_add(std::mem::size_of::<DeferredHeardBlock>() as u64);
        if retained_bytes > self.deferred_heard_block_per_peer_bytes_cap
            || retained_bytes > self.deferred_heard_block_total_bytes_cap
        {
            return false;
        }
        // Account for the incoming height before choosing what to evict.
        // A distant unvalidated block must not displace one near the frontier.
        let deferred = self.deferred_heard_blocks.entry(height).or_default();
        deferred.insert(
            block_id.clone(),
            DeferredHeardBlock {
                peer_id,
                fact,
                retained_bytes,
                source,
            },
        );
        self.increment_deferred_accounting(peer_id, retained_bytes);
        self.enforce_deferred_peer_cap(peer_id);
        self.enforce_deferred_total_cap();
        let retained = self
            .deferred_heard_blocks
            .get(&height)
            .is_some_and(|blocks| blocks.contains_key(&block_id));
        self.note_deferred_changed();
        if retained {
            debug!(
                target: "nockchain::deferred_flush",
                monotonic_us = crate::traffic_cop::observation_time_us(),
                %block_id, height, frontier = self.first_negative, ?source,
                "Retained deferred heard-block"
            );
            self.wake_deferred_at_height(height);
        }
        retained
    }

    /// Returns true if at least one block at `height` is currently held in
    /// the deferred buffer. A retained prefetch still needs kernel demand
    /// and a sufficient seen frontier before the worker can lease it.
    pub fn has_deferred_block_at_height(&self, height: u64) -> bool {
        self.deferred_heard_blocks
            .get(&height)
            .is_some_and(|blocks| !blocks.is_empty())
    }

    /// A retained future gossip block can hint at catch-up work, but is not
    /// evidence of an accepted height. Consult only the bounded pending pool
    /// on demand at the current non-genesis frontier; prefetched fills and
    /// entries already drained into a flush lease cannot create more demand.
    pub(crate) fn retained_future_gossip_height(&self, demanded_height: u64) -> Option<u64> {
        if demanded_height == 0 || demanded_height != self.first_negative {
            return None;
        }
        self.deferred_heard_blocks
            .range(demanded_height..)
            .rev()
            .find_map(|(height, blocks)| {
                (*height > demanded_height
                    && blocks
                        .values()
                        .any(|block| block.source == BlockSource::Gossip))
                .then_some(*height)
            })
    }

    fn deferred_block_is_flushable(&self, height: u64, block: &DeferredHeardBlock) -> bool {
        if height > self.first_negative {
            return false;
        }
        block.eligible_at_frontier(self.has_kernel_block_height_request(height))
    }

    /// Returns true when `height` is buffered and no longer ahead of the
    /// driver's seen frontier. A request for this height can be answered by
    /// queueing the deferred flush path immediately. Prefetched entries also
    /// require explicit kernel demand for the same height.
    pub fn has_ready_deferred_block_at_height(&self, height: u64) -> bool {
        self.deferred_heard_blocks
            .get(&height)
            .is_some_and(|blocks| {
                blocks
                    .values()
                    .any(|block| self.deferred_block_is_flushable(height, block))
            })
    }

    /// Total number of heard-blocks currently held in the deferred
    /// buffer, summed across heights. Used as a gauge for observability.
    pub fn deferred_heard_block_total(&self) -> usize {
        self.deferred_heard_block_total_count
    }

    pub fn deferred_heard_block_total_bytes(&self) -> u64 {
        self.deferred_heard_block_total_bytes
    }

    pub(crate) fn set_deferred_heard_block_byte_caps(
        &mut self,
        per_peer_bytes_cap: u64,
        total_bytes_cap: u64,
    ) {
        self.deferred_heard_block_per_peer_bytes_cap = per_peer_bytes_cap;
        self.deferred_heard_block_total_bytes_cap = total_bytes_cap;
        let peers = self
            .deferred_heard_block_bytes_by_peer
            .keys()
            .copied()
            .collect::<Vec<_>>();
        for peer_id in peers {
            while self
                .deferred_heard_block_bytes_by_peer
                .get(&peer_id)
                .copied()
                .unwrap_or_default()
                > per_peer_bytes_cap
            {
                if !self.evict_farthest_deferred_entry_where(|held_by| held_by == peer_id) {
                    break;
                }
            }
        }
        self.enforce_deferred_total_cap();
        self.note_deferred_changed();
    }

    pub(crate) fn deferred_ready(&self) -> Arc<tokio::sync::Notify> {
        Arc::clone(&self.deferred_ready)
    }

    // One permit covers any number of insertions. Only the state under the
    // mutex determines eligibility; the permit never authorizes a route.
    fn notify_deferred_ready(&self) {
        debug!(
            target: "nockchain::deferred_flush",
            monotonic_us = crate::traffic_cop::observation_time_us(),
            frontier = self.first_negative,
            "Deferred work eligible"
        );
        self.deferred_ready.notify_one();
    }

    pub(crate) fn wake_deferred_at_height(&self, height: u64) -> bool {
        if height > self.first_negative || !self.has_ready_deferred_block_at_height(height) {
            return false;
        }
        self.notify_deferred_ready();
        true
    }

    pub(crate) fn wake_deferred_if_ready(&self) -> bool {
        let ready = self.has_ready_deferred_heard_blocks();
        if ready {
            self.notify_deferred_ready();
        }
        ready
    }

    pub fn has_ready_deferred_heard_blocks(&self) -> bool {
        self.deferred_heard_blocks
            .iter()
            .take_while(|(height, _)| **height <= self.first_negative)
            .any(|(height, blocks)| {
                blocks
                    .values()
                    .any(|block| self.deferred_block_is_flushable(*height, block))
            })
    }

    pub(crate) fn take_ready_deferred_heard_block_entries(&mut self) -> Vec<DeferredFlushEntry> {
        let mut ready = Vec::new();
        let requests = &self.kernel_requested_block_heights;
        let inflight = &mut self.deferred_flush_inflight;
        // Neither an empty wake nor a busy height should rebuild retained
        // prefetches. Drain in height and digest order, removing empty buckets.
        let drained =
            self.deferred_heard_blocks
                .extract_if(..=self.first_negative, |height, blocks| {
                    let request_generation = requests.get(height).copied();
                    let requested = request_generation.is_some();
                    for (block_id, block) in
                        blocks.extract_if(.., |_, block| block.eligible_at_frontier(requested))
                    {
                        debug!(
                            target: "nockchain::deferred_flush",
                            monotonic_us = crate::traffic_cop::observation_time_us(),
                            %block_id, height = *height,
                            "Leased deferred heard-block"
                        );
                        inflight.entry(*height).or_default().insert(
                            block_id.clone(),
                            DeferredFlushLease {
                                peer_id: block.peer_id,
                                retained_bytes: block.retained_bytes,
                                request_generation,
                                valid: true,
                            },
                        );
                        ready.push(DeferredFlushEntry {
                            height: *height,
                            block_id,
                            peer_id: block.peer_id,
                            fact: block.fact,
                            source: block.source,
                            retained_bytes: block.retained_bytes,
                        });
                    }
                    blocks.is_empty()
                });
        drained.for_each(drop);
        if !ready.is_empty() {
            self.note_deferred_changed();
        }
        ready
    }

    pub(crate) fn has_deferred_heard_block_lease(&self, height: u64, block_id: &str) -> bool {
        self.deferred_flush_inflight
            .get(&height)
            .and_then(|entries| entries.get(block_id))
            .is_some_and(|lease| lease.valid)
    }

    pub(crate) fn complete_deferred_heard_block_entry(&mut self, entry: &DeferredFlushEntry) {
        let Some(lease) = self
            .deferred_flush_inflight
            .get_mut(&entry.height)
            .and_then(|entries| entries.remove(&entry.block_id))
        else {
            return;
        };
        if self
            .deferred_flush_inflight
            .get(&entry.height)
            .is_some_and(BTreeMap::is_empty)
        {
            self.deferred_flush_inflight.remove(&entry.height);
        }
        self.retire_deferred_lease(entry.height, lease);
        self.note_deferred_changed();
    }

    fn retire_deferred_lease(&mut self, height: u64, lease: DeferredFlushLease) {
        self.decrement_deferred_accounting(lease.peer_id, lease.retained_bytes);
        // Acceptance can release the request while its slab is still on loan.
        // Retirement must never release a later request for that same height.
        if !self.deferred_flush_inflight.contains_key(&height)
            && !self.deferred_heard_blocks.contains_key(&height)
            && self.kernel_requested_block_heights.get(&height) == lease.request_generation.as_ref()
        {
            self.forget_kernel_block_height_request(height);
        }
    }

    pub(crate) fn requeue_deferred_heard_block_entries(
        &mut self,
        entries: impl IntoIterator<Item = DeferredFlushEntry>,
    ) {
        for entry in entries {
            let Some(lease) = self
                .deferred_flush_inflight
                .get_mut(&entry.height)
                .and_then(|held| held.remove(&entry.block_id))
            else {
                continue;
            };
            if self
                .deferred_flush_inflight
                .get(&entry.height)
                .is_some_and(BTreeMap::is_empty)
            {
                self.deferred_flush_inflight.remove(&entry.height);
            }
            if !lease.valid {
                let height = entry.height;
                drop(entry);
                self.retire_deferred_lease(height, lease);
                continue;
            }
            if entry.source == BlockSource::Prefetch
                && !self.has_kernel_block_height_request(entry.height)
            {
                self.note_kernel_block_height_requested(entry.height);
            }
            self.deferred_heard_blocks
                .entry(entry.height)
                .or_default()
                .insert(
                    entry.block_id,
                    DeferredHeardBlock {
                        peer_id: entry.peer_id,
                        fact: entry.fact,
                        retained_bytes: entry.retained_bytes,
                        source: entry.source,
                    },
                );
        }
        self.note_deferred_changed();
    }

    fn note_deferred_changed(&mut self) {
        self.publish_deferred_metrics();
    }

    fn publish_deferred_metrics(&self) {
        let _ = self
            .metrics
            .prefetch_buffer_size
            .swap(self.deferred_heard_block_total() as f64);
        let _ = self
            .metrics
            .prefetch_buffer_bytes
            .swap(self.deferred_heard_block_total_bytes() as f64);
    }
    #[cfg(test)]
    pub fn deferred_heard_block_heights(&self) -> Vec<u64> {
        self.deferred_heard_blocks.keys().copied().collect()
    }

    #[cfg(test)]
    pub fn deferred_heard_block_count(&self) -> usize {
        self.deferred_heard_block_total_count
    }

    #[cfg(test)]
    pub fn deferred_heard_block_sources_at_height(&self, height: u64) -> Vec<BlockSource> {
        self.deferred_heard_blocks
            .get(&height)
            .map(|blocks| blocks.values().map(|block| block.source).collect())
            .unwrap_or_default()
    }

    /// Returns true if we are tracking a given block ID.
    #[allow(dead_code)]
    pub fn is_tracking_block_id(&self, block_id: Noun, space: &NounSpace) -> bool {
        let Ok(block_id_str) = tip5_hash_to_base58(block_id, space) else {
            return false;
        };
        self.block_id_to_peers.contains_key(&block_id_str)
    }

    #[allow(dead_code)]
    pub fn is_tracking_peer(&self, peer_id: PeerId) -> bool {
        self.peer_to_block_ids.contains_key(&peer_id)
    }

    //  Removes the block id from the MessageTracker maps and returns all the
    //  peers who had sent us that block.
    #[cfg(test)]
    pub fn process_bad_block_id(
        &mut self,
        block_id: Noun,
        space: &NounSpace,
    ) -> Result<Vec<PeerId>, NockAppError> {
        let block_id_str = tip5_hash_to_base58(block_id, space)?;
        Ok(self.process_bad_block_id_str(&block_id_str))
    }

    pub(crate) fn process_bad_block_id_str(&mut self, block_id_str: &str) -> Vec<PeerId> {
        let peers_to_ban = self
            .block_id_to_peers
            .get(block_id_str)
            .map(|peers| peers.iter().cloned().collect::<Vec<_>>())
            .unwrap_or_default();

        // Remove each peer that sent us this bad block
        for peer in &peers_to_ban {
            self.remove_peer(peer);
        }

        self.remove_block_id_str(block_id_str);

        peers_to_ban
    }

    pub fn record_outbound_response(
        &mut self,
        request_context: &OutboundRequestContext,
        response_bytes: usize,
        round_trip: Duration,
        failure_count: u64,
        locally_limited: bool,
    ) {
        let Some(request_count) = request_context.logical_request_count() else {
            return;
        };
        // Bandwidth is charged at the SDK response event, before async routing
        // or disconnect can change the connection's address bookkeeping.
        if request_context.prefetch_range().is_some() {
            if failure_count != 0 {
                self.record_prefetch_range_failure(request_context.peer_id, false, failure_count);
            } else if !locally_limited {
                self.record_prefetch_range_success(
                    request_context.peer_id, response_bytes, round_trip,
                );
            }
        }
        let stats = self.ensure_peer_stats(request_context.peer_id);
        stats.bytes_received = stats.bytes_received.saturating_add(response_bytes as u64);
        stats.round_trip_total_ms += round_trip.as_secs_f64() * 1_000.0;
        stats.round_trip_samples = stats.round_trip_samples.saturating_add(1);
        stats.failure_count = stats
            .failure_count
            .saturating_add(failure_count.min(request_count));
        self.refresh_peer_stats_snapshot();
    }

    pub fn record_outbound_failure(
        &mut self,
        request_context: &OutboundRequestContext,
        timeout: bool,
        failure_count: u64,
    ) {
        let Some(request_count) = request_context.logical_request_count() else {
            return;
        };
        if request_context.prefetch_range().is_some() {
            self.record_prefetch_range_failure(request_context.peer_id, timeout, failure_count);
        }
        let stats = self.ensure_peer_stats(request_context.peer_id);
        let bounded_failures = failure_count.min(request_count);
        stats.failure_count = stats.failure_count.saturating_add(bounded_failures);
        if timeout {
            stats.timeout_count = stats.timeout_count.saturating_add(bounded_failures);
        }
        self.refresh_peer_stats_snapshot();
    }

    pub fn record_block_received(&mut self, peer_id: PeerId, block_id: &str) {
        let block_id_owned = block_id.to_owned();
        if !self.block_receipts.contains_key(block_id) {
            self.block_receipt_order.push_back(block_id_owned.clone());
        }
        if !self
            .block_receipts
            .entry(block_id_owned.clone())
            .or_default()
            .insert(peer_id)
        {
            return;
        }
        self.evict_block_receipts();

        let now = Instant::now();
        let first_seen = self
            .block_first_seen_at
            .entry(block_id_owned)
            .or_insert(now);
        let propagation_ms = now.saturating_duration_since(*first_seen).as_secs_f64() * 1_000.0;

        let stats = self.ensure_peer_stats(peer_id);
        stats.blocks_received = stats.blocks_received.saturating_add(1);
        stats.block_propagation_total_ms += propagation_ms;
        stats.block_propagation_samples = stats.block_propagation_samples.saturating_add(1);
        self.refresh_peer_stats_snapshot();
    }
    pub fn record_outbound_request(
        &mut self,
        request_id: OutboundRequestId,
        mut context: OutboundRequestContext,
    ) {
        context.mark_started();
        if let Some(request_count) = context.logical_request_count() {
            let request_bytes = Self::encoded_request_bytes(&context.request);
            let stats = self.ensure_peer_stats(context.peer_id);
            stats.request_count = stats.request_count.saturating_add(request_count);
            stats.request_exchange_count = stats.request_exchange_count.saturating_add(1);
            stats.bytes_sent = stats.bytes_sent.saturating_add(request_bytes);
        }
        self.peer_to_outbound_requests
            .entry(context.peer_id)
            .or_default()
            .insert(request_id);
        for message in request_item_messages(&context.request) {
            *self
                .peer_to_outbound_request_items
                .entry(context.peer_id)
                .or_default()
                .entry(message.to_vec())
                .or_default() += 1;
        }
        // Phase 4: detect prefetch range requests at registration time so
        // the singleton-suppression and per-peer cap are maintained without
        // touching the SwarmAction layer. A request whose only item decodes
        // to `BlockRangeWithTxs` is a catch-up prefetch.
        let prefetch_range = context.prefetch_range();
        context.issued_prefetch_range = Some(prefetch_range);
        if let Some((start_height, len)) = prefetch_range {
            let peer_id = context.peer_id;
            self.outbound_requests.insert(request_id, context);
            self.register_prefetch(request_id, peer_id, start_height, len);
        } else {
            self.outbound_requests.insert(request_id, context);
        }
        self.update_req_res_inflight_metrics();
        self.refresh_peer_stats_snapshot();
    }

    pub fn outbound_request_context(
        &self,
        request_id: OutboundRequestId,
    ) -> Option<&OutboundRequestContext> {
        self.outbound_requests.get(&request_id)
    }

    pub(crate) fn current_outbound_request(
        &self,
        request_id: OutboundRequestId,
        peer_id: PeerId,
    ) -> Option<&OutboundRequestContext> {
        self.outbound_request_context(request_id)
            .filter(|context| context.peer_id == peer_id && !context.session_closed)
    }

    pub(crate) fn charge_received_response(
        &mut self,
        request_id: OutboundRequestId,
        peer_id: PeerId,
        connection_id: ConnectionId,
        receipt_endpoint: Option<SocketAddr>,
        response_bytes: usize,
    ) -> Result<Option<PrefetchBudgetObservation>, &'static str> {
        let is_prefetch = self.inflight_prefetches.contains_key(&request_id);
        let endpoint = {
            let Some(context) = self.outbound_requests.get_mut(&request_id) else {
                return Ok(None);
            };
            if context.peer_id != peer_id {
                return Err("response peer differs from issued request peer");
            }
            let selected = context
                .request_endpoints
                .iter()
                .find(|endpoint| endpoint.connection_id == connection_id)
                .copied();
            if is_prefetch && selected.is_none() {
                return Err("range response ConnectionId is absent from issued endpoint snapshot");
            }
            if context.response_received_at.is_some() {
                return Ok(None);
            }
            context.response_endpoint = selected.or_else(|| {
                if is_prefetch {
                    None
                } else {
                    receipt_endpoint.map(|endpoint| RequestEndpoint {
                        connection_id,
                        endpoint,
                    })
                }
            });
            context.response_received_at = Some(Instant::now());
            if !is_prefetch {
                return Ok(None);
            }
            selected
                .ok_or("range response has no issued endpoint")?
                .endpoint
        };
        let bucket = IpBucket::from_ip(endpoint.ip());
        let peer_window_bytes =
            self.record_prefetch_bandwidth_for_bucket(peer_id, Some(bucket), response_bytes);
        Ok(Some(PrefetchBudgetObservation {
            endpoint,
            bucket,
            peer_window_bytes,
            bucket_window_bytes: self.prefetch_bucket_window_bytes(bucket),
            peer_inflight: self.uncharged_prefetch_count(&peer_id),
        }))
    }

    pub fn remove_outbound_request(
        &mut self,
        request_id: OutboundRequestId,
    ) -> Option<OutboundRequestContext> {
        // Phase 4: clear any prefetch tracking before unwinding the rest of
        // the outbound bookkeeping so `prefetched_heights` stops covering
        // the range as soon as the request settles.
        self.clear_prefetch(request_id);
        let context = self.outbound_requests.remove(&request_id)?;
        if let Some(request_ids) = self.peer_to_outbound_requests.get_mut(&context.peer_id) {
            request_ids.remove(&request_id);
            if request_ids.is_empty() {
                self.peer_to_outbound_requests.remove(&context.peer_id);
            }
        }
        if let Some(active_items) = self
            .peer_to_outbound_request_items
            .get_mut(&context.peer_id)
        {
            for message in request_item_messages(&context.request) {
                let should_remove = match active_items.get_mut(message) {
                    Some(count) if *count <= 1 => true,
                    Some(count) => {
                        *count -= 1;
                        false
                    }
                    None => false,
                };
                if should_remove {
                    active_items.remove(message);
                }
            }
            if active_items.is_empty() {
                self.peer_to_outbound_request_items.remove(&context.peer_id);
            }
        }
        if !self.retire_disconnected_peer_session(&context.peer_id) {
            self.update_req_res_inflight_metrics();
        }
        Some(context)
    }

    pub(crate) fn retire_disconnected_peer_session(&mut self, peer: &PeerId) -> bool {
        if self.peer_connections.contains_key(peer)
            || self.peer_to_outbound_requests.contains_key(peer)
        {
            return false;
        }
        // Late consumers can recreate session metadata after the last socket
        // closes. Retire it only after their recording and retry decisions.
        self.clear_peer_session_state(peer, false);
        true
    }

    #[cfg(test)]
    pub(crate) fn request_session_metadata_count(&self) -> usize {
        self.peer_stats.len()
            + self.peer_request_health.len()
            + self.prefetch_peer_range_stats.len()
            + self.prefetch_bandwidth_window.len()
    }

    pub fn try_admit_inbound_req_res(&mut self, peer_id: PeerId, max_inflight: usize) -> bool {
        if self.req_res_inflight_for_peer(peer_id) >= max_inflight {
            return false;
        }
        *self.inbound_req_res_inflight.entry(peer_id).or_insert(0) += 1;
        self.update_req_res_inflight_metrics();
        true
    }

    pub fn release_inbound_req_res(&mut self, peer_id: PeerId) {
        let Some(inflight) = self.inbound_req_res_inflight.get_mut(&peer_id) else {
            return;
        };
        if *inflight <= 1 {
            self.inbound_req_res_inflight.remove(&peer_id);
        } else {
            *inflight -= 1;
        }
        self.update_req_res_inflight_metrics();
    }

    pub fn req_res_inflight_for_peer(&self, peer_id: PeerId) -> usize {
        let outbound = self
            .peer_to_outbound_requests
            .get(&peer_id)
            .map_or(0, BTreeSet::len);
        let inbound = self
            .inbound_req_res_inflight
            .get(&peer_id)
            .copied()
            .unwrap_or(0);
        outbound + inbound
    }

    pub fn has_active_outbound_request_item(&self, peer_id: PeerId, message: &[u8]) -> bool {
        self.peer_to_outbound_request_items
            .get(&peer_id)
            .is_some_and(|active_items| active_items.get(message).is_some_and(|count| *count > 0))
    }

    #[cfg(test)]
    pub fn is_processing_block(&self, block_id: &str) -> bool {
        self.processing_blocks.contains_key(block_id)
    }

    #[cfg(test)]
    pub fn is_processing_tx(&self, tx_id: &str) -> bool {
        self.processing_txs.contains_key(tx_id)
    }

    pub fn estimated_response_message_bytes(
        &self,
        request: &NockchainDataRequest,
        fallback_message_bytes: usize,
    ) -> (usize, &'static str) {
        self.response_size_hints
            .estimate(request, fallback_message_bytes)
    }

    pub fn record_response_message_hint(
        &mut self,
        request: &NockchainDataRequest,
        message_bytes: usize,
    ) {
        self.response_size_hints.record(request, message_bytes);
    }

    #[cfg(test)]
    pub(crate) fn assert_response_cache_bounds(&self) {
        let actual_bytes: u64 = self
            .block_cache
            .values()
            .chain(self.tx_cache.values())
            .chain(self.elders_cache.values())
            .map(NounSlab::allocated_bytes)
            .sum();
        assert_eq!(self.response_cache_bytes, actual_bytes);
        assert!(actual_bytes <= RESPONSE_CACHE_MAX_BYTES);
        assert!(
            self.block_cache.len() + self.tx_cache.len() + self.elders_cache.len()
                <= RESPONSE_CACHE_MAX_ENTRIES
        );
    }

    /// Bound cached scry responses by their actual arena allocations, not
    /// merely their serialized sizes. Eviction only causes a later scry.
    fn trim_response_caches(&mut self) {
        while self.response_cache_bytes > RESPONSE_CACHE_MAX_BYTES
            || self.block_cache.len() + self.tx_cache.len() + self.elders_cache.len()
                > RESPONSE_CACHE_MAX_ENTRIES
        {
            let removed = self
                .tx_cache
                .pop_first()
                .or_else(|| self.elders_cache.pop_first())
                .map(|(_, slab)| slab)
                .or_else(|| self.block_cache.pop_first().map(|(_, slab)| slab));
            let Some(removed) = removed else { break };
            self.response_cache_bytes = self
                .response_cache_bytes
                .saturating_sub(removed.allocated_bytes());
        }
    }

    pub(crate) fn cache_block_response(&mut self, height: u64, slab: NounSlab) {
        let bytes = slab.allocated_bytes();
        if let Some(old) = self.block_cache.remove(&height) {
            self.response_cache_bytes = self
                .response_cache_bytes
                .saturating_sub(old.allocated_bytes());
        }
        if bytes > RESPONSE_CACHE_MAX_BYTES {
            return;
        }
        self.block_cache.insert(height, slab);
        self.response_cache_bytes = self.response_cache_bytes.saturating_add(bytes);
        self.trim_response_caches();
    }

    pub(crate) fn cache_tx_response(&mut self, id: String, slab: NounSlab) {
        let bytes = slab.allocated_bytes();
        if let Some(old) = self.tx_cache.remove(&id) {
            self.response_cache_bytes = self
                .response_cache_bytes
                .saturating_sub(old.allocated_bytes());
        }
        if bytes > RESPONSE_CACHE_MAX_BYTES {
            return;
        }
        self.tx_cache.insert(id, slab);
        self.response_cache_bytes = self.response_cache_bytes.saturating_add(bytes);
        self.trim_response_caches();
    }

    pub(crate) fn cache_elders_response(&mut self, id: String, slab: NounSlab) {
        let bytes = slab.allocated_bytes();
        if let Some(old) = self.elders_cache.remove(&id) {
            self.response_cache_bytes = self
                .response_cache_bytes
                .saturating_sub(old.allocated_bytes());
        }
        if bytes > RESPONSE_CACHE_MAX_BYTES {
            return;
        }
        self.elders_cache.insert(id, slab);
        self.response_cache_bytes = self.response_cache_bytes.saturating_add(bytes);
        self.trim_response_caches();
    }

    pub(crate) fn clear_block_and_elders_responses(&mut self) {
        let removed_bytes = self
            .block_cache
            .values()
            .chain(self.elders_cache.values())
            .fold(0u64, |total, slab| {
                total.saturating_add(slab.allocated_bytes())
            });
        self.block_cache.clear();
        self.elders_cache.clear();
        self.response_cache_bytes = self.response_cache_bytes.saturating_sub(removed_bytes);
    }

    #[cfg(test)]
    pub fn outbound_request_count_for_peer(&self, peer_id: PeerId) -> usize {
        self.peer_to_outbound_requests
            .get(&peer_id)
            .map_or(0, BTreeSet::len)
    }

    #[cfg(test)]
    pub fn total_outbound_request_count(&self) -> usize {
        self.outbound_requests.len()
    }

    pub async fn check_cache(
        &mut self,
        request: NockchainDataRequest,
        metrics: &NockchainP2PMetrics,
    ) -> Result<CacheResponse, NockAppError> {
        match request {
            NockchainDataRequest::BlockByHeight(height) => {
                if height >= self.first_negative {
                    metrics.block_request_cache_negative.increment();
                    trace!("Request for block height not yet seen by cache, height = {:?}", height);
                    Ok(CacheResponse::NegativeCached)
                } else if let Some(cached_block) = self.block_cache.get(&height) {
                    trace!("found cached block request by height={:?}", height);
                    metrics.block_request_cache_hits.increment();
                    Ok(CacheResponse::Cached(cached_block.clone()))
                } else {
                    trace!("didn't find cached block request by height={:?}", height);
                    metrics.block_request_cache_misses.increment();
                    Ok(CacheResponse::NotCached)
                }
            }
            NockchainDataRequest::RawTransactionById(id, _) => {
                if let Some(cached_transaction) = self.tx_cache.get(&id) {
                    trace!("found cached transaction request by id={:?}", id);
                    metrics.tx_request_cache_hits.increment();
                    Ok(CacheResponse::Cached(cached_transaction.clone()))
                } else {
                    trace!("didn't find cached transaction request by id={:?}", id);
                    metrics.tx_request_cache_misses.increment();
                    Ok(CacheResponse::NotCached)
                }
            }
            NockchainDataRequest::EldersById(id, ..) => {
                if let Some(cached_elders) = self.elders_cache.get(&id) {
                    trace!("found cached elders request by id={:?}", id);
                    Ok(CacheResponse::Cached(cached_elders.clone()))
                } else if let Some(_cached_negative) = self.elders_negative_cache.get(&id) {
                    trace!("elders id={:?} is cached-not-known", id);
                    Ok(CacheResponse::NegativeCached)
                } else {
                    trace!("didn't find cached elders request by id={:?}", id);
                    Ok(CacheResponse::NotCached)
                }
            }
            NockchainDataRequest::BlockWithTxsByHeight(_) => {
                // Bundle responses are assembled from one kernel peek. Successful
                // assembly still populates the plain block and raw tx caches.
                Ok(CacheResponse::NotCached)
            }
            NockchainDataRequest::BlockRangeWithTxs { .. } => {
                // Range bundles are assembled per-call from a single peek over a
                // contiguous height span; no precomputed cache today.
                Ok(CacheResponse::NotCached)
            }
        }
    }
}

pub enum CacheResponse {
    Cached(NounSlab),
    NotCached,
    NegativeCached,
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
    use std::sync::LazyLock;

    use libp2p::core::transport::PortUse;
    use libp2p::core::{ConnectedPoint, Endpoint};
    use libp2p::request_response;
    use libp2p::swarm::ConnectionId;
    use nockapp::noun::slab::NounSlab;
    use nockapp::AtomExt;
    use nockvm::noun::{D, T};
    use serde_bytes::ByteBuf;

    use super::*;
    use crate::config::{LibP2PConfig, PeerExclusionConfig};
    use crate::ip_block::PeerExclusions;
    use crate::messages::{BatchRequestItem, NockchainDataRequest, NockchainResponse};
    use crate::p2p_util::{quic_socket_addr, PeerIdExt};

    pub static LIBP2P_CONFIG: LazyLock<LibP2PConfig> = LazyLock::new(LibP2PConfig::default);

    fn isolated_test_metrics() -> Arc<NockchainP2PMetrics> {
        let registry = gnort::MetricsRegistry::new(gnort::RegistryConfig::default());
        Arc::new(NockchainP2PMetrics::register(&registry).expect("Could not register metrics"))
    }

    fn fresh_outbound_request_id() -> OutboundRequestId {
        let mut behaviour: request_response::cbor::Behaviour<NockchainRequest, NockchainResponse> =
            request_response::cbor::Behaviour::new(
                [(
                    libp2p::StreamProtocol::new(LibP2PConfig::req_res_protocol_version()),
                    request_response::ProtocolSupport::Full,
                )],
                request_response::Config::default(),
            );
        behaviour.send_request(
            &PeerId::random(),
            NockchainRequest::AuthenticatedGossip {
                pow: [0; 16],
                nonce: 0,
                message: ByteBuf::from(vec![0xAB]),
            },
        )
    }

    fn dialer_endpoint(address: Multiaddr) -> ConnectedPoint {
        ConnectedPoint::Dialer {
            address,
            role_override: Endpoint::Dialer,
            port_use: PortUse::Reuse,
        }
    }

    #[test]
    fn ping_failure_counts_follow_authenticated_connection_lifecycle() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let peer = PeerId::random();
        let other = PeerId::random();
        let failing = ConnectionId::new_unchecked(501);
        let same_peer = ConnectionId::new_unchecked(502);
        let same_ip = ConnectionId::new_unchecked(503);
        let unknown = ConnectionId::new_unchecked(504);
        let address: Multiaddr = "/ip4/127.0.0.1/udp/5000/quic-v1".parse().unwrap();
        for (connection, owner) in [(failing, peer), (same_peer, peer), (same_ip, other)] {
            state.track_connection(
                connection,
                owner,
                &address,
                dialer_endpoint(address.clone()),
            );
        }
        for expected in 1..=4 {
            assert_eq!(state.ping_failed(failing, peer), Some(expected));
            assert!(state.ping_succeeded(same_peer, peer));
            assert!(state.ping_succeeded(same_ip, other));
            assert!(!state.ping_succeeded(failing, other));
            assert_eq!(state.ping_failed(failing, other), None);
        }
        assert!(state.ping_succeeded(failing, peer));
        assert_eq!(state.ping_failed(failing, peer), Some(1));
        assert_eq!(state.ping_failed(same_peer, peer), Some(1));
        assert!(!state.ping_succeeded(unknown, peer));
        assert_eq!(state.ping_failed(unknown, peer), None);
        assert_eq!(state.connections.len(), 3);

        let resolved: Multiaddr = "/ip4/127.0.0.2/udp/5000/quic-v1".parse().unwrap();
        state.update_connection_address(failing, &resolved);
        assert_eq!(state.ping_failed(failing, peer), Some(2));
        state.lost_connection(failing);
        assert!(!state.ping_succeeded(failing, peer));
        assert_eq!(state.ping_failed(failing, peer), None);
        assert_eq!(state.connections.len(), 2);
        state.track_connection(failing, other, &address, dialer_endpoint(address.clone()));
        assert_eq!(state.ping_failed(failing, peer), None);
        assert_eq!(state.ping_failed(failing, other), Some(1));
        assert_eq!(state.ping_failed(same_peer, peer), Some(2));
    }

    #[test]
    #[cfg_attr(miri, ignore)] // ibig has a memory leak so miri fails this test
    fn test_message_tracker_basic() {
        let metrics = Arc::new(
            NockchainP2PMetrics::register(gnort::global_metrics_registry())
                .expect("Could not register metrics"),
        );
        let mut tracker = P2PState::new(metrics, LIBP2P_CONFIG.seen_tx_clear_interval);
        let peer_id = PeerId::random();

        // Create a block ID as [1 2 3 4 5]
        let mut slab: NounSlab = NounSlab::new();
        let block_id_tuple = T(&mut slab, &[D(1), D(2), D(3), D(4), D(5)]);
        let space = slab.noun_space();

        // Add the block ID
        tracker
            .track_block_id_and_peer(block_id_tuple, peer_id, &space)
            .unwrap_or_else(|_| {
                panic!(
                    "Called `expect()` at {}:{} (git sha: {})",
                    file!(),
                    line!(),
                    option_env!("GIT_SHA").unwrap_or("unknown")
                )
            });

        // Get the block ID string
        let block_id_str = tip5_hash_to_base58(block_id_tuple, &space).unwrap_or_else(|_| {
            panic!(
                "Called `expect()` at {}:{} (git sha: {})",
                file!(),
                line!(),
                option_env!("GIT_SHA").unwrap_or("unknown")
            )
        });

        // Verify it was added correctly
        assert!(tracker.block_id_to_peers.contains_key(&block_id_str));
        assert!(tracker.peer_to_block_ids.contains_key(&peer_id));

        // Remove the block ID
        tracker
            .remove_block_id(block_id_tuple, &space)
            .unwrap_or_else(|_| {
                panic!(
                    "Called `expect()` at {}:{} (git sha: {})",
                    file!(),
                    line!(),
                    option_env!("GIT_SHA").unwrap_or("unknown")
                )
            });

        // Verify it was removed
        assert!(!tracker.block_id_to_peers.contains_key(&block_id_str));
        assert!(!tracker.peer_to_block_ids.contains_key(&peer_id));
    }

    #[test]
    #[cfg_attr(miri, ignore)] // ibig has a memory leak so miri fails this test
    fn test_bad_block_id() {
        let metrics = Arc::new(
            NockchainP2PMetrics::register(gnort::global_metrics_registry())
                .expect("Could not register metrics"),
        );
        let mut tracker = P2PState::new(metrics, LIBP2P_CONFIG.seen_tx_clear_interval);
        let peer_id = PeerId::random();

        // Create a block ID
        let mut slab: NounSlab = NounSlab::new();
        let block_id_tuple = T(&mut slab, &[D(1), D(2), D(3), D(4), D(5)]);
        let space = slab.noun_space();

        // Track the block ID
        tracker
            .track_block_id_and_peer(block_id_tuple, peer_id, &space)
            .unwrap_or_else(|_| {
                panic!(
                    "Called `expect()` at {}:{} (git sha: {})",
                    file!(),
                    line!(),
                    option_env!("GIT_SHA").unwrap_or("unknown")
                )
            });

        // Mark it as bad
        let peers_to_ban = tracker
            .process_bad_block_id(block_id_tuple, &space)
            .unwrap_or_else(|_| {
                panic!(
                    "Called `expect()` at {}:{} (git sha: {})",
                    file!(),
                    line!(),
                    option_env!("GIT_SHA").unwrap_or("unknown")
                )
            });

        // Verify the peer is returned for banning
        assert_eq!(peers_to_ban.len(), 1);
        assert_eq!(peers_to_ban[0], peer_id);
    }

    #[test]
    fn test_track_connection_records_first_ip_connection() {
        let metrics = Arc::new(
            NockchainP2PMetrics::register(gnort::global_metrics_registry())
                .expect("Could not register metrics"),
        );
        let mut state = P2PState::new(metrics, LIBP2P_CONFIG.seen_tx_clear_interval);
        let peer_id = PeerId::random();
        let connection_id = ConnectionId::new_unchecked(42);
        let remote_addr: Multiaddr = "/ip4/127.0.0.1/tcp/3030"
            .parse()
            .expect("valid remote addr");
        let local_addr: Multiaddr = "/ip4/0.0.0.0/tcp/3031".parse().expect("valid local addr");

        state.track_connection(
            connection_id,
            peer_id,
            &remote_addr,
            ConnectedPoint::Listener {
                local_addr,
                send_back_addr: remote_addr.clone(),
            },
        );

        let ip_info = state
            .ip_info
            .get(&IpAddr::V4(Ipv4Addr::LOCALHOST))
            .expect("expected ip info for tracked connection");

        assert!(ip_info.connections.contains(&connection_id));
    }

    #[test]
    fn inbound_peers_do_not_satisfy_outbound_recovery_health() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let addr: Multiaddr = "/ip4/203.0.113.10/udp/3006/quic-v1"
            .parse()
            .expect("valid remote address");
        let inbound_id = ConnectionId::new_unchecked(401);
        let outbound_id = ConnectionId::new_unchecked(402);
        let inbound_peer = PeerId::random();
        let outbound_peer = PeerId::random();

        state.track_connection(
            inbound_id,
            inbound_peer,
            &addr,
            ConnectedPoint::Listener {
                local_addr: "/ip4/0.0.0.0/udp/3006/quic-v1"
                    .parse()
                    .expect("valid local address"),
                send_back_addr: addr.clone(),
            },
        );
        assert_eq!(state.peer_connections.len(), 1);
        assert_eq!(state.outbound_peer_count(), 0);
        assert!(!state.has_outbound_connection_at_address(&addr));

        state.track_connection(
            outbound_id,
            outbound_peer,
            &addr,
            dialer_endpoint(addr.clone()),
        );
        assert_eq!(state.outbound_peer_count(), 1);
        assert!(state.has_outbound_connection_at_address(&addr));
        assert!(!state.has_outbound_connection_at_address(
            &"/ip4/192.0.2.1/udp/3006/quic-v1".parse().unwrap()
        ));
        state.lost_connection(outbound_id);
        assert_eq!(state.peer_connections.len(), 1);
        assert_eq!(state.outbound_peer_count(), 0);
        assert!(!state.has_outbound_connection_at_address(&addr));
    }

    #[test]
    fn test_outbound_request_context_lifecycle() {
        let metrics = Arc::new(
            NockchainP2PMetrics::register(gnort::global_metrics_registry())
                .expect("Could not register metrics"),
        );
        let mut state = P2PState::new(metrics, LIBP2P_CONFIG.seen_tx_clear_interval);
        let peer_id = PeerId::random();
        let request_id = fresh_outbound_request_id();
        let context = OutboundRequestContext::new(
            peer_id,
            NockchainRequest::AuthenticatedGossip {
                pow: [0; 16],
                nonce: 0,
                message: ByteBuf::from(vec![0x01, 0x02]),
            },
        );

        state.record_outbound_request(request_id, context);

        let stored = state
            .outbound_request_context(request_id)
            .expect("expected stored outbound request context");
        assert_eq!(stored.peer_id, peer_id);
        assert_eq!(state.outbound_request_count_for_peer(peer_id), 1);
        assert_eq!(state.total_outbound_request_count(), 1);

        let removed = state.remove_outbound_request(request_id);
        assert!(
            removed.is_some(),
            "expected outbound request context removal"
        );
        assert_eq!(state.outbound_request_count_for_peer(peer_id), 0);
        assert_eq!(state.total_outbound_request_count(), 0);
    }

    #[test]
    fn test_active_outbound_request_items_track_singletons_and_batch_items() {
        let metrics = Arc::new(
            NockchainP2PMetrics::register(gnort::global_metrics_registry())
                .expect("Could not register metrics"),
        );
        let mut state = P2PState::new(metrics, LIBP2P_CONFIG.seen_tx_clear_interval);
        let peer_id = PeerId::random();
        let mut request_id_source: request_response::cbor::Behaviour<
            NockchainRequest,
            NockchainResponse,
        > = request_response::cbor::Behaviour::new(
            [(
                libp2p::StreamProtocol::new(LibP2PConfig::req_res_protocol_version()),
                request_response::ProtocolSupport::Full,
            )],
            request_response::Config::default(),
        );
        let single_request_id = request_id_source.send_request(
            &PeerId::random(),
            NockchainRequest::AuthenticatedGossip {
                pow: [0; 16],
                nonce: 0,
                message: ByteBuf::from(vec![0xaa]),
            },
        );
        let batch_request_id = request_id_source.send_request(
            &PeerId::random(),
            NockchainRequest::AuthenticatedGossip {
                pow: [0; 16],
                nonce: 0,
                message: ByteBuf::from(vec![0xbb]),
            },
        );
        let singleton_message = vec![0x01, 0x02, 0x03];
        let batch_message_a = vec![0x0a, 0x0b];
        let batch_message_b = vec![0x0c, 0x0d];

        state.record_outbound_request(
            single_request_id,
            OutboundRequestContext::new(
                peer_id,
                NockchainRequest::BatchRequest {
                    pow: [0; 16],
                    nonce: 0,
                    items: vec![crate::messages::BatchRequestItem {
                        item_id: 0,
                        message: ByteBuf::from(singleton_message.clone()),
                    }],
                },
            ),
        );
        state.record_outbound_request(
            batch_request_id,
            OutboundRequestContext::new(
                peer_id,
                NockchainRequest::BatchRequest {
                    pow: [0; 16],
                    nonce: 0,
                    items: vec![
                        BatchRequestItem {
                            item_id: 1,
                            message: ByteBuf::from(batch_message_a.clone()),
                        },
                        BatchRequestItem {
                            item_id: 2,
                            message: ByteBuf::from(batch_message_b.clone()),
                        },
                    ],
                },
            ),
        );

        assert!(state.has_active_outbound_request_item(peer_id, &singleton_message));
        assert!(state.has_active_outbound_request_item(peer_id, &batch_message_a));
        assert!(state.has_active_outbound_request_item(peer_id, &batch_message_b));

        state.remove_outbound_request(single_request_id);
        assert!(!state.has_active_outbound_request_item(peer_id, &singleton_message));
        assert!(state.has_active_outbound_request_item(peer_id, &batch_message_a));
        assert!(state.has_active_outbound_request_item(peer_id, &batch_message_b));

        state.remove_outbound_request(batch_request_id);
        assert!(!state.has_active_outbound_request_item(peer_id, &batch_message_a));
        assert!(!state.has_active_outbound_request_item(peer_id, &batch_message_b));
    }

    #[test]
    fn test_processing_sets_gate_duplicates_and_release_on_seen_or_cancel() {
        let metrics = Arc::new(
            NockchainP2PMetrics::register(gnort::global_metrics_registry())
                .expect("Could not register metrics"),
        );
        let mut state = P2PState::new(metrics, LIBP2P_CONFIG.seen_tx_clear_interval);
        let block_id = "block-id";
        let tx_id = "tx-id";

        assert!(state.try_start_processing_block(block_id));
        assert!(state.is_processing_block(block_id));
        assert!(
            !state.try_start_processing_block(block_id),
            "duplicate block should be gated while processing"
        );
        state.finish_processing_block_seen(block_id);
        assert!(!state.is_processing_block(block_id));
        assert!(
            !state.try_start_processing_block(block_id),
            "seen block should continue gating future duplicates"
        );
        assert!(
            state.try_start_processing_block_with_seen_replay(block_id, true),
            "kernel-requested block replay should pass the seen gate"
        );
        assert!(state.is_processing_block(block_id));
        assert!(
            !state.try_start_processing_block_with_seen_replay(block_id, true),
            "active replay should gate concurrent duplicates"
        );
        state.cancel_processing_block(block_id);
        assert!(!state.is_processing_block(block_id));

        assert!(state.try_start_processing_tx(tx_id));
        assert!(state.is_processing_tx(tx_id));
        assert!(
            !state.try_start_processing_tx(tx_id),
            "duplicate tx should be gated while processing"
        );
        state.cancel_processing_tx(tx_id);
        assert!(!state.is_processing_tx(tx_id));
        assert!(
            state.try_start_processing_tx(tx_id),
            "cancelled tx processing should allow a fresh retry"
        );
    }

    #[test]
    fn rejected_pow_block_gates_fresh_delivery_and_replay() {
        let metrics = isolated_test_metrics();
        let mut state = P2PState::new(metrics, LIBP2P_CONFIG.seen_tx_clear_interval);
        let block_id = "rejected-block";

        assert!(state.try_start_processing_block(block_id));
        state.cancel_processing_block(block_id);
        state.record_rejected_pow_block(block_id);

        assert!(
            !state.try_start_processing_block(block_id),
            "a failed-PoW block must not re-enter the kernel path"
        );
        assert!(
            !state.try_start_processing_block_with_seen_replay(block_id, true),
            "the negative cache gates even kernel-requested replays"
        );
        assert!(
            !state.is_processing_block(block_id),
            "a gated block must not hold a processing claim"
        );
        assert!(
            state.try_start_processing_block("some-other-block"),
            "an unrelated block id is unaffected"
        );
    }

    #[test]
    fn rejected_pow_block_cache_is_independent_of_seen_blocks() {
        let metrics = isolated_test_metrics();
        let mut state = P2PState::new(metrics, LIBP2P_CONFIG.seen_tx_clear_interval);
        let block_id = "seen-only-block";

        state.finish_processing_block_seen(block_id);
        assert!(
            state.try_start_processing_block_with_seen_replay(block_id, true),
            "a seen (not rejected) block still replays on kernel request"
        );

        state.record_rejected_pow_block(block_id);
        assert!(
            !state.try_start_processing_block_with_seen_replay(block_id, true),
            "once rejected, the negative cache overrides the seen replay path"
        );
    }

    #[test]
    fn rejected_pow_blocks_evict_oldest_at_cap() {
        let metrics = isolated_test_metrics();
        let mut state = P2PState::new(metrics, LIBP2P_CONFIG.seen_tx_clear_interval);

        for index in 0..(REJECTED_POW_BLOCKS_CAP + 8) {
            state.record_rejected_pow_block(&format!("rejected-{index}"));
        }

        assert_eq!(state.rejected_pow_blocks.len(), REJECTED_POW_BLOCKS_CAP);
        assert!(!state.rejected_pow_blocks.contains("rejected-0"));
        assert!(state
            .rejected_pow_blocks
            .contains(&format!("rejected-{}", REJECTED_POW_BLOCKS_CAP + 7)));
    }

    #[test]
    fn elders_request_cooldown_gates_identical_requests() {
        let metrics = isolated_test_metrics();
        let mut state = P2PState::new(metrics, LIBP2P_CONFIG.seen_tx_clear_interval);
        let cooldown = Duration::from_secs(5);
        let ttl = Duration::from_secs(35);
        let start = Instant::now();
        let peer_a = PeerId::random();
        let peer_b = PeerId::random();
        let key_a = "block-a:peer-1";
        let key_b = "block-a:peer-2";

        assert!(
            state.should_send_elders_request(peer_a, key_a, start, cooldown, ttl),
            "first elders request for a key should send"
        );
        state.clear_elders_inflight(&peer_a);
        assert!(
            !state.should_send_elders_request(
                peer_a,
                key_a,
                start + Duration::from_secs(1),
                cooldown,
                ttl
            ),
            "identical elders request inside the cooldown window should be suppressed"
        );
        assert!(
            state.should_send_elders_request(peer_b, key_b, start, cooldown, ttl),
            "same block toward a different peer is a distinct key and should send"
        );
        state.clear_elders_inflight(&peer_a);
        assert!(
            state.should_send_elders_request(peer_a, key_a, start + cooldown, cooldown, ttl),
            "elders request after the cooldown elapses should send again"
        );
        state.clear_elders_inflight(&peer_a);
        assert!(
            !state.should_send_elders_request(
                peer_a,
                key_a,
                start + cooldown + Duration::from_secs(1),
                cooldown,
                ttl
            ),
            "resend should re-arm the cooldown window"
        );
    }

    /// One elders request in flight per peer, whatever block id it names.
    #[test]
    fn elders_slot_gates_distinct_block_ids_from_one_peer() {
        let metrics = isolated_test_metrics();
        let mut state = P2PState::new(metrics, LIBP2P_CONFIG.seen_tx_clear_interval);
        let cooldown = Duration::from_secs(5);
        let ttl = Duration::from_secs(35);
        let start = Instant::now();
        let peer = PeerId::random();
        let other = PeerId::random();

        assert!(
            state.should_send_elders_request(peer, "request-1:p", start, cooldown, ttl),
            "the first elders request to a peer should send"
        );
        for (i, at) in [1u64, 2, 30].iter().enumerate() {
            assert!(
                !state.should_send_elders_request(
                    peer,
                    &format!("request-{}:p", i + 2),
                    start + Duration::from_secs(*at),
                    cooldown,
                    ttl
                ),
                "a fresh block id must not buy another elders request while the peer's slot is held"
            );
        }
        assert!(
            state.should_send_elders_request(other, "request-2:q", start, cooldown, ttl),
            "the slot is per peer, so another peer is unaffected"
        );

        // The walk's next step goes out as soon as the response lands.
        state.clear_elders_inflight(&peer);
        assert!(
            state.should_send_elders_request(
                peer,
                "next-step:p",
                start + Duration::from_millis(20),
                cooldown,
                ttl
            ),
            "releasing the slot on the response must not delay the sequential walk"
        );

        // A peer that never answers frees its slot at the TTL.
        assert!(
            state.should_send_elders_request(peer, "after-ttl:p", start + ttl * 2, cooldown, ttl),
            "a silent peer must not hold its slot forever"
        );
    }

    #[test]
    fn elders_slot_is_released_when_the_peer_session_ends() {
        let metrics = isolated_test_metrics();
        let mut state = P2PState::new(metrics, LIBP2P_CONFIG.seen_tx_clear_interval);
        let peer = PeerId::random();
        assert!(state.should_send_elders_request(
            peer,
            "b:p",
            Instant::now(),
            Duration::from_secs(5),
            Duration::from_secs(35)
        ));
        assert_eq!(state.elders_inflight_len(), 1);
        state.remove_peer(&peer);
        assert_eq!(
            state.elders_inflight_len(),
            0,
            "a disconnected peer must not leave its elders slot claimed"
        );
    }

    #[test]
    fn stale_processing_claims_expire() {
        let metrics = isolated_test_metrics();
        let mut state = P2PState::new(metrics, LIBP2P_CONFIG.seen_tx_clear_interval);
        let start = Instant::now();
        let block_id = "wedged-block";
        let tx_id = "wedged-tx";

        assert!(state.try_start_processing_block_with_seen_replay_at(block_id, false, start));
        assert!(
            !state.try_start_processing_block_with_seen_replay_at(
                block_id,
                false,
                start + Duration::from_secs(1)
            ),
            "fresh claim should gate duplicates"
        );
        assert!(
            state.try_start_processing_block_with_seen_replay_at(
                block_id,
                false,
                start + PROCESSING_CLAIM_TTL + Duration::from_secs(1)
            ),
            "a leaked claim must expire so the block stays deliverable"
        );

        assert!(state.try_start_processing_tx_at(tx_id, start));
        assert!(
            !state.try_start_processing_tx_at(tx_id, start + Duration::from_secs(1)),
            "fresh tx claim should gate duplicates"
        );
        assert!(
            state.try_start_processing_tx_at(
                tx_id,
                start + PROCESSING_CLAIM_TTL + Duration::from_secs(1)
            ),
            "a leaked tx claim must expire so the tx stays deliverable"
        );

        // An expired claim on a seen item still defers to the seen cache.
        state.finish_processing_block_seen(block_id);
        assert!(
            !state.try_start_processing_block_with_seen_replay_at(
                block_id,
                false,
                start + (PROCESSING_CLAIM_TTL * 3)
            ),
            "seen blocks stay deduped after claim expiry without replay permission"
        );
    }

    #[test]
    fn test_peer_stats_snapshot_tracks_req_res_counters() {
        let metrics = Arc::new(
            NockchainP2PMetrics::register(gnort::global_metrics_registry())
                .expect("Could not register metrics"),
        );
        let peer_stats_registry = Arc::new(PeerStatsRegistry::default());
        let mut state = P2PState::with_peer_stats_registry(
            metrics,
            LIBP2P_CONFIG.seen_tx_clear_interval,
            peer_stats_registry.clone(),
        );
        let peer_id = PeerId::random();
        let connection_id = ConnectionId::new_unchecked(404);
        let remote_addr: Multiaddr = "/ip4/127.0.0.1/tcp/4040"
            .parse()
            .expect("valid remote addr");
        let local_addr: Multiaddr = "/ip4/0.0.0.0/tcp/4041".parse().expect("valid local addr");
        let request_id = fresh_outbound_request_id();
        let request_context = OutboundRequestContext::new(
            peer_id,
            NockchainRequest::BatchRequest {
                pow: [0; 16],
                nonce: 0,
                items: vec![crate::messages::BatchRequestItem {
                    item_id: 0,
                    message: ByteBuf::from(vec![0xAA; 32]),
                }],
            },
        );

        state.track_connection(
            connection_id,
            peer_id,
            &remote_addr,
            ConnectedPoint::Listener {
                local_addr,
                send_back_addr: remote_addr.clone(),
            },
        );
        state.record_outbound_request(request_id, request_context.clone());
        state.record_outbound_response(&request_context, 256, Duration::from_millis(40), 1, false);
        state.record_outbound_failure(&request_context, true, 1);
        state.record_block_received(peer_id, "block-1");
        state.record_block_received(peer_id, "block-1");

        let snapshot = peer_stats_registry.snapshot();
        let entry = snapshot
            .peers
            .iter()
            .find(|entry| entry.peer_id == peer_id.to_base58())
            .expect("expected peer stats entry");

        assert_eq!(entry.protocol_generation, PeerReqResGeneration::Gen2);
        assert_eq!(entry.request_count, 1);
        assert!(entry.bytes_sent > 0);
        assert_eq!(entry.bytes_received, 256);
        assert_eq!(entry.average_batch_size, 1.0);
        assert_eq!(entry.failure_count, 2);
        assert_eq!(entry.timeout_count, 1);
        assert_eq!(entry.blocks_received, 1);
        assert!(entry.average_round_trip_ms >= 40.0);
        assert_eq!(entry.average_block_propagation_ms, 0.0);
        assert_eq!(entry.connection_duration_seconds, 0);
    }

    #[test]
    fn test_peer_stats_snapshot_tracks_connection_duration_seconds() {
        let metrics = Arc::new(
            NockchainP2PMetrics::register(gnort::global_metrics_registry())
                .expect("Could not register metrics"),
        );
        let peer_stats_registry = Arc::new(PeerStatsRegistry::default());
        let mut state = P2PState::with_peer_stats_registry(
            metrics,
            LIBP2P_CONFIG.seen_tx_clear_interval,
            peer_stats_registry.clone(),
        );
        let peer_id = PeerId::random();
        let connection_id = ConnectionId::new_unchecked(808);
        let remote_addr: Multiaddr = "/ip4/127.0.0.1/tcp/5050"
            .parse()
            .expect("valid remote addr");
        let local_addr: Multiaddr = "/ip4/0.0.0.0/tcp/5051".parse().expect("valid local addr");

        state.track_connection(
            connection_id,
            peer_id,
            &remote_addr,
            ConnectedPoint::Listener {
                local_addr,
                send_back_addr: remote_addr.clone(),
            },
        );
        state
            .peer_stats
            .get_mut(&peer_id)
            .expect("expected peer stats accumulator")
            .connected_at = Some(Instant::now() - Duration::from_secs(12));
        state.refresh_peer_stats_snapshot();

        let snapshot = peer_stats_registry.snapshot();
        let entry = snapshot
            .peers
            .iter()
            .find(|entry| entry.peer_id == peer_id.to_base58())
            .expect("expected peer stats entry");

        assert!(entry.connection_duration_seconds >= 12);
    }

    #[test]
    fn test_peer_stats_generation_stays_unknown_during_startup_until_capability_is_observed() {
        let metrics = Arc::new(
            NockchainP2PMetrics::register(gnort::global_metrics_registry())
                .expect("Could not register metrics"),
        );
        let peer_stats_registry = Arc::new(PeerStatsRegistry::default());
        let mut state = P2PState::with_peer_stats_registry(
            metrics,
            LIBP2P_CONFIG.seen_tx_clear_interval,
            peer_stats_registry.clone(),
        );
        let peer_id = PeerId::random();
        let connection_id = ConnectionId::new_unchecked(809);
        let remote_addr: Multiaddr = "/ip4/127.0.0.1/tcp/5052"
            .parse()
            .expect("valid remote addr");
        let local_addr: Multiaddr = "/ip4/0.0.0.0/tcp/5053".parse().expect("valid local addr");
        let request_id = fresh_outbound_request_id();
        let request_context = OutboundRequestContext::new(
            peer_id,
            NockchainRequest::BatchRequest {
                pow: [0; 16],
                nonce: 0,
                items: vec![crate::messages::BatchRequestItem {
                    item_id: 0,
                    message: ByteBuf::from(vec![0xAB; 16]),
                }],
            },
        );

        state.track_connection(
            connection_id,
            peer_id,
            &remote_addr,
            ConnectedPoint::Listener {
                local_addr,
                send_back_addr: remote_addr.clone(),
            },
        );
        state.record_outbound_request(request_id, request_context.clone());
        state.record_outbound_response(&request_context, 128, Duration::from_millis(15), 0, false);

        let snapshot = peer_stats_registry.snapshot();
        let entry = snapshot
            .peers
            .iter()
            .find(|entry| entry.peer_id == peer_id.to_base58())
            .expect("expected peer stats entry");

        assert_eq!(entry.protocol_generation, PeerReqResGeneration::Gen2);
        assert_eq!(entry.request_count, 1);
        assert_eq!(entry.bytes_received, 128);
        assert!(entry.average_round_trip_ms >= 15.0);
    }

    #[test]
    fn test_peer_stats_generation_tracks_capability_not_last_request_path() {
        let metrics = Arc::new(
            NockchainP2PMetrics::register(gnort::global_metrics_registry())
                .expect("Could not register metrics"),
        );
        let peer_stats_registry = Arc::new(PeerStatsRegistry::default());
        let mut state = P2PState::with_peer_stats_registry(
            metrics,
            LIBP2P_CONFIG.seen_tx_clear_interval,
            peer_stats_registry.clone(),
        );
        let peer_id = PeerId::random();
        let connection_id = ConnectionId::new_unchecked(810);
        let remote_addr: Multiaddr = "/ip4/127.0.0.1/tcp/5054"
            .parse()
            .expect("valid remote addr");
        let local_addr: Multiaddr = "/ip4/0.0.0.0/tcp/5055".parse().expect("valid local addr");
        let request_id = fresh_outbound_request_id();

        state.track_connection(
            connection_id,
            peer_id,
            &remote_addr,
            ConnectedPoint::Listener {
                local_addr,
                send_back_addr: remote_addr.clone(),
            },
        );
        state.record_outbound_request(
            request_id,
            OutboundRequestContext::new(
                peer_id,
                NockchainRequest::BatchRequest {
                    pow: [0; 16],
                    nonce: 0,
                    items: vec![crate::messages::BatchRequestItem {
                        item_id: 0,
                        message: ByteBuf::from(vec![0xBC; 8]),
                    }],
                },
            ),
        );

        let snapshot = peer_stats_registry.snapshot();
        let entry = snapshot
            .peers
            .iter()
            .find(|entry| entry.peer_id == peer_id.to_base58())
            .expect("expected peer stats entry");
        assert_eq!(entry.protocol_generation, PeerReqResGeneration::Gen2);
        assert_eq!(entry.request_count, 1);
    }

    #[test]
    fn test_reconnecting_peer_stats_reset_generation_until_capability_reobserved() {
        let metrics = Arc::new(
            NockchainP2PMetrics::register(gnort::global_metrics_registry())
                .expect("Could not register metrics"),
        );
        let peer_stats_registry = Arc::new(PeerStatsRegistry::default());
        let mut state = P2PState::with_peer_stats_registry(
            metrics,
            LIBP2P_CONFIG.seen_tx_clear_interval,
            peer_stats_registry.clone(),
        );
        let peer_id = PeerId::random();
        let first_connection_id = ConnectionId::new_unchecked(811);
        let second_connection_id = ConnectionId::new_unchecked(812);
        let remote_addr: Multiaddr = "/ip4/127.0.0.1/tcp/5056"
            .parse()
            .expect("valid remote addr");
        let local_addr: Multiaddr = "/ip4/0.0.0.0/tcp/5057".parse().expect("valid local addr");

        state.track_connection(
            first_connection_id,
            peer_id,
            &remote_addr,
            ConnectedPoint::Listener {
                local_addr: local_addr.clone(),
                send_back_addr: remote_addr.clone(),
            },
        );
        assert_eq!(
            peer_stats_registry.snapshot().peers[0].protocol_generation,
            PeerReqResGeneration::Gen2
        );

        state.lost_connection(first_connection_id);
        assert!(peer_stats_registry
            .snapshot()
            .peers
            .iter()
            .all(|entry| entry.peer_id != peer_id.to_base58()));

        state.track_connection(
            second_connection_id,
            peer_id,
            &remote_addr,
            ConnectedPoint::Listener {
                local_addr,
                send_back_addr: remote_addr.clone(),
            },
        );

        let snapshot = peer_stats_registry.snapshot();
        let entry = snapshot
            .peers
            .iter()
            .find(|entry| entry.peer_id == peer_id.to_base58())
            .expect("expected peer stats entry after reconnect");
        assert_eq!(entry.protocol_generation, PeerReqResGeneration::Gen2);
    }

    #[test]
    fn lost_connection_retains_requests_until_sdk_terminal_event() {
        let metrics = Arc::new(
            NockchainP2PMetrics::register(gnort::global_metrics_registry())
                .expect("Could not register metrics"),
        );
        let mut state = P2PState::new(metrics, LIBP2P_CONFIG.seen_tx_clear_interval);
        let peer_id = PeerId::random();
        let connection_id = ConnectionId::new_unchecked(777);
        let remote_addr: Multiaddr = "/ip4/127.0.0.1/tcp/4040"
            .parse()
            .expect("valid remote addr");
        let local_addr: Multiaddr = "/ip4/0.0.0.0/tcp/4041".parse().expect("valid local addr");
        let request_id = fresh_outbound_request_id();

        state.track_connection(
            connection_id,
            peer_id,
            &remote_addr,
            ConnectedPoint::Listener {
                local_addr,
                send_back_addr: remote_addr.clone(),
            },
        );
        state.record_outbound_request(
            request_id,
            OutboundRequestContext::new(
                peer_id,
                NockchainRequest::BatchRequest {
                    pow: [0; 16],
                    nonce: 0,
                    items: Vec::new(),
                },
            ),
        );

        let remaining_peers = state.lost_connection(connection_id);

        assert_eq!(remaining_peers, 0);
        assert!(state.outbound_request_context(request_id).is_some());
        assert_eq!(state.outbound_request_count_for_peer(peer_id), 1);
        assert_eq!(state.total_outbound_request_count(), 1);
        state.remove_outbound_request(request_id);
        assert!(state.outbound_request_context(request_id).is_none());
        assert_eq!(state.outbound_request_count_for_peer(peer_id), 0);
        assert_eq!(state.total_outbound_request_count(), 0);
    }

    #[test]
    fn test_req_res_inflight_cap_counts_outbound_and_inbound_work() {
        let metrics = Arc::new(
            NockchainP2PMetrics::register(gnort::global_metrics_registry())
                .expect("Could not register metrics"),
        );
        let mut state = P2PState::new(metrics, LIBP2P_CONFIG.seen_tx_clear_interval);
        let peer_id = PeerId::random();
        let request_id = fresh_outbound_request_id();

        state.record_outbound_request(
            request_id,
            OutboundRequestContext::new(
                peer_id,
                NockchainRequest::BatchRequest {
                    pow: [0; 16],
                    nonce: 0,
                    items: vec![crate::messages::BatchRequestItem {
                        item_id: 0,
                        message: ByteBuf::from(vec![0x01]),
                    }],
                },
            ),
        );

        assert!(state.try_admit_inbound_req_res(peer_id, 2));
        assert_eq!(state.req_res_inflight_for_peer(peer_id), 2);
        assert!(
            !state.try_admit_inbound_req_res(peer_id, 2),
            "peer should hit the hard inflight cap"
        );

        state.release_inbound_req_res(peer_id);
        assert_eq!(state.req_res_inflight_for_peer(peer_id), 1);

        state.remove_outbound_request(request_id);
        assert_eq!(state.req_res_inflight_for_peer(peer_id), 0);
    }

    #[test]
    fn test_lost_connection_refreshes_req_res_inflight_metrics() {
        let metrics = isolated_test_metrics();
        let mut state = P2PState::new(metrics.clone(), LIBP2P_CONFIG.seen_tx_clear_interval);
        let peer_id = PeerId::random();
        let connection_id = ConnectionId::new_unchecked(778);
        let remote_addr: Multiaddr = "/ip4/127.0.0.1/tcp/5050"
            .parse()
            .expect("valid remote addr");
        let local_addr: Multiaddr = "/ip4/0.0.0.0/tcp/5051".parse().expect("valid local addr");

        state.track_connection(
            connection_id,
            peer_id,
            &remote_addr,
            ConnectedPoint::Listener {
                local_addr,
                send_back_addr: remote_addr.clone(),
            },
        );
        assert!(state.try_admit_inbound_req_res(peer_id, 2));
        assert_eq!(metrics.req_res_inflight_total.swap(0.0), 1.0);
        assert_eq!(metrics.req_res_inflight_max_per_peer.swap(0.0), 1.0);

        state.lost_connection(connection_id);

        assert_eq!(metrics.req_res_inflight_total.swap(0.0), 0.0);
        assert_eq!(metrics.req_res_inflight_max_per_peer.swap(0.0), 0.0);
    }

    #[test]
    fn test_response_message_hints_fall_back_then_track_exact_request_max() {
        let metrics = Arc::new(
            NockchainP2PMetrics::register(gnort::global_metrics_registry())
                .expect("Could not register metrics"),
        );
        let mut state = P2PState::new(metrics, LIBP2P_CONFIG.seen_tx_clear_interval);
        let request = NockchainDataRequest::BlockByHeight(42);

        assert_eq!(
            state.estimated_response_message_bytes(&request, 1_024),
            (1_024, "configured_fallback")
        );

        state.record_response_message_hint(&request, 256);
        state.record_response_message_hint(&request, 128);
        state.record_response_message_hint(&request, 512);

        assert_eq!(
            state.estimated_response_message_bytes(&request, 1_024),
            (512, "exact_request")
        );
    }

    #[test]
    fn test_bundle_response_hints_do_not_reuse_plain_block_hints() {
        let metrics = Arc::new(
            NockchainP2PMetrics::register(gnort::global_metrics_registry())
                .expect("Could not register metrics"),
        );
        let mut state = P2PState::new(metrics, LIBP2P_CONFIG.seen_tx_clear_interval);
        let block_request = NockchainDataRequest::BlockByHeight(42);
        let bundle_request = NockchainDataRequest::BlockWithTxsByHeight(42);

        state.record_response_message_hint(&block_request, 512);
        assert_eq!(
            state.estimated_response_message_bytes(&bundle_request, 2_048),
            (2_048, "configured_bundle_cap")
        );

        state.record_response_message_hint(&bundle_request, 1_500);
        state.record_response_message_hint(&bundle_request, 1_200);

        assert_eq!(
            state.estimated_response_message_bytes(&bundle_request, 2_048),
            (1_500, "exact_bundle_request")
        );
        assert_eq!(
            state.estimated_response_message_bytes(&block_request, 2_048),
            (512, "exact_request")
        );
    }

    #[test]
    fn test_range_response_hints_keep_cold_estimate_under_response_budget() {
        let metrics = Arc::new(
            NockchainP2PMetrics::register(gnort::global_metrics_registry())
                .expect("Could not register metrics"),
        );
        let state = P2PState::new(metrics, LIBP2P_CONFIG.seen_tx_clear_interval);
        let request = NockchainDataRequest::BlockRangeWithTxs {
            start_height: 42,
            len: 16,
        };

        assert_eq!(
            state.estimated_response_message_bytes(&request, 2_097_152),
            (2_031_616, "range_cold_budget_scaled")
        );
    }

    #[test]
    fn test_range_response_hints_record_per_height_bundle_estimates() {
        let metrics = Arc::new(
            NockchainP2PMetrics::register(gnort::global_metrics_registry())
                .expect("Could not register metrics"),
        );
        let mut state = P2PState::new(metrics, LIBP2P_CONFIG.seen_tx_clear_interval);
        let request = NockchainDataRequest::BlockRangeWithTxs {
            start_height: 100,
            len: 4,
        };

        state.record_response_message_hint(&request, 4_001);

        assert_eq!(
            state.estimated_response_message_bytes(
                &NockchainDataRequest::BlockWithTxsByHeight(100),
                2_048
            ),
            (1_001, "exact_bundle_request")
        );
        assert_eq!(
            state.estimated_response_message_bytes(
                &NockchainDataRequest::BlockWithTxsByHeight(103),
                2_048
            ),
            (1_001, "exact_bundle_request")
        );
        assert_eq!(
            state.estimated_response_message_bytes(
                &NockchainDataRequest::BlockWithTxsByHeight(104),
                2_048
            ),
            (1_001, "bundle_forward_tail")
        );
    }

    #[test]
    fn test_range_response_hints_cap_large_observed_windows_to_response_target() {
        let metrics = Arc::new(
            NockchainP2PMetrics::register(gnort::global_metrics_registry())
                .expect("Could not register metrics"),
        );
        let mut state = P2PState::new(metrics, LIBP2P_CONFIG.seen_tx_clear_interval);
        let observed = NockchainDataRequest::BlockRangeWithTxs {
            start_height: 100,
            len: 4,
        };
        state.record_response_message_hint(&observed, 480_000);

        let request = NockchainDataRequest::BlockRangeWithTxs {
            start_height: 104,
            len: 64,
        };
        assert_eq!(
            state.estimated_response_message_bytes(&request, 2_097_152),
            (2_031_616, "range_bundle_capped")
        );
    }

    #[test]
    fn test_response_message_hints_use_exact_request_ids_for_raw_txs() {
        let metrics = Arc::new(
            NockchainP2PMetrics::register(gnort::global_metrics_registry())
                .expect("Could not register metrics"),
        );
        let mut state = P2PState::new(metrics, LIBP2P_CONFIG.seen_tx_clear_interval);
        let tx_request =
            NockchainDataRequest::RawTransactionById(String::from("tx-id"), NounSlab::new());
        let other_tx_request =
            NockchainDataRequest::RawTransactionById(String::from("tx-id-2"), NounSlab::new());

        state.record_response_message_hint(&tx_request, 333);

        assert_eq!(
            state.estimated_response_message_bytes(&tx_request, 1_024),
            (333, "exact_request")
        );
        assert_eq!(
            state.estimated_response_message_bytes(&other_tx_request, 1_024),
            (1_024, "configured_fallback")
        );
    }

    #[test]
    fn test_response_message_hints_use_block_height_window_without_global_poisoning() {
        let metrics = Arc::new(
            NockchainP2PMetrics::register(gnort::global_metrics_registry())
                .expect("Could not register metrics"),
        );
        let mut state = P2PState::new(metrics, LIBP2P_CONFIG.seen_tx_clear_interval);
        let nearby_request = NockchainDataRequest::BlockByHeight(100);
        let far_outlier_request = NockchainDataRequest::BlockByHeight(500);
        let estimated_request = NockchainDataRequest::BlockByHeight(103);

        state.record_response_message_hint(&nearby_request, 333);
        state.record_response_message_hint(&far_outlier_request, 900);

        assert_eq!(
            state.estimated_response_message_bytes(&estimated_request, 1_024),
            (333, "block_height_window")
        );
    }

    #[test]
    fn test_response_message_hints_use_bounded_forward_tail_for_future_blocks() {
        let metrics = Arc::new(
            NockchainP2PMetrics::register(gnort::global_metrics_registry())
                .expect("Could not register metrics"),
        );
        let mut state = P2PState::new(metrics, LIBP2P_CONFIG.seen_tx_clear_interval);

        state.record_response_message_hint(&NockchainDataRequest::BlockByHeight(10), 900);

        let recent_start_height = 100;
        for offset in 0..ResponseSizeHints::BLOCK_FORWARD_SAMPLE_COUNT {
            state.record_response_message_hint(
                &NockchainDataRequest::BlockByHeight(recent_start_height + offset as u64),
                200 + offset,
            );
        }

        assert_eq!(
            state.estimated_response_message_bytes(
                &NockchainDataRequest::BlockByHeight(1_000),
                1_024
            ),
            (
                200 + ResponseSizeHints::BLOCK_FORWARD_SAMPLE_COUNT - 1,
                "block_forward_tail"
            )
        );
    }

    #[tokio::test]
    async fn test_raw_tx_cache_metrics_track_hits_and_misses() {
        let metrics = isolated_test_metrics();
        let mut state = P2PState::new(metrics.clone(), LIBP2P_CONFIG.seen_tx_clear_interval);
        let tx_id = String::from("tx-cache-id");
        let mut cached_tx = NounSlab::new();
        cached_tx.set_root(D(0));
        state.cache_tx_response(tx_id.clone(), cached_tx.clone());

        let hit = state
            .check_cache(
                NockchainDataRequest::RawTransactionById(tx_id, NounSlab::new()),
                &metrics,
            )
            .await
            .expect("tx cache hit should succeed");
        let miss = state
            .check_cache(
                NockchainDataRequest::RawTransactionById(
                    String::from("missing-tx-cache-id"),
                    NounSlab::new(),
                ),
                &metrics,
            )
            .await
            .expect("tx cache miss should succeed");

        assert!(matches!(hit, CacheResponse::Cached(_)));
        assert!(matches!(miss, CacheResponse::NotCached));
        assert_eq!(metrics.tx_request_cache_hits.fetch_add(0), 1);
        assert_eq!(metrics.tx_request_cache_misses.fetch_add(0), 1);
    }

    #[test]
    fn test_peer_id_base58_roundtrip() {
        use nockvm::noun::Atom;
        // Generate a random PeerId
        let original_peer_id = PeerId::random();
        let base58_str = original_peer_id.to_base58();
        println!("Original base58: {}", base58_str);

        // Create a NounSlab and store the base58 string as an Atom
        let mut slab: NounSlab = NounSlab::new();
        let peer_id_atom = Atom::from_value(&mut slab, base58_str.as_bytes())
            .expect("Failed to create peer ID atom");
        let space = slab.noun_space();

        // Use the from_noun method to convert back to PeerId
        let recovered_peer_id =
            PeerId::from_noun(peer_id_atom.as_noun(), &space).unwrap_or_else(|_| {
                panic!(
                    "Called `expect()` at {}:{} (git sha: {})",
                    file!(),
                    line!(),
                    option_env!("GIT_SHA").unwrap_or("unknown")
                )
            });

        // Verify round trip
        assert_eq!(original_peer_id, recovered_peer_id);
    }

    #[test]
    #[cfg_attr(miri, ignore)] // ibig has a memory leak so miri fails this test
    fn test_add_peer_if_tracking_block_id() {
        let metrics = Arc::new(
            NockchainP2PMetrics::register(gnort::global_metrics_registry())
                .expect("Could not register metrics"),
        );
        let mut tracker = P2PState::new(metrics, LIBP2P_CONFIG.seen_tx_clear_interval);
        let peer_id1 = PeerId::random();
        let peer_id2 = PeerId::random();

        // Create a block ID
        let mut slab: NounSlab = NounSlab::new();
        let block_id_tuple = T(&mut slab, &[D(1), D(2), D(3), D(4), D(5)]);
        let space = slab.noun_space();

        // First, try to add a peer to a non-existent block ID
        let result = tracker
            .add_peer_if_tracking_block_id(block_id_tuple, peer_id1, &space)
            .unwrap_or_else(|_| {
                panic!(
                    "Called `expect()` at {}:{} (git sha: {})",
                    file!(),
                    line!(),
                    option_env!("GIT_SHA").unwrap_or("unknown")
                )
            });
        assert!(!result); // Should return false since block ID doesn't exist

        // Now track the block ID with peer1
        tracker
            .track_block_id_and_peer(block_id_tuple, peer_id1, &space)
            .unwrap_or_else(|_| {
                panic!(
                    "Called `expect()` at {}:{} (git sha: {})",
                    file!(),
                    line!(),
                    option_env!("GIT_SHA").unwrap_or("unknown")
                )
            });

        // Add peer2 to the existing block ID
        let result = tracker
            .add_peer_if_tracking_block_id(block_id_tuple, peer_id2, &space)
            .unwrap_or_else(|_| {
                panic!(
                    "Called `expect()` at {}:{} (git sha: {})",
                    file!(),
                    line!(),
                    option_env!("GIT_SHA").unwrap_or("unknown")
                )
            });
        assert!(result); // Should return true since block ID exists

        // Verify both peers are associated with the block ID
        let peers = tracker.get_peers_for_block_id(block_id_tuple, &space);
        assert_eq!(peers.len(), 2);
        assert!(peers.contains(&peer_id1));
        assert!(peers.contains(&peer_id2));
    }

    #[test]
    #[cfg_attr(miri, ignore)] // ibig has a memory leak so miri fails this test
    fn test_add_peer_if_tracking_block_id_then_remove() {
        let metrics = Arc::new(
            NockchainP2PMetrics::register(gnort::global_metrics_registry())
                .expect("Could not register metrics"),
        );
        let mut tracker = P2PState::new(metrics, LIBP2P_CONFIG.seen_tx_clear_interval);
        let peer_id1 = PeerId::random();
        let peer_id2 = PeerId::random();

        // Create a block ID
        let mut slab: NounSlab = NounSlab::new();
        let block_id_tuple = T(&mut slab, &[D(1), D(2), D(3), D(4), D(5)]);
        let space = slab.noun_space();
        let block_id_str = tip5_hash_to_base58(block_id_tuple, &space).unwrap_or_else(|_| {
            panic!(
                "Called `expect()` at {}:{} (git sha: {})",
                file!(),
                line!(),
                option_env!("GIT_SHA").unwrap_or("unknown")
            )
        });

        // Track the block ID with peer1
        tracker
            .track_block_id_and_peer(block_id_tuple, peer_id1, &space)
            .unwrap_or_else(|_| {
                panic!(
                    "Called `expect()` at {}:{} (git sha: {})",
                    file!(),
                    line!(),
                    option_env!("GIT_SHA").unwrap_or("unknown")
                )
            });

        // Add peer2 to the existing block ID
        let result = tracker
            .add_peer_if_tracking_block_id(block_id_tuple, peer_id2, &space)
            .unwrap_or_else(|_| {
                panic!(
                    "Called `expect()` at {}:{} (git sha: {})",
                    file!(),
                    line!(),
                    option_env!("GIT_SHA").unwrap_or("unknown")
                )
            });
        assert!(result); // Should return true since block ID exists

        // Verify both peers are associated with the block ID
        let peers = tracker.get_peers_for_block_id(block_id_tuple, &space);
        assert_eq!(peers.len(), 2);
        assert!(peers.contains(&peer_id1));
        assert!(peers.contains(&peer_id2));

        // Now remove the block ID
        tracker
            .remove_block_id(block_id_tuple, &space)
            .unwrap_or_else(|_| {
                panic!(
                    "Called `expect()` at {}:{} (git sha: {})",
                    file!(),
                    line!(),
                    option_env!("GIT_SHA").unwrap_or("unknown")
                )
            });

        // Verify the block ID is no longer tracked
        let peers_after_removal = tracker.get_peers_for_block_id(block_id_tuple, &space);
        assert_eq!(peers_after_removal.len(), 0);

        // Verify the block ID is removed from block_id_to_peers
        assert!(!tracker.block_id_to_peers.contains_key(&block_id_str));

        // Verify the peers either don't exist in the map anymore or don't have this block ID
        // For peer_id1
        if let Some(block_ids) = tracker.peer_to_block_ids.get(&peer_id1) {
            assert!(!block_ids.contains(&block_id_str));
        }
        // For peer_id2
        if let Some(block_ids) = tracker.peer_to_block_ids.get(&peer_id2) {
            assert!(!block_ids.contains(&block_id_str));
        }
    }

    #[test]
    #[cfg_attr(miri, ignore)] // ibig has a memory leak so miri fails this test
    fn test_process_bad_block_id_removes_peers() {
        let metrics = Arc::new(
            NockchainP2PMetrics::register(gnort::global_metrics_registry())
                .expect("Could not register metrics"),
        );
        let mut tracker = P2PState::new(metrics, LIBP2P_CONFIG.seen_tx_clear_interval);
        let peer_id1 = PeerId::random();
        let peer_id2 = PeerId::random();

        // Create a block ID
        let mut slab: NounSlab = NounSlab::new();
        let block_id_tuple = T(&mut slab, &[D(1), D(2), D(3), D(4), D(5)]);

        // Create another block ID that both peers will share
        let other_block_id = T(&mut slab, &[D(6), D(7), D(8), D(9), D(10)]);
        let space = slab.noun_space();
        // Track both block IDs with both peers
        tracker
            .track_block_id_and_peer(block_id_tuple, peer_id1, &space)
            .unwrap_or_else(|_| {
                panic!(
                    "Called `expect()` at {}:{} (git sha: {})",
                    file!(),
                    line!(),
                    option_env!("GIT_SHA").unwrap_or("unknown")
                )
            });
        tracker
            .add_peer_if_tracking_block_id(block_id_tuple, peer_id2, &space)
            .unwrap_or_else(|_| {
                panic!(
                    "Called `expect()` at {}:{} (git sha: {})",
                    file!(),
                    line!(),
                    option_env!("GIT_SHA").unwrap_or("unknown")
                )
            });
        tracker
            .track_block_id_and_peer(other_block_id, peer_id1, &space)
            .unwrap_or_else(|_| {
                panic!(
                    "Called `expect()` at {}:{} (git sha: {})",
                    file!(),
                    line!(),
                    option_env!("GIT_SHA").unwrap_or("unknown")
                )
            });
        tracker
            .add_peer_if_tracking_block_id(other_block_id, peer_id2, &space)
            .unwrap_or_else(|_| {
                panic!(
                    "Called `expect()` at {}:{} (git sha: {})",
                    file!(),
                    line!(),
                    option_env!("GIT_SHA").unwrap_or("unknown")
                )
            });

        // Verify both peers are tracked
        assert!(tracker.is_tracking_peer(peer_id1));
        assert!(tracker.is_tracking_peer(peer_id2));

        // Process the bad block ID
        let banned_peers = tracker
            .process_bad_block_id(block_id_tuple, &space)
            .unwrap_or_else(|_| {
                panic!(
                    "Called `expect()` at {}:{} (git sha: {})",
                    file!(),
                    line!(),
                    option_env!("GIT_SHA").unwrap_or("unknown")
                )
            });

        // Verify both peers were returned for banning
        assert_eq!(banned_peers.len(), 2);
        assert!(banned_peers.contains(&peer_id1));
        assert!(banned_peers.contains(&peer_id2));

        // Verify both peers are no longer tracked
        assert!(!tracker.is_tracking_peer(peer_id1));
        assert!(!tracker.is_tracking_peer(peer_id2));

        // Verify the other block ID is also no longer tracked
        // (since we removed the peers entirely)
        assert!(!tracker.is_tracking_block_id(other_block_id, &space));
    }

    #[test]
    fn select_request_peers_skips_cooled_peer_when_healthy_peer_exists() {
        let metrics = Arc::new(
            NockchainP2PMetrics::register(gnort::global_metrics_registry())
                .expect("Could not register metrics"),
        );
        let tracker = P2PState::new(metrics, LIBP2P_CONFIG.seen_tx_clear_interval);
        let exclusions = PeerExclusions::new(PeerExclusionConfig {
            request_peer_cooldown_secs: 60,
            ..PeerExclusionConfig::default()
        });
        let cooled_peer = PeerId::random();
        let healthy_peer = PeerId::random();

        assert!(exclusions.record_peer_request_failure(cooled_peer));

        let selected = tracker.select_request_peers_with_preferences(
            vec![cooled_peer, healthy_peer],
            10,
            &exclusions,
            false,
            &[],
        );

        assert_eq!(selected, vec![healthy_peer]);
    }

    #[test]
    fn select_request_peers_falls_back_when_every_peer_is_cooled() {
        let metrics = Arc::new(
            NockchainP2PMetrics::register(gnort::global_metrics_registry())
                .expect("Could not register metrics"),
        );
        let tracker = P2PState::new(metrics, LIBP2P_CONFIG.seen_tx_clear_interval);
        let exclusions = PeerExclusions::new(PeerExclusionConfig {
            request_peer_cooldown_secs: 60,
            ..PeerExclusionConfig::default()
        });
        let left = PeerId::random();
        let right = PeerId::random();

        assert!(exclusions.record_peer_request_failure(left));
        assert!(exclusions.record_peer_request_failure(right));

        let selected = tracker.select_request_peers_with_preferences(
            vec![left, right],
            10,
            &exclusions,
            false,
            &[],
        );

        assert_eq!(selected.len(), 2);
        assert!(selected.contains(&left));
        assert!(selected.contains(&right));
    }

    #[test]
    fn select_request_peers_drops_peer_with_only_excluded_ips() {
        let metrics = Arc::new(
            NockchainP2PMetrics::register(gnort::global_metrics_registry())
                .expect("Could not register metrics"),
        );
        let mut tracker = P2PState::new(metrics, LIBP2P_CONFIG.seen_tx_clear_interval);
        let exclusions = PeerExclusions::new(PeerExclusionConfig {
            wrong_peer_id_ip_threshold: 1,
            ..PeerExclusionConfig::default()
        });
        let excluded_peer = PeerId::random();
        let healthy_peer = PeerId::random();
        let excluded_addr = "/ip4/15.235.216.78/udp/3602/quic-v1"
            .parse::<Multiaddr>()
            .expect("valid multiaddr");
        let healthy_addr = "/ip4/203.0.113.9/udp/3006/quic-v1"
            .parse::<Multiaddr>()
            .expect("valid multiaddr");

        tracker
            .peer_connections
            .entry(excluded_peer)
            .or_default()
            .insert(ConnectionId::new_unchecked(1), excluded_addr.clone());
        tracker
            .peer_connections
            .entry(healthy_peer)
            .or_default()
            .insert(ConnectionId::new_unchecked(2), healthy_addr);

        let outcome =
            exclusions.record_wrong_peer_id(&excluded_addr, Some(excluded_peer), PeerId::random());
        assert!(outcome.ip_exclusion.is_some());

        let selected = tracker.select_request_peers_with_preferences(
            vec![excluded_peer, healthy_peer],
            10,
            &exclusions,
            false,
            &[],
        );

        assert_eq!(selected, vec![healthy_peer]);
    }

    #[test]
    fn select_request_peers_keeps_peer_with_a_clean_connection() {
        let metrics = Arc::new(
            NockchainP2PMetrics::register(gnort::global_metrics_registry())
                .expect("Could not register metrics"),
        );
        let mut tracker = P2PState::new(metrics, LIBP2P_CONFIG.seen_tx_clear_interval);
        let exclusions = PeerExclusions::new(PeerExclusionConfig {
            wrong_peer_id_ip_threshold: 1,
            ..PeerExclusionConfig::default()
        });
        let peer = PeerId::random();
        let excluded_addr = "/ip4/15.235.216.78/udp/3602/quic-v1"
            .parse::<Multiaddr>()
            .expect("valid multiaddr");
        let clean_addr = "/ip4/203.0.113.9/udp/3006/quic-v1"
            .parse::<Multiaddr>()
            .expect("valid multiaddr");

        tracker
            .peer_connections
            .entry(peer)
            .or_default()
            .insert(ConnectionId::new_unchecked(1), excluded_addr.clone());
        tracker
            .peer_connections
            .entry(peer)
            .or_default()
            .insert(ConnectionId::new_unchecked(2), clean_addr);

        let outcome = exclusions.record_wrong_peer_id(&excluded_addr, Some(peer), PeerId::random());
        assert!(outcome.ip_exclusion.is_some());

        let selected =
            tracker.select_request_peers_with_preferences(vec![peer], 10, &exclusions, false, &[]);

        assert_eq!(selected, vec![peer]);
    }

    #[test]
    fn request_success_clears_request_cooldown() {
        let exclusions = PeerExclusions::new(PeerExclusionConfig {
            request_peer_cooldown_secs: 60,
            ..PeerExclusionConfig::default()
        });
        let peer = PeerId::random();

        assert!(exclusions.record_peer_request_failure(peer));
        assert!(exclusions.is_peer_request_cooled_down(&peer));

        exclusions.record_peer_request_success(&peer);

        assert!(!exclusions.is_peer_request_cooled_down(&peer));
    }

    #[test]
    fn test_fail2ban_logging() {
        let peer_id: PeerId = libp2p::PeerId::from_bytes(&[0; 2]).unwrap();
        assert_eq!("11", peer_id.to_base58());
        let ipv4_addr = Ipv4Addr::new(192, 168, 1, 1);
        let ipv6_addr = Ipv6Addr::new(0x2001, 0x0db8, 0x0db8, 0x0db8, 0x0db8, 0x0db8, 0x0db8, 0x1);
        // Check the display representation of the IP addresses
        let ipv4_display = format!("{}", ipv4_addr);
        let ipv6_display = format!("{}", ipv6_addr);
        assert_eq!(ipv4_display, "192.168.1.1");
        assert_eq!(ipv6_display, "2001:db8:db8:db8:db8:db8:db8:1");
    }

    fn dummy_heard_block_fact() -> NockchainFact {
        let mut slab: NounSlab = NounSlab::new();
        let inner = T(&mut slab, &[D(1), D(2)]);
        slab.set_root(inner);
        NockchainFact::HeardBlock(String::from("dummy"), slab)
    }

    #[test]
    #[ignore = "release timing probe for retained prefetches"]
    fn deferred_retained_scan_latency() {
        for count in [1, 32, 128] {
            let mut state = P2PState::new(isolated_test_metrics(), 100);
            state.first_negative = count;
            for height in 1..=count {
                assert!(state.defer_heard_block_with_source(
                    PeerId::random(),
                    height,
                    height.to_string(),
                    dummy_heard_block_fact(),
                    BlockSource::Prefetch,
                ));
            }
            let bytes = state.deferred_heard_block_total_bytes();
            let start = Instant::now();
            for _ in 0..1000 {
                assert!(
                    std::hint::black_box(state.take_ready_deferred_heard_block_entries())
                        .is_empty()
                );
            }
            let elapsed_ns = start.elapsed().as_nanos();
            assert_eq!(state.deferred_heard_block_total() as u64, count);
            assert_eq!(state.deferred_heard_block_total_bytes(), bytes);
            println!("parked={count} ns_per_scan={}", elapsed_ns / 1000);
        }
    }

    #[test]
    fn late_deferred_cleanup_cannot_cancel_a_replacement_block_claim() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let now = Instant::now();
        assert!(state.try_start_processing_block_with_seen_replay_at("a", false, now));
        let old = state.processing_block_claim("a").unwrap();
        state.finish_processing_block_seen("a");
        assert!(state.try_start_processing_block_with_seen_replay_at("a", true, now));
        let current = state.processing_block_claim("a").unwrap();
        state.cancel_processing_block_claim("a", old);
        assert!(!state.try_start_processing_block_with_seen_replay_at("a", true, now));
        state.cancel_processing_block_claim("a", current);
        assert!(state.try_start_processing_block_with_seen_replay_at("a", true, now));
    }

    #[test]
    fn retained_future_gossip_hint_requires_current_frontier_and_pending_gossip() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let peer = PeerId::random();
        state.first_negative = 3;
        assert_eq!(state.retained_future_gossip_height(3), None);
        assert!(state.defer_heard_block_with_source(
            peer,
            30,
            String::from("prefetch-30"),
            dummy_heard_block_fact(),
            BlockSource::Prefetch,
        ));
        assert_eq!(state.retained_future_gossip_height(3), None);
        assert!(state.defer_heard_block(
            peer,
            24,
            String::from("gossip-24"),
            dummy_heard_block_fact(),
        ));
        assert_eq!(state.retained_future_gossip_height(3), Some(24));
        assert_eq!(state.retained_future_gossip_height(2), None);
        assert_eq!(state.retained_future_gossip_height(4), None);
        assert!(!state.has_kernel_block_height_request(24));
        assert!(!state.has_ready_deferred_heard_blocks());
        state.first_negative = 0;
        assert_eq!(state.retained_future_gossip_height(0), None);
        state.first_negative = 24;
        assert_eq!(state.retained_future_gossip_height(24), None);
        let drained = state.take_ready_deferred_heard_block_entries();
        assert_eq!(drained.len(), 1);
        // Even if the frontier moves back, a drained lease is not a hint.
        state.first_negative = 3;
        assert_eq!(state.retained_future_gossip_height(3), None);
        for entry in drained {
            state.complete_deferred_heard_block_entry(&entry);
        }
    }

    #[test]
    fn retained_future_gossip_hint_forgets_invalidated_and_evicted_entries() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let peer = PeerId::random();
        state.first_negative = 3;
        assert!(state.defer_heard_block(
            peer,
            24,
            String::from("gossip-24"),
            dummy_heard_block_fact(),
        ));
        assert!(state.defer_heard_block(
            peer,
            10,
            String::from("gossip-10"),
            dummy_heard_block_fact(),
        ));
        assert_eq!(state.retained_future_gossip_height(3), Some(24));
        assert!(state.invalidate_deferred_block_id("gossip-24"));
        assert_eq!(state.retained_future_gossip_height(3), Some(10));
        state.set_deferred_heard_block_byte_caps(0, 0);
        assert_eq!(state.retained_future_gossip_height(3), None);
        assert!(!state.defer_heard_block(
            peer,
            u64::MAX,
            String::from("rejected"),
            dummy_heard_block_fact(),
        ));
        assert_eq!(state.retained_future_gossip_height(3), None);
    }

    #[test]
    fn has_deferred_block_at_height_reflects_buffer_contents() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let peer_id = PeerId::random();

        assert!(!state.has_deferred_block_at_height(50));

        state.defer_heard_block(
            peer_id,
            50,
            String::from("block-50"),
            dummy_heard_block_fact(),
        );
        assert!(state.has_deferred_block_at_height(50));
        assert!(!state.has_deferred_block_at_height(51));

        state.defer_heard_block_with_source(
            peer_id,
            51,
            String::from("block-51"),
            dummy_heard_block_fact(),
            BlockSource::Prefetch,
        );
        assert!(state.has_deferred_block_at_height(51));
        assert_eq!(state.deferred_heard_block_total(), 2);

        // Drain everything by advancing frontier.
        state.first_negative = 100;
        for entry in state.take_ready_deferred_heard_block_entries() {
            state.complete_deferred_heard_block_entry(&entry);
        }
        assert!(!state.has_deferred_block_at_height(50));
        assert!(
            state.has_deferred_block_at_height(51),
            "prefetched blocks wait for matching kernel demand"
        );
        assert_eq!(state.deferred_heard_block_total(), 1);

        state.note_kernel_block_height_requested(51);
        for entry in state.take_ready_deferred_heard_block_entries() {
            state.complete_deferred_heard_block_entry(&entry);
        }
        assert!(!state.has_deferred_block_at_height(51));
        assert_eq!(state.deferred_heard_block_total(), 0);
    }

    #[test]
    fn mixed_deferred_height_keeps_unrequested_prefetch_until_kernel_demand() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let peer = PeerId::random();
        state.first_negative = 11;
        for (id, source) in [
            ("a", BlockSource::Gossip),
            ("b", BlockSource::Prefetch),
            ("c", BlockSource::Gossip),
        ] {
            assert!(state.defer_heard_block_with_source(
                peer,
                11,
                id.into(),
                dummy_heard_block_fact(),
                source,
            ));
        }
        let bytes = state.deferred_heard_block_total_bytes();
        let ready = state.take_ready_deferred_heard_block_entries();
        assert_eq!(
            ready
                .iter()
                .map(|entry| entry.block_id.as_str())
                .collect::<Vec<_>>(),
            ["a", "c"]
        );
        assert!(state.take_ready_deferred_heard_block_entries().is_empty());
        assert_eq!(state.deferred_heard_block_total_bytes(), bytes);
        for entry in &ready {
            state.complete_deferred_heard_block_entry(entry);
        }
        assert_eq!(state.deferred_heard_block_total(), 1);
        state.note_kernel_block_height_requested(11);
        let final_batch = state.take_ready_deferred_heard_block_entries();
        assert_eq!(final_batch.len(), 1);
        assert_eq!(final_batch[0].block_id, "b");
        state.complete_deferred_heard_block_entry(&final_batch[0]);
        assert_eq!(state.deferred_heard_block_total_bytes(), 0);
    }

    #[test]
    fn prefetched_deferred_blocks_require_kernel_height_request_to_flush() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let peer_id = PeerId::random();
        state.first_negative = 11;
        state.defer_heard_block_with_source(
            peer_id,
            11,
            String::from("prefetch-11"),
            dummy_heard_block_fact(),
            BlockSource::Prefetch,
        );

        assert!(!state.has_ready_deferred_heard_blocks());
        assert!(!state.has_ready_deferred_block_at_height(11));
        assert!(
            state.take_ready_deferred_heard_block_entries().is_empty(),
            "frontier progress alone must not flush prefetched blocks"
        );
        assert!(state.has_deferred_block_at_height(11));

        state.note_kernel_block_height_requested(11);
        assert!(state.has_ready_deferred_heard_blocks());
        assert!(state.has_ready_deferred_block_at_height(11));
        let ready = state.take_ready_deferred_heard_block_entries();
        assert_eq!(ready.len(), 1);
        for entry in &ready {
            state.complete_deferred_heard_block_entry(entry);
        }
        assert!(!state.has_deferred_block_at_height(11));
        assert!(!state.has_kernel_block_height_request(11));
    }

    #[test]
    fn gossip_deferred_blocks_keep_frontier_driven_flush_behavior() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let peer_id = PeerId::random();
        state.first_negative = 11;
        state.defer_heard_block(
            peer_id,
            11,
            String::from("gossip-11"),
            dummy_heard_block_fact(),
        );

        assert!(state.has_ready_deferred_heard_blocks());
        assert!(state.has_ready_deferred_block_at_height(11));
        let ready = state.take_ready_deferred_heard_block_entries();
        assert_eq!(ready.len(), 1);
        for entry in &ready {
            state.complete_deferred_heard_block_entry(entry);
        }
        assert!(!state.has_deferred_block_at_height(11));
    }

    #[test]
    fn accepted_digest_retires_only_its_own_deferred_copy() {
        for leased in [false, true] {
            let mut state = P2PState::new(isolated_test_metrics(), 100);
            state.first_negative = 11;
            state.note_kernel_block_height_requested(11);
            let peer = PeerId::random();
            for id in ["winner", "fork"] {
                assert!(state.defer_heard_block_with_source(
                    peer,
                    11,
                    id.into(),
                    dummy_heard_block_fact(),
                    BlockSource::Prefetch,
                ));
            }
            let bytes = state.deferred_heard_block_total_bytes();
            let active = leased.then(|| state.take_ready_deferred_heard_block_entries());
            state.finish_processing_block_seen("winner");
            state.record_accepted_chain_progress("winner", 11);
            assert!(state.advance_seen_frontier(11));
            assert!(state.has_kernel_block_height_request(11));
            if let Some(active) = active {
                assert_eq!(state.deferred_heard_block_total_bytes(), bytes);
                assert!(!state.has_deferred_heard_block_lease(11, "winner"));
                assert!(state.has_deferred_heard_block_lease(11, "fork"));
                // Cancellation must not resurrect the already accepted copy.
                state.requeue_deferred_heard_block_entries(active);
            }
            let ready = state.take_ready_deferred_heard_block_entries();
            assert_eq!(ready.len(), 1);
            assert_eq!(ready[0].block_id, "fork");
            state.complete_deferred_heard_block_entry(&ready[0]);
            assert_eq!(state.deferred_heard_block_total_bytes(), 0);
            assert!(!state.has_kernel_block_height_request(11));
        }
    }

    #[test]
    fn completed_deferred_lease_preserves_renewed_height_demand() {
        for accepted in [false, true] {
            let mut state = P2PState::new(isolated_test_metrics(), 100);
            state.first_negative = 11;
            state.note_kernel_block_height_requested(11);
            let peer = PeerId::random();
            assert!(state.defer_heard_block_with_source(
                peer,
                11,
                "old".into(),
                dummy_heard_block_fact(),
                BlockSource::Prefetch,
            ));
            let old = state.take_ready_deferred_heard_block_entries();
            if accepted {
                state.finish_processing_block_seen("old");
                state.record_accepted_chain_progress("old", 11);
                assert!(state.advance_seen_frontier(11));
                assert!(!state.has_kernel_block_height_request(11));
            }
            state.note_kernel_block_height_requested(11);
            state.complete_deferred_heard_block_entry(&old[0]);
            assert_eq!(state.deferred_heard_block_total_bytes(), 0);
            assert!(state.defer_heard_block_with_source(
                peer,
                11,
                "new".into(),
                dummy_heard_block_fact(),
                BlockSource::Prefetch,
            ));
            let renewed = state.take_ready_deferred_heard_block_entries();
            assert_eq!(renewed.len(), 1);
            assert_eq!(renewed[0].block_id, "new");
            state.complete_deferred_heard_block_entry(&renewed[0]);
            assert!(!state.has_kernel_block_height_request(11));
        }
    }

    #[test]
    fn deferred_flush_leases_preserve_capacity_provenance_and_requested_tail() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let peer = PeerId::random();
        state.first_negative = 11;
        state.note_kernel_block_height_requested(11);
        assert!(state.defer_heard_block_with_source(
            peer,
            11,
            "a".into(),
            dummy_heard_block_fact(),
            BlockSource::Prefetch
        ));
        assert!(state.defer_heard_block_with_source(
            peer,
            11,
            "b".into(),
            dummy_heard_block_fact(),
            BlockSource::Gossip
        ));
        let bytes = state.deferred_heard_block_total_bytes();
        let mut leased = state.take_ready_deferred_heard_block_entries();
        assert_eq!(leased.len(), 2);
        assert_eq!(state.deferred_heard_block_total(), 2);
        assert_eq!(state.deferred_heard_block_total_bytes(), bytes);
        assert!(!state.defer_heard_block(peer, 11, "a".into(), dummy_heard_block_fact()));
        let completed = leased.pop().unwrap();
        state.complete_deferred_heard_block_entry(&completed);
        state.requeue_deferred_heard_block_entries(leased);
        assert_eq!(state.deferred_heard_block_total(), 1);
        assert!(state.has_kernel_block_height_request(11));
        let retry = state.take_ready_deferred_heard_block_entries();
        assert_eq!(retry.len(), 1);
        assert_eq!(retry[0].source, BlockSource::Prefetch);
        state.complete_deferred_heard_block_entry(&retry[0]);
        assert_eq!(state.deferred_heard_block_total(), 0);
        assert_eq!(state.deferred_heard_block_total_bytes(), 0);
        assert!(!state.has_kernel_block_height_request(11));
    }

    #[test]
    fn leased_deferred_entries_keep_their_capacity_during_concurrent_admission() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let peer = PeerId::random();
        state.first_negative = 11;
        assert!(state.defer_heard_block(peer, 11, "leased".into(), dummy_heard_block_fact()));
        let bytes = state.deferred_heard_block_total_bytes();
        state.set_deferred_heard_block_byte_caps(bytes, bytes);
        let leased = state.take_ready_deferred_heard_block_entries();
        assert!(!state.defer_heard_block(
            PeerId::random(),
            12,
            "new".into(),
            dummy_heard_block_fact()
        ));
        assert_eq!(state.deferred_heard_block_total_bytes(), bytes);
        assert_eq!(state.deferred_heard_block_total(), 1);
        state.requeue_deferred_heard_block_entries(leased);
        assert!(state.has_deferred_block_at_height(11));
        assert_eq!(state.deferred_heard_block_total_bytes(), bytes);
    }

    #[test]
    fn invalidated_deferred_leases_keep_capacity_until_retirement() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let peer = PeerId::random();
        state.first_negative = 11;
        state.note_kernel_block_height_requested(11);
        assert!(state.defer_heard_block_with_source(
            peer,
            11,
            "leased".into(),
            dummy_heard_block_fact(),
            BlockSource::Prefetch
        ));
        let bytes = state.deferred_heard_block_total_bytes();
        let leased = state.take_ready_deferred_heard_block_entries();
        assert!(state.has_deferred_heard_block_lease(11, "leased"));
        assert!(state.invalidate_deferred_block_id("leased"));
        assert!(!state.has_deferred_heard_block_lease(11, "leased"));
        assert_eq!(state.deferred_heard_block_total(), 1);
        assert_eq!(state.deferred_heard_block_total_bytes(), bytes);
        assert!(state.has_kernel_block_height_request(11));
        assert!(!state.invalidate_deferred_block_id("leased"));
        state.requeue_deferred_heard_block_entries(leased);
        assert!(!state.has_deferred_block_at_height(11));
        assert!(!state.has_kernel_block_height_request(11));
        assert_eq!(state.deferred_heard_block_total(), 0);
        assert_eq!(state.deferred_heard_block_total_bytes(), 0);
    }

    #[test]
    fn supplier_cleanup_tombstones_leases_without_resurrecting_them() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let peer = PeerId::random();
        let other = PeerId::random();
        state.first_negative = 11;
        assert!(state.defer_heard_block(peer, 11, "discarded".into(), dummy_heard_block_fact()));
        assert!(state.defer_heard_block(other, 11, "retained".into(), dummy_heard_block_fact()));
        let leased = state.take_ready_deferred_heard_block_entries();
        let bytes = state.deferred_heard_block_total_bytes();
        state.remove_peer(&peer);
        assert!(!state.has_deferred_heard_block_lease(11, "discarded"));
        assert!(state.has_deferred_heard_block_lease(11, "retained"));
        assert_eq!(state.deferred_heard_block_total(), 2);
        assert_eq!(state.deferred_heard_block_total_bytes(), bytes);
        assert!(!state.defer_heard_block(peer, 11, "discarded".into(), dummy_heard_block_fact()));
        state.requeue_deferred_heard_block_entries(leased);
        assert_eq!(state.deferred_heard_block_total(), 1);
        assert!(!state.deferred_heard_block_count_by_peer.contains_key(&peer));
        assert_eq!(
            state.deferred_heard_block_count_by_peer.get(&other),
            Some(&1)
        );
        let retry = state.take_ready_deferred_heard_block_entries();
        assert_eq!(retry.len(), 1);
        assert_eq!(retry[0].block_id, "retained");
        state.complete_deferred_heard_block_entry(&retry[0]);
        assert_eq!(state.deferred_heard_block_total(), 0);
    }

    #[test]
    fn non_range_capable_peers_memo_works_independently_of_bundle_memo() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let peer_a = PeerId::random();
        let peer_b = PeerId::random();
        assert!(!state.is_peer_non_range_capable(&peer_a));
        assert!(!state.is_peer_non_bundle_capable(&peer_a));

        state.mark_peer_non_range_capable(peer_a);
        assert!(state.is_peer_non_range_capable(&peer_a));
        // Range-incapable does not imply bundle-incapable.
        assert!(!state.is_peer_non_bundle_capable(&peer_a));
        assert!(!state.is_peer_non_range_capable(&peer_b));

        state.mark_peer_non_bundle_capable(peer_b);
        assert!(state.is_peer_non_bundle_capable(&peer_b));
        assert!(!state.is_peer_non_range_capable(&peer_b));

        let snapshot = state.non_range_capable_peers_snapshot();
        assert!(snapshot.contains(&peer_a));
        assert!(!snapshot.contains(&peer_b));
    }

    #[test]
    fn block_height_retry_budget_marks_height_stuck_after_n_failures() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        state.set_prefetch_safety_config(3, Duration::from_secs(60), 50 * 1024 * 1024);
        let height = 9_801u64;
        for n in 1..3 {
            let count = state.record_block_height_failure(
                height,
                state.prefetch_height_failure_budget(),
                state.prefetch_stuck_backoff(),
            );
            assert_eq!(count, n);
            assert!(
                !state.is_block_height_stuck(height),
                "must not be stuck below budget"
            );
        }
        let count = state.record_block_height_failure(
            height,
            state.prefetch_height_failure_budget(),
            state.prefetch_stuck_backoff(),
        );
        assert_eq!(count, 3);
        assert!(state.is_block_height_stuck(height));
        assert_eq!(state.stuck_block_heights(), vec![height]);
    }

    #[test]
    fn block_height_retry_budget_clears_on_success() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        state.set_prefetch_safety_config(2, Duration::from_secs(60), 50 * 1024 * 1024);
        let height = 7u64;
        state.record_block_height_failure(
            height,
            state.prefetch_height_failure_budget(),
            state.prefetch_stuck_backoff(),
        );
        state.record_block_height_failure(
            height,
            state.prefetch_height_failure_budget(),
            state.prefetch_stuck_backoff(),
        );
        assert!(state.is_block_height_stuck(height));
        state.clear_block_height_failure(height);
        assert!(!state.is_block_height_stuck(height));
        assert!(state.stuck_block_heights().is_empty());
    }

    #[test]
    fn invalidate_deferred_block_id_drops_matching_entries() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let peer = PeerId::random();
        state.defer_heard_block(peer, 1, String::from("good-1"), dummy_heard_block_fact());
        state.defer_heard_block(peer, 1, String::from("liar-1"), dummy_heard_block_fact());
        state.defer_heard_block(peer, 2, String::from("liar-1"), dummy_heard_block_fact());

        assert_eq!(state.deferred_heard_block_total(), 3);
        let removed = state.invalidate_deferred_block_id("liar-1");
        assert!(removed);
        assert_eq!(
            state.deferred_heard_block_total(),
            1,
            "both copies of the liar block id should be dropped"
        );
        assert!(state.has_deferred_block_at_height(1));
        assert!(!state.has_deferred_block_at_height(2));
    }

    #[test]
    fn invalidate_deferred_block_id_no_op_when_not_present() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        assert!(!state.invalidate_deferred_block_id("missing"));
    }

    #[test]
    fn prefetch_bandwidth_window_aggregates_within_60s() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let peer = PeerId::random();
        let total_a = state.record_prefetch_bandwidth(peer, 1_000);
        assert_eq!(total_a, 1_000);
        let total_b = state.record_prefetch_bandwidth(peer, 2_500);
        assert_eq!(total_b, 3_500);
        assert_eq!(state.prefetch_bandwidth_window_bytes(&peer), 3_500);
    }

    #[test]
    fn prefetch_bucket_budget_survives_peer_identity_churn() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        state.set_prefetch_safety_config(4, Duration::from_secs(60), 100);
        let now = Instant::now();
        for index in 0..4 {
            let peer = PeerId::random();
            let connection = ConnectionId::new_unchecked(2000 + index);
            let address: Multiaddr = format!("/ip4/198.51.100.7/tcp/{}", 5000 + index)
                .parse()
                .expect("valid address");
            state.track_connection(connection, peer, &address, dialer_endpoint(address.clone()));
            assert!(!state.prefetch_bucket_bandwidth_exhausted(&peer));
            let bucket = state.peer_ip_bucket(&peer).unwrap();
            state.record_prefetch_bandwidth_for_bucket_at(peer, Some(bucket), 100, now);
            state.lost_connection(connection);
            assert_eq!(state.prefetch_bandwidth_window_bytes_at(&peer, now), 0);
        }

        let next_peer = PeerId::random();
        let same_ip: Multiaddr = "/ip4/198.51.100.7/tcp/6000".parse().unwrap();
        state.track_connection(
            ConnectionId::new_unchecked(2100),
            next_peer,
            &same_ip,
            dialer_endpoint(same_ip.clone()),
        );
        assert_eq!(state.prefetch_bandwidth_window_bytes(&next_peer), 0);
        assert!(state.prefetch_bucket_bandwidth_exhausted(&next_peer));

        let other_peer = PeerId::random();
        let other_ip: Multiaddr = "/ip4/203.0.113.8/tcp/6000".parse().unwrap();
        state.track_connection(
            ConnectionId::new_unchecked(2101),
            other_peer,
            &other_ip,
            dialer_endpoint(other_ip.clone()),
        );
        assert!(!state.prefetch_bucket_bandwidth_exhausted(&other_peer));
        let endpoint = RequestEndpoint {
            connection_id: ConnectionId::new_unchecked(2100),
            endpoint: "198.51.100.7:6000".parse().unwrap(),
        };
        let bucket = state.peer_ip_bucket(&next_peer).unwrap();
        let within_window = now + PREFETCH_BANDWIDTH_WINDOW;
        assert_eq!(
            state.prefetch_bucket_window_bytes_at(bucket, within_window),
            400
        );
        assert!(state
            .prefetch_throttle_at(&next_peer, [endpoint], within_window)
            .is_some());
        let expired = now + Duration::from_secs(61) + Duration::from_nanos(1);
        assert_eq!(state.prefetch_bucket_window_bytes_at(bucket, expired), 0);
        assert!(state
            .prefetch_throttle_at(&next_peer, [endpoint], expired)
            .is_none());
    }

    #[test]
    fn prefetch_response_keeps_dispatch_bucket_after_disconnect() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        state.set_prefetch_safety_config(4, Duration::from_secs(60), 100);
        let peer = PeerId::random();
        let address: Multiaddr = "/ip4/198.51.100.7/udp/6000/quic-v1".parse().unwrap();
        let connection = ConnectionId::new_unchecked(2300);
        state.track_connection(connection, peer, &address, dialer_endpoint(address.clone()));
        let request_id = fresh_outbound_request_id();
        state.record_outbound_request(
            request_id,
            OutboundRequestContext::new(
                peer,
                NockchainRequest::BatchRequest {
                    pow: [0; 16],
                    nonce: 0,
                    items: vec![crate::messages::BatchRequestItem {
                        item_id: 0,
                        message: crate::messages::block_range_with_txs_request_message(42, 2)
                            .unwrap(),
                    }],
                },
            ),
        );
        state
            .outbound_requests
            .get_mut(&request_id)
            .unwrap()
            .request_endpoints
            .push(RequestEndpoint {
                connection_id: connection,
                endpoint: quic_socket_addr(&address).unwrap(),
            });
        state.lost_connection(connection);
        assert!(state.outbound_request_context(request_id).is_some());
        let charge = state
            .charge_received_response(request_id, peer, connection, None, 400)
            .unwrap()
            .unwrap();
        assert_eq!(charge.endpoint, quic_socket_addr(&address).unwrap());
        assert_eq!(charge.bucket_window_bytes, 400);
        assert!(state
            .charge_received_response(request_id, peer, connection, None, 400)
            .unwrap()
            .is_none());
        state.remove_outbound_request(request_id);

        let next_peer = PeerId::random();
        let next_connection = ConnectionId::new_unchecked(2301);
        state.track_connection(
            next_connection,
            next_peer,
            &address,
            dialer_endpoint(address.clone()),
        );
        assert!(state.prefetch_bucket_bandwidth_exhausted(&next_peer));
    }
    fn range_context_with_endpoints(
        peer: PeerId,
        endpoints: &[RequestEndpoint],
    ) -> OutboundRequestContext {
        let mut context = OutboundRequestContext::new(
            peer,
            NockchainRequest::BatchRequest {
                pow: [0; 16],
                nonce: 0,
                items: vec![crate::messages::BatchRequestItem {
                    item_id: 0,
                    message: crate::messages::block_range_with_txs_request_message(42, 2).unwrap(),
                }],
            },
        );
        context.request_endpoints.extend_from_slice(endpoints);
        context
    }

    #[test]
    fn prefetch_ownership_releases_only_the_retired_range() {
        for first in [0, 1] {
            let mut state = P2PState::new(isolated_test_metrics(), 100);
            let peers = [PeerId::random(), PeerId::random()];
            let addresses: [Multiaddr; 2] = [
                "/ip4/198.51.100.7/udp/6000/quic-v1".parse().unwrap(),
                "/ip4/203.0.113.8/udp/6001/quic-v1".parse().unwrap(),
            ];
            let mut behaviour: request_response::cbor::Behaviour<
                NockchainRequest,
                NockchainResponse,
            > = request_response::cbor::Behaviour::new(
                [(
                    libp2p::StreamProtocol::new(LibP2PConfig::req_res_protocol_version()),
                    request_response::ProtocolSupport::Full,
                )],
                request_response::Config::default(),
            );
            let request_ids = [0, 1].map(|index| {
                let peer = peers[index];
                let address = &addresses[index];
                let connection_id = ConnectionId::new_unchecked(2350 + index);
                state.track_connection(
                    connection_id,
                    peer,
                    address,
                    dialer_endpoint(address.clone()),
                );
                let (start, len) = [(42, 4), (44, 5)][index];
                let request = NockchainRequest::BatchRequest {
                    pow: [0; 16],
                    nonce: 0,
                    items: vec![BatchRequestItem {
                        item_id: 0,
                        message: crate::messages::block_range_with_txs_request_message(start, len)
                            .unwrap(),
                    }],
                };
                let request_id = behaviour.send_request(&peer, request.clone());
                let mut context = OutboundRequestContext::new(peer, request);
                context.request_endpoints.push(RequestEndpoint {
                    connection_id,
                    endpoint: quic_socket_addr(address).unwrap(),
                });
                state.record_outbound_request(request_id, context);
                request_id
            });
            assert_ne!(request_ids[0], request_ids[1]);

            let assert_ownership =
                |state: &P2PState, covered: std::ops::Range<u64>, counts: [u8; 2]| {
                    assert_eq!(state.prefetched_heights, covered.collect::<BTreeSet<_>>());
                    let total = counts.iter().copied().map(usize::from).sum::<usize>();
                    assert_eq!(state.inflight_prefetch_total(), total);
                    assert_eq!(state.total_outbound_request_count(), total);
                    for (index, count) in counts.iter().copied().enumerate() {
                        assert_eq!(state.inflight_prefetch_count_for_peer(&peers[index]), count);
                        assert_eq!(
                            state.outbound_request_count_for_peer(peers[index]),
                            usize::from(count)
                        );
                        assert_eq!(
                            state.outbound_request_context(request_ids[index]).is_some(),
                            count != 0
                        );
                    }
                };
            assert_ownership(&state, 42..49, [1, 1]);

            // Closing a session leaves its outstanding range owned until terminal cleanup.
            assert!(state
                .current_outbound_request(request_ids[0], peers[0])
                .is_some());
            assert_eq!(state.lost_connection(ConnectionId::new_unchecked(2350)), 1);
            assert!(state
                .current_outbound_request(request_ids[0], peers[0])
                .is_none());
            assert!(state
                .current_outbound_request(request_ids[1], peers[1])
                .is_some());
            assert_ownership(&state, 42..49, [1, 1]);

            let other = 1 - first;
            let (remaining, counts) = if first == 0 {
                (44..49, [0, 1])
            } else {
                (42..46, [1, 0])
            };
            let retired = state.remove_outbound_request(request_ids[first]).unwrap();
            assert_eq!(retired.peer_id, peers[first]);
            assert_ownership(&state, remaining.clone(), counts);
            assert!(state.remove_outbound_request(request_ids[first]).is_none());
            assert_ownership(&state, remaining, counts);

            let retired = state.remove_outbound_request(request_ids[other]).unwrap();
            assert_eq!(retired.peer_id, peers[other]);
            assert_ownership(&state, 0..0, [0, 0]);
        }
    }

    #[test]
    fn range_response_charges_selected_connection_and_gates_every_candidate_bucket() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        state.set_prefetch_safety_config(4, Duration::from_secs(60), 100);
        let peer = PeerId::random();
        let addresses: [Multiaddr; 2] = [
            "/ip4/198.51.100.7/udp/6000/quic-v1".parse().unwrap(),
            "/ip4/203.0.113.8/udp/6001/quic-v1".parse().unwrap(),
        ];
        let endpoints = [0, 1].map(|index| RequestEndpoint {
            connection_id: ConnectionId::new_unchecked(2400 + index),
            endpoint: quic_socket_addr(&addresses[index]).unwrap(),
        });
        for (connection, address) in endpoints.iter().zip(&addresses) {
            state.track_connection(
                connection.connection_id,
                peer,
                address,
                dialer_endpoint(address.clone()),
            );
        }
        let request_id = fresh_outbound_request_id();
        let context = range_context_with_endpoints(peer, &endpoints);
        assert!(!context.request_endpoints.spilled());
        state.record_outbound_request(request_id, context);
        state.lost_connection(endpoints[0].connection_id);
        let charge = state
            .charge_received_response(request_id, peer, endpoints[1].connection_id, None, 400)
            .unwrap()
            .unwrap();
        assert_eq!(charge.endpoint, endpoints[1].endpoint);
        assert_eq!(
            state.prefetch_bucket_window_bytes(IpBucket::from_ip(endpoints[0].endpoint.ip())),
            0
        );
        assert_eq!(charge.bucket_window_bytes, 400);
        let fresh_identity = PeerId::random();
        let (blocked, _) = state.prefetch_throttle(&fresh_identity, endpoints).unwrap();
        assert_eq!(blocked.connection_id, endpoints[1].connection_id);
        assert!(state
            .prefetch_throttle(&fresh_identity, [endpoints[0]])
            .is_none());

        // The 60-second window plus at most one conservative bin second
        // expires independently of peer identity or connection removal.
        let expired = Instant::now() + Duration::from_secs(62);
        assert!(state
            .prefetch_throttle_at(&fresh_identity, endpoints, expired)
            .is_none());
        state.remove_outbound_request(request_id);
        assert_eq!(state.inflight_prefetch_count_for_peer(&peer), 0);
    }

    #[test]
    fn range_response_with_unissued_connection_cannot_charge_another_bucket() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let peer = PeerId::random();
        let endpoint = RequestEndpoint {
            connection_id: ConnectionId::new_unchecked(2500),
            endpoint: "198.51.100.7:6000".parse().unwrap(),
        };
        let request_id = fresh_outbound_request_id();
        state.record_outbound_request(request_id, range_context_with_endpoints(peer, &[endpoint]));
        assert_eq!(
            state
                .charge_received_response(
                    request_id,
                    peer,
                    ConnectionId::new_unchecked(2501),
                    None,
                    400
                )
                .err(),
            Some("range response ConnectionId is absent from issued endpoint snapshot")
        );
        assert_eq!(
            state
                .charge_received_response(
                    request_id,
                    PeerId::random(),
                    endpoint.connection_id,
                    None,
                    400
                )
                .err(),
            Some("response peer differs from issued request peer")
        );
        assert_eq!(state.prefetch_bandwidth_window_bytes(&peer), 0);
        assert_eq!(
            state.prefetch_bucket_window_bytes(IpBucket::from_ip(endpoint.endpoint.ip())),
            0
        );
        assert!(state
            .outbound_request_context(request_id)
            .unwrap()
            .response_received_at
            .is_none());
        state.remove_outbound_request(request_id);
        assert_eq!(state.total_outbound_request_count(), 0);
        assert_eq!(state.inflight_prefetch_count_for_peer(&peer), 0);
    }

    #[test]
    fn block_echo_source_history_bounds_peer_block_pairs() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let peer = PeerId::random();
        for index in 0..=BLOCK_ECHO_SOURCE_CAP {
            state.record_block_echo_source(peer, &format!("block-{index}"));
        }
        assert_eq!(state.block_echo_source_order.len(), BLOCK_ECHO_SOURCE_CAP);
        assert_eq!(state.block_echo_sources.len(), BLOCK_ECHO_SOURCE_CAP);
        assert!(state.block_echo_sources("block-0").is_none());
        assert!(state
            .block_echo_sources(&format!("block-{BLOCK_ECHO_SOURCE_CAP}"))
            .is_some_and(|sources| sources.contains(&peer)));
    }

    #[test]
    fn prefetch_bucket_same_bin_charges_do_not_refresh_expiry() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        state.set_prefetch_safety_config(4, Duration::from_secs(60), 100);
        let peer = PeerId::random();
        let address: Multiaddr = "/ip4/198.51.100.7/udp/6000/quic-v1".parse().unwrap();
        let endpoint = RequestEndpoint {
            connection_id: ConnectionId::new_unchecked(2200),
            endpoint: quic_socket_addr(&address).unwrap(),
        };
        state.track_connection(
            endpoint.connection_id,
            peer,
            &address,
            dialer_endpoint(address.clone()),
        );
        let bucket = state.peer_ip_bucket(&peer).unwrap();
        let start = Instant::now();
        for millis in 0..=1000 {
            state.record_prefetch_bandwidth_for_bucket_at(
                peer,
                Some(bucket),
                1,
                start + Duration::from_millis(millis),
            );
        }

        let within_window = start + PREFETCH_BANDWIDTH_WINDOW;
        assert_eq!(
            state.prefetch_bandwidth_window_bytes_at(&peer, within_window),
            1001
        );
        assert_eq!(
            state.prefetch_bucket_window_bytes_at(bucket, within_window),
            1001
        );
        let inclusive_bin_expiry = start + Duration::from_secs(61);
        // The final charge is exactly 60 seconds old and must still count.
        assert_eq!(
            state.prefetch_bandwidth_window_bytes_at(&peer, inclusive_bin_expiry),
            1
        );
        assert_eq!(
            state.prefetch_bucket_window_bytes_at(bucket, inclusive_bin_expiry),
            1001
        );
        let (_, observation) = state
            .prefetch_throttle_at(&peer, [endpoint], inclusive_bin_expiry)
            .unwrap();
        assert_eq!(observation.peer_window_bytes, 1);
        assert_eq!(observation.bucket_window_bytes, 1001);

        // Even a charge at the bin's exact end cannot move its expiry.
        let expired = inclusive_bin_expiry + Duration::from_nanos(1);
        assert_eq!(state.prefetch_bandwidth_window_bytes_at(&peer, expired), 0);
        assert_eq!(state.prefetch_bucket_window_bytes_at(bucket, expired), 0);
        assert!(state
            .prefetch_throttle_at(&peer, [endpoint], expired)
            .is_none());
    }

    #[test]
    fn prefetch_bucket_window_keeps_recent_bytes_across_bin_boundaries() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let peer = PeerId::random();
        let bucket = IpBucket::from_ip("198.51.100.7".parse().unwrap());
        let start = Instant::now();
        let next_bin = start + Duration::from_secs(1) + Duration::from_nanos(1);
        state.record_prefetch_bandwidth_for_bucket_at(peer, Some(bucket), 100, start);
        state.record_prefetch_bandwidth_for_bucket_at(peer, Some(bucket), 200, next_bin);
        assert_eq!(
            state.prefetch_bucket_window_bytes_at(bucket, start + PREFETCH_BANDWIDTH_WINDOW),
            300
        );

        let within_window = next_bin + PREFETCH_BANDWIDTH_WINDOW;
        assert_eq!(
            state.prefetch_bucket_window_bytes_at(bucket, within_window),
            200
        );
        assert_eq!(
            state.record_prefetch_bandwidth_for_bucket_at(peer, Some(bucket), 300, within_window),
            500
        );
        assert_eq!(
            state.prefetch_bucket_window_bytes_at(bucket, within_window),
            500
        );
        let expired = next_bin + Duration::from_secs(61) + Duration::from_nanos(1);
        assert_eq!(state.prefetch_bucket_window_bytes_at(bucket, expired), 300);
    }

    #[test]
    fn prefetch_bucket_steady_load_ages_without_false_throttling() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let mib = 1024 * 1024;
        state.set_prefetch_safety_config(8, Duration::from_secs(20), 200 * mib);
        let peers = [PeerId::random(), PeerId::random()];
        let addresses: [Multiaddr; 2] = [
            "/ip4/198.51.100.7/udp/6000/quic-v1".parse().unwrap(),
            "/ip4/198.51.100.7/udp/6001/quic-v1".parse().unwrap(),
        ];
        let endpoints = [0, 1].map(|index| RequestEndpoint {
            connection_id: ConnectionId::new_unchecked(2600 + index),
            endpoint: quic_socket_addr(&addresses[index]).unwrap(),
        });
        for (index, peer) in peers.iter().enumerate() {
            state.track_connection(
                endpoints[index].connection_id,
                *peer,
                &addresses[index],
                dialer_endpoint(addresses[index].clone()),
            );
        }
        let bucket = state.peer_ip_bucket(&peers[0]).unwrap();
        assert_eq!(state.peer_ip_bucket(&peers[1]), Some(bucket));
        let start = Instant::now();
        for index in 0..800u64 {
            let now = start + Duration::from_millis(index * 400);
            let peer = peers[(index % 2) as usize];
            let peer_bytes =
                state.record_prefetch_bandwidth_for_bucket_at(peer, Some(bucket), mib, now);
            assert!(peer_bytes <= 76 * mib);
            // At 2.5 MiB/s, a 60-second inclusive window plus at most
            // one second of conservative debt cannot approach 800 MiB.
            assert!(state.prefetch_bucket_window_bytes_at(bucket, now) <= 154 * mib);
            assert!(state.prefetch_bandwidth_bucket_window[&bucket].len() <= 61);
            for (index, peer) in peers.iter().enumerate() {
                assert!(state
                    .prefetch_throttle_at(peer, [endpoints[index]], now)
                    .is_none());
            }
        }

        let now = start + Duration::from_secs(320);
        for (index, peer) in peers.iter().enumerate() {
            assert_eq!(
                state.prefetch_bandwidth_window_bytes_at(peer, now),
                75 * mib
            );
            assert!(state
                .prefetch_throttle_at(peer, [endpoints[index]], now)
                .is_none());
        }
        let bucket_bytes = state.prefetch_bucket_window_bytes_at(bucket, now);
        // Exactly 150 MiB arrived in the true window; no more than three
        // additional 400-ms-spaced charges can occupy the conservative sliver.
        assert!((150 * mib..=153 * mib).contains(&bucket_bytes));
        assert!(bucket_bytes < state.prefetch_bucket_bandwidth_cap());
    }

    #[test]
    fn prefetch_bucket_sustained_over_budget_load_still_throttles() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let mib = 1024 * 1024;
        state.set_prefetch_safety_config(8, Duration::from_secs(20), 200 * mib);
        let peers: [PeerId; 8] = std::array::from_fn(|_| PeerId::random());
        let endpoints: [RequestEndpoint; 8] = std::array::from_fn(|index| {
            let address: Multiaddr = format!("/ip4/198.51.100.7/udp/{}/quic-v1", 6100 + index)
                .parse()
                .unwrap();
            let endpoint = RequestEndpoint {
                connection_id: ConnectionId::new_unchecked(2700 + index),
                endpoint: quic_socket_addr(&address).unwrap(),
            };
            state.track_connection(
                endpoint.connection_id,
                peers[index],
                &address,
                dialer_endpoint(address.clone()),
            );
            endpoint
        });
        let bucket = state.peer_ip_bucket(&peers[0]).unwrap();
        let start = Instant::now();
        for index in 0..2400u64 {
            let now = start + Duration::from_millis(index * 50);
            state.record_prefetch_bandwidth_for_bucket_at(
                peers[(index % 8) as usize],
                Some(bucket),
                mib,
                now,
            );
            assert!(state.prefetch_bandwidth_bucket_window[&bucket].len() <= 61);
            if index >= 1600 {
                let (_, observation) = state
                    .prefetch_throttle_at(&peers[0], [endpoints[0]], now)
                    .unwrap();
                assert!(
                    observation.peer_window_bytes
                        < state.prefetch_bandwidth_cap_per_peer_bytes_per_min()
                );
                assert!(observation.bucket_window_bytes >= state.prefetch_bucket_bandwidth_cap());
            }
        }

        let now = start + Duration::from_secs(120);
        for (index, peer) in peers.iter().enumerate() {
            assert_eq!(
                state.prefetch_bandwidth_window_bytes_at(peer, now),
                150 * mib
            );
            let (_, observation) = state
                .prefetch_throttle_at(peer, [endpoints[index]], now)
                .unwrap();
            assert!(
                observation.peer_window_bytes
                    < state.prefetch_bandwidth_cap_per_peer_bytes_per_min()
            );
            assert!(observation.bucket_window_bytes >= 1200 * mib);
        }
    }

    #[test]
    fn ip_bucket_request_admission_groups_ipv6_by_64() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let peer_a = PeerId::random();
        let peer_b = PeerId::random();
        let conn_a = ConnectionId::new_unchecked(1001);
        let conn_b = ConnectionId::new_unchecked(1002);
        let addr_a: Multiaddr = "/ip6/2001:db8:abcd:12::1/tcp/5050"
            .parse()
            .expect("valid ipv6 addr");
        let addr_b: Multiaddr = "/ip6/2001:db8:abcd:12::2/tcp/5051"
            .parse()
            .expect("valid ipv6 addr");

        state.track_connection(conn_a, peer_a, &addr_a, dialer_endpoint(addr_a.clone()));
        state.track_connection(conn_b, peer_b, &addr_b, dialer_endpoint(addr_b.clone()));

        let first = state.admit_request_from_connection(conn_a, 1);
        let second = state.admit_request_from_connection(conn_b, 1);

        assert!(matches!(
            first,
            IpBucketAdmission::Admitted {
                count: 1,
                limit: 1,
                ..
            }
        ));
        assert!(matches!(
            second,
            IpBucketAdmission::Rejected {
                count: 2,
                limit: 1,
                ..
            }
        ));
    }

    #[test]
    fn ip_bucket_connection_count_groups_ipv6_by_64() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let peer_a = PeerId::random();
        let peer_b = PeerId::random();
        let conn_a = ConnectionId::new_unchecked(1003);
        let conn_b = ConnectionId::new_unchecked(1004);
        let addr_a: Multiaddr = "/ip6/2001:db8:ffff:40::1/tcp/5050"
            .parse()
            .expect("valid ipv6 addr");
        let addr_b: Multiaddr = "/ip6/2001:db8:ffff:40::99/tcp/5051"
            .parse()
            .expect("valid ipv6 addr");

        state.track_connection(
            conn_a,
            peer_a,
            &addr_a,
            ConnectedPoint::Listener {
                local_addr: "/ip6/::/tcp/0".parse().expect("valid local addr"),
                send_back_addr: addr_a.clone(),
            },
        );
        state.track_connection(
            conn_b,
            peer_b,
            &addr_b,
            ConnectedPoint::Listener {
                local_addr: "/ip6/::/tcp/0".parse().expect("valid local addr"),
                send_back_addr: addr_b.clone(),
            },
        );

        let Some((_bucket, count)) = state.ip_bucket_connection_count(conn_b) else {
            panic!("connection should have an IP bucket");
        };
        assert_eq!(count, 2);

        state.lost_connection(conn_a);
        let Some((_bucket, count)) = state.ip_bucket_connection_count(conn_b) else {
            panic!("remaining connection should have an IP bucket");
        };
        assert_eq!(count, 1);
    }

    #[test]
    fn gossip_bucket_preserves_fractional_refill_without_banking_full_time() {
        let start = Instant::now();
        let mut bucket = GossipBucketState {
            tokens: 0,
            last_refill: start,
            refill_remainder: 0,
        };
        refill_gossip_bucket(&mut bucket, 10, 2, start + Duration::from_millis(250));
        assert_eq!(bucket.tokens, 0);
        assert_eq!(bucket.refill_remainder, 500_000_000);
        refill_gossip_bucket(&mut bucket, 10, 2, start + Duration::from_millis(500));
        assert_eq!(bucket.tokens, 1);
        assert_eq!(bucket.refill_remainder, 0);

        bucket.tokens = 10;
        refill_gossip_bucket(&mut bucket, 10, 2, start + Duration::from_secs(10));
        assert_eq!(bucket.refill_remainder, 0);
        bucket.tokens -= 1;
        refill_gossip_bucket(&mut bucket, 10, 2, start + Duration::from_secs(10));
        assert_eq!(bucket.tokens, 9);
    }

    #[test]
    fn gossip_bucket_rejects_over_capacity_before_refill() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let peer = PeerId::random();
        let conn = ConnectionId::new_unchecked(1005);
        let addr: Multiaddr = "/ip4/203.0.113.44/tcp/5050"
            .parse()
            .expect("valid ipv4 addr");
        state.track_connection(conn, peer, &addr, dialer_endpoint(addr.clone()));

        let first = state.admit_gossip_from_connection(conn, 1, 0);
        let second = state.admit_gossip_from_connection(conn, 1, 0);

        assert!(matches!(
            first,
            GossipBucketAdmission::Admitted {
                remaining_tokens: 0,
                ..
            }
        ));
        assert!(matches!(second, GossipBucketAdmission::Rejected { .. }));
    }

    #[test]
    fn inbound_replay_cache_rejects_duplicate_request_key() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let peer = PeerId::random();
        let key = RequestReplayKey {
            kind: crate::messages::RequestReplayKind::BatchRequest,
            nonce: 42,
            payload_hash: 7,
            payload_bytes: 12,
        };

        let first = state.admit_inbound_replay_key(peer, key, Duration::from_secs(60), 8);
        let second = state.admit_inbound_replay_key(peer, key, Duration::from_secs(60), 8);

        assert_eq!(first, InboundReplayAdmission::Accepted);
        assert_eq!(second, InboundReplayAdmission::Replayed);
        assert!(state.has_inbound_replay(peer, key, Duration::from_secs(60)));
    }

    #[test]
    fn inbound_replay_cache_allows_same_nonce_for_different_payloads() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let peer = PeerId::random();
        let first_key = RequestReplayKey {
            kind: crate::messages::RequestReplayKind::BatchRequest,
            nonce: 7,
            payload_hash: 10,
            payload_bytes: 4,
        };
        let second_key = RequestReplayKey {
            kind: crate::messages::RequestReplayKind::BatchRequest,
            nonce: 7,
            payload_hash: 11,
            payload_bytes: 4,
        };

        let first = state.admit_inbound_replay_key(peer, first_key, Duration::from_secs(60), 8);
        let second = state.admit_inbound_replay_key(peer, second_key, Duration::from_secs(60), 8);

        assert_eq!(first, InboundReplayAdmission::Accepted);
        assert_eq!(second, InboundReplayAdmission::Accepted);
    }

    #[test]
    fn inbound_replay_cache_evicts_oldest_per_peer() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let peer = PeerId::random();
        let first_key = RequestReplayKey {
            kind: crate::messages::RequestReplayKind::BatchRequest,
            nonce: 1,
            payload_hash: 10,
            payload_bytes: 4,
        };
        let second_key = RequestReplayKey {
            kind: crate::messages::RequestReplayKind::BatchRequest,
            nonce: 2,
            payload_hash: 20,
            payload_bytes: 4,
        };

        assert_eq!(
            state.admit_inbound_replay_key(peer, first_key, Duration::from_secs(60), 1),
            InboundReplayAdmission::Accepted
        );
        assert_eq!(
            state.admit_inbound_replay_key(peer, second_key, Duration::from_secs(60), 1),
            InboundReplayAdmission::Accepted
        );

        assert!(!state.has_inbound_replay(peer, first_key, Duration::from_secs(60)));
        assert!(state.has_inbound_replay(peer, second_key, Duration::from_secs(60)));
    }

    #[test]
    fn only_validated_new_chain_progress_protects_recovery_connections() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let peer = PeerId::random();
        let id = ConnectionId::new_unchecked(1);
        let address: Multiaddr = "/ip4/127.0.0.1/udp/3000/quic-v1".parse().unwrap();
        let endpoint = ConnectedPoint::Dialer {
            address: address.clone(),
            role_override: libp2p::core::Endpoint::Dialer,
            port_use: libp2p::core::transport::PortUse::Reuse,
        };
        state.track_connection(id, peer, &address, endpoint);
        state.record_request_success(peer);
        assert!(state.try_admit_inbound_req_res(peer, 4));
        assert_eq!(state.req_res_inflight_for_peer(peer), 1);
        assert_eq!(state.recovery_connection_to_reclaim(&[], &[]), Some(id));
        state.record_block_echo_source(peer, "pending");
        state.track_block_id_str_and_peer("pending".to_owned(), peer);
        state.record_accepted_chain_progress("pending", 1);
        assert_eq!(state.recovery_connection_to_reclaim(&[], &[]), Some(id));
        state.validate_and_untrack_block_sources("pending".to_owned());
        state.record_accepted_chain_progress("pending", 1);
        assert_eq!(state.recovery_connection_to_reclaim(&[], &[]), None);
        state.first_negative = 2;
        let expired = Instant::now() - PREFETCH_BANDWIDTH_WINDOW - Duration::from_secs(1);
        let health = state.peer_request_health.get_mut(&peer).unwrap();
        health.last_chain_progress = Some((expired, 1));
        state.record_accepted_chain_progress("pending", 1);
        state.record_request_success(peer);
        state.release_inbound_req_res(peer);
        assert!(state.try_admit_inbound_req_res(peer, 4));
        assert_eq!(state.recovery_connection_to_reclaim(&[], &[]), Some(id));
    }

    #[test]
    fn block_height_source_preference_requires_live_outbound_endpoint_and_identity() {
        let exclusions = PeerExclusions::default();
        for condition in [
            "numeric", "alias", "inbound", "wrong-endpoint", "wrong-identity", "disconnected",
        ] {
            let mut state = P2PState::new(isolated_test_metrics(), 100);
            let mut peers = [PeerId::random(), PeerId::random()];
            peers.sort_unstable();
            let source = peers[1];
            let id = ConnectionId::new_unchecked(1);
            let actual: Multiaddr = "/ip4/203.0.113.9/udp/3000/quic-v1".parse().unwrap();
            let configured: Multiaddr = match condition {
                "numeric" => actual.clone(),
                "alias" => format!("/dns4/recovery.example/udp/3000/quic-v1/p2p/{source}")
                    .parse()
                    .unwrap(),
                "wrong-endpoint" => format!("/ip4/203.0.113.10/udp/3000/quic-v1/p2p/{source}")
                    .parse()
                    .unwrap(),
                "wrong-identity" => format!("{actual}/p2p/{}", peers[0]).parse().unwrap(),
                _ => format!("{actual}/p2p/{source}").parse().unwrap(),
            };
            let dial_address = if condition == "alias" {
                &configured
            } else {
                &actual
            };
            let endpoint = if condition == "inbound" {
                ConnectedPoint::Listener {
                    local_addr: "/ip4/0.0.0.0/udp/3000/quic-v1".parse().unwrap(),
                    send_back_addr: actual.clone(),
                }
            } else {
                ConnectedPoint::Dialer {
                    address: dial_address.clone(),
                    role_override: libp2p::core::Endpoint::Dialer,
                    port_use: libp2p::core::transport::PortUse::Reuse,
                }
            };
            state.track_connection(id, source, dial_address, endpoint);
            if condition == "alias" {
                state.update_connection_address(id, &actual);
            }
            state.set_configured_recovery_peers(Arc::from([configured]), Arc::default());
            if condition == "disconnected" {
                state.lost_connection(id);
                // Reconnecting at another endpoint must not retain dial-alias preference.
                let other: Multiaddr = "/ip4/203.0.113.10/udp/3000/quic-v1".parse().unwrap();
                state.track_connection(
                    id,
                    source,
                    &other,
                    ConnectedPoint::Dialer {
                        address: other.clone(),
                        role_override: libp2p::core::Endpoint::Dialer,
                        port_use: libp2p::core::transport::PortUse::Reuse,
                    },
                );
            }
            let expected = if matches!(condition, "numeric" | "alias") {
                source
            } else {
                peers[0]
            };
            assert_eq!(
                state.select_block_height_request_peer(1, peers.to_vec(), &exclusions),
                Some(expected),
                "condition={condition}",
            );
        }
    }

    #[test]
    fn block_height_source_preference_ranks_recent_progress_before_configured_and_rotates_ties() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let exclusions = PeerExclusions::default();
        let mut peers = (0..5).map(|_| PeerId::random()).collect::<Vec<_>>();
        peers.sort_unstable();
        for (index, peer) in peers.iter().enumerate() {
            let address: Multiaddr = format!("/ip4/127.0.0.1/udp/{}/quic-v1", 3000 + index)
                .parse()
                .unwrap();
            state.track_connection(
                ConnectionId::new_unchecked(index),
                *peer,
                &address,
                ConnectedPoint::Dialer {
                    address: address.clone(),
                    role_override: libp2p::core::Endpoint::Dialer,
                    port_use: libp2p::core::transport::PortUse::Reuse,
                },
            );
        }
        state.set_configured_recovery_peers(
            Arc::from([
                "/ip4/127.0.0.1/udp/3002/quic-v1".parse().unwrap(),
                "/ip4/127.0.0.1/udp/3001/quic-v1".parse().unwrap(),
            ]),
            Arc::default(),
        );
        let configured_first = state
            .select_block_height_request_peer(1, peers.clone(), &exclusions)
            .unwrap();
        assert!(peers[1..3].contains(&configured_first));
        state.track_block_id_str_and_peer("accepted".to_owned(), peers[4]);
        state.track_block_id_str_and_peer("accepted".to_owned(), peers[3]);
        state.validate_and_untrack_block_sources("accepted".to_owned());
        state.record_accepted_chain_progress("accepted", 1);
        state.first_negative = 2;
        let progress_first = state
            .select_block_height_request_peer(2, peers.clone(), &exclusions)
            .unwrap();
        let progress_second = state
            .select_block_height_request_peer(2, peers.clone(), &exclusions)
            .unwrap();
        assert_eq!(
            BTreeSet::from([progress_first, progress_second]),
            BTreeSet::from([peers[3], peers[4]]),
        );
        assert_eq!(
            state.select_block_height_request_peer(2, vec![peers[4], peers[2]], &exclusions),
            Some(peers[4]),
        );
        // Once another block advances the frontier, even a height above
        // the supplier's last contribution can be a branch recovery.
        state.advance_seen_frontier(2);
        for height in [1, 2] {
            let candidates = vec![peers[4], peers[2]];
            assert_eq!(
                state.select_block_height_request_peer(height, candidates, &exclusions),
                Some(peers[2]),
            );
        }
        let expired = Instant::now() - PREFETCH_BANDWIDTH_WINDOW - Duration::from_secs(1);
        for peer in &peers[3..] {
            let health = state.peer_request_health.get_mut(peer).unwrap();
            health.last_chain_progress = Some((expired, 1));
        }
        // Reobserving an older accepted height cannot refresh source preference.
        state.record_accepted_chain_progress("accepted", 1);
        state.record_request_success(peers[3]);
        let configured_second = state
            .select_block_height_request_peer(3, peers.clone(), &exclusions)
            .unwrap();
        assert_eq!(
            BTreeSet::from([configured_first, configured_second]),
            BTreeSet::from([peers[1], peers[2]]),
        );
        state.set_configured_recovery_peers(Arc::default(), Arc::default());
        peers.reverse();
        let ordinary = (0..peers.len())
            .map(|_| {
                state
                    .select_block_height_request_peer(3, peers.clone(), &exclusions)
                    .unwrap()
            })
            .collect::<BTreeSet<_>>();
        assert_eq!(ordinary, peers.iter().copied().collect());
    }

    #[test]
    fn block_height_source_preference_recovers_after_expiry_or_verified_progress() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let exclusions = PeerExclusions::default();
        let source = PeerId::random();
        let other = PeerId::random();
        let address: Multiaddr = "/ip4/203.0.113.9/udp/3000/quic-v1".parse().unwrap();
        let alternate: Multiaddr = "/ip4/203.0.113.10/udp/3000/quic-v1".parse().unwrap();
        for (index, peer, addr) in [(1, source, &address), (2, other, &alternate)] {
            state.track_connection(
                ConnectionId::new_unchecked(index),
                peer,
                addr,
                dialer_endpoint(addr.clone()),
            );
        }
        state.set_configured_recovery_peers(Arc::from([address]), Arc::default());
        let select = |state: &P2PState| {
            state.select_block_height_request_peer(2, vec![source, other], &exclusions)
        };
        let now = Instant::now();
        state.record_exhausted_height_error(source, now - PREFETCH_BANDWIDTH_WINDOW);
        assert_eq!(select(&state), Some(source));

        state.record_exhausted_height_error(source, now - Duration::from_secs(1));
        state.record_request_success(source);
        assert_eq!(select(&state), Some(other));
        assert!(exclusions.record_peer_request_failure(other));
        assert_eq!(select(&state), Some(source));
        exclusions.record_peer_request_success(&other);
        assert_eq!(select(&state), Some(other));

        let selection = Arc::new(OnceLock::new());
        state.watch_direct_block_selection(source, "accepted", 1, selection.clone());
        selection.set(now).unwrap();
        assert_eq!(select(&state), Some(source));
    }

    #[test]
    fn independent_height_demands_rotate_and_single_peer_stays_bounded() {
        let state = P2PState::new(isolated_test_metrics(), 100);
        let exclusions = PeerExclusions::default();
        let peers = (0..3).map(|_| PeerId::random()).collect::<Vec<_>>();
        let first_round = (0..peers.len())
            .map(|_| {
                state
                    .select_block_height_request_peer(1, peers.clone(), &exclusions)
                    .unwrap()
            })
            .collect::<Vec<_>>();
        assert_eq!(
            first_round.iter().copied().collect::<BTreeSet<_>>(),
            peers.iter().copied().collect(),
        );
        for expected in first_round.iter().cycle().take(6) {
            assert_eq!(
                state.select_block_height_request_peer(1, peers.clone(), &exclusions),
                Some(*expected),
            );
        }
        for _ in 0..4 {
            assert_eq!(
                state.select_block_height_request_peer(1, vec![peers[1]], &exclusions),
                Some(peers[1]),
            );
        }
        assert_eq!(
            state.select_block_height_request_peer(1, Vec::new(), &exclusions),
            None
        );
    }

    #[test]
    fn validated_chain_source_bookkeeping_is_bounded() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let peer = PeerId::random();
        for index in 0..=BLOCK_ECHO_SOURCE_CAP {
            let block = format!("validated-{index}");
            state.track_block_id_str_and_peer(block.clone(), peer);
            state.validate_and_untrack_block_sources(block);
        }
        assert_eq!(
            state.validated_block_source_order.len(),
            BLOCK_ECHO_SOURCE_CAP
        );
        assert_eq!(state.validated_block_sources.len(), BLOCK_ECHO_SOURCE_CAP);
        assert!(!state.validated_block_sources.contains_key("validated-0"));
        assert!(state.block_id_to_peers.is_empty());
        assert!(state.peer_to_block_ids.is_empty());
    }

    #[test]
    fn remove_peer_clears_capability_health_and_prefetch_state() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let peer = PeerId::random();

        state.record_request_failure(peer);
        state.mark_peer_non_bundle_capable(peer);
        state.mark_peer_non_range_capable(peer);
        state.record_prefetch_bandwidth(peer, 4096);
        state.record_prefetch_range_failure(peer, true, 1);
        let replay_key = RequestReplayKey {
            kind: crate::messages::RequestReplayKind::BatchRequest,
            nonce: 99,
            payload_hash: 100,
            payload_bytes: 8,
        };
        state.admit_inbound_replay_key(peer, replay_key, Duration::from_secs(60), 8);

        assert!(state.peer_request_health.contains_key(&peer));
        assert!(state.is_peer_non_bundle_capable(&peer));
        assert!(state.is_peer_non_range_capable(&peer));
        assert_eq!(state.prefetch_bandwidth_window_bytes(&peer), 4096);
        assert!(state.prefetch_peer_range_stats.contains_key(&peer));
        assert!(state.has_inbound_replay(peer, replay_key, Duration::from_secs(60)));

        state.remove_peer(&peer);

        assert!(!state.peer_request_health.contains_key(&peer));
        assert!(!state.is_peer_non_bundle_capable(&peer));
        assert_eq!(state.peer_range_capability(&peer), RangeCapability::Unknown);
        assert_eq!(state.prefetch_bandwidth_window_bytes(&peer), 0);
        assert!(!state.prefetch_peer_range_stats.contains_key(&peer));
        assert!(!state.has_inbound_replay(peer, replay_key, Duration::from_secs(60)));
    }
    #[test]
    fn request_peer_selection_interleaves_ip_buckets() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let peer_a = PeerId::random();
        let peer_b = PeerId::random();
        let peer_c = PeerId::random();
        let addr_a: Multiaddr = "/ip4/198.51.100.7/tcp/5050".parse().expect("valid addr");
        let addr_b: Multiaddr = "/ip4/198.51.100.7/tcp/5051".parse().expect("valid addr");
        let addr_c: Multiaddr = "/ip4/203.0.113.8/tcp/5052".parse().expect("valid addr");

        state.track_connection(
            ConnectionId::new_unchecked(1101),
            peer_a,
            &addr_a,
            dialer_endpoint(addr_a.clone()),
        );
        state.track_connection(
            ConnectionId::new_unchecked(1102),
            peer_b,
            &addr_b,
            dialer_endpoint(addr_b.clone()),
        );
        state.track_connection(
            ConnectionId::new_unchecked(1103),
            peer_c,
            &addr_c,
            dialer_endpoint(addr_c.clone()),
        );

        let selected = state.select_request_peers_with_preferences(
            vec![peer_a, peer_b, peer_c],
            2,
            &PeerExclusions::new(PeerExclusionConfig::default()),
            true,
            &[],
        );

        assert_eq!(selected.len(), 2);
        assert!(
            selected.contains(&peer_c),
            "selection should include the separate IP bucket before taking a second same-IP peer"
        );
    }

    #[test]
    fn seen_block_cache_stays_bounded() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);

        for index in 0..(SEEN_BLOCKS_CAP + 8) {
            state.finish_processing_block_seen(&format!("block-{index}"));
        }

        assert_eq!(state.seen_blocks.len(), SEEN_BLOCKS_CAP);
        assert!(!state.seen_blocks.contains("block-0"));
        assert!(state
            .seen_blocks
            .contains(&format!("block-{}", SEEN_BLOCKS_CAP + 7)));
    }

    #[test]
    fn response_caches_are_bounded_and_clear_reclaims_accounting() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        for index in 0..(RESPONSE_CACHE_MAX_ENTRIES + 8) {
            state.cache_tx_response(format!("tx-{index:05}"), NounSlab::new());
        }
        assert_eq!(state.tx_cache.len(), RESPONSE_CACHE_MAX_ENTRIES);
        assert!(!state.tx_cache.contains_key("tx-00000"));

        state.cache_block_response(7, NounSlab::new());
        state.cache_elders_response("elders".to_owned(), NounSlab::new());
        let total = state
            .block_cache
            .values()
            .chain(state.tx_cache.values())
            .chain(state.elders_cache.values())
            .fold(0u64, |bytes, slab| {
                bytes.saturating_add(slab.allocated_bytes())
            });
        assert_eq!(state.response_cache_bytes, total);
        assert!(total <= RESPONSE_CACHE_MAX_BYTES);

        state.clear_block_and_elders_responses();
        assert!(state.block_cache.is_empty());
        assert!(state.elders_cache.is_empty());
        let tx_bytes = state.tx_cache.values().fold(0u64, |bytes, slab| {
            bytes.saturating_add(slab.allocated_bytes())
        });
        assert_eq!(state.response_cache_bytes, tx_bytes);
    }

    #[test]
    fn seen_tx_cache_stays_bounded_across_reopen_and_clear() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        state.finish_processing_tx_seen("reopened");
        state.reopen_seen_tx("reopened");
        state.finish_processing_tx_seen("reopened");
        assert!(state.seen_txs.contains("reopened"));

        for index in 0..(SEEN_TXS_CAP + 8) {
            state.finish_processing_tx_seen(&format!("tx-{index}"));
        }
        assert_eq!(state.seen_txs.len(), SEEN_TXS_CAP);
        assert_eq!(state.seen_tx_order.len(), SEEN_TXS_CAP);
        assert_eq!(state.seen_tx_generation.len(), SEEN_TXS_CAP);
        assert!(!state.seen_txs.contains("tx-0"));
        assert!(state.seen_txs.contains(&format!("tx-{}", SEEN_TXS_CAP + 7)));

        state.clear_seen_txs();
        assert!(state.seen_txs.is_empty());
        assert!(state.seen_tx_order.is_empty());
        assert!(state.seen_tx_generation.is_empty());
    }

    #[test]
    fn tx_source_hint_order_stays_bounded_across_disconnect_cycles() {
        // Both the live map and its order queue must stay within their caps
        // across disconnect cycles, including cycles landing exactly at the cap.
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        for cycle in 0..3 {
            let cycling_peer = PeerId::random();
            let tx_ids: Vec<String> = (0..TX_SOURCE_HINT_CAP)
                .map(|index| format!("disconnect-tx-{cycle}-{index}"))
                .collect();
            state.track_tx_ids_and_peer(tx_ids, cycling_peer);
            state.remove_peer(&cycling_peer);
            assert_eq!(state.tx_id_to_peers.len(), 0);
        }
        assert!(
            state.tx_source_hint_order.len() <= TX_SOURCE_HINT_CAP,
            "order queue must stay bounded, got {}",
            state.tx_source_hint_order.len()
        );

        // Live entries still bound the queue and the map together.
        let live_peer = PeerId::random();
        let tx_ids: Vec<String> = (0..(TX_SOURCE_HINT_CAP + 8))
            .map(|index| format!("live-tx-{index}"))
            .collect();
        state.track_tx_ids_and_peer(tx_ids, live_peer);
        assert!(state.tx_source_hint_order.len() <= TX_SOURCE_HINT_CAP);
        assert!(state.tx_id_to_peers.len() <= TX_SOURCE_HINT_CAP);
    }
    #[test]
    fn elders_negative_cache_stays_bounded() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);

        for index in 0..(ELDERS_NEGATIVE_CACHE_CAP + 8) {
            state.record_elders_negative_cache(format!("elders-{index}"));
        }

        assert_eq!(state.elders_negative_cache.len(), ELDERS_NEGATIVE_CACHE_CAP);
        assert!(!state.elders_negative_cache.contains("elders-0"));
        assert!(state
            .elders_negative_cache
            .contains(&format!("elders-{}", ELDERS_NEGATIVE_CACHE_CAP + 7)));
    }

    #[test]
    fn response_size_hints_stay_bounded() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);

        for height in 0..(RESPONSE_SIZE_HINT_CAP as u64 + 8) {
            state.record_response_message_hint(&NockchainDataRequest::BlockByHeight(height), 128);
        }

        assert_eq!(
            state
                .response_size_hints
                .block_message_bytes_by_height
                .len(),
            RESPONSE_SIZE_HINT_CAP
        );
        assert!(!state
            .response_size_hints
            .block_message_bytes_by_height
            .contains_key(&0));
    }

    #[test]
    fn deferred_heard_blocks_stay_bounded_per_peer() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let peer = PeerId::random();

        for height in 0..(DEFERRED_HEARD_BLOCK_PER_PEER_CAP as u64 + 8) {
            state.defer_heard_block(
                peer,
                height,
                format!("block-{height}"),
                dummy_heard_block_fact(),
            );
        }

        assert_eq!(
            state.deferred_heard_block_total(),
            DEFERRED_HEARD_BLOCK_PER_PEER_CAP
        );
        assert!(state.has_deferred_block_at_height(0));
        assert!(!state.has_deferred_block_at_height(DEFERRED_HEARD_BLOCK_PER_PEER_CAP as u64 + 7));
    }

    #[test]
    fn distant_deferred_block_cannot_displace_near_frontier_blocks() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let peer = PeerId::random();
        assert!(state.defer_heard_block(
            peer,
            100,
            String::from("block-100"),
            dummy_heard_block_fact(),
        ));
        let one_block_bytes = state.deferred_heard_block_total_bytes();
        state.set_deferred_heard_block_byte_caps(one_block_bytes * 2, one_block_bytes * 2);

        assert!(state.defer_heard_block(
            peer,
            11,
            String::from("block-011"),
            dummy_heard_block_fact(),
        ));
        assert!(!state.defer_heard_block(
            peer,
            u64::MAX,
            String::from("block-max"),
            dummy_heard_block_fact(),
        ));
        assert!(state.has_deferred_block_at_height(11));
        assert!(state.has_deferred_block_at_height(100));
        assert!(!state.has_deferred_block_at_height(u64::MAX));

        // Trim the heaviest holder's farthest block to admit another peer.
        // Near-frontier protection still applies within each peer.
        let other = PeerId::random();
        assert!(state.defer_heard_block(
            other,
            u64::MAX - 1,
            String::from("block-top"),
            dummy_heard_block_fact(),
        ));
        assert_eq!(state.deferred_heard_block_heights(), vec![11, u64::MAX - 1]);
        // The newcomer cannot take more than its share either: its next
        // block makes it the heaviest and evicts its own farthest entry.
        // (Ids stay nine characters long: the byte caps count them.)
        assert!(state.defer_heard_block(
            other,
            u64::MAX - 2,
            String::from("block-tip"),
            dummy_heard_block_fact(),
        ));
        assert_eq!(state.deferred_heard_block_heights(), vec![11, u64::MAX - 2]);
        assert_eq!(
            state.deferred_heard_block_total_bytes(),
            one_block_bytes * 2
        );
    }

    /// Equal-load peers share a capped buffer with full count and byte accounting.
    #[test]
    fn deferred_buffer_equal_share_preserves_each_peers_entries() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        state.first_negative = 1_000;
        // Retained bytes include the id's capacity, so every id here has the
        // same exact length to keep the byte caps whole multiples of a block.
        let block_id = |label: &str| {
            let mut id = String::from(label);
            id.shrink_to_fit();
            assert_eq!(id.len(), 8);
            id
        };
        let additional_peer = PeerId::random();
        assert!(state.defer_heard_block(
            additional_peer,
            1_050,
            block_id("blk-1050"),
            dummy_heard_block_fact(),
        ));
        let one_block_bytes = state.deferred_heard_block_total_bytes();
        // Each peer may hold four blocks within a twelve-block shared budget.
        state.set_deferred_heard_block_byte_caps(one_block_bytes * 4, one_block_bytes * 12);

        let loaded_peers = (0..3).map(|_| PeerId::random()).collect::<Vec<_>>();
        for (peer_index, loaded_peer) in loaded_peers.iter().enumerate() {
            for entry_index in 0..4 {
                state.defer_heard_block(
                    *loaded_peer,
                    1_001,
                    block_id(&format!("ent-{peer_index}{entry_index:03}")),
                    dummy_heard_block_fact(),
                );
            }
        }
        assert_eq!(state.deferred_heard_block_total(), 12);
        assert!(
            state.has_deferred_block_at_height(1_050),
            "filling the buffer with near-frontier entries must evict entries, not the additional peer block"
        );

        for height in [1_051u64, 1_052] {
            assert!(
                state.defer_heard_block(
                    additional_peer,
                    height,
                    block_id(&format!("blk-{height}")),
                    dummy_heard_block_fact(),
                ),
                "additional peer block {height} must be retained over loaded-peer entries"
            );
        }
        for height in [1_050u64, 1_051, 1_052] {
            assert!(
                state.has_deferred_block_at_height(height),
                "additional peer block {height} must survive the total cap"
            );
        }
        assert_eq!(state.deferred_heard_block_total(), 12);
        let entries_remaining = state
            .deferred_heard_blocks
            .get(&1_001)
            .map(BTreeMap::len)
            .unwrap_or_default();
        assert_eq!(
            entries_remaining, 9,
            "each additional peer insert must evict one loaded-peer entry, never an additional peer entry"
        );
        // Twelve slots over four peers settle at three entries each.
        let count_for = |state: &P2PState, peer_id: &PeerId| {
            state
                .deferred_heard_block_count_by_peer
                .get(peer_id)
                .copied()
                .unwrap_or_default()
        };
        for loaded_peer in &loaded_peers {
            assert_eq!(count_for(&state, loaded_peer), 3);
        }
        assert_eq!(count_for(&state, &additional_peer), 3);

        // A peer exceeding the equal share loses its own farthest entry.
        assert!(!state.defer_heard_block(
            additional_peer,
            1_053,
            block_id("blk-1053"),
            dummy_heard_block_fact(),
        ));
        for height in [1_050u64, 1_051, 1_052] {
            assert!(state.has_deferred_block_at_height(height));
        }
        assert_eq!(count_for(&state, &additional_peer), 3);
        assert_eq!(state.deferred_heard_block_total(), 12);
    }

    #[test]
    fn defer_heard_block_with_source_dedups_per_block_id() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let peer_id = PeerId::random();
        let inserted = state.defer_heard_block(
            peer_id,
            42,
            String::from("block-42"),
            dummy_heard_block_fact(),
        );
        assert!(inserted);
        let dup = state.defer_heard_block_with_source(
            peer_id,
            42,
            String::from("block-42"),
            dummy_heard_block_fact(),
            BlockSource::Prefetch,
        );
        assert!(!dup);
        assert_eq!(state.deferred_heard_block_total(), 1);
    }

    #[test]
    fn peer_cleanup_discards_only_its_deferred_blocks() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let attacker = PeerId::random();
        let honest = PeerId::random();

        state.defer_heard_block(
            attacker,
            50,
            String::from("attacker-50"),
            dummy_heard_block_fact(),
        );
        state.defer_heard_block(
            attacker,
            60,
            String::from("attacker-60"),
            dummy_heard_block_fact(),
        );
        state.defer_heard_block(
            honest,
            50,
            String::from("honest-50"),
            dummy_heard_block_fact(),
        );
        state.defer_heard_block(
            honest,
            70,
            String::from("honest-70"),
            dummy_heard_block_fact(),
        );

        assert_eq!(state.deferred_heard_block_total(), 4);

        state.remove_peer(&attacker);

        assert_eq!(state.deferred_heard_block_total(), 2);
        assert!(state.has_deferred_block_at_height(50));
        assert!(!state.has_deferred_block_at_height(60));
        assert!(state.has_deferred_block_at_height(70));
        assert_eq!(state.deferred_heard_block_heights(), vec![50, 70]);
    }

    // ---- Response-cache accounting invariants under random sequences ----

    use nockvm::noun::Atom;
    use quickcheck::{Arbitrary, Gen, QuickCheck, TestResult};

    use crate::p2p_util::canonical_ip;

    fn response_cache_slab(size_class: u8) -> NounSlab {
        let bytes = match size_class % 4 {
            0 => 0,
            1 => 64,
            2 => 1_024,
            _ => 8_192,
        };
        let mut slab = NounSlab::new();
        if bytes > 0 {
            let atom = Atom::from_value(&mut slab, vec![0xA5u8; bytes])
                .expect("payload atom should build")
                .as_noun();
            slab.set_root(atom);
        }
        slab
    }

    fn response_cache_retained_bytes(state: &P2PState) -> u64 {
        state
            .block_cache
            .values()
            .chain(state.tx_cache.values())
            .chain(state.elders_cache.values())
            .fold(0u64, |bytes, slab| {
                bytes.saturating_add(slab.allocated_bytes())
            })
    }

    fn response_cache_entry_count(state: &P2PState) -> usize {
        state.block_cache.len() + state.tx_cache.len() + state.elders_cache.len()
    }

    fn assert_response_cache_accounting(state: &P2PState, context: &str) {
        assert_eq!(
            state.response_cache_bytes,
            response_cache_retained_bytes(state),
            "{context}: response_cache_bytes must equal the sum of retained allocated_bytes"
        );
        assert!(
            state.response_cache_bytes <= RESPONSE_CACHE_MAX_BYTES,
            "{context}: response cache bytes exceeded the cap"
        );
        assert!(
            response_cache_entry_count(state) <= RESPONSE_CACHE_MAX_ENTRIES,
            "{context}: response cache entry count exceeded the cap"
        );
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    enum ResponseCacheKind {
        Block,
        Tx,
        Elders,
    }

    #[derive(Debug, Clone, Copy)]
    enum ResponseCacheOp {
        Insert(ResponseCacheKind, u16, u8),
        Clear,
    }

    impl ResponseCacheOp {
        fn arbitrary_with_clears(g: &mut Gen, with_clears: bool) -> Self {
            let key = u16::arbitrary(g) % 2_000;
            let size_class = u8::arbitrary(g);
            if with_clears && u8::arbitrary(g) % 64 == 0 {
                return Self::Clear;
            }
            match u8::arbitrary(g) % 3 {
                0 => Self::Insert(ResponseCacheKind::Block, key, size_class),
                1 => Self::Insert(ResponseCacheKind::Tx, key, size_class),
                _ => Self::Insert(ResponseCacheKind::Elders, key, size_class),
            }
        }
    }

    /// Sequence length is drawn explicitly (up to 20,000 ops over 6,000
    /// distinct keys) so the 4,096-entry cap is reached in clear-free runs;
    /// the other half of the runs interleave block/elders clears.
    #[derive(Debug, Clone)]
    struct ResponseCacheOps(Vec<ResponseCacheOp>);

    impl Arbitrary for ResponseCacheOps {
        fn arbitrary(g: &mut Gen) -> Self {
            let with_clears = bool::arbitrary(g);
            let len = usize::arbitrary(g) % 20_000;
            Self(
                (0..len)
                    .map(|_| ResponseCacheOp::arbitrary_with_clears(g, with_clears))
                    .collect(),
            )
        }
    }

    static RESPONSE_CACHE_ENTRY_CAP_REACHED: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(false);

    fn response_cache_contains(state: &P2PState, kind: ResponseCacheKind, key: u16) -> bool {
        match kind {
            ResponseCacheKind::Block => state.block_cache.contains_key(&u64::from(key)),
            ResponseCacheKind::Tx => state.tx_cache.contains_key(&format!("tx-{key:05}")),
            ResponseCacheKind::Elders => {
                state.elders_cache.contains_key(&format!("elders-{key:05}"))
            }
        }
    }

    /// For any insert/replace/clear sequence, the byte counter equals the
    /// sum of retained entries' `allocated_bytes`, the entry count is the sum
    /// of the three maps, and neither exceeds its cap after trimming. Until
    /// the first trim the caches mirror an exact shadow model; after it the
    /// retained keys stay a subset of the model.
    #[test]
    fn response_cache_accounting_holds_for_random_sequences() {
        fn prop(ops: ResponseCacheOps) -> TestResult {
            let ops = ops.0;
            let mut state = P2PState::new(isolated_test_metrics(), 100);
            let mut model: BTreeMap<(ResponseCacheKind, u16), u64> = BTreeMap::new();
            let mut model_exact = true;
            for (step, op) in ops.iter().enumerate() {
                match *op {
                    ResponseCacheOp::Insert(kind, key, size_class) => {
                        let slab = response_cache_slab(size_class);
                        let bytes = slab.allocated_bytes();
                        match kind {
                            ResponseCacheKind::Block => {
                                state.cache_block_response(u64::from(key), slab)
                            }
                            ResponseCacheKind::Tx => {
                                state.cache_tx_response(format!("tx-{key:05}"), slab)
                            }
                            ResponseCacheKind::Elders => {
                                state.cache_elders_response(format!("elders-{key:05}"), slab)
                            }
                        }
                        model.insert((kind, key), bytes);
                    }
                    ResponseCacheOp::Clear => {
                        state.clear_block_and_elders_responses();
                        model.retain(|(kind, _), _| *kind == ResponseCacheKind::Tx);
                        assert!(state.block_cache.is_empty() && state.elders_cache.is_empty());
                    }
                }
                let context = format!("step {step} op {op:?}");
                assert_response_cache_accounting(&state, &context);
                if response_cache_entry_count(&state) == RESPONSE_CACHE_MAX_ENTRIES {
                    RESPONSE_CACHE_ENTRY_CAP_REACHED
                        .store(true, std::sync::atomic::Ordering::SeqCst);
                }
                let model_bytes = model.values().fold(0u64, |a, b| a.saturating_add(*b));
                if model.len() > RESPONSE_CACHE_MAX_ENTRIES
                    || model_bytes > RESPONSE_CACHE_MAX_BYTES
                {
                    model_exact = false;
                }
                if model_exact {
                    assert_eq!(
                        response_cache_entry_count(&state),
                        model.len(),
                        "{context}: no trim yet, so the caches must mirror the model"
                    );
                    assert_eq!(state.response_cache_bytes, model_bytes, "{context}");
                }
                for (kind, key) in [
                    (ResponseCacheKind::Block, 0u16),
                    (ResponseCacheKind::Tx, 0u16),
                    (ResponseCacheKind::Elders, 0u16),
                ] {
                    if response_cache_contains(&state, kind, key) {
                        assert!(model.contains_key(&(kind, key)), "{context}: stray entry");
                    }
                }
            }
            for ((kind, key), _) in model.iter() {
                if !model_exact {
                    break;
                }
                assert!(
                    response_cache_contains(&state, *kind, *key),
                    "model entry {kind:?}/{key} missing before any trim"
                );
            }
            TestResult::passed()
        }

        QuickCheck::new()
            .tests(16)
            .quickcheck(prop as fn(ResponseCacheOps) -> TestResult);
        assert!(
            RESPONSE_CACHE_ENTRY_CAP_REACHED.load(std::sync::atomic::Ordering::SeqCst),
            "at least one generated sequence must drive the caches to the entry cap"
        );
    }

    /// The byte cap trims oldest tx/elders/block entries until
    /// the total fits, a single entry larger than the cap is refused (and a
    /// stale same-key entry it would have replaced is still released), and
    /// clearing block/elders leaves exactly the tx bytes.
    #[test]
    fn response_cache_byte_cap_trims_and_refuses_oversize_entries() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let chunk = 4 * 1024 * 1024usize;
        let mut index = 0u64;
        while state.response_cache_bytes + (chunk as u64) <= RESPONSE_CACHE_MAX_BYTES {
            let mut slab = NounSlab::new();
            let atom = Atom::from_value(&mut slab, vec![0x5Au8; chunk])
                .expect("payload atom should build")
                .as_noun();
            slab.set_root(atom);
            state.cache_block_response(index, slab);
            index += 1;
            assert_response_cache_accounting(&state, "filling to the byte cap");
        }
        let entries_at_cap = state.block_cache.len();
        assert!(entries_at_cap >= 2, "fixture should hold several chunks");

        for extra in 0..3u64 {
            let mut slab = NounSlab::new();
            let atom = Atom::from_value(&mut slab, vec![0x3Cu8; chunk])
                .expect("payload atom should build")
                .as_noun();
            slab.set_root(atom);
            state.cache_block_response(index + extra, slab);
            assert_response_cache_accounting(&state, "inserting past the byte cap");
            assert!(
                state.block_cache.len() <= entries_at_cap,
                "trim must evict before the total exceeds the cap"
            );
        }
        assert!(
            !state.block_cache.contains_key(&0),
            "byte-cap trim evicts the lowest block height first"
        );

        let oversize_bytes = usize::try_from(RESPONSE_CACHE_MAX_BYTES).expect("fits") + 1;
        let mut oversize = NounSlab::new();
        let atom = Atom::from_value(&mut oversize, vec![0x1Eu8; oversize_bytes])
            .expect("oversize atom should build")
            .as_noun();
        oversize.set_root(atom);
        assert!(oversize.allocated_bytes() > RESPONSE_CACHE_MAX_BYTES);
        let replaced_height = index + 2;
        assert!(state.block_cache.contains_key(&replaced_height));
        let bytes_before = state.response_cache_bytes;
        let replaced_bytes = state
            .block_cache
            .get(&replaced_height)
            .map(|slab| slab.allocated_bytes())
            .expect("replaced entry present");
        state.cache_block_response(replaced_height, oversize);
        assert!(
            !state.block_cache.contains_key(&replaced_height),
            "an oversize replacement is refused and the stale entry is dropped"
        );
        assert_eq!(state.response_cache_bytes, bytes_before - replaced_bytes);
        assert_response_cache_accounting(&state, "after oversize refusal");

        state.cache_tx_response(String::from("tx-keep"), response_cache_slab(3));
        state.cache_elders_response(String::from("elders-drop"), response_cache_slab(3));
        state.clear_block_and_elders_responses();
        assert!(state.block_cache.is_empty() && state.elders_cache.is_empty());
        assert_eq!(state.tx_cache.len(), 1);
        assert_response_cache_accounting(&state, "after clear");
    }

    // ---- Gossip bucket refill properties ----

    #[derive(Debug, Clone, Copy)]
    struct RefillStep {
        elapsed_nanos: u32,
        consume: bool,
    }

    impl Arbitrary for RefillStep {
        fn arbitrary(g: &mut Gen) -> Self {
            // Mix sub-token, multi-second and zero-length gaps.
            let elapsed_nanos = match u8::arbitrary(g) % 4 {
                0 => 0,
                1 => u32::arbitrary(g) % 1_000,
                2 => u32::arbitrary(g) % 1_000_000_000,
                _ => u32::arbitrary(g),
            };
            Self {
                elapsed_nanos,
                consume: bool::arbitrary(g),
            }
        }
    }

    #[derive(Debug, Clone)]
    struct RefillSteps(Vec<RefillStep>);

    impl Arbitrary for RefillSteps {
        fn arbitrary(g: &mut Gen) -> Self {
            let len = usize::arbitrary(g) % 200;
            Self((0..len).map(|_| RefillStep::arbitrary(g)).collect())
        }
    }

    #[derive(Debug, Clone)]
    struct RefillGaps(Vec<u32>);

    impl Arbitrary for RefillGaps {
        fn arbitrary(g: &mut Gen) -> Self {
            let len = usize::arbitrary(g) % 400;
            Self((0..len).map(|_| u32::arbitrary(g)).collect())
        }
    }

    /// Tokens never exceed capacity, the fractional remainder stays below
    /// one second of accrual, a full bucket carries no remainder, and the
    /// tokens granted over the whole sequence never exceed floor(rate * time).
    #[test]
    fn gossip_bucket_refill_invariants_hold_for_random_sequences() {
        fn prop(capacity: u8, rate: u8, steps: RefillSteps) -> TestResult {
            let steps = steps.0;
            let capacity = u32::from(capacity % 32) + 1;
            let rate = u32::from(rate % 8);
            let start = Instant::now();
            let mut now = start;
            let mut bucket = GossipBucketState {
                tokens: 0,
                last_refill: start,
                refill_remainder: 0,
            };
            let mut total_nanos = 0u128;
            let mut consumed = 0u128;
            for step in steps {
                now += Duration::from_nanos(u64::from(step.elapsed_nanos));
                total_nanos += u128::from(step.elapsed_nanos);
                refill_gossip_bucket(&mut bucket, capacity, rate, now);
                assert!(bucket.tokens <= capacity, "tokens exceeded capacity");
                assert!(
                    bucket.refill_remainder < 1_000_000_000,
                    "remainder must stay below one second of accrual"
                );
                if bucket.tokens == capacity {
                    assert_eq!(bucket.refill_remainder, 0, "a full bucket banks nothing");
                }
                assert_eq!(bucket.last_refill, now);
                if step.consume && bucket.tokens > 0 {
                    bucket.tokens -= 1;
                    consumed += 1;
                }
            }
            let entitled = total_nanos * u128::from(rate) / 1_000_000_000;
            assert!(
                u128::from(bucket.tokens) + consumed <= entitled,
                "granted {} tokens but only {entitled} accrued",
                u128::from(bucket.tokens) + consumed
            );
            TestResult::passed()
        }

        QuickCheck::new()
            .tests(400)
            .quickcheck(prop as fn(u8, u8, RefillSteps) -> TestResult);
    }

    /// While the bucket never fills, the total refill over a long
    /// sequence is exactly floor(rate * total_time) and the remainder is
    /// exactly the leftover fraction, independent of how time is sliced.
    #[test]
    fn gossip_bucket_refill_is_exact_while_never_full() {
        fn prop(rate: u8, gaps: RefillGaps) -> TestResult {
            let gaps = gaps.0;
            let rate = u32::from(rate % 8);
            let start = Instant::now();
            let mut now = start;
            let mut bucket = GossipBucketState {
                tokens: 0,
                last_refill: start,
                refill_remainder: 0,
            };
            let mut total_nanos = 0u128;
            for gap in gaps {
                now += Duration::from_nanos(u64::from(gap));
                total_nanos += u128::from(gap);
                refill_gossip_bucket(&mut bucket, u32::MAX, rate, now);
            }
            let accrued = total_nanos * u128::from(rate);
            assert_eq!(u128::from(bucket.tokens), accrued / 1_000_000_000);
            assert_eq!(u128::from(bucket.refill_remainder), accrued % 1_000_000_000);
            TestResult::passed()
        }

        QuickCheck::new()
            .tests(300)
            .quickcheck(prop as fn(u8, RefillGaps) -> TestResult);
    }

    /// A bucket that is already full discards elapsed time
    /// entirely, so draining one token afterwards does not refill it from
    /// banked time; the first refill happens only after a full token period.
    #[test]
    fn gossip_bucket_full_time_is_not_banked_across_a_drain() {
        let start = Instant::now();
        let mut bucket = GossipBucketState {
            tokens: 4,
            last_refill: start,
            refill_remainder: 999_999_999,
        };
        refill_gossip_bucket(&mut bucket, 4, 1, start + Duration::from_secs(100));
        assert_eq!(bucket.tokens, 4);
        assert_eq!(bucket.refill_remainder, 0);
        bucket.tokens = 3;
        refill_gossip_bucket(&mut bucket, 4, 1, start + Duration::from_secs(100));
        assert_eq!(bucket.tokens, 3);
        refill_gossip_bucket(
            &mut bucket,
            4,
            1,
            start + Duration::from_secs(100) + Duration::from_nanos(999_999_999),
        );
        assert_eq!(bucket.tokens, 3);
        assert_eq!(bucket.refill_remainder, 999_999_999);
        refill_gossip_bucket(&mut bucket, 4, 1, start + Duration::from_secs(101));
        assert_eq!(bucket.tokens, 4);
        assert_eq!(bucket.refill_remainder, 0);
    }

    // ---- IPv4-mapped IPv6 identity for buckets ----

    fn ipv4_edge_cases() -> [Ipv4Addr; 8] {
        [
            Ipv4Addr::new(0, 0, 0, 0),
            Ipv4Addr::new(255, 255, 255, 255),
            Ipv4Addr::new(127, 0, 0, 1),
            Ipv4Addr::new(10, 0, 0, 1),
            Ipv4Addr::new(169, 254, 1, 1),
            Ipv4Addr::new(203, 0, 113, 44),
            Ipv4Addr::new(198, 51, 100, 255),
            Ipv4Addr::new(224, 0, 0, 1),
        ]
    }

    #[test]
    fn ip_bucket_treats_ipv4_mapped_ipv6_as_the_ipv4_endpoint() {
        for v4 in ipv4_edge_cases() {
            let mapped = IpAddr::V6(v4.to_ipv6_mapped());
            assert_eq!(canonical_ip(IpAddr::V4(v4)), IpAddr::V4(v4));
            assert_eq!(
                canonical_ip(mapped),
                IpAddr::V4(v4),
                "{mapped} should canonicalize"
            );
            assert_eq!(IpBucket::from_ip(mapped), IpBucket::from_ip(IpAddr::V4(v4)));
            assert_eq!(IpBucket::from_ip(mapped).to_string(), format!("{v4}/32"));
        }

        let mapped_zero: Ipv6Addr = "::ffff:0:0".parse().expect("valid ipv6");
        assert_eq!(
            canonical_ip(IpAddr::V6(mapped_zero)),
            IpAddr::V4(Ipv4Addr::UNSPECIFIED)
        );
        let mapped_broadcast: Ipv6Addr = "::ffff:ffff:ffff".parse().expect("valid ipv6");
        assert_eq!(
            canonical_ip(IpAddr::V6(mapped_broadcast)),
            IpAddr::V4(Ipv4Addr::BROADCAST)
        );

        // A plain IPv6 address keeps its /64 bucket and never aliases IPv4.
        let plain: Ipv6Addr = "2001:db8::1".parse().expect("valid ipv6");
        assert_eq!(canonical_ip(IpAddr::V6(plain)), IpAddr::V6(plain));
        let plain_bucket = IpBucket::from_ip(IpAddr::V6(plain));
        assert_eq!(plain_bucket.to_string(), "2001:db8::/64");
        let same_prefix: Ipv6Addr = "2001:db8::ffff:1".parse().expect("valid ipv6");
        assert_eq!(IpBucket::from_ip(IpAddr::V6(same_prefix)), plain_bucket);
        let other_prefix: Ipv6Addr = "2001:db8:0:1::1".parse().expect("valid ipv6");
        assert_ne!(IpBucket::from_ip(IpAddr::V6(other_prefix)), plain_bucket);
        for v4 in ipv4_edge_cases() {
            assert_ne!(IpBucket::from_ip(IpAddr::V4(v4)), plain_bucket);
        }

        // The deprecated IPv4-compatible form (::a.b.c.d) is not mapped and
        // stays an IPv6 identity; only ::ffff:a.b.c.d collapses to IPv4.
        let compatible: Ipv6Addr = "::203.0.113.44".parse().expect("valid ipv6");
        assert_eq!(canonical_ip(IpAddr::V6(compatible)), IpAddr::V6(compatible));
        assert_ne!(
            IpBucket::from_ip(IpAddr::V6(compatible)),
            IpBucket::from_ip(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 44)))
        );
    }

    #[test]
    fn ip_bucket_connection_and_request_accounting_merge_ipv4_and_mapped_ipv6() {
        for v4 in ipv4_edge_cases() {
            let mut state = P2PState::new(isolated_test_metrics(), 100);
            let peer_a = PeerId::random();
            let peer_b = PeerId::random();
            let conn_a = ConnectionId::new_unchecked(5301);
            let conn_b = ConnectionId::new_unchecked(5302);
            let addr_a: Multiaddr = format!("/ip4/{v4}/udp/4001/quic-v1")
                .parse()
                .expect("valid ipv4 multiaddr");
            let addr_b: Multiaddr = format!("/ip6/{}/udp/4002/quic-v1", v4.to_ipv6_mapped())
                .parse()
                .expect("valid mapped ipv6 multiaddr");
            state.track_connection(conn_a, peer_a, &addr_a, dialer_endpoint(addr_a.clone()));
            state.track_connection(conn_b, peer_b, &addr_b, dialer_endpoint(addr_b.clone()));

            let expected_bucket = IpBucket::from_ip(IpAddr::V4(v4));
            assert_eq!(
                state.ip_bucket_connection_count(conn_a),
                Some((expected_bucket, 2)),
                "{v4}: ipv4 connection should see the mapped-ipv6 sibling"
            );
            assert_eq!(
                state.ip_bucket_connection_count(conn_b),
                Some((expected_bucket, 2)),
                "{v4}: mapped-ipv6 connection should see the ipv4 sibling"
            );

            let first = state.admit_request_from_connection(conn_a, 1);
            let second = state.admit_request_from_connection(conn_b, 1);
            assert_eq!(
                first,
                IpBucketAdmission::Admitted {
                    bucket: expected_bucket,
                    count: 1,
                    limit: 1,
                }
            );
            assert_eq!(
                second,
                IpBucketAdmission::Rejected {
                    bucket: expected_bucket,
                    count: 2,
                    limit: 1,
                },
                "{v4}: the mapped form must share the ipv4 request budget"
            );

            let gossip_a = state.admit_gossip_from_connection(conn_a, 1, 0);
            let gossip_b = state.admit_gossip_from_connection(conn_b, 1, 0);
            assert!(matches!(
                gossip_a,
                GossipBucketAdmission::Admitted { bucket, remaining_tokens: 0 } if bucket == expected_bucket
            ));
            assert!(
                matches!(gossip_b, GossipBucketAdmission::Rejected { bucket } if bucket == expected_bucket),
                "{v4}: the mapped form must share the ipv4 gossip bucket"
            );
        }
    }

    #[test]
    fn advance_seen_frontier_only_moves_forward() {
        let metrics = isolated_test_metrics();
        let mut state = P2PState::new(metrics.clone(), 10);
        state.finish_processing_tx_seen("old-tx");
        assert!(state.advance_seen_frontier(10));
        assert_eq!(state.first_negative, 11);
        assert!(state.seen_txs.is_empty());
        assert!(state.seen_tx_generation.is_empty());
        assert!(state.seen_tx_order.is_empty());
        state.finish_processing_tx_seen("new-tx");
        let advanced_at = state.seen_frontier_advanced_at;
        assert!(!state.advance_seen_frontier(10));
        assert!(!state.advance_seen_frontier(5));
        assert_eq!(state.first_negative, 11);
        assert_eq!(state.seen_frontier_advanced_at, advanced_at);
        assert_eq!(metrics.highest_block_height_seen.load(), 10.0);
        assert!(state.seen_txs.contains("new-tx"));
        assert!(state.advance_seen_frontier(u64::MAX));
        assert_eq!(state.first_negative, u64::MAX);
        assert!(!state.advance_seen_frontier(u64::MAX));
    }

    #[test]
    fn progress_out_of_order() {
        use futures::FutureExt;

        let metrics = isolated_test_metrics();
        let mut state = P2PState::new(metrics.clone(), 100);
        let peer = PeerId::random();
        let ready = state.deferred_ready();
        assert!(state.defer_heard_block(peer, 21, "block-21".into(), dummy_heard_block_fact()));
        assert!(ready.notified().now_or_never().is_none());
        state.track_block_height_attempted_peers(20, [peer]);
        state.track_block_height_attempted_peers(5, [peer]);
        assert!(state.try_start_processing_block("block-20"));
        assert!(state.try_start_processing_block("block-5"));

        assert!(state.apply_block_progress(BlockProgress::Seen {
            block_id: "block-20",
            height: Some(20),
        }));
        assert!(!state.is_processing_block("block-20"));
        assert!(state.get_block_height_attempted_peers(20).is_empty());
        // Consume the first permit without draining the now-eligible gossip.
        assert!(ready.notified().now_or_never().is_some());

        assert!(!state.apply_block_progress(BlockProgress::Sampled(5)));
        assert!(ready.notified().now_or_never().is_some());
        assert_eq!(state.first_negative, 21);
        assert_eq!(metrics.highest_block_height_seen.load(), 20.0);
        assert_eq!(state.get_block_height_attempted_peers(5), vec![peer]);
        assert!(state.is_processing_block("block-5"));
        assert!(state.kernel_requested_block_heights.is_empty());

        assert!(!state.apply_block_progress(BlockProgress::Seen {
            block_id: "block-5",
            height: None,
        }));
        assert!(!state.is_processing_block("block-5"));
        assert_eq!(state.get_block_height_attempted_peers(5), vec![peer]);

        assert!(state.try_start_processing_block_with_seen_replay("block-5", true));
        assert!(!state.apply_block_progress(BlockProgress::Seen {
            block_id: "block-5",
            height: Some(5),
        }));
        assert!(!state.is_processing_block("block-5"));
        assert!(state.get_block_height_attempted_peers(5).is_empty());
        assert_eq!(state.first_negative, 21);
        assert_eq!(metrics.highest_block_height_seen.load(), 20.0);
    }

    #[test]
    fn deferred_above_frontier_reports_parked_heights_and_idle_time() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        assert!(state.advance_seen_frontier(10));
        let advanced_at = state.seen_frontier_advanced_at;
        for height in [10, 12, 14] {
            state.defer_heard_block(
                PeerId::random(),
                height,
                format!("block-{height}"),
                dummy_heard_block_fact(),
            );
        }
        assert_eq!(
            state.deferred_above_frontier(advanced_at + Duration::from_secs(300)),
            Some((12, 2, Duration::from_secs(300)))
        );
        assert!(state.advance_seen_frontier(14));
        assert_eq!(state.deferred_above_frontier(Instant::now()), None);
    }

    #[test]
    fn recent_addresses_survive_lost_connection_within_ttl_and_respect_cap() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let peer = PeerId::random();
        let conn = ConnectionId::new_unchecked(42_001);
        let addr: Multiaddr = "/ip4/203.0.113.9/udp/3006/quic-v1"
            .parse()
            .expect("valid multiaddr");

        state.track_connection(conn, peer, &addr, dialer_endpoint(addr.clone()));
        assert!(matches!(
            state.admit_request_from_connection(conn, 1),
            IpBucketAdmission::Admitted { count: 1, .. }
        ));
        assert!(matches!(
            state.admit_gossip_from_connection(conn, 1, 0),
            GossipBucketAdmission::Admitted {
                remaining_tokens: 0,
                ..
            }
        ));

        state.lost_connection(conn);
        assert_eq!(state.connection_address(conn), None);
        assert_eq!(state.connection_or_recent_address(conn), Some(addr.clone()));
        assert_eq!(state.peer_abuse_address(&peer), Some(addr.clone()));
        assert!(matches!(
            state.admit_request_from_connection(conn, 1),
            IpBucketAdmission::Rejected {
                count: 2,
                limit: 1,
                ..
            }
        ));
        assert!(matches!(
            state.admit_gossip_from_connection(conn, 1, 0),
            GossipBucketAdmission::Rejected { .. }
        ));

        let expired_at = Instant::now() + RECENT_ADDRESS_TTL + Duration::from_secs(1);
        assert_eq!(
            state.connection_or_recent_address_at(conn, expired_at),
            None
        );
        assert_eq!(state.peer_abuse_address_at(&peer, expired_at), None);

        let now = Instant::now();
        let overflow = 8usize;
        for i in 0..(RECENT_ADDRESS_CAP + overflow) {
            state.record_recent_addresses_at(
                ConnectionId::new_unchecked(100_000 + i),
                PeerId::random(),
                &addr,
                now,
            );
        }
        assert_eq!(state.recent_connection_addresses.len(), RECENT_ADDRESS_CAP);
        assert_eq!(state.recent_peer_addresses.len(), RECENT_ADDRESS_CAP);
        assert_eq!(
            state.connection_or_recent_address_at(ConnectionId::new_unchecked(100_000), now),
            None
        );
        assert_eq!(
            state.connection_or_recent_address_at(
                ConnectionId::new_unchecked(100_000 + RECENT_ADDRESS_CAP + overflow - 1),
                now,
            ),
            Some(addr)
        );
    }

    #[test]
    fn idle_ip_buckets_are_purged_when_refilled_and_bounded_at_cap() {
        let mut state = P2PState::new(isolated_test_metrics(), 100);
        let start = Instant::now();
        let idle_ip = std::net::Ipv4Addr::new(198, 51, 100, 10);
        let idle_bucket = IpBucket::from_ip(IpAddr::V4(idle_ip));
        let idle_addr: Multiaddr = format!("/ip4/{idle_ip}/udp/3006/quic-v1")
            .parse()
            .expect("valid multiaddr");
        let idle_conn = ConnectionId::new_unchecked(200_000);
        state.track_connection(
            idle_conn,
            PeerId::random(),
            &idle_addr,
            dialer_endpoint(idle_addr.clone()),
        );
        for _ in 0..10 {
            assert!(matches!(
                state.admit_gossip_from_connection_at(idle_conn, 10, 1, start),
                GossipBucketAdmission::Admitted { .. }
            ));
        }
        state.lost_connection(idle_conn);
        assert!(state.ip_bucket_info.contains_key(&idle_bucket));

        // Still depleted halfway through refill: must remain tracked.
        state.reset_requests_at(start + Duration::from_secs(5));
        assert!(state.ip_bucket_info.contains_key(&idle_bucket));

        // Fully refilled idle entry is evicted on reset.
        state.reset_requests_at(start + Duration::from_secs(11));
        assert!(!state.ip_bucket_info.contains_key(&idle_bucket));

        // Active connected peer survives capacity eviction while oldest idle bucket is dropped.
        let active_ip = std::net::Ipv4Addr::new(198, 51, 100, 1);
        let active_bucket = IpBucket::from_ip(IpAddr::V4(active_ip));
        let active_addr: Multiaddr = format!("/ip4/{active_ip}/udp/3006/quic-v1")
            .parse()
            .expect("valid multiaddr");
        let active_conn = ConnectionId::new_unchecked(200_001);
        state.track_connection(
            active_conn,
            PeerId::random(),
            &active_addr,
            dialer_endpoint(active_addr.clone()),
        );

        let base = Instant::now();
        let gossip_count = MAX_IDLE_IP_BUCKETS - 2;
        for i in 0..gossip_count {
            let ip = std::net::Ipv4Addr::from(0x0a00_ffffu32 - i as u32);
            let addr: Multiaddr = format!("/ip4/{ip}/udp/3006/quic-v1")
                .parse()
                .expect("valid multiaddr");
            let conn = ConnectionId::new_unchecked(300_000 + i);
            let ts = base + Duration::from_micros(i as u64);
            state.record_recent_addresses_at(conn, PeerId::random(), &addr, ts);
            if i == 0 {
                // Partially drain a refilling bucket so the sweep stamps
                // `gossip.last_refill = sweep_ts` without making it full; it
                // must still be evicted first by `last_activity` order.
                for _ in 0..50 {
                    assert!(matches!(
                        state.admit_gossip_from_connection_at(conn, 100, 1, ts),
                        GossipBucketAdmission::Admitted { .. }
                    ));
                }
            } else {
                assert!(matches!(
                    state.admit_gossip_from_connection_at(conn, 2, 0, ts),
                    GossipBucketAdmission::Admitted { .. }
                ));
            }
        }

        let req_ip = std::net::Ipv4Addr::from(0x0a01_0000u32);
        let recent_req_bucket = IpBucket::from_ip(IpAddr::V4(req_ip));
        let req_addr: Multiaddr = format!("/ip4/{req_ip}/udp/3006/quic-v1")
            .parse()
            .expect("valid multiaddr");
        let req_conn = ConnectionId::new_unchecked(400_000);
        let req_ts = base + Duration::from_secs(1);
        state.record_recent_addresses_at(req_conn, PeerId::random(), &req_addr, req_ts);
        assert!(matches!(
            state.admit_request_from_connection_at(req_conn, 1, req_ts),
            IpBucketAdmission::Admitted {
                count: 1,
                limit: 1,
                ..
            }
        ));
        assert!(matches!(
            state.admit_request_from_connection_at(req_conn, 1, req_ts),
            IpBucketAdmission::Rejected {
                count: 2,
                limit: 1,
                ..
            }
        ));

        let sweep_ts = base + IP_BUCKET_SWEEP_INTERVAL + Duration::from_secs(1);
        for j in 0..8usize {
            let ip = std::net::Ipv4Addr::from(0x0a00_0001u32 + j as u32);
            let addr: Multiaddr = format!("/ip4/{ip}/udp/3006/quic-v1")
                .parse()
                .expect("valid multiaddr");
            let conn = ConnectionId::new_unchecked(400_001 + j);
            let ts = sweep_ts + Duration::from_micros(j as u64);
            state.record_recent_addresses_at(conn, PeerId::random(), &addr, ts);
            assert!(matches!(
                state.admit_gossip_from_connection_at(conn, 2, 0, ts),
                GossipBucketAdmission::Admitted { .. }
            ));
        }

        assert!(state.ip_bucket_info.len() <= MAX_IDLE_IP_BUCKETS);
        assert!(state.ip_bucket_info.contains_key(&active_bucket));
        assert!(state.ip_bucket_info.contains_key(&recent_req_bucket));
        let oldest_bucket = IpBucket::from_ip(IpAddr::V4(std::net::Ipv4Addr::from(0x0a00_ffffu32)));
        assert!(!state.ip_bucket_info.contains_key(&oldest_bucket));
    }

    #[test]
    fn inbound_codec_failures_escalate_to_close_and_block_without_double_counting_same_connection()
    {
        let mut state = P2PState::new(isolated_test_metrics(), 60);
        let peer = PeerId::random();
        let conn1 = ConnectionId::new_unchecked(101);
        let conn2 = ConnectionId::new_unchecked(102);
        let t0 = Instant::now();

        assert_eq!(
            state.record_inbound_codec_failure_at(peer, conn1, std::io::ErrorKind::InvalidData, t0),
            InboundCodecFailureAction::WeakAbuseOnly
        );
        assert_eq!(
            state.record_inbound_codec_failure_at(
                peer,
                conn1,
                std::io::ErrorKind::InvalidData,
                t0 + Duration::from_secs(1)
            ),
            InboundCodecFailureAction::WeakAbuseOnly
        );
        assert_eq!(
            state.record_inbound_codec_failure_at(
                peer,
                conn1,
                std::io::ErrorKind::InvalidData,
                t0 + Duration::from_secs(2)
            ),
            InboundCodecFailureAction::CloseAndStrongAbuse
        );
        // Remaining concurrent streams erroring out on the already-closing connection must
        // neither add a second strike nor leak into the next connection's failure window.
        for extra in 0..4 {
            assert_eq!(
                state.record_inbound_codec_failure_at(
                    peer,
                    conn1,
                    std::io::ErrorKind::InvalidData,
                    t0 + Duration::from_secs(3 + extra)
                ),
                InboundCodecFailureAction::WeakAbuseOnly
            );
        }

        // Reconnecting on a second connection and repeating 3 failures escalates to peer block.
        assert_eq!(
            state.record_inbound_codec_failure_at(
                peer,
                conn2,
                std::io::ErrorKind::InvalidData,
                t0 + Duration::from_secs(10)
            ),
            InboundCodecFailureAction::WeakAbuseOnly
        );
        assert_eq!(
            state.record_inbound_codec_failure_at(
                peer,
                conn2,
                std::io::ErrorKind::Unsupported,
                t0 + Duration::from_secs(11)
            ),
            InboundCodecFailureAction::WeakAbuseOnly
        );
        assert_eq!(
            state.record_inbound_codec_failure_at(
                peer,
                conn2,
                std::io::ErrorKind::InvalidData,
                t0 + Duration::from_secs(12)
            ),
            InboundCodecFailureAction::CloseStrongAbuseAndBlockPeer
        );
    }

    #[test]
    fn inbound_codec_eof_and_timeout_never_escalate_to_permanent_peer_block() {
        let mut state = P2PState::new(isolated_test_metrics(), 60);
        let peer = PeerId::random();
        let t0 = Instant::now();

        for (round, kind) in [
            (0u64, std::io::ErrorKind::UnexpectedEof),
            (1u64, std::io::ErrorKind::TimedOut),
            (2u64, std::io::ErrorKind::UnexpectedEof),
        ] {
            let conn = ConnectionId::new_unchecked((300 + round) as usize);
            let base = t0 + Duration::from_secs(round * 10);
            assert_eq!(
                state.record_inbound_codec_failure_at(peer, conn, kind, base),
                InboundCodecFailureAction::WeakAbuseOnly
            );
            assert_eq!(
                state.record_inbound_codec_failure_at(
                    peer,
                    conn,
                    kind,
                    base + Duration::from_secs(1)
                ),
                InboundCodecFailureAction::WeakAbuseOnly
            );
            assert_eq!(
                state.record_inbound_codec_failure_at(
                    peer,
                    conn,
                    kind,
                    base + Duration::from_secs(2)
                ),
                InboundCodecFailureAction::CloseAndStrongAbuse,
                "pure EOF/timeout failures must close and score abuse without permanent BlockPeer"
            );
        }
    }

    #[test]
    fn is_configured_peer_connection_protects_inbound_ip_peer_without_peer_id() {
        let mut state = P2PState::new(isolated_test_metrics(), 60);
        let peer = PeerId::random();
        let other_peer = PeerId::random();
        let conn = ConnectionId::new_unchecked(401);
        let configured_ip_only: Multiaddr = "/ip4/203.0.113.10/udp/3006/quic-v1".parse().unwrap();
        let inbound_ephemeral: Multiaddr = "/ip4/203.0.113.10/udp/51234/quic-v1".parse().unwrap();
        let local_addr: Multiaddr = "/ip4/127.0.0.1/udp/3006/quic-v1".parse().unwrap();

        state.track_connection(
            conn,
            peer,
            &inbound_ephemeral,
            ConnectedPoint::Listener {
                local_addr: local_addr.clone(),
                send_back_addr: inbound_ephemeral.clone(),
            },
        );
        assert!(
            state.is_configured_peer_connection(conn, peer, &[configured_ip_only], &[], &[]),
            "inbound connection from configured IP without /p2p/<peer_id> must be protected"
        );

        // If the configured multiaddr pins a DIFFERENT peer ID, IP match alone must NOT protect.
        let pinned_other: Multiaddr =
            format!("/ip4/203.0.113.10/udp/3006/quic-v1/p2p/{other_peer}")
                .parse()
                .unwrap();
        assert!(
            !state.is_configured_peer_connection(conn, peer, &[pinned_other], &[], &[]),
            "configured entry pinned to a different peer ID must not protect another peer"
        );
    }

    #[test]
    fn inbound_codec_failures_track_across_voluntary_reconnects() {
        let mut state = P2PState::new(isolated_test_metrics(), 60);
        let peer = PeerId::random();
        let conn1 = ConnectionId::new_unchecked(201);
        let conn2 = ConnectionId::new_unchecked(202);
        let t0 = Instant::now();

        assert_eq!(
            state.record_inbound_codec_failure_at(peer, conn1, std::io::ErrorKind::InvalidData, t0),
            InboundCodecFailureAction::WeakAbuseOnly
        );
        assert_eq!(
            state.record_inbound_codec_failure_at(
                peer,
                conn1,
                std::io::ErrorKind::InvalidData,
                t0 + Duration::from_secs(1)
            ),
            InboundCodecFailureAction::WeakAbuseOnly
        );
        // Peer drops conn1 voluntarily before threshold and triggers 1 more on conn2.
        assert_eq!(
            state.record_inbound_codec_failure_at(
                peer,
                conn2,
                std::io::ErrorKind::InvalidData,
                t0 + Duration::from_secs(2)
            ),
            InboundCodecFailureAction::CloseAndStrongAbuse
        );
    }
}
