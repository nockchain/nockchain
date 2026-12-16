#![allow(dead_code)]

mod retention;

use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bincode::{config, Decode, Encode};
use blake3::{Hash, Hasher, OUT_LEN};
use nockvm::noun::DIRECT_MAX;
use nockvm::offset::PmaOffsetWords;
use nockvm::pma::{
    classify_pma_noun, Pma, PmaDirectJamConfig, PmaDirectJamError, PmaDirectReader,
    PmaFileMetadata, PmaRawNounKind,
};
use nockvm::serialization::met0_u64_to_usize;
pub(crate) use retention::RotationRetention;
use retention::{SnapshotImage, VerifiedImage};
use thiserror::Error;
use tracing::{debug, info};

use crate::event_log::{EventLog, EventLogError, ReadySnapshotRecord};
use crate::utils::durability;

const SNAPSHOT_MANIFEST_MAGIC: u64 = u64::from_le_bytes(*b"SNAPMAN1");
const SNAPSHOT_MANIFEST_VERSION: u32 = 2;
type HashBytes = [u8; OUT_LEN];

fn duration_ms(elapsed: Duration) -> f64 {
    elapsed.as_secs_f64() * 1000.0
}

#[derive(Clone, Copy, Debug, Encode, Decode, PartialEq, Eq)]
pub(crate) enum SnapshotKind {
    Epoch,
    Rotating,
}

#[derive(Clone, Debug, Encode, Decode, PartialEq, Eq)]
struct SnapshotManifestPayload {
    magic: u64,
    version: u32,
    kind: SnapshotKind,
    timestamp_tag: String,
    ker_hash: HashBytes,
    event_num: u64,
    pma_words: u64,
    alloc_words: u64,
    kernel_root_raw: u64,
    cold_offset: PmaOffsetWords,
    used_blake3: HashBytes,
    structure_blake3: Option<HashBytes>,
    created_at_ms: i64,
}

#[derive(Clone, Debug, Encode, Decode, PartialEq, Eq)]
pub(crate) struct SnapshotManifest {
    pub magic: u64,
    pub version: u32,
    pub kind: SnapshotKind,
    pub timestamp_tag: String,
    pub ker_hash: HashBytes,
    pub event_num: u64,
    pub pma_words: u64,
    pub alloc_words: u64,
    pub kernel_root_raw: u64,
    pub cold_offset: PmaOffsetWords,
    pub used_blake3: HashBytes,
    pub structure_blake3: Option<HashBytes>,
    pub created_at_ms: i64,
    pub checksum: HashBytes,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SnapshotVerifyMode {
    Fast,
    Full,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct JamStreamStats {
    pub bit_len: usize,
    pub byte_len: usize,
}

#[derive(Debug)]
pub(crate) struct SnapshotVerification {
    pub manifest: SnapshotManifest,
    pub file_metadata: PmaFileMetadata,
    pub used_blake3: HashBytes,
    pub structure_stats: Option<JamStreamStats>,
}

#[derive(Debug, Error)]
pub(crate) enum SnapshotManifestError {
    #[error("snapshot manifest io error: {0}")]
    Io(#[from] io::Error),
    #[error("snapshot manifest encode error: {0}")]
    Encode(#[from] bincode::error::EncodeError),
    #[error("snapshot manifest decode error: {0}")]
    Decode(#[from] bincode::error::DecodeError),
    #[error("snapshot manifest magic mismatch: expected {expected:#x}, found {found:#x}")]
    BadMagic { expected: u64, found: u64 },
    #[error("snapshot manifest version mismatch: expected {expected}, found {found}")]
    BadVersion { expected: u32, found: u32 },
    #[error("snapshot manifest checksum mismatch")]
    ChecksumMismatch,
}

#[derive(Debug, Error)]
pub(crate) enum SnapshotVerifyError {
    #[error("snapshot identity changed during verification")]
    IdentityChanged,
    #[error(transparent)]
    Manifest(#[from] SnapshotManifestError),
    #[error("snapshot PMA metadata error: {0}")]
    Pma(#[from] nockvm::pma::PmaError),
    #[error("snapshot PMA direct-reader error: {0}")]
    Direct(#[from] PmaDirectJamError),
    #[error("snapshot io error: {0}")]
    Io(#[from] io::Error),
    #[error("snapshot PMA words mismatch: manifest={manifest}, file={file}")]
    PmaWordsMismatch { manifest: u64, file: u64 },
    #[error("snapshot alloc words mismatch: manifest={manifest}, file={file}")]
    AllocWordsMismatch { manifest: u64, file: u64 },
    #[error("snapshot used-range hash mismatch")]
    UsedHashMismatch {
        expected: HashBytes,
        actual: HashBytes,
    },
    #[error("snapshot structure hash mismatch")]
    StructureHashMismatch {
        expected: HashBytes,
        actual: HashBytes,
    },
    #[error("snapshot cold_offset {cold_offset} is out of bounds for alloc_words {alloc_words}")]
    ColdOffsetOutOfBounds {
        cold_offset: PmaOffsetWords,
        alloc_words: u64,
    },
}

#[derive(Debug, Error)]
pub(crate) enum SnapshotBuildError {
    #[error(transparent)]
    Verify(#[from] SnapshotVerifyError),
    #[error(transparent)]
    Manifest(#[from] SnapshotManifestError),
    #[error(transparent)]
    EventLog(#[from] EventLogError),
    #[error("snapshot build io error: {0}")]
    Io(#[from] io::Error),
}

#[derive(Debug, Error)]
pub(crate) enum SnapshotRestoreError {
    #[error(transparent)]
    Verify(#[from] SnapshotVerifyError),
    #[error("snapshot restore io error: {0}")]
    Io(#[from] io::Error),
}

#[derive(Debug, Error)]
pub(crate) enum SnapshotCleanupError {
    #[error(transparent)]
    EventLog(#[from] EventLogError),
    #[error("snapshot cleanup io error: {0}")]
    Io(#[from] io::Error),
}

#[derive(Debug)]
pub(crate) enum RotatingSnapshotBuildStatus {
    NotCreated,
    Created,
    CreatedWithCleanupError(SnapshotBuildError),
}

impl RotatingSnapshotBuildStatus {
    pub(crate) fn created(&self) -> bool {
        matches!(
            self,
            RotatingSnapshotBuildStatus::Created
                | RotatingSnapshotBuildStatus::CreatedWithCleanupError(_)
        )
    }

    pub(crate) fn cleanup_error(&self) -> Option<&SnapshotBuildError> {
        match self {
            RotatingSnapshotBuildStatus::CreatedWithCleanupError(err) => Some(err),
            _ => None,
        }
    }
}

impl SnapshotManifest {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        kind: SnapshotKind,
        timestamp_tag: String,
        ker_hash: Hash,
        event_num: u64,
        pma_words: u64,
        alloc_words: u64,
        kernel_root_raw: u64,
        cold_offset: PmaOffsetWords,
        used_blake3: Hash,
        structure_blake3: Option<Hash>,
        created_at_ms: i64,
    ) -> Result<Self, SnapshotManifestError> {
        let mut manifest = Self {
            magic: SNAPSHOT_MANIFEST_MAGIC,
            version: SNAPSHOT_MANIFEST_VERSION,
            kind,
            timestamp_tag,
            ker_hash: to_hash_bytes(ker_hash),
            event_num,
            pma_words,
            alloc_words,
            kernel_root_raw,
            cold_offset,
            used_blake3: to_hash_bytes(used_blake3),
            structure_blake3: structure_blake3.map(to_hash_bytes),
            created_at_ms,
            checksum: [0; OUT_LEN],
        };
        manifest.checksum = manifest.compute_checksum()?;
        Ok(manifest)
    }

    pub(crate) fn validate(&self) -> Result<(), SnapshotManifestError> {
        if self.magic != SNAPSHOT_MANIFEST_MAGIC {
            return Err(SnapshotManifestError::BadMagic {
                expected: SNAPSHOT_MANIFEST_MAGIC,
                found: self.magic,
            });
        }
        if self.version != SNAPSHOT_MANIFEST_VERSION {
            return Err(SnapshotManifestError::BadVersion {
                expected: SNAPSHOT_MANIFEST_VERSION,
                found: self.version,
            });
        }
        if self.compute_checksum()? != self.checksum {
            return Err(SnapshotManifestError::ChecksumMismatch);
        }
        Ok(())
    }

    pub(crate) fn encode(&self) -> Result<Vec<u8>, SnapshotManifestError> {
        self.validate()?;
        Ok(bincode::encode_to_vec(self, config::standard())?)
    }

    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, SnapshotManifestError> {
        let (manifest, _) = bincode::decode_from_slice::<Self, _>(bytes, config::standard())?;
        manifest.validate()?;
        Ok(manifest)
    }

    pub(crate) fn read_from_path(path: &Path) -> Result<Self, SnapshotManifestError> {
        let bytes = fs::read(path)?;
        Self::decode(&bytes)
    }

    pub(crate) fn write_to_path(&self, path: &Path) -> Result<(), SnapshotManifestError> {
        let bytes = self.encode()?;
        durability::write_atomic(path, &bytes, "snapshot_manifest_write")?;
        Ok(())
    }

    fn payload(&self) -> SnapshotManifestPayload {
        SnapshotManifestPayload {
            magic: self.magic,
            version: self.version,
            kind: self.kind,
            timestamp_tag: self.timestamp_tag.clone(),
            ker_hash: self.ker_hash,
            event_num: self.event_num,
            pma_words: self.pma_words,
            alloc_words: self.alloc_words,
            kernel_root_raw: self.kernel_root_raw,
            cold_offset: self.cold_offset,
            used_blake3: self.used_blake3,
            structure_blake3: self.structure_blake3,
            created_at_ms: self.created_at_ms,
        }
    }

    fn compute_checksum(&self) -> Result<HashBytes, SnapshotManifestError> {
        let payload = self.payload();
        compute_checksum(&payload)
    }
}

pub(crate) fn verify_snapshot(
    manifest_path: &Path,
    pma_path: &Path,
    mode: SnapshotVerifyMode,
) -> Result<SnapshotVerification, SnapshotVerifyError> {
    verify_snapshot_inner(manifest_path, pma_path, mode, VerifyPasses::Serial(None))
}

fn check_stop(stop: Option<&AtomicBool>) -> io::Result<()> {
    if stop.is_some_and(|flag| flag.load(Ordering::Acquire)) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    Ok(())
}

enum VerifyPasses<'a> {
    Serial(Option<&'a AtomicBool>),
    NewImage,
}

fn verify_snapshot_inner(
    manifest_path: &Path,
    pma_path: &Path,
    mode: SnapshotVerifyMode,
    passes: VerifyPasses<'_>,
) -> Result<SnapshotVerification, SnapshotVerifyError> {
    let verify_start = Instant::now();
    debug!(
        mode = ?mode,
        manifest_path = ?manifest_path,
        pma_path = ?pma_path,
        "snapshot verify start"
    );
    let stage_start = Instant::now();
    let manifest = SnapshotManifest::read_from_path(manifest_path)?;
    debug!(
        mode = ?mode,
        event_num = manifest.event_num,
        elapsed_ms = duration_ms(stage_start.elapsed()),
        "snapshot verify stage done: read_manifest"
    );
    let stage_start = Instant::now();
    let file_metadata = Pma::read_file_metadata(pma_path)?;
    debug!(
        mode = ?mode,
        event_num = manifest.event_num,
        elapsed_ms = duration_ms(stage_start.elapsed()),
        "snapshot verify stage done: read_pma_metadata"
    );
    let stage_start = Instant::now();
    if manifest.pma_words != file_metadata.data_words {
        return Err(SnapshotVerifyError::PmaWordsMismatch {
            manifest: manifest.pma_words,
            file: file_metadata.data_words,
        });
    }
    if manifest.alloc_words != file_metadata.alloc_words {
        return Err(SnapshotVerifyError::AllocWordsMismatch {
            manifest: manifest.alloc_words,
            file: file_metadata.alloc_words,
        });
    }
    debug!(
        mode = ?mode,
        event_num = manifest.event_num,
        elapsed_ms = duration_ms(stage_start.elapsed()),
        "snapshot verify stage done: validate_file_metadata"
    );

    let hash = |stop| verify_used_prefix(pma_path, &manifest, mode, stop);
    let nouns = |stop: Option<&AtomicBool>| verify_snapshot_nouns(pma_path, &manifest, mode, stop);
    let serial = |stop| Ok::<_, SnapshotVerifyError>((hash(stop)?, nouns(stop)?));
    let (digest, structure) = match passes {
        VerifyPasses::Serial(stop) => serial(stop)?,
        // New manifests never request a jam. Keep the potentially much larger
        // backreference table behind the digest check if a different one is read.
        VerifyPasses::NewImage if manifest.structure_blake3.is_some() => serial(None)?,
        VerifyPasses::NewImage => {
            // The durable, immutable pair is version-checked around both passes.
            // Only the hash reader leaves this thread, never the live PMA or log.
            let cancel_walk = AtomicBool::new(false);
            let dispatch = tracing::dispatcher::get_default(Clone::clone);
            thread::scope(|scope| {
                let builder = thread::Builder::new().name("snapshot-hash".into());
                let worker = builder.spawn_scoped(scope, || {
                    let _guard = tracing::dispatcher::set_default(&dispatch);
                    hash(None).inspect_err(|_| cancel_walk.store(true, Ordering::Release))
                });
                let worker = match worker {
                    Ok(worker) => worker,
                    Err(err) => {
                        debug!(error = %err, "snapshot hash thread unavailable; verifying serially");
                        return serial(None);
                    }
                };
                // Join even on a malformed graph. As in serial verification, a
                // short read or digest mismatch takes precedence over a bad edge.
                let structure = nouns(Some(&cancel_walk));
                let digest = worker
                    .join()
                    .map_err(|_| io::Error::other("snapshot hash worker panicked"))??;
                Ok((digest, structure?))
            })?
        }
    };
    let (used_blake3, hash_elapsed) = digest;
    let (structure_stats, structure_elapsed) = structure;
    let verification = SnapshotVerification {
        manifest,
        file_metadata,
        used_blake3,
        structure_stats,
    };
    info!(
        mode = ?mode,
        event_num = verification.manifest.event_num,
        alloc_words = verification.manifest.alloc_words,
        hash_ms = duration_ms(hash_elapsed),
        structure_ms = duration_ms(structure_elapsed),
        elapsed_ms = duration_ms(verify_start.elapsed()),
        "snapshot verify done"
    );
    Ok(verification)
}

fn verify_used_prefix(
    pma_path: &Path,
    manifest: &SnapshotManifest,
    mode: SnapshotVerifyMode,
    stop: Option<&AtomicBool>,
) -> Result<(HashBytes, Duration), SnapshotVerifyError> {
    let stage_start = Instant::now();
    let used_blake3 = to_hash_bytes(hash_prefix(
        &mut File::open(pma_path)?,
        manifest.alloc_words.saturating_mul(8),
        None,
        stop,
    )?);
    let hash_elapsed = stage_start.elapsed();
    debug!(
        mode = ?mode,
        event_num = manifest.event_num,
        elapsed_ms = duration_ms(hash_elapsed),
        "snapshot verify stage done: hash_used_prefix"
    );
    if used_blake3 != manifest.used_blake3 {
        return Err(SnapshotVerifyError::UsedHashMismatch {
            expected: manifest.used_blake3,
            actual: used_blake3,
        });
    }
    Ok((used_blake3, hash_elapsed))
}

fn verify_snapshot_nouns(
    pma_path: &Path,
    manifest: &SnapshotManifest,
    mode: SnapshotVerifyMode,
    stop: Option<&AtomicBool>,
) -> Result<(Option<JamStreamStats>, Duration), SnapshotVerifyError> {
    let stage_start = Instant::now();
    let mut reader = PmaDirectReader::from_path(
        pma_path,
        manifest.pma_words,
        manifest.alloc_words,
        PmaDirectJamConfig {
            require_direct_io: false,
            ..PmaDirectJamConfig::default()
        },
    )?;
    debug!(
        mode = ?mode,
        event_num = manifest.event_num,
        elapsed_ms = duration_ms(stage_start.elapsed()),
        "snapshot verify stage done: open_direct_reader"
    );
    let stage_start = Instant::now();
    validate_root_raw(&mut reader, manifest.kernel_root_raw)?;
    debug!(
        mode = ?mode,
        event_num = manifest.event_num,
        elapsed_ms = duration_ms(stage_start.elapsed()),
        "snapshot verify stage done: validate_root_raw"
    );
    let stage_start = Instant::now();
    validate_cold_offset(&mut reader, manifest.cold_offset)?;
    debug!(
        mode = ?mode,
        event_num = manifest.event_num,
        elapsed_ms = duration_ms(stage_start.elapsed()),
        "snapshot verify stage done: validate_cold_offset"
    );

    let structure_start = Instant::now();
    let structure_stats = match (mode, manifest.structure_blake3) {
        (SnapshotVerifyMode::Fast, _) => None,
        (SnapshotVerifyMode::Full, None) => {
            let stage_start = Instant::now();
            validate_graph(&mut reader, manifest.kernel_root_raw, stop)?;
            debug!(
                event_num = manifest.event_num,
                elapsed_ms = duration_ms(stage_start.elapsed()),
                "snapshot verify stage done: validate_graph"
            );
            None
        }
        (SnapshotVerifyMode::Full, Some(expected)) => {
            let stage_start = Instant::now();
            let stats = verify_structure(&mut reader, manifest.kernel_root_raw, expected, stop)?;
            debug!(
                mode = ?mode,
                event_num = manifest.event_num,
                bit_len = stats.bit_len,
                byte_len = stats.byte_len,
                elapsed_ms = duration_ms(stage_start.elapsed()),
                "snapshot verify stage done: verify_structure"
            );
            Some(stats)
        }
    };
    Ok((structure_stats, structure_start.elapsed()))
}

pub(crate) fn maybe_create_epoch_snapshot(
    event_log: &mut EventLog,
    pma: &Pma,
    ker_hash: Hash,
    event_num: u64,
    kernel_root_raw: u64,
    cold_offset: PmaOffsetWords,
) -> Result<bool, SnapshotBuildError> {
    if event_log.has_ready_snapshot()? {
        return Ok(false);
    }
    create_ready_snapshot(
        event_log,
        pma,
        SnapshotKind::Epoch,
        "epoch".to_string(),
        "epoch".to_string(),
        ker_hash,
        event_num,
        kernel_root_raw,
        cold_offset,
        None,
    )?;
    Ok(true)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn maybe_create_rotating_snapshot(
    retention: &mut RotationRetention,
    event_log: &mut EventLog,
    pma: &Pma,
    ker_hash: Hash,
    event_num: u64,
    kernel_root_raw: u64,
    cold_offset: PmaOffsetWords,
    cumulative_processing_time: Duration,
    rotating_snapshot_interval_time: Option<Duration>,
) -> Result<RotatingSnapshotBuildStatus, SnapshotBuildError> {
    let Some(interval) = rotating_snapshot_interval_time else {
        return Ok(RotatingSnapshotBuildStatus::NotCreated);
    };
    if cumulative_processing_time < interval || retention.pending() || retention.stopping() {
        return Ok(RotatingSnapshotBuildStatus::NotCreated);
    }
    let created_at_ms = current_time_ms()?;
    let timestamp_tag = format!("{created_at_ms:020}-{event_num:020}");
    let file_stem = format!("snap-{timestamp_tag}");
    let base_snapshot_id = event_log.active_snapshot_id()?;
    let created = create_ready_snapshot(
        event_log,
        pma,
        SnapshotKind::Rotating,
        timestamp_tag,
        file_stem,
        ker_hash,
        event_num,
        kernel_root_raw,
        cold_offset,
        base_snapshot_id,
    )?;
    let rotations = match retire_old_rotating_snapshots(event_log) {
        Ok(rotations) => rotations,
        Err(err) => {
            return Ok(RotatingSnapshotBuildStatus::CreatedWithCleanupError(
                snapshot_cleanup_into_build(err),
            ));
        }
    };
    if event_log.rotating_retention && !retention.stopping() {
        if let Err(err) = retention.start(created, rotations) {
            return Ok(RotatingSnapshotBuildStatus::CreatedWithCleanupError(err));
        }
    }
    Ok(RotatingSnapshotBuildStatus::Created)
}

#[cfg(test)]
pub(crate) fn verify_rotation_pair_for_test(
    log: &mut EventLog,
    tip: u64,
) -> Result<(), SnapshotBuildError> {
    let rotations = log.ready_rotating_snapshots()?;
    let newest =
        SnapshotImage::capture(rotations[0].clone())?.verify(VerifyPasses::Serial(None))?;
    let mut retention = RotationRetention::default();
    retention.start(newest, rotations)?;
    retention.finish(log, tip)
}

pub(crate) fn has_gc_anchor(log: &mut EventLog) -> Result<bool, EventLogError> {
    let floor = log.replay_floor()?;
    if floor == 0 {
        return log.has_ready_snapshot();
    }
    let Some(tip) = log.max_event_num()? else {
        return Ok(false);
    };
    for record in log.list_ready_snapshots()? {
        if record.event_num < floor || !log.covers_suffix(record.event_num, tip)? {
            continue;
        }
        if let Ok(verified) = verify_snapshot(
            Path::new(&record.manifest_path),
            Path::new(&record.pma_path),
            SnapshotVerifyMode::Full,
        ) {
            if verified.manifest.event_num == record.event_num
                && record.used_blake3 == verified.manifest.used_blake3
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

pub(crate) fn restore_verified_snapshot(
    record: &ReadySnapshotRecord,
    operative_pma_path: &Path,
) -> Result<SnapshotManifest, SnapshotRestoreError> {
    let verification = verify_snapshot(
        Path::new(&record.manifest_path),
        Path::new(&record.pma_path),
        SnapshotVerifyMode::Full,
    )?;
    let tmp_path = operative_pma_path.with_extension("restore.tmp");
    let metadata = verification.file_metadata;
    copy_snapshot_file(
        Path::new(&record.pma_path),
        &tmp_path,
        metadata.alloc_words..metadata.data_words,
        SnapshotCopy::Restore,
    )?;
    replace_file(&tmp_path, operative_pma_path)?;
    Ok(verification.manifest)
}

pub(crate) fn cleanup_snapshot_artifacts(
    event_log: &mut EventLog,
    pma_dir: &Path,
) -> Result<(), SnapshotCleanupError> {
    retire_old_rotating_snapshots(event_log)?;
    if !pma_dir.exists() {
        return Ok(());
    }

    let tracked_paths: HashSet<_> = event_log
        .list_ready_snapshots()?
        .into_iter()
        .flat_map(|snapshot| {
            [
                tracked_snapshot_path(pma_dir, &snapshot.pma_path),
                tracked_snapshot_path(pma_dir, &snapshot.manifest_path),
            ]
        })
        .collect();

    let corrupted_dir = pma_dir.join("corrupted_pma");
    for entry in fs::read_dir(pma_dir)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !is_snapshot_artifact(name) || tracked_paths.contains(&normalize_snapshot_path(&path)) {
            continue;
        }
        fs::create_dir_all(&corrupted_dir)?;
        move_to_corrupted_dir(&path, &corrupted_dir)?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn create_ready_snapshot(
    event_log: &mut EventLog,
    pma: &Pma,
    kind: SnapshotKind,
    timestamp_tag: String,
    file_stem: String,
    ker_hash: Hash,
    event_num: u64,
    kernel_root_raw: u64,
    cold_offset: PmaOffsetWords,
    base_snapshot_id: Option<i64>,
) -> Result<VerifiedImage, SnapshotBuildError> {
    let pma_dir = pma.path().parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "PMA path missing parent directory for snapshot",
        )
    })?;
    fs::create_dir_all(pma_dir)?;
    let snapshot_pma_path = pma_dir.join(format!("{file_stem}.pma"));
    let snapshot_manifest_path = pma_dir.join(format!("{file_stem}.manifest"));
    let tmp_snapshot_pma_path = pma_dir.join(format!("{file_stem}.pma.tmp"));
    let created_at_ms = current_time_ms()?;

    let sync_start = Instant::now();
    pma.sync_used_data()?;
    pma.sync_trailer()?;
    durability::sync_path_data(pma.path(), "snapshot_source_pma_fdatasync")?;
    debug!(
        event_num,
        elapsed_ms = duration_ms(sync_start.elapsed()),
        "snapshot source sync done"
    );

    let copy_start = Instant::now();
    let alloc_words = pma.alloc_offset_words();
    let pma_words = u64::try_from(pma.size_words()).expect("PMA size exceeds u64");
    let used_bytes = alloc_words
        .checked_bytes()
        .expect("PMA alloc offset exceeds u64 byte range");
    let (copied_hash, file_sync) = copy_snapshot_file(
        pma.path(),
        &tmp_snapshot_pma_path,
        alloc_words.words()..pma_words,
        SnapshotCopy::Build,
    )?;
    let copy_elapsed = copy_start.elapsed();
    debug!(
        event_num,
        src = ?pma.path(),
        dst = ?tmp_snapshot_pma_path,
        len_bytes = used_bytes,
        hashed_during_copy = copied_hash.is_some(),
        elapsed_ms = duration_ms(copy_elapsed),
        "snapshot file copy done"
    );
    let publish_start = Instant::now();
    replace_file(&tmp_snapshot_pma_path, &snapshot_pma_path)?;
    debug!(
        event_num,
        elapsed_ms = duration_ms(publish_start.elapsed()),
        "snapshot PMA rename and directory sync done"
    );
    let used_blake3 = if let Some(hash) = copied_hash {
        hash
    } else {
        // Filesystem copies (including macOS clones) don't expose the byte stream.
        let hash_start = Instant::now();
        let hash = Hash::from_bytes(hash_file_prefix(&snapshot_pma_path, used_bytes)?);
        debug!(
            event_num,
            path = ?snapshot_pma_path,
            len_bytes = used_bytes,
            elapsed_ms = duration_ms(hash_start.elapsed()),
            "snapshot used-range hash done"
        );
        hash
    };
    let manifest_start = Instant::now();
    let manifest = SnapshotManifest::new(
        kind,
        timestamp_tag.clone(),
        ker_hash,
        event_num,
        pma_words,
        alloc_words.into(),
        kernel_root_raw,
        cold_offset,
        used_blake3,
        None,
        created_at_ms,
    )?;
    manifest.write_to_path(&snapshot_manifest_path)?;
    debug!(
        event_num,
        elapsed_ms = duration_ms(manifest_start.elapsed()),
        "snapshot manifest write done"
    );

    let record = ReadySnapshotRecord {
        snapshot_id: 0,
        kind: snapshot_kind_name(kind).to_string(),
        event_num,
        pma_path: snapshot_pma_path.to_string_lossy().into_owned(),
        manifest_path: snapshot_manifest_path.to_string_lossy().into_owned(),
        alloc_words: alloc_words.into(),
        kernel_root_raw,
        cold_offset,
        used_blake3: manifest.used_blake3.to_vec(),
        structure_blake3: manifest.structure_blake3.map(|hash| hash.to_vec()),
        created_at_ms,
        activated_at_ms: Some(created_at_ms),
        base_snapshot_id,
        timestamp_tag,
    };
    let verify_start = Instant::now();
    let verification = SnapshotImage::capture(record)
        .map_err(SnapshotVerifyError::from)
        .and_then(|image| image.verify(VerifyPasses::NewImage))
        .and_then(|verified| {
            if verified.checksum == manifest.checksum {
                Ok(verified)
            } else {
                Err(SnapshotVerifyError::IdentityChanged)
            }
        });
    let mut verified = verification.inspect_err(|_| {
        let _ = fs::remove_file(&snapshot_manifest_path);
        let _ = fs::remove_file(&snapshot_pma_path);
    })?;
    debug!(
        event_num,
        manifest_path = ?snapshot_manifest_path,
        pma_path = ?snapshot_pma_path,
        elapsed_ms = duration_ms(verify_start.elapsed()),
        "snapshot verify build stage done"
    );

    let ready_start = Instant::now();
    verified.publish(event_log)?;
    info!(
        event_num,
        source_sync_ms = duration_ms(copy_start.duration_since(sync_start)),
        capture_ms = duration_ms(copy_elapsed.saturating_sub(file_sync)),
        file_sync_ms = duration_ms(file_sync),
        rename_hash_manifest_ms = duration_ms(verify_start.duration_since(publish_start)),
        verify_ms = duration_ms(ready_start.duration_since(verify_start)),
        elapsed_ms = duration_ms(ready_start.elapsed()),
        "snapshot ready record insert done"
    );
    Ok(verified)
}

fn retire_old_rotating_snapshots(
    event_log: &mut EventLog,
) -> Result<Vec<ReadySnapshotRecord>, SnapshotCleanupError> {
    let retire_start = Instant::now();
    let mut rotating = event_log.ready_rotating_snapshots()?;
    let mut retired_count = 0usize;
    for snapshot in rotating.iter().skip(2) {
        let pma_path = Path::new(&snapshot.pma_path);
        if pma_path.exists() {
            fs::remove_file(pma_path)?;
        }
        let manifest_path = Path::new(&snapshot.manifest_path);
        if manifest_path.exists() {
            fs::remove_file(manifest_path)?;
        }
        event_log.retire_snapshot(snapshot.snapshot_id)?;
        retired_count += 1;
    }
    debug!(
        retired_count,
        elapsed_ms = duration_ms(retire_start.elapsed()),
        "retire old rotating snapshots done"
    );
    rotating.truncate(2);
    Ok(rotating)
}

fn snapshot_cleanup_into_build(err: SnapshotCleanupError) -> SnapshotBuildError {
    match err {
        SnapshotCleanupError::EventLog(err) => SnapshotBuildError::EventLog(err),
        SnapshotCleanupError::Io(err) => SnapshotBuildError::Io(err),
    }
}

fn tracked_snapshot_path(pma_dir: &Path, raw: &str) -> PathBuf {
    let pma_dir = normalize_snapshot_path(pma_dir);
    let path = Path::new(raw);
    if path.is_absolute() {
        return normalize_snapshot_path(path);
    }

    let path = normalize_snapshot_path(path);
    let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    else {
        return pma_dir.join(path);
    };

    // Older event-log rows may store paths like `./.data.nockchain/pma/epoch.pma`.
    // If `pma_dir` already names that directory, keep the tracked file in `pma_dir`
    // instead of treating the whole relative path as a child of `pma_dir`.
    if path_has_suffix(&pma_dir, parent) {
        if let Some(file_name) = path.file_name() {
            return pma_dir.join(file_name);
        }
    }

    pma_dir.join(path)
}

fn normalize_snapshot_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    normalized.push(component.as_os_str());
                }
            }
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => {
                normalized.push(component.as_os_str());
            }
        }
    }
    normalized
}

fn path_has_suffix(path: &Path, suffix: &Path) -> bool {
    let path_components: Vec<_> = path.components().collect();
    let suffix_components: Vec<_> = suffix.components().collect();
    path_components.ends_with(&suffix_components)
}

fn is_snapshot_artifact(name: &str) -> bool {
    matches!(
        name,
        "epoch.pma" | "epoch.manifest" | "epoch.tmp" | "epoch.pma.tmp" | "epoch.manifest.tmp"
    ) || name.starts_with("snap-")
}

fn move_to_corrupted_dir(path: &Path, corrupted_dir: &Path) -> Result<(), io::Error> {
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "snapshot artifact missing filename",
            )
        })?;
    let mut target = corrupted_dir.join(file_name);
    let mut suffix = 1usize;
    while target.exists() {
        target = corrupted_dir.join(format!("{file_name}.{suffix}"));
        suffix = suffix.saturating_add(1);
    }
    fs::rename(path, &target)?;
    sync_parent_dir(&target)?;
    Ok(())
}

fn snapshot_kind_name(kind: SnapshotKind) -> &'static str {
    match kind {
        SnapshotKind::Epoch => "epoch",
        SnapshotKind::Rotating => "rotating",
    }
}

fn validate_root_raw(
    reader: &mut PmaDirectReader,
    kernel_root_raw: u64,
) -> Result<(), SnapshotVerifyError> {
    match classify_pma_noun(kernel_root_raw)? {
        PmaRawNounKind::Direct(_) => Ok(()),
        PmaRawNounKind::Indirect { offset } => {
            let _ = reader.indirect_atom_words(offset.words())?;
            Ok(())
        }
        PmaRawNounKind::Cell { offset } => {
            let _ = reader.read_cell(offset.words())?;
            Ok(())
        }
    }
}

fn validate_cold_offset(
    reader: &mut PmaDirectReader,
    cold_offset: PmaOffsetWords,
) -> Result<(), SnapshotVerifyError> {
    let alloc_words = reader.alloc_words();
    if cold_offset.words() >= alloc_words {
        return Err(SnapshotVerifyError::ColdOffsetOutOfBounds {
            cold_offset,
            alloc_words,
        });
    }
    let _ = reader.read_u64(cold_offset.words())?;
    Ok(())
}

// The independent used-range digest covers every atom byte. Without a jam digest,
// only cell edges and indirect atom extents need walking. Mark cells only:
// an indirect reference to the same offset must still validate its own header.
fn validate_graph(
    reader: &mut PmaDirectReader,
    root: u64,
    stop: Option<&AtomicBool>,
) -> Result<(), SnapshotVerifyError> {
    // Allocate one bitmap page per touched 256 KiB, not per declared file size.
    // Most consecutive cells share a bitmap page. Cache its stable index,
    // not a reference into the hash table that could move on insertion.
    let mut slots = HashMap::new();
    let mut pages = Vec::new();
    let mut current = (u64::MAX, 0);
    // Follow a single non-direct child in place. Only a fork needs a
    // deferred tail; a long left spine of cells ending in atoms needs none.
    let mut stack = Vec::new();
    let mut next = Some(root);
    let mut batch = 0u8;
    while let Some(raw) = next.take().or_else(|| stack.pop()) {
        if batch == 0 {
            check_stop(stop)?;
        }
        batch = batch.wrapping_add(1);
        match classify_pma_noun(raw)? {
            PmaRawNounKind::Direct(_) => {}
            PmaRawNounKind::Indirect { offset } => {
                // No bit length is consumed here. The header bounds the entire
                // extent, and the prefix hash covers the final word.
                reader.indirect_atom_words(offset.words())?;
            }
            PmaRawNounKind::Cell { offset } => {
                let word = offset.words();
                let index = word >> 15;
                if index != current.0 {
                    let slot = slots.entry(index).or_insert_with(|| {
                        pages.push(Box::new([0u64; 512]));
                        pages.len() - 1
                    });
                    current = (index, *slot);
                }
                let page = &mut pages[current.1];
                let slot = &mut page[((word >> 6) & 511) as usize];
                let mask = 1 << (word % 64);
                if *slot & mask != 0 {
                    continue;
                }
                *slot |= mask;
                let (head, tail) = reader.read_cell(word)?;
                if head > DIRECT_MAX {
                    next = Some(head);
                    if tail > DIRECT_MAX {
                        stack.push(tail);
                    }
                } else if tail > DIRECT_MAX {
                    next = Some(tail);
                }
            }
        }
    }
    Ok(())
}

fn verify_structure(
    reader: &mut PmaDirectReader,
    root: u64,
    expected: HashBytes,
    stop: Option<&AtomicBool>,
) -> Result<JamStreamStats, SnapshotVerifyError> {
    let mut writer = StructureBitWriter::new();
    let mut backrefs: HashMap<u64, usize> = HashMap::new();
    let mut stack = vec![root];

    while let Some(noun_raw) = stack.pop() {
        check_stop(stop)?;
        let kind = classify_pma_noun(noun_raw)?;
        if let Some(backref) = backrefs.get(&noun_raw).copied() {
            match kind {
                PmaRawNounKind::Direct(value) => {
                    let atom_bits = met0_u64_to_usize(value);
                    if met0_u64_to_usize(backref as u64) < atom_bits {
                        mat_backref(&mut writer, backref)?;
                    } else {
                        mat_direct_atom(&mut writer, value)?;
                    }
                }
                PmaRawNounKind::Indirect { offset } => {
                    let atom_bits = reader.indirect_atom_bits(offset.words())?;
                    if met0_u64_to_usize(backref as u64) < atom_bits {
                        mat_backref(&mut writer, backref)?;
                    } else {
                        mat_indirect_atom(reader, &mut writer, offset.words(), atom_bits, stop)?;
                    }
                }
                PmaRawNounKind::Cell { .. } => {
                    mat_backref(&mut writer, backref)?;
                }
            }
            continue;
        }

        backrefs.insert(noun_raw, writer.bit_len());
        match kind {
            PmaRawNounKind::Direct(value) => {
                mat_direct_atom(&mut writer, value)?;
            }
            PmaRawNounKind::Indirect { offset } => {
                let atom_bits = reader.indirect_atom_bits(offset.words())?;
                mat_indirect_atom(reader, &mut writer, offset.words(), atom_bits, stop)?;
            }
            PmaRawNounKind::Cell { offset } => {
                let (head, tail) = reader.read_cell(offset.words())?;
                mat_cell(&mut writer)?;
                stack.push(tail);
                stack.push(head);
            }
        }
    }

    let (stats, actual) = writer.finish();
    if actual != expected {
        return Err(SnapshotVerifyError::StructureHashMismatch { expected, actual });
    }
    Ok(stats)
}

fn compute_checksum<T: Encode>(value: &T) -> Result<HashBytes, SnapshotManifestError> {
    let encoded = bincode::encode_to_vec(value, config::standard())?;
    let mut hasher = Hasher::new();
    hasher.update(&encoded);
    Ok(*hasher.finalize().as_bytes())
}

fn to_hash_bytes(hash: Hash) -> HashBytes {
    *hash.as_bytes()
}

fn hash_file_prefix(path: &Path, len_bytes: u64) -> Result<HashBytes, io::Error> {
    hash_prefix(&mut File::open(path)?, len_bytes, None, None).map(to_hash_bytes)
}

// Hash exactly the allocated bytes. For a sparse build, hash the bytes sent to
// the writer; Full verification still rereads the published file independently.
fn hash_prefix(
    input: &mut File,
    len_bytes: u64,
    mut copy: Option<&mut File>,
    stop: Option<&AtomicBool>,
) -> io::Result<Hash> {
    let mut hasher = Hasher::new();
    let mut remaining = len_bytes;
    let mut buf = vec![0u8; len_bytes.min(128 * 1024) as usize];
    while remaining > 0 {
        check_stop(stop)?;
        let read_len = remaining.min(buf.len() as u64) as usize;
        let chunk = &mut buf[..read_len];
        input.read_exact(chunk)?;
        hasher.update(chunk);
        if let Some(output) = &mut copy {
            output.write_all(chunk)?;
        }
        remaining -= read_len as u64;
    }
    Ok(hasher.finalize())
}

fn sync_parent_dir(path: &Path) -> Result<(), io::Error> {
    durability::sync_parent_dir(path, "snapshot_parent_dir_fsync")
}

enum SnapshotCopy {
    Build,
    Restore,
}

fn copy_snapshot_file(
    src: &Path,
    dst: &Path,
    free_words: Range<u64>,
    purpose: SnapshotCopy,
) -> io::Result<(Option<Hash>, Duration)> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    // Keep std's copy-on-write clone on macOS. On filesystems that materialize
    // holes during a whole-file copy, don't write the PMA's unused capacity.
    let (file, copied_hash) = if cfg!(target_os = "macos") || free_words.is_empty() {
        fs::copy(src, dst)?;
        (File::open(dst)?, None)
    } else {
        copy_sparse_pma(src, dst, free_words, purpose)?
    };
    let sync_start = Instant::now();
    durability::sync_all(&file, "snapshot_file_fsync", Some(dst))?;
    Ok((copied_hash, sync_start.elapsed()))
}

fn copy_sparse_pma(
    src: &Path,
    dst: &Path,
    free_words: Range<u64>,
    purpose: SnapshotCopy,
) -> io::Result<(File, Option<Hash>)> {
    let bytes = |words| {
        PmaOffsetWords::from_words(words)
            .checked_bytes()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "PMA byte offset overflow"))
    };
    let used_bytes = bytes(free_words.start)?;
    let trailer_start = bytes(free_words.end)?;
    let mut input = File::open(src)?;
    let metadata = input.metadata()?;
    if metadata.len() <= trailer_start {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }

    let mut options = File::options();
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

        options.mode(metadata.permissions().mode());
    }
    let mut output = options.write(true).create(true).truncate(true).open(dst)?;
    output.set_permissions(metadata.permissions())?;
    let copied_hash = match purpose {
        SnapshotCopy::Build => Some(hash_prefix(
            &mut input,
            used_bytes,
            Some(&mut output),
            None,
        )?),
        SnapshotCopy::Restore => {
            // The source has already been verified. Keep the kernel copy path.
            if io::copy(&mut (&mut input).take(used_bytes), &mut output)? != used_bytes {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            None
        }
    };
    // Preserve the original capacity, trailer (including the reservation), and
    // logical file length. The bump allocator owns only the prefix above.
    input.seek(SeekFrom::Start(trailer_start))?;
    output.seek(SeekFrom::Start(trailer_start))?;
    if io::copy(&mut input, &mut output)? != metadata.len() - trailer_start {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok((output, copied_hash))
}

fn replace_file(src: &Path, dst: &Path) -> Result<(), io::Error> {
    if dst.exists() {
        fs::remove_file(dst)?;
    }
    fs::rename(src, dst)?;
    sync_parent_dir(dst)?;
    Ok(())
}

fn current_time_ms() -> Result<i64, io::Error> {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_millis(),
    )
    .map_err(io::Error::other)
}

struct StructureBitWriter {
    hasher: Hasher,
    current_byte: u8,
    current_bits: u8,
    bit_len: usize,
}

impl StructureBitWriter {
    fn new() -> Self {
        Self {
            hasher: Hasher::new(),
            current_byte: 0,
            current_bits: 0,
            bit_len: 0,
        }
    }

    fn bit_len(&self) -> usize {
        self.bit_len
    }

    fn push_bytes(&mut self, bytes: &[u8]) {
        self.hasher.update(bytes);
    }

    fn push_zero_bytes(&mut self, mut count: usize) {
        const ZERO_BUF: [u8; 4096] = [0; 4096];
        while count > 0 {
            let chunk = count.min(ZERO_BUF.len());
            self.push_bytes(&ZERO_BUF[..chunk]);
            count -= chunk;
        }
    }

    fn flush_current_byte(&mut self) {
        if self.current_bits == 0 {
            return;
        }
        self.push_bytes(&[self.current_byte]);
        self.current_byte = 0;
        self.current_bits = 0;
    }

    fn write_bit(&mut self, bit: bool) {
        if bit {
            self.current_byte |= 1u8 << self.current_bits;
        }
        self.current_bits += 1;
        self.bit_len += 1;
        if self.current_bits == 8 {
            self.flush_current_byte();
        }
    }

    fn write_zeros(&mut self, count: usize) {
        let mut remaining = count;
        if self.current_bits == 0 {
            let full_bytes = remaining / 8;
            if full_bytes > 0 {
                self.push_zero_bytes(full_bytes);
                self.bit_len += full_bytes * 8;
                remaining -= full_bytes * 8;
            }
        }
        for _ in 0..remaining {
            self.write_bit(false);
        }
    }

    fn write_bits_from_value(&mut self, mut value: u64, bits: usize) {
        let mut remaining = bits;
        if self.current_bits == 0 {
            while remaining >= 8 {
                self.push_bytes(&[value as u8]);
                self.bit_len += 8;
                value >>= 8;
                remaining -= 8;
            }
        }
        for _ in 0..remaining {
            self.write_bit((value & 1) != 0);
            value >>= 1;
        }
    }

    fn finish(mut self) -> (JamStreamStats, HashBytes) {
        self.flush_current_byte();
        let byte_len = self.bit_len.div_ceil(8);
        (
            JamStreamStats {
                bit_len: self.bit_len,
                byte_len,
            },
            *self.hasher.finalize().as_bytes(),
        )
    }
}

fn mat_backref(writer: &mut StructureBitWriter, backref: usize) -> Result<(), PmaDirectJamError> {
    if backref == 0 {
        writer.write_bits_from_value(0b111, 3);
        return Ok(());
    }
    let backref_sz = met0_u64_to_usize(backref as u64);
    let backref_sz_sz = met0_u64_to_usize(backref_sz as u64);
    writer.write_bit(true);
    writer.write_bit(true);
    writer.write_zeros(backref_sz_sz);
    writer.write_bit(true);
    writer.write_bits_from_value(backref_sz as u64, backref_sz_sz - 1);
    writer.write_bits_from_value(backref as u64, backref_sz);
    Ok(())
}

fn mat_direct_atom(writer: &mut StructureBitWriter, value: u64) -> Result<(), PmaDirectJamError> {
    if value == 0 {
        writer.write_bits_from_value(0b10, 2);
        return Ok(());
    }
    let atom_bits = met0_u64_to_usize(value);
    mat_atom_header(writer, atom_bits)?;
    writer.write_bits_from_value(value, atom_bits);
    Ok(())
}

fn mat_indirect_atom(
    reader: &mut PmaDirectReader,
    writer: &mut StructureBitWriter,
    offset: u64,
    atom_bits: usize,
    stop: Option<&AtomicBool>,
) -> Result<(), SnapshotVerifyError> {
    if atom_bits == 0 {
        writer.write_bits_from_value(0b10, 2);
        return Ok(());
    }
    let size_words = reader.indirect_atom_words(offset)?;
    mat_atom_header(writer, atom_bits)?;
    let last_bits = atom_bits.saturating_sub((size_words - 1).saturating_mul(64));
    for i in 0..size_words {
        if i.is_multiple_of(256) {
            check_stop(stop)?;
        }
        let word = reader.read_u64(offset + 2 + i as u64)?;
        let bits = if i + 1 == size_words { last_bits } else { 64 };
        writer.write_bits_from_value(word, bits);
    }
    Ok(())
}

fn mat_atom_header(
    writer: &mut StructureBitWriter,
    atom_bits: usize,
) -> Result<(), PmaDirectJamError> {
    let atom_sz_sz = met0_u64_to_usize(atom_bits as u64);
    writer.write_bit(false);
    writer.write_zeros(atom_sz_sz);
    writer.write_bit(true);
    writer.write_bits_from_value(atom_bits as u64, atom_sz_sz - 1);
    Ok(())
}

fn mat_cell(writer: &mut StructureBitWriter) -> Result<(), PmaDirectJamError> {
    writer.write_bits_from_value(0b01, 2);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs::OpenOptions;
    use std::path::PathBuf;

    use nockvm::jets::cold::Cold;
    use nockvm::noun::{Noun, D, T};
    use nockvm::pma::{classify_pma_noun, PmaCopy, PmaRawNounKind};
    use tempfile::TempDir;

    use super::*;
    use crate::event_log::EventLogConfig;
    use crate::test_support::{TestPmaSandbox, TestPmaStack};

    fn build_test_snapshot() -> (TestPmaSandbox, PathBuf, PathBuf, SnapshotManifest, u64) {
        build_snapshot_fixture(TestPmaStack::default(), |stack| T(stack, &[D(42), D(0)]))
    }

    fn build_snapshot_fixture(
        mut test_pma: TestPmaStack,
        make_root: impl FnOnce(&mut nockvm::mem::NockStack) -> Noun,
    ) -> (TestPmaSandbox, PathBuf, PathBuf, SnapshotManifest, u64) {
        let pma_path = test_pma.pma_path().to_path_buf();
        let manifest_path = test_pma.sandbox_path().join("snapshot.manifest");
        let pma_words = u64::try_from(test_pma.pma().size_words()).expect("pma size fits in u64");

        let (cold_offset, root_raw, alloc_words) = {
            let (stack, pma) = test_pma.stack_pma_mut();
            let mut cold = Cold::new(stack);
            let mut root = make_root(stack);
            unsafe {
                cold.copy_to_pma(stack, pma);
                root.copy_to_pma(stack, pma);
            }
            let cold_offset = cold.pma_offset(pma).expect("cold offset");
            let root_raw = unsafe { root.as_raw() };
            pma.sync_used_data().expect("sync used");
            pma.sync_trailer().expect("sync trailer");
            durability::sync_path_data(pma.path(), "snapshot_test_source_fdatasync")
                .expect("sync file");
            (cold_offset, root_raw, pma.alloc_offset_words())
        };

        let manifest = SnapshotManifest::new(
            SnapshotKind::Epoch,
            "epoch".to_string(),
            blake3::hash(b"kernel"),
            7,
            pma_words,
            alloc_words.into(),
            root_raw,
            cold_offset,
            Hash::from_bytes(
                hash_file_prefix(
                    &pma_path,
                    alloc_words
                        .checked_bytes()
                        .expect("pma alloc fits in bytes"),
                )
                .expect("used hash"),
            ),
            None,
            1234,
        )
        .expect("manifest");
        manifest
            .write_to_path(&manifest_path)
            .expect("write manifest");
        let sandbox = test_pma.into_sandbox();
        (sandbox, pma_path, manifest_path, manifest, root_raw)
    }

    fn overwrite_u64(path: &Path, offset_words: u64, value: u64) {
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .expect("open pma");
        file.seek(SeekFrom::Start(offset_words * 8))
            .expect("seek pma");
        file.write_all(&value.to_ne_bytes()).expect("write word");
        durability::sync_all(&file, "snapshot_test_file_fsync", None).expect("sync file");
    }

    #[test]
    fn new_image_checks_disk_bytes_and_preserves_hash_first_errors() {
        let (_sandbox, pma, path, mut manifest, root) = build_test_snapshot();
        let PmaRawNounKind::Cell { offset } = classify_pma_noun(root).unwrap() else {
            panic!("expected cell");
        };
        let verify = |passes| verify_snapshot_inner(&path, &pma, SnapshotVerifyMode::Full, passes);
        // A changed direct atom leaves the graph valid. The second change
        // makes both passes fail: the child points just beyond the used range.
        let invalid = root - offset.words() + manifest.alloc_words;
        for head in [43, invalid] {
            overwrite_u64(&pma, offset.words() + 1, head);
            let digest = hash_file_prefix(&pma, manifest.alloc_words * 8).unwrap();
            for passes in [VerifyPasses::Serial(None), VerifyPasses::NewImage] {
                assert!(matches!(
                    verify(passes),
                    Err(SnapshotVerifyError::UsedHashMismatch { expected, actual })
                        if expected == manifest.used_blake3 && actual == digest
                ));
            }
        }
        // A valid digest must not hide the same out-of-bounds child.
        manifest.used_blake3 = hash_file_prefix(&pma, manifest.alloc_words * 8).unwrap();
        manifest.checksum = manifest.compute_checksum().unwrap();
        manifest.write_to_path(&path).unwrap();
        for passes in [VerifyPasses::Serial(None), VerifyPasses::NewImage] {
            assert!(matches!(
                verify(passes),
                Err(SnapshotVerifyError::Direct(PmaDirectJamError::OffsetOutOfBounds {
                    offset, limit,
                })) if offset == limit && limit == manifest.alloc_words
            ));
        }
    }

    #[test]
    #[ignore = "paired full verification of a scaled disk image"]
    fn snapshot_verify_timing() {
        use nockvm::ext::AtomExt;
        use nockvm::noun::Atom;

        // About 14 MiB of used data. Both graph traversal and hashing matter:
        // every 32 cells include a shared child and a 1 KiB indirect payload.
        const GROUPS: usize = 1 << 13;
        let fixture = TestPmaStack::with_words(512 * GROUPS, 256 * GROUPS);
        let (_sandbox, pma, path, manifest, _) = build_snapshot_fixture(fixture, |stack| {
            let mut root = D(0);
            for group in 0..GROUPS {
                let atom = Atom::from_bytes(stack, &[0x5a; 1024]).as_noun();
                let shared = T(stack, &[D(group as u64), atom]);
                root = T(stack, &[shared, root]);
                for n in 0..29 {
                    root = T(stack, &[D(n), root]);
                }
                root = T(stack, &[shared, root]);
            }
            root
        });
        let oracle = verify_snapshot(&path, &pma, SnapshotVerifyMode::Full).unwrap();
        assert_eq!(oracle.manifest, manifest);
        let measure = |passes| {
            let start = Instant::now();
            let got = verify_snapshot_inner(&path, &pma, SnapshotVerifyMode::Full, passes).unwrap();
            let elapsed = start.elapsed();
            assert_eq!(got.manifest, oracle.manifest);
            assert_eq!(got.file_metadata, oracle.file_metadata);
            assert_eq!(got.used_blake3, oracle.used_blake3);
            assert_eq!(got.structure_stats, oracle.structure_stats);
            duration_ms(elapsed)
        };
        let serial = || measure(VerifyPasses::Serial(None));
        let parallel = || measure(VerifyPasses::NewImage);
        parallel(); // Warm both paths and check parity before the timed pairs.
        for pair in 0..6 {
            let (serial_ms, parallel_ms) = if pair % 2 == 0 {
                (serial(), parallel())
            } else {
                let first = parallel();
                (serial(), first)
            };
            println!(
                "pair={pair} used_bytes={} serial_ms={serial_ms:.3} new_image_ms={parallel_ms:.3}",
                manifest.alloc_words * 8
            );
        }
    }

    #[test]
    fn sparse_pma_copy_skips_free_words_and_preserves_verified_state() {
        let (sandbox, src, manifest_path, manifest, _) = build_test_snapshot();
        let dst = sandbox.path().join("snapshot.pma.tmp");
        let expected = fs::read(&src).expect("original PMA");
        // Neither discarded allocations nor an interrupted previous copy should
        // populate the gap between the last allocated word and the trailer.
        overwrite_u64(&src, manifest.alloc_words, u64::MAX);
        fs::copy(&src, &dst).expect("stale temporary PMA");
        overwrite_u64(&dst, manifest.pma_words - 1, u64::MAX);

        let free_words = manifest.alloc_words..manifest.pma_words;
        let (_, copied_hash) =
            copy_sparse_pma(&src, &dst, free_words.clone(), SnapshotCopy::Build).expect("build");
        let prefix = &expected[..manifest.alloc_words as usize * 8];
        assert_eq!(copied_hash, Some(blake3::hash(prefix)));
        assert_eq!(fs::read(&dst).expect("copied PMA"), expected);
        verify_snapshot(&manifest_path, &dst, SnapshotVerifyMode::Full).expect("verify copy");

        let restored = sandbox.path().join("restored.pma");
        copy_sparse_pma(&dst, &restored, free_words, SnapshotCopy::Restore).expect("restore");
        assert_eq!(fs::read(restored).expect("restored PMA"), expected);
    }

    #[test]
    fn copied_digest_covers_partial_final_chunk_and_excludes_gap_and_trailer() -> io::Result<()> {
        let tmp = TempDir::new()?;
        let src = tmp.path().join("source.pma");
        let dst = tmp.path().join("copy.pma");
        let used = 256 * 1024 + 24;
        let mut bytes = vec![3u8; used + 4096 + 64];
        bytes[used - 1] = 9;
        bytes[used..].fill(7);
        fs::write(&src, &bytes)?;
        let free_words = (used / 8) as u64..((used + 4096) / 8) as u64;
        let (_, digest) = copy_sparse_pma(&src, &dst, free_words, SnapshotCopy::Build)?;
        let expected = blake3::hash(&bytes[..used]);
        assert_eq!(digest, Some(expected));
        assert_eq!(hash_file_prefix(&dst, used as u64)?, *expected.as_bytes());
        assert_eq!(
            hash_file_prefix(&dst, bytes.len() as u64 + 1)
                .expect_err("a truncated prefix cannot be hashed")
                .kind(),
            io::ErrorKind::UnexpectedEof
        );
        Ok(())
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn unused_capacity_does_not_scale_snapshot_writes() -> io::Result<()> {
        use std::os::unix::fs::MetadataExt;

        let tmp = TempDir::new()?;
        let src = tmp.path().join("source.pma");
        let dst = tmp.path().join("copy.pma");
        let mut source = File::create(&src)?;
        let used = 1024 * 1024;
        let capacity = 128 * used;
        source.write_all(&vec![7; used as usize])?;
        source.seek(SeekFrom::Start(capacity))?;
        source.write_all(&[3; 64])?;
        source.sync_all()?;

        copy_snapshot_file(&src, &dst, used / 8..capacity / 8, SnapshotCopy::Build)?;
        let meta = fs::metadata(&dst)?;
        assert_eq!(meta.len(), capacity + 64);
        // Allow block rounding and extent metadata on the guest filesystem.
        assert!(meta.blocks() * 512 < 2 * used);
        let mut copy = File::open(dst)?;
        let mut sample = [0; 64];
        copy.seek(SeekFrom::Start(used - 64))?;
        copy.read_exact(&mut sample)?;
        assert_eq!(sample, [7; 64]);
        copy.seek(SeekFrom::Start(capacity))?;
        copy.read_exact(&mut sample)?;
        assert_eq!(sample, [3; 64]);
        Ok(())
    }

    #[test]
    fn rotating_snapshot_recovers_after_operative_pma_loss() {
        let (sandbox, path, _, original, root) = build_test_snapshot();
        let pma = Pma::open(path.clone()).expect("open PMA");
        let reserved_words = pma.reserved_words();
        let open_log = || {
            EventLog::open(EventLogConfig {
                path: sandbox.path().join("event-log.sqlite3"),
                rotating_retention: false,
            })
            .expect("open event log")
        };
        let mut log = open_log();
        let interval = Duration::from_secs(1);
        let status = maybe_create_rotating_snapshot(
            &mut RotationRetention::default(),
            &mut log,
            &pma,
            Hash::from_bytes(original.ker_hash),
            original.event_num,
            root,
            original.cold_offset,
            interval,
            Some(interval),
        )
        .expect("rotate");
        assert!(status.created());
        drop(log);
        drop(pma);
        fs::remove_file(&path).expect("lose operative PMA");

        let record = open_log()
            .ready_rotating_snapshots()
            .expect("list ready snapshots")
            .pop()
            .expect("ready rotating snapshot");
        let restored = restore_verified_snapshot(&record, &path).expect("restore PMA");
        assert_eq!(restored.event_num, original.event_num);
        assert_eq!(restored.kernel_root_raw, root);
        assert_eq!(restored.used_blake3, original.used_blake3);
        verify_snapshot(
            Path::new(&record.manifest_path),
            &path,
            SnapshotVerifyMode::Full,
        )
        .expect("verify restored PMA");
        let reopened = Pma::open(path).expect("reopen restored PMA");
        assert_eq!(reopened.alloc_offset_words().words(), original.alloc_words);
        assert_eq!(reopened.size_words() as u64, original.pma_words);
        assert_eq!(reopened.reserved_words(), reserved_words);
    }

    #[test]
    fn failed_child_validation_leaves_the_previous_rotation_recoverable() {
        let (sandbox, path, _, original, root) = build_test_snapshot();
        let PmaRawNounKind::Cell { offset } = classify_pma_noun(root).expect("classify root")
        else {
            panic!("expected a cell");
        };
        let mut log = EventLog::open(EventLogConfig {
            path: sandbox.path().join("events.db"),
            rotating_retention: false,
        })
        .expect("open log");
        let rotate = |log: &mut EventLog, event_num| {
            let pma = Pma::open(path.clone()).expect("open PMA");
            maybe_create_rotating_snapshot(
                &mut RotationRetention::default(),
                log,
                &pma,
                Hash::from_bytes(original.ker_hash),
                event_num,
                root,
                original.cold_offset,
                Duration::from_secs(1),
                Some(Duration::from_secs(1)),
            )
        };
        let head = offset.words() + 1;
        let tail = offset.words() + 2;
        overwrite_u64(&path, head, DIRECT_MAX);
        overwrite_u64(&path, tail, DIRECT_MAX);
        assert!(rotate(&mut log, 1).expect("direct leaves").created());
        let active = log.active_snapshot_id().expect("active image").expect("id");

        // The first non-direct value is a pointer, not a valid PMA offset.
        // Test each side of a spine, with the other side a direct leaf.
        for (event, bad_child) in [(2, head), (3, tail)] {
            overwrite_u64(&path, bad_child, DIRECT_MAX + 1);
            assert!(matches!(
                rotate(&mut log, event),
                Err(SnapshotBuildError::Verify(SnapshotVerifyError::Direct(
                    PmaDirectJamError::InvalidNoun { .. }
                )))
            ));
            assert_eq!(
                log.active_snapshot_id().expect("active image"),
                Some(active)
            );
            overwrite_u64(&path, bad_child, DIRECT_MAX);
        }
        let ready = log.ready_rotating_snapshots().expect("ready images");
        assert_eq!(ready.len(), 1);
        fs::remove_file(&path).expect("lose operative PMA");
        let recovered = restore_verified_snapshot(&ready[0], &path).expect("restore");
        assert_eq!(recovered.event_num, 1);
        assert_eq!(recovered.kernel_root_raw, root);
    }

    fn rotation_entry(event_num: u64) -> crate::event_log::EventLogEntry {
        crate::event_log::EventLogEntry {
            event_num,
            job_jam: vec![event_num as u8],
            wire_source: "sys".into(),
            wire_version: 1,
            wire_tags_json: "[]".into(),
            cause_hash: vec![3; OUT_LEN],
            job_hash: vec![4; OUT_LEN],
            event_processing_duration: Duration::from_secs(1),
            created_at_ms: event_num as i64,
        }
    }

    #[derive(Debug, PartialEq, Eq)]
    enum RotationProbe {
        Serial,
        Background,
        CorruptOlder,
    }

    fn exercise_rotation_pair(cells: usize, probe: RotationProbe) {
        let mut fixture = TestPmaStack::with_words(4 * cells, 4 * cells);
        let mut log = EventLog::open(EventLogConfig {
            path: fixture.sandbox_path().join("events.db"),
            rotating_retention: true,
        })
        .expect("open event log");
        let (stack, pma) = fixture.stack_pma_mut();
        let mut root = D(0);
        for i in 1..=cells {
            root = T(stack, &[D(i as u64), root]);
        }
        let interval = Duration::from_secs(1);
        let mut retention = RotationRetention::default();
        for event_num in 1..=2 {
            root = T(stack, &[D(event_num), root]);
            // SAFETY: all nodes belong to this fixture's stack and installed PMA.
            let raw = unsafe {
                root.copy_to_pma(stack, pma);
                root.as_raw()
            };
            log.append_event(&rotation_entry(event_num))
                .expect("append event");
            let start = Instant::now();
            let status = maybe_create_rotating_snapshot(
                &mut retention,
                &mut log,
                pma,
                blake3::hash(b"kernel"),
                event_num,
                raw,
                PmaOffsetWords::from_words(0),
                interval,
                Some(interval),
            )
            .expect("build snapshot");
            let published = start.elapsed();
            assert!(matches!(status, RotatingSnapshotBuildStatus::Created));
            if event_num == 1 && probe == RotationProbe::CorruptOlder {
                let older = log.ready_rotating_snapshots().expect("older image");
                // Change the final direct atom to another valid atom. A graph
                // walk alone, or reusing the first rotation's digest, misses it.
                overwrite_u64(
                    Path::new(&older[0].pma_path),
                    pma.alloc_offset_words().words() - 1,
                    1,
                );
            }
            if event_num == 1 {
                assert!(!retention.pending());
                println!("rotation=1 elapsed_ms={:.3}", duration_ms(published));
                continue;
            }
            assert!(retention.pending());
            // Same files, verifier, and durability operations. The control
            // waits for verification and commits before servicing event 3.
            if probe == RotationProbe::Serial {
                retention.finish(&mut log, 2).expect("serial retention");
            }
            let released = start.elapsed();
            log.append_event(&rotation_entry(3)).expect("next event");
            let progress = start.elapsed();
            if probe != RotationProbe::Serial {
                let result = retention.finish(&mut log, 3);
                if probe == RotationProbe::CorruptOlder {
                    assert!(matches!(
                        result,
                        Err(SnapshotBuildError::Verify(
                            SnapshotVerifyError::UsedHashMismatch { .. }
                        ))
                    ));
                } else {
                    result.expect("background retention");
                }
            }
            let complete = start.elapsed();
            println!(
                "rotation={event_num} elapsed_ms={:.3} mode={probe:?} next_append_ms={:.3} complete_ms={:.3} published_ms={:.3}",
                duration_ms(released),
                duration_ms(progress),
                duration_ms(complete),
                duration_ms(published)
            );
        }
        let floor = log.replay_floor().expect("replay floor");
        assert_eq!(floor, u64::from(probe != RotationProbe::CorruptOlder));
        assert!(log.covers_suffix(floor, 3).expect("replay suffix"));
    }

    #[test]
    fn corrupt_older_pma_preserves_replay_suffix() {
        exercise_rotation_pair(1 << 14, RotationProbe::CorruptOlder);
    }

    #[test]
    #[ignore = "benchmark harness"]
    fn rotating_snapshot_stage_bench() {
        let subscriber = tracing_subscriber::fmt()
            .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
            .with_ansi(false)
            .with_test_writer()
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);
        for probe in [RotationProbe::Serial, RotationProbe::Background] {
            exercise_rotation_pair(1 << 19, probe);
        }
    }

    struct RotationFixture {
        retention: RotationRetention,
        log: EventLog,
        pma: Pma,
        original: SnapshotManifest,
        sandbox: TestPmaSandbox,
    }

    impl RotationFixture {
        fn new() -> Self {
            let (sandbox, path, _, original, _) = build_test_snapshot();
            let pma = Pma::open(path).expect("open PMA");
            let log = EventLog::open(EventLogConfig {
                path: sandbox.path().join("events.db"),
                rotating_retention: true,
            })
            .expect("open event log");
            Self {
                retention: RotationRetention::default(),
                log,
                pma,
                original,
                sandbox,
            }
        }

        fn rotate(&mut self, event_num: u64) -> RotatingSnapshotBuildStatus {
            let interval = Duration::from_secs(1);
            maybe_create_rotating_snapshot(
                &mut self.retention,
                &mut self.log,
                &self.pma,
                Hash::from_bytes(self.original.ker_hash),
                event_num,
                self.original.kernel_root_raw,
                self.original.cold_offset,
                interval,
                Some(interval),
            )
            .expect("rotate")
        }

        // Hold a real, successful Full result in the worker. This forces the
        // interleaving without relying on a large file, slow disk, or sleeps.
        fn hold_pair(&mut self) -> std::sync::mpsc::Sender<()> {
            use std::sync::mpsc::channel;

            let (ready, verified) = channel();
            let (release, wait) = channel();
            self.retention.on_verified = Some(Box::new(move || {
                ready.send(()).unwrap();
                wait.recv_timeout(Duration::from_secs(10)).unwrap();
            }));
            for n in 1..=2 {
                self.log.append_event(&rotation_entry(n)).unwrap();
                assert!(matches!(
                    self.rotate(n),
                    RotatingSnapshotBuildStatus::Created
                ));
            }
            verified.recv_timeout(Duration::from_secs(10)).unwrap();
            release
        }
    }

    #[test]
    fn new_image_rejects_identical_replacement_after_capture() {
        let mut fixture = RotationFixture::new();
        fixture.log.append_event(&rotation_entry(1)).unwrap();
        assert!(fixture.rotate(1).created());
        let mut rows = fixture.log.ready_rotating_snapshots().unwrap();
        let row = rows.pop().unwrap();
        let path = PathBuf::from(&row.pma_path);
        let image = SnapshotImage::capture(row).unwrap();
        let original = fixture.sandbox.path().join("original");
        fs::rename(&path, &original).unwrap();
        fs::copy(&original, &path).unwrap();
        assert!(matches!(
            image.verify(VerifyPasses::NewImage),
            Err(SnapshotVerifyError::IdentityChanged)
        ));
    }

    #[test]
    fn rotation_worker_panic_discards_result_and_allows_next_pair() {
        let mut fixture = RotationFixture::new();
        fixture.retention.on_verified = Some(Box::new(|| {
            std::panic::resume_unwind(Box::new("verification worker failed"));
        }));
        for n in 1..=2 {
            fixture.log.append_event(&rotation_entry(n)).unwrap();
            assert!(fixture.rotate(n).created());
        }
        assert!(matches!(
            fixture.retention.finish(&mut fixture.log, 2),
            Err(SnapshotBuildError::Io(_))
        ));
        fixture.log.append_event(&rotation_entry(3)).unwrap();
        assert_eq!(fixture.log.replay_floor().unwrap(), 0);
        assert!(fixture.rotate(3).created());
        fixture.retention.finish(&mut fixture.log, 3).unwrap();
        assert_eq!(fixture.log.replay_floor().unwrap(), 2);
    }

    #[test]
    fn pending_rotation_allows_progress_and_defers_rollover_until_verified() {
        let mut fixture = RotationFixture::new();
        let release = fixture.hold_pair();
        let pair = fixture.log.ready_rotating_snapshots().unwrap();
        fixture.log.append_event(&rotation_entry(3)).unwrap();
        fixture.retention.poll(&mut fixture.log, 3).unwrap();
        assert!(matches!(
            fixture.rotate(3),
            RotatingSnapshotBuildStatus::NotCreated
        ));
        assert_eq!(fixture.log.ready_rotating_snapshots().unwrap(), pair);
        assert_eq!(fixture.log.replay_floor().unwrap(), 0);
        assert_eq!(fixture.log.replay_events_after(0).unwrap().len(), 3);
        release.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while fixture.retention.pending() {
            fixture.retention.poll(&mut fixture.log, 3).unwrap();
            assert!(Instant::now() < deadline, "verification did not complete");
            std::thread::yield_now();
        }
        assert_eq!(fixture.log.replay_floor().unwrap(), 1);
        assert!(fixture.rotate(3).created());
        fixture.retention.finish(&mut fixture.log, 3).unwrap();
        assert_eq!(fixture.log.replay_floor().unwrap(), 2);
        let next = fixture.log.ready_rotating_snapshots().unwrap();
        assert_eq!(next[0].event_num, 3);
        assert_eq!(next[1], pair[0]);
        assert!(!Path::new(&pair[1].pma_path).exists());
        assert_eq!(
            fixture.log.replay_events_after(2).unwrap()[0].job_jam,
            vec![3]
        );
    }

    #[test]
    fn rollover_supersedes_backlogged_pruning_and_preserves_replay_on_restart() {
        let mut fixture = RotationFixture::new();
        // Start rotating over an existing archive. By the time verification
        // finishes, another rotation is due and most of the prefix remains.
        for n in 1..=60 {
            fixture.log.append_event(&rotation_entry(n)).unwrap();
            if n == 40 || n == 50 {
                assert!(fixture.rotate(n).created());
            }
        }
        let pair = fixture.log.ready_rotating_snapshots().unwrap();
        fixture.retention.finish(&mut fixture.log, 60).unwrap();
        assert_eq!(fixture.log.replay_floor().unwrap(), 4);
        assert!(matches!(
            fixture.rotate(60),
            RotatingSnapshotBuildStatus::Created
        ));
        assert!(!Path::new(&pair[1].pma_path).exists());

        // An append before the new pair is verified must not use the old target.
        fixture.log.append_event(&rotation_entry(61)).unwrap();
        assert_eq!(fixture.log.replay_floor().unwrap(), 4);
        fixture.retention.finish(&mut fixture.log, 61).unwrap();
        assert_eq!(fixture.log.replay_floor().unwrap(), 8);
        let tip = 73;
        for n in 62..=tip {
            fixture.log.append_event(&rotation_entry(n)).unwrap();
        }
        assert_eq!(fixture.log.replay_floor().unwrap(), 50);

        let config = EventLogConfig {
            path: fixture.log.path().to_owned(),
            rotating_retention: true,
        };
        let path = fixture.pma.path().clone();
        drop(fixture.retention);
        drop(fixture.log);
        drop(fixture.pma);
        fs::remove_file(&path).unwrap();
        let mut log = EventLog::open(config).unwrap();
        let next = log.ready_rotating_snapshots().unwrap();
        assert_eq!(next.len(), 2);
        assert_eq!(next[0].event_num, 60);
        assert_eq!(next[1], pair[0]);
        assert_eq!(log.replay_floor().unwrap(), 50);
        for snapshot in next {
            let restored = restore_verified_snapshot(&snapshot, &path).unwrap();
            assert_eq!(restored.event_num, snapshot.event_num);
            let suffix = log.replay_events_after(restored.event_num).unwrap();
            assert_eq!(suffix.len() as u64, tip - restored.event_num);
            for (n, entry) in (restored.event_num + 1..=tip).zip(suffix) {
                assert_eq!(entry.event_num, n);
                assert_eq!(entry.job_jam, [n as u8]);
            }
        }
    }

    fn assert_retention_replay(log: &mut EventLog, floor: u64, tip: u64, active_id: i64) {
        assert_eq!(log.active_snapshot_id().unwrap(), Some(active_id));
        assert_eq!(log.replay_floor().unwrap(), floor);
        let replay: Vec<_> = log
            .replay_events_after(floor)
            .unwrap()
            .into_iter()
            .map(|row| (row.event_num, row.job_jam))
            .collect();
        let expected: Vec<_> = (floor + 1..=tip)
            .map(|n| (n, rotation_entry(n).job_jam))
            .collect();
        assert_eq!(replay, expected);

        // These isolated fixtures should contain only the suffix, even on disk.
        let conn = rusqlite::Connection::open_with_flags(
            log.path(),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .expect("open fixture event log read-only");
        let mut stmt = conn
            .prepare("SELECT event_num, job_jam FROM events ORDER BY event_num ASC")
            .expect("prepare persisted fixture event query");
        let persisted: Vec<(u64, Vec<u8>)> = stmt
            .query_map([], |row| {
                let event: i64 = row.get(0)?;
                Ok((
                    u64::try_from(event).expect("nonnegative event number"),
                    row.get(1)?,
                ))
            })
            .expect("query persisted fixture events")
            .collect::<rusqlite::Result<_>>()
            .expect("read persisted fixture events");
        assert_eq!(
            persisted, expected,
            "persisted fixture events at floor {floor}"
        );
    }

    fn assert_retention_after_append_and_reopen(
        mut log: EventLog,
        floor: u64,
        tip: u64,
        active_id: i64,
    ) {
        log.append_event(&rotation_entry(tip)).unwrap();
        assert_retention_replay(&mut log, floor, tip, active_id);
        let config = EventLogConfig {
            path: log.path().to_owned(),
            rotating_retention: true,
        };
        drop(log);
        let mut log = EventLog::open(config).unwrap();
        assert_retention_replay(&mut log, floor, tip, active_id);
        log.append_event(&rotation_entry(tip + 1)).unwrap();
        assert_retention_replay(&mut log, floor, tip + 1, active_id);
    }

    #[test]
    fn retention_recheck_publication_cancels_pruning_even_if_retirement_fails() {
        for publish_newer in [false, true] {
            let mut fixture = RotationFixture::new();
            for n in 1..=12 {
                fixture.log.append_event(&rotation_entry(n)).unwrap();
                if n == 8 || n == 10 {
                    assert!(fixture.rotate(n).created());
                }
            }
            fixture.retention.finish(&mut fixture.log, 12).unwrap();
            let pair = fixture.log.ready_rotating_snapshots().unwrap();
            assert_retention_replay(&mut fixture.log, 4, 12, pair[0].snapshot_id);

            let (floor, active_id) = if publish_newer {
                // remove_file fails on a directory, after the new row is published.
                let oldest = Path::new(&pair[1].pma_path);
                let saved = fixture.sandbox.path().join("saved-older.pma");
                fs::rename(oldest, &saved).unwrap();
                fs::create_dir(oldest).unwrap();
                assert!(matches!(
                    fixture.rotate(12),
                    RotatingSnapshotBuildStatus::CreatedWithCleanupError(SnapshotBuildError::Io(_))
                ));
                fs::remove_dir(oldest).unwrap();
                fs::rename(&saved, oldest).unwrap();
                assert!(!fixture.retention.pending());
                let ready = fixture.log.ready_rotating_snapshots().unwrap();
                assert_eq!(ready.len(), 3);
                assert_eq!(ready[0].event_num, 12);
                assert_eq!(&ready[1..], pair.as_slice());
                assert_retention_replay(&mut fixture.log, 4, 12, ready[0].snapshot_id);
                (4, ready[0].snapshot_id)
            } else {
                // With no new publication, the next append must drain the backlog.
                (8, pair[0].snapshot_id)
            };
            assert_retention_after_append_and_reopen(fixture.log, floor, 13, active_id);
        }
    }

    #[test]
    fn retention_recheck_final_file_veto_is_distinct_from_io_error() {
        enum FileState {
            Unchanged,
            Replaced,
            Missing,
        }

        for state in [FileState::Unchanged, FileState::Replaced, FileState::Missing] {
            let mut fixture = RotationFixture::new();
            let release = fixture.hold_pair();
            let pair = fixture.log.ready_rotating_snapshots().unwrap();
            let active_id = pair[0].snapshot_id;
            let older = Path::new(&pair[1].pma_path);
            fixture.log.append_event(&rotation_entry(3)).unwrap();
            assert_retention_replay(&mut fixture.log, 0, 3, active_id);

            // Full verification has succeeded; the commit must check the paths again.
            match state {
                FileState::Unchanged => (),
                FileState::Replaced => {
                    let saved = fixture.sandbox.path().join("verified-older.pma");
                    fs::rename(older, &saved).unwrap();
                    fs::copy(&saved, older).unwrap();
                }
                FileState::Missing => fs::remove_file(older).unwrap(),
            }
            release.send(()).unwrap();
            let result = fixture.retention.finish(&mut fixture.log, 3);
            assert!(!fixture.retention.pending());
            let floor = match state {
                FileState::Unchanged => {
                    result.unwrap();
                    1
                }
                FileState::Replaced => {
                    result.expect("file identity mismatch is a veto, not an I/O error");
                    0
                }
                FileState::Missing => {
                    match result {
                        Err(SnapshotBuildError::EventLog(EventLogError::Io(err)))
                        | Err(SnapshotBuildError::Io(err)) => {
                            assert_eq!(err.kind(), io::ErrorKind::NotFound);
                        }
                        other => {
                            panic!("expected an I/O error from the file recheck, got {other:?}")
                        }
                    }
                    0
                }
            };
            assert_retention_replay(&mut fixture.log, floor, 3, active_id);
            assert_retention_after_append_and_reopen(fixture.log, floor, 4, active_id);
        }
    }

    #[test]
    fn shutdown_cancels_and_joins_an_active_verifier() {
        use std::sync::mpsc::channel;

        let mut fixture = RotationFixture::new();
        let stop = fixture.retention.stop_signal();
        let (started, running) = channel();
        let (finished, verified) = channel();
        fixture.retention.on_start = Some(Box::new(move || {
            started.send(()).unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            while !stop.load(Ordering::Acquire) && Instant::now() < deadline {
                std::thread::yield_now();
            }
        }));
        fixture.retention.on_verified = Some(Box::new(move || finished.send(()).unwrap()));
        for n in 1..=2 {
            fixture.log.append_event(&rotation_entry(n)).unwrap();
            assert!(fixture.rotate(n).created());
        }
        running.recv_timeout(Duration::from_secs(10)).unwrap();
        drop(fixture.retention);
        assert_eq!(
            verified.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Disconnected)
        );
        assert_eq!(fixture.log.replay_floor().unwrap(), 0);
        assert_eq!(fixture.log.replay_events_after(0).unwrap().len(), 2);
    }

    #[test]
    fn shutdown_interrupts_hash_and_graph_checks() {
        let (_sandbox, path, _, manifest, root) = build_test_snapshot();
        let stop = AtomicBool::new(true);
        let mut input = File::open(&path).unwrap();
        let err = hash_prefix(&mut input, manifest.alloc_words * 8, None, Some(&stop))
            .expect_err("cancelled digest");
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
        assert_eq!(input.stream_position().unwrap(), 0);
        let mut reader = PmaDirectReader::from_path(
            &path,
            manifest.pma_words,
            manifest.alloc_words,
            PmaDirectJamConfig {
                require_direct_io: false,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(matches!(
            validate_graph(&mut reader, root, Some(&stop)),
            Err(SnapshotVerifyError::Io(err)) if err.kind() == io::ErrorKind::Interrupted
        ));
        assert!(matches!(
            verify_structure(&mut reader, root, [0; OUT_LEN], Some(&stop)),
            Err(SnapshotVerifyError::Io(err)) if err.kind() == io::ErrorKind::Interrupted
        ));
    }

    #[test]
    fn stop_request_prevents_post_ack_prune_and_rollover() {
        let mut fixture = RotationFixture::new();
        let release = fixture.hold_pair();
        fixture
            .retention
            .stop_signal()
            .store(true, Ordering::Release);
        release.send(()).unwrap();
        fixture.retention.finish(&mut fixture.log, 2).unwrap();
        fixture.log.append_event(&rotation_entry(3)).unwrap();
        assert!(!fixture.rotate(3).created());
        assert_eq!(fixture.log.replay_floor().unwrap(), 0);
        assert_eq!(
            fixture.log.latest_ready_snapshot_event_num().unwrap(),
            Some(2)
        );
    }

    #[test]
    fn rotation_rejects_replaced_files_even_with_identical_contents() {
        for index in 0..2 {
            for manifest in [false, true] {
                let mut fixture = RotationFixture::new();
                let release = fixture.hold_pair();
                let pair = fixture.log.ready_rotating_snapshots().unwrap();
                let row = &pair[index];
                let path = if manifest {
                    &row.manifest_path
                } else {
                    &row.pma_path
                };
                let moved = fixture.sandbox.path().join("original");
                fs::rename(path, &moved).unwrap();
                fs::copy(&moved, path).unwrap();
                release.send(()).unwrap();
                fixture.retention.finish(&mut fixture.log, 2).unwrap();
                fixture.log.append_event(&rotation_entry(3)).unwrap();
                assert_eq!(fixture.log.replay_floor().unwrap(), 0);
                assert_eq!(fixture.log.replay_events_after(0).unwrap().len(), 3);
            }
        }
    }

    #[test]
    fn rotation_rechecks_ready_rows_active_id_and_entire_suffix_at_commit() {
        for change in [
            "UPDATE snapshots SET activated_at_ms = NULL WHERE event_num = 1",
            "UPDATE snapshots SET state = 'failed' WHERE event_num = 2",
            "UPDATE meta SET value = 1 WHERE key = 'active_snapshot_id'",
            "DELETE FROM events WHERE event_num = 3", "DELETE FROM events WHERE event_num = 4",
        ] {
            let mut fixture = RotationFixture::new();
            let release = fixture.hold_pair();
            for n in 3..=4 {
                fixture.log.append_event(&rotation_entry(n)).unwrap();
            }
            let conn = rusqlite::Connection::open(fixture.log.path()).unwrap();
            assert_eq!(conn.execute(change, []).unwrap(), 1);
            release.send(()).unwrap();
            fixture.retention.finish(&mut fixture.log, 4).unwrap();
            fixture.log.append_event(&rotation_entry(5)).unwrap();
            assert_eq!(fixture.log.replay_floor().unwrap(), 0, "{change}");
            let prefix: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM events WHERE event_num <= 2",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(prefix, 2, "{change}");
        }
    }

    #[test]
    fn rotation_io_and_commit_failures_never_arm_later_pruning() {
        for missing_file in [true, false] {
            let mut fixture = RotationFixture::new();
            let release = fixture.hold_pair();
            if missing_file {
                let pair = fixture.log.ready_rotating_snapshots().unwrap();
                fs::remove_file(&pair[0].pma_path).unwrap();
            } else {
                rusqlite::Connection::open(fixture.log.path())
                    .unwrap()
                    .execute_batch(
                        "CREATE TRIGGER reject_prune BEFORE INSERT ON meta
                         WHEN NEW.key = 'pruned_through'
                         BEGIN SELECT RAISE(ABORT, 'reject prune'); END;",
                    )
                    .unwrap();
            }
            release.send(()).unwrap();
            assert!(fixture.retention.finish(&mut fixture.log, 2).is_err());
            assert!(!fixture.retention.pending());
            fixture.log.append_event(&rotation_entry(3)).unwrap();
            assert_eq!(fixture.log.replay_floor().unwrap(), 0);
            assert_eq!(fixture.log.replay_events_after(0).unwrap().len(), 3);
            assert!(
                fixture.rotate(3).created(),
                "failed pruning must not block rollover"
            );
        }
    }

    #[test]
    fn shutdown_discards_pending_rotation_and_reopens_with_full_replay() {
        let mut fixture = RotationFixture::new();
        let release = fixture.hold_pair();
        let pair = fixture.log.ready_rotating_snapshots().unwrap();
        let config = EventLogConfig {
            path: fixture.log.path().to_owned(),
            rotating_retention: true,
        };
        let path = fixture.pma.path().clone();
        release.send(()).unwrap();
        drop(fixture.retention);
        drop(fixture.log);
        drop(fixture.pma);
        fs::remove_file(&path).unwrap();
        fs::write(&pair[0].pma_path, b"lost newest").unwrap();
        let mut log = EventLog::open(config).unwrap();
        log.append_event(&rotation_entry(3)).unwrap();
        assert_eq!(log.replay_floor().unwrap(), 0);
        assert_eq!(log.replay_events_after(0).unwrap().len(), 3);
        assert!(restore_verified_snapshot(&pair[0], &path).is_err());
        let restored = restore_verified_snapshot(&pair[1], &path).unwrap();
        assert_eq!(restored.event_num, 1);
        let suffix = log.replay_events_after(restored.event_num).unwrap();
        assert_eq!(suffix[0].job_jam, vec![2]);
        assert_eq!(suffix[1].job_jam, vec![3]);
    }

    #[test]
    fn cleanup_preserves_ready_snapshot_stored_with_relative_pma_dir_path() {
        let temp = TempDir::new().expect("tempdir");
        let pma_dir = temp.path().join(".data.nockchain").join("pma");
        fs::create_dir_all(&pma_dir).expect("create pma dir");
        let pma_path = pma_dir.join("epoch.pma");
        let manifest_path = pma_dir.join("epoch.manifest");
        fs::write(&pma_path, b"tracked epoch pma").expect("write pma");
        fs::write(&manifest_path, b"tracked epoch manifest").expect("write manifest");

        let mut event_log = EventLog::open(EventLogConfig {
            path: temp.path().join("event-log.sqlite3"),
            rotating_retention: false,
        })
        .expect("open event log");
        event_log
            .insert_ready_snapshot(&ReadySnapshotRecord {
                snapshot_id: 0,
                kind: "epoch".to_string(),
                event_num: 7,
                pma_path: "./.data.nockchain/pma/epoch.pma".to_string(),
                manifest_path: "./.data.nockchain/pma/epoch.manifest".to_string(),
                alloc_words: 128,
                kernel_root_raw: u64::MAX,
                cold_offset: PmaOffsetWords::from_words(3),
                used_blake3: vec![5; 32],
                structure_blake3: None,
                created_at_ms: 99,
                activated_at_ms: Some(99),
                base_snapshot_id: None,
                timestamp_tag: "epoch".to_string(),
            })
            .expect("insert ready snapshot");

        cleanup_snapshot_artifacts(&mut event_log, &pma_dir).expect("cleanup snapshots");

        assert!(pma_path.exists(), "tracked PMA should not be moved");
        assert!(
            manifest_path.exists(),
            "tracked manifest should not be moved"
        );
        assert!(!pma_dir.join("corrupted_pma").join("epoch.pma").exists());
        assert!(!pma_dir
            .join("corrupted_pma")
            .join("epoch.manifest")
            .exists());
    }

    #[test]
    fn manifest_roundtrips_with_checksum() {
        let manifest = SnapshotManifest::new(
            SnapshotKind::Rotating,
            "snap-123".to_string(),
            blake3::hash(b"ker"),
            11,
            1024,
            64,
            0,
            PmaOffsetWords::from_words(3),
            blake3::hash(b"used"),
            Some(blake3::hash(b"struct")),
            99,
        )
        .expect("manifest");
        let encoded = manifest.encode().expect("encode");
        let decoded = SnapshotManifest::decode(&encoded).expect("decode");
        assert_eq!(decoded, manifest);
    }

    #[test]
    fn verify_snapshot_accepts_valid_snapshot() {
        let (_sandbox, pma_path, manifest_path, manifest, _root_raw) = build_test_snapshot();
        let verification =
            verify_snapshot(&manifest_path, &pma_path, SnapshotVerifyMode::Full).expect("verify");
        assert_eq!(verification.manifest, manifest);
        assert_eq!(verification.file_metadata.alloc_words, manifest.alloc_words);
        assert!(verification.structure_stats.is_none());
    }

    #[test]
    fn full_verification_enforces_declared_structure_digest() {
        let (_sandbox, pma_path, manifest_path, mut manifest, _) = build_test_snapshot();
        manifest.structure_blake3 = Some([0; OUT_LEN]);
        manifest.checksum = manifest.compute_checksum().expect("checksum");
        manifest.write_to_path(&manifest_path).expect("manifest");
        let err = verify_snapshot(&manifest_path, &pma_path, SnapshotVerifyMode::Full)
            .expect_err("incorrect structure digest");
        let SnapshotVerifyError::StructureHashMismatch { actual, .. } = err else {
            panic!("unexpected verification error: {err:?}");
        };
        manifest.structure_blake3 = Some(actual);
        manifest.checksum = manifest.compute_checksum().expect("checksum");
        manifest.write_to_path(&manifest_path).expect("manifest");
        let verified =
            verify_snapshot(&manifest_path, &pma_path, SnapshotVerifyMode::Full).expect("verify");
        assert!(verified.structure_stats.is_some());
    }

    #[test]
    fn verify_snapshot_rejects_used_hash_mismatch() {
        let (_sandbox, pma_path, manifest_path, mut manifest, _root_raw) = build_test_snapshot();
        manifest.used_blake3 = [7; OUT_LEN];
        manifest.checksum = manifest.compute_checksum().expect("checksum");
        manifest
            .write_to_path(&manifest_path)
            .expect("write manifest");

        let err = verify_snapshot(&manifest_path, &pma_path, SnapshotVerifyMode::Fast)
            .expect_err("mismatch");
        assert!(matches!(err, SnapshotVerifyError::UsedHashMismatch { .. }));
    }

    #[test]
    fn graph_walk_validates_shared_cells_across_bitmap_pages() {
        use nockvm::noun::{Cell, IndirectAtom};

        let dir = TempDir::new().expect("tempdir");
        let pma_path = dir.path().join("graph.pma");
        let root = Cell::from_offset_words(PmaOffsetWords::from_words(0));
        // SAFETY: only inspecting offset tags, never dereferencing a pointer.
        let cell = unsafe { root.as_noun().as_raw() };
        let end = 1 << 15;
        let mut words = vec![0u64; end + 3];
        words[1] = cell + end as u64;
        words[2] = words[1];
        let walk = |words: &[u64]| {
            let mut file = io::BufWriter::new(File::create(&pma_path).expect("create graph"));
            for word in words {
                file.write_all(&word.to_ne_bytes()).expect("write graph");
            }
            file.flush().expect("flush graph");
            let len = words.len() as u64;
            let mut reader = PmaDirectReader::from_path(
                &pma_path,
                len,
                len,
                PmaDirectJamConfig {
                    require_direct_io: false,
                    ..Default::default()
                },
            )
            .expect("reader");
            validate_graph(&mut reader, cell, None)
        };
        walk(&words).expect("valid sharing");
        // Revisit the original bitmap after seeing the same bit on another
        // page. An unseen cell there must still have its children checked.
        words[end + 1] = cell + 3;
        words[4] = u64::MAX;
        assert!(matches!(walk(&words), Err(SnapshotVerifyError::Direct(_))));
        words[4] = 0;
        words[end + 1] = 0;
        words[end + 2] = u64::MAX;
        assert!(matches!(walk(&words), Err(SnapshotVerifyError::Direct(_))));
        words[end + 2] = cell + words.len() as u64;
        assert!(matches!(walk(&words), Err(SnapshotVerifyError::Direct(_))));
        words[end + 2] = 42;
        let atom = IndirectAtom::from_offset_words(PmaOffsetWords::from_words(end as u64));
        // SAFETY: only copying the tagged offset into the test graph.
        words[2] = unsafe { atom.as_noun().as_raw() };
        words[end + 1] = 1;
        walk(&words).expect("valid indirect extent");
        words[end + 1] = 2;
        assert!(matches!(
            walk(&words),
            Err(SnapshotVerifyError::Direct(
                PmaDirectJamError::IndirectSizeOutOfBounds { .. }
            ))
        ));
    }

    #[test]
    fn verify_snapshot_rejects_structural_corruption() {
        let (_sandbox, pma_path, manifest_path, mut manifest, root_raw) = build_test_snapshot();
        let root_offset = match classify_pma_noun(root_raw).expect("classify root") {
            PmaRawNounKind::Cell { offset } => offset,
            other => panic!("expected cell root, got {other:?}"),
        };
        overwrite_u64(
            &pma_path,
            root_offset
                .checked_add_words(1)
                .expect("root offset + 1 fits")
                .into(),
            u64::MAX,
        );
        manifest.used_blake3 =
            hash_file_prefix(&pma_path, manifest.alloc_words * 8).expect("rehash used range");
        manifest.checksum = manifest.compute_checksum().expect("checksum");
        manifest
            .write_to_path(&manifest_path)
            .expect("write manifest");

        let err = verify_snapshot(&manifest_path, &pma_path, SnapshotVerifyMode::Full)
            .expect_err("corrupt");
        assert!(matches!(err, SnapshotVerifyError::Direct(_)));
    }
}
