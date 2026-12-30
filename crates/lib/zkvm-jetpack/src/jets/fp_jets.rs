use nockvm::interpreter::Context;
use nockvm::jets::util::slot;
use nockvm::jets::{JetErr, Result};
use nockvm::noun::{Cell, IndirectAtom, Noun, D};
use tracing::debug;

use crate::form::felt::Felt;
use crate::form::fpoly::{
    bpoly_to_fpoly, fp_coseword, fp_fft, fp_ifft, fp_intercosate, fp_shift, fpadd, fpdiv, fpeval,
    fpmul, fpmul_fast, fpscal, lift_to_fpoly,
};
use crate::form::handle::{finalize_poly, new_handle_mut_felt, try_new_handle_mut_slice};
use crate::form::noun_ext::{AtomMathExt, NounMathExt};
use crate::form::poly::{BPolySlice, FPolySlice, Poly};
use crate::form::structs::collect_proper_list;

const FPMUL_FAST_MIN_RESULT_LEN: usize = 64;

pub fn fpadd_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let fp = slot(sam, 2, &space)?;
    let fq = slot(sam, 3, &space)?;
    let (Ok(fp_poly), Ok(fq_poly)) = (
        FPolySlice::try_from(fp, &space),
        FPolySlice::try_from(fq, &space),
    ) else {
        debug!("fp or fq not an fpoly");
        return Err(JetErr::Punt);
    };
    if fp_poly.0.is_empty() || fq_poly.0.is_empty() {
        return Err(JetErr::Punt);
    }

    let res_len = std::cmp::max(fp_poly.len(), fq_poly.len());
    let (res, res_poly): (IndirectAtom, &mut [Felt]) =
        try_new_handle_mut_slice(&mut context.stack, Some(res_len)).map_err(|_| JetErr::Punt)?;
    fpadd(fp_poly.0, fq_poly.0, res_poly);
    let res_cell = finalize_poly(&mut context.stack, Some(res_poly.len()), res);

    Ok(res_cell)
}

pub fn fpscal_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let c = slot(sam, 2, &space)?;
    let fp = slot(sam, 3, &space)?;

    let (Ok(c_felt), Ok(fp_poly)) = (c.as_felt(&space), FPolySlice::try_from(fp, &space)) else {
        debug!("c not a felt or fp not an fpoly");
        return Err(JetErr::Punt);
    };
    if fp_poly.0.is_empty() {
        return Err(JetErr::Punt);
    }

    let (res, res_poly): (IndirectAtom, &mut [Felt]) =
        try_new_handle_mut_slice(&mut context.stack, Some(fp_poly.len()))
            .map_err(|_| JetErr::Punt)?;
    fpscal(c_felt, fp_poly.0, res_poly);
    let res_cell = finalize_poly(&mut context.stack, Some(res_poly.len()), res);

    Ok(res_cell)
}

pub fn fpmul_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let fp = slot(sam, 2, &space)?;
    let fq = slot(sam, 3, &space)?;

    let (Ok(fp_poly), Ok(fq_poly)) = (
        FPolySlice::try_from(fp, &space),
        FPolySlice::try_from(fq, &space),
    ) else {
        debug!("fp or fq not an fpoly");
        return Err(JetErr::Punt);
    };

    if fp_poly.len() == 0 || fq_poly.len() == 0 {
        return Err(JetErr::Punt);
    }
    let res_len = fp_poly
        .len()
        .checked_add(fq_poly.len())
        .and_then(|n| n.checked_sub(1))
        .ok_or(JetErr::Punt)?;
    let (res, res_poly): (IndirectAtom, &mut [Felt]) =
        try_new_handle_mut_slice(&mut context.stack, Some(res_len)).map_err(|_| JetErr::Punt)?;
    if res_len >= FPMUL_FAST_MIN_RESULT_LEN {
        fpmul_fast(fp_poly.0, fq_poly.0, res_poly);
    } else {
        fpmul(fp_poly.0, fq_poly.0, res_poly);
    }
    let res_cell = finalize_poly(&mut context.stack, Some(res_poly.len()), res);

    Ok(res_cell)
}

pub fn fpdiv_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let fp = slot(sam, 2, &space)?;
    let fq = slot(sam, 3, &space)?;

    let (Ok(fp_poly), Ok(fq_poly)) = (
        FPolySlice::try_from(fp, &space),
        FPolySlice::try_from(fq, &space),
    ) else {
        debug!("fp or fq not an fpoly");
        return Err(JetErr::Punt);
    };
    if fp_poly.0.is_empty() || fq_poly.0.is_empty() || fq_poly.is_zero() {
        return Err(JetErr::Punt);
    }

    let res_len = if fp_poly.is_zero() || fp_poly.degree() < fq_poly.degree() {
        1
    } else {
        (fp_poly.degree() - fq_poly.degree()) as usize + 1
    };

    let (res, res_poly): (IndirectAtom, &mut [Felt]) =
        try_new_handle_mut_slice(&mut context.stack, Some(res_len)).map_err(|_| JetErr::Punt)?;
    fpdiv(fp_poly.0, fq_poly.0, res_poly);

    let res_cell = finalize_poly(&mut context.stack, Some(res_poly.len()), res);
    Ok(res_cell)
}

pub fn fp_coseword_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let p = slot(sam, 2, &space)?;
    let offset = slot(sam, 6, &space)?;
    let order = slot(sam, 7, &space)?;

    let (Ok(p_poly), Ok(offset_felt), Ok(order_atom)) = (
        FPolySlice::try_from(p, &space),
        offset.as_felt(&space),
        order.as_atom(),
    ) else {
        debug!("p not an fpoly, offset not a felt, or order not an atom");
        return Err(JetErr::Punt);
    };
    let order_32: u32 = order_atom.as_u32().map_err(|_| JetErr::Punt)?;
    if (order_32 as usize) < p_poly.len() {
        return Err(JetErr::Punt);
    }
    let root = Felt::ordered_root(order_32 as u64).map_err(|_| JetErr::Punt)?;
    let returned_fpoly = fp_coseword(p_poly.0, offset_felt, order_32, &root);

    let (res, res_poly): (IndirectAtom, &mut [Felt]) =
        try_new_handle_mut_slice(&mut context.stack, Some(returned_fpoly.len()))
            .map_err(|_| JetErr::Punt)?;
    res_poly.copy_from_slice(&returned_fpoly[..]);
    let res_cell = finalize_poly(&mut context.stack, Some(res_poly.len()), res);

    Ok(res_cell)
}

pub fn fp_fft_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let p = slot(subject, 6, &space)?;

    let Ok(p_poly) = FPolySlice::try_from(p, &space) else {
        debug!("p is not an fpoly");
        return Err(JetErr::Punt);
    };

    let returned_fpoly = fp_fft(p_poly.0).map_err(|_| JetErr::Punt)?;
    let (res, res_poly): (IndirectAtom, &mut [Felt]) =
        try_new_handle_mut_slice(&mut context.stack, Some(returned_fpoly.len()))
            .map_err(|_| JetErr::Punt)?;
    res_poly.copy_from_slice(&returned_fpoly);
    let res_cell = finalize_poly(&mut context.stack, Some(res_poly.len()), res);

    Ok(res_cell)
}

pub fn fp_ifft_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let p = slot(subject, 6, &space)?;

    let Ok(p_poly) = FPolySlice::try_from(p, &space) else {
        debug!("p is not an fpoly");
        return Err(JetErr::Punt);
    };

    let returned_fpoly = fp_ifft(p_poly.0).map_err(|_| JetErr::Punt)?;
    let (res, res_poly): (IndirectAtom, &mut [Felt]) =
        try_new_handle_mut_slice(&mut context.stack, Some(returned_fpoly.len()))
            .map_err(|_| JetErr::Punt)?;
    res_poly.copy_from_slice(&returned_fpoly);
    let res_cell = finalize_poly(&mut context.stack, Some(res_poly.len()), res);

    Ok(res_cell)
}

pub fn fp_shift_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let fp = slot(sam, 2, &space)?;
    let c = slot(sam, 3, &space)?;

    let (Ok(fp_poly), Ok(c_felt)) = (FPolySlice::try_from(fp, &space), c.as_felt(&space)) else {
        debug!("fp not an fpoly or c not a felt");
        return Err(JetErr::Punt);
    };
    if fp_poly.0.is_empty() {
        return Err(JetErr::Punt);
    }

    let (res, res_poly): (IndirectAtom, &mut [Felt]) =
        try_new_handle_mut_slice(&mut context.stack, Some(fp_poly.len()))
            .map_err(|_| JetErr::Punt)?;
    fp_shift(fp_poly.0, c_felt, res_poly);
    let res_cell = finalize_poly(&mut context.stack, Some(res_poly.len()), res);

    Ok(res_cell)
}

pub fn fp_intercosate_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let offset = slot(sam, 2, &space)?;
    let order = slot(sam, 6, &space)?;
    let p = slot(sam, 7, &space)?;

    let (Ok(p_poly), Ok(offset_felt), Ok(order_atom)) = (
        FPolySlice::try_from(p, &space),
        offset.as_felt(&space),
        order.as_atom(),
    ) else {
        debug!("p not an fpoly, offset not a felt, or order not an atom");
        return Err(JetErr::Punt);
    };
    if offset_felt.is_zero() {
        return Err(JetErr::Punt);
    }

    let order_32 = order_atom.as_u32().map_err(|_| JetErr::Punt)?;
    let returned_fpoly =
        fp_intercosate(offset_felt, order_32, p_poly.0).map_err(|_| JetErr::Punt)?;

    let (res, res_poly): (IndirectAtom, &mut [Felt]) =
        try_new_handle_mut_slice(&mut context.stack, Some(returned_fpoly.len()))
            .map_err(|_| JetErr::Punt)?;
    res_poly.copy_from_slice(&returned_fpoly);
    let res_cell = finalize_poly(&mut context.stack, Some(res_poly.len()), res);

    Ok(res_cell)
}

pub fn bpoly_to_fpoly_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let bp_noun = slot(subject, 6, &space)?;

    let Ok(bpoly) = BPolySlice::try_from(bp_noun, &space) else {
        debug!("bpoly not a bpoly");
        return Err(JetErr::Punt);
    };

    let (res, res_poly): (IndirectAtom, &mut [Felt]) =
        try_new_handle_mut_slice(&mut context.stack, Some(bpoly.len()))
            .map_err(|_| JetErr::Punt)?;
    bpoly_to_fpoly(bpoly.0, res_poly);

    let res_cell = finalize_poly(&mut context.stack, Some(res_poly.len()), res);

    Ok(res_cell)
}

pub fn init_fpoly_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let poly = slot(subject, 6, &space)?;

    let list_felt = collect_proper_list(poly, &space).map_err(|_| JetErr::Punt)?;
    if list_felt.is_empty() {
        return Err(JetErr::Punt);
    }
    let count = list_felt.len();

    let (res, res_poly): (IndirectAtom, &mut [Felt]) =
        try_new_handle_mut_slice(&mut context.stack, Some(count)).map_err(|_| JetErr::Punt)?;
    for (i, felt_noun) in list_felt.into_iter().enumerate() {
        let Ok(felt) = felt_noun.as_felt(&space) else {
            debug!("list element not a felt");
            return Err(JetErr::Punt);
        };
        res_poly[i] = *felt;
    }

    let res_cell = finalize_poly(&mut context.stack, Some(res_poly.len()), res);

    Ok(res_cell)
}
pub fn fpeval_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let fp = slot(sam, 2, &space)?;
    let felt = slot(sam, 3, &space)?;
    let (Ok(fp_poly), Ok(felt)) = (FPolySlice::try_from(fp, &space), felt.as_felt(&space)) else {
        debug!("fp or fq not an fpoly");
        return Err(JetErr::Punt);
    };
    if fp_poly.0.is_empty() {
        return Err(JetErr::Punt);
    }
    let (res, res_poly): (IndirectAtom, &mut Felt) = new_handle_mut_felt(&mut context.stack);
    let result = fpeval(fp_poly.0, *felt);
    res_poly.copy_from_slice(&result);

    Ok(res.as_noun())
}

pub fn lift_to_fpoly_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let belt = slot(subject, 6, &space)?;

    let belts = collect_proper_list(belt, &space).map_err(|_| JetErr::Punt)?;
    if belts.is_empty() {
        return Err(JetErr::Punt);
    }
    let count = belts.len();

    let (res, res_poly): (IndirectAtom, &mut [Felt]) =
        try_new_handle_mut_slice(&mut context.stack, Some(count)).map_err(|_| JetErr::Punt)?;

    lift_to_fpoly(&belts, res_poly, &space)?;

    let res_cell = finalize_poly(&mut context.stack, Some(res_poly.len()), res);

    Ok(res_cell)
}

pub fn range_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let sample = slot(subject, 6, &space)?;

    let mut res = D(0);
    let mut dest: *mut Noun = &mut res;

    let start: u64;
    let end: u64;

    if let Ok(atom) = sample.in_space(&space).as_atom() {
        start = 0;
        end = atom.atom().as_direct().map_err(|_| JetErr::Punt)?.data();
    } else {
        let cell = sample
            .in_space(&space)
            .as_cell()
            .map_err(|_| JetErr::Punt)?;
        start = cell
            .head()
            .as_atom()
            .map_err(|_| JetErr::Punt)?
            .atom()
            .as_direct()
            .map_err(|_| JetErr::Punt)?
            .data();
        end = cell
            .tail()
            .as_atom()
            .map_err(|_| JetErr::Punt)?
            .atom()
            .as_direct()
            .map_err(|_| JetErr::Punt)?
            .data();
        // Hoon `(gulf p (dec q))` crashes when `q == 0` or `p >= q`.
        if end == 0 || start >= end {
            return Err(JetErr::Punt);
        }
    }

    for idx in start..end {
        unsafe {
            let (new_cell, new_mem) = Cell::new_raw_mut(&mut context.stack);
            (*new_mem).head = D(idx);
            *dest = new_cell.as_noun();
            dest = &mut (*new_mem).tail;
        }
    }
    unsafe {
        *dest = D(0);
    }

    Ok(res)
}

#[cfg(test)]
mod tests {
    use nockvm::jets::util::test::init_context;
    use nockvm::jets::JetErr;
    use nockvm::noun::{IndirectAtom, D, T};

    use super::fpmul_jet;

    #[test]
    fn fpmul_jet_empty_poly_punts_without_underflow() {
        let mut context = init_context();
        let words = [0u64, 1u64];
        let tail =
            unsafe { IndirectAtom::new_raw(&mut context.stack, words.len(), words.as_ptr()) }
                .as_noun();
        let empty = T(&mut context.stack, &[D(0), tail]);
        let sam = T(&mut context.stack, &[empty, empty]);
        let subject = T(&mut context.stack, &[D(0), sam, D(0)]);
        assert!(matches!(
            fpmul_jet(&mut context, subject),
            Err(JetErr::Punt)
        ));
    }

    #[test]
    fn fp_jets_punt_on_zero_divisor_non_based_felts_and_bad_shapes() {
        use nockchain_math::belt::PRIME;
        use nockchain_math::poly::PolyVec;
        use nockvm::jets::util::test::assert_jet_err;
        use noun_serde::NounEncode;

        use super::*;

        let c = &mut init_context();
        let valid_fp = PolyVec(vec![Felt::one(), Felt::zero()]).to_noun(&mut c.stack);
        let zero_fp_single = PolyVec(vec![Felt::zero()]).to_noun(&mut c.stack);
        let zero_fp_multi = PolyVec(vec![Felt::zero(), Felt::zero()]).to_noun(&mut c.stack);

        for zero_div in [zero_fp_single, zero_fp_multi] {
            let sam = T(&mut c.stack, &[valid_fp, zero_div]);
            assert_jet_err(c, fpdiv_jet, sam, JetErr::Punt);
        }

        let bad_felt_marker =
            unsafe { IndirectAtom::new_raw(&mut c.stack, 4, [1u64, 2, 3, 2].as_ptr()) }.as_noun();
        let bad_felt_limb =
            unsafe { IndirectAtom::new_raw(&mut c.stack, 4, [1u64, PRIME, 3, 1].as_ptr()) }
                .as_noun();
        let bad_fp_tail =
            unsafe { IndirectAtom::new_raw(&mut c.stack, 4, [1u64, PRIME, 3, 1].as_ptr()) }
                .as_noun();
        let bad_fp = T(&mut c.stack, &[D(1), bad_fp_tail]);

        for bad_felt in [bad_felt_marker, bad_felt_limb] {
            let scal_sam = T(&mut c.stack, &[bad_felt, valid_fp]);
            assert_jet_err(c, fpscal_jet, scal_sam, JetErr::Punt);

            let eval_sam = T(&mut c.stack, &[valid_fp, bad_felt]);
            assert_jet_err(c, fpeval_jet, eval_sam, JetErr::Punt);
        }

        let add_bad = T(&mut c.stack, &[bad_fp, valid_fp]);
        assert_jet_err(c, fpadd_jet, add_bad, JetErr::Punt);

        let empty_tail =
            unsafe { IndirectAtom::new_raw(&mut c.stack, 2, [0u64, 1u64].as_ptr()) }.as_noun();
        let empty_fp = T(&mut c.stack, &[D(0), empty_tail]);
        let one_felt = Felt::one().to_noun(&mut c.stack);
        let eval_empty = T(&mut c.stack, &[empty_fp, one_felt]);
        assert_jet_err(c, fpeval_jet, eval_empty, JetErr::Punt);

        // Empty polynomial inputs must punt across all fp arithmetic/division/shift jets,
        // notably fpdiv_jet where empty dividend previously panicked in leading_coeff().
        let div_empty_dividend = T(&mut c.stack, &[empty_fp, valid_fp]);
        assert_jet_err(c, fpdiv_jet, div_empty_dividend, JetErr::Punt);
        let add_empty = T(&mut c.stack, &[empty_fp, valid_fp]);
        assert_jet_err(c, fpadd_jet, add_empty, JetErr::Punt);
        let scal_empty = T(&mut c.stack, &[one_felt, empty_fp]);
        assert_jet_err(c, fpscal_jet, scal_empty, JetErr::Punt);
        let shift_empty = T(&mut c.stack, &[empty_fp, one_felt]);
        assert_jet_err(c, fp_shift_jet, shift_empty, JetErr::Punt);

        // init_fpoly_jet and lift_to_fpoly_jet punt on empty lists, non-zero atoms, and improper tails.
        let improper_felts = T(&mut c.stack, &[one_felt, D(42)]);
        let improper_belts = T(&mut c.stack, &[D(1), D(42)]);
        for bad_list in [D(0), D(42), improper_felts] {
            assert_jet_err(c, init_fpoly_jet, bad_list, JetErr::Punt);
        }
        for bad_list in [D(0), D(42), improper_belts] {
            assert_jet_err(c, lift_to_fpoly_jet, bad_list, JetErr::Punt);
        }

        // range_jet punts on cell [p q] when q == 0 or p >= q (matching Hoon gulf/dec crash).
        for bad_range in [
            T(&mut c.stack, &[D(0), D(0)]),
            T(&mut c.stack, &[D(5), D(2)]),
            T(&mut c.stack, &[D(3), D(3)]),
        ] {
            assert_jet_err(c, range_jet, bad_range, JetErr::Punt);
        }

        let zero_felt = Felt::zero().to_noun(&mut c.stack);
        let intercosate_zero = T(&mut c.stack, &[zero_felt, D(2), valid_fp]);
        assert_jet_err(c, fp_intercosate_jet, intercosate_zero, JetErr::Punt);
    }
}
