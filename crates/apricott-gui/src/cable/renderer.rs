use egui::{Pos2, Stroke};

use crate::art;
use crate::cable::physics::{self, CableMode};
use crate::cable::plug;
use crate::cable::routing::{route_path, route_paths, RoutePt};
use apricott_common::id::CableId;
use crate::state::AppState;
use crate::theme;

// ---- drawing ----

/// Draw every cable and any drag in progress, cables in the hand on `top`.
/// Returns the drawn polylines, loose-plug hit spots and the hovered cable.
pub fn draw_cables(
    painter: &egui::Painter,
    top: &egui::Painter,
    state: &AppState,
    rack_origin: Pos2,
) -> (Vec<(CableId, Vec<Pos2>)>, Vec<(usize, Pos2, f32)>, Option<CableId>) {
    let scale = state.rack.scale;
    let connector_size = 12.0 * scale;
    let physics_mode = state.cable_tweaks.mode == CableMode::Physics;
    // control and data jacks always get their own cable look
    let look = |jack: Option<apricott_common::id::JackId>, ci: usize| {
        match jack.and_then(|j| state.jacks.get(j)).map(|j| j.signal) {
            Some(apricott_common::jack::SignalKind::Control) => apricott_common::control::RIBBON,
            Some(apricott_common::jack::SignalKind::Data) => apricott_common::control::DATA_CABLE,
            _ => ci,
        }
    };

    // clipped cables run through their clip slots, routed together so ones
    // sharing clips lie side by side instead of stacking
    let clipped: Vec<CableId> = state.cables.keys().filter(|id| state.decor.routes.contains_key(id)).collect();
    let routes: Vec<&[crate::cable::routing::RoutePt]> = clipped.iter().map(|id| state.decor.routes[id].as_slice()).collect();
    let mut routed: std::collections::HashMap<CableId, Vec<Pos2>> = clipped.into_iter().zip(route_paths(&routes, scale)).collect();
    let mut paths: Vec<(CableId, Vec<Pos2>, usize, [i8; 2])> = Vec::new();
    let bend = physics::MIN_BEND * scale;
    let boot_end = |p: Pos2, up: bool| if up { p + egui::vec2(0.0, physics::UPRIGHT_LEAD * scale) } else { p };
    for (cable_id, cable) in &state.cables {
        let edges = [state.jack_edge(cable.from_jack), state.jack_edge(cable.to_jack)];
        let up = [state.jack_upright(cable.from_jack), state.jack_upright(cable.to_jack)];
        let ends = [state.jack_world_pos(cable.from_jack, rack_origin), state.jack_world_pos(cable.to_jack, rack_origin)];
        let stops = state.decor.routes.get(&cable_id).filter(|r| r.len() >= 2).map(|r| [r[1], r[r.len() - 2]]);
        let pts = if let Some(pts) = routed.remove(&cable_id) {
            pts
        } else if physics_mode {
            match state.cable_physics.get(&cable_id) {
                Some(phys) if phys.initialized && phys.nodes.len() >= 2 => path_from_nodes(&phys.nodes, up, bend),
                _ => continue,
            }
        } else {
            let [Some(a), Some(b)] = ends else { continue };
            bezier_path(boot_end(a, up[0]), boot_end(b, up[1]), scale)
        };
        let mut pts = pts;
        if pts.len() >= 2 {
            plug_end(&mut pts, edges[0], up[0], ends[0], stops.map(|s| s[0]), scale);
            pts.reverse();
            plug_end(&mut pts, edges[1], up[1], ends[1], stops.map(|s| s[1]), scale);
            pts.reverse();
        }
        if pts.len() >= 2 {
            paths.push((cable_id, pts, look(Some(cable.from_jack), cable.color_index), edges));
        }
    }

    // cables raised by a click are drawn last (on top), in raise order
    {
        let top = &state.decor.model.cable_top;
        let rank = |id: CableId| state.cable_key(id).and_then(|k| top.iter().position(|x| *x == k)).map_or(0, |i| i + 1);
        paths.sort_by_key(|(id, ..)| rank(*id));
    }

    // cable being dragged: a re-plugged clipped cable keeps its clip stops,
    // only the stretch to the plug in hand follows the cursor
    let drag: Option<(Vec<Pos2>, usize)> = state.cable_interaction.color_index().and_then(|ci| {
        let ci = look(state.cable_interaction.from_jack(), ci);
        let from = state.cable_interaction.from_jack();
        if let Some(route) = from.and_then(|j| state.decor.lift_route(j)) {
            // the plugged end, first
            let anchor_last = state.decor.lifted.iter().any(|l| Some(l.anchor) == from && l.picked_start);
            let mut pts = route_path(route, scale);
            if pts.len() >= 2 && from.is_some_and(|j| state.jack_upright(j)) {
                if anchor_last {
                    pts.reverse();
                    plug_end(&mut pts, 0, true, None, Some(route[route.len() - 2]), scale);
                    pts.reverse();
                } else {
                    plug_end(&mut pts, 0, true, None, Some(route[1]), scale);
                }
            }
            Some((pts, ci))
        } else {
            let jack = from?;
            let anchor = state.jack_world_pos(jack, rack_origin)?;
            let up = state.jack_upright(jack);
            let mut pts = if physics_mode {
                state.drag_cable_physics.as_ref().filter(|p| p.initialized && p.nodes.len() >= 2).map(|p| path_from_nodes(&p.nodes, [up, false], bend))?
            } else {
                let cursor = state.cable_interaction.cursor_pos()?;
                bezier_path(boot_end(anchor, up), cursor, scale)
            };
            if up {
                pts.insert(0, anchor);
            }
            Some((pts, ci))
        }
    });

    // loose cables: from the plugged jack (through any clips) to the plug
    // lying on the canvas
    let loose: Vec<(Vec<Pos2>, &crate::decor::LooseDraw)> = state
        .decor
        .loose_draw
        .iter()
        .map(|l| {
            let n = l.route.len();
            let up = [l.up && !l.loose_is_start, l.up && l.loose_is_start];
            let mut pts = if n > 2 { route_path(&l.route, scale) } else { bezier_path(boot_end(l.route[0].0, up[0]), boot_end(l.route[n - 1].0, up[1]), scale) };
            if pts.len() >= 2 {
                let stops = [l.route[1], l.route[n - 2]];
                let stop = |i: usize| (n > 2).then_some(stops[i]);
                plug_end(&mut pts, 0, up[0], Some(l.route[0].0), stop(0), scale);
                pts.reverse();
                plug_end(&mut pts, 0, up[1], Some(l.route[n - 1].0), stop(1), scale);
                pts.reverse();
            }
            (pts, l)
        })
        .filter(|(p, _)| p.len() >= 2)
        .collect();

    // Shift held: only the plugs sitting in jacks (no wires), so you can
    // still see which jacks are in use
    let plugs_only = state.cables_hidden;

    // a cable grabbed by its middle is in the hand too
    let held = match &state.decor.drag {
        Some(crate::decor::DecorDrag::Cable { key, .. }) => paths.iter().map(|(id, ..)| *id).find(|id| state.cable_key(*id) == Some(*key)),
        _ => None,
    };
    let pen = |id: CableId| if Some(id) == held { top } else { painter };

    // wires first, then plugs on top
    for (id, pts, ci, _) in paths.iter().filter(|_| !plugs_only) {
        draw_tube(pen(*id), pts, scale, *ci);
    }
    for (pts, l) in loose.iter().filter(|_| !plugs_only) {
        draw_tube(painter, pts, scale, l.color);
    }
    if let Some((pts, ci)) = drag.as_ref().filter(|_| !plugs_only) {
        draw_tube(top, pts, scale, *ci);
    }
    for (id, pts, ci, edges) in &paths {
        let painter = pen(*id);
        if edges.iter().any(|e| *e != 0) {
            // side-edge ports: the plug seen side-on, pushed in sideways
            let rev: Vec<Pos2> = pts.iter().rev().copied().collect();
            for (end, path, e) in [(pts[0], pts.as_slice(), edges[0]), (pts[pts.len() - 1], rev.as_slice(), edges[1])] {
                if e != 0 {
                    plug::draw_side_plug(painter, end, egui::vec2(e as f32, 0.0), connector_size);
                } else {
                    plug::draw_plugged(painter, end, plug::leave_dir(path, connector_size * 1.2), connector_size, *ci);
                }
            }
        } else {
            draw_plugs(painter, pts, connector_size, *ci, false);
        }
    }
    // wires go over other cables' plugs: draw each wire again on top,
    // leaving out the stretch inside its own plugs
    for (id, pts, ci, _) in paths.iter().filter(|_| !plugs_only) {
        let mid = trim_ends(pts, connector_size * 1.7);
        if mid.len() >= 2 {
            draw_tube(pen(*id), &mid, scale, *ci);
        }
    }
    // the cable under the pointer: a soft glow, drawn in front of the others
    let busy = state.cable_interaction.is_dragging()
        || !matches!(state.drag_state, crate::state::DragState::Idle)
        || held.is_some();
    let hover = painter.ctx().input(|i| i.pointer.hover_pos()).filter(|_| !busy && !plugs_only);
    // not when the pointer is over a popup or panel
    let hover = hover.filter(|p| painter.ctx().layer_id_at(*p).is_none_or(|l| l.order == egui::Order::Background || l.order == egui::Order::Middle));
    let mut hovered: Option<CableId> = None;
    if let Some(at) = hover {
        let reach = (theme::CABLE_WIDTH * scale * 0.5 + 5.0).max(6.0);
        let on = theme::CABLE_WIDTH * scale * 0.5;
        let hits: Vec<_> = paths
            .iter()
            .map(|(id, pts, ci, e)| (id, pts, ci, e, dist_to_polyline(at, pts)))
            .filter(|x| x.4 <= reach)
            .collect();
        // right on several (a crossing): the one drawn on top; else nearest
        let near = hits
            .iter()
            .rev()
            .find(|x| x.4 <= on)
            .or_else(|| hits.iter().min_by(|a, b| a.4.total_cmp(&b.4)))
            .map(|(id, pts, ci, e, d)| (*id, *pts, *ci, *e, *d));
        if let Some((id, pts, ci, edges, _)) = near {
            hovered = Some(*id);
            // a cable on a side port keeps its side plug on top
            let trimmed;
            let pts: &Vec<Pos2> = if edges.iter().any(|e| *e != 0) {
                trimmed = trim_ends(pts, connector_size * 1.7);
                &trimmed
            } else {
                pts
            };
            stroke_layers(painter, pts, "cable/held-glow", scale);
            draw_tube(painter, pts, scale, *ci);
            if edges.iter().all(|e| *e == 0) {
                draw_plugs(painter, pts, connector_size, *ci, false);
            }
        }
    }
    let mut hits = Vec::new();
    for (pts, l) in &loose {
        let (plugged, lying) = if l.loose_is_start { (pts.len() - 1, 0) } else { (0, pts.len() - 1) };
        let rev: Vec<Pos2> = pts.iter().rev().copied().collect();
        let (from_plug, from_lying) = if l.loose_is_start { (&rev, pts) } else { (pts, &rev) };
        plug::draw_plugged(painter, pts[plugged], plug::leave_dir(from_plug, connector_size * 1.2), connector_size, l.color);
        if plugs_only {
            continue;
        }
        let d = -plug::leave_dir(from_lying, connector_size * 1.2);
        plug::draw_loose(painter, pts[lying], d, connector_size, l.color);
        hits.push((l.index, pts[lying] + d * connector_size * 1.3, connector_size * 1.5));
    }
    if let Some((pts, ci)) = &drag {
        if pts.len() >= 2 {
            draw_plugs(top, pts, connector_size, *ci, true);
        }
    }

    // stereo pair drag: the partner cable
    if let Some(pd) = &state.pair_drag {
        if let Some(anchor) = state.jack_world_pos(pd.anchor, rack_origin) {
            let pts = if let Some(route) = state.decor.lift_route(pd.anchor) {
                route_path(route, scale)
            } else if physics_mode && pd.physics.initialized && pd.physics.nodes.len() >= 2 {
                path_from_nodes(&pd.physics.nodes, [false, false], bend)
            } else {
                bezier_path(anchor, pd.cursor, scale)
            };
            draw_tube(top, &pts, scale, pd.color_index);
            if pts.len() >= 2 {
                draw_plugs(top, &pts, connector_size, pd.color_index, true);
            }
        }
    }

    (paths.into_iter().map(|(id, pts, _, _)| (id, pts)).collect(), hits, hovered)
}

// both end plugs, seen from above (in the hand too)
fn draw_plugs(painter: &egui::Painter, pts: &[Pos2], size: f32, ci: usize, in_hand: bool) {
    let rev: Vec<Pos2> = pts.iter().rev().copied().collect();
    plug::draw_plugged(painter, pts[0], plug::leave_dir(pts, size * 1.2), size, ci);
    // a plug in the hand looks the same as a plugged one
    let _ = in_hand;
    plug::draw_plugged(painter, pts[pts.len() - 1], plug::leave_dir(&rev, size * 1.2), size, ci);
}


// ---- paths ----

// a cable hanging between two points as one sagging cubic bezier
fn bezier_path(start: Pos2, end: Pos2, scale: f32) -> Vec<Pos2> {
    let dist = (end - start).length();
    let sag = (30.0 + dist * 0.15) * scale;
    // control points hang straight down from each end
    let cp1 = Pos2::new(start.x, start.y + sag);
    let cp2 = Pos2::new(end.x, end.y + sag);
    sample_beziers(&[[start, cp1, cp2, end]])
}

// physics nodes as a curve, `upright` ends leaving straight down
fn path_from_nodes(nodes: &[Pos2], upright: [bool; 2], bend: f32) -> Vec<Pos2> {
    let mut segments = physics::catmull_rom_to_beziers(nodes);
    if segments.is_empty() {
        return nodes.to_vec();
    }
    if upright[0] {
        leave_down(&mut segments, bend);
    }
    if upright[1] {
        flip(&mut segments);
        leave_down(&mut segments, bend);
        flip(&mut segments);
    }
    sample_beziers(&segments)
}

// the first segment leaves straight down, bending no tighter than `bend`
fn leave_down(segments: &mut [[Pos2; 4]], bend: f32) {
    let s = &mut segments[0];
    let len = s[0].distance(s[3]);
    s[1] = s[0] + egui::vec2(0.0, (len * 0.5).max(bend.min(len)));
    // next node nearly straight above: loop round underneath. Faded in from two bends
    // aside to one, and over half a bend above, not switched: the cable sags to about
    // the same place at every zoom, and a hard line there would flip it as it zooms
    let (dx, up) = (s[3].x - s[0].x, s[0].y - s[3].y);
    let w = ((2.0 - dx.abs() / bend.max(1e-3)).clamp(0.0, 1.0) * (up / (0.5 * bend).max(1e-3)).clamp(0.0, 1.0)).clamp(0.0, 1.0);
    if w <= 0.0 {
        return;
    }
    let side = if dx == 0.0 { 1.0 } else { dx.signum() };
    s[2] = s[2] + (Pos2::new(s[0].x + side * bend, s[1].y) - s[2]) * w;
    let (p2, p3) = (s[2], s[3]);
    // and leave it the way it arrives, so no corner
    if let Some(next) = segments.get_mut(1) {
        let d = (p3 - p2).normalized();
        next[1] = next[1] + (p3 + d * next[0].distance(next[1]) - next[1]) * w;
    }
}

// segments in reverse, each one turned round
fn flip(segments: &mut [[Pos2; 4]]) {
    segments.reverse();
    for s in segments.iter_mut() {
        s.reverse();
    }
}

fn sample_beziers(segments: &[[Pos2; 4]]) -> Vec<Pos2> {
    const STEPS: usize = 14;
    let mut pts = Vec::with_capacity(segments.len() * STEPS + 1);
    for (si, &[p0, p1, p2, p3]) in segments.iter().enumerate() {
        for i in 0..=STEPS {
            if si > 0 && i == 0 {
                continue; // shared with the previous segment's end
            }
            let t = i as f32 / STEPS as f32;
            let u = 1.0 - t;
            let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
            pts.push(Pos2::new(
                w[0] * p0.x + w[1] * p1.x + w[2] * p2.x + w[3] * p3.x,
                w[0] * p0.y + w[1] * p1.y + w[2] * p2.y + w[3] * p3.y,
            ));
        }
    }
    pts.dedup_by(|a, b| (*a - *b).length_sq() < 0.01);
    pts
}

// ---- cable looks ----

// cable drawn as its cross-section art: each layer stroked along the path, offset sideways
fn stroke_layers(painter: &egui::Painter, pts: &[Pos2], name: &str, scale: f32) {
    for l in art::strokes(name) {
        let path = if l.offset.abs() > 0.01 { offset_side(pts, l.offset * scale) } else { pts.to_vec() };
        painter.add(egui::Shape::line(path, Stroke::new(l.width * scale, l.color)));
    }
}

fn draw_tube(painter: &egui::Painter, pts: &[Pos2], scale: f32, color_index: usize) {
    if pts.len() < 2 {
        return;
    }
    stroke_layers(painter, pts, &tube_art(color_index), scale);
}

fn tube_art(color_index: usize) -> String {
    match color_index {
        apricott_common::control::RIBBON => "cable/control-ribbon-cross-section".into(),
        apricott_common::control::DATA_CABLE => "cable/data-cross-section".into(),
        _ => format!("cable/{}-cross-section", theme::color_name(color_index)),
    }
}

// shift sideways by `d` along each point's normal
fn offset_side(pts: &[Pos2], d: f32) -> Vec<Pos2> {
    (0..pts.len())
        .map(|i| {
            let a = pts[i.saturating_sub(1)];
            let b = pts[(i + 1).min(pts.len() - 1)];
            let t = (b - a).normalized();
            let n = if t.is_finite() { egui::vec2(-t.y, t.x) } else { egui::vec2(0.0, 1.0) };
            pts[i] + n * d
        })
        .collect()
}

// ---- path helpers ----

// run pts[0] straight out of the plug, then curve back in before `stop`
fn plug_end(pts: &mut Vec<Pos2>, edge: i8, up: bool, jack: Option<Pos2>, stop: Option<RoutePt>, scale: f32) {
    // upright: from the boot end
    let boot = physics::UPRIGHT_LEAD * scale;
    let bend = physics::MIN_BEND * scale;
    if edge != 0 {
        // out of the end of the side plug
        let lead = crate::ui::panel::ART_JACK * scale * 1.55;
        lead_out(pts, egui::vec2(edge as f32, 0.0), lead, lead * 4.0, 0.0);
    } else if let (true, Some((c, half, _))) = (up, stop) {
        let reach = (boot * 4.0).max(bend * 1.5).min(pts[0].distance(c) - half.length()).max(boot * 1.5);
        lead_out(pts, egui::vec2(0.0, 1.0), boot, reach, bend);
    } else if let (true, Some(j)) = (up, jack) {
        // the path starts at the boot end: add the stub from the jack
        pts.insert(0, j);
    }
}

// run straight along `dir` for `lead`, then curve into the rest
fn lead_out(pts: &mut Vec<Pos2>, dir: egui::Vec2, lead: f32, reach: f32, min_r: f32) {
    let a = pts[0];
    let out = a + dir * lead;
    // rejoin a little way along, heading the way the cable already goes there;
    // cubic tangent at both ends so no corners
    let mut k = 1;
    while k < pts.len() - 1 && pts[k].distance(a) < reach {
        k += 1;
    }
    let target = pts[k];
    let along = if k + 1 < pts.len() { pts[k + 1] - pts[k] } else { pts[k] - pts[k - 1] };
    let along = if along.length() > 0.01 { along.normalized() } else { (target - out).normalized() };
    // the bend's floor gives way to the room ahead when the route carries on that
    // way close by (a clip just under an upright plug): a full bend would dive past
    // it and loop back
    let room = (target - out).dot(dir);
    let floor = if room >= min_r * 0.5 { min_r.min(room) } else { min_r };
    let d = (out.distance(target).max(1.0) * 0.4).max(floor);
    let (p0, p1, p2, p3) = (out, out + dir * d, target - along * d, target);
    let curve: Vec<Pos2> = (1..16)
        .map(|i| {
            let t = i as f32 / 16.0;
            let u = 1.0 - t;
            let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
            Pos2::new(
                w[0] * p0.x + w[1] * p1.x + w[2] * p2.x + w[3] * p3.x,
                w[0] * p0.y + w[1] * p1.y + w[2] * p2.y + w[3] * p3.y,
            )
        })
        .collect();
    let rest: Vec<Pos2> = pts[k..].to_vec();
    pts.clear();
    pts.push(a);
    pts.push(out);
    pts.extend(curve);
    pts.extend(rest);
}

// drop the first and last `cut` of the length
fn trim_ends(pts: &[Pos2], cut: f32) -> Vec<Pos2> {
    let from_start = |pts: &[Pos2]| -> Vec<Pos2> {
        let mut acc = 0.0;
        for i in 1..pts.len() {
            let seg = pts[i - 1].distance(pts[i]);
            if acc + seg >= cut {
                let t = if seg > 0.0 { (cut - acc) / seg } else { 0.0 };
                let mut out = vec![pts[i - 1] + (pts[i] - pts[i - 1]) * t];
                out.extend_from_slice(&pts[i..]);
                return out;
            }
            acc += seg;
        }
        Vec::new()
    };
    let a = from_start(pts);
    let rev: Vec<Pos2> = a.into_iter().rev().collect();
    let b = from_start(&rev);
    b.into_iter().rev().collect()
}

fn dist_to_polyline(p: Pos2, pts: &[Pos2]) -> f32 {
    pts.windows(2)
        .map(|w| {
            let (a, b) = (w[0], w[1]);
            let ab = b - a;
            let t = if ab.length_sq() > 0.0 { ((p - a).dot(ab) / ab.length_sq()).clamp(0.0, 1.0) } else { 0.0 };
            p.distance(a + ab * t)
        })
        .fold(f32::MAX, f32::min)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_upright_plug_loops_under_its_cable_gradually_as_the_next_node_comes_overhead() {
        let bend = physics::MIN_BEND;
        // a hanging cable leaving an upright plug, its next node up and off to the side by `dx`
        let path = |dx: f32| path_from_nodes(&[Pos2::new(0.0, 0.0), Pos2::new(dx, -40.0), Pos2::new(dx + 20.0, -120.0)], [true, false], bend);
        let far = |p: &[Pos2], q: &[Pos2]| p.iter().map(|a| q.iter().map(|b| a.distance(*b)).fold(f32::MAX, f32::min)).fold(0.0, f32::max);
        // nothing jumps as the node passes the old cut-off at one bend aside (the
        // physics puts it a little either side of that at different zooms)
        for dx in [bend, 2.0 * bend] {
            let (a, b) = (path(dx - 0.05), path(dx + 0.05));
            let d = far(&a, &b).max(far(&b, &a));
            assert!(d < 0.5, "{d:.1} px jump at {dx} aside");
        }
        // overhead it still loops round underneath; well aside it doesn't
        let lowest = |p: Vec<Pos2>| p.iter().map(|p| p.y).fold(f32::MIN, f32::max);
        assert!(lowest(path(5.0)) > 10.0);
        assert!(lowest(path(3.0 * bend)) < lowest(path(5.0)));
    }
}
