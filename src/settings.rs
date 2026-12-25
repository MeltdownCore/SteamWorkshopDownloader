//! App data paths and small persisted settings. No passwords or secrets are stored here.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub save_dir: Option<String>,
    #[serde(default)]
    pub account_name: String,
}

/// Directory owned by the app for SteamCMD and settings.
pub fn app_data_dir() -> PathBuf {
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        if !local.is_empty() {
            return PathBuf::from(local).join("SteamWorkshopDownloader");
        }
    }
    std::env::temp_dir().join("SteamWorkshopDownloader")
}

pub fn steamcmd_dir() -> PathBuf {
    app_data_dir().join("steamcmd")
}

fn settings_path() -> PathBuf {
    app_data_dir().join("settings.json")
}

pub fn load_settings() -> Settings {
    let path = settings_path();
    fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<Settings>(&text).ok())
        .unwrap_or_default()
}

pub fn save_settings(settings: &Settings) {
    let path = settings_path();
    if let Some(parent) = path.parent() {
        if fs::create_dir_all(parent).is_err() {
            return;
        }
    }
    if let Ok(text) = serde_json::to_string_pretty(settings) {
        let _ = fs::write(path, text);
    }
}

/// A good default destination: the user's Downloads folder plus an app subfolder.
/// The folder is created when the first download starts.
pub fn default_save_dir() -> PathBuf {
    downloads_dir()
        .unwrap_or_else(|| {
            std::env::var_os("USERPROFILE")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."))
                .join("Downloads")
        })
        .join("Steam Workshop Items")
}

#[cfg(windows)]
fn downloads_dir() -> Option<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{SHGetKnownFolderPath, FOLDERID_Downloads, KF_FLAG_DEFAULT};

    unsafe {
        let mut ptr = std::ptr::null_mut::<u16>();
        let hr = SHGetKnownFolderPath(
            &FOLDERID_Downloads,
            KF_FLAG_DEFAULT as u32,
            std::ptr::null_mut(),
            &mut ptr,
        );
        if hr < 0 || ptr.is_null() {
            return None;
        }
        let mut len = 0usize;
        while *ptr.add(len) != 0 {
            len += 1;
        }
        let path = OsString::from_wide(std::slice::from_raw_parts(ptr, len));
        CoTaskMemFree(ptr as _);
        let path = PathBuf::from(path);
        if path.as_os_str().is_empty() {
            None
        } else {
            Some(path)
        }
    }
}

#[cfg(not(windows))]
fn downloads_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join("Downloads"))
}

/// Resolve a path typed by the user. Relative paths are resolved against the current folder.
pub fn resolve_user_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim().trim_matches('"');
    let path = PathBuf::from(trimmed);
    if path.is_absolute() {
        path
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    }
}

/// True when `path` is an existing directory, or can be created as a directory.
pub fn path_looks_usable(path: &Path) -> bool {
    if path.exists() {
        path.is_dir()
    } else {
        // Walk up to the nearest existing parent and make sure it is a folder.
        let mut current = path.parent();
        while let Some(parent) = current {
            if parent.exists() {
                return parent.is_dir();
            }
            current = parent.parent();
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_absolute_typed_path() {
        let p = resolve_user_path("  \"D:\\Mods\\Workshop Items\"  ");
        assert_eq!(p, PathBuf::from("D:\\Mods\\Workshop Items"));
    }

    #[test]
    fn rejects_file_as_save_folder() {
        let file = std::env::temp_dir().join(format!("wsd-file-check-{}.tmp", std::process::id()));
        fs::write(&file, b"x").unwrap();
        assert!(!path_looks_usable(&file));
        let _ = fs::remove_file(file);
        assert!(path_looks_usable(&std::env::temp_dir().join("wsd-new-dir-check")));
    }

    #[test]
    fn default_save_dir_ends_with_app_folder() {
        assert_eq!(
            default_save_dir().file_name().unwrap(),
            "Steam Workshop Items"
        );
    }
}
