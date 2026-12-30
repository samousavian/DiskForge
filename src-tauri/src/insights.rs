use crate::arena::{extract_extension, DiskArena, NO_NODE};
use crate::win_nt::{
    to_extended_wide_null, CreateHardLinkW, DeleteFileW, GetLastError,
};
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use serde::Serialize;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::ptr::null;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug, Clone, Serialize)]
pub struct BloatItemDto {
    pub node_id: u32,
    pub category: String,
    pub name: String,
    pub full_path: String,
    pub allocated_size: u64,
    pub file_count: u64,
    pub days_old: u64,
    pub action_hint: String,
    pub is_vhdx: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExtensionStatDto {
    pub ext: String,
    pub allocated_size: u64,
    pub logical_size: u64,
    pub file_count: u64,
    pub percent_of_root: f32,
}

#[derive(Debug, Clone, Serialize)]
pub struct ColdFileDto {
    pub node_id: u32,
    pub name: String,
    pub full_path: String,
    pub ext: String,
    pub allocated_size: u64,
    pub days_untouched: u64,
    pub last_write_unix: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct InsightsReportDto {
    pub extensions: Vec<ExtensionStatDto>,
    pub cold_files: Vec<ColdFileDto>,
    pub bloat_items: Vec<BloatItemDto>,
}

pub fn generate_insights(
    arena: &DiskArena,
    cold_min_size_bytes: u64,
    cold_min_days: u64,
) -> InsightsReportDto {
    let now_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let root_alloc = arena.nodes.first().map(|n| n.allocated_size).unwrap_or(0);

    let mut ext_map: FxHashMap<String, (u64, u64, u64)> = FxHashMap::default();
    let mut cold_files: Vec<ColdFileDto> = Vec::new();
    let mut bloat_items: Vec<BloatItemDto> = Vec::new();

    for (idx, n) in arena.nodes.iter().enumerate().skip(1) {
        if n.is_deleted() || n.is_hardlink_dup() || n.is_reparse() {
            continue;
        }
        let id = idx as u32;
        let age_days = if n.last_write_unix > 0 && now_unix > n.last_write_unix {
            ((now_unix - n.last_write_unix) / 86_400) as u64
        } else {
            0
        };

        if !n.is_dir() {
            let ext = extract_extension(&n.name, false);
            let entry = ext_map.entry(ext.clone()).or_insert((0, 0, 0));
            entry.0 = entry.0.saturating_add(n.allocated_size);
            entry.1 = entry.1.saturating_add(n.logical_size);
            entry.2 = entry.2.saturating_add(1);

            if n.allocated_size >= cold_min_size_bytes && age_days >= cold_min_days {
                cold_files.push(ColdFileDto {
                    node_id: id,
                    name: n.name.to_string(),
                    full_path: arena.full_path(id).to_string_lossy().into_owned(),
                    ext: ext.clone(),
                    allocated_size: n.allocated_size,
                    days_untouched: age_days,
                    last_write_unix: n.last_write_unix,
                });
            }

            // Detect large .vhdx virtual disks (WSL2 / Docker / Hyper-V) & system hibernate/pagefiles & crash dumps
            let lower = n.name.to_ascii_lowercase();
            if lower.ends_with(".vhdx") && n.allocated_size >= 64 * 1024 * 1024 {
                bloat_items.push(BloatItemDto {
                    node_id: id,
                    category: "Virtual Disk (WSL2 / Docker)".into(),
                    name: n.name.to_string(),
                    full_path: arena.full_path(id).to_string_lossy().into_owned(),
                    allocated_size: n.allocated_size,
                    file_count: 1,
                    days_old: age_days,
                    action_hint: "Can be shrunk safely in-place with 'Compact VHDX' (Admin)".into(),
                    is_vhdx: true,
                });
            } else if matches!(lower.as_str(), "hiberfil.sys" | "pagefile.sys" | "swapfile.sys")
                && n.allocated_size > 0
            {
                bloat_items.push(BloatItemDto {
                    node_id: id,
                    category: "Windows System Reserve".into(),
                    name: n.name.to_string(),
                    full_path: arena.full_path(id).to_string_lossy().into_owned(),
                    allocated_size: n.allocated_size,
                    file_count: 1,
                    days_old: age_days,
                    action_hint: if lower == "hiberfil.sys" {
                        "Disable hibernation (`powercfg /h off`) to reclaim".into()
                    } else {
                        "Managed by Windows Virtual Memory settings".into()
                    },
                    is_vhdx: false,
                });
            } else if lower.ends_with(".dmp") && n.allocated_size >= 32 * 1024 * 1024 {
                bloat_items.push(BloatItemDto {
                    node_id: id,
                    category: "Crash Dump".into(),
                    name: n.name.to_string(),
                    full_path: arena.full_path(id).to_string_lossy().into_owned(),
                    allocated_size: n.allocated_size,
                    file_count: 1,
                    days_old: age_days,
                    action_hint: "Safe to delete unless actively debugging crash".into(),
                    is_vhdx: false,
                });
            }
            continue;
        }

        // Directory bloat classification (minimum 16 MB to avoid noise)
        if n.allocated_size < 16 * 1024 * 1024 {
            continue;
        }
        let lower = n.name.to_ascii_lowercase();
        let classification: Option<(&str, &str)> = match lower.as_str() {
            "node_modules" => {
                if !has_ancestor_named(arena, id, "node_modules") {
                    Some(("Dev Dependencies (Node.js)", "Recreate anytime via npm/pnpm/bun install"))
                } else {
                    None
                }
            }
            "target" => {
                if parent_has_child_named(arena, n.parent, "Cargo.toml") {
                    Some(("Rust Build Artifacts", "Recreate anytime via cargo build"))
                } else {
                    None
                }
            }
            ".venv" | "venv" => {
                if parent_has_child_named(arena, n.parent, "pyproject.toml")
                    || parent_has_child_named(arena, n.parent, "requirements.txt")
                    || dir_has_child_named(arena, id, "pyvenv.cfg")
                {
                    Some(("Python Virtual Env", "Recreate via python -m venv / uv venv"))
                } else {
                    None
                }
            }
            ".next" | ".nuxt" | ".turbo" | ".parcel-cache" | ".gradle" => {
                Some(("Dev Build Cache", "Safe to purge; rebuilt automatically"))
            }
            "$recycle.bin" => Some(("Windows Recycle Bin", "Deleted items still holding disk blocks")),
            "windows.old" => Some(("Previous Windows Install", "Reclaimable if rollback not needed")),
            "temp" | "tmp" => {
                let p = arena.full_path(id).to_string_lossy().to_ascii_lowercase();
                if p.contains("\\appdata\\local\\temp") || p.ends_with(":\\windows\\temp") {
                    Some(("Temporary Files", "Temporary scratch folder"))
                } else {
                    None
                }
            }
            "huggingface" | "ollama" => {
                let p = arena.full_path(id).to_string_lossy().to_ascii_lowercase();
                if p.contains("\\.cache\\") || p.contains("\\.ollama") || p.contains("\\models") {
                    Some(("AI Model Cache", "Ideal candidate for 'Move & Link' to D: or E:"))
                } else {
                    None
                }
            }
            _ => None,
        };

        if let Some((cat, hint)) = classification {
            bloat_items.push(BloatItemDto {
                node_id: id,
                category: cat.into(),
                name: n.name.to_string(),
                full_path: arena.full_path(id).to_string_lossy().into_owned(),
                allocated_size: n.allocated_size,
                file_count: n.file_count,
                days_old: age_days,
                action_hint: hint.into(),
                is_vhdx: false,
            });
        }
    }

    let mut extensions: Vec<ExtensionStatDto> = ext_map
        .into_iter()
        .map(|(ext, (alloc, logic, count))| ExtensionStatDto {
            ext,
            allocated_size: alloc,
            logical_size: logic,
            file_count: count,
            percent_of_root: if root_alloc > 0 {
                ((alloc as f64 / root_alloc as f64) * 100.0) as f32
            } else {
                0.0
            },
        })
        .collect();
    extensions.sort_unstable_by(|a, b| b.allocated_size.cmp(&a.allocated_size));
    extensions.truncate(60);

    cold_files.sort_unstable_by(|a, b| b.allocated_size.cmp(&a.allocated_size));
    cold_files.truncate(200);

    bloat_items.sort_unstable_by(|a, b| b.allocated_size.cmp(&a.allocated_size));
    bloat_items.truncate(150);

    InsightsReportDto {
        extensions,
        cold_files,
        bloat_items,
    }
}

fn has_ancestor_named(arena: &DiskArena, node_id: u32, target_lower: &str) -> bool {
    let mut cur = arena.nodes[node_id as usize].parent;
    while cur != NO_NODE {
        if arena.nodes[cur as usize].name.eq_ignore_ascii_case(target_lower) {
            return true;
        }
        cur = arena.nodes[cur as usize].parent;
    }
    false
}

fn parent_has_child_named(arena: &DiskArena, parent_id: u32, child_name: &str) -> bool {
    if parent_id == NO_NODE {
        return false;
    }
    dir_has_child_named(arena, parent_id, child_name)
}

fn dir_has_child_named(arena: &DiskArena, dir_id: u32, child_name: &str) -> bool {
    let mut c = arena.nodes[dir_id as usize].first_child;
    while c != NO_NODE {
        let cn = &arena.nodes[c as usize];
        if !cn.is_deleted() && cn.name.eq_ignore_ascii_case(child_name) {
            return true;
        }
        c = cn.next_sibling;
    }
    false
}

// ============================================================================
// 3-Stage Ultra-Fast BLAKE3 Duplicate File Finder + NTFS Hard-Link Deduplicator
// ============================================================================

#[derive(Debug, Clone, Serialize)]
pub struct DuplicateEntryDto {
    pub node_id: u32,
    pub name: String,
    pub full_path: String,
    pub last_write_unix: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct DuplicateGroupDto {
    pub hash_short: String,
    pub each_allocated: u64,
    pub each_logical: u64,
    pub wasted_bytes: u64,
    pub entries: Vec<DuplicateEntryDto>,
}

pub fn find_duplicate_files(
    arena: &DiskArena,
    min_size_bytes: u64,
    cancel: &AtomicBool,
) -> Result<Vec<DuplicateGroupDto>, String> {
    let threshold = min_size_bytes.max(4096);

    // Stage 1: Zero-I/O Arena RAM grouping by exact logical size
    let mut by_size: FxHashMap<u64, Vec<u32>> = FxHashMap::default();
    for (idx, n) in arena.nodes.iter().enumerate().skip(1) {
        if n.is_dir()
            || n.is_deleted()
            || n.is_cloud()
            || n.is_hardlink_dup()
            || n.is_reparse()
            || n.logical_size < threshold
        {
            continue;
        }
        by_size.entry(n.logical_size).or_default().push(idx as u32);
    }

    let size_candidates: Vec<(u32, PathBuf, u64, u64)> = by_size
        .into_iter()
        .filter(|(_, ids)| ids.len() >= 2)
        .flat_map(|(lsize, ids)| {
            ids.into_iter().map(move |id| {
                let alloc = arena.nodes[id as usize].allocated_size;
                (id, arena.full_path(id), lsize, alloc)
            })
        })
        .collect();

    if cancel.load(Ordering::Relaxed) {
        return Err("Duplicate scan cancelled".into());
    }

    // Stage 2: Parallel 8 KB (4 KB head + 4 KB tail) BLAKE3 pre-hash
    let partial_hashed: Vec<(u64, [u8; 32], u32, PathBuf, u64)> = size_candidates
        .into_par_iter()
        .filter_map(|(id, path, lsize, alloc)| {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let h = hash_head_tail_8kb(&path, lsize)?;
            Some((lsize, h, id, path, alloc))
        })
        .collect();

    let mut by_partial: FxHashMap<(u64, [u8; 32]), Vec<(u32, PathBuf, u64)>> = FxHashMap::default();
    for (lsize, phash, id, path, alloc) in partial_hashed {
        by_partial
            .entry((lsize, phash))
            .or_default()
            .push((id, path, alloc));
    }

    let full_candidates: Vec<(u64, u32, PathBuf, u64)> = by_partial
        .into_iter()
        .filter(|(_, group)| group.len() >= 2)
        .flat_map(|((lsize, _), group)| {
            group
                .into_iter()
                .map(move |(id, path, alloc)| (lsize, id, path, alloc))
        })
        .collect();

    // Stage 3: Full parallel streaming BLAKE3 digest
    let full_hashed: Vec<((u64, [u8; 32]), u32, PathBuf, u64)> = full_candidates
        .into_par_iter()
        .filter_map(|(lsize, id, path, alloc)| {
            if cancel.load(Ordering::Relaxed) {
                return None;
            }
            let digest = hash_full_blake3(&path, cancel)?;
            Some(((lsize, digest), id, path, alloc))
        })
        .collect();

    if cancel.load(Ordering::Relaxed) {
        return Err("Duplicate scan cancelled".into());
    }

    let mut by_full: FxHashMap<(u64, [u8; 32]), Vec<(u32, PathBuf, u64)>> = FxHashMap::default();
    for (key, id, path, alloc) in full_hashed {
        by_full.entry(key).or_default().push((id, path, alloc));
    }

    let mut groups: Vec<DuplicateGroupDto> = by_full
        .into_iter()
        .filter(|(_, entries)| entries.len() >= 2)
        .map(|((lsize, hash), mut entries)| {
            entries.sort_by(|a, b| a.1.cmp(&b.1));
            let each_alloc = entries[0].2.max(lsize);
            let wasted = each_alloc.saturating_mul((entries.len() - 1) as u64);
            let hash_short = hash[..8].iter().map(|b| format!("{:02x}", b)).collect();
            let dtos = entries
                .into_iter()
                .map(|(id, path, _)| {
                    let n = &arena.nodes[id as usize];
                    DuplicateEntryDto {
                        node_id: id,
                        name: n.name.to_string(),
                        full_path: path.to_string_lossy().into_owned(),
                        last_write_unix: n.last_write_unix,
                    }
                })
                .collect();
            DuplicateGroupDto {
                hash_short,
                each_allocated: each_alloc,
                each_logical: lsize,
                wasted_bytes: wasted,
                entries: dtos,
            }
        })
        .collect();

    groups.sort_unstable_by(|a, b| b.wasted_bytes.cmp(&a.wasted_bytes));
    groups.truncate(200);
    Ok(groups)
}

fn hash_head_tail_8kb(path: &Path, logical_size: u64) -> Option<[u8; 32]> {
    let mut f = File::open(path).ok()?;
    let mut hasher = blake3::Hasher::new();
    hasher.update(&logical_size.to_le_bytes());
    let mut buf = [0u8; 4096];
    let n1 = f.read(&mut buf).ok()?;
    hasher.update(&buf[..n1]);
    if logical_size > 4096 {
        let tail_pos = logical_size.saturating_sub(4096);
        f.seek(SeekFrom::Start(tail_pos)).ok()?;
        let n2 = f.read(&mut buf).ok()?;
        hasher.update(&buf[..n2]);
    }
    Some(*hasher.finalize().as_bytes())
}

fn hash_full_blake3(path: &Path, cancel: &AtomicBool) -> Option<[u8; 32]> {
    let mut f = File::open(path).ok()?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Some(*hasher.finalize().as_bytes())
}

/// Atomically replaces `dup_path` with an NTFS Hard Link pointing to `keep_path`'s physical clusters.
/// Both paths remain valid files on disk, while physical storage drops to 1 copy!
pub fn replace_duplicate_with_hardlink(keep_path: &Path, dup_path: &Path) -> Result<(), String> {
    if keep_path == dup_path {
        return Err("Source and duplicate paths are identical.".into());
    }
    crate::ops::validate_modifiable_path(dup_path)?;
    if !keep_path.is_file() || !dup_path.is_file() {
        return Err("Both paths must exist and be regular files.".into());
    }

    let backup_path = dup_path.with_extension("diskforge_hl_bak");
    std::fs::rename(dup_path, &backup_path)
        .map_err(|e| format!("Cannot stage backup before hardlinking: {}", e))?;

    let wide_new_link = to_extended_wide_null(dup_path);
    let wide_existing = to_extended_wide_null(keep_path);
    let ok = unsafe { CreateHardLinkW(wide_new_link.as_ptr(), wide_existing.as_ptr(), null()) };
    if ok == 0 {
        let err = unsafe { GetLastError() };
        // Rollback backup atomically
        let _ = std::fs::rename(&backup_path, dup_path);
        return Err(format!(
            "CreateHardLinkW failed (Win32 error {}). Files must reside on the same NTFS volume.",
            err
        ));
    }

    let wide_bak = to_extended_wide_null(&backup_path);
    unsafe {
        let _ = DeleteFileW(wide_bak.as_ptr());
    }
    Ok(())
}
