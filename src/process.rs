//! Process discovery and shutdown. Stands in for Get-Process / Get-CimInstance
//! / taskkill in the original script.

use crate::config;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};

#[derive(Clone, Debug)]
pub struct ProcInfo {
    pub pid: u32,
    pub name: String,
    pub exe: Option<PathBuf>,
}

fn normalize(name: &str) -> String {
    let trimmed = name.trim();
    let lower = trimmed.to_ascii_lowercase();
    lower.strip_suffix(".exe").unwrap_or(&lower).to_string()
}

pub fn snapshot() -> Vec<ProcInfo> {
    let Ok(mut sys) = System::new_all() else {
        return Vec::new();
    };
    sys.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::everything(),
    );
    sys.processes()
        .iter()
        .map(|(pid, p)| ProcInfo {
            pid: pid.as_u32(),
            name: normalize(&p.name().to_string_lossy()),
            exe: p.exe().map(|e| e.to_path_buf()),
        })
        .collect()
}

/// True when one of `names` is running (case-insensitive, `.exe` optional).
pub fn any_running(names: &[&str]) -> bool {
    let wanted: Vec<String> = names.iter().map(|n| normalize(n)).collect();
    snapshot()
        .iter()
        .any(|p| wanted.iter().any(|w| w == &p.name))
}

/// `Get-PathFromProcess`: exe path -> parent (version folder) -> parent (client folder).
pub fn get_path_from_process(process_name: &str) -> Option<PathBuf> {
    let wanted = normalize(process_name);
    let procs = snapshot();
    let proc = procs.iter().find(|p| p.name == wanted)?;
    let exe = proc.exe.as_ref()?;
    let version_dir = exe.parent()?;
    Some(version_dir.parent()?.to_path_buf())
}

fn is_discord_update_exe(exe: &Path) -> bool {
    let s = exe.to_string_lossy().to_ascii_lowercase();
    ["\\discord", "\\lightcord", "\\vencord", "\\equicord", "\\bettervencord"]
        .iter()
        .any(|needle| s.contains(needle))
}

pub fn kill_pid(pid: u32) {
    // Same mechanism sysinfo uses on Windows: taskkill /F /PID.
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let _ = std::process::Command::new("taskkill.exe")
        .arg("/F")
        .arg("/PID")
        .arg(pid.to_string())
        .creation_flags(CREATE_NO_WINDOW)
        .output();
}

/// True when `exe` lives inside `dir` (case-insensitive, path-boundary aware).
fn exe_is_under(exe: &Path, dir: &Path) -> bool {
    let mut base = dir.to_string_lossy().to_ascii_lowercase();
    while base.ends_with('\\') || base.ends_with('/') {
        base.pop();
    }
    let exe = exe.to_string_lossy().to_ascii_lowercase();
    exe.starts_with(&base) && exe.as_bytes().get(base.len()) == Some(&b'\\')
}

/// Running processes whose executable sits under `dir` (Phoenix build dir).
pub fn processes_under(dir: &Path) -> Vec<ProcInfo> {
    snapshot()
        .into_iter()
        .filter(|p| p.exe.as_ref().is_some_and(|e| exe_is_under(e, dir)))
        .collect()
}

/// Terminates every process running from `dir` and waits up to 5 s for the
/// files to unlock. Returns true when none remain.
pub fn stop_processes_under(dir: &Path) -> bool {
    let kill_all = |procs: &[ProcInfo]| {
        for p in procs {
            kill_pid(p.pid);
        }
    };
    let procs = processes_under(dir);
    if procs.is_empty() {
        return true;
    }
    kill_all(&procs);
    std::thread::sleep(Duration::from_millis(250));
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let remaining = processes_under(dir);
        if remaining.is_empty() {
            return true;
        }
        if Instant::now() >= deadline {
            kill_all(&remaining);
            std::thread::sleep(Duration::from_millis(250));
            return processes_under(dir).is_empty();
        }
        kill_all(&remaining);
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Kills one pass over the matching processes. Returns true if anything was
/// still alive and got hit.
fn kill_pass(to_kill: &[String]) -> bool {
    let mut killed = false;
    for p in snapshot() {
        let is_client = to_kill.iter().any(|n| n == &p.name);
        let is_update = p.name == "update"
            && p.exe.as_ref().is_some_and(|e| is_discord_update_exe(e));
        if is_client || is_update {
            kill_pid(p.pid);
            killed = true;
        }
    }
    killed
}

/// Mirrors Stop-DiscordProcesses: hit matching clients and Discord-owned
/// Update.exe instances until they are gone or the 5 s deadline expires.
pub fn stop_discord_processes(process_names: &[&str]) -> bool {
    let mut to_kill: Vec<String> = Vec::new();
    for n in process_names {
        let norm = normalize(n);
        if config::MAIN_PROCESSES.iter().any(|m| normalize(m) == norm) && !to_kill.contains(&norm) {
            to_kill.push(norm);
        }
    }

    kill_pass(&to_kill);
    std::thread::sleep(Duration::from_millis(400));
    kill_pass(&to_kill);

    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let remaining: Vec<ProcInfo> = snapshot()
            .into_iter()
            .filter(|p| {
                to_kill.iter().any(|n| n == &p.name)
                    || (p.name == "update"
                        && p.exe.as_ref().is_some_and(|e| is_discord_update_exe(e)))
            })
            .collect();
        if remaining.is_empty() {
            return true;
        }
        kill_pass(&to_kill);
        std::thread::sleep(Duration::from_millis(200));
    }

    kill_pass(&to_kill);
    std::thread::sleep(Duration::from_millis(300));

    !snapshot().iter().any(|p| {
        to_kill.iter().any(|n| n == &p.name)
            || (p.name == "update" && p.exe.as_ref().is_some_and(|e| is_discord_update_exe(e)))
    })
}
