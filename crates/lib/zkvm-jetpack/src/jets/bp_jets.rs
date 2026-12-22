use nockvm::interpreter::Context;
use nockvm::jets::util::slot;
use nockvm::jets::{JetErr, Result};
use nockvm::mem::NockStack;
use nockvm::noun::{Atom, Cell, IndirectAtom, Noun, NounSpace, D, NO, T, YES};
use tracing::debug;

use crate::form::belt::*;
use crate::form::bpoly::*;
use crate::form::felt::Felt;
use crate::form::handle::*;
use crate::form::noun_ext::{AtomMathExt, NounMathExt};
use crate::form::poly::*;
use crate::form::structs::collect_proper_list;

pub fn bpoly_to_list_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let stack = &mut context.stack;
    let sam = slot(subject, 6, &space)?;
    bpoly_to_list(stack, sam, &space)
}

pub fn bpoly_to_list(stack: &mut NockStack, sam: Noun, space: &NounSpace) -> Result {
    let Ok(sam_bpoly) = BPolySlice::try_from(sam, space) else {
        return Err(JetErr::Punt);
    };

    //  empty list is a null atom
    let mut res_list = D(0);

    let len = sam_bpoly.len();

    if len == 0 {
        return Err(JetErr::Punt);
    }

    for i in (0..len).rev() {
        let res_atom = Atom::new(stack, sam_bpoly.0[i].into());
        res_list = T(stack, &[res_atom.as_noun(), res_list]);
    }

    Ok(res_list)
}

pub fn bpadd_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let bp = slot(sam, 2, &space)?;
    let bq = slot(sam, 3, &space)?;

    let (Ok(bp_poly), Ok(bq_poly)) = (
        BPolySlice::try_from(bp, &space),
        BPolySlice::try_from(bq, &space),
    ) else {
        return Err(JetErr::Punt);
    };
    if bp_poly.0.is_empty() || bq_poly.0.is_empty() {
        return Err(JetErr::Punt);
    }

    let res_len = std::cmp::max(bp_poly.len(), bq_poly.len());
    let (res, res_poly): (IndirectAtom, &mut [Belt]) =
        try_new_handle_mut_slice(&mut context.stack, Some(res_len)).map_err(|_| JetErr::Punt)?;
    bpadd(bp_poly.0, bq_poly.0, res_poly);

    let res_cell = finalize_poly(&mut context.stack, Some(res_poly.len()), res);

    Ok(res_cell)
}

pub fn bpneg_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let bp = slot(subject, 6, &space)?;

    let Ok(bp_poly) = BPolySlice::try_from(bp, &space) else {
        return Err(JetErr::Punt);
    };
    if bp_poly.0.is_empty() {
        return Err(JetErr::Punt);
    }

    let (res, res_poly): (IndirectAtom, &mut [Belt]) =
        try_new_handle_mut_slice(&mut context.stack, Some(bp_poly.len()))
            .map_err(|_| JetErr::Punt)?;
    bpneg(bp_poly.0, res_poly);

    let res_cell = finalize_poly(&mut context.stack, Some(res_poly.len()), res);

    Ok(res_cell)
}

pub fn bpsub_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let p = slot(sam, 2, &space)?;
    let q = slot(sam, 3, &space)?;

    let (Ok(p_poly), Ok(q_poly)) = (
        BPolySlice::try_from(p, &space),
        BPolySlice::try_from(q, &space),
    ) else {
        return Err(JetErr::Punt);
    };
    if p_poly.0.is_empty() || q_poly.0.is_empty() {
        return Err(JetErr::Punt);
    }

    let res_len = std::cmp::max(p_poly.len(), q_poly.len());
    let (res, res_poly): (IndirectAtom, &mut [Belt]) =
        try_new_handle_mut_slice(&mut context.stack, Some(res_len)).map_err(|_| JetErr::Punt)?;
    bpsub(p_poly.0, q_poly.0, res_poly);

    let res_cell = finalize_poly(&mut context.stack, Some(res_poly.len()), res);

    Ok(res_cell)
}

pub fn bpscal_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let c = slot(sam, 2, &space)?;
    let bp = slot(sam, 3, &space)?;
    let (Ok(c_belt), Ok(bp_poly)) = (c.as_belt(&space), BPolySlice::try_from(bp, &space)) else {
        return Err(JetErr::Punt);
    };
    if bp_poly.0.is_empty() {
        return Err(JetErr::Punt);
    }

    let (res, res_poly): (IndirectAtom, &mut [Belt]) =
        try_new_handle_mut_slice(&mut context.stack, Some(bp_poly.len()))
            .map_err(|_| JetErr::Punt)?;
    bpscal(c_belt, bp_poly.0, res_poly);

    let res_cell = finalize_poly(&mut context.stack, Some(res_poly.len()), res);

    Ok(res_cell)
}

pub fn bpmul_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let bp = slot(sam, 2, &space)?;
    let bq = slot(sam, 3, &space)?;

    let (Ok(bp_poly), Ok(bq_poly)) = (
        BPolySlice::try_from(bp, &space),
        BPolySlice::try_from(bq, &space),
    ) else {
        return Err(JetErr::Punt);
    };
    if bp_poly.0.is_empty() || bq_poly.0.is_empty() {
        return Err(JetErr::Punt);
    }

    let res_len = if bp_poly.is_zero() || bq_poly.is_zero() {
        1
    } else {
        bp_poly
            .len()
            .checked_add(bq_poly.len())
            .and_then(|n| n.checked_sub(1))
            .ok_or(JetErr::Punt)?
    };

    let (res_atom, res_poly): (IndirectAtom, &mut [Belt]) =
        try_new_handle_mut_slice(&mut context.stack, Some(res_len)).map_err(|_| JetErr::Punt)?;

    bpmul(bp_poly.0, bq_poly.0, res_poly);
    let res_cell = finalize_poly(&mut context.stack, Some(res_len), res_atom);

    Ok(res_cell)
}

pub fn bp_hadamard_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let bp = slot(sam, 2, &space)?;
    let bq = slot(sam, 3, &space)?;

    let (Ok(bp_poly), Ok(bq_poly)) = (
        BPolySlice::try_from(bp, &space),
        BPolySlice::try_from(bq, &space),
    ) else {
        return Err(JetErr::Punt);
    };
    if bp_poly.0.is_empty() || bq_poly.0.is_empty() || bp_poly.len() != bq_poly.len() {
        return Err(JetErr::Punt);
    }
    let res_len = bp_poly.len();
    let (res, res_poly): (IndirectAtom, &mut [Belt]) =
        try_new_handle_mut_slice(&mut context.stack, Some(res_len)).map_err(|_| JetErr::Punt)?;
    bp_hadamard(bp_poly.0, bq_poly.0, res_poly);

    let res_cell = finalize_poly(&mut context.stack, Some(res_poly.len()), res);

    Ok(res_cell)
}

pub fn bp_ntt_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let bp = slot(sam, 2, &space)?;
    let root = slot(sam, 3, &space)?;

    let (Ok(bp_poly), Ok(root_belt)) = (BPolySlice::try_from(bp, &space), root.as_belt(&space))
    else {
        return Err(JetErr::Punt);
    };
    if bp_poly.0.is_empty() || !bp_poly.0.len().is_power_of_two() {
        return Err(JetErr::Punt);
    }
    let returned_bpoly = bp_ntt(bp_poly.0, &root_belt);
    // TODO: preallocate and pass res buffer into bp_ntt?
    let (res_atom, res_poly): (IndirectAtom, &mut [Belt]) =
        try_new_handle_mut_slice(&mut context.stack, Some(returned_bpoly.len()))
            .map_err(|_| JetErr::Punt)?;
    res_poly.copy_from_slice(&returned_bpoly[..]);

    let res_cell: Noun = finalize_poly(&mut context.stack, Some(res_poly.len()), res_atom);

    Ok(res_cell)
}

pub fn bp_fft_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let p = slot(subject, 6, &space)?;

    let Ok(p_poly) = BPolySlice::try_from(p, &space) else {
        return Err(JetErr::Punt);
    };
    let returned_bpoly = bp_fft(p_poly.0).map_err(|_| JetErr::Punt)?;
    let (res_atom, res_poly): (IndirectAtom, &mut [Belt]) =
        try_new_handle_mut_slice(&mut context.stack, Some(returned_bpoly.len()))
            .map_err(|_| JetErr::Punt)?;

    res_poly.copy_from_slice(&returned_bpoly);

    let res_cell: Noun = finalize_poly(&mut context.stack, Some(res_poly.len()), res_atom);

    Ok(res_cell)
}

pub fn bp_ifft_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let p = slot(subject, 6, &space)?;

    let Ok(p_poly) = BPolySlice::try_from(p, &space) else {
        debug!("p is not a bpoly");
        return Err(JetErr::Punt);
    };

    let returned_bpoly = bp_ifft(p_poly.0).map_err(|_| JetErr::Punt)?;
    let (res_atom, res_poly): (IndirectAtom, &mut [Belt]) =
        try_new_handle_mut_slice(&mut context.stack, Some(returned_bpoly.len()))
            .map_err(|_| JetErr::Punt)?;
    res_poly.copy_from_slice(&returned_bpoly);

    let res_cell = finalize_poly(&mut context.stack, Some(res_poly.len()), res_atom);

    Ok(res_cell)
}

pub fn bp_shift_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let bp = slot(sam, 2, &space)?;
    let c = slot(sam, 3, &space)?;

    let (Ok(bp_poly), Ok(c_belt)) = (BPolySlice::try_from(bp, &space), c.as_belt(&space)) else {
        return Err(JetErr::Punt);
    };
    if bp_poly.0.is_empty() {
        return Err(JetErr::Punt);
    }
    let (res_atom, res_poly): (IndirectAtom, &mut [Belt]) =
        try_new_handle_mut_slice(&mut context.stack, Some(bp_poly.len()))
            .map_err(|_| JetErr::Punt)?;
    bp_shift(bp_poly.0, &c_belt, res_poly);

    let res_cell = finalize_poly(&mut context.stack, Some(res_poly.len()), res_atom);

    Ok(res_cell)
}

pub fn bp_coseword_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let p = slot(sam, 2, &space)?;
    let offset = slot(sam, 6, &space)?;
    let order = slot(sam, 7, &space)?;

    let (Ok(p_poly), Ok(offset_belt), Ok(order_atom)) = (
        BPolySlice::try_from(p, &space),
        offset.as_belt(&space),
        order.as_atom(),
    ) else {
        return Err(JetErr::Punt);
    };
    let order_32: u32 = order_atom.as_u32().map_err(|_| JetErr::Punt)?;
    if (order_32 as usize) < p_poly.len() {
        return Err(JetErr::Punt);
    }
    let root = Belt::from_u32(order_32)
        .ordered_root()
        .map_err(|_| JetErr::Punt)?;
    let returned_bpoly = bp_coseword(p_poly.0, &offset_belt, order_32, &root);
    let (res, res_poly): (IndirectAtom, &mut [Belt]) =
        try_new_handle_mut_slice(&mut context.stack, Some(returned_bpoly.len()))
            .map_err(|_| JetErr::Punt)?;
    res_poly.copy_from_slice(&returned_bpoly);
    let res_cell = finalize_poly(&mut context.stack, Some(res_poly.len()), res);

    Ok(res_cell)
}

pub fn bp_intercosate_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let offset = slot(sam, 2, &space)?;
    let order = slot(sam, 6, &space)?;
    let p = slot(sam, 7, &space)?;

    let (Ok(p_poly), Ok(offset_belt), Ok(order_atom)) = (
        BPolySlice::try_from(p, &space),
        offset.as_belt(&space),
        order.as_atom(),
    ) else {
        debug!("p not a bpoly, offset not a belt, or order not an atom");
        return Err(JetErr::Punt);
    };
    if offset_belt.is_zero() {
        return Err(JetErr::Punt);
    }

    let order_32 = order_atom.as_u32().map_err(|_| JetErr::Punt)?;
    let returned_bpoly =
        bp_intercosate(&offset_belt, order_32, p_poly.0).map_err(|_| JetErr::Punt)?;

    let (res, res_poly): (IndirectAtom, &mut [Belt]) =
        try_new_handle_mut_slice(&mut context.stack, Some(returned_bpoly.len()))
            .map_err(|_| JetErr::Punt)?;
    res_poly.copy_from_slice(&returned_bpoly);

    let res_cell = finalize_poly(&mut context.stack, Some(res_poly.len()), res);

    Ok(res_cell)
}

pub fn init_bpoly_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let stack = &mut context.stack;
    let poly = slot(subject, 6, &space)?;

    let list_belt = collect_proper_list(poly, &space).map_err(|_| JetErr::Punt)?;
    if list_belt.is_empty() {
        return Err(JetErr::Punt);
    }
    let count = list_belt.len();
    let (res, res_poly): (IndirectAtom, &mut [Belt]) =
        try_new_handle_mut_slice(stack, Some(count)).map_err(|_| JetErr::Punt)?;
    init_bpoly(&list_belt, res_poly, &space)?;

    let res_cell = finalize_poly(stack, Some(res_poly.len()), res);
    Ok(res_cell)
}

/// Proof nouns are attacker-supplied: a list element that is not a belt
/// must be an error, never a panic.
pub fn init_bpoly(
    list_belt: &[Noun],
    res_poly: &mut [Belt],
    space: &NounSpace,
) -> std::result::Result<(), JetErr> {
    if list_belt.len() != res_poly.len() {
        return Err(JetErr::Punt);
    }
    for (i, belt_noun) in list_belt.iter().enumerate() {
        let belt = belt_noun.as_belt(space).map_err(|_| JetErr::Punt)?;
        res_poly[i] = belt;
    }
    Ok(())
}

//-------------------------------------------------------------------------
//

pub fn bp_is_zero_jet(_context: &mut Context, subject: Noun) -> Result {
    let space = _context.stack.noun_space();
    let p = slot(subject, 6, &space)?;

    if bp_is_zero(p, &space)? {
        Ok(YES)
    } else {
        Ok(NO)
    }
}

pub fn bp_is_zero(p: Noun, space: &NounSpace) -> std::result::Result<bool, JetErr> {
    let p_slice = BPolySlice::try_from(p, space)?;
    Ok(p_slice.is_zero())
}

pub fn get_bpoly_fields(
    bpoly: Noun,
    space: &NounSpace,
) -> std::result::Result<(Atom, Atom), JetErr> {
    let [bpoly_len, bpoly_dat] = bpoly.uncell(space)?; // +$  bpoly  [len=@ dat=@ux]
    Ok((bpoly_len.as_atom()?, bpoly_dat.as_atom()?))
}

// bpeval-lift: evaluate a bpoly at a felt
pub fn bpeval_lift_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let bp = slot(sam, 2, &space)?;
    let x = slot(sam, 3, &space)?;

    let (Ok(bp_poly), Ok(x_felt)) = (BPolySlice::try_from(bp, &space), x.as_felt(&space)) else {
        debug!("bp not a bpoly or x not a felt");
        return Err(JetErr::Punt);
    };

    let (res_atom, res_felt): (IndirectAtom, &mut Felt) = new_handle_mut_felt(&mut context.stack);
    bpeval_lift(bp_poly.0, x_felt, res_felt);

    Ok(res_atom.as_noun())
}

pub fn bpdvr_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let ba = slot(sam, 2, &space)?;
    let bb = slot(sam, 3, &space)?;

    let (Ok(ba_poly), Ok(bb_poly)) = (
        BPolySlice::try_from(ba, &space),
        BPolySlice::try_from(bb, &space),
    ) else {
        debug!("ba or bb was not a bpoly");
        return Err(JetErr::Punt);
    };

    if ba_poly.0.is_empty() || bb_poly.0.is_empty() || bb_poly.is_zero() {
        debug!("empty polynomial or divide by zero");
        return Err(JetErr::Punt);
    }

    let ba_deg = ba_poly.degree();
    let bb_deg = bb_poly.degree();
    let q_deg = ba_deg.saturating_sub(bb_deg);

    let (q_len, r_len) = if bb_deg == 0 {
        (ba_poly.len() as u32, 1)
    } else if ba_poly.is_zero() {
        (1, 1)
    } else {
        (q_deg + 1, bb_deg + 1)
    };

    let (q_atom, q_poly): (IndirectAtom, &mut [Belt]) =
        try_new_handle_mut_slice(&mut context.stack, Some(q_len as usize))
            .map_err(|_| JetErr::Punt)?;

    let (r_cell, r_poly): (IndirectAtom, &mut [Belt]) =
        try_new_handle_mut_slice(&mut context.stack, Some(r_len as usize))
            .map_err(|_| JetErr::Punt)?;

    bpdvr(ba_poly.0, bb_poly.0, q_poly, r_poly);

    let res_cell_q = finalize_poly(&mut context.stack, Some(q_len as usize), q_atom);

    let r_final_len = (r_poly.degree() + 1) as usize;
    // Relocate the high-bit `0x1` sentinel word whenever the canonical remainder
    // is shorter than `r_len` (which happens for every `bb_deg >= 1, ba != 0`),
    // so the returned bpoly satisfies Hoon's `len`/`dat` sentinel invariant.
    let res_cell_r = if r_final_len == r_len as usize {
        finalize_poly(&mut context.stack, Some(r_final_len), r_cell)
    } else {
        let (r_trimmed_atom, r_trimmed_poly): (IndirectAtom, &mut [Belt]) =
            try_new_handle_mut_slice(&mut context.stack, Some(r_final_len))
                .map_err(|_| JetErr::Punt)?;
        r_trimmed_poly.copy_from_slice(&r_poly[..r_final_len]);
        finalize_poly(&mut context.stack, Some(r_final_len), r_trimmed_atom)
    };

    Ok(Cell::new(&mut context.stack, res_cell_q, res_cell_r).as_noun())
}

#[cfg(test)]
mod malformed_input_tests {
    use nockchain_math::belt::Belt;
    use nockchain_math::structs::collect_proper_list;
    use nockvm::mem::NockStack;
    use nockvm::noun::{D, T};

    use super::{bp_is_zero, init_bpoly};

    /// Wire nouns are attacker-supplied: malformed input must be an error,
    /// never a panic (the serf thread resumes panics, killing the node).
    #[test]
    fn bp_is_zero_malformed_poly_returns_error() {
        let stack = NockStack::new(1 << 20, 0);
        let space = stack.noun_space();
        assert!(bp_is_zero(D(5), &space).is_err());
    }

    #[test]
    fn init_bpoly_non_belt_element_returns_error() {
        let mut stack = NockStack::new(1 << 20, 0);
        let space = stack.noun_space();
        let cell_elt = T(&mut stack, &[D(1), D(2)]);
        let list = T(&mut stack, &[cell_elt, D(0)]);
        let elems = collect_proper_list(list, &space).expect("list should parse");
        let mut res_poly: [Belt; 1] = [Belt::new_const(0)];
        assert!(init_bpoly(&elems, &mut res_poly, &space).is_err());
    }

    #[test]
    fn bp_jets_punt_on_non_based_scalars_hadamard_mismatch_and_zero_divisors() {
        use nockvm::jets::util::test::{assert_jet_err, init_context};
        use noun_serde::NounEncode;

        use super::*;

        let c = &mut init_context();
        let valid_bp = PolyVec(vec![Belt::new_const(1), Belt::new_const(2)]).to_noun(&mut c.stack);
        let valid_bp_3 = PolyVec(vec![
            Belt::new_const(1),
            Belt::new_const(2),
            Belt::new_const(3),
        ])
        .to_noun(&mut c.stack);
        let zero_bp = PolyVec(vec![Belt::new_const(0)]).to_noun(&mut c.stack);

        // Mismatched lengths in bp_hadamard_jet must punt instead of panicking.
        let mismatch = T(&mut c.stack, &[valid_bp, valid_bp_3]);
        assert_jet_err(c, bp_hadamard_jet, mismatch, JetErr::Punt);

        // Division by zero polynomial punts.
        let div_zero = T(&mut c.stack, &[valid_bp, zero_bp]);
        assert_jet_err(c, bpdvr_jet, div_zero, JetErr::Punt);

        // Non-based scalars and invalid NTT / coseword / intercosate shapes punt.
        let two_64 =
            unsafe { IndirectAtom::new_raw(&mut c.stack, 2, [0u64, 1u64].as_ptr()) }.as_noun();
        for bad_scalar in [
            Atom::new(&mut c.stack, PRIME).as_noun(),
            Atom::new(&mut c.stack, PRIME + 1).as_noun(),
            Atom::new(&mut c.stack, u64::MAX).as_noun(),
            two_64,
        ] {
            let scal_sam = T(&mut c.stack, &[bad_scalar, valid_bp]);
            assert_jet_err(c, bpscal_jet, scal_sam, JetErr::Punt);

            let ntt_sam = T(&mut c.stack, &[valid_bp, bad_scalar]);
            assert_jet_err(c, bp_ntt_jet, ntt_sam, JetErr::Punt);

            let bad_tail =
                unsafe { IndirectAtom::new_raw(&mut c.stack, 2, [PRIME, 1].as_ptr()) }.as_noun();
            let bad_bp = T(&mut c.stack, &[D(1), bad_tail]);
            let add_sam = T(&mut c.stack, &[bad_bp, valid_bp]);
            assert_jet_err(c, bpadd_jet, add_sam, JetErr::Punt);
            assert_jet_err(c, bpsub_jet, add_sam, JetErr::Punt);
            assert_jet_err(c, bpmul_jet, add_sam, JetErr::Punt);
        }

        let ntt_non_pot2 = T(&mut c.stack, &[valid_bp_3, D(1)]);
        assert_jet_err(c, bp_ntt_jet, ntt_non_pot2, JetErr::Punt);

        let coseword_small_order = T(&mut c.stack, &[valid_bp_3, D(1), D(2)]);
        assert_jet_err(c, bp_coseword_jet, coseword_small_order, JetErr::Punt);

        let intercosate_zero_offset = T(&mut c.stack, &[D(0), D(2), valid_bp]);
        assert_jet_err(c, bp_intercosate_jet, intercosate_zero_offset, JetErr::Punt);

        // Empty polynomials punt across bp arithmetic/hadamard/shift/dvr jets.
        let empty_tail =
            unsafe { IndirectAtom::new_raw(&mut c.stack, 2, [0u64, 1u64].as_ptr()) }.as_noun();
        let empty_bp = T(&mut c.stack, &[D(0), empty_tail]);
        let add_empty = T(&mut c.stack, &[empty_bp, valid_bp]);
        assert_jet_err(c, bpadd_jet, add_empty, JetErr::Punt);
        assert_jet_err(c, bpsub_jet, add_empty, JetErr::Punt);
        assert_jet_err(c, bpneg_jet, empty_bp, JetErr::Punt);
        let scal_empty = T(&mut c.stack, &[D(2), empty_bp]);
        assert_jet_err(c, bpscal_jet, scal_empty, JetErr::Punt);
        let hadamard_empty = T(&mut c.stack, &[empty_bp, empty_bp]);
        assert_jet_err(c, bp_hadamard_jet, hadamard_empty, JetErr::Punt);
        let shift_empty = T(&mut c.stack, &[empty_bp, D(2)]);
        assert_jet_err(c, bp_shift_jet, shift_empty, JetErr::Punt);
        let dvr_empty = T(&mut c.stack, &[empty_bp, valid_bp]);
        assert_jet_err(c, bpdvr_jet, dvr_empty, JetErr::Punt);

        // init_bpoly_jet punts on empty lists, non-zero atoms, and improper tails.
        let improper_list = T(&mut c.stack, &[D(1), D(42)]);
        for bad_list in [D(0), D(42), improper_list] {
            assert_jet_err(c, init_bpoly_jet, bad_list, JetErr::Punt);
        }
    }

    #[test]
    fn bpdvr_jet_trims_remainder_sentinel_to_canonical_length() {
        use nockvm::jets::util::test::{assert_jet, init_context};
        use noun_serde::NounEncode;

        use super::*;

        let c = &mut init_context();
        // (x + 1)^2 / (x + 1) => q = x + 1, r = zero-bpoly = [1, 1 << 64].
        let dividend = PolyVec(vec![
            Belt::new_const(1),
            Belt::new_const(2),
            Belt::new_const(1),
        ])
        .to_noun(&mut c.stack);
        let divisor = PolyVec(vec![Belt::new_const(1), Belt::new_const(1)]).to_noun(&mut c.stack);
        let expected_q = divisor;
        let expected_r = PolyVec(vec![Belt::new_const(0)]).to_noun(&mut c.stack);
        let expected = T(&mut c.stack, &[expected_q, expected_r]);
        let sam = T(&mut c.stack, &[dividend, divisor]);
        assert_jet(c, bpdvr_jet, sam, expected);

        // (3 + 2x + x^2) / (1 + x) => q = 1 + x, r = 2 = [1, 2 + (1 << 64)].
        let dividend2 = PolyVec(vec![
            Belt::new_const(3),
            Belt::new_const(2),
            Belt::new_const(1),
        ])
        .to_noun(&mut c.stack);
        let expected_r2 = PolyVec(vec![Belt::new_const(2)]).to_noun(&mut c.stack);
        let expected2 = T(&mut c.stack, &[expected_q, expected_r2]);
        let sam2 = T(&mut c.stack, &[dividend2, divisor]);
        assert_jet(c, bpdvr_jet, sam2, expected2);
    }
}
