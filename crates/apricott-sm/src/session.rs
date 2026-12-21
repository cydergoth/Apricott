//! Session manager: mirrors PipeWire's audio graph and keeps its links matching the patch.
// runs on its own thread since PipeWire's main loop is single-threaded

use crate::graph::{Graph, Link, Node, Port, Props};
use crate::patch::{self, Patch, Plan};
use crate::portconfig;
use crate::routes::{self, CardRoutes, NodePorts};
use pipewire as pw;
use pw::types::ObjectType;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

#[derive(PartialEq, Clone, Copy, Debug)]
pub enum Mode {
    /// Print the graph (once, or with `watch` keep printing changes).
    Show,
    /// Print what would change; never touches the graph.
    DryRun,
    /// Create and remove links. CHANGES LIVE AUDIO.
    Enforce,
}

pub struct Options {
    pub mode: Mode,
    /// Keep running after the first print / plan.
    pub watch: bool,
    /// Print every graph change (CLI); the service leaves this off.
    pub print_changes: bool,
    /// Refuse to run unless connected to the PipeWire instance of this name.
    pub expect_core: Option<String>,
    pub patch: Option<Patch>,
    /// Create Apricott's virtual output/input (the CLI test tool doesn't).
    pub virtual_devices: bool,
}

/// Commands into a running session.
pub enum Control {
    SetPatch(Patch),
    /// Meter these device nodes (sinks on their monitor). Replaces the set.
    SetMeters(Vec<String>),
    Quit,
}

/// A device's state as the system sees it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct DeviceState {
    /// Volume as desktop mixers show it (0..1, cubic), if known.
    pub volume: Option<f32>,
    pub mute: Option<bool>,
    pub rate: Option<u32>,
    pub channels: Option<u32>,
    /// Sample format, e.g. "F32LE".
    pub format: Option<String>,
    /// Sound card / product name.
    pub card: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    /// node.name
    pub name: String,
    pub description: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppInfo {
    /// What a patch matches on: process binary, else application name.
    pub matcher: String,
    pub label: String,
    pub playback: bool,
    pub capture: bool,
}

/// Reports from a running session.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Connected { core: String },
    Devices { playback: Vec<DeviceInfo>, capture: Vec<DeviceInfo> },
    Apps(Vec<AppInfo>),
    /// Streams currently on a fallback device: (app label, device label).
    Fallback(Vec<(String, String)>),
    /// Device nodes' volume / mute / format (by node.name), when changed.
    DeviceStates(BTreeMap<String, DeviceState>),
    /// Peak levels (linear, 0..1+) since the last report, by metered node.
    Levels(BTreeMap<String, f32>),
    /// Capture devices' ports (by node.name), when changed. Only cards with ports.
    InputPorts(BTreeMap<String, NodePorts>),
}

// a passive capture stream linked straight to the metered node
struct Meter {
    stream: pw::stream::StreamRc,
    _listener: pw::stream::StreamListener<()>,
    node_name: String,
}

// catch panics: one unwinding into PipeWire's C callbacks aborts the whole process
fn guard(what: &str, f: impl FnOnce()) {
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).is_err() {
        log::error!("recovered from panic in {what}");
    }
}

fn dict_to_props(d: &pw::spa::utils::dict::DictRef) -> Props {
    d.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect()
}

fn parse_u32(s: Option<&str>) -> u32 {
    s.and_then(|v| v.parse().ok()).unwrap_or(u32::MAX)
}

struct State {
    graph: Graph,
    // bound node proxies + info listeners, alive while the node exists
    bound: BTreeMap<u32, (pw::node::Node, pw::node::NodeListener)>,
    // link proxies we created and are waiting on, with time sent
    pending: BTreeMap<(u32, u32), (pw::link::Link, Instant)>,
    synced: bool,
    dirty: bool,
    core_name: Option<String>,
    // the "default" metadata object (default devices, per-stream move requests)
    meta: Option<(pw::metadata::Metadata, pw::metadata::MetadataListener)>,
    // node.name currently set as default sink/source in metadata
    meta_default_sink: Option<String>,
    meta_default_source: Option<String>,
    // per-stream target.object move requests (node id -> target)
    move_requests: BTreeMap<u32, String>,
    last_plan_text: String,
    print: bool,
    last_devices: Option<(Vec<DeviceInfo>, Vec<DeviceInfo>)>,
    last_apps: Option<Vec<AppInfo>>,
    // virtual devices we asked for and when (retried if one never appears); keeps their proxies alive
    virt_requested: BTreeMap<String, (pw::node::Node, Instant)>,
    // volume last applied to each virtual device (amplifier gain)
    virt_volume: BTreeMap<String, f32>,
    // Apricott Output: its channel volumes and mute as last seen, and the
    // monitor mode last sent to it (node id, volume applied elsewhere)
    main_out_props: Option<(Vec<f32>, bool)>,
    main_out_mode: Option<(u32, bool)>,
    // silent stream into Apricott Output while the rack applies its volume
    keepalive: Option<(pw::stream::StreamRc, pw::stream::StreamListener<()>)>,
    // last reported fallback routes, so each change is logged once
    last_fallback: Vec<(u32, u32)>,
    // streams we've given ports to (PortConfig sent)
    configured: BTreeSet<u32>,
    // nodes to meter (wanted) and the meters running
    meters_wanted: BTreeSet<String>,
    meters: BTreeMap<String, Meter>,
    // peaks since the last report, written by the meters' process callbacks
    peaks: Rc<RefCell<BTreeMap<String, f32>>>,
    // device volume/mute/format seen in their params
    dev_state: BTreeMap<String, DeviceState>,
    last_dev_state: BTreeMap<String, DeviceState>,
    // bound card devices and the ports (routes) each reports, by global id
    cards: BTreeMap<u32, (pw::device::Device, pw::device::DeviceListener)>,
    routes: BTreeMap<u32, CardRoutes>,
    last_ports: Option<BTreeMap<String, NodePorts>>,
    // port changes we sent: (card, device) -> what, when, how many times
    route_sent: BTreeMap<(u32, i32), PortSend>,
    // port last chosen per device node, to tell a new choice from a held one
    // None until the first patch: ports chosen before we started are held, not forced
    ports_chosen: Option<BTreeMap<String, String>>,
    // when each card's active ports were last read back
    ports_checked: BTreeMap<u32, Instant>,
}

struct PortSend {
    port: String,
    at: Instant,
    tries: u8,
    available: Option<bool>,
}

/// Run a session until PipeWire goes away, the --expect-core check fails or
/// Control::Quit arrives. Returns Err if the connection failed or was lost.
pub fn run(
    args: Options,
    control: Option<pw::channel::Receiver<Control>>,
    events: Option<std::sync::mpsc::Sender<Event>>,
) -> anyhow::Result<()> {
    let patch = Rc::new(RefCell::new(args.patch.clone()));
    let lost = Rc::new(Cell::new(false));
    if args.mode == Mode::Enforce {
        log::warn!("ENFORCE mode: Apricott will create and remove live audio links.");
    }

    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None)?;
    let context = pw::context::ContextRc::new(&mainloop, None)?;
    // enforce mode marks this connection as the live session manager. WirePlumber only hands
    // routing over while it's connected, so if we die the desktop still has sound.
    let core = if args.mode == Mode::Enforce {
        context.connect_rc(Some(pw::properties::properties! { "apricott.session-manager" => "true" }))?
    } else {
        context.connect_rc(None)?
    };
    let registry = core.get_registry_rc()?;

    let st = Rc::new(RefCell::new(State {
        graph: Graph::default(),
        bound: BTreeMap::new(),
        pending: BTreeMap::new(),
        synced: false,
        dirty: true,
        core_name: None,
        meta: None,
        meta_default_sink: None,
        meta_default_source: None,
        move_requests: BTreeMap::new(),
        last_plan_text: String::new(),
        print: args.print_changes,
        last_devices: None,
        last_apps: None,
        virt_requested: BTreeMap::new(),
        virt_volume: BTreeMap::new(),
        main_out_props: None,
        main_out_mode: None,
        keepalive: None,
        last_fallback: Vec::new(),
        configured: BTreeSet::new(),
        meters_wanted: BTreeSet::new(),
        meters: BTreeMap::new(),
        peaks: Rc::new(RefCell::new(BTreeMap::new())),
        dev_state: BTreeMap::new(),
        last_dev_state: BTreeMap::new(),
        cards: BTreeMap::new(),
        routes: BTreeMap::new(),
        last_ports: None,
        route_sent: BTreeMap::new(),
        ports_chosen: None,
        ports_checked: BTreeMap::new(),
    }));

    // ---- registry: mirror nodes, ports and links ----
    let enforce = args.mode == Mode::Enforce;
    let st_add = st.clone();
    let st_rm = st.clone();
    let reg = registry.clone();
    let _reg_listener = registry
        .add_listener_local()
        .global(move |global| {
            guard("global", || {
                let Some(d) = global.props else { return };
                let props = dict_to_props(d);
                let get = |k: &str| props.get(k).cloned();
                let mut s = st_add.borrow_mut();
                let live = s.synced && s.print;
                match global.type_ {
                    ObjectType::Node => {
                        let class = get("media.class").unwrap_or_default();
                        if !class.contains("Audio") {
                            return;
                        }
                        let node = Node { id: global.id, class, props };
                        if live {
                            println!("+ node    {} ({})", node.label(), node.class);
                        }
                        s.graph.nodes.insert(global.id, node);
                        s.dirty = true;
                        // registry globals only carry a summary; bind to get all the properties
                        match reg.bind::<pw::node::Node, _>(global) {
                            Ok(proxy) => {
                                let st_info = st_add.clone();
                                let st_param = st_add.clone();
                                let id = global.id;
                                let is_stream = s.graph.nodes[&id].class.starts_with("Stream/");
                                // amp/fader devices: watch their volume, something can reset it
                                let is_amp = s.graph.nodes[&id].name().starts_with("apricott_amp_");
                                // devices: their volume, mute and format
                                // and Apricott Output: its volume is the desktop's master volume
                                let is_dev = {
                                    let n = &s.graph.nodes[&id];
                                    (n.is_sink() || n.is_source())
                                        && (!n.name().starts_with("apricott_") || n.name() == crate::graph::VIRTUAL_OUTPUT)
                                };
                                let listener = proxy
                                    .add_listener_local()
                                    .info(move |info| {
                                        guard("node info", || {
                                            let Some(p) = info.props() else { return };
                                            let mut s = st_info.borrow_mut();
                                            if let Some(n) = s.graph.nodes.get_mut(&id) {
                                                // an info update may carry only some keys
                                                n.props.extend(dict_to_props(p));
                                            }
                                            s.dirty = true;
                                        })
                                    })
                                    .param(move |_seq, kind, _index, _next, pod| {
                                        guard("node param", || {
                                            if kind == pw::spa::param::ParamType::Props || kind == pw::spa::param::ParamType::Format {
                                                if let Some(pod) = pod {
                                                    if kind == pw::spa::param::ParamType::Props {
                                                        check_volume(&st_param, id, pod);
                                                    }
                                                    device_param(&st_param, id, kind, pod);
                                                }
                                                return;
                                            }
                                            if kind != pw::spa::param::ParamType::EnumFormat {
                                                return;
                                            }
                                            if let Some(pod) = pod {
                                                configure_stream(&st_param, id, pod);
                                            }
                                        })
                                    })
                                    .register();
                                if enforce && is_stream {
                                    proxy.subscribe_params(&[pw::spa::param::ParamType::EnumFormat]);
                                }
                                if enforce && is_amp {
                                    proxy.subscribe_params(&[pw::spa::param::ParamType::Props]);
                                }
                                if is_dev {
                                    proxy.subscribe_params(&[pw::spa::param::ParamType::Props, pw::spa::param::ParamType::Format]);
                                }
                                s.bound.insert(id, (proxy, listener));
                            }
                            Err(e) => log::warn!("could not bind node {}: {e}", global.id),
                        }
                    }
                    ObjectType::Device if get("media.class").as_deref() == Some("Audio/Device") => {
                        // cards: their ports (routes) and active profile
                        match reg.bind::<pw::device::Device, _>(global) {
                            Ok(proxy) => {
                                let st_param = st_add.clone();
                                let id = global.id;
                                let listener = proxy
                                    .add_listener_local()
                                    .param(move |_seq, kind, index, _next, pod| {
                                        guard("card param", || {
                                            if let Some(pod) = pod {
                                                card_param(&st_param, id, kind, index, pod);
                                            }
                                        })
                                    })
                                    .register();
                                proxy.subscribe_params(&[
                                    pw::spa::param::ParamType::EnumRoute,
                                    pw::spa::param::ParamType::Route,
                                    pw::spa::param::ParamType::Profile,
                                ]);
                                s.cards.insert(id, (proxy, listener));
                            }
                            Err(e) => log::warn!("could not bind device {}: {e}", global.id),
                        }
                    }
                    ObjectType::Metadata if get("metadata.name").as_deref() == Some("default") => {
                        match reg.bind::<pw::metadata::Metadata, _>(global) {
                            Ok(meta) => {
                                let st_meta = st_add.clone();
                                let listener = meta
                                    .add_listener_local()
                                    .property(move |subject, key, _type, value| {
                                        guard("metadata", || on_metadata(&st_meta, subject, key, value));
                                        0
                                    })
                                    .register();
                                s.meta = Some((meta, listener));
                            }
                            Err(e) => log::warn!("could not bind default metadata: {e}"),
                        }
                    }
                    ObjectType::Port => {
                        let port = Port {
                            id: global.id,
                            node: parse_u32(d.get("node.id")),
                            name: get("port.name").unwrap_or_default(),
                            direction: get("port.direction").unwrap_or_default(),
                            channel: get("audio.channel"),
                            monitor: get("port.monitor").as_deref() == Some("true"),
                        };
                        s.graph.ports.insert(global.id, port);
                        s.dirty = true;
                    }
                    ObjectType::Link => {
                        let link = Link {
                            out_node: parse_u32(d.get("link.output.node")),
                            out_port: parse_u32(d.get("link.output.port")),
                            in_node: parse_u32(d.get("link.input.node")),
                            in_port: parse_u32(d.get("link.input.port")),
                        };
                        let ours = s.pending.remove(&(link.out_port, link.in_port)).is_some();
                        let audio = s.graph.nodes.contains_key(&link.out_node)
                            || s.graph.nodes.contains_key(&link.in_node);
                        if live && audio {
                            println!(
                                "+ link    {}  {} -> {}{}",
                                global.id,
                                s.graph.label(link.out_node),
                                s.graph.label(link.in_node),
                                if ours { "  (Apricott)" } else { "  (EXTERNAL)" }
                            );
                        }
                        s.graph.links.insert(global.id, link);
                        s.dirty = true;
                    }
                    _ => {}
                }
            })
        })
        .global_remove(move |id| {
            guard("global_remove", || {
                let mut s = st_rm.borrow_mut();
                let live = s.synced && s.print;
                s.bound.remove(&id);
                s.configured.remove(&id);
                if s.cards.remove(&id).is_some() {
                    s.routes.remove(&id);
                    s.route_sent.retain(|(card, _), _| *card != id);
                    s.ports_checked.remove(&id);
                }
                if let Some(n) = s.graph.nodes.remove(&id) {
                    if live {
                        println!("- node    {}", n.label());
                    }
                    s.graph.ports.retain(|_, p| p.node != id);
                } else if let Some(l) = s.graph.links.remove(&id) {
                    if live && (s.graph.nodes.contains_key(&l.out_node) || s.graph.nodes.contains_key(&l.in_node)) {
                        println!("- link    {}  {} -> {}", id, s.graph.label(l.out_node), s.graph.label(l.in_node));
                    }
                } else {
                    s.graph.ports.remove(&id);
                }
                s.dirty = true;
            })
        })
        .register();

    // ---- initial sync: registry dump, then a second round for node info ----
    let pending_seq = Rc::new(Cell::new(core.sync(0)?));
    let rounds = Rc::new(Cell::new(0u8));
    let st_done = st.clone();
    let ml = mainloop.clone();
    let core_sync = core.clone();
    let watch = args.watch;
    let mode_show = args.mode == Mode::Show;
    let st_info = st.clone();
    let expect_core = args.expect_core.clone();
    let ml_core = mainloop.clone();
    let ml_err = mainloop.clone();
    let lost_err = lost.clone();
    let ev_core = events.clone();
    let _core_listener = core
        .add_listener_local()
        .error(move |id, _seq, res, msg| {
            // only a broken connection (-EPIPE) is fatal; a link or device going away mid-change isn't
            if id == pw::core::PW_ID_CORE && res == -32 {
                log::error!("PipeWire connection lost: {msg}");
                lost_err.set(true);
                ml_err.quit();
            } else {
                // a device that isn't running has no Format yet
                if msg.contains("enum params") {
                    log::debug!("PipeWire: object {id}: {msg}");
                } else {
                    log::warn!("PipeWire error on object {id} ({res}): {msg}");
                }
            }
        })
        .info(move |info| {
            guard("core info", || {
                let name = info.name().to_string();
                if let Some(want) = &expect_core {
                    if &name != want {
                        log::error!("connected to PipeWire '{name}', expected '{want}' -- refusing to run");
                        ml_core.quit();
                        return;
                    }
                }
                log::info!("connected to PipeWire instance '{name}'");
                if let Some(ev) = &ev_core {
                    let _ = ev.send(Event::Connected { core: name.clone() });
                }
                st_info.borrow_mut().core_name = Some(name);
            })
        })
        .done(move |id, seq| {
            guard("core done", || {
                if id != pw::core::PW_ID_CORE || seq != pending_seq.get() || rounds.get() >= 2 {
                    return;
                }
                rounds.set(rounds.get() + 1);
                if rounds.get() == 1 {
                    if let Ok(s) = core_sync.sync(0) {
                        pending_seq.set(s);
                    }
                    return;
                }
                let mut s = st_done.borrow_mut();
                if s.core_name.is_none() {
                    // core info never arrived (or failed the --expect-core lock)
                    ml.quit();
                    return;
                }
                s.synced = true;
                if mode_show {
                    s.graph.print();
                    if !watch {
                        ml.quit();
                    } else {
                        println!("-- watching for changes (Ctrl+C to stop) --");
                    }
                }
            })
        })
        .register();

    // ---- reconcile tick ----
    let st_tick = st.clone();
    let core_tick = core.clone();
    let reg_tick = registry.clone();
    let ml_tick = mainloop.clone();
    let mode = args.mode;
    let patch_tick = patch.clone();
    let virtual_devices = args.virtual_devices && args.mode == Mode::Enforce;
    let ev_tick = events.clone();
    let tick = mainloop.loop_().add_timer(move |_| {
        guard("reconcile", || {
            let mut s = st_tick.borrow_mut();
            if s.synced {
                if let Some(ev) = &ev_tick {
                    report(&mut s, ev);
                }
            }
            let patch_ref = patch_tick.borrow();
            let Some(patch) = patch_ref.as_ref() else { return };
            // give up on link requests that never showed up, so they get retried
            s.pending.retain(|_, (_, t)| t.elapsed() < Duration::from_secs(2));
            if mode == Mode::Enforce && s.synced {
                check_ports(&mut s);
            }
            if !s.synced || !s.dirty {
                return;
            }
            s.dirty = false;
            // what each app stream asked for itself (initial target or a move)
            let requested: BTreeMap<u32, String> = s
                .graph
                .nodes
                .values()
                .filter(|n| patch::is_managed(n))
                .filter_map(|n| {
                    s.move_requests
                        .get(&n.id)
                        .cloned()
                        .or_else(|| n.get("target.object").or_else(|| n.get("node.target")).map(str::to_string))
                        .map(|v| (n.id, v))
                })
                .collect();
            s.graph.requested = requested;
            let mut plan: Plan = patch::reconcile(&s.graph, patch);
            let pending: BTreeSet<(u32, u32)> = s.pending.keys().copied().collect();
            plan.create.retain(|k| !pending.contains(k));

            match mode {
                Mode::Show => {}
                Mode::DryRun => {
                    let ports = input_ports(&s);
                    let port_changes: Vec<(&String, &String)> = patch
                        .input_ports
                        .iter()
                        .filter(|(node, port)| ports.get(*node).is_some_and(|p| p.active.as_deref() != Some(port.as_str())))
                        .collect();
                    // only reprint when the plan changes
                    let text = format!(
                        "{:?}{:?}{:?}{:?}{:?}{:?}{:?}",
                        plan.create, plan.remove, plan.skipped, s.meta_default_sink, s.meta_default_source, s.move_requests, port_changes
                    );
                    if text != s.last_plan_text {
                        s.last_plan_text = text;
                        println!("---- plan ----");
                        patch::print_plan(&s.graph, &plan);
                        for (want, have, what) in [
                            (&patch.default_output, &s.meta_default_sink, "default output"),
                            (&patch.default_input, &s.meta_default_source, "default input"),
                        ] {
                            if want.is_some() && want != have {
                                println!("WOULD SET     {what}: {have:?} -> {want:?}");
                            }
                        }
                        for (id, t) in &s.move_requests {
                            println!("WOULD REJECT  move request {} -> {t}", s.graph.label(*id));
                        }
                        for (node, port) in &port_changes {
                            println!("WOULD SET     port {node}: {port}");
                        }
                    }
                    if !watch {
                        ml_tick.quit();
                    }
                }
                Mode::Enforce => {
                    log::debug!(
                        "plan: create={:?} remove={:?} skipped={:?} nodes={} ports={}",
                        plan.create, plan.remove, plan.skipped, s.graph.nodes.len(), s.graph.ports.len()
                    );
                    if plan.fallback != s.last_fallback {
                        for (id, dev) in &plan.fallback {
                            log::warn!(
                                "{}: patched device missing -> fallback to {}",
                                s.graph.label(*id),
                                s.graph.label(*dev)
                            );
                        }
                        s.last_fallback = plan.fallback.clone();
                        if let Some(ev) = &ev_tick {
                            let list = plan
                                .fallback
                                .iter()
                                .map(|(a, d)| (s.graph.name_label(*a), s.graph.name_label(*d)))
                                .collect();
                            let _ = ev.send(Event::Fallback(list));
                        }
                    }
                    if virtual_devices {
                        ensure_virtual_devices(&mut s, &core_tick, &reg_tick, patch);
                    }
                    ensure_meters(&mut s, &core_tick);
                    ensure_keepalive(&mut s, &core_tick, patch.output_volume_elsewhere);
                    enforce_metadata(&mut s, patch);
                    enforce_ports(&mut s, patch);
                    // one log line per node pair, not per port
                    let mut linked: BTreeSet<(u32, u32)> = BTreeSet::new();
                    for (o, i) in &plan.create {
                        let (Some(op), Some(ip)) = (s.graph.ports.get(o), s.graph.ports.get(i)) else { continue };
                        let (on, inn) = (op.node, ip.node);
                        let props = pw::properties::properties! {
                            "link.output.node" => on.to_string(),
                            "link.output.port" => o.to_string(),
                            "link.input.node" => inn.to_string(),
                            "link.input.port" => i.to_string(),
                            // keep the link if we exit or crash, so audio flows while systemd restarts us
                            "object.linger" => "true",
                            "apricott.managed" => "true"
                        };
                        match core_tick.create_object::<pw::link::Link>("link-factory", &props) {
                            Ok(link) => {
                                linked.insert((on, inn));
                                s.pending.insert((*o, *i), (link, Instant::now()));
                            }
                            Err(e) => log::error!("link create failed: {e}"),
                        }
                    }
                    for (on, inn) in linked {
                        log::info!("link {} -> {}", s.graph.label(on), s.graph.label(inn));
                    }
                    // make before break: new links first, so a route change never leaves a gap
                    for id in &plan.remove {
                        log::info!("unlink {id}");
                        reg_tick.destroy_global(*id);
                    }
                }
            }
        })
    });
    tick.update_timer(Some(Duration::from_millis(50)), Some(Duration::from_millis(50)));

    let _control = control.map(|rx| {
        let ml_ctl = mainloop.clone();
        let st_ctl = st.clone();
        let patch_ctl = patch.clone();
        rx.attach(mainloop.loop_(), move |msg| match msg {
            Control::SetPatch(p) => {
                guard("set patch", || {
                    *patch_ctl.borrow_mut() = Some(p);
                    st_ctl.borrow_mut().dirty = true;
                })
            }
            Control::SetMeters(names) => {
                guard("set meters", || {
                    let mut s = st_ctl.borrow_mut();
                    let want: BTreeSet<String> = names.into_iter().collect();
                    if want != s.meters_wanted {
                        s.meters_wanted = want;
                        s.dirty = true;
                    }
                })
            }
            Control::Quit => ml_ctl.quit(),
        })
    });

    mainloop.run();
    if lost.get() {
        anyhow::bail!("lost the connection to PipeWire");
    }
    if st.borrow().core_name.is_none() {
        anyhow::bail!("not connected to the expected PipeWire instance");
    }
    Ok(())
}

// create the virtual output and input if missing. they linger, so audio survives a crash
// and a restart adopts them instead of making duplicates
fn ensure_virtual_devices(s: &mut State, core: &pw::core::CoreRc, reg: &pw::registry::RegistryRc, patch: &Patch) {
    let mut specs: Vec<(String, &str, String)> = vec![
        (crate::graph::VIRTUAL_OUTPUT.into(), "Audio/Sink", crate::graph::VIRTUAL_OUTPUT_DESC.into()),
        (crate::graph::VIRTUAL_INPUT.into(), "Audio/Source/Virtual", crate::graph::VIRTUAL_INPUT_DESC.into()),
    ];
    for v in &patch.virtual_devices {
        specs.push((v.name.clone(), if v.sink { "Audio/Sink" } else { "Audio/Source/Virtual" }, v.description.clone()));
    }
    // remove named virtual devices whose module is gone or renamed (re-created next tick)
    let stale: Vec<u32> = s
        .graph
        .nodes
        .values()
        .filter(|n| {
            n.name().starts_with("apricott_vdev_")
                || n.name().starts_with("apricott_amp_")
                || n.name() == crate::graph::VIRTUAL_OUTPUT
                || n.name() == crate::graph::VIRTUAL_INPUT
        })
        .filter(|n| {
            // keep the main pair's older description: re-creating it would cut every app's audio
            let main = n.name() == crate::graph::VIRTUAL_OUTPUT || n.name() == crate::graph::VIRTUAL_INPUT;
            // not in the apricott group yet: re-create once
            n.get("node.group") != Some(APRICOTT_GROUP)
                || !specs.iter().any(|(name, _, desc)| n.name() == name && (main || n.get("node.description") == Some(desc.as_str())))
        })
        .map(|n| n.id)
        .collect();
    for id in stale {
        log::info!("removing virtual device {}", s.graph.label(id));
        reg.destroy_global(id);
        if let Some(n) = s.graph.nodes.get(&id) {
            let name = n.name().to_string();
            s.virt_requested.remove(&name);
        }
    }
    for (name, class, desc) in &specs {
        if s.graph.nodes.values().any(|n| n.name() == name) {
            continue;
        }
        if let Some((_, t)) = s.virt_requested.get(name) {
            if t.elapsed() < Duration::from_secs(5) {
                continue; // just asked; wait for it to appear
            }
        }
        let props = pw::properties::properties! {
            "factory.name" => "support.null-audio-sink",
            // one scheduling group for all our devices: Apricott Output is always linked to the real
            // output, so every path stays on that clock and replugging never forces a re-sync
            "node.group" => APRICOTT_GROUP,
            "node.name" => name.as_str(),
            "node.description" => desc.as_str(),
            "node.nick" => desc.as_str(),
            "media.class" => *class,
            "audio.position" => "FL,FR",
            // the volume of the device applies to what it passes on
            "monitor.channel-volumes" => "true",
            "priority.session" => if name.starts_with("apricott_vdev_") || name.starts_with("apricott_amp_") { "100" } else { "2000" },
            "object.linger" => "true",
            "apricott.virtual" => "true"
        };
        match core.create_object::<pw::node::Node>("adapter", &props) {
            Ok(node) => {
                log::info!("created virtual device '{desc}' ({name}, {class})");
                s.virt_requested.insert(name.clone(), (node, Instant::now()));
            }
            Err(e) => log::error!("could not create virtual device {name}: {e}"),
        }
    }
    // amplifier gain: the device's volume, applied to what it passes on
    for v in patch.virtual_devices.iter().filter(|v| v.volume.is_some()) {
        let vol = v.volume.unwrap_or(1.0).clamp(0.0, 4.0);
        let Some(id) = s.graph.nodes.values().find(|n| n.name() == v.name).map(|n| n.id) else { continue };
        if s.virt_volume.get(&v.name).is_some_and(|old| (old - vol).abs() < 0.001) {
            continue;
        }
        let Some(bytes) = channel_volumes_pod(vol) else { continue };
        let Some(pod) = pw::spa::pod::Pod::from_bytes(&bytes) else { continue };
        if let Some((proxy, _)) = s.bound.get(&id) {
            log::debug!("volume {} -> {vol}", v.name);
            proxy.set_param(pw::spa::param::ParamType::Props, 0, pod);
            s.virt_volume.insert(v.name.clone(), vol);
        } else {
            log::debug!("volume {} -> {vol}: node not bound yet", v.name);
        }
    }
    apply_main_out_mode(s, patch.output_volume_elsewhere);
}

// Apricott Output passes its volume (the desktop's master volume) on to its
// monitor, which feeds the rack, unless something in the rack applies it
// instead. Switched live through its monitor.channel-volumes param; then the
// monitor's own volumes are set so the change takes effect at once.
fn apply_main_out_mode(s: &mut State, elsewhere: bool) {
    let Some(id) = s.graph.nodes.values().find(|n| n.name() == crate::graph::VIRTUAL_OUTPUT).map(|n| n.id) else { return };
    if s.main_out_mode == Some((id, elsewhere)) {
        return;
    }
    let Some((proxy, _)) = s.bound.get(&id) else { return };
    // its volume must be known first: switching back re-sends it, and a guess would
    // change the desktop's volume
    let Some((vols, mute)) = s.main_out_props.clone() else { return };
    let pods = [
        props_pod(vec![(
            pw::spa::sys::SPA_PROP_params,
            pw::spa::pod::Value::Struct(vec![
                pw::spa::pod::Value::String("monitor.channel-volumes".into()),
                pw::spa::pod::Value::Bool(!elsewhere),
            ]),
        )]),
        if elsewhere {
            // the monitor at unity, unmuted: the rack does volume and mute
            monitor_pod(&vec![1.0; vols.len().max(2)], false)
        } else {
            // the device's own volume again: re-send it so the monitor follows
            props_pod(vec![
                (pw::spa::sys::SPA_PROP_channelVolumes, pw::spa::pod::Value::ValueArray(pw::spa::pod::ValueArray::Float(vols.clone()))),
                (pw::spa::sys::SPA_PROP_mute, pw::spa::pod::Value::Bool(mute)),
            ])
        },
    ];
    for bytes in pods.into_iter().flatten() {
        if let Some(pod) = pw::spa::pod::Pod::from_bytes(&bytes) {
            proxy.set_param(pw::spa::param::ParamType::Props, 0, pod);
        }
    }
    log::info!(
        "Apricott Output: {}",
        if elsewhere { "its volume is applied in the rack (its own volume stays out)" } else { "applies its own volume" }
    );
    s.main_out_mode = Some((id, elsewhere));
}

fn props_pod(props: Vec<(u32, pw::spa::pod::Value)>) -> Option<Vec<u8>> {
    use pw::spa::pod::{Object, Property, Value};
    let obj = Object {
        type_: pw::spa::sys::SPA_TYPE_OBJECT_Props,
        id: pw::spa::sys::SPA_PARAM_Props,
        properties: props.into_iter().map(|(k, v)| Property::new(k, v)).collect(),
    };
    let (cursor, _) =
        pw::spa::pod::serialize::PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &Value::Object(obj)).ok()?;
    Some(cursor.into_inner())
}

fn monitor_pod(vols: &[f32], mute: bool) -> Option<Vec<u8>> {
    use pw::spa::pod::{Value, ValueArray};
    props_pod(vec![
        (pw::spa::sys::SPA_PROP_monitorVolumes, Value::ValueArray(ValueArray::Float(vols.to_vec()))),
        (pw::spa::sys::SPA_PROP_monitorMute, Value::Bool(mute)),
    ])
}

// send device / app lists when they change
fn report(s: &mut State, ev: &std::sync::mpsc::Sender<Event>) {
    // live levels (peaks since the last tick)
    if !s.meters.is_empty() {
        let peaks = std::mem::take(&mut *s.peaks.borrow_mut());
        let levels: BTreeMap<String, f32> = s.meters.keys().map(|k| (k.clone(), peaks.get(k).copied().unwrap_or(0.0))).collect();
        let _ = ev.send(Event::Levels(levels));
    }
    // device volume / mute / format, plus the card name from the node
    let mut states = s.dev_state.clone();
    for n in s.graph.nodes.values().filter(|n| (n.is_sink() || n.is_source()) && !n.name().starts_with("apricott_")) {
        let card = n
            .get("alsa.card_name")
            .or_else(|| n.get("api.alsa.card.name"))
            .or_else(|| n.get("device.product.name"))
            .map(str::to_string);
        let e = states.entry(n.name().to_string()).or_default();
        e.card = card;
        if e.channels.is_none() {
            e.channels = n.get("audio.channels").and_then(|c| c.parse().ok());
        }
    }
    if states != s.last_dev_state {
        s.last_dev_state = states.clone();
        let _ = ev.send(Event::DeviceStates(states));
    }
    let dev = |n: &Node| DeviceInfo {
        name: n.name().to_string(),
        description: n.get("node.description").or_else(|| n.get("node.nick")).unwrap_or(n.name()).to_string(),
    };
    // our own virtual devices are modules, not choices for Hardware Input/Output
    let real = |n: &&Node| !n.is_apricott_virtual();
    let playback: Vec<DeviceInfo> = s.graph.nodes.values().filter(|n| n.is_sink()).filter(real).map(dev).collect();
    let capture: Vec<DeviceInfo> = s.graph.nodes.values().filter(|n| n.is_source()).filter(real).map(dev).collect();
    let devices = Some((playback, capture));
    if devices != s.last_devices {
        s.last_devices = devices.clone();
        let (playback, capture) = devices.unwrap();
        let _ = ev.send(Event::Devices { playback, capture });
    }
    let ports = input_ports(s);
    if s.last_ports.as_ref() != Some(&ports) {
        s.last_ports = Some(ports.clone());
        let _ = ev.send(Event::InputPorts(ports));
    }
    let mut apps: BTreeMap<String, AppInfo> = BTreeMap::new();
    for n in s.graph.nodes.values().filter(|n| patch::is_managed(n)) {
        let Some(matcher) = app_matcher(n) else { continue };
        let e = apps.entry(matcher.to_string()).or_insert_with(|| AppInfo {
            matcher: matcher.to_string(),
            label: n.get("application.name").unwrap_or(matcher).to_string(),
            playback: false,
            capture: false,
        });
        e.playback |= n.is_app_playback();
        e.capture |= n.is_app_capture();
    }
    let apps: Vec<AppInfo> = apps.into_values().collect();
    if Some(&apps) != s.last_apps.as_ref() {
        s.last_apps = Some(apps.clone());
        let _ = ev.send(Event::Apps(apps));
    }
}

// what an app choice matches on: the process binary, else the app name.
// wine/proton games all share the wine loader binary, so those use the app name
fn app_matcher(n: &Node) -> Option<&str> {
    const WRAPPERS: [&str; 4] = ["wine64-preloader", "wine-preloader", "wine64", "wine"];
    let binary = n.get("application.process.binary");
    match binary {
        Some(b) if WRAPPERS.iter().any(|w| b.eq_ignore_ascii_case(w)) => n.get("application.name").or(binary),
        Some(b) => Some(b),
        None => n.get("application.name"),
    }
}

fn json_name(v: &str) -> Option<String> {
    serde_json::from_str::<serde_json::Value>(v)
        .ok()
        .and_then(|j| j.get("name").and_then(|n| n.as_str()).map(str::to_string))
}

// track the default metadata: configured defaults and per-stream move requests
// (target.object, written by pavucontrol or plasma when a stream is dragged)
fn on_metadata(st: &Rc<RefCell<State>>, subject: u32, key: Option<&str>, value: Option<&str>) {
    let mut s = st.borrow_mut();
    let live = s.synced && s.print;
    match key {
        Some("default.configured.audio.sink") => s.meta_default_sink = value.and_then(json_name),
        Some("default.configured.audio.source") => s.meta_default_source = value.and_then(json_name),
        Some("default.audio.sink") => s.graph.default_sink = value.and_then(json_name),
        Some("default.audio.source") => s.graph.default_source = value.and_then(json_name),
        Some("target.object") | Some("target.node") => match value {
            Some(v) if subject != 0 => {
                if live {
                    println!("? move request: {} -> {v}", s.graph.label(subject));
                }
                s.move_requests.insert(subject, v.to_string());
            }
            _ => {
                s.move_requests.remove(&subject);
            }
        },
        None => {
            s.graph.default_sink = None;
            s.graph.default_source = None;
            s.meta_default_sink = None;
            s.meta_default_source = None;
            s.move_requests.clear();
        }
        _ => return,
    }
    s.dirty = true;
}

// the patch is the source of truth: hold default devices to it and withdraw move
// requests for streams we route, logging every outside attempt
fn enforce_metadata(s: &mut State, patch: &Patch) {
    let Some((meta, _)) = s.meta.as_ref() else { return };
    for (want, have, key) in [
        (&patch.default_output, &s.meta_default_sink, "default.configured.audio.sink"),
        (&patch.default_input, &s.meta_default_source, "default.configured.audio.source"),
    ] {
        // use the device's current name (may be name.N); if it's absent, leave the default alone
        let resolved = want.as_deref().and_then(|w| s.graph.node_by_name(w)).map(|n| n.name().to_string());
        if let Some(w) = resolved.as_ref() {
            if Some(w) != have.as_ref() {
                log::info!("{key}: {have:?} -> {w} (patch)");
                let v = serde_json::json!({ "name": w }).to_string();
                meta.set_property(0, key, Some("Spa:String:JSON"), Some(&v));
            }
        }
    }
    let managed: Vec<u32> = s
        .move_requests
        .keys()
        .copied()
        .filter(|id| s.graph.nodes.get(id).map(patch::is_managed).unwrap_or(false))
        .filter(|id| {
            // an app without its own module may pick one of Apricott's devices
            let n = &s.graph.nodes[id];
            let to_apricott = s.graph.resolve_request(&s.move_requests[id]).is_some_and(|d| d.is_apricott_virtual());
            patch.routes_app(n) || !to_apricott
        })
        // a recorder moved onto a sink's monitor keeps it
        .filter(|id| !(s.graph.nodes[id].is_app_capture() && patch::sink_of_request(&s.graph, &s.move_requests[id]).is_some()))
        .collect();
    for id in managed {
        log::warn!(
            "EXTERNAL move request for {} -> {} withdrawn (the patch decides routing)",
            s.graph.label(id),
            s.move_requests[&id]
        );
        meta.set_property(id, "target.object", None, None);
        meta.set_property(id, "target.node", None, None);
        s.move_requests.remove(&id);
    }
}

// give a managed app stream its ports, once, unless something already configured it
fn configure_stream(st: &Rc<RefCell<State>>, id: u32, enum_format: &pw::spa::pod::Pod) {
    let mut s = st.borrow_mut();
    if s.configured.contains(&id) {
        return;
    }
    let Some(node) = s.graph.nodes.get(&id) else { return };
    if !patch::is_managed(node) {
        return;
    }
    let output = node.is_app_playback();
    let dir = if output { "out" } else { "in" };
    if !s.graph.ports_of(id, dir).is_empty() {
        s.configured.insert(id); // already has ports
        return;
    }
    let Some(layout) = portconfig::layout_from_enum_format(enum_format).map(portconfig::rack_layout) else {
        log::warn!("{}: could not read channel layout", node.label());
        return;
    };
    let Some(bytes) = portconfig::port_config_pod(&layout, output) else { return };
    let Some(pod) = pw::spa::pod::Pod::from_bytes(&bytes) else { return };
    let label = node.label();
    if let Some((proxy, _)) = s.bound.get(&id) {
        proxy.set_param(pw::spa::param::ParamType::PortConfig, 0, pod);
        log::info!("{label}: configured {} channel(s)", layout.positions.len());
        s.configured.insert(id);
    }
}

// an amp/fader device reported its volume: if someone else reset it, forget the
// applied value so the next reconcile sets it again
fn check_volume(st: &Rc<RefCell<State>>, id: u32, props: &pw::spa::pod::Pod) {
    use pw::spa::pod::{deserialize::PodDeserializer, Value, ValueArray};
    let Ok((_, Value::Object(obj))) = PodDeserializer::deserialize_any_from(props.as_bytes()) else { return };
    let vols = obj.properties.iter().find(|p| p.key == pw::spa::sys::SPA_PROP_channelVolumes).and_then(|p| match &p.value {
        Value::ValueArray(ValueArray::Float(v)) => Some(v.clone()),
        _ => None,
    });
    // muted from outside (Plasma's mute key mutes every sink): ours carry the rack's
    // audio, and their volume is all the rack sets, so they are never left muted
    let muted = obj.properties.iter().any(|p| p.key == pw::spa::sys::SPA_PROP_mute && matches!(p.value, Value::Bool(true)));
    let mut s = st.borrow_mut();
    let Some(name) = s.graph.nodes.get(&id).map(|n| n.name().to_string()) else { return };
    let Some(want) = s.virt_volume.get(&name).copied() else { return };
    let drifted = vols.as_ref().is_some_and(|v| v.iter().any(|v| (v - want).abs() > 0.001));
    if drifted || muted {
        if muted {
            log::info!("{name}: muted from outside; unmuting it");
        } else {
            log::debug!("{name}: volume is {vols:?}, not {want}; setting it again");
        }
        s.virt_volume.remove(&name);
        s.dirty = true;
    }
}

// Props param setting both channels' volume (linear)
fn channel_volumes_pod(vol: f32) -> Option<Vec<u8>> {
    use pw::spa::pod::{Object, Property, Value, ValueArray};
    let obj = Object {
        type_: pw::spa::sys::SPA_TYPE_OBJECT_Props,
        id: pw::spa::sys::SPA_PARAM_Props,
        properties: vec![
            Property::new(pw::spa::sys::SPA_PROP_channelVolumes, Value::ValueArray(ValueArray::Float(vec![vol, vol]))),
            Property::new(pw::spa::sys::SPA_PROP_mute, Value::Bool(false)),
        ],
    };
    let (cursor, _) =
        pw::spa::pod::serialize::PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &Value::Object(obj)).ok()?;
    Some(cursor.into_inner())
}

// a device node's Props (volume, mute) or Format changed
fn device_param(st: &Rc<RefCell<State>>, id: u32, kind: pw::spa::param::ParamType, pod: &pw::spa::pod::Pod) {
    use pw::spa::pod::{deserialize::PodDeserializer, Value, ValueArray};
    let Ok((_, Value::Object(obj))) = PodDeserializer::deserialize_any_from(pod.as_bytes()) else { return };
    let mut s = st.borrow_mut();
    let Some(name) = s
        .graph
        .nodes
        .get(&id)
        .filter(|n| (n.is_sink() || n.is_source()) && (!n.name().starts_with("apricott_") || n.name() == crate::graph::VIRTUAL_OUTPUT))
        .map(|n| n.name().to_string())
    else {
        return;
    };
    if name == crate::graph::VIRTUAL_OUTPUT && kind == pw::spa::param::ParamType::Props {
        let vols = obj.properties.iter().find(|p| p.key == pw::spa::sys::SPA_PROP_channelVolumes).and_then(|p| match &p.value {
            Value::ValueArray(ValueArray::Float(v)) if !v.is_empty() => Some(v.clone()),
            _ => None,
        });
        let mute = obj.properties.iter().find(|p| p.key == pw::spa::sys::SPA_PROP_mute).and_then(|p| match p.value {
            Value::Bool(b) => Some(b),
            _ => None,
        });
        let old = s.main_out_props.clone().unwrap_or((vec![1.0, 1.0], false));
        s.main_out_props = Some((vols.unwrap_or(old.0), mute.unwrap_or(old.1)));
    }
    let e = s.dev_state.entry(name).or_default();
    for p in &obj.properties {
        if kind == pw::spa::param::ParamType::Props {
            match (p.key, &p.value) {
                (k, Value::ValueArray(ValueArray::Float(v))) if k == pw::spa::sys::SPA_PROP_channelVolumes && !v.is_empty() => {
                    let avg = v.iter().sum::<f32>() / v.len() as f32;
                    e.volume = Some(avg.max(0.0).cbrt());
                }
                (k, Value::Bool(b)) if k == pw::spa::sys::SPA_PROP_mute => e.mute = Some(*b),
                _ => {}
            }
        } else {
            match (p.key, &p.value) {
                (k, Value::Int(r)) if k == pw::spa::sys::SPA_FORMAT_AUDIO_rate => e.rate = Some(*r as u32),
                (k, Value::Int(c)) if k == pw::spa::sys::SPA_FORMAT_AUDIO_channels => e.channels = Some(*c as u32),
                (k, Value::Id(f)) if k == pw::spa::sys::SPA_FORMAT_AUDIO_format => {
                    e.format = Some(
                        match f.0 {
                            x if x == pw::spa::sys::SPA_AUDIO_FORMAT_S16_LE => "S16LE",
                            x if x == pw::spa::sys::SPA_AUDIO_FORMAT_S24_LE => "S24LE",
                            x if x == pw::spa::sys::SPA_AUDIO_FORMAT_S24_32_LE => "S24_32LE",
                            x if x == pw::spa::sys::SPA_AUDIO_FORMAT_S32_LE => "S32LE",
                            x if x == pw::spa::sys::SPA_AUDIO_FORMAT_F32_LE => "F32LE",
                            x if x == pw::spa::sys::SPA_AUDIO_FORMAT_F32P => "F32P",
                            x if x == pw::spa::sys::SPA_AUDIO_FORMAT_S16P => "S16P",
                            x if x == pw::spa::sys::SPA_AUDIO_FORMAT_S32P => "S32P",
                            _ => "other",
                        }
                        .to_string(),
                    );
                }
                _ => {}
            }
        }
    }
}

// ---- card ports ----

// a card's EnumRoute / Route / Profile param. a subscribed param list is sent again
// in full whenever it changes, starting at index 0
fn card_param(st: &Rc<RefCell<State>>, id: u32, kind: pw::spa::param::ParamType, index: u32, pod: &pw::spa::pod::Pod) {
    use pw::spa::param::ParamType;
    let pod = pod.as_bytes();
    let mut st = st.borrow_mut();
    let s = &mut *st;
    let card = s.routes.entry(id).or_default();
    match kind {
        ParamType::EnumRoute => {
            if index == 0 {
                card.all.clear();
            }
            if let Some(r) = routes::parse_route(pod) {
                card.all.insert(r.index, r);
            }
        }
        // read back every 2 s: only a real change counts
        ParamType::Route => {
            let Some(r) = routes::parse_route(pod) else { return };
            let Some(dev) = r.device else { return };
            if card.active.get(&dev) == Some(&r) {
                return;
            }
            card.active.insert(dev, r);
        }
        // routes of other profiles stay listed but are filtered out (CardRoutes::for_node)
        ParamType::Profile => {
            let p = routes::parse_profile_index(pod);
            // the new profile's active ports are read in again
            if card.profile.is_some() && p != card.profile {
                card.active.clear();
                s.ports_checked.remove(&id);
            }
            card.profile = p;
        }
        _ => return,
    }
    s.dirty = true;
}

// the card global id and card.profile.device of a device node
fn card_of(n: &Node) -> Option<(u32, i32)> {
    let card = n.get("device.id")?.parse().ok()?;
    let dev = n.get("card.profile.device")?.parse().ok()?;
    Some((card, dev))
}

// capture devices with a choice of port, by the name a patch uses (a WirePlumber
// "name.2" goes by "name" while it's the one node_by_name finds)
fn input_ports(s: &State) -> BTreeMap<String, NodePorts> {
    s.graph
        .nodes
        .values()
        .filter(|n| n.is_source() && !n.is_apricott_virtual())
        .filter_map(|n| {
            let (card, dev) = card_of(n)?;
            let ports = s.routes.get(&card)?.for_node(dev, true);
            if ports.ports.len() < 2 {
                return None;
            }
            let name = n
                .name()
                .rsplit_once('.')
                .filter(|(base, d)| d.bytes().all(|b| b.is_ascii_digit()) && s.graph.node_by_name(base).map(|b| b.id) == Some(n.id))
                .map_or(n.name(), |(base, _)| base);
            Some((name.to_string(), ports))
        })
        .collect()
}

// keep each chosen input port active, saved like a desktop mixer would.
// a new choice is set even if unplugged; after that it's only held while
// plugged in, so we don't fight WirePlumber moving off an empty jack
fn enforce_ports(s: &mut State, patch: &Patch) {
    let mut chosen = s.ports_chosen.take().unwrap_or_else(|| patch.input_ports.clone());
    chosen.retain(|name, _| patch.input_ports.contains_key(name));
    let mut wanted: BTreeSet<(u32, i32)> = BTreeSet::new();
    for (name, port) in &patch.input_ports {
        let Some((card_id, dev)) = s.graph.node_by_name(name).and_then(card_of) else { continue };
        let (Some(card), Some((proxy, _))) = (s.routes.get(&card_id), s.cards.get(&card_id)) else { continue };
        let Some(route) = card.find(dev, true, port) else { continue };
        let new_choice = chosen.get(name) != Some(port);
        if card.active.get(&dev).is_some_and(|r| r.input && r.name == *port) {
            chosen.insert(name.clone(), port.clone());
            continue;
        }
        if !new_choice && route.available == Some(false) {
            continue;
        }
        let Some(pod) = routes::route_pod(route.index, dev) else { continue };
        let Some(pod_ref) = pw::spa::pod::Pod::from_bytes(&pod) else { continue };
        let key = (card_id, dev);
        wanted.insert(key);
        let tries = match s.route_sent.get(&key) {
            // same port, same jack state: wait for the card, then a few more tries
            Some(sent) if !new_choice && sent.port == *port && sent.available == route.available => {
                if sent.at.elapsed() < Duration::from_secs(3) || sent.tries >= 3 {
                    continue;
                }
                sent.tries + 1
            }
            _ => 1,
        };
        if tries == 3 {
            log::warn!("{name}: port {port} didn't take, giving up until it changes");
        } else {
            log::info!("{name}: setting port {port}");
        }
        proxy.set_param(pw::spa::param::ParamType::Route, 0, pod_ref);
        chosen.insert(name.clone(), port.clone());
        s.route_sent.insert(key, PortSend { port: port.clone(), at: Instant::now(), tries, available: route.available });
        // read it back on the next tick
        s.ports_checked.remove(&card_id);
    }
    s.route_sent.retain(|k, _| wanted.contains(k));
    s.ports_chosen = Some(chosen);
}

// read back the active ports of every card with a choice of input every 2 s.
// PipeWire doesn't notify a port changed by someone else
fn check_ports(s: &mut State) {
    let due: BTreeSet<u32> = s
        .graph
        .nodes
        .values()
        .filter(|n| n.is_source() && !n.is_apricott_virtual())
        .filter_map(card_of)
        .filter(|(card_id, _)| s.ports_checked.get(card_id).is_none_or(|t| t.elapsed() >= Duration::from_secs(2)))
        .filter(|(card_id, dev)| s.routes.get(card_id).is_some_and(|c| c.for_node(*dev, true).ports.len() > 1))
        .map(|(card_id, _)| card_id)
        .collect();
    for card_id in due {
        if let Some((proxy, _)) = s.cards.get(&card_id) {
            proxy.enum_params(0, Some(pw::spa::param::ParamType::Route), 0, u32::MAX);
            s.ports_checked.insert(card_id, Instant::now());
        }
    }
    // a send the card didn't take: try again
    if s.route_sent.values().any(|p| p.tries < 3 && p.at.elapsed() >= Duration::from_secs(3)) {
        s.dirty = true;
    }
}

// node.group of all our virtual devices
const APRICOTT_GROUP: &str = "apricott";

const KEEPALIVE: &str = "apricott_keepalive";

// While the rack applies the desktop's volume, a silent stream plays into
// Apricott Output. Plasma's volume keys change a playing output before the
// default one, and apps reach the rack through App Sources, not Apricott
// Output; left idle, the keys would turn a sound card up and down instead.
fn ensure_keepalive(s: &mut State, core: &pw::core::CoreRc, want: bool) {
    if !want {
        if let Some((stream, _)) = s.keepalive.take() {
            let _ = stream.disconnect();
            log::info!("Apricott Output keepalive stopped");
        }
        return;
    }
    if s.keepalive.is_none() {
        let props = pw::properties::properties! {
            *pw::keys::MEDIA_TYPE => "Audio",
            *pw::keys::MEDIA_CATEGORY => "Playback",
            *pw::keys::MEDIA_ROLE => "DSP",
            *pw::keys::APP_NAME => "Apricott",
            "node.name" => KEEPALIVE,
            "node.description" => "Apricott (silence: keeps the volume keys on Apricott Output)",
            "node.autoconnect" => "false",
            "node.dont-reconnect" => "true",
            "apricott.keepalive" => "true"
        };
        let Ok(stream) = pw::stream::StreamRc::new(core.clone(), KEEPALIVE, props) else { return };
        let listener = stream
            .add_local_listener_with_user_data(())
            .process(|stream, _| {
                let Some(mut buffer) = stream.dequeue_buffer() else { return };
                let Some(d) = buffer.datas_mut().first_mut() else { return };
                let mut n = 0;
                if let Some(bytes) = d.data() {
                    n = bytes.len() / 8 * 8;
                    bytes[..n].fill(0);
                }
                let c = d.chunk_mut();
                *c.offset_mut() = 0;
                *c.stride_mut() = 8;
                *c.size_mut() = n as u32;
            })
            .register();
        let Ok(listener) = listener else { return };
        let mut info = pw::spa::param::audio::AudioInfoRaw::new();
        info.set_format(pw::spa::param::audio::AudioFormat::F32LE);
        info.set_channels(2);
        let mut pos = [0u32; pw::spa::param::audio::MAX_CHANNELS];
        pos[0] = pw::spa::sys::SPA_AUDIO_CHANNEL_FL;
        pos[1] = pw::spa::sys::SPA_AUDIO_CHANNEL_FR;
        info.set_position(pos);
        let obj = pw::spa::pod::Object {
            type_: pw::spa::utils::SpaTypes::ObjectParamFormat.as_raw(),
            id: pw::spa::param::ParamType::EnumFormat.as_raw(),
            properties: info.into(),
        };
        let Ok((cur, _)) = pw::spa::pod::serialize::PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &pw::spa::pod::Value::Object(obj)) else { return };
        let bytes = cur.into_inner();
        let Some(pod) = pw::spa::pod::Pod::from_bytes(&bytes) else { return };
        if let Err(e) = stream.connect(pw::spa::utils::Direction::Output, None, pw::stream::StreamFlags::MAP_BUFFERS, &mut [pod]) {
            log::warn!("Apricott Output keepalive: connect: {e}");
            return;
        }
        log::info!("Apricott Output keepalive started (silence, so the volume keys act on it)");
        s.keepalive = Some((stream, listener));
    }
    // link it to Apricott Output's inputs
    let (Some(k), Some(ao)) = (s.graph.node_by_name(KEEPALIVE), s.graph.node_by_name(crate::graph::VIRTUAL_OUTPUT)) else { return };
    let pairs = patch::pair_ports(&s.graph.ports_of(k.id, "out"), &s.graph.ports_of(ao.id, "in"));
    for (o, i) in pairs {
        if s.graph.links.values().any(|l| (l.out_port, l.in_port) == (o, i)) || s.pending.contains_key(&(o, i)) {
            continue;
        }
        let (Some(op), Some(ip)) = (s.graph.ports.get(&o), s.graph.ports.get(&i)) else { continue };
        let props = pw::properties::properties! {
            "link.output.node" => op.node.to_string(),
            "link.output.port" => o.to_string(),
            "link.input.node" => ip.node.to_string(),
            "link.input.port" => i.to_string(),
            "object.linger" => "true"
        };
        if let Ok(link) = core.create_object::<pw::link::Link>("link-factory", &props) {
            s.pending.insert((o, i), (link, Instant::now()));
        }
    }
}

// node.name of the meter stream on node `target`
fn meter_name(target: &str) -> String {
    format!("apricott_meter_{target}")
}

// start/stop meters to match the wanted set and link each to its node
// (monitor ports for a sink, outputs for a source). meters never keep a device awake.
fn ensure_meters(s: &mut State, core: &pw::core::CoreRc) {
    let wanted = s.meters_wanted.clone();
    s.meters.retain(|k, m| {
        let keep = wanted.contains(k);
        if !keep {
            let _ = m.stream.disconnect();
        }
        keep
    });
    let new: Vec<String> = wanted.iter().filter(|t| !s.meters.contains_key(*t)).cloned().collect();
    for target in &new {
        let name = meter_name(target);
        let props = pw::properties::properties! {
            *pw::keys::MEDIA_TYPE => "Audio",
            *pw::keys::MEDIA_CATEGORY => "Capture",
            *pw::keys::MEDIA_ROLE => "DSP",
            "node.name" => name.as_str(),
            "node.description" => "Apricott level meter",
            "stream.monitor" => "true",
            "node.passive" => "true",
            "node.autoconnect" => "false",
            "node.dont-reconnect" => "true",
            "apricott.meter" => "true"
        };
        let stream = match pw::stream::StreamRc::new(core.clone(), &name, props) {
            Ok(st) => st,
            Err(e) => {
                log::warn!("meter for {target}: {e}");
                continue;
            }
        };
        let peaks = s.peaks.clone();
        let key = target.clone();
        let listener = stream
            .add_local_listener_with_user_data(())
            .process(move |stream, _| {
                let Some(mut buffer) = stream.dequeue_buffer() else { return };
                let datas = buffer.datas_mut();
                let Some(d) = datas.first_mut() else { return };
                let n = d.chunk().size() as usize / 4;
                let Some(bytes) = d.data() else { return };
                let mut peak: f32 = 0.0;
                for c in bytes[..(n * 4).min(bytes.len())].chunks_exact(4) {
                    peak = peak.max(f32::from_le_bytes([c[0], c[1], c[2], c[3]]).abs());
                }
                let mut p = peaks.borrow_mut();
                let e = p.entry(key.clone()).or_insert(0.0);
                *e = e.max(peak);
            })
            .register();
        let Ok(listener) = listener else { continue };
        let mut info = pw::spa::param::audio::AudioInfoRaw::new();
        info.set_format(pw::spa::param::audio::AudioFormat::F32LE);
        info.set_channels(2);
        let mut pos = [0u32; pw::spa::param::audio::MAX_CHANNELS];
        pos[0] = pw::spa::sys::SPA_AUDIO_CHANNEL_FL;
        pos[1] = pw::spa::sys::SPA_AUDIO_CHANNEL_FR;
        info.set_position(pos);
        let obj = pw::spa::pod::Object {
            type_: pw::spa::utils::SpaTypes::ObjectParamFormat.as_raw(),
            id: pw::spa::param::ParamType::EnumFormat.as_raw(),
            properties: info.into(),
        };
        let Ok((cur, _)) = pw::spa::pod::serialize::PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &pw::spa::pod::Value::Object(obj)) else { continue };
        let bytes = cur.into_inner();
        let Some(pod) = pw::spa::pod::Pod::from_bytes(&bytes) else { continue };
        if let Err(e) = stream.connect(pw::spa::utils::Direction::Input, None, pw::stream::StreamFlags::MAP_BUFFERS, &mut [pod]) {
            log::warn!("meter for {target}: connect: {e}");
            continue;
        }
        log::info!("level meter on {target}");
        s.meters.insert(target.clone(), Meter { stream, _listener: listener, node_name: name });
    }
    // link meters to their nodes
    let mut create: Vec<(u32, u32)> = Vec::new();
    for (target, m) in &s.meters {
        let Some(meter) = s.graph.node_by_name(&m.node_name) else { continue };
        let Some(src) = s.graph.node_by_name(target).or_else(|| s.graph.resolve_device(target, true)).or_else(|| s.graph.resolve_device(target, false)) else { continue };
        let from = s.graph.out_ports(src.id);
        let to = s.graph.ports_of(meter.id, "in");
        for pair in patch::pair_ports(&from, &to) {
            let exists = s.graph.links.values().any(|l| (l.out_port, l.in_port) == pair);
            if !exists && !s.pending.contains_key(&pair) {
                create.push(pair);
            }
        }
    }
    for (o, i) in create {
        let (Some(op), Some(ip)) = (s.graph.ports.get(&o), s.graph.ports.get(&i)) else { continue };
        let props = pw::properties::properties! {
            "link.output.node" => op.node.to_string(),
            "link.output.port" => o.to_string(),
            "link.input.node" => ip.node.to_string(),
            "link.input.port" => i.to_string(),
            "link.passive" => "true",
            // the proxy drops once the link shows up; the link outlives it but goes with the meter
            "object.linger" => "true"
        };
        if let Ok(link) = core.create_object::<pw::link::Link>("link-factory", &props) {
            s.pending.insert((o, i), (link, Instant::now()));
        }
    }
}
