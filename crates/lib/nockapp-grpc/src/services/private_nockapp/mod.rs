pub mod client;
pub mod driver;
pub mod server;

pub use client::PrivateNockAppGrpcClient;
pub use driver::{grpc_listener_driver, grpc_server_driver};
use nockapp::noun::slab::{CueError, NounSlab};
use nockvm::noun::Noun;
pub use server::{PrivateGrpcServerConfig, PrivateNockAppGrpcServer};

/// Maximum encoded noun positions decoded from a single private gRPC payload.
/// Matches P2P limits (`NETWORK_CUE_MAX_NODES = 4_000_000`) so multi-megabyte
/// full-balance/block peeks, WatchEffects streams, and operator/miner pokes
/// succeed while rejecting allocation amplification bombs before dispatch.
pub(crate) const PRIVATE_CUE_MAX_NODES: usize = 4_000_000;

/// Maximum logical noun depth (after resolving shared subtrees) for private
/// gRPC payloads. Matches `NETWORK_CUE_MAX_DEPTH` so valid consensus artifacts
/// and deep witness preimages decode without hitting depth caps.
pub(crate) const PRIVATE_CUE_MAX_DEPTH: usize = 65_536;

/// Maximum expanded logical nodes across shared back-references for private
/// gRPC payloads. Rejects compact diamond-DAG jam bombs in O(1) depth before
/// kernel dispatch or downstream noun traversal.
pub(crate) const PRIVATE_CUE_MAX_LOGICAL_NODES: usize = 64_000_000;

pub(crate) fn cue_private_payload(
    slab: &mut NounSlab,
    jammed: &[u8],
) -> std::result::Result<Noun, CueError> {
    let mut remaining_nodes = PRIVATE_CUE_MAX_NODES;
    slab.cue_into_with_node_and_logical_budget(
        jammed, &mut remaining_nodes, PRIVATE_CUE_MAX_DEPTH, PRIVATE_CUE_MAX_LOGICAL_NODES,
    )
}
