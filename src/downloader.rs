//! Downloads a Workshop item through Valve's SteamCMD and copies it to the chosen folder.

use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::workshop::{
    build_http_client, file_count, format_bytes, lookup_item, output_folder_name, parse_input,
    unique_output_dir, LookupErrorKind, WorkshopItem,
};

#[cfg(windows)]
pub const STEAMCMD_URL: &str = "https://client-update.steamstatic.com/installer/steamcmd.zip";
#[cfg(not(windows))]
pub const STEAMCMD_URL: &str =
    "https://client-update.steamstatic.com/installer/steamcmd_linux.tar.gz";

/// Program that starts SteamCMD inside the app's SteamCMD folder.
const STEAMCMD_PROGRAM: &str = if cfg!(windows) {
    "steamcmd.exe"
} else {
    "steamcmd.sh"
};

const STEAMCMD_PART_NAME: &str = if cfg!(windows) {
    "steamcmd.zip.part"
} else {
    "steamcmd_linux.tar.gz.part"
};

const LOG_NAMES: [&str; 4] = [
    "console_log.txt",
    "workshop_log.txt",
    "content_log.txt",
    "stderr.txt",
];

/// Everything needed to run one download.
#[derive(Debug, Clone)]
pub struct DownloadOptions {
    /// Parent folder for the item's new subfolder.
    pub save_root: PathBuf,
    /// App-owned folder that holds SteamCMD and its cache.
    pub steamcmd_dir: PathBuf,
    /// Steam account name. `None` uses anonymous login and opens no extra window.
    pub account: Option<String>,
    /// Folder to replace with the fresh download, used to update an item in place.
    /// `None` creates a new folder inside `save_root`.
    pub replace_dir: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub enum DownloadEvent {
    Checking,
    Item(WorkshopItem),
    Stage {
        title: String,
        detail: String,
        progress: Option<f32>,
    },
    Log(String),
}

#[derive(Debug, Clone)]
pub struct DownloadOutcome {
    pub item: WorkshopItem,
    pub output_dir: PathBuf,
    pub files: u64,
    pub bytes: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    Cancelled,
    InvalidInput,
    Network,
    NotFound,
    Collection,
    SteamCmdSetup,
    AuthRequired,
    LoginFailed,
    Timeout,
    DownloadFailed,
    Destination,
    Other,
}

#[derive(Debug, Clone)]
pub struct DownloadError {
    pub kind: ErrorKind,
    pub message: String,
    pub hint: Option<String>,
    pub needs_account: bool,
    pub detail: Option<String>,
}

impl DownloadError {
    fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            hint: None,
            needs_account: false,
            detail: None,
        }
    }

    fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    pub fn cancelled() -> Self {
        Self::new(ErrorKind::Cancelled, "Download cancelled.")
    }

    pub fn is_cancelled(&self) -> bool {
        self.kind == ErrorKind::Cancelled
    }
}

impl std::fmt::Display for DownloadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for DownloadError {}

impl From<crate::workshop::LookupError> for DownloadError {
    fn from(err: crate::workshop::LookupError) -> Self {
        let kind = match err.kind {
            LookupErrorKind::InvalidInput => ErrorKind::InvalidInput,
            LookupErrorKind::Network => ErrorKind::Network,
            LookupErrorKind::NotFound => ErrorKind::NotFound,
            LookupErrorKind::Collection => ErrorKind::Collection,
            LookupErrorKind::NotWorkshopItem => ErrorKind::NotFound,
        };
        DownloadError {
            kind,
            message: err.message,
            hint: err.hint,
            needs_account: false,
            detail: err.detail,
        }
    }
}

fn is_cancelled(cancel: &AtomicBool) -> bool {
    cancel.load(Ordering::Relaxed)
}

/// Run the whole download: resolve the item, get SteamCMD, download, copy, clean up.
///
/// `emit` is called from the worker thread with progress, item, and log events.
/// Set `cancel` to stop the job; running SteamCMD processes from this app are then closed.
pub fn run_download(
    raw_input: &str,
    options: &DownloadOptions,
    cancel: &AtomicBool,
    emit: &mut dyn FnMut(DownloadEvent),
) -> Result<DownloadOutcome, DownloadError> {
    emit(DownloadEvent::Checking);
    let parsed = parse_input(raw_input).map_err(DownloadError::from)?;
    let client = build_http_client().map_err(DownloadError::from)?;

    if is_cancelled(cancel) {
        return Err(DownloadError::cancelled());
    }

    let item = lookup_item(&client, parsed.item_id).map_err(DownloadError::from)?;
    if is_cancelled(cancel) {
        return Err(DownloadError::cancelled());
    }
    run_download_item(&item, options, cancel, emit)
}

/// Download one item whose details are already known: get SteamCMD, download, copy, clean up.
pub fn run_download_item(
    item: &WorkshopItem,
    options: &DownloadOptions,
    cancel: &AtomicBool,
    emit: &mut dyn FnMut(DownloadEvent),
) -> Result<DownloadOutcome, DownloadError> {
    emit(DownloadEvent::Item(item.clone()));
    emit(DownloadEvent::Log(format!(
        "Workshop item: {} (item {}, game {})",
        item.title, item.id, item.app_id
    )));

    let exe = ensure_steamcmd(&options.steamcmd_dir, cancel, emit)?;
    if is_cancelled(cancel) {
        return Err(DownloadError::cancelled());
    }

    let cache_dirs = cache_dir_candidates(&options.steamcmd_dir, item.app_id, item.id);
    for cache_dir in &cache_dirs {
        clear_cache_dir(cache_dir)?;
    }

    let source_dir = match run_steamcmd(&exe, options, item, &cache_dirs, cancel, emit) {
        Ok(source_dir) => source_dir,
        Err(err) => {
            // Do not leave a half-downloaded cache folder behind.
            remove_cache_later(&cache_dirs);
            return Err(err);
        }
    };
    if is_cancelled(cancel) {
        remove_cache_later(&cache_dirs);
        return Err(DownloadError::cancelled());
    }

    let (source_files, source_bytes) = dir_stats(&source_dir);
    if source_files == 0 {
        remove_cache_later(&cache_dirs);
        return Err(DownloadError::new(
            ErrorKind::DownloadFailed,
            "SteamCMD finished without saving any files.",
        )
        .with_hint("Try again. If the problem continues, read the activity log."));
    }

    let copy_result = copy_to_destination(
        item,
        &source_dir,
        &options.save_root,
        options.replace_dir.as_deref(),
        source_bytes,
        cancel,
        emit,
    );

    // The item is now in the user's folder (or the copy failed). The cache copy is no longer needed.
    remove_cache_later(&cache_dirs);
    copy_result
}

fn clear_cache_dir(source_dir: &Path) -> Result<(), DownloadError> {
    if source_dir.exists() {
        if fs::remove_dir_all(source_dir).is_err() {
            thread::sleep(Duration::from_millis(300));
            let _ = fs::remove_dir_all(source_dir);
        }
    }
    if source_dir.exists() {
        return Err(DownloadError::new(
            ErrorKind::SteamCmdSetup,
            "Could not clear the old download cache.",
        )
        .with_hint("Close any other SteamCMD window, then try again."));
    }
    Ok(())
}

fn remove_cache_later(cache_dirs: &[PathBuf]) {
    // SteamCMD processes have already ended or been terminated. Give Windows a moment to
    // release file handles, then remove the cache copies.
    thread::sleep(Duration::from_millis(250));
    for dir in cache_dirs {
        let _ = fs::remove_dir_all(dir);
    }
}

#[cfg(target_os = "linux")]
fn steamcmd_private_home(dir: &Path) -> PathBuf {
    dir.join("home")
}

/// Folders where SteamCMD may keep its logs and `steamapps` folder. On Linux, SteamCMD uses
/// `$HOME/Steam` (or another Steam folder under HOME), even when its program lives elsewhere.
fn steamcmd_runtime_roots(dir: &Path) -> Vec<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        let home = steamcmd_private_home(dir);
        vec![
            home.join("Steam"),
            dir.to_path_buf(),
            home.join(".local").join("share").join("Steam"),
            home.join(".steam").join("steam"),
        ]
    }
    #[cfg(not(target_os = "linux"))]
    {
        vec![dir.to_path_buf()]
    }
}

/// Cache folder candidates for one Workshop item, one per possible SteamCMD root.
fn cache_dir_candidates(dir: &Path, app_id: u32, item_id: u64) -> Vec<PathBuf> {
    let tail = Path::new("steamapps")
        .join("workshop")
        .join("content")
        .join(app_id.to_string())
        .join(item_id.to_string());
    let mut dirs = Vec::new();
    for root in steamcmd_runtime_roots(dir) {
        let candidate = root.join(&tail);
        if !dirs.contains(&candidate) {
            dirs.push(candidate);
        }
    }
    dirs
}

fn cache_dirs_stats(dirs: &[PathBuf]) -> (u64, u64) {
    let mut files = 0;
    let mut bytes = 0;
    for dir in dirs {
        let (dir_files, dir_bytes) = dir_stats(dir);
        files += dir_files;
        bytes += dir_bytes;
    }
    (files, bytes)
}

/// Find the folder that holds the downloaded item. SteamCMD prints the exact folder in its
/// "Success. Downloaded item ... to ..." line; that line is the fallback when no candidate
/// folder has files.
fn resolve_downloaded_dir(cache_dirs: &[PathBuf], combined: &str, item_id: u64) -> Option<PathBuf> {
    let mut best: Option<(u64, &PathBuf)> = None;
    for dir in cache_dirs {
        let (files, bytes) = dir_stats(dir);
        if files > 0 && best.map_or(true, |(best_bytes, _)| bytes > best_bytes) {
            best = Some((bytes, dir));
        }
    }
    if let Some((_, dir)) = best {
        return Some(dir.clone());
    }
    let path = downloaded_path_from_logs(combined, item_id)?;
    (dir_stats(&path).0 > 0).then_some(path)
}

fn downloaded_path_from_logs(combined: &str, item_id: u64) -> Option<PathBuf> {
    let marker = format!("Downloaded item {item_id} to \"");
    for raw in combined.lines() {
        let line = strip_ansi(raw);
        let Some(start) = line.find(&marker) else {
            continue;
        };
        let rest = &line[start + marker.len()..];
        let Some(end) = rest.find('"') else {
            continue;
        };
        let path = rest[..end].trim();
        if !path.is_empty() {
            return Some(PathBuf::from(path));
        }
    }
    None
}

fn ensure_steamcmd(
    dir: &Path,
    cancel: &AtomicBool,
    emit: &mut dyn FnMut(DownloadEvent),
) -> Result<PathBuf, DownloadError> {
    let exe = dir.join(STEAMCMD_PROGRAM);
    if steamcmd_exe_ready(&exe) {
        return Ok(exe);
    }

    fs::create_dir_all(dir).map_err(|err| {
        DownloadError::new(
            ErrorKind::SteamCmdSetup,
            "Could not create the folder for SteamCMD.",
        )
        .with_hint("Check that the app data folder is writable.")
        .with_detail(err.to_string())
    })?;

    // A previous interrupted unpack could leave a partial program; remove it before extracting.
    let _ = fs::remove_file(&exe);

    emit(DownloadEvent::Stage {
        title: "Setting up SteamCMD".into(),
        detail: "Downloading Valve's SteamCMD tool (one time)…".into(),
        progress: None,
    });

    let client = reqwest::blocking::Client::builder()
        .user_agent(format!(
            "SteamWorkshopDownloader/{}",
            env!("CARGO_PKG_VERSION")
        ))
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(240))
        .build()
        .map_err(|err| {
            DownloadError::new(ErrorKind::SteamCmdSetup, "Could not set up the network connection.")
                .with_detail(err.to_string())
        })?;

    let mut response = client.get(STEAMCMD_URL).send().map_err(|err| {
        DownloadError::new(
            ErrorKind::SteamCmdSetup,
            "Could not download SteamCMD from Valve.",
        )
        .with_hint("Check your internet connection and try again.")
        .with_detail(err.to_string())
    })?;
    if !response.status().is_success() {
        return Err(DownloadError::new(
            ErrorKind::SteamCmdSetup,
            format!(
                "Valve's SteamCMD download returned an error (HTTP {}).",
                response.status().as_u16()
            ),
        )
        .with_hint("Try again in a moment."));
    }
    let total = response.content_length().unwrap_or(0);
    let archive_path = dir.join(STEAMCMD_PART_NAME);
    let mut archive_file = File::create(&archive_path).map_err(|err| {
        DownloadError::new(ErrorKind::SteamCmdSetup, "Could not save SteamCMD to disk.")
            .with_hint("Check that the app data folder has free space and is writable.")
            .with_detail(err.to_string())
    })?;

    let mut downloaded: u64 = 0;
    let mut last_pct: Option<u32> = None;
    let mut buf = [0u8; 32 * 1024];
    loop {
        if is_cancelled(cancel) {
            drop(archive_file);
            let _ = fs::remove_file(&archive_path);
            return Err(DownloadError::cancelled());
        }
        let n = response.read(&mut buf).map_err(|err| {
            let _ = fs::remove_file(&archive_path);
            DownloadError::new(ErrorKind::SteamCmdSetup, "The SteamCMD download was interrupted.")
                .with_hint("Check your internet connection and try again.")
                .with_detail(err.to_string())
        })?;
        if n == 0 {
            break;
        }
        archive_file.write_all(&buf[..n]).map_err(|err| {
            let _ = fs::remove_file(&archive_path);
            DownloadError::new(ErrorKind::SteamCmdSetup, "Could not write the SteamCMD download.")
                .with_detail(err.to_string())
        })?;
        downloaded += n as u64;
        if total > 0 {
            let pct = ((downloaded as f64 / total as f64) * 100.0).min(100.0) as u32;
            if last_pct != Some(pct / 5 * 5) {
                last_pct = Some(pct / 5 * 5);
                emit(DownloadEvent::Stage {
                    title: "Setting up SteamCMD".into(),
                    detail: format!(
                        "Downloading SteamCMD (one time): {} of {}",
                        format_bytes(downloaded),
                        format_bytes(total)
                    ),
                    progress: Some((downloaded as f64 / total as f64).clamp(0.0, 1.0) as f32),
                });
            }
        }
    }
    drop(archive_file);

    emit(DownloadEvent::Stage {
        title: "Setting up SteamCMD".into(),
        detail: "Unpacking SteamCMD…".into(),
        progress: None,
    });

    // Unpack into a separate folder, check it, then swap it into place. A failed or interrupted
    // unpack must never leave a half-written SteamCMD program that later runs would trust.
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let staging = dir.with_file_name(format!(
        "steamcmd-staging-{}-{unique}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&staging);
    let unpack_result = unpack_steamcmd(&archive_path, &staging);
    let _ = fs::remove_file(&archive_path);
    if let Err(err) = unpack_result {
        let _ = fs::remove_dir_all(&staging);
        return Err(err);
    }

    let staged_exe = staging.join(STEAMCMD_PROGRAM);
    if !steamcmd_exe_ready(&staged_exe) {
        let _ = fs::remove_dir_all(&staging);
        return Err(DownloadError::new(
            ErrorKind::SteamCmdSetup,
            "The SteamCMD download did not contain a valid SteamCMD program.",
        )
        .with_hint("Try again. If it still fails, delete the app's SteamCMD folder and retry."));
    }

    // This folder is owned by the app and had no usable SteamCMD. Replace it with the fresh copy.
    if dir.exists() {
        if let Err(err) = fs::remove_dir_all(dir) {
            let _ = fs::remove_dir_all(&staging);
            return Err(DownloadError::new(
                ErrorKind::SteamCmdSetup,
                "Could not replace the old SteamCMD folder.",
            )
            .with_hint("Close any other SteamCMD window, then try again.")
            .with_detail(err.to_string()));
        }
    }
    let mut swapped = fs::rename(&staging, dir);
    if swapped.is_err() {
        thread::sleep(Duration::from_millis(250));
        swapped = fs::rename(&staging, dir);
    }
    if let Err(err) = swapped {
        let _ = fs::remove_dir_all(&staging);
        return Err(DownloadError::new(
            ErrorKind::SteamCmdSetup,
            "Could not finish unpacking SteamCMD.",
        )
        .with_hint("Make sure no other SteamCMD window is open, then try again.")
        .with_detail(err.to_string()));
    }

    if !steamcmd_exe_ready(&exe) {
        return Err(DownloadError::new(
            ErrorKind::SteamCmdSetup,
            "SteamCMD was unpacked but its program is not ready.",
        )
        .with_hint("Try again. If it still fails, restart the app."));
    }
    Ok(exe)
}

/// Check that SteamCMD exists, is not empty, and looks complete.
/// This rejects a truncated leftover from an interrupted setup.
#[cfg(windows)]
fn steamcmd_exe_ready(exe: &Path) -> bool {
    let Ok(meta) = fs::metadata(exe) else {
        return false;
    };
    if !meta.is_file() || meta.len() < 64 {
        return false;
    }
    let Ok(mut file) = File::open(exe) else {
        return false;
    };
    let mut header = [0u8; 64];
    if file.read_exact(&mut header).is_err() || &header[..2] != b"MZ" {
        return false;
    }
    let pe_offset = u32::from_le_bytes([header[0x3c], header[0x3d], header[0x3e], header[0x3f]]) as u64;
    if pe_offset.checked_add(4).map_or(true, |end| end > meta.len()) {
        return false;
    }
    if file.seek(SeekFrom::Start(pe_offset)).is_err() {
        return false;
    }
    let mut signature = [0u8; 4];
    file.read_exact(&mut signature).is_ok() && &signature == b"PE\0\0"
}

/// On Linux, SteamCMD is a small `steamcmd.sh` wrapper that runs the 32-bit `linux32/steamcmd`.
#[cfg(not(windows))]
fn steamcmd_exe_ready(exe: &Path) -> bool {
    let script_ok = fs::metadata(exe)
        .map(|meta| meta.is_file() && meta.len() >= 16)
        .unwrap_or(false);
    if !script_ok {
        return false;
    }
    let Ok(mut script) = File::open(exe) else {
        return false;
    };
    let mut shebang = [0u8; 2];
    if script.read_exact(&mut shebang).is_err() || &shebang != b"#!" {
        return false;
    }
    let Some(dir) = exe.parent() else {
        return false;
    };
    let binary = dir.join("linux32").join("steamcmd");
    let Ok(meta) = fs::metadata(&binary) else {
        return false;
    };
    if !meta.is_file() || meta.len() < 64 {
        return false;
    }
    let Ok(mut file) = File::open(&binary) else {
        return false;
    };
    let mut header = [0u8; 4];
    if file.read_exact(&mut header).is_err() || &header != b"\x7fELF" {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let can_exec = |path: &Path| {
            fs::metadata(path)
                .map(|m| m.permissions().mode() & 0o111 != 0)
                .unwrap_or(false)
        };
        if !can_exec(exe) || !can_exec(&binary) {
            return false;
        }
    }
    true
}

/// Valve ships a zip for Windows and a tar.gz for Linux.
fn unpack_steamcmd(archive_path: &Path, dest: &Path) -> Result<(), DownloadError> {
    if cfg!(windows) {
        extract_zip(archive_path, dest)
    } else {
        extract_tar_gz(archive_path, dest)
    }
}

/// Unpack Valve's Linux SteamCMD `.tar.gz` archive.
fn extract_tar_gz(archive_path: &Path, dest: &Path) -> Result<(), DownloadError> {
    let file = File::open(archive_path).map_err(|err| {
        DownloadError::new(ErrorKind::SteamCmdSetup, "Could not open the SteamCMD download.")
            .with_detail(err.to_string())
    })?;
    fs::create_dir_all(dest).map_err(|err| {
        DownloadError::new(ErrorKind::SteamCmdSetup, "Could not unpack SteamCMD.")
            .with_detail(err.to_string())
    })?;
    let decoder = flate2::read::GzDecoder::new(file);
    let mut archive = tar::Archive::new(decoder);
    let entries = archive.entries().map_err(|err| {
        DownloadError::new(ErrorKind::SteamCmdSetup, "The SteamCMD download was damaged.")
            .with_hint("Try again to download it.")
            .with_detail(err.to_string())
    })?;
    for entry in entries {
        let mut entry = entry.map_err(|err| {
            DownloadError::new(ErrorKind::SteamCmdSetup, "Could not read the SteamCMD archive.")
                .with_detail(err.to_string())
        })?;
        let kind = entry.header().entry_type();
        if !kind.is_file() && !kind.is_dir() {
            return Err(DownloadError::new(
                ErrorKind::SteamCmdSetup,
                "The SteamCMD archive contained an unsupported entry.",
            ));
        }
        let unpacked = entry.unpack_in(dest).map_err(|err| {
            DownloadError::new(ErrorKind::SteamCmdSetup, "Could not unpack SteamCMD.")
                .with_detail(err.to_string())
        })?;
        if !unpacked {
            return Err(DownloadError::new(
                ErrorKind::SteamCmdSetup,
                "The SteamCMD archive contained an unsafe path.",
            ));
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // The wrapper script and the 32-bit program must be executable.
        for relative in ["steamcmd.sh", "linux32/steamcmd"] {
            let path = dest.join(relative);
            if path.is_file() {
                fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).map_err(|err| {
                    DownloadError::new(ErrorKind::SteamCmdSetup, "Could not unpack SteamCMD.")
                        .with_detail(err.to_string())
                })?;
            }
        }
    }
    Ok(())
}

fn extract_zip(zip_path: &Path, dest: &Path) -> Result<(), DownloadError> {
    let file = File::open(zip_path).map_err(|err| {
        DownloadError::new(ErrorKind::SteamCmdSetup, "Could not open the SteamCMD download.")
            .with_detail(err.to_string())
    })?;
    let mut archive = zip::ZipArchive::new(file).map_err(|err| {
        DownloadError::new(ErrorKind::SteamCmdSetup, "The SteamCMD download was damaged.")
            .with_hint("Try again to download it.")
            .with_detail(err.to_string())
    })?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|err| {
            DownloadError::new(ErrorKind::SteamCmdSetup, "Could not read the SteamCMD archive.")
                .with_detail(err.to_string())
        })?;
        let Some(relative) = entry.enclosed_name() else {
            return Err(DownloadError::new(
                ErrorKind::SteamCmdSetup,
                "The SteamCMD archive contained an unsafe path.",
            ));
        };
        let out_path = dest.join(relative);
        if entry.is_dir() {
            fs::create_dir_all(&out_path).map_err(|err| {
                DownloadError::new(ErrorKind::SteamCmdSetup, "Could not unpack SteamCMD.")
                    .with_detail(err.to_string())
            })?;
        } else {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent).map_err(|err| {
                    DownloadError::new(ErrorKind::SteamCmdSetup, "Could not unpack SteamCMD.")
                        .with_detail(err.to_string())
                })?;
            }
            let mut out = File::create(&out_path).map_err(|err| {
                DownloadError::new(ErrorKind::SteamCmdSetup, "Could not unpack SteamCMD.")
                    .with_detail(err.to_string())
            })?;
            io::copy(&mut entry, &mut out).map_err(|err| {
                DownloadError::new(ErrorKind::SteamCmdSetup, "Could not unpack SteamCMD.")
                    .with_detail(err.to_string())
            })?;
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StageKey {
    title: String,
    detail: String,
    pct: Option<u32>,
}

fn send_stage(
    emit: &mut dyn FnMut(DownloadEvent),
    last: &mut Option<StageKey>,
    title: &str,
    detail: &str,
    progress: Option<f32>,
) {
    let pct = progress.map(|p| (p.clamp(0.0, 1.0) * 100.0).round() as u32);
    let key = StageKey {
        title: title.to_string(),
        detail: detail.to_string(),
        pct,
    };
    if last.as_ref() == Some(&key) {
        return;
    }
    *last = Some(key);
    emit(DownloadEvent::Stage {
        title: title.to_string(),
        detail: detail.to_string(),
        progress: progress.map(|p| p.clamp(0.0, 1.0)),
    });
}

/// Run SteamCMD for one item. Returns Ok once the process tree has ended and the item folder
/// contains files. Logs are parsed for progress and errors.
fn run_steamcmd(
    exe: &Path,
    options: &DownloadOptions,
    item: &WorkshopItem,
    cache_dirs: &[PathBuf],
    cancel: &AtomicBool,
    emit: &mut dyn FnMut(DownloadEvent),
) -> Result<PathBuf, DownloadError> {
    let dir = &options.steamcmd_dir;
    let account = options.account.as_deref().filter(|name| !name.trim().is_empty());
    let is_account = account.is_some();

    // Only prepare the primary cache parent. Other roots are checked in case SteamCMD picks a
    // different one, and SteamCMD creates its folders there itself.
    if let Some(parent) = cache_dirs.first().and_then(|source_dir| source_dir.parent()) {
        let _ = fs::create_dir_all(parent);
    }
    let initial_offsets = snapshot_log_offsets(dir);

    let login = account.unwrap_or("anonymous");
    let mut command = Command::new(exe);
    command
        .current_dir(dir)
        .arg("+login")
        .arg(login)
        .arg("+workshop_download_item")
        .arg(item.app_id.to_string())
        .arg(item.id.to_string())
        .arg("+quit");
    #[cfg(target_os = "linux")]
    prepare_linux_command(&mut command, dir)?;

    let mut log_tails: Vec<LogTail> = if is_account {
        Vec::new()
    } else {
        // Tail the logs even in anonymous mode: a first run relaunches SteamCMD, and the
        // relaunched process writes to log files instead of the original stdout pipe.
        log_paths(dir).into_iter().map(LogTail::new).collect()
    };

    let (mut child, stdout_rx) = if is_account {
        let child = spawn_console_command(&mut command).map_err(|err| spawn_error(err, true))?;
        (child, None)
    } else {
        configure_anonymous_command(&mut command);
        let mut child = command.spawn().map_err(|err| spawn_error(err, false))?;
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let (tx, rx) = mpsc::channel::<Vec<u8>>();
        if let Some(out) = stdout {
            spawn_reader(out, tx.clone());
        }
        if let Some(err) = stderr {
            spawn_reader(err, tx.clone());
        }
        drop(tx);
        (child, Some(rx))
    };

    let mut last_stage: Option<StageKey> = None;
    let mut filter = LogFilter::new();
    let mut pending_stdout: Vec<u8> = Vec::new();
    let mut captured = String::new();

    if is_account {
        send_stage(
            emit,
            &mut last_stage,
            "Steam sign-in",
            "Use the SteamCMD window to enter your password and Steam Guard code.",
            None,
        );
        emit(DownloadEvent::Log(
            "SteamCMD is open in a separate window. Type your password and Steam Guard code there; this app never sees or saves them.".into(),
        ));
    } else {
        send_stage(
            emit,
            &mut last_stage,
            "Starting SteamCMD",
            "Connecting to Steam…",
            None,
        );
    }

    let mut last_log_poll = Instant::now();
    let mut last_size_poll = Instant::now();
    let mut last_process_poll = Instant::now();
    let mut child_exit: Option<i32> = None;
    let mut quiet_since: Option<Instant> = None;
    let mut last_signal_check: Option<Instant> = None;
    let mut saw_running = false;

    let result = (|| -> Result<i32, DownloadError> {
        loop {
            if is_cancelled(cancel) {
                kill_steamcmd_processes(dir, child.id());
                let _ = child.kill();
                let _ = child.wait();
                return Err(DownloadError::cancelled());
            }

            if let Some(rx) = &stdout_rx {
                drain_stdout(
                    rx,
                    &mut pending_stdout,
                    &mut captured,
                    &mut filter,
                    emit,
                    &mut last_stage,
                    item,
                );
            }

            if child_exit.is_none() {
                match child.try_wait() {
                    Ok(Some(status)) => child_exit = Some(status.code().unwrap_or(-1)),
                    Ok(None) => {}
                    Err(_) => child_exit = Some(-1),
                }
            }

            if last_log_poll.elapsed() >= Duration::from_millis(200) {
                for tail in &mut log_tails {
                    for line in tail.poll() {
                        if !line.trim().is_empty() {
                            handle_output_line(
                                &line,
                                is_account,
                                &mut filter,
                                emit,
                                &mut last_stage,
                                item,
                            );
                        }
                    }
                }
                last_log_poll = Instant::now();
            }

            if last_size_poll.elapsed() >= Duration::from_millis(350) {
                let (_, bytes) = cache_dirs_stats(cache_dirs);
                if bytes > 0 || filter.in_item_phase {
                    filter.in_item_phase = true;
                    filter.update_phase = false;
                    let detail = match item.file_size.filter(|total| *total > 0) {
                        Some(total) => format!(
                            "Receiving files from Steam: {} of {}",
                            format_bytes(bytes),
                            format_bytes(total)
                        ),
                        None => format!("Receiving files from Steam: {}", format_bytes(bytes)),
                    };
                    let progress = item
                        .file_size
                        .filter(|total| *total > 0)
                        .map(|total| (bytes as f64 / total as f64).min(0.99) as f32);
                    send_stage(
                        emit,
                        &mut last_stage,
                        "Downloading item from Steam",
                        &detail,
                        progress,
                    );
                } else if !filter.update_phase && !is_account {
                    send_stage(
                        emit,
                        &mut last_stage,
                        "Starting SteamCMD",
                        "Connecting to Steam…",
                        None,
                    );
                }
                last_size_poll = Instant::now();
            }

            // In Linux account mode the child is the terminal emulator. It can stay open after
            // SteamCMD exits, so watch SteamCMD processes while the terminal is still running.
            let terminal_can_linger = cfg!(target_os = "linux") && is_account;
            if (child_exit.is_some() || terminal_can_linger)
                && last_process_poll.elapsed() >= Duration::from_millis(120)
            {
                let running = is_steamcmd_running(dir);
                if running {
                    saw_running = true;
                    quiet_since = None;
                } else if quiet_since.is_none() {
                    quiet_since = Some(Instant::now());
                }
                if let Some(since) = quiet_since {
                    let due = since.elapsed() >= Duration::from_millis(850);
                    let check_logs = last_signal_check
                        .map_or(true, |last| last.elapsed() >= Duration::from_millis(700));
                    if due && check_logs {
                        last_signal_check = Some(Instant::now());
                        let (files, _) = cache_dirs_stats(cache_dirs);
                        if files > 0 {
                            break;
                        }
                        let appended = read_logs_since(dir, &initial_offsets);
                        let combined = format!("{captured}\n{appended}");
                        let (relaunch_logged, failed) = log_signals(&combined);
                        // On its first run, SteamCMD's bootstrapper can exit with code 7 before its
                        // updated copy starts. Until another SteamCMD process has been seen, allow
                        // a longer gap for that hand-over instead of reporting an early failure.
                        let relaunch_may_follow = !saw_running
                            && (child_exit == Some(7) || relaunch_logged || filter.update_phase);
                        // On Linux, a terminal emulator can hand off the sign-in window and exit
                        // before SteamCMD starts. Wait for SteamCMD to appear while time remains.
                        let terminal_may_detach = cfg!(target_os = "linux")
                            && is_account
                            && !saw_running
                            && !failed
                            && since.elapsed() < Duration::from_secs(30);
                        if failed
                            || !(relaunch_may_follow || terminal_may_detach)
                            || since.elapsed() >= Duration::from_secs(30)
                        {
                            break;
                        }
                    }
                }
                last_process_poll = Instant::now();
            }

            if let Some(rx) = &stdout_rx {
                match rx.recv_timeout(Duration::from_millis(55)) {
                    Ok(chunk) => drain_chunks(
                        std::iter::once(chunk),
                        rx,
                        &mut pending_stdout,
                        &mut captured,
                        &mut filter,
                        emit,
                        &mut last_stage,
                        item,
                    ),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => thread::sleep(Duration::from_millis(35)),
                }
            } else {
                thread::sleep(Duration::from_millis(55));
            }
        }

        // Final drain: capture the last bytes from stdout and log files.
        if let Some(rx) = &stdout_rx {
            drain_chunks(
                std::iter::empty(),
                rx,
                &mut pending_stdout,
                &mut captured,
                &mut filter,
                emit,
                &mut last_stage,
                item,
            );
        }
        if !pending_stdout.is_empty() {
            let text = String::from_utf8_lossy(&pending_stdout).into_owned();
            pending_stdout.clear();
            for line in split_any_lines(&text) {
                handle_output_line(&line, is_account, &mut filter, emit, &mut last_stage, item);
            }
        }
        for tail in &mut log_tails {
            for line in tail.poll() {
                handle_output_line(&line, is_account, &mut filter, emit, &mut last_stage, item);
            }
            if let Some(line) = tail.flush() {
                handle_output_line(&line, is_account, &mut filter, emit, &mut last_stage, item);
            }
        }

        Ok(child_exit.unwrap_or(-1))
    })();

    match result {
        Ok(_exit_code) => {
            let appended = read_logs_since(dir, &initial_offsets);
            let combined = format!("{}\n{}", captured, appended);
            if let Some(source_dir) = resolve_downloaded_dir(cache_dirs, &combined, item.id) {
                return Ok(source_dir);
            }

            let err = classify_failure(&combined, is_account, item.id);
            Err(err)
        }
        Err(err) => Err(err),
    }
}

fn spawn_error(err: io::Error, is_account: bool) -> DownloadError {
    #[cfg(windows)]
    let _ = is_account;
    let hint = if is_account && cfg!(target_os = "linux") {
        "Install a terminal emulator (for example xterm or konsole) for Steam sign-in, then try again."
    } else {
        "Make sure security software did not block SteamCMD, then try again."
    };
    DownloadError::new(ErrorKind::SteamCmdSetup, "Could not start SteamCMD.")
        .with_hint(hint)
        .with_detail(err.to_string())
}

/// Give Linux SteamCMD a private HOME inside the app folder. SteamCMD then keeps its runtime
/// files, logs, and workshop cache there instead of in the user's home or Steam folder.
#[cfg(target_os = "linux")]
fn prepare_linux_command(command: &mut Command, dir: &Path) -> Result<(), DownloadError> {
    let home = steamcmd_private_home(dir);
    let data = home.join(".local").join("share");
    let config = home.join(".config");
    let cache = home.join(".cache");
    let state = home.join(".local").join("state");
    for path in [&home, &data, &config, &cache, &state] {
        fs::create_dir_all(path).map_err(|err| {
            DownloadError::new(
                ErrorKind::SteamCmdSetup,
                "Could not create the folder for SteamCMD.",
            )
            .with_hint("Check that the app data folder is writable.")
            .with_detail(err.to_string())
        })?;
    }
    command
        .env("HOME", &home)
        .env("XDG_DATA_HOME", &data)
        .env("XDG_CONFIG_HOME", &config)
        .env("XDG_CACHE_HOME", &cache)
        .env("XDG_STATE_HOME", &state);
    Ok(())
}

fn configure_anonymous_command(command: &mut Command) {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
}

/// Start SteamCMD in its own console window with real keyboard and screen handles.
#[cfg(windows)]
fn spawn_console_command(command: &mut Command) -> io::Result<Child> {
    const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
    spawn_with_fresh_console(command, CREATE_NEW_CONSOLE)
}

/// On Linux, open SteamCMD in a terminal window so the user can type the password and
/// Steam Guard code. The app never sees or saves those values.
#[cfg(target_os = "linux")]
fn spawn_console_command(command: &mut Command) -> io::Result<Child> {
    use std::ffi::OsString;

    #[derive(Clone, Copy)]
    enum TerminalArgs {
        DashE,    // terminal -e program args...
        DashX,    // terminal -x program args...
        DashDash, // terminal -- program args...
        Direct,   // terminal program args...
        WezTerm,  // wezterm start -- program args...
    }

    fn terminal_kind(program: &str) -> TerminalArgs {
        let name = Path::new(program)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(program);
        match name {
            "xfce4-terminal" => TerminalArgs::DashX,
            "gnome-terminal" | "kgx" | "ptyxis" | "console" => TerminalArgs::DashDash,
            "kitty" | "foot" => TerminalArgs::Direct,
            "wezterm" => TerminalArgs::WezTerm,
            _ => TerminalArgs::DashE,
        }
    }

    let program: OsString = command.get_program().to_os_string();
    let args: Vec<OsString> = command.get_args().map(|arg| arg.to_os_string()).collect();
    let cwd = command.get_current_dir().map(Path::to_path_buf);
    let envs: Vec<OsString> = command
        .get_envs()
        .filter_map(|(key, value)| {
            let value = value?;
            let mut pair = key.to_os_string();
            pair.push("=");
            pair.push(value);
            Some(pair)
        })
        .collect();
    let mut target: Vec<OsString> = Vec::new();
    if envs.is_empty() {
        target.push(program);
    } else {
        // Set variables in the command itself, so they still apply when a terminal server
        // starts the command for us.
        target.push(OsString::from("/usr/bin/env"));
        target.extend(envs);
        target.push(program);
    }
    target.extend(args);

    let mut terminals: Vec<(OsString, TerminalArgs)> = Vec::new();
    if let Some(term) = std::env::var_os("TERMINAL").filter(|term| !term.is_empty()) {
        let name = term.to_string_lossy().into_owned();
        terminals.push((term, terminal_kind(&name)));
    }
    for name in [
        "konsole",
        "xfce4-terminal",
        "gnome-terminal",
        "ptyxis",
        "kgx",
        "alacritty",
        "kitty",
        "foot",
        "wezterm",
        "xterm",
        "qterminal",
        "lxterminal",
        "urxvt",
        "tilix",
    ] {
        terminals.push((OsString::from(name), terminal_kind(name)));
    }

    let mut last_error = None;
    for (terminal, kind) in terminals {
        let mut launcher = Command::new(&terminal);
        if let Some(dir) = &cwd {
            launcher.current_dir(dir);
        }
        launcher
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        match kind {
            TerminalArgs::DashE => {
                launcher.arg("-e").args(&target);
            }
            TerminalArgs::DashX => {
                launcher.arg("-x").args(&target);
            }
            TerminalArgs::DashDash => {
                launcher.arg("--").args(&target);
            }
            TerminalArgs::Direct => {
                launcher.args(&target);
            }
            TerminalArgs::WezTerm => {
                launcher.arg("start").arg("--").args(&target);
            }
        }
        match launcher.spawn() {
            Ok(child) => return Ok(child),
            Err(err) => {
                let fatal = err.kind() != io::ErrorKind::NotFound;
                last_error = Some(err);
                if fatal {
                    break;
                }
            }
        }
    }
    Err(last_error.unwrap_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "No terminal emulator found. Install one, such as xterm or konsole.",
        )
    }))
}

#[cfg(all(not(windows), not(target_os = "linux")))]
fn spawn_console_command(command: &mut Command) -> io::Result<Child> {
    command.spawn()
}

/// Spawn a child that must receive fresh handles for its new console.
///
/// Rust copies this process's standard handles into the child's STARTUPINFO. If this app was
/// started from a terminal or with redirected output, SteamCMD would then write to that terminal
/// instead of its own window, and keyboard input in its window would not reach it. Clearing our
/// standard handles for the moment of the spawn makes Rust skip that copy, so Windows fills the
/// child's standard handles from the new console (even with STARTF_USESTDHANDLES, NULL handles are
/// replaced by console handles).
#[cfg(windows)]
fn spawn_with_fresh_console(command: &mut Command, creation_flags: u32) -> io::Result<Child> {
    use std::os::windows::process::CommandExt;
    use windows_sys::Win32::System::Console::{
        SetStdHandleEx, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };

    let ids = [STD_INPUT_HANDLE, STD_OUTPUT_HANDLE, STD_ERROR_HANDLE];
    command
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .creation_flags(creation_flags);

    unsafe {
        let mut saved: [windows_sys::Win32::Foundation::HANDLE; 3] = [std::ptr::null_mut(); 3];
        for (i, id) in ids.iter().enumerate() {
            if SetStdHandleEx(*id, std::ptr::null_mut(), &mut saved[i]) == 0 {
                // Restore any handles already cleared before returning the error.
                for (j, id) in ids[..i].iter().enumerate() {
                    let mut ignored = std::ptr::null_mut();
                    SetStdHandleEx(*id, saved[j], &mut ignored);
                }
                return Err(io::Error::last_os_error());
            }
        }
        let result = command.spawn();
        for (i, id) in ids.iter().enumerate() {
            let mut ignored = std::ptr::null_mut();
            SetStdHandleEx(*id, saved[i], &mut ignored);
        }
        result
    }
}

fn spawn_reader<R: Read + Send + 'static>(mut reader: R, tx: Sender<Vec<u8>>) {
    thread::spawn(move || {
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if tx.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    });
}

fn drain_stdout(
    rx: &Receiver<Vec<u8>>,
    pending: &mut Vec<u8>,
    captured: &mut String,
    filter: &mut LogFilter,
    emit: &mut dyn FnMut(DownloadEvent),
    last_stage: &mut Option<StageKey>,
    item: &WorkshopItem,
) {
    drain_chunks(
        std::iter::empty(),
        rx,
        pending,
        captured,
        filter,
        emit,
        last_stage,
        item,
    );
}

fn drain_chunks<I>(
    initial: I,
    rx: &Receiver<Vec<u8>>,
    pending: &mut Vec<u8>,
    captured: &mut String,
    filter: &mut LogFilter,
    emit: &mut dyn FnMut(DownloadEvent),
    last_stage: &mut Option<StageKey>,
    item: &WorkshopItem,
) where
    I: IntoIterator<Item = Vec<u8>>,
{
    let mut chunks: Vec<Vec<u8>> = initial.into_iter().collect();
    loop {
        match rx.try_recv() {
            Ok(chunk) => chunks.push(chunk),
            Err(_) => break,
        }
    }
    for chunk in chunks {
        pending.extend_from_slice(&chunk);
        for line in take_complete_lines(pending) {
            if captured.len() < 500_000 {
                captured.push_str(&line);
                captured.push('\n');
            }
            handle_output_line(&line, false, filter, emit, last_stage, item);
        }
    }
}

struct LogFilter {
    recent: VecDeque<String>,
    last_update_pct: Option<u32>,
    in_item_phase: bool,
    update_phase: bool,
}

impl LogFilter {
    fn new() -> Self {
        Self {
            recent: VecDeque::new(),
            last_update_pct: None,
            in_item_phase: false,
            update_phase: false,
        }
    }

    fn remember_and_check(&mut self, line: &str) -> bool {
        if self.recent.iter().any(|old| old == line) {
            return false;
        }
        if self.recent.len() >= 40 {
            self.recent.pop_front();
        }
        self.recent.push_back(line.to_string());
        true
    }
}

fn emit_log(filter: &mut LogFilter, line: &str, emit: &mut dyn FnMut(DownloadEvent)) {
    if filter.remember_and_check(line) {
        emit(DownloadEvent::Log(line.to_string()));
    }
}

fn handle_output_line(
    raw: &str,
    _is_account: bool,
    filter: &mut LogFilter,
    emit: &mut dyn FnMut(DownloadEvent),
    last_stage: &mut Option<StageKey>,
    item: &WorkshopItem,
) {
    let no_ansi = strip_ansi(raw);
    let trimmed = no_ansi.trim();
    if trimmed.is_empty() {
        return;
    }
    if trimmed.starts_with("HTTPS (") {
        return;
    }
    let clean = strip_timestamp_prefix(trimmed);

    // SteamCMD's self-update uses a percentage-prefixed progress line. Use it for the progress
    // bar and do not put every frame into the activity log.
    if let Some((pct, rest)) = parse_bracket_progress(clean) {
        if rest.to_ascii_lowercase().contains("downloading update") {
            filter.update_phase = true;
            let bucket = pct / 5 * 5;
            if filter.last_update_pct != Some(bucket) {
                filter.last_update_pct = Some(bucket);
                send_stage(
                    emit,
                    last_stage,
                    "Setting up SteamCMD",
                    &format!("Downloading SteamCMD (one time): {pct}%"),
                    Some(pct as f32 / 100.0),
                );
            }
            return;
        }
        if rest.contains("Update complete") || rest.contains("launching") {
            filter.update_phase = false;
            send_stage(
                emit,
                last_stage,
                "Setting up SteamCMD",
                "Starting the updated SteamCMD…",
                None,
            );
            return;
        }
        // Other bracket lines are installer steps (extract, install, clean up).
        if rest.starts_with("Extracting package") || rest.starts_with("Installing update") {
            return;
        }
    }

    if clean.contains("Update complete, launching") {
        filter.update_phase = false;
        send_stage(
            emit,
            last_stage,
            "Setting up SteamCMD",
            "Starting the updated SteamCMD…",
            None,
        );
        return;
    }

    // Drop noisy bootstrapper lines, but do not drop useful ones.
    let skip_fragments = [
        "CWorkThreadPool::~CWorkThreadPool",
        "Redirecting stderr to",
        "Logging directory:",
        "-- type 'quit' to exit --",
        "Steam Console Client (c) Valve Corporation",
        "ILocalize::AddFile",
        "Checking for available updates",
        "Verifying installation",
        "Loading workshop items for",
        "Loaded workshop items in",
        "Item info for ",
        "Detected workshop change",
        "Legacy item ",
        "Updating workshop item details failed",
        "skipping item ",
        "Finished Workshop download job : No Error",
    ];
    if skip_fragments.iter().any(|fragment| clean.contains(fragment)) {
        return;
    }

    // Cosmetic cleanup of the success line, which often has another status glued on.
    let mut line = clean.to_string();
    if let Some(idx) = line.find(" Unloading Steam API") {
        line.truncate(idx);
    }
    let line = line.trim();
    if line.is_empty() {
        return;
    }

    if line.starts_with("Downloading item ") {
        filter.in_item_phase = true;
        filter.update_phase = false;
        emit_log(filter, line, emit);
        send_stage(
            emit,
            last_stage,
            "Downloading item from Steam",
            &format!("Receiving files for “{}”…", item.title),
            None,
        );
        return;
    }

    if line.starts_with("Success. Downloaded item") {
        filter.in_item_phase = true;
        emit_log(filter, line, emit);
        send_stage(
            emit,
            last_stage,
            "Copying files",
            "Preparing to copy the files into your folder…",
            Some(0.0),
        );
        return;
    }

    if line.starts_with("Connecting anonymously")
        || line.starts_with("Logging in user")
        || line.starts_with("Logging in anonymous")
        || line.starts_with("Waiting for user info")
        || line.starts_with("Waiting for client config")
        || line == "Loading Steam API...OK"
        || line == "Unloading Steam API...OK"
        || line == "OK"
    {
        return;
    }

    if line.contains("[AppID ")
        && (line.contains("Starting Workshop download job")
            || line.contains("Download item ")
            || line.contains("Download item result")
            || line.contains("Failed to get item info")
            || line.contains("Update canceled")
            || line.contains("Wrong AppID"))
    {
        emit_log(filter, line, emit);
        return;
    }

    emit_log(filter, line, emit);
}

fn strip_ansi(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                while let Some(&next) = chars.peek() {
                    chars.next();
                    if next.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
        } else if ch != '\u{7}' {
            out.push(ch);
        }
    }
    out
}

fn strip_timestamp_prefix(line: &str) -> &str {
    // Log files use "[2026-12-24 18:40:21] message".
    let bytes = line.as_bytes();
    if bytes.len() >= 22
        && bytes[0] == b'['
        && bytes[5] == b'-'
        && bytes[8] == b'-'
        && bytes[11] == b' '
        && bytes[14] == b':'
        && bytes[17] == b':'
        && bytes[20] == b']'
    {
        line[21..].trim_start()
    } else {
        line
    }
}

fn parse_bracket_progress(line: &str) -> Option<(u32, &str)> {
    let rest = line.strip_prefix('[')?;
    let end = rest.find("%]")?;
    let number = rest[..end].trim();
    if number.is_empty() || number.len() > 3 || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let pct: u32 = number.parse().ok()?;
    if pct > 100 {
        return None;
    }
    Some((pct, rest[end + 2..].trim_start()))
}

fn split_any_lines(text: &str) -> Vec<String> {
    text.split(['\r', '\n'])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn take_complete_lines(pending: &mut Vec<u8>) -> Vec<String> {
    let mut lines = Vec::new();
    let mut start = 0usize;
    for i in 0..pending.len() {
        if pending[i] == b'\r' || pending[i] == b'\n' {
            if i > start {
                let text = String::from_utf8_lossy(&pending[start..i]).into_owned();
                if !text.trim().is_empty() {
                    lines.push(text);
                }
            }
            start = i + 1;
        }
    }
    if start > 0 {
        pending.drain(..start);
    }
    lines
}

struct LogTail {
    path: PathBuf,
    offset: u64,
    partial: Vec<u8>,
}

impl LogTail {
    fn new(path: PathBuf) -> Self {
        let offset = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        Self {
            path,
            offset,
            partial: Vec::new(),
        }
    }

    fn poll(&mut self) -> Vec<String> {
        let len = match fs::metadata(&self.path) {
            Ok(meta) => meta.len(),
            Err(_) => return Vec::new(),
        };
        if len < self.offset {
            // The log was rotated or truncated at startup.
            self.offset = 0;
            self.partial.clear();
        }
        if len == self.offset {
            return Vec::new();
        }
        let Ok(mut file) = File::open(&self.path) else {
            return Vec::new();
        };
        if file.seek(SeekFrom::Start(self.offset)).is_err() {
            return Vec::new();
        }
        let mut data = Vec::new();
        if file.take(512 * 1024).read_to_end(&mut data).is_err() {
            return Vec::new();
        }
        self.offset += data.len() as u64;
        self.partial.extend_from_slice(&data);
        take_complete_lines(&mut self.partial)
    }

    fn flush(&mut self) -> Option<String> {
        if self.partial.is_empty() {
            return None;
        }
        let text = String::from_utf8_lossy(&self.partial).into_owned();
        self.partial.clear();
        let trimmed = text.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    }
}

fn log_paths(dir: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for root in steamcmd_runtime_roots(dir) {
        for name in LOG_NAMES {
            paths.push(root.join("logs").join(name));
        }
    }
    paths
}

fn snapshot_log_offsets(dir: &Path) -> Vec<(PathBuf, u64)> {
    log_paths(dir)
        .into_iter()
        .map(|path| {
            let len = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            (path, len)
        })
        .collect()
}

fn read_logs_since(dir: &Path, offsets: &[(PathBuf, u64)]) -> String {
    let mut combined = String::new();
    for (path, offset) in offsets {
        let Ok(meta) = fs::metadata(path) else {
            continue;
        };
        let len = meta.len();
        let start = if len < *offset { 0 } else { *offset };
        let Ok(mut file) = File::open(path) else {
            continue;
        };
        let to_read = len.saturating_sub(start);
        if to_read == 0 {
            continue;
        }
        // Keep at most the last ~400 KB of each log for error classification.
        let skip = to_read.saturating_sub(400_000);
        if file.seek(SeekFrom::Start(start + skip)).is_err() {
            continue;
        }
        let mut data = Vec::new();
        if file.take(to_read - skip).read_to_end(&mut data).is_err() {
            continue;
        }
        combined.push_str(&String::from_utf8_lossy(&data));
        combined.push('\n');
    }
    let _ = dir;
    combined
}

/// Look at SteamCMD output for signs that it is restarting itself for an update, or that it has
/// already reported a final failure. `(relaunch_logged, failed)`.
fn log_signals(combined: &str) -> (bool, bool) {
    let lower = combined.to_ascii_lowercase();
    let relaunch_logged = lower.contains("downloading update")
        || lower.contains("update complete, launching");
    let failure_markers = [
        "login failure",
        "invalid password",
        "account login denied",
        "rate limit exceeded",
        "too many login attempts",
        "result : failure",
        "error! download item",
        "failed to get manifest request code",
        "failed to get item info",
        "no subscription",
        "no license",
        "access denied",
        "not authorized",
    ];
    let failed = failure_markers.iter().any(|marker| lower.contains(marker))
        || lower.lines().any(|line| line.contains("failed ("));
    (relaunch_logged, failed)
}

fn classify_failure(combined: &str, is_account: bool, item_id: u64) -> DownloadError {
    let lower = combined.to_ascii_lowercase();
    let has_any = |needles: &[&str]| needles.iter().any(|needle| lower.contains(needle));

    #[cfg(target_os = "linux")]
    {
        let missing_libs = has_any(&[
            "error while loading shared libraries",
            "cannot execute: required file not found",
        ]) || (lower.contains("linux32/steamcmd") && lower.contains("no such file or directory"));
        if missing_libs {
            return DownloadError::new(
                ErrorKind::SteamCmdSetup,
                "SteamCMD needs 32-bit libraries that are not installed.",
            )
            .with_hint(
                "On EndeavourOS/Arch, enable the multilib repository, then run: sudo pacman -S lib32-gcc-libs lib32-glibc",
            )
            .with_detail(format!("Item {item_id} was not downloaded."));
        }
    }

    if has_any(&["timeout", "timed out"]) {
        return DownloadError::new(
            ErrorKind::Timeout,
            "Steam timed out while downloading this item.",
        )
        .with_hint("Check your internet connection and try again.")
        .with_detail(format!("Item {item_id} was not downloaded."));
    }

    if is_account && has_any(&[
        "invalid password",
        "account login denied",
        "login failure",
        "login failed",
        "rate limit exceeded",
        "too many login attempts",
    ]) {
        return DownloadError::new(
            ErrorKind::LoginFailed,
            "Steam sign-in failed, so the item was not downloaded.",
        )
        .with_hint("Check your Steam username, password, and Steam Guard code, then try again.")
        .with_detail(format!("Item {item_id} was not downloaded."));
    }

    let auth_patterns = [
        "access denied",
        "no subscription",
        "no license",
        "failed to get item info",
        "missing configuration",
        "not authorized",
        "failed to get manifest request code",
        "download item",
        "result : failure",
        "error! download item",
    ];

    if !is_account {
        let auth_like = has_any(&auth_patterns);
        return DownloadError {
            kind: ErrorKind::AuthRequired,
            message: if auth_like {
                "Steam did not allow this item to be downloaded anonymously.".into()
            } else {
                "SteamCMD could not download this item anonymously.".into()
            },
            hint: Some(
                "This game may need a Steam account that owns it. Turn on “Use a Steam account”, enter your Steam username, and try again."
                    .into(),
            ),
            needs_account: true,
            detail: Some(format!(
                "SteamCMD did not save any files for item {item_id}. See the activity log for details."
            )),
        };
    }

    DownloadError::new(
        ErrorKind::DownloadFailed,
        "SteamCMD could not download this item with your Steam account.",
    )
    .with_hint(
        "Make sure you finished signing in, approved Steam Guard, and that the account owns this game. Read the activity log for details.",
    )
    .with_detail(format!(
        "SteamCMD did not save any files for item {item_id}."
    ))
}

/// Copy the cached item into a safe folder. The copy goes into a temporary folder first
/// so a cancelled or failed copy never leaves a half-written item folder.
///
/// With `replace_dir`, the fresh copy replaces that folder (same name, same place) after the
/// copy is complete, so an updated item keeps its folder. Without it, a new folder with a
/// unique name is created inside `save_root`.
fn copy_to_destination(
    item: &WorkshopItem,
    source_dir: &Path,
    save_root: &Path,
    replace_dir: Option<&Path>,
    total_bytes: u64,
    cancel: &AtomicBool,
    emit: &mut dyn FnMut(DownloadEvent),
) -> Result<DownloadOutcome, DownloadError> {
    let mut last_stage: Option<StageKey> = None;
    let start_detail = match replace_dir {
        Some(dir) => format!("Updating {}…", dir.display()),
        None => format!("Creating a folder in {}…", save_root.display()),
    };
    send_stage(emit, &mut last_stage, "Copying files", &start_detail, Some(0.0));

    // Work in the folder that will hold the result, so the final rename stays on one drive.
    let work_parent: PathBuf = match replace_dir {
        Some(dir) => dir
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| save_root.to_path_buf()),
        None => save_root.to_path_buf(),
    };
    fs::create_dir_all(&work_parent).map_err(|err| destination_error(&work_parent, err))?;

    let base_name = output_folder_name(&item.title, item.id);
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let partial_dir = work_parent.join(format!(
        ".workshop-downloader-partial-{}-{}-{}",
        item.id,
        std::process::id(),
        unique
    ));
    if partial_dir.exists() {
        let _ = fs::remove_dir_all(&partial_dir);
    }

    let copy_result = (|| -> Result<(u64, u64, PathBuf), DownloadError> {
        fs::create_dir_all(&partial_dir).map_err(|err| destination_error(&work_parent, err))?;
        let mut copied_bytes = 0u64;
        let mut copied_files = 0u64;
        let mut last_emit = Instant::now();
        copy_dir_recursive(
            source_dir,
            &partial_dir,
            cancel,
            &mut copied_files,
            &mut copied_bytes,
            &mut |bytes, files| {
                if last_emit.elapsed() >= Duration::from_millis(80) || bytes == total_bytes {
                    last_emit = Instant::now();
                    let progress = if total_bytes > 0 {
                        Some((bytes as f64 / total_bytes as f64).clamp(0.0, 1.0) as f32)
                    } else {
                        None
                    };
                    let detail = format!(
                        "Copying files to your folder: {}, {}",
                        file_count(files),
                        format_bytes(bytes)
                    );
                    send_stage(emit, &mut last_stage, "Copying files", &detail, progress);
                }
            },
        )?;

        if let Some(target) = replace_dir {
            let final_dir = replace_folder(&partial_dir, target, item.id, unique)?;
            return Ok((copied_files, copied_bytes, final_dir));
        }

        // Pick the name right before each rename attempt. If another folder took that name, or
        // antivirus briefly holds a file, pick a fresh name and try again.
        let mut last_err: Option<io::Error> = None;
        for attempt in 0..3 {
            let final_dir = unique_output_dir(save_root, &base_name);
            match fs::rename(&partial_dir, &final_dir) {
                Ok(()) => return Ok((copied_files, copied_bytes, final_dir)),
                Err(err) => {
                    last_err = Some(err);
                    thread::sleep(Duration::from_millis(if attempt == 0 { 150 } else { 60 }));
                }
            }
        }
        Err(destination_error(
            save_root,
            last_err.unwrap_or_else(|| io::Error::other("Could not rename the item folder.")),
        ))
    })();

    match copy_result {
        Ok((files, bytes, final_dir)) => Ok(DownloadOutcome {
            item: item.clone(),
            output_dir: final_dir,
            files,
            bytes,
        }),
        Err(err) => {
            let _ = fs::remove_dir_all(&partial_dir);
            Err(err)
        }
    }
}

/// Put a finished copy in place of an old item folder. The old folder is kept under a hidden
/// name until the new one is in place, and is restored if the swap fails.
fn replace_folder(
    partial_dir: &Path,
    target: &Path,
    item_id: u64,
    unique: u128,
) -> Result<PathBuf, DownloadError> {
    let parent = target
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|err| destination_error(parent, err))?;
    let backup = parent.join(format!(
        ".workshop-downloader-old-{}-{}-{}",
        item_id,
        std::process::id(),
        unique
    ));
    let had_old = target.exists();
    if had_old {
        rename_with_retry(target, &backup).map_err(|err| destination_error(parent, err))?;
    }
    if let Err(err) = rename_with_retry(partial_dir, target) {
        if had_old {
            let _ = rename_with_retry(&backup, target);
        }
        return Err(destination_error(parent, err));
    }
    if had_old {
        let _ = fs::remove_dir_all(&backup);
    }
    Ok(target.to_path_buf())
}

fn rename_with_retry(from: &Path, to: &Path) -> io::Result<()> {
    let mut last: Option<io::Error> = None;
    for attempt in 0..4 {
        match fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(err) => {
                last = Some(err);
                thread::sleep(Duration::from_millis(if attempt == 0 { 150 } else { 70 }));
            }
        }
    }
    Err(last.unwrap_or_else(|| io::Error::other("Could not rename the item folder.")))
}

fn destination_error(save_root: &Path, err: io::Error) -> DownloadError {
    DownloadError::new(
        ErrorKind::Destination,
        format!("Could not save files to {}.", save_root.display()),
    )
    .with_hint("Choose a folder you can write to and make sure the drive has enough free space.")
    .with_detail(err.to_string())
}

fn copy_dir_recursive(
    from: &Path,
    to: &Path,
    cancel: &AtomicBool,
    files: &mut u64,
    bytes: &mut u64,
    on_progress: &mut dyn FnMut(u64, u64),
) -> Result<(), DownloadError> {
    let entries = fs::read_dir(from).map_err(|err| destination_error(to, err))?;
    for entry in entries {
        if is_cancelled(cancel) {
            return Err(DownloadError::cancelled());
        }
        let entry = entry.map_err(|err| destination_error(to, err))?;
        let file_type = entry.file_type().map_err(|err| destination_error(to, err))?;
        let target = to.join(entry.file_name());
        if file_type.is_dir() {
            fs::create_dir_all(&target).map_err(|err| destination_error(to, err))?;
            copy_dir_recursive(&entry.path(), &target, cancel, files, bytes, on_progress)?;
        } else if file_type.is_symlink() {
            // Workshop files should not contain symlinks. Copying a link target could escape
            // the file set, so fail clearly instead.
            return Err(DownloadError::new(
                ErrorKind::Destination,
                "The item contains a link that cannot be copied safely.",
            )
            .with_detail(format!("Unsupported link: {}", entry.path().display())));
        } else {
            let copied = fs::copy(entry.path(), &target).map_err(|err| destination_error(to, err))?;
            *files += 1;
            *bytes += copied;
            on_progress(*bytes, *files);
        }
    }
    Ok(())
}

/// Count regular files and their sizes below `dir`. Missing folders count as empty.
pub fn dir_stats(dir: &Path) -> (u64, u64) {
    fn walk(dir: &Path, files: &mut u64, bytes: &mut u64) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                walk(&entry.path(), files, bytes);
            } else if file_type.is_file() {
                if let Ok(meta) = entry.metadata() {
                    *files += 1;
                    *bytes += meta.len();
                }
            }
        }
    }
    let mut files = 0;
    let mut bytes = 0;
    walk(dir, &mut files, &mut bytes);
    (files, bytes)
}

// ---------------------------------------------------------------------------
// Windows process helpers
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn steamcmd_pids_in_dir(dir: &Path) -> Vec<u32> {
    use std::ffi::OsString;
    use std::mem::{size_of, zeroed};
    use std::os::windows::ffi::OsStringExt;

    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    let mut pids = Vec::new();
    let dir_canon = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());

    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return pids;
        }
        let mut entry: PROCESSENTRY32W = zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snapshot, &mut entry) != 0 {
            loop {
                let name_len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..name_len]);
                if name.eq_ignore_ascii_case("steamcmd.exe") {
                    let process = OpenProcess(
                        PROCESS_QUERY_LIMITED_INFORMATION,
                        0,
                        entry.th32ProcessID,
                    );
                    if !process.is_null() {
                        let mut buf = vec![0u16; 32_768];
                        let mut len = buf.len() as u32;
                        if QueryFullProcessImageNameW(process, 0, buf.as_mut_ptr(), &mut len) != 0
                            && len > 0
                        {
                            let image = PathBuf::from(OsString::from_wide(&buf[..len as usize]));
                            if image.parent().map(|parent| {
                                fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf())
                                    == dir_canon
                            }) == Some(true)
                            {
                                pids.push(entry.th32ProcessID);
                            }
                        }
                        CloseHandle(process);
                    }
                }
                if Process32NextW(snapshot, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snapshot);
    }
    pids
}

#[cfg(windows)]
fn is_steamcmd_running(dir: &Path) -> bool {
    !steamcmd_pids_in_dir(dir).is_empty()
}

#[cfg(unix)]
fn steamcmd_pids_in_dir(dir: &Path) -> Vec<u32> {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    fn name_starts_with_steamcmd(path: &Path) -> bool {
        path.file_name()
            .and_then(|name| name.to_str())
            .map(|name| name.starts_with("steamcmd"))
            .unwrap_or(false)
    }

    fn is_shell(path: &Path) -> bool {
        matches!(
            path.file_name().and_then(|name| name.to_str()),
            Some("sh" | "bash" | "dash" | "zsh" | "ksh" | "busybox")
        )
    }

    let dir_canon = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let own_pid = std::process::id();
    let mut pids = Vec::new();
    let Ok(entries) = fs::read_dir("/proc") else {
        return pids;
    };
    for entry in entries.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };
        if pid == own_pid {
            continue;
        }
        let Ok(exe) = fs::read_link(entry.path().join("exe")) else {
            continue;
        };
        if exe.starts_with(&dir_canon) && name_starts_with_steamcmd(&exe) {
            pids.push(pid);
            continue;
        }
        // SteamCMD's steamcmd.sh wrapper is a shell script. Count it while it runs, so a
        // relaunch gap does not look like SteamCMD has finished. The terminal launcher and
        // the app itself do not have the script as their first argument.
        if !is_shell(&exe) {
            continue;
        }
        let Ok(cmdline) = fs::read(entry.path().join("cmdline")) else {
            continue;
        };
        let mut args = cmdline.split(|byte| *byte == 0);
        let _program = args.next();
        let Some(script) = args.next().filter(|arg| !arg.is_empty()) else {
            continue;
        };
        let script = Path::new(OsStr::from_bytes(script));
        if script.starts_with(&dir_canon) && name_starts_with_steamcmd(script) {
            pids.push(pid);
        }
    }
    pids
}

#[cfg(unix)]
fn is_steamcmd_running(dir: &Path) -> bool {
    !steamcmd_pids_in_dir(dir).is_empty()
}

#[cfg(all(not(windows), not(unix)))]
fn is_steamcmd_running(_dir: &Path) -> bool {
    false
}

#[cfg(windows)]
fn kill_steamcmd_processes(dir: &Path, main_pid: u32) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE};

    let mut pids = steamcmd_pids_in_dir(dir);
    if main_pid != 0 && !pids.contains(&main_pid) {
        pids.push(main_pid);
    }
    for pid in pids {
        unsafe {
            let process = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if !process.is_null() {
                TerminateProcess(process, 1);
                CloseHandle(process);
            }
        }
    }
}

#[cfg(unix)]
fn kill_steamcmd_processes(dir: &Path, main_pid: u32) {
    let mut pids = steamcmd_pids_in_dir(dir);
    if main_pid != 0 && !pids.contains(&main_pid) {
        pids.push(main_pid);
    }
    for pid in pids {
        // SIGKILL stops SteamCMD at once. It also stops the shell wrapper that was started
        // for the job.
        unsafe {
            libc::kill(pid as libc::pid_t, libc::SIGKILL);
        }
    }
}

#[cfg(all(not(windows), not(unix)))]
fn kill_steamcmd_processes(_dir: &Path, _main_pid: u32) {}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_progress_and_timestamps() {
        assert_eq!(
            parse_bracket_progress("[ 76%] Downloading update (26,950 of 32,687 KB)..."),
            Some((76, "Downloading update (26,950 of 32,687 KB)..."))
        );
        assert_eq!(parse_bracket_progress("[----] Verifying installation..."), None);
        assert_eq!(
            strip_timestamp_prefix("[2026-12-24 18:40:21] Success. Downloaded item 1"),
            "Success. Downloaded item 1"
        );
        assert_eq!(strip_timestamp_prefix("[ 10%] Downloading update"), "[ 10%] Downloading update");
    }

    #[test]
    fn handles_carriage_return_frames() {
        let mut pending = b"[  0%] one\r[ 50%] two\r\n[100%] done\r".to_vec();
        let lines = take_complete_lines(&mut pending);
        assert_eq!(lines, vec!["[  0%] one", "[ 50%] two", "[100%] done"]);
        assert!(pending.is_empty());
    }

    #[test]
    fn classifies_anonymous_auth_failure() {
        let log = "[AppID 108600] Failed to get manifest request code, 'Access Denied'.\n\
                   [AppID 108600] Download item 123 result : Failure";
        let err = classify_failure(log, false, 123);
        assert_eq!(err.kind, ErrorKind::AuthRequired);
        assert!(err.needs_account);
    }

    #[test]
    fn classifies_account_login_failure() {
        let log = "[2026-12-24 18:40:21] Login Failure: Invalid Password";
        let err = classify_failure(log, true, 123);
        assert_eq!(err.kind, ErrorKind::LoginFailed);
        assert!(!err.needs_account);
    }

    #[test]
    fn classifies_timeout_before_auth() {
        let log = "[AppID 440] Download item 123 result : Failure\nERROR! Download item 123 failed (Timeout).";
        let err = classify_failure(log, false, 123);
        assert_eq!(err.kind, ErrorKind::Timeout);
        assert!(!err.needs_account);
    }

    #[test]
    fn recognizes_relaunch_and_failure_signals() {
        assert_eq!(
            log_signals("[ 48%] Downloading update (1,000 of 9,000 KB)..."),
            (true, false)
        );
        assert_eq!(log_signals("Update complete, launching Steamcmd..."), (true, false));
        assert_eq!(log_signals("Connecting anonymously to Steam Public...OK"), (false, false));
        assert_eq!(log_signals("Login FAILED (Invalid Password)"), (false, true));
        assert_eq!(
            log_signals("[AppID 440] Download item 1 result : Failure"),
            (false, true)
        );
    }

    #[cfg(windows)]
    #[test]
    fn steamcmd_exe_check_rejects_truncated_files() {
        let base = std::env::temp_dir().join(format!(
            "wsd-pe-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&base).unwrap();
        let path = base.join("steamcmd.exe");

        fs::write(&path, b"").unwrap();
        assert!(!steamcmd_exe_ready(&path));
        fs::write(&path, b"MZ\0\0truncated").unwrap();
        assert!(!steamcmd_exe_ready(&path));

        let mut fake_pe = vec![0u8; 68];
        fake_pe[..2].copy_from_slice(b"MZ");
        fake_pe[0x3c..0x40].copy_from_slice(&0x40u32.to_le_bytes());
        fake_pe[0x40..0x44].copy_from_slice(b"PE\0\0");
        fs::write(&path, &fake_pe).unwrap();
        assert!(steamcmd_exe_ready(&path));

        fs::remove_dir_all(&base).unwrap();
    }

    #[cfg(not(windows))]
    #[test]
    fn steamcmd_program_check_requires_script_and_elf() {
        let base = std::env::temp_dir().join(format!(
            "wsd-linux-steamcmd-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(base.join("linux32")).unwrap();
        let script = base.join("steamcmd.sh");
        let binary = base.join("linux32").join("steamcmd");

        fs::write(&script, b"#!/usr/bin/env bash\nexit 0\n").unwrap();
        fs::write(&binary, b"").unwrap();
        assert!(!steamcmd_exe_ready(&script));
        fs::write(&binary, b"\x7fELF\0\0\0\0").unwrap();
        assert!(!steamcmd_exe_ready(&script));

        let mut fake_elf = vec![0u8; 80];
        fake_elf[..4].copy_from_slice(b"\x7fELF");
        fs::write(&binary, &fake_elf).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&binary, fs::Permissions::from_mode(0o755)).unwrap();
            fs::set_permissions(&script, fs::Permissions::from_mode(0o644)).unwrap();
            // The wrapper script must be executable too.
            assert!(!steamcmd_exe_ready(&script));
            fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert!(steamcmd_exe_ready(&script));

        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn extracts_steamcmd_tarball() {
        use flate2::write::GzEncoder;
        use flate2::Compression;

        let base = std::env::temp_dir().join(format!(
            "wsd-tar-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&base).unwrap();
        let archive_path = base.join("steamcmd_linux.tar.gz");
        {
            let file = File::create(&archive_path).unwrap();
            let encoder = GzEncoder::new(file, Compression::default());
            let mut builder = tar::Builder::new(encoder);

            let script = b"#!/usr/bin/env bash\necho ok\n";
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Regular);
            header.set_size(script.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_data(&mut header, "steamcmd.sh", &script[..])
                .unwrap();

            let mut fake_elf = vec![0u8; 80];
            fake_elf[..4].copy_from_slice(b"\x7fELF");
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Regular);
            header.set_size(fake_elf.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_data(&mut header, "linux32/steamcmd", &fake_elf[..])
                .unwrap();
            builder.into_inner().unwrap().finish().unwrap();
        }

        let dest = base.join("out");
        extract_tar_gz(&archive_path, &dest).unwrap();
        assert_eq!(
            fs::read(dest.join("steamcmd.sh")).unwrap(),
            b"#!/usr/bin/env bash\necho ok\n"
        );
        assert!(dest.join("linux32").join("steamcmd").is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dest.join("steamcmd.sh"))
                .unwrap()
                .permissions()
                .mode();
            assert_ne!(mode & 0o111, 0, "steamcmd.sh must be executable");
        }
        #[cfg(not(windows))]
        assert!(steamcmd_exe_ready(&dest.join("steamcmd.sh")));
        fs::remove_dir_all(&base).unwrap();
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "helper process for console_child_gets_console_handles"]
    fn console_probe_child() {
        use windows_sys::Win32::System::Console::{
            GetConsoleMode, GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
        };
        let Ok(path) = std::env::var("WSD_CONSOLE_PROBE_FILE") else {
            return;
        };
        let mut report = String::new();
        for (name, id) in [
            ("in", STD_INPUT_HANDLE),
            ("out", STD_OUTPUT_HANDLE),
            ("err", STD_ERROR_HANDLE),
        ] {
            let mut mode = 0u32;
            let is_console = unsafe { GetConsoleMode(GetStdHandle(id), &mut mode) != 0 };
            report.push_str(&format!("{name}={is_console}\n"));
        }
        fs::write(path, report).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn console_child_gets_console_handles() {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let probe = std::env::temp_dir().join(format!(
            "wsd-console-probe-{}-{}.txt",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let exe = std::env::current_exe().unwrap();
        let mut command = Command::new(exe);
        command
            .args([
                "--exact",
                "downloader::tests::console_probe_child",
                "--ignored",
                "--nocapture",
            ])
            .env("WSD_CONSOLE_PROBE_FILE", &probe);

        // This test process may have pipes or console handles of its own. The child must still
        // get fresh console handles for its own new (hidden) console.
        let mut child = spawn_with_fresh_console(&mut command, CREATE_NO_WINDOW).unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("console probe child did not finish");
            }
            thread::sleep(Duration::from_millis(40));
        };
        let report = fs::read_to_string(&probe).unwrap_or_default();
        let _ = fs::remove_file(&probe);
        assert!(status.success(), "probe child failed: {status}; report: {report}");
        assert_eq!(report, "in=true\nout=true\nerr=true\n");
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "helper process for account_mode_finishes_when_terminal_stays_open"]
    fn linux_account_probe_child() {
        if std::env::var_os("WSD_LINUX_ACCOUNT_PROBE").is_none() {
            return;
        }
        let Ok(home) = std::env::var("HOME") else {
            return;
        };
        let dir = PathBuf::from(home)
            .join("Steam")
            .join("steamapps")
            .join("workshop")
            .join("content")
            .join("440")
            .join("424242");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("probe.txt"), b"from the fake SteamCMD").unwrap();
        thread::sleep(Duration::from_millis(600));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn account_mode_finishes_when_terminal_stays_open() {
        use std::os::unix::fs::PermissionsExt;

        let base = std::env::temp_dir().join(format!(
            "wsd-account-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let steamcmd_dir = base.join("steamcmd");
        let bin_dir = steamcmd_dir.join("linux32");
        fs::create_dir_all(&bin_dir).unwrap();

        // The copied test program stands in for linux32/steamcmd. Its /proc/<pid>/exe path is
        // inside the SteamCMD folder, so the app sees it as SteamCMD.
        let fake_steamcmd = bin_dir.join("steamcmd");
        fs::copy(std::env::current_exe().unwrap(), &fake_steamcmd).unwrap();
        let script = steamcmd_dir.join("steamcmd.sh");
        fs::write(
            &script,
            "#!/bin/sh\nexec \"$(dirname \"$0\")/linux32/steamcmd\" --exact downloader::tests::linux_account_probe_child --ignored --nocapture\n",
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();

        // A stand-in terminal: runs the command it is given, then stays open like a terminal
        // window that does not close when SteamCMD exits.
        let pid_file = base.join("terminal.pid");
        let fake_terminal = base.join("fake-terminal.sh");
        fs::write(
            &fake_terminal,
            "#!/bin/sh\nshift\nprintf '%s\\n' \"$$\" > \"$WSD_FAKE_TERMINAL_PIDFILE\"\n\"$@\"\nexec sleep 60\n",
        )
        .unwrap();
        fs::set_permissions(&fake_terminal, fs::Permissions::from_mode(0o755)).unwrap();

        std::env::set_var("TERMINAL", &fake_terminal);
        std::env::set_var("WSD_FAKE_TERMINAL_PIDFILE", &pid_file);
        std::env::set_var("WSD_LINUX_ACCOUNT_PROBE", "1");

        let options = DownloadOptions {
            save_root: base.join("out"),
            steamcmd_dir: steamcmd_dir.clone(),
            account: Some("test-user".into()),
            replace_dir: None,
        };
        let item = WorkshopItem {
            id: 424242,
            app_id: 440,
            title: "Account Test".into(),
            file_size: None,
            updated_at: None,
        };
        let cache_dirs = cache_dir_candidates(&steamcmd_dir, 440, 424242);
        let cancel = AtomicBool::new(false);
        let started = Instant::now();
        let result = run_steamcmd(&script, &options, &item, &cache_dirs, &cancel, &mut |_| {});
        let elapsed = started.elapsed();

        // Stop the lingering stand-in terminal and clear the test-only variables.
        if let Ok(pid) = fs::read_to_string(&pid_file) {
            if let Ok(pid) = pid.trim().parse::<libc::pid_t>() {
                unsafe {
                    libc::kill(pid, libc::SIGKILL);
                }
            }
        }
        std::env::remove_var("TERMINAL");
        std::env::remove_var("WSD_FAKE_TERMINAL_PIDFILE");
        std::env::remove_var("WSD_LINUX_ACCOUNT_PROBE");

        let source_dir = result.expect("account mode should finish without closing the terminal");
        assert!(
            source_dir.starts_with(steamcmd_dir.join("home")),
            "SteamCMD should use the private home, got {}",
            source_dir.display()
        );
        assert_eq!(
            fs::read(source_dir.join("probe.txt")).unwrap(),
            b"from the fake SteamCMD"
        );
        assert!(
            elapsed < Duration::from_secs(15),
            "account download should not wait for the terminal to close (took {elapsed:?})"
        );
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn parses_downloaded_path_from_output() {
        let output = "Success. Downloaded item 454118349 to \"/home/me/Steam/steamapps/workshop/content/440/454118349\" (28337245 bytes)\n";
        assert_eq!(
            downloaded_path_from_logs(output, 454118349),
            Some(PathBuf::from(
                "/home/me/Steam/steamapps/workshop/content/440/454118349"
            ))
        );
        assert_eq!(downloaded_path_from_logs(output, 123), None);
    }

    #[test]
    fn cache_candidates_include_steamcmd_folder() {
        let base = Path::new("steamcmd-dir");
        let candidates = cache_dir_candidates(base, 440, 454118349);
        assert!(candidates.contains(
            &base
                .join("steamapps")
                .join("workshop")
                .join("content")
                .join("440")
                .join("454118349")
        ));
        #[cfg(target_os = "linux")]
        assert!(candidates.contains(
            &base
                .join("home")
                .join("Steam")
                .join("steamapps")
                .join("workshop")
                .join("content")
                .join("440")
                .join("454118349")
        ));
    }

    #[test]
    fn copy_creates_unique_folders_and_counts_files() {
        let base = std::env::temp_dir().join(format!(
            "wsd-copy-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let source = base.join("source");
        let dest = base.join("dest");
        fs::create_dir_all(source.join("nested")).unwrap();
        fs::write(source.join("one.txt"), b"hello").unwrap();
        fs::write(source.join("nested").join("two.bin"), [1u8, 2, 3, 4]).unwrap();

        let item = WorkshopItem {
            id: 42,
            app_id: 440,
            title: "Test / Item".into(),
            file_size: Some(9),
            updated_at: None,
        };
        let cancel = AtomicBool::new(false);
        let mut events = Vec::new();
        let mut emit = |event: DownloadEvent| events.push(event);
        let outcome =
            copy_to_destination(&item, &source, &dest, None, 9, &cancel, &mut emit).unwrap();
        assert_eq!(outcome.files, 2);
        assert_eq!(outcome.bytes, 9);
        assert_eq!(outcome.output_dir.file_name().unwrap(), "Test Item (42)");
        assert_eq!(fs::read(outcome.output_dir.join("one.txt")).unwrap(), b"hello");
        assert!(outcome.output_dir.join("nested").join("two.bin").is_file());

        let second =
            copy_to_destination(&item, &source, &dest, None, 9, &cancel, &mut emit).unwrap();
        assert_eq!(second.output_dir.file_name().unwrap(), "Test Item (42) (2)");
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn copy_replaces_an_existing_folder_in_place() {
        let base = std::env::temp_dir().join(format!(
            "wsd-copy-replace-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let source = base.join("source");
        let dest = base.join("dest");
        let existing = dest.join("Test Item (42)");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("fresh.txt"), b"new files").unwrap();
        fs::create_dir_all(&existing).unwrap();
        fs::write(existing.join("old.txt"), b"old files").unwrap();

        let item = WorkshopItem {
            id: 42,
            app_id: 440,
            title: "Test Item".into(),
            file_size: Some(9),
            updated_at: None,
        };
        let cancel = AtomicBool::new(false);
        let mut emit = |_event: DownloadEvent| {};
        let outcome = copy_to_destination(
            &item,
            &source,
            &dest,
            Some(&existing),
            9,
            &cancel,
            &mut emit,
        )
        .unwrap();
        assert_eq!(outcome.output_dir, existing);
        assert_eq!(fs::read(existing.join("fresh.txt")).unwrap(), b"new files");
        assert!(!existing.join("old.txt").exists(), "old files must be gone");

        // No duplicate folder and no hidden work folders are left behind.
        let names: Vec<String> = fs::read_dir(&dest)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["Test Item (42)".to_string()]);

        // Replacing a folder that no longer exists recreates it.
        fs::remove_dir_all(&existing).unwrap();
        let again = copy_to_destination(
            &item,
            &source,
            &dest,
            Some(&existing),
            9,
            &cancel,
            &mut emit,
        )
        .unwrap();
        assert_eq!(again.output_dir, existing);
        assert!(existing.join("fresh.txt").is_file());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    #[ignore = "downloads SteamCMD and a real Workshop item from the internet"]
    fn downloads_real_item_end_to_end() {
        let base = std::env::temp_dir().join(format!("wsd-e2e-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let options = DownloadOptions {
            save_root: base.join("out"),
            steamcmd_dir: base.join("steamcmd"),
            account: None,
            replace_dir: None,
        };
        let cancel = AtomicBool::new(false);
        let mut logs = Vec::new();
        let result = run_download(
            "https://steamcommunity.com/sharedfiles/filedetails/?id=454118349",
            &options,
            &cancel,
            &mut |event| {
                if let DownloadEvent::Log(line) = event {
                    logs.push(line);
                }
            },
        );
        match result {
            Ok(outcome) => {
                assert_eq!(outcome.item.id, 454118349);
                assert_eq!(outcome.item.app_id, 440);
                assert!(outcome.files >= 1);
                assert!(outcome.bytes > 10_000_000);
                assert!(outcome
                    .output_dir
                    .join("cp_glassworks_rc7a.bsp")
                    .is_file());
                assert!(outcome.output_dir.starts_with(base.join("out")));
                #[cfg(target_os = "linux")]
                {
                    // Linux SteamCMD normally writes to $HOME/Steam. The app gives it a private
                    // HOME, so the success line must point inside the app's SteamCMD folder.
                    let output = logs.join("\n");
                    let downloaded = downloaded_path_from_logs(&output, 454118349).unwrap_or_else(|| {
                        panic!("SteamCMD success line with the download path is missing: {logs:#?}")
                    });
                    assert!(
                        downloaded.starts_with(options.steamcmd_dir.join("home")),
                        "SteamCMD should use the app's private home, got {}",
                        downloaded.display()
                    );
                }
                // Cache item folders should be cleaned up after a successful copy.
                for cache in cache_dir_candidates(&options.steamcmd_dir, 440, 454118349) {
                    assert!(!cache.exists(), "cache folder should be removed after copying");
                }
                let _ = fs::remove_dir_all(&base);
            }
            Err(err) => {
                panic!("end-to-end download failed: {err:?}\nlogs: {logs:#?}");
            }
        }
    }

    #[test]
    #[ignore = "uses the Steam Web API over the internet"]
    fn rejects_collection_and_missing_items() {
        let client = build_http_client().unwrap();
        let collection = lookup_item(&client, 3210489689).unwrap_err();
        assert_eq!(collection.kind, LookupErrorKind::Collection);
        let missing = lookup_item(&client, 999_999_999_999).unwrap_err();
        assert_eq!(missing.kind, LookupErrorKind::NotFound);
        let item = lookup_item(&client, 454118349).unwrap();
        assert_eq!(item.app_id, 440);
        assert!(item.title.to_lowercase().contains("glassworks"));
    }
}
