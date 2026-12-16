//! Shared helpers: status reporting, logging, filesystem utilities.

use crate::config;
use std::fs;
use std::io::Write;
use std::path::Path;

/// Named colours used by Add-Status in the original script.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Level {
    White,
    Red,
    Yellow,
    LimeGreen,
    Cyan,
    Orange,
    Magenta,
    Blue,
}

/// Everything the fix engine needs to talk to a front-end. The GUI ships
/// messages over a channel; the CLI prints to stdout.
pub trait Reporter: Sync {
    fn log(&self, message: &str, level: Level);
    fn progress(&self, _pct: u8) {}
    /// Blocking yes/no. Default is "yes" so unattended flows never stall.
    fn confirm(&self, _title: &str, _message: &str) -> bool {
        true
    }
    fn info(&self, _title: &str, _message: &str) {}
}

/// Writes every status line to %APPDATA%\StereoInstaller\debug.log.
pub fn write_log(message: &str, level: &str) {
    let path = config::log_file();
    if let Some(parent) = path.parent() {
        ensure_dir(parent);
    }
    let ts = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(&path) {
        let _ = writeln!(f, "{ts} [{level}] {message}");
    }
}

pub fn log_info(message: &str) {
    write_log(message, "INFO");
}

pub fn log_warn(message: &str) {
    write_log(message, "WARN");
}

pub fn log_error(message: &str) {
    write_log(message, "ERROR");
}

pub fn ensure_dir(p: &Path) {
    let _ = fs::create_dir_all(p);
}

/// Recursive copy of every file under `src` into `dst`, creating directories.
pub fn copy_dir_all(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ty = entry.file_type()?;
        let to = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_all(&entry.path(), &to)?;
        } else {
            fs::copy(entry.path(), &to)?;
        }
    }
    Ok(())
}

/// Deletes every child of `dir` but keeps `dir` itself.
pub fn clear_dir_contents(dir: &Path) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let _ = fs::remove_dir_all(&path);
        } else {
            let _ = fs::remove_file(&path);
        }
    }
}

/// `Get-SanitizedClientKey`: whitespace runs to `_`, `[` `]` removed, `-` to `_`.
pub fn sanitize_client_key(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut prev_ws = false;
    for ch in name.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push('_');
            }
            prev_ws = true;
            continue;
        }
        prev_ws = false;
        match ch {
            '[' | ']' => {}
            '-' => out.push('_'),
            c => out.push(c),
        }
    }
    out
}

/// Same as above but keeping `-` so it can be used in a file name.
pub fn sanitize_file_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut prev_ws = false;
    for ch in name.chars() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push('_');
            }
            prev_ws = true;
            continue;
        }
        prev_ws = false;
        match ch {
            '[' | ']' => {}
            '-' => out.push('_'),
            c => out.push(c),
        }
    }
    out
}

pub fn now_rfc3339() -> String {
    chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::AutoSi, false)
}

/// Parses the date shapes found in metadata.json / state.json.
pub fn parse_backup_date(s: &str) -> Option<chrono::DateTime<chrono::FixedOffset>> {
    if s.trim().is_empty() {
        return None;
    }
    if let Ok(d) = chrono::DateTime::parse_from_rfc3339(s) {
        return Some(d);
    }
    let formats = [
        "%Y-%m-%dT%H:%M:%S%.f%:z",
        "%Y-%m-%dT%H:%M:%S%.f%z",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S",
    ];
    for fmt in formats {
        if let Ok(d) = chrono::NaiveDateTime::parse_from_str(s, fmt) {
            let utc = d.and_utc();
            return chrono::DateTime::parse_from_rfc3339(&utc.to_rfc3339()).ok();
        }
    }
    None
}

pub fn format_backup_date_display(s: &str) -> String {
    match parse_backup_date(s) {
        Some(d) => d.format("%b %d, %Y %H:%M").to_string(),
        None => "unknown".to_string(),
    }
}

/// Uppercase hex MD5 of a file, same shape as Get-FileHash -Algorithm MD5.
pub fn md5_file(path: &Path) -> std::io::Result<String> {
    use md5::{Digest, Md5};
    let data = fs::read(path)?;
    let mut hasher = Md5::new();
    hasher.update(&data);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(32);
    for b in digest.iter() {
        out.push_str(&format!("{b:02X}"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_matches_powershell_replace_chain() {
        assert_eq!(
            sanitize_client_key("Discord - Stable         [Official]"),
            "Discord___Stable_Official"
        );
        assert_eq!(
            sanitize_client_key("Discord - Canary         [Official]"),
            "Discord___Canary_Official"
        );
        assert_eq!(sanitize_client_key("Lightcord                [Mod]"), "Lightcord_Mod");
    }

    #[test]
    fn backup_date_parses_round_trip() {
        let raw = "2026-12-16T10:11:12.1234567+01:00";
        assert!(parse_backup_date(raw).is_some());
        assert!(parse_backup_date("2026-12-16 10:11:12").is_some());
        assert!(parse_backup_date("").is_none());
        assert!(parse_backup_date("not a date").is_none());
    }
}
