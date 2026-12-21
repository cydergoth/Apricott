//! The canvas: modules on a grid, cables, panning, zoom and selection.

use apricott_common::id::{JackId, ModuleId};
use apricott_common::module::{overlaps_sized, snap, GRID, MODULE_H, MODULE_W};

use crate::art;
use crate::cable;
use crate::rack::background;
use crate::rack::grid::BASE_SCALE;
use crate::state::{AppState, DragState};
use crate::theme;
use crate::ui::{cable_overlay, decor_ui, module_widget};

// plug snap distance to a valid jack, base px
const JACK_SNAP_RADIUS: f32 = 18.0;
// module line-up snap distance, base px
const ALIGN_RADIUS: f32 = 10.0;

pub fn draw(ctx: &egui::Context, state: &mut AppState) {
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE.fill(theme::RACK_BG))
        .show(ctx, |ui| {
            let available = ui.available_rect_before_wrap();
            let (rect, response) = ui.allocate_exact_size(available.size(), egui::Sense::click_and_drag());
            let canvas_layer = ui.layer_id();
            let cursor_pos = ctx.input(|i| i.pointer.hover_pos());
            let over_canvas = cursor_pos.is_some_and(|p| rect.contains(p) && ctx.layer_id_at(p).is_none_or(|l| l == canvas_layer));
            let mods = ctx.input(|i| i.modifiers);
            // Ctrl adds to the selection, Shift only hides cables
            let additive = mods.ctrl || mods.command;

            keyboard(ctx, state);
            if std::mem::take(&mut state.fit_view_next_frame) {
                fit_view(state, rect);
            }

            state.cables_hidden = mods.shift
                && !ctx.wants_keyboard_input()
                && !state.cable_interaction.is_dragging()
                && state.pair_drag.is_none()
                && !matches!(state.decor.drag, Some(crate::decor::DecorDrag::Cable { .. }));
            state.hover_jack = None;

            // Holding Shift turns the wheel into horizontal scroll on most platforms,
            // so fall back to the x delta and keep zooming.
            let scroll = ctx.input(|i| if i.modifiers.shift && i.raw_scroll_delta.y == 0.0 { i.raw_scroll_delta.x } else { i.raw_scroll_delta.y });
            if scroll != 0.0 && over_canvas {
                state.zoom_target = (state.zoom_target * (1.0 + scroll * 0.002)).clamp(0.25, 4.0);
                state.zoom_anchor = cursor_pos.unwrap_or(rect.center());
            }
            if (state.rack_zoom - state.zoom_target).abs() > 0.0005 {
                let old_scale = BASE_SCALE * state.rack_zoom;
                let origin = rect.min + state.rack_pan;
                let canvas_pt = (state.zoom_anchor - origin) / old_scale;
                let k = (state.frame_dt * 14.0).min(1.0);
                state.rack_zoom += (state.zoom_target - state.rack_zoom) * k;
                if (state.rack_zoom - state.zoom_target).abs() <= 0.0005 {
                    state.rack_zoom = state.zoom_target;
                }
                state.rack_pan = (state.zoom_anchor - canvas_pt * (BASE_SCALE * state.rack_zoom)) - rect.min;
            }
            state.rack.scale = BASE_SCALE * state.rack_zoom;

            let module_dragging = !matches!(state.drag_state, DragState::Idle);
            if ctx.input(|i| i.pointer.middle_down()) || state.canvas_panning {
                state.rack_pan += ctx.input(|i| i.pointer.delta());
            }
            if !ctx.input(|i| i.pointer.any_down()) {
                state.canvas_panning = false;
            }

            let origin = rect.min + state.rack_pan;
            state.rack_origin = origin;
            let painter = ui.painter_at(rect);
            background::draw_canvas_background(&painter, rect, origin, state.rack.scale);

            // areas go under the modules
            decor_ui::update_drag(state, cursor_pos, origin);
            decor_ui::draw_under(&painter, state, origin, cursor_pos);
            if let Some(pos) = cursor_pos.filter(|_| over_canvas && !module_dragging && state.decor.drag.is_none()) {
                decor_ui::hover_cursor(ctx, state, pos, origin);
            }

            let trash_margin = 16.0;
            let decor_moving = matches!(state.decor.drag, Some(crate::decor::DecorDrag::Move { .. }));
            let hovering_trash = (module_dragging || decor_moving)
                && cursor_pos.is_some_and(|pos| {
                    let s = theme::TRASH_ZONE_HOVER_SIZE;
                    egui::Rect::from_min_size(egui::pos2(rect.max.x - s - trash_margin, rect.max.y - s - trash_margin), egui::vec2(s, s))
                        .contains(pos)
                });

            // the dragged selection is drawn later, on top
            let group_dragging = matches!(state.drag_state, DragState::DraggingModule { .. });
            let ids: Vec<(ModuleId, [i32; 2], [i32; 2])> = state.modules.iter().map(|(id, m)| (id, m.pos, m.size)).collect();
            let size_of = |state: &AppState, id: ModuleId| state.modules.get(id).map(|m| m.size).unwrap_or([MODULE_W, MODULE_H]);
            for (module_id, pos, size) in &ids {
                if group_dragging && state.selected.contains(module_id) {
                    continue;
                }
                let r = state.rack.module_rect(*pos, *size, origin);
                if r.intersects(rect) {
                    module_widget::draw_module(ui, &painter, state, *module_id, r);
                    if state.selected.contains(module_id) {
                        draw_selected(&painter, r);
                    }
                }
            }

            // notes sit under the cables
            decor_ui::draw_notes(&painter, state, origin);

            // where the dragged module(s) would land
            let mut guides: Vec<[egui::Pos2; 2]> = Vec::new();
            let mut aligned_to: Vec<([i32; 2], [i32; 2])> = Vec::new();
            let landing: Option<(Vec<(ModuleId, [i32; 2])>, bool, Option<([i32; 2], [i32; 2])>)> = cursor_pos.and_then(|pos| match &state.drag_state {
                DragState::DraggingModule { module_id, grab, .. } => {
                    let primary = state.modules.get(*module_id)?.pos;
                    let psize = state.modules.get(*module_id)?.size;
                    let raw = state.rack.to_canvas(pos - *grab * state.rack.scale, origin);
                    let others: Vec<([i32; 2], [i32; 2])> =
                        ids.iter().filter(|(id, _, _)| !state.selected.contains(id)).map(|(_, p, sz)| (*p, *sz)).collect();
                    let (target, g, t) = align(raw, psize, &others);
                    guides = g;
                    aligned_to = t;
                    let d = [target[0] - primary[0], target[1] - primary[1]];
                    let moves: Vec<(ModuleId, [i32; 2])> = state
                        .selected
                        .iter()
                        .filter_map(|id| state.modules.get(*id).map(|m| (*id, [m.pos[0] + d[0], m.pos[1] + d[1]])))
                        .collect();
                    // modules don't land on modules or clips
                    let clips = state.decor.clip_boxes();
                    let blocked = moves.iter().any(|(id, p)| {
                        let sz = size_of(state, *id);
                        others.iter().chain(&clips).any(|(o, osz)| overlaps_sized(*o, *osz, *p, sz))
                    });
                    Some((moves, blocked, None))
                }
                DragState::DraggingFromCatalog { module_type, .. } => {
                    let sz = module_type.size;
                    let raw = state.rack.to_canvas(pos - state.rack.size_px(sz) / 2.0, origin);
                    let others: Vec<([i32; 2], [i32; 2])> = ids.iter().map(|(_, p, osz)| (*p, *osz)).collect();
                    let (target, g, t) = align(raw, sz, &others);
                    guides = g;
                    aligned_to = t;
                    let clips = state.decor.clip_boxes();
                    let blocked = others.iter().chain(&clips).any(|(o, osz)| overlaps_sized(*o, *osz, target, sz));
                    Some((vec![], blocked, Some((target, sz))))
                }
                DragState::Idle => None,
            });
            if let Some((moves, blocked, new_at)) = landing.as_ref().filter(|_| !hovering_trash) {
                let glow_at = |name: &str, r: egui::Rect| draw_slot_glow(&painter, name, r, state.rack.scale);
                let glow = if *blocked { "rack/slot-glow-occupied" } else { "rack/slot-glow-free" };
                for (p, sz) in moves.iter().map(|(id, p)| (*p, size_of(state, *id))).chain(*new_at) {
                    glow_at(glow, state.rack.module_rect(p, sz, origin));
                }
                for (p, sz) in &aligned_to {
                    glow_at("rack/drop-preview", state.rack.module_rect(*p, *sz, origin));
                }
                for [a, b] in &guides {
                    let (a, b) = (origin + a.to_vec2() * state.rack.scale, origin + b.to_vec2() * state.rack.scale);
                    painter.line_segment([a, b], egui::Stroke::new(1.5_f32, egui::Color32::from_rgb(120, 200, 255)));
                }
            }

            // a stereo pair snaps L->L, R->R
            state.snap_jack = None;
            state.pair_snap = None;
            if state.cable_interaction.is_dragging() {
                if let Some(pos) = cursor_pos {
                    cable::interaction::update_drag_cursor(state, pos);
                    let ring = |painter: &egui::Painter, at: egui::Pos2, s: f32| {
                        painter.circle_stroke(at, 8.0 * s, egui::Stroke::new(2.0_f32, egui::Color32::from_rgb(140, 230, 140)))
                    };
                    let radius = JACK_SNAP_RADIUS * state.rack.scale;
                    if state.pair_drag.is_some() {
                        let snapped = nearest_valid_pair(state, pos, radius);
                        let follow = pos + state.pair_drag.as_ref().map(|p| p.offset).unwrap_or_default() * state.rack.scale;
                        match snapped {
                            Some((t, at, t2, at2)) => {
                                cable::interaction::update_drag_cursor(state, at);
                                state.snap_jack = Some(t);
                                state.pair_snap = Some(t2);
                                if let Some(pd) = state.pair_drag.as_mut() {
                                    pd.cursor = at2;
                                }
                                ring(&painter, at, state.rack.scale);
                                ring(&painter, at2, state.rack.scale);
                            }
                            None => {
                                if let Some(pd) = state.pair_drag.as_mut() {
                                    pd.cursor = follow;
                                }
                            }
                        }
                    } else if let Some((jack, at)) = nearest_valid_jack(state, pos, radius) {
                        cable::interaction::update_drag_cursor(state, at);
                        state.snap_jack = Some(jack);
                        ring(&painter, at, state.rack.scale);
                    }
                }
            }

            if let Some(pos) = cursor_pos {
                match &mut state.drag_state {
                    DragState::DraggingFromCatalog { cursor_pos, .. } | DragState::DraggingModule { cursor_pos, .. } => *cursor_pos = pos,
                    DragState::Idle => {}
                }
            }
            let tint = egui::Color32::from_rgba_unmultiplied(255, 255, 255, if hovering_trash { 80 } else { 255 });
            if let Some(d) = state.drag_delta() {
                let sel: Vec<ModuleId> = state.selected.iter().copied().collect();
                for id in sel {
                    let Some((p, sz)) = state.modules.get(id).map(|m| (m.pos, m.size)) else { continue };
                    let r = state.rack.module_rect(p, sz, origin).translate(d);
                    module_widget::draw_module(ui, &painter, state, id, r);
                    draw_selected(&painter, r);
                }
            }
            if let (Some(pos), DragState::DraggingFromCatalog { module_type, .. }) = (cursor_pos, &state.drag_state) {
                module_widget::draw_preview(&painter, &state.sprites, module_type, egui::Rect::from_center_size(pos, state.rack.size_px(module_type.size)), tint);
            }

            let cable_layer = egui::LayerId::new(egui::Order::Middle, egui::Id::new("cable_layer"));
            let cable_painter = ui.painter().clone().with_layer_id(cable_layer).with_clip_rect(rect);
            // clicking the canvas can raise it above the cables otherwise
            ctx.move_to_top(cable_layer);
            // clip teeth draw over the cables, a cable in the hand over those
            let clip_layer = egui::LayerId::new(egui::Order::Middle, egui::Id::new("decor_clip_layer"));
            ctx.set_sublayer(cable_layer, clip_layer);
            let clip_painter = ui.painter().clone().with_layer_id(clip_layer).with_clip_rect(rect);
            decor_ui::compute_routes(state, origin, cursor_pos);
            decor_ui::draw_clip_bases(&cable_painter, state, origin);
            decor_ui::draw_over(&clip_painter, state, origin, cursor_pos);
            cable_overlay::draw(&cable_painter, &clip_painter, state, origin);
            if state.cables_hidden {
                draw_partner_jacks(&cable_painter, state, origin);
            }
            // a decor drag that can't land glows red too
            if !hovering_trash {
                decor_ui::draw_move_blocked(&painter, &clip_painter, state, origin);
            }

            if module_dragging || decor_moving {
                let size = if hovering_trash { theme::TRASH_ZONE_HOVER_SIZE } else { theme::TRASH_ZONE_SIZE };
                let trash = egui::Rect::from_min_size(
                    egui::pos2(rect.max.x - size - trash_margin, rect.max.y - size - trash_margin),
                    egui::vec2(size, size),
                );
                art::draw(&painter, if hovering_trash { "trash/hover" } else { "trash/normal" }, trash, egui::Color32::WHITE);
                painter.text(
                    trash.center(),
                    egui::Align2::CENTER_CENTER,
                    "\u{1F5D1}",
                    egui::FontId::proportional(size * 0.5),
                    if hovering_trash { egui::Color32::WHITE } else { egui::Color32::from_gray(180) },
                );
            }

            if let (Some(start), Some(pos)) = (state.box_select, cursor_pos) {
                let b = egui::Rect::from_two_pos(start, pos);
                art::draw9(&painter, "rack/box-select", b, 1.0, [3.0; 4], egui::Color32::WHITE);
            }

            let released = ctx.input(|i| i.pointer.any_released());
            if released && decor_moving && hovering_trash {
                decor_ui::trash_drag(state);
            }
            if released && state.decor.drag.is_some() {
                decor_ui::finish_drag(state, cursor_pos, origin, rect);
            }
            if released && module_dragging {
                let drag = std::mem::take(&mut state.drag_state);
                match (drag, landing) {
                    (DragState::DraggingFromCatalog { module_type, .. }, Some((_, false, Some((p, _))))) if !hovering_trash => {
                        let id = state.add_module_at(&module_type, p);
                        state.selected = [id].into_iter().collect();
                    }
                    (DragState::DraggingModule { .. }, _) if hovering_trash => state.delete_selected(),
                    (DragState::DraggingModule { .. }, Some((moves, false, _))) => state.move_modules(moves),
                    (DragState::DraggingModule { .. }, _) => state.ui_sounds.play_module_in(), // blocked: back
                    _ => {}
                }
            }
            if released {
                if let (Some(start), Some(pos)) = (state.box_select.take(), cursor_pos) {
                    let b = egui::Rect::from_two_pos(start, pos);
                    for (id, p, sz) in &ids {
                        if state.rack.module_rect(*p, *sz, origin).intersects(b) {
                            state.selected.insert(*id);
                        }
                    }
                    decor_ui::box_select(state, b, origin);
                }
            }
            if !module_dragging && state.cable_interaction.is_dragging() && released {
                let pair = state.pair_drag.take();
                let pair_to = state.pair_snap.take();
                let to = state.snap_jack;
                cable::interaction::handle_cable_release(state, to);
                match (pair, pair_to, to) {
                    (Some(pd), Some(t2), Some(_)) => cable::interaction::connect_pair(state, pd, t2),
                    // Shift pair dropped off the jacks, partner plug stays where it was
                    (Some(pd), _, _) => cable::interaction::land_at(state, pd.anchor, None, Some(pd.cursor)),
                    _ => {}
                }
                // a lifted clipped cable that wasn't plugged in loses its stops
                cable::interaction::drop_lifted(state);
            }

            // Right-click cancels whatever drag is in progress.
            if response.secondary_clicked() {
                let busy = module_dragging || state.cable_interaction.is_dragging() || state.decor.drag.is_some();
                if let Some(pos) = response.interact_pointer_pos().filter(|_| !busy) {
                    decor_ui::secondary_clicked(state, pos, origin);
                }
                decor_ui::cancel_drag(state);
                state.decor.drag = None;
                state.drag_state = DragState::Idle;
                state.box_select = None;
                cable::interaction::cancel_cable_drag(state);
            }

            let module_at = |state: &AppState, pos: egui::Pos2| {
                state.modules.iter().find(|(_, m)| state.rack.module_rect(m.pos, m.size, origin).contains(pos)).map(|(id, m)| (id, m.pos, m.size))
            };

            if response.clicked() {
                if let Some(pos) = response.interact_pointer_pos() {
                    decor_ui::raise_cable_at(state, pos);
                }
                if let Some(pos) = response.interact_pointer_pos().filter(|p| !decor_ui::clicked(state, *p, origin, additive)) {
                    if module_at(state, pos).is_some() && !additive {
                        state.decor.clear_selection();
                    }
                    match module_at(state, pos) {
                        Some((id, _, _)) if additive => {
                            if !state.selected.remove(&id) {
                                state.selected.insert(id);
                            }
                        }
                        Some((id, _, _)) => state.selected = [id].into_iter().collect(),
                        None if !additive => state.selected.clear(),
                        None => {}
                    }
                }
            }

            // double-click opens a note
            if response.double_clicked() {
                if let Some(pos) = response.interact_pointer_pos() {
                    decor_ui::double_clicked(state, pos, origin);
                }
            }

            let press = ctx.input(|i| i.pointer.press_origin());
            if !module_dragging && !state.cable_interaction.is_dragging() && response.drag_started_by(egui::PointerButton::Primary) {
                if let Some(pos) = press.or(response.interact_pointer_pos()).filter(|p| !decor_ui::drag_started(state, *p, origin, additive)) {
                    match module_at(state, pos) {
                        Some((id, p, sz)) => {
                            if !state.selected.contains(&id) {
                                if !additive {
                                    state.selected.clear();
                                    state.decor.clear_selection();
                                }
                                state.selected.insert(id);
                            }
                            state.ui_sounds.play_module_out();
                            // decor selected too: it all moves together
                            if state.decor.selection().is_empty() || !decor_ui::start_group_move(state, pos, origin) {
                                let top_left = state.rack.module_rect(p, sz, origin).min;
                                state.drag_state = DragState::DraggingModule { module_id: id, grab: (pos - top_left) / state.rack.scale, cursor_pos: pos };
                            }
                        }
                        None if additive => state.box_select = Some(pos),
                        None => state.canvas_panning = true,
                    }
                }
            }

            // Wait for the pointer to come up so a drag sends one edit, not one per frame.
            if state.decor.changed && state.decor.drag.is_none() && !ctx.input(|i| i.pointer.any_down()) {
                state.send_decor();
            }
        });
}

// fit every module in view, never zoomed in past the default
fn fit_view(state: &mut AppState, rect: egui::Rect) {
    let mut bounds: Option<egui::Rect> = None;
    for m in state.modules.values() {
        let r = egui::Rect::from_min_size(egui::pos2(m.pos[0] as f32, m.pos[1] as f32), egui::vec2(m.size[0] as f32, m.size[1] as f32));
        bounds = Some(bounds.map_or(r, |b| b.union(r)));
    }
    let Some(b) = bounds else { return };
    let margin = 32.0;
    let fit = ((rect.width() - 2.0 * margin) / (b.width() * BASE_SCALE)).min((rect.height() - 2.0 * margin) / (b.height() * BASE_SCALE));
    let zoom = fit.clamp(0.25, 1.0);
    state.rack_zoom = zoom;
    state.zoom_target = zoom;
    let scale = BASE_SCALE * zoom;
    // centred, but not past the top/left margin
    let size = b.size() * scale;
    let left = ((rect.width() - size.x) * 0.5).max(margin);
    let top = ((rect.height() - size.y) * 0.5).max(margin);
    state.rack_pan = egui::vec2(left - b.min.x * scale, top - b.min.y * scale);
}

// stays 2 px outside the module at any zoom
fn draw_selected(p: &egui::Painter, r: egui::Rect) {
    art::draw9(p, "rack/selected-outline", r.expand(2.0), 1.0, [6.0; 4], egui::Color32::WHITE);
}

/// Slot glow around a module rect.
pub fn draw_slot_glow(p: &egui::Painter, name: &str, r: egui::Rect, scale: f32) {
    // zoomed far out the glow corners stop shrinking
    art::draw9(p, name, r, scale.max(0.5), [6.0; 4], egui::Color32::WHITE);
}

/// Cable colour picker.
pub fn draw_color_popup(ctx: &egui::Context, state: &mut AppState) {
    let Some((ids, at)) = state.color_popup.clone() else { return };
    let mut chosen = None;
    let area = egui::Area::new(egui::Id::new("cable_color_popup"))
        .order(egui::Order::Foreground)
        .fixed_pos(at + egui::vec2(8.0, 8.0))
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.label(if ids.len() > 1 { "Cable colour (pair)" } else { "Cable colour" });
                ui.horizontal(|ui| {
                    for (i, name) in theme::COLOR_NAMES.iter().enumerate() {
                        let (r, resp) = ui.allocate_exact_size(egui::vec2(22.0, 22.0), egui::Sense::click());
                        art::draw_centered(ui.painter(), &format!("cable-colour-swatch/{name}"), r.center(), 1.0, egui::Color32::WHITE);
                        if resp.hovered() {
                            ui.painter().circle_stroke(r.center(), 11.0, egui::Stroke::new(1.5_f32, egui::Color32::WHITE));
                        }
                        if resp.clicked() {
                            chosen = Some(i);
                        }
                    }
                });
            });
        });
    if let Some(i) = chosen {
        state.set_cable_color(&ids, i);
        state.color_popup = None;
    } else if ctx.input(|i| i.pointer.any_pressed())
        && ctx.input(|i| i.pointer.interact_pos()).is_some_and(|p| !area.response.rect.contains(p))
        && !ctx.input(|i| i.pointer.secondary_pressed())
    {
        state.color_popup = None;
    }
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        state.color_popup = None;
    }
}

// with cables hidden, light up the jacks the hovered jack connects to
fn draw_partner_jacks(p: &egui::Painter, state: &AppState, origin: egui::Pos2) {
    let Some(j) = state.hover_jack else { return };
    let scale = state.rack.scale;
    let r = 12.0 * scale * 0.75;
    let ring = |at: egui::Pos2, col: egui::Color32| {
        p.circle_stroke(at, r + 4.0 * scale.min(2.0), egui::Stroke::new(5.0 * scale.min(2.0), col.gamma_multiply(0.35)));
        p.circle_stroke(at, r + 1.5 * scale.min(2.0), egui::Stroke::new(2.0 * scale.min(2.0), col));
    };
    let amber = egui::Color32::from_rgb(255, 190, 90);
    let green = egui::Color32::from_rgb(140, 235, 150);
    let mut any = false;
    for (id, c) in state.cables.iter() {
        let other = if c.from_jack == j {
            c.to_jack
        } else if c.to_jack == j {
            c.from_jack
        } else {
            continue;
        };
        if let Some(b) = state.jack_world_pos(other, origin) {
            any = true;
            ring(b, green);
        }
        // the clip slots it's routed through
        if let Some(key) = state.cable_key(id) {
            for clip in &state.decor.model.clips {
                for h in clip.held.iter().filter(|h| h.cable == key) {
                    let at = crate::decor::to_screen(clip.slot_point(h.slot), origin, scale);
                    let rr = crate::decor::SLOT_GAP * 0.6 * scale;
                    p.circle_stroke(at, rr + 3.0 * scale.min(2.0), egui::Stroke::new(4.0 * scale.min(2.0), green.gamma_multiply(0.35)));
                    p.circle_stroke(at, rr, egui::Stroke::new(1.5 * scale.min(2.0), green));
                }
            }
        }
    }
    if any {
        if let Some(a) = state.jack_world_pos(j, origin) {
            ring(a, amber);
        }
    }
}

fn keyboard(ctx: &egui::Context, state: &mut AppState) {
    // a hotkey capture gets the keys, not the canvas
    if state.capturing_key.is_some() {
        return;
    }
    let typing = ctx.wants_keyboard_input();
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::S)) {
        state.save_current(ctx.input(|i| i.time));
    }
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        if state.decor.tool.is_some() || state.decor.drag.is_some() {
            // cancel the decor tool or drag
            state.decor.tool = None;
            decor_ui::cancel_drag(state);
            state.decor.drag = None;
        } else if state.decor.menu.is_some() || state.decor.rename.is_some() || state.decor.note_edit.is_some() {
            // the popup closes itself
        } else if state.catalog_open {
            state.catalog_open = false;
        } else {
            state.selected.clear();
            state.decor.clear_selection();
            state.box_select = None;
            if !matches!(state.drag_state, DragState::Idle) {
                state.drag_state = DragState::Idle;
            }
            cable::interaction::cancel_cable_drag(state);
        }
    }
    if typing {
        return;
    }
    if ctx.input(|i| i.key_pressed(egui::Key::C) && i.modifiers.is_none()) {
        state.catalog_open = !state.catalog_open;
    }
    if ctx.input(|i| i.key_pressed(egui::Key::R) && i.modifiers.is_none()) {
        let cursor = ctx.input(|i| i.pointer.hover_pos());
        decor_ui::rotate_key(state, cursor);
    }
    // copy/paste modules with their settings and the cables between them
    let (copy, paste) = ctx.input(|i| {
        let copy = i.events.iter().any(|e| matches!(e, egui::Event::Copy))
            || (i.modifiers.command && i.key_pressed(egui::Key::C));
        let paste = i.events.iter().any(|e| matches!(e, egui::Event::Paste(_)))
            || (i.modifiers.command && i.key_pressed(egui::Key::V));
        (copy, paste)
    });
    if copy {
        let decor = state.decor.copy_selection();
        let copied = if !decor.is_empty() {
            let n = decor.len();
            state.decor_clipboard = decor;
            state.clipboard = None;
            Some(format!("Apricott: {n} decor item{}", if n == 1 { "" } else { "s" }))
        } else if !state.selected.is_empty() {
            copy_selection(state);
            state.decor_clipboard.clear();
            let n = state.clipboard.as_ref().map_or(0, |c| c.0.len());
            Some(format!("Apricott: {n} module{}", if n == 1 { "" } else { "s" }))
        } else {
            None
        };
        // egui drops Ctrl+V unless the clipboard holds text
        if let Some(t) = copied {
            ctx.copy_text(t);
        }
    }
    if paste {
        let cursor = ctx.input(|i| i.pointer.hover_pos());
        if !state.decor_clipboard.is_empty() {
            let items = state.decor_clipboard.clone();
            let at = cursor.map(|p| {
                let c = state.rack.to_canvas(p, state.rack_origin);
                [crate::decor::snap1(c[0]), crate::decor::snap1(c[1])]
            });
            let modules: Vec<([i32; 2], [i32; 2])> = state.modules.values().map(|m| (m.pos, m.size)).collect();
            state.decor.paste(&items, at, &modules);
            state.selected.clear();
        } else {
            paste_clipboard(state, cursor);
        }
    }
    // undo/redo, the service keeps the history
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::Z))
        || ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Y))
    {
        state.send_ipc_cmd(apricott_common::ipc::ClientMessage::Redo);
    } else if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Z)) {
        state.send_ipc_cmd(apricott_common::ipc::ClientMessage::Undo);
    }
    if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::A)) {
        state.selected = state.modules.keys().collect();
    }
    if ctx.input(|i| i.key_pressed(egui::Key::Delete)) {
        let sel = state.decor.selection();
        if !sel.is_empty() {
            state.decor.delete_many(sel);
        }
        if !state.selected.is_empty() {
            state.delete_selected();
            state.selected.clear();
        }
    }
}

fn copy_selection(state: &mut AppState) {
    let mut ids: Vec<ModuleId> = state.selected.iter().copied().filter(|id| state.modules.contains_key(*id)).collect();
    ids.sort_by_key(|id| (state.modules[*id].pos[1], state.modules[*id].pos[0]));
    let Some(min) = ids.iter().map(|id| state.modules[*id].pos).reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1])]) else { return };
    let mods = ids
        .iter()
        .map(|id| {
            let m = &state.modules[*id];
            (m.type_name.clone(), [m.pos[0] - min[0], m.pos[1] - min[1]], m.device_name.clone(), m.device_label.clone(), m.device_port.clone())
        })
        .collect();
    let index = |j: JackId| -> Option<(usize, u8)> {
        let mid = state.jacks.get(j)?.module_id;
        let k = ids.iter().position(|x| *x == mid)?;
        Some((k, state.modules[mid].jacks.iter().find(|x| x.id == j)?.jack_id_num))
    };
    let cables = state
        .cables
        .values()
        .filter_map(|c| {
            let (a, an) = index(c.from_jack)?;
            let (b, bn) = index(c.to_jack)?;
            Some((a, an, b, bn, c.color_index))
        })
        .collect();
    state.clipboard = Some((mods, cables));
}

fn paste_clipboard(state: &mut AppState, cursor: Option<egui::Pos2>) {
    let Some((mods, cables)) = state.clipboard.clone() else { return };
    let types: Vec<Option<apricott_common::module::ModuleType>> = mods.iter().map(|(t, ..)| crate::registry::find_module_type(t)).collect();
    // at the pointer, else near the origin, then shifted right until clear
    let base = cursor.map(|p| snap(state.rack.to_canvas(p, state.rack_origin))).unwrap_or([GRID * 2, GRID * 2]);
    // clear of modules and clips
    let mut taken: Vec<([i32; 2], [i32; 2])> = state.modules.values().map(|m| (m.pos, m.size)).collect();
    taken.extend(state.decor.clip_boxes());
    let fits = |b: [i32; 2]| {
        mods.iter().zip(&types).all(|((_, off, ..), t)| {
            let sz = t.as_ref().map(|t| t.size).unwrap_or([MODULE_W, MODULE_H]);
            let p = [b[0] + off[0], b[1] + off[1]];
            !taken.iter().any(|(q, qs)| overlaps_sized(*q, *qs, p, sz))
        })
    };
    let mut b = base;
    for _ in 0..400 {
        if fits(b) {
            break;
        }
        b[0] += GRID;
    }
    let mut new_ids: Vec<Option<ModuleId>> = Vec::new();
    for ((_, off, dev, label, port), t) in mods.iter().zip(&types) {
        let Some(t) = t else {
            new_ids.push(None);
            continue;
        };
        let id = state.add_module_at(t, [b[0] + off[0], b[1] + off[1]]);
        if let Some(m) = state.modules.get_mut(id) {
            m.device_name = dev.clone();
            m.device_label = label.clone();
            m.device_port = port.clone();
        }
        if let Some(uid) = state.modules.get(id).map(|m| m.uid) {
            state.send_ipc_cmd(apricott_common::ipc::ClientMessage::SetDeviceAt { uid, device_name: dev.clone(), device_label: label.clone() });
            // after the device: a new device clears the port
            if !port.is_empty() {
                state.send_ipc_cmd(apricott_common::ipc::ClientMessage::SetDevicePort { uid, port: port.clone() });
            }
        }
        new_ids.push(Some(id));
    }
    for (a, an, bm, bn, ci) in cables {
        let jack = |state: &AppState, k: usize, n: u8| -> Option<JackId> {
            let id = (*new_ids.get(k)?)?;
            state.modules.get(id)?.jacks.iter().find(|j| j.jack_id_num == n).map(|j| j.id)
        };
        if let (Some(f), Some(t)) = (jack(state, a, an), jack(state, bm, bn)) {
            state.connect(f, t, ci);
        }
    }
    state.selected = new_ids.into_iter().flatten().collect();
}

// snap to the grid, then line up with a nearby module
fn align(
    raw: [f32; 2],
    size: [i32; 2],
    others: &[([i32; 2], [i32; 2])],
) -> ([i32; 2], Vec<[egui::Pos2; 2]>, Vec<([i32; 2], [i32; 2])>) {
    let mut out = snap(raw);
    let ([w, h], g) = (size, GRID);
    let (wf, hf) = (w as f32, h as f32);
    // only nearby modules
    let near: Vec<([i32; 2], [i32; 2])> = others
        .iter()
        .copied()
        .filter(|(o, osz)| {
            let gap_x = (o[0] as f32 - (raw[0] + wf)).max(raw[0] - (o[0] + osz[0]) as f32);
            let gap_y = (o[1] as f32 - (raw[1] + hf)).max(raw[1] - (o[1] + osz[1]) as f32);
            gap_x <= MODULE_W as f32 && gap_y <= MODULE_H as f32 * 0.5
        })
        .collect();
    let best = |cands: Vec<(i32, ([i32; 2], [i32; 2]))>, v: f32| {
        cands
            .into_iter()
            .map(|(c, o)| ((c as f32 - v).abs(), c, o))
            .filter(|(d, _, _)| *d <= ALIGN_RADIUS)
            .min_by(|a, b| a.0.total_cmp(&b.0))
    };
    let xs: Vec<(i32, ([i32; 2], [i32; 2]))> = near
        .iter()
        .flat_map(|&(o, osz)| [o[0], o[0] + osz[0], o[0] - w, o[0] + osz[0] + g, o[0] - w - g].map(|c| (c, (o, osz))))
        .collect();
    let ys: Vec<(i32, ([i32; 2], [i32; 2]))> =
        near.iter().flat_map(|&(o, osz)| [o[1], o[1] + osz[1] + g, o[1] - h - g].map(|c| (c, (o, osz)))).collect();
    let mut guides = Vec::new();
    let mut targets = Vec::new();
    if let Some((_, x, (o, osz))) = best(xs, raw[0]) {
        out[0] = x;
        // shared left edge, or the gap between them
        let gx = if x == o[0] {
            x
        } else if x > o[0] {
            (o[0] + osz[0] + x) / 2
        } else {
            (x + w + o[0]) / 2
        };
        let (y0, y1) = (out[1].min(o[1]), (out[1] + h).max(o[1] + osz[1]));
        guides.push([egui::pos2(gx as f32, y0 as f32), egui::pos2(gx as f32, y1 as f32)]);
        targets.push((o, osz));
    }
    if let Some((_, y, (o, osz))) = best(ys, raw[1]) {
        out[1] = y;
        let gy = if y == o[1] {
            y
        } else if y > o[1] {
            (o[1] + osz[1] + y) / 2
        } else {
            (y + h + o[1]) / 2
        };
        let (x0, x1) = (out[0].min(o[0]), (out[0] + w).max(o[0] + osz[0]));
        guides.push([egui::pos2(x0 as f32, gy as f32), egui::pos2(x1 as f32, gy as f32)]);
        if !targets.contains(&(o, osz)) {
            targets.push((o, osz));
        }
    }
    (out, guides, targets)
}

// closest jack where both cables of a stereo pair fit, L->L
fn nearest_valid_pair(state: &AppState, pos: egui::Pos2, radius: f32) -> Option<(JackId, egui::Pos2, JackId, egui::Pos2)> {
    let origin = state.rack_origin;
    let pd = state.pair_drag.as_ref()?;
    state
        .jacks
        .keys()
        .filter(|j| cable::interaction::is_valid_drop_target(state, *j) && cable::interaction::same_side(state, pd, *j))
        .filter_map(|j| {
            let t2 = cable::interaction::partner_jack(state, j)?;
            if !cable::interaction::pair_target_ok(state, pd, t2) {
                return None;
            }
            Some((j, state.jack_world_pos(j, origin)?, t2, state.jack_world_pos(t2, origin)?))
        })
        .map(|(j, p, t2, p2)| (j, p, t2, p2, p.distance(pos)))
        .filter(|x| x.4 <= radius)
        .min_by(|a, b| a.4.total_cmp(&b.4))
        .map(|(j, p, t2, p2, _)| (j, p, t2, p2))
}

// closest valid jack within `radius` screen px
fn nearest_valid_jack(state: &AppState, pos: egui::Pos2, radius: f32) -> Option<(JackId, egui::Pos2)> {
    let origin = state.rack_origin;
    state
        .jacks
        .keys()
        .filter(|j| cable::interaction::is_valid_drop_target(state, *j))
        .filter_map(|j| state.jack_world_pos(j, origin).map(|p| (j, p)))
        .map(|(j, p)| (j, p, p.distance(pos)))
        .filter(|(_, _, d)| *d <= radius)
        .min_by(|a, b| a.2.total_cmp(&b.2))
        .map(|(j, p, _)| (j, p))
}

#[cfg(test)]
mod tests {
    use super::*;
    const STD: [i32; 2] = [MODULE_W, MODULE_H];

    #[test]
    fn zoom_keeps_the_grabbed_point_under_the_pointer() {
        crate::registry::load_modules(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/modules"));
        let ctx = egui::Context::default();
        let mut state = AppState::new(crate::sprite::SpriteCache { sheets: Default::default(), regions: Default::default() });
        state.ui_sounds.muted = true;
        state.fit_view_pending = false;
        let mt = crate::registry::find_module_type("Amplifier").unwrap();
        let id = state.add_module_at(&mt, [0, 0]);
        let other = state.add_module_at(&mt, [600, 0]);
        let modifiers = egui::Modifiers::default();
        let mut time = 0.0;
        let mut frame = |state: &mut AppState, events| {
            time += 1.0 / 60.0;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 1000.0))),
                time: Some(time), events, ..Default::default()
            };
            let _ = ctx.run(input, |ctx| draw(ctx, state));
        };
        frame(&mut state, vec![]);
        let grab = egui::vec2(60.0, 12.0);
        let press = state.rack_origin + grab * state.rack.scale;
        frame(&mut state, vec![egui::Event::PointerMoved(press), egui::Event::PointerButton {
            pos: press, button: egui::PointerButton::Primary, pressed: true, modifiers,
        }]);
        let cursor = press + egui::vec2(40.0, 40.0);
        frame(&mut state, vec![egui::Event::PointerMoved(cursor)]);
        assert!(matches!(state.drag_state, DragState::DraggingModule { .. }));
        state.selected.insert(other);
        let zoom = state.rack_zoom;
        for wheel in [120.0, -240.0] {
            frame(&mut state, vec![egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, wheel), modifiers,
            }]);
            for _ in 0..30 {
                let offset = state.drag_delta().unwrap();
                let held = state.rack.module_rect(state.modules[id].pos, mt.size, state.rack_origin).translate(offset);
                assert!((held.min + grab * state.rack.scale - cursor).length() < 0.01);
                frame(&mut state, vec![]);
            }
        }
        assert_ne!(state.rack_zoom, zoom);
        let held = state.rack.module_rect(state.modules[id].pos, mt.size, state.rack_origin).translate(state.drag_delta().unwrap());
        let expected = snap(state.rack.to_canvas(held.min, state.rack_origin));
        frame(&mut state, vec![egui::Event::PointerButton {
            pos: cursor, button: egui::PointerButton::Primary, pressed: false, modifiers,
        }]);
        assert_eq!(state.modules[id].pos, expected);
        assert_eq!(state.modules[other].pos, [expected[0] + 600, expected[1]]);
    }

    #[test]
    fn align_snaps_to_grid_when_nothing_is_near() {
        let (p, g, _) = align([33.0, 7.0], STD, &[]);
        assert_eq!(p, [32, 0]);
        assert!(g.is_empty());
    }

    #[test]
    fn align_lines_up_side_by_side_and_same_top() {
        // drop just right of a module at (0, 0), a bit lower
        let (p, g, t) = align([MODULE_W as f32 + 5.0, 6.0], STD, &[([0, 0], STD)]);
        assert_eq!(t, vec![([0, 0], STD)]);
        assert_eq!(p, [MODULE_W, 0]);
        assert_eq!(g.len(), 2);
    }

    #[test]
    fn align_one_grid_gap_apart() {
        let (p, _, _) = align([(MODULE_W + GRID) as f32 + 3.0, 100.0], STD, &[([0, 0], STD)]);
        assert_eq!(p[0], MODULE_W + GRID);
    }

    #[test]
    fn far_away_modules_are_ignored() {
        // top would line up with a far module's bottom
        let (p, g, t) = align([-300.0, (MODULE_H + GRID) as f32 + 4.0], STD, &[([400, 0], STD)]);
        assert_eq!(p, snap([-300.0, (MODULE_H + GRID) as f32 + 4.0]));
        assert!(g.is_empty() && t.is_empty());
    }

    #[test]
    fn stacks_directly_below_a_near_module() {
        let (p, _, t) = align([3.0, (MODULE_H + GRID) as f32 + 5.0], STD, &[([0, 0], STD)]);
        assert_eq!(p, [0, MODULE_H + GRID]);
        assert_eq!(t, vec![([0, 0], STD)]);
    }

    // Click a page's name, type a new one, press Enter: the page takes it.
    fn rename_page(type_name: &str, ime: bool, fix: bool) -> (String, String) {
        crate::registry::load_modules(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/modules"));
        let ctx = egui::Context::default();
        let mut state = AppState::new(crate::sprite::SpriteCache { sheets: Default::default(), regions: Default::default() });
        state.ui_sounds.muted = true;
        state.fit_view_pending = false;
        let mt = crate::registry::find_module_type(type_name).unwrap();
        let id = state.add_module_at(&mt, [0, 0]);
        let modifiers = egui::Modifiers::default();
        let mut time = 0.0;
        let mut frame = |state: &mut AppState, mut events: Vec<egui::Event>| {
            time += 1.0 / 60.0;
            if fix {
                crate::app::ime_commits_as_text(&mut events);
            }
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 1000.0))),
                time: Some(time), events, ..Default::default()
            };
            let _ = ctx.run(input, |ctx| draw(ctx, state));
        };
        frame(&mut state, vec![]);
        frame(&mut state, vec![]);
        let r = state.rack.module_rect(state.modules[id].pos, mt.size, state.rack_origin);
        let s = r.height() / mt.size[1] as f32;
        let name = r.min + egui::vec2(r.width() / 2.0, 15.0 * s);
        frame(&mut state, vec![egui::Event::PointerMoved(name), egui::Event::PointerButton { pos: name, button: egui::PointerButton::Primary, pressed: true, modifiers }]);
        frame(&mut state, vec![egui::Event::PointerButton { pos: name, button: egui::PointerButton::Primary, pressed: false, modifiers }]);
        frame(&mut state, vec![]);
        let key = |k: egui::Key, pressed| egui::Event::Key { key: k, physical_key: None, pressed, repeat: false, modifiers };
        // select all, then type GAMING
        frame(&mut state, vec![egui::Event::Key { key: egui::Key::A, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::COMMAND }]);
        for (i, (k, t)) in [(egui::Key::G, "G"), (egui::Key::A, "A"), (egui::Key::M, "M"), (egui::Key::I, "I"), (egui::Key::N, "N"), (egui::Key::G, "G")].into_iter().enumerate() {
            if ime {
                // what egui-winit passes on from IBus on Wayland: the session
                // starts once, then every key is a bare commit
                use egui::ImeEvent::*;
                let mut ev = if i == 0 { vec![egui::Event::Ime(Enabled)] } else { vec![] };
                ev.extend([egui::Event::Ime(Commit(t.into())), egui::Event::Ime(Disabled)]);
                frame(&mut state, ev);
            } else {
                frame(&mut state, vec![key(k, true), egui::Event::Text(t.into())]);
                frame(&mut state, vec![key(k, false)]);
            }
        }
        let typed = state.rename_text.clone();
        frame(&mut state, vec![key(egui::Key::Enter, true)]);
        frame(&mut state, vec![key(egui::Key::Enter, false)]);
        (typed, apricott_common::deck::PageCfg::parse(&state.modules[id].device_name).name)
    }

    #[test]
    fn page_rename_takes_the_whole_name() {
        let whole = ("GAMING".to_string(), "GAMING".to_string());
        for ty in ["Stream Deck Page", "Stream Deck MK.2 Page"] {
            assert_eq!(rename_page(ty, false, true), whole, "{ty}, keys");
            assert_eq!(rename_page(ty, true, true), whole, "{ty}, input method");
        }
        // without the fix egui keeps only the first input-method commit
        assert_eq!(rename_page("Stream Deck MK.2 Page", true, false).0, "G");
    }

    #[test]
    fn ab_switch_sides_are_named_from_its_display() {
        crate::registry::load_modules(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/modules"));
        let ctx = egui::Context::default();
        let mut state = AppState::new(crate::sprite::SpriteCache { sheets: Default::default(), regions: Default::default() });
        state.ui_sounds.muted = true;
        state.fit_view_pending = false;
        let mt = crate::registry::find_module_type("A/B Switch").unwrap();
        let id = state.add_module_at(&mt, [0, 0]);
        let modifiers = egui::Modifiers::default();
        let mut time = 0.0;
        let mut frame = |state: &mut AppState, events: Vec<egui::Event>| {
            time += 1.0 / 60.0;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 1000.0))),
                time: Some(time), events, ..Default::default()
            };
            let _ = ctx.run(input, |ctx| draw(ctx, state));
        };
        frame(&mut state, vec![]);
        frame(&mut state, vec![]);
        let r = state.rack.module_rect(state.modules[id].pos, mt.size, state.rack_origin);
        let lcd = super::super::lcd::lcd_rect(r).center();
        let click = |at: egui::Pos2| vec![
            vec![egui::Event::PointerMoved(at), egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers }],
            vec![egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers }],
            vec![],
        ];
        for ev in click(lcd) {
            frame(&mut state, ev);
        }
        // A has focus: type, Tab to B, type, Enter
        frame(&mut state, vec![egui::Event::Text("Analog".into())]);
        frame(&mut state, vec![egui::Event::Key { key: egui::Key::Tab, physical_key: None, pressed: true, repeat: false, modifiers }]);
        frame(&mut state, vec![egui::Event::Text("Headphone".into())]);
        frame(&mut state, vec![egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers }]);
        frame(&mut state, vec![]);
        let names = apricott_common::control::AbNames::parse(&state.modules[id].device_name);
        assert_eq!((names.name_a.as_str(), names.name_b.as_str()), ("Analog", "Headphone"));
    }
}
