//! Control signals over 4-pin control cables, run every service tick.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::Instant;

use apricott_common::control::{self, BoardState, CommandConfig, CompositeConfig, HotkeyConfig, MergeConfig, RouterConfig};
use apricott_common::jack::SignalKind;
use apricott_common::module::AudioKind;
use apricott_sm::patch::Patch;

use crate::hotkeys::{KeyEvent, KeyRef};
use crate::routing::{board_cols, board_dev};
use crate::service_state::ServiceState;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Signal {
    Gate { on: bool, fade_ms: f32 },
    Value(f32),
}

impl Signal {
    fn on(self) -> bool {
        match self {
            Signal::Gate { on, .. } => on,
            Signal::Value(v) => v > 0.0,
        }
    }
    fn fade_ms(self) -> f32 {
        match self {
            Signal::Gate { fade_ms, .. } => fade_ms,
            Signal::Value(_) => 0.0,
        }
    }
}

/// A shell command a Command module wants run.
#[derive(Clone, PartialEq, Debug)]
pub struct CommandRun {
    pub uid: u64,
    pub title: String,
    pub cmd: String,
    /// The input's state that ran it: on for a press, off for an off edge.
    pub on: bool,
}

// how long a Command module's light stays on after it runs
const COMMAND_FLASH_MS: u128 = 300;

#[derive(Default)]
struct Detector {
    // key held right now
    held: bool,
    // toggle mode state
    latched: bool,
    // hold mode: when the key was let go, for the decay
    released_at: Option<Instant>,
}

// A column's mute ramp: current factor (1 sounding, 0 muted) and the fade
// time of the change in progress.
#[derive(Clone, Copy)]
struct Ramp {
    cur: f32,
    fade_ms: f32,
}

// a module's jack: (module uid, jack number)
type Jack = (u64, u8);

#[derive(Default)]
pub struct ControlEngine {
    detectors: HashMap<u64, Detector>,
    // last signal seen at each control input
    last_in: HashMap<Jack, Signal>,
    // (board uid, column) -> mute ramp
    ramps: HashMap<(u64, u8), Ramp>,
    // each router's TOGGLE as last seen, for its on edges
    toggles: HashMap<u64, bool>,
    // each router's side last tick, and the router outputs that were sending
    sides: HashMap<u64, bool>,
    sending: HashSet<Jack>,
    // toggle-mode merges: the fade of the press that last flipped each one
    merge_fades: HashMap<u64, f32>,
    // Command modules: the TEST count last seen, and when each last ran (its light)
    command_tests: HashMap<u64, u32>,
    command_ran: HashMap<u64, Instant>,
    /// Commands due to run, taken by the main loop: they are started outside
    /// the tick (and never in tests).
    pub runs: Vec<CommandRun>,
    /// Script modules pressed at IN this tick, taken by the main loop.
    pub script_presses: Vec<u64>,
    // the state's load count at the last tick
    loads: u64,
    // detector uids currently on, for their lights
    pub on: BTreeSet<u64>,
    // Stream Deck Page keys and dial presses held right now: (page uid, output jack)
    pub deck_held: HashSet<(u64, u8)>,
    last_tick: Option<Instant>,
}

impl ControlEngine {
    /// Hotkeys wanted by Hotkey Detectors.
    pub fn wanted_keys(state: &ServiceState) -> BTreeMap<KeyRef, String> {
        let mut w = BTreeMap::new();
        for m in state.modules.values() {
            match m.audio_kind {
                AudioKind::HotkeyDetector => {
                    let c = HotkeyConfig::parse(&m.device_name);
                    if !c.combo.is_empty() {
                        w.insert((m.uid, 0), c.combo);
                    }
                }
                _ => {}
            }
        }
        w
    }

    /// Handle a hotkey event for a Hotkey Detector.
    /// Returns false if the uid isn't a detector.
    pub fn key(&mut self, state: &mut ServiceState, ev: KeyEvent) -> bool {
        let (uid, _slot, pressed) = ev;
        let Some(m) = state.module_by_uid(uid).and_then(|id| state.modules.get(id)) else { return false };
        match m.audio_kind {
            AudioKind::HotkeyDetector => {
                let hold = HotkeyConfig::parse(&m.device_name).hold;
                let d = self.detectors.entry(uid).or_default();
                if pressed && !d.held && !hold {
                    d.latched = !d.latched;
                }
                if !pressed && d.held {
                    d.released_at = Some(Instant::now());
                }
                d.held = pressed;
                true
            }
            _ => false,
        }
    }

    /// One tick: propagate signals and act on inputs. True while a fade is
    /// still running.
    pub fn tick(&mut self, state: &mut ServiceState) -> bool {
        let now = Instant::now();
        let dt = self.last_tick.map(|t| (now - t).as_secs_f32()).unwrap_or(0.0).min(0.1);
        self.last_tick = Some(now);
        // a loaded rack (or undo) starts like a fresh engine, so a load is never an on edge
        if self.loads != state.loads {
            self.loads = state.loads;
            self.last_in.clear();
            self.toggles.clear();
            self.sides.clear();
            self.sending.clear();
            self.command_tests.clear();
        }

        // ---- outputs ----
        let mut out: HashMap<u64, Signal> = HashMap::new();
        // modules whose outputs differ per jack (Stream Deck pages)
        let mut jack_out: HashMap<Jack, Signal> = HashMap::new();
        let mut on_now = BTreeSet::new();
        for m in state.modules.values() {
            match m.audio_kind {
                AudioKind::HotkeyDetector => {
                    let c = HotkeyConfig::parse(&m.device_name);
                    let d = self.detectors.entry(m.uid).or_default();
                    let on = if c.hold {
                        d.held || d.released_at.is_some_and(|t| (now - t).as_secs_f32() * 1000.0 < c.decay_ms)
                    } else {
                        d.latched
                    };
                    if on {
                        on_now.insert(m.uid);
                    }
                    out.insert(m.uid, Signal::Gate { on, fade_ms: c.fade_ms });
                }
                AudioKind::CompositeController => {
                    out.insert(m.uid, Signal::Value(CompositeConfig::parse(&m.device_name).value));
                }
                // VOL: the desktop's master volume (Apricott Output's own), once known
                AudioKind::ApricottOutput => {
                    if let Some(d) = state.dev_info.get(apricott_sm::graph::VIRTUAL_OUTPUT) {
                        if let Some(vol) = d.volume {
                            let v = control::desktop_volume_to_composite(vol, d.mute.unwrap_or(false));
                            jack_out.insert((m.uid, control::OUTPUT_VOL), Signal::Value(v));
                        }
                    }
                }
                AudioKind::DeckPage => {
                    // per-jack outputs (keys, dial values, dial presses)
                    let p = apricott_common::deck::PageCfg::parse(&m.device_name);
                    let (keys, dials) = apricott_common::deck::page_size(m.jacks.iter().map(|j| j.jack_id_num));
                    for (i, k) in p.keys.iter().enumerate().take(keys) {
                        let n = apricott_common::deck::key_jack(i);
                        let on = if k.mode == apricott_common::deck::KeyMode::Toggle { k.on } else { self.deck_held.contains(&(m.uid, n)) };
                        jack_out.insert((m.uid, n), Signal::Gate { on, fade_ms: 0.0 });
                    }
                    for (i, d) in p.dials.iter().enumerate().take(dials) {
                        jack_out.insert((m.uid, apricott_common::deck::DIAL_OUT + i as u8), Signal::Value(d.value));
                        let n = apricott_common::deck::PRESS_OUT + i as u8;
                        let on = if d.press_toggle { d.press_on } else { self.deck_held.contains(&(m.uid, n)) };
                        jack_out.insert((m.uid, n), Signal::Gate { on, fade_ms: 0.0 });
                    }
                }
                _ => {}
            }
        }
        self.detectors.retain(|uid, _| out.contains_key(uid));
        self.deck_held.retain(|(u, _)| jack_out.contains_key(&(*u, apricott_common::deck::KEY_OUT)));

        // ---- what arrives at each control input ----
        let mut owner: HashMap<apricott_common::id::JackId, (u64, u8, SignalKind)> = HashMap::new();
        for m in state.modules.values() {
            for j in &m.jacks {
                owner.insert(j.id, (m.uid, j.jack_id_num, j.signal));
            }
        }
        let mut inputs: HashMap<Jack, Signal> = HashMap::new();
        let mut plugged = HashSet::new();
        // inputs fed by a latching source (a toggle key): each change is a press
        let mut latched = HashSet::new();
        for c in state.cables.values() {
            let (Some(&(fu, fnum, fs)), Some(&(tu, tn, _))) = (owner.get(&c.from_jack), owner.get(&c.to_jack)) else { continue };
            if fs != SignalKind::Control {
                continue;
            }
            plugged.insert((tu, tn));
            if state.module_by_uid(fu).and_then(|id| state.modules.get(id)).is_some_and(|m| latching(m, fnum)) {
                latched.insert((tu, tn));
            }
            if let Some(sig) = jack_out.get(&(fu, fnum)).or_else(|| out.get(&fu)) {
                inputs.insert((tu, tn), *sig);
            }
        }

        // ---- routers and merges ----
        // A router sends IN out on its selected side only, IN unplugged is a steady on
        // signal. A merge sends one signal from its inputs out of both outputs.
        // Their outputs need this tick's inputs, so they're delivered here.
        let mut nodes: Vec<(u64, Node)> = state
            .modules
            .values()
            .filter_map(|m| match m.audio_kind {
                AudioKind::AbRouter => Some((m.uid, Node::Router(RouterConfig::parse(&m.device_name)))),
                AudioKind::ControlMerge => {
                    let fade_ms = self.merge_fades.get(&m.uid).copied().unwrap_or(0.0);
                    Some((m.uid, Node::Merge(MergeConfig::parse(&m.device_name), fade_ms)))
                }
                _ => None,
            })
            .collect();
        let node_outs: HashMap<u64, &[u8]> = nodes
            .iter()
            .map(|(uid, n)| (*uid, match n {
                Node::Router(_) => &[control::ROUTER_A, control::ROUTER_B][..],
                Node::Merge(..) => &control::MERGE_OUTS[..],
            }))
            .collect();
        let fed: Vec<(Jack, Jack)> = state
            .cables
            .values()
            .filter_map(|c| {
                let (&(fu, fnum, _), &(tu, tn, _)) = (owner.get(&c.from_jack)?, owner.get(&c.to_jack)?);
                node_outs.get(&fu)?.contains(&fnum).then_some(((fu, fnum), (tu, tn)))
            })
            .collect();
        // route once so routers and merges feeding a TOGGLE are seen, flip routers
        // on TOGGLE on edges, then route again with the new sides
        route(&nodes, &plugged, &fed, &mut inputs);
        let mut node_sets: Vec<(u64, String)> = Vec::new();
        let mut toggles = HashMap::new();
        for (uid, n) in &mut nodes {
            match n {
                Node::Router(c) => {
                    let on = inputs.get(&(*uid, control::ROUTER_TOGGLE)).is_some_and(|s| s.on());
                    if on && self.toggles.get(uid) == Some(&false) {
                        c.b = !c.b;
                        node_sets.push((*uid, c.to_json()));
                    }
                    toggles.insert(*uid, on);
                }
                Node::Merge(..) => {}
            }
        }
        let side_flipped = nodes.iter().any(|(uid, n)| matches!(n, Node::Router(c) if self.sides.get(uid).is_some_and(|b| *b != c.b)));
        let mut routed = route(&nodes, &plugged, &fed, &mut inputs);
        // a side just selected counts as coming from off, so it acts at once
        if side_flipped {
            for (from, to) in &fed {
                // already sending: a cable moved, not a side selected
                if self.sending.contains(from) {
                    continue;
                }
                if let Some(sig) = routed.get(from) {
                    self.last_in.entry(*to).or_insert(Signal::Gate { on: !sig.on(), fade_ms: 0.0 });
                }
            }
        }
        // a toggle merge flips on a press at any input, then its new state goes
        // out: an on edge, or any change from a toggle key, since each of its presses
        // is one. A signal already there at start or load isn't a press.
        let mut merge_flipped = false;
        for (uid, n) in &mut nodes {
            let Node::Merge(c, fade_ms) = n else { continue };
            if c.any {
                continue;
            }
            let press = (control::MERGE_IN_FIRST..=control::MERGE_IN_LAST).find_map(|i| {
                let sig = inputs.get(&(*uid, i))?;
                let prev = self.last_in.get(&(*uid, i))?;
                let press = if latched.contains(&(*uid, i)) { prev.on() != sig.on() } else { sig.on() && !prev.on() };
                press.then_some(*sig)
            });
            if let Some(sig) = press {
                c.on = !c.on;
                *fade_ms = sig.fade_ms();
                self.merge_fades.insert(*uid, sig.fade_ms());
                node_sets.push((*uid, c.to_json()));
                merge_flipped = true;
            }
        }
        self.merge_fades.retain(|uid, _| node_outs.contains_key(uid));
        if merge_flipped {
            routed = route(&nodes, &plugged, &fed, &mut inputs);
        }
        // merges light up when on
        for (uid, _) in nodes.iter().filter(|(_, n)| matches!(n, Node::Merge(..))) {
            if routed.get(&(*uid, control::MERGE_OUTS[0])).is_some_and(|s| s.on()) {
                on_now.insert(*uid);
            }
        }
        self.sending = routed.into_keys().collect();
        self.sides = nodes.iter().filter_map(|(uid, n)| match n {
            Node::Router(c) => Some((*uid, c.b)),
            Node::Merge(..) => None,
        }).collect();
        self.toggles = toggles;

        // ---- act on inputs ----
        // Last action wins, so a panel click and a signal can both be used.
        let mut boards: HashMap<u64, BoardState> = HashMap::new();
        let mut switch_sets: Vec<(u64, bool)> = Vec::new();
        let mut composite_sets: Vec<(u64, String)> = Vec::new();
        for (&(uid, num), &sig) in &inputs {
            let prev = self.last_in.get(&(uid, num)).copied();
            let Some(m) = state.module_by_uid(uid).and_then(|id| state.modules.get(id)) else { continue };
            match m.audio_kind {
                AudioKind::ControlBoard => {
                    let cols = board_cols(m);
                    let b = boards.entry(uid).or_insert_with(|| BoardState::parse(&m.device_name, cols));
                    let (col, role) = control::board_role(num);
                    let changed = prev.is_some_and(|p| p.on() != sig.on());
                    if role == control::ROLE_COMP {
                        if let Signal::Value(v) = sig {
                            let pos = control::composite_to_pos(v);
                            if col == control::MASTER_COL {
                                b.master = pos;
                            } else if let Some(s) = b.columns.get_mut(col as usize) {
                                s.cur_mut().level = pos;
                            }
                        }
                    } else if let Some(s) = b.columns.get_mut(col as usize).filter(|_| changed) {
                        if role == control::ROLE_MUTE {
                            s.cur_mut().mute = sig.on();
                            self.ramps.entry((uid, col)).or_insert(Ramp { cur: if sig.on() { 1.0 } else { 0.0 }, fade_ms: 0.0 }).fade_ms =
                                sig.fade_ms();
                        } else if (control::ROLE_P1..=control::ROLE_P3).contains(&role) && sig.on() {
                            s.active = role - control::ROLE_P1;
                        }
                    }
                }
                // a switch has no saved state of its own: it takes the signal the first
                // time it sees it, then follows changes
                AudioKind::Switch if prev.is_none_or(|p| p.on() != sig.on()) => switch_sets.push((uid, sig.on())),
                // UP / DN / RST inputs: an on edge presses the button; one already
                // on at start or load isn't an edge (like the board)
                AudioKind::CompositeController
                    if (control::COMPOSITE_UP..=control::COMPOSITE_RESET).contains(&num)
                        && sig.on()
                        && prev.is_some_and(|p| !p.on()) =>
                {
                    let mut c = CompositeConfig::parse(&m.device_name);
                    c.press(num - control::COMPOSITE_UP);
                    composite_sets.push((uid, c.to_json()));
                }
                // a press runs the command: an on edge, or any change from a toggle
                // key (each of its presses is one). On/off mode runs one command at
                // each edge. A signal already there at start or load runs nothing.
                AudioKind::Command if num == control::COMMAND_IN => {
                    let Some(prev) = prev.filter(|p| p.on() != sig.on()) else { continue };
                    let c = CommandConfig::parse(&m.device_name);
                    let cmd = if c.on_off {
                        if sig.on() { &c.cmd_on } else { &c.cmd_off }
                    } else if sig.on() && !prev.on() || latched.contains(&(uid, num)) {
                        &c.cmd_on
                    } else {
                        continue;
                    };
                    if !cmd.trim().is_empty() {
                        self.runs.push(CommandRun { uid, title: c.title().to_string(), cmd: cmd.clone(), on: sig.on() });
                    }
                }
                // a press at a Script's IN runs it now (as for a Command in PRESS mode)
                AudioKind::Script if num == control::SCRIPT_IN => {
                    if prev.is_some_and(|p| sig.on() && !p.on() || latched.contains(&(uid, num)) && p.on() != sig.on()) {
                        self.script_presses.push(uid);
                    }
                }
                _ => {}
            }
        }
        // the panel's TEST button: a new count runs the press command once (the
        // count seen first, at start or load, runs nothing)
        let mut tests = HashMap::new();
        for m in state.modules.values().filter(|m| m.audio_kind == AudioKind::Command) {
            let c = CommandConfig::parse(&m.device_name);
            if self.command_tests.get(&m.uid).is_some_and(|t| *t != c.test) && !c.cmd_on.trim().is_empty() {
                self.runs.push(CommandRun { uid: m.uid, title: c.title().to_string(), cmd: c.cmd_on.clone(), on: true });
            }
            tests.insert(m.uid, c.test);
        }
        self.command_tests = tests;
        // a Command module lights up for a moment each time it runs
        for r in &self.runs {
            self.command_ran.insert(r.uid, now);
        }
        self.command_ran.retain(|uid, t| state.module_by_uid(*uid).is_some() && now.duration_since(*t).as_millis() < COMMAND_FLASH_MS);
        on_now.extend(self.command_ran.keys().copied());
        self.last_in = inputs;
        if on_now != self.on {
            self.on = on_now;
        }
        for (uid, b) in boards {
            state.set_module_state(uid, b.to_json());
        }
        for (uid, cfg) in composite_sets.into_iter().chain(node_sets) {
            state.set_module_state(uid, cfg);
        }
        for (uid, on) in switch_sets {
            state.set_switch(uid, Some(on));
        }

        // ---- mute ramps ----
        let mut fading = false;
        let mut seen = BTreeSet::new();
        for m in state.modules.values().filter(|m| m.audio_kind == AudioKind::ControlBoard) {
            let b = BoardState::parse(&m.device_name, board_cols(m));
            for (c, s) in b.columns.iter().enumerate() {
                let target = if s.cur().mute { 0.0 } else { 1.0 };
                let r = self.ramps.entry((m.uid, c as u8)).or_insert(Ramp { cur: target, fade_ms: 0.0 });
                seen.insert((m.uid, c as u8));
                if r.cur == target {
                    r.fade_ms = 0.0;
                    continue;
                }
                if r.fade_ms <= 0.0 {
                    r.cur = target; // a click on the panel: instant
                } else {
                    let stepv = dt * 1000.0 / r.fade_ms;
                    r.cur = if target > r.cur { (r.cur + stepv).min(target) } else { (r.cur - stepv).max(target) };
                }
                fading = true;
            }
        }
        self.ramps.retain(|k, _| seen.contains(k));
        fading
    }

    /// Put the mute ramps into the patch's fader volumes.
    pub fn apply_volumes(&self, state: &ServiceState, patch: &mut Patch) {
        for m in state.modules.values().filter(|m| m.audio_kind == AudioKind::ControlBoard) {
            let b = BoardState::parse(&m.device_name, board_cols(m));
            for (c, s) in b.columns.iter().enumerate() {
                let Some(r) = self.ramps.get(&(m.uid, c as u8)) else { continue };
                let name = board_dev(m.uid, c as u8);
                if let Some(v) = patch.virtual_devices.iter_mut().find(|v| v.name == name) {
                    v.volume = Some(control::pos_to_gain(s.cur().level) * r.cur);
                }
            }
        }
    }
}

// Whether control output `jack` of `m` latches: toggled on by one press, off
// by the next (a toggle-mode Hotkey Detector, a Stream Deck toggle key or dial press).
fn latching(m: &apricott_common::module::ModuleInstance, jack: u8) -> bool {
    use apricott_common::deck::{self, KeyMode, PageCfg};
    match m.audio_kind {
        AudioKind::HotkeyDetector => !HotkeyConfig::parse(&m.device_name).hold,
        AudioKind::DeckPage => {
            let p = PageCfg::parse(&m.device_name);
            match deck::key_of_jack(jack) {
                Some(k) => p.keys.get(k).is_some_and(|k| k.mode == KeyMode::Toggle),
                None if (deck::PRESS_OUT..deck::PRESS_OUT + deck::DIALS as u8).contains(&jack) => {
                    p.dials.get((jack - deck::PRESS_OUT) as usize).is_some_and(|d| d.press_toggle)
                }
                None => false,
            }
        }
        _ => false,
    }
}

// A module whose control outputs come from its control inputs.
enum Node {
    Router(RouterConfig),
    // and the fade of the press that last flipped it (toggle mode)
    Merge(MergeConfig, f32),
}

// Router and merge outputs delivered to the inputs they feed; one pass per
// node settles any chain of them feeding each other. A loop stops after those
// passes too: routers in one end up sending nothing.
fn route(
    nodes: &[(u64, Node)],
    plugged: &HashSet<Jack>,
    fed: &[(Jack, Jack)],
    inputs: &mut HashMap<Jack, Signal>,
) -> HashMap<Jack, Signal> {
    let mut routed = HashMap::new();
    for _ in 0..nodes.len() {
        routed = HashMap::new();
        for (uid, n) in nodes {
            match n {
                Node::Router(c) => {
                    let sig = if plugged.contains(&(*uid, control::ROUTER_IN)) {
                        let Some(s) = inputs.get(&(*uid, control::ROUTER_IN)) else { continue };
                        *s
                    } else {
                        Signal::Gate { on: true, fade_ms: 0.0 }
                    };
                    routed.insert((*uid, c.out_jack()), sig);
                }
                Node::Merge(c, fade_ms) => {
                    let sig = if c.any {
                        let ins: Vec<Signal> =
                            (control::MERGE_IN_FIRST..=control::MERGE_IN_LAST).filter_map(|i| inputs.get(&(*uid, i)).copied()).collect();
                        let on = ins.iter().any(|s| s.on());
                        Signal::Gate { on, fade_ms: ins.iter().map(|s| s.fade_ms()).fold(0.0, f32::max) }
                    } else {
                        Signal::Gate { on: c.on, fade_ms: *fade_ms }
                    };
                    for o in control::MERGE_OUTS {
                        routed.insert((*uid, o), sig);
                    }
                }
            }
        }
        for (from, to) in fed {
            match routed.get(from) {
                Some(&sig) => inputs.insert(*to, sig),
                None => inputs.remove(to),
            };
        }
    }
    routed
}

#[cfg(test)]
mod tests {
    use super::*;
    use apricott_common::module::{new_uid, overlaps_sized};

    fn setup() -> (ServiceState, ControlEngine) {
        crate::registry::load_modules(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/modules"));
        (ServiceState::new(), ControlEngine::default())
    }

    fn add(s: &mut ServiceState, ty: &str, x: i32) -> u64 {
        let uid = new_uid();
        s.add_module_placed(ty, uid, [x, 0]).unwrap_or_else(|e| panic!("{ty}: {e}"));
        uid
    }

    fn cable(s: &mut ServiceState, from: (u64, u8), to: (u64, u8)) -> bool {
        let (f, t) = (s.jack_at(from).unwrap(), s.jack_at(to).unwrap());
        s.connect(f, t, 0).is_some()
    }

    fn board(s: &ServiceState, uid: u64) -> BoardState {
        let m = &s.modules[s.module_by_uid(uid).unwrap()];
        BoardState::parse(&m.device_name, board_cols(m))
    }

    fn set(s: &mut ServiceState, uid: u64, v: String) {
        let id = s.module_by_uid(uid).unwrap();
        s.set_device_name(id, v);
    }

    #[test]
    fn switch_keys_move_to_a_hotkey_detector() {
        let (mut s, _) = setup();
        let gate = add(&mut s, "Key Gate", 480);
        set(&mut s, gate, "hold|Ctrl+Shift+F".into());
        assert!(s.migrate_switch_keys());
        let m = &s.modules[s.module_by_uid(gate).unwrap()];
        assert_eq!(apricott_common::module::switch_config(&m.device_name).1, "");
        let det = s.modules.values().find(|m| m.type_name == "Hotkey Detector").unwrap();
        let cfg = HotkeyConfig::parse(&det.device_name);
        assert_eq!((cfg.combo.as_str(), cfg.hold), ("Ctrl+Shift+F", true));
        assert!(!overlaps_sized(det.pos, det.size, m.pos, m.size));
        // its output 1 feeds the gate's CTRL
        let (f, t) = (s.jack_at((det.uid, 1)).unwrap(), s.jack_at((gate, 9)).unwrap());
        assert!(s.cables.values().any(|c| c.from_jack == f && c.to_jack == t));
        // nothing left to convert
        assert!(!s.migrate_switch_keys());
    }

    #[test]
    fn hotkey_detector_drives_mute_profile_and_switch() {
        let (mut s, mut e) = setup();
        let det = add(&mut s, "Hotkey Detector", 0);
        let b = add(&mut s, "Control Board 2", 160);
        let gate = add(&mut s, "Key Gate", 480);
        assert_eq!(board_cols(&s.modules[s.module_by_uid(b).unwrap()]), 2);
        // audio <-> control never connect
        assert!(!cable(&mut s, (det, 1), (b, 1)));
        assert!(cable(&mut s, (det, 1), (b, control::board_jack(1, control::ROLE_MUTE))));
        assert!(cable(&mut s, (det, 2), (b, control::board_jack(0, control::ROLE_P1 + 1))));
        assert!(cable(&mut s, (det, 3), (gate, 9)));
        set(&mut s, det, HotkeyConfig { combo: "F9".into(), hold: false, decay_ms: 0.0, fade_ms: 0.0 }.to_json());
        assert_eq!(ControlEngine::wanted_keys(&s).get(&(det, 0)).map(String::as_str), Some("F9"));

        e.tick(&mut s);
        assert!(!board(&s, b).columns[1].cur().mute);
        // toggle on
        assert!(e.key(&mut s, (det, 0, true)));
        e.key(&mut s, (det, 0, false));
        e.tick(&mut s);
        let st = board(&s, b);
        assert!(st.columns[1].cur().mute);
        assert_eq!(st.columns[0].active, 1);
        assert!(s.switches_on.contains(&gate));
        assert!(e.on.contains(&det));
        // a fresh engine (service restart) with the detector still on: the
        // gate takes the signal right away
        s.switches_on.clear();
        let mut e2 = ControlEngine::default();
        e2.detectors = std::mem::take(&mut e.detectors);
        e2.tick(&mut s);
        assert!(s.switches_on.contains(&gate));
        e.detectors = std::mem::take(&mut e2.detectors);
        // the panel's own mute still works (last action wins)
        let mut st = board(&s, b);
        st.columns[1].cur_mut().mute = false;
        set(&mut s, b, st.to_json());
        e.tick(&mut s);
        assert!(!board(&s, b).columns[1].cur().mute);
        // toggle off: mute follows the signal again
        e.key(&mut s, (det, 0, true));
        e.key(&mut s, (det, 0, false));
        e.tick(&mut s);
        assert!(!board(&s, b).columns[1].cur().mute);
        assert!(!s.switches_on.contains(&gate));
    }

    #[test]
    fn hold_decay_and_fade() {
        let (mut s, mut e) = setup();
        let det = add(&mut s, "Hotkey Detector", 0);
        let b = add(&mut s, "Control Board 2", 160);
        cable(&mut s, (det, 1), (b, control::board_jack(0, control::ROLE_MUTE)));
        set(&mut s, det, HotkeyConfig { combo: "F9".into(), hold: true, decay_ms: 150.0, fade_ms: 300.0 }.to_json());
        e.tick(&mut s);
        e.key(&mut s, (det, 0, true));
        e.tick(&mut s);
        assert!(board(&s, b).columns[0].cur().mute);
        e.key(&mut s, (det, 0, false));
        std::thread::sleep(std::time::Duration::from_millis(40));
        let fading = e.tick(&mut s);
        assert!(fading, "mute fades over 300 ms");
        assert!(board(&s, b).columns[0].cur().mute, "decay keeps it on after release");
        let (mut p, _) = crate::routing::build_patch(&s.modules, &s.cables, &s.switches_on);
        e.apply_volumes(&s, &mut p);
        let v = p.virtual_devices.iter().find(|v| v.name == board_dev(b, 0)).unwrap().volume.unwrap();
        assert!(v > 0.0 && v < 1.0, "part-way through the fade: {v}");
        std::thread::sleep(std::time::Duration::from_millis(200));
        e.tick(&mut s);
        assert!(!board(&s, b).columns[0].cur().mute, "off after the decay");
    }

    #[test]
    fn composite_sets_slider_absolutely_and_detectors_press_its_buttons() {
        let (mut s, mut e) = setup();
        let c = add(&mut s, "Composite Controller", 0);
        let b = add(&mut s, "Control Board 2", 160);
        let up = add(&mut s, "Hotkey Detector", 480);
        let rst = add(&mut s, "Hotkey Detector", 640);
        cable(&mut s, (c, 1), (b, control::board_jack(0, control::ROLE_COMP)));
        cable(&mut s, (c, 2), (b, control::board_jack(control::MASTER_COL, control::ROLE_COMP)));
        assert!(cable(&mut s, (up, 1), (c, control::COMPOSITE_UP)));
        assert!(cable(&mut s, (rst, 1), (c, control::COMPOSITE_RESET)));
        set(&mut s, up, HotkeyConfig { combo: "Ctrl+Up".into(), hold: true, decay_ms: 0.0, fade_ms: 0.0 }.to_json());
        set(&mut s, rst, HotkeyConfig { combo: "Ctrl+0".into(), hold: true, decay_ms: 0.0, fade_ms: 0.0 }.to_json());
        set(&mut s, c, CompositeConfig { value: 0.0, step: 0.25 }.to_json());
        e.tick(&mut s);
        assert_eq!(board(&s, b).columns[0].cur().level, 0.5, "0 = middle of travel");
        for _ in 0..2 {
            e.key(&mut s, (up, 0, true));
            e.tick(&mut s);
            e.tick(&mut s);
            e.key(&mut s, (up, 0, false));
            e.tick(&mut s);
        }
        e.tick(&mut s);
        let st = board(&s, b);
        assert_eq!(st.columns[0].cur().level, 0.75, "two presses of 0.25: one step each");
        assert_eq!(st.master, 0.75);
        e.key(&mut s, (rst, 0, true));
        e.tick(&mut s);
        e.tick(&mut s);
        assert_eq!(board(&s, b).columns[0].cur().level, 0.5);
        // a column without a composite cable keeps its own level
        assert_eq!(board(&s, b).columns[1].cur().level, control::UNITY_POS);
        // the composite has no keys of its own
        assert!(ControlEngine::wanted_keys(&s).keys().all(|(u, _)| *u != c));
    }

    fn side_b(s: &ServiceState, uid: u64) -> bool {
        RouterConfig::parse(&s.modules[s.module_by_uid(uid).unwrap()].device_name).b
    }

    fn press(s: &mut ServiceState, e: &mut ControlEngine, det: u64) {
        e.key(s, (det, 0, true));
        e.tick(s);
        e.key(s, (det, 0, false));
        e.tick(s);
    }

    #[test]
    fn router_sends_in_to_the_selected_side() {
        let (mut s, mut e) = setup();
        let c = add(&mut s, "Composite Controller", 0);
        let r = add(&mut s, "A/B Router", 160);
        let det = add(&mut s, "Hotkey Detector", 320);
        let b = add(&mut s, "Control Board 2", 480);
        assert!(cable(&mut s, (c, 1), (r, control::ROUTER_IN)));
        assert!(cable(&mut s, (det, 1), (r, control::ROUTER_TOGGLE)));
        assert!(cable(&mut s, (r, control::ROUTER_A), (b, control::board_jack(0, control::ROLE_COMP))));
        assert!(cable(&mut s, (r, control::ROUTER_B), (b, control::board_jack(1, control::ROLE_COMP))));
        set(&mut s, det, HotkeyConfig { combo: "F9".into(), hold: true, decay_ms: 0.0, fade_ms: 0.0 }.to_json());
        set(&mut s, c, CompositeConfig { value: 0.5, step: 0.1 }.to_json());
        e.tick(&mut s);
        e.tick(&mut s);
        assert!(!side_b(&s, r));
        let st = board(&s, b);
        assert_eq!((st.columns[0].cur().level, st.columns[1].cur().level), (0.75, control::UNITY_POS));

        // a TOGGLE on edge flips it to B, saved with the rack
        press(&mut s, &mut e, det);
        assert!(side_b(&s, r));
        set(&mut s, c, CompositeConfig { value: -0.5, step: 0.1 }.to_json());
        e.tick(&mut s);
        let st = board(&s, b);
        assert_eq!((st.columns[0].cur().level, st.columns[1].cur().level), (0.75, 0.25), "A sends nothing now");

        // a click on the panel flips it back
        set(&mut s, r, RouterConfig { b: false, ..Default::default() }.to_json());
        set(&mut s, c, CompositeConfig { value: 0.0, step: 0.1 }.to_json());
        e.tick(&mut s);
        let st = board(&s, b);
        assert_eq!((st.columns[0].cur().level, st.columns[1].cur().level), (0.5, 0.25));
        // TOGGLE held doesn't keep flipping
        e.key(&mut s, (det, 0, true));
        for _ in 0..3 {
            e.tick(&mut s);
        }
        assert!(side_b(&s, r));
    }

    fn merge_cfg(s: &ServiceState, uid: u64) -> MergeConfig {
        MergeConfig::parse(&s.modules[s.module_by_uid(uid).unwrap()].device_name)
    }

    fn cmd(s: &mut ServiceState, uid: u64, c: CommandConfig) {
        set(s, uid, c.to_json());
    }

    fn ran(e: &mut ControlEngine) -> Vec<(String, bool)> {
        e.runs.drain(..).map(|r| (r.cmd, r.on)).collect()
    }

    #[test]
    fn command_runs_once_per_press_of_a_push_key() {
        let (mut s, mut e) = setup();
        let page = add(&mut s, "Stream Deck MK.2 Page", 0);
        let c = add(&mut s, "Command", 480);
        let key = apricott_common::deck::key_jack(3);
        assert!(cable(&mut s, (page, key), (c, control::COMMAND_IN)));
        cmd(&mut s, c, CommandConfig { cmd_on: "echo hi".into(), ..Default::default() });
        e.tick(&mut s);
        e.tick(&mut s);
        assert!(ran(&mut e).is_empty(), "nothing at start");
        for _ in 0..2 {
            e.deck_held.insert((page, key));
            e.tick(&mut s);
            assert_eq!(ran(&mut e), vec![("echo hi".to_string(), true)]);
            assert!(e.on.contains(&c), "lit when it runs");
            // held: no repeat; let go: nothing
            e.tick(&mut s);
            e.deck_held.clear();
            e.tick(&mut s);
            assert!(ran(&mut e).is_empty());
        }
    }

    #[test]
    fn command_runs_on_every_press_of_a_toggle_key() {
        let (mut s, mut e) = setup();
        let det = add(&mut s, "Hotkey Detector", 0);
        let c = add(&mut s, "Command", 160);
        assert!(cable(&mut s, (det, 1), (c, control::COMMAND_IN)));
        set(&mut s, det, HotkeyConfig { combo: "F18".into(), hold: false, decay_ms: 0.0, fade_ms: 0.0 }.to_json());
        cmd(&mut s, c, CommandConfig { cmd_on: "a".into(), cmd_off: "b".into(), ..Default::default() });
        e.tick(&mut s);
        e.tick(&mut s);
        for on in [true, false, true] {
            press(&mut s, &mut e, det);
            assert_eq!(ran(&mut e), vec![("a".to_string(), on)], "each press runs the press command");
        }
    }

    #[test]
    fn command_on_off_mode_runs_one_command_per_edge() {
        let (mut s, mut e) = setup();
        let det = add(&mut s, "Hotkey Detector", 0);
        let c = add(&mut s, "Command", 160);
        assert!(cable(&mut s, (det, 1), (c, control::COMMAND_IN)));
        set(&mut s, det, HotkeyConfig { combo: "F9".into(), hold: true, decay_ms: 0.0, fade_ms: 0.0 }.to_json());
        cmd(&mut s, c, CommandConfig { cmd_on: "start".into(), cmd_off: "stop".into(), on_off: true, ..Default::default() });
        e.tick(&mut s);
        e.tick(&mut s);
        e.key(&mut s, (det, 0, true));
        e.tick(&mut s);
        assert_eq!(ran(&mut e), vec![("start".to_string(), true)]);
        e.key(&mut s, (det, 0, false));
        e.tick(&mut s);
        assert_eq!(ran(&mut e), vec![("stop".to_string(), false)]);
        // an empty off command runs nothing
        cmd(&mut s, c, CommandConfig { cmd_on: "start".into(), on_off: true, ..Default::default() });
        press(&mut s, &mut e, det);
        assert_eq!(ran(&mut e), vec![("start".to_string(), true)]);
    }

    #[test]
    fn command_test_button_and_loads() {
        let (mut s, mut e) = setup();
        let det = add(&mut s, "Hotkey Detector", 0);
        let c = add(&mut s, "Command", 160);
        assert!(cable(&mut s, (det, 1), (c, control::COMMAND_IN)));
        set(&mut s, det, HotkeyConfig { combo: "F9".into(), hold: true, decay_ms: 0.0, fade_ms: 0.0 }.to_json());
        let mut cfg = CommandConfig { cmd_on: "go".into(), test: 5, ..Default::default() };
        cmd(&mut s, c, cfg.clone());
        e.tick(&mut s);
        assert!(ran(&mut e).is_empty(), "the count seen first runs nothing");
        cfg.test += 1;
        cmd(&mut s, c, cfg.clone());
        e.tick(&mut s);
        e.tick(&mut s);
        assert_eq!(ran(&mut e), vec![("go".to_string(), true)], "TEST runs it once");
        // reloading the rack, even with the key held, runs nothing
        e.key(&mut s, (det, 0, true));
        e.tick(&mut s);
        assert_eq!(ran(&mut e).len(), 1);
        let saved = s.to_profile();
        s.apply_profile(&saved);
        e.tick(&mut s);
        e.tick(&mut s);
        assert!(ran(&mut e).is_empty(), "a load is not a press");
        // and the light goes out
        std::thread::sleep(std::time::Duration::from_millis(COMMAND_FLASH_MS as u64 + 20));
        e.tick(&mut s);
        assert!(!e.on.contains(&c));
    }

    #[test]
    fn desktop_volume_drives_a_board_master() {
        let (mut s, mut e) = setup();
        let ao = add(&mut s, "Apricott Output", 0);
        let b = add(&mut s, "Control Board 2", 160);
        assert!(cable(&mut s, (ao, control::OUTPUT_VOL), (b, control::board_jack(control::MASTER_COL, control::ROLE_COMP))));
        let vol = |s: &mut ServiceState, v: f32, mute: bool| {
            s.dev_info.insert(
                apricott_sm::graph::VIRTUAL_OUTPUT.into(),
                apricott_common::data::DevInfo { volume: Some(v), mute: Some(mute), ..Default::default() },
            );
        };
        // not known yet: the master stays where it is
        let before = board(&s, b).master;
        e.tick(&mut s);
        assert_eq!(board(&s, b).master, before);
        vol(&mut s, 1.0, false);
        e.tick(&mut s);
        assert!((board(&s, b).master - control::UNITY_POS).abs() < 1e-6, "100% is unity");
        vol(&mut s, 0.5, false);
        e.tick(&mut s);
        let db = control::pos_to_db(board(&s, b).master).unwrap();
        assert!((db - 20.0 * 0.125f32.log10()).abs() < 0.01, "the same gain as the desktop's 50%: {db}");
        vol(&mut s, 0.5, true);
        e.tick(&mut s);
        assert_eq!(board(&s, b).master, 0.0, "muted");
    }

    #[test]
    fn script_in_press_asks_for_a_run() {
        let (mut s, mut e) = setup();
        let page = add(&mut s, "Stream Deck MK.2 Page", 0);
        let sc = add(&mut s, "Script", 480);
        let key = apricott_common::deck::key_jack(0);
        assert!(cable(&mut s, (page, key), (sc, control::SCRIPT_IN)));
        e.tick(&mut s);
        e.tick(&mut s);
        assert!(e.script_presses.is_empty());
        e.deck_held.insert((page, key));
        e.tick(&mut s);
        assert_eq!(std::mem::take(&mut e.script_presses), vec![sc]);
        e.tick(&mut s);
        e.deck_held.clear();
        e.tick(&mut s);
        assert!(e.script_presses.is_empty(), "letting go runs nothing");
    }

    #[test]
    fn merge_toggles_on_a_press_at_any_input() {
        let (mut s, mut e) = setup();
        let page = add(&mut s, "Stream Deck Page", 0);
        let det = add(&mut s, "Hotkey Detector", 800);
        let m = add(&mut s, "Control Merge", 960);
        let gate = add(&mut s, "Key Gate", 1120);
        let key = apricott_common::deck::key_jack(0);
        assert!(cable(&mut s, (page, key), (m, 1)));
        assert!(cable(&mut s, (det, 1), (m, 2)));
        assert!(cable(&mut s, (m, control::MERGE_OUTS[0]), (gate, 9)));
        set(&mut s, det, HotkeyConfig { combo: "F9".into(), hold: true, decay_ms: 0.0, fade_ms: 0.0 }.to_json());
        e.tick(&mut s);
        e.tick(&mut s);
        assert!(!s.switches_on.contains(&gate));

        // the deck key (push) turns it on, saved with the rack
        e.deck_held.insert((page, key));
        e.tick(&mut s);
        assert!(s.switches_on.contains(&gate));
        assert!(merge_cfg(&s, m).on);
        assert!(e.on.contains(&m), "lit when on");
        // letting go isn't a press
        e.deck_held.clear();
        e.tick(&mut s);
        assert!(s.switches_on.contains(&gate));
        // the hotkey turns it off, then on again
        press(&mut s, &mut e, det);
        assert!(!s.switches_on.contains(&gate));
        assert!(!e.on.contains(&m));
        press(&mut s, &mut e, det);
        assert!(s.switches_on.contains(&gate));
        // held doesn't keep flipping
        e.key(&mut s, (det, 0, true));
        for _ in 0..3 {
            e.tick(&mut s);
        }
        assert!(!s.switches_on.contains(&gate));
        // a press on the other input while one is held still counts
        e.deck_held.insert((page, key));
        e.tick(&mut s);
        assert!(s.switches_on.contains(&gate));
        e.deck_held.clear();
        e.key(&mut s, (det, 0, false));
        e.tick(&mut s);

        // a click on the display flips it too, and the gate follows
        set(&mut s, m, MergeConfig { any: false, on: false }.to_json());
        e.tick(&mut s);
        assert!(!s.switches_on.contains(&gate));

        // reloading the rack with an input held presses nothing
        e.key(&mut s, (det, 0, true));
        e.tick(&mut s);
        assert!(s.switches_on.contains(&gate));
        let saved = s.to_profile();
        s.apply_profile(&saved);
        e.tick(&mut s);
        e.tick(&mut s);
        assert!(merge_cfg(&s, m).on, "the held key isn't a new press");
    }

    #[test]
    fn merge_flips_on_every_press_of_a_toggle_key() {
        let (mut s, mut e) = setup();
        let det = add(&mut s, "Hotkey Detector", 0);
        let page = add(&mut s, "Stream Deck MK.2 Page", 160);
        let m = add(&mut s, "Control Merge", 640);
        let sw = add(&mut s, "A/B Switch", 800);
        let key = apricott_common::deck::key_jack(2);
        assert!(cable(&mut s, (det, 1), (m, 1)));
        assert!(cable(&mut s, (page, key), (m, 2)));
        assert!(cable(&mut s, (m, control::MERGE_OUTS[0]), (sw, 9)));
        // a toggle-mode detector: on at one press, off at the next
        set(&mut s, det, HotkeyConfig { combo: "F18".into(), hold: false, decay_ms: 0.0, fade_ms: 0.0 }.to_json());
        let mut p = apricott_common::deck::PageCfg::parse(&s.modules[s.module_by_uid(page).unwrap()].device_name);
        p.keys[2].mode = apricott_common::deck::KeyMode::Toggle;
        set(&mut s, page, p.to_json());
        e.tick(&mut s);
        e.tick(&mut s);
        for want in [true, false, true] {
            press(&mut s, &mut e, det);
            assert_eq!(s.switches_on.contains(&sw), want, "each hotkey press flips it");
        }
        // a toggle key on the deck: each press flips the key, and the merge
        for want in [false, true] {
            p.keys[2].on = !p.keys[2].on;
            set(&mut s, page, p.to_json());
            e.tick(&mut s);
            assert_eq!(s.switches_on.contains(&sw), want, "each deck press flips it");
        }
    }

    #[test]
    fn merge_any_mode_is_on_while_any_input_is() {
        let (mut s, mut e) = setup();
        let d1 = add(&mut s, "Hotkey Detector", 0);
        let d2 = add(&mut s, "Hotkey Detector", 160);
        let m = add(&mut s, "Control Merge", 320);
        let b = add(&mut s, "Control Board 2", 480);
        assert!(cable(&mut s, (d1, 1), (m, 3)));
        assert!(cable(&mut s, (d2, 1), (m, 4)));
        assert!(cable(&mut s, (m, control::MERGE_OUTS[1]), (b, control::board_jack(0, control::ROLE_MUTE))));
        set(&mut s, d1, HotkeyConfig { combo: "F9".into(), hold: true, decay_ms: 0.0, fade_ms: 0.0 }.to_json());
        set(&mut s, d2, HotkeyConfig { combo: "F10".into(), hold: true, decay_ms: 0.0, fade_ms: 250.0 }.to_json());
        set(&mut s, m, MergeConfig { any: true, on: false }.to_json());
        e.tick(&mut s);
        assert!(!board(&s, b).columns[0].cur().mute);
        e.key(&mut s, (d1, 0, true));
        e.tick(&mut s);
        assert!(board(&s, b).columns[0].cur().mute);
        e.key(&mut s, (d2, 0, true));
        e.tick(&mut s);
        e.key(&mut s, (d1, 0, false));
        e.tick(&mut s);
        assert!(board(&s, b).columns[0].cur().mute, "d2 still held");
        e.key(&mut s, (d2, 0, false));
        e.tick(&mut s);
        assert!(!board(&s, b).columns[0].cur().mute);
        assert!(!merge_cfg(&s, m).on, "any mode keeps no state");
    }

    #[test]
    fn merges_and_routers_chain_both_ways() {
        let (mut s, mut e) = setup();
        let d1 = add(&mut s, "Hotkey Detector", 0);
        let d2 = add(&mut s, "Hotkey Detector", 160);
        let m = add(&mut s, "Control Merge", 320);
        let r = add(&mut s, "A/B Router", 480);
        let m2 = add(&mut s, "Control Merge", 640);
        let gate = add(&mut s, "Key Gate", 800);
        // either key flips the router; its A side (IN unplugged: on) feeds a
        // second merge whose output drives the gate
        assert!(cable(&mut s, (d1, 1), (m, 1)));
        assert!(cable(&mut s, (d2, 1), (m, 2)));
        assert!(cable(&mut s, (m, control::MERGE_OUTS[0]), (r, control::ROUTER_TOGGLE)));
        assert!(cable(&mut s, (r, control::ROUTER_B), (m2, 1)));
        assert!(cable(&mut s, (m2, control::MERGE_OUTS[0]), (gate, 9)));
        for d in [d1, d2] {
            set(&mut s, d, HotkeyConfig { combo: "F9".into(), hold: true, decay_ms: 0.0, fade_ms: 0.0 }.to_json());
        }
        set(&mut s, m, MergeConfig { any: true, on: false }.to_json());
        e.tick(&mut s);
        e.tick(&mut s);
        assert!(!side_b(&s, r));
        press(&mut s, &mut e, d1);
        assert!(side_b(&s, r));
        // B newly selected counts as a press at the second merge
        e.tick(&mut s);
        assert!(merge_cfg(&s, m2).on);
        assert!(s.switches_on.contains(&gate));
        press(&mut s, &mut e, d2);
        assert!(!side_b(&s, r));
        e.tick(&mut s);
        assert!(merge_cfg(&s, m2).on, "B going quiet isn't a press");
    }

    #[test]
    fn router_with_in_unplugged_presses_profiles() {
        let (mut s, mut e) = setup();
        let r = add(&mut s, "A/B Router", 0);
        let det = add(&mut s, "Hotkey Detector", 160);
        let b = add(&mut s, "Control Board 2", 320);
        assert!(cable(&mut s, (det, 1), (r, control::ROUTER_TOGGLE)));
        assert!(cable(&mut s, (r, control::ROUTER_A), (b, control::board_jack(0, control::ROLE_P1))));
        assert!(cable(&mut s, (r, control::ROUTER_B), (b, control::board_jack(0, control::ROLE_P1 + 1))));
        set(&mut s, det, HotkeyConfig { combo: "F9".into(), hold: true, decay_ms: 0.0, fade_ms: 0.0 }.to_json());
        e.tick(&mut s);
        assert_eq!(board(&s, b).columns[0].active, 0);
        press(&mut s, &mut e, det);
        assert_eq!(board(&s, b).columns[0].active, 1, "B presses P2");
        press(&mut s, &mut e, det);
        assert_eq!(board(&s, b).columns[0].active, 0, "A presses P1");
        // the panel's own profile buttons still work while A stays on
        let mut st = board(&s, b);
        st.columns[0].active = 2;
        set(&mut s, b, st.to_json());
        e.tick(&mut s);
        assert_eq!(board(&s, b).columns[0].active, 2);
        set(&mut s, r, RouterConfig { b: true, ..Default::default() }.to_json());
        e.tick(&mut s);
        assert_eq!(board(&s, b).columns[0].active, 1);
    }

    #[test]
    fn router_chains_settle_and_restarts_dont_fire() {
        let (mut s, mut e) = setup();
        let r1 = add(&mut s, "A/B Router", 0);
        let r2 = add(&mut s, "A/B Router", 160);
        let r3 = add(&mut s, "A/B Router", 320);
        let r4 = add(&mut s, "A/B Router", 480);
        let r5 = add(&mut s, "A/B Router", 1600);
        let b = add(&mut s, "Control Board 2", 640);
        assert!(cable(&mut s, (r1, control::ROUTER_A), (r2, control::ROUTER_TOGGLE)));
        assert!(cable(&mut s, (r3, control::ROUTER_A), (r4, control::ROUTER_IN)));
        assert!(cable(&mut s, (r4, control::ROUTER_A), (b, control::board_jack(0, control::ROLE_MUTE))));
        // a restart: a fresh engine on a saved rack changes nothing
        for _ in 0..3 {
            e.tick(&mut s);
        }
        assert!(!side_b(&s, r2), "R2 doesn't flip");
        assert!(!board(&s, b).columns[0].cur().mute, "MUTE isn't pressed");

        // R3 to B and back: R4 sends again and MUTE is pressed at once
        set(&mut s, r3, RouterConfig { b: true, ..Default::default() }.to_json());
        e.tick(&mut s);
        set(&mut s, r3, RouterConfig { b: false, ..Default::default() }.to_json());
        e.tick(&mut s);
        assert!(board(&s, b).columns[0].cur().mute);

        // moving a cable to another input doesn't press it, even while
        // another router flips in the same tick
        let from = s.jack_at((r4, control::ROUTER_A)).unwrap();
        let id = s.cables.iter().find(|(_, c)| c.from_jack == from).unwrap().0;
        s.disconnect(id);
        assert!(cable(&mut s, (r4, control::ROUTER_A), (b, control::board_jack(1, control::ROLE_MUTE))));
        set(&mut s, r5, RouterConfig { b: true, ..Default::default() }.to_json());
        e.tick(&mut s);
        e.tick(&mut s);
        assert!(!board(&s, b).columns[1].cur().mute);

        // R1 to B turns R2's TOGGLE off, back to A turns it on: R2 flips
        set(&mut s, r1, RouterConfig { b: true, ..Default::default() }.to_json());
        e.tick(&mut s);
        set(&mut s, r1, RouterConfig { b: false, ..Default::default() }.to_json());
        e.tick(&mut s);
        e.tick(&mut s);
        assert!(side_b(&s, r2));
    }

    #[test]
    fn reloading_a_rack_presses_nothing() {
        let (mut s, mut e) = setup();
        let r = add(&mut s, "A/B Router", 0);
        let b = add(&mut s, "Control Board 2", 160);
        // IN unplugged: a steady on signal, A to P2
        assert!(cable(&mut s, (r, control::ROUTER_A), (b, control::board_jack(0, control::ROLE_P1 + 1))));
        e.tick(&mut s);
        assert_eq!(board(&s, b).columns[0].active, 0);
        let saved = s.to_profile();
        // R to B, then the saved rack (R on A) is loaded again
        set(&mut s, r, RouterConfig { b: true, ..Default::default() }.to_json());
        e.tick(&mut s);
        s.apply_profile(&saved);
        e.tick(&mut s);
        e.tick(&mut s);
        assert!(!side_b(&s, r));
        assert_eq!(board(&s, b).columns[0].active, 0, "P2 isn't pressed");
    }

    #[test]
    fn undo_flips_no_router() {
        let (mut s, mut e) = setup();
        let r1 = add(&mut s, "A/B Router", 0);
        let r2 = add(&mut s, "A/B Router", 160);
        assert!(cable(&mut s, (r1, control::ROUTER_A), (r2, control::ROUTER_TOGGLE)));
        e.tick(&mut s);
        // R1 to B turns R2's TOGGLE off; undo puts R1 back on A, TOGGLE on again
        s.checkpoint(None);
        set(&mut s, r1, RouterConfig { b: true, ..Default::default() }.to_json());
        e.tick(&mut s);
        s.undo_redo(false);
        assert!(!side_b(&s, r1));
        e.tick(&mut s);
        e.tick(&mut s);
        assert!(!side_b(&s, r2), "R2 doesn't flip");
    }

    #[test]
    fn composite_input_already_on_isnt_a_press() {
        let (mut s, mut e) = setup();
        let r = add(&mut s, "A/B Router", 0);
        let c = add(&mut s, "Composite Controller", 160);
        set(&mut s, c, CompositeConfig { value: 0.0, step: 0.1 }.to_json());
        // IN unplugged: a steady on signal into UP
        assert!(cable(&mut s, (r, control::ROUTER_A), (c, control::COMPOSITE_UP)));
        e.tick(&mut s);
        e.tick(&mut s);
        let value = |s: &ServiceState| CompositeConfig::parse(&s.modules[s.module_by_uid(c).unwrap()].device_name).value;
        assert_eq!(value(&s), 0.0);
        // a side just selected still presses it
        set(&mut s, r, RouterConfig { b: true, ..Default::default() }.to_json());
        e.tick(&mut s);
        set(&mut s, r, RouterConfig { b: false, ..Default::default() }.to_json());
        e.tick(&mut s);
        assert!((value(&s) - 0.1).abs() < 1e-6);
    }

    #[test]
    fn undo_and_redo_edits() {
        let (mut s, _) = setup();
        let det = add(&mut s, "Hotkey Detector", 0);
        let gate = add(&mut s, "Key Gate", 160);
        s.checkpoint(None);
        assert!(cable(&mut s, (det, 1), (gate, 9)));
        // a drag of settings: many edits, one undo step
        for i in 0..5 {
            s.checkpoint(Some(det));
            set(&mut s, det, HotkeyConfig { combo: format!("F{i}"), hold: false, decay_ms: 0.0, fade_ms: 0.0 }.to_json());
        }
        assert_eq!(s.undo.len(), 2);
        s.undo_redo(false);
        assert_eq!(HotkeyConfig::parse(&s.modules[s.module_by_uid(det).unwrap()].device_name).combo, "");
        assert_eq!(s.cables.len(), 1);
        s.undo_redo(false);
        assert_eq!(s.cables.len(), 0);
        s.undo_redo(true);
        s.undo_redo(true);
        assert_eq!(s.cables.len(), 1);
        assert_eq!(HotkeyConfig::parse(&s.modules[s.module_by_uid(det).unwrap()].device_name).combo, "F4");
        // a new edit clears redo
        s.undo_redo(false);
        s.checkpoint(None);
        assert!(s.redo.is_empty());
    }

    #[test]
    fn boards_dont_overlap_their_neighbours() {
        let (mut s, _) = setup();
        add(&mut s, "Control Board 8", 0);
        // inside the board's 944 x 528 footprint
        assert!(s.add_module_placed("Amplifier", new_uid(), [800, 300]).is_err());
        assert!(s.add_module_placed("Amplifier", new_uid(), [960, 0]).is_ok());
    }
}
