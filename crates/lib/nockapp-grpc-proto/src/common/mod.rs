use nockapp::noun::slab::{CueError, NockJammer, NounSlab};
use nockapp::{Noun, NounAllocator};
use nockchain_math::belt::based_check;
use nockchain_math::crypto::cheetah::CheetahError;
use thiserror::Error;

use crate::pb::common::v1::ErrorStatus;

/// Helper trait for extracting required fields from protobuf-generated types.
pub trait Required<T> {
    fn required(self, kind: &'static str, field: &'static str) -> Result<T, ConversionError>;
}

impl<T> Required<T> for Option<T> {
    fn required(self, kind: &'static str, field: &'static str) -> Result<T, ConversionError> {
        self.ok_or(ConversionError::MissingField(kind, field))
    }
}

#[derive(Debug, Error)]
#[error("grpc error code={code}: {message} ({details:?})")]
pub struct RPCErrorStatus {
    pub code: i32,
    pub message: String,
    pub details: Option<String>,
}

impl From<ErrorStatus> for RPCErrorStatus {
    fn from(status: ErrorStatus) -> Self {
        RPCErrorStatus {
            code: status.code,
            message: status.message,
            details: status.details,
        }
    }
}

#[derive(Debug, Error)]
pub enum ConversionError {
    #[error("cheetah error: {0}")]
    Cheetah(#[from] CheetahError),
    #[error("{0} is missing field: {1}")]
    MissingField(&'static str, &'static str),
    #[error("Invalid value: {0}")]
    Invalid(&'static str),
    #[error("transaction conversion limit exceeded: {0}")]
    ResourceLimit(&'static str),
}

/// Bound the work of converting one public send request, independently of
/// the transport's protobuf message limit.
#[derive(Clone, Copy)]
pub struct TransactionLimits {
    pub collection_items: usize,
    pub total_items: usize,
    pub jam_bytes: usize,
    pub jam_nodes: usize,
    pub jam_depth: usize,
}

pub(crate) struct TransactionBudget {
    limits: TransactionLimits,
    items_left: usize,
    bytes_left: usize,
    nodes_left: usize,
}

impl TransactionBudget {
    pub(crate) fn new(limits: TransactionLimits) -> Self {
        Self {
            limits,
            items_left: limits.total_items,
            bytes_left: limits.jam_bytes,
            nodes_left: limits.jam_nodes,
        }
    }

    pub(crate) fn collection(&mut self, len: usize) -> Result<(), ConversionError> {
        // Independently limit the height of any z-tree built by the encoder.
        if len > self.limits.collection_items {
            return Err(ConversionError::ResourceLimit("items in one collection"));
        }
        Self::charge(&mut self.items_left, len, "total collection items")
    }

    pub(crate) fn blob_bytes(&mut self, len: usize) -> Result<(), ConversionError> {
        Self::charge(&mut self.bytes_left, len, "total jam bytes")
    }

    pub(crate) fn cue_blob(
        &mut self,
        slab: &mut NounSlab<NockJammer>,
        blob: Vec<u8>,
        field: &'static str,
    ) -> Result<Noun, ConversionError> {
        let mut cue_nodes = self.nodes_left;
        let noun = slab
            .cue_into_with_node_and_logical_budget(
                &blob, &mut cue_nodes, self.limits.jam_depth, self.nodes_left,
            )
            .map_err(|err| match err {
                CueError::NodeLimitExceeded { .. } | CueError::LogicalNodeLimitExceeded { .. } => {
                    ConversionError::ResourceLimit("total jam nodes")
                }
                CueError::DepthLimitExceeded { .. } => ConversionError::ResourceLimit("jam depth"),
                _ => ConversionError::Invalid(field),
            })?;

        // Cue counts positions in the encoding. Charge logical nodes as well
        // before typed conversion or hashing, even for a shared subtree.
        let space = slab.noun_space();
        let mut pending = vec![noun.in_space(&space)];
        while let Some(node) = pending.pop() {
            Self::charge(&mut self.nodes_left, 1, "total jam nodes")?;
            if let Some(cell) = node.cell() {
                let (head, tail) = cell.head_tail();
                pending.push(tail);
                pending.push(head);
            } else {
                let atom = node
                    .as_atom()
                    .and_then(|atom| atom.as_u64())
                    .map_err(|_| ConversionError::Invalid(field))?;
                require_based(atom, field)?;
            }
        }
        Ok(noun)
    }

    fn charge(
        remaining: &mut usize,
        len: usize,
        resource: &'static str,
    ) -> Result<(), ConversionError> {
        *remaining = remaining
            .checked_sub(len)
            .ok_or(ConversionError::ResourceLimit(resource))?;
        Ok(())
    }
}

pub(crate) fn require_based(value: u64, field: &'static str) -> Result<(), ConversionError> {
    if based_check(value) {
        Ok(())
    } else {
        Err(ConversionError::Invalid(field))
    }
}
