//! Stream Deck modules: the Stream Deck + (8 keys, 4 dials, touch strip) and
//! 15-key decks such as the MK.2 (keys only).
// only the page shown on the deck gets key/dial input; other pages keep their outputs

use serde::{Deserialize, Serialize};

// ---- Stream Deck Page jack numbers ----
/// Key outputs K1..K8: 1..8.
pub const KEY_OUT: u8 = 1;
/// Key outputs K9..K15 (15-key pages): 51..57, clear of the dial and strip jacks.
pub const KEY_OUT_HI: u8 = 51;
/// Dial value outputs D1..D4: 11..14.
pub const DIAL_OUT: u8 = 11;
/// Dial press outputs P1..P4: 21..24.
pub const PRESS_OUT: u8 = 21;
/// Strip section DATA inputs S1..S4: 31..34.
pub const STRIP_IN: u8 = 31;
/// Key DATA inputs S1..S15 (15-key pages): 61..75. A key with one wired shows
/// that module's info (name, value, level bar or light) instead of a label.
pub const KEY_INFO_IN: u8 = 61;
/// The page's DECK input, wired from a Stream Deck module to say which deck it is on.
pub const DECK_IN: u8 = 40;
/// Stream Deck module DECK outputs 1..6 (one per page).
pub const DECK_OUT: u8 = 1;
pub const DECK_OUTS: u8 = 6;

/// Most keys a page has (a 15-key deck). A Stream Deck + page has 8.
pub const KEYS: usize = 15;
/// Most dials a page has (Stream Deck +). A 15-key page has none.
pub const DIALS: usize = 4;

/// Output jack of key `k` (0-based).
pub fn key_jack(k: usize) -> u8 {
    if k < 8 {
        KEY_OUT + k as u8
    } else {
        KEY_OUT_HI + (k - 8) as u8
    }
}

/// DATA input jack of key `k` (0-based).
pub fn key_info_jack(k: usize) -> u8 {
    KEY_INFO_IN + k as u8
}

/// Key (0-based) of output jack `n`, if it is a key output.
pub fn key_of_jack(n: u8) -> Option<usize> {
    match n {
        1..=8 => Some((n - KEY_OUT) as usize),
        51..=57 => Some((n - KEY_OUT_HI) as usize + 8),
        _ => None,
    }
}

/// Keys and dials a page module has, from its jack numbers.
pub fn page_size(jacks: impl IntoIterator<Item = u8>) -> (usize, usize) {
    jacks.into_iter().fold((0, 0), |(k, d), n| {
        (k + key_of_jack(n).is_some() as usize, d + (DIAL_OUT..DIAL_OUT + DIALS as u8).contains(&n) as usize)
    })
}

/// Which kind of hardware a Stream Deck module drives.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub enum DeckModel {
    /// Stream Deck +: 8 keys, 4 dials, touch strip.
    Plus,
    /// 15 keys (5 x 3), no dials: Stream Deck MK.2 and the original Stream Deck.
    Keys15,
}

/// Module name of the 15-key deck module (assets/modules/StreamDeckMK2).
pub const MK2_MODULE: &str = "Stream Deck MK.2";

impl DeckModel {
    /// The model a Stream Deck module drives, from its module name.
    pub fn of_module(type_name: &str) -> Self {
        if type_name == MK2_MODULE {
            DeckModel::Keys15
        } else {
            DeckModel::Plus
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            DeckModel::Plus => "Stream Deck +",
            DeckModel::Keys15 => "Stream Deck MK.2",
        }
    }
    /// For the module's small LCD.
    pub fn short(self) -> &'static str {
        match self {
            DeckModel::Plus => "SD+",
            DeckModel::Keys15 => "MK.2",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug, Default)]
pub enum KeyMode {
    /// On while held.
    #[default]
    Push,
    /// Each press switches on/off.
    Toggle,
    /// Shows another page on the deck.
    Page,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
pub struct KeyCfg {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub mode: KeyMode,
    /// Page mode: uid of the Stream Deck Page to show.
    #[serde(default)]
    pub target: u64,
    /// Toggle mode: current state.
    #[serde(default)]
    pub on: bool,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct DialCfg {
    #[serde(default)]
    pub label: String,
    /// -1..+1.
    #[serde(default)]
    pub value: f32,
    /// Change per detent.
    #[serde(default = "default_step")]
    pub step: f32,
    /// Pressing the dial also resets the value to 0.
    #[serde(default = "yes")]
    pub reset_on_press: bool,
    /// Press output: false = on while held, true = each press toggles.
    #[serde(default)]
    pub press_toggle: bool,
    /// Toggle mode: current state of the press output.
    #[serde(default)]
    pub press_on: bool,
}

fn default_step() -> f32 {
    0.05
}
fn yes() -> bool {
    true
}

impl Default for DialCfg {
    fn default() -> Self {
        DialCfg { label: String::new(), value: 0.0, step: default_step(), reset_on_press: true, press_toggle: false, press_on: false }
    }
}

impl DialCfg {
    pub fn turn(&mut self, detents: i32) {
        self.value = ((self.value + detents as f32 * self.step).clamp(-1.0, 1.0) * 1000.0).round() / 1000.0;
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct StripCfg {
    /// Property id of the module wired into this section; empty = the first one.
    #[serde(default)]
    pub prop: String,
    /// Show the info tag in the title ("CH 1 live level"), else just "CH 1".
    #[serde(default = "yes")]
    pub tag: bool,
    /// Tapping the section switches between `prop` and `prop2`; off = static.
    #[serde(default)]
    pub two: bool,
    #[serde(default)]
    pub prop2: String,
    /// The view showing (0 / 1).
    #[serde(default)]
    pub view: u8,
}

impl StripCfg {
    /// The property shown now.
    pub fn shown(&self) -> &str {
        if self.two && self.view == 1 {
            &self.prop2
        } else {
            &self.prop
        }
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
pub struct PageCfg {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub keys: Vec<KeyCfg>,
    #[serde(default)]
    pub dials: Vec<DialCfg>,
    #[serde(default)]
    pub strip: Vec<StripCfg>,
    /// What each key shows from the module wired into its DATA input (only
    /// `prop` and `tag` apply: a press is the key's own action).
    #[serde(default)]
    pub key_info: Vec<StripCfg>,
}

impl Default for StripCfg {
    fn default() -> Self {
        StripCfg { prop: String::new(), tag: true, two: false, prop2: String::new(), view: 0 }
    }
}

impl PageCfg {
    pub fn parse(s: &str) -> Self {
        let mut p: PageCfg = serde_json::from_str(s).unwrap_or_default();
        p.keys.resize(KEYS, KeyCfg::default());
        p.dials.resize(DIALS, DialCfg::default());
        p.strip.resize(DIALS, StripCfg::default());
        p.key_info.resize(KEYS, StripCfg::default());
        if p.name.trim().is_empty() {
            p.name = "PAGE".into();
        }
        p
    }
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct DeckCfg {
    /// Serial of the Stream Deck this module drives; empty = none, deck left alone.
    #[serde(default)]
    pub serial: String,
    /// uid of the Stream Deck Page shown on the deck (0: the first one).
    #[serde(default)]
    pub page: u64,
    /// Percent.
    #[serde(default = "default_brightness")]
    pub brightness: u8,
}

fn default_brightness() -> u8 {
    60
}

impl DeckCfg {
    pub fn parse(s: &str) -> Self {
        serde_json::from_str(s).unwrap_or(DeckCfg { serial: String::new(), page: 0, brightness: default_brightness() })
    }
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

/// The page shown: the configured one, else the first (top-left). `pages`: (uid, pos).
pub fn current_page(cfg_page: u64, pages: &[(u64, [i32; 2])]) -> Option<u64> {
    if pages.iter().any(|(u, _)| *u == cfg_page) {
        return Some(cfg_page);
    }
    pages.iter().min_by_key(|(_, p)| (p[1], p[0])).map(|(u, _)| *u)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_cfg_fills_in() {
        let p = PageCfg::parse("default");
        assert_eq!((p.keys.len(), p.dials.len(), p.strip.len(), p.key_info.len()), (15, 4, 4, 15));
        assert_eq!(p.name, "PAGE");
        assert!(p.dials[0].reset_on_press);
        assert_eq!(PageCfg::parse(&p.to_json()), p);
    }

    #[test]
    fn key_jacks_round_trip_and_miss_other_jacks() {
        for k in 0..KEYS {
            assert_eq!(key_of_jack(key_jack(k)), Some(k));
        }
        let keys: Vec<u8> = (0..KEYS).map(key_jack).collect();
        let info: Vec<u8> = (0..KEYS).map(key_info_jack).collect();
        for other in (DIAL_OUT..DIAL_OUT + 4).chain(PRESS_OUT..PRESS_OUT + 4).chain(STRIP_IN..STRIP_IN + 4).chain(info.iter().copied()).chain([DECK_IN, 200]) {
            assert!(!keys.contains(&other), "{other}");
            assert_eq!(key_of_jack(other), None);
        }
        let plus = (1..=8).chain(11..=14).chain(21..=24).chain(31..=34).chain([40, 200]);
        assert_eq!(page_size(plus), (8, 4));
        assert_eq!(page_size(keys.iter().copied().chain(info.iter().copied()).chain([40, 200])), (15, 0));
    }

    #[test]
    fn dials_step_and_clamp() {
        let mut d = DialCfg::default();
        d.turn(3);
        assert!((d.value - 0.15).abs() < 1e-6);
        d.turn(-100);
        assert_eq!(d.value, -1.0);
    }

    #[test]
    fn current_page_falls_back_to_first() {
        let pages = [(5, [300, 0]), (9, [0, 0])];
        assert_eq!(current_page(5, &pages), Some(5));
        assert_eq!(current_page(77, &pages), Some(9));
        assert_eq!(current_page(0, &[]), None);
    }
}
