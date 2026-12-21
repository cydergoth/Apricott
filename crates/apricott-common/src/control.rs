//! Control boards and control signals (4-pin control cables).
// module settings live in device_name as JSON, so profiles save them

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// Cable colour index of a control cable, drawn as a 4-strand ribbon.
pub const RIBBON: usize = 1000;
pub const DATA_CABLE: usize = 1001;
/// Every module has its DATA side port on this jack.
pub const DATA_JACK: u8 = 200;

// Control Board jacks: column c uses 10*c + role, master is column 9
pub const ROLE_IN_L: u8 = 1;
pub const ROLE_IN_R: u8 = 2;
pub const ROLE_OUT_L: u8 = 3;
pub const ROLE_OUT_R: u8 = 4;
pub const ROLE_MUTE: u8 = 5;
pub const ROLE_P1: u8 = 6;
pub const ROLE_P3: u8 = 8;
pub const ROLE_COMP: u8 = 9;
pub const MASTER_COL: u8 = 9;

pub fn board_jack(col: u8, role: u8) -> u8 {
    col * 10 + role
}

pub fn board_role(num: u8) -> (u8, u8) {
    // 100+ are DATA outputs (per column, and every module's 200): no column
    if num >= 100 {
        return (NO_COL, 0);
    }
    (num / 10, num % 10)
}

/// DATA outputs don't belong to a fader column.
pub const NO_COL: u8 = 255;

/// Slider position of 0 dB: mid travel, so composite 0 is 0 dB.
pub const UNITY_POS: f32 = 0.5;

/// Slider travel (0..1) to dB; None = -inf.
/// Top half 0..+12 dB, bottom half down to -60 dB, -inf at the very bottom.
pub fn pos_to_db(p: f32) -> Option<f32> {
    let p = p.clamp(0.0, 1.0);
    if p <= 0.001 {
        None
    } else if p >= UNITY_POS {
        Some((p - UNITY_POS) / (1.0 - UNITY_POS) * 12.0)
    } else if p >= 0.25 {
        Some(-20.0 + (p - 0.25) / 0.25 * 20.0)
    } else {
        Some(-60.0 + p / 0.25 * 40.0)
    }
}

pub fn db_to_pos(db: Option<f32>) -> f32 {
    match db {
        None => 0.0,
        Some(db) if db >= 0.0 => (UNITY_POS + db / 12.0 * (1.0 - UNITY_POS)).min(1.0),
        Some(db) if db >= -20.0 => 0.25 + (db + 20.0) / 20.0 * 0.25,
        Some(db) => ((db + 60.0) / 40.0 * 0.25).max(0.0),
    }
}

// scale 0 taper: 0 dB at 3/4 of travel
fn old_pos_to_db(p: f32) -> Option<f32> {
    let p = p.clamp(0.0, 1.0);
    if p <= 0.001 {
        None
    } else if p >= 0.75 {
        Some((p - 0.75) / 0.25 * 12.0)
    } else if p >= 0.25 {
        Some(-30.0 + (p - 0.25) / 0.5 * 30.0)
    } else {
        Some(-60.0 + p / 0.25 * 30.0)
    }
}

pub fn pos_to_gain(p: f32) -> f32 {
    pos_to_db(p).map(|db| 10f32.powf(db / 20.0)).unwrap_or(0.0)
}

pub fn db_text(p: f32) -> String {
    match pos_to_db(p) {
        None => "-INF dB".into(),
        Some(db) if db.abs() < 0.05 => "0.0 dB".into(),
        Some(db) => format!("{db:+.1} dB"),
    }
}

/// Maps a composite value (-1..+1) onto slider travel (0..1).
/// Apricott Output's VOL control output: the desktop's master volume.
pub const OUTPUT_VOL: u8 = 10;

/// The desktop's volume for a device (0..1.5 as desktop mixers show it, a
/// cubic scale) as a control value: the position where a fader gives the same
/// gain (100% is unity, the middle). Muted is the bottom.
pub fn desktop_volume_to_composite(volume: f32, mute: bool) -> f32 {
    let linear = volume.max(0.0).powi(3);
    let pos = if mute || linear <= 0.0 { 0.0 } else { db_to_pos(Some(20.0 * linear.log10())) };
    pos * 2.0 - 1.0
}

pub fn composite_to_pos(v: f32) -> f32 {
    ((v.clamp(-1.0, 1.0) + 1.0) / 2.0).clamp(0.0, 1.0)
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
pub struct Slot {
    /// Slider position 0..1.
    pub level: f32,
    pub mute: bool,
}

impl Default for Slot {
    fn default() -> Self {
        Slot { level: UNITY_POS, mute: false }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Strip {
    #[serde(default)]
    pub name: String,
    /// Profiles 1/2/3.
    #[serde(default)]
    pub slots: [Slot; 3],
    /// index into slots
    #[serde(default)]
    pub active: u8,
}

impl Strip {
    pub fn cur(&self) -> Slot {
        self.slots[(self.active as usize).min(2)]
    }
    pub fn cur_mut(&mut self) -> &mut Slot {
        &mut self.slots[(self.active as usize).min(2)]
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct BoardState {
    #[serde(default)]
    pub columns: Vec<Strip>,
    /// Master slider position 0..1.
    #[serde(default = "unity")]
    pub master: f32,
    /// 0: 0 dB at 3/4 travel (converted to 1 on load), 1: 0 dB at mid travel.
    #[serde(default)]
    pub scale: u8,
}

fn unity() -> f32 {
    UNITY_POS
}

fn from_json<T: DeserializeOwned>(s: &str, fallback: impl FnOnce() -> T) -> T {
    serde_json::from_str(s).unwrap_or_else(|_| fallback())
}

fn to_json_string<T: Serialize>(v: &T) -> String {
    serde_json::to_string(v).unwrap_or_default()
}

impl BoardState {
    /// Missing columns are added as CH n.
    pub fn parse(device_name: &str, cols: usize) -> Self {
        let mut b = from_json(device_name, || BoardState { columns: vec![], master: UNITY_POS, scale: 1 });
        if b.scale == 0 {
            let conv = |p: f32| (db_to_pos(old_pos_to_db(p)) * 1000.0).round() / 1000.0;
            b.master = conv(b.master);
            for s in &mut b.columns {
                for slot in &mut s.slots {
                    slot.level = conv(slot.level);
                }
            }
            b.scale = 1;
        }
        b.columns.truncate(cols);
        while b.columns.len() < cols {
            let n = b.columns.len() + 1;
            b.columns.push(Strip { name: format!("CH {n}"), slots: Default::default(), active: 0 });
        }
        b
    }
    pub fn to_json(&self) -> String {
        to_json_string(self)
    }
}

/// Counts fader columns from the board's jacks.
pub fn board_columns(jack_nums: impl Iterator<Item = u8>) -> usize {
    jack_nums
        .map(board_role)
        .filter(|(c, r)| *c != MASTER_COL && *r == ROLE_IN_L)
        .map(|(c, _)| c as usize + 1)
        .max()
        .unwrap_or(0)
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct HotkeyConfig {
    /// Key combo ("Ctrl+Shift+F"); empty = none yet.
    #[serde(default)]
    pub combo: String,
    /// On while held; otherwise each press toggles.
    #[serde(default)]
    pub hold: bool,
    /// hold mode: stays on this long after release
    #[serde(default)]
    pub decay_ms: f32,
    /// mute ramp time, ms
    #[serde(default)]
    pub fade_ms: f32,
}

impl HotkeyConfig {
    pub fn parse(s: &str) -> Self {
        from_json(s, || HotkeyConfig { combo: String::new(), hold: false, decay_ms: 0.0, fade_ms: 0.0 })
    }
    pub fn to_json(&self) -> String {
        to_json_string(self)
    }
}

// dial ranges, ms
pub const DECAY_MAX_MS: f32 = 2000.0;
pub const FADE_MAX_MS: f32 = 3000.0;

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct CompositeConfig {
    /// -1..+1
    #[serde(default)]
    pub value: f32,
    /// Change per UP / DN press.
    #[serde(default = "default_step")]
    pub step: f32,
}

fn default_step() -> f32 {
    0.1
}

pub const STEP_MIN: f32 = 0.01;
pub const STEP_MAX: f32 = 0.5;

// Composite Controller inputs are UP 7, DN 8, RST 9; outputs are jacks 1-6.
pub const COMPOSITE_UP: u8 = 7;
pub const COMPOSITE_RESET: u8 = 9;

impl CompositeConfig {
    pub fn parse(s: &str) -> Self {
        from_json(s, || CompositeConfig { value: 0.0, step: default_step() })
    }
    pub fn to_json(&self) -> String {
        to_json_string(self)
    }
    /// 0 = UP, 1 = DN, anything else resets.
    pub fn press(&mut self, button: u8) {
        self.value = match button {
            0 => self.value + self.step,
            1 => self.value - self.step,
            _ => 0.0,
        };
        self.value = ((self.value.clamp(-1.0, 1.0)) * 1000.0).round() / 1000.0;
    }
}

// Thanks to cydergoth (#6).
/// Names shown instead of A and B; empty means the letter.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
pub struct AbNames {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name_a: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name_b: String,
}

impl AbNames {
    /// An A/B Switch or A/B Selector's names, from its settings.
    pub fn parse(s: &str) -> Self {
        if s.trim_start().starts_with('{') {
            from_json(s, AbNames::default)
        } else {
            AbNames::default()
        }
    }
    pub fn to_json(&self) -> String {
        if self.any() {
            to_json_string(self)
        } else {
            String::new()
        }
    }
    /// Side B's name if `b`, else side A's.
    pub fn side(&self, b: bool) -> String {
        let (name, letter) = if b { (self.name_b.trim(), "B") } else { (self.name_a.trim(), "A") };
        (if name.is_empty() { letter } else { name }).to_string()
    }
    pub fn any(&self) -> bool {
        !(self.name_a.trim().is_empty() && self.name_b.trim().is_empty())
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
pub struct RouterConfig {
    /// Output B is selected; otherwise A.
    #[serde(default)]
    pub b: bool,
    #[serde(default, flatten)]
    pub names: AbNames,
}

// A/B Router inputs are IN 1, TOGGLE 2; outputs are A 3, B 4.
pub const ROUTER_IN: u8 = 1;
pub const ROUTER_TOGGLE: u8 = 2;
pub const ROUTER_A: u8 = 3;
pub const ROUTER_B: u8 = 4;

impl RouterConfig {
    pub fn parse(s: &str) -> Self {
        from_json(s, RouterConfig::default)
    }
    pub fn to_json(&self) -> String {
        to_json_string(self)
    }
    /// The output jack carrying the signal.
    pub fn out_jack(&self) -> u8 {
        if self.b { ROUTER_B } else { ROUTER_A }
    }
}

/// Control Merge: several control signals into one. Toggle mode (the default)
/// flips the output on each press at any input; Any mode is on while any input is.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
pub struct MergeConfig {
    /// Any mode (on while any input is on); otherwise toggle.
    #[serde(default)]
    pub any: bool,
    /// Toggle mode: the output's state.
    #[serde(default)]
    pub on: bool,
}

// Control Merge inputs are 1..=4, outputs 5 and 6 (the same signal).
pub const MERGE_IN_FIRST: u8 = 1;
pub const MERGE_IN_LAST: u8 = 4;
pub const MERGE_OUTS: [u8; 2] = [5, 6];

impl MergeConfig {
    pub fn parse(s: &str) -> Self {
        from_json(s, MergeConfig::default)
    }
    pub fn to_json(&self) -> String {
        to_json_string(self)
    }
}

/// Command module: shell commands run by its control input.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
pub struct CommandConfig {
    /// Shown on the panel instead of the command.
    #[serde(default)]
    pub name: String,
    /// Run on each press (or, in on/off mode, when the input turns on).
    #[serde(default)]
    pub cmd_on: String,
    /// On/off mode: run when the input turns off.
    #[serde(default)]
    pub cmd_off: String,
    /// On/off mode: cmd_on at an on edge, cmd_off at an off edge.
    /// Otherwise each press runs cmd_on.
    #[serde(default)]
    pub on_off: bool,
    /// Bumped by the panel's TEST button: each change runs cmd_on once.
    #[serde(default)]
    pub test: u32,
}

// Command input jack.
pub const COMMAND_IN: u8 = 1;

impl CommandConfig {
    pub fn parse(s: &str) -> Self {
        from_json(s, CommandConfig::default)
    }
    pub fn to_json(&self) -> String {
        to_json_string(self)
    }
    /// What the panel shows: the name, else the press command.
    pub fn title(&self) -> &str {
        if !self.name.trim().is_empty() {
            self.name.trim()
        } else if !self.cmd_on.trim().is_empty() {
            self.cmd_on.trim()
        } else {
            "NO COMMAND"
        }
    }
}

/// Script module: a command whose output is published on the DATA port.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
pub struct ScriptConfig {
    /// Shown on the panel until the script has output.
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub cmd: String,
    /// Run every this many seconds; 0: only on a press at IN or RUN.
    #[serde(default)]
    pub every_s: u32,
    /// Bumped by the panel's RUN button: each change runs it once.
    #[serde(default)]
    pub test: u32,
}

// Script input jack: a press runs it now.
pub const SCRIPT_IN: u8 = 1;
/// The intervals the panel steps through (seconds; 0: manual).
pub const SCRIPT_EVERY: [u32; 10] = [0, 1, 2, 5, 10, 30, 60, 300, 900, 3600];

impl ScriptConfig {
    pub fn parse(s: &str) -> Self {
        from_json(s, ScriptConfig::default)
    }
    pub fn to_json(&self) -> String {
        to_json_string(self)
    }
    pub fn title(&self) -> &str {
        if !self.name.trim().is_empty() {
            self.name.trim()
        } else if !self.cmd.trim().is_empty() {
            self.cmd.trim()
        } else {
            "NO SCRIPT"
        }
    }
    /// The interval for the panel: MANUAL, 5 S, 1 MIN, 1 H.
    pub fn every_text(&self) -> String {
        match self.every_s {
            0 => "MANUAL".into(),
            s if s % 3600 == 0 => format!("{} H", s / 3600),
            s if s % 60 == 0 => format!("{} MIN", s / 60),
            s => format!("{s} S"),
        }
    }
    /// The next (or previous) interval on the panel's list.
    pub fn step_every(&mut self, up: bool) {
        let i = SCRIPT_EVERY.iter().position(|e| *e >= self.every_s).unwrap_or(0);
        let n = SCRIPT_EVERY.len();
        self.every_s = SCRIPT_EVERY[if up { (i + 1) % n } else { (i + n - 1) % n }];
    }
}

/// System module settings.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
pub struct SystemConfig {
    /// Seconds between samples (0 counts as 1).
    #[serde(default)]
    pub every_s: u32,
    /// The mount point the disk values are for; empty: /.
    #[serde(default)]
    pub disk: String,
    /// The network interface the rates are for; empty: all physical ones.
    #[serde(default)]
    pub net: String,
}

/// The sample intervals the panel steps through (seconds).
pub const SYSTEM_EVERY: [u32; 5] = [1, 2, 5, 10, 30];
/// System modules' extra DATA outputs (each sends everything).
pub const SYSTEM_OUTS: std::ops::RangeInclusive<u8> = 201..=208;

impl SystemConfig {
    pub fn parse(s: &str) -> Self {
        from_json(s, SystemConfig::default)
    }
    pub fn to_json(&self) -> String {
        to_json_string(self)
    }
    pub fn every(&self) -> u32 {
        self.every_s.max(1)
    }
    pub fn disk_path(&self) -> &str {
        if self.disk.trim().is_empty() { "/" } else { self.disk.trim() }
    }
    pub fn step_every(&mut self, up: bool) {
        let i = SYSTEM_EVERY.iter().position(|e| *e >= self.every()).unwrap_or(0);
        let n = SYSTEM_EVERY.len();
        self.every_s = SYSTEM_EVERY[if up { (i + 1) % n } else { (i + n - 1) % n }];
    }
}

/// GPU module settings.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
pub struct GpuConfig {
    /// Seconds between samples (0 counts as 1).
    #[serde(default)]
    pub every_s: u32,
    /// Which GPU: NVIDIA ones first (driver order), then AMD ones.
    #[serde(default)]
    pub index: u32,
}

impl GpuConfig {
    pub fn parse(s: &str) -> Self {
        from_json(s, GpuConfig::default)
    }
    pub fn to_json(&self) -> String {
        to_json_string(self)
    }
    pub fn every(&self) -> u32 {
        self.every_s.max(1)
    }
    pub fn step_every(&mut self, up: bool) {
        let i = SYSTEM_EVERY.iter().position(|e| *e >= self.every()).unwrap_or(0);
        let n = SYSTEM_EVERY.len();
        self.every_s = SYSTEM_EVERY[if up { (i + 1) % n } else { (i + n - 1) % n }];
    }
}

pub fn value_text(v: f32) -> String {
    if v.abs() < 0.005 {
        "0.00".into()
    } else {
        format!("{v:+.2}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ab_side_names() {
        let n = AbNames { name_a: "Analog".into(), name_b: " Headphone ".into() };
        assert_eq!((n.side(false), n.side(true)), ("Analog".to_string(), "Headphone".to_string()));
        assert_eq!(AbNames::parse(&n.to_json()), n);
        // unnamed: the letters, and nothing stored
        let blank = AbNames::default();
        assert_eq!((blank.side(false), blank.side(true)), ("A".to_string(), "B".to_string()));
        assert_eq!(blank.to_json(), "");
        // an old switch setting ("hold|key") has no names
        assert_eq!(AbNames::parse("hold|Ctrl+F"), blank);
        // a name with | is never read as an old switch setting
        let piped = AbNames { name_a: "Line|In".into(), name_b: String::new() }.to_json();
        assert_eq!(crate::module::switch_config(&piped).1, "");
        // routers keep their state, and older ones (no names) still load
        let r = RouterConfig { b: true, names: n.clone() };
        assert_eq!(RouterConfig::parse(&r.to_json()), r);
        assert_eq!(RouterConfig::parse(r#"{"b":true}"#), RouterConfig { b: true, names: AbNames::default() });
    }

    #[test]
    fn taper_ends_and_unity() {
        assert_eq!(pos_to_db(0.0), None);
        assert!((pos_to_db(UNITY_POS).unwrap()).abs() < 1e-5);
        assert!((pos_to_db(1.0).unwrap() - 12.0).abs() < 1e-5);
        assert!((pos_to_gain(UNITY_POS) - 1.0).abs() < 1e-5);
        assert_eq!(db_text(0.0), "-INF dB");
        assert_eq!(db_text(UNITY_POS), "0.0 dB");
        // monotonic
        let mut last = -1000.0;
        for i in 1..=100 {
            let db = pos_to_db(i as f32 / 100.0).unwrap();
            assert!(db > last);
            last = db;
        }
    }

    #[test]
    fn old_scale_keeps_db() {
        let old = r#"{"columns":[{"name":"CH 1","slots":[{"level":0.75,"mute":false},{"level":0.25,"mute":true},{"level":1.0,"mute":false}],"active":0}],"master":0.0}"#;
        let b = BoardState::parse(old, 1);
        assert_eq!(b.scale, 1);
        assert_eq!(b.columns[0].slots[0].level, UNITY_POS);
        assert!((pos_to_db(b.columns[0].slots[1].level).unwrap() + 30.0).abs() < 0.15);
        assert_eq!(b.columns[0].slots[2].level, 1.0);
        assert_eq!(b.master, 0.0);
        // converted once only
        assert_eq!(BoardState::parse(&b.to_json(), 1), b);
    }

    #[test]
    fn db_round_trips() {
        for i in 1..=100 {
            let p = i as f32 / 100.0;
            assert!((db_to_pos(pos_to_db(p)) - p).abs() < 1e-4, "{p}");
        }
    }

    #[test]
    fn composite_maps_absolute() {
        assert_eq!(composite_to_pos(-1.0), 0.0);
        assert_eq!(composite_to_pos(0.0), 0.5);
        assert_eq!(pos_to_db(composite_to_pos(0.0)), Some(0.0)); // composite 0 = 0 dB
        assert_eq!(composite_to_pos(1.0), 1.0);
    }

    #[test]
    fn board_parse_resizes() {
        let b = BoardState::parse("default", 4);
        assert_eq!(b.columns.len(), 4);
        assert_eq!(b.columns[2].name, "CH 3");
        let mut b2 = b.clone();
        b2.columns[1].cur_mut().mute = true;
        let back = BoardState::parse(&b2.to_json(), 4);
        assert_eq!(back, b2);
        assert_eq!(BoardState::parse(&b2.to_json(), 2).columns.len(), 2);
    }

    #[test]
    fn composite_press() {
        let mut c = CompositeConfig::parse("");
        c.step = 0.4;
        c.press(0);
        c.press(0);
        c.press(0);
        assert_eq!(c.value, 1.0);
        c.press(1);
        assert!((c.value - 0.6).abs() < 1e-6);
        c.press(2);
        assert_eq!(c.value, 0.0);
    }

    #[test]
    fn column_count() {
        let nums = [1u8, 2, 3, 4, 11, 12, 13, 14, 93, 94, 99, 100, 101, 109, 200];
        assert_eq!(board_columns(nums.into_iter()), 2);
    }
}

#[cfg(test)]
mod desktop_volume_tests {
    use super::*;

    #[test]
    fn desktop_volume_maps_to_the_same_gain() {
        let pos = |v, m| composite_to_pos(desktop_volume_to_composite(v, m));
        assert!((pos(1.0, false) - UNITY_POS).abs() < 1e-6, "100% is unity");
        // 50% on the desktop's cubic scale is 0.125 linear, about -18 dB
        let p = pos(0.5, false);
        assert!((pos_to_db(p).unwrap() - 20.0 * 0.125f32.log10()).abs() < 0.01);
        assert_eq!(pos(0.8, true), 0.0, "muted");
        assert_eq!(pos(0.0, false), 0.0);
        // 150% is about +10.6 dB, still on the fader
        assert!((pos_to_db(pos(1.5, false)).unwrap() - 10.57).abs() < 0.05);
    }
}
