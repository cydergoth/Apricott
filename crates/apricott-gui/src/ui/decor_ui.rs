//! Canvas decor: areas, notes and clips. Visual only, never changes routing.

use apricott_common::id::{JackId, ModuleId};
use apricott_common::module::{overlaps_sized, snap, MODULE_H, MODULE_W};

use super::rack_viewport;
use crate::art;
use crate::decor::{self, Area, Clip, DecorDrag, DecorItem, DecorRef, DecorTool, Held, Note, Part};
use crate::state::AppState;

// grab a cable within this many screen px of its middle
const CABLE_GRAB_RADIUS: f32 = 8.0;
// but not this close to its plugs, those are for re-patching
const CABLE_END_CLEAR: f32 = 24.0;
// a grabbed cable drops into a free slot this close
const SLOT_SNAP: f32 = 14.0;

// over a module or its open gutter
fn module_at(state: &AppState, pos: egui::Pos2, origin: egui::Pos2) -> bool {
    state.modules.values().any(|m| state.module_box_rect(m, origin).contains(pos))
}

// ---- cable routes ----

// jack_world_pos already includes the module drag, don't add it again
fn live_jack_pos(state: &AppState, jack: JackId, origin: egui::Pos2) -> Option<egui::Pos2> {
    state.jack_world_pos(jack, origin)
}

// `r` (canvas px) overlaps a module not in `skip`, or its open gutter
fn clip_on_module(state: &AppState, r: [i32; 4], skip: &[ModuleId]) -> bool {
    state.module_boxes(|id| skip.contains(&id)).iter().any(|(p, sz)| overlaps_sized(*p, *sz, [r[0], r[1]], [r[2], r[3]]))
}

// the open gutter under `pos` (screen), as a clip index
fn gutter_under(state: &AppState, pos: egui::Pos2, origin: egui::Pos2) -> Option<usize> {
    state.decor.gutter_at(state.rack.to_canvas(pos, origin))
}

// a new clip in gutter `g`, its left edge near canvas `x`; None (with the bump sound)
// if another clip is in the way
fn add_gutter_clip(state: &mut AppState, g: usize, x: f32) -> Option<usize> {
    let d = &mut state.decor;
    d.model.clips.push(Clip { slots: 1, ..Default::default() });
    let i = d.model.clips.len() - 1;
    d.mount_clip(i, Some(g), x);
    let m = d.model.clips[i].mount;
    if m.is_none_or(|m| d.mount_taken(m.owner, m.gutter, m.x, i)) {
        d.model.clips.pop();
        state.ui_sounds.play_module_in();
        return None;
    }
    d.select_only(DecorRef::Clip(i));
    d.changed = true;
    state.selected.clear();
    state.ui_sounds.play_jack_in();
    Some(i)
}

// clip `i` sits in a gutter where another clip already is
fn mount_clash(state: &AppState, i: usize) -> bool {
    let d = &state.decor;
    d.model.clips.get(i).and_then(|c| c.mount).is_some_and(|m| d.mount_taken(m.owner, m.gutter, m.x, i))
}

// change clip `i`, unless that puts it on a module
fn edit_clip(state: &mut AppState, i: usize, f: impl FnOnce(&mut Clip)) {
    let Some(mut c) = state.decor.model.clips.get(i).cloned() else { return };
    f(&mut c);
    if c == state.decor.model.clips[i] {
        return;
    }
    if clip_on_module(state, c.rect(), &[]) {
        state.ui_sounds.play_module_in();
        return;
    }
    state.decor.model.clips[i] = c;
    state.decor.changed = true;
}

/// Route every clipped cable this frame and drop clips of cables that are gone.
pub fn compute_routes(state: &mut AppState, origin: egui::Pos2, cursor: Option<egui::Pos2>) {
    state.decor.routes.clear();
    let keys: std::collections::HashMap<decor::CableKey, apricott_common::id::CableId> =
        state.cables.keys().filter_map(|id| state.cable_key(id).map(|k| (k, id))).collect();
    if !state.modules.is_empty() && !state.cable_interaction.is_dragging() {
        // a loose cable goes with its module, or when that jack gets a real cable
        let before = state.decor.model.loose.len();
        let alive: Vec<bool> = state
            .decor
            .model
            .loose
            .iter()
            .map(|l| {
                state.jack_at_addr(l.anchor).is_some_and(|j| !state.cables.values().any(|c| c.from_jack == j || c.to_jack == j))
            })
            .collect();
        let mut it = alive.iter();
        state.decor.model.loose.retain(|_| *it.next().unwrap_or(&true));
        if state.decor.model.loose.len() != before {
            state.decor.changed = true;
        }
        let loose_keys: Vec<decor::CableKey> = state.decor.model.loose.iter().map(|l| l.key).collect();
        for c in &mut state.decor.model.clips {
            c.held.retain(|h| keys.contains_key(&h.cable) || loose_keys.contains(&h.cable));
        }
    }
    compute_loose(state, origin);
    let scale = state.rack.scale;
    let grabbed = match &state.decor.drag {
        Some(DecorDrag::Cable { key, .. }) => Some(*key),
        _ => None,
    };
    for (key, id) in &keys {
        let mut pts: Vec<(egui::Pos2, egui::Vec2, u32, usize, [f32; 2])> = state
            .decor
            .model
            .clips
            .iter()
            .enumerate()
            .filter(|(_, c)| !c.hidden)
            .flat_map(|(ci, c)| {
                c.held
                    .iter()
                    .filter(|h| h.cable == *key)
                    .map(move |h| (decor::to_screen(c.slot_point(h.slot), origin, scale), c.pass_dir() * c.channel_half() * scale, h.seq, ci, c.bar_ends(h.slot).map(|e| e * scale)))
            })
            .collect();
        if pts.is_empty() && grabbed != Some(*key) {
            continue;
        }
        let Some(c) = state.cables.get(*id) else { continue };
        let (Some(a), Some(b)) = (live_jack_pos(state, c.from_jack, origin), live_jack_pos(state, c.to_jack, origin)) else {
            continue;
        };
        decor::order_points(a, b, &mut pts, |p| (p.2, p.0));
        if grabbed == Some(*key) {
            // grabbed point goes where it adds the least length
            let target = state.decor.slot_target.and_then(|(ci, s)| {
                state.decor.model.clips.get(ci).map(|c| (ci, decor::to_screen(c.slot_point(s), origin, scale), c.pass_dir() * c.channel_half() * scale, c.bar_ends(s).map(|e| e * scale)))
            });
            if let Some((tci, ..)) = target {
                pts.retain(|p| p.3 != tci); // already in this clip
            }
            if let Some((p, d, e)) = target.map(|t| (t.1, t.2, t.3)).or(cursor.map(|p| (p, egui::Vec2::ZERO, [0.0; 2]))) {
                let stops: Vec<egui::Pos2> = pts.iter().map(|x| x.0).collect();
                let i = decor::best_insert(a, b, &stops, p);
                pts.insert(i, (p, d, 0, usize::MAX, e));
            }
        }
        if pts.is_empty() {
            continue;
        }
        let mut mounted: Vec<bool> = pts.iter().map(|p| state.decor.model.clips.get(p.3).is_some_and(|c| c.mount.is_some())).collect();
        let mut route = vec![(a, egui::Vec2::ZERO, [0.0; 2])];
        route.extend(pts.into_iter().map(|p| (p.0, p.1, p.4)));
        route.push((b, egui::Vec2::ZERO, [0.0; 2]));
        ease_gutter_ends(&mut route, &mut mounted, scale);
        state.decor.routes.insert(*id, route);
    }
    compute_lift_routes(state, origin);
}

// loose cables run from the plugged jack through their stops to the plug
fn compute_loose(state: &mut AppState, origin: egui::Pos2) {
    let scale = state.rack.scale;
    let mut out = Vec::new();
    for (index, l) in state.decor.model.loose.iter().enumerate() {
        let Some(jack) = state.jack_at_addr(l.anchor) else { continue };
        let Some(anchor) = live_jack_pos(state, jack, origin) else { continue };
        let plug = decor::to_screen(l.at, origin, scale);
        let (a, b) = if l.picked_start { (plug, anchor) } else { (anchor, plug) };
        let mut pts: Vec<(egui::Pos2, egui::Vec2, u32, [f32; 2], bool)> = state
            .decor
            .model
            .clips
            .iter()
            .filter(|c| !c.hidden)
            .flat_map(|c| {
                c.held
                    .iter()
                    .filter(|h| h.cable == l.key)
                    .map(move |h| (decor::to_screen(c.slot_point(h.slot), origin, scale), c.pass_dir() * c.channel_half() * scale, h.seq, c.bar_ends(h.slot).map(|e| e * scale), c.mount.is_some()))
            })
            .collect();
        decor::order_points(a, b, &mut pts, |p| (p.2, p.0));
        let mut mounted: Vec<bool> = pts.iter().map(|p| p.4).collect();
        let mut route = vec![(a, egui::Vec2::ZERO, [0.0; 2])];
        route.extend(pts.into_iter().map(|p| (p.0, p.1, p.3)));
        route.push((b, egui::Vec2::ZERO, [0.0; 2]));
        ease_gutter_ends(&mut route, &mut mounted, scale);
        out.push(decor::LooseDraw { index, route, loose_is_start: l.picked_start, up: state.jack_upright(jack), color: l.color });
    }
    state.decor.loose_draw = out;
}

// a clipped cable picked up by one plug keeps its stops
fn compute_lift_routes(state: &mut AppState, origin: egui::Pos2) {
    state.decor.lift_routes.clear();
    if !state.cable_interaction.is_dragging() {
        return;
    }
    let scale = state.rack.scale;
    let mut out = Vec::new();
    for l in &state.decor.lifted {
        let hand = if state.cable_interaction.from_jack() == Some(l.anchor) {
            state.cable_interaction.cursor_pos()
        } else {
            state.pair_drag.as_ref().filter(|pd| pd.anchor == l.anchor).map(|pd| pd.cursor)
        };
        let (Some(hand), Some(anchor)) = (hand, live_jack_pos(state, l.anchor, origin)) else { continue };
        let (a, b) = if l.picked_start { (hand, anchor) } else { (anchor, hand) };
        let mut pts: Vec<(egui::Pos2, egui::Vec2, u32, [f32; 2], bool)> = state
            .decor
            .model
            .clips
            .iter()
            .filter(|c| !c.hidden)
            .flat_map(|c| {
                c.held
                    .iter()
                    .filter(|h| h.cable == l.key)
                    .map(move |h| (decor::to_screen(c.slot_point(h.slot), origin, scale), c.pass_dir() * c.channel_half() * scale, h.seq, c.bar_ends(h.slot).map(|e| e * scale), c.mount.is_some()))
            })
            .collect();
        if pts.is_empty() {
            continue;
        }
        decor::order_points(a, b, &mut pts, |p| (p.2, p.0));
        let mut mounted: Vec<bool> = pts.iter().map(|p| p.4).collect();
        let mut route = vec![(a, egui::Vec2::ZERO, [0.0; 2])];
        route.extend(pts.into_iter().map(|p| (p.0, p.1, p.3)));
        route.push((b, egui::Vec2::ZERO, [0.0; 2]));
        ease_gutter_ends(&mut route, &mut mounted, scale);
        out.push((l.anchor, route));
    }
    state.decor.lift_routes = out;
}

/// A cable held in a gutter's clips runs along the groove until it's level with its
/// plug, then turns to it. At each end of `route` (jack, stops..., jack) whose
/// neighbouring stop is a clip in a gutter (`mounted[i]` for stop `i + 1`) and whose
/// jack is off to the side of the gutter:
/// - a clip well short of the jack has its channel carried on along the groove to
///   just before the jack, so the cable stays in the groove up to the turn;
/// - a clip a little short of it is left as it is: the cable turns tighter out of it;
/// - a clip under the jack (or just past it), which the cable can't bend round to
///   the jack from, has its channel moved back to the tightest turn before the jack:
///   the cable turns from the groove there, often still inside the clip, not looping
///   back from past it. If the next clip already reaches that far, the cable turns
///   from that one.
fn ease_gutter_ends(route: &mut Vec<crate::cable::routing::RoutePt>, mounted: &mut Vec<bool>, scale: f32) {
    let r = crate::cable::routing::CORNER_R * scale;
    // the router's curve off a channel reaches 2.5 corner radii along it: ending the
    // channel that far short of the plug turns the cable straight onto it. It can
    // turn in half that, a little over a radius (any less and the router takes the
    // plug for behind the channel and loops round): near a card's edge there's
    // often no more room than that
    let lead = 2.5 * r;
    let tight = 1.25 * r;
    // jacks and clips sit on a 16 px grid, so a distance often lands right on one of
    // these lines; this much leeway keeps it on the same side at every zoom
    let eps = 0.25 * scale;
    let channel = |a: f32, b: f32, y: f32, ends: [f32; 2]| (egui::pos2((a + b) * 0.5, y), egui::vec2(((b - a) * 0.5).abs(), 0.0), ends);
    for start in [true, false] {
        for _ in 0..3 {
            let n = route.len();
            if n < 3 {
                return;
            }
            let (stop, jack, other) = if start { (1, 0, 2) } else { (n - 2, n - 1, n - 3) };
            if !mounted.get(stop - 1).copied().unwrap_or(false) {
                break;
            }
            let ((c, d, ends), j) = (route[stop], route[jack].0);
            // only along a gutter, with the plug off to its side: a gutter above a row of
            // inputs has its lowest groove only a radius and a half over them
            let aside = (j.y - c.y).abs();
            if d.y.abs() > 1e-3 || aside < tight - eps {
                break;
            }
            // the way the cable goes on from the jack's end of the gutter
            let away = if route[other].0.x >= j.x - eps { 1.0 } else { -1.0 };
            let half = d.x.abs();
            // from the jack to the clip's side nearest it
            let ahead = (c.x - j.x) * away;
            let gap = ahead - half;
            if gap >= lead - eps {
                // well short of the jack: on along the groove to the turn. Unless the plug
                // is close beside the groove, as a jack off the card often is: the
                // router's own curve gets there
                if aside >= 2.0 * r - eps {
                    route[stop] = channel(j.x + away * lead, c.x + away * half, c.y, ends);
                }
                break;
            }
            if gap >= tight - eps || ahead <= -2.0 * lead + eps {
                // a little short: a tighter turn out of the clip. Well past the jack:
                // it was put there, it loops back round
                break;
            }
            // under the jack: the turn comes before it, unless the next clip is already there
            let near = j.x + away * tight;
            let other_stop = other != 0 && other != n - 1;
            // (within 0.75 px: ends sit on whole and half pixels, so never a tie)
            if other_stop && (route[other].0.x - away * route[other].1.x.abs() - near) * away <= 0.75 * scale {
                route.remove(stop);
                mounted.remove(stop - 1);
                continue;
            }
            route[stop] = channel(near, near + away * scale, c.y, ends);
            break;
        }
    }
}

fn loose_at(state: &AppState, pos: egui::Pos2) -> Option<usize> {
    state
        .decor
        .loose_hits
        .iter()
        .filter(|(_, c, r)| c.distance(pos) <= *r)
        .min_by(|a, b| a.1.distance(pos).total_cmp(&b.1.distance(pos)))
        .map(|h| h.0)
}

fn cable_ends(state: &AppState, key: decor::CableKey, origin: egui::Pos2) -> Option<(egui::Pos2, egui::Pos2)> {
    let id = state.cables.keys().find(|id| state.cable_key(*id) == Some(key))?;
    let c = state.cables.get(id)?;
    Some((live_jack_pos(state, c.from_jack, origin)?, live_jack_pos(state, c.to_jack, origin)?))
}

// new stops go where they add the least length, then get renumbered
fn add_stop(state: &mut AppState, key: decor::CableKey, ci: usize, slot: u8, from: Option<(usize, u32)>, origin: egui::Pos2) {
    let scale = state.rack.scale;
    let Some(clip) = state.decor.model.clips.get_mut(ci) else { return };
    if let Some(h) = clip.held.iter_mut().find(|h| h.cable == key) {
        h.slot = slot;
        return;
    }
    if let Some((_, seq)) = from.filter(|f| f.0 == ci && f.1 > 0) {
        clip.held.push(Held { slot, cable: key, seq });
        return;
    }
    let new_pt = decor::to_screen(clip.slot_point(slot), origin, scale);
    clip.held.push(Held { slot, cable: key, seq: 0 });
    let new_hi = clip.held.len() - 1;
    let Some((a, b)) = cable_ends(state, key, origin) else { return };
    let mut stops: Vec<(usize, usize, egui::Pos2, u32)> = state
        .decor
        .model
        .clips
        .iter()
        .enumerate()
        .flat_map(|(ci, c)| {
            c.held
                .iter()
                .enumerate()
                .filter(|(_, h)| h.cable == key)
                .map(move |(hi, h)| (ci, hi, decor::to_screen(c.slot_point(h.slot), origin, scale), h.seq))
        })
        .filter(|s| (s.0, s.1) != (ci, new_hi))
        .collect();
    decor::order_points(a, b, &mut stops, |s| (s.3, s.2));
    let pts: Vec<egui::Pos2> = stops.iter().map(|s| s.2).collect();
    let i = decor::best_insert(a, b, &pts, new_pt);
    stops.insert(i, (ci, new_hi, new_pt, 0));
    for (n, (sci, shi, _, _)) in stops.into_iter().enumerate() {
        if let Some(h) = state.decor.model.clips.get_mut(sci).and_then(|c| c.held.get_mut(shi)) {
            h.seq = n as u32 + 1;
        }
    }
}

// clipped cable in a groove at `p` as (clip, held index)
fn held_at(state: &AppState, p: egui::Pos2, origin: egui::Pos2) -> Option<(usize, usize)> {
    let scale = state.rack.scale;
    for (ci, c) in state.decor.model.clips.iter().enumerate().rev().filter(|(_, c)| !c.hidden) {
        if !c.screen_rect(origin, scale).expand(2.0).contains(p) {
            continue;
        }
        for (hi, hd) in c.held.iter().enumerate() {
            let sp = decor::to_screen(c.slot_point(hd.slot), origin, scale);
            // across the groove, which runs along pass_dir
            let across = if c.pass_dir().x != 0.0 { (p.y - sp.y).abs() } else { (p.x - sp.x).abs() };
            if across <= c.slot_half() * scale + 1.0 {
                return Some((ci, hi));
            }
        }
    }
    None
}

// ---- drawing ----

// grid-snapped [x, y, w, h] for an item dropped centred at `c`
fn place_rect(item: DecorItem, vertical: bool, c: [f32; 2]) -> [i32; 4] {
    let [w, h] = item.size(vertical);
    let at = snap([c[0] - w as f32 / 2.0, c[1] - h as f32 / 2.0]);
    [at[0], at[1], w, h]
}

/// Draw a catalog item at screen rect `r`.
pub fn draw_item(painter: &egui::Painter, item: DecorItem, vertical: bool, r: egui::Rect, scale: f32) {
    match item {
        DecorItem::Clip(n) => {
            let c = Clip { pos: [0, 0], slots: n, vertical, held: Vec::new(), ..Default::default() };
            decor::draw_clip_body(painter, &c, r.min, scale);
            decor::draw_clip_teeth(painter, &c, r.min, scale);
        }
        DecorItem::Area => {
            let [w, h] = item.size(false);
            decor::draw_area(painter, &Area { rect: [0, 0, w, h], color: 0, label: String::new() }, r, scale, false)
        }
        DecorItem::Note => {
            let [w, h] = item.size(false);
            decor::draw_note(painter, &Note::new([0, 0, w, h]), r, scale, false)
        }
    }
}

// where a dragged-in item would land
fn draw_place_ghost(painter: &egui::Painter, state: &AppState, origin: egui::Pos2, cursor: Option<egui::Pos2>, clips: bool) {
    let (Some(DecorDrag::Place { item, vertical }), Some(c)) = (&state.decor.drag, cursor) else { return };
    if matches!(item, DecorItem::Clip(_) | DecorItem::Note) != clips {
        return;
    }
    let scale = state.rack.scale;
    let r = place_rect(*item, *vertical, state.rack.to_canvas(c, origin));
    // over an open gutter, a clip drops into it
    if let (DecorItem::Clip(_), Some(g)) = (item, gutter_under(state, c, origin)) {
        let mut d = decor::DecorUi::default();
        d.model.clips = vec![state.decor.model.clips[g].clone(), Clip::default()];
        d.mount_clip(1, Some(0), r[0] as f32);
        let ghost = &d.model.clips[1];
        let m = ghost.mount.unwrap_or(decor::Mount { owner: 0, gutter: 0, x: 0, line: None });
        decor::draw_clip_body(painter, ghost, origin, scale);
        decor::draw_clip_teeth(painter, ghost, origin, scale);
        draw_place_outline(painter, state.decor.mount_taken(m.owner, m.gutter, m.x, usize::MAX), ghost.screen_rect(origin, scale));
        return;
    }
    let sr = decor::screen_rect(r, origin, scale);
    draw_item(painter, *item, *vertical, sr, scale);
    draw_place_outline(painter, matches!(item, DecorItem::Clip(_)) && clip_on_module(state, r, &[]), sr);
}

// green where it can go, red where it can't
fn draw_place_outline(painter: &egui::Painter, blocked: bool, sr: egui::Rect) {
    let name = if blocked { "decor/place-blocked" } else { "decor/place-ok" };
    art::draw9(painter, name, sr.expand(2.0), 1.0, [5.0; 4], egui::Color32::WHITE);
}

/// Areas, plus the outline of one being drawn.
pub fn draw_under(painter: &egui::Painter, state: &AppState, origin: egui::Pos2, cursor: Option<egui::Pos2>) {
    let scale = state.rack.scale;
    let d = &state.decor;
    for (i, a) in d.model.areas.iter().enumerate() {
        decor::draw_area(painter, a, decor::screen_rect(a.rect, origin, scale), scale, d.is_selected(DecorRef::Area(i)));
    }
    if let (Some(DecorDrag::Create { tool, start }), Some(c)) = (&d.drag, cursor) {
        let r = decor::rect_from_drag(*start, state.rack.to_canvas(c, origin), decor::min_size(*tool));
        let sr = decor::screen_rect(r, origin, scale);
        let _ = tool;
        decor::draw_area(painter, &Area { rect: r, color: next_area_color(state), label: String::new() }, sr, scale, false);
    }
    draw_place_ghost(painter, state, origin, cursor, false);
}

/// Clip bodies, drawn before the cables: gutters first, under the clips in them.
pub fn draw_clip_bases(painter: &egui::Painter, state: &AppState, origin: egui::Pos2) {
    let shown = || state.decor.model.clips.iter().filter(|c| !c.hidden);
    for c in shown().filter(|c| c.is_gutter()).chain(shown().filter(|c| !c.is_gutter())) {
        decor::draw_clip_body(painter, c, origin, state.rack.scale);
    }
}

/// Clip teeth, highlight and selection, and a clip being placed, over the cables.
pub fn draw_over(painter: &egui::Painter, state: &AppState, origin: egui::Pos2, cursor: Option<egui::Pos2>) {
    let scale = state.rack.scale;
    for (i, c) in state.decor.model.clips.iter().enumerate().filter(|(_, c)| !c.hidden) {
        decor::draw_clip_teeth(painter, c, origin, scale);
        let hl = state.decor.slot_target.filter(|(ci, _)| *ci == i).map(|(_, s)| s);
        decor::draw_clip(painter, c, origin, scale, state.decor.is_selected(DecorRef::Clip(i)), hl);
    }
    draw_place_ghost(painter, state, origin, cursor, true);
}

/// Sticky notes, over the modules and under the cables.
pub fn draw_notes(painter: &egui::Painter, state: &AppState, origin: egui::Pos2) {
    let scale = state.rack.scale;
    for (i, n) in state.decor.model.notes.iter().enumerate() {
        decor::draw_note(painter, n, decor::screen_rect(n.rect, origin, scale), scale, state.decor.is_selected(DecorRef::Note(i)));
    }
}

/// R turns the clip being placed or held, or the selected or hovered one.
pub fn rotate_key(state: &mut AppState, cursor: Option<egui::Pos2>) {
    match &mut state.decor.drag {
        // a clip in the hand turns about the pointer, the slot held stays under it
        Some(DecorDrag::Move { what: DecorRef::Clip(i), grab, decor, carried, turned, .. }) if decor.is_empty() && carried.is_empty() => {
            // a clip in a gutter lies across it
            if let Some(c) = state.decor.model.clips.get_mut(*i).filter(|c| c.mount.is_none()) {
                c.vertical = !c.vertical;
                *grab = [grab[1], grab[0]];
                *turned = !*turned;
                state.decor.changed = true;
            }
            return;
        }
        // not while anything else is in the hand
        Some(DecorDrag::Move { .. }) => return,
        Some(DecorDrag::Place { item: DecorItem::Clip(_), vertical }) => {
            *vertical = !*vertical;
            return;
        }
        _ => {}
    }
    let origin = state.rack_origin;
    let target = match state.decor.sel {
        Some(DecorRef::Clip(i)) => Some(i),
        _ => cursor.and_then(|p| match decor::hit(&state.decor, p, origin, state.rack.scale, false) {
            Some((DecorRef::Clip(i), _)) => Some(i),
            _ => None,
        }),
    };
    if let Some(i) = target {
        rotate_clip(state, i);
    }
}

// turn clip `i` about its centre, or about a corner if the centre puts it on a module
fn rotate_clip(state: &mut AppState, i: usize) {
    // a clip in a gutter lies across it
    let Some(mut c) = state.decor.model.clips.get(i).filter(|c| c.mount.is_none()).cloned() else { return };
    let ([x, y], [w0, h0]) = (c.pos, c.size());
    c.rotate();
    let [w1, h1] = c.size();
    let (dx, dy) = ((w0 - w1).round() as i32, (h0 - h1).round() as i32);
    for p in [c.pos, [x, y], [x + dx, y], [x, y + dy], [x + dx, y + dy]] {
        c.pos = p;
        if !clip_on_module(state, c.rect(), &[]) {
            state.decor.model.clips[i] = c;
            state.decor.changed = true;
            return;
        }
    }
    state.ui_sounds.play_module_in();
}

fn next_area_color(state: &AppState) -> usize {
    state.decor.model.areas.len() % decor::AREA_COLORS.len()
}

/// Cursor shape over decor handles or with a tool.
pub fn hover_cursor(ctx: &egui::Context, state: &AppState, pos: egui::Pos2, origin: egui::Pos2) {
    if state.decor.tool.is_some() {
        ctx.set_cursor_icon(egui::CursorIcon::Crosshair);
        return;
    }
    if loose_at(state, pos).is_some() {
        ctx.set_cursor_icon(egui::CursorIcon::Grab);
        return;
    }
    let over = module_at(state, pos, origin);
    let icon = match decor::hit(&state.decor, pos, origin, state.rack.scale, over).map(|h| h.1) {
        Some(Part::Resize(e)) => match e {
            [true, _, true, _] | [_, true, _, true] => egui::CursorIcon::ResizeNwSe,
            [true, _, _, true] | [_, true, true, _] => egui::CursorIcon::ResizeNeSw,
            [true, ..] | [_, true, ..] => egui::CursorIcon::ResizeHorizontal,
            _ => egui::CursorIcon::ResizeVertical,
        },
        Some(Part::Move) => egui::CursorIcon::Grab,
        Some(Part::Label) => egui::CursorIcon::PointingHand,
        // cables are grabbable over modules too
        _ if decor::cable_at(&state.decor.paths, pos, CABLE_GRAB_RADIUS, CABLE_END_CLEAR).is_some() => egui::CursorIcon::Grab,
        // blank space inside an area moves it
        Some(Part::Body) => egui::CursorIcon::Grab,
        _ => return,
    };
    ctx.set_cursor_icon(icon);
}

// ---- interaction ----

/// Start a primary drag. Returns true if decor took it.
pub fn drag_started(state: &mut AppState, pos: egui::Pos2, origin: egui::Pos2, additive: bool) -> bool {
    let canvas = state.rack.to_canvas(pos, origin);
    match state.decor.tool {
        Some(tool @ DecorTool::Area) => {
            state.decor.drag = Some(DecorDrag::Create { tool, start: canvas });
            return true;
        }
        None => {}
    }
    // pick up a loose plug
    if let Some(i) = loose_at(state, pos) {
        return crate::cable::interaction::pick_up_loose(state, i, pos);
    }
    // lift a cable out of that clip only
    if let Some((ci, hi)) = held_at(state, pos, origin) {
        let h = state.decor.model.clips[ci].held.remove(hi);
        state.decor.changed = true;
        state.decor.drag = Some(DecorDrag::Cable { key: h.cable, from: Some((ci, h.seq)) });
        state.ui_sounds.play_jack_out();
        return true;
    }
    let over = module_at(state, pos, origin);
    if let Some((what, part)) = decor::hit(&state.decor, pos, origin, state.rack.scale, over) {
        match part {
            Part::Resize(edges) => {
                // can't shrink past what's inside it
                let keep = state.decor.rect_of(what).and_then(|r| {
                    let mut boxes: Vec<[i32; 4]> = state.decor.inside(what).iter().filter_map(|(w, _)| state.decor.rect_of(*w)).collect();
                    boxes.extend(carried_modules(state, what, r, &state.decor.inside(what)).iter().map(|(id, p)| {
                        let sz = state.modules.get(*id).map(|m| state.module_box(m).1).unwrap_or([MODULE_W, MODULE_H]);
                        [p[0], p[1], sz[0], sz[1]]
                    }));
                    if boxes.is_empty() {
                        return None;
                    }
                    let k = boxes.iter().fold([i32::MAX, i32::MAX, i32::MIN, i32::MIN], |k, b| {
                        [k[0].min(b[0]), k[1].min(b[1]), k[2].max(b[0] + b[2]), k[3].max(b[1] + b[3])]
                    });
                    // header bar stays clear of the contents
                    let (side, top) = match what {
                        DecorRef::Area(_) => (0, decor::AREA_HEADER.ceil() as i32),
                        DecorRef::Clip(_) | DecorRef::Note(_) => (0, 0),
                    };
                    let k = [k[0] - side, k[1] - top, k[2] + side, k[3] + side];
                    Some([k[0].max(r[0]), k[1].max(r[1]), k[2].min(r[0] + r[2]), k[3].min(r[1] + r[3])])
                });
                state.decor.sel = Some(what);
                state.decor.drag = Some(DecorDrag::Resize { what, edges, keep });
                return true;
            }
            Part::Body if additive => {}
            Part::Body if matches!(what, DecorRef::Area(_))
                && decor::cable_at(&state.decor.paths, pos, CABLE_GRAB_RADIUS, CABLE_END_CLEAR).is_none() =>
            {
                start_move(state, what, canvas);
                return true;
            }
            Part::Move | Part::Label => {
                start_move(state, what, canvas);
                return true;
            }
            Part::Body => {}
        }
    }
    // a cable over a module wins
    if let Some(id) = decor::cable_at(&state.decor.paths, pos, CABLE_GRAB_RADIUS, CABLE_END_CLEAR) {
        if let Some(key) = state.cable_key(id) {
            // keeps its stops, dropping in a free slot adds one
            state.decor.drag = Some(DecorDrag::Cable { key, from: None });
            state.ui_sounds.play_jack_out();
            return true;
        }
    }
    false
}

// modules whose centre is inside `r`
fn carried_modules(state: &AppState, what: DecorRef, r: [i32; 4], _decor_in: &[(DecorRef, [i32; 2])]) -> Vec<(ModuleId, [i32; 2])> {
    let holders: Vec<[i32; 4]> = match what {
        DecorRef::Area(_) => vec![r],
        DecorRef::Clip(_) | DecorRef::Note(_) => Vec::new(),
    };
    state
        .modules
        .iter()
        .filter(|(_, m)| {
            let c = [m.pos[0] + m.size[0] / 2, m.pos[1] + m.size[1] / 2];
            holders.iter().any(|r| c[0] >= r[0] && c[0] < r[0] + r[2] && c[1] >= r[1] && c[1] < r[1] + r[3])
        })
        .map(|(id, m)| (id, m.pos))
        .collect()
}

// loose plugs lying on `r`
fn loose_on(state: &AppState, what: DecorRef, r: [i32; 4]) -> Vec<(usize, [f32; 2])> {
    match what {
        DecorRef::Clip(_) | DecorRef::Note(_) => Vec::new(),
        _ => state
            .decor
            .model
            .loose
            .iter()
            .enumerate()
            .filter(|(_, l)| l.at[0] >= r[0] as f32 && l.at[0] < (r[0] + r[2]) as f32 && l.at[1] >= r[1] as f32 && l.at[1] < (r[1] + r[3]) as f32)
            .map(|(i, l)| (i, l.at))
            .collect(),
    }
}

// an area carries what's inside it, a selection moves together
fn start_move(state: &mut AppState, what: DecorRef, canvas: [f32; 2]) {
    let Some(r) = state.decor.rect_of(what) else { return };
    let group = state.decor.is_selected(what);
    if !group {
        // unselected, it moves alone
        state.decor.select_only(what);
        state.selected.clear();
    } else {
        // the grabbed one leads
        if let Some(old) = state.decor.sel.filter(|o| *o != what) {
            state.decor.multi.push(old);
        }
        state.decor.sel = Some(what);
        state.decor.multi.retain(|x| *x != what);
    }
    let mut decor_in = state.decor.inside(what);
    let mut carried = carried_modules(state, what, r, &decor_in);
    let mut loose = loose_on(state, what, r);
    if group {
        for o in state.decor.multi.clone() {
            let Some(or) = state.decor.rect_of(o) else { continue };
            let inner = state.decor.inside(o);
            carried.extend(carried_modules(state, o, or, &inner));
            loose.extend(loose_on(state, o, or));
            decor_in.push((o, [or[0], or[1]]));
            decor_in.extend(inner);
        }
        for id in state.selected.iter() {
            if let Some(m) = state.modules.get(*id) {
                carried.push((*id, m.pos));
            }
        }
    }
    decor_in.retain(|(w, _)| *w != what);
    let mut seen = Vec::new();
    decor_in.retain(|(w, _)| if seen.contains(w) { false } else { seen.push(*w); true });
    let mut seen_m = Vec::new();
    carried.retain(|(id, _)| if seen_m.contains(id) { false } else { seen_m.push(*id); true });
    loose.sort_by_key(|(i, _)| *i);
    loose.dedup_by_key(|(i, _)| *i);
    let was = match what {
        DecorRef::Clip(i) => state.decor.model.clips.get(i).cloned(),
        _ => None,
    };
    state.decor.drag = Some(DecorDrag::Move {
        what,
        was,
        grab: [canvas[0] - r[0] as f32, canvas[1] - r[1] as f32],
        orig: [r[0], r[1]],
        carried,
        decor: decor_in,
        loose,
        turned: false,
    });
}

/// Move modules and selected decor together.
pub fn start_group_move(state: &mut AppState, pos: egui::Pos2, origin: egui::Pos2) -> bool {
    let Some(what) = state.decor.selection().first().copied() else { return false };
    let canvas = state.rack.to_canvas(pos, origin);
    start_move(state, what, canvas);
    state.decor.drag.is_some()
}

/// Delete selected decor and modules dropped on the trash.
pub fn trash_drag(state: &mut AppState) {
    let Some(DecorDrag::Move { what, was, orig, carried, decor, loose, turned, .. }) = state.decor.drag.take() else { return };
    restore_carried(state, &carried);
    move_back(state, what, was, orig, &decor, &loose, turned);
    let sel = state.decor.selection();
    state.decor.delete_many(sel);
    state.decor.changed = true;
    state.delete_selected();
    state.selected.clear();
}

/// Bring the clicked cable to the top.
pub fn raise_cable_at(state: &mut AppState, pos: egui::Pos2) {
    if let Some(id) = decor::cable_at(&state.decor.paths, pos, CABLE_GRAB_RADIUS, CABLE_END_CLEAR) {
        state.raise_cable(id);
    }
}

/// Add decor in box `b` to the selection. Areas must be fully inside.
pub fn box_select(state: &mut AppState, b: egui::Rect, origin: egui::Pos2) {
    let scale = state.rack.scale;
    let d = &state.decor;
    let refs: Vec<DecorRef> = (0..d.model.areas.len())
        .map(DecorRef::Area)
        .chain(d.free_clips().map(DecorRef::Clip))
        .chain((0..d.model.notes.len()).map(DecorRef::Note))
        .filter(|w| {
            let Some(r) = d.rect_of(*w) else { return false };
            let sr = decor::screen_rect(r, origin, scale);
            match w {
                DecorRef::Area(_) => b.contains_rect(sr),
                _ => b.intersects(sr),
            }
        })
        .collect();
    for w in refs {
        if !state.decor.is_selected(w) {
            state.decor.toggle_selected(w);
        }
    }
}

// carried modules only moved on screen, put them back
fn restore_carried(state: &mut AppState, carried: &[(ModuleId, [i32; 2])]) {
    for (id, p) in carried {
        if let Some(m) = state.modules.get_mut(*id) {
            m.pos = *p;
        }
    }
}

// what stops a decor move landing: moved clips on a module, carried modules on anything left behind
fn move_conflicts(state: &AppState, what: DecorRef, orig: [i32; 2], turned: bool, carried: &[(ModuleId, [i32; 2])], decor: &[(DecorRef, [i32; 2])]) -> (Vec<[i32; 4]>, Vec<ModuleId>) {
    // not moved: nothing to refuse
    if state.decor.rect_of(what).is_none_or(|b| [b[0], b[1]] == orig && !turned) {
        return (vec![], vec![]);
    }
    let skip: Vec<ModuleId> = carried.iter().map(|(id, _)| *id).collect();
    let moving = |i: usize| DecorRef::Clip(i) == what || decor.iter().any(|(d, _)| *d == DecorRef::Clip(i));
    let (moved, still): (Vec<usize>, Vec<usize>) = state.decor.free_clips().partition(|i| moving(*i));
    let mut clips: Vec<[i32; 4]> = moved
        .into_iter()
        .filter_map(|i| state.decor.rect_of(DecorRef::Clip(i)))
        .filter(|r| clip_on_module(state, *r, &skip))
        .collect();
    // a clip dropped in a gutter where another is
    if let DecorRef::Clip(i) = what {
        if mount_clash(state, i) {
            let c = &state.decor.model.clips[i];
            let [w, h] = c.size();
            clips.push([c.pos[0] + c.shift[0].round() as i32, c.pos[1] + c.shift[1].round() as i32, w.round() as i32, h.round() as i32]);
        }
    }
    let left: Vec<_> = state
        .module_boxes(|id| skip.contains(&id))
        .into_iter()
        .chain(still.into_iter().filter_map(|i| state.decor.rect_of(DecorRef::Clip(i))).map(|r| ([r[0], r[1]], [r[2], r[3]])))
        .collect();
    let modules = skip
        .into_iter()
        .filter(|id| {
            state.modules.get(*id).is_some_and(|m| {
                let (p, sz) = state.module_box(m);
                left.iter().any(|(q, qs)| overlaps_sized(*q, *qs, p, sz))
            })
        })
        .collect();
    (clips, modules)
}

/// Red marks on whatever stops the dragged decor landing: modules on `painter`, clips on `clip_painter`.
pub fn draw_move_blocked(painter: &egui::Painter, clip_painter: &egui::Painter, state: &AppState, origin: egui::Pos2) {
    let Some(DecorDrag::Move { what, orig, carried, decor, turned, .. }) = &state.decor.drag else { return };
    let (clips, modules) = move_conflicts(state, *what, *orig, *turned, carried, decor);
    let clips = clips.into_iter().map(|r| decor::screen_rect(r, origin, state.rack.scale));
    let scale = state.rack.scale;
    for r in clips {
        draw_place_outline(clip_painter, true, r);
    }
    for m in modules.iter().filter_map(|id| state.modules.get(*id)) {
        rack_viewport::draw_slot_glow(painter, "rack/slot-glow-occupied", state.module_box_rect(m, origin), scale);
    }
}

// the moved decor and carried modules land together, or it all goes back
fn commit_move(
    state: &mut AppState,
    what: DecorRef,
    was: Option<Clip>,
    orig: [i32; 2],
    carried: Vec<(ModuleId, [i32; 2])>,
    decor: Vec<(DecorRef, [i32; 2])>,
    loose: Vec<(usize, [f32; 2])>,
    turned: bool,
) {
    // the same test that draws the red outlines while dragging
    let (clips, modules) = move_conflicts(state, what, orig, turned, &carried, &decor);
    restore_carried(state, &carried);
    if !clips.is_empty() || !modules.is_empty() {
        move_back(state, what, was, orig, &decor, &loose, turned);
        state.ui_sounds.play_module_in();
        return;
    }
    let Some(b) = state.decor.rect_of(what) else { return };
    let delta = [b[0] - orig[0], b[1] - orig[1]];
    if delta == [0, 0] || carried.is_empty() {
        return;
    }
    let moves = carried.iter().map(|(id, p)| (*id, [p[0] + delta[0], p[1] + delta[1]])).collect();
    state.move_canvas(moves, true);
}

// everything back where it was
fn move_back(state: &mut AppState, what: DecorRef, was: Option<Clip>, orig: [i32; 2], decor: &[(DecorRef, [i32; 2])], loose: &[(usize, [f32; 2])], turned: bool) {
    // a clip goes back as it was, in or out of a gutter
    if let (DecorRef::Clip(i), Some(was)) = (what, was) {
        if let Some(c) = state.decor.model.clips.get_mut(i) {
            *c = was;
        }
    } else if turned {
        if let DecorRef::Clip(i) = what {
            if let Some(c) = state.decor.model.clips.get_mut(i) {
                c.vertical = !c.vertical;
            }
        }
    }
    state.decor.set_pos(what, orig);
    for (w, o) in decor {
        state.decor.set_pos(*w, *o);
    }
    for (i, at) in loose {
        if let Some(l) = state.decor.model.loose.get_mut(*i) {
            l.at = *at;
        }
    }
}

/// Cancel a decor drag.
pub fn cancel_drag(state: &mut AppState) {
    if let Some(DecorDrag::Move { what, was, orig, carried, decor, loose, turned, .. }) = state.decor.drag.take() {
        commit_move(state, what, was, orig, carried, decor, loose, turned);
    }
}

/// Follow the pointer during a decor drag.
pub fn update_drag(state: &mut AppState, cursor: Option<egui::Pos2>, origin: egui::Pos2) {
    state.decor.slot_target = None;
    let Some(pos) = cursor else { return };
    let p = state.rack.to_canvas(pos, origin);
    let scale = state.rack.scale;
    let d = &mut state.decor;
    match &d.drag {
        Some(DecorDrag::Move { what, grab, orig, decor, carried, loose, .. }) => {
            let at = snap([p[0] - grab[0], p[1] - grab[1]]);
            let delta = [at[0] - orig[0], at[1] - orig[1]];
            let (what, decor, carried, loose) = (*what, decor.clone(), carried.clone(), loose.clone());
            match what {
                // a clip on its own drops into a gutter under the pointer, and out again
                DecorRef::Clip(i) if decor.is_empty() && carried.is_empty() => match d.gutter_at(p) {
                    Some(g) => d.mount_clip(i, Some(g), at[0] as f32),
                    None => {
                        d.mount_clip(i, None, 0.0);
                        d.set_pos(what, at);
                    }
                },
                _ => d.set_pos(what, at),
            }
            for (i, o) in loose {
                if let Some(l) = d.model.loose.get_mut(i) {
                    l.at = [o[0] + delta[0] as f32, o[1] + delta[1] as f32];
                }
            }
            // contents follow live, modules only on screen until the drop
            for (w, o) in decor {
                d.set_pos(w, [o[0] + delta[0], o[1] + delta[1]]);
            }
            d.changed = true;
            for (id, o) in carried {
                if let Some(m) = state.modules.get_mut(id) {
                    m.pos = [o[0] + delta[0], o[1] + delta[1]];
                }
            }
        }
        Some(DecorDrag::Resize { what, edges, keep }) => {
            let (edges, keep) = (*edges, *keep);
            let fit = |r: [i32; 4]| keep.map_or(r, |k| decor::keep_inside(r, edges, k));
            match *what {
                DecorRef::Area(i) => {
                    if let Some(a) = d.model.areas.get_mut(i) {
                        a.rect = fit(decor::resize_rect(a.rect, edges, p, decor::min_size(DecorTool::Area)));
                    }
                }
                DecorRef::Note(i) => {
                    if let Some(n) = d.model.notes.get_mut(i) {
                        // snap edges to the grid
                        n.rect = decor::resize_rect(n.rect, edges, p, decor::NOTE_MIN);
                    }
                }
                DecorRef::Clip(_) => {}
            }
            d.changed = true;
        }
        Some(DecorDrag::Cable { .. }) => {
            d.slot_target = d
                .model
                .clips
                .iter()
                .enumerate()
                .filter(|(_, c)| !c.hidden)
                .flat_map(|(ci, c)| {
                    (0..c.slots)
                        .filter(|s| c.slot_free(*s))
                        .map(move |s| (ci, s, c.slot_dist(s, pos, origin, scale)))
                })
                .filter(|x| x.2 <= SLOT_SNAP)
                .min_by(|a, b| a.2.total_cmp(&b.2))
                .map(|(ci, s, _)| (ci, s));
        }
        _ => {}
    }
}

/// Finish the decor drag.
pub fn finish_drag(state: &mut AppState, cursor: Option<egui::Pos2>, origin: egui::Pos2, canvas: egui::Rect) {
    let Some(drag) = state.decor.drag.take() else { return };
    match drag {
        DecorDrag::Create { tool, start } => {
            let Some(pos) = cursor else { return };
            let r = decor::rect_from_drag(start, state.rack.to_canvas(pos, origin), decor::min_size(tool));
            let color = next_area_color(state);
            state.decor.model.areas.push(Area { rect: r, color, label: String::new() });
            state.decor.select_only(DecorRef::Area(state.decor.model.areas.len() - 1));
            state.decor.tool = None;
            state.decor.changed = true;
        }
        DecorDrag::Move { what, was, orig, carried, decor, loose, turned, .. } => commit_move(state, what, was, orig, carried, decor, loose, turned),
        DecorDrag::Cable { key, from } => {
            // a dropped cable goes on top
            if let Some(id) = state.cables.keys().find(|c| state.cable_key(*c) == Some(key)) {
                state.raise_cable(id);
            }
            if let Some((ci, slot)) = state.decor.slot_target.take() {
                if ci < state.decor.model.clips.len() {
                    add_stop(state, key, ci, slot, from, origin);
                    state.ui_sounds.play_jack_in();
                }
            }
            state.decor.changed = true;
        }
        DecorDrag::Place { item, vertical } => {
            let Some(pos) = cursor.filter(|p| canvas.contains(*p)) else { return };
            let r = place_rect(item, vertical, state.rack.to_canvas(pos, origin));
            if let (DecorItem::Clip(_), Some(g)) = (item, gutter_under(state, pos, origin)) {
                add_gutter_clip(state, g, r[0] as f32);
                return;
            }
            if matches!(item, DecorItem::Clip(_)) && clip_on_module(state, r, &[]) {
                state.ui_sounds.play_module_in();
                return;
            }
            let d = &mut state.decor;
            d.multi.clear();
            d.sel = Some(match item {
                DecorItem::Clip(slots) => {
                    d.model.clips.push(Clip { pos: [r[0], r[1]], slots, vertical, held: Vec::new(), ..Default::default() });
                    DecorRef::Clip(d.model.clips.len() - 1)
                }
                DecorItem::Area => {
                    let color = d.model.areas.len() % decor::AREA_COLORS.len();
                    d.model.areas.push(Area { rect: r, color, label: String::new() });
                    DecorRef::Area(d.model.areas.len() - 1)
                }
                DecorItem::Note => {
                    d.model.notes.push(Note::new(r));
                    DecorRef::Note(d.model.notes.len() - 1)
                }
            });
            d.changed = true;
            state.selected.clear();
        }
        _ => {}
    }
}

/// Primary click. Returns true if decor handled it.
pub fn clicked(state: &mut AppState, pos: egui::Pos2, origin: egui::Pos2, additive: bool) -> bool {
    if state.decor.tool.is_some() {
        return true;
    }
    let over = module_at(state, pos, origin);
    match decor::hit(&state.decor, pos, origin, state.rack.scale, over) {
        // Shift/Ctrl-click toggles selection
        Some((what, _)) if additive => {
            state.decor.toggle_selected(what);
            true
        }
        Some((DecorRef::Area(i), Part::Label)) => {
            state.decor.select_only(DecorRef::Area(i));
            let label = state.decor.model.areas[i].label.clone();
            state.decor.rename = Some((i, label, pos));
            state.selected.clear();
            true
        }
        Some((what, Part::Move | Part::Resize(_))) => {
            state.decor.select_only(what);
            state.selected.clear();
            true
        }
        Some((what, Part::Body)) => {
            // the click also clears the module selection
            state.decor.select_only(what);
            false
        }
        _ if additive => false,
        _ => {
            state.decor.clear_selection();
            false
        }
    }
}

/// Double-click opens the note under the pointer, or puts a clip in a gutter.
pub fn double_clicked(state: &mut AppState, pos: egui::Pos2, origin: egui::Pos2) -> bool {
    let hit = decor::hit(&state.decor, pos, origin, state.rack.scale, false);
    if let (None | Some((DecorRef::Area(_), _)), Some(g)) = (hit, gutter_under(state, pos, origin)) {
        let x = state.rack.to_canvas(pos, origin)[0] - decor::CLIP_T * 0.5;
        return add_gutter_clip(state, g, x).is_some();
    }
    match hit {
        Some((DecorRef::Note(i), Part::Move | Part::Resize(_))) => {
            state.decor.select_only(DecorRef::Note(i));
            state.decor.note_edit = Some((i, pos));
            state.selected.clear();
            true
        }
        _ => false,
    }
}

/// Right-click menu for the decor under the pointer.
pub fn secondary_clicked(state: &mut AppState, pos: egui::Pos2, origin: egui::Pos2) -> bool {
    let over = module_at(state, pos, origin);
    match decor::hit(&state.decor, pos, origin, state.rack.scale, over) {
        Some((what, _)) => {
            if !state.decor.is_selected(what) {
                state.decor.select_only(what);
            }
            state.decor.menu = Some((what, pos));
            true
        }
        None => false,
    }
}

// ---- popups ----

/// Hint while the area tool is armed.
pub fn tool_hint(ctx: &egui::Context, state: &AppState) {
    let Some(tool) = state.decor.tool else { return };
    let what = match tool {
        DecorTool::Area => "an area",
    };
    egui::Area::new(egui::Id::new("decor_tool_hint"))
        .order(egui::Order::Foreground)
        .anchor(egui::Align2::RIGHT_TOP, egui::vec2(-10.0, 54.0))
        .interactable(false)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.label(egui::RichText::new(format!("Drag on the canvas to draw {what}  \u{00B7}  Esc cancels")).small());
            });
        });
}

/// Decor context menu and the area label editor.
pub fn popups(ctx: &egui::Context, state: &mut AppState) {
    if let Some((what, at)) = state.decor.menu {
        let mut close = false;
        let area = egui::Area::new(egui::Id::new("decor_menu"))
            .order(egui::Order::Foreground)
            .fixed_pos(at + egui::vec2(6.0, 6.0))
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.set_min_width(130.0);
                    let mounted = matches!(what, DecorRef::Clip(i) if state.decor.model.clips.get(i).is_some_and(|c| c.mount.is_some()));
                    let d = &mut state.decor;
                    match what {
                        DecorRef::Area(i) => {
                            ui.label("Area colour");
                            ui.horizontal(|ui| {
                                for (ci, col) in decor::AREA_COLORS.iter().enumerate() {
                                    let (r, resp) = ui.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::click());
                                    ui.painter().rect_filled(r.shrink(2.0), 3.0, *col);
                                    let current = d.model.areas.get(i).is_some_and(|a| a.color == ci);
                                    if resp.hovered() || current {
                                        ui.painter().rect_stroke(r, 3.0, egui::Stroke::new(1.5_f32, egui::Color32::WHITE), egui::StrokeKind::Inside);
                                    }
                                    if resp.clicked() {
                                        if let Some(a) = d.model.areas.get_mut(i) {
                                            a.color = ci;
                                            d.changed = true;
                                        }
                                        close = true;
                                    }
                                }
                            });
                            if ui.button("Rename\u{2026}").clicked() {
                                let label = d.model.areas.get(i).map(|a| a.label.clone()).unwrap_or_default();
                                d.rename = Some((i, label, at));
                                close = true;
                            }
                        }
                        DecorRef::Clip(_) if mounted => {
                            ui.label("Cable clip, in a gutter");
                            ui.label(egui::RichText::new("Drag it along the gutter, or out of it").weak());
                        }
                        DecorRef::Clip(i) => {
                            ui.label("Cable clip");
                            ui.horizontal(|ui| {
                                for n in decor::CLIP_SLOT_CHOICES {
                                    let cur = state.decor.model.clips.get(i).is_some_and(|c| c.slots == n);
                                    if ui.selectable_label(cur, format!("{n}")).clicked() {
                                        edit_clip(state, i, |c| c.set_slots(n));
                                    }
                                }
                                ui.label("slots");
                            });
                            if ui.button("Rotate  (R)").clicked() {
                                rotate_clip(state, i);
                            }
                        }
                        DecorRef::Note(i) => {
                            ui.label("Note");
                            if ui.button("Edit\u{2026}").clicked() {
                                d.note_edit = Some((i, at));
                                close = true;
                            }
                        }
                    }
                });
            });
        let outside = ctx.input(|i| i.pointer.any_pressed())
            && ctx.input(|i| i.pointer.interact_pos()).is_some_and(|p| !area.response.rect.contains(p))
            && !ctx.input(|i| i.pointer.secondary_pressed());
        if close || outside || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            state.decor.menu = None;
        }
    }

    if let Some((i, mut text, at)) = state.decor.rename.take() {
        let mut done = None;
        egui::Area::new(egui::Id::new("decor_rename"))
            .order(egui::Order::Foreground)
            .fixed_pos(at + egui::vec2(6.0, 6.0))
            .show(ctx, |ui| {
                egui::Frame::popup(ui.style()).show(ui, |ui| {
                    ui.label("Area label");
                    ui.horizontal(|ui| {
                        let te = ui.add(egui::TextEdit::singleline(&mut text).desired_width(160.0).char_limit(40));
                        let fid = egui::Id::new("decor_rename_focused");
                        if ui.ctx().data(|d| d.get_temp::<bool>(fid).is_none()) {
                            te.request_focus();
                            ui.ctx().data_mut(|d| d.insert_temp(fid, true));
                        }
                        if te.lost_focus() {
                            done = Some(true); // Enter or click away keeps it
                        }
                        if ui.button("OK").clicked() {
                            done = Some(true);
                        }
                    });
                });
            });
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            done = Some(false);
        }
        if done.is_some() {
            ctx.data_mut(|d| d.remove::<bool>(egui::Id::new("decor_rename_focused")));
        }
        match done {
            Some(true) => {
                if let Some(a) = state.decor.model.areas.get_mut(i) {
                    a.label = text.trim().to_string();
                    state.decor.changed = true;
                }
            }
            Some(false) => {}
            None => state.decor.rename = Some((i, text, at)),
        }
    }

    note_editor(ctx, state);
}

// sticky note editor, saves as you type, Esc or click outside closes
fn note_editor(ctx: &egui::Context, state: &mut AppState) {
    let Some((i, at)) = state.decor.note_edit else { return };
    if i >= state.decor.model.notes.len() {
        state.decor.note_edit = None;
        return;
    }
    let fid = egui::Id::new("decor_note_edit_focused");
    let area = egui::Area::new(egui::Id::new("decor_note_edit"))
        .order(egui::Order::Foreground)
        .fixed_pos(at + egui::vec2(6.0, 6.0))
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                let d = &mut state.decor;
                let n = &mut d.model.notes[i];
                let before = n.clone();
                ui.label("Note");
                let te = ui.add(egui::TextEdit::multiline(&mut n.text).desired_width(220.0).desired_rows(4));
                if ui.ctx().data(|m| m.get_temp::<bool>(fid).is_none()) {
                    te.request_focus();
                    ui.ctx().data_mut(|m| m.insert_temp(fid, true));
                }
                ui.horizontal(|ui| {
                    ui.label("Size");
                    ui.add(egui::Slider::new(&mut n.text_size, decor::NOTE_TEXT_MIN..=decor::NOTE_TEXT_MAX).step_by(1.0));
                });
                ui.horizontal(|ui| {
                    for col in decor::NOTE_COLORS {
                        let (r, resp) = ui.allocate_exact_size(egui::vec2(20.0, 20.0), egui::Sense::click());
                        ui.painter().rect_filled(r.shrink(2.0), 3.0, egui::Color32::from_rgb(col[0], col[1], col[2]));
                        if resp.hovered() || n.color == col {
                            ui.painter().rect_stroke(r, 3.0, egui::Stroke::new(1.5_f32, egui::Color32::WHITE), egui::StrokeKind::Inside);
                        }
                        if resp.clicked() {
                            n.color = col;
                        }
                    }
                    ui.color_edit_button_srgb(&mut n.color).on_hover_text("Custom colour");
                });
                ui.horizontal(|ui| {
                    ui.label("Align");
                    for (v, t, tip) in [(0u8, "⬅", "Left"), (1, "↔", "Centre"), (2, "➡", "Right"), (3, "☰", "Justify")] {
                        if ui.selectable_label(n.align == v, t).on_hover_text(tip).clicked() {
                            n.align = v;
                        }
                    }
                    ui.separator();
                    for (v, t, tip) in [(0u8, "⬆", "Top"), (1, "↕", "Middle"), (2, "⬇", "Bottom")] {
                        if ui.selectable_label(n.valign == v, t).on_hover_text(tip).clicked() {
                            n.valign = v;
                        }
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Font");
                    let current = if n.font.is_empty() { "Sans".to_string() } else { n.font.clone() };
                    egui::ComboBox::from_id_salt("decor_note_font").selected_text(current.clone()).show_ui(ui, |ui| {
                        let extra = decor::NOTE_FONTS.get().cloned().unwrap_or_default();
                        for name in ["Sans".to_string(), "Mono".to_string()].into_iter().chain(extra) {
                            let family = decor::note_font_family(&name);
                            let text = egui::RichText::new(name.clone()).family(family);
                            if ui.selectable_label(current == name, text).clicked() {
                                n.font = if name == "Sans" { String::new() } else { name };
                            }
                        }
                    });
                });
                if *n != before {
                    d.changed = true;
                }
            });
        });
    // its own colour picker and font list don't count as outside
    let outside = ctx.input(|i| i.pointer.any_pressed())
        && ctx.input(|i| i.pointer.interact_pos()).is_some_and(|p| !area.response.rect.contains(p))
        && !ctx.memory(|m| m.any_popup_open());
    if outside || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        state.decor.note_edit = None;
        ctx.data_mut(|m| m.remove::<bool>(fid));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{pos2, vec2};

    fn jack(x: f32, y: f32) -> crate::cable::routing::RoutePt {
        (pos2(x, y), egui::Vec2::ZERO, [0.0; 2])
    }
    // a gutter clip's slot at x, cables passing along the gutter
    fn clip(x: f32) -> crate::cable::routing::RoutePt {
        (pos2(x, 300.0), vec2(10.5, 0.0), [5.0, 21.0])
    }
    fn span(p: crate::cable::routing::RoutePt) -> (f32, f32) {
        (p.0.x - p.1.x, p.0.x + p.1.x)
    }

    #[test]
    fn a_cable_in_a_gutter_clip_runs_on_to_its_jack_and_turns() {
        let lead = 2.5 * crate::cable::routing::CORNER_R;
        // in from the left, a clip well short of the jack: on along the groove
        let mut route = vec![jack(-300.0, 320.0), clip(40.0), jack(200.0, 250.0)];
        ease_gutter_ends(&mut route, &mut vec![true], 1.0);
        assert_eq!(span(route[1]), (29.5, 200.0 - lead));
        // a clip right under the jack: the tightest turn before it, no loop past it
        let tight = 1.25 * crate::cable::routing::CORNER_R;
        let mut route = vec![jack(-300.0, 320.0), clip(40.0), clip(200.0), jack(200.0, 250.0)];
        ease_gutter_ends(&mut route, &mut vec![true, true], 1.0);
        assert_eq!(route.len(), 4);
        assert_eq!(span(route[2]), (200.0 - tight - 1.0, 200.0 - tight));
        // the same in a gutter above a row of inputs, the groove only a radius and a
        // half over the jack (it used to run on past the jack and loop back up)
        let mut route = vec![jack(-300.0, 320.0), clip(40.0), clip(200.0), jack(200.0, 324.0)];
        ease_gutter_ends(&mut route, &mut vec![true, true], 1.0);
        assert_eq!(span(route[2]), (200.0 - tight - 1.0, 200.0 - tight));
        // and at any zoom: the turn's stub is a base pixel long, not a screen one
        let mut route: Vec<_> = [jack(-300.0, 320.0), clip(40.0), clip(200.0), jack(200.0, 324.0)].iter().map(|(p, d, e)| (pos2(p.x * 0.5, p.y * 0.5), *d * 0.5, e.map(|x| x * 0.5))).collect();
        ease_gutter_ends(&mut route, &mut vec![true, true], 0.5);
        assert_eq!(span(route[2]), ((200.0 - tight - 1.0) * 0.5, (200.0 - tight) * 0.5));
        // a clip a little short of it, as at a card's edge: left be, a tighter turn out of it
        let mut route = vec![jack(-300.0, 320.0), clip(160.0), jack(200.0, 250.0)];
        ease_gutter_ends(&mut route, &mut vec![true], 1.0);
        assert_eq!(route[1], clip(160.0));
        // and if the clip before it already reaches there, from that one
        let mut route = vec![jack(-300.0, 320.0), clip(40.0), clip(62.0), jack(60.0, 250.0)];
        let mut m = vec![true, true];
        ease_gutter_ends(&mut route, &mut m, 1.0);
        assert_eq!(route.len(), 3);
        assert_eq!(m.len(), 1);
        // the same at the cable's start
        let mut route = vec![jack(200.0, 250.0), clip(40.0), jack(-300.0, 320.0)];
        ease_gutter_ends(&mut route, &mut vec![true], 1.0);
        assert_eq!(span(route[1]), (29.5, 200.0 - lead));
    }

    // routed at `scale` from a world-space route, back in world space
    fn routed_at(world: &[crate::cable::routing::RoutePt], mounted: &[bool], scale: f32) -> Vec<egui::Pos2> {
        let o = pos2(123.37, -45.81); // pan never lines up with anything
        let mut route: Vec<_> = world.iter().map(|(p, d, e)| (o + p.to_vec2() * scale, *d * scale, e.map(|x| x * scale))).collect();
        ease_gutter_ends(&mut route, &mut mounted.to_vec(), scale);
        crate::cable::routing::route_path(&route, scale).iter().map(|p| pos2((p.x - o.x) / scale, (p.y - o.y) / scale)).collect()
    }

    // farthest any point of `p` is from the polyline `q`
    fn off_by(p: &[egui::Pos2], q: &[egui::Pos2]) -> f32 {
        let seg = |x: egui::Pos2, a: egui::Pos2, b: egui::Pos2| {
            let ab = b - a;
            let t = if ab.length_sq() > 0.0 { ((x - a).dot(ab) / ab.length_sq()).clamp(0.0, 1.0) } else { 0.0 };
            x.distance(a + ab * t)
        };
        p.iter().map(|x| q.windows(2).map(|w| seg(*x, w[0], w[1])).fold(f32::MAX, f32::min)).fold(0.0, f32::max)
    }

    #[test]
    fn gutter_cables_keep_their_shape_at_every_zoom() {
        // on the 16 px grid, as on a Control Board: a channel run on to exactly 2.5
        // radii short of its jack, and a jack exactly 2 radii below the gutter line.
        // Both sat right on a line and flipped shape from one zoom step to the next
        // and two gutters running the same way, the cable stepping down from one to the
        // next: every place for the step costs the same, and which one won flipped with
        // the zoom (from a real rack: a webcam's gutter to an A/B Selector's B gutter)
        let cases: [(Vec<crate::cable::routing::RoutePt>, Vec<bool>); 3] = [
            (vec![jack(0.0, 0.0), (pos2(100.0, 41.0), vec2(10.5, 0.0), [48.0, 12.0]), jack(772.0, 372.0)], vec![true]),
            (
                vec![jack(0.0, 0.0), (pos2(195.5, 281.0), vec2(10.5, 0.0), [12.0, 24.0]), (pos2(388.5, 287.0), vec2(10.5, 0.0), [12.0, 72.0]), jack(404.0, 319.0)],
                vec![true, true],
            ),
            (
                vec![jack(1180.0, 63.0), (pos2(1113.0, 113.0), vec2(27.0, 0.0), [12.0, 24.0]), (pos2(951.5, 165.0), vec2(10.5, 0.0), [12.0, 24.0]), jack(940.0, 191.0)],
                vec![true, true],
            ),
        ];
        for (route, mounted) in &cases {
            let base = routed_at(route, mounted, 1.0);
            // the whole zoom range
            for k in 0..=375 {
                let s = 0.25 + k as f32 * 0.01;
                let at = routed_at(route, mounted, s);
                let d = off_by(&at, &base).max(off_by(&base, &at));
                assert!(d < 1.0, "zoom {s}: {d:.1} px off the zoom-1 shape");
            }
        }
    }

    #[test]
    fn other_clips_and_far_off_ones_are_left_alone() {
        // a clip on the canvas
        let mut route = vec![jack(-300.0, 320.0), clip(40.0), jack(200.0, 250.0)];
        ease_gutter_ends(&mut route, &mut vec![false], 1.0);
        assert_eq!(route[1], clip(40.0));
        // a jack in line with the gutter, not off to its side
        let mut route = vec![jack(-300.0, 320.0), clip(40.0), jack(200.0, 305.0)];
        ease_gutter_ends(&mut route, &mut vec![true], 1.0);
        assert_eq!(route[1], clip(40.0));
        // a clip put well past its jack loops back, as placed
        let mut route = vec![jack(-300.0, 320.0), clip(400.0), jack(200.0, 250.0)];
        ease_gutter_ends(&mut route, &mut vec![true], 1.0);
        assert_eq!(route[1], clip(400.0));
    }
}
