//! Incremental read-only loading for a long-lived historical view. New external
//! snapshots appear on reload; unchanged files are not repeatedly parsed.
use super::{MAX_SNAPSHOT_BYTES, SCHEMA_VERSION, SavedSnapshot, SnapshotPoint};
use anyhow::{Context, Result, ensure};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    io::BufReader,
    path::{Path, PathBuf},
    time::SystemTime,
};

struct CachedPoint {
    modified: Option<SystemTime>,
    bytes: u64,
    point: Result<SnapshotPoint, String>,
}
#[derive(Default)]
pub struct SnapshotArchive {
    pub points: Vec<SnapshotPoint>,
    pub warnings: Vec<String>,
    files: BTreeMap<PathBuf, CachedPoint>,
}

impl SnapshotArchive {
    pub fn reload(&mut self, directory: &Path) -> Result<bool> {
        let mut changed = false;
        let entries = match fs::read_dir(directory) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                changed = !self.files.is_empty();
                self.points.clear();
                self.warnings.clear();
                self.files.clear();
                return Ok(changed);
            }
            Err(e) => return Err(e).context("Read snapshot directory"),
        };
        let mut next = BTreeMap::new();
        for entry in entries {
            let entry = entry.context("Read snapshot directory entry")?;
            let path = entry.path();
            if path.extension().is_none_or(|e| e != "json") || !entry.file_type()?.is_file() {
                continue;
            }
            let metadata = entry.metadata()?;
            let modified = metadata.modified().ok();
            let bytes = metadata.len();
            let cached = self.files.remove(&path);
            let point = match cached {
                Some(cached) if cached.modified == modified && cached.bytes == bytes => cached,
                _ => {
                    changed = true;
                    CachedPoint {
                        modified,
                        bytes,
                        point: load_point(&path, bytes).map_err(|e| format!("{e:#}")),
                    }
                }
            };
            next.insert(path, point);
        }
        changed |= !self.files.is_empty();
        self.points.clear();
        self.warnings.clear();
        for (path, cached) in &next {
            match &cached.point {
                Ok(point) => self.points.push(point.clone()),
                Err(error) => self.warnings.push(format!(
                    "{}: {error}",
                    path.file_name().unwrap_or_default().to_string_lossy()
                )),
            }
        }
        self.points.sort_by(|a, b| {
            a.captured_at
                .cmp(&b.captured_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        self.files = next;
        Ok(changed)
    }

    /// Read holdings only for the observation being inspected. No network or
    /// archive-format change is needed to inspect files from the first release.
    pub fn load_snapshot(&self, id: &str) -> Result<SavedSnapshot> {
        let (path, expected) = self
            .files
            .iter()
            .find_map(|(path, cached)| {
                cached
                    .point
                    .as_ref()
                    .ok()
                    .filter(|point| point.id == id)
                    .map(|point| (path, point))
            })
            .context("Selected snapshot is no longer in the archive")?;
        ensure!(
            fs::metadata(path)?.len() <= MAX_SNAPSHOT_BYTES as u64,
            "Snapshot exceeds the 64 MiB file limit"
        );
        let mut saved: SavedSnapshot = serde_json::from_reader(BufReader::new(File::open(path)?))
            .context("Cannot read selected snapshot holdings")?;
        saved.populate_coverage();
        ensure!(
            saved.point == *expected,
            "Selected snapshot changed; reload the archive"
        );
        Ok(saved)
    }
}

fn load_point(path: &Path, bytes: u64) -> Result<SnapshotPoint> {
    ensure!(
        bytes <= MAX_SNAPSHOT_BYTES as u64,
        "Snapshot exceeds the 64 MiB file limit"
    );
    let mut point: SnapshotPoint = serde_json::from_reader(BufReader::new(File::open(path)?))
        .context("Invalid snapshot JSON")?;
    ensure!(
        point.schema_version == SCHEMA_VERSION,
        "Unsupported snapshot schema {}",
        point.schema_version
    );
    ensure!(
        path.file_stem().and_then(|s| s.to_str()) == Some(&point.id),
        "Snapshot ID does not match its filename"
    );
    ensure!(!point.id.is_empty(), "Missing snapshot identity");
    if point.coverage.is_none()
        && let Ok(mut saved) =
            serde_json::from_reader::<_, SavedSnapshot>(BufReader::new(File::open(path)?))
    {
        saved.populate_coverage();
        point.coverage = saved.point.coverage;
    }
    Ok(point)
}
