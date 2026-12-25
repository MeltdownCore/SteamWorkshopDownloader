#![cfg_attr(all(not(debug_assertions), windows), windows_subsystem = "windows")]

use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontFamily, FontId, Label, Layout, Margin, RichText,
    Sense, Stroke, TextEdit, Vec2,
};
use steam_workshop_downloader::downloader::{
    self, DownloadError, DownloadEvent, DownloadOptions, DownloadOutcome, ErrorKind,
};
use steam_workshop_downloader::settings::{
    default_save_dir, load_settings, path_looks_usable, resolve_user_path, save_settings,
    steamcmd_dir, Settings,
};
use steam_workshop_downloader::update::{self, ReleaseInfo, TargetOs, UpdateError, UpdateResult};
use steam_workshop_downloader::workshop::{file_count, format_bytes, parse_input, WorkshopItem};

// Palette
const BG: Color32 = Color32::from_rgb(10, 17, 28);
const CARD: Color32 = Color32::from_rgb(18, 29, 45);
const CARD_SOFT: Color32 = Color32::from_rgb(24, 37, 56);
const INPUT_BG: Color32 = Color32::from_rgb(10, 19, 32);
const BORDER: Color32 = Color32::from_rgb(38, 56, 80);
const BORDER_SOFT: Color32 = Color32::from_rgb(29, 45, 66);
const TEXT: Color32 = Color32::from_rgb(238, 245, 252);
const TEXT_SOFT: Color32 = Color32::from_rgb(197, 211, 227);
const MUTED: Color32 = Color32::from_rgb(142, 163, 187);
const HINT: Color32 = Color32::from_rgb(91, 112, 138);
const ACCENT: Color32 = Color32::from_rgb(47, 158, 232);
const ACCENT_HOVER: Color32 = Color32::from_rgb(82, 180, 247);
const ACCENT_ACTIVE: Color32 = Color32::from_rgb(33, 135, 207);
const ACCENT_SOFT: Color32 = Color32::from_rgb(20, 58, 92);
const ACCENT_LIGHT: Color32 = Color32::from_rgb(143, 211, 255);
const SUCCESS: Color32 = Color32::from_rgb(63, 204, 128);
const SUCCESS_BG: Color32 = Color32::from_rgb(15, 40, 32);
const SUCCESS_BORDER: Color32 = Color32::from_rgb(34, 82, 62);
const ERROR: Color32 = Color32::from_rgb(255, 112, 120);
const ERROR_BG: Color32 = Color32::from_rgb(39, 22, 29);
const ERROR_BORDER: Color32 = Color32::from_rgb(88, 42, 52);
const BUTTON_BG: Color32 = Color32::from_rgb(26, 41, 62);
const BUTTON_HOVER: Color32 = Color32::from_rgb(35, 55, 82);
const BUTTON_ACTIVE: Color32 = Color32::from_rgb(20, 33, 51);
const TRACK: Color32 = Color32::from_rgb(32, 50, 73);
const LOG_BG: Color32 = Color32::from_rgb(8, 15, 26);
const LOG_TEXT: Color32 = Color32::from_rgb(167, 187, 208);

#[cfg(windows)]
const SAVE_DIR_HELP: &str = "Each item gets its own subfolder here. Use New folder in the Browse window to make a folder anywhere.";
#[cfg(not(windows))]
const SAVE_DIR_HELP: &str = "Each item gets its own subfolder here. Use Browse to choose a folder, or make a new folder there.";

#[cfg(windows)]
const ACCOUNT_HELP: &str = "For games that block anonymous Workshop downloads. SteamCMD opens in its own window for your password and Steam Guard code; this app never sees or saves them.";
#[cfg(not(windows))]
const ACCOUNT_HELP: &str = "For games that block anonymous Workshop downloads. SteamCMD opens in a terminal window for your password and Steam Guard code; this app never sees or saves them.";

enum UiEvent {
    Download(DownloadEvent),
    Done(Result<DownloadOutcome, DownloadError>),
}

enum UpdateEvent {
    CheckDone(Result<ReleaseInfo, UpdateError>),
    DownloadProgress { received: u64, total: Option<u64> },
    DownloadDone(Result<UpdateResult, UpdateError>),
}

#[derive(Clone)]
enum UpdateStatus {
    Idle,
    Checking,
    UpToDate { version: String },
    Available(ReleaseInfo),
    Downloading {
        release: ReleaseInfo,
        target: TargetOs,
        received: u64,
        total: Option<u64>,
    },
    Installed { version: String },
    Saved { release: ReleaseInfo, path: PathBuf },
    Error {
        message: String,
        hint: Option<String>,
        release: Option<ReleaseInfo>,
    },
}

enum UpdateAction {
    Check,
    OpenDialog(ReleaseInfo),
    Restart,
    OpenFolder(PathBuf),
    OpenRelease(String),
}

#[derive(Clone)]
struct StageView {
    title: String,
    detail: String,
    progress: Option<f32>,
}

#[derive(Clone)]
enum Status {
    Idle,
    Working,
    Success(DownloadOutcome),
    Error(DownloadError),
    Cancelled,
    Notice(String),
}

struct WorkshopApp {
    input: String,
    save_dir: String,
    use_account: bool,
    account_name: String,
    input_touched: bool,
    save_dir_touched: bool,
    account_touched: bool,
    first_frame: bool,
    focus_account_next: bool,
    running: bool,
    cancelling: bool,
    cancel: Arc<AtomicBool>,
    rx: Option<Receiver<UiEvent>>,
    status: Status,
    stage: Option<StageView>,
    logs: Vec<String>,
    show_log: bool,
    current_item: Option<WorkshopItem>,
    update_status: UpdateStatus,
    update_rx: Option<Receiver<UpdateEvent>>,
    show_update_dialog: bool,
}

impl WorkshopApp {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        install_fonts(&cc.egui_ctx);
        install_style(&cc.egui_ctx);

        let settings = load_settings();
        let save_dir = settings
            .save_dir
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| default_save_dir().display().to_string());
        let account_name = settings.account_name;

        Self {
            input: String::new(),
            save_dir,
            use_account: false,
            account_name,
            input_touched: false,
            save_dir_touched: false,
            account_touched: false,
            first_frame: true,
            focus_account_next: false,
            running: false,
            cancelling: false,
            cancel: Arc::new(AtomicBool::new(false)),
            rx: None,
            status: Status::Idle,
            stage: None,
            logs: Vec::new(),
            show_log: false,
            current_item: None,
            update_status: UpdateStatus::Idle,
            update_rx: None,
            show_update_dialog: false,
        }
    }

    fn poll_worker(&mut self) {
        let mut events = Vec::new();
        let mut disconnected = false;
        if let Some(rx) = &self.rx {
            loop {
                match rx.try_recv() {
                    Ok(event) => events.push(event),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }

        let mut got_done = false;
        for event in events {
            match event {
                UiEvent::Download(DownloadEvent::Checking) => {
                    self.stage = Some(StageView {
                        title: "Checking item".into(),
                        detail: "Looking up the Workshop item on Steam…".into(),
                        progress: None,
                    });
                }
                UiEvent::Download(DownloadEvent::Item(item)) => {
                    self.current_item = Some(item);
                }
                UiEvent::Download(DownloadEvent::Stage {
                    title,
                    detail,
                    progress,
                }) => {
                    self.stage = Some(StageView {
                        title,
                        detail,
                        progress,
                    });
                }
                UiEvent::Download(DownloadEvent::Log(line)) => {
                    if self.logs.last().map(|last| last != &line).unwrap_or(true) {
                        self.logs.push(line);
                        if self.logs.len() > 500 {
                            self.logs.drain(..50);
                        }
                    }
                }
                UiEvent::Done(result) => {
                    got_done = true;
                    self.running = false;
                    self.cancelling = false;
                    self.rx = None;
                    self.stage = None;
                    match result {
                        Ok(outcome) => {
                            self.status = Status::Success(outcome);
                            self.show_log = false;
                        }
                        Err(err) if err.is_cancelled() => {
                            self.status = Status::Cancelled;
                            self.show_log = false;
                        }
                        Err(err) => {
                            self.show_log = !self.logs.is_empty();
                            self.status = Status::Error(err);
                        }
                    }
                }
            }
        }

        if disconnected && !got_done && self.rx.is_some() && self.running {
            self.rx = None;
            self.running = false;
            self.cancelling = false;
            self.stage = None;
            self.status = Status::Error(DownloadError {
                kind: ErrorKind::Other,
                message: "The downloader stopped unexpectedly.".into(),
                hint: Some("Try again. If it happens again, restart the app.".into()),
                needs_account: false,
                detail: None,
            });
        }
    }

    fn update_busy(&self) -> bool {
        matches!(
            self.update_status,
            UpdateStatus::Checking | UpdateStatus::Downloading { .. }
        )
    }

    fn poll_update(&mut self) {
        let mut events = Vec::new();
        let mut disconnected = false;
        if let Some(rx) = &self.update_rx {
            loop {
                match rx.try_recv() {
                    Ok(event) => events.push(event),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }

        for event in events {
            match event {
                UpdateEvent::CheckDone(result) => {
                    self.update_rx = None;
                    match result {
                        Ok(release) => {
                            if release.is_newer_than_current() {
                                self.update_status = UpdateStatus::Available(release);
                            } else {
                                self.update_status = UpdateStatus::UpToDate {
                                    version: release.version,
                                };
                            }
                        }
                        Err(err) => {
                            self.update_status = UpdateStatus::Error {
                                message: err.message,
                                hint: err.hint,
                                release: None,
                            };
                        }
                    }
                }
                UpdateEvent::DownloadProgress { received, total } => {
                    if let UpdateStatus::Downloading {
                        received: current,
                        total: size,
                        ..
                    } = &mut self.update_status
                    {
                        *current = received;
                        *size = total;
                    }
                }
                UpdateEvent::DownloadDone(result) => {
                    self.update_rx = None;
                    let previous_release = match &self.update_status {
                        UpdateStatus::Downloading { release, .. } => Some(release.clone()),
                        _ => None,
                    };
                    match result {
                        Ok(UpdateResult::Installed { version }) => {
                            self.update_status = UpdateStatus::Installed { version };
                        }
                        Ok(UpdateResult::Saved { release, path }) => {
                            self.update_status = UpdateStatus::Saved { release, path };
                        }
                        Err(err) => {
                            self.update_status = UpdateStatus::Error {
                                message: err.message,
                                hint: err.hint,
                                release: previous_release,
                            };
                        }
                    }
                }
            }
        }

        if disconnected && self.update_rx.is_some() {
            let previous_release = match &self.update_status {
                UpdateStatus::Downloading { release, .. } => Some(release.clone()),
                _ => None,
            };
            self.update_rx = None;
            self.update_status = UpdateStatus::Error {
                message: "The updater stopped unexpectedly.".into(),
                hint: Some(
                    "Try again. If it happens again, download the new version from GitHub.".into(),
                ),
                release: previous_release,
            };
        }
    }

    fn start_update_check(&mut self, ctx: &egui::Context) {
        if self.running || self.update_busy() {
            return;
        }
        self.show_update_dialog = false;
        self.update_status = UpdateStatus::Checking;
        let (tx, rx) = mpsc::channel();
        self.update_rx = Some(rx);
        let ctx = ctx.clone();
        thread::spawn(move || {
            let result = update::fetch_latest_release();
            let _ = tx.send(UpdateEvent::CheckDone(result));
            ctx.request_repaint();
        });
    }

    fn start_update_download(&mut self, ctx: &egui::Context, target: TargetOs) {
        let UpdateStatus::Available(release) = self.update_status.clone() else {
            return;
        };
        if self.running || self.update_busy() || release.asset_url(target).is_none() {
            return;
        }
        self.show_update_dialog = false;
        self.update_status = UpdateStatus::Downloading {
            release: release.clone(),
            target,
            received: 0,
            total: None,
        };
        let (tx, rx) = mpsc::channel();
        self.update_rx = Some(rx);
        let ctx = ctx.clone();
        thread::spawn(move || {
            let emit_tx = tx.clone();
            let emit_ctx = ctx.clone();
            let mut progress = move |received: u64, total: Option<u64>| {
                let _ = emit_tx.send(UpdateEvent::DownloadProgress { received, total });
                emit_ctx.request_repaint();
            };
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                update::download_and_apply(&release, target, &mut progress)
            }))
            .unwrap_or_else(|_| {
                Err(UpdateError::new(
                    "Something unexpected went wrong in the updater.",
                    Some("Try again. If it happens again, download the new version from GitHub."),
                ))
            });
            let _ = tx.send(UpdateEvent::DownloadDone(result));
            ctx.request_repaint();
        });
    }

    fn restart_app(&mut self, ctx: &egui::Context) {
        if self.running || self.update_busy() {
            return;
        }
        let spawned =
            std::env::current_exe().and_then(|exe| ProcessCommand::new(exe).spawn().map(|_| ()));
        match spawned {
            Ok(()) => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Err(err) => {
                self.update_status = UpdateStatus::Error {
                    message: format!("Could not start the app again: {err}"),
                    hint: Some("Start the app again by hand to use the new version.".into()),
                    release: None,
                };
            }
        }
    }

    fn start_download(&mut self, ctx: &egui::Context) {
        if self.running || self.update_busy() {
            return;
        }
        self.input_touched = true;
        self.save_dir_touched = true;
        self.account_touched = true;

        let input = self.input.trim().to_string();
        let input_valid = parse_input(&input).is_ok();
        let save_raw = self.save_dir.trim().trim_matches('"');
        let save_valid = !save_raw.is_empty() && path_looks_usable(&resolve_user_path(save_raw));
        let account_name = self.account_name.trim().to_string();
        let account_valid = !self.use_account || !account_name.is_empty();

        if !input_valid {
            ctx.memory_mut(|memory| memory.request_focus(id_input()));
            return;
        }
        if !save_valid {
            if save_raw.is_empty() {
                ctx.memory_mut(|memory| memory.request_focus(id_save()));
            }
            return;
        }
        if !account_valid {
            ctx.memory_mut(|memory| memory.request_focus(id_account()));
            return;
        }

        let save_path = resolve_user_path(save_raw);
        let account = if self.use_account {
            Some(account_name.clone())
        } else {
            None
        };

        save_settings(&Settings {
            save_dir: Some(save_path.to_string_lossy().into_owned()),
            account_name: account_name.clone(),
        });

        self.logs.clear();
        self.show_log = false;
        self.current_item = None;
        self.cancelling = false;
        self.running = true;
        self.status = Status::Working;
        self.stage = Some(StageView {
            title: "Checking item".into(),
            detail: "Looking up the Workshop item on Steam…".into(),
            progress: None,
        });

        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = cancel.clone();
        let (tx, rx) = mpsc::channel();
        self.rx = Some(rx);

        let options = DownloadOptions {
            save_root: save_path,
            steamcmd_dir: steamcmd_dir(),
            account,
        };
        let ctx_clone = ctx.clone();
        let worker_cancel = cancel;

        thread::spawn(move || {
            let emit_tx: Sender<UiEvent> = tx.clone();
            let emit_ctx = ctx_clone.clone();
            let mut emit = move |event: DownloadEvent| {
                let _ = emit_tx.send(UiEvent::Download(event));
                emit_ctx.request_repaint();
            };

            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                downloader::run_download(&input, &options, &worker_cancel, &mut emit)
            }));
            let result = match result {
                Ok(result) => result,
                Err(_) => Err(DownloadError {
                    kind: ErrorKind::Other,
                    message: "Something unexpected went wrong in the downloader.".into(),
                    hint: Some("Try again. If it happens again, restart the app.".into()),
                    needs_account: false,
                    detail: None,
                }),
            };
            let _ = tx.send(UiEvent::Done(result));
            ctx_clone.request_repaint();
        });
    }

    fn browse_folder(&mut self) {
        let mut dialog = rfd::FileDialog::new().set_title("Choose a folder for Workshop items");
        let current = resolve_user_path(&self.save_dir);
        if current.is_dir() {
            dialog = dialog.set_directory(&current);
        } else if let Some(parent) = current.parent() {
            if parent.is_dir() {
                dialog = dialog.set_directory(parent);
            }
        }
        if let Some(folder) = dialog.pick_folder() {
            self.save_dir = folder.display().to_string();
            self.save_dir_touched = true;
            self.persist_settings();
        }
    }

    fn persist_settings(&self) {
        let trimmed = self.save_dir.trim().trim_matches('"');
        let save_dir = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        };
        save_settings(&Settings {
            save_dir,
            account_name: self.account_name.trim().to_string(),
        });
    }

    fn save_dir_error(&self) -> Option<String> {
        if !self.save_dir_touched {
            return None;
        }
        let raw = self.save_dir.trim().trim_matches('"');
        if raw.is_empty() {
            return Some("Choose a folder for your downloaded items.".into());
        }
        let path = resolve_user_path(raw);
        if !path_looks_usable(&path) {
            return Some("That path is a file, not a folder. Choose a folder instead.".into());
        }
        None
    }

    fn draw_content(&mut self, ui: &mut egui::Ui) -> bool {
        let mut start_requested = false;

        self.draw_header(ui);
        ui.add_space(16.0);

        // 1. Workshop link or ID
        card(ui, |ui| {
            step_header(ui, "1", "Paste a Workshop link or item ID");
            ui.add_space(2.0);
            ui.add_enabled_ui(!self.running, |ui| {
                let focused = ui.ctx().memory(|memory| memory.has_focus(id_input()));
                let response = input_frame(ui, focused, |ui| {
                    ui.add(
                        TextEdit::singleline(&mut self.input)
                            .id(id_input())
                            .frame(false)
                            .margin(Margin::same(0))
                            .font(FontId::proportional(15.0))
                            .desired_width(f32::INFINITY)
                            .hint_text(
                                RichText::new(
                                    "https://steamcommunity.com/sharedfiles/filedetails/?id=…",
                                )
                                .color(HINT),
                            ),
                    )
                });
                if response.lost_focus() && !self.input.trim().is_empty() {
                    self.input_touched = true;
                }
            });

            ui.add_space(5.0);
            if self.input.trim().is_empty() {
                if self.input_touched {
                    helper(ui, ERROR, "Paste a Steam Workshop link or item ID.");
                } else {
                    helper(
                        ui,
                        MUTED,
                        "Example: https://steamcommunity.com/sharedfiles/filedetails/?id=454118349 — or just the number.",
                    );
                }
            } else {
                match parse_input(&self.input) {
                    Ok(parsed) => {
                        ui.horizontal(|ui| {
                            let (rect, _) =
                                ui.allocate_exact_size(Vec2::new(8.0, 16.0), Sense::hover());
                            ui.painter()
                                .circle_filled(rect.center(), 3.0, SUCCESS);
                            ui.add(
                                Label::new(
                                    RichText::new(format!(
                                        "Workshop item {} is ready to look up.",
                                        parsed.item_id
                                    ))
                                    .size(12.0)
                                    .color(TEXT_SOFT),
                                )
                                .wrap(),
                            );
                        });
                    }
                    Err(err) if self.input_touched => {
                        helper(ui, ERROR, &err.message);
                    }
                    Err(_) => {
                        helper(ui, MUTED, "Paste the full item link or its numeric ID.");
                    }
                }
            }
        });

        ui.add_space(12.0);

        // 2. Save location
        card(ui, |ui| {
            step_header(ui, "2", "Choose where to save items");
            ui.add_space(2.0);
            let mut browse_clicked = false;
            ui.add_enabled_ui(!self.running, |ui| {
                ui.horizontal(|ui| {
                    let button_w = 112.0;
                    let spacing = ui.spacing().item_spacing.x;
                    let field_w = (ui.available_width() - button_w - spacing).max(170.0);
                    let focused = ui.ctx().memory(|memory| memory.has_focus(id_save()));
                    ui.allocate_ui_with_layout(
                        Vec2::new(field_w, 42.0),
                        Layout::left_to_right(Align::Center),
                        |ui| {
                            input_frame(ui, focused, |ui| {
                                ui.add(
                                    TextEdit::singleline(&mut self.save_dir)
                                        .id(id_save())
                                        .frame(false)
                                        .margin(Margin::same(0))
                                        .font(FontId::proportional(14.5))
                                        .desired_width(f32::INFINITY)
                                        .hint_text(RichText::new("Pick a folder…").color(HINT)),
                                );
                            });
                        },
                    );
                    if ui
                        .add_sized(
                            Vec2::new(button_w, 42.0),
                            egui::Button::new(RichText::new("Browse…").color(TEXT))
                                .corner_radius(CornerRadius::same(9)),
                        )
                        .clicked()
                    {
                        browse_clicked = true;
                    }
                });
            });

            ui.add_space(5.0);
            if let Some(err) = self.save_dir_error() {
                helper(ui, ERROR, &err);
            } else {
                helper(ui, MUTED, SAVE_DIR_HELP);
            }

            if browse_clicked {
                self.browse_folder();
            }
        });

        ui.add_space(12.0);

        // Optional Steam account
        card(ui, |ui| {
            ui.add_enabled_ui(!self.running, |ui| {
                ui.horizontal(|ui| {
                    ui.scope(|ui| {
                        let widgets = &mut ui.style_mut().visuals.widgets;
                        widgets.inactive.bg_fill = INPUT_BG;
                        widgets.inactive.weak_bg_fill = INPUT_BG;
                        widgets.inactive.bg_stroke = Stroke::new(1.0_f32, BORDER);
                        widgets.inactive.fg_stroke = Stroke::new(1.5_f32, TEXT_SOFT);
                        widgets.hovered.bg_fill = INPUT_BG;
                        widgets.hovered.weak_bg_fill = INPUT_BG;
                        widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT);
                        widgets.hovered.fg_stroke = Stroke::new(1.5_f32, ACCENT_LIGHT);
                        widgets.active.bg_fill = ACCENT;
                        widgets.active.weak_bg_fill = ACCENT;
                        widgets.active.bg_stroke = Stroke::new(1.0_f32, ACCENT_LIGHT);
                        widgets.active.fg_stroke = Stroke::new(1.5_f32, Color32::WHITE);
                        for state in [
                            &mut widgets.inactive,
                            &mut widgets.hovered,
                            &mut widgets.active,
                        ] {
                            state.corner_radius = CornerRadius::same(4);
                        }
                        let response = ui.checkbox(
                            &mut self.use_account,
                            RichText::new("Use a Steam account").font(bold(14.5)).color(TEXT),
                        );
                        if response.changed() {
                            self.account_touched = false;
                            if self.use_account {
                                self.focus_account_next = true;
                            }
                        }
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(RichText::new("Optional").size(11.5).color(MUTED));
                    });
                });

                ui.add_space(2.0);
                helper(ui, MUTED, ACCOUNT_HELP);

                if self.use_account {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Steam username").size(13.0).color(TEXT_SOFT));
                        let focused = ui.ctx().memory(|memory| memory.has_focus(id_account()));
                        ui.allocate_ui_with_layout(
                            Vec2::new(280.0, 42.0),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                input_frame(ui, focused, |ui| {
                                    ui.add(
                                        TextEdit::singleline(&mut self.account_name)
                                            .id(id_account())
                                            .frame(false)
                                            .margin(Margin::same(0))
                                            .font(FontId::proportional(14.5))
                                            .desired_width(f32::INFINITY)
                                            .hint_text(
                                                RichText::new("Steam account name").color(HINT),
                                            ),
                                    );
                                });
                            },
                        );
                    });
                    ui.add_space(4.0);
                    if self.account_touched && self.account_name.trim().is_empty() {
                        helper(ui, ERROR, "Enter your Steam username.");
                    } else {
                        helper(
                            ui,
                            MUTED,
                            "Use the account name you type at Steam sign-in, not your profile name.",
                        );
                    }
                }
            });
        });

        ui.add_space(16.0);

        // Primary action row
        ui.horizontal(|ui| {
            let spacing = ui.spacing().item_spacing.x;
            let cancel_w = 122.0;
            let primary_w = if self.running {
                (ui.available_width() - cancel_w - spacing).max(160.0)
            } else {
                ui.available_width()
            };
            let primary_label = if self.running {
                "Downloading…"
            } else {
                "Download item"
            };
            if primary_button(
                ui,
                primary_w,
                48.0,
                primary_label,
                !self.running && !self.update_busy(),
            ) {
                start_requested = true;
            }
            if self.running {
                let cancel_label = if self.cancelling {
                    "Cancelling…"
                } else {
                    "Cancel"
                };
                if ui
                    .add_enabled(
                        !self.cancelling,
                        egui::Button::new(RichText::new(cancel_label).color(TEXT))
                            .corner_radius(CornerRadius::same(10))
                            .min_size(Vec2::new(cancel_w, 48.0)),
                    )
                    .clicked()
                {
                    self.cancelling = true;
                    self.cancel.store(true, Ordering::Relaxed);
                }
            }
        });

        ui.add_space(14.0);

        // Status card
        let status = self.status.clone();
        match status {
            Status::Idle => self.draw_status_idle(ui, None),
            Status::Notice(message) => self.draw_status_idle(ui, Some(message)),
            Status::Cancelled => self.draw_status_idle(
                ui,
                Some("Download cancelled. No item folder was added.".into()),
            ),
            Status::Working => self.draw_status_working(ui),
            Status::Success(outcome) => self.draw_status_success(ui, outcome),
            Status::Error(err) => self.draw_status_error(ui, err),
        }

        ui.add_space(12.0);
        self.draw_updates_card(ui);

        ui.add_space(12.0);
        helper(
            ui,
            MUTED,
            "Downloads use Valve's SteamCMD. This app is not affiliated with Valve. Always follow the game's own rules and mod install steps.",
        );

        start_requested
    }

    fn draw_header(&self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            draw_logo(ui, 46.0);
            ui.add_space(4.0);
            ui.vertical(|ui| {
                ui.add_space(1.0);
                ui.label(
                    RichText::new("Workshop Downloader")
                        .font(bold(24.0))
                        .color(TEXT),
                );
                ui.label(
                    RichText::new("Save any Steam Workshop item to a folder you choose.")
                        .size(13.5)
                        .color(MUTED),
                );
            });
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                egui::Frame::new()
                    .fill(CARD_SOFT)
                    .stroke(Stroke::new(1.0_f32, BORDER))
                    .corner_radius(CornerRadius::same(20))
                    .inner_margin(Margin::symmetric(12, 6))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new("Uses Valve's SteamCMD")
                                .size(11.5)
                                .color(MUTED),
                        );
                    });
                egui::Frame::new()
                    .fill(ACCENT_SOFT)
                    .stroke(Stroke::new(1.0_f32, ACCENT))
                    .corner_radius(CornerRadius::same(20))
                    .inner_margin(Margin::symmetric(10, 6))
                    .show(ui, |ui| {
                        ui.label(
                            RichText::new(format!("v{}", update::CURRENT_VERSION))
                                .font(bold(11.5))
                                .color(ACCENT_LIGHT),
                        );
                    });
            });
        });
    }

    fn draw_status_idle(&mut self, ui: &mut egui::Ui, notice: Option<String>) {
        status_card(ui, CARD, BORDER, |ui| {
            if let Some(message) = notice {
                ui.label(
                    RichText::new("Note")
                        .font(bold(15.5))
                        .color(ACCENT_LIGHT),
                );
                ui.add_space(3.0);
                ui.add(
                    Label::new(RichText::new(message).size(13.5).color(TEXT_SOFT)).wrap(),
                );
            } else {
                ui.label(
                    RichText::new("Ready to download")
                        .font(bold(15.5))
                        .color(TEXT),
                );
                ui.add_space(3.0);
                ui.add(
                    Label::new(
                        RichText::new(
                            "The app gets the item through Steam, then puts its files in a new folder inside the location you chose. From there, you can move the files into your game.",
                        )
                        .size(13.0)
                        .color(MUTED),
                    )
                    .wrap(),
                );
            }
            self.draw_logs(ui);
        });
    }

    fn draw_status_working(&mut self, ui: &mut egui::Ui) {
        let stage = self.stage.clone().unwrap_or(StageView {
            title: "Working…".into(),
            detail: "Please wait.".into(),
            progress: None,
        });
        status_card(ui, CARD, BORDER, |ui| {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(20.0).color(ACCENT_LIGHT));
                ui.add_space(2.0);
                ui.label(RichText::new(&stage.title).font(bold(16.5)).color(TEXT));
            });
            if let Some(item) = &self.current_item {
                ui.add_space(2.0);
                ui.add(
                    Label::new(
                        RichText::new(format!(
                            "{}  ·  Game {}  ·  Item {}",
                            item.title, item.app_id, item.id
                        ))
                        .size(12.0)
                        .color(MUTED),
                    )
                    .wrap(),
                );
            }
            ui.add_space(10.0);
            progress_bar(ui, stage.progress);
            ui.add_space(7.0);
            ui.add(
                Label::new(
                    RichText::new(if self.cancelling {
                        "Cancelling…".to_string()
                    } else {
                        stage.detail.clone()
                    })
                    .size(13.0)
                    .color(TEXT_SOFT),
                )
                .wrap(),
            );
            self.draw_logs(ui);
        });
    }

    fn draw_status_success(&mut self, ui: &mut egui::Ui, outcome: DownloadOutcome) {
        status_card(ui, SUCCESS_BG, SUCCESS_BORDER, |ui| {
            ui.horizontal(|ui| {
                success_icon(ui);
                ui.add_space(2.0);
                ui.label(
                    RichText::new("Saved to your folder")
                        .font(bold(16.5))
                        .color(TEXT),
                );
            });
            ui.add_space(3.0);
            ui.add(
                Label::new(
                    RichText::new(format!(
                        "{}  ·  {}, {}",
                        outcome.item.title,
                        file_count(outcome.files),
                        format_bytes(outcome.bytes)
                    ))
                    .size(12.5)
                    .color(TEXT_SOFT),
                )
                .wrap(),
            );
            ui.add_space(10.0);

            let path_text = outcome.output_dir.display().to_string();
            egui::Frame::new()
                .fill(INPUT_BG)
                .stroke(Stroke::new(1.0_f32, SUCCESS_BORDER))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(
                        Label::new(
                            RichText::new(&path_text)
                                .font(FontId::new(12.5, FontFamily::Monospace))
                                .color(TEXT),
                        )
                        .wrap(),
                    );
                });

            ui.add_space(9.0);
            ui.horizontal(|ui| {
                if ui
                    .add(
                        egui::Button::new(RichText::new("Open folder").color(TEXT))
                            .corner_radius(CornerRadius::same(8))
                            .min_size(Vec2::new(116.0, 36.0)),
                    )
                    .clicked()
                {
                    open_folder(&outcome.output_dir);
                }
                if ui
                    .add(
                        egui::Button::new(RichText::new("Copy path").color(TEXT))
                            .corner_radius(CornerRadius::same(8))
                            .min_size(Vec2::new(104.0, 36.0)),
                    )
                    .clicked()
                {
                    ui.ctx().copy_text(path_text.clone());
                }
            });

            ui.add_space(7.0);
            helper(
                ui,
                MUTED,
                "Next step: move or copy the files inside this folder into your game's mod folder. Each game has its own install steps.",
            );
            self.draw_logs(ui);
        });
    }

    fn draw_status_error(&mut self, ui: &mut egui::Ui, err: DownloadError) {
        status_card(ui, ERROR_BG, ERROR_BORDER, |ui| {
            ui.horizontal(|ui| {
                error_icon(ui);
                ui.add_space(2.0);
                ui.add(
                    Label::new(RichText::new(&err.message).font(bold(16.0)).color(TEXT)).wrap(),
                );
            });
            if let Some(hint) = &err.hint {
                ui.add_space(4.0);
                ui.add(Label::new(RichText::new(hint).size(13.0).color(TEXT_SOFT)).wrap());
            }
            if err.needs_account {
                ui.add_space(9.0);
                if ui
                    .add(
                        egui::Button::new(RichText::new("Use a Steam account").color(TEXT))
                            .corner_radius(CornerRadius::same(8))
                            .min_size(Vec2::new(174.0, 36.0)),
                    )
                    .clicked()
                {
                    self.use_account = true;
                    self.account_touched = false;
                    self.focus_account_next = true;
                    self.show_log = false;
                    self.status = Status::Notice(
                        "Steam account mode is on. Enter your Steam username above, then press Download item again."
                            .into(),
                    );
                }
            }
            self.draw_logs(ui);
        });
    }

    fn draw_logs(&mut self, ui: &mut egui::Ui) {
        if self.logs.is_empty() {
            return;
        }
        ui.add_space(7.0);
        let label = if self.show_log {
            "Hide activity log"
        } else {
            "Show activity log"
        };
        if ui
            .link(RichText::new(label).size(12.0).color(MUTED))
            .clicked()
        {
            self.show_log = !self.show_log;
        }
        if self.show_log {
            ui.add_space(4.0);
            egui::Frame::new()
                .fill(LOG_BG)
                .stroke(Stroke::new(1.0_f32, BORDER_SOFT))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(Margin::same(10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    egui::ScrollArea::vertical()
                        .max_height(150.0)
                        .auto_shrink([false, true])
                        .stick_to_bottom(true)
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 3.0;
                            for line in &self.logs {
                                ui.add(
                                    Label::new(
                                        RichText::new(line)
                                            .font(FontId::new(11.5, FontFamily::Monospace))
                                            .color(LOG_TEXT),
                                    )
                                    .wrap(),
                                );
                            }
                        });
                });
        }
    }

    fn draw_updates_card(&mut self, ui: &mut egui::Ui) {
        let status = self.update_status.clone();
        let can_act = !self.running && !self.update_busy();
        let mut action: Option<UpdateAction> = None;

        card(ui, |ui| {
            ui.horizontal(|ui| {
                let spacing = ui.spacing().item_spacing.x;
                let button_w = 158.0;
                let text_w = (ui.available_width() - button_w - spacing).max(170.0);
                ui.allocate_ui_with_layout(
                    Vec2::new(text_w, 0.0),
                    Layout::top_down(Align::LEFT),
                    |ui| {
                        ui.set_width(text_w);
                        match &status {
                            UpdateStatus::Idle => {
                                ui.label(RichText::new("App updates").font(bold(15.5)).color(TEXT));
                                ui.add_space(2.0);
                                helper(
                                    ui,
                                    MUTED,
                                    &format!(
                                        "Version {} · Check GitHub for the newest release.",
                                        update::CURRENT_VERSION
                                    ),
                                );
                            }
                            UpdateStatus::Checking => {
                                ui.horizontal(|ui| {
                                    ui.add(egui::Spinner::new().size(15.0).color(ACCENT_LIGHT));
                                    ui.label(
                                        RichText::new("Checking for updates…")
                                            .font(bold(15.5))
                                            .color(TEXT),
                                    );
                                });
                                ui.add_space(2.0);
                                helper(ui, MUTED, "Looking for the newest GitHub release.");
                            }
                            UpdateStatus::UpToDate { version } => {
                                ui.horizontal(|ui| {
                                    let (rect, _) = ui
                                        .allocate_exact_size(Vec2::new(9.0, 16.0), Sense::hover());
                                    ui.painter().circle_filled(rect.center(), 3.5, SUCCESS);
                                    ui.label(
                                        RichText::new("App updates").font(bold(15.5)).color(TEXT),
                                    );
                                });
                                ui.add_space(2.0);
                                let text = if version == update::CURRENT_VERSION {
                                    format!(
                                        "You have the newest version ({}).",
                                        update::CURRENT_VERSION
                                    )
                                } else {
                                    format!("You have the newest version. GitHub has {version}.")
                                };
                                helper(ui, MUTED, &text);
                            }
                            UpdateStatus::Available(release) => {
                                ui.label(
                                    RichText::new("Update available")
                                        .font(bold(15.5))
                                        .color(ACCENT_LIGHT),
                                );
                                ui.add_space(2.0);
                                helper(
                                    ui,
                                    TEXT_SOFT,
                                    &format!(
                                        "Version {} is ready to download. You have {}.",
                                        release.version,
                                        update::CURRENT_VERSION
                                    ),
                                );
                                ui.add_space(2.0);
                                if ui
                                    .link(
                                        RichText::new("View release on GitHub")
                                            .size(12.0)
                                            .color(MUTED),
                                    )
                                    .clicked()
                                {
                                    action =
                                        Some(UpdateAction::OpenRelease(release.html_url.clone()));
                                }
                            }
                            UpdateStatus::Downloading {
                                release,
                                target,
                                received,
                                total,
                            } => {
                                ui.horizontal(|ui| {
                                    ui.add(egui::Spinner::new().size(15.0).color(ACCENT_LIGHT));
                                    ui.label(
                                        RichText::new(format!(
                                            "Downloading the {} version…",
                                            target.label()
                                        ))
                                        .font(bold(15.5))
                                        .color(TEXT),
                                    );
                                });
                                ui.add_space(2.0);
                                helper(
                                    ui,
                                    MUTED,
                                    &update_progress_text(*received, *total, &release.version),
                                );
                            }
                            UpdateStatus::Installed { version } => {
                                ui.label(
                                    RichText::new("Update installed")
                                        .font(bold(15.5))
                                        .color(SUCCESS),
                                );
                                ui.add_space(2.0);
                                helper(
                                    ui,
                                    TEXT_SOFT,
                                    &format!(
                                        "Version {version} is in place. Restart the app to use it."
                                    ),
                                );
                            }
                            UpdateStatus::Saved { release, path } => {
                                let saved_for = TargetOs::current().other();
                                ui.label(
                                    RichText::new("Update saved to Downloads")
                                        .font(bold(15.5))
                                        .color(TEXT),
                                );
                                ui.add_space(2.0);
                                helper(
                                    ui,
                                    TEXT_SOFT,
                                    &format!(
                                        "The {} file is ready to install when you need it:",
                                        saved_for.label()
                                    ),
                                );
                                helper(ui, MUTED, &path.display().to_string());
                                ui.add_space(2.0);
                                if can_act
                                    && ui
                                        .link(
                                            RichText::new(format!(
                                                "Also get the {} version",
                                                TargetOs::current().label()
                                            ))
                                            .size(12.0)
                                            .color(MUTED),
                                        )
                                        .clicked()
                                {
                                    action = Some(UpdateAction::OpenDialog(release.clone()));
                                }
                            }
                            UpdateStatus::Error {
                                message,
                                hint,
                                release,
                            } => {
                                ui.label(
                                    RichText::new("Update failed")
                                        .font(bold(15.5))
                                        .color(ERROR),
                                );
                                ui.add_space(2.0);
                                ui.add(
                                    Label::new(RichText::new(message).size(12.5).color(TEXT_SOFT))
                                        .wrap(),
                                );
                                if let Some(hint) = hint {
                                    ui.add(
                                        Label::new(RichText::new(hint).size(12.0).color(MUTED))
                                            .wrap(),
                                    );
                                }
                                if let Some(release) = release {
                                    if ui
                                        .link(
                                            RichText::new("View release on GitHub")
                                                .size(12.0)
                                                .color(MUTED),
                                        )
                                        .clicked()
                                    {
                                        action = Some(UpdateAction::OpenRelease(
                                            release.html_url.clone(),
                                        ));
                                    }
                                }
                            }
                        }
                    },
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let (label, accent, primary) = update_primary_action(&status, can_act);
                    if action_button(ui, button_w, 40.0, label, accent, primary.is_some()) {
                        action = primary;
                    }
                });
            });

            if let UpdateStatus::Downloading {
                received, total, ..
            } = &status
            {
                let progress = total
                    .filter(|total| *total > 0)
                    .map(|total| (*received as f32 / total as f32).clamp(0.0, 1.0));
                ui.add_space(10.0);
                progress_bar(ui, progress);
            }
        });

        let Some(action) = action else {
            return;
        };
        match action {
            UpdateAction::Check => self.start_update_check(ui.ctx()),
            UpdateAction::OpenDialog(release) => {
                if !self.running && !self.update_busy() {
                    self.update_status = UpdateStatus::Available(release);
                    self.show_update_dialog = true;
                }
            }
            UpdateAction::Restart => self.restart_app(ui.ctx()),
            UpdateAction::OpenFolder(path) => open_folder(&path),
            UpdateAction::OpenRelease(url) => open_url(&url),
        }
    }

    fn draw_update_dialog(&mut self, ctx: &egui::Context) {
        let release = match &self.update_status {
            UpdateStatus::Available(release) => release.clone(),
            UpdateStatus::Error {
                release: Some(release),
                ..
            } => release.clone(),
            _ => {
                self.show_update_dialog = false;
                return;
            }
        };

        let mut chosen: Option<TargetOs> = None;
        let mut cancel = false;
        let frame = egui::Frame::new()
            .fill(CARD)
            .stroke(Stroke::new(1.0_f32, BORDER))
            .corner_radius(CornerRadius::same(16))
            .inner_margin(Margin::symmetric(22, 20));
        let modal = egui::Modal::new(egui::Id::new("update_choice_dialog"))
            .frame(frame)
            .backdrop_color(Color32::from_black_alpha(170))
            .show(ctx, |ui| {
                ui.set_width(520.0);
                ui.label(
                    RichText::new(format!("Version {} is available", release.version))
                        .font(bold(19.0))
                        .color(TEXT),
                );
                ui.add_space(4.0);
                ui.add(
                    Label::new(
                        RichText::new("Which version would you like to download?")
                            .size(14.0)
                            .color(TEXT_SOFT),
                    )
                    .wrap(),
                );
                ui.add_space(14.0);
                ui.spacing_mut().item_spacing.y = 10.0;
                for target in [TargetOs::Windows, TargetOs::Linux] {
                    let available = release.asset_url(target).is_some();
                    if target_card(ui, target, available) {
                        chosen = Some(target);
                    }
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "You have version {}.",
                            update::CURRENT_VERSION
                        ))
                        .size(12.0)
                        .color(MUTED),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(
                                egui::Button::new(RichText::new("Cancel").color(TEXT))
                                    .corner_radius(CornerRadius::same(8))
                                    .min_size(Vec2::new(92.0, 34.0)),
                            )
                            .clicked()
                        {
                            cancel = true;
                        }
                    });
                });
            });
        if modal.should_close() {
            cancel = true;
        }

        if let Some(target) = chosen {
            self.update_status = UpdateStatus::Available(release);
            self.start_update_download(ctx, target);
        } else if cancel {
            self.show_update_dialog = false;
        }
    }
}

impl eframe::App for WorkshopApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_worker();
        self.poll_update();

        if self.first_frame {
            self.first_frame = false;
            ctx.memory_mut(|memory| memory.request_focus(id_input()));
        }
        if self.focus_account_next {
            self.focus_account_next = false;
            ctx.memory_mut(|memory| memory.request_focus(id_account()));
        }
        if self.running || self.update_busy() {
            ctx.request_repaint_after(Duration::from_millis(60));
        }

        let enter_pressed = ctx.input(|input| input.key_pressed(egui::Key::Enter));
        let text_field_focused = ctx.memory(|memory| {
            memory.has_focus(id_input()) || memory.has_focus(id_account())
        });

        let mut start_requested = false;

        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(BG)
                    .inner_margin(Margin::symmetric(22, 18)),
            )
            .show(ctx, |ui| {
                let available = ui.available_width();
                let content_width = available.min(830.0);
                let side_pad = ((available - content_width) / 2.0).max(0.0);
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.add_space(side_pad);
                            ui.vertical(|ui| {
                                ui.set_width(content_width);
                                if self.draw_content(ui) {
                                    start_requested = true;
                                }
                            });
                        });
                    });
            });

        if self.show_update_dialog {
            self.draw_update_dialog(ctx);
        }

        if !self.running
            && !self.update_busy()
            && !self.show_update_dialog
            && (start_requested || (enter_pressed && text_field_focused))
        {
            self.start_download(ctx);
        }
    }
}

// ---------------------------------------------------------------------------
// Styling and drawing helpers
// ---------------------------------------------------------------------------

fn id_input() -> egui::Id {
    egui::Id::new("workshop_input")
}

fn id_save() -> egui::Id {
    egui::Id::new("workshop_save_dir")
}

fn id_account() -> egui::Id {
    egui::Id::new("workshop_account_name")
}

fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let (regular_path, bold_path) = system_font_files();

    if let Some(bytes) = regular_path.and_then(|path| std::fs::read(path).ok()) {
        fonts.font_data.insert(
            "app-ui-font".to_owned(),
            Arc::new(egui::FontData::from_owned(bytes)),
        );
        if let Some(chain) = fonts.families.get_mut(&FontFamily::Proportional) {
            chain.insert(0, "app-ui-font".to_owned());
        }
        if let Some(chain) = fonts.families.get_mut(&FontFamily::Monospace) {
            chain.push("app-ui-font".to_owned());
        }
    }

    let mut bold_chain = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    if let Some(bytes) = bold_path.and_then(|path| std::fs::read(path).ok()) {
        fonts.font_data.insert(
            "app-ui-font-bold".to_owned(),
            Arc::new(egui::FontData::from_owned(bytes)),
        );
        bold_chain.insert(0, "app-ui-font-bold".to_owned());
    }
    fonts
        .families
        .insert(FontFamily::Name("bold".into()), bold_chain);

    ctx.set_fonts(fonts);
}

#[cfg(windows)]
fn system_font_files() -> (Option<PathBuf>, Option<PathBuf>) {
    (
        Some(r"C:\Windows\Fonts\segoeui.ttf".into()),
        Some(r"C:\Windows\Fonts\seguisb.ttf".into()),
    )
}

#[cfg(target_os = "linux")]
fn system_font_files() -> (Option<PathBuf>, Option<PathBuf>) {
    const PAIRS: [(&str, &str); 7] = [
        (
            "/usr/share/fonts/TTF/DejaVuSans.ttf",
            "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
        ),
        (
            "/usr/share/fonts/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/dejavu/DejaVuSans-Bold.ttf",
        ),
        (
            "/usr/share/fonts/noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/noto/NotoSans-Bold.ttf",
        ),
        (
            "/usr/share/fonts/TTF/NotoSans-Regular.ttf",
            "/usr/share/fonts/TTF/NotoSans-Bold.ttf",
        ),
        (
            "/usr/share/fonts/liberation/LiberationSans-Regular.ttf",
            "/usr/share/fonts/liberation/LiberationSans-Bold.ttf",
        ),
        (
            "/usr/share/fonts/ubuntu/Ubuntu-R.ttf",
            "/usr/share/fonts/ubuntu/Ubuntu-B.ttf",
        ),
        (
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
        ),
    ];
    for (regular, bold) in PAIRS {
        let regular = Path::new(regular);
        if regular.is_file() {
            let bold = Path::new(bold);
            return (
                Some(regular.to_path_buf()),
                bold.is_file().then(|| bold.to_path_buf()),
            );
        }
    }
    (None, None)
}

#[cfg(not(any(windows, target_os = "linux")))]
fn system_font_files() -> (Option<PathBuf>, Option<PathBuf>) {
    (None, None)
}

fn install_style(ctx: &egui::Context) {
    use egui::style::WidgetVisuals;

    let mut style = (*ctx.style()).clone();
    let mut visuals = egui::Visuals::dark();

    visuals.dark_mode = true;
    visuals.panel_fill = BG;
    visuals.window_fill = CARD;
    visuals.window_stroke = Stroke::new(1.0_f32, BORDER);
    visuals.window_corner_radius = CornerRadius::same(12);
    visuals.menu_corner_radius = CornerRadius::same(8);
    visuals.extreme_bg_color = INPUT_BG;
    visuals.faint_bg_color = CARD_SOFT;
    visuals.code_bg_color = LOG_BG;
    visuals.hyperlink_color = ACCENT_LIGHT;
    visuals.error_fg_color = ERROR;
    visuals.selection.bg_fill = ACCENT;
    visuals.selection.stroke = Stroke::new(1.0_f32, Color32::WHITE);

    visuals.widgets.noninteractive = WidgetVisuals {
        bg_fill: CARD,
        weak_bg_fill: CARD,
        bg_stroke: Stroke::new(1.0_f32, BORDER),
        fg_stroke: Stroke::new(1.0_f32, TEXT_SOFT),
        corner_radius: CornerRadius::same(8),
        expansion: 0.0,
    };
    visuals.widgets.inactive = WidgetVisuals {
        bg_fill: BUTTON_BG,
        weak_bg_fill: BUTTON_BG,
        bg_stroke: Stroke::new(1.0_f32, BORDER),
        fg_stroke: Stroke::new(1.0_f32, TEXT),
        corner_radius: CornerRadius::same(8),
        expansion: 0.0,
    };
    visuals.widgets.hovered = WidgetVisuals {
        bg_fill: BUTTON_HOVER,
        weak_bg_fill: BUTTON_HOVER,
        bg_stroke: Stroke::new(1.0_f32, ACCENT),
        fg_stroke: Stroke::new(1.0_f32, Color32::WHITE),
        corner_radius: CornerRadius::same(8),
        expansion: 0.0,
    };
    visuals.widgets.active = WidgetVisuals {
        bg_fill: BUTTON_ACTIVE,
        weak_bg_fill: BUTTON_ACTIVE,
        bg_stroke: Stroke::new(1.0_f32, ACCENT_LIGHT),
        fg_stroke: Stroke::new(1.0_f32, Color32::WHITE),
        corner_radius: CornerRadius::same(8),
        expansion: 0.0,
    };
    visuals.widgets.open = visuals.widgets.inactive;

    style.visuals = visuals;
    style.spacing.item_spacing = Vec2::new(10.0, 8.0);
    style.spacing.button_padding = Vec2::new(14.0, 8.0);
    style.spacing.interact_size.y = 38.0;
    style.text_styles.insert(
        egui::TextStyle::Body,
        FontId::new(14.5, FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Button,
        FontId::new(14.0, FontFamily::Proportional),
    );
    style.text_styles.insert(
        egui::TextStyle::Small,
        FontId::new(12.0, FontFamily::Proportional),
    );

    ctx.set_style(style);
}

fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::new()
        .fill(CARD)
        .stroke(Stroke::new(1.0_f32, BORDER))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(Margin::symmetric(18, 15))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

fn status_card<R>(
    ui: &mut egui::Ui,
    fill: Color32,
    stroke: Color32,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, stroke))
        .corner_radius(CornerRadius::same(14))
        .inner_margin(Margin::symmetric(18, 16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

fn input_frame<R>(ui: &mut egui::Ui, focused: bool, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::new()
        .fill(INPUT_BG)
        .stroke(Stroke::new(1.0_f32, if focused { ACCENT } else { BORDER }))
        .corner_radius(CornerRadius::same(9))
        .inner_margin(Margin::symmetric(12, 9))
        .show(ui, |ui| {
            ui.set_min_height(22.0);
            add(ui)
        })
        .inner
}

fn step_header(ui: &mut egui::Ui, number: &str, text: &str) {
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::hover());
        let painter = ui.painter();
        painter.circle_filled(rect.center(), 12.0, ACCENT_SOFT);
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            number,
            bold(12.0),
            ACCENT_LIGHT,
        );
        ui.add_space(2.0);
        ui.label(RichText::new(text).font(bold(15.5)).color(TEXT));
    });
}

fn helper(ui: &mut egui::Ui, color: Color32, text: &str) {
    ui.add(Label::new(RichText::new(text).size(12.0).color(color)).wrap());
}

fn primary_button(
    ui: &mut egui::Ui,
    width: f32,
    height: f32,
    text: &str,
    enabled: bool,
) -> bool {
    ui.scope(|ui| {
        let widgets = &mut ui.style_mut().visuals.widgets;
        widgets.inactive.bg_fill = ACCENT;
        widgets.inactive.weak_bg_fill = ACCENT;
        widgets.inactive.bg_stroke = Stroke::NONE;
        widgets.inactive.fg_stroke = Stroke::new(1.5_f32, Color32::WHITE);
        widgets.inactive.corner_radius = CornerRadius::same(10);

        widgets.hovered.bg_fill = ACCENT_HOVER;
        widgets.hovered.weak_bg_fill = ACCENT_HOVER;
        widgets.hovered.bg_stroke = Stroke::new(1.0_f32, ACCENT_LIGHT);
        widgets.hovered.fg_stroke = Stroke::new(1.5_f32, Color32::WHITE);
        widgets.hovered.corner_radius = CornerRadius::same(10);

        widgets.active.bg_fill = ACCENT_ACTIVE;
        widgets.active.weak_bg_fill = ACCENT_ACTIVE;
        widgets.active.bg_stroke = Stroke::NONE;
        widgets.active.fg_stroke = Stroke::new(1.5_f32, Color32::WHITE);
        widgets.active.corner_radius = CornerRadius::same(10);

        widgets.noninteractive.bg_fill = BUTTON_ACTIVE;
        widgets.noninteractive.weak_bg_fill = BUTTON_ACTIVE;
        widgets.noninteractive.bg_stroke = Stroke::NONE;
        widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, MUTED);
        widgets.noninteractive.corner_radius = CornerRadius::same(10);

        let text_color = if enabled { Color32::WHITE } else { MUTED };
        ui.add_enabled(
            enabled,
            egui::Button::new(RichText::new(text).font(bold(16.0)).color(text_color))
                .corner_radius(CornerRadius::same(10))
                .min_size(Vec2::new(width, height)),
        )
        .clicked()
    })
    .inner
}

/// Label, accent style, and action for the main button of the updates card.
/// `None` as the action means the button is shown but disabled.
fn update_primary_action(
    status: &UpdateStatus,
    can_act: bool,
) -> (&'static str, bool, Option<UpdateAction>) {
    match status {
        UpdateStatus::Idle => (
            "Check for updates",
            false,
            can_act.then_some(UpdateAction::Check),
        ),
        UpdateStatus::Checking => ("Checking…", false, None),
        UpdateStatus::UpToDate { .. } => (
            "Check again",
            false,
            can_act.then_some(UpdateAction::Check),
        ),
        UpdateStatus::Available(release) => (
            "Update…",
            true,
            can_act.then(|| UpdateAction::OpenDialog(release.clone())),
        ),
        UpdateStatus::Downloading { .. } => ("Downloading…", true, None),
        UpdateStatus::Installed { .. } => (
            "Restart app",
            true,
            can_act.then_some(UpdateAction::Restart),
        ),
        UpdateStatus::Saved { path, .. } => (
            "Open folder",
            false,
            can_act.then(|| UpdateAction::OpenFolder(path.clone())),
        ),
        UpdateStatus::Error { release, .. } => match release {
            Some(release) => (
                "Update…",
                true,
                can_act.then(|| UpdateAction::OpenDialog(release.clone())),
            ),
            None => (
                "Try again",
                false,
                can_act.then_some(UpdateAction::Check),
            ),
        },
    }
}

fn action_button(
    ui: &mut egui::Ui,
    width: f32,
    height: f32,
    label: &str,
    accent: bool,
    enabled: bool,
) -> bool {
    if accent {
        primary_button(ui, width, height, label, enabled)
    } else {
        let text_color = if enabled { TEXT } else { MUTED };
        ui.add_enabled(
            enabled,
            egui::Button::new(RichText::new(label).font(bold(14.0)).color(text_color))
                .corner_radius(CornerRadius::same(10))
                .min_size(Vec2::new(width, height)),
        )
        .clicked()
    }
}

fn update_progress_text(received: u64, total: Option<u64>, version: &str) -> String {
    match total.filter(|total| *total > 0) {
        Some(total) => format!(
            "Version {version} · {} of {}",
            format_bytes(received),
            format_bytes(total)
        ),
        None => format!("Version {version} · {} downloaded", format_bytes(received)),
    }
}

/// Clickable card in the update dialog for one of the two release files.
fn target_card(ui: &mut egui::Ui, target: TargetOs, available: bool) -> bool {
    let width = ui.available_width();
    let height = 70.0;
    let sense = if available {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), sense);
    let hovered = available && response.hovered();
    let fill = if !available {
        BUTTON_ACTIVE
    } else if hovered {
        BUTTON_HOVER
    } else {
        BUTTON_BG
    };
    let stroke = if hovered {
        Stroke::new(1.5_f32, ACCENT)
    } else if available {
        Stroke::new(1.0_f32, BORDER)
    } else {
        Stroke::new(1.0_f32, BORDER_SOFT)
    };
    let painter = ui.painter();
    painter.rect(
        rect,
        CornerRadius::same(10),
        fill,
        stroke,
        egui::StrokeKind::Inside,
    );

    let left = rect.left() + 16.0;
    painter.text(
        egui::pos2(left, rect.top() + 21.0),
        Align2::LEFT_CENTER,
        target.label(),
        bold(15.5),
        if available { TEXT } else { MUTED },
    );
    if target == TargetOs::current() {
        painter.text(
            egui::pos2(rect.right() - 16.0, rect.top() + 21.0),
            Align2::RIGHT_CENTER,
            "This computer",
            FontId::proportional(11.5),
            if available { ACCENT_LIGHT } else { MUTED },
        );
    }
    let detail = if !available {
        format!("{} · Not in this release", target.asset_name())
    } else if target == TargetOs::current() {
        format!("{} · Installs automatically", target.asset_name())
    } else {
        format!("{} · Saves to Downloads", target.asset_name())
    };
    painter.text(
        egui::pos2(left, rect.bottom() - 20.0),
        Align2::LEFT_CENTER,
        detail,
        FontId::proportional(12.0),
        if available { MUTED } else { HINT },
    );
    if hovered {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    available && response.clicked()
}

fn progress_bar(ui: &mut egui::Ui, progress: Option<f32>) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 8.0), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(4), TRACK);

    match progress {
        Some(value) => {
            let pct = value.clamp(0.0, 1.0);
            if pct > 0.0 {
                let mut fill_rect = rect;
                fill_rect.set_width((rect.width() * pct).max(8.0).min(rect.width()));
                painter.rect_filled(fill_rect, CornerRadius::same(4), ACCENT);
            }
        }
        None => {
            let time = ui.input(|input| input.time) as f32;
            let segment = 0.28;
            let travel = 1.0 + segment;
            let start = (time * 0.45) % travel - segment;
            let x0 = start.clamp(0.0, 1.0);
            let x1 = (start + segment).clamp(0.0, 1.0);
            if x1 > x0 {
                let mut fill_rect = rect;
                let left = rect.left() + rect.width() * x0;
                let right = rect.left() + rect.width() * x1;
                fill_rect.set_left(left);
                fill_rect.set_right(right);
                painter.rect_filled(fill_rect, CornerRadius::same(4), ACCENT);
            }
        }
    }
}

fn draw_logo(ui: &mut egui::Ui, size: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(13), Color32::from_rgb(24, 82, 136));
    let center = rect.center();
    let s = size / 46.0;
    let stroke = Stroke::new(3.2 * s, Color32::WHITE);

    painter.line_segment(
        [
            center + Vec2::new(0.0, -12.0 * s),
            center + Vec2::new(0.0, 3.0 * s),
        ],
        stroke,
    );
    painter.line_segment(
        [
            center + Vec2::new(-6.5 * s, -2.5 * s),
            center + Vec2::new(0.0, 4.5 * s),
        ],
        stroke,
    );
    painter.line_segment(
        [
            center + Vec2::new(6.5 * s, -2.5 * s),
            center + Vec2::new(0.0, 4.5 * s),
        ],
        stroke,
    );
    painter.line_segment(
        [
            center + Vec2::new(-11.5 * s, 7.5 * s),
            center + Vec2::new(-11.5 * s, 11.5 * s),
        ],
        stroke,
    );
    painter.line_segment(
        [
            center + Vec2::new(-11.5 * s, 11.5 * s),
            center + Vec2::new(11.5 * s, 11.5 * s),
        ],
        stroke,
    );
    painter.line_segment(
        [
            center + Vec2::new(11.5 * s, 11.5 * s),
            center + Vec2::new(11.5 * s, 7.5 * s),
        ],
        stroke,
    );
}

fn success_icon(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::hover());
    let painter = ui.painter();
    let center = rect.center();
    painter.circle_filled(center, 12.0, SUCCESS);
    let stroke = Stroke::new(2.4_f32, Color32::from_rgb(10, 38, 26));
    painter.line_segment(
        [
            center + Vec2::new(-5.5, 0.0),
            center + Vec2::new(-1.5, 4.2),
        ],
        stroke,
    );
    painter.line_segment(
        [
            center + Vec2::new(-1.5, 4.2),
            center + Vec2::new(5.8, -4.0),
        ],
        stroke,
    );
}

fn error_icon(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::hover());
    let painter = ui.painter();
    let center = rect.center();
    painter.circle_filled(center, 12.0, ERROR);
    painter.text(
        center + Vec2::new(0.0, -0.5),
        Align2::CENTER_CENTER,
        "!",
        bold(15.0),
        Color32::from_rgb(48, 14, 20),
    );
}

fn load_window_icon() -> Option<egui::IconData> {
    let data = include_bytes!("../assets/icon.ico");
    let directory = ico::IconDir::read(std::io::Cursor::new(data.as_slice())).ok()?;
    let entry = directory
        .entries()
        .iter()
        .max_by_key(|entry| entry.width() * entry.height())?;
    let image = entry.decode().ok()?;
    Some(egui::IconData {
        rgba: image.rgba_data().to_vec(),
        width: image.width(),
        height: image.height(),
    })
}

#[cfg(windows)]
fn open_folder(path: &Path) {
    let _ = ProcessCommand::new("explorer.exe").arg(path).spawn();
}

#[cfg(not(windows))]
fn open_folder(path: &Path) {
    // xdg-open is the usual desktop opener. gio is a fallback when xdg-utils is not installed.
    if ProcessCommand::new("xdg-open").arg(path).spawn().is_err() {
        let _ = ProcessCommand::new("gio").arg("open").arg(path).spawn();
    }
}

#[cfg(windows)]
fn open_url(url: &str) {
    let _ = ProcessCommand::new("rundll32.exe")
        .args(["url.dll,FileProtocolHandler", url])
        .spawn();
}

#[cfg(not(windows))]
fn open_url(url: &str) {
    if ProcessCommand::new("xdg-open").arg(url).spawn().is_err() {
        let _ = ProcessCommand::new("gio").args(["open", url]).spawn();
    }
}

fn main() -> eframe::Result {
    update::cleanup_old_binary();
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Workshop Downloader")
        .with_inner_size([900.0, 940.0])
        .with_min_inner_size([700.0, 640.0]);
    if let Some(icon) = load_window_icon() {
        viewport = viewport.with_icon(Arc::new(icon));
    }

    let options = eframe::NativeOptions {
        viewport,
        centered: true,
        ..Default::default()
    };

    eframe::run_native(
        "Workshop Downloader",
        options,
        Box::new(|cc| Ok(Box::new(WorkshopApp::new(cc)))),
    )
}

