use bytes::Bytes;
use nockapp::noun::slab::{NockJammer, NounSlab};
use nockapp::Noun;
use nockchain_math::belt::Belt;
use nockchain_types::tx_engine::common::Hash;
use nockchain_types::tx_engine::v1::note::{
    BridgeDepositNoteData, BridgeWithdrawalNoteData, NoteData, NoteDataEntry, NoteDataValue,
    NOTE_DATA_KEY_BRIDGE_DEPOSIT, NOTE_DATA_KEY_BRIDGE_WITHDRAWAL, NOTE_DATA_KEY_LOCK,
};
use nockchain_types::tx_engine::v1::tx::{Lock, SpendCondition};
use nockvm::noun::{NounAllocator, NounSpace};
use noun_serde::{NounDecode, NounDecodeError};
use thiserror::Error;

use crate::types::RawNoteDataEntry;

impl RawNoteDataEntry {
    /// Encodes a typed `%lock` note-data entry.
    pub fn from_lock(lock: Lock) -> Self {
        Self::from_note_data_entry(NoteDataEntry::lock(lock))
    }

    /// Encodes a typed `%bridge` note-data entry for Base deposits.
    pub fn from_bridge_deposit(evm_address_based: [u64; 3]) -> Self {
        Self::from_note_data_entry(NoteDataEntry::bridge_deposit(evm_address_based))
    }

    /// Encodes a typed `%bridge-w` note-data entry for bridge withdrawals.
    pub fn from_bridge_withdrawal(
        beid: Vec<Belt>,
        base_hash: Hash,
        lock_root: Hash,
        base_batch_end: u64,
    ) -> Self {
        Self::from_note_data_entry(NoteDataEntry::bridge_withdrawal(
            beid, base_hash, lock_root, base_batch_end,
        ))
    }

    fn from_note_data_entry(entry: NoteDataEntry) -> Self {
        let blob = entry.raw_blob();
        Self {
            key: entry.key,
            blob,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
/// Canonicalized view of known note-data keys.
pub enum NormalizedNoteDataKey {
    /// `%lock` payload.
    Lock,
    /// `%bridge` payload.
    Bridge,
    /// `%bridge-w` payload.
    BridgeWithdrawal,
    /// Any unrecognized key preserved verbatim.
    Other(String),
}

impl NormalizedNoteDataKey {
    /// Normalizes a raw key into known variants while preserving unknown keys.
    pub fn from_raw(raw: &str) -> Self {
        let normalized = raw.trim();
        match normalized {
            NOTE_DATA_KEY_LOCK => Self::Lock,
            NOTE_DATA_KEY_BRIDGE_DEPOSIT => Self::Bridge,
            NOTE_DATA_KEY_BRIDGE_WITHDRAWAL => Self::BridgeWithdrawal,
            other => Self::Other(other.to_string()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
/// Decoded `%lock` note-data payload.
pub struct LockDataPayload {
    /// Payload schema version.
    pub version: u64,
    /// Flattened lock spend-condition leaves in deterministic left-to-right order.
    pub spend_conditions: Vec<SpendCondition>,
}

impl LockDataPayload {
    /// Builds a `%lock` payload view directly from a typed tx-engine lock.
    pub fn from_lock(lock: &Lock) -> Self {
        Self {
            version: 0,
            spend_conditions: lock.flatten_spend_conditions(),
        }
    }

    /// Parses a `%lock` payload noun with shape `[version lock]`.
    pub fn from_noun(noun: &Noun, space: &NounSpace) -> Result<Self, NoteDataDecodeError> {
        let lock = match NoteData::from_noun_entry_value(noun, NOTE_DATA_KEY_LOCK, space)? {
            NoteDataValue::Lock { lock } => lock,
            NoteDataValue::Noun(_)
            | NoteDataValue::BridgeDeposit(_)
            | NoteDataValue::BridgeWithdrawal(_) => {
                return Err(NoteDataDecodeError::UnexpectedTypedPayload(
                    NOTE_DATA_KEY_LOCK.to_string(),
                ))
            }
        };
        Ok(Self::from_lock(&lock))
    }

    /// Cues and parses a `%lock` payload blob.
    pub fn from_blob(blob: &Bytes) -> Result<Self, NoteDataDecodeError> {
        let mut slab: NounSlab<NockJammer> = NounSlab::new();
        let noun = cue_note_data_blob(&mut slab, blob)?;
        let space = slab.noun_space();
        Self::from_noun(&noun, &space)
    }
}

const MAX_NOTE_DATA_CUE_NODES: usize = 1_000_000;
const MAX_NOTE_DATA_CUE_DEPTH: usize = 4_096;
const MAX_NOTE_DATA_CUE_LOGICAL_NODES: usize = 4_000_000;

fn cue_note_data_blob(
    slab: &mut NounSlab<NockJammer>,
    blob: &Bytes,
) -> Result<Noun, NoteDataDecodeError> {
    let mut remaining_nodes = MAX_NOTE_DATA_CUE_NODES;
    slab.cue_into_with_node_and_logical_budget(
        blob.as_ref(),
        &mut remaining_nodes,
        MAX_NOTE_DATA_CUE_DEPTH,
        MAX_NOTE_DATA_CUE_LOGICAL_NODES,
    )
    .map_err(|error| NoteDataDecodeError::InvalidJam(error.to_string()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
/// Parsed lock form extracted from tracked lock nouns and note-data payloads.
pub struct ParsedLockForm {
    /// Flattened lock spend-condition leaves in deterministic left-to-right order.
    pub spend_conditions: Vec<SpendCondition>,
    /// Number of spend-condition leaves represented by this lock tree.
    pub spend_condition_count: u64,
}

impl ParsedLockForm {
    /// Parses a lock noun with tx-engine's canonical decoder and exposes flattened leaves.
    pub fn from_noun(noun: &Noun, space: &NounSpace) -> Result<Self, NoteDataDecodeError> {
        let lock = Lock::from_noun(noun, space).map_err(NoteDataDecodeError::from)?;
        Ok(Self {
            spend_conditions: lock.flatten_spend_conditions(),
            spend_condition_count: lock.spend_condition_count(),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
/// Supported bridge network tags for typed bridge note-data payloads.
pub enum BridgeNetwork {
    /// Ethereum Base network.
    Base,
}

#[derive(Debug, Clone, PartialEq, Eq)]
/// Decoded `%bridge` note-data payload.
pub struct BridgeDepositDataPayload {
    /// Payload schema version.
    pub version: u64,
    /// Bridge network identifier.
    pub network: BridgeNetwork,
    /// Encoded EVM address split into three words.
    pub evm_address_based: [u64; 3],
}

impl BridgeDepositDataPayload {
    /// Builds a `%bridge` payload view directly from typed tx-engine note-data.
    pub fn from_typed(bridge: &BridgeDepositNoteData) -> Self {
        Self {
            version: 0,
            network: BridgeNetwork::Base,
            evm_address_based: bridge.evm_address_based,
        }
    }

    /// Parses a `%bridge` payload noun with shape `[version network evm-address-based]`.
    pub fn from_noun(noun: &Noun, space: &NounSpace) -> Result<Self, NoteDataDecodeError> {
        match NoteData::from_noun_entry_value(noun, NOTE_DATA_KEY_BRIDGE_DEPOSIT, space)? {
            NoteDataValue::BridgeDeposit(bridge) => Ok(Self::from_typed(&bridge)),
            NoteDataValue::Noun(_) => Err(NoteDataDecodeError::UnexpectedTypedPayload(
                NOTE_DATA_KEY_BRIDGE_DEPOSIT.to_string(),
            )),
            NoteDataValue::Lock { .. } | NoteDataValue::BridgeWithdrawal(_) => {
                Err(NoteDataDecodeError::UnexpectedTypedPayload(
                    NOTE_DATA_KEY_BRIDGE_DEPOSIT.to_string(),
                ))
            }
        }
    }

    /// Cues and parses a `%bridge` payload blob.
    pub fn from_blob(blob: &Bytes) -> Result<Self, NoteDataDecodeError> {
        let mut slab: NounSlab<NockJammer> = NounSlab::new();
        let noun = cue_note_data_blob(&mut slab, blob)?;
        let space = slab.noun_space();
        Self::from_noun(&noun, &space)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
/// Decoded `%bridge-w` note-data payload.
pub struct BridgeWithdrawalDataPayload {
    /// Payload schema version.
    pub version: u64,
    /// Source bridge event identifier encoded as canonical beid digits.
    pub beid: Vec<Belt>,
    /// Source bridge batch hash.
    pub base_hash: Hash,
    /// Destination lock root used for withdrawal output.
    pub lock_root: Hash,
    /// Source bridge batch end height.
    pub base_batch_end: u64,
}

impl BridgeWithdrawalDataPayload {
    /// Builds a `%bridge-w` payload view directly from typed tx-engine note-data.
    pub fn from_typed(bridge: &BridgeWithdrawalNoteData) -> Self {
        Self {
            version: 0,
            beid: bridge.beid.clone(),
            base_hash: bridge.base_hash.clone(),
            lock_root: bridge.lock_root.clone(),
            base_batch_end: bridge.base_batch_end,
        }
    }

    /// Parses a `%bridge-w` payload noun with shape
    /// `[version beid base-hash lock-root base-batch-end]`.
    pub fn from_noun(noun: &Noun, space: &NounSpace) -> Result<Self, NoteDataDecodeError> {
        match NoteData::from_noun_entry_value(noun, NOTE_DATA_KEY_BRIDGE_WITHDRAWAL, space)? {
            NoteDataValue::BridgeWithdrawal(bridge) => Ok(Self::from_typed(&bridge)),
            NoteDataValue::Noun(_)
            | NoteDataValue::Lock { .. }
            | NoteDataValue::BridgeDeposit(_) => Err(NoteDataDecodeError::UnexpectedTypedPayload(
                NOTE_DATA_KEY_BRIDGE_WITHDRAWAL.to_string(),
            )),
        }
    }

    /// Cues and parses a `%bridge-w` payload blob.
    pub fn from_blob(blob: &Bytes) -> Result<Self, NoteDataDecodeError> {
        let mut slab: NounSlab<NockJammer> = NounSlab::new();
        let noun = cue_note_data_blob(&mut slab, blob)?;
        let space = slab.noun_space();
        Self::from_noun(&noun, &space)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
/// Best-effort typed decode of a note-data blob.
pub enum DecodedNoteDataPayload {
    /// Successfully decoded `%lock`.
    Lock(LockDataPayload),
    /// Successfully decoded `%bridge`.
    BridgeDeposit(BridgeDepositDataPayload),
    /// Successfully decoded `%bridge-w`.
    BridgeWithdrawal(BridgeWithdrawalDataPayload),
    /// Raw or failed-to-decode payload.
    Raw,
}

#[derive(Debug, Clone, PartialEq, Eq)]
/// Fully decoded note-data list with raw and typed per-entry views.
pub struct DecodedNoteData(pub Vec<DecodedNoteDataEntry>);

impl From<&NoteData> for DecodedNoteData {
    /// Decodes an entire note-data list into typed entries with error retention.
    fn from(note_data: &NoteData) -> Self {
        Self(
            note_data
                .iter()
                .map(DecodedNoteDataEntry::from_entry)
                .collect(),
        )
    }
}

impl From<NoteData> for DecodedNoteData {
    /// Decodes an owned note-data list into typed entries with error retention.
    fn from(note_data: NoteData) -> Self {
        Self(
            note_data
                .0
                .into_iter()
                .map(|entry| DecodedNoteDataEntry::from_entry(&entry))
                .collect(),
        )
    }
}

impl DecodedNoteData {
    /// Returns the first decoded lock payload entry in this decoded note-data set.
    pub fn first_decoded_lock(&self) -> Option<&LockDataPayload> {
        self.0.iter().find_map(|entry| match &entry.payload {
            DecodedNoteDataPayload::Lock(lock) => Some(lock),
            _ => None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
/// One decoded note-data entry with both raw and typed views.
pub struct DecodedNoteDataEntry {
    /// Original key as stored on chain.
    pub raw_key: String,
    /// Canonicalized key used for dispatch.
    pub normalized_key: NormalizedNoteDataKey,
    /// Original jammed payload blob.
    pub raw_blob: Bytes,
    /// Typed payload view when decode succeeds.
    pub payload: DecodedNoteDataPayload,
    /// Decode error message when known-key decode fails.
    pub decode_error: Option<String>,
}

impl DecodedNoteDataEntry {
    /// Decodes one raw note-data entry and preserves payload on failures.
    pub fn from_raw_entry(entry: &RawNoteDataEntry) -> Self {
        let normalized_key = NormalizedNoteDataKey::from_raw(&entry.key);
        let decode_result = match normalized_key {
            NormalizedNoteDataKey::Lock => {
                LockDataPayload::from_blob(&entry.blob).map(DecodedNoteDataPayload::Lock)
            }
            NormalizedNoteDataKey::Bridge => BridgeDepositDataPayload::from_blob(&entry.blob)
                .map(DecodedNoteDataPayload::BridgeDeposit),
            NormalizedNoteDataKey::BridgeWithdrawal => {
                BridgeWithdrawalDataPayload::from_blob(&entry.blob)
                    .map(DecodedNoteDataPayload::BridgeWithdrawal)
            }
            NormalizedNoteDataKey::Other(_) => Ok(DecodedNoteDataPayload::Raw),
        };

        match decode_result {
            Ok(payload) => Self {
                raw_key: entry.key.clone(),
                normalized_key,
                raw_blob: entry.blob.clone(),
                payload,
                decode_error: None,
            },
            Err(error) => Self {
                raw_key: entry.key.clone(),
                normalized_key,
                raw_blob: entry.blob.clone(),
                payload: DecodedNoteDataPayload::Raw,
                decode_error: Some(error.to_string()),
            },
        }
    }

    /// Decodes one tx-engine note-data entry by key and preserves payload on failures.
    pub fn from_entry(entry: &NoteDataEntry) -> Self {
        let normalized_key = NormalizedNoteDataKey::from_raw(&entry.key);
        match &entry.value {
            NoteDataValue::Lock { lock } => Self {
                raw_key: entry.key.clone(),
                normalized_key,
                raw_blob: entry.raw_blob(),
                payload: DecodedNoteDataPayload::Lock(LockDataPayload::from_lock(lock)),
                decode_error: None,
            },
            NoteDataValue::BridgeDeposit(bridge) => Self {
                raw_key: entry.key.clone(),
                normalized_key,
                raw_blob: entry.raw_blob(),
                payload: DecodedNoteDataPayload::BridgeDeposit(
                    BridgeDepositDataPayload::from_typed(bridge),
                ),
                decode_error: None,
            },
            NoteDataValue::BridgeWithdrawal(bridge) => Self {
                raw_key: entry.key.clone(),
                normalized_key,
                raw_blob: entry.raw_blob(),
                payload: DecodedNoteDataPayload::BridgeWithdrawal(
                    BridgeWithdrawalDataPayload::from_typed(bridge),
                ),
                decode_error: None,
            },
            NoteDataValue::Noun(_) => Self::from_raw_entry(&RawNoteDataEntry {
                key: entry.key.clone(),
                blob: entry.raw_blob(),
            }),
        }
    }
}

#[derive(Debug, Error)]
/// Errors surfaced by note-data payload decoding.
pub enum NoteDataDecodeError {
    #[error("invalid jam payload: {0}")]
    InvalidJam(String),
    #[error("noun decode failed: {0}")]
    NounDecode(String),
    #[error("unsupported bridge network tag: {0}")]
    UnsupportedBridgeNetwork(String),
    #[error("unexpected typed note-data payload for key {0}")]
    UnexpectedTypedPayload(String),
}

impl From<NounDecodeError> for NoteDataDecodeError {
    /// Maps noun-serde failures into note-data decode errors.
    fn from(value: NounDecodeError) -> Self {
        Self::NounDecode(value.to_string())
    }
}

// TODO(grpc): Extend balance note-data messages to include decoded/typed
// `DecodedNoteData` alongside raw blobs so wallet/planner paths can consume
// typed note-data without re-decoding jam payloads per consumer.

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use nockapp::noun::NounEncodeJamExt;
    use nockchain_types::tx_engine::v1::tx::{Lock, LockPrimitive, Pkh};
    use nockvm::ext::NounExt;
    use nockvm::mem::NockStack;
    use nockvm::noun::{Noun, D, T};
    use noun_serde::{NounDecode, NounEncode};

    use super::*;

    #[derive(Debug, Clone, PartialEq, Eq, NounDecode)]
    struct FixtureEntry {
        case: String,
        note_data: NoteData,
    }

    fn hash(v: u64) -> Hash {
        Hash::try_from_limbs(&[v, 0, 0, 0, 0]).expect("valid test hash limbs")
    }

    fn hash_from_limbs(a: u64, b: u64, c: u64, d: u64, e: u64) -> Hash {
        Hash::try_from_limbs(&[a, b, c, d, e]).expect("valid test hash limbs")
    }

    fn canonical_beid(start: u64) -> Vec<Belt> {
        match start {
            1 => vec![
                578_437_696_156_539_417, 10_923_933_468_832_943_055, 14_755_409_445_788_166_057,
                2_314_601_845_482_878_064,
            ]
            .into_iter()
            .map(Belt::new_const)
            .collect(),
            101 => vec![
                7_812_454_979_964_206_717, 14_902_642_970_632_192_776, 10_053_298_209_039_376_093,
                9_548_619_134_343_448_067,
            ]
            .into_iter()
            .map(Belt::new_const)
            .collect(),
            other => panic!("unsupported canonical beid fixture start: {other}"),
        }
    }

    fn decode_fixtures() -> Vec<FixtureEntry> {
        let fixture_bytes = include_bytes!("../tests/fixtures/note_data_fixtures.jam");
        let mut stack = NockStack::new(nockapp::utils::NOCK_STACK_SIZE, 0);
        let noun = Noun::cue_bytes_slice(&mut stack, fixture_bytes).expect("fixture jam must cue");
        let space = stack.noun_space();
        Vec::<FixtureEntry>::from_noun(&noun, &space).expect("fixture noun must decode")
    }

    fn normalize_case_tag(tag: &str) -> &str {
        tag.strip_prefix('%').unwrap_or(tag)
    }

    fn fixture_note_data(case: &str) -> NoteData {
        decode_fixtures()
            .into_iter()
            .find(|fixture| normalize_case_tag(&fixture.case) == case)
            .unwrap_or_else(|| panic!("missing fixture case: {case}"))
            .note_data
    }

    #[test]
    fn normalize_note_data_keys_handles_known_bridge_keys() {
        assert_eq!(
            NormalizedNoteDataKey::from_raw(NOTE_DATA_KEY_LOCK),
            NormalizedNoteDataKey::Lock
        );
        assert_eq!(
            NormalizedNoteDataKey::from_raw(NOTE_DATA_KEY_BRIDGE_DEPOSIT),
            NormalizedNoteDataKey::Bridge
        );
        assert_eq!(
            NormalizedNoteDataKey::from_raw(NOTE_DATA_KEY_BRIDGE_WITHDRAWAL),
            NormalizedNoteDataKey::BridgeWithdrawal
        );
    }

    #[test]
    fn lock_payload_noun_decodes_tagged_zero_atom() {
        let spend = SpendCondition::new(vec![LockPrimitive::Burn]);
        let mut slab: NounSlab<NockJammer> = NounSlab::new();
        let noun = slab
            .cue_into(NoteDataEntry::lock(Lock::SpendCondition(spend.clone())).raw_blob())
            .expect("typed lock blob should cue");

        let space = slab.noun_space();
        let version = noun
            .in_space(&space)
            .as_cell()
            .expect("tagged payload should be a cell")
            .head()
            .noun();

        assert_eq!(
            u64::from_noun(&version, &space).expect("tag atom should be numeric"),
            0
        );

        assert_eq!(
            LockDataPayload::from_noun(&noun, &space)
                .expect("tagged zero atom should decode")
                .spend_conditions,
            vec![spend]
        );
    }

    #[test]
    fn typed_lock_note_data_entry_encodes_and_decodes() {
        let spend = SpendCondition::new(vec![LockPrimitive::Burn]);
        let entry = RawNoteDataEntry::from_lock(Lock::SpendCondition(spend.clone()));
        assert_eq!(entry.key, NOTE_DATA_KEY_LOCK);

        let decoded = DecodedNoteDataEntry::from_raw_entry(&entry);
        match decoded.payload {
            DecodedNoteDataPayload::Lock(lock_payload) => {
                assert_eq!(lock_payload.version, 0);
                assert_eq!(lock_payload.spend_conditions, vec![spend]);
            }
            other => panic!("expected typed lock payload, got {other:?}"),
        }
        assert!(decoded.decode_error.is_none());
    }

    #[test]
    fn typed_bridge_deposit_note_data_entry_encodes_and_decodes() {
        let entry = RawNoteDataEntry::from_bridge_deposit([11, 22, 33]);
        assert_eq!(entry.key, NOTE_DATA_KEY_BRIDGE_DEPOSIT);

        let decoded = DecodedNoteDataEntry::from_raw_entry(&entry);
        match decoded.payload {
            DecodedNoteDataPayload::BridgeDeposit(bridge_payload) => {
                assert_eq!(bridge_payload.version, 0);
                assert_eq!(bridge_payload.network, BridgeNetwork::Base);
                assert_eq!(bridge_payload.evm_address_based, [11, 22, 33]);
            }
            other => panic!("expected typed bridge deposit payload, got {other:?}"),
        }
        assert!(decoded.decode_error.is_none());
    }

    #[test]
    fn typed_bridge_withdrawal_note_data_entry_encodes_and_decodes() {
        let entry = RawNoteDataEntry::from_bridge_withdrawal(
            vec![Belt::new_const(1), Belt::new_const(2), Belt::new_const(3), Belt::new_const(4)],
            hash_from_limbs(1, 2, 3, 4, 5),
            hash_from_limbs(6, 7, 8, 9, 10),
            57_600,
        );
        assert_eq!(entry.key, NOTE_DATA_KEY_BRIDGE_WITHDRAWAL);

        let decoded = DecodedNoteDataEntry::from_raw_entry(&entry);
        match decoded.payload {
            DecodedNoteDataPayload::BridgeWithdrawal(bridge_payload) => {
                assert_eq!(bridge_payload.version, 0);
                assert_eq!(
                    bridge_payload.beid,
                    vec![
                        Belt::new_const(1),
                        Belt::new_const(2),
                        Belt::new_const(3),
                        Belt::new_const(4)
                    ]
                );
                assert_eq!(bridge_payload.base_hash, hash_from_limbs(1, 2, 3, 4, 5));
                assert_eq!(bridge_payload.lock_root, hash_from_limbs(6, 7, 8, 9, 10));
                assert_eq!(bridge_payload.base_batch_end, 57_600);
            }
            other => panic!("expected typed bridge withdrawal payload, got {other:?}"),
        }
        assert!(decoded.decode_error.is_none());
    }

    #[test]
    fn fixture_jam_contains_expected_cases() {
        let cases = decode_fixtures()
            .into_iter()
            .map(|fixture| normalize_case_tag(&fixture.case).to_string())
            .collect::<BTreeSet<_>>();
        let expected = [
            "all-keys", "lock-single", "lock-v2", "lock-v4", "bridge-deposit", "lock-v8",
            "lock-v16", "lock-unsupported-version", "bridge-deposit-large",
            "bridge-unsupported-network", "bridge-unsupported-version", "bridge-withdrawal",
            "bridge-withdrawal-unsupported-version", "bridge-withdrawal-long-event", "wildcard",
        ]
        .into_iter()
        .map(str::to_string)
        .collect::<BTreeSet<_>>();
        assert_eq!(cases, expected);
    }

    #[test]
    fn decode_lock_single_note_data_payload() {
        let note_data = fixture_note_data("lock-single");
        let decoded = DecodedNoteData::from(&note_data).0;
        let entry = &decoded[0];
        match &entry.payload {
            DecodedNoteDataPayload::Lock(lock) => {
                let burn = SpendCondition::new(vec![LockPrimitive::Burn]);
                assert_eq!(lock.version, 0);
                assert_eq!(lock.spend_conditions, vec![burn]);
            }
            other => panic!(
                "expected lock payload, got {:?}, error={:?}",
                other, entry.decode_error
            ),
        }
    }

    #[test]
    fn decode_lock_v2_note_data_payload() {
        let note_data = fixture_note_data("lock-v2");
        let decoded = DecodedNoteData::from(&note_data).0;
        let entry = &decoded[0];
        match &entry.payload {
            DecodedNoteDataPayload::Lock(lock) => {
                let burn = SpendCondition::new(vec![LockPrimitive::Burn]);
                assert_eq!(lock.version, 0);
                assert_eq!(lock.spend_conditions, vec![burn.clone(), burn]);
            }
            other => panic!(
                "expected lock payload, got {:?}, error={:?}",
                other, entry.decode_error
            ),
        }
    }

    #[test]
    fn decode_lock_note_data_payload() {
        let note_data = fixture_note_data("lock-v4");
        let decoded = DecodedNoteData::from(&note_data).0;
        let entry = &decoded[0];
        match &entry.payload {
            DecodedNoteDataPayload::Lock(lock) => {
                let burn = SpendCondition::new(vec![LockPrimitive::Burn]);
                assert_eq!(lock.version, 0);
                assert_eq!(
                    lock.spend_conditions,
                    vec![burn.clone(), burn.clone(), burn.clone(), burn]
                );
            }
            other => panic!(
                "expected lock payload, got {:?}, error={:?}",
                other, entry.decode_error
            ),
        }
    }

    #[test]
    fn decode_lock_v8_note_data_payload() {
        let note_data = fixture_note_data("lock-v8");
        let decoded = DecodedNoteData::from(&note_data).0;
        let entry = &decoded[0];
        match &entry.payload {
            DecodedNoteDataPayload::Lock(lock) => {
                let burn = SpendCondition::new(vec![LockPrimitive::Burn]);
                assert_eq!(lock.version, 0);
                assert_eq!(lock.spend_conditions.len(), 8);
                assert!(lock.spend_conditions.iter().all(|sc| sc == &burn));
            }
            other => panic!(
                "expected lock payload, got {:?}, error={:?}",
                other, entry.decode_error
            ),
        }
    }

    #[test]
    fn decode_lock_v16_note_data_payload() {
        let note_data = fixture_note_data("lock-v16");
        let decoded = DecodedNoteData::from(&note_data).0;
        let entry = &decoded[0];
        match &entry.payload {
            DecodedNoteDataPayload::Lock(lock) => {
                let burn = SpendCondition::new(vec![LockPrimitive::Burn]);
                assert_eq!(lock.version, 0);
                assert_eq!(lock.spend_conditions.len(), 16);
                assert!(lock.spend_conditions.iter().all(|sc| sc == &burn));
            }
            other => panic!(
                "expected lock payload, got {:?}, error={:?}",
                other, entry.decode_error
            ),
        }
    }

    #[test]
    fn decode_lock_form_noun_reports_tree_leaf_count() {
        fn simple_sc(v: u64) -> SpendCondition {
            SpendCondition::new(vec![LockPrimitive::Pkh(Pkh::new(1, vec![hash(v)]))])
        }

        let sc1 = simple_sc(11);
        let sc2 = simple_sc(12);
        let sc3 = simple_sc(13);
        let sc4 = simple_sc(14);

        let mut slab: NounSlab<NockJammer> = NounSlab::new();
        let sc1_n = sc1.to_noun(&mut slab);
        let sc2_n = sc2.to_noun(&mut slab);
        let sc3_n = sc3.to_noun(&mut slab);
        let sc4_n = sc4.to_noun(&mut slab);

        let v2_left_pair = T(&mut slab, &[sc1_n, sc2_n]);
        let v2_right_pair = T(&mut slab, &[sc3_n, sc4_n]);
        let v4_pair = T(&mut slab, &[v2_left_pair, v2_right_pair]);
        let v4_lock = T(&mut slab, &[D(4), v4_pair]);

        let space = slab.noun_space();
        let parsed = ParsedLockForm::from_noun(&v4_lock, &space).expect("decode lock form");
        assert_eq!(parsed.spend_condition_count, 4);
        assert_eq!(parsed.spend_conditions, vec![sc1, sc2, sc3, sc4]);
    }

    #[test]
    fn recognized_keys_fallback_to_raw_on_decode_errors() {
        let malformed = 42_u64.jam_bytes();
        let note_data = NoteData::new(vec![NoteDataEntry::from_raw_blob(
            "bridge".to_string(),
            malformed,
        )
        .expect("based malformed bridge payload should decode")]);

        let decoded = DecodedNoteData::from(&note_data).0;
        let entry = &decoded[0];
        assert!(matches!(entry.payload, DecodedNoteDataPayload::Raw));
        assert!(entry.decode_error.is_some());
    }

    #[test]
    fn decode_bridge_deposit_payload() {
        let note_data = fixture_note_data("bridge-deposit");
        let decoded = DecodedNoteData::from(&note_data).0;
        let entry = &decoded[0];
        match &entry.payload {
            DecodedNoteDataPayload::BridgeDeposit(bridge) => {
                assert_eq!(bridge.version, 0);
                assert_eq!(bridge.network, BridgeNetwork::Base);
                assert_eq!(bridge.evm_address_based, [11, 22, 33]);
            }
            other => panic!(
                "expected bridge payload, got {:?}, error={:?}",
                other, entry.decode_error
            ),
        }
    }

    #[test]
    fn decode_bridge_deposit_large_payload() {
        let note_data = fixture_note_data("bridge-deposit-large");
        let decoded = DecodedNoteData::from(&note_data).0;
        let entry = &decoded[0];
        match &entry.payload {
            DecodedNoteDataPayload::BridgeDeposit(bridge) => {
                assert_eq!(bridge.version, 0);
                assert_eq!(bridge.network, BridgeNetwork::Base);
                assert_eq!(
                    bridge.evm_address_based,
                    [4_200_001, 98_765_432, 1_234_567_890]
                );
            }
            other => panic!(
                "expected bridge payload, got {:?}, error={:?}",
                other, entry.decode_error
            ),
        }
    }

    #[test]
    fn decode_bridge_withdrawal_payload() {
        let note_data = fixture_note_data("bridge-withdrawal");
        let decoded = DecodedNoteData::from(&note_data).0;
        let entry = &decoded[0];
        match &entry.payload {
            DecodedNoteDataPayload::BridgeWithdrawal(bridge_w) => {
                assert_eq!(bridge_w.version, 0);
                assert_eq!(bridge_w.beid, canonical_beid(1));
                assert_eq!(bridge_w.base_hash, hash_from_limbs(1, 2, 3, 4, 5));
                assert_eq!(bridge_w.lock_root, hash_from_limbs(6, 7, 8, 9, 10));
                assert_eq!(bridge_w.base_batch_end, 57_600);
            }
            other => panic!(
                "expected bridge withdrawal payload, got {:?}, error={:?}",
                other, entry.decode_error
            ),
        }
    }

    #[test]
    fn decode_bridge_withdrawal_long_event_payload() {
        let note_data = fixture_note_data("bridge-withdrawal-long-event");
        let decoded = DecodedNoteData::from(&note_data).0;
        let entry = &decoded[0];
        match &entry.payload {
            DecodedNoteDataPayload::BridgeWithdrawal(bridge_w) => {
                assert_eq!(bridge_w.version, 0);
                assert_eq!(bridge_w.beid, canonical_beid(101));
                assert_eq!(bridge_w.base_hash, hash_from_limbs(90, 80, 70, 60, 50));
                assert_eq!(bridge_w.lock_root, hash_from_limbs(15, 25, 35, 45, 55));
                assert_eq!(bridge_w.base_batch_end, 88_001);
            }
            other => panic!(
                "expected bridge withdrawal payload, got {:?}, error={:?}",
                other, entry.decode_error
            ),
        }
    }

    #[test]
    fn malformed_recognized_keys_fallback_to_raw_with_decode_error() {
        for case in [
            "lock-unsupported-version", "bridge-unsupported-network", "bridge-unsupported-version",
            "bridge-withdrawal-unsupported-version",
        ] {
            let note_data = fixture_note_data(case);
            let decoded = DecodedNoteData::from(&note_data).0;
            let entry = &decoded[0];
            assert!(
                matches!(entry.payload, DecodedNoteDataPayload::Raw),
                "case {case} should fallback to raw payload"
            );
            assert!(
                entry.decode_error.is_some(),
                "case {case} should include decode error"
            );
        }
    }

    #[test]
    fn decode_all_keys_fixture_includes_wildcard_as_raw() {
        let note_data = fixture_note_data("all-keys");
        let decoded = DecodedNoteData::from(&note_data).0;
        assert_eq!(decoded.len(), 4);
        assert!(decoded.iter().all(|entry| entry.decode_error.is_none()));

        let lock_entry = decoded
            .iter()
            .find(|entry| entry.raw_key == "lock")
            .expect("lock entry");
        match &lock_entry.payload {
            DecodedNoteDataPayload::Lock(lock) => assert_eq!(lock.spend_conditions.len(), 4),
            other => panic!("expected lock payload, got {other:?}"),
        }

        let bridge_entry = decoded
            .iter()
            .find(|entry| entry.raw_key == "bridge")
            .expect("bridge entry");
        assert!(matches!(
            bridge_entry.payload,
            DecodedNoteDataPayload::BridgeDeposit(_)
        ));

        let bridge_withdrawal_entry = decoded
            .iter()
            .find(|entry| entry.raw_key == "bridge-w")
            .expect("bridge withdrawal entry");
        assert!(matches!(
            bridge_withdrawal_entry.payload,
            DecodedNoteDataPayload::BridgeWithdrawal(_)
        ));

        let wildcard_entry = decoded
            .iter()
            .find(|entry| entry.raw_key == "memo")
            .expect("wildcard entry");
        assert!(matches!(
            wildcard_entry.payload,
            DecodedNoteDataPayload::Raw
        ));
    }

    #[test]
    fn from_blob_rejects_diamond_dag_jam_bomb() {
        let mut dag: NounSlab<NockJammer> = NounSlab::new();
        let mut node = nockvm::noun::D(0);
        for _ in 0..30 {
            node = nockvm::noun::T(&mut dag, &[node, node]);
        }
        dag.set_root(node);
        let bomb = dag.jam();
        assert!(bomb.len() < 1024);

        assert!(LockDataPayload::from_blob(&bomb).is_err());
        assert!(BridgeDepositDataPayload::from_blob(&bomb).is_err());
        assert!(BridgeWithdrawalDataPayload::from_blob(&bomb).is_err());
    }
}
