use bytes::Bytes;
use nockapp::noun::slab::{NockJammer, NounSlab};
use nockapp::noun::NounEncodeJamExt;
use nockapp::utils::make_tas;
use nockapp::Noun;
use nockchain_math::belt::{based_check, Belt};
use nockchain_math::noun_ext::NounMathExtHandle;
use nockchain_math::owned_based_noun::{
    owned_based_noun_decode_error, OwnedBasedNoun, MAX_OWNED_BASED_NOUN_NODES,
};
use nockchain_math::structs::collect_zmap_entries_strict;
use nockchain_math::zoon::common::DefaultTipHasher;
use nockchain_math::zoon::zmap::{self, ZMap};
use nockvm::noun::{NounAllocator, NounSpace, D};
use noun_serde::{NounDecode, NounDecodeError, NounEncode};

use crate::tx_engine::common::{BlockHeight, Hash, Name, Nicks, Version};
use crate::tx_engine::v0::NoteV0;
use crate::tx_engine::v1::tx::{build_cached_zmap, Lock, V1NounEncodeError};

pub fn validate_note_data_key(key: &str) -> Result<u64, NounDecodeError> {
    let bytes = key.as_bytes();
    if bytes.len() > 8 || bytes.last() == Some(&0) {
        return Err(NounDecodeError::Custom(
            "note-data key must be a canonical base-field atom".into(),
        ));
    }
    let mut buf = [0u8; 8];
    buf[..bytes.len()].copy_from_slice(bytes);
    let value = u64::from_le_bytes(buf);
    if !based_check(value) {
        return Err(NounDecodeError::Custom(format!(
            "note-data key atom is not based: {value}"
        )));
    }
    Ok(value)
}

#[derive(Debug, Clone, PartialEq, Eq, NounDecode, NounEncode)]
pub struct BalanceUpdate {
    pub height: BlockHeight,
    pub block_id: Hash,
    pub notes: Balance,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Balance(pub Vec<(Name, Note)>);

impl NounEncode for Balance {
    fn to_noun<A: NounAllocator>(&self, stack: &mut A) -> Noun {
        ZMap::try_from_entries(self.0.clone())
            .expect("balance z-map should encode")
            .to_noun(stack)
    }
}

impl NounDecode for Balance {
    fn from_noun(noun: &Noun, space: &NounSpace) -> Result<Self, NounDecodeError> {
        Ok(Balance(
            ZMap::<Name, Note>::from_noun(noun, space)?.into_entries(),
        ))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Note {
    V0(NoteV0),
    V1(NoteV1),
}
/// Version 1 note representation
#[derive(Debug, Clone, PartialEq, Eq, NounEncode, NounDecode)]
pub struct NoteV1 {
    pub version: Version,
    pub origin_page: BlockHeight,
    pub name: Name,
    pub note_data: NoteData,
    pub assets: Nicks,
}

impl NounEncode for Note {
    fn to_noun<A: NounAllocator>(&self, stack: &mut A) -> Noun {
        match self {
            Note::V0(note) => NoteV0::to_noun(note, stack),
            Note::V1(note) => NoteV1::to_noun(note, stack),
        }
    }
}

impl NounDecode for Note {
    fn from_noun(noun: &Noun, space: &NounSpace) -> Result<Self, NounDecodeError> {
        let cell = noun.in_space(space).as_cell()?;
        let hed = cell.head().noun();
        match hed.is_cell() {
            true => Ok(Note::V0(NoteV0::from_noun(noun, space)?)),
            false => Ok(Note::V1(NoteV1::from_noun(noun, space)?)),
        }
    }
}

impl NoteV1 {
    pub fn new(origin_page: BlockHeight, name: Name, note_data: NoteData, assets: Nicks) -> Self {
        Self {
            version: Version::V1,
            origin_page,
            name,
            note_data,
            assets,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteData(pub Vec<NoteDataEntry>);

impl NoteData {
    pub fn new(entries: Vec<NoteDataEntry>) -> Self {
        Self(entries)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &NoteDataEntry> {
        self.0.iter()
    }

    pub fn from_noun_entry_value(
        noun: &Noun,
        key: &str,
        space: &NounSpace,
    ) -> Result<NoteDataValue, NounDecodeError> {
        NoteDataValue::decode_for_key(key, *noun, space)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoteDataValue {
    Lock { lock: Box<Lock> },
    BridgeDeposit(BridgeDepositNoteData),
    BridgeWithdrawal(BridgeWithdrawalNoteData),
    Noun(OwnedBasedNoun),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeDepositNoteData {
    pub evm_address_based: [u64; 3],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeWithdrawalNoteData {
    pub beid: Vec<Belt>,
    pub base_hash: Hash,
    pub lock_root: Hash,
    pub base_batch_end: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, NounEncode, NounDecode)]
enum LockPayloadNoun {
    #[noun(tag = 0)]
    V0(Lock),
}

#[derive(Debug, Clone, PartialEq, Eq, NounEncode, NounDecode)]
enum BridgeDepositPayloadNoun {
    #[noun(tag = 0)]
    V0(String, [u64; 3]),
}

#[derive(Debug, Clone, PartialEq, Eq, NounEncode, NounDecode)]
enum BridgeWithdrawalPayloadNoun {
    #[noun(tag = 0)]
    V0(Vec<Belt>, Hash, Hash, u64),
}

pub const NOTE_DATA_KEY_LOCK: &str = "lock";
pub const NOTE_DATA_KEY_BRIDGE_DEPOSIT: &str = "bridge";
pub const NOTE_DATA_KEY_BRIDGE_WITHDRAWAL: &str = "bridge-w";
const BRIDGE_DEPOSIT_NETWORK_BASE: &str = "base";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoteDataEntry {
    pub key: String,
    pub value: NoteDataValue,
}

impl NoteDataEntry {
    pub fn new<V: Into<NoteDataValue>>(key: String, value: V) -> Self {
        Self {
            key,
            value: value.into(),
        }
    }

    pub fn lock(lock: Lock) -> Self {
        Self::new(
            NOTE_DATA_KEY_LOCK.to_string(),
            NoteDataValue::Lock {
                lock: Box::new(lock),
            },
        )
    }

    pub fn bridge_deposit(evm_address_based: [u64; 3]) -> Self {
        Self::new(
            NOTE_DATA_KEY_BRIDGE_DEPOSIT.to_string(),
            BridgeDepositNoteData { evm_address_based },
        )
    }

    pub fn bridge_withdrawal(
        beid: Vec<Belt>,
        base_hash: Hash,
        lock_root: Hash,
        base_batch_end: u64,
    ) -> Self {
        Self::new(
            NOTE_DATA_KEY_BRIDGE_WITHDRAWAL.to_string(),
            BridgeWithdrawalNoteData {
                beid,
                base_hash,
                lock_root,
                base_batch_end,
            },
        )
    }

    pub fn raw_blob(&self) -> Bytes {
        self.value.raw_blob()
    }

    pub fn from_raw_blob(key: String, blob: Bytes) -> Result<Self, NounDecodeError> {
        const DEFAULT_NOTE_DATA_MAX_DEPTH: usize = 2_048;
        validate_note_data_key(&key)?;

        let mut slab: NounSlab<NockJammer> = NounSlab::new();
        let mut remaining_nodes = MAX_OWNED_BASED_NOUN_NODES;
        let noun = slab
            .cue_into_with_node_and_logical_budget(
                &blob, &mut remaining_nodes, DEFAULT_NOTE_DATA_MAX_DEPTH,
                MAX_OWNED_BASED_NOUN_NODES,
            )
            .map_err(|err| {
                NounDecodeError::Custom(format!("failed to cue note-data blob: {err}"))
            })?;
        Self::from_cued_blob(key, noun, &slab.noun_space())
    }

    /// Interpret note data after the caller has cued the blob with its ingress limits.
    pub fn from_cued_blob(
        key: String,
        noun: Noun,
        space: &NounSpace,
    ) -> Result<Self, NounDecodeError> {
        validate_note_data_key(&key)?;
        let value = NoteDataValue::decode_for_key(&key, noun, space).map_err(|err| {
            NounDecodeError::Custom(format!(
                "failed to decode note-data blob for key {key:?}: {err}"
            ))
        })?;
        Ok(Self { key, value })
    }

    fn value_noun<A: NounAllocator>(&self, allocator: &mut A) -> Noun {
        self.value.to_noun(allocator)
    }
}

impl NoteDataValue {
    fn typed_payload_noun<A: NounAllocator>(&self, allocator: &mut A) -> Option<Noun> {
        match self {
            Self::Lock { lock } => {
                Some(LockPayloadNoun::V0(lock.as_ref().clone()).to_noun(allocator))
            }
            Self::BridgeDeposit(bridge) => Some(
                BridgeDepositPayloadNoun::V0(
                    BRIDGE_DEPOSIT_NETWORK_BASE.to_string(),
                    bridge.evm_address_based,
                )
                .to_noun(allocator),
            ),
            Self::BridgeWithdrawal(bridge) => Some(
                BridgeWithdrawalPayloadNoun::V0(
                    bridge.beid.clone(),
                    bridge.base_hash.clone(),
                    bridge.lock_root.clone(),
                    bridge.base_batch_end,
                )
                .to_noun(allocator),
            ),
            Self::Noun(_) => None,
        }
    }

    pub fn raw_blob(&self) -> Bytes {
        if let Self::Noun(noun) = self {
            return noun.jam_bytes();
        }

        let mut slab: NounSlab<NockJammer> = NounSlab::new();
        let noun = self
            .typed_payload_noun(&mut slab)
            .expect("typed note-data values must encode");
        slab.set_root(noun);
        slab.jam()
    }

    pub(crate) fn to_noun<A: NounAllocator>(&self, allocator: &mut A) -> Noun {
        if let Some(noun) = self.typed_payload_noun(allocator) {
            return noun;
        }

        let Self::Noun(noun) = self else {
            unreachable!("typed payloads must be handled above");
        };
        noun.to_noun(allocator)
    }

    pub fn try_to_noun<A: NounAllocator>(
        &self,
        allocator: &mut A,
    ) -> Result<Noun, V1NounEncodeError> {
        match self {
            Self::Lock { lock } => {
                let lock_noun = lock.try_to_noun(allocator)?;
                Ok(nockvm::noun::T(allocator, &[D(0), lock_noun]))
            }
            Self::BridgeDeposit(bridge) => {
                if !bridge.evm_address_based.iter().copied().all(based_check) {
                    return Err(V1NounEncodeError::new(
                        "bridge-deposit evm_address_based atom is not based",
                    ));
                }
                self.typed_payload_noun(allocator)
                    .ok_or_else(|| V1NounEncodeError::new("failed to encode bridge-deposit"))
            }
            Self::BridgeWithdrawal(bridge) => {
                if !bridge.beid.iter().all(|belt| based_check(belt.as_u64()))
                    || !bridge
                        .base_hash
                        .0
                        .iter()
                        .all(|belt| based_check(belt.as_u64()))
                    || !bridge
                        .lock_root
                        .0
                        .iter()
                        .all(|belt| based_check(belt.as_u64()))
                    || !based_check(bridge.base_batch_end)
                {
                    return Err(V1NounEncodeError::new(
                        "bridge-withdrawal atom is not based",
                    ));
                }
                self.typed_payload_noun(allocator)
                    .ok_or_else(|| V1NounEncodeError::new("failed to encode bridge-withdrawal"))
            }
            Self::Noun(noun) => Ok(noun.to_noun(allocator)),
        }
    }

    fn raw_noun_value(raw_value: Noun, space: &NounSpace) -> Result<Self, NounDecodeError> {
        OwnedBasedNoun::from_noun(raw_value, space)
            .map(Self::Noun)
            .map_err(owned_based_noun_decode_error)
    }

    fn decode_for_key(
        key: &str,
        raw_value: Noun,
        space: &NounSpace,
    ) -> Result<Self, NounDecodeError> {
        Ok(match key {
            NOTE_DATA_KEY_LOCK => match LockPayloadNoun::from_noun(&raw_value, space) {
                Ok(LockPayloadNoun::V0(lock)) if lock_is_based(&lock) => Self::Lock {
                    lock: Box::new(lock),
                },
                _ => Self::raw_noun_value(raw_value, space)?,
            },
            NOTE_DATA_KEY_BRIDGE_DEPOSIT => {
                match BridgeDepositPayloadNoun::from_noun(&raw_value, space) {
                    Ok(BridgeDepositPayloadNoun::V0(network, evm_address_based))
                        if network == BRIDGE_DEPOSIT_NETWORK_BASE
                            && evm_address_based.iter().all(|&word| based_check(word)) =>
                    {
                        Self::BridgeDeposit(BridgeDepositNoteData { evm_address_based })
                    }
                    _ => Self::raw_noun_value(raw_value, space)?,
                }
            }
            NOTE_DATA_KEY_BRIDGE_WITHDRAWAL => {
                match BridgeWithdrawalPayloadNoun::from_noun(&raw_value, space) {
                    Ok(BridgeWithdrawalPayloadNoun::V0(
                        beid,
                        base_hash,
                        lock_root,
                        base_batch_end,
                    )) if based_check(base_batch_end) => {
                        Self::BridgeWithdrawal(BridgeWithdrawalNoteData {
                            beid,
                            base_hash,
                            lock_root,
                            base_batch_end,
                        })
                    }
                    _ => Self::raw_noun_value(raw_value, space)?,
                }
            }
            _ => Self::raw_noun_value(raw_value, space)?,
        })
    }
}

fn lock_is_based(lock: &Lock) -> bool {
    lock.flatten_spend_conditions().iter().all(|sc| {
        sc.0.iter().all(|prim| match prim {
            crate::tx_engine::v1::LockPrimitive::Pkh(pkh) => based_check(pkh.m),
            _ => true,
        })
    })
}

impl From<OwnedBasedNoun> for NoteDataValue {
    fn from(value: OwnedBasedNoun) -> Self {
        Self::Noun(value)
    }
}

impl From<Lock> for NoteDataValue {
    fn from(value: Lock) -> Self {
        Self::Lock {
            lock: Box::new(value),
        }
    }
}

impl From<BridgeDepositNoteData> for NoteDataValue {
    fn from(value: BridgeDepositNoteData) -> Self {
        Self::BridgeDeposit(value)
    }
}

impl From<BridgeWithdrawalNoteData> for NoteDataValue {
    fn from(value: BridgeWithdrawalNoteData) -> Self {
        Self::BridgeWithdrawal(value)
    }
}

impl NoteData {
    pub fn try_to_noun<A: NounAllocator>(
        &self,
        allocator: &mut A,
    ) -> Result<Noun, V1NounEncodeError> {
        for entry in &self.0 {
            validate_note_data_key(&entry.key)
                .map_err(|err| V1NounEncodeError::new(format!("note-data key: {err}")))?;
        }
        let mut entries = Vec::with_capacity(self.0.len());
        for entry in &self.0 {
            let key = make_tas(allocator, &entry.key).as_noun();
            let value = entry.value.try_to_noun(allocator)?;
            entries.push((key, value));
        }
        build_cached_zmap(allocator, entries, "note-data z-map")
    }
}

impl NounEncode for NoteData {
    fn to_noun<A: NounAllocator>(&self, allocator: &mut A) -> Noun {
        self.0.iter().fold(D(0), |map, entry| {
            let mut key = make_tas(allocator, &entry.key).as_noun();
            // TODO error if key is not a belt

            let mut value = entry.value_noun(allocator);
            zmap::z_map_put(allocator, &map, &mut key, &mut value, &DefaultTipHasher)
                .expect("failed to encode note-data entry")
        })
    }
}

impl NounDecode for NoteData {
    fn from_noun(noun: &Noun, space: &NounSpace) -> Result<Self, NounDecodeError> {
        let handle = noun.in_space(space);
        let entries = collect_zmap_entries_strict(&handle)
            .map_err(|_| NounDecodeError::Custom("malformed note-data z-map node".into()))?
            .into_iter()
            .map(|entry| {
                let [raw_key, raw_value] = entry.uncell().map_err(|_| {
                    NounDecodeError::Custom("note-data entry must be a cell".into())
                })?;

                let key_atom = raw_key
                    .as_atom()
                    .map_err(|_| NounDecodeError::Custom("note-data key must be an atom".into()))?;

                let key = key_atom.into_string().map_err(|err| {
                    NounDecodeError::Custom(format!(
                        "failed to convert note-data key to string: {err}"
                    ))
                })?;
                validate_note_data_key(&key)?;

                let raw_value = raw_value.noun();
                let value =
                    NoteDataValue::decode_for_key(&key, raw_value, space).map_err(|err| {
                        NounDecodeError::Custom(format!(
                            "failed to decode note-data value for key {key:?}: {err}"
                        ))
                    })?;

                Ok(NoteDataEntry {
                    key: key.clone(),
                    value,
                })
            })
            .collect::<Result<Vec<_>, NounDecodeError>>()?;

        Ok(Self(entries))
    }
}

#[cfg(test)]
mod tests {
    use nockapp::noun::NounEncodeJamExt;
    use nockchain_math::belt::PRIME;
    use nockchain_math::owned_based_noun::OwnedBasedNoun;
    use nockvm::mem::NockStack;
    use nockvm::noun::{Atom, NounAllocator};

    use super::*;
    use crate::tx_engine::v1::tx::{LockPrimitive, SpendCondition};

    #[test]
    fn typed_lock_note_data_roundtrips() {
        let note_data = NoteData::new(vec![NoteDataEntry::lock(Lock::SpendCondition(
            SpendCondition::new(vec![LockPrimitive::Burn]),
        ))]);

        let mut slab: NounSlab<NockJammer> = NounSlab::new();
        let noun = note_data.to_noun(&mut slab);
        let space = slab.noun_space();
        let decoded =
            NoteData::from_noun(&noun, &space).expect("typed lock note-data should decode");

        assert!(matches!(
            decoded.0.as_slice(),
            [NoteDataEntry {
                key,
                value: NoteDataValue::Lock { .. }
            }] if key == NOTE_DATA_KEY_LOCK
        ));
    }

    #[test]
    fn malformed_known_note_data_payload_falls_back_to_owned_based_noun() {
        let entry = NoteDataEntry::from_raw_blob(NOTE_DATA_KEY_LOCK.to_string(), 0_u64.jam_bytes())
            .expect("based raw blob should decode");
        let note_data = NoteData::new(vec![entry.clone()]);

        let mut slab: NounSlab<NockJammer> = NounSlab::new();
        let noun = note_data.to_noun(&mut slab);
        let space = slab.noun_space();
        let decoded =
            NoteData::from_noun(&noun, &space).expect("owned-based note-data should decode");

        assert_eq!(decoded, note_data);
        assert!(matches!(
            decoded.0.as_slice(),
            [NoteDataEntry {
                key,
                value: NoteDataValue::Noun(_)
            }] if key == NOTE_DATA_KEY_LOCK
        ));
    }

    #[test]
    fn owned_based_note_data_raw_blob_matches_jammed_noun() {
        let noun = OwnedBasedNoun::cell(
            OwnedBasedNoun::try_atom(7).expect("atom should be based"),
            OwnedBasedNoun::list(vec![
                OwnedBasedNoun::try_atom(8).expect("atom should be based"),
                OwnedBasedNoun::try_atom(9).expect("atom should be based"),
            ]),
        );
        let value = NoteDataValue::Noun(noun.clone());

        assert_eq!(value.raw_blob(), noun.jam_bytes());
    }

    #[test]
    fn unknown_note_data_value_must_be_based() {
        let mut stack = NockStack::new(8 << 10 << 10, 0);
        let noun = Atom::new(&mut stack, PRIME).as_noun();
        let space = stack.noun_space();

        let err = NoteData::from_noun_entry_value(&noun, "mystery", &space)
            .expect_err("non-based unknown note-data should fail");

        assert!(
            err.to_string()
                .contains("owned based noun atom is not based"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn unknown_memo_note_data_value_must_be_based() {
        let mut slab: NounSlab<NockJammer> = NounSlab::new();
        let mut key = make_tas(&mut slab, "memo").as_noun();
        let mut value = make_tas(&mut slab, "complex v1 lock example").as_noun();
        let noun = zmap::z_map_put(&mut slab, &D(0), &mut key, &mut value, &DefaultTipHasher)
            .expect("memo note-data z-map should encode");
        let space = slab.noun_space();

        let err = NoteData::from_noun(&noun, &space)
            .expect_err("unbased unknown memo note-data should fail");

        assert!(
            err.to_string()
                .contains("failed to decode note-data value for key \"memo\""),
            "unexpected error: {err}"
        );
        assert!(
            err.to_string()
                .contains("owned based noun atom exceeded u64 range"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn typed_note_data_rejects_non_based_fields() {
        let mut stack = NockStack::new(8 << 10 << 10, 0);
        let deposit =
            BridgeDepositPayloadNoun::V0(BRIDGE_DEPOSIT_NETWORK_BASE.to_string(), [1, PRIME, 3])
                .to_noun(&mut stack);
        let space = stack.noun_space();
        assert!(
            NoteData::from_noun_entry_value(&deposit, NOTE_DATA_KEY_BRIDGE_DEPOSIT, &space)
                .is_err(),
            "non-based evm_address_based limb must be rejected"
        );

        let withdrawal = BridgeWithdrawalPayloadNoun::V0(
            vec![Belt::new_const(1)],
            Hash::try_from_limbs(&[1, 2, 3, 4, 5]).expect("valid hash"),
            Hash::try_from_limbs(&[6, 7, 8, 9, 10]).expect("valid hash"),
            PRIME,
        )
        .to_noun(&mut stack);
        let space = stack.noun_space();
        assert!(
            NoteData::from_noun_entry_value(&withdrawal, NOTE_DATA_KEY_BRIDGE_WITHDRAWAL, &space)
                .is_err(),
            "non-based base_batch_end must be rejected"
        );

        // Oversized (> 8 byte) note-data keys must be rejected by NoteData::from_noun.
        let bad_key = make_tas(&mut stack, "toolongkey").as_noun();
        let entry = nockvm::noun::T(&mut stack, &[bad_key, D(7)]);
        let map = nockvm::noun::T(&mut stack, &[entry, D(0), D(0)]);
        let space = stack.noun_space();
        assert!(
            NoteData::from_noun(&map, &space).is_err(),
            "non-based oversized note-data key must be rejected"
        );
    }
}
