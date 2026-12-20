//! Process listing, command lines and termination without WMI.

use std::ffi::c_void;
use windows::core::PCWSTR;
use windows::Wdk::System::Threading::{NtQueryInformationProcess, PROCESSINFOCLASS};
use windows::Win32::Foundation::{CloseHandle, HANDLE, UNICODE_STRING, WAIT_ABANDONED, WAIT_OBJECT_0};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    CreateMutexW, OpenProcess, ReleaseMutex, TerminateProcess, WaitForSingleObject,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
};

/// ProcessCommandLineInformation (Windows 8.1+).
const PROCESS_COMMAND_LINE_INFORMATION: PROCESSINFOCLASS = PROCESSINFOCLASS(60);

pub struct Process {
    pub pid: u32,
}

pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn from_wide(buffer: &[u16]) -> String {
    let end = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..end])
}

pub fn find_by_name(name: &str) -> Vec<Process> {
    let mut found = Vec::new();
    unsafe {
        let Ok(snapshot) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return found };
        let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(snapshot, &mut entry).is_ok();
        while ok {
            if from_wide(&entry.szExeFile).eq_ignore_ascii_case(name) {
                found.push(Process { pid: entry.th32ProcessID });
            }
            ok = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
    }
    found
}

/// The full command line of another process of this user.
pub fn command_line(pid: u32) -> Option<String> {
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buffer = vec![0u8; 4096];
        let mut needed = 0u32;
        let mut status = NtQueryInformationProcess(
            handle,
            PROCESS_COMMAND_LINE_INFORMATION,
            buffer.as_mut_ptr() as *mut c_void,
            buffer.len() as u32,
            &mut needed,
        );
        if status.is_err() && needed as usize > buffer.len() {
            buffer = vec![0u8; needed as usize];
            status = NtQueryInformationProcess(
                handle,
                PROCESS_COMMAND_LINE_INFORMATION,
                buffer.as_mut_ptr() as *mut c_void,
                buffer.len() as u32,
                &mut needed,
            );
        }
        let _ = CloseHandle(handle);
        if status.is_err() {
            return None;
        }
        let text = &*(buffer.as_ptr() as *const UNICODE_STRING);
        if text.Buffer.is_null() || text.Length == 0 {
            return Some(String::new());
        }
        let chars = std::slice::from_raw_parts(text.Buffer.0, (text.Length / 2) as usize);
        Some(String::from_utf16_lossy(chars))
    }
}

pub fn kill(pid: u32) {
    unsafe {
        if let Ok(handle) = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, false, pid) {
            // TerminateProcess is asynchronous; wait so the process's open
            // files (its logs) are released before anyone tries to delete them.
            if TerminateProcess(handle, 1).is_ok() {
                let _ = WaitForSingleObject(handle, 3000);
            }
            let _ = CloseHandle(handle);
        }
    }
}

/// A named mutex held for the guard's lifetime. The name matches the one
/// start-monitor.ps1 uses, so old and new launchers never start daemons at
/// the same time.
pub struct NamedMutex(HANDLE);

impl NamedMutex {
    pub fn acquire(name: &str, timeout_ms: u32) -> crate::Result<NamedMutex> {
        let name = wide(name);
        unsafe {
            let handle = CreateMutexW(None, false, PCWSTR(name.as_ptr())).map_err(|e| format!("无法创建互斥锁：{e}"))?;
            let wait = WaitForSingleObject(handle, timeout_ms);
            if wait == WAIT_OBJECT_0 || wait == WAIT_ABANDONED {
                Ok(NamedMutex(handle))
            } else {
                let _ = CloseHandle(handle);
                Err("另一个监视器启动操作仍在进行，请稍后再试。".into())
            }
        }
    }
}

impl Drop for NamedMutex {
    fn drop(&mut self) {
        unsafe {
            let _ = ReleaseMutex(self.0);
            let _ = CloseHandle(self.0);
        }
    }
}
