use std::time::Instant;

use eframe::CreationContext;
use apricott_common::ipc::ServerMessage;
use crate::art;
use crate::ipc_client::IpcClient;
use crate::registry;
use crate::state::AppState;
use crate::sprite::SpriteCache;
use crate::ui;

pub struct ApricottApp {
    pub state: AppState,
    pub last_frame_instant: Option<Instant>,
    pub retry_timer: f32,
    /// Test aid: APRICOTT_GUI_SCREENSHOT=<file.png> saves a screenshot and exits.
    pub screenshot: Option<(std::path::PathBuf, u32)>,
}

impl ApricottApp {
    pub fn new(cc: &CreationContext) -> Self {
        let assets_error = match apricott_common::paths::assets_dir() {
            Ok(d) => {
                log::info!("assets: {}", d.display());
                None
            }
            Err(_) => {
                let tried = apricott_common::paths::assets_tried();
                log::error!("can't find Apricott's assets (looked in: {tried})");
                Some(tried)
            }
        };
        registry::load_modules(&apricott_common::paths::asset("modules").to_string_lossy());

        let sprites = SpriteCache::load(&cc.egui_ctx);
        install_note_fonts(&cc.egui_ctx);

        let mut state = AppState::new(sprites);
        // test aid: APRICOTT_GUI_OPEN_CATALOG=1 starts with the catalog open
        if std::env::var("APRICOTT_GUI_OPEN_CATALOG").is_ok_and(|v| v == "1") {
            state.catalog_open = true;
            state.catalog_anim_t = 1.0;
            state.catalog_search = std::env::var("APRICOTT_GUI_CATALOG_SEARCH").unwrap_or_default();
        }
        // test aid: APRICOTT_GUI_ZOOM=<factor> sets the starting zoom
        if let Some(z) = std::env::var("APRICOTT_GUI_ZOOM").ok().and_then(|v| v.parse::<f32>().ok()) {
            state.rack_zoom = z;
            state.zoom_target = z;
            state.fit_view_pending = false;
        }
        // art missing counts as an assets error
        state.assets_error = assets_error.or_else(|| art::missing().map(String::from));

        // without assets the rack can't show modules: don't touch the service
        if state.assets_error.is_none() {
            match IpcClient::connect() {
                Ok(client) => {
                    state.ipc = Some(client);
                    log::info!("Connected to apricott-service");
                }
                Err(e) => {
                    log::warn!("Service not running: {e}");
                }
            }
        }

        Self {
            state,
            last_frame_instant: None,
            retry_timer: 0.0,
            screenshot: std::env::var_os("APRICOTT_GUI_SCREENSHOT").map(|p| (p.into(), 0)),
        }
    }

    fn handle_server_message(&mut self, msg: ServerMessage) {
        match msg {
            ServerMessage::FullState {
                rack_cols,
                rack_rows,
                modules,
                cables,
                profile_name,
                playback_devices,
                capture_devices,
                decor,
            } => {
                // first rack this session: fit it in the window
                if self.state.fit_view_pending {
                    self.state.fit_view_pending = false;
                    self.state.fit_view_next_frame = true;
                }
                self.state.apply_full_state(
                    rack_cols,
                    rack_rows,
                    &modules,
                    &cables,
                    profile_name,
                    playback_devices,
                    capture_devices,
                    &decor,
                );
            }
            ServerMessage::Levels { .. } => {}
            ServerMessage::ProfileLoaded { name, missing_modules } => {
                self.state.profile_name = name;
                if !missing_modules.is_empty() {
                    self.state.profile_warning = Some(missing_modules);
                }
            }
            ServerMessage::ProfileList { names } => {
                self.state.profile_list = names;
            }
            ServerMessage::DeviceLists { playback, capture } => {
                self.state.alsa_playback_devices = playback;
                self.state.alsa_capture_devices = capture;
            }
            ServerMessage::AppList { apps } => {
                self.state.app_list = apps;
            }
            ServerMessage::InputPorts { devices } => {
                self.state.input_ports = devices;
            }
            ServerMessage::SwitchStates { on } => {
                self.state.switches_on = on.into_iter().collect();
            }
            ServerMessage::DataProps { entries } => {
                self.state.data_props = entries.into_iter().collect();
            }
            ServerMessage::DeckList { decks } => {
                self.state.deck_list = decks;
            }
            ServerMessage::DeviceChanged { uid, device_name } => {
                if let Some(m) = self.state.modules.values_mut().find(|m| m.uid == uid) {
                    m.device_name = device_name;
                }
            }
            ServerMessage::OfflineModules { uids } => {
                self.state.offline = uids.into_iter().collect();
            }
            ServerMessage::RoutingNotices { lines } => {
                self.state.routing_notices = lines;
            }
            ServerMessage::Error { message } => {
                log::error!("Service error: {message}");
            }
            // already applied locally
            _ => {}
        }
    }
}

// Extra sticky-note fonts, if installed. Each falls back to the defaults
// for missing glyphs.
fn install_note_fonts(ctx: &egui::Context) {
    const EXTRA: [(&str, &str); 5] = [
        // bundled (assets/fonts, SIL OFL): the notes' default handwriting
        (crate::decor::HANDWRITING, "fonts/PatrickHand-Regular.ttf"),
        ("DejaVu Sans", "/usr/share/fonts/TTF/DejaVuSans.ttf"),
        ("DejaVu Serif", "/usr/share/fonts/TTF/DejaVuSerif.ttf"),
        ("Liberation Serif", "/usr/share/fonts/liberation/LiberationSerif-Regular.ttf"),
        ("JetBrains Mono", "/usr/share/fonts/TTF/JetBrainsMonoNerdFont-Regular.ttf"),
    ];
    let mut fonts = egui::FontDefinitions::default();
    let fallback = fonts.families.get(&egui::FontFamily::Proportional).cloned().unwrap_or_default();
    let mut loaded = Vec::new();
    for (name, path) in EXTRA {
        // relative: one of ours, in the assets dir
        let path = if path.starts_with('/') { path.into() } else { apricott_common::paths::asset(path) };
        let Ok(bytes) = std::fs::read(&path) else { continue };
        fonts.font_data.insert(name.to_string(), std::sync::Arc::new(egui::FontData::from_owned(bytes)));
        let mut list = vec![name.to_string()];
        list.extend(fallback.iter().cloned());
        fonts.families.insert(egui::FontFamily::Name(name.into()), list);
        loaded.push(name.to_string());
    }
    if !loaded.is_empty() {
        ctx.set_fonts(fonts);
    }
    let _ = crate::decor::NOTE_FONTS.set(loaded);
}

impl ApricottApp {
    fn screenshot_for_tests(&mut self, ctx: &egui::Context) {
        let Some((path, frames)) = self.screenshot.as_mut() else { return };
        *frames += 1;
        if *frames == 120 {
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
        }
        let shot = ctx.input(|i| {
            i.raw.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        if let Some(img) = shot {
            let [w, h] = img.size;
            let bytes: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
            if let Some(buf) = image::RgbaImage::from_raw(w as u32, h as u32, bytes) {
                match buf.save(&*path) {
                    Ok(()) => log::info!("screenshot saved to {}", path.display()),
                    Err(e) => log::error!("screenshot failed: {e}"),
                }
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

/// egui 0.31 inserts an input-method commit only when the cursor is still where
/// the input-method session began. IBus on Wayland starts the session once and
/// then sends every typed key as a bare commit, so only the first letter of a
/// name landed. A commit is just the text to insert (over the selected preedit
/// text, while composing), so pass it on as plain text, unless the same text
/// already came as a key's text this frame.
pub(crate) fn ime_commits_as_text(events: &mut [egui::Event]) {
    let texts: Vec<String> = events.iter().filter_map(|e| if let egui::Event::Text(t) = e { Some(t.clone()) } else { None }).collect();
    for e in events.iter_mut() {
        if let egui::Event::Ime(egui::ImeEvent::Commit(t)) = e {
            if !t.is_empty() && t != "\n" && t != "\r" && !texts.contains(t) {
                *e = egui::Event::Text(std::mem::take(t));
            }
        }
    }
}

impl eframe::App for ApricottApp {
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        ime_commits_as_text(&mut raw_input.events);
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let now = Instant::now();
        self.state.frame_dt = self
            .last_frame_instant
            .map(|prev| now.duration_since(prev).as_secs_f32())
            .unwrap_or(1.0 / 60.0)
            .min(1.0 / 30.0);
        self.last_frame_instant = Some(now);

        let messages: Vec<ServerMessage> = self
            .state
            .ipc
            .as_mut()
            .map(|ipc| ipc.poll())
            .unwrap_or_default();

        for msg in messages {
            self.handle_server_message(msg);
        }

        if self.state.ipc.as_ref().is_some_and(|c| c.is_closed()) {
            log::warn!("Lost the connection to apricott-service; reconnecting");
            self.state.ipc = None;
            self.retry_timer = 0.5;
        }

        if self.state.assets_error.is_some() {
            ui::assets_missing(ctx, &self.state);
            if self.screenshot.is_some() {
                ctx.request_repaint();
                self.screenshot_for_tests(ctx);
            }
            return;
        }

        if self.state.ipc.is_none() {
            self.retry_timer -= self.state.frame_dt;
            if self.retry_timer <= 0.0 {
                self.retry_timer = 2.0;
                if let Ok(client) = IpcClient::connect() {
                    self.state.ipc = Some(client);
                    log::info!("Reconnected to apricott-service");
                }
            }
        }

        ui::draw(ctx, &mut self.state);
        ctx.request_repaint();
        self.screenshot_for_tests(ctx);
    }
}
