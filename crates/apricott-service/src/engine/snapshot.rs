use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use crate::engine::graph::{GraphSnapshot, NodeKind, SnapshotEdge, SnapshotNode};
use crate::registry;
use apricott_common::module::AudioKind;
use crate::service_state::ServiceState;

/// Build a graph snapshot from the service state.
pub fn build_snapshot(state: &ServiceState) -> GraphSnapshot {
    let mut nodes = Vec::new();
    let mut edges = Vec::new();

    for (_, module) in &state.modules {
        let script_id = {
            let mut hasher = DefaultHasher::new();
            module.id.hash(&mut hasher);
            hasher.finish() as u32
        };

        let kind = match module.audio_kind {
            AudioKind::Passthrough => NodeKind::Passthrough,
            AudioKind::HardwareOutput => NodeKind::HardwareOutput {
                device_name: module.device_name.clone(),
            },
            AudioKind::HardwareInput => NodeKind::HardwareInput {
                device_name: module.device_name.clone(),
            },
            AudioKind::AppSource => NodeKind::AppSource {
                client_id: module.stream_id.unwrap_or(0),
            },
            AudioKind::AppSink => NodeKind::AppSink {
                client_id: module.stream_id.unwrap_or(0),
            },
            AudioKind::LuaProcessor => NodeKind::LuaProcessor { script_id },
            // PipeWire-mode modules; the old engine passes them through
            AudioKind::ApricottOutput | AudioKind::ApricottInput | AudioKind::VirtualMic | AudioKind::VirtualOutput | AudioKind::Switch
            | AudioKind::ControlBoard | AudioKind::HotkeyDetector | AudioKind::CompositeController | AudioKind::AbRouter
            | AudioKind::ControlMerge
            | AudioKind::Command
            | AudioKind::Script
            | AudioKind::System
            | AudioKind::Gpu
            | AudioKind::StreamDeck | AudioKind::DeckPage => {
                NodeKind::Passthrough
            }
        };

        let script_source = if module.audio_kind == AudioKind::LuaProcessor {
            load_script_source(&module.type_name)
        } else {
            None
        };

        let jack_ids = module.jacks.iter().map(|j| j.id).collect();

        nodes.push(SnapshotNode {
            module_id: module.id,
            kind,
            jack_ids,
            params: module.params.clone(),
            script_source,
        });
    }

    for (cable_id, cable) in &state.cables {
        edges.push(SnapshotEdge {
            cable_id,
            from_jack: cable.from_jack,
            to_jack: cable.to_jack,
        });
    }

    GraphSnapshot { nodes, edges }
}

fn load_script_source(type_name: &str) -> Option<String> {
    let module_type = registry::find_module_type(type_name)?;
    let script_filename = module_type.script_path.as_ref()?;
    let script_path = std::path::Path::new(&module_type.asset_dir).join(script_filename);
    match std::fs::read_to_string(&script_path) {
        Ok(source) => Some(source),
        Err(e) => {
            log::warn!("Failed to read script {:?}: {e}", script_path);
            None
        }
    }
}
