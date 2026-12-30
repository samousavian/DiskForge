#![allow(non_snake_case, non_camel_case_types, clippy::upper_case_acronyms)]

use rayon::prelude::*;
use rustc_hash::FxHashMap;
use serde::Serialize;
use std::ffi::{c_void, OsStr, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::LazyLock;

pub type HANDLE = *mut c_void;
pub type BOOL = i32;

pub const INVALID_HANDLE_VALUE: HANDLE = (-1isize) as HANDLE;

pub const GENERIC_READ: u32 = 0x8000_0000;
pub const GENERIC_WRITE: u32 = 0x4000_0000;
pub const FILE_LIST_DIRECTORY: u32 = 0x0000_0001;

pub const FILE_SHARE_READ: u32 = 0x0000_0001;
pub const FILE_SHARE_WRITE: u32 = 0x0000_0002;
pub const FILE_SHARE_DELETE: u32 = 0x0000_0004;

pub const OPEN_EXISTING: u32 = 3;

pub const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
pub const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

pub const FILE_ATTRIBUTE_READONLY: u32 = 0x0000_0001;
pub const FILE_ATTRIBUTE_HIDDEN: u32 = 0x0000_0002;
pub const FILE_ATTRIBUTE_SYSTEM: u32 = 0x0000_0004;
pub const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x0000_0010;
pub const FILE_ATTRIBUTE_SPARSE_FILE: u32 = 0x0000_0200;
pub const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
pub const FILE_ATTRIBUTE_COMPRESSED: u32 = 0x0000_0800;
pub const FILE_ATTRIBUTE_OFFLINE: u32 = 0x0000_1000;
pub const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x0004_0000;
pub const FILE_ATTRIBUTE_PINNED: u32 = 0x0008_0000;
pub const FILE_ATTRIBUTE_UNPINNED: u32 = 0x0010_0000;
pub const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;

pub const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
pub const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;

pub const FSCTL_GET_NTFS_VOLUME_DATA: u32 = 0x0009_0064;
pub const FSCTL_SET_REPARSE_POINT: u32 = 0x0009_00A4;

const FILE_ID_BOTH_DIRECTORY_INFORMATION_CLASS: u32 = 37;
const STATUS_NO_MORE_FILES: i32 = 0x8000_0006u32 as i32;
const STATUS_BUFFER_OVERFLOW: i32 = 0x8000_0005u32 as i32;

const TOKEN_ADJUST_PRIVILEGES: u32 = 0x0020;
const TOKEN_QUERY: u32 = 0x0008;
const TOKEN_ELEVATION_CLASS: u32 = 20;
const SE_PRIVILEGE_ENABLED: u32 = 0x0000_0002;

#[repr(C)]
pub struct IO_STATUS_BLOCK {
    pub status_or_pointer: usize,
    pub information: usize,
}

#[repr(C)]
pub struct FileIdBothDirInformation {
    pub next_entry_offset: u32,
    pub file_index: u32,
    pub creation_time: i64,
    pub last_access_time: i64,
    pub last_write_time: i64,
    pub change_time: i64,
    pub end_of_file: i64,
    pub allocation_size: i64,
    pub file_attributes: u32,
    pub file_name_length: u32,
    pub ea_size: u32,
    pub short_name_length: i8,
    pub short_name: [u16; 12],
    pub file_id: i64,
    pub file_name: [u16; 1],
}

const _: () = assert!(std::mem::offset_of!(FileIdBothDirInformation, file_name) == 104);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct NtfsVolumeDataBuffer {
    pub volume_serial_number: i64,
    pub number_sectors: i64,
    pub total_clusters: i64,
    pub free_clusters: i64,
    pub total_reserved: i64,
    pub bytes_per_sector: u32,
    pub bytes_per_cluster: u32,
    pub bytes_per_file_record_segment: u32,
    pub clusters_per_file_record_segment: u32,
    pub mft_valid_data_length: i64,
    pub mft_start_lcn: i64,
    pub mft_2_start_lcn: i64,
    pub mft_zone_start: i64,
    pub mft_zone_end: i64,
}

#[repr(C)]
struct LUID {
    low_part: u32,
    high_part: i32,
}

#[repr(C)]
struct LUID_AND_ATTRIBUTES {
    luid: LUID,
    attributes: u32,
}

#[repr(C)]
struct TOKEN_PRIVILEGES {
    privilege_count: u32,
    privileges: [LUID_AND_ATTRIBUTES; 1],
}

#[repr(C)]
struct TOKEN_ELEVATION {
    token_is_elevated: u32,
}

#[repr(C)]
pub struct WIN32_FIND_STREAM_DATA {
    pub stream_size: i64,
    pub c_stream_name: [u16; 296],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct GUID {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

#[repr(C)]
pub struct SHELLEXECUTEINFOW {
    pub cb_size: u32,
    pub f_mask: u32,
    pub hwnd: HANDLE,
    pub lp_verb: *const u16,
    pub lp_file: *const u16,
    pub lp_parameters: *const u16,
    pub lp_directory: *const u16,
    pub n_show: i32,
    pub h_inst_app: HANDLE,
    pub lp_id_list: *mut c_void,
    pub lp_class: *const u16,
    pub hkey_class: HANDLE,
    pub dw_hot_key: u32,
    pub h_icon_or_monitor: HANDLE,
    pub h_process: HANDLE,
}

#[link(name = "kernel32", kind = "raw-dylib")]
extern "system" {
    pub fn CreateFileW(
        lpFileName: *const u16,
        dwDesiredAccess: u32,
        dwShareMode: u32,
        lpSecurityAttributes: *const c_void,
        dwCreationDisposition: u32,
        dwFlagsAndAttributes: u32,
        hTemplateFile: HANDLE,
    ) -> HANDLE;
    pub fn CloseHandle(hObject: HANDLE) -> BOOL;
    pub fn GetLastError() -> u32;
    pub fn ReadFile(
        hFile: HANDLE,
        lpBuffer: *mut c_void,
        nNumberOfBytesToRead: u32,
        lpNumberOfBytesRead: *mut u32,
        lpOverlapped: *mut c_void,
    ) -> BOOL;
    pub fn SetFilePointerEx(
        hFile: HANDLE,
        liDistanceToMove: i64,
        lpNewFilePointer: *mut i64,
        dwMoveMethod: u32,
    ) -> BOOL;
    pub fn DeviceIoControl(
        hDevice: HANDLE,
        dwIoControlCode: u32,
        lpInBuffer: *const c_void,
        nInBufferSize: u32,
        lpOutBuffer: *mut c_void,
        nOutBufferSize: u32,
        lpBytesReturned: *mut u32,
        lpOverlapped: *mut c_void,
    ) -> BOOL;
    pub fn GetLogicalDriveStringsW(nBufferLength: u32, lpBuffer: *mut u16) -> u32;
    pub fn GetDiskFreeSpaceExW(
        lpDirectoryName: *const u16,
        lpFreeBytesAvailableToCaller: *mut u64,
        lpTotalNumberOfBytes: *mut u64,
        lpTotalNumberOfFreeBytes: *mut u64,
    ) -> BOOL;
    pub fn GetVolumeInformationW(
        lpRootPathName: *const u16,
        lpVolumeNameBuffer: *mut u16,
        nVolumeNameSize: u32,
        lpVolumeSerialNumber: *mut u32,
        lpMaximumComponentLength: *mut u32,
        lpFileSystemFlags: *mut u32,
        lpFileSystemNameBuffer: *mut u16,
        nFileSystemNameSize: u32,
    ) -> BOOL;
    pub fn GetDriveTypeW(lpRootPathName: *const u16) -> u32;
    pub fn GetFileAttributesW(lpFileName: *const u16) -> u32;
    pub fn GetCompressedFileSizeW(lpFileName: *const u16, lpFileSizeHigh: *mut u32) -> u32;
    pub fn CreateDirectoryW(lpPathName: *const u16, lpSecurityAttributes: *const c_void) -> BOOL;
    pub fn RemoveDirectoryW(lpPathName: *const u16) -> BOOL;
    pub fn DeleteFileW(lpFileName: *const u16) -> BOOL;
    pub fn CreateHardLinkW(
        lpFileName: *const u16,
        lpExistingFileName: *const u16,
        lpSecurityAttributes: *const c_void,
    ) -> BOOL;
    pub fn FindFirstStreamW(
        lpFileName: *const u16,
        InfoLevel: u32,
        lpFindStreamData: *mut WIN32_FIND_STREAM_DATA,
        dwFlags: u32,
    ) -> HANDLE;
    pub fn FindNextStreamW(hFindStream: HANDLE, lpFindStreamData: *mut WIN32_FIND_STREAM_DATA) -> BOOL;
    pub fn FindClose(hFindFile: HANDLE) -> BOOL;
    pub fn ReadDirectoryChangesW(
        hDirectory: HANDLE,
        lpBuffer: *mut c_void,
        nBufferLength: u32,
        bWatchSubtree: BOOL,
        dwNotifyFilter: u32,
        lpBytesReturned: *mut u32,
        lpOverlapped: *mut c_void,
        lpCompletionRoutine: *const c_void,
    ) -> BOOL;
    pub fn CancelIoEx(hFile: HANDLE, lpOverlapped: *const c_void) -> BOOL;
    pub fn GetCurrentProcess() -> HANDLE;
    pub fn OpenProcess(dwDesiredAccess: u32, bInheritHandle: BOOL, dwProcessId: u32) -> HANDLE;
    pub fn TerminateProcess(hProcess: HANDLE, uExitCode: u32) -> BOOL;
    pub fn GetModuleHandleW(lpModuleName: *const u16) -> HANDLE;
    pub fn GetProcAddress(hModule: HANDLE, lpProcName: *const u8) -> *const c_void;
}

#[link(name = "advapi32", kind = "raw-dylib")]
extern "system" {
    fn OpenProcessToken(ProcessHandle: HANDLE, DesiredAccess: u32, TokenHandle: *mut HANDLE) -> BOOL;
    fn GetTokenInformation(
        TokenHandle: HANDLE,
        TokenInformationClass: u32,
        TokenInformation: *mut c_void,
        TokenInformationLength: u32,
        ReturnLength: *mut u32,
    ) -> BOOL;
    fn LookupPrivilegeValueW(lpSystemName: *const u16, lpName: *const u16, lpLuid: *mut LUID) -> BOOL;
    fn AdjustTokenPrivileges(
        TokenHandle: HANDLE,
        DisableAllPrivileges: BOOL,
        NewState: *const TOKEN_PRIVILEGES,
        BufferLength: u32,
        PreviousState: *mut TOKEN_PRIVILEGES,
        ReturnLength: *mut u32,
    ) -> BOOL;
    pub fn RegCreateKeyExW(
        hKey: HANDLE,
        lpSubKey: *const u16,
        Reserved: u32,
        lpClass: *const u16,
        dwOptions: u32,
        samDesired: u32,
        lpSecurityAttributes: *const c_void,
        phkResult: *mut HANDLE,
        lpdwDisposition: *mut u32,
    ) -> i32;
    pub fn RegSetValueExW(
        hKey: HANDLE,
        lpValueName: *const u16,
        Reserved: u32,
        dwType: u32,
        lpData: *const u8,
        cbData: u32,
    ) -> i32;
    pub fn RegDeleteTreeW(hKey: HANDLE, lpSubKey: *const u16) -> i32;
    pub fn RegOpenKeyExW(
        hKey: HANDLE,
        lpSubKey: *const u16,
        ulOptions: u32,
        samDesired: u32,
        phkResult: *mut HANDLE,
    ) -> i32;
    pub fn RegCloseKey(hKey: HANDLE) -> i32;
}

#[link(name = "shell32", kind = "raw-dylib")]
extern "system" {
    pub fn ShellExecuteExW(pExecInfo: *mut SHELLEXECUTEINFOW) -> BOOL;
    pub fn ILCreateFromPathW(pszPath: *const u16) -> *mut c_void;
    pub fn ILFree(pidl: *mut c_void);
    pub fn SHOpenFolderAndSelectItems(
        pidlFolder: *const c_void,
        cidl: u32,
        apidl: *const *const c_void,
        dwFlags: u32,
    ) -> i32;
}

#[link(name = "ole32", kind = "raw-dylib")]
extern "system" {
    pub fn CoInitializeEx(pvReserved: *const c_void, dwCoInit: u32) -> i32;
    pub fn CoUninitialize();
    pub fn CoCreateInstance(
        rclsid: *const GUID,
        pUnkOuter: *mut c_void,
        dwClsContext: u32,
        riid: *const GUID,
        ppv: *mut *mut c_void,
    ) -> i32;
    pub fn CoTaskMemFree(pv: *const c_void);
}

type NtQueryDirectoryFileFn = unsafe extern "system" fn(
    file_handle: HANDLE,
    event: HANDLE,
    apc_routine: *mut c_void,
    apc_context: *mut c_void,
    io_status_block: *mut IO_STATUS_BLOCK,
    file_information: *mut c_void,
    length: u32,
    file_information_class: u32,
    return_single_entry: u8,
    file_name: *const c_void,
    restart_scan: u8,
) -> i32;

static NT_QUERY_DIR_FN: LazyLock<Option<NtQueryDirectoryFileFn>> = LazyLock::new(|| unsafe {
    let ntdll = to_wide_null("ntdll.dll");
    let h = GetModuleHandleW(ntdll.as_ptr());
    if h.is_null() {
        return None;
    }
    let addr = GetProcAddress(h, b"NtQueryDirectoryFile\0".as_ptr());
    if addr.is_null() {
        None
    } else {
        Some(std::mem::transmute::<*const c_void, NtQueryDirectoryFileFn>(addr))
    }
});

fn nt_query_directory_file() -> Option<NtQueryDirectoryFileFn> {
    *NT_QUERY_DIR_FN
}

pub struct HandleGuard(pub HANDLE);

impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

/// Null-terminated UTF-16 encoding preserving every Unicode & Persian code unit.
pub fn to_wide_null<S: AsRef<OsStr>>(s: S) -> Vec<u16> {
    let mut v: Vec<u16> = s.as_ref().encode_wide().collect();
    v.push(0);
    v
}

/// Adds `\\?\` extended-length prefix so paths >260 chars, trailing dots/spaces, and deep Persian folders never fail.
pub fn to_extended_wide_null(path: &Path) -> Vec<u16> {
    let raw = path.as_os_str().to_string_lossy();
    let norm = raw.replace('/', "\\");
    let prefixed = if norm.starts_with("\\\\?\\") || norm.starts_with("\\\\.\\") {
        norm
    } else if let Some(stripped) = norm.strip_prefix("\\\\") {
        format!("\\\\?\\UNC\\{}", stripped)
    } else {
        format!("\\\\?\\{}", norm)
    };
    to_wide_null(prefixed)
}

pub fn from_wide_slice(slice: &[u16]) -> String {
    let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    OsString::from_wide(&slice[..end]).to_string_lossy().into_owned()
}

/// Converts Windows FILETIME (100ns ticks since 1601-01-01) to Unix epoch seconds.
#[inline]
pub fn filetime_to_unix_secs(ft: i64) -> i64 {
    const EPOCH_DIFF_100NS: i64 = 116_444_736_000_000_000;
    if ft <= EPOCH_DIFF_100NS {
        0
    } else {
        (ft - EPOCH_DIFF_100NS) / 10_000_000
    }
}

pub fn is_elevated() -> bool {
    unsafe {
        let mut token: HANDLE = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let _guard = HandleGuard(token);
        let mut elevation = TOKEN_ELEVATION { token_is_elevated: 0 };
        let mut ret_len = 0u32;
        let ok = GetTokenInformation(
            token,
            TOKEN_ELEVATION_CLASS,
            (&mut elevation as *mut TOKEN_ELEVATION).cast(),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        );
        ok != 0 && elevation.token_is_elevated != 0
    }
}

/// Enables SeBackupPrivilege, SeRestorePrivilege, and SeManageVolumePrivilege when running elevated,
/// allowing read access to `System Volume Information`, `$Recycle.Bin`, and protected OS folders.
pub fn enable_admin_privileges() {
    unsafe {
        let mut token: HANDLE = null_mut();
        if OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        ) == 0
        {
            return;
        }
        let _guard = HandleGuard(token);
        for priv_name in [
            "SeBackupPrivilege",
            "SeRestorePrivilege",
            "SeManageVolumePrivilege",
        ] {
            let wide_name = to_wide_null(priv_name);
            let mut luid = LUID {
                low_part: 0,
                high_part: 0,
            };
            if LookupPrivilegeValueW(null(), wide_name.as_ptr(), &mut luid) != 0 {
                let tp = TOKEN_PRIVILEGES {
                    privilege_count: 1,
                    privileges: [LUID_AND_ATTRIBUTES {
                        luid,
                        attributes: SE_PRIVILEGE_ENABLED,
                    }],
                };
                let _ = AdjustTokenPrivileges(
                    token,
                    0,
                    &tp,
                    std::mem::size_of::<TOKEN_PRIVILEGES>() as u32,
                    null_mut(),
                    null_mut(),
                );
            }
        }
    }
}

pub fn relaunch_as_admin() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let wide_exe = to_wide_null(exe.as_os_str());
    let wide_verb = to_wide_null("runas");
    let args: Vec<String> = std::env::args().skip(1).map(|a| format!("\"{}\"", a)).collect();
    let wide_params = to_wide_null(args.join(" "));

    unsafe {
        let mut sei = SHELLEXECUTEINFOW {
            cb_size: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
            f_mask: 0,
            hwnd: null_mut(),
            lp_verb: wide_verb.as_ptr(),
            lp_file: wide_exe.as_ptr(),
            lp_parameters: if args.is_empty() {
                null()
            } else {
                wide_params.as_ptr()
            },
            lp_directory: null(),
            n_show: 1, // SW_SHOWNORMAL
            h_inst_app: null_mut(),
            lp_id_list: null_mut(),
            lp_class: null(),
            hkey_class: null_mut(),
            dw_hot_key: 0,
            h_icon_or_monitor: null_mut(),
            h_process: null_mut(),
        };
        if ShellExecuteExW(&mut sei) == 0 {
            let err = GetLastError();
            if err == 1223 {
                return Err("UAC elevation was cancelled by user.".into());
            }
            return Err(format!("ShellExecuteExW failed with Win32 error {}", err));
        }
    }
    std::process::exit(0);
}

#[derive(Debug, Clone, Serialize)]
pub struct VolumeInfo {
    pub root: String,
    pub label: String,
    pub fs_type: String,
    pub drive_kind: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub used_bytes: u64,
    pub serial_number: u32,
}

pub fn list_volumes() -> Vec<VolumeInfo> {
    let mut buf = vec![0u16; 512];
    let len = unsafe { GetLogicalDriveStringsW(buf.len() as u32, buf.as_mut_ptr()) } as usize;
    if len == 0 {
        return Vec::new();
    }
    let mut volumes = Vec::new();
    let mut idx = 0;
    while idx < len {
        let end = buf[idx..len]
            .iter()
            .position(|&c| c == 0)
            .map(|p| idx + p)
            .unwrap_or(len);
        if end == idx {
            break;
        }
        let root_str = OsString::from_wide(&buf[idx..end]).to_string_lossy().into_owned();
        idx = end + 1;

        let wide_root = to_wide_null(&root_str);
        let dtype = unsafe { GetDriveTypeW(wide_root.as_ptr()) };
        let drive_kind = match dtype {
            2 => "Removable",
            3 => "Fixed",
            4 => "Network",
            5 => "CD-ROM",
            6 => "RAM Disk",
            _ => "Unknown",
        }
        .to_string();

        let mut free_avail = 0u64;
        let mut total = 0u64;
        let mut total_free = 0u64;
        let space_ok = unsafe {
            GetDiskFreeSpaceExW(
                wide_root.as_ptr(),
                &mut free_avail,
                &mut total,
                &mut total_free,
            ) != 0
        };
        if !space_ok && dtype == 5 {
            continue;
        }

        let mut label_buf = [0u16; 261];
        let mut fs_buf = [0u16; 64];
        let mut serial = 0u32;
        let mut max_comp = 0u32;
        let mut fs_flags = 0u32;
        let _ = unsafe {
            GetVolumeInformationW(
                wide_root.as_ptr(),
                label_buf.as_mut_ptr(),
                label_buf.len() as u32,
                &mut serial,
                &mut max_comp,
                &mut fs_flags,
                fs_buf.as_mut_ptr(),
                fs_buf.len() as u32,
            )
        };

        volumes.push(VolumeInfo {
            root: root_str,
            label: from_wide_slice(&label_buf),
            fs_type: from_wide_slice(&fs_buf),
            drive_kind,
            total_bytes: total,
            free_bytes: total_free,
            used_bytes: total.saturating_sub(total_free),
            serial_number: serial,
        });
    }
    volumes
}

pub fn get_volume_serial(path: &Path) -> u32 {
    let s = path.as_os_str().to_string_lossy();
    let root = if s.len() >= 2 && s.as_bytes()[1] == b':' {
        format!("{}\\", &s[..2])
    } else {
        return 0;
    };
    let wide = to_wide_null(root);
    let mut serial = 0u32;
    unsafe {
        let _ = GetVolumeInformationW(
            wide.as_ptr(),
            null_mut(),
            0,
            &mut serial,
            null_mut(),
            null_mut(),
            null_mut(),
            0,
        );
    }
    serial
}

#[derive(Debug, Clone)]
pub struct DirEntryRaw {
    pub name: String,
    pub logical_size: u64,
    pub allocated_size: u64,
    pub attributes: u32,
    pub reparse_tag: u32,
    pub last_write_unix: i64,
    pub file_id: u64,
}

impl DirEntryRaw {
    #[inline]
    pub fn is_dir(&self) -> bool {
        (self.attributes & FILE_ATTRIBUTE_DIRECTORY) != 0
    }
    #[inline]
    pub fn is_hidden(&self) -> bool {
        (self.attributes & FILE_ATTRIBUTE_HIDDEN) != 0
    }
    #[inline]
    pub fn is_system(&self) -> bool {
        (self.attributes & FILE_ATTRIBUTE_SYSTEM) != 0
    }
    #[inline]
    pub fn is_reparse_point(&self) -> bool {
        (self.attributes & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    }
    #[inline]
    pub fn is_cloud_placeholder(&self) -> bool {
        let cloud_tag = self.is_reparse_point() && (self.reparse_tag & 0xFFFF_0000) == 0x9000_0000;
        let recall_attr = (self.attributes
            & (FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS
                | FILE_ATTRIBUTE_RECALL_ON_OPEN
                | FILE_ATTRIBUTE_OFFLINE))
            != 0;
        cloud_tag || recall_attr
    }
}

thread_local! {
    // 128 KB 8-byte aligned reusable buffer per worker thread (zero per-directory heap allocs!)
    static NT_DIR_BUF: std::cell::RefCell<Vec<u64>> = std::cell::RefCell::new(vec![0u64; 16384]);
}

/// High-throughput single-handle directory enumeration via `NtQueryDirectoryFile`.
/// Fetches names (full UTF-16 including Persian), logical size, allocated disk size,
/// hidden/system/cloud/reparse attributes, modification time, and 64-bit FileId in bulk 128 KB syscalls.
pub fn query_directory_nt(dir_path: &Path) -> Result<Vec<DirEntryRaw>, String> {
    let Some(nt_query) = nt_query_directory_file() else {
        return Err("NtQueryDirectoryFile unavailable in ntdll.dll".into());
    };
    let wide = to_extended_wide_null(dir_path);
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            FILE_LIST_DIRECTORY,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        let err = unsafe { GetLastError() };
        return Err(format!("Access error {} opening {}", err, dir_path.display()));
    }
    let _guard = HandleGuard(handle);

    let mut entries = Vec::with_capacity(32);
    let mut first_call = 1u8;

    NT_DIR_BUF.with(|cell| {
        let mut buf = cell.borrow_mut();
        let buf_bytes_len = (buf.len() * std::mem::size_of::<u64>()) as u32;
        let buf_ptr = buf.as_mut_ptr().cast::<c_void>();

        loop {
            let mut iosb = IO_STATUS_BLOCK {
                status_or_pointer: 0,
                information: 0,
            };
            let status = unsafe {
                nt_query(
                    handle,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    &mut iosb,
                    buf_ptr,
                    buf_bytes_len,
                    FILE_ID_BOTH_DIRECTORY_INFORMATION_CLASS,
                    0,
                    null(),
                    first_call,
                )
            };
            first_call = 0;

            if status == STATUS_NO_MORE_FILES {
                break;
            }
            if status < 0 && status != STATUS_BUFFER_OVERFLOW {
                break;
            }
            if iosb.information == 0 {
                break;
            }

            let base_bytes = buf.as_ptr().cast::<u8>();
            let mut offset = 0usize;
            loop {
                if offset + 104 > buf_bytes_len as usize {
                    break;
                }
                let info = unsafe { &*(base_bytes.add(offset).cast::<FileIdBothDirInformation>()) };
                let name_u16_len = (info.file_name_length as usize) / 2;
                if offset + 104 + name_u16_len * 2 <= buf_bytes_len as usize {
                    let name_ptr = unsafe { base_bytes.add(offset + 104).cast::<u16>() };
                    let name_slice = unsafe { std::slice::from_raw_parts(name_ptr, name_u16_len) };
                    let is_dot = name_slice == [b'.' as u16]
                        || name_slice == [b'.' as u16, b'.' as u16];
                    if !is_dot && !name_slice.is_empty() {
                        let name = OsString::from_wide(name_slice).to_string_lossy().into_owned();
                        let attrs = info.file_attributes;
                        let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY) != 0;
                        let is_reparse = (attrs & FILE_ATTRIBUTE_REPARSE_POINT) != 0;
                        let reparse_tag = if is_reparse { info.ea_size } else { 0 };
                        let logical = if is_dir {
                            0
                        } else {
                            info.end_of_file.max(0) as u64
                        };
                        // Note: for cloud unpinned placeholders, NtQueryDirectoryFile reports AllocationSize == 0 (or locally cached blocks only)
                        let mut allocated = if is_dir {
                            0
                        } else {
                            info.allocation_size.max(0) as u64
                        };
                        let is_cloud_unpinned = (attrs & FILE_ATTRIBUTE_UNPINNED) != 0
                            || ((attrs & FILE_ATTRIBUTE_OFFLINE) != 0
                                && (attrs & FILE_ATTRIBUTE_PINNED) == 0);
                        if is_cloud_unpinned && allocated >= logical && logical > 0 {
                            // Query actual compressed/allocated size on disk without opening file
                            allocated = query_allocated_size_fast(&dir_path.join(&name)).unwrap_or(0);
                        }
                        entries.push(DirEntryRaw {
                            name,
                            logical_size: logical,
                            allocated_size: allocated,
                            attributes: attrs,
                            reparse_tag,
                            last_write_unix: filetime_to_unix_secs(info.last_write_time),
                            file_id: info.file_id as u64,
                        });
                    }
                }
                if info.next_entry_offset == 0 {
                    break;
                }
                offset += info.next_entry_offset as usize;
            }
        }
    });

    Ok(entries)
}

pub fn query_allocated_size_fast(path: &Path) -> Option<u64> {
    let wide = to_extended_wide_null(path);
    let mut high = 0u32;
    let low = unsafe { GetCompressedFileSizeW(wide.as_ptr(), &mut high) };
    if low == 0xFFFF_FFFF {
        let err = unsafe { GetLastError() };
        if err != 0 {
            return None;
        }
    }
    Some(((high as u64) << 32) | (low as u64))
}

// ============================================================================
// Raw NTFS $MFT Direct Reader (1-2s full drive scan when running as Admin)
// ============================================================================

#[derive(Debug, Clone)]
pub struct MftLinkName {
    pub parent_record: u64,
    pub name: String,
    pub namespace: u8,
}

#[derive(Debug, Clone, Default)]
pub struct MftParsedRecord {
    pub record_id: u64,
    pub base_record_id: u64,
    pub is_dir: bool,
    pub attributes: u32,
    pub reparse_tag: u32,
    pub last_write_unix: i64,
    pub logical_size: u64,
    pub allocated_size: u64,
    pub has_primary_data: bool,
    pub ads_count: u16,
    pub ads_allocated_bytes: u64,
    pub links: Vec<MftLinkName>,
}

/// Parses raw NTFS `$MFT` directly from `\\.\X:` in 4 MB sequential chunks + Rayon parallel record decoding.
pub fn scan_ntfs_mft_raw<F>(
    drive_letter: char,
    cancel: &AtomicBool,
    on_progress: F,
) -> Result<FxHashMap<u64, MftParsedRecord>, String>
where
    F: Fn(u64, u64) + Sync,
{
    let vol_path = format!("\\\\.\\{}:", drive_letter.to_ascii_uppercase());
    let wide_vol = to_wide_null(&vol_path);
    let handle = unsafe {
        CreateFileW(
            wide_vol.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            null(),
            OPEN_EXISTING,
            0,
            null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE || handle.is_null() {
        let err = unsafe { GetLastError() };
        return Err(format!(
            "Cannot open raw volume {} (Win32 error {}). Requires Admin & NTFS.",
            vol_path, err
        ));
    }
    let _guard = HandleGuard(handle);

    let mut vol_data = NtfsVolumeDataBuffer::default();
    let mut bytes_ret = 0u32;
    let ok = unsafe {
        DeviceIoControl(
            handle,
            FSCTL_GET_NTFS_VOLUME_DATA,
            null(),
            0,
            (&mut vol_data as *mut NtfsVolumeDataBuffer).cast(),
            std::mem::size_of::<NtfsVolumeDataBuffer>() as u32,
            &mut bytes_ret,
            null_mut(),
        )
    };
    if ok == 0
        || vol_data.bytes_per_file_record_segment == 0
        || vol_data.bytes_per_cluster == 0
        || vol_data.bytes_per_sector == 0
    {
        return Err("Volume is not NTFS or FSCTL_GET_NTFS_VOLUME_DATA failed".into());
    }

    let rec_size = vol_data.bytes_per_file_record_segment as usize;
    let sector_size = vol_data.bytes_per_sector as usize;
    let cluster_size = vol_data.bytes_per_cluster as u64;
    let mft_valid_len = vol_data.mft_valid_data_length.max(0) as u64;
    if !(512..=16384).contains(&rec_size) || mft_valid_len == 0 {
        return Err("Unexpected NTFS MFT geometry".into());
    }

    // Read Record 0 ($MFT itself) to decode all MFT physical cluster extents
    let mft0_offset = (vol_data.mft_start_lcn as u64).saturating_mul(cluster_size);
    let mut rec0 = vec![0u8; rec_size];
    read_volume_exact(handle, mft0_offset, &mut rec0)?;
    if !apply_usa_fixup(&mut rec0, sector_size) {
        return Err("Invalid $MFT Record 0 USA fixup".into());
    }

    let extents = extract_mft0_extents(&rec0, cluster_size, handle, rec_size, sector_size)?;
    if extents.is_empty() {
        return Err("Failed to decode $MFT data runs".into());
    }

    // Read MFT extents sequentially in 4 MB aligned chunks & decode records in parallel
    let chunk_records = (4 * 1024 * 1024) / rec_size;
    let chunk_bytes = chunk_records * rec_size;
    let mut raw_buf = vec![0u8; chunk_bytes];

    let mut base_records: FxHashMap<u64, MftParsedRecord> =
        FxHashMap::with_capacity_and_hasher((mft_valid_len / rec_size as u64) as usize, Default::default());
    let mut ext_records: Vec<MftParsedRecord> = Vec::new();

    let mut global_rec_index = 0u64;
    let mut total_bytes_read = 0u64;
    let scanned_files = AtomicU64::new(0);

    for (phys_offset, extent_len) in extents {
        let mut ext_pos = 0u64;
        while ext_pos < extent_len && total_bytes_read < mft_valid_len {
            if cancel.load(Ordering::Relaxed) {
                return Err("Scan cancelled".into());
            }
            let rem_extent = extent_len - ext_pos;
            let rem_valid = mft_valid_len - total_bytes_read;
            let to_read = rem_extent.min(rem_valid).min(chunk_bytes as u64) as usize;
            // Align read size to sector_size for raw volume handle
            let aligned_read = (to_read + sector_size - 1) & !(sector_size - 1);
            let slice = &mut raw_buf[..aligned_read.min(chunk_bytes)];
            read_volume_exact(handle, phys_offset + ext_pos, slice)?;

            let valid_slice = &mut slice[..(to_read / rec_size) * rec_size];
            let start_rec_id = global_rec_index;
            let parsed_batch: Vec<MftParsedRecord> = valid_slice
                .par_chunks_exact_mut(rec_size)
                .enumerate()
                .filter_map(|(i, rec_bytes)| {
                    parse_single_mft_record(start_rec_id + i as u64, rec_bytes, sector_size)
                })
                .collect();

            let count_in_batch = parsed_batch.len() as u64;
            for rec in parsed_batch {
                if rec.base_record_id == 0 || rec.base_record_id == rec.record_id {
                    base_records.insert(rec.record_id, rec);
                } else {
                    ext_records.push(rec);
                }
            }

            let cur_count = scanned_files.fetch_add(count_in_batch, Ordering::Relaxed) + count_in_batch;
            total_bytes_read += to_read as u64;
            ext_pos += to_read as u64;
            global_rec_index += (to_read / rec_size) as u64;
            on_progress(cur_count, total_bytes_read);
        }
    }

    // Merge extension MFT records (fragmented attributes) into their base record
    for ext in ext_records {
        if let Some(base) = base_records.get_mut(&ext.base_record_id) {
            if !base.has_primary_data && ext.has_primary_data {
                base.logical_size = ext.logical_size;
                base.allocated_size = ext.allocated_size;
                base.has_primary_data = true;
            }
            base.ads_count = base.ads_count.saturating_add(ext.ads_count);
            base.ads_allocated_bytes = base.ads_allocated_bytes.saturating_add(ext.ads_allocated_bytes);
            if base.reparse_tag == 0 && ext.reparse_tag != 0 {
                base.reparse_tag = ext.reparse_tag;
            }
            for link in ext.links {
                base.links.push(link);
            }
        }
    }

    Ok(base_records)
}

fn read_volume_exact(handle: HANDLE, byte_offset: u64, buf: &mut [u8]) -> Result<(), String> {
    unsafe {
        let mut new_pos = 0i64;
        if SetFilePointerEx(handle, byte_offset as i64, &mut new_pos, 0) == 0 {
            return Err(format!("SetFilePointerEx failed at offset {}", byte_offset));
        }
        let mut read = 0u32;
        if ReadFile(
            handle,
            buf.as_mut_ptr().cast(),
            buf.len() as u32,
            &mut read,
            null_mut(),
        ) == 0
        {
            return Err(format!("ReadFile failed with error {}", GetLastError()));
        }
        if (read as usize) < buf.len() {
            buf[read as usize..].fill(0);
        }
    }
    Ok(())
}

#[inline]
fn read_u16_le(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}
#[inline]
fn read_u32_le(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}
#[inline]
fn read_u64_le(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes([
        b[off],
        b[off + 1],
        b[off + 2],
        b[off + 3],
        b[off + 4],
        b[off + 5],
        b[off + 6],
        b[off + 7],
    ])
}

/// Applies the NTFS Update Sequence Array (USA) multi-sector protection fixup in-place.
fn apply_usa_fixup(rec: &mut [u8], sector_size: usize) -> bool {
    if rec.len() < 48 || &rec[0..4] != b"FILE" || sector_size == 0 {
        return false;
    }
    let usa_off = read_u16_le(rec, 4) as usize;
    let usa_count = read_u16_le(rec, 6) as usize;
    if usa_count < 2 || usa_off + usa_count * 2 > rec.len() {
        return false;
    }
    let sectors = usa_count - 1;
    if sectors * sector_size > rec.len() {
        return false;
    }
    let usn0 = rec[usa_off];
    let usn1 = rec[usa_off + 1];
    for s in 0..sectors {
        let tail = (s + 1) * sector_size - 2;
        if rec[tail] != usn0 || rec[tail + 1] != usn1 {
            return false;
        }
        rec[tail] = rec[usa_off + 2 + s * 2];
        rec[tail + 1] = rec[usa_off + 2 + s * 2 + 1];
    }
    true
}

/// Decodes NTFS variable-length Data Runs into `(physical_byte_offset, byte_length)` extents.
fn decode_data_runs(runs: &[u8], cluster_size: u64) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    let mut current_lcn: i64 = 0;

    while pos < runs.len() {
        let header = runs[pos];
        if header == 0 {
            break;
        }
        pos += 1;
        let len_bytes = (header & 0x0F) as usize;
        let off_bytes = (header >> 4) as usize;
        if len_bytes == 0 || len_bytes > 8 || off_bytes > 8 || pos + len_bytes + off_bytes > runs.len() {
            break;
        }
        let mut cluster_count = 0u64;
        for i in 0..len_bytes {
            cluster_count |= (runs[pos + i] as u64) << (i * 8);
        }
        pos += len_bytes;

        if off_bytes > 0 {
            let mut lcn_delta: i64 = 0;
            for i in 0..off_bytes {
                lcn_delta |= (runs[pos + i] as i64) << (i * 8);
            }
            // Sign-extend negative LCN delta
            let sign_bit = 1i64 << (off_bytes * 8 - 1);
            if (lcn_delta & sign_bit) != 0 && off_bytes < 8 {
                lcn_delta |= !0i64 << (off_bytes * 8);
            }
            current_lcn = current_lcn.wrapping_add(lcn_delta);
            pos += off_bytes;

            if current_lcn > 0 && cluster_count > 0 {
                out.push((
                    (current_lcn as u64).saturating_mul(cluster_size),
                    cluster_count.saturating_mul(cluster_size),
                ));
            }
        }
    }
    out
}

fn extract_mft0_extents(
    rec0: &[u8],
    cluster_size: u64,
    handle: HANDLE,
    rec_size: usize,
    sector_size: usize,
) -> Result<Vec<(u64, u64)>, String> {
    let mut extents = Vec::new();
    let mut attr_list_ext_records: Vec<u64> = Vec::new();

    let mut off = read_u16_le(rec0, 20) as usize;
    while off + 16 <= rec0.len() {
        let attr_type = read_u32_le(rec0, off);
        if attr_type == 0xFFFF_FFFF {
            break;
        }
        let attr_len = read_u32_le(rec0, off + 4) as usize;
        if attr_len < 16 || off + attr_len > rec0.len() {
            break;
        }
        let non_resident = rec0[off + 8];
        let name_len = rec0[off + 9];

        if attr_type == 0x80 && name_len == 0 && non_resident == 1 && attr_len >= 64 {
            let runs_off = read_u16_le(rec0, off + 32) as usize;
            if runs_off < attr_len {
                extents.extend(decode_data_runs(&rec0[off + runs_off..off + attr_len], cluster_size));
            }
        } else if attr_type == 0x20 {
            // $ATTRIBUTE_LIST: if $MFT itself is heavily fragmented across multiple MFT records
            let list_bytes: Option<Vec<u8>> = if non_resident == 0 && attr_len >= 24 {
                let val_len = read_u32_le(rec0, off + 16) as usize;
                let val_off = read_u16_le(rec0, off + 20) as usize;
                if val_off + val_len <= attr_len {
                    Some(rec0[off + val_off..off + val_off + val_len].to_vec())
                } else {
                    None
                }
            } else if non_resident == 1 && attr_len >= 64 {
                let runs_off = read_u16_le(rec0, off + 32) as usize;
                let data_size = read_u64_le(rec0, off + 48) as usize;
                if runs_off < attr_len && data_size <= 1024 * 1024 {
                    let list_runs = decode_data_runs(&rec0[off + runs_off..off + attr_len], cluster_size);
                    let mut buf = Vec::with_capacity(data_size);
                    for (p_off, p_len) in list_runs {
                        let chunk_len = p_len.min(1024 * 1024) as usize;
                        let mut tmp = vec![0u8; chunk_len];
                        if read_volume_exact(handle, p_off, &mut tmp).is_ok() {
                            buf.extend_from_slice(&tmp);
                        }
                    }
                    buf.truncate(data_size);
                    Some(buf)
                } else {
                    None
                }
            } else {
                None
            };

            if let Some(lb) = list_bytes {
                let mut p = 0usize;
                while p + 26 <= lb.len() {
                    let entry_type = read_u32_le(&lb, p);
                    let entry_len = read_u16_le(&lb, p + 4) as usize;
                    if entry_len < 26 || p + entry_len > lb.len() {
                        break;
                    }
                    let entry_name_len = lb[p + 6];
                    let mft_ref = read_u64_le(&lb, p + 16) & 0x0000_FFFF_FFFF_FFFF;
                    if entry_type == 0x80 && entry_name_len == 0 && mft_ref != 0 {
                        if !attr_list_ext_records.contains(&mft_ref) {
                            attr_list_ext_records.push(mft_ref);
                        }
                    }
                    p += entry_len;
                }
            }
        }
        off += attr_len;
    }

    // Resolve any extension records of $MFT using the initial extents
    for ext_rec_id in attr_list_ext_records {
        let byte_in_mft = ext_rec_id * (rec_size as u64);
        let mut cur = 0u64;
        let mut target_phys = None;
        for &(p_off, p_len) in &extents {
            if byte_in_mft >= cur && byte_in_mft + (rec_size as u64) <= cur + p_len {
                target_phys = Some(p_off + (byte_in_mft - cur));
                break;
            }
            cur += p_len;
        }
        if let Some(phys) = target_phys {
            let mut ext_buf = vec![0u8; rec_size];
            if read_volume_exact(handle, phys, &mut ext_buf).is_ok()
                && apply_usa_fixup(&mut ext_buf, sector_size)
            {
                let mut eoff = read_u16_le(&ext_buf, 20) as usize;
                while eoff + 16 <= ext_buf.len() {
                    let at = read_u32_le(&ext_buf, eoff);
                    if at == 0xFFFF_FFFF {
                        break;
                    }
                    let al = read_u32_le(&ext_buf, eoff + 4) as usize;
                    if al < 16 || eoff + al > ext_buf.len() {
                        break;
                    }
                    if at == 0x80 && ext_buf[eoff + 9] == 0 && ext_buf[eoff + 8] == 1 && al >= 64 {
                        let roff = read_u16_le(&ext_buf, eoff + 32) as usize;
                        if roff < al {
                            extents.extend(decode_data_runs(
                                &ext_buf[eoff + roff..eoff + al],
                                cluster_size,
                            ));
                        }
                    }
                    eoff += al;
                }
            }
        }
    }

    Ok(extents)
}

fn parse_single_mft_record(
    record_id: u64,
    rec: &mut [u8],
    sector_size: usize,
) -> Option<MftParsedRecord> {
    if rec.len() < 48 || &rec[0..4] != b"FILE" {
        return None;
    }
    let flags = read_u16_le(rec, 22);
    if (flags & 0x0001) == 0 {
        return None; // Record not in use
    }
    if !apply_usa_fixup(rec, sector_size) {
        return None;
    }
    let is_dir = (flags & 0x0002) != 0;
    let base_ref_raw = read_u64_le(rec, 32);
    let base_record_id = base_ref_raw & 0x0000_FFFF_FFFF_FFFF;

    let mut parsed = MftParsedRecord {
        record_id,
        base_record_id,
        is_dir,
        attributes: if is_dir { FILE_ATTRIBUTE_DIRECTORY } else { 0 },
        ..Default::default()
    };

    let mut off = read_u16_le(rec, 20) as usize;
    while off + 16 <= rec.len() {
        let attr_type = read_u32_le(rec, off);
        if attr_type == 0xFFFF_FFFF {
            break;
        }
        let attr_len = read_u32_le(rec, off + 4) as usize;
        if attr_len < 16 || off + attr_len > rec.len() {
            break;
        }
        let non_resident = rec[off + 8];
        let name_len = rec[off + 9] as usize;
        let name_off = read_u16_le(rec, off + 10) as usize;
        let attr_flags = read_u16_le(rec, off + 12); // 0x0001=Compressed, 0x8000=Sparse

        match attr_type {
            0x10 => {
                // $STANDARD_INFORMATION
                if non_resident == 0 && attr_len >= 24 {
                    let val_len = read_u32_le(rec, off + 16) as usize;
                    let val_off = read_u16_le(rec, off + 20) as usize;
                    if val_len >= 36 && off + val_off + 36 <= rec.len() {
                        let si = &rec[off + val_off..];
                        let last_write = read_u64_le(si, 8) as i64;
                        let dos_attrs = read_u32_le(si, 32);
                        parsed.last_write_unix = filetime_to_unix_secs(last_write);
                        parsed.attributes |= dos_attrs;
                    }
                }
            }
            0x30 => {
                // $FILE_NAME
                if non_resident == 0 && attr_len >= 24 {
                    let val_len = read_u32_le(rec, off + 16) as usize;
                    let val_off = read_u16_le(rec, off + 20) as usize;
                    if val_len >= 66 && off + val_off + val_len <= rec.len() {
                        let fn_attr = &rec[off + val_off..off + val_off + val_len];
                        let parent_ref = read_u64_le(fn_attr, 0) & 0x0000_FFFF_FFFF_FFFF;
                        if parsed.last_write_unix == 0 {
                            parsed.last_write_unix =
                                filetime_to_unix_secs(read_u64_le(fn_attr, 16) as i64);
                        }
                        let fn_flags = read_u32_le(fn_attr, 56);
                        parsed.attributes |= fn_flags & 0x0FFF_FFFF;
                        let char_count = fn_attr[64] as usize;
                        let namespace = fn_attr[65]; // 0=POSIX, 1=Win32, 2=DOS, 3=Win32&DOS
                        if 66 + char_count * 2 <= fn_attr.len() && char_count > 0 {
                            let mut u16_buf = Vec::with_capacity(char_count);
                            for c in 0..char_count {
                                u16_buf.push(read_u16_le(fn_attr, 66 + c * 2));
                            }
                            let name = OsString::from_wide(&u16_buf).to_string_lossy().into_owned();
                            parsed.links.push(MftLinkName {
                                parent_record: parent_ref,
                                name,
                                namespace,
                            });
                        }
                    }
                }
            }
            0x80 => {
                // $DATA (primary unnamed stream or named Alternate Data Stream)
                let is_named_ads = name_len > 0;
                let mut skip_bad_clus = false;
                if is_named_ads && off + name_off + name_len * 2 <= rec.len() {
                    // Ignore NTFS internal `$Bad` sparse cluster map on Record 8 (`$BadClus:$Bad`)
                    if record_id == 8 {
                        skip_bad_clus = true;
                    }
                }
                if !skip_bad_clus {
                    if non_resident == 0 && attr_len >= 24 {
                        let val_len = read_u32_le(rec, off + 16) as u64;
                        if is_named_ads {
                            parsed.ads_count = parsed.ads_count.saturating_add(1);
                        } else if !is_dir {
                            parsed.logical_size = val_len;
                            parsed.allocated_size = 0; // Resident inside 1KB MFT record
                            parsed.has_primary_data = true;
                        }
                    } else if non_resident == 1 && attr_len >= 64 {
                        let lowest_vcn = read_u64_le(rec, off + 16);
                        if lowest_vcn == 0 {
                            let alloc = read_u64_le(rec, off + 40);
                            let logical = read_u64_le(rec, off + 48);
                            let is_comp_or_sparse = (attr_flags & 0x8001) != 0;
                            let real_alloc = if is_comp_or_sparse && attr_len >= 72 {
                                read_u64_le(rec, off + 64)
                            } else {
                                alloc
                            };
                            if is_named_ads {
                                parsed.ads_count = parsed.ads_count.saturating_add(1);
                                parsed.ads_allocated_bytes =
                                    parsed.ads_allocated_bytes.saturating_add(real_alloc);
                            } else if !is_dir {
                                parsed.logical_size = logical;
                                parsed.allocated_size = real_alloc;
                                parsed.has_primary_data = true;
                            }
                        }
                    }
                }
            }
            0xC0 => {
                // $REPARSE_POINT
                parsed.attributes |= FILE_ATTRIBUTE_REPARSE_POINT;
                if non_resident == 0 && attr_len >= 24 {
                    let val_len = read_u32_le(rec, off + 16) as usize;
                    let val_off = read_u16_le(rec, off + 20) as usize;
                    if val_len >= 4 && off + val_off + 4 <= rec.len() {
                        parsed.reparse_tag = read_u32_le(rec, off + val_off);
                    }
                }
            }
            _ => {}
        }
        off += attr_len;
    }

    if is_dir {
        parsed.attributes |= FILE_ATTRIBUTE_DIRECTORY;
    }
    Some(parsed)
}

// ============================================================================
// NTFS Alternate Data Streams (ADS) Inspector
// ============================================================================

#[derive(Debug, Clone, Serialize)]
pub struct AdsStreamInfo {
    pub stream_name: String,
    pub size_bytes: u64,
}

pub fn list_alternate_data_streams(path: &Path) -> Vec<AdsStreamInfo> {
    let wide = to_extended_wide_null(path);
    let mut data = WIN32_FIND_STREAM_DATA {
        stream_size: 0,
        c_stream_name: [0u16; 296],
    };
    let h = unsafe { FindFirstStreamW(wide.as_ptr(), 0, &mut data, 0) };
    if h == INVALID_HANDLE_VALUE || h.is_null() {
        return Vec::new();
    }
    let mut out = Vec::new();
    loop {
        let name = from_wide_slice(&data.c_stream_name);
        // Primary stream is `::$DATA`; anything else (e.g. `:Zone.Identifier:$DATA`, `:hidden:$DATA`) is an ADS!
        if !name.is_empty() && name != "::$DATA" {
            out.push(AdsStreamInfo {
                stream_name: name,
                size_bytes: data.stream_size.max(0) as u64,
            });
        }
        if unsafe { FindNextStreamW(h, &mut data) } == 0 {
            break;
        }
    }
    unsafe {
        FindClose(h);
    }
    out
}

// ============================================================================
// Modern Windows 11 Native Folder Picker (COM IFileOpenDialog)
// ============================================================================

const CLSID_FILE_OPEN_DIALOG: GUID = GUID {
    data1: 0xDC1C_5A9C,
    data2: 0xE88A,
    data3: 0x4DDE,
    data4: [0xA5, 0xA1, 0x60, 0xF8, 0x2A, 0x20, 0xAE, 0xF7],
};
const IID_IFILE_OPEN_DIALOG: GUID = GUID {
    data1: 0xD57C_7288,
    data2: 0xD4AD,
    data3: 0x4768,
    data4: [0xBE, 0x02, 0x9D, 0x96, 0x95, 0x32, 0xD9, 0x60],
};

pub fn pick_folder_dialog(title: &str) -> Option<PathBuf> {
    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const CLSCTX_INPROC_SERVER: u32 = 0x1;
    const FOS_PICKFOLDERS: u32 = 0x0000_0020;
    const FOS_FORCEFILESYSTEM: u32 = 0x0000_0040;
    const FOS_PATHMUSTEXIST: u32 = 0x0000_0800;
    const SIGDN_FILESYSPATH: u32 = 0x8005_8000;

    unsafe {
        let hr_init = CoInitializeEx(null(), COINIT_APARTMENTTHREADED);
        let should_uninit = hr_init >= 0;

        let mut dlg_ptr: *mut c_void = null_mut();
        let hr = CoCreateInstance(
            &CLSID_FILE_OPEN_DIALOG,
            null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_IFILE_OPEN_DIALOG,
            &mut dlg_ptr,
        );
        if hr < 0 || dlg_ptr.is_null() {
            if should_uninit {
                CoUninitialize();
            }
            return None;
        }

        let vtbl = *(dlg_ptr as *const *const usize);
        let release_fn: unsafe extern "system" fn(*mut c_void) -> u32 =
            std::mem::transmute(*vtbl.add(2));
        let show_fn: unsafe extern "system" fn(*mut c_void, HANDLE) -> i32 =
            std::mem::transmute(*vtbl.add(3));
        let set_options_fn: unsafe extern "system" fn(*mut c_void, u32) -> i32 =
            std::mem::transmute(*vtbl.add(9));
        let get_options_fn: unsafe extern "system" fn(*mut c_void, *mut u32) -> i32 =
            std::mem::transmute(*vtbl.add(10));
        let set_title_fn: unsafe extern "system" fn(*mut c_void, *const u16) -> i32 =
            std::mem::transmute(*vtbl.add(17));
        let get_result_fn: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
            std::mem::transmute(*vtbl.add(20));

        let mut opts = 0u32;
        let _ = get_options_fn(dlg_ptr, &mut opts);
        let _ = set_options_fn(
            dlg_ptr,
            opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST,
        );
        let wide_title = to_wide_null(title);
        let _ = set_title_fn(dlg_ptr, wide_title.as_ptr());

        let mut selected: Option<PathBuf> = None;
        if show_fn(dlg_ptr, null_mut()) >= 0 {
            let mut item_ptr: *mut c_void = null_mut();
            if get_result_fn(dlg_ptr, &mut item_ptr) >= 0 && !item_ptr.is_null() {
                let item_vtbl = *(item_ptr as *const *const usize);
                let item_release: unsafe extern "system" fn(*mut c_void) -> u32 =
                    std::mem::transmute(*item_vtbl.add(2));
                let get_display_name: unsafe extern "system" fn(
                    *mut c_void,
                    u32,
                    *mut *mut u16,
                ) -> i32 = std::mem::transmute(*item_vtbl.add(5));

                let mut psz_path: *mut u16 = null_mut();
                if get_display_name(item_ptr, SIGDN_FILESYSPATH, &mut psz_path) >= 0
                    && !psz_path.is_null()
                {
                    let mut len = 0usize;
                    while *psz_path.add(len) != 0 {
                        len += 1;
                    }
                    let slice = std::slice::from_raw_parts(psz_path, len);
                    selected = Some(PathBuf::from(OsString::from_wide(slice)));
                    CoTaskMemFree(psz_path.cast());
                }
                item_release(item_ptr);
            }
        }

        release_fn(dlg_ptr);
        if should_uninit {
            CoUninitialize();
        }
        selected
    }
}
