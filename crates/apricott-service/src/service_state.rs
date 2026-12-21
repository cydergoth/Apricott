use std::collections::{HashMap, HashSet};

use slotmap::SlotMap;

use apricott_common::cable::Cable;
use apricott_common::id::{CableId, JackId, ModuleId};
use apricott_common::ipc::{IpcCable, IpcJack, IpcModule, ServerMessage};
use apricott_common::jack::JackKind;
use apricott_common::jack::SignalKind;
use apricott_common::module::{free_pos_sized, new_uid, overlaps_sized, AudioKind, ModuleInstance, ModuleType};
use apricott_common::profile::Profile;

use crate::engine::alsa_device;
use crate::engine::command::EngineCommand;
use crate::engine::snapshot;
use crate::engine::thread::EngineHandle;
use crate::registry;

/// Lookup info for a jack.
pub struct JackInfo {
    pub module_id: ModuleId,
    pub kind: JackKind,
    pub signal: SignalKind,
}

/// Server-side rack state: the audio engine and every module and cable.
pub struct ServiceState {
    pub slot_count: usize,
    pub row_count: usize,
    pub slots: Vec<Option<ModuleId>>,
    pub modules: SlotMap<ModuleId, ModuleInstance>,
    pub jacks: SlotMap<JackId, JackInfo>,
    pub cables: SlotMap<CableId, Cable>,
    pub next_cable_color: usize,
    /// Canvas decor JSON from the GUI, saved as-is in the profile.
    pub decor: String,
    pub cable_seed: u32,
    pub engine: Option<EngineHandle>,
    pub profile_name: String,
    pub dirty: bool,
    pub autosave_timer: f32,
    pub alsa_playback_devices: Vec<(String, String)>,
    pub alsa_capture_devices: Vec<(String, String)>,
    pub loopback_capture_device: Option<String>,
    /// Events to broadcast to connected GUI clients.
    pub pending_events: Vec<ServerMessage>,
    /// Rack changed: the PipeWire patch must be rebuilt.
    pub routing_dirty: bool,
    /// Apps seen playing/recording: (matcher, label).
    pub apps: Vec<(String, String)>,
    /// Capture devices' ports, for the Hardware Input picker.
    pub input_ports: Vec<apricott_common::ipc::DevicePorts>,
    /// Routing notices shown in the GUI.
    pub notices: Vec<String>,
    /// Switch modules currently on / in state B (by uid).
    pub switches_on: std::collections::BTreeSet<u64>,
    /// Serials of chosen Stream Decks that are connected.
    pub decks_connected: std::collections::BTreeSet<String>,
    /// Stream Decks plugged in: (serial, label, model).
    pub deck_list: Vec<(String, String, apricott_common::deck::DeckModel)>,
    /// Live levels (dB, with meter fall) by node.name.
    pub levels: std::collections::HashMap<String, f32>,
    pub levels_at: Option<std::time::Instant>,
    /// Device volume / mute / format by node.name.
    pub dev_info: std::collections::BTreeMap<String, apricott_common::data::DevInfo>,
    /// Undo / redo history: the rack before each edit (newest last).
    pub undo: std::collections::VecDeque<Profile>,
    pub redo: Vec<Profile>,
    /// The last edit as (what, when), so a slider drag makes one undo step.
    pub last_edit: Option<(u64, std::time::Instant)>,
    /// Racks loaded so far (undo and redo count), so control edges start over.
    pub loads: u64,
    /// Last DataProps sent to GUIs, and when.
    pub data_sent: Vec<((u64, u8), Vec<apricott_common::data::Prop>)>,
    pub data_sent_at: Option<std::time::Instant>,
    /// Hotkey Detectors currently on.
    pub detectors_on: std::collections::BTreeSet<u64>,
    /// Script modules' last run: stdout and how it ended.
    pub script_out: std::collections::HashMap<u64, (String, apricott_common::data::ScriptStatus)>,
    /// The last machine sample, while there are System modules.
    pub system: Option<apricott_common::data::SystemSample>,
    /// The last GPU samples by index, while there are GPU modules.
    pub gpus: std::collections::BTreeMap<u32, apricott_common::data::GpuSample>,
    /// uids of modules whose device/app is absent right now.
    pub offline: Vec<u64>,
    /// PipeWire mode, not the old ALSA engine.
    pub pipewire_mode: bool,
    /// See Profile::default_patch_added.
    pub default_patch_added: bool,
}

// Seconds after the last change before the profile is saved. Short so a
// reboot or crash right after an edit doesn't lose it.
const AUTOSAVE_INTERVAL: f32 = 2.0;
// Undo history length.
const UNDO_STEPS: usize = 500;

impl ServiceState {
    pub fn new() -> Self {
        Self {
            slot_count: 8,
            row_count: 2,
            slots: vec![None; 16],
            modules: SlotMap::with_key(),
            jacks: SlotMap::with_key(),
            cables: SlotMap::with_key(),
            next_cable_color: 0,
            decor: String::new(),
            cable_seed: 0,
            engine: None,
            profile_name: String::new(),
            dirty: false,
            autosave_timer: AUTOSAVE_INTERVAL,
            alsa_playback_devices: alsa_device::list_playback_devices(),
            alsa_capture_devices: alsa_device::list_capture_devices(),
            loopback_capture_device: None,
            pending_events: Vec::new(),
            routing_dirty: true,
            apps: Vec::new(),
            input_ports: Vec::new(),
            notices: Vec::new(),
            offline: Vec::new(),
            switches_on: Default::default(),
            detectors_on: Default::default(),
            script_out: Default::default(),
            system: None,
            gpus: Default::default(),
            decks_connected: Default::default(),
            deck_list: Vec::new(),
            levels: Default::default(),
            levels_at: None,
            dev_info: Default::default(),
            data_sent: Vec::new(),
            undo: Default::default(),
            redo: Vec::new(),
            last_edit: None,
            loads: 0,
            data_sent_at: None,
            pipewire_mode: false,
            default_patch_added: false,
        }
    }

    /// Build the full state message to send to a newly connected GUI.
    pub fn full_state_message(&self) -> ServerMessage {
        let modules: Vec<IpcModule> = self
            .modules
            .iter()
            .map(|(_, m)| module_to_ipc(m))
            .collect();

        let cables: Vec<IpcCable> = self
            .cables
            .iter()
            .map(|(_, c)| IpcCable {
                cable_id: c.id.to_ffi(),
                from_jack: c.from_jack.to_ffi(),
                to_jack: c.to_jack.to_ffi(),
                color_index: c.color_index,
            })
            .collect();

        ServerMessage::FullState {
            rack_cols: self.slot_count,
            rack_rows: self.row_count,
            modules,
            cables,
            profile_name: self.profile_name.clone(),
            playback_devices: self.alsa_playback_devices.clone(),
            capture_devices: self.alsa_capture_devices.clone(),
            decor: self.decor.clone(),
        }
    }

    /// Old command without uid or position: place at the first free spot.
    pub fn add_module(&mut self, type_name: &str) -> Option<ModuleId> {
        let size = registry::find_module_type(type_name)?.size;
        let pos = self.free_pos_for(size);
        self.add_module_placed(type_name, new_uid(), pos).ok()
    }

    /// Module with this uid.
    pub fn module_by_uid(&self, uid: u64) -> Option<ModuleId> {
        self.modules.iter().find(|(_, m)| m.uid == uid).map(|(id, _)| id)
    }

    /// Jack addressed by (module uid, jack_id_num).
    pub fn jack_at(&self, addr: (u64, u8)) -> Option<JackId> {
        let m = self.modules.get(self.module_by_uid(addr.0)?)?;
        m.jacks.iter().find(|j| j.jack_id_num == addr.1).map(|j| j.id)
    }

    /// Add a module with the uid and canvas position the GUI chose. Fails if
    /// the uid exists, the spot overlaps another module or the type is unknown.
    pub fn add_module_placed(&mut self, type_name: &str, uid: u64, pos: [i32; 2]) -> Result<ModuleId, String> {
        let module_type = registry::find_module_type(type_name).ok_or(format!("Unknown module type: {type_name}"))?;
        if uid == 0 || uid > i64::MAX as u64 {
            return Err(format!("module id {uid} is out of range"));
        }
        if self.module_by_uid(uid).is_some() {
            return Err(format!("module id {uid} is already used"));
        }
        if self.modules.values().any(|m| overlaps_sized(m.pos, m.size, pos, module_type.size)) {
            return Err(format!("position {pos:?} overlaps another module"));
        }
        let id = self.insert_module(&module_type, uid, pos);
        self.dirty = true;
        self.notify_engine();
        if let Some(module) = self.modules.get(id) {
            self.pending_events.push(ServerMessage::ModuleAdded { module: module_to_ipc(module) });
        }
        Ok(id)
    }

    pub fn remove_module(&mut self, module_id: ModuleId) {
        if let Some(module) = self.modules.remove(module_id) {

            for jack in &module.jacks {
                self.jacks.remove(jack.id);
            }

            let jack_ids: Vec<JackId> = module.jacks.iter().map(|j| j.id).collect();
            let cables_to_remove: Vec<CableId> = self
                .cables
                .iter()
                .filter(|(_, c)| jack_ids.contains(&c.from_jack) || jack_ids.contains(&c.to_jack))
                .map(|(id, _)| id)
                .collect();

            for cable_id in &cables_to_remove {
                if let Some(cable) = self.cables.remove(*cable_id) {
                    self.pending_events.push(ServerMessage::CableDisconnected {
                        cable_id: cable.id.to_ffi(),
                    });
                }
            }

            self.dirty = true;
            self.notify_engine();

            self.pending_events.push(ServerMessage::ModuleRemoved {
                module_id: module_id.to_ffi(),
            });
        }
    }

    pub fn connect(
        &mut self,
        from: JackId,
        to: JackId,
        color_index: usize,
    ) -> Option<CableId> {
        let from_info = self.jacks.get(from)?;
        let to_info = self.jacks.get(to)?;

        if from_info.kind != JackKind::Output || to_info.kind != JackKind::Input {
            return None;
        }
        if from_info.module_id == to_info.module_id {
            return None;
        }
        // audio jacks take patch cords, control jacks 4-pin control cables
        if from_info.signal != to_info.signal {
            return None;
        }
        let color_index = match from_info.signal {
            SignalKind::Control => apricott_common::control::RIBBON,
            SignalKind::Data => apricott_common::control::DATA_CABLE,
            SignalKind::Audio => color_index,
        };
        // One cable per jack, like the GUI. Fan-out is the Splitter's job,
        // merging is the Mixer's.
        if self.cables.iter().any(|(_, c)| c.to_jack == to || c.from_jack == from) {
            return None;
        }

        let cable_id = self.cables.insert_with_key(|id| Cable {
            id,
            from_jack: from,
            to_jack: to,
            color_index,
        });

        self.dirty = true;
        self.notify_engine();

        self.pending_events.push(ServerMessage::CableConnected {
            cable: IpcCable {
                cable_id: cable_id.to_ffi(),
                from_jack: from.to_ffi(),
                to_jack: to.to_ffi(),
                color_index,
            },
        });

        Some(cable_id)
    }

    pub fn disconnect(&mut self, cable_id: CableId) {
        if let Some(cable) = self.cables.remove(cable_id) {
            self.dirty = true;
            self.notify_engine();
            self.pending_events.push(ServerMessage::CableDisconnected {
                cable_id: cable.id.to_ffi(),
            });
        }
    }

    /// Old slot-swap command; the canvas uses move_module_to.
    pub fn move_module(&mut self, _from_slot: usize, _to_slot: usize) {
        log::warn!("MoveModule (slots) is no longer supported; use MoveModuleTo");
    }

    /// Turn a switch on/off (or flip it), reroute and tell GUIs.
    pub fn set_switch(&mut self, uid: u64, on: Option<bool>) {
        let was = self.switches_on.contains(&uid);
        let now = on.unwrap_or(!was);
        if now == was {
            return;
        }
        if now {
            self.switches_on.insert(uid);
        } else {
            self.switches_on.remove(&uid);
        }
        self.routing_dirty = true;
        self.pending_events.push(self.switch_states_msg());
    }

    /// Lights for the GUI: switches on or in B, and Hotkey Detectors on.
    pub fn switch_states_msg(&self) -> ServerMessage {
        ServerMessage::SwitchStates { on: self.switches_on.union(&self.detectors_on).copied().collect() }
    }

    /// Recompute which modules' device or app is absent; tell the GUI on change.
    /// Devices match like routing does; "default" is always there.
    pub fn update_offline(&mut self) {
        let present = |name: &str, list: &[(String, String)]| {
            name == "default"
                || list.iter().any(|(n, _)| {
                    n == name
                        || n.strip_prefix(name)
                            .and_then(|r| r.strip_prefix('.'))
                            .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
                })
        };
        let mut offline: Vec<u64> = self
            .modules
            .values()
            .filter(|m| match m.audio_kind {
                AudioKind::HardwareOutput => !present(&m.device_name, &self.alsa_playback_devices),
                AudioKind::HardwareInput => !present(&m.device_name, &self.alsa_capture_devices),
                AudioKind::StreamDeck => !self.decks_connected.contains(&apricott_common::deck::DeckCfg::parse(&m.device_name).serial),
                AudioKind::AppSource | AudioKind::AppSink => {
                    let d = m.device_name.trim();
                    !(d.is_empty() || d == "default") && !self.apps.iter().any(|(a, _)| a.eq_ignore_ascii_case(d))
                }
                _ => false,
            })
            .map(|m| m.uid)
            .collect();
        offline.sort();
        if offline != self.offline {
            self.offline = offline.clone();
            self.pending_events.push(ServerMessage::OfflineModules { uids: offline });
        }
    }

    /// Move several modules as one change; fails (moving nothing) if the
    /// result would have any overlap.
    pub fn move_modules(&mut self, moves: &[(u64, [i32; 2])]) -> Result<(), String> {
        self.move_canvas(moves, None)
    }

    pub fn move_canvas(&mut self, moves: &[(u64, [i32; 2])], decor: Option<String>) -> Result<(), String> {
        let mut layout: Vec<(ModuleId, [i32; 2], bool, [i32; 2])> = self.modules.iter().map(|(id, m)| (id, m.pos, false, m.size)).collect();
        for (uid, pos) in moves {
            let id = self.module_by_uid(*uid).ok_or(format!("no module {uid}"))?;
            if let Some(e) = layout.iter_mut().find(|e| e.0 == id) {
                e.1 = *pos;
                e.2 = true;
            }
        }
        for (i, a) in layout.iter().enumerate() {
            for b in &layout[i + 1..] {
                if (a.2 || b.2) && overlaps_sized(a.1, a.3, b.1, b.3) {
                    return Err(format!("moved modules would overlap at {:?}", a.1));
                }
            }
        }
        let moved = layout.iter().any(|(id, pos, _, _)| self.modules[*id].pos != *pos);
        if !moved && decor.as_ref().is_none_or(|d| *d == self.decor) {
            return Ok(());
        }
        self.checkpoint(None);
        if let Some(decor) = decor {
            self.decor = decor;
        }
        for (id, pos, moved, _) in layout {
            if moved {
                if let Some(m) = self.modules.get_mut(id) {
                    self.routing_dirty |= m.audio_kind == AudioKind::HardwareInput && !m.device_port.is_empty() && m.pos != pos;
                    m.pos = pos;
                }
            }
        }
        self.dirty = true;
        Ok(())
    }

    /// Move a module on the canvas. Fails if it would overlap another.
    pub fn move_module_to(&mut self, uid: u64, pos: [i32; 2]) -> Result<(), String> {
        let id = self.module_by_uid(uid).ok_or(format!("no module {uid}"))?;
        let size = self.modules[id].size;
        if self.modules.iter().any(|(mid, m)| mid != id && overlaps_sized(m.pos, m.size, pos, size)) {
            return Err(format!("position {pos:?} overlaps another module"));
        }
        if let Some(m) = self.modules.get_mut(id) {
            self.routing_dirty |= m.audio_kind == AudioKind::HardwareInput && !m.device_port.is_empty() && m.pos != pos;
            m.pos = pos;
        }
        self.dirty = true;
        Ok(())
    }

    pub fn set_device_name(&mut self, module_id: ModuleId, device_name: String) {
        if let Some(module) = self.modules.get_mut(module_id) {
            // a port belongs to its card
            if module.device_name != device_name {
                module.device_port.clear();
            }
            module.device_name = device_name;
            self.dirty = true;
            self.notify_engine();
        }
    }

    /// Choose the port on a Hardware Input's card.
    pub fn set_device_port(&mut self, module_id: ModuleId, port: String) {
        if let Some(module) = self.modules.get_mut(module_id) {
            if module.device_port != port {
                module.device_port = port;
                self.dirty = true;
                self.routing_dirty = true;
            }
        }
    }

    /// Remember the rack before an edit. With `merge`, same-key edits under
    /// 1.5 s apart make one undo step.
    pub fn checkpoint(&mut self, merge: Option<u64>) {
        let now = std::time::Instant::now();
        if let (Some(k), Some((last, at))) = (merge, self.last_edit) {
            if k == last && now.duration_since(at) < std::time::Duration::from_millis(1500) {
                self.last_edit = Some((k, now));
                return;
            }
        }
        self.last_edit = merge.map(|k| (k, now));
        self.undo.push_back(self.to_profile());
        while self.undo.len() > UNDO_STEPS {
            self.undo.pop_front();
        }
        self.redo.clear();
    }

    /// Undo (or redo) one edit: put the rack back as it was and tell GUIs.
    pub fn undo_redo(&mut self, redo: bool) {
        let prev = if redo { self.redo.pop() } else { self.undo.pop_back() };
        let Some(prev) = prev else { return };
        let now = self.to_profile();
        if redo {
            self.undo.push_back(now);
        } else {
            self.redo.push(now);
        }
        self.last_edit = None;
        let name = self.profile_name.clone();
        self.apply_profile(&prev);
        self.profile_name = name;
        self.dirty = true;
        let full = self.full_state_message();
        self.pending_events.push(full);
    }

    /// The service changed a module's settings or state: store, reroute, tell GUIs.
    pub fn set_module_state(&mut self, uid: u64, device_name: String) {
        let Some(id) = self.module_by_uid(uid) else { return };
        if self.modules[id].device_name == device_name {
            return;
        }
        self.modules[id].device_name = device_name.clone();
        self.dirty = true;
        self.routing_dirty = true;
        self.pending_events.push(ServerMessage::DeviceChanged { uid, device_name });
    }

    pub fn set_device_label(&mut self, module_id: ModuleId, label: String) {
        if let Some(module) = self.modules.get_mut(module_id) {
            if module.device_label != label {
                module.device_label = label;
                self.dirty = true;
            }
        }
    }

    pub fn set_parameter(&mut self, module_id: ModuleId, param_index: u32, value: f32) {
        if let Some(ref mut engine) = self.engine {
            engine.send(EngineCommand::SetParameter {
                module_id,
                param_index,
                value,
            });
        }
    }

    pub fn clear_for_new(&mut self, cols: usize, rows: usize) {
        self.modules = SlotMap::with_key();
        self.jacks = SlotMap::with_key();
        self.cables = SlotMap::with_key();
        self.cable_seed = 0;
        self.next_cable_color = 0;
        self.decor.clear();
        self.slot_count = cols;
        self.row_count = rows;
        self.slots = vec![None; cols * rows];
        self.profile_name = String::new();
        self.dirty = false;
        self.default_patch_added = false;
        self.notify_engine();
    }

    // ---- profile ----

    /// Give a rack the default patch once: Apricott Out -> best output and
    /// best input -> Apricott In. Never re-added once removed.
    pub fn ensure_default_patch(&mut self) {
        if !self.pipewire_mode || self.default_patch_added {
            return;
        }
        self.default_patch_added = true;
        self.dirty = true;
        let has = |k: AudioKind| self.modules.values().any(|m| m.audio_kind == k);
        let mut pairs: Vec<(&str, &str)> = Vec::new();
        if !has(AudioKind::ApricottOutput) {
            pairs.push(("Apricott Output", "Hardware Output"));
        }
        if !has(AudioKind::ApricottInput) {
            pairs.push(("Hardware Input", "Apricott Input"));
        }
        for (from_type, to_type) in pairs {
            let pos = self.free_pos_for(apricott_common::module::default_size());
            let Ok(from) = self.add_module_placed(from_type, new_uid(), pos) else { continue };
            let pos = self.free_pos_for(apricott_common::module::default_size());
            let Ok(to) = self.add_module_placed(to_type, new_uid(), pos) else { continue };
            let jack = |s: &Self, m: ModuleId, kind: JackKind, nth: usize| {
                s.modules[m].jacks.iter().filter(|j| j.kind == kind).nth(nth).map(|j| j.id)
            };
            for ch in 0..2 {
                if let (Some(o), Some(i)) = (jack(self, from, JackKind::Output, ch), jack(self, to, JackKind::Input, ch)) {
                    let color = self.next_cable_color;
                    self.connect(o, i, color);
                }
            }
            log::info!("added default patch: {from_type} -> {to_type}");
        }
    }

    pub fn apply_profile(&mut self, profile: &Profile) -> Vec<String> {
        self.slot_count = profile.slot_count;
        self.row_count = profile.row_count;
        self.slots = vec![None; profile.slot_count * profile.row_count];
        self.next_cable_color = profile.next_cable_color;
        self.decor = profile.decor_json();
        self.default_patch_added = profile.default_patch_added;
        self.loads += 1;

        let wanted: HashMap<_, _> = profile.modules.iter().map(|m| (Profile::module_uid(m), m.type_name.as_str())).collect();
        let mut routing_changed = false;
        self.modules.retain(|_, m| {
            let keep = wanted.get(&m.uid) == Some(&m.type_name.as_str());
            routing_changed |= !keep;
            keep
        });
        self.jacks.retain(|_, j| self.modules.contains_key(j.module_id));
        let mut by_uid: HashMap<_, _> = self.modules.iter().map(|(id, m)| (m.uid, id)).collect();
        let mut missing = Vec::new();
        for pm in &profile.modules {
            let uid = Profile::module_uid(pm);
            let id = if let Some(id) = by_uid.get(&uid) {
                *id
            } else if let Some(mt) = registry::find_module_type(&pm.type_name) {
                let id = self.insert_module(&mt, uid, profile.module_pos(pm));
                by_uid.insert(uid, id);
                routing_changed = true;
                id
            } else {
                if !missing.contains(&pm.type_name) {
                    missing.push(pm.type_name.clone());
                }
                continue;
            };
            let m = &mut self.modules[id];
            let device = pm.device_name.clone().unwrap_or_else(|| "default".into());
            let port = pm.device_port.clone().unwrap_or_default();
            routing_changed |= m.device_name != device || m.device_port != port;
            let pos = profile.module_pos(pm);
            routing_changed |= m.audio_kind == AudioKind::HardwareInput && !m.device_port.is_empty() && m.pos != pos;
            m.pos = pos;
            m.device_name = device;
            m.device_label = pm.device_label.clone().unwrap_or_default();
            m.device_port = port;
        }

        let jacks: HashMap<_, _> = self.modules.values().flat_map(|m| m.jacks.iter().map(move |j| ((m.uid, j.jack_id_num), j.id))).collect();
        let mut occupied = HashSet::new();
        let mut wanted = HashMap::new();
        for pc in &profile.cables {
            let (fu, tu) = Profile::cable_uids(pc);
            let (Some(&f), Some(&t)) = (jacks.get(&(fu, pc.from_jack_id)), jacks.get(&(tu, pc.to_jack_id))) else { continue };
            let (from, to) = (&self.jacks[f], &self.jacks[t]);
            if from.kind != JackKind::Output || to.kind != JackKind::Input || from.module_id == to.module_id
                || from.signal != to.signal || occupied.contains(&f) || occupied.contains(&t) {
                continue;
            }
            occupied.extend([f, t]);
            let color = match from.signal {
                SignalKind::Control => apricott_common::control::RIBBON,
                SignalKind::Data => apricott_common::control::DATA_CABLE,
                SignalKind::Audio => pc.color_index,
            };
            wanted.insert((f, t), color);
        }
        self.cables.retain(|_, c| {
            if let Some(color) = wanted.remove(&(c.from_jack, c.to_jack)) {
                c.color_index = color;
                true
            } else {
                routing_changed = true;
                false
            }
        });
        for pc in &profile.cables {
            let (fu, tu) = Profile::cable_uids(pc);
            let (Some(&from_jack), Some(&to_jack)) = (jacks.get(&(fu, pc.from_jack_id)), jacks.get(&(tu, pc.to_jack_id))) else { continue };
            if let Some(color_index) = wanted.remove(&(from_jack, to_jack)) {
                self.cables.insert_with_key(|id| Cable { id, from_jack, to_jack, color_index });
                routing_changed = true;
            }
        }
        self.cable_seed = self.cables.len() as u32;
        self.dirty = true;
        if routing_changed {
            self.notify_engine();
        }
        missing
    }

    /// Move a switch's saved hotkey into a Hotkey Detector wired to its CTRL input.
    /// Returns true if any were converted.
    pub fn migrate_switch_keys(&mut self) -> bool {
        let Some(det_type) = registry::find_module_type("Hotkey Detector") else { return false };
        let old: Vec<(u64, [i32; 2], [i32; 2], bool, String)> = self
            .modules
            .values()
            .filter(|m| m.audio_kind == AudioKind::Switch)
            .filter_map(|m| {
                let (hold, combo) = apricott_common::module::switch_config(&m.device_name);
                (!combo.is_empty()).then(|| (m.uid, m.pos, m.size, hold, combo))
            })
            .collect();
        for (uid, pos, size, hold, combo) in &old {
            // the switch keeps working by click / CTRL only
            if let Some(m) = self.module_by_uid(*uid).and_then(|id| self.modules.get_mut(id)) {
                m.device_name = String::new();
            }
            // the detector goes left of it, else right, above, below, else
            // the first free spot
            let ds = det_type.size;
            let g = apricott_common::module::GRID;
            let tries = [
                [pos[0] - ds[0] - g, pos[1]],
                [pos[0] + size[0] + g, pos[1]],
                [pos[0], pos[1] - ds[1] - g],
                [pos[0], pos[1] + size[1] + g],
            ];
            let free = |p: &[i32; 2]| !self.modules.values().any(|m| overlaps_sized(m.pos, m.size, *p, ds));
            let at = tries.iter().copied().find(free).unwrap_or_else(|| self.free_pos_for(ds));
            let det = self.insert_module(&det_type, new_uid(), at);
            let cfg = apricott_common::control::HotkeyConfig { combo: combo.clone(), hold: *hold, decay_ms: 0.0, fade_ms: 0.0 };
            let det_uid = match self.modules.get_mut(det) {
                Some(m) => {
                    m.device_name = serde_json::to_string(&cfg).unwrap_or_default();
                    m.uid
                }
                None => continue,
            };
            if let (Some(f), Some(t)) = (self.jack_at((det_uid, 1)), self.jack_at((*uid, 9))) {
                if self.connect(f, t, 0).is_none() {
                    log::warn!("module {uid}: CTRL is already wired; its old key {combo} is on an unwired Hotkey Detector");
                }
            }
            log::info!("module {uid}: hotkey {combo} moved to a Hotkey Detector");
        }
        if !old.is_empty() {
            self.dirty = true;
            self.notify_engine();
        }
        !old.is_empty()
    }

    pub fn save_profile(&self) -> Result<(), String> {
        if self.profile_name.is_empty() {
            return Err("No profile name set".into());
        }
        let profile = self.to_profile();
        profile.save_to_file()?;
        apricott_common::profile::set_active_profile(&self.profile_name);
        Ok(())
    }

    pub fn poll_engine_status(&mut self) -> Vec<ServerMessage> {
        let mut messages = Vec::new();
        if let Some(ref mut engine) = self.engine {
            for status in engine.poll_status() {
                match status {
                    crate::engine::command::EngineStatus::Levels { module_id, peaks } => {
                        messages.push(ServerMessage::Levels {
                            module_id: module_id.to_ffi(),
                            peaks,
                        });
                    }
                    crate::engine::command::EngineStatus::Xrun => {
                        log::warn!("Audio xrun");
                    }
                    crate::engine::command::EngineStatus::Error(msg) => {
                        log::error!("Audio error: {msg}");
                        messages.push(ServerMessage::Error { message: msg });
                    }
                    crate::engine::command::EngineStatus::Running {
                        sample_rate,
                        block_size,
                    } => {
                        log::info!("Engine running: rate={sample_rate}, block={block_size}");
                    }
                }
            }
        }
        messages
    }

    pub fn check_autosave(&mut self) {
        // An unnamed rack still has to survive a restart.
        if self.dirty && self.profile_name.is_empty() {
            self.profile_name = "Autosave".into();
            self.pending_events.push(ServerMessage::ProfileLoaded { name: self.profile_name.clone(), missing_modules: vec![] });
        }
        if self.dirty && !self.profile_name.is_empty() {
            // autosave timer, counts down about 10 ms per tick
            self.autosave_timer -= 0.01;
            if self.autosave_timer <= 0.0 {
                if let Err(e) = self.save_profile() {
                    log::error!("Autosave failed: {e}");
                }
                self.dirty = false;
                self.autosave_timer = AUTOSAVE_INTERVAL;
            }
        }
    }

    /// Drain pending events for broadcast.
    pub fn take_events(&mut self) -> Vec<ServerMessage> {
        std::mem::take(&mut self.pending_events)
    }

    // ---- internal helpers ----

    // First free canvas spot.
    fn free_pos_for(&self, size: [i32; 2]) -> [i32; 2] {
        let taken: Vec<([i32; 2], [i32; 2])> = self.modules.values().map(|m| (m.pos, m.size)).collect();
        free_pos_sized(&taken, size)
    }

    fn insert_module(&mut self, module_type: &ModuleType, uid: u64, pos: [i32; 2]) -> ModuleId {
        let jack_ids: Vec<JackId> = module_type
            .jack_defs
            .iter()
            .map(|_| {
                self.jacks.insert_with_key(|_| JackInfo {
                    module_id: ModuleId::default(),
                    kind: JackKind::Input,
                    signal: SignalKind::Audio,
                })
            })
            .collect();

        let module_id = self.modules.insert_with_key(|id| {
            let mut m = ModuleInstance::from_type(module_type, id, 0, jack_ids.clone());
            m.uid = uid;
            m.pos = pos;
            m
        });

        if let Some(module) = self.modules.get(module_id) {
            for jack in &module.jacks {
                if let Some(info) = self.jacks.get_mut(jack.id) {
                    info.module_id = module_id;
                    info.kind = jack.kind;
                    info.signal = jack.signal;
                }
            }
        }

        module_id
    }

    fn notify_engine(&mut self) {
        self.routing_dirty = true;
        if self.engine.is_none() {
            return;
        }
        let snap = snapshot::build_snapshot(self);
        self.engine
            .as_mut()
            .unwrap()
            .send(EngineCommand::RebuildGraph(Box::new(snap)));
    }

    pub(crate) fn to_profile(&self) -> Profile {
        let mut mods: Vec<&ModuleInstance> = self.modules.values().collect();
        mods.sort_by_key(|m| (m.pos[1], m.pos[0]));
        let modules: Vec<apricott_common::profile::ProfileModule> = mods
            .iter()
            .enumerate()
            .map(|(i, m)| apricott_common::profile::ProfileModule {
                type_name: m.type_name.clone(),
                slot_index: i,
                device_name: Some(m.device_name.clone()),
                device_label: Some(m.device_label.clone()).filter(|l| !l.is_empty()),
                device_port: Some(m.device_port.clone()).filter(|p| !p.is_empty()),
                uid: Some(m.uid),
                pos: Some(m.pos),
            })
            .collect();
        let index: HashMap<u64, usize> = mods.iter().enumerate().map(|(i, m)| (m.uid, i)).collect();

        let mut jack_lookup: HashMap<JackId, (u64, u8)> = HashMap::new();
        for (_, module) in &self.modules {
            for jack in &module.jacks {
                jack_lookup.insert(jack.id, (module.uid, jack.jack_id_num));
            }
        }

        let cables: Vec<apricott_common::profile::ProfileCable> = self
            .cables
            .iter()
            .filter_map(|(_, cable)| {
                let (fu, fj) = jack_lookup.get(&cable.from_jack)?;
                let (tu, tj) = jack_lookup.get(&cable.to_jack)?;
                Some(apricott_common::profile::ProfileCable {
                    from_slot: index[fu],
                    from_jack_id: *fj,
                    to_slot: index[tu],
                    to_jack_id: *tj,
                    color_index: cable.color_index,
                    from_uid: Some(*fu),
                    to_uid: Some(*tu),
                })
            })
            .collect();

        Profile {
            name: self.profile_name.clone(),
            slot_count: self.slot_count,
            row_count: self.row_count,
            next_cable_color: self.next_cable_color,
            modules,
            cables,
            default_patch_added: self.default_patch_added,
            module_w: Some(apricott_common::module::MODULE_W),
            decor: self.decor.clone(),
        }
    }

}

// ModuleInstance -> IpcModule for the GUI.
fn module_to_ipc(m: &ModuleInstance) -> IpcModule {
    let audio_kind_str = match m.audio_kind {
        AudioKind::Passthrough => "passthrough",
        AudioKind::HardwareOutput => "hardware_output",
        AudioKind::HardwareInput => "hardware_input",
        AudioKind::AppSource => "app_source",
        AudioKind::AppSink => "app_sink",
        AudioKind::LuaProcessor => "lua_processor",
        AudioKind::ApricottOutput => "apricott_output",
        AudioKind::ApricottInput => "apricott_input",
        AudioKind::VirtualMic => "virtual_mic",
        AudioKind::VirtualOutput => "virtual_output",
        AudioKind::Switch => "switch",
        AudioKind::ControlBoard => "control_board",
        AudioKind::HotkeyDetector => "hotkey_detector",
        AudioKind::CompositeController => "composite_controller",
        AudioKind::AbRouter => "ab_router",
        AudioKind::ControlMerge => "control_merge",
        AudioKind::Command => "command",
        AudioKind::Script => "script",
        AudioKind::System => "system",
        AudioKind::Gpu => "gpu",
        AudioKind::StreamDeck => "stream_deck",
        AudioKind::DeckPage => "deck_page",
    };

    IpcModule {
        module_id: m.id.to_ffi(),
        type_name: m.type_name.clone(),
        slot_index: m.slot_index,
        jacks: m
            .jacks
            .iter()
            .map(|j| IpcJack {
                jack_id: j.id.to_ffi(),
                kind: match j.kind {
                    JackKind::Input => "input".into(),
                    JackKind::Output => "output".into(),
                },
                label: j.label.clone(),
                offset: j.offset,
                jack_id_num: j.jack_id_num,
                jack_style: j.jack_style,
                signal: j.signal,
            })
            .collect(),
        audio_kind: audio_kind_str.into(),
        device_name: m.device_name.clone(),
        device_label: m.device_label.clone(),
        device_port: m.device_port.clone(),
        params: m.params.clone(),
        uid: m.uid,
        pos: m.pos,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rack(count: usize) -> Profile {
        registry::load_modules(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/modules"));
        let modules = (0..count).map(|i| apricott_common::profile::ProfileModule {
            type_name: "Amplifier".into(), slot_index: i, uid: Some(i as u64 + 1),
            pos: Some([i as i32 * 600, 0]), device_name: Some("1.0".into()),
            device_label: None, device_port: None,
        }).collect();
        let cables = (1..count).flat_map(|i| (0..2).map(move |ch| apricott_common::profile::ProfileCable {
            from_slot: i - 1, to_slot: i, from_uid: Some(i as u64), to_uid: Some(i as u64 + 1),
            from_jack_id: 3 + ch, to_jack_id: 1 + ch, color_index: 0,
        })).collect();
        Profile { modules, cables, module_w: Some(apricott_common::module::MODULE_W), ..Default::default() }
    }

    #[test]
    fn visual_undo_keeps_ids_and_audio_routes() {
        let mut s = ServiceState::new();
        s.apply_profile(&rack(3));
        let ids: Vec<_> = s.modules.keys().collect();
        let jacks: Vec<_> = s.jacks.keys().collect();
        let cables: Vec<_> = s.cables.keys().collect();
        s.pending_events.clear();
        s.routing_dirty = false;
        let before = serde_json::to_value(s.to_profile()).unwrap();
        s.move_canvas(&[(1, [0, 1000])], Some(r#"{"clips":[],"notes":[]}"#.into())).unwrap();
        assert_eq!(s.undo.len(), 1);
        let after = serde_json::to_value(s.to_profile()).unwrap();
        for _ in 0..10 {
            s.undo_redo(false);
            assert_eq!(serde_json::to_value(s.to_profile()).unwrap(), before);
            s.undo_redo(true);
            assert_eq!(serde_json::to_value(s.to_profile()).unwrap(), after);
            assert_eq!(s.modules.keys().collect::<Vec<_>>(), ids);
            assert_eq!(s.jacks.keys().collect::<Vec<_>>(), jacks);
            assert_eq!(s.cables.keys().collect::<Vec<_>>(), cables);
            assert!(!s.routing_dirty);
        }
        assert!(s.pending_events.iter().all(|e| matches!(e, ServerMessage::FullState { .. })));
    }

    #[test]
    fn invalid_or_unchanged_move_keeps_history() {
        let mut s = ServiceState::new();
        s.apply_profile(&rack(2));
        s.move_modules(&[(1, [0, 1000])]).unwrap();
        s.undo_redo(false);
        let before = serde_json::to_value(s.to_profile()).unwrap();
        assert!(s.move_canvas(&[(1, [600, 0])], Some("changed".into())).is_err());
        s.move_modules(&[(1, [0, 0])]).unwrap();
        assert!(s.undo.is_empty());
        assert_eq!(s.redo.len(), 1);
        assert_eq!(serde_json::to_value(s.to_profile()).unwrap(), before);
    }

    #[test]
    fn restoring_connections_keeps_unaffected_cables() {
        let mut s = ServiceState::new();
        let mut p = rack(3);
        s.apply_profile(&p);
        let from = s.jack_at((1, 3)).unwrap();
        let to = s.jack_at((2, 1)).unwrap();
        let id = s.cables.iter().find(|(_, c)| c.from_jack == from && c.to_jack == to).unwrap().0;
        p.cables.pop();
        p.cables[0].color_index = 4;
        s.routing_dirty = false;
        s.apply_profile(&p);
        assert!(s.routing_dirty);
        assert_eq!(s.cables.len(), 3);
        assert_eq!(s.cables[id].color_index, 4);
        assert_eq!((s.cables[id].from_jack, s.cables[id].to_jack), (from, to));
        s.apply_profile(&rack(3));
        assert_eq!(s.cables.len(), 4);
        assert!(s.cables.contains_key(id));
    }

    #[test]
    fn old_profiles_keep_the_default_audio_device() {
        let mut s = ServiceState::new();
        let mut p = rack(1);
        p.modules[0].type_name = "Hardware Output".into();
        p.modules[0].device_name = None;
        s.apply_profile(&p);
        assert_eq!(s.modules.values().next().unwrap().device_name, "default");
        let snapshot = snapshot::build_snapshot(&s);
        assert!(matches!(&snapshot.nodes[0].kind, crate::engine::graph::NodeKind::HardwareOutput { device_name } if device_name == "default"));
    }

    #[test]
    fn moving_an_input_with_a_selected_port_updates_routing() {
        let mut s = ServiceState::new();
        let mut p = rack(2);
        p.cables.clear();
        for (i, m) in p.modules.iter_mut().enumerate() {
            m.type_name = "Hardware Input".into();
            m.device_name = Some("test_card".into());
            m.device_port = Some(format!("port_{i}"));
        }
        s.apply_profile(&p);
        s.routing_dirty = false;
        s.move_modules(&[(1, [0, 1000])]).unwrap();
        assert!(s.routing_dirty);
        s.routing_dirty = false;
        s.undo_redo(false);
        assert!(s.routing_dirty);
        s.routing_dirty = false;
        s.redo.clear();
        s.move_module_to(1, [0, 1000]).unwrap();
        assert!(s.routing_dirty);
    }

    #[test]
    fn empty_profile_removes_the_audio_graph() {
        let mut s = ServiceState::new();
        s.apply_profile(&rack(2));
        s.routing_dirty = false;
        s.apply_profile(&Profile::default());
        assert!(s.routing_dirty);
        assert!(s.modules.is_empty() && s.jacks.is_empty() && s.cables.is_empty());
    }

    #[test]
    #[ignore]
    fn large_rack_timing() {
        let profile = rack(500);
        let mut s = ServiceState::new();
        let start = std::time::Instant::now();
        s.apply_profile(&profile);
        eprintln!("500-module load: {:?}", start.elapsed());
        s.pending_events.clear();
        s.checkpoint(None);
        s.move_module_to(1, [0, 1000]).unwrap();
        let start = std::time::Instant::now();
        for _ in 0..50 {
            s.undo_redo(false);
            s.undo_redo(true);
            s.pending_events.clear();
        }
        eprintln!("100 undo/redo operations: {:?}", start.elapsed());
        assert_eq!(s.cables.len(), 998);
    }
}
