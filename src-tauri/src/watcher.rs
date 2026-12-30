use crate::arena::DiskArena;
use crate::ops::get_raw_attributes;
use crate::win_nt::{
    query_allocated_size_fast, to_extended_wide_null, CancelIoEx, CreateFileW, HandleGuard,
    ReadDirectoryChangesW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_LIST_DIRECTORY, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, HANDLE, INVALID_HANDLE_VALUE, OPEN_EXISTING,
};
use rustc_hash::FxHashMap;
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};

#[repr(C)]
struct FILE_NOTIFY_INFORMATION {
    next_entry_offset: u32,
    action: u32,
    file_name_length: u32,
    file_name: [u16; 1],
}

pub struct LiveWatcherHandle {
    stop: Arc<AtomicBool>,
    dir_handle_raw: usize,
    join: Option<std::thread::JoinHandle<()>>,
}

impl Drop for LiveWatcherHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

impl LiveWatcherHandle {
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if self.dir_handle_raw != 0 {
            unsafe {
                let _ = CancelIoEx(self.dir_handle_raw as HANDLE, null());
            }
        }
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

/// Starts a real-time background `ReadDirectoryChangesW` watcher on `root_path` that keeps
/// `DiskArena` sizes up to date as external apps download, modify, or delete files!
pub fn start_live_watcher(
    root_path: PathBuf,
    arena_lock: Arc<RwLock<Option<DiskArena>>>,
    app: AppHandle,
) -> Option<LiveWatcherHandle> {
    let wide = to_extended_wide_null(&root_path);
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            FILE_LIST_DIRECTORY,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        return None;
    }

    let handle_usize = handle as usize;
    let stop = Arc::new(AtomicBool::new(false));
    let stop_clone = Arc::clone(&stop);

    let join = std::thread::spawn(move || {
        let _guard = HandleGuard(handle_usize as HANDLE);
        let mut buf = vec![0u64; 8192]; // 64 KB aligned notification buffer
        let buf_bytes = (buf.len() * 8) as u32;

        // FILE_NOTIFY_CHANGE_FILE_NAME | DIR_NAME | SIZE | LAST_WRITE
        const NOTIFY_FILTER: u32 = 0x0000_0001 | 0x0000_0002 | 0x0000_0008 | 0x0000_0010;

        let mut pending: FxHashMap<PathBuf, u32> = FxHashMap::default();
        let mut last_flush = Instant::now();

        while !stop_clone.load(Ordering::Acquire) {
            let mut bytes_ret = 0u32;
            let ok = unsafe {
                ReadDirectoryChangesW(
                    handle_usize as HANDLE,
                    buf.as_mut_ptr().cast(),
                    buf_bytes,
                    1, // watch subtree
                    NOTIFY_FILTER,
                    &mut bytes_ret,
                    null_mut(),
                    null(),
                )
            };
            if stop_clone.load(Ordering::Acquire) || ok == 0 || bytes_ret == 0 {
                break;
            }

            let base = buf.as_ptr().cast::<u8>();
            let mut off = 0usize;
            loop {
                if off + 12 > bytes_ret as usize {
                    break;
                }
                let fni = unsafe { &*(base.add(off).cast::<FILE_NOTIFY_INFORMATION>()) };
                let u16_len = (fni.file_name_length as usize) / 2;
                if off + 12 + u16_len * 2 <= bytes_ret as usize && u16_len > 0 {
                    let name_ptr = unsafe { base.add(off + 12).cast::<u16>() };
                    let slice = unsafe { std::slice::from_raw_parts(name_ptr, u16_len) };
                    let rel = PathBuf::from(OsString::from_wide(slice));
                    pending.insert(rel, fni.action);
                }
                if fni.next_entry_offset == 0 {
                    break;
                }
                off += fni.next_entry_offset as usize;
            }

            if last_flush.elapsed() >= Duration::from_millis(450) && !pending.is_empty() {
                apply_live_changes(&root_path, &arena_lock, &mut pending);
                let _ = app.emit("arena-live-updated", ());
                last_flush = Instant::now();
            }
        }
    });

    Some(LiveWatcherHandle {
        stop,
        dir_handle_raw: handle_usize,
        join: Some(join),
    })
}

fn apply_live_changes(
    root_path: &Path,
    arena_lock: &Arc<RwLock<Option<DiskArena>>>,
    pending: &mut FxHashMap<PathBuf, u32>,
) {
    // Pre-stat files outside the arena write lock so UI reads never stall on disk I/O!
    enum DeltaOp {
        Removed(PathBuf),
        Upserted {
            rel: PathBuf,
            logical: u64,
            allocated: u64,
            is_dir: bool,
            is_hidden: bool,
            mtime_unix: i64,
        },
    }

    let mut ops = Vec::with_capacity(pending.len());
    for (rel, action) in pending.drain() {
        let full = root_path.join(&rel);
        // Action 2 = FILE_ACTION_REMOVED, Action 4 = FILE_ACTION_RENAMED_OLD_NAME
        if action == 2 || action == 4 || !full.exists() {
            ops.push(DeltaOp::Removed(full));
        } else if let Some(attrs) = get_raw_attributes(&full) {
            let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;
            let is_hidden = (attrs & FILE_ATTRIBUTE_HIDDEN) != 0;
            let (logical, mtime_unix) = std::fs::metadata(&full)
                .ok()
                .map(|m| {
                    let mt = m
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| d.as_secs() as i64)
                        .unwrap_or(0);
                    (if is_dir { 0 } else { m.len() }, mt)
                })
                .unwrap_or((0, 0));
            let allocated = if is_dir {
                0
            } else {
                query_allocated_size_fast(&full).unwrap_or(logical)
            };
            ops.push(DeltaOp::Upserted {
                rel,
                logical,
                allocated,
                is_dir,
                is_hidden,
                mtime_unix,
            });
        }
    }

    if let Ok(mut guard) = arena_lock.write() {
        if let Some(arena) = guard.as_mut() {
            for op in ops {
                match op {
                    DeltaOp::Removed(full) => {
                        if let Some(id) = arena.find_by_path(&full) {
                            arena.mark_deleted(id);
                        }
                    }
                    DeltaOp::Upserted {
                        rel,
                        logical,
                        allocated,
                        is_dir,
                        is_hidden,
                        mtime_unix,
                    } => {
                        arena.upsert_live_file(
                            &rel,
                            logical,
                            allocated,
                            is_dir,
                            is_hidden,
                            mtime_unix,
                        );
                    }
                }
            }
        }
    }
}
