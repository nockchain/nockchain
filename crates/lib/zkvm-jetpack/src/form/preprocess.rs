use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, LazyLock, Mutex};

use nockchain_math::noun_ext::NounMathExt;
use nockvm::ext::NounExt;
use nockvm::mem::{NockStack, NOCK_STACK_SIZE};
use nockvm::noun::{Noun, NounSpace};
use noun_serde::{NounDecode, NounDecodeError};

use crate::form::math::prover::{degree_processing, ProcessedDegrees};
use crate::form::proof::{Constraints, ConstraintsSlice, CountMap, ProofVersion};

const CONSTRAINTS_0_1: &[u8] = include_bytes!("../../../../../hoon/jams/constraints-0-1.jam");
const CONSTRAINTS_2: &[u8] = include_bytes!("../../../../../hoon/jams/constraints-2.jam");

#[derive(Debug)]
pub enum PreprocessError {
    Cue,
    Decode,
    VersionMismatch { expected: u64, found: u64 },
}

impl fmt::Display for PreprocessError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PreprocessError::Cue => write!(f, "failed to cue constraints jam"),
            PreprocessError::Decode => write!(f, "failed to decode constraints noun"),
            PreprocessError::VersionMismatch { expected, found } => write!(
                f,
                "constraint version mismatch: expected {expected}, found {found}"
            ),
        }
    }
}

impl std::error::Error for PreprocessError {}

impl From<nockvm::interpreter::Error> for PreprocessError {
    fn from(_err: nockvm::interpreter::Error) -> Self {
        PreprocessError::Cue
    }
}

impl From<NounDecodeError> for PreprocessError {
    fn from(_err: NounDecodeError) -> Self {
        PreprocessError::Decode
    }
}

pub struct PreprocessData {
    pub constraints: Constraints,
    pub count_map: CountMap,
}

impl NounDecode for PreprocessData {
    fn from_noun(noun: &Noun, space: &NounSpace) -> Result<Self, NounDecodeError> {
        let [_degrees, constraints, count_map] = noun.uncell(space)?;
        Ok(Self {
            constraints: Constraints::from_noun(&constraints, space)?,
            count_map: CountMap::from_noun(&count_map, space)?,
        })
    }
}

fn load_preprocess(bytes: &[u8], expected_version: u64) -> Result<PreprocessData, PreprocessError> {
    let mut stack = NockStack::new(NOCK_STACK_SIZE, 0);
    let noun = Noun::cue_bytes_slice(&mut stack, bytes)?;
    let space = stack.noun_space();
    let [version, data] = noun.uncell(&space).map_err(|_| PreprocessError::Decode)?;
    let found = version
        .in_space(&space)
        .as_atom()
        .map_err(|_| PreprocessError::Decode)?
        .as_u64()
        .map_err(|_| PreprocessError::Decode)?;
    if found != expected_version {
        return Err(PreprocessError::VersionMismatch {
            expected: expected_version,
            found,
        });
    }
    Ok(PreprocessData::from_noun(&data, &space)?)
}

#[test]
#[cfg_attr(miri, ignore)]
fn borrowed_constraints_match_owned_before_and_after_order_reuse() {
    for bytes in [CONSTRAINTS_0_1, CONSTRAINTS_2] {
        let mut stack = NockStack::new(NOCK_STACK_SIZE, 0);
        let noun = Noun::cue_bytes_slice(&mut stack, bytes).expect("constraint fixture");
        let space = stack.noun_space();
        let [_, data] = noun.uncell(&space).expect("versioned data");
        let [_, map, _] = data.uncell(&space).expect("preprocess data");
        let owned = Constraints::try_from(map, &space).expect("owned constraints");
        let expected = owned.to_slice();
        for _ in 0..2 {
            let actual = ConstraintsSlice::try_from(map, &space).expect("borrowed constraints");
            assert!(actual == expected);
        }
    }
}

/// Run on control and candidate in alternating order. Exclude cue, the owned
/// oracle, comparisons and warmup; include the borrowed representation's drop.
#[test]
#[ignore = "paired release measurement"]
fn measure_constraint_decode() {
    use std::hint::black_box;
    use std::time::Instant;

    for (version, bytes) in [(0, CONSTRAINTS_0_1), (2, CONSTRAINTS_2)] {
        let mut stack = NockStack::new(NOCK_STACK_SIZE, 0);
        let noun = Noun::cue_bytes_slice(&mut stack, bytes).expect("constraint fixture");
        let space = stack.noun_space();
        let [_, data] = noun.uncell(&space).expect("versioned data");
        let [_, map, _] = data.uncell(&space).expect("preprocess data");
        let owned = Constraints::try_from(map, &space).expect("owned constraints");
        let expected = owned.to_slice();
        let decode = || ConstraintsSlice::try_from(black_box(map), &space).expect("constraints");
        assert!(decode() == expected);
        let mut samples = [0; 3];
        for elapsed in &mut samples {
            let start = Instant::now();
            let actual = decode();
            let duration = start.elapsed();
            assert!(actual == expected);
            let start = Instant::now();
            drop(actual);
            *elapsed = (duration + start.elapsed()).as_nanos();
        }
        samples.sort_unstable();
        eprintln!(
            "constraints={version} median_ns={} samples_ns={samples:?}",
            samples[1]
        );
    }
}

static PRE_V0_V1: LazyLock<PreprocessData> = LazyLock::new(|| {
    load_preprocess(CONSTRAINTS_0_1, 0).expect("failed to load constraints-0-1.jam")
});
static PRE_V2: LazyLock<PreprocessData> =
    LazyLock::new(|| load_preprocess(CONSTRAINTS_2, 2).expect("failed to load constraints-2.jam"));
static PRE_V0_V1_SLICE: LazyLock<ConstraintsSlice<'static>> =
    LazyLock::new(|| PRE_V0_V1.constraints.to_slice());
static PRE_V2_SLICE: LazyLock<ConstraintsSlice<'static>> =
    LazyLock::new(|| PRE_V2.constraints.to_slice());

struct ProcessedDegreesCache {
    inner: Mutex<HashMap<Vec<u64>, Arc<ProcessedDegreesPair<'static>>>>,
}

impl ProcessedDegreesCache {
    fn new() -> Self {
        Self {
            inner: Mutex::new(HashMap::new()),
        }
    }

    fn get_or_init(
        &self,
        heights: &[u64],
        constraints: &'static ConstraintsSlice<'static>,
    ) -> Arc<ProcessedDegreesPair<'static>> {
        let guard = match self.inner.lock() {
            Ok(guard) => guard,
            Err(err) => err.into_inner(),
        };
        if let Some(existing) = guard.get(heights) {
            return Arc::clone(existing);
        }
        drop(guard);

        let heights_vec = heights.to_vec();
        let base = degree_processing(&heights_vec, false, constraints);
        let extra = degree_processing(&heights_vec, true, constraints);
        let computed = Arc::new(ProcessedDegreesPair { base, extra });

        let mut guard = match self.inner.lock() {
            Ok(guard) => guard,
            Err(err) => err.into_inner(),
        };
        if let Some(existing) = guard.get(heights) {
            return Arc::clone(existing);
        }
        guard.insert(heights_vec, Arc::clone(&computed));
        computed
    }
}

static PRE_V0_V1_DEGREES: LazyLock<ProcessedDegreesCache> =
    LazyLock::new(ProcessedDegreesCache::new);
static PRE_V2_DEGREES: LazyLock<ProcessedDegreesCache> = LazyLock::new(ProcessedDegreesCache::new);

pub fn preprocess_for(version: &ProofVersion) -> &'static PreprocessData {
    match version {
        ProofVersion::V0 | ProofVersion::V1 => &PRE_V0_V1,
        ProofVersion::V2 | ProofVersion::V3 | ProofVersion::V5 => &PRE_V2,
    }
}

pub struct ProcessedDegreesPair<'a> {
    pub base: ProcessedDegrees<'a>,
    pub extra: ProcessedDegrees<'a>,
}

fn constraints_slice_for(version: &ProofVersion) -> &'static ConstraintsSlice<'static> {
    match version {
        ProofVersion::V0 | ProofVersion::V1 => &PRE_V0_V1_SLICE,
        ProofVersion::V2 | ProofVersion::V3 | ProofVersion::V5 => &PRE_V2_SLICE,
    }
}

fn processed_degrees_cache_for(version: &ProofVersion) -> &'static ProcessedDegreesCache {
    match version {
        ProofVersion::V0 | ProofVersion::V1 => &PRE_V0_V1_DEGREES,
        ProofVersion::V2 | ProofVersion::V3 | ProofVersion::V5 => &PRE_V2_DEGREES,
    }
}

pub fn preprocess_degrees(
    version: &ProofVersion,
    heights: &[u64],
) -> Arc<ProcessedDegreesPair<'static>> {
    let constraints = constraints_slice_for(version);
    processed_degrees_cache_for(version).get_or_init(heights, constraints)
}
