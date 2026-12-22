use std::convert::Infallible;
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use libp2p::core::transport::PortUse;
use libp2p::core::Endpoint;
use libp2p::swarm::behaviour::toggle::Toggle;
use libp2p::swarm::{
    dummy, ConnectionDenied, ConnectionId, FromSwarm, NetworkBehaviour, THandler, THandlerInEvent,
    THandlerOutEvent, ToSwarm,
};
use libp2p::{
    allow_block_list, connection_limits, identify, kad, memory_connection_limits, ping,
    request_response, Multiaddr, PeerId,
};
use tokio::sync::mpsc;

use crate::config::LibP2PConfig;
use crate::ip_block::{self, PeerExclusions};
use crate::messages::{NockchainRequest, NockchainResponse};

pub(crate) mod codec;
mod recovery;

/// Application response with local-only accounting for a successfully decoded stream.
#[derive(Debug, Clone)]
pub struct TransportResponse {
    pub message: NockchainResponse,
    pub received_bytes: Option<usize>,
}

impl TransportResponse {
    pub fn outgoing(message: NockchainResponse) -> Self {
        Self {
            message,
            received_bytes: None,
        }
    }
}

pub(crate) fn request_response_protocols(
    _libp2p_config: &LibP2PConfig,
) -> Vec<(libp2p::StreamProtocol, request_response::ProtocolSupport)> {
    vec![(
        libp2p::StreamProtocol::new(LibP2PConfig::req_res_protocol_version()),
        request_response::ProtocolSupport::Full,
    )]
}

pub(crate) fn build_request_response_behaviour(
    libp2p_config: &LibP2PConfig,
) -> request_response::Behaviour<codec::NockchainCodec> {
    let request_response_config = request_response::Config::default()
        .with_max_concurrent_streams(libp2p_config.request_response_max_concurrent_streams())
        .with_request_timeout(libp2p_config.request_response_timeout());
    let request_response_codec = codec::NockchainCodec::default()
        .set_request_size_maximum(libp2p_config.gen2_batch_max_bytes() as u64)
        .set_response_size_maximum(libp2p_config.gen2_batch_max_bytes() as u64);

    request_response::Behaviour::with_codec(
        request_response_codec,
        request_response_protocols(libp2p_config),
        request_response_config,
    )
}

const INBOUND_CODEC_FAILURE_CHANNEL_CAPACITY: usize = 512;

struct ConnectionContextGuard {
    slot: Arc<Mutex<Option<(PeerId, ConnectionId)>>>,
}

impl ConnectionContextGuard {
    fn set(
        slot: &Arc<Mutex<Option<(PeerId, ConnectionId)>>>,
        peer: PeerId,
        conn: ConnectionId,
    ) -> Self {
        *slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner()) = Some((peer, conn));
        Self {
            slot: Arc::clone(slot),
        }
    }
}

impl Drop for ConnectionContextGuard {
    fn drop(&mut self) {
        self.slot
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
    }
}

/// Thin wrapper around `request_response::Behaviour<NockchainCodec>` that binds each
/// established connection's `(PeerId, ConnectionId)` onto the cloned codec handler so
/// inbound `read_request` failures are attributed even when `libp2p-request-response`
/// drops them before emitting `Event::InboundFailure`.
pub(crate) struct CodecReportingRequestResponse {
    inner: request_response::Behaviour<codec::NockchainCodec>,
    next_connection_context: Arc<Mutex<Option<(PeerId, ConnectionId)>>>,
}

impl CodecReportingRequestResponse {
    fn new(
        libp2p_config: &LibP2PConfig,
        failure_tx: mpsc::Sender<codec::InboundReadFailure>,
    ) -> Self {
        let next_connection_context = Arc::new(Mutex::new(None));
        let request_response_config = request_response::Config::default()
            .with_max_concurrent_streams(libp2p_config.request_response_max_concurrent_streams())
            .with_request_timeout(libp2p_config.request_response_timeout());
        let request_response_codec = codec::NockchainCodec::default()
            .set_request_size_maximum(libp2p_config.gen2_batch_max_bytes() as u64)
            .set_response_size_maximum(libp2p_config.gen2_batch_max_bytes() as u64)
            .set_outbound_response_read_timeout(libp2p_config.request_response_timeout())
            .with_inbound_failure_reporter(Arc::clone(&next_connection_context), failure_tx);

        let inner = request_response::Behaviour::with_codec(
            request_response_codec,
            request_response_protocols(libp2p_config),
            request_response_config,
        );
        Self {
            inner,
            next_connection_context,
        }
    }
}

impl Deref for CodecReportingRequestResponse {
    type Target = request_response::Behaviour<codec::NockchainCodec>;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

impl DerefMut for CodecReportingRequestResponse {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.inner
    }
}

impl NetworkBehaviour for CodecReportingRequestResponse {
    type ConnectionHandler =
        <request_response::Behaviour<codec::NockchainCodec> as NetworkBehaviour>::ConnectionHandler;
    type ToSwarm =
        <request_response::Behaviour<codec::NockchainCodec> as NetworkBehaviour>::ToSwarm;

    fn handle_pending_inbound_connection(
        &mut self,
        connection_id: ConnectionId,
        local_addr: &Multiaddr,
        remote_addr: &Multiaddr,
    ) -> Result<(), ConnectionDenied> {
        self.inner
            .handle_pending_inbound_connection(connection_id, local_addr, remote_addr)
    }

    fn handle_established_inbound_connection(
        &mut self,
        connection_id: ConnectionId,
        peer: PeerId,
        local_addr: &Multiaddr,
        remote_addr: &Multiaddr,
    ) -> Result<THandler<Self>, ConnectionDenied> {
        let _guard =
            ConnectionContextGuard::set(&self.next_connection_context, peer, connection_id);
        self.inner
            .handle_established_inbound_connection(connection_id, peer, local_addr, remote_addr)
    }

    fn handle_pending_outbound_connection(
        &mut self,
        connection_id: ConnectionId,
        maybe_peer: Option<PeerId>,
        addresses: &[Multiaddr],
        effective_role: Endpoint,
    ) -> Result<Vec<Multiaddr>, ConnectionDenied> {
        self.inner.handle_pending_outbound_connection(
            connection_id, maybe_peer, addresses, effective_role,
        )
    }

    fn handle_established_outbound_connection(
        &mut self,
        connection_id: ConnectionId,
        peer: PeerId,
        remote_address: &Multiaddr,
        role_override: Endpoint,
        port_use: PortUse,
    ) -> Result<THandler<Self>, ConnectionDenied> {
        let _guard =
            ConnectionContextGuard::set(&self.next_connection_context, peer, connection_id);
        self.inner.handle_established_outbound_connection(
            connection_id, peer, remote_address, role_override, port_use,
        )
    }

    fn on_swarm_event(&mut self, event: FromSwarm) {
        self.inner.on_swarm_event(event);
    }

    fn on_connection_handler_event(
        &mut self,
        peer_id: PeerId,
        connection_id: ConnectionId,
        event: THandlerOutEvent<Self>,
    ) {
        self.inner
            .on_connection_handler_event(peer_id, connection_id, event);
    }

    fn poll(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<ToSwarm<Self::ToSwarm, THandlerInEvent<Self>>> {
        self.inner.poll(cx)
    }
}

pub(crate) struct InboundCodecFailureBehaviour {
    rx: mpsc::Receiver<codec::InboundReadFailure>,
}

impl InboundCodecFailureBehaviour {
    fn new(rx: mpsc::Receiver<codec::InboundReadFailure>) -> Self {
        Self { rx }
    }
}

impl NetworkBehaviour for InboundCodecFailureBehaviour {
    type ConnectionHandler = dummy::ConnectionHandler;
    type ToSwarm = codec::InboundReadFailure;

    fn handle_established_inbound_connection(
        &mut self,
        _: ConnectionId,
        _: PeerId,
        _: &Multiaddr,
        _: &Multiaddr,
    ) -> Result<THandler<Self>, ConnectionDenied> {
        Ok(dummy::ConnectionHandler)
    }

    fn handle_established_outbound_connection(
        &mut self,
        _: ConnectionId,
        _: PeerId,
        _: &Multiaddr,
        _: Endpoint,
        _: PortUse,
    ) -> Result<THandler<Self>, ConnectionDenied> {
        Ok(dummy::ConnectionHandler)
    }

    fn on_swarm_event(&mut self, _: FromSwarm) {}

    fn on_connection_handler_event(
        &mut self,
        _: PeerId,
        _: ConnectionId,
        event: THandlerOutEvent<Self>,
    ) {
        match event {}
    }

    fn poll(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<ToSwarm<Self::ToSwarm, THandlerInEvent<Self>>> {
        match self.rx.poll_recv(cx) {
            Poll::Ready(Some(failure)) => Poll::Ready(ToSwarm::GenerateEvent(failure)),
            Poll::Ready(None) | Poll::Pending => Poll::Pending,
        }
    }
}

#[derive(NetworkBehaviour)]
#[behaviour(to_swarm = "NockchainEvent")]
/** Composed [NetworkBehaviour] implementation for Nockchain */
pub(crate) struct NockchainBehaviour {
    pub recovery: recovery::RecoverySlot,
    /// Allows nodes to connect via just IP and port and exchange pubkeys
    identify: identify::Behaviour,
    /// Connectivity testing
    ping: ping::Behaviour,
    /// Peer discovery via a DHT
    pub kad: ip_block::IpFilteredKad,
    /// Peer banning (by peer id)
    pub allow_block_list: allow_block_list::Behaviour<allow_block_list::BlockedPeers>,
    /// Connection gating by IP (deny banned IPs regardless of peer id)
    pub ip_block: ip_block::Behaviour,
    /// Peer whitelisting
    pub allow_peers: Toggle<allow_block_list::Behaviour<allow_block_list::AllowedPeers>>,
    /// Connection limiting
    connection_limits: connection_limits::Behaviour,
    /// Memory connection limits
    memory_connection_limits: Toggle<memory_connection_limits::Behaviour>,
    /// Peer store for tracking peer information (including addresses)
    pub peer_store: libp2p::peer_store::Behaviour<libp2p::peer_store::memory_store::MemoryStore>,
    /// Surfaces sender-attributed inbound `read_request` codec failures into the Swarm event loop.
    inbound_codec_failures: InboundCodecFailureBehaviour,
    /// Keep request-response after all admission gates: its established hook
    /// records a connection before returning the handler.
    pub request_response: CodecReportingRequestResponse,
}

impl NockchainBehaviour {
    pub(crate) fn pre_new(
        libp2p_config: LibP2PConfig,
        allowed: Option<allow_block_list::Behaviour<allow_block_list::AllowedPeers>>,
        limits: connection_limits::ConnectionLimits,
        memory_limits: Option<memory_connection_limits::Behaviour>,
        peer_exclusions: PeerExclusions,
    ) -> impl FnOnce(&libp2p::identity::Keypair) -> Self {
        move |keypair: &libp2p::identity::Keypair| {
            let peer_id = libp2p::identity::PeerId::from_public_key(&keypair.public());

            let identify_config = identify::Config::new(
                String::from(LibP2PConfig::identify_protocol_version()),
                keypair.public(),
            )
            .with_interval(libp2p_config.identify_interval())
            .with_hide_listen_addrs(true) // Advertise only externally corroborated addresses.
            .with_cache_size(0); // Never auto-cache unverified remote listen_addrs into peer_store.
            let identify_behaviour = identify::Behaviour::new(identify_config);

            let memory_store = kad::store::MemoryStore::new(peer_id);

            let mut kad_config = kad::Config::new(libp2p::StreamProtocol::new(
                LibP2PConfig::kad_protocol_version(),
            ));
            kad_config.set_max_packet_size(16 * 1024 * 4);
            let kad_behaviour = kad::Behaviour::with_config(peer_id, memory_store, kad_config);

            let (inbound_codec_failure_tx, inbound_codec_failure_rx) =
                mpsc::channel(INBOUND_CODEC_FAILURE_CHANNEL_CAPACITY);
            let request_response_behaviour =
                CodecReportingRequestResponse::new(&libp2p_config, inbound_codec_failure_tx);
            let connection_limits_behaviour = connection_limits::Behaviour::new(limits);
            let memory_connection_limits =
                Toggle::<memory_connection_limits::Behaviour>::from(memory_limits);

            let allow_peers =
                Toggle::<allow_block_list::Behaviour<allow_block_list::AllowedPeers>>::from(
                    allowed,
                );
            let peer_store_config = libp2p::peer_store::memory_store::Config::default();
            let record_capacity = libp2p_config.peer_store_record_capacity;
            let peer_store_config = peer_store_config.set_record_capacity(record_capacity);
            let peer_store_memory =
                libp2p::peer_store::memory_store::MemoryStore::new(peer_store_config);

            let peer_store_behaviour = libp2p::peer_store::Behaviour::new(peer_store_memory);
            NockchainBehaviour {
                recovery: recovery::RecoverySlot::new(libp2p_config.connection_timeout()),
                ping: ping::Behaviour::default(),
                identify: identify_behaviour,
                kad: ip_block::IpFilteredKad::new(kad_behaviour, peer_exclusions.clone()),
                allow_block_list: allow_block_list::Behaviour::default(),
                ip_block: ip_block::Behaviour::new(peer_exclusions),
                allow_peers,
                inbound_codec_failures: InboundCodecFailureBehaviour::new(inbound_codec_failure_rx),
                request_response: request_response_behaviour,
                connection_limits: connection_limits_behaviour,
                memory_connection_limits,
                peer_store: peer_store_behaviour,
            }
        }
    }
}

// TODO: We need to box identify::Event but we are on stable so no boxed patterns.
#[derive(Debug)]
#[allow(dead_code)]
#[allow(clippy::large_enum_variant)]
/** Events that can be emitted by the swarm running [NockchainBehaviour] */
pub enum NockchainEvent {
    /// Received or sent identify message
    Identify(identify::Event),
    /// Received or failed ping
    Ping(ping::Event),
    /// DHT state changes
    Kad(kad::Event),
    /// Request or response received from peer
    RequestResponse(request_response::Event<NockchainRequest, TransportResponse>),
    /// Peer store events
    PeerStore(libp2p::peer_store::memory_store::Event),
    /// Transport resolved or changed the remote connection endpoint.
    ConnectionAddressChanged {
        peer_id: PeerId,
        connection_id: ConnectionId,
        address: Multiaddr,
    },
    /// Sender-attributed inbound `read_request` codec failure.
    InboundCodecFailure(codec::InboundReadFailure),
}

impl From<identify::Event> for NockchainEvent {
    fn from(event: identify::Event) -> Self {
        Self::Identify(event)
    }
}

impl From<ping::Event> for NockchainEvent {
    fn from(event: ping::Event) -> Self {
        Self::Ping(event)
    }
}

impl From<kad::Event> for NockchainEvent {
    fn from(event: kad::Event) -> Self {
        Self::Kad(event)
    }
}

impl From<Infallible> for NockchainEvent {
    fn from(i: Infallible) -> Self {
        match i {}
    }
}

impl From<recovery::ConnectionAddressChange> for NockchainEvent {
    fn from(event: recovery::ConnectionAddressChange) -> Self {
        Self::ConnectionAddressChanged {
            peer_id: event.peer_id,
            connection_id: event.connection_id,
            address: event.address,
        }
    }
}

impl From<request_response::Event<NockchainRequest, TransportResponse>> for NockchainEvent {
    fn from(event: request_response::Event<NockchainRequest, TransportResponse>) -> Self {
        Self::RequestResponse(event)
    }
}

impl From<libp2p::peer_store::memory_store::Event> for NockchainEvent {
    fn from(event: libp2p::peer_store::memory_store::Event) -> Self {
        Self::PeerStore(event)
    }
}

impl From<codec::InboundReadFailure> for NockchainEvent {
    fn from(event: codec::InboundReadFailure) -> Self {
        Self::InboundCodecFailure(event)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_response_supports_only_gen2() {
        let protocols = request_response_protocols(&LibP2PConfig::default());

        assert_eq!(protocols.len(), 1);
        assert_eq!(
            protocols[0].0.as_ref(),
            LibP2PConfig::req_res_protocol_version()
        );
        assert!(protocols[0].1.inbound());
        assert!(protocols[0].1.outbound());
    }
}
