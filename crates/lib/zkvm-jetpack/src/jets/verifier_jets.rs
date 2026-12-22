use nockvm::interpreter::Context;
use nockvm::jets::util::slot;
use nockvm::jets::JetErr;
use nockvm::mem::NockStack;
use nockvm::noun::{Atom, IndirectAtom, Noun, NounSpace};
use nockvm_macros::tas;
use tracing::debug;

use crate::form::belt::Belt;
use crate::form::felt::*;
use crate::form::handle::new_handle_mut_felt;
use crate::form::noun_ext::{AtomMathExt, NounMathExt, NounMathExtHandle};
use crate::form::poly::{BPolySlice, Element, FPolySlice, Poly};
use crate::form::proof::ProofMap;
use crate::form::structs::{collect_proper_list, collect_zmap_entries_strict};
pub struct IndexFeltMap(pub ProofMap<usize, Felt>);
pub struct IndexBeltMap(pub ProofMap<usize, Belt>);

impl IndexFeltMap {
    pub fn try_from(hoon_map: Noun, space: &NounSpace) -> Result<Self, JetErr> {
        let hoon_map_handle = hoon_map.in_space(space);
        let entries = collect_zmap_entries_strict(&hoon_map_handle).map_err(|_| JetErr::Punt)?;
        let mut map = ProofMap::<usize, Felt>::new();

        for term_noun in entries {
            let (k, v): (usize, Felt) = {
                let term_cell = term_noun.as_cell().map_err(|_| JetErr::Punt)?;
                let k = usize::try_from(
                    term_cell
                        .head()
                        .as_atom()
                        .map_err(|_| JetErr::Punt)?
                        .as_u64()
                        .map_err(|_| JetErr::Punt)?,
                )
                .map_err(|_| JetErr::Punt)?;
                let v = *term_cell
                    .tail()
                    .as_atom()
                    .map_err(|_| JetErr::Punt)?
                    .atom()
                    .as_felt(space)
                    .map_err(|_| JetErr::Punt)?;
                (k, v)
            };

            map.insert(k, v);
        }
        Ok(IndexFeltMap(map))
    }
}

impl IndexBeltMap {
    pub fn try_from(hoon_map: Noun, space: &NounSpace) -> Result<Self, JetErr> {
        let hoon_map_handle = hoon_map.in_space(space);
        let entries = collect_zmap_entries_strict(&hoon_map_handle).map_err(|_| JetErr::Punt)?;
        let mut map = ProofMap::<usize, Belt>::new();

        for term_noun in entries {
            let (k, v): (usize, Belt) = {
                let term_cell = term_noun.as_cell().map_err(|_| JetErr::Punt)?;
                let k = usize::try_from(
                    term_cell
                        .head()
                        .as_atom()
                        .map_err(|_| JetErr::Punt)?
                        .as_u64()
                        .map_err(|_| JetErr::Punt)?,
                )
                .map_err(|_| JetErr::Punt)?;
                let v = term_cell
                    .tail()
                    .as_atom()
                    .map_err(|_| JetErr::Punt)?
                    .atom()
                    .as_belt(space)
                    .map_err(|_| JetErr::Punt)?;
                (k, v)
            };

            map.insert(k, v);
        }
        Ok(IndexBeltMap(map))
    }
}

/// Decode a Hoon list of u64 atoms. Proof nouns are attacker-supplied, so a
/// list element with the wrong shape must be an error, never a panic: the
/// serf thread resumes panics, which kills the node.
fn hoon_u64_list(noun: Noun, space: &NounSpace) -> Result<Vec<u64>, JetErr> {
    collect_proper_list(noun, space)
        .map_err(|_| JetErr::Punt)?
        .into_iter()
        .map(|x| {
            x.in_space(space)
                .as_atom()
                .map_err(|_| JetErr::Punt)?
                .as_u64()
                .map_err(|_| JetErr::Punt)
        })
        .collect()
}

/// Decode a Hoon list of Belt atoms, with the same no-panic guarantee.
fn hoon_belt_list(noun: Noun, space: &NounSpace) -> Result<Vec<Belt>, JetErr> {
    collect_proper_list(noun, space)
        .map_err(|_| JetErr::Punt)?
        .into_iter()
        .map(|x| x.in_space(space).as_belt().map_err(|_| JetErr::Punt))
        .collect()
}

// The enclosing Hoon arm still chooses the order of the proofs. Accelerate
// one path only, leaving wide axes and non-field encodings to Hoon.
pub fn verify_merk_proof_jet(context: &mut Context, subject: Noun) -> Result<Noun, JetErr> {
    let space = context.stack.noun_space();
    let sample = slot(subject, 6, &space)?;
    let verified = verify_path(sample, &space).map_err(|_| JetErr::Punt)?;
    Ok(nockvm::noun::D(u64::from(!verified)))
}

fn verify_path(sample: Noun, space: &NounSpace) -> Result<bool, JetErr> {
    fn digest(noun: Noun, space: &NounSpace) -> Result<[u64; 5], JetErr> {
        let mut words = [0; 5];
        for (word, limb) in words.iter_mut().zip(noun.uncell::<5>(space)?) {
            *word = limb.in_space(space).as_atom()?.as_u64()?;
            if !crate::form::belt::based_check(*word) {
                return Err(JetErr::Punt);
            }
        }
        Ok(words)
    }

    let [leaf, axis, root, mut path] = sample.uncell(space)?;
    let axis = axis.in_space(space).as_atom()?.as_u64()?;
    if axis == 0 {
        return Ok(false);
    }
    // Each sibling consumes one axis bit below the leading one.
    let mut siblings = [[0; 5]; u64::BITS as usize - 1];
    let used = &mut siblings[..axis.ilog2() as usize];
    for sibling in used.iter_mut() {
        let cell = path.in_space(space).as_cell()?;
        *sibling = digest(cell.head().noun(), space)?;
        path = cell.tail().noun();
    }
    if path.in_space(space).as_atom()?.as_u64()? != 0 {
        return Err(JetErr::Punt);
    }
    Ok(crate::form::merk::verify_merk_proof(
        digest(leaf, space)?,
        axis,
        digest(root, space)?,
        used,
    ))
}

pub fn evaluate_deep_jet(context: &mut Context, subject: Noun) -> Result<Noun, JetErr> {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let mut sam_cur = sam.in_space(&space).as_cell().map_err(|_| JetErr::Punt)?;

    // Extract all parameters from the subject
    let trace_evaluations = sam_cur.head().noun();
    sam_cur = sam_cur.tail().as_cell().map_err(|_| JetErr::Punt)?;
    let comp_evaluations = sam_cur.head().noun();
    sam_cur = sam_cur.tail().as_cell().map_err(|_| JetErr::Punt)?;
    let trace_elems = sam_cur.head().noun();
    sam_cur = sam_cur.tail().as_cell().map_err(|_| JetErr::Punt)?;
    let comp_elems = sam_cur.head().noun();
    sam_cur = sam_cur.tail().as_cell().map_err(|_| JetErr::Punt)?;
    let num_comp_pieces = sam_cur.head().noun();
    sam_cur = sam_cur.tail().as_cell().map_err(|_| JetErr::Punt)?;
    let weights = sam_cur.head().noun();
    sam_cur = sam_cur.tail().as_cell().map_err(|_| JetErr::Punt)?;
    let heights = sam_cur.head().noun();
    sam_cur = sam_cur.tail().as_cell().map_err(|_| JetErr::Punt)?;
    let full_widths = sam_cur.head().noun();
    sam_cur = sam_cur.tail().as_cell().map_err(|_| JetErr::Punt)?;
    let omega = sam_cur.head().noun();
    sam_cur = sam_cur.tail().as_cell().map_err(|_| JetErr::Punt)?;
    let index = sam_cur.head().noun();
    sam_cur = sam_cur.tail().as_cell().map_err(|_| JetErr::Punt)?;
    let deep_challenge = sam_cur.head().noun();
    let new_comp_eval = sam_cur.tail().noun();

    // Convert nouns to appropriate types
    let Ok(trace_evaluations) = FPolySlice::try_from(trace_evaluations, &space) else {
        debug!("trace_evaluations is not a valid FPolySlice");
        return Err(JetErr::Punt);
    };
    let Ok(comp_evaluations) = FPolySlice::try_from(comp_evaluations, &space) else {
        debug!("comp_evaluations is not a valid FPolySlice");
        return Err(JetErr::Punt);
    };
    let trace_elems = hoon_belt_list(trace_elems, &space)?;
    let comp_elems = hoon_belt_list(comp_elems, &space)?;
    let num_comp_pieces = num_comp_pieces
        .in_space(&space)
        .as_atom()
        .map_err(|_| JetErr::Punt)?
        .as_u64()
        .map_err(|_| JetErr::Punt)?;
    let Ok(weights) = FPolySlice::try_from(weights, &space) else {
        debug!("weights is not a valid FPolySlice");
        return Err(JetErr::Punt);
    };
    let heights = hoon_u64_list(heights, &space)?;
    let full_widths = hoon_u64_list(full_widths, &space)?;
    if heights.len() != full_widths.len() {
        debug!("heights and full_widths must name the same tables");
        return Err(JetErr::Punt);
    }
    let omega = omega.as_felt(&space).map_err(|_| JetErr::Punt)?;
    let index = index
        .in_space(&space)
        .as_atom()
        .map_err(|_| JetErr::Punt)?
        .as_u64()
        .map_err(|_| JetErr::Punt)?;
    let deep_challenge = deep_challenge.as_felt(&space).map_err(|_| JetErr::Punt)?;
    let new_comp_eval = new_comp_eval.as_felt(&space).map_err(|_| JetErr::Punt)?;

    let acc = crate::form::verifier_math::evaluate_deep(
        &trace_evaluations, &comp_evaluations, &trace_elems, &comp_elems, num_comp_pieces,
        &weights, &heights, &full_widths, omega, index, deep_challenge, new_comp_eval,
    )
    .map_err(|_| JetErr::Punt)?;
    // Return the result as a Noun
    let (res_atom, res_felt): (IndirectAtom, &mut Felt) = new_handle_mut_felt(&mut context.stack);
    *res_felt = acc;

    Ok(res_atom.as_noun())
}

// =/  add-op   ?:(=(field %base) badd fadd)
// =/  mul-op   ?:(=(field %base) bmul fmul)
// =/  aop-door   ?:(=(field %base) bop fop)
// =/  init-zero=@ux  (lift-op 0)
// =/  init-one=@ux  (lift-op 1)
trait Fops:
    Element + Copy + core::ops::Add<Output = Self> + core::ops::Mul<Output = Self> + PartialEq + Eq
{
    fn to_noun(self, stack: &mut NockStack) -> Noun;
    fn from_noun(noun: Noun, space: &NounSpace) -> Result<Self, JetErr>;
    // =/  pow-op   ?:(=(field %base) bpow fpow)
    fn pow(&self, exp: u64) -> Self;
    // =/  lift-op  ?:(=(field %base) |=(v=@ `@ux`v) lift)
    fn lift(v: Belt) -> Self;
}

impl Fops for Belt {
    fn to_noun(self, stack: &mut NockStack) -> Noun {
        Atom::new(stack, self.as_u64()).as_noun()
    }

    fn from_noun(noun: Noun, space: &NounSpace) -> Result<Self, JetErr> {
        noun.as_belt(space).map_err(|_| JetErr::Punt)
    }

    fn pow(&self, exp: u64) -> Self {
        self.pow_u64(exp)
    }

    fn lift(v: Belt) -> Self {
        v
    }
}

impl Fops for Felt {
    fn to_noun(self, stack: &mut NockStack) -> Noun {
        let (a, b) = new_handle_mut_felt(stack);
        *b = self;
        a.as_noun()
    }

    fn from_noun(noun: Noun, space: &NounSpace) -> Result<Self, JetErr> {
        noun.as_felt(space).copied().map_err(|_| JetErr::Punt)
    }

    fn pow(&self, exp: u64) -> Self {
        fpow_(self, exp)
    }

    fn lift(v: Belt) -> Self {
        Felt::lift(v)
    }
}

pub fn mpeval_jet(context: &mut Context, subject: Noun) -> Result<Noun, JetErr> {
    // |=  $:  field=?(%ext %base)
    //         mp=mp-mega
    //         args=bpoly  :: can be bpoly or fpoly
    //         chals=bpoly
    //         dyns=bpoly
    //         com-map=(map @ elt)
    //     ==
    // ^-  elt
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let stack = &mut context.stack;
    let [field, mp, args, chal_map, dyns, com_map] =
        sam.uncell(&space).map_err(|_| JetErr::Punt)?;
    let chals = BPolySlice::try_from(chal_map, &space)?.0;

    let Ok(dyns) = BPolySlice::try_from(dyns, &space) else {
        return Err(JetErr::Punt);
    };

    let ret = match field.as_direct().map_err(|_| JetErr::Punt)?.data() {
        tas!(b"ext") => {
            let Ok(com_map) = IndexFeltMap::try_from(com_map, &space) else {
                return Err(JetErr::Punt);
            };
            let args = FPolySlice::try_from(args, &space)?.0;
            mpeval::<Felt>(mp, args, chals, dyns.0, Some(&com_map.0), &space)?.to_noun(stack)
        }
        tas!(b"base") => {
            let Ok(com_map) = IndexBeltMap::try_from(com_map, &space) else {
                return Err(JetErr::Punt);
            };
            let args = BPolySlice::try_from(args, &space)?.0;
            mpeval::<Belt>(mp, args, chals, dyns.0, Some(&com_map.0), &space)?.to_noun(stack)
        }
        _ => return Err(JetErr::Punt),
    };

    Ok(ret)
}

fn mpeval<F: Fops>(
    mp: Noun,
    args: &[F],
    chals: &[Belt],
    dyns: &[Belt],
    com_map: Option<&ProofMap<usize, F>>,
    space: &NounSpace,
    //com_map: Noun,
) -> Result<F, JetErr> {
    // ?:  =(~ mp)
    if mp.is_atom() {
        if mp.is_direct() && mp.as_direct().map_err(|_| JetErr::Punt)?.data() == 0 {
            return Ok(F::zero());
        } else {
            return Err(JetErr::Punt);
        }
    }

    // %+  roll  ~(tap by mp)
    // |=  [[k=bpoly v=belt] acc=_init-zero]
    let mp_handle = mp.in_space(space);
    let entries = collect_zmap_entries_strict(&mp_handle).map_err(|_| JetErr::Punt)?;

    entries.into_iter().try_fold(F::zero(), |acc, n| {
        let [k, v] = n.uncell().map_err(|_| JetErr::Punt)?;

        let Ok(k) = BPolySlice::try_from(k.noun(), space) else {
            return Err(JetErr::Punt);
        };
        let v = Belt::from_noun(v.noun(), space).map_err(|_| JetErr::Punt)?;
        // =/  coeff=@ux  (lift-op v)
        let coeff = F::lift(v);
        // ?:  =(init-zero coeff)
        if coeff == F::zero() {
            // acc
            return Ok(acc);
        }

        // %+  add-op  acc
        // %+  mul-op  coeff
        // %+  roll  (range len.k)
        // |=  [i=@ res=_init-one]
        // ?:  =(init-zero res)
        //   init-zero
        let res = k.iter().copied().try_fold(F::one(), |res, ter| {
            let (typ, idx, exp) = crate::form::brek(ter)?;
            let factor = match typ {
                crate::form::MegaTyp::Var => args.get(idx).ok_or(JetErr::Punt)?.pow(exp),
                crate::form::MegaTyp::Rnd => F::lift(*chals.get(idx).ok_or(JetErr::Punt)?).pow(exp),
                crate::form::MegaTyp::Dyn => F::lift(*dyns.get(idx).ok_or(JetErr::Punt)?).pow(exp),
                crate::form::MegaTyp::Con => F::one(),
                crate::form::MegaTyp::Com => com_map
                    .and_then(|map| map.get(&idx))
                    .ok_or(JetErr::Punt)?
                    .pow(exp),
            };
            Ok::<F, JetErr>(res * factor)
        })?;

        Ok(acc + (coeff * res))
    })
}

#[cfg(test)]
mod tests {
    use nockvm::mem::NockStack;
    use nockvm::noun::{D, T};

    use super::{mpeval, IndexBeltMap, IndexFeltMap};
    use crate::form::belt::Belt;
    use crate::form::handle::{finalize_poly, new_handle_mut_slice};
    use crate::form::proof::ProofMap;

    #[test]
    fn merkle_path_obeys_axis_order_and_exact_depth() {
        use nockchain_math::tip5::hash::hash_ten_cell;

        use super::verify_path;
        use crate::jets::tip5_jets::digest_to_noundigest;

        let mut stack = NockStack::new(1 << 20, 0);
        let left = digest_to_noundigest(&mut stack, [1, 2, 3, 4, 5]);
        let right = digest_to_noundigest(&mut stack, [6, 7, 8, 9, 10]);
        let parent = hash_ten_cell([1, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
        let root = digest_to_noundigest(&mut stack, parent);
        let l = T(&mut stack, &[left, D(0)]);
        let r = T(&mut stack, &[right, D(0)]);
        for (leaf, axis, expected, path, valid) in [
            (left, 0, left, D(0), false),
            (left, 1, left, D(0), true),
            (left, 1, right, D(0), false),
            (left, 2, root, r, true),
            (right, 3, root, l, true),
            (right, 2, root, l, false),
        ] {
            let sample = T(&mut stack, &[leaf, D(axis), expected, path]);
            assert_eq!(verify_path(sample, &stack.noun_space()).unwrap(), valid);
        }
        for (axis, path) in [(1, r), (2, D(0)), (2, D(3))] {
            let sample = T(&mut stack, &[left, D(axis), root, path]);
            assert!(verify_path(sample, &stack.noun_space()).is_err());
        }
    }

    #[test]
    fn malformed_map_slots_return_errors() {
        let mut stack = NockStack::new(1 << 20, 0);
        let malformed_map = T(&mut stack, &[D(0), D(0), D(0)]);
        let space = stack.noun_space();

        assert!(IndexFeltMap::try_from(malformed_map, &space).is_err());
        assert!(IndexBeltMap::try_from(malformed_map, &space).is_err());
    }

    #[test]
    fn mpeval_rejects_missing_composition_dependency() {
        let mut stack = NockStack::new(1 << 20, 0);
        let encoded_com_term = 4 | (99 << 3) | (1 << 13);
        let (key_atom, key_data) = new_handle_mut_slice(&mut stack, Some(1));
        key_data[0] = Belt::new_const(encoded_com_term);
        let key = finalize_poly(&mut stack, Some(1), key_atom);
        let entry = T(&mut stack, &[key, D(1)]);
        let polynomial = T(&mut stack, &[entry, D(0), D(0)]);
        let space = stack.noun_space();
        let composition_map = ProofMap::new();

        assert!(
            mpeval::<Belt>(polynomial, &[], &[], &[], Some(&composition_map), &space,).is_err()
        );
    }

    #[test]
    fn mpeval_rejects_invalid_mega_term_type() {
        let mut stack = NockStack::new(1 << 20, 0);
        // %invalid term: type=5, idx=1, exp=1
        let encoded_bad_term = 5 | (1 << 3) | (1 << 13);
        let (key_atom, key_data) = new_handle_mut_slice(&mut stack, Some(1));
        key_data[0] = Belt::new_const(encoded_bad_term);
        let key = finalize_poly(&mut stack, Some(1), key_atom);
        let entry = T(&mut stack, &[key, D(1)]);
        let polynomial = T(&mut stack, &[entry, D(0), D(0)]);
        let space = stack.noun_space();
        let composition_map = ProofMap::new();

        assert!(
            mpeval::<Belt>(polynomial, &[], &[], &[], Some(&composition_map), &space,).is_err()
        );
    }

    #[test]
    fn evaluate_deep_jet_rejects_malformed_proof_inputs() {
        use std::panic::{catch_unwind, AssertUnwindSafe};

        use nockvm::jets::util::test::init_context;
        use nockvm::noun::IndirectAtom;

        use super::evaluate_deep_jet;

        // A valid zero-length fpoly: [len=0 | indirect backing atom].
        let fpoly = |stack: &mut NockStack| {
            let words = [0_u64];
            let dat =
                unsafe { IndirectAtom::new_raw(stack, words.len(), words.as_ptr()) }.as_noun();
            T(stack, &[D(0), dat])
        };

        // (field count and order must match evaluate_deep_jet's sample.)
        let subject_for = |stack: &mut NockStack,
                           trace_elems: nockvm::noun::Noun,
                           heights: nockvm::noun::Noun,
                           full_widths: nockvm::noun::Noun| {
            let f = fpoly(stack);
            let sam = T(
                stack,
                &[
                    f,
                    f, // trace_evaluations, comp_evaluations
                    trace_elems,
                    D(0), // comp_elems: ~
                    D(0), // num_comp_pieces
                    f,    // weights
                    heights,
                    full_widths,
                    D(1), // omega
                    D(0), // index
                    D(1), // deep_challenge
                    D(1), // new_comp_eval
                ],
            );
            let inner = T(stack, &[sam, D(0)]);
            T(stack, &[D(0), inner])
        };

        // A list element that is a cell instead of an atom: must be an
        // error (the serf thread resumes panics, killing the node).
        let context = &mut init_context();
        let stack = &mut context.stack;
        let cell_elem = T(stack, &[D(1), D(1)]);
        let bad_elems = T(stack, &[cell_elem, D(0)]);
        let subject = subject_for(stack, bad_elems, D(0), D(0));
        let result = catch_unwind(AssertUnwindSafe(|| evaluate_deep_jet(context, subject)));
        assert!(result.is_ok(), "cell element must not panic the jet");
        assert!(result.expect("no panic").is_err());

        // A trace window wider than the (empty) trace_elems list.
        let context = &mut init_context();
        let stack = &mut context.stack;
        let heights = T(stack, &[D(4), D(0)]);
        let full_widths = T(stack, &[D(48), D(0)]);
        let subject = subject_for(stack, D(0), heights, full_widths);
        let result = catch_unwind(AssertUnwindSafe(|| evaluate_deep_jet(context, subject)));
        assert!(result.is_ok(), "short trace_elems must not panic the jet");
        assert!(result.expect("no panic").is_err());

        // heights and full_widths naming different table counts.
        let context = &mut init_context();
        let stack = &mut context.stack;
        let heights = T(stack, &[D(4), D(0)]);
        let subject = subject_for(stack, D(0), heights, D(0));
        let result = catch_unwind(AssertUnwindSafe(|| evaluate_deep_jet(context, subject)));
        assert!(result.is_ok(), "mismatched table lists must not panic");
        assert!(result.expect("no panic").is_err());
    }
}
