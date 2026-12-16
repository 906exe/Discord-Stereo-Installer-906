//! Discord client table and installation discovery. Mirrors $DiscordClients,
//! Find-DiscordAppPath, Get-RealClientPath and Get-InstalledClients.

use crate::config;
use crate::process;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Debug)]
pub struct ClientDef {
    pub index: usize,
    pub name: &'static str,
    pub official: bool,
    pub path: PathBuf,
    pub roaming_path: PathBuf,
    pub fallback_path: Option<PathBuf>,
    pub processes: &'static [&'static str],
    pub exe: &'static str,
    pub shortcut: &'static str,
}

pub fn client_defs() -> Vec<ClientDef> {
    let local = config::local_appdata();
    let roaming = config::roaming_appdata();
    let discord_local = local.join("Discord");

    vec![
        ClientDef {
            index: 0,
            name: "Discord - Stable         [Official]",
            official: true,
            path: local.join("Discord"),
            roaming_path: roaming.join("discord"),
            fallback_path: None,
            processes: &["Discord", "Update"],
            exe: "Discord.exe",
            shortcut: "Discord",
        },
        ClientDef {
            index: 1,
            name: "Discord - Canary         [Official]",
            official: true,
            path: local.join("DiscordCanary"),
            roaming_path: roaming.join("discordcanary"),
            fallback_path: None,
            processes: &["DiscordCanary", "Update"],
            exe: "DiscordCanary.exe",
            shortcut: "Discord Canary",
        },
        ClientDef {
            index: 2,
            name: "Discord - PTB            [Official]",
            official: true,
            path: local.join("DiscordPTB"),
            roaming_path: roaming.join("discordptb"),
            fallback_path: None,
            processes: &["DiscordPTB", "Update"],
            exe: "DiscordPTB.exe",
            shortcut: "Discord PTB",
        },
        ClientDef {
            index: 3,
            name: "Discord - Development    [Official]",
            official: true,
            path: local.join("DiscordDevelopment"),
            roaming_path: roaming.join("discorddevelopment"),
            fallback_path: None,
            processes: &["DiscordDevelopment", "Update"],
            exe: "DiscordDevelopment.exe",
            shortcut: "Discord Development",
        },
        ClientDef {
            index: 4,
            name: "Lightcord                [Mod]",
            official: false,
            path: local.join("Lightcord"),
            roaming_path: roaming.join("Lightcord"),
            fallback_path: None,
            processes: &["Lightcord", "Update"],
            exe: "Lightcord.exe",
            shortcut: "Lightcord",
        },
        ClientDef {
            index: 5,
            name: "BetterDiscord            [Mod]",
            official: false,
            path: discord_local.clone(),
            roaming_path: roaming.join("discord"),
            fallback_path: None,
            processes: &["Discord", "Update"],
            exe: "Discord.exe",
            shortcut: "Discord",
        },
        ClientDef {
            index: 6,
            name: "Vencord                  [Mod]",
            official: false,
            path: local.join("Vencord"),
            roaming_path: roaming.join("discord"),
            fallback_path: Some(discord_local.clone()),
            processes: &["Vencord", "Discord", "Update"],
            exe: "Discord.exe",
            shortcut: "Vencord",
        },
        ClientDef {
            index: 7,
            name: "Equicord                 [Mod]",
            official: false,
            path: local.join("Equicord"),
            roaming_path: roaming.join("discord"),
            fallback_path: Some(discord_local.clone()),
            processes: &["Equicord", "Discord", "Update"],
            exe: "Discord.exe",
            shortcut: "Equicord",
        },
        ClientDef {
            index: 8,
            name: "BetterVencord            [Mod]",
            official: false,
            path: local.join("BetterVencord"),
            roaming_path: roaming.join("discord"),
            fallback_path: Some(discord_local),
            processes: &["BetterVencord", "Discord", "Update"],
            exe: "Discord.exe",
            shortcut: "BetterVencord",
        },
    ]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiagError {
    NoAppFolders,
    NoModulesFolder,
    NoVoiceModule,
}

impl DiagError {
    pub fn as_str(&self) -> &'static str {
        match self {
            DiagError::NoAppFolders => "NoAppFolders",
            DiagError::NoModulesFolder => "NoModulesFolder",
            DiagError::NoVoiceModule => "NoVoiceModule",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ClientDiag {
    pub app_folders: Vec<String>,
    /// Folder `app-*` that actually holds the voice module.
    pub app_path: Option<PathBuf>,
    pub modules_exists: bool,
    pub voice_exists: bool,
    pub latest_app_folder: Option<PathBuf>,
    pub latest_app_version: Option<String>,
    pub modules_path: Option<PathBuf>,
    pub voice_module_path: Option<PathBuf>,
    pub error: Option<DiagError>,
}

/// Parses "app-1.2.3.4" into a sortable 4-tuple.
pub fn parse_app_version(folder_name: &str) -> Option<[u32; 4]> {
    let rest = folder_name.strip_prefix("app-")?;
    let mut nums = [0u32; 4];
    let mut idx = 0;
    for part in rest.split('.') {
        if idx >= 4 {
            break;
        }
        let value: u32 = part.parse().ok()?;
        nums[idx] = value;
        idx += 1;
    }
    if idx == 0 {
        return None;
    }
    Some(nums)
}

/// "app-1.0.9273" -> "1.0.9273"; non app folders -> "0.0.0.0" so they sort last.
fn version_key(folder_name: &str) -> [u32; 4] {
    parse_app_version(folder_name).unwrap_or([0, 0, 0, 0])
}

/// Extracts the version out of a full path containing an `app-*` segment.
pub fn version_from_path(path: &str) -> Option<String> {
    let idx = path.find("app-")?;
    let tail = &path[idx + 4..];
    let version: String = tail
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    if version.is_empty() {
        None
    } else {
        Some(version)
    }
}

pub fn get_discord_app_version(app_path: &str) -> String {
    version_from_path(app_path).unwrap_or_else(|| "Unknown".to_string())
}

fn dirs_named_app(base: &Path) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let Ok(rd) = fs::read_dir(base) else {
        return out;
    };
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with("app-") && entry.path().is_dir() {
            out.push(entry.path());
        }
    }
    out.sort_by(|a, b| {
        let an = a.file_name().unwrap_or_default().to_string_lossy().to_string();
        let bn = b.file_name().unwrap_or_default().to_string_lossy().to_string();
        version_key(&bn).cmp(&version_key(&an))
    });
    out
}

fn find_voice_module_dir(modules: &Path) -> Option<PathBuf> {
    let Ok(rd) = fs::read_dir(modules) else {
        return None;
    };
    let mut hits: Vec<PathBuf> = rd
        .flatten()
        .filter(|e| {
            let name = e.file_name().to_string_lossy().to_string();
            name.starts_with("discord_voice") && e.path().is_dir()
        })
        .map(|e| e.path())
        .collect();
    hits.sort();
    hits.into_iter().next()
}

/// `Find-DiscordAppPath -ReturnDiagnostics`.
pub fn find_discord_app_path(base_path: &Path) -> ClientDiag {
    let mut diag = ClientDiag::default();
    let apps = dirs_named_app(base_path);
    if apps.is_empty() {
        diag.error = Some(DiagError::NoAppFolders);
        return diag;
    }
    diag.app_folders = apps
        .iter()
        .map(|p| p.file_name().unwrap_or_default().to_string_lossy().to_string())
        .collect();
    diag.latest_app_folder = Some(apps[0].clone());
    diag.latest_app_version = Some(
        apps[0]
            .file_name()
            .map(|n| {
                let s = n.to_string_lossy().to_string();
                s.strip_prefix("app-").unwrap_or(&s).to_string()
            })
            .unwrap_or_default(),
    );

    for folder in &apps {
        let modules = folder.join("modules");
        if modules.is_dir() {
            diag.modules_exists = true;
            diag.modules_path = Some(modules.clone());
            if let Some(voice) = find_voice_module_dir(&modules) {
                diag.voice_exists = true;
                diag.app_path = Some(folder.clone());
                diag.voice_module_path = Some(voice);
                return diag;
            }
        }
    }
    diag.error = Some(if !diag.modules_exists {
        DiagError::NoModulesFolder
    } else {
        DiagError::NoVoiceModule
    });
    diag
}

/// Directory that gets backed up and replaced: `discord_voice-1\discord_voice`
/// when the nested folder exists, otherwise the `discord_voice-1` folder itself.
pub fn target_voice_folder(voice_module_path: &Path) -> PathBuf {
    let nested = voice_module_path.join("discord_voice");
    if nested.is_dir() {
        nested
    } else {
        voice_module_path.to_path_buf()
    }
}

pub fn resolve_shortcut(lnk: &Path) -> Option<PathBuf> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let escaped = lnk.to_string_lossy().replace('\'', "''");
    let script = format!(
        "$ws = New-Object -ComObject WScript.Shell; $s = $ws.CreateShortcut('{escaped}'); Write-Output $s.TargetPath"
    );
    let out = Command::new("powershell.exe")
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let target = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if target.is_empty() {
        None
    } else {
        Some(PathBuf::from(target))
    }
}

fn find_lnk_files(dir: &Path, file_name: &str, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if path.is_dir() {
            find_lnk_files(&path, file_name, out);
        } else if let Some(name) = path.file_name() {
            if name.to_string_lossy().eq_ignore_ascii_case(file_name) {
                out.push(path);
            }
        }
    }
}

/// `Get-PathFromShortcuts`: Start Menu .lnk -> target's grandparent folder.
pub fn get_path_from_shortcuts(shortcut_name: &str) -> Option<PathBuf> {
    if shortcut_name.is_empty() {
        return None;
    }
    let start_menu = config::start_menu_programs();
    if !start_menu.is_dir() {
        return None;
    }
    let mut lnks = Vec::new();
    find_lnk_files(&start_menu, &format!("{shortcut_name}.lnk"), &mut lnks);
    for lnk in lnks {
        if let Some(target) = resolve_shortcut(&lnk) {
            if target.exists() {
                return target.parent().and_then(|p| p.parent()).map(|p| p.to_path_buf());
            }
        }
    }
    None
}

/// `Get-RealClientPath`.
pub fn get_real_client_path(def: &ClientDef) -> Option<PathBuf> {
    if def.path.exists() {
        return Some(def.path.clone());
    }
    if let Some(fb) = &def.fallback_path {
        if fb.exists() {
            return Some(fb.clone());
        }
    }
    for pr in def.processes {
        if *pr == "Update" {
            continue;
        }
        if let Some(pp) = process::get_path_from_process(pr) {
            if pp.exists() {
                return Some(pp);
            }
        }
    }
    if !def.shortcut.is_empty() {
        if let Some(sp) = get_path_from_shortcuts(def.shortcut) {
            if sp.exists() {
                return Some(sp);
            }
        }
    }
    None
}

#[derive(Clone, Debug)]
pub struct InstalledClient {
    pub index: usize,
    pub name: String,
    /// Real client folder (contains app-*).
    pub path: PathBuf,
    /// app-* folder holding the voice module.
    pub app_path: PathBuf,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_version_parse() {
        assert_eq!(parse_app_version("app-1.0.9273"), Some([1, 0, 9273, 0]));
        assert_eq!(parse_app_version("app-1.0.9176"), Some([1, 0, 9176, 0]));
        assert_eq!(parse_app_version("modules"), None);
        assert_eq!(
            version_from_path(r"C:\Users\x\AppData\Local\Discord\app-1.0.9273"),
            Some("1.0.9273".to_string())
        );
        assert!(version_from_path(r"C:\Users\x\Discord") .is_none());
    }

    #[test]
    fn version_sort_is_numeric_not_lexical() {
        // 1.0.9273 > 1.0.10000 is false numerically; lexical would say otherwise.
        assert!(parse_app_version("app-1.0.10000").unwrap() > parse_app_version("app-1.0.9273").unwrap());
        assert!(parse_app_version("app-1.0.9273").unwrap() > parse_app_version("app-1.0.9176").unwrap());
    }

    #[test]
    fn client_table_shape() {
        let defs = client_defs();
        assert_eq!(defs.len(), 9);
        assert_eq!(defs[0].name, "Discord - Stable         [Official]");
        assert!(defs[0].official);
        assert!(!defs[5].official);
    }
}

/// `Get-InstalledClients`: every table entry whose folder resolves to a real
/// install with a voice module, deduplicated by client folder.
pub fn get_installed_clients() -> Vec<InstalledClient> {
    let defs = client_defs();
    let mut installed = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for def in &defs {
        let Some(mut fp) = get_real_client_path(def) else {
            continue;
        };
        if let Ok(canon) = fs::canonicalize(&fp) {
            fp = canon;
        }
        let key = fp.to_string_lossy().to_ascii_lowercase();
        if seen.contains(&key) {
            continue;
        }
        let diag = find_discord_app_path(&fp);
        if let Some(app_path) = diag.app_path {
            seen.insert(key);
            installed.push(InstalledClient {
                index: def.index,
                name: def.name.to_string(),
                path: fp.clone(),
                app_path,
            });
        }
    }
    installed
}
