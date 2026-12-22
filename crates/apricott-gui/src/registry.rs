use std::path::Path;
use std::sync::OnceLock;

use serde::Deserialize;

use apricott_common::jack::{JackDef, JackKind, SignalKind};
use apricott_common::module::{AudioKind, ModuleType};

use crate::decor::GutterDef;

static MODULES: OnceLock<Vec<ModuleType>> = OnceLock::new();
// each module type's cable gutters, by type name
static GUTTERS: OnceLock<std::collections::HashMap<String, Vec<GutterDef>>> = OnceLock::new();

#[derive(Deserialize)]
struct ModuleToml {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    jacks: Vec<JackToml>,
    #[serde(default)]
    audio_kind: Option<String>,
    #[serde(default)]
    script: Option<String>,
    #[serde(default = "default_channels")]
    channels: u32,
    // catalog section
    #[serde(default)]
    category: String,
    // footprint in base pixels for bigger modules. With `width` set, jack x
    // is in base pixels too, otherwise on the 64-wide panel art.
    #[serde(default)]
    width: Option<i32>,
    #[serde(default)]
    height: Option<i32>,
    // cable gutters; none listed: one along the foot
    #[serde(default)]
    gutters: Vec<GutterToml>,
}

#[derive(Deserialize)]
struct GutterToml {
    // line it opens at, base px from the top of the module
    y: f32,
    // slots of the clips it takes
    #[serde(default = "default_slots")]
    slots: u8,
    #[serde(default)]
    name: String,
}

fn default_slots() -> u8 {
    crate::decor::GUTTER_SLOTS
}

fn default_channels() -> u32 {
    2
}

#[derive(Deserialize)]
struct JackToml {
    label: String,
    #[serde(rename = "type")]
    kind: String,
    x: f32,
    y: f32,
    jack_id: u8,
    jack_style: u8,
    // "audio" (default), "control" or "data"
    #[serde(default)]
    signal: Option<String>,
}

pub fn load_modules(base_path: &str) {
    let (modules, gutters): (Vec<ModuleType>, Vec<(String, Vec<GutterDef>)>) =
        scan_module_dirs(base_path).into_iter().map(|(m, g)| { let n = m.name.clone(); (m, (n, g)) }).unzip();
    let _ = MODULES.set(modules);
    let _ = GUTTERS.set(gutters.into_iter().collect());
}

/// The cable gutters a module type has, top down (none for an unknown type).
pub fn gutter_defs(name: &str) -> &'static [GutterDef] {
    GUTTERS.get().and_then(|g| g.get(name)).map(|v| v.as_slice()).unwrap_or(&[])
}

pub fn all_module_types() -> Vec<ModuleType> {
    MODULES.get().cloned().unwrap_or_default()
}

pub fn find_module_type(name: &str) -> Option<ModuleType> {
    MODULES
        .get()
        .and_then(|modules| modules.iter().find(|m| m.name == name).cloned())
}

fn scan_module_dirs(base_path: &str) -> Vec<(ModuleType, Vec<GutterDef>)> {
    let base = Path::new(base_path);
    let mut modules = Vec::new();

    let entries = match std::fs::read_dir(base) {
        Ok(e) => e,
        Err(e) => {
            log::warn!("Could not read modules directory {}: {}", base_path, e);
            return modules;
        }
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }

        let toml_path = path.join("module.toml");
        if !toml_path.exists() {
            continue;
        }

        match load_module_toml(&path) {
            Ok(module_type) => {
                log::info!("Loaded module: {} from {:?}", module_type.0.name, path);
                modules.push(module_type);
            }
            Err(e) => {
                log::warn!("Failed to load module from {:?}: {}", path, e);
            }
        }
    }

    modules.sort_by(|a, b| a.0.name.cmp(&b.0.name));
    modules
}

fn load_module_toml(dir: &Path) -> Result<(ModuleType, Vec<GutterDef>), String> {
    let toml_path = dir.join("module.toml");
    let content = std::fs::read_to_string(&toml_path)
        .map_err(|e| format!("Failed to read {:?}: {}", toml_path, e))?;

    let parsed: ModuleToml =
        toml::from_str(&content).map_err(|e| format!("Failed to parse {:?}: {}", toml_path, e))?;

    let dir_name = dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("unknown");

    let base_px = parsed.width.is_some();
    let size = [
        parsed.width.unwrap_or(apricott_common::module::MODULE_W),
        parsed.height.unwrap_or(apricott_common::module::MODULE_H),
    ];
    let mut jack_defs: Vec<JackDef> = parsed
        .jacks
        .into_iter()
        .map(|j| {
            let kind = match j.kind.to_lowercase().as_str() {
                "input" | "in" => JackKind::Input,
                "output" | "out" => JackKind::Output,
                other => {
                    log::warn!("Unknown jack type '{}', defaulting to Input", other);
                    JackKind::Input
                }
            };
            let x = if base_px {
                j.x * apricott_common::module::PANEL_ART_W / apricott_common::module::MODULE_W as f32
            } else {
                j.x
            };
            let signal = match j.signal.as_deref() {
                Some("control") => SignalKind::Control,
                Some("data") => SignalKind::Data,
                _ => SignalKind::Audio,
            };
            JackDef { kind, label: j.label, offset: [x, j.y], jack_id: j.jack_id, jack_style: j.jack_style, signal }
        })
        .collect();
    // every module gets a DATA port on its right edge, for displays like the
    // Stream Deck strip
    if !jack_defs.iter().any(|j| j.jack_id == apricott_common::control::DATA_JACK) {
        jack_defs.push(JackDef {
            kind: JackKind::Output,
            label: String::new(),
            offset: [size[0] as f32 * apricott_common::module::PANEL_ART_W / apricott_common::module::MODULE_W as f32, 28.0],
            jack_id: apricott_common::control::DATA_JACK,
            jack_style: 2,
            signal: SignalKind::Data,
        });
    }

    let audio_kind = match parsed.audio_kind.as_deref() {
        Some("hardware_output") => AudioKind::HardwareOutput,
        Some("hardware_input") => AudioKind::HardwareInput,
        Some("app_source") => AudioKind::AppSource,
        Some("app_sink") => AudioKind::AppSink,
        Some("lua_processor") => AudioKind::LuaProcessor,
        Some("apricott_output") => AudioKind::ApricottOutput,
        Some("apricott_input") => AudioKind::ApricottInput,
        Some("virtual_mic") => AudioKind::VirtualMic,
        Some("virtual_output") => AudioKind::VirtualOutput,
        Some("switch") => AudioKind::Switch,
        Some("control_board") => AudioKind::ControlBoard,
        Some("hotkey_detector") => AudioKind::HotkeyDetector,
        Some("composite_controller") => AudioKind::CompositeController,
        Some("ab_router") => AudioKind::AbRouter,
        Some("control_merge") => AudioKind::ControlMerge,
        Some("command") => AudioKind::Command,
        Some("script") => AudioKind::Script,
        Some("system") => AudioKind::System,
        Some("gpu") => AudioKind::Gpu,
        Some("stream_deck") => AudioKind::StreamDeck,
        Some("deck_page") => AudioKind::DeckPage,
        Some("passthrough") | None => AudioKind::Passthrough,
        Some(other) => {
            log::warn!("Unknown audio_kind '{}', defaulting to Passthrough", other);
            AudioKind::Passthrough
        }
    };

    let mut gutters: Vec<GutterDef> =
        parsed.gutters.into_iter().map(|g| GutterDef { y: g.y, slots: crate::decor::clip_slots(g.slots.max(1)), name: g.name }).collect();
    if gutters.is_empty() {
        gutters.push(GutterDef::foot(size[1]));
    }
    gutters.sort_by(|a, b| a.y.total_cmp(&b.y));
    Ok((ModuleType {
        name: parsed.name,
        description: parsed.description,
        asset_dir: dir.to_string_lossy().to_string(),
        panel_sprite: format!("mod_{}_panel", dir_name),
        jack_defs,
        audio_kind,
        script_path: parsed.script,
        channels: parsed.channels,
        category: parsed.category,
        size,
    }, gutters))
}
