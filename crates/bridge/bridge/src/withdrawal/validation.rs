use nockchain_math::belt::Belt;
use nockchain_types::tx_engine::common::{BlockHeight, Source};
use nockchain_types::tx_engine::v1::hashable::HashHashable;
use nockchain_types::tx_engine::v1::note::{NOTE_DATA_KEY_BRIDGE_WITHDRAWAL, NOTE_DATA_KEY_LOCK};
use nockchain_types::v1::{
    FirstName, InputMetadata, Lock, LockMerkleProof, LockMetadata, Name, NoteData, NoteDataValue,
    OutputLockMap, Seed, Seeds, Spend, Transaction, TransactionV1, VersionedLockMetadata,
    WitnessData,
};
use wallet_tx_builder::fee::{compute_bridge_fee, compute_minimum_fee, FeeInputs};
use wallet_tx_builder::types::{ChainContext, PlannedOutput, RawNoteDataEntry};
use wallet_tx_builder::word_count::{WitnessWordInput, WordCountEstimator};

use crate::shared::errors::BridgeError;
use crate::shared::types::Tip5Hash;
use crate::withdrawal::types::{normalized_note_names, WithdrawalProposalData};

const MAX_WITHDRAWAL_INPUTS: usize = 128;
const MAX_WITHDRAWAL_RECIPIENT_SEEDS_PER_SPEND: u64 = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WithdrawalFeePolicy {
    pub bythos_phase: u64,
    pub base_fee: u64,
    pub input_fee_divisor: u64,
    pub min_fee: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WithdrawalTransactionBodyValidator {
    bridge_lock_root: Tip5Hash,
    refund_lock: Lock,
    nicks_fee_per_nock: u64,
    fee_policy: WithdrawalFeePolicy,
}

impl WithdrawalTransactionBodyValidator {
    pub fn new(
        bridge_lock_root: Tip5Hash,
        refund_lock: Lock,
        nicks_fee_per_nock: u64,
        fee_policy: WithdrawalFeePolicy,
    ) -> Self {
        Self {
            bridge_lock_root,
            refund_lock,
            nicks_fee_per_nock,
            fee_policy,
        }
    }

    pub fn bridge_lock_root(&self) -> &Tip5Hash {
        &self.bridge_lock_root
    }

    pub fn validate(&self, proposal: &WithdrawalProposalData) -> Result<(), BridgeError> {
        validate_withdrawal_transaction_body(
            proposal, &self.bridge_lock_root, self.nicks_fee_per_nock,
        )?;
        let Transaction::V1(tx) = &proposal.transaction;
        for (_, spend) in &tx.spends.0 {
            let Spend::Witness(spend) = spend else {
                return Err(invalid_body(proposal, "withdrawal uses a legacy spend"));
            };
            for seed in &spend.seeds.0 {
                if seed.lock_root == self.bridge_lock_root {
                    let Some(NoteDataValue::Lock { lock }) =
                        seed.note_data.0.first().map(|entry| &entry.value)
                    else {
                        return Err(invalid_body(proposal, "refund seed lacks a bridge lock"));
                    };
                    if lock.as_ref() != &self.refund_lock {
                        return Err(invalid_body(
                            proposal, "refund seed lock differs from the configured bridge lock",
                        ));
                    }
                }
            }
        }
        validate_withdrawal_fee(proposal, tx, &self.fee_policy)
    }
}

fn validate_withdrawal_fee(
    proposal: &WithdrawalProposalData,
    tx: &TransactionV1,
    fee_policy: &WithdrawalFeePolicy,
) -> Result<(), BridgeError> {
    let snapshot_height = Belt::try_from(proposal.snapshot.height).map_err(|_| {
        invalid_body(
            proposal, "withdrawal snapshot height is not a valid base-field element",
        )
    })?;
    let bythos_phase = Belt::try_from(fee_policy.bythos_phase).map_err(|_| {
        invalid_body(
            proposal, "configured bythos_phase is not a valid base-field element",
        )
    })?;
    let chain_context = ChainContext {
        height: BlockHeight(snapshot_height),
        bythos_phase: BlockHeight(bythos_phase),
        base_fee: fee_policy.base_fee,
        input_fee_divisor: fee_policy.input_fee_divisor,
        min_fee: fee_policy.min_fee,
    };
    let estimator = WordCountEstimator::new(&chain_context);
    let mut outputs = Vec::new();
    let mut total_tx_fee = 0u64;
    let mut witness_words = 0u64;
    for (_, spend) in &tx.spends.0 {
        let Spend::Witness(spend) = spend else {
            return Err(invalid_body(
                proposal, "withdrawal transaction contains a legacy spend",
            ));
        };
        total_tx_fee = total_tx_fee
            .checked_add(
                u64::try_from(spend.fee.0)
                    .map_err(|_| invalid_body(proposal, "withdrawal fee overflow"))?,
            )
            .ok_or_else(|| invalid_body(proposal, "withdrawal fee sum overflow"))?;
        let spend_condition = spend.witness.lock_merkle_proof.spend_condition().clone();
        let pre_bythos_words = estimator.estimate_witness_words_for_input(&WitnessWordInput {
            spend_condition: spend_condition.clone(),
            input_origin_page: BlockHeight(Belt::new_const(0)),
            spend_condition_count: Some(1),
        });
        let post_bythos_words = estimator.estimate_witness_words_for_input(&WitnessWordInput {
            spend_condition,
            input_origin_page: BlockHeight(bythos_phase),
            spend_condition_count: Some(1),
        });
        witness_words = witness_words
            .checked_add(pre_bythos_words.max(post_bythos_words))
            .ok_or_else(|| invalid_body(proposal, "withdrawal witness word count overflow"))?;
        for seed in &spend.seeds.0 {
            outputs.push(PlannedOutput {
                lock_root: seed.lock_root.clone(),
                amount: u64::try_from(seed.gift.0)
                    .map_err(|_| invalid_body(proposal, "withdrawal output amount overflow"))?,
                note_data: seed
                    .note_data
                    .iter()
                    .map(|entry| RawNoteDataEntry {
                        key: entry.key.clone(),
                        blob: entry.raw_blob(),
                    })
                    .collect(),
            });
        }
    }
    let seed_words = estimator.estimate_seed_words(&outputs);
    let expected_fee = compute_minimum_fee(FeeInputs {
        seed_words,
        witness_words,
        base_fee: fee_policy.base_fee,
        input_fee_divisor: fee_policy.input_fee_divisor,
        min_fee: fee_policy.min_fee,
        height: chain_context.height,
        bythos_phase: chain_context.bythos_phase,
    })
    .minimum_fee;
    let tolerance = fee_policy.base_fee.saturating_mul(tx.spends.0.len() as u64);
    let max_fee = expected_fee.saturating_add(tolerance);
    if total_tx_fee > max_fee {
        return Err(invalid_body(
            proposal,
            format!(
                "withdrawal transaction fee {total_tx_fee} exceeds independently computed maximum {max_fee}"
            ),
        ));
    }
    Ok(())
}

pub fn validate_withdrawal_transaction_body(
    proposal: &WithdrawalProposalData,
    bridge_lock_root: &Tip5Hash,
    nicks_fee_per_nock: u64,
) -> Result<(), BridgeError> {
    let Transaction::V1(tx) = &proposal.transaction;
    validate_transaction_inputs(proposal, tx, bridge_lock_root)?;
    validate_transaction_outputs(proposal, tx, bridge_lock_root, nicks_fee_per_nock)?;
    Ok(())
}

fn validate_transaction_inputs(
    proposal: &WithdrawalProposalData,
    tx: &TransactionV1,
    bridge_lock_root: &Tip5Hash,
) -> Result<(), BridgeError> {
    if tx.spends.0.is_empty() || tx.spends.0.len() > MAX_WITHDRAWAL_INPUTS {
        return Err(invalid_body(
            proposal, "withdrawal input count is outside bridge policy",
        ));
    }
    let selected_inputs = normalized_note_names(&proposal.selected_inputs);
    if selected_inputs.len() != proposal.selected_inputs.len() {
        return Err(invalid_body(
            proposal, "selected input list contains duplicates",
        ));
    }
    let spend_inputs = normalized_note_names(
        &tx.spends
            .0
            .iter()
            .map(|(name, _)| name.clone())
            .collect::<Vec<_>>(),
    );
    if spend_inputs.len() != tx.spends.0.len() {
        return Err(invalid_body(
            proposal, "transaction spends contain duplicate inputs",
        ));
    }
    if selected_inputs != spend_inputs {
        return Err(invalid_body(
            proposal, "selected inputs do not match transaction spend inputs",
        ));
    }

    let spend_conditions = match &tx.metadata.inputs {
        InputMetadata::SpendConditions(spend_conditions) => spend_conditions,
        InputMetadata::LegacySignatures(_) => {
            return Err(invalid_body(
                proposal, "withdrawal transaction uses legacy signature input metadata",
            ));
        }
    };
    validate_input_name_map(
        proposal,
        selected_inputs.as_slice(),
        &spend_conditions.0,
        "spend-condition metadata",
    )?;

    let witness_map = match &tx.witness_data {
        WitnessData::Witnesses(witness_map) => witness_map,
        WitnessData::Signatures(_) => {
            return Err(invalid_body(
                proposal, "withdrawal transaction uses legacy signature witness data",
            ));
        }
    };
    validate_input_name_map(
        proposal,
        selected_inputs.as_slice(),
        &witness_map.0,
        "witness data",
    )?;

    for (input_name, spend) in &tx.spends.0 {
        let spend_condition = find_named_entry(&spend_conditions.0, input_name)
            .ok_or_else(|| invalid_body(proposal, "missing spend-condition metadata"))?;
        let witness = find_named_entry(&witness_map.0, input_name)
            .ok_or_else(|| invalid_body(proposal, "missing witness data"))?;
        let Spend::Witness(spend) = spend else {
            return Err(invalid_body(
                proposal, "withdrawal transaction contains a legacy spend",
            ));
        };

        validate_lock_merkle_proof(
            proposal, "spend witness", &spend.witness.lock_merkle_proof, spend_condition,
            bridge_lock_root,
        )?;
        validate_lock_merkle_proof(
            proposal, "witness data", &witness.lock_merkle_proof, spend_condition, bridge_lock_root,
        )?;
        if spend.witness.lock_merkle_proof != witness.lock_merkle_proof {
            return Err(invalid_body(
                proposal, "spend witness proof does not match witness data proof",
            ));
        }
    }

    Ok(())
}

fn validate_lock_merkle_proof(
    proposal: &WithdrawalProposalData,
    label: &'static str,
    proof: &LockMerkleProof,
    spend_condition: &nockchain_types::v1::SpendCondition,
    bridge_lock_root: &Tip5Hash,
) -> Result<(), BridgeError> {
    match proof {
        LockMerkleProof::Full(full) if full.version == nockvm_macros::tas!(b"full") => {}
        LockMerkleProof::Full(_) => {
            return Err(invalid_body(
                proposal,
                format!("{label} full proof version is not %full"),
            ));
        }
        // Legacy bridge notes can still carry pre-Bythos stub proofs. Accept
        // them, then apply the same bridge-lock constraints below.
        LockMerkleProof::Stub(_) => {}
    }
    if proof.spend_condition() != spend_condition {
        return Err(invalid_body(
            proposal,
            format!("{label} proof spend condition does not match input metadata"),
        ));
    }
    if &proof.proof().root != bridge_lock_root {
        return Err(invalid_body(
            proposal,
            format!("{label} proof root is not the bridge lock root"),
        ));
    }
    if proof.axis() != 1 {
        return Err(invalid_body(
            proposal,
            format!("{label} proof axis is not 1"),
        ));
    }
    if !proof.proof().path.is_empty() {
        return Err(invalid_body(
            proposal,
            format!("{label} proof path is not empty for bridge lock"),
        ));
    }
    let spend_condition_root = proof.spend_condition().hash().map_err(|err| {
        invalid_body(
            proposal,
            format!("{label} proof spend condition could not be hashed: {err}"),
        )
    })?;
    if &spend_condition_root != bridge_lock_root {
        return Err(invalid_body(
            proposal,
            format!("{label} proof spend condition does not hash to the bridge lock root"),
        ));
    }
    Ok(())
}

fn validate_input_name_map<T>(
    proposal: &WithdrawalProposalData,
    selected_inputs: &[Name],
    entries: &[(Name, T)],
    label: &'static str,
) -> Result<(), BridgeError> {
    let entry_names = normalized_note_names(
        &entries
            .iter()
            .map(|(name, _)| name.clone())
            .collect::<Vec<_>>(),
    );
    if entry_names.len() != entries.len() {
        return Err(invalid_body(
            proposal,
            format!("{label} contains duplicate inputs"),
        ));
    }
    if entry_names != selected_inputs {
        return Err(invalid_body(
            proposal,
            format!("{label} inputs do not match transaction spends"),
        ));
    }
    Ok(())
}

fn validate_transaction_outputs(
    proposal: &WithdrawalProposalData,
    tx: &TransactionV1,
    bridge_lock_root: &Tip5Hash,
    nicks_fee_per_nock: u64,
) -> Result<(), BridgeError> {
    validate_output_metadata(proposal, &tx.metadata.outputs, bridge_lock_root)?;

    if &proposal.recipient == bridge_lock_root {
        return Err(invalid_body(
            proposal, "recipient cannot be the bridge refund lock",
        ));
    }

    let mut withdrawal_seed_count = 0_u64;
    let mut withdrawal_seed_amount = 0_u64;
    let mut total_tx_fee = 0_u64;
    let mut all_seeds = Vec::new();
    for (_, spend) in &tx.spends.0 {
        let Spend::Witness(spend) = spend else {
            return Err(invalid_body(
                proposal, "withdrawal transaction contains a legacy spend",
            ));
        };
        total_tx_fee = total_tx_fee
            .checked_add(u64::try_from(spend.fee.0).map_err(|err| {
                BridgeError::ValueConversion(format!("withdrawal spend fee overflow: {err}"))
            })?)
            .ok_or_else(|| invalid_body(proposal, "withdrawal spend fee sum overflowed"))?;

        let mut spend_recipient_seeds = 0_u64;
        let mut spend_refund_seeds = 0_usize;
        for seed in &spend.seeds.0 {
            if seed.gift.0 == 0 {
                return Err(invalid_body(
                    proposal, "withdrawal seed gift must be positive",
                ));
            }
            all_seeds.push(seed);

            if seed.lock_root == proposal.recipient {
                spend_recipient_seeds = spend_recipient_seeds.checked_add(1).ok_or_else(|| {
                    invalid_body(proposal, "withdrawal recipient seed count overflowed")
                })?;
                validate_withdrawal_seed_note_data(proposal, &seed.note_data)?;
                validate_seed_output_metadata(
                    proposal,
                    &tx.metadata.outputs,
                    &seed.lock_root,
                    ExpectedOutputKind::Withdrawal,
                    bridge_lock_root,
                )?;
                withdrawal_seed_count = withdrawal_seed_count.checked_add(1).ok_or_else(|| {
                    invalid_body(proposal, "withdrawal recipient seed count overflowed")
                })?;
                withdrawal_seed_amount = withdrawal_seed_amount
                    .checked_add(u64::try_from(seed.gift.0).map_err(|err| {
                        BridgeError::ValueConversion(format!(
                            "withdrawal recipient seed amount overflow: {err}"
                        ))
                    })?)
                    .ok_or_else(|| {
                        invalid_body(proposal, "withdrawal recipient seed amount overflowed")
                    })?;
            } else if &seed.lock_root == bridge_lock_root {
                spend_refund_seeds += 1;
                validate_refund_seed_note_data(proposal, &seed.note_data, bridge_lock_root)?;
                validate_seed_output_metadata(
                    proposal,
                    &tx.metadata.outputs,
                    &seed.lock_root,
                    ExpectedOutputKind::Refund,
                    bridge_lock_root,
                )?;
            } else {
                return Err(invalid_body(
                    proposal,
                    "withdrawal transaction creates an output not addressed to the recipient or bridge refund lock",
                ));
            }
        }
        if spend_recipient_seeds == 0 {
            return Err(invalid_body(
                proposal, "every signed spend must carry a recipient seed",
            ));
        }
        if spend_recipient_seeds > MAX_WITHDRAWAL_RECIPIENT_SEEDS_PER_SPEND
            || spend_refund_seeds > 1
        {
            return Err(invalid_body(
                proposal, "withdrawal output count is outside bridge policy",
            ));
        }
    }

    if withdrawal_seed_count == 0 {
        return Err(invalid_body(
            proposal,
            format!(
                "withdrawal transaction must create at least one recipient output, found {withdrawal_seed_count}"
            ),
        ));
    }
    if withdrawal_seed_amount != proposal.amount {
        return Err(invalid_body(
            proposal,
            format!(
                "withdrawal recipient output amount {withdrawal_seed_amount} does not match proposal amount {}",
                proposal.amount
            ),
        ));
    }
    let withdrawal_fee = compute_bridge_fee(proposal.burned_amount, nicks_fee_per_nock);
    let conserved_total = withdrawal_seed_amount
        .checked_add(withdrawal_fee)
        .ok_or_else(|| invalid_body(proposal, "withdrawal amount plus bridge fee overflowed"))?
        .checked_add(total_tx_fee)
        .ok_or_else(|| invalid_body(proposal, "withdrawal amount plus fees overflowed"))?;
    if conserved_total != proposal.burned_amount {
        return Err(invalid_body(
            proposal,
            format!(
                "withdrawal recipient amount {} plus bridge fee {withdrawal_fee} plus transaction fee {total_tx_fee} does not equal burned amount {}",
                withdrawal_seed_amount, proposal.burned_amount
            ),
        ));
    }

    validate_seed_output_sources(proposal, &all_seeds)?;

    Ok(())
}

fn validate_seed_output_sources(
    proposal: &WithdrawalProposalData,
    all_seeds: &[&Seed],
) -> Result<(), BridgeError> {
    let mut roots = Vec::<&Tip5Hash>::new();
    for seed in all_seeds {
        if !roots.contains(&&seed.lock_root) {
            roots.push(&seed.lock_root);
        }
    }
    for root in roots {
        // The source of a merged v1 output hashes its whole canonical seed set
        // with output_source cleared. The signature, in turn, covers the pin.
        let normalized = Seeds(
            all_seeds
                .iter()
                .filter(|seed| &seed.lock_root == root)
                .map(|seed| {
                    let mut seed = (*seed).clone();
                    seed.output_source = None;
                    seed
                })
                .collect(),
        );
        let expected = Source {
            hash: normalized.hash_digest().map_err(|err| {
                invalid_body(
                    proposal,
                    format!("cannot hash withdrawal output seeds: {err}"),
                )
            })?,
            is_coinbase: false,
        };
        if all_seeds
            .iter()
            .filter(|seed| &seed.lock_root == root)
            .any(|seed| seed.output_source.as_ref() != Some(&expected))
        {
            return Err(invalid_body(
                proposal, "withdrawal seed output source does not pin its complete output",
            ));
        }
    }
    Ok(())
}

fn validate_output_metadata(
    proposal: &WithdrawalProposalData,
    outputs: &OutputLockMap,
    bridge_lock_root: &Tip5Hash,
) -> Result<(), BridgeError> {
    let mut withdrawal_metadata_count = 0_u64;
    for (output_name, metadata) in &outputs.0 {
        match metadata {
            LockMetadata::Versioned(VersionedLockMetadata::BridgeWithdrawal {
                root,
                beid,
                base_hash,
                base_batch_end,
            }) => {
                if root != &proposal.recipient
                    || beid != &proposal.id.base_event_id.to_belt_digits()
                    || base_hash != &proposal.id.as_of
                    || base_batch_end != &proposal.base_batch_end
                {
                    return Err(invalid_body(
                        proposal, "bridge-withdrawal output metadata does not match proposal facts",
                    ));
                }
                validate_output_first_name(proposal, output_name, root)?;
                withdrawal_metadata_count =
                    withdrawal_metadata_count.checked_add(1).ok_or_else(|| {
                        invalid_body(proposal, "withdrawal output metadata count overflowed")
                    })?;
            }
            LockMetadata::Legacy(metadata) => validate_refund_output_lock(
                proposal, output_name, &metadata.lock, bridge_lock_root,
            )?,
            LockMetadata::Versioned(VersionedLockMetadata::Lock { lock, .. }) => {
                validate_refund_output_lock(proposal, output_name, lock, bridge_lock_root)?
            }
            LockMetadata::Versioned(VersionedLockMetadata::LockRoot(root)) => {
                if root != bridge_lock_root {
                    return Err(invalid_body(
                        proposal, "lock-root output metadata is not the bridge refund lock",
                    ));
                }
                validate_output_first_name(proposal, output_name, root)?;
            }
            LockMetadata::Versioned(VersionedLockMetadata::BridgeDeposit { .. }) => {
                return Err(invalid_body(
                    proposal, "withdrawal transaction contains bridge-deposit output metadata",
                ));
            }
        }
    }

    if withdrawal_metadata_count != 1 {
        return Err(invalid_body(
            proposal,
            format!(
                "withdrawal transaction must contain exactly one bridge-withdrawal output metadata entry, found {withdrawal_metadata_count}"
            ),
        ));
    }

    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExpectedOutputKind {
    Withdrawal,
    Refund,
}

fn validate_seed_output_metadata(
    proposal: &WithdrawalProposalData,
    outputs: &OutputLockMap,
    lock_root: &Tip5Hash,
    expected_kind: ExpectedOutputKind,
    bridge_lock_root: &Tip5Hash,
) -> Result<(), BridgeError> {
    let first_name = first_name_hash(proposal, lock_root)?;
    let Some(metadata) = outputs
        .0
        .iter()
        .find(|(candidate, _)| candidate == &first_name)
        .map(|(_, metadata)| metadata)
    else {
        return Err(invalid_body(
            proposal, "seed output has no matching output metadata",
        ));
    };

    match (expected_kind, metadata) {
        (
            ExpectedOutputKind::Withdrawal,
            LockMetadata::Versioned(VersionedLockMetadata::BridgeWithdrawal { root, .. }),
        ) if root == lock_root => Ok(()),
        (ExpectedOutputKind::Refund, LockMetadata::Legacy(metadata)) => {
            validate_refund_lock_root(proposal, &metadata.lock, bridge_lock_root)
        }
        (
            ExpectedOutputKind::Refund,
            LockMetadata::Versioned(VersionedLockMetadata::Lock { lock, .. }),
        ) => validate_refund_lock_root(proposal, lock, bridge_lock_root),
        (
            ExpectedOutputKind::Refund,
            LockMetadata::Versioned(VersionedLockMetadata::LockRoot(root)),
        ) if root == bridge_lock_root => Ok(()),
        _ => Err(invalid_body(
            proposal, "seed output metadata has the wrong withdrawal output kind",
        )),
    }
}

fn validate_withdrawal_seed_note_data(
    proposal: &WithdrawalProposalData,
    note_data: &NoteData,
) -> Result<(), BridgeError> {
    if note_data.0.len() != 1 || note_data.0[0].key != NOTE_DATA_KEY_BRIDGE_WITHDRAWAL {
        return Err(invalid_body(
            proposal, "recipient output must contain only bridge-withdrawal note data",
        ));
    }
    let mut matching_entries = 0_u64;
    for entry in note_data.iter() {
        if let NoteDataValue::BridgeWithdrawal(bridge) = &entry.value {
            if bridge.beid != proposal.id.base_event_id.to_belt_digits()
                || bridge.base_hash != proposal.id.as_of
                || bridge.lock_root != proposal.recipient
                || bridge.base_batch_end != proposal.base_batch_end
            {
                return Err(invalid_body(
                    proposal, "recipient bridge-withdrawal note data does not match proposal facts",
                ));
            }
            matching_entries = matching_entries.checked_add(1).ok_or_else(|| {
                invalid_body(proposal, "withdrawal note-data entry count overflowed")
            })?;
        }
    }

    if matching_entries != 1 {
        return Err(invalid_body(
            proposal,
            format!(
                "recipient output must contain exactly one bridge-withdrawal note-data entry, found {matching_entries}"
            ),
        ));
    }
    Ok(())
}

fn validate_refund_seed_note_data(
    proposal: &WithdrawalProposalData,
    note_data: &NoteData,
    bridge_lock_root: &Tip5Hash,
) -> Result<(), BridgeError> {
    if note_data.0.len() != 1 || note_data.0[0].key != NOTE_DATA_KEY_LOCK {
        return Err(invalid_body(
            proposal, "refund output must contain only the bridge refund lock",
        ));
    }
    let mut has_bridge_lock = false;
    for entry in note_data.iter() {
        match &entry.value {
            NoteDataValue::Lock { lock } => {
                if lock.as_ref().hash().map_err(|err| {
                    BridgeError::Runtime(format!(
                        "failed to hash withdrawal refund output lock: {err}"
                    ))
                })? == *bridge_lock_root
                {
                    has_bridge_lock = true;
                }
            }
            NoteDataValue::BridgeWithdrawal(_) => {
                return Err(invalid_body(
                    proposal, "refund output unexpectedly contains bridge-withdrawal note data",
                ));
            }
            NoteDataValue::BridgeDeposit(_) | NoteDataValue::Noun(_) => {
                return Err(invalid_body(
                    proposal, "refund output must contain only the bridge refund lock",
                ));
            }
        }
    }
    if !has_bridge_lock {
        return Err(invalid_body(
            proposal, "refund output note data does not contain the bridge refund lock",
        ));
    }
    Ok(())
}

fn validate_refund_output_lock(
    proposal: &WithdrawalProposalData,
    output_name: &Tip5Hash,
    lock: &Lock,
    bridge_lock_root: &Tip5Hash,
) -> Result<(), BridgeError> {
    validate_refund_lock_root(proposal, lock, bridge_lock_root)?;
    validate_output_first_name(proposal, output_name, bridge_lock_root)
}

fn validate_refund_lock_root(
    proposal: &WithdrawalProposalData,
    lock: &Lock,
    bridge_lock_root: &Tip5Hash,
) -> Result<(), BridgeError> {
    let root = lock.hash().map_err(|err| {
        BridgeError::Runtime(format!(
            "failed to hash withdrawal refund output lock: {err}"
        ))
    })?;
    if &root != bridge_lock_root {
        return Err(invalid_body(
            proposal, "refund output lock does not hash to the bridge lock root",
        ));
    }
    Ok(())
}

fn validate_output_first_name(
    proposal: &WithdrawalProposalData,
    output_name: &Tip5Hash,
    lock_root: &Tip5Hash,
) -> Result<(), BridgeError> {
    let expected = first_name_hash(proposal, lock_root)?;
    if output_name != &expected {
        return Err(invalid_body(
            proposal, "output metadata first-name does not match its lock root",
        ));
    }
    Ok(())
}

fn first_name_hash(
    proposal: &WithdrawalProposalData,
    lock_root: &Tip5Hash,
) -> Result<Tip5Hash, BridgeError> {
    FirstName::from_lock_root(lock_root)
        .map(|first_name| first_name.into_hash())
        .map_err(|err| {
            invalid_body(
                proposal,
                format!("failed to derive output first-name from lock root: {err}"),
            )
        })
}

fn find_named_entry<'a, T>(entries: &'a [(Name, T)], name: &Name) -> Option<&'a T> {
    entries
        .iter()
        .find(|(candidate, _)| candidate == name)
        .map(|(_, value)| value)
}

fn invalid_body(proposal: &WithdrawalProposalData, reason: impl Into<String>) -> BridgeError {
    BridgeError::Runtime(format!(
        "invalid withdrawal transaction body for {:?} epoch {}: {}",
        proposal.id,
        proposal.epoch,
        reason.into()
    ))
}

#[cfg(test)]
mod tests {
    use nockchain_types::v1::{
        LockMerkleProof, LockPrimitive, MerkleProof, Nicks, NoteDataEntry, Pkh, PkhSignature, Seed,
        Seeds, Spend1, SpendCondition, SpendConditionMap, TransactionMetadata, Witness, WitnessMap,
    };

    use super::*;
    use crate::shared::types::BaseEventId;
    use crate::withdrawal::types::{WithdrawalId, WithdrawalSnapshot};

    const TEST_NICKS_FEE_PER_NOCK: u64 = 195;

    fn hash(seed: u64) -> Tip5Hash {
        Tip5Hash::try_from_limbs(&[seed, seed + 1, seed + 2, seed + 3, seed + 4]).expect("based")
    }

    fn base_event_id() -> BaseEventId {
        BaseEventId((1_u8..=32).collect())
    }

    fn bridge_spend_condition() -> SpendCondition {
        SpendCondition::new(vec![LockPrimitive::Pkh(Pkh::new(1, vec![hash(100)]))])
    }

    fn sample_proposal() -> (WithdrawalProposalData, Tip5Hash) {
        let bridge_condition = bridge_spend_condition();
        let bridge_lock = Lock::SpendCondition(bridge_condition.clone());
        let bridge_lock_root = bridge_lock.hash().expect("bridge lock root");
        let recipient = hash(200);
        let id = WithdrawalId {
            as_of: hash(300),
            base_event_id: base_event_id(),
        };
        let base_batch_end = 77;
        let amount = 1_234;
        let transaction_fee = 3;
        let burned_amount = amount + TEST_NICKS_FEE_PER_NOCK + transaction_fee;
        let withdrawal_fee = compute_bridge_fee(burned_amount, TEST_NICKS_FEE_PER_NOCK);
        assert_eq!(burned_amount, amount + withdrawal_fee + transaction_fee);
        let input_name = Name::new(hash(400), hash(500));
        let witness = Witness::new(
            LockMerkleProof::new_full(
                bridge_condition.clone(),
                1,
                MerkleProof {
                    root: bridge_lock_root.clone(),
                    path: Vec::new(),
                },
            ),
            PkhSignature::new(Vec::new()),
            Vec::new(),
        );
        let withdrawal_seed = Seed {
            output_source: None,
            lock_root: recipient.clone(),
            note_data: NoteData::new(vec![NoteDataEntry::bridge_withdrawal(
                id.base_event_id.to_belt_digits(),
                id.as_of.clone(),
                recipient.clone(),
                base_batch_end,
            )]),
            gift: Nicks(amount as usize),
            parent_hash: hash(600),
        };
        let refund_seed = Seed {
            output_source: None,
            lock_root: bridge_lock_root.clone(),
            note_data: NoteData::new(vec![NoteDataEntry::lock(bridge_lock.clone())]),
            gift: Nicks(5),
            parent_hash: hash(601),
        };
        let spend = Spend::Witness(Spend1 {
            witness: witness.clone(),
            seeds: Seeds(vec![withdrawal_seed, refund_seed]),
            fee: Nicks(transaction_fee as usize),
        });
        let recipient_first_name = FirstName::from_lock_root(&recipient)
            .expect("recipient first name")
            .into_hash();
        let bridge_first_name = FirstName::from_lock_root(&bridge_lock_root)
            .expect("bridge first name")
            .into_hash();
        let transaction = Transaction::V1(TransactionV1 {
            name: "sample-withdrawal".to_string(),
            spends: nockchain_types::v1::Spends(vec![(input_name.clone(), spend)]),
            metadata: TransactionMetadata {
                inputs: InputMetadata::SpendConditions(SpendConditionMap(vec![(
                    input_name.clone(),
                    bridge_condition,
                )])),
                outputs: OutputLockMap(vec![
                    (
                        recipient_first_name,
                        LockMetadata::Versioned(VersionedLockMetadata::BridgeWithdrawal {
                            root: recipient.clone(),
                            beid: id.base_event_id.to_belt_digits(),
                            base_hash: id.as_of.clone(),
                            base_batch_end,
                        }),
                    ),
                    (
                        bridge_first_name,
                        LockMetadata::Versioned(VersionedLockMetadata::Lock {
                            lock: bridge_lock,
                            include_data: false,
                        }),
                    ),
                ]),
            },
            witness_data: WitnessData::Witnesses(WitnessMap(vec![(input_name.clone(), witness)])),
        });

        let mut proposal = WithdrawalProposalData {
            id,
            recipient,
            amount,
            burned_amount,
            base_batch_end,
            epoch: 0,
            snapshot: WithdrawalSnapshot {
                height: 10,
                block_id: hash(700),
            },
            selected_inputs: vec![input_name],
            transaction,
        };
        pin_sample_outputs(&mut proposal);
        (proposal, bridge_lock_root)
    }

    fn pin_sample_outputs(proposal: &mut WithdrawalProposalData) {
        let Transaction::V1(tx) = &mut proposal.transaction;
        let roots = tx
            .spends
            .0
            .iter()
            .flat_map(|(_, spend)| match spend {
                Spend::Witness(spend) => spend.seeds.0.iter(),
                Spend::Legacy(_) => panic!("test needs witness spends"),
            })
            .map(|seed| seed.lock_root.clone())
            .collect::<Vec<_>>();
        for root in roots {
            let normalized = Seeds(
                tx.spends
                    .0
                    .iter()
                    .flat_map(|(_, spend)| match spend {
                        Spend::Witness(spend) => spend.seeds.0.iter(),
                        Spend::Legacy(_) => panic!("test needs witness spends"),
                    })
                    .filter(|seed| seed.lock_root == root)
                    .map(|seed| {
                        let mut seed = seed.clone();
                        seed.output_source = None;
                        seed
                    })
                    .collect(),
            );
            let source = Source {
                hash: normalized.hash_digest().expect("sample output source"),
                is_coinbase: false,
            };
            for (_, spend) in &mut tx.spends.0 {
                let Spend::Witness(spend) = spend else {
                    panic!("test needs witness spends");
                };
                for seed in &mut spend.seeds.0 {
                    if seed.lock_root == root {
                        seed.output_source = Some(source.clone());
                    }
                }
            }
        }
    }

    fn first_spend_lock_proof_mut(proposal: &mut WithdrawalProposalData) -> &mut LockMerkleProof {
        let Transaction::V1(tx) = &mut proposal.transaction;
        let (_, Spend::Witness(spend)) = tx.spends.0.first_mut().expect("spend") else {
            panic!("expected witness spend");
        };
        &mut spend.witness.lock_merkle_proof
    }

    fn first_witness_data_lock_proof_mut(
        proposal: &mut WithdrawalProposalData,
    ) -> &mut LockMerkleProof {
        let Transaction::V1(tx) = &mut proposal.transaction;
        let WitnessData::Witnesses(witness_map) = &mut tx.witness_data else {
            panic!("expected witness map");
        };
        let (_, witness) = witness_map.0.first_mut().expect("witness");
        &mut witness.lock_merkle_proof
    }

    fn first_input_spend_condition_mut(
        proposal: &mut WithdrawalProposalData,
    ) -> &mut SpendCondition {
        let Transaction::V1(tx) = &mut proposal.transaction;
        let InputMetadata::SpendConditions(spend_conditions) = &mut tx.metadata.inputs else {
            panic!("expected spend-condition metadata");
        };
        let (_, spend_condition) = spend_conditions.0.first_mut().expect("spend condition");
        spend_condition
    }

    #[test]
    fn validate_withdrawal_transaction_body_accepts_matching_body() {
        let (proposal, bridge_lock_root) = sample_proposal();

        validate_withdrawal_transaction_body(&proposal, &bridge_lock_root, TEST_NICKS_FEE_PER_NOCK)
            .expect("matching body should validate");
    }

    #[test]
    fn validate_withdrawal_transaction_body_accepts_split_recipient_seeds() {
        let (mut proposal, bridge_lock_root) = sample_proposal();
        let Transaction::V1(tx) = &mut proposal.transaction;
        let (_, Spend::Witness(spend)) = tx.spends.0.first_mut().expect("spend") else {
            panic!("expected witness spend");
        };
        let mut second_withdrawal_seed = spend.seeds.0[0].clone();
        spend.seeds.0[0].gift = Nicks(500);
        second_withdrawal_seed.gift = Nicks((proposal.amount - 500) as usize);
        second_withdrawal_seed.parent_hash = hash(602);
        spend.seeds.0.insert(1, second_withdrawal_seed);
        pin_sample_outputs(&mut proposal);

        validate_withdrawal_transaction_body(&proposal, &bridge_lock_root, TEST_NICKS_FEE_PER_NOCK)
            .expect("split recipient seeds should validate when the summed amount matches");
    }

    #[test]
    fn validate_withdrawal_transaction_body_rejects_unpinned_recipient() {
        let (mut proposal, bridge_lock_root) = sample_proposal();
        let Transaction::V1(tx) = &mut proposal.transaction;
        let (_, Spend::Witness(spend)) = tx.spends.0.first_mut().expect("spend") else {
            panic!("expected witness spend");
        };
        spend.seeds.0[0].output_source = None;

        let err = validate_withdrawal_transaction_body(
            &proposal, &bridge_lock_root, TEST_NICKS_FEE_PER_NOCK,
        )
        .expect_err("recipient output without a pin must fail");
        assert!(err.to_string().contains("does not pin its complete output"));
    }

    #[test]
    fn validate_withdrawal_transaction_body_rejects_wrong_refund_pin() {
        let (mut proposal, bridge_lock_root) = sample_proposal();
        let Transaction::V1(tx) = &mut proposal.transaction;
        let (_, Spend::Witness(spend)) = tx.spends.0.first_mut().expect("spend") else {
            panic!("expected witness spend");
        };
        spend.seeds.0[1].output_source = Some(Source {
            hash: hash(999),
            is_coinbase: false,
        });

        let err = validate_withdrawal_transaction_body(
            &proposal, &bridge_lock_root, TEST_NICKS_FEE_PER_NOCK,
        )
        .expect_err("refund output with an unrelated pin must fail");
        assert!(err.to_string().contains("does not pin its complete output"));
    }

    fn test_fee_policy() -> WithdrawalFeePolicy {
        WithdrawalFeePolicy {
            bythos_phase: 0,
            base_fee: 0,
            input_fee_divisor: 1,
            min_fee: 3,
        }
    }

    #[test]
    fn configured_validator_requires_exact_refund_lock() {
        let (proposal, bridge_lock_root) = sample_proposal();
        let Transaction::V1(tx) = &proposal.transaction;
        let (_, Spend::Witness(spend)) = tx.spends.0.first().expect("spend") else {
            panic!("expected witness spend");
        };
        let NoteDataValue::Lock { lock } = &spend.seeds.0[1].note_data.0[0].value else {
            panic!("expected refund lock");
        };
        WithdrawalTransactionBodyValidator::new(
            bridge_lock_root.clone(),
            lock.as_ref().clone(),
            TEST_NICKS_FEE_PER_NOCK,
            test_fee_policy(),
        )
        .validate(&proposal)
        .expect("configured refund lock should pass");

        let other_lock = Lock::SpendCondition(SpendCondition::simple_pkh(hash(999)));
        let err = WithdrawalTransactionBodyValidator::new(
            bridge_lock_root,
            other_lock,
            TEST_NICKS_FEE_PER_NOCK,
            test_fee_policy(),
        )
        .validate(&proposal)
        .expect_err("different configured refund lock must fail");
        assert!(err
            .to_string()
            .contains("differs from the configured bridge lock"));
    }

    #[test]
    fn validate_withdrawal_transaction_body_rejects_extra_recipient_note_data() {
        let (mut proposal, bridge_lock_root) = sample_proposal();
        let Transaction::V1(tx) = &mut proposal.transaction;
        let (_, Spend::Witness(spend)) = tx.spends.0.first_mut().expect("spend") else {
            panic!("expected witness spend");
        };
        spend.seeds.0[0]
            .note_data
            .0
            .push(NoteDataEntry::lock(Lock::SpendCondition(
                bridge_spend_condition(),
            )));

        let err = validate_withdrawal_transaction_body(
            &proposal, &bridge_lock_root, TEST_NICKS_FEE_PER_NOCK,
        )
        .expect_err("tagged recipient with extra note data must fail");
        assert!(err.to_string().contains("only bridge-withdrawal note data"));
    }

    #[test]
    fn validate_withdrawal_transaction_body_rejects_extra_refund_note_data() {
        let (mut proposal, bridge_lock_root) = sample_proposal();
        let Transaction::V1(tx) = &mut proposal.transaction;
        let (_, Spend::Witness(spend)) = tx.spends.0.first_mut().expect("spend") else {
            panic!("expected witness spend");
        };
        spend.seeds.0[1]
            .note_data
            .0
            .push(NoteDataEntry::bridge_deposit([1, 2, 3]));

        let err = validate_withdrawal_transaction_body(
            &proposal, &bridge_lock_root, TEST_NICKS_FEE_PER_NOCK,
        )
        .expect_err("tagged refund with extra note data must fail");
        assert!(err.to_string().contains("only the bridge refund lock"));
    }

    #[test]
    fn validate_withdrawal_transaction_body_limits_refund_seeds_per_spend() {
        let (mut proposal, bridge_lock_root) = sample_proposal();
        proposal.amount = 400;
        proposal.burned_amount = 500 + TEST_NICKS_FEE_PER_NOCK;

        // Two 450-nick inputs each pay 50 in fees. The first spend reserves
        // one nick of the recipient payout for the second spend.
        let Transaction::V1(tx) = &mut proposal.transaction;
        let (first_name, Spend::Witness(first_spend)) = &mut tx.spends.0[0] else {
            panic!("expected witness spend");
        };
        let second_name = Name::new(first_name.first.clone(), hash(501));
        first_spend.fee = Nicks(50);
        first_spend.seeds.0[0].gift = Nicks(399);
        first_spend.seeds.0[1].gift = Nicks(1);

        let mut second_spend = first_spend.clone();
        second_spend.seeds.0[0].gift = Nicks(1);
        second_spend.seeds.0[0].parent_hash = hash(602);
        second_spend.seeds.0[1].gift = Nicks(399);
        second_spend.seeds.0[1].parent_hash = hash(603);
        let InputMetadata::SpendConditions(conditions) = &mut tx.metadata.inputs else {
            panic!("expected spend conditions");
        };
        conditions
            .0
            .push((second_name.clone(), bridge_spend_condition()));
        let WitnessData::Witnesses(witnesses) = &mut tx.witness_data else {
            panic!("expected witnesses");
        };
        witnesses
            .0
            .push((second_name.clone(), second_spend.witness.clone()));
        tx.spends
            .0
            .push((second_name.clone(), Spend::Witness(second_spend)));
        proposal.selected_inputs.push(second_name);
        pin_sample_outputs(&mut proposal);

        validate_withdrawal_transaction_body(&proposal, &bridge_lock_root, TEST_NICKS_FEE_PER_NOCK)
            .expect("one refund seed on each spend should pass");

        let Transaction::V1(tx) = &mut proposal.transaction;
        let Spend::Witness(second_spend) = &mut tx.spends.0[1].1 else {
            panic!("expected witness spend");
        };
        let mut split_refund = second_spend.seeds.0[1].clone();
        split_refund.gift = Nicks(1);
        second_spend.seeds.0[1].gift = Nicks(398);
        second_spend.seeds.0.push(split_refund);
        pin_sample_outputs(&mut proposal);

        let err = validate_withdrawal_transaction_body(
            &proposal, &bridge_lock_root, TEST_NICKS_FEE_PER_NOCK,
        )
        .expect_err("two refund seeds on one spend must fail");
        assert!(err
            .to_string()
            .contains("withdrawal output count is outside bridge policy"));
    }

    #[test]
    fn validate_withdrawal_transaction_body_rejects_refund_only_spend() {
        let (mut proposal, bridge_lock_root) = sample_proposal();
        let second_name = Name::new(hash(401), hash(501));
        let Transaction::V1(tx) = &mut proposal.transaction;
        let (_, Spend::Witness(first_spend)) = tx.spends.0.first().expect("spend") else {
            panic!("expected witness spend");
        };
        let second_witness = first_spend.witness.clone();
        let mut second_spend = first_spend.clone();
        second_spend.seeds.0.remove(0);
        tx.spends
            .0
            .push((second_name.clone(), Spend::Witness(second_spend)));
        let InputMetadata::SpendConditions(conditions) = &mut tx.metadata.inputs else {
            panic!("expected spend conditions");
        };
        conditions
            .0
            .push((second_name.clone(), bridge_spend_condition()));
        let WitnessData::Witnesses(witnesses) = &mut tx.witness_data else {
            panic!("expected witnesses");
        };
        witnesses.0.push((second_name.clone(), second_witness));
        proposal.selected_inputs.push(second_name);

        let err = validate_withdrawal_transaction_body(
            &proposal, &bridge_lock_root, TEST_NICKS_FEE_PER_NOCK,
        )
        .expect_err("a refund-only signed spend must fail");
        assert!(err
            .to_string()
            .contains("every signed spend must carry a recipient seed"));
    }

    #[test]
    fn validate_withdrawal_transaction_body_rejects_missing_recipient_seed() {
        let (mut proposal, bridge_lock_root) = sample_proposal();
        let Transaction::V1(tx) = &mut proposal.transaction;
        let (_, Spend::Witness(spend)) = tx.spends.0.first_mut().expect("spend") else {
            panic!("expected witness spend");
        };
        spend.seeds.0.remove(0);

        let err = validate_withdrawal_transaction_body(
            &proposal, &bridge_lock_root, TEST_NICKS_FEE_PER_NOCK,
        )
        .expect_err("missing recipient seed should fail");

        assert!(
            err.to_string()
                .contains("every signed spend must carry a recipient seed"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn validate_withdrawal_transaction_body_rejects_underpaid_recipient_output() {
        let (mut proposal, bridge_lock_root) = sample_proposal();
        proposal.amount -= 1;
        let Transaction::V1(tx) = &mut proposal.transaction;
        let (_, Spend::Witness(spend)) = tx.spends.0.first_mut().expect("spend") else {
            panic!("expected witness spend");
        };
        spend.seeds.0[0].gift = Nicks(proposal.amount as usize);
        spend.seeds.0[1].gift = Nicks(spend.seeds.0[1].gift.0 + 1);

        let err = validate_withdrawal_transaction_body(
            &proposal, &bridge_lock_root, TEST_NICKS_FEE_PER_NOCK,
        )
        .expect_err("underpaid recipient output should fail");

        assert!(
            err.to_string().contains("does not equal burned amount"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn validate_withdrawal_transaction_body_rejects_spend_witness_nonempty_merkle_path() {
        let (mut proposal, bridge_lock_root) = sample_proposal();
        match first_spend_lock_proof_mut(&mut proposal) {
            LockMerkleProof::Full(proof) => proof.proof.path.push(hash(999)),
            LockMerkleProof::Stub(proof) => proof.proof.path.push(hash(999)),
        }

        let err = validate_withdrawal_transaction_body(
            &proposal, &bridge_lock_root, TEST_NICKS_FEE_PER_NOCK,
        )
        .expect_err("bad spend witness proof should fail");

        assert!(
            err.to_string()
                .contains("spend witness proof path is not empty for bridge lock"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn validate_withdrawal_transaction_body_rejects_witness_data_nonempty_merkle_path() {
        let (mut proposal, bridge_lock_root) = sample_proposal();
        match first_witness_data_lock_proof_mut(&mut proposal) {
            LockMerkleProof::Full(proof) => proof.proof.path.push(hash(999)),
            LockMerkleProof::Stub(proof) => proof.proof.path.push(hash(999)),
        }

        let err = validate_withdrawal_transaction_body(
            &proposal, &bridge_lock_root, TEST_NICKS_FEE_PER_NOCK,
        )
        .expect_err("bad witness data proof should fail");

        assert!(
            err.to_string()
                .contains("witness data proof path is not empty for bridge lock"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn validate_withdrawal_transaction_body_rejects_axis_above_one() {
        let (mut proposal, bridge_lock_root) = sample_proposal();
        match first_spend_lock_proof_mut(&mut proposal) {
            LockMerkleProof::Full(proof) => proof.axis = 2,
            LockMerkleProof::Stub(_) => panic!("expected full proof"),
        }

        let err = validate_withdrawal_transaction_body(
            &proposal, &bridge_lock_root, TEST_NICKS_FEE_PER_NOCK,
        )
        .expect_err("bad full proof axis should fail");

        assert!(
            err.to_string()
                .contains("spend witness proof axis is not 1"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn validate_withdrawal_transaction_body_rejects_non_bridge_spend_condition_root() {
        let (mut proposal, bridge_lock_root) = sample_proposal();
        let non_bridge_condition =
            SpendCondition::new(vec![LockPrimitive::Pkh(Pkh::new(1, vec![hash(101)]))]);
        let proof = LockMerkleProof::new_full(
            non_bridge_condition.clone(),
            1,
            MerkleProof {
                root: bridge_lock_root.clone(),
                path: Vec::new(),
            },
        );

        *first_input_spend_condition_mut(&mut proposal) = non_bridge_condition;
        *first_spend_lock_proof_mut(&mut proposal) = proof.clone();
        *first_witness_data_lock_proof_mut(&mut proposal) = proof;

        let err = validate_withdrawal_transaction_body(
            &proposal, &bridge_lock_root, TEST_NICKS_FEE_PER_NOCK,
        )
        .expect_err("non-bridge spend condition should fail");

        assert!(
            err.to_string().contains(
                "spend witness proof spend condition does not hash to the bridge lock root"
            ),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn validate_withdrawal_transaction_body_accepts_stub_lock_merkle_proof() {
        let (mut proposal, bridge_lock_root) = sample_proposal();
        let proof = LockMerkleProof::new_stub(
            bridge_spend_condition(),
            1,
            MerkleProof {
                root: bridge_lock_root.clone(),
                path: Vec::new(),
            },
        );

        *first_witness_data_lock_proof_mut(&mut proposal) = proof.clone();
        *first_spend_lock_proof_mut(&mut proposal) = proof;

        validate_withdrawal_transaction_body(&proposal, &bridge_lock_root, TEST_NICKS_FEE_PER_NOCK)
            .expect("legacy stub proof should validate for bridge withdrawal inputs");
    }

    #[test]
    fn validate_withdrawal_transaction_body_rejects_wrong_recipient_output() {
        let (mut proposal, bridge_lock_root) = sample_proposal();
        let Transaction::V1(tx) = &mut proposal.transaction;
        let (_, Spend::Witness(spend)) = tx.spends.0.first_mut().expect("spend") else {
            panic!("expected witness spend");
        };
        spend.seeds.0[0].lock_root = hash(999);

        let err = validate_withdrawal_transaction_body(
            &proposal, &bridge_lock_root, TEST_NICKS_FEE_PER_NOCK,
        )
        .expect_err("wrong recipient output should fail");

        assert!(
            err.to_string().contains("not addressed to the recipient"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn proposal_hash_commits_to_stable_transaction_body() {
        let (mut proposal, _) = sample_proposal();
        let original_hash = proposal.proposal_hash().expect("original hash");

        let Transaction::V1(tx) = &mut proposal.transaction;
        let (_, Spend::Witness(spend)) = tx.spends.0.first_mut().expect("spend") else {
            panic!("expected witness spend");
        };
        spend.seeds.0[0].gift = Nicks(2_000);

        assert_ne!(
            original_hash,
            proposal.proposal_hash().expect("mutated hash")
        );
    }

    #[test]
    fn proposal_hash_normalizes_selected_input_order() {
        let (mut proposal, _) = sample_proposal();
        proposal
            .selected_inputs
            .push(Name::new(hash(401), hash(501)));
        let original_hash = proposal.proposal_hash().expect("original hash");

        proposal.selected_inputs.reverse();

        assert_eq!(
            original_hash,
            proposal.proposal_hash().expect("reordered hash")
        );
    }

    #[test]
    fn proposal_hash_ignores_witness_data_contributions() {
        let (mut proposal, _) = sample_proposal();
        let original_hash = proposal.proposal_hash().expect("original hash");

        let Transaction::V1(tx) = &mut proposal.transaction;
        tx.witness_data = WitnessData::Witnesses(WitnessMap(Vec::new()));

        assert_eq!(
            original_hash,
            proposal.proposal_hash().expect("witness-only hash")
        );
    }

    #[test]
    fn rejects_bridge_deposit_tag_on_refund_seed() {
        let (mut proposal, bridge_lock_root) = sample_proposal();
        let Transaction::V1(tx) = &mut proposal.transaction;
        let (_, Spend::Witness(spend)) = tx.spends.0.first_mut().expect("spend") else {
            panic!("expected witness spend");
        };
        spend.seeds.0[1].note_data.0.push(NoteDataEntry::new(
            "bridge".to_string(),
            NoteDataValue::BridgeDeposit(nockchain_types::v1::BridgeDepositNoteData {
                evm_address_based: [1, 2, 3],
            }),
        ));

        let err = validate_withdrawal_transaction_body(
            &proposal, &bridge_lock_root, TEST_NICKS_FEE_PER_NOCK,
        )
        .expect_err("refund seed carrying %bridge deposit note-data must be rejected");
        assert!(!err.to_string().is_empty());
    }

    #[test]
    fn rejects_bridge_deposit_tag_on_recipient_seed() {
        let (mut proposal, bridge_lock_root) = sample_proposal();
        let Transaction::V1(tx) = &mut proposal.transaction;
        let (_, Spend::Witness(spend)) = tx.spends.0.first_mut().expect("spend") else {
            panic!("expected witness spend");
        };
        spend.seeds.0[0].note_data.0.push(NoteDataEntry::new(
            "bridge".to_string(),
            NoteDataValue::BridgeDeposit(nockchain_types::v1::BridgeDepositNoteData {
                evm_address_based: [4, 5, 6],
            }),
        ));

        let err = validate_withdrawal_transaction_body(
            &proposal, &bridge_lock_root, TEST_NICKS_FEE_PER_NOCK,
        )
        .expect_err("recipient seed carrying %bridge deposit note-data must be rejected");
        assert!(!err.to_string().is_empty());
    }

    #[test]
    fn rejects_fee_diversion_from_recipient() {
        let (mut proposal, bridge_lock_root) = sample_proposal();
        let refund_lock = {
            let Transaction::V1(tx) = &proposal.transaction;
            let (_, Spend::Witness(spend)) = tx.spends.0.first().expect("spend") else {
                panic!("expected witness spend");
            };
            let NoteDataValue::Lock { lock } = &spend.seeds.0[1].note_data.0[0].value else {
                panic!("expected refund lock");
            };
            lock.as_ref().clone()
        };
        let validator = WithdrawalTransactionBodyValidator::new(
            bridge_lock_root,
            refund_lock,
            TEST_NICKS_FEE_PER_NOCK,
            test_fee_policy(),
        );
        validator
            .validate(&proposal)
            .expect("honest withdrawal fee should validate");

        proposal.amount = 1;
        let Transaction::V1(tx) = &mut proposal.transaction;
        let (_, Spend::Witness(spend)) = tx.spends.0.first_mut().expect("spend") else {
            panic!("expected witness spend");
        };
        let diverted_fee = proposal.burned_amount - TEST_NICKS_FEE_PER_NOCK - 1;
        spend.seeds.0[0].gift = Nicks(1);
        spend.fee = Nicks(diverted_fee as usize);
        pin_sample_outputs(&mut proposal);

        let err = validator.validate(&proposal).expect_err(
            "diverting recipient withdrawal amount into excessive tx fee must be rejected",
        );
        assert!(
            err.to_string().contains("independently computed maximum"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn rejects_zero_gift_dummy_recipient_seed_and_multi_seed_fee_diversion() {
        let (mut proposal, bridge_lock_root) = sample_proposal();
        let refund_lock = {
            let Transaction::V1(tx) = &proposal.transaction;
            let (_, Spend::Witness(spend)) = tx.spends.0.first().expect("spend") else {
                panic!("expected witness spend");
            };
            let NoteDataValue::Lock { lock } = &spend.seeds.0[1].note_data.0[0].value else {
                panic!("expected refund lock");
            };
            lock.as_ref().clone()
        };
        let validator = WithdrawalTransactionBodyValidator::new(
            bridge_lock_root.clone(),
            refund_lock,
            TEST_NICKS_FEE_PER_NOCK,
            test_fee_policy(),
        );

        // Attack A: attach a 0-gift recipient seed alongside the real recipient seed.
        let mut zero_gift_proposal = proposal.clone();
        {
            let Transaction::V1(tx) = &mut zero_gift_proposal.transaction;
            let (_, Spend::Witness(spend)) = tx.spends.0.first_mut().expect("spend") else {
                panic!("expected witness spend");
            };
            let mut dummy = spend.seeds.0[0].clone();
            dummy.gift = Nicks(0);
            dummy.parent_hash = hash(609);
            spend.seeds.0.push(dummy);
        }
        pin_sample_outputs(&mut zero_gift_proposal);
        assert!(
            validate_withdrawal_transaction_body(
                &zero_gift_proposal, &bridge_lock_root, TEST_NICKS_FEE_PER_NOCK,
            )
            .is_err(),
            "zero-gift seed must be rejected"
        );

        // Attack B: split recipient across two seeds while diverting bulk of payout into tx fee.
        proposal.amount = 200;
        {
            let Transaction::V1(tx) = &mut proposal.transaction;
            let (_, Spend::Witness(spend)) = tx.spends.0.first_mut().expect("spend") else {
                panic!("expected witness spend");
            };
            let mut second_recipient = spend.seeds.0[0].clone();
            spend.seeds.0[0].gift = Nicks(100);
            second_recipient.gift = Nicks(100);
            second_recipient.parent_hash = hash(610);
            spend.seeds.0.insert(1, second_recipient);
            let diverted_fee = proposal.burned_amount - TEST_NICKS_FEE_PER_NOCK - 200;
            spend.fee = Nicks(diverted_fee as usize);
        }
        pin_sample_outputs(&mut proposal);
        assert!(
            validator.validate(&proposal).is_err(),
            "multi-seed fee diversion exceeding computed maximum must be rejected"
        );
    }

    #[test]
    fn allows_five_input_withdrawal_with_one_recipient_seed_per_spend_and_rejects_three_on_one_spend(
    ) {
        // Reject >2 recipient seeds on a single spend (dust-splitting protection).
        let (mut three_seed_proposal, bridge_lock_root) = sample_proposal();
        {
            let Transaction::V1(tx) = &mut three_seed_proposal.transaction;
            let (_, Spend::Witness(spend)) = tx.spends.0.first_mut().expect("spend") else {
                panic!("expected witness spend");
            };
            spend.seeds.0[0].gift = Nicks((three_seed_proposal.amount - 200) as usize);
            for idx in 1..=2 {
                let mut extra = spend.seeds.0[0].clone();
                extra.gift = Nicks(100);
                extra.parent_hash = hash(620 + idx);
                spend.seeds.0.insert(1, extra);
            }
        }
        pin_sample_outputs(&mut three_seed_proposal);
        let err = validate_withdrawal_transaction_body(
            &three_seed_proposal, &bridge_lock_root, TEST_NICKS_FEE_PER_NOCK,
        )
        .expect_err("more than two recipient seeds on one spend must fail");
        assert!(err
            .to_string()
            .contains("withdrawal output count is outside bridge policy"));

        // Allow 5 inputs with 1 recipient seed per spend (5 recipient seeds total).
        let (mut five_input_proposal, bridge_lock_root) = sample_proposal();
        let template_entry = {
            let Transaction::V1(tx) = &five_input_proposal.transaction;
            tx.spends.0[0].clone()
        };
        let template_meta = {
            let Transaction::V1(tx) = &five_input_proposal.transaction;
            let InputMetadata::SpendConditions(ref meta) = tx.metadata.inputs else {
                panic!("expected spend-condition input metadata");
            };
            meta.0[0].clone()
        };
        let template_witness = {
            let Transaction::V1(tx) = &five_input_proposal.transaction;
            let WitnessData::Witnesses(ref witnesses) = tx.witness_data else {
                panic!("expected v1 witness data");
            };
            witnesses.0[0].clone()
        };
        let per_spend_gift = five_input_proposal.amount / 5;
        let last_spend_gift = five_input_proposal.amount - per_spend_gift * 4;
        {
            let Transaction::V1(tx) = &mut five_input_proposal.transaction;
            let Spend::Witness(first_spend) = &mut tx.spends.0[0].1 else {
                panic!("expected witness spend");
            };
            let refund_seed = first_spend.seeds.0[1].clone();
            first_spend.fee = Nicks(0);
            first_spend.seeds.0[0].gift = Nicks(per_spend_gift as usize);
            first_spend.seeds.0.truncate(1);

            for idx in 1..5u64 {
                let mut name = template_entry.0.clone();
                name.last = hash(700 + idx);
                let mut spend = template_entry.1.clone();
                let Spend::Witness(ref mut s) = spend else {
                    panic!("expected witness spend");
                };
                s.seeds.0.truncate(1);
                s.seeds.0[0].parent_hash = hash(750 + idx);
                s.seeds.0[0].gift = Nicks(if idx == 4 {
                    last_spend_gift
                } else {
                    per_spend_gift
                } as usize);
                if idx == 4 {
                    s.seeds.0.push(refund_seed.clone());
                } else {
                    s.fee = Nicks(0);
                }
                tx.spends.0.push((name.clone(), spend));
                five_input_proposal.selected_inputs.push(name.clone());

                if let InputMetadata::SpendConditions(ref mut meta) = tx.metadata.inputs {
                    meta.0.push((name.clone(), template_meta.1.clone()));
                }
                if let WitnessData::Witnesses(ref mut witnesses) = tx.witness_data {
                    witnesses.0.push((name, template_witness.1.clone()));
                }
            }
        }
        pin_sample_outputs(&mut five_input_proposal);
        validate_withdrawal_transaction_body(
            &five_input_proposal, &bridge_lock_root, TEST_NICKS_FEE_PER_NOCK,
        )
        .expect("five-input withdrawal with one recipient seed per spend should pass");
    }
}
