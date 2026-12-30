pub mod arena;
pub mod insights;
pub mod locks;
pub mod ops;
pub mod scanner;
pub mod snapshot;
pub mod watcher;
pub mod win_nt;

use arena::{DiskArena, TreemapResponse, ViewFilter, ViewportResponse};
use insights::{
    find_duplicate_files, generate_insights, replace_duplicate_with_hardlink, DuplicateGroupDto,
    InsightsReportDto,
};
use locks::{inspect_locking_processes, terminate_locking_process, LockingProcessDto};
use ops::{
    compact_vhdx_disk, delete_permanently_safe, delete_to_recycle_bin, is_context_menu_installed,
    move_and_link_junction, move_item_safe, open_terminal_at, rename_item_safe, reveal_in_explorer,
    set_context_menu_enabled, ActionItemOutcome, BatchActionKind, BatchActionSummary,
};
use rustc_hash::FxHashSet;
use scanner::{normalize_scan_path, run_hybrid_scan};
use serde::Serialize;
use snapshot::{
    diff_arena_with_snapshot, list_saved_snapshots, save_snapshot, SavedSnapshotMeta,
    SnapshotDiffReport,
};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use tauri::{AppHandle, Emitter, State};
use watcher::{start_live_watcher, LiveWatcherHandle};
use win_nt::{
    enable_admin_privileges, is_elevated, list_alternate_data_streams, list_volumes,
    pick_folder_dialog, relaunch_as_admin, AdsStreamInfo, VolumeInfo,
};

pub struct AppState {
    pub arena: Arc<RwLock<Option<DiskArena>>>,
    pub expanded_ids: Mutex<FxHashSet<u32>>,
    pub cancel_flag: Arc<AtomicBool>,
    pub watcher: Mutex<Option<LiveWatcherHandle>>,
    pub startup_path: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SystemStatusDto {
    pub is_admin: bool,
    pub context_menu_enabled: bool,
    pub startup_path: Option<String>,
    pub volumes: Vec<VolumeInfo>,
}

#[derive(Debug, Clone, Serialize)]
pub struct NodeInspectorDto {
    pub id: u32,
    pub name: String,
    pub full_path: String,
    pub is_dir: bool,
    pub is_hidden: bool,
    pub is_system: bool,
    pub is_reparse: bool,
    pub is_cloud: bool,
    pub is_hardlink_dup: bool,
    pub allocated_size: u64,
    pub logical_size: u64,
    pub file_count: u64,
    pub dir_count: u64,
    pub last_write_unix: i64,
    pub ads_streams: Vec<AdsStreamInfo>,
}

#[tauri::command]
fn get_system_status(state: State<'_, AppState>) -> SystemStatusDto {
    SystemStatusDto {
        is_admin: is_elevated(),
        context_menu_enabled: is_context_menu_installed(),
        startup_path: state.startup_path.clone(),
        volumes: list_volumes(),
    }
}

#[tauri::command]
fn refresh_volumes() -> Vec<VolumeInfo> {
    list_volumes()
}

#[tauri::command]
fn elevate_app() -> Result<(), String> {
    relaunch_as_admin()
}

#[tauri::command]
fn toggle_explorer_context_menu(enabled: bool) -> Result<bool, String> {
    set_context_menu_enabled(enabled)
}

#[tauri::command]
async fn browse_folder(title: String) -> Option<String> {
    tauri::async_runtime::spawn_blocking(move || {
        pick_folder_dialog(&title).map(|p| p.to_string_lossy().into_owned())
    })
    .await
    .ok()
    .flatten()
}

#[tauri::command]
fn cancel_active_task(state: State<'_, AppState>) {
    state.cancel_flag.store(true, Ordering::Release);
}

#[tauri::command]
async fn start_scan(
    path: String,
    prefer_mft: bool,
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<ViewportResponse, String> {
    // Stop any previous watcher & reset cancellation flag
    if let Ok(mut w) = state.watcher.lock() {
        if let Some(mut handle) = w.take() {
            handle.stop();
        }
    }
    state.cancel_flag.store(false, Ordering::Release);

    let target = normalize_scan_path(&path);
    let cancel = Arc::clone(&state.cancel_flag);
    let app_for_progress = app.clone();

    let scanned_arena = tauri::async_runtime::spawn_blocking(move || {
        run_hybrid_scan(&target, prefer_mft, &cancel, |prog| {
            let _ = app_for_progress.emit("scan-progress", prog);
        })
    })
    .await
    .map_err(|e| format!("Scanner task panicked: {}", e))??;

    let root_path_for_watch = scanned_arena.root_path.clone();

    let mut initial_expanded = FxHashSet::default();
    initial_expanded.insert(0u32);

    let initial_viewport =
        scanned_arena.query_viewport(&initial_expanded, &ViewFilter::default(), 0, 100);

    {
        let mut exp_guard = state.expanded_ids.lock().unwrap();
        *exp_guard = initial_expanded;
    }
    {
        let mut arena_guard = state.arena.write().unwrap();
        *arena_guard = Some(scanned_arena);
    }

    // Start live filesystem delta watcher
    if let Some(wh) = start_live_watcher(root_path_for_watch, Arc::clone(&state.arena), app) {
        if let Ok(mut w) = state.watcher.lock() {
            *w = Some(wh);
        }
    }

    Ok(initial_viewport)
}

#[tauri::command]
fn get_tree_viewport(
    offset: usize,
    limit: usize,
    filter: ViewFilter,
    state: State<'_, AppState>,
) -> Result<ViewportResponse, String> {
    let arena_guard = state.arena.read().unwrap();
    let Some(arena) = arena_guard.as_ref() else {
        return Err("No scan loaded yet.".into());
    };
    let exp_guard = state.expanded_ids.lock().unwrap();
    Ok(arena.query_viewport(&exp_guard, &filter, offset, limit))
}

#[tauri::command]
fn set_node_expanded(
    node_id: u32,
    expanded: bool,
    expand_children_level: bool,
    state: State<'_, AppState>,
) -> Result<(), String> {
    let mut exp = state.expanded_ids.lock().unwrap();
    if expanded {
        exp.insert(node_id);
        if expand_children_level {
            if let Ok(ag) = state.arena.read() {
                if let Some(arena) = ag.as_ref() {
                    if (node_id as usize) < arena.nodes.len() {
                        let mut c = arena.nodes[node_id as usize].first_child;
                        while c != arena::NO_NODE {
                            if arena.nodes[c as usize].is_dir() {
                                exp.insert(c);
                            }
                            c = arena.nodes[c as usize].next_sibling;
                        }
                    }
                }
            }
        }
    } else {
        exp.remove(&node_id);
    }
    Ok(())
}

#[tauri::command]
fn reveal_node_in_tree(node_id: u32, state: State<'_, AppState>) -> Result<(), String> {
    let ag = state.arena.read().unwrap();
    let Some(arena) = ag.as_ref() else {
        return Err("No active scan.".into());
    };
    if (node_id as usize) >= arena.nodes.len() {
        return Err("Invalid node ID.".into());
    }
    let mut exp = state.expanded_ids.lock().unwrap();
    let mut anc = arena.nodes[node_id as usize].parent;
    while anc != arena::NO_NODE {
        exp.insert(anc);
        anc = arena.nodes[anc as usize].parent;
    }
    Ok(())
}

#[tauri::command]
fn collapse_all_nodes(state: State<'_, AppState>) {
    let mut exp = state.expanded_ids.lock().unwrap();
    exp.clear();
    exp.insert(0);
}

#[tauri::command]
fn get_treemap_data(
    zoom_root_id: u32,
    show_hidden: bool,
    state: State<'_, AppState>,
) -> Result<TreemapResponse, String> {
    let ag = state.arena.read().unwrap();
    let Some(arena) = ag.as_ref() else {
        return Err("No active scan.".into());
    };
    Ok(arena.build_treemap(zoom_root_id, show_hidden))
}

#[tauri::command]
async fn inspect_node(node_id: u32, state: State<'_, AppState>) -> Result<NodeInspectorDto, String> {
    let (
        name,
        full_path,
        is_dir,
        is_hidden,
        is_system,
        is_reparse,
        is_cloud,
        is_hardlink_dup,
        allocated_size,
        logical_size,
        file_count,
        dir_count,
        last_write_unix,
    ) = {
        let ag = state.arena.read().unwrap();
        let Some(arena) = ag.as_ref() else {
            return Err("No active scan.".into());
        };
        if (node_id as usize) >= arena.nodes.len() {
            return Err("Node out of range.".into());
        };
        let n = &arena.nodes[node_id as usize];
        (
            n.name.to_string(),
            arena.full_path(node_id),
            n.is_dir(),
            n.is_hidden(),
            n.is_system(),
            n.is_reparse(),
            n.is_cloud(),
            n.is_hardlink_dup(),
            n.allocated_size,
            n.logical_size,
            n.file_count,
            n.dir_count,
            n.last_write_unix,
        )
    };

    let path_for_ads = full_path.clone();
    let ads_streams =
        tauri::async_runtime::spawn_blocking(move || list_alternate_data_streams(&path_for_ads))
            .await
            .unwrap_or_default();

    Ok(NodeInspectorDto {
        id: node_id,
        name,
        full_path: full_path.to_string_lossy().into_owned(),
        is_dir,
        is_hidden,
        is_system,
        is_reparse,
        is_cloud,
        is_hardlink_dup,
        allocated_size,
        logical_size,
        file_count,
        dir_count,
        last_write_unix,
        ads_streams,
    })
}

#[tauri::command]
async fn execute_batch_action(
    node_ids: Vec<u32>,
    action: BatchActionKind,
    destination_dir: Option<String>,
    state: State<'_, AppState>,
) -> Result<BatchActionSummary, String> {
    // Resolve paths and sizes upfront; skip descendants if an ancestor is also in `node_ids`
    let items: Vec<(u32, PathBuf, u64)> = {
        let ag = state.arena.read().unwrap();
        let Some(arena) = ag.as_ref() else {
            return Err("No active scan.".into());
        };
        let selected_set: FxHashSet<u32> = node_ids.iter().copied().collect();
        let mut list = Vec::new();
        for &id in &node_ids {
            if id == 0 || (id as usize) >= arena.nodes.len() {
                continue;
            }
            if arena.nodes[id as usize].is_deleted() {
                continue;
            }
            let mut has_selected_anc = false;
            let mut anc = arena.nodes[id as usize].parent;
            while anc != arena::NO_NODE {
                if selected_set.contains(&anc) {
                    has_selected_anc = true;
                    break;
                }
                anc = arena.nodes[anc as usize].parent;
            }
            if !has_selected_anc {
                list.push((
                    id,
                    arena.full_path(id),
                    arena.nodes[id as usize].allocated_size,
                ));
            }
        }
        list
    };

    let dest_buf = destination_dir.map(|s| normalize_scan_path(&s));

    let outcomes_with_sizes = tauri::async_runtime::spawn_blocking(move || {
        let mut results = Vec::with_capacity(items.len());
        for (id, path, alloc_bytes) in items {
            let path_display = path.to_string_lossy().into_owned();
            let res: Result<(bool, String), String> = match action {
                BatchActionKind::Recycle => delete_to_recycle_bin(&path)
                    .map(|()| (false, "Moved to Windows Recycle Bin".into())),
                BatchActionKind::PermanentDelete => {
                    delete_permanently_safe(&path).map(|()| (false, "Permanently deleted".into()))
                }
                BatchActionKind::Move => match &dest_buf {
                    Some(dst) => move_item_safe(&path, dst)
                        .map(|new_p| (false, format!("Moved to {}", new_p.display()))),
                    None => Err("Destination folder is required for Move.".into()),
                },
                BatchActionKind::MoveAndLink => match &dest_buf {
                    Some(dst) => move_and_link_junction(&path, dst).map(|new_p| {
                        (
                            true,
                            format!("Moved to {} and linked via NTFS Junction", new_p.display()),
                        )
                    }),
                    None => Err("Destination folder is required for Move & Link.".into()),
                },
            };

            match res {
                Ok((is_junction, msg)) => results.push((
                    ActionItemOutcome {
                        node_id: id,
                        path: path_display,
                        success: true,
                        converted_to_junction: is_junction,
                        message: msg,
                    },
                    alloc_bytes,
                )),
                Err(err_msg) => results.push((
                    ActionItemOutcome {
                        node_id: id,
                        path: path_display,
                        success: false,
                        converted_to_junction: false,
                        message: err_msg,
                    },
                    0,
                )),
            }
        }
        results
    })
    .await
    .map_err(|e| format!("Batch operation worker failed: {}", e))?;

    // Propagate O(depth) size deltas in DiskArena immediately — zero rescan required!
    let mut succeeded = 0usize;
    let mut failed = 0usize;
    let mut bytes_reclaimed = 0u64;
    let mut outcomes = Vec::with_capacity(outcomes_with_sizes.len());

    {
        let mut ag = state.arena.write().unwrap();
        for (out, freed) in outcomes_with_sizes {
            if out.success {
                succeeded += 1;
                bytes_reclaimed = bytes_reclaimed.saturating_add(freed);
                if let Some(arena) = ag.as_mut() {
                    if out.converted_to_junction {
                        arena.mark_converted_to_junction(out.node_id);
                    } else {
                        arena.mark_deleted(out.node_id);
                    }
                }
            } else {
                failed += 1;
            }
            outcomes.push(out);
        }
    }

    Ok(BatchActionSummary {
        succeeded,
        failed,
        bytes_reclaimed,
        outcomes,
    })
}

#[tauri::command]
fn rename_node_item(
    node_id: u32,
    new_name: String,
    state: State<'_, AppState>,
) -> Result<String, String> {
    let path = {
        let ag = state.arena.read().unwrap();
        let Some(arena) = ag.as_ref() else {
            return Err("No active scan.".into());
        };
        if node_id == 0 || (node_id as usize) >= arena.nodes.len() {
            return Err("Cannot rename root or invalid node.".into());
        }
        arena.full_path(node_id)
    };

    let new_path = rename_item_safe(&path, &new_name)?;
    let final_name = new_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or(new_name);

    if let Ok(mut ag) = state.arena.write() {
        if let Some(arena) = ag.as_mut() {
            arena.rename_node(node_id, &final_name);
        }
    }
    Ok(new_path.to_string_lossy().into_owned())
}

#[tauri::command]
fn open_in_explorer(node_id: u32, state: State<'_, AppState>) -> Result<(), String> {
    let path = {
        let ag = state.arena.read().unwrap();
        let Some(arena) = ag.as_ref() else {
            return Err("No active scan.".into());
        };
        arena.full_path(node_id)
    };
    reveal_in_explorer(&path)
}

#[tauri::command]
fn open_in_terminal(node_id: u32, state: State<'_, AppState>) -> Result<(), String> {
    let path = {
        let ag = state.arena.read().unwrap();
        let Some(arena) = ag.as_ref() else {
            return Err("No active scan.".into());
        };
        arena.full_path(node_id)
    };
    open_terminal_at(&path)
}

#[tauri::command]
async fn check_file_locks(
    node_id: u32,
    state: State<'_, AppState>,
) -> Result<Vec<LockingProcessDto>, String> {
    let path = {
        let ag = state.arena.read().unwrap();
        let Some(arena) = ag.as_ref() else {
            return Err("No active scan.".into());
        };
        arena.full_path(node_id)
    };
    tauri::async_runtime::spawn_blocking(move || inspect_locking_processes(&path))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
fn kill_locking_process(pid: u32) -> Result<(), String> {
    terminate_locking_process(pid)
}

#[tauri::command]
async fn get_insights_report(
    cold_min_size_mb: u64,
    cold_min_days: u64,
    state: State<'_, AppState>,
) -> Result<InsightsReportDto, String> {
    let arena_clone = {
        let ag = state.arena.read().unwrap();
        ag.clone().ok_or_else(|| "No active scan.".to_string())?
    };
    tauri::async_runtime::spawn_blocking(move || {
        Ok(generate_insights(
            &arena_clone,
            cold_min_size_mb.saturating_mul(1024 * 1024),
            cold_min_days,
        ))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
async fn scan_duplicates(
    min_size_mb: u64,
    state: State<'_, AppState>,
) -> Result<Vec<DuplicateGroupDto>, String> {
    state.cancel_flag.store(false, Ordering::Release);
    let cancel = Arc::clone(&state.cancel_flag);
    let arena_clone = {
        let ag = state.arena.read().unwrap();
        ag.clone().ok_or_else(|| "No active scan.".to_string())?
    };
    tauri::async_runtime::spawn_blocking(move || {
        find_duplicate_files(
            &arena_clone,
            min_size_mb.saturating_mul(1024 * 1024),
            &cancel,
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
fn deduplicate_via_hardlink(
    keep_node_id: u32,
    dup_node_id: u32,
    state: State<'_, AppState>,
) -> Result<u64, String> {
    let (keep_path, dup_path, saved_bytes) = {
        let ag = state.arena.read().unwrap();
        let Some(arena) = ag.as_ref() else {
            return Err("No active scan.".into());
        };
        if (keep_node_id as usize) >= arena.nodes.len()
            || (dup_node_id as usize) >= arena.nodes.len()
        {
            return Err("Invalid node ID.".into());
        }
        (
            arena.full_path(keep_node_id),
            arena.full_path(dup_node_id),
            arena.nodes[dup_node_id as usize].allocated_size,
        )
    };

    replace_duplicate_with_hardlink(&keep_path, &dup_path)?;

    if let Ok(mut ag) = state.arena.write() {
        if let Some(arena) = ag.as_mut() {
            // Subtract duplicate's physical allocation from ancestors and mark node as shared hardlink
            let mut anc = arena.nodes[dup_node_id as usize].parent;
            while anc != arena::NO_NODE {
                arena.nodes[anc as usize].allocated_size =
                    arena.nodes[anc as usize].allocated_size.saturating_sub(saved_bytes);
                anc = arena.nodes[anc as usize].parent;
            }
            arena.nodes[dup_node_id as usize].flags |= arena::FLAG_IS_HARDLINK_DUP;
        }
    }
    Ok(saved_bytes)
}

#[tauri::command]
async fn compact_vhdx(node_id: u32, state: State<'_, AppState>) -> Result<u64, String> {
    let path = {
        let ag = state.arena.read().unwrap();
        let Some(arena) = ag.as_ref() else {
            return Err("No active scan.".into());
        };
        arena.full_path(node_id)
    };
    let saved = tauri::async_runtime::spawn_blocking(move || compact_vhdx_disk(&path))
        .await
        .map_err(|e| e.to_string())??;

    if saved > 0 {
        if let Ok(mut ag) = state.arena.write() {
            if let Some(arena) = ag.as_mut() {
                let mut cur = node_id;
                while cur != arena::NO_NODE {
                    arena.nodes[cur as usize].allocated_size =
                        arena.nodes[cur as usize].allocated_size.saturating_sub(saved);
                    cur = arena.nodes[cur as usize].parent;
                }
            }
        }
    }
    Ok(saved)
}

#[tauri::command]
fn create_disk_snapshot(
    label: Option<String>,
    state: State<'_, AppState>,
) -> Result<SavedSnapshotMeta, String> {
    let ag = state.arena.read().unwrap();
    let Some(arena) = ag.as_ref() else {
        return Err("No active scan to snapshot.".into());
    };
    save_snapshot(arena, label.as_deref())
}

#[tauri::command]
fn get_snapshots_list() -> Vec<SavedSnapshotMeta> {
    list_saved_snapshots()
}

#[tauri::command]
fn compare_with_snapshot(
    snapshot_path: String,
    state: State<'_, AppState>,
) -> Result<SnapshotDiffReport, String> {
    let ag = state.arena.read().unwrap();
    let Some(arena) = ag.as_ref() else {
        return Err("Scan the drive/folder first before comparing with a snapshot.".into());
    };
    diff_arena_with_snapshot(arena, &PathBuf::from(snapshot_path))
}

#[tauri::command]
fn delete_snapshot_file(snapshot_path: String) -> Result<(), String> {
    let p = PathBuf::from(&snapshot_path);
    if !snapshot_path.ends_with(".dfsnap.gz") {
        return Err("Refusing to delete non-snapshot file.".into());
    }
    std::fs::remove_file(p).map_err(|e| e.to_string())
}

pub fn run_app(startup_path: Option<String>) {
    enable_admin_privileges();

    let app_state = AppState {
        arena: Arc::new(RwLock::new(None)),
        expanded_ids: Mutex::new(FxHashSet::default()),
        cancel_flag: Arc::new(AtomicBool::new(false)),
        watcher: Mutex::new(None),
        startup_path,
    };

    tauri::Builder::default()
        .manage(app_state)
        .invoke_handler(tauri::generate_handler![
            get_system_status,
            refresh_volumes,
            elevate_app,
            toggle_explorer_context_menu,
            browse_folder,
            cancel_active_task,
            start_scan,
            get_tree_viewport,
            set_node_expanded,
            reveal_node_in_tree,
            collapse_all_nodes,
            get_treemap_data,
            inspect_node,
            execute_batch_action,
            rename_node_item,
            open_in_explorer,
            open_in_terminal,
            check_file_locks,
            kill_locking_process,
            get_insights_report,
            scan_duplicates,
            deduplicate_via_hardlink,
            compact_vhdx,
            create_disk_snapshot,
            get_snapshots_list,
            compare_with_snapshot,
            delete_snapshot_file,
        ])
        .run(tauri::generate_context!())
        .expect("Error running DiskForge Tauri application");
}
