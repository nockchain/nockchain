use nockvm::interpreter::Context;
use nockvm::jets::util::{slot, BAIL_EXIT, BAIL_FAIL};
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
use crate::form::structs::HoonList;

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
        return Err(BAIL_EXIT);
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
        return Err(BAIL_FAIL);
    };

    let res_len = std::cmp::max(bp_poly.len(), bq_poly.len());
    let (res, res_poly): (IndirectAtom, &mut [Belt]) =
        new_handle_mut_slice(&mut context.stack, Some(res_len));
    bpadd(bp_poly.0, bq_poly.0, res_poly);

    let res_cell = finalize_poly(&mut context.stack, Some(res_poly.len()), res);

    Ok(res_cell)
}

pub fn bpneg_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let bp = slot(subject, 6, &space)?;

    let Ok(bp_poly) = BPolySlice::try_from(bp, &space) else {
        return Err(BAIL_FAIL);
    };

    let (res, res_poly): (IndirectAtom, &mut [Belt]) =
        new_handle_mut_slice(&mut context.stack, Some(bp_poly.len()));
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
        return Err(BAIL_FAIL);
    };

    let res_len = std::cmp::max(p_poly.len(), q_poly.len());
    let (res, res_poly): (IndirectAtom, &mut [Belt]) =
        new_handle_mut_slice(&mut context.stack, Some(res_len));
    bpsub(p_poly.0, q_poly.0, res_poly);

    let res_cell = finalize_poly(&mut context.stack, Some(res_poly.len()), res);

    Ok(res_cell)
}

pub fn bpscal_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let c = slot(sam, 2, &space)?;
    let bp = slot(sam, 3, &space)?;
    let (Ok(c_atom), Ok(bp_poly)) = (c.as_atom(), BPolySlice::try_from(bp, &space)) else {
        return Err(BAIL_FAIL);
    };
    let c_64 = c_atom.in_space(&space).as_u64()?;

    let (res, res_poly): (IndirectAtom, &mut [Belt]) =
        new_handle_mut_slice(&mut context.stack, Some(bp_poly.len()));
    bpscal(Belt(c_64), bp_poly.0, res_poly);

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
        return Err(BAIL_FAIL);
    };

    let res_len = if bp_poly.is_zero() | bq_poly.is_zero() {
        1
    } else {
        bp_poly.len() + bq_poly.len() - 1
    };

    let (res_atom, res_poly): (IndirectAtom, &mut [Belt]) =
        new_handle_mut_slice(&mut context.stack, Some(res_len));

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
        return Err(BAIL_FAIL);
    };
    assert_eq!(bp_poly.len(), bq_poly.len());
    let res_len = bp_poly.len();
    let (res, res_poly): (IndirectAtom, &mut [Belt]) =
        new_handle_mut_slice(&mut context.stack, Some(res_len));
    bp_hadamard(bp_poly.0, bq_poly.0, res_poly);

    let res_cell = finalize_poly(&mut context.stack, Some(res_poly.len()), res);

    Ok(res_cell)
}

pub fn bp_ntt_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let bp = slot(sam, 2, &space)?;
    let root = slot(sam, 3, &space)?;

    let (Ok(bp_poly), Ok(root_atom)) = (BPolySlice::try_from(bp, &space), root.as_atom()) else {
        return Err(BAIL_FAIL);
    };
    let root_64 = root_atom.in_space(&space).as_u64()?;
    let returned_bpoly = bp_ntt(bp_poly.0, &Belt(root_64));
    // TODO: preallocate and pass res buffer into bp_ntt?
    let (res_atom, res_poly): (IndirectAtom, &mut [Belt]) =
        new_handle_mut_slice(&mut context.stack, Some(returned_bpoly.len()));
    res_poly.copy_from_slice(&returned_bpoly[..]);

    let res_cell: Noun = finalize_poly(&mut context.stack, Some(res_poly.len()), res_atom);

    Ok(res_cell)
}

pub fn bp_fft_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let p = slot(subject, 6, &space)?;

    let Ok(p_poly) = BPolySlice::try_from(p, &space) else {
        return Err(BAIL_FAIL);
    };
    let returned_bpoly = bp_fft(p_poly.0)?;
    let (res_atom, res_poly): (IndirectAtom, &mut [Belt]) =
        new_handle_mut_slice(&mut context.stack, Some(returned_bpoly.len()));

    res_poly.copy_from_slice(&returned_bpoly);

    let res_cell: Noun = finalize_poly(&mut context.stack, Some(res_poly.len()), res_atom);

    Ok(res_cell)
}

pub fn bp_ifft_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let p = slot(subject, 6, &space)?;

    let Ok(p_poly) = BPolySlice::try_from(p, &space) else {
        debug!("p is not a bpoly");
        return Err(BAIL_FAIL);
    };

    let returned_bpoly = bp_ifft(p_poly.0)?;
    let (res_atom, res_poly): (IndirectAtom, &mut [Belt]) =
        new_handle_mut_slice(&mut context.stack, Some(returned_bpoly.len()));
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
        return Err(BAIL_FAIL);
    };
    let (res_atom, res_poly): (IndirectAtom, &mut [Belt]) =
        new_handle_mut_slice(&mut context.stack, Some(bp_poly.len()));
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
        return Err(BAIL_FAIL);
    };
    let order_32: u32 = order_atom.as_u32()?;
    let root = Belt(order_32 as u64).ordered_root()?;
    let returned_bpoly = bp_coseword(p_poly.0, &offset_belt, order_32, &root);
    let (res, res_poly): (IndirectAtom, &mut [Belt]) =
        new_handle_mut_slice(&mut context.stack, Some(returned_bpoly.len()));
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
        return Err(BAIL_FAIL);
    };

    let order_32 = order_atom.as_u32()?;
    let returned_bpoly = bp_intercosate(&offset_belt, order_32, p_poly.0)?;

    let (res, res_poly): (IndirectAtom, &mut [Belt]) =
        new_handle_mut_slice(&mut context.stack, Some(returned_bpoly.len()));
    res_poly.copy_from_slice(&returned_bpoly);

    let res_cell = finalize_poly(&mut context.stack, Some(res_poly.len()), res);

    Ok(res_cell)
}

pub fn init_bpoly_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let stack = &mut context.stack;
    let poly = slot(subject, 6, &space)?;

    let list_belt = HoonList::try_from(poly, &space)?.into_iter();
    let count = list_belt.count();
    let (res, res_poly): (IndirectAtom, &mut [Belt]) = new_handle_mut_slice(stack, Some(count));
    init_bpoly(list_belt, res_poly, &space)?;

    let res_cell = finalize_poly(stack, Some(res_poly.len()), res);
    Ok(res_cell)
}

/// Proof nouns are attacker-supplied: a list element that is not a belt
/// must be an error, never a panic.
pub fn init_bpoly(
    list_belt: HoonList<'_>,
    res_poly: &mut [Belt],
    space: &NounSpace,
) -> std::result::Result<(), JetErr> {
    for (i, belt_noun) in list_belt.enumerate() {
        let belt = belt_noun.as_belt(space)?;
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
        return Err(BAIL_FAIL);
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
        return Err(BAIL_FAIL);
    };

    if bb_poly.is_zero() {
        debug!("divide by zero");
        return Err(BAIL_FAIL);
    }

    let ba_deg = ba_poly.degree();
    let bb_deg = bb_poly.degree();
    let q_deg = ba_deg.saturating_sub(bb_deg);

    let (q_len, r_len) = if ba_poly.is_zero() {
        (1, 1)
    } else {
        (q_deg + 1, bb_deg + 1)
    };

    let (q_atom, q_poly): (IndirectAtom, &mut [Belt]) =
        new_handle_mut_slice(&mut context.stack, Some(q_len as usize));

    let (r_cell, r_poly): (IndirectAtom, &mut [Belt]) =
        new_handle_mut_slice(&mut context.stack, Some(r_len as usize));

    bpdvr(ba_poly.0, bb_poly.0, q_poly, r_poly);

    let res_cell_q = finalize_poly(&mut context.stack, Some(q_len as usize), q_atom);

    let r_final_len = r_poly.degree() + 1;
    let res_cell_r = finalize_poly(&mut context.stack, Some(r_final_len as usize), r_cell);

    Ok(Cell::new(&mut context.stack, res_cell_q, res_cell_r).as_noun())
}

#[cfg(test)]
mod malformed_input_tests {
    use nockchain_math::belt::Belt;
    use nockchain_math::structs::HoonList;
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
        let hoon_list = HoonList::try_from(list, &space).expect("list should parse");
        let mut res_poly: [Belt; 1] = [Belt(0)];
        assert!(init_bpoly(hoon_list, &mut res_poly, &space).is_err());
    }
}
