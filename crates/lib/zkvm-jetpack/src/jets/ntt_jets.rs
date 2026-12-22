use nockvm::interpreter::Context;
use nockvm::jets::util::slot;
use nockvm::jets::JetErr;
use nockvm::noun::{IndirectAtom, Noun};

use crate::form::belt::Belt;
use crate::form::handle::{finalize_poly, try_new_handle_mut_slice};
use crate::form::mary::BeltMarySlice;
use crate::form::math::ntt::precompute_ntts;

pub fn precompute_ntts_jet(context: &mut Context, subject: Noun) -> Result<Noun, JetErr> {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let polys = slot(sam, 2, &space)?;
    let height_u64 = slot(sam, 6, &space)?
        .in_space(&space)
        .as_atom()
        .map_err(|_| JetErr::Punt)?
        .as_u64()
        .map_err(|_| JetErr::Punt)?;
    let max_ntt_len_u64 = slot(sam, 7, &space)?
        .in_space(&space)
        .as_atom()
        .map_err(|_| JetErr::Punt)?
        .as_u64()
        .map_err(|_| JetErr::Punt)?;
    let height = usize::try_from(height_u64).map_err(|_| JetErr::Punt)?;
    let max_ntt_len = usize::try_from(max_ntt_len_u64).map_err(|_| JetErr::Punt)?;

    let polys = BeltMarySlice::try_from(polys, &space).map_err(|_| JetErr::Punt)?;

    let total_len = height
        .checked_mul(max_ntt_len)
        .and_then(|n| n.checked_mul(polys.len() as usize))
        .ok_or(JetErr::Punt)?;
    let (res, res_poly): (IndirectAtom, &mut [Belt]) =
        try_new_handle_mut_slice(&mut context.stack, Some(total_len)).map_err(|_| JetErr::Punt)?;
    precompute_ntts(polys, height, max_ntt_len, res_poly).map_err(|_| JetErr::Punt)?;

    Ok(finalize_poly(&mut context.stack, Some(res_poly.len()), res))
}
