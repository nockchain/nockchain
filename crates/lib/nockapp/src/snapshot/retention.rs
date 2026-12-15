use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Instant, SystemTime};
use std::{fs, io};

use tracing::{debug, info, warn};

use super::{
    duration_ms, snapshot_kind_name, verify_snapshot_inner, HashBytes, SnapshotBuildError,
    SnapshotManifest, SnapshotVerifyError, SnapshotVerifyMode, VerifyPasses,
};
use crate::event_log::{EventLog, ReadySnapshotRecord};

// Published images are immutable and only the Serf retires them. Bind the
// verification to both files, not just the paths or the digest in SQLite.
#[derive(PartialEq, Eq)]
struct FileVersion {
    len: u64,
    modified: SystemTime,
    #[cfg(unix)]
    inode: (u64, u64),
    #[cfg(unix)]
    changed: (i64, i64),
}

impl FileVersion {
    fn read(path: &str) -> io::Result<Self> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;

        let metadata = fs::symlink_metadata(path)?;
        if !metadata.is_file() {
            return Err(io::Error::other("expected a regular snapshot file"));
        }
        #[cfg(unix)]
        if metadata.nlink() != 1 {
            return Err(io::Error::other("snapshot file has another link"));
        }
        Ok(Self {
            len: metadata.len(),
            modified: metadata.modified()?,
            #[cfg(unix)]
            inode: (metadata.dev(), metadata.ino()),
            #[cfg(unix)]
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        })
    }
}

pub(super) struct SnapshotImage {
    record: ReadySnapshotRecord,
    versions: [FileVersion; 2],
}

impl SnapshotImage {
    pub(super) fn capture(record: ReadySnapshotRecord) -> io::Result<Self> {
        let versions = Self::versions(&record)?;
        Ok(Self { record, versions })
    }

    fn versions(record: &ReadySnapshotRecord) -> io::Result<[FileVersion; 2]> {
        Ok([FileVersion::read(&record.pma_path)?, FileVersion::read(&record.manifest_path)?])
    }

    fn unchanged(&self) -> io::Result<bool> {
        Ok(self.versions == Self::versions(&self.record)?)
    }

    pub(super) fn verify(
        self,
        passes: VerifyPasses<'_>,
    ) -> Result<VerifiedImage, SnapshotVerifyError> {
        let row = &self.record;
        let manifest = verify_snapshot_inner(
            Path::new(&row.manifest_path),
            Path::new(&row.pma_path),
            SnapshotVerifyMode::Full,
            passes,
        )?
        .manifest;
        if row.kind != snapshot_kind_name(manifest.kind)
            || row.timestamp_tag != manifest.timestamp_tag
            || row.event_num != manifest.event_num
            || row.alloc_words != manifest.alloc_words
            || row.kernel_root_raw != manifest.kernel_root_raw
            || row.cold_offset != manifest.cold_offset
            || row.used_blake3 != manifest.used_blake3
            || row.structure_blake3.as_deref() != manifest.structure_blake3.as_ref().map(|h| &h[..])
            || row.created_at_ms != manifest.created_at_ms
            || !self.unchanged()?
        {
            return Err(SnapshotVerifyError::IdentityChanged);
        }
        Ok(VerifiedImage {
            image: self,
            checksum: manifest.checksum,
        })
    }
}

pub(super) struct VerifiedImage {
    image: SnapshotImage,
    pub(super) checksum: HashBytes,
}

impl VerifiedImage {
    pub(super) fn publish(&mut self, log: &mut EventLog) -> Result<(), SnapshotBuildError> {
        let row = &mut self.image.record;
        row.snapshot_id = log.insert_ready_snapshot(row)?;
        Ok(())
    }

    fn manifest_matches(&self) -> Result<bool, SnapshotBuildError> {
        if !self.image.unchanged()? {
            return Ok(false);
        }
        let path = Path::new(&self.image.record.manifest_path);
        Ok(SnapshotManifest::read_from_path(path)?.checksum == self.checksum)
    }
}

type Verification = Result<[VerifiedImage; 2], SnapshotVerifyError>;

// One slot per Serf, including completed results awaiting the next accepted
// event. No connection, live PMA, arena, or kernel state enters the worker.
#[derive(Default)]
pub(crate) struct RotationRetention {
    worker: Option<JoinHandle<Verification>>,
    stop: Arc<AtomicBool>,
    #[cfg(test)]
    pub(super) on_start: Option<Box<dyn FnOnce() + Send>>,
    #[cfg(test)]
    pub(super) on_verified: Option<Box<dyn FnOnce() + Send>>,
}

impl RotationRetention {
    pub(crate) fn stop_signal(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.stop)
    }

    pub(crate) fn stopping(&self) -> bool {
        self.stop.load(Ordering::Acquire)
    }

    pub(crate) fn pending(&self) -> bool {
        self.worker.is_some()
    }

    pub(super) fn start(
        &mut self,
        created: VerifiedImage,
        rotations: Vec<ReadySnapshotRecord>,
    ) -> Result<(), SnapshotBuildError> {
        if self.pending() {
            return Err(io::Error::other("snapshot verification already pending").into());
        }
        let Ok([newest, older]) = <[_; 2]>::try_from(rotations) else {
            return Ok(());
        };
        if newest != created.image.record
            || newest.base_snapshot_id != Some(older.snapshot_id)
            || older.event_num >= newest.event_num
        {
            return Ok(());
        }
        // Never follow a stale database path to an operative slab. Only the
        // sibling immutable files published by rotation are eligible.
        let dir = Path::new(&newest.pma_path)
            .parent()
            .ok_or(SnapshotVerifyError::IdentityChanged)?;
        let stem = format!("snap-{}", older.timestamp_tag);
        if Path::new(&stem).file_name() != Some(std::ffi::OsStr::new(&stem))
            || Path::new(&older.pma_path) != dir.join(format!("{stem}.pma"))
            || Path::new(&older.manifest_path) != dir.join(format!("{stem}.manifest"))
        {
            return Err(SnapshotVerifyError::IdentityChanged.into());
        }
        let older = SnapshotImage::capture(older)?;
        let dispatch = tracing::dispatcher::get_default(Clone::clone);
        let stop = self.stop_signal();
        #[cfg(test)]
        let on_start = self.on_start.take();
        #[cfg(test)]
        let on_verified = self.on_verified.take();
        let builder = thread::Builder::new().name("snapshot-verify".into());
        self.worker = Some(builder.spawn(move || {
            let _guard = tracing::dispatcher::set_default(&dispatch);
            let verify_start = Instant::now();
            let older_event_num = older.record.event_num;
            #[cfg(test)]
            if let Some(on_start) = on_start {
                on_start();
            }
            let verification = older.verify(VerifyPasses::Serial(Some(&stop)));
            debug!(
                event_num = created.image.record.event_num,
                older_event_num,
                verified = verification.is_ok(),
                elapsed_ms = duration_ms(verify_start.elapsed()),
                "snapshot verify older stage done"
            );
            let verified = verification?;
            #[cfg(test)]
            if let Some(on_verified) = on_verified {
                on_verified();
            }
            Ok([created, verified])
        })?);
        Ok(())
    }

    pub(crate) fn poll(&mut self, log: &mut EventLog, tip: u64) -> Result<(), SnapshotBuildError> {
        if !self.stopping() && self.worker.as_ref().is_some_and(JoinHandle::is_finished) {
            self.finish(log, tip)?;
        }
        Ok(())
    }

    fn join(&mut self) -> Result<[VerifiedImage; 2], SnapshotBuildError> {
        let worker = self.worker.take().expect("pending snapshot verification");
        let result = worker
            .join()
            .map_err(|_| io::Error::other("snapshot verification worker panicked"))?;
        Ok(result?)
    }

    pub(super) fn finish(
        &mut self,
        log: &mut EventLog,
        tip: u64,
    ) -> Result<(), SnapshotBuildError> {
        let [newest, older] = self.join()?;
        let start = Instant::now();
        let committed = !self.stopping()
            && newest.manifest_matches()?
            && older.manifest_matches()?
            && log.retain_after_rotation(
                [&newest.image.record, &older.image.record],
                tip,
                || Ok(newest.image.unchanged()? && older.image.unchanged()? && !self.stopping()),
            )?;
        info!(
            event_num = newest.image.record.event_num,
            older_event_num = older.image.record.event_num,
            tip,
            committed,
            elapsed_ms = duration_ms(start.elapsed()),
            "snapshot retain replay suffix done"
        );
        Ok(())
    }
}

impl Drop for RotationRetention {
    fn drop(&mut self) {
        // Idle, stop, closed channel and unwind never authorize pruning. A
        // restart needs another verified rotation before advancing the floor.
        if self.pending() {
            self.stop.store(true, Ordering::Release);
            match self.join() {
                Ok(_) => {}
                Err(SnapshotBuildError::Verify(SnapshotVerifyError::Io(err)))
                    if err.kind() == io::ErrorKind::Interrupted => {}
                Err(err) => warn!(error = %err, "snapshot verification failed during shutdown"),
            }
        }
    }
}
