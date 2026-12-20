//! Locating Codex Desktop and launching it with a loopback CDP port.

use crate::process::{self, wide};
use crate::Result;
use std::path::{Path, PathBuf};
use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, E_ACCESSDENIED};
use windows::Win32::Storage::Packaging::Appx::{GetPackagePathByFullName, GetPackagesByPackageFamily};
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, RegSetKeyValueW, HKEY, HKEY_CURRENT_USER, KEY_READ,
    REG_SZ, RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ,
};
use windows::Win32::UI::Shell::{ApplicationActivationManager, IApplicationActivationManager, AO_NOERRORUI};

/// The Microsoft Store package family of Codex Desktop.
const DEFAULT_PACKAGE_FAMILY: &str = "OpenAI.Codex_2p2nqsd0c76g0";
const PACKAGE_REPOSITORY: &str =
    r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\Repository\Packages";

struct Package {
    full_name: String,
    family: String,
    path: PathBuf,
}

/// A user variable set by the installer for non-Store Codex. Read it from the
/// registry too: Explorer may have started us before it saw the change.
fn user_variable(name: &str) -> Option<String> {
    if let Some(value) = std::env::var(name).ok().filter(|v| !v.is_empty()) {
        return Some(value);
    }
    let (key, name) = (wide("Environment"), wide(name));
    let mut buffer = vec![0u16; 1024];
    let mut size = (buffer.len() * 2) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(name.as_ptr()),
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
            None,
            Some(buffer.as_mut_ptr() as *mut _),
            Some(&mut size),
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }
    let text = String::from_utf16_lossy(&buffer[..(size as usize / 2)]);
    Some(text.trim_end_matches('\0').to_string()).filter(|v| !v.is_empty())
}

fn package_path(full_name: &str) -> Option<PathBuf> {
    let name = HSTRING::from(full_name);
    let mut length = 0u32;
    unsafe {
        if GetPackagePathByFullName(&name, &mut length, None) != ERROR_INSUFFICIENT_BUFFER {
            return None;
        }
        let mut buffer = vec![0u16; length as usize];
        if GetPackagePathByFullName(&name, &mut length, Some(PWSTR(buffer.as_mut_ptr()))) != ERROR_SUCCESS {
            return None;
        }
        let end = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
        Some(PathBuf::from(String::from_utf16_lossy(&buffer[..end])))
    }
}

fn packages_in_family(family: &str) -> Vec<String> {
    let family_name = HSTRING::from(family);
    let (mut count, mut length) = (0u32, 0u32);
    unsafe {
        let status = GetPackagesByPackageFamily(&family_name, &mut count, None, &mut length, None);
        if status != ERROR_INSUFFICIENT_BUFFER || count == 0 {
            return Vec::new();
        }
        let mut names = vec![PWSTR::null(); count as usize];
        let mut buffer = vec![0u16; length as usize];
        let status = GetPackagesByPackageFamily(
            &family_name,
            &mut count,
            Some(names.as_mut_ptr()),
            &mut length,
            Some(PWSTR(buffer.as_mut_ptr())),
        );
        if status != ERROR_SUCCESS {
            return Vec::new();
        }
        names.iter().filter_map(|n| n.to_string().ok()).collect()
    }
}

/// Packages registered for this user whose name starts with `prefix`, read
/// from the AppModel repository: covers other Codex channels and publishers.
fn registered_packages(prefix: &str) -> Vec<String> {
    let mut found = Vec::new();
    let path = wide(PACKAGE_REPOSITORY);
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(path.as_ptr()), None, KEY_READ, &mut key) != ERROR_SUCCESS {
            return found;
        }
        let mut index = 0u32;
        loop {
            let mut name = [0u16; 256];
            let mut length = name.len() as u32;
            let status = RegEnumKeyExW(key, index, Some(PWSTR(name.as_mut_ptr())), &mut length, None, None, None, None);
            if status != ERROR_SUCCESS {
                break;
            }
            let full_name = String::from_utf16_lossy(&name[..length as usize]);
            if full_name.to_ascii_lowercase().starts_with(&prefix.to_ascii_lowercase()) {
                found.push(full_name);
            }
            index += 1;
        }
        let _ = RegCloseKey(key);
    }
    found
}

/// "Name_1.2.3.4_x64__publisher" -> ("Name_publisher", version)
fn parse_full_name(full_name: &str) -> Option<(String, Vec<u32>)> {
    let parts: Vec<&str> = full_name.split('_').collect();
    if parts.len() < 5 {
        return None;
    }
    let version = parts[1].split('.').map(|n| n.parse().unwrap_or(0)).collect();
    Some((format!("{}_{}", parts[0], parts[parts.len() - 1]), version))
}

fn find_package() -> Option<Package> {
    let family = user_variable("CODEX_USAGE_APP_PACKAGE_FAMILY").unwrap_or_else(|| DEFAULT_PACKAGE_FAMILY.into());
    let mut names = packages_in_family(&family);
    if names.is_empty() {
        let prefix = user_variable("CODEX_USAGE_APP_PACKAGE_NAME").unwrap_or_else(|| "OpenAI.Codex".into());
        names = registered_packages(&format!("{prefix}_"));
    }
    let mut best: Option<(Vec<u32>, Package)> = None;
    for full_name in names {
        let Some((family, version)) = parse_full_name(&full_name) else { continue };
        let Some(path) = package_path(&full_name) else { continue };
        if !path.join("app").join("ChatGPT.exe").exists() {
            continue;
        }
        if best.as_ref().is_none_or(|(v, _)| version > *v) {
            best = Some((version, Package { full_name, family, path }));
        }
    }
    best.map(|(_, package)| package)
}

/// The Application Id of ChatGPT.exe in the package manifest.
fn application_id(package: &Package) -> String {
    let manifest = std::fs::read_to_string(package.path.join("AppxManifest.xml")).unwrap_or_default();
    let attribute = |element: &str, name: &str| -> Option<String> {
        let start = element.find(&format!(" {name}=\""))? + name.len() + 3;
        Some(element[start..].split('"').next()?.to_string())
    };
    let applications: Vec<&str> = manifest.split("<Application ").skip(1).map(|s| s.split('>').next().unwrap_or("")).collect();
    applications
        .iter()
        .find(|a| attribute(a, "Executable").is_some_and(|e| e.to_ascii_lowercase().ends_with("chatgpt.exe")))
        .or(applications.first())
        .and_then(|a| attribute(a, "Id"))
        .unwrap_or_else(|| "App".into())
}

fn non_store_desktop() -> Option<PathBuf> {
    if let Some(path) = user_variable("CODEX_USAGE_DESKTOP_PATH") {
        return Some(PathBuf::from(path)).filter(|p| p.exists());
    }
    let mut candidates = Vec::new();
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        for dir in [r"Programs\ChatGPT", r"Programs\OpenAI Codex", r"Programs\OpenAI\Codex"] {
            candidates.push(Path::new(&local).join(dir).join("ChatGPT.exe"));
        }
    }
    for root in ["ProgramFiles", "ProgramFiles(x86)"].iter().filter_map(std::env::var_os) {
        for dir in ["ChatGPT", "OpenAI Codex", r"OpenAI\Codex"] {
            candidates.push(Path::new(&root).join(dir).join("ChatGPT.exe"));
        }
    }
    candidates.into_iter().find(|p| p.exists())
}

/// Ports on the command lines of running ChatGPT.exe processes.
pub fn process_cdp_ports() -> Vec<u16> {
    let mut ports = Vec::new();
    for process in process::find_by_name("ChatGPT.exe") {
        let Some(line) = process::command_line(process.pid) else { continue };
        let mut rest = line.as_str();
        while let Some(at) = rest.find("--remote-debugging-port") {
            rest = &rest[at + "--remote-debugging-port".len()..];
            let digits: String = rest.trim_start_matches(['=', ' ']).chars().take_while(char::is_ascii_digit).collect();
            if let Ok(port) = digits.parse::<u16>() {
                if port >= 1024 && !ports.contains(&port) {
                    ports.push(port);
                }
            }
        }
    }
    ports
}

pub fn launch(port: u16) -> Result<()> {
    let arguments = [
        format!("--remote-debugging-port={port}"),
        "--remote-debugging-address=127.0.0.1".into(),
        format!("--remote-allow-origins=http://127.0.0.1:{port}"),
    ];
    if let Some(path) = user_variable("CODEX_USAGE_DESKTOP_PATH").map(PathBuf::from) {
        if !path.exists() {
            return Err(format!("CODEX_USAGE_DESKTOP_PATH 不存在：{}", path.display()));
        }
        return spawn_desktop(&path, &arguments);
    }
    if let Some(package) = find_package() {
        let aumid = user_variable("CODEX_USAGE_APP_USER_MODEL_ID")
            .unwrap_or_else(|| format!("{}!{}", package.family, application_id(&package)));
        return activate(&aumid, &arguments.join(" "));
    }
    if let Some(path) = non_store_desktop() {
        return spawn_desktop(&path, &arguments);
    }
    Err("未找到 Codex 客户端。请先安装官方 Codex。".into())
}

fn spawn_desktop(path: &Path, arguments: &[String]) -> Result<()> {
    std::process::Command::new(path)
        .args(arguments)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("无法启动 {}：{e}", path.display()))
}

/// Store apps cannot be started by path; ask Windows to activate the package
/// entry, passing the debug flags as its arguments.
fn activate(aumid: &str, arguments: &str) -> Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let manager: IApplicationActivationManager =
            CoCreateInstance(&ApplicationActivationManager, None, CLSCTX_LOCAL_SERVER)
                .map_err(|e| format!("无法创建应用激活服务：{e}"))?;
        match manager.ActivateApplication(&HSTRING::from(aumid), &HSTRING::from(arguments), AO_NOERRORUI) {
            Ok(_) => Ok(()),
            Err(e) if e.code() == E_ACCESSDENIED => Err(format!(
                "Windows 拒绝启动 Codex（拒绝访问，{aumid}）。\n\n如果装有腾讯电脑管家、360 等安全软件，请把本程序加入信任区后重试。"
            )),
            Err(e) => Err(format!("启动 Codex 失败（{aumid}）：{e}")),
        }
    }
}

/// What `--install` found, for the shortcut icon.
pub enum Installation {
    Store { path: PathBuf },
    Desktop(PathBuf),
}

impl Installation {
    /// PNGs to turn into the black shortcut icon, best first
    /// (install-monitor-launcher.ps1 order).
    pub fn icon_sources(&self) -> Vec<PathBuf> {
        match self {
            Installation::Store { path } => [
                "Square44x44Logo.targetsize-256_altform-unplated.png",
                "Square44x44Logo.targetsize-256_altform-lightunplated.png",
                "Square150x150Logo.scale-200.png",
            ]
            .iter()
            .map(|name| path.join("assets").join(name))
            .collect(),
            Installation::Desktop(_) => Vec::new(),
        }
    }

    /// The Codex executable, whose embedded icon is the fallback.
    pub fn executable(&self) -> PathBuf {
        match self {
            Installation::Store { path } => path.join("app").join("ChatGPT.exe"),
            Installation::Desktop(path) => path.clone(),
        }
    }
}

pub fn installation() -> Option<Installation> {
    if let Some(path) = user_variable("CODEX_USAGE_DESKTOP_PATH").map(PathBuf::from).filter(|p| p.exists()) {
        return Some(Installation::Desktop(path));
    }
    if let Some(package) = find_package() {
        return Some(Installation::Store { path: package.path });
    }
    non_store_desktop().map(Installation::Desktop)
}

/// Saves a non-Store Codex location as the CODEX_USAGE_DESKTOP_PATH user
/// variable, as post-install.ps1 did; launch() reads it from the registry.
pub fn remember_desktop_path(path: &Path) -> Result<()> {
    let (key, name) = (wide("Environment"), wide("CODEX_USAGE_DESKTOP_PATH"));
    let value = wide(&path.to_string_lossy());
    let status = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            PCWSTR(key.as_ptr()),
            PCWSTR(name.as_ptr()),
            REG_SZ.0,
            Some(value.as_ptr() as *const _),
            (value.len() * 2) as u32,
        )
    };
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(format!("无法保存 Codex 路径：{status:?}"))
    }
}

/// One-line summary for --diagnose.
pub fn describe() -> String {
    match find_package() {
        Some(package) => format!(
            "codex:   Store {} at {}\naumid:   {}!{}",
            package.full_name,
            package.path.display(),
            package.family,
            application_id(&package)
        ),
        None => match non_store_desktop() {
            Some(path) => format!("codex:   non-Store {}", path.display()),
            None => "codex:   not found".into(),
        },
    }
}
