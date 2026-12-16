//! HTTP downloads: GitHub contents listing for the voice backup repo and
//! plain file fetches. Mirrors Download-VoiceBackupFiles.

use crate::config;
use crate::util::{self, Level, Reporter};
use serde::Deserialize;
use std::fs;
use std::path::Path;
use std::time::Duration;

#[derive(Deserialize)]
struct GhEntry {
    name: String,
    #[serde(rename = "type")]
    kind: String,
    download_url: Option<String>,
}

fn client(timeout_secs: u64) -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .user_agent(format!("StereoInstaller906/{}", config::APP_VERSION))
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(timeout_secs))
        .build()
        .map_err(|e| e.to_string())
}

/// Streams a URL straight into `dest`. Fails if the body is empty.
pub fn download_to(url: &str, dest: &Path, timeout_secs: u64) -> Result<u64, String> {
    let cl = client(timeout_secs)?;
    let mut resp = cl.get(url).send().map_err(|e| e.to_string())?;
    let status = resp.status();
    if status.as_u16() == 403 {
        return Err("GitHub API Rate Limit exceeded. Please try again later.".to_string());
    }
    if !status.is_success() {
        return Err(format!("HTTP {}", status.as_u16()));
    }
    if let Some(parent) = dest.parent() {
        util::ensure_dir(parent);
    }
    let mut file = fs::File::create(dest).map_err(|e| e.to_string())?;
    let written = std::io::copy(&mut resp, &mut file).map_err(|e| e.to_string())?;
    if written == 0 {
        return Err("Downloaded file is empty".to_string());
    }
    Ok(written)
}

fn fetch_text(url: &str, timeout_secs: u64) -> Result<String, String> {
    let cl = client(timeout_secs)?;
    let resp = cl.get(url).send().map_err(|e| e.to_string())?;
    let status = resp.status();
    if status.as_u16() == 403 {
        return Err("GitHub API Rate Limit exceeded. Please try again later.".to_string());
    }
    if !status.is_success() {
        return Err(format!("HTTP {}", status.as_u16()));
    }
    resp.text().map_err(|e| e.to_string())
}

/// `Download-VoiceBackupFiles`: pulls every file listed in the voice-backup
/// repo folder into `destination`, with three attempts.
pub fn download_voice_backup_files(destination: &Path, rep: &dyn Reporter) -> bool {
    let max_retries = 3;
    let retry_delay = Duration::from_secs(2);
    for attempt in 1..=max_retries {
        util::ensure_dir(destination);
        if attempt > 1 {
            rep.log(
                &format!("  Retry attempt {attempt} of {max_retries}..."),
                Level::Yellow,
            );
            std::thread::sleep(retry_delay);
        }
        rep.log("  Fetching file list from GitHub...", Level::Cyan);

        let listing = match fetch_text(config::VOICE_BACKUP_API, 30) {
            Ok(text) => text,
            Err(e) => {
                if attempt < max_retries {
                    rep.log(
                        &format!("  [!] Attempt {attempt} failed: {e} - retrying..."),
                        Level::Orange,
                    );
                    util::write_log(&format!("Download attempt {attempt} failed: {e}"), "WARN");
                    continue;
                }
                rep.log(
                    &format!("  [X] Failed to download files after {max_retries} attempts: {e}"),
                    Level::Red,
                );
                util::write_log(&format!("Download failed after {max_retries} attempts: {e}"), "ERROR");
                return false;
            }
        };

        let entries: Vec<GhEntry> = match serde_json::from_str(&listing) {
            Ok(v) => v,
            Err(e) => {
                let msg = format!("GitHub repository response is invalid: {e}");
                if attempt < max_retries {
                    rep.log(
                        &format!("  [!] Attempt {attempt} failed: {msg} - retrying..."),
                        Level::Orange,
                    );
                    continue;
                }
                rep.log(&format!("  [X] Failed to download files after {max_retries} attempts: {msg}"), Level::Red);
                return false;
            }
        };
        if entries.is_empty() {
            rep.log("  [X] GitHub repository response is empty.", Level::Red);
            return false;
        }

        let mut ok_count = 0usize;
        let mut failed: Vec<String> = Vec::new();
        for entry in entries.iter().filter(|e| e.kind == "file") {
            let Some(url) = entry.download_url.as_deref() else {
                continue;
            };
            let fp = destination.join(&entry.name);
            rep.log(&format!("  Downloading: {}", entry.name), Level::Cyan);
            match download_to(url, &fp, 30) {
                Ok(size) => {
                    let lower = entry.name.to_ascii_lowercase();
                    if (lower.ends_with(".node") || lower.ends_with(".dll")) && size < 1024 {
                        rep.log(
                            &format!(
                                "  [!] Warning: {} seems too small ({} bytes)",
                                entry.name, size
                            ),
                            Level::Orange,
                        );
                    }
                    ok_count += 1;
                }
                Err(e) => {
                    rep.log(
                        &format!("  [!] Failed to download {}: {e}", entry.name),
                        Level::Orange,
                    );
                    failed.push(entry.name.clone());
                }
            }
        }
        if ok_count == 0 {
            rep.log("  [X] No valid files were downloaded.", Level::Red);
            if attempt < max_retries {
                continue;
            }
            return false;
        }
        if !failed.is_empty() {
            rep.log(
                &format!("  [!] Warning: {} file(s) failed to download", failed.len()),
                Level::Orange,
            );
        }
        rep.log(&format!("  Downloaded {ok_count} voice backup files"), Level::Cyan);
        return true;
    }
    false
}
