use nockvm::jets::util::BAIL_FAIL;
use nockvm::jets::JetErr;
use nockvm::mem::NockStack;
use nockvm::noun::*;

const MAX_HANDLE_WORDS: usize = (isize::MAX as usize) / std::mem::size_of::<u64>();

use crate::felt::Felt;
use crate::mary::*;
use crate::noun_ext::*;
use crate::poly::*;

// The idea behind this trait is that you would like to create a noun and
// a corresponding data type (like a BPoly) from that Noun, sharing memory
// in such a way that modifications to one creates an analogous modification
// in the other.
//
// Theoretically, you could implement Handle for either the noun or the other
// type. We've chosen to implement them for nouns, but this whole system
// is provisional and subject to change.
pub trait Handle<A> {
    fn new_zeroed_handle_mut(stack: &mut NockStack, len: Option<usize>) -> (Self, A)
    where
        Self: Sized;
}

pub fn try_new_handle_mut_slice<'a, T, B: NounAllocator>(
    allocator: &mut B,
    len: Option<usize>,
) -> std::result::Result<(IndirectAtom, &'a mut [T]), JetErr>
where
    T: Element,
{
    let elem_len = len.ok_or(BAIL_FAIL)?;
    let handle_len = elem_len.checked_mul(T::len()).ok_or(BAIL_FAIL)?;
    let total_words = handle_len.checked_add(1).ok_or(BAIL_FAIL)?;
    let byte_len = elem_len
        .checked_mul(std::mem::size_of::<T>())
        .ok_or(BAIL_FAIL)?;
    if total_words > MAX_HANDLE_WORDS || byte_len > isize::MAX as usize {
        return Err(BAIL_FAIL);
    }
    let (tail, dat_ptr) = unsafe { IndirectAtom::new_raw_mut_words(allocator, total_words) };
    *dat_ptr.last_mut().ok_or(BAIL_FAIL)? = 0x1;
    let res_poly = dat_ptr.as_mut_ptr() as *mut T;
    let sli_ref = unsafe { std::slice::from_raw_parts_mut(res_poly, elem_len) };
    Ok((tail, sli_ref))
}

pub fn new_handle_mut_slice<'a, T, B: NounAllocator>(
    allocator: &mut B,
    len: Option<usize>,
) -> (IndirectAtom, &'a mut [T])
where
    T: Element,
{
    try_new_handle_mut_slice(allocator, len).expect("nockchain-math handle slice size overflow")
}

pub fn new_handle_mut_felt<'a, T: NounAllocator>(alloc: &mut T) -> (IndirectAtom, &'a mut Felt) {
    let (felt_atom, dat_ptr) = unsafe { IndirectAtom::new_raw_mut_words(alloc, 4) };
    dat_ptr[3] = 0x1;
    let space = alloc.noun_space();
    (
        felt_atom,
        felt_atom
            .as_atom()
            .as_mut_felt(&space)
            .unwrap_or_else(|err| {
                panic!(
                    "Panicked with {err:?} at {}:{} (git sha: {:?})",
                    file!(),
                    line!(),
                    option_env!("GIT_SHA")
                )
            }),
    )
}

pub fn try_new_handle_mut_mary<'a, B: NounAllocator>(
    allocator: &mut B,
    step: usize,
    len: usize,
) -> std::result::Result<(IndirectAtom, MarySliceMut<'a>), JetErr> {
    let step_u32 = u32::try_from(step).map_err(|_| BAIL_FAIL)?;
    let len_u32 = u32::try_from(len).map_err(|_| BAIL_FAIL)?;
    let data_words = step.checked_mul(len).ok_or(BAIL_FAIL)?;
    let total_words = data_words.checked_add(1).ok_or(BAIL_FAIL)?;
    if total_words > MAX_HANDLE_WORDS {
        return Err(BAIL_FAIL);
    }
    let (tail, dat_ptr) = unsafe { IndirectAtom::new_raw_mut_words(allocator, total_words) };
    *dat_ptr.last_mut().ok_or(BAIL_FAIL)? = 0x1;

    let res_dat = dat_ptr.as_mut_ptr();
    let sli_ref = unsafe { std::slice::from_raw_parts_mut(res_dat, data_words) };

    let res_mary = MarySliceMut {
        step: step_u32,
        len: len_u32,
        dat: sli_ref,
    };
    Ok((tail, res_mary))
}

pub fn new_handle_mut_mary<'a, B: NounAllocator>(
    allocator: &mut B,
    step: usize,
    len: usize,
) -> (IndirectAtom, MarySliceMut<'a>) {
    try_new_handle_mut_mary(allocator, step, len).expect("nockchain-math handle mary size overflow")
}

pub fn finalize_mary<A: NounAllocator>(
    allocator: &mut A,
    step: usize,
    len: usize,
    res: IndirectAtom,
) -> Noun {
    let space = allocator.noun_space();
    let res_atom = unsafe { res.as_atom().in_space(&space).normalize().atom() };
    let array = T(allocator, &[D(len as u64), res_atom.as_noun()]);

    T(allocator, &[D(step as u64), array])
}

pub fn finalize_poly<A: NounAllocator>(
    allocator: &mut A,
    len: Option<usize>,
    res: IndirectAtom,
) -> Noun {
    let space = allocator.noun_space();
    let res_atom = unsafe { res.as_atom().in_space(&space).normalize().atom() };
    let head = Atom::new(
        allocator,
        len.unwrap_or_else(|| {
            panic!(
                "Panicked at {}:{} (git sha: {:?})",
                file!(),
                line!(),
                option_env!("GIT_SHA")
            )
        }) as u64,
    )
    .as_noun();
    let res_cell = Cell::new(allocator, head, res_atom.as_noun());
    res_cell.as_noun()
}

#[cfg(test)]
mod tests {
    use nockvm::mem::{NockStack, NOCK_STACK_SIZE_TINY};
    use nockvm::noun::{D, T};

    use super::*;
    use crate::belt::Belt;

    #[test]
    fn try_new_handle_rejects_overflow_sizes() {
        let mut stack = NockStack::new(NOCK_STACK_SIZE_TINY, 0);
        assert!(try_new_handle_mut_slice::<Belt, _>(&mut stack, Some(usize::MAX)).is_err());
        assert!(try_new_handle_mut_slice::<Felt, _>(&mut stack, Some(usize::MAX / 2)).is_err());
        assert!(try_new_handle_mut_slice::<Belt, _>(&mut stack, None).is_err());
        assert!(try_new_handle_mut_mary(&mut stack, usize::MAX, 2).is_err());
        assert!(try_new_handle_mut_mary(&mut stack, (u32::MAX as usize) + 1, 1).is_err());
    }

    #[test]
    #[should_panic(expected = "nockchain-math handle slice size overflow")]
    fn new_handle_mut_slice_overflow_panics_instead_of_wrapping() {
        let mut stack = NockStack::new(NOCK_STACK_SIZE_TINY, 0);
        let _ = new_handle_mut_slice::<Belt, _>(&mut stack, Some(usize::MAX));
    }

    #[test]
    fn dor_tip_handles_deep_nouns_iteratively() {
        let mut stack = NockStack::new(1 << 21, 0);
        let depth = 40_000usize;
        let mut left_chain_a = D(1);
        let mut left_chain_b = D(2);
        let mut right_chain_a = D(1);
        let mut right_chain_b = D(2);
        for _ in 0..depth {
            left_chain_a = T(&mut stack, &[left_chain_a, D(0)]);
            left_chain_b = T(&mut stack, &[left_chain_b, D(0)]);
            right_chain_a = T(&mut stack, &[D(0), right_chain_a]);
            right_chain_b = T(&mut stack, &[D(0), right_chain_b]);
        }
        assert!(
            crate::zoon::common::dor_tip(&mut stack, &mut left_chain_a, &mut left_chain_b,)
                .expect("deep left-nested dor_tip should succeed")
        );
        assert!(
            !crate::zoon::common::dor_tip(&mut stack, &mut left_chain_b, &mut left_chain_a,)
                .expect("reversed deep left-nested dor_tip should succeed")
        );
        assert!(
            crate::zoon::common::dor_tip(&mut stack, &mut right_chain_a, &mut right_chain_b,)
                .expect("deep right-nested dor_tip should succeed")
        );
        assert!(
            !crate::zoon::common::dor_tip(&mut stack, &mut right_chain_b, &mut right_chain_a,)
                .expect("reversed deep right-nested dor_tip should succeed")
        );
    }

    #[test]
    fn dor_tip_memoizes_diamond_dag_pairs_in_linear_time() {
        let mut stack = NockStack::new(NOCK_STACK_SIZE_TINY, 0);
        let mut dag_a = D(7);
        let mut dag_b = D(7);
        for _ in 0..40 {
            dag_a = T(&mut stack, &[dag_a, dag_a]);
            dag_b = T(&mut stack, &[dag_b, dag_b]);
        }
        let mut left = T(&mut stack, &[dag_a, D(1)]);
        let mut right = T(&mut stack, &[dag_b, D(2)]);
        assert!(
            crate::zoon::common::dor_tip(&mut stack, &mut left, &mut right)
                .expect("diamond DAG dor_tip should complete without exponential blowup")
        );
        assert!(
            !crate::zoon::common::dor_tip(&mut stack, &mut right, &mut left)
                .expect("reversed diamond DAG dor_tip should complete without exponential blowup")
        );
    }
}
