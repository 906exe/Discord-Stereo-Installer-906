//! settings.json and state.json — Load-Settings / Save-Settings / Save-FixState / Check-DiscordUpdated.

use crate::clients::{self, get_discord_app_version};
use crate::config;
use crate::util;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::Path;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    #[serde(rename = "CheckForUpdates")]
    pub check_for_updates: bool,
    #[serde(rename = "AutoApplyUpdates")]
    pub auto_apply_updates: bool,
    #[serde(rename = "CreateShortcut")]
    pub create_shortcut: bool,
    #[serde(rename = "AutoStartDiscord")]
    pub auto_start_discord: bool,
    #[serde(rename = "SelectedClientIndex")]
    pub selected_client_index: usize,
    #[serde(rename = "SilentStartup")]
    pub silent_startup: bool,
    #[serde(rename = "FixEqApo")]
    pub fix_eq_apo: bool,
    #[serde(rename = "AutoFixOnDiscordUpdate")]
    pub auto_fix_on_discord_update: bool,
    #[serde(rename = "PhoenixBitrate", default = "default_phoenix_bitrate")]
    pub phoenix_bitrate: u32,
    #[serde(rename = "PhoenixRaw", default = "default_phoenix_raw")]
    pub phoenix_raw: bool,
}

fn default_phoenix_bitrate() -> u32 {
    crate::phoenix::DEFAULT_BITRATE
}

fn default_phoenix_raw() -> bool {
    true
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            check_for_updates: true,
            auto_apply_updates: true,
            create_shortcut: false,
            auto_start_discord: true,
            selected_client_index: 0,
            silent_startup: false,
            fix_eq_apo: false,
            auto_fix_on_discord_update: true,
            phoenix_bitrate: default_phoenix_bitrate(),
            phoenix_raw: default_phoenix_raw(),
        }
    }
}

pub fn load_settings() -> Settings {
    let path = config::settings_file();
    match fs::read_to_string(&path) {
        Ok(raw) => match serde_json::from_str::<Settings>(&raw) {
            Ok(s) => s,
            Err(e) => {
                util::log_warn(&format!("Failed to load settings: {e}"));
                Settings::default()
            }
        },
        Err(_) => Settings::default(),
    }
}

pub fn save_settings(settings: &Settings) {
    let path = config::settings_file();
    if let Some(parent) = path.parent() {
        util::ensure_dir(parent);
    }
    match serde_json::to_string_pretty(settings) {
        Ok(json) => {
            if let Err(e) = fs::write(&path, json) {
                util::log_error(&format!("Failed to save settings: {e}"));
            }
        }
        Err(e) => util::log_error(&format!("Failed to save settings: {e}")),
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct StateEntry {
    #[serde(rename = "LastFixedVersion")]
    pub last_fixed_version: Option<String>,
    #[serde(rename = "LastFixDate")]
    pub last_fix_date: Option<String>,
}

type StateMap = HashMap<String, StateEntry>;

fn load_state_map() -> StateMap {
    let path = config::state_file();
    let Ok(raw) = fs::read_to_string(&path) else {
        return StateMap::new();
    };
    serde_json::from_str::<StateMap>(&raw).unwrap_or_default()
}

/// `Get-StateData`: None when state.json is missing or corrupt.
fn load_state_opt() -> Option<StateMap> {
    let raw = fs::read_to_string(config::state_file()).ok()?;
    serde_json::from_str::<StateMap>(&raw).ok()
}

fn save_state_map(map: &StateMap) -> bool {
    let path = config::state_file();
    if let Some(parent) = path.parent() {
        util::ensure_dir(parent);
    }
    match serde_json::to_string_pretty(map) {
        Ok(json) => fs::write(&path, json).is_ok(),
        Err(_) => false,
    }
}

pub fn save_fix_state(client_name: &str, version: &str) {
    let mut map = load_state_map();
    let key = util::sanitize_client_key(client_name);
    map.insert(
        key,
        StateEntry {
            last_fixed_version: Some(version.to_string()),
            last_fix_date: Some(util::now_rfc3339()),
        },
    );
    save_state_map(&map);
}

/// Last saved fix entry for a client key (used by the Phoenix updater check).
pub fn get_last_fix(client_name: &str) -> Option<StateEntry> {
    load_state_map()
        .get(&util::sanitize_client_key(client_name))
        .cloned()
}

pub fn clear_fix_state(client_name: &str) {
    let mut map = load_state_map();
    let key = util::sanitize_client_key(client_name);
    if map.remove(&key).is_some() {
        save_state_map(&map);
    }
}

#[derive(Clone, Debug, Default)]
pub struct UpdateInfo {
    pub updated: bool,
    pub old_version: Option<String>,
    pub new_version: Option<String>,
    pub last_fix_date: Option<String>,
    pub current_version: Option<String>,
}

/// `Check-DiscordUpdated`.
pub fn check_discord_updated(client_path: &Path, client_name: &str) -> Option<UpdateInfo> {
    let map = load_state_opt()?;
    let key = util::sanitize_client_key(client_name);
    let diag = clients::find_discord_app_path(client_path);
    let ap = diag.app_path?;
    let cv = get_discord_app_version(&ap.to_string_lossy());
    if let Some(entry) = map.get(&key) {
        let lv = entry.last_fixed_version.clone().filter(|v| !v.is_empty());
        let lfd = entry.last_fix_date.clone();
        if let Some(lv) = lv {
            if cv != lv {
                return Some(UpdateInfo {
                    updated: true,
                    old_version: Some(lv),
                    new_version: Some(cv.clone()),
                    last_fix_date: lfd,
                    current_version: Some(cv),
                });
            }
        }
        return Some(UpdateInfo {
            updated: false,
            old_version: None,
            new_version: None,
            last_fix_date: lfd,
            current_version: Some(cv),
        });
    }
    Some(UpdateInfo {
        updated: false,
        old_version: None,
        new_version: None,
        last_fix_date: None,
        current_version: Some(cv),
    })
}

#[derive(Clone, Debug)]
pub struct UpdatedClient {
    pub name: String,
    pub app_path: std::path::PathBuf,
    pub old_version: String,
    pub new_version: String,
}

/// `Get-UpdatedDiscordClients`.
pub fn get_updated_discord_clients() -> Vec<UpdatedClient> {
    let mut out = Vec::new();
    for ci in clients::get_installed_clients() {
        if let Some(uc) = check_discord_updated(&ci.path, &ci.name) {
            if uc.updated {
                out.push(UpdatedClient {
                    name: ci.name.clone(),
                    app_path: ci.app_path.clone(),
                    old_version: uc.old_version.unwrap_or_default(),
                    new_version: uc.new_version.unwrap_or_default(),
                });
            }
        }
    }
    out
}
