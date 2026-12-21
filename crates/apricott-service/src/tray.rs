//! Tray icon. Clicking it opens the rack.

use std::process::Command;

const PATH: &str = "/StatusNotifierItem";
const WATCHER: &str = "org.kde.StatusNotifierWatcher";

struct Item;

#[zbus::interface(name = "org.kde.StatusNotifierItem")]
impl Item {
    #[zbus(property)]
    fn category(&self) -> &str {
        "Hardware"
    }
    #[zbus(property)]
    fn id(&self) -> &str {
        "apricott"
    }
    #[zbus(property)]
    fn title(&self) -> &str {
        "Apricott"
    }
    #[zbus(property)]
    fn status(&self) -> &str {
        "Active"
    }
    #[zbus(property)]
    fn icon_name(&self) -> &str {
        "apricott"
    }
    #[zbus(property)]
    fn icon_theme_path(&self) -> String {
        std::env::var("HOME").map(|h| format!("{h}/.local/share/icons")).unwrap_or_default()
    }
    #[zbus(property)]
    fn item_is_menu(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn tool_tip(&self) -> (String, Vec<(i32, i32, Vec<u8>)>, String, String) {
        ("apricott".into(), Vec::new(), "Apricott".into(), "Audio router is running. Click to open the rack.".into())
    }

    fn activate(&self, _x: i32, _y: i32) {
        open_gui();
    }
    fn secondary_activate(&self, _x: i32, _y: i32) {
        open_gui();
    }
    fn context_menu(&self, _x: i32, _y: i32) {
        open_gui();
    }
    fn scroll(&self, _delta: i32, _orientation: &str) {}
}

// Open the rack unless it's already open. It runs in its own systemd scope,
// so restarting the service never closes it.
fn open_gui() {
    let running = Command::new("pgrep").args(["-x", "apricott-gui"]).status().is_ok_and(|s| s.success());
    if running {
        log::info!("tray: the rack is already open");
        return;
    }
    let gui = gui_binary();
    let mut cmd = Command::new("systemd-run");
    // At boot the service can start before the session hands its display vars
    // to systemd. A scope inherits our environment, so take the session's
    // current values first.
    for (k, v) in session_display_env() {
        cmd.env(k, v);
    }
    let r = cmd
        .args(["--user", "--scope", "--collect", "--quiet", "--unit"])
        .arg(format!("apricott-gui-{}", now_ms()))
        .arg(&gui)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn();
    match r {
        Ok(mut child) => {
            // reap it in the background; the scope keeps running on its own
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            log::info!("tray: opening the rack");
        }
        Err(e) => log::error!("tray: can't open the rack: {e}"),
    }
}

// apricott-gui next to this binary, else from PATH.
fn gui_binary() -> std::path::PathBuf {
    let beside = std::env::current_exe().ok().and_then(|e| e.parent().map(|d| d.join("apricott-gui")));
    match beside {
        Some(p) if p.is_file() => p,
        _ => "apricott-gui".into(),
    }
}

// Display and session vars from the systemd user manager as they are now.
pub(crate) fn session_display_env() -> Vec<(String, String)> {
    const KEYS: &[&str] = &[
        "WAYLAND_DISPLAY",
        "DISPLAY",
        "XAUTHORITY",
        "XDG_CURRENT_DESKTOP",
        "XDG_SESSION_TYPE",
        "XDG_SESSION_DESKTOP",
        "DESKTOP_SESSION",
        "QT_QPA_PLATFORMTHEME",
    ];
    let Ok(out) = Command::new("systemctl").args(["--user", "show-environment"]).output() else {
        return Vec::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.split_once('='))
        .filter(|(k, _)| KEYS.contains(k))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

pub fn spawn() {
    std::thread::Builder::new()
        .name("apricott-tray".into())
        .spawn(|| {
            if let Err(e) = run() {
                log::error!("tray icon unavailable: {e}");
            }
        })
        .ok();
}

fn run() -> zbus::Result<()> {
    let name = format!("org.kde.StatusNotifierItem-{}-1", std::process::id());
    let conn = zbus::blocking::connection::Builder::session()?.name(name.as_str())?.serve_at(PATH, Item)?.build()?;
    let dbus = zbus::blocking::fdo::DBusProxy::new(&conn)?;
    let register = || {
        let r: zbus::Result<()> = conn.call_method(Some(WATCHER), "/StatusNotifierWatcher", Some(WATCHER), "RegisterStatusNotifierItem", &(name.as_str(),)).map(|_| ());
        match r {
            Ok(()) => log::info!("tray icon shown"),
            Err(e) => log::info!("tray not up yet ({e}); waiting for it"),
        }
    };
    let changes = dbus.receive_name_owner_changed()?;
    register();
    for sig in changes {
        let Ok(a) = sig.args() else { continue };
        if a.name().as_str() == WATCHER && a.new_owner().is_some() {
            register();
        }
    }
    Ok(())
}
