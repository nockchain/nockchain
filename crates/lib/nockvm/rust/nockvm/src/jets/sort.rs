/** Sorting jets
 */
use crate::interpreter::Context;
use crate::jets;
use crate::jets::util::slot;
use crate::noun::Noun;

crate::gdb!();

pub fn jet_dor(context: &mut Context, subject: Noun) -> jets::Result {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let a = slot(sam, 2, &space)?;
    let b = slot(sam, 3, &space)?;

    Ok(util::dor(&mut context.stack, a, b, &space))
}

pub fn jet_gor(context: &mut Context, subject: Noun) -> jets::Result {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let a = slot(sam, 2, &space)?;
    let b = slot(sam, 3, &space)?;

    Ok(util::gor(&mut context.stack, a, b, &space))
}

pub fn jet_mor(context: &mut Context, subject: Noun) -> jets::Result {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let a = slot(sam, 2, &space)?;
    let b = slot(sam, 3, &space)?;

    Ok(util::mor(&mut context.stack, a, b, &space))
}

pub mod util {
    use std::cmp::Ordering;

    use either::{Left, Right};
    use smallvec::SmallVec;

    use crate::ext::noun_equality;
    use crate::jets::math::util::lth;
    use crate::jets::util::slot;
    use crate::mem::NockStack;
    use crate::mug::mug;
    use crate::noun::{Noun, NounSpace, NO, YES};

    pub fn dor(stack: &mut NockStack, mut a: Noun, mut b: Noun, space: &NounSpace) -> Noun {
        // Hoon ++dor uses deep value equality first: separately allocated
        // nouns with equal values must compare YES to preserve the total order.
        // heads_equal supplies deep equality with a pointer fast path and
        // cached-mug pre-filter. Loop iteratively to keep stack usage O(1) on
        // arbitrarily deep noun spines regardless of compiler tail-call elision.
        loop {
            if heads_equal(stack, a, b, space) {
                return YES;
            }
            match (a.as_either_atom_cell(), b.as_either_atom_cell()) {
                (Left(atom_a), Left(atom_b)) => return lth(stack, atom_a, atom_b, space),
                (Left(_), Right(_)) => return YES,
                (Right(_), Left(_)) => return NO,
                (Right(cell_a), Right(cell_b)) => {
                    let a_head = match slot(cell_a.as_noun(), 2, space) {
                        Ok(n) => n,
                        Err(_) => return NO,
                    };
                    let b_head = slot(cell_b.as_noun(), 2, space).unwrap_or_else(|err| {
                        panic!(
                            "Panicked with {err:?} at {}:{} (git sha: {:?})",
                            file!(),
                            line!(),
                            option_env!("GIT_SHA")
                        )
                    });
                    let a_tail = slot(cell_a.as_noun(), 3, space).unwrap_or_else(|err| {
                        panic!(
                            "Panicked with {err:?} at {}:{} (git sha: {:?})",
                            file!(),
                            line!(),
                            option_env!("GIT_SHA")
                        )
                    });
                    let b_tail = slot(cell_b.as_noun(), 3, space).unwrap_or_else(|err| {
                        panic!(
                            "Panicked with {err:?} at {}:{} (git sha: {:?})",
                            file!(),
                            line!(),
                            option_env!("GIT_SHA")
                        )
                    });
                    if heads_equal(stack, a_head, b_head, space) {
                        a = a_tail;
                        b = b_tail;
                    } else {
                        a = a_head;
                        b = b_head;
                    }
                }
            }
        }
    }

    /// Structural equality for dor's equality checks (top-level `=(a b)`
    /// and the head comparison `=(-.a -.b)`):
    /// pointer fast path, cached-mug pre-filter (`mug` caches recursively on
    /// both trees, so unequal heads reject in O(1) amortized), then a
    /// heap-free worklist walk with per-node mug rejection. Non-unifying:
    /// dor runs over nouns the caller may not own (PMA-resident state,
    /// slab-built cores), and must agree with soft `+dor` and honk's native
    /// dor for map/set treap parity.
    fn heads_equal(stack: &mut NockStack, a: Noun, b: Noun, space: &NounSpace) -> bool {
        if unsafe { a.raw_equals(&b) } {
            return true;
        }
        if mug(stack, a).data() != mug(stack, b).data() {
            return false;
        }

        // Mug-equal, unshared: walk structurally. Heavily shared subtrees
        // resolve through the raw-equality fast path; a bounded budget
        // spills pathological (mug-colliding, sharing-heavy) comparisons to
        // ext::noun_equality, which carries a seen-pair table.
        const WALK_BUDGET: usize = 4096;
        let mut budget = WALK_BUDGET;
        let mut work: SmallVec<[(Noun, Noun); 32]> = SmallVec::new();
        work.push((a, b));
        while let Some((x, y)) = work.pop() {
            if unsafe { x.raw_equals(&y) } {
                continue;
            }
            if budget == 0 {
                return noun_equality(x.in_space(space), y.in_space(space))
                    && work.into_iter().all(|(x, y)| {
                        (unsafe { x.raw_equals(&y) })
                            || noun_equality(x.in_space(space), y.in_space(space))
                    });
            }
            budget -= 1;
            if mug(stack, x).data() != mug(stack, y).data() {
                return false;
            }
            match (x.as_either_atom_cell(), y.as_either_atom_cell()) {
                (Left(xa), Left(ya)) => {
                    let xa = xa.in_space(space);
                    let ya = ya.in_space(space);
                    if xa.as_ne_bytes() != ya.as_ne_bytes() {
                        return false;
                    }
                }
                (Right(xc), Right(yc)) => {
                    let xc = xc.in_space(space);
                    let yc = yc.in_space(space);
                    work.push((xc.tail().noun(), yc.tail().noun()));
                    work.push((xc.head().noun(), yc.head().noun()));
                }
                _ => return false,
            }
        }
        true
    }

    pub fn gor(stack: &mut NockStack, a: Noun, b: Noun, space: &NounSpace) -> Noun {
        let c = mug(stack, a);
        let d = mug(stack, b);

        match c.data().cmp(&d.data()) {
            Ordering::Greater => NO,
            Ordering::Less => YES,
            Ordering::Equal => dor(stack, a, b, space),
        }
    }

    pub fn mor(stack: &mut NockStack, a: Noun, b: Noun, space: &NounSpace) -> Noun {
        let c = mug(stack, a);
        let d = mug(stack, b);

        let e = mug(stack, c.as_noun());
        let f = mug(stack, d.as_noun());

        match e.data().cmp(&f.data()) {
            Ordering::Greater => NO,
            Ordering::Less => YES,
            Ordering::Equal => dor(stack, a, b, space),
        }
    }
}

#[cfg(test)]
mod tests {
    use ibig::ubig;

    use super::*;
    use crate::jets::util::test::{assert_jet, init_context, A};
    use crate::noun::{D, NO, T, YES};

    #[test]
    #[cfg_attr(miri, ignore = "memfd_create unsupported in Miri")]
    fn test_dor() {
        let c = &mut init_context();

        let sam = T(&mut c.stack, &[D(1), D(1)]);
        assert_jet(c, jet_dor, sam, YES);

        let a = A(&mut c.stack, &ubig!(_0x3fffffffffffffff));
        let sam = T(&mut c.stack, &[a, D(1)]);
        assert_jet(c, jet_dor, sam, NO);

        let a = A(&mut c.stack, &ubig!(_0x3fffffffffffffff));
        let sam = T(&mut c.stack, &[a, a]);
        assert_jet(c, jet_dor, sam, YES);

        let head_a = T(&mut c.stack, &[D(1), D(2)]);
        let head_b = T(&mut c.stack, &[D(1), D(2)]);
        let a = T(&mut c.stack, &[head_a, D(4)]);
        let b = T(&mut c.stack, &[head_b, D(3)]);
        let sam = T(&mut c.stack, &[a, b]);
        assert_jet(c, jet_dor, sam, NO);

        // Equal-but-unshared deep heads: structural equality must hold
        // through the worklist walk, and the tails decide the order.
        let inner_a = T(&mut c.stack, &[D(7), D(8)]);
        let inner_b = T(&mut c.stack, &[D(7), D(8)]);
        let head_a = T(&mut c.stack, &[inner_a, D(2)]);
        let head_b = T(&mut c.stack, &[inner_b, D(2)]);
        let a = T(&mut c.stack, &[head_a, D(3)]);
        let b = T(&mut c.stack, &[head_b, D(4)]);
        let sam = T(&mut c.stack, &[a, b]);
        assert_jet(c, jet_dor, sam, YES);

        // Equal-but-unshared indirect-atom heads: byte comparison after the
        // mug pre-filter, tails decide.
        let big_a = A(&mut c.stack, &ubig!(_0x3fffffffffffffff));
        let big_b = A(&mut c.stack, &ubig!(_0x3fffffffffffffff));
        let a = T(&mut c.stack, &[big_a, D(4)]);
        let b = T(&mut c.stack, &[big_b, D(3)]);
        let sam = T(&mut c.stack, &[a, b]);
        assert_jet(c, jet_dor, sam, NO);

        // Same-shape unequal heads: the mug pre-filter rejects, dor recurses
        // into the heads.
        let head_a = T(&mut c.stack, &[D(1), D(2)]);
        let head_b = T(&mut c.stack, &[D(1), D(3)]);
        let a = T(&mut c.stack, &[head_a, D(9)]);
        let b = T(&mut c.stack, &[head_b, D(0)]);
        let sam = T(&mut c.stack, &[a, b]);
        assert_jet(c, jet_dor, sam, YES);
    }

    #[test]
    #[cfg_attr(miri, ignore = "memfd_create unsupported in Miri")]
    fn test_dor_equal_pointer_distinct_indirect_atoms() {
        // Equal-valued indirect atoms must compare YES in both directions,
        // regardless of allocation identity. gor/mor route mug-equal pairs
        // through dor and must agree with its deep-value-equality ordering.
        let c = &mut init_context();

        // 2^63 = DIRECT_MAX+1: the first value that must be allocated
        // as an indirect atom.
        let big_a = A(&mut c.stack, &ubig!(_0x8000000000000000));
        let big_b = A(&mut c.stack, &ubig!(_0x8000000000000000));
        assert!(
            unsafe { !big_a.raw_equals(&big_b) },
            "fixture: separately-allocated indirect atoms are pointer-distinct"
        );

        let sam = T(&mut c.stack, &[big_a, big_b]);
        assert_jet(c, jet_dor, sam, YES);
        let sam = T(&mut c.stack, &[big_b, big_a]);
        assert_jet(c, jet_dor, sam, YES);

        let sam = T(&mut c.stack, &[big_a, big_b]);
        assert_jet(c, jet_gor, sam, YES);
        let sam = T(&mut c.stack, &[big_a, big_b]);
        assert_jet(c, jet_mor, sam, YES);
    }

    #[test]
    #[cfg_attr(miri, ignore = "memfd_create unsupported in Miri")]
    fn test_gor() {
        let c = &mut init_context();

        let sam = T(&mut c.stack, &[D(1), D(1)]);
        assert_jet(c, jet_gor, sam, YES);

        let a = A(&mut c.stack, &ubig!(_0x3fffffffffffffff));
        let sam = T(&mut c.stack, &[a, a]);
        assert_jet(c, jet_gor, sam, YES);
    }

    #[test]
    #[cfg_attr(miri, ignore = "memfd_create unsupported in Miri")]
    fn test_mor() {
        let c = &mut init_context();

        let sam = T(&mut c.stack, &[D(1), D(1)]);
        assert_jet(c, jet_mor, sam, YES);

        let a = A(&mut c.stack, &ubig!(_0x3fffffffffffffff));
        let sam = T(&mut c.stack, &[a, a]);
        assert_jet(c, jet_mor, sam, YES);
    }

    #[test]
    #[cfg_attr(miri, ignore = "memfd_create unsupported in Miri")]
    fn dor_deep_spine_does_not_overflow_small_stack() {
        let handle = std::thread::Builder::new()
            .name("dor-deep-spine".to_string())
            .stack_size(2 * 1024 * 1024)
            .spawn(|| {
                let c = &mut init_context();
                let depth = 100_000usize;
                let mut a = D(1);
                let mut b = D(2);
                for _ in 0..depth {
                    a = T(&mut c.stack, &[D(0), a]);
                    b = T(&mut c.stack, &[D(0), b]);
                }
                let space = c.stack.noun_space();
                let res = util::dor(&mut c.stack, a, b, &space);
                assert!(unsafe { res.raw_equals(&YES) });
                let rev = util::dor(&mut c.stack, b, a, &space);
                assert!(unsafe { rev.raw_equals(&NO) });
            })
            .expect("spawn thread");
        handle.join().expect("dor thread panicked");
    }

    #[test]
    #[cfg_attr(miri, ignore = "memfd_create unsupported in Miri")]
    fn dor_left_spine_indirect_atoms_and_shared_dag_on_small_stack() {
        use crate::ext::AtomExt;
        let handle = std::thread::Builder::new()
            .name("dor-left-spine-dag".to_string())
            .stack_size(2 * 1024 * 1024)
            .spawn(|| {
                let c = &mut init_context();
                let depth = 50_000usize;
                // Left-leaning spine: [[[... 1] 0] 0] vs [[[... 2] 0] 0].
                let mut a = D(1);
                let mut b = D(2);
                for _ in 0..depth {
                    a = T(&mut c.stack, &[a, D(0)]);
                    b = T(&mut c.stack, &[b, D(0)]);
                }
                let space = c.stack.noun_space();
                assert!(unsafe { util::dor(&mut c.stack, a, b, &space).raw_equals(&YES) });
                assert!(unsafe { util::dor(&mut c.stack, b, a, &space).raw_equals(&NO) });

                // Identical pointer fast path on a huge shared DAG (2^40 logical leaves) must be O(1).
                let mut dag = D(7);
                for _ in 0..40 {
                    dag = T(&mut c.stack, &[dag, dag]);
                }
                let start = std::time::Instant::now();
                assert!(unsafe { util::dor(&mut c.stack, dag, dag, &space).raw_equals(&YES) });
                assert!(
                    start.elapsed() < std::time::Duration::from_millis(50),
                    "identical-pointer dor on shared DAG must stay O(1)"
                );

                // Pointer-distinct equal indirect atoms (> 64 bits) must compare equal (YES both ways).
                let big_bytes = [0xab_u8; 24];
                let ind_a = crate::noun::Atom::from_bytes(&mut c.stack, &big_bytes).as_noun();
                let ind_b = crate::noun::Atom::from_bytes(&mut c.stack, &big_bytes).as_noun();
                assert!(!unsafe { ind_a.raw_equals(&ind_b) });
                assert!(unsafe { util::dor(&mut c.stack, ind_a, ind_b, &space).raw_equals(&YES) });
                assert!(unsafe { util::dor(&mut c.stack, ind_b, ind_a, &space).raw_equals(&YES) });
            })
            .expect("spawn thread");
        handle.join().expect("dor left-spine/dag thread panicked");
    }
}
