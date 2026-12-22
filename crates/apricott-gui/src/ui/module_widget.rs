use apricott_common::control::AbNames;
use apricott_common::id::ModuleId;
use apricott_common::module::AudioKind;
use crate::art;
use crate::state::AppState;
use crate::ui::jack_widget;

pub fn draw_module(
    ui: &mut egui::Ui,
    painter: &egui::Painter,
    state: &mut AppState,
    module_id: ModuleId,
    slot_rect: egui::Rect,
) {
    // copy out first for the borrow checker
    let (type_name, jacks_info, audio_kind, size) = {
        let module = match state.modules.get(module_id) {
            Some(m) => m,
            None => return,
        };

        let type_name = module.type_name.clone();
        let jacks_info: Vec<_> = module
            .jacks
            .iter()
            .map(|j| (j.id, j.kind, j.label.clone(), j.offset, j.jack_style, j.jack_id_num, j.signal))
            .collect();

        (type_name, jacks_info, module.audio_kind, module.size)
    };
    // screen px per base px
    let scale = slot_rect.height() / size[1] as f32;
    let board = matches!(audio_kind, AudioKind::ControlBoard | AudioKind::DeckPage);
    let extra = state.modules.get(module_id).map_or(0, |m| state.gutter_extra(m));

    // open gutters make the faceplate taller: their strips go in, what's below moves down
    let plate = egui::Rect::from_min_max(slot_rect.min, slot_rect.max + egui::vec2(0.0, extra as f32 * scale));
    super::panel::draw_panel_sized(painter, plate, scale, egui::Color32::WHITE, false);
    if !board {
        super::panel::draw_lcd_window(painter, super::lcd::lcd_rect(slot_rect), scale, egui::Color32::WHITE);
    }
    pair_marks(
        painter,
        slot_rect,
        scale,
        jacks_info.iter().filter(|j| j.6 == apricott_common::jack::SignalKind::Audio).map(|j| (j.5, j.1, j.3)),
        egui::Color32::WHITE,
    );

    // device / app picker
    if matches!(
        audio_kind,
        AudioKind::HardwareOutput | AudioKind::HardwareInput | AudioKind::AppSource | AudioKind::AppSink
    ) {
        draw_device_selector(ui, state, module_id, slot_rect, audio_kind);
    }

    draw_decor(painter, audio_kind, slot_rect);
    match audio_kind {
        AudioKind::VirtualMic | AudioKind::VirtualOutput => draw_rename_lcd(ui, state, module_id, slot_rect, audio_kind),
        AudioKind::Switch => draw_switch(ui, painter, state, module_id, slot_rect, &type_name),
        AudioKind::ControlBoard => super::control_panels::draw_board(ui, painter, state, module_id, slot_rect, scale),
        AudioKind::HotkeyDetector => super::control_panels::draw_detector(ui, painter, state, module_id, slot_rect),
        AudioKind::CompositeController => super::control_panels::draw_composite(ui, painter, state, module_id, slot_rect),
        AudioKind::AbRouter => super::control_panels::draw_router(ui, painter, state, module_id, slot_rect),
        AudioKind::ControlMerge => super::control_panels::draw_merge(ui, painter, state, module_id, slot_rect),
        AudioKind::Command => super::control_panels::draw_command(ui, painter, state, module_id, slot_rect),
        AudioKind::Script => super::control_panels::draw_script(ui, painter, state, module_id, slot_rect),
        AudioKind::System => super::control_panels::draw_system(ui, painter, state, module_id, slot_rect),
        AudioKind::Gpu => super::control_panels::draw_gpu(ui, painter, state, module_id, slot_rect),
        AudioKind::StreamDeck => super::deck_panels::draw_deck(ui, painter, state, module_id, slot_rect),
        AudioKind::DeckPage => super::deck_panels::draw_page(ui, painter, state, module_id, slot_rect, scale),
        _ if type_name == "Amplifier" => draw_gain_knob(ui, painter, state, module_id, slot_rect),
        _ => {}
    }
    if type_name != "Amplifier" && !matches!(
        audio_kind,
        AudioKind::HardwareOutput
            | AudioKind::HardwareInput
            | AudioKind::AppSource
            | AudioKind::AppSink
            | AudioKind::VirtualMic
            | AudioKind::VirtualOutput
            | AudioKind::Switch
            | AudioKind::ControlBoard
            | AudioKind::HotkeyDetector
            | AudioKind::CompositeController
            | AudioKind::AbRouter
            | AudioKind::ControlMerge
            | AudioKind::Command
            | AudioKind::Script
            | AudioKind::System
            | AudioKind::Gpu
            | AudioKind::StreamDeck
            | AudioKind::DeckPage
    ) {
        let time = ui.ctx().input(|i| i.time);
        super::lcd::draw(painter, super::lcd::lcd_rect(slot_rect), &lcd_name(&type_name, audio_kind), time);
    }

    // unplugged or closed is greyed out but still usable
    let offline = state.modules.get(module_id).is_some_and(|m| state.offline.contains(&m.uid));
    if offline {
        art::draw(painter, "module/offline-overlay", slot_rect, egui::Color32::WHITE);
        let h = plate_height(slot_rect);
        let badge = egui::Rect::from_center_size(
            egui::pos2(slot_rect.center().x, slot_rect.min.y + 80.0 * scale),
            egui::vec2(slot_rect.width() - 10.0, h),
        );
        painter.text(
            badge.center(),
            egui::Align2::CENTER_CENTER,
            "DISCONNECTED",
            egui::FontId::proportional(h * 0.55),
            egui::Color32::from_gray(190),
        );
    }

    gutter_tab(ui, painter, state, module_id, slot_rect, plate, scale);

    for (jack_id, jack_kind, label, offset, jack_style, _, signal) in jacks_info {
        let o = apricott_common::module::jack_offset(offset);
        let jack_pos = egui::pos2(slot_rect.min.x + o[0] * scale, slot_rect.min.y + o[1] * scale);
        let edge = if signal == apricott_common::jack::SignalKind::Data { crate::state::edge_of(o[0], size[0]) } else { 0 };
        jack_widget::draw_jack(
            ui, painter, state, jack_id, jack_kind, &label, jack_pos, scale,
            &type_name, jack_style, signal, edge,
        );
    }
}

// pull tab at the module's foot, shown on hover: opens or closes its cable gutter,
// or with several, a list to pick which are open
fn gutter_tab(ui: &mut egui::Ui, painter: &egui::Painter, state: &mut AppState, module_id: ModuleId, rect: egui::Rect, plate: egui::Rect, scale: f32) {
    let Some(m) = state.modules.get(module_id) else { return };
    let (uid, defs) = (m.uid, crate::registry::gutter_defs(&m.type_name));
    if defs.is_empty() {
        return;
    }
    let popup = egui::Id::new(("gutter_menu", module_id));
    let menu_open = ui.memory(|mem| mem.is_popup_open(popup));
    let busy = !matches!(state.drag_state, crate::state::DragState::Idle)
        || state.cable_interaction.is_dragging()
        || state.decor.drag.is_some()
        || state.box_select.is_some();
    if !menu_open && (busy || !ui.rect_contains_pointer(plate)) {
        return;
    }
    let open: Vec<bool> = (0..defs.len()).map(|g| state.decor.gutter_open(uid, g)).collect();
    let all_open = open.iter().all(|o| *o);
    // in the blank strip along the module's own foot (under any gutters that open
    // inside it, above one that opens below it), between the screws
    let shifts = state.decor.gutter_shifts(uid, defs);
    let h = rect.height() / scale;
    let foot = rect.min.y + (h + shifts.iter().filter(|(y, _)| *y < h).map(|(_, a)| a).sum::<f32>()) * scale;
    let tab = egui::Rect::from_center_size(egui::pos2(rect.center().x, foot - 4.5 * scale), egui::vec2(28.0, 7.0) * scale);
    let resp = ui.interact(tab, egui::Id::new(("gutter_tab", module_id)), egui::Sense::click());
    let hot = resp.hovered() || menu_open;
    painter.rect_filled(tab, 2.0 * scale, if hot { egui::Color32::from_rgb(40, 44, 54) } else { egui::Color32::from_rgb(52, 58, 70) });
    painter.rect_stroke(tab, 2.0 * scale, egui::Stroke::new(0.6 * scale, egui::Color32::from_rgb(16, 17, 21)), egui::StrokeKind::Inside);
    // chevron: down to open, up to close (all open)
    let c = tab.center();
    let (w, hh) = (4.0 * scale, if all_open { -1.6 } else { 1.6 } * scale);
    let col = if hot { egui::Color32::from_rgb(255, 176, 72) } else { egui::Color32::from_gray(190) };
    let stroke = egui::Stroke::new(1.0 * scale, col);
    painter.line_segment([c + egui::vec2(-w, -hh), c + egui::vec2(0.0, hh)], stroke);
    painter.line_segment([c + egui::vec2(0.0, hh), c + egui::vec2(w, -hh)], stroke);
    if defs.len() == 1 {
        if resp.clicked() {
            state.toggle_gutters(&[module_id]);
        }
        resp.on_hover_text(if all_open { "Close the cable gutter (G)" } else { "Open a cable gutter: drop clips in it (or double-click it) to run cables along this module (G)" });
        return;
    }
    if resp.clicked() {
        ui.memory_mut(|mem| mem.toggle_popup(popup));
    }
    let mut set: Option<(Option<usize>, bool)> = None;
    egui::popup_below_widget(ui, popup, &resp, egui::PopupCloseBehavior::CloseOnClickOutside, |ui| {
        ui.set_min_width(170.0);
        ui.label("Cable gutters");
        for (g, d) in defs.iter().enumerate() {
            let mut on = open[g];
            let label = format!("{}  ({}-slot clips)", d.name, d.slots);
            if ui.checkbox(&mut on, label).changed() {
                set = Some((Some(g), on));
            }
        }
        ui.horizontal(|ui| {
            if ui.button("Open all").clicked() {
                set = Some((None, true));
            }
            if ui.button("Close all").clicked() {
                set = Some((None, false));
            }
        });
    });
    if let Some((g, on)) = set {
        state.set_gutter(module_id, g, on);
    }
    if !menu_open {
        resp.on_hover_text("Cable gutters: choose which are open, then drop clips in them or double-click one (G opens or closes them all)");
    }
}

fn draw_device_selector(
    ui: &mut egui::Ui,
    state: &mut AppState,
    module_id: ModuleId,
    slot_rect: egui::Rect,
    audio_kind: AudioKind,
) {
    let current_device = state
        .modules
        .get(module_id)
        .map(|m| m.device_name.clone())
        .unwrap_or_else(|| "default".into());

    // lists come live from the service
    // a chosen app stays listed while it's closed
    let app_choices: Vec<(String, String)>;
    let devices = match audio_kind {
        AudioKind::HardwareOutput => &state.alsa_playback_devices,
        AudioKind::HardwareInput => &state.alsa_capture_devices,
        _ => {
            let mut v: Vec<(String, String)> = Vec::new();
            if current_device.is_empty() || current_device == "default" {
                v.push(("default".into(), "Choose an app".into()));
            } else if !state.app_list.iter().any(|(m, _)| *m == current_device) {
                let label = state
                    .modules
                    .get(module_id)
                    .map(|m| m.device_label.clone())
                    .filter(|l| !l.is_empty())
                    .unwrap_or_else(|| current_device.clone());
                v.push((current_device.clone(), format!("{label} (not running)")));
            }
            v.extend(state.app_list.iter().cloned());
            app_choices = v;
            &app_choices
        }
    };
    let display_name = devices
        .iter()
        .find(|(name, _)| *name == current_device)
        .map(|(_, desc)| desc.clone())
        .unwrap_or_else(|| current_device.clone());
    let devices_clone: Vec<(String, String)> = devices.clone();
    // the card's ports (Microphone, Line In...), "" = Automatic
    let chosen_port = state.modules.get(module_id).map(|m| m.device_port.clone()).unwrap_or_default();
    let card = if audio_kind == AudioKind::HardwareInput { state.input_ports.iter().find(|d| d.device == current_device) } else { None };
    let active_port = card.and_then(|d| d.active.clone());
    let mut ports: Vec<apricott_common::ipc::PortInfo> = card.map(|d| d.ports.clone()).unwrap_or_default();
    // a saved port stays listed while its card is away, so it can go back to Automatic
    if !chosen_port.is_empty() && !ports.iter().any(|p| p.name == chosen_port) {
        ports.push(apricott_common::ipc::PortInfo { name: chosen_port.clone(), description: format!("{chosen_port} (not available)"), available: None });
    }
    if ports.len() < 2 && chosen_port.is_empty() {
        ports.clear();
    }

    // click the LCD to open the list
    let lcd = super::lcd::lcd_rect(slot_rect);
    let response = ui.interact(lcd, egui::Id::new(("lcd", module_id)), egui::Sense::click());
    let time = ui.ctx().input(|i| i.time);
    super::lcd::draw(ui.painter(), lcd, &display_name, time);
    if response.hovered() {
        ui.painter().rect_stroke(lcd.expand(1.0), 2.0, egui::Stroke::new(1.0_f32, egui::Color32::from_rgb(255, 176, 72)), egui::StrokeKind::Outside);
    }
    let popup_id = egui::Id::new(("device_sel", module_id));
    if response.clicked() {
        ui.memory_mut(|m| m.toggle_popup(popup_id));
    }
    let mut new_device: Option<String> = None;
    let mut new_port: Option<String> = None;
    egui::popup_below_widget(ui, popup_id, &response, egui::PopupCloseBehavior::CloseOnClick, |ui| {
        ui.set_min_width(220.0);
        for (device_name, description) in &devices_clone {
            if ui.selectable_label(*device_name == current_device, description).clicked() {
                new_device = Some(device_name.clone());
            }
        }
        if !ports.is_empty() {
            ui.separator();
            ui.label("Port:");
            if ui.selectable_label(chosen_port.is_empty(), "Automatic").clicked() {
                new_port = Some(String::new());
            }
            for p in &ports {
                let mut text = p.description.clone();
                if p.available == Some(false) {
                    text.push_str(" (unplugged)");
                }
                // the card's real port, when it isn't the one chosen
                if active_port.as_deref() == Some(p.name.as_str()) && p.name != chosen_port {
                    text.push_str(" (in use)");
                }
                if ui.selectable_label(p.name == chosen_port, text).clicked() {
                    new_port = Some(p.name.clone());
                }
            }
        }
    });

    if let Some(port) = new_port.filter(|p| *p != chosen_port) {
        if let Some(module) = state.modules.get_mut(module_id) {
            module.device_port = port.clone();
        }
        if let Some(uid) = state.modules.get(module_id).map(|m| m.uid) {
            state.send_ipc_cmd(apricott_common::ipc::ClientMessage::SetDevicePort { uid, port });
        }
    }

    if let Some(new_device) = new_device.filter(|d| *d != current_device) {
        // keep the app's name for when it's closed
        let label = match audio_kind {
            AudioKind::HardwareOutput | AudioKind::HardwareInput => String::new(),
            _ => state.app_list.iter().find(|(m, _)| *m == new_device).map(|(_, l)| l.clone()).unwrap_or_default(),
        };
        if let Some(module) = state.modules.get_mut(module_id) {
            module.device_name = new_device.clone();
            module.device_label = label.clone();
            // a port belongs to its card
            module.device_port.clear();
        }
        if let Some(uid) = state.modules.get(module_id).map(|m| m.uid) {
            state.send_ipc_cmd(apricott_common::ipc::ClientMessage::SetDeviceAt { uid, device_name: new_device, device_label: label });
        }
    }
}

// headphones for playback, mic for recording
fn draw_io_icon(painter: &egui::Painter, c: egui::Pos2, r: f32, headphones: bool) {
    // 28x28 in the art, drawn for r = 10
    let name = if headphones { "icon/headphones" } else { "icon/microphone" };
    art::draw_centered(painter, name, c, r / 10.0, egui::Color32::WHITE);
}

fn plate_height(module_rect: egui::Rect) -> f32 {
    (module_rect.width() * 0.13).clamp(14.0, 32.0)
}

/// Screen px per base px for a module drawn in `rect`.
pub fn module_scale(rect: egui::Rect) -> f32 {
    rect.height() / apricott_common::module::MODULE_H as f32
}

/// Playback/recording icon above the jacks, plus the name plate.
pub fn draw_decor(painter: &egui::Painter, audio_kind: AudioKind, rect: egui::Rect) {
    let scale = module_scale(rect);
    let icon = match audio_kind {
        AudioKind::HardwareOutput | AudioKind::ApricottOutput | AudioKind::AppSource | AudioKind::VirtualOutput => Some(true),
        AudioKind::HardwareInput | AudioKind::ApricottInput | AudioKind::AppSink | AudioKind::VirtualMic => Some(false),
        _ => None,
    };
    if let Some(headphones) = icon {
        let c = egui::pos2(rect.center().x, rect.min.y + 55.0 * scale);
        draw_io_icon(painter, c, 13.0 * scale, headphones);
    }
}

/// A module drawn without interaction, for catalog previews.
pub fn draw_preview(
    painter: &egui::Painter,
    sprites: &crate::sprite::SpriteCache,
    module_type: &apricott_common::module::ModuleType,
    rect: egui::Rect,
    tint: egui::Color32,
) {
    let scale = rect.height() / module_type.size[1] as f32;
    let _ = sprites;
    let board = matches!(module_type.audio_kind, AudioKind::ControlBoard | AudioKind::DeckPage);
    super::panel::draw_panel_sized(painter, rect, scale, tint, !board);
    let audio = |j: &&apricott_common::jack::JackDef| j.signal == apricott_common::jack::SignalKind::Audio;
    pair_marks(painter, rect, scale, module_type.jack_defs.iter().filter(audio).map(|j| (j.jack_id, j.kind, j.offset)), tint);
    draw_decor(painter, module_type.audio_kind, rect);
    if module_type.audio_kind == AudioKind::DeckPage {
        super::deck_panels::page_preview(painter, module_type, rect, scale, tint);
    } else if board {
        super::control_panels::board_preview(painter, module_type, rect, scale, tint);
    } else {
        super::lcd::draw(painter, super::lcd::lcd_rect(rect), &lcd_name(&module_type.name, module_type.audio_kind), 0.0);
    }
    for j in &module_type.jack_defs {
        let o = apricott_common::module::jack_offset(j.offset);
        let c = egui::pos2(rect.min.x + o[0] * scale, rect.min.y + o[1] * scale);
        if j.signal == apricott_common::jack::SignalKind::Control {
            super::panel::draw_control_socket(painter, c, 12.0 * scale, j.kind, tint);
        } else if j.signal == apricott_common::jack::SignalKind::Data && crate::state::edge_of(o[0], module_type.size[0]) != 0 {
            super::panel::draw_edge_socket(painter, c, 12.0 * scale, crate::state::edge_of(o[0], module_type.size[0]), j.kind, tint);
        } else if j.signal == apricott_common::jack::SignalKind::Data {
            super::panel::draw_data_socket(painter, c, 12.0 * scale, j.kind, tint);
        } else {
            super::panel::draw_socket(painter, c, 12.0 * scale, j.kind, tint);
        }
        jack_widget::draw_jack_label(painter, c, scale, &j.label);
    }
}

// bar between side-by-side stereo pairs (1+2, 3+4, ...)
fn pair_marks(
    painter: &egui::Painter,
    rect: egui::Rect,
    scale: f32,
    jacks: impl Iterator<Item = (u8, apricott_common::jack::JackKind, [f32; 2])>,
    tint: egui::Color32,
) {
    let at = |off: [f32; 2]| {
        let o = apricott_common::module::jack_offset(off);
        egui::pos2(rect.min.x + o[0] * scale, rect.min.y + o[1] * scale)
    };
    let all: Vec<_> = jacks.collect();
    for (n, k, off) in &all {
        if n % 2 == 0 {
            continue;
        }
        if let Some((_, _, off2)) = all.iter().find(|(m, k2, _)| *m == n + 1 && k2 == k) {
            let (a, b) = (at(*off), at(*off2));
            if (a.y - b.y).abs() < 1.0 {
                super::panel::draw_pair_mark(painter, a, b, 12.0 * scale, tint);
            }
        }
    }
}

// LCD text when there's no device or app to choose
fn lcd_name(type_name: &str, kind: AudioKind) -> String {
    match kind {
        AudioKind::ApricottOutput => "Apricott Out".into(),
        AudioKind::ApricottInput => "Apricott In".into(),
        AudioKind::VirtualMic => "Virtual Mic".into(),
        AudioKind::VirtualOutput => "Virtual Output".into(),
        _ => type_name.to_string(),
    }
}

pub(crate) fn send_device(state: &mut AppState, module_id: ModuleId, value: String) {
    if let Some(m) = state.modules.get_mut(module_id) {
        m.device_name = value.clone();
    }
    if let Some(uid) = state.modules.get(module_id).map(|m| m.uid) {
        state.send_ipc_cmd(apricott_common::ipc::ClientMessage::SetDeviceAt { uid, device_name: value, device_label: String::new() });
    }
}

// click the LCD to rename a virtual device
fn draw_rename_lcd(ui: &mut egui::Ui, state: &mut AppState, module_id: ModuleId, rect: egui::Rect, kind: AudioKind) {
    let current = state.modules.get(module_id).map(|m| m.device_name.clone()).unwrap_or_default();
    let shown = if current.trim().is_empty() || current == "default" { lcd_name("", kind) } else { current.clone() };
    let lcd = super::lcd::lcd_rect(rect);
    let response = ui.interact(lcd, egui::Id::new(("lcd", module_id)), egui::Sense::click());
    let time = ui.ctx().input(|i| i.time);
    super::lcd::draw(ui.painter(), lcd, &shown, time);
    let popup_id = egui::Id::new(("rename", module_id));
    if response.clicked() {
        state.rename_text = shown.clone();
        ui.memory_mut(|m| m.toggle_popup(popup_id));
    }
    let mut commit = None;
    egui::popup_below_widget(ui, popup_id, &response, egui::PopupCloseBehavior::CloseOnClickOutside, |ui| {
        ui.set_min_width(220.0);
        ui.label("Device name (shown in apps):");
        let edit = ui.text_edit_singleline(&mut state.rename_text);
        edit.request_focus();
        if ui.button("Rename").clicked() || ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            commit = Some(state.rename_text.trim().to_string());
        }
    });
    if let Some(name) = commit.filter(|n| !n.is_empty() && *n != current) {
        send_device(state, module_id, name);
        ui.memory_mut(|m| m.close_popup());
    }
}

// switch button and status light
fn draw_switch(ui: &mut egui::Ui, painter: &egui::Painter, state: &mut AppState, module_id: ModuleId, rect: egui::Rect, type_name: &str) {
    let scale = module_scale(rect);
    let Some(uid) = state.modules.get(module_id).map(|m| m.uid) else { return };
    let on = state.switches_on.contains(&uid);
    let gate = type_name == "Key Gate";

    let lcd = super::lcd::lcd_rect(rect);
    if gate {
        super::lcd::draw(painter, lcd, type_name, ui.ctx().input(|i| i.time));
    } else {
        draw_switch_names(ui, painter, state, module_id, lcd, type_name, on);
    }

    // button + light
    let center = egui::pos2(rect.center().x, rect.min.y + 85.0 * scale);
    let btn = egui::Rect::from_center_size(center, egui::vec2(30.0 * scale, 30.0 * scale));
    let resp = ui.interact(btn, egui::Id::new(("switch_btn", module_id)), egui::Sense::click_and_drag());
    let pressed_now = resp.is_pointer_button_down_on();
    art::draw_centered(painter, if pressed_now { "switch/big-button-pressed" } else { "switch/big-button" }, center, scale, egui::Color32::WHITE);
    let led = center + egui::vec2(0.0, -24.0 * scale);
    if gate {
        art::draw_centered(painter, if on { "led/green-on" } else { "led/off" }, led, scale, egui::Color32::WHITE);
    } else {
        // A / B lights
        for (i, label) in ["A", "B"].iter().enumerate() {
            let p = led + egui::vec2((i as f32 - 0.5) * 22.0 * scale, 0.0);
            let active = (i == 1) == on;
            art::draw_centered(painter, if active { "led/green-on" } else { "led/off" }, p, scale, egui::Color32::WHITE);
            painter.text(p + egui::vec2(0.0, 6.0 * scale), egui::Align2::CENTER_TOP, *label, egui::FontId::proportional(6.0 * scale), egui::Color32::from_gray(200));
        }
    }
    if ui.input(|i| i.pointer.any_pressed()) && resp.hovered() {
        state.send_ipc_cmd(apricott_common::ipc::ClientMessage::SetSwitch { uid, on: true });
    }
}

// the display shows the active side's name once the sides are named; click it to name them
fn draw_switch_names(ui: &mut egui::Ui, painter: &egui::Painter, state: &mut AppState, module_id: ModuleId, lcd: egui::Rect, type_name: &str, on: bool) {
    let time = ui.ctx().input(|i| i.time);
    let names = state.modules.get(module_id).map(|m| AbNames::parse(&m.device_name)).unwrap_or_default();
    super::lcd::draw(painter, lcd, &if names.any() { names.side(on) } else { type_name.to_string() }, time);
    let lr = ui.interact(lcd, egui::Id::new(("switch_lcd", module_id)), egui::Sense::click());
    let popup = egui::Id::new(("switch_names", module_id));
    if lr.clicked() {
        state.ab_names_edit = None;
        ui.memory_mut(|m| m.toggle_popup(popup));
    }
    let mut new_names = None;
    egui::popup_below_widget(ui, popup, &lr, egui::PopupCloseBehavior::CloseOnClickOutside, |ui| {
        ui.set_min_width(240.0);
        new_names = ab_names_editor(ui, &mut state.ab_names_edit, &names);
    });
    if let Some(n) = new_names {
        ui.memory_mut(|m| m.close_popup());
        if n != names {
            send_device(state, module_id, n.to_json());
        }
    }
    lr.on_hover_text("Click to name sides A and B");
}

// boxes for both side names; returns them on Save or Enter
pub(crate) fn ab_names_editor(ui: &mut egui::Ui, edit: &mut Option<AbNames>, current: &AbNames) -> Option<AbNames> {
    let first = edit.is_none();
    let names = edit.get_or_insert_with(|| current.clone());
    ui.label("Side names, shown instead of A and B:");
    egui::Grid::new("ab_names").num_columns(2).show(ui, |ui| {
        ui.label("A:");
        let a = ui.text_edit_singleline(&mut names.name_a);
        if first {
            a.request_focus();
        }
        ui.end_row();
        ui.label("B:");
        ui.text_edit_singleline(&mut names.name_b);
        ui.end_row();
    });
    let save = ui.horizontal(|ui| {
        let save = ui.button("Save").clicked();
        if ui.button("Clear").on_hover_text("Clear both names").clicked() {
            *names = AbNames::default();
        }
        save
    });
    if save.inner || ui.input(|i| i.key_pressed(egui::Key::Enter)) {
        edit.take()
    } else {
        None
    }
}

// gain knob 0-200%, double-click = 100%
fn draw_gain_knob(ui: &mut egui::Ui, painter: &egui::Painter, state: &mut AppState, module_id: ModuleId, rect: egui::Rect) {
    let scale = module_scale(rect);
    let gain = state
        .modules
        .get(module_id)
        .and_then(|m| m.device_name.trim().parse::<f32>().ok())
        .filter(|g| g.is_finite())
        .unwrap_or(1.0)
        .clamp(0.0, 2.0);
    let time = ui.ctx().input(|i| i.time);
    super::lcd::draw(painter, super::lcd::lcd_rect(rect), &format!("GAIN {:.0}%", gain * 100.0), time);

    // moves down past a gutter opened above it (the one under the inputs)
    let c = egui::pos2(rect.center().x, rect.min.y + crate::state::shifted_y(140.0, &state.module_shifts(module_id)) * scale);
    let r = 20.0 * scale;
    let (a0, a1) = (-225.0_f32.to_radians(), 45.0_f32.to_radians()); // 7 to 5 o'clock
    let angle = |v: f32| a0 + (a1 - a0) * (v / 2.0);
    // ticks every 20%, longer at 0 / 100 / 200
    for i in 0..=10 {
        let v = i as f32 * 0.2;
        super::panel::draw_tick(painter, c, r, angle(v), i == 0 || i == 5 || i == 10, v <= gain + 0.001, scale, egui::Color32::WHITE);
    }
    for (v, label) in [(0.0, "0"), (1.0, "100"), (2.0, "200")] {
        let d = egui::vec2(angle(v).cos(), angle(v).sin());
        painter.text(c + d * (r + 15.0 * scale), egui::Align2::CENTER_CENTER, label, egui::FontId::proportional(5.0 * scale), egui::Color32::from_gray(170));
    }
    super::panel::draw_knob_body(painter, c, r, angle(gain), egui::Color32::WHITE);

    let resp = ui.interact(
        egui::Rect::from_center_size(c, egui::vec2(r * 2.4, r * 2.4)),
        egui::Id::new(("gain_knob", module_id)),
        egui::Sense::click_and_drag(),
    );
    let mut new_gain = None;
    if resp.dragged() {
        let dy = resp.drag_delta().y;
        new_gain = Some((gain - dy * 0.006).clamp(0.0, 2.0));
    }
    if resp.double_clicked() {
        new_gain = Some(1.0);
    }
    if let Some(g) = new_gain {
        let g = (g * 100.0).round() / 100.0;
        if (g - gain).abs() > 0.0001 {
            send_device(state, module_id, format!("{g:.2}"));
        }
    }
    resp.on_hover_text("Drag up/down to set the gain; double-click for 100%");
}

/// Next key combo pressed while capturing, like "Ctrl+Shift+F". Esc cancels.
pub(crate) fn capture_key(ui: &egui::Ui, state: &mut AppState, module_id: ModuleId, slot: u8) -> Option<String> {
    if state.capturing_key != Some((module_id, slot)) {
        return None;
    }
    let got = ui.input(|i| {
        i.events.iter().find_map(|e| match e {
            egui::Event::Key { key, pressed: true, modifiers, .. } if *key != egui::Key::Escape => Some((*key, *modifiers)),
            _ => None,
        })
    });
    if let Some((key, m)) = got {
        let mut parts = Vec::new();
        if m.ctrl {
            parts.push("Ctrl".to_string());
        }
        if m.shift {
            parts.push("Shift".to_string());
        }
        if m.alt {
            parts.push("Alt".to_string());
        }
        if m.mac_cmd {
            parts.push("Meta".to_string());
        }
        parts.push(key.name().to_string());
        state.capturing_key = None;
        return Some(parts.join("+"));
    }
    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        state.capturing_key = None;
    }
    None
}
