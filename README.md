# 🎧 Stereo Installer 906 — Rust Edition

**One-click stereo audio restoration for Discord. Native Windows binary, written in Rust, made by 906.**

[![Version](https://img.shields.io/badge/Version-1.1.0-10B981?style=flat-square)](https://github.com/906exe/Discord-Stereo-Installer-906/releases/latest)
[![Platform](https://img.shields.io/badge/Platform-Windows-0078D6?style=flat-square)](#)
[![Language](https://img.shields.io/badge/Language-Rust%202024-DEA584?style=flat-square)](https://www.rust-lang.org/)
[![GUI](https://img.shields.io/badge/GUI-egui%200.38-22D3EE?style=flat-square)](https://github.com/emilk/egui)

---

## 🦀 What is this?

Stereo Installer 906 is a native **Rust** reimplementation of the Discord stereo voice-module installer. No PowerShell script, no interpreter, no runtime to install — one self-contained Windows executable with a dark egui GUI and a command-line mode.

- Written in **Rust (edition 2024)**, compiled as a single `.exe`
- Rebuilt interface: graphite-night palette, emerald/cyan accents, 906 branding
- Same core workflow: download voice modules → back up → patch → verify → rollback
- **Phoenix (Rust) Discord support**: patches `phoenix-2.0.*\discord_media_core.dll` directly (signature scan + Opus encoder hook in a `.text` code cave, `.stock.bak` backup, set bitrate up to 510 kbps, optional Raw audio)
- Voice module data and EQ APO `settings.json` are fetched from the `ProdHallow/voice-backup` data repository

---

## 🚀 Quick Install

**Option 1: One-Line Command** *(Recommended)*

Press `Win + R`, paste this, and hit Enter:

```
powershell -NoProfile -ExecutionPolicy Bypass -Command "iwr https://raw.githubusercontent.com/906exe/Discord-Stereo-Installer-906/main/install.ps1 -OutFile $env:TEMP\s906.ps1 -UseBasicParsing; & $env:TEMP\s906.ps1"
```

**Option 2: Download**

Download [Stereo Installer 906.bat](https://github.com/906exe/Discord-Stereo-Installer-906/releases/latest) and double-click to run.

**Option 3: Build from source (Rust)**

```powershell
git clone https://github.com/906exe/Discord-Stereo-Installer-906.git
cd Discord-Stereo-Installer-906
cargo build --release
.\target\release\stereo-installer-906.exe
```

*Requires Rust 1.85+ (edition 2024). On Windows GNU toolchain, make sure `gcc` (MinGW-w64) is on `PATH`.*

**Option 4: Command Line (Advanced)**

```
stereo-installer-906.exe -Silent
stereo-installer-906.exe -CheckOnly
stereo-installer-906.exe -Silent -FixClient "Stable"
stereo-installer-906.exe -PatchPhoenix
stereo-installer-906.exe -RestorePhoenix
stereo-installer-906.exe -Help
```

---

## 💬 Supported Clients

| Official | Modded |
| --- | --- |
| Discord Stable | Vencord |
| Discord PTB | BetterDiscord |
| Discord Canary | BetterVencord |
| Discord Development | Equicord |
|  | Lightcord |

---

## ✨ Features

- 📂 **Any Drive Support** — Finds Discord on C:, D:, E:, etc. automatically
- 🛡️ **No Admin Needed** — Runs safely in user space
- 💾 **Safe Backups** — Backs up your voice module before patching
- 🔒 **Original Preservation** — First-time backups are kept forever for easy mono revert
- 🔄 **Auto-Updates** — Detects Discord updates and alerts you
- 🔍 **Auto-Detect Updates** — Scans all clients for version changes on startup
- ⚡ **Smart Auto-Fix** — Only re-fixes updated clients when auto-fix is enabled
- ✅ **Verify Fix** — Confirm stereo fix status with MD5 hash comparison
- 🎯 **Fix All** — Patch every installed client in one click
- 🧠 **Smart Detection** — Avoids double-patching shared folders
- ▶️ **Auto-Launch** — Starts Discord after patching
- 👁️ **High DPI Ready** — Scales correctly on 4K/1440p monitors
- 🎛️ **EQ APO Fix** — One-click solution for EQ APO compatibility (fixes ALL clients)
- 🔧 **Auto-Repair** — Automatically reinstalls corrupted Discord installations
- 🦀 **Phoenix (Rust) Client** — Patches the new Discord `phoenix-2.0.*` voice engine (`discord_media_core.dll`), with bitrate control (64–510 kbps), Raw audio toggle, stock backup and one-click restore
- 🦀 **Pure Rust** — Single native executable, no PowerShell required

---

## 🎛️ Buttons & Options

| Control | What it does |
| --- | --- |
| **Start Fix** | Patch the selected client |
| **Fix All** | Patch every detected client |
| **Rollback** | Restore a saved voice-module backup (original or rotating) |
| **Backups** | Open `%APPDATA%\StereoInstaller906` in Explorer |
| **Check** | Compare installed Discord version with the last fixed version |
| **Verify Fix** | MD5-compare the active voice module against original/backups |
| **Apply EQ APO Fix Only** | Replace Discord's `settings.json` with the EQ APO-compatible one |
| **Patch Phoenix** | Patch every `phoenix-2.0.*\discord_media_core.dll` with the selected bitrate / Raw audio setting (also done automatically by Start Fix and Fix All) |
| **Restore Phoenix** | Restore `discord_media_core.dll` from its `.stock.bak` and delete the backup |
| **Save Installer** | Copy the running exe to `%APPDATA%\StereoInstaller906\stereo-installer-906.exe` |

**GUI options:** check for installer updates, auto-apply updates, create startup shortcut, run silently on startup, auto-fix when Discord updates, auto-start Discord after fixing, fix EQ APO. Phoenix panel: bitrate (64–510 kbps, default 448), Raw audio (disables AEC/NS/AGC/Krisp — use headphones), target status (`not patched` / `patched · 448 kbps + raw audio` / `modified`).

---

## 📂 File Locations

| Path | Contents |
| --- | --- |
| `%APPDATA%\StereoInstaller906\` | App data root (settings, state, log) |
| `%APPDATA%\StereoInstaller906\settings.json` | Saved GUI options |
| `%APPDATA%\StereoInstaller906\state.json` | Last fixed version per client |
| `%APPDATA%\StereoInstaller906\debug.log` | Run log |
| `%APPDATA%\StereoInstaller906\original_discord_modules\` | Permanent original backups (never auto-deleted) |
| `%APPDATA%\StereoInstaller906\backups\` | Rotating per-fix backups (newest kept per client) |
| `%APPDATA%\StereoInstaller906\settings_backups\` | EQ APO `settings.json` backups (last 5 kept) |
| `%LOCALAPPDATA%\StereoInstaller906\stereo-installer-906.exe` | Installer copy placed by the one-line bootstrap |

---

## 📋 Changelog

### v1.1.0 — Phoenix (Rust) Discord support
- Added native `phoenix-2.0.*\discord_media_core.dll` patcher (PE64 parser, 17 signature sites + variants, Opus encoder hook blob in a `.text` code cave, layout checks, bitrate 64–510 kbps, Raw audio)
- Backup/restore via `discord_media_core.dll.stock.bak`, atomic swap and marker detection (`YVQ+FY5\x01` + bitrate + raw flag)
- Start Fix / Fix All / Silent / CheckOnly now handle Phoenix builds alongside the legacy Electron `discord_voice.node` path
- GUI: Phoenix panel with per-build state, bitrate, Raw audio toggle, **Patch Phoenix** and **Restore Phoenix** buttons
- `-FixClient` accepts channel names (`Stable`, `PTB`, `Canary`, `Development`, `Phoenix`)

### v1.0.0 — Rust Edition (by 906)
- Complete Rust port of the installer workflow: Start Fix, Fix All, Verify, Check, Rollback, EQ APO, Auto-Repair
- New native GUI built with `eframe`/`egui` 0.38 — graphite-night theme, emerald/cyan accents, 906 branding
- CLI modes: `-Silent`, `-CheckOnly`, `-FixClient <name>`, `-Help`
- Phoenix CLI: `-PatchPhoenix`, `-RestorePhoenix`
- Background worker thread with channel-based logging, progress bar and modal confirmations
- Native backup validation, MD5 verification and rotating/permanent backup stores
- One-line PowerShell bootstrap and `.bat` launcher for quick install

---

## 📦 Source Code

This repository: [906exe/Discord-Stereo-Installer-906](https://github.com/906exe/Discord-Stereo-Installer-906)

Voice module data source: [ProdHallow/voice-backup](https://github.com/ProdHallow/voice-backup)

---

## 👥 Credits

Made by **906** — Rust Edition

Voice module files and EQ APO settings are served from the public `ProdHallow/voice-backup` repository.

---

> **Note:** This tool modifies Discord's voice module files. Use at your own risk. Not affiliated with Discord Inc.
