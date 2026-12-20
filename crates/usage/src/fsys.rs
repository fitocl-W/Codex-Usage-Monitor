//! File-system side: log discovery, file identity, the session header.

use crate::parse::{header_line, HeaderLine, Meta};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// `discover`: every `rollout-*.jsonl` under `root`, depth-first in the same order as the
/// JS (a stack of directories, entries in directory order). Links are not followed.
pub(crate) fn discover(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    if root.as_os_str().is_empty() || !root.exists() {
        return files;
    }
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            let file = entry.path();
            if kind.is_dir() {
                pending.push(file);
            } else if kind.is_file() && is_rollout_name(&entry.file_name().to_string_lossy()) {
                files.push(file);
            }
        }
    }
    files
}

/// `/^rollout-.*\.jsonl$/i`
fn is_rollout_name(name: &str) -> bool {
    let b = name.as_bytes();
    b.len() >= 14
        && b[..8].eq_ignore_ascii_case(b"rollout-")
        && b[b.len() - 6..].eq_ignore_ascii_case(b".jsonl")
        && !name[8..name.len() - 6].contains(['\n', '\r', '\u{2028}', '\u{2029}'])
}

/// `header`: the first `session_meta` with a UUID id in the first 64 KiB.
pub(crate) fn header(file: &Path) -> Option<Meta> {
    let mut head = Vec::with_capacity(65536);
    fs::File::open(file).ok()?.take(65536).read_to_end(&mut head).ok()?;
    for line in String::from_utf8_lossy(&head).split('\n') {
        match header_line(line) {
            HeaderLine::Skip => {}
            HeaderLine::Found(meta) => return Some(meta),
            HeaderLine::Abort => return None,
        }
    }
    None
}

/// What `fs.statSync` gives the JS: size and `ino`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Stat {
    pub size: u64,
    pub id: FileId,
}

/// File identity, the JS `st.ino`. On Windows Node's `ino` is the NTFS file index; std
/// only exposes it on nightly (`windows_by_handle`), so it is read here with
/// `GetFileInformationByHandle` (kernel32, no extra crate): volume serial + file index.
/// A file deleted and recreated under the same name gets a new index, as in the JS
/// (unlike the creation time, which Windows "tunnels" to a recreated file).
pub(crate) type FileId = (u64, u64);

#[cfg(windows)]
pub(crate) fn stat(path: &Path) -> io::Result<Stat> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;

    #[repr(C)]
    #[derive(Default)]
    struct FileTime(u32, u32);
    #[repr(C)]
    #[derive(Default)]
    struct ByHandleFileInformation {
        attributes: u32,
        creation: FileTime,
        access: FileTime,
        write: FileTime,
        volume_serial: u32,
        size_high: u32,
        size_low: u32,
        links: u32,
        index_high: u32,
        index_low: u32,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetFileInformationByHandle(file: *mut std::ffi::c_void, info: *mut ByHandleFileInformation) -> i32;
    }
    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    const FILE_SHARE_ALL: u32 = 0x7; // read | write | delete: never get in Codex's way

    let file = fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .share_mode(FILE_SHARE_ALL)
        .open(path)?;
    let mut info = ByHandleFileInformation::default();
    // SAFETY: a valid open handle and a correctly laid out out-parameter.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(Stat {
        size: u64::from(info.size_high) << 32 | u64::from(info.size_low),
        id: (
            u64::from(info.volume_serial),
            u64::from(info.index_high) << 32 | u64::from(info.index_low),
        ),
    })
}

#[cfg(unix)]
pub(crate) fn stat(path: &Path) -> io::Result<Stat> {
    use std::os::unix::fs::MetadataExt;
    let m = fs::metadata(path)?;
    Ok(Stat { size: m.len(), id: (m.dev(), m.ino()) })
}

#[cfg(not(any(windows, unix)))]
pub(crate) fn stat(path: &Path) -> io::Result<Stat> {
    Ok(Stat { size: fs::metadata(path)?.len(), id: (0, 0) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rollout_names() {
        assert!(is_rollout_name("rollout-2025-01-01T00-00-00-abc.jsonl"));
        assert!(is_rollout_name("ROLLOUT-x.JSONL"));
        assert!(is_rollout_name("rollout-.jsonl"));
        assert!(!is_rollout_name("rollout.jsonl"));
        assert!(!is_rollout_name("rollout-x.json"));
        assert!(!is_rollout_name("xrollout-x.jsonl"));
    }
}
