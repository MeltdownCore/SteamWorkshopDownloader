//! App data paths and small persisted settings. No passwords or secrets are stored here.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub save_dir: Option<String>,
    #[serde(default)]
    pub account_name: String,
    /// Also copy each downloaded item into the Steam Workshop folder.
    #[serde(default)]
    pub install_to_steam: bool,
    /// Check GitHub for a newer app version when the app starts.
    #[serde(default = "default_true")]
    pub auto_check_updates: bool,
}

fn default_true() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            save_dir: None,
            account_name: String::new(),
            install_to_steam: false,
            auto_check_updates: true,
        }
    }
}

/// Directory owned by the app for SteamCMD and settings.
pub fn app_data_dir() -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            if !local.is_empty() {
                return PathBuf::from(local).join("SteamWorkshopDownloader");
            }
        }
    }
    #[cfg(not(windows))]
    {
        if let Some(data) = std::env::var_os("XDG_DATA_HOME") {
            if !data.is_empty() {
                return PathBuf::from(data).join("SteamWorkshopDownloader");
            }
        }
        if let Some(home) = std::env::var_os("HOME") {
            if !home.is_empty() {
                return PathBuf::from(home)
                    .join(".local")
                    .join("share")
                    .join("SteamWorkshopDownloader");
            }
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
            home_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("Downloads")
        })
        .join("Steam Workshop Items")
}

fn home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    let key = "USERPROFILE";
    #[cfg(not(windows))]
    let key = "HOME";
    std::env::var_os(key)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

#[cfg(windows)]
pub fn downloads_dir() -> Option<PathBuf> {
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
pub fn downloads_dir() -> Option<PathBuf> {
    let home = home_dir()?;
    let config_home = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    if let Ok(text) = fs::read_to_string(config_home.join("user-dirs.dirs")) {
        if let Some(dir) = parse_xdg_download_dir(&text, &home) {
            return Some(dir);
        }
    }
    Some(home.join("Downloads"))
}

/// Read `XDG_DOWNLOAD_DIR` from an XDG `user-dirs.dirs` file.
#[cfg(any(not(windows), test))]
fn parse_xdg_download_dir(text: &str, home: &Path) -> Option<PathBuf> {
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('#') {
            continue;
        }
        let Some(value) = line.strip_prefix("XDG_DOWNLOAD_DIR=") else {
            continue;
        };
        let value = value.trim().trim_matches('"');
        if value.is_empty() || value == "$HOME" || value == "$HOME/" {
            return None;
        }
        let path = if let Some(rel) = value.strip_prefix("$HOME/") {
            home.join(rel)
        } else {
            PathBuf::from(value)
        };
        if path.is_absolute() {
            return Some(path);
        }
    }
    None
}

/// Resolve a path typed by the user. Relative paths are resolved against the current folder.
/// A leading `~/` (or `~`) means the user's home folder.
pub fn resolve_user_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim().trim_matches('"');
    let path = expand_tilde(trimmed, home_dir().as_deref());
    if path.is_absolute() {
        path
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    }
}

fn expand_tilde(raw: &str, home: Option<&Path>) -> PathBuf {
    if let Some(home) = home {
        if raw == "~" {
            return home.to_path_buf();
        }
        if let Some(rest) = raw.strip_prefix("~/") {
            return home.join(rest);
        }
    }
    PathBuf::from(raw)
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
    fn old_settings_files_get_defaults_for_new_fields() {
        let old: Settings =
            serde_json::from_str(r#"{"save_dir":"D:\\Mods","account_name":"bob"}"#).unwrap();
        assert_eq!(old.save_dir.as_deref(), Some(r"D:\Mods"));
        assert_eq!(old.account_name, "bob");
        assert!(!old.install_to_steam);
        assert!(old.auto_check_updates);

        let saved: Settings = serde_json::from_str(
            r#"{"save_dir":null,"account_name":"","install_to_steam":true,"auto_check_updates":false}"#,
        )
        .unwrap();
        assert!(saved.install_to_steam);
        assert!(!saved.auto_check_updates);
    }

    #[test]
    fn resolves_absolute_typed_path() {
        let absolute = if cfg!(windows) {
            r"D:\Mods\Workshop Items"
        } else {
            "/mnt/Mods/Workshop Items"
        };
        let p = resolve_user_path(&format!("  \"{absolute}\"  "));
        assert_eq!(p, PathBuf::from(absolute));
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

    #[test]
    fn expands_leading_tilde_with_home() {
        let home = Path::new(if cfg!(windows) { r"C:\Users\me" } else { "/home/me" });
        assert_eq!(expand_tilde("~", Some(home)), home.to_path_buf());
        assert_eq!(
            expand_tilde("~/Mods/Items", Some(home)),
            home.join("Mods").join("Items")
        );
        assert_eq!(expand_tilde("~other/x", Some(home)), PathBuf::from("~other/x"));
        assert_eq!(expand_tilde("~/Mods", None), PathBuf::from("~/Mods"));
    }

    #[test]
    fn parses_xdg_download_dir() {
        let home = PathBuf::from(if cfg!(windows) { r"C:\Users\me" } else { "/home/me" });
        let text = "# comment\nXDG_DESKTOP_DIR=\"$HOME/Desktop\"\nXDG_DOWNLOAD_DIR=\"$HOME/Downloads\"\n";
        assert_eq!(
            parse_xdg_download_dir(text, &home),
            Some(home.join("Downloads"))
        );
        assert_eq!(
            parse_xdg_download_dir("XDG_DOWNLOAD_DIR=\"$HOME/\"\n", &home),
            None
        );
        let custom = if cfg!(windows) { r"C:\Mods" } else { "/mnt/games/Mods" };
        assert_eq!(
            parse_xdg_download_dir(&format!("XDG_DOWNLOAD_DIR=\"{custom}\"\n"), &home),
            Some(PathBuf::from(custom))
        );
    }
}
