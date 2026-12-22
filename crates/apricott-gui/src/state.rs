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

/// Something in the way of a gutter opening.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum GutterBlocker {
    Module(ModuleId),
    /// A free clip, by index in the decor's clips.
    Clip(usize),
}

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
    /// The canvas origin and scale the cable physics last ran in.
    pub physics_view: Option<(egui::Pos2, f32)>,
    pub frame_dt: f32,
    pub cable_seed: u32,
    pub profile_name: String,
    pub profile_dialog_open: bool,
    pub profile_save_name: String,
    pub profile_list: Vec<String>,
    /// When `profile_list` was last read from the folder (ui time, s).
    pub profile_list_read_at: f64,
    pub profile_warning: Option<Vec<String>>,
    /// Gutters that just failed to open for lack of room (module, gutter), shown in
    /// a warning with what's in the way until it is closed or there is room.
    pub gutter_blocked: Vec<(ModuleId, usize)>,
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
    /// Gutter shifts last applied to each module's jack offsets (see `apply_gutter_shifts`).
    jack_shifts: HashMap<ModuleId, Vec<(f32, f32)>>,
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
            physics_view: None,
            frame_dt: 1.0 / 60.0,
            cable_seed: 0,
            profile_name: String::new(),
            profile_dialog_open: false,
            profile_save_name: String::new(),
            profile_list: Vec::new(),
            profile_list_read_at: f64::NEG_INFINITY,
            profile_warning: None,
            gutter_blocked: Vec::new(),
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
            jack_shifts: HashMap::new(),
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

        let modules: Vec<crate::decor::GutterHost> = self.modules.values().map(|m| self.gutter_host(m, [0.0; 2])).collect();
        self.decor.load(decor, &modules);
        self.apply_gutter_shifts();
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

    /// A module as its gutters need it, `shift` (base px) while it's dragged.
    pub fn gutter_host(&self, m: &ModuleInstance, shift: [f32; 2]) -> crate::decor::GutterHost<'static> {
        crate::decor::GutterHost { uid: m.uid, pos: m.pos, size: m.size, shift, defs: registry::gutter_defs(&m.type_name) }
    }

    /// Height a module grows by with its open gutters.
    pub fn gutter_extra(&self, m: &ModuleInstance) -> i32 {
        self.decor.open_extra(m.uid, registry::gutter_defs(&m.type_name))
    }

    /// Where a module sits on the canvas, its open gutters included: (pos, size).
    pub fn module_box(&self, m: &ModuleInstance) -> ([i32; 2], [i32; 2]) {
        (m.pos, [m.size[0], m.size[1] + self.gutter_extra(m)])
    }

    /// Footprints of every module but those `skip` picks.
    pub fn module_boxes(&self, skip: impl Fn(ModuleId) -> bool) -> Vec<([i32; 2], [i32; 2])> {
        self.modules.iter().filter(|(id, _)| !skip(*id)).map(|(_, m)| self.module_box(m)).collect()
    }

    /// Screen rect of a module and its open gutters.
    pub fn module_box_rect(&self, m: &ModuleInstance, origin: egui::Pos2) -> egui::Rect {
        let (p, sz) = self.module_box(m);
        self.rack.module_rect(p, sz, origin)
    }

    /// Open every closed gutter of `ids` that has room, or close them all if none is closed.
    pub fn toggle_gutters(&mut self, ids: &[ModuleId]) {
        let any_closed = ids.iter().filter_map(|id| self.modules.get(*id)).any(|m| {
            (0..registry::gutter_defs(&m.type_name).len()).any(|g| !self.decor.gutter_open(m.uid, g))
        });
        self.set_gutters(ids, any_closed);
    }

    /// Open (with room) or close every gutter of each of `ids`. Any kept shut for
    /// lack of room are listed in the warning; if none opened, the bump sound plays.
    pub fn set_gutters(&mut self, ids: &[ModuleId], open: bool) {
        let (mut changed, mut blocked) = (false, Vec::new());
        for id in ids {
            let (c, b) = self.try_set_gutter(*id, None, open);
            changed |= c;
            blocked.extend(b.into_iter().map(|g| (*id, g)));
        }
        self.gutters_blocked(changed, blocked);
    }

    /// Open or close module `id`'s gutter number `g`, or all its gutters. An opening
    /// gutter makes the module taller: it needs that much room clear below it, or it
    /// stays shut and the warning says what's in the way. True if any changed.
    pub fn set_gutter(&mut self, id: ModuleId, g: Option<usize>, open: bool) -> bool {
        let (changed, blocked) = self.try_set_gutter(id, g, open);
        self.gutters_blocked(changed, blocked.into_iter().map(|g| (id, g)).collect());
        changed
    }

    fn gutters_blocked(&mut self, changed: bool, blocked: Vec<(ModuleId, usize)>) {
        if blocked.is_empty() {
            return;
        }
        if !changed {
            self.ui_sounds.play_module_in();
        }
        self.gutter_blocked = blocked;
    }

    /// Module `id`'s open gutters as (line, height), base px: anything drawn below a
    /// line moves down by its height (see `shifted_y`).
    pub fn module_shifts(&self, id: ModuleId) -> Vec<(f32, f32)> {
        self.modules.get(id).map_or_else(Vec::new, |m| self.decor.gutter_shifts(m.uid, registry::gutter_defs(&m.type_name)))
    }

    /// Where module `id`'s gutter `g` would go if opened now: the strip it grows
    /// into below the module (canvas pos, size).
    pub fn gutter_strip(&self, id: ModuleId, g: usize) -> Option<([i32; 2], [i32; 2])> {
        let m = self.modules.get(id)?;
        let def = registry::gutter_defs(&m.type_name).get(g)?;
        let (pos, size) = self.module_box(m);
        Some(([pos[0], pos[1] + size[1]], [size[0], crate::decor::gutter_h(def.slots)]))
    }

    /// What's in the way of module `id`'s gutter `g` opening, with its box.
    pub fn gutter_blockers(&self, id: ModuleId, g: usize) -> Vec<(GutterBlocker, [i32; 2], [i32; 2])> {
        let Some((at, size)) = self.gutter_strip(id, g) else { return Vec::new() };
        let hit = |q: [i32; 2], qs: [i32; 2]| apricott_common::module::overlaps_sized(q, qs, at, size);
        let modules = self
            .modules
            .iter()
            .filter(|(o, _)| *o != id)
            .map(|(o, m)| (GutterBlocker::Module(o), self.module_box(m)))
            .filter(|(_, (q, qs))| hit(*q, *qs));
        let clips = self
            .decor
            .free_clips()
            .filter_map(|i| self.decor.rect_of(crate::decor::DecorRef::Clip(i)).map(|r| (GutterBlocker::Clip(i), ([r[0], r[1]], [r[2], r[3]]))))
            .filter(|(_, (q, qs))| hit(*q, *qs));
        modules.chain(clips).map(|(b, (q, qs))| (b, q, qs)).collect()
    }

    // set_gutter without the sound or warning: (any changed, gutters kept shut for lack of room)
    fn try_set_gutter(&mut self, id: ModuleId, g: Option<usize>, open: bool) -> (bool, Vec<usize>) {
        let Some(m) = self.modules.get(id) else { return (false, Vec::new()) };
        let (uid, defs) = (m.uid, registry::gutter_defs(&m.type_name));
        let which: Vec<usize> = match g {
            Some(g) if g < defs.len() => vec![g],
            Some(_) => vec![],
            None => (0..defs.len()).collect(),
        };
        let todo: Vec<usize> = which.into_iter().filter(|g| self.decor.gutter_open(uid, *g) != open).collect();
        if todo.is_empty() {
            return (false, Vec::new());
        }
        if !open {
            for g in todo {
                self.decor.set_gutter_open(uid, g, false);
            }
            self.apply_gutter_shifts();
            return (true, Vec::new());
        }
        let (mut opened, mut blocked) = (false, Vec::new());
        for g in todo {
            // the module grows at its foot, into what's below it
            if !self.gutter_blockers(id, g).is_empty() {
                blocked.push(g);
                continue;
            }
            self.decor.set_gutter_open(uid, g, true);
            opened = true;
        }
        if opened {
            self.apply_gutter_shifts();
        }
        (opened, blocked)
    }

    /// Move each module's jacks down past its open gutters, from where its type puts
    /// them. Everything else on a module is placed from its jacks or its top, so it
    /// follows. Only modules whose gutters changed are redone.
    pub fn apply_gutter_shifts(&mut self) {
        self.jack_shifts.retain(|id, _| self.modules.contains_key(*id));
        let ids: Vec<ModuleId> = self.modules.keys().collect();
        for id in ids {
            let m = &self.modules[id];
            let want = self.decor.gutter_shifts(m.uid, registry::gutter_defs(&m.type_name));
            if self.jack_shifts.get(&id).map_or(want.is_empty(), |had| *had == want) {
                continue;
            }
            let Some(mt) = registry::find_module_type(&m.type_name) else { continue };
            let m = &mut self.modules[id];
            for j in &mut m.jacks {
                if let Some(d) = mt.jack_defs.iter().find(|d| d.jack_id == j.jack_id_num) {
                    j.offset = [d.offset[0], shifted_y(d.offset[1], &want)];
                }
            }
            self.jack_shifts.insert(id, want);
        }
    }

    /// Add a module at the first free spot on the canvas.
    pub fn add_module(&mut self, module_type: &ModuleType) -> ModuleId {
        let taken = self.module_boxes(|_| false);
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

/// `y` on a module as drawn without gutters, moved down past the open gutters
/// `shifts` (line, height) above it.
pub fn shifted_y(y: f32, shifts: &[(f32, f32)]) -> f32 {
    y + shifts.iter().filter(|(at, _)| *at <= y).map(|(_, h)| h).sum::<f32>()
}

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
    fn every_card_has_gutters_clear_of_its_jacks_and_labels() {
        let _ = state();
        let types = registry::all_module_types();
        assert!(types.len() > 20);
        for mt in types {
            let defs = registry::gutter_defs(&mt.name);
            assert!(!defs.is_empty(), "{}: no gutters", mt.name);
            for d in defs {
                assert!(d.y > 0.0 && d.y <= mt.size[1] as f32, "{}: \"{}\" off the card", mt.name, d.name);
                // a jack is 12 px across, its label 10 to 17 px below its middle
                for j in mt.jack_defs.iter().filter(|j| edge_of(apricott_common::module::jack_offset(j.offset)[0], mt.size[0]) == 0) {
                    let y = j.offset[1];
                    assert!(!(y - 7.0 < d.y && d.y < y + 17.0), "{}: \"{}\" at {} runs through {} at {y}", mt.name, d.name, d.y, j.label);
                }
            }
        }
    }

    #[test]
    fn a_gutter_opens_only_where_there_is_room() {
        let mut s = state();
        // B sits right under A, C has room below
        let mut b = module(2, 0);
        b.pos[1] = apricott_common::module::MODULE_H;
        apply(&mut s, &[module(1, 0), b, module(3, 400)], &[], "");
        let by_uid = |s: &AppState, uid| s.modules.iter().find(|(_, m)| m.uid == uid).map(|(id, _)| id).unwrap();
        let (a, b, c) = (by_uid(&s, 1), by_uid(&s, 2), by_uid(&s, 3));
        // an Amplifier: a gutter under its inputs and one under its outputs
        assert_eq!(registry::gutter_defs("Amplifier").len(), 2);
        s.toggle_gutters(&[a]);
        assert!(!s.decor.gutter_open(1, 0) && !s.decor.gutter_open(1, 1));
        // the warning names them, and B is what's in the way
        assert_eq!(s.gutter_blocked, vec![(a, 0), (a, 1)]);
        assert_eq!(s.gutter_blockers(a, 0).iter().map(|b| b.0).collect::<Vec<_>>(), vec![GutterBlocker::Module(b)]);
        s.toggle_gutters(&[a, c]);
        assert!(!s.decor.gutter_open(1, 0) && s.decor.gutter_open(3, 0) && s.decor.gutter_open(3, 1));
        // C opened, A still couldn't: only A is listed
        assert_eq!(s.gutter_blocked, vec![(a, 0), (a, 1)]);
        // open gutters are part of the module's footprint
        let (h, g2) = (apricott_common::module::MODULE_H, crate::decor::gutter_h(2));
        assert_eq!(s.module_box(&s.modules[c]).1, [apricott_common::module::MODULE_W, h + 2 * g2]);
        assert_eq!(s.module_box(&s.modules[b]).1[1], h);
        // the one under the inputs moves the outputs down past it, the inputs stay
        let line = registry::gutter_defs("Amplifier")[0].y;
        for (bj, cj) in s.modules[b].jacks.iter().zip(&s.modules[c].jacks) {
            let down = if bj.offset[1] < line { 0.0 } else { g2 as f32 };
            assert_eq!(cj.offset, [bj.offset[0], bj.offset[1] + down], "{}", bj.label);
        }
        // all open: the same toggle closes them
        s.set_gutters(&[b, c], true);
        assert!(s.decor.gutter_open(2, 0));
        s.toggle_gutters(&[b, c]);
        assert!(!s.decor.gutter_open(2, 0) && !s.decor.gutter_open(3, 0));
        // B moved away and a clip put there instead: now the clip is in the way
        s.modules[b].pos[1] += 400;
        s.decor.model.clips.push(crate::decor::Clip { pos: [8, h + 8], slots: 1, ..Default::default() });
        let clip = s.decor.model.clips.len() - 1;
        assert_eq!(s.gutter_blockers(a, 0).iter().map(|b| b.0).collect::<Vec<_>>(), vec![GutterBlocker::Clip(clip)]);
        // moved out of the way too: there's room
        s.decor.model.clips[clip].pos[1] += 400;
        assert!(s.gutter_blockers(a, 0).is_empty());
        assert!(s.set_gutter(a, Some(0), true) && s.decor.gutter_open(1, 0));
    }

    #[test]
    fn clips_go_into_gutters_by_double_click_and_drag() {
        use crate::ui::decor_ui;
        let mut s = state();
        apply(&mut s, &[module(1, 0), module(3, 400)], &[], "");
        let id = |s: &AppState, uid| s.modules.iter().find(|(_, m)| m.uid == uid).map(|(id, _)| id).unwrap();
        let a = id(&s, 1);
        s.set_gutters(&[a], true);
        let sync = |s: &mut AppState| {
            let hosts: Vec<crate::decor::GutterHost> = s.modules.values().map(|m| s.gutter_host(m, [0.0; 2])).collect();
            s.decor.sync_gutters(hosts);
        };
        sync(&mut s);
        let (o, k) = (egui::Pos2::ZERO, s.rack.scale);
        let at = |p: [f32; 2]| crate::decor::to_screen(p, o, k);
        let tray = s.decor.model.clips[s.decor.gutter_of(1, 0).unwrap()].clone();
        let row = tray.pos[1] as f32 + 10.0;
        // double-click the tray: a clip, lying across it
        assert!(decor_ui::double_clicked(&mut s, at([60.0, row]), o));
        let clips = |s: &AppState| s.decor.model.clips.iter().filter(|c| !c.is_gutter()).count();
        assert_eq!(clips(&s), 1);
        let i = s.decor.model.clips.iter().position(|c| c.mount.is_some()).unwrap();
        assert!(s.decor.model.clips[i].vertical);
        // not on top of another
        assert!(!decor_ui::double_clicked(&mut s, at([62.0, row]), o));
        assert_eq!(clips(&s), 1);
        let drag = |s: &mut AppState, from: [f32; 2], to: [f32; 2]| {
            assert!(decor_ui::drag_started(s, at(from), o, false));
            decor_ui::update_drag(s, Some(at(to)), o);
            decor_ui::finish_drag(s, Some(at(to)), o, egui::Rect::EVERYTHING);
            sync(s);
        };
        let middle = |s: &AppState| {
            let r = s.decor.model.clips[i].rect();
            [r[0] as f32 + r[2] as f32 * 0.5, r[1] as f32 + r[3] as f32 * 0.5]
        };
        // dragged out onto the canvas: a clip on its own
        let from = middle(&s);
        drag(&mut s, from, [200.0, 600.0]);
        assert!(s.decor.model.clips[i].mount.is_none());
        let free = s.decor.model.clips[i].pos;
        // onto a module whose gutter is shut: it can't go there and comes back
        let from = middle(&s);
        drag(&mut s, from, [450.0, 100.0]);
        assert_eq!((s.decor.model.clips[i].mount, s.decor.model.clips[i].pos), (None, free));
        // back into the open gutter, along from where it was
        let from = middle(&s);
        drag(&mut s, from, [100.0, row]);
        let m = s.decor.model.clips[i].mount.unwrap();
        assert_eq!((m.owner, m.gutter), (1, 0));
        assert!((m.x - 93).abs() <= 8, "{m:?}");
    }

    #[test]
    fn a_gutter_inside_a_board_moves_the_jacks_below_it() {
        let mut s = state();
        let mt = registry::find_module_type("Control Board 4").unwrap();
        let defs = registry::gutter_defs(&mt.name);
        assert_eq!(defs.len(), 5);
        let board = IpcModule { type_name: mt.name.clone(), jacks: vec![], ..module(1, 0) };
        apply(&mut s, &[board], &[], "");
        let id = s.modules.keys().next().unwrap();
        let ys = |s: &AppState| s.modules[id].jacks.iter().map(|j| (j.jack_id_num, j.offset[1])).collect::<HashMap<u8, f32>>();
        let before = ys(&s);
        // open the one below the outputs: inputs and outputs stay, MUTE moves down
        assert!(s.set_gutter(id, Some(1), true));
        let add = crate::decor::gutter_h(defs[1].slots) as f32;
        let after = ys(&s);
        for (n, y) in &before {
            let want = if *y > defs[1].y { y + add } else { *y };
            assert_eq!(after[n], want, "jack {n}");
        }
        assert_eq!(s.module_box(&s.modules[id]).1[1], mt.size[1] + add as i32);
        // closed again, back where they were
        assert!(s.set_gutter(id, Some(1), false));
        assert_eq!(ys(&s), before);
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
