use crate::interpreter::Context;
use crate::jets::bits::util::met;
use crate::jets::util::slot;
use crate::jets::{JetErr, Result};
use crate::noun::Noun;

crate::gdb!();

//  Note:   The Hoon code for these functions doesn't explicitly check key
//          sizes. However, the implementations of these functions in nockvm_crypto
//          have fixed maximum key sizes, therefore we must punt if the key is
//          too large.

pub fn jet_siva_en(context: &mut Context, subject: Noun) -> Result {
    let stack = &mut context.stack;
    let space = stack.noun_space();
    let txt = slot(subject, 6, &space)?.as_atom()?;
    let key = slot(subject, 60, &space)?.as_atom()?;
    let ads = slot(subject, 61, &space)?;

    let key_len = met(3, key, &space);
    if key_len > 32 {
        Err(JetErr::Punt)
    } else {
        let key_bytes = &mut [0u8; 32];
        let key_handle = key.in_space(&space);
        let key_ne_bytes = key_handle.as_ne_bytes();
        let copy_len = key_len.min(key_ne_bytes.len());
        key_bytes[0..copy_len].copy_from_slice(&key_ne_bytes[0..copy_len]);

        util::_siv_en::<32>(stack, key_bytes, ads, txt, &space)
    }
}

pub fn jet_siva_de(context: &mut Context, subject: Noun) -> Result {
    let stack = &mut context.stack;
    let space = stack.noun_space();
    let iv = slot(subject, 12, &space)?.as_atom()?;
    let len = slot(subject, 26, &space)?.as_atom()?;
    let txt = slot(subject, 27, &space)?.as_atom()?;
    let key = slot(subject, 60, &space)?.as_atom()?;
    let ads = slot(subject, 61, &space)?;

    let key_len = met(3, key, &space);
    if key_len > 32 {
        Err(JetErr::Punt)
    } else {
        let key_bytes = &mut [0u8; 32];
        let key_handle = key.in_space(&space);
        let key_ne_bytes = key_handle.as_ne_bytes();
        let copy_len = key_len.min(key_ne_bytes.len());
        key_bytes[0..copy_len].copy_from_slice(&key_ne_bytes[0..copy_len]);

        util::_siv_de::<32>(stack, key_bytes, ads, iv, len, txt, &space)
    }
}

pub fn jet_sivb_en(context: &mut Context, subject: Noun) -> Result {
    let stack = &mut context.stack;
    let space = stack.noun_space();
    let txt = slot(subject, 6, &space)?.as_atom()?;
    let key = slot(subject, 60, &space)?.as_atom()?;
    let ads = slot(subject, 61, &space)?;

    let key_len = met(3, key, &space);
    if key_len > 48 {
        Err(JetErr::Punt)
    } else {
        let key_bytes = &mut [0u8; 48];
        let key_handle = key.in_space(&space);
        let key_ne_bytes = key_handle.as_ne_bytes();
        let copy_len = key_len.min(key_ne_bytes.len());
        key_bytes[0..copy_len].copy_from_slice(&key_ne_bytes[0..copy_len]);

        util::_siv_en::<48>(stack, key_bytes, ads, txt, &space)
    }
}

pub fn jet_sivb_de(context: &mut Context, subject: Noun) -> Result {
    let stack = &mut context.stack;
    let space = stack.noun_space();
    let iv = slot(subject, 12, &space)?.as_atom()?;
    let len = slot(subject, 26, &space)?.as_atom()?;
    let txt = slot(subject, 27, &space)?.as_atom()?;
    let key = slot(subject, 60, &space)?.as_atom()?;
    let ads = slot(subject, 61, &space)?;

    let key_len = met(3, key, &space);
    if key_len > 48 {
        Err(JetErr::Punt)
    } else {
        let key_bytes = &mut [0u8; 48];
        let key_handle = key.in_space(&space);
        let key_ne_bytes = key_handle.as_ne_bytes();
        let copy_len = key_len.min(key_ne_bytes.len());
        key_bytes[0..copy_len].copy_from_slice(&key_ne_bytes[0..copy_len]);

        util::_siv_de::<48>(stack, key_bytes, ads, iv, len, txt, &space)
    }
}

pub fn jet_sivc_en(context: &mut Context, subject: Noun) -> Result {
    let stack = &mut context.stack;
    let space = stack.noun_space();
    let txt = slot(subject, 6, &space)?.as_atom()?;
    let key = slot(subject, 60, &space)?.as_atom()?;
    let ads = slot(subject, 61, &space)?;

    let key_len = met(3, key, &space);
    if key_len > 64 {
        Err(JetErr::Punt)
    } else {
        let key_bytes = &mut [0u8; 64];
        let key_handle = key.in_space(&space);
        let key_ne_bytes = key_handle.as_ne_bytes();
        let copy_len = key_len.min(key_ne_bytes.len());
        key_bytes[0..copy_len].copy_from_slice(&key_ne_bytes[0..copy_len]);

        util::_siv_en::<64>(stack, key_bytes, ads, txt, &space)
    }
}

pub fn jet_sivc_de(context: &mut Context, subject: Noun) -> Result {
    let stack = &mut context.stack;
    let space = stack.noun_space();
    let iv = slot(subject, 12, &space)?.as_atom()?;
    let len = slot(subject, 26, &space)?.as_atom()?;
    let txt = slot(subject, 27, &space)?.as_atom()?;
    let key = slot(subject, 60, &space)?.as_atom()?;
    let ads = slot(subject, 61, &space)?;

    let key_len = met(3, key, &space);
    if key_len > 64 {
        Err(JetErr::Punt)
    } else {
        let key_bytes = &mut [0u8; 64];
        let key_handle = key.in_space(&space);
        let key_ne_bytes = key_handle.as_ne_bytes();
        let copy_len = key_len.min(key_ne_bytes.len());
        key_bytes[0..copy_len].copy_from_slice(&key_ne_bytes[0..copy_len]);

        util::_siv_de::<64>(stack, key_bytes, ads, iv, len, txt, &space)
    }
}

mod util {
    use std::result;

    use nockvm_crypto::aes_siv::{ac_aes_siv_de, ac_aes_siv_en, Error as AesSivError};

    use crate::jets::bits::util::met;
    use crate::jets::util::{bite_to_word, BAIL_FAIL};
    use crate::jets::{JetErr, Result};
    use crate::mem::NockStack;
    use crate::noun::{Atom, IndirectAtom, Noun, NounSpace, D, T};

    /// Copies a proper noun list of associated-data atoms into byte buffers
    /// sized strictly to each atom's `met(3, ad)` byte length.
    fn _allocate_ads(mut ads: Noun, space: &NounSpace) -> result::Result<Vec<Vec<u8>>, JetErr> {
        let mut items = Vec::new();
        loop {
            if unsafe { ads.raw_equals(&D(0)) } {
                return Ok(items);
            }
            let cell = ads.in_space(space).as_cell()?;
            let head = cell.head().as_atom()?;
            let len = met(3, head.atom(), space);
            let _ = bite_to_word(3, len)?;
            let bytes = head.as_ne_bytes();
            let mut buf = vec![0u8; len];
            let copy_len = len.min(bytes.len());
            buf[..copy_len].copy_from_slice(&bytes[..copy_len]);
            items.push(buf);
            ads = cell.tail().noun();
        }
    }

    pub(super) fn _siv_en<const N: usize>(
        stack: &mut NockStack,
        key: &mut [u8; N],
        ads: Noun,
        txt: Atom,
        space: &NounSpace,
    ) -> Result {
        let mut ad_bufs = _allocate_ads(ads, space)?;
        let mut siv_data: Vec<&mut [u8]> = ad_bufs.iter_mut().map(Vec::as_mut_slice).collect();

        let txt_len = met(3, txt, space);
        let _ = bite_to_word(3, txt_len)?;

        unsafe {
            let (mut iv, iv_bytes) = IndirectAtom::new_raw_mut_bytearray::<16, NockStack>(stack);

            if txt_len == 0 {
                ac_aes_siv_en::<N>(key, &mut [], &mut siv_data, iv_bytes, &mut [])
                    .map_err(|_| JetErr::Punt)?;
                Ok(T(
                    stack,
                    &[iv.normalize_as_atom(space).as_noun(), D(0), D(0)],
                ))
            } else {
                let (_txt_ida, txt_bytes) = IndirectAtom::new_raw_mut_bytes(stack, txt_len);
                let txt_handle = txt.in_space(space);
                let txt_ne_bytes = txt_handle.as_ne_bytes();
                let copy_len = txt_len.min(txt_ne_bytes.len());
                txt_bytes[..copy_len].copy_from_slice(&txt_ne_bytes[..copy_len]);
                let (mut out_atom, out_bytes) = IndirectAtom::new_raw_mut_bytes(stack, txt_len);
                ac_aes_siv_en::<N>(key, txt_bytes, &mut siv_data, iv_bytes, out_bytes)
                    .map_err(|_| JetErr::Punt)?;
                let len_noun = Atom::new(stack, txt_len as u64).as_noun();
                Ok(T(
                    stack,
                    &[
                        iv.normalize_as_atom(space).as_noun(),
                        len_noun,
                        out_atom.normalize_as_atom(space).as_noun(),
                    ],
                ))
            }
        }
    }

    pub(super) fn _siv_de<const N: usize>(
        stack: &mut NockStack,
        key: &mut [u8; N],
        ads: Noun,
        iv: Atom,
        len: Atom,
        txt: Atom,
        space: &NounSpace,
    ) -> Result {
        let txt_len = match len.as_direct() {
            Ok(direct) => usize::try_from(direct.data()).map_err(|_| BAIL_FAIL)?,
            Err(_) => return Err(BAIL_FAIL),
        };
        let _ = bite_to_word(3, txt_len)?;

        let iv_len = met(3, iv, space);
        if iv_len > 16 {
            return Ok(D(0));
        }
        let iv_bytes = &mut [0u8; 16];
        let iv_handle = iv.in_space(space);
        let iv_ne_bytes = iv_handle.as_ne_bytes();
        let iv_copy_len = iv_len.min(iv_ne_bytes.len());
        iv_bytes[..iv_copy_len].copy_from_slice(&iv_ne_bytes[..iv_copy_len]);

        let actual_txt_len = met(3, txt, space);
        if actual_txt_len > txt_len {
            return Err(JetErr::Punt);
        }

        let mut ad_bufs = _allocate_ads(ads, space)?;
        let mut siv_data: Vec<&mut [u8]> = ad_bufs.iter_mut().map(Vec::as_mut_slice).collect();

        unsafe {
            if txt_len == 0 {
                match ac_aes_siv_de::<N>(key, &mut [], &mut siv_data, iv_bytes, &mut []) {
                    Ok(()) => Ok(T(stack, &[D(0), D(0)])),
                    Err(AesSivError::CipherNotAuthentic) => Ok(D(0)),
                    Err(_) => Err(JetErr::Punt),
                }
            } else {
                let (mut out_atom, out_bytes) = IndirectAtom::new_raw_mut_bytes(stack, txt_len);
                let (_txt_ida, txt_bytes) = IndirectAtom::new_raw_mut_bytes(stack, txt_len);
                let txt_handle = txt.in_space(space);
                let txt_ne_bytes = txt_handle.as_ne_bytes();
                let txt_copy_len = actual_txt_len.min(txt_ne_bytes.len());
                txt_bytes[..txt_copy_len].copy_from_slice(&txt_ne_bytes[..txt_copy_len]);
                match ac_aes_siv_de::<N>(key, txt_bytes, &mut siv_data, iv_bytes, out_bytes) {
                    Ok(()) => Ok(T(
                        stack,
                        &[D(0), out_atom.normalize_as_atom(space).as_noun()],
                    )),
                    Err(AesSivError::CipherNotAuthentic) => Ok(D(0)),
                    Err(_) => Err(JetErr::Punt),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use ibig::ubig;

    use super::*;
    use crate::jets::util::test::{assert_noun_eq, init_context, A};
    use crate::jets::Jet;
    use crate::mem::NockStack;
    use crate::noun::{Cell, D, T};

    pub(super) fn assert_jet_in_door(
        c: &mut Context,
        jet: Jet,
        sam: &[fn(&mut NockStack) -> Noun], // regular sample
        ctx: &[fn(&mut NockStack) -> Noun], // door sample as context
        res: Noun,
    ) {
        let sam: Vec<Noun> = sam.iter().map(|f| f(&mut c.stack)).collect();
        let ctx: Vec<Noun> = ctx.iter().map(|f| f(&mut c.stack)).collect();
        let sam = if sam.len() > 1 {
            T(&mut c.stack, &sam)
        } else {
            sam[0]
        };
        let ctx = if ctx.len() > 1 {
            T(&mut c.stack, &ctx)
        } else {
            ctx[0]
        };
        let pay = Cell::new(&mut c.stack, sam, ctx).as_noun();
        let sbj = Cell::new(&mut c.stack, D(0), pay).as_noun();
        // std::io::stderr().flush().unwrap_or_else(|| panic!("Panicked at {}:{} (git sha: {:?})", file!(), line!(), option_env!("GIT_SHA")));
        let jet_res = jet(c, sbj).unwrap_or_else(|err| {
            panic!(
                "Panicked with {err:?} at {}:{} (git sha: {:?})",
                file!(),
                line!(),
                option_env!("GIT_SHA")
            )
        });
        // std::io::stderr().flush().unwrap_or_else(|| panic!("Panicked at {}:{} (git sha: {:?})", file!(), line!(), option_env!("GIT_SHA")));
        assert_noun_eq(&mut c.stack, jet_res, res);
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    pub(super) fn test_siva_en() {
        let c = &mut init_context();
        /*
        > (~(en siva:aes:crypto [key=0x0 vec=~]) txt=0x0)
        [p=0xb0f7.a0df.be76.c85b.5e29.bb31.aaec.fc77 q=0 r=0x0]
         */
        fn sample(_s: &mut NockStack) -> Noun {
            D(0)
        }
        fn context(s: &mut NockStack) -> Noun {
            let sample = T(s, &[D(0), D(0)]);
            T(s, &[D(0), sample, D(0)])
        }

        let siv = A(&mut c.stack, &ubig!(0xb0f7a0dfbe76c85b5e29bb31aaecfc77));
        let res = T(&mut c.stack, &[siv, D(0), D(0x0)]);
        assert_jet_in_door(c, jet_siva_en, &[sample], &[context], res);

        /* RFC 5297
         * https://datatracker.ietf.org/doc/html/rfc5297#appendix-A
         */
        fn gate_sample(s: &mut NockStack) -> Noun {
            A(s, &ubig!(0x112233445566778899aabbccddee))
        }
        fn gate_context(s: &mut NockStack) -> Noun {
            let key = A(
                s,
                &ubig!(_0xfffefdfcfbfaf9f8f7f6f5f4f3f2f1f0f0f1f2f3f4f5f6f7f8f9fafbfcfdfeff),
            );
            let a = A(
                s,
                &ubig!(_0x101112131415161718191a1b1c1d1e1f2021222324252627),
            );
            let vec = T(s, &[a, D(0)]);
            let sample = T(s, &[key, vec]);
            T(s, &[D(0), sample, D(0)])
        }
        let iv = A(&mut c.stack, &ubig!(0x85632d07c6e8f37f950acd320a2ecc93));
        let len = D(14);
        let cyp = A(&mut c.stack, &ubig!(0x40c02b9690c4dc04daef7f6afe5c));
        let res = T(&mut c.stack, &[iv, len, cyp]);
        assert_jet_in_door(c, jet_siva_en, &[gate_sample], &[gate_context], res);
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    pub(super) fn test_sivb_en() {
        let c = &mut init_context();

        /*
        > (~(en sivb:aes:crypto [key=0x0 vec=~]) txt=0x0)
        [p=0x8fb.4085.a9b9.3662.ab44.f911.e47e.9ccd q=0 r=0x0]
         */
        fn sample(_s: &mut NockStack) -> Noun {
            D(0)
        }
        fn context(s: &mut NockStack) -> Noun {
            let sample = T(s, &[D(0), D(0)]);
            T(s, &[D(0), sample, D(0)])
        }

        let siv = A(&mut c.stack, &ubig!(0x8fb4085a9b93662ab44f911e47e9ccd));
        let res = T(&mut c.stack, &[siv, D(0), D(0x0)]);
        assert_jet_in_door(c, jet_sivb_en, &[sample], &[context], res);

        /* RFC 5297
         * https://datatracker.ietf.org/doc/html/rfc5297#appendix-A
         */
        fn gate_sample(s: &mut NockStack) -> Noun {
            A(s, &ubig!(0x112233445566778899aabbccddee))
        }
        fn gate_context(s: &mut NockStack) -> Noun {
            let key = A(s, &ubig!(_0xfffefdfcfbfaf9f8f7f6f5f4f3f2f1f0f0f1f2f3f4f5f6f7f8f9fafbfcfdfeff00112233445566778899aabbccddeeff));
            let a = A(
                s,
                &ubig!(_0x101112131415161718191a1b1c1d1e1f2021222324252627),
            );
            let vec = T(s, &[a, D(0)]);
            let sample = T(s, &[key, vec]);
            T(s, &[D(0), sample, D(0)])
        }
        let iv = A(&mut c.stack, &ubig!(0x89e869b93256785154f0963962fe0740));
        let len = D(14);
        let cyp = A(&mut c.stack, &ubig!(0xf313e667b56478a032b9913e923c));
        let res = T(&mut c.stack, &[iv, len, cyp]);
        assert_jet_in_door(c, jet_sivb_en, &[gate_sample], &[gate_context], res);
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    pub(super) fn test_sivc_en() {
        let c = &mut init_context();

        /*
        > (~(en sivc:aes:crypto [key=0x0 vec=~]) txt=0x0)
        [p=0x2c6a.abc5.bb25.1140.e221.d70b.fb31.c519 q=0 r=0x0]
         */
        fn sample(_s: &mut NockStack) -> Noun {
            D(0)
        }
        fn context(s: &mut NockStack) -> Noun {
            let sample = T(s, &[D(0), D(0)]);
            T(s, &[D(0), sample, D(0)])
        }

        let siv = A(&mut c.stack, &ubig!(0x2c6aabc5bb251140e221d70bfb31c519));
        let res = T(&mut c.stack, &[siv, D(0), D(0x0)]);
        assert_jet_in_door(c, jet_sivc_en, &[sample], &[context], res);

        /* RFC 5297
         * https://datatracker.ietf.org/doc/html/rfc5297#appendix-A
         */
        fn gate_sample(s: &mut NockStack) -> Noun {
            A(s, &ubig!(0x112233445566778899aabbccddee))
        }
        fn gate_context(s: &mut NockStack) -> Noun {
            let key = A(s, &ubig!(_0xfffefdfcfbfaf9f8f7f6f5f4f3f2f1f0f0f1f2f3f4f5f6f7f8f9fafbfcfdfeff00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff));
            let a = A(
                s,
                &ubig!(_0x101112131415161718191a1b1c1d1e1f2021222324252627),
            );
            let vec = T(s, &[a, D(0)]);
            let sample = T(s, &[key, vec]);
            T(s, &[D(0), sample, D(0)])
        }
        let iv = A(&mut c.stack, &ubig!(0x724dfb2eaf94dbb19b0ba3a299a0801e));
        let len = D(14);
        let cyp = A(&mut c.stack, &ubig!(0x1206291a35ad3db0212773440fd0));
        let res = T(&mut c.stack, &[iv, len, cyp]);
        assert_jet_in_door(c, jet_sivc_en, &[gate_sample], &[gate_context], res);
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    pub(super) fn test_siva_de() {
        let c = &mut init_context();

        /* RFC 5297
         * https://datatracker.ietf.org/doc/html/rfc5297#appendix-A
         */
        fn gate_sample(s: &mut NockStack) -> Noun {
            let iv = A(s, &ubig!(0x85632d07c6e8f37f950acd320a2ecc93));
            let len = D(14);
            let cyp = A(s, &ubig!(0x40c02b9690c4dc04daef7f6afe5c));
            T(s, &[iv, len, cyp])
        }
        fn gate_context(s: &mut NockStack) -> Noun {
            let key = A(
                s,
                &ubig!(_0xfffefdfcfbfaf9f8f7f6f5f4f3f2f1f0f0f1f2f3f4f5f6f7f8f9fafbfcfdfeff),
            );
            let a = A(
                s,
                &ubig!(_0x101112131415161718191a1b1c1d1e1f2021222324252627),
            );
            let vec = T(s, &[a, D(0)]);
            let sample = T(s, &[key, vec]);
            T(s, &[D(0), sample, D(0)])
        }
        let txt = A(&mut c.stack, &ubig!(0x112233445566778899aabbccddee));
        let res = T(&mut c.stack, &[D(0), txt]);
        assert_jet_in_door(c, jet_siva_de, &[gate_sample], &[gate_context], res);
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    pub(super) fn test_sivb_de() {
        let c = &mut init_context();

        /* RFC 5297
         * https://datatracker.ietf.org/doc/html/rfc5297#appendix-A
         */
        fn gate_sample(s: &mut NockStack) -> Noun {
            let iv = A(s, &ubig!(0x89e869b93256785154f0963962fe0740));
            let len = D(14);
            let cyp = A(s, &ubig!(0xf313e667b56478a032b9913e923c));
            T(s, &[iv, len, cyp])
        }
        fn gate_context(s: &mut NockStack) -> Noun {
            let key = A(s, &ubig!(_0xfffefdfcfbfaf9f8f7f6f5f4f3f2f1f0f0f1f2f3f4f5f6f7f8f9fafbfcfdfeff00112233445566778899aabbccddeeff));
            let a = A(
                s,
                &ubig!(_0x101112131415161718191a1b1c1d1e1f2021222324252627),
            );
            let vec = T(s, &[a, D(0)]);
            let sample = T(s, &[key, vec]);
            T(s, &[D(0), sample, D(0)])
        }
        let txt = A(&mut c.stack, &ubig!(0x112233445566778899aabbccddee));
        let res = T(&mut c.stack, &[D(0), txt]);
        assert_jet_in_door(c, jet_sivb_de, &[gate_sample], &[gate_context], res);
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    pub(super) fn test_sivc_de() {
        let c = &mut init_context();

        /* RFC 5297
         * https://datatracker.ietf.org/doc/html/rfc5297#appendix-A
         */
        fn gate_sample(s: &mut NockStack) -> Noun {
            let iv = A(s, &ubig!(0x724dfb2eaf94dbb19b0ba3a299a0801e));
            let len = D(14);
            let cyp = A(s, &ubig!(0x1206291a35ad3db0212773440fd0));
            T(s, &[iv, len, cyp])
        }
        fn gate_context(s: &mut NockStack) -> Noun {
            let key = A(s, &ubig!(_0xfffefdfcfbfaf9f8f7f6f5f4f3f2f1f0f0f1f2f3f4f5f6f7f8f9fafbfcfdfeff00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff));
            let a = A(
                s,
                &ubig!(_0x101112131415161718191a1b1c1d1e1f2021222324252627),
            );
            let vec = T(s, &[a, D(0)]);
            let sample = T(s, &[key, vec]);
            T(s, &[D(0), sample, D(0)])
        }
        let txt = A(&mut c.stack, &ubig!(0x112233445566778899aabbccddee));
        let res = T(&mut c.stack, &[D(0), txt]);
        assert_jet_in_door(c, jet_sivc_de, &[gate_sample], &[gate_context], res);
    }

    #[test]
    fn test_siva_de_short_iv_and_unauthentic_returns_none() {
        let c = &mut init_context();
        fn sample(s: &mut NockStack) -> Noun {
            T(s, &[D(1), D(14), D(0)])
        }
        fn context(s: &mut NockStack) -> Noun {
            let sample = T(s, &[D(0), D(0)]);
            T(s, &[D(0), sample, D(0)])
        }
        assert_jet_in_door(c, jet_siva_de, &[sample], &[context], D(0));
    }
}
