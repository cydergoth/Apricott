//! Global hotkeys through KDE's kglobalaccel, so they work while a game has focus.

use std::collections::BTreeMap;
use std::sync::mpsc;

const COMPONENT: &str = "apricott";

/// A module's hotkey: (module uid, key slot).
pub type KeyRef = (u64, u8);
/// A key event: (module uid, key slot, pressed?).
pub type KeyEvent = (u64, u8, bool);

/// What the registration thread is asked to do.
enum Cmd {
    /// These are the shortcuts wanted now.
    Configure(BTreeMap<KeyRef, String>),
    /// kglobalaccel restarted (it lives in KWin, so a KWin restart does it) and
    /// forgot that we're present: register everything again.
    Reregister,
}

pub struct Hotkeys {
    config_tx: mpsc::Sender<Cmd>,
    events: mpsc::Receiver<KeyEvent>,
    last: BTreeMap<KeyRef, String>,
}

impl Hotkeys {
    pub fn spawn() -> Self {
        let (config_tx, config_rx) = mpsc::channel::<Cmd>();
        let (ev_tx, events) = mpsc::channel();
        let restart_tx = config_tx.clone();
        std::thread::Builder::new()
            .name("apricott-hotkeys".into())
            .spawn(move || {
                if let Err(e) = run(config_rx, restart_tx, ev_tx) {
                    log::error!("global hotkeys unavailable: {e}");
                }
            })
            .ok();
        Hotkeys { config_tx, events, last: BTreeMap::new() }
    }

    /// Wanted shortcuts: (module uid, slot) -> key combo ("Ctrl+Shift+F").
    pub fn configure(&mut self, wanted: BTreeMap<KeyRef, String>) {
        if wanted != self.last {
            self.last = wanted.clone();
            let _ = self.config_tx.send(Cmd::Configure(wanted));
        }
    }

    pub fn poll(&self) -> Vec<KeyEvent> {
        self.events.try_iter().collect()
    }
}

// Slot 0 keeps the "switch-<uid>" name so shortcuts already set still work.
fn action(k: KeyRef) -> String {
    if k.1 == 0 {
        format!("switch-{}", k.0)
    } else {
        format!("key-{}-{}", k.0, k.1)
    }
}

fn parse_action(a: &str) -> Option<KeyRef> {
    if let Some(u) = a.strip_prefix("switch-") {
        return Some((u.parse().ok()?, 0));
    }
    let (u, slot) = a.strip_prefix("key-")?.split_once('-')?;
    Some((u.parse().ok()?, slot.parse().ok()?))
}

fn action_id(k: KeyRef) -> Vec<String> {
    let what = if k.1 == 0 { format!("Apricott {}", k.0) } else { format!("Apricott {} key {}", k.0, k.1 + 1) };
    vec![COMPONENT.into(), action(k), "Apricott".into(), what]
}

fn run(config_rx: mpsc::Receiver<Cmd>, restart_tx: mpsc::Sender<Cmd>, ev_tx: mpsc::Sender<KeyEvent>) -> zbus::Result<()> {
    let conn = zbus::blocking::Connection::session()?;
    let accel = zbus::blocking::Proxy::new(&conn, "org.kde.kglobalaccel", "/kglobalaccel", "org.kde.KGlobalAccel")?;

    // watcher: a new owner of org.kde.kglobalaccel means it restarted and lost our registrations
    let watch_conn = conn.clone();
    std::thread::Builder::new()
        .name("apricott-hotkey-owner".into())
        .spawn(move || {
            let rule = match zbus::MatchRule::builder()
                .msg_type(zbus::message::Type::Signal)
                .sender("org.freedesktop.DBus")
                .and_then(|b| b.interface("org.freedesktop.DBus"))
                .and_then(|b| b.member("NameOwnerChanged"))
                .and_then(|b| b.add_arg("org.kde.kglobalaccel"))
            {
                Ok(b) => b.build(),
                Err(e) => return log::error!("kglobalaccel watch rule: {e}"),
            };
            let iter = match zbus::blocking::MessageIterator::for_match_rule(rule, &watch_conn, Some(8)) {
                Ok(i) => i,
                Err(e) => return log::error!("kglobalaccel watcher: {e}"),
            };
            for msg in iter.flatten() {
                let Ok((_name, _old, new)) = msg.body().deserialize::<(String, String, String)>() else { continue };
                if !new.is_empty() {
                    log::info!("kglobalaccel restarted; registering hotkeys again");
                    if restart_tx.send(Cmd::Reregister).is_err() {
                        return;
                    }
                }
            }
        })
        .ok();

    // listener: press/release signals of our component
    let listen_conn = conn.clone();
    std::thread::Builder::new()
        .name("apricott-hotkey-events".into())
        .spawn(move || {
            let rule = match zbus::MatchRule::builder()
                .msg_type(zbus::message::Type::Signal)
                .interface("org.kde.kglobalaccel.Component")
                .and_then(|b| b.path(format!("/component/{COMPONENT}")))
            {
                Ok(b) => b.build(),
                Err(e) => return log::error!("hotkey match rule: {e}"),
            };
            let iter = match zbus::blocking::MessageIterator::for_match_rule(rule, &listen_conn, Some(64)) {
                Ok(i) => i,
                Err(e) => return log::error!("hotkey listener: {e}"),
            };
            for msg in iter.flatten() {
                let header = msg.header();
                let pressed = match header.member().map(|m| m.as_str()) {
                    Some("globalShortcutPressed") => true,
                    Some("globalShortcutReleased") => false,
                    _ => continue,
                };
                let Ok((_component, action, _ts)) = msg.body().deserialize::<(String, String, i64)>() else { continue };
                if let Some((uid, slot)) = parse_action(&action) {
                    let _ = ev_tx.send((uid, slot, pressed));
                }
            }
        })
        .ok();

    let mut registered: BTreeMap<KeyRef, String> = BTreeMap::new();
    let mut wanted: BTreeMap<KeyRef, String> = BTreeMap::new();
    for cmd in config_rx {
        match cmd {
            Cmd::Configure(w) => {
                for (uid, _) in registered.iter().filter(|(u, c)| w.get(u) != Some(c)) {
                    let _: zbus::Result<bool> = accel.call("unregister", &(COMPONENT, action(*uid)));
                }
                registered.retain(|u, c| w.get(u) == Some(c));
                wanted = w;
            }
            // the new kglobalaccel knows none of ours as present
            Cmd::Reregister => registered.clear(),
        }
        for (uid, combo) in &wanted {
            if registered.contains_key(uid) {
                continue;
            }
            let Some(codes) = qt_keys(combo) else {
                log::warn!("module {uid:?}: can't use key '{combo}'");
                continue;
            };
            let id = action_id(*uid);
            let r: zbus::Result<()> = accel.call("doRegister", &(id.clone(),));
            // flags SetPresent (2) | NoAutoloading (4): use our keys, not remembered ones.
            // kglobalaccel drops each key another shortcut holds and returns the rest.
            let set: zbus::Result<Vec<i32>> = accel.call("setShortcut", &(id, codes.clone(), 6u32));
            match (r, set) {
                (Ok(()), Ok(got)) if codes.iter().any(|c| got.contains(c)) => {
                    log::info!("hotkey {combo} -> module {uid:?}");
                    for c in codes.iter().filter(|c| !got.contains(c)) {
                        log::warn!("hotkey {combo} for module {uid:?}: {} is taken by another shortcut", key_label(*c));
                    }
                    registered.insert(*uid, combo.clone());
                }
                (Ok(()), Ok(_)) => log::warn!("hotkey {combo} for module {uid:?} is already taken by another shortcut"),
                (a, b) => log::error!("registering hotkey {combo}: {:?} {:?}", a.err(), b.err()),
            }
        }
    }
    Ok(())
}

// Qt key codes are modifier bits | key; this masks the key.
const QT_KEY_MASK: i32 = 0x01FF_FFFF;

// The F13-F18 keys under the default XKB rules (inet(evdev)) don't produce
// F13-F18 keysyms but XF86Tools and XF86Launch5-9, which Qt, and so KWin,
// calls Tools and Launch (5)-(9). With the fkeys:basic_13-24 option they stay
// F13-F18. Remappers (input-remapper, OpenRazer macro keys) emit the evdev
// key, so the keymap decides the same way. The GUI records the physical key,
// so a captured "F18" has to be registered as both.
// (F key, the key it arrives as by default, Qt's name for that key)
const FKEY_ALIASES: [(i32, i32, &str); 6] = [
    (0x0100_003C, 0x0100_00F1, "Tools"),      // F13: XF86Tools
    (0x0100_003D, 0x0100_00A7, "Launch (5)"), // F14: XF86Launch5
    (0x0100_003E, 0x0100_00A8, "Launch (6)"), // F15: XF86Launch6
    (0x0100_003F, 0x0100_00A9, "Launch (7)"), // F16: XF86Launch7
    (0x0100_0040, 0x0100_00AA, "Launch (8)"), // F17: XF86Launch8
    (0x0100_0041, 0x0100_00AB, "Launch (9)"), // F18: XF86Launch9
];
// F19-F24 aren't aliased: F20-F23 arrive as mic mute and touchpad keys, and
// taking those would break them.

/// A key combo as every Qt key code the same keys can arrive as: the combo
/// itself first, then F13-F18's default-keymap names with the same modifiers.
pub fn qt_keys(combo: &str) -> Option<Vec<i32>> {
    let code = qt_key(combo)?;
    let (mods, key) = (code & !QT_KEY_MASK, code & QT_KEY_MASK);
    let mut codes = vec![code];
    codes.extend(FKEY_ALIASES.iter().filter(|(f, _, _)| *f == key).map(|(_, alias, _)| mods | alias));
    Some(codes)
}

// A key code's name in log lines: the alias's name, or the code.
fn key_label(code: i32) -> String {
    let key = code & QT_KEY_MASK;
    match FKEY_ALIASES.iter().find(|(_, alias, _)| *alias == key) {
        Some((_, _, name)) if code == key => (*name).to_string(),
        Some((_, _, name)) => format!("{name} (with modifiers)"),
        None => format!("key {code:#x}"),
    }
}

/// A key combo ("Ctrl+Shift+F", "F9", "Alt+Space") as a Qt key code.
pub fn qt_key(combo: &str) -> Option<i32> {
    let mut code: i32 = 0;
    let mut key: Option<i32> = None;
    for part in combo.split('+').map(str::trim).filter(|p| !p.is_empty()) {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => code |= 0x0400_0000,
            "shift" => code |= 0x0200_0000,
            "alt" => code |= 0x0800_0000,
            "meta" | "super" | "win" => code |= 0x1000_0000,
            k => {
                let named = match k {
                    "space" => Some(0x20),
                    "escape" | "esc" => Some(0x0100_0000),
                    "tab" => Some(0x0100_0001),
                    "backspace" => Some(0x0100_0003),
                    "enter" | "return" => Some(0x0100_0004),
                    "insert" => Some(0x0100_0006),
                    "delete" => Some(0x0100_0007),
                    "pause" => Some(0x0100_0008),
                    "home" => Some(0x0100_0010),
                    "end" => Some(0x0100_0011),
                    "left" | "arrowleft" => Some(0x0100_0012),
                    "up" | "arrowup" => Some(0x0100_0013),
                    "right" | "arrowright" => Some(0x0100_0014),
                    "down" | "arrowdown" => Some(0x0100_0015),
                    "pageup" => Some(0x0100_0016),
                    "pagedown" => Some(0x0100_0017),
                    "scrolllock" => Some(0x0100_0026),
                    _ => None,
                };
                key = named.or_else(|| {
                    if let Some(n) = k.strip_prefix('f').and_then(|n| n.parse::<i32>().ok()).filter(|n| (1..=35).contains(n)) {
                        return Some(0x0100_0030 + n - 1);
                    }
                    let mut chars = k.chars();
                    match (chars.next(), chars.next()) {
                        (Some(c), None) if c.is_ascii_alphanumeric() => Some(c.to_ascii_uppercase() as i32),
                        _ => None,
                    }
                });
                key?;
            }
        }
    }
    Some(code | key?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn combos_become_qt_key_codes() {
        assert_eq!(qt_key("F9"), Some(0x0100_0038));
        assert_eq!(qt_key("Ctrl+Shift+F"), Some(0x0600_0046));
        assert_eq!(qt_key("Alt+Space"), Some(0x0800_0020));
        assert_eq!(qt_key("Ctrl+"), None);
        assert_eq!(qt_key("Ctrl+Whatever"), None);
    }

    #[test]
    fn f13_to_f18_also_register_their_default_keymap_keys() {
        // values checked against QXkbCommon::keysymToQtKey in Qt 6
        assert_eq!(qt_keys("F13"), Some(vec![0x0100_003C, 0x0100_00F1]));
        assert_eq!(qt_keys("F18"), Some(vec![0x0100_0041, 0x0100_00AB]));
        // modifiers carry over to the alias
        assert_eq!(qt_keys("Ctrl+Shift+F14"), Some(vec![0x0700_003D, 0x0700_00A7]));
        // other keys stay single
        assert_eq!(qt_keys("F12"), Some(vec![0x0100_003B]));
        assert_eq!(qt_keys("F19"), Some(vec![0x0100_0042]));
        assert_eq!(qt_keys("Ctrl+"), None);
        assert_eq!(key_label(0x0100_00AB), "Launch (9)");
        assert_eq!(key_label(0x0500_00F1), "Tools (with modifiers)");
    }

    #[test]
    fn action_names_round_trip() {
        for k in [(5u64, 0u8), (77, 2)] {
            assert_eq!(parse_action(&action(k)), Some(k));
        }
        assert_eq!(action((5, 0)), "switch-5");
    }
}
