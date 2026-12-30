use std::cmp;

use nockvm::jets::JetErr;
use nockvm::noun::{Noun, NounSpace};

use crate::form::felt::{fpow, Felt};
use crate::form::fpoly::*;
use crate::form::mary::BeltMarySlice;
use crate::form::poly::*;
use crate::form::proof::{ConstraintDataSlice, ConstraintsSlice, MPUltraSlice, ProofMap};

#[allow(clippy::too_many_arguments)]
pub fn compute_deep(
    trace_polys: &[Noun],
    trace_openings: &[Felt],
    composition_pieces: &[Noun],
    composition_piece_openings: &[Felt],
    weights: &[Felt],
    omicrons: &[Felt],
    deep_challenge: &Felt,
    comp_eval_point: &Felt,
    space: &NounSpace,
) -> Result<Vec<Felt>, ComputeDeepError> {
    let mut composition_pieces_vec: Vec<&[Felt]> = Vec::new();
    for (idx, &x) in composition_pieces.iter().enumerate() {
        let slice = FPolySlice::try_from(x, space)
            .map_err(|_| ComputeDeepError::InvalidCompositionPiece { index: idx })?;
        composition_pieces_vec.push(slice.0);
    }

    let mut acc_trace = vec![Felt::zero()];
    let mut curr = 0;

    let mut fps: Vec<(Vec<Vec<Felt>>, &Felt)> = vec![];
    for (idx, (&trace_poly, omicron)) in trace_polys.iter().zip(omicrons.iter()).enumerate() {
        let trace_poly = BeltMarySlice::try_from(trace_poly, space)
            .map_err(|_| ComputeDeepError::InvalidTracePoly { index: idx })?;

        let mut fp_list =
            vec![vec![Felt::zero(); trace_poly.step() as usize]; trace_poly.len() as usize];

        for (j, item) in fp_list
            .iter_mut()
            .enumerate()
            .take(trace_poly.len() as usize)
        {
            let row = trace_poly
                .row(j)
                .ok_or(ComputeDeepError::InvalidTracePoly { index: idx })?;
            bpoly_to_fpoly(row, item);
        }

        fps.push((fp_list, omicron));
    }

    let ptr_widths: Vec<usize> = fps.iter().map(|(fp, _)| fp.len()).collect();
    let total_ptr_widths: usize = ptr_widths.iter().sum();
    let needed_openings = 4 * total_ptr_widths;
    let needed_weights = needed_openings + composition_pieces_vec.len();

    if trace_openings.len() < needed_openings {
        return Err(ComputeDeepError::TraceOpeningsTooShort {
            have: trace_openings.len(),
            need: needed_openings,
            trace_poly_count: fps.len(),
            ptr_widths,
        });
    }
    if weights.len() < needed_weights {
        return Err(ComputeDeepError::WeightsTooShort {
            have: weights.len(),
            need: needed_weights,
        });
    }

    for (fp_list, omicron) in &fps {
        let fp_list_slice = fp_list
            .iter()
            .map(|x| x.as_slice())
            .collect::<Vec<&[Felt]>>();
        let ptr_width = fp_list_slice.len();

        let deep_chal_poly = vec![*deep_challenge];
        let shifted_chal = vec![**omicron * *deep_challenge];

        let first_row = weighted_linear_combo(
            &fp_list_slice,
            &trace_openings[curr..curr + ptr_width],
            &deep_chal_poly,
            &weights[curr..curr + ptr_width],
        );

        curr += ptr_width;

        let second_row = weighted_linear_combo(
            &fp_list_slice,
            &trace_openings[curr..curr + ptr_width],
            &shifted_chal,
            &weights[curr..curr + ptr_width],
        );

        curr += ptr_width;

        acc_trace = fpadd_(
            second_row.as_slice(),
            &fpadd_(acc_trace.as_slice(), first_row.as_slice()),
        );
    }

    //  now do the same thing but for the second composition poly
    for (fp_list, omicron) in fps {
        let fp_list_slice = fp_list
            .iter()
            .map(|x| x.as_slice())
            .collect::<Vec<&[Felt]>>();
        let ptr_width = fp_list_slice.len();

        let comp_eval_poly = vec![*comp_eval_point];
        let shifted_chal = vec![*omicron * *comp_eval_point];

        let first_row = weighted_linear_combo(
            &fp_list_slice,
            &trace_openings[curr..curr + ptr_width],
            &comp_eval_poly,
            &weights[curr..curr + ptr_width],
        );

        curr += ptr_width;

        let second_row = weighted_linear_combo(
            &fp_list_slice,
            &trace_openings[curr..curr + ptr_width],
            &shifted_chal,
            &weights[curr..curr + ptr_width],
        );

        curr += ptr_width;

        acc_trace = fpadd_(
            second_row.as_slice(),
            &fpadd_(acc_trace.as_slice(), first_row.as_slice()),
        );
    }

    let mut piece_eval = Felt::zero();

    fpow(
        deep_challenge,
        composition_pieces_vec.len() as u64,
        &mut piece_eval,
    );

    let pieces = weighted_linear_combo(
        &composition_pieces_vec,
        composition_piece_openings,
        &[piece_eval],
        &weights[curr..],
    );

    Ok(fpadd_(&acc_trace, &pieces))
}

#[derive(Debug)]
pub enum ComputeDeepError {
    TraceOpeningsTooShort {
        have: usize,
        need: usize,
        trace_poly_count: usize,
        ptr_widths: Vec<usize>,
    },
    WeightsTooShort {
        have: usize,
        need: usize,
    },
    InvalidTracePoly {
        index: usize,
    },
    InvalidCompositionPiece {
        index: usize,
    },
}

impl std::fmt::Display for ComputeDeepError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TraceOpeningsTooShort {
                have,
                need,
                trace_poly_count,
                ptr_widths,
            } => write!(
                f,
                "compute_deep: trace_openings too short: have {have}, need {need} \
                 (trace_poly_count={trace_poly_count}, ptr_widths={ptr_widths:?})"
            ),
            Self::WeightsTooShort { have, need } => {
                write!(
                    f,
                    "compute_deep: weights too short: have {have}, need {need}"
                )
            }
            Self::InvalidTracePoly { index } => {
                write!(
                    f,
                    "compute_deep: trace_poly at index {index} is not a valid MarySlice"
                )
            }
            Self::InvalidCompositionPiece { index } => write!(
                f,
                "compute_deep: composition_piece at index {index} is not a valid FPolySlice"
            ),
        }
    }
}

fn weighted_linear_combo(
    polys: &[&[Felt]],
    openings: &[Felt],
    x_poly: &[Felt],
    weights: &[Felt],
) -> Vec<Felt> {
    let mut acc = vec![Felt::zero()];

    let id_fpoly: Vec<Felt> = vec![Felt::zero(), Felt::one()];

    for ((poly, scale), opening) in polys.iter().zip(weights.iter()).zip(openings) {
        let opening = vec![*opening];

        // acc += alpha*(f(x) - f(Z)  / x - Z)
        let numerator = fpsub_(poly, opening.as_slice());
        let denom = fpsub_(&id_fpoly, x_poly);

        let quotient = fpdiv_(numerator.as_slice(), denom.as_slice());

        let weighted = fpscal_(scale, quotient.as_slice());

        acc = fpadd_(acc.as_slice(), weighted.as_slice());
    }
    acc
}

pub struct PolyWithDegreeFudges<'a> {
    pub degrees: Vec<u64>,
    pub poly: &'a MPUltraSlice<'a>,
}

pub struct ConstraintsWDegree<'a> {
    pub boundary: Vec<PolyWithDegreeFudges<'a>>,
    pub row: Vec<PolyWithDegreeFudges<'a>>,
    pub transition: Vec<PolyWithDegreeFudges<'a>>,
    pub terminal: Vec<PolyWithDegreeFudges<'a>>,
    pub extra: Vec<PolyWithDegreeFudges<'a>>,
}

pub struct ProcessedDegrees<'a> {
    pub fri_degree_bound: u64,
    pub constraints: ProofMap<usize, ConstraintsWDegree<'a>>,
}

struct DegreeData<'a> {
    max_degree: u64,
    polys: Vec<PolyWithDegreeFudges<'a>>,
}

pub(crate) fn degree_processing<'a>(
    heights: &[u64],
    is_extra: bool,
    constraint_map: &'a ConstraintsSlice,
) -> ProcessedDegrees<'a> {
    try_degree_processing(heights, is_extra, constraint_map)
        .expect("constraints and heights must be valid for degree_processing")
}

pub(crate) fn try_degree_processing<'a>(
    heights: &[u64],
    is_extra: bool,
    constraint_map: &'a ConstraintsSlice,
) -> Result<ProcessedDegrees<'a>, JetErr> {
    let mut max_degree = 0;
    let mut constraints_with_degrees = ProofMap::<usize, ConstraintsWDegree<'a>>::new();
    for (i, &height) in heights.iter().enumerate() {
        let constraints = constraint_map.0.get(&i).ok_or(JetErr::Punt)?;

        let boundary =
            do_degree_processing(height, &constraints.boundary, ConstraintType::Boundary)?;
        let row = do_degree_processing(height, &constraints.row, ConstraintType::Row)?;
        let transition =
            do_degree_processing(height, &constraints.transition, ConstraintType::Transition)?;
        let terminal =
            do_degree_processing(height, &constraints.terminal, ConstraintType::Terminal)?;
        let extra = if is_extra {
            do_degree_processing(height, &constraints.extra, ConstraintType::Row)?
        } else {
            DegreeData {
                max_degree: 0,
                polys: Vec::new(),
            }
        };

        max_degree = max_degree
            .max(boundary.max_degree)
            .max(row.max_degree)
            .max(transition.max_degree)
            .max(terminal.max_degree)
            .max(extra.max_degree);

        constraints_with_degrees.insert(
            i,
            ConstraintsWDegree {
                boundary: boundary.polys,
                row: row.polys,
                transition: transition.polys,
                terminal: terminal.polys,
                extra: extra.polys,
            },
        );
    }

    if max_degree <= 1 {
        return Err(JetErr::Punt);
    }
    let exp = (max_degree - 1)
        .ilog2()
        .checked_add(1)
        .ok_or(JetErr::Punt)?;
    let fri_degree_bound = 2_u64
        .checked_pow(exp)
        .and_then(|v| v.checked_sub(1))
        .ok_or(JetErr::Punt)?;
    Ok(ProcessedDegrees {
        fri_degree_bound,
        constraints: constraints_with_degrees,
    })
}

fn do_degree_processing<'a>(
    height: u64,
    constraints: &'a [ConstraintDataSlice<'a>],
    typ: ConstraintType,
) -> Result<DegreeData<'a>, JetErr> {
    let mut max_degree = 0;
    let mut polys = Vec::<PolyWithDegreeFudges>::new();
    for constraint in constraints {
        let mut degrees = Vec::with_capacity(constraint.degs.len());
        for &deg in &constraint.degs {
            degrees.push(compute_degree(&typ, height, deg)?);
        }
        let constraint_max = *degrees.iter().max().ok_or(JetErr::Punt)?;
        max_degree = cmp::max(max_degree, constraint_max);
        polys.push(PolyWithDegreeFudges {
            degrees,
            poly: &constraint.constraint,
        });
    }
    Ok(DegreeData { max_degree, polys })
}

enum ConstraintType {
    Boundary,
    Row,
    Transition,
    Terminal,
}

fn compute_degree(typ: &ConstraintType, height: u64, deg: u64) -> Result<u64, JetErr> {
    if height == 0 || deg == 0 {
        return Err(JetErr::Punt);
    }
    match typ {
        ConstraintType::Boundary | ConstraintType::Terminal => {
            if height == 1 {
                Ok(0)
            } else {
                deg.checked_mul(height - 1)
                    .and_then(|v| v.checked_sub(1))
                    .ok_or(JetErr::Punt)
            }
        }
        ConstraintType::Row => {
            if height == 1 || deg == 1 {
                Ok(0)
            } else {
                deg.checked_mul(height - 1)
                    .and_then(|v| v.checked_sub(height))
                    .ok_or(JetErr::Punt)
            }
        }
        ConstraintType::Transition => (deg - 1).checked_mul(height - 1).ok_or(JetErr::Punt),
    }
}
