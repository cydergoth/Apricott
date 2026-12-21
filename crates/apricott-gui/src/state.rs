use std::collections::{HashMap, HashSet};

use slotmap::SlotMap;

use crate::audio::UiSounds;
use crate::cable::CableInteraction;
use crate::cable::physics::{CablePhysics, CableTweaks};
use crate::ipc_client::IpcClient;
use apricott_common::cable::Cable;
use apricott_common::id::{CableId, JackId, ModuleId};
use apricott_common::ipc::ClientMessage;
use apricott_common::jack::JackKind;
use apricott_common::module::{new_uid, ModuleInstance, ModuleType};
use crate::rack::grid::RackGrid;
use crate::registry;
use crate::sprite::SpriteCache;

// ---- ui modes ----

#[derive(Default, Clone, Copy, PartialEq)]
pub enum SaveStatus {
    #[default]
    Saved,
    Unsaved,
    Saving,
}

#[derive(Default, Clone, Copy, PartialEq)]
pub enum ProfileDialogMode {
    #[default]
    Save,
    Load,
}

#[derive(Default)]
pub enum DragState {
    #[default]
    Idle,
    DraggingFromCatalog {
        module_type: ModuleType,
        cursor_pos: egui::Pos2,
    },
    /// Moving a module; `grab` is the offset from its top-left in base pixels.
    DraggingModule {
        module_id: ModuleId,
        grab: egui::Vec2,
        cursor_pos: egui::Pos2,
    },
}

// ---- app state ----

pub struct AppState {
    pub rack: RackGrid,
    pub modules: SlotMap<ModuleId, ModuleInstance>,
    pub jacks: SlotMap<JackId, JackInfo>,
    pub cables: SlotMap<CableId, Cable>,
    pub cable_interaction: CableInteraction,
    pub drag_state: DragState,
    pub catalog_open: bool,
    pub catalog_anim_t: f32,
    pub sprites: SpriteCache,
    pub rack_origin: egui::Pos2,
    pub next_cable_color: usize,
    pub catalog_search: String,
    /// Copied decor; copying decor clears the module clipboard and vice versa.
    pub decor_clipboard: Vec<crate::decor::DecorCopy>,
    /// Cable under the pointer last frame; it takes the press over any jack.
    pub hover_cable: Option<CableId>,
    /// Shift held: cables hidden.
    pub cables_hidden: bool,
    /// Jack under the pointer while cables are hidden (its cables' far ends light up).
    pub hover_jack: Option<JackId>,
    /// Copied modules: (type, offset from the group's top-left, settings, label),
    /// plus their cables: (from index, jack, to index, jack, colour).
    pub clipboard: Option<(Vec<(String, [i32; 2], String, String, String)>, Vec<(usize, u8, usize, u8, usize)>)>,
    /// Stream Decks plugged in: (serial, label, model), from the service.
    pub deck_list: Vec<(String, String, apricott_common::deck::DeckModel)>,
    /// What wired DATA outputs publish (live), from the service.
    pub data_props: HashMap<(u64, u8), Vec<apricott_common::data::Prop>>,
    /// Chosen catalog category (sidebar row).
    pub catalog_category: usize,
    pub settings_open: bool,
    pub cable_physics: HashMap<CableId, CablePhysics>,
    pub drag_cable_physics: Option<CablePhysics>,
    pub frame_dt: f32,
    pub cable_seed: u32,
    pub profile_name: String,
    pub profile_dialog_open: bool,
    pub profile_save_name: String,
    pub profile_list: Vec<String>,
    /// When `profile_list` was last read from the folder (ui time, s).
    pub profile_list_read_at: f64,
    pub profile_warning: Option<Vec<String>>,
    pub file_menu_open: bool,
    pub dirty: bool,
    pub autosave_enabled: bool,
    pub autosave_timer: f32,
    pub save_status: SaveStatus,
    /// When the rack was last saved (ui time, s), for the "Saved" pill.
    pub saved_at: Option<f64>,
    pub new_rack_dialog_open: bool,
    pub new_rack_cols: usize,
    pub new_rack_rows: usize,
    pub confirm_new_pending: bool,
    pub profile_dialog_mode: ProfileDialogMode,
    pub rack_zoom: f32,
    pub rack_pan: egui::Vec2,
    /// Dragging the empty canvas to pan.
    pub canvas_panning: bool,
    /// Jack the dragged cable is currently snapped onto.
    pub snap_jack: Option<JackId>,
    /// Alt-drag of a stereo pair: the partner cable.
    pub pair_drag: Option<crate::cable::PairDrag>,
    /// Jack the partner cable is snapped onto.
    pub pair_snap: Option<JackId>,
    /// Selected modules (click; Shift/Ctrl-click or box to add).
    pub selected: HashSet<ModuleId>,
    /// Where `rack_zoom` is easing to.
    pub zoom_target: f32,
    /// Screen point kept still while the zoom eases.
    pub zoom_anchor: egui::Pos2,
    /// uids whose device/app is missing right now (greyed out, still usable).
    pub offline: HashSet<u64>,
    /// Switch modules on / in state B (by uid), from the service.
    pub switches_on: HashSet<u64>,
    /// Hotkey being captured: module and key slot (0 for switches and Hotkey
    /// Detector, 0/1/2 = up/down/reset on a Composite Controller).
    pub capturing_key: Option<(ModuleId, u8)>,
    /// Cable colour picker: the cables it recolours and where it opened.
    pub color_popup: Option<(Vec<CableId>, egui::Pos2)>,
    /// Text being edited when renaming a virtual device.
    pub rename_text: String,
    /// A/B side names being edited; None when the editor opens.
    pub ab_names_edit: Option<apricott_common::control::AbNames>,
    /// Start of the box selection being dragged (screen).
    pub box_select: Option<egui::Pos2>,
    pub cable_tweaks: CableTweaks,
    pub cable_tweaks_open: bool,
    pub ui_sounds: UiSounds,
    pub ipc: Option<IpcClient>,
    /// Zoom to fit the first rack the service sends.
    pub fit_view_pending: bool,
    /// Do the fit next canvas frame (it needs the canvas size).
    pub fit_view_next_frame: bool,
    /// Places searched when the assets weren't found.
    pub assets_error: Option<String>,
    pub alsa_playback_devices: Vec<(String, String)>,
    pub alsa_capture_devices: Vec<(String, String)>,
    /// Apps currently playing/recording: (matcher, label).
    pub app_list: Vec<(String, String)>,
    /// Capture devices' ports, for the Hardware Input picker.
    pub input_ports: Vec<apricott_common::ipc::DevicePorts>,
    /// Routing notices from the service (fallbacks, inactive modules...).
    pub routing_notices: Vec<String>,
    /// Visual-only canvas decor (areas, notes, cable clips).
    pub decor: crate::decor::DecorUi,
    sent_decor: String,
}

pub struct JackInfo {
    pub module_id: ModuleId,
    pub kind: JackKind,
    pub signal: apricott_common::jack::SignalKind,
}

const AUTOSAVE_INTERVAL: f32 = 30.0;

impl AppState {
    pub fn new(sprites: SpriteCache) -> Self {
        Self {
            rack: RackGrid::new(),
            modules: SlotMap::with_key(),
            jacks: SlotMap::with_key(),
            cables: SlotMap::with_key(),
            cable_interaction: CableInteraction::default(),
            drag_state: DragState::default(),
            catalog_open: false,
            catalog_anim_t: 0.0,
            sprites,
            rack_origin: egui::Pos2::ZERO,
            next_cable_color: 0,
            catalog_search: String::new(),
            deck_list: Vec::new(),
            clipboard: None,
            decor_clipboard: Vec::new(),
            hover_cable: None,
            cables_hidden: false,
            hover_jack: None,
            data_props: HashMap::new(),
            catalog_category: load_catalog_category(),
            settings_open: false,
            cable_physics: HashMap::new(),
            drag_cable_physics: None,
            frame_dt: 1.0 / 60.0,
            cable_seed: 0,
            profile_name: String::new(),
            profile_dialog_open: false,
            profile_save_name: String::new(),
            profile_list: Vec::new(),
            profile_list_read_at: f64::NEG_INFINITY,
            profile_warning: None,
            file_menu_open: false,
            dirty: false,
            autosave_enabled: false,
            autosave_timer: AUTOSAVE_INTERVAL,
            save_status: SaveStatus::default(),
            saved_at: None,
            new_rack_dialog_open: false,
            new_rack_cols: 8,
            new_rack_rows: 2,
            confirm_new_pending: false,
            profile_dialog_mode: ProfileDialogMode::default(),
            rack_zoom: 1.0,
            rack_pan: egui::vec2(40.0, 40.0),
            canvas_panning: false,
            snap_jack: None,
            pair_drag: None,
            pair_snap: None,
            selected: HashSet::new(),
            zoom_target: 1.0,
            zoom_anchor: egui::Pos2::ZERO,
            box_select: None,
            offline: HashSet::new(),
            switches_on: HashSet::new(),
            capturing_key: None,
            rename_text: String::new(),
            ab_names_edit: None,
            color_popup: None,
            cable_tweaks: CableTweaks::load(),
            cable_tweaks_open: false,
            ui_sounds: UiSounds::new(),
            ipc: None,
            fit_view_pending: true,
            fit_view_next_frame: false,
            assets_error: None,
            alsa_playback_devices: Vec::new(),
            alsa_capture_devices: Vec::new(),
            app_list: Vec::new(),
            input_ports: Vec::new(),
            routing_notices: Vec::new(),
            decor: Default::default(),
            sent_decor: String::new(),
        }
    }

    // ---- loading from the service ----

    /// Apply the rack state, keeping unchanged modules and cables.
    pub fn apply_full_state(
        &mut self,
        rack_cols: usize,
        rack_rows: usize,
        ipc_modules: &[apricott_common::ipc::IpcModule],
        ipc_cables: &[apricott_common::ipc::IpcCable],
        profile_name: String,
        playback_devices: Vec<(String, String)>,
        capture_devices: Vec<(String, String)>,
        decor: &str,
    ) {
        let wanted: HashMap<_, _> = ipc_modules.iter().map(|m| (m.uid, m.type_name.as_str())).collect();
        self.modules.retain(|_, m| wanted.get(&m.uid) == Some(&m.type_name.as_str()));
        self.jacks.retain(|_, j| self.modules.contains_key(j.module_id));
        self.selected.retain(|id| self.modules.contains_key(*id));
        self.cable_interaction = CableInteraction::default();
        self.drag_state = DragState::default();
        self.drag_cable_physics = None;
        self.pair_drag = None;
        self.pair_snap = None;
        self.snap_jack = None;
        self.hover_jack = None;
        self.hover_cable = None;
        self.color_popup = None;
        self.capturing_key = None;
        self.box_select = None;
        self.canvas_panning = false;
        let _ = (rack_cols, rack_rows); // canvas has no fixed rack size
        self.profile_name = profile_name;
        self.alsa_playback_devices = playback_devices;
        self.alsa_capture_devices = capture_devices;

        let mut by_uid: HashMap<_, _> = self.modules.iter().map(|(id, m)| (m.uid, id)).collect();
        for ipc_mod in ipc_modules {
            let id = if let Some(id) = by_uid.get(&ipc_mod.uid) {
                *id
            } else if let Some(mt) = registry::find_module_type(&ipc_mod.type_name) {
                let id = self.insert_module_silent(&mt, ipc_mod.uid, ipc_mod.pos);
                by_uid.insert(ipc_mod.uid, id);
                id
            } else {
                continue;
            };
            let module = &mut self.modules[id];
            module.pos = ipc_mod.pos;
            module.device_name = ipc_mod.device_name.clone();
            module.device_label = ipc_mod.device_label.clone();
            module.device_port = ipc_mod.device_port.clone();
        }

        // cables: service jack id -> (module uid, jack number) -> local jack
        let mut jack_lookup: HashMap<(u64, u8), JackId> = HashMap::new();
        for (_, module) in &self.modules {
            for jack in &module.jacks {
                jack_lookup.insert((module.uid, jack.jack_id_num), jack.id);
            }
        }
        let mut service_jack: HashMap<u64, (u64, u8)> = HashMap::new();
        for ipc_mod in ipc_modules {
            for ipc_jack in &ipc_mod.jacks {
                service_jack.insert(ipc_jack.jack_id, (ipc_mod.uid, ipc_jack.jack_id_num));
            }
        }
        let mut wanted = HashMap::new();
        for ipc_cable in ipc_cables {
            let (Some(f), Some(t)) = (service_jack.get(&ipc_cable.from_jack), service_jack.get(&ipc_cable.to_jack)) else { continue };
            if let (Some(&from), Some(&to)) = (jack_lookup.get(f), jack_lookup.get(t)) {
                wanted.insert((from, to), ipc_cable.color_index);
            }
        }
        self.cables.retain(|_, c| {
            if let Some(color) = wanted.remove(&(c.from_jack, c.to_jack)) {
                c.color_index = color;
                true
            } else {
                false
            }
        });
        self.cable_physics.retain(|id, _| self.cables.contains_key(*id));
        for ipc_cable in ipc_cables {
            let (Some(f), Some(t)) = (service_jack.get(&ipc_cable.from_jack), service_jack.get(&ipc_cable.to_jack)) else { continue };
            if let (Some(&from), Some(&to)) = (jack_lookup.get(f), jack_lookup.get(t)) {
                if let Some(color) = wanted.remove(&(from, to)) {
                    self.connect_silent(from, to, color);
                }
            }
        }

        let modules: Vec<([i32; 2], [i32; 2])> = self.modules.values().map(|m| (m.pos, m.size)).collect();
        self.decor.load(decor, &modules);
        self.sent_decor = self.decor.to_json();
        self.dirty = false;
        self.save_status = SaveStatus::Saved;
        self.saved_at = None;
        log::info!(
            "Applied FullState: {} modules, {} cables, profile={:?}",
            self.modules.len(),
            self.cables.len(),
            self.profile_name
        );
    }

    // local only: no ipc, no sound
    fn insert_module_silent(&mut self, module_type: &ModuleType, uid: u64, pos: [i32; 2]) -> ModuleId {
        let jack_ids: Vec<JackId> = module_type
            .jack_defs
            .iter()
            .map(|_| self.jacks.insert_with_key(|_| JackInfo { module_id: ModuleId::default(), kind: JackKind::Input, signal: Default::default() }))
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

    // no ipc or sound when applying a FullState
    fn connect_silent(&mut self, from: JackId, to: JackId, color_index: usize) -> Option<CableId> {
        let from_info = self.jacks.get(from)?;
        let to_info = self.jacks.get(to)?;

        if from_info.kind != JackKind::Output || to_info.kind != JackKind::Input {
            return None;
        }

        let cable_id = self.cables.insert_with_key(|id| Cable {
            id,
            from_jack: from,
            to_jack: to,
            color_index,
        });

        let seed = self.cable_seed;
        self.cable_seed = self.cable_seed.wrapping_add(1);
        self.cable_physics.insert(cable_id, CablePhysics::new(seed));

        Some(cable_id)
    }

    // ---- editing ----

    pub fn send_ipc_cmd(&mut self, msg: ClientMessage) {
        if let Some(ref mut ipc) = self.ipc {
            if let Err(e) = ipc.send(msg) {
                log::warn!("IPC send failed: {e}");
            }
        }
    }

    pub fn mark_dirty(&mut self) {
        self.dirty = true;
        self.save_status = SaveStatus::Unsaved;
        self.autosave_timer = AUTOSAVE_INTERVAL;
    }

    pub fn clear_for_new(&mut self, cols: usize, rows: usize) {
        self.modules = SlotMap::with_key();
        self.jacks = SlotMap::with_key();
        self.cables = SlotMap::with_key();
        self.cable_physics.clear();
        self.cable_interaction = Default::default();
        self.drag_state = Default::default();
        self.drag_cable_physics = None;
        self.cable_seed = 0;
        self.next_cable_color = 0;
        self.profile_name = String::new();
        self.profile_save_name.clear();
        self.dirty = false;
        self.save_status = SaveStatus::Saved;
        self.saved_at = None;
        self.rack_zoom = 1.0;
        self.zoom_target = 1.0;
        self.selected.clear();
        self.decor.load("", &[]);
        self.rack_pan = egui::vec2(40.0, 40.0);
        self.send_ipc_cmd(ClientMessage::NewRack { cols, rows });
    }

    /// Add a module at the first free spot on the canvas.
    pub fn add_module(&mut self, module_type: &ModuleType) -> ModuleId {
        let taken: Vec<([i32; 2], [i32; 2])> = self.modules.values().map(|m| (m.pos, m.size)).collect();
        self.add_module_at(module_type, apricott_common::module::free_pos_sized(&taken, module_type.size))
    }

    /// Add a module at a canvas position (e.g. dropped from the catalog).
    pub fn add_module_at(&mut self, module_type: &ModuleType, pos: [i32; 2]) -> ModuleId {
        let uid = new_uid();
        let module_id = self.insert_module_silent(module_type, uid, pos);
        self.ui_sounds.play_module_in();
        self.mark_dirty();
        self.send_ipc_cmd(ClientMessage::AddModuleAt { uid, type_name: module_type.name.clone(), pos });
        module_id
    }

    /// Screen offset of the modules being dragged (the selection), if any.
    pub fn drag_delta(&self) -> Option<egui::Vec2> {
        match &self.drag_state {
            DragState::DraggingModule { module_id, grab, cursor_pos } => {
                let m = self.modules.get(*module_id)?;
                Some((*cursor_pos - *grab * self.rack.scale) - self.rack.module_rect(m.pos, m.size, self.rack_origin).min)
            }
            _ => None,
        }
    }

    /// Move several modules at once (the selection), as one change.
    pub fn move_modules(&mut self, moves: Vec<(ModuleId, [i32; 2])>) {
        self.move_canvas(moves, false);
    }

    /// Move modules and their carried decor as one undo step.
    pub fn move_canvas(&mut self, moves: Vec<(ModuleId, [i32; 2])>, with_decor: bool) {
        let mut ipc = Vec::new();
        for (id, pos) in &moves {
            if let Some(m) = self.modules.get_mut(*id) {
                if m.pos != *pos {
                    m.pos = *pos;
                    ipc.push((m.uid, *pos));
                }
            }
        }
        if ipc.is_empty() {
            return;
        }
        self.ui_sounds.play_module_in();
        self.mark_dirty();
        if with_decor {
            let decor = self.decor.to_json();
            self.sent_decor = decor.clone();
            self.decor.changed = false;
            self.send_ipc_cmd(ClientMessage::MoveCanvas { moves: ipc, decor });
        } else {
            self.send_ipc_cmd(ClientMessage::MoveModules { moves: ipc });
        }
    }

    /// Recolour cables (local + service).
    pub fn set_cable_color(&mut self, ids: &[CableId], color_index: usize) {
        for id in ids {
            let Some(c) = self.cables.get(*id) else { continue };
            let addrs = (self.jack_addr(c.from_jack), self.jack_addr(c.to_jack));
            if let Some(c) = self.cables.get_mut(*id) {
                c.color_index = color_index;
            }
            if let (Some(from), Some(to)) = addrs {
                self.send_ipc_cmd(ClientMessage::SetCableColor { from, to, color_index });
            }
        }
        self.mark_dirty();
    }

    /// Delete every selected module.
    pub fn delete_selected(&mut self) {
        let ids: Vec<ModuleId> = self.selected.iter().copied().collect();
        for id in ids {
            self.remove_module(id);
        }
    }

    /// Save to the current profile, or ask for a name if it has none (Ctrl+S). `now`: ui time.
    pub fn save_current(&mut self, now: f64) {
        if self.profile_name.is_empty() {
            self.profile_list = apricott_common::profile::list_profiles();
            self.profile_save_name.clear();
            self.profile_dialog_mode = ProfileDialogMode::Save;
            self.profile_dialog_open = true;
        } else {
            let name = self.profile_name.clone();
            self.send_ipc_cmd(ClientMessage::SaveProfile { name });
            self.dirty = false;
            self.save_status = SaveStatus::Saved;
            self.saved_at = Some(now);
        }
    }

    /// A cable as decor clips refer to it: its two jack addresses.
    pub fn cable_key(&self, cable: CableId) -> Option<crate::decor::CableKey> {
        let c = self.cables.get(cable)?;
        Some((self.jack_addr(c.from_jack)?, self.jack_addr(c.to_jack)?))
    }

    /// Draw a cable on top of the others, for tidying crossings. Saved with the decor.
    pub fn raise_cable(&mut self, cable: CableId) {
        let Some(key) = self.cable_key(cable) else { return };
        let live: Vec<crate::decor::CableKey> = self.cables.keys().filter_map(|c| self.cable_key(c)).collect();
        let top = &mut self.decor.model.cable_top;
        if top.last() == Some(&key) {
            return;
        }
        top.retain(|k| *k != key && live.contains(k));
        top.push(key);
        self.decor.changed = true;
    }

    /// Send the decor to the service (saved with the rack profile).
    pub fn send_decor(&mut self) {
        self.decor.changed = false;
        let json = self.decor.to_json();
        if json == self.sent_decor {
            return;
        }
        self.sent_decor = json.clone();
        self.mark_dirty();
        self.send_ipc_cmd(ClientMessage::SetDecor { json });
    }

    /// The jack at a service address (module uid, jack number).
    pub fn jack_at_addr(&self, addr: (u64, u8)) -> Option<JackId> {
        let m = self.modules.values().find(|m| m.uid == addr.0)?;
        m.jacks.iter().find(|j| j.jack_id_num == addr.1).map(|j| j.id)
    }

    /// Where a jack is, as the service addresses it: (module uid, jack number).
    pub fn jack_addr(&self, jack: JackId) -> Option<(u64, u8)> {
        let info = self.jacks.get(jack)?;
        let m = self.modules.get(info.module_id)?;
        let j = m.jacks.iter().find(|j| j.id == jack)?;
        Some((m.uid, j.jack_id_num))
    }

    /// Remove a cable and tell the service, e.g. when it's picked up.
    /// No sound: callers play their own.
    pub fn detach_cable(&mut self, cable_id: CableId) {
        let Some(c) = self.cables.get(cable_id) else { return };
        let addrs = (self.jack_addr(c.from_jack), self.jack_addr(c.to_jack));
        self.cables.remove(cable_id);
        self.mark_dirty();
        if let (Some(from), Some(to)) = addrs {
            self.send_ipc_cmd(ClientMessage::DisconnectAt { from, to });
        }
    }

    pub fn remove_module(&mut self, module_id: ModuleId) {
        self.selected.remove(&module_id);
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
            for _ in &cables_to_remove {
                self.ui_sounds.play_jack_out();
            }
            for cable_id in cables_to_remove {
                self.cables.remove(cable_id);
                self.cable_physics.remove(&cable_id);
            }
            self.ui_sounds.play_module_out();
            self.mark_dirty();
            self.send_ipc_cmd(ClientMessage::RemoveModuleAt { uid: module.uid });
        }
    }

    pub fn connect(&mut self, from: JackId, to: JackId, color_index: usize) -> Option<CableId> {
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
            apricott_common::jack::SignalKind::Control => apricott_common::control::RIBBON,
            apricott_common::jack::SignalKind::Data => apricott_common::control::DATA_CABLE,
            apricott_common::jack::SignalKind::Audio => color_index,
        };

        let addrs = (self.jack_addr(from), self.jack_addr(to));
        let cable_id = self.cables.insert_with_key(|id| Cable {
            id,
            from_jack: from,
            to_jack: to,
            color_index,
        });

        if let Some(drag_phys) = self.drag_cable_physics.take() {
            self.cable_physics.insert(cable_id, drag_phys);
        } else {
            let seed = self.cable_seed;
            self.cable_seed = self.cable_seed.wrapping_add(1);
            self.cable_physics.insert(cable_id, CablePhysics::new(seed));
        }

        self.ui_sounds.play_jack_in();
        self.mark_dirty();
        if let (Some(from), Some(to)) = addrs {
            self.send_ipc_cmd(ClientMessage::ConnectAt { from, to, color_index });
        }
        Some(cable_id)
    }

    pub fn disconnect(&mut self, cable_id: CableId) {
        if self.cables.contains_key(cable_id) {
            self.cable_physics.remove(&cable_id);
            self.ui_sounds.play_jack_out();
            self.detach_cable(cable_id);
        }
    }

    pub fn notify_engine_graph_changed(&mut self) {}

    // ---- jacks ----

    /// Side edge of a DATA jack: +1 right, -1 left, 0 on the face or not data.
    /// Edge ports are seen side-on and their cable leaves sideways.
    pub fn jack_edge(&self, jack_id: JackId) -> i8 {
        let Some(info) = self.jacks.get(jack_id).filter(|i| i.signal == apricott_common::jack::SignalKind::Data) else { return 0 };
        let Some(m) = self.modules.get(info.module_id) else { return 0 };
        let Some(j) = m.jacks.iter().find(|j| j.id == jack_id) else { return 0 };
        edge_of(apricott_common::module::jack_offset(j.offset)[0], m.size[0])
    }

    /// Plug hangs straight down (control jacks, data jacks off the side edges).
    pub fn jack_upright(&self, jack_id: JackId) -> bool {
        match self.jacks.get(jack_id).map(|i| i.signal) {
            Some(apricott_common::jack::SignalKind::Control) => true,
            Some(apricott_common::jack::SignalKind::Data) => self.jack_edge(jack_id) == 0,
            _ => false,
        }
    }

    pub fn jack_world_pos(&self, jack_id: JackId, rack_origin: egui::Pos2) -> Option<egui::Pos2> {
        let info = self.jacks.get(jack_id)?;
        let module = self.modules.get(info.module_id)?;
        let jack = module.jacks.iter().find(|j| j.id == jack_id)?;
        let scale = self.rack.scale;
        let mut top_left = self.rack.module_rect(module.pos, module.size, rack_origin).min;
        if let Some(d) = self.drag_delta().filter(|_| self.selected.contains(&info.module_id)) {
            top_left += d;
        }
        let o = apricott_common::module::jack_offset(jack.offset);
        Some(egui::pos2(top_left.x + o[0] * scale, top_left.y + o[1] * scale))
    }
}

// ---- helpers ----

/// Side edge of a jack at base-pixel x on a module `width` wide: +1 right, -1 left, 0 neither.
pub fn edge_of(x: f32, width: i32) -> i8 {
    if x >= width as f32 - 1.0 {
        1
    } else if x <= 1.0 {
        -1
    } else {
        0
    }
}

// chosen catalog category, kept between sessions
const CATALOG_FILE: &str = ".catalog";

pub fn load_catalog_category() -> usize {
    let text = std::fs::read_to_string(apricott_common::profile::profiles_dir().join(CATALOG_FILE)).unwrap_or_default();
    text.lines()
        .filter_map(|l| l.split_once('='))
        .find(|(k, _)| k.trim() == "category")
        .and_then(|(_, v)| v.trim().parse().ok())
        .unwrap_or(0)
}

pub fn save_catalog_category(k: usize) {
    apricott_common::profile::write_setting(CATALOG_FILE, &format!("category = {k}\n"));
}

#[cfg(test)]
mod tests {
    use super::*;
    use apricott_common::ipc::{IpcCable, IpcJack, IpcModule};

    fn state() -> AppState {
        registry::load_modules(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/modules"));
        AppState::new(SpriteCache { sheets: HashMap::new(), regions: HashMap::new() })
    }

    fn module(uid: u64, x: i32) -> IpcModule {
        let mt = registry::find_module_type("Amplifier").unwrap();
        IpcModule {
            module_id: uid, uid, pos: [x, 0], type_name: mt.name, slot_index: 0,
            jacks: mt.jack_defs.iter().map(|j| IpcJack {
                jack_id: uid * 100 + j.jack_id as u64, jack_id_num: j.jack_id,
                kind: format!("{:?}", j.kind), label: j.label.clone(), offset: j.offset,
                jack_style: j.jack_style, signal: j.signal,
            }).collect(),
            audio_kind: "lua_processor".into(), device_name: "1.0".into(),
            device_label: String::new(), device_port: String::new(), params: vec![],
        }
    }

    fn apply(s: &mut AppState, modules: &[IpcModule], cables: &[IpcCable], decor: &str) {
        s.apply_full_state(8, 2, modules, cables, "Test".into(), vec![], vec![], decor);
    }

    #[test]
    fn full_state_preserves_cable_physics_and_module_selection() {
        let mut s = state();
        let mut modules = vec![module(1, 0), module(2, 600)];
        let cables = vec![IpcCable { cable_id: 1, from_jack: 103, to_jack: 201, color_index: 0 }];
        apply(&mut s, &modules, &cables, "");
        let m = s.modules.keys().next().unwrap();
        s.selected.insert(m);
        let c = s.cables.keys().next().unwrap();
        s.cable_physics.get_mut(&c).unwrap().nodes.push(egui::pos2(123.0, 456.0));
        modules.reverse();
        modules[0].pos[1] = 1000;
        apply(&mut s, &modules, &cables, "");
        assert!(s.selected.contains(&m));
        assert_eq!(s.modules[m].uid, 1);
        assert_eq!(s.cable_physics[&c].nodes, vec![egui::pos2(123.0, 456.0)]);
        assert_eq!(s.cable_key(c), Some(((1, 3), (2, 1))));
        apply(&mut s, &modules[..1], &[], "");
        assert!(s.selected.is_empty());
        assert!(s.cables.is_empty() && s.cable_physics.is_empty());
    }

    #[test]
    fn unchanged_loaded_decor_does_not_mark_the_rack_unsaved() {
        let mut s = state();
        apply(&mut s, &[], &[], r#"{"notes":[]}"#);
        s.decor.changed = true;
        s.send_decor();
        assert!(!s.dirty);
        assert!(!s.decor.changed);
    }

    #[test]
    fn full_state_clears_references_to_removed_items() {
        let mut s = state();
        apply(&mut s, &[module(1, 0)], &[], "");
        let id = s.modules.keys().next().unwrap();
        let jack = s.modules[id].jacks[0].id;
        s.selected.insert(id);
        s.snap_jack = Some(jack);
        s.hover_jack = Some(jack);
        s.capturing_key = Some((id, 0));
        apply(&mut s, &[], &[], "");
        assert!(s.modules.is_empty() && s.jacks.is_empty());
        assert!(s.selected.is_empty());
        assert!(s.snap_jack.is_none() && s.hover_jack.is_none() && s.capturing_key.is_none());
        apply(&mut s, &[module(2, 0)], &[], "");
        assert!(!s.modules.contains_key(id));
    }
}
