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
            v.push(prop("name", "Page name", p.name.clone()));
            for (i, d) in p.dials.iter().enumerate() {
                let l = if d.label.is_empty() { format!("Dial {}", i + 1) } else { d.label.clone() };
                v.push(Prop { level: Some(control::composite_to_pos(d.value)), ..prop(format!("d{i}.value"), l, control::value_text(d.value)) });
            }
            for (i, k) in p.keys.iter().enumerate().filter(|(_, k)| k.mode == crate::deck::KeyMode::Toggle) {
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
