//! Constants and well-known locations. Mirrors the configuration block of the
//! original DiscordVoiceFixer.ps1 one-for-one.

use std::path::PathBuf;

pub const APP_TITLE: &str = "Stereo Installer 906";
pub const APP_CREDIT: &str = "Made by 906";
pub const APP_SUBTITLE: &str = "Rust Edition";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Source list of the replacement voice module (GitHub contents API).
pub const VOICE_BACKUP_API: &str =
    "https://api.github.com/repos/ProdHallow/voice-backup/contents/Discord%20Voice%20Backup";
/// EQ APO compatible settings.json.
pub const SETTINGS_JSON_URL: &str =
    "https://raw.githubusercontent.com/ProdHallow/voice-backup/main/settings.json";

pub const DISCORD_SETUP_URL_STABLE: &str = "https://discord.com/api/downloads/distributions/app/installers/latest?channel=stable&platform=win&arch=x64";
pub const DISCORD_SETUP_URL_CANARY: &str = "https://discord.com/api/downloads/distributions/app/installers/latest?channel=canary&platform=win&arch=x64";
pub const DISCORD_SETUP_URL_PTB: &str = "https://discord.com/api/downloads/distributions/app/installers/latest?channel=ptb&platform=win&arch=x64";
pub const DISCORD_SETUP_URL_DEV: &str = "https://discord.com/api/downloads/distributions/app/installers/latest?channel=development&platform=win&arch=x64";

pub const MAX_SETTINGS_BACKUPS: usize = 5;

/// Process names that belong to a Discord client (Update is handled by path).
pub const MAIN_PROCESSES: &[&str] = &[
    "Discord",
    "DiscordCanary",
    "DiscordPTB",
    "DiscordDevelopment",
    "Lightcord",
    "Vencord",
    "Equicord",
    "BetterVencord",
];
/// All names passed to Stop-DiscordProcesses by the original script.
pub const ALL_PROCESSES: &[&str] = &[
    "Discord",
    "DiscordCanary",
    "DiscordPTB",
    "DiscordDevelopment",
    "Lightcord",
    "BetterVencord",
    "Equicord",
    "Vencord",
    "Update",
];

pub fn local_appdata() -> PathBuf {
    dirs::data_local_dir().unwrap_or_else(|| PathBuf::from("."))
}

pub fn roaming_appdata() -> PathBuf {
    dirs::data_dir().unwrap_or_else(|| PathBuf::from("."))
}

pub fn app_data_root() -> PathBuf {
    roaming_appdata().join("StereoInstaller906")
}

pub fn backup_root() -> PathBuf {
    app_data_root().join("backups")
}

pub fn original_backup_root() -> PathBuf {
    app_data_root().join("original_discord_modules")
}

pub fn state_file() -> PathBuf {
    app_data_root().join("state.json")
}

pub fn settings_file() -> PathBuf {
    app_data_root().join("settings.json")
}

/// Copy of the installer kept next to the backups; the startup shortcut
/// launches this one so it survives the original download being moved.
pub fn saved_exe_path() -> PathBuf {
    app_data_root().join("stereo-installer-906.exe")
}

pub fn settings_backup_root() -> PathBuf {
    app_data_root().join("settings_backups")
}

pub fn log_file() -> PathBuf {
    app_data_root().join("debug.log")
}

pub fn startup_folder() -> PathBuf {
    roaming_appdata()
        .join("Microsoft")
        .join("Windows")
        .join("Start Menu")
        .join("Programs")
        .join("Startup")
}

pub fn startup_shortcut_path() -> PathBuf {
    startup_folder().join("StereoInstaller906.lnk")
}

pub fn start_menu_programs() -> PathBuf {
    roaming_appdata()
        .join("Microsoft")
        .join("Windows")
        .join("Start Menu")
        .join("Programs")
}
