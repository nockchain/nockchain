use crate::form::belt::{Belt, FieldError};
use crate::form::bpoly::{bp_fft, bpoly_zero_extend};
use crate::form::mary::BeltMarySlice;

pub fn precompute_ntts(
    polys: BeltMarySlice<'_>,
    height: usize,
    max_ntt_len: usize,
    res: &mut [Belt],
) -> Result<(), FieldError> {
    let new_len = height
        .checked_mul(max_ntt_len)
        .ok_or(FieldError::OrderedRootError)?;
    if (polys.step() as usize) > new_len {
        return Err(FieldError::OrderedRootError);
    }

    for i in 0..polys.len() as usize {
        let bp = polys.row(i).ok_or(FieldError::OrderedRootError)?;
        let mut extended = vec![Belt::zero(); new_len];
        bpoly_zero_extend(bp, &mut extended);
        let fft = bp_fft(&extended)?;
        res[i * new_len..(i + 1) * new_len].copy_from_slice(&fft);
    }
    Ok(())
}
