use nockchain_math::belt::Belt;
use nockchain_math::mary::{BeltMarySlice, MarySlice, MarySliceMut};
use nockchain_math::poly::{BPolyVec, FPolyVec};
use nockchain_math::tip5::hash::{
    hash_belts_slice_validated, hash_ten_cell_validated, try_hash_belts_slice,
    try_hash_ten_cell as tip5_try_hash_ten_cell,
};
use nockchain_math::tip5::{DIGEST_LENGTH, RATE};
use nockvm::jets::util::BAIL_EXIT;
use nockvm::jets::JetErr;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MerkHeapError {
    Empty,
    InvalidStep,
    InvalidOutput,
    NonPowerOfTwoLen,
}

#[derive(Clone, Debug)]
pub struct MerkData {
    pub leaf: [u64; DIGEST_LENGTH],
    pub axis: u64,
    pub root: [u64; DIGEST_LENGTH],
    pub path: Vec<[u64; DIGEST_LENGTH]>,
}

fn belts_to_u64s(values: &[Belt]) -> Vec<u64> {
    values.iter().map(|value| value.as_u64()).collect()
}

fn felt_to_u64s(values: &[nockchain_math::felt::Felt]) -> Vec<u64> {
    values
        .iter()
        .flat_map(|value| value.as_belts().map(Belt::as_u64))
        .collect()
}

fn try_hash_u64(value: u64) -> Result<[u64; DIGEST_LENGTH], JetErr> {
    try_hash_belts_slice(&[1, value])
}

fn try_hash_ten_cell(input: [u64; RATE]) -> Result<[u64; DIGEST_LENGTH], JetErr> {
    tip5_try_hash_ten_cell(input)
}

#[cfg(test)]
fn hash_ten_cell(input: [u64; RATE]) -> [u64; DIGEST_LENGTH] {
    try_hash_ten_cell(input).expect("element must be inside the field")
}

fn try_hash_belts_list(input: &[u64]) -> Result<[u64; DIGEST_LENGTH], JetErr> {
    try_hash_belts_slice(input)
}

pub fn try_hash_mary(mary: MarySlice<'_>) -> Result<[u64; DIGEST_LENGTH], JetErr> {
    let step_hash = try_hash_u64(mary.step as u64)?;
    let len_hash = try_hash_u64(mary.len as u64)?;
    let dat_hash = try_hash_belts_list(mary.dat)?;

    let mut len_dat_ten_cell = [0u64; RATE];
    len_dat_ten_cell[..DIGEST_LENGTH].copy_from_slice(&len_hash);
    len_dat_ten_cell[DIGEST_LENGTH..].copy_from_slice(&dat_hash);
    let len_dat_hash = try_hash_ten_cell(len_dat_ten_cell)?;

    let mut step_len_ten_cell = [0u64; RATE];
    step_len_ten_cell[..DIGEST_LENGTH].copy_from_slice(&step_hash);
    step_len_ten_cell[DIGEST_LENGTH..].copy_from_slice(&len_dat_hash);
    try_hash_ten_cell(step_len_ten_cell)
}

pub fn hash_mary(mary: MarySlice<'_>) -> [u64; DIGEST_LENGTH] {
    try_hash_mary(mary).expect("mary elements must be inside the field")
}

#[inline(always)]
fn hash_mary_words_validated(step: u32, len: u32, dat: &[u64]) -> [u64; DIGEST_LENGTH] {
    let step_hash = hash_belts_slice_validated(&[1, step as u64]);
    let len_hash = hash_belts_slice_validated(&[1, len as u64]);
    let dat_hash = hash_belts_slice_validated(dat);

    let mut len_dat_ten_cell = [0u64; RATE];
    len_dat_ten_cell[..DIGEST_LENGTH].copy_from_slice(&len_hash);
    len_dat_ten_cell[DIGEST_LENGTH..].copy_from_slice(&dat_hash);
    let len_dat_hash = hash_ten_cell_validated(len_dat_ten_cell);

    let mut step_len_ten_cell = [0u64; RATE];
    step_len_ten_cell[..DIGEST_LENGTH].copy_from_slice(&step_hash);
    step_len_ten_cell[DIGEST_LENGTH..].copy_from_slice(&len_dat_hash);
    hash_ten_cell_validated(step_len_ten_cell)
}

pub fn merk_heap_size(len: u32) -> Result<u32, MerkHeapError> {
    if len == 0 {
        return Err(MerkHeapError::Empty);
    }
    if !len.is_power_of_two() {
        return Err(MerkHeapError::NonPowerOfTwoLen);
    }
    len.checked_mul(2)
        .and_then(|value| value.checked_sub(1))
        .ok_or(MerkHeapError::InvalidOutput)
}

fn validate_heap_output(res: &MarySliceMut<'_>, total_size: u32) -> Result<(), MerkHeapError> {
    let required_words = (total_size as usize)
        .checked_mul(DIGEST_LENGTH)
        .ok_or(MerkHeapError::InvalidOutput)?;
    if res.step != DIGEST_LENGTH as u32 || res.len != total_size || res.dat.len() < required_words {
        return Err(MerkHeapError::InvalidOutput);
    }
    Ok(())
}

enum BuildHeapFailure {
    Shape(MerkHeapError),
    Hash(JetErr),
}

fn try_build_digest_heap<F, P>(
    mary: &MarySlice<'_>,
    res: &mut MarySliceMut<'_>,
    mut leaf_hash: F,
    mut pair_hash: P,
) -> Result<(), BuildHeapFailure>
where
    F: FnMut(&[u64]) -> Result<[u64; DIGEST_LENGTH], JetErr>,
    P: FnMut([u64; RATE]) -> Result<[u64; DIGEST_LENGTH], JetErr>,
{
    let total_size = merk_heap_size(mary.len).map_err(BuildHeapFailure::Shape)?;
    validate_heap_output(res, total_size).map_err(BuildHeapFailure::Shape)?;
    let input_words = (mary.len as usize)
        .checked_mul(mary.step as usize)
        .ok_or(BuildHeapFailure::Shape(MerkHeapError::InvalidOutput))?;
    if mary.dat.len() < input_words {
        return Err(BuildHeapFailure::Shape(MerkHeapError::InvalidOutput));
    }

    let leaf_offset = ((total_size - mary.len) as usize)
        .checked_mul(DIGEST_LENGTH)
        .ok_or(BuildHeapFailure::Shape(MerkHeapError::InvalidOutput))?;
    let leaves = &mut res.dat[leaf_offset..];
    for (leaf, out) in mary.dat[..input_words]
        .chunks_exact(mary.step as usize)
        .zip(leaves.chunks_mut(DIGEST_LENGTH))
    {
        let digest = leaf_hash(leaf).map_err(BuildHeapFailure::Hash)?;
        out.copy_from_slice(&digest);
    }

    let mut size = mary.len;
    let mut split = total_size - size;
    while size != 0 {
        let split_words = (split as usize)
            .checked_mul(DIGEST_LENGTH)
            .ok_or(BuildHeapFailure::Shape(MerkHeapError::InvalidOutput))?;
        let size_words = (size as usize)
            .checked_mul(DIGEST_LENGTH)
            .ok_or(BuildHeapFailure::Shape(MerkHeapError::InvalidOutput))?;
        let (mut left, mut right) = res.dat.split_at_mut(split_words);
        right = &mut right[..size_words];

        size >>= 1;
        let left_offset = ((split - size) as usize)
            .checked_mul(DIGEST_LENGTH)
            .ok_or(BuildHeapFailure::Shape(MerkHeapError::InvalidOutput))?;
        left = &mut left[left_offset..];

        for (pair, out) in right.chunks(RATE).zip(left.chunks_mut(DIGEST_LENGTH)) {
            let pair: [u64; RATE] = pair
                .try_into()
                .map_err(|_| BuildHeapFailure::Shape(MerkHeapError::InvalidOutput))?;
            let digest = pair_hash(pair).map_err(BuildHeapFailure::Hash)?;
            out.copy_from_slice(&digest);
        }
        split -= size;
    }

    Ok(())
}

fn build_merk_heap_inner(
    mary: &MarySlice<'_>,
    res: &mut MarySliceMut<'_>,
) -> Result<(), BuildHeapFailure> {
    if mary.step == 0 || !mary.step.is_multiple_of(3) {
        return Err(BuildHeapFailure::Shape(MerkHeapError::InvalidStep));
    }

    try_build_digest_heap(
        mary,
        res,
        |leaf| {
            let leaf_mary = MarySlice {
                step: 3,
                len: mary.step / 3,
                dat: leaf,
            };
            try_hash_mary(leaf_mary)
        },
        try_hash_ten_cell,
    )
}

fn bp_build_merk_heap_inner(
    mary: &MarySlice<'_>,
    res: &mut MarySliceMut<'_>,
) -> Result<(), BuildHeapFailure> {
    if mary.step == 0 {
        return Err(BuildHeapFailure::Shape(MerkHeapError::InvalidStep));
    }

    try_build_digest_heap(
        mary,
        res,
        |leaf| {
            let leaf_mary = MarySlice {
                step: 1,
                len: mary.step,
                dat: leaf,
            };
            try_hash_mary(leaf_mary)
        },
        try_hash_ten_cell,
    )
}

pub fn build_merk_heap_validated(
    mary: &BeltMarySlice<'_>,
    res: &mut MarySliceMut<'_>,
) -> Result<(), MerkHeapError> {
    let raw = mary.as_mary();
    if raw.step == 0 || !raw.step.is_multiple_of(3) {
        return Err(MerkHeapError::InvalidStep);
    }

    match try_build_digest_heap(
        &raw,
        res,
        |leaf| Ok(hash_mary_words_validated(3, raw.step / 3, leaf)),
        |pair| Ok(hash_ten_cell_validated(pair)),
    ) {
        Ok(()) => Ok(()),
        Err(BuildHeapFailure::Shape(err)) => Err(err),
        Err(BuildHeapFailure::Hash(_)) => unreachable!("validated heap hashing is infallible"),
    }
}

pub fn bp_build_merk_heap_validated(
    mary: &BeltMarySlice<'_>,
    res: &mut MarySliceMut<'_>,
) -> Result<(), MerkHeapError> {
    let raw = mary.as_mary();
    if raw.step == 0 {
        return Err(MerkHeapError::InvalidStep);
    }

    match try_build_digest_heap(
        &raw,
        res,
        |leaf| Ok(hash_mary_words_validated(1, raw.step, leaf)),
        |pair| Ok(hash_ten_cell_validated(pair)),
    ) {
        Ok(()) => Ok(()),
        Err(BuildHeapFailure::Shape(err)) => Err(err),
        Err(BuildHeapFailure::Hash(_)) => unreachable!("validated heap hashing is infallible"),
    }
}

pub fn try_build_merk_heap(mary: &MarySlice<'_>, res: &mut MarySliceMut<'_>) -> Result<(), JetErr> {
    build_merk_heap_inner(mary, res).map_err(|err| match err {
        BuildHeapFailure::Shape(_) => BAIL_EXIT,
        BuildHeapFailure::Hash(jet_err) => jet_err,
    })
}

pub fn try_bp_build_merk_heap(
    mary: &MarySlice<'_>,
    res: &mut MarySliceMut<'_>,
) -> Result<(), JetErr> {
    bp_build_merk_heap_inner(mary, res).map_err(|err| match err {
        BuildHeapFailure::Shape(_) => BAIL_EXIT,
        BuildHeapFailure::Hash(jet_err) => jet_err,
    })
}

pub fn build_merk_heap(
    mary: &MarySlice<'_>,
    res: &mut MarySliceMut<'_>,
) -> Result<(), MerkHeapError> {
    match build_merk_heap_inner(mary, res) {
        Ok(()) => Ok(()),
        Err(BuildHeapFailure::Shape(err)) => Err(err),
        Err(BuildHeapFailure::Hash(err)) => {
            panic!("merk heap elements must be inside the field: {err}")
        }
    }
}

pub fn bp_build_merk_heap(
    mary: &MarySlice<'_>,
    res: &mut MarySliceMut<'_>,
) -> Result<(), MerkHeapError> {
    match bp_build_merk_heap_inner(mary, res) {
        Ok(()) => Ok(()),
        Err(BuildHeapFailure::Shape(err)) => Err(err),
        Err(BuildHeapFailure::Hash(err)) => {
            panic!("merk heap elements must be inside the field: {err}")
        }
    }
}

pub fn hash_bpoly_leaf(bpoly: &BPolyVec) -> [u64; DIGEST_LENGTH] {
    let belts = belts_to_u64s(bpoly.as_slice());
    let mary = MarySlice {
        step: 1,
        len: bpoly.0.len() as u32,
        dat: &belts,
    };
    hash_mary(mary)
}

pub fn hash_fpoly_leaf(fpoly: &FPolyVec) -> [u64; DIGEST_LENGTH] {
    let belts = felt_to_u64s(fpoly.as_slice());
    let mary = MarySlice {
        step: 3,
        len: fpoly.0.len() as u32,
        dat: &belts,
    };
    hash_mary(mary)
}

pub fn verify_merk_proof(
    leaf: [u64; DIGEST_LENGTH],
    axis: u64,
    root: [u64; DIGEST_LENGTH],
    path: &[[u64; DIGEST_LENGTH]],
) -> bool {
    if axis == 0 {
        return false;
    }

    let mut current = leaf;
    let mut axis = axis;
    let mut iter = path.iter();
    loop {
        if axis == 1 {
            return iter.next().is_none() && current == root;
        }

        let sibling = match iter.next() {
            Some(sibling) => *sibling,
            None => return false,
        };
        let mut input = [0u64; RATE];
        if axis.is_multiple_of(2) {
            input[..DIGEST_LENGTH].copy_from_slice(&current);
            input[DIGEST_LENGTH..].copy_from_slice(&sibling);
            axis /= 2;
        } else {
            input[..DIGEST_LENGTH].copy_from_slice(&sibling);
            input[DIGEST_LENGTH..].copy_from_slice(&current);
            axis = (axis - 1) / 2;
        }
        let Ok(next) = try_hash_ten_cell(input) else {
            return false;
        };
        current = next;
    }
}

#[cfg(test)]
mod tests {
    use nockchain_math::mary::Mary;

    use super::*;

    #[test]
    fn build_merk_heap_matches_manual_two_leaf_root() {
        let dat = (0..12).collect::<Vec<_>>();
        let mary = MarySlice {
            step: 6,
            len: 2,
            dat: &dat,
        };
        let total = merk_heap_size(mary.len).expect("valid heap size");
        let mut res_dat = vec![0; total as usize * DIGEST_LENGTH];
        let mut res = MarySliceMut {
            step: DIGEST_LENGTH as u32,
            len: total,
            dat: &mut res_dat,
        };

        build_merk_heap(&mary, &mut res).expect("heap builds");

        let left = hash_mary(
            Mary {
                step: 3,
                len: 2,
                dat: dat[0..6].to_vec(),
            }
            .as_slice(),
        );
        let right = hash_mary(
            Mary {
                step: 3,
                len: 2,
                dat: dat[6..12].to_vec(),
            }
            .as_slice(),
        );
        let mut pair = [0; RATE];
        pair[..DIGEST_LENGTH].copy_from_slice(&left);
        pair[DIGEST_LENGTH..].copy_from_slice(&right);

        assert_eq!(res.dat[0..DIGEST_LENGTH], hash_ten_cell(pair));
        assert_eq!(res.dat[DIGEST_LENGTH..DIGEST_LENGTH * 2], left);
        assert_eq!(res.dat[DIGEST_LENGTH * 2..DIGEST_LENGTH * 3], right);
    }

    #[test]
    fn bp_build_merk_heap_rejects_non_power_of_two_len() {
        let dat = (0..6).collect::<Vec<_>>();
        let mary = MarySlice {
            step: 2,
            len: 3,
            dat: &dat,
        };
        let mut res_dat = vec![0; 7 * DIGEST_LENGTH];
        let mut res = MarySliceMut {
            step: DIGEST_LENGTH as u32,
            len: 7,
            dat: &mut res_dat,
        };

        assert_eq!(
            bp_build_merk_heap(&mary, &mut res),
            Err(MerkHeapError::NonPowerOfTwoLen)
        );
    }

    #[test]
    fn try_build_merk_heap_returns_exit_on_non_based_element() {
        use nockvm::interpreter::{Error, Mote};

        let dat = vec![nockchain_math::belt::PRIME, 0, 0, 1, 2, 3];
        let mary = MarySlice {
            step: 3,
            len: 2,
            dat: &dat,
        };
        let mut res_dat = vec![0; 3 * DIGEST_LENGTH];
        let mut res = MarySliceMut {
            step: DIGEST_LENGTH as u32,
            len: 3,
            dat: &mut res_dat,
        };

        assert!(matches!(
            try_build_merk_heap(&mary, &mut res),
            Err(JetErr::Fail(Error::Deterministic(Mote::Exit, _)))
        ));
        assert!(matches!(
            try_bp_build_merk_heap(&mary, &mut res),
            Err(JetErr::Fail(Error::Deterministic(Mote::Exit, _)))
        ));
    }
}
