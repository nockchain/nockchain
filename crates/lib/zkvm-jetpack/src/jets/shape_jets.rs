use nockvm::interpreter::Context;
use nockvm::jets::util::{slot, BAIL_FAIL};
use nockvm::jets::JetErr;
use nockvm::noun::{Atom, Noun, D};

use crate::form::shape::{dyck, leaf_sequence};

pub fn leaf_sequence_jet(context: &mut Context, subject: Noun) -> Result<Noun, JetErr> {
    let space = context.stack.noun_space();
    let t = slot(subject, 6, &space)?;
    leaf_sequence(&mut context.stack, t, &space)
}

pub fn dyck_jet(context: &mut Context, subject: Noun) -> Result<Noun, JetErr> {
    let space = context.stack.noun_space();
    let stack = &mut context.stack;
    let t = slot(subject, 6, &space)?;
    dyck(stack, t, &space)
}

pub fn num_of_leaves_jet(context: &mut Context, subject: Noun) -> Result<Noun, JetErr> {
    let space = context.stack.noun_space();
    let tuple = slot(subject, 6, &space)?;

    if tuple.is_atom() {
        return Ok(D(1));
    }

    let tuple = tuple.in_space(&space).as_cell()?;
    // The count is defined over the LOGICAL tree, so shared structure cannot
    // be skipped (a cue-decoded DAG of `k` physical nodes implies up to 2^k
    // logical leaves). Bound the walk instead: a noun whose logical leaf
    // count exceeds any legitimate object is rejected rather than expanded
    // into unbounded work.
    const MAX_LEAF_COUNT: u64 = 1 << 20;
    let mut num_leaves = 0u64;
    let mut next = vec![tuple];

    while let Some(curr) = next.pop() {
        let (head, tail) = (curr.head(), curr.tail());
        if head.is_atom() {
            num_leaves = num_leaves.checked_add(1).ok_or(BAIL_FAIL)?;
        } else {
            next.push(head.as_cell()?);
        }

        if tail.is_atom() {
            num_leaves = num_leaves.checked_add(1).ok_or(BAIL_FAIL)?;
        } else {
            next.push(tail.as_cell()?);
        }

        if num_leaves > MAX_LEAF_COUNT || next.len() > MAX_LEAF_COUNT as usize {
            return Err(BAIL_FAIL);
        }
    }

    Ok(Atom::new(&mut context.stack, num_leaves).as_noun())
}

#[cfg(test)]
mod tests {
    use nockvm::jets::util::test::*;
    use nockvm::noun::{D, T};

    use super::*;

    #[test]
    fn test_mont_reduction_jet() {
        let c = &mut init_context();

        // > (leaf-sequence:shape.zeke 1)
        // ~[1]
        let sam = D(1);
        let res = T(&mut c.stack, &[D(1), D(0)]);
        assert_jet(c, leaf_sequence_jet, sam, res);

        // > (leaf-sequence:shape.zeke ~)
        // ~[0]
        let sam = D(0);
        let res = T(&mut c.stack, &[D(0), D(0)]);
        assert_jet(c, leaf_sequence_jet, sam, res);

        // > (leaf-sequence:shape.zeke ~[1 2 3])
        // ~[1 2 3 0]
        let sam = T(&mut c.stack, &[D(1), D(2), D(3), D(0)]);
        let res = T(&mut c.stack, &[D(1), D(2), D(3), D(0), D(0)]);
        assert_jet(c, leaf_sequence_jet, sam, res);

        // > (leaf-sequence:shape.zeke [[1 2] 3])
        // ~[1 2 3]
        let t12 = T(&mut c.stack, &[D(1), D(2)]);
        let sam = T(&mut c.stack, &[t12, D(3), D(0)]);
        let res = T(&mut c.stack, &[D(1), D(2), D(3), D(0), D(0)]);
        assert_jet(c, leaf_sequence_jet, sam, res);

        // > (leaf-sequence:shape.zeke [[1 2] 3 [4 5] 6])
        // ~[1 2 3 4 5 6]
        let t12 = T(&mut c.stack, &[D(1), D(2)]);
        let t45 = T(&mut c.stack, &[D(4), D(5)]);
        let sam = T(&mut c.stack, &[t12, D(3), t45, D(6)]);
        let res = T(&mut c.stack, &[D(1), D(2), D(3), D(4), D(5), D(6), D(0)]);
        assert_jet(c, leaf_sequence_jet, sam, res);
    }

    #[test]
    fn num_of_leaves_counts_logical_leaves_on_shared_nouns() {
        let c = &mut init_context();
        // A shared subnoun `[1 2]` referenced twice: the list
        // [shared shared ~] has FIVE logical atom leaves (1, 2, 1, 2, and
        // the null terminator); the count must stay defined over the
        // logical tree, not the physical DAG.
        let shared = T(&mut c.stack, &[D(1), D(2)]);
        let sam = T(&mut c.stack, &[shared, shared, D(0)]);
        let res = D(5);
        assert_jet(c, num_of_leaves_jet, sam, res);
    }

    #[test]
    fn num_of_leaves_rejects_dag_bomb_expansion() {
        // Leaf counting is defined over the logical tree of a shared DAG.
        // The walk must reject expansions that exceed its logical-leaf budget.
        let c = &mut init_context();
        let mut noun = D(0);
        for _ in 0..40 {
            noun = T(&mut c.stack, &[noun, noun]);
        }
        let inner = T(&mut c.stack, &[noun, D(0)]);
        let subject = T(&mut c.stack, &[D(0), inner]);
        assert!(num_of_leaves_jet(c, subject).is_err());
    }

    #[test]
    fn dyck_and_leaf_sequence_reject_dag_bomb_expansion() {
        let c = &mut init_context();
        // 21 doublings => 2^21 = 2,097,152 logical leaves (> 1 << 20 budget).
        let mut noun = D(0);
        for _ in 0..21 {
            noun = T(&mut c.stack, &[noun, noun]);
        }
        let inner = T(&mut c.stack, &[noun, D(0)]);
        let subject = T(&mut c.stack, &[D(0), inner]);
        assert!(
            dyck_jet(c, subject).is_err(),
            "dyck_jet must reject DAG expansions exceeding the logical-node budget"
        );
        assert!(
            leaf_sequence_jet(c, subject).is_err(),
            "leaf_sequence_jet must reject DAG expansions exceeding the logical-node budget"
        );
    }

    #[test]
    fn dyck_jet_matches_reference_encoding() {
        let c = &mut init_context();
        // Atom -> ~
        assert_jet(c, dyck_jet, D(42), D(0));
        // [1 2] -> ~[0 1]
        let pair = T(&mut c.stack, &[D(1), D(2)]);
        let expected_pair = T(&mut c.stack, &[D(0), D(1), D(0)]);
        assert_jet(c, dyck_jet, pair, expected_pair);
        // [[1 2] 3] -> ~[0 0 1 1]
        let nested = T(&mut c.stack, &[pair, D(3)]);
        let expected_nested = T(&mut c.stack, &[D(0), D(0), D(1), D(1), D(0)]);
        assert_jet(c, dyck_jet, nested, expected_nested);
    }

    #[test]
    fn shape_walks_enforce_exact_budget_boundary_on_shared_dags() {
        // Build a DAG with exactly `target_leaves` logical leaves (target_leaves - 1 cells)
        // in O(log(target_leaves)) allocated cells using binary decomposition.
        fn build_exact_leaves_dag(
            stack: &mut nockvm::mem::NockStack,
            target_leaves: usize,
        ) -> Noun {
            let mut pow2 = Vec::new();
            let mut cur = D(1);
            for _ in 0..21 {
                pow2.push(cur);
                cur = T(stack, &[cur, cur]);
            }
            let mut acc: Option<Noun> = None;
            for (bit, &subtree) in pow2.iter().enumerate() {
                if (target_leaves >> bit) & 1 == 1 {
                    acc = Some(match acc {
                        None => subtree,
                        Some(prev) => T(stack, &[prev, subtree]),
                    });
                }
            }
            acc.expect("target_leaves must be positive")
        }

        // For do_leaf_sequence: steps = 2 * C + 1 = 2 * L - 1.
        // Budget = 1 << 20 = 1_048_576: L = 524_288 -> 1_048_575 (budget - 1, OK);
        // L = 524_289 -> 1_048_577 (budget + 1, Err).
        let mut stack = nockvm::mem::NockStack::new(1 << 26, 0);
        let dag_leaf_ok = build_exact_leaves_dag(&mut stack, 524_288);
        let dag_leaf_over = build_exact_leaves_dag(&mut stack, 524_289);
        let space = stack.noun_space();
        let mut leaves = Vec::new();
        assert!(
            nockchain_math::shape::do_leaf_sequence(dag_leaf_ok, &mut leaves, &space).is_ok(),
            "do_leaf_sequence at budget - 1 steps must succeed"
        );
        assert_eq!(leaves.len(), 524_288);
        let mut leaves_over = Vec::new();
        assert!(
            nockchain_math::shape::do_leaf_sequence(dag_leaf_over, &mut leaves_over, &space)
                .is_err(),
            "do_leaf_sequence at budget + 1 steps must fail"
        );

        // For dyck: steps = 3 * C + 1 = 3 * (L - 1) + 1.
        // L = 349_526 -> C = 349_525 -> 3 * 349_525 + 1 = 1_048_576 (exact budget, OK);
        // L = 349_527 -> C = 349_526 -> 1_048_579 (> budget, Err).
        let dag_dyck_exact = build_exact_leaves_dag(&mut stack, 349_526);
        let dag_dyck_over = build_exact_leaves_dag(&mut stack, 349_527);
        let space2 = stack.noun_space();
        assert!(
            nockchain_math::shape::dyck(&mut stack, dag_dyck_exact, &space2).is_ok(),
            "dyck at exact budget (1<<20 steps) must succeed"
        );
        let space3 = stack.noun_space();
        assert!(
            nockchain_math::shape::dyck(&mut stack, dag_dyck_over, &space3).is_err(),
            "dyck above budget must fail"
        );
    }
}
