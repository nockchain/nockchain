use nockvm::noun::{IndirectAtom, Noun, NounAllocator, NounSpace};
use noun_serde::{NounDecode, NounDecodeError, NounEncode};

use crate::belt::{all_based, Belt};
use crate::felt::Felt;
use crate::handle::{finalize_mary, new_handle_mut_mary};

#[derive(Clone, PartialEq)]
pub struct Mary {
    pub step: u32,
    pub len: u32,
    pub dat: Vec<u64>,
}

#[derive(Clone, Copy)]
pub struct MarySlice<'a> {
    pub step: u32,
    pub len: u32,
    pub dat: &'a [u64],
}

pub struct MarySliceMut<'a> {
    pub step: u32,
    pub len: u32,
    pub dat: &'a mut [u64],
}

pub struct Table<'a> {
    pub num_cols: u32,
    pub mary: MarySlice<'a>,
}

/// Base-field-validated view over a [`MarySlice`]. Constructed only after
/// verifying every word in `dat` satisfies `< PRIME`.
#[derive(Clone, Copy, Debug)]
pub struct BeltMarySlice<'a>(MarySlice<'a>);

impl<'a> BeltMarySlice<'a> {
    #[inline]
    #[allow(clippy::result_unit_err)]
    pub fn try_from_mary(mary: MarySlice<'a>) -> Result<Self, ()> {
        let Some(expected_words) = (mary.step as usize).checked_mul(mary.len as usize) else {
            return Err(());
        };
        if mary.dat.len() != expected_words || !all_based(mary.dat) {
            return Err(());
        }
        Ok(Self(mary))
    }

    #[inline(always)]
    pub const fn step(&self) -> u32 {
        self.0.step
    }

    #[inline(always)]
    pub const fn len(&self) -> u32 {
        self.0.len
    }

    #[inline(always)]
    pub const fn is_empty(&self) -> bool {
        self.0.len == 0
    }

    #[inline(always)]
    pub const fn as_mary(&self) -> MarySlice<'a> {
        self.0
    }

    #[inline(always)]
    pub fn as_u64s(&self) -> &'a [u64] {
        self.0.dat
    }

    #[inline(always)]
    pub fn as_belts(&self) -> &'a [Belt] {
        to_belts(self.0.dat)
    }

    #[inline(always)]
    #[allow(clippy::result_unit_err)]
    pub fn as_felts(&self) -> Result<&'a [Felt], ()> {
        if self.0.step != 3 {
            return Err(());
        }
        Ok(to_felts(self.0.dat))
    }

    #[inline(always)]
    pub fn row(&self, i: usize) -> Option<&'a [Belt]> {
        if i >= self.0.len as usize {
            return None;
        }
        Some(snag_as_bpoly(self.0, i))
    }

    #[inline(always)]
    pub fn snag_as_bpoly(&self, i: usize) -> Option<&'a [Belt]> {
        self.row(i)
    }
}

impl<'a> TryFrom<BeltMarySlice<'a>> for &'a [Felt] {
    type Error = ();

    #[inline(always)]
    fn try_from(m: BeltMarySlice<'a>) -> Result<Self, Self::Error> {
        m.as_felts()
    }
}

impl Mary {
    pub fn as_slice(&self) -> MarySlice<'_> {
        MarySlice {
            step: self.step,
            len: self.len,
            dat: self.dat.as_slice(),
        }
    }
    pub fn as_mut_slice(&mut self) -> MarySliceMut<'_> {
        MarySliceMut {
            step: self.step,
            len: self.len,
            dat: self.dat.as_mut_slice(),
        }
    }
}

impl TryFrom<MarySlice<'_>> for &[Felt] {
    type Error = ();

    #[inline(always)]
    fn try_from(m: MarySlice) -> std::result::Result<Self, Self::Error> {
        let Some(expected_words) = (m.len as usize).checked_mul(3) else {
            return Err(());
        };
        if m.step != 3 || m.dat.len() != expected_words || !all_based(m.dat) {
            return Err(());
        }

        let dat_slice: &[Felt] =
            unsafe { std::slice::from_raw_parts(m.dat.as_ptr() as *const Felt, m.len as usize) };
        Ok(dat_slice)
    }
}

impl TryFrom<MarySliceMut<'_>> for &[Felt] {
    type Error = ();

    #[inline(always)]
    fn try_from(m: MarySliceMut) -> std::result::Result<Self, Self::Error> {
        let Some(expected_words) = (m.len as usize).checked_mul(3) else {
            return Err(());
        };
        if m.step != 3 || m.dat.len() != expected_words || !all_based(m.dat) {
            return Err(());
        }

        let dat_slice: &[Felt] =
            unsafe { std::slice::from_raw_parts(m.dat.as_ptr() as *const Felt, m.len as usize) };
        Ok(dat_slice)
    }
}

impl TryFrom<MarySliceMut<'_>> for &mut [Felt] {
    type Error = ();

    #[inline(always)]
    fn try_from(m: MarySliceMut) -> std::result::Result<Self, Self::Error> {
        let Some(expected_words) = (m.len as usize).checked_mul(3) else {
            return Err(());
        };
        if m.step != 3 || m.dat.len() != expected_words || !all_based(m.dat) {
            return Err(());
        }

        let dat_slice: &mut [Felt] = unsafe {
            std::slice::from_raw_parts_mut(m.dat.as_mut_ptr() as *mut Felt, m.len as usize)
        };
        Ok(dat_slice)
    }
}

impl NounDecode for Mary {
    fn from_noun(noun: &Noun, space: &NounSpace) -> Result<Self, NounDecodeError> {
        Mary::try_from(*noun, space).map_err(|_| NounDecodeError::MaryDecodeError)
    }
}

impl NounEncode for Mary {
    fn to_noun<A: NounAllocator>(&self, allocator: &mut A) -> Noun {
        let (res, res_poly): (IndirectAtom, MarySliceMut) =
            new_handle_mut_mary(allocator, self.step as usize, self.len as usize);

        res_poly.dat.copy_from_slice(&self.dat[..]);

        finalize_mary(allocator, self.step as usize, self.len as usize, res)
    }
}

impl std::fmt::Debug for Mary {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(
            f,
            "Mary: (step={}, len={}, dat={:?})\r",
            self.step, self.len, self.dat
        )
    }
}

impl std::fmt::Debug for MarySlice<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(
            f,
            "MarySlice: (step={}, len={}, dat={:?})\r",
            self.step, self.len, self.dat
        )
    }
}

impl std::fmt::Debug for MarySliceMut<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(
            f,
            "MarySliceMut: (step={}, len={}, dat={:?})\r",
            self.step, self.len, self.dat
        )
    }
}

#[inline(always)]
pub fn mary_weld(a: MarySlice, b: MarySlice, res: MarySliceMut) {
    assert_eq!(a.step, b.step);
    assert_eq!(res.len, a.len + b.len);
    let a_len = a.len as usize;
    let res_len = res.len as usize;
    let step = res.step as usize;
    res.dat[0..a_len * step].copy_from_slice(a.dat);
    res.dat[a_len * step..res_len * step].copy_from_slice(b.dat);
}

#[inline(always)]
pub fn mary_snag(a: MarySlice, i: usize, res: &mut [u64]) {
    let step = a.step as usize;
    res.copy_from_slice(&a.dat[i * step..(i + 1) * step]);
}

#[inline(always)]
pub fn mary_weld_step(a: MarySlice, b: MarySlice, res: MarySliceMut) {
    assert_eq!(a.len, b.len);
    assert_eq!(res.step, a.step + b.step);

    let a_step = a.step as usize;
    let b_step = b.step as usize;
    let mut curr = 0;
    for i in 0..res.len as usize {
        res.dat[curr..curr + a_step].copy_from_slice(&a.dat[i * a_step..(i + 1) * a_step]);
        curr += a_step;

        res.dat[curr..curr + b_step].copy_from_slice(&b.dat[i * b_step..(i + 1) * b_step]);
        curr += b_step;
    }
}

#[inline(always)]
pub fn mary_zero_extend(a: MarySlice, res: MarySliceMut) {
    assert_eq!(a.step, res.step);

    let a_len = a.len as usize;
    let res_len = res.len as usize;
    let step = res.step as usize;
    res.dat[0..a_len * step].copy_from_slice(a.dat);
    res.dat[a_len * step..res_len * step].fill(0);
}

#[inline(always)]
pub fn mary_transpose(fpolys: MarySlice, offset: usize, res: &mut MarySliceMut) {
    let step = fpolys.step as usize;
    let len = fpolys.len as usize;

    let num_cols = step / offset;
    let num_rows = len;

    for i in 0..num_cols {
        for j in 0..num_rows {
            for k in 0..offset {
                res.dat[offset * (i * num_rows + j) + k] =
                    fpolys.dat[offset * (j * num_cols + i) + k];
            }
        }
    }
}

#[inline(always)]
pub fn mary_transpose_(fpolys: MarySlice, offset: usize) -> Mary {
    let step = fpolys.step as usize;
    let len = fpolys.len as usize;
    let mut res = Mary {
        step: len as u32 * offset as u32,
        len: step as u32 / offset as u32,
        dat: vec![0; step * len],
    };

    let mut res_slice = res.as_mut_slice();
    mary_transpose(fpolys, offset, &mut res_slice);
    res
}

#[inline(always)]
pub fn zing_fpoly(a: Vec<&[u64]>, res: MarySliceMut) {
    let step = res.step as usize;
    for (i, item) in a.iter().enumerate() {
        res.dat[step * i..(step * (i + 1))].copy_from_slice(item)
    }
}

#[inline(always)]
pub fn zing_vecs(a: Vec<Vec<Belt>>, res: MarySliceMut) {
    let step = res.step as usize;
    for (i, item) in a.iter().enumerate() {
        res.dat[step * i..(step * (i + 1))].copy_from_slice(belts_to_u64s(item.as_slice()));
    }
}

#[inline(always)]
pub(crate) fn snag_as_bpoly(a: MarySlice<'_>, i: usize) -> &[Belt] {
    let step = a.step as usize;
    to_belts(&a.dat[step * i..(step * (i + 1))])
}

#[inline(always)]
pub(crate) fn to_belts(sli: &[u64]) -> &[Belt] {
    debug_assert!(all_based(sli));
    unsafe {
        let ptr = sli.as_ptr() as *const Belt;
        std::slice::from_raw_parts(ptr, sli.len())
    }
}

#[inline(always)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn to_belts_mut(sli: &mut [u64]) -> &mut [Belt] {
    debug_assert!(all_based(sli));
    unsafe {
        let ptr = sli.as_mut_ptr() as *mut Belt;
        std::slice::from_raw_parts_mut(ptr, sli.len())
    }
}

#[inline(always)]
pub(crate) fn to_felts(sli: &[u64]) -> &[Felt] {
    assert!(sli.len().is_multiple_of(3));
    debug_assert!(all_based(sli));
    unsafe {
        let ptr = sli.as_ptr() as *const Felt;
        std::slice::from_raw_parts(ptr, sli.len() / 3)
    }
}

#[inline(always)]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn to_felts_mut(sli: &mut [u64]) -> &mut [Felt] {
    assert!(sli.len().is_multiple_of(3));
    debug_assert!(all_based(sli));
    unsafe {
        let ptr = sli.as_mut_ptr() as *mut Felt;
        std::slice::from_raw_parts_mut(ptr, sli.len() / 3)
    }
}

#[inline(always)]
pub fn belts_to_u64s(sli: &[Belt]) -> &[u64] {
    unsafe {
        let ptr = sli.as_ptr() as *const u64;
        std::slice::from_raw_parts(ptr, sli.len())
    }
}

pub fn felt_to_u64s(sli: &[Felt]) -> &[u64] {
    unsafe {
        let ptr = sli.as_ptr() as *const u64;
        std::slice::from_raw_parts(ptr, sli.len() * 3)
    }
}

/// Get next power of two of mary length.
pub fn table_height(table: &Table) -> usize {
    let n = table.mary.len as u64;
    if n == 1 {
        return 1;
    }
    let padded_len = 2u64.pow((n - 1).ilog2() + 1);
    padded_len as usize
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::belt::PRIME;

    #[test]
    fn mary_transpose_alloc_matches_buffered_transpose() {
        let mary = Mary {
            step: 4,
            len: 3,
            dat: (1..=12).collect(),
        };
        let mut expected = Mary {
            step: 6,
            len: 2,
            dat: vec![0; 12],
        };
        let mut expected_slice = expected.as_mut_slice();

        mary_transpose(mary.as_slice(), 2, &mut expected_slice);

        assert_eq!(mary_transpose_(mary.as_slice(), 2), expected);
    }

    #[test]
    fn mary_slice_conversion_helpers_preserve_layout() {
        let belts = [Belt::new_const(1), Belt::new_const(2), Belt::new_const(3)];
        assert_eq!(belts_to_u64s(&belts), &[1, 2, 3]);
        assert_eq!(to_belts(&[1, 2, 3]), belts);

        let mut belt_words = [4, 5];
        to_belts_mut(&mut belt_words)[1] = Belt::new_const(9);
        assert_eq!(belt_words, [4, 9]);

        let felts = [Felt::new([Belt::new_const(10), Belt::new_const(11), Belt::new_const(12)])];
        assert_eq!(felt_to_u64s(&felts), &[10, 11, 12]);
        assert_eq!(to_felts(&[10, 11, 12]), felts);

        let mut felt_words = [1, 2, 3];
        to_felts_mut(&mut felt_words)[0] =
            Felt::new([Belt::new_const(6), Belt::new_const(7), Belt::new_const(8)]);
        assert_eq!(felt_words, [6, 7, 8]);
    }

    #[test]
    fn belt_mary_slice_checks_field_and_step_invariants() {
        let empty = MarySlice {
            step: 3,
            len: 0,
            dat: &[],
        };
        let empty_validated = BeltMarySlice::try_from_mary(empty).expect("empty mary is based");
        assert!(empty_validated.is_empty());
        assert!(empty_validated.as_belts().is_empty());
        assert_eq!(empty_validated.as_felts().expect("step 3"), &[]);
        assert!(empty_validated.row(0).is_none());

        let step_two = MarySlice {
            step: 2,
            len: 1,
            dat: &[1, PRIME - 1],
        };
        let validated_step_two = BeltMarySlice::try_from_mary(step_two).expect("based step 2");
        assert!(validated_step_two.as_felts().is_err());
        assert_eq!(
            validated_step_two.row(0),
            Some(&[Belt::new_const(1), Belt::new_const(PRIME - 1)][..])
        );
        assert!(validated_step_two.row(1).is_none());

        for bad in [PRIME, PRIME + 1, u64::MAX] {
            let bad_mary = MarySlice {
                step: 3,
                len: 1,
                dat: &[1, bad, 3],
            };
            assert!(BeltMarySlice::try_from_mary(bad_mary).is_err());
            assert!(<&[Felt]>::try_from(bad_mary).is_err());
        }

        // Reject mismatched dat.len() vs step * len before any slice cast.
        let oob_mary = MarySlice {
            step: 3,
            len: 100,
            dat: &[],
        };
        assert!(BeltMarySlice::try_from_mary(oob_mary).is_err());
        assert!(<&[Felt]>::try_from(oob_mary).is_err());

        let mut empty_buf = [];
        let oob_mut = MarySliceMut {
            step: 3,
            len: 10,
            dat: &mut empty_buf,
        };
        assert!(<&mut [Felt]>::try_from(oob_mut).is_err());

        let mut short_buf = [1u64, 2];
        let short_mut = MarySliceMut {
            step: 3,
            len: 1,
            dat: &mut short_buf,
        };
        assert!(<&[Felt]>::try_from(short_mut).is_err());
    }
}
