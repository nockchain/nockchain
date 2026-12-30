use nockchain_math::belt::based_check;
use nockchain_math::noun_ext::NounMathExtHandle;
use nockchain_math::structs::collect_zmap_entries_strict;
use nockchain_math::zoon::zmap::ZMap;
use nockchain_math::zoon::zset::ZSet;
use nockvm::noun::{Noun, NounAllocator, NounSpace, D, SIG, T};
use noun_serde::{NounDecode, NounDecodeError, NounEncode};

use super::note::{Lock, NoteV0, TimelockIntent};
use crate::tx_engine::common::{
    Hash, Name, Nicks, SchnorrPubkey, Signature, Source, TimelockRangeAbsolute,
    TimelockRangeRelative, TxId,
};
use crate::tx_engine::v1::tx::{build_cached_zmap, build_cached_zset, V1NounEncodeError};

//  +$  form
//    $:  id=tx-id  :: hash of +.raw-tx
//        =inputs
//        ::    the "union" of the ranges of valid page-numbers
//        ::    in which all inputs of the tx are able to spend,
//        ::    as enforced by their timelocks
//        =timelock-range
//        ::    the sum of all fees paid by all inputs
//        total-fees=coins
//    ==
//  ++  inputs  (z-map nname input)
//  ++  input   [note=nnote =spend]
//  ++  signature  (z-map schnorr-pubkey schnorr-signature)
//  ++  spend   $:  signature=(unit signature)
//                ::  everything below here is what is hashed for the signature
//                  =seeds
//                  fee=coins
//              ==
//
//  ++  seeds  (z-set seed)
//  ++  seed
//     $:  ::    if non-null, enforces that output note must have precisely
//         ::    this source
//         output-source=(unit source)
//         ::    the .lock of the output note
//         recipient=lock
//         ::    if non-null, enforces that output note must have precisely
//         ::    this timelock (though [~ ~ ~] means ~). null means there
//         ::    is no intent.
//         =timelock-intent
//         ::    quantity of assets gifted to output note
//         gift=coins
//         ::   check that parent hash of every seed is the hash of the
//         ::   parent note
//         parent-hash=^hash
//     ==
//
//

#[derive(Debug, Clone, PartialEq, NounDecode, NounEncode)]
pub struct Input {
    pub note: NoteV0,
    pub spend: Spend,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spend {
    pub signature: Option<Signature>,
    pub seeds: Seeds,
    pub fee: Nicks,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Inputs(pub Vec<(Name, Input)>);

impl NounEncode for Inputs {
    fn to_noun<A: NounAllocator>(&self, stack: &mut A) -> Noun {
        ZMap::try_from_entries(self.0.clone())
            .expect("inputs z-map should encode")
            .to_noun(stack)
    }
}

impl NounDecode for Inputs {
    fn from_noun(noun: &Noun, space: &NounSpace) -> Result<Self, NounDecodeError> {
        let entries = collect_zmap_entries_strict(&noun.in_space(space))
            .map_err(|_| NounDecodeError::Custom("malformed inputs z-map node".into()))?
            .into_iter()
            .map(|entry| {
                let [key, value] = entry
                    .uncell()
                    .map_err(|_| NounDecodeError::Custom("input entry not a pair".into()))?;
                let name = Name::from_noun_handle(&key)?;
                let input = Input::from_noun_handle(&value)?;
                Ok((name, input))
            })
            .collect::<Result<Vec<_>, NounDecodeError>>()?;
        Ok(Self(entries))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RawTx {
    pub id: TxId,
    pub inputs: Inputs,
    pub timelock_range: TimelockRangeAbsolute,
    pub total_fees: Nicks,
}

fn ensure_v0_u64_based(value: u64, field: &'static str) -> Result<(), V1NounEncodeError> {
    if based_check(value) {
        Ok(())
    } else {
        Err(V1NounEncodeError::new(format!(
            "{field} atom is not based: {value}"
        )))
    }
}

fn ensure_v0_nicks_based(nicks: &Nicks, field: &'static str) -> Result<(), V1NounEncodeError> {
    let value = u64::try_from(nicks.0)
        .map_err(|_| V1NounEncodeError::new(format!("{field} exceeded u64")))?;
    ensure_v0_u64_based(value, field)
}

fn ensure_v0_hash_based(hash: &Hash, field: &'static str) -> Result<(), V1NounEncodeError> {
    for belt in &hash.0 {
        ensure_v0_u64_based(belt.as_u64(), field)?;
    }
    Ok(())
}

fn ensure_v0_name_based(name: &Name, field: &'static str) -> Result<(), V1NounEncodeError> {
    ensure_v0_hash_based(&name.first, field)?;
    ensure_v0_hash_based(&name.last, field)
}

fn ensure_v0_pubkey_based(
    pubkey: &SchnorrPubkey,
    field: &'static str,
) -> Result<(), V1NounEncodeError> {
    for belt in pubkey.0.x.0.iter().chain(pubkey.0.y.0.iter()) {
        ensure_v0_u64_based(belt.as_u64(), field)?;
    }
    Ok(())
}

fn ensure_v0_abs_range_based(range: &TimelockRangeAbsolute) -> Result<(), V1NounEncodeError> {
    if let Some(min) = &range.min {
        ensure_v0_u64_based(min.0.as_u64(), "v0.timelock.absolute.min")?;
    }
    if let Some(max) = &range.max {
        ensure_v0_u64_based(max.0.as_u64(), "v0.timelock.absolute.max")?;
    }
    Ok(())
}

fn ensure_v0_rel_range_based(range: &TimelockRangeRelative) -> Result<(), V1NounEncodeError> {
    if let Some(min) = &range.min {
        ensure_v0_u64_based(min.0.as_u64(), "v0.timelock.relative.min")?;
    }
    if let Some(max) = &range.max {
        ensure_v0_u64_based(max.0.as_u64(), "v0.timelock.relative.max")?;
    }
    Ok(())
}

fn ensure_v0_intent_based(intent: &TimelockIntent) -> Result<(), V1NounEncodeError> {
    ensure_v0_abs_range_based(&intent.absolute)?;
    ensure_v0_rel_range_based(&intent.relative)
}

fn try_encode_v0_lock<A: NounAllocator>(
    allocator: &mut A,
    lock: &Lock,
) -> Result<Noun, V1NounEncodeError> {
    ensure_v0_u64_based(lock.keys_required, "v0.lock.keys_required")?;
    for pubkey in &lock.pubkeys {
        ensure_v0_pubkey_based(pubkey, "v0.lock.pubkey")?;
    }
    let m = u64::to_noun(&lock.keys_required, allocator);
    let keys_noun = if lock.pubkeys.is_empty() {
        SIG
    } else {
        let items = lock
            .pubkeys
            .iter()
            .map(|pk| pk.to_noun(allocator))
            .collect();
        build_cached_zset(allocator, items, "v0 lock pubkey z-set")?
    };
    Ok(T(allocator, &[m, keys_noun]))
}

fn try_encode_v0_signature<A: NounAllocator>(
    allocator: &mut A,
    signature: &Signature,
) -> Result<Noun, V1NounEncodeError> {
    for (pubkey, entry) in &signature.0 {
        ensure_v0_pubkey_based(pubkey, "v0.signature.pubkey")?;
        for belt in entry.chal.iter().chain(entry.sig.iter()) {
            ensure_v0_u64_based(belt.as_u64(), "v0.signature.sig")?;
        }
    }
    let entries = signature
        .0
        .iter()
        .map(|(pubkey, entry)| (pubkey.to_noun(allocator), entry.to_noun(allocator)))
        .collect();
    build_cached_zmap(allocator, entries, "v0 signature z-map")
}

fn try_encode_v0_note<A: NounAllocator>(
    allocator: &mut A,
    note: &NoteV0,
) -> Result<Noun, V1NounEncodeError> {
    ensure_v0_u64_based(note.head.origin_page.0.as_u64(), "v0.note.origin_page")?;
    if let Some(intent) = &note.head.timelock.0 {
        ensure_v0_intent_based(intent)?;
    }
    ensure_v0_name_based(&note.tail.name, "v0.note.name")?;
    ensure_v0_hash_based(&note.tail.source.hash, "v0.note.source.hash")?;
    ensure_v0_nicks_based(&note.tail.assets, "v0.note.assets")?;

    let version = note.head.version.to_noun(allocator);
    let origin_page = note.head.origin_page.to_noun(allocator);
    let timelock = note.head.timelock.to_noun(allocator);
    let head = T(allocator, &[version, origin_page, timelock]);

    let name = note.tail.name.to_noun(allocator);
    let lock = try_encode_v0_lock(allocator, &note.tail.lock)?;
    let source = note.tail.source.to_noun(allocator);
    let assets = note.tail.assets.to_noun(allocator);
    let tail = T(allocator, &[name, lock, source, assets]);
    Ok(T(allocator, &[head, tail]))
}

fn try_encode_v0_seed<A: NounAllocator>(
    allocator: &mut A,
    seed: &Seed,
) -> Result<Noun, V1NounEncodeError> {
    if let Some(source) = &seed.output_source {
        ensure_v0_hash_based(&source.hash, "v0.seed.output_source.hash")?;
    }
    if let Some(intent) = &seed.timelock_intent {
        ensure_v0_intent_based(intent)?;
    }
    ensure_v0_nicks_based(&seed.gift, "v0.seed.gift")?;
    ensure_v0_hash_based(&seed.parent_hash, "v0.seed.parent_hash")?;

    let output_source = seed.output_source.to_noun(allocator);
    let recipient = try_encode_v0_lock(allocator, &seed.recipient)?;
    let timelock_intent = seed.timelock_intent.to_noun(allocator);
    let gift = seed.gift.to_noun(allocator);
    let parent_hash = seed.parent_hash.to_noun(allocator);
    Ok(T(
        allocator,
        &[output_source, recipient, timelock_intent, gift, parent_hash],
    ))
}

impl RawTx {
    /// Fallibly validate base-field invariants and encode a v0 transaction to a
    /// noun using cached Tip5 digests without invoking panicking z-tree paths.
    pub fn try_to_noun<A: NounAllocator>(
        &self,
        allocator: &mut A,
    ) -> Result<Noun, V1NounEncodeError> {
        ensure_v0_hash_based(&self.id, "v0.raw_tx.id")?;
        ensure_v0_abs_range_based(&self.timelock_range)?;
        ensure_v0_nicks_based(&self.total_fees, "v0.raw_tx.total_fees")?;
        for (name, _) in &self.inputs.0 {
            ensure_v0_name_based(name, "v0.input.name")?;
        }

        let mut input_entries = Vec::with_capacity(self.inputs.0.len());
        for (name, input) in &self.inputs.0 {
            ensure_v0_nicks_based(&input.spend.fee, "v0.spend.fee")?;
            let name_noun = name.to_noun(allocator);
            let note_noun = try_encode_v0_note(allocator, &input.note)?;
            let sig_noun = match &input.spend.signature {
                None => D(0),
                Some(sig) => {
                    let encoded = try_encode_v0_signature(allocator, sig)?;
                    T(allocator, &[D(0), encoded])
                }
            };
            let mut seed_nouns = Vec::with_capacity(input.spend.seeds.seeds.len());
            for seed in &input.spend.seeds.seeds {
                seed_nouns.push(try_encode_v0_seed(allocator, seed)?);
            }
            let seeds_noun = build_cached_zset(allocator, seed_nouns, "v0 seeds z-set")?;
            let fee_noun = input.spend.fee.to_noun(allocator);
            let inner = T(allocator, &[seeds_noun, fee_noun]);
            let spend_noun = T(allocator, &[sig_noun, inner]);
            let input_noun = T(allocator, &[note_noun, spend_noun]);
            input_entries.push((name_noun, input_noun));
        }

        let id = self.id.to_noun(allocator);
        let inputs = build_cached_zmap(allocator, input_entries, "v0 inputs z-map")?;
        let range = self.timelock_range.to_noun(allocator);
        let fees = self.total_fees.to_noun(allocator);
        Ok(T(allocator, &[id, inputs, range, fees]))
    }
}

impl NounEncode for RawTx {
    fn to_noun<A: NounAllocator>(&self, stack: &mut A) -> Noun {
        let id = self.id.to_noun(stack);
        let inputs = self.inputs.to_noun(stack);
        let range = self.timelock_range.to_noun(stack);
        let fees = self.total_fees.to_noun(stack);
        nockvm::noun::T(stack, &[id, inputs, range, fees])
    }
}

impl NounDecode for RawTx {
    fn from_noun(noun: &Noun, space: &NounSpace) -> Result<Self, NounDecodeError> {
        let cell = noun.in_space(space).as_cell()?;
        let id_noun = cell.head().noun();
        let id = TxId::from_noun(&id_noun, space)?;

        let tail = cell.tail();
        let cell = tail.as_cell()?;
        let inputs_noun = cell.head().noun();
        let inputs = Inputs::from_noun(&inputs_noun, space)?;

        let tail = cell.tail();
        let cell = tail.as_cell()?;
        let range_noun = cell.head().noun();
        let timelock_range = TimelockRangeAbsolute::from_noun(&range_noun, space)?;

        let fees_noun = cell.tail().noun();
        let total_fees = Nicks::from_noun(&fees_noun, space)?;

        Ok(Self {
            id,
            inputs,
            timelock_range,
            total_fees,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seeds {
    pub seeds: Vec<Seed>,
}

#[derive(Debug, Clone, PartialEq, Eq, NounDecode, NounEncode)]
pub struct Seed {
    pub output_source: Option<Source>,
    pub recipient: Lock,
    pub timelock_intent: Option<TimelockIntent>,
    pub gift: Nicks,
    pub parent_hash: Hash,
}

impl NounEncode for Seeds {
    fn to_noun<A: NounAllocator>(&self, stack: &mut A) -> Noun {
        ZSet::try_from_items(self.seeds.clone())
            .expect("seed z-set should encode")
            .to_noun(stack)
    }
}

impl NounDecode for Seeds {
    fn from_noun(noun: &Noun, space: &NounSpace) -> Result<Self, NounDecodeError> {
        let mut seeds = Vec::new();
        let mut stack = vec![*noun];
        while let Some(node) = stack.pop() {
            if let Ok(atom) = node.in_space(space).as_atom() {
                if atom.as_u64()? == 0 {
                    continue;
                }
                return Err(NounDecodeError::ExpectedCell);
            }

            let cell = node
                .in_space(space)
                .as_cell()
                .map_err(|_| NounDecodeError::Custom("seed node not a cell".into()))?;
            let seed_noun = cell.head().noun();
            let seed = Seed::from_noun(&seed_noun, space)?;
            seeds.push(seed);

            let branches = cell
                .tail()
                .as_cell()
                .map_err(|_| NounDecodeError::Custom("seed branches not a cell".into()))?;
            stack.push(branches.tail().noun());
            stack.push(branches.head().noun());
        }

        Ok(Seeds { seeds })
    }
}

impl NounEncode for Spend {
    fn to_noun<A: NounAllocator>(&self, stack: &mut A) -> Noun {
        let signature = self.signature.to_noun(stack);
        let seeds = self.seeds.to_noun(stack);
        let fee = self.fee.to_noun(stack);
        let inner = nockvm::noun::T(stack, &[seeds, fee]);
        nockvm::noun::T(stack, &[signature, inner])
    }
}

impl NounDecode for Spend {
    fn from_noun(noun: &Noun, space: &NounSpace) -> Result<Self, NounDecodeError> {
        let cell = noun.in_space(space).as_cell()?;
        let sig_noun = cell.head().noun();
        let signature = Option::<Signature>::from_noun(&sig_noun, space)?;
        let inner = cell.tail().as_cell()?;
        let seeds_noun = inner.head().noun();
        let fee_noun = inner.tail().noun();
        let seeds = Seeds::from_noun(&seeds_noun, space)?;
        let fee = Nicks::from_noun(&fee_noun, space)?;

        Ok(Spend {
            signature,
            seeds,
            fee,
        })
    }
}
