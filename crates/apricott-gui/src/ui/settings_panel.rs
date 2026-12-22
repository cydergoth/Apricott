use crate::art;
use crate::state::AppState;
use crate::theme;

pub fn draw(ctx: &egui::Context, state: &mut AppState) {
    let screen = ctx.screen_rect();
    let btn_size = 40.0;
    let btn_margin = 12.0;
    let gear_pos = egui::pos2(btn_margin, screen.max.y - btn_size - btn_margin);

    // gear button
    egui::Area::new(egui::Id::new("settings_gear_area"))
        .fixed_pos(gear_pos)
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            let (btn_rect, btn_response) = ui.allocate_exact_size(
                egui::vec2(btn_size, btn_size),
                egui::Sense::click(),
            );

            let btn_art = if state.settings_open {
                "ui/gear-button-open"
            } else if btn_response.hovered() {
                "ui/gear-button-hover"
            } else {
                "ui/gear-button"
            };
            art::draw(ui.painter(), btn_art, btn_rect, egui::Color32::WHITE);

            let gear_color = if state.settings_open {
                egui::Color32::from_rgb(100, 200, 255)
            } else if btn_response.hovered() {
                egui::Color32::WHITE
            } else {
                egui::Color32::from_gray(180)
            };
            ui.painter().text(
                btn_rect.center(),
                egui::Align2::CENTER_CENTER,
                "\u{2699}",
                egui::FontId::proportional(24.0),
                gear_color,
            );

            if btn_response.clicked() {
                state.settings_open = !state.settings_open;
            }
        });

    if !state.settings_open {
        return;
    }

    // ---- settings popup ----
    let panel_width = 200.0;
    let panel_height = 270.0;
    let panel_pos = egui::pos2(
        btn_margin,
        screen.max.y - btn_size - btn_margin - panel_height - 8.0,
    );

    egui::Area::new(egui::Id::new("settings_panel_area"))
        .fixed_pos(panel_pos)
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            let (panel_rect, _) = ui.allocate_exact_size(
                egui::vec2(panel_width, panel_height),
                egui::Sense::click(),
            );

            let painter = ui.painter();

            painter.rect_filled(
                panel_rect,
                8.0,
                egui::Color32::from_rgba_unmultiplied(30, 32, 36, 240),
            );
            painter.rect_stroke(
                panel_rect,
                8.0,
                egui::Stroke::new(1.0, egui::Color32::from_gray(60)),
                egui::StrokeKind::Outside,
            );

            painter.text(
                egui::pos2(panel_rect.min.x + 12.0, panel_rect.min.y + 16.0),
                egui::Align2::LEFT_CENTER,
                "Settings",
                egui::FontId::proportional(14.0),
                egui::Color32::WHITE,
            );

            painter.text(
                egui::pos2(panel_rect.min.x + 12.0, panel_rect.min.y + 44.0),
                egui::Align2::LEFT_CENTER,
                "Cable Color",
                egui::FontId::proportional(11.0),
                egui::Color32::from_gray(160),
            );

            // colour swatches
            let swatch_size = 22.0;
            let swatch_spacing = 6.0;
            let swatch_start_x = panel_rect.min.x + 12.0;
            let swatch_y = panel_rect.min.y + 58.0;

            for (i, name) in theme::COLOR_NAMES.iter().enumerate() {
                let x = swatch_start_x + (swatch_size + swatch_spacing) * i as f32;
                let swatch_rect = egui::Rect::from_min_size(
                    egui::pos2(x, swatch_y),
                    egui::vec2(swatch_size, swatch_size),
                );

                let swatch_response = ui.interact(
                    swatch_rect,
                    egui::Id::new(("cable_color_swatch", i)),
                    egui::Sense::click(),
                );

                art::draw(painter, &format!("cable-colour-swatch/{name}"), swatch_rect, egui::Color32::WHITE);

                if state.next_cable_color == i {
                    painter.rect_stroke(
                        swatch_rect.expand(2.0),
                        6.0,
                        egui::Stroke::new(2.0, egui::Color32::WHITE),
                        egui::StrokeKind::Outside,
                    );
                } else if swatch_response.hovered() {
                    painter.rect_stroke(
                        swatch_rect.expand(1.0),
                        5.0,
                        egui::Stroke::new(1.0, egui::Color32::from_gray(150)),
                        egui::StrokeKind::Outside,
                    );
                }

                if swatch_response.clicked() {
                    state.next_cable_color = i;
                }
            }

            let autosave_y = swatch_y + swatch_size + 16.0;
            painter.text(
                egui::pos2(panel_rect.min.x + 12.0, autosave_y),
                egui::Align2::LEFT_CENTER,
                "Autosave",
                egui::FontId::proportional(11.0),
                egui::Color32::from_gray(160),
            );

            let toggle_rect = egui::Rect::from_min_size(
                egui::pos2(panel_rect.min.x + 80.0, autosave_y - 8.0),
                egui::vec2(16.0, 16.0),
            );
            let toggle_response = ui.interact(
                toggle_rect,
                egui::Id::new("autosave_toggle"),
                egui::Sense::click(),
            );

            let check_art = if state.autosave_enabled {
                "ui/toggle-on"
            } else {
                "ui/toggle-off"
            };
            art::draw(painter, check_art, toggle_rect, egui::Color32::WHITE);
            if state.autosave_enabled {
                painter.text(
                    toggle_rect.center(),
                    egui::Align2::CENTER_CENTER,
                    "\u{2713}",
                    egui::FontId::proportional(12.0),
                    egui::Color32::WHITE,
                );
            }

            if toggle_response.clicked() {
                state.autosave_enabled = !state.autosave_enabled;
            }

            let tweaks_y = autosave_y + 24.0;
            let tweaks_btn_rect = egui::Rect::from_min_size(
                egui::pos2(panel_rect.min.x + 12.0, tweaks_y - 10.0),
                egui::vec2(panel_width - 24.0, 24.0),
            );
            let tweaks_response = ui.interact(
                tweaks_btn_rect,
                egui::Id::new("cable_tweaks_btn"),
                egui::Sense::click(),
            );

            let tweaks_art = if tweaks_response.hovered() {
                "ui/wide-button-hover"
            } else {
                "ui/wide-button"
            };
            art::draw9(painter, tweaks_art, tweaks_btn_rect, 1.0, [5.0; 4], egui::Color32::WHITE);
            painter.text(
                tweaks_btn_rect.center(),
                egui::Align2::CENTER_CENTER,
                "Cable Physics Tweaks",
                egui::FontId::proportional(11.0),
                egui::Color32::from_gray(200),
            );

            if tweaks_response.clicked() {
                state.cable_tweaks_open = !state.cable_tweaks_open;
            }

            // effect sounds, volume and mute are saved
            let fx_y = tweaks_y + 26.0;
            painter.text(
                egui::pos2(panel_rect.min.x + 12.0, fx_y),
                egui::Align2::LEFT_CENTER,
                "Effect sounds",
                egui::FontId::proportional(11.0),
                egui::Color32::from_gray(200),
            );
            let mute_rect = egui::Rect::from_min_size(egui::pos2(panel_rect.max.x - 70.0, fx_y - 10.0), egui::vec2(58.0, 20.0));
            let mut muted = state.ui_sounds.muted;
            let mute_changed = ui.put(mute_rect, egui::Checkbox::new(&mut muted, "Mute")).changed();
            let slider_rect = egui::Rect::from_min_size(egui::pos2(panel_rect.min.x + 12.0, fx_y + 12.0), egui::vec2(panel_width - 24.0, 20.0));
            let mut vol = state.ui_sounds.volume * 100.0;
            let slider = ui.put(
                slider_rect,
                egui::Slider::new(&mut vol, 0.0..=100.0).suffix("%").show_value(true).integer(),
            );
            if mute_changed || slider.changed() {
                state.ui_sounds.muted = muted;
                state.ui_sounds.volume = vol / 100.0;
            }
            if mute_changed || slider.drag_stopped() || (slider.changed() && !slider.dragged()) {
                state.ui_sounds.save_settings();
                state.ui_sounds.play_jack_in(); // preview at the new level
            }

            // every module's cable gutter at once (one module: the tab at its foot, or G)
            let gutter_y = fx_y + 50.0;
            let painter = ui.painter().clone();
            painter.text(
                egui::pos2(panel_rect.min.x + 12.0, gutter_y),
                egui::Align2::LEFT_CENTER,
                "Cable gutters",
                egui::FontId::proportional(11.0),
                egui::Color32::from_gray(200),
            );
            for (k, (label, open)) in [("Open all", true), ("Close all", false)].into_iter().enumerate() {
                let r = egui::Rect::from_min_size(egui::pos2(panel_rect.min.x + 12.0 + k as f32 * 92.0, gutter_y + 10.0), egui::vec2(84.0, 22.0));
                let resp = ui.interact(r, egui::Id::new(("gutters_all", k)), egui::Sense::click());
                let btn = if resp.hovered() { "ui/wide-button-hover" } else { "ui/wide-button" };
                art::draw9(&painter, btn, r, 1.0, [5.0; 4], egui::Color32::WHITE);
                painter.text(r.center(), egui::Align2::CENTER_CENTER, label, egui::FontId::proportional(11.0), egui::Color32::from_gray(200));
                if resp.clicked() {
                    let all: Vec<_> = state.modules.keys().collect();
                    state.set_gutters(&all, open);
                }
                resp.on_hover_text(if open {
                    "Open a cable gutter under every module that has room for one"
                } else {
                    "Close every module's cable gutter (clipped cables keep their place)"
                });
            }
        });

    // click outside closes it
    if ctx.input(|i| i.pointer.any_pressed()) {
        if let Some(pos) = ctx.input(|i| i.pointer.interact_pos()) {
            let gear_rect = egui::Rect::from_min_size(gear_pos, egui::vec2(btn_size, btn_size));
            let panel_rect = egui::Rect::from_min_size(panel_pos, egui::vec2(panel_width, panel_height));
            if !gear_rect.contains(pos) && !panel_rect.contains(pos) {
                state.settings_open = false;
            }
        }
    }
}
