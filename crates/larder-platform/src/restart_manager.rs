//! Windows Restart Manager queries.

use std::path::PathBuf;

use async_trait::async_trait;
use larder_core::{ProcessInspector, ProcessUsage, Result};

/// A process reported by the Windows Restart Manager.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessInfo {
    pub pid: u32,
    pub name: Option<String>,
}

/// Queries which processes hold the given files open.
///
/// This only queries; it never terminates processes.
pub struct RestartManagerInspector;

impl RestartManagerInspector {
    /// Lists the processes that currently use any of `paths`.
    pub fn processes_using(&self, paths: &[PathBuf]) -> Result<Vec<ProcessInfo>> {
        imp::processes_using(paths)
    }
}

#[async_trait]
impl ProcessInspector for RestartManagerInspector {
    async fn processes_using(&self, paths: &[PathBuf]) -> Result<Vec<ProcessUsage>> {
        let processes = RestartManagerInspector::processes_using(self, paths)?;
        Ok(processes
            .into_iter()
            .map(|process| ProcessUsage {
                pid: process.pid,
                name: process.name,
            })
            .collect())
    }
}

#[cfg(windows)]
mod imp {
    use std::path::PathBuf;
    use std::ptr;

    use larder_core::{Error, Result};
    use windows_sys::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SUCCESS};
    use windows_sys::Win32::System::RestartManager::{
        CCH_RM_SESSION_KEY, RM_PROCESS_INFO, RmEndSession, RmGetList, RmRegisterResources,
        RmStartSession,
    };

    use super::ProcessInfo;

    pub fn processes_using(paths: &[PathBuf]) -> Result<Vec<ProcessInfo>> {
        if paths.is_empty() {
            return Ok(Vec::new());
        }

        let wide_paths: Vec<Vec<u16>> = paths
            .iter()
            .map(|path| {
                use std::os::windows::ffi::OsStrExt;
                path.as_os_str()
                    .encode_wide()
                    .chain(std::iter::once(0))
                    .collect()
            })
            .collect();
        let path_ptrs: Vec<*const u16> = wide_paths.iter().map(|path| path.as_ptr()).collect();

        let mut session = 0_u32;
        let mut key = vec![0_u16; CCH_RM_SESSION_KEY as usize + 1];
        let status = unsafe { RmStartSession(&mut session, 0, key.as_mut_ptr()) };
        if status != ERROR_SUCCESS {
            return Err(Error::Process(format!(
                "RmStartSession failed with {status}"
            )));
        }
        let _session = SessionGuard(session);

        let status = unsafe {
            RmRegisterResources(
                session,
                path_ptrs.len() as u32,
                path_ptrs.as_ptr(),
                0,
                ptr::null(),
                0,
                ptr::null(),
            )
        };
        if status != ERROR_SUCCESS {
            return Err(Error::Process(format!(
                "RmRegisterResources failed with {status}"
            )));
        }

        let mut needed = 0_u32;
        let mut count = 0_u32;
        let mut reboot_reasons = 0_u32;
        let status = unsafe {
            RmGetList(
                session,
                &mut needed,
                &mut count,
                ptr::null_mut(),
                &mut reboot_reasons,
            )
        };
        if status == ERROR_SUCCESS && needed == 0 {
            return Ok(Vec::new());
        }
        if status != ERROR_MORE_DATA && status != ERROR_SUCCESS {
            return Err(Error::Process(format!("RmGetList failed with {status}")));
        }

        let mut infos: Vec<RM_PROCESS_INFO> =
            (0..needed).map(|_| RM_PROCESS_INFO::default()).collect();
        count = needed;
        let status = unsafe {
            RmGetList(
                session,
                &mut needed,
                &mut count,
                infos.as_mut_ptr(),
                &mut reboot_reasons,
            )
        };
        if status != ERROR_SUCCESS {
            return Err(Error::Process(format!("RmGetList failed with {status}")));
        }
        infos.truncate(count as usize);

        Ok(infos
            .into_iter()
            .map(|info| ProcessInfo {
                pid: info.Process.dwProcessId,
                name: decode(&info.strAppName),
            })
            .collect())
    }

    struct SessionGuard(u32);

    impl Drop for SessionGuard {
        fn drop(&mut self) {
            unsafe {
                RmEndSession(self.0);
            }
        }
    }

    fn decode(buffer: &[u16]) -> Option<String> {
        let end = buffer
            .iter()
            .position(|unit| *unit == 0)
            .unwrap_or(buffer.len());
        if end == 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buffer[..end]))
    }
}

#[cfg(not(windows))]
mod imp {
    use std::path::PathBuf;

    use larder_core::{Error, Result};

    use super::ProcessInfo;

    pub fn processes_using(_paths: &[PathBuf]) -> Result<Vec<ProcessInfo>> {
        Err(Error::Unsupported(
            "Restart Manager is only available on Windows".to_owned(),
        ))
    }
}
