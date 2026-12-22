use std::collections::HashMap;

use alloy::primitives::B256;
use async_trait::async_trait;

use crate::deposit::base::DepositSubmissionResult;
use crate::deposit::types::{DepositId, DepositSubmission, NockDepositRequestData};
use crate::shared::errors::BridgeError;
use crate::shared::types::Tip5Hash;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConfirmedDepositReceipt {
    pub tx_hash: B256,
    pub block_number: u64,
}

/// An immutable view of the committed proposal, without copying its signatures.
#[derive(Clone, Debug)]
pub struct DepositSettlementCandidate {
    pub deposit_id: DepositId,
    pub proposal_hash: [u8; 32],
    pub proposal: NockDepositRequestData,
}

#[derive(Debug, Default)]
pub struct DepositReconciliation {
    pub confirmed_nonce: u64,
    /// Exact receipts, keyed by the existing proposal digest.
    pub receipts: HashMap<[u8; 32], ConfirmedDepositReceipt>,
}

#[async_trait]
pub trait DepositReceiptPort: Send + Sync {
    /// Look up a receipt by a peer-supplied transaction hash, without trusting
    /// the peer for inclusion, finality, or any of the deposit fields.
    async fn confirm_deposit_receipt(
        &self,
        proposal: &NockDepositRequestData,
        tx_hash: B256,
    ) -> Result<Option<ConfirmedDepositReceipt>, BridgeError>;
}

#[async_trait]
pub trait BaseContractPort: Send + Sync {
    async fn submit_deposit(
        &self,
        submission: DepositSubmission,
    ) -> Result<DepositSubmissionResult, BridgeError>;

    async fn get_last_deposit_nonce(&self) -> Result<u64, BridgeError>;

    /// Returns the last deposit nonce settled at or below Base confirmation depth.
    /// Defaults to `get_last_deposit_nonce` for lightweight test doubles; live
    /// Base implementations override this with a confirmed-depth query.
    async fn get_confirmed_last_deposit_nonce(&self) -> Result<u64, BridgeError> {
        self.get_last_deposit_nonce().await
    }

    async fn is_deposit_processed(&self, tx_id: &Tip5Hash) -> Result<bool, BridgeError>;

    /// Check nonce-ordered candidates against a single confirmed Base view.
    /// A missing receipt at or below the confirmed nonce is a cursor gap, not
    /// settlement. An RPC or inconsistent chain view is reported as an error.
    async fn reconcile_deposits(
        &self,
        candidates: &[DepositSettlementCandidate],
    ) -> Result<DepositReconciliation, BridgeError>;
}
