//! A gutter that can't open for lack of room: what's in the way, outlined on the
//! canvas, until there's room (then it can be opened from here) or it's closed.

use crate::registry;
use crate::state::{AppState, GutterBlocker};
use apricott_common::module::GRID;

const RED: egui::Color32 = egui::Color32::from_rgb(255, 92, 72);

pub fn draw(ctx: &egui::Context, state: &mut AppState) {
    // gone, or opened some other way
    let blocked: Vec<(apricott_common::id::ModuleId, usize)> = std::mem::take(&mut state.gutter_blocked)
        .into_iter()
        .filter(|(id, g)| {
            state.modules.get(*id).is_some_and(|m| *g < registry::gutter_defs(&m.type_name).len() && !state.decor.gutter_open(m.uid, *g))
        })
        .collect();
    state.gutter_blocked = blocked.clone();
    if blocked.is_empty() {
        return;
    }

    let (mut open, mut close) = (false, false);
    let title = if blocked.len() == 1 { "No room for the gutter" } else { "No room for the gutters" };
    egui::Window::new(title)
        .order(egui::Order::Foreground)
        .anchor(egui::Align2::CENTER_TOP, [0.0, 48.0])
        .resizable(false)
        .collapsible(false)
        .frame(
            egui::Frame::window(&ctx.style())
                .fill(egui::Color32::from_rgba_unmultiplied(40, 30, 24, 245))
                .inner_margin(egui::Margin::same(16))
                .corner_radius(egui::CornerRadius::same(8)),
        )
        .show(ctx, |ui| {
            ui.set_max_width(420.0);
            let text = |s: String| egui::RichText::new(s).size(13.0).color(egui::Color32::from_gray(220));
            for (i, (id, g)) in blocked.iter().enumerate() {
                if i > 0 {
                    ui.add_space(10.0);
                }
                let m = &state.modules[*id];
                let def = &registry::gutter_defs(&m.type_name)[*g];
                let gutter = if def.name.is_empty() { "The cable gutter".to_string() } else { format!("The gutter \u{201c}{}\u{201d}", def.name) };
                ui.label(egui::RichText::new(format!("{gutter} on {}", m.type_name)).size(14.0).strong().color(egui::Color32::from_gray(235)));
                let grow = squares(crate::decor::gutter_h(def.slots));
                ui.label(text(format!(
                    "Opening it makes the module {grow} taller, into the space below it. Move these out of the way first:"
                )));
                let blockers = state.gutter_blockers(*id, *g);
                if blockers.is_empty() {
                    ui.label(egui::RichText::new("  \u{2714} There's room now.").size(13.0).color(egui::Color32::from_rgb(150, 220, 140)));
                }
                let bottom = state.gutter_strip(*id, *g).map_or(0, |(at, size)| at[1] + size[1]);
                for (b, at, _) in &blockers {
                    let what = match b {
                        GutterBlocker::Module(o) => state.modules.get(*o).map_or("A module".into(), |o| o.type_name.clone()),
                        GutterBlocker::Clip(c) => state.decor.model.clips.get(*c).map_or("A cable clip".into(), |c| format!("A cable clip ({}-slot)", c.slots)),
                    };
                    ui.label(
                        egui::RichText::new(format!("  \u{2022} {what}: down {}, or move it clear of the red strip", squares(bottom - at[1])))
                            .size(13.0)
                            .color(egui::Color32::from_rgb(255, 180, 140)),
                    );
                }
            }
            ui.add_space(8.0);
            ui.label(egui::RichText::new("They're outlined in red on the canvas.").size(12.0).color(egui::Color32::from_gray(170)));
            ui.add_space(8.0);
            let clear = blocked.iter().any(|(id, g)| state.gutter_blockers(*id, *g).is_empty());
            ui.horizontal(|ui| {
                let size = egui::vec2(80.0, 28.0);
                if ui.add_enabled(clear, egui::Button::new("Open").min_size(size)).on_disabled_hover_text("Make room first").clicked() {
                    open = true;
                }
                if ui.add(egui::Button::new("Close").min_size(size)).clicked() {
                    close = true;
                }
            });
        });

    if open {
        for (id, g) in blocked {
            if state.gutter_blockers(id, g).is_empty() {
                state.set_gutter(id, Some(g), true);
            }
        }
    }
    if close {
        state.gutter_blocked.clear();
    }
}

/// While the warning is up: where each gutter would go, and what's in its way.
pub fn draw_highlights(painter: &egui::Painter, state: &AppState, origin: egui::Pos2) {
    for (id, g) in &state.gutter_blocked {
        if let Some((at, size)) = state.gutter_strip(*id, *g) {
            let r = state.rack.module_rect(at, size, origin);
            painter.rect_filled(r, 0.0, RED.gamma_multiply(0.12));
        }
        for (_, at, size) in state.gutter_blockers(*id, *g) {
            let r = state.rack.module_rect(at, size, origin);
            painter.rect_filled(r, 3.0, RED.gamma_multiply(0.18));
            painter.rect_stroke(r, 3.0, egui::Stroke::new(2.5f32, RED), egui::StrokeKind::Outside);
        }
    }
}

// a canvas distance in grid squares, rounded up
fn squares(px: i32) -> String {
    let n = (px.max(1) + GRID - 1) / GRID;
    if n == 1 { "1 grid square".into() } else { format!("{n} grid squares") }
}
