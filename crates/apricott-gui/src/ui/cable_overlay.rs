use crate::cable::{physics, renderer};
use crate::cable::physics::CableMode;
use crate::state::AppState;

/// Cables, with any in the hand drawn on `top`.
pub fn draw(painter: &egui::Painter, top: &egui::Painter, state: &mut AppState, rack_origin: egui::Pos2) {
    // bezier mode has no physics, the renderer draws straight from the jacks
    if state.cable_tweaks.mode == CableMode::Physics {
        let dt = state.frame_dt;
        let scale = state.rack.scale;

        // zoomed or panned since the last step: the ropes go with the canvas
        let view = (rack_origin, scale);
        if let Some(was) = state.physics_view.filter(|was| *was != view) {
            for p in state.cable_physics.values_mut().chain(state.drag_cable_physics.as_mut()) {
                p.reframe(was, view);
            }
        }
        state.physics_view = Some(view);

        // cables follow a module being dragged
        let delta = state.drag_delta();
        let selected = state.selected.clone();
        let drag_override = delta.map(|d| (&selected, d));

        physics::step_all(
            &mut state.cable_physics,
            &state.cables,
            &state.jacks,
            &state.modules,
            &state.rack,
            rack_origin,
            dt,
            &mut state.cable_seed,
            &state.cable_tweaks,
            drag_override,
        );

        // cable being dragged
        let drag_endpoints = state
            .cable_interaction
            .from_jack()
            .zip(state.cable_interaction.cursor_pos())
            .and_then(|(jack, cursor)| {
                // upright: from the boot end
                let lead = if state.jack_upright(jack) { crate::cable::physics::UPRIGHT_LEAD * scale } else { 0.0 };
                state.jack_world_pos(jack, rack_origin).map(|anchor| (anchor + egui::vec2(0.0, lead), cursor))
            });

        if let (Some(ref mut drag_phys), Some((anchor_pos, cursor_pos))) =
            (&mut state.drag_cable_physics, drag_endpoints)
        {
            drag_phys.step(anchor_pos, cursor_pos, dt, scale, &state.cable_tweaks);
        }
    }

    // stereo pair drag: partner cable from its anchor to its plug
    if state.cable_tweaks.mode == CableMode::Physics {
        let anchor = state.pair_drag.as_ref().and_then(|pd| state.jack_world_pos(pd.anchor, rack_origin));
        let (dt, scale) = (state.frame_dt, state.rack.scale);
        if let (Some(pd), Some(a)) = (state.pair_drag.as_mut(), anchor) {
            pd.physics.step(a, pd.cursor, dt, scale, &state.cable_tweaks);
        }
    }

    // Shift hides cables so what's under them is easy to reach
    if state.cables_hidden {
        // plugs in the jacks still show
        let _ = renderer::draw_cables(painter, top, state, rack_origin);
        state.decor.paths.clear();
        state.decor.loose_hits.clear();
        state.hover_cable = None;
        return;
    }
    let (paths, loose_hits, hovered) = renderer::draw_cables(painter, top, state, rack_origin);
    state.decor.paths = paths;
    state.decor.loose_hits = loose_hits;
    state.hover_cable = hovered;
}
