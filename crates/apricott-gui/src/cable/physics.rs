use std::collections::HashMap;
use std::path::PathBuf;

use egui::{Pos2, Vec2};
use serde::{Deserialize, Serialize};
use slotmap::SlotMap;

use crate::cable::Cable;
use apricott_common::id::{CableId, JackId, ModuleId};
use apricott_common::module::ModuleInstance;
use crate::state::JackInfo;
use crate::rack::grid::RackGrid;

// clamp long frames so the sim doesn't explode
const MAX_DT: f32 = 1.0 / 30.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum CableMode {
    #[default]
    Physics,
    Bezier,
}

/// Saved to cable_tweaks.toml, editable live from the tweak panel.
#[derive(Serialize, Deserialize)]
pub struct CableTweaks {
    #[serde(default)]
    pub mode: CableMode,
    pub segment_count: usize,
    pub gravity: f32,
    pub damping: f32,
    pub constraint_iterations: usize,
    pub bend_stiffness: f32,
    pub tail_stiffness: f32,
    pub tail_segments: usize,
    pub rest_offset_adapt_rate: f32,
    pub slack_factor: f32,
    pub base_segment_rest_len: f32,
}

impl Default for CableTweaks {
    fn default() -> Self {
        Self {
            mode: CableMode::default(),
            segment_count: 7,
            gravity: 0.0,
            damping: 0.4,
            constraint_iterations: 17,
            bend_stiffness: 0.08,
            tail_stiffness: 0.0,
            tail_segments: 0,
            rest_offset_adapt_rate: 0.4,
            slack_factor: 1.06,
            base_segment_rest_len: 20.0,
        }
    }
}

fn tweaks_path() -> PathBuf {
    apricott_common::profile::profiles_dir().join("cable_tweaks.toml")
}

impl CableTweaks {
    pub fn save(&self) {
        match toml::to_string_pretty(self) {
            Ok(content) => {
                apricott_common::profile::write_setting("cable_tweaks.toml", &content);
            }
            Err(e) => log::error!("Failed to serialize cable tweaks: {e}"),
        }
    }

    pub fn load() -> Self {
        let path = tweaks_path();
        if !path.exists() {
            return Self::default();
        }
        match std::fs::read_to_string(&path) {
            Ok(content) => toml::from_str(&content).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }
}

pub struct CableVariation {
    pub length_variation: f32,
    pub stiffness_variation: f32,
    pub sag_variation: f32,
    pub damping_variation: f32,
}

impl CableVariation {
    pub fn from_seed(seed: u32) -> Self {
        let h = |s: u32| -> f32 {
            let x = s.wrapping_mul(2654435761);
            (x & 0xFFFF) as f32 / 65535.0
        };
        Self {
            length_variation: 0.95 + h(seed) * 0.1,
            stiffness_variation: 0.8 + h(seed.wrapping_add(1)) * 0.4,
            sag_variation: 0.9 + h(seed.wrapping_add(2)) * 0.2,
            damping_variation: 0.95 + h(seed.wrapping_add(3)) * 0.1,
        }
    }
}

pub struct CablePhysics {
    pub nodes: Vec<Pos2>,
    pub prev_nodes: Vec<Pos2>,
    // where each interior node likes to sit relative to its neighbours' midpoint
    pub rest_offsets: Vec<Vec2>,
    pub variation: CableVariation,
    pub initialized: bool,
}

impl CablePhysics {
    pub fn new(seed: u32) -> Self {
        Self {
            nodes: Vec::new(),
            prev_nodes: Vec::new(),
            rest_offsets: Vec::new(),
            variation: CableVariation::from_seed(seed),
            initialized: false,
        }
    }

    /// Lay the nodes out between two endpoints with a parabolic sag.
    pub fn initialize_between(&mut self, start: Pos2, end: Pos2, tweaks: &CableTweaks) {
        let n = tweaks.segment_count + 1;
        self.nodes.clear();
        self.prev_nodes.clear();

        let base_sag = 30.0 * self.variation.sag_variation;

        for i in 0..n {
            let t = i as f32 / (n - 1) as f32;
            let sag = base_sag * 4.0 * t * (1.0 - t);
            let pos = start + (end - start) * t + Vec2::new(0.0, sag);
            self.nodes.push(pos);
            self.prev_nodes.push(pos);
        }

        // rest offsets start from the sag shape
        self.rest_offsets.clear();
        for i in 1..n - 1 {
            let mid = self.midpoint(i);
            self.rest_offsets.push(self.nodes[i] - mid);
        }

        self.initialized = true;
    }

    /// The canvas view went from `from` to `to` (origin, scale): carry the rope with
    /// it. Its nodes are screen points, so left where they were a zoom or pan would
    /// drag the ends away from the middle and the whole cable would swing and settle
    /// again (or start over, after a big jump).
    pub fn reframe(&mut self, from: (Pos2, f32), to: (Pos2, f32)) {
        let k = to.1 / from.1;
        if !k.is_finite() || k <= 0.0 {
            return;
        }
        for p in self.nodes.iter_mut().chain(self.prev_nodes.iter_mut()) {
            *p = to.0 + (*p - from.0) * k;
        }
        for o in &mut self.rest_offsets {
            *o *= k;
        }
    }

    fn midpoint(&self, i: usize) -> Pos2 {
        ((self.nodes[i - 1].to_vec2() + self.nodes[i + 1].to_vec2()) * 0.5).to_pos2()
    }

    /// Ends are pinned to `start` and `end`.
    pub fn step(&mut self, start: Pos2, end: Pos2, dt: f32, scale: f32, tweaks: &CableTweaks) {
        if !self.initialized {
            self.initialize_between(start, end, tweaks);
            return;
        }

        let n = self.nodes.len();
        if n < 3 {
            return;
        }

        let dt = dt.min(MAX_DT);
        // damping 0 = no energy loss (bouncy), 1 = frozen
        let retention = (1.0 - tweaks.damping) * self.variation.damping_variation;
        let gravity_scaled = tweaks.gravity * scale * self.variation.sag_variation;

        // big endpoint jump: start over instead of whipping across
        let jump_threshold = 200.0 * scale;
        let start_jump = (self.nodes[0] - start).length();
        let end_jump = (self.nodes[n - 1] - end).length();
        if start_jump > jump_threshold || end_jump > jump_threshold {
            self.initialize_between(start, end, tweaks);
            return;
        }

        // verlet, interior nodes only
        for i in 1..n - 1 {
            let vel = (self.nodes[i] - self.prev_nodes[i]) * retention;
            self.prev_nodes[i] = self.nodes[i];
            self.nodes[i] += vel;
            self.nodes[i].y += gravity_scaled * dt * dt;
        }

        self.prev_nodes[0] = self.nodes[0];
        self.nodes[0] = start;
        self.prev_nodes[n - 1] = self.nodes[n - 1];
        self.nodes[n - 1] = end;

        // a bit of slack, but never shorter than the base length
        let endpoint_dist = (end - start).length();
        let slack_len = endpoint_dist * tweaks.slack_factor;
        let min_total = tweaks.base_segment_rest_len * scale * tweaks.segment_count as f32
            * self.variation.length_variation;
        let total_rest = slack_len.max(min_total);
        let rest_len = total_rest / tweaks.segment_count as f32;

        for _ in 0..tweaks.constraint_iterations {
            // distance
            for i in 0..n - 1 {
                let delta = self.nodes[i + 1] - self.nodes[i];
                let dist = delta.length().max(0.001);
                let diff = dist - rest_len;
                let correction = diff / dist * 0.5;
                let offset = delta * correction;

                if i == 0 {
                    // start is pinned, only move the neighbour
                    self.nodes[i + 1] -= offset * 2.0;
                } else if i + 1 == n - 1 {
                    // end is pinned, only move the neighbour
                    self.nodes[i] += offset * 2.0;
                } else {
                    self.nodes[i] += offset;
                    self.nodes[i + 1] -= offset;
                }
            }

            // bending: nudge each node back toward mid + rest offset
            for i in 1..n - 1 {
                let stiffness = if i <= tweaks.tail_segments || i >= n - 1 - tweaks.tail_segments {
                    tweaks.tail_stiffness * self.variation.stiffness_variation
                } else {
                    tweaks.bend_stiffness * self.variation.stiffness_variation
                };

                let mid = self.midpoint(i);
                let target = mid + self.rest_offsets[i - 1];
                let correction = target - self.nodes[i];
                self.nodes[i] += correction * stiffness;
            }

            // re-pin the ends
            self.nodes[0] = start;
            self.nodes[n - 1] = end;
        }

        // let the rest shape creep toward how the cable is lying now
        let adapt = (tweaks.rest_offset_adapt_rate * dt).min(1.0);
        for i in 1..n - 1 {
            let mid = self.midpoint(i);
            let current_offset = self.nodes[i] - mid;
            let ro = &mut self.rest_offsets[i - 1];
            *ro += (current_offset - *ro) * adapt;
        }
    }

    /// Used when a cable gets picked up by its far end.
    pub fn reverse(&mut self) {
        self.nodes.reverse();
        self.prev_nodes.reverse();
        self.rest_offsets.reverse();
    }
}

/// `drag_override` is (dragged modules, drag offset).
pub fn step_all(
    cable_physics: &mut HashMap<CableId, CablePhysics>,
    cables: &SlotMap<CableId, Cable>,
    jacks: &SlotMap<JackId, JackInfo>,
    modules: &SlotMap<ModuleId, ModuleInstance>,
    rack: &RackGrid,
    rack_origin: Pos2,
    dt: f32,
    cable_seed: &mut u32,
    tweaks: &CableTweaks,
    drag_override: Option<(&std::collections::HashSet<ModuleId>, Vec2)>,
) {
    // drop physics for cables that are gone
    cable_physics.retain(|id, _| cables.contains_key(*id));

    let scale = rack.scale;

    for (cable_id, cable) in cables {
        let start = match jack_world_pos(jacks, modules, rack, cable.from_jack, rack_origin, drag_override) {
            Some(p) => p,
            None => continue,
        };
        let end = match jack_world_pos(jacks, modules, rack, cable.to_jack, rack_origin, drag_override) {
            Some(p) => p,
            None => continue,
        };

        let physics = cable_physics.entry(cable_id).or_insert_with(|| {
            let seed = *cable_seed;
            *cable_seed = cable_seed.wrapping_add(1);
            CablePhysics::new(seed)
        });

        // upright plugs: the cable starts at the end of the boot, heading down
        let lead = Vec2::new(0.0, UPRIGHT_LEAD * scale);
        let (su, eu) = (upright(jacks, modules, cable.from_jack), upright(jacks, modules, cable.to_jack));
        let start = if su { start + lead } else { start };
        let end = if eu { end + lead } else { end };
        physics.step(start, end, dt, scale, tweaks);
    }
}

/// Length of an upright plug's boot below the jack, base px.
pub const UPRIGHT_LEAD: f32 = 18.0;
/// Tightest bend radius of a control/data cable leaving the boot, base px.
pub const MIN_BEND: f32 = 30.0;

// same as AppState::jack_upright, without the state
fn upright(jacks: &SlotMap<JackId, JackInfo>, modules: &SlotMap<ModuleId, ModuleInstance>, jack_id: JackId) -> bool {
    let Some(info) = jacks.get(jack_id) else { return false };
    match info.signal {
        apricott_common::jack::SignalKind::Control => true,
        apricott_common::jack::SignalKind::Data => {
            let edge = modules.get(info.module_id).and_then(|m| {
                m.jacks.iter().find(|j| j.id == jack_id).map(|j| crate::state::edge_of(apricott_common::module::jack_offset(j.offset)[0], m.size[0]))
            });
            edge.unwrap_or(0) == 0
        }
        _ => false,
    }
}

// copy of AppState::jack_world_pos on separate fields, since AppState is partly borrowed here
fn jack_world_pos(
    jacks: &SlotMap<JackId, JackInfo>,
    modules: &SlotMap<ModuleId, ModuleInstance>,
    rack: &RackGrid,
    jack_id: JackId,
    rack_origin: Pos2,
    drag_override: Option<(&std::collections::HashSet<ModuleId>, Vec2)>,
) -> Option<Pos2> {
    let info = jacks.get(jack_id)?;
    let module = modules.get(info.module_id)?;
    let jack = module.jacks.iter().find(|j| j.id == jack_id)?;
    let scale = rack.scale;

    let mut top_left = rack.module_rect(module.pos, module.size, rack_origin).min;
    if let Some((sel, d)) = drag_override {
        if sel.contains(&info.module_id) {
            top_left += d;
        }
    }
    let o = apricott_common::module::jack_offset(jack.offset);
    Some(top_left + Vec2::new(o[0], o[1]) * scale)
}

/// Catmull-Rom through the nodes, returned as `[p0, cp1, cp2, p1]` cubics.
pub fn catmull_rom_to_beziers(nodes: &[Pos2]) -> Vec<[Pos2; 4]> {
    if nodes.len() < 2 {
        return Vec::new();
    }
    let n = nodes.len();
    let mut segments = Vec::with_capacity(n - 1);

    for i in 0..n - 1 {
        let p_prev = if i == 0 {
            // mirror the first segment for a fake previous point
            (nodes[0].to_vec2() * 2.0 - nodes[1].to_vec2()).to_pos2()
        } else {
            nodes[i - 1]
        };
        let p0 = nodes[i];
        let p1 = nodes[i + 1];
        let p_next = if i + 2 >= n {
            // same trick at the far end
            (nodes[n - 1].to_vec2() * 2.0 - nodes[n - 2].to_vec2()).to_pos2()
        } else {
            nodes[i + 2]
        };

        let cp1 = p0 + (p1 - p_prev) / 6.0;
        let cp2 = p1 - (p_next - p0) / 6.0;

        segments.push([p0, cp1, cp2, p1]);
    }

    segments
}
