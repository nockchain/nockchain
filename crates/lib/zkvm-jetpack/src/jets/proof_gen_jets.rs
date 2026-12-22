use nockvm::interpreter::Context;
use nockvm::jets::util::slot;
use nockvm::jets::JetErr;
use nockvm::noun::{IndirectAtom, Noun, D};
use noun_serde::NounDecode;
use tracing::debug;

use crate::form::belt::Belt;
use crate::form::felt::*;
use crate::form::handle::{finalize_poly, new_handle_mut_felt, try_new_handle_mut_slice};
use crate::form::math::prover::{compute_deep, try_degree_processing};
use crate::form::noun_ext::NounMathExt;
use crate::form::poly::{BPolySlice, FPolySlice};
use crate::form::proof::{ConstraintsSlice, CountMap, IndexBPolyMap};
use crate::form::structs::collect_proper_list;
use crate::form::verifier_math::eval_composition_poly_with_degrees;

pub fn eval_composition_poly_jet(context: &mut Context, subject: Noun) -> Result<Noun, JetErr> {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let [trace_evaluations, heights, constraint_map, counts_map, dyn_list, weights_map, challenges, deep_challange, table_full_widths, is_extra] =
        sam.uncell(&space).map_err(|_| JetErr::Punt)?;

    let Ok(trace_evaluations) = FPolySlice::try_from(trace_evaluations, &space) else {
        debug!("trace_evaluations is not a valid FPolySlice");
        return Err(JetErr::Punt);
    };
    let Ok(heights) = Vec::<u64>::from_noun(&heights, &space) else {
        debug!("heights decode failed");
        return Err(JetErr::Punt);
    };
    let constraint_map = ConstraintsSlice::try_from(constraint_map, &space)?;
    let counts_map = CountMap::try_from(counts_map, &space)?;

    let dyn_list: Vec<BPolySlice<'_>> = collect_proper_list(dyn_list, &space)
        .map_err(|_| JetErr::Punt)?
        .into_iter()
        .map(|x| BPolySlice::try_from(x, &space))
        .collect::<Result<Vec<BPolySlice<'_>>, _>>()?;
    let weights_map = IndexBPolyMap::try_from(weights_map, &space)?;
    let challenges = BPolySlice::try_from(challenges, &space)?;
    let deep_challenge = deep_challange.as_felt(&space).map_err(|_| JetErr::Punt)?;
    let table_full_widths: Vec<u64> = collect_proper_list(table_full_widths, &space)
        .map_err(|_| JetErr::Punt)?
        .into_iter()
        .map(|x| {
            x.in_space(&space)
                .as_atom()
                .map_err(|_| JetErr::Punt)?
                .as_u64()
                .map_err(|_| JetErr::Punt)
        })
        .collect::<Result<Vec<u64>, JetErr>>()?;
    let is_extra = unsafe { is_extra.raw_equals(&D(0)) };

    let processed_degrees = try_degree_processing(&heights, is_extra, &constraint_map)?;
    let weights = weights_by_table(&weights_map, heights.len())?;
    let res = eval_composition_poly_with_degrees(
        &trace_evaluations, &heights, &processed_degrees, &counts_map, &dyn_list, &weights,
        &challenges, deep_challenge, &table_full_widths, is_extra,
    )
    .map_err(|_| JetErr::Punt)?;

    let (res_atom, res_felt): (IndirectAtom, &mut Felt) = new_handle_mut_felt(&mut context.stack);
    res_felt.copy_from_slice(&res);
    Ok(res_atom.as_noun())
}

fn weights_by_table<'a>(
    weights_map: &'a IndexBPolyMap<'a>,
    table_count: usize,
) -> Result<Vec<&'a [Belt]>, JetErr> {
    (0..table_count)
        .map(|i| weights_map.0.get(&i).copied().ok_or(JetErr::Punt))
        .collect()
}

pub fn compute_deep_jet(context: &mut Context, subject: Noun) -> Result<Noun, JetErr> {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let trace_polys = slot(sam, 2, &space)?;
    let trace_openings = slot(sam, 6, &space)?;
    let composition_pieces = slot(sam, 14, &space)?;
    let composition_piece_openings = slot(sam, 30, &space)?;
    let weights = slot(sam, 62, &space)?;
    let omicrons = slot(sam, 126, &space)?;
    let deep_challenge = slot(sam, 254, &space)?;
    let comp_eval_point = slot(sam, 255, &space)?;

    let (Ok(trace_openings), Ok(composition_piece_openings), Ok(weights), Ok(omicrons)) = (
        FPolySlice::try_from(trace_openings, &space),
        FPolySlice::try_from(composition_piece_openings, &space),
        FPolySlice::try_from(weights, &space),
        FPolySlice::try_from(omicrons, &space),
    ) else {
        debug!("one of trace_openings, composition_piece_openings, weights, or omicrons is not a valid FPolySlice");
        return Err(JetErr::Punt);
    };

    let trace_polys = collect_proper_list(trace_polys, &space).map_err(|_| JetErr::Punt)?;
    let composition_pieces =
        collect_proper_list(composition_pieces, &space).map_err(|_| JetErr::Punt)?;
    let deep_challenge = deep_challenge.as_felt(&space).map_err(|_| JetErr::Punt)?;
    let comp_eval_point = comp_eval_point.as_felt(&space).map_err(|_| JetErr::Punt)?;

    let compute_deep_res = match compute_deep(
        &trace_polys, trace_openings.0, &composition_pieces, composition_piece_openings.0,
        weights.0, omicrons.0, deep_challenge, comp_eval_point, &space,
    ) {
        Ok(res) => res,
        Err(e) => {
            debug!("compute_deep_jet: falling back to Hoon: {e}");
            return Err(JetErr::Punt);
        }
    };

    let (res, res_poly): (IndirectAtom, &mut [Felt]) =
        try_new_handle_mut_slice(&mut context.stack, Some(compute_deep_res.len()))
            .map_err(|_| JetErr::Punt)?;

    res_poly.copy_from_slice(compute_deep_res.as_slice());

    let res_cell = finalize_poly(&mut context.stack, Some(res_poly.len()), res);
    Ok(res_cell)
}

#[cfg(test)]
mod tests {
    use nockchain_math::belt::PRIME;
    use nockvm::jets::util::test::init_context;
    use nockvm::noun::T;

    use super::*;

    #[test]
    fn eval_composition_poly_and_compute_deep_punt_on_malformed_or_non_based_inputs() {
        let mut c = init_context();
        let bad_words = [1u64, PRIME, 3, 1];
        let bad_tail =
            unsafe { IndirectAtom::new_raw(&mut c.stack, 4, bad_words.as_ptr()) }.as_noun();
        let bad_fpoly = T(&mut c.stack, &[D(1), bad_tail]);
        let bad_eval_sam = T(
            &mut c.stack,
            &[bad_fpoly, D(0), D(0), D(0), D(0), D(0), D(0), D(0), D(0), D(0)],
        );
        let eval_subj = T(&mut c.stack, &[D(0), bad_eval_sam, D(0)]);
        assert!(matches!(
            eval_composition_poly_jet(&mut c, eval_subj),
            Err(JetErr::Punt)
        ));

        let bad_deep_sam = T(
            &mut c.stack,
            &[D(0), bad_fpoly, bad_fpoly, bad_fpoly, bad_fpoly, D(0), D(0), D(0)],
        );
        let deep_subj = T(&mut c.stack, &[D(0), bad_deep_sam, D(0)]);
        assert!(matches!(
            compute_deep_jet(&mut c, deep_subj),
            Err(JetErr::Punt)
        ));
    }
}
