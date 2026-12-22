//! Canvas decor (areas, clips, notes, loose cables): visual only, saved as JSON in the rack profile.

use std::collections::HashMap;

use apricott_common::id::{CableId, JackId, ModuleId};
use apricott_common::module::{overlaps_sized, GRID, MODULE_H, MODULE_W};
use egui::{Color32, Pos2, Rect, Stroke};
use serde::{Deserialize, Serialize};

use crate::art;

// ---- model ----

/// A jack as the service addresses it: (module uid, jack number).
pub type JackAddr = (u64, u8);
/// A cable by its two jacks (cable ids aren't stable across reloads).
pub type CableKey = (JackAddr, JackAddr);

/// Slot counts a clip can have.
pub const CLIP_SLOT_CHOICES: [u8; 6] = [1, 2, 4, 6, 12, 20];
// clip geometry in base px: slot pitch, end padding, bar thickness, slot width
pub const SLOT_PITCH: f32 = 12.0;
pub const CLIP_PAD: f32 = 6.0;
pub const CLIP_T: f32 = 15.0;
pub const SLOT_GAP: f32 = 8.0;
/// Height of an area's label strip (base px).
pub const AREA_HEADER: f32 = 14.0;

/// Muted fill colours for areas.
pub const AREA_COLORS: [Color32; 6] = [
    Color32::from_rgb(96, 128, 170),  // slate blue
    Color32::from_rgb(112, 150, 108), // sage
    Color32::from_rgb(206, 150, 80),  // amber
    Color32::from_rgb(170, 100, 112), // rose
    Color32::from_rgb(132, 112, 172), // violet
    Color32::from_rgb(84, 150, 150),  // teal
];
/// Art of each area colour.
pub const AREA_ART: [&str; AREA_COLORS.len()] = ["area/slate", "area/sage", "area/amber", "area/rose", "area/violet", "area/teal"];

#[derive(Serialize, Deserialize, Clone, Default, PartialEq, Debug)]
pub struct Decor {
    #[serde(default)]
    pub areas: Vec<Area>,
    #[serde(default)]
    pub clips: Vec<Clip>,
    /// Cables unplugged at one end, the plug lying on the canvas.
    #[serde(default)]
    pub loose: Vec<Loose>,
    /// Sticky notes (drawn over modules and cables).
    #[serde(default)]
    pub notes: Vec<Note>,
    /// Cables raised by clicking, bottom to top; unlisted ones sit below.
    #[serde(default)]
    pub cable_top: Vec<CableKey>,
}

/// Sticky note colours: yellow, pink, blue, green, orange, purple, white, dark.
pub const NOTE_COLORS: [[u8; 3]; 8] = [
    [250, 225, 110],
    [245, 172, 192],
    [162, 202, 240],
    [176, 220, 150],
    [245, 182, 112],
    [196, 172, 230],
    [242, 242, 236],
    [52, 54, 60],
];
/// Art of each note colour.
pub const NOTE_ART: [&str; NOTE_COLORS.len()] = ["note/yellow", "note/pink", "note/blue", "note/green", "note/orange", "note/purple", "note/white", "note/dark"];
// the white note, tinted for colours off the palette
const NOTE_PLAIN: usize = 6;
/// Note text size range (base px).
pub const NOTE_TEXT_MIN: f32 = 6.0;
pub const NOTE_TEXT_MAX: f32 = 48.0;
/// Smallest note (base px).
pub const NOTE_MIN: [i32; 2] = [16, 16];

/// Extra note font families loaded at startup (besides Sans and Mono).
pub static NOTE_FONTS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();

fn default_note_color() -> [u8; 3] {
    NOTE_COLORS[0]
}
fn default_note_text_size() -> f32 {
    10.0
}

/// A sticky note. `rect` = [x, y, w, h] in base px; empty `font` = handwriting.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Note {
    pub rect: [i32; 4],
    #[serde(default)]
    pub text: String,
    #[serde(default = "default_note_text_size")]
    pub text_size: f32,
    #[serde(default = "default_note_color")]
    pub color: [u8; 3],
    #[serde(default)]
    pub font: String,
    /// Horizontal: 0 left, 1 centre, 2 right, 3 justify.
    #[serde(default)]
    pub align: u8,
    /// Vertical: 0 top, 1 middle, 2 bottom.
    #[serde(default)]
    pub valign: u8,
}

impl Note {
    pub fn new(rect: [i32; 4]) -> Self {
        Self { rect, text: String::new(), text_size: default_note_text_size(), color: default_note_color(), font: HANDWRITING.into(), align: 0, valign: 0 }
    }
}

/// Default note font, bundled in assets/fonts.
pub const HANDWRITING: &str = "Patrick Hand";

/// egui family for a note font name: empty = handwriting, unknown = Sans.
pub fn note_font_family(name: &str) -> egui::FontFamily {
    let name = if name.is_empty() { HANDWRITING } else { name };
    match name {
        "Mono" => egui::FontFamily::Monospace,
        n if NOTE_FONTS.get().is_some_and(|f| f.iter().any(|x| x == n)) => egui::FontFamily::Name(n.into()),
        _ => egui::FontFamily::Proportional,
    }
}

/// A cable unplugged at one end (Shift+click its plug), clips and all.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Loose {
    /// Key from when it was plugged in; its clip stops still use it.
    pub key: CableKey,
    /// The end still plugged in.
    pub anchor: JackAddr,
    /// The loose plug is the cable's start (its output end).
    pub picked_start: bool,
    /// Where the loose plug lies (canvas base px).
    pub at: [f32; 2],
    #[serde(default)]
    pub color: usize,
}

/// A loose cable as drawn this frame: screen route from start to end.
#[derive(Clone, Debug)]
pub struct LooseDraw {
    pub index: usize,
    pub route: Vec<crate::cable::routing::RoutePt>,
    pub loose_is_start: bool,
    /// The plugged end hangs straight down.
    pub up: bool,
    pub color: usize,
}

/// `rect` = [x, y, w, h] in canvas base px.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Area {
    pub rect: [i32; 4],
    #[serde(default)]
    pub color: usize,
    #[serde(default)]
    pub label: String,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Clip {
    pub pos: [i32; 2],
    pub slots: u8,
    #[serde(default)]
    pub vertical: bool,
    #[serde(default)]
    pub held: Vec<Held>,
    /// Not a clip but a module's gutter, a tray that clips sit in: the module's uid.
    /// It follows the module and can't be moved, copied or deleted on its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<u64>,
    /// Which of its module's gutters (see `GutterDef`), from the top.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub gutter: u8,
    /// A gutter's line (`GutterDef::y`) when saved: if its module's gutters change,
    /// it finds its own again by this, not by number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<i32>,
    /// A gutter is open (shown, with its clips). Closed, its clips keep their
    /// cables for when it opens again.
    #[serde(default = "yes", skip_serializing_if = "is_true")]
    pub open: bool,
    /// A clip sitting in a module's gutter: it goes where the gutter goes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mount: Option<Mount>,
    /// This frame: not drawn or routed through (a closed gutter and its clips, or
    /// ones whose module is gone).
    #[serde(skip)]
    pub hidden: bool,
    /// This frame: offset (base px) of a gutter or its clip while the module is dragged.
    #[serde(skip)]
    pub shift: [f32; 2],
    /// A gutter's width: its module's (base px).
    #[serde(skip)]
    pub run: f32,
}

/// Where a clip sits in a gutter.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
pub struct Mount {
    /// The module's uid.
    pub owner: u64,
    /// Which of its gutters.
    pub gutter: u8,
    /// The clip's left edge from the module's (base px).
    pub x: i32,
    /// That gutter's line when saved (see `Clip::line`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<i32>,
}

impl Default for Clip {
    fn default() -> Self {
        Self { pos: [0, 0], slots: 1, vertical: false, held: Vec::new(), owner: None, gutter: 0, line: None, open: true, mount: None, hidden: false, shift: [0.0; 2], run: 0.0 }
    }
}

fn yes() -> bool {
    true
}

fn is_true(b: &bool) -> bool {
    *b
}

fn is_zero(n: &u8) -> bool {
    *n == 0
}

/// Slots of the clips a module's gutter takes, unless its module.toml says otherwise.
pub const GUTTER_SLOTS: u8 = 2;
// the tray stops short of the faceplate's corner screws, and so do its clips
const TRAY_SIDE: f32 = 16.0;
// tray rim around the clips, base px
const TRAY_RIM: f32 = 1.0;

/// A gutter a module type has (module.toml `[[gutters]]`): where it opens and the
/// clips it takes.
#[derive(Clone, Debug, PartialEq)]
pub struct GutterDef {
    /// Line on the module as drawn without gutters (base px from its top). Opened,
    /// the gutter's strip goes in there and everything below moves down.
    pub y: f32,
    /// Slots of the clips that sit in it (one of `CLIP_SLOT_CHOICES`).
    pub slots: u8,
    /// Shown when choosing which gutters are open.
    pub name: String,
}

impl GutterDef {
    /// The one gutter of a module that doesn't list any: along its foot.
    pub fn foot(height: i32) -> Self {
        Self { y: height as f32, slots: GUTTER_SLOTS, name: "Along the foot".into() }
    }
}

// depth of a tray for clips of `slots` slots, lying across it
fn tray_t(slots: u8) -> f32 {
    CLIP_PAD * 2.0 + slots.max(1) as f32 * SLOT_PITCH + TRAY_RIM * 2.0
}

/// Height a gutter for clips of `slots` slots adds to its module when open (base px, whole grid steps).
pub fn gutter_h(slots: u8) -> i32 {
    ((tray_t(slots) + 6.0) / GRID as f32).ceil() as i32 * GRID
}

/// A module as its gutters need it: where it is and which gutters its type has.
#[derive(Clone, Copy)]
pub struct GutterHost<'a> {
    pub uid: u64,
    pub pos: [i32; 2],
    pub size: [i32; 2],
    /// This frame's drag offset, base px.
    pub shift: [f32; 2],
    pub defs: &'a [GutterDef],
}

/// A copied decor object (Ctrl+C), as it was.
#[derive(Clone, PartialEq, Debug)]
pub enum DecorCopy {
    Area(Area),
    Clip(Clip),
    Note(Note),
}

/// A cable sitting in a clip slot.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Held {
    pub slot: u8,
    pub cable: CableKey,
    /// Stop order along the cable (1, 2, ...); 0 = sorted by position.
    #[serde(default)]
    pub seq: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DecorRef {
    Area(usize),
    Clip(usize),
    Note(usize),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DecorTool {
    Area,
}

/// Decor in the catalog, dragged onto the canvas to place it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DecorItem {
    Clip(u8),
    /// Default-size area, resizable once placed.
    Area,
    /// Square sticky note, a quarter module wide.
    Note,
}

/// The catalog's decor items (in order).
pub const CATALOG_ITEMS: [DecorItem; 8] = [
    DecorItem::Clip(1),
    DecorItem::Clip(2),
    DecorItem::Clip(4),
    DecorItem::Clip(6),
    DecorItem::Clip(12),
    DecorItem::Clip(20),
    DecorItem::Area,
    DecorItem::Note,
];

impl DecorItem {
    pub fn name(&self) -> String {
        match *self {
            DecorItem::Clip(n) => format!("Clip {n}"),
            DecorItem::Area => "Area".into(),
            DecorItem::Note => "Note".into(),
        }
    }

    pub fn description(&self) -> String {
        match *self {
            DecorItem::Clip(n) => format!("Cable clip, {n} slot{}", if n == 1 { "" } else { "s" }),
            DecorItem::Area => "Labelled area (resizable)".into(),
            DecorItem::Note => "Sticky note (resizable)".into(),
        }
    }

    /// [w, h] in canvas base px (a clip lying horizontally unless `vertical`).
    pub fn size(&self, vertical: bool) -> [i32; 2] {
        match *self {
            DecorItem::Clip(n) => {
                let [w, h] = Clip { pos: [0, 0], slots: n, vertical, held: Vec::new(), ..Default::default() }.size();
                [w.round() as i32, h.round() as i32]
            }
            DecorItem::Area => [2 * (MODULE_W + GRID) + GRID, MODULE_H + 2 * GRID],
            DecorItem::Note => [MODULE_W / 4, MODULE_W / 4],
        }
    }
}

// ---- editing state ----

/// Which part of a decor object the pointer is on.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Part {
    /// Edges being resized: left, right, top, bottom.
    Resize([bool; 4]),
    Move,
    Label,
    Body,
}

pub enum DecorDrag {
    /// Drawing a new area from `start` (canvas base px).
    Create { tool: DecorTool, start: [f32; 2] },
    /// Moving an object; `grab` = pointer minus its top-left (base px).
    /// Areas carry the modules and decor inside them.
    Move {
        what: DecorRef,
        /// The clip moved, as it was (to put back if it can't land).
        was: Option<Clip>,
        grab: [f32; 2],
        orig: [i32; 2],
        carried: Vec<(ModuleId, [i32; 2])>,
        decor: Vec<(DecorRef, [i32; 2])>,
        /// Unplugged cables' plugs lying on it (index, start position).
        loose: Vec<(usize, [f32; 2])>,
        /// A clip turned with R while held.
        turned: bool,
    },
    /// `keep`: box (l, t, r, b) the edges can't move inside of, so contents fit.
    Resize { what: DecorRef, edges: [bool; 4], keep: Option<[i32; 4]> },
    /// A cable grabbed by its middle; `from` = (clip, seq) stop it came out of.
    Cable { key: CableKey, from: Option<(usize, u32)> },
    /// An item dragged from the catalog (clips: `vertical` = rotated).
    Place { item: DecorItem, vertical: bool },
}

/// Decor model plus its editing state (lives in `AppState::decor`).
pub struct DecorUi {
    pub model: Decor,
    pub sel: Option<DecorRef>,
    /// Extra selected objects besides `sel` (Shift/Ctrl-click, box select).
    pub multi: Vec<DecorRef>,
    pub tool: Option<DecorTool>,
    pub drag: Option<DecorDrag>,
    /// Context menu (right-click) for an object, at a screen position.
    pub menu: Option<(DecorRef, Pos2)>,
    /// Area label being edited: (area index, text, screen position).
    pub rename: Option<(usize, String, Pos2)>,
    /// Note being edited: (note index, screen position of the editor).
    pub note_edit: Option<(usize, Pos2)>,
    /// Model changed since it was last sent to the service.
    pub changed: bool,
    /// This frame: route of each clipped cable in screen px (jack, slots..., jack).
    pub routes: HashMap<CableId, Vec<crate::cable::routing::RoutePt>>,
    /// Last frame: each drawn cable's screen polyline (for grabbing).
    pub paths: Vec<(CableId, Vec<Pos2>)>,
    /// Clip slot (clip, slot) a grabbed cable would drop into.
    pub slot_target: Option<(usize, u8)>,
    /// Clipped cables picked up by one plug; stops stay under the old key until dropped.
    pub lifted: Vec<Lifted>,
    /// This frame: each lifted cable's route, keyed by its anchored jack.
    pub lift_routes: Vec<(JackId, Vec<crate::cable::routing::RoutePt>)>,
    /// This frame: loose cables to draw.
    pub loose_draw: Vec<LooseDraw>,
    /// Last frame: each loose plug's screen centre and grab radius.
    pub loose_hits: Vec<(usize, Pos2, f32)>,
}

/// A clipped cable whose plug is in hand.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Lifted {
    /// The cable's key before it was unplugged (its stops still use it).
    pub key: CableKey,
    /// The end that stays plugged in.
    pub anchor: JackId,
    /// The plug in hand is the cable's start (its output end).
    pub picked_start: bool,
    /// Where it lay loose and its colour; dropped off a jack it lies loose again.
    pub loose: Option<([f32; 2], usize)>,
}

impl Default for DecorUi {
    fn default() -> Self {
        Self {
            model: Decor::default(),
            sel: None,
            multi: Vec::new(),
            tool: None,
            drag: None,
            menu: None,
            rename: None,
            note_edit: None,
            changed: false,
            routes: HashMap::new(),
            paths: Vec::new(),
            slot_target: None,
            lifted: Vec::new(),
            lift_routes: Vec::new(),
            loose_draw: Vec::new(),
            loose_hits: Vec::new(),
        }
    }
}

impl DecorUi {
    /// Load from the service's JSON; empty if missing or bad.
    pub fn load(&mut self, json: &str, modules: &[GutterHost]) {
        self.model = if json.trim().is_empty() {
            Decor::default()
        } else {
            serde_json::from_str(json).unwrap_or_else(|e| {
                log::warn!("decor: ignoring unreadable JSON: {e}");
                Decor::default()
            })
        };
        self.refind_gutters(modules);
        // gutters of modules that are gone go too, and ones their module doesn't
        // have, and the clips in them
        let has = |uid: u64, g: u8| modules.iter().any(|m| m.uid == uid && (g as usize) < m.defs.len());
        let mut seen = Vec::new();
        self.model.clips.retain(|c| match (c.owner, c.mount) {
            (Some(uid), _) => {
                has(uid, c.gutter) && !seen.contains(&(uid, c.gutter)) && {
                    seen.push((uid, c.gutter));
                    true
                }
            }
            (None, Some(m)) => has(m.owner, m.gutter),
            (None, None) => true,
        });
        // a gutter holds clips, not cables (cables laid in one before clips did fall out)
        for c in self.model.clips.iter_mut().filter(|c| c.is_gutter()) {
            c.held.clear();
        }
        // modules with their open gutters
        let boxes: Vec<([i32; 2], [i32; 2])> =
            modules.iter().map(|m| (m.pos, [m.size[0], m.size[1] + self.open_extra(m.uid, m.defs)])).collect();
        self.sync_gutters(modules.iter().copied());
        // only sizes there's art for, and never onto a module
        for c in self.model.clips.iter_mut().filter(|c| !c.is_gutter()) {
            let mut fit = c.clone();
            fit.refit(clip_slots(c.slots));
            let r = fit.rect();
            if !boxes.iter().any(|(q, qs)| overlaps_sized(*q, *qs, [r[0], r[1]], [r[2], r[3]])) {
                *c = fit;
            }
        }
        self.sel = None;
        self.multi.clear();
        self.drag = None;
        self.menu = None;
        self.rename = None;
        self.note_edit = None;
        self.changed = false;
        self.lifted.clear();
        self.lift_routes.clear();
    }

    /// Gutters, and clips in them, saved with a line their module's gutter of that
    /// number no longer has: renumbered to the gutter on that line, if there is one.
    /// (A module.toml's gutters can be added, split or reordered between versions.)
    fn refind_gutters(&mut self, modules: &[GutterHost]) {
        let at = |uid: u64, g: u8, line: Option<i32>| -> u8 {
            let Some((line, m)) = line.zip(modules.iter().find(|m| m.uid == uid)) else { return g };
            let on = |d: &GutterDef| d.y.round() as i32 == line;
            if m.defs.get(g as usize).is_some_and(on) {
                return g;
            }
            m.defs.iter().position(on).map_or(g, |k| k as u8)
        };
        for c in self.model.clips.iter_mut() {
            if let Some(uid) = c.owner {
                c.gutter = at(uid, c.gutter, c.line);
            }
            if let Some(m) = c.mount.as_mut() {
                m.gutter = at(m.owner, m.gutter, m.line);
            }
        }
    }

    /// Index of module `uid`'s gutter number `g`, open or closed.
    pub fn gutter_of(&self, uid: u64, g: usize) -> Option<usize> {
        self.model.clips.iter().position(|c| c.owner == Some(uid) && c.gutter as usize == g)
    }

    /// Is module `uid`'s gutter number `g` open?
    pub fn gutter_open(&self, uid: u64, g: usize) -> bool {
        self.gutter_of(uid, g).is_some_and(|i| self.model.clips[i].open)
    }

    /// Height module `uid` grows by with its open gutters (of `defs`).
    pub fn open_extra(&self, uid: u64, defs: &[GutterDef]) -> i32 {
        defs.iter().enumerate().filter(|(g, _)| self.gutter_open(uid, *g)).map(|(_, d)| gutter_h(d.slots)).sum()
    }

    /// Where module `uid`'s open gutters go in: (line on the module as drawn without
    /// gutters, height added there), top down. Things on or below a line move down.
    pub fn gutter_shifts(&self, uid: u64, defs: &[GutterDef]) -> Vec<(f32, f32)> {
        let mut v: Vec<(f32, f32)> =
            defs.iter().enumerate().filter(|(g, _)| self.gutter_open(uid, *g)).map(|(_, d)| (d.y, gutter_h(d.slots) as f32)).collect();
        v.sort_by(|a, b| a.0.total_cmp(&b.0));
        v
    }

    /// Open or close module `uid`'s gutter number `g`. Closing keeps its clips and their cables.
    /// It's put in place by the next `sync_gutters`.
    pub fn set_gutter_open(&mut self, uid: u64, g: usize, open: bool) {
        match self.gutter_of(uid, g) {
            Some(i) if self.model.clips[i].open == open => return,
            Some(i) => {
                let c = &mut self.model.clips[i];
                c.open = open;
                c.hidden = !open;
            }
            // a gutter only gets stored once it has been opened
            None if !open => return,
            None => self.model.clips.push(Clip { owner: Some(uid), gutter: g as u8, slots: 0, ..Default::default() }),
        }
        let ours = |c: &Clip| c.owner == Some(uid) || c.mount.is_some_and(|m| m.owner == uid);
        if self.slot_target.is_some_and(|(ci, _)| self.model.clips.get(ci).is_some_and(ours)) {
            self.slot_target = None;
        }
        self.changed = true;
    }

    /// Put every gutter in its module this frame, and the clips in them. Gutters whose
    /// module isn't listed, or that it doesn't have, are hidden with their clips.
    pub fn sync_gutters<'a>(&mut self, modules: impl IntoIterator<Item = GutterHost<'a>>) {
        let modules: HashMap<u64, GutterHost> = modules.into_iter().map(|m| (m.uid, m)).collect();
        let shifts: HashMap<u64, Vec<(f32, f32)>> = modules.values().map(|m| (m.uid, self.gutter_shifts(m.uid, m.defs))).collect();
        for c in self.model.clips.iter_mut() {
            let Some(uid) = c.owner else { continue };
            match modules.get(&uid).and_then(|m| Some((m, m.defs.get(c.gutter as usize)?))) {
                Some((m, d)) => {
                    // its line moves down by the open gutters above it
                    let above: f32 = shifts[&uid].iter().filter(|(y, _)| *y < d.y).map(|(_, h)| h).sum();
                    c.fit_gutter(m.pos[0], m.size[0], m.pos[1] + (d.y + above).round() as i32, d.slots);
                    c.line = Some(d.y.round() as i32);
                    c.shift = m.shift;
                    c.hidden = !c.open;
                }
                None => c.hidden = true,
            }
        }
        // then their clips
        let trays: HashMap<(u64, u8), Clip> =
            self.model.clips.iter().filter(|c| c.is_gutter()).map(|c| ((c.owner.unwrap_or(0), c.gutter), c.clone())).collect();
        for c in self.model.clips.iter_mut() {
            let Some(m) = c.mount.as_mut() else { continue };
            match trays.get(&(m.owner, m.gutter)) {
                Some(t) => {
                    m.line = t.line;
                    let x = m.x;
                    c.seat(t, x);
                    c.hidden = t.hidden;
                }
                None => c.hidden = true,
            }
        }
    }

    /// The open gutter (clip index) whose tray `p` (canvas base px) is over, if any.
    pub fn gutter_at(&self, p: [f32; 2]) -> Option<usize> {
        self.model.clips.iter().position(|c| {
            let [w, h] = c.size();
            let (x, y) = (c.pos[0] as f32 + c.shift[0], c.pos[1] as f32 + c.shift[1]);
            c.is_gutter() && !c.hidden && p[0] >= x && p[0] < x + w && p[1] >= y - 4.0 && p[1] < y + h + 4.0
        })
    }

    /// Put clip `i` in gutter `g` (a clip index), its left edge near `x` (canvas base
    /// px), or take it out of any gutter with `None` (it stays where it is).
    pub fn mount_clip(&mut self, i: usize, g: Option<usize>, x: f32) {
        let tray = g.and_then(|g| self.model.clips.get(g)).filter(|t| t.is_gutter()).cloned();
        let Some(c) = self.model.clips.get_mut(i).filter(|c| !c.is_gutter()) else { return };
        match tray {
            Some(t) => {
                let x = t.clip_x(x);
                c.mount = Some(Mount { owner: t.owner.unwrap_or(0), gutter: t.gutter, x, line: t.line });
                c.seat(&t, x);
                c.hidden = false;
            }
            None => {
                // where it was drawn, drag offset and all
                c.pos = [c.pos[0] + c.shift[0].round() as i32, c.pos[1] + c.shift[1].round() as i32];
                c.mount = None;
                c.shift = [0.0; 2];
            }
        }
    }

    /// Does a clip in gutter `g` at `x` (both as in `Mount`) overlap another of its clips,
    /// other than clip `skip`?
    pub fn mount_taken(&self, owner: u64, g: u8, x: i32, skip: usize) -> bool {
        self.model.clips.iter().enumerate().any(|(i, c)| {
            i != skip && c.mount.is_some_and(|m| m.owner == owner && m.gutter == g && (m.x - x).abs() < CLIP_T.ceil() as i32)
        })
    }

    /// This frame's route of the lifted cable anchored at `anchor`.
    pub fn lift_route(&self, anchor: JackId) -> Option<&[crate::cable::routing::RoutePt]> {
        self.lift_routes.iter().find(|r| r.0 == anchor).map(|r| r.1.as_slice())
    }

    /// Move cable `from`'s stops to `to`, or drop them if None. True if any changed.
    pub fn rekey(&mut self, from: CableKey, to: Option<CableKey>) -> bool {
        let mut hit = false;
        for c in &mut self.model.clips {
            let before = c.held.len();
            match to {
                Some(k) => c.held.iter_mut().filter(|h| h.cable == from).for_each(|h| {
                    h.cable = k;
                    hit = true;
                }),
                None => c.held.retain(|h| h.cable != from),
            }
            hit |= c.held.len() != before;
        }
        hit
    }

    /// Is jack `addr` holding a loose cable's plugged end?
    pub fn loose_anchor(&self, addr: JackAddr) -> bool {
        self.model.loose.iter().any(|l| l.anchor == addr)
    }

    /// Does cable `key` sit in any clip?
    pub fn is_clipped(&self, key: CableKey) -> bool {
        self.model.clips.iter().any(|c| c.held.iter().any(|h| h.cable == key))
    }

    pub fn to_json(&self) -> String {
        // a gutter's place, and its clips', comes from its module: moving the module
        // doesn't change the decor
        if self.model.clips.iter().any(|c| c.is_gutter() || c.mount.is_some()) {
            let mut m = self.model.clone();
            for c in m.clips.iter_mut().filter(|c| c.is_gutter() || c.mount.is_some()) {
                c.pos = [0, 0];
            }
            return serde_json::to_string(&m).unwrap_or_default();
        }
        serde_json::to_string(&self.model).unwrap_or_default()
    }

    pub fn delete(&mut self, what: DecorRef) {
        match what {
            DecorRef::Area(i) if i < self.model.areas.len() => drop(self.model.areas.remove(i)),
            DecorRef::Clip(i) if i < self.model.clips.len() => drop(self.model.clips.remove(i)),
            DecorRef::Note(i) if i < self.model.notes.len() => drop(self.model.notes.remove(i)),
            _ => return,
        }
        self.sel = None;
        self.multi.clear();
        self.note_edit = None;
        self.menu = None;
        self.changed = true;
    }

    /// Is `r` selected (the main selection or one of several)?
    pub fn is_selected(&self, r: DecorRef) -> bool {
        self.sel == Some(r) || self.multi.contains(&r)
    }

    /// Everything selected.
    pub fn selection(&self) -> Vec<DecorRef> {
        let mut v: Vec<DecorRef> = self.sel.into_iter().collect();
        for r in &self.multi {
            if !v.contains(r) {
                v.push(*r);
            }
        }
        v
    }

    pub fn clear_selection(&mut self) {
        self.sel = None;
        self.multi.clear();
    }

    /// Select only `r`.
    pub fn select_only(&mut self, r: DecorRef) {
        self.sel = Some(r);
        self.multi.clear();
    }

    /// Shift/Ctrl-click: add `r` to the selection, or take it out.
    pub fn toggle_selected(&mut self, r: DecorRef) {
        if self.sel == Some(r) {
            self.sel = if self.multi.is_empty() { None } else { Some(self.multi.remove(0)) };
        } else if let Some(k) = self.multi.iter().position(|x| *x == r) {
            self.multi.remove(k);
        } else if self.sel.is_none() {
            self.sel = Some(r);
        } else {
            self.multi.push(r);
        }
    }

    /// Copies of the selected objects (clips come empty).
    pub fn copy_selection(&self) -> Vec<DecorCopy> {
        let m = &self.model;
        self.selection()
            .into_iter()
            .filter_map(|r| match r {
                DecorRef::Area(i) => m.areas.get(i).cloned().map(DecorCopy::Area),
                DecorRef::Clip(i) => m.clips.get(i).filter(|c| !c.is_gutter()).cloned().map(|mut c| {
                    // a copy of a clip in a gutter comes loose
                    c.held.clear();
                    c.mount = None;
                    c.shift = [0.0; 2];
                    DecorCopy::Clip(c)
                }),
                DecorRef::Note(i) => m.notes.get(i).cloned().map(DecorCopy::Note),
            })
            .collect()
    }

    /// Paste with the group's top-left at `at`, nudged right off taken corners and off `modules`.
    pub fn paste(&mut self, items: &[DecorCopy], at: Option<[i32; 2]>, modules: &[([i32; 2], [i32; 2])]) {
        let pos = |c: &DecorCopy| match c {
            DecorCopy::Area(a) => [a.rect[0], a.rect[1]],
            DecorCopy::Clip(c) => c.pos,
            DecorCopy::Note(n) => [n.rect[0], n.rect[1]],
        };
        let Some(min) = items.iter().map(pos).reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1])]) else { return };
        let base = at.unwrap_or([min[0] + 2 * GRID, min[1] + 2 * GRID]);
        let mut d = [base[0] - min[0], base[1] - min[1]];
        let taken: Vec<[i32; 2]> = self.all_refs().into_iter().filter_map(|r| self.rect_of(r)).map(|r| [r[0], r[1]]).collect();
        let on_module = |d: [i32; 2]| {
            items.iter().any(|it| match it {
                DecorCopy::Clip(c) => {
                    let r = c.rect();
                    modules.iter().any(|(q, qs)| overlaps_sized(*q, *qs, [r[0] + d[0], r[1] + d[1]], [r[2], r[3]]))
                }
                _ => false,
            })
        };
        for _ in 0..400 {
            if !items.iter().map(pos).any(|p| taken.contains(&[p[0] + d[0], p[1] + d[1]])) && !on_module(d) {
                break;
            }
            d[0] += GRID;
        }
        self.clear_selection();
        for it in items {
            let r = match it.clone() {
                DecorCopy::Area(a) => {
                    self.model.areas.push(a);
                    DecorRef::Area(self.model.areas.len() - 1)
                }
                DecorCopy::Clip(c) => {
                    self.model.clips.push(c);
                    DecorRef::Clip(self.model.clips.len() - 1)
                }
                DecorCopy::Note(n) => {
                    self.model.notes.push(n);
                    DecorRef::Note(self.model.notes.len() - 1)
                }
            };
            let p = pos(it);
            self.set_pos(r, [p[0] + d[0], p[1] + d[1]]);
            self.toggle_selected(r);
        }
        self.changed = true;
    }

    /// Indices of the clips placed on the canvas (not gutters or clips in them).
    pub fn free_clips(&self) -> impl Iterator<Item = usize> + '_ {
        self.model.clips.iter().enumerate().filter(|(_, c)| !c.is_gutter() && c.mount.is_none()).map(|(i, _)| i)
    }

    pub fn all_refs(&self) -> Vec<DecorRef> {
        (0..self.model.areas.len())
            .map(DecorRef::Area)
            .chain(self.free_clips().map(DecorRef::Clip))
            .chain((0..self.model.notes.len()).map(DecorRef::Note))
            .collect()
    }

    /// Delete several objects, highest index first so indices stay valid.
    pub fn delete_many(&mut self, mut refs: Vec<DecorRef>) {
        let idx = |r: &DecorRef| match *r {
            DecorRef::Area(i) | DecorRef::Clip(i) | DecorRef::Note(i) => i,
        };
        refs.sort_by_key(|r| std::cmp::Reverse(idx(r)));
        refs.dedup();
        for r in refs {
            self.delete(r);
        }
    }

    /// Move an object's top-left to `at` (canvas base px).
    pub fn set_pos(&mut self, what: DecorRef, at: [i32; 2]) {
        match what {
            DecorRef::Area(i) => {
                if let Some(a) = self.model.areas.get_mut(i) {
                    a.rect[0] = at[0];
                    a.rect[1] = at[1];
                }
            }
            DecorRef::Clip(i) => {
                if let Some(c) = self.model.clips.get_mut(i) {
                    c.pos = at;
                }
            }
            DecorRef::Note(i) => {
                if let Some(n) = self.model.notes.get_mut(i) {
                    n.rect[0] = at[0];
                    n.rect[1] = at[1];
                }
            }
        }
    }

    /// Decor inside area `what` with positions: areas wholly inside, the rest by centre.
    pub fn inside(&self, what: DecorRef) -> Vec<(DecorRef, [i32; 2])> {
        if matches!(what, DecorRef::Clip(_) | DecorRef::Note(_)) {
            return Vec::new();
        }
        let Some(r) = self.rect_of(what) else { return Vec::new() };
        let centre_in = |o: [i32; 4]| {
            let c = [o[0] + o[2] / 2, o[1] + o[3] / 2];
            c[0] >= r[0] && c[0] < r[0] + r[2] && c[1] >= r[1] && c[1] < r[1] + r[3]
        };
        let within = |o: [i32; 4]| o[0] >= r[0] && o[1] >= r[1] && o[0] + o[2] <= r[0] + r[2] && o[1] + o[3] <= r[1] + r[3];
        let refs = (0..self.model.areas.len())
            .map(DecorRef::Area)
            .chain(self.free_clips().map(DecorRef::Clip))
            .chain((0..self.model.notes.len()).map(DecorRef::Note));
        refs.filter(|w| *w != what).filter_map(|w| {
            let o = self.rect_of(w)?;
            let inside = if matches!(w, DecorRef::Area(_)) { within(o) } else { centre_in(o) };
            inside.then_some((w, [o[0], o[1]]))
        })
        .collect()
    }

    /// Every clip placed on the canvas as (pos, size), to keep modules off them.
    /// Gutters and their clips aren't included: they count as part of their module.
    pub fn clip_boxes(&self) -> Vec<([i32; 2], [i32; 2])> {
        self.free_clips().filter_map(|i| self.rect_of(DecorRef::Clip(i))).map(|r| ([r[0], r[1]], [r[2], r[3]])).collect()
    }

    /// Canvas rect [x, y, w, h] of an object.
    pub fn rect_of(&self, what: DecorRef) -> Option<[i32; 4]> {
        match what {
            DecorRef::Area(i) => self.model.areas.get(i).map(|a| a.rect),
            DecorRef::Clip(i) => self.model.clips.get(i).map(Clip::rect),
            DecorRef::Note(i) => self.model.notes.get(i).map(|n| n.rect),
        }
    }
}

// ---- clip geometry ----

impl Clip {
    pub fn length(&self) -> f32 {
        if self.is_gutter() {
            return self.run;
        }
        CLIP_PAD * 2.0 + self.slots as f32 * SLOT_PITCH
    }

    /// [w, h] in base px.
    pub fn size(&self) -> [f32; 2] {
        if self.is_gutter() {
            [self.run, tray_t(self.slots)]
        } else if self.vertical {
            [CLIP_T, self.length()]
        } else {
            [self.length(), CLIP_T]
        }
    }

    /// A module's gutter, as opposed to a clip.
    pub fn is_gutter(&self) -> bool {
        self.owner.is_some()
    }

    /// Put a gutter in its strip: the module's `x` and `width`, the strip's top `y`.
    pub fn fit_gutter(&mut self, x: i32, width: i32, y: i32, slots: u8) {
        self.slots = slots.max(1);
        self.held.clear();
        self.vertical = false;
        self.run = width as f32;
        // the tray in the middle of the strip
        let n = self.slots;
        let drop = ((gutter_h(n) as f32 - tray_t(n)) * 0.5).floor() as i32;
        self.pos = [x, y + drop];
    }

    /// Where a clip's left edge can go in gutter `self`, nearest `x` (canvas base px):
    /// as in `Mount`, from the module's left.
    pub fn clip_x(&self, x: f32) -> i32 {
        let lo = TRAY_SIDE + TRAY_RIM;
        let hi = (self.run - TRAY_SIDE - TRAY_RIM - CLIP_T).max(lo);
        (x - self.pos[0] as f32).round().clamp(lo, hi) as i32
    }

    // sit in gutter `t` with its left edge `x` in from the module's: across the tray,
    // as many slots as it has, cables running along it
    fn seat(&mut self, t: &Clip, x: i32) {
        self.vertical = true;
        if self.slots != t.slots {
            self.refit(t.slots);
        }
        self.pos = [t.pos[0] + x, t.pos[1] + TRAY_RIM as i32];
        self.shift = t.shift;
    }

    /// Half the width of a slot's groove (base px).
    pub fn slot_half(&self) -> f32 {
        SLOT_GAP * 0.5
    }

    /// Screen rect of the clip.
    pub fn screen_rect(&self, origin: Pos2, scale: f32) -> Rect {
        let [w, h] = self.size();
        Rect::from_min_size(to_screen(self.local(0.0, 0.0), origin, scale), egui::vec2(w, h) * scale)
    }

    /// Screen px from `p` to slot `i`'s centre.
    pub fn slot_dist(&self, i: u8, p: Pos2, origin: Pos2, scale: f32) -> f32 {
        to_screen(self.slot_point(i), origin, scale).distance(p)
    }

    // base px point `u` along the bar and `v` across it (0..CLIP_T)
    fn local(&self, u: f32, v: f32) -> [f32; 2] {
        let (x, y) = (self.pos[0] as f32 + self.shift[0], self.pos[1] as f32 + self.shift[1]);
        if self.vertical {
            [x + v, y + u]
        } else {
            [x + u, y + v]
        }
    }

    /// Centre of slot `i`'s channel (base px).
    pub fn slot_point(&self, i: u8) -> [f32; 2] {
        self.local(slot_u(i), CLIP_T * 0.5)
    }

    /// Half the straight run through a slot (base px): bar width plus a bit of clearance.
    pub fn channel_half(&self) -> f32 {
        CLIP_T * 0.5 + 3.0
    }

    /// Base px from slot `i` to each bar end: [towards `bar`, towards `-bar`] (see `RoutePt`).
    pub fn bar_ends(&self, i: u8) -> [f32; 2] {
        let (u, l) = (slot_u(i), self.length());
        if self.vertical { [l - u, u] } else { [u, l - u] }
    }

    /// Direction a cable runs through the slots (across the bar).
    pub fn pass_dir(&self) -> egui::Vec2 {
        if self.vertical { egui::vec2(1.0, 0.0) } else { egui::vec2(0.0, 1.0) }
    }

    pub fn slot_free(&self, i: u8) -> bool {
        !self.is_gutter() && i < self.slots && !self.held.iter().any(|h| h.slot == i)
    }

    /// Turn between horizontal and vertical around its centre.
    pub fn rotate(&mut self) {
        let [w0, h0] = self.size();
        self.vertical = !self.vertical;
        let [w1, h1] = self.size();
        // shift by half the size change, truncated so rotating back is exact
        self.pos[0] += ((w0 - w1) * 0.5).trunc() as i32;
        self.pos[1] += ((h0 - h1) * 0.5).trunc() as i32;
    }

    // cables in removed slots move to free ones, or drop
    fn refit(&mut self, n: u8) {
        self.slots = n.max(1);
        let n = self.slots;
        let mut free: Vec<u8> = (0..n).rev().filter(|i| !self.held.iter().any(|h| h.slot == *i)).collect();
        for h in &mut self.held {
            if h.slot >= n {
                if let Some(f) = free.pop() {
                    h.slot = f;
                }
            }
        }
        self.held.retain(|h| h.slot < n);
    }

    /// Canvas rect [x, y, w, h].
    pub fn rect(&self) -> [i32; 4] {
        let [w, h] = self.size();
        [self.pos[0], self.pos[1], w.round() as i32, h.round() as i32]
    }

    /// Change the slot count, dropping cables in slots that no longer exist.
    pub fn set_slots(&mut self, n: u8) {
        self.slots = n.max(1);
        let n = self.slots;
        self.held.retain(|h| h.slot < n);
    }
}

/// The next of CLIP_SLOT_CHOICES up from `n`, the biggest past it.
pub fn clip_slots(n: u8) -> u8 {
    CLIP_SLOT_CHOICES.iter().copied().find(|c| *c >= n).unwrap_or(CLIP_SLOT_CHOICES[CLIP_SLOT_CHOICES.len() - 1])
}

// ---- rect helpers ----

/// Minimum [w, h] of an area.
pub fn min_size(_tool: DecorTool) -> [i32; 2] {
    [GRID * 4, GRID * 2]
}

/// Snap a value to the grid.
pub fn snap1(v: f32) -> i32 {
    (v / GRID as f32).round() as i32 * GRID
}

/// Rectangle from two drag corners (base px), snapped, at least `min`.
pub fn rect_from_drag(a: [f32; 2], b: [f32; 2], min: [i32; 2]) -> [i32; 4] {
    let (x0, x1) = (snap1(a[0].min(b[0])), snap1(a[0].max(b[0])));
    let (y0, y1) = (snap1(a[1].min(b[1])), snap1(a[1].max(b[1])));
    [x0, y0, (x1 - x0).max(min[0]), (y1 - y0).max(min[1])]
}

/// Hold the moved edges of `r` back so the box `keep` (left, top, right,
/// bottom) stays inside it.
pub fn keep_inside(r: [i32; 4], edges: [bool; 4], keep: [i32; 4]) -> [i32; 4] {
    let (mut l, mut t, mut rr, mut b) = (r[0], r[1], r[0] + r[2], r[1] + r[3]);
    if edges[0] {
        l = l.min(keep[0]);
    }
    if edges[1] {
        rr = rr.max(keep[2]);
    }
    if edges[2] {
        t = t.min(keep[1]);
    }
    if edges[3] {
        b = b.max(keep[3]);
    }
    [l, t, rr - l, b - t]
}

/// Like `resize_rect` but unsnapped, for notes.
pub fn resize_rect_free(r: [i32; 4], edges: [bool; 4], p: [f32; 2], min: [i32; 2]) -> [i32; 4] {
    let (mut l, mut t, mut rr, mut b) = (r[0], r[1], r[0] + r[2], r[1] + r[3]);
    let (px, py) = (p[0].round() as i32, p[1].round() as i32);
    if edges[0] {
        l = px.min(rr - min[0]);
    }
    if edges[1] {
        rr = px.max(l + min[0]);
    }
    if edges[2] {
        t = py.min(b - min[1]);
    }
    if edges[3] {
        b = py.max(t + min[1]);
    }
    [l, t, rr - l, b - t]
}

/// Resize `r` by moving the chosen edges to the pointer `p` (base px).
pub fn resize_rect(r: [i32; 4], edges: [bool; 4], p: [f32; 2], min: [i32; 2]) -> [i32; 4] {
    let (mut l, mut t, mut rr, mut b) = (r[0], r[1], r[0] + r[2], r[1] + r[3]);
    if edges[0] {
        l = snap1(p[0]).min(rr - min[0]);
    }
    if edges[1] {
        rr = snap1(p[0]).max(l + min[0]);
    }
    if edges[2] {
        t = snap1(p[1]).min(b - min[1]);
    }
    if edges[3] {
        b = snap1(p[1]).max(t + min[1]);
    }
    [l, t, rr - l, b - t]
}

// ---- screen geometry and hit testing ----

pub fn screen_rect(r: [i32; 4], origin: Pos2, scale: f32) -> Rect {
    Rect::from_min_size(
        origin + egui::vec2(r[0] as f32, r[1] as f32) * scale,
        egui::vec2(r[2] as f32, r[3] as f32) * scale,
    )
}

pub fn to_screen(p: [f32; 2], origin: Pos2, scale: f32) -> Pos2 {
    origin + egui::vec2(p[0], p[1]) * scale
}

// edges of `r` within `m` screen px of `p`: left, right, top, bottom
fn near_edges(r: Rect, p: Pos2, m: f32) -> [bool; 4] {
    if !r.expand(m).contains(p) {
        return [false; 4];
    }
    [(p.x - r.min.x).abs() <= m, (p.x - r.max.x).abs() <= m, (p.y - r.min.y).abs() <= m, (p.y - r.max.y).abs() <= m]
}

/// Topmost decor part at screen point `p`; area bodies under a module don't count.
pub fn hit(ui: &DecorUi, p: Pos2, origin: Pos2, scale: f32, over_module: bool) -> Option<(DecorRef, Part)> {
    // notes lie on top of everything: right / bottom edges resize them
    for (i, n) in ui.model.notes.iter().enumerate().rev() {
        let r = screen_rect(n.rect, origin, scale);
        let e = near_edges(r, p, 4.0);
        if e[1] || e[3] {
            return Some((DecorRef::Note(i), Part::Resize([false, e[1], false, e[3]])));
        }
        if r.contains(p) {
            return Some((DecorRef::Note(i), Part::Move));
        }
    }
    // gutters go with their module, they aren't picked up on their own; their clips are
    for (i, c) in ui.model.clips.iter().enumerate().rev().filter(|(_, c)| !c.is_gutter() && !c.hidden) {
        if c.screen_rect(origin, scale).expand(2.0).contains(p) {
            return Some((DecorRef::Clip(i), Part::Move));
        }
    }
    if over_module {
        return None;
    }
    let m = 6.0;
    for (i, a) in ui.model.areas.iter().enumerate().rev() {
        let r = screen_rect(a.rect, origin, scale);
        let e = near_edges(r, p, m);
        if e.iter().any(|x| *x) {
            return Some((DecorRef::Area(i), Part::Resize(e)));
        }
        if r.contains(p) {
            let header = Rect::from_min_max(r.min, egui::pos2(r.max.x, r.min.y + AREA_HEADER * scale));
            if header.contains(p) {
                let label = label_rect(a, r, scale);
                return Some((DecorRef::Area(i), if label.contains(p) { Part::Label } else { Part::Move }));
            }
            return Some((DecorRef::Area(i), Part::Body));
        }
    }
    None
}

fn label_font(scale: f32) -> egui::FontId {
    egui::FontId::monospace((AREA_HEADER * 0.62 * scale).clamp(8.0, 26.0))
}

fn label_text(a: &Area) -> &str {
    if a.label.is_empty() { "AREA" } else { &a.label }
}

// clicking the label renames the area
fn label_rect(a: &Area, r: Rect, scale: f32) -> Rect {
    let font = label_font(scale);
    let w = label_text(a).chars().count() as f32 * font.size * 0.62 + 8.0;
    Rect::from_min_size(r.min, egui::vec2(w.max(30.0).min(r.width()), AREA_HEADER * scale))
}

fn dist_sq_to_segment(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let t = if ab.length_sq() > 0.0 { ((p - a).dot(ab) / ab.length_sq()).clamp(0.0, 1.0) } else { 0.0 };
    (a + ab * t - p).length_sq()
}

/// Cable whose drawn middle (away from its plugs) passes within `radius` px of `p`.
pub fn cable_at(paths: &[(CableId, Vec<Pos2>)], p: Pos2, radius: f32, end_clear: f32) -> Option<CableId> {
    let hits: Vec<(CableId, f32)> = paths
        .iter()
        .filter(|(_, pts)| pts.len() >= 2)
        .filter(|(_, pts)| pts[0].distance(p) > end_clear && pts[pts.len() - 1].distance(p) > end_clear)
        .filter_map(|(id, pts)| {
            let d = pts.windows(2).map(|w| dist_sq_to_segment(p, w[0], w[1])).fold(f32::MAX, f32::min);
            (d <= radius * radius).then_some((*id, d))
        })
        .collect();
    // on a crossing pick the one drawn on top (paths are in draw order), else the nearest
    let inner = (radius * 0.5) * (radius * 0.5);
    hits.iter()
        .rev()
        .find(|(_, d)| *d <= inner)
        .or_else(|| hits.iter().min_by(|a, b| a.1.total_cmp(&b.1)))
        .map(|(id, _)| *id)
}

/// Order a cable's clip stops by `seq`, then by distance along start->end.
pub fn order_points<T>(start: Pos2, end: Pos2, pts: &mut [T], key: impl Fn(&T) -> (u32, Pos2)) {
    let dir = end - start;
    pts.sort_by(|a, b| {
        let (sa, pa) = key(a);
        let (sb, pb) = key(b);
        sa.cmp(&sb).then((pa - start).dot(dir).total_cmp(&(pb - start).dot(dir)))
    });
}

/// Index among `stops` (between ends `a` and `b`) where `p` adds the least length.
pub fn best_insert(a: Pos2, b: Pos2, stops: &[Pos2], p: Pos2) -> usize {
    let mut chain = Vec::with_capacity(stops.len() + 2);
    chain.push(a);
    chain.extend_from_slice(stops);
    chain.push(b);
    let cost = |i: usize| chain[i].distance(p) + p.distance(chain[i + 1]) - chain[i].distance(chain[i + 1]);
    (0..=stops.len()).min_by(|&i, &j| cost(i).total_cmp(&cost(j))).unwrap_or(0)
}

// ---- drawing ----

const AMBER: Color32 = Color32::from_rgb(240, 170, 90);

fn with_alpha(c: Color32, a: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a)
}

pub fn draw_area(p: &egui::Painter, a: &Area, r: Rect, scale: f32, selected: bool) {
    let col = AREA_COLORS[a.color % AREA_COLORS.len()];
    art::draw9(p, AREA_ART[a.color % AREA_ART.len()], r, scale, [5.0, AREA_HEADER + 1.0, 5.0, 5.0], Color32::WHITE);
    let header = Rect::from_min_max(r.min, egui::pos2(r.max.x, r.min.y + AREA_HEADER * scale));
    p.text(
        header.left_center() + egui::vec2(4.0 * scale.min(2.0), 0.0),
        egui::Align2::LEFT_CENTER,
        label_text(a).to_uppercase(),
        label_font(scale),
        with_alpha(col.gamma_multiply(1.25), 235),
    );
    if selected {
        draw_selected(p, r);
    }
}

pub fn draw_selected(p: &egui::Painter, r: Rect) {
    // the art's box is the object plus 2 px each side
    art::draw9(p, "decor/selected-outline", r.expand(2.0), 1.0, [5.0; 4], Color32::WHITE);
}

/// Text colour that reads on a note of colour `bg`.
pub fn note_text_color(bg: Color32) -> Color32 {
    let l = 0.299 * bg.r() as f32 + 0.587 * bg.g() as f32 + 0.114 * bg.b() as f32;
    if l > 140.0 { Color32::from_rgb(34, 34, 36) } else { Color32::from_rgb(236, 236, 232) }
}

/// A sticky note: the note art in its colour, wrapped and clipped text.
pub fn draw_note(p: &egui::Painter, n: &Note, r: Rect, scale: f32, selected: bool) {
    let rgb = |c: [u8; 3]| Color32::from_rgb(c[0], c[1], c[2]);
    let (name, tint, bg) = match NOTE_COLORS.iter().position(|c| *c == n.color) {
        Some(k) => (NOTE_ART[k], Color32::WHITE, rgb(n.color)),
        None => (NOTE_ART[NOTE_PLAIN], rgb(n.color), crate::ui::panel::tinted(rgb(NOTE_COLORS[NOTE_PLAIN]), rgb(n.color))),
    };
    art::draw9(p, name, r, scale.min(2.0), [2.0, 2.0, 8.0, 8.0], tint);
    if !n.text.is_empty() {
        let pad = (3.0 * scale).max(1.0);
        let inner = r.shrink(pad);
        let font = egui::FontId::new((n.text_size * scale).max(1.0), note_font_family(&n.font));
        let col = note_text_color(bg);
        let mut job = egui::text::LayoutJob::simple(n.text.clone(), font, col, inner.width().max(1.0));
        job.halign = match n.align {
            1 => egui::Align::Center,
            2 => egui::Align::RIGHT,
            _ => egui::Align::LEFT,
        };
        job.justify = n.align == 3;
        let galley = p.layout_job(job);
        let g = galley.rect;
        let x = match n.align {
            1 => inner.center().x - g.center().x,
            2 => inner.right() - g.right(),
            _ => inner.left() - g.left(),
        };
        let y = match n.valign {
            1 => inner.center().y - g.center().y,
            2 => inner.bottom() - g.bottom(),
            _ => inner.top() - g.top(),
        };
        p.with_clip_rect(inner.intersect(p.clip_rect())).galley(egui::pos2(x, y), galley, col);
    }
    if selected {
        draw_selected(p, r);
        // resize grip: two short diagonal lines at the bottom-right corner
        let br = r.right_bottom() - egui::vec2(2.0, 2.0);
        let st = Stroke::new(1.2_f32, AMBER);
        for k in [4.0, 8.0] {
            p.line_segment([br + egui::vec2(-k, 0.0), br + egui::vec2(0.0, -k)], st);
        }
    }
}

// slot centre along the bar, base px
fn slot_u(i: u8) -> f32 {
    CLIP_PAD + SLOT_PITCH * (i as f32 + 0.5)
}

/// Clip body seen from above, drawn under the cables.
pub fn draw_clip_body(p: &egui::Painter, c: &Clip, origin: Pos2, scale: f32) {
    draw_clip_art(p, c, origin, scale, false);
}

/// Clip teeth seen from above, drawn over the cables so the clip looks like it holds them.
pub fn draw_clip_teeth(p: &egui::Painter, c: &Clip, origin: Pos2, scale: f32) {
    draw_clip_art(p, c, origin, scale, true);
}

// the body, or with `teeth` just the teeth
fn draw_clip_art(p: &egui::Painter, c: &Clip, origin: Pos2, scale: f32, teeth: bool) {
    if c.is_gutter() {
        return draw_gutter_art(p, c, origin, scale, teeth);
    }
    // odd sizes draw as the next size up
    let name = format!("clip/{}-slot{}", clip_slots(c.slots), if teeth { "-teeth" } else { "" });
    let at = to_screen(c.local(0.0, 0.0), origin, scale);
    // the art is horizontal; vertical clips are mirrored and turned
    let (angle, flip) = if c.vertical { (-std::f32::consts::FRAC_PI_2, true) } else { (0.0, false) };
    art::draw_rotated(p, &name, egui::Vec2::ZERO, at, scale, angle, flip, Color32::WHITE);
}

// a gutter is a tray its clips sit in, with a groove along it level with each of
// their slots, so cables between clips run along a groove
fn draw_gutter_art(p: &egui::Painter, c: &Clip, origin: Pos2, scale: f32, teeth: bool) {
    if teeth {
        return;
    }
    let rect = |u: f32, v: f32, w: f32, h: f32| Rect::from_two_pos(to_screen(c.local(u, v), origin, scale), to_screen(c.local(u + w, v + h), origin, scale));
    let (l, t) = (c.run - 2.0 * TRAY_SIDE, tray_t(c.slots));
    let x0 = TRAY_SIDE;
    p.rect_filled(rect(x0, 0.0, l, t), 3.0 * scale, Color32::from_rgb(20, 20, 23));
    p.rect_filled(rect(x0 + 0.8, 0.8, l - 1.6, t - 1.6), 3.0 * scale, Color32::from_rgb(58, 60, 65));
    for i in 0..c.slots {
        let v = TRAY_RIM + slot_u(i) - SLOT_GAP * 0.5;
        p.rect_filled(rect(x0 + 1.5, v, l - 3.0, SLOT_GAP), 2.0 * scale, Color32::from_rgb(24, 24, 27));
        p.rect_filled(rect(x0 + 1.5, v + 2.2, l - 3.0, SLOT_GAP - 4.4), 0.0, Color32::from_rgb(31, 31, 35));
    }
    p.rect_stroke(rect(x0 + 0.5, 0.5, l - 1.0, t - 1.0), 2.5 * scale, Stroke::new(scale, Color32::from_rgb(16, 16, 18)), egui::StrokeKind::Middle);
}

/// Clip parts drawn over the cables: drop highlight and selection.
pub fn draw_clip(p: &egui::Painter, c: &Clip, origin: Pos2, scale: f32, selected: bool, highlight: Option<u8>) {
    let at = |u: f32, v: f32| to_screen(c.local(u, v), origin, scale);
    let rect = |u0: f32, v0: f32, u1: f32, v1: f32| Rect::from_two_pos(at(u0, v0), at(u1, v1));
    let hg = SLOT_GAP * 0.5;
    if c.is_gutter() {
        return;
    }
    if let Some(i) = highlight.filter(|i| *i < c.slots) {
        let u = slot_u(i);
        art::draw9(p, "clip/slot-highlight", rect(u - hg, 0.0, u + hg, CLIP_T).expand(scale), scale, [3.0; 4], Color32::WHITE);
    }
    if selected {
        draw_selected(p, rect(0.0, 0.0, c.length(), CLIP_T));
    }
}

// ---- tests ----

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_round_trip() {
        let d = Decor {
            areas: vec![Area { rect: [0, 0, 64, 32], color: 2, label: "Mics".into() }],
            clips: vec![Clip { pos: [16, 16], slots: 4, vertical: false, held: vec![Held { slot: 1, cable: ((7, 1), (9, 2)), seq: 1 }], ..Default::default() }],
            loose: vec![Loose { key: ((7, 3), (9, 1)), anchor: (9, 1), picked_start: true, at: [40.0, 60.5], color: 2 }],
            notes: vec![Note { rect: [10, 20, 36, 36], text: "Mic\nchain".into(), text_size: 14.0, color: NOTE_COLORS[2], font: "Mono".into(), align: 1, valign: 2 }],
            cable_top: Vec::new(),
        };
        let s = serde_json::to_string(&d).unwrap();
        assert_eq!(serde_json::from_str::<Decor>(&s).unwrap(), d);
        assert_eq!(serde_json::from_str::<Decor>("{}").unwrap(), Decor::default());
    }

    #[test]
    fn notes_load_from_old_and_new_json() {
        // json without a notes field still loads
        let old = r#"{"areas":[{"rect":[0,0,64,32],"color":1,"label":"Mics"}],"boards":[],"clips":[],"loose":[]}"#;
        let d: Decor = serde_json::from_str(old).unwrap();
        assert_eq!(d.areas.len(), 1);
        assert!(d.notes.is_empty());
        // a note with only its rect gets the defaults
        let d: Decor = serde_json::from_str(r#"{"notes":[{"rect":[0,0,36,36]}]}"#).unwrap();
        // no saved font means handwriting
        assert_eq!(d.notes, vec![Note { font: String::new(), ..Note::new([0, 0, 36, 36]) }]);
        assert_eq!(note_font_family(""), note_font_family(HANDWRITING));
        let n = Note { rect: [5, 6, 50, 40], text: "hi\nthere".into(), text_size: 22.5, color: [1, 2, 3], font: "DejaVu Serif".into(), align: 3, valign: 1 };
        let d = Decor { notes: vec![n], ..Default::default() };
        assert_eq!(serde_json::from_str::<Decor>(&serde_json::to_string(&d).unwrap()).unwrap(), d);
        assert_eq!(DecorItem::Note.size(false), [MODULE_W / 4, MODULE_W / 4]);
    }

    fn foot() -> Vec<GutterDef> {
        vec![GutterDef::foot(MODULE_H)]
    }

    fn host(uid: u64, pos: [i32; 2], defs: &[GutterDef]) -> GutterHost<'_> {
        GutterHost { uid, pos, size: [MODULE_W, MODULE_H], shift: [0.0; 2], defs }
    }

    // a gutter of `defs[g]` on module `uid` at `pos`, as synced
    fn placed(uid: u64, pos: [i32; 2], defs: &[GutterDef], g: usize) -> Clip {
        let mut ui = DecorUi::default();
        ui.set_gutter_open(uid, g, true);
        ui.sync_gutters([host(uid, pos, defs)]);
        ui.model.clips[0].clone()
    }

    // a 4-slot clip in module `uid`'s gutter 0, its left edge `x` in from the module's
    fn mounted(ui: &mut DecorUi, uid: u64, x: f32) -> usize {
        let g = ui.gutter_of(uid, 0).unwrap();
        let left = ui.model.clips[g].pos[0] as f32;
        ui.model.clips.push(Clip { pos: [999, 999], slots: 4, ..Default::default() });
        let i = ui.model.clips.len() - 1;
        ui.mount_clip(i, Some(g), left + x);
        i
    }

    #[test]
    fn a_gutter_is_a_tray_its_clips_sit_across() {
        let g = placed(7, [32, 64], &foot(), 0);
        assert_eq!(g.slots, GUTTER_SLOTS);
        let r = g.rect();
        // under the module, inside the strip it grows by, as wide as the module
        assert_eq!([r[0], r[2]], [32, MODULE_W]);
        assert!(r[1] >= 64 + MODULE_H && r[1] + r[3] <= 64 + MODULE_H + gutter_h(GUTTER_SLOTS));
        assert_eq!(gutter_h(GUTTER_SLOTS), 3 * GRID);
        // it holds no cables itself
        assert!(!g.slot_free(0));
        // a clip dropped in it lies across it, takes its slot count and stays inside it
        let mut ui = DecorUi::default();
        ui.set_gutter_open(7, 0, true);
        ui.sync_gutters([host(7, [32, 64], &foot())]);
        let i = mounted(&mut ui, 7, 60.0);
        let c = &ui.model.clips[i];
        assert!(c.vertical && c.slots == GUTTER_SLOTS && c.mount == Some(Mount { owner: 7, gutter: 0, x: 60, line: Some(256) }));
        assert_eq!(c.pass_dir(), egui::vec2(1.0, 0.0));
        let cr = c.rect();
        assert!(cr[1] >= r[1] && cr[1] + cr[3] <= r[1] + r[3], "{cr:?} not in {r:?}");
        // it can't go past the ends of the tray
        let far = mounted(&mut ui, 7, 500.0);
        let fr = ui.model.clips[far].rect();
        assert!(fr[0] + fr[2] <= 32 + MODULE_W - TRAY_SIDE as i32);
        // two clips on one gutter, and on a gutter alongside, line their slots up
        ui.set_gutter_open(8, 0, true);
        ui.sync_gutters([host(7, [32, 64], &foot()), host(8, [32 + MODULE_W + GRID, 64], &foot())]);
        let next = mounted(&mut ui, 8, 20.0);
        for s in 0..GUTTER_SLOTS {
            assert_eq!(ui.model.clips[i].slot_point(s)[1], ui.model.clips[far].slot_point(s)[1]);
            assert_eq!(ui.model.clips[i].slot_point(s)[1], ui.model.clips[next].slot_point(s)[1]);
        }
        // one clip can't sit on another
        assert!(ui.mount_taken(7, 0, 64, usize::MAX) && !ui.mount_taken(7, 0, 90, usize::MAX));
    }

    #[test]
    fn clips_in_a_gutter_go_with_it_and_come_out_free() {
        let mut ui = DecorUi::default();
        ui.set_gutter_open(5, 0, true);
        let defs = foot();
        ui.sync_gutters([host(5, [0, 0], &defs)]);
        let i = mounted(&mut ui, 5, 40.0);
        ui.model.clips[i].held.push(Held { slot: 1, cable: ((5, 3), (6, 1)), seq: 1 });
        // the module moves (and is dragged): the clip goes along
        ui.sync_gutters([GutterHost { shift: [1.5, 0.0], ..host(5, [160, 320], &defs) }]);
        let g = &ui.model.clips[ui.gutter_of(5, 0).unwrap()];
        let c = &ui.model.clips[i];
        assert_eq!(c.pos[0], g.pos[0] + 40);
        assert_eq!(c.shift, [1.5, 0.0]);
        // not boxed, carried or box-selected like a clip on the canvas, but picked up by itself
        assert_eq!(ui.all_refs(), vec![]);
        assert!(ui.clip_boxes().is_empty());
        let p = to_screen([c.pos[0] as f32 + 1.5 + 4.0, c.pos[1] as f32 + 8.0], Pos2::ZERO, 1.0);
        assert_eq!(hit(&ui, p, Pos2::ZERO, 1.0, true), Some((DecorRef::Clip(i), Part::Move)));
        // closed, it's hidden with its cable; open again, back
        ui.set_gutter_open(5, 0, false);
        ui.sync_gutters([host(5, [160, 320], &defs)]);
        assert!(ui.model.clips[i].hidden && ui.is_clipped(((5, 3), (6, 1))));
        ui.set_gutter_open(5, 0, true);
        ui.sync_gutters([host(5, [160, 320], &defs)]);
        assert!(!ui.model.clips[i].hidden);
        // a copy comes loose and empty
        ui.sel = Some(DecorRef::Clip(i));
        match ui.copy_selection().as_slice() {
            [DecorCopy::Clip(c)] => assert!(c.mount.is_none() && c.held.is_empty()),
            other => panic!("{other:?}"),
        }
        // taken out, it stays where it was, keeps its cable, and is a clip on the canvas again
        let at = ui.model.clips[i].pos;
        ui.mount_clip(i, None, 0.0);
        let c = &ui.model.clips[i];
        assert!(c.mount.is_none() && c.held.len() == 1 && c.pos == at);
        assert_eq!(ui.all_refs(), vec![DecorRef::Clip(i)]);
    }

    #[test]
    fn gutters_inside_a_module_open_at_their_line_and_push_the_rest_down() {
        let defs = vec![
            GutterDef { y: 32.0, slots: 4, name: "top".into() },
            GutterDef { y: 101.0, slots: 2, name: "mid".into() },
        ];
        let mut ui = DecorUi::default();
        ui.set_gutter_open(1, 1, true);
        ui.sync_gutters([host(1, [0, 0], &defs)]);
        // only the open one: in at its own line
        assert_eq!(ui.gutter_shifts(1, &defs), vec![(101.0, gutter_h(2) as f32)]);
        let mid = ui.model.clips[0].rect();
        assert!(mid[1] >= 101 && mid[1] + mid[3] <= 101 + gutter_h(2));
        assert_eq!(ui.model.clips[0].slots, 2);
        // opening the one above moves it down by that one's height
        ui.set_gutter_open(1, 0, true);
        ui.sync_gutters([host(1, [0, 0], &defs)]);
        let i = ui.gutter_of(1, 1).unwrap();
        assert_eq!(ui.model.clips[i].rect()[1], mid[1] + gutter_h(4));
        assert_eq!(ui.open_extra(1, &defs), gutter_h(4) + gutter_h(2));
        let top = ui.model.clips[ui.gutter_of(1, 0).unwrap()].rect();
        assert!(top[1] >= 32 && top[1] + top[3] <= 32 + gutter_h(4));
        assert_eq!(ui.model.clips[ui.gutter_of(1, 0).unwrap()].slots, 4);
    }

    #[test]
    fn clips_save_as_before_and_closed_gutters_remember_it() {
        let free = Clip { pos: [16, 16], slots: 4, ..Default::default() };
        let json = serde_json::to_string(&free).unwrap();
        assert!(["owner", "open", "hidden", "gutter", "mount"].iter().all(|k| !json.contains(k)), "{json}");
        let mut g = placed(9, [0, 0], &foot(), 0);
        g.open = false;
        g.hidden = true;
        g.gutter = 2;
        let back: Clip = serde_json::from_str(&serde_json::to_string(&g).unwrap()).unwrap();
        assert_eq!((back.owner, back.gutter, back.open, back.slots, back.pos), (Some(9), 2, false, g.slots, g.pos));
        let c = Clip { mount: Some(Mount { owner: 9, gutter: 1, x: 40, line: None }), ..free };
        let back: Clip = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert_eq!(back.mount, c.mount);
    }

    #[test]
    fn gutters_follow_their_module_and_are_not_free_decor() {
        let mut ui = DecorUi::default();
        ui.model.clips.push(Clip { pos: [400, 0], slots: 4, ..Default::default() });
        ui.set_gutter_open(5, 0, true);
        let defs = foot();
        ui.sync_gutters([GutterHost { shift: [1.5, 0.0], ..host(5, [160, 320], &defs) }]);
        let g = &ui.model.clips[1];
        assert_eq!(g.pos, placed(5, [160, 320], &defs, 0).pos);
        assert_eq!(g.shift, [1.5, 0.0]);
        // not moved, copied, boxed or selected like a placed clip
        assert_eq!(ui.all_refs(), vec![DecorRef::Clip(0)]);
        assert_eq!(ui.clip_boxes().len(), 1);
        let gp = to_screen([g.pos[0] as f32 + 4.0, g.pos[1] as f32 + 4.0], Pos2::ZERO, 1.0);
        assert_eq!(hit(&ui, gp, Pos2::ZERO, 1.0, false), None);
        ui.sel = Some(DecorRef::Clip(1));
        assert!(ui.copy_selection().is_empty());
        // its tray is found under the pointer, unless closed
        assert_eq!(ui.gutter_at([160.0 + 50.0, g.pos[1] as f32 + 5.0]), Some(1));
        assert_eq!(ui.gutter_at([160.0 + 50.0, g.pos[1] as f32 - 20.0]), None);
        // its module gone: hidden
        ui.sync_gutters([]);
        assert!(ui.model.clips[1].hidden);
        assert_eq!(ui.gutter_at([160.0 + 50.0, 330.0]), None);
    }

    #[test]
    fn moving_a_module_does_not_change_the_saved_decor() {
        let mut ui = DecorUi::default();
        ui.set_gutter_open(5, 0, true);
        ui.sync_gutters([host(5, [0, 0], &foot())]);
        mounted(&mut ui, 5, 40.0);
        let before = ui.to_json();
        ui.sync_gutters([host(5, [320, 160], &foot())]);
        assert_eq!(ui.to_json(), before);
    }

    #[test]
    fn gutters_and_their_clips_find_their_line_again_when_a_module_gains_gutters() {
        let def = |y: f32, slots| GutterDef { y, slots, name: String::new() };
        // saved with gutters on lines 195 and 256 (the foot)
        let before = [def(195.0, 6), def(256.0, 2)];
        let mut ui = DecorUi::default();
        ui.set_gutter_open(4, 0, true);
        ui.set_gutter_open(4, 1, true);
        ui.sync_gutters([host(4, [0, 0], &before)]);
        let clip = |g: u8| Clip { slots: 2, mount: Some(Mount { owner: 4, gutter: g, x: 20, line: None }), ..Default::default() };
        ui.model.clips.extend([clip(0), clip(1)]);
        ui.sync_gutters([host(4, [0, 0], &before)]);
        let json = ui.to_json();
        // now a new gutter on line 160 comes first: both move down a number
        let after = [def(160.0, 4), def(195.0, 2), def(256.0, 2)];
        ui.load(&json, &[host(4, [0, 0], &after)]);
        let g = |c: &Clip| (c.owner.map(|_| c.gutter), c.mount.map(|m| m.gutter), c.line.or(c.mount.and_then(|m| m.line)));
        assert_eq!(ui.model.clips.iter().map(g).collect::<Vec<_>>(), vec![(Some(1), None, Some(195)), (Some(2), None, Some(256)), (None, Some(1), Some(195)), (None, Some(2), Some(256))]);
        assert!(!ui.gutter_open(4, 0) && ui.gutter_open(4, 1) && ui.gutter_open(4, 2));
        // saved before lines were: kept by number
        let old = json.replace(r#","line":195"#, "").replace(r#","line":256"#, "");
        assert!(!old.contains("line"));
        ui.load(&old, &[host(4, [0, 0], &after)]);
        assert!(ui.gutter_open(4, 0) && ui.gutter_open(4, 1) && !ui.gutter_open(4, 2));
        // a line that's gone: kept by number too
        ui.load(&json, &[host(4, [0, 0], &[def(150.0, 2), def(256.0, 2)])]);
        assert!(ui.gutter_open(4, 0) && ui.gutter_open(4, 1));
    }

    #[test]
    fn loading_drops_gutters_of_missing_modules_and_their_clips() {
        let mut ui = DecorUi::default();
        let g = |uid, gutter| Clip { owner: Some(uid), gutter, slots: 3, ..Default::default() };
        let m = |uid, gutter| Clip { slots: 2, mount: Some(Mount { owner: uid, gutter, x: 20, line: None }), ..Default::default() };
        // module 2 is gone, module 1 has only one gutter, and the duplicate goes
        let mut old = g(1, 0);
        // cables laid in a gutter before it held clips
        old.held.push(Held { slot: 0, cable: ((1, 1), (3, 1)), seq: 1 });
        ui.model.clips = vec![old, g(2, 0), g(1, 0), g(1, 1), Clip { pos: [400, 0], slots: 4, ..Default::default() }, m(1, 0), m(2, 0), m(1, 1)];
        let json = ui.to_json();
        let defs = foot();
        ui.load(&json, &[host(1, [0, 320], &defs)]);
        let kept: Vec<(Option<u64>, Option<Mount>)> = ui.model.clips.iter().map(|c| (c.owner, c.mount)).collect();
        assert_eq!(kept, vec![(Some(1), None), (None, None), (None, Some(Mount { owner: 1, gutter: 0, x: 20, line: Some(256) }))]);
        assert!(ui.model.clips[0].held.is_empty());
        // and put in its module as loaded, its clip in it
        assert_eq!(ui.model.clips[0].pos, placed(1, [0, 320], &defs, 0).pos);
        assert_eq!(ui.model.clips[2].pos[0], 20);
    }

    #[test]
    fn note_resize_is_free_with_a_minimum() {
        let r = resize_rect_free([0, 0, 36, 36], [false, true, false, true], [53.4, 3.0], NOTE_MIN);
        assert_eq!(r, [0, 0, 53, 16]);
    }

    #[test]
    fn shrinking_slots_drops_cables() {
        let mut c = Clip { pos: [0, 0], slots: 4, vertical: false, held: vec![Held { slot: 3, cable: ((1, 1), (2, 1)), seq: 0 }], ..Default::default() };
        c.set_slots(2);
        assert!(c.held.is_empty());
    }

    #[test]
    fn odd_clip_sizes_load_as_the_next_choice_up() {
        assert_eq!([1, 3, 5, 7, 12, 13, 30].map(clip_slots), [1, 4, 6, 12, 12, 20, 20]);
    }

    #[test]
    fn shrinking_a_clip_on_load_keeps_its_cables() {
        let held = |slot| Held { slot, cable: ((1, 1), (2, 1)), seq: 0 };
        let mut c = Clip { pos: [0, 0], slots: 24, vertical: false, held: vec![held(0), held(22)], ..Default::default() };
        c.refit(20);
        assert_eq!(c.held.iter().map(|h| h.slot).collect::<Vec<_>>(), [0, 1]);
    }

    #[test]
    fn rotating_a_clip_keeps_its_centre() {
        let mut c = Clip { pos: [100, 200], slots: 4, vertical: false, held: Vec::new(), ..Default::default() };
        let centre = |c: &Clip| {
            let [w, h] = c.size();
            [c.pos[0] as f32 + w / 2.0, c.pos[1] as f32 + h / 2.0]
        };
        let before = centre(&c);
        c.rotate();
        assert!(c.vertical);
        let after = centre(&c);
        assert!((before[0] - after[0]).abs() <= 0.5 && (before[1] - after[1]).abs() <= 0.5);
        c.rotate();
        assert_eq!(c.pos, [100, 200]);
        assert!(!c.vertical);
    }

    #[test]
    fn new_stop_goes_where_it_adds_least_length() {
        let (a, b) = (Pos2::new(0.0, 0.0), Pos2::new(300.0, 0.0));
        let stops = [Pos2::new(100.0, 50.0), Pos2::new(200.0, 50.0)];
        assert_eq!(best_insert(a, b, &stops, Pos2::new(40.0, 20.0)), 0);
        assert_eq!(best_insert(a, b, &stops, Pos2::new(150.0, 60.0)), 1);
        assert_eq!(best_insert(a, b, &stops, Pos2::new(260.0, 20.0)), 2);
        assert_eq!(best_insert(a, b, &[], Pos2::new(5.0, 5.0)), 0);
    }

    #[test]
    fn stops_order_by_seq_then_along_the_cable() {
        let (a, b) = (Pos2::new(0.0, 0.0), Pos2::new(100.0, 0.0));
        // seq wins over position, even if the route doubles back
        let mut pts = vec![(1u32, Pos2::new(80.0, 0.0)), (2, Pos2::new(20.0, 0.0))];
        order_points(a, b, &mut pts, |p| *p);
        assert_eq!(pts[0].0, 1);
        // no seq: by distance along start->end
        let mut pts = vec![(0u32, Pos2::new(80.0, 0.0)), (0, Pos2::new(20.0, 0.0))];
        order_points(a, b, &mut pts, |p| *p);
        assert_eq!(pts[0].1.x, 20.0);
    }

    #[test]
    fn replugged_cable_keeps_its_stops_unplugged_loses_them() {
        let (old, new, other) = (((1, 1), (2, 1)), ((1, 1), (3, 1)), ((5, 1), (6, 1)));
        let clip = |held: Vec<Held>| Clip { pos: [0, 0], slots: 4, vertical: false, held, ..Default::default() };
        let mut ui = DecorUi::default();
        ui.model.clips = vec![
            clip(vec![Held { slot: 0, cable: old, seq: 1 }, Held { slot: 1, cable: other, seq: 1 }]),
            clip(vec![Held { slot: 2, cable: old, seq: 2 }]),
        ];
        assert!(ui.is_clipped(old));
        assert!(ui.rekey(old, Some(new)));
        assert!(!ui.is_clipped(old));
        let seqs: Vec<(u8, u32)> = ui.model.clips.iter().flat_map(|c| c.held.iter().filter(|h| h.cable == new).map(|h| (h.slot, h.seq))).collect();
        assert_eq!(seqs, vec![(0, 1), (2, 2)]);
        assert!(ui.rekey(new, None));
        assert!(!ui.is_clipped(new));
        assert!(ui.is_clipped(other));
        assert!(!ui.rekey(new, None));
    }

    #[test]
    fn resize_keeps_minimum() {
        let r = resize_rect([0, 0, 128, 64], [false, true, false, false], [5.0, 0.0], [64, 32]);
        assert_eq!(r, [0, 0, 64, 64]);
    }

    #[test]
    fn area_holds_what_lies_inside_it() {
        let mut ui = DecorUi::default();
        ui.model.areas.push(Area { rect: [0, 0, 400, 400], color: 0, label: String::new() });
        ui.model.areas.push(Area { rect: [16, 16, 64, 64], color: 0, label: String::new() }); // nested
        ui.model.areas.push(Area { rect: [380, 0, 64, 64], color: 0, label: String::new() }); // sticks out
        ui.model.clips.push(Clip { pos: [100, 100], slots: 4, vertical: false, held: Vec::new(), ..Default::default() });
        ui.model.clips.push(Clip { pos: [600, 100], slots: 4, vertical: false, held: Vec::new(), ..Default::default() });
        let inside: Vec<DecorRef> = ui.inside(DecorRef::Area(0)).into_iter().map(|x| x.0).collect();
        assert_eq!(inside, vec![DecorRef::Area(1), DecorRef::Clip(0)]);
        ui.set_pos(DecorRef::Clip(0), [116, 132]);
        assert_eq!(ui.model.clips[0].pos, [116, 132]);
    }

    #[test]
    fn resize_stops_at_what_is_inside() {
        // contents span x 100..300, y 50..200; dragging the right edge to
        // x = 150 stops at 300, the left edge to 250 stops at 100
        let keep = [100, 50, 300, 200];
        let r = resize_rect([0, 0, 400, 400], [false, true, false, false], [150.0, 0.0], [32, 32]);
        assert_eq!(keep_inside(r, [false, true, false, false], keep), [0, 0, 300, 400]);
        let r = resize_rect([0, 0, 400, 400], [true, false, false, false], [250.0, 0.0], [32, 32]);
        assert_eq!(keep_inside(r, [true, false, false, false], keep), [100, 0, 300, 400]);
    }
}
