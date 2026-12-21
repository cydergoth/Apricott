//! Control signals over 4-pin control cables, run every service tick.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::time::Instant;

use apricott_common::control::{self, BoardState, CompositeConfig, HotkeyConfig, RouterConfig};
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
                    for (i, k) in p.keys.iter().enumerate() {
                        let n = apricott_common::deck::KEY_OUT + i as u8;
                        let on = if k.mode == apricott_common::deck::KeyMode::Toggle { k.on } else { self.deck_held.contains(&(m.uid, n)) };
                        jack_out.insert((m.uid, n), Signal::Gate { on, fade_ms: 0.0 });
                    }
                    for (i, d) in p.dials.iter().enumerate() {
                        jack_out.insert((m.uid, apricott_common::deck::DIAL_OUT + i as u8), Signal::Value(d.value));
                        let n = apricott_common::deck::PRESS_OUT + i as u8;
                        let on = if d.press_toggle { d.press_on } else { self.deck_held.contains(&(m.uid, n)) };
                        jack_out.insert((m.uid, n), Signal::Gate { on, fade_ms: 0.0 });
                    }
                }
                _ => {}
            }
        }
        if on_now != self.on {
            self.on = on_now;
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
        for c in state.cables.values() {
            let (Some(&(fu, fnum, fs)), Some(&(tu, tn, _))) = (owner.get(&c.from_jack), owner.get(&c.to_jack)) else { continue };
            if fs != SignalKind::Control {
                continue;
            }
            plugged.insert((tu, tn));
            if let Some(sig) = jack_out.get(&(fu, fnum)).or_else(|| out.get(&fu)) {
                inputs.insert((tu, tn), *sig);
            }
        }

        // ---- routers ----
        // IN goes out on the selected side only, IN unplugged is a steady on signal.
        // Their outputs need this tick's inputs, so they're delivered here.
        let mut routers: Vec<(u64, RouterConfig)> = state
            .modules
            .values()
            .filter(|m| m.audio_kind == AudioKind::AbRouter)
            .map(|m| (m.uid, RouterConfig::parse(&m.device_name)))
            .collect();
        let ids: HashSet<u64> = routers.iter().map(|(uid, _)| *uid).collect();
        let fed: Vec<(Jack, Jack)> = state
            .cables
            .values()
            .filter_map(|c| {
                let (&(fu, fnum, _), &(tu, tn, _)) = (owner.get(&c.from_jack)?, owner.get(&c.to_jack)?);
                (ids.contains(&fu) && (control::ROUTER_A..=control::ROUTER_B).contains(&fnum)).then_some(((fu, fnum), (tu, tn)))
            })
            .collect();
        // route once so routers feeding a TOGGLE are seen, flip on TOGGLE on edges,
        // then route again with the new sides
        route(&routers, &plugged, &fed, &mut inputs);
        let mut router_sets: Vec<(u64, String)> = Vec::new();
        let mut toggles = HashMap::new();
        for (uid, c) in &mut routers {
            let on = inputs.get(&(*uid, control::ROUTER_TOGGLE)).is_some_and(|s| s.on());
            if on && self.toggles.get(uid) == Some(&false) {
                c.b = !c.b;
                router_sets.push((*uid, c.to_json()));
            }
            toggles.insert(*uid, on);
        }
        let side_flipped = routers.iter().any(|(uid, c)| self.sides.get(uid).is_some_and(|b| *b != c.b));
        let routed = route(&routers, &plugged, &fed, &mut inputs);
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
        self.sending = routed.into_keys().collect();
        self.sides = routers.iter().map(|(uid, c)| (*uid, c.b)).collect();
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
                _ => {}
            }
        }
        self.last_in = inputs;
        for (uid, b) in boards {
            state.set_module_state(uid, b.to_json());
        }
        for (uid, cfg) in composite_sets.into_iter().chain(router_sets) {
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

// Router outputs delivered to the inputs they feed; one pass per router
// settles any chain of routers feeding routers. A loop of routers stops after
// those passes too, and ends up sending nothing.
fn route(
    routers: &[(u64, RouterConfig)],
    plugged: &HashSet<Jack>,
    fed: &[(Jack, Jack)],
    inputs: &mut HashMap<Jack, Signal>,
) -> HashMap<Jack, Signal> {
    let mut routed = HashMap::new();
    for _ in 0..routers.len() {
        routed = routers
            .iter()
            .filter_map(|(uid, c)| {
                let sig = if plugged.contains(&(*uid, control::ROUTER_IN)) {
                    *inputs.get(&(*uid, control::ROUTER_IN))?
                } else {
                    Signal::Gate { on: true, fade_ms: 0.0 }
                };
                Some(((*uid, c.out_jack()), sig))
            })
            .collect();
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
