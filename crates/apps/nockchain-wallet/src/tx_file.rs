use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::sync::LazyLock;

use nockapp::noun::slab::NounSlab;
use nockapp::{CrownError, NockAppError};
use nockchain_math::zoon::zmap::ZMap;
use nockchain_types::tx_engine::common::{FirstName, Hash, Name, Signature, Source};
use nockchain_types::tx_engine::v1::hashable::{hash_leaf_atom, hash_pair, HashHashable};
use nockchain_types::tx_engine::v1::note::{
    NoteDataValue, NOTE_DATA_KEY_BRIDGE_DEPOSIT, NOTE_DATA_KEY_BRIDGE_WITHDRAWAL,
    NOTE_DATA_KEY_LOCK,
};
use nockchain_types::tx_engine::v1::tx::{
    LegacyLockMetadata, LockMerkleProof, LockMetadata, LockPrimitive, Seed, Seeds, Spend,
    SpendCondition, Spends, VersionedLockMetadata, Witness,
};
use nockchain_types::v0;
use nockvm::noun::{Noun, NounAllocator, NounSpace};
use noun_serde::NounDecode;

// Wallet files include display metadata and detached signatures in addition to
// the on-chain transaction. Match the kernel's wallet-local preflight limits.
pub(super) const MAX_FILE_BYTES: usize = 4 << 20;
const MAX_LOGICAL_ATOM_BYTES: usize = 8 << 20;
const MAX_NODES: usize = 1 << 20;
// Sized with headroom above consensus note-data's 2,048-leaf maximum and deep
// witness.hax preimages so valid local transaction files are never rejected.
const MAX_DEPTH: usize = 4_096;
const MAX_NAME_BYTES: usize = 252; // Leave room for the .tx suffix.

// The exact 014-aletheia funding note and the spend condition it authorizes.
// Keep these aligned with +fund-note-firstname and +protocol-fund-address.
static FUND_FIRST_NAME: LazyLock<Hash> = LazyLock::new(|| {
    Hash::from_base58("8TvVfU7sbFoY8qV53ffUdBag7Kcqw8LXjsnYgY71nQ1biWE6giRYzkn")
        .expect("protocol fund first-name constant")
});
static FUND_LOCK_ROOT: LazyLock<Hash> = LazyLock::new(|| {
    Hash::from_base58("9EhcJiGhAPcWLYrR9DL4ZPjU2Z9XT6FT2ZFkEEwmSQv7ES2TMC7p6Up")
        .expect("protocol fund lock-root constant")
});

fn invalid(reason: impl Into<String>) -> NockAppError {
    CrownError::Unknown(reason.into()).into()
}

// The wallet kernel's %0 input metadata holds sig:v0 (m and permitted keys),
// not a map of signatures. Only the detached %0 witness field holds signatures.
#[derive(NounDecode)]
enum Inputs {
    #[noun(tag = 0)]
    Legacy(ZMap<Name, v0::Lock>),
    #[noun(tag = 1)]
    Witness(ZMap<Name, SpendCondition>),
}

#[derive(NounDecode)]
struct Metadata {
    inputs: Inputs,
    outputs: ZMap<Hash, LockMetadata>,
}

#[derive(NounDecode)]
enum Witnesses {
    #[noun(tag = 0)]
    Legacy(ZMap<Name, Signature>),
    #[noun(tag = 1)]
    Witness(ZMap<Name, Witness>),
}

#[derive(NounDecode)]
struct Transaction {
    name: String,
    spends: Spends,
    metadata: Metadata,
    witness_data: Witnesses,
}

#[derive(NounDecode)]
enum VersionedTransaction {
    #[noun(tag = 1)]
    V1(Transaction),
}

pub(super) fn read(slab: &mut NounSlab, path: &str, cosign: bool) -> Result<Noun, NockAppError> {
    let noun = read_noun(slab, path)?;
    let tx = decode(noun, &slab.noun_space())?;
    validate(tx, cosign)?;
    Ok(noun)
}

pub(super) fn read_spend_names(path: &str) -> Result<Vec<Name>, NockAppError> {
    let mut slab = NounSlab::new();
    let noun = read_noun(&mut slab, path)?;
    let tx = decode(noun, &slab.noun_space())?;
    Ok(tx.spends.0.into_iter().map(|(name, _)| name).collect())
}

fn read_noun(slab: &mut NounSlab, path: &str) -> Result<Noun, NockAppError> {
    let read_error = |err| invalid(format!("Failed to read transaction file: {err}"));
    let file = File::open(path).map_err(read_error)?;
    let len = file.metadata().map_err(read_error)?.len();
    if len > MAX_FILE_BYTES as u64 {
        return Err(invalid("Transaction file exceeds the wallet byte limit"));
    }
    let mut bytes = Vec::with_capacity(len as usize);
    // Cap the read even if the file grows after the size check.
    file.take(MAX_FILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(read_error)?;
    if bytes.len() > MAX_FILE_BYTES {
        return Err(invalid("Transaction file exceeds the wallet byte limit"));
    }
    let mut nodes_left = MAX_NODES;
    slab.cue_into_with_node_and_logical_budget(&bytes, &mut nodes_left, MAX_DEPTH, MAX_NODES)
        .map_err(|err| invalid(format!("Failed to decode transaction file: {err}")))
}

// Cue counts encoded positions. Consumers traverse the expanded noun, including
// every reference to a shared subtree or large atom, so bound that work too.
fn check_shape(
    root: Noun,
    space: &NounSpace,
    mut nodes_left: usize,
    max_depth: usize,
    mut atom_bytes_left: usize,
) -> Result<(), NockAppError> {
    let mut stack = vec![(root, 0)];
    while let Some((noun, depth)) = stack.pop() {
        nodes_left = nodes_left
            .checked_sub(1)
            .ok_or_else(|| invalid("Transaction exceeds the wallet logical node limit"))?;
        if depth > max_depth {
            return Err(invalid(
                "Transaction exceeds the wallet logical depth limit",
            ));
        }
        let handle = noun.in_space(space);
        if let Ok(cell) = handle.as_cell() {
            stack.push((cell.tail().noun(), depth + 1));
            stack.push((cell.head().noun(), depth + 1));
        } else {
            let atom = handle.as_atom()?;
            atom_bytes_left = atom_bytes_left
                .checked_sub(atom.bit_size().div_ceil(8))
                .ok_or_else(|| invalid("Transaction exceeds the wallet logical atom byte limit"))?;
        }
    }
    Ok(())
}

fn decode(noun: Noun, space: &NounSpace) -> Result<Transaction, NockAppError> {
    check_shape(noun, space, MAX_NODES, MAX_DEPTH, MAX_LOGICAL_ATOM_BYTES)?;
    let VersionedTransaction::V1(tx) = VersionedTransaction::from_noun(&noun, space)
        .map_err(|err| invalid(format!("Invalid transaction payload: {err}")))?;
    Ok(tx)
}

type NameKey = ([u64; 5], [u64; 5]);

fn name_key(name: &Name) -> NameKey {
    (name.first.to_array(), name.last.to_array())
}

fn by_name<T>(map: ZMap<Name, T>) -> Result<BTreeMap<NameKey, T>, NockAppError> {
    let mut out = BTreeMap::new();
    for (name, value) in map.into_entries() {
        if out.insert(name_key(&name), value).is_some() {
            return Err(invalid("Transaction contains duplicate input entries"));
        }
    }
    Ok(out)
}

fn validate(tx: Transaction, cosign: bool) -> Result<(), NockAppError> {
    if tx.name.is_empty()
        || tx.name.len() > MAX_NAME_BYTES
        || tx.name.contains("..")
        || tx.name.chars().any(|c| {
            c.is_control()
                || matches!(
                    c,
                    '/' | '\\'
                        | '\u{061C}'
                        | '\u{200E}'
                        | '\u{200F}'
                        | '\u{202A}'..='\u{202E}'
                        | '\u{2066}'..='\u{2069}'
                )
        })
    {
        return Err(invalid("Invalid transaction name"));
    }

    let spends = &tx.spends.0;
    let Some((first_input, _)) = spends.first() else {
        return Err(invalid("Transaction contains no inputs"));
    };
    let mismatch = || invalid("Transaction spends, input metadata, and witness data do not match");
    match (tx.metadata.inputs, tx.witness_data) {
        (Inputs::Legacy(inputs), Witnesses::Legacy(witnesses)) if !cosign => {
            let mut inputs = by_name(inputs)?;
            let mut witnesses = by_name(witnesses)?;
            if inputs.len() != spends.len() || witnesses.len() != spends.len() {
                return Err(mismatch());
            }
            for (name, spend) in spends {
                let key = name_key(name);
                let lock = inputs.remove(&key).ok_or_else(mismatch)?;
                let signature = witnesses.remove(&key).ok_or_else(mismatch)?;
                if !matches!(spend, Spend::Legacy(_))
                    || signature.0.iter().any(|(pk, _)| !lock.pubkeys.contains(pk))
                {
                    return Err(mismatch());
                }
            }
        }
        (Inputs::Witness(inputs), Witnesses::Witness(witnesses)) => {
            let mut inputs = by_name(inputs)?;
            let mut witnesses = by_name(witnesses)?;
            if inputs.len() != spends.len() || witnesses.len() != spends.len() {
                return Err(mismatch());
            }
            for (name, spend) in spends {
                let Spend::Witness(spend) = spend else {
                    return Err(mismatch());
                };
                let key = name_key(name);
                let sc = inputs.remove(&key).ok_or_else(mismatch)?;
                let witness = witnesses.remove(&key).ok_or_else(mismatch)?;
                let proof = &spend.witness.lock_merkle_proof;
                if witness.lock_merkle_proof != *proof || proof.spend_condition() != &sc {
                    return Err(invalid(
                        "Input metadata or witness does not match the spend proof",
                    ));
                }
                if cosign && (name.first != first_input.first || !is_multisig(&sc)) {
                    return Err(invalid(
                        "Refusing to co-sign: all inputs must share one multisig (m >= 2) lock",
                    ));
                }
                verify_lock_merkle_proof(proof, &name.first)?;
            }
        }
        _ => return Err(mismatch()),
    }

    validate_outputs(&tx.spends, tx.metadata.outputs)
}

fn is_multisig(sc: &SpendCondition) -> bool {
    let mut thresholds = sc.0.iter().filter_map(|primitive| match primitive {
        LockPrimitive::Pkh(pkh) => Some(pkh.m),
        _ => None,
    });
    thresholds
        .next()
        .is_some_and(|m| m >= 2 && thresholds.all(|threshold| threshold == m))
}

#[derive(Default)]
struct OutputGroup<'a> {
    seeds: Vec<&'a Seed>,
    data: BTreeMap<&'a str, &'a NoteDataValue>,
}

fn validate_outputs(
    spends: &Spends,
    metadata: ZMap<Hash, LockMetadata>,
) -> Result<(), NockAppError> {
    // Consensus assembles one output per lock root and merges its seed note-data.
    let mut merged: BTreeMap<[u64; 5], OutputGroup<'_>> = BTreeMap::new();
    for (_, spend) in &spends.0 {
        let seeds = match spend {
            Spend::Legacy(spend) => &spend.seeds.0,
            Spend::Witness(spend) => &spend.seeds.0,
        };
        if seeds.is_empty() {
            return Err(invalid("Transaction input has no output seeds"));
        }
        let expected_parent_hash = &seeds[0].parent_hash;
        for seed in seeds {
            if &seed.parent_hash != expected_parent_hash {
                return Err(invalid(
                    "Transaction spend seeds must share a single parent_hash",
                ));
            }
            let group = merged.entry(seed.lock_root.to_array()).or_default();
            group.seeds.push(seed);
            for entry in seed.note_data.iter() {
                if let Some(previous) = group.data.insert(&entry.key, &entry.value) {
                    if previous != &entry.value {
                        return Err(invalid(
                            "Conflicting note-data on a merged transaction output",
                        ));
                    }
                }
            }
        }
    }

    for (first, claimed) in metadata.into_entries() {
        let lock_root = match &claimed {
            LockMetadata::Legacy(LegacyLockMetadata { lock, .. })
            | LockMetadata::Versioned(VersionedLockMetadata::Lock { lock, .. }) => lock
                .hash()
                .map_err(|err| invalid(format!("Invalid output lock metadata: {err}")))?,
            LockMetadata::Versioned(
                VersionedLockMetadata::LockRoot(root)
                | VersionedLockMetadata::BridgeDeposit { root, .. }
                | VersionedLockMetadata::BridgeWithdrawal { root, .. },
            ) => root.clone(),
        };
        let derived = FirstName::from_lock_root(&lock_root)
            .map_err(|err| invalid(format!("Invalid output lock root: {err}")))?;
        let mismatch =
            || invalid("Output metadata does not match the committed transaction outputs");
        if derived.as_hash() != &first {
            return Err(mismatch());
        }
        let group = merged.remove(&lock_root.to_array()).ok_or_else(mismatch)?;
        let normalized_seeds: Vec<Seed> = group
            .seeds
            .iter()
            .map(|seed| {
                let mut cloned = (*seed).clone();
                cloned.output_source = None;
                cloned
            })
            .collect();
        let expected_source = Source {
            hash: Seeds(normalized_seeds)
                .hash_digest()
                .map_err(|err| invalid(format!("Invalid output seed set: {err}")))?,
            is_coinbase: false,
        };
        if group.seeds.iter().any(|seed| {
            seed.output_source
                .as_ref()
                .is_some_and(|src| src != &expected_source)
        }) {
            return Err(mismatch());
        }
        let lock_data = group.data.get(NOTE_DATA_KEY_LOCK).copied();
        let deposit = group.data.get(NOTE_DATA_KEY_BRIDGE_DEPOSIT).copied();
        let withdrawal = group.data.get(NOTE_DATA_KEY_BRIDGE_WITHDRAWAL).copied();
        let matches = match claimed {
            LockMetadata::Legacy(LegacyLockMetadata { lock, include_data })
            | LockMetadata::Versioned(VersionedLockMetadata::Lock { lock, include_data }) => {
                deposit.is_none()
                    && withdrawal.is_none()
                    && match lock_data {
                        Some(NoteDataValue::Lock { lock: committed }) => {
                            include_data && committed.as_ref() == &lock
                        }
                        None => !include_data,
                        _ => false,
                    }
            }
            LockMetadata::Versioned(VersionedLockMetadata::LockRoot(_)) => {
                lock_data.is_none() && deposit.is_none() && withdrawal.is_none()
            }
            LockMetadata::Versioned(VersionedLockMetadata::BridgeDeposit { addr, .. }) => {
                let expected_based = crate::recipient::evm_address_to_based(addr);
                lock_data.is_none()
                    && withdrawal.is_none()
                    && matches!(deposit, Some(NoteDataValue::BridgeDeposit(committed))
                        if committed.evm_address_based == expected_based)
                    && group.seeds.iter().all(|seed| {
                        seed.output_source.as_ref() == Some(&expected_source)
                            && seed.note_data.iter().any(|entry| {
                                entry.key == NOTE_DATA_KEY_BRIDGE_DEPOSIT
                                    && matches!(
                                        &entry.value,
                                        NoteDataValue::BridgeDeposit(committed)
                                            if committed.evm_address_based == expected_based
                                    )
                            })
                    })
            }
            // This variant already exists in serialized wallet files.
            LockMetadata::Versioned(VersionedLockMetadata::BridgeWithdrawal {
                root,
                beid,
                base_hash,
                base_batch_end,
            }) => {
                lock_data.is_none()
                    && deposit.is_none()
                    && matches!(withdrawal, Some(NoteDataValue::BridgeWithdrawal(committed))
                        if committed.lock_root == root && committed.beid == beid
                        && committed.base_hash == base_hash && committed.base_batch_end == base_batch_end)
                    && group.seeds.iter().all(|seed| {
                        seed.output_source.as_ref() == Some(&expected_source)
                            && seed.note_data.iter().any(|entry| {
                                entry.key == NOTE_DATA_KEY_BRIDGE_WITHDRAWAL
                                    && matches!(
                                        &entry.value,
                                        NoteDataValue::BridgeWithdrawal(committed)
                                            if committed.lock_root == root
                                                && committed.beid == beid
                                                && committed.base_hash == base_hash
                                                && committed.base_batch_end == base_batch_end
                                    )
                            })
                    })
            }
        };
        if !matches {
            return Err(mismatch());
        }
    }
    if !merged.is_empty() {
        return Err(invalid(
            "Output metadata is missing a committed transaction output",
        ));
    }
    Ok(())
}

fn verify_lock_merkle_proof(
    lmp: &LockMerkleProof,
    expected_first_name: &Hash,
) -> Result<(), NockAppError> {
    let sc = lmp.spend_condition();
    if sc.0.is_empty() {
        return Err(invalid(
            "Input LockMerkleProof has an empty spend condition",
        ));
    }
    let hash_condition = || {
        sc.hash_digest()
            .map_err(|err| invalid(format!("Invalid input spend-condition hash: {err}")))
    };
    if expected_first_name == &*FUND_FIRST_NAME {
        // Consensus binds the revealed condition directly for this one first-name.
        return if hash_condition()? == *FUND_LOCK_ROOT {
            Ok(())
        } else {
            Err(invalid("Incorrect protocol fund spend condition"))
        };
    }

    let proof = lmp.proof();
    let derived = FirstName::from_lock_root(&proof.root)
        .map_err(|err| invalid(format!("Invalid input LockMerkleProof root: {err}")))?;
    if derived.as_hash() != expected_first_name {
        return Err(invalid(
            "Input LockMerkleProof root does not match note first-name",
        ));
    }
    let mut axis = lmp.axis();
    match lmp {
        LockMerkleProof::Stub(_) if axis != 1 => {
            return Err(invalid("Stub LockMerkleProof axis must be 1"));
        }
        LockMerkleProof::Full(_) if axis != 1 => {
            let arity = match axis {
                6..=7 => 2,
                12..=15 => 4,
                24..=31 => 8,
                48..=63 => 16,
                _ => return Err(invalid("Invalid Full LockMerkleProof authorization axis")),
            };
            let tag = hash_leaf_atom(arity)
                .map_err(|err| invalid(format!("Failed to hash lock arity tag: {err}")))?;
            if proof.path.last() != Some(&tag) {
                return Err(invalid(
                    "Full LockMerkleProof does not authenticate lock arity",
                ));
            }
        }
        _ => {}
    }
    if proof.path.len() != (u64::BITS - axis.leading_zeros() - 1) as usize {
        return Err(invalid(
            "Input LockMerkleProof axis does not match its path length",
        ));
    }
    let mut current = hash_condition()?;
    for sibling in &proof.path {
        current = if axis & 1 == 0 {
            hash_pair(&current, sibling)
        } else {
            hash_pair(sibling, &current)
        };
        axis >>= 1;
    }
    if current != proof.root {
        return Err(invalid("Input LockMerkleProof failed Merkle verification"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use nockvm::noun::{D, T};

    use super::*;

    #[test]
    fn wallet_transaction_shape_limits_include_both_cell_children_and_atom_bytes() {
        let mut slab: NounSlab = NounSlab::new();
        let pair = T(&mut slab, &[D(256), D(1)]);
        let space = slab.noun_space();
        check_shape(pair, &space, 3, 1, 3).unwrap();
        for (nodes, depth, bytes, field) in
            [(2, 1, 3, "node"), (3, 0, 3, "depth"), (3, 1, 2, "byte")]
        {
            let error = check_shape(pair, &space, nodes, depth, bytes).unwrap_err();
            assert!(error.to_string().contains(field));
        }
    }

    #[test]
    fn wallet_transaction_keeps_ordinary_stub_and_tagged_full_proofs() {
        use nockchain_types::tx_engine::v1::tx::{MerkleProof, Pkh};

        let sc = SpendCondition::new(vec![LockPrimitive::Pkh(Pkh::new(
            1,
            vec![Hash::try_from_limbs(&[11, 0, 0, 0, 0]).expect("valid limbs")],
        ))]);
        let leaf = sc.hash_digest().expect("spend-condition digest");
        let first = FirstName::from_lock_root(&leaf).expect("stub first-name");
        let stub = LockMerkleProof::new_stub(
            sc.clone(),
            1,
            MerkleProof {
                root: leaf.clone(),
                path: Vec::new(),
            },
        );
        verify_lock_merkle_proof(&stub, first.as_hash()).expect("valid single-lock stub");

        let other = SpendCondition::new(vec![LockPrimitive::Burn])
            .hash_digest()
            .expect("alternate condition digest");
        let arity = hash_leaf_atom(2).expect("arity tag");
        let root = hash_pair(&arity, &hash_pair(&leaf, &other));
        let first = FirstName::from_lock_root(&root).expect("full proof first-name");
        let full = LockMerkleProof::new_full(
            sc,
            6,
            MerkleProof {
                root,
                path: vec![other, arity],
            },
        );
        verify_lock_merkle_proof(&full, first.as_hash()).expect("valid tagged lock branch");
    }
}
