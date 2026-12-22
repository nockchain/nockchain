use std::cmp;
use std::cmp::{max, min};

/** Bit arithmetic & logic jets
 */
use crate::interpreter::Context;
use crate::jets::util::*;
use crate::jets::{JetErr, Result};
use crate::mem::NockStack;
use crate::noun::{IndirectAtom, Noun, NounSpace, D};

crate::gdb!();

/*
 * Bit arithmetic
 */

pub fn jet_bex(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let arg =
        usize::try_from(slot(subject, 6, &space)?.as_direct()?.data()).map_err(|_| BAIL_FAIL)?;
    Ok(util::bex(&mut context.stack, arg, &space)?.as_noun())
}

pub fn jet_can(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let arg = slot(subject, 6, &space)?;
    let bloq = bloq(slot(arg, 2, &space)?)?;
    let original_list = slot(arg, 3, &space)?;

    util::can(&mut context.stack, bloq, original_list, &space)
}

pub fn jet_cat(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let arg = slot(subject, 6, &space)?;
    let bloq = bloq(slot(arg, 2, &space)?)?;
    let a = slot(arg, 6, &space)?.as_atom()?;
    let b = slot(arg, 7, &space)?.as_atom()?;
    let a_handle = a.in_space(&space);
    let b_handle = b.in_space(&space);

    let len_a = util::met(bloq, a, &space);
    let len_b = util::met(bloq, b, &space);
    let new_len = bite_to_word(bloq, checked_add(len_a, len_b)?)?;
    if new_len == 0 {
        Ok(a.as_noun())
    } else {
        unsafe {
            let (mut new_indirect, new_slice) =
                IndirectAtom::new_raw_mut_bitslice(&mut context.stack, new_len);
            chop(bloq, 0, len_a, 0, new_slice, a_handle.as_bitslice())?;
            chop(bloq, 0, len_b, len_a, new_slice, b_handle.as_bitslice())?;
            Ok(new_indirect.normalize_as_atom(&space).as_noun())
        }
    }
}

pub fn jet_cut(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let arg = slot(subject, 6, &space)?;
    let bloq = bloq(slot(arg, 2, &space)?)?;
    let start = slot(arg, 12, &space)?.as_direct()?.data() as usize;
    let run = slot(arg, 13, &space)?.as_direct()?.data() as usize;
    let atom = slot(arg, 7, &space)?.as_atom()?;

    if run == 0 {
        return Ok(D(0));
    }

    let new_indirect = unsafe {
        let (mut new_indirect, new_slice) =
            IndirectAtom::new_raw_mut_bitslice(&mut context.stack, bite_to_word(bloq, run)?);
        chop(
            bloq,
            start,
            run,
            0,
            new_slice,
            atom.in_space(&space).as_bitslice(),
        )?;
        new_indirect.normalize_as_atom(&space)
    };
    Ok(new_indirect.as_noun())
}

pub fn jet_sew(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let bloq = bloq(slot(sam, 2, &space)?)?;
    let e = slot(sam, 7, &space)?.as_atom()?;

    let bcd = slot(sam, 6, &space)?;
    let offset = slot(bcd, 2, &space)?.in_space(&space).as_atom()?.as_u64()? as usize;
    let step = slot(bcd, 6, &space)?.in_space(&space).as_atom()?.as_u64()? as usize;

    if step == 0 {
        return Ok(e.as_noun());
    }

    let donor = slot(bcd, 7, &space)?.as_atom()?;

    let len_d = util::met(bloq, donor, &space);
    let len_e = util::met(bloq, e, &space);
    let new_len = max(checked_add(step, offset)?, len_e);

    unsafe {
        let (mut dest_indirect, dest) =
            IndirectAtom::new_raw_mut_bitslice(&mut context.stack, bite_to_word(bloq, new_len)?);

        chop(bloq, 0, len_e, 0, dest, e.in_space(&space).as_bitslice())?;

        let (_, lead) =
            IndirectAtom::new_raw_mut_bitslice(&mut context.stack, bite_to_word(bloq, step)?);

        chop(
            bloq,
            0,
            min(step, len_d),
            0,
            lead,
            donor.in_space(&space).as_bitslice(),
        )?;

        chop(bloq, 0, step, offset, dest, lead)?;
        Ok(dest_indirect.normalize_as_atom(&space).as_noun())
    }
}

pub fn jet_end(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let arg = slot(subject, 6, &space)?;
    let (bloq, step) = bite(slot(arg, 2, &space)?, &space)?;
    let a = slot(arg, 3, &space)?.as_atom()?;

    if step == 0 {
        Ok(D(0))
    } else if step >= util::met(bloq, a, &space) {
        Ok(a.as_noun())
    } else {
        unsafe {
            let (mut new_indirect, new_slice) =
                IndirectAtom::new_raw_mut_bitslice(&mut context.stack, bite_to_word(bloq, step)?);
            chop(
                bloq,
                0,
                step,
                0,
                new_slice,
                a.in_space(&space).as_bitslice(),
            )?;
            Ok(new_indirect.normalize_as_atom(&space).as_noun())
        }
    }
}

pub fn jet_lsh(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let arg = slot(subject, 6, &space)?;
    let (bloq, step) = bite(slot(arg, 2, &space)?, &space)?;
    let a = slot(arg, 3, &space)?.as_atom()?;

    util::lsh(&mut context.stack, bloq, step, a, &space)
}

pub fn jet_met(_context: &mut Context, subject: Noun) -> Result {
    let space = _context.stack.noun_space();
    let arg = slot(subject, 6, &space)?;
    let bloq = bloq(slot(arg, 2, &space)?)?;
    let a = slot(arg, 3, &space)?.as_atom()?;

    Ok(D(util::met(bloq, a, &space) as u64))
}

pub fn jet_rap(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let arg = slot(subject, 6, &space)?;
    let bloq = bloq(slot(arg, 2, &space)?)?;
    let original_list = slot(arg, 3, &space)?;
    Ok(util::rap(&mut context.stack, bloq, original_list, &space)?.as_noun())
}

pub fn jet_rep(context: &mut Context, subject: Noun) -> Result {
    let stack = &mut context.stack;
    let space = stack.noun_space();

    let arg = slot(subject, 6, &space)?;
    let arg2 = slot(arg, 2, &space)?;
    let arg3 = slot(arg, 3, &space)?;

    rep(stack, arg2, arg3, &space)
}

pub fn rep(stack: &mut NockStack, a: Noun, b: Noun, space: &NounSpace) -> Result {
    let (bloq, step) = bite(a, space)?;
    let original_list = b;

    let mut len = 0usize;
    let mut list = original_list;
    loop {
        if unsafe { list.raw_equals(&D(0)) } {
            break;
        }

        let cell = list.in_space(space).as_cell()?;

        len = checked_add(len, step)?;
        list = cell.tail().noun();
    }

    if len == 0 {
        Ok(D(0))
    } else {
        unsafe {
            let (mut new_indirect, new_slice) =
                IndirectAtom::new_raw_mut_bitslice(stack, bite_to_word(bloq, len)?);
            let mut pos = 0;
            let mut list = original_list;
            loop {
                if list.raw_equals(&D(0)) {
                    break;
                }

                let cell = list.in_space(space).as_cell()?;
                let atom = cell.head().as_atom()?;
                chop(bloq, 0, step, pos, new_slice, atom.as_bitslice())?;

                pos += step;
                list = cell.tail().noun();
            }
            Ok(new_indirect.normalize_as_atom(space).as_noun())
        }
    }
}

pub fn jet_rev(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let arg = slot(subject, 6, &space)?;
    let boz = slot(arg, 2, &space)?.as_atom()?.as_direct()?.data();

    if boz >= 64 {
        return Err(JetErr::Punt);
    }

    let boz = boz as usize;
    let len = slot(arg, 6, &space)?.as_atom()?.as_direct()?.data() as usize;
    let dat = slot(arg, 7, &space)?.as_atom()?;
    if len == 0 {
        return Ok(D(0));
    }
    let total_len = checked_left_shift(boz, len)?;
    let output_words = bits_to_word(total_len)?;

    let dat_handle = dat.in_space(&space);
    let src = dat_handle.as_bitslice();
    let (mut output, dest) =
        unsafe { IndirectAtom::new_raw_mut_bitslice(&mut context.stack, output_words) };

    for (start, end) in (0..len).map(|b| (b << boz, (b + 1) << boz)) {
        let source_start = total_len - end;
        let source_end = cmp::min(total_len - start, src.len());
        if source_start < source_end {
            let copied_bits = source_end - source_start;
            dest[start..(start + copied_bits)].copy_from_bitslice(&src[source_start..source_end]);
        }
    }

    Ok(unsafe { output.normalize_as_atom(&space) }.as_noun())
}

pub fn jet_rip(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let arg = slot(subject, 6, &space)?;
    let (bloq, step) = bite(slot(arg, 2, &space)?, &space)?;
    let atom = slot(arg, 3, &space)?.as_atom()?;
    util::rip(&mut context.stack, bloq, step, atom, &space)
}

pub fn jet_rsh(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let arg = slot(subject, 6, &space)?;
    let (bloq, step) = bite(slot(arg, 2, &space)?, &space)?;
    let a = slot(arg, 3, &space)?.as_atom()?;
    let a_handle = a.in_space(&space);

    let len = util::met(bloq, a, &space);
    if step >= len {
        return Ok(D(0));
    }

    let new_size = bits_to_word(checked_sub(
        a_handle.bit_size(),
        checked_left_shift(bloq, step)?,
    )?)?;
    unsafe {
        let (mut atom, dest) = IndirectAtom::new_raw_mut_bitslice(&mut context.stack, new_size);
        chop(bloq, step, len - step, 0, dest, a_handle.as_bitslice())?;
        Ok(atom.normalize_as_atom(&space).as_noun())
    }
}

pub fn jet_xeb(_context: &mut Context, subject: Noun) -> Result {
    let space = _context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let a = slot(sam, 1, &space)?.as_atom()?;
    Ok(D(util::met(0, a, &space) as u64))
}

/*
 * Bit logic
 */

pub fn jet_con(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let arg = slot(subject, 6, &space)?;
    let a = slot(arg, 2, &space)?.as_atom()?;
    let b = slot(arg, 3, &space)?.as_atom()?;

    Ok(util::con(&mut context.stack, a, b, &space).as_noun())
}

pub fn jet_dis(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let arg = slot(subject, 6, &space)?;
    let a = slot(arg, 2, &space)?.as_atom()?;
    let b = slot(arg, 3, &space)?.as_atom()?;
    let a_handle = a.in_space(&space);
    let b_handle = b.in_space(&space);

    let new_size = cmp::max(a_handle.size(), b_handle.size());

    unsafe {
        let (mut atom, dest) = IndirectAtom::new_raw_mut_bitslice(&mut context.stack, new_size);
        let a_bit = a_handle.as_bitslice();
        dest[..a_bit.len()].copy_from_bitslice(a_bit);
        *dest &= b_handle.as_bitslice();
        Ok(atom.normalize_as_atom(&space).as_noun())
    }
}

pub fn jet_mix(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let arg = slot(subject, 6, &space)?;
    let a = slot(arg, 2, &space)?.as_atom()?;
    let b = slot(arg, 3, &space)?.as_atom()?;
    let a_handle = a.in_space(&space);
    let b_handle = b.in_space(&space);

    let new_size = cmp::max(a_handle.size(), b_handle.size());

    unsafe {
        let (mut atom, dest) = IndirectAtom::new_raw_mut_bitslice(&mut context.stack, new_size);
        let a_bit = a_handle.as_bitslice();
        dest[..a_bit.len()].copy_from_bitslice(a_bit);
        *dest ^= b_handle.as_bitslice();
        Ok(atom.normalize_as_atom(&space).as_noun())
    }
}

pub mod util {
    use std::{cmp, result};

    use crate::jets::util::*;
    use crate::jets::{JetErr, Result};
    use crate::mem::NockStack;
    use crate::noun::{Atom, Cell, DirectAtom, IndirectAtom, Noun, NounSpace, D};

    /// Binary exponent
    pub fn bex(
        stack: &mut NockStack,
        arg: usize,
        space: &NounSpace,
    ) -> result::Result<Atom, JetErr> {
        unsafe {
            if arg < 63 {
                Ok(DirectAtom::new_unchecked(1 << arg).as_atom())
            } else {
                let bit_len = checked_add(arg, 1)?;
                let words = bits_to_word(bit_len)?;
                let (mut atom, dest) = IndirectAtom::new_raw_mut_bitslice(stack, words);
                dest.set(arg, true);
                Ok(atom.normalize_as_atom(space))
            }
        }
    }

    pub fn lsh(
        stack: &mut NockStack,
        bloq: usize,
        step: usize,
        a: Atom,
        space: &NounSpace,
    ) -> Result {
        let len = met(bloq, a, space);
        if len == 0 {
            return Ok(D(0));
        }

        let a_handle = a.in_space(space);
        let new_size = bits_to_word(checked_add(
            a_handle.bit_size(),
            checked_left_shift(bloq, step)?,
        )?)?;
        unsafe {
            let (mut atom, dest) = IndirectAtom::new_raw_mut_bitslice(stack, new_size);
            chop(bloq, 0, len, step, dest, a_handle.as_bitslice())?;
            Ok(atom.normalize_as_atom(space).as_noun())
        }
    }

    pub fn can(
        stack: &mut NockStack,
        bloq: usize,
        original_list: Noun,
        space: &NounSpace,
    ) -> Result {
        let mut len = 0usize;
        let mut list = original_list;
        loop {
            if unsafe { list.raw_equals(&D(0)) } {
                break;
            }

            let cell = list.in_space(space).as_cell()?;
            let item = cell.head().as_cell()?;
            let step = item.head().as_atom()?.atom().as_direct()?.data() as usize;

            len = checked_add(len, step)?;
            list = cell.tail().noun();
        }

        if len == 0 {
            Ok(D(0))
        } else {
            unsafe {
                let (mut new_indirect, new_slice) =
                    IndirectAtom::new_raw_mut_bitslice(stack, bite_to_word(bloq, len)?);
                let mut pos = 0;
                let mut list = original_list;
                loop {
                    if list.raw_equals(&D(0)) {
                        break;
                    }

                    let cell = list.in_space(space).as_cell()?;
                    let item = cell.head().as_cell()?;
                    let step = item.head().as_atom()?.atom().as_direct()?.data() as usize;
                    let atom = item.tail().as_atom()?;
                    chop(bloq, 0, step, pos, new_slice, atom.as_bitslice())?;

                    pos += step;
                    list = cell.tail().noun();
                }
                Ok(new_indirect.normalize_as_atom(space).as_noun())
            }
        }
    }

    /// Measure the number of bloqs in an atom
    pub fn met(bloq: usize, a: Atom, space: &NounSpace) -> usize {
        if unsafe { a.as_noun().raw_equals(&D(0)) } {
            0
        } else if bloq < 6 {
            (a.in_space(space).bit_size() + ((1 << bloq) - 1)) >> bloq
        } else {
            let bloq_word = bloq - 6;
            (a.in_space(space).size() + ((1 << bloq_word) - 1)) >> bloq_word
        }
    }

    pub fn rip(
        stack: &mut NockStack,
        bloq: usize,
        step: usize,
        atom: Atom,
        space: &NounSpace,
    ) -> Result {
        if unsafe { atom.as_noun().raw_equals(&D(0)) } {
            return Ok(D(0));
        }
        if step == 0 || bloq >= 47 {
            return Err(BAIL_FAIL);
        }
        let word_len = bite_to_word(bloq, step)?;
        let len = met(bloq, atom, space).div_ceil(step);
        let mut list = D(0);
        for i in (0..len).rev() {
            let from = i.checked_mul(step).ok_or(BAIL_FAIL)?;
            let new_atom = unsafe {
                let (mut new_indirect, new_slice) =
                    IndirectAtom::new_raw_mut_bitslice(stack, word_len);
                chop(
                    bloq,
                    from,
                    step,
                    0,
                    new_slice,
                    atom.in_space(space).as_bitslice(),
                )?;
                new_indirect.normalize_as_atom(space)
            };
            list = Cell::new(stack, new_atom.as_noun(), list).as_noun();
        }

        Ok(list)
    }

    /// Binary OR
    pub fn con(stack: &mut NockStack, a: Atom, b: Atom, space: &NounSpace) -> Atom {
        let a_handle = a.in_space(space);
        let b_handle = b.in_space(space);
        let new_size = cmp::max(a_handle.size(), b_handle.size());

        unsafe {
            let (mut atom, dest) = IndirectAtom::new_raw_mut_bitslice(stack, new_size);
            let a_bit = a_handle.as_bitslice();
            dest[..a_bit.len()].copy_from_bitslice(a_bit);
            *dest |= b_handle.as_bitslice();
            atom.normalize_as_atom(space)
        }
    }

    pub fn rap(
        stack: &mut NockStack,
        bloq: usize,
        original_list: Noun,
        space: &NounSpace,
    ) -> result::Result<Atom, JetErr> {
        let mut len = 0usize;
        let mut list = original_list;
        loop {
            if unsafe { list.raw_equals(&D(0)) } {
                break;
            }

            let cell = list.in_space(space).as_cell()?;

            let atom = cell.head().as_atom()?;
            len = checked_add(len, met(bloq, atom.atom(), space))?;
            list = cell.tail().noun();
        }

        if len == 0 {
            Ok(Atom::new(stack, 0))
        } else {
            unsafe {
                let (mut new_indirect, new_slice) =
                    IndirectAtom::new_raw_mut_bitslice(stack, bite_to_word(bloq, len)?);
                let mut pos = 0;
                let mut list = original_list;

                loop {
                    if list.raw_equals(&D(0)) {
                        break;
                    }

                    let cell = list.in_space(space).as_cell()?;
                    let atom = cell.head().as_atom()?;
                    let step = met(bloq, atom.atom(), space);
                    chop(bloq, 0, step, pos, new_slice, atom.as_bitslice())?;

                    pos += step;
                    list = cell.tail().noun();
                }

                Ok(new_indirect.normalize_as_atom(space))
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use ibig::ubig;

        use super::*;
        use crate::jets::util::test::A;
        use crate::noun::D;

        fn init_stack() -> NockStack {
            NockStack::new(crate::mem::NOCK_STACK_SIZE_TINY, 0)
        }

        #[test]
        #[cfg_attr(miri, ignore)]
        fn test_met() {
            let s = &mut init_stack();

            let a = A(s, &ubig!(0xdeadbeef12345678fedcba9876543210))
                .as_atom()
                .unwrap_or_else(|err| {
                    panic!(
                        "Panicked with {err:?} at {}:{} (git sha: {:?})",
                        file!(),
                        line!(),
                        option_env!("GIT_SHA")
                    )
                });
            let space = s.noun_space();
            assert_eq!(met(0, a, &space), 128);
            assert_eq!(met(1, a, &space), 64);
            assert_eq!(met(2, a, &space), 32);
            assert_eq!(met(3, a, &space), 16);
            assert_eq!(met(4, a, &space), 8);
            assert_eq!(met(5, a, &space), 4);
            assert_eq!(met(6, a, &space), 2);
            assert_eq!(met(7, a, &space), 1);
            assert_eq!(met(8, a, &space), 1);

            let a = D(0x7fffffffffffffff).as_atom().unwrap_or_else(|err| {
                panic!(
                    "Panicked with {err:?} at {}:{} (git sha: {:?})",
                    file!(),
                    line!(),
                    option_env!("GIT_SHA")
                )
            });
            assert_eq!(met(0, a, &space), 63);
            assert_eq!(met(1, a, &space), 32);
            assert_eq!(met(2, a, &space), 16);
            assert_eq!(met(3, a, &space), 8);
            assert_eq!(met(4, a, &space), 4);
            assert_eq!(met(5, a, &space), 2);
            assert_eq!(met(6, a, &space), 1);
            assert_eq!(met(7, a, &space), 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use ibig::ubig;

    use super::*;
    use crate::jets::util::test::*;
    use crate::mem::NockStack;
    use crate::noun::{Noun, D, T};

    fn atoms(s: &mut NockStack) -> (Noun, Noun, Noun, Noun, Noun) {
        (atom_0(s), atom_24(s), atom_63(s), atom_96(s), atom_128(s))
    }

    fn atom_0(_stack: &mut NockStack) -> Noun {
        D(0)
    }

    fn atom_24(_stack: &mut NockStack) -> Noun {
        D(0x876543)
    }

    fn atom_63(_stack: &mut NockStack) -> Noun {
        D(0x7fffffffffffffff)
    }

    fn atom_96(stack: &mut NockStack) -> Noun {
        A(stack, &ubig!(0xfaceb00c15deadbeef123456))
    }

    fn atom_128(stack: &mut NockStack) -> Noun {
        A(stack, &ubig!(0xdeadbeef12345678fedcba9876543210))
    }

    /*
     * Bit arithmetic
     */

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_bex() {
        let c = &mut init_context();

        assert_jet(c, jet_bex, D(0), D(1));
        assert_jet(c, jet_bex, D(5), D(32));
        assert_jet(c, jet_bex, D(62), D(0x4000000000000000));
        assert_jet_ubig(
            c,
            jet_bex,
            D(256),
            ubig!(_0x10000000000000000000000000000000000000000000000000000000000000000),
        );
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_can() {
        let c = &mut init_context();

        let (a0, _a24, _a63, _a96, a128) = atoms(&mut c.stack);
        let bloq0 = D(0);
        let bloq3 = D(3);
        let bloq4 = D(4);
        let sam = T(&mut c.stack, &[bloq0, D(0)]);
        assert_jet(c, jet_can, sam, D(0));
        let sam = T(&mut c.stack, &[bloq3, D(0)]);
        assert_jet(c, jet_can, sam, D(0));
        let run1 = T(&mut c.stack, &[D(0), a0]);
        let run2 = T(&mut c.stack, &[D(1), a0]);
        let run3 = T(&mut c.stack, &[D(2), a0]);
        let sam = T(&mut c.stack, &[bloq0, run1, run2, run3, D(0)]);
        assert_jet(c, jet_can, sam, D(0));
        let sam = T(&mut c.stack, &[bloq3, run1, run2, run3, D(0)]);
        assert_jet(c, jet_can, sam, D(0));
        let run1 = T(&mut c.stack, &[D(1), a128]);
        let run2 = T(&mut c.stack, &[D(3), a0]);
        let sam = T(&mut c.stack, &[bloq3, run1, run2, D(0)]);
        assert_jet(c, jet_can, sam, D(0x10));
        let run1 = T(&mut c.stack, &[D(3), a0]);
        let run2 = T(&mut c.stack, &[D(1), a128]);
        let sam = T(&mut c.stack, &[bloq3, run1, run2, D(0)]);
        assert_jet(c, jet_can, sam, D(0x10000000));
        let run1 = T(&mut c.stack, &[D(8), D(0xfe)]);
        let run2 = T(&mut c.stack, &[D(4), D(0xa)]);
        let run3 = T(&mut c.stack, &[D(0), D(0xbbbb)]);
        let run4 = T(&mut c.stack, &[D(1), D(0)]);
        let run5 = T(&mut c.stack, &[D(1), D(0)]);
        let run6 = T(&mut c.stack, &[D(1), D(1)]);
        let run7 = T(&mut c.stack, &[D(1), D(1)]);
        let sam = T(
            &mut c.stack,
            &[bloq0, run1, run2, run3, run4, run5, run6, run7, D(0)],
        );
        assert_jet(c, jet_can, sam, D(0xcafe));
        let run1 = T(&mut c.stack, &[D(1), D(0xfe)]);
        let run2 = T(&mut c.stack, &[D(1), D(0xca)]);
        let sam = T(&mut c.stack, &[bloq4, run1, run2, D(0)]);
        assert_jet(c, jet_can, sam, D(0xca00fe));
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_cat() {
        let c = &mut init_context();

        let (a0, a24, _a63, _a96, a128) = atoms(&mut c.stack);
        let bloq0 = D(0);
        let bloq3 = D(3);
        let bloq4 = D(4);
        let sam = T(&mut c.stack, &[bloq0, a0, a0]);
        assert_jet(c, jet_cat, sam, D(0));
        let sam = T(&mut c.stack, &[bloq3, a0, a0]);
        assert_jet(c, jet_cat, sam, D(0));
        let sam = T(&mut c.stack, &[bloq0, a24, a128]);
        let res = A(
            &mut c.stack,
            &ubig!(_0xdeadbeef12345678fedcba9876543210876543),
        );
        assert_jet(c, jet_cat, sam, res);
        let sam = T(&mut c.stack, &[bloq3, a24, a128]);
        let res = A(
            &mut c.stack,
            &ubig!(_0xdeadbeef12345678fedcba9876543210876543),
        );
        assert_jet(c, jet_cat, sam, res);
        let sam = T(&mut c.stack, &[bloq4, a24, a128]);
        let res = A(
            &mut c.stack,
            &ubig!(_0xdeadbeef12345678fedcba987654321000876543),
        );
        assert_jet(c, jet_cat, sam, res);
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_cut() {
        let c = &mut init_context();

        let (_a0, a24, _a63, a96, a128) = atoms(&mut c.stack);
        let run = T(&mut c.stack, &[D(0), D(0)]);
        let sam = T(&mut c.stack, &[D(0), run, a24]);
        assert_jet(c, jet_cut, sam, D(0));
        let run = T(&mut c.stack, &[D(0), D(5)]);
        let sam = T(&mut c.stack, &[D(0), run, a24]);
        assert_jet(c, jet_cut, sam, D(0x3));
        let run = T(&mut c.stack, &[D(4), D(6)]);
        let sam = T(&mut c.stack, &[D(3), run, a96]);
        assert_jet(c, jet_cut, sam, D(0xb00c15deadbe));
        let run = T(&mut c.stack, &[D(4), D(1)]);
        let sam = T(&mut c.stack, &[D(4), run, a24]);
        assert_jet(c, jet_cut, sam, D(0));
        let run = T(&mut c.stack, &[D(2), D(10)]);
        let sam = T(&mut c.stack, &[D(4), run, a128]);
        let res = A(&mut c.stack, &ubig!(0xdeadbeef12345678fedcba98));
        assert_jet(c, jet_cut, sam, res);
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_end() {
        let c = &mut init_context();

        let (a0, a24, _a63, a96, a128) = atoms(&mut c.stack);
        let sam = T(&mut c.stack, &[a0, a24]);
        assert_jet(c, jet_end, sam, D(0x1));
        let sam = T(&mut c.stack, &[D(3), a24]);
        assert_jet(c, jet_end, sam, D(0x43));
        let sam = T(&mut c.stack, &[D(7), a24]);
        assert_jet(c, jet_end, sam, a24);
        let sam = T(&mut c.stack, &[D(6), a128]);
        let res = A(&mut c.stack, &ubig!(0xfedcba9876543210));
        assert_jet(c, jet_end, sam, res);

        let bit = T(&mut c.stack, &[D(0), D(5)]);
        let sam = T(&mut c.stack, &[bit, a24]);
        assert_jet(c, jet_end, sam, D(0x3));
        let bit = T(&mut c.stack, &[D(4), D(6)]);
        let sam = T(&mut c.stack, &[bit, a96]);
        assert_jet(c, jet_end, sam, a96);
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_lsh() {
        let c = &mut init_context();

        let (_, a24, _a63, a96, a128) = atoms(&mut c.stack);
        assert_common_jet_noun(c, jet_lsh, &[atom_0, atom_24], D(0x10eca86));
        let sam = T(&mut c.stack, &[D(3), a24]);
        assert_jet(c, jet_lsh, sam, D(0x87654300));
        let sam = T(&mut c.stack, &[D(7), a24]);
        let res = A(
            &mut c.stack,
            &ubig!(_0x87654300000000000000000000000000000000),
        );
        assert_jet(c, jet_lsh, sam, res);
        let sam = T(&mut c.stack, &[D(6), a128]);
        let res = A(
            &mut c.stack,
            &ubig!(_0xdeadbeef12345678fedcba98765432100000000000000000),
        );
        assert_jet(c, jet_lsh, sam, res);

        let bit = T(&mut c.stack, &[D(0), D(5)]);
        let sam = T(&mut c.stack, &[bit, a24]);
        assert_jet(c, jet_lsh, sam, D(0x10eca860));
        let bit = T(&mut c.stack, &[D(4), D(6)]);
        let sam = T(&mut c.stack, &[bit, a96]);
        let res = A(
            &mut c.stack,
            &ubig!(_0xfaceb00c15deadbeef123456000000000000000000000000),
        );
        assert_jet(c, jet_lsh, sam, res);
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_met() {
        let c = &mut init_context();

        let (a0, a24, _a63, _a96, a128) = atoms(&mut c.stack);
        let sam = T(&mut c.stack, &[a0, a0]);
        assert_jet(c, jet_met, sam, D(0));
        let sam = T(&mut c.stack, &[a0, a24]);
        assert_jet(c, jet_met, sam, D(24));
        let sam = T(&mut c.stack, &[D(3), a24]);
        assert_jet(c, jet_met, sam, D(3));
        let sam = T(&mut c.stack, &[D(1), a128]);
        assert_jet(c, jet_met, sam, D(64));
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_rap() {
        let c = &mut init_context();

        let bloq0 = D(0);
        let bloq2 = D(2);
        let bloq3 = D(3);
        let empty_list = D(0);
        let zero_list = T(&mut c.stack, &[D(0), D(0), D(0)]);
        let test_list = T(&mut c.stack, &[D(0xe), D(0xf), D(0xa), D(0xc), D(0)]);
        let wide_list = T(&mut c.stack, &[D(0xafe), D(0xc), D(0)]);
        let sam = T(&mut c.stack, &[bloq0, empty_list]);
        assert_jet(c, jet_rap, sam, D(0));
        let sam = T(&mut c.stack, &[bloq0, zero_list]);
        assert_jet(c, jet_rap, sam, D(0));
        let sam = T(&mut c.stack, &[bloq3, zero_list]);
        assert_jet(c, jet_rap, sam, D(0));
        let sam = T(&mut c.stack, &[bloq0, test_list]);
        assert_jet(c, jet_rap, sam, D(0xcafe));
        let sam = T(&mut c.stack, &[bloq2, test_list]);
        assert_jet(c, jet_rap, sam, D(0xcafe));
        let sam = T(&mut c.stack, &[bloq2, wide_list]);
        assert_jet(c, jet_rap, sam, D(0xcafe));
        let sam = T(&mut c.stack, &[bloq3, test_list]);
        let res = A(&mut c.stack, &ubig!(0xc0a0f0e));
        assert_jet(c, jet_rap, sam, res);
        let sam = T(&mut c.stack, &[bloq3, wide_list]);
        assert_jet(c, jet_rap, sam, D(0xc0afe));
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_rep() {
        let c = &mut init_context();

        let (a0, a24, a63, a96, a128) = atoms(&mut c.stack);
        let sam = T(&mut c.stack, &[D(0), D(0)]);
        assert_jet(c, jet_rep, sam, D(0));
        let bit = T(&mut c.stack, &[D(3), D(2)]);
        let sam = T(&mut c.stack, &[bit, a0, a24, a63, a96, a128, D(0)]);
        let res = A(&mut c.stack, &ubig!(0x32103456ffff65430000));
        assert_jet(c, jet_rep, sam, res);
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_rev() {
        let c = &mut init_context();

        let (_a0, a24, _a63, a96, _a128) = atoms(&mut c.stack);
        let sam = T(&mut c.stack, &[D(0), D(60), a24]);
        assert_jet(c, jet_rev, sam, D(0xc2a6e1000000000));
        let test = 0x1234567890123u64;
        let sam = T(&mut c.stack, &[D(3), D(7), D(test)]);
        assert_jet(c, jet_rev, sam, D(test.swap_bytes() >> 8));
        let sam = T(&mut c.stack, &[D(3), D(12), a96]);
        let res = A(&mut c.stack, &ubig!(0x563412efbeadde150cb0cefa));
        assert_jet(c, jet_rev, sam, res);
        let sam = T(&mut c.stack, &[D(3), D(4), D(0)]);
        assert_jet(c, jet_rev, sam, D(0));
        let sam = T(&mut c.stack, &[D(3), D(5), D(0x2)]);
        assert_jet(c, jet_rev, sam, D(0x200000000));

        let sam = T(&mut c.stack, &[D(7), D(5), D(2)]);
        let res = A(&mut c.stack, &(ubig!(2) << 512));
        assert_jet(c, jet_rev, sam, res);
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_rev_zero_length() {
        let c = &mut init_context();
        let sam = T(&mut c.stack, &[D(7), D(0), D(42)]);

        assert_jet(c, jet_rev, sam, D(0));
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_rev_rejects_oversized_output() {
        let c = &mut init_context();
        let sam = T(&mut c.stack, &[D(63), D(2), D(2)]);

        assert_jet_err(c, jet_rev, sam, BAIL_FAIL);
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_rev_punts_on_large_bloq() {
        let c = &mut init_context();
        let sam = T(&mut c.stack, &[D(64), D(1), D(2)]);

        assert_jet_err(c, jet_rev, sam, JetErr::Punt);
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_rip() {
        let c = &mut init_context();

        let (_a0, _a24, _a63, _a96, a128) = atoms(&mut c.stack);
        let sam = T(&mut c.stack, &[D(0), D(0)]);
        assert_jet(c, jet_rip, sam, D(0));
        let bit = T(&mut c.stack, &[D(1), D(2)]);
        let sam = T(&mut c.stack, &[bit, a128]);
        #[rustfmt::skip]
        let res = T(
            &mut c.stack,
            &[
                D(0x0), D(0x1), D(0x2), D(0x3), D(0x4), D(0x5), D(0x6), D(0x7),
                D(0x8), D(0x9), D(0xa), D(0xb), D(0xc), D(0xd), D(0xe), D(0xf),
                D(0x8), D(0x7), D(0x6), D(0x5), D(0x4), D(0x3), D(0x2), D(0x1),
                D(0xf), D(0xe), D(0xe), D(0xb), D(0xd), D(0xa), D(0xe), D(0xd),
                D(0x0),
            ],
        );
        assert_jet(c, jet_rip, sam, res);
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_rip_rejects_oversized_block() {
        // bloq 46 with step 2 makes each block 2^47 bits, over MAX_BIT_LENGTH.
        // The jet must reject it (BAIL_FAIL) via the shared `bite_to_word` bound
        // check rather than attempt the allocation; the fast path previously used
        // a raw, unchecked `step << bloq` (also a 64x over-allocation).
        let c = &mut init_context();
        let (_a0, _a24, _a63, _a96, a128) = atoms(&mut c.stack);
        let bite = T(&mut c.stack, &[D(46), D(2)]);
        let sam = T(&mut c.stack, &[bite, a128]);
        assert_jet_err(c, jet_rip, sam, BAIL_FAIL);
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_rsh() {
        let c = &mut init_context();

        let (a0, a24, _a63, a96, a128) = atoms(&mut c.stack);
        let sam = T(&mut c.stack, &[a0, a24]);
        assert_jet(c, jet_rsh, sam, D(0x43b2a1));
        let sam = T(&mut c.stack, &[D(3), a24]);
        assert_jet(c, jet_rsh, sam, D(0x8765));
        let sam = T(&mut c.stack, &[D(7), a24]);
        assert_jet(c, jet_rsh, sam, D(0));
        let sam = T(&mut c.stack, &[D(2), a128]);
        let res = A(&mut c.stack, &ubig!(0xdeadbeef12345678fedcba987654321));
        assert_jet(c, jet_rsh, sam, res);
        let sam = T(&mut c.stack, &[D(6), a128]);
        let res = A(&mut c.stack, &ubig!(0xdeadbeef12345678));
        assert_jet(c, jet_rsh, sam, res);

        let bit = T(&mut c.stack, &[D(0), D(5)]);
        let sam = T(&mut c.stack, &[bit, a24]);
        assert_jet(c, jet_rsh, sam, D(0x43b2a));
        let bit = T(&mut c.stack, &[D(4), D(6)]);
        let sam = T(&mut c.stack, &[bit, a96]);
        assert_jet(c, jet_rsh, sam, D(0));
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_sew() {
        let c = &mut init_context();
        let (a0, a24, a63, a96, a128) = atoms(&mut c.stack);

        // 0xfaceb00c15deadbeef123456
        let bcd = T(&mut c.stack, &[D(7), D(2), D(0)]);
        let sam = T(&mut c.stack, &[D(2), bcd, a96]);
        let res = A(&mut c.stack, &ubig!(0xfaceb00c15deadb00f123456));
        assert_jet(c, jet_sew, sam, res);

        //D(0x876543)
        let bcd = T(&mut c.stack, &[D(6), D(3), D(0xbad)]);
        let sam = T(&mut c.stack, &[D(2), bcd, a24]);
        let res = A(&mut c.stack, &ubig!(0xbad876543));
        assert_jet(c, jet_sew, sam, res);

        // D(0xdeadbeef12345678fedcba9876543210)
        let bcd = T(&mut c.stack, &[D(1), D(1), D(0xffff)]);
        let sam = T(&mut c.stack, &[D(4), bcd, a128]);
        let res = A(&mut c.stack, &ubig!(0xdeadbeef12345678fedcba98ffff3210));
        assert_jet(c, jet_sew, sam, res);

        //D(0x7fffffffffffffff)
        let bcd = T(&mut c.stack, &[D(9), D(3), D(0xeeee)]);
        let sam = T(&mut c.stack, &[D(3), bcd, a63]);
        let res = A(&mut c.stack, &ubig!(0xeeee007fffffffffffffff));
        assert_jet(c, jet_sew, sam, res);

        //D(0x876543)
        let bcd = T(&mut c.stack, &[D(7), D(0), D(0xbad)]);
        let sam = T(&mut c.stack, &[D(2), bcd, a24]);
        assert_jet(c, jet_sew, sam, a24);

        // D(0x0)
        let bcd = T(&mut c.stack, &[D(7), D(3), D(0xbad)]);
        let sam = T(&mut c.stack, &[D(2), bcd, a0]);
        let res = A(&mut c.stack, &ubig!(0xbad0000000));
        assert_jet(c, jet_sew, sam, res);
    }

    /*
     * Bit logic
     */

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_con() {
        let c = &mut init_context();

        let (a0, a24, a63, a96, a128) = atoms(&mut c.stack);
        let sam = T(&mut c.stack, &[a0, a0]);
        assert_jet(c, jet_con, sam, D(0));
        let sam = T(&mut c.stack, &[a24, a96]);
        let res = A(&mut c.stack, &ubig!(0xfaceb00c15deadbeef977557));
        assert_jet(c, jet_con, sam, res);
        let sam = T(&mut c.stack, &[a96, a128]);
        let res = A(&mut c.stack, &ubig!(0xdeadbeeffafef67cffdebfbeff563656));
        assert_jet(c, jet_con, sam, res);
        let sam = T(&mut c.stack, &[a24, a63]);
        assert_jet(c, jet_con, sam, a63);
        let sam = T(&mut c.stack, &[a0, a128]);
        assert_jet(c, jet_con, sam, a128);
        let sam = T(&mut c.stack, &[a128, a0]);
        assert_jet(c, jet_con, sam, a128);
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_dis() {
        let c = &mut init_context();

        let (a0, a24, a63, a96, a128) = atoms(&mut c.stack);
        let sam = T(&mut c.stack, &[a0, a0]);
        assert_jet(c, jet_dis, sam, D(0));
        let sam = T(&mut c.stack, &[a24, a96]);
        assert_jet(c, jet_dis, sam, D(0x22442));
        let sam = T(&mut c.stack, &[a96, a128]);
        let res = A(&mut c.stack, &ubig!(0x1204100814dca89866103010));
        assert_jet(c, jet_dis, sam, res);
        let sam = T(&mut c.stack, &[a24, a63]);
        assert_jet(c, jet_dis, sam, a24);
        let sam = T(&mut c.stack, &[a0, a128]);
        assert_jet(c, jet_dis, sam, a0);
        let sam = T(&mut c.stack, &[a128, a0]);
        assert_jet(c, jet_dis, sam, a0);
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_mix() {
        let c = &mut init_context();

        let (a0, a24, a63, a96, a128) = atoms(&mut c.stack);
        let sam = T(&mut c.stack, &[a0, a0]);
        assert_jet(c, jet_mix, sam, D(0));
        let sam = T(&mut c.stack, &[a24, a96]);
        let res = A(&mut c.stack, &ubig!(0xfaceb00c15deadbeef955115));
        assert_jet(c, jet_mix, sam, res);
        let sam = T(&mut c.stack, &[a96, a128]);
        let res = A(&mut c.stack, &ubig!(0xdeadbeefe8fae674eb02172699460646));
        assert_jet(c, jet_mix, sam, res);
        let sam = T(&mut c.stack, &[a24, a63]);
        let res = A(&mut c.stack, &ubig!(0x7fffffffff789abc));
        assert_jet(c, jet_mix, sam, res);
        let sam = T(&mut c.stack, &[a0, a128]);
        assert_jet(c, jet_mix, sam, a128);
        let sam = T(&mut c.stack, &[a128, a0]);
        assert_jet(c, jet_mix, sam, a128);
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_xeb() {
        let c = &mut init_context();

        let (a0, a24, a63, a96, a128) = atoms(&mut c.stack);
        assert_jet(c, jet_xeb, a0, D(0));
        assert_jet(c, jet_xeb, a24, D(24));
        assert_jet(c, jet_xeb, a63, D(63));
        assert_jet(c, jet_xeb, a96, D(96));
        assert_jet(c, jet_xeb, a128, D(128));
    }

    #[test]
    fn test_bex_overflow_and_word_boundaries() {
        let c = &mut init_context();
        let space = c.stack.noun_space();
        assert!(util::bex(&mut c.stack, usize::MAX, &space).is_err());
        assert!(util::bex(&mut c.stack, usize::MAX - 6, &space).is_err());
        assert!(util::bex(&mut c.stack, 1usize << 47, &space).is_err());

        for shift in [0usize, 7, 8, 62, 63, 64, 127, 128] {
            let expected = ubig!(1) << shift;
            assert_jet_ubig(c, jet_bex, D(shift as u64), expected);
        }
    }

    #[test]
    fn test_rip_zero_atom_and_zero_step() {
        let c = &mut init_context();
        let space = c.stack.noun_space();
        let zero = D(0).as_atom().expect("direct atom");
        let nonzero = D(42).as_atom().expect("direct atom");

        let zero_res =
            util::rip(&mut c.stack, 3, 0, zero, &space).expect("rip of 0 matches Hoon returning ~");
        assert!(unsafe { zero_res.raw_equals(&D(0)) });
        assert!(util::rip(&mut c.stack, 3, 0, nonzero, &space).is_err());
    }
}
