//! Phoenix (Rust) Discord stereo patcher.
//!
//! New Discord builds ship `phoenix-2.0.*` folders with the voice engine
//! compiled into `discord_media_core.dll` instead of the legacy Electron
//! `app-1.0.*/modules/discord_voice-1/discord_voice.node`. This module ports
//! the `w8fyz/phoenix-stereo` engine (17 signature sites, Opus encoder hook
//! blob in a `.text` code cave, layout checks) and installer semantics
//! (`.stock.bak` backup, `.new`/`.old` swap, restore, marker detection).

use crate::clients;
use crate::config;
use crate::process;
use crate::state::{self, Settings};
use crate::util::{self, Level, Reporter};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const DLL_NAME: &str = "discord_media_core.dll";
pub const DEFAULT_BITRATE: u32 = 448_000;
pub const MIN_BITRATE: u32 = 64_000;
pub const MAX_BITRATE: u32 = 510_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EngineOptions {
    pub bitrate: u32,
    pub raw: bool,
}

impl Default for EngineOptions {
    fn default() -> Self {
        Self {
            bitrate: DEFAULT_BITRATE,
            raw: true,
        }
    }
}

impl EngineOptions {
    pub fn normalized(mut self) -> Self {
        self.bitrate = self.bitrate.clamp(MIN_BITRATE, MAX_BITRATE);
        self
    }
}

pub fn options_from_settings(settings: &Settings) -> EngineOptions {
    EngineOptions {
        bitrate: settings.phoenix_bitrate.clamp(MIN_BITRATE, MAX_BITRATE),
        raw: settings.phoenix_raw,
    }
    .normalized()
}

pub struct Channel {
    pub dir: &'static str,
    pub name: &'static str,
    /// Index in `clients::client_defs()` for the same channel.
    pub client_index: usize,
    pub exe: &'static str,
}

pub const CHANNELS: [Channel; 4] = [
    Channel { dir: "Discord", name: "Stable", client_index: 0, exe: "Discord.exe" },
    Channel { dir: "DiscordPTB", name: "PTB", client_index: 2, exe: "DiscordPTB.exe" },
    Channel { dir: "DiscordCanary", name: "Canary", client_index: 1, exe: "DiscordCanary.exe" },
    Channel {
        dir: "DiscordDevelopment",
        name: "Development",
        client_index: 3,
        exe: "DiscordDevelopment.exe",
    },
];

pub fn channel_for_client_index(client_index: usize) -> Option<usize> {
    CHANNELS.iter().position(|c| c.client_index == client_index)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TargetState {
    Stock,
    Patched(EngineOptions),
    Modified,
    Unreadable,
}

#[derive(Clone, Debug)]
pub struct PhoenixTarget {
    pub channel: usize,
    pub channel_name: &'static str,
    pub client_index: usize,
    pub exe: &'static str,
    pub dir: PathBuf,
    pub version: String,
    pub dll_path: PathBuf,
    pub state: TargetState,
}

impl PhoenixTarget {
    pub fn label(&self) -> String {
        format!("{} phoenix-{}", self.channel_name, self.version)
    }

    pub fn state_key(&self) -> String {
        format!("{} Phoenix", self.channel_name)
    }
}

pub fn scan_targets() -> Vec<PhoenixTarget> {
    let mut out = Vec::new();
    let local = config::local_appdata();
    for (ch_idx, ch) in CHANNELS.iter().enumerate() {
        let root = local.join(ch.dir);
        let Ok(rd) = fs::read_dir(&root) else {
            continue;
        };
        let mut dirs: Vec<(String, PathBuf)> = rd
            .flatten()
            .filter_map(|entry| {
                let name = entry.file_name().to_string_lossy().to_string();
                let rest = name.strip_prefix("phoenix-")?;
                if !entry.path().is_dir() {
                    return None;
                }
                Some((rest.to_string(), entry.path()))
            })
            .collect();
        dirs.sort_by(|a, b| compare_versions(&a.0, &b.0));
        for (version, dir) in dirs {
            let dll_path = dir.join(DLL_NAME);
            if !dll_path.is_file() {
                continue;
            }
            let st = read_state(&dll_path, &dir);
            out.push(PhoenixTarget {
                channel: ch_idx,
                channel_name: ch.name,
                client_index: ch.client_index,
                exe: ch.exe,
                dir,
                version,
                dll_path,
                state: st,
            });
        }
    }
    out
}

fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    let parse = |s: &str| -> Vec<u32> {
        s.split('.').map(|p| p.parse::<u32>().unwrap_or(0)).collect()
    };
    parse(a).cmp(&parse(b))
}

fn read_state(dll_path: &Path, dir: &Path) -> TargetState {
    let Ok(data) = fs::read(dll_path) else {
        return TargetState::Unreadable;
    };
    if let Some(opt) = engine_marker(&data) {
        return TargetState::Patched(opt);
    }
    if dir.join(format!("{DLL_NAME}.stock.bak")).is_file() {
        TargetState::Modified
    } else {
        TargetState::Stock
    }
}

pub fn state_text(t: &PhoenixTarget) -> String {
    match t.state {
        TargetState::Stock => "not patched".to_string(),
        TargetState::Patched(o) => format!(
            "patched · {} kbps{}",
            o.bitrate / 1000,
            if o.raw { " + raw audio" } else { "" }
        ),
        TargetState::Modified => "modified (backup present)".to_string(),
        TargetState::Unreadable => "unreadable".to_string(),
    }
}

/// True when a saved fix exists for this Phoenix channel with a different
/// version than the currently installed `phoenix-*` folder (Discord updated).
pub fn was_updated(t: &PhoenixTarget) -> Option<(String, String)> {
    let entry = state::get_last_fix(&t.state_key())?;
    let old = entry.last_fixed_version?;
    if !old.is_empty() && old != t.version {
        Some((old, t.version.clone()))
    } else {
        None
    }
}

/// Filters targets for `-FixClient`/silent filter. Matches the channel name,
/// its legacy client table entry, or the word "phoenix".
pub fn filter_by_client_name(targets: Vec<PhoenixTarget>, needle: &str) -> Vec<PhoenixTarget> {
    let needle = needle.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return targets;
    }
    let defs = clients::client_defs();
    targets
        .into_iter()
        .filter(|t| {
            if t.channel_name.to_ascii_lowercase().contains(&needle) {
                return true;
            }
            if "phoenix".contains(&needle) {
                return true;
            }
            defs.iter()
                .find(|d| d.index == t.client_index)
                .map(|d| d.name.to_ascii_lowercase().contains(&needle))
                .unwrap_or(false)
        })
        .collect()
}

// --------------------------------------------------------------------------
// Engine (ported from w8fyz/phoenix-stereo engine.c)
// --------------------------------------------------------------------------

const MAGIC: [u8; 8] = [b'Y', b'V', b'Q', b'+', b'F', b'Y', b'5', 0x01];
const MAGIC_OFFSET_FROM_HOOK: usize = 0;

const HOOK: &[u8] = &[
    0x83, 0x79, 0x74, 0x02, 0x0f, 0x85, 0xa4, 0x00, 0x00, 0x00, 0x81, 0xb9, 0x94, 0x00, 0x00,
    0x00, 0x80, 0xbb, 0x00, 0x00, 0x0f, 0x85, 0x94, 0x00, 0x00, 0x00, 0x81, 0xfa, 0xa2, 0x0f,
    0x00, 0x00, 0x74, 0x35, 0x81, 0xfa, 0xaa, 0x0f, 0x00, 0x00, 0x74, 0x25, 0x81, 0xfa, 0xa6,
    0x0f, 0x00, 0x00, 0x74, 0x18, 0x81, 0xfa, 0xac, 0x0f, 0x00, 0x00, 0x74, 0x10, 0x81, 0xfa,
    0xae, 0x0f, 0x00, 0x00, 0x74, 0x08, 0x81, 0xfa, 0xb0, 0x0f, 0x00, 0x00, 0x75, 0x64, 0x45,
    0x31, 0xc0, 0xeb, 0x5f, 0x41, 0xb8, 0x0a, 0x00, 0x00, 0x00, 0xeb, 0x57, 0xc7, 0x81, 0x98,
    0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xc7, 0x41, 0x40, 0x01, 0x00, 0x00, 0x00, 0xc7,
    0x41, 0x7c, 0x02, 0x00, 0x00, 0x00, 0xc7, 0x81, 0x80, 0x00, 0x00, 0x00, 0xba, 0x0b, 0x00,
    0x00, 0xc7, 0x81, 0x84, 0x00, 0x00, 0x00, 0x51, 0x04, 0x00, 0x00, 0xc7, 0x81, 0x88, 0x00,
    0x00, 0x00, 0x51, 0x04, 0x00, 0x00, 0xc7, 0x41, 0x14, 0x80, 0x3e, 0x00, 0x00, 0xc7, 0x81,
    0x8c, 0x00, 0x00, 0x00, 0xea, 0x03, 0x00, 0x00, 0xc7, 0x81, 0x98, 0x37, 0x00, 0x00, 0xea,
    0x03, 0x00, 0x00, 0x41, 0xb8, 0x44, 0x33, 0x22, 0x11, 0x89, 0x54, 0x24, 0x10, 0x4c, 0x89,
    0x44, 0x24, 0x18, 0xe9, 0x00, 0x00, 0x00, 0x00,
];
/// Offset of the bitrate imm32 inside HOOK (also used for the marker copy).
const HOOK_BITRATE: usize = HOOK.len() - 18;
/// Offset of the rel32 jump back into the patched encoder prologue.
const HOOK_JUMP: usize = HOOK.len() - 4;
const HOOK_RESUME: usize = 9;
const BLOB_SIZE: usize = HOOK.len() + MAGIC.len() + 5;

/// Marker layout: MAGIC at cave+hook_len, bitrate u32 at +8, raw u8 at +12.
const MARKER_DATA_OFFSET: usize = HOOK.len() + MAGIC.len();

const S_OPUS_CTL: usize = 0;
const S_CTOR_DTX: usize = 1;
const S_LIVE_DTX: usize = 2;
const S_FACTORY: usize = 3;
const S_MIC: usize = 4;
const S_DSP_CH: usize = 5;
const S_SRC_CH: usize = 6;
const S_CFG_EXPL: usize = 7;
const S_CFG_A: usize = 8;
const S_CFG_A2: usize = 9;
const S_CELT_COMB: usize = 10;
const S_CELT_CLIP: usize = 11;
const S_PRE_ECHO: usize = 12;
const S_KRISP_SIDE: usize = 13;
const S_CFG_B: usize = 14;
const S_CFG_AGC2: usize = 15;
const S_KRISP_NC: usize = 16;
const S_SIDECHAIN: usize = 17;
const S_DUCK_PREF: usize = 18;
const S_DUCK_CACHE: usize = 19;
const S_COUNT: usize = 20;

struct Site {
    name: &'static str,
    level: u8,
    skip: usize,
    sig: &'static str,
    alt: Option<&'static str>,
}

const SITES: [Site; S_COUNT] = [
    Site { name: "opus encoder control", level: 0, skip: 0, sig: "89542410 4c89442418 4c894c2420 53 56 57 4881ec???????? 488b05???????? 4833c4 48898424???????? 448b4170", alt: None },
    Site { name: "encoder dtx flag", level: 0, skip: 0, sig: "458a7e?? 488d4d?? 488d55?? 4589f8 e8", alt: None },
    Site { name: "live dtx flag", level: 0, skip: 0, sig: "89d3 4889ce 488d4c24?? 4889f2 4189d8 e8???????? 885e??", alt: None },
    Site { name: "encoder channels", level: 0, skip: 0, sig: "440fb685???????? 488d4d?? 4489ca 4989c1 e8", alt: None },
    Site { name: "microphone format", level: 0, skip: 17, sig: "c78?????????80bb0000 66c78?????????0100 c78?????????80bb0000 66c78?????????0200 48898?", alt: None },
    Site { name: "dsp channels", level: 0, skip: 9, sig: "4885c0 74?? 4839c7 48 0f42c7 4883f801 4883d000 4889c7 488d47f7", alt: None },
    Site { name: "source channels", level: 0, skip: 0, sig: "490f42c0 4883f801 4883d000 4989c0", alt: None },
    Site { name: "capture config 1", level: 0, skip: 0, sig: "4488766c 4180ff02 0f934670 0f93466e c6466f00", alt: None },
    Site { name: "capture config 2", level: 0, skip: 3, sig: "c6466c01 c70600000000", alt: None },
    Site { name: "capture config 3", level: 0, skip: 0, sig: "c6466f00 66c746710000", alt: None },
    Site { name: "celt prefilter", level: 0, skip: 4, sig: "837e1c05 0f8c????0000 85d2 0f85", alt: None },
    Site { name: "celt clipping", level: 0, skip: 3, sig: "c7431401000000 c7432cffffffff c7431c05000000", alt: None },
    Site { name: "echo canceller path", level: 1, skip: 22, sig: "4180bf??00000002 0f85????0000 4180bf??00000000 0f84????0000 488d8d", alt: None },
    Site { name: "krisp sidechain", level: 2, skip: 0, sig: "750f 48c70600000000 0f57c0 e9", alt: None },
    Site { name: "capture config 4", level: 1, skip: 0, sig: "0fb68f??000000 884e70 0a8f??000000 884e6e 0fb68f??000000 884e77 80bf??00000000 74", alt: None },
    Site { name: "automatic gain", level: 1, skip: 9, sig: "0fb68f??000000 b202 80f902 74", alt: None },
    Site { name: "krisp", level: 1, skip: 7, sig: "80b9??00000002 0f84????0000 4d89ce", alt: None },
    Site { name: "mixer sidechain", level: 2, skip: 3, sig: "4989c4 440fb6b5???????? 440fb6bd???????? f30f10b5", alt: Some("4989c7 0fb69d???????? 440fb6b5???????? f30f10b5") },
    Site { name: "windows ducking 1", level: 2, skip: 0, sig: "80f301 89da e8", alt: None },
    Site { name: "windows ducking 2", level: 2, skip: 0, sig: "448a4?02 4180f802 75", alt: None },
];

const LAYOUT: [&str; 9] = [
    "898b98000000 2bc1 894340",
    "89437c",
    "898b80000000",
    "898b84000000",
    "898b88000000",
    "c74314401f0000",
    "3dea030000 7e0e 3d18fcffff 7407 b8ffffffff eb53 89818c000000",
    "694374b0710b00",
    "f7ab94000000",
];
const LAYOUT_MODE: &str = "c78398370000e9030000";

fn rd32(d: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([d[at], d[at + 1], d[at + 2], d[at + 3]])
}

fn rd16(d: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([d[at], d[at + 1]])
}

fn wr32(d: &mut [u8], at: usize, v: u32) {
    d[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

struct Image {
    text_rva: u32,
    text_off: usize,
    text_len: usize,
    pdata_off: usize,
    pdata_count: usize,
}

fn parse_pe(d: &[u8]) -> Option<Image> {
    let n = d.len();
    if n < 0x400 || d[0] != b'M' || d[1] != b'Z' {
        return None;
    }
    let pe = rd32(d, 0x3c) as usize;
    if pe > 0x400 || pe + 0x108 + 40 > n || &d[pe..pe + 4] != b"PE\0\0" {
        return None;
    }
    if rd16(d, pe + 4) != 0x8664 || rd16(d, pe + 24) != 0x20b {
        return None;
    }
    let exc_rva = rd32(d, pe + 24 + 112 + 24);
    let exc_len = rd32(d, pe + 24 + 112 + 28);
    let mut sec = pe + 24 + rd16(d, pe + 20) as usize;
    let count = rd16(d, pe + 6) as usize;

    let mut im = Image {
        text_rva: 0,
        text_off: 0,
        text_len: 0,
        pdata_off: 0,
        pdata_count: 0,
    };
    for _ in 0..count {
        if sec + 40 > n {
            return None;
        }
        let vsz = rd32(d, sec + 8);
        let rva = rd32(d, sec + 12);
        let rsz = rd32(d, sec + 16);
        let off = rd32(d, sec + 20) as usize;
        if off.checked_add(rsz as usize)? > n {
            return None;
        }
        if &d[sec..sec + 8] == b".text\0\0\0" {
            im.text_rva = rva;
            im.text_off = off;
            im.text_len = vsz.min(rsz) as usize;
        }
        if exc_rva >= rva {
            let delta = (exc_rva - rva) as usize;
            if delta < rsz as usize && exc_len as usize <= rsz as usize - delta {
                im.pdata_off = off + delta;
                im.pdata_count = exc_len as usize / 12;
            }
        }
        sec += 40;
    }
    if im.text_len == 0 || im.pdata_offset_empty() {
        return None;
    }
    Some(im)
}

impl Image {
    fn pdata_offset_empty(&self) -> bool {
        self.pdata_count == 0
    }
}

struct Pattern {
    val: Vec<u8>,
    mask: Vec<u8>,
}

fn nibble(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

fn compile(sig: &str) -> Pattern {
    let bytes: Vec<u8> = sig.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    let mut val = Vec::with_capacity(bytes.len() / 2);
    let mut mask = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks(2) {
        let hi = pair.first().and_then(|&b| nibble(b));
        let lo = pair.get(1).and_then(|&b| nibble(b));
        val.push((hi.unwrap_or(0) << 4) | lo.unwrap_or(0));
        mask.push((if hi.is_some() { 0xf0 } else { 0 }) | if lo.is_some() { 0x0f } else { 0 });
    }
    Pattern { val, mask }
}

/// Counts hits (capped at 2) of `p` in `d[from..to]` and returns the first offset.
fn find(d: &[u8], from: usize, to: usize, p: &Pattern) -> (u8, Option<usize>) {
    let len = p.val.len();
    if len == 0 || to > d.len() || to < from.saturating_add(len) {
        return (0, None);
    }
    let end = to - len;
    let mut hits = 0u8;
    let mut first = None;
    let fv = p.val[0];
    let fm = p.mask[0];
    for i in from..=end {
        if (d[i] & fm) != fv {
            continue;
        }
        let mut k = 1;
        while k < len && (d[i + k] & p.mask[k]) == p.val[k] {
            k += 1;
        }
        if k < len {
            continue;
        }
        if hits == 0 {
            first = Some(i);
        }
        hits += 1;
        if hits == 2 {
            break;
        }
    }
    (hits, first)
}

fn find_cave(d: &[u8], im: &Image, need: usize) -> Option<usize> {
    let end = im.text_off + im.text_len;
    let mut run = 0usize;
    for i in im.text_off..end {
        run = if d[i] == 0xcc { run + 1 } else { 0 };
        let start = (i + 1 - run + 15) & !15usize;
        if run < need || start + need > i + 1 {
            continue;
        }
        let a = (start - im.text_off) as u32 + im.text_rva;
        let b = a + need as u32;
        let mut owned = false;
        for k in 0..im.pdata_count {
            let f = im.pdata_off + k * 12;
            if f + 8 > d.len() {
                break;
            }
            if rd32(d, f) < b && rd32(d, f + 4) > a {
                owned = true;
                break;
            }
        }
        if !owned {
            return Some(start);
        }
        run = 0;
    }
    None
}

fn find_magic(d: &[u8], im: &Image) -> Option<usize> {
    let end = im.text_off + im.text_len;
    let stop = end.checked_sub(MAGIC.len() + 5)?;
    if stop <= im.text_off {
        return None;
    }
    for i in im.text_off..stop {
        if d[i] == b'Y' && d[i..i + MAGIC.len()] == MAGIC {
            return Some(i);
        }
    }
    None
}

fn fill(d: &mut [u8], at: usize, src: &[u8], total: usize) {
    d[at..at + src.len()].copy_from_slice(src);
    d[at + src.len()..at + total].fill(0x90);
}

fn always_jump(d: &mut [u8], p: usize) {
    let rel = rd32(d, p + 2);
    d[p] = 0xe9;
    wr32(d, p + 1, rel.wrapping_add(1));
    d[p + 5] = 0x90;
}

/// Reads the patcher marker (`YVQ+FY5\x01` + bitrate + raw flag).
pub fn engine_marker(d: &[u8]) -> Option<EngineOptions> {
    let im = parse_pe(d)?;
    let at = find_magic(d, &im)?;
    if at + MARKER_DATA_OFFSET + 5 > d.len() {
        return None;
    }
    let bitrate = rd32(d, at + 8);
    let raw = d[at + 12] != 0;
    let _ = MAGIC_OFFSET_FROM_HOOK;
    Some(EngineOptions { bitrate, raw })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EngineError {
    BadPe,
    Sig(&'static str),
    Layout(&'static str),
    NoCave,
    Already,
}

impl EngineError {
    fn detail(&self) -> String {
        match self {
            EngineError::BadPe => "not a 64-bit dll".to_string(),
            EngineError::Sig(name) => (*name).to_string(),
            EngineError::Layout(what) => (*what).to_string(),
            EngineError::NoCave => "no room for the encoder hook".to_string(),
            EngineError::Already => "already patched".to_string(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PatchDetail {
    sites: usize,
    skipped: usize,
}

fn engine_patch(d: &mut [u8], opt: EngineOptions) -> Result<PatchDetail, EngineError> {
    let opt = opt.normalized();
    let im = parse_pe(d).ok_or(EngineError::BadPe)?;
    if find_magic(d, &im).is_some() {
        return Err(EngineError::Already);
    }
    let end = im.text_off + im.text_len;
    let mut at = [0usize; S_COUNT];
    let mut alt = [false; S_COUNT];
    let mut sites = 0usize;
    let mut skipped = 0usize;

    for s in 0..S_COUNT {
        let site = &SITES[s];
        if site.level != 0 && !opt.raw {
            continue;
        }
        let pat = compile(site.sig);
        let (mut hits, mut first) = find(d, im.text_off, end, &pat);
        if hits == 0 {
            if let Some(alt_sig) = site.alt {
                let pat = compile(alt_sig);
                let (h, f) = find(d, im.text_off, end, &pat);
                hits = h;
                first = f;
                alt[s] = true;
            }
        }
        if hits == 1 {
            at[s] = first.unwrap_or(0) + site.skip;
            sites += 1;
        } else if site.level == 2 {
            at[s] = 0;
            skipped += 1;
        } else {
            return Err(EngineError::Sig(site.name));
        }
    }

    let ctl = at[S_OPUS_CTL];
    if ctl >= end {
        return Err(EngineError::Layout("opus encoder layout"));
    }
    let ctl_end = (ctl + 0x800).min(end);
    for lay in LAYOUT {
        let p = compile(lay);
        if find(d, ctl, ctl_end, &p).0 == 0 {
            return Err(EngineError::Layout("opus encoder layout"));
        }
    }
    if ctl - im.text_off < 0x800 {
        return Err(EngineError::Layout("opus encoder mode"));
    }
    let mode = compile(LAYOUT_MODE);
    if find(d, ctl - 0x800, ctl, &mode).0 == 0 {
        return Err(EngineError::Layout("opus encoder mode"));
    }
    let cave = find_cave(d, &im, BLOB_SIZE).ok_or(EngineError::NoCave)?;

    let hook_len = HOOK.len();
    d[cave..cave + hook_len].copy_from_slice(HOOK);
    wr32(d, cave + HOOK_BITRATE, opt.bitrate);
    let jump = ((ctl + HOOK_RESUME) as u32).wrapping_sub((cave + hook_len) as u32);
    wr32(d, cave + HOOK_JUMP, jump);
    d[cave + hook_len..cave + hook_len + MAGIC.len()].copy_from_slice(&MAGIC);
    wr32(d, cave + hook_len + 8, opt.bitrate);
    d[cave + hook_len + 12] = opt.raw as u8;

    fill(d, ctl, &[0xe9, 0, 0, 0, 0], HOOK_RESUME);
    wr32(d, ctl + 1, (cave as u32).wrapping_sub((ctl + 5) as u32));

    fill(d, at[S_CTOR_DTX], &[0x45, 0x31, 0xff], 4);
    fill(d, at[S_LIVE_DTX], &[0x31, 0xdb], 2);
    fill(d, at[S_FACTORY], &[0x41, 0xb8, 0x01, 0, 0, 0], 8);
    d[at[S_MIC]] = 2;
    fill(d, at[S_DSP_CH], &[0x89, 0xf8], 3);
    fill(d, at[S_SRC_CH], &[0x4c, 0x89, 0xc0], 4);
    d[at[S_CFG_EXPL] + 19] = 1;
    d[at[S_CFG_A2] + 3] = 1;
    always_jump(d, at[S_CELT_COMB]);
    d[at[S_CELT_CLIP]] = 0;

    if opt.raw {
        always_jump(d, at[S_PRE_ECHO]);
        if at[S_KRISP_SIDE] != 0 {
            fill(d, at[S_KRISP_SIDE], &[0x90, 0x90], 2);
        }
        fill(
            d,
            at[S_CFG_EXPL],
            &[0xc6, 0x46, 0x6c, 0, 0xc6, 0x46, 0x70, 0, 0xc6, 0x46, 0x6e, 0],
            16,
        );
        d[at[S_CFG_A]] = 0;
        d[at[S_CFG_A2] + 8] = 0xff;
        let over = d[at[S_CFG_B] + 37];
        fill(
            d,
            at[S_CFG_B],
            &[
                0xc6, 0x46, 0x70, 0, 0xc6, 0x46, 0x6e, 0, 0xc6, 0x46, 0x77, 0xff,
            ],
            36,
        );
        d[at[S_CFG_B] + 36] = 0xeb;
        d[at[S_CFG_B] + 37] = over;
        let agc_disp = d[at[S_CFG_AGC2] + 4].wrapping_add(3);
        fill(d, at[S_CFG_AGC2], &[0xeb, agc_disp], 5);
        always_jump(d, at[S_KRISP_NC]);
        if at[S_SIDECHAIN] != 0 {
            if alt[S_SIDECHAIN] {
                fill(d, at[S_SIDECHAIN], &[0x31, 0xdb], 7);
            } else {
                fill(d, at[S_SIDECHAIN], &[0x45, 0x31, 0xf6], 8);
            }
        }
        if at[S_DUCK_PREF] != 0 {
            fill(d, at[S_DUCK_PREF], &[0xba, 0x01, 0, 0, 0], 5);
        }
        if at[S_DUCK_CACHE] != 0 {
            let modrm = d[at[S_DUCK_CACHE] + 2];
            let hop = d[at[S_DUCK_CACHE] + 9];
            fill(
                d,
                at[S_DUCK_CACHE],
                &[0xc6, modrm, 0x02, 0, 0x45, 0x31, 0xc0, 0xeb, hop.wrapping_add(1)],
                10,
            );
        }
    }

    Ok(PatchDetail { sites, skipped })
}

// --------------------------------------------------------------------------
// Target patching / backup / restore (ported from install.c)
// --------------------------------------------------------------------------

fn write_synced(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut f = fs::File::create(path)?;
    f.write_all(data)?;
    f.sync_all()
}

fn clean_old(dir: &Path) {
    let prefix = format!("{DLL_NAME}.old");
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with(&prefix) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn swap_dll(dir: &Path, data: &[u8]) -> std::io::Result<()> {
    let dll = dir.join(DLL_NAME);
    let tmp = dir.join(format!("{DLL_NAME}.new"));
    clean_old(dir);
    let ticks = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let old = dir.join(format!("{DLL_NAME}.old{ticks}"));
    if let Err(e) = write_synced(&tmp, data) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = fs::rename(&dll, &old) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = fs::rename(&tmp, &dll) {
        let _ = fs::rename(&old, &dll);
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    let _ = fs::remove_file(&old);
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PatchOutcome {
    Patched {
        bitrate: u32,
        raw: bool,
        sites: usize,
        skipped: usize,
    },
    AlreadyPatchedNoBackup,
    Unsupported(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestoreOutcome {
    Restored,
    AlreadyStock,
    NoBackup,
}

/// Patches one `discord_media_core.dll` in place. Before the first patch the
/// original bytes go to `discord_media_core.dll.stock.bak`. Options changes
/// re-derive the patched DLL from that stock backup.
pub fn patch_target(target: &PhoenixTarget, opt: EngineOptions) -> Result<PatchOutcome, String> {
    let opt = opt.normalized();
    let dir = &target.dir;
    let dll = dir.join(DLL_NAME);
    let bak = dir.join(format!("{DLL_NAME}.stock.bak"));
    let tmp = dir.join(format!("{DLL_NAME}.stock.tmp"));

    let mut data = fs::read(&dll).map_err(|e| format!("cannot read the dll ({e})"))?;
    let mut stock: Option<Vec<u8>> = None;
    let mut from_bak = false;

    let first: Result<PatchDetail, EngineError> = if engine_marker(&data).is_none() {
        stock = Some(data.clone());
        engine_patch(&mut data, opt)
    } else {
        Err(EngineError::Already)
    };

    let detail = match first {
        Ok(d) => d,
        Err(EngineError::Already) if !bak.is_file() => {
            return Ok(PatchOutcome::AlreadyPatchedNoBackup);
        }
        Err(_) if bak.is_file() => {
            data = fs::read(&bak).map_err(|e| format!("cannot read the backup ({e})"))?;
            from_bak = true;
            stock = None;
            match engine_patch(&mut data, opt) {
                Ok(d) => d,
                Err(EngineError::Already) => return Ok(PatchOutcome::AlreadyPatchedNoBackup),
                Err(e) => return Ok(PatchOutcome::Unsupported(e.detail())),
            }
        }
        Err(e) => return Ok(PatchOutcome::Unsupported(e.detail())),
    };

    if !from_bak {
        let stock_bytes = stock.as_deref().unwrap_or(&[]);
        let wrote = write_synced(&tmp, stock_bytes).is_ok() && fs::rename(&tmp, &bak).is_ok();
        if !wrote {
            let _ = fs::remove_file(&tmp);
            return Err("cannot write the backup. nothing changed".to_string());
        }
    }

    if let Err(e) = swap_dll(dir, &data) {
        if !from_bak {
            let _ = fs::remove_file(&bak);
        }
        return Err(format!("cannot replace the dll ({e}). nothing changed"));
    }

    Ok(PatchOutcome::Patched {
        bitrate: opt.bitrate,
        raw: opt.raw,
        sites: detail.sites,
        skipped: detail.skipped,
    })
}

/// Restores `discord_media_core.dll` from its stock backup and removes the backup.
pub fn restore_target(target: &PhoenixTarget) -> Result<RestoreOutcome, String> {
    let dir = &target.dir;
    let bak = dir.join(format!("{DLL_NAME}.stock.bak"));
    let Ok(data) = fs::read(&bak) else {
        let state = read_state(&target.dll_path, dir);
        return Ok(if state == TargetState::Stock {
            RestoreOutcome::AlreadyStock
        } else {
            RestoreOutcome::NoBackup
        });
    };
    swap_dll(dir, &data).map_err(|e| format!("cannot replace the dll ({e})"))?;
    let _ = fs::remove_file(&bak);
    Ok(RestoreOutcome::Restored)
}

pub fn start_target(target: &PhoenixTarget) -> bool {
    let exe = target.dir.join(target.exe);
    if !exe.is_file() {
        return false;
    }
    Command::new(&exe)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .is_ok()
}

// --------------------------------------------------------------------------
// Reporter-facing batch operations
// --------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default)]
pub struct RunSummary {
    pub found: usize,
    pub ok: usize,
    pub failed: usize,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct StatusSummary {
    pub patched: usize,
    pub needs_fix: bool,
}

fn describe_options(bitrate: u32, raw: bool) -> String {
    format!(
        "{} kbps{}",
        bitrate / 1000,
        if raw { " + raw audio" } else { "" }
    )
}

/// Stops Phoenix processes for a target dir when present; returns false when
/// processes survive the stop attempt.
pub fn stop_target_processes(t: &PhoenixTarget, rep: &dyn Reporter) -> bool {
    let running = process::processes_under(&t.dir);
    if running.is_empty() {
        return true;
    }
    rep.log(
        &format!("  Closing Discord (Phoenix {})...", t.channel_name),
        Level::Blue,
    );
    let stopped = process::stop_processes_under(&t.dir);
    if !stopped {
        rep.log(
            "  [!] Some Discord processes may still be running, retrying...",
            Level::Orange,
        );
        std::thread::sleep(std::time::Duration::from_millis(500));
    } else {
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
    stopped
}

/// Patches every supplied Phoenix target with the given options.
pub fn patch_targets(targets: &[PhoenixTarget], opt: EngineOptions, rep: &dyn Reporter) -> RunSummary {
    let opt = opt.normalized();
    let mut sum = RunSummary {
        found: targets.len(),
        ..Default::default()
    };
    for t in targets {
        let label = t.label();
        rep.log("", Level::White);
        rep.log(&format!("Phoenix {label}"), Level::Blue);
        let state = read_state(&t.dll_path, &t.dir);
        if let TargetState::Patched(cur) = state {
            if cur.normalized() == opt {
                rep.log(
                    &format!(
                        "  [OK] Already patched — stereo {}",
                        describe_options(cur.bitrate, cur.raw)
                    ),
                    Level::LimeGreen,
                );
                state::save_fix_state(&t.state_key(), &t.version);
                sum.ok += 1;
                continue;
            }
        }
        let _ = stop_target_processes(t, rep);
        match patch_target(t, opt) {
            Ok(PatchOutcome::Patched {
                bitrate,
                raw,
                skipped,
                ..
            }) => {
                rep.log(
                    &format!(
                        "  [OK] Patched — stereo {}",
                        describe_options(bitrate, raw)
                    ),
                    Level::LimeGreen,
                );
                if skipped > 0 {
                    rep.log(
                        &format!("  [!] {skipped} minor raw fix(es) not in this build"),
                        Level::Yellow,
                    );
                }
                state::save_fix_state(&t.state_key(), &t.version);
                sum.ok += 1;
            }
            Ok(PatchOutcome::AlreadyPatchedNoBackup) => {
                rep.log(
                    "  [!] Patched, but the stock backup is missing — reinstall Discord to rebuild rollback",
                    Level::Yellow,
                );
                sum.failed += 1;
            }
            Ok(PatchOutcome::Unsupported(detail)) => {
                rep.log(
                    &format!("  [X] This Phoenix build is not supported ({detail}). Nothing changed."),
                    Level::Red,
                );
                util::log_error(&format!(
                    "Phoenix patch unsupported for {label}: {detail}"
                ));
                sum.failed += 1;
            }
            Err(e) => {
                rep.log(&format!("  [X] {e}"), Level::Red);
                util::log_error(&format!("Phoenix patch failed for {label}: {e}"));
                sum.failed += 1;
            }
        }
    }
    sum
}

/// Restores every supplied Phoenix target from its stock backup.
pub fn restore_targets(targets: &[PhoenixTarget], rep: &dyn Reporter) -> RunSummary {
    let mut sum = RunSummary {
        found: targets.len(),
        ..Default::default()
    };
    for t in targets {
        let label = t.label();
        rep.log("", Level::White);
        rep.log(&format!("Restore Phoenix {label}"), Level::Blue);
        let state = read_state(&t.dll_path, &t.dir);
        if state == TargetState::Stock {
            rep.log("  [OK] Already stock", Level::LimeGreen);
            state::clear_fix_state(&t.state_key());
            sum.ok += 1;
            continue;
        }
        let _ = stop_target_processes(t, rep);
        match restore_target(t) {
            Ok(RestoreOutcome::Restored) => {
                rep.log("  [OK] Stock dll restored", Level::LimeGreen);
                state::clear_fix_state(&t.state_key());
                sum.ok += 1;
            }
            Ok(RestoreOutcome::AlreadyStock) => {
                rep.log("  [OK] Already stock", Level::LimeGreen);
                state::clear_fix_state(&t.state_key());
                sum.ok += 1;
            }
            Ok(RestoreOutcome::NoBackup) => {
                rep.log(
                    "  [X] No backup found — reinstall Discord to get the stock dll back",
                    Level::Red,
                );
                sum.failed += 1;
            }
            Err(e) => {
                rep.log(&format!("  [X] {e}"), Level::Red);
                util::log_error(&format!("Phoenix restore failed for {label}: {e}"));
                sum.failed += 1;
            }
        }
    }
    sum
}

/// Logs the state of every Phoenix target (used by Check / CheckOnly / Verify).
pub fn report_status(targets: &[PhoenixTarget], rep: &dyn Reporter) -> StatusSummary {
    let mut sum = StatusSummary::default();
    for t in targets {
        let running = !process::processes_under(&t.dir).is_empty();
        let suffix = if running { " (running)" } else { "" };
        match t.state {
            TargetState::Patched(o) => {
                sum.patched += 1;
                rep.log(
                    &format!(
                        "[OK] Phoenix {} phoenix-{}: patched — stereo {}{}",
                        t.channel_name,
                        t.version,
                        describe_options(o.bitrate, o.raw),
                        suffix
                    ),
                    Level::LimeGreen,
                );
            }
            TargetState::Stock => {
                sum.needs_fix = true;
                rep.log(
                    &format!(
                        "[NEW] Phoenix {} phoenix-{}: not patched{}",
                        t.channel_name, t.version, suffix
                    ),
                    Level::White,
                );
            }
            TargetState::Modified => {
                sum.needs_fix = true;
                rep.log(
                    &format!(
                        "[!] Phoenix {} phoenix-{}: modified (backup present) — run fix to repair{}",
                        t.channel_name, t.version, suffix
                    ),
                    Level::Orange,
                );
            }
            TargetState::Unreadable => {
                sum.needs_fix = true;
                rep.log(
                    &format!(
                        "[X] Phoenix {} phoenix-{}: unreadable{}",
                        t.channel_name, t.version, suffix
                    ),
                    Level::Red,
                );
            }
        }
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pattern_compile_masks() {
        let p = compile("4? 0f 85 ?? 00");
        assert_eq!(p.val, vec![0x40, 0x0f, 0x85, 0x00, 0x00]);
        assert_eq!(p.mask, vec![0xf0, 0xff, 0xff, 0x00, 0xff]);
        let data = [0x00, 0x4c, 0x0f, 0x85, 0xab, 0x00, 0x00];
        let (hits, first) = find(&data, 0, data.len(), &p);
        assert_eq!(hits, 1);
        assert_eq!(first, Some(1));
    }

    #[test]
    fn real_dll_if_provided() {
        let Ok(path) = std::env::var("PHOENIX_TEST_DLL") else {
            return;
        };
        let original = fs::read(&path).expect("read test dll");
        assert!(engine_marker(&original).is_none());

        let mut normal = original.clone();
        let detail = engine_patch(
            &mut normal,
            EngineOptions {
                bitrate: 448_000,
                raw: false,
            },
        )
        .expect("patch without raw");
        assert_eq!(detail.sites, 12);
        let marker = engine_marker(&normal).expect("marker");
        assert_eq!(marker.bitrate, 448_000);
        assert!(!marker.raw);
        let mut again = normal.clone();
        assert_eq!(
            engine_patch(&mut again, EngineOptions::default()),
            Err(EngineError::Already)
        );

        let mut raw = original.clone();
        let detail = engine_patch(
            &mut raw,
            EngineOptions {
                bitrate: 448_000,
                raw: true,
            },
        )
        .expect("patch with raw");
        assert_eq!(detail.sites, 20);
        let marker = engine_marker(&raw).expect("marker raw");
        assert_eq!(marker.bitrate, 448_000);
        assert!(marker.raw);
    }

    #[test]
    fn real_target_patch_restore_if_provided() {
        let Ok(dir) = std::env::var("PHOENIX_TEST_TARGET") else {
            return;
        };
        let dir = PathBuf::from(dir);
        let target = PhoenixTarget {
            channel: 0,
            channel_name: "Stable",
            client_index: 0,
            exe: "Discord.exe",
            version: "test".to_string(),
            dll_path: dir.join(DLL_NAME),
            dir: dir.clone(),
            state: read_state(&dir.join(DLL_NAME), &dir),
        };
        assert_eq!(target.state, TargetState::Stock);
        let opt = EngineOptions {
            bitrate: 448_000,
            raw: true,
        };
        let outcome = patch_target(&target, opt).expect("patch target");
        assert!(matches!(outcome, PatchOutcome::Patched { .. }));
        let patched = read_state(&target.dll_path, &dir);
        assert_eq!(patched, TargetState::Patched(opt));
        assert!(dir.join(format!("{DLL_NAME}.stock.bak")).is_file());

        // Changing options re-derives from stock backup.
        let changed = EngineOptions {
            bitrate: 320_000,
            raw: false,
        };
        let outcome = patch_target(&target, changed).expect("change options");
        assert!(matches!(outcome, PatchOutcome::Patched { .. }));
        assert_eq!(
            read_state(&target.dll_path, &dir),
            TargetState::Patched(changed)
        );

        let restore = restore_target(&target).expect("restore");
        assert_eq!(restore, RestoreOutcome::Restored);
        assert_eq!(read_state(&target.dll_path, &dir), TargetState::Stock);
        assert!(!dir.join(format!("{DLL_NAME}.stock.bak")).exists());
    }
}
