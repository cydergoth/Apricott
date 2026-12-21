//! The desired routing (patch) and the reconciler that turns it into link changes.
// pure logic, no PipeWire calls here

use crate::graph::{Graph, Node, Port};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

/// Desired routing, from a patch file or built by the service from the canvas.
#[derive(Debug, Deserialize, Default, Clone, PartialEq)]
pub struct Patch {
    /// Where unruled app playback goes. None means the system default.
    pub default_output: Option<String>,
    pub default_input: Option<String>, // same, for recording
    #[serde(default)]
    pub app: Vec<AppRule>,
    // a stream with any wire is routed by its wires only
    #[serde(default)]
    pub wire: Vec<Wire>,
    #[serde(default)]
    pub virtual_devices: Vec<VirtualDevice>,
    /// Input port to keep active on a capture device: node.name -> route name.
    #[serde(default)]
    pub input_ports: BTreeMap<String, String>,
    /// Apricott Output's volume (the desktop's master volume) stays out of
    /// what it passes on: something in the rack applies it instead. Off, the
    /// device applies its own volume as usual.
    #[serde(default)]
    pub output_volume_elsewhere: bool,
}

/// A named virtual device Apricott creates (node.name starts "apricott_vdev_").
#[derive(Debug, Deserialize, Clone, PartialEq)]
pub struct VirtualDevice {
    pub name: String,
    pub description: String,
    /// true: an output apps play into (sink); false: a mic apps record from.
    pub sink: bool,
    /// Volume (linear, 1.0 = unchanged) applied to what it passes on (Amplifier).
    #[serde(default)]
    pub volume: Option<f32>,
}

#[derive(Debug, Deserialize, Clone, PartialEq)]
pub struct AppRule {
    /// Matched case-insensitively against application.process.binary,
    /// then application.name, then the flatpak app id.
    #[serde(rename = "match")]
    pub matcher: String,
    /// Several outputs fan out. None uses the patch default, `[]` means silent.
    pub outputs: Option<Vec<String>>,
    pub inputs: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[serde(rename_all = "lowercase")]
pub enum EndKind {
    /// An application, by matcher (see AppRule::matcher).
    App,
    /// A device by node.name, or "default" for the system default.
    Device,
}

/// One end of a wire: an app or device, and a channel (0 = left/first,
/// 1 = right/second; a mono port serves every channel).
#[derive(Debug, Deserialize, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct End {
    pub kind: EndKind,
    pub name: String,
    #[serde(default)]
    pub channel: u8,
}

/// One patch cable at channel level, audio flowing from -> to.
/// Valid shapes: app playback or device input -> device output or app recording.
#[derive(Debug, Deserialize, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Wire {
    pub from: End,
    pub to: End,
}

impl Wire {
    pub fn new(from: (EndKind, &str, u8), to: (EndKind, &str, u8)) -> Self {
        Wire {
            from: End { kind: from.0, name: from.1.to_string(), channel: from.2 },
            to: End { kind: to.0, name: to.1.to_string(), channel: to.2 },
        }
    }
}

/// Does this app stream match an app matcher?
pub fn app_matches(n: &Node, matcher: &str) -> bool {
    let keys = ["application.process.binary", "application.name", "pipewire.access.portal.app_id"];
    keys.iter().filter_map(|k| n.get(k)).any(|v| v.eq_ignore_ascii_case(matcher))
}

impl Patch {
    pub fn load(path: &str) -> anyhow::Result<Self> {
        Ok(toml::from_str(&std::fs::read_to_string(path)?)?)
    }

    fn rule_for(&self, n: &Node) -> Option<&AppRule> {
        self.app.iter().find(|r| app_matches(n, &r.matcher))
    }

    /// Does the rack route this app stream itself (a wire or a rule)?
    pub fn routes_app(&self, n: &Node) -> bool {
        let playback = n.is_app_playback();
        self.rule_for(n).is_some()
            || self.wire.iter().any(|w| {
                let mine = if playback { &w.from } else { &w.to };
                mine.kind == EndKind::App && app_matches(n, &mine.name)
            })
    }
}

/// What the reconciler wants changed.
#[derive(Debug, Default)]
pub struct Plan {
    /// (output port, input port)
    pub create: Vec<(u32, u32)>,
    /// link global ids
    pub remove: Vec<u32>,
    /// App streams deliberately not routed yet, with the reason.
    pub skipped: Vec<(u32, String)>,
    /// Streams on a fallback device because their patched devices are missing:
    /// (stream node id, fallback device node id).
    pub fallback: Vec<(u32, u32)>,
}

/// The desktop's own processes. Their audio streams are never left unrouted,
/// whatever the patch says: KWin blocks on a stream that never starts.
pub fn is_desktop_critical(n: &Node) -> bool {
    const DESKTOP: [&str; 6] = ["kwin_wayland", "kwin_x11", "plasmashell", "ksmserver", "kded6", "kded5"];
    n.get("application.process.binary").is_some_and(|b| DESKTOP.contains(&b))
}

/// True for app streams Apricott routes. Not managed: volume UI peak meters
/// (`stream.monitor`) and internal halves of virtual devices (`node.link-group`).
pub fn is_managed(n: &Node) -> bool {
    (n.is_app_playback() || n.is_app_capture())
        && n.get("stream.monitor") != Some("true")
        && n.get("node.link-group").is_none()
        && n.get("apricott.keepalive") != Some("true")
}

/// The sink a requested capture target names, plain or as `<sink>.monitor`.
pub fn sink_of_request<'a>(g: &'a Graph, v: &str) -> Option<&'a Node> {
    let base = v.strip_suffix(".monitor").unwrap_or(v);
    g.resolve_request(v).or_else(|| g.resolve_request(base)).filter(|d| d.is_sink())
}

/// The sink a capture stream asked to record (OBS desktop audio, `parec -d <sink>.monitor`,
/// `pw-record --target <sink>`). These keep their own target.
pub fn monitor_capture_target<'a>(g: &'a Graph, n: &Node) -> Option<&'a Node> {
    if !n.is_app_capture() {
        return None;
    }
    if let Some(d) = g.requested.get(&n.id).and_then(|v| sink_of_request(g, v)) {
        return Some(d);
    }
    if n.get("stream.capture.sink") == Some("true") {
        return g.default_sink.as_deref().and_then(|d| g.node_by_name(d)).filter(|d| d.is_sink());
    }
    None
}

/// Pair ports between two nodes by channel position (FL->FL ...). Mono
/// fans out to every port; otherwise unmatched channels pair by order.
pub fn pair_ports(from: &[&Port], to: &[&Port]) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    if from.is_empty() || to.is_empty() {
        return out;
    }
    let is_mono = |ps: &[&Port]| ps.len() == 1;
    if is_mono(from) {
        return to.iter().map(|t| (from[0].id, t.id)).collect();
    }
    if is_mono(to) {
        return from.iter().map(|f| (f.id, to[0].id)).collect();
    }
    for (i, f) in from.iter().enumerate() {
        let by_channel = f
            .channel
            .as_ref()
            .and_then(|c| to.iter().find(|t| t.channel.as_ref() == Some(c)));
        if let Some(t) = by_channel.or_else(|| to.get(i)) {
            out.push((f.id, t.id));
        }
    }
    out
}

// port for a channel: by position name (FL/FR), else by order; a mono port serves all
fn channel_port<'a>(ports: &[&'a Port], ch: u8) -> Option<&'a Port> {
    if ports.len() == 1 {
        return Some(ports[0]);
    }
    let names: &[&str] = match ch {
        0 => &["FL", "L"],
        1 => &["FR", "R"],
        _ => &[],
    };
    ports
        .iter()
        .find(|p| p.channel.as_deref().is_some_and(|c| names.contains(&c)))
        .or_else(|| ports.get(ch as usize))
        .copied()
}

// links routing all of a stream's channels to/from one device
fn pair_with(g: &Graph, own_ports: &[&Port], dev: &Node, playback: bool, desired: &mut BTreeSet<(u32, u32)>) {
    let tports = if playback { g.ports_of(dev.id, "in") } else { g.out_ports(dev.id) };
    let pairs = if playback { pair_ports(own_ports, &tports) } else { pair_ports(&tports, own_ports) };
    desired.extend(pairs);
}

pub fn reconcile(g: &Graph, patch: &Patch) -> Plan {
    let mut plan = Plan::default();
    let mut desired: BTreeSet<(u32, u32)> = BTreeSet::new();
    let mut managed_ports: BTreeSet<u32> = BTreeSet::new();
    let streams: Vec<&Node> = g.nodes.values().filter(|n| is_managed(n)).collect();

    // device -> device wires, e.g. mic monitoring on headphones
    for w in patch.wire.iter().filter(|w| w.from.kind == EndKind::Device && w.to.kind == EndKind::Device) {
        let (Some(src), Some(dst)) = (g.resolve_device(&w.from.name, false), g.resolve_device(&w.to.name, true)) else {
            continue;
        };
        let (sp, dp) = (g.out_ports(src.id), g.ports_of(dst.id, "in"));
        if let (Some(a), Some(b)) = (channel_port(&sp, w.from.channel), channel_port(&dp, w.to.channel)) {
            desired.insert((a.id, b.id));
        }
    }

    for n in &streams {
        let playback = n.is_app_playback();
        let dir_from = if playback { "out" } else { "in" };
        let own_ports = g.ports_of(n.id, dir_from);
        managed_ports.extend(own_ports.iter().map(|p| p.id));
        if own_ports.is_empty() {
            plan.skipped.push((n.id, "no ports yet".into()));
            continue;
        }
        // recording a sink's output: link its monitor, whatever the patch says
        if let Some(sink) = monitor_capture_target(g, n) {
            desired.extend(pair_ports(&g.out_ports(sink.id), &own_ports));
            continue;
        }
        let default = if playback { &patch.default_output } else { &patch.default_input };
        // fallback: the patch default, else the system default, else the best device present
        let fallback = || {
            default
                .as_deref()
                .and_then(|d| g.node_by_name(d))
                .or_else(|| g.resolve_device("default", playback))
        };

        let my_wires: Vec<&Wire> = patch
            .wire
            .iter()
            .filter(|w| {
                let mine = if playback { &w.from } else { &w.to };
                mine.kind == EndKind::App && app_matches(n, &mine.name)
            })
            .collect();
        if !my_wires.is_empty() {
            let mut any_present = false;
            let mut app_peer_wire = false;
            for w in my_wires {
                let (mine, other) = if playback { (&w.from, &w.to) } else { (&w.to, &w.from) };
                let Some(op) = channel_port(&own_ports, mine.channel) else { continue };
                match other.kind {
                    EndKind::Device => match g.resolve_device(&other.name, playback) {
                        Some(dev) => {
                            any_present = true;
                            let dp = if playback { g.ports_of(dev.id, "in") } else { g.out_ports(dev.id) };
                            if let Some(p) = channel_port(&dp, other.channel) {
                                desired.insert(if playback { (op.id, p.id) } else { (p.id, op.id) });
                            }
                        }
                        None => plan.skipped.push((n.id, format!("target '{}' not present", other.name))),
                    },
                    EndKind::App => {
                        app_peer_wire = true;
                        let peer_dir = if playback { "in" } else { "out" };
                        for peer in streams
                            .iter()
                            .filter(|p| p.is_app_playback() != playback && app_matches(p, &other.name))
                        {
                            let pp = g.ports_of(peer.id, peer_dir);
                            if let Some(p) = channel_port(&pp, other.channel) {
                                any_present = true;
                                desired.insert(if playback { (op.id, p.id) } else { (p.id, op.id) });
                            }
                        }
                    }
                }
            }
            // patched devices all missing: fall back so the stream always has a target.
            // wired only to an app that isn't running = silent on purpose, except the desktop's own
            if !any_present && (!app_peer_wire || is_desktop_critical(n)) {
                match fallback() {
                    Some(fb) => {
                        plan.fallback.push((n.id, fb.id));
                        pair_with(g, &own_ports, fb, playback, &mut desired);
                    }
                    None => plan.skipped.push((n.id, "no device present at all".into())),
                }
            }
            continue;
        }

        // no wires, so a per-app rule or the default
        let rule = patch.rule_for(n);
        let ruled = rule.and_then(|r| if playback { r.outputs.clone() } else { r.inputs.clone() });
        let explicit_silence = ruled.as_ref().is_some_and(Vec::is_empty);
        // no module for this app: if it picked one of our own devices (Discord into "Discord Mix"), use it
        let picked = g
            .requested
            .get(&n.id)
            .and_then(|v| g.resolve_request(v))
            .filter(|d| d.is_apricott_virtual() && if playback { d.is_sink() } else { d.is_source() })
            .map(|d| d.name().to_string());
        let targets: Vec<String> = match (ruled, picked) {
            (Some(r), _) => r,
            (None, Some(p)) => vec![p],
            (None, None) => vec![default.clone().unwrap_or_else(|| "default".into())],
        };

        let mut found: Vec<&Node> = Vec::new();
        for t in &targets {
            match g.resolve_device(t, playback) {
                Some(tn) => found.push(tn),
                None => plan.skipped.push((n.id, format!("target '{t}' not present"))),
            }
        }
        // never leave a stream with nowhere to go, an unrouted stream can hang its app.
        // only an explicit empty rule means silence, and never for the desktop's own processes.
        if found.is_empty() && (!explicit_silence || is_desktop_critical(n)) {
            match fallback() {
                Some(fb) => {
                    plan.fallback.push((n.id, fb.id));
                    found.push(fb);
                }
                None => plan.skipped.push((n.id, "no device present at all".into())),
            }
        } else if found.is_empty() {
            plan.skipped.push((n.id, "rule routes it nowhere -> silent".into()));
        }
        for tn in found {
            pair_with(g, &own_ports, tn, playback, &mut desired);
        }
    }

    // existing links: keep the wanted ones, remove others on managed stream ports and
    // unpatched device -> device links (Apricott is the only routing authority)
    let mut existing: BTreeSet<(u32, u32)> = BTreeSet::new();
    for (&id, l) in &g.links {
        let pair = (l.out_port, l.in_port);
        let on_stream = managed_ports.contains(&l.out_port) || managed_ports.contains(&l.in_port);
        // device -> device: any non-stream audio nodes, monitors and our virtual in/out included
        let is_dev = |id: &u32| g.nodes.get(id).is_some_and(|n| n.is_sink() || n.is_source());
        let dev_to_dev = is_dev(&l.out_node) && is_dev(&l.in_node);
        if desired.contains(&pair) {
            existing.insert(pair);
        } else if on_stream || dev_to_dev {
            plan.remove.push(id);
        }
    }
    plan.create = desired.difference(&existing).copied().collect();
    plan
}

pub fn print_plan(g: &Graph, plan: &Plan) {
    if plan.create.is_empty() && plan.remove.is_empty() {
        println!("Plan: nothing to change -- the live graph already matches the patch.");
    }
    for (o, i) in &plan.create {
        let on = g.ports.get(o).map(|p| p.node).unwrap_or(0);
        let inn = g.ports.get(i).map(|p| p.node).unwrap_or(0);
        println!(
            "WOULD LINK    {} {}  ->  {} {}",
            g.label(on),
            g.port_name(*o),
            g.label(inn),
            g.port_name(*i)
        );
    }
    for id in &plan.remove {
        if let Some(l) = g.links.get(id) {
            println!(
                "WOULD UNLINK  {} {}  ->  {} {}   (link {id})",
                g.label(l.out_node),
                g.port_name(l.out_port),
                g.label(l.in_node),
                g.port_name(l.in_port)
            );
        }
    }
    for (id, why) in &plan.skipped {
        println!("SKIP          {}: {why}", g.label(*id));
    }
    for (id, dev) in &plan.fallback {
        println!("FALLBACK      {} -> {} (patched device missing)", g.label(*id), g.label(*dev));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::{Graph, Link, Node, Port};
    use EndKind::{App, Device};

    fn node(g: &mut Graph, id: u32, class: &str, name: &str, binary: Option<&str>) {
        let mut props = crate::graph::Props::new();
        props.insert("node.name".into(), name.into());
        if let Some(b) = binary {
            props.insert("application.process.binary".into(), b.into());
        }
        g.nodes.insert(id, Node { id, class: class.into(), props });
    }
    fn port(g: &mut Graph, id: u32, node: u32, dir: &str, ch: &str) {
        g.ports.insert(
            id,
            Port { id, node, name: format!("{dir}_{ch}"), direction: dir.into(), channel: Some(ch.into()), monitor: false },
        );
    }
    fn link(g: &mut Graph, id: u32, out_port: u32, in_port: u32) {
        let (on, inn) = (g.ports[&out_port].node, g.ports[&in_port].node);
        g.links.insert(id, Link { out_node: on, out_port, in_node: inn, in_port });
    }

    // firefox (stereo) + two stereo sinks + a mono mic + a recording app
    fn sample() -> Graph {
        let mut g = Graph::default();
        node(&mut g, 10, "Stream/Output/Audio", "Firefox", Some("firefox"));
        port(&mut g, 11, 10, "out", "FL");
        port(&mut g, 12, 10, "out", "FR");
        node(&mut g, 20, "Audio/Sink", "speakers", None);
        port(&mut g, 21, 20, "in", "FL");
        port(&mut g, 22, 20, "in", "FR");
        node(&mut g, 30, "Audio/Sink", "headphones", None);
        port(&mut g, 31, 30, "in", "FL");
        port(&mut g, 32, 30, "in", "FR");
        node(&mut g, 40, "Audio/Source", "mic", None);
        port(&mut g, 41, 40, "out", "MONO");
        node(&mut g, 50, "Stream/Input/Audio", "Discord", Some("discord"));
        port(&mut g, 51, 50, "in", "FL");
        port(&mut g, 52, 50, "in", "FR");
        g
    }

    fn patch(src: &str) -> Patch {
        toml::from_str(src).unwrap()
    }
    fn w(from: (EndKind, &str, u8), to: (EndKind, &str, u8)) -> Wire {
        Wire::new(from, to)
    }
    // links to create on firefox's ports (11, 12)
    fn ff(p: &Plan) -> Vec<(u32, u32)> {
        p.create.iter().filter(|(o, _)| *o == 11 || *o == 12).copied().collect()
    }
    // links to create on discord's ports (51, 52)
    fn dc(p: &Plan) -> Vec<(u32, u32)> {
        p.create.iter().filter(|(_, i)| *i == 51 || *i == 52).copied().collect()
    }

    #[test]
    fn default_output_links_by_channel() {
        let g = sample();
        let p = reconcile(&g, &patch(r#"default_output = "speakers""#));
        assert_eq!(ff(&p), vec![(11, 21), (12, 22)]);
        assert!(p.remove.is_empty());
    }

    #[test]
    fn rule_fans_out_to_several_outputs() {
        let g = sample();
        let p = reconcile(
            &g,
            &patch(
                r#"default_output = "speakers"
                [[app]]
                match = "FIREFOX"
                outputs = ["speakers", "headphones"]"#,
            ),
        );
        assert_eq!(ff(&p), vec![(11, 21), (11, 31), (12, 22), (12, 32)]);
    }

    #[test]
    fn fixes_wrong_links() {
        let mut g = sample();
        link(&mut g, 100, 11, 31); // something linked Firefox to headphones
        link(&mut g, 101, 11, 21); // correct
        let p = reconcile(&g, &patch(r#"default_output = "speakers""#));
        assert_eq!(ff(&p), vec![(12, 22)]);
        assert_eq!(p.remove, vec![100]);
    }

    #[test]
    fn nothing_to_do_when_matching() {
        let mut g = sample();
        link(&mut g, 100, 11, 21);
        link(&mut g, 101, 12, 22);
        let p = reconcile(&g, &patch(r#"default_output = "speakers""#));
        assert!(ff(&p).is_empty() && p.remove.is_empty());
    }

    #[test]
    fn mono_mic_fans_into_stereo_recorder() {
        let g = sample();
        let p = reconcile(&g, &patch(r#"default_input = "mic""#));
        assert_eq!(dc(&p), vec![(41, 51), (41, 52)]);
    }

    #[test]
    fn virtual_mic_monitor_port_counts() {
        let mut g = sample();
        g.ports.get_mut(&41).unwrap().monitor = true; // null-sink based virtual source
        let p = reconcile(&g, &patch(r#"default_input = "mic""#));
        assert_eq!(dc(&p), vec![(41, 51), (41, 52)]);
    }

    #[test]
    fn sink_monitors_hidden() {
        let mut g = sample();
        port(&mut g, 23, 20, "out", "FL");
        g.ports.get_mut(&23).unwrap().monitor = true;
        assert!(g.ports_of(20, "out").is_empty());
    }

    #[test]
    fn empty_patch_still_routes() {
        let g = sample();
        let p = reconcile(&g, &patch(""));
        // speakers (20) and headphones (30) tie on priority: lowest id wins
        assert!(p.create.contains(&(11, 21)) && p.create.contains(&(12, 22)));
        assert!(p.create.contains(&(41, 51))); // recorder gets the mic
        assert!(p.fallback.is_empty()); // the system default is a normal target
    }

    // Our virtual output (a sink with monitor ports) plus the virtual input.
    fn with_virtual(mut g: Graph) -> Graph {
        node(&mut g, 70, "Audio/Sink", crate::graph::VIRTUAL_OUTPUT, None);
        port(&mut g, 71, 70, "in", "FL");
        port(&mut g, 72, 70, "in", "FR");
        port(&mut g, 73, 70, "out", "FL");
        port(&mut g, 74, 70, "out", "FR");
        g.ports.get_mut(&73).unwrap().monitor = true;
        g.ports.get_mut(&74).unwrap().monitor = true;
        node(&mut g, 80, "Audio/Source/Virtual", crate::graph::VIRTUAL_INPUT, None);
        port(&mut g, 81, 80, "in", "FL");
        port(&mut g, 82, 80, "in", "FR");
        port(&mut g, 83, 80, "out", "FL");
        port(&mut g, 84, 80, "out", "FR");
        g.ports.get_mut(&83).unwrap().monitor = true;
        g.ports.get_mut(&84).unwrap().monitor = true;
        g
    }

    #[test]
    fn unpatched_apps_via_virtual_devices() {
        let mut g = with_virtual(sample());
        g.default_sink = Some(crate::graph::VIRTUAL_OUTPUT.into());
        let mut pt = patch(r#"default_output = "apricott_output"
            default_input = "apricott_input""#);
        pt.wire = vec![
            w((Device, "apricott_output", 0), (Device, "headphones", 0)),
            w((Device, "apricott_output", 1), (Device, "headphones", 1)),
            w((Device, "mic", 0), (Device, "apricott_input", 0)),
            w((Device, "mic", 1), (Device, "apricott_input", 1)),
        ];
        let p = reconcile(&g, &pt);
        assert_eq!(ff(&p), vec![(11, 71), (12, 72)]); // firefox -> virtual output
        assert!(p.create.contains(&(73, 31)) && p.create.contains(&(74, 32))); // monitor -> headphones
        assert!(p.create.contains(&(41, 81)) && p.create.contains(&(41, 82))); // mic -> virtual input
        assert_eq!(dc(&p), vec![(83, 51), (84, 52)]); // discord hears the virtual input
    }

    #[test]
    fn default_skips_our_own_devices() {
        let mut g = with_virtual(sample());
        g.default_sink = Some(crate::graph::VIRTUAL_OUTPUT.into());
        assert_eq!(g.resolve_device("default", true).unwrap().name(), "speakers");
        assert!(g.fallback_device(true).is_some_and(|n| !n.is_apricott_virtual()));
        assert!(g.fallback_device(false).is_some_and(|n| n.name() == "mic"));
    }

    #[test]
    fn stale_monitor_link_removed() {
        let mut g = with_virtual(sample());
        link(&mut g, 100, 73, 21); // monitor -> speakers, no longer patched
        let mut pt = patch(r#"default_output = "apricott_output""#);
        pt.wire = vec![w((Device, "apricott_output", 0), (Device, "headphones", 0))];
        let p = reconcile(&g, &pt);
        assert_eq!(p.remove, vec![100]);
    }

    #[test]
    fn follows_system_default() {
        let mut g = sample();
        g.default_sink = Some("headphones".into());
        let p = reconcile(&g, &patch(""));
        assert_eq!(ff(&p), vec![(11, 31), (12, 32)]);
    }

    #[test]
    fn wires_route_at_channel_level() {
        let g = sample();
        // L -> headphones L, L -> speakers R (cross-patch); R unpatched
        let mut pt = patch("");
        pt.wire = vec![
            w((App, "firefox", 0), (Device, "headphones", 0)),
            w((App, "firefox", 0), (Device, "speakers", 1)),
        ];
        let p = reconcile(&g, &pt);
        assert_eq!(ff(&p), vec![(11, 22), (11, 31)]);
        assert!(p.fallback.is_empty());
    }

    #[test]
    fn wires_override_default() {
        let mut g = sample();
        link(&mut g, 100, 11, 21); // was on speakers via default
        let mut pt = patch(r#"default_output = "speakers""#);
        pt.wire = vec![w((App, "firefox", 0), (Device, "headphones", 0)), w((App, "firefox", 1), (Device, "headphones", 1))];
        let p = reconcile(&g, &pt);
        assert_eq!(ff(&p), vec![(11, 31), (12, 32)]);
        assert_eq!(p.remove, vec![100]);
    }

    #[test]
    fn wire_to_missing_device_falls_back() {
        let g = sample();
        let mut pt = patch(r#"default_output = "speakers""#);
        pt.wire = vec![w((App, "firefox", 0), (Device, "usb-dac", 0))];
        let p = reconcile(&g, &pt);
        assert!(p.fallback.contains(&(10, 20)));
        assert_eq!(ff(&p), vec![(11, 21), (12, 22)]);
    }

    #[test]
    fn app_to_app_wire() {
        let g = sample();
        let mut pt = patch("");
        pt.wire = vec![w((App, "firefox", 0), (App, "discord", 0)), w((App, "firefox", 1), (App, "discord", 1))];
        let p = reconcile(&g, &pt);
        assert_eq!(dc(&p), vec![(11, 51), (12, 52)]); // discord hears only firefox
        assert!(!p.create.contains(&(41, 51)));
        assert_eq!(ff(&p), vec![(11, 51), (12, 52)]); // firefox plays only into discord
    }

    #[test]
    fn wire_to_absent_app_is_silent() {
        let g = sample();
        let mut pt = patch("");
        pt.wire = vec![w((App, "firefox", 0), (App, "obs", 0))];
        let p = reconcile(&g, &pt);
        assert!(ff(&p).is_empty());
        assert!(p.fallback.iter().all(|(s, _)| *s != 10));
    }

    #[test]
    fn device_to_device_wires() {
        let mut g = sample();
        link(&mut g, 100, 41, 31); // mic -> headphones L: keep (patched)
        link(&mut g, 101, 41, 21); // mic -> speakers L: nobody patched it
        let mut pt = patch("");
        pt.wire = vec![w((Device, "mic", 0), (Device, "headphones", 0)), w((Device, "mic", 0), (Device, "headphones", 1))];
        let p = reconcile(&g, &pt);
        assert!(p.create.contains(&(41, 32)));
        assert!(!p.create.contains(&(41, 31)));
        assert_eq!(p.remove, vec![101]);
    }

    #[test]
    fn mono_mic_on_both_wire_channels() {
        let g = sample();
        let mut pt = patch("");
        pt.wire = vec![w((Device, "mic", 0), (App, "discord", 0)), w((Device, "mic", 1), (App, "discord", 1))];
        let p = reconcile(&g, &pt);
        assert_eq!(dc(&p), vec![(41, 51), (41, 52)]);
    }

    #[test]
    fn fallback_by_priority() {
        let mut g = sample();
        g.nodes.get_mut(&30).unwrap().props.insert("priority.session".into(), "1000".into());
        let p = reconcile(&g, &patch(""));
        assert_eq!(ff(&p), vec![(11, 31), (12, 32)]);
    }

    #[test]
    fn missing_default_reported() {
        let g = sample();
        let p = reconcile(&g, &patch(r#"default_output = "gone""#));
        assert!(p.skipped.iter().any(|(_, why)| why.contains("gone")));
        assert!(p.fallback.contains(&(10, 20)));
    }

    #[test]
    fn missing_rule_device() {
        let g = sample();
        let p = reconcile(&g, &patch(r#"default_output = "headphones"
            [[app]]
            match = "firefox"
            outputs = ["usb-dac"]"#));
        assert!(p.fallback.contains(&(10, 30)));
        assert_eq!(ff(&p), vec![(11, 31), (12, 32)]);
    }

    #[test]
    fn device_comes_back() {
        let mut g = sample();
        link(&mut g, 100, 11, 31); // fallback links to headphones
        link(&mut g, 101, 12, 32);
        node(&mut g, 60, "Audio/Sink", "usb-dac", None);
        port(&mut g, 61, 60, "in", "FL");
        port(&mut g, 62, 60, "in", "FR");
        let p = reconcile(&g, &patch(r#"default_output = "headphones"
            [[app]]
            match = "firefox"
            outputs = ["usb-dac"]"#));
        assert!(p.fallback.iter().all(|(s, _)| *s != 10));
        assert_eq!(ff(&p), vec![(11, 61), (12, 62)]);
        assert_eq!(p.remove, vec![100, 101]);
    }

    #[test]
    fn partial_fanout() {
        let g = sample();
        let p = reconcile(&g, &patch(r#"default_output = "headphones"
            [[app]]
            match = "firefox"
            outputs = ["speakers", "usb-dac"]"#));
        assert!(p.fallback.iter().all(|(s, _)| *s != 10));
        assert_eq!(ff(&p), vec![(11, 21), (12, 22)]);
    }

    #[test]
    fn wireplumber_dedup_name() {
        let mut g = sample();
        g.nodes.get_mut(&30).unwrap().props.insert("node.name".into(), "headphones.4".into());
        let p = reconcile(&g, &patch(r#"default_output = "headphones""#));
        assert!(p.fallback.iter().all(|(s, _)| *s != 10));
        assert_eq!(ff(&p), vec![(11, 31), (12, 32)]);
    }

    #[test]
    fn dedup_needs_numeric_suffix() {
        let mut g = sample();
        g.nodes.get_mut(&30).unwrap().props.insert("node.name".into(), "headphones.monitor".into());
        assert!(g.node_by_name("headphones").is_none());
        g.nodes.get_mut(&30).unwrap().props.insert("node.name".into(), "headphones-2".into());
        assert!(g.node_by_name("headphones").is_none());
    }

    #[test]
    fn empty_rule_vs_unset_field() {
        let g = sample();
        let p = reconcile(&g, &patch(r#"default_output = "speakers"
            default_input = "mic"
            [[app]]
            match = "firefox"
            outputs = []
            [[app]]
            match = "discord"
            outputs = ["headphones"]"#));
        assert!(!p.create.iter().any(|(o, _)| *o == 11 || *o == 12)); // firefox silent
        assert!(p.create.contains(&(41, 51))); // discord recording: inputs unset -> default mic
    }

    #[test]
    fn desktop_never_silenced() {
        let mut g = sample();
        g.nodes.get_mut(&10).unwrap().props.insert("application.process.binary".into(), "kwin_wayland".into());
        let p = reconcile(&g, &patch(r#"default_output = "speakers"
            [[app]]
            match = "kwin_wayland"
            outputs = []"#));
        assert!(p.create.contains(&(11, 21)));
    }

    #[test]
    fn skips_meters_and_vdev_internals() {
        let mut g = sample();
        g.nodes.get_mut(&10).unwrap().props.insert("stream.monitor".into(), "true".into());
        g.nodes.get_mut(&50).unwrap().props.insert("node.link-group".into(), "x".into());
        link(&mut g, 100, 11, 31);
        let p = reconcile(&g, &patch(r#"default_output = "speakers"
            default_input = "mic""#));
        assert!(p.create.is_empty() && p.remove.is_empty());
    }

    #[test]
    fn sink_monitor_captures_keep_their_target() {
        let mut g = sample();
        port(&mut g, 23, 20, "out", "FL");
        port(&mut g, 24, 20, "out", "FR");
        g.ports.get_mut(&23).unwrap().monitor = true;
        g.ports.get_mut(&24).unwrap().monitor = true;
        let pt = patch(r#"default_input = "mic""#);
        // a normal recorder goes to the default input
        assert!(monitor_capture_target(&g, &g.nodes[&50]).is_none());
        assert_eq!(dc(&reconcile(&g, &pt)), vec![(41, 51), (41, 52)]);
        // parec -d speakers.monitor / pw-record --target speakers
        for t in ["speakers.monitor", "speakers"] {
            g.requested.insert(50, t.into());
            assert_eq!(monitor_capture_target(&g, &g.nodes[&50]).map(|n| n.id), Some(20));
            assert_eq!(dc(&reconcile(&g, &pt)), vec![(23, 51), (24, 52)]);
        }
        // a source target is not a monitor capture
        g.requested.insert(50, "mic".into());
        assert!(monitor_capture_target(&g, &g.nodes[&50]).is_none());
        // OBS desktop audio: capture.sink with no target records the default sink
        g.requested.clear();
        g.default_sink = Some("speakers".into());
        g.nodes.get_mut(&50).unwrap().props.insert("stream.capture.sink".into(), "true".into());
        assert_eq!(dc(&reconcile(&g, &pt)), vec![(23, 51), (24, 52)]);
        // playback streams are never monitor captures
        g.requested.insert(10, "speakers".into());
        assert!(monitor_capture_target(&g, &g.nodes[&10]).is_none());
    }
}
