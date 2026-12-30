use nockvm::jets::JetErr;
use nockvm::noun::{
    Atom, AtomHandle, CellHandle, Error, IndirectAtom, Noun, NounHandle, NounSpace, Result, D,
};
use noun_serde::{NounDecode, NounEncode};

use crate::belt::*;
use crate::felt::*;
use crate::handle::{finalize_poly, new_handle_mut_slice};
use crate::mary::*;
use crate::noun_ext::{AtomMathExt, AtomMathExtHandle, NounMathExt, NounMathExtHandle};
use crate::poly::*;

#[inline(always)]
fn poly_expected_words<T: Element>(len: u32) -> Option<usize> {
    (len as usize).checked_mul(T::len())
}

#[inline(always)]
fn poly_atom_has_legacy_shape<T: Element>(tail: AtomHandle<'_>, len: u32) -> bool {
    let Some(expected) = poly_expected_words::<T>(len) else {
        return false;
    };
    if !tail.is_indirect() {
        return false;
    }
    // The legacy bit count includes every word except possibly the last
    // (when that word is zero). Canonical arrays have an extra marker word,
    // so they need only the allocation length, not another lookup of its end.
    let words = tail.size();
    if words > expected && words <= (usize::MAX - 63) / 64 {
        return true;
    }
    tail.bit_size()
        .checked_add(63)
        .is_some_and(|bits| bits / 64 >= expected)
}

#[inline(always)]
fn poly_atom_has_exact_shape<T: Element>(tail: AtomHandle<'_>, len: u32) -> bool {
    let expected_bits = poly_expected_words::<T>(len)
        .and_then(|words| words.checked_mul(u64::BITS as usize))
        .and_then(|bits| bits.checked_add(1));
    tail.is_indirect() && expected_bits == Some(tail.bit_size())
}

/// Check the canonical v3 array representation without changing the historical
/// decoder's acceptance of noncanonical terminal markers.
pub fn poly_noun_has_exact_shape<T: Element>(noun: &Noun, space: &NounSpace) -> bool {
    let Ok(cell) = noun.in_space(space).as_cell() else {
        return false;
    };
    let (head, tail) = cell.head_tail();
    let (Ok(head), Ok(tail)) = (head.as_atom(), tail.as_atom()) else {
        return false;
    };
    let Ok(len) = head.atom().as_u32() else {
        return false;
    };
    poly_atom_has_exact_shape::<T>(tail, len)
}

impl AtomMathExt for Atom {
    fn as_u32(&self) -> Result<u32> {
        if let Ok(a) = self.as_direct() {
            if a.bit_size() > 32 {
                Err(Error::NotRepresentable)
            } else {
                Ok(a.data() as u32)
            }
        } else {
            Err(Error::NotRepresentable)
        }
    }

    fn as_belt(&self, space: &NounSpace) -> Result<Belt> {
        let x = self.in_space(space).as_u64()?;
        Belt::try_from(x).map_err(|_| Error::NotRepresentable)
    }

    fn as_felt<'a>(&self, space: &'a NounSpace) -> Result<&'a Felt> {
        let handle = self.in_space(space);
        if handle.is_direct() || handle.size() != 4 {
            return Err(Error::NotRepresentable);
        }
        let buf_ptr = handle.data_pointer();
        unsafe {
            let words = std::slice::from_raw_parts(buf_ptr, 4);
            if words[3] != 0x1 || !all_based(&words[..3]) {
                return Err(Error::NotRepresentable);
            }
            Ok(&*(buf_ptr as *const Felt))
        }
    }
}

impl<'a> AtomMathExtHandle<'a> for AtomHandle<'a> {
    fn as_u32(&self) -> Result<u32> {
        if let Ok(a) = self.as_direct() {
            if a.bit_size() > 32 {
                Err(Error::NotRepresentable)
            } else {
                Ok(a.data() as u32)
            }
        } else {
            Err(Error::NotRepresentable)
        }
    }

    fn as_belt(&self) -> Result<Belt> {
        let x = self.as_u64()?;
        Belt::try_from(x).map_err(|_| Error::NotRepresentable)
    }

    fn as_felt(&self) -> Result<&'a Felt> {
        if self.is_direct() || self.size() != 4 {
            return Err(Error::NotRepresentable);
        }
        let buf_ptr = self.data_pointer();
        unsafe {
            let words = std::slice::from_raw_parts(buf_ptr, 4);
            if words[3] != 0x1 || !all_based(&words[..3]) {
                return Err(Error::NotRepresentable);
            }
            Ok(&*(buf_ptr as *const Felt))
        }
    }
}

impl NounMathExt for Noun {
    fn as_belt(&self, space: &NounSpace) -> Result<Belt> {
        if let Ok(atom) = self.in_space(space).as_atom() {
            atom.atom().as_belt(space)
        } else {
            Err(Error::NotRepresentable)
        }
    }

    fn as_felt<'a>(&self, space: &'a NounSpace) -> Result<&'a Felt> {
        if let Ok(atom) = self.in_space(space).as_atom() {
            atom.atom().as_felt(space)
        } else {
            Err(Error::NotRepresentable)
        }
    }

    fn uncell<const N: usize>(&self, space: &NounSpace) -> Result<[Self; N]> {
        let mut inp = *self;
        let mut cnt = 0;
        let mut ret: [Result<Self>; N] = [(); N].map(|_| {
            cnt += 1;
            if cnt == N {
                Ok(inp)
            } else {
                let c = inp.in_space(space).as_cell()?;
                let (head, tail) = c.head_tail();
                inp = tail.noun();
                Ok(head.noun())
            }
        });
        if let Some(e) = ret.iter_mut().find(|v| v.is_err()) {
            let n = core::mem::replace(e, Ok(D(0)));
            return Err(n.expect_err("checked is_err above"));
        }
        Ok(ret.map(|v| v.expect("all results are Ok after filtering errors")))
    }
}

impl<'a> NounMathExtHandle<'a> for NounHandle<'a> {
    fn as_belt(&self) -> Result<Belt> {
        if let Ok(atom) = self.as_atom() {
            atom.as_belt()
        } else {
            Err(Error::NotRepresentable)
        }
    }

    fn as_felt(&self) -> Result<&'a Felt> {
        if let Ok(atom) = self.as_atom() {
            atom.as_felt()
        } else {
            Err(Error::NotRepresentable)
        }
    }

    fn uncell<const N: usize>(&self) -> Result<[Self; N]> {
        let mut inp = *self;
        let mut cnt = 0;
        let mut ret: [Result<Self>; N] = [(); N].map(|_| {
            cnt += 1;
            if cnt == N {
                Ok(inp)
            } else {
                let c = inp.as_cell()?;
                let (head, tail) = c.head_tail();
                inp = tail;
                Ok(head)
            }
        });
        if let Some(e) = ret.iter_mut().find(|v| v.is_err()) {
            let n = core::mem::replace(e, Ok(D(0).in_space(self.space())));
            return match n {
                Ok(_) => unreachable!("checked is_err above"),
                Err(err) => Err(err),
            };
        }
        Ok(ret.map(|v| v.expect("all results are Ok after filtering errors")))
    }
}

impl MarySlice<'_> {
    #[allow(clippy::result_unit_err)]
    pub fn try_from(noun: Noun, space: &NounSpace) -> std::result::Result<Self, ()> {
        if noun.is_atom() {
            Err(())
        } else {
            MarySlice::try_from_cell(noun.in_space(space).as_cell()?, space)
        }
    }

    #[inline(always)]
    #[allow(clippy::result_unit_err)]
    pub fn try_from_cell(c: CellHandle<'_>, _space: &NounSpace) -> std::result::Result<Self, ()> {
        let step = c.head().as_atom()?.atom().as_u32()?;
        let len = c.tail().as_cell()?.head().as_atom()?.atom().as_u32()?;
        let cell = c.tail().as_cell()?;
        let dat_atom = cell.tail().as_atom()?;
        // `len` and `step` come from the decoded noun, so the claimed
        // geometry must be checked against the backing atom before the
        // `from_raw_parts` views below. A product that wraps in `u32`
        // (e.g. 0x1_0000 * 0x1_0000) or exceeds the backing atom builds
        // a slice that reads past the allocation in every consumer that
        // iterates `dat`.
        let expected_words = u64::from(len) * u64::from(step);
        let dat_slice: &[u64] = if dat_atom.is_direct() {
            // A direct atom occupies a single word in the cell's tail
            // slot, so at most one word can be claimed.
            if expected_words > 1 {
                return Err(());
            }
            unsafe {
                let cell_ptr = cell.raw_pointer();
                let tail_ptr = &(*cell_ptr).tail as *const Noun;
                std::slice::from_raw_parts(tail_ptr as *const u64, expected_words as usize)
            }
        } else {
            let actual_blocks = dat_atom.bit_size().checked_add(63).map(|bits| bits / 64);
            if !matches!((expected_words, actual_blocks), (expected, Some(actual)) if actual as u64 >= expected)
            {
                return Err(());
            }
            unsafe { std::slice::from_raw_parts(dat_atom.data_pointer(), expected_words as usize) }
        };
        Ok(MarySlice {
            step,
            len,
            dat: dat_slice,
        })
    }
}

impl Mary {
    #[allow(clippy::result_unit_err)]
    pub fn try_from(noun: Noun, space: &NounSpace) -> std::result::Result<Self, ()> {
        if noun.is_atom() {
            Err(())
        } else {
            let slice = MarySlice::try_from_cell(noun.in_space(space).as_cell()?, space)?;
            Ok(Mary {
                step: slice.step,
                len: slice.len,
                dat: slice.dat.to_vec(),
            })
        }
    }
}

impl Table<'_> {
    #[allow(clippy::result_unit_err)]
    pub fn try_from(noun: Noun, space: &NounSpace) -> std::result::Result<Self, ()> {
        if noun.is_atom() {
            Err(())
        } else {
            Table::try_from_cell(noun.in_space(space).as_cell()?, space)
        }
    }

    #[inline(always)]
    #[allow(clippy::result_unit_err)]
    pub fn try_from_cell(c: CellHandle<'_>, space: &NounSpace) -> std::result::Result<Self, ()> {
        let full_width = c.head().as_atom()?.atom().as_u32()?;
        let mary_cell = c.tail().as_cell()?;
        let mary = MarySlice::try_from_cell(mary_cell, space)?;

        Ok(Table {
            num_cols: full_width,
            mary,
        })
    }
}

impl<'a> BeltMarySlice<'a> {
    #[allow(clippy::result_unit_err)]
    pub fn try_from(noun: Noun, space: &'a NounSpace) -> std::result::Result<Self, ()> {
        Self::try_from_mary(MarySlice::try_from(noun, space)?)
    }

    #[inline(always)]
    #[allow(clippy::result_unit_err)]
    pub fn try_from_cell(c: CellHandle<'_>, space: &'a NounSpace) -> std::result::Result<Self, ()> {
        Self::try_from_mary(MarySlice::try_from_cell(c, space)?)
    }
}

#[inline(always)]
fn poly_data_words<'a, T: Element>(
    c: CellHandle<'_>,
) -> std::result::Result<(usize, &'a [u64]), JetErr> {
    let (head, tail) = c.head_tail();
    let Ok(head) = head.as_atom() else {
        return Err(JetErr::Punt);
    };
    let Ok(tail) = tail.as_atom() else {
        return Err(JetErr::Punt);
    };
    let Ok(len32) = head.atom().as_u32() else {
        return Err(JetErr::Punt);
    };
    if !poly_atom_has_legacy_shape::<T>(tail, len32) {
        return Err(JetErr::Punt);
    }
    let elem_len = len32 as usize;
    let words_len = elem_len * T::len();
    let words = unsafe { std::slice::from_raw_parts(tail.data_pointer(), words_len) };
    if !all_based(words) {
        return Err(JetErr::Punt);
    }
    Ok((elem_len, words))
}

// TODO: use Ares::noun::Result or Error somehow for the methods that
// convert our structs from nouns
impl BPolySlice<'_> {
    #[inline(always)]
    pub fn try_from(noun: Noun, space: &NounSpace) -> std::result::Result<Self, JetErr> {
        let cell = noun.in_space(space).as_cell().map_err(|_| JetErr::Punt)?;
        BPolySlice::try_from_cell(cell, space)
    }

    #[inline(always)]
    pub fn try_from_cell(
        c: CellHandle<'_>,
        _space: &NounSpace,
    ) -> std::result::Result<Self, JetErr> {
        let (elem_len, words) = poly_data_words::<Belt>(c)?;
        let dat_slice: BPolySlice = unsafe {
            PolySlice(std::slice::from_raw_parts(
                words.as_ptr() as *const Belt,
                elem_len,
            ))
        };
        Ok(dat_slice)
    }
}

impl FPolySlice<'_> {
    #[inline(always)]
    pub fn try_from(noun: Noun, space: &NounSpace) -> std::result::Result<Self, JetErr> {
        let cell = noun.in_space(space).as_cell().map_err(|_| JetErr::Punt)?;
        FPolySlice::try_from_cell(cell, space)
    }

    #[inline(always)]
    pub fn try_from_cell(
        c: CellHandle<'_>,
        _space: &NounSpace,
    ) -> std::result::Result<Self, JetErr> {
        let (elem_len, words) = poly_data_words::<Felt>(c)?;
        let dat_slice: FPolySlice = unsafe {
            PolySlice(std::slice::from_raw_parts(
                words.as_ptr() as *const Felt,
                elem_len,
            ))
        };
        Ok(dat_slice)
    }
}

impl FPolyVec {
    #[inline(always)]
    pub fn try_from(noun: Noun, space: &NounSpace) -> std::result::Result<Self, JetErr> {
        let cell = noun.in_space(space).as_cell().map_err(|_| JetErr::Punt)?;
        FPolyVec::try_from_cell(cell, space)
    }

    #[inline(always)]
    pub fn try_from_cell(
        c: CellHandle<'_>,
        space: &NounSpace,
    ) -> std::result::Result<Self, JetErr> {
        Ok(PolyVec(FPolySlice::try_from_cell(c, space)?.0.to_vec()))
    }
}

impl BPolyVec {
    #[inline(always)]
    pub fn try_from(noun: Noun, space: &NounSpace) -> std::result::Result<Self, JetErr> {
        let cell = noun.in_space(space).as_cell().map_err(|_| JetErr::Punt)?;
        BPolyVec::try_from_cell(cell, space)
    }

    #[inline(always)]
    pub fn try_from_cell(
        c: CellHandle<'_>,
        space: &NounSpace,
    ) -> std::result::Result<Self, JetErr> {
        Ok(PolyVec(BPolySlice::try_from_cell(c, space)?.0.to_vec()))
    }
}

impl NounDecode for FPolyVec {
    fn from_noun(
        noun: &nockvm::noun::Noun,
        space: &NounSpace,
    ) -> std::result::Result<Self, noun_serde::NounDecodeError> {
        FPolyVec::try_from(*noun, space).map_err(|_| noun_serde::NounDecodeError::FPolyDecodeError)
    }
}

impl NounEncode for FPolyVec {
    fn to_noun<A: nockvm::noun::NounAllocator>(&self, allocator: &mut A) -> nockvm::noun::Noun {
        let (res, res_poly): (IndirectAtom, &mut [Felt]) =
            new_handle_mut_slice(allocator, Some(self.0.len()));
        res_poly.copy_from_slice(&self.0);
        finalize_poly(allocator, Some(self.0.len()), res)
    }
}

impl NounDecode for BPolyVec {
    fn from_noun(
        noun: &nockvm::noun::Noun,
        space: &NounSpace,
    ) -> std::result::Result<Self, noun_serde::NounDecodeError> {
        BPolyVec::try_from(*noun, space).map_err(|_| noun_serde::NounDecodeError::FPolyDecodeError)
    }
}

impl NounEncode for BPolyVec {
    fn to_noun<A: nockvm::noun::NounAllocator>(&self, allocator: &mut A) -> nockvm::noun::Noun {
        let (res, res_poly): (IndirectAtom, &mut [Belt]) =
            new_handle_mut_slice(allocator, Some(self.0.len()));
        res_poly.copy_from_slice(&self.0);
        finalize_poly(allocator, Some(self.0.len()), res)
    }
}

#[cfg(test)]
mod tests {
    use nockvm::mem::{NockStack, NOCK_STACK_SIZE};
    use nockvm::noun::T;
    use noun_serde::{NounDecode, NounEncode};

    use super::*;

    #[test]
    fn legacy_poly_lengths_match_bit_size_with_and_without_a_marker() {
        let mut stack = NockStack::new(NOCK_STACK_SIZE, 0);
        for words in 1..=9 {
            for marker in [false, true] {
                let (indirect, dst) = new_handle_mut_slice::<u64, _>(&mut stack, Some(words - 1));
                dst.fill(u64::MAX);
                let space = stack.noun_space();
                let mut atom = indirect.as_atom().in_space(&space);
                atom.as_bitslice_mut().set(64 * (words - 1), marker);
                let blocks = atom.bit_size().div_ceil(64);
                for len in 0..=10 {
                    assert_eq!(
                        poly_atom_has_legacy_shape::<Belt>(atom, len),
                        len as usize <= blocks
                    );
                    assert_eq!(
                        poly_atom_has_legacy_shape::<Felt>(atom, len),
                        3 * len as usize <= blocks
                    );
                }
            }
        }
    }

    #[test]
    fn rejects_bpoly_length_larger_than_backing_atom() {
        let mut stack = NockStack::new(NOCK_STACK_SIZE, 0);
        let encoded = PolyVec::<Belt>(vec![Belt::new_const(7)]).to_noun(&mut stack);
        let tail = {
            let space = stack.noun_space();
            encoded
                .in_space(&space)
                .as_cell()
                .expect("encoded bpoly should be a cell")
                .tail()
                .noun()
        };
        let malformed = T(&mut stack, &[D(3), tail]);
        let space = stack.noun_space();
        assert!(BPolyVec::from_noun(&malformed, &space).is_err());
    }

    #[test]
    fn rejects_fpoly_length_larger_than_backing_atom() {
        let mut stack = NockStack::new(NOCK_STACK_SIZE, 0);
        let encoded = PolyVec::<Felt>(vec![Felt::one()]).to_noun(&mut stack);
        let tail = {
            let space = stack.noun_space();
            encoded
                .in_space(&space)
                .as_cell()
                .expect("encoded fpoly should be a cell")
                .tail()
                .noun()
        };
        let malformed = T(&mut stack, &[D(2), tail]);
        let space = stack.noun_space();
        assert!(FPolyVec::from_noun(&malformed, &space).is_err());
    }

    fn mary_noun(stack: &mut NockStack, step: u64, len: u64, dat: Noun) -> Noun {
        let inner = T(stack, &[D(len), dat]);
        T(stack, &[D(step), inner])
    }

    #[test]
    fn rejects_maryslice_length_times_step_overflow() {
        // 0x1_0000 * 0x1_0000 wraps to zero in u32 arithmetic; in u64 it
        // demands 2^32 words, which no backing atom in a real message
        // can supply. The decode must reject instead of accepting a
        // nonsense empty slice.
        let mut stack = NockStack::new(NOCK_STACK_SIZE, 0);
        let words = [0_u64];
        let dat =
            unsafe { IndirectAtom::new_raw(&mut stack, words.len(), words.as_ptr()) }.as_noun();
        let malformed = mary_noun(&mut stack, 0x1_0000, 0x1_0000, dat);
        let space = stack.noun_space();
        assert!(MarySlice::try_from(malformed, &space).is_err());
    }

    #[test]
    fn rejects_maryslice_claimed_words_larger_than_backing_atom() {
        // A one-word backing atom cannot supply 2^20 claimed words;
        // before the backing check this built a slice that read past
        // the allocation (SIGSEGV in every mary jet iterating `dat`).
        let mut stack = NockStack::new(NOCK_STACK_SIZE, 0);
        let words = [0xDEAD_BEEF_u64];
        let dat =
            unsafe { IndirectAtom::new_raw(&mut stack, words.len(), words.as_ptr()) }.as_noun();
        let malformed = mary_noun(&mut stack, 1, 1 << 20, dat);
        let space = stack.noun_space();
        assert!(MarySlice::try_from(malformed, &space).is_err());
    }

    #[test]
    fn rejects_maryslice_direct_backing_overclaim() {
        // A direct atom occupies one word in the cell's tail slot, so a
        // two-word claim over it must be rejected.
        let mut stack = NockStack::new(NOCK_STACK_SIZE, 0);
        let malformed = mary_noun(&mut stack, 2, 1, D(0xDEAD_BEEF));
        let space = stack.noun_space();
        assert!(MarySlice::try_from(malformed, &space).is_err());
    }

    #[test]
    fn maryslice_decodes_exact_backing_atom() {
        let mut stack = NockStack::new(NOCK_STACK_SIZE, 0);
        let words = [0xDEAD_BEEF_u64];
        let dat =
            unsafe { IndirectAtom::new_raw(&mut stack, words.len(), words.as_ptr()) }.as_noun();
        let mary = mary_noun(&mut stack, 1, 1, dat);
        let space = stack.noun_space();
        let decoded = MarySlice::try_from(mary, &space).expect("exact backing decodes");
        assert_eq!(decoded.step, 1);
        assert_eq!(decoded.len, 1);
        assert_eq!(decoded.dat, &[0xDEAD_BEEF_u64]);
    }

    #[test]
    fn maryslice_ignores_overlong_backing_atom() {
        // Mirrors the poly decoders: an overlong backing atom is
        // accepted, only underlength is rejected.
        let mut stack = NockStack::new(NOCK_STACK_SIZE, 0);
        let words = [0xDEAD_BEEF_u64, 0_u64];
        let dat =
            unsafe { IndirectAtom::new_raw(&mut stack, words.len(), words.as_ptr()) }.as_noun();
        let mary = mary_noun(&mut stack, 1, 1, dat);
        let space = stack.noun_space();
        let decoded = MarySlice::try_from(mary, &space).expect("overlong backing decodes");
        assert_eq!(decoded.dat, &[0xDEAD_BEEF_u64]);
    }

    #[test]
    fn legacy_decoder_accepts_noncanonical_terminal_marker_safely() {
        let mut stack = NockStack::new(NOCK_STACK_SIZE, 0);
        let words = [7_u64, 2_u64];
        let tail =
            unsafe { IndirectAtom::new_raw(&mut stack, words.len(), words.as_ptr()) }.as_noun();
        let malformed = T(&mut stack, &[D(1), tail]);
        let space = stack.noun_space();
        assert_eq!(
            BPolyVec::from_noun(&malformed, &space).expect("legacy shape remains decodable"),
            PolyVec(vec![Belt::new_const(7)])
        );
    }

    #[test]
    fn legacy_decoder_safely_ignores_overlong_backing_atom() {
        let mut stack = NockStack::new(NOCK_STACK_SIZE, 0);
        let words = [7_u64, 1_u64, 5_u64];
        let tail =
            unsafe { IndirectAtom::new_raw(&mut stack, words.len(), words.as_ptr()) }.as_noun();
        let malformed = T(&mut stack, &[D(1), tail]);
        let space = stack.noun_space();
        assert_eq!(
            BPolyVec::from_noun(&malformed, &space).expect("legacy suffix remains decodable"),
            PolyVec(vec![Belt::new_const(7)])
        );
    }

    #[test]
    fn as_belt_and_as_felt_reject_out_of_field_and_malformed_atoms() {
        let mut stack = NockStack::new(NOCK_STACK_SIZE, 0);

        let max_belt = Atom::new(&mut stack, PRIME - 1).as_noun();
        let two_64 =
            unsafe { IndirectAtom::new_raw(&mut stack, 2, [0u64, 1u64].as_ptr()) }.as_noun();
        let bad_belts = [
            Atom::new(&mut stack, PRIME).as_noun(),
            Atom::new(&mut stack, PRIME + 1).as_noun(),
            Atom::new(&mut stack, u64::MAX).as_noun(),
            two_64,
        ];
        {
            let space = stack.noun_space();
            assert_eq!(max_belt.as_belt(&space), Ok(Belt::new_const(PRIME - 1)));
            assert_eq!(
                max_belt.in_space(&space).as_belt(),
                Ok(Belt::new_const(PRIME - 1))
            );
            for bad in bad_belts {
                assert!(bad.as_belt(&space).is_err());
                assert!(bad.in_space(&space).as_belt().is_err());
                if let Ok(atom) = bad.in_space(&space).as_atom() {
                    assert!(atom.as_belt().is_err());
                    assert!(atom.atom().as_belt(&space).is_err());
                }
            }
        }

        let valid_felt_words = [1u64, 2, PRIME - 1, 1];
        let valid_felt =
            unsafe { IndirectAtom::new_raw(&mut stack, 4, valid_felt_words.as_ptr()) }.as_noun();
        {
            let space = stack.noun_space();
            let decoded = valid_felt.as_felt(&space).expect("valid felt");
            assert_eq!(
                *decoded,
                Felt::new([Belt::new_const(1), Belt::new_const(2), Belt::new_const(PRIME - 1)])
            );
            assert!(valid_felt.in_space(&space).as_felt().is_ok());
        }

        for bad_marker in [0u64, 2, u64::MAX] {
            let bad =
                unsafe { IndirectAtom::new_raw(&mut stack, 4, [1u64, 2, 3, bad_marker].as_ptr()) }
                    .as_noun();
            let space = stack.noun_space();
            assert!(bad.as_felt(&space).is_err());
            assert!(bad.in_space(&space).as_felt().is_err());
        }

        for bad_word in [PRIME, PRIME + 1, u64::MAX] {
            for pos in 0..3 {
                let mut words = [1u64, 2, 3, 1];
                words[pos] = bad_word;
                let bad = unsafe { IndirectAtom::new_raw(&mut stack, 4, words.as_ptr()) }.as_noun();
                let space = stack.noun_space();
                assert!(bad.as_felt(&space).is_err());
                assert!(bad.in_space(&space).as_felt().is_err());
            }
        }
    }

    #[test]
    fn poly_and_belt_mary_decoders_reject_non_based_limbs_and_bad_shapes() {
        let mut stack = NockStack::new(NOCK_STACK_SIZE, 0);

        let valid_bpoly = PolyVec::<Belt>(vec![Belt::new_const(3), Belt::new_const(PRIME - 1)])
            .to_noun(&mut stack);
        let valid_fpoly = PolyVec::<Felt>(vec![Felt::new([
            Belt::new_const(1),
            Belt::new_const(2),
            Belt::new_const(PRIME - 1),
        ])])
        .to_noun(&mut stack);
        {
            let space = stack.noun_space();
            assert!(BPolySlice::try_from(valid_bpoly, &space).is_ok());
            assert!(BPolyVec::try_from(valid_bpoly, &space).is_ok());
            assert!(FPolySlice::try_from(valid_fpoly, &space).is_ok());
            assert!(FPolyVec::try_from(valid_fpoly, &space).is_ok());
        }

        for bad_word in [PRIME, PRIME + 1, u64::MAX] {
            let b_tail =
                unsafe { IndirectAtom::new_raw(&mut stack, 3, [1u64, bad_word, 1].as_ptr()) }
                    .as_noun();
            let bad_bpoly = T(&mut stack, &[D(2), b_tail]);
            let f_tail =
                unsafe { IndirectAtom::new_raw(&mut stack, 4, [1u64, bad_word, 3, 1].as_ptr()) }
                    .as_noun();
            let bad_fpoly = T(&mut stack, &[D(1), f_tail]);
            let two_64 =
                unsafe { IndirectAtom::new_raw(&mut stack, 2, [0u64, 1u64].as_ptr()) }.as_noun();
            let huge_len_bpoly = T(&mut stack, &[two_64, b_tail]);

            let mary_dat =
                unsafe { IndirectAtom::new_raw(&mut stack, 3, [1u64, bad_word, 3, 1].as_ptr()) }
                    .as_noun();
            let bad_mary = mary_noun(&mut stack, 1, 3, mary_dat);

            let space = stack.noun_space();
            assert!(matches!(
                BPolySlice::try_from(bad_bpoly, &space),
                Err(JetErr::Punt)
            ));
            assert!(matches!(
                BPolyVec::try_from(bad_bpoly, &space),
                Err(JetErr::Punt)
            ));
            assert!(matches!(
                BPolySlice::try_from(huge_len_bpoly, &space),
                Err(JetErr::Punt)
            ));
            assert!(matches!(
                FPolySlice::try_from(bad_fpoly, &space),
                Err(JetErr::Punt)
            ));
            assert!(matches!(
                FPolyVec::try_from(bad_fpoly, &space),
                Err(JetErr::Punt)
            ));
            assert!(MarySlice::try_from(bad_mary, &space).is_ok());
            assert!(BeltMarySlice::try_from(bad_mary, &space).is_err());
        }

        let good_dat =
            unsafe { IndirectAtom::new_raw(&mut stack, 4, [0u64, 1, PRIME - 1, 1].as_ptr()) }
                .as_noun();
        let good_mary = mary_noun(&mut stack, 1, 3, good_dat);
        let space = stack.noun_space();
        let decoded = BeltMarySlice::try_from(good_mary, &space).expect("based mary decodes");
        assert_eq!(
            decoded.as_belts(),
            &[Belt::new_const(0), Belt::new_const(1), Belt::new_const(PRIME - 1)]
        );
    }
}
