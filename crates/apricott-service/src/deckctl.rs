//! Stream Deck <-> the rack: deck input acts on the page shown, and the deck shows that page.

use apricott_common::data;
use apricott_common::deck::{self, DeckCfg, KeyMode, PageCfg};
use apricott_common::module::AudioKind;
use apricott_common::control;

use crate::control::ControlEngine;
use crate::service_state::ServiceState;
use crate::streamdeck::{DeckEvent, DeckView, KeyView, SectionView};

/// Stream Deck modules (any model): (uid, settings).
pub fn deck_modules(state: &ServiceState) -> Vec<(u64, DeckCfg)> {
    let mut v: Vec<(u64, [i32; 2], DeckCfg)> = state
        .modules
        .values()
        .filter(|m| m.audio_kind == AudioKind::StreamDeck)
        .map(|m| (m.uid, m.pos, DeckCfg::parse(&m.device_name)))
        .collect();
    v.sort_by_key(|(_, p, _)| (p[1], p[0]));
    v.into_iter().map(|(u, _, c)| (u, c)).collect()
}

/// Pages wired (DECK input) to the Stream Deck module `deck_uid`.
pub fn pages_of(state: &ServiceState, deck_uid: u64) -> Vec<(u64, [i32; 2])> {
    state
        .modules
        .values()
        .filter(|m| m.audio_kind == AudioKind::DeckPage)
        .filter(|m| {
            let Some(j) = m.jacks.iter().find(|j| j.jack_id_num == deck::DECK_IN) else { return false };
            state
                .cables
                .values()
                .find(|c| c.to_jack == j.id)
                .and_then(|c| state.jacks.get(c.from_jack))
                .and_then(|f| state.modules.get(f.module_id))
                .is_some_and(|src| src.uid == deck_uid)
        })
        .map(|m| (m.uid, m.pos))
        .collect()
}

// A Stream Deck module, its settings and the page it shows.
fn deck_and_page(state: &ServiceState, deck_uid: u64) -> Option<(u64, DeckCfg, Option<u64>)> {
    let cfg = deck_modules(state).into_iter().find(|(u, _)| *u == deck_uid)?.1;
    let page = deck::current_page(cfg.page, &pages_of(state, deck_uid));
    Some((deck_uid, cfg, page))
}

fn page_cfg(state: &ServiceState, uid: u64) -> Option<PageCfg> {
    state.module_by_uid(uid).and_then(|id| state.modules.get(id)).map(|m| PageCfg::parse(&m.device_name))
}

// A page's settings and its (keys, dials), which depend on the page module.
fn page_info(state: &ServiceState, uid: u64) -> Option<(PageCfg, usize, usize)> {
    let m = state.module_by_uid(uid).and_then(|id| state.modules.get(id))?;
    let (keys, dials) = deck::page_size(m.jacks.iter().map(|j| j.jack_id_num));
    Some((PageCfg::parse(&m.device_name), keys, dials))
}

/// Input from the deck with this serial.
pub fn handle(state: &mut ServiceState, ctl: &mut ControlEngine, serial: &str, ev: DeckEvent) {
    let Some(deck_uid) = deck_modules(state).into_iter().find(|(_, c)| c.serial == serial).map(|(u, _)| u) else { return };
    let Some((deck_uid, mut dcfg, Some(page))) = deck_and_page(state, deck_uid) else { return };
    let Some((mut p, keys, dials)) = page_info(state, page) else { return };
    let orig = p.clone();
    match ev {
        DeckEvent::KeyDown(k) if (k as usize) < keys => {
            let n = deck::key_jack(k as usize);
            let key = &mut p.keys[k as usize];
            match key.mode {
                KeyMode::Push => {
                    ctl.deck_held.insert((page, n));
                }
                KeyMode::Toggle => key.on = !key.on,
                KeyMode::Page => {
                    ctl.deck_held.insert((page, n));
                    if key.target != 0 && pages_of(state, deck_uid).iter().any(|(u, _)| *u == key.target) {
                        dcfg.page = key.target;
                        state.set_module_state(deck_uid, dcfg.to_json());
                    }
                }
            }
        }
        DeckEvent::KeyUp(k) => {
            // released on whatever page it was pressed on
            let n = deck::key_jack(k as usize);
            ctl.deck_held.retain(|(_, j)| *j != n);
        }
        DeckEvent::DialTurn(d, n) if (d as usize) < dials => p.dials[d as usize].turn(n as i32),
        DeckEvent::DialDown(d) if (d as usize) < dials => {
            ctl.deck_held.insert((page, deck::PRESS_OUT + d));
            let dial = &mut p.dials[d as usize];
            if dial.press_toggle {
                dial.press_on = !dial.press_on;
            }
            if p.dials[d as usize].reset_on_press {
                p.dials[d as usize].value = 0.0;
            }
        }
        DeckEvent::DialUp(d) => {
            let n = deck::PRESS_OUT + d;
            ctl.deck_held.retain(|(_, j)| *j != n);
        }
        // a tap on a two-view section switches its view
        DeckEvent::StripTap(i) if (i as usize) < dials && p.strip[i as usize].two => {
            let st = &mut p.strip[i as usize];
            st.view = 1 - st.view.min(1);
        }
        _ => {}
    }
    if p != orig {
        state.set_module_state(page, p.to_json());
    }
}

// Properties of whatever is wired into a page's input jack `num`: a module's
// DATA port or a board column's own output.
fn wired_props(state: &ServiceState, page: u64, num: u8) -> Option<Vec<data::Prop>> {
    let to = state.jack_at((page, num))?;
    let from = state.cables.values().find(|c| c.to_jack == to)?.from_jack;
    let src = state.jacks.get(from).and_then(|j| state.modules.get(j.module_id))?;
    let jack = src.jacks.iter().find(|j| j.id == from)?.jack_id_num;
    Some(crate::dataprops::props(state, src.uid, jack))
}

/// What the deck of Stream Deck module `deck_uid` shows.
pub fn view(state: &ServiceState, ctl: &ControlEngine, deck_uid: u64) -> DeckView {
    let blank = |msg: &str| DeckView {
        keys: vec![KeyView::default(); deck::KEYS],
        strip: vec![
            SectionView { title: "APRICOTT".into(), value: msg.into(), level: None, on: None, marker: None, view: None },
            SectionView::default(),
            SectionView::default(),
            SectionView::default(),
        ],
        brightness: 40,
        notice: Some(msg.into()).filter(|m: &String| !m.is_empty()),
    };
    let Some((_, dcfg, page)) = deck_and_page(state, deck_uid) else { return blank("No deck module") };
    let Some(page) = page else { return DeckView { brightness: dcfg.brightness, ..blank("Wire a page") } };
    let Some((p, nkeys, ndials)) = page_info(state, page) else { return blank("") };
    let keys = p
        .keys
        .iter()
        .take(nkeys)
        .enumerate()
        .map(|(i, k)| {
            let held = ctl.deck_held.contains(&(page, deck::key_jack(i)));
            let target_name = || page_cfg(state, k.target).map(|t| t.name).unwrap_or_default();
            let label = if !k.label.is_empty() {
                k.label.clone()
            } else if k.mode == KeyMode::Page {
                target_name()
            } else {
                String::new()
            };
            // what's wired into the key's DATA input, if anything
            let info = wired_props(state, page, deck::key_info_jack(i)).map(|props| {
                let ki = &p.key_info[i];
                match props.iter().find(|x| x.id == ki.prop).or_else(|| props.first()) {
                    Some(x) => SectionView {
                        title: if ki.tag || x.short.is_empty() { x.label.clone() } else { x.short.clone() },
                        value: x.value.clone(),
                        level: x.level,
                        on: x.on,
                        marker: x.marker,
                        view: None,
                    },
                    None => SectionView::default(),
                }
            });
            KeyView {
                label,
                on: if k.mode == KeyMode::Toggle { k.on } else { held },
                page: k.mode == KeyMode::Page,
                current: false,
                info,
            }
        })
        .collect();
    let strip = (0..ndials)
        .map(|i| {
            let d = &p.dials[i];
            match wired_props(state, page, deck::STRIP_IN + i as u8) {
                Some(props) => {
                    let want = p.strip[i].shown();
                    match props.iter().find(|x| x.id == want).or_else(|| props.first()) {
                        Some(x) => SectionView {
                            title: if p.strip[i].tag || x.short.is_empty() { x.label.clone() } else { x.short.clone() },
                            value: x.value.clone(),
                            level: x.level,
                            on: x.on,
                            marker: x.marker,
                            view: p.strip[i].two.then_some(p.strip[i].view.min(1)),
                        },
                        None => SectionView::default(),
                    }
                }
                None => SectionView {
                    title: if d.label.is_empty() { format!("DIAL {}", i + 1) } else { d.label.clone() },
                    value: control::value_text(d.value),
                    level: Some(control::composite_to_pos(d.value)),
                    on: None,
                    marker: None,
                    view: None,
                },
            }
        })
        .collect();
    DeckView { keys, strip, brightness: dcfg.brightness, notice: None }
}


#[cfg(test)]
mod tests {
    use super::*;
    use apricott_common::module::new_uid;

    fn setup() -> (ServiceState, ControlEngine) {
        crate::registry::load_modules(concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/modules"));
        (ServiceState::new(), ControlEngine::default())
    }

    fn add(s: &mut ServiceState, ty: &str, x: i32, y: i32) -> u64 {
        let uid = new_uid();
        s.add_module_placed(ty, uid, [x, y]).unwrap_or_else(|e| panic!("{ty}: {e}"));
        uid
    }

    fn cable(s: &mut ServiceState, from: (u64, u8), to: (u64, u8)) -> bool {
        let (f, t) = (s.jack_at(from).unwrap(), s.jack_at(to).unwrap());
        s.connect(f, t, 0).is_some()
    }

    fn cfg(s: &ServiceState, uid: u64) -> String {
        s.modules[s.module_by_uid(uid).unwrap()].device_name.clone()
    }

    #[test]
    fn deck_keys_dials_pages_and_strip() {
        let (mut s, mut e) = setup();
        let dk = add(&mut s, "Stream Deck +", 0, 0);
        s.set_module_state(dk, DeckCfg { serial: "SER1".into(), page: 0, brightness: 50 }.to_json());
        let p1 = add(&mut s, "Stream Deck Page", 160, 0);
        let p2 = add(&mut s, "Stream Deck Page", 480, 0);
        let p3 = add(&mut s, "Stream Deck Page", 800, 0); // not wired: on no deck
        assert!(cable(&mut s, (dk, deck::DECK_OUT), (p1, deck::DECK_IN)));
        assert!(cable(&mut s, (dk, deck::DECK_OUT + 1), (p2, deck::DECK_IN)));
        assert_eq!(pages_of(&s, dk).len(), 2);
        let _ = p3;
        let board = add(&mut s, "Control Board 2", 0, 400);
        // data cable: board DATA -> strip section 1; control: dial 1 -> CH 1 COMP; key 2 -> CH 2 MUTE
        assert!(cable(&mut s, (board, control::DATA_JACK), (p1, deck::STRIP_IN)));
        assert!(!cable(&mut s, (board, control::DATA_JACK), (board, 9)), "data never into control");
        assert!(cable(&mut s, (p1, deck::DIAL_OUT), (board, control::board_jack(0, control::ROLE_COMP))));
        assert!(cable(&mut s, (p1, deck::KEY_OUT + 1), (board, control::board_jack(1, control::ROLE_MUTE))));
        let mut c1 = PageCfg::parse("");
        c1.name = "MIXER".into();
        c1.keys[1] = deck::KeyCfg { label: "Mute 2".into(), mode: KeyMode::Toggle, target: 0, on: false };
        c1.keys[7] = deck::KeyCfg { label: String::new(), mode: KeyMode::Page, target: p2, on: false };
        c1.strip[0].prop = "c0.level".into();
        s.set_module_state(p1, c1.to_json());
        let mut c2 = PageCfg::parse("");
        c2.name = "GAME".into();
        s.set_module_state(p2, c2.to_json());
        e.tick(&mut s);

        // the first page is shown; strip 1 shows CH 1 level, strip 2 dial 2
        let v = view(&s, &e, dk);
        assert_eq!(v.strip[0].title, "CH 1 slider level");
        // two views: a tap on section 1 switches CH 1 slider level <-> mute
        let mut c1v = PageCfg::parse(&cfg(&s, p1));
        c1v.strip[0].two = true;
        c1v.strip[0].prop2 = "c0.mute".into();
        s.set_module_state(p1, c1v.to_json());
        handle(&mut s, &mut e, "SER1", DeckEvent::StripTap(0));
        assert_eq!(view(&s, &e, dk).strip[0].title, "CH 1 mute");
        assert_eq!(view(&s, &e, dk).strip[0].view, Some(1));
        handle(&mut s, &mut e, "SER1", DeckEvent::StripTap(0));
        assert_eq!(view(&s, &e, dk).strip[0].title, "CH 1 slider level");
        let mut c1v = PageCfg::parse(&cfg(&s, p1));
        c1v.strip[0].two = false;
        s.set_module_state(p1, c1v.to_json());
        // info tag off: just the name
        let mut c1t = PageCfg::parse(&cfg(&s, p1));
        c1t.strip[0].tag = false;
        s.set_module_state(p1, c1t.to_json());
        assert_eq!(view(&s, &e, dk).strip[0].title, "CH 1");
        c1t.strip[0].tag = true;
        s.set_module_state(p1, c1t.to_json());
        assert_eq!(v.strip[0].value, "0.0 dB");
        assert_eq!(v.strip[1].title, "DIAL 2");
        assert_eq!(v.keys[7].label, "GAME");
        // dial 1 up 4 detents (0.05 each): CH 1 slider follows (absolute)
        handle(&mut s, &mut e, "SER1", DeckEvent::DialTurn(0, 4));
        e.tick(&mut s);
        let b = control::BoardState::parse(&cfg(&s, board), 2);
        assert!((b.columns[0].cur().level - control::composite_to_pos(0.2)).abs() < 1e-4);
        assert_ne!(view(&s, &e, dk).strip[0].value, "0.0 dB");
        // dial press resets it
        handle(&mut s, &mut e, "SER1", DeckEvent::DialDown(0));
        handle(&mut s, &mut e, "SER1", DeckEvent::DialUp(0));
        // press in toggle mode: P stays on after release, off on the next press
        let mut ct = PageCfg::parse(&cfg(&s, p1));
        ct.dials[1].press_toggle = true;
        s.set_module_state(p1, ct.to_json());
        handle(&mut s, &mut e, "SER1", DeckEvent::DialDown(1));
        handle(&mut s, &mut e, "SER1", DeckEvent::DialUp(1));
        assert!(PageCfg::parse(&cfg(&s, p1)).dials[1].press_on);
        handle(&mut s, &mut e, "SER1", DeckEvent::DialDown(1));
        handle(&mut s, &mut e, "SER1", DeckEvent::DialUp(1));
        assert!(!PageCfg::parse(&cfg(&s, p1)).dials[1].press_on);
        e.tick(&mut s);
        assert_eq!(control::BoardState::parse(&cfg(&s, board), 2).columns[0].cur().level, 0.5);
        // key 2 toggles CH 2 mute
        handle(&mut s, &mut e, "SER1", DeckEvent::KeyDown(1));
        handle(&mut s, &mut e, "SER1", DeckEvent::KeyUp(1));
        e.tick(&mut s);
        assert!(control::BoardState::parse(&cfg(&s, board), 2).columns[1].cur().mute);
        assert!(view(&s, &e, dk).keys[1].on);
        // key 8 jumps to GAME; dial turns now go to GAME's dial
        handle(&mut s, &mut e, "SER1", DeckEvent::KeyDown(7));
        handle(&mut s, &mut e, "SER1", DeckEvent::KeyUp(7));
        handle(&mut s, &mut e, "SER1", DeckEvent::DialTurn(0, 2));
        assert_eq!(PageCfg::parse(&cfg(&s, p2)).dials[0].value, 0.1);
        assert_eq!(PageCfg::parse(&cfg(&s, p1)).dials[0].value, 0.0);
        assert_eq!(view(&s, &e, dk).strip[0].title, "DIAL 1");
        // another deck's input does nothing here
        handle(&mut s, &mut e, "OTHER", DeckEvent::DialTurn(0, 5));
        assert_eq!(PageCfg::parse(&cfg(&s, p2)).dials[0].value, 0.1);
    }

    #[test]
    fn mk2_fifteen_keys_no_dials() {
        let (mut s, mut e) = setup();
        let dk = add(&mut s, "Stream Deck MK.2", 0, 0);
        s.set_module_state(dk, DeckCfg { serial: "MK2".into(), page: 0, brightness: 50 }.to_json());
        let p1 = add(&mut s, "Stream Deck MK.2 Page", 160, 0);
        assert!(cable(&mut s, (dk, deck::DECK_OUT), (p1, deck::DECK_IN)));
        let board = add(&mut s, "Control Board 2", 0, 400);
        // key 12 (jack 54) toggles CH 2 mute
        assert!(cable(&mut s, (p1, deck::key_jack(11)), (board, control::board_jack(1, control::ROLE_MUTE))));
        let mut c = PageCfg::parse("");
        c.keys[11] = deck::KeyCfg { label: "Mute 2".into(), mode: KeyMode::Toggle, target: 0, on: false };
        s.set_module_state(p1, c.to_json());
        e.tick(&mut s);

        let v = view(&s, &e, dk);
        assert_eq!((v.keys.len(), v.strip.len()), (15, 0));
        assert_eq!(v.keys[11].label, "Mute 2");
        assert_eq!(v.notice, None);
        handle(&mut s, &mut e, "MK2", DeckEvent::KeyDown(11));
        handle(&mut s, &mut e, "MK2", DeckEvent::KeyUp(11));
        e.tick(&mut s);
        assert!(control::BoardState::parse(&cfg(&s, board), 2).columns[1].cur().mute);
        assert!(view(&s, &e, dk).keys[11].on);
        // no dials on this page: dial input changes nothing
        handle(&mut s, &mut e, "MK2", DeckEvent::DialTurn(0, 3));
        assert_eq!(PageCfg::parse(&cfg(&s, p1)).dials[0].value, 0.0);
        // a push key 15 (jack 57) is on only while held
        handle(&mut s, &mut e, "MK2", DeckEvent::KeyDown(14));
        assert!(view(&s, &e, dk).keys[14].on);
        handle(&mut s, &mut e, "MK2", DeckEvent::KeyUp(14));
        assert!(!view(&s, &e, dk).keys[14].on);

        // unwired: a notice for decks without a strip to show on a key
        let lone = add(&mut s, "Stream Deck MK.2", 0, 1000);
        assert_eq!(view(&s, &e, lone).notice.as_deref(), Some("Wire a page"));
    }

    #[test]
    fn gpu_values_show_on_keys() {
        let (mut s, mut e) = setup();
        let dk = add(&mut s, "Stream Deck MK.2", 0, 0);
        s.set_module_state(dk, DeckCfg { serial: "MK2".into(), page: 0, brightness: 50 }.to_json());
        let p1 = add(&mut s, "Stream Deck MK.2 Page", 160, 0);
        assert!(cable(&mut s, (dk, deck::DECK_OUT), (p1, deck::DECK_IN)));
        let g = add(&mut s, "GPU", 0, 400);
        s.set_module_state(g, control::GpuConfig { index: 1, ..Default::default() }.to_json());
        assert!(cable(&mut s, (g, 203), (p1, deck::key_info_jack(0))));
        let mut c = PageCfg::parse("");
        c.key_info[0].prop = "gpu_temp".into();
        s.set_module_state(p1, c.to_json());
        s.gpus.insert(0, apricott_common::data::GpuSample { celsius: Some(40.0), ..Default::default() });
        s.gpus.insert(1, apricott_common::data::GpuSample { celsius: Some(71.0), ..Default::default() });
        e.tick(&mut s);
        let v = view(&s, &e, dk);
        assert_eq!(v.keys[0].info.as_ref().expect("key 1 shows GPU 2").value, "71\u{b0}C", "the module's own GPU");
    }

    #[test]
    fn system_values_show_on_keys() {
        let (mut s, mut e) = setup();
        let dk = add(&mut s, "Stream Deck MK.2", 0, 0);
        s.set_module_state(dk, DeckCfg { serial: "MK2".into(), page: 0, brightness: 50 }.to_json());
        let p1 = add(&mut s, "Stream Deck MK.2 Page", 160, 0);
        assert!(cable(&mut s, (dk, deck::DECK_OUT), (p1, deck::DECK_IN)));
        let sys = add(&mut s, "System", 0, 400);
        // D1 and D8 each carry everything
        assert!(cable(&mut s, (sys, *control::SYSTEM_OUTS.start()), (p1, deck::key_info_jack(0))));
        assert!(cable(&mut s, (sys, *control::SYSTEM_OUTS.end()), (p1, deck::key_info_jack(1))));
        let mut c = PageCfg::parse("");
        c.key_info[0].prop = "cpu".into();
        c.key_info[1].prop = "mem".into();
        s.set_module_state(p1, c.to_json());
        s.system = Some(apricott_common::data::SystemSample { cpu: Some(0.5), mem: Some((1, 4)), ..Default::default() });
        e.tick(&mut s);
        let v = view(&s, &e, dk);
        let k = v.keys[0].info.as_ref().expect("key 1 shows the CPU");
        assert_eq!((k.value.as_str(), k.level), ("50%", Some(0.5)));
        assert_eq!(v.keys[1].info.as_ref().unwrap().value, "25%");
    }

    #[test]
    fn script_output_shows_on_a_key() {
        let (mut s, mut e) = setup();
        let dk = add(&mut s, "Stream Deck MK.2", 0, 0);
        s.set_module_state(dk, DeckCfg { serial: "MK2".into(), page: 0, brightness: 50 }.to_json());
        let p1 = add(&mut s, "Stream Deck MK.2 Page", 160, 0);
        assert!(cable(&mut s, (dk, deck::DECK_OUT), (p1, deck::DECK_IN)));
        let sc = add(&mut s, "Script", 0, 400);
        s.set_module_state(sc, control::ScriptConfig { name: "CPU".into(), cmd: "x".into(), ..Default::default() }.to_json());
        assert!(cable(&mut s, (sc, control::DATA_JACK), (p1, deck::key_info_jack(0))));
        assert!(cable(&mut s, (sc, 201), (p1, deck::key_info_jack(1))), "D1 carries the same output");
        let mut c = PageCfg::parse("");
        c.key_info[0].prop = "output".into();
        c.key_info[1].prop = "temp".into();
        s.set_module_state(p1, c.to_json());
        s.script_out.insert(sc, (r#"{"text": "23%", "level": 0.23, "temp": "54 C"}"#.into(), apricott_common::data::ScriptStatus::Ok));
        e.tick(&mut s);
        let v = view(&s, &e, dk);
        let k = v.keys[0].info.as_ref().expect("key 1 shows the script");
        assert_eq!((k.title.as_str(), k.value.as_str(), k.level), ("CPU", "23%", Some(0.23)));
        assert_eq!(v.keys[1].info.as_ref().unwrap().value, "54 C");
    }

    #[test]
    fn mk2_keys_show_wired_info() {
        let (mut s, mut e) = setup();
        let dk = add(&mut s, "Stream Deck MK.2", 0, 0);
        s.set_module_state(dk, DeckCfg { serial: "MK2".into(), page: 0, brightness: 50 }.to_json());
        let p1 = add(&mut s, "Stream Deck MK.2 Page", 160, 0);
        assert!(cable(&mut s, (dk, deck::DECK_OUT), (p1, deck::DECK_IN)));
        let ab = add(&mut s, "A/B Switch", 0, 400);
        let board = add(&mut s, "Control Board 2", 160, 400);
        // A/B switch DATA -> S1; board DATA -> S2, showing CH 1's slider level
        assert!(cable(&mut s, (ab, control::DATA_JACK), (p1, deck::key_info_jack(0))));
        assert!(cable(&mut s, (board, control::DATA_JACK), (p1, deck::key_info_jack(1))));
        assert!(!cable(&mut s, (p1, deck::key_jack(2)), (p1, deck::key_info_jack(2))), "control never into a data input");
        let mut c = PageCfg::parse("");
        c.key_info[1].prop = "c0.level".into();
        c.keys[1].label = "Game".into();
        s.set_module_state(p1, c.to_json());
        e.tick(&mut s);

        let v = view(&s, &e, dk);
        let a = v.keys[0].info.as_ref().expect("key 1 shows the switch");
        assert_eq!((a.value.as_str(), a.on), ("A", Some(false)));
        let b = v.keys[1].info.as_ref().expect("key 2 shows the board");
        assert_eq!(b.title, "CH 1 slider level");
        assert_eq!(b.value, "0.0 dB");
        assert!(b.level.is_some());
        assert_eq!(v.keys[1].label, "Game");
        assert!(v.keys[2].info.is_none());
        // named sides show by name, and follow the switch
        let names = control::AbNames { name_a: "Analog".into(), name_b: "Headphone".into() };
        s.set_module_state(ab, names.to_json());
        assert_eq!(view(&s, &e, dk).keys[0].info.as_ref().unwrap().value, "Analog");
        s.switches_on.insert(ab);
        let flipped = view(&s, &e, dk);
        assert_eq!((flipped.keys[0].info.as_ref().unwrap().value.as_str(), flipped.keys[0].info.as_ref().unwrap().on), ("Headphone", Some(true)));
        // info tag off: just the name
        let mut c = PageCfg::parse(&cfg(&s, p1));
        c.key_info[1].tag = false;
        s.set_module_state(p1, c.to_json());
        assert_eq!(view(&s, &e, dk).keys[1].info.as_ref().unwrap().title, "CH 1");
        // the key still does its own job: key 1 is a push key over the info
        handle(&mut s, &mut e, "MK2", DeckEvent::KeyDown(0));
        assert!(view(&s, &e, dk).keys[0].on);
        handle(&mut s, &mut e, "MK2", DeckEvent::KeyUp(0));
    }

    #[test]
    fn plus_keys_show_wired_info_beside_the_strip() {
        let (mut s, mut e) = setup();
        let dk = add(&mut s, "Stream Deck +", 0, 0);
        s.set_module_state(dk, DeckCfg { serial: "PLUS".into(), page: 0, brightness: 50 }.to_json());
        let p1 = add(&mut s, "Stream Deck Page", 160, 0);
        assert!(cable(&mut s, (dk, deck::DECK_OUT), (p1, deck::DECK_IN)));
        let ab = add(&mut s, "A/B Switch", 0, 400);
        let board = add(&mut s, "Control Board 2", 160, 400);
        // A/B switch -> key 8's I input; the board -> strip section 1 as before
        assert!(cable(&mut s, (ab, control::DATA_JACK), (p1, deck::key_info_jack(7))));
        assert!(cable(&mut s, (board, control::DATA_JACK), (p1, deck::STRIP_IN)));
        e.tick(&mut s);

        let v = view(&s, &e, dk);
        assert_eq!((v.keys.len(), v.strip.len()), (8, 4));
        assert_eq!(v.keys[7].info.as_ref().map(|i| i.value.as_str()), Some("A"));
        assert!(v.keys[..7].iter().all(|k| k.info.is_none()));
        assert_eq!(v.strip[0].title, "CH 1 slider level");
        // the + page has I1..I8 only
        assert!(s.jack_at((p1, deck::key_info_jack(8))).is_none());
    }

    #[test]
    fn named_switch_sides_show_on_the_strip() {
        let (mut s, e) = setup();
        let dk = add(&mut s, "Stream Deck +", 0, 0);
        s.set_module_state(dk, DeckCfg { serial: "SER1".into(), page: 0, brightness: 50 }.to_json());
        let p1 = add(&mut s, "Stream Deck Page", 160, 0);
        assert!(cable(&mut s, (dk, deck::DECK_OUT), (p1, deck::DECK_IN)));
        let ab = add(&mut s, "A/B Switch", 0, 400);
        assert!(cable(&mut s, (ab, control::DATA_JACK), (p1, deck::STRIP_IN)));
        // unnamed: the letters
        assert_eq!(view(&s, &e, dk).strip[0].value, "A");
        // named sides show by name, and follow the switch
        let names = control::AbNames { name_a: "Analog".into(), name_b: "Headphone".into() };
        s.set_module_state(ab, names.to_json());
        assert_eq!(view(&s, &e, dk).strip[0].value, "Analog");
        s.switches_on.insert(ab);
        let v = view(&s, &e, dk);
        assert_eq!((v.strip[0].value.as_str(), v.strip[0].on), ("Headphone", Some(true)));
    }
}
