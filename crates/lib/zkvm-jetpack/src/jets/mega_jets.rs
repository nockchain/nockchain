use nockvm::interpreter::Context;
use nockvm::jets::util::slot;
use nockvm::jets::{JetErr, Result};
use nockvm::noun::{IndirectAtom, Noun, D};

use crate::form::belt::*;
use crate::form::bpoly::*;
use crate::form::handle::*;
use crate::form::mega::{brek, MegaTyp};
use crate::form::noun_ext::{NounMathExt, NounMathExtHandle};
use crate::form::poly::*;
use crate::form::structs::{collect_zmap_entries_strict, HoonMap};

fn zero_bpoly() -> BPolyVec {
    PolyVec(vec![Belt::zero()])
}

fn lagrange_one_bpoly(len: usize) -> BPolyVec {
    PolyVec(vec![Belt::one(); len])
}

pub fn mp_substitute_mega_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let stack = &mut context.stack;

    let [p_noun, trace_evals_noun, height_noun, chals_noun, dyns_noun, com_map_noun] =
        sam.uncell(&space).map_err(|_| JetErr::Punt)?;

    let Ok(trace_evals) = BPolySlice::try_from(trace_evals_noun, &space) else {
        return Err(JetErr::Punt);
    };
    let Ok(height_atom) = height_noun.as_atom() else {
        return Err(JetErr::Punt);
    };
    let Ok(height) = height_atom.in_space(&space).as_u64() else {
        return Err(JetErr::Punt);
    };
    let height_usize = usize::try_from(height).map_err(|_| JetErr::Punt)?;
    let poly_len_for_var_com = 4usize.checked_mul(height_usize).ok_or(JetErr::Punt)?;

    let Ok(dyns) = BPolySlice::try_from(dyns_noun, &space) else {
        return Err(JetErr::Punt);
    };

    let Ok(challenges) = BPolySlice::try_from(chals_noun, &space) else {
        return Err(JetErr::Punt);
    };

    let com_map_opt: Option<HoonMap> = unsafe {
        if com_map_noun.raw_equals(&D(0)) {
            None
        } else {
            Some(HoonMap::try_from(com_map_noun.in_space(&space)).map_err(|_| JetErr::Punt)?)
        }
    };

    let mut acc_vec = zero_bpoly();
    let p_noun_handle = p_noun.in_space(&space);
    let p_entries = collect_zmap_entries_strict(&p_noun_handle).map_err(|_| JetErr::Punt)?;
    p_entries.into_iter().try_fold((), |_, n| {
        let [k_noun, v_noun] = n.uncell().map_err(|_| JetErr::Punt)?;
        let Ok(k) = BPolySlice::try_from(k_noun.noun(), &space) else {
            return Err(JetErr::Punt);
        };
        let Ok(v) = v_noun.as_belt() else {
            return Err(JetErr::Punt);
        };

        if v.is_zero() {
            return Ok(());
        }

        let mut inner_acc_vec = lagrange_one_bpoly(poly_len_for_var_com);

        for i in 0..k.len() {
            let ter = k.0[i];

            let (typ, idx, exp) = brek(ter)?;

            match typ {
                MegaTyp::Var => {
                    let var_start_idx =
                        idx.checked_mul(poly_len_for_var_com).ok_or(JetErr::Punt)?;
                    let var_end_idx = var_start_idx
                        .checked_add(poly_len_for_var_com)
                        .ok_or(JetErr::Punt)?;

                    if var_end_idx > trace_evals.len() {
                        return Err(JetErr::Punt);
                    }
                    let var_slice = &trace_evals.0[var_start_idx..var_end_idx];
                    if exp > 0 && inner_acc_vec.len() != var_slice.len() {
                        return Err(JetErr::Punt);
                    }
                    let hadamard_res_len = inner_acc_vec.len().min(var_slice.len());
                    let mut temp_res_vec_belt: Vec<Belt> = vec![Belt::zero(); hadamard_res_len];

                    for _ in 0..exp {
                        bp_hadamard(&inner_acc_vec.0, var_slice, &mut temp_res_vec_belt);
                        inner_acc_vec.0.copy_from_slice(&temp_res_vec_belt);
                    }
                }
                MegaTyp::Rnd => {
                    let Some(rnd) = challenges.0.get(idx) else {
                        return Err(JetErr::Punt);
                    };

                    let pow_rnd = rnd.pow_u64(exp);
                    let mut temp_res_vec_belt: Vec<Belt> = vec![Belt::zero(); inner_acc_vec.len()];
                    bpscal(pow_rnd, &inner_acc_vec.0, &mut temp_res_vec_belt);
                    inner_acc_vec = PolyVec(temp_res_vec_belt);
                }
                MegaTyp::Dyn => {
                    if idx >= dyns.len() {
                        return Err(JetErr::Punt);
                    }
                    let dyn_val = dyns.0[idx];

                    let pow_dyn = dyn_val.pow_u64(exp);
                    let mut temp_res_vec_belt: Vec<Belt> = vec![Belt::zero(); inner_acc_vec.len()];
                    bpscal(pow_dyn, &inner_acc_vec.0, &mut temp_res_vec_belt);
                    inner_acc_vec = PolyVec(temp_res_vec_belt);
                }
                MegaTyp::Con => {}
                MegaTyp::Com => {
                    let com_noun = com_map_opt
                        .as_ref()
                        .and_then(|m| m.get(stack, D(idx as u64)))
                        .ok_or(JetErr::Punt)?;
                    let Ok(com_slice) = BPolySlice::try_from(com_noun, &space) else {
                        return Err(JetErr::Punt);
                    };
                    if exp > 0 && inner_acc_vec.len() != com_slice.len() {
                        return Err(JetErr::Punt);
                    }

                    let hadamard_res_len = inner_acc_vec.len().min(com_slice.len());
                    let mut temp_res_vec_belt: Vec<Belt> = vec![Belt::zero(); hadamard_res_len];

                    for _ in 0..exp {
                        bp_hadamard(&inner_acc_vec.0, com_slice.0, &mut temp_res_vec_belt);
                        inner_acc_vec.0.copy_from_slice(&temp_res_vec_belt);
                    }
                }
            }
        }

        let mut scaled_inner_vec_belt: Vec<Belt> = vec![Belt::zero(); inner_acc_vec.len()];
        bpscal(v, &inner_acc_vec.0, &mut scaled_inner_vec_belt);

        let new_acc_len = acc_vec.len().max(scaled_inner_vec_belt.len());
        let mut new_acc_vec_belt: Vec<Belt> = vec![Belt::zero(); new_acc_len];
        bpadd(&acc_vec.0, &scaled_inner_vec_belt, &mut new_acc_vec_belt);
        acc_vec = PolyVec(new_acc_vec_belt);

        Ok(())
    })?;
    let (final_res_atom, final_res_poly_slice): (IndirectAtom, &mut [Belt]) =
        try_new_handle_mut_slice(stack, Some(acc_vec.len())).map_err(|_| JetErr::Punt)?;
    final_res_poly_slice.copy_from_slice(&acc_vec.0);

    let res_cell = finalize_poly(stack, Some(final_res_poly_slice.len()), final_res_atom);

    Ok(res_cell)
}
