use crate::arena::{
    ArenaNode, DiskArena, FLAG_HAS_ADS, FLAG_IS_CLOUD, FLAG_IS_DIR, FLAG_IS_HARDLINK_DUP,
    FLAG_IS_HIDDEN, FLAG_IS_REPARSE, FLAG_IS_SYSTEM, NO_NODE,
};
use crate::win_nt::{
    get_volume_serial, is_elevated, query_directory_nt, scan_ntfs_mft_raw, DirEntryRaw,
    MftParsedRecord, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_OFFLINE,
    FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS, FILE_ATTRIBUTE_RECALL_ON_OPEN,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_SYSTEM,
};
use rustc_hash::{FxHashMap, FxHashSet};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Serialize)]
pub struct ScanProgressPayload {
    pub files_scanned: u64,
    pub dirs_scanned: u64,
    pub bytes_scanned: u64,
    pub engine: String,
    pub elapsed_ms: u64,
    pub phase: String,
}

pub fn normalize_scan_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim().trim_matches('"');
    if trimmed.len() == 2 && trimmed.as_bytes()[1] == b':' {
        PathBuf::from(format!("{}\\", trimmed))
    } else {
        PathBuf::from(trimmed)
    }
}

fn is_ntfs_volume_root(path: &Path) -> Option<char> {
    let s = path.to_string_lossy();
    let bytes = s.as_bytes();
    let is_root = (bytes.len() == 2 && bytes[1] == b':')
        || (bytes.len() == 3 && bytes[1] == b':' && (bytes[2] == b'\\' || bytes[2] == b'/'));
    if !is_root || !bytes[0].is_ascii_alphabetic() {
        return None;
    }
    Some((bytes[0] as char).to_ascii_uppercase())
}

/// Executes the fastest available Windows scan engine for `target_path`:
/// - Tier 1: Direct Raw NTFS `$MFT` streaming + Rayon parallel decoding when elevated & scanning a full NTFS drive.
/// - Tier 2: Multi-threaded Work-Stealing `NtQueryDirectoryFile` (128 KB bulk buffer per syscall) for any folder, non-admin session, exFAT/FAT32, or network share.
pub fn run_hybrid_scan<F>(
    target_path: &Path,
    prefer_mft: bool,
    cancel: &AtomicBool,
    on_progress: F,
) -> Result<DiskArena, String>
where
    F: Fn(ScanProgressPayload) + Send + Sync,
{
    if !target_path.exists() {
        return Err(format!("Target path does not exist: {}", target_path.display()));
    }
    let started = Instant::now();

    if prefer_mft && is_elevated() {
        if let Some(drive_letter) = is_ntfs_volume_root(target_path) {
            let last_emit = AtomicU64::new(0);
            let mft_res = scan_ntfs_mft_raw(drive_letter, cancel, |rec_count, bytes_read| {
                let elapsed = started.elapsed().as_millis() as u64;
                let prev = last_emit.load(Ordering::Relaxed);
                if elapsed >= prev + 60 {
                    last_emit.store(elapsed, Ordering::Relaxed);
                    on_progress(ScanProgressPayload {
                        files_scanned: rec_count,
                        dirs_scanned: 0,
                        bytes_scanned: bytes_read,
                        engine: "Raw NTFS $MFT".into(),
                        elapsed_ms: elapsed,
                        phase: "Streaming $MFT records".into(),
                    });
                }
            });

            match mft_res {
                Ok(records) => {
                    on_progress(ScanProgressPayload {
                        files_scanned: records.len() as u64,
                        dirs_scanned: 0,
                        bytes_scanned: 0,
                        engine: "Raw NTFS $MFT".into(),
                        elapsed_ms: started.elapsed().as_millis() as u64,
                        phase: "Assembling Arena tree".into(),
                    });
                    if let Ok(mut arena) = assemble_arena_from_mft(target_path, records, cancel) {
                        arena.finalize_tree();
                        arena.scan_duration_ms = started.elapsed().as_millis() as u64;
                        return Ok(arena);
                    }
                }
                Err(e) => {
                    if cancel.load(Ordering::Relaxed) {
                        return Err(e);
                    }
                    // Fall through seamlessly to parallel NtQueryDirectoryFile engine
                }
            }
        }
    }

    let mut arena = scan_parallel_nt_directory(target_path, cancel, &started, &on_progress)?;
    arena.finalize_tree();
    arena.scan_duration_ms = started.elapsed().as_millis() as u64;
    Ok(arena)
}

/// Assembles `DiskArena` from parsed raw NTFS `$MFT` records, handling hard links (multiple `$FILE_NAME` streams)
/// without double-counting physical clusters!
fn assemble_arena_from_mft(
    root_path: &Path,
    records: FxHashMap<u64, MftParsedRecord>,
    cancel: &AtomicBool,
) -> Result<DiskArena, String> {
    const NTFS_ROOT_RECORD: u64 = 5;
    if !records.contains_key(&NTFS_ROOT_RECORD) {
        return Err("NTFS root record (5) missing from $MFT".into());
    }

    let mut arena = DiskArena::with_root(
        root_path.to_path_buf(),
        records.len().saturating_add(64),
        "Raw NTFS $MFT (Elevated)",
    );

    // Map MFT directory record_id -> Arena node_id
    let mut dir_map: FxHashMap<u64, u32> =
        FxHashMap::with_capacity_and_hasher(records.len() / 6 + 32, Default::default());
    dir_map.insert(NTFS_ROOT_RECORD, 0);

    // First pre-allocate all directory ArenaNodes so parent links can connect in a single pass regardless of MFT order
    let mut dir_records: Vec<(u32, u64)> = Vec::new();
    for (&rec_id, rec) in &records {
        if rec_id == NTFS_ROOT_RECORD || !rec.is_dir {
            continue;
        }
        if let Some((parent_rec, name)) = pick_primary_mft_link(&rec.links) {
            if name == "." {
                continue;
            }
            let flags = mft_flags_to_arena(rec, false);
            let arena_id = arena.nodes.len() as u32;
            arena.nodes.push(ArenaNode {
                parent: NO_NODE,
                first_child: NO_NODE,
                next_sibling: NO_NODE,
                name: name.into_boxed_str(),
                logical_size: 0,
                allocated_size: 0,
                ads_bytes: rec.ads_allocated_bytes,
                file_count: 0,
                dir_count: 0,
                last_write_unix: rec.last_write_unix,
                flags,
            });
            dir_map.insert(rec_id, arena_id);
            dir_records.push((arena_id, parent_rec));
        }
    }

    // Connect directories to their parents (avoiding any corrupt MFT self/cycle loops)
    for (arena_id, parent_rec) in dir_records {
        let parent_arena_id = match dir_map.get(&parent_rec).copied() {
            Some(pid) if pid != arena_id => pid,
            _ => continue, // Orphaned/unlinked MFT directory record -> skip
        };
        // Cycle check up to 256 levels
        let mut cur = parent_arena_id;
        let mut is_cycle = false;
        for _ in 0..256 {
            if cur == NO_NODE || cur == 0 {
                break;
            }
            if cur == arena_id {
                is_cycle = true;
                break;
            }
            cur = arena.nodes[cur as usize].parent;
        }
        if is_cycle {
            continue;
        }
        arena.nodes[arena_id as usize].parent = parent_arena_id;
        arena.nodes[arena_id as usize].next_sibling =
            arena.nodes[parent_arena_id as usize].first_child;
        arena.nodes[parent_arena_id as usize].first_child = arena_id;
    }

    // Attach all files (and all non-DOS hard-link names of each file!)
    for (&rec_id, rec) in &records {
        if cancel.load(Ordering::Relaxed) {
            return Err("Scan cancelled".into());
        }
        if rec.is_dir || rec_id == NTFS_ROOT_RECORD {
            continue;
        }
        let non_dos_links = collect_distinct_mft_links(&rec.links);
        for (link_idx, (parent_rec, name)) in non_dos_links.into_iter().enumerate() {
            let Some(&parent_arena_id) = dir_map.get(&parent_rec) else {
                continue;
            };
            let is_hardlink_dup = link_idx > 0;
            let flags = mft_flags_to_arena(rec, is_hardlink_dup);
            arena.add_child(
                parent_arena_id,
                ArenaNode {
                    parent: parent_arena_id,
                    first_child: NO_NODE,
                    next_sibling: NO_NODE,
                    name: name.into_boxed_str(),
                    logical_size: rec.logical_size,
                    allocated_size: rec.allocated_size,
                    ads_bytes: if is_hardlink_dup {
                        0
                    } else {
                        rec.ads_allocated_bytes
                    },
                    file_count: 0,
                    dir_count: 0,
                    last_write_unix: rec.last_write_unix,
                    flags,
                },
            );
        }
    }

    Ok(arena)
}

fn pick_primary_mft_link(links: &[crate::win_nt::MftLinkName]) -> Option<(u64, String)> {
    // Prefer Namespace 1 (Win32) or 3 (Win32&DOS), then 0 (POSIX), lastly 2 (DOS-only)
    links
        .iter()
        .find(|l| l.namespace == 1 || l.namespace == 3)
        .or_else(|| links.iter().find(|l| l.namespace == 0))
        .or_else(|| links.first())
        .map(|l| (l.parent_record, l.name.clone()))
}

fn collect_distinct_mft_links(links: &[crate::win_nt::MftLinkName]) -> Vec<(u64, String)> {
    let has_non_dos = links.iter().any(|l| l.namespace != 2);
    let mut out: Vec<(u64, String)> = Vec::with_capacity(2);
    for l in links {
        if has_non_dos && l.namespace == 2 {
            continue; // Skip 8.3 DOS short alias of an existing Win32 link
        }
        if !out
            .iter()
            .any(|(p, n)| *p == l.parent_record && n.eq_ignore_ascii_case(&l.name))
        {
            out.push((l.parent_record, l.name.clone()));
        }
    }
    out
}

fn mft_flags_to_arena(rec: &MftParsedRecord, is_hardlink_dup: bool) -> u16 {
    let mut flags = 0u16;
    if rec.is_dir {
        flags |= FLAG_IS_DIR;
    }
    if (rec.attributes & FILE_ATTRIBUTE_HIDDEN) != 0 {
        flags |= FLAG_IS_HIDDEN;
    }
    if (rec.attributes & FILE_ATTRIBUTE_SYSTEM) != 0 {
        flags |= FLAG_IS_SYSTEM;
    }
    let is_reparse = (rec.attributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0;
    if is_reparse {
        flags |= FLAG_IS_REPARSE;
    }
    let cloud_tag = is_reparse && (rec.reparse_tag & 0xFFFF_0000) == 0x9000_0000;
    let recall = (rec.attributes
        & (FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS
            | FILE_ATTRIBUTE_RECALL_ON_OPEN
            | FILE_ATTRIBUTE_OFFLINE))
        != 0;
    if cloud_tag || recall {
        flags |= FLAG_IS_CLOUD;
    }
    if is_hardlink_dup {
        flags |= FLAG_IS_HARDLINK_DUP;
    }
    if rec.ads_count > 0 {
        flags |= FLAG_HAS_ADS;
    }
    flags
}

// ============================================================================
// Tier 2: Parallel Work-Stealing `NtQueryDirectoryFile` Scanner
// ============================================================================

struct ScannedDirResult {
    parent_arena_id: u32,
    entries: Vec<DirEntryRaw>,
    dir_path: PathBuf,
}

fn scan_parallel_nt_directory<F>(
    root_path: &Path,
    cancel: &AtomicBool,
    started: &Instant,
    on_progress: &F,
) -> Result<DiskArena, String>
where
    F: Fn(ScanProgressPayload) + Send + Sync,
{
    let engine_label = if is_elevated() {
        "Parallel NtQueryDirectoryFile (Elevated)"
    } else {
        "Parallel NtQueryDirectoryFile"
    };

    let num_workers = std::thread::available_parallelism()
        .map(|n| (n.get() * 2).clamp(4, 32))
        .unwrap_or(8);

    let queue: Arc<Mutex<Vec<(u32, PathBuf)>>> =
        Arc::new(Mutex::new(vec![(0u32, root_path.to_path_buf())]));
    let results_tx_rx = std::sync::mpsc::channel::<ScannedDirResult>();
    let tx = results_tx_rx.0;
    let rx = results_tx_rx.1;

    let active_jobs = Arc::new(AtomicUsize::new(1));
    let files_counter = Arc::new(AtomicU64::new(0));
    let dirs_counter = Arc::new(AtomicU64::new(1));
    let bytes_counter = Arc::new(AtomicU64::new(0));
    let last_emit_ms = Arc::new(AtomicU64::new(0));

    let vol_serial = get_volume_serial(root_path);
    let mut seen_file_ids: FxHashSet<u64> = FxHashSet::default();

    let mut arena = DiskArena::with_root(root_path.to_path_buf(), 65_536, engine_label);

    std::thread::scope(|scope| {
        for _ in 0..num_workers {
            let q = Arc::clone(&queue);
            let active = Arc::clone(&active_jobs);
            let worker_tx = tx.clone();
            let fc = Arc::clone(&files_counter);
            let dc = Arc::clone(&dirs_counter);
            let bc = Arc::clone(&bytes_counter);

            scope.spawn(move || {
                loop {
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    let task = {
                        let mut guard = q.lock().unwrap();
                        guard.pop()
                    };
                    if let Some((parent_id, dir_path)) = task {
                        if let Ok(entries) = query_directory_nt(&dir_path) {
                            let mut f_add = 0u64;
                            let mut d_add = 0u64;
                            let mut b_add = 0u64;
                            for e in &entries {
                                if e.is_dir() {
                                    d_add += 1;
                                } else {
                                    f_add += 1;
                                    b_add += e.allocated_size;
                                }
                            }
                            fc.fetch_add(f_add, Ordering::Relaxed);
                            dc.fetch_add(d_add, Ordering::Relaxed);
                            bc.fetch_add(b_add, Ordering::Relaxed);
                            let _ = worker_tx.send(ScannedDirResult {
                                parent_arena_id: parent_id,
                                entries,
                                dir_path,
                            });
                        } else {
                            active.fetch_sub(1, Ordering::AcqRel);
                        }
                    } else {
                        if active.load(Ordering::Acquire) == 0 {
                            break;
                        }
                        std::thread::sleep(Duration::from_micros(300));
                    }
                }
            });
        }
        drop(tx);

        // Main aggregator thread builds contiguous Arena nodes lock-free and feeds subdirs back into worker queue!
        while active_jobs.load(Ordering::Acquire) > 0 {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            match rx.recv_timeout(Duration::from_millis(25)) {
                Ok(batch) => {
                    let mut new_subdirs: Vec<(u32, PathBuf)> = Vec::new();

                    for entry in batch.entries {
                        let is_dir = entry.is_dir();
                        let is_reparse = entry.is_reparse_point();
                        let is_cloud = entry.is_cloud_placeholder();

                        let mut is_hardlink_dup = false;
                        if !is_dir && vol_serial != 0 && entry.file_id != 0 {
                            if !seen_file_ids.insert(entry.file_id) {
                                is_hardlink_dup = true;
                            }
                        }

                        let mut flags = 0u16;
                        if is_dir {
                            flags |= FLAG_IS_DIR;
                        }
                        if entry.is_hidden() {
                            flags |= FLAG_IS_HIDDEN;
                        }
                        if entry.is_system() {
                            flags |= FLAG_IS_SYSTEM;
                        }
                        if is_reparse {
                            flags |= FLAG_IS_REPARSE;
                        }
                        if is_cloud {
                            flags |= FLAG_IS_CLOUD;
                        }
                        if is_hardlink_dup {
                            flags |= FLAG_IS_HARDLINK_DUP;
                        }

                        let entry_name = entry.name;
                        let child_id = arena.add_child(
                            batch.parent_arena_id,
                            ArenaNode {
                                parent: batch.parent_arena_id,
                                first_child: NO_NODE,
                                next_sibling: NO_NODE,
                                name: entry_name.clone().into_boxed_str(),
                                logical_size: entry.logical_size,
                                allocated_size: entry.allocated_size,
                                ads_bytes: 0,
                                file_count: 0,
                                dir_count: 0,
                                last_write_unix: entry.last_write_unix,
                                flags,
                            },
                        );

                        // NEVER recurse into NTFS Junctions / Symlinks / MountPoints / Cloud Dir Stubs
                        if is_dir && !is_reparse {
                            new_subdirs.push((child_id, batch.dir_path.join(entry_name)));
                        }
                    }

                    if !new_subdirs.is_empty() {
                        active_jobs.fetch_add(new_subdirs.len(), Ordering::AcqRel);
                        let mut q = queue.lock().unwrap();
                        q.extend(new_subdirs);
                    }
                    active_jobs.fetch_sub(1, Ordering::AcqRel);

                    let elapsed = started.elapsed().as_millis() as u64;
                    let prev = last_emit_ms.load(Ordering::Relaxed);
                    if elapsed >= prev + 60 {
                        last_emit_ms.store(elapsed, Ordering::Relaxed);
                        on_progress(ScanProgressPayload {
                            files_scanned: files_counter.load(Ordering::Relaxed),
                            dirs_scanned: dirs_counter.load(Ordering::Relaxed),
                            bytes_scanned: bytes_counter.load(Ordering::Relaxed),
                            engine: engine_label.into(),
                            elapsed_ms: elapsed,
                            phase: batch.dir_path.to_string_lossy().into_owned(),
                        });
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
    });

    if cancel.load(Ordering::Relaxed) {
        return Err("Scan cancelled".into());
    }

    Ok(arena)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[link(name = "kernel32")]
    extern "system" {
        fn SetFileAttributesW(lpFileName: *const u16, dwFileAttributes: u32) -> i32;
    }

    #[test]
    fn live_ntfs_scan_persian_hidden_hardlink_junction_and_ads() {
        let base = std::env::temp_dir().join("diskforge_live_scan_تست_جامع");
        let _ = std::fs::remove_dir_all(&base);

        let dir_fa = base.join("پروژه_ارشد_۱۴۰۵");
        let dir_hidden = base.join(".کش_مخفی_سیستمی");
        std::fs::create_dir_all(&dir_fa).unwrap();
        std::fs::create_dir_all(&dir_hidden).unwrap();

        // 1. Non-resident 64 KB Persian file + Alternate Data Stream (:stream_مخفی)
        let main_file = dir_fa.join("گزارش_نهایی.pdf");
        std::fs::write(&main_file, vec![0xABu8; 65_536]).unwrap();
        let ads_path = format!("{}:stream_مخفی", main_file.to_string_lossy());
        let ads_ok = std::fs::write(&ads_path, vec![0xCDu8; 16_384]).is_ok();
        if ads_ok {
            let streams = crate::win_nt::list_alternate_data_streams(&main_file);
            assert!(
                streams.iter().any(|s| s.stream_name.contains("stream_مخفی") && s.size_bytes == 16_384),
                "Expected hidden NTFS ADS stream_مخفی (16384 B), got {:?}",
                streams
            );
        }

        // 2. NTFS Hard Link to the same 64 KB file (must NOT double-count physical allocated bytes!)
        let hardlink_file = dir_fa.join("کپی_لینک_سخت.pdf");
        std::fs::hard_link(&main_file, &hardlink_file).unwrap();

        // 3. Hidden + System file (32 KB)
        let sys_file = dir_hidden.join("سیستم_مخفی.dat");
        std::fs::write(&sys_file, vec![0xEFu8; 32_768]).unwrap();
        let wide_sys = crate::win_nt::to_extended_wide_null(&sys_file);
        unsafe {
            SetFileAttributesW(
                wide_sys.as_ptr(),
                FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_SYSTEM,
            );
        }

        // 4. NTFS Junction pointing BACK to `base` (cycle! Scanner must NOT infinite-loop or double-count)
        let junction_loop = dir_fa.join("حلقه_جانکشن");
        crate::ops::create_ntfs_junction(&junction_loop, &base).unwrap();

        let cancel = AtomicBool::new(false);
        let arena = run_hybrid_scan(&base, false, &cancel, |_| {}).unwrap();

        // Total files = 3 (main_file, hardlink_file, sys_file). Junction is NOT traversed!
        assert_eq!(arena.nodes[0].file_count, 3);
        // Logical size counts both file entries (64 KB + 64 KB + 32 KB = 160 KB)
        assert_eq!(arena.nodes[0].logical_size, 65_536 * 2 + 32_768);
        // Physical allocated size MUST deduplicate the hardlink (64 KB + 32 KB = 96 KB, allowing cluster slack < 128 KB)
        assert!(
            arena.nodes[0].allocated_size >= 98_304 && arena.nodes[0].allocated_size < 131_072,
            "Physical allocated_size should deduplicate hardlink (~96 KB), got {}",
            arena.nodes[0].allocated_size
        );

        // Verify hidden+system flags on سیستم_مخفی.dat
        let sys_id = arena.find_by_path(&sys_file).expect("Hidden Persian system file found");
        assert!(arena.nodes[sys_id as usize].is_hidden());
        assert!(arena.nodes[sys_id as usize].is_system());

        // Verify NTFS Junction is flagged as reparse point with 0 recursed children
        let junc_id = arena.find_by_path(&junction_loop).expect("Junction node found");
        assert!(arena.nodes[junc_id as usize].is_reparse());
        assert_eq!(arena.nodes[junc_id as usize].first_child, NO_NODE);
        assert_eq!(arena.nodes[junc_id as usize].allocated_size, 0);

        // Verify one of the two hardlinks is marked FLAG_IS_HARDLINK_DUP
        let id1 = arena.find_by_path(&main_file).unwrap();
        let id2 = arena.find_by_path(&hardlink_file).unwrap();
        assert!(
            arena.nodes[id1 as usize].is_hardlink_dup() ^ arena.nodes[id2 as usize].is_hardlink_dup(),
            "Exactly one of the two hardlink entries must be marked as hardlink duplicate"
        );

        // Cleanup: remove junction stub safely first so remove_dir_all doesn't complain
        crate::ops::delete_permanently_safe(&junction_loop).unwrap();
        unsafe {
            SetFileAttributesW(wide_sys.as_ptr(), 0x80);
        }
        let _ = std::fs::remove_dir_all(&base);
    }
}
