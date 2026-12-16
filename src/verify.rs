//! `Verify-StereoFix`: MD5 comparison of the installed voice module against
//! the original backup and the rotating backups.

use crate::config;
use crate::util;
use std::fs;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VerifyStatus {
    Fixed,
    NotFixed,
    Unknown,
    Error,
}

#[derive(Clone, Debug)]
pub struct VerifyResult {
    pub status: VerifyStatus,
    pub message: String,
    pub current_hash: Option<String>,
}

impl VerifyResult {
    fn err(message: impl Into<String>) -> Self {
        Self {
            status: VerifyStatus::Error,
            message: message.into(),
            current_hash: None,
        }
    }
}

fn first_node_file(dir: &Path) -> Option<std::path::PathBuf> {
    let rd = fs::read_dir(dir).ok()?;
    let mut hits: Vec<std::path::PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_file()
                && p.extension()
                    .map(|e| e.eq_ignore_ascii_case("node"))
                    .unwrap_or(false)
        })
        .collect();
    hits.sort();
    hits.into_iter().next()
}

pub fn verify_stereo_fix(voice_folder: &Path, client_name: &str) -> VerifyResult {
    if !voice_folder.is_dir() {
        return VerifyResult::err("Voice folder not found");
    }
    let has_files = fs::read_dir(voice_folder)
        .map(|mut rd| rd.next().is_some())
        .unwrap_or(false);
    if !has_files {
        return VerifyResult::err("Voice folder is empty");
    }
    let Some(node_file) = first_node_file(voice_folder) else {
        return VerifyResult::err("No .node file found in voice module");
    };
    let current_hash = match util::md5_file(&node_file) {
        Ok(h) => h,
        Err(e) => return VerifyResult::err(format!("Could not hash voice module: {e}")),
    };

    let scn = util::sanitize_client_key(client_name);
    let original_backup_path = config::original_backup_root().join(&scn);
    let original_exists = original_backup_path.is_dir();
    if original_exists {
        let orig_voice = original_backup_path.join("voice_module");
        if let Some(orig_node) = first_node_file(&orig_voice) {
            if let Ok(orig_hash) = util::md5_file(&orig_node) {
                if current_hash == orig_hash {
                    return VerifyResult {
                        status: VerifyStatus::NotFixed,
                        message: "Original mono modules detected".to_string(),
                        current_hash: Some(current_hash),
                    };
                }
            }
        }
    }

    let prefix = format!("{scn}_");
    let mut backup_dirs: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(rd) = fs::read_dir(config::backup_root()) {
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with(&prefix) && entry.path().is_dir() {
                backup_dirs.push(entry.path());
            }
        }
    }
    backup_dirs.sort_by(|a, b| b.file_name().cmp(&a.file_name()));

    let mut has_client_backup_hashes = false;
    for backup in &backup_dirs {
        let voice = backup.join("voice_module");
        if let Some(node) = first_node_file(&voice) {
            has_client_backup_hashes = true;
            if let Ok(backup_hash) = util::md5_file(&node) {
                if current_hash == backup_hash {
                    return VerifyResult {
                        status: VerifyStatus::NotFixed,
                        message: "Current voice module matches a saved mono backup".to_string(),
                        current_hash: Some(current_hash),
                    };
                }
            }
        }
    }

    if has_client_backup_hashes && original_exists {
        return VerifyResult {
            status: VerifyStatus::Fixed,
            message: "Stereo fix is applied".to_string(),
            current_hash: Some(current_hash),
        };
    }
    if original_exists {
        return VerifyResult {
            status: VerifyStatus::Fixed,
            message: "Stereo fix appears to be applied (differs from original)".to_string(),
            current_hash: Some(current_hash),
        };
    }
    VerifyResult {
        status: VerifyStatus::Unknown,
        message: "No original backup to compare - run fix first to create baseline".to_string(),
        current_hash: Some(current_hash),
    }
}
