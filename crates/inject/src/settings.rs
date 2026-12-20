//! Panel appearance settings (port of scripts/ui-settings.mjs).

use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde_json::Value;

/// Largest settings file / binding payload accepted, in bytes.
pub const MAX_UI_SETTINGS_BYTES: usize = 4096;

const LAYOUTS: [&str; 4] = ["default", "terminal", "blueprint", "editorial"];
const THEMES: [&str; 10] = [
    "white", "glass", "olive", "sketch", "trail", "graphite", "mist", "chalk", "botanic", "smoke",
];

/// Normalized settings: `{schemaVersion: 2, layout, theme}`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UiSettings {
    pub layout: &'static str,
    pub theme: &'static str,
}

impl UiSettings {
    /// JSON with the same key order as the JS `JSON.stringify(normalizeUiSettings(..))`.
    pub fn to_json(self) -> String {
        format!(
            r#"{{"schemaVersion":2,"layout":"{}","theme":"{}"}}"#,
            self.layout, self.theme
        )
    }
}

/// normalizeUiSettings: non-objects (and arrays) are rejected, unknown values fall back.
pub fn normalize(value: &Value) -> Option<UiSettings> {
    let object = value.as_object()?;
    let pick = |key: &str, allowed: &[&'static str]| -> &'static str {
        let given = object.get(key).and_then(Value::as_str);
        allowed
            .iter()
            .copied()
            .find(|item| Some(*item) == given)
            .unwrap_or(allowed[0])
    };
    Some(UiSettings {
        layout: pick("layout", &LAYOUTS),
        theme: pick("theme", &THEMES),
    })
}

/// CODEX_USAGE_UI_SETTINGS_PATH (made absolute), else %LOCALAPPDATA%\CodexUsageMonitor\ui-settings.json.
pub fn default_settings_path() -> PathBuf {
    if let Some(custom) = std::env::var_os("CODEX_USAGE_UI_SETTINGS_PATH").filter(|v| !v.is_empty())
    {
        let custom = PathBuf::from(custom);
        return std::path::absolute(&custom).unwrap_or(custom);
    }
    // The JS throws without LOCALAPPDATA; the Rust API has no error path, so fall back.
    let base = std::env::var_os("LOCALAPPDATA")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("AppData").join("Local"))
        })
        .unwrap_or_else(std::env::temp_dir);
    base.join("CodexUsageMonitor").join("ui-settings.json")
}

/// readUiSettingsFile: missing, oversized or malformed files read as None; other I/O errors fail.
pub fn read_settings_file(file: &Path) -> Result<Option<UiSettings>, String> {
    let meta = match fs::metadata(file) {
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("无法读取界面设置 {}：{e}", file.display())),
    };
    if !meta.is_file() || meta.len() > MAX_UI_SETTINGS_BYTES as u64 {
        return Ok(None);
    }
    let bytes = match fs::read(file) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("无法读取界面设置 {}：{e}", file.display())),
    };
    match serde_json::from_str::<Value>(&String::from_utf8_lossy(&bytes)) {
        Ok(value) => Ok(normalize(&value)),
        Err(_) => Ok(None),
    }
}

/// createUiSettingsStore: the current settings plus atomic saves to one file.
pub struct SettingsStore {
    path: PathBuf,
    current: Option<UiSettings>,
}

impl SettingsStore {
    pub fn open(path: &Path) -> Result<SettingsStore, String> {
        Ok(SettingsStore {
            path: path.to_path_buf(),
            current: read_settings_file(path)?,
        })
    }

    /// `JSON.stringify(store.current)`: the settings object or `null`.
    pub fn current_json(&self) -> String {
        self.current
            .map_or_else(|| "null".to_string(), |s| s.to_json())
    }

    /// Normalize and persist. Unchanged settings are not rewritten. Like the JS,
    /// `current` changes before the write, even if the write then fails.
    pub fn save(&mut self, value: &Value) -> Result<(), String> {
        let next = normalize(value).ok_or_else(|| "Invalid theme settings".to_string())?;
        if Some(next) == self.current {
            return Ok(());
        }
        self.current = Some(next);
        write_atomic(&self.path, &(next.to_json() + "\n"))
    }
}

fn write_atomic(path: &Path, content: &str) -> Result<(), String> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .map_err(|e| format!("无法创建设置目录 {}：{e}", parent.display()))?;
    }
    let mut temp = OsString::from(path.as_os_str());
    temp.push(format!(".{}.tmp", std::process::id()));
    let temp = PathBuf::from(temp);
    let result = fs::write(&temp, content).and_then(|_| fs::rename(&temp, path));
    let _ = fs::remove_file(&temp);
    result.map_err(|e| format!("无法保存界面设置 {}：{e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("cum-inject-test-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn normalize_matches_js() {
        assert_eq!(normalize(&json!(null)), None);
        assert_eq!(normalize(&json!([1])), None);
        assert_eq!(normalize(&json!("x")), None);
        let s = normalize(&json!({"layout": "terminal", "theme": "mist", "extra": 1})).unwrap();
        assert_eq!(
            s.to_json(),
            r#"{"schemaVersion":2,"layout":"terminal","theme":"mist"}"#
        );
        let s = normalize(&json!({"layout": "nope", "theme": 3})).unwrap();
        assert_eq!(
            s,
            UiSettings {
                layout: "default",
                theme: "white"
            }
        );
    }

    #[test]
    fn read_rules() {
        let dir = temp_dir("read");
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("ui-settings.json");
        assert_eq!(read_settings_file(&file).unwrap(), None);
        fs::write(&file, "{bad json").unwrap();
        assert_eq!(read_settings_file(&file).unwrap(), None);
        fs::write(&file, r#"{"theme":"olive"}"#).unwrap();
        assert_eq!(read_settings_file(&file).unwrap().unwrap().theme, "olive");
        let big = format!(
            r#"{{"theme":"olive","pad":"{}"}}"#,
            "x".repeat(MAX_UI_SETTINGS_BYTES)
        );
        fs::write(&file, big).unwrap();
        assert_eq!(read_settings_file(&file).unwrap(), None);
        // A directory is not a settings file.
        assert_eq!(read_settings_file(&dir).unwrap(), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_is_atomic_and_skips_unchanged() {
        let dir = temp_dir("save");
        let file = dir.join("nested").join("ui-settings.json");
        let mut store = SettingsStore::open(&file).unwrap();
        assert_eq!(store.current_json(), "null");
        assert!(store.save(&json!("not an object")).is_err());
        store
            .save(&json!({"layout": "editorial", "theme": "smoke"}))
            .unwrap();
        let text = fs::read_to_string(&file).unwrap();
        assert_eq!(
            text,
            "{\"schemaVersion\":2,\"layout\":\"editorial\",\"theme\":\"smoke\"}\n"
        );
        // Unchanged: no rewrite (prove it by tampering with the file).
        fs::write(&file, "tampered").unwrap();
        store
            .save(&json!({"layout": "editorial", "theme": "smoke"}))
            .unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "tampered");
        store.save(&json!({"theme": "chalk"})).unwrap();
        assert_eq!(read_settings_file(&file).unwrap().unwrap().theme, "chalk");
        let leftovers: Vec<_> = fs::read_dir(file.parent().unwrap()).unwrap().collect();
        assert_eq!(leftovers.len(), 1, "temp file must not remain");
        let _ = fs::remove_dir_all(&dir);
    }
}
