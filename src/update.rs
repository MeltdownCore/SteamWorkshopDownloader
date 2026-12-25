//! App update checks and installation from the newest GitHub release.
//!
//! The newest release is read from the GitHub API. Each release has a Windows
//! file (`SteamWorkshopDownloader.exe`) and a Linux file
//! (`SteamWorkshopDownloader-linux-x86_64.tar.gz`). The version for the current
//! operating system is installed in place; the other version is saved to the
//! user's Downloads folder.

use std::cmp::Ordering;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::settings;

/// Version of the running app.
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

const LATEST_RELEASE_API: &str =
    "https://api.github.com/repos/MeltdownCore/SteamWorkshopDownloader/releases/latest";
/// Public page for the newest release.
pub const RELEASE_PAGE: &str =
    "https://github.com/MeltdownCore/SteamWorkshopDownloader/releases/latest";
const DOWNLOAD_PREFIX: &str =
    "https://github.com/MeltdownCore/SteamWorkshopDownloader/releases/download/";
const RELEASE_WEB_PREFIX: &str =
    "https://github.com/MeltdownCore/SteamWorkshopDownloader/releases";

/// File name of the Windows release asset.
pub const WINDOWS_ASSET: &str = "SteamWorkshopDownloader.exe";
/// File name of the Linux release asset.
pub const LINUX_ASSET: &str = "SteamWorkshopDownloader-linux-x86_64.tar.gz";
const LINUX_BINARY_NAME: &str = "SteamWorkshopDownloader";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateError {
    pub message: String,
    pub hint: Option<String>,
}

impl UpdateError {
    pub fn new(message: impl Into<String>, hint: Option<&str>) -> Self {
        Self {
            message: message.into(),
            hint: hint.map(str::to_string),
        }
    }
}

impl std::fmt::Display for UpdateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for UpdateError {}

/// The two versions that each release provides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetOs {
    Windows,
    Linux,
}

impl TargetOs {
    /// The operating system this copy of the app runs on.
    pub fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else {
            Self::Linux
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Windows => "Windows",
            Self::Linux => "Linux",
        }
    }

    /// Asset file name on GitHub.
    pub fn asset_name(self) -> &'static str {
        match self {
            Self::Windows => WINDOWS_ASSET,
            Self::Linux => LINUX_ASSET,
        }
    }
}

/// Details of the newest published GitHub release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    /// Version without the tag prefix, for example `1.2.0`.
    pub version: String,
    /// Release tag as published, for example `v1.2.0`.
    pub tag: String,
    /// GitHub release page.
    pub html_url: String,
    pub windows_url: Option<String>,
    pub linux_url: Option<String>,
}

impl ReleaseInfo {
    pub fn asset_url(&self, target: TargetOs) -> Option<&str> {
        match target {
            TargetOs::Windows => self.windows_url.as_deref(),
            TargetOs::Linux => self.linux_url.as_deref(),
        }
    }

    /// True when this release is newer than the running app.
    pub fn is_newer_than_current(&self) -> bool {
        is_newer(&self.version, CURRENT_VERSION)
    }

    /// File name used for the downloaded copy of `target`.
    pub fn download_file_name(&self, target: TargetOs) -> String {
        match target {
            TargetOs::Windows => format!("SteamWorkshopDownloader-{}.exe", self.version),
            TargetOs::Linux => {
                format!("SteamWorkshopDownloader-{}-linux-x86_64.tar.gz", self.version)
            }
        }
    }
}

/// What happened after a release file was downloaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateResult {
    /// The version for this computer replaced (or will replace, after the app
    /// restarts) the current app file.
    Installed { target: TargetOs, version: String },
    /// The version for the other operating system was saved for later use.
    Saved {
        target: TargetOs,
        version: String,
        path: PathBuf,
    },
}

/// Parse a release tag such as `v1.2.0` or `1.2` into numeric parts.
pub fn parse_version(tag: &str) -> Option<Vec<u64>> {
    let trimmed = tag.trim();
    let trimmed = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    if trimmed.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    for piece in trimmed.split('.') {
        if piece.is_empty() || piece.len() > 9 || !piece.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        parts.push(piece.parse::<u64>().ok()?);
    }
    if parts.is_empty() || parts.len() > 4 {
        return None;
    }
    Some(parts)
}

/// Compare two versions numerically. Missing parts count as zero, so `1.2` and
/// `1.2.0` are equal.
pub fn compare_versions(a: &str, b: &str) -> Option<Ordering> {
    let a = parse_version(a)?;
    let b = parse_version(b)?;
    let len = a.len().max(b.len());
    for index in 0..len {
        let left = a.get(index).copied().unwrap_or(0);
        let right = b.get(index).copied().unwrap_or(0);
        match left.cmp(&right) {
            Ordering::Equal => continue,
            other => return Some(other),
        }
    }
    Some(Ordering::Equal)
}

/// True when `candidate` is strictly newer than `current`.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    compare_versions(candidate, current) == Some(Ordering::Greater)
}

/// Normalize a tag to its display version (`v1.2.0` becomes `1.2.0`).
fn normalize_version(tag: &str) -> Option<String> {
    let parts = parse_version(tag)?;
    Some(
        parts
            .iter()
            .map(|part| part.to_string())
            .collect::<Vec<_>>()
            .join("."),
    )
}

/// Only release files in this repository are accepted for download.
pub fn is_trusted_download_url(url: &str) -> bool {
    match url.strip_prefix(DOWNLOAD_PREFIX) {
        Some(rest) => {
            !rest.is_empty()
                && !rest.contains("..")
                && !rest.starts_with('/')
                && !url.chars().any(|c| c.is_whitespace() || c.is_control())
        }
        None => false,
    }
}

fn is_trusted_release_page(url: &str) -> bool {
    match url.strip_prefix(RELEASE_WEB_PREFIX) {
        Some(rest) => {
            rest.is_empty() || rest.starts_with('/') || rest.starts_with('?') || rest.starts_with('#')
        }
        None => false,
    }
}

/// Read the GitHub release JSON. Missing assets stay `None`; an asset with an
/// unexpected URL is rejected.
pub fn parse_release(json: &str) -> Result<ReleaseInfo, UpdateError> {
    let value: serde_json::Value = serde_json::from_str(json).map_err(|_| {
        UpdateError::new(
            "GitHub sent an answer this app could not read.",
            Some("Try again later."),
        )
    })?;
    let flag = |key: &str| value.get(key).and_then(|v| v.as_bool()).unwrap_or(false);
    if flag("draft") || flag("prerelease") {
        return Err(UpdateError::new(
            "The newest GitHub release is not a stable release.",
            Some("Open the release page on GitHub to check the available versions."),
        ));
    }

    let tag = value
        .get("tag_name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let version = normalize_version(&tag).ok_or_else(|| {
        UpdateError::new(
            format!("The newest GitHub release has a version tag this app cannot read ({tag})."),
            Some("Open the release page on GitHub to download it by hand."),
        )
    })?;
    let html_url = value
        .get("html_url")
        .and_then(|v| v.as_str())
        .filter(|url| is_trusted_release_page(url))
        .unwrap_or(RELEASE_PAGE)
        .to_string();

    let mut windows_url = None;
    let mut linux_url = None;
    if let Some(assets) = value.get("assets").and_then(|v| v.as_array()) {
        for asset in assets {
            let name = asset.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let target = match name {
                WINDOWS_ASSET => TargetOs::Windows,
                LINUX_ASSET => TargetOs::Linux,
                _ => continue,
            };
            let url = asset
                .get("browser_download_url")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if !is_trusted_download_url(url) {
                return Err(UpdateError::new(
                    "A release file link is not from GitHub.",
                    Some("Open the release page on GitHub to download it by hand."),
                ));
            }
            match target {
                TargetOs::Windows => windows_url = Some(url.to_string()),
                TargetOs::Linux => linux_url = Some(url.to_string()),
            }
        }
    }

    Ok(ReleaseInfo {
        version,
        tag,
        html_url,
        windows_url,
        linux_url,
    })
}

fn status_error(code: u16, action: &str) -> UpdateError {
    match code {
        403 | 429 => UpdateError::new(
            "GitHub is busy or limits update checks right now.",
            Some("Wait a few minutes, then try again. You can also download the new version from the release page on GitHub."),
        ),
        404 => UpdateError::new(
            "No GitHub release was found for this app.",
            Some("Open the release page on GitHub to check for a release."),
        ),
        _ => UpdateError::new(
            format!("GitHub answered with an error ({code}) while it tried to {action} the update."),
            Some("Try again later. You can also download the new version from the release page on GitHub."),
        ),
    }
}

fn user_agent() -> String {
    format!("SteamWorkshopDownloader/{CURRENT_VERSION}")
}

fn http_client() -> Result<reqwest::blocking::Client, UpdateError> {
    reqwest::blocking::Client::builder()
        .user_agent(user_agent())
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(300))
        .build()
        .map_err(|err| {
            UpdateError::new(
                format!("Could not start the network connection: {err}"),
                Some("Try again later."),
            )
        })
}

/// Ask GitHub for the newest published release.
pub fn fetch_latest_release() -> Result<ReleaseInfo, UpdateError> {
    let client = http_client()?;
    let response = client
        .get(LATEST_RELEASE_API)
        .header("Accept", "application/vnd.github+json")
        .header("X-GitHub-Api-Version", "2022-11-28")
        .send()
        .map_err(|_| {
            UpdateError::new(
                "Could not reach GitHub. Check your internet connection and try again.",
                None,
            )
        })?;
    let status = response.status();
    if !status.is_success() {
        return Err(status_error(status.as_u16(), "check"));
    }
    let text = response.text().map_err(|_| {
        UpdateError::new(
            "GitHub did not send the release details.",
            Some("Try again later."),
        )
    })?;
    parse_release(&text)
}

/// Stream `url` into `dest`, reporting bytes received and the total size when
/// GitHub sends it. A partial file is left for the caller to remove.
pub fn download_asset(
    url: &str,
    dest: &Path,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> Result<u64, UpdateError> {
    if !is_trusted_download_url(url) {
        return Err(UpdateError::new(
            "A release file link is not from GitHub.",
            Some("Open the release page on GitHub to download it by hand."),
        ));
    }
    let client = http_client()?;
    let mut response = client
        .get(url)
        .header("Accept", "application/octet-stream")
        .send()
        .map_err(|_| {
            UpdateError::new(
                "Could not reach GitHub to download the update. Check your internet connection and try again.",
                None,
            )
        })?;
    let status = response.status();
    if !status.is_success() {
        return Err(status_error(status.as_u16(), "download"));
    }
    let total = response.content_length();
    let mut file = fs::File::create(dest).map_err(|err| {
        UpdateError::new(
            format!("Could not save the downloaded file: {err}"),
            Some("Check that the app can write to its data folder."),
        )
    })?;
    let mut received: u64 = 0;
    let mut buffer = [0u8; 64 * 1024];
    progress(0, total);
    loop {
        let read = response.read(&mut buffer).map_err(|_| {
            UpdateError::new(
                "The update download stopped before it finished. Check your internet connection and try again.",
                None,
            )
        })?;
        if read == 0 {
            break;
        }
        file.write_all(&buffer[..read]).map_err(|err| {
            UpdateError::new(
                format!("Could not save the downloaded file: {err}"),
                Some("Check that there is free space in the app data folder."),
            )
        })?;
        received += read as u64;
        progress(received, total);
    }
    let _ = file.flush();
    if let Some(total) = total {
        if received != total {
            return Err(UpdateError::new(
                "The update download was incomplete. Try again.",
                None,
            ));
        }
    }
    Ok(received)
}

/// Folder where release files are staged before they are installed or copied.
pub fn updates_dir() -> PathBuf {
    settings::app_data_dir().join("updates")
}

/// Path next to an existing file with extra text added to its name.
fn appended_path(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

/// Split `file_name` into stem and extension, keeping `.tar.gz` together.
fn split_name(file_name: &str) -> (&str, &str) {
    for extension in [".tar.gz", ".tar.xz", ".zip"] {
        if let Some(stem) = file_name.strip_suffix(extension) {
            if !stem.is_empty() {
                return (stem, extension);
            }
        }
    }
    match file_name.rfind('.') {
        Some(index) if index > 0 => (&file_name[..index], &file_name[index..]),
        _ => (file_name, ""),
    }
}

/// Pick a path in `dir` that does not overwrite an existing file. A second
/// copy of `SteamWorkshopDownloader-1.2.0.exe` becomes
/// `SteamWorkshopDownloader-1.2.0 (1).exe`.
pub fn unique_download_path(dir: &Path, file_name: &str) -> PathBuf {
    let first = dir.join(file_name);
    if !first.exists() {
        return first;
    }
    let (stem, extension) = split_name(file_name);
    for number in 1..10_000 {
        let candidate = dir.join(format!("{stem} ({number}){extension}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    dir.join(format!("{stem}-{}{extension}", std::process::id()))
}

/// Copy a downloaded file for the other operating system into `downloads_dir`
/// under a name that does not overwrite older downloads. The staged file is
/// removed on success.
pub fn save_other_platform(
    staged: &Path,
    downloads_dir: &Path,
    file_name: &str,
) -> Result<PathBuf, UpdateError> {
    fs::create_dir_all(downloads_dir).map_err(|err| {
        UpdateError::new(
            format!("Could not open your Downloads folder: {err}"),
            Some("Check that the Downloads folder exists and is writable."),
        )
    })?;
    let dest = unique_download_path(downloads_dir, file_name);
    fs::copy(staged, &dest).map_err(|err| {
        UpdateError::new(
            format!("Could not save the update in your Downloads folder: {err}"),
            Some("Check that there is free space in your Downloads folder, then try again."),
        )
    })?;
    let _ = fs::remove_file(staged);
    Ok(dest)
}

/// Download the release file for `target`, then install it when it matches
/// this computer or save it to Downloads when it is for the other system.
pub fn download_and_apply(
    release: &ReleaseInfo,
    target: TargetOs,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> Result<UpdateResult, UpdateError> {
    let url = release.asset_url(target).ok_or_else(|| {
        UpdateError::new(
            format!(
                "This release does not include the {} version.",
                target.label()
            ),
            Some("Open the release page on GitHub to download it by hand."),
        )
    })?;
    let updates = updates_dir();
    fs::create_dir_all(&updates).map_err(|err| {
        UpdateError::new(
            format!("Could not create the update folder: {err}"),
            Some("Check that the app can write to its data folder."),
        )
    })?;
    let staged = updates.join(release.download_file_name(target));
    if let Err(err) = download_asset(url, &staged, progress) {
        let _ = fs::remove_file(&staged);
        return Err(err);
    }

    if target == TargetOs::current() {
        let current_exe = match std::env::current_exe() {
            Ok(path) => path,
            Err(err) => {
                let _ = fs::remove_file(&staged);
                return Err(UpdateError::new(
                    format!("Could not find the app file to update: {err}"),
                    Some("Download the new version from GitHub and replace the app by hand."),
                ));
            }
        };
        if let Err(err) = install_update(target, &staged, &current_exe) {
            let _ = fs::remove_file(&staged);
            return Err(err);
        }
        let _ = fs::remove_file(&staged);
        Ok(UpdateResult::Installed {
            target,
            version: release.version.clone(),
        })
    } else {
        let downloads = settings::downloads_dir().unwrap_or_else(|| {
            settings::default_save_dir()
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(std::env::temp_dir)
        });
        match save_other_platform(&staged, &downloads, &release.download_file_name(target)) {
            Ok(path) => Ok(UpdateResult::Saved {
                target,
                version: release.version.clone(),
                path,
            }),
            Err(err) => {
                let _ = fs::remove_file(&staged);
                Err(err)
            }
        }
    }
}

/// Replace the running app file with a downloaded release file for `target`.
/// `target` is the file format, so both paths can be tested on any system.
pub fn install_update(target: TargetOs, staged: &Path, current_exe: &Path) -> Result<(), UpdateError> {
    match target {
        TargetOs::Windows => install_windows(staged, current_exe),
        TargetOs::Linux => install_linux(staged, current_exe),
    }
}

fn install_windows(staged: &Path, current_exe: &Path) -> Result<(), UpdateError> {
    let bytes = fs::read(staged).map_err(|err| {
        UpdateError::new(
            format!("Could not read the downloaded Windows file: {err}"),
            Some("Try the update again."),
        )
    })?;
    if !bytes.starts_with(b"MZ") {
        return Err(UpdateError::new(
            "The downloaded file is not a Windows program. Try again later.",
            Some("Open the release page on GitHub to download the file by hand."),
        ));
    }

    // Write the new file next to the current app. The running app file cannot
    // be overwritten on Windows, but it can be renamed, and a file in the same
    // folder can take its place.
    let temp = appended_path(current_exe, ".new");
    let backup = appended_path(current_exe, ".old");
    let _ = fs::remove_file(&temp);
    fs::write(&temp, &bytes).map_err(|err| {
        UpdateError::new(
            format!("Could not write the new version next to the app: {err}"),
            Some("Close other copies of the app, check that you can write to the app folder, then try again."),
        )
    })?;
    if backup.exists() {
        let _ = fs::remove_file(&backup);
    }
    fs::rename(current_exe, &backup).map_err(|err| {
        let _ = fs::remove_file(&temp);
        UpdateError::new(
            format!("Could not move the current app out of the way: {err}"),
            Some("Close other copies of the app, then try again."),
        )
    })?;
    if let Err(err) = fs::rename(&temp, current_exe) {
        let _ = fs::rename(&backup, current_exe);
        let _ = fs::remove_file(&temp);
        return Err(UpdateError::new(
            format!("Could not put the new version in place: {err}"),
            Some("Close other copies of the app, then try again."),
        ));
    }
    // The running app still holds the old file open, so this can fail. The
    // next start of the app removes the leftover backup.
    let _ = fs::remove_file(&backup);
    Ok(())
}

fn install_linux(staged: &Path, current_exe: &Path) -> Result<(), UpdateError> {
    let binary = extract_linux_binary(staged)?;
    validate_linux_elf(&binary)?;

    // Write the new file in the same folder as the current app so the rename
    // below is atomic and works across file systems.
    let temp = appended_path(current_exe, ".new");
    let _ = fs::remove_file(&temp);
    fs::write(&temp, &binary).map_err(|err| {
        UpdateError::new(
            format!("Could not write the new version next to the app: {err}"),
            Some("Check that you can write to the folder that holds the app."),
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(err) = fs::set_permissions(&temp, fs::Permissions::from_mode(0o755)) {
            let _ = fs::remove_file(&temp);
            return Err(UpdateError::new(
                format!("Could not make the new version runnable: {err}"),
                Some("Install the Linux archive by hand."),
            ));
        }
    }
    // On Windows (unit tests only), rename cannot replace an existing file.
    #[cfg(windows)]
    let _ = fs::remove_file(current_exe);
    if let Err(err) = fs::rename(&temp, current_exe) {
        let _ = fs::remove_file(&temp);
        return Err(UpdateError::new(
            format!("Could not put the new version in place: {err}"),
            Some("Check that you can write to the folder that holds the app, or install the Linux archive by hand."),
        ));
    }
    Ok(())
}

/// Read `SteamWorkshopDownloader` from the release archive.
fn extract_linux_binary(archive: &Path) -> Result<Vec<u8>, UpdateError> {
    const MAX_BINARY_BYTES: u64 = 256 * 1024 * 1024;
    let invalid = || {
        UpdateError::new(
            "The downloaded Linux archive is not valid. Try again later.",
            Some("Open the release page on GitHub to download the file by hand."),
        )
    };
    let file = fs::File::open(archive).map_err(|err| {
        UpdateError::new(
            format!("Could not read the downloaded Linux archive: {err}"),
            Some("Try the update again."),
        )
    })?;
    let decoder = flate2::read::GzDecoder::new(file);
    let mut tar = tar::Archive::new(decoder);
    let entries = tar.entries().map_err(|_| invalid())?;
    for entry in entries {
        let mut entry = entry.map_err(|_| invalid())?;
        let path = entry.path().map_err(|_| invalid())?;
        if path.file_name().and_then(|name| name.to_str()) != Some(LINUX_BINARY_NAME) {
            continue;
        }
        if !entry.header().entry_type().is_file() {
            continue;
        }
        if entry.size() > MAX_BINARY_BYTES {
            return Err(UpdateError::new(
                "The Linux program in the archive is larger than expected.",
                Some("Open the release page on GitHub to download the file by hand."),
            ));
        }
        let mut bytes = Vec::new();
        entry.read_to_end(&mut bytes).map_err(|_| invalid())?;
        return Ok(bytes);
    }
    Err(UpdateError::new(
        "The downloaded Linux archive does not contain the app. Try again later.",
        Some("Open the release page on GitHub to download the file by hand."),
    ))
}

/// Accept only a 64-bit x86-64 Linux program.
fn validate_linux_elf(bytes: &[u8]) -> Result<(), UpdateError> {
    let valid = bytes.len() >= 64
        && &bytes[0..4] == b"\x7fELF"
        && bytes[4] == 2
        && bytes[5] == 1
        && u16::from_le_bytes([bytes[18], bytes[19]]) == 0x3E;
    if valid {
        Ok(())
    } else {
        Err(UpdateError::new(
            "The Linux file in the archive is not a 64-bit x86 Linux program. Try again later.",
            Some("Open the release page on GitHub to download the file by hand."),
        ))
    }
}

/// Remove the backup of the old app file left by a Windows update. Safe to
/// call on every start and on every system.
pub fn cleanup_old_binary() {
    #[cfg(windows)]
    {
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        let _ = fs::remove_file(appended_path(&exe, ".new"));
        let old = appended_path(&exe, ".old");
        if old.exists() && fs::remove_file(&old).is_err() {
            // The old copy of the app may still be closing. Try again for a
            // short time without holding up the window.
            std::thread::spawn(move || {
                for _ in 0..30 {
                    std::thread::sleep(Duration::from_millis(100));
                    if fs::remove_file(&old).is_ok() || !old.exists() {
                        break;
                    }
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RELEASE_FIXTURE: &str = r#"{
      "tag_name": "v1.2.0",
      "html_url": "https://github.com/MeltdownCore/SteamWorkshopDownloader/releases/tag/v1.2.0",
      "draft": false,
      "prerelease": false,
      "assets": [
        {
          "name": "SteamWorkshopDownloader.exe",
          "browser_download_url": "https://github.com/MeltdownCore/SteamWorkshopDownloader/releases/download/v1.2.0/SteamWorkshopDownloader.exe"
        },
        {
          "name": "SteamWorkshopDownloader-linux-x86_64.tar.gz",
          "browser_download_url": "https://github.com/MeltdownCore/SteamWorkshopDownloader/releases/download/v1.2.0/SteamWorkshopDownloader-linux-x86_64.tar.gz"
        }
      ]
    }"#;

    fn test_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("wsd-update-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn fake_elf() -> Vec<u8> {
        let mut bytes = vec![0u8; 96];
        bytes[0..4].copy_from_slice(b"\x7fELF");
        bytes[4] = 2; // 64-bit
        bytes[5] = 1; // little-endian
        bytes[6] = 1; // ELF version
        bytes[18..20].copy_from_slice(&0x3Eu16.to_le_bytes()); // x86-64
        bytes[20..24].copy_from_slice(&1u32.to_le_bytes());
        bytes[64..88].copy_from_slice(b"fake-payload-for-tests!!");
        bytes
    }

    fn tar_gz(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let encoder =
            flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        let mut builder = tar::Builder::new(encoder);
        for (name, data) in entries {
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder.append_data(&mut header, *name, *data).unwrap();
        }
        builder.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn parses_version_tags_and_normalizes() {
        assert_eq!(parse_version("v1.2.0"), Some(vec![1, 2, 0]));
        assert_eq!(parse_version("1.2"), Some(vec![1, 2]));
        assert_eq!(parse_version(" V10.0.3 "), Some(vec![10, 0, 3]));
        assert_eq!(normalize_version("v1.2.0").as_deref(), Some("1.2.0"));
        assert_eq!(normalize_version("v1.02.0").as_deref(), Some("1.2.0"));
        for bad in ["", "v", "1..2", "1.2-beta", "release", "1.2.3.4.5", "v1.2.x", "1.2."] {
            assert_eq!(parse_version(bad), None, "expected rejection for {bad:?}");
        }
    }

    #[test]
    fn compares_versions_numerically() {
        assert_eq!(compare_versions("1.2.0", "1.2.0"), Some(Ordering::Equal));
        assert_eq!(compare_versions("1.2", "1.2.0"), Some(Ordering::Equal));
        assert_eq!(compare_versions("1.10.0", "1.9.9"), Some(Ordering::Greater));
        assert_eq!(compare_versions("v1.2.0", "1.10.0"), Some(Ordering::Less));
        assert_eq!(compare_versions("2.0", "1.99.99"), Some(Ordering::Greater));
        assert_eq!(compare_versions("bad", "1.0.0"), None);
        assert!(is_newer("1.3.0", "1.2.0"));
        assert!(is_newer("v1.2.0", "1.1.9"));
        assert!(!is_newer("1.2.0", "1.2.0"));
        assert!(!is_newer("1.2.0", "1.10.0"));
    }

    #[test]
    fn parses_latest_release_fixture() {
        let release = parse_release(RELEASE_FIXTURE).unwrap();
        assert_eq!(release.version, "1.2.0");
        assert_eq!(release.tag, "v1.2.0");
        assert_eq!(
            release.html_url,
            "https://github.com/MeltdownCore/SteamWorkshopDownloader/releases/tag/v1.2.0"
        );
        assert_eq!(
            release.asset_url(TargetOs::Windows),
            Some("https://github.com/MeltdownCore/SteamWorkshopDownloader/releases/download/v1.2.0/SteamWorkshopDownloader.exe")
        );
        assert_eq!(
            release.asset_url(TargetOs::Linux),
            Some("https://github.com/MeltdownCore/SteamWorkshopDownloader/releases/download/v1.2.0/SteamWorkshopDownloader-linux-x86_64.tar.gz")
        );
        assert_eq!(
            release.download_file_name(TargetOs::Windows),
            "SteamWorkshopDownloader-1.2.0.exe"
        );
        assert_eq!(
            release.download_file_name(TargetOs::Linux),
            "SteamWorkshopDownloader-1.2.0-linux-x86_64.tar.gz"
        );
        assert!(is_newer(&release.version, "1.1.1"));
        assert!(!is_newer(&release.version, "1.2.0"));
    }

    #[test]
    fn release_with_missing_assets_and_bad_data() {
        let no_assets = r#"{"tag_name": "v2.0.0"}"#;
        let release = parse_release(no_assets).unwrap();
        assert_eq!(release.version, "2.0.0");
        assert_eq!(release.windows_url, None);
        assert_eq!(release.linux_url, None);
        assert_eq!(release.html_url, RELEASE_PAGE);

        let untrusted = r#"{
          "tag_name": "v2.0.0",
          "assets": [{
            "name": "SteamWorkshopDownloader.exe",
            "browser_download_url": "https://example.com/SteamWorkshopDownloader.exe"
          }]
        }"#;
        assert!(parse_release(untrusted).is_err());

        let bad_tag = r#"{"tag_name": "nightly"}"#;
        assert!(parse_release(bad_tag).is_err());

        let prerelease = r#"{"tag_name": "v2.0.0", "prerelease": true}"#;
        assert!(parse_release(prerelease).is_err());

        assert!(parse_release("not json").is_err());
    }

    #[test]
    fn trusted_download_urls_only() {
        assert!(is_trusted_download_url(
            "https://github.com/MeltdownCore/SteamWorkshopDownloader/releases/download/v1.2.0/SteamWorkshopDownloader.exe"
        ));
        assert!(is_trusted_download_url(
            "https://github.com/MeltdownCore/SteamWorkshopDownloader/releases/download/v1.2.0/SteamWorkshopDownloader-linux-x86_64.tar.gz"
        ));
        for bad in [
            "http://github.com/MeltdownCore/SteamWorkshopDownloader/releases/download/v1.2.0/SteamWorkshopDownloader.exe",
            "https://github.com/SomeoneElse/SteamWorkshopDownloader/releases/download/v1.2.0/SteamWorkshopDownloader.exe",
            "https://github.com.evil.example/MeltdownCore/SteamWorkshopDownloader/releases/download/v1.2.0/x.exe",
            "https://example.com/https://github.com/MeltdownCore/SteamWorkshopDownloader/releases/download/v1/",
            "https://github.com/MeltdownCore/SteamWorkshopDownloader/releases/download/",
            "https://github.com/MeltdownCore/SteamWorkshopDownloader/releases/download/v1/../other.exe",
            "file:///C:/SteamWorkshopDownloader.exe",
        ] {
            assert!(!is_trusted_download_url(bad), "expected rejection for {bad:?}");
        }
    }

    #[test]
    fn unique_download_path_adds_counter() {
        let dir = test_dir("unique");
        let exe = "SteamWorkshopDownloader-1.2.0.exe";
        assert_eq!(unique_download_path(&dir, exe), dir.join(exe));
        fs::write(dir.join(exe), b"one").unwrap();
        assert_eq!(
            unique_download_path(&dir, exe),
            dir.join("SteamWorkshopDownloader-1.2.0 (1).exe")
        );
        fs::write(dir.join("SteamWorkshopDownloader-1.2.0 (1).exe"), b"two").unwrap();
        assert_eq!(
            unique_download_path(&dir, exe),
            dir.join("SteamWorkshopDownloader-1.2.0 (2).exe")
        );

        let archive = "SteamWorkshopDownloader-1.2.0-linux-x86_64.tar.gz";
        fs::write(dir.join(archive), b"tar").unwrap();
        assert_eq!(
            unique_download_path(&dir, archive),
            dir.join("SteamWorkshopDownloader-1.2.0-linux-x86_64 (1).tar.gz")
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn windows_install_replaces_binary_and_cleans_backup() {
        let dir = test_dir("win-install");
        let current = dir.join("SteamWorkshopDownloader.exe");
        let staged = dir.join("staged.exe");
        fs::write(&current, b"MZ old program").unwrap();
        fs::write(&staged, b"MZ new program").unwrap();
        install_update(TargetOs::Windows, &staged, &current).unwrap();
        assert_eq!(fs::read(&current).unwrap(), b"MZ new program");
        assert!(!appended_path(&current, ".old").exists());
        assert!(!appended_path(&current, ".new").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn windows_install_rejects_non_windows_file() {
        let dir = test_dir("win-reject");
        let current = dir.join("SteamWorkshopDownloader.exe");
        let staged = dir.join("staged.exe");
        fs::write(&current, b"MZ old program").unwrap();
        fs::write(&staged, b"<html>error page</html>").unwrap();
        let err = install_update(TargetOs::Windows, &staged, &current).unwrap_err();
        assert!(err.message.contains("not a Windows program"));
        assert_eq!(fs::read(&current).unwrap(), b"MZ old program");
        assert!(!appended_path(&current, ".new").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn linux_install_extracts_archive_and_replaces_binary() {
        let dir = test_dir("linux-install");
        let current = dir.join("SteamWorkshopDownloader");
        let archive = dir.join("SteamWorkshopDownloader-linux-x86_64.tar.gz");
        fs::write(&current, b"old linux program").unwrap();
        let elf = fake_elf();
        let bytes = tar_gz(&[
            ("SteamWorkshopDownloader-linux-x86_64/README-linux.txt", b"read me"),
            ("SteamWorkshopDownloader-linux-x86_64/SteamWorkshopDownloader", &elf),
        ]);
        fs::write(&archive, bytes).unwrap();

        install_update(TargetOs::Linux, &archive, &current).unwrap();
        assert_eq!(fs::read(&current).unwrap(), elf);
        assert!(!appended_path(&current, ".new").exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&current).unwrap().permissions().mode();
            assert_ne!(mode & 0o111, 0, "new Linux program must be executable");
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn linux_install_rejects_non_elf_and_bad_archives() {
        let dir = test_dir("linux-reject");
        let current = dir.join("SteamWorkshopDownloader");
        fs::write(&current, b"old linux program").unwrap();

        let not_elf = dir.join("not-elf.tar.gz");
        fs::write(
            &not_elf,
            tar_gz(&[("pkg/SteamWorkshopDownloader", b"#!/bin/sh\necho hi\n")]),
        )
        .unwrap();
        let err = install_update(TargetOs::Linux, &not_elf, &current).unwrap_err();
        assert!(err.message.contains("not a 64-bit x86 Linux program"));
        assert_eq!(fs::read(&current).unwrap(), b"old linux program");

        let arm = {
            let mut bytes = fake_elf();
            bytes[18..20].copy_from_slice(&0xB7u16.to_le_bytes());
            bytes
        };
        let wrong_arch = dir.join("arm.tar.gz");
        fs::write(&wrong_arch, tar_gz(&[("pkg/SteamWorkshopDownloader", &arm)])).unwrap();
        assert!(install_update(TargetOs::Linux, &wrong_arch, &current).is_err());

        let missing = dir.join("missing.tar.gz");
        fs::write(&missing, tar_gz(&[("pkg/README.txt", b"only a readme")])).unwrap();
        let err = install_update(TargetOs::Linux, &missing, &current).unwrap_err();
        assert!(err.message.contains("does not contain the app"));

        let garbage = dir.join("garbage.tar.gz");
        fs::write(&garbage, b"not a gzip archive").unwrap();
        assert!(install_update(TargetOs::Linux, &garbage, &current).is_err());
        assert_eq!(fs::read(&current).unwrap(), b"old linux program");
        assert!(!appended_path(&current, ".new").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_other_platform_keeps_existing_download() {
        let dir = test_dir("save-other");
        let staged = dir.join("staged.tar.gz");
        let downloads = dir.join("Downloads");
        fs::create_dir_all(&downloads).unwrap();
        fs::write(&staged, b"release archive bytes").unwrap();
        let name = "SteamWorkshopDownloader-1.2.0-linux-x86_64.tar.gz";
        fs::write(downloads.join(name), b"older download").unwrap();

        let saved = save_other_platform(&staged, &downloads, name).unwrap();
        assert_eq!(
            saved.file_name().unwrap().to_str(),
            Some("SteamWorkshopDownloader-1.2.0-linux-x86_64 (1).tar.gz")
        );
        assert_eq!(fs::read(&saved).unwrap(), b"release archive bytes");
        assert_eq!(fs::read(downloads.join(name)).unwrap(), b"older download");
        assert!(!staged.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_asset_fails_before_any_download() {
        let release = ReleaseInfo {
            version: "9.9.9".into(),
            tag: "v9.9.9".into(),
            html_url: RELEASE_PAGE.into(),
            windows_url: None,
            linux_url: None,
        };
        let err = download_and_apply(&release, TargetOs::Windows, &mut |_, _| {})
            .unwrap_err();
        assert!(err.message.contains("Windows version"));
        let err = download_and_apply(&release, TargetOs::Linux, &mut |_, _| {}).unwrap_err();
        assert!(err.message.contains("Linux version"));
    }
}
