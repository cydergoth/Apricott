use serde::{Deserialize, Serialize};

use crate::id::{JackId, ModuleId};
use crate::jack::{Jack, JackDef};

/// What kind of audio processing this module performs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioKind {
    #[default]
    Passthrough,
    HardwareOutput,
    HardwareInput,
    AppSource,
    AppSink,
    LuaProcessor,
    /// Apricott's virtual output: carries every app without its own App Source.
    ApricottOutput,
    /// Apricott's virtual input: what every app without its own App Sink hears.
    ApricottInput,
    /// A named virtual mic device (input jacks: what apps picking it hear).
    VirtualMic,
    /// A named virtual output device (output jacks: what apps play into it).
    VirtualOutput,
    /// Key Gate / A/B Switch / A/B Selector: flips between two states by key or click.
    Switch,
    /// Control Board 2/4/8: fader columns summed into a master out (BoardState JSON).
    ControlBoard,
    /// Hotkey Detector: a hotkey as an on/off control signal (6 outputs).
    HotkeyDetector,
    /// Composite Controller: a -1..+1 control signal (6 outputs).
    CompositeController,
    /// A/B Router: passes the control signal at IN to output A or B.
    AbRouter,
    /// Control Merge: up to 4 control inputs into one signal (toggle on any press, or any on).
    ControlMerge,
    /// Command: runs a shell command when its control input is pressed (or turns on / off).
    Command,
    /// Script: runs a command on a timer or a press and publishes its output as data.
    Script,
    /// System: CPU, memory, temperatures, disk and network as data.
    System,
    /// GPU: load, temperature, VRAM, power, fan and clock of a graphics card as data.
    Gpu,
    /// A Stream Deck (the hardware: + or 15-key): status, current page, brightness.
    StreamDeck,
    /// One page of a Stream Deck: 8 keys, 4 dials, 4 strip sections (+), or 15 keys (MK.2).
    DeckPage,
}

/// An old switch setting "<hold|toggle>|<key combo>", moved to a Hotkey Detector on load.
pub fn switch_config(device_name: &str) -> (bool, String) {
    // JSON is the A/B side names, never a hotkey
    if device_name.trim_start().starts_with('{') {
        return (false, String::new());
    }
    let (mode, combo) = device_name.split_once('|').unwrap_or(("toggle", ""));
    (mode == "hold", combo.to_string())
}

/// Static definition of a module type (loaded from TOML).
#[derive(Clone, Serialize, Deserialize)]
pub struct ModuleType {
    pub name: String,
    pub description: String,
    pub asset_dir: String,
    pub panel_sprite: String,
    pub jack_defs: Vec<JackDef>,
    pub audio_kind: AudioKind,
    pub script_path: Option<String>,
    pub channels: u32,
    /// Catalog section (module.toml `category`); empty: "Other".
    #[serde(default)]
    pub category: String,
    /// Canvas footprint in base pixels (default MODULE_W x MODULE_H).
    #[serde(default = "default_size")]
    pub size: [i32; 2],
}

pub fn default_size() -> [i32; 2] {
    [MODULE_W, MODULE_H]
}

/// A placed instance of a module in the rack.
#[derive(Clone, Serialize, Deserialize)]
pub struct ModuleInstance {
    pub id: ModuleId,
    pub type_name: String,
    pub slot_index: usize,
    pub jacks: Vec<Jack>,
    pub audio_kind: AudioKind,
    pub params: Vec<f32>,
    pub stream_id: Option<u32>,
    pub device_name: String,
    /// Friendly name of the chosen app, shown while it is closed.
    #[serde(default)]
    pub device_label: String,
    /// Port chosen on the card (Hardware Input); empty = automatic.
    #[serde(default)]
    pub device_port: String,
    /// Permanent id shared by the GUI, the service and profiles.
    #[serde(default)]
    pub uid: u64,
    /// Top-left on the canvas, in base pixels.
    #[serde(default)]
    pub pos: [i32; 2],
    /// Footprint in base pixels (from the module type).
    #[serde(default = "default_size")]
    pub size: [i32; 2],
}

/// Module width on the canvas.
pub const MODULE_W: i32 = 144;
/// Width the panel art and jack offsets are authored at.
pub const PANEL_ART_W: f32 = 64.0;

/// A jack's offset (authored on the 64x256 art) in module base pixels.
pub fn jack_offset(offset: [f32; 2]) -> [f32; 2] {
    [offset[0] * MODULE_W as f32 / PANEL_ART_W, offset[1]]
}
pub const MODULE_H: i32 = 256;
/// Canvas snap grid, in base pixels.
pub const GRID: i32 = 16;

/// Snap a canvas position to the grid.
pub fn snap(p: [f32; 2]) -> [i32; 2] {
    [(p[0] / GRID as f32).round() as i32 * GRID, (p[1] / GRID as f32).round() as i32 * GRID]
}

/// Do two standard-size modules at these positions overlap?
pub fn overlaps(a: [i32; 2], b: [i32; 2]) -> bool {
    overlaps_sized(a, default_size(), b, default_size())
}

/// Do two modules (position, size) overlap?
pub fn overlaps_sized(a: [i32; 2], asz: [i32; 2], b: [i32; 2], bsz: [i32; 2]) -> bool {
    a[0] < b[0] + bsz[0] && b[0] < a[0] + asz[0] && a[1] < b[1] + bsz[1] && b[1] < a[1] + asz[1]
}

/// A fresh random non-zero module uid, below 2^62 so it fits TOML's i64.
pub fn new_uid() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    (h.finish() >> 2) | 1
}

/// First free spot left-to-right, top-to-bottom, for modules with no chosen position.
pub fn free_pos(taken: &[[i32; 2]]) -> [i32; 2] {
    let sized: Vec<([i32; 2], [i32; 2])> = taken.iter().map(|p| (*p, default_size())).collect();
    free_pos_sized(&sized, default_size())
}

/// First free spot for a module of `size` among (position, size) modules.
pub fn free_pos_sized(taken: &[([i32; 2], [i32; 2])], size: [i32; 2]) -> [i32; 2] {
    let step_x = MODULE_W + GRID;
    let step_y = MODULE_H + 2 * GRID;
    for row in 0..64 {
        for col in 0..12 {
            let p = [col * step_x, row * step_y];
            if !taken.iter().any(|(t, tsz)| overlaps_sized(*t, *tsz, p, size)) {
                return p;
            }
        }
    }
    [0, 64 * step_y]
}

impl ModuleInstance {
    pub fn from_type(
        module_type: &ModuleType,
        id: ModuleId,
        slot_index: usize,
        jack_ids: Vec<JackId>,
    ) -> Self {
        let jacks = module_type
            .jack_defs
            .iter()
            .zip(jack_ids)
            .map(|(def, jack_id)| Jack {
                id: jack_id,
                module_id: id,
                kind: def.kind,
                label: def.label.clone(),
                offset: def.offset,
                jack_id_num: def.jack_id,
                jack_style: def.jack_style,
                signal: def.signal,
            })
            .collect();

        Self {
            id,
            type_name: module_type.name.clone(),
            slot_index,
            jacks,
            audio_kind: module_type.audio_kind,
            params: Vec::new(),
            stream_id: None,
            device_name: "default".into(),
            device_label: String::new(),
            device_port: String::new(),
            uid: 0,
            pos: [0, 0],
            size: module_type.size,
        }
    }
}
