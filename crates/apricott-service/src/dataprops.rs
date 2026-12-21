//! What modules publish on their DATA outputs: levels, device volume/mute/format and routing.

use std::collections::{BTreeSet, HashMap};

use apricott_common::data::{self, DevInfo, Prop, PropCtx};
use apricott_common::jack::{JackKind, SignalKind};
use apricott_common::module::{AudioKind, ModuleInstance};

use crate::service_state::ServiceState;

// Fall rate of a level meter in dB per second.
const FALL_DB_PER_S: f32 = 30.0;

/// New linear peaks from the session: rise instantly, fall smoothly.
pub fn on_levels(state: &mut ServiceState, peaks: std::collections::BTreeMap<String, f32>) {
    let now = std::time::Instant::now();
    let dt = state.levels_at.map(|t| (now - t).as_secs_f32()).unwrap_or(0.05).min(0.5);
    state.levels_at = Some(now);
    let mut next: HashMap<String, f32> = HashMap::new();
    for (name, peak) in peaks {
        let db = if peak > 1e-6 { 20.0 * peak.log10() } else { -120.0 };
        let old = state.levels.get(&name).copied().unwrap_or(-120.0);
        next.insert(name, db.max(old - FALL_DB_PER_S * dt));
    }
    state.levels = next;
}

// A module's name as a person would say it, for "routed to".
fn label(m: &ModuleInstance, jack: Option<u8>, state: &ServiceState) -> String {
    let dev = m.device_name.trim();
    let chosen = !(dev.is_empty() || dev == "default");
    match m.audio_kind {
        AudioKind::AppSource | AudioKind::AppSink if !m.device_label.is_empty() => m.device_label.clone(),
        AudioKind::AppSource | AudioKind::AppSink if chosen => dev.to_string(),
        AudioKind::HardwareInput | AudioKind::HardwareOutput if chosen => state
            .alsa_playback_devices
            .iter()
            .chain(&state.alsa_capture_devices)
            .find(|(n, _)| n == dev)
            .map(|(_, d)| d.clone())
            .unwrap_or_else(|| dev.to_string()),
        AudioKind::VirtualMic | AudioKind::VirtualOutput if chosen => dev.to_string(),
        AudioKind::ControlBoard => {
            let col = jack.map(|j| apricott_common::control::board_role(j).0);
            let cols = crate::routing::board_cols(m);
            let b = apricott_common::control::BoardState::parse(&m.device_name, cols);
            match col {
                Some(apricott_common::control::MASTER_COL) => format!("{} MASTER", m.type_name),
                Some(c) => b.columns.get(c as usize).map(|s| format!("{} {}", m.type_name, s.name)).unwrap_or_else(|| m.type_name.clone()),
                None => m.type_name.clone(),
            }
        }
        _ => m.type_name.clone(),
    }
}

/// What a module's audio cables connect to, e.g. "Discord, Control Board 4 CH 1".
pub fn routed(state: &ServiceState, uid: u64) -> String {
    let Some(id) = state.module_by_uid(uid) else { return String::new() };
    let m = &state.modules[id];
    let mine: HashMap<_, _> = m.jacks.iter().filter(|j| j.signal == SignalKind::Audio).map(|j| (j.id, j.kind)).collect();
    let mut names: Vec<String> = Vec::new();
    for c in state.cables.values() {
        let other = if mine.contains_key(&c.from_jack) {
            c.to_jack
        } else if mine.contains_key(&c.to_jack) {
            c.from_jack
        } else {
            continue;
        };
        let Some(info) = state.jacks.get(other) else { continue };
        let Some(om) = state.modules.get(info.module_id) else { continue };
        let jn = om.jacks.iter().find(|j| j.id == other).map(|j| j.jack_id_num);
        let n = label(om, jn, state);
        if !names.contains(&n) {
            names.push(n);
        }
    }
    names.join(", ")
}

/// Properties published on output jack `jack` of module `uid`.
pub fn props(state: &ServiceState, uid: u64, jack: u8) -> Vec<Prop> {
    let Some(m) = state.module_by_uid(uid).and_then(|id| state.modules.get(id)) else { return vec![] };
    if m.audio_kind == AudioKind::Gpu {
        if let Some(g) = state.gpus.get(&apricott_common::control::GpuConfig::parse(&m.device_name).index) {
            return data::gpu_props(g);
        }
    }
    if let (AudioKind::System, Some(s)) = (m.audio_kind, &state.system) {
        return data::system_props(s, &apricott_common::control::SystemConfig::parse(&m.device_name));
    }
    if m.audio_kind == AudioKind::Script {
        if let Some((out, status)) = state.script_out.get(&uid) {
            let c = apricott_common::control::ScriptConfig::parse(&m.device_name);
            return data::script_props(c.title(), out, status);
        }
    }
    let is_on = |u: u64| state.switches_on.contains(&u) || state.detectors_on.contains(&u);
    let offline = |u: u64| state.offline.contains(&u);
    let desc = |name: &str| state.alsa_playback_devices.iter().chain(&state.alsa_capture_devices).find(|(n, _)| n == name).map(|(_, d)| d.clone());
    let level = |name: &str| state.levels.get(name).copied();
    let device = |name: &str| -> Option<DevInfo> { state.dev_info.get(name).cloned() };
    let rt = |u: u64| routed(state, u);
    data::jack_props(m, jack, &PropCtx { offline: &offline, on: &is_on, device_desc: &desc, level: &level, device: &device, routed: &rt })
}

/// DATA output jacks with a cable on them: (module uid, jack number).
pub fn wired_outputs(state: &ServiceState) -> Vec<(u64, u8)> {
    let mut v = Vec::new();
    for c in state.cables.values() {
        let Some(info) = state.jacks.get(c.from_jack).filter(|i| i.signal == SignalKind::Data && i.kind == JackKind::Output) else { continue };
        let Some(m) = state.modules.get(info.module_id) else { continue };
        if let Some(j) = m.jacks.iter().find(|j| j.id == c.from_jack) {
            v.push((m.uid, j.jack_id_num));
        }
    }
    v.sort();
    v.dedup();
    v
}

/// Nodes to measure: those of modules whose data is wired somewhere.
pub fn wanted_meters(state: &ServiceState) -> Vec<String> {
    let mut set: BTreeSet<String> = BTreeSet::new();
    for (uid, _) in wired_outputs(state) {
        if let Some(m) = state.module_by_uid(uid).and_then(|id| state.modules.get(id)) {
            set.extend(data::meter_nodes(m).into_iter().map(|(_, n)| n));
        }
    }
    set.into_iter().collect()
}

/// Everything published on wired DATA outputs, for the GUI.
/// Script, System and GPU modules' output goes too, wired or not, for their panels.
pub fn entries(state: &ServiceState) -> Vec<((u64, u8), Vec<Prop>)> {
    let mut outs = wired_outputs(state);
    outs.extend(
        state.modules.values().filter(|m| matches!(m.audio_kind, AudioKind::Script | AudioKind::System | AudioKind::Gpu)).map(|m| (m.uid, apricott_common::control::DATA_JACK)),
    );
    outs.sort();
    outs.dedup();
    outs.into_iter().map(|(u, j)| ((u, j), props(state, u, j))).collect()
}
