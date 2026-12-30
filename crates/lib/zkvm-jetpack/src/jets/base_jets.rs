use nockchain_math::belt::*;
use nockchain_math::noun_ext::NounMathExt;
use nockvm::interpreter::Context;
use nockvm::jets::bits::util::rip;
use nockvm::jets::util::{bite, slot};
use nockvm::jets::{JetErr, Result};
use nockvm::mem::NockStack;
use nockvm::noun::{Atom, Noun, NounSpace, D, NO, T, YES};

#[inline(always)]
fn decode_belt(noun: Noun, space: &NounSpace) -> std::result::Result<Belt, JetErr> {
    noun.as_belt(space).map_err(|_| JetErr::Punt)
}

// base field jets
//
// When possible, all these functions do is get the sample from the subject,
// convert them into the appropriate datatypes, allocate space for a result,
// hand off the actual business logic elsewhere, and then return the result.
//
// In some cases, like bpmul_jet, this can result in a little more work being
// done than strictly necessary. We could, e.g., check that a polynomial is
// zero and then shortcircuit calling bpmul by just returning zero. Instead,
// we allocate space for a polynomial of sufficient size without checking
// whether either is zero, and then bpmul does the zero check. While this is
// inefficient, it makes division of labor clear.

pub fn badd_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let a = slot(sam, 2, &space)?;
    let b = slot(sam, 3, &space)?;

    let a_belt = decode_belt(a, &space)?;
    let b_belt = decode_belt(b, &space)?;
    Ok(Atom::new(&mut context.stack, (a_belt + b_belt).into()).as_noun())
}

pub fn bsub_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let a = slot(sam, 2, &space)?;
    let b = slot(sam, 3, &space)?;

    let a_belt = decode_belt(a, &space)?;
    let b_belt = decode_belt(b, &space)?;

    Ok(Atom::new(&mut context.stack, (a_belt - b_belt).into()).as_noun())
}

pub fn bneg_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let a = slot(subject, 6, &space)?;
    let a_belt = decode_belt(a, &space)?;

    Ok(Atom::new(&mut context.stack, (-a_belt).into()).as_noun())
}

pub fn binv_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let x = slot(subject, 6, &space)?;
    let x_belt = decode_belt(x, &space)?;
    if x_belt.is_zero() {
        return Err(JetErr::Punt);
    }

    Ok(Atom::new(&mut context.stack, x_belt.inv().into()).as_noun())
}

pub fn bmul_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let a = slot(sam, 2, &space)?;
    let b = slot(sam, 3, &space)?;

    let a_belt = decode_belt(a, &space)?;
    let b_belt = decode_belt(b, &space)?;

    Ok(Atom::new(&mut context.stack, (a_belt * b_belt).into()).as_noun())
}

pub fn bdiv_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let a = slot(sam, 2, &space)?;
    let b = slot(sam, 3, &space)?;

    let a_belt = decode_belt(a, &space)?;
    let b_belt = decode_belt(b, &space)?;
    if b_belt.is_zero() {
        return Err(JetErr::Punt);
    }

    Ok(Atom::new(&mut context.stack, (a_belt / b_belt).into()).as_noun())
}

pub fn ordered_root_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let n = slot(subject, 6, &space)?;

    let n_belt = decode_belt(n, &space)?;
    let root = n_belt.ordered_root().map_err(|_| JetErr::Punt)?;
    let res_atom = Atom::new(&mut context.stack, root.into());
    Ok(res_atom.as_noun())
}

pub fn bpow_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let x = slot(sam, 2, &space)?;
    let n = slot(sam, 3, &space)?;

    let x_belt = decode_belt(x, &space)?;
    let n_belt = n
        .in_space(&space)
        .as_atom()
        .map_err(|_| JetErr::Punt)?
        .as_u64()
        .map_err(|_| JetErr::Punt)?;

    Ok(Atom::new(&mut context.stack, bpow(x_belt.as_u64(), n_belt)).as_noun())
}

pub fn rip_correct_jet(context: &mut Context, subject: Noun) -> Result {
    let space = context.stack.noun_space();
    let stack = &mut context.stack;
    let sam = slot(subject, 6, &space)?;
    let a_noun = slot(sam, 2, &space)?;
    let b_noun = slot(sam, 3, &space)?;

    let b = b_noun.in_space(&space).as_atom()?.atom();
    let (bloq, step) = bite(a_noun, &space)?;
    rip_correct(stack, bloq, step, b, &space)
}

pub fn rip_correct(
    stack: &mut NockStack,
    bloq: usize,
    step: usize,
    b: Atom,
    space: &NounSpace,
) -> Result {
    if b.is_direct() && b.in_space(space).as_u64()? == 0 {
        return Ok(T(stack, &[D(0), D(0)]));
    }
    rip(stack, bloq, step, b, space)
}

/// Wire nouns are attacker-supplied: an improper list terminator must be
/// an error, never a panic.
pub fn levy_based(a_noun: Noun, space: &NounSpace) -> std::result::Result<bool, JetErr> {
    let mut list = a_noun;
    loop {
        if unsafe { list.raw_equals(&D(0)) } {
            return Ok(true);
        }
        let cell = list.in_space(space).as_cell()?;
        let based_res = based(cell.head().noun(), space);
        if !based_res {
            return Ok(false);
        }

        list = cell.tail().noun();
    }
}

pub fn based_jet(_context: &mut Context, subject: Noun) -> Result {
    let space = _context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    if based(sam, &space) {
        Ok(YES)
    } else {
        Ok(NO)
    }
}

fn based(a_noun: Noun, space: &NounSpace) -> bool {
    let Ok(a_atom) = a_noun.in_space(space).as_atom() else {
        return false; // no atom
    };
    let Ok(a_u64) = a_atom.as_u64() else {
        return false; // no u64
    };

    a_u64 < PRIME
}

pub fn based_noun_jet(_context: &mut Context, subject: Noun) -> Result {
    let space = _context.stack.noun_space();
    let n = slot(subject, 6, &space)?;
    if based_noun(n, &space) {
        Ok(YES)
    } else {
        Ok(NO)
    }
}

const MAX_NOUN_LOGICAL_NODES: usize = 1 << 20;

pub fn based_noun(n: Noun, space: &NounSpace) -> bool {
    enum Task {
        Visit(Noun),
        Finish(usize),
    }

    // Compute the logical size with a post-order DAG walk. Reusing a cached
    // subtree count preserves the logical-tree result without revisiting the
    // subtree, while saturation makes oversized inputs fail closed.
    let mut sizes = std::collections::HashMap::<usize, usize>::new();
    let mut values = Vec::new();
    let mut work = vec![Task::Visit(n)];

    while let Some(task) = work.pop() {
        match task {
            Task::Visit(current) => {
                if current.is_atom() {
                    if !based(current, space) {
                        return false;
                    }
                    values.push(1);
                    continue;
                }

                let Ok(cell) = current.in_space(space).as_cell() else {
                    return false;
                };
                let key = unsafe { cell.raw_pointer() } as usize;
                if let Some(&size) = sizes.get(&key) {
                    values.push(size);
                    continue;
                }

                work.push(Task::Finish(key));
                work.push(Task::Visit(cell.tail().noun()));
                work.push(Task::Visit(cell.head().noun()));
            }
            Task::Finish(key) => {
                let Some(tail_size) = values.pop() else {
                    return false;
                };
                let Some(head_size) = values.pop() else {
                    return false;
                };
                let size = 1usize.saturating_add(head_size).saturating_add(tail_size);
                if size > MAX_NOUN_LOGICAL_NODES {
                    return false;
                }
                sizes.insert(key, size);
                values.push(size);
            }
        }
    }

    matches!(values.as_slice(), [_])
}

#[cfg(test)]
mod based_noun_tests {
    use nockvm::mem::NockStack;
    use nockvm::noun::{D, T};

    use super::based_noun;

    #[test]
    fn based_noun_bounds_logical_size_in_linear_time() {
        let start = std::time::Instant::now();
        let mut stack = NockStack::new(nockvm::mem::NOCK_STACK_SIZE_SMALL, 0);
        let mut noun = D(0);
        for _ in 0..60 {
            noun = T(&mut stack, &[noun, noun]);
        }
        let space = stack.noun_space();
        assert!(!based_noun(noun, &space));
        assert!(
            start.elapsed().as_secs() < 10,
            "logical-size accounting must be linear in physical nodes"
        );

        let mut stack = NockStack::new(nockvm::mem::NOCK_STACK_SIZE_SMALL, 0);
        let mut noun = D(0);
        for _ in 0..18 {
            noun = T(&mut stack, &[noun, noun]);
        }
        let space = stack.noun_space();
        assert!(based_noun(noun, &space));

        let mut stack = NockStack::new(nockvm::mem::NOCK_STACK_SIZE_SMALL, 0);
        let non_based = nockvm::noun::Atom::new(&mut stack, nockchain_math::belt::PRIME).as_noun();
        let shared = T(&mut stack, &[D(1), non_based]);
        let noun = T(&mut stack, &[shared, shared]);
        let space = stack.noun_space();
        assert!(!based_noun(noun, &space));
    }
}

#[cfg(test)]
mod levy_based_tests {
    use nockvm::mem::NockStack;
    use nockvm::noun::{D, T};

    use super::levy_based;

    /// Wire nouns are attacker-supplied: an improper list terminator must
    /// be an error, never a panic.
    #[test]
    fn levy_based_improper_list_returns_error() {
        let mut stack = NockStack::new(1 << 20, 0);
        let space = stack.noun_space();
        let improper = T(&mut stack, &[D(1), D(5)]);
        assert!(levy_based(improper, &space).is_err());
    }

    #[test]
    fn levy_based_proper_list_returns_ok() {
        let mut stack = NockStack::new(1 << 20, 0);
        let space = stack.noun_space();
        let proper = T(&mut stack, &[D(1), D(0)]);
        assert_eq!(levy_based(proper, &space).ok(), Some(true));
        let empty = D(0);
        assert_eq!(levy_based(empty, &space).ok(), Some(true));
    }
}

#[cfg(test)]
mod boundary_tests {
    use nockvm::jets::util::test::{assert_jet_err, init_context};
    use nockvm::noun::{IndirectAtom, DIRECT_MAX};

    use super::*;

    fn wide_two_64(stack: &mut NockStack) -> Noun {
        unsafe { IndirectAtom::new_raw(stack, 2, [0u64, 1u64].as_ptr()) }.as_noun()
    }

    fn as_belt_val(noun: Noun, space: &NounSpace) -> u64 {
        noun.in_space(space)
            .as_atom()
            .expect("atom")
            .as_u64()
            .expect("u64")
    }

    #[test]
    fn base_jets_punt_on_out_of_field_and_zero_divisors() {
        let c = &mut init_context();
        let bad_words = [
            Atom::new(&mut c.stack, PRIME).as_noun(),
            Atom::new(&mut c.stack, PRIME + 1).as_noun(),
            Atom::new(&mut c.stack, u64::MAX).as_noun(),
            wide_two_64(&mut c.stack),
            T(&mut c.stack, &[D(1), D(2)]),
        ];

        for bad in bad_words {
            for jet in [badd_jet, bsub_jet, bmul_jet, bdiv_jet] {
                let lhs_bad = T(&mut c.stack, &[bad, D(1)]);
                let rhs_bad = T(&mut c.stack, &[D(1), bad]);
                assert_jet_err(c, jet, lhs_bad, JetErr::Punt);
                assert_jet_err(c, jet, rhs_bad, JetErr::Punt);
            }
            for jet in [bneg_jet, binv_jet, ordered_root_jet] {
                assert_jet_err(c, jet, bad, JetErr::Punt);
            }
            let pow_bad_base = T(&mut c.stack, &[bad, D(2)]);
            assert_jet_err(c, bpow_jet, pow_bad_base, JetErr::Punt);
        }

        let two_64 = wide_two_64(&mut c.stack);
        let pow_bad_exp = T(&mut c.stack, &[D(2), two_64]);
        assert_jet_err(c, bpow_jet, pow_bad_exp, JetErr::Punt);

        assert_jet_err(c, binv_jet, D(0), JetErr::Punt);
        let div_zero = T(&mut c.stack, &[D(7), D(0)]);
        assert_jet_err(c, bdiv_jet, div_zero, JetErr::Punt);
        assert_jet_err(c, ordered_root_jet, D(0), JetErr::Punt);
        assert_jet_err(c, ordered_root_jet, D(3), JetErr::Punt);
    }

    #[test]
    fn base_jets_match_u128_modular_reference_across_boundaries() {
        let c = &mut init_context();
        let vals = [0u64, 1, 2, 7, DIRECT_MAX - 1, DIRECT_MAX, PRIME - 2, PRIME - 1];
        let p = PRIME_128;

        for &a in &vals {
            let a_noun = Atom::new(&mut c.stack, a).as_noun();
            let neg_subj = T(&mut c.stack, &[D(0), a_noun, D(0)]);
            let neg_noun = bneg_jet(c, neg_subj).expect("bneg valid");
            let space = c.stack.noun_space();
            let neg = as_belt_val(neg_noun, &space);
            assert!(neg < PRIME);
            assert_eq!(
                neg as u128,
                if a == 0 { 0 } else { p - (a as u128) },
                "bneg mismatch for {a}"
            );

            if a != 0 {
                let inv_subj = T(&mut c.stack, &[D(0), a_noun, D(0)]);
                let inv_noun = binv_jet(c, inv_subj).expect("binv nonzero");
                let space = c.stack.noun_space();
                let inv = as_belt_val(inv_noun, &space);
                assert!(inv < PRIME);
                assert_eq!(((a as u128) * (inv as u128)) % p, 1);
            }

            for &b in &vals {
                let b_noun = Atom::new(&mut c.stack, b).as_noun();
                let sam = T(&mut c.stack, &[a_noun, b_noun]);
                let subj = T(&mut c.stack, &[D(0), sam, D(0)]);

                let add_val = as_belt_val(badd_jet(c, subj).expect("badd"), &c.stack.noun_space());
                let sub_val = as_belt_val(bsub_jet(c, subj).expect("bsub"), &c.stack.noun_space());
                let mul_val = as_belt_val(bmul_jet(c, subj).expect("bmul"), &c.stack.noun_space());

                assert_eq!(add_val as u128, ((a as u128) + (b as u128)) % p);
                assert_eq!(sub_val as u128, ((a as u128) + p - (b as u128)) % p);
                assert_eq!(mul_val as u128, ((a as u128) * (b as u128)) % p);

                if b != 0 {
                    let div_val =
                        as_belt_val(bdiv_jet(c, subj).expect("bdiv"), &c.stack.noun_space());
                    assert_eq!(((div_val as u128) * (b as u128)) % p, a as u128);
                }
            }

            // bpow allows any u64 exponent, including >= PRIME.
            let exp_noun = Atom::new(&mut c.stack, PRIME).as_noun();
            let pow_sam = T(&mut c.stack, &[a_noun, exp_noun]);
            let pow_subj = T(&mut c.stack, &[D(0), pow_sam, D(0)]);
            let pow_val = as_belt_val(
                bpow_jet(c, pow_subj).expect("bpow u64 exponent"),
                &c.stack.noun_space(),
            );
            assert_eq!(pow_val, a, "Fermat's little theorem x^PRIME == x mod PRIME");
        }
    }
}
