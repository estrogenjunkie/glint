//! What reading Git's status asks of Windows: no console window, ending Git together with what it
//! started (Git for Windows' `cmd\git.exe` starts the real program), and SHA-256.

use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::process::{Child, Command};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicAccountingInformation, JobObjectExtendedLimitInformation,
    QueryInformationJobObject, SetInformationJobObject, TerminateJobObject, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

pub(super) use crate::details::Sha256;

pub fn prepare(c: &mut Command) {
    c.creation_flags(CREATE_NO_WINDOW.0);
}

/// A job object holding a program and all it starts. Closing it ends whatever is left in it, so
/// nothing outlives Glint.
pub struct Tree(Option<HANDLE>);

impl Tree {
    pub fn of(child: &Child) -> Tree {
        // SAFETY: a fresh unnamed job object with a properly sized limit struct; the handle of a
        // child not yet waited for is valid.
        let job = unsafe {
            CreateJobObjectW(None, PCWSTR::null()).ok().inspect(|&job| {
                let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let size = std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32;
                let _ = SetInformationJobObject(job, JobObjectExtendedLimitInformation, &info as *const _ as *const _, size);
                let _ = AssignProcessToJobObject(job, HANDLE(child.as_raw_handle()));
            })
        };
        Tree(job)
    }

    pub fn kill(&self, child: &mut Child) {
        if let Some(job) = self.0 {
            // SAFETY: our own job handle.
            unsafe {
                let _ = TerminateJobObject(job, 1);
            }
            // Ending takes a moment, and until then they hold their folder (a drive being ejected).
            for _ in 0..200 {
                let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
                let size = std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32;
                // SAFETY: our own job handle and a properly sized struct.
                let asked = unsafe { QueryInformationJobObject(Some(job), JobObjectBasicAccountingInformation, &mut info as *mut _ as *mut _, size, None) };
                if asked.is_err() || info.ActiveProcesses == 0 {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
        let _ = child.kill();
    }
}

impl Drop for Tree {
    fn drop(&mut self) {
        if let Some(job) = self.0 {
            // SAFETY: our own job handle, closed once.
            unsafe {
                let _ = CloseHandle(job);
            }
        }
    }
}
