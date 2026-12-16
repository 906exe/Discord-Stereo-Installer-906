//! egui front-end. Same layout and behaviour as the WinForms GUI in
//! DiscordVoiceFixer.ps1: client picker, options, status console, progress
//! bar and the row of action buttons.

use crate::backup::{self, BackupEntry};
use crate::clients;
use crate::config;
use crate::fix;
use crate::phoenix;
use crate::process;
use crate::state::{self, Settings};
use crate::util::{self, Level, Reporter};
use eframe::egui;
use egui::{Color32, RichText};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender};
use std::sync::Mutex;
use std::time::{Duration, Instant};

// 906 palette: graphite-night base, emerald primary, cyan accent.
const BG: Color32 = Color32::from_rgb(13, 17, 22);
const CONTROL_BG: Color32 = Color32::from_rgb(20, 26, 34);
const PRIMARY: Color32 = Color32::from_rgb(16, 185, 129);
const SECONDARY: Color32 = Color32::from_rgb(43, 53, 68);
const WARNING: Color32 = Color32::from_rgb(245, 158, 11);
const SUCCESS: Color32 = Color32::from_rgb(52, 168, 110);
const ACCENT: Color32 = Color32::from_rgb(34, 211, 238);
const TEXT_PRIMARY: Color32 = Color32::from_rgb(236, 244, 248);
const TEXT_SECONDARY: Color32 = Color32::from_rgb(148, 163, 184);
const BORDER: Color32 = Color32::from_rgb(43, 53, 68);

fn level_color(level: Level) -> Color32 {
    match level {
        Level::White => Color32::WHITE,
        Level::Red => Color32::from_rgb(255, 96, 96),
        Level::Yellow => Color32::from_rgb(255, 224, 102),
        Level::LimeGreen => Color32::from_rgb(126, 217, 110),
        Level::Cyan => Color32::from_rgb(110, 205, 232),
        Level::Orange => Color32::from_rgb(255, 165, 64),
        Level::Magenta => Color32::from_rgb(220, 130, 235),
        Level::Blue => Color32::from_rgb(120, 160, 255),
    }
}

/// Messages from the worker thread to the UI thread.
enum UiMsg {
    Log(String, Level),
    Progress(u8),
    Confirm {
        title: String,
        message: String,
        reply: SyncSender<bool>,
    },
    Info {
        title: String,
        message: String,
    },
    Done,
}

/// Reporter used by the worker thread: ships everything over the channel.
struct GuiReporter {
    tx: Sender<UiMsg>,
    ctx: egui::Context,
}

impl Reporter for GuiReporter {
    fn log(&self, message: &str, level: Level) {
        util::write_log(message, "INFO");
        let _ = self.tx.send(UiMsg::Log(message.to_string(), level));
        self.ctx.request_repaint();
    }

    fn progress(&self, pct: u8) {
        let _ = self.tx.send(UiMsg::Progress(pct));
        self.ctx.request_repaint();
    }

    fn confirm(&self, title: &str, message: &str) -> bool {
        let (tx, rx) = mpsc::sync_channel::<bool>(1);
        let _ = self.tx.send(UiMsg::Confirm {
            title: title.to_string(),
            message: message.to_string(),
            reply: tx,
        });
        self.ctx.request_repaint();
        // Ten minutes is plenty for a human to answer; prevents a wedged thread forever.
        rx.recv_timeout(Duration::from_secs(600)).unwrap_or(false)
    }

    fn info(&self, title: &str, message: &str) {
        let _ = self.tx.send(UiMsg::Info {
            title: title.to_string(),
            message: message.to_string(),
        });
        self.ctx.request_repaint();
    }
}

/// Collects log lines synchronously (used for fast UI-thread operations).
struct VecReporter {
    logs: Mutex<Vec<(Level, String)>>,
}

impl VecReporter {
    fn new() -> Self {
        Self {
            logs: Mutex::new(Vec::new()),
        }
    }

    fn take(&self) -> Vec<(Level, String)> {
        self.logs.lock().map(|mut v| std::mem::take(&mut *v)).unwrap_or_default()
    }
}

impl Reporter for VecReporter {
    fn log(&self, message: &str, level: Level) {
        if let Ok(mut logs) = self.logs.lock() {
            logs.push((level, message.to_string()));
        }
    }
}

enum Op {
    StartFix(usize),
    FixAll,
    Verify(usize),
    Check(usize),
    Rollback { index: usize, entry: BackupEntry },
    EqApo { index: usize },
    PhoenixPatch,
    PhoenixRestore,
    SaveInstaller,
}

fn run_op(op: Op, settings: &Settings, rep: &GuiReporter) -> Result<(), String> {
    match op {
        Op::StartFix(i) => fix::run_start_fix(i, settings, rep),
        Op::FixAll => fix::run_fix_all(settings, rep),
        Op::Verify(i) => {
            fix::run_verify(i, rep);
            Ok(())
        }
        Op::Check(i) => {
            fix::run_check(i, settings, rep);
            Ok(())
        }
        Op::Rollback { index, entry } => {
            fix::run_rollback(index, &entry, settings, rep);
            Ok(())
        }
        Op::EqApo { index } => {
            fix::run_eq_apo_button(index, settings, rep);
            Ok(())
        }
        Op::PhoenixPatch => fix::run_phoenix_patch(settings, rep),
        Op::PhoenixRestore => fix::run_phoenix_restore(rep),
        Op::SaveInstaller => {
            fix::save_installer_copy(rep, false);
            Ok(())
        }
    }
}

struct WorkerConfirm {
    title: String,
    message: String,
    reply: SyncSender<bool>,
}

struct InfoBox {
    title: String,
    message: String,
}

struct BackupPicker {
    entries: Vec<BackupEntry>,
    selected: Option<usize>,
}

struct RollbackConfirm {
    entry: BackupEntry,
}

struct StartupAutoFix {
    message: String,
}

pub struct StereoApp {
    ctx: egui::Context,
    settings: Settings,
    selected_index: usize,
    logs: Vec<(String, Level, String)>,
    progress: u8,
    busy: bool,
    rx: Option<Receiver<UiMsg>>,
    worker_confirm: Option<WorkerConfirm>,
    info_box: Option<InfoBox>,
    backup_picker: Option<BackupPicker>,
    rollback_confirm: Option<RollbackConfirm>,
    startup_autofix: Option<StartupAutoFix>,
    running: bool,
    last_running_check: Instant,
    update_label: String,
    update_color: Color32,
    installer_label: String,
    installer_label_color: Color32,
    phoenix_targets: Vec<phoenix::PhoenixTarget>,
}

impl StereoApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        cc.egui_ctx.set_visuals(egui::Visuals::dark());
        let settings = state::load_settings();
        let selected_index = settings.selected_client_index.min(clients::client_defs().len() - 1);
        let mut app = Self {
            ctx: cc.egui_ctx.clone(),
            settings,
            selected_index,
            logs: Vec::new(),
            progress: 0,
            busy: false,
            rx: None,
            worker_confirm: None,
            info_box: None,
            backup_picker: None,
            rollback_confirm: None,
            startup_autofix: None,
            running: false,
            last_running_check: Instant::now() - Duration::from_secs(10),
            update_label: String::new(),
            update_color: TEXT_SECONDARY,
            installer_label: String::new(),
            installer_label_color: TEXT_SECONDARY,
            phoenix_targets: phoenix::scan_targets(),
        };
        app.tick_running_check();
        app.refresh_headers(false);
        app.check_startup_autofix();
        app
    }

    fn push_log(&mut self, message: &str, level: Level) {
        let ts = chrono::Local::now().format("%H:%M:%S").to_string();
        self.logs.push((ts, level, message.to_string()));
    }

    fn tick_running_check(&mut self) {
        if self.last_running_check.elapsed() < Duration::from_secs(5) {
            return;
        }
        self.last_running_check = Instant::now();
        self.running = process::any_running(config::MAIN_PROCESSES);
    }

    /// SelectedIndexChanged + label updates.
    fn refresh_headers(&mut self, log_lines: bool) {
        self.update_label.clear();
        let def = &clients::client_defs()[self.selected_index];
        match clients::get_real_client_path(def) {
            None => {
                self.update_label = "Client not found".to_string();
                self.update_color = TEXT_SECONDARY;
            }
            Some(bp) => match state::check_discord_updated(&bp, def.name) {
                Some(uc) if uc.updated => {
                    self.update_label = format!(
                        "Discord updated! v{} -> v{} - Fix recommended",
                        uc.old_version.unwrap_or_default(),
                        uc.new_version.unwrap_or_default()
                    );
                    self.update_color = WARNING;
                }
                Some(uc) if uc.last_fix_date.is_some() => {
                    let when = util::format_backup_date_display(
                        &uc.last_fix_date.unwrap_or_default(),
                    );
                    self.update_label = format!(
                        "Last fixed: {} (v{})",
                        when,
                        uc.current_version.unwrap_or_default()
                    );
                    self.update_color = TEXT_SECONDARY;
                }
                Some(uc) => {
                    self.update_label = format!(
                        "Client found (v{}) - never fixed",
                        uc.current_version.unwrap_or_default()
                    );
                    self.update_color = TEXT_SECONDARY;
                }
                None => {}
            },
        }

        let saved = config::saved_exe_path();
        match std::fs::metadata(&saved).and_then(|m| m.modified()) {
            Ok(t) => {
                let dt: chrono::DateTime<chrono::Local> = t.into();
                self.installer_label = format!("Installer saved: {}", dt.format("%b %d, %H:%M"));
                self.installer_label_color = TEXT_SECONDARY;
            }
            Err(_) => {
                self.installer_label =
                    "Installer not saved locally (required for startup shortcut)".to_string();
                self.installer_label_color = WARNING;
            }
        }
        let _ = log_lines;
    }

    /// Form Shown: if AutoFixOnDiscordUpdate and clients were updated, prompt.
    fn check_startup_autofix(&mut self) {
        if !self.settings.auto_fix_on_discord_update {
            return;
        }
        let updated = state::get_updated_discord_clients();
        if updated.is_empty() {
            return;
        }
        let mut names = String::new();
        for upd in &updated {
            names.push_str(&format!("{}: v{} -> v{}\n", upd.name.trim(), upd.old_version, upd.new_version));
        }
        self.push_log("=== DISCORD UPDATE DETECTED ===", Level::Magenta);
        self.push_log("The following Discord client(s) have been updated:", Level::Yellow);
        for upd in &updated {
            self.push_log(
                &format!("  - {}: v{} -> v{}", upd.name.trim(), upd.old_version, upd.new_version),
                Level::Orange,
            );
        }
        self.startup_autofix = Some(StartupAutoFix {
            message: format!(
                "Discord has been updated!\n\n{}\nWould you like to automatically re-apply the stereo fix?",
                names.trim_end()
            ),
        });
    }

    fn spawn_op(&mut self, op: Op) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.logs.clear();
        self.progress = 0;
        let (tx, rx) = mpsc::channel::<UiMsg>();
        self.rx = Some(rx);
        let ctx = self.ctx.clone();
        let settings = self.settings.clone();
        std::thread::spawn(move || {
            let rep = GuiReporter {
                tx: tx.clone(),
                ctx: ctx.clone(),
            };
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run_op(op, &settings, &rep)
            }));
            match outcome {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    rep.log("", Level::White);
                    rep.log(&format!("[X] ERROR: {e}"), Level::Red);
                    util::write_log(&format!("Fix error: {e}"), "ERROR");
                    rep.info("Error", &format!("An error occurred: {e}"));
                }
                Err(_) => {
                    rep.log("", Level::White);
                    rep.log("[X] ERROR: internal worker failure", Level::Red);
                }
            }
            let _ = tx.send(UiMsg::Done);
            ctx.request_repaint();
        });
    }

    fn pump_messages(&mut self) {
        let Some(rx) = &self.rx else {
            return;
        };
        let mut batch = Vec::new();
        loop {
            match rx.try_recv() {
                Ok(msg) => batch.push(msg),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    batch.push(UiMsg::Done);
                    break;
                }
            }
        }
        let mut done = false;
        for msg in batch {
            match msg {
                UiMsg::Log(message, level) => self.push_log(&message, level),
                UiMsg::Progress(pct) => self.progress = pct.min(100),
                UiMsg::Confirm {
                    title,
                    message,
                    reply,
                } => {
                    self.worker_confirm = Some(WorkerConfirm {
                        title,
                        message,
                        reply,
                    });
                }
                UiMsg::Info { title, message } => {
                    self.info_box = Some(InfoBox { title, message });
                }
                UiMsg::Done => done = true,
            }
        }
        if done {
            self.rx = None;
            self.busy = false;
            self.phoenix_targets = phoenix::scan_targets();
            self.refresh_headers(true);
            self.last_running_check = Instant::now() - Duration::from_secs(10);
        }
    }

    fn save_current_settings(&mut self) {
        self.settings.selected_client_index = self.selected_index;
        state::save_settings(&self.settings);
    }

    /// Rollback button: scan backups on the UI thread (fast, fs only) then open the picker.
    fn scan_backups_for_rollback(&mut self) {
        if self.busy {
            return;
        }
        let def = clients::client_defs()[self.selected_index].clone();
        self.logs.clear();
        self.progress = 0;
        self.push_log("=== ROLLBACK ===", Level::Blue);
        self.push_log(&format!("Client: {}", def.name.trim()), Level::Cyan);
        self.progress = 10;
        let Some(bp) = clients::get_real_client_path(&def) else {
            self.push_log("[X] Discord client not found", Level::Red);
            return;
        };
        let diag = clients::find_discord_app_path(&bp);
        if diag.app_path.is_none() {
            self.push_log("[X] Could not find Discord app folder", Level::Red);
            return;
        }
        if diag.voice_module_path.is_none() {
            self.push_log("[X] No voice module found", Level::Red);
            return;
        }
        self.progress = 20;
        self.push_log("Scanning available backups...", Level::Blue);
        let rep = VecReporter::new();
        let entries = backup::get_available_backups(&rep);
        for (level, msg) in rep.take() {
            self.push_log(&msg, level);
        }
        if entries.is_empty() {
            self.push_log("[X] No backups found", Level::Red);
            self.push_log(
                "    You need to run the fix at least once to create a backup.",
                Level::Yellow,
            );
            return;
        }
        self.progress = 30;
        self.backup_picker = Some(BackupPicker {
            entries,
            selected: None,
        });
    }

    fn draw_main(&mut self, ui: &mut egui::Ui) {
        let width = ui.available_width();
        // Brand band: emerald 906 badge + title, replaces the old WinForms header.
        egui::Frame::new()
            .fill(CONTROL_BG)
            .stroke(egui::Stroke::new(1.0, BORDER))
            .inner_margin(egui::Margin::symmetric(12, 10))
            .corner_radius(egui::CornerRadius::same(8))
            .show(ui, |ui| {
                ui.set_width(width - 24.0);
                ui.horizontal(|ui| {
                    egui::Frame::new()
                        .fill(PRIMARY)
                        .inner_margin(egui::Margin::symmetric(10, 6))
                        .corner_radius(egui::CornerRadius::same(6))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new("906")
                                    .size(22.0)
                                    .strong()
                                    .color(Color32::from_rgb(6, 24, 18)),
                            );
                        });
                    ui.add_space(8.0);
                    ui.vertical(|ui| {
                        ui.label(
                            RichText::new(config::APP_TITLE)
                                .size(20.0)
                                .strong()
                                .color(TEXT_PRIMARY),
                        );
                        ui.label(
                            RichText::new(format!(
                                "{} · {}",
                                config::APP_SUBTITLE,
                                config::APP_CREDIT
                            ))
                            .size(11.5)
                            .color(ACCENT),
                        );
                    });
                });
            });
        ui.add_space(5.0);
        ui.vertical_centered(|ui| {
            if !self.update_label.is_empty() {
                ui.label(RichText::new(&self.update_label).size(12.0).color(self.update_color));
            }
            if self.running {
                ui.label(
                    RichText::new("[!] Discord is running - it will be closed when you apply the fix")
                        .size(12.0)
                        .color(WARNING),
                );
            }
        });
        ui.add_space(6.0);

        // ---- Discord Client group ----
        group_frame().show(ui, |ui| {
            ui.label(RichText::new("Discord Client").color(TEXT_PRIMARY).size(12.5));
            ui.add_space(2.0);
            let defs = clients::client_defs();
            let before = self.selected_index;
            egui::ComboBox::from_id_salt("client_combo")
                .width(width - 32.0)
                .selected_text(RichText::new(defs[self.selected_index].name).monospace().size(12.5))
                .show_ui(ui, |ui| {
                    for def in &defs {
                        ui.selectable_value(
                            &mut self.selected_index,
                            def.index,
                            RichText::new(def.name).monospace().size(12.5),
                        );
                    }
                });
            if before != self.selected_index {
                self.refresh_headers(false);
                self.save_current_settings();
            }
        });

        ui.add_space(6.0);

        // ---- Options group ----
        group_frame().show(ui, |ui| {
            ui.label(RichText::new("Options").color(TEXT_PRIMARY).size(12.5));
            ui.add_space(2.0);

            let mut changed = false;
            let prev_update = self.settings.check_for_updates;
            changed |= ui
                .checkbox(
                    &mut self.settings.check_for_updates,
                    RichText::new("Check for installer updates before fixing").color(TEXT_PRIMARY).size(12.5),
                )
                .changed();
            if prev_update && !self.settings.check_for_updates {
                self.settings.auto_apply_updates = false;
            }
            if self.settings.check_for_updates {
                ui.indent("auto_update_indent", |ui| {
                    changed |= ui
                        .checkbox(
                            &mut self.settings.auto_apply_updates,
                            RichText::new("Automatically apply updates").color(TEXT_PRIMARY).size(12.5),
                        )
                        .changed();
                });
            }

            let prev_shortcut = self.settings.create_shortcut;
            changed |= ui
                .checkbox(
                    &mut self.settings.create_shortcut,
                    RichText::new("Create startup shortcut").color(TEXT_PRIMARY).size(12.5),
                )
                .changed();
            if prev_shortcut && !self.settings.create_shortcut {
                self.settings.silent_startup = false;
            }
            if self.settings.create_shortcut {
                ui.indent("silent_startup_indent", |ui| {
                    changed |= ui
                        .checkbox(
                            &mut self.settings.silent_startup,
                            RichText::new("Run silently on startup (no GUI, auto-fix all)")
                                .color(TEXT_PRIMARY)
                                .size(12.5),
                        )
                        .changed();
                });
            }

            changed |= ui
                .checkbox(
                    &mut self.settings.auto_fix_on_discord_update,
                    RichText::new("Auto-fix when Discord updates (on startup)")
                        .color(SUCCESS)
                        .size(12.5),
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut self.settings.auto_start_discord,
                    RichText::new("Automatically start Discord after fixing")
                        .color(TEXT_PRIMARY)
                        .size(12.5),
                )
                .changed();
            changed |= ui
                .checkbox(
                    &mut self.settings.fix_eq_apo,
                    RichText::new("Fix EQ APO not working (replaces settings.json)")
                        .color(WARNING)
                        .size(12.5),
                )
                .changed();

            ui.add_space(2.0);
            ui.horizontal(|ui| {
                ui.add_enabled_ui(!self.busy, |ui| {
                    let save_btn = egui::Button::new(
                        RichText::new("Save Installer").size(12.0).strong().color(TEXT_PRIMARY),
                    )
                    .fill(SECONDARY)
                    .corner_radius(egui::CornerRadius::same(4));
                    if ui.add(save_btn).on_hover_text(
                        "Copies the installer to %APPDATA%\\StereoInstaller906 (required for the startup shortcut)",
                    ).clicked() {
                        self.spawn_op(Op::SaveInstaller);
                    }
                });
                ui.label(
                    RichText::new(&self.installer_label)
                        .size(11.5)
                        .color(self.installer_label_color),
                );
            });

            if changed {
                self.save_current_settings();
            }
        });

        ui.add_space(6.0);

        // ---- Phoenix (Rust) client group ----
        group_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Phoenix (Rust) Client")
                        .color(TEXT_PRIMARY)
                        .size(12.5),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add_enabled(!self.busy, egui::Button::new(RichText::new("Refresh").size(11.0)))
                        .clicked()
                    {
                        self.phoenix_targets = phoenix::scan_targets();
                    }
                });
            });
            ui.add_space(2.0);
            if self.phoenix_targets.is_empty() {
                ui.label(
                    RichText::new("No phoenix-2.0.* build found (discord_media_core.dll)")
                        .size(11.5)
                        .color(TEXT_SECONDARY),
                );
            } else {
                for t in &self.phoenix_targets {
                    let color = match t.state {
                        phoenix::TargetState::Patched(_) => PRIMARY,
                        phoenix::TargetState::Stock => WARNING,
                        _ => TEXT_SECONDARY,
                    };
                    ui.label(
                        RichText::new(format!("{} — {}", t.label(), phoenix::state_text(t)))
                            .monospace()
                            .size(11.5)
                            .color(color),
                    );
                }
            }
            ui.add_space(4.0);
            let mut changed = false;
            ui.horizontal(|ui| {
                ui.label(RichText::new("Bitrate").size(12.0).color(TEXT_PRIMARY));
                let mut kbps = (self.settings.phoenix_bitrate / 1000)
                    .clamp(phoenix::MIN_BITRATE / 1000, phoenix::MAX_BITRATE / 1000);
                if ui
                    .add(
                        egui::DragValue::new(&mut kbps)
                            .range(64..=510)
                            .speed(1)
                            .suffix(" kbps"),
                    )
                    .changed()
                {
                    self.settings.phoenix_bitrate = (kbps * 1000)
                        .clamp(phoenix::MIN_BITRATE, phoenix::MAX_BITRATE);
                    changed = true;
                }
                changed |= ui
                    .checkbox(
                        &mut self.settings.phoenix_raw,
                        RichText::new("Raw audio (no AEC/NS/AGC/Krisp — use headphones)")
                            .size(12.0)
                            .color(TEXT_PRIMARY),
                    )
                    .changed();
            });
            if changed {
                self.save_current_settings();
            }
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.add_enabled_ui(!self.busy && !self.phoenix_targets.is_empty(), |ui| {
                    let patch = egui::Button::new(
                        RichText::new("Patch Phoenix").size(12.5).strong().color(TEXT_PRIMARY),
                    )
                    .fill(PRIMARY)
                    .corner_radius(egui::CornerRadius::same(4));
                    if ui.add_sized([150.0, 30.0], patch).clicked() {
                        self.save_current_settings();
                        self.spawn_op(Op::PhoenixPatch);
                    }
                    let restore = egui::Button::new(
                        RichText::new("Restore Phoenix").size(12.5).strong().color(TEXT_PRIMARY),
                    )
                    .fill(SECONDARY)
                    .corner_radius(egui::CornerRadius::same(4));
                    if ui.add_sized([150.0, 30.0], restore).clicked() {
                        self.spawn_op(Op::PhoenixRestore);
                    }
                });
            });
        });

        ui.add_space(6.0);

        // ---- Status console ----
        let console = egui::Frame::new()
            .fill(CONTROL_BG)
            .stroke(egui::Stroke::new(1.0, BORDER))
            .inner_margin(egui::Margin::same(6))
            .corner_radius(egui::CornerRadius::same(3));
        console.show(ui, |ui| {
            ui.set_width(width - 12.0);
            ui.allocate_ui(egui::vec2(width - 12.0, 168.0), |ui| {
                egui::ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for (ts, level, msg) in &self.logs {
                            let text = if msg.is_empty() {
                                " ".to_string()
                            } else {
                                format!("[{ts}] {msg}")
                            };
                            ui.add(egui::Label::new(
                                RichText::new(text)
                                    .monospace()
                                    .size(12.0)
                                    .color(level_color(*level)),
                            ));
                        }
                    });
            });
        });

        ui.add_space(6.0);
        ui.add(
            egui::ProgressBar::new(self.progress as f32 / 100.0)
                .desired_width(width)
                .show_percentage(),
        );
        ui.add_space(8.0);

        // ---- Buttons ----
        let btn = |text: &str, size: f32, fill: Color32| {
            egui::Button::new(RichText::new(text).size(size).strong().color(TEXT_PRIMARY))
                .fill(fill)
                .corner_radius(egui::CornerRadius::same(4))
        };

        let gap = 6.0;
        let row_h = 36.0;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            ui.add_enabled_ui(!self.busy, |ui| {
                if ui.add_sized([100.0, row_h], btn("Start Fix", 13.5, PRIMARY)).clicked() {
                    self.save_current_settings();
                    self.spawn_op(Op::StartFix(self.selected_index));
                }
                if ui.add_sized([100.0, row_h], btn("Fix All", 13.5, SUCCESS)).clicked() {
                    self.save_current_settings();
                    self.spawn_op(Op::FixAll);
                }
                if ui.add_sized([78.0, row_h], btn("Rollback", 12.5, SECONDARY)).clicked() {
                    self.scan_backups_for_rollback();
                }
                if ui.add_sized([78.0, row_h], btn("Backups", 12.5, SECONDARY)).clicked() {
                    backup::initialize_backup_directory();
                    let _ = std::process::Command::new("explorer.exe")
                        .arg(config::app_data_root())
                        .spawn();
                }
                if ui.add_sized([100.0, row_h], btn("Check", 12.5, WARNING)).clicked() {
                    self.save_current_settings();
                    self.spawn_op(Op::Check(self.selected_index));
                }
            });
        });

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = gap;
            ui.add_enabled_ui(!self.busy, |ui| {
                if ui.add_sized([100.0, 32.0], btn("Verify Fix", 12.5, PRIMARY)).clicked() {
                    self.spawn_op(Op::Verify(self.selected_index));
                }
                if ui.add_sized([196.0, 32.0], btn("Apply EQ APO Fix Only", 12.5, WARNING)).clicked() {
                    self.save_current_settings();
                    self.spawn_op(Op::EqApo {
                        index: self.selected_index,
                    });
                }
            });
        });

        ui.add_space(8.0);
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new(format!(
                    "{} {} · {} · {}",
                    config::APP_TITLE,
                    config::APP_VERSION,
                    config::APP_SUBTITLE,
                    config::APP_CREDIT
                ))
                .size(10.5)
                .color(TEXT_SECONDARY),
            );
        });
    }

    fn draw_dialogs(&mut self, ctx: &egui::Context) {
        // Worker yes/no confirm.
        if let Some(dlg) = self.worker_confirm.take() {
            let mut answer: Option<bool> = None;
            egui::Window::new(&dlg.title)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.set_max_width(430.0);
                    ui.label(&dlg.message);
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.add_sized([90.0, 28.0], egui::Button::new("Yes").fill(PRIMARY)).clicked() {
                            answer = Some(true);
                        }
                        if ui.add_sized([90.0, 28.0], egui::Button::new("No")).clicked() {
                            answer = Some(false);
                        }
                    });
                });
            match answer {
                Some(a) => {
                    let _ = dlg.reply.send(a);
                }
                None => self.worker_confirm = Some(dlg),
            }
        }

        // Info box.
        if let Some(info) = self.info_box.take() {
            let mut close = false;
            egui::Window::new(&info.title)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.set_max_width(430.0);
                    ui.label(&info.message);
                    ui.add_space(10.0);
                    if ui.add_sized([90.0, 28.0], egui::Button::new("OK")).clicked() {
                        close = true;
                    }
                });
            if !close {
                self.info_box = Some(info);
            }
        }

        // Startup auto-fix prompt.
        if let Some(prompt) = self.startup_autofix.take() {
            let mut answer: Option<bool> = None;
            egui::Window::new("Discord Updated - Auto-Fix")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.set_max_width(430.0);
                    ui.label(&prompt.message);
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.add_sized([90.0, 28.0], egui::Button::new("Yes").fill(PRIMARY)).clicked() {
                            answer = Some(true);
                        }
                        if ui.add_sized([90.0, 28.0], egui::Button::new("No")).clicked() {
                            answer = Some(false);
                        }
                    });
                });
            match answer {
                Some(true) => {
                    self.push_log("", Level::White);
                    self.push_log("Auto-fixing updated clients...", Level::Blue);
                    self.spawn_op(Op::FixAll);
                }
                Some(false) => {
                    self.push_log("", Level::White);
                    self.push_log("Auto-fix skipped. Click 'Fix All' when ready.", Level::Yellow);
                }
                None => self.startup_autofix = Some(prompt),
            }
        }

        // Backup picker (rollback step 1).
        if let Some(mut picker) = self.backup_picker.take() {
            let mut restore_clicked = false;
            let mut cancel_clicked = false;
            egui::Window::new("Select Backup to Restore")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.set_width(460.0);
                    ui.label("Select a backup to restore:");
                    ui.add_space(4.0);
                    egui::Frame::new()
                        .fill(CONTROL_BG)
                        .inner_margin(egui::Margin::same(6))
                        .corner_radius(egui::CornerRadius::same(3))
                        .show(ui, |ui| {
                            ui.set_width(440.0);
                            ui.allocate_ui(egui::vec2(440.0, 240.0), |ui| {
                                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                                    for (i, entry) in picker.entries.iter().enumerate() {
                                        let selected = picker.selected == Some(i);
                                        let color = if entry.is_original { Level::Magenta } else { Level::White };
                                        let text = RichText::new(&entry.display_name)
                                            .monospace()
                                            .size(12.0)
                                            .color(level_color(color));
                                        if ui.selectable_label(selected, text).clicked() {
                                            picker.selected = Some(i);
                                        }
                                    }
                                });
                            });
                        });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.add_sized([200.0, 32.0], egui::Button::new(RichText::new("Restore Selected").strong()).fill(PRIMARY)).clicked() {
                            restore_clicked = true;
                        }
                        if ui.add_sized([140.0, 32.0], egui::Button::new("Cancel").fill(SECONDARY)).clicked() {
                            cancel_clicked = true;
                        }
                    });
                });
            if cancel_clicked {
                self.push_log("Rollback cancelled", Level::Yellow);
            } else if restore_clicked {
                match picker.selected {
                    None => {
                        self.info_box = Some(InfoBox {
                            title: "No Selection".to_string(),
                            message: "Please select a backup first.".to_string(),
                        });
                        self.backup_picker = Some(picker);
                    }
                    Some(i) => {
                        let entry = picker.entries[i].clone();
                        if entry.is_original {
                            self.rollback_confirm = Some(RollbackConfirm { entry });
                        } else {
                            self.spawn_op(Op::Rollback {
                                index: self.selected_index,
                                entry,
                            });
                        }
                    }
                }
            } else {
                self.backup_picker = Some(picker);
            }
        }

        // Rollback warning for original (mono) backups.
        if let Some(confirm) = self.rollback_confirm.take() {
            let mut answer: Option<bool> = None;
            egui::Window::new("Confirm Restore Original")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.set_max_width(430.0);
                    ui.label(
                        "You are about to restore the ORIGINAL Discord voice modules.\n\n\
                         This will REVERT to mono audio.\n\n\
                         Are you sure you want to continue?",
                    );
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        if ui.add_sized([90.0, 28.0], egui::Button::new("Yes").fill(PRIMARY)).clicked() {
                            answer = Some(true);
                        }
                        if ui.add_sized([90.0, 28.0], egui::Button::new("No")).clicked() {
                            answer = Some(false);
                        }
                    });
                });
            match answer {
                Some(true) => {
                    self.spawn_op(Op::Rollback {
                        index: self.selected_index,
                        entry: confirm.entry,
                    });
                }
                Some(false) => {
                    self.push_log("Rollback cancelled", Level::Yellow);
                }
                None => self.rollback_confirm = Some(confirm),
            }
        }
    }
}

fn group_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(CONTROL_BG)
        .stroke(egui::Stroke::new(1.0, BORDER))
        .inner_margin(egui::Margin::same(10))
        .corner_radius(egui::CornerRadius::same(8))
}

impl eframe::App for StereoApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.pump_messages();
        self.tick_running_check();
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BG).inner_margin(egui::Margin::same(12)))
            .show(ui, |ui| {
                self.draw_main(ui);
            });
        let ctx = ui.ctx().clone();
        self.draw_dialogs(&ctx);
        if self.busy {
            ctx.request_repaint_after(Duration::from_millis(50));
        } else if self.startup_autofix.is_some()
            || self.worker_confirm.is_some()
            || self.backup_picker.is_some()
            || self.rollback_confirm.is_some()
            || self.info_box.is_some()
        {
            ctx.request_repaint();
        }
    }

    fn on_exit(&mut self) {
        self.save_current_settings();
    }
}

pub fn run_gui() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(config::APP_TITLE)
            .with_inner_size([560.0, 920.0])
            .with_resizable(false)
            .with_maximize_button(false),
        ..Default::default()
    };
    eframe::run_native(
        config::APP_TITLE,
        options,
        Box::new(|cc| Ok(Box::new(StereoApp::new(cc)))),
    )
}
