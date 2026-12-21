mod command;
mod control;
mod dataprops;
mod deckctl;
mod engine;
mod gpumon;
mod streamdeck;
mod hotkeys;
mod ipc;
mod loopback;
#[allow(dead_code)]
mod pulse;
mod pw_routing;
mod registry;
mod routing;
mod script;
mod service_state;
mod sysmon;
mod tray;

use apricott_common::ipc::ServerMessage;
use apricott_sm::session::Event;
use service_state::ServiceState;

// Device list as the GUI shows it, "System default" first.
fn with_default(list: Vec<(String, String)>, label: &str) -> Vec<(String, String)> {
    let mut out = vec![("default".to_string(), label.to_string())];
    out.extend(list);
    out
}

const USAGE: &str = "\
Usage: apricott-service [OPTIONS]

Apricott's background service: routes app audio in PipeWire, serves the rack
GUI over a socket in $XDG_RUNTIME_DIR/apricott, and runs the tray icon and
Stream Deck. Normally started by systemd: systemctl --user start apricott

Options:
  -h, --help       Print this help and exit
  -V, --version    Print the version and exit

Environment:
  APRICOTT_DATA_DIR      Where the assets are (default: next to the binary,
                         /usr/share/apricott/assets, or ./assets)
  APRICOTT_PROFILES_DIR  Where racks are saved
                         (default: ~/.local/share/apricott/profiles)
  RUST_LOG               Log filter (default: info)";

// ---- command line ----

// Parse the command line. Prints and exits for --help, --version and unknown
// flags. Returns true if the old ALSA engine is wanted.
fn parse_args() -> bool {
    let mut legacy = false;
    for a in std::env::args().skip(1) {
        match a.as_str() {
            "-h" | "--help" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            "-V" | "--version" => {
                println!("apricott-service {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "--legacy-alsa" => legacy = true,
            other => {
                eprintln!("apricott-service: unknown option '{other}'\n\n{USAGE}");
                std::process::exit(2);
            }
        }
    }
    legacy
}

// ---- logging ----

fn init_logging() {
    // zbus (tray, hotkeys) logs every socket read at info, so keep it to
    // warnings unless RUST_LOG asks for more
    let mut b = env_logger::Builder::new();
    b.filter_level(log::LevelFilter::Info)
        .filter_module("zbus", log::LevelFilter::Warn)
        .filter_module("tracing::span", log::LevelFilter::Warn);
    if let Ok(filters) = std::env::var("RUST_LOG") {
        b.parse_filters(&filters);
    }
    b.init();
}

// ---- stop on SIGTERM / SIGINT ----

static STOP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

extern "C" fn on_stop_signal(_: libc::c_int) {
    STOP.store(true, std::sync::atomic::Ordering::SeqCst);
}

fn catch_stop_signals() {
    let handler = on_stop_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
    unsafe {
        libc::signal(libc::SIGTERM, handler);
        libc::signal(libc::SIGINT, handler);
    }
}

fn main() {
    let legacy = parse_args();
    init_logging();

    // one service per user: a second one leaves PipeWire and the socket alone
    let _instance = match ipc::InstanceLock::acquire() {
        Ok(lock) => lock,
        Err(ipc::LockError::Running) => {
            // stderr already carries the log, so say it once
            eprintln!("Apricott service is already running");
            std::process::exit(1);
        }
        Err(ipc::LockError::Other(e)) => {
            eprintln!("apricott-service: {e}");
            std::process::exit(1);
        }
    };
    catch_stop_signals();

    // The old bolt-on engine (own ALSA engine + snd-aloop), kept for reference.
    log::info!("Apricott service starting ({})", if legacy { "legacy ALSA engine" } else { "PipeWire session manager" });

    // module definitions; without them a rack can't load, so stop here
    let modules_dir = match apricott_common::paths::assets_dir() {
        Ok(d) => d.join("modules"),
        Err(_) => {
            let msg = format!(
                "can't find Apricott's assets (looked in: {}). Set APRICOTT_DATA_DIR to the assets folder.",
                apricott_common::paths::assets_tried()
            );
            eprintln!("apricott-service: {msg}");
            log::error!("{msg}");
            std::process::exit(1);
        }
    };
    log::info!("assets: {}", modules_dir.parent().unwrap_or(&modules_dir).display());
    log::info!("profiles: {}", apricott_common::profile::profiles_dir().display());
    registry::load_modules(&modules_dir.to_string_lossy());

    let mut state = ServiceState::new();
    state.pipewire_mode = !legacy;

    let pw: Option<pw_routing::PwRouting> = if legacy {
        match engine::thread::EngineHandle::spawn("default", 48000, 256, 2) {
            Ok(handle) => {
                state.engine = Some(handle);
                log::info!("Audio engine started");
            }
            Err(e) => log::error!("Failed to start audio engine: {e}"),
        }
        if let Err(e) = loopback::ensure_snd_aloop_loaded() {
            log::warn!("Could not ensure snd-aloop: {e}");
        }
        if let Some(card_idx) = loopback::find_loopback_card() {
            state.loopback_capture_device = Some(format!("hw:{card_idx},1,0"));
            log::info!("ALSA loopback found: card {card_idx}");
        }
        None
    } else {
        // Devices come from PipeWire once connected.
        state.alsa_playback_devices = with_default(vec![], "Best available output");
        state.alsa_capture_devices = with_default(vec![], "Best available input");
        None
    };

    // Load the default profile, else the last one used, so the patch survives
    // restarts and reboots. One whose file was deleted is skipped.
    let exists = |n: &String| apricott_common::profile::profiles_dir().join(format!("{n}.toml")).exists();
    let startup = apricott_common::profile::get_default_profile()
        .filter(exists)
        .or_else(|| apricott_common::profile::get_active_profile().filter(exists));
    if let Some(name) = startup {
        let path = apricott_common::profile::profiles_dir().join(format!("{name}.toml"));
        if path.exists() {
            match apricott_common::profile::Profile::load_from_file(&path) {
                Ok(prof) => {
                    let missing = state.apply_profile(&prof);
                    state.profile_name = name.clone();
                    state.dirty = false;
                    state.migrate_switch_keys();
                    apricott_common::profile::set_active_profile(&name);
                    if !missing.is_empty() {
                        log::warn!("Missing modules in profile: {:?}", missing);
                    }
                    log::info!("Loaded profile: {name}");
                }
                Err(e) => log::error!("Failed to load profile {name}: {e}"),
            }
        }
    }

    // A rack without the default patch gets it once, visible in the rack.
    state.ensure_default_patch();

    // Start routing only now, so the loaded rack's patch is there from the start.
    let pw = if legacy {
        pw
    } else {
        // Sandbox safety lock: refuse any PipeWire instance but this one.
        let expect_core = std::env::var("APRICOTT_EXPECT_CORE").ok().filter(|s| !s.is_empty());
        let (patch, _) = routing::build_patch(&state.modules, &state.cables, &state.switches_on);
        Some(pw_routing::PwRouting::spawn(expect_core, patch))
    };

    let mut ipc_server = match ipc::IpcServer::bind() {
        Ok(s) => {
            log::info!("IPC server listening on {}", s.socket_path());
            s
        }
        Err(e) => {
            log::error!("Failed to start IPC server: {e}");
            return;
        }
    };

    log::info!("Apricott service running");

    tray::spawn();
    let mut hotkeys = hotkeys::Hotkeys::spawn();
    let mut controls = control::ControlEngine::default();
    let mut scripts = script::ScriptRunner::default();
    let mut sysmon = sysmon::SysMon::default();
    let mut gpumon = gpumon::GpuMon::default();
    let mut decks = streamdeck::Decks::spawn();
    let mut last_meters: Vec<String> = Vec::new();
    let mut fallback_lines: Vec<String> = Vec::new();
    let mut rack_notices: Vec<String> = Vec::new();

    // ---- main loop ----
    loop {
        if STOP.load(std::sync::atomic::Ordering::SeqCst) {
            log::info!("Apricott service stopping");
            drop(ipc_server);
            // exit at once: PipeWire keeps the links up
            std::process::exit(0);
        }

        ipc_server.accept_new(&mut state);

        ipc_server.poll_commands(&mut state);

        if let Some(pw) = &pw {
            // Rack changed -> new patch for the session manager.
            if state.routing_dirty {
                state.routing_dirty = false;
                let (mut patch, notices) = routing::build_patch(&state.modules, &state.cables, &state.switches_on);
                controls.apply_volumes(&state, &mut patch);
                pw.set_patch(patch);
                rack_notices = notices;
                update_notices(&mut state, &rack_notices, &fallback_lines);
            }
            for ev in pw.poll() {
                match ev {
                    Event::Connected { core } => log::info!("routing audio on PipeWire '{core}'"),
                    Event::Devices { playback, capture } => {
                        let conv = |v: Vec<apricott_sm::session::DeviceInfo>| {
                            v.into_iter().map(|d| (d.name, d.description)).collect::<Vec<_>>()
                        };
                        state.alsa_playback_devices = with_default(conv(playback), "Best available output");
                        state.alsa_capture_devices = with_default(conv(capture), "Best available input");
                        state.pending_events.push(ServerMessage::DeviceLists {
                            playback: state.alsa_playback_devices.clone(),
                            capture: state.alsa_capture_devices.clone(),
                        });
                    }
                    Event::InputPorts(map) => {
                        use apricott_common::ipc::{DevicePorts, PortInfo};
                        state.input_ports = map
                            .into_iter()
                            .map(|(device, p)| DevicePorts {
                                device,
                                ports: p.ports.into_iter().map(|c| PortInfo { name: c.name, description: c.description, available: c.available }).collect(),
                                active: p.active,
                            })
                            .collect();
                        state.pending_events.push(ServerMessage::InputPorts { devices: state.input_ports.clone() });
                    }
                    Event::Apps(apps) => {
                        state.apps = apps.into_iter().map(|a| (a.matcher, a.label)).collect();
                        state.pending_events.push(ServerMessage::AppList { apps: state.apps.clone() });
                    }
                    Event::Levels(peaks) => dataprops::on_levels(&mut state, peaks),
                    Event::DeviceStates(map) => {
                        state.dev_info = map
                            .into_iter()
                            .map(|(k, d)| {
                                (k, apricott_common::data::DevInfo { volume: d.volume, mute: d.mute, rate: d.rate, channels: d.channels, format: d.format, card: d.card })
                            })
                            .collect();
                    }
                    Event::Fallback(list) => {
                        fallback_lines = list
                            .into_iter()
                            .map(|(app, dev)| format!("{app}: its device is missing, playing on {dev} for now"))
                            .collect();
                        update_notices(&mut state, &rack_notices, &fallback_lines);
                    }
                }
            }
        } else {
            let statuses = state.poll_engine_status();
            for status in statuses {
                ipc_server.broadcast(status);
            }
        }

        if pw.is_some() {
            state.update_offline();
            // global hotkeys come only from Hotkey Detectors
            let wanted = control::ControlEngine::wanted_keys(&state);
            hotkeys.configure(wanted);
            for (uid, slot, pressed) in hotkeys.poll() {
                controls.key(&mut state, (uid, slot, pressed));
            }
        }

        // Stream Decks: their keys/dials act on the page shown, then they
        // show the current state
        if pw.is_some() {
            for (serial, ev) in decks.poll() {
                deckctl::handle(&mut state, &mut controls, &serial, ev);
            }
            let mods = deckctl::deck_modules(&state);
            decks.set_wanted(mods.iter().map(|(_, c)| c.serial.clone()).filter(|s| !s.is_empty()).collect());
            let connected: std::collections::BTreeSet<String> =
                mods.iter().map(|(_, c)| c.serial.clone()).filter(|s| decks.connected(s)).collect();
            if connected != state.decks_connected {
                state.decks_connected = connected;
            }
            let present: Vec<(String, String, apricott_common::deck::DeckModel)> = decks
                .present()
                .into_iter()
                .filter_map(|(s, k)| Some((s.clone(), format!("{} ({s})", streamdeck::kind_name(k)), streamdeck::model_of(k)?)))
                .collect();
            if present != state.deck_list {
                state.deck_list = present.clone();
                state.pending_events.push(apricott_common::ipc::ServerMessage::DeckList { decks: present });
            }
        }

        // control signals (4-pin cables): act on inputs, run mute fades
        if pw.is_some() {
            if controls.tick(&mut state) {
                state.routing_dirty = true;
            }
            for run in controls.runs.drain(..) {
                command::spawn(run);
            }
            let presses: Vec<u64> = controls.script_presses.drain(..).collect();
            scripts.tick(&mut state, &presses);
            sysmon.tick(&mut state);
            gpumon.tick(&mut state);
            if controls.on != state.detectors_on {
                state.detectors_on = controls.on.clone();
                state.pending_events.push(state.switch_states_msg());
            }
            // live levels only for modules whose data is wired somewhere
            let meters = dataprops::wanted_meters(&state);
            if meters != last_meters {
                last_meters = meters.clone();
                if let Some(pw) = &pw {
                    pw.set_meters(meters);
                }
            }
            // what wired DATA outputs publish, to the GUI (4 times a second)
            if state.data_sent_at.is_none_or(|t| t.elapsed() >= std::time::Duration::from_millis(250)) {
                let entries = dataprops::entries(&state);
                if entries != state.data_sent {
                    state.data_sent = entries.clone();
                    state.pending_events.push(ServerMessage::DataProps { entries });
                }
                state.data_sent_at = Some(std::time::Instant::now());
            }
            for (uid, c) in deckctl::deck_modules(&state) {
                if !c.serial.is_empty() {
                    decks.show(&c.serial, deckctl::view(&state, &controls, uid));
                }
            }
        }

        ipc_server.broadcast_pending(&mut state);

        state.check_autosave();

        // 10 ms = 100 Hz service tick
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

fn update_notices(state: &mut ServiceState, rack: &[String], fallback: &[String]) {
    let lines: Vec<String> = rack.iter().chain(fallback).cloned().collect();
    if lines != state.notices {
        for l in &lines {
            log::warn!("notice: {l}");
        }
        state.notices = lines.clone();
        state.pending_events.push(ServerMessage::RoutingNotices { lines });
    }
}
