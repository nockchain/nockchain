use std::collections::BTreeMap;
use std::convert::TryFrom;

use nockchain_math::belt::{based_check, Belt};
use nockchain_math::convert::poly_noun_has_exact_shape;
use nockchain_math::felt::Felt;
use nockchain_math::mary::Mary;
use nockchain_math::noun_ext::{AtomMathExt, NounMathExt};
use nockchain_math::poly::{BPolySlice, BPolyVec, FPolySlice, FPolyVec};
use nockchain_math::shape::do_leaf_sequence;
use nockchain_math::structs::{HoonList, HoonMapIter};
use nockvm::ext::AtomExt;
use nockvm::jets::util::{slot, BAIL_FAIL};
use nockvm::jets::JetErr;
use nockvm::noun::{Atom, Noun, NounAllocator, NounSpace, T};
use nockvm_macros::tas;
use noun_serde::{NounDecode, NounDecodeError, NounEncode};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProofData {
    MRoot {
        p: [u64; 5],
    },
    Puzzle {
        com: [u64; 5],
        nonce: [u64; 5],
        len: u64,
        leaf: Vec<u64>,
        dyck: Vec<u64>,
    },
    Codeword(FPolyVec),
    Terms(BPolyVec),
    MPath(ProofPath),
    MPathBf(ProofPathBf),
    CompM {
        p: [u64; 5],
        num: u64,
    },
    Evals(FPolyVec),
    Heights(Vec<u64>),
    Poly(BPolyVec),
}

#[derive(Debug, Clone, PartialEq, Eq, NounEncode, NounDecode)]
pub struct ProofPath {
    pub leaf: FPolyVec,
    pub path: Vec<[u64; 5]>,
}

#[derive(Debug, Clone, PartialEq, Eq, NounEncode, NounDecode)]
pub struct ProofPathBf {
    pub leaf: BPolyVec,
    pub path: Vec<[u64; 5]>,
}

#[derive(Debug, Clone, PartialEq, Eq, NounEncode)]
pub struct Proof {
    pub version: ProofVersion,
    pub objects: Vec<ProofData>,
    pub hashes: Vec<[u64; 5]>,
    pub read_index: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProofVersion {
    V0,
    V1,
    V2,
    V3,
    V5,
}

impl ProofVersion {
    pub(crate) const fn uses_hardened_rules(self) -> bool {
        matches!(self, Self::V3 | Self::V5)
    }
}

fn proof_arrays_have_exact_shape(objects_noun: Noun, space: &NounSpace) -> bool {
    let Ok(objects) = HoonList::try_from(objects_noun, space) else {
        return false;
    };
    for object in objects {
        let Ok(cell) = object.in_space(space).as_cell() else {
            return false;
        };
        let Ok(tag) = cell.head().as_atom().and_then(|atom| atom.as_u64()) else {
            return false;
        };
        let tail = cell.tail().noun();
        let valid = match tag {
            tas!(b"codeword") | tas!(b"evals") => poly_noun_has_exact_shape::<Felt>(&tail, space),
            tas!(b"terms") | tas!(b"poly") => poly_noun_has_exact_shape::<Belt>(&tail, space),
            tas!(b"m-path") => {
                let Ok([leaf, _path]) = tail.uncell(space) else {
                    return false;
                };
                poly_noun_has_exact_shape::<Felt>(&leaf, space)
            }
            tas!(b"m-pathbf") => {
                let Ok([leaf, _path]) = tail.uncell(space) else {
                    return false;
                };
                poly_noun_has_exact_shape::<Belt>(&leaf, space)
            }
            _ => true,
        };
        if !valid {
            return false;
        }
    }
    true
}

impl NounDecode for Proof {
    fn from_noun(noun: &Noun, space: &NounSpace) -> Result<Self, NounDecodeError> {
        let [version_noun, objects_noun, hashes_noun, read_index_noun] = noun.uncell(space)?;
        let version = ProofVersion::from_noun(&version_noun, space)?;
        if version.uses_hardened_rules() && !proof_arrays_have_exact_shape(objects_noun, space) {
            return Err(NounDecodeError::Custom(
                "hardened proof contains a noncanonical array encoding".to_string(),
            ));
        }
        let hashes = Vec::<[u64; 5]>::from_noun(&hashes_noun, space)?;
        for digest in &hashes {
            ensure_based_slice(digest, "proof cached hash")?;
        }
        Ok(Self {
            version,
            objects: Vec::<ProofData>::from_noun(&objects_noun, space)?,
            hashes,
            read_index: u32::from_noun(&read_index_noun, space)?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, NounEncode, NounDecode)]
pub struct MerkHeap {
    pub height: u32,
    pub root: [u64; 5],
    pub m: Mary,
}

#[derive(Debug, Clone, PartialEq, NounEncode, NounDecode)]
pub struct CodewordCommitment {
    pub polys: Vec<Mary>,
    pub codewords: Mary,
    pub merk_heap: MerkHeap,
}

#[derive(Debug, Clone, PartialEq, Eq, NounEncode, NounDecode)]
pub struct TableHeader {
    pub name: String,
    pub field: u64,
    pub base_width: u32,
    pub ext_width: u32,
    pub mega_ext_width: u32,
    pub full_width: u32,
    pub num_randomizers: u32,
}

#[derive(Debug, Clone, PartialEq, NounEncode, NounDecode)]
pub struct TableMary {
    pub header: TableHeader,
    pub mary: Mary,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnapshotNoun {
    Atom(Vec<u8>),
    Cell(Box<SnapshotNoun>, Box<SnapshotNoun>),
}

#[derive(Clone, PartialEq)]
pub struct ProofSnapshot {
    pub format: u64,
    pub extension_commitment: CodewordCommitment,
    pub transcript: Proof,
    pub table_count: u32,
    pub base_commitment: CodewordCommitment,
    pub tables: Vec<TableMary>,
    pub first_round_challenges: Vec<Belt>,
    pub subject: SnapshotNoun,
    pub formula: SnapshotNoun,
    pub computation_result: SnapshotNoun,
    pub heights: Vec<u64>,
    pub extra_constraint_count: u32,
    pub proof_version: ProofVersion,
    pub constraints: SnapshotNoun,
    pub constraint_counts: SnapshotNoun,
}

#[derive(Debug, Clone, PartialEq, Eq, NounEncode, NounDecode)]
pub struct ProofStreamRange {
    pub start: u64,
    pub end: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, NounEncode, NounDecode)]
pub struct ProofStreamContext {
    pub total: u64,
    pub digest: [u64; 5],
}

#[derive(Debug, Clone, PartialEq, Eq, NounEncode, NounDecode)]
pub struct ProofStreamWindow {
    pub format: u64,
    pub proof_version: ProofVersion,
    pub range: ProofStreamRange,
    pub objects: Vec<ProofData>,
    pub context: ProofStreamContext,
}

pub struct Constraints(pub ProofMap<usize, MPDenseConstraints>);
#[cfg_attr(test, derive(PartialEq))]
pub struct ConstraintsSlice<'a>(pub ProofMap<usize, MPDenseConstraintsSlice<'a>>);
pub struct IndexBPolyMap<'a>(pub ProofMap<usize, &'a [Belt]>);
pub struct IndexFPolyMap<'a>(pub ProofMap<usize, &'a [Felt]>);
pub struct IndexBeltMap(pub ProofMap<usize, Belt>);
pub struct IndexFeltMap(pub ProofMap<usize, Felt>);
pub struct MPDenseConstraints {
    pub boundary: Vec<ConstraintData>,
    pub row: Vec<ConstraintData>,
    pub transition: Vec<ConstraintData>,
    pub terminal: Vec<ConstraintData>,
    pub extra: Vec<ConstraintData>,
}

#[cfg_attr(test, derive(PartialEq))]
pub struct MPDenseConstraintsSlice<'a> {
    pub boundary: Vec<ConstraintDataSlice<'a>>,
    pub row: Vec<ConstraintDataSlice<'a>>,
    pub transition: Vec<ConstraintDataSlice<'a>>,
    pub terminal: Vec<ConstraintDataSlice<'a>>,
    pub extra: Vec<ConstraintDataSlice<'a>>,
}

impl Constraints {
    pub fn to_slice(&self) -> ConstraintsSlice<'_> {
        ConstraintsSlice(self.0.iter().map(|(k, v)| (*k, v.to_slice())).collect())
    }
}

impl MPDenseConstraints {
    pub fn to_slice(&self) -> MPDenseConstraintsSlice<'_> {
        MPDenseConstraintsSlice {
            boundary: self
                .boundary
                .iter()
                .map(|x| x.to_slice())
                .collect::<Vec<_>>(),
            row: self.row.iter().map(|x| x.to_slice()).collect::<Vec<_>>(),
            transition: self
                .transition
                .iter()
                .map(|x| x.to_slice())
                .collect::<Vec<_>>(),
            terminal: self
                .terminal
                .iter()
                .map(|x| x.to_slice())
                .collect::<Vec<_>>(),
            extra: self.extra.iter().map(|x| x.to_slice()).collect::<Vec<_>>(),
        }
    }
}

pub struct ConstraintData {
    pub constraint: MPUltra,
    pub degs: Vec<u64>,
}

#[cfg_attr(test, derive(PartialEq))]
pub struct ConstraintDataSlice<'a> {
    pub constraint: MPUltraSlice<'a>,
    pub degs: Vec<u64>,
}

impl ConstraintData {
    pub fn to_slice(&self) -> ConstraintDataSlice<'_> {
        ConstraintDataSlice {
            constraint: self.constraint.to_slice(),
            degs: self.degs.clone(),
        }
    }
}

pub struct Counts {
    pub boundary: usize,
    pub row: usize,
    pub transition: usize,
    pub terminal: usize,
    pub extra: usize,
}

pub type ProofMap<K, V> = BTreeMap<K, V>;
// pub type ProofMap<K, V> = std::collections::HashMap<K, V>;

pub struct CountMap(pub ProofMap<usize, Counts>);

const TYP_LEN: usize = 3;
const IDX_LEN: usize = 10;

#[cfg_attr(test, derive(PartialEq))]
pub enum MPUltraSlice<'a> {
    Mega(MPMegaSlice<'a>),
    Comp(MPCompSlice<'a>),
}
pub enum MPUltra {
    Mega(MPMega),
    Comp(MPComp),
}

impl MPUltra {
    pub fn to_slice(&self) -> MPUltraSlice<'_> {
        match self {
            MPUltra::Mega(mega) => MPUltraSlice::Mega(mega.to_slice()),
            MPUltra::Comp(comp) => MPUltraSlice::Comp(comp.to_slice()),
        }
    }
}

#[derive(PartialEq, Debug)]
pub enum ConstraintMegaTyp {
    CON = 0,
    VAR = 1,
    RND = 2,
    DYN = 3,
    COM = 4,
}

#[derive(Debug)]
pub struct Mega {
    pub typ: ConstraintMegaTyp,
    pub idx: usize,
    pub exp: u64,
}

#[cfg_attr(test, derive(PartialEq))]
#[derive(Clone)]
pub struct MPMegaSlice<'a>(Vec<(&'a [Belt], Belt)>);
pub struct MPMega(pub ProofMap<BPolyVec, Belt>);

impl MPMega {
    pub fn to_slice(&self) -> MPMegaSlice<'_> {
        MPMegaSlice(self.0.iter().map(|(k, v)| (&k.0[..], *v)).collect())
    }
}

// A permutation contains no nouns or coefficients. Repeated compositions often
// visit the same keys in the same order, even when their coefficients change.
// The shipped maps include three 90,127-term and twelve 1k–8k polynomials.
// Separate rings keep the smaller maps from evicting the large permutations.
struct TermOrders<const N: usize> {
    orders: [Vec<u32>; N],
    next: usize,
}

impl<const N: usize> TermOrders<N> {
    const fn new() -> Self {
        Self {
            orders: [const { Vec::new() }; N],
            next: 0,
        }
    }

    fn ordered<'a>(
        &mut self,
        terms: &[(&'a [Belt], Belt)],
        sibling: Option<&MPMegaSlice<'_>>,
    ) -> MPMegaSlice<'a> {
        let witness = sibling.map_or(&[][..], |map| map.0.as_slice());
        let mut result = Vec::with_capacity(terms.len());
        // Bound speculative scans even if every map has the same size.
        for order in self
            .orders
            .iter()
            .filter(|o| o.len() == terms.len())
            .take(4)
        {
            result.clear();
            let mut previous = None;
            for &index in order {
                let term = terms[index as usize];
                // Adjacent polynomials often share the same key atoms. Two
                // consecutive matches inherit strict order from the already
                // sorted sibling. Check both edges of every changed key.
                let shared = witness
                    .get(result.len())
                    .is_some_and(|&(key, _)| std::ptr::eq(key, term.0));
                // Strict order proves both sorting and uniqueness. A duplicate
                // must go through the stable last-write-wins path instead.
                if previous.is_some_and(|(key, matched)| !(matched && shared) && key >= term.0) {
                    break;
                }
                result.push(term);
                previous = Some((term.0, shared));
            }
            if result.len() == terms.len() {
                return MPMegaSlice(result);
            }
        }
        let slot = self.next;
        self.next = (slot + 1) % self.orders.len();
        let order = &mut self.orders[slot];
        order.clear();
        order.reserve_exact(terms.len());
        order.extend(0..terms.len() as u32);
        order.sort_by_key(|&i| terms[i as usize].0);
        result.clear();
        result.extend(order.iter().map(|&i| terms[i as usize]));
        MPMegaSlice::from_sorted(result)
    }
}

thread_local! {
    // (16 × 8,192 + 3 × 131,072) u32 indices: at most 2 MiB per decoder.
    static MEDIUM_ORDERS: std::cell::RefCell<TermOrders<16>> =
        const { std::cell::RefCell::new(TermOrders::new()) };
    static LARGE_ORDERS: std::cell::RefCell<TermOrders<3>> =
        const { std::cell::RefCell::new(TermOrders::new()) };
}

impl<'a> MPMegaSlice<'a> {
    fn from_terms(terms: Vec<(&'a [Belt], Belt)>) -> Self {
        Self::order_terms(terms, None)
    }

    fn order_terms(mut terms: Vec<(&'a [Belt], Belt)>, sibling: Option<&Self>) -> Self {
        // The evaluator only scans terms. Preserve sorted map order and the
        // last coefficient for each key in the original traversal order.
        match terms.len() {
            1_024..=8_192 => {
                return MEDIUM_ORDERS.with_borrow_mut(|orders| orders.ordered(&terms, sibling))
            }
            8_193..=131_072 => {
                return LARGE_ORDERS.with_borrow_mut(|orders| orders.ordered(&terms, sibling))
            }
            _ => {}
        }
        terms.sort_by_key(|&(key, _)| key);
        Self::from_sorted(terms)
    }

    fn from_sorted(mut terms: Vec<(&'a [Belt], Belt)>) -> Self {
        terms.dedup_by(|later, earlier| {
            if later.0 != earlier.0 {
                return false;
            }
            earlier.1 = later.1;
            true
        });
        Self(terms)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&[Belt], Belt)> {
        self.0.iter().copied()
    }
}

#[cfg_attr(test, derive(PartialEq))]
pub struct MPCompSlice<'a> {
    pub dep: Vec<MPMegaSlice<'a>>,
    pub com: Vec<MPMegaSlice<'a>>,
}

pub struct MPComp {
    pub dep: Vec<MPMega>,
    pub com: Vec<MPMega>,
}

impl MPComp {
    pub fn to_slice(&self) -> MPCompSlice<'_> {
        MPCompSlice {
            dep: self.dep.iter().map(|m| m.to_slice()).collect(),
            com: self.com.iter().map(|m| m.to_slice()).collect(),
        }
    }
}

impl<'a> MPUltraSlice<'a> {
    pub fn try_from(mp_ultra: Noun, space: &'a NounSpace) -> Result<Self, JetErr> {
        Self::decode(mp_ultra, space, None)
    }

    fn decode(
        mp_ultra: Noun,
        space: &'a NounSpace,
        sibling: Option<&MPMegaSlice<'a>>,
    ) -> Result<Self, JetErr> {
        let mp_ultra_cell = mp_ultra.in_space(space).as_cell().unwrap_or_else(|err| {
            panic!(
                "Panicked with {err:?} at {}:{} (git sha: {:?})",
                file!(),
                line!(),
                option_env!("GIT_SHA")
            )
        });
        match mp_ultra_cell
            .head()
            .as_atom()
            .unwrap_or_else(|err| {
                panic!(
                    "Panicked with {err:?} at {}:{} (git sha: {:?})",
                    file!(),
                    line!(),
                    option_env!("GIT_SHA")
                )
            })
            .as_u64()
            .unwrap_or_else(|err| {
                panic!(
                    "Panicked with {err:?} at {}:{} (git sha: {:?})",
                    file!(),
                    line!(),
                    option_env!("GIT_SHA")
                )
            }) {
            tas!(b"mega") => Ok(MPUltraSlice::Mega(MPMegaSlice::order_terms(
                MPMegaSlice::read_terms(mp_ultra_cell.tail().noun(), space)?,
                sibling,
            ))),
            tas!(b"comp") => Ok(MPUltraSlice::Comp(MPCompSlice::try_from(
                mp_ultra_cell.tail().noun(),
                space,
            )?)),
            _ => panic!("Invalid MPUltra type"),
        }
    }
}

impl MPUltra {
    pub fn try_from(mp_ultra: Noun, space: &NounSpace) -> Result<Self, JetErr> {
        let mp_ultra_cell = mp_ultra.in_space(space).as_cell().unwrap_or_else(|err| {
            panic!(
                "Panicked with {err:?} at {}:{} (git sha: {:?})",
                file!(),
                line!(),
                option_env!("GIT_SHA")
            )
        });
        match mp_ultra_cell
            .head()
            .as_atom()
            .unwrap_or_else(|err| {
                panic!(
                    "Panicked with {err:?} at {}:{} (git sha: {:?})",
                    file!(),
                    line!(),
                    option_env!("GIT_SHA")
                )
            })
            .as_u64()
            .unwrap_or_else(|err| {
                panic!(
                    "Panicked with {err:?} at {}:{} (git sha: {:?})",
                    file!(),
                    line!(),
                    option_env!("GIT_SHA")
                )
            }) {
            tas!(b"mega") => Ok(MPUltra::Mega(MPMega::try_from(
                mp_ultra_cell.tail().noun(),
                space,
            )?)),
            tas!(b"comp") => Ok(MPUltra::Comp(MPComp::try_from(
                mp_ultra_cell.tail().noun(),
                space,
            )?)),
            _ => panic!("Invalid MPUltra type"),
        }
    }
}

impl TryFrom<&Belt> for Mega {
    type Error = JetErr;
    fn try_from(belt: &Belt) -> Result<Self, Self::Error> {
        let typ = match belt.0 & (2u64.pow(TYP_LEN as u32) - 1) {
            0 => ConstraintMegaTyp::CON,
            1 => ConstraintMegaTyp::VAR,
            2 => ConstraintMegaTyp::RND,
            3 => ConstraintMegaTyp::DYN,
            4 => ConstraintMegaTyp::COM,
            _ => return Err(BAIL_FAIL),
        };
        let idx = ((belt.0 >> TYP_LEN) & (2u64.pow(IDX_LEN as u32) - 1)) as usize;
        let exp = belt.0 >> (TYP_LEN + IDX_LEN);
        Ok(Mega { typ, idx, exp })
    }
}

impl<'a> IndexBPolyMap<'a> {
    pub fn try_from(hoon_map: Noun, space: &'a NounSpace) -> Result<Self, JetErr> {
        let mut composition_chals = ProofMap::<usize, &[Belt]>::new();
        let hoon_map_handle = hoon_map.in_space(space);
        let hoon_map = HoonMapIter::new(&hoon_map_handle);

        for term_noun in hoon_map.into_iter() {
            let (k, v): (usize, &[Belt]) = {
                let term_cell = term_noun.as_cell().unwrap_or_else(|err| {
                    panic!(
                        "Panicked with {err:?} at {}:{} (git sha: {:?})",
                        file!(),
                        line!(),
                        option_env!("GIT_SHA")
                    )
                });
                (
                    term_cell.head().as_atom()?.as_u64()? as usize,
                    BPolySlice::try_from(term_cell.tail().noun(), space)
                        .unwrap_or_else(|err| {
                            panic!(
                                "Panicked with {err:?} at {}:{} (git sha: {:?})",
                                file!(),
                                line!(),
                                option_env!("GIT_SHA")
                            )
                        })
                        .0,
                )
            };
            composition_chals.insert(k, v);
        }
        Ok(IndexBPolyMap(composition_chals))
    }
}

impl<'a> IndexFPolyMap<'a> {
    pub fn try_from(hoon_map: Noun, space: &'a NounSpace) -> Result<Self, JetErr> {
        let mut composition_chals = ProofMap::<usize, &[Felt]>::new();
        let hoon_map_handle = hoon_map.in_space(space);
        let hoon_map = HoonMapIter::new(&hoon_map_handle);

        for term_noun in hoon_map.into_iter() {
            let (k, v): (usize, &[Felt]) = {
                let term_cell = term_noun.as_cell().unwrap_or_else(|err| {
                    panic!(
                        "Panicked with {err:?} at {}:{} (git sha: {:?})",
                        file!(),
                        line!(),
                        option_env!("GIT_SHA")
                    )
                });
                (
                    term_cell.head().as_atom()?.as_u64()? as usize,
                    FPolySlice::try_from(term_cell.tail().noun(), space)
                        .unwrap_or_else(|err| {
                            panic!(
                                "Panicked with {err:?} at {}:{} (git sha: {:?})",
                                file!(),
                                line!(),
                                option_env!("GIT_SHA")
                            )
                        })
                        .0,
                )
            };
            composition_chals.insert(k, v);
        }
        Ok(IndexFPolyMap(composition_chals))
    }
}

impl NounDecode for Constraints {
    fn from_noun(noun: &Noun, space: &NounSpace) -> Result<Self, NounDecodeError> {
        Constraints::try_from(*noun, space).map_err(|_| NounDecodeError::ConstraintsDecodeError)
    }
}

impl Constraints {
    pub fn try_from(hoon_map: Noun, space: &NounSpace) -> Result<Self, JetErr> {
        let hoon_map_handle = hoon_map.in_space(space);
        let hoon_map = HoonMapIter::new(&hoon_map_handle);
        let mut constraints = ProofMap::new();

        for term_noun in hoon_map.into_iter() {
            let (k, v): (usize, MPDenseConstraints) = {
                let term_cell = term_noun.as_cell().unwrap_or_else(|err| {
                    panic!(
                        "Panicked with {err:?} at {}:{} (git sha: {:?})",
                        file!(),
                        line!(),
                        option_env!("GIT_SHA")
                    )
                });
                (
                    term_cell.head().as_atom()?.as_u64()? as usize,
                    MPDenseConstraints::try_from(term_cell.tail().noun(), space)?,
                )
            };

            constraints.insert(k, v);
        }
        Ok(Constraints(constraints))
    }
}

impl<'a> ConstraintsSlice<'a> {
    pub fn try_from(hoon_map: Noun, space: &'a NounSpace) -> Result<Self, JetErr> {
        let hoon_map_handle = hoon_map.in_space(space);
        let hoon_map = HoonMapIter::new(&hoon_map_handle);
        let mut constraints = ProofMap::new();

        for term_noun in hoon_map.into_iter() {
            let (k, v): (usize, MPDenseConstraintsSlice<'a>) = {
                let term_cell = term_noun.as_cell().unwrap_or_else(|err| {
                    panic!(
                        "Panicked with {err:?} at {}:{} (git sha: {:?})",
                        file!(),
                        line!(),
                        option_env!("GIT_SHA")
                    )
                });
                (
                    term_cell.head().as_atom()?.as_u64()? as usize,
                    MPDenseConstraintsSlice::try_from(term_cell.tail().noun(), space)?,
                )
            };

            constraints.insert(k, v);
        }
        Ok(ConstraintsSlice(constraints))
    }
}

impl IndexBeltMap {
    pub fn try_from(hoon_map: Noun, space: &NounSpace) -> Result<Self, JetErr> {
        let hoon_map_handle = hoon_map.in_space(space);
        let hoon_map = HoonMapIter::new(&hoon_map_handle);
        let mut map = ProofMap::<usize, Belt>::new();

        for term_noun in hoon_map.into_iter() {
            let (k, v): (usize, Belt) = {
                let term_cell = term_noun.as_cell().unwrap_or_else(|err| {
                    panic!(
                        "Panicked with {err:?} at {}:{} (git sha: {:?})",
                        file!(),
                        line!(),
                        option_env!("GIT_SHA")
                    )
                });
                (
                    term_cell.head().as_atom()?.as_u64()? as usize,
                    term_cell.tail().as_atom()?.atom().as_belt(space)?,
                )
            };

            map.insert(k, v);
        }
        Ok(IndexBeltMap(map))
    }
}

impl IndexFeltMap {
    pub fn try_from(hoon_map: Noun, space: &NounSpace) -> Result<Self, JetErr> {
        let hoon_map_handle = hoon_map.in_space(space);
        let hoon_map = HoonMapIter::new(&hoon_map_handle);
        let mut map = ProofMap::<usize, Felt>::new();

        for term_noun in hoon_map.into_iter() {
            let (k, v): (usize, Felt) = {
                let term_cell = term_noun.as_cell().unwrap_or_else(|err| {
                    panic!(
                        "Panicked with {err:?} at {}:{} (git sha: {:?})",
                        file!(),
                        line!(),
                        option_env!("GIT_SHA")
                    )
                });
                (
                    term_cell.head().as_atom()?.as_u64()? as usize,
                    *term_cell.tail().as_atom()?.atom().as_felt(space)?,
                )
            };

            map.insert(k, v);
        }
        Ok(IndexFeltMap(map))
    }
}

impl<'a> ConstraintDataSlice<'a> {
    pub fn try_from(noun: Noun, space: &'a NounSpace) -> Result<Self, JetErr> {
        Self::decode(noun, space, None)
    }

    fn decode(
        noun: Noun,
        space: &'a NounSpace,
        sibling: Option<&MPMegaSlice<'a>>,
    ) -> Result<Self, JetErr> {
        let cell = noun.in_space(space).as_cell()?;
        let cs = MPUltraSlice::decode(cell.head().noun(), space, sibling)?;
        let degs: Vec<u64> = HoonList::try_from(cell.tail().noun(), space)?
            .map(|n| n.in_space(space).as_atom()?.as_u64())
            .collect::<Result<Vec<u64>, _>>()?;
        Ok(ConstraintDataSlice {
            constraint: cs,
            degs,
        })
    }
}

impl ConstraintData {
    pub fn try_from(noun: Noun, space: &NounSpace) -> Result<Self, JetErr> {
        let cell = noun.in_space(space).as_cell()?;
        let cs = MPUltra::try_from(cell.head().noun(), space)?;
        let degs: Vec<u64> = HoonList::try_from(cell.tail().noun(), space)?
            .map(|n| n.in_space(space).as_atom()?.as_u64())
            .collect::<Result<Vec<u64>, _>>()?;
        Ok(ConstraintData {
            constraint: cs,
            degs,
        })
    }
}

impl<'a> MPDenseConstraintsSlice<'a> {
    pub fn try_from(noun: Noun, space: &'a NounSpace) -> Result<Self, JetErr> {
        let [boundary, row, transition, terminal, extra] = noun.uncell(space)?;

        let group = |list| -> Result<Vec<ConstraintDataSlice<'a>>, JetErr> {
            let mut decoded = Vec::new();
            for entry in HoonList::try_from(list, space)? {
                let sibling = match decoded.last() {
                    Some(ConstraintDataSlice {
                        constraint: MPUltraSlice::Mega(map),
                        ..
                    }) => Some(map),
                    _ => None,
                };
                decoded.push(ConstraintDataSlice::decode(entry, space, sibling)?);
            }
            Ok(decoded)
        };

        Ok(MPDenseConstraintsSlice {
            boundary: group(boundary)?,
            row: group(row)?,
            transition: group(transition)?,
            terminal: group(terminal)?,
            extra: group(extra)?,
        })
    }
}

impl MPDenseConstraints {
    pub fn try_from(noun: Noun, space: &NounSpace) -> Result<Self, JetErr> {
        let [boundary, row, transition, terminal, extra] = noun.uncell(space)?;

        let boundary: Vec<ConstraintData> = HoonList::try_from(boundary, space)?
            .map(|n| ConstraintData::try_from(n, space))
            .collect::<Result<Vec<ConstraintData>, _>>()?;
        let row: Vec<ConstraintData> = HoonList::try_from(row, space)?
            .map(|n| ConstraintData::try_from(n, space))
            .collect::<Result<Vec<ConstraintData>, _>>()?;
        let transition: Vec<ConstraintData> = HoonList::try_from(transition, space)?
            .map(|n| ConstraintData::try_from(n, space))
            .collect::<Result<Vec<ConstraintData>, _>>()?;
        let terminal: Vec<ConstraintData> = HoonList::try_from(terminal, space)?
            .map(|n| ConstraintData::try_from(n, space))
            .collect::<Result<Vec<ConstraintData>, _>>()?;
        let extra: Vec<ConstraintData> = HoonList::try_from(extra, space)?
            .map(|n| ConstraintData::try_from(n, space))
            .collect::<Result<Vec<ConstraintData>, _>>()?;

        Ok(MPDenseConstraints {
            boundary,
            row,
            transition,
            terminal,
            extra,
        })
    }
}

impl<'a> MPMegaSlice<'a> {
    pub fn try_from(noun: Noun, space: &'a NounSpace) -> Result<Self, JetErr> {
        Self::read_terms(noun, space).map(Self::from_terms)
    }

    fn read_terms(noun: Noun, space: &'a NounSpace) -> Result<Vec<(&'a [Belt], Belt)>, JetErr> {
        let noun_handle = noun.in_space(space);
        let hoon_map = HoonMapIter::new(&noun_handle);
        let mut terms = Vec::new();
        for term_noun in hoon_map.into_iter() {
            let (k, v): (&[Belt], Belt) = {
                let term_cell = term_noun.as_cell().unwrap_or_else(|err| {
                    panic!(
                        "Panicked with {err:?} at {}:{} (git sha: {:?})",
                        file!(),
                        line!(),
                        option_env!("GIT_SHA")
                    )
                });
                let (key, coefficient) = term_cell.head_tail();
                (
                    BPolySlice::try_from(key.noun(), space)
                        .unwrap_or_else(|err| {
                            panic!(
                                "Panicked with {err:?} at {}:{} (git sha: {:?})",
                                file!(),
                                line!(),
                                option_env!("GIT_SHA")
                            )
                        })
                        .0,
                    Belt(coefficient.as_atom()?.as_u64()?),
                )
            };
            terms.push((k, v));
        }

        Ok(terms)
    }
}

#[cfg(test)]
mod term_tests {
    use nockvm::mem::{NockStack, NOCK_STACK_SIZE};
    use nockvm::noun::D;

    use super::*;
    use crate::form::verifier_math::mpeval_ultra_felt;

    #[test]
    fn borrowed_map_matches_owned_preorder_with_skipped_subtrees() {
        let mut stack = NockStack::new(NOCK_STACK_SIZE, 0);
        let malformed = T(&mut stack, &[D(42), D(0)]);
        let mut node = |key: Vec<u64>, value, left, right| {
            let poly = BPolyVec::from(key).to_noun(&mut stack);
            let coefficient = Atom::new(&mut stack, value).as_noun();
            let entry = T(&mut stack, &[poly, coefficient]);
            T(&mut stack, &[entry, left, right])
        };
        // Exercise both sides of the direct/indirect atom boundary.
        let leaf = node(vec![3], (1 << 63) - 1, D(0), D(0));
        let left = node(vec![3, 1], 1 << 63, D(0), leaf);
        let last = node(vec![3], 0, D(0), D(0));
        let right = node(vec![1], 4, last, D(0));
        let fork = node(vec![3], 5, left, right);
        let root = node(vec![2], u64::MAX, malformed, fork);
        // At the longest observed length, distinguish keys that differ
        // only in the last word and retain the final zero coefficient.
        let final_key = node(vec![1, 2, 3, 4, 5, 6, 7], 0, D(0), D(0));
        let near_key = node(vec![1, 2, 3, 4, 5, 6, 8], 9, malformed, final_key);
        let repeated = node(vec![1, 2, 3, 4, 5, 6, 7], 2, near_key, D(0));
        let space = stack.noun_space();
        for map in [D(0), leaf, left, right, fork, malformed, root, repeated] {
            let owned = MPMega::try_from(map, &space).expect("owned map");
            let borrowed = MPMegaSlice::try_from(map, &space).expect("borrowed map");
            assert!(borrowed.iter().eq(owned.to_slice().iter()));
        }
        let map = MPMegaSlice::try_from(repeated, &space).expect("long keys");
        let actual: Vec<_> = map.iter().map(|(key, v)| (key[6], v)).collect();
        assert_eq!(actual, [(Belt(7), Belt(0)), (Belt(8), Belt(9))]);
    }

    #[test]
    fn invalid_coefficient_fails_before_visiting_malformed_right_entry() {
        let mut stack = NockStack::new(NOCK_STACK_SIZE, 0);
        let key = BPolyVec::from(vec![1]).to_noun(&mut stack);
        let bad_entry = T(&mut stack, &[key, key]);
        let left = T(&mut stack, &[bad_entry, D(0), D(0)]);
        let right = T(&mut stack, &[D(7), D(0), D(0)]);
        let entry = T(&mut stack, &[key, D(1)]);
        let root = T(&mut stack, &[entry, left, right]);
        let space = stack.noun_space();
        let expected = MPMega::try_from(root, &space)
            .err()
            .expect("bad coefficient");
        let actual = MPMegaSlice::try_from(root, &space)
            .err()
            .expect("bad coefficient");
        assert_eq!(actual.to_string(), expected.to_string());
    }

    #[test]
    fn composition_uses_dense_indices_and_rejects_missing_dependencies() {
        let one = [Belt((1 << (TYP_LEN + IDX_LEN)) | (1 << TYP_LEN) | 4)];
        let composition = |count| {
            let deps = (0..count)
                .map(|n| MPMegaSlice::from_terms(vec![(&[], Belt(n + 7))]))
                .collect();
            MPUltraSlice::Comp(MPCompSlice {
                dep: deps,
                com: vec![MPMegaSlice::from_terms(vec![(&one, Belt(3))])],
            })
        };
        let result = mpeval_ultra_felt(&composition(2), &[], &[], &[]).unwrap();
        assert_eq!(result, [Felt::lift(Belt(24))]);
        assert!(mpeval_ultra_felt(&composition(1), &[], &[], &[]).is_err());
    }

    #[test]
    fn large_maps_recheck_order_and_use_current_coefficients() {
        check_order_reuse(16_384);
    }

    #[test]
    fn order_reuse_preserves_duplicates_across_size_classes() {
        for len in [1_023, 1_024, 8_192, 8_193] {
            check_order_reuse(len);
        }
    }

    #[test]
    fn ordered_terms_match_across_the_permutation_limit() {
        let keys: Vec<_> = (0..=131_072).map(|i| [Belt(i)]).collect();
        for len in [131_072, 131_073, 131_072] {
            let expected = keys[..len].iter().map(|k| (&k[..], k[0]));
            let terms = MPMegaSlice::from_terms(expected.clone().rev().collect());
            assert!(terms.iter().eq(expected));
        }
    }

    #[test]
    fn sibling_order_requires_both_neighbors_and_the_complete_slice() {
        let keys: Vec<_> = (0..512).map(|n| [Belt(n), Belt(1)]).collect();
        let mut terms: Vec<_> = keys
            .iter()
            .flat_map(|key| [(&key[..1], Belt(1)), (&key[..], Belt(2))])
            .collect();
        let sibling = MPMegaSlice::from_terms(terms.clone());
        let check = |terms: &[(&[Belt], Belt)]| {
            let expected: ProofMap<_, _> = terms.iter().copied().collect();
            let actual = MPMegaSlice::order_terms(terms.to_vec(), Some(&sibling));
            assert!(actual.iter().eq(expected));
        };
        terms[511].1 = Belt(11);
        check(&terms);
        // Same backing pointer, different slice length: now a duplicate.
        terms[511] = (&keys[255][..1], Belt(0));
        check(&terms);
        // The key still follows its predecessor but exceeds its successor.
        terms[511] = (&keys[511][..], Belt(7));
        check(&terms);
    }

    fn check_order_reuse(len: u64) {
        let keys: Vec<_> = (0..len).map(|n| [Belt(n)]).collect();
        let mut terms: Vec<_> = keys.iter().rev().map(|k| (&k[..], Belt(1))).collect();
        let check = |terms: &[(&[Belt], Belt)]| {
            let expected: ProofMap<_, _> = terms.iter().copied().collect();
            assert!(MPMegaSlice::from_terms(terms.to_vec()).iter().eq(expected));
        };
        check(&terms);
        terms[0].1 = Belt(9);
        check(&terms);
        // Only the last comparison in the previous order reveals the change.
        terms.swap(0, 1);
        check(&terms);
        terms[0].0 = terms[1].0;
        check(&terms);
        terms[1].1 = Belt(0);
        check(&terms);
        for _ in 0..6 {
            terms.rotate_left(31);
            check(&terms);
        }
    }

    #[test]
    fn scan_matches_ordered_map_with_repeated_and_prefix_keys() {
        let keys = [Belt(7), Belt(2), Belt(4)];
        for n in [0, 1, 3, 32, 513] {
            let terms: Vec<_> = (0..n)
                .map(|i| (&keys[..(i * 7 % 4) as usize], Belt(i)))
                .collect();
            let expected: ProofMap<_, _> = terms.iter().copied().collect();
            let got = MPMegaSlice::from_terms(terms);
            assert!(got.iter().eq(expected));
        }
    }
}

impl<'a> MPCompSlice<'a> {
    pub fn try_from(noun: Noun, space: &'a NounSpace) -> Result<Self, JetErr> {
        let dep_list = HoonList::try_from(slot(noun, 2, space)?, space)?;
        let com_list = HoonList::try_from(slot(noun, 3, space)?, space)?;

        let decode = |map| MPMegaSlice::try_from(map, space);
        Ok(MPCompSlice {
            dep: dep_list.map(decode).collect::<Result<_, _>>()?,
            com: com_list.map(decode).collect::<Result<_, _>>()?,
        })
    }
}

impl MPMega {
    pub fn try_from(noun: Noun, space: &NounSpace) -> Result<Self, JetErr> {
        let noun_handle = noun.in_space(space);
        let hoon_map = HoonMapIter::new(&noun_handle);
        let mut mega_map = ProofMap::<BPolyVec, Belt>::new();
        for term_noun in hoon_map.into_iter() {
            let (k, v): (BPolyVec, Belt) = {
                let term_cell = term_noun.as_cell().unwrap_or_else(|err| {
                    panic!(
                        "Panicked with {err:?} at {}:{} (git sha: {:?})",
                        file!(),
                        line!(),
                        option_env!("GIT_SHA")
                    )
                });
                (
                    BPolyVec::try_from(term_cell.head().noun(), space).unwrap_or_else(|err| {
                        panic!(
                            "Panicked with {err:?} at {}:{} (git sha: {:?})",
                            file!(),
                            line!(),
                            option_env!("GIT_SHA")
                        )
                    }),
                    Belt(term_cell.tail().as_atom()?.as_u64()?),
                )
            };
            mega_map.insert(k, v);
        }

        Ok(MPMega(mega_map))
    }
}

impl MPComp {
    pub fn try_from(noun: Noun, space: &NounSpace) -> Result<Self, JetErr> {
        let dep_list = HoonList::try_from(slot(noun, 2, space)?, space)?;
        let com_list = HoonList::try_from(slot(noun, 3, space)?, space)?;

        let mut dep = Vec::with_capacity(dep_list.count());
        let mut com = Vec::with_capacity(com_list.count());

        for dep_noun in dep_list {
            dep.push(MPMega::try_from(dep_noun, space)?);
        }

        for com_noun in com_list {
            com.push(MPMega::try_from(com_noun, space)?);
        }

        Ok(MPComp { dep, com })
    }
}
impl NounDecode for CountMap {
    fn from_noun(noun: &Noun, space: &NounSpace) -> Result<Self, NounDecodeError> {
        CountMap::try_from(*noun, space).map_err(|_| NounDecodeError::ConstraintsDecodeError)
    }
}

impl CountMap {
    pub fn try_from(noun: Noun, space: &NounSpace) -> Result<Self, JetErr> {
        let noun_handle = noun.in_space(space);
        let counts = HoonMapIter::new(&noun_handle);

        let mut outer = ProofMap::<usize, Counts>::new();

        for term_noun in counts.into_iter() {
            let (k, v): (usize, Counts) = {
                let term_cell = term_noun.as_cell().unwrap_or_else(|err| {
                    panic!(
                        "Panicked with {err:?} at {}:{} (git sha: {:?})",
                        file!(),
                        line!(),
                        option_env!("GIT_SHA")
                    )
                });
                (term_cell.head().as_atom()?.as_u64()? as usize, {
                    let tail = term_cell.tail().noun();
                    Counts {
                        boundary: slot(tail, 2, space)?.in_space(space).as_atom()?.as_u64()?
                            as usize,
                        row: slot(tail, 6, space)?.in_space(space).as_atom()?.as_u64()? as usize,
                        transition: slot(tail, 14, space)?.in_space(space).as_atom()?.as_u64()?
                            as usize,
                        terminal: slot(tail, 30, space)?.in_space(space).as_atom()?.as_u64()?
                            as usize,
                        extra: slot(tail, 31, space)?.in_space(space).as_atom()?.as_u64()? as usize,
                    }
                })
            };
            outer.insert(k, v);
        }
        Ok(CountMap(outer))
    }
}

#[derive(Debug)]
pub enum ProofStreamError {
    NonEmptyHashes(usize),
    NonZeroReadIndex(u32),
    Exhausted,
}

impl std::fmt::Display for ProofStreamError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ProofStreamError::NonEmptyHashes(len) => {
                write!(f, "proof stream expects empty hashes, found {len}")
            }
            ProofStreamError::NonZeroReadIndex(index) => {
                write!(f, "proof stream expects read_index 0, found {index}")
            }
            ProofStreamError::Exhausted => f.write_str("proof stream exhausted"),
        }
    }
}

impl std::error::Error for ProofStreamError {}

pub struct ProofStream<'a> {
    proof: &'a mut Proof,
    cursor: usize,
    committed: usize,
}

impl<'a> ProofStream<'a> {
    pub fn new(proof: &'a mut Proof) -> Result<Self, ProofStreamError> {
        if !proof.hashes.is_empty() {
            return Err(ProofStreamError::NonEmptyHashes(proof.hashes.len()));
        }
        if proof.read_index != 0 {
            return Err(ProofStreamError::NonZeroReadIndex(proof.read_index));
        }
        Ok(Self {
            proof,
            cursor: 0,
            committed: 0,
        })
    }

    pub fn pull(&mut self) -> Result<&ProofData, ProofStreamError> {
        let item = self
            .proof
            .objects
            .get(self.cursor)
            .ok_or(ProofStreamError::Exhausted)?;
        self.cursor += 1;
        self.proof.read_index = self.cursor as u32;
        Ok(item)
    }

    #[allow(dead_code)]
    pub(crate) fn commit_consumed(&mut self) {
        while self.committed < self.cursor {
            let object = &self.proof.objects[self.committed];
            self.proof
                .hashes
                .push(crate::form::tog::hash_proof_data(object));
            self.committed += 1;
        }
    }

    pub fn transcript_rng(&mut self) -> Result<crate::form::tog::Tog, JetErr> {
        while self.committed < self.cursor {
            let object = &self.proof.objects[self.committed];
            self.proof
                .hashes
                .push(crate::form::tog::try_hash_proof_data(object)?);
            self.committed += 1;
        }
        crate::form::tog::verifier_fiat_shamir(self.proof)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReassembleNounError {
    InvalidDyck,
    InvalidLeafOrDyckWord,
}

impl NounDecode for SnapshotNoun {
    fn from_noun(noun: &Noun, space: &NounSpace) -> Result<Self, NounDecodeError> {
        if let Ok(atom) = noun.in_space(space).as_atom() {
            return Ok(Self::Atom(atom.as_ne_bytes().to_vec()));
        }
        let cell = noun
            .in_space(space)
            .as_cell()
            .map_err(|_| NounDecodeError::ExpectedCell)?;
        Ok(Self::Cell(
            Box::new(Self::from_noun(&cell.head().noun(), space)?),
            Box::new(Self::from_noun(&cell.tail().noun(), space)?),
        ))
    }
}

impl NounEncode for SnapshotNoun {
    fn to_noun<A: NounAllocator>(&self, allocator: &mut A) -> Noun {
        match self {
            SnapshotNoun::Atom(bytes) => Atom::from_bytes(allocator, bytes).as_noun(),
            SnapshotNoun::Cell(head, tail) => {
                let head = head.to_noun(allocator);
                let tail = tail.to_noun(allocator);
                T(allocator, &[head, tail])
            }
        }
    }
}

impl NounDecode for ProofSnapshot {
    fn from_noun(noun: &Noun, space: &NounSpace) -> Result<Self, NounDecodeError> {
        let [format, extension_commitment, transcript, table_count, base_commitment, tables, first_round_challenges, subject, formula, computation_result, heights, extra_constraint_count, proof_version, constraints, constraint_counts] =
            noun.uncell(space)?;

        Ok(Self {
            format: u64::from_noun(&format, space)?,
            extension_commitment: CodewordCommitment::from_noun(&extension_commitment, space)?,
            transcript: Proof::from_noun(&transcript, space)?,
            table_count: u32::from_noun(&table_count, space)?,
            base_commitment: CodewordCommitment::from_noun(&base_commitment, space)?,
            tables: Vec::<TableMary>::from_noun(&tables, space)?,
            first_round_challenges: Vec::<Belt>::from_noun(&first_round_challenges, space)?,
            subject: SnapshotNoun::from_noun(&subject, space)?,
            formula: SnapshotNoun::from_noun(&formula, space)?,
            computation_result: SnapshotNoun::from_noun(&computation_result, space)?,
            heights: Vec::<u64>::from_noun(&heights, space)?,
            extra_constraint_count: u32::from_noun(&extra_constraint_count, space)?,
            proof_version: ProofVersion::from_noun(&proof_version, space)?,
            constraints: SnapshotNoun::from_noun(&constraints, space)?,
            constraint_counts: SnapshotNoun::from_noun(&constraint_counts, space)?,
        })
    }
}

impl NounEncode for ProofSnapshot {
    fn to_noun<A: NounAllocator>(&self, allocator: &mut A) -> Noun {
        let format = self.format.to_noun(allocator);
        let extension_commitment = self.extension_commitment.to_noun(allocator);
        let transcript = self.transcript.to_noun(allocator);
        let table_count = self.table_count.to_noun(allocator);
        let base_commitment = self.base_commitment.to_noun(allocator);
        let tables = self.tables.to_noun(allocator);
        let first_round_challenges = self.first_round_challenges.to_noun(allocator);
        let subject = self.subject.to_noun(allocator);
        let formula = self.formula.to_noun(allocator);
        let computation_result = self.computation_result.to_noun(allocator);
        let heights = self.heights.to_noun(allocator);
        let extra_constraint_count = self.extra_constraint_count.to_noun(allocator);
        let proof_version = self.proof_version.to_noun(allocator);
        let constraints = self.constraints.to_noun(allocator);
        let constraint_counts = self.constraint_counts.to_noun(allocator);
        T(
            allocator,
            &[
                format, extension_commitment, transcript, table_count, base_commitment, tables,
                first_round_challenges, subject, formula, computation_result, heights,
                extra_constraint_count, proof_version, constraints, constraint_counts,
            ],
        )
    }
}

fn ensure_based_slice(values: &[u64], field: &str) -> Result<(), NounDecodeError> {
    if values.iter().copied().all(based_check) {
        Ok(())
    } else {
        Err(NounDecodeError::Custom(format!(
            "{field} contains a non-based field element"
        )))
    }
}

fn ensure_based_bpoly(poly: &BPolyVec, field: &str) -> Result<(), NounDecodeError> {
    if poly.0.iter().all(|b| based_check(b.0)) {
        Ok(())
    } else {
        Err(NounDecodeError::Custom(format!(
            "{field} contains a non-based field element"
        )))
    }
}

fn ensure_based_fpoly(poly: &FPolyVec, field: &str) -> Result<(), NounDecodeError> {
    if poly.0.iter().all(|f| f.0.iter().all(|b| based_check(b.0))) {
        Ok(())
    } else {
        Err(NounDecodeError::Custom(format!(
            "{field} contains a non-based field element"
        )))
    }
}

impl NounDecode for ProofData {
    fn from_noun(noun: &Noun, space: &NounSpace) -> Result<Self, NounDecodeError> {
        let noun = noun
            .in_space(space)
            .as_cell()
            .map_err(|_| NounDecodeError::ExpectedCell)?;
        let tail = noun.tail().noun();
        match noun
            .head()
            .as_atom()
            .map_err(|_| NounDecodeError::ExpectedAtom)?
            .as_u64()?
        {
            tas!(b"m-root") => {
                let p = <[u64; 5]>::from_noun(&tail, space)?;
                ensure_based_slice(&p, "m-root")?;
                Ok(ProofData::MRoot { p })
            }
            tas!(b"puzzle") => {
                let [com, nonce, len, p] = tail.uncell(space)?;
                let com = <[u64; 5]>::from_noun(&com, space)?;
                let nonce = <[u64; 5]>::from_noun(&nonce, space)?;
                let len = len.in_space(space).as_atom()?.as_u64()?;
                ensure_based_slice(&com, "puzzle commitment")?;
                ensure_based_slice(&nonce, "puzzle nonce")?;
                ensure_based_slice(&[len], "puzzle length")?;

                let mut leaf = Vec::new();
                do_leaf_sequence(p, &mut leaf, space)
                    .map_err(|_| NounDecodeError::Custom("leaf sequence failed".to_string()))?;
                ensure_based_slice(&leaf, "puzzle leaf sequence")?;
                let mut dyck = Vec::new();
                try_do_dyck_word(p, &mut dyck, space).map_err(|_| {
                    NounDecodeError::Custom("dyck word node budget exceeded".to_string())
                })?;
                ensure_based_slice(&dyck, "puzzle dyck word")?;

                Ok(ProofData::Puzzle {
                    com,
                    nonce,
                    len,
                    leaf,
                    dyck,
                })
            }
            tas!(b"codeword") => {
                let poly = FPolyVec::from_noun(&tail, space)?;
                ensure_based_fpoly(&poly, "codeword")?;
                Ok(ProofData::Codeword(poly))
            }
            tas!(b"terms") => {
                let poly = BPolyVec::from_noun(&tail, space)?;
                ensure_based_bpoly(&poly, "terms")?;
                Ok(ProofData::Terms(poly))
            }
            tas!(b"m-path") => {
                let mpath = ProofPath::from_noun(&tail, space)?;
                ensure_based_fpoly(&mpath.leaf, "m-path leaf")?;
                for digest in &mpath.path {
                    ensure_based_slice(digest, "m-path digest")?;
                }
                Ok(ProofData::MPath(mpath))
            }
            tas!(b"m-pathbf") => {
                let mpath = ProofPathBf::from_noun(&tail, space)?;
                ensure_based_bpoly(&mpath.leaf, "m-pathbf leaf")?;
                for digest in &mpath.path {
                    ensure_based_slice(digest, "m-pathbf digest")?;
                }
                Ok(ProofData::MPathBf(mpath))
            }
            tas!(b"comp-m") => {
                let [p, num] = tail.uncell(space)?;
                let p = <[u64; 5]>::from_noun(&p, space)?;
                let num = num.in_space(space).as_atom()?.as_u64()?;
                ensure_based_slice(&p, "comp-m")?;
                ensure_based_slice(&[num], "comp-m num")?;
                Ok(ProofData::CompM { p, num })
            }
            tas!(b"evals") => {
                let poly = FPolyVec::from_noun(&tail, space)?;
                ensure_based_fpoly(&poly, "evals")?;
                Ok(ProofData::Evals(poly))
            }
            tas!(b"heights") => {
                let heights = Vec::<u64>::from_noun(&tail, space)?;
                ensure_based_slice(&heights, "heights")?;
                Ok(ProofData::Heights(heights))
            }
            tas!(b"poly") => {
                let poly = BPolyVec::from_noun(&tail, space)?;
                ensure_based_bpoly(&poly, "poly")?;
                Ok(ProofData::Poly(poly))
            }
            _ => Err(NounDecodeError::InvalidEnumVariant),
        }
    }
}

impl NounEncode for ProofData {
    fn to_noun<A: NounAllocator>(&self, allocator: &mut A) -> Noun {
        match self {
            ProofData::MRoot { p } => {
                let tag = Atom::new(allocator, tas!(b"m-root")).as_noun();
                let data = p.to_noun(allocator);
                T(allocator, &[tag, data])
            }
            ProofData::Puzzle {
                com,
                nonce,
                len,
                leaf,
                dyck,
            } => {
                let tag = Atom::new(allocator, tas!(b"puzzle")).as_noun();
                let com_noun = com.to_noun(allocator);
                let nonce_noun = nonce.to_noun(allocator);
                let len_noun = Atom::new(allocator, *len).as_noun();
                let p_noun = reassemble_noun(allocator, leaf, dyck)
                    .expect("invalid puzzle leaf/dyck word in proof");
                T(allocator, &[tag, com_noun, nonce_noun, len_noun, p_noun])
            }
            ProofData::Codeword(codeword) => {
                let tag = Atom::new(allocator, tas!(b"codeword")).as_noun();
                let data = codeword.to_noun(allocator);
                T(allocator, &[tag, data])
            }
            ProofData::Terms(terms) => {
                let tag = Atom::new(allocator, tas!(b"terms")).as_noun();
                let data = terms.to_noun(allocator);
                T(allocator, &[tag, data])
            }
            ProofData::MPath(path) => {
                let tag = Atom::new(allocator, tas!(b"m-path")).as_noun();
                let data = path.to_noun(allocator);
                T(allocator, &[tag, data])
            }
            ProofData::MPathBf(path) => {
                let tag = Atom::new(allocator, tas!(b"m-pathbf")).as_noun();
                let data = path.to_noun(allocator);
                T(allocator, &[tag, data])
            }
            ProofData::CompM { p, num } => {
                let tag = Atom::new(allocator, tas!(b"comp-m")).as_noun();
                let p_noun = p.to_noun(allocator);
                let num_noun = Atom::new(allocator, *num).as_noun();
                T(allocator, &[tag, p_noun, num_noun])
            }
            ProofData::Evals(evals) => {
                let tag = Atom::new(allocator, tas!(b"evals")).as_noun();
                let data = evals.to_noun(allocator);
                T(allocator, &[tag, data])
            }
            ProofData::Heights(heights) => {
                let tag = Atom::new(allocator, tas!(b"heights")).as_noun();
                let data = heights.to_noun(allocator);
                T(allocator, &[tag, data])
            }
            ProofData::Poly(poly) => {
                let tag = Atom::new(allocator, tas!(b"poly")).as_noun();
                let data = poly.to_noun(allocator);
                T(allocator, &[tag, data])
            }
        }
    }
}

impl NounDecode for ProofVersion {
    fn from_noun(noun: &Noun, space: &NounSpace) -> Result<Self, NounDecodeError> {
        let atom = noun.in_space(space).as_atom()?;
        if noun.is_cell() || atom.atom().is_indirect() {
            return Err(NounDecodeError::ExpectedCell);
        }
        match atom.as_u64()? {
            0 => Ok(ProofVersion::V0),
            1 => Ok(ProofVersion::V1),
            2 => Ok(ProofVersion::V2),
            3 => Ok(ProofVersion::V3),
            5 => Ok(ProofVersion::V5),
            _ => Err(NounDecodeError::InvalidEnumVariant),
        }
    }
}

impl NounEncode for ProofVersion {
    fn to_noun<A: NounAllocator>(&self, allocator: &mut A) -> Noun {
        match self {
            ProofVersion::V0 => Atom::new(allocator, 0).as_noun(),
            ProofVersion::V1 => Atom::new(allocator, 1).as_noun(),
            ProofVersion::V2 => Atom::new(allocator, 2).as_noun(),
            ProofVersion::V3 => Atom::new(allocator, 3).as_noun(),
            ProofVersion::V5 => Atom::new(allocator, 5).as_noun(),
        }
    }
}

const MAX_DYCK_NODES: usize = 1 << 22;

enum DyckStep {
    Visit(Noun),
    EmitOne,
}

enum ReassembleStep {
    Parse,
    ExpectOneThenTail,
    BuildCell,
}

pub fn dyck_word(noun: Noun, space: &NounSpace) -> Vec<u64> {
    let mut dyck = Vec::new();
    do_dyck_word(noun, &mut dyck, space);
    dyck
}

fn try_do_dyck_word(
    noun: Noun,
    dyck: &mut Vec<u64>,
    space: &NounSpace,
) -> Result<(), ReassembleNounError> {
    let mut stack = vec![DyckStep::Visit(noun)];
    let mut visited: usize = 0;
    while let Some(step) = stack.pop() {
        match step {
            DyckStep::EmitOne => dyck.push(1),
            DyckStep::Visit(cur) => {
                visited = visited
                    .checked_add(1)
                    .ok_or(ReassembleNounError::InvalidDyck)?;
                if visited > MAX_DYCK_NODES {
                    return Err(ReassembleNounError::InvalidDyck);
                }
                if let Ok(cell) = cur.in_space(space).as_cell() {
                    dyck.push(0);
                    // Push in reverse order so traversal emits: 0, head, 1, tail.
                    stack.push(DyckStep::Visit(cell.tail().noun()));
                    stack.push(DyckStep::EmitOne);
                    stack.push(DyckStep::Visit(cell.head().noun()));
                }
            }
        }
    }
    Ok(())
}

fn do_dyck_word(noun: Noun, dyck: &mut Vec<u64>, space: &NounSpace) {
    try_do_dyck_word(noun, dyck, space).expect("dyck word node budget exceeded");
}

pub fn reassemble_noun<A: NounAllocator>(
    allocator: &mut A,
    leaf: &[u64],
    dyck: &[u64],
) -> Result<Noun, ReassembleNounError> {
    let total_nodes = leaf
        .len()
        .checked_add(dyck.len() / 2)
        .ok_or(ReassembleNounError::InvalidLeafOrDyckWord)?;
    if total_nodes > MAX_DYCK_NODES {
        return Err(ReassembleNounError::InvalidLeafOrDyckWord);
    }

    let mut work = vec![ReassembleStep::Parse];
    let mut values: Vec<Noun> = Vec::new();
    let mut leaf_index: usize = 0;
    let mut dyck_index: usize = 0;
    let mut visited: usize = 0;

    while let Some(step) = work.pop() {
        match step {
            ReassembleStep::Parse => {
                visited = visited
                    .checked_add(1)
                    .ok_or(ReassembleNounError::InvalidLeafOrDyckWord)?;
                if visited > MAX_DYCK_NODES {
                    return Err(ReassembleNounError::InvalidLeafOrDyckWord);
                }
                match dyck.get(dyck_index) {
                    Some(0) => {
                        dyck_index = dyck_index
                            .checked_add(1)
                            .ok_or(ReassembleNounError::InvalidDyck)?;
                        work.push(ReassembleStep::BuildCell);
                        work.push(ReassembleStep::ExpectOneThenTail);
                        work.push(ReassembleStep::Parse);
                    }
                    Some(1) | None => {
                        let atom = leaf
                            .get(leaf_index)
                            .ok_or(ReassembleNounError::InvalidLeafOrDyckWord)?;
                        leaf_index = leaf_index
                            .checked_add(1)
                            .ok_or(ReassembleNounError::InvalidLeafOrDyckWord)?;
                        values.push(Atom::new(allocator, *atom).as_noun());
                    }
                    Some(_) => return Err(ReassembleNounError::InvalidDyck),
                }
            }
            ReassembleStep::ExpectOneThenTail => {
                if dyck.get(dyck_index) != Some(&1) {
                    return Err(ReassembleNounError::InvalidDyck);
                }
                dyck_index = dyck_index
                    .checked_add(1)
                    .ok_or(ReassembleNounError::InvalidDyck)?;
                work.push(ReassembleStep::Parse);
            }
            ReassembleStep::BuildCell => {
                let tail = values
                    .pop()
                    .ok_or(ReassembleNounError::InvalidLeafOrDyckWord)?;
                let head = values
                    .pop()
                    .ok_or(ReassembleNounError::InvalidLeafOrDyckWord)?;
                values.push(T(allocator, &[head, tail]));
            }
        }
    }

    if leaf_index != leaf.len() || dyck_index != dyck.len() || values.len() != 1 {
        return Err(ReassembleNounError::InvalidLeafOrDyckWord);
    }
    values
        .pop()
        .ok_or(ReassembleNounError::InvalidLeafOrDyckWord)
}

#[cfg(test)]
mod tests {
    use nockvm::ext::NounExt;
    use nockvm::mem::{NockStack, NOCK_STACK_SIZE};
    use nockvm::noun::{IndirectAtom, Noun, D, T};
    use nockvm_macros::tas;
    use noun_serde::{NounDecode, NounEncode};

    use super::{Proof, ProofVersion};

    fn proof_with_noncanonical_marker(stack: &mut NockStack, version: u64) -> Noun {
        let words = [7_u64, 2_u64];
        let tail = unsafe { IndirectAtom::new_raw(stack, words.len(), words.as_ptr()) }.as_noun();
        let poly = T(stack, &[D(1), tail]);
        let object = T(stack, &[D(tas!(b"poly")), poly]);
        let objects = T(stack, &[object, D(0)]);
        T(stack, &[D(version), objects, D(0), D(0)])
    }

    #[test]
    fn decodes_and_reencodes_public_fixtures() {
        for (bytes, version) in [
            (
                include_bytes!("../../../../tools/roswell/tests/fixtures/proof-v0-len1.jam")
                    .as_slice(),
                ProofVersion::V0,
            ),
            (
                include_bytes!("../../../../tools/roswell/tests/fixtures/proof-v1-len1.jam")
                    .as_slice(),
                ProofVersion::V1,
            ),
            (
                include_bytes!("../../../../tools/roswell/tests/fixtures/proof-v2-len1.jam")
                    .as_slice(),
                ProofVersion::V2,
            ),
            (
                include_bytes!("../../../../tools/roswell/tests/fixtures/proof-v3-len1.jam")
                    .as_slice(),
                ProofVersion::V3,
            ),
        ] {
            let mut stack = NockStack::new(NOCK_STACK_SIZE, 0);
            let noun = <nockvm::noun::Noun as NounExt>::cue_bytes_slice(&mut stack, bytes)
                .expect("fixture should cue");
            let space = stack.noun_space();
            let proof = Proof::from_noun(&noun, &space).expect("fixture should decode");
            assert_eq!(proof.version, version);
            assert!(!proof.objects.is_empty());

            let encoded = proof.to_noun(&mut stack);
            let reparsed_space = stack.noun_space();
            let reparsed =
                Proof::from_noun(&encoded, &reparsed_space).expect("encoded proof decodes");
            assert_eq!(proof, reparsed);
            let reencoded = encoded.jam_self(&mut stack);
            assert_eq!(bytes, reencoded.0.as_ref());
        }
    }

    #[test]
    fn hardened_proof_versions_round_trip() {
        for version in [ProofVersion::V3, ProofVersion::V5] {
            let mut stack = NockStack::new(NOCK_STACK_SIZE, 0);
            let encoded = version.to_noun(&mut stack);
            let space = stack.noun_space();
            let decoded =
                ProofVersion::from_noun(&encoded, &space).expect("proof version should decode");
            assert_eq!(decoded, version);
        }
    }

    #[test]
    fn v2_decode_preserves_historical_terminal_marker_acceptance() {
        let mut stack = NockStack::new(NOCK_STACK_SIZE, 0);
        let noun = proof_with_noncanonical_marker(&mut stack, 2);
        let space = stack.noun_space();
        assert!(Proof::from_noun(&noun, &space).is_ok());
    }

    #[test]
    fn hardened_versions_reject_noncanonical_terminal_marker() {
        for version in [3, 5] {
            let mut stack = NockStack::new(NOCK_STACK_SIZE, 0);
            let noun = proof_with_noncanonical_marker(&mut stack, version);
            let space = stack.noun_space();
            assert!(Proof::from_noun(&noun, &space).is_err());
        }
    }

    #[test]
    fn dyck_word_and_reassemble_noun_handle_deep_tree_iteratively() {
        let mut stack = NockStack::new(1 << 21, 0);
        let depth = 20_000usize;
        let mut noun = D(7);
        for i in 0..depth {
            noun = T(&mut stack, &[noun, D((i as u64) + 1)]);
        }
        let space = stack.noun_space();
        let dyck = super::dyck_word(noun, &space);
        assert_eq!(dyck.len(), depth * 2);

        let mut leaves = Vec::with_capacity(depth + 1);
        leaves.push(7u64);
        for i in 0..depth {
            leaves.push((i as u64) + 1);
        }
        let rebuilt = super::reassemble_noun(&mut stack, &leaves, &dyck)
            .expect("deep left-nested dyck word should reassemble iteratively");
        let space2 = stack.noun_space();
        assert!(nockvm::ext::noun_equality(
            noun.in_space(&space2),
            rebuilt.in_space(&space2),
        ));
    }
}
