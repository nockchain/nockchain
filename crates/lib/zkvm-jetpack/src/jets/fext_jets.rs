use nockvm::interpreter::Context;
use nockvm::jets::util::{slot, BAIL_EXIT};
use nockvm::jets::JetErr;
use nockvm::noun::{IndirectAtom, Noun, D, T};
use nockvm::site::{site_slam, Site};
use tracing::debug;

use crate::form::felt::*;
use crate::form::handle::new_handle_mut_felt;
use crate::form::noun_ext::NounMathExt;

pub fn zip_roll_jet(context: &mut Context, subject: Noun) -> Result<Noun, JetErr> {
    let space = context.stack.noun_space();
    let sample = slot(subject, 6, &space)?;
    let mut list_a = slot(sample, 2, &space)?;
    let mut list_b = slot(sample, 6, &space)?;
    let mut gate = slot(sample, 7, &space)?;
    let mut prod = slot(gate, 13, &space)?;

    let site = Site::new(context, &mut gate);
    loop {
        if let Ok(list_a_cell) = list_a.in_space(&space).as_cell() {
            if let Ok(list_b_cell) = list_b.in_space(&space).as_cell() {
                list_a = list_a_cell.tail().noun();
                list_b = list_b_cell.tail().noun();
                let left_sam = T(
                    &mut context.stack,
                    &[list_a_cell.head().noun(), list_b_cell.head().noun()],
                );
                let sam = T(&mut context.stack, &[left_sam, prod]);
                prod = site_slam(context, &site, sam)?;
            } else {
                debug!("list_a and list_b sizes unequal");
                return Err(BAIL_EXIT);
            }
        } else {
            if unsafe { !list_a.raw_equals(&D(0)) } {
                return Err(BAIL_EXIT);
            }
            if unsafe { !list_b.raw_equals(&D(0)) } {
                return Err(BAIL_EXIT);
            }
            return Ok(prod);
        }
    }
}

pub fn fadd_jet(context: &mut Context, subject: Noun) -> Result<Noun, JetErr> {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let a = slot(sam, 2, &space)?;
    let b = slot(sam, 3, &space)?;

    let (Ok(a_felt), Ok(b_felt)) = (a.as_felt(&space), b.as_felt(&space)) else {
        debug!("a or b not a felt");
        return Err(JetErr::Punt);
    };
    let (res_atom, res_felt): (IndirectAtom, &mut Felt) = new_handle_mut_felt(&mut context.stack);
    fadd(a_felt, b_felt, res_felt);
    Ok(res_atom.as_noun())
}

pub fn fsub_jet(context: &mut Context, subject: Noun) -> Result<Noun, JetErr> {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let a = slot(sam, 2, &space)?;
    let b = slot(sam, 3, &space)?;

    let (Ok(a_felt), Ok(b_felt)) = (a.as_felt(&space), b.as_felt(&space)) else {
        debug!("a or b not a felt");
        return Err(JetErr::Punt);
    };
    let (res_atom, res_felt): (IndirectAtom, &mut Felt) = new_handle_mut_felt(&mut context.stack);
    fsub(a_felt, b_felt, res_felt);
    Ok(res_atom.as_noun())
}

pub fn fneg_jet(context: &mut Context, subject: Noun) -> Result<Noun, JetErr> {
    let space = context.stack.noun_space();
    let a = slot(subject, 6, &space)?;

    let Ok(a_felt) = a.as_felt(&space) else {
        debug!("a not a felt");
        return Err(JetErr::Punt);
    };
    let (res_atom, res_felt): (IndirectAtom, &mut Felt) = new_handle_mut_felt(&mut context.stack);
    fneg(a_felt, res_felt);
    Ok(res_atom.as_noun())
}

pub fn fmul_jet(context: &mut Context, subject: Noun) -> Result<Noun, JetErr> {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let a = slot(sam, 2, &space)?;
    let b = slot(sam, 3, &space)?;

    let (Ok(a_felt), Ok(b_felt)) = (a.as_felt(&space), b.as_felt(&space)) else {
        debug!("a or b not a felt");
        return Err(JetErr::Punt);
    };
    let (res_atom, res_felt): (IndirectAtom, &mut Felt) = new_handle_mut_felt(&mut context.stack);
    fmul(a_felt, b_felt, res_felt);
    Ok(res_atom.as_noun())
}

pub fn finv_jet(context: &mut Context, subject: Noun) -> Result<Noun, JetErr> {
    let space = context.stack.noun_space();
    let a = slot(subject, 6, &space)?;

    let Ok(a_felt) = a.as_felt(&space) else {
        debug!("a is not a felt");
        return Err(JetErr::Punt);
    };
    if a_felt.is_zero() {
        return Err(JetErr::Punt);
    }
    let (res_atom, res_felt): (IndirectAtom, &mut Felt) = new_handle_mut_felt(&mut context.stack);
    finv(a_felt, res_felt);
    Ok(res_atom.as_noun())
}

pub fn fdiv_jet(context: &mut Context, subject: Noun) -> Result<Noun, JetErr> {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let a = slot(sam, 2, &space)?;
    let b = slot(sam, 3, &space)?;

    let (Ok(a_felt), Ok(b_felt)) = (a.as_felt(&space), b.as_felt(&space)) else {
        debug!("a or b not felts");
        return Err(JetErr::Punt);
    };
    if b_felt.is_zero() {
        return Err(JetErr::Punt);
    }
    let (res_atom, res_felt): (IndirectAtom, &mut Felt) = new_handle_mut_felt(&mut context.stack);
    fdiv(a_felt, b_felt, res_felt);
    Ok(res_atom.as_noun())
}

pub fn fpow_jet(context: &mut Context, subject: Noun) -> Result<Noun, JetErr> {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let x = slot(sam, 2, &space)?;
    let n = slot(sam, 3, &space)?;

    let (Ok(x_felt), Ok(n_atom)) = (x.as_felt(&space), n.in_space(&space).as_atom()) else {
        debug!("x not a felt or n not an atom");
        return Err(JetErr::Punt);
    };
    let n_64 = n_atom.as_u64().map_err(|_| JetErr::Punt)?;
    let (res_atom, res_felt): (IndirectAtom, &mut Felt) = new_handle_mut_felt(&mut context.stack);
    fpow(x_felt, n_64, res_felt);
    Ok(res_atom.as_noun())
}

#[cfg(test)]
mod tests {
    use nockchain_math::belt::{Belt, PRIME};
    use nockvm::jets::util::test::{assert_jet_err, init_context};
    use nockvm::mem::NockStack;
    use nockvm::noun::Atom;
    use noun_serde::NounEncode;

    use super::*;

    fn raw_felt_words(stack: &mut NockStack, words: &[u64]) -> Noun {
        unsafe { IndirectAtom::new_raw(stack, words.len(), words.as_ptr()) }.as_noun()
    }

    #[test]
    fn fext_jets_punt_on_malformed_felts_zero_divisors_and_wide_exponent() {
        let c = &mut init_context();
        let valid_one = Felt::one().to_noun(&mut c.stack);
        let zero_felt = Felt::zero().to_noun(&mut c.stack);

        let mut bad_felts = vec![
            D(0),
            D(1),
            T(&mut c.stack, &[D(1), D(2)]),
            raw_felt_words(&mut c.stack, &[1, 2, 1]),
            raw_felt_words(&mut c.stack, &[1, 2, 3, 0]),
            raw_felt_words(&mut c.stack, &[1, 2, 3, 2]),
            raw_felt_words(&mut c.stack, &[1, 2, 3, 1, 1]),
        ];
        for bad_word in [PRIME, PRIME + 1, u64::MAX] {
            for pos in 0..3 {
                let mut words = [1u64, 2, 3, 1];
                words[pos] = bad_word;
                bad_felts.push(raw_felt_words(&mut c.stack, &words));
            }
        }

        for bad in bad_felts {
            for jet in [fadd_jet, fsub_jet, fmul_jet, fdiv_jet] {
                let lhs_bad = T(&mut c.stack, &[bad, valid_one]);
                let rhs_bad = T(&mut c.stack, &[valid_one, bad]);
                assert_jet_err(c, jet, lhs_bad, JetErr::Punt);
                assert_jet_err(c, jet, rhs_bad, JetErr::Punt);
            }
            assert_jet_err(c, fneg_jet, bad, JetErr::Punt);
            assert_jet_err(c, finv_jet, bad, JetErr::Punt);
            let pow_bad_base = T(&mut c.stack, &[bad, D(2)]);
            assert_jet_err(c, fpow_jet, pow_bad_base, JetErr::Punt);
        }

        assert_jet_err(c, finv_jet, zero_felt, JetErr::Punt);
        let div_zero = T(&mut c.stack, &[valid_one, zero_felt]);
        assert_jet_err(c, fdiv_jet, div_zero, JetErr::Punt);

        let two_64 =
            unsafe { IndirectAtom::new_raw(&mut c.stack, 2, [0u64, 1u64].as_ptr()) }.as_noun();
        let pow_bad_exp = T(&mut c.stack, &[valid_one, two_64]);
        assert_jet_err(c, fpow_jet, pow_bad_exp, JetErr::Punt);
    }

    #[test]
    fn fext_jets_match_field_identities_and_canonical_encoding() {
        let c = &mut init_context();
        let a =
            Felt::new([Belt::new_const(PRIME - 1), Belt::new_const(7), Belt::new_const(PRIME - 2)]);
        let b = Felt::new([Belt::new_const(3), Belt::new_const(PRIME - 3), Belt::new_const(11)]);
        let a_noun = a.to_noun(&mut c.stack);
        let b_noun = b.to_noun(&mut c.stack);

        let sam = T(&mut c.stack, &[a_noun, b_noun]);
        let subj = T(&mut c.stack, &[D(0), sam, D(0)]);
        let inv_subj = T(&mut c.stack, &[D(0), a_noun, D(0)]);
        let neg_subj = T(&mut c.stack, &[D(0), a_noun, D(0)]);

        let sum = *fadd_jet(c, subj)
            .expect("fadd")
            .as_felt(&c.stack.noun_space())
            .expect("valid felt");
        let diff = *fsub_jet(c, subj)
            .expect("fsub")
            .as_felt(&c.stack.noun_space())
            .expect("valid felt");
        let neg = *fneg_jet(c, neg_subj)
            .expect("fneg")
            .as_felt(&c.stack.noun_space())
            .expect("valid felt");
        let prod = *fmul_jet(c, subj)
            .expect("fmul")
            .as_felt(&c.stack.noun_space())
            .expect("valid felt");
        let quot = *fdiv_jet(c, subj)
            .expect("fdiv")
            .as_felt(&c.stack.noun_space())
            .expect("valid felt");
        let inv = *finv_jet(c, inv_subj)
            .expect("finv")
            .as_felt(&c.stack.noun_space())
            .expect("valid felt");

        assert_eq!(sum, a + b);
        assert_eq!(diff, a - b);
        assert_eq!(a + neg, Felt::zero());
        assert_eq!(prod, a * b);
        assert_eq!(quot * b, a);
        assert_eq!(a * inv, Felt::one());

        let exp_noun = Atom::new(&mut c.stack, PRIME).as_noun();
        let pow_sam = T(&mut c.stack, &[a_noun, exp_noun]);
        let pow_subj = T(&mut c.stack, &[D(0), pow_sam, D(0)]);
        let pow_res = *fpow_jet(c, pow_subj)
            .expect("fpow u64 exponent")
            .as_felt(&c.stack.noun_space())
            .expect("valid felt");
        assert_eq!(pow_res, fpow_(&a, PRIME));
    }
}
