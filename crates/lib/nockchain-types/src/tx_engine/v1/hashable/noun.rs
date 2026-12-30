use nockchain_math::noun_ext::NounMathExtHandle;
use nockchain_math::poly::BPolySlice;
use nockchain_math::structs::collect_proper_list;
use nockchain_math::tip5;
use nockvm::jets::util::BAIL_FAIL;
use nockvm::jets::JetErr;
use nockvm::noun::{Atom, Noun, NounAllocator, NounSpace, D};
use nockvm_macros::tas;
use noun_serde::{NounDecode, NounEncode};

use super::{hash_list, hash_mary, hash_pair};
use crate::tx_engine::common::Hash;

/// Compatibility wrapper for noun-facing `hash-hashable` callers. The noun
/// frontend lowers into the same direct digest helpers used by handwritten Rust
/// `Hashable` implementations, then re-encodes the final digest as a noun.
pub fn hash_hashable<A: NounAllocator>(stack: &mut A, h: Noun) -> Result<Noun, JetErr> {
    Ok(hash_hashable_digest(stack, h)?.to_noun(stack))
}

/// Converts an arbitrary noun into the canonical recursive `hashable` noun
/// shape used by `note-data.hashable-noun` in tx-engine Hoon.
pub fn noun_hashable<A: NounAllocator>(stack: &mut A, noun: Noun) -> Noun {
    enum Task {
        Visit(Noun),
        CombineCell,
    }

    let mut work = vec![Task::Visit(noun)];
    let mut results = Vec::new();

    while let Some(task) = work.pop() {
        match task {
            Task::Visit(cur) => {
                if !cur.is_cell() {
                    results.push(hashable_leaf_noun(stack, cur));
                } else {
                    let space = stack.noun_space();
                    let cell = cur
                        .in_space(&space)
                        .as_cell()
                        .expect("cell-checked noun must decode as a cell");
                    let head = cell.head().noun();
                    let tail = cell.tail().noun();
                    work.push(Task::CombineCell);
                    work.push(Task::Visit(tail));
                    work.push(Task::Visit(head));
                }
            }
            Task::CombineCell => {
                let right = results.pop().expect("right hashable result");
                let left = results.pop().expect("left hashable result");
                results.push(nockvm::noun::T(stack, &[left, right]));
            }
        }
    }

    results.pop().expect("root hashable result")
}

fn hash_hashable_digest<A: NounAllocator>(stack: &mut A, h: Noun) -> Result<Hash, JetErr> {
    enum Task {
        Eval(Noun),
        CombinePair,
        CombineList(usize),
    }

    let mut work = vec![Task::Eval(h)];
    let mut results: Vec<Hash> = Vec::new();

    while let Some(task) = work.pop() {
        match task {
            Task::Eval(cur) => {
                let space = stack.noun_space();
                let h_cell = cur.in_space(&space).as_cell().map_err(|_| BAIL_FAIL)?;
                let h_head = h_cell.head();
                let h_tail = h_cell.tail();

                let tag = if h_head.is_direct() {
                    h_head
                        .as_atom()
                        .ok()
                        .and_then(|a| a.as_direct().ok())
                        .map(|d| d.data())
                } else {
                    None
                };

                match tag {
                    Some(t) if t == tas!(b"hash") => {
                        results.push(decode_hash_digest_noun(h_tail.noun(), &space)?);
                    }
                    Some(t) if t == tas!(b"leaf") => {
                        results.push(hash_leaf_digest(stack, h_tail.noun())?);
                    }
                    Some(t) if t == tas!(b"list") => {
                        let items =
                            collect_proper_list(h_tail.noun(), &space).map_err(|_| BAIL_FAIL)?;
                        work.push(Task::CombineList(items.len()));
                        for item in items.into_iter().rev() {
                            work.push(Task::Eval(item));
                        }
                    }
                    Some(t) if t == tas!(b"mary") => {
                        let tail_noun = h_tail.noun();
                        results.push(hash_hashable_mary_digest(stack, tail_noun)?);
                    }
                    _ => {
                        let head_noun = h_head.noun();
                        let tail_noun = h_tail.noun();
                        work.push(Task::CombinePair);
                        work.push(Task::Eval(tail_noun));
                        work.push(Task::Eval(head_noun));
                    }
                }
            }
            Task::CombinePair => {
                let right = results.pop().ok_or(BAIL_FAIL)?;
                let left = results.pop().ok_or(BAIL_FAIL)?;
                results.push(hash_pair(&left, &right));
            }
            Task::CombineList(len) => {
                let start = results.len().checked_sub(len).ok_or(BAIL_FAIL)?;
                let digest = hash_list(&results[start..]);
                results.truncate(start);
                results.push(digest);
            }
        }
    }

    results.pop().ok_or(BAIL_FAIL)
}

fn decode_hash_digest_noun(noun: Noun, space: &NounSpace) -> Result<Hash, JetErr> {
    Hash::from_noun(&noun, space).map_err(|_| BAIL_FAIL)
}

pub(crate) fn hash_leaf_digest<A: NounAllocator>(
    stack: &mut A,
    noun: Noun,
) -> Result<Hash, JetErr> {
    let space = stack.noun_space();
    let digest = tip5::hash::hash_noun_varlen_digest(stack, noun, &space)?;
    Hash::try_from_limbs(&digest).map_err(|_| BAIL_FAIL)
}

pub(crate) fn hashable_leaf_noun<A: NounAllocator>(stack: &mut A, noun: Noun) -> Noun {
    tagged_hashable_noun(stack, tas!(b"leaf"), noun)
}

pub(crate) fn hashable_hash_noun<A: NounAllocator>(stack: &mut A, hash: &Hash) -> Noun {
    let noun = hash.to_noun(stack);
    tagged_hashable_noun(stack, tas!(b"hash"), noun)
}

fn hash_hashable_mary_digest<A: NounAllocator>(stack: &mut A, p: Noun) -> Result<Hash, JetErr> {
    let space = stack.noun_space();
    let [ma_step_noun, ma_array] = p.in_space(&space).uncell()?;
    let [ma_array_len_noun, _ma_array_dat] = ma_array.uncell()?;
    let ma_step = ma_step_noun.as_atom()?.as_u64()?;
    let ma_array_len = ma_array_len_noun.as_atom()?.as_u64()?;

    let ma_changed = change_mary_step(stack, p, 1)?;
    let space = stack.noun_space();
    let [_ma_changed_step, ma_changed_array] = ma_changed.in_space(&space).uncell()?;
    let normalized_bpoly = BPolySlice::try_from(ma_changed_array.noun(), &space)?;

    hash_mary(ma_step, ma_array_len, normalized_bpoly.0).map_err(|_| BAIL_FAIL)
}

fn tagged_hashable_noun<A: NounAllocator>(stack: &mut A, tag: u64, payload: Noun) -> Noun {
    nockvm::noun::T(stack, &[D(tag), payload])
}

pub fn bpoly_to_list<A: NounAllocator>(stack: &mut A, sam: Noun) -> Result<Noun, JetErr> {
    let space = stack.noun_space();
    let sam_bpoly = BPolySlice::try_from(sam, &space)?;
    let mut res_list = D(0);
    for belt in sam_bpoly.0.iter().rev() {
        // Belt values are field elements and may exceed DIRECT_MAX, so they must
        // be encoded with Atom::new to allow indirect atoms.
        let belt_noun = belt.to_noun(stack);
        res_list = nockvm::noun::T(stack, &[belt_noun, res_list]);
    }
    Ok(res_list)
}

fn change_mary_step<A: NounAllocator>(
    stack: &mut A,
    ma_noun: Noun,
    new_step: u64,
) -> Result<Noun, JetErr> {
    let space = stack.noun_space();
    let [ma_step_noun, ma_array] = ma_noun.in_space(&space).uncell()?;
    let [array_len_noun, array_dat] = ma_array.uncell()?;

    let ma_step = ma_step_noun.as_atom()?.as_u64()?;
    let array_len = array_len_noun.as_atom()?.as_u64()?;

    if ma_step == new_step {
        return Ok(ma_noun);
    }
    let total = ma_step.checked_mul(array_len).ok_or(BAIL_FAIL)?;
    if new_step == 0 || total % new_step != 0 {
        return Err(BAIL_FAIL);
    }

    let new_array_len = total / new_step;
    let new_step_noun = Atom::new(stack, new_step).as_noun();
    let new_array_len_noun = Atom::new(stack, new_array_len).as_noun();

    Ok(nockvm::noun::T(
        stack,
        &[new_step_noun, new_array_len_noun, array_dat.noun()],
    ))
}
