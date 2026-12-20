//! Shortcut installation (port of scripts/install-monitor-launcher.ps1 and the
//! shortcut parts of scripts/post-install.ps1). Contract: docs/ARCHITECTURE.md.

mod icon;

use std::ffi::OsStr;
use std::fs;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows::core::{Interface, HRESULT, PCWSTR};
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED, STGM_READ,
};
use windows::Win32::UI::Shell::{
    IShellLinkW, SHChangeNotify, SHFileOperationW, ShellLink, FOF_ALLOWUNDO, FOF_NOCONFIRMATION,
    FOF_NOERRORUI, FOF_SILENT, FOF_WANTNUKEWARNING, FO_DELETE, SHCNE_DELETE, SHCNE_ID,
    SHCNE_UPDATEITEM, SHCNF_PATHW, SHFILEOPSTRUCTW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// The shortcut name. It replaces the official Codex shortcut on purpose.
pub const SHORTCUT_NAME: &str = "ChatGPT.lnk";
/// Names earlier versions used; retired so only one shortcut remains.
pub const LEGACY_SHORTCUT_NAMES: [&str; 2] = ["Codex 监视器版.lnk", "Codex Usage Monitor.lnk"];
const DESCRIPTION: &str = "启动 Codex 并加载本机用量监视器";
/// The 1.x shortcuts ran wscript.exe with this script in their arguments.
const LEGACY_LAUNCHER_SCRIPT: &str = "launch-codex-monitor-hidden.vbs";

/// Create/replace `ChatGPT.lnk` in each given directory pointing at `exe` (no arguments,
/// working dir = exe's dir, description 启动 Codex 并加载本机用量监视器).
/// An existing `ChatGPT.lnk` that is not ours goes to the Recycle Bin; ours is overwritten.
/// Legacy shortcuts of ours (`Codex Usage Monitor.lnk`, `Codex 监视器版.lnk`) go to the Recycle Bin.
/// Icon: the first of `icon_sources` (PNG) converted to the black single-image ICO at
/// `icon_cache` (see Export-CodexUsageShortcutIcon), else `fallback_icon` (an exe path).
/// Returns the shortcuts written.
pub fn install_shortcuts(
    exe: &Path,
    directories: &[PathBuf],
    icon_sources: &[PathBuf],
    icon_cache: &Path,
    fallback_icon: &Path,
) -> Result<Vec<PathBuf>, String> {
    let exe = full_path(exe);
    if !exe.is_file() {
        return Err(format!("启动程序不存在：{}", exe.display()));
    }
    let working_directory = exe.parent().unwrap_or(Path::new("")).to_path_buf();
    let icon = shortcut_icon(icon_sources, icon_cache, fallback_icon);
    let _com = ComScope::enter()?;

    let mut created = Vec::new();
    for directory in directories {
        let directory = full_path(directory);
        fs::create_dir_all(&directory)
            .map_err(|e| format!("无法创建快捷方式目录：{}（{e}）", directory.display()))?;
        let shortcut = directory.join(SHORTCUT_NAME);
        // A shortcut we created before (any version) is simply overwritten. Anything
        // else already using the name, such as the official ChatGPT shortcut, goes to
        // the Recycle Bin so the user can restore it.
        if shortcut.is_file() && !is_own_shortcut(&shortcut, &exe) {
            move_to_recycle_bin(&shortcut)?;
        }
        write_shortcut(&shortcut, &exe, "", &working_directory, &icon)
            .map_err(|e| format!("无法创建快捷方式：{}（{e}）", shortcut.display()))?;
        notify_shell(SHCNE_UPDATEITEM, &shortcut);

        for legacy in LEGACY_SHORTCUT_NAMES {
            let legacy = directory.join(legacy);
            if legacy.is_file() && is_own_shortcut(&legacy, &exe) {
                move_to_recycle_bin(&legacy)?;
            }
        }
        created.push(shortcut);
    }
    Ok(created)
}

/// Delete `ChatGPT.lnk` (and legacy names) in each directory only if it is ours.
/// Shortcuts that are not ours are left alone. Returns the shortcuts deleted.
pub fn remove_shortcuts(exe: &Path, directories: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    let exe = full_path(exe);
    let _com = ComScope::enter()?;
    let mut removed = Vec::new();
    let mut failures = Vec::new();
    for directory in directories {
        let directory = full_path(directory);
        for name in std::iter::once(SHORTCUT_NAME).chain(LEGACY_SHORTCUT_NAMES) {
            let path = directory.join(name);
            if !path.is_file() || !is_own_shortcut(&path, &exe) {
                continue;
            }
            match fs::remove_file(&path) {
                Ok(()) => {
                    notify_shell(SHCNE_DELETE, &path);
                    removed.push(path);
                }
                Err(e) => failures.push(format!("{}（{e}）", path.display())),
            }
        }
    }
    if failures.is_empty() {
        Ok(removed)
    } else {
        Err(format!("无法删除快捷方式：{}", failures.join("；")))
    }
}

/// Ours: target is `exe` (case-insensitive), or the 1.x form (wscript.exe with
/// `launch-codex-monitor-hidden.vbs` in the arguments).
pub fn is_own_shortcut(path: &Path, exe: &Path) -> bool {
    let Ok(_com) = ComScope::enter() else {
        return false;
    };
    let Ok((target, arguments)) = read_shortcut(path) else {
        return false;
    };
    if same_path(&target, &full_path(exe)) {
        return true;
    }
    let is_wscript = target
        .file_name()
        .is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case("wscript.exe"));
    is_wscript && arguments.to_lowercase().contains(LEGACY_LAUNCHER_SCRIPT)
}

/// Move a file to the Recycle Bin (silently, no confirmation). Never deletes
/// permanently: if the file cannot be recycled, Windows asks first.
pub fn move_to_recycle_bin(path: &Path) -> Result<(), String> {
    let path = full_path(path);
    if !path.exists() {
        return Err(format!("文件不存在：{}", path.display()));
    }
    let _com = ComScope::enter()?;
    // pFrom is a list: each path NUL-terminated, the list ends with another NUL.
    let mut from = wide(path.as_os_str());
    from.push(0);
    let flags =
        FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI | FOF_WANTNUKEWARNING;
    let mut operation = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: flags.0 as u16,
        ..Default::default()
    };
    let code = unsafe { SHFileOperationW(&mut operation) };
    if code != 0 {
        return Err(format!(
            "无法将文件移到回收站：{}（代码 0x{code:X}）",
            path.display()
        ));
    }
    if operation.fAnyOperationsAborted.as_bool() || path.exists() {
        return Err(format!("未能将文件移到回收站：{}", path.display()));
    }
    Ok(())
}

/// Icon location for the shortcut: a valid cached ICO, else one exported from the
/// first usable source, else `fallback_icon` (index 0 in every case).
fn shortcut_icon(icon_sources: &[PathBuf], icon_cache: &Path, fallback_icon: &Path) -> PathBuf {
    let cache = full_path(icon_cache);
    if icon::is_usable_icon(&cache) {
        return cache;
    }
    for source in icon_sources {
        if icon::export_shortcut_icon(source, &cache) {
            break;
        }
    }
    if icon::is_usable_icon(&cache) {
        cache
    } else {
        full_path(fallback_icon)
    }
}

fn write_shortcut(
    path: &Path,
    target: &Path,
    arguments: &str,
    working_directory: &Path,
    icon: &Path,
) -> windows::core::Result<()> {
    let target = wide(target.as_os_str());
    let arguments = wide(OsStr::new(arguments));
    let directory = wide(working_directory.as_os_str());
    let description = wide(OsStr::new(DESCRIPTION));
    let icon = wide(icon.as_os_str());
    let file = wide(path.as_os_str());
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.SetPath(PCWSTR(target.as_ptr()))?;
        link.SetArguments(PCWSTR(arguments.as_ptr()))?;
        link.SetWorkingDirectory(PCWSTR(directory.as_ptr()))?;
        link.SetDescription(PCWSTR(description.as_ptr()))?;
        link.SetIconLocation(PCWSTR(icon.as_ptr()), 0)?;
        link.SetShowCmd(SW_SHOWNORMAL)?;
        link.cast::<IPersistFile>()?
            .Save(PCWSTR(file.as_ptr()), true)
    }
}

/// Target path and arguments of a `.lnk` file.
fn read_shortcut(path: &Path) -> windows::core::Result<(PathBuf, String)> {
    let file = wide(path.as_os_str());
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        link.cast::<IPersistFile>()?
            .Load(PCWSTR(file.as_ptr()), STGM_READ)?;
        let mut target = vec![0u16; 32768];
        // S_FALSE (no path, e.g. a shell-namespace target) leaves the buffer empty.
        link.GetPath(&mut target, std::ptr::null_mut(), 0)?;
        let mut arguments = vec![0u16; 32768];
        link.GetArguments(&mut arguments)?;
        Ok((PathBuf::from(from_wide(&target)), from_wide(&arguments)))
    }
}

fn notify_shell(event: SHCNE_ID, path: &Path) {
    let path = wide(path.as_os_str());
    unsafe { SHChangeNotify(event, SHCNF_PATHW, Some(path.as_ptr().cast()), None) };
}

/// Absolute form without the `\\?\` prefix, which the shell APIs do not accept.
fn full_path(path: &Path) -> PathBuf {
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path
    }
}

fn same_path(a: &Path, b: &Path) -> bool {
    if a.as_os_str().is_empty() || b.as_os_str().is_empty() {
        return false;
    }
    let (a, b) = (full_path(a), full_path(b));
    if a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase() {
        return true;
    }
    // Same file under another spelling (8.3 names, links).
    matches!((fs::canonicalize(&a), fs::canonicalize(&b)), (Ok(x), Ok(y)) if x == y)
}

/// NUL-terminated UTF-16.
fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain(std::iter::once(0)).collect()
}

fn from_wide(buffer: &[u16]) -> String {
    let end = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
    String::from_utf16_lossy(&buffer[..end])
}

/// COM for the current thread; uninitialised on drop if this scope started it.
struct ComScope(bool);

impl ComScope {
    fn enter() -> Result<ComScope, String> {
        let hr: HRESULT = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr.is_ok() {
            Ok(ComScope(true))
        } else if hr == RPC_E_CHANGED_MODE {
            // Already initialised as MTA by the caller; the shell objects work there too.
            Ok(ComScope(false))
        } else {
            Err(format!("无法初始化 COM（0x{:08X}）", hr.0 as u32))
        }
    }
}

impl Drop for ComScope {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

#[cfg(test)]
mod tests;
