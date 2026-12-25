//! Finds the Steam library folders on this computer and copies downloaded items into
//! Steam's own Workshop folder: `<library>/steamapps/workshop/content/<app>/<item>`.

use std::collections::HashSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::workshop::WorkshopItem;

/// Steam root folders to check, most likely first. Only folders that exist are returned.
pub fn steam_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    #[cfg(windows)]
    {
        if let Some(path) = windows_steam_path() {
            roots.push(PathBuf::from(path));
        }
        if let Some(pf86) = std::env::var_os("ProgramFiles(x86)") {
            roots.push(PathBuf::from(pf86).join("Steam"));
        }
        if let Some(pf) = std::env::var_os("ProgramFiles") {
            roots.push(PathBuf::from(pf).join("Steam"));
        }
    }
    #[cfg(not(windows))]
    {
        if let Some(home) = std::env::var_os("HOME")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
        {
            let data = std::env::var_os("XDG_DATA_HOME")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| home.join(".local").join("share"));
            roots.push(data.join("Steam"));
            roots.push(home.join(".steam").join("steam"));
            roots.push(home.join(".steam").join("root"));
            roots.push(home.join(".local").join("share").join("Steam"));
            roots.push(
                home.join(".var")
                    .join("app")
                    .join("com.valvesoftware.Steam")
                    .join(".local")
                    .join("share")
                    .join("Steam"),
            );
            roots.push(
                home.join("snap")
                    .join("steam")
                    .join("common")
                    .join(".local")
                    .join("share")
                    .join("Steam"),
            );
        }
    }
    let mut seen = HashSet::new();
    let mut existing = Vec::new();
    for root in roots {
        let Some(path) = normalize_dir(&root) else {
            continue;
        };
        if seen.insert(path_key(&path)) {
            existing.push(path);
        }
    }
    existing
}

/// Canonical path without the Windows `\\?\` prefix. `None` if the folder does not exist.
fn normalize_dir(path: &Path) -> Option<PathBuf> {
    let canonical = fs::canonicalize(path).ok()?;
    if !canonical.is_dir() {
        return None;
    }
    let text = canonical.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        if rest.as_bytes().get(1) == Some(&b':') {
            return Some(PathBuf::from(rest.to_string()));
        }
    }
    Some(canonical)
}

fn path_key(path: &Path) -> String {
    let text = path.to_string_lossy().into_owned();
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

/// Parse `libraryfolders.vdf` (old and new Steam formats) and return the library paths.
pub fn parse_library_folders(text: &str) -> Vec<String> {
    let mut paths = Vec::new();
    for (key, value) in parse_vdf_pairs(text) {
        let key_is_path = key == "path";
        let key_is_number = !key.is_empty() && key.bytes().all(|b| b.is_ascii_digit());
        if (key_is_path || key_is_number) && looks_like_path(&value) {
            paths.push(value);
        }
    }
    paths
}

enum VdfToken {
    Str(String),
    Open,
    Close,
}

/// Every key/value string pair in a VDF file, including pairs inside nested blocks.
/// Backslash escapes in strings are resolved.
fn parse_vdf_pairs(text: &str) -> Vec<(String, String)> {
    let mut tokens = Vec::new();
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => {
                let mut token = String::new();
                while let Some(c) = chars.next() {
                    match c {
                        '\\' => {
                            if let Some(next) = chars.next() {
                                token.push(next);
                            }
                        }
                        '"' => break,
                        other => token.push(other),
                    }
                }
                tokens.push(VdfToken::Str(token));
            }
            '{' => tokens.push(VdfToken::Open),
            '}' => tokens.push(VdfToken::Close),
            _ => {}
        }
    }
    let mut pairs = Vec::new();
    let mut index = 0;
    read_vdf_object(&tokens, &mut index, &mut pairs, false);
    pairs
}

fn read_vdf_object(
    tokens: &[VdfToken],
    index: &mut usize,
    pairs: &mut Vec<(String, String)>,
    nested: bool,
) {
    while *index < tokens.len() {
        match &tokens[*index] {
            VdfToken::Close => {
                *index += 1;
                if nested {
                    return;
                }
            }
            VdfToken::Open => {
                *index += 1;
                read_vdf_object(tokens, index, pairs, true);
            }
            VdfToken::Str(key) => {
                let key = key.clone();
                *index += 1;
                let Some(next) = tokens.get(*index) else {
                    break;
                };
                match next {
                    VdfToken::Str(value) => {
                        pairs.push((key, value.clone()));
                        *index += 1;
                    }
                    VdfToken::Open => {
                        *index += 1;
                        read_vdf_object(tokens, index, pairs, true);
                    }
                    VdfToken::Close => {
                        *index += 1;
                        if nested {
                            return;
                        }
                    }
                }
            }
        }
    }
}

fn looks_like_path(value: &str) -> bool {
    !value.is_empty() && (value.contains('\\') || value.contains('/') || value.contains(':'))
}

/// All Steam library folders on this computer. Each root counts as a library, plus every
/// folder listed in its `steamapps/libraryfolders.vdf`.
pub fn find_libraries() -> Vec<PathBuf> {
    let mut libraries = Vec::new();
    let mut seen = HashSet::new();
    for root in steam_roots() {
        let mut add = |path: PathBuf| {
            let Some(path) = normalize_dir(&path) else {
                return;
            };
            if seen.insert(path_key(&path)) {
                libraries.push(path);
            }
        };
        add(root.clone());
        let vdf = root.join("steamapps").join("libraryfolders.vdf");
        if let Ok(text) = fs::read_to_string(&vdf) {
            for raw in parse_library_folders(&text) {
                add(PathBuf::from(raw));
            }
        }
    }
    libraries
}

/// Choose the Steam library that should hold an item:
/// 1. a library that already has this item's Workshop folder,
/// 2. a library where the item's game is installed,
/// 3. a library with a Workshop content folder,
/// 4. the first library.
pub fn pick_library(libraries: &[PathBuf], app_id: u32, item_id: u64) -> Option<PathBuf> {
    if libraries.is_empty() {
        return None;
    }
    let content = |library: &Path| library.join("steamapps").join("workshop").join("content");
    if let Some(library) = libraries.iter().find(|library| {
        content(library)
            .join(app_id.to_string())
            .join(item_id.to_string())
            .is_dir()
    }) {
        return Some(library.clone());
    }
    let manifest = format!("appmanifest_{app_id}.acf");
    if let Some(library) = libraries
        .iter()
        .find(|library| library.join("steamapps").join(&manifest).is_file())
    {
        return Some(library.clone());
    }
    if let Some(library) = libraries.iter().find(|library| content(library).is_dir()) {
        return Some(library.clone());
    }
    Some(libraries[0].clone())
}

/// Copy one item's files into the Steam Workshop folder of the right Steam library.
/// The folder is replaced when it already holds files for this item.
pub fn install_into_steam(item: &WorkshopItem, source_dir: &Path) -> Result<PathBuf, String> {
    let libraries = find_libraries();
    let Some(library) = pick_library(&libraries, item.app_id, item.id) else {
        return Err(
            "Steam was not found on this computer. Start Steam once, or turn off Install into Steam."
                .into(),
        );
    };
    install_into_library(&library, item.app_id, item.id, source_dir)
}

/// Copy an item folder into `<library>/steamapps/workshop/content/<app>/<item>`.
/// The new files go into a staging folder first and then replace the old item folder.
pub fn install_into_library(
    library: &Path,
    app_id: u32,
    item_id: u64,
    source_dir: &Path,
) -> Result<PathBuf, String> {
    if !source_dir.is_dir() {
        return Err("The saved item folder is missing, so it was not copied into Steam.".into());
    }
    let dest = library
        .join("steamapps")
        .join("workshop")
        .join("content")
        .join(app_id.to_string())
        .join(item_id.to_string());
    let Some(parent) = dest.parent() else {
        return Err("The Steam Workshop folder path is not valid.".into());
    };
    fs::create_dir_all(parent)
        .map_err(|err| format!("Could not create the Steam Workshop folder: {err}"))?;
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let staging = parent.join(format!(
        ".wsd-install-{}-{}-{}",
        item_id,
        std::process::id(),
        unique
    ));
    let _ = fs::remove_dir_all(&staging);
    if let Err(err) = copy_tree(source_dir, &staging) {
        let _ = fs::remove_dir_all(&staging);
        return Err(format!(
            "Could not copy the item into the Steam Workshop folder: {err}"
        ));
    }

    let backup = parent.join(format!(
        ".wsd-old-{}-{}-{}",
        item_id,
        std::process::id(),
        unique
    ));
    let had_old = dest.exists();
    if had_old {
        if let Err(err) = rename_retry(&dest, &backup) {
            let _ = fs::remove_dir_all(&staging);
            return Err(format!(
                "Could not replace the old Workshop files in Steam: {err}"
            ));
        }
    }
    if let Err(err) = rename_retry(&staging, &dest) {
        if had_old {
            let _ = rename_retry(&backup, &dest);
        }
        let _ = fs::remove_dir_all(&staging);
        return Err(format!(
            "Could not finish copying the item into the Steam Workshop folder: {err}"
        ));
    }
    if had_old {
        let _ = fs::remove_dir_all(&backup);
    }
    Ok(dest)
}

fn rename_retry(from: &Path, to: &Path) -> io::Result<()> {
    let mut last: Option<io::Error> = None;
    for attempt in 0..4 {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(err) => {
                last = Some(err);
                std::thread::sleep(std::time::Duration::from_millis(if attempt == 0 {
                    150
                } else {
                    70
                }));
            }
        }
    }
    Err(last.unwrap_or_else(|| io::Error::other("Could not rename the folder.")))
}

fn copy_tree(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let target = to.join(entry.file_name());
        if file_type.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else if file_type.is_symlink() {
            return Err(io::Error::other(format!(
                "Unsupported link: {}",
                entry.path().display()
            )));
        } else {
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

#[cfg(windows)]
fn windows_steam_path() -> Option<String> {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};

    let subkey: Vec<u16> = "Software\\Valve\\Steam\0".encode_utf16().collect();
    let value: Vec<u16> = "SteamPath\0".encode_utf16().collect();
    let mut size: u32 = 0;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut size,
        )
    };
    if status != 0 || size == 0 {
        return None;
    }
    let mut buffer = vec![0u16; (size as usize).div_ceil(2)];
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buffer.as_mut_ptr() as *mut _,
            &mut size,
        )
    };
    if status != 0 {
        return None;
    }
    let len = (size as usize / 2).min(buffer.len());
    let text = String::from_utf16_lossy(&buffer[..len]);
    let trimmed = text.trim_end_matches('\0').trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_base(tag: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!(
            "wsd-{tag}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&base).unwrap();
        base
    }

    #[test]
    fn parses_old_and_new_library_folders_formats() {
        let old = "\"LibraryFolders\"\n{\n\t\"TimeNextStatsReport\"\t\t\"1682000000\"\n\t\"ContentStatsID\"\t\t\"-1234567890\"\n\t\"1\"\t\t\"D:\\\\SteamLibrary\"\n\t\"2\"\t\t\"E:\\\\Games\\\\Steam\"\n}\n";
        assert_eq!(
            parse_library_folders(old),
            vec!["D:\\SteamLibrary".to_string(), "E:\\Games\\Steam".to_string()]
        );

        let new = "\"libraryfolders\"\n{\n\t\"0\"\n\t{\n\t\t\"path\"\t\t\"C:\\\\Program Files (x86)\\\\Steam\"\n\t\t\"label\"\t\t\"\"\n\t\t\"contentid\"\t\t\"123456\"\n\t\t\"apps\"\n\t\t{\n\t\t\t\"440\"\t\t\"123\"\n\t\t}\n\t}\n\t\"1\"\n\t{\n\t\t\"path\"\t\t\"D:\\\\SteamLibrary\"\n\t\t\"label\"\t\t\"Games\"\n\t}\n}\n";
        assert_eq!(
            parse_library_folders(new),
            vec![
                "C:\\Program Files (x86)\\Steam".to_string(),
                "D:\\SteamLibrary".to_string()
            ]
        );

        let linux = "\"libraryfolders\"\n{\n\t\"0\"\n\t{\n\t\t\"path\"\t\t\"/home/me/.local/share/Steam\"\n\t}\n\t\"1\"\n\t{\n\t\t\"path\"\t\t\"/mnt/games/SteamLibrary\"\n\t}\n}\n";
        assert_eq!(
            parse_library_folders(linux),
            vec![
                "/home/me/.local/share/Steam".to_string(),
                "/mnt/games/SteamLibrary".to_string()
            ]
        );
        assert!(parse_library_folders("no quotes here").is_empty());
    }

    #[test]
    fn picks_the_right_steam_library() {
        let base = temp_base("steam-pick");
        let first = base.join("first");
        let second = base.join("second");
        fs::create_dir_all(first.join("steamapps").join("workshop").join("content")).unwrap();
        fs::create_dir_all(second.join("steamapps")).unwrap();
        let libraries = vec![first.clone(), second.clone()];

        // No game or item found: the first library with a Workshop content folder.
        assert_eq!(pick_library(&libraries, 440, 42), Some(first.clone()));

        // The game is installed in the second library.
        fs::write(second.join("steamapps").join("appmanifest_440.acf"), b"x").unwrap();
        assert_eq!(pick_library(&libraries, 440, 42), Some(second.clone()));

        // The item already exists in the first library: keep it there.
        fs::create_dir_all(
            first
                .join("steamapps")
                .join("workshop")
                .join("content")
                .join("440")
                .join("42"),
        )
        .unwrap();
        assert_eq!(pick_library(&libraries, 440, 42), Some(first.clone()));

        // Unknown game: a library without a Workshop content folder still works as a last resort.
        let empty = base.join("empty");
        fs::create_dir_all(empty.join("steamapps")).unwrap();
        assert_eq!(pick_library(&[empty.clone()], 550, 7), Some(empty));
        assert_eq!(pick_library(&[], 550, 7), None);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn installs_into_a_library_and_replaces_old_files() {
        let base = temp_base("steam-install");
        let library = base.join("Steam");
        let source = base.join("saved");
        fs::create_dir_all(source.join("maps")).unwrap();
        fs::write(source.join("mod.bsp"), b"new map").unwrap();
        fs::write(source.join("maps").join("extra.txt"), b"extra").unwrap();

        let dest = library
            .join("steamapps")
            .join("workshop")
            .join("content")
            .join("440")
            .join("42");
        fs::create_dir_all(&dest).unwrap();
        fs::write(dest.join("stale.bsp"), b"old map").unwrap();

        let installed = install_into_library(&library, 440, 42, &source).unwrap();
        assert_eq!(installed, dest);
        assert_eq!(fs::read(dest.join("mod.bsp")).unwrap(), b"new map");
        assert_eq!(
            fs::read(dest.join("maps").join("extra.txt")).unwrap(),
            b"extra"
        );
        assert!(!dest.join("stale.bsp").exists(), "old files must be gone");

        // No staging or backup folders stay behind.
        let parent = dest.parent().unwrap();
        let leftovers: Vec<String> = fs::read_dir(parent)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with('.'))
            .collect();
        assert!(leftovers.is_empty(), "leftovers: {leftovers:?}");

        // A new version replaces the files again.
        fs::write(source.join("mod.bsp"), b"newer map").unwrap();
        install_into_library(&library, 440, 42, &source).unwrap();
        assert_eq!(fs::read(dest.join("mod.bsp")).unwrap(), b"newer map");

        // A missing source folder is an error, not a silent empty install.
        assert!(install_into_library(&library, 440, 42, &base.join("missing")).is_err());
        fs::remove_dir_all(&base).unwrap();
    }
}
