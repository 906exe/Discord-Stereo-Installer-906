//! Voice module backups: creation, validation, listing, restore, rotation.
//! Mirrors the BACKUP MANAGEMENT region of the PowerShell script.

use crate::config;
use crate::util::{self, Level, Reporter};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackupMeta {
    #[serde(rename = "ClientName")]
    pub client_name: String,
    #[serde(rename = "AppVersion")]
    pub app_version: String,
    #[serde(rename = "BackupDate", default)]
    pub backup_date: String,
    #[serde(rename = "VoiceModulePath", default)]
    pub voice_module_path: String,
    #[serde(rename = "IsOriginal", default)]
    pub is_original: bool,
    #[serde(rename = "Description", default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(rename = "FileCount", default)]
    pub file_count: u64,
    #[serde(rename = "TotalSize", default)]
    pub total_size: u64,
}

#[derive(Clone, Debug)]
pub struct BackupEntry {
    pub path: PathBuf,
    pub is_original: bool,
    pub display_name: String,
}

fn dir_summary(dir: &Path) -> (u64, u64) {
    let mut count = 0u64;
    let mut size = 0u64;
    fn walk(dir: &Path, count: &mut u64, size: &mut u64) {
        let Ok(rd) = fs::read_dir(dir) else {
            return;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                walk(&p, count, size);
            } else if let Ok(md) = entry.metadata() {
                if md.is_file() {
                    *count += 1;
                    *size += md.len();
                }
            }
        }
    }
    walk(dir, &mut count, &mut size);
    (count, size)
}

/// `Test-BackupHasContent`: returns (file_count, total_size) or a reason.
pub fn validate_backup(backup_path: &Path) -> Result<(u64, u64), String> {
    let voice = backup_path.join("voice_module");
    if !voice.is_dir() {
        return Err("voice_module folder missing".to_string());
    }
    let (files, _) = dir_summary(&voice);
    if files == 0 {
        return Err("voice_module folder is empty".to_string());
    }
    let mut critical = 0u64;
    let mut empty_critical = false;
    let mut total_size = 0u64;
    fn walk(dir: &Path, critical: &mut u64, empty: &mut bool, total: &mut u64) {
        let Ok(rd) = fs::read_dir(dir) else {
            return;
        };
        for entry in rd.flatten() {
            let p = entry.path();
            if p.is_dir() {
                walk(&p, critical, empty, total);
            } else if let Ok(md) = entry.metadata() {
                if !md.is_file() {
                    continue;
                }
                *total += md.len();
                let ext = p
                    .extension()
                    .map(|e| e.to_string_lossy().to_ascii_lowercase())
                    .unwrap_or_default();
                if ext == "node" || ext == "dll" {
                    *critical += 1;
                    if md.len() == 0 {
                        *empty = true;
                    }
                }
            }
        }
    }
    walk(&voice, &mut critical, &mut empty_critical, &mut total_size);
    if critical == 0 {
        return Err("voice_module missing critical files (.node/.dll)".to_string());
    }
    if empty_critical {
        return Err("voice_module has empty critical files".to_string());
    }
    Ok((files, total_size))
}

pub fn initialize_backup_directory() {
    util::ensure_dir(&config::backup_root());
    util::ensure_dir(&config::original_backup_root());
    if let Some(parent) = config::state_file().parent() {
        util::ensure_dir(parent);
    }
}

pub fn test_original_backup_exists(client_name: &str) -> bool {
    initialize_backup_directory();
    let scn = util::sanitize_client_key(client_name);
    config::original_backup_root().join(scn).is_dir()
}

fn read_meta(dir: &Path) -> Option<BackupMeta> {
    let raw = fs::read_to_string(dir.join("metadata.json")).ok()?;
    serde_json::from_str(&raw).ok()
}

fn dir_creation_rfc3339(dir: &Path) -> String {
    let created = fs::metadata(dir)
        .and_then(|m| m.created())
        .map(chrono::DateTime::<chrono::Local>::from)
        .unwrap_or_else(|_| chrono::Local::now());
    created.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, false)
}

fn display_date(raw: &str) -> String {
    util::format_backup_date_display(raw)
}

fn entry_from_dir(dir: &Path, is_original: bool, meta: BackupMeta, file_count: u64, total_size: u64) -> BackupEntry {
    let mut backup_date = meta.backup_date.clone();
    if util::parse_backup_date(&backup_date).is_none() {
        backup_date = dir_creation_rfc3339(dir);
    }
    let date_display = display_date(&backup_date);
    let display_name = if is_original {
        format!(
            "[ORIGINAL] {} v{} - {}",
            meta.client_name, meta.app_version, date_display
        )
    } else {
        format!(
            "{} v{} - {}",
            meta.client_name, meta.app_version, date_display
        )
    };
    let _ = (file_count, total_size);
    BackupEntry {
        path: dir.to_path_buf(),
        is_original,
        display_name,
    }
}

/// `Create-OriginalBackup` — the permanent first-time copy.
pub fn create_original_backup(
    voice_folder: &Path,
    client_name: &str,
    app_version: &str,
    rep: &dyn Reporter,
) -> Option<PathBuf> {
    initialize_backup_directory();
    let scn = util::sanitize_client_key(client_name);
    let bp = config::original_backup_root().join(&scn);
    if bp.is_dir() {
        rep.log("  Original backup already exists, skipping...", Level::Yellow);
        return Some(bp);
    }
    if !voice_folder.is_dir() {
        rep.log(
            &format!("  [!] Source voice folder does not exist: {}", voice_folder.display()),
            Level::Orange,
        );
        return None;
    }
    let (count, _) = dir_summary(voice_folder);
    if count == 0 {
        rep.log("  [!] Source voice folder is empty, cannot create backup", Level::Orange);
        return None;
    }
    let vbp = bp.join("voice_module");
    rep.log(
        "  Creating ORIGINAL backup (will never be deleted)...",
        Level::Magenta,
    );
    util::ensure_dir(&vbp);
    if let Err(e) = util::copy_dir_all(voice_folder, &vbp) {
        rep.log(&format!("[!] Original backup failed: {e}"), Level::Orange);
        util::log_error(&format!("Original backup failed: {e}"));
        let _ = fs::remove_dir_all(&bp);
        return None;
    }
    let (files, total_size) = match validate_backup(&bp) {
        Ok(v) => v,
        Err(reason) => {
            rep.log(&format!("  [!] Backup validation failed: {reason}"), Level::Orange);
            let _ = fs::remove_dir_all(&bp);
            return None;
        }
    };
    let meta = BackupMeta {
        client_name: client_name.to_string(),
        app_version: app_version.to_string(),
        backup_date: util::now_rfc3339(),
        voice_module_path: voice_folder.to_string_lossy().to_string(),
        is_original: true,
        description: Some(
            "Original Discord modules - preserved for reverting to mono audio".to_string(),
        ),
        file_count: files,
        total_size,
    };
    if let Ok(json) = serde_json::to_string_pretty(&meta) {
        let _ = fs::write(bp.join("metadata.json"), json);
    }
    rep.log(
        &format!(
            "[OK] Original backup created: {scn} ({files} files, {:.1} KB)",
            total_size as f64 / 1024.0
        ),
        Level::Magenta,
    );
    rep.log("     This backup will NEVER be deleted automatically", Level::Cyan);
    Some(bp)
}

/// `Create-VoiceBackup` — rotating per-fix backup, creates the original first.
pub fn create_voice_backup(
    voice_folder: &Path,
    client_name: &str,
    app_version: &str,
    rep: &dyn Reporter,
) -> Option<PathBuf> {
    initialize_backup_directory();
    if !test_original_backup_exists(client_name) {
        create_original_backup(voice_folder, client_name, app_version, rep);
    }
    if !voice_folder.is_dir() {
        rep.log(
            &format!("  [!] Source voice folder does not exist: {}", voice_folder.display()),
            Level::Orange,
        );
        return None;
    }
    let (count, _) = dir_summary(voice_folder);
    if count == 0 {
        rep.log("  [!] Source voice folder is empty, cannot create backup", Level::Orange);
        return None;
    }
    let ts = chrono::Local::now().format("%Y-%m-%d_%H%M%S").to_string();
    let scn = util::sanitize_client_key(client_name);
    let bn = format!("{scn}_{app_version}_{ts}");
    let bp = config::backup_root().join(&bn);
    let vbp = bp.join("voice_module");
    rep.log("  Backing up voice module...", Level::Cyan);
    util::ensure_dir(&vbp);
    if let Err(e) = util::copy_dir_all(voice_folder, &vbp) {
        rep.log(&format!("[!] Backup failed: {e}"), Level::Orange);
        util::log_error(&format!("Backup failed: {e}"));
        return None;
    }
    let (files, total_size) = match validate_backup(&bp) {
        Ok(v) => v,
        Err(reason) => {
            rep.log(&format!("  [!] Backup validation failed: {reason}"), Level::Orange);
            let _ = fs::remove_dir_all(&bp);
            return None;
        }
    };
    let meta = BackupMeta {
        client_name: client_name.to_string(),
        app_version: app_version.to_string(),
        backup_date: util::now_rfc3339(),
        voice_module_path: voice_folder.to_string_lossy().to_string(),
        is_original: false,
        description: None,
        file_count: files,
        total_size,
    };
    if let Ok(json) = serde_json::to_string_pretty(&meta) {
        let _ = fs::write(bp.join("metadata.json"), json);
    }
    rep.log(&format!("[OK] Backup created: {bn} ({files} files)"), Level::LimeGreen);
    Some(bp)
}

fn load_backups_from(root: &Path, is_original: bool, rep: &dyn Reporter, out: &mut Vec<BackupEntry>) {
    let Ok(rd) = fs::read_dir(root) else {
        return;
    };
    let mut dirs: Vec<PathBuf> = rd.flatten().filter(|e| e.path().is_dir()).map(|e| e.path()).collect();
    dirs.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    for dir in dirs {
        let name = dir.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        if !dir.join("metadata.json").is_file() {
            rep.log(
                &format!("  [!] Skipped invalid backup: {name} : Missing metadata.json"),
                Level::Orange,
            );
            continue;
        }
        let meta = match read_meta(&dir) {
            Some(m) => m,
            None => {
                rep.log(
                    &format!("  [!] Skipped invalid backup: {name} : Corrupted metadata.json"),
                    Level::Orange,
                );
                continue;
            }
        };
        if meta.client_name.is_empty() || meta.app_version.is_empty() {
            rep.log(
                &format!("  [!] Skipped invalid backup: {name} : Missing required metadata fields"),
                Level::Orange,
            );
            continue;
        }
        match validate_backup(&dir) {
            Ok((files, size)) => out.push(entry_from_dir(&dir, is_original, meta, files, size)),
            Err(reason) => {
                rep.log(
                    &format!("  [!] Skipped invalid backup: {name} : {reason}"),
                    Level::Orange,
                );
            }
        }
    }
}

/// `Get-AvailableBackups` — originals first, then rotating backups newest first.
pub fn get_available_backups(rep: &dyn Reporter) -> Vec<BackupEntry> {
    initialize_backup_directory();
    let mut out = Vec::new();
    load_backups_from(&config::original_backup_root(), true, rep, &mut out);
    load_backups_from(&config::backup_root(), false, rep, &mut out);
    out
}

/// `Restore-FromBackup`.
pub fn restore_from_backup(entry: &BackupEntry, target_voice: &Path, rep: &dyn Reporter) -> bool {
    if !entry.path.is_dir() {
        rep.log(
            &format!("[X] Backup folder no longer exists: {}", entry.path.display()),
            Level::Red,
        );
        return false;
    }
    let vbp = entry.path.join("voice_module");
    if !vbp.is_dir() {
        rep.log("[X] Backup is corrupted: voice_module folder not found", Level::Red);
        return false;
    }
    let (files, size) = match validate_backup(&entry.path) {
        Ok(v) => v,
        Err(reason) => {
            rep.log(&format!("[X] Backup is invalid: {reason}"), Level::Red);
            return false;
        }
    };
    if entry.is_original {
        rep.log(
            "  Restoring ORIGINAL voice module (reverting to mono)...",
            Level::Magenta,
        );
    } else {
        rep.log(
            &format!(
                "  Restoring voice module ({files} files, {:.1} KB)...",
                size as f64 / 1024.0
            ),
            Level::Cyan,
        );
    }
    if target_voice.is_dir() {
        util::clear_dir_contents(target_voice);
    } else {
        util::ensure_dir(target_voice);
    }
    if let Err(e) = util::copy_dir_all(&vbp, target_voice) {
        rep.log(&format!("[X] Restore failed: {e}"), Level::Red);
        util::log_error(&format!("Restore failed: {e}"));
        return false;
    }
    let (restored, _) = dir_summary(target_voice);
    if restored == 0 {
        rep.log("[X] Restore failed: no files were copied to target", Level::Red);
        return false;
    }
    rep.log(&format!("  [OK] Restored {restored} files to target"), Level::Cyan);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_rejects_missing_or_empty_backups() {
        let base = std::env::temp_dir().join(format!("stereo_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        assert!(validate_backup(&base).is_err());

        let voice = base.join("voice_module");
        fs::create_dir_all(&voice).unwrap();
        assert!(validate_backup(&base).is_err());

        fs::write(voice.join("discord_voice.node"), b"x").unwrap();
        assert_eq!(validate_backup(&base), Ok((1, 1)));

        fs::write(voice.join("discord_voice.node"), b"").unwrap();
        assert!(validate_backup(&base).is_err());

        let _ = fs::remove_dir_all(&base);
    }
}

/// `Remove-OldBackups` — keeps only the newest rotating backup per client.
pub fn remove_old_backups() {
    let root = config::backup_root();
    let Ok(rd) = fs::read_dir(&root) else {
        return;
    };
    let mut by_client: HashMap<String, Vec<(i64, PathBuf)>> = HashMap::new();
    for entry in rd.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(meta) = read_meta(&path) else {
            continue;
        };
        let mut date = meta.backup_date.clone();
        if util::parse_backup_date(&date).is_none() {
            date = dir_creation_rfc3339(&path);
        }
        let ts = util::parse_backup_date(&date)
            .map(|d| d.timestamp())
            .unwrap_or(0);
        by_client.entry(meta.client_name).or_default().push((ts, path));
    }
    for (_, mut builds) in by_client {
        builds.sort_by(|a, b| b.0.cmp(&a.0));
        for (_, path) in builds.into_iter().skip(1) {
            let _ = fs::remove_dir_all(path);
        }
    }
}
