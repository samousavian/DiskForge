#![allow(non_snake_case, non_camel_case_types)]

use crate::win_nt::{
    from_wide_slice, query_directory_nt, to_wide_null, GetLastError, HandleGuard, OpenProcess,
    TerminateProcess,
};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;

const CCH_RM_SESSION_KEY: usize = 32;
const CCH_RM_MAX_APP_NAME: usize = 255;
const CCH_RM_MAX_SVC_NAME: usize = 63;
const ERROR_MORE_DATA: u32 = 234;

#[repr(C)]
#[derive(Clone, Copy)]
struct FILETIME {
    dw_low_date_time: u32,
    dw_high_date_time: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RM_UNIQUE_PROCESS {
    dw_process_id: u32,
    process_start_time: FILETIME,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RM_PROCESS_INFO {
    process: RM_UNIQUE_PROCESS,
    str_app_name: [u16; CCH_RM_MAX_APP_NAME + 1],
    str_service_short_name: [u16; CCH_RM_MAX_SVC_NAME + 1],
    application_type: u32,
    app_status: u32,
    ts_session_id: u32,
    b_restartable: i32,
}

#[link(name = "rstrtmgr", kind = "raw-dylib")]
extern "system" {
    fn RmStartSession(pSessionHandle: *mut u32, dwSessionFlags: u32, strSessionKey: *mut u16)
        -> u32;
    fn RmEndSession(dwSessionHandle: u32) -> u32;
    fn RmRegisterResources(
        dwSessionHandle: u32,
        nFiles: u32,
        rgsFilenames: *const *const u16,
        nApplications: u32,
        rgApplications: *const RM_UNIQUE_PROCESS,
        nServices: u32,
        rgsServiceNames: *const *const u16,
    ) -> u32;
    fn RmGetList(
        dwSessionHandle: u32,
        pnProcInfoNeeded: *mut u32,
        pnProcInfo: *mut u32,
        rgAffectedApps: *mut RM_PROCESS_INFO,
        lpdwRebootReasons: *mut u32,
    ) -> u32;
}

#[derive(Debug, Clone, Serialize)]
pub struct LockingProcessDto {
    pub pid: u32,
    pub app_name: String,
    pub service_name: String,
    pub app_kind: String,
    pub restartable: bool,
}

/// Inspects which running Windows processes hold open locks on a file or files inside a folder
/// using the official Windows Restart Manager API (`rstrtmgr.dll`).
pub fn inspect_locking_processes(target: &Path) -> Result<Vec<LockingProcessDto>, String> {
    let mut candidate_files: Vec<PathBuf> = Vec::new();
    if target.is_file() {
        candidate_files.push(target.to_path_buf());
    } else if target.is_dir() {
        collect_sample_files_for_lock_check(target, &mut candidate_files, 64);
    }

    if candidate_files.is_empty() {
        return Ok(Vec::new());
    }

    let wide_paths: Vec<Vec<u16>> = candidate_files
        .iter()
        .map(|p| {
            let clean = p.to_string_lossy().trim_start_matches("\\\\?\\").to_string();
            to_wide_null(clean)
        })
        .collect();
    let ptrs: Vec<*const u16> = wide_paths.iter().map(|w| w.as_ptr()).collect();

    unsafe {
        let mut session = 0u32;
        let mut session_key = [0u16; CCH_RM_SESSION_KEY + 1];
        let rc = RmStartSession(&mut session, 0, session_key.as_mut_ptr());
        if rc != 0 {
            return Err(format!("RmStartSession failed with code {}", rc));
        }

        let reg_rc = RmRegisterResources(
            session,
            ptrs.len() as u32,
            ptrs.as_ptr(),
            0,
            null_mut(),
            0,
            null_mut(),
        );
        if reg_rc != 0 {
            RmEndSession(session);
            return Err(format!("RmRegisterResources failed with code {}", reg_rc));
        }

        let mut needed = 0u32;
        let mut count = 0u32;
        let mut reboot_reasons = 0u32;
        let mut list_rc = RmGetList(session, &mut needed, &mut count, null_mut(), &mut reboot_reasons);

        let mut out = Vec::new();
        if list_rc == ERROR_MORE_DATA && needed > 0 {
            count = needed;
            let mut infos = vec![
                RM_PROCESS_INFO {
                    process: RM_UNIQUE_PROCESS {
                        dw_process_id: 0,
                        process_start_time: FILETIME {
                            dw_low_date_time: 0,
                            dw_high_date_time: 0,
                        },
                    },
                    str_app_name: [0u16; CCH_RM_MAX_APP_NAME + 1],
                    str_service_short_name: [0u16; CCH_RM_MAX_SVC_NAME + 1],
                    application_type: 0,
                    app_status: 0,
                    ts_session_id: 0,
                    b_restartable: 0,
                };
                count as usize
            ];
            list_rc = RmGetList(
                session,
                &mut needed,
                &mut count,
                infos.as_mut_ptr(),
                &mut reboot_reasons,
            );
            if list_rc == 0 {
                for info in infos.into_iter().take(count as usize) {
                    let kind = match info.application_type {
                        1 => "Main Window",
                        2 => "Window",
                        3 => "Windows Service",
                        4 => "Explorer",
                        5 => "Console",
                        1000 => "Critical System",
                        _ => "Background Process",
                    }
                    .to_string();
                    out.push(LockingProcessDto {
                        pid: info.process.dw_process_id,
                        app_name: from_wide_slice(&info.str_app_name),
                        service_name: from_wide_slice(&info.str_service_short_name),
                        app_kind: kind,
                        restartable: info.b_restartable != 0,
                    });
                }
            }
        }

        RmEndSession(session);
        if list_rc != 0 && list_rc != ERROR_MORE_DATA {
            return Err(format!("RmGetList failed with code {}", list_rc));
        }
        Ok(out)
    }
}

fn collect_sample_files_for_lock_check(dir: &Path, out: &mut Vec<PathBuf>, cap: usize) {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        if out.len() >= cap {
            break;
        }
        let Ok(entries) = query_directory_nt(&cur) else {
            continue;
        };
        for e in entries {
            if out.len() >= cap {
                break;
            }
            let p = cur.join(&e.name);
            if e.is_dir() {
                if !e.is_reparse_point() {
                    stack.push(p);
                }
            } else {
                out.push(p);
            }
        }
    }
}

pub fn terminate_locking_process(pid: u32) -> Result<(), String> {
    if pid <= 4 || pid == std::process::id() {
        return Err("Refusing to terminate system kernel or DiskForge itself.".into());
    }
    const PROCESS_TERMINATE: u32 = 0x0001;
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if h.is_null() {
            return Err(format!(
                "Cannot open PID {} for termination (Win32 error {}). May require Admin.",
                pid,
                GetLastError()
            ));
        }
        let _guard = HandleGuard(h);
        if TerminateProcess(h, 1) == 0 {
            return Err(format!(
                "TerminateProcess failed for PID {} (Win32 error {}).",
                pid,
                GetLastError()
            ));
        }
    }
    Ok(())
}
