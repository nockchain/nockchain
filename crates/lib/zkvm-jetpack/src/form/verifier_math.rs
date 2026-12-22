use nockvm::jets::JetErr;
use num_traits::Pow;

use crate::form::belt::Belt;
use crate::form::felt::{fadd_, finv_, fmul_, fpow_, fscal_, fsub_, Felt};
use crate::form::math::prover::{PolyWithDegreeFudges, ProcessedDegrees};
use crate::form::poly::{BPolySlice, FPolySlice};
use crate::form::proof::{CountMap, MPMegaSlice, MPUltraSlice};

#[inline(always)]
pub fn bpeval_lift_(bpoly: &[Belt], x: &Felt) -> Felt {
    let mut res = Felt::zero();
    for coeff in bpoly.iter().rev() {
        res = fadd_(&Felt::lift(*coeff), &fmul_(&res, x));
    }
    res
}

#[inline]
fn felt_power(value: &Felt, exponent: u64) -> Felt {
    match exponent {
        1 => *value,
        2 => *value * *value,
        _ => fpow_(value, exponent),
    }
}

// Eight KiB, local to one polynomial and its fixed args/dependencies. The
// high byte of the Fibonacci hash selects a slot, never proves a match.
const PRODUCT_SLOTS: usize = 256;
const REUSE_THRESHOLD: usize = 1_024;

#[inline]
fn product_slot(key: u64) -> usize {
    (key.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> (u64::BITS - PRODUCT_SLOTS.ilog2())) as usize
}

#[inline(always)]
fn mpeval_mega_felt(
    mp_mega: &MPMegaSlice,
    args: &[Felt],
    chals: &[Belt],
    dyns: &[Belt],
    deps: &[Felt],
) -> Result<Felt, JetErr> {
    if mp_mega.iter().size_hint().0 >= REUSE_THRESHOLD {
        mpeval_mega_felt_inner::<true>(mp_mega, args, chals, dyns, deps)
    } else {
        mpeval_mega_felt_inner::<false>(mp_mega, args, chals, dyns, deps)
    }
}

#[inline]
fn mpeval_mega_felt_inner<const REUSE: bool>(
    mp_mega: &MPMegaSlice,
    args: &[Felt],
    chals: &[Belt],
    dyns: &[Belt],
    deps: &[Felt],
) -> Result<Felt, JetErr> {
    let terms = mp_mega.iter().map(|(key, coeff)| (key, [coeff]));
    let [sum] = eval_mega_terms::<REUSE, 1>(terms, args, chals, dyns, deps, [Felt::zero()])?;
    Ok(sum)
}

fn eval_mega_terms<'a, const REUSE: bool, const N: usize>(
    mut terms: impl Iterator<Item = (&'a [Belt], [Belt; N])>,
    args: &[Felt],
    chals: &[Belt],
    dyns: &[Belt],
    deps: &[Felt],
    mut acc: [Felt; N],
) -> Result<[Felt; N], JetErr> {
    use crate::form::proof::ConstraintMegaTyp::*;

    // Sorted terms can repeat the same extension factors far apart, with
    // different coefficients and intervening base-field factors.
    let mut products = [(0u64, Felt::zero()); PRODUCT_SLOTS];
    let mut cold_terms = 0;
    for (megas, coefficients) in terms.by_ref() {
        if coefficients.iter().all(|c| c.is_zero()) {
            continue;
        }
        if REUSE {
            cold_terms += 1;
        }
        // Keep the coefficient, challenges and dynamics in the base field.
        // The first extension factor initializes the product without a multiply.
        let mut scalars = coefficients;
        let mut product: Option<Felt> = None;
        let mut key = 0u64;
        for encoded in megas {
            let mega = crate::form::proof::Mega::try_from(encoded).map_err(|_| JetErr::Punt)?;
            let exp = mega.exp as usize;
            // Even a zeroth power must validate its index.
            match mega.typ {
                CON => continue,
                RND | DYN => {
                    let inputs = if mega.typ == RND { chals } else { dyns };
                    let value = *inputs.get(mega.idx).ok_or(JetErr::Punt)?;
                    let power = match exp {
                        0 => continue,
                        1 => value,
                        2 => value * value,
                        _ => value.pow(exp),
                    };
                    for scalar in &mut scalars {
                        *scalar = if scalar.is_one() {
                            power
                        } else {
                            *scalar * power
                        };
                    }
                }
                VAR | COM => {
                    let inputs = if mega.typ == VAR { args } else { deps };
                    let value = inputs.get(mega.idx).ok_or(JetErr::Punt)?;
                    if exp == 0 {
                        continue;
                    }
                    // Pack up to four complete, nonzero VAR/COM encodings in
                    // order. A wide word or a fifth factor disables reuse for
                    // the rest of this term; never truncate to a suffix.
                    let slot =
                        if REUSE && key <= u64::MAX >> 16 && encoded.as_u64() <= u16::MAX as u64 {
                            key = (key << 16) | encoded.as_u64();
                            let slot = &mut products[product_slot(key)];
                            if slot.0 == key {
                                // A first power alone saves no field multiply.
                                if product.is_some() || exp > 1 {
                                    cold_terms = 0;
                                }
                                product = Some(slot.1);
                                continue;
                            }
                            Some(slot)
                        } else {
                            key = u64::MAX;
                            None
                        };
                    let power = felt_power(value, exp as u64);
                    let next = product.map_or(power, |prior| prior * power);
                    product = Some(next);
                    if let Some(slot) = slot {
                        *slot = (key, next);
                    }
                }
            }
        }
        for i in 0..N {
            if N > 1 && coefficients[i].is_zero() {
                continue;
            }
            let scalar = scalars[i];
            let term = match product {
                Some(value) if scalar.is_one() => value,
                Some(value) => fscal_(&scalar, &value),
                None => Felt::lift(scalar),
            };
            acc[i] = acc[i] + term;
        }
        // Stop probing after a sustained run without useful reuse. Carry
        // the running sum into the ordinary loop, not a separate suffix sum.
        if REUSE && cold_terms == 128 {
            return eval_mega_terms::<false, N>(terms, args, chals, dyns, deps, acc);
        }
    }
    Ok(acc)
}

// The three extra constraints share a long sorted prefix of monomials, not
// their coefficients. Decode each common key once with the same inputs and
// no dependencies. At the first difference resume each independent sum at
// that exact row, including the mismatching key.
fn eval_shared_megas(
    group: &[PolyWithDegreeFudges<'_>; 3],
    args: &[Felt],
    chals: &[Belt],
    dyns: &[Belt],
) -> Result<Option<[Felt; 3]>, JetErr> {
    let [Some(a), Some(b), Some(c)] = group.each_ref().map(|constraint| match constraint.poly {
        MPUltraSlice::Mega(map)
            if constraint.degrees.len() == 1 && map.iter().size_hint().0 >= REUSE_THRESHOLD =>
        {
            Some(map)
        }
        _ => None,
    }) else {
        return Ok(None);
    };
    let same = |x: &[Belt], y: &[Belt]| std::ptr::eq(x, y) || x == y;
    let mut consumed = 0;
    let common =
        a.iter()
            .zip(b.iter())
            .zip(c.iter())
            .map_while(|(((key, x), (second, y)), (third, z))| {
                if !same(key, second) || !same(key, third) {
                    return None;
                }
                consumed += 1;
                Some((key, [x, y, z]))
            });
    let mut sums = eval_mega_terms::<true, 3>(common, args, chals, dyns, &[], [Felt::zero(); 3])?;
    for (sum, map) in sums.iter_mut().zip([a, b, c]) {
        let rest = map.iter().skip(consumed).map(|(key, coeff)| (key, [coeff]));
        let [value] = eval_mega_terms::<true, 1>(rest, args, chals, dyns, &[], [*sum])?;
        *sum = value;
    }
    Ok(Some(sums))
}

#[allow(clippy::too_many_arguments)]
pub fn eval_composition_poly_with_degrees(
    trace_evaluations: &FPolySlice<'_>,
    heights: &[u64],
    processed_degrees: &ProcessedDegrees<'_>,
    counts_map: &CountMap,
    dyn_list: &[BPolySlice<'_>],
    weights_map: &[&[Belt]],
    challenges: &BPolySlice<'_>,
    deep_challenge: &Felt,
    table_full_widths: &[u64],
    is_extra: bool,
) -> Result<Felt, JetErr> {
    let boundary_zerofier = finv_(&fsub_(deep_challenge, &Felt::one()));

    let mut acc = Felt::zero();
    let mut eval_offset = 0usize;

    if heights.len() != table_full_widths.len() {
        return Err(JetErr::Punt);
    }
    for (i, (&height, &declared_width)) in heights.iter().zip(table_full_widths).enumerate() {
        let width = usize::try_from(declared_width).map_err(|_| JetErr::Punt)?;
        let omicron = Felt::lift(
            Belt::try_from(height)
                .map_err(|_| JetErr::Punt)?
                .ordered_root()?,
        );
        let last_row = fsub_(deep_challenge, &finv_(&omicron));
        let terminal_zerofier = finv_(&last_row);

        let weights = weights_map.get(i).ok_or(JetErr::Punt)?;
        let constraints = processed_degrees.constraints.get(&i).ok_or(JetErr::Punt)?;
        let counts = counts_map.0.get(&i).ok_or(JetErr::Punt)?;
        let dyns = dyn_list.get(i).ok_or(JetErr::Punt)?;

        let row_zerofier = finv_(&fsub_(&fpow_(deep_challenge, height), &Felt::one()));

        let transition_zerofier = fmul_(&last_row, &row_zerofier);

        let two_width = width.checked_mul(2).ok_or(JetErr::Punt)?;
        let eval_end = eval_offset.checked_add(two_width).ok_or(JetErr::Punt)?;
        let current_evals = trace_evaluations
            .0
            .get(eval_offset..eval_end)
            .ok_or(JetErr::Punt)?;
        eval_offset = eval_end;
        let boundary_weights = weights
            .get(0..counts.boundary.checked_mul(2).ok_or(JetErr::Punt)?)
            .ok_or(JetErr::Punt)?;
        let boundary_eval = evaluate_constraints(
            &constraints.boundary, dyns, current_evals, boundary_weights, challenges.0,
            &processed_degrees.fri_degree_bound, deep_challenge,
        )?;
        acc = fadd_(&acc, &fmul_(&boundary_zerofier, &boundary_eval));

        let row_start = counts.boundary.checked_mul(2).ok_or(JetErr::Punt)?;
        let row_end = row_start
            .checked_add(counts.row.checked_mul(2).ok_or(JetErr::Punt)?)
            .ok_or(JetErr::Punt)?;
        let row_weights = weights.get(row_start..row_end).ok_or(JetErr::Punt)?;
        let row_eval = evaluate_constraints(
            &constraints.row, dyns, current_evals, row_weights, challenges.0,
            &processed_degrees.fri_degree_bound, deep_challenge,
        )?;
        acc = fadd_(&acc, &fmul_(&row_zerofier, &row_eval));

        let trans_start = row_end;
        let trans_end = trans_start
            .checked_add(counts.transition.checked_mul(2).ok_or(JetErr::Punt)?)
            .ok_or(JetErr::Punt)?;
        let trans_weights = weights.get(trans_start..trans_end).ok_or(JetErr::Punt)?;
        let trans_eval = evaluate_constraints(
            &constraints.transition, dyns, current_evals, trans_weights, challenges.0,
            &processed_degrees.fri_degree_bound, deep_challenge,
        )?;
        acc = fadd_(&acc, &fmul_(&transition_zerofier, &trans_eval));

        let term_start = trans_end;
        let term_end = term_start
            .checked_add(counts.terminal.checked_mul(2).ok_or(JetErr::Punt)?)
            .ok_or(JetErr::Punt)?;
        let term_weights = weights.get(term_start..term_end).ok_or(JetErr::Punt)?;
        let term_eval = evaluate_constraints(
            &constraints.terminal, dyns, current_evals, term_weights, challenges.0,
            &processed_degrees.fri_degree_bound, deep_challenge,
        )?;
        acc = fadd_(&acc, &fmul_(&terminal_zerofier, &term_eval));

        if is_extra {
            let extra_weights = weights.get(term_end..).ok_or(JetErr::Punt)?;
            let extra_eval = evaluate_constraints(
                &constraints.extra, dyns, current_evals, extra_weights, challenges.0,
                &processed_degrees.fri_degree_bound, deep_challenge,
            )?;
            acc = fadd_(&acc, &fmul_(&row_zerofier, &extra_eval));
        }
    }

    Ok(acc)
}

fn evaluate_constraints(
    mut constraints: &[PolyWithDegreeFudges<'_>],
    dyns: &BPolySlice<'_>,
    evals: &[Felt],
    weights: &[Belt],
    challenges: &[Belt],
    fri_degree_bound: &u64,
    deep_challenge: &Felt,
) -> Result<Felt, JetErr> {
    let mut acc = Felt::zero();
    let mut idx = 0;
    let mut previous_power = None;

    let mut accumulate = |deg: u64, eval: Felt| -> Result<(), JetErr> {
        let alpha = *weights.get(2 * idx).ok_or(JetErr::Punt)?;
        let beta = *weights.get(2 * idx + 1).ok_or(JetErr::Punt)?;

        let degree_factor = match previous_power {
            Some((previous, factor)) if previous == deg => factor,
            _ => {
                let factor = felt_power(
                    deep_challenge,
                    fri_degree_bound.checked_sub(deg).ok_or(JetErr::Punt)?,
                );
                previous_power = Some((deg, factor));
                factor
            }
        };
        let mut weight_factor = fscal_(&alpha, &degree_factor);
        weight_factor[0] = beta + weight_factor[0];

        acc = fadd_(&acc, &fmul_(&eval, &weight_factor));
        idx += 1;
        Ok(())
    };

    while let Some((constraint, rest)) = constraints.split_first() {
        if let Some((group, tail)) = constraints.split_first_chunk::<3>() {
            if let Some(values) = eval_shared_megas(group, evals, challenges, dyns.0)? {
                for (item, value) in group.iter().zip(values) {
                    accumulate(item.degrees[0], value)?;
                }
                constraints = tail;
                continue;
            }
        }
        let evaled = mpeval_ultra_felt(constraint.poly, evals, challenges, dyns.0)?;
        for (&deg, eval) in constraint.degrees.iter().zip(evaled) {
            accumulate(deg, eval)?;
        }
        constraints = rest;
    }

    Ok(acc)
}

pub fn mpeval_ultra_felt(
    mp: &MPUltraSlice,
    args: &[Felt],
    chals: &[Belt],
    dyns: &[Belt],
) -> Result<Vec<Felt>, JetErr> {
    match mp {
        MPUltraSlice::Mega(mp_mega) => Ok(vec![mpeval_mega_felt(mp_mega, args, chals, dyns, &[])?]),
        MPUltraSlice::Comp(mp_comp) => {
            let mut deps = Vec::with_capacity(mp_comp.dep.len());
            for dep in &mp_comp.dep {
                deps.push(mpeval_mega_felt(dep, args, chals, dyns, &[])?);
            }

            mp_comp
                .com
                .iter()
                .map(|com| mpeval_mega_felt(com, args, chals, dyns, &deps))
                .collect()
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub fn evaluate_deep(
    trace_evaluations: &FPolySlice<'_>,
    comp_evaluations: &FPolySlice<'_>,
    trace_elems: &[Belt],
    comp_elems: &[Belt],
    num_comp_pieces: u64,
    weights: &FPolySlice<'_>,
    heights: &[u64],
    full_widths: &[u64],
    omega: &Felt,
    index: u64,
    deep_challenge: &Felt,
    new_comp_eval: &Felt,
) -> Result<Felt, JetErr> {
    let g = Felt::lift(Belt::new_const(7));
    let omega_pow = fmul_(&fpow_(omega, index), &g);

    let mut acc = Felt::zero();
    let mut num = 0usize;
    let mut total_full_width = 0usize;

    if heights.len() != full_widths.len() {
        return Err(JetErr::Punt);
    }
    for (&height, &declared_width) in heights.iter().zip(full_widths) {
        let full_width = usize::try_from(declared_width).map_err(|_| JetErr::Punt)?;
        let omicron = Felt::lift(
            Belt::try_from(height)
                .map_err(|_| JetErr::Punt)?
                .ordered_root()?,
        );

        let end = total_full_width
            .checked_add(full_width)
            .filter(|end| *end <= trace_elems.len())
            .ok_or(JetErr::Punt)?;
        let current_trace_elems = &trace_elems[total_full_width..end];

        let denom = fsub_(&omega_pow, deep_challenge);
        (acc, num) = process_belt(
            current_trace_elems, trace_evaluations.0, weights.0, full_width, num, &denom, &acc,
        )?;

        let denom = fsub_(&omega_pow, &fmul_(deep_challenge, &omicron));
        (acc, num) = process_belt(
            current_trace_elems, trace_evaluations.0, weights.0, full_width, num, &denom, &acc,
        )?;

        total_full_width = end;
    }

    total_full_width = 0;
    for (&height, &declared_width) in heights.iter().zip(full_widths) {
        let full_width = usize::try_from(declared_width).map_err(|_| JetErr::Punt)?;
        let omicron = Felt::lift(
            Belt::try_from(height)
                .map_err(|_| JetErr::Punt)?
                .ordered_root()?,
        );

        let end = total_full_width
            .checked_add(full_width)
            .filter(|end| *end <= trace_elems.len())
            .ok_or(JetErr::Punt)?;
        let current_trace_elems = &trace_elems[total_full_width..end];

        let denom = fsub_(&omega_pow, new_comp_eval);
        (acc, num) = process_belt(
            current_trace_elems, trace_evaluations.0, weights.0, full_width, num, &denom, &acc,
        )?;

        let denom = fsub_(&omega_pow, &fmul_(new_comp_eval, &omicron));
        (acc, num) = process_belt(
            current_trace_elems, trace_evaluations.0, weights.0, full_width, num, &denom, &acc,
        )?;

        total_full_width = end;
    }

    let denom = fsub_(&omega_pow, &fpow_(deep_challenge, num_comp_pieces));

    let comp_width = usize::try_from(num_comp_pieces).map_err(|_| JetErr::Punt)?;
    if comp_elems.len() < comp_width {
        return Err(JetErr::Punt);
    }
    let comp_weights = weights.0.get(num..).ok_or(JetErr::Punt)?;
    (acc, _) = process_belt(
        comp_elems, comp_evaluations.0, comp_weights, comp_width, 0, &denom, &acc,
    )?;

    Ok(acc)
}

/// Evaluate the V3 random batch that enforces each trace column's declared
/// per-table degree. For a table of height `h` and global height `H`, an honest
/// column has `deg(T) < h`, hence `deg(X^(H-h) * T) < H`. A zerofier shift
/// `T + c(X^h - 1)` reaches degree `H` and fails the existing strict FRI bound,
/// except with the extension-field probability of a random leading-term
/// cancellation.
pub fn evaluate_trace_degree_normalization(
    trace_elems: &[Belt],
    weights: &[Felt],
    heights: &[u64],
    full_widths: &[u64],
    x: &Felt,
) -> Option<Felt> {
    if heights.len() != full_widths.len() {
        return None;
    }
    let max_height = heights.iter().copied().max()?;
    let expected_cols = full_widths.iter().try_fold(0usize, |acc, width| {
        acc.checked_add(usize::try_from(*width).ok()?)
    })?;
    if trace_elems.len() != expected_cols || weights.len() != expected_cols {
        return None;
    }

    let mut acc = Felt::zero();
    let mut offset = 0usize;
    for (&height, &width) in heights.iter().zip(full_widths) {
        let width = usize::try_from(width).ok()?;
        let end = offset.checked_add(width)?;
        let degree_factor = fpow_(x, max_height.checked_sub(height)?);
        for (elem, weight) in trace_elems[offset..end].iter().zip(&weights[offset..end]) {
            let term = fmul_(weight, &fmul_(&degree_factor, &Felt::lift(*elem)));
            acc = fadd_(&acc, &term);
        }
        offset = end;
    }
    Some(acc)
}
fn process_belt(
    elems: &[Belt],
    evals: &[Felt],
    weights: &[Felt],
    width: usize,
    start_num: usize,
    denom: &Felt,
    acc_start: &Felt,
) -> Result<(Felt, usize), JetErr> {
    if elems.len() < width {
        return Err(JetErr::Punt);
    }

    let mut acc = *acc_start;
    let mut numerator = Felt::zero();
    let mut num = start_num;
    let denom_inv = finv_(denom);

    for elem in &elems[..width] {
        let eval = evals.get(num).ok_or(JetErr::Punt)?;
        let weight = weights.get(num).ok_or(JetErr::Punt)?;
        let diff = Felt::lift(*elem) - *eval;
        numerator = numerator + diff * *weight;

        num += 1;
    }

    if !numerator.is_zero() {
        acc = acc + numerator * denom_inv;
    }
    Ok((acc, num))
}

#[cfg(test)]
mod tests {
    use nockchain_math::fpoly::{fpdiv_, fpeval};

    use super::*;
    use crate::form::poly::{Poly, PolyVec};
    use crate::form::proof::{ConstraintMegaTyp, MPMega};

    fn term(typ: ConstraintMegaTyp, idx: u64, exp: u64) -> Belt {
        Belt::try_from((exp << 13) | (idx << 3) | typ as u64).expect("encoded term must be based")
    }

    fn assert_punt<T>(result: Result<T, JetErr>) {
        assert!(matches!(result, Err(JetErr::Punt)));
    }

    fn check_mega_products(coeff: Belt, arg: Felt, chal: Belt, dynamic: Belt, dep: Felt) {
        use ConstraintMegaTyp::*;

        for exp in [0, 1, 2, 3, 17, ((crate::form::belt::PRIME - 1) >> 13) - 1] {
            let factors = [
                (term(VAR, 0, exp), arg, exp),
                (term(RND, 0, exp), Felt::lift(chal), exp),
                (term(DYN, 0, exp), Felt::lift(dynamic), exp),
                (term(COM, 0, exp), dep, exp),
                (term(CON, 1023, 5), Felt::one(), 0),
                (term(VAR, 0, 1), arg, 1),
                (term(DYN, 0, 3), Felt::lift(dynamic), 3),
            ];
            for inputs in [
                &factors[..0],
                &factors[..1],
                &factors[1..2],
                &factors[2..3],
                &factors[3..4],
                &factors[..],
            ] {
                let key = PolyVec(inputs.iter().map(|&(encoded, _, _)| encoded).collect());
                let poly = MPMega([(key, coeff)].into());
                let actual =
                    mpeval_mega_felt(&poly.to_slice(), &[arg], &[chal], &[dynamic], &[dep])
                        .expect("valid monomial");
                // Original evaluation: lift all factors, exponentiate and multiply in order.
                let product = inputs.iter().fold(Felt::one(), |p, &(_, value, power)| {
                    p * value.pow(power as usize)
                });
                assert_eq!(actual, Felt::lift(coeff) * product, "inputs: {inputs:?}");
            }
        }
    }

    #[test]
    fn mixed_products_match_lifted_powers() {
        use crate::form::belt::PRIME;

        for coeff in [Belt::one(), Belt::new_const(7), Belt::new_const(PRIME - 1)] {
            check_mega_products(
                coeff,
                Felt::new([Belt::new_const(2), Belt::new_const(3), Belt::new_const(5)]),
                Belt::new_const(PRIME - 2),
                Belt::new_const(11),
                Felt::new([Belt::new_const(13), Belt::new_const(17), Belt::new_const(19)]),
            );
            check_mega_products(
                coeff,
                Felt::zero(),
                Belt::new_const(0),
                Belt::new_const(0),
                Felt::zero(),
            );
        }
    }

    #[test]
    fn mpeval_mega_felt_prefix_matches_uncached_terms() {
        use ConstraintMegaTyp::*;

        let x = term(VAR, 0, 1);
        let y = term(VAR, 1, 1);
        let z = term(VAR, 2, 1);
        let c = term(COM, 0, 1);
        let r = term(RND, 0, 1);
        let d = term(DYN, 0, 1);
        let mut poly = MPMega(
            [
                (PolyVec(vec![x; 9]), Belt::new_const(1)),
                (PolyVec(vec![x; 10]), Belt::new_const(2)),
                (PolyVec(vec![x, x, c]), Belt::new_const(3)),
                (PolyVec(vec![x, r]), Belt::new_const(5)),
                (PolyVec(vec![x, r, x, c]), Belt::new_const(7)),
                (PolyVec(vec![x, d, x, c]), Belt::new_const(11)),
                // Change the middle factor but keep the same suffix.
                (PolyVec(vec![x, c, c]), Belt::new_const(13)),
                (PolyVec(vec![x, y, c]), Belt::new_const(17)),
                (PolyVec(vec![x, term(VAR, 1, 2), c]), Belt::new_const(19)),
                (PolyVec(vec![x, term(VAR, 2, 2), c]), Belt::new_const(21)),
                (PolyVec(vec![z]), Belt::new_const(23)),
                (PolyVec(vec![z, y]), Belt::new_const(29)),
            ]
            .into(),
        );
        let evaluate = |poly: &MPMega, value: Felt| {
            let terms = poly.to_slice();
            let args = [
                value,
                Felt::from([Belt::new_const(7), Belt::new_const(11), Belt::new_const(13)]),
                Felt::zero(),
            ];
            let deps =
                [Felt::from([Belt::new_const(17), Belt::new_const(19), Belt::new_const(23)])];
            let (chals, dyns) = ([Belt::new_const(31)], [Belt::new_const(37)]);
            (
                mpeval_mega_felt_inner::<true>(&terms, &args, &chals, &dyns, &deps),
                mpeval_mega_felt_inner::<false>(&terms, &args, &chals, &dyns, &deps),
            )
        };
        let x_value = Felt::from([Belt::new_const(2), Belt::new_const(3), Belt::new_const(5)]);
        for value in [
            x_value,
            Felt::from([
                Belt::new_const(crate::form::belt::PRIME - 1),
                Belt::new_const(crate::form::belt::PRIME - 2),
                Belt::new_const(5),
            ]),
        ] {
            let (cached, plain) = evaluate(&poly, value);
            assert_eq!(cached.expect("cached sum"), plain.expect("uncached sum"));
        }

        // Reusing a zero product must not hide an invalid zeroth power.
        poly.0
            .insert(PolyVec(vec![z, y, term(COM, 1, 0)]), Belt::new_const(1));
        let (cached, plain) = evaluate(&poly, x_value);
        assert_punt(cached);
        assert_punt(plain);
    }

    #[test]
    fn cold_product_run_keeps_the_sum_and_validates_the_suffix() {
        use ConstraintMegaTyp::*;

        let x = term(VAR, 0, 1);
        let mut poly = MPMega(
            (0..1024)
                .map(|i| {
                    (
                        PolyVec(vec![x, term(VAR, i, 1)]),
                        Belt::try_from(i + 1).expect("based"),
                    )
                })
                .collect(),
        );
        let args: Vec<_> = (0u64..1024)
            .map(|i| {
                Felt::from([
                    Belt::try_from(i + 1).expect("based"),
                    Belt::new_const(3),
                    Belt::new_const(5),
                ])
            })
            .collect();
        let terms = poly.to_slice();
        assert_eq!(
            mpeval_mega_felt(&terms, &args, &[], &[], &[]).expect("adaptive evaluation"),
            mpeval_mega_felt_inner::<false>(&terms, &args, &[], &[], &[]).expect("uncached sum")
        );
        poly.0.insert(
            PolyVec(vec![x, term(VAR, 1023, 1), term(COM, 0, 0)]),
            Belt::new_const(1),
        );
        assert_punt(mpeval_mega_felt(&poly.to_slice(), &args, &[], &[], &[]));
    }

    #[test]
    fn consecutive_maps_use_current_dependencies_for_identical_products() {
        use ConstraintMegaTyp::*;

        let x = term(VAR, 0, 1);
        let c = term(COM, 0, 1);
        let poly = MPMega(
            (0..1024)
                .map(|i| (PolyVec(vec![x, c, term(CON, i, 0)]), Belt::one()))
                .collect(),
        );
        let args = [Felt::from([Belt::new_const(2), Belt::new_const(3), Belt::new_const(5)])];
        for dep in [
            Felt::zero(),
            Felt::from([Belt::new_const(7), Belt::new_const(11), Belt::new_const(13)]),
            Felt::one(),
        ] {
            let terms = poly.to_slice();
            let sum = mpeval_mega_felt(&terms, &args, &[], &[], &[dep]).expect("valid dependency");
            assert_eq!(sum, fscal_(&Belt::new_const(1024), &(args[0] * dep)));
        }
        assert_punt(mpeval_mega_felt(&poly.to_slice(), &args, &[], &[], &[]));
    }

    #[test]
    fn extension_products_require_exact_keys_even_after_a_collision() {
        use ConstraintMegaTyp::*;

        let x = term(VAR, 0, 1);
        let mut seen = [None; PRODUCT_SLOTS];
        let (a, b) = (1..=1023)
            .find_map(|idx| {
                let factor = term(VAR, idx, 1);
                let slot = product_slot((x.as_u64() << 16) | factor.as_u64());
                if slot == product_slot(x.as_u64()) {
                    return None;
                }
                seen[slot].replace(factor).map(|prev| (prev, factor))
            })
            .expect("more distinct products than slots");
        let r = term(RND, 0, 1);
        let d = term(DYN, 0, 2);
        let c = term(COM, 0, 1);
        let poly = MPMega(
            [
                (PolyVec(vec![x, a]), Belt::new_const(3)),
                (PolyVec(vec![x, b]), Belt::new_const(5)),
                (PolyVec(vec![x, b, r]), Belt::new_const(7)),
                (PolyVec(vec![d, x, r, b]), Belt::new_const(11)),
                (PolyVec(vec![r, c, b, d]), Belt::new_const(13)),
                // Dropping a high bit or a leading factor would alias a shorter key.
                (
                    PolyVec(vec![
                        x,
                        Belt::try_from(b.as_u64() | (1 << 16)).expect("based"),
                        c,
                    ]),
                    Belt::new_const(17),
                ),
                (PolyVec(vec![a, x, b, x, b]), Belt::new_const(19)),
                (PolyVec(vec![x, b, x, b]), Belt::new_const(23)),
                (PolyVec(vec![x, b, Belt::new_const(7)]), Belt::zero()),
            ]
            .into(),
        );
        let terms = poly.to_slice();
        let mut args: Vec<_> = (0u64..1024)
            .map(|i| {
                Felt::from([
                    Belt::try_from(i + 1).expect("based"),
                    Belt::new_const(2),
                    Belt::new_const(3),
                ])
            })
            .collect();
        for first in [
            Felt::from([Belt::new_const(5), Belt::new_const(7), Belt::new_const(11)]),
            Felt::zero(),
            Felt::from([
                Belt::new_const(crate::form::belt::PRIME - 1),
                Belt::new_const(crate::form::belt::PRIME - 2),
                Belt::new_const(1),
            ]),
        ] {
            args[0] = first;
            let deps =
                [Felt::from([Belt::new_const(17), Belt::new_const(19), Belt::new_const(23)])];
            let (chals, dyns) = ([Belt::new_const(29)], [Belt::new_const(31)]);
            assert_eq!(
                mpeval_mega_felt_inner::<true>(&terms, &args, &chals, &dyns, &deps)
                    .expect("cached sum"),
                mpeval_mega_felt_inner::<false>(&terms, &args, &chals, &dyns, &deps)
                    .expect("uncached sum")
            );
        }
    }

    #[test]
    fn zero_coefficient_skips_decoding_but_zero_factors_still_validate_indices() {
        use ConstraintMegaTyp::*;

        let zero = MPMega([(PolyVec(vec![Belt::new_const(7)]), Belt::zero())].into());
        assert_eq!(
            mpeval_mega_felt(&zero.to_slice(), &[], &[], &[], &[]).expect("zero coefficient"),
            Felt::zero()
        );
        for bad in [
            Belt::new_const(7),
            term(VAR, 1, 0),
            term(RND, 0, 0),
            term(DYN, 0, 0),
            term(COM, 0, 0),
        ] {
            let key = PolyVec(vec![term(VAR, 0, 1), bad]);
            let poly = MPMega([(key, Belt::one())].into());
            assert_punt(mpeval_mega_felt(
                &poly.to_slice(),
                &[Felt::zero()],
                &[],
                &[],
                &[],
            ));
        }
    }

    #[test]
    fn shared_megas_validate_active_lanes_and_resume_at_the_first_difference() {
        use ConstraintMegaTyp::*;

        let x = term(VAR, 0, 1);
        let r = term(RND, 0, 2);
        let mut maps = [0, 1, 2].map(|lane| {
            MPMega(
                (0..1024)
                    .map(|i| {
                        let key = PolyVec(vec![x, r, term(CON, i, 1)]);
                        let coeff = if i % 3 == lane { 0 } else { i + lane + 1 };
                        (key, Belt::try_from(coeff).expect("based"))
                    })
                    .collect(),
            )
        });
        let args = [
            Felt::from([Belt::new_const(2), Belt::new_const(3), Belt::new_const(5)]),
            Felt::from([Belt::new_const(7), Belt::new_const(11), Belt::new_const(13)]),
        ];
        let evaluate = |maps: &[MPMega; 3]| {
            let polys = maps.each_ref().map(|m| MPUltraSlice::Mega(m.to_slice()));
            let group = std::array::from_fn(|i| PolyWithDegreeFudges {
                poly: &polys[i],
                degrees: vec![i as u64],
            });
            eval_shared_megas(&group, &args, &[Belt::new_const(17)], &[])
        };
        let check = |maps: &[MPMega; 3]| {
            let expected = maps.each_ref().map(|map| {
                mpeval_mega_felt_inner::<false>(
                    &map.to_slice(),
                    &args,
                    &[Belt::new_const(17)],
                    &[],
                    &[],
                )
                .expect("independent evaluation")
            });
            assert_eq!(evaluate(maps).expect("valid group"), Some(expected));
        };
        // An invalid term with only zero coefficients is never decoded.
        for map in &mut maps {
            map.0
                .insert(PolyVec(vec![Belt::new_const(7)]), Belt::zero());
        }
        check(&maps);
        maps[2]
            .0
            .insert(PolyVec(vec![Belt::new_const(7)]), Belt::one());
        assert_punt(evaluate(&maps));
        maps[2]
            .0
            .insert(PolyVec(vec![Belt::new_const(7)]), Belt::zero());
        maps[1].0.insert(
            PolyVec(vec![x, r, term(CON, 511, 1), x]),
            Belt::new_const(3),
        );
        maps[2]
            .0
            .insert(PolyVec(vec![term(VAR, 1, 1)]), Belt::new_const(19));
        check(&maps);
        maps[2]
            .0
            .insert(PolyVec(vec![term(VAR, 2, 0)]), Belt::new_const(1));
        assert_punt(evaluate(&maps));
    }

    fn check_belt_sum(elem: Belt, eval: Felt, weight: Felt) {
        let elems = [Belt::new_const(13), elem, Belt::new_const(19)];
        let evals = [
            Felt::zero(),
            Felt::new([Belt::new_const(1), Belt::new_const(2), Belt::new_const(3)]),
            eval,
            Felt::one(),
        ];
        let weights = [
            Felt::one(),
            Felt::new([Belt::new_const(5), Belt::new_const(7), Belt::new_const(11)]),
            weight,
            Felt::new([Belt::new_const(2), Belt::new_const(0), Belt::new_const(1)]),
        ];
        let start = Felt::new([Belt::new_const(29), Belt::new_const(31), Belt::new_const(37)]);
        for denom in [
            Felt::zero(),
            Felt::one(),
            Felt::new([Belt::new_const(41), Belt::new_const(43), Belt::new_const(47)]),
        ] {
            let inv = finv_(&denom);
            for width in [0, 1, 3] {
                let mut expected = start;
                let mut next = 1;
                for &elem in elems.iter().take(width) {
                    let diff = Felt::lift(elem) - evals[next];
                    expected = expected + (diff * inv) * weights[next];
                    next += 1;
                }
                let actual = process_belt(&elems, &evals, &weights, width, 1, &denom, &start)
                    .expect("valid opening");
                assert_eq!(actual, (expected, next));
            }
            assert_punt(process_belt(&elems, &evals, &weights, 4, 1, &denom, &start));
        }
    }

    #[test]
    fn deep_sum_scales_only_the_current_opening() {
        check_belt_sum(
            Belt::new_const(17),
            Felt::new([Belt::new_const(7), Belt::new_const(11), Belt::new_const(13)]),
            Felt::new([Belt::new_const(1), Belt::new_const(2), Belt::new_const(3)]),
        );
    }

    #[test]
    fn deep_sum_checks_both_slices_even_with_zero_denominator() {
        let elems = [Belt::new_const(1), Belt::new_const(2)];
        let values = [Felt::one(); 3];
        let zero = Felt::zero();
        for (evals, weights) in [(&values[..2], &values[..]), (&values[..], &values[..2])] {
            assert_punt(process_belt(&elems, evals, weights, 2, 1, &zero, &zero));
        }
    }

    #[test]
    fn degree_runs_use_the_current_challenge_and_fresh_weights() {
        use nockchain_math::poly::PolySlice;

        use crate::form::math::prover::PolyWithDegreeFudges;

        let one = MPMega([(PolyVec(vec![]), Belt::new_const(1))].into());
        let poly = MPUltraSlice::Mega(one.to_slice());
        let constraints = [2, 2, 3, 2].map(|deg| PolyWithDegreeFudges {
            poly: &poly,
            degrees: vec![deg],
        });
        let weights = [1, 0, 2, 1, 3, 2, 4, 3].map(Belt::new_const);
        for x in [2u64, 5] {
            let result = evaluate_constraints(
                &constraints,
                &PolySlice(&[]),
                &[],
                &weights,
                &[],
                &4,
                &Felt::lift(Belt::try_from(x).expect("based")),
            )
            .unwrap();
            assert_eq!(
                result,
                Felt::lift(Belt::try_from(7 * x * x + 3 * x + 6).expect("based"))
            );
        }
    }

    #[test]
    fn normalized_trace_term_exposes_zerofier_degree() {
        const HEIGHT: usize = 4;
        const MAX_HEIGHT: usize = 8;

        let c = Felt::lift(Belt::new_const(7));
        let mut shifted_trace = vec![Felt::zero(); HEIGHT + 1];
        shifted_trace[0] = -c;
        shifted_trace[HEIGHT] = c;

        let r = Felt::lift(Belt::new_const(2));
        let opening = fpeval(&shifted_trace, r);
        let mut numerator = shifted_trace.clone();
        numerator[0] = fsub_(&numerator[0], &opening);
        let quotient = fpdiv_(&numerator, &[-r, Felt::one()]);
        assert_eq!(PolyVec(quotient).degree(), (HEIGHT - 1) as u32);

        let mut normalized = vec![Felt::zero(); MAX_HEIGHT - HEIGHT];
        normalized.extend_from_slice(&shifted_trace);
        assert_eq!(PolyVec(normalized).degree(), MAX_HEIGHT as u32);
    }
}

/// Compare a complete extra group with the same maps evaluated independently.
/// Exclude preprocessing and keep fresh product tables in both measurements.
#[test]
#[ignore = "paired release measurement"]
fn measure_shared_constraint_terms() {
    use std::hint::black_box;
    use std::time::Instant;

    use crate::form::preprocess::preprocess_degrees;
    use crate::form::proof::ProofVersion;

    let degrees = preprocess_degrees(&ProofVersion::V2, &[8, 8]);
    let group = &degrees.extra.constraints[&0].extra;
    let args: Vec<_> = (0u64..1024)
        .map(|i| {
            Felt::from([
                Belt::try_from(2 * i + 1).expect("based"),
                Belt::try_from(i + 3).expect("based"),
                Belt::try_from(i + 7).expect("based"),
            ])
        })
        .collect();
    let chals: Vec<_> = (0u64..1024)
        .map(|i| Belt::try_from(i + 37).expect("based"))
        .collect();
    let dyns: Vec<_> = (0u64..1024)
        .map(|i| Belt::try_from(i + 101).expect("based"))
        .collect();
    let weights = [2, 3, 5, 7, 11, 13].map(Belt::new_const);
    let challenge = Felt::from([Belt::new_const(17), Belt::new_const(19), Belt::new_const(23)]);
    let eval = |constraints: &[PolyWithDegreeFudges<'_>], weights: &[Belt]| {
        evaluate_constraints(
            black_box(constraints),
            &nockchain_math::poly::PolySlice(&dyns),
            &args,
            weights,
            &chals,
            &degrees.extra.fri_degree_bound,
            &challenge,
        )
        .expect("evaluate extra constraints")
    };
    let control = || {
        group.iter().enumerate().fold(Felt::zero(), |acc, (i, c)| {
            acc + eval(std::slice::from_ref(c), &weights[2 * i..2 * i + 2])
        })
    };
    let grouped = || eval(group, &weights);
    assert_eq!(group.len(), 3);
    let expected = control();
    assert_eq!(grouped(), expected);
    let mut samples = [[0; 5]; 2];
    for round in 0..5 {
        for lane in [round % 2, 1 - round % 2] {
            let start = Instant::now();
            let result = if lane == 0 { control() } else { grouped() };
            samples[lane][round] = start.elapsed().as_nanos();
            assert_eq!(black_box(result), expected);
        }
    }
    for (name, mut times) in ["independent", "grouped"].into_iter().zip(samples) {
        times.sort_unstable();
        eprintln!("extra {name} median_ns={} samples_ns={times:?}", times[2]);
    }
}

/// Also runnable unchanged on the pre-cache control. Exclude cue, construction
/// and the uncached oracle; include a fresh product table on every evaluation.
#[test]
#[ignore = "paired release measurement"]
fn measure_constraint_products() {
    use std::hint::black_box;
    use std::time::Instant;

    use crate::form::poly::PolyVec;
    use crate::form::preprocess::preprocess_for;
    use crate::form::proof::{ConstraintMegaTyp, MPMega, ProofVersion};

    let args: Vec<_> = (0u64..1024)
        .map(|i| {
            Felt::from([
                Belt::try_from(2 * i + 1).expect("based"),
                Belt::try_from(i + 3).expect("based"),
                Belt::try_from(i + 7).expect("based"),
            ])
        })
        .collect();
    let chals: Vec<_> = (0u64..1024)
        .map(|i| Belt::try_from(i + 37).expect("based"))
        .collect();
    let dyns: Vec<_> = (0u64..1024)
        .map(|i| Belt::try_from(i + 101).expect("based"))
        .collect();
    let measure = |name: &str, maps: &[&MPMegaSlice]| {
        let eval = |map: &MPMegaSlice| {
            mpeval_mega_felt(map, &args, &chals, &dyns, &args).expect("evaluate constraints")
        };
        for &map in maps {
            let expected = mpeval_mega_felt_inner::<false>(map, &args, &chals, &dyns, &args)
                .expect("uncached evaluation");
            assert_eq!(eval(map), expected);
        }
        let mut times = [0; 5];
        for elapsed in &mut times {
            let start = Instant::now();
            for &map in black_box(maps) {
                black_box(eval(map));
            }
            *elapsed = start.elapsed().as_nanos();
        }
        times.sort_unstable();
        eprintln!("{name} median_ns={} samples_ns={times:?}", times[2]);
    };

    // V2 and V3 share the same constraints. Use distinct inputs for every
    // index, including synthetic COM values, to isolate the whole-map scan.
    let constraints = preprocess_for(&ProofVersion::V2).constraints.to_slice();
    let mut maps = Vec::new();
    for table in constraints.0.values() {
        for group in [&table.boundary, &table.row, &table.transition, &table.terminal, &table.extra]
        {
            for constraint in group {
                match &constraint.constraint {
                    MPUltraSlice::Mega(map) => maps.push(map),
                    MPUltraSlice::Comp(comp) => maps.extend(comp.dep.iter().chain(&comp.com)),
                }
            }
        }
    }
    measure("v2/v3", &maps);

    let var = |i: u64| {
        Belt::try_from((1 << 13) | (i << 3) | ConstraintMegaTyp::VAR as u64).expect("based")
    };
    let unique = MPMega(
        (0u64..16_384)
            .map(|i| {
                let key = PolyVec(vec![var(i % 1024), var(i / 1024), var((i * 7) % 1024)]);
                (key, Belt::try_from(i + 1).expect("based"))
            })
            .collect(),
    );
    measure("low-reuse", &[&unique.to_slice()]);
}

#[test]
fn evaluate_deep_rejects_truncated_comp_elems() {
    let trace_evals = vec![Felt::lift(Belt::new_const(1)); 4];
    let comp_evals = vec![Felt::lift(Belt::new_const(2)), Felt::lift(Belt::new_const(3))];
    let weights = vec![Felt::lift(Belt::new_const(5)); 6];
    let trace_elems = vec![Belt::new_const(1)];
    let short_comp_elems = vec![Belt::new_const(2)];
    let heights = vec![8];
    let full_widths = vec![1];
    let omega = Felt::lift(Belt::new_const(8).ordered_root().expect("ordered root"));
    let deep_challenge = Felt::new([Belt::new_const(11), Belt::new_const(13), Belt::new_const(17)]);
    let new_comp_eval = Felt::new([Belt::new_const(19), Belt::new_const(23), Belt::new_const(29)]);

    let err = evaluate_deep(
        &crate::form::poly::PolySlice(&trace_evals),
        &crate::form::poly::PolySlice(&comp_evals),
        &trace_elems,
        &short_comp_elems,
        2,
        &crate::form::poly::PolySlice(&weights),
        &heights,
        &full_widths,
        &omega,
        0,
        &deep_challenge,
        &new_comp_eval,
    )
    .expect_err("truncated composition opening must fail");

    assert!(matches!(err, JetErr::Punt));
}
