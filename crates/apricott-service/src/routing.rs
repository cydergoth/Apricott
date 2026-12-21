//! Turns the rack's modules and cables into the PipeWire patch. No PipeWire calls here.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use apricott_common::cable::Cable;
use apricott_common::id::{CableId, JackId, ModuleId};
use apricott_common::jack::{JackKind, SignalKind};
use apricott_common::control;
use apricott_common::module::{AudioKind, ModuleInstance};
use apricott_sm::graph::{VIRTUAL_INPUT, VIRTUAL_OUTPUT};
use apricott_sm::patch::{AppRule, End, EndKind, Patch, VirtualDevice, Wire};
use slotmap::SlotMap;

// Internal routes of routing-only modules: (input jack, output jack), plus an
// optional notice. Jack 1 is left, jack 2 right.
fn internal_routes(type_name: &str) -> Option<(Vec<(u8, u8)>, Option<&'static str>)> {
    let n = mix_split_size(type_name)?;
    let mut r = Vec::new();
    if type_name.starts_with("Splitter") {
        // L IN (1) -> every L out, R IN (2) -> every R out; out pair k
        // (0-based) is jacks 3 + 2k (L), 4 + 2k (R)
        for k in 0..n {
            r.push((1, 3 + 2 * k));
            r.push((2, 4 + 2 * k));
        }
    } else {
        // input pair k is jacks 1 + 2k (L), 2 + 2k (R); summed into
        // L OUT (2n + 1), R OUT (2n + 2)
        for k in 0..n {
            r.push((1 + 2 * k, 2 * n + 1));
            r.push((2 + 2 * k, 2 * n + 2));
        }
    }
    Some((r, None))
}

// Pairs of a Mixer / Splitter.
fn mix_split_size(type_name: &str) -> Option<u8> {
    match type_name {
        "Mixer" | "Splitter" => Some(2),
        "Mixer 4" | "Splitter 4" => Some(4),
        "Mixer 8" | "Splitter 8" => Some(8),
        _ => None,
    }
}

// An app module with no app chosen yet has device "default" or "".
fn app_of(m: &ModuleInstance) -> Option<&str> {
    let d = m.device_name.trim();
    (!d.is_empty() && d != "default").then_some(d)
}

fn device_of(m: &ModuleInstance) -> &str {
    let d = m.device_name.trim();
    if d.is_empty() { "default" } else { d }
}

fn channel_of(jack_num: u8) -> u8 {
    jack_num.saturating_sub(1)
}

/// node.name of an Amplifier's device.
pub fn amp_name(uid: u64) -> String {
    format!("apricott_amp_{uid}")
}

/// A switch module's hidden path device k (0 = gate / A, 1 = B).
pub fn gate_dev(uid: u64, k: u8) -> String {
    format!("apricott_amp_{uid}_g{k}")
}

// Switches never relink. Each path is a hidden device that stays linked and
// switching sets its volume to 0 or 1. Relinking devices on different clocks
// makes the audio sound robotic.
// Paths an input jack feeds: (device, channel).
fn switch_in(t: &ModuleInstance, num: u8) -> Vec<(String, u8)> {
    let (g0, g1) = (gate_dev(t.uid, 0), gate_dev(t.uid, 1));
    match (t.type_name.as_str(), num) {
        ("Key Gate", 1 | 2) => vec![(g0, num - 1)],
        ("A/B Switch", 1 | 2) => vec![(g0, num - 1), (g1, num - 1)],
        ("A/B Selector", 1 | 2) => vec![(g0, num - 1)],
        ("A/B Selector", 3 | 4) => vec![(g1, num - 3)],
        _ => vec![],
    }
}

// Paths an output jack carries: (device, channel).
fn switch_out(m: &ModuleInstance, num: u8) -> Vec<(String, u8)> {
    let (g0, g1) = (gate_dev(m.uid, 0), gate_dev(m.uid, 1));
    match (m.type_name.as_str(), num) {
        ("Key Gate", 3 | 4) => vec![(g0, num - 3)],
        ("A/B Switch", 3 | 4) => vec![(g0, num - 3)],
        ("A/B Switch", 5 | 6) => vec![(g1, num - 5)],
        ("A/B Selector", 5 | 6) => vec![(g0, num - 5), (g1, num - 5)],
        _ => vec![],
    }
}

// Path devices of a switch and their volume in its state.
fn switch_gates(m: &ModuleInstance, on: bool) -> Vec<(String, f32)> {
    let v = |b: bool| if b { 1.0 } else { 0.0 };
    match m.type_name.as_str() {
        "Key Gate" => vec![(gate_dev(m.uid, 0), v(on))],
        "A/B Switch" | "A/B Selector" => vec![(gate_dev(m.uid, 0), v(!on)), (gate_dev(m.uid, 1), v(on))],
        _ => vec![],
    }
}

/// An Amplifier's gain (linear), stored in its device_name; 1.0 if unset.
pub fn amp_gain(m: &ModuleInstance) -> f32 {
    m.device_name.trim().parse::<f32>().ok().filter(|g| g.is_finite()).unwrap_or(1.0).clamp(0.0, 2.0)
}

/// node.name of a Control Board column's fader device (column 9 = master).
pub fn board_dev(uid: u64, col: u8) -> String {
    if col == control::MASTER_COL {
        format!("apricott_amp_{uid}_m")
    } else {
        format!("apricott_amp_{uid}_c{col}")
    }
}

/// Columns of a Control Board module.
pub fn board_cols(m: &ModuleInstance) -> usize {
    control::board_columns(m.jacks.iter().map(|j| j.jack_id_num))
}

/// Does this board have a master section (Control Board 1 doesn't)?
pub fn board_has_master(m: &ModuleInstance) -> bool {
    m.jacks.iter().any(|j| control::board_role(j.jack_id_num).0 == control::MASTER_COL)
}

/// Fader volumes of a Control Board as stored (mute = silent): (device, gain).
pub fn board_volumes(m: &ModuleInstance) -> Vec<(String, f32)> {
    let b = control::BoardState::parse(&m.device_name, board_cols(m));
    let mut v: Vec<(String, f32)> = b
        .columns
        .iter()
        .enumerate()
        .map(|(c, s)| (board_dev(m.uid, c as u8), if s.cur().mute { 0.0 } else { control::pos_to_gain(s.cur().level) }))
        .collect();
    if board_has_master(m) {
        v.push((board_dev(m.uid, control::MASTER_COL), control::pos_to_gain(b.master)));
    }
    v
}

/// node.name of a Virtual Mic / Virtual Output module's device.
pub fn vdev_name(uid: u64) -> String {
    format!("apricott_vdev_{uid}")
}

// The name a Virtual Mic / Output module's device shows in apps.
fn vdev_description(m: &ModuleInstance) -> String {
    let d = m.device_name.trim();
    if d.is_empty() || d == "default" {
        if m.audio_kind == AudioKind::VirtualMic { "Virtual Mic".into() } else { "Virtual Output".into() }
    } else {
        d.to_string()
    }
}

// Walks audio from an output jack through cables and routing modules,
// collecting the wires it ends up needing.
struct Walk<'a> {
    modules: &'a SlotMap<ModuleId, ModuleInstance>,
    jack_owner: &'a HashMap<JackId, (ModuleId, u8)>,
    from_out: &'a HashMap<JackId, Vec<JackId>>,
    wires: BTreeSet<Wire>,
    notices: BTreeSet<String>,
}

impl Walk<'_> {
    fn wire(&mut self, from: &End, kind: EndKind, name: String, channel: u8) {
        self.wires.insert(Wire { from: from.clone(), to: End { kind, name, channel } });
    }

    fn follow(&mut self, out_jack: JackId, from: &End, visited: &mut HashSet<JackId>) {
        let (modules, jack_owner, from_out) = (self.modules, self.jack_owner, self.from_out);
        for in_jack in from_out.get(&out_jack).into_iter().flatten() {
            let Some(&(tm, num)) = jack_owner.get(in_jack) else { continue };
            let Some(t) = modules.get(tm) else { continue };
            match t.audio_kind {
                AudioKind::HardwareOutput => self.wire(from, EndKind::Device, device_of(t).into(), channel_of(num)),
                _ if t.type_name == "Amplifier" => {
                    // amp inputs are jacks 1/2, they land on its hidden device
                    if num <= 2 {
                        self.wire(from, EndKind::Device, amp_name(t.uid), channel_of(num));
                    }
                }
                AudioKind::ControlBoard => {
                    // only a column's L IN / R IN go to its fader device
                    let (col, role) = control::board_role(num);
                    if col != control::MASTER_COL && (role == control::ROLE_IN_L || role == control::ROLE_IN_R) {
                        self.wire(from, EndKind::Device, board_dev(t.uid, col), role - control::ROLE_IN_L);
                    }
                }
                AudioKind::Switch => {
                    for (dev, ch) in switch_in(t, num) {
                        self.wire(from, EndKind::Device, dev, ch);
                    }
                }
                AudioKind::VirtualMic => self.wire(from, EndKind::Device, vdev_name(t.uid), channel_of(num)),
                AudioKind::ApricottInput => self.wire(from, EndKind::Device, VIRTUAL_INPUT.into(), channel_of(num)),
                AudioKind::AppSink => match app_of(t) {
                    Some(app) => self.wire(from, EndKind::App, app.into(), channel_of(num)),
                    None => {
                        self.notices.insert("App Sink: choose which app it feeds".into());
                    }
                },
                _ => match internal_routes(&t.type_name) {
                    Some((routes, note)) => {
                        if let Some(n) = note {
                            self.notices.insert(n.into());
                        }
                        let outs = routes.iter().filter(|&&(i, _)| i == num).map(|&(_, o)| o);
                        for o in outs {
                            let Some(out) = t.jacks.iter().find(|j| j.jack_id_num == o && j.kind == JackKind::Output)
                            else {
                                continue;
                            };
                            if visited.insert(out.id) {
                                self.follow(out.id, from, visited);
                            }
                        }
                    }
                    None => {
                        self.notices.insert(format!("{}: this module doesn't pass audio yet", t.type_name));
                    }
                },
            }
        }
    }
}

// Ports chosen on Hardware Inputs, by device. Two modules on one card can't
// both have their way: the top one wins, the other gets a notice.
fn input_ports(modules: &SlotMap<ModuleId, ModuleInstance>, notices: &mut BTreeSet<String>) -> BTreeMap<String, String> {
    let mut mods: Vec<&ModuleInstance> = modules
        .values()
        .filter(|m| m.audio_kind == AudioKind::HardwareInput && !m.device_port.is_empty() && device_of(m) != "default")
        .collect();
    mods.sort_by_key(|m| (m.pos[1], m.pos[0], m.uid));
    let mut ports: BTreeMap<String, String> = BTreeMap::new();
    for m in mods {
        match ports.get(device_of(m)) {
            Some(p) if *p != m.device_port => {
                notices.insert("Hardware Input: two modules pick different ports on one card, the top one is used".into());
            }
            Some(_) => {}
            None => {
                ports.insert(device_of(m).to_string(), m.device_port.clone());
            }
        }
    }
    ports
}

pub fn build_patch(
    modules: &SlotMap<ModuleId, ModuleInstance>,
    cables: &SlotMap<CableId, Cable>,
    switches_on: &BTreeSet<u64>,
) -> (Patch, Vec<String>) {
    let mut jack_owner: HashMap<JackId, (ModuleId, u8)> = HashMap::new();
    // audio jacks only, control and data cables never carry sound
    for (mid, m) in modules {
        for j in m.jacks.iter().filter(|j| j.signal == SignalKind::Audio) {
            jack_owner.insert(j.id, (mid, j.jack_id_num));
        }
    }
    let mut from_out: HashMap<JackId, Vec<JackId>> = HashMap::new();
    for (_, c) in cables {
        from_out.entry(c.from_jack).or_default().push(c.to_jack);
    }

    let mut walk = Walk {
        modules,
        jack_owner: &jack_owner,
        from_out: &from_out,
        wires: BTreeSet::new(),
        notices: BTreeSet::new(),
    };

    // Control Boards: every column's fader device feeds the master's; the
    // column OUT jacks carry the column, the master OUT jacks the sum.
    for m in modules.values().filter(|m| m.audio_kind == AudioKind::ControlBoard) {
        let master = board_dev(m.uid, control::MASTER_COL);
        for c in (0..board_cols(m) as u8).filter(|_| board_has_master(m)) {
            for ch in 0..2 {
                walk.wires.insert(Wire::new((EndKind::Device, &board_dev(m.uid, c), ch), (EndKind::Device, &master, ch)));
            }
        }
        for j in m.jacks.iter().filter(|j| j.kind == JackKind::Output) {
            let (col, role) = control::board_role(j.jack_id_num);
            if role != control::ROLE_OUT_L && role != control::ROLE_OUT_R {
                continue;
            }
            let from = End { kind: EndKind::Device, name: board_dev(m.uid, col), channel: role - control::ROLE_OUT_L };
            let mut visited = HashSet::from([j.id]);
            walk.follow(j.id, &from, &mut visited);
        }
    }

    // Switches: each path device feeds the outputs it carries.
    for m in modules.values().filter(|m| m.audio_kind == AudioKind::Switch) {
        for j in m.jacks.iter().filter(|j| j.kind == JackKind::Output && j.signal == SignalKind::Audio) {
            for (dev, ch) in switch_out(m, j.jack_id_num) {
                let from = End { kind: EndKind::Device, name: dev, channel: ch };
                let mut visited = HashSet::from([j.id]);
                walk.follow(j.id, &from, &mut visited);
            }
        }
    }

    let mut app_sources: BTreeSet<String> = BTreeSet::new();
    let mut app_sinks: BTreeSet<String> = BTreeSet::new();
    for (_, m) in modules {
        let start = match m.audio_kind {
            AudioKind::AppSource => match app_of(m) {
                Some(app) => {
                    app_sources.insert(app.to_string());
                    Some((EndKind::App, app.to_string()))
                }
                None => {
                    walk.notices.insert("App Source: choose which app it carries".into());
                    None
                }
            },
            AudioKind::HardwareInput => Some((EndKind::Device, device_of(m).to_string())),
            AudioKind::ApricottOutput => Some((EndKind::Device, VIRTUAL_OUTPUT.to_string())),
            AudioKind::VirtualOutput => Some((EndKind::Device, vdev_name(m.uid))),
            _ if m.type_name == "Amplifier" => Some((EndKind::Device, amp_name(m.uid))),
            AudioKind::AppSink => {
                if let Some(app) = app_of(m) {
                    app_sinks.insert(app.to_string());
                }
                None
            }
            _ => None,
        };
        let Some((kind, name)) = start else { continue };
        for j in m.jacks.iter().filter(|j| j.kind == JackKind::Output && j.signal == SignalKind::Audio) {
            let ch = if m.type_name == "Amplifier" { channel_of(j.jack_id_num.saturating_sub(2)) } else { channel_of(j.jack_id_num) };
            let from = End { kind, name: name.clone(), channel: ch };
            let mut visited = HashSet::from([j.id]);
            walk.follow(j.id, &from, &mut visited);
        }
    }

    let Walk { wires, mut notices, .. } = walk;

    // Apps placed in the rack but not cabled anywhere are silent on purpose.
    // The desktop's own sounds are never silenced.
    let wired_from: BTreeSet<&str> =
        wires.iter().filter(|w| w.from.kind == EndKind::App).map(|w| w.from.name.as_str()).collect();
    let wired_to: BTreeSet<&str> =
        wires.iter().filter(|w| w.to.kind == EndKind::App).map(|w| w.to.name.as_str()).collect();
    let mut rules: BTreeMap<String, AppRule> = BTreeMap::new();
    for app in app_sources.iter().filter(|a| !wired_from.contains(a.as_str())) {
        rules
            .entry(app.clone())
            .or_insert_with(|| AppRule { matcher: app.clone(), outputs: None, inputs: None })
            .outputs = Some(vec![]);
    }
    for app in app_sinks.iter().filter(|a| !wired_to.contains(a.as_str())) {
        rules
            .entry(app.clone())
            .or_insert_with(|| AppRule { matcher: app.clone(), outputs: None, inputs: None })
            .inputs = Some(vec![]);
    }

    // Apricott Out carries apps without their own App Source, Apricott In feeds
    // apps without their own App Sink. Without them in the rack, say so.
    let has_kind = |k: AudioKind| modules.values().any(|m| m.audio_kind == k);
    if !has_kind(AudioKind::ApricottOutput) {
        notices.insert("No Apricott Output in the rack: apps without their own App Source are silent".into());
    }
    if !has_kind(AudioKind::ApricottInput) {
        notices.insert("No Apricott Input in the rack: apps without their own App Sink hear nothing".into());
    }

    let virtual_devices = modules
        .values()
        .filter(|m| matches!(m.audio_kind, AudioKind::VirtualMic | AudioKind::VirtualOutput))
        .map(|m| VirtualDevice {
            name: vdev_name(m.uid),
            description: vdev_description(m),
            sink: m.audio_kind == AudioKind::VirtualOutput,
            volume: None,
        })
        .chain(modules.values().filter(|m| m.type_name == "Amplifier").map(|m| VirtualDevice {
            name: amp_name(m.uid),
            description: "Apricott Amp".into(),
            sink: true,
            volume: Some(amp_gain(m)),
        }))
        .chain(modules.values().filter(|m| m.audio_kind == AudioKind::Switch).flat_map(|m| {
            switch_gates(m, switches_on.contains(&m.uid)).into_iter().map(|(name, vol)| VirtualDevice {
                name,
                description: "Apricott Switch".into(),
                sink: true,
                volume: Some(vol),
            })
        }))
        .chain(modules.values().filter(|m| m.audio_kind == AudioKind::ControlBoard).flat_map(|m| {
            board_volumes(m).into_iter().map(|(name, gain)| VirtualDevice {
                name,
                description: "Apricott Fader".into(),
                sink: true,
                volume: Some(gain),
            })
        }))
        .collect();
    let input_ports = input_ports(modules, &mut notices);
    // Apricott Output's VOL wired: the rack applies the desktop's volume, so the
    // device keeps its own out
    let output_volume_elsewhere = modules.values().filter(|m| m.audio_kind == AudioKind::ApricottOutput).any(|m| {
        m.jacks
            .iter()
            .filter(|j| j.jack_id_num == apricott_common::control::OUTPUT_VOL)
            .any(|j| cables.values().any(|c| c.from_jack == j.id))
    });
    let patch = Patch {
        output_volume_elsewhere,
        virtual_devices,
        default_output: Some(VIRTUAL_OUTPUT.into()),
        default_input: Some(VIRTUAL_INPUT.into()),
        app: rules.into_values().collect(),
        wire: wires.into_iter().collect(),
        input_ports,
    };
    (patch, notices.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use apricott_common::jack::Jack;

    struct Rack {
        modules: SlotMap<ModuleId, ModuleInstance>,
        cables: SlotMap<CableId, Cable>,
        jacks: SlotMap<JackId, ()>,
    }

    impl Rack {
        fn new() -> Self {
            Rack { modules: SlotMap::with_key(), cables: SlotMap::with_key(), jacks: SlotMap::with_key() }
        }
        // jacks: (jack_id_num, is_output)
        fn module(&mut self, type_name: &str, kind: AudioKind, device: &str, jacks: &[(u8, bool)]) -> ModuleId {
            let ids: Vec<JackId> = jacks.iter().map(|_| self.jacks.insert(())).collect();
            self.modules.insert_with_key(|id| ModuleInstance {
                id,
                type_name: type_name.into(),
                slot_index: 0,
                jacks: jacks
                    .iter()
                    .zip(&ids)
                    .map(|((num, out), jid)| Jack {
                        id: *jid,
                        module_id: id,
                        kind: if *out { JackKind::Output } else { JackKind::Input },
                        label: String::new(),
                        offset: [0.0, 0.0],
                        jack_id_num: *num,
                        jack_style: 1,
                        signal: Default::default(),
                    })
                    .collect(),
                audio_kind: kind,
                params: vec![],
                stream_id: None,
                device_name: device.into(),
                device_label: String::new(),
                device_port: String::new(),
                uid: 0,
                pos: [0, 0],
                size: apricott_common::module::default_size(),
            })
        }
        fn app_source(&mut self, app: &str) -> ModuleId {
            self.module("App Source", AudioKind::AppSource, app, &[(1, true), (2, true)])
        }
        fn app_sink(&mut self, app: &str) -> ModuleId {
            self.module("App Sink", AudioKind::AppSink, app, &[(1, false), (2, false)])
        }
        fn hw_out(&mut self, dev: &str) -> ModuleId {
            self.module("Hardware Output", AudioKind::HardwareOutput, dev, &[(1, false), (2, false)])
        }
        fn hw_in(&mut self, dev: &str) -> ModuleId {
            self.module("Hardware Input", AudioKind::HardwareInput, dev, &[(1, true), (2, true)])
        }
        fn splitter(&mut self) -> ModuleId {
            self.module(
                "Splitter",
                AudioKind::LuaProcessor,
                "default",
                &[(1, false), (2, false), (3, true), (4, true), (5, true), (6, true)],
            )
        }
        fn mixer(&mut self) -> ModuleId {
            self.module(
                "Mixer",
                AudioKind::LuaProcessor,
                "default",
                &[(1, false), (2, false), (3, false), (4, false), (5, true), (6, true)],
            )
        }
        fn amp(&mut self) -> ModuleId {
            self.module("Amplifier", AudioKind::LuaProcessor, "default", &[(1, false), (2, false), (3, true), (4, true)])
        }
        fn jack(&self, m: ModuleId, num: u8) -> JackId {
            self.modules[m].jacks.iter().find(|j| j.jack_id_num == num).unwrap().id
        }
        fn cable(&mut self, a: ModuleId, an: u8, b: ModuleId, bn: u8) {
            let (f, t) = (self.jack(a, an), self.jack(b, bn));
            self.cables.insert_with_key(|id| Cable { id, from_jack: f, to_jack: t, color_index: 0 });
        }
        // Stereo cable pair L->L, R->R.
        fn stereo(&mut self, a: ModuleId, al: u8, b: ModuleId, bl: u8) {
            self.cable(a, al, b, bl);
            self.cable(a, al + 1, b, bl + 1);
        }
        fn build(&self) -> (Patch, Vec<String>) {
            build_patch(&self.modules, &self.cables, &Default::default())
        }
    }

    use EndKind::{App, Device};
    fn w(from: (EndKind, &str, u8), to: (EndKind, &str, u8)) -> Wire {
        Wire::new(from, to)
    }

    #[test]
    fn mix_split_routes() {
        let (m8, _) = internal_routes("Mixer 8").unwrap();
        assert_eq!(m8.len(), 16);
        assert!(m8.contains(&(15, 17)) && m8.contains(&(16, 18)) && m8.contains(&(1, 17)));
        let (s4, _) = internal_routes("Splitter 4").unwrap();
        assert_eq!(s4, vec![(1, 3), (2, 4), (1, 5), (2, 6), (1, 7), (2, 8), (1, 9), (2, 10)]);
        let (m2, _) = internal_routes("Mixer").unwrap();
        assert_eq!(m2, vec![(1, 5), (2, 6), (3, 5), (4, 6)]);
    }

    #[test]
    fn empty_rack() {
        let (p, n) = Rack::new().build();
        assert_eq!(p.default_output.as_deref(), Some("apricott_output"));
        assert_eq!(p.default_input.as_deref(), Some("apricott_input"));
        assert!(p.wire.is_empty() && p.app.is_empty());
        assert_eq!(n.len(), 2);
        assert!(n.iter().any(|l| l.contains("No Apricott Output")));
    }

    #[test]
    fn default_patch() {
        let mut r = Rack::new();
        let ao = r.module("Apricott Output", AudioKind::ApricottOutput, "", &[(1, true), (2, true)]);
        let ho = r.hw_out("default");
        let hi = r.hw_in("default");
        let ai = r.module("Apricott Input", AudioKind::ApricottInput, "", &[(1, false), (2, false)]);
        r.stereo(ao, 1, ho, 1);
        r.stereo(hi, 1, ai, 1);
        let (p, n) = r.build();
        let mut want = vec![
            w((Device, "apricott_output", 0), (Device, "default", 0)),
            w((Device, "apricott_output", 1), (Device, "default", 1)),
            w((Device, "default", 0), (Device, "apricott_input", 0)),
            w((Device, "default", 1), (Device, "apricott_input", 1)),
        ];
        want.sort();
        assert_eq!(p.wire, want);
        assert!(n.is_empty());
    }

    #[test]
    fn apricott_input_mix() {
        let mut r = Rack::new();
        let (mic, game, mx, ai) = (r.hw_in("elgato"), r.app_source("game"), r.mixer(), r.module("Apricott Input", AudioKind::ApricottInput, "", &[(1, false), (2, false)]));
        r.stereo(mic, 1, mx, 1);
        r.stereo(game, 1, mx, 3);
        r.stereo(mx, 5, ai, 1);
        let (p, _) = r.build();
        assert!(p.wire.contains(&w((Device, "elgato", 0), (Device, "apricott_input", 0))));
        assert!(p.wire.contains(&w((App, "game", 1), (Device, "apricott_input", 1))));
        assert_eq!(p.wire.iter().filter(|x| x.to.name == "apricott_input").count(), 4);
    }

    #[test]
    fn apricott_output_vol_wired_moves_its_volume_into_the_rack() {
        let mut r = Rack::new();
        let ao = r.module("Apricott Output", AudioKind::ApricottOutput, "", &[(1, true), (2, true), (10, true)]);
        let gate = r.module("Key Gate", AudioKind::Switch, "", &[(9, false)]);
        assert!(!r.build().0.output_volume_elsewhere, "VOL unwired: the device applies its own volume");
        r.cable(ao, apricott_common::control::OUTPUT_VOL, gate, 9);
        assert!(r.build().0.output_volume_elsewhere);
    }

    #[test]
    fn uncabled_apricott_output() {
        let mut r = Rack::new();
        r.module("Apricott Output", AudioKind::ApricottOutput, "", &[(1, true), (2, true)]);
        let (p, _) = r.build();
        assert!(!p.wire.iter().any(|x| x.from.name == "apricott_output"));
    }

    #[test]
    fn apricott_output_to_device() {
        let mut r = Rack::new();
        let (ao, hp) = (r.module("Apricott Output", AudioKind::ApricottOutput, "", &[(1, true), (2, true)]), r.hw_out("fosi"));
        r.stereo(ao, 1, hp, 1);
        let (p, _) = r.build();
        assert!(p.wire.contains(&w((Device, "apricott_output", 0), (Device, "fosi", 0))));
        assert!(!p.wire.iter().any(|x| x.to.name == "apricott_input")); // no hidden wiring
    }

    #[test]
    fn app_to_default_device() {
        let mut r = Rack::new();
        let (a, o) = (r.app_source("firefox"), r.hw_out("default"));
        r.cable(a, 1, o, 1);
        let (p, _) = r.build();
        assert_eq!(p.wire, vec![w((App, "firefox", 0), (Device, "default", 0))]);
    }

    #[test]
    fn app_to_device() {
        let mut r = Rack::new();
        let (a, o) = (r.app_source("firefox"), r.hw_out("fosi"));
        r.stereo(a, 1, o, 1);
        let (p, _) = r.build();
        assert_eq!(p.wire, vec![w((App, "firefox", 0), (Device, "fosi", 0)), w((App, "firefox", 1), (Device, "fosi", 1))]);
        assert!(p.app.is_empty());
    }

    #[test]
    fn amp_into_splitter() {
        // Game -> Amplifier -> Splitter -> headphones + speakers
        let mut r = Rack::new();
        let (g, amp, sp, hp, spk) = (r.app_source("ReadyOrNot"), r.amp(), r.splitter(), r.hw_out("hp"), r.hw_out("spk"));
        r.modules[amp].uid = 5;
        r.modules[amp].device_name = "1.5".into();
        r.stereo(g, 1, amp, 1);
        r.stereo(amp, 3, sp, 1);
        r.stereo(sp, 3, hp, 1); // A L / A R
        r.stereo(sp, 5, spk, 1); // B L / B R
        let (p, n) = r.build();
        let amp_dev = "apricott_amp_5";
        assert_eq!(
            p.wire,
            vec![
                w((App, "ReadyOrNot", 0), (Device, amp_dev, 0)),
                w((App, "ReadyOrNot", 1), (Device, amp_dev, 1)),
                w((Device, amp_dev, 0), (Device, "hp", 0)),
                w((Device, amp_dev, 0), (Device, "spk", 0)),
                w((Device, amp_dev, 1), (Device, "hp", 1)),
                w((Device, amp_dev, 1), (Device, "spk", 1)),
            ]
        );
        let v = p.virtual_devices.iter().find(|v| v.name == amp_dev).unwrap();
        assert_eq!(v.volume, Some(1.5));
        assert!(!n.iter().any(|l| l.starts_with("Amplifier")));
    }

    #[test]
    fn mixer_into_app_sink() {
        // mic + game -> 2-way mix -> Discord's input
        let mut r = Rack::new();
        let (mic, g, mx, dc) = (r.hw_in("elgato"), r.app_source("game"), r.mixer(), r.app_sink("discord"));
        r.stereo(mic, 1, mx, 1); // IN1/IN2
        r.stereo(g, 1, mx, 3); // IN3/IN4
        r.stereo(mx, 5, dc, 1);
        let (p, _) = r.build();
        assert_eq!(
            p.wire,
            vec![
                w((App, "game", 0), (App, "discord", 0)),
                w((App, "game", 1), (App, "discord", 1)),
                w((Device, "elgato", 0), (App, "discord", 0)),
                w((Device, "elgato", 1), (App, "discord", 1)),
            ]
        );
    }

    #[test]
    fn uncabled_apps_are_muted() {
        let mut r = Rack::new();
        r.app_source("spotify");
        r.app_sink("discord");
        let (p, _) = r.build();
        assert_eq!(p.app.len(), 2);
        let disc = p.app.iter().find(|a| a.matcher == "discord").unwrap();
        assert_eq!((disc.outputs.clone(), disc.inputs.clone()), (None, Some(vec![])));
        let spot = p.app.iter().find(|a| a.matcher == "spotify").unwrap();
        assert_eq!((spot.outputs.clone(), spot.inputs.clone()), (Some(vec![]), None));
    }

    #[test]
    fn app_module_without_app() {
        let mut r = Rack::new();
        let (a, o) = (r.app_source("default"), r.hw_out("fosi"));
        r.stereo(a, 1, o, 1);
        let (p, n) = r.build();
        assert!(p.wire.is_empty() && p.app.is_empty());
        assert!(n.contains(&"App Source: choose which app it carries".to_string()));
    }

    #[test]
    fn device_to_device() {
        let mut r = Rack::new();
        let (mic, hp) = (r.hw_in("elgato"), r.hw_out("fosi"));
        r.stereo(mic, 1, hp, 1);
        let (p, _) = r.build();
        let ws = &p.wire;
        assert_eq!(ws.len(), 2);
        assert!(ws.iter().all(|x| x.from.kind == Device && x.to.kind == Device));
    }

    #[test]
    fn switch_by_volume() {
        let mut r = Rack::new();
        let (a, sw, x, y) = (
            r.app_source("game"),
            r.module("A/B Switch", AudioKind::Switch, "", &[(1, false), (2, false), (3, true), (4, true), (5, true), (6, true)]),
            r.hw_out("hp"),
            r.hw_out("spk"),
        );
        r.modules[sw].uid = 7;
        r.stereo(a, 1, sw, 1);
        r.stereo(sw, 3, x, 1);
        r.stereo(sw, 5, y, 1);
        let (off, _) = build_patch(&r.modules, &r.cables, &Default::default());
        let on: BTreeSet<u64> = [7].into_iter().collect();
        let (onp, _) = build_patch(&r.modules, &r.cables, &on);
        // same links either way, flipping a switch never relinks
        assert_eq!(off.wire, onp.wire);
        assert!(off.wire.contains(&w((App, "game", 0), (Device, "apricott_amp_7_g0", 0))));
        assert!(off.wire.contains(&w((Device, "apricott_amp_7_g0", 0), (Device, "hp", 0))));
        assert!(off.wire.contains(&w((Device, "apricott_amp_7_g1", 1), (Device, "spk", 1))));
        let vol = |p: &Patch, n: &str| p.virtual_devices.iter().find(|v| v.name == n).unwrap().volume.unwrap();
        assert_eq!((vol(&off, "apricott_amp_7_g0"), vol(&off, "apricott_amp_7_g1")), (1.0, 0.0));
        assert_eq!((vol(&onp, "apricott_amp_7_g0"), vol(&onp, "apricott_amp_7_g1")), (0.0, 1.0));
    }

    #[test]
    fn key_gate_into_virtual_mic() {
        let mut r = Rack::new();
        let mic = r.hw_in("elgato");
        let gate = r.module("Key Gate", AudioKind::Switch, "hold|Ctrl+F", &[(1, false), (2, false), (3, true), (4, true)]);
        let vm = r.module("Virtual Mic", AudioKind::VirtualMic, "Discord Mix", &[(1, false), (2, false)]);
        r.modules[gate].uid = 3;
        r.modules[vm].uid = 9;
        r.stereo(mic, 1, gate, 1);
        r.stereo(gate, 3, vm, 1);
        let (p, _) = build_patch(&r.modules, &r.cables, &Default::default());
        assert!(p.wire.contains(&w((Device, "elgato", 0), (Device, "apricott_amp_3_g0", 0))));
        assert!(p.wire.contains(&w((Device, "apricott_amp_3_g0", 0), (Device, "apricott_vdev_9", 0))));
        let v = p.virtual_devices.iter().find(|v| v.name == "apricott_vdev_9").unwrap();
        assert_eq!((v.description.as_str(), v.sink), ("Discord Mix", false));
        assert_eq!(p.virtual_devices.iter().find(|v| v.name == "apricott_amp_3_g0").unwrap().volume, Some(0.0));
        let (p2, _) = build_patch(&r.modules, &r.cables, &[3].into_iter().collect());
        assert_eq!(p2.wire, p.wire);
        assert_eq!(p2.virtual_devices.iter().find(|v| v.name == "apricott_amp_3_g0").unwrap().volume, Some(1.0));
    }

    #[test]
    fn control_board_master() {
        let mut r = Rack::new();
        // a 1-column board: column 0 in/out + master out, control jacks
        let board = r.module(
            "Control Board 1",
            AudioKind::ControlBoard,
            "",
            &[(1, false), (2, false), (3, true), (4, true), (5, false), (93, true), (94, true), (99, false)],
        );
        r.modules[board].uid = 4;
        let mut st = control::BoardState::parse("", 1);
        st.columns[0].cur_mut().level = 0.0; // silent
        st.columns[0].cur_mut().mute = false;
        r.modules[board].device_name = st.to_json();
        let (g, hp, spk) = (r.app_source("game"), r.hw_out("hp"), r.hw_out("spk"));
        r.stereo(g, 1, board, 1);
        r.stereo(board, 93, hp, 1);
        r.stereo(board, 3, spk, 1);
        let (p, n) = r.build();
        assert!(n.iter().all(|l| !l.contains("Control Board")), "{n:?}");
        assert!(p.wire.contains(&w((App, "game", 0), (Device, "apricott_amp_4_c0", 0))));
        assert!(p.wire.contains(&w((Device, "apricott_amp_4_c0", 1), (Device, "apricott_amp_4_m", 1))));
        assert!(p.wire.contains(&w((Device, "apricott_amp_4_m", 0), (Device, "hp", 0))));
        assert!(p.wire.contains(&w((Device, "apricott_amp_4_c0", 0), (Device, "spk", 0))));
        let vol = |name: &str| p.virtual_devices.iter().find(|v| v.name == name).unwrap().volume.unwrap();
        assert_eq!(vol("apricott_amp_4_c0"), 0.0);
        assert!((vol("apricott_amp_4_m") - 1.0).abs() < 1e-5);
    }

    #[test]
    fn data_cables_carry_no_audio() {
        let mut r = Rack::new();
        let mic = r.hw_in("elgato");
        let page = r.module("Stream Deck Page", AudioKind::DeckPage, "", &[(31, false)]);
        // the mic's DATA port (200) into the page's S1 (31)
        r.modules[mic].jacks.push(Jack {
            id: r.jacks.insert(()),
            module_id: mic,
            kind: JackKind::Output,
            label: String::new(),
            offset: [0.0, 0.0],
            jack_id_num: 200,
            jack_style: 2,
            signal: SignalKind::Data,
        });
        r.modules[page].jacks[0].signal = SignalKind::Data;
        r.cable(mic, 200, page, 31);
        let (p, n) = r.build();
        assert!(p.wire.is_empty());
        assert!(!n.iter().any(|l| l.contains("Stream Deck")), "{n:?}");
    }

    #[test]
    fn mixer_feedback_loop_terminates() {
        let mut r = Rack::new();
        let (a, mx, o) = (r.app_source("x"), r.mixer(), r.hw_out("o"));
        r.cable(a, 1, mx, 1);
        r.cable(mx, 5, mx, 3); // loop back into itself
        r.cable(mx, 5, o, 1);
        let (p, _) = r.build();
        assert_eq!(p.wire, vec![w((App, "x", 0), (Device, "o", 0))]);
    }

    #[test]
    fn unknown_module_blocks() {
        let mut r = Rack::new();
        let (a, x, o) = (r.app_source("x"), r.module("Mystery", AudioKind::Passthrough, "", &[(1, false), (2, true)]), r.hw_out("o"));
        r.cable(a, 1, x, 1);
        r.cable(x, 2, o, 1);
        let (p, n) = r.build();
        assert!(p.wire.is_empty());
        assert_eq!(p.app[0].outputs, Some(vec![])); // placed but leads nowhere -> silent
        assert!(n.iter().any(|l| l.contains("Mystery")));
    }

    #[test]
    fn hardware_input_ports() {
        let mut r = Rack::new();
        let a = r.hw_in("alsa_input.card");
        let b = r.hw_in("alsa_input.card");
        let c = r.hw_in("default");
        let d = r.hw_in("alsa_input.other");
        for (m, port, pos) in [(a, "analog-input-linein", [0, 0]), (b, "analog-input-mic", [0, 300]), (c, "analog-input-mic", [0, 600]), (d, "", [0, 900])] {
            r.modules[m].device_port = port.into();
            r.modules[m].pos = pos;
        }
        let (p, n) = r.build();
        // the top one wins, "default" has no card, empty means leave it
        assert_eq!(p.input_ports.len(), 1);
        assert_eq!(p.input_ports.get("alsa_input.card").map(String::as_str), Some("analog-input-linein"));
        assert!(n.iter().any(|l| l.contains("different ports")));

        r.modules[b].device_port = "analog-input-linein".into();
        let (p, n) = r.build();
        assert_eq!(p.input_ports.len(), 1);
        assert!(!n.iter().any(|l| l.contains("different ports")));
    }
}
