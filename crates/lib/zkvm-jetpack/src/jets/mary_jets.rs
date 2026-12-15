use nockvm::interpreter::Context;
use nockvm::jets::bits::util::{lsh, rip};
use nockvm::jets::list::util::{lent, reap, snip};
use nockvm::jets::math::util::add;
use nockvm::jets::util::{bite_to_word, chop, slot, BAIL_EXIT, BAIL_FAIL};
use nockvm::jets::JetErr;
use nockvm::mem::NockStack;
use nockvm::noun::{Atom, IndirectAtom, Noun, NounSpace, D, NO, T, YES};
use tracing::{debug, error};

use crate::form::belt::*;
use crate::form::handle::{
    finalize_mary, finalize_poly, new_handle_mut_mary, new_handle_mut_slice,
    try_new_handle_mut_mary, try_new_handle_mut_slice,
};
use crate::form::mary::*;
use crate::form::merk::{bp_build_merk_heap, merk_heap_size};
use crate::form::noun_ext::{AtomMathExt, NounMathExt};
use crate::form::structs::HoonList;
use crate::form::tip5::DIGEST_LENGTH;
use crate::jets::base_jets::{levy_based, rip_correct};
use crate::jets::bp_jets::init_bpoly;
use crate::jets::tip5_jets::digest_to_noundigest;
use crate::utils::vecnoun_to_hoon_list;

pub fn mary_swag_jet(context: &mut Context, subject: Noun) -> Result<Noun, JetErr> {
    let space = context.stack.noun_space();
    let door = slot(subject, 7, &space)?;
    let ma = slot(door, 6, &space)?;
    let sam = slot(subject, 6, &space)?;
    let sam_cell = sam.in_space(&space).as_cell()?;
    let i = sam_cell.head().noun().as_direct()?.data() as usize;
    let j = sam_cell.tail().noun().as_direct()?.data() as usize;

    let Ok(mary) = MarySlice::try_from(ma, &space) else {
        debug!("cannot convert mary arg to mary");
        return Err(BAIL_FAIL);
    };
    // `i` and `j` are attacker-controlled row indices; bound the swag
    // window to the decoded mary before slicing `dat` and sizing the
    // result allocation.
    let Some(end) = i.checked_add(j).filter(|end| *end <= mary.len as usize) else {
        debug!(
            "swag window [{i}, {i}+{j}) exceeds mary length {}",
            mary.len
        );
        return Err(BAIL_FAIL);
    };

    let (res, res_poly): (IndirectAtom, MarySliceMut) =
        new_handle_mut_mary(&mut context.stack, mary.step as usize, j);
    let step = mary.step as usize;

    res_poly
        .dat
        .copy_from_slice(&mary.dat[(i * step)..(end * step)]);

    let res_cell = finalize_mary(&mut context.stack, step, j, res);
    Ok(res_cell)
}

pub fn mary_weld_jet(context: &mut Context, subject: Noun) -> Result<Noun, JetErr> {
    let space = context.stack.noun_space();
    let door = slot(subject, 7, &space)?;
    let ma = slot(door, 6, &space)?;
    let ma2 = slot(subject, 6, &space)?;

    let step = ma
        .in_space(&space)
        .as_cell()?
        .head()
        .noun()
        .as_direct()?
        .data() as u32;
    let step2 = ma2
        .in_space(&space)
        .as_cell()?
        .head()
        .noun()
        .as_direct()?
        .data() as u32;
    if step != step2 {
        debug!("can only weld marys of same step");
        return Err(BAIL_FAIL);
    }

    let (Ok(mary1), Ok(mary2)) = (
        MarySlice::try_from(ma, &space),
        MarySlice::try_from(ma2, &space),
    ) else {
        debug!("mary1 or mary2 is not an fpoly");
        return Err(BAIL_FAIL);
    };
    let res_len = mary1.len.checked_add(mary2.len).ok_or(BAIL_FAIL)?;
    let (res, res_poly): (IndirectAtom, MarySliceMut) =
        new_handle_mut_mary(&mut context.stack, step as usize, res_len as usize);

    mary_weld(mary1, mary2, res_poly);
    let res_cell = finalize_mary(&mut context.stack, step as usize, res_len as usize, res);
    Ok(res_cell)
}

pub fn mary_weld_step_jet(context: &mut Context, subject: Noun) -> Result<Noun, JetErr> {
    let space = context.stack.noun_space();
    let door = slot(subject, 7, &space)?;
    let ma = slot(door, 6, &space)?;
    let ma2 = slot(subject, 6, &space)?;

    let (Ok(mary1), Ok(mary2)) = (
        MarySlice::try_from(ma, &space),
        MarySlice::try_from(ma2, &space),
    ) else {
        debug!("mary1 or mary2 is not a mary");
        return Err(BAIL_FAIL);
    };
    if mary1.len != mary2.len {
        debug!("can only weld-step marys of same len");
        return Err(BAIL_FAIL);
    }

    let res_step = mary1.step.checked_add(mary2.step).ok_or(BAIL_FAIL)?;
    let res_len = mary1.len;
    let (res, res_poly): (IndirectAtom, MarySliceMut) =
        new_handle_mut_mary(&mut context.stack, res_step as usize, res_len as usize);

    mary_weld_step(mary1, mary2, res_poly);
    let res_cell = finalize_mary(&mut context.stack, res_step as usize, res_len as usize, res);
    Ok(res_cell)
}

pub fn mary_zero_extend_jet(context: &mut Context, subject: Noun) -> Result<Noun, JetErr> {
    let space = context.stack.noun_space();
    let door = slot(subject, 7, &space)?;
    let ma = slot(door, 6, &space)?;
    let n = slot(subject, 6, &space)?;

    let (Ok(mary), Ok(n_atom)) = (
        MarySlice::try_from(ma, &space),
        n.in_space(&space).as_atom(),
    ) else {
        debug!("ma is not a mary or n is not an atom");
        return Err(BAIL_FAIL);
    };

    let n_32 = u32::try_from(n_atom.as_u64()?).map_err(|_| BAIL_EXIT)?;
    let res_len = mary.len.checked_add(n_32).ok_or(BAIL_EXIT)?;
    let (res, res_poly): (IndirectAtom, MarySliceMut) =
        try_new_handle_mut_mary(&mut context.stack, mary.step as usize, res_len as usize)
            .map_err(|_| JetErr::Punt)?;

    mary_zero_extend(mary, res_poly);
    let res_cell = finalize_mary(
        &mut context.stack, mary.step as usize, res_len as usize, res,
    );

    Ok(res_cell)
}

pub fn mary_transpose_jet(context: &mut Context, subject: Noun) -> Result<Noun, JetErr> {
    let space = context.stack.noun_space();
    let door = slot(subject, 7, &space)?;
    let ma = slot(door, 6, &space)?;
    let offset = slot(subject, 6, &space)?;

    let (Ok(mary), Ok(offset)) = (
        MarySlice::try_from(ma, &space),
        offset.in_space(&space).as_atom()?.as_u64(),
    ) else {
        debug!("fp is not an fpoly or n is not an atom");
        return Err(BAIL_FAIL);
    };

    let offset = usize::try_from(offset).map_err(|_| JetErr::Punt)?;
    if offset == 0 {
        return Err(BAIL_EXIT);
    }
    let new_step = (mary.len as usize)
        .checked_mul(offset)
        .ok_or(JetErr::Punt)?;

    let (res, mut res_poly): (IndirectAtom, MarySliceMut) =
        try_new_handle_mut_mary(&mut context.stack, new_step, mary.step as usize / offset)
            .map_err(|_| JetErr::Punt)?;

    mary_transpose(mary, offset, &mut res_poly);

    let res_cell = finalize_mary(
        &mut context.stack, res_poly.step as usize, res_poly.len as usize, res,
    );

    Ok(res_cell)
}

pub fn lift_elt_jet(context: &mut Context, subject: Noun) -> Result<Noun, JetErr> {
    const MAX_HANDLE_WORDS: usize = (isize::MAX as usize) / std::mem::size_of::<u64>();
    let space = context.stack.noun_space();
    let stack = &mut context.stack;
    let door = slot(subject, 7, &space)?;
    let step = slot(door, 6, &space)?
        .in_space(&space)
        .as_atom()
        .map_err(|_| BAIL_EXIT)?
        .as_u64()?;
    let a = slot(subject, 6, &space)?;
    let _ = a.in_space(&space).as_atom().map_err(|_| BAIL_EXIT)?;

    if step == 0 {
        Err(BAIL_EXIT)
    } else if step == 1u64 {
        Ok(a)
    } else {
        let step_usize = usize::try_from(step).map_err(|_| JetErr::Punt)?;
        let total_words = step_usize.checked_add(1).ok_or(JetErr::Punt)?;
        if total_words > MAX_HANDLE_WORDS {
            return Err(JetErr::Punt);
        }
        let reap_res = reap(stack, step - 1, D(0))?;
        let init_bpoly_arg = T(stack, &[a, reap_res]);
        let init_bpoly_arg_list = HoonList::try_from(init_bpoly_arg, &space)?;

        let count = init_bpoly_arg_list.count();
        let (res, res_poly): (IndirectAtom, &mut [Belt]) =
            try_new_handle_mut_slice(stack, Some(count)).map_err(|_| JetErr::Punt)?;
        init_bpoly(init_bpoly_arg_list, res_poly, &space)?;

        let res_cell = finalize_poly(stack, Some(res_poly.len()), res);
        Ok(res_cell.in_space(&space).as_cell()?.tail().noun())
    }
}

pub fn fet_jet(context: &mut Context, subject: Noun) -> Result<Noun, JetErr> {
    let space = context.stack.noun_space();
    let stack = &mut context.stack;
    let door = slot(subject, 7, &space)?;
    let step = slot(door, 6, &space)?
        .in_space(&space)
        .as_atom()?
        .as_u64()?;
    let a = slot(subject, 6, &space)?.as_atom()?;

    let v = rip_correct(stack, 6, 1, a, &space)?;

    let lent_v = lent(v, &space)? as u64;

    let expected_len = step.checked_add(1).ok_or(JetErr::Punt)?;

    if (((lent_v == 1) && (step == 1)) || (lent_v == expected_len)) && levy_based(v, &space)? {
        Ok(YES)
    } else {
        Ok(NO)
    }
}

pub fn transpose_bpolys_jet(context: &mut Context, subject: Noun) -> Result<Noun, JetErr> {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let bpolys = MarySlice::try_from(sam, &space).map_err(|_| BAIL_FAIL)?;
    transpose_bpolys(context, bpolys)
}

fn transpose_bpolys(context: &mut Context, bpolys: MarySlice) -> Result<Noun, JetErr> {
    let offset = 1;

    let (res, mut res_poly): (IndirectAtom, MarySliceMut) = new_handle_mut_mary(
        &mut context.stack,
        bpolys.len as usize * offset,
        bpolys.step as usize / offset,
    );

    mary_transpose(bpolys, offset, &mut res_poly);

    let res_cell = finalize_mary(
        &mut context.stack, res_poly.step as usize, res_poly.len as usize, res,
    );

    Ok(res_cell)
}

pub fn snag_one_jet(context: &mut Context, subject: Noun) -> Result<Noun, JetErr> {
    let space = context.stack.noun_space();
    let stack = &mut context.stack;
    let door = slot(subject, 7, &space)?;
    let mary_noun = slot(door, 6, &space)?;
    let i = slot(subject, 6, &space)?.as_direct()?.data() as usize;

    snag_one(stack, mary_noun, i, &space)
}

// snag from ave
pub fn snag_one(
    stack: &mut NockStack,
    mary_noun: Noun,
    i: usize,
    space: &NounSpace,
) -> Result<Noun, JetErr> {
    let mary_cell = mary_noun.in_space(space).as_cell()?;
    let ma_step = mary_cell.head().as_atom()?.atom().as_u32()?;
    let ma_len = mary_cell
        .tail()
        .as_cell()?
        .head()
        .as_atom()?
        .atom()
        .as_u32()?;
    let ma_dat: Atom = mary_cell.tail().as_cell()?.tail().as_atom()?.atom();

    assert!(i < ma_len as usize);
    snag_one_fields(stack, i, ma_step, ma_dat, space)
}

// snag from ave with separate fields
pub fn snag_one_fields(
    stack: &mut NockStack,
    i: usize,
    ma_step: u32,
    ma_dat: Atom,
    space: &NounSpace,
) -> Result<Noun, JetErr> {
    let res = cut(
        stack,
        6,
        i * ma_step as usize,
        ma_step as usize,
        ma_dat,
        space,
    )?;
    if ma_step == 1 {
        return Ok(res);
    }
    let high_bit = lsh(stack, 0, bex(6) * ma_step as usize, D(1).as_atom()?, space)?;

    Ok(add(stack, high_bit.as_atom()?, res.as_atom()?, space).as_noun())
}

// cut from hoon-138
fn cut(
    stack: &mut NockStack,
    bloq: usize,
    start: usize,
    run: usize,
    atom: Atom,
    space: &NounSpace,
) -> Result<Noun, JetErr> {
    if run == 0 {
        return Ok(D(0));
    }

    let new_indirect = unsafe {
        let (mut new_indirect, new_slice) =
            IndirectAtom::new_raw_mut_bitslice(stack, bite_to_word(bloq, run)?);
        chop(
            bloq,
            start,
            run,
            0,
            new_slice,
            atom.in_space(space).as_bitslice(),
        )?;
        new_indirect.normalize_as_atom_stack()
    };
    Ok(new_indirect.as_noun())
}
fn bex(arg: usize) -> usize {
    if arg >= 63 {
        error!("simple bex implementation only valid for arg <63 !!");
    }
    1 << arg
}

pub fn snag_as_bpoly_jet(context: &mut Context, subject: Noun) -> Result<Noun, JetErr> {
    let space = context.stack.noun_space();
    let stack = &mut context.stack;
    let door = slot(subject, 7, &space)?;
    let mary_noun = slot(door, 6, &space)?;
    let i = slot(subject, 6, &space)?.as_direct()?.data() as usize;

    snag_as_bpoly(stack, mary_noun, i, &space)
}

pub fn snag_as_bpoly_pair_jet(context: &mut Context, subject: Noun) -> Result<Noun, JetErr> {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let ma = slot(sam, 2, &space)?;
    let i = slot(sam, 3, &space)?;

    let (Ok(mary), Ok(i)) = (
        MarySlice::try_from(ma, &space),
        i.in_space(&space).as_atom()?.as_u64(),
    ) else {
        debug!("mary arg is not a mary or i is not an atom");
        return Err(BAIL_FAIL);
    };

    let (res, res_poly): (IndirectAtom, &mut [Belt]) =
        new_handle_mut_slice(&mut context.stack, Some(mary.step as usize));
    res_poly.copy_from_slice(crate::form::mary::snag_as_bpoly(mary, i as usize));

    Ok(finalize_poly(&mut context.stack, Some(res_poly.len()), res))
}

pub fn snag_as_bpoly(
    stack: &mut NockStack,
    mary_noun: Noun,
    i: usize,
    space: &NounSpace,
) -> Result<Noun, JetErr> {
    let mary_cell = mary_noun.in_space(space).as_cell()?;
    let ma_step = mary_cell.head().as_atom()?.atom().as_u32()?;

    let dat = snag_one(stack, mary_noun, i, space)?;

    if ma_step == 1 {
        let step = bex(6) * ma_step as usize;
        let high_bit = lsh(stack, 0, step, D(1).as_atom()?, space)?;
        let res_add = add(stack, high_bit.as_atom()?, dat.as_atom()?, space).as_noun();
        return Ok(T(stack, &[D(ma_step as u64), res_add]));
    }

    Ok(T(stack, &[D(ma_step as u64), dat]))
}

pub fn change_step_jet(context: &mut Context, subject: Noun) -> Result<Noun, JetErr> {
    let space = context.stack.noun_space();
    let stack = &mut context.stack;
    let door = slot(subject, 7, &space)?;
    let ma_noun = slot(door, 6, &space)?;
    let new_step_noun = slot(subject, 6, &space)?;

    change_step(stack, ma_noun, new_step_noun, &space)
}

pub fn change_step(
    stack: &mut NockStack,
    ma_noun: Noun,
    new_step_noun: Noun,
    space: &NounSpace,
) -> Result<Noun, JetErr> {
    let read_u64 = |noun: Noun| {
        noun.in_space(space)
            .as_atom()?
            .as_u64()
            .map_err(|_| JetErr::Punt)
    };
    let new_step = read_u64(new_step_noun)?;

    let [ma_step_noun, ma_array] = ma_noun.uncell(space)?; // +$  mary  [step=@ =array]
    let [array_len_noun, array_dat] = ma_array.uncell(space)?; // +$  array  [len=@ dat=@ux]

    let ma_step = read_u64(ma_step_noun)?;
    let array_len = read_u64(array_len_noun)?;

    if ma_step == new_step {
        return Ok(ma_noun);
    }
    if new_step == 0 {
        return Err(BAIL_EXIT);
    }

    let total_elems = u128::from(ma_step) * u128::from(array_len);
    let new_step_u128 = u128::from(new_step);
    if total_elems % new_step_u128 != 0 {
        return Err(BAIL_EXIT);
    }
    let resized_len = u64::try_from(total_elems / new_step_u128).map_err(|_| JetErr::Punt)?;

    let res1 = Atom::new(stack, resized_len).as_noun();
    let res = T(stack, &[new_step_noun, res1, array_dat]);
    Ok(res)
}

pub fn bp_build_merk_heap_jet(context: &mut Context, subject: Noun) -> Result<Noun, JetErr> {
    let space = context.stack.noun_space();
    let mary_noun = slot(subject, 6, &space)?;

    let Ok(mary) = MarySlice::try_from(mary_noun, &space) else {
        debug!("ma not a mary");
        return Err(BAIL_EXIT);
    };
    if mary.step == 0 || !mary.dat.iter().copied().all(based_check) {
        return Err(BAIL_EXIT);
    }
    let total_size = merk_heap_size(mary.len).map_err(|_| BAIL_EXIT)?;

    let (res, mut res_mary): (IndirectAtom, MarySliceMut) =
        try_new_handle_mut_mary(&mut context.stack, DIGEST_LENGTH, total_size as usize)
            .map_err(|_| JetErr::Punt)?;
    bp_build_merk_heap(&mary, &mut res_mary).map_err(|_| BAIL_EXIT)?;

    let root_digest: [u64; DIGEST_LENGTH] = res_mary.dat[0..DIGEST_LENGTH]
        .try_into()
        .map_err(|_| BAIL_EXIT)?;
    let heap_mary = finalize_mary(&mut context.stack, DIGEST_LENGTH, total_size as usize, res);
    let root_hash = digest_to_noundigest(&mut context.stack, root_digest);
    let depth = mary.len.ilog2() + 1;

    let res = T(&mut context.stack, &[D(depth as u64), root_hash, heap_mary]);
    Ok(res)
}

pub fn get_mary_fields(p: Noun, space: &NounSpace) -> Result<(Atom, Atom, Noun), JetErr> {
    let [ma_step, ma_array] = p.uncell(space)?; // +$  mary  [step=@ =array]
    let [ma_array_len, ma_array_dat] = ma_array.uncell(space)?; // +$  array  [len=@ dat=@ux]
    Ok((ma_step.as_atom()?, ma_array_len.as_atom()?, ma_array_dat))
}

pub fn snag_as_digest_jet(context: &mut Context, subject: Noun) -> Result<Noun, JetErr> {
    let space = context.stack.noun_space();
    let stack = &mut context.stack;
    let sam = slot(subject, 6, &space)?;
    let m_noun = slot(sam, 2, &space)?;
    let i_noun = slot(sam, 3, &space)?;

    let i = i_noun.in_space(&space).as_atom()?.as_u64()? as usize;
    snag_as_digest(stack, m_noun, i, &space)
}

fn snag_as_digest(
    stack: &mut NockStack,
    m_noun: Noun,
    i: usize,
    space: &NounSpace,
) -> Result<Noun, JetErr> {
    let buf = snag_one(stack, m_noun, i, space)?.as_atom()?;

    let mut digest = [0u64; DIGEST_LENGTH];
    digest[0] = cut(stack, 6, 0, 1, buf, space)?
        .in_space(space)
        .as_atom()?
        .as_u64()?;
    digest[1] = cut(stack, 6, 1, 1, buf, space)?
        .in_space(space)
        .as_atom()?
        .as_u64()?;
    digest[2] = cut(stack, 6, 2, 1, buf, space)?
        .in_space(space)
        .as_atom()?
        .as_u64()?;
    digest[3] = cut(stack, 6, 3, 1, buf, space)?
        .in_space(space)
        .as_atom()?
        .as_u64()?;
    digest[4] = cut(stack, 6, 4, 1, buf, space)?
        .in_space(space)
        .as_atom()?
        .as_u64()?;

    Ok(digest_to_noundigest(stack, digest))
}

pub fn mary_to_list_jet(context: &mut Context, subject: Noun) -> Result<Noun, JetErr> {
    let space = context.stack.noun_space();
    let stack = &mut context.stack;
    let ma_noun = slot(subject, 6, &space)?;
    mary_to_list(stack, ma_noun, &space)
}

pub fn mary_to_list(
    stack: &mut NockStack,
    ma_noun: Noun,
    space: &NounSpace,
) -> Result<Noun, JetErr> {
    let (ma_step, ma_array_len, ma_array_dat) = get_mary_fields(ma_noun, space)?;
    let ma_step = ma_step.in_space(space).as_u64()? as usize;

    mary_to_list_fields(stack, ma_array_len, ma_array_dat, ma_step, space)
}

pub fn mary_to_list_fields(
    stack: &mut NockStack,
    ma_array_len: Atom,
    ma_array_dat: Noun,
    ma_step: usize,
    space: &NounSpace,
) -> Result<Noun, JetErr> {
    if ma_array_len.in_space(space).as_u64()? == 0 {
        return Ok(D(0));
    }

    let res_rip = rip(stack, 6, ma_step, ma_array_dat.as_atom()?, space)?;
    let res_snip = snip(stack, res_rip)?;

    let mut res_turn: Vec<Noun> = Vec::new();
    for elem in HoonList::try_from(res_snip, space)?.into_iter() {
        //%+  add  elem
        //let x = elem +
        let res_wutcol = if ma_step == 1 {
            D(0)
        } else {
            lsh(stack, 6, ma_step, D(1).as_atom()?, space)?
        };

        let res_add = add(stack, elem.as_atom()?, res_wutcol.as_atom()?, space);
        res_turn.push(res_add.as_noun());
    }

    Ok(vecnoun_to_hoon_list(stack, res_turn.as_slice(), space))
}

#[cfg(test)]
mod tests {
    use nockvm::interpreter::{Error, Mote};
    use nockvm::jets::util::test::{assert_noun_eq, init_context};
    use nockvm::noun::{D, T};
    use noun_serde::NounEncode;

    use super::*;
    use crate::form::mary::Mary;
    use crate::utils::u128_as_noun;

    fn assert_change_step_exits(result: Result<Noun, JetErr>) {
        assert!(
            matches!(
                result,
                Err(JetErr::Fail(Error::Deterministic(Mote::Exit, trace)))
                    if trace.as_direct().is_ok_and(|atom| atom.data() == 0)
            ),
            "{result:?}"
        );
    }

    #[test]
    fn snag_as_bpoly_pair_jet_uses_pair_shaped_sample() {
        let mut context = init_context();
        let mary = Mary {
            step: 3,
            len: 2,
            dat: vec![10, 11, 12, 20, 21, 22],
        };
        let mary_noun = mary.to_noun(&mut context.stack);
        let sam = T(&mut context.stack, &[mary_noun, D(1)]);
        let subject = T(&mut context.stack, &[D(0), sam, D(0)]);

        let got = snag_as_bpoly_pair_jet(&mut context, subject).expect("jet should succeed");

        let (res, res_poly): (IndirectAtom, &mut [Belt]) =
            new_handle_mut_slice(&mut context.stack, Some(3));
        res_poly.copy_from_slice(&[Belt(20), Belt(21), Belt(22)]);
        let expected = finalize_poly(&mut context.stack, Some(3), res);

        assert_noun_eq(&mut context.stack, got, expected);
    }

    /// Wire nouns are attacker-supplied: a malformed mary argument must be
    /// an error, never a panic.
    #[test]
    fn transpose_bpolys_jet_malformed_mary_returns_error() {
        let mut context = init_context();
        let sam = D(5);
        let subject = T(&mut context.stack, &[D(0), sam, D(0)]);

        assert!(transpose_bpolys_jet(&mut context, subject).is_err());
    }

    #[test]
    fn change_step_handles_indirect_length_and_overflow_without_panic() {
        let mut context = init_context();
        let space = context.stack.noun_space();

        // Resized length above u64::MAX (2 * (2^63 + 1) / 1 = 2^64 + 2) must not wrap or panic;
        // punting to Hoon preserves exact arbitrary-precision semantics.
        let huge_len = Atom::new(&mut context.stack, (1u64 << 63) + 1).as_noun();
        let mary_huge = T(&mut context.stack, &[D(2), huge_len, D(1)]);
        assert!(matches!(
            change_step(&mut context.stack, mary_huge, D(1), &space),
            Err(JetErr::Punt)
        ));
    }

    #[test]
    fn change_step_punts_on_oversized_atoms_but_exits_on_non_atoms() {
        let mut context = init_context();
        let stack = &mut context.stack;
        let space = stack.noun_space();
        let oversized = u128_as_noun(stack, 1u128 << 64);
        let non_atom = T(stack, &[D(1), D(1)]);
        let mary = T(stack, &[D(2), D(4), D(1)]);

        for (invalid, expect_punt) in [(oversized, true), (non_atom, false)] {
            let bad_step = T(stack, &[invalid, D(4), D(1)]);
            let bad_len = T(stack, &[D(2), invalid, D(1)]);
            for (mary, new_step) in [(mary, invalid), (bad_step, D(1)), (bad_len, D(1))] {
                let result = change_step(stack, mary, new_step, &space);
                if expect_punt {
                    assert!(matches!(result, Err(JetErr::Punt)), "{result:?}");
                } else {
                    assert_change_step_exits(result);
                }
            }
        }
    }

    #[test]
    fn change_step_rejects_zero_step_and_indivisible_without_panic() {
        let mut context = init_context();
        let space = context.stack.noun_space();

        // A zero new step exits unless it is an identity.
        let mary_zero = T(&mut context.stack, &[D(2), D(4), D(1)]);
        assert_change_step_exits(change_step(&mut context.stack, mary_zero, D(0), &space));

        // The element count must be divisible by the new step.
        let mary_indiv = T(&mut context.stack, &[D(3), D(5), D(1)]);
        assert_change_step_exits(change_step(&mut context.stack, mary_indiv, D(2), &space));

        // Direct-max boundary: (2 * 2^62) / 1 = 2^63 > DIRECT_MAX must not panic.
        let half_u64 = Atom::new(&mut context.stack, 1u64 << 62).as_noun();
        let mary_boundary = T(&mut context.stack, &[D(2), half_u64, D(1)]);
        let res = change_step(&mut context.stack, mary_boundary, D(1), &space)
            .expect("2^63 resized length must produce an indirect atom, not panic");
        let [_s, arr] = res.uncell(&space).expect("mary cell");
        let [len_noun, _d] = arr.uncell(&space).expect("array cell");
        assert_eq!(
            len_noun
                .in_space(&space)
                .as_atom()
                .expect("len atom")
                .as_u64()
                .expect("len u64"),
            1u64 << 63
        );
    }

    #[test]
    fn change_step_adversarial_boundaries_match_hoon_without_panic() {
        let mut context = init_context();
        let space = context.stack.noun_space();

        // len == 0 with non-zero step -> resized len == 0.
        let mary_empty = T(&mut context.stack, &[D(4), D(0), D(1)]);
        let res_empty = change_step(&mut context.stack, mary_empty, D(8), &space)
            .expect("len=0 must resize cleanly");
        let [s_empty, arr_empty] = res_empty.uncell(&space).expect("mary cell");
        let [len_empty, _] = arr_empty.uncell(&space).expect("array cell");
        assert_eq!(
            s_empty
                .in_space(&space)
                .as_atom()
                .expect("a")
                .as_u64()
                .expect("u"),
            8
        );
        assert_eq!(
            len_empty
                .in_space(&space)
                .as_atom()
                .expect("a")
                .as_u64()
                .expect("u"),
            0
        );

        // step == 0 && new_step == 0 -> identity (matches Hoon `?: =(step.ma new-step) ma`).
        let mary_zero_step = T(&mut context.stack, &[D(0), D(7), D(1)]);
        let identity = change_step(&mut context.stack, mary_zero_step, D(0), &space)
            .expect("equal steps must return the original mary");
        assert_noun_eq(&mut context.stack, identity, mary_zero_step);

        // step > len where (step * len) is divisible by new_step (12 * 3 / 6 = 6).
        let mary_step_gt_len = T(&mut context.stack, &[D(12), D(3), D(1)]);
        let res_gt = change_step(&mut context.stack, mary_step_gt_len, D(6), &space)
            .expect("step > len divisible must succeed");
        let [_, arr_gt] = res_gt.uncell(&space).expect("mary cell");
        let [len_gt, _] = arr_gt.uncell(&space).expect("array cell");
        assert_eq!(
            len_gt
                .in_space(&space)
                .as_atom()
                .expect("a")
                .as_u64()
                .expect("u"),
            6
        );

        // DIRECT_MAX ((1 << 63) - 1) and DIRECT_MAX + 1 (1 << 63) as resized length.
        let direct_max = (1u64 << 63) - 1;
        let dmax_atom = Atom::new(&mut context.stack, direct_max).as_noun();
        let mary_dmax = T(&mut context.stack, &[D(1), dmax_atom, D(1)]);
        // Resize from step 7 to step 1 to produce DIRECT_MAX.
        let dmax_div7 = Atom::new(&mut context.stack, direct_max / 7).as_noun();
        let mary_dmax_div7 = T(&mut context.stack, &[D(7), dmax_div7, D(1)]);
        let res_dmax = change_step(&mut context.stack, mary_dmax_div7, D(1), &space)
            .expect("DIRECT_MAX resized length must succeed");
        let [_, arr_dmax] = res_dmax.uncell(&space).expect("mary cell");
        let [len_dmax, _] = arr_dmax.uncell(&space).expect("array cell");
        assert_eq!(
            len_dmax
                .in_space(&space)
                .as_atom()
                .expect("a")
                .as_u64()
                .expect("u"),
            direct_max
        );
        assert_change_step_exits(change_step(&mut context.stack, mary_dmax, D(0), &space));

        // u64::MAX * u64::MAX / 1 overflows u64 -> must Punt cleanly without panic.
        let u64_max = Atom::new(&mut context.stack, u64::MAX).as_noun();
        let mary_u64_max = T(&mut context.stack, &[u64_max, u64_max, D(1)]);
        assert!(matches!(
            change_step(&mut context.stack, mary_u64_max, D(1), &space),
            Err(JetErr::Punt)
        ));
    }

    #[test]
    fn fet_jet_enforces_based_check_for_step_one_and_rejects_step_overflow() {
        let mut context = init_context();
        let non_based = Atom::new(&mut context.stack, crate::form::belt::PRIME).as_noun();
        let door_step_one = T(&mut context.stack, &[D(0), D(1), D(0)]);
        let subj_non_based = T(&mut context.stack, &[D(0), non_based, door_step_one]);
        let res = fet_jet(&mut context, subj_non_based).expect("fet_jet should return boolean");
        assert!(
            unsafe { res.raw_equals(&NO) },
            "fet_jet must require based limbs when step == 1 and lent_v == 1"
        );

        let step_max = Atom::new(&mut context.stack, u64::MAX).as_noun();
        let door_step_max = T(&mut context.stack, &[D(0), step_max, D(0)]);
        let subj_overflow = T(&mut context.stack, &[D(0), D(0), door_step_max]);
        assert!(matches!(
            fet_jet(&mut context, subj_overflow),
            Err(JetErr::Punt)
        ));
    }

    #[test]
    fn mary_transpose_zero_offset_and_lift_elt_zero_step_and_merk_non_based_exit() {
        let mut context = init_context();
        let (atom, mary) = new_handle_mut_mary(&mut context.stack, 2, 1);
        mary.dat[0] = 1;
        mary.dat[1] = 2;
        let ma = finalize_mary(&mut context.stack, 2, 1, atom);
        let door = T(&mut context.stack, &[D(0), ma, D(0)]);
        let transpose_subj = T(&mut context.stack, &[D(0), D(0), door]);
        assert!(matches!(
            mary_transpose_jet(&mut context, transpose_subj),
            Err(JetErr::Fail(Error::Deterministic(Mote::Exit, _)))
        ));

        let zero_step_door = T(&mut context.stack, &[D(0), D(0), D(0)]);
        let lift_subj = T(&mut context.stack, &[D(0), D(7), zero_step_door]);
        assert!(matches!(
            lift_elt_jet(&mut context, lift_subj),
            Err(JetErr::Fail(Error::Deterministic(Mote::Exit, _)))
        ));

        let step_one_door = T(&mut context.stack, &[D(0), D(1), D(0)]);
        let cell_input = T(&mut context.stack, &[D(1), D(2)]);
        let lift_cell_subj = T(&mut context.stack, &[D(0), cell_input, step_one_door]);
        assert!(matches!(
            lift_elt_jet(&mut context, lift_cell_subj),
            Err(JetErr::Fail(Error::Deterministic(Mote::Exit, _)))
        ));

        let (nb_atom, nb_mary) = new_handle_mut_mary(&mut context.stack, 1, 1);
        nb_mary.dat[0] = PRIME;
        let nb_ma = finalize_mary(&mut context.stack, 1, 1, nb_atom);
        let merk_subj = T(&mut context.stack, &[D(0), nb_ma, D(0)]);
        assert!(matches!(
            bp_build_merk_heap_jet(&mut context, merk_subj),
            Err(JetErr::Fail(Error::Deterministic(Mote::Exit, _)))
        ));
    }
}
