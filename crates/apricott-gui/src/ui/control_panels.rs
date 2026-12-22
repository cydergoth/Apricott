//! Control Board, Hotkey Detector, Composite Controller and A/B Router panels.

use std::collections::HashMap;

use apricott_common::control::{self, BoardState, CommandConfig, CompositeConfig, HotkeyConfig, MergeConfig, RouterConfig, ScriptConfig, SystemConfig, GpuConfig};
use apricott_common::id::{JackId, ModuleId};
use apricott_common::module::{jack_offset, ModuleType};
use egui::{Color32, Pos2, Rect, Vec2};

use super::module_widget::{ab_names_editor, capture_key, send_device};
use super::panel;
use crate::art;
use crate::state::AppState;

// ---- board ----

// state lives as JSON in device_name, edits go out with SetDeviceAt
// controls are placed from the jack positions in module.toml

// screen layout of one column
struct StripLayout {
    col: u8,
    name_lcd: Rect,
    track: [Pos2; 2], // slider travel, top and bottom
    db_lcd: Rect,
    mute: Option<Rect>,
    profiles: Vec<Rect>,
}

impl StripLayout {
    fn is_master(&self) -> bool {
        self.col == control::MASTER_COL
    }
}

// column layouts from the board's jacks, as its type places them. Open cable
// gutters (`shifts`) move everything below their line down, so each part is
// placed from its jack first and shifted after
fn board_layout(jacks: &[(u8, [f32; 2])], rect: Rect, scale: f32, shifts: &[(f32, f32)]) -> Vec<StripLayout> {
    let at = |off: [f32; 2]| {
        let o = jack_offset(off);
        rect.min + Vec2::new(o[0], o[1]) * scale
    };
    // screen y (unshifted) to screen y past the open gutters above it
    let sy = |y: f32| rect.min.y + crate::state::shifted_y((y - rect.min.y) / scale, shifts) * scale;
    let pos: HashMap<u8, Pos2> = jacks.iter().map(|(n, o)| (*n, at(*o))).collect();
    let mut cols: Vec<u8> = jacks.iter().map(|(n, _)| control::board_role(*n).0).filter(|c| *c != control::NO_COL).collect();
    cols.sort();
    cols.dedup();
    // shared rows, taken from the first column that has them
    let row = |role: u8| cols.iter().find_map(|c| pos.get(&control::board_jack(*c, role))).map(|p| p.y);
    let out_y = row(control::ROLE_OUT_L).unwrap_or(rect.min.y + 82.0 * scale);
    let mute_y = row(control::ROLE_MUTE).unwrap_or(rect.min.y + 384.0 * scale);
    let centres: Vec<f32> = cols
        .iter()
        .filter_map(|c| {
            let l = pos.get(&control::board_jack(*c, control::ROLE_OUT_L))?;
            let r = pos.get(&control::board_jack(*c, control::ROLE_OUT_R))?;
            Some((l.x + r.x) / 2.0)
        })
        .collect();
    let pitch = centres.windows(2).map(|w| (w[1] - w[0]).abs()).fold(f32::MAX, f32::min);
    let strip_w = if pitch.is_finite() && pitch < f32::MAX { pitch } else { 88.0 * scale };
    let lcd_w = (strip_w - 10.0 * scale).min(84.0 * scale);
    cols.iter()
        .zip(centres)
        .map(|(&col, cx)| {
            let mute = pos.get(&control::board_jack(col, control::ROLE_MUTE)).map(|p| {
                Rect::from_center_size(Pos2::new(p.x, sy(p.y - 30.0 * scale)), Vec2::new(36.0, 16.0) * scale)
            });
            let profiles = (control::ROLE_P1..=control::ROLE_P3)
                .filter_map(|r| pos.get(&control::board_jack(col, r)))
                .map(|p| Rect::from_center_size(Pos2::new(p.x, sy(p.y - 22.0 * scale)), Vec2::new(18.0, 13.0) * scale))
                .collect();
            let db_y = mute_y - 56.0 * scale;
            StripLayout {
                col,
                name_lcd: Rect::from_center_size(Pos2::new(cx, sy(rect.min.y + 17.0 * scale)), Vec2::new(lcd_w, 14.0 * scale)),
                track: [Pos2::new(cx + 6.0 * scale, sy(out_y + 26.0 * scale)), Pos2::new(cx + 6.0 * scale, sy(db_y - 14.0 * scale))],
                db_lcd: Rect::from_center_size(Pos2::new(cx, sy(db_y)), Vec2::new(lcd_w, 12.0 * scale)),
                mute,
                profiles,
            }
        })
        .collect()
}

fn db_to_pos(db: f32) -> f32 {
    control::db_to_pos(Some(db))
}

fn cap_rect(l: &StripLayout, level: f32, scale: f32) -> Rect {
    let y = l.track[1].y + (l.track[0].y - l.track[1].y) * level.clamp(0.0, 1.0);
    Rect::from_center_size(Pos2::new(l.track[0].x, y), Vec2::new(26.0, 12.0) * scale)
}

// slot, dB scale and fader cap
fn paint_slider(p: &egui::Painter, l: &StripLayout, level: f32, locked: bool, scale: f32, tint: Color32) {
    let t = |c| panel::tinted(c, tint);
    let [top, bot] = l.track;
    let slot = Rect::from_min_max(Pos2::new(top.x - 2.0 * scale, top.y - 4.0 * scale), Pos2::new(top.x + 2.0 * scale, bot.y + 4.0 * scale));
    art::draw9(p, "fader/slot", slot, scale, [0.0, 2.0, 0.0, 2.0], tint);
    let y_of = |pos: f32| bot.y + (top.y - bot.y) * pos;
    for (db, label) in [(12.0, "+12"), (9.0, "+9"), (6.0, "+6"), (3.0, "+3"), (0.0, "0"), (-5.0, "-5"), (-10.0, "-10"), (-15.0, "-15"), (-20.0, "-20"), (-30.0, "-30"), (-40.0, "-40"), (-50.0, "-50")] {
        let y = y_of(db_to_pos(db));
        let (name, len) = if db == 0.0 { ("fader/tick-unity", 9.0) } else { ("fader/tick", 5.0) };
        let r = Rect::from_min_size(Pos2::new(top.x - (4.0 + len) * scale, y - 0.5 * scale), Vec2::new(len, 1.0) * scale);
        art::draw(p, name, r, tint);
        p.text(Pos2::new(top.x - 15.0 * scale, y), egui::Align2::RIGHT_CENTER, label, egui::FontId::proportional(5.0 * scale), t(Color32::from_gray(170)));
    }
    p.text(Pos2::new(top.x - 15.0 * scale, bot.y), egui::Align2::RIGHT_CENTER, "-inf", egui::FontId::proportional(5.0 * scale), t(Color32::from_gray(170)));
    let cap = cap_rect(l, level, scale);
    art::draw(p, if locked { "fader/cap-locked" } else { "fader/cap" }, cap, tint);
}

// static parts of a strip, also used for the preview
fn paint_strip(p: &egui::Painter, l: &StripLayout, s: &StripView, scale: f32, tint: Color32, time: f64) {
    panel::draw_lcd_window(p, l.name_lcd, scale, tint);
    super::lcd::draw(p, l.name_lcd, &s.name, time);
    paint_slider(p, l, s.level, s.locked, scale, tint);
    panel::draw_lcd_window(p, l.db_lcd, scale, tint);
    super::lcd::draw(p, l.db_lcd, &control::db_text(s.level), time);
    if let Some(r) = l.mute {
        panel::draw_button(p, r, scale, s.mute || s.mute_held, s.mute, true, "MUTE", tint);
    }
    for (i, r) in l.profiles.iter().enumerate() {
        let active = s.active == i as u8;
        panel::draw_button(p, *r, scale, active || s.profile_held == Some(i), active, false, &(i + 1).to_string(), tint);
    }
}

struct StripView {
    name: String,
    level: f32,
    mute: bool,
    active: u8,
    locked: bool,
    mute_held: bool,
    profile_held: Option<usize>,
}

/// Catalog preview of a board, every column at 0 dB.
pub fn board_preview(p: &egui::Painter, mt: &ModuleType, rect: Rect, scale: f32, tint: Color32) {
    let jacks: Vec<(u8, [f32; 2])> = mt.jack_defs.iter().map(|j| (j.jack_id, j.offset)).collect();
    for l in board_layout(&jacks, rect, scale, &[]) {
        let name = if l.is_master() { "MASTER".to_string() } else { format!("CH {}", l.col + 1) };
        let v = StripView { name, level: control::UNITY_POS, mute: false, active: 0, locked: false, mute_held: false, profile_held: None };
        paint_strip(p, &l, &v, scale, tint, 0.0);
    }
}

pub fn draw_board(ui: &mut egui::Ui, painter: &egui::Painter, state: &mut AppState, module_id: ModuleId, rect: Rect, scale: f32) {
    let Some(m) = state.modules.get(module_id) else { return };
    // where its type puts the jacks (the module's own are moved past open gutters)
    let jacks: Vec<(u8, [f32; 2])> = match crate::registry::find_module_type(&m.type_name) {
        Some(mt) => mt.jack_defs.iter().map(|j| (j.jack_id, j.offset)).collect(),
        None => m.jacks.iter().map(|j| (j.jack_id_num, j.offset)).collect(),
    };
    let shifts = state.decor.gutter_shifts(m.uid, crate::registry::gutter_defs(&m.type_name));
    let jack_ids: HashMap<u8, JackId> = m.jacks.iter().map(|j| (j.jack_id_num, j.id)).collect();
    let cols = control::board_columns(m.jacks.iter().map(|j| j.jack_id_num));
    let orig = BoardState::parse(&m.device_name, cols);
    let mut b = orig.clone();
    let plugged = |num: u8| jack_ids.get(&num).is_some_and(|j| state.cables.values().any(|c| c.to_jack == *j));
    let time = ui.ctx().input(|i| i.time);
    let mut rename: Option<(u8, String)> = None;

    for l in board_layout(&jacks, rect, scale, &shifts) {
        let id = |what: &str| egui::Id::new(("board", module_id, l.col, what.to_string()));
        let locked = plugged(control::board_jack(l.col, control::ROLE_COMP));
        let (name, level, mute, active) = if l.is_master() {
            ("MASTER".to_string(), b.master, false, 0)
        } else {
            let Some(s) = b.columns.get(l.col as usize) else { continue };
            (s.name.clone(), s.cur().level, s.cur().mute, s.active)
        };

        // slider, double-click = 0 dB
        let travel = (l.track[1].y - l.track[0].y).max(1.0);
        let hit = Rect::from_min_max(Pos2::new(l.track[0].x - 14.0 * scale, l.track[0].y - 8.0 * scale), Pos2::new(l.track[0].x + 14.0 * scale, l.track[1].y + 8.0 * scale));
        let resp = ui.interact(hit, id("slider"), egui::Sense::click_and_drag());
        let mut new_level = None;
        if !locked {
            if resp.dragged() {
                new_level = Some((level - resp.drag_delta().y / travel).clamp(0.0, 1.0));
            }
            if resp.double_clicked() {
                new_level = Some(control::UNITY_POS);
            }
        }
        resp.on_hover_text(if locked {
            "Set by the Composite Controller plugged into COMP"
        } else {
            "Drag to set the level; double-click for 0 dB"
        });

        // mute toggles on press
        let mut mute_held = false;
        let mut new_mute = None;
        if let Some(r) = l.mute {
            let mr = ui.interact(r, id("mute"), egui::Sense::click());
            mute_held = mr.is_pointer_button_down_on();
            if mr.clicked() {
                new_mute = Some(!mute);
            }
        }
        // profiles 1/2/3
        let mut profile_held = None;
        let mut new_active = None;
        for (i, r) in l.profiles.iter().enumerate() {
            let pr = ui.interact(*r, id(&format!("p{i}")), egui::Sense::click());
            if pr.is_pointer_button_down_on() {
                profile_held = Some(i);
            }
            if pr.clicked() {
                new_active = Some(i as u8);
            }
            pr.on_hover_text(format!("Profile {}: recalls this column's level and mute", i + 1));
        }
        // name display, click to rename
        if !l.is_master() {
            let nr = ui.interact(l.name_lcd, id("name"), egui::Sense::click());
            let popup = id("rename");
            if nr.clicked() {
                state.rename_text = name.clone();
                ui.memory_mut(|mem| mem.toggle_popup(popup));
            }
            egui::popup_below_widget(ui, popup, &nr, egui::PopupCloseBehavior::CloseOnClickOutside, |ui| {
                ui.set_min_width(200.0);
                ui.label("Column name:");
                let edit = ui.text_edit_singleline(&mut state.rename_text);
                edit.request_focus();
                if ui.button("Rename").clicked() || ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    rename = Some((l.col, state.rename_text.trim().to_string()));
                }
            });
            if rename.as_ref().is_some_and(|(c, _)| *c == l.col) {
                ui.memory_mut(|mem| mem.close_popup());
            }
        }

        // apply
        if let Some(v) = new_level {
            let v = (v * 1000.0).round() / 1000.0;
            if l.is_master() {
                b.master = v;
            } else if let Some(s) = b.columns.get_mut(l.col as usize) {
                s.cur_mut().level = v;
            }
        }
        if let Some(s) = b.columns.get_mut(l.col as usize).filter(|_| !l.is_master()) {
            if let Some(mu) = new_mute {
                s.cur_mut().mute = mu;
            }
            if let Some(a) = new_active {
                s.active = a;
            }
        }
        let shown = if l.is_master() {
            StripView { name, level: b.master, mute: false, active: 0, locked, mute_held, profile_held }
        } else {
            let s = &b.columns[l.col as usize];
            StripView { name, level: s.cur().level, mute: s.cur().mute, active: s.active, locked, mute_held, profile_held }
        };
        let _ = (mute, active);
        paint_strip(painter, &l, &shown, scale, Color32::WHITE, time);
    }
    if let Some((c, n)) = rename.filter(|(_, n)| !n.is_empty()) {
        if let Some(s) = b.columns.get_mut(c as usize) {
            s.name = n;
        }
    }
    if b != orig {
        send_device(state, module_id, b.to_json());
    }
}

// ---- shared controls ----

// drag up/down, returns the new 0..1 value if it moved, double-click resets
fn knob(ui: &mut egui::Ui, p: &egui::Painter, id: egui::Id, c: Pos2, r: f32, frac: f32, reset: f32, center_zero: bool, s: f32, tint: Color32, hover: &str) -> Option<f32> {
    panel::draw_knob(p, c, r, frac, center_zero, s, tint);
    let resp = ui.interact(Rect::from_center_size(c, Vec2::splat(r * 2.4)), id, egui::Sense::click_and_drag());
    let mut out = None;
    if resp.dragged() {
        out = Some((frac - resp.drag_delta().y * 0.005).clamp(0.0, 1.0));
    }
    if resp.double_clicked() {
        out = Some(reset);
    }
    resp.on_hover_text(hover);
    out
}

fn small_text(p: &egui::Painter, at: Pos2, s: f32, text: &str, col: Color32) {
    p.text(at, egui::Align2::CENTER_TOP, text, egui::FontId::proportional(5.0 * s), col);
}

// returns (clicked, right-clicked, hovered)
fn key_button(ui: &mut egui::Ui, p: &egui::Painter, id: egui::Id, r: Rect, s: f32, capturing: bool, legend: &str, hover: &str) -> (bool, bool, bool) {
    let resp = ui.interact(r, id, egui::Sense::click());
    panel::draw_button(p, r, s, capturing || resp.is_pointer_button_down_on(), capturing, false, legend, Color32::WHITE);
    let hovered = resp.hovered();
    let (c, rc) = (resp.clicked(), resp.secondary_clicked());
    resp.on_hover_text(hover);
    (c, rc, hovered)
}

// ---- hotkey detector ----

pub fn draw_detector(ui: &mut egui::Ui, painter: &egui::Painter, state: &mut AppState, module_id: ModuleId, rect: Rect) {
    let s = rect.height() / apricott_common::module::MODULE_H as f32;
    let Some((uid, raw)) = state.modules.get(module_id).map(|m| (m.uid, m.device_name.clone())) else { return };
    let orig = HotkeyConfig::parse(&raw);
    let mut cfg = orig.clone();
    let on = state.switches_on.contains(&uid);
    let capturing = state.capturing_key == Some((module_id, 0));
    let time = ui.ctx().input(|i| i.time);
    let art_pos = |x: f32, y: f32| panel::art_pos(rect, x, y);

    // hotkey display, click to set a new one
    let lcd = super::lcd::lcd_rect(rect);
    let text = if capturing {
        "PRESS KEY".to_string()
    } else if cfg.combo.is_empty() {
        "NO KEY".to_string()
    } else {
        cfg.combo.clone()
    };
    super::lcd::draw(painter, lcd, &text, time);
    let lr = ui.interact(lcd, egui::Id::new(("det_lcd", module_id)), egui::Sense::click());
    let lcd_clicked = lr.clicked();
    lr.on_hover_text("Click, then press the hotkey (Esc cancels)");

    // SET and the mode switch, right-click SET clears
    let set = Rect::from_center_size(art_pos(17.0, 40.0), Vec2::new(30.0, 14.0) * s);
    let (c, rc, _) = key_button(ui, painter, egui::Id::new(("det_set", module_id)), set, s, capturing, "SET", "Set the hotkey (right-click: clear)");
    if c || lcd_clicked {
        state.capturing_key = if capturing { None } else { Some((module_id, 0)) };
    }
    if rc {
        cfg.combo.clear();
    }
    let mode = Rect::from_center_size(art_pos(47.0, 40.0), Vec2::new(30.0, 14.0) * s);
    let mr = ui.interact(mode, egui::Id::new(("det_mode", module_id)), egui::Sense::click());
    panel::draw_button(painter, mode, s, mr.is_pointer_button_down_on(), true, false, if cfg.hold { "HOLD" } else { "TOGGLE" }, Color32::WHITE);
    if mr.clicked() {
        cfg.hold = !cfg.hold;
    }
    mr.on_hover_text("Toggle: each press switches on/off (push on, push off). Hold: on while the key is held.");
    small_text(painter, art_pos(32.0, 50.0), s, "MODE", Color32::from_gray(150));

    // DECAY is for hold mode
    let dim = Color32::from_rgba_unmultiplied(255, 255, 255, 110);
    let decay_tint = if cfg.hold { Color32::WHITE } else { dim };
    if let Some(v) = knob(
        ui, painter, egui::Id::new(("det_decay", module_id)), art_pos(16.0, 88.0), 10.0 * s, cfg.decay_ms / control::DECAY_MAX_MS, 0.0, false, s, decay_tint,
        "Decay (hold mode): stays on this long after the key is released. Double-click: 0",
    ) {
        cfg.decay_ms = (v * control::DECAY_MAX_MS / 10.0).round() * 10.0;
    }
    if let Some(v) = knob(
        ui, painter, egui::Id::new(("det_fade", module_id)), art_pos(48.0, 88.0), 10.0 * s, cfg.fade_ms / control::FADE_MAX_MS, 0.0, false, s, Color32::WHITE,
        "Fade: a mute this drives fades out/in over this time. Double-click: 0",
    ) {
        cfg.fade_ms = (v * control::FADE_MAX_MS / 10.0).round() * 10.0;
    }
    let lab = Color32::from_gray(190);
    small_text(painter, art_pos(16.0, 101.0), s, "DECAY", panel::tinted(lab, decay_tint));
    small_text(painter, art_pos(16.0, 107.0), s, &format!("{:.0} ms", cfg.decay_ms), panel::tinted(Color32::from_gray(150), decay_tint));
    small_text(painter, art_pos(48.0, 101.0), s, "FADE", lab);
    small_text(painter, art_pos(48.0, 107.0), s, &format!("{:.0} ms", cfg.fade_ms), Color32::from_gray(150));

    // signal light
    let led = art_pos(32.0, 126.0);
    art::draw_centered(painter, if on { "led/green-on" } else { "led/off" }, led, s, Color32::WHITE);
    small_text(painter, led + Vec2::new(0.0, 5.0 * s), s, "OUT", Color32::from_gray(150));

    if let Some(combo) = capture_key(ui, state, module_id, 0) {
        cfg.combo = combo;
    }
    if cfg != orig {
        send_device(state, module_id, cfg.to_json());
    }
}

// ---- composite controller ----

pub fn draw_composite(ui: &mut egui::Ui, painter: &egui::Painter, state: &mut AppState, module_id: ModuleId, rect: Rect) {
    let s = rect.height() / apricott_common::module::MODULE_H as f32;
    let Some(raw) = state.modules.get(module_id).map(|m| m.device_name.clone()) else { return };
    let orig = CompositeConfig::parse(&raw);
    let mut cfg = orig.clone();
    let time = ui.ctx().input(|i| i.time);
    // below a gutter's line (STEP, under the UP / DN / RST inputs) moves down when it opens
    let shifts = state.module_shifts(module_id);
    let art_pos = |x: f32, y: f32| panel::art_pos(rect, x, crate::state::shifted_y(y, &shifts));

    // double-click = 0
    if let Some(v) = knob(
        ui, painter, egui::Id::new(("comp_dial", module_id)), art_pos(32.0, 62.0), 20.0 * s, control::composite_to_pos(cfg.value), 0.5, true, s, Color32::WHITE,
        "Drag up/down to turn; double-click for 0",
    ) {
        cfg.value = ((v * 2.0 - 1.0) * 100.0).round() / 100.0;
    }
    for (v, label) in [(0.0, "-1"), (0.5, "0"), (1.0, "+1")] {
        let a = (-225.0_f32 + 270.0 * v).to_radians();
        painter.text(art_pos(32.0, 62.0) + Vec2::new(a.cos(), a.sin()) * 31.0 * s, egui::Align2::CENTER_CENTER, label, egui::FontId::proportional(5.0 * s), Color32::from_gray(170));
    }

    // UP / DN / RST, also pressed by the input under each
    for (button, (x, legend, what)) in [(13.0, "UP", "Step up"), (32.0, "DN", "Step down"), (51.0, "RST", "Reset to 0")].into_iter().enumerate() {
        let r = Rect::from_center_size(art_pos(x, 106.0), Vec2::new(17.0, 13.0) * s);
        let resp = ui.interact(r, egui::Id::new(("comp_btn", module_id, button)), egui::Sense::click());
        panel::draw_button(painter, r, s, resp.is_pointer_button_down_on(), false, false, legend, Color32::WHITE);
        if resp.clicked() {
            cfg.press(button as u8);
        }
        resp.on_hover_text(format!("{what} (click, or a control signal into the input below)"));
    }

    // STEP = change per press
    let frac = (cfg.step - control::STEP_MIN) / (control::STEP_MAX - control::STEP_MIN);
    if let Some(v) = knob(
        ui, painter, egui::Id::new(("comp_step", module_id)), art_pos(32.0, 152.0), 7.0 * s, frac, (0.1 - control::STEP_MIN) / (control::STEP_MAX - control::STEP_MIN), false, s,
        Color32::WHITE, "Step: how far each UP / DN press moves the value. Double-click: 0.10",
    ) {
        cfg.step = ((control::STEP_MIN + v * (control::STEP_MAX - control::STEP_MIN)) * 100.0).round() / 100.0;
    }
    small_text(painter, art_pos(32.0, 161.0), s, &format!("STEP {:.2}", cfg.step), Color32::from_gray(190));

    super::lcd::draw(painter, super::lcd::lcd_rect(rect), &control::value_text(cfg.value), time);

    if cfg != orig {
        send_device(state, module_id, cfg.to_json());
    }
}

// ---- a/b router ----

pub fn draw_router(ui: &mut egui::Ui, painter: &egui::Painter, state: &mut AppState, module_id: ModuleId, rect: Rect) {
    let Some(raw) = state.modules.get(module_id).map(|m| m.device_name.clone()) else { return };
    let mut cfg = RouterConfig::parse(&raw);
    let time = ui.ctx().input(|i| i.time);

    // the selected side, click to flip, right-click to name the sides
    let lcd = super::lcd::lcd_rect(rect);
    super::lcd::draw(painter, lcd, &cfg.names.side(cfg.b), time);
    let lr = ui.interact(lcd, egui::Id::new(("router_lcd", module_id)), egui::Sense::click());
    if lr.clicked() {
        cfg.b = !cfg.b;
        send_device(state, module_id, cfg.to_json());
    }
    if lr.secondary_clicked() {
        state.ab_names_edit = None;
    }
    let mut new_names = None;
    lr.context_menu(|ui| {
        ui.set_min_width(240.0);
        if let Some(n) = ab_names_editor(ui, &mut state.ab_names_edit, &cfg.names) {
            new_names = Some(n);
            ui.close_menu();
        }
    });
    if let Some(n) = new_names.filter(|n| *n != cfg.names) {
        cfg.names = n;
        send_device(state, module_id, cfg.to_json());
    }
    lr.on_hover_text("Which output IN goes to (A or B). Click, or send an on signal into TOGGLE, to flip. Right-click to name the sides");
}

// ---- control merge ----

pub fn draw_merge(ui: &mut egui::Ui, painter: &egui::Painter, state: &mut AppState, module_id: ModuleId, rect: Rect) {
    let s = rect.height() / apricott_common::module::MODULE_H as f32;
    let Some((uid, raw)) = state.modules.get(module_id).map(|m| (m.uid, m.device_name.clone())) else { return };
    let orig = MergeConfig::parse(&raw);
    let mut cfg = orig.clone();
    // toggle mode shows its own state at once; any mode's comes from the service
    let on = if cfg.any { state.switches_on.contains(&uid) } else { cfg.on };
    let time = ui.ctx().input(|i| i.time);
    let art_pos = |x: f32, y: f32| panel::art_pos(rect, x, y);

    // the output's state, click to flip (toggle mode)
    let lcd = super::lcd::lcd_rect(rect);
    super::lcd::draw(painter, lcd, if on { "ON" } else { "OFF" }, time);
    let lr = ui.interact(lcd, egui::Id::new(("merge_lcd", module_id)), egui::Sense::click());
    if lr.clicked() && !cfg.any {
        cfg.on = !cfg.on;
    }
    lr.on_hover_text(if cfg.any { "The output: on while any input is on" } else { "The output: click to flip it, or press a key into any input" });

    let mode = Rect::from_center_size(art_pos(32.0, 40.0), Vec2::new(40.0, 14.0) * s);
    let mr = ui.interact(mode, egui::Id::new(("merge_mode", module_id)), egui::Sense::click());
    panel::draw_button(painter, mode, s, mr.is_pointer_button_down_on(), true, false, if cfg.any { "ANY" } else { "TOGGLE" }, Color32::WHITE);
    if mr.clicked() {
        cfg.any = !cfg.any;
    }
    mr.on_hover_text(
        "Toggle: each press at any input flips the output (push, hold or toggle keys). Any: the output is on while any input is on.",
    );
    small_text(painter, art_pos(32.0, 50.0), s, "MODE", Color32::from_gray(150));
    small_text(painter, art_pos(32.0, 78.0), s, "INPUTS", Color32::from_gray(150));

    // output light
    let led = art_pos(32.0, 166.0);
    art::draw_centered(painter, if on { "led/green-on" } else { "led/off" }, led, s, Color32::WHITE);
    small_text(painter, led + Vec2::new(0.0, 5.0 * s), s, "OUT", Color32::from_gray(150));

    if cfg != orig {
        send_device(state, module_id, cfg.to_json());
    }
}

// ---- command ----

pub fn draw_command(ui: &mut egui::Ui, painter: &egui::Painter, state: &mut AppState, module_id: ModuleId, rect: Rect) {
    let s = rect.height() / apricott_common::module::MODULE_H as f32;
    let Some((uid, raw)) = state.modules.get(module_id).map(|m| (m.uid, m.device_name.clone())) else { return };
    let orig = CommandConfig::parse(&raw);
    let mut cfg = orig.clone();
    // lit for a moment each time the service runs it
    let ran = state.switches_on.contains(&uid);
    let time = ui.ctx().input(|i| i.time);
    let art_pos = |x: f32, y: f32| panel::art_pos(rect, x, y);

    // name or command, click to edit
    let lcd = super::lcd::lcd_rect(rect);
    super::lcd::draw(painter, lcd, cfg.title(), time);
    let lr = ui.interact(lcd, egui::Id::new(("cmd_lcd", module_id)), egui::Sense::click());
    let popup = egui::Id::new(("cmd_edit", module_id));
    let editing = popup.with("edit");
    if lr.clicked() {
        ui.memory_mut(|m| {
            m.data.remove::<CommandConfig>(editing);
            m.toggle_popup(popup);
        });
    }
    let mut saved = None;
    egui::popup_below_widget(ui, popup, &lr, egui::PopupCloseBehavior::CloseOnClickOutside, |ui| {
        ui.set_min_width(360.0);
        saved = command_editor(ui, editing, &cfg);
    });
    if let Some(n) = saved {
        ui.memory_mut(|m| m.close_popup());
        cfg = n;
    }
    let hover = if cfg.cmd_on.trim().is_empty() {
        "Click to set the command".to_string()
    } else if cfg.on_off {
        format!("On: {}\nOff: {}\n\nClick to edit", cfg.cmd_on, if cfg.cmd_off.is_empty() { "(nothing)" } else { &cfg.cmd_off })
    } else {
        format!("{}\n\nClick to edit", cfg.cmd_on)
    };
    lr.on_hover_text(hover);

    // mode
    let mode = Rect::from_center_size(art_pos(32.0, 40.0), Vec2::new(40.0, 14.0) * s);
    let mr = ui.interact(mode, egui::Id::new(("cmd_mode", module_id)), egui::Sense::click());
    panel::draw_button(painter, mode, s, mr.is_pointer_button_down_on(), true, false, if cfg.on_off { "ON/OFF" } else { "PRESS" }, Color32::WHITE);
    if mr.clicked() {
        cfg.on_off = !cfg.on_off;
    }
    mr.on_hover_text(
        "Press: each press at IN runs the command (push and toggle keys both work). On/off: one command when IN turns on, another when it turns off.",
    );
    small_text(painter, art_pos(32.0, 50.0), s, "MODE", Color32::from_gray(150));

    // test: runs the (on) command now
    let test = Rect::from_center_size(art_pos(32.0, 88.0), Vec2::new(30.0, 14.0) * s);
    let (c, _, _) = key_button(ui, painter, egui::Id::new(("cmd_test", module_id)), test, s, false, "TEST", "Run the command now");
    if c && !cfg.cmd_on.trim().is_empty() {
        cfg.test = cfg.test.wrapping_add(1);
    }

    // run light
    let led = art_pos(32.0, 166.0);
    art::draw_centered(painter, if ran { "led/green-on" } else { "led/off" }, led, s, Color32::WHITE);
    small_text(painter, led + Vec2::new(0.0, 5.0 * s), s, "RUN", Color32::from_gray(150));

    if cfg != orig {
        send_device(state, module_id, cfg.to_json());
    }
}

// The command editor popup; the edit in progress is kept in egui memory.
fn command_editor(ui: &mut egui::Ui, id: egui::Id, current: &CommandConfig) -> Option<CommandConfig> {
    let stored: Option<CommandConfig> = ui.memory(|m| m.data.get_temp(id));
    let first = stored.is_none();
    let mut edit = stored.unwrap_or_else(|| current.clone());
    ui.label("Runs with sh -c. $APRICOTT_STATE is on or off.");
    egui::Grid::new(id.with("grid")).num_columns(2).show(ui, |ui| {
        ui.label("Name:");
        ui.add(egui::TextEdit::singleline(&mut edit.name).hint_text("shown on the panel (optional)").desired_width(280.0));
        ui.end_row();
        ui.label(if edit.on_off { "On:" } else { "Press:" });
        let c = ui.add(egui::TextEdit::singleline(&mut edit.cmd_on).hint_text("e.g. playerctl play-pause").desired_width(280.0).code_editor());
        if first {
            c.request_focus();
        }
        ui.end_row();
        ui.label("Off:");
        ui.add_enabled(
            edit.on_off,
            egui::TextEdit::singleline(&mut edit.cmd_off).hint_text("ON/OFF mode only").desired_width(280.0).code_editor(),
        );
        ui.end_row();
    });
    ui.checkbox(&mut edit.on_off, "On/off mode: separate commands for on and off");
    let save = ui.horizontal(|ui| ui.button("Save").clicked());
    if save.inner || ui.input(|i| i.key_pressed(egui::Key::Enter)) {
        ui.memory_mut(|m| m.data.remove::<CommandConfig>(id));
        Some(edit)
    } else {
        ui.memory_mut(|m| m.data.insert_temp(id, edit));
        None
    }
}

// ---- script ----

pub fn draw_script(ui: &mut egui::Ui, painter: &egui::Painter, state: &mut AppState, module_id: ModuleId, rect: Rect) {
    let s = rect.height() / apricott_common::module::MODULE_H as f32;
    let Some((uid, raw)) = state.modules.get(module_id).map(|m| (m.uid, m.device_name.clone())) else { return };
    let orig = ScriptConfig::parse(&raw);
    let mut cfg = orig.clone();
    let time = ui.ctx().input(|i| i.time);
    let art_pos = |x: f32, y: f32| panel::art_pos(rect, x, y);
    // the service sends a Script's output whether it's wired or not
    let props = state.data_props.get(&(uid, control::DATA_JACK)).cloned().unwrap_or_default();
    let get = |id: &str| props.iter().find(|p| p.id == id);
    let output = get("output").filter(|p| !p.value.is_empty() && p.value != "--");
    let status = get("status");

    // live output (the name until there is some), click to edit
    let lcd = super::lcd::lcd_rect(rect);
    super::lcd::draw(painter, lcd, output.map(|p| p.value.as_str()).unwrap_or(cfg.title()), time);
    let lr = ui.interact(lcd, egui::Id::new(("script_lcd", module_id)), egui::Sense::click());
    let popup = egui::Id::new(("script_edit", module_id));
    let editing = popup.with("edit");
    if lr.clicked() {
        ui.memory_mut(|m| {
            m.data.remove::<ScriptConfig>(editing);
            m.toggle_popup(popup);
        });
    }
    let mut saved = None;
    egui::popup_below_widget(ui, popup, &lr, egui::PopupCloseBehavior::CloseOnClickOutside, |ui| {
        ui.set_min_width(380.0);
        saved = script_editor(ui, editing, &cfg);
    });
    if let Some(n) = saved {
        ui.memory_mut(|m| m.close_popup());
        cfg = n;
    }
    let mut hover = if cfg.cmd.trim().is_empty() { "Click to set the command".to_string() } else { format!("{}\n", cfg.cmd) };
    for p in &props {
        hover.push_str(&format!("\n{}: {}", p.id, p.value));
    }
    if !cfg.cmd.trim().is_empty() {
        hover.push_str("\n\nClick to edit");
    }
    lr.on_hover_text(hover);

    // interval: click steps up, right-click down
    let every = Rect::from_center_size(art_pos(32.0, 40.0), Vec2::new(40.0, 14.0) * s);
    let er = ui.interact(every, egui::Id::new(("script_every", module_id)), egui::Sense::click());
    panel::draw_button(painter, every, s, er.is_pointer_button_down_on(), true, false, &cfg.every_text(), Color32::WHITE);
    if er.clicked() {
        cfg.step_every(true);
    }
    if er.secondary_clicked() {
        cfg.step_every(false);
    }
    er.on_hover_text("How often it runs (click: longer, right-click: shorter). MANUAL: only at RUN or a press at IN.");
    small_text(painter, art_pos(32.0, 50.0), s, "EVERY", Color32::from_gray(150));

    // run now
    let run = Rect::from_center_size(art_pos(32.0, 88.0), Vec2::new(30.0, 14.0) * s);
    let (c, _, _) = key_button(ui, painter, egui::Id::new(("script_run", module_id)), run, s, false, "RUN", "Run it now");
    if c && !cfg.cmd.trim().is_empty() {
        cfg.test = cfg.test.wrapping_add(1);
    }

    // the output's level, if it sends one
    if let Some(level) = output.and_then(|p| p.level) {
        let bar = Rect::from_center_size(art_pos(32.0, 124.0), Vec2::new(44.0, 5.0) * s);
        painter.rect_filled(bar, 1.5 * s, Color32::from_gray(30));
        let mut fill = bar;
        fill.set_width(bar.width() * level.clamp(0.0, 1.0));
        painter.rect_filled(fill, 1.5 * s, Color32::from_rgb(240, 160, 60));
        small_text(painter, art_pos(32.0, 129.0), s, "LEVEL", Color32::from_gray(150));
    }

    // status: lit when the last run went fine
    let led = art_pos(32.0, 150.0);
    let ok = status.and_then(|p| p.on).unwrap_or(false);
    art::draw_centered(painter, if ok { "led/green-on" } else { "led/off" }, led, s, Color32::WHITE);
    let st = status.map(|p| p.value.clone()).unwrap_or_else(|| "NOT RUN".into());
    let col = if ok || st == "NOT RUN" { Color32::from_gray(150) } else { Color32::from_rgb(230, 90, 80) };
    small_text(painter, led + Vec2::new(0.0, 5.0 * s), s, &st.chars().take(14).collect::<String>(), col);

    if cfg != orig {
        send_device(state, module_id, cfg.to_json());
    }
}

fn script_editor(ui: &mut egui::Ui, id: egui::Id, current: &ScriptConfig) -> Option<ScriptConfig> {
    let stored: Option<ScriptConfig> = ui.memory(|m| m.data.get_temp(id));
    let first = stored.is_none();
    let mut edit = stored.unwrap_or_else(|| current.clone());
    ui.label("Runs with sh -c; its output goes out of DATA.");
    egui::Grid::new(id.with("grid")).num_columns(2).show(ui, |ui| {
        ui.label("Name:");
        ui.add(egui::TextEdit::singleline(&mut edit.name).hint_text("label for its output (optional)").desired_width(300.0));
        ui.end_row();
        ui.label("Command:");
        let c = ui.add(egui::TextEdit::singleline(&mut edit.cmd).hint_text("e.g. sensors | awk '/Package/ {print $4}'").desired_width(300.0).code_editor());
        if first {
            c.request_focus();
        }
        ui.end_row();
    });
    ui.small("Plain text: the first line is the output, later lines are line2, line3...");
    ui.small(r#"Or JSON: {"text": "42%", "level": 0.42, "on": true, "temp": "54 C"}"#);
    let save = ui.horizontal(|ui| ui.button("Save").clicked());
    if save.inner || ui.input(|i| i.key_pressed(egui::Key::Enter)) {
        ui.memory_mut(|m| m.data.remove::<ScriptConfig>(id));
        Some(edit)
    } else {
        ui.memory_mut(|m| m.data.insert_temp(id, edit));
        None
    }
}

// ---- system ----

pub fn draw_system(ui: &mut egui::Ui, painter: &egui::Painter, state: &mut AppState, module_id: ModuleId, rect: Rect) {
    let s = rect.height() / apricott_common::module::MODULE_H as f32;
    let Some((uid, raw)) = state.modules.get(module_id).map(|m| (m.uid, m.device_name.clone())) else { return };
    let orig = SystemConfig::parse(&raw);
    let mut cfg = orig.clone();
    let time = ui.ctx().input(|i| i.time);
    let art_pos = |x: f32, y: f32| panel::art_pos(rect, x, y);
    // the service sends a System module's values whether it's wired or not
    let props = state.data_props.get(&(uid, control::DATA_JACK)).cloned().unwrap_or_default();
    let get = |id: &str| props.iter().find(|p| p.id == id);
    let val = |id: &str| get(id).map(|p| p.value.clone()).unwrap_or_else(|| "--".into());

    // a summary that scrolls, click for settings
    let lcd = super::lcd::lcd_rect(rect);
    let summary = format!("CPU {} MEM {} {}", val("cpu"), val("mem"), val("cpu_temp"));
    super::lcd::draw(painter, lcd, &summary, time);
    let lr = ui.interact(lcd, egui::Id::new(("sys_lcd", module_id)), egui::Sense::click());
    let popup = egui::Id::new(("sys_edit", module_id));
    let editing = popup.with("edit");
    if lr.clicked() {
        ui.memory_mut(|m| {
            m.data.remove::<SystemConfig>(editing);
            m.toggle_popup(popup);
        });
    }
    let mut saved = None;
    egui::popup_below_widget(ui, popup, &lr, egui::PopupCloseBehavior::CloseOnClickOutside, |ui| {
        ui.set_min_width(300.0);
        saved = system_editor(ui, editing, &cfg);
    });
    if let Some(n) = saved {
        ui.memory_mut(|m| m.close_popup());
        cfg = n;
    }
    let mut hover = String::new();
    for p in &props {
        hover.push_str(&format!("{} ({}): {}\n", p.label, p.id, p.value));
    }
    hover.push_str("\nClick to pick the disk and network interface");
    lr.on_hover_text(hover);

    // sample interval
    let every = Rect::from_center_size(art_pos(32.0, 40.0), Vec2::new(40.0, 14.0) * s);
    let er = ui.interact(every, egui::Id::new(("sys_every", module_id)), egui::Sense::click());
    panel::draw_button(painter, every, s, er.is_pointer_button_down_on(), true, false, &format!("{} S", cfg.every()), Color32::WHITE);
    if er.clicked() {
        cfg.step_every(true);
    }
    if er.secondary_clicked() {
        cfg.step_every(false);
    }
    er.on_hover_text("How often it samples (click: longer, right-click: shorter)");
    small_text(painter, art_pos(32.0, 50.0), s, "EVERY", Color32::from_gray(150));

    // CPU, memory and CPU temperature bars
    for (i, (id, name)) in [("cpu", "CPU"), ("mem", "MEM"), ("cpu_temp", "TEMP")].into_iter().enumerate() {
        let y = 66.0 + 22.0 * i as f32;
        small_text(painter, art_pos(32.0, y), s, &format!("{name} {}", val(id)), Color32::from_gray(170));
        let bar = Rect::from_center_size(art_pos(32.0, y + 10.0), Vec2::new(44.0, 4.0) * s);
        painter.rect_filled(bar, 1.5 * s, Color32::from_gray(30));
        if let Some(level) = get(id).and_then(|p| p.level) {
            let mut fill = bar;
            fill.set_width(bar.width() * level.clamp(0.0, 1.0));
            painter.rect_filled(fill, 1.5 * s, Color32::from_rgb(240, 160, 60));
        }
    }

    if cfg != orig {
        send_device(state, module_id, cfg.to_json());
    }
}

fn system_editor(ui: &mut egui::Ui, id: egui::Id, current: &SystemConfig) -> Option<SystemConfig> {
    let stored: Option<SystemConfig> = ui.memory(|m| m.data.get_temp(id));
    let first = stored.is_none();
    let mut edit = stored.unwrap_or_else(|| current.clone());
    egui::Grid::new(id.with("grid")).num_columns(2).show(ui, |ui| {
        ui.label("Disk:");
        let d = ui.add(egui::TextEdit::singleline(&mut edit.disk).hint_text("/ (a mount point)").desired_width(200.0));
        if first {
            d.request_focus();
        }
        ui.end_row();
        ui.label("Network:");
        ui.add(egui::TextEdit::singleline(&mut edit.net).hint_text("all physical (or e.g. eno2)").desired_width(200.0));
        ui.end_row();
    });
    let save = ui.horizontal(|ui| ui.button("Save").clicked());
    if save.inner || ui.input(|i| i.key_pressed(egui::Key::Enter)) {
        ui.memory_mut(|m| m.data.remove::<SystemConfig>(id));
        Some(edit)
    } else {
        ui.memory_mut(|m| m.data.insert_temp(id, edit));
        None
    }
}

// ---- gpu ----

pub fn draw_gpu(ui: &mut egui::Ui, painter: &egui::Painter, state: &mut AppState, module_id: ModuleId, rect: Rect) {
    let s = rect.height() / apricott_common::module::MODULE_H as f32;
    let Some((uid, raw)) = state.modules.get(module_id).map(|m| (m.uid, m.device_name.clone())) else { return };
    let orig = GpuConfig::parse(&raw);
    let mut cfg = orig.clone();
    let time = ui.ctx().input(|i| i.time);
    let art_pos = |x: f32, y: f32| panel::art_pos(rect, x, y);
    let props = state.data_props.get(&(uid, control::DATA_JACK)).cloned().unwrap_or_default();
    let get = |id: &str| props.iter().find(|p| p.id == id);
    let val = |id: &str| get(id).map(|p| p.value.clone()).unwrap_or_else(|| "--".into());

    // a summary that scrolls (or why there is none), click to pick the GPU
    let lcd = super::lcd::lcd_rect(rect);
    let found = get("name").and_then(|p| p.on).unwrap_or(false);
    let summary = if found || get("name").is_none() {
        format!("GPU {} {} {}", val("gpu"), val("gpu_temp"), val("power"))
    } else {
        val("name")
    };
    super::lcd::draw(painter, lcd, &summary, time);
    let lr = ui.interact(lcd, egui::Id::new(("gpu_lcd", module_id)), egui::Sense::click());
    let popup = egui::Id::new(("gpu_pick", module_id));
    if lr.clicked() {
        ui.memory_mut(|m| m.toggle_popup(popup));
    }
    egui::popup_below_widget(ui, popup, &lr, egui::PopupCloseBehavior::CloseOnClickOutside, |ui| {
        ui.set_min_width(220.0);
        ui.horizontal(|ui| {
            ui.label("GPU number:");
            let mut n = cfg.index + 1;
            if ui.add(egui::DragValue::new(&mut n).range(1..=8)).changed() {
                cfg.index = n - 1;
            }
        });
        ui.small("NVIDIA cards first, in driver order, then AMD ones.");
    });
    let mut hover = String::new();
    for p in &props {
        hover.push_str(&format!("{} ({}): {}\n", p.label, p.id, p.value));
    }
    hover.push_str("\nClick to pick the GPU");
    lr.on_hover_text(hover);

    let every = Rect::from_center_size(art_pos(32.0, 40.0), Vec2::new(40.0, 14.0) * s);
    let er = ui.interact(every, egui::Id::new(("gpu_every", module_id)), egui::Sense::click());
    panel::draw_button(painter, every, s, er.is_pointer_button_down_on(), true, false, &format!("{} S", cfg.every()), Color32::WHITE);
    if er.clicked() {
        cfg.step_every(true);
    }
    if er.secondary_clicked() {
        cfg.step_every(false);
    }
    er.on_hover_text("How often it samples (click: longer, right-click: shorter)");
    small_text(painter, art_pos(32.0, 50.0), s, "EVERY", Color32::from_gray(150));

    for (i, (id, name)) in [("gpu", "GPU"), ("vram", "VRAM"), ("gpu_temp", "TEMP")].into_iter().enumerate() {
        let y = 66.0 + 22.0 * i as f32;
        small_text(painter, art_pos(32.0, y), s, &format!("{name} {}", val(id)), Color32::from_gray(170));
        let bar = Rect::from_center_size(art_pos(32.0, y + 10.0), Vec2::new(44.0, 4.0) * s);
        painter.rect_filled(bar, 1.5 * s, Color32::from_gray(30));
        if let Some(level) = get(id).and_then(|p| p.level) {
            let mut fill = bar;
            fill.set_width(bar.width() * level.clamp(0.0, 1.0));
            painter.rect_filled(fill, 1.5 * s, Color32::from_rgb(240, 160, 60));
        }
    }

    if cfg != orig {
        send_device(state, module_id, cfg.to_json());
    }
}
