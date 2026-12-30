use crate::win_nt::{
    query_directory_nt, to_extended_wide_null, to_wide_null, CoInitializeEx, CoUninitialize,
    CreateDirectoryW, CreateFileW, DeleteFileW, DeviceIoControl, GetFileAttributesW, GetLastError,
    HandleGuard, ILCreateFromPathW, ILFree, RegCloseKey, RegCreateKeyExW, RegDeleteTreeW,
    RegOpenKeyExW, RegSetValueExW, RemoveDirectoryW, SHOpenFolderAndSelectItems,
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FSCTL_SET_REPARSE_POINT, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
    IO_REPARSE_TAG_MOUNT_POINT, OPEN_EXISTING,
};
use serde::{Deserialize, Serialize};
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};

#[link(name = "kernel32", kind = "raw-dylib")]
extern "system" {
    fn CopyFileExW(
        lpExistingFileName: *const u16,
        lpNewFileName: *const u16,
        lpProgressRoutine: *const c_void,
        lpData: *const c_void,
        pbCancel: *mut i32,
        dwCopyFlags: u32,
    ) -> i32;
    fn SetFileAttributesW(lpFileName: *const u16, dwFileAttributes: u32) -> i32;
}

const HKEY_CURRENT_USER: HANDLE = (-2147483647i32 as isize) as HANDLE; // 0x80000001
const KEY_READ: u32 = 0x20019;
const KEY_WRITE: u32 = 0x20006;
const REG_SZ: u32 = 1;

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchActionKind {
    Recycle,
    PermanentDelete,
    Move,
    MoveAndLink,
}

#[derive(Debug, Clone, Serialize)]
pub struct ActionItemOutcome {
    pub node_id: u32,
    pub path: String,
    pub success: bool,
    pub converted_to_junction: bool,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct BatchActionSummary {
    pub succeeded: usize,
    pub failed: usize,
    pub bytes_reclaimed: u64,
    pub outcomes: Vec<ActionItemOutcome>,
}

/// Hard guardrails preventing accidental one-click destruction of Windows OS or drive roots.
pub fn validate_modifiable_path(path: &Path) -> Result<(), String> {
    let raw = path.to_string_lossy();
    let norm = raw
        .trim_start_matches("\\\\?\\")
        .trim_end_matches(['\\', '/'])
        .to_ascii_lowercase();

    if norm.len() <= 2 && norm.ends_with(':') {
        return Err(format!("Refusing to delete or move volume root '{}'.", raw));
    }

    const PROTECTED_EXACT: &[&str] = &[
        "c:\\windows",
        "c:\\windows\\system32",
        "c:\\windows\\syswow64",
        "c:\\windows\\winsxs",
        "c:\\program files",
        "c:\\program files (x86)",
        "c:\\programdata",
        "c:\\users",
        "c:\\$mft",
        "c:\\boot",
        "c:\\efi",
        "c:\\recovery",
        "c:\\pagefile.sys",
        "c:\\hiberfil.sys",
        "c:\\swapfile.sys",
    ];
    for &p in PROTECTED_EXACT {
        if norm == p {
            return Err(format!(
                "Protected critical Windows path cannot be modified: {}",
                path.display()
            ));
        }
    }

    if let Some(fname) = path.file_name().map(|s| s.to_string_lossy().to_ascii_lowercase()) {
        if matches!(
            fname.as_str(),
            "$mft" | "$logfile" | "$bitmap" | "$volume" | "system volume information" | "bootmgr"
        ) {
            return Err(format!(
                "Protected filesystem metadata cannot be modified: {}",
                path.display()
            ));
        }
    }

    Ok(())
}

/// Checks raw Win32 attributes without following symlinks/junctions.
pub fn get_raw_attributes(path: &Path) -> Option<u32> {
    let wide = to_extended_wide_null(path);
    let attrs = unsafe { GetFileAttributesW(wide.as_ptr()) };
    if attrs == 0xFFFF_FFFF {
        None
    } else {
        Some(attrs)
    }
}

/// Sends a file or directory safely to the Windows Recycle Bin.
/// If the target is an NTFS Junction or Directory Symlink, removes ONLY the reparse link stub
/// so target contents are never recycled/deleted!
pub fn delete_to_recycle_bin(path: &Path) -> Result<(), String> {
    validate_modifiable_path(path)?;
    let Some(attrs) = get_raw_attributes(path) else {
        return Err(format!("Path no longer exists: {}", path.display()));
    };
    let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;
    let is_reparse = (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0;

    if is_dir && is_reparse {
        return remove_reparse_dir_stub(path);
    }

    trash::delete(path).map_err(|e| format!("Recycle Bin failed for {}: {}", path.display(), e))
}

/// Permanently deletes a file or directory tree while strictly NEVER recursing into nested Junctions/Symlinks.
pub fn delete_permanently_safe(path: &Path) -> Result<(), String> {
    validate_modifiable_path(path)?;
    let Some(attrs) = get_raw_attributes(path) else {
        return Ok(());
    };
    let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;
    let is_reparse = (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0;

    if !is_dir {
        return delete_single_file_win32(path, attrs);
    }
    if is_reparse {
        return remove_reparse_dir_stub(path);
    }

    // Iterative post-order directory removal that treats nested reparse points as leaf stubs
    let mut dir_stack: Vec<(PathBuf, bool)> = vec![(path.to_path_buf(), false)];
    while let Some((cur_dir, children_visited)) = dir_stack.pop() {
        if children_visited {
            remove_empty_dir_win32(&cur_dir)?;
            continue;
        }
        dir_stack.push((cur_dir.clone(), true));
        let entries = query_directory_nt(&cur_dir)?;
        for entry in entries {
            let child_path = cur_dir.join(&entry.name);
            if entry.is_dir() {
                if entry.is_reparse_point() {
                    remove_reparse_dir_stub(&child_path)?;
                } else {
                    dir_stack.push((child_path, false));
                }
            } else {
                delete_single_file_win32(&child_path, entry.attributes)?;
            }
        }
    }
    Ok(())
}

fn clear_readonly_attr(wide: &[u16], attrs: u32) {
    if (attrs & FILE_ATTRIBUTE_READONLY) != 0 {
        unsafe {
            let _ = SetFileAttributesW(wide.as_ptr(), attrs & !FILE_ATTRIBUTE_READONLY);
        }
    }
}

fn delete_single_file_win32(path: &Path, attrs: u32) -> Result<(), String> {
    let wide = to_extended_wide_null(path);
    clear_readonly_attr(&wide, attrs);
    if unsafe { DeleteFileW(wide.as_ptr()) } == 0 {
        let err = unsafe { GetLastError() };
        return Err(format!(
            "Failed to delete file '{}' (Win32 error {}). Use 'Inspect Locks' if file is in use.",
            path.display(),
            err
        ));
    }
    Ok(())
}

fn remove_empty_dir_win32(path: &Path) -> Result<(), String> {
    let wide = to_extended_wide_null(path);
    if let Some(attrs) = get_raw_attributes(path) {
        clear_readonly_attr(&wide, attrs);
    }
    if unsafe { RemoveDirectoryW(wide.as_ptr()) } == 0 {
        let err = unsafe { GetLastError() };
        return Err(format!(
            "Failed to remove directory '{}' (Win32 error {}).",
            path.display(),
            err
        ));
    }
    Ok(())
}

fn remove_reparse_dir_stub(path: &Path) -> Result<(), String> {
    remove_empty_dir_win32(path)
}

/// Moves a file or directory to `dest_parent_dir/<item_name>`, handling both instant same-volume renames
/// and verified cross-volume (`C:\` -> `D:\`) transfers with Persian/Unicode long-path safety.
pub fn move_item_safe(src: &Path, dest_parent_dir: &Path) -> Result<PathBuf, String> {
    validate_modifiable_path(src)?;
    let Some(item_name) = src.file_name() else {
        return Err(format!("Source has no item name: {}", src.display()));
    };
    if !dest_parent_dir.is_dir() {
        return Err(format!(
            "Destination directory does not exist: {}",
            dest_parent_dir.display()
        ));
    }

    let dest_path = dest_parent_dir.join(item_name);
    if dest_path.exists() {
        return Err(format!(
            "Destination already exists: {}",
            dest_path.display()
        ));
    }

    // Prevent moving a folder inside itself!
    let src_norm = src.to_string_lossy().to_lowercase();
    let dst_norm = dest_path.to_string_lossy().to_lowercase();
    if dst_norm == src_norm || dst_norm.starts_with(&format!("{}\\", src_norm.trim_end_matches('\\'))) {
        return Err("Cannot move a directory inside itself.".into());
    }

    // Fast path: atomic same-volume rename
    if std::fs::rename(src, &dest_path).is_ok() {
        return Ok(dest_path);
    }

    // Cross-volume path: verified copy -> delete source
    let Some(attrs) = get_raw_attributes(src) else {
        return Err(format!("Source path not found: {}", src.display()));
    };
    let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;
    let is_reparse = (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0;
    if is_dir && is_reparse {
        return Err("Source is already a Junction/Reparse Point; cannot cross-volume move a raw stub.".into());
    }

    if !is_dir {
        copy_single_file_win32(src, &dest_path)?;
        if let Err(e) = delete_single_file_win32(src, attrs) {
            // Rollback copied destination file if source couldn't be removed (e.g. locked)
            let _ = std::fs::remove_file(&dest_path);
            return Err(e);
        }
        return Ok(dest_path);
    }

    copy_directory_tree_win32(src, &dest_path)?;
    delete_permanently_safe(src)?;
    Ok(dest_path)
}

fn copy_single_file_win32(src: &Path, dst: &Path) -> Result<(), String> {
    let wide_src = to_extended_wide_null(src);
    let wide_dst = to_extended_wide_null(dst);
    let mut cancel = 0i32;
    const COPY_FILE_FAIL_IF_EXISTS: u32 = 0x0000_0001;
    let ok = unsafe {
        CopyFileExW(
            wide_src.as_ptr(),
            wide_dst.as_ptr(),
            null(),
            null(),
            &mut cancel,
            COPY_FILE_FAIL_IF_EXISTS,
        )
    };
    if ok == 0 {
        let err = unsafe { GetLastError() };
        let _ = unsafe { DeleteFileW(wide_dst.as_ptr()) };
        return Err(format!(
            "Failed copying '{}' -> '{}' (Win32 error {})",
            src.display(),
            dst.display(),
            err
        ));
    }
    Ok(())
}

fn copy_directory_tree_win32(src_root: &Path, dst_root: &Path) -> Result<(), String> {
    let mut stack: Vec<(PathBuf, PathBuf)> = vec![(src_root.to_path_buf(), dst_root.to_path_buf())];
    while let Some((s_dir, d_dir)) = stack.pop() {
        let wide_d = to_extended_wide_null(&d_dir);
        if unsafe { CreateDirectoryW(wide_d.as_ptr(), null()) } == 0 {
            let err = unsafe { GetLastError() };
            if err != 183 {
                // 183 = ERROR_ALREADY_EXISTS
                return Err(format!(
                    "Failed creating destination folder '{}' (Win32 error {})",
                    d_dir.display(),
                    err
                ));
            }
        }
        if let Some(s_attrs) = get_raw_attributes(&s_dir) {
            let keep = s_attrs & (FILE_ATTRIBUTE_DIRECTORY | 0x0000_0002 | 0x0000_0004);
            unsafe {
                let _ = SetFileAttributesW(wide_d.as_ptr(), keep);
            }
        }

        let entries = query_directory_nt(&s_dir)?;
        for entry in entries {
            let s_child = s_dir.join(&entry.name);
            let d_child = d_dir.join(&entry.name);
            if entry.is_dir() {
                if entry.is_reparse_point() {
                    continue; // Do not duplicate junction target contents
                }
                stack.push((s_child, d_child));
            } else {
                copy_single_file_win32(&s_child, &d_child)?;
            }
        }
    }
    Ok(())
}

/// Transactional "Move & Link" (Transparent Offload):
/// 1. Moves `src_dir` (e.g. `C:\Users\Amir\.cache\huggingface` or a 60 GB game folder) to `dest_parent_dir\<name>`.
/// 2. Creates an NTFS Directory Junction (`IO_REPARSE_TAG_MOUNT_POINT`) at the original `src_dir` pointing to the new location.
/// 3. Automatically rolls back if Junction creation fails so applications never see a missing path!
pub fn move_and_link_junction(src_dir: &Path, dest_parent_dir: &Path) -> Result<PathBuf, String> {
    let Some(attrs) = get_raw_attributes(src_dir) else {
        return Err(format!("Directory does not exist: {}", src_dir.display()));
    };
    if (attrs & FILE_ATTRIBUTE_DIRECTORY) == 0 {
        return Err("'Move & Link' requires a directory (NTFS Directory Junction).".into());
    }
    if (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
        return Err("Directory is already a Junction or Symlink.".into());
    }

    let moved_target = move_item_safe(src_dir, dest_parent_dir)?;

    if let Err(link_err) = create_ntfs_junction(src_dir, &moved_target) {
        // Automatic rollback: restore moved folder back to original parent
        if let Some(orig_parent) = src_dir.parent() {
            let _ = move_item_safe(&moved_target, orig_parent);
        }
        return Err(format!(
            "Junction creation failed (rolled back move safely): {}",
            link_err
        ));
    }

    Ok(moved_target)
}

/// Creates a native NTFS Directory Junction (`IO_REPARSE_TAG_MOUNT_POINT`) via `FSCTL_SET_REPARSE_POINT`.
/// 100% Unicode & Persian safe; requires NO Administrator UAC privileges on NTFS!
pub fn create_ntfs_junction(link_dir: &Path, target_dir: &Path) -> Result<(), String> {
    let wide_link = to_extended_wide_null(link_dir);
    if unsafe { CreateDirectoryW(wide_link.as_ptr(), null()) } == 0 {
        let err = unsafe { GetLastError() };
        return Err(format!(
            "CreateDirectoryW for junction stub '{}' failed (Win32 error {})",
            link_dir.display(),
            err
        ));
    }

    let handle = unsafe {
        CreateFileW(
            wide_link.as_ptr(),
            GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        let err = unsafe { GetLastError() };
        let _ = unsafe { RemoveDirectoryW(wide_link.as_ptr()) };
        return Err(format!(
            "Cannot open junction stub for writing (Win32 error {})",
            err
        ));
    }
    let _guard = HandleGuard(handle);

    let clean_target = target_dir
        .to_string_lossy()
        .trim_start_matches("\\\\?\\")
        .replace('/', "\\");
    let subst_str = format!("\\??\\{}", clean_target);
    let subst_u16: Vec<u16> = std::ffi::OsStr::new(&subst_str).encode_wide().collect();
    let print_u16: Vec<u16> = std::ffi::OsStr::new(&clean_target).encode_wide().collect();

    let subst_byte_len = (subst_u16.len() * 2) as u16;
    let print_byte_len = (print_u16.len() * 2) as u16;
    let subst_off: u16 = 0;
    let print_off: u16 = subst_byte_len + 2; // +2 for null wchar

    // MOUNT_POINT_REPARSE_BUFFER layout:
    // 0..4: ReparseTag (u32)
    // 4..6: ReparseDataLength (u16) = 8 + PathBuffer bytes
    // 6..8: Reserved (u16 = 0)
    // 8..10: SubstituteNameOffset (u16)
    // 10..12: SubstituteNameLength (u16)
    // 12..14: PrintNameOffset (u16)
    // 14..16: PrintNameLength (u16)
    // 16..: PathBuffer (SubstituteName + \0 + PrintName + \0)
    let path_buf_bytes = (subst_byte_len as usize) + 2 + (print_byte_len as usize) + 2;
    let reparse_data_len = (8 + path_buf_bytes) as u16;
    let total_len = 8 + (reparse_data_len as usize);

    let mut buf = vec![0u8; total_len];
    buf[0..4].copy_from_slice(&IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes());
    buf[4..6].copy_from_slice(&reparse_data_len.to_le_bytes());
    buf[6..8].copy_from_slice(&0u16.to_le_bytes());
    buf[8..10].copy_from_slice(&subst_off.to_le_bytes());
    buf[10..12].copy_from_slice(&subst_byte_len.to_le_bytes());
    buf[12..14].copy_from_slice(&print_off.to_le_bytes());
    buf[14..16].copy_from_slice(&print_byte_len.to_le_bytes());

    let mut cursor = 16usize;
    for &ch in &subst_u16 {
        buf[cursor..cursor + 2].copy_from_slice(&ch.to_le_bytes());
        cursor += 2;
    }
    cursor += 2; // null terminator
    for &ch in &print_u16 {
        buf[cursor..cursor + 2].copy_from_slice(&ch.to_le_bytes());
        cursor += 2;
    }

    let mut bytes_ret = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            handle,
            FSCTL_SET_REPARSE_POINT,
            buf.as_ptr().cast(),
            total_len as u32,
            null_mut(),
            0,
            &mut bytes_ret,
            null_mut(),
        )
    };
    if ok == 0 {
        let err = unsafe { GetLastError() };
        drop(_guard);
        let _ = unsafe { RemoveDirectoryW(wide_link.as_ptr()) };
        return Err(format!(
            "FSCTL_SET_REPARSE_POINT failed (Win32 error {}). Source drive must be NTFS.",
            err
        ));
    }

    Ok(())
}

pub fn rename_item_safe(path: &Path, new_name: &str) -> Result<PathBuf, String> {
    validate_modifiable_path(path)?;
    let trimmed = new_name.trim();
    if trimmed.is_empty()
        || trimmed.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|'])
    {
        return Err("Invalid Windows filename.".into());
    }
    let Some(parent) = path.parent() else {
        return Err("Cannot rename volume root.".into());
    };
    let dest = parent.join(trimmed);
    if dest.exists() {
        return Err(format!("'{}' already exists in this folder.", trimmed));
    }
    std::fs::rename(path, &dest).map_err(|e| format!("Rename failed: {}", e))?;
    Ok(dest)
}

/// Opens Windows Explorer and highlights the exact file/folder (100% Persian UTF-16 safe via `SHOpenFolderAndSelectItems`).
pub fn reveal_in_explorer(path: &Path) -> Result<(), String> {
    let clean = path.to_string_lossy().trim_start_matches("\\\\?\\").replace('/', "\\");
    let wide = to_wide_null(&clean);
    unsafe {
        let hr_init = CoInitializeEx(null(), 0x2);
        let pidl = ILCreateFromPathW(wide.as_ptr());
        if pidl.is_null() {
            if hr_init >= 0 {
                CoUninitialize();
            }
            return Err(format!("Path not found in Explorer: {}", clean));
        }
        let hr = SHOpenFolderAndSelectItems(pidl, 0, null(), 0);
        ILFree(pidl);
        if hr_init >= 0 {
            CoUninitialize();
        }
        if hr < 0 {
            return Err(format!("SHOpenFolderAndSelectItems failed (HRESULT {:#x})", hr));
        }
    }
    Ok(())
}

pub fn open_terminal_at(path: &Path) -> Result<(), String> {
    let dir = if path.is_dir() {
        path
    } else {
        path.parent().unwrap_or(path)
    };
    let clean = dir.to_string_lossy().trim_start_matches("\\\\?\\").to_string();
    // Try Windows Terminal (`wt.exe -d <dir>`) first, fall back to PowerShell
    if std::process::Command::new("wt.exe")
        .args(["-d", &clean])
        .spawn()
        .is_ok()
    {
        return Ok(());
    }
    std::process::Command::new("powershell.exe")
        .current_dir(&clean)
        .spawn()
        .map_err(|e| format!("Failed to launch terminal: {}", e))?;
    Ok(())
}

// ============================================================================
// Windows Explorer Right-Click Context Menu (`HKCU\Software\Classes\Directory\shell\DiskForge`)
// ============================================================================

const CTX_KEY_DIR: &str = "Software\\Classes\\Directory\\shell\\DiskForge";
const CTX_KEY_BG: &str = "Software\\Classes\\Directory\\Background\\shell\\DiskForge";
const CTX_KEY_DRIVE: &str = "Software\\Classes\\Drive\\shell\\DiskForge";

pub fn is_context_menu_installed() -> bool {
    let wide = to_wide_null(CTX_KEY_DIR);
    let mut hkey: HANDLE = null_mut();
    unsafe {
        let rc = RegOpenKeyExW(HKEY_CURRENT_USER, wide.as_ptr(), 0, KEY_READ, &mut hkey);
        if rc == 0 && !hkey.is_null() {
            RegCloseKey(hkey);
            true
        } else {
            false
        }
    }
}

pub fn set_context_menu_enabled(enabled: bool) -> Result<bool, String> {
    if !enabled {
        for k in [CTX_KEY_DIR, CTX_KEY_BG, CTX_KEY_DRIVE] {
            let wide = to_wide_null(k);
            unsafe {
                let _ = RegDeleteTreeW(HKEY_CURRENT_USER, wide.as_ptr());
            }
        }
        return Ok(false);
    }

    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe_str = exe.to_string_lossy();
    let entries = [
        (CTX_KEY_DIR, format!("\"{}\" \"%V\"", exe_str)),
        (CTX_KEY_BG, format!("\"{}\" \"%V\"", exe_str)),
        (CTX_KEY_DRIVE, format!("\"{}\" \"%1\"", exe_str)),
    ];

    for (base_key, cmd_str) in entries {
        write_reg_sz(base_key, "", "Analyze Disk Space with DiskForge")?;
        write_reg_sz(base_key, "Icon", &format!("\"{}\",0", exe_str))?;
        let cmd_key = format!("{}\\command", base_key);
        write_reg_sz(&cmd_key, "", &cmd_str)?;
    }

    Ok(true)
}

fn write_reg_sz(subkey: &str, value_name: &str, data: &str) -> Result<(), String> {
    let wide_key = to_wide_null(subkey);
    let wide_val = to_wide_null(value_name);
    let wide_data = to_wide_null(data);
    let mut hkey: HANDLE = null_mut();
    let mut disp = 0u32;
    unsafe {
        let rc = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            wide_key.as_ptr(),
            0,
            null(),
            0,
            KEY_WRITE,
            null(),
            &mut hkey,
            &mut disp,
        );
        if rc != 0 {
            return Err(format!("RegCreateKeyExW failed with code {}", rc));
        }
        let rc_set = RegSetValueExW(
            hkey,
            if value_name.is_empty() {
                null()
            } else {
                wide_val.as_ptr()
            },
            0,
            REG_SZ,
            wide_data.as_ptr().cast(),
            (wide_data.len() * 2) as u32,
        );
        RegCloseKey(hkey);
        if rc_set != 0 {
            return Err(format!("RegSetValueExW failed with code {}", rc_set));
        }
    }
    Ok(())
}

/// Compacts a bloated WSL2 / Docker `.vhdx` virtual disk using `diskpart` (requires Admin).
pub fn compact_vhdx_disk(vhdx_path: &Path) -> Result<u64, String> {
    if !crate::win_nt::is_elevated() {
        return Err("Compacting a .vhdx virtual disk requires Administrator privileges (click 'Relaunch as Admin' in toolbar).".into());
    }
    let ext_ok = vhdx_path
        .extension()
        .map(|e| e.to_string_lossy().eq_ignore_ascii_case("vhdx"))
        .unwrap_or(false);
    if !ext_ok || !vhdx_path.is_file() {
        return Err("Selected file is not a valid .vhdx virtual disk.".into());
    }
    let before = crate::win_nt::query_allocated_size_fast(vhdx_path).unwrap_or(0);
    // Shut down WSL briefly if it's a WSL ext4.vhdx so the file isn't locked
    let _ = std::process::Command::new("wsl.exe").arg("--shutdown").output();

    let clean_path = vhdx_path
        .to_string_lossy()
        .trim_start_matches("\\\\?\\")
        .replace('"', "");
    let script = format!(
        "select vdisk file=\"{}\"\r\nattach vdisk readonly\r\ncompact vdisk\r\ndetach vdisk\r\nexit\r\n",
        clean_path
    );
    let tmp_script = std::env::temp_dir().join("diskforge_compact_vhdx.txt");
    std::fs::write(&tmp_script, script).map_err(|e| e.to_string())?;
    let output = std::process::Command::new("diskpart.exe")
        .arg("/s")
        .arg(&tmp_script)
        .output()
        .map_err(|e| format!("Failed to invoke diskpart.exe: {}", e));
    let _ = std::fs::remove_file(&tmp_script);

    let out = output?;
    if !out.status.success() {
        return Err(format!(
            "diskpart compact failed: {}",
            String::from_utf8_lossy(&out.stdout)
        ));
    }
    let after = crate::win_nt::query_allocated_size_fast(vhdx_path).unwrap_or(before);
    Ok(before.saturating_sub(after))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guardrails_block_windows_critical_paths() {
        assert!(validate_modifiable_path(Path::new("C:\\")).is_err());
        assert!(validate_modifiable_path(Path::new("C:\\Windows")).is_err());
        assert!(validate_modifiable_path(Path::new("c:\\windows\\System32")).is_err());
        assert!(validate_modifiable_path(Path::new("C:\\Program Files")).is_err());
        assert!(validate_modifiable_path(Path::new("C:\\pagefile.sys")).is_err());
        assert!(validate_modifiable_path(Path::new("D:\\پوشه تست\\فایل.txt")).is_ok());
    }

    #[test]
    fn ntfs_junction_persian_create_and_safe_remove() {
        let base = std::env::temp_dir().join("diskforge_test_پشتیبانی_فارسی");
        let _ = std::fs::remove_dir_all(&base);
        let src_dir = base.join("پوشه_اصلی");
        let dst_parent = base.join("مقصد_آرشیو");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&dst_parent).unwrap();
        let sample_file = src_dir.join("گزارش.txt");
        std::fs::write(&sample_file, "سلام دنیا").unwrap();

        let moved = move_and_link_junction(&src_dir, &dst_parent).unwrap();
        assert!(moved.join("گزارش.txt").is_file());
        // Original path now resolves seamlessly via NTFS Junction!
        assert_eq!(std::fs::read_to_string(src_dir.join("گزارش.txt")).unwrap(), "سلام دنیا");
        // Verify raw attributes show Reparse Point
        let attrs = get_raw_attributes(&src_dir).unwrap();
        assert_ne!(attrs & FILE_ATTRIBUTE_REPARSE_POINT, 0);

        // Safely deleting the junction stub MUST NOT delete target contents!
        delete_permanently_safe(&src_dir).unwrap();
        assert!(!src_dir.exists());
        assert_eq!(std::fs::read_to_string(moved.join("گزارش.txt")).unwrap(), "سلام دنیا");

        let _ = std::fs::remove_dir_all(&base);
    }
}
