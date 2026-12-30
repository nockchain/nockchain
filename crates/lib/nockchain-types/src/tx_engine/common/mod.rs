pub mod page;

use anyhow::Result;
use nockchain_math::belt::{Belt, PRIME};
use nockchain_math::crypto::cheetah::{ch_scal_big, CheetahError, CheetahPoint, A_GEN};
use nockchain_math::noun_ext::NounMathExtHandle;
use nockchain_math::zoon::zmap::ZMap;
use nockvm::noun::{Noun, NounAllocator, NounSpace, D};
use noun_serde::{NounDecode, NounDecodeError, NounEncode};
use num_bigint::BigUint;
pub use page::{BigNum, BlockId, CoinbaseSplit, Page, PageMsg, PageVersion};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Hash, NounDecode, NounEncode)]
pub struct SchnorrPubkey(pub CheetahPoint);

impl SchnorrPubkey {
    pub const BYTES_BASE58: usize = 132;

    pub fn to_base58(&self) -> Result<String, CheetahError> {
        CheetahPoint::into_base58(&self.0)
    }

    pub fn from_base58(b58: &str) -> Result<Self, CheetahError> {
        Ok(SchnorrPubkey(CheetahPoint::from_base58(b58)?))
    }

    pub fn from_secret_scalar_biguint(scalar: &BigUint) -> anyhow::Result<Self> {
        let scalar = ibig::UBig::from_be_bytes(&scalar.to_bytes_be());
        Ok(SchnorrPubkey(ch_scal_big(&scalar, &A_GEN)?))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, NounDecode, NounEncode)]
pub struct SchnorrSignature {
    pub chal: [Belt; 8],
    pub sig: [Belt; 8],
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature(pub Vec<(SchnorrPubkey, SchnorrSignature)>);

impl NounEncode for Signature {
    fn to_noun<A: NounAllocator>(&self, stack: &mut A) -> Noun {
        ZMap::try_from_entries(self.0.clone())
            .expect("signature z-map should encode")
            .to_noun(stack)
    }
}

impl NounDecode for Signature {
    fn from_noun(noun: &Noun, space: &NounSpace) -> Result<Self, NounDecodeError> {
        if let Ok(atom) = noun.in_space(space).as_atom() {
            if atom.as_u64()? == 0 {
                return Ok(Signature(Vec::new()));
            }
            return Err(NounDecodeError::Custom("signature node not a cell".into()));
        }

        let entries = nockchain_math::structs::collect_zmap_entries_strict(&noun.in_space(space))
            .map_err(|_| NounDecodeError::Custom("malformed signature z-map node".into()))?
            .into_iter()
            .map(|entry| {
                let [key, value] = entry
                    .uncell()
                    .map_err(|_| NounDecodeError::Custom("signature entry not a pair".into()))?;
                let pubkey = SchnorrPubkey::from_noun_handle(&key)?;
                let signature = SchnorrSignature::from_noun_handle(&value)?;
                Ok((pubkey, signature))
            })
            .collect::<Result<Vec<_>, NounDecodeError>>()?;

        Ok(Signature(entries))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, NounEncode, NounDecode, Serialize, Deserialize)]
pub struct BlockHeight(pub Belt);

#[derive(Debug, Clone, PartialEq, Eq, NounEncode, NounDecode, Serialize, Deserialize)]
pub struct BlockHeightDelta(pub Belt);

#[derive(Debug, Clone, PartialEq, Eq, NounDecode, NounEncode)]
pub struct Nicks(pub usize);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Version {
    V0,
    V1,
    V2,
}

impl From<Version> for u32 {
    fn from(version: Version) -> Self {
        match version {
            Version::V0 => 0,
            Version::V1 => 1,
            Version::V2 => 2,
        }
    }
}

impl From<u32> for Version {
    fn from(version: u32) -> Self {
        match version {
            0 => Version::V0,
            1 => Version::V1,
            2 => Version::V2,
            _ => panic!("Invalid version"),
        }
    }
}

impl NounEncode for Version {
    fn to_noun<A: NounAllocator>(&self, _stack: &mut A) -> Noun {
        match self {
            Version::V0 => D(0),
            Version::V1 => D(1),
            Version::V2 => D(2),
        }
    }
}

impl NounDecode for Version {
    fn from_noun(noun: &Noun, _space: &NounSpace) -> Result<Self, NounDecodeError> {
        match noun.as_atom()?.as_direct() {
            Ok(ver) if ver.data() == 0 => Ok(Version::V0),
            Ok(ver) if ver.data() == 1 => Ok(Version::V1),
            Ok(ver) if ver.data() == 2 => Ok(Version::V2),
            _ => Err(NounDecodeError::InvalidEnumVariant),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, NounEncode, NounDecode)]
pub struct Source {
    pub hash: Hash,
    pub is_coinbase: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum HashDecodeError {
    #[error("Provided base58 corresponds to a value too large to be a tip5 hash (likely a v0 pubkey instead of a v1 pkh)")]
    ProvidedValueTooLarge,
    #[error("base58 decode error: {0}")]
    Base58(#[from] bs58::decode::Error),
    #[error("expected {expected} bytes for tip5 hash, got {actual}")]
    InvalidByteLength { expected: usize, actual: usize },
    #[error("base58 string is not the canonical encoding of this tip5 hash")]
    NonCanonical,
    #[error("tip5 hash limb {index} is not based: {value}")]
    LimbNotBased { index: usize, value: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, NounDecode, NounEncode, Serialize, Deserialize)]
pub struct Hash(pub [Belt; 5]);

impl Hash {
    /// Maximum canonical base58 length of a five-limb tip5 hash (`PRIME^5 - 1 < 2^320 < 58^55`).
    pub const MAX_BASE58_LEN: usize = 55;

    pub fn to_base58(&self) -> String {
        bs58::encode(self.to_be_bytes()).into_string()
    }

    pub fn from_base58(s: &str) -> Result<Self, HashDecodeError> {
        // Reject oversized inputs in O(1) before bs58::decode (which is O(N^2)).
        // Any canonical tip5 hash encodes in at most 55 base58 characters, and no
        // multi-character canonical tip5 hash starts with '1' (a leading zero byte).
        if s.len() > Self::MAX_BASE58_LEN {
            if s.starts_with('1') {
                return Err(HashDecodeError::NonCanonical);
            }
            return Err(HashDecodeError::ProvidedValueTooLarge);
        }
        let bytes = bs58::decode(s).into_vec()?;
        let mut value = BigUint::from_bytes_be(&bytes);
        let prime = BigUint::from(PRIME);
        let mut belts = [Belt::new_const(0); 5];
        for belt in &mut belts {
            let rem = &value % &prime;
            let rem_u64: u64 = rem
                .try_into()
                .map_err(|_| HashDecodeError::ProvidedValueTooLarge)?;
            *belt = Belt::try_from(rem_u64).map_err(|_| HashDecodeError::ProvidedValueTooLarge)?;
            value /= &prime;
        }
        // A canonical tip5 hash occupies exactly five base-p limbs. Any nonzero
        // remaining quotient means the value is out of the tip5 domain (e.g. a
        // v0 pubkey) and must be rejected rather than silently truncated --
        // truncation would let many distinct base58 strings alias one digest.
        if value != BigUint::from(0u8) {
            return Err(HashDecodeError::ProvidedValueTooLarge);
        }
        let hash = Hash(belts);
        // Reject non-canonical spellings (e.g. leading-`1`/zero-byte padding)
        // that decode to the same digest: require the exact canonical encoding.
        if hash.to_base58() != s {
            return Err(HashDecodeError::NonCanonical);
        }
        Ok(hash)
    }

    /// Decode a tip5 hash from a big-endian 32-byte value using base-p decomposition.
    pub fn from_be_bytes(bytes: &[u8; 32]) -> Self {
        let mut value = BigUint::from_bytes_be(bytes);
        let prime = BigUint::from(PRIME);
        let mut belts = [Belt::new_const(0); 5];
        for belt in &mut belts {
            let rem: u64 = (&value % &prime)
                .try_into()
                .expect("remainder must fit in u64");
            *belt = Belt::try_from(rem).expect("remainder mod PRIME is based");
            value /= &prime;
        }
        Hash(belts)
    }

    /// Convert this tip5 hash to its atom representation (big integer).
    /// This is the inverse of `from_be_bytes` for values that fit in 32 bytes.
    /// Encodes limbs as a base-p number: a + b*p + c*p^2 + d*p^3 + e*p^4.
    // TODO: Unify this implementation with the digest_to_atom jet.
    pub fn to_atom(&self) -> BigUint {
        let prime = BigUint::from(PRIME);
        let mut result = BigUint::from(0u8);
        let mut power = BigUint::from(1u8);
        for belt in &self.0 {
            result += BigUint::from(belt.as_u64()) * &power;
            power *= &prime;
        }
        result
    }

    /// Convert this tip5 hash to big-endian bytes of its atom representation.
    pub fn to_be_bytes(&self) -> Vec<u8> {
        self.to_atom().to_bytes_be()
    }

    pub fn try_from_limbs(limbs: &[u64; 5]) -> Result<Self, HashDecodeError> {
        let mut belts = [Belt::zero(); 5];
        for (index, &value) in limbs.iter().enumerate() {
            belts[index] = Belt::try_from(value)
                .map_err(|_| HashDecodeError::LimbNotBased { index, value })?;
        }
        Ok(Hash(belts))
    }

    pub fn to_be_limb_bytes(&self) -> [u8; 40] {
        let limbs = self.to_array();
        let mut out = [0u8; 40];
        for (i, limb) in limbs.iter().enumerate() {
            out[i * 8..(i + 1) * 8].copy_from_slice(&limb.to_be_bytes());
        }
        out
    }

    fn decode_be_limbs(bytes: &[u8]) -> Result<[u64; 5], HashDecodeError> {
        if bytes.len() != 40 {
            return Err(HashDecodeError::InvalidByteLength {
                expected: 40,
                actual: bytes.len(),
            });
        }
        let mut limbs = [0u64; 5];
        for (i, limb) in limbs.iter_mut().enumerate() {
            let start = i * 8;
            let chunk: [u8; 8] = bytes[start..start + 8].try_into().map_err(|_| {
                HashDecodeError::InvalidByteLength {
                    expected: 40,
                    actual: bytes.len(),
                }
            })?;
            *limb = u64::from_be_bytes(chunk);
        }
        Ok(limbs)
    }

    pub fn try_from_be_limb_bytes(bytes: &[u8]) -> Result<Self, HashDecodeError> {
        let limbs = Self::decode_be_limbs(bytes)?;
        Self::try_from_limbs(&limbs)
    }

    pub fn to_array(&self) -> [u64; 5] {
        [
            self.0[0].as_u64(),
            self.0[1].as_u64(),
            self.0[2].as_u64(),
            self.0[3].as_u64(),
            self.0[4].as_u64(),
        ]
    }
}

/// Canonical wrapper for a v1 note first-name digest.
#[derive(Debug, Clone, PartialEq, Eq, Hash, NounDecode, NounEncode, Serialize, Deserialize)]
pub struct FirstName(pub Hash);

impl FirstName {
    pub fn as_hash(&self) -> &Hash {
        &self.0
    }

    pub fn into_hash(self) -> Hash {
        self.0
    }

    pub fn to_base58(&self) -> String {
        self.0.to_base58()
    }

    pub fn from_base58(s: &str) -> Result<Self, HashDecodeError> {
        Ok(Self(Hash::from_base58(s)?))
    }

    pub fn to_array(&self) -> [u64; 5] {
        self.0.to_array()
    }
}

impl From<Hash> for FirstName {
    fn from(value: Hash) -> Self {
        Self(value)
    }
}

impl From<FirstName> for Hash {
    fn from(value: FirstName) -> Self {
        value.0
    }
}

/// Peek response for the heaviest block ID.
/// Wraps `(unit (unit Hash))` - the Hoon peek response encoding.
#[derive(Debug, Clone, PartialEq, Eq, NounDecode, NounEncode)]
pub struct Heavy(pub Option<Option<Option<Hash>>>);

impl Heavy {
    /// Convert to Base58 string if the heavy block ID exists.
    pub fn to_base58(&self) -> Option<String> {
        match &self.0 {
            Some(Some(Some(hash))) => Some(hash.to_base58()),
            _ => None,
        }
    }
}

#[derive(NounEncode, NounDecode, Clone, Debug, PartialEq, Eq)]
pub struct Name {
    pub first: Hash,
    pub last: Hash,
    null: usize,
}

impl Name {
    pub fn new(first: Hash, last: Hash) -> Self {
        Self {
            first,
            last,
            null: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, NounEncode, NounDecode)]
pub struct TimelockRangeAbsolute {
    pub min: Option<BlockHeight>,
    pub max: Option<BlockHeight>,
}

impl TimelockRangeAbsolute {
    pub fn new(min: Option<BlockHeight>, max: Option<BlockHeight>) -> Self {
        let min = min.filter(|height| !height.0.is_zero());
        let max = max.filter(|height| !height.0.is_zero());
        Self { min, max }
    }

    pub fn none() -> Self {
        Self {
            min: None,
            max: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use nockchain_math::belt::{Belt, PRIME};
    use num_bigint::BigUint;

    use super::{Hash, HashDecodeError};

    fn biguint_to_be_32(value: &BigUint) -> [u8; 32] {
        let mut out = [0u8; 32];
        let bytes = value.to_bytes_be();
        assert!(
            bytes.len() <= 32,
            "expected value that fits in 32 bytes, got {} bytes",
            bytes.len()
        );
        out[32 - bytes.len()..].copy_from_slice(&bytes);
        out
    }

    #[test]
    fn tip5_be_limb_bytes_roundtrip() {
        let hash = Hash([
            Belt::new_const(1),
            Belt::new_const(2),
            Belt::new_const(3),
            Belt::new_const(4),
            Belt::new_const(5),
        ]);
        let bytes = hash.to_be_limb_bytes();
        let roundtrip = Hash::try_from_be_limb_bytes(&bytes).expect("valid be limb bytes");
        assert_eq!(hash, roundtrip);
    }

    #[test]
    fn tip5_be_limb_bytes_rejects_wrong_length() {
        let bytes = vec![0u8; 39];
        let err = Hash::try_from_be_limb_bytes(&bytes).expect_err("invalid length");
        assert!(matches!(
            err,
            HashDecodeError::InvalidByteLength {
                expected: 40,
                actual: 39
            }
        ));
    }

    #[test]
    fn tip5_try_from_limbs_and_be_limb_bytes_reject_non_based_limbs() {
        for index in 0..5 {
            for bad_value in [PRIME, u64::MAX] {
                let mut limbs = [0u64; 5];
                limbs[index] = bad_value;
                let err =
                    Hash::try_from_limbs(&limbs).expect_err("non-based limb must be rejected");
                assert!(matches!(
                    err,
                    HashDecodeError::LimbNotBased {
                        index: err_index,
                        value
                    } if err_index == index && value == bad_value
                ));

                let mut bytes = [0u8; 40];
                bytes[index * 8..(index + 1) * 8].copy_from_slice(&bad_value.to_be_bytes());
                let bytes_err = Hash::try_from_be_limb_bytes(&bytes)
                    .expect_err("non-based be limb bytes must be rejected");
                assert!(matches!(
                    bytes_err,
                    HashDecodeError::LimbNotBased {
                        index: err_index,
                        value
                    } if err_index == index && value == bad_value
                ));
            }
        }
    }

    // Base58 tip5-hash decoding must be canonical, so distinct
    // strings cannot alias the same five-limb digest.
    #[test]
    fn from_base58_rejects_non_canonical_leading_one() {
        // A known-canonical hash, then the same string with an extra leading
        // '1' (a leading zero byte): it decodes to the same digest but is not
        // the canonical spelling, so it must be rejected rather than aliased.
        let canonical = "3giXkwW4zbFhoyJu27RbP6VNiYgR6yaTfk2AYnEHvxtVaGbmcVD6jb9";
        Hash::from_base58(canonical).expect("canonical hash decodes");
        let padded = format!("1{canonical}");
        assert!(
            matches!(
                Hash::from_base58(&padded),
                Err(HashDecodeError::NonCanonical)
            ),
            "leading-'1'-padded base58 must be rejected as non-canonical"
        );
    }

    #[test]
    fn from_base58_rejects_out_of_domain_high_quotient() {
        // p^5 needs a sixth base-p limb (out of the five-limb tip5 domain). The
        // old `value > prime` check accepted it and truncated it to the all-zero
        // digest -- an alias of the empty string. It must now be rejected.
        let p5 = BigUint::from(PRIME).pow(5);
        let s = bs58::encode(p5.to_bytes_be()).into_string();
        assert!(
            matches!(
                Hash::from_base58(&s),
                Err(HashDecodeError::ProvidedValueTooLarge)
            ),
            "a value with a nonzero high quotient must be rejected, not truncated"
        );
    }

    #[test]
    fn from_base58_rejects_oversized_input_before_decoding() {
        let max_hash = Hash([Belt::new_const(PRIME - 1); 5]);
        assert!(max_hash.to_base58().len() <= Hash::MAX_BASE58_LEN);
        assert_eq!(
            Hash::from_base58(&max_hash.to_base58()).expect("max tip5 hash decodes"),
            max_hash
        );

        let oversized_high = "z".repeat(65_536);
        assert!(matches!(
            Hash::from_base58(&oversized_high),
            Err(HashDecodeError::ProvidedValueTooLarge)
        ));

        let oversized_padded = "1".repeat(65_536);
        assert!(matches!(
            Hash::from_base58(&oversized_padded),
            Err(HashDecodeError::NonCanonical)
        ));

        // Short leading-zero-padded alias ("1" + canonical "2") must also be rejected.
        let one_hash = Hash([
            Belt::new_const(1),
            Belt::new_const(0),
            Belt::new_const(0),
            Belt::new_const(0),
            Belt::new_const(0),
        ]);
        let padded_alias = format!("1{}", one_hash.to_base58());
        assert!(matches!(
            Hash::from_base58(&padded_alias),
            Err(HashDecodeError::NonCanonical)
        ));
    }

    #[test]
    fn tip5_limbs_roundtrip() {
        let test_cases = vec![
            Hash([
                Belt::new_const(0),
                Belt::new_const(0),
                Belt::new_const(0),
                Belt::new_const(0),
                Belt::new_const(0),
            ]),
            Hash([
                Belt::new_const(1),
                Belt::new_const(0),
                Belt::new_const(0),
                Belt::new_const(0),
                Belt::new_const(0),
            ]),
            Hash([
                Belt::new_const(1),
                Belt::new_const(2),
                Belt::new_const(3),
                Belt::new_const(4),
                Belt::new_const(5),
            ]),
            Hash([
                Belt::new_const(100),
                Belt::new_const(200),
                Belt::new_const(300),
                Belt::new_const(400),
                Belt::new_const(500),
            ]),
            Hash([
                Belt::new_const(PRIME - 1),
                Belt::new_const(PRIME - 1),
                Belt::new_const(PRIME - 1),
                Belt::new_const(PRIME - 1),
                Belt::new_const(PRIME - 1),
            ]),
        ];

        for original in test_cases {
            let limbs = original.to_array();
            let reconstructed = Hash::try_from_limbs(&limbs).expect("valid limbs");
            assert_eq!(original, reconstructed, "hash should roundtrip exactly");
        }
    }

    #[test]
    fn tip5_from_be_bytes_known_vectors() {
        let one = {
            let mut bytes = [0u8; 32];
            bytes[31] = 1;
            bytes
        };

        // Bridge vector with explicit bytes and limbs.
        //
        // Calculation:
        // n = 1 + 2*p + 3*p^2 + 4*p^3 + 1*p^4, where p = PRIME
        // n (32-byte big-endian) =
        // 0xfffffffc0000000dffffffe40000002dffffffce0000002cffffffe80000000b
        let bridge_limbs = [1, 2, 3, 4, 1];
        let bridge_bytes = [
            0xff, 0xff, 0xff, 0xfc, 0x00, 0x00, 0x00, 0x0d, 0xff, 0xff, 0xff, 0xe4, 0x00, 0x00,
            0x00, 0x2d, 0xff, 0xff, 0xff, 0xce, 0x00, 0x00, 0x00, 0x2c, 0xff, 0xff, 0xff, 0xe8,
            0x00, 0x00, 0x00, 0x0b,
        ];

        let prime = BigUint::from(PRIME);
        let p2 = &prime * &prime;
        let p3 = &p2 * &prime;
        let p4 = &p3 * &prime;
        let bridge_value = BigUint::from(1u64)
            + BigUint::from(2u64) * &prime
            + BigUint::from(3u64) * &p2
            + BigUint::from(4u64) * &p3
            + BigUint::from(1u64) * &p4;
        assert_eq!(
            biguint_to_be_32(&bridge_value),
            bridge_bytes,
            "bridge vector bytes should match documented base-p expansion",
        );

        let test_vectors: [([u8; 32], [u64; 5]); 2] =
            [(one, [1, 0, 0, 0, 0]), (bridge_bytes, bridge_limbs)];

        for (input, expected_limbs) in test_vectors {
            let digest = Hash::from_be_bytes(&input);
            assert_eq!(
                digest.to_array(),
                expected_limbs,
                "unexpected base-p limbs for input bytes"
            );

            let atom = digest.to_atom();
            assert_eq!(
                biguint_to_be_32(&atom),
                input,
                "bytes -> tip5 -> atom should roundtrip back to the original 32 bytes"
            );
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, NounEncode, NounDecode)]
pub struct TimelockRangeRelative {
    pub min: Option<BlockHeightDelta>,
    pub max: Option<BlockHeightDelta>,
}

impl TimelockRangeRelative {
    pub fn new(min: Option<BlockHeightDelta>, max: Option<BlockHeightDelta>) -> Self {
        let min = min.filter(|height| !height.0.is_zero());
        let max = max.filter(|height| !height.0.is_zero());
        Self { min, max }
    }

    pub fn none() -> Self {
        Self {
            min: None,
            max: None,
        }
    }
}

pub type TxId = Hash;
