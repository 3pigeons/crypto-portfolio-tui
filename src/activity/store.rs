//! Replaceable activity cache. Durable portfolio snapshots use separate storage.
use super::ActivityData;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{BufReader, Write},
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
};
const MAX_BYTES: u64 = 16 * 1024 * 1024;
static NEXT: AtomicU64 = AtomicU64::new(0);
#[derive(Serialize, Deserialize)]
struct Cache {
    schema_version: u32,
    data: ActivityData,
}
pub(super) fn load(path: &Path) -> Result<ActivityData> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(ActivityData::default()),
        Err(e) => return Err(e).context("Read activity cache"),
    };
    ensure!(
        file.metadata()?.len() <= MAX_BYTES,
        "Activity cache is too large"
    );
    let cache: Cache =
        serde_json::from_reader(BufReader::new(file)).context("Invalid activity cache")?;
    ensure!(
        cache.schema_version == 1,
        "Unsupported activity cache version"
    );
    Ok(cache.data)
}
pub(super) fn save(path: &Path, data: &ActivityData) -> Result<()> {
    let directory = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(directory).context("Create activity cache directory")?;
    let temporary = directory.join(format!(
        ".activity-{}-{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options
            .open(&temporary)
            .context("Create temporary activity cache")?;
        let bytes = serde_json::to_vec(&Cache {
            schema_version: 1,
            data: data.clone(),
        })?;
        ensure!(
            bytes.len() as u64 <= MAX_BYTES,
            "Activity cache is too large"
        );
        file.write_all(&bytes)?;
        file.sync_all()?;
        fs::rename(&temporary, path).context("Publish activity cache")?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}
