//! Fix engine: the download → backup → patch → verify pipeline, EQ APO
//! handling, reinstall, rollback, silent mode. Direct port of the button
//! handlers and SILENT MODE region of DiscordVoiceFixer.ps1.

use crate::backup::{self, BackupEntry};
use crate::clients::{
    self, ClientDef, DiagError, InstalledClient,
};
use crate::config;
use crate::download;
use crate::phoenix;
use crate::process;
use crate::state::{self, Settings, UpdatedClient};
use crate::util::{self, Level, Reporter};
use crate::verify::{self, VerifyStatus};
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn rand_suffix() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{:x}{:x}", now as u64, std::process::id())
}

fn temp_dir() -> PathBuf {
    std::env::temp_dir()
}

fn client_def(index: usize) -> Option<ClientDef> {
    clients::client_defs().into_iter().find(|d| d.index == index)
}

fn stop_all_processes(rep: &dyn Reporter) -> bool {
    rep.log("Closing Discord processes...", Level::Blue);
    let all: Vec<&str> = config::ALL_PROCESSES.to_vec();
    let stop_result = process::stop_discord_processes(&all);
    if !stop_result {
        rep.log(
            "[!] Warning: Some processes may still be running, waiting...",
            Level::Orange,
        );
        std::thread::sleep(Duration::from_secs(2));
    }
    std::thread::sleep(Duration::from_millis(500));
    stop_result
}

/// Replaces the voice module folder with the freshly downloaded files.
fn patch_voice_folder(
    vbp: &Path,
    target_voice: &Path,
    client_name: &str,
    app_version: &str,
    rep: &dyn Reporter,
) -> Result<(), String> {
    rep.log("Creating backup...", Level::Blue);
    backup::create_voice_backup(target_voice, client_name, app_version, rep);
    rep.log("Applying stereo fix...", Level::Blue);
    if target_voice.is_dir() {
        util::clear_dir_contents(target_voice);
    } else {
        util::ensure_dir(target_voice);
    }
    if let Err(e) = util::copy_dir_all(vbp, target_voice) {
        return Err(format!("Failed to copy voice module files: {e}"));
    }
    state::save_fix_state(client_name, app_version);
    Ok(())
}

// --------------------------------------------------------------------------
// Installer copy (replaces Save-ScriptToAppData) and startup shortcut
// --------------------------------------------------------------------------

/// Copies the running executable to %APPDATA%\StereoInstaller906\stereo-installer-906.exe.
pub fn save_installer_copy(rep: &dyn Reporter, quiet_if_same: bool) -> Option<PathBuf> {
    let target = config::saved_exe_path();
    let current = std::env::current_exe().ok()?;
    if let Some(parent) = target.parent() {
        util::ensure_dir(parent);
    }
    if let (Ok(a), Ok(b)) = (fs::read(&current), fs::read(&target)) {
        if a == b {
            if !quiet_if_same {
                rep.log(
                    &format!("[OK] Installer copy is already up to date: {}", target.display()),
                    Level::LimeGreen,
                );
            }
            return Some(target);
        }
    }
    match fs::copy(&current, &target) {
        Ok(_) => {
            rep.log(
                &format!("[OK] Installer saved to: {}", target.display()),
                Level::LimeGreen,
            );
            Some(target)
        }
        Err(e) => {
            rep.log(&format!("[X] Failed to save installer: {e}"), Level::Red);
            util::log_error(&format!("Failed to save script: {e}"));
            None
        }
    }
}

/// Replaces the "check for script updates" block: the only newer build that
/// exists for a local binary is the one currently running.
fn sync_installer_copy(rep: &dyn Reporter, settings: &Settings) {
    rep.log("", Level::White);
    rep.log("Checking for installer updates...", Level::Blue);
    let target = config::saved_exe_path();
    let current = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            rep.log(&format!("[!] Could not check for updates: {e}"), Level::Orange);
            return;
        }
    };
    let differs = match (fs::read(&current), fs::read(&target)) {
        (Ok(a), Ok(b)) => a != b,
        (Ok(_), Err(_)) => true,
        (Err(e), _) => {
            rep.log(&format!("[!] Could not check for updates: {e}"), Level::Orange);
            return;
        }
    };
    if !differs {
        rep.log("[OK] Installer is up to date", Level::LimeGreen);
        return;
    }
    rep.log("[!] Installer update available!", Level::Yellow);
    if settings.auto_apply_updates {
        rep.log("Auto-applying update...", Level::Blue);
        if save_installer_copy(rep, true).is_some() {
            rep.log("[OK] Update applied", Level::LimeGreen);
        }
    } else if rep.confirm(
        "Update Available",
        "A newer installer copy is available. Would you like to update now?",
    ) {
        save_installer_copy(rep, true);
    }
}

/// `Create-StartupShortcut` — writes a .lnk in the Startup folder via WScript.Shell.
pub fn create_startup_shortcut(exe_path: &Path, run_silent: bool) -> bool {
    let startup = config::startup_folder();
    util::ensure_dir(&startup);
    let lnk = config::startup_shortcut_path();
    let workdir = exe_path.parent().unwrap_or_else(|| Path::new("."));
    let args = if run_silent { "--silent" } else { "" };
    let ps = |p: &Path| p.to_string_lossy().replace('\'', "''");
    let script = format!(
        "$ws = New-Object -ComObject WScript.Shell; $s = $ws.CreateShortcut('{}'); $s.TargetPath = '{}'; $s.Arguments = '{}'; $s.WorkingDirectory = '{}'; $s.WindowStyle = 7; $s.Save()",
        ps(&lnk),
        ps(exe_path),
        args,
        ps(workdir)
    );
    let ok = Command::new("powershell.exe")
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !ok {
        util::log_warn("Failed to create startup shortcut");
    }
    ok
}

pub fn remove_startup_shortcut() {
    let sp = config::startup_shortcut_path();
    if sp.is_file() {
        let _ = fs::remove_file(sp);
    }
}

// --------------------------------------------------------------------------
// Launching Discord
// --------------------------------------------------------------------------

/// `Start-DiscordClient`: prefer Update.exe --processStart, fall back to start/direct.
pub fn start_discord_client(exe_path: &Path) -> bool {
    if !exe_path.is_file() {
        return false;
    }
    let exe_name = exe_path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    if let Some(parent) = exe_path.parent().and_then(|p| p.parent()) {
        let update_exe = parent.join("Update.exe");
        if update_exe.is_file() {
            let ok = Command::new(&update_exe)
                .arg("--processStart")
                .arg(&exe_name)
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .is_ok();
            if ok {
                return true;
            }
        }
    }
    let via_cmd = Command::new("cmd.exe")
        .args(["/d", "/c", "start", "", &exe_path.to_string_lossy()])
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .is_ok();
    if via_cmd {
        return true;
    }
    Command::new(exe_path)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .is_ok()
}

// --------------------------------------------------------------------------
// EQ APO fix
// --------------------------------------------------------------------------

fn remove_old_settings_backups(sanitized: &str) {
    let root = config::settings_backup_root();
    let prefix = format!("settings_{sanitized}_");
    let Ok(rd) = fs::read_dir(&root) else {
        return;
    };
    let mut backups: Vec<(std::time::SystemTime, PathBuf)> = rd
        .flatten()
        .filter(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            name.starts_with(&prefix) && name.ends_with(".json")
        })
        .map(|e| {
            let mtime = e
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            (mtime, e.path())
        })
        .collect();
    backups.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, path) in backups.into_iter().skip(config::MAX_SETTINGS_BACKUPS) {
        let _ = fs::remove_file(path);
    }
}

fn is_nonempty_json(raw: &str) -> bool {
    match serde_json::from_str::<serde_json::Value>(raw) {
        Ok(serde_json::Value::Object(m)) => !m.is_empty(),
        Ok(serde_json::Value::Array(a)) => !a.is_empty(),
        Ok(_) => false,
        Err(_) => false,
    }
}

/// `Apply-EqApoFix`.
pub fn apply_eq_apo_fix(
    roaming_path: &Path,
    client_name: &str,
    rep: &dyn Reporter,
    skip_confirmation: bool,
) -> bool {
    rep.log("", Level::White);
    rep.log(&format!("=== EQ APO FIX: {client_name} ==="), Level::Blue);
    if !roaming_path.is_dir() {
        rep.log(
            &format!("[X] Discord roaming folder not found: {}", roaming_path.display()),
            Level::Red,
        );
        rep.log("    Please ensure Discord has been run at least once.", Level::Yellow);
        return false;
    }
    let target_settings = roaming_path.join("settings.json");
    if !skip_confirmation
        && !rep.confirm(
            "Confirm EQ APO Fix",
            &format!("Replace Discord settings.json to fix EQ APO for {client_name}?"),
        )
    {
        rep.log("EQ APO fix cancelled by user", Level::Yellow);
        return false;
    }
    rep.log(&format!("Applying EQ APO fix to {client_name}..."), Level::Blue);
    if target_settings.is_file() {
        util::ensure_dir(&config::settings_backup_root());
        let sanitized = util::sanitize_file_name(client_name);
        let ts = chrono::Local::now().format("%Y-%m-%d_%H%M%S");
        let backup_name = format!("settings_{sanitized}_{ts}.json");
        let backup_path = config::settings_backup_root().join(&backup_name);
        rep.log("  Backing up existing settings.json...", Level::Cyan);
        match fs::copy(&target_settings, &backup_path) {
            Ok(_) => rep.log(
                &format!("  [OK] Backup created: {backup_name}"),
                Level::LimeGreen,
            ),
            Err(e) => rep.log(
                &format!("  [!] Warning: Could not create backup: {e}"),
                Level::Orange,
            ),
        }
        remove_old_settings_backups(&sanitized);
    } else {
        rep.log("  No existing settings.json found (will create new)", Level::Yellow);
    }
    rep.log("  Downloading settings.json from GitHub...", Level::Cyan);
    let temp = temp_dir().join(format!("discord_settings_{}.json", rand_suffix()));
    if let Err(e) = download::download_to(config::SETTINGS_JSON_URL, &temp, 30) {
        rep.log(&format!("  [X] settings.json not found in repository ({e})"), Level::Red);
        let _ = fs::remove_file(&temp);
        return false;
    }
    rep.log("  Verifying downloaded file...", Level::Cyan);
    let raw = fs::read_to_string(&temp).unwrap_or_default();
    if !is_nonempty_json(&raw) {
        rep.log("  [X] Downloaded file is not valid JSON: Downloaded file is empty or invalid", Level::Red);
        let _ = fs::remove_file(&temp);
        return false;
    }
    rep.log("  [OK] File verified as valid JSON", Level::LimeGreen);
    if target_settings.exists() {
        rep.log("  Removing old settings.json...", Level::Cyan);
        if let Err(e) = fs::remove_file(&target_settings) {
            rep.log(&format!("  [X] Could not remove old settings.json: {e}"), Level::Red);
            rep.log("    Make sure Discord is completely closed.", Level::Yellow);
            let _ = fs::remove_file(&temp);
            return false;
        }
    }
    rep.log("  Installing new settings.json...", Level::Cyan);
    if let Err(e) = fs::copy(&temp, &target_settings) {
        rep.log(&format!("  [X] Could not install new settings.json: {e}"), Level::Red);
        let _ = fs::remove_file(&temp);
        return false;
    }
    rep.log(&format!("[OK] EQ APO fix applied successfully for {client_name}!"), Level::LimeGreen);
    let _ = fs::remove_file(&temp);
    rep.log(
        &format!("  Settings replaced at: {}", target_settings.display()),
        Level::Cyan,
    );
    true
}

/// `Apply-EqApoFixAll` → (success, failed, total).
pub fn apply_eq_apo_fix_all(rep: &dyn Reporter, skip_confirmation: bool) -> (usize, usize, usize) {
    let mut processed: Vec<String> = Vec::new();
    let mut success = 0usize;
    let mut failed = 0usize;
    for def in clients::client_defs() {
        let roaming = def.roaming_path.to_string_lossy().to_ascii_lowercase();
        if processed.contains(&roaming) {
            continue;
        }
        if !def.roaming_path.is_dir() {
            continue;
        }
        processed.push(roaming);
        if apply_eq_apo_fix(&def.roaming_path, def.name.trim(), rep, skip_confirmation) {
            success += 1;
        } else {
            failed += 1;
        }
    }
    (success, failed, processed.len())
}

// --------------------------------------------------------------------------
// Discord reinstall (corrupted install: modules folder missing)
// --------------------------------------------------------------------------

fn installer_url_for(client_name: &str) -> &'static str {
    if client_name.contains("Canary") {
        config::DISCORD_SETUP_URL_CANARY
    } else if client_name.contains("PTB") {
        config::DISCORD_SETUP_URL_PTB
    } else if client_name.contains("Development") {
        config::DISCORD_SETUP_URL_DEV
    } else {
        config::DISCORD_SETUP_URL_STABLE
    }
}

fn variant_for(client_name: &str) -> &'static str {
    if client_name.contains("Canary") {
        "canary"
    } else if client_name.contains("PTB") {
        "ptb"
    } else if client_name.contains("Development") {
        "development"
    } else {
        "stable"
    }
}

/// `Reinstall-DiscordClient`.
pub fn reinstall_discord_client(
    client_path: &Path,
    def: &ClientDef,
    rep: &dyn Reporter,
    skip_confirmation: bool,
) -> bool {
    if !def.official {
        rep.log(
            "[X] Automatic reinstall only supported for official Discord clients",
            Level::Red,
        );
        rep.log(&format!("    Please manually reinstall {}", def.name.trim()), Level::Yellow);
        return false;
    }
    let variant = variant_for(def.name);
    let setup_url = installer_url_for(def.name);
    rep.log("", Level::White);
    rep.log(&format!("=== DISCORD REINSTALL ({variant}) ==="), Level::Magenta);
    rep.log("Your Discord installation is missing the modules folder.", Level::Yellow);
    rep.log("This usually means Discord is corrupted or very outdated.", Level::Yellow);
    if !skip_confirmation
        && !rep.confirm(
            "Repair Corrupted Discord Installation",
            "Discord appears to be corrupted because its internal 'modules' folder is missing.\n\n\
             This folder is required for Discord's voice system to function correctly.\n\n\
             To fix this, the installer will perform a safe automatic repair by:\n\
             - Fully closing Discord\n\
             - Removing the broken Discord app files\n\
             - Downloading and installing the latest official Discord version\n\
             - Allowing Discord to rebuild its missing voice modules\n\
             - Applying the stereo / filterless audio fix afterward\n\n\
             Your Discord account, settings, and login will NOT be removed.\n\
             This only repairs program files and resolves voice module errors.\n\n\
             Would you like to continue?",
        )
    {
        rep.log("Reinstall cancelled by user", Level::Yellow);
        return false;
    }

    rep.log("Step 1/4: Closing all Discord processes...", Level::Blue);
    let all: Vec<&str> = config::ALL_PROCESSES.to_vec();
    process::stop_discord_processes(&all);
    std::thread::sleep(Duration::from_secs(2));
    rep.log("[OK] Discord processes terminated", Level::LimeGreen);

    rep.log("Step 2/4: Removing corrupted Discord files...", Level::Blue);
    if let Ok(rd) = fs::read_dir(client_path) {
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with("app-") && entry.path().is_dir() {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
    }
    let update_exe = client_path.join("Update.exe");
    if update_exe.is_file() {
        let _ = fs::remove_file(&update_exe);
    }
    rep.log("[OK] Corrupted files removed", Level::LimeGreen);

    rep.log("Step 3/4: Downloading Discord installer...", Level::Blue);
    let installer_path = temp_dir().join(format!("DiscordSetup_{}.exe", rand_suffix()));
    if let Err(e) = download::download_to(setup_url, &installer_path, 120) {
        rep.log(&format!("[X] Reinstall failed: {e}"), Level::Red);
        let _ = fs::remove_file(&installer_path);
        return false;
    }
    let size_mb = fs::metadata(&installer_path).map(|m| m.len()).unwrap_or(0) as f64 / (1024.0 * 1024.0);
    if size_mb < 1.0 {
        let _ = fs::remove_file(&installer_path);
        rep.log(
            &format!(
                "[X] Reinstall failed: Installer file is too small ({size_mb:.2} MB) - download may have failed"
            ),
            Level::Red,
        );
        return false;
    }
    rep.log(&format!("[OK] Downloaded installer ({size_mb:.1} MB)"), Level::LimeGreen);

    rep.log("Step 4/4: Running Discord installer...", Level::Blue);
    if Command::new(&installer_path).spawn().is_err() {
        rep.log("[X] Reinstall failed: could not start the downloaded installer", Level::Red);
        return false;
    }
    rep.log("Waiting for voice modules to download...", Level::Blue);
    let mut waited = 0u64;
    let mut found_voice: Option<PathBuf> = None;
    while waited < 90 {
        std::thread::sleep(Duration::from_secs(5));
        waited += 5;
        let diag = clients::find_discord_app_path(client_path);
        if let Some(voice) = diag.voice_module_path {
            rep.log("[OK] Voice module detected!", Level::LimeGreen);
            found_voice = Some(voice);
            break;
        }
    }
    let Some(voice_path) = found_voice else {
        rep.log("[!] Voice module not detected after reinstall", Level::Orange);
        let _ = fs::remove_file(&installer_path);
        return false;
    };

    rep.log("Releasing voice module lock...", Level::Cyan);
    let mains = ["Discord", "DiscordCanary", "DiscordPTB", "DiscordDevelopment"];
    process::stop_discord_processes(&mains);
    let voice_node = voice_path.join("discord_voice.node");
    for _ in 0..10 {
        if fs::OpenOptions::new().read(true).write(true).open(&voice_node).is_ok() {
            break;
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    let _ = fs::remove_file(&installer_path);
    rep.log("[OK] Voice module released", Level::LimeGreen);
    rep.log("[OK] Discord reinstallation completed successfully!", Level::LimeGreen);
    true
}

fn corrupted_official_clients() -> Vec<(ClientDef, PathBuf)> {
    let mut out = Vec::new();
    for def in clients::client_defs() {
        if !def.official || !def.path.is_dir() {
            continue;
        }
        let diag = clients::find_discord_app_path(&def.path);
        if diag.error == Some(DiagError::NoModulesFolder) {
            out.push((def.clone(), def.path.clone()));
        }
    }
    out
}

fn missing_voice_report(rep: &dyn Reporter, no_voice: &[String], no_modules: &[String]) {
    if !no_voice.is_empty() {
        rep.log("[!] Discord found but voice module not downloaded yet.", Level::Orange);
        rep.log("    The voice module downloads when you first join a voice channel.", Level::Yellow);
        rep.log("", Level::White);
        rep.log("    To fix this:", Level::Yellow);
        rep.log("    1) Open Discord", Level::Yellow);
        rep.log("    2) Join any voice channel", Level::Yellow);
        rep.log("    3) Wait 30 seconds for modules to download", Level::Yellow);
        rep.log("    4) Try again", Level::Yellow);
        rep.log("", Level::White);
        rep.log(&format!("    Affected clients: {}", no_voice.join(", ")), Level::Yellow);
    }
    if !no_modules.is_empty() {
        rep.log("[!] Discord installation is corrupted (missing modules folder).", Level::Orange);
        rep.log(&format!("    Affected clients: {}", no_modules.join(", ")), Level::Yellow);
        rep.log("", Level::White);
        rep.log("    Please run in GUI mode to auto-repair, or reinstall Discord manually.", Level::Yellow);
    }
}

// --------------------------------------------------------------------------
// GUI actions
// --------------------------------------------------------------------------

/// Start Fix button.
// --------------------------------------------------------------------------
// Phoenix (Rust) Discord support
// --------------------------------------------------------------------------

fn phoenix_targets_for_client(index: usize) -> Vec<phoenix::PhoenixTarget> {
    let Some(def) = client_def(index) else {
        return Vec::new();
    };
    let all = phoenix::scan_targets();
    if let Some(ch) = phoenix::channel_for_client_index(index) {
        return all.into_iter().filter(|t| t.channel == ch).collect();
    }
    // Modded entries (BetterDiscord/Vencord/...) share the Stable install.
    let Some(base) = clients::get_real_client_path(&def) else {
        return Vec::new();
    };
    let want = base.to_string_lossy().to_ascii_lowercase();
    let local = config::local_appdata();
    all.into_iter()
        .filter(|t| {
            let ch_dir = local.join(phoenix::CHANNELS[t.channel].dir);
            ch_dir.to_string_lossy().to_ascii_lowercase() == want
        })
        .collect()
}

fn start_first_phoenix_target(targets: &[phoenix::PhoenixTarget], rep: &dyn Reporter) {
    for t in targets {
        if process::processes_under(&t.dir).is_empty() && phoenix::start_target(t) {
            rep.log(
                &format!("[OK] Discord started (Phoenix {})", t.channel_name),
                Level::LimeGreen,
            );
            return;
        }
    }
}

/// Patches every detected `phoenix-2.0.*/discord_media_core.dll`.
pub fn run_phoenix_patch(settings: &Settings, rep: &dyn Reporter) -> Result<(), String> {
    let targets = phoenix::scan_targets();
    if targets.is_empty() {
        rep.log(
            "[X] No Phoenix (Rust) Discord installation found (phoenix-2.0.*)",
            Level::Red,
        );
        return Ok(());
    }
    let opt = phoenix::options_from_settings(settings);
    rep.log("=== PHOENIX (RUST) STEREO FIX ===", Level::Blue);
    let sum = phoenix::patch_targets(&targets, opt, rep);
    if settings.auto_start_discord && sum.ok > 0 {
        rep.log("", Level::White);
        rep.log("Starting Discord (Phoenix)...", Level::Blue);
        start_first_phoenix_target(&targets, rep);
    }
    if sum.failed > 0 {
        return Err(format!("Phoenix patch failed for {} build(s)", sum.failed));
    }
    Ok(())
}

/// Restores every detected Phoenix build from its `.stock.bak`.
pub fn run_phoenix_restore(rep: &dyn Reporter) -> Result<(), String> {
    let targets = phoenix::scan_targets();
    if targets.is_empty() {
        rep.log(
            "[X] No Phoenix (Rust) Discord installation found (phoenix-2.0.*)",
            Level::Red,
        );
        return Ok(());
    }
    rep.log("=== PHOENIX (RUST) RESTORE ===", Level::Blue);
    let sum = phoenix::restore_targets(&targets, rep);
    if sum.failed > 0 {
        return Err(format!("Phoenix restore failed for {} build(s)", sum.failed));
    }
    Ok(())
}

fn run_start_fix_legacy(index: usize, settings: &Settings, rep: &dyn Reporter) -> Result<(), String> {
    let _td = TempWorkDir::new();
    let Some(def) = client_def(index) else {
        rep.log("[X] Invalid client selection", Level::Red);
        return Ok(());
    };
    rep.log("=== STARTING FIX ===", Level::Blue);
    rep.log(&format!("Client: {}", def.name.trim()), Level::Cyan);
    rep.progress(5);

    let Some(bp) = clients::get_real_client_path(&def) else {
        rep.log("[X] Discord client not found", Level::Red);
        rep.log("    Try opening Discord first so we can detect the path.", Level::Yellow);
        return Ok(());
    };
    rep.log(&format!("Found: {}", bp.display()), Level::Cyan);
    rep.progress(10);

    let mut diag = clients::find_discord_app_path(&bp);
    if let Some(err) = diag.error {
        match err {
            DiagError::NoAppFolders => {
                rep.log("[X] No Discord app folders found", Level::Red);
            }
            DiagError::NoModulesFolder => {
                rep.log("[X] No 'modules' folder found - Discord may be corrupted", Level::Red);
                if def.official {
                    let ok = reinstall_discord_client(&bp, &def, rep, false);
                    if ok {
                        diag = clients::find_discord_app_path(&bp);
                    } else {
                        return Ok(());
                    }
                } else {
                    rep.log(&format!("    Please manually reinstall {}", def.name.trim()), Level::Yellow);
                    return Ok(());
                }
            }
            DiagError::NoVoiceModule => {
                rep.log("[X] No voice module found", Level::Red);
                rep.log("    Please join a voice channel in Discord first to download modules.", Level::Yellow);
                return Ok(());
            }
        }
        if let Some(err) = diag.error {
            util::log_error(&format!(
                "Aborting fix after reinstall attempt - diag error persists: {}",
                err.as_str()
            ));
            return Ok(());
        }
    }
    let Some(ap) = diag.app_path.clone() else {
        rep.log("[X] No voice module found after operation", Level::Red);
        return Ok(());
    };
    let Some(vm) = diag.voice_module_path.clone() else {
        rep.log("[X] No voice module found after operation", Level::Red);
        return Ok(());
    };
    let av = clients::get_discord_app_version(&ap.to_string_lossy());
    rep.log(&format!("Version: v{av}"), Level::Cyan);
    let vm_name = vm
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let tvf = clients::target_voice_folder(&vm);
    rep.log(&format!("Voice module: {vm_name}"), Level::Cyan);
    rep.progress(15);

    if settings.check_for_updates {
        sync_installer_copy(rep, settings);
    }
    rep.progress(20);

    rep.log("", Level::White);
    rep.log("Downloading voice backup files...", Level::Blue);
    let vbp = _td.path.join("VoiceBackup");
    if !download::download_voice_backup_files(&vbp, rep) {
        return Err("Failed to download voice backup files".to_string());
    }
    rep.progress(40);

    rep.log("", Level::White);
    rep.log("Closing Discord processes...", Level::Blue);
    let all: Vec<&str> = config::ALL_PROCESSES.to_vec();
    let mut stop_result = process::stop_discord_processes(&all);
    if !stop_result {
        rep.log("[!] Warning: Some processes may still be running, retrying...", Level::Orange);
        std::thread::sleep(Duration::from_secs(2));
        stop_result = process::stop_discord_processes(&all);
        if !stop_result {
            return Err("Could not close all Discord processes. Please close Discord manually (check system tray) and try again.".to_string());
        }
    }
    rep.log("[OK] Discord processes closed", Level::LimeGreen);
    std::thread::sleep(Duration::from_millis(500));
    rep.progress(50);

    rep.log("", Level::White);
    patch_voice_folder(&vbp, &tvf, def.name, &av, rep)?;
    rep.log("[OK] Stereo fix applied!", Level::LimeGreen);
    rep.progress(70);
    backup::remove_old_backups();

    if settings.fix_eq_apo {
        rep.log("", Level::White);
        apply_eq_apo_fix(&def.roaming_path, def.name.trim(), rep, true);
    }
    rep.progress(80);

    if settings.create_shortcut {
        rep.log("", Level::White);
        rep.log("Creating startup shortcut...", Level::Blue);
        let spt = config::saved_exe_path();
        let saved = if spt.is_file() {
            Some(spt)
        } else {
            save_installer_copy(rep, false)
        };
        if let Some(spt) = saved {
            if create_startup_shortcut(&spt, settings.silent_startup) {
                rep.log("[OK] Startup shortcut created", Level::LimeGreen);
            } else {
                rep.log("[!] Failed to create startup shortcut", Level::Orange);
            }
        } else {
            rep.log("[!] Could not save installer - shortcut not created", Level::Orange);
        }
    } else {
        remove_startup_shortcut();
    }
    rep.progress(90);

    if settings.auto_start_discord {
        rep.log("", Level::White);
        rep.log("Starting Discord...", Level::Blue);
        let de = ap.join(def.exe);
        if start_discord_client(&de) {
            rep.log("[OK] Discord started", Level::LimeGreen);
        } else {
            rep.log("[!] Could not start Discord automatically - please start it manually", Level::Orange);
        }
    }
    rep.progress(100);
    rep.log("", Level::White);
    rep.log("=== FIX COMPLETED SUCCESSFULLY ===", Level::LimeGreen);
    rep.info("Success", "Stereo fix applied successfully!\n\nOriginal modules preserved for rollback.");
    Ok(())
}

/// Start Fix button: legacy Electron voice module plus Phoenix (Rust) builds.
pub fn run_start_fix(index: usize, settings: &Settings, rep: &dyn Reporter) -> Result<(), String> {
    let phoenix_targets = phoenix_targets_for_client(index);
    let has_legacy = client_def(index)
        .and_then(|def| clients::get_real_client_path(&def))
        .map(|bp| clients::find_discord_app_path(&bp).voice_exists)
        .unwrap_or(false);

    let mut legacy_settings = settings.clone();
    if !phoenix_targets.is_empty() {
        // Phoenix owns the launch when both layouts coexist.
        legacy_settings.auto_start_discord = false;
    }
    let legacy = if has_legacy || phoenix_targets.is_empty() {
        run_start_fix_legacy(index, &legacy_settings, rep)
    } else {
        Ok(())
    };

    let ph = if phoenix_targets.is_empty() {
        phoenix::RunSummary::default()
    } else {
        rep.log("", Level::White);
        rep.log("=== PHOENIX (RUST) STEREO FIX ===", Level::Blue);
        let opt = phoenix::options_from_settings(settings);
        let sum = phoenix::patch_targets(&phoenix_targets, opt, rep);
        if settings.auto_start_discord && sum.ok > 0 {
            rep.log("", Level::White);
            rep.log("Starting Discord (Phoenix)...", Level::Blue);
            start_first_phoenix_target(&phoenix_targets, rep);
        }
        sum
    };

    if legacy.is_err() && ph.found > 0 && ph.failed == 0 && ph.ok > 0 {
        return Ok(());
    }
    if let Err(e) = legacy {
        return Err(e);
    }
    if ph.failed > 0 {
        return Err(format!("Phoenix patch failed for {} build(s)", ph.failed));
    }
    Ok(())
}

/// Fix All button.
fn run_fix_all_legacy(settings: &Settings, rep: &dyn Reporter) -> Result<(), String> {
    let td = TempWorkDir::new();
    rep.log("=== FIX ALL DISCORD CLIENTS ===", Level::Blue);
    rep.log("Scanning for installed clients...", Level::Cyan);
    let mut ic = clients::get_installed_clients();
    let corrupted = corrupted_official_clients();
    if !corrupted.is_empty() {
        rep.log(
            &format!("[!] Found {} corrupted Discord installation(s)", corrupted.len()),
            Level::Orange,
        );
        for (def, path) in &corrupted {
            rep.log(&format!("    - {}", def.name.trim()), Level::Yellow);
            if reinstall_discord_client(path, def, rep, false) {
                ic = clients::get_installed_clients();
            }
        }
    }
    if ic.is_empty() {
        let mut no_voice = Vec::new();
        let mut no_modules = Vec::new();
        for def in clients::client_defs() {
            if def.path.is_dir() {
                let diag = clients::find_discord_app_path(&def.path);
                if diag.error == Some(DiagError::NoVoiceModule) {
                    no_voice.push(def.name.trim().to_string());
                } else if diag.error == Some(DiagError::NoModulesFolder) {
                    no_modules.push(def.name.trim().to_string());
                }
            }
        }
        if no_voice.is_empty() && no_modules.is_empty() {
            rep.log("[X] No Discord clients found", Level::Red);
        } else {
            missing_voice_report(rep, &no_voice, &no_modules);
        }
        return Ok(());
    }

    // Deduplicate on app folder (BetterDiscord/Vencord share the Discord install).
    let mut uc: Vec<InstalledClient> = Vec::new();
    for c in ic {
        if !uc.iter().any(|x| x.app_path == c.app_path) {
            uc.push(c);
        }
    }
    rep.log(&format!("[OK] Found {} client(s):", uc.len()), Level::LimeGreen);
    for c in &uc {
        let v = clients::get_discord_app_version(&c.app_path.to_string_lossy());
        rep.log(&format!("    - {} (v{v})", c.name.trim()), Level::Cyan);
    }
    rep.progress(5);
    if !rep.confirm(
        "Confirm Fix All",
        &format!("Found {} Discord client(s). Apply fix to all?", uc.len()),
    ) {
        rep.log("Operation cancelled by user", Level::Yellow);
        return Ok(());
    }
    rep.log("", Level::White);
    rep.log("Downloading required files from GitHub...", Level::Blue);
    let vbp = td.path.join("VoiceBackup");
    if !download::download_voice_backup_files(&vbp, rep) {
        return Err("Failed to download voice backup files".to_string());
    }
    rep.progress(20);
    rep.log("", Level::White);
    rep.log("Closing all Discord processes...", Level::Blue);
    let all: Vec<&str> = config::ALL_PROCESSES.to_vec();
    let mut stop_result = process::stop_discord_processes(&all);
    if !stop_result {
        rep.log("[!] Warning: Some processes may still be running, retrying...", Level::Orange);
        std::thread::sleep(Duration::from_secs(2));
        stop_result = process::stop_discord_processes(&all);
        if !stop_result {
            return Err("Could not close all Discord processes. Please close Discord manually (check system tray) and try again.".to_string());
        }
    }
    rep.log("[OK] Discord processes closed", Level::LimeGreen);
    std::thread::sleep(Duration::from_millis(500));
    rep.progress(30);

    let ppc = 50.0 / uc.len().max(1) as f32;
    let mut cp = 30.0f32;
    let mut fixed = 0usize;
    let mut failed: Vec<String> = Vec::new();
    for ci in &uc {
        rep.log("", Level::White);
        rep.log(&format!("=== Fixing: {} ===", ci.name.trim()), Level::Blue);
        let av = clients::get_discord_app_version(&ci.app_path.to_string_lossy());
        let result: Result<(), String> = (|| {
            let modules = ci.app_path.join("modules");
            let Some(vm) = fs::read_dir(&modules).ok().and_then(|rd| {
                let mut hits: Vec<PathBuf> = rd
                    .flatten()
                    .filter(|e| {
                        let n = e.file_name().to_string_lossy().to_string();
                        n.starts_with("discord_voice") && e.path().is_dir()
                    })
                    .map(|e| e.path())
                    .collect();
                hits.sort();
                hits.into_iter().next()
            }) else {
                return Err("No discord_voice module found".to_string());
            };
            let tvf = clients::target_voice_folder(&vm);
            rep.log("  Creating backup...", Level::Cyan);
            backup::create_voice_backup(&tvf, &ci.name, &av, rep);
            if tvf.is_dir() {
                util::clear_dir_contents(&tvf);
            } else {
                util::ensure_dir(&tvf);
            }
            rep.log("  Copying module files...", Level::Cyan);
            util::copy_dir_all(&vbp, &tvf).map_err(|e| format!("Copy failed: {e}"))?;
            state::save_fix_state(&ci.name, &av);
            Ok(())
        })();
        match result {
            Ok(()) => {
                rep.log(&format!("[OK] {} fixed successfully", ci.name.trim()), Level::LimeGreen);
                fixed += 1;
            }
            Err(e) => {
                rep.log(&format!("[X] Failed to fix {}: {e}", ci.name.trim()), Level::Red);
                failed.push(ci.name.trim().to_string());
                util::log_error(&format!("Fix All failed for {}: {e}", ci.name));
            }
        }
        cp += ppc;
        rep.progress(cp.min(100.0) as u8);
    }
    backup::remove_old_backups();
    rep.progress(85);

    if settings.fix_eq_apo {
        let (success, _failed, _total) = apply_eq_apo_fix_all(rep, true);
        if success == 0 {
            rep.log("[!] EQ APO fix was not applied to any clients", Level::Orange);
        } else {
            rep.log(&format!("[OK] EQ APO fix applied to {success} client(s)"), Level::LimeGreen);
        }
    }
    rep.progress(90);

    if settings.create_shortcut {
        rep.log("Creating startup shortcut...", Level::Blue);
        let spt = config::saved_exe_path();
        let saved = if spt.is_file() { Some(spt) } else { save_installer_copy(rep, false) };
        if let Some(spt) = saved {
            if create_startup_shortcut(&spt, settings.silent_startup) {
                rep.log("[OK] Startup shortcut created", Level::LimeGreen);
            } else {
                rep.log("[!] Failed to create startup shortcut", Level::Orange);
            }
        } else {
            rep.log("[!] Could not save installer - shortcut not created", Level::Orange);
        }
    } else {
        remove_startup_shortcut();
    }

    if settings.auto_start_discord && fixed > 0 {
        rep.log("", Level::White);
        rep.log("Starting Discord...", Level::Blue);
        let pc = &uc[0];
        let de = pc.app_path.join(
            client_def(pc.index)
                .map(|d| d.exe.to_string())
                .unwrap_or_else(|| "Discord.exe".to_string()),
        );
        if start_discord_client(&de) {
            rep.log("[OK] Discord started", Level::LimeGreen);
        } else {
            rep.log("[!] Could not start Discord automatically - please start it manually", Level::Orange);
        }
    }
    rep.progress(100);
    rep.log("", Level::White);
    rep.log("=== FIX ALL COMPLETED ===", Level::LimeGreen);
    rep.log(&format!("Fixed: {fixed} / {} clients", uc.len()), Level::Cyan);
    if !failed.is_empty() {
        rep.info(
            "Completed with Errors",
            &format!(
                "Fixed {fixed} of {} clients.\n\nFailed: {}",
                uc.len(),
                failed.join(", ")
            ),
        );
    } else {
        rep.info(
            "Success",
            &format!(
                "Successfully fixed all {fixed} Discord client(s)!\n\nOriginal modules preserved for each client."
            ),
        );
    }
    Ok(())
}

/// Fix All button: every legacy Electron client plus every Phoenix build.
pub fn run_fix_all(settings: &Settings, rep: &dyn Reporter) -> Result<(), String> {
    let phoenix_targets = phoenix::scan_targets();
    let mut legacy_settings = settings.clone();
    if !phoenix_targets.is_empty() {
        legacy_settings.auto_start_discord = false;
    }
    let legacy_clients = clients::get_installed_clients();
    let legacy = if legacy_clients.is_empty()
        && corrupted_official_clients().is_empty()
        && !phoenix_targets.is_empty()
    {
        Ok(())
    } else {
        run_fix_all_legacy(&legacy_settings, rep)
    };

    let ph = if phoenix_targets.is_empty() {
        phoenix::RunSummary::default()
    } else {
        rep.log("", Level::White);
        rep.log("=== PHOENIX (RUST) STEREO FIX ===", Level::Blue);
        let opt = phoenix::options_from_settings(settings);
        let sum = phoenix::patch_targets(&phoenix_targets, opt, rep);
        if settings.auto_start_discord && sum.ok > 0 {
            rep.log("", Level::White);
            rep.log("Starting Discord (Phoenix)...", Level::Blue);
            start_first_phoenix_target(&phoenix_targets, rep);
        }
        sum
    };

    if legacy.is_err() && ph.found > 0 && ph.failed == 0 && ph.ok > 0 {
        return Ok(());
    }
    if let Err(e) = legacy {
        return Err(e);
    }
    if ph.failed > 0 {
        return Err(format!("Phoenix patch failed for {} build(s)", ph.failed));
    }
    Ok(())
}

/// Verify Fix button.
pub fn run_verify(index: usize, rep: &dyn Reporter) {
    let Some(def) = client_def(index) else {
        rep.log("[X] Invalid client selection", Level::Red);
        return;
    };
    rep.log("=== VERIFYING STEREO FIX ===", Level::Blue);
    rep.log(&format!("Client: {}", def.name.trim()), Level::Cyan);
    rep.progress(20);
    let Some(bp) = clients::get_real_client_path(&def) else {
        rep.log("[X] Discord client not found", Level::Red);
        return;
    };
    rep.log(&format!("Path: {}", bp.display()), Level::Cyan);
    let diag = clients::find_discord_app_path(&bp);
    let Some(ap) = diag.app_path else {
        rep.log("[X] Could not find Discord app folder", Level::Red);
        return;
    };
    let Some(vm) = diag.voice_module_path else {
        rep.log("[X] No voice module found", Level::Red);
        return;
    };
    let tvf = clients::target_voice_folder(&vm);
    let vm_name = vm
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    rep.log(&format!("Voice module: {vm_name}"), Level::Cyan);
    rep.progress(50);
    rep.log("", Level::White);
    rep.log("Analyzing voice module files...", Level::Blue);
    let result = verify::verify_stereo_fix(&tvf, def.name);
    rep.progress(80);
    rep.log("", Level::White);
    match result.status {
        VerifyStatus::Fixed => {
            rep.log("[OK] STEREO FIX IS ACTIVE", Level::LimeGreen);
            rep.log(&format!("  {}", result.message), Level::Cyan);
            if let Some(h) = &result.current_hash {
                let short: String = h.chars().take(8).collect();
                rep.log(&format!("  File hash: {short}..."), Level::Cyan);
            }
        }
        VerifyStatus::NotFixed => {
            rep.log("[!] STEREO FIX NOT APPLIED", Level::Orange);
            rep.log(&format!("  {}", result.message), Level::Yellow);
            rep.log("  Discord is using original mono audio modules", Level::Yellow);
            rep.log("  Click 'Start Fix' or 'Fix All' to apply stereo fix", Level::Cyan);
        }
        VerifyStatus::Unknown => {
            rep.log("[?] CANNOT DETERMINE FIX STATUS", Level::Yellow);
            rep.log(&format!("  {}", result.message), Level::Yellow);
            rep.log("  Run 'Start Fix' once to create baseline for comparison", Level::Cyan);
        }
        VerifyStatus::Error => {
            rep.log("[X] VERIFICATION FAILED", Level::Red);
            rep.log(&format!("  {}", result.message), Level::Red);
        }
    }
    if let Some(uc) = state::check_discord_updated(&bp, def.name) {
        if uc.updated {
            rep.log("", Level::White);
            rep.log("[!] Discord has been updated since last fix!", Level::Orange);
            rep.log(
                &format!(
                    "  Previous: v{} -> Current: v{}",
                    uc.old_version.unwrap_or_default(),
                    uc.new_version.unwrap_or_default()
                ),
                Level::Orange,
            );
            rep.log("  Re-applying the fix is recommended", Level::Yellow);
        }
    }
    rep.progress(100);
    let _ = ap;
}

/// Check button.
pub fn run_check(index: usize, settings: &Settings, rep: &dyn Reporter) {
    let Some(def) = client_def(index) else {
        rep.log("[X] Invalid client selection", Level::Red);
        return;
    };
    rep.log("Checking Discord version...", Level::Blue);
    rep.progress(10);
    let Some(bp) = clients::get_real_client_path(&def) else {
        rep.log("[X] Discord client not found", Level::Red);
        rep.log("    Try opening Discord first so we can detect the path.", Level::Yellow);
        return;
    };
    rep.log(&format!("Found installation at: {}", bp.display()), Level::Cyan);
    rep.progress(30);
    let diag = clients::find_discord_app_path(&bp);
    if let Some(err) = diag.error {
        match err {
            DiagError::NoAppFolders => {
                rep.log("[X] No Discord app folders found (app-*)", Level::Red);
                rep.log("    Discord may not be fully installed.", Level::Yellow);
            }
            DiagError::NoModulesFolder => {
                rep.log("[X] No 'modules' folder found in Discord", Level::Red);
                rep.log(
                    &format!(
                        "    Found app folder: {}",
                        diag.latest_app_version.clone().unwrap_or_default()
                    ),
                    Level::Cyan,
                );
                rep.log("    Your Discord version is corrupted or severely outdated.", Level::Yellow);
                if def.official {
                    rep.log("[?] Would you like to automatically reinstall Discord?", Level::Magenta);
                    if reinstall_discord_client(&bp, &def, rep, false) {
                        rep.log("", Level::White);
                        rep.log("Waiting for Discord to stabilize...", Level::Cyan);
                        std::thread::sleep(Duration::from_secs(5));
                        rep.log("Discord reinstalled! Now applying the stereo fix...", Level::Blue);
                        if let Err(e) = run_fix_all(settings, rep) {
                            rep.log(&format!("[X] ERROR: {e}"), Level::Red);
                            rep.info("Error", &format!("An error occurred: {e}"));
                        }
                    }
                } else {
                    rep.log(&format!("    Please manually reinstall {}", def.name.trim()), Level::Yellow);
                }
            }
            DiagError::NoVoiceModule => {
                rep.log("[X] No 'discord_voice' module found", Level::Red);
                rep.log(
                    &format!(
                        "    Found app folder: {}",
                        diag.latest_app_version.clone().unwrap_or_default()
                    ),
                    Level::Cyan,
                );
                rep.log("    The voice module may not have been downloaded yet.", Level::Yellow);
                rep.log("    Try: 1) Join a voice channel in Discord  2) Wait 30 seconds  3) Check again", Level::Yellow);
            }
        }
        return;
    }
    rep.progress(50);
    let ap = diag.app_path.clone().unwrap_or_default();
    let cv = clients::get_discord_app_version(&ap.to_string_lossy());
    rep.log(&format!("Current version: {cv}"), Level::Cyan);
    if let Some(vm) = &diag.voice_module_path {
        rep.log(
            &format!(
                "Voice module: {}",
                vm.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
            ),
            Level::Cyan,
        );
    }
    rep.progress(70);
    let uc = state::check_discord_updated(&bp, def.name);
    match uc {
        Some(uc) if uc.updated => {
            rep.log("[!] Discord has been updated!", Level::Yellow);
            rep.log(
                &format!("    Previous fixed: v{}", uc.old_version.clone().unwrap_or_default()),
                Level::Cyan,
            );
            rep.log(
                &format!("    Current: v{}", uc.new_version.clone().unwrap_or_default()),
                Level::Cyan,
            );
            rep.log("    Re-running the fix is recommended.", Level::Cyan);
        }
        Some(uc) if uc.last_fix_date.is_some() => {
            let lf = util::format_backup_date_display(&uc.last_fix_date.clone().unwrap_or_default());
            rep.log("[OK] No update detected", Level::LimeGreen);
            rep.log(
                &format!("    Version: v{}", uc.current_version.clone().unwrap_or_default()),
                Level::Cyan,
            );
            rep.log(&format!("    Last fixed: {lf}"), Level::Cyan);
        }
        _ => {
            rep.log("[?] Client has never been fixed", Level::Yellow);
            rep.log(&format!("    Version: v{cv}"), Level::Cyan);
            rep.log("    Run 'Start Fix' or 'Fix All' to apply the stereo fix.", Level::Cyan);
        }
    }
    rep.progress(100);
}

/// Rollback worker: stops Discord, restores the chosen backup, optionally starts Discord.
pub fn run_rollback(index: usize, entry: &BackupEntry, settings: &Settings, rep: &dyn Reporter) -> bool {
    let Some(def) = client_def(index) else {
        rep.log("[X] Invalid client selection", Level::Red);
        return false;
    };
    rep.log("=== ROLLBACK ===", Level::Blue);
    rep.log(&format!("Client: {}", def.name.trim()), Level::Cyan);
    rep.progress(10);
    let Some(bp) = clients::get_real_client_path(&def) else {
        rep.log("[X] Discord client not found", Level::Red);
        return false;
    };
    let diag = clients::find_discord_app_path(&bp);
    let Some(ap) = diag.app_path else {
        rep.log("[X] Could not find Discord app folder", Level::Red);
        return false;
    };
    let Some(vm) = diag.voice_module_path else {
        rep.log("[X] No voice module found", Level::Red);
        return false;
    };
    let tvf = clients::target_voice_folder(&vm);
    rep.progress(40);
    rep.log(&format!("Selected backup: {}", entry.display_name), Level::Cyan);
    rep.progress(50);
    stop_all_processes(rep);
    rep.progress(70);
    rep.log("Restoring backup...", Level::Blue);
    if !backup::restore_from_backup(entry, &tvf, rep) {
        rep.log("[X] Restore failed", Level::Red);
        return false;
    }
    rep.progress(90);
    if settings.auto_start_discord {
        rep.log("Starting Discord...", Level::Blue);
        let de = ap.join(def.exe);
        if start_discord_client(&de) {
            rep.log("[OK] Discord started", Level::LimeGreen);
        } else {
            rep.log("[!] Could not start Discord automatically - please start it manually", Level::Orange);
        }
    }
    rep.progress(100);
    rep.log("", Level::White);
    if entry.is_original {
        rep.log("[OK] Rollback complete - ORIGINAL modules restored (mono audio)", Level::Magenta);
    } else {
        rep.log("[OK] Rollback complete!", Level::LimeGreen);
    }
    true
}

/// "Apply EQ APO Fix Only" button.
pub fn run_eq_apo_button(index: usize, settings: &Settings, rep: &dyn Reporter) {
    rep.progress(10);
    let mains = [
        "Discord",
        "DiscordCanary",
        "DiscordPTB",
        "DiscordDevelopment",
        "Lightcord",
        "Vencord",
        "Equicord",
        "BetterVencord",
    ];
    if process::any_running(&mains) {
        rep.log("=== EQ APO FIX ===", Level::Blue);
        if rep.confirm(
            "Discord Running",
            "Discord is currently running. It needs to be closed to apply the EQ APO fix.\n\nClose Discord now?",
        ) {
            stop_all_processes(rep);
        } else {
            rep.log("EQ APO fix cancelled - Discord must be closed", Level::Yellow);
            return;
        }
    }
    rep.progress(30);
    let (success, _failed, _total) = apply_eq_apo_fix_all(rep, true);
    rep.progress(90);
    if success > 0 {
        if settings.auto_start_discord {
            if let Some(def) = client_def(index) {
                if let Some(bp) = clients::get_real_client_path(&def) {
                    let diag = clients::find_discord_app_path(&bp);
                    if let Some(ap) = diag.app_path {
                        rep.log("Starting Discord...", Level::Blue);
                        let de = ap.join(def.exe);
                        if start_discord_client(&de) {
                            rep.log("[OK] Discord started", Level::LimeGreen);
                        } else {
                            rep.log("[!] Could not start Discord automatically", Level::Orange);
                        }
                    }
                }
            }
        }
        rep.progress(100);
        rep.info("Success", &format!("EQ APO fix applied to {success} client(s)!"));
    } else {
        rep.progress(100);
    }
}

// --------------------------------------------------------------------------
// Silent / check-only CLI modes
// --------------------------------------------------------------------------

struct TempWorkDir {
    path: PathBuf,
}

impl TempWorkDir {
    fn new() -> Self {
        let path = temp_dir().join(format!("Stereo906_{}", rand_suffix()));
        util::ensure_dir(&path);
        Self { path }
    }
}

impl Drop for TempWorkDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// `-CheckOnly`: prints per-client status, returns exit code.
pub fn run_check_only(rep: &dyn Reporter) -> i32 {
    util::log_info("Starting in CheckOnly mode");
    let ic = clients::get_installed_clients();
    let corrupted = corrupted_official_clients();
    let phoenix_targets = phoenix::scan_targets();
    if !corrupted.is_empty() && ic.is_empty() {
        rep.log(
            &format!("[!] Detected {} corrupted Discord installation(s):", corrupted.len()),
            Level::White,
        );
        for (def, path) in &corrupted {
            rep.log(
                &format!("    - {} at {}", def.name.trim(), path.display()),
                Level::White,
            );
        }
        rep.log("", Level::White);
        rep.log("    Run without -CheckOnly flag to attempt automatic repair.", Level::White);
        rep.log("    Or run in GUI mode for guided repair.", Level::White);
        if phoenix_targets.is_empty() {
            return 1;
        }
    }
    let mut needs_fix = false;
    if ic.is_empty() {
        if phoenix_targets.is_empty() {
            return report_no_clients(rep);
        }
    } else {
        rep.log("Checking Discord versions...", Level::White);
        for ci in &ic {
            match state::check_discord_updated(&ci.path, &ci.name) {
                Some(uc) if uc.updated => {
                    rep.log(
                        &format!(
                            "[UPDATE] {}: v{} -> v{}",
                            ci.name.trim(),
                            uc.old_version.unwrap_or_default(),
                            uc.new_version.unwrap_or_default()
                        ),
                        Level::White,
                    );
                    needs_fix = true;
                }
                Some(uc) if uc.last_fix_date.is_some() => {
                    let lf = util::parse_backup_date(&uc.last_fix_date.clone().unwrap_or_default());
                    let when = lf
                        .map(|d| d.format("%b %d").to_string())
                        .unwrap_or_else(|| "unknown date".to_string());
                    rep.log(
                        &format!(
                            "[OK] {}: v{} (fixed: {when})",
                            ci.name.trim(),
                            uc.current_version.unwrap_or_default()
                        ),
                        Level::White,
                    );
                }
                _ => {
                    rep.log(&format!("[NEW] {}: Never fixed", ci.name.trim()), Level::White);
                    needs_fix = true;
                }
            }
        }
    }
    if !phoenix_targets.is_empty() {
        let ps = phoenix::report_status(&phoenix_targets, rep);
        if ps.needs_fix {
            needs_fix = true;
        }
    }
    if needs_fix { 1 } else { 0 }
}

fn report_no_clients(rep: &dyn Reporter) -> i32 {
    let mut no_voice = Vec::new();
    let mut no_modules = Vec::new();
    for def in clients::client_defs() {
        if def.path.is_dir() {
            let diag = clients::find_discord_app_path(&def.path);
            if diag.error == Some(DiagError::NoVoiceModule) {
                no_voice.push(def.name.trim().to_string());
            } else if diag.error == Some(DiagError::NoModulesFolder) {
                no_modules.push(def.name.trim().to_string());
            }
        }
    }
    if !no_voice.is_empty() {
        missing_voice_report(rep, &no_voice, &[]);
        return 1;
    }
    if !no_modules.is_empty() {
        rep.log("[!] Discord installation is corrupted (missing modules folder).", Level::Orange);
        rep.log(&format!("    Affected clients: {}", no_modules.join(", ")), Level::Yellow);
        rep.log("", Level::White);
        rep.log("    Please run the installer in GUI mode to auto-repair, or reinstall Discord manually.", Level::Yellow);
        return 1;
    }
    rep.log("No Discord clients found.", Level::White);
    1
}

fn silent_repair_corrupted(rep: &dyn Reporter, corrupt: &[(ClientDef, PathBuf)]) {
    rep.log(
        &format!("Detected {} corrupted Discord installation(s)", corrupt.len()),
        Level::White,
    );
    util::log_info(&format!("Detected {} corrupted Discord installation(s)", corrupt.len()));
    for (def, path) in corrupt {
        rep.log(&format!("Attempting to repair: {}", def.name.trim()), Level::White);
        let all: Vec<&str> = config::ALL_PROCESSES.to_vec();
        process::stop_discord_processes(&all);
        // Small settle window the original got from taskkill /IM Discord*.exe /WAIT.
        std::thread::sleep(Duration::from_secs(2));
        if let Ok(rd) = fs::read_dir(path) {
            for entry in rd.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with("app-") && entry.path().is_dir() {
                    let _ = fs::remove_dir_all(entry.path());
                }
            }
        }
        let update_exe = path.join("Update.exe");
        if update_exe.is_file() {
            let _ = fs::remove_file(&update_exe);
        }
        let setup_url = installer_url_for(def.name);
        let installer_path = temp_dir().join(format!("DiscordSetup_{}.exe", rand_suffix()));
        rep.log("  Downloading Discord installer...", Level::White);
        match download::download_to(setup_url, &installer_path, 120) {
            Ok(bytes) => {
                let mb = bytes as f64 / (1024.0 * 1024.0);
                if mb < 1.0 {
                    rep.log(
                        &format!("  [FAIL] Installer file is too small ({mb:.2} MB) - download may have failed"),
                        Level::White,
                    );
                    let _ = fs::remove_file(&installer_path);
                    continue;
                }
                rep.log(&format!("  [OK] Downloaded installer ({mb:.1} MB)"), Level::White);
            }
            Err(e) => {
                rep.log(&format!("  [FAIL] Failed to download Discord installer: {e}"), Level::White);
                util::log_error(&format!("Silent mode installer download failed: {e}"));
                let _ = fs::remove_file(&installer_path);
                continue;
            }
        }
        rep.log("  Running installer...", Level::White);
        if Command::new(&installer_path).spawn().is_err() {
            rep.log("  [FAIL] Repair failed: could not launch installer", Level::White);
            let _ = fs::remove_file(&installer_path);
            continue;
        }
        let mut waited = 0u64;
        let main_procs = ["Discord", "DiscordCanary", "DiscordPTB", "DiscordDevelopment"];
        while waited < 60 {
            std::thread::sleep(Duration::from_secs(2));
            waited += 2;
            if process::any_running(&main_procs) {
                break;
            }
        }
        let _ = fs::remove_file(&installer_path);
        rep.log("  Waiting for Discord to initialize...", Level::White);
        let mut waited_seconds = 0u64;
        let mut success = false;
        while waited_seconds < 90 {
            std::thread::sleep(Duration::from_secs(5));
            waited_seconds += 5;
            let diag = clients::find_discord_app_path(path);
            if diag.voice_exists {
                rep.log("  [OK] Discord repaired successfully", Level::White);
                success = true;
                break;
            }
        }
        if !success {
            rep.log("  [!] Voice module not detected after reinstall", Level::White);
        }
    }
}

/// `-Silent` mode.
fn run_silent_legacy(settings: &Settings, fix_client: Option<&str>, rep: &dyn Reporter) -> i32 {
    util::log_info("Starting in Silent mode");
    let mut ic = clients::get_installed_clients();
    let corrupted = corrupted_official_clients();
    if !corrupted.is_empty() && ic.is_empty() {
        silent_repair_corrupted(rep, &corrupted);
        ic = clients::get_installed_clients();
    }
    if ic.is_empty() {
        return report_no_clients(rep);
    }
    let mut uc: Vec<InstalledClient> = ic;
    if let Some(filter) = fix_client {
        let needle = filter.to_ascii_lowercase();
        uc.retain(|c| c.name.to_ascii_lowercase().contains(&needle));
        if uc.is_empty() {
            rep.log(&format!("Client '{filter}' not found."), Level::White);
            return 1;
        }
    }
    let mut dedup: Vec<InstalledClient> = Vec::new();
    for c in uc {
        if !dedup.iter().any(|x| x.app_path == c.app_path) {
            dedup.push(c);
        }
    }
    let mut uc = dedup;

    let updated: Vec<UpdatedClient> = state::get_updated_discord_clients();
    if settings.auto_fix_on_discord_update && !updated.is_empty() {
        rep.log("=== DISCORD UPDATE DETECTED ===", Level::White);
        for upd in &updated {
            rep.log(
                &format!(
                    "  {}: v{} -> v{}",
                    upd.name.trim(),
                    upd.old_version,
                    upd.new_version
                ),
                Level::White,
            );
        }
        let updated_paths: Vec<PathBuf> = updated.iter().map(|u| u.app_path.clone()).collect();
        uc.retain(|c| updated_paths.contains(&c.app_path));
        rep.log(&format!("Auto-fixing {} updated client(s)...", uc.len()), Level::White);
    } else if settings.auto_fix_on_discord_update && updated.is_empty() {
        let mut needs_fix = false;
        for ci in &uc {
            match state::check_discord_updated(&ci.path, &ci.name) {
                Some(res) if res.last_fix_date.is_some() => {}
                _ => {
                    needs_fix = true;
                    break;
                }
            }
        }
        if !needs_fix {
            let should_auto_start = settings.auto_start_discord && !uc.is_empty();
            if !should_auto_start {
                rep.log("No Discord updates detected. All clients are up to date.", Level::White);
            }
            util::log_info("Silent mode: No updates detected, skipping fix");
            if should_auto_start {
                let pc = &uc[0];
                if let Some(def) = client_def(pc.index) {
                    let de = pc.app_path.join(def.exe);
                    if !start_discord_client(&de) {
                        util::log_warn("Auto-start Discord failed in silent mode (no updates path)");
                    }
                }
            }
            return 0;
        }
        rep.log(&format!("Found {} client(s) that need initial fix...", uc.len()), Level::White);
    } else {
        rep.log(&format!("Found {} client(s)", uc.len()), Level::White);
    }

    if uc.is_empty() {
        rep.log("No clients to fix.", Level::White);
        return 0;
    }

    let td = TempWorkDir::new();
    let vbp = td.path.join("VoiceBackup");
    if !download::download_voice_backup_files(&vbp, rep) {
        rep.log("[X] Download Failed", Level::Red);
        return 1;
    }
    let all: Vec<&str> = config::ALL_PROCESSES.to_vec();
    let stop_result = process::stop_discord_processes(&all);
    if !stop_result {
        rep.log("[!] Warning: Some Discord processes may still be running", Level::White);
        std::thread::sleep(Duration::from_secs(2));
    }
    std::thread::sleep(Duration::from_secs(1));

    let mut fixed = 0usize;
    for ci in &uc {
        let Some(def) = client_def(ci.index) else {
            continue;
        };
        let av = clients::get_discord_app_version(&ci.app_path.to_string_lossy());
        rep.log(&format!("Fixing {} v{av}...", def.name.trim()), Level::White);
        let result: Result<(), String> = (|| {
            let modules = ci.app_path.join("modules");
            let Some(vm) = fs::read_dir(&modules).ok().and_then(|rd| {
                let mut hits: Vec<PathBuf> = rd
                    .flatten()
                    .filter(|e| {
                        let n = e.file_name().to_string_lossy().to_string();
                        n.starts_with("discord_voice") && e.path().is_dir()
                    })
                    .map(|e| e.path())
                    .collect();
                hits.sort();
                hits.into_iter().next()
            }) else {
                return Err("No voice module found".to_string());
            };
            let tvf = clients::target_voice_folder(&vm);
            backup::create_voice_backup(&tvf, &ci.name, &av, rep);
            if tvf.is_dir() {
                util::clear_dir_contents(&tvf);
            } else {
                util::ensure_dir(&tvf);
            }
            util::copy_dir_all(&vbp, &tvf).map_err(|e| format!("Copy failed: {e}"))?;
            state::save_fix_state(&ci.name, &av);
            Ok(())
        })();
        match result {
            Ok(()) => {
                rep.log("  [OK] Fixed successfully", Level::White);
                fixed += 1;
            }
            Err(e) => {
                rep.log(&format!("  [FAIL] {e}"), Level::White);
                util::log_error(&format!("Silent fix failed for {}: {e}", def.name));
            }
        }
    }
    backup::remove_old_backups();

    if settings.fix_eq_apo {
        rep.log("Applying EQ APO fix to all clients...", Level::White);
        let mut processed: Vec<String> = Vec::new();
        for ci in &uc {
            let Some(def) = client_def(ci.index) else {
                continue;
            };
            let key = def.roaming_path.to_string_lossy().to_ascii_lowercase();
            if processed.contains(&key) || !def.roaming_path.is_dir() {
                continue;
            }
            processed.push(key);
            if apply_eq_apo_fix(&def.roaming_path, def.name.trim(), rep, true) {
                rep.log(&format!("  [OK] EQ APO fix applied to {}", def.name.trim()), Level::White);
            } else {
                rep.log(&format!("  [FAIL] EQ APO fix failed for {}", def.name.trim()), Level::White);
            }
        }
    }
    if settings.create_shortcut {
        let spt = config::saved_exe_path();
        let saved = if spt.is_file() { Some(spt) } else { save_installer_copy(rep, true) };
        if let Some(spt) = saved {
            if create_startup_shortcut(&spt, settings.silent_startup) {
                rep.log("  [OK] Startup shortcut created/updated", Level::White);
            } else {
                rep.log("  [!] Failed to create startup shortcut", Level::White);
            }
        }
    }
    if settings.auto_start_discord && fixed > 0 {
        let pc = &uc[0];
        if let Some(def) = client_def(pc.index) {
            let de = pc.app_path.join(def.exe);
            if !start_discord_client(&de) {
                util::log_warn("Auto-start Discord failed in silent mode (post-fix path)");
            }
        }
    }
    rep.log(&format!("Fixed {fixed} of {} client(s)", uc.len()), Level::White);
    0
}

/// `-Silent` mode: legacy Electron pass plus Phoenix (Rust) pass.
pub fn run_silent(settings: &Settings, fix_client: Option<&str>, rep: &dyn Reporter) -> i32 {
    let phoenix_targets =
        phoenix::filter_by_client_name(phoenix::scan_targets(), fix_client.unwrap_or(""));
    let mut legacy_settings = settings.clone();
    if !phoenix_targets.is_empty() {
        legacy_settings.auto_start_discord = false;
    }
    let has_legacy = !clients::get_installed_clients().is_empty();
    let filter_active = fix_client.is_some_and(|f| !f.trim().is_empty());
    let legacy_code = if !has_legacy && !phoenix_targets.is_empty() {
        0
    } else {
        run_silent_legacy(&legacy_settings, fix_client, rep)
    };

    let mut ph = phoenix::RunSummary::default();
    if !phoenix_targets.is_empty() {
        let opt = phoenix::options_from_settings(settings);
        let todo: Vec<phoenix::PhoenixTarget> = if filter_active {
            phoenix_targets.clone()
        } else {
            phoenix_targets
                .iter()
                .filter(|t| {
                    !matches!(t.state, phoenix::TargetState::Patched(o) if o == opt)
                        || phoenix::was_updated(t).is_some()
                })
                .cloned()
                .collect()
        };
        if !todo.is_empty() {
            rep.log("", Level::White);
            rep.log(
                &format!("=== PHOENIX (RUST) STEREO FIX ({} build(s)) ===", todo.len()),
                Level::Blue,
            );
            ph = phoenix::patch_targets(&todo, opt, rep);
            if ph.failed > 0 {
                util::log_error(&format!("Phoenix silent fix failed for {} build(s)", ph.failed));
            }
        }
    }

    if settings.auto_start_discord && !phoenix_targets.is_empty() {
        if let Some(t) = phoenix_targets
            .iter()
            .find(|t| process::processes_under(&t.dir).is_empty())
        {
            if phoenix::start_target(t) {
                rep.log("[OK] Discord started (Phoenix)", Level::LimeGreen);
            } else {
                util::log_warn("Auto-start Phoenix Discord failed in silent mode");
            }
        }
    }

    let phoenix_ok = ph.found > 0 && ph.failed == 0;
    let mut code = legacy_code;
    if phoenix_ok && code != 0 && (!has_legacy || filter_active) {
        code = 0;
    }
    if ph.failed > 0 {
        code = 1;
    }
    code
}
