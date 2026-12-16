//! Stereo Installer 906 — Rust Edition.
//! Stereo audio installer for Discord, made by 906.
//!
//! Usage: stereo-installer-906.exe [-Silent] [-CheckOnly] [-FixClient <name>] [-Help]
//!        (no flags -> GUI)

mod backup;
mod clients;
mod config;
mod download;
mod fix;
mod gui;
mod phoenix;
mod process;
mod state;
mod util;
mod verify;

use util::{Level, Reporter};

/// stdout reporter for -Silent / -CheckOnly. Mirrors Add-Status with a null
/// StatusBox: prints when running unattended, and always feeds debug.log.
struct ConsoleReporter;

impl Reporter for ConsoleReporter {
    fn log(&self, message: &str, level: Level) {
        let _ = level;
        util::write_log(message, "INFO");
        println!("{message}");
    }

    fn confirm(&self, _title: &str, _message: &str) -> bool {
        true
    }
}

fn print_help() {
    println!("Stereo Installer 906 — Rust Edition — Made by 906");
    println!("Usage: stereo-installer-906.exe [-Silent] [-CheckOnly] [-FixClient <name>] [-Help]");
    println!();
    println!("  -Silent              Auto-fix all clients without GUI (legacy + Phoenix)");
    println!("  -CheckOnly           Check if Discord has updated since the last fix");
    println!("  -FixClient <name>    Only fix clients whose name contains <name>");
    println!("  -PatchPhoenix        Patch every Phoenix (Rust) Discord build and exit");
    println!("  -RestorePhoenix      Restore every Phoenix build from its .stock.bak and exit");
    println!("  -Help                Show this help");
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut silent = false;
    let mut check_only = false;
    let mut help = false;
    let mut patch_phoenix = false;
    let mut restore_phoenix = false;
    let mut fix_client: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        let arg = args[i].clone();
        let lower = arg.to_ascii_lowercase();
        match lower.as_str() {
            "-silent" | "--silent" | "/silent" => silent = true,
            "-checkonly" | "--check-only" | "/checkonly" => check_only = true,
            "-patchphoenix" | "--patch-phoenix" => patch_phoenix = true,
            "-restorephoenix" | "--restore-phoenix" => restore_phoenix = true,
            "-help" | "--help" | "-h" | "/?" => help = true,
            "-fixclient" | "--fix-client" => {
                if i + 1 < args.len() {
                    fix_client = Some(args[i + 1].clone());
                    i += 1;
                }
            }
            _ if lower.starts_with("--fix-client=") => {
                fix_client = Some(arg["--fix-client=".len()..].to_string());
            }
            _ if lower.starts_with("-fixclient:") => {
                fix_client = Some(arg["-fixclient:".len()..].to_string());
            }
            _ => {}
        }
        i += 1;
    }

    if help {
        print_help();
        return;
    }

    let rep = ConsoleReporter;

    if patch_phoenix {
        let settings = state::load_settings();
        let code = match fix::run_phoenix_patch(&settings, &rep) {
            Ok(()) => 0,
            Err(e) => {
                rep.log(&format!("[X] {e}"), Level::Red);
                1
            }
        };
        std::process::exit(code);
    }

    if restore_phoenix {
        let code = match fix::run_phoenix_restore(&rep) {
            Ok(()) => 0,
            Err(e) => {
                rep.log(&format!("[X] {e}"), Level::Red);
                1
            }
        };
        std::process::exit(code);
    }

    if check_only {
        let code = fix::run_check_only(&rep);
        std::process::exit(code);
    }

    if silent {
        let settings = state::load_settings();
        let code = fix::run_silent(&settings, fix_client.as_deref(), &rep);
        std::process::exit(code);
    }

    if let Some(filter) = fix_client {
        // Original script only honours -FixClient inside silent mode; behave the same
        // by launching the GUI when no -Silent flag was given.
        let _ = filter;
    }

    if let Err(e) = gui::run_gui() {
        eprintln!("Stereo Installer 906 failed to start: {e}");
        std::process::exit(1);
    }
}
