use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::net::IpAddr;
use std::sync::Arc;

use libp2p::request_response::ResponseChannel;
use libp2p::{PeerId, Swarm};
use nockapp::NockAppError;
use serde_bytes::ByteBuf;
use tokio::sync::{mpsc, Mutex};
use tokio::task::JoinSet;
use tokio::time::Duration;
use tracing::{error, trace, warn, Instrument};

use crate::behaviour::NockchainBehaviour;
use crate::driver::gen2;
use crate::ip_block::{ExclusionOutcome, PeerExclusions};
use crate::messages::{NockchainRequest, NockchainResponse};
use crate::metrics::NockchainP2PMetrics;
use crate::p2p_state::{OutboundRequestContext, P2PState};
use crate::p2p_util::{log_fail2ban_ipv4, log_fail2ban_ipv6, MultiaddrExt};
use crate::tracked_join_set::TrackedJoinSet;

pub(super) fn is_fail2ban_safe_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            !v4.is_loopback()
                && !v4.is_unspecified()
                && !v4.is_link_local()
                && !v4.is_broadcast()
                && !v4.is_multicast()
        }
        IpAddr::V6(v6) => {
            let is_link_local = (v6.segments()[0] & 0xffc0) == 0xfe80;
            !v6.is_loopback() && !v6.is_unspecified() && !is_link_local && !v6.is_multicast()
        }
    }
}

#[derive(Debug)]
pub(crate) enum SwarmAction {
    SendResponse {
        channel: ResponseChannel<crate::behaviour::TransportResponse>,
        response: NockchainResponse,
    },
    QueueKernelRequest {
        peer_id: PeerId,
        request_message: ByteBuf,
    },
    SendRequest {
        peer_id: PeerId,
        request: NockchainRequest,
        request_context: Option<OutboundRequestContext>,
    },
    SendGossip {
        peer_id: PeerId,
        message: bytes::Bytes,
        span: tracing::Span,
    },
    RetryRequests {
        requests: Vec<OutboundRequestContext>,
        delay: Duration,
    },
    BlockPeer {
        peer_id: PeerId,
    },
    RecordExclusionOutcome {
        outcome: ExclusionOutcome,
        related_peers: Vec<PeerId>,
    },
}

// Only kernel effects produce gossip. A blocked recipient stays at the
// front of that one effect; the swarm can still drain a network event's
// responses, retries or exclusions before polling the next event.
#[derive(Default)]
pub(super) struct ActionBuffers {
    pub(super) effect: VecDeque<SwarmAction>,
    pub(super) network: VecDeque<SwarmAction>,
}

impl ActionBuffers {
    pub(super) fn pop_ready(
        &mut self,
        gossip: &GossipProofs,
        is_connected: impl Fn(&PeerId) -> bool,
    ) -> Option<SwarmAction> {
        // An effect can outlive its peer snapshot while waiting for queue space.
        while let Some(SwarmAction::SendGossip {
            peer_id, message, ..
        }) = self.effect.front()
        {
            if !is_connected(peer_id) {
                self.effect.pop_front();
                continue;
            }
            if !gossip.has_room(message) {
                return self.network.pop_front();
            }
            break;
        }
        self.effect.pop_front().or_else(|| self.network.pop_front())
    }
}

pub(super) enum SwarmActionDispatcher<'a> {
    Buffered(&'a mut VecDeque<SwarmAction>),
    Channel(&'a mpsc::Sender<SwarmAction>),
}

impl SwarmActionDispatcher<'_> {
    pub(super) async fn dispatch(
        &mut self,
        action: SwarmAction,
    ) -> Result<(), mpsc::error::SendError<SwarmAction>> {
        match self {
            SwarmActionDispatcher::Buffered(buffered) => {
                buffered.push_back(action);
                Ok(())
            }
            SwarmActionDispatcher::Channel(sender) => sender.send(action).await,
        }
    }
}

struct GossipJob {
    peer: PeerId,
    message: bytes::Bytes,
    span: tracing::Span,
}

impl GossipJob {
    // Only clones of the very same jam share a charge. Equal contents from
    // distinct allocations still consume separate space.
    fn shares_message(&self, message: &bytes::Bytes) -> bool {
        std::ptr::eq(self.message.as_ref(), message.as_ref())
    }
}

pub(super) struct PreparedGossip {
    context: OutboundRequestContext,
    span: tracing::Span,
}

impl PreparedGossip {
    pub(super) async fn send(
        self,
        swarm: &mut Swarm<NockchainBehaviour>,
        state: &Arc<Mutex<P2PState>>,
        metrics: &NockchainP2PMetrics,
    ) {
        // A peer can leave while the proof is running. Don't redial it for gossip.
        if swarm.is_connected(&self.context.peer_id) {
            gen2::send_outbound_request_now(swarm, state, metrics, self.context)
                .instrument(self.span)
                .await;
        }
    }
}

// One CPU job per swarm. Waiting for the previous fanout on every payload
// change stalls the swarm (including missing-tx requests) for a proof per
// recipient. Queue contiguous fanouts in order, charging every destination
// and one shared jam per run. The active proof owns its own wire buffer.
pub(super) struct GossipProofs {
    local: PeerId,
    builder: equix::EquiXBuilder,
    max_fanouts: usize,
    max_payload_bytes: usize,
    pending_fanouts: usize,
    payload_bytes: usize,
    pending: VecDeque<GossipJob>,
    active: JoinSet<Result<PreparedGossip, NockAppError>>,
}

impl GossipProofs {
    pub(super) fn new(
        local: PeerId,
        builder: equix::EquiXBuilder,
        max_fanouts: usize,
        max_pending_bytes: usize,
    ) -> Self {
        // Reserve at most one eighth for recipient slots, leaving the rest
        // for jams. VecDeque retains its allocation after pops; never grow
        // it or refund those bytes when a destination retires.
        let slots = if max_fanouts > 1 {
            max_pending_bytes / 8 / std::mem::size_of::<GossipJob>()
        } else {
            0
        };
        let pending = VecDeque::with_capacity(slots);
        let slot_bytes = pending.capacity() * std::mem::size_of::<GossipJob>();
        Self {
            local,
            builder,
            max_fanouts: max_fanouts.max(1),
            max_payload_bytes: max_pending_bytes - slot_bytes,
            pending_fanouts: 0,
            payload_bytes: 0,
            pending,
            active: JoinSet::new(),
        }
    }

    fn start(&mut self, job: GossipJob) {
        let mut builder = self.builder.clone();
        let local = self.local;
        self.active.spawn_blocking(move || {
            let GossipJob {
                peer,
                message,
                span,
            } = job;
            let request = span.in_scope(|| {
                NockchainRequest::authenticated_gossip_from_message(
                    &mut builder,
                    &local,
                    &peer,
                    ByteBuf::from(Vec::from(message)),
                )
            })?;
            Ok(PreparedGossip {
                context: OutboundRequestContext::new(peer, request),
                span,
            })
        });
    }

    // join_next is cancellation-safe: the swarm may select another event.
    pub(super) async fn next(&mut self) -> Option<Result<PreparedGossip, NockAppError>> {
        Some(match self.active.join_next().await? {
            Ok(result) => result,
            Err(error) => Err(error.into()),
        })
    }

    // Check the live swarm after select releases its borrow. Retire skipped
    // jobs exactly like dispatched jobs, including the last one in each run.
    pub(super) fn start_next(&mut self, is_connected: impl Fn(&PeerId) -> bool) {
        debug_assert!(self.active.is_empty());
        while let Some(job) = self.pending.pop_front() {
            if self
                .pending
                .front()
                .is_none_or(|next| !next.shares_message(&job.message))
            {
                self.payload_bytes -= job.message.len();
                self.pending_fanouts -= 1;
            }
            if is_connected(&job.peer) {
                self.start(job);
                break;
            }
        }
    }

    pub(super) fn has_room(&self, message: &bytes::Bytes) -> bool {
        // Even a payload too large to queue can run alone, never wedging
        // admission behind a nonexistent active proof.
        if self.active.is_empty() {
            return self.pending.is_empty();
        }
        if self.pending.len() == self.pending.capacity() {
            return false;
        }
        self.extends_last_fanout(message)
            || (self.pending_fanouts + self.active.len() < self.max_fanouts
                && message.len() <= self.max_payload_bytes - self.payload_bytes)
    }

    fn extends_last_fanout(&self, message: &bytes::Bytes) -> bool {
        self.pending
            .back()
            .is_some_and(|last| last.shares_message(message))
    }

    pub(super) fn push(&mut self, peer: PeerId, message: bytes::Bytes, span: tracing::Span) {
        debug_assert!(self.has_room(&message));
        let job = GossipJob {
            peer,
            message,
            span,
        };
        if self.active.is_empty() {
            self.start(job);
        } else {
            if !self.extends_last_fanout(&job.message) {
                self.payload_bytes += job.message.len();
                self.pending_fanouts += 1;
            }
            self.pending.push_back(job);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn process_swarm_action(
    swarm_action: SwarmAction,
    swarm: &mut Swarm<NockchainBehaviour>,
    swarm_tx: &mpsc::Sender<SwarmAction>,
    join_set: &mut TrackedJoinSet<Result<(), NockAppError>>,
    driver_state: &Arc<Mutex<P2PState>>,
    metrics: &Arc<NockchainP2PMetrics>,
    peer_exclusions: &PeerExclusions,
    equix_builder: &mut equix::EquiXBuilder,
    gossip: &mut GossipProofs,
    pending_gen2_batches: &mut BTreeMap<PeerId, gen2::PendingGen2Batch>,
    req_res_limits: gen2::ReqResRuntimeLimits,
) -> Result<(), NockAppError> {
    match swarm_action {
        SwarmAction::QueueKernelRequest {
            peer_id,
            request_message,
        } => {
            gen2::process_queue_kernel_request_action(
                peer_id, request_message, swarm, driver_state, metrics, equix_builder,
                pending_gen2_batches, req_res_limits,
            )
            .await
        }
        SwarmAction::SendRequest {
            peer_id,
            request,
            request_context,
        } => {
            gen2::process_send_request_action(
                peer_id, request, request_context, swarm, driver_state, metrics,
            )
            .await
        }
        SwarmAction::SendGossip {
            peer_id,
            message,
            span,
        } => {
            gossip.push(peer_id, message, span);
            Ok(())
        }
        SwarmAction::RetryRequests { requests, delay } => {
            gen2::spawn_retry_requests(join_set, swarm_tx, requests, delay);
            Ok(())
        }
        SwarmAction::SendResponse { channel, response } => {
            trace!("SAction: SendResponse");
            let _ = swarm.behaviour_mut().request_response.send_response(
                channel,
                crate::behaviour::TransportResponse::outgoing(response),
            );
            Ok(())
        }
        SwarmAction::BlockPeer { peer_id } => {
            warn!("SAction: Blocking peer {peer_id}");
            swarm.behaviour_mut().allow_block_list.block_peer(peer_id);
            {
                let verified_ips: BTreeSet<IpAddr> = {
                    let state = driver_state.lock().await;
                    let mut ips = BTreeSet::new();
                    if let Some(conns) = state.peer_connections.get(&peer_id) {
                        for addr in conns.values() {
                            if let Some(ip) = addr.canonical_ip_addr() {
                                ips.insert(ip);
                            }
                        }
                    }
                    if let Some(recent_addr) = state.peer_abuse_address(&peer_id) {
                        if let Some(ip) = recent_addr.canonical_ip_addr() {
                            ips.insert(ip);
                        }
                    }
                    ips
                };
                if verified_ips.is_empty() {
                    error!("Failed to get verified transport IP address for peer id: {peer_id}");
                } else {
                    for ip in verified_ips {
                        if !is_fail2ban_safe_ip(ip) || peer_exclusions.is_ip_allowlisted(&ip) {
                            trace!("Skipping non-routable or allowlisted fail2ban IP {ip} for peer {peer_id}");
                            continue;
                        }
                        match ip {
                            IpAddr::V4(v4) => log_fail2ban_ipv4(&peer_id, &v4),
                            IpAddr::V6(v6) => log_fail2ban_ipv6(&peer_id, &v6),
                        }
                    }
                }
            }
            let _ = swarm.disconnect_peer_id(peer_id);
            Ok(())
        }
        SwarmAction::RecordExclusionOutcome {
            outcome,
            related_peers,
        } => {
            super::record_exclusion_outcome(
                swarm, driver_state, peer_exclusions, metrics, outcome, &related_peers,
            )
            .await;
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use futures::FutureExt;

    use super::*;

    #[test]
    fn gossip_fanout_yields_before_proof_and_preserves_recipient_order() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .build()
            .expect("test runtime");
        rt.block_on(async {
            let (release, wait) = std::sync::mpsc::channel();
            let blocker = tokio::task::spawn_blocking(move || wait.recv());
            let local = PeerId::random();
            let peers = [PeerId::random(), PeerId::random(), PeerId::random()];
            let message = bytes::Bytes::from_static(b"shared");
            let mut proofs = GossipProofs::new(
                local,
                equix::EquiXBuilder::new(),
                2,
                2 * 8 * std::mem::size_of::<GossipJob>(),
            );
            for peer in peers {
                assert!(proofs.has_room(&message));
                proofs.push(peer, message.clone(), tracing::Span::none());
            }
            assert!(!proofs.has_room(&message));
            assert!(proofs.next().now_or_never().is_none());
            release.send(()).expect("unblock proof worker");
            blocker.await.expect("worker").expect("release");
            for (i, peer) in peers.into_iter().enumerate() {
                let prepared = proofs.next().await.expect("queued").expect("proof");
                proofs.start_next(|_| true);
                assert_eq!(prepared.context.peer_id, peer);
                let request = prepared.context.request;
                request.verify_pow(&mut equix::EquiXBuilder::new(), &peer, &local).expect("bound proof");
                assert!(matches!(request, NockchainRequest::AuthenticatedGossip { message: bytes, .. } if bytes.as_slice() == message.as_ref()));
                assert!(proofs.has_room(&message));
                assert_eq!(proofs.has_room(&bytes::Bytes::from_static(b"other")), i > 0);
            }
            assert!(proofs.next().await.is_none());
        });
    }

    #[tokio::test]
    async fn distinct_gossip_fanouts_keep_fifo_proofs_and_release_both_budgets() {
        let local = PeerId::random();
        let a = PeerId::random();
        let b = PeerId::random();
        let first = bytes::Bytes::from_static(b"first");
        let second = bytes::Bytes::from_static(b"second");
        let third = bytes::Bytes::from_static(b"third");
        let bytes = 3 * 8 * std::mem::size_of::<GossipJob>();
        let mut proofs = GossipProofs::new(local, equix::EquiXBuilder::new(), 3, bytes);
        for (peer, message) in [(a, &first), (b, &first), (b, &second), (a, &second)] {
            assert!(proofs.has_room(message));
            proofs.push(peer, message.clone(), tracing::Span::none());
        }
        assert!(!proofs.has_room(&second), "no space for another recipient");
        assert!(!proofs.has_room(&third));
        for (index, (peer, expected)) in
            [(a, &first), (b, &first), (b, &second), (a, &second), (b, &third)]
                .into_iter()
                .enumerate()
        {
            let prepared = proofs.next().await.expect("pending job").expect("proof");
            proofs.start_next(|_| true);
            assert_eq!(prepared.context.peer_id, peer);
            let request = prepared.context.request;
            request
                .verify_pow(&mut equix::EquiXBuilder::new(), &peer, &local)
                .expect("proof bound to recipient");
            assert!(
                matches!(request, NockchainRequest::AuthenticatedGossip { message, .. }
                if message.as_slice() == expected.as_ref())
            );
            if index == 0 {
                assert!(proofs.has_room(&third), "oldest queued jam was released");
                proofs.push(b, third.clone(), tracing::Span::none());
            }
        }
        assert!(proofs.next().await.is_none());
        assert_eq!(proofs.payload_bytes, 0);
        assert_eq!(proofs.pending_fanouts, 0);
    }

    #[tokio::test]
    async fn gossip_churn_skips_departed_recipients_in_fifo_order() {
        let active = PeerId::random();
        let departed = PeerId::random();
        let first_live = PeerId::random();
        let leaves_later = PeerId::random();
        let last_live = PeerId::random();
        let first = bytes::Bytes::from_static(b"first");
        let second = bytes::Bytes::from_static(b"second");
        let third = bytes::Bytes::from_static(b"third");
        let mut proofs = GossipProofs::new(
            PeerId::random(),
            equix::EquiXBuilder::new(),
            4,
            6 * 8 * std::mem::size_of::<GossipJob>(),
        );
        for (peer, message) in [
            (active, &first),
            (departed, &first),
            (first_live, &first),
            (leaves_later, &first),
            (departed, &second),
            (leaves_later, &second),
            (last_live, &third),
        ] {
            proofs.push(peer, message.clone(), tracing::Span::none());
        }

        let prepared = proofs.next().await.expect("active").expect("proof");
        assert_eq!(prepared.context.peer_id, active);
        proofs.start_next(|peer| *peer != departed);
        // The first jam still has a queued recipient.
        assert_eq!(proofs.pending_fanouts, 3);
        assert_eq!(
            proofs.payload_bytes,
            first.len() + second.len() + third.len()
        );

        let prepared = proofs.next().await.expect("first live").expect("proof");
        assert_eq!(prepared.context.peer_id, first_live);
        proofs.start_next(|peer| *peer != departed && *peer != leaves_later);
        // The rest of the first run and the entire second run have departed.
        assert_eq!(proofs.pending_fanouts, 0);
        assert_eq!(proofs.payload_bytes, 0);
        let prepared = proofs.next().await.expect("last live").expect("proof");
        assert_eq!(prepared.context.peer_id, last_live);
        assert!(proofs.next().await.is_none());
    }

    #[tokio::test]
    async fn gossip_all_departed_releases_budgets_and_resumes_blocked_effect() {
        let a = PeerId::random();
        let b = PeerId::random();
        let live = PeerId::random();
        let first = bytes::Bytes::from_static(b"first");
        let second = bytes::Bytes::from_static(b"second");
        let mut proofs = GossipProofs::new(
            PeerId::random(),
            equix::EquiXBuilder::new(),
            3,
            3 * 8 * std::mem::size_of::<GossipJob>(),
        );
        for (peer, message) in [(a, &first), (b, &first), (a, &second), (b, &second)] {
            proofs.push(peer, message.clone(), tracing::Span::none());
        }

        let mut actions = ActionBuffers::default();
        let action = |peer_id| SwarmAction::SendGossip {
            peer_id,
            message: bytes::Bytes::from_static(b"next"),
            span: tracing::Span::none(),
        };
        actions.effect.push_back(action(a));
        assert!(actions.pop_ready(&proofs, |_| false).is_none());
        assert!(actions.effect.is_empty(), "next effect can be polled");

        let connected = |peer: &PeerId| *peer == live;
        actions.effect.push_back(action(live));
        assert!(actions.pop_ready(&proofs, connected).is_none());
        let prepared = proofs.next().await.expect("in flight").expect("proof");
        assert_eq!(prepared.context.peer_id, a);
        proofs.start_next(connected);
        assert!(matches!(proofs.next().now_or_never(), Some(None)));
        assert_eq!(proofs.pending_fanouts, 0);
        assert_eq!(proofs.payload_bytes, 0);

        let Some(SwarmAction::SendGossip {
            peer_id,
            message,
            span,
        }) = actions.pop_ready(&proofs, connected)
        else {
            panic!("live effect must resume without another proof completion");
        };
        proofs.push(peer_id, message, span);
        assert!(proofs.has_room(&bytes::Bytes::from(vec![0; proofs.max_payload_bytes])));
        let prepared = proofs.next().await.expect("resumed").expect("proof");
        assert_eq!(prepared.context.peer_id, live);
    }

    #[tokio::test]
    async fn gossip_queue_counts_distinct_allocations_and_runs_oversize_alone() {
        let local = PeerId::random();
        let peer = PeerId::random();
        let message = bytes::Bytes::from_static(b"same");
        let other = bytes::Bytes::copy_from_slice(&message);
        let budget = 2 * 8 * std::mem::size_of::<GossipJob>();
        let mut proofs = GossipProofs::new(local, equix::EquiXBuilder::new(), 2, budget);
        proofs.push(peer, message.clone(), tracing::Span::none());
        proofs.push(peer, message.clone(), tracing::Span::none());
        assert!(proofs.has_room(&message));
        assert!(!proofs.has_room(&other), "fanout slots exhausted");
        proofs.next().await.expect("active").expect("proof");
        proofs.start_next(|_| true);
        assert!(proofs.has_room(&other));
        // Popping the last queued job releases its jam, not the backing array.
        let remaining = budget - proofs.pending.capacity() * std::mem::size_of::<GossipJob>();
        assert!(proofs.has_room(&bytes::Bytes::from(vec![5; remaining])));
        let large = bytes::Bytes::from(vec![5; remaining + 1]);
        assert!(!proofs.has_room(&large));
        proofs.next().await.expect("last queued").expect("proof");
        assert!(proofs.has_room(&large));
        proofs.push(peer, large, tracing::Span::none());
        let prepared = proofs.next().await.expect("direct").expect("proof");
        assert_eq!(prepared.context.peer_id, peer);
    }
}
