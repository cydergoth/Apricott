//! What each module publishes on its DATA port, shared by the service and the GUI.

use crate::control::{self, BoardState, CompositeConfig, HotkeyConfig, RouterConfig};
use crate::deck::{DeckCfg, PageCfg};
use crate::module::{AudioKind, ModuleInstance};

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Prop {
    pub id: String,
    pub label: String,
    pub value: String,
    /// 0..1 for a level bar.
    pub level: Option<f32>,
    /// On/off state (lit when on).
    pub on: Option<bool>,
    /// A mark on the level bar (0..1), e.g. the slider under a live meter.
    #[serde(default)]
    pub marker: Option<f32>,
    /// Just the name ("CH 1"), for displays with the info tag off.
    #[serde(default)]
    pub short: String,
}

fn prop(id: impl Into<String>, label: impl Into<String>, value: impl Into<String>) -> Prop {
    Prop { id: id.into(), label: label.into(), value: value.into(), level: None, on: None, marker: None, short: String::new() }
}

/// A device as the system sees it.
#[derive(Clone, Debug, PartialEq, Default, serde::Serialize, serde::Deserialize)]
pub struct DevInfo {
    /// 0..1 as desktop mixers show it.
    pub volume: Option<f32>,
    pub mute: Option<bool>,
    pub rate: Option<u32>,
    pub channels: Option<u32>,
    pub format: Option<String>,
    pub card: Option<String>,
}

/// Live facts the module itself doesn't hold.
pub struct PropCtx<'a> {
    /// Device unplugged / app closed.
    pub offline: &'a dyn Fn(u64) -> bool,
    /// Switch on (B) / Hotkey Detector on.
    pub on: &'a dyn Fn(u64) -> bool,
    /// Friendly name of a device node.
    pub device_desc: &'a dyn Fn(&str) -> Option<String>,
    /// Live level (dB) of a metered node; None: not measured.
    pub level: &'a dyn Fn(&str) -> Option<f32>,
    /// Volume / mute / format of a device node.
    pub device: &'a dyn Fn(&str) -> Option<DevInfo>,
    /// What a module's audio cables connect to ("Discord, Board CH 1").
    pub routed: &'a dyn Fn(u64) -> String,
}

/// Jack number of a Control Board column's DATA output (that column only);
/// the master's is 109.
pub fn board_data_jack(col: u8) -> u8 {
    100 + col
}

/// Nodes whose live level a module publishes: (property id prefix,
/// node.name). Measured only while its data is wired somewhere.
pub fn meter_nodes(m: &ModuleInstance) -> Vec<(String, String)> {
    let dev = m.device_name.trim();
    let chosen = !(dev.is_empty() || dev == "default");
    match m.audio_kind {
        AudioKind::HardwareInput | AudioKind::HardwareOutput if chosen => vec![(String::new(), dev.to_string())],
        AudioKind::VirtualMic | AudioKind::VirtualOutput => vec![(String::new(), format!("apricott_vdev_{}", m.uid))],
        AudioKind::ApricottOutput => vec![(String::new(), "apricott_output".into())],
        AudioKind::ApricottInput => vec![(String::new(), "apricott_input".into())],
        _ if m.type_name == "Amplifier" => vec![(String::new(), format!("apricott_amp_{}", m.uid))],
        AudioKind::ControlBoard => {
            let cols = control::board_columns(m.jacks.iter().map(|j| j.jack_id_num));
            let mut v: Vec<(String, String)> = (0..cols).map(|c| (format!("c{c}."), format!("apricott_amp_{}_c{c}", m.uid))).collect();
            v.push(("master.".into(), format!("apricott_amp_{}_m", m.uid)));
            v
        }
        _ => vec![],
    }
}

/// A level in dB as a property: "-12.3 dB" with a meter bar (-60..0 dB).
fn meter_prop(id: String, label: String, db: Option<f32>) -> Prop {
    let (value, level) = match db {
        Some(d) if d > -90.0 => (format!("{d:.1} dB"), ((d + 60.0) / 60.0).clamp(0.0, 1.0)),
        Some(_) => ("-INF dB".to_string(), 0.0),
        None => ("--".to_string(), 0.0),
    };
    Prop { id, label, value, level: Some(level), on: None, marker: None, short: String::new() }
}

/// Live level with the slider's setting marked on the same meter.
fn both_prop(id: String, label: String, live: Option<f32>, slider_pos: f32) -> Prop {
    let mut p = meter_prop(id, label, live);
    let slider_db = control::pos_to_db(slider_pos).unwrap_or(-120.0);
    p.marker = Some(((slider_db + 60.0) / 60.0).clamp(0.0, 1.0));
    p.value = format!("{} | {}", p.value.trim_end_matches(" dB"), control::db_text(slider_pos));
    p
}

/// What a module's DATA output jack `jack` publishes: everything for its
/// edge DATA port; one column for a Control Board column's own output.
pub fn jack_props(m: &ModuleInstance, jack: u8, ctx: &PropCtx) -> Vec<Prop> {
    let all = module_props(m, ctx);
    if m.audio_kind == AudioKind::ControlBoard && (100..=109).contains(&jack) {
        let prefix = if jack == 109 { "master.".to_string() } else { format!("c{}.", jack - 100) };
        return all.into_iter().filter(|p| p.id.starts_with(&prefix)).collect();
    }
    all
}

fn yes_no(b: bool) -> &'static str {
    if b {
        "ON"
    } else {
        "OFF"
    }
}

/// A temperature sensor chip's reading.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Temp {
    /// The hwmon chip name, made unique ("nvme", "nvme_2").
    pub chip: String,
    pub celsius: f32,
    /// Its critical (or max) temperature, for the level bar.
    pub high: Option<f32>,
}

/// One sample of the machine, taken by the service for System modules.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct SystemSample {
    /// Busy share of all CPUs, 0..1.
    pub cpu: Option<f32>,
    pub cpus: usize,
    /// (used, total) bytes.
    pub mem: Option<(u64, u64)>,
    pub swap: Option<(u64, u64)>,
    /// 1-minute load average.
    pub load: Option<f32>,
    pub uptime_s: Option<u64>,
    /// Each chip's hottest sensor (the CPU package's for the CPU).
    pub temps: Vec<Temp>,
    /// Bytes per second (down, up) by interface, and which are physical.
    pub net: Vec<(String, f64, f64, bool)>,
    /// (used, total) bytes by mount point asked for.
    pub disks: Vec<(String, Option<(u64, u64)>)>,
}

const CPU_CHIPS: &[&str] = &["coretemp", "k10temp", "zenpower", "cpu_thermal", "acpitz"];
const DRIVE_CHIPS: &[&str] = &["nvme", "drivetemp"];
const GPU_CHIPS: &[&str] = &["amdgpu", "nouveau", "radeon", "xe"];

fn chip_base(chip: &str) -> &str {
    // "nvme_2" -> "nvme"
    match chip.rsplit_once('_') {
        Some((b, n)) if n.chars().all(|c| c.is_ascii_digit()) && !n.is_empty() => b,
        _ => chip,
    }
}

fn gb(b: u64) -> String {
    let g = b as f64 / 1e9;
    if g >= 100.0 { format!("{g:.0} GB") } else { format!("{g:.1} GB") }
}

fn rate(bps: f64) -> String {
    match bps {
        b if b >= 1e9 => format!("{:.1} GB/s", b / 1e9),
        b if b >= 1e6 => format!("{:.1} MB/s", b / 1e6),
        b if b >= 1e3 => format!("{:.0} KB/s", b / 1e3),
        b => format!("{b:.0} B/s"),
    }
}

fn uptime(s: u64) -> String {
    let (d, h, m) = (s / 86400, s / 3600 % 24, s / 60 % 60);
    if d > 0 { format!("{d}d {h}h") } else if h > 0 { format!("{h}h {m}m") } else { format!("{m}m") }
}

fn short(p: Prop, s: &str) -> Prop {
    Prop { short: s.to_string(), ..p }
}

fn share(id: &str, label: &str, s: &str, used_total: Option<(u64, u64)>) -> Prop {
    match used_total.filter(|(_, t)| *t > 0) {
        Some((u, t)) => {
            let f = u as f32 / t as f32;
            short(Prop { level: Some(f.clamp(0.0, 1.0)), ..prop(id, label, format!("{:.0}%", f * 100.0)) }, s)
        }
        None => short(Prop { level: Some(0.0), ..prop(id, label, "--") }, s),
    }
}

fn temp_prop(id: &str, label: &str, s: &str, t: Option<&Temp>) -> Prop {
    match t {
        Some(t) => {
            // 20 C is the bottom of the bar, the chip's critical point (or 100 C) the top
            let high = t.high.filter(|h| (40.0..150.0).contains(h)).unwrap_or(100.0);
            let level = ((t.celsius - 20.0) / (high - 20.0)).clamp(0.0, 1.0);
            short(Prop { level: Some(level), ..prop(id, label, format!("{:.0}\u{b0}C", t.celsius)) }, s)
        }
        None => short(Prop { level: Some(0.0), ..prop(id, label, "--") }, s),
    }
}

/// What a System module publishes for a sample.
pub fn system_props(s: &SystemSample, cfg: &control::SystemConfig) -> Vec<Prop> {
    let mut v = Vec::new();
    let pct = |f: Option<f32>| f.map(|f| format!("{:.0}%", f * 100.0)).unwrap_or_else(|| "--".into());
    v.push(short(Prop { level: Some(s.cpu.unwrap_or(0.0)), ..prop("cpu", "CPU", pct(s.cpu)) }, "CPU"));
    let by = |chips: &[&str]| {
        s.temps.iter().filter(|t| chips.contains(&chip_base(&t.chip))).max_by(|a, b| a.celsius.total_cmp(&b.celsius))
    };
    // the CPU's own chip if there is one, the ACPI zone only as a fallback
    let cpu_t = s.temps.iter().find(|t| CPU_CHIPS[..4].contains(&chip_base(&t.chip))).or_else(|| by(&["acpitz"]));
    v.push(temp_prop("cpu_temp", "CPU temp", "CPU", cpu_t));
    v.push(share("mem", "Memory", "MEM", s.mem));
    v.push(short(prop("mem_used", "Memory used", s.mem.map(|(u, _)| gb(u)).unwrap_or_else(|| "--".into())), "MEM"));
    v.push(share("swap", "Swap", "SWAP", s.swap));
    let load = s.load.map(|l| (l, if s.cpus > 0 { (l / s.cpus as f32).clamp(0.0, 1.0) } else { 0.0 }));
    v.push(short(
        Prop { level: Some(load.map(|l| l.1).unwrap_or(0.0)), ..prop("load", "Load", load.map(|l| format!("{:.2}", l.0)).unwrap_or_else(|| "--".into())) },
        "LOAD",
    ));
    let path = cfg.disk_path();
    let disk = s.disks.iter().find(|(p, _)| p == path).and_then(|(_, d)| *d);
    v.push(share("disk", &format!("Disk {path}"), "DISK", disk));
    v.push(short(prop("disk_free", &format!("Disk {path} free"), disk.map(|(u, t)| gb(t.saturating_sub(u))).unwrap_or_else(|| "--".into())), "FREE"));
    v.push(temp_prop("drive_temp", "Drive temp", "DRIVE", by(DRIVE_CHIPS)));
    if let Some(t) = by(GPU_CHIPS) {
        v.push(temp_prop("gpu_temp", "GPU temp", "GPU", Some(t)));
    }
    let iface = cfg.net.trim();
    let nets: Vec<_> = s.net.iter().filter(|(n, _, _, phys)| if iface.is_empty() { *phys } else { n == iface }).collect();
    let (down, up) = nets.iter().fold((0.0, 0.0), |(d, u), (_, nd, nu, _)| (d + nd, u + nu));
    let have = !s.net.is_empty();
    let name = if iface.is_empty() { String::new() } else { format!(" {iface}") };
    v.push(short(prop("net_down", format!("Net{name} down"), if have { rate(down) } else { "--".into() }), "DOWN"));
    v.push(short(prop("net_up", format!("Net{name} up"), if have { rate(up) } else { "--".into() }), "UP"));
    v.push(short(prop("uptime", "Uptime", s.uptime_s.map(uptime).unwrap_or_else(|| "--".into())), "UPTIME"));
    for t in &s.temps {
        v.push(temp_prop(&format!("temp.{}", t.chip), &format!("{} temp", t.chip), &t.chip, Some(t)));
    }
    v
}

/// One sample of a GPU, taken by the service for GPU modules. None: the
/// card or driver doesn't report it.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct GpuSample {
    pub name: Option<String>,
    /// Shader / memory-controller / encoder / decoder load, 0..1.
    pub util: Option<f32>,
    pub mem_util: Option<f32>,
    pub encoder: Option<f32>,
    pub decoder: Option<f32>,
    pub celsius: Option<f32>,
    /// Where it starts to slow down, for the level bar.
    pub slowdown: Option<f32>,
    /// (used, total) bytes of video memory.
    pub vram: Option<(u64, u64)>,
    pub watts: Option<f32>,
    pub watts_limit: Option<f32>,
    /// Fan speed, 0..1.
    pub fan: Option<f32>,
    pub clock_mhz: Option<u32>,
    pub mem_clock_mhz: Option<u32>,
    /// Why there is nothing to show ("no GPU 1").
    pub error: Option<String>,
}

fn frac_prop(id: &str, label: &str, s: &str, f: Option<f32>) -> Prop {
    short(
        Prop { level: Some(f.unwrap_or(0.0).clamp(0.0, 1.0)), ..prop(id, label, f.map(|f| format!("{:.0}%", f * 100.0)).unwrap_or_else(|| "--".into())) },
        s,
    )
}

/// What a GPU module publishes for a sample.
pub fn gpu_props(g: &GpuSample) -> Vec<Prop> {
    let dash = || "--".to_string();
    let mut v = vec![frac_prop("gpu", "GPU", "GPU", g.util)];
    let t = g.celsius.map(|c| Temp { chip: String::new(), celsius: c, high: g.slowdown });
    v.push(temp_prop("gpu_temp", "GPU temp", "GPU", t.as_ref()));
    v.push(share("vram", "VRAM", "VRAM", g.vram));
    v.push(short(prop("vram_used", "VRAM used", g.vram.map(|(u, _)| gb(u)).unwrap_or_else(dash)), "VRAM"));
    let power_level = match (g.watts, g.watts_limit) {
        (Some(w), Some(l)) if l > 0.0 => Some((w / l).clamp(0.0, 1.0)),
        _ => None,
    };
    v.push(short(Prop { level: power_level, ..prop("power", "GPU power", g.watts.map(|w| format!("{w:.0} W")).unwrap_or_else(dash)) }, "POWER"));
    v.push(frac_prop("fan", "GPU fan", "FAN", g.fan));
    v.push(short(prop("clock", "GPU clock", g.clock_mhz.map(|c| format!("{c} MHz")).unwrap_or_else(dash)), "CLOCK"));
    v.push(short(prop("mem_clock", "VRAM clock", g.mem_clock_mhz.map(|c| format!("{c} MHz")).unwrap_or_else(dash)), "MEMCLK"));
    v.push(frac_prop("mem_util", "VRAM load", "MEMBUS", g.mem_util));
    v.push(frac_prop("encoder", "Encoder", "ENC", g.encoder));
    v.push(frac_prop("decoder", "Decoder", "DEC", g.decoder));
    let name = g.error.clone().or_else(|| g.name.clone()).unwrap_or_else(dash);
    v.push(Prop { on: Some(g.error.is_none() && g.name.is_some()), ..short(prop("name", "GPU name", name), "GPU") });
    v
}

/// How a Script module's run ended.
#[derive(Clone, Debug, PartialEq)]
pub enum ScriptStatus {
    Running,
    Ok,
    Exit(i32),
    Killed,
    Timeout,
    Failed(String),
}

impl ScriptStatus {
    fn prop(&self) -> Prop {
        let (text, ok) = match self {
            ScriptStatus::Running => ("RUNNING".to_string(), true),
            ScriptStatus::Ok => ("OK".to_string(), true),
            ScriptStatus::Exit(c) => (format!("EXIT {c}"), false),
            ScriptStatus::Killed => ("KILLED".to_string(), false),
            ScriptStatus::Timeout => ("TIMEOUT".to_string(), false),
            ScriptStatus::Failed(e) => (format!("FAILED: {e}"), false),
        };
        Prop { on: Some(ok), ..prop("status", "Status", text) }
    }
}

// the most props one script publishes, and the longest value kept
const SCRIPT_MAX_PROPS: usize = 16;
const SCRIPT_MAX_VALUE: usize = 200;

fn clip(s: &str) -> String {
    s.trim().chars().take(SCRIPT_MAX_VALUE).collect()
}

fn json_text(v: &serde_json::Value) -> Option<String> {
    match v {
        serde_json::Value::String(s) => Some(clip(s)),
        serde_json::Value::Number(n) => Some(n.to_string()),
        serde_json::Value::Bool(b) => Some(yes_no(*b).to_string()),
        _ => None,
    }
}

// {"text": .., "level": 0..1, "on": bool} or a bare string / number / bool
fn json_prop(id: &str, label: &str, v: &serde_json::Value) -> Option<Prop> {
    if let serde_json::Value::Object(o) = v {
        let level = o.get("level").and_then(|l| l.as_f64()).filter(|l| l.is_finite()).map(|l| (l as f32).clamp(0.0, 1.0));
        let on = o.get("on").and_then(|b| b.as_bool());
        let text = o.get("text").and_then(json_text).unwrap_or_default();
        let label = o.get("label").and_then(|l| l.as_str()).map(clip).unwrap_or_else(|| label.to_string());
        if text.is_empty() && level.is_none() && on.is_none() {
            return None;
        }
        return Some(Prop { level, on, ..prop(id, label, text) });
    }
    let text = json_text(v)?;
    let on = v.as_bool();
    Some(Prop { on, ..prop(id, label, text) })
}

/// What a Script module publishes for a run's stdout.
///
/// Plain text: the first line is `output`, the next ones `line2`, `line3`...
/// A JSON object: `text`, `level` (0..1) and `on` make `output`; every other
/// key is a property of its own, a string / number / bool or an object with
/// `text`, `level`, `on` and `label`. A `status` property is always added.
pub fn script_props(title: &str, stdout: &str, status: &ScriptStatus) -> Vec<Prop> {
    let mut v = Vec::new();
    let trimmed = stdout.trim();
    let json = trimmed.starts_with('{').then(|| serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(trimmed).ok()).flatten();
    if let Some(o) = json {
        let main: serde_json::Map<String, serde_json::Value> =
            o.iter().filter(|(k, _)| matches!(k.as_str(), "text" | "level" | "on")).map(|(k, v)| (k.clone(), v.clone())).collect();
        v.push(json_prop("output", title, &serde_json::Value::Object(main)).unwrap_or_else(|| prop("output", title, "")));
        for (k, val) in o.iter().filter(|(k, _)| !matches!(k.as_str(), "text" | "level" | "on" | "status")) {
            if let Some(p) = json_prop(k, k, val) {
                v.push(p);
            }
        }
    } else {
        let mut lines = trimmed.lines().map(str::trim).filter(|l| !l.is_empty());
        v.push(prop("output", title, lines.next().map(clip).unwrap_or_default()));
        for (i, l) in lines.enumerate() {
            v.push(prop(format!("line{}", i + 2), format!("Line {}", i + 2), clip(l)));
        }
    }
    v.truncate(SCRIPT_MAX_PROPS - 1);
    v.push(status.prop());
    v
}

pub fn module_props(m: &ModuleInstance, ctx: &PropCtx) -> Vec<Prop> {
    let mut v = Vec::new();
    let dev = m.device_name.trim();
    let chosen = !(dev.is_empty() || dev == "default");
    match m.audio_kind {
        AudioKind::ControlBoard => {
            let cols = control::board_columns(m.jacks.iter().map(|j| j.jack_id_num));
            let b = BoardState::parse(&m.device_name, cols);
            for (c, s) in b.columns.iter().enumerate() {
                let n = &s.name;
                let cur = s.cur();
                v.push(Prop { level: Some(cur.level), ..prop(format!("c{c}.level"), format!("{n} slider level"), control::db_text(cur.level)) });
                v.push(Prop { on: Some(cur.mute), ..prop(format!("c{c}.mute"), format!("{n} mute"), if cur.mute { "MUTED" } else { "LIVE" }) });
                v.push(prop(format!("c{c}.profile"), format!("{n} profile"), format!("PROFILE {}", s.active + 1)));
                v.push(prop(format!("c{c}.name"), format!("{n} name"), n.clone()));
                let live = (ctx.level)(&format!("apricott_amp_{}_c{c}", m.uid));
                v.push(meter_prop(format!("c{c}.meter"), format!("{n} live level"), live));
                v.push(both_prop(format!("c{c}.both"), format!("{n} slider + live"), live, cur.level));
            }
            v.push(Prop { level: Some(b.master), ..prop("master.level", "Master slider level", control::db_text(b.master)) });
            let live = (ctx.level)(&format!("apricott_amp_{}_m", m.uid));
            v.push(meter_prop("master.meter".into(), "Master live level".into(), live));
            v.push(both_prop("master.both".into(), "Master slider + live".into(), live, b.master));
        }
        AudioKind::HotkeyDetector => {
            let c = HotkeyConfig::parse(&m.device_name);
            let on = (ctx.on)(m.uid);
            v.push(Prop { on: Some(on), ..prop("on", "Signal", yes_no(on)) });
            v.push(prop("key", "Hotkey", if c.combo.is_empty() { "NO KEY".to_string() } else { c.combo }));
        }
        AudioKind::CompositeController => {
            let c = CompositeConfig::parse(&m.device_name);
            v.push(Prop { level: Some(control::composite_to_pos(c.value)), ..prop("value", "Value", control::value_text(c.value)) });
        }
        AudioKind::Switch => {
            let on = (ctx.on)(m.uid);
            let state = if m.type_name == "Key Gate" { yes_no(on).to_string() } else { control::AbNames::parse(&m.device_name).side(on) };
            v.push(Prop { on: Some(on), ..prop("state", "State", state) });
        }
        AudioKind::AbRouter => {
            let c = RouterConfig::parse(&m.device_name);
            v.push(Prop { on: Some(c.b), ..prop("state", "State", c.names.side(c.b)) });
        }
        AudioKind::ControlMerge => {
            let on = (ctx.on)(m.uid);
            v.push(Prop { on: Some(on), ..prop("on", "Signal", yes_no(on)) });
        }
        // live values come from the service (gpu_props); before the first sample, blanks
        AudioKind::Gpu => v.extend(gpu_props(&GpuSample::default())),
        // live values come from the service (system_props); before the first sample, blanks
        AudioKind::System => {
            v.extend(system_props(&SystemSample::default(), &control::SystemConfig::parse(&m.device_name)));
        }
        // the live output comes from the service (script_props); this is before any run
        AudioKind::Script => {
            let c = control::ScriptConfig::parse(&m.device_name);
            v.push(prop("output", c.title(), "--"));
            v.push(Prop { on: Some(false), ..prop("status", "Status", "NOT RUN") });
        }
        AudioKind::Command => {
            let c = control::CommandConfig::parse(&m.device_name);
            let on = (ctx.on)(m.uid);
            v.push(Prop { on: Some(on), ..prop("command", "Command", c.title()) });
        }
        _ if m.type_name == "Amplifier" => {
            let g = m.device_name.trim().parse::<f32>().ok().filter(|g| g.is_finite()).unwrap_or(1.0).clamp(0.0, 2.0);
            v.push(Prop { level: Some(g / 2.0), ..prop("gain", "Gain", format!("{:.0}%", g * 100.0)) });
            v.push(meter_prop("meter".into(), "Live level".into(), (ctx.level)(&format!("apricott_amp_{}", m.uid))));
        }
        AudioKind::AppSource | AudioKind::AppSink => {
            let name = if !m.device_label.is_empty() { m.device_label.clone() } else if chosen { dev.to_string() } else { "NO APP".into() };
            let running = chosen && !(ctx.offline)(m.uid);
            v.push(prop("app", "App", name));
            v.push(Prop { on: Some(running), ..prop("running", "Running", if running { "RUNNING" } else { "CLOSED" }) });
        }
        AudioKind::HardwareInput | AudioKind::HardwareOutput => {
            let name = if chosen { (ctx.device_desc)(dev).unwrap_or_else(|| dev.to_string()) } else { "BEST AVAILABLE".into() };
            let ok = !(ctx.offline)(m.uid);
            v.push(prop("device", "Device", name));
            if chosen {
                v.push(meter_prop("meter".into(), "Live level".into(), (ctx.level)(dev)));
            }
            v.push(Prop { on: Some(ok), ..prop("connected", "Connected", if ok { "CONNECTED" } else { "UNPLUGGED" }) });
            if let Some(d) = chosen.then(|| (ctx.device)(dev)).flatten() {
                if let Some(mu) = d.mute {
                    v.push(Prop { on: Some(mu), ..prop("mute", "Device mute", if mu { "MUTED" } else { "LIVE" }) });
                }
                if let Some(vol) = d.volume {
                    v.push(Prop { level: Some(vol.min(1.0)), ..prop("volume", "Device volume", format!("{:.0}%", vol * 100.0)) });
                }
                let mut fmt = Vec::new();
                if let Some(r) = d.rate {
                    fmt.push(format!("{} kHz", r as f32 / 1000.0));
                }
                if let Some(c) = d.channels {
                    fmt.push(match c {
                        1 => "MONO".to_string(),
                        2 => "STEREO".to_string(),
                        n => format!("{n} CH"),
                    });
                }
                if let Some(f) = &d.format {
                    fmt.push(f.clone());
                }
                if !fmt.is_empty() {
                    v.push(prop("format", "Format", fmt.join(" ")));
                }
                if let Some(r) = d.rate {
                    v.push(prop("rate", "Sample rate", format!("{} Hz", r)));
                }
                if let Some(c) = d.channels {
                    v.push(prop("channels", "Channels", c.to_string()));
                }
                if let Some(card) = &d.card {
                    v.push(prop("card", "Sound card", card.clone()));
                }
            }
        }
        AudioKind::VirtualMic | AudioKind::VirtualOutput => {
            v.push(prop("name", "Device name", if chosen { dev.to_string() } else { m.type_name.clone() }));
            v.push(meter_prop("meter".into(), "Live level".into(), (ctx.level)(&format!("apricott_vdev_{}", m.uid))));
        }
        AudioKind::ApricottOutput | AudioKind::ApricottInput => {
            let node = if m.audio_kind == AudioKind::ApricottOutput { "apricott_output" } else { "apricott_input" };
            v.push(meter_prop("meter".into(), "Live level".into(), (ctx.level)(node)));
            // the desktop's master volume
            if let Some(d) = (m.audio_kind == AudioKind::ApricottOutput).then(|| (ctx.device)(node)).flatten() {
                if let Some(vol) = d.volume {
                    let muted = d.mute.unwrap_or(false);
                    let text = if muted { "MUTED".to_string() } else { format!("{:.0}%", vol * 100.0) };
                    v.push(Prop { level: Some((vol / 1.5).clamp(0.0, 1.0)), on: Some(!muted), ..prop("volume", "System volume", text) });
                }
            }
        }
        AudioKind::DeckPage => {
            let p = PageCfg::parse(&m.device_name);
            let (keys, dials) = crate::deck::page_size(m.jacks.iter().map(|j| j.jack_id_num));
            v.push(prop("name", "Page name", p.name.clone()));
            for (i, d) in p.dials.iter().enumerate().take(dials) {
                let l = if d.label.is_empty() { format!("Dial {}", i + 1) } else { d.label.clone() };
                v.push(Prop { level: Some(control::composite_to_pos(d.value)), ..prop(format!("d{i}.value"), l, control::value_text(d.value)) });
            }
            for (i, k) in p.keys.iter().enumerate().take(keys).filter(|(_, k)| k.mode == crate::deck::KeyMode::Toggle) {
                let l = if k.label.is_empty() { format!("Key {}", i + 1) } else { k.label.clone() };
                v.push(Prop { on: Some(k.on), ..prop(format!("k{i}.on"), l, yes_no(k.on)) });
            }
        }
        AudioKind::StreamDeck => {
            let c = DeckCfg::parse(&m.device_name);
            let ok = !(ctx.offline)(m.uid);
            v.push(Prop { on: Some(ok), ..prop("connected", "Connected", if ok { "CONNECTED" } else { "NO DECK" }) });
            v.push(Prop { level: Some(c.brightness as f32 / 100.0), ..prop("brightness", "Brightness", format!("{}%", c.brightness)) });
        }
        _ => {}
    }
    if m.jacks.iter().any(|j| j.signal == crate::jack::SignalKind::Audio) {
        let r = (ctx.routed)(m.uid);
        v.push(prop("routed", "Routed to", if r.is_empty() { "NOTHING".to_string() } else { r }));
    }
    v.push(prop("module", "Module", m.type_name.clone()));
    // the short name: a board column's name, else what the module is
    let board = (m.audio_kind == AudioKind::ControlBoard).then(|| BoardState::parse(&m.device_name, control::board_columns(m.jacks.iter().map(|j| j.jack_id_num))));
    let name = match m.audio_kind {
        AudioKind::AppSource | AudioKind::AppSink if !m.device_label.is_empty() => m.device_label.clone(),
        AudioKind::HardwareInput | AudioKind::HardwareOutput if chosen => (ctx.device_desc)(dev).unwrap_or_else(|| dev.to_string()),
        AudioKind::AppSource | AudioKind::AppSink | AudioKind::VirtualMic | AudioKind::VirtualOutput if chosen => dev.to_string(),
        AudioKind::DeckPage => PageCfg::parse(&m.device_name).name,
        _ => m.type_name.clone(),
    };
    for p in &mut v {
        p.short = match (&board, p.id.split_once('.')) {
            (Some(b), Some(("master", _))) => {
                let _ = b;
                "MASTER".to_string()
            }
            (Some(b), Some((c, _))) if c.starts_with('c') => c[1..].parse::<usize>().ok().and_then(|i| b.columns.get(i)).map(|s| s.name.clone()).unwrap_or_else(|| name.clone()),
            _ => name.clone(),
        };
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn board_publishes_each_column() {
        let mut m = ModuleInstance {
            id: Default::default(),
            type_name: "Control Board 2".into(),
            slot_index: 0,
            jacks: vec![],
            audio_kind: AudioKind::ControlBoard,
            params: vec![],
            stream_id: None,
            device_name: String::new(),
            device_label: String::new(),
            device_port: String::new(),
            uid: 1,
            pos: [0, 0],
            size: crate::module::default_size(),
        };
        for n in [1u8, 2, 11, 12] {
            m.jacks.push(crate::jack::Jack {
                id: Default::default(),
                module_id: Default::default(),
                kind: crate::jack::JackKind::Input,
                label: String::new(),
                offset: [0.0, 0.0],
                jack_id_num: n,
                jack_style: 1,
                signal: Default::default(),
            });
        }
        let no = |_: u64| false;
        let none = |_: &str| None;
        let lv = |_: &str| Some(-12.0f32);
        let dv = |_: &str| None;
        let rt = |_: u64| String::new();
        let p = module_props(&m, &PropCtx { offline: &no, on: &no, device_desc: &none, level: &lv, device: &dv, routed: &rt });
        assert_eq!(p.iter().find(|p| p.id == "c0.meter").unwrap().value, "-12.0 dB");
        let col1 = jack_props(&m, board_data_jack(1), &PropCtx { offline: &no, on: &no, device_desc: &none, level: &lv, device: &dv, routed: &rt });
        assert!(col1.iter().all(|p| p.id.starts_with("c1.")) && !col1.is_empty());
        let ids: Vec<&str> = p.iter().map(|p| p.id.as_str()).collect();
        assert!(ids.contains(&"c1.mute") && ids.contains(&"master.level"));
        assert_eq!(p.iter().find(|p| p.id == "c0.level").unwrap().value, "0.0 dB");
    }
}

#[cfg(test)]
mod script_tests {
    use super::*;

    fn get<'a>(v: &'a [Prop], id: &str) -> &'a Prop {
        v.iter().find(|p| p.id == id).unwrap_or_else(|| panic!("no {id} in {v:?}"))
    }

    #[test]
    fn plain_text_lines() {
        let v = script_props("CPU", "  42%\n\nsecond line\nthird\n", &ScriptStatus::Ok);
        assert_eq!(get(&v, "output").value, "42%");
        assert_eq!(get(&v, "output").label, "CPU");
        assert_eq!(get(&v, "line2").value, "second line");
        assert_eq!(get(&v, "line3").value, "third");
        assert_eq!(get(&v, "status").value, "OK");
        assert_eq!(get(&v, "status").on, Some(true));
    }

    #[test]
    fn json_object() {
        let out = r#"{"text": "23%", "level": 1.7, "temp": "54 C", "fan": {"text": "1200", "level": 0.4, "label": "Fan rpm"}, "vpn": true, "skip": [1]}"#;
        let v = script_props("Sys", out, &ScriptStatus::Exit(2));
        let o = get(&v, "output");
        assert_eq!((o.value.as_str(), o.level), ("23%", Some(1.0)), "level clamped");
        assert_eq!(get(&v, "temp").value, "54 C");
        let f = get(&v, "fan");
        assert_eq!((f.value.as_str(), f.level, f.label.as_str()), ("1200", Some(0.4), "Fan rpm"));
        assert_eq!(get(&v, "vpn").on, Some(true));
        assert!(!v.iter().any(|p| p.id == "skip"), "arrays are left out");
        assert_eq!(get(&v, "status").value, "EXIT 2");
        assert_eq!(get(&v, "status").on, Some(false));
    }

    #[test]
    fn broken_json_is_text_and_sizes_are_capped() {
        let v = script_props("X", "{not json", &ScriptStatus::Ok);
        assert_eq!(get(&v, "output").value, "{not json");
        let many: String = (0..40).map(|i| format!("{}\n", "y".repeat(500 + i))).collect();
        let v = script_props("X", &many, &ScriptStatus::Ok);
        assert_eq!(v.len(), SCRIPT_MAX_PROPS);
        assert_eq!(v.last().unwrap().id, "status");
        assert_eq!(get(&v, "output").value.chars().count(), SCRIPT_MAX_VALUE);
    }
}

#[cfg(test)]
mod system_tests {
    use super::*;
    use crate::control::SystemConfig;

    fn get<'a>(v: &'a [Prop], id: &str) -> &'a Prop {
        v.iter().find(|p| p.id == id).unwrap_or_else(|| panic!("no {id}"))
    }

    #[test]
    fn formats_a_sample() {
        let s = SystemSample {
            cpu: Some(0.234),
            cpus: 8,
            mem: Some((6_100_000_000, 32_000_000_000)),
            swap: Some((0, 0)),
            load: Some(2.0),
            uptime_s: Some(3 * 86400 + 4 * 3600 + 5),
            temps: vec![
                Temp { chip: "acpitz".into(), celsius: 30.0, high: None },
                Temp { chip: "coretemp".into(), celsius: 60.0, high: Some(100.0) },
                Temp { chip: "nvme".into(), celsius: 41.0, high: Some(84.8) },
                Temp { chip: "nvme_2".into(), celsius: 47.0, high: Some(84.8) },
            ],
            net: vec![("eno2".into(), 1_500_000.0, 2_000.0, true), ("docker0".into(), 9e9, 9e9, false), ("wlo1".into(), 500_000.0, 0.0, true)],
            disks: vec![("/".into(), Some((250_000_000_000, 500_000_000_000)))],
        };
        let v = system_props(&s, &SystemConfig::default());
        assert_eq!((get(&v, "cpu").value.as_str(), get(&v, "cpu").level), ("23%", Some(0.234)));
        assert_eq!(get(&v, "cpu_temp").value, "60\u{b0}C", "the CPU chip, not the ACPI zone");
        assert_eq!(get(&v, "cpu_temp").level, Some(0.5));
        assert_eq!(get(&v, "mem").value, "19%");
        assert_eq!(get(&v, "mem_used").value, "6.1 GB");
        assert_eq!(get(&v, "swap").value, "--", "no swap");
        assert_eq!((get(&v, "load").value.as_str(), get(&v, "load").level), ("2.00", Some(0.25)));
        assert_eq!(get(&v, "disk").value, "50%");
        assert_eq!(get(&v, "disk_free").value, "250 GB");
        assert_eq!(get(&v, "drive_temp").value, "47\u{b0}C", "the hottest drive");
        assert!(!v.iter().any(|p| p.id == "gpu_temp"), "no GPU sensor, no GPU value");
        assert_eq!(get(&v, "net_down").value, "2.0 MB/s", "physical interfaces only");
        assert_eq!(get(&v, "net_up").value, "2 KB/s");
        assert_eq!(get(&v, "uptime").value, "3d 4h");
        assert_eq!(get(&v, "temp.nvme_2").value, "47\u{b0}C");
        // one interface and another disk
        let cfg = SystemConfig { net: "docker0".into(), disk: "/home".into(), ..Default::default() };
        let v = system_props(&s, &cfg);
        assert_eq!(get(&v, "net_down").value, "9.0 GB/s");
        assert_eq!(get(&v, "net_down").label, "Net docker0 down");
        assert_eq!(get(&v, "disk").value, "--", "not sampled yet");
    }

    #[test]
    fn acpi_zone_is_the_cpu_fallback() {
        let s = SystemSample { temps: vec![Temp { chip: "acpitz".into(), celsius: 35.0, high: None }], ..Default::default() };
        let v = system_props(&s, &SystemConfig::default());
        assert_eq!(get(&v, "cpu_temp").value, "35\u{b0}C");
        assert_eq!(get(&v, "cpu").value, "--");
    }
}

#[cfg(test)]
mod gpu_tests {
    use super::*;

    #[test]
    fn formats_a_gpu_sample() {
        let g = GpuSample {
            name: Some("NVIDIA GeForce RTX 5080".into()),
            util: Some(0.13),
            mem_util: Some(0.05),
            encoder: Some(0.0),
            decoder: None,
            celsius: Some(55.0),
            slowdown: Some(90.0),
            vram: Some((1364 << 20, 16303 << 20)),
            watts: Some(30.2),
            watts_limit: Some(360.0),
            fan: Some(0.0),
            clock_mhz: Some(1110),
            mem_clock_mhz: Some(405),
            error: None,
        };
        let v = gpu_props(&g);
        let get = |id: &str| v.iter().find(|p| p.id == id).unwrap();
        assert_eq!((get("gpu").value.as_str(), get("gpu").level), ("13%", Some(0.13)));
        assert_eq!(get("gpu_temp").value, "55\u{b0}C");
        assert_eq!(get("gpu_temp").level, Some(0.5), "20 C to the slowdown point");
        assert_eq!(get("vram").value, "8%");
        assert_eq!(get("vram_used").value, "1.4 GB");
        assert_eq!(get("power").value, "30 W");
        assert!((get("power").level.unwrap() - 30.2 / 360.0).abs() < 1e-6);
        assert_eq!(get("clock").value, "1110 MHz");
        assert_eq!(get("decoder").value, "--");
        assert_eq!((get("name").value.as_str(), get("name").on), ("NVIDIA GeForce RTX 5080", Some(true)));
        // nothing to read
        let v = gpu_props(&GpuSample { error: Some("NO GPU 1".into()), ..Default::default() });
        let n = v.iter().find(|p| p.id == "name").unwrap();
        assert_eq!((n.value.as_str(), n.on), ("NO GPU 1", Some(false)));
        assert_eq!(v[0].value, "--");
    }
}
