use crate::arena::DiskArena;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::{BufReader, BufWriter};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiskSnapshotFile {
    pub version: u32,
    pub root_path: String,
    pub scanned_at_unix: i64,
    pub root_allocated: u64,
    pub root_files: u64,
    pub dirs: Vec<(String, u64, u64)>, // (relative_dir_path, allocated_bytes, file_count)
}

#[derive(Debug, Clone, Serialize)]
pub struct SavedSnapshotMeta {
    pub file_name: String,
    pub file_path: String,
    pub size_on_disk: u64,
    pub modified_unix: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct FolderDiffEntryDto {
    pub rel_path: String,
    pub full_path: String,
    pub before_bytes: u64,
    pub after_bytes: u64,
    pub delta_bytes: i64,
    pub delta_files: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct SnapshotDiffReport {
    pub snapshot_root: String,
    pub snapshot_unix: i64,
    pub current_unix: i64,
    pub root_before_bytes: u64,
    pub root_after_bytes: u64,
    pub root_delta_bytes: i64,
    pub top_grown: Vec<FolderDiffEntryDto>,
    pub top_shrunk: Vec<FolderDiffEntryDto>,
}

pub fn snapshots_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("DiskForge").join("Snapshots");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

pub fn save_snapshot(arena: &DiskArena, label: Option<&str>) -> Result<SavedSnapshotMeta, String> {
    let dir = snapshots_dir();
    let root_str = arena.root_path.to_string_lossy().into_owned();
    let sanitized: String = root_str
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || ('\u{0600}'..='\u{06FF}').contains(&c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    let tag = label
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or(sanitized.trim_matches('_'));
    let fname = format!("snap_{}_{}.dfsnap.gz", tag, arena.scanned_at_unix);
    let out_path = dir.join(&fname);

    let map = arena.directory_size_map();
    let dirs: Vec<(String, u64, u64)> = map
        .into_iter()
        .map(|(rel, (alloc, files))| (rel, alloc, files))
        .collect();

    let root = &arena.nodes[0];
    let payload = DiskSnapshotFile {
        version: 1,
        root_path: root_str,
        scanned_at_unix: arena.scanned_at_unix,
        root_allocated: root.allocated_size,
        root_files: root.file_count,
        dirs,
    };

    let file = File::create(&out_path).map_err(|e| format!("Cannot create snapshot: {}", e))?;
    let mut encoder = GzEncoder::new(BufWriter::new(file), Compression::fast());
    serde_json::to_writer(&mut encoder, &payload)
        .map_err(|e| format!("Snapshot serialization failed: {}", e))?;
    encoder
        .finish()
        .map_err(|e| format!("Snapshot flush failed: {}", e))?;

    let meta = std::fs::metadata(&out_path).ok();
    Ok(SavedSnapshotMeta {
        file_name: fname,
        file_path: out_path.to_string_lossy().into_owned(),
        size_on_disk: meta.map(|m| m.len()).unwrap_or(0),
        modified_unix: arena.scanned_at_unix,
    })
}

pub fn list_saved_snapshots() -> Vec<SavedSnapshotMeta> {
    let dir = snapshots_dir();
    let Ok(rd) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut list = Vec::new();
    for entry in rd.flatten() {
        let p = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.ends_with(".dfsnap.gz") {
            continue;
        }
        if let Ok(meta) = entry.metadata() {
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            list.push(SavedSnapshotMeta {
                file_name: name,
                file_path: p.to_string_lossy().into_owned(),
                size_on_disk: meta.len(),
                modified_unix: mtime,
            });
        }
    }
    list.sort_by(|a, b| b.modified_unix.cmp(&a.modified_unix));
    list
}

pub fn diff_arena_with_snapshot(
    arena: &DiskArena,
    snapshot_path: &Path,
) -> Result<SnapshotDiffReport, String> {
    let file =
        File::open(snapshot_path).map_err(|e| format!("Cannot open snapshot file: {}", e))?;
    let decoder = GzDecoder::new(BufReader::new(file));
    let snap: DiskSnapshotFile = serde_json::from_reader(decoder)
        .map_err(|e| format!("Corrupt or unsupported snapshot file: {}", e))?;

    let mut old_map: FxHashMap<String, (u64, u64)> =
        FxHashMap::with_capacity_and_hasher(snap.dirs.len(), Default::default());
    for (rel, alloc, files) in snap.dirs {
        old_map.insert(rel, (alloc, files));
    }

    let cur_map = arena.directory_size_map();

    // Compute "own / localized delta" or direct folder delta; filter out pure pass-through parents
    // whose delta equals a single child's delta so the actual culprit subfolder surfaces at the top!
    let mut all_keys: Vec<String> = cur_map.keys().cloned().collect();
    for k in old_map.keys() {
        if !cur_map.contains_key(k) {
            all_keys.push(k.clone());
        }
    }

    let mut raw_deltas: FxHashMap<String, (u64, u64, i64, i64)> = FxHashMap::default();
    for rel in &all_keys {
        if rel.is_empty() {
            continue;
        }
        let (old_b, old_f) = old_map.get(rel).copied().unwrap_or((0, 0));
        let (new_b, new_f) = cur_map.get(rel).copied().unwrap_or((0, 0));
        let db = (new_b as i128 - old_b as i128).clamp(i64::MIN as i128, i64::MAX as i128) as i64;
        let df = (new_f as i128 - old_f as i128).clamp(i64::MIN as i128, i64::MAX as i128) as i64;
        if db.unsigned_abs() >= 1024 * 1024 {
            // Only report changes >= 1 MB
            raw_deltas.insert(rel.clone(), (old_b, new_b, db, df));
        }
    }

    let mut grown = Vec::new();
    let mut shrunk = Vec::new();

    for (rel, &(old_b, new_b, db, df)) in &raw_deltas {
        // Check if 95%+ of this folder's delta is already explained by one direct child folder in raw_deltas
        let prefix = format!("{}\\", rel);
        let dominated_by_child = raw_deltas.iter().any(|(other_rel, &(_, _, child_db, _))| {
            other_rel.starts_with(&prefix)
                && !other_rel[prefix.len()..].contains('\\')
                && db.signum() == child_db.signum()
                && child_db.unsigned_abs() * 100 >= db.unsigned_abs() * 92
        });
        if dominated_by_child {
            continue;
        }

        let full = arena.root_path.join(rel).to_string_lossy().into_owned();
        let entry = FolderDiffEntryDto {
            rel_path: rel.clone(),
            full_path: full,
            before_bytes: old_b,
            after_bytes: new_b,
            delta_bytes: db,
            delta_files: df,
        };
        if db > 0 {
            grown.push(entry);
        } else {
            shrunk.push(entry);
        }
    }

    grown.sort_unstable_by(|a, b| b.delta_bytes.cmp(&a.delta_bytes));
    grown.truncate(80);
    shrunk.sort_unstable_by(|a, b| a.delta_bytes.cmp(&b.delta_bytes));
    shrunk.truncate(80);

    let root_after = arena.nodes[0].allocated_size;
    let root_delta = (root_after as i128 - snap.root_allocated as i128)
        .clamp(i64::MIN as i128, i64::MAX as i128) as i64;

    Ok(SnapshotDiffReport {
        snapshot_root: snap.root_path,
        snapshot_unix: snap.scanned_at_unix,
        current_unix: arena.scanned_at_unix,
        root_before_bytes: snap.root_allocated,
        root_after_bytes: root_after,
        root_delta_bytes: root_delta,
        top_grown: grown,
        top_shrunk: shrunk,
    })
}
