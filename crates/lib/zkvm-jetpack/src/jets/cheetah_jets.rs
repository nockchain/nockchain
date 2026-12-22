use std::cell::RefCell;
use std::sync::LazyLock;

use ibig::UBig;
use nockvm::interpreter::Context;
use nockvm::jets::util::slot;
use nockvm::jets::JetErr;
use nockvm::mem::NockStack;
use nockvm::noun::{Atom, Noun, NounHandle, NounSpace, D, T};
use noun_serde::{NounDecode, NounEncode};

use crate::form::belt::*;
use crate::form::crypto::cheetah::*;
use crate::form::tip5;

#[inline(always)]
pub fn ch_scal_jet(context: &mut Context, subject: Noun) -> Result<Noun, JetErr> {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let n_atom = slot(sam, 2, &space)?
        .in_space(&space)
        .as_atom()
        .map_err(|_| JetErr::Punt)?;

    let p = slot(sam, 3, &space)?;
    let a_pt = CheetahPoint::from_noun(&p, &space).map_err(|_| JetErr::Punt)?;

    let res = if let Ok(n) = n_atom.as_u64() {
        ch_scal(n, &a_pt)?
    } else {
        // Convert to UBig
        let n_big = n_atom.as_ubig(&mut context.stack);
        ch_scal_big(&n_big, &a_pt)?
    };

    let res_noun = res.to_noun(&mut context.stack);
    Ok(res_noun)
}

pub fn verify_affine_jet(context: &mut Context, subject: Noun) -> Result<Noun, JetErr> {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let pubkey = slot(sam, 2, &space)?;
    let m = slot(sam, 6, &space)?;
    let chal = slot(sam, 14, &space)?
        .in_space(&space)
        .as_atom()
        .map_err(|_| JetErr::Punt)?
        .as_ubig(&mut context.stack);
    let sig = slot(sam, 15, &space)?
        .in_space(&space)
        .as_atom()
        .map_err(|_| JetErr::Punt)?
        .as_ubig(&mut context.stack);

    let pubkey: CheetahPoint =
        CheetahPoint::from_noun(&pubkey, &space).map_err(|_| JetErr::Punt)?;
    let m = <[Belt; 5]>::from_noun(&m, &space).map_err(|_| JetErr::Punt)?;

    let res = verify_affine(&pubkey, &m, &chal, &sig)?;
    Ok(res.to_noun(&mut context.stack))
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ValidateArgs<Scalar> {
    pubkey: CheetahPoint,
    m: [Belt; 5],
    chal: Scalar,
    sig: Scalar,
}

fn decode_proper_list<'a, T, F>(
    mut cursor: Noun,
    space: &'a NounSpace,
    mut decode_item: F,
) -> Result<Vec<T>, JetErr>
where
    F: FnMut(NounHandle<'a>) -> Result<T, JetErr>,
{
    let mut items = Vec::new();
    loop {
        if unsafe { cursor.raw_equals(&D(0)) } {
            return Ok(items);
        }
        let cell = cursor.in_space(space).as_cell().map_err(|_| JetErr::Punt)?;
        items.push(decode_item(cell.head())?);
        cursor = cell.tail().noun();
    }
}
pub fn batch_verify_affine_jet(context: &mut Context, subject: Noun) -> Result<Noun, JetErr> {
    let space = context.stack.noun_space();
    let list = slot(subject, 6, &space)?;
    //  `batch-verify:affine:schnorr` = `(levy batch verify)`. Here `chal`/`sig`
    //  are raw `@ux` scalars (the schnorr arm, not the belt-schnorr t8 wrapper).
    //  Any element this jet cannot decode as the expected types (or an improper
    //  list terminator) Punts, so the runtime re-runs the authoritative Hoon
    //  rather than panicking or diverging.
    let args = decode_proper_list(list, &space, |arg| {
        let pubkey =
            CheetahPoint::from_noun(&arg.slot(2).map_err(|_| JetErr::Punt)?.noun(), &space)
                .map_err(|_| JetErr::Punt)?;
        let m = <[Belt; 5]>::from_noun(&arg.slot(6).map_err(|_| JetErr::Punt)?.noun(), &space)
            .map_err(|_| JetErr::Punt)?;
        let chal = arg
            .slot(14)
            .map_err(|_| JetErr::Punt)?
            .as_atom()
            .map_err(|_| JetErr::Punt)?
            .as_ubig(&mut context.stack);
        let sig = arg
            .slot(15)
            .map_err(|_| JetErr::Punt)?
            .as_atom()
            .map_err(|_| JetErr::Punt)?
            .as_ubig(&mut context.stack);
        Ok(ValidateArgs {
            pubkey,
            m,
            chal,
            sig,
        })
    })?;

    levy_verify_affine(&args, &mut context.stack, |arg| {
        verify_affine(&arg.pubkey, &arg.m, &arg.chal, &arg.sig)
    })
}

/// Resolve a batch of decoded signature args exactly as Hoon `(levy batch verify)`:
/// verify each element in order and short-circuit at the first `%.n`. An empty
/// batch is `%.y`. A verification that errors (a non-curve point driving
/// `f6-div` by zero, where the Hoon `verify` crashes) propagates as a
/// deterministic `JetErr` via `?` — reached only when every earlier element
/// verified, exactly as `levy` reaches that element before any `%.n`.
fn levy_verify_affine<S>(
    args: &[ValidateArgs<S>],
    stack: &mut NockStack,
    verify: impl Fn(&ValidateArgs<S>) -> Result<bool, JetErr>,
) -> Result<Noun, JetErr> {
    for arg in args {
        if !verify(arg)? {
            return Ok(false.to_noun(stack));
        }
    }
    Ok(true.to_noun(stack))
}

// Five-bit digits cover a 255-bit response in 51 additions at most. Only
// public responses index this table; signing still uses ch_scal_big.
const RESPONSE_BITS: usize = 5;

fn response_point(sig: &UBig) -> Result<CheetahPoint, JetErr> {
    static WINDOWS: LazyLock<Vec<[CheetahPoint; 1 << RESPONSE_BITS]>> = LazyLock::new(|| {
        let count = G_ORDER.bit_len().div_ceil(RESPONSE_BITS);
        let mut windows = vec![[A_ID; 1 << RESPONSE_BITS]; count];
        let mut multiple = A_GEN;
        for row in &mut windows {
            // row[d] = d * 32^i * G. The next multiple after row[31] is
            // the base for row i+1. All additions are in G's prime-order group.
            let base = multiple;
            for entry in &mut row[1..] {
                *entry = multiple;
                multiple = ch_add(&multiple, &base).expect("generator addition is defined");
            }
        }
        windows
    });

    debug_assert!(sig < &*G_ORDER);
    let mut point = A_ID;
    let count = sig.bit_len().div_ceil(RESPONSE_BITS);
    for (i, row) in WINDOWS[..count].iter().enumerate() {
        let mut digit = 0;
        for bit in 0..RESPONSE_BITS {
            digit |= usize::from(sig.bit(i * RESPONSE_BITS + bit)) << bit;
        }
        if digit != 0 {
            point = ch_add(&point, &row[digit])?;
        }
    }
    Ok(point)
}

#[inline(always)]
pub fn verify_affine(
    pubkey: &CheetahPoint,
    m: &[Belt],
    chal: &UBig,
    sig: &UBig,
) -> Result<bool, JetErr> {
    //  Match the Hoon `+verify:affine:schnorr` scalar-range guards
    //  (open/hoon/common/ztd/three.hoon): both the challenge and response must
    //  satisfy `0 < scalar < g-order`. `Ok(false)` mirrors the Hoon `?&`
    //  short-circuit to `%.n` before any scalar multiplication.
    let zero = UBig::from(0u32);
    if chal == &zero || sig == &zero || chal >= &*G_ORDER || sig >= &*G_ORDER {
        return Ok(false);
    }
    let left = response_point(sig)?;
    let right = ch_neg(&ch_scal_big(chal, pubkey)?);
    let sum = ch_add(&left, &right)?;
    //  NB: the Hoon `+verify:affine:schnorr` has `?< =(scalar f6-zero)`, which
    //  compares the whole `a-pt` to an `f6lt` and is therefore always false — a
    //  no-op. Deployed Hoon proceeds to hash `sum` even when `sum.x` is zero
    //  (e.g. the identity, where `sum.y == F6_ONE`), so to stay bit-identical we
    //  proceed here too rather than returning early. (If the Hoon is ever changed
    //  to actually reject an x-zero sum, this jet must change in lockstep.)
    let mut hashable = vec![Belt::new_const(0); 6 * 4 + 5];
    hashable[0..6].copy_from_slice(&sum.x.0);
    hashable[6..12].copy_from_slice(&sum.y.0);
    hashable[12..18].copy_from_slice(&pubkey.x.0);
    hashable[18..24].copy_from_slice(&pubkey.y.0);
    hashable[24..].copy_from_slice(m);

    let hash = tip5::hash::try_hash_varlen(&hashable)?;
    let truncated_hash = trunc_g_order(&hash);

    Ok(truncated_hash == *chal)
}

// Keep the exact public operands, including the infinity flag and *all* t8
// limbs. Distinct encodings can reconstruct the same scalar under `rap 5`.
type BeltSignature = ValidateArgs<[Belt; 8]>;

fn verify_belt_signature(arg: &BeltSignature) -> Result<bool, JetErr> {
    let chal = belt_schnorr_t8_to_ubig(&arg.chal);
    let sig = belt_schnorr_t8_to_ubig(&arg.sig);
    verify_affine(&arg.pubkey, &arg.m, &chal, &sig)
}

#[derive(Clone, Default)]
struct VerifiedBeltSet {
    entries: [Option<BeltSignature>; 4],
    next: usize,
}

impl VerifiedBeltSet {
    fn contains(&self, arg: &BeltSignature) -> bool {
        self.entries.iter().flatten().any(|entry| entry == arg)
    }

    fn verify(&mut self, arg: &BeltSignature) -> Result<bool, JetErr> {
        if self.contains(arg) {
            return Ok(true);
        }
        if !verify_belt_signature(arg)? {
            return Ok(false);
        }
        self.entries[self.next] = Some(*arg);
        self.next = (self.next + 1) % self.entries.len();
        Ok(true)
    }
}

// Bound both storage (1,024 successes per verifying thread) and lookup work.
// The challenge byte only selects a set; collisions never authorize a hit.
thread_local! {
    static VERIFIED_BELT: RefCell<Vec<VerifiedBeltSet>> =
        RefCell::new(vec![VerifiedBeltSet::default(); 256]);
}

fn verify_belt_cached(arg: &BeltSignature) -> Result<bool, JetErr> {
    let index = usize::from(arg.chal[0].as_u64().to_le_bytes()[0]);
    VERIFIED_BELT.with_borrow_mut(|sets| sets[index].verify(arg))
}

/// Jet for `batch-verify:affine:belt-schnorr:cheetah`. The Hoon is
/// `(levy batch verify)` where `verify` converts each `t8` challenge/response to
/// an atom via `t8-to-atom` (`rap 5`) and calls `verify:affine:schnorr`. This is
/// the v1 transaction signature-verification path.
pub fn belt_schnorr_batch_verify_jet(context: &mut Context, subject: Noun) -> Result<Noun, JetErr> {
    let space = context.stack.noun_space();
    let list = slot(subject, 6, &space)?;
    //  Decode each `[pk m chal=t8 sig=t8]`. A decode failure means an input this
    //  jet does not model (e.g. a non-field limb `>= prime`, which the Hoon arm
    //  still processes via `rap 5`); Punt so the runtime re-runs the authoritative
    //  Hoon instead of diverging.
    let args: Vec<BeltSignature> = decode_proper_list(list, &space, |arg| {
        let pubkey =
            CheetahPoint::from_noun(&arg.slot(2).map_err(|_| JetErr::Punt)?.noun(), &space)
                .map_err(|_| JetErr::Punt)?;
        let m = <[Belt; 5]>::from_noun(&arg.slot(6).map_err(|_| JetErr::Punt)?.noun(), &space)
            .map_err(|_| JetErr::Punt)?;
        let chal = <[Belt; 8]>::from_noun(&arg.slot(14).map_err(|_| JetErr::Punt)?.noun(), &space)
            .map_err(|_| JetErr::Punt)?;
        let sig = <[Belt; 8]>::from_noun(&arg.slot(15).map_err(|_| JetErr::Punt)?.noun(), &space)
            .map_err(|_| JetErr::Punt)?;
        Ok(ValidateArgs {
            pubkey,
            m,
            chal,
            sig,
        })
    })?;

    // Decode the entire batch before consulting successes, including elements
    // after a possible %.n: a malformed tail must still Punt to Hoon.
    levy_verify_affine(&args, &mut context.stack, verify_belt_cached)
}

/// Jet for `+sign:affine:schnorr:cheetah` (open/hoon/common/ztd/three.hoon).
/// This is the deterministic Schnorr signing arm on the per-input v1
/// transaction signing hot path. The Hoon:
///
/// ```hoon
/// =/  m-list  (leaf-sequence:shape m)
/// ?>  (levy sk-as-32-bit-belts |=(n=@ (lth n (bex 32))))
/// =/  sk      (rep 5 sk-as-32-bit-belts)
/// ?<  =(sk 0)
/// ?>  (lth sk g-order:curve)
/// =/  pubkey  (ch-scal:affine:curve sk a-gen:curve)
/// =/  nonce
///   (trunc-g-order (hash-varlen:tip5 (zing [x.pubkey y.pubkey m-list sk-belts ~])))
/// ?<  =(nonce 0)
/// =/  scalar  (ch-scal:affine:curve nonce a-gen:curve)
/// =/  chal
///   (trunc-g-order (hash-varlen:tip5 (zing [x.scalar y.scalar x.pubkey y.pubkey m-list])))
/// ?<  =(chal 0)
/// =/  sig  (mod (add nonce (mul chal sk)) g-order:curve)
/// ?<  =(sig 0)
/// [chal sig]
/// ```
///
/// `rep 5` packs each limb into a fixed 2^32-wide block, so a limb `>= 2^32`
/// would change the reconstruction; the Hoon `?>` rejects that, and every
/// `?>`/`?<` guard the Hoon would crash or short-circuit on (limb out of range,
/// degenerate `sk`/`nonce`/`chal`/`sig`) is surfaced here as `None` so the jet
/// Punts and the authoritative Hoon runs rather than the jet diverging.
/// `Some((chal, sig))` is the canonical, byte-identical signature.
pub fn sign_affine(sk_belts: &[u64], m: &[Belt; 5]) -> Result<Option<(UBig, UBig)>, JetErr> {
    let two_32: u64 = 1 << 32;
    //  ?>  (levy sk-as-32-bit-belts |=(n=@ (lth n (bex 32))))
    if sk_belts.iter().any(|&limb| limb >= two_32) {
        return Ok(None);
    }
    //  sk = (rep 5 sk-as-32-bit-belts): little-endian base-2^32 reconstruction
    //  with fixed-width 32-bit blocks (NOT `rap 5`; limbs are guaranteed < 2^32).
    let mut sk = UBig::from(0u32);
    for (index, &limb) in sk_belts.iter().enumerate() {
        sk += UBig::from(limb) << (32 * index);
    }
    let zero = UBig::from(0u32);
    //  ?<  =(sk 0)  /  ?>  (lth sk g-order:curve)
    if sk == zero || sk >= *G_ORDER {
        return Ok(None);
    }
    //  pubkey = sk * G
    let pubkey = ch_scal_big(&sk, &A_GEN)?;

    //  nonce = trunc-g-order(hash-varlen(zing [x.pubkey y.pubkey m-list sk-belts]))
    let mut nonce_pre: Vec<Belt> = Vec::with_capacity(6 + 6 + 5 + sk_belts.len());
    nonce_pre.extend_from_slice(&pubkey.x.0);
    nonce_pre.extend_from_slice(&pubkey.y.0);
    nonce_pre.extend_from_slice(m);
    for &limb in sk_belts {
        nonce_pre.push(Belt::try_from(limb).map_err(|_| nockvm::jets::util::BAIL_EXIT)?);
    }
    let nonce = trunc_g_order(&tip5::hash::try_hash_varlen(&nonce_pre)?);
    //  ?<  =(nonce 0)
    if nonce == zero {
        return Ok(None);
    }
    //  scalar = nonce * G
    let scalar = ch_scal_big(&nonce, &A_GEN)?;

    //  chal = trunc-g-order(hash-varlen(zing [x.scalar y.scalar x.pubkey y.pubkey m-list]))
    let mut chal_pre: Vec<Belt> = Vec::with_capacity(6 * 4 + 5);
    chal_pre.extend_from_slice(&scalar.x.0);
    chal_pre.extend_from_slice(&scalar.y.0);
    chal_pre.extend_from_slice(&pubkey.x.0);
    chal_pre.extend_from_slice(&pubkey.y.0);
    chal_pre.extend_from_slice(m);
    let chal = trunc_g_order(&tip5::hash::try_hash_varlen(&chal_pre)?);
    //  ?<  =(chal 0)
    if chal == zero {
        return Ok(None);
    }
    //  sig = (nonce + chal*sk) mod g-order
    let product = &chal * &sk;
    let sum = &nonce + &product;
    let sig = sum % &*G_ORDER;
    //  ?<  =(sig 0)
    if sig == zero {
        return Ok(None);
    }
    Ok(Some((chal, sig)))
}

/// Jet wrapper for `+sign:affine:schnorr:cheetah`. Sample is
/// `[sk-as-32-bit-belts=(list belt) m=noun-digest:tip5]`; result is `[c=@ux s=@ux]`.
/// Any input the jet does not model (a non-atom limb, an `m` that is not a
/// 5-tuple of belts, or any `?>`/`?<` guard the Hoon would crash on) Punts so
/// the runtime re-runs the authoritative Hoon.
pub fn sign_affine_jet(context: &mut Context, subject: Noun) -> Result<Noun, JetErr> {
    let space = context.stack.noun_space();
    let sam = slot(subject, 6, &space)?;
    let sk_list = slot(sam, 2, &space)?;
    let m_noun = slot(sam, 3, &space)?;

    let m = <[Belt; 5]>::from_noun(&m_noun, &space).map_err(|_| JetErr::Punt)?;
    //  Decode the `(list belt)` of 32-bit limbs. A limb that is not an atom, or
    //  is too wide to be a `@` that `rep 5` would treat as a single block we
    //  model, Punts to the Hoon.
    let sk_belts = decode_proper_list(sk_list, &space, |limb| {
        limb.as_atom()
            .map_err(|_| JetErr::Punt)?
            .as_u64()
            .map_err(|_| JetErr::Punt)
    })?;

    match sign_affine(&sk_belts, &m)? {
        Some((chal, sig)) => {
            let chal_noun = Atom::from_ubig(&mut context.stack, &chal).as_noun();
            let sig_noun = Atom::from_ubig(&mut context.stack, &sig).as_noun();
            Ok(T(&mut context.stack, &[chal_noun, sig_noun]))
        }
        None => Err(JetErr::Punt),
    }
}

#[cfg(test)]
mod tests {
    use ibig::UBig;
    use nockvm::jets::util::test::{assert_jet, assert_jet_err, init_context, A};
    use nockvm::jets::util::BAIL_EXIT;
    use nockvm::noun::{Atom, D, NO, T, YES};
    use noun_serde::NounEncode;

    use super::*;

    const F6_TEST: F6lt = F6lt([
        Belt::new_const(13724052584687643294),
        Belt::new_const(6944593306454870014),
        Belt::new_const(10082672435494154603),
        Belt::new_const(6450272673873704561),
        Belt::new_const(2898784811200916299),
        Belt::new_const(15463938240345685194),
    ]);

    #[test]
    fn test_b58_roundtrip() {
        for x in ["32KVTmv3ofSyACq9nC1Hgnk4Jt8rs2hj1cvDZWC1EQuiYFMDg8MaLtF3ntafJbEUH5XPV1pK3K4xkxfjRPAWprBb7LYCVv4HF7817Bwh9M9xAdmgrPt77j4xejihNFd9h5Eo",
            "2Xu6FtvopCS69Ko2YnC99B9SVVZ7PLoVn7WvEdDpJKRxW1pmj51uBQdYfADEbRUFYwG55Wi2Qwa3f6Y6WTev5jLcvfJFDEr2Wwt8rViQeLsz1XwEPah5pxtwHTm2nmecjJNW"] {
                let point = CheetahPoint::from_base58(x).unwrap();
                let x_round = point.into_base58().unwrap();
                assert_eq!(x, x_round)
            }
    }

    #[test]
    fn test_cheetah_point_from_b58() {
        let expected_point = A_GEN;
        // Create a known CheetahPoint with specific x and y coordinates
        // Encode the bytes to base58
        let b58_str = expected_point.into_base58().unwrap();

        // Now test decoding
        let decoded_point =
            CheetahPoint::from_base58(&b58_str).expect("Failed to decode valid base58 string");

        // Check if the decoded point matches our expected point
        assert_eq!(decoded_point.x.0, expected_point.x.0);
        assert_eq!(decoded_point.y.0, expected_point.y.0);
        assert_eq!(decoded_point.inf, expected_point.inf);

        // Test error cases

        // 1. Invalid base58 string
        let result = CheetahPoint::from_base58("invalid!base58");
        assert!(result.is_err());

        // 2. Too short base58 string (not enough bytes for 12 Belts)
        let short_bytes = [1u8, 2, 3, 4];
        let short_b58 = bs58::encode(&short_bytes).into_string();
        let result = CheetahPoint::from_base58(&short_b58);
        assert!(result.is_err());

        // 3. Valid base58 but not length 96
        let odd_bytes = vec![1u8; 95]; // Not divisible by 8
        let odd_b58 = bs58::encode(&odd_bytes).into_string();
        let result = CheetahPoint::from_base58(&odd_b58);
        assert!(result.is_err());
    }

    #[test]
    fn test_f6mul() {
        let f0 = F6_ZERO;
        let f1 = F6_ONE;
        let f2 = F6lt([
            Belt::new_const(1),
            Belt::new_const(2),
            Belt::new_const(3),
            Belt::new_const(4),
            Belt::new_const(5),
            Belt::new_const(6),
        ]);

        assert_eq!(f6_mul(&f1, &f2), f2);
        assert_eq!(f6_mul(&f2, &f1), f2);
        assert_eq!(f6_mul(&f0, &f2), f0);
        assert_eq!(f6_mul(&f2, &f0), f0);
    }

    #[test]
    fn test_f6inv() -> Result<(), JetErr> {
        let f = F6_ONE;
        let f_inv = f6_inv(&f)?;
        assert_eq!(f_inv, f);

        let f = F6_ZERO;
        let f_inv = f6_inv(&f);
        assert!(f_inv.is_err());

        let f = F6lt([
            Belt::new_const(1),
            Belt::new_const(1),
            Belt::new_const(1),
            Belt::new_const(1),
            Belt::new_const(1),
            Belt::new_const(1),
        ]);
        let f_inv = f6_inv(&f)?;
        assert_eq!(
            f_inv,
            F6lt([
                Belt::new_const(3074457344902430720),
                Belt::new_const(15372286724512153601),
                Belt::new_const(0),
                Belt::new_const(0),
                Belt::new_const(0),
                Belt::new_const(0)
            ])
        );

        let f = F6_TEST;
        let f_inv = f6_inv(&f)?;
        assert_eq!(
            f_inv,
            F6lt([
                Belt::new_const(129083178215983407),
                Belt::new_const(16804250925345184998),
                Belt::new_const(6447171951354165736),
                Belt::new_const(16181730381532049633),
                Belt::new_const(9179768094922373417),
                Belt::new_const(8139613426717722210)
            ])
        );

        Ok(())
    }

    #[test]
    fn test_f6_div() -> Result<(), JetErr> {
        let f1 = F6_TEST;
        let f2 = F6lt([
            Belt::new_const(0xdeadbeef),
            Belt::new_const(0xdead0001),
            Belt::new_const(0),
            Belt::new_const(0),
            Belt::new_const(0),
            Belt::new_const(0),
        ]);
        let res = f6_div(&f1, &f2)?;
        assert_eq!(
            res,
            F6lt([
                Belt::new_const(7542375812088865094),
                Belt::new_const(15664235984267184732),
                Belt::new_const(2705725317242016633),
                Belt::new_const(4831474931498658260),
                Belt::new_const(4259601222882849719),
                Belt::new_const(5901377836576087143)
            ])
        );
        Ok(())
    }

    #[test]
    fn test_ch_scal() -> Result<(), JetErr> {
        let n = 3;

        let exp_pt = CheetahPoint {
            x: F6lt([
                Belt::new_const(12461929372724418873),
                Belt::new_const(16567359094004701986),
                Belt::new_const(18139376982535661051),
                Belt::new_const(3904128592858427998),
                Belt::new_const(1409597492055585669),
                Belt::new_const(10004445677131924957),
            ]),
            y: F6lt([
                Belt::new_const(11902197035441682466),
                Belt::new_const(5072010750673887563),
                Belt::new_const(16590571040514665822),
                Belt::new_const(11686652568553538253),
                Belt::new_const(9569866106958470758),
                Belt::new_const(6839548852764696901),
            ]),
            inf: false,
        };

        let res = ch_scal(n, &A_GEN)?;

        assert_eq!(res, exp_pt);
        Ok(())
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_ch_scal_jet() {
        let mut context = init_context();

        let a_gen_noun = A_GEN.to_noun(&mut context.stack);

        let n = 3;
        let sample = T(&mut context.stack, &[D(n), a_gen_noun]);

        // [%gen-cubed x=[a0=12.461.929.372.724.418.873 a1=16.567.359.094.004.701.986 a2=18.139.376.982.535.661.051 a3=3.904.128.592.858.427.998 a4=1.409.597.492.055.585.669 a5=10.004.445.677.131.924.957] y=[a0=11.902.197.035.441.682.466 a1=5.072.010.750.673.887.563 a2=16.590.571.040.514.665.822 a3=11.686.652.568.553.538.253 a4=9.569.866.106.958.470.758 a5=6.839.548.852.764.696.901] inf=%.n]
        let exp_pt = CheetahPoint {
            x: F6lt([
                Belt::new_const(12461929372724418873),
                Belt::new_const(16567359094004701986),
                Belt::new_const(18139376982535661051),
                Belt::new_const(3904128592858427998),
                Belt::new_const(1409597492055585669),
                Belt::new_const(10004445677131924957),
            ]),
            y: F6lt([
                Belt::new_const(11902197035441682466),
                Belt::new_const(5072010750673887563),
                Belt::new_const(16590571040514665822),
                Belt::new_const(11686652568553538253),
                Belt::new_const(9569866106958470758),
                Belt::new_const(6839548852764696901),
            ]),
            inf: false,
        };

        let exp_noun = exp_pt.to_noun(&mut context.stack);

        assert_jet(&mut context, ch_scal_jet, sample, exp_noun);
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_ch_scal_jet_ubig() {
        let mut context = init_context();

        let a_gen_noun = A_GEN.to_noun(&mut context.stack);

        let n = A(&mut context.stack, &G_ORDER);
        let sample = T(&mut context.stack, &[n, a_gen_noun]);

        let exp_noun = A_ID.to_noun(&mut context.stack);

        assert_jet(&mut context, ch_scal_jet, sample, exp_noun);
    }
    #[test]
    fn response_point_matches_scalar_multiplication() -> Result<(), JetErr> {
        let one = UBig::from(1u32);
        for bit in 0..G_ORDER.bit_len() {
            let scalar = &one << bit;
            assert_eq!(response_point(&scalar)?, ch_scal_big(&scalar, &A_GEN)?);
        }
        let upper = &*G_ORDER - &one;
        for scalar in [upper, (&one << (G_ORDER.bit_len() - 1)) - &one] {
            assert_eq!(response_point(&scalar)?, ch_scal_big(&scalar, &A_GEN)?);
        }
        Ok(())
    }

    // Pre-window implementation, also the control for the paired benchmark.
    fn bitwise_response(sig: &UBig) -> Result<CheetahPoint, JetErr> {
        static POWERS: LazyLock<Vec<CheetahPoint>> = LazyLock::new(|| {
            let bits = G_ORDER.bit_len();
            let mut powers = Vec::with_capacity(bits);
            powers.push(A_GEN);
            for i in 1..bits {
                powers.push(ch_double(powers[i - 1]).expect("generator doubling is defined"));
            }
            powers
        });

        let mut point = A_ID;
        for (i, power) in POWERS[..sig.bit_len()].iter().enumerate() {
            if sig.bit(i) {
                point = ch_add(&point, power)?;
            }
        }
        Ok(point)
    }

    #[test]
    fn response_windows_match_bitwise_additions() -> Result<(), JetErr> {
        assert_eq!(response_point(&UBig::from(0u32))?, A_ID);
        for offset in (0..G_ORDER.bit_len()).step_by(RESPONSE_BITS) {
            for digit in 1u32..(1 << RESPONSE_BITS) {
                let scalar = UBig::from(digit) << offset;
                if scalar < *G_ORDER {
                    assert_eq!(
                        response_point(&scalar)?,
                        bitwise_response(&scalar)?,
                        "{scalar}"
                    );
                }
            }
        }
        for (_, _, _, sig) in sign_kats() {
            assert_eq!(response_point(&sig)?, ch_scal_big(&sig, &A_GEN)?);
        }
        Ok(())
    }

    #[test]
    fn malformed_key_with_response_x_still_fails_after_range_checks() -> Result<(), JetErr> {
        let sig = UBig::from(0xfedc_ba98_7654_3210u64);
        let mut key = ch_scal_big(&sig, &A_GEN)?;
        key.y = F6_ZERO;
        let m = [Belt::new_const(0); 5];
        let one = UBig::from(1u32);
        // With chal=1 the two operands have equal x but are neither equal
        // nor opposites, so the final affine addition must still fail.
        assert!(matches!(
            verify_affine(&key, &m, &one, &sig),
            Err(JetErr::Fail(_))
        ));
        assert!(!verify_affine(&key, &m, &one, &(&sig + &*G_ORDER))?);
        Ok(())
    }

    #[test]
    #[ignore = "paired release benchmark of both scalar products and their affine sum"]
    fn bench_levy_verify_points() -> Result<(), JetErr> {
        use std::hint::black_box;
        use std::time::{Duration, Instant};

        let mut args = Vec::new();
        for (sk, m, chal, sig) in sign_kats() {
            args.push(ValidateArgs {
                pubkey: ch_scal_big(&sk, &A_GEN)?,
                m,
                chal,
                sig,
            });
        }
        let methods: [fn(&UBig) -> Result<CheetahPoint, JetErr>; 2] =
            [bitwise_response, response_point];
        let names = ["bitwise", "window"];
        for (i, response) in methods.iter().enumerate() {
            let start = Instant::now();
            let first = response(black_box(&args[0].sig))?;
            eprintln!(
                "{} first response incl. table: {:?}",
                names[i],
                start.elapsed()
            );
            assert_eq!(first, ch_scal_big(&args[0].sig, &A_GEN)?);
        }
        for arg in &args {
            assert_eq!(bitwise_response(&arg.sig)?, response_point(&arg.sig)?);
            assert!(verify_affine(&arg.pubkey, &arg.m, &arg.chal, &arg.sig)?);
        }

        let mut samples = [[Duration::ZERO; 11]; 2];
        for round in 0..11 {
            for i in [round % 2, 1 - round % 2] {
                let response = methods[i];
                let start = Instant::now();
                for _ in 0..4 {
                    for arg in black_box(&args) {
                        let left = response(&arg.sig)?;
                        let right = ch_neg(&ch_scal_big(&arg.chal, &arg.pubkey)?);
                        black_box(ch_add(&left, &right)?);
                    }
                }
                samples[i][round] = start.elapsed() / (4 * args.len() as u32);
            }
        }
        for (name, mut times) in names.into_iter().zip(samples) {
            times.sort_unstable();
            eprintln!(
                "{name} per verification point (n=11): median {:?}, range {:?}..{:?}",
                times[5], times[0], times[10]
            );
        }
        Ok(())
    }

    #[test]
    fn test_verify_affine_sparse_seckey() -> Result<(), Box<dyn std::error::Error>> {
        // chal and sig are values taken from an example signature
        // secret_key: 0x8
        // message (hash): [0 1 2 3 4]
        let chal = UBig::from_str_radix(
            "6ed772faeda592c3d5c570169acb19e5e979ea9975409bfa28d874a88c34fba", 16,
        )?;
        let sig = UBig::from_str_radix(
            "64483168448a47664e22ba6c4a571eb0dd64dc5ee95b550c66b5227791278589", 16,
        )?;
        // pubkey
        let pubkey = CheetahPoint {
            x: F6lt([
                Belt::new_const(5226170347725594598),
                Belt::new_const(10326968723909427995),
                Belt::new_const(9909287574944299757),
                Belt::new_const(3389312162809687369),
                Belt::new_const(6741939401364684801),
                Belt::new_const(1215336833048603318),
            ]),
            y: F6lt([
                Belt::new_const(4761860904395420101),
                Belt::new_const(8266056389007434480),
                Belt::new_const(9911285737560359492),
                Belt::new_const(14968168698225451681),
                Belt::new_const(5907552010793110532),
                Belt::new_const(781863599964220501),
            ]),
            inf: false,
        };

        let m = [
            Belt::new_const(1),
            Belt::new_const(2),
            Belt::new_const(3),
            Belt::new_const(4),
            Belt::new_const(5),
        ];
        assert!(verify_affine(&pubkey, &m, &chal, &sig)?);
        Ok(())
    }

    #[test]
    fn test_verify_affine_dense_seckey() -> Result<(), Box<dyn std::error::Error>> {
        // chal and sig are values taken from an example signature
        // secret_key: g-order - 1
        // message (hash): [8 9 10 11 12]
        let chal = UBig::from_str_radix(
            "6f3cd43cd8709f4368aed04cd84292ab1c380cb645aaa7d010669d70375cbe88", 16,
        )?;
        let sig = UBig::from_str_radix(
            "5197ab182e307a350b5cf3606d6e99a6f35b0d382c8330dde6e51fb6ef8ebb8c", 16,
        )?;
        let pubkey = CheetahPoint {
            x: F6lt([
                Belt::new_const(2754611494552410273),
                Belt::new_const(8599518745794843693),
                Belt::new_const(10526511002404673680),
                Belt::new_const(4830863958577994148),
                Belt::new_const(375185138577093320),
                Belt::new_const(12938930721685970739),
            ]),
            y: F6lt([
                Belt::new_const(3062714866612034253),
                Belt::new_const(15671931273416742386),
                Belt::new_const(4071440668668521568),
                Belt::new_const(7738250649524482367),
                Belt::new_const(5259065445844042557),
                Belt::new_const(8456011930642078370),
            ]),
            inf: false,
        };
        let m = [
            Belt::new_const(8),
            Belt::new_const(9),
            Belt::new_const(10),
            Belt::new_const(11),
            Belt::new_const(12),
        ];
        assert!(verify_affine(&pubkey, &m, &chal, &sig)?);
        Ok(())
    }

    #[test]
    fn test_verify_affine_scalar_range_checks() -> Result<(), Box<dyn std::error::Error>> {
        // Use the dense valid signature as the baseline, then confirm the jet
        // rejects every out-of-range scalar exactly as Hoon `+verify` does.
        let chal = UBig::from_str_radix(
            "6f3cd43cd8709f4368aed04cd84292ab1c380cb645aaa7d010669d70375cbe88", 16,
        )?;
        let sig = UBig::from_str_radix(
            "5197ab182e307a350b5cf3606d6e99a6f35b0d382c8330dde6e51fb6ef8ebb8c", 16,
        )?;
        let pubkey = CheetahPoint {
            x: F6lt([
                Belt::new_const(2754611494552410273),
                Belt::new_const(8599518745794843693),
                Belt::new_const(10526511002404673680),
                Belt::new_const(4830863958577994148),
                Belt::new_const(375185138577093320),
                Belt::new_const(12938930721685970739),
            ]),
            y: F6lt([
                Belt::new_const(3062714866612034253),
                Belt::new_const(15671931273416742386),
                Belt::new_const(4071440668668521568),
                Belt::new_const(7738250649524482367),
                Belt::new_const(5259065445844042557),
                Belt::new_const(8456011930642078370),
            ]),
            inf: false,
        };
        let m = [
            Belt::new_const(8),
            Belt::new_const(9),
            Belt::new_const(10),
            Belt::new_const(11),
            Belt::new_const(12),
        ];

        // Baseline: the canonical signature verifies.
        assert!(verify_affine(&pubkey, &m, &chal, &sig)?);

        let zero = UBig::from(0u32);
        // chal == 0 and sig == 0 are rejected.
        assert!(!verify_affine(&pubkey, &m, &zero, &sig)?);
        assert!(!verify_affine(&pubkey, &m, &chal, &zero)?);
        // scalar == g-order is rejected (Hoon requires `lth scalar g-order`).
        assert!(!verify_affine(&pubkey, &m, &G_ORDER, &sig)?);
        assert!(!verify_affine(&pubkey, &m, &chal, &G_ORDER)?);
        // scalar > g-order is rejected. `sig + g-order` reduces to the same
        // [sig]G group element but is out of range, so it must be rejected to
        // match Hoon.
        let sig_plus = &sig + &*G_ORDER;
        assert!(!verify_affine(&pubkey, &m, &chal, &sig_plus)?);
        let chal_plus = &chal + &*G_ORDER;
        assert!(!verify_affine(&pubkey, &m, &chal_plus, &sig)?);
        Ok(())
    }

    #[test]
    fn test_batch_verify_affine() -> Result<(), Box<dyn std::error::Error>> {
        let mut context = init_context();
        let chal = UBig::from_str_radix(
            "6f3cd43cd8709f4368aed04cd84292ab1c380cb645aaa7d010669d70375cbe88", 16,
        )?;
        let sig = UBig::from_str_radix(
            "5197ab182e307a350b5cf3606d6e99a6f35b0d382c8330dde6e51fb6ef8ebb8c", 16,
        )?;
        let pubkey = CheetahPoint {
            x: F6lt([
                Belt::new_const(2754611494552410273),
                Belt::new_const(8599518745794843693),
                Belt::new_const(10526511002404673680),
                Belt::new_const(4830863958577994148),
                Belt::new_const(375185138577093320),
                Belt::new_const(12938930721685970739),
            ]),
            y: F6lt([
                Belt::new_const(3062714866612034253),
                Belt::new_const(15671931273416742386),
                Belt::new_const(4071440668668521568),
                Belt::new_const(7738250649524482367),
                Belt::new_const(5259065445844042557),
                Belt::new_const(8456011930642078370),
            ]),
            inf: false,
        };
        let m = [
            Belt::new_const(8),
            Belt::new_const(9),
            Belt::new_const(10),
            Belt::new_const(11),
            Belt::new_const(12),
        ];

        let pubkey = pubkey.to_noun(&mut context.stack);
        let chal = Atom::from_ubig(&mut context.stack, &chal).as_noun();
        let sig = Atom::from_ubig(&mut context.stack, &sig).as_noun();
        let m = m.to_noun(&mut context.stack);
        let arg = T(&mut context.stack, &[pubkey, m, chal, sig]);
        let sample = T(&mut context.stack, &[arg, arg, arg, arg, arg, arg, D(0)]);
        assert_jet(&mut context, batch_verify_affine_jet, sample, YES);
        Ok(())
    }

    // Hand-computed `rap 5` (cat/met) reference for the faithful reconstruction.
    #[test]
    fn test_t8_to_scalar_rap5() {
        let two32 = UBig::from(1u64 << 32);
        // [1,0,...]: trailing zeros collapse -> 1
        assert_eq!(
            belt_schnorr_t8_to_ubig(&[1, 0, 0, 0, 0, 0, 0, 0].map(Belt::new_const)),
            UBig::from(1u64)
        );
        // [0,1,0,...]: leading zero has met=0, so l1 lands at position 0 -> 1
        assert_eq!(
            belt_schnorr_t8_to_ubig(&[0, 1, 0, 0, 0, 0, 0, 0].map(Belt::new_const)),
            UBig::from(1u64)
        );
        // [5,7,0,...]: both nonzero (met=1) -> 5 + 7*2^32
        assert_eq!(
            belt_schnorr_t8_to_ubig(&[5, 7, 0, 0, 0, 0, 0, 0].map(Belt::new_const)),
            UBig::from(5u64) + UBig::from(7u64) * &two32
        );
        // [5,0,7,0,...]: interior zero does not advance, so l2 lands at 2^32
        assert_eq!(
            belt_schnorr_t8_to_ubig(&[5, 0, 7, 0, 0, 0, 0, 0].map(Belt::new_const)),
            UBig::from(5u64) + UBig::from(7u64) * &two32
        );
        // a two-block limb (>= 2^32) has met=2, shifting the next limb by 64 bits
        assert_eq!(
            belt_schnorr_t8_to_ubig(&[1u64 << 33, 1, 0, 0, 0, 0, 0, 0].map(Belt::new_const)),
            UBig::from(1u64 << 33) + (UBig::from(1u64) << 64)
        );
    }

    // The deployed Hoon `?< =(scalar f6-zero)` is a no-op, so an identity sum
    // (sum.x == 0, from pubkey=A_GEN, chal==sig) must NOT error — it proceeds and
    // returns a boolean (false here), matching Hoon.
    #[test]
    fn test_verify_affine_identity_sum() -> Result<(), Box<dyn std::error::Error>> {
        let k = UBig::from(12_345u64);
        let m = [
            Belt::new_const(1),
            Belt::new_const(2),
            Belt::new_const(3),
            Belt::new_const(4),
            Belt::new_const(5),
        ];
        // sum = k*A_GEN + (-(k*A_GEN)) = identity.
        let res = verify_affine(&A_GEN, &m, &k, &k)?;
        assert!(!res);
        Ok(())
    }

    fn ubig_to_t8(scalar: &UBig) -> [Belt; 8] {
        let radix = UBig::from(1u64 << 32);
        let mut limbs = [Belt::new_const(0); 8];
        let mut x = scalar.clone();
        for limb in limbs.iter_mut() {
            let r = &x % &radix;
            *limb = Belt::try_from(u64::try_from(&r).unwrap()).expect("32-bit limb is based");
            x /= &radix;
        }
        limbs
    }

    fn signed_belt(i: u64) -> Result<BeltSignature, JetErr> {
        let m = [Belt::try_from(i).expect("based"); 5];
        let (chal, sig) = sign_affine(&[1], &m)?.expect("non-degenerate fixture");
        let arg = BeltSignature {
            pubkey: A_GEN,
            m,
            chal: ubig_to_t8(&chal),
            sig: ubig_to_t8(&sig),
        };
        assert_eq!(belt_schnorr_t8_to_ubig(&arg.chal), chal);
        assert_eq!(belt_schnorr_t8_to_ubig(&arg.sig), sig);
        Ok(arg)
    }

    #[test]
    fn belt_schnorr_hit_requires_every_operand() -> Result<(), JetErr> {
        let valid = signed_belt(0)?;
        assert!(verify_belt_signature(&valid)?);
        assert!(verify_belt_cached(&valid)?);
        assert!(verify_belt_cached(&valid)?);

        // Each mutation preserves the set index. The last two also preserve
        // the low 256 bits of the reconstructed scalar but exceed g-order.
        let mutations: [fn(&mut BeltSignature); 8] = [
            |a| a.pubkey.x.0[5] = Belt::try_from(a.pubkey.x.0[5].as_u64() ^ 1).expect("based"),
            |a| a.pubkey.y.0[5] = Belt::try_from(a.pubkey.y.0[5].as_u64() ^ 1).expect("based"),
            |a| a.pubkey.inf = true,
            |a| a.m[4] = Belt::try_from(a.m[4].as_u64() ^ 1).expect("based"),
            |a| a.chal[7] = Belt::try_from(a.chal[7].as_u64() ^ 1).expect("based"),
            |a| a.sig[7] = Belt::try_from(a.sig[7].as_u64() ^ 1).expect("based"),
            |a| a.chal[7] = Belt::try_from(a.chal[7].as_u64() | (1 << 32)).expect("based"),
            |a| a.sig[7] = Belt::try_from(a.sig[7].as_u64() | (1 << 32)).expect("based"),
        ];
        for mutate in mutations {
            let mut changed = valid;
            mutate(&mut changed);
            assert!(!verify_belt_signature(&changed)?);
            assert!(!verify_belt_cached(&changed)?);
            assert!(!verify_belt_cached(&changed)?);
        }
        Ok(())
    }

    #[test]
    fn belt_schnorr_collisions_evict_only_on_success() -> Result<(), JetErr> {
        // Force all the signatures into one set, independent of challenge bytes.
        let mut set = VerifiedBeltSet::default();
        let first = signed_belt(0)?;
        assert!(set.verify(&first)?);
        for i in 1..set.entries.len() {
            assert!(set.verify(&signed_belt(i as u64)?)?);
        }
        let mut bad = first;
        bad.m[0] = Belt::new_const(99);
        assert!(!set.verify(&bad)?);
        assert!(!set.contains(&bad));
        assert!(set.contains(&first));
        assert!(set.verify(&signed_belt(100)?)?);
        assert!(!set.contains(&first));
        assert!(set.verify(&first)?);
        Ok(())
    }

    fn belt_element(stack: &mut NockStack, arg: &BeltSignature) -> Noun {
        let pk = arg.pubkey.to_noun(stack);
        let m = arg.m.to_noun(stack);
        let chal = arg.chal.to_noun(stack);
        let sig = arg.sig.to_noun(stack);
        T(stack, &[pk, m, chal, sig])
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn belt_schnorr_warm_batch_preserves_punt_and_levy_order() -> Result<(), JetErr> {
        let mut ctx = init_context();
        let jet = belt_schnorr_batch_verify_jet;
        let arg = signed_belt(0)?;
        let valid = belt_element(&mut ctx.stack, &arg);
        let sample = T(&mut ctx.stack, &[valid, D(0)]);
        assert_jet(&mut ctx, jet, sample, YES);

        let mut invalid = arg;
        invalid.sig = [Belt::new_const(0); 8];
        let invalid = belt_element(&mut ctx.stack, &invalid);
        let malformed_pk = arg.pubkey.to_noun(&mut ctx.stack);
        let malformed_m = arg.m.to_noun(&mut ctx.stack);
        let malformed_chal = arg.chal.to_noun(&mut ctx.stack);
        let bad_sig_limbs = [
            arg.sig[0].to_noun(&mut ctx.stack),
            arg.sig[1].to_noun(&mut ctx.stack),
            arg.sig[2].to_noun(&mut ctx.stack),
            arg.sig[3].to_noun(&mut ctx.stack),
            arg.sig[4].to_noun(&mut ctx.stack),
            arg.sig[5].to_noun(&mut ctx.stack),
            arg.sig[6].to_noun(&mut ctx.stack),
            Atom::new(&mut ctx.stack, PRIME).as_noun(),
        ];
        let malformed_sig = T(&mut ctx.stack, &bad_sig_limbs);
        let malformed = T(
            &mut ctx.stack,
            &[malformed_pk, malformed_m, malformed_chal, malformed_sig],
        );
        // With both scalars 1, the last addition has equal x and
        // non-opposite, unequal y, so f6-div must fail if reached.
        let mut error = arg;
        error.pubkey.y = F6_ZERO;
        error.chal = ubig_to_t8(&UBig::from(1u32));
        error.sig = error.chal;
        let error = belt_element(&mut ctx.stack, &error);

        let sample = T(&mut ctx.stack, &[valid, invalid, malformed, D(0)]);
        assert_jet_err(&mut ctx, jet, sample, JetErr::Punt);
        let sample = T(&mut ctx.stack, &[valid, invalid, error, D(0)]);
        assert_jet(&mut ctx, jet, sample, NO);
        let sample = T(&mut ctx.stack, &[valid, error, invalid, D(0)]);
        assert_jet_err(&mut ctx, jet, sample, BAIL_EXIT);
        assert_jet_err(&mut ctx, jet, sample, BAIL_EXIT);
        Ok(())
    }

    #[test]
    #[ignore = "paired release timings after noun decode, including t8 reconstruction on misses"]
    fn belt_schnorr_verification_probe() -> Result<(), JetErr> {
        use std::hint::black_box;
        use std::time::{Duration, Instant};

        let valid = (0..16).map(signed_belt).collect::<Result<Vec<_>, _>>()?;
        let mut modified = valid.clone();
        for arg in &mut modified {
            arg.m[4] = Belt::try_from(arg.m[4].as_u64() ^ 1).expect("based");
        }
        for arg in &valid {
            assert!(verify_belt_signature(arg)?);
            assert!(verify_belt_cached(arg)?);
        }
        let methods = [verify_belt_signature, verify_belt_cached];
        for (name, batch, expected, cold) in [
            ("repeated", &valid, true, false),
            ("modified", &modified, false, false),
            ("distinct", &valid, true, true),
        ] {
            let mut times = [[Duration::ZERO; 7]; 2];
            for round in 0..7 {
                if cold {
                    VERIFIED_BELT.with_borrow_mut(|sets| sets.fill(VerifiedBeltSet::default()));
                }
                for i in [round % 2, 1 - round % 2] {
                    let start = Instant::now();
                    for arg in black_box(batch) {
                        assert_eq!(black_box(methods[i](arg)?), expected);
                    }
                    times[i][round] = start.elapsed() / batch.len() as u32;
                }
            }
            for (method, mut samples) in ["uncached", "cached"].into_iter().zip(times) {
                samples.sort_unstable();
                eprintln!(
                    "{name} {method} per signature (n=7): median {:?}, range {:?}..{:?}",
                    samples[3], samples[0], samples[6]
                );
            }
        }
        Ok(())
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_belt_schnorr_batch_verify_jet() -> Result<(), Box<dyn std::error::Error>> {
        let mut context = init_context();
        let chal = UBig::from_str_radix(
            "6f3cd43cd8709f4368aed04cd84292ab1c380cb645aaa7d010669d70375cbe88", 16,
        )?;
        let sig = UBig::from_str_radix(
            "5197ab182e307a350b5cf3606d6e99a6f35b0d382c8330dde6e51fb6ef8ebb8c", 16,
        )?;
        let pubkey = CheetahPoint {
            x: F6lt([
                Belt::new_const(2754611494552410273),
                Belt::new_const(8599518745794843693),
                Belt::new_const(10526511002404673680),
                Belt::new_const(4830863958577994148),
                Belt::new_const(375185138577093320),
                Belt::new_const(12938930721685970739),
            ]),
            y: F6lt([
                Belt::new_const(3062714866612034253),
                Belt::new_const(15671931273416742386),
                Belt::new_const(4071440668668521568),
                Belt::new_const(7738250649524482367),
                Belt::new_const(5259065445844042557),
                Belt::new_const(8456011930642078370),
            ]),
            inf: false,
        };
        let m = [
            Belt::new_const(8),
            Belt::new_const(9),
            Belt::new_const(10),
            Belt::new_const(11),
            Belt::new_const(12),
        ];

        let chal_t8 = ubig_to_t8(&chal);
        let sig_t8 = ubig_to_t8(&sig);
        // this vector has no zero 32-bit limb, so the faithful reconstruction
        // round-trips back to the original scalar.
        assert_eq!(belt_schnorr_t8_to_ubig(&chal_t8), chal);
        assert_eq!(belt_schnorr_t8_to_ubig(&sig_t8), sig);

        let pk_n = pubkey.to_noun(&mut context.stack);
        let m_n = m.to_noun(&mut context.stack);
        let chal_n = chal_t8.to_noun(&mut context.stack);
        let sig_n = sig_t8.to_noun(&mut context.stack);
        let elem = T(&mut context.stack, &[pk_n, m_n, chal_n, sig_n]);
        // a batch of two copies of a valid signature verifies.
        let sample = T(&mut context.stack, &[elem, elem, D(0)]);
        assert_jet(&mut context, belt_schnorr_batch_verify_jet, sample, YES);

        // empty batch -> levy of empty is %.y
        let empty = D(0);
        assert_jet(&mut context, belt_schnorr_batch_verify_jet, empty, YES);

        // corrupt the challenge -> the whole batch fails.
        let mut bad_chal_t8 = chal_t8;
        bad_chal_t8[0] = Belt::try_from(bad_chal_t8[0].as_u64() ^ 1).expect("based");
        let bad_chal_n = bad_chal_t8.to_noun(&mut context.stack);
        let bad_elem = T(&mut context.stack, &[pk_n, m_n, bad_chal_n, sig_n]);
        let bad_sample = T(&mut context.stack, &[elem, bad_elem, D(0)]);
        assert_jet(&mut context, belt_schnorr_batch_verify_jet, bad_sample, NO);
        Ok(())
    }

    /// Decompose a scalar into little-endian fixed-width 2^32 blocks, i.e. the
    /// `sk-as-32-bit-belts` list whose `(rep 5 _)` reconstructs the scalar.
    fn ubig_to_rep5_limbs(n: &UBig) -> Vec<u64> {
        let radix = UBig::from(1u64 << 32);
        let zero = UBig::from(0u32);
        let mut limbs = Vec::new();
        let mut x = n.clone();
        while x > zero {
            limbs.push(u64::try_from(&(&x % &radix)).unwrap());
            x /= &radix;
        }
        if limbs.is_empty() {
            limbs.push(0);
        }
        limbs
    }

    fn hex(s: &str) -> UBig {
        UBig::from_str_radix(s, 16).expect("valid hex")
    }

    //  The four signature vectors `+test-cheetah-sign` (hoon/tests/crypto/mod/
    //  cheetah.hoon) pins against the pure Hoon `+sign:affine:schnorr`. This is
    //  the byte-identical KAT for `sign_affine`: same inputs, same `[chal sig]`.
    fn sign_kats() -> Vec<(UBig, [Belt; 5], UBig, UBig)> {
        vec![
            (
                UBig::from(1u32),
                [Belt::new_const(0); 5],
                hex("4a2511e6552729502867c400116d40bc6c59b7e77eac956f7e521ad983220c32"),
                hex("4395849073d2f7e838f74abd41661f7ab09ef5f6356ffe27b3266e24f8b96ce6"),
            ),
            (
                UBig::from(8u32),
                [
                    Belt::new_const(1),
                    Belt::new_const(2),
                    Belt::new_const(3),
                    Belt::new_const(4),
                    Belt::new_const(5),
                ],
                hex("30fa095225112a75f24c26afd1d32c6bd655eab4272d5a9b83f973c45b41193"),
                hex("77fc1604219900af3330a21dd388a638f7880ad498ef6e3dd4421aeeb994ee4"),
            ),
            (
                &*G_ORDER - UBig::from(1u32),
                [
                    Belt::new_const(8),
                    Belt::new_const(9),
                    Belt::new_const(10),
                    Belt::new_const(11),
                    Belt::new_const(12),
                ],
                hex("3d177aeef7321eba9896b14417b1ed17ea0280e2c82fc0f719be77399be336f9"),
                hex("31d5dee5feb4ca7df85051d7f56b2a121bf8097c2bc668804d246fea50656402"),
            ),
            (
                hex("123456789abcdef0fedcba9876543210abcdef12"),
                [
                    Belt::new_const(100),
                    Belt::new_const(200),
                    Belt::new_const(300),
                    Belt::new_const(400),
                    Belt::new_const(500),
                ],
                hex("9eb985344b4baebed3b6bd3ef8c0b3e5036c36b34dc9e1c4d49b769b074585"),
                hex("5cbee97145fab06e427a971e0190f7d83ac4dab6af4aad8b687d8eea03a40771"),
            ),
        ]
    }

    #[test]
    fn test_sign_affine_matches_hoon_vectors() {
        for (sk, m, exp_chal, exp_sig) in sign_kats() {
            let limbs = ubig_to_rep5_limbs(&sk);
            let (chal, sig) = sign_affine(&limbs, &m)
                .expect("no jet error")
                .expect("non-degenerate signature");
            assert_eq!(chal, exp_chal, "chal mismatch for sk={sk}");
            assert_eq!(sig, exp_sig, "sig mismatch for sk={sk}");
        }
    }

    //  Every produced signature must verify under the byte-identical
    //  `verify_affine` — independent corroboration that the deterministic output
    //  is a valid signature, across small/dense/multi-limb keys and varied msgs.
    #[test]
    fn test_sign_then_verify_roundtrip() -> Result<(), JetErr> {
        let g_minus = &*G_ORDER - UBig::from(1u32);
        let scalars = [
            UBig::from(1u32),
            UBig::from(2u32),
            UBig::from(8u32),
            UBig::from(0xdead_beef_u64),
            UBig::from(1u64 << 40),
            g_minus.clone(),
            &g_minus / UBig::from(2u32),
        ];
        for (i, sk) in scalars.iter().enumerate() {
            let limbs = ubig_to_rep5_limbs(sk);
            let m = [
                Belt::try_from(i as u64).expect("based"),
                Belt::try_from(i as u64 + 7).expect("based"),
                Belt::try_from(0xffff_ffff_0000_0000 - i as u64).expect("based"),
                Belt::new_const(42),
                Belt::try_from(i as u64 * 1000).expect("based"),
            ];
            let (chal, sig) = sign_affine(&limbs, &m)?.expect("non-degenerate");
            let pubkey = ch_scal_big(sk, &A_GEN)?;
            assert!(
                verify_affine(&pubkey, &m, &chal, &sig)?,
                "signature for sk={sk} did not verify"
            );
        }
        Ok(())
    }

    //  Guards the Hoon `?>`/`?<` arms surface as `None` (the jet Punts to Hoon).
    #[test]
    fn test_sign_affine_punts_on_guard_violations() -> Result<(), JetErr> {
        let m = [
            Belt::new_const(1),
            Belt::new_const(2),
            Belt::new_const(3),
            Belt::new_const(4),
            Belt::new_const(5),
        ];
        // a limb >= 2^32 is rejected by `?> (levy ... (lth n (bex 32)))`
        assert!(sign_affine(&[1u64 << 32], &m)?.is_none());
        assert!(sign_affine(&[5, 1u64 << 33, 7], &m)?.is_none());
        // sk == 0 is rejected by `?< =(sk 0)`
        assert!(sign_affine(&[0], &m)?.is_none());
        assert!(sign_affine(&[0, 0], &m)?.is_none());
        assert!(sign_affine(&[], &m)?.is_none());
        // sk >= g-order is rejected by `?> (lth sk g-order)`
        let g_limbs = ubig_to_rep5_limbs(&G_ORDER);
        assert!(sign_affine(&g_limbs, &m)?.is_none());
        Ok(())
    }

    //  The jet wrapper end-to-end: decode `[sk-list m]`, produce `[chal sig]`.
    #[test]
    #[cfg_attr(miri, ignore)]
    fn test_sign_affine_jet() {
        let mut context = init_context();
        // sk = 8 -> sk-list ~[8]; m = [1 2 3 4 5]
        let sk_list = T(&mut context.stack, &[D(8), D(0)]);
        let m = [
            Belt::new_const(1),
            Belt::new_const(2),
            Belt::new_const(3),
            Belt::new_const(4),
            Belt::new_const(5),
        ];
        let m_noun = m.to_noun(&mut context.stack);
        let sample = T(&mut context.stack, &[sk_list, m_noun]);

        let chal = Atom::from_ubig(
            &mut context.stack,
            &hex("30fa095225112a75f24c26afd1d32c6bd655eab4272d5a9b83f973c45b41193"),
        )
        .as_noun();
        let sig = Atom::from_ubig(
            &mut context.stack,
            &hex("77fc1604219900af3330a21dd388a638f7880ad498ef6e3dd4421aeeb994ee4"),
        )
        .as_noun();
        let expected = T(&mut context.stack, &[chal, sig]);
        assert_jet(&mut context, sign_affine_jet, sample, expected);
    }

    #[test]
    fn cheetah_list_jets_punt_on_improper_list_terminator() {
        let mut context = init_context();
        let improper = D(1);
        let batch_subj = T(&mut context.stack, &[D(0), improper, D(0)]);
        assert!(matches!(
            batch_verify_affine_jet(&mut context, batch_subj),
            Err(JetErr::Punt)
        ));
        assert!(matches!(
            belt_schnorr_batch_verify_jet(&mut context, batch_subj),
            Err(JetErr::Punt)
        ));

        let m_noun = [Belt::new_const(0); 5].to_noun(&mut context.stack);
        let sign_sam = T(&mut context.stack, &[improper, m_noun]);
        let sign_subj = T(&mut context.stack, &[D(0), sign_sam, D(0)]);
        assert!(matches!(
            sign_affine_jet(&mut context, sign_subj),
            Err(JetErr::Punt)
        ));
    }

    #[test]
    fn off_curve_pubkey_returns_deterministic_bail_exit() {
        let pk = CheetahPoint {
            x: A_GEN.x,
            y: F6_ZERO,
            inf: false,
        };
        let add_res = ch_add(&A_GEN, &pk);
        assert!(matches!(
            add_res,
            Err(JetErr::Fail(nockvm::interpreter::Error::Deterministic(
                nockvm::interpreter::Mote::Exit,
                _
            )))
        ));
        let verify_res = verify_affine(
            &pk,
            &[Belt::new_const(0); 5],
            &UBig::from(1u32),
            &UBig::from(1u32),
        );
        assert!(matches!(
            verify_res,
            Err(JetErr::Fail(nockvm::interpreter::Error::Deterministic(
                nockvm::interpreter::Mote::Exit,
                _
            )))
        ));
    }
}
