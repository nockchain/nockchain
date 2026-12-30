use std::sync::{Arc, LazyLock};

use nockapp::noun::slab::NounSlab;
use nockapp::Noun;
use nockapp_grpc_proto::common::{ConversionError, TransactionLimits};
use nockvm::noun::{SIG, T};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tonic::Status;

// Pin Tonic's existing receive limit. Only WalletSendTransaction uses the
// additional application limits below; other public RPCs keep their behavior.
pub(super) const MAX_PUBLIC_REQUEST_BYTES: usize = 4 * 1024 * 1024;
pub(super) const TX_LIMITS: TransactionLimits = TransactionLimits {
    collection_items: 1_024,
    total_items: 16_384,
    jam_bytes: 2 * 1024 * 1024,
    jam_nodes: 2_000_000,
    jam_depth: 8_192,
};

#[derive(Clone)]
pub(super) struct SendTxLimits {
    in_flight: Arc<Semaphore>,
    converting: Arc<Semaphore>,
    pub(super) transaction: TransactionLimits,
}

impl Default for SendTxLimits {
    fn default() -> Self {
        Self::new(32, 4)
    }
}

impl SendTxLimits {
    pub(super) fn shared() -> Self {
        static LIMITS: LazyLock<SendTxLimits> = LazyLock::new(SendTxLimits::default);
        (*LIMITS).clone()
    }

    pub(super) fn new(in_flight: usize, converting: usize) -> Self {
        Self {
            in_flight: Arc::new(Semaphore::new(in_flight)),
            converting: Arc::new(Semaphore::new(converting)),
            transaction: TX_LIMITS,
        }
    }

    pub(super) fn admit(&self) -> Result<OwnedSemaphorePermit, Status> {
        self.in_flight
            .clone()
            .try_acquire_owned()
            .map_err(|_| Status::resource_exhausted("too many active transaction submissions"))
    }

    pub(super) async fn prepare<T: Send + 'static>(
        &self,
        admitted: OwnedSemaphorePermit,
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Result<(OwnedSemaphorePermit, T), Status> {
        let conversion = self
            .converting
            .clone()
            .try_acquire_owned()
            .map_err(|_| Status::resource_exhausted("transaction conversion is busy"))?;
        // Keep both permits in the worker until the conversion actually ends,
        // even when the RPC is cancelled while a blocking task is running.
        tokio::task::spawn_blocking(move || {
            let _conversion = conversion;
            (admitted, work())
        })
        .await
        .map_err(|err| {
            tracing::error!(%err, "public transaction conversion worker failed");
            Status::internal("transaction conversion failed")
        })
    }
}

#[derive(Debug, thiserror::Error)]
pub(super) enum PrepareTxError {
    #[error("invalid raw_tx: {0}")]
    Conversion(#[from] ConversionError),
    #[error("tx_id does not match raw_tx.id")]
    IdMismatch,
}

impl PrepareTxError {
    pub(super) fn limit_status(&self) -> Option<Status> {
        match self {
            Self::Conversion(err @ ConversionError::ResourceLimit(_)) => {
                Some(Status::resource_exhausted(err.to_string()))
            }
            _ => None,
        }
    }
}

pub(super) fn set_transaction_payload(slab: &mut NounSlab, raw: Noun) {
    let fact = nockapp::utils::make_tas(slab, "fact").as_noun();
    let heard_tx = nockapp::utils::make_tas(slab, "heard-tx").as_noun();
    let heard = T(slab, &[heard_tx, raw]);
    let payload = T(slab, &[fact, SIG, heard]);
    slab.set_root(payload);
}

#[cfg(test)]
mod tests {
    use nockapp_grpc_proto::pb::common::v2::RawTransaction as PbRawTransaction;
    use nockapp_grpc_proto::v2::convert::decode_raw_transaction;
    use nockchain_math::belt::Belt;
    use nockchain_math::crypto::cheetah::{CheetahPoint, A_GEN};
    use nockchain_math::owned_based_noun::OwnedBasedNoun;
    use nockchain_types::tx_engine::common::{Hash, Name, Nicks, SchnorrSignature, Version};
    use nockchain_types::tx_engine::v1::{
        LockMerkleProof, LockPrimitive, MerkleProof, NoteData, NoteDataEntry, Pkh, PkhSignature,
        PkhSignatureEntry, RawTx, Seed, Seeds, Spend, Spend1, SpendCondition, Spends, Witness,
    };

    use super::*;

    fn sample_hash(seed: u64) -> Hash {
        Hash::try_from_limbs(&[seed, seed + 1, seed + 2, seed + 3, seed + 4]).expect("based")
    }

    #[test]
    fn tx_limits_accept_large_multisig_transaction() {
        let signers = [sample_hash(10), sample_hash(20), sample_hash(30), sample_hash(40)];
        let sig = SchnorrSignature {
            chal: [Belt::new_const(1); 8],
            sig: [Belt::new_const(2); 8],
        };
        let pubkey = nockchain_types::tx_engine::common::SchnorrPubkey(CheetahPoint::from(A_GEN));
        let lock_value = OwnedBasedNoun::atom(Belt::new_const(1));
        let spends: Vec<_> = (0u64..500)
            .map(|idx| {
                let pkh_sig = PkhSignature(
                    signers[..3]
                        .iter()
                        .cloned()
                        .map(|pkh| PkhSignatureEntry {
                            pkh,
                            pubkey: pubkey.clone(),
                            signature: sig.clone(),
                        })
                        .collect(),
                );
                (
                    Name::new(sample_hash(100 + idx * 10), sample_hash(105 + idx * 10)),
                    Spend::Witness(Spend1 {
                        witness: Witness::new(
                            LockMerkleProof::new_stub(
                                SpendCondition::new(vec![LockPrimitive::Pkh(Pkh::new(
                                    3,
                                    signers.to_vec(),
                                ))]),
                                1,
                                MerkleProof {
                                    root: sample_hash(2),
                                    path: vec![],
                                },
                            ),
                            pkh_sig,
                            Vec::new(),
                        ),
                        seeds: Seeds(vec![Seed {
                            output_source: None,
                            lock_root: sample_hash(3),
                            note_data: NoteData(vec![NoteDataEntry::new(
                                "lock".to_string(),
                                lock_value.clone(),
                            )]),
                            gift: Nicks(100),
                            parent_hash: sample_hash(4),
                        }]),
                        fee: Nicks(10),
                    }),
                )
            })
            .collect();

        let tx = RawTx {
            version: Version::V1,
            id: sample_hash(1),
            spends: Spends(spends),
        };
        let pb = PbRawTransaction::from(tx);
        let decoded = decode_raw_transaction(pb, TX_LIMITS)
            .expect("500-input 3-of-4 multisig tx should fit within TX_LIMITS");
        let mut slab: NounSlab = NounSlab::new();
        decoded
            .try_to_noun(&mut slab)
            .expect("decoded 500-input multisig tx should encode cleanly");
    }
}
