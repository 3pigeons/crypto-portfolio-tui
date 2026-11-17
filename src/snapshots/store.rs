//! Each trigger creates one versioned JSON file. A synced temporary file is
//! published atomically; concurrent writers cannot interleave or overwrite it.
use super::{MAX_SNAPSHOT_BYTES, SavedSnapshot};
use anyhow::{Context, Result, ensure};
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Clone)]
pub struct SnapshotStore {
    directory: PathBuf,
}
impl SnapshotStore {
    pub fn new(directory: PathBuf) -> Self {
        Self { directory }
    }
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    pub fn save(&self, mut snapshot: SavedSnapshot) -> Result<PathBuf> {
        let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        snapshot.point.id = format!(
            "{}-{}-{sequence}",
            snapshot.point.captured_at.strftime("%Y%m%dT%H%M%S%.9fZ"),
            std::process::id()
        );
        let mut payload =
            serde_json::to_vec_pretty(&snapshot).context("Serialize portfolio snapshot")?;
        payload.push(b'\n');
        ensure!(
            payload.len() <= MAX_SNAPSHOT_BYTES,
            "Snapshot exceeds the 64 MiB file limit"
        );
        fs::create_dir_all(&self.directory).context("Create snapshot directory")?;
        let final_path = self.directory.join(format!("{}.json", snapshot.point.id));
        let temporary = self.directory.join(format!(".{}.tmp", snapshot.point.id));
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&temporary)
            .context("Create temporary snapshot file")?;
        let result = (|| -> Result<()> {
            file.write_all(&payload)
                .context("Write portfolio snapshot")?;
            file.sync_all().context("Sync portfolio snapshot")?;
            // hard_link publishes a complete inode atomically AND refuses to
            // overwrite an existing name. Both paths are on the same filesystem.
            fs::hard_link(&temporary, &final_path).context("Publish portfolio snapshot")?;
            Ok(())
        })();
        drop(file);
        let cleanup = fs::remove_file(&temporary);
        result?;
        cleanup.context("Remove temporary snapshot link")?;
        #[cfg(unix)]
        File::open(&self.directory)?
            .sync_all()
            .context("Sync snapshot directory")?;
        Ok(final_path)
    }
}
