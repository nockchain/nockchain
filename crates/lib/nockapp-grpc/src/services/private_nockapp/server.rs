use std::net::SocketAddr;
use std::pin::Pin;

use futures::Stream;
use nockapp::driver::{NockAppHandle, PokeResult};
use nockapp::noun::slab::NounSlab;
use nockchain_types::tx_engine::v1::{Balance, BalanceUpdate, Hash};
use nockvm::ext::AtomExt;
use nockvm::noun::{Atom, NounAllocator, D, T};
use noun_serde::NounDecode;
use tokio::sync::broadcast::error::RecvError;
use tokio_stream::wrappers::ReceiverStream;
use tonic::transport::Server;
use tonic::{Request, Response, Status};
use tonic_health::server::health_reporter;
use tonic_reflection::server::Builder as ReflectionBuilder;
use tracing::{debug, error, info, warn};

use crate::error::{NockAppGrpcError, Result};
use crate::pb::common::v1::{wire_tag, ErrorCode, ErrorStatus, Wire};
use crate::pb::common::v2::Balance as PbBalance;
use crate::pb::private::v1::nock_app_service_server::{
    NockAppService as PrivateNockApp, NockAppServiceServer as PrivateNockAppServer,
};
use crate::pb::private::v1::*;
use crate::wire_conversion::grpc_wire_to_nockapp;

pub const PRIVATE_GRPC_AUTH_TOKEN_ENV: &str = "NOCKCHAIN_PRIVATE_GRPC_AUTH_TOKEN";
pub const PRIVATE_GRPC_MINER_TOKEN_ENV: &str = "NOCKCHAIN_PRIVATE_GRPC_MINER_TOKEN";
pub const PRIVATE_GRPC_BRIDGE_READER_TOKEN_ENV: &str = "NOCKCHAIN_PRIVATE_GRPC_BRIDGE_READER_TOKEN";
/// Explicit opt-out from bearer authentication. Without an operator token the
/// server refuses to start unless this is set (or the equivalent node CLI flag
/// `--allow-unauthenticated-private-grpc` is passed); every caller is then an
/// operator, which is only acceptable for a single-user loopback deployment.
pub const PRIVATE_GRPC_ALLOW_UNAUTHENTICATED_ENV: &str =
    "NOCKCHAIN_ALLOW_UNAUTHENTICATED_PRIVATE_GRPC";
pub const PRIVATE_GRPC_AUTH_HEADER: &str = "x-nockchain-private-token";
const PRIVATE_GRPC_MIN_TOKEN_LEN: usize = 32;
// Bounded JAM cue budgets for the restricted Miner role so a compromised miner
// token cannot submit a compact DAG bomb that exhausts node memory or CPU
// before payload authorization runs. Sized to match network block/proof limits.
const PRIVATE_MINER_CUE_MAX_NODES: usize = 1_000_000;
const PRIVATE_MINER_CUE_MAX_DEPTH: usize = 65_536;
const PRIVATE_MINER_CUE_MAX_LOGICAL_NODES: usize = 16_000_000;

fn decode_poke_payload(
    role: PrivateRole,
    payload: &[u8],
) -> std::result::Result<NounSlab, nockapp::noun::slab::CueError> {
    let mut payload_slab = NounSlab::new();
    let _payload_noun = if role == PrivateRole::Miner {
        let mut remaining_nodes = PRIVATE_MINER_CUE_MAX_NODES;
        payload_slab.cue_into_with_node_and_logical_budget(
            payload, &mut remaining_nodes, PRIVATE_MINER_CUE_MAX_DEPTH,
            PRIVATE_MINER_CUE_MAX_LOGICAL_NODES,
        )?
    } else {
        super::cue_private_payload(&mut payload_slab, payload)?
    };
    Ok(payload_slab)
}

/// Validated startup snapshot. Credentials are intentionally not `Debug` and
/// cannot change between node initialization and the server task starting.
pub struct PrivateGrpcServerConfig {
    addr: SocketAddr,
    operator: Option<String>,
    miner: Option<String>,
    bridge_reader: Option<String>,
    allow_unauthenticated: bool,
}

impl PrivateGrpcServerConfig {
    pub fn new(
        addr: SocketAddr,
        operator: Option<String>,
        miner: Option<String>,
        allow_unauthenticated: bool,
    ) -> Result<Self> {
        let config = Self {
            addr,
            operator: operator.filter(|token| !token.is_empty()),
            miner: miner.filter(|token| !token.is_empty()),
            bridge_reader: None,
            allow_unauthenticated,
        };
        config.validate()?;
        Ok(config)
    }

    pub fn with_bridge_reader(mut self, bridge_reader: Option<String>) -> Result<Self> {
        self.bridge_reader = bridge_reader.filter(|token| !token.is_empty());
        self.validate()?;
        Ok(self)
    }

    /// Resolve environment policy once, before starting the kernel or drivers.
    pub fn from_env(addr: SocketAddr, allow_unauthenticated: bool) -> Result<Self> {
        Self::from_env_reader(addr, allow_unauthenticated, |name| {
            match std::env::var(name) {
                Ok(value) => Ok(Some(value)),
                Err(std::env::VarError::NotPresent) => Ok(None),
                Err(std::env::VarError::NotUnicode(_)) => Err(NockAppGrpcError::InvalidRequest(
                    format!("{name} must contain valid UTF-8"),
                )),
            }
        })
    }

    fn from_env_reader(
        addr: SocketAddr,
        allow_unauthenticated: bool,
        mut read: impl FnMut(&str) -> Result<Option<String>>,
    ) -> Result<Self> {
        let operator = read(PRIVATE_GRPC_AUTH_TOKEN_ENV)?;
        let miner = read(PRIVATE_GRPC_MINER_TOKEN_ENV)?;
        let bridge_reader = read(PRIVATE_GRPC_BRIDGE_READER_TOKEN_ENV)?;
        let policy = read(PRIVATE_GRPC_ALLOW_UNAUTHENTICATED_ENV)?;
        Self::new(
            addr,
            operator,
            miner,
            allow_unauthenticated || allow_unauthenticated_flag_enabled(policy.as_deref()),
        )?
        .with_bridge_reader(bridge_reader)
    }

    pub fn validate(&self) -> Result<()> {
        validate_private_server_config(
            self.addr,
            self.operator.as_deref(),
            self.miner.as_deref(),
            self.bridge_reader.as_deref(),
            self.allow_unauthenticated,
        )
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PrivateRole {
    Operator,
    Miner,
    BridgeReader,
}

fn token_matches(expected: &[u8], supplied: &[u8]) -> bool {
    if expected.len() != supplied.len() {
        return false;
    }
    expected
        .iter()
        .zip(supplied)
        .fold(0u8, |difference, (left, right)| difference | (left ^ right))
        == 0
}

fn operator_token_valid(operator: &str) -> bool {
    operator.len() >= PRIVATE_GRPC_MIN_TOKEN_LEN
}

fn miner_role_tokens_valid(operator: Option<&str>, miner: &str) -> bool {
    miner.len() >= PRIVATE_GRPC_MIN_TOKEN_LEN
        && operator.is_some_and(|operator| operator_token_valid(operator) && operator != miner)
}

/// Parse the `NOCKCHAIN_ALLOW_UNAUTHENTICATED_PRIVATE_GRPC` opt-out. Only an
/// explicit affirmative value enables it; an empty or unrelated value does not.
pub fn allow_unauthenticated_flag_enabled(value: Option<&str>) -> bool {
    matches!(
        value.map(str::trim),
        Some("1") | Some("true") | Some("TRUE") | Some("yes") | Some("YES")
    )
}

fn validate_private_server_config(
    addr: SocketAddr,
    operator: Option<&str>,
    miner: Option<&str>,
    bridge_reader: Option<&str>,
    allow_unauthenticated: bool,
) -> Result<()> {
    if let Some(operator) = operator {
        if !operator_token_valid(operator) {
            return Err(NockAppGrpcError::InvalidRequest(format!(
                "{PRIVATE_GRPC_AUTH_TOKEN_ENV} must be at least {PRIVATE_GRPC_MIN_TOKEN_LEN} characters"
            )));
        }
    }
    if let Some(miner) = miner {
        if !miner_role_tokens_valid(operator, miner) {
            return Err(NockAppGrpcError::InvalidRequest(format!(
                "{PRIVATE_GRPC_MINER_TOKEN_ENV} requires distinct operator and miner tokens of at least {PRIVATE_GRPC_MIN_TOKEN_LEN} characters each"
            )));
        }
    }
    if let Some(bridge_reader) = bridge_reader {
        let distinct_from_miner = miner.is_none_or(|m| m != bridge_reader);
        if !miner_role_tokens_valid(operator, bridge_reader) || !distinct_from_miner {
            return Err(NockAppGrpcError::InvalidRequest(format!(
                "{PRIVATE_GRPC_BRIDGE_READER_TOKEN_ENV} requires a distinct token of at least {PRIVATE_GRPC_MIN_TOKEN_LEN} characters alongside a valid operator token"
            )));
        }
    }
    if operator.is_none() && !allow_unauthenticated {
        return Err(NockAppGrpcError::InvalidRequest(format!(
            "private gRPC requires {PRIVATE_GRPC_AUTH_TOKEN_ENV}; set \
             --allow-unauthenticated-private-grpc or {PRIVATE_GRPC_ALLOW_UNAUTHENTICATED_ENV}=1 \
             to serve a loopback-only node without bearer authentication"
        )));
    }
    if !addr.ip().is_loopback() {
        return Err(NockAppGrpcError::InvalidRequest(format!(
            "private gRPC must bind loopback, not {addr}; use an encrypted tunnel for remote clients"
        )));
    }
    Ok(())
}

fn role_for_token(
    operator: Option<&str>,
    miner: Option<&str>,
    bridge_reader: Option<&str>,
    allow_unauthenticated: bool,
    supplied: &[u8],
) -> Option<PrivateRole> {
    if operator.is_none() && miner.is_none() && bridge_reader.is_none() {
        return allow_unauthenticated.then_some(PrivateRole::Operator);
    }
    if operator.is_some_and(|expected| token_matches(expected.as_bytes(), supplied)) {
        return Some(PrivateRole::Operator);
    }
    if miner.is_some_and(|expected| token_matches(expected.as_bytes(), supplied)) {
        return Some(PrivateRole::Miner);
    }
    if bridge_reader.is_some_and(|expected| token_matches(expected.as_bytes(), supplied)) {
        return Some(PrivateRole::BridgeReader);
    }
    None
}

/// Maximum number of blocks in an inclusive `heaviest-chain-blocks-range` peek
/// for `PrivateRole::BridgeReader`. Matches bridge batching (`NOCK_BLOCK_BATCH_SIZE = 64`)
/// while preventing unbounded kernel iteration and memory amplification.
pub const MAX_BRIDGE_READER_BLOCKS_RANGE: u64 = 64;

const PRIVATE_GRPC_MAX_DECODE_BYTES: usize = 4 * 1024 * 1024;
const PRIVATE_GRPC_MAX_ENCODE_BYTES: usize = 16 * 1024 * 1024;
const BALANCE_PAGE_SIZE: usize = 128;
/// Tight path cue bounds for `PrivateRole::BridgeReader` peeks (at most 3 short
/// atoms such as `[%block-transaction <b58-hash> <b58-hash> ~]`). Enforced before
/// `cue` so a compromised bridge-reader token cannot allocate 4M-node slabs per request.
const PRIVATE_BRIDGE_READER_PATH_MAX_BYTES: usize = 1024;
const PRIVATE_BRIDGE_READER_PATH_MAX_NODES: usize = 32;
const PRIVATE_BRIDGE_READER_PATH_MAX_DEPTH: usize = 8;
const PRIVATE_BRIDGE_READER_PATH_MAX_LOGICAL_NODES: usize = 32;
/// Maximum canonical base58 width for a `CheetahPoint` (`ceil(97 * 8 / log2(58)) = 133`).
const MAX_CHEETAH_PUBKEY_BASE58_LEN: usize = 133;

fn decode_peek_path(role: PrivateRole, path: &[u8]) -> std::result::Result<NounSlab, String> {
    let mut slab = NounSlab::new();
    if role == PrivateRole::BridgeReader {
        if path.len() > PRIVATE_BRIDGE_READER_PATH_MAX_BYTES {
            return Err(format!(
                "bridge-reader peek path exceeds {} bytes",
                PRIVATE_BRIDGE_READER_PATH_MAX_BYTES
            ));
        }
        let mut remaining_nodes = PRIVATE_BRIDGE_READER_PATH_MAX_NODES;
        slab.cue_into_with_node_and_logical_budget(
            path, &mut remaining_nodes, PRIVATE_BRIDGE_READER_PATH_MAX_DEPTH,
            PRIVATE_BRIDGE_READER_PATH_MAX_LOGICAL_NODES,
        )
        .map_err(|e| format!("JAM decoding for path failed: {:?}", e))?;
    } else {
        super::cue_private_payload(&mut slab, path)
            .map_err(|e| format!("JAM decoding for path failed: {:?}", e))?;
    }
    Ok(slab)
}

/// Allowlist of read-only chain-state peek paths permitted for `PrivateRole::BridgeReader`.
/// Rejects arbitrary kernel peeks, non-atom elements, improper lists, unexpected arity,
/// invalid or oversized base58 arguments, and unbounded block ranges.
fn bridge_reader_peek_allowed(slab: &NounSlab) -> bool {
    let space = slab.noun_space();
    let mut cursor = unsafe { *slab.root() };
    let mut parts = Vec::with_capacity(3);
    while let Ok(cell) = cursor.in_space(&space).as_cell() {
        if parts.len() >= 3 {
            return false;
        }
        let (head, tail) = cell.head_tail();
        if head.as_atom().is_err() {
            return false;
        }
        parts.push(head);
        cursor = tail.noun();
    }
    if cursor.in_space(&space).as_atom().and_then(|a| a.as_u64()) != Ok(0) {
        return false;
    }
    let Some(root) = parts.first() else {
        return false;
    };
    let based_u64 = |idx: usize| -> Option<u64> {
        let value = parts.get(idx)?.as_atom().ok()?.as_u64().ok()?;
        nockchain_math::belt::based_check(value).then_some(value)
    };
    let with_atom_cord = |idx: usize, max_bytes: usize, check: fn(&str) -> bool| -> bool {
        let Some(atom) = parts.get(idx).and_then(|part| part.as_atom().ok()) else {
            return false;
        };
        let bytes = atom.as_ne_bytes();
        let trimmed = match bytes.iter().rposition(|&b| b != 0) {
            Some(last) => &bytes[..=last],
            None => &bytes[..0],
        };
        if trimmed.is_empty() || trimmed.len() > max_bytes || trimmed.contains(&0) {
            return false;
        }
        std::str::from_utf8(trimmed).is_ok_and(check)
    };
    let valid_b58_hash = |idx: usize| -> bool {
        with_atom_cord(idx, Hash::MAX_BASE58_LEN, |s| Hash::from_base58(s).is_ok())
    };
    let valid_b58_pubkey = |idx: usize| -> bool {
        with_atom_cord(idx, MAX_CHEETAH_PUBKEY_BASE58_LEN, |s| {
            nockchain_math::crypto::cheetah::CheetahPoint::from_base58(s).is_ok()
        })
    };
    match parts.len() {
        1 => root.eq_bytes("blockchain-constants") || root.eq_bytes("heaviest-chain"),
        2 => {
            if root.eq_bytes("heavy-n") {
                based_u64(1).is_some()
            } else if root.eq_bytes("block-transactions") || root.eq_bytes("balance-by-first-name")
            {
                valid_b58_hash(1)
            } else if root.eq_bytes("balance-by-pubkey") {
                valid_b58_pubkey(1)
            } else {
                false
            }
        }
        3 => {
            if root.eq_bytes("heaviest-chain-blocks-range") {
                let (Some(start), Some(end)) = (based_u64(1), based_u64(2)) else {
                    return false;
                };
                start <= end && end - start < MAX_BRIDGE_READER_BLOCKS_RANGE
            } else if root.eq_bytes("block-transaction") {
                valid_b58_hash(1) && valid_b58_hash(2)
            } else {
                false
            }
        }
        _ => false,
    }
}

fn balance_peek_path(role: PrivateRole, first_name: &str) -> std::result::Result<NounSlab, Status> {
    if !matches!(role, PrivateRole::Operator | PrivateRole::BridgeReader) {
        return Err(Status::permission_denied(
            "miner token cannot read balances",
        ));
    }
    Hash::from_base58(first_name)
        .map_err(|_| Status::invalid_argument("expected a canonical base58 first name"))?;

    let mut slab = NounSlab::new();
    let tag = Atom::from_bytes(&mut slab, b"balance-by-first-name").as_noun();
    let name = Atom::from_bytes(&mut slab, first_name.as_bytes()).as_noun();
    let path = T(&mut slab, &[tag, name, D(0)]);
    slab.set_root(path);
    Ok(slab)
}

fn decode_balance_peek(result: Option<NounSlab>) -> Result<BalanceUpdate> {
    let slab = result.ok_or(NockAppGrpcError::PeekFailed)?;
    // SAFETY: the slab owns the root and stays alive until the owned update is decoded.
    let root = unsafe { slab.root() };
    Option::<Option<BalanceUpdate>>::from_noun(root, &slab.noun_space())?
        .flatten()
        .ok_or(NockAppGrpcError::PeekReturnedNoData)
}

fn balance_pages(update: BalanceUpdate) -> impl Iterator<Item = PbBalance> {
    let mut notes = update.notes.0.into_iter();
    let pages = notes.len().div_ceil(BALANCE_PAGE_SIZE).max(1);
    (0..pages).map(move |_| {
        PbBalance::from(BalanceUpdate {
            height: update.height.clone(),
            block_id: update.block_id.clone(),
            notes: Balance(notes.by_ref().take(BALANCE_PAGE_SIZE).collect()),
        })
    })
}

fn miner_wire_allowed(pid: i32, wire: Option<&Wire>) -> bool {
    let Some(wire) = wire else { return false };
    pid == 1
        && wire.version == 1
        && matches!(wire.source.as_str(), "ai-pow-miner" | "zk-pow-miner")
        && wire.tags.len() == 1
        && matches!(wire.tags[0].value.as_ref(), Some(wire_tag::Value::Text(tag)) if tag == "mined")
}

fn miner_payload_allowed(slab: &NounSlab, source: &str) -> bool {
    let root = unsafe { *slab.root() };
    let space = slab.noun_space();
    let Ok(command) = root.in_space(&space).as_cell() else {
        return false;
    };
    let Ok(pow) = command.tail().as_cell() else {
        return false;
    };
    let Ok(kind) = pow.tail().as_cell() else {
        return false;
    };
    command.head().eq_bytes("command")
        && pow.head().eq_bytes("pow")
        && match source {
            "ai-pow-miner" => kind.head().eq_bytes("ai-pow"),
            "zk-pow-miner" => kind.head().eq_bytes("dumb-zkpow"),
            _ => false,
        }
}

pub struct PrivateNockAppGrpcServer {
    handle: NockAppHandle,
    auth_token: Option<String>,
    miner_token: Option<String>,
    bridge_reader_token: Option<String>,
    allow_unauthenticated: bool,
}

impl PrivateNockAppGrpcServer {
    pub fn new(handle: NockAppHandle) -> Self {
        Self {
            handle,
            auth_token: None,
            miner_token: None,
            bridge_reader_token: None,
            allow_unauthenticated: false,
        }
    }

    /// Use the immutable configuration already checked by node startup.
    pub(crate) fn with_config(mut self, config: PrivateGrpcServerConfig) -> Self {
        self.auth_token = config.operator;
        self.miner_token = config.miner;
        self.bridge_reader_token = config.bridge_reader;
        self.allow_unauthenticated = config.allow_unauthenticated;
        self
    }

    /// Opt out of bearer authentication. `serve` refuses to start without an
    /// operator token unless this is set; tokens, when configured, still apply.
    pub fn with_allow_unauthenticated(mut self, allow_unauthenticated: bool) -> Self {
        self.allow_unauthenticated = allow_unauthenticated;
        self
    }

    pub fn with_auth_token(mut self, auth_token: Option<String>) -> Self {
        self.auth_token = auth_token.filter(|token| !token.is_empty());
        self
    }

    pub fn with_miner_token(mut self, miner_token: Option<String>) -> Self {
        self.miner_token = miner_token.filter(|token| !token.is_empty());
        self
    }

    pub fn with_bridge_reader_token(mut self, bridge_reader_token: Option<String>) -> Self {
        self.bridge_reader_token = bridge_reader_token.filter(|token| !token.is_empty());
        self
    }

    fn authorize<T>(&self, request: &Request<T>) -> std::result::Result<PrivateRole, Status> {
        let supplied = request
            .metadata()
            .get(PRIVATE_GRPC_AUTH_HEADER)
            .map(|value| value.as_bytes())
            .unwrap_or_default();
        role_for_token(
            self.auth_token.as_deref(),
            self.miner_token.as_deref(),
            self.bridge_reader_token.as_deref(),
            self.allow_unauthenticated,
            supplied,
        )
        .ok_or_else(|| Status::unauthenticated("private gRPC token required"))
    }

    pub async fn serve(self, addr: SocketAddr) -> Result<()> {
        validate_private_server_config(
            addr,
            self.auth_token.as_deref(),
            self.miner_token.as_deref(),
            self.bridge_reader_token.as_deref(),
            self.allow_unauthenticated,
        )?;
        if self.auth_token.is_none() {
            warn!(
                "private gRPC server on {addr} runs without bearer authentication; \
                 every loopback client holds operator authority"
            );
        }
        info!("Starting private gRPC server on {}", addr);

        let (health_reporter, health_service) = health_reporter();
        health_reporter
            .set_serving::<PrivateNockAppServer<PrivateNockAppGrpcServer>>()
            .await;
        let reflection_service_v1 = ReflectionBuilder::configure()
            .register_encoded_file_descriptor_set(nockapp_grpc_proto::pb::FILE_DESCRIPTOR_SET)
            .register_encoded_file_descriptor_set(tonic_health::pb::FILE_DESCRIPTOR_SET)
            .build_v1()
            .map_err(|e| {
                NockAppGrpcError::Internal(format!("Failed to build v1 reflection service: {}", e))
            })?;
        // Explicit message-size limits on the unauthenticated command
        // channel: receive matches the kernel's 4 MiB artifact-jam cap (the
        // tonic 4 MiB default, pinned so a tonic upgrade cannot silently
        // widen it); send is bounded at 16 MiB for WatchEffects payloads.
        let service = PrivateNockAppServer::new(self)
            .max_decoding_message_size(PRIVATE_GRPC_MAX_DECODE_BYTES)
            .max_encoding_message_size(PRIVATE_GRPC_MAX_ENCODE_BYTES);

        Server::builder()
            .add_service(health_service)
            .add_service(reflection_service_v1)
            .add_service(service)
            .serve(addr)
            .await
            .map_err(NockAppGrpcError::Transport)?;

        Ok(())
    }

    /// Build error response with proper error status
    fn build_error_response<T>(&self, error: NockAppGrpcError) -> T
    where
        T: From<ErrorStatus>,
    {
        let error_status = ErrorStatus {
            code: match &error {
                NockAppGrpcError::PeekFailed => ErrorCode::PeekFailed as i32,
                NockAppGrpcError::PokeFailed => ErrorCode::PokeFailed as i32,
                NockAppGrpcError::Timeout => ErrorCode::Timeout as i32,
                NockAppGrpcError::InvalidRequest(_) => ErrorCode::InvalidRequest as i32,
                _ => ErrorCode::InternalError as i32,
            },
            message: error.to_string(),
            details: None,
        };
        T::from(error_status)
    }
}

#[tonic::async_trait]
impl PrivateNockApp for PrivateNockAppGrpcServer {
    async fn peek(
        &self,
        request: Request<PeekRequest>,
    ) -> std::result::Result<Response<PeekResponse>, Status> {
        let role = self.authorize(&request)?;
        if !matches!(role, PrivateRole::Operator | PrivateRole::BridgeReader) {
            return Err(Status::permission_denied("miner token cannot Peek"));
        }
        let req = request.into_inner();
        debug!("CorePeek request: pid={}, path={:?}", req.pid, req.path);
        let slab = match decode_peek_path(role, &req.path) {
            Ok(slab) => slab,
            Err(e) => {
                warn!("Failed to decode JAM path payload: {}", e);
                let response = PeekResponse {
                    result: Some(peek_response::Result::Error(
                        self.build_error_response(NockAppGrpcError::Serialization(e)),
                    )),
                };
                return Ok(Response::new(response));
            }
        };
        if role == PrivateRole::BridgeReader && !bridge_reader_peek_allowed(&slab) {
            return Err(Status::permission_denied(
                "bridge-reader token is restricted to allowlisted read-only chain peeks",
            ));
        }

        match self.handle.peek(slab).await {
            Ok(Some(result_slab)) => {
                // Convert result to JAM-encoded bytes
                let jam_bytes = result_slab.jam();
                if jam_bytes.len() > PRIVATE_GRPC_MAX_ENCODE_BYTES {
                    return Err(Status::resource_exhausted(format!(
                        "Error, message length too large: found {} bytes, the limit is: {} bytes",
                        jam_bytes.len(),
                        PRIVATE_GRPC_MAX_ENCODE_BYTES
                    )));
                }

                let response = PeekResponse {
                    result: Some(peek_response::Result::Data(jam_bytes.to_vec())),
                };
                Ok(Response::new(response))
            }
            Ok(None) => {
                debug!("Peek returned no result");
                let response = PeekResponse {
                    result: Some(peek_response::Result::Error(
                        self.build_error_response(NockAppGrpcError::PeekFailed),
                    )),
                };
                Ok(Response::new(response))
            }
            Err(e) => {
                error!("Peek operation failed: {}", e);
                let response = PeekResponse {
                    result: Some(peek_response::Result::Error(
                        self.build_error_response(NockAppGrpcError::NockApp(e)),
                    )),
                };
                Ok(Response::new(response))
            }
        }
    }

    type BalanceByFirstNameStream =
        Pin<Box<dyn Stream<Item = std::result::Result<PbBalance, Status>> + Send + 'static>>;

    async fn balance_by_first_name(
        &self,
        request: Request<BalanceByFirstNameRequest>,
    ) -> std::result::Result<Response<Self::BalanceByFirstNameStream>, Status> {
        let role = self.authorize(&request)?;
        let path = balance_peek_path(role, &request.get_ref().first_name)?;
        let result = self
            .handle
            .peek(path)
            .await
            .map_err(NockAppGrpcError::from)?;
        let update = decode_balance_peek(result)?;
        // Convert each page only when tonic polls for it; no producer or queue to drain.
        let pages = futures::stream::iter(balance_pages(update).map(Ok));
        Ok(Response::new(Box::pin(pages)))
    }

    type WatchEffectsStream =
        Pin<Box<dyn Stream<Item = std::result::Result<EffectMessage, Status>> + Send + 'static>>;

    async fn watch_effects(
        &self,
        request: Request<WatchEffectsRequest>,
    ) -> std::result::Result<Response<Self::WatchEffectsStream>, Status> {
        let role = self.authorize(&request)?;
        if role == PrivateRole::BridgeReader {
            return Err(Status::permission_denied(
                "bridge-reader token cannot WatchEffects",
            ));
        }
        let req = request.into_inner();
        if role == PrivateRole::Miner
            && (req.pid != 1
                || req.head_filter.len() != 1
                || !matches!(req.head_filter[0].as_slice(), b"mine-ai" | b"mine-zk"))
        {
            return Err(Status::permission_denied(
                "miner token can only watch one mining-candidate effect",
            ));
        }
        debug!(
            "WatchEffects request: pid={} filters={}",
            req.pid,
            req.head_filter.len()
        );

        // One fresh broadcast subscriber per client. The bus drops effects
        // for slow consumers; a lagging subscriber gets a terminal stream error
        // so stateful miners reconnect and invalidate stale work.
        let mut receiver = self.handle.effect_sender.subscribe();
        let head_filter = req.head_filter;
        let (tx, rx) = tokio::sync::mpsc::channel::<std::result::Result<EffectMessage, Status>>(64);

        tokio::spawn(async move {
            loop {
                let recv_res = tokio::select! {
                    biased;
                    _ = tx.closed() => break,
                    res = receiver.recv() => res,
                };
                match recv_res {
                    Ok(slab) => {
                        let effect_noun = unsafe { *slab.root() };
                        // Filter on the head atom of the effect cell. Empty
                        // filter forwards everything. Use the slab noun space
                        // when reading the effect head.
                        let head_matches = if head_filter.is_empty() {
                            true
                        } else {
                            let space = slab.noun_space();
                            match effect_noun.in_space(&space).as_cell() {
                                Ok(cell) => {
                                    let head = cell.head();
                                    head_filter.iter().any(|f| head.eq_bytes(f.as_slice()))
                                }
                                Err(_) => false,
                            }
                        };
                        if !head_matches {
                            continue;
                        }
                        let jam_bytes = slab.jam();
                        let msg = EffectMessage {
                            effect: jam_bytes.to_vec(),
                        };
                        if tx.send(Ok(msg)).await.is_err() {
                            // Client disconnected.
                            break;
                        }
                    }
                    Err(RecvError::Lagged(n)) => {
                        warn!("WatchEffects client lagged by {n} effects; ending stream");
                        let _ = tx
                            .send(Err(Status::data_loss(format!(
                                "WatchEffects client lagged by {n} effects; reconnect required"
                            ))))
                            .await;
                        break;
                    }
                    Err(RecvError::Closed) => {
                        debug!("WatchEffects: effect broadcast closed; ending stream");
                        break;
                    }
                }
            }
        });

        let stream = ReceiverStream::new(rx);
        Ok(Response::new(Box::pin(stream) as Self::WatchEffectsStream))
    }

    async fn poke(
        &self,
        request: Request<PokeRequest>,
    ) -> std::result::Result<Response<PokeResponse>, Status> {
        let role = self.authorize(&request)?;
        if role == PrivateRole::BridgeReader {
            return Err(Status::permission_denied("bridge-reader token cannot Poke"));
        }
        let req = request.into_inner();
        if role == PrivateRole::Miner && !miner_wire_allowed(req.pid, req.wire.as_ref()) {
            return Err(Status::permission_denied(
                "miner token can only submit a mined proof",
            ));
        }
        debug!("Poke request: pid={}", req.pid);

        let wire = match req.wire {
            Some(wire) => match grpc_wire_to_nockapp(&wire) {
                Ok(w) => w,
                Err(e) => {
                    warn!("Invalid wire in Poke: {}", e);
                    let response = PokeResponse {
                        result: Some(poke_response::Result::Error(self.build_error_response(e))),
                    };
                    return Ok(Response::new(response));
                }
            },
            None => {
                warn!("Missing wire in Poke request");
                let response = PokeResponse {
                    result: Some(poke_response::Result::Error(self.build_error_response(
                        NockAppGrpcError::InvalidRequest("Wire is required".to_string()),
                    ))),
                };
                return Ok(Response::new(response));
            }
        };

        // Never let an external gRPC caller spoof the internal libp2p driver
        // wire (e.g. to trigger `%liar-peer` / fail2ban bans against arbitrary
        // peers). Strip trailing NULs as defense-in-depth alongside
        // `grpc_wire_to_nockapp`'s NUL rejection because Nock cords drop
        // trailing zero bytes.
        if wire.source.trim_end_matches('\0') == "libp2p" {
            return Err(Status::permission_denied(
                "private gRPC cannot spoof internal libp2p driver wire",
            ));
        }

        // Decode JAM payload with node/depth/logical budgets before role payload inspection or dispatch.
        let payload_slab = match decode_poke_payload(role, &req.payload) {
            Ok(slab) => slab,
            Err(e) => {
                warn!("Failed to decode JAM payload: {:?}", e);
                let response = PokeResponse {
                    result: Some(poke_response::Result::Error(self.build_error_response(
                        NockAppGrpcError::Serialization(format!("JAM decoding failed: {:?}", e)),
                    ))),
                };
                return Ok(Response::new(response));
            }
        };

        if role == PrivateRole::Miner && !miner_payload_allowed(&payload_slab, &wire.source) {
            return Err(Status::permission_denied("invalid mined-proof payload"));
        }

        match self.handle.poke(wire, payload_slab).await {
            Ok(PokeResult::Ack) => {
                debug!("Poke operation acknowledged");
                let response = PokeResponse {
                    result: Some(poke_response::Result::Acknowledged(true)),
                };
                Ok(Response::new(response))
            }
            Ok(PokeResult::Nack) => {
                debug!("Poke operation nacked");
                let response = PokeResponse {
                    result: Some(poke_response::Result::Error(
                        self.build_error_response(NockAppGrpcError::PokeFailed),
                    )),
                };
                Ok(Response::new(response))
            }
            Err(e) => {
                error!("Poke operation failed: {}", e);
                let response = PokeResponse {
                    result: Some(poke_response::Result::Error(
                        self.build_error_response(NockAppGrpcError::NockApp(e)),
                    )),
                };
                Ok(Response::new(response))
            }
        }
    }
}

#[cfg(test)]
mod auth_tests {
    use nockapp::noun::slab::NounSlab;
    use nockvm::ext::AtomExt;
    use nockvm::noun::{D, T};
    use nockvm_macros::tas;

    use super::{
        allow_unauthenticated_flag_enabled, bridge_reader_peek_allowed, decode_poke_payload,
        miner_payload_allowed, miner_role_tokens_valid, miner_wire_allowed, role_for_token,
        token_matches, validate_private_server_config, PrivateGrpcServerConfig, PrivateRole,
    };
    use crate::pb::common::v1::{wire_tag, Wire, WireTag};

    const LOOPBACK: &str = "127.0.0.1:5555";

    #[test]
    fn balance_peek_requires_reader_or_operator_and_canonical_hash() {
        let name = crate::public_nockchain::v2::fixtures::make_hash(1).to_base58();
        for role in [PrivateRole::Operator, PrivateRole::BridgeReader] {
            let path = super::balance_peek_path(role, &name).expect("valid balance request");
            assert!(bridge_reader_peek_allowed(&path));
            for invalid in ["", "not-a-hash", &format!("1{name}")] {
                let error = super::balance_peek_path(role, invalid).expect_err("invalid hash");
                assert_eq!(error.code(), tonic::Code::InvalidArgument);
            }
        }
        let error = super::balance_peek_path(PrivateRole::Miner, &name).expect_err("miner denied");
        assert_eq!(error.code(), tonic::Code::PermissionDenied);
    }

    #[test]
    fn missing_balance_peek_is_not_an_empty_balance() {
        assert!(super::decode_balance_peek(None).is_err());
        let mut absent = NounSlab::new();
        absent.set_root(D(0));
        let mut no_data = NounSlab::new();
        let root = T(&mut no_data, &[D(0), D(0)]);
        no_data.set_root(root);
        for slab in [absent, no_data] {
            assert!(matches!(
                super::decode_balance_peek(Some(slab)),
                Err(super::NockAppGrpcError::PeekReturnedNoData)
            ));
        }
    }

    #[test]
    fn balance_pages_preserve_tip_and_notes_including_empty_balance() {
        use crate::public_nockchain::v2::fixtures::make_balance_update;

        for (count, sizes) in [(0, &[0][..]), (128, &[128][..]), (257, &[128, 128, 1][..])] {
            let (snapshot, _) = make_balance_update(count);
            let mut pages = super::balance_pages(snapshot.clone());
            let mut notes = Vec::new();
            for &size in sizes {
                let page = super::BalanceUpdate::try_from(pages.next().expect("balance page"))
                    .expect("valid balance protobuf");
                assert_eq!(page.height, snapshot.height);
                assert_eq!(page.block_id, snapshot.block_id);
                assert_eq!(page.notes.0.len(), size);
                notes.extend(page.notes.0);
            }
            assert!(pages.next().is_none());
            assert_eq!(notes, snapshot.notes.0);
        }
    }

    #[test]
    fn effective_config_rejects_invalid_roles_before_startup() {
        let operator = "0123456789abcdef0123456789abcdef";
        let miner = "abcdef0123456789abcdef0123456789";
        let addr = LOOPBACK.parse().unwrap();
        for opt_out in [false, true] {
            for (operator, miner) in [
                (Some("short"), None),
                (Some(operator), Some("short")),
                (Some(operator), Some(operator)),
                (None, Some(miner)),
            ] {
                assert!(PrivateGrpcServerConfig::new(
                    addr,
                    operator.map(str::to_owned),
                    miner.map(str::to_owned),
                    opt_out,
                )
                .is_err());
            }
        }
        let config = PrivateGrpcServerConfig::new(
            addr,
            Some(operator.to_owned()),
            Some(miner.to_owned()),
            false,
        )
        .unwrap();
        assert_eq!(
            role_for_token(
                config.operator.as_deref(),
                config.miner.as_deref(),
                config.bridge_reader.as_deref(),
                config.allow_unauthenticated,
                miner.as_bytes(),
            ),
            Some(PrivateRole::Miner),
        );
    }

    #[test]
    fn effective_environment_config_is_a_fixed_policy_snapshot() {
        use super::{
            PRIVATE_GRPC_ALLOW_UNAUTHENTICATED_ENV, PRIVATE_GRPC_AUTH_TOKEN_ENV,
            PRIVATE_GRPC_MINER_TOKEN_ENV,
        };

        let addr = LOOPBACK.parse().unwrap();
        assert!(PrivateGrpcServerConfig::from_env_reader(addr, false, |_| Ok(None)).is_err());
        assert!(PrivateGrpcServerConfig::from_env_reader(addr, true, |_| Ok(None)).is_ok());
        for policy in ["", "0", "false", "no", "maybe"] {
            assert!(
                PrivateGrpcServerConfig::from_env_reader(addr, false, |name| {
                    Ok((name == PRIVATE_GRPC_ALLOW_UNAUTHENTICATED_ENV).then(|| policy.to_owned()))
                })
                .is_err()
            );
        }
        for policy in ["1", "true", "TRUE", "yes", "YES", " 1 "] {
            let config = PrivateGrpcServerConfig::from_env_reader(addr, false, |name| {
                Ok((name == PRIVATE_GRPC_ALLOW_UNAUTHENTICATED_ENV).then(|| policy.to_owned()))
            })
            .unwrap();
            assert!(config.allow_unauthenticated);
            assert!(config.validate().is_ok());
        }
        let mut reads = Vec::new();
        let config = PrivateGrpcServerConfig::from_env_reader(addr, true, |name| {
            reads.push(name.to_owned());
            Ok(match name {
                PRIVATE_GRPC_AUTH_TOKEN_ENV => Some("0123456789abcdef0123456789abcdef".to_owned()),
                PRIVATE_GRPC_MINER_TOKEN_ENV => Some("abcdef0123456789abcdef0123456789".to_owned()),
                _ => None,
            })
        })
        .unwrap();
        assert_eq!(reads.len(), 4);
        assert_eq!(
            role_for_token(
                config.operator.as_deref(),
                config.miner.as_deref(),
                config.bridge_reader.as_deref(),
                config.allow_unauthenticated,
                b"",
            ),
            None,
            "an opt-out cannot bypass credentials in the startup snapshot",
        );
        assert!(config.validate().is_ok());
        assert_eq!(reads.len(), 4, "validation must not reread the environment");
        assert!(PrivateGrpcServerConfig::from_env_reader(
            "0.0.0.0:5555".parse().unwrap(),
            true,
            |_| Ok(None),
        )
        .is_err());
    }

    #[test]
    fn private_token_comparison_rejects_missing_and_wrong_values() {
        let token = b"0123456789abcdef0123456789abcdef";
        assert!(token_matches(token, token));
        assert!(!token_matches(token, b""));
        assert!(!token_matches(token, b"0123456789abcdef0123456789abcdee"));
    }

    #[test]
    fn miner_token_has_no_operator_authority() {
        let operator = "0123456789abcdef0123456789abcdef";
        let miner = "abcdef0123456789abcdef0123456789";
        assert_eq!(
            role_for_token(
                Some(operator),
                Some(miner),
                None,
                false,
                operator.as_bytes()
            ),
            Some(PrivateRole::Operator)
        );
        assert_eq!(
            role_for_token(Some(operator), Some(miner), None, false, miner.as_bytes()),
            Some(PrivateRole::Miner)
        );
        assert_eq!(
            role_for_token(Some(operator), Some(miner), None, false, b""),
            None
        );
        // The opt-out never weakens a configured token.
        assert_eq!(
            role_for_token(Some(operator), Some(miner), None, true, b""),
            None
        );
        assert_eq!(role_for_token(Some(operator), None, None, true, b""), None);
        assert!(miner_role_tokens_valid(Some(operator), miner));
        assert!(!miner_role_tokens_valid(None, miner));
        assert!(!miner_role_tokens_valid(Some("short"), miner));
        assert!(!miner_role_tokens_valid(Some(operator), operator));
        assert!(!miner_role_tokens_valid(Some(operator), "short"));
    }

    #[test]
    fn unauthenticated_mode_requires_explicit_opt_out() {
        // No tokens at all: only the explicit opt-out grants operator access.
        assert_eq!(role_for_token(None, None, None, false, b""), None);
        assert_eq!(role_for_token(None, None, None, false, b"anything"), None);
        assert_eq!(
            role_for_token(None, None, None, true, b""),
            Some(PrivateRole::Operator)
        );

        let addr = LOOPBACK.parse().unwrap();
        let err = validate_private_server_config(addr, None, None, None, false)
            .expect_err("no operator token and no opt-out must refuse to start");
        let message = err.to_string();
        assert!(
            message.contains("NOCKCHAIN_PRIVATE_GRPC_AUTH_TOKEN"),
            "{message}"
        );
        assert!(
            message.contains("--allow-unauthenticated-private-grpc"),
            "{message}"
        );
        assert!(validate_private_server_config(addr, None, None, None, true).is_ok());
        // The opt-out does not relax the loopback requirement.
        assert!(validate_private_server_config(
            "0.0.0.0:5555".parse().unwrap(),
            None,
            None,
            None,
            true
        )
        .is_err());
    }

    #[test]
    fn operator_token_minimum_length_applies_without_miner_token() {
        let addr = LOOPBACK.parse().unwrap();
        let strong = "0123456789abcdef0123456789abcdef";
        assert!(validate_private_server_config(addr, Some(strong), None, None, false).is_ok());
        for short in ["short", "0123456789abcdef0123456789abcde"] {
            let err = validate_private_server_config(addr, Some(short), None, None, false)
                .expect_err("short operator token must be rejected");
            assert!(err.to_string().contains("at least 32 characters"));
            // The unauthenticated opt-out is not a way around a weak token.
            assert!(validate_private_server_config(addr, Some(short), None, None, true).is_err());
        }
    }

    #[test]
    fn allow_unauthenticated_env_parses_only_affirmative_values() {
        for value in ["1", "true", "TRUE", "yes", " 1 "] {
            assert!(allow_unauthenticated_flag_enabled(Some(value)), "{value:?}");
        }
        for value in ["", "0", "false", "no", "maybe"] {
            assert!(
                !allow_unauthenticated_flag_enabled(Some(value)),
                "{value:?}"
            );
        }
        assert!(!allow_unauthenticated_flag_enabled(None));
    }

    #[test]
    fn private_server_requires_loopback_even_with_strong_tokens() {
        let operator = "0123456789abcdef0123456789abcdef";
        let miner = "abcdef0123456789abcdef0123456789";
        for addr in ["0.0.0.0:5555", "192.0.2.1:5555", "[::]:5555"] {
            assert!(validate_private_server_config(
                addr.parse().unwrap(),
                Some(operator),
                Some(miner),
                None,
                false,
            )
            .is_err());
        }
        for addr in ["127.0.0.1:5555", "[::1]:5555"] {
            assert!(validate_private_server_config(
                addr.parse().unwrap(),
                Some(operator),
                Some(miner),
                None,
                false,
            )
            .is_ok());
        }
    }

    #[test]
    fn miner_token_only_submits_mined_pow_payload() {
        let wire = Wire {
            source: "ai-pow-miner".to_owned(),
            version: 1,
            tags: vec![WireTag {
                value: Some(wire_tag::Value::Text("mined".to_owned())),
            }],
        };
        assert!(miner_wire_allowed(1, Some(&wire)));
        assert!(!miner_wire_allowed(2, Some(&wire)));
        let mut privileged = wire.clone();
        privileged.tags[0].value = Some(wire_tag::Value::Text("setpubkey".to_owned()));
        assert!(!miner_wire_allowed(1, Some(&privileged)));

        let mut slab = NounSlab::new();
        let mined = T(
            &mut slab,
            &[D(tas!(b"command")), D(tas!(b"pow")), D(tas!(b"ai-pow")), D(0)],
        );
        slab.set_root(mined);
        assert!(miner_payload_allowed(&slab, "ai-pow-miner"));
        assert!(!miner_payload_allowed(&slab, "zk-pow-miner"));

        let mut slab = NounSlab::new();
        let operator_command = T(&mut slab, &[D(tas!(b"command")), D(tas!(b"admin")), D(0)]);
        slab.set_root(operator_command);
        assert!(!miner_payload_allowed(&slab, "ai-pow-miner"));
    }

    #[test]
    fn miner_poke_payload_decode_rejects_dag_bomb_before_policy_check() {
        // Build a compact diamond DAG of depth 30 (2^31 - 1 > 2e9 logical nodes).
        let mut dag_slab: NounSlab = NounSlab::new();
        let mut node = D(0);
        for _ in 0..30 {
            node = T(&mut dag_slab, &[node, node]);
        }
        dag_slab.set_root(node);
        let bomb_jam = dag_slab.jam().to_vec();
        assert!(bomb_jam.len() < 1024, "diamond DAG jam should be compact");

        assert!(
            decode_poke_payload(PrivateRole::Miner, &bomb_jam).is_err(),
            "Miner role must reject exponential DAG bombs during JAM cue"
        );
        assert!(
            decode_poke_payload(PrivateRole::Operator, &bomb_jam).is_err(),
            "Operator role must also reject exponential DAG bombs during JAM cue"
        );
    }

    #[test]
    fn bridge_reader_role_validates_tokens_and_restricts_peeks_to_allowlist() {
        use nockvm::noun::Atom;

        let addr = LOOPBACK.parse().unwrap();
        let operator = "0123456789abcdef0123456789abcdef";
        let miner = "abcdef0123456789abcdef0123456789";
        let reader = "fedcba9876543210fedcba9876543210";

        assert!(validate_private_server_config(
            addr,
            Some(operator),
            Some(miner),
            Some(reader),
            false,
        )
        .is_ok());
        assert!(validate_private_server_config(addr, None, None, Some(reader), true).is_err());
        assert!(
            validate_private_server_config(addr, Some(operator), None, Some(operator), false,)
                .is_err()
        );
        assert!(validate_private_server_config(
            addr,
            Some(operator),
            Some(miner),
            Some(miner),
            false,
        )
        .is_err());
        assert!(validate_private_server_config(
            addr,
            Some(operator),
            None,
            Some("too-short"),
            false,
        )
        .is_err());

        assert_eq!(
            role_for_token(
                Some(operator),
                Some(miner),
                Some(reader),
                false,
                reader.as_bytes(),
            ),
            Some(PrivateRole::BridgeReader)
        );
        assert_eq!(
            role_for_token(Some(operator), Some(miner), Some(reader), true, b""),
            None
        );

        let make_path = |segments: &[&[u8]], terminator: nockvm::noun::Noun| -> NounSlab {
            let mut slab = NounSlab::new();
            let mut list = terminator;
            for seg in segments.iter().rev() {
                let atom = Atom::from_bytes(&mut slab, seg).as_noun();
                list = T(&mut slab, &[atom, list]);
            }
            slab.set_root(list);
            slab
        };

        let valid_hash_b58 =
            nockchain_types::tx_engine::common::Hash::try_from_limbs(&[1, 2, 3, 4, 5])
                .expect("valid test hash")
                .to_base58();
        let valid_tx_b58 =
            nockchain_types::tx_engine::common::Hash::try_from_limbs(&[6, 7, 8, 9, 10])
                .expect("valid test tx hash")
                .to_base58();
        let valid_pubkey_b58 = nockchain_math::crypto::cheetah::A_GEN
            .into_base58()
            .expect("valid test pubkey");
        let oversized_b58 = "z".repeat(4096);
        let embedded_nul_hash = format!("{}\0{}", &valid_hash_b58[..4], &valid_hash_b58[5..]);

        for allowed in [
            &[&b"blockchain-constants"[..]][..],
            &[&b"heaviest-chain"[..]][..],
            &[&b"heavy-n"[..], &[1u8]][..],
            &[&b"block-transactions"[..], valid_hash_b58.as_bytes()][..],
            &[&b"balance-by-first-name"[..], valid_hash_b58.as_bytes()][..],
            &[&b"balance-by-pubkey"[..], valid_pubkey_b58.as_bytes()][..],
            &[&b"heaviest-chain-blocks-range"[..], &[1u8], &[10u8]][..],
            &[&b"heaviest-chain-blocks-range"[..], &[1u8], &[64u8]][..],
            &[&b"block-transaction"[..], valid_hash_b58.as_bytes(), valid_tx_b58.as_bytes()][..],
        ] {
            let slab = make_path(allowed, D(0));
            assert!(
                bridge_reader_peek_allowed(&slab),
                "expected allowed path {allowed:?}"
            );
        }

        for denied in [
            &[][..],
            &[&b"admin"[..]][..],
            &[&b"balance"[..]][..],
            &[&b"heaviest-chain"[..], &[1u8]][..],
            &[&b"heavy-n"[..]][..],
            &[&b"heavy-n"[..], &[1u8], &[2u8]][..],
            &[&b"heavy-n"[..], &nockchain_math::belt::PRIME.to_le_bytes()][..],
            &[&b"block-transactions"[..], &b"not-a-valid-hash"[..]][..],
            &[&b"block-transactions"[..], oversized_b58.as_bytes()][..],
            &[&b"block-transactions"[..], embedded_nul_hash.as_bytes()][..],
            &[&b"balance-by-first-name"[..], oversized_b58.as_bytes()][..],
            &[&b"balance-by-pubkey"[..], &b"not-a-pubkey"[..]][..],
            &[&b"balance-by-pubkey"[..], oversized_b58.as_bytes()][..],
            &[&b"block-transaction"[..], valid_hash_b58.as_bytes()][..],
            &[&b"block-transaction"[..], valid_hash_b58.as_bytes(), oversized_b58.as_bytes()][..],
            &[&b"heaviest-chain-blocks-range"[..], &[1u8], &[2u8], &[3u8]][..],
            &[&b"heaviest-chain-blocks-range"[..], &[10u8], &[5u8]][..],
            &[&b"heaviest-chain-blocks-range"[..], &[1u8], &[65u8]][..],
            &[
                &b"heaviest-chain-blocks-range"[..],
                &0u64.to_le_bytes(),
                &u64::MAX.to_le_bytes(),
            ][..],
        ] {
            let slab = make_path(denied, D(0));
            assert!(
                !bridge_reader_peek_allowed(&slab),
                "expected denied path {denied:?}"
            );
        }
        // BridgeReader path cue rejects oversized paths and compact DAG bombs before policy checks.
        let huge_path = vec![0u8; super::PRIVATE_BRIDGE_READER_PATH_MAX_BYTES + 1];
        assert!(super::decode_peek_path(PrivateRole::BridgeReader, &huge_path).is_err());
        let mut dag_slab: NounSlab = NounSlab::new();
        let mut node = D(0);
        for _ in 0..20 {
            node = T(&mut dag_slab, &[node, node]);
        }
        dag_slab.set_root(node);
        let dag_jam = dag_slab.jam().to_vec();
        assert!(super::decode_peek_path(PrivateRole::BridgeReader, &dag_jam).is_err());
        let improper = make_path(&[&b"heaviest-chain"[..]], D(1));
        assert!(!bridge_reader_peek_allowed(&improper));
        let mut cell_arg = NounSlab::new();
        let root_atom = Atom::from_bytes(&mut cell_arg, b"heavy-n").as_noun();
        let arg_cell = T(&mut cell_arg, &[D(1), D(2)]);
        let list = T(&mut cell_arg, &[root_atom, arg_cell, D(0)]);
        cell_arg.set_root(list);
        assert!(!bridge_reader_peek_allowed(&cell_arg));
    }
}
