//! Stream Deck (+ and MK.2) and Stream Deck Page module panels.

use apricott_common::control;
use apricott_common::data::{self, PropCtx};
use apricott_common::deck::{self, DeckCfg, DeckModel, KeyMode, PageCfg};
use apricott_common::id::ModuleId;
use apricott_common::module::{jack_offset, AudioKind, ModuleType};
use egui::{Color32, Pos2, Rect, Stroke, Vec2};

use super::module_widget::send_device;
use super::panel;
use crate::art;
use crate::state::AppState;

const AMBER: Color32 = Color32::from_rgb(255, 176, 72);

// uid of the deck wired into a page's DECK input
fn deck_of(state: &AppState, page: &apricott_common::module::ModuleInstance) -> Option<u64> {
    let j = page.jacks.iter().find(|j| j.jack_id_num == deck::DECK_IN)?;
    let from = state.cables.values().find(|c| c.to_jack == j.id)?.from_jack;
    let src = state.modules.get(state.jacks.get(from)?.module_id)?;
    (src.audio_kind == AudioKind::StreamDeck).then_some(src.uid)
}

// pages wired to a deck as (uid, name), top-left first
fn pages(state: &AppState, deck_uid: u64) -> Vec<(u64, String)> {
    let mut v: Vec<(u64, [i32; 2], String)> = state
        .modules
        .values()
        .filter(|m| m.audio_kind == AudioKind::DeckPage && deck_of(state, m) == Some(deck_uid))
        .map(|m| (m.uid, m.pos, PageCfg::parse(&m.device_name).name))
        .collect();
    v.sort_by_key(|(_, p, _)| (p[1], p[0]));
    v.into_iter().map(|(u, _, n)| (u, n)).collect()
}

// page the deck is showing
fn shown_page(state: &AppState, deck_uid: u64) -> Option<u64> {
    let dm = state.modules.values().find(|m| m.uid == deck_uid)?;
    let cfg = DeckCfg::parse(&dm.device_name);
    let pos: Vec<(u64, [i32; 2])> = state
        .modules
        .values()
        .filter(|m| m.audio_kind == AudioKind::DeckPage && deck_of(state, m) == Some(deck_uid))
        .map(|m| (m.uid, m.pos))
        .collect();
    deck::current_page(cfg.page, &pos)
}

// ---- device ----

pub fn draw_deck(ui: &mut egui::Ui, painter: &egui::Painter, state: &mut AppState, module_id: ModuleId, rect: Rect) {
    let s = rect.height() / apricott_common::module::MODULE_H as f32;
    let Some((uid, raw, model)) = state.modules.get(module_id).map(|m| (m.uid, m.device_name.clone(), DeckModel::of_module(&m.type_name))) else { return };
    let orig = DeckCfg::parse(&raw);
    let mut cfg = orig.clone();
    let time = ui.ctx().input(|i| i.time);
    let art_pos = |x: f32, y: f32| panel::art_pos(rect, x, y);

    // which deck, click to pick a plugged-in one
    let short = |serial: &str| if serial.is_empty() { "CHOOSE DECK".to_string() } else { format!("{} {serial}", model.short()) };
    let lcd = super::lcd::lcd_rect(rect);
    super::lcd::draw(painter, lcd, &short(&cfg.serial), time);
    let dr = ui.interact(lcd, egui::Id::new(("deck_pick", module_id)), egui::Sense::click());
    let dpop = egui::Id::new(("deck_pick_popup", module_id));
    if dr.clicked() {
        ui.memory_mut(|m| m.toggle_popup(dpop));
    }
    // only decks of this module's model
    let list: Vec<(String, String)> = state.deck_list.iter().filter(|(_, _, m)| *m == model).map(|(s, l, _)| (s.clone(), l.clone())).collect();
    egui::popup_below_widget(ui, dpop, &dr, egui::PopupCloseBehavior::CloseOnClick, |ui| {
        ui.set_min_width(240.0);
        if list.is_empty() {
            ui.label(format!("No {} plugged in.", model.name()));
        }
        if !cfg.serial.is_empty() && !list.iter().any(|(s, _)| *s == cfg.serial) {
            let _ = ui.selectable_label(true, format!("{} ({}) - not plugged in", model.name(), cfg.serial));
        }
        for (serial, label) in &list {
            if ui.selectable_label(cfg.serial == *serial, label).clicked() {
                cfg.serial = serial.clone();
            }
        }
        if !cfg.serial.is_empty() && ui.selectable_label(false, "None (release the deck)").clicked() {
            cfg.serial.clear();
        }
    });
    dr.on_hover_text(format!("Click to choose which {} this is", model.name()));

    // page on the deck, click to choose
    let all = pages(state, uid);
    let shown = shown_page(state, uid);
    let name = shown.and_then(|u| all.iter().find(|(p, _)| *p == u)).map(|(_, n)| n.clone()).unwrap_or_else(|| "NO PAGES".into());
    painter.text(art_pos(32.0, 32.0), egui::Align2::CENTER_CENTER, "SHOWING", egui::FontId::proportional(5.0 * s), Color32::from_gray(150));
    let lcd = Rect::from_center_size(art_pos(32.0, 44.0), Vec2::new(124.0, 14.0) * s);
    panel::draw_lcd_window(painter, lcd, s, Color32::WHITE);
    super::lcd::draw(painter, lcd, &name, time);
    let resp = ui.interact(lcd, egui::Id::new(("deck_page_pick", module_id)), egui::Sense::click());
    let popup = egui::Id::new(("deck_page_popup", module_id));
    if resp.clicked() {
        ui.memory_mut(|m| m.toggle_popup(popup));
    }
    egui::popup_below_widget(ui, popup, &resp, egui::PopupCloseBehavior::CloseOnClick, |ui| {
        ui.set_min_width(180.0);
        if all.is_empty() {
            ui.label("Wire this module's outputs into Stream Deck Page modules (their left-edge DECK input).");
        }
        for (u, n) in &all {
            if ui.selectable_label(Some(*u) == shown, n).clicked() {
                cfg.page = *u;
            }
        }
    });

    // brightness
    let frac = cfg.brightness as f32 / 100.0;
    panel::draw_knob(painter, art_pos(32.0, 92.0), 14.0 * s, frac, false, s, Color32::WHITE);
    let kr = ui.interact(Rect::from_center_size(art_pos(32.0, 92.0), Vec2::splat(34.0 * s)), egui::Id::new(("deck_bright", module_id)), egui::Sense::drag());
    if kr.dragged() {
        cfg.brightness = ((frac - kr.drag_delta().y * 0.005).clamp(0.05, 1.0) * 100.0).round() as u8;
    }
    kr.on_hover_text("Brightness: drag up/down");
    painter.text(art_pos(32.0, 106.0), egui::Align2::CENTER_TOP, format!("BRIGHTNESS {}%", cfg.brightness), egui::FontId::proportional(5.0 * s), Color32::from_gray(190));
    painter.text(art_pos(32.0, 130.0), egui::Align2::CENTER_TOP, format!("{} PAGE{}", all.len(), if all.len() == 1 { "" } else { "S" }), egui::FontId::proportional(5.0 * s), Color32::from_gray(150));

    if cfg != orig {
        send_device(state, module_id, cfg.to_json());
    }
}

// ---- page ----

struct PageLayout {
    name_lcd: Rect,
    keys: Vec<Rect>,
    strip: Vec<Rect>,
    dials: Vec<(Pos2, f32)>,
}

fn page_layout(jacks: &[(u8, [f32; 2])], rect: Rect, s: f32) -> PageLayout {
    let at = |n: u8| {
        jacks.iter().find(|(j, _)| *j == n).map(|(_, o)| {
            let o = jack_offset(*o);
            rect.min + Vec2::new(o[0], o[1]) * s
        })
    };
    // a key sits above its K output, or centred over K and its S input
    let keys = (0..deck::KEYS)
        .filter_map(|k| {
            let out = at(deck::key_jack(k))?;
            Some(at(deck::key_info_jack(k)).map_or(out, |i| Pos2::new((out.x + i.x) / 2.0, out.y)))
        })
        .map(|p| Rect::from_center_size(p - Vec2::new(0.0, 34.0 * s), Vec2::splat(44.0 * s)))
        .collect();
    let strip = (0..deck::DIALS as u8).filter_map(|i| at(deck::STRIP_IN + i)).map(|p| Rect::from_center_size(p - Vec2::new(0.0, 28.0 * s), Vec2::new(66.0, 26.0) * s)).collect();
    let dials = (0..deck::DIALS as u8)
        .filter_map(|i| Some((at(deck::DIAL_OUT + i)?, at(deck::PRESS_OUT + i)?)))
        .map(|(d, p)| (Pos2::new((d.x + p.x) / 2.0, d.y - 38.0 * s), 14.0 * s))
        .collect();
    PageLayout { name_lcd: Rect::from_min_max(rect.min + Vec2::new(12.0, 8.0) * s, Pos2::new(rect.max.x - 12.0 * s, rect.min.y + 22.0 * s)), keys, strip, dials }
}

// key tile, lit when on; with `info` (title, wired prop) it shows that instead
fn paint_key(p: &egui::Painter, r: Rect, s: f32, label: &str, on: bool, page: bool, info: Option<(&str, &data::Prop)>, tint: Color32) {
    let t = |c| panel::tinted(c, tint);
    let (name, fg) = if on {
        ("deck/key-on", Color32::from_rgb(255, 236, 200))
    } else if page {
        ("deck/key-page", Color32::from_rgb(200, 215, 235))
    } else {
        ("deck/key", Color32::from_gray(200))
    };
    art::draw9(p, name, r, s, [6.0, 6.0, 6.0, 7.0], tint);
    if let Some((title, x)) = info {
        let title = if label.trim().is_empty() { title } else { label };
        let dim = if on { fg } else { Color32::from_gray(150) };
        let tg = p.layout_no_wrap(title.to_string(), egui::FontId::proportional(5.0 * s), t(dim));
        let tscale = ((r.width() - 4.0 * s) / tg.size().x).min(1.0);
        p.text(r.center_top() + Vec2::new(0.0, 6.0 * s), egui::Align2::CENTER_TOP, title, egui::FontId::proportional(5.0 * s * tscale), t(dim));
        let vcol = if on { fg } else if x.on == Some(false) { Color32::from_gray(160) } else { AMBER };
        let vg = p.layout_no_wrap(x.value.clone(), egui::FontId::proportional(9.0 * s), t(vcol));
        let vscale = ((r.width() - 4.0 * s) / vg.size().x).min(1.0);
        p.text(r.center() - Vec2::new(0.0, 1.0 * s), egui::Align2::CENTER_CENTER, &x.value, egui::FontId::proportional(9.0 * s * vscale), t(vcol));
        if let Some(l) = x.level {
            let bar = Rect::from_min_size(Pos2::new(r.min.x + 5.0 * s, r.max.y - 10.0 * s), Vec2::new(r.width() - 10.0 * s, 2.5 * s));
            p.rect_filled(bar, 0.0, t(Color32::from_rgb(40, 42, 48)));
            p.rect_filled(Rect::from_min_size(bar.min, Vec2::new(bar.width() * l.clamp(0.0, 1.0), bar.height())), 0.0, t(if on { fg } else { AMBER }));
            if let Some(m) = x.marker {
                let mx = bar.min.x + bar.width() * m.clamp(0.0, 1.0);
                p.line_segment([Pos2::new(mx, bar.min.y - 1.5 * s), Pos2::new(mx, bar.max.y + 1.5 * s)], Stroke::new((0.8 * s).max(1.0), t(Color32::from_gray(235))));
            }
        } else if let Some(lit) = x.on {
            let c = if lit { Color32::from_rgb(120, 240, 120) } else { Color32::from_rgb(50, 60, 50) };
            p.circle_filled(Pos2::new(r.center().x, r.max.y - 9.0 * s), 2.2 * s, t(c));
        }
        return;
    }
    let galley = p.layout(label.to_string(), egui::FontId::proportional(7.5 * s), t(fg), r.width() - 4.0 * s);
    p.galley(r.center() - galley.size() / 2.0, galley, t(fg));
}

fn paint_section(p: &egui::Painter, r: Rect, s: f32, title: &str, value: &str, level: Option<f32>, marker: Option<f32>, tint: Color32) {
    let t = |c| panel::tinted(c, tint);
    p.rect_filled(r.expand(1.5 * s), 2.0 * s, t(Color32::from_rgb(20, 22, 24)));
    p.rect_filled(r, 1.5 * s, t(Color32::from_rgb(10, 11, 13)));
    p.text(r.center_top() + Vec2::new(0.0, 4.0 * s), egui::Align2::CENTER_TOP, title, egui::FontId::proportional(5.0 * s), t(Color32::from_gray(150)));
    p.text(r.center() + Vec2::new(0.0, 1.5 * s), egui::Align2::CENTER_CENTER, value, egui::FontId::proportional(8.0 * s), t(AMBER));
    if let Some(l) = level {
        let bar = Rect::from_min_size(Pos2::new(r.min.x + 5.0 * s, r.max.y - 5.0 * s), Vec2::new(r.width() - 10.0 * s, 2.0 * s));
        p.rect_filled(bar, 0.0, t(Color32::from_rgb(40, 42, 48)));
        p.rect_filled(Rect::from_min_size(bar.min, Vec2::new(bar.width() * l.clamp(0.0, 1.0), bar.height())), 0.0, t(AMBER));
        if let Some(m) = marker {
            let x = bar.min.x + bar.width() * m.clamp(0.0, 1.0);
            p.line_segment([Pos2::new(x, bar.min.y - 1.5 * s), Pos2::new(x, bar.max.y + 1.5 * s)], Stroke::new((0.8 * s).max(1.0), t(Color32::from_gray(235))));
        }
    }
}

/// Catalog preview of a page: blank keys, dials at 0.
pub fn page_preview(p: &egui::Painter, mt: &ModuleType, rect: Rect, s: f32, tint: Color32) {
    let jacks: Vec<(u8, [f32; 2])> = mt.jack_defs.iter().map(|j| (j.jack_id, j.offset)).collect();
    let l = page_layout(&jacks, rect, s);
    panel::draw_lcd_window(p, l.name_lcd, s, tint);
    super::lcd::draw(p, l.name_lcd, "PAGE", 0.0);
    for r in &l.keys {
        paint_key(p, *r, s, "", false, false, None, tint);
    }
    for (i, r) in l.strip.iter().enumerate() {
        paint_section(p, *r, s, &format!("DIAL {}", i + 1), "0.00", Some(0.5), None, tint);
    }
    for (c, r) in &l.dials {
        panel::draw_knob(p, *c, *r, 0.5, true, s, tint);
    }
}

// what an output jack publishes, live from the service if we have it
fn props_ctx_props(state: &AppState, src: &apricott_common::module::ModuleInstance, jack: u8) -> Vec<data::Prop> {
    if let Some(p) = state.data_props.get(&(src.uid, jack)) {
        return p.clone();
    }
    let offline = |u: u64| state.offline.contains(&u);
    let on = |u: u64| state.switches_on.contains(&u);
    let desc = |n: &str| state.alsa_playback_devices.iter().chain(&state.alsa_capture_devices).find(|(d, _)| d == n).map(|(_, d)| d.clone());
    let level = |_: &str| None;
    let device = |_: &str| None;
    let routed = |_: u64| String::new();
    data::jack_props(src, jack, &PropCtx { offline: &offline, on: &on, device_desc: &desc, level: &level, device: &device, routed: &routed })
}

pub fn draw_page(ui: &mut egui::Ui, painter: &egui::Painter, state: &mut AppState, module_id: ModuleId, rect: Rect, s: f32) {
    let Some(m) = state.modules.get(module_id) else { return };
    let uid = m.uid;
    let jacks: Vec<(u8, [f32; 2])> = m.jacks.iter().map(|j| (j.jack_id_num, j.offset)).collect();
    let jack_ids: Vec<(u8, apricott_common::id::JackId)> = m.jacks.iter().map(|j| (j.jack_id_num, j.id)).collect();
    let orig = PageCfg::parse(&m.device_name);
    let mut cfg = orig.clone();
    let l = page_layout(&jacks, rect, s);
    let time = ui.ctx().input(|i| i.time);
    let my_deck = state.modules.get(module_id).and_then(|m| deck_of(state, m));
    let all = my_deck.map(|d| pages(state, d)).unwrap_or_default();
    let shown = my_deck.is_some_and(|d| shown_page(state, d) == Some(uid));
    let id = |what: String| egui::Id::new(("deck_page", module_id, what));

    // name, click to rename. ">" marks the page on the deck
    panel::draw_lcd_window(painter, l.name_lcd, s, Color32::WHITE);
    super::lcd::draw(painter, l.name_lcd, &if shown { format!("> {} <", cfg.name) } else { cfg.name.clone() }, time);
    let nr = ui.interact(l.name_lcd, id("name".into()), egui::Sense::click());
    let popup = id("rename".into());
    if nr.clicked() {
        state.rename_text = cfg.name.clone();
        ui.memory_mut(|mm| mm.toggle_popup(popup));
    }
    let mut rename = None;
    egui::popup_below_widget(ui, popup, &nr, egui::PopupCloseBehavior::CloseOnClickOutside, |ui| {
        ui.set_min_width(200.0);
        ui.label("Page name:");
        let e = ui.text_edit_singleline(&mut state.rename_text);
        e.request_focus();
        if ui.button("Rename").clicked() || ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            rename = Some(state.rename_text.trim().to_string());
        }
    });
    if let Some(n) = rename.filter(|n| !n.is_empty()) {
        cfg.name = n;
        ui.memory_mut(|mm| mm.close_popup());
    }
    nr.on_hover_text(if shown {
        "Shown on the Stream Deck. Click to rename."
    } else if my_deck.is_none() {
        "Not on a deck yet: wire a Stream Deck module's output into DECK (left edge). Click to rename."
    } else {
        "Click to rename"
    });

    // what's wired into each key's I input and into each strip section's S input: (module, its jack)
    let wired_at = |num: u8| -> Option<(ModuleId, u8)> {
        let jid = jack_ids.iter().find(|(n, _)| *n == num)?.1;
        let from = state.cables.values().find(|c| c.to_jack == jid)?.from_jack;
        let mid = state.jacks.get(from)?.module_id;
        let num = state.modules.get(mid)?.jacks.iter().find(|j| j.id == from)?.jack_id_num;
        Some((mid, num))
    };
    let key_src: Vec<Option<(String, Vec<data::Prop>)>> = (0..l.keys.len())
        .map(|k| wired_at(deck::key_info_jack(k)).and_then(|(mid, jack)| state.modules.get(mid).map(|src| (src.type_name.clone(), props_ctx_props(state, src, jack)))))
        .collect();

    // keys
    for (k, r) in l.keys.iter().enumerate() {
        let key = cfg.keys[k].clone();
        let label = if !key.label.is_empty() {
            key.label.clone()
        } else if key.mode == KeyMode::Page {
            all.iter().find(|(u, _)| *u == key.target).map(|(_, n)| n.clone()).unwrap_or_else(|| "PAGE?".into())
        } else {
            String::new()
        };
        let ki = cfg.key_info[k].clone();
        let info = key_src[k].as_ref().and_then(|(_, props)| props.iter().find(|p| p.id == ki.prop).or_else(|| props.first())).map(|p| {
            (if ki.tag || p.short.is_empty() { p.label.as_str() } else { p.short.as_str() }, p)
        });
        paint_key(painter, *r, s, &label, key.mode == KeyMode::Toggle && key.on, key.mode == KeyMode::Page, info, Color32::WHITE);
        let kr = ui.interact(*r, id(format!("key{k}")), egui::Sense::click());
        let popup = id(format!("keypop{k}"));
        if kr.clicked() {
            state.rename_text = key.label.clone();
            ui.memory_mut(|mm| mm.toggle_popup(popup));
        }
        let mut new_key = key.clone();
        let mut new_ki = ki.clone();
        egui::popup_below_widget(ui, popup, &kr, egui::PopupCloseBehavior::CloseOnClickOutside, |ui| {
            ui.set_min_width(220.0);
            ui.label(format!("Key {}", k + 1));
            ui.horizontal(|ui| {
                ui.label("Label:");
                let te = ui.text_edit_singleline(&mut state.rename_text);
                if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    ui.memory_mut(|mm| mm.close_popup()); // Enter: done
                }
                if te.changed() {
                    new_key.label = state.rename_text.clone();
                }
            });
            ui.horizontal(|ui| {
                ui.radio_value(&mut new_key.mode, KeyMode::Push, "Push").on_hover_text("On while held (output K)");
                ui.radio_value(&mut new_key.mode, KeyMode::Toggle, "Toggle").on_hover_text("Each press switches on/off (output K)");
                ui.radio_value(&mut new_key.mode, KeyMode::Page, "Go to page");
            });
            if new_key.mode == KeyMode::Page {
                for (u, n) in all.iter().filter(|(u, _)| *u != uid) {
                    ui.radio_value(&mut new_key.target, *u, n);
                }
                if all.len() < 2 {
                    ui.small("Wire another Stream Deck Page to the same deck to jump to it.");
                }
            }
            // info from the module wired into this key's I input
            if jack_ids.iter().any(|(n, _)| *n == deck::key_info_jack(k)) {
                ui.separator();
                match &key_src[k] {
                    Some((ty, props)) => {
                        ui.checkbox(&mut new_ki.tag, "Show info tag").on_hover_text("On: \"CH 1 live level\". Off: just the name, \"CH 1\". A label set above replaces both.");
                        ui.label(format!("Show from {ty}:"));
                        egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                            for p in props {
                                if ui.selectable_label(new_ki.prop == p.id, format!("{}   {}", p.label, p.value)).clicked() {
                                    new_ki.prop = p.id.clone();
                                }
                            }
                        });
                    }
                    None => {
                        ui.small(format!("Wire a module's DATA port (its right edge) into I{} to show its info on this key: an A/B state, a level, a mute light.", k + 1));
                    }
                }
            }
        });
        if new_key != key {
            cfg.keys[k] = new_key;
        }
        if new_ki != ki {
            cfg.key_info[k] = new_ki;
        }
        kr.on_hover_text("Click to set this key");
    }

    // strip sections show what's wired into S1..S4, or the dial value
    let wired: Vec<Option<(ModuleId, u8)>> = (0..deck::DIALS as u8).map(|i| wired_at(deck::STRIP_IN + i)).collect();
    for (i, r) in l.strip.iter().enumerate() {
        let d = &cfg.dials[i];
        let src_props = wired[i].and_then(|(mid, jack)| state.modules.get(mid).map(|src| (src.type_name.clone(), props_ctx_props(state, src, jack))));
        let (title, value, level, marker) = match &src_props {
            Some((_, props)) => match props.iter().find(|p| p.id == cfg.strip[i].shown()).or_else(|| props.first()) {
                Some(p) => (
                    if cfg.strip[i].tag || p.short.is_empty() { p.label.clone() } else { p.short.clone() },
                    p.value.clone(),
                    p.level,
                    p.marker,
                ),
                None => (String::new(), String::new(), None, None),
            },
            None => (
                if d.label.is_empty() { format!("DIAL {}", i + 1) } else { d.label.clone() },
                control::value_text(d.value),
                Some(control::composite_to_pos(d.value)),
                None,
            ),
        };
        paint_section(painter, *r, s, &title, &value, level, marker, Color32::WHITE);
        let sr = ui.interact(*r, id(format!("strip{i}")), egui::Sense::click());
        let popup = id(format!("strippop{i}"));
        if sr.clicked() {
            ui.memory_mut(|mm| mm.toggle_popup(popup));
        }
        let mut pick = None;
        let mut tag = cfg.strip[i].tag;
        let mut two = cfg.strip[i].two;
        // which view the list edits
        let edit_id = id(format!("stripedit{i}"));
        let mut editing: u8 = ui.memory(|mm| mm.data.get_temp(edit_id)).unwrap_or(0);
        egui::popup_below_widget(ui, popup, &sr, egui::PopupCloseBehavior::CloseOnClickOutside, |ui| {
            ui.set_min_width(260.0);
            match &src_props {
                Some((ty, props)) => {
                    ui.checkbox(&mut tag, "Show info tag").on_hover_text("On: \"CH 1 live level\". Off: just the name, \"CH 1\".");
                    ui.horizontal(|ui| {
                        ui.radio_value(&mut two, false, "Static");
                        ui.radio_value(&mut two, true, "Two views").on_hover_text("Tap this part of the Stream Deck screen to switch between them");
                    });
                    if two {
                        ui.horizontal(|ui| {
                            ui.label("Choosing:");
                            ui.selectable_value(&mut editing, 0, "View 1");
                            ui.selectable_value(&mut editing, 1, "View 2");
                        });
                    } else {
                        editing = 0;
                    }
                    ui.separator();
                    ui.label(format!("Show from {ty}:"));
                    let current = if editing == 1 { cfg.strip[i].prop2.clone() } else { cfg.strip[i].prop.clone() };
                    egui::ScrollArea::vertical().min_scrolled_height(320.0).max_height(420.0).show(ui, |ui| {
                        for p in props {
                            if ui.selectable_label(current == p.id, format!("{}   {}", p.label, p.value)).clicked() {
                                pick = Some(p.id.clone());
                            }
                        }
                    });
                }
                None => {
                    ui.label(format!("Showing dial {}'s value.", i + 1));
                    ui.small(format!("Wire a module's DATA port (its right edge) into S{} to show its info here.", i + 1));
                }
            }
        });
        ui.memory_mut(|mm| mm.data.insert_temp(edit_id, editing));
        if let Some(p) = pick {
            if two && editing == 1 {
                cfg.strip[i].prop2 = p; // keep the box open to pick view 1 too
            } else {
                cfg.strip[i].prop = p;
                if !two {
                    ui.memory_mut(|mm| mm.close_popup());
                }
            }
        }
        cfg.strip[i].tag = tag;
        if two != cfg.strip[i].two {
            cfg.strip[i].two = two;
            cfg.strip[i].view = 0;
        }
        // view dots top right, filled = showing
        if cfg.strip[i].two {
            for k in 0..2u8 {
                let c = Pos2::new(r.max.x - (8.0 - k as f32 * 4.0) * s, r.min.y + 3.5 * s);
                let col = if k == cfg.strip[i].view.min(1) { Color32::from_gray(235) } else { Color32::from_gray(80) };
                painter.circle_filled(c, 1.3 * s, col);
            }
        }
        sr.on_hover_text("Click to choose what this screen section shows");
    }

    // dials: drag to turn; click for settings
    for (i, (c, r)) in l.dials.iter().enumerate() {
        let d = cfg.dials[i].clone();
        panel::draw_knob(painter, *c, *r, control::composite_to_pos(d.value), true, s, Color32::WHITE);
        let dr = ui.interact(Rect::from_center_size(*c, Vec2::splat(*r * 2.4)), id(format!("dial{i}")), egui::Sense::click_and_drag());
        if dr.dragged() {
            cfg.dials[i].value = ((d.value - dr.drag_delta().y * 0.01).clamp(-1.0, 1.0) * 100.0).round() / 100.0;
        }
        let popup = id(format!("dialpop{i}"));
        if dr.clicked() {
            state.rename_text = d.label.clone();
            ui.memory_mut(|mm| mm.toggle_popup(popup));
        }
        let mut nd = cfg.dials[i].clone();
        egui::popup_below_widget(ui, popup, &dr, egui::PopupCloseBehavior::CloseOnClickOutside, |ui| {
            ui.set_min_width(220.0);
            ui.label(format!("Dial {}", i + 1));
            ui.horizontal(|ui| {
                ui.label("Name:");
                let te = ui.text_edit_singleline(&mut state.rename_text);
                if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    ui.memory_mut(|mm| mm.close_popup()); // Enter: done
                }
                if te.changed() {
                    nd.label = state.rename_text.clone();
                }
            });
            ui.add(egui::Slider::new(&mut nd.step, 0.01..=0.25).text("step per click"));
            ui.horizontal(|ui| {
                ui.label("Press (P):");
                ui.radio_value(&mut nd.press_toggle, false, "Push").on_hover_text("P is on while the dial is held down");
                ui.radio_value(&mut nd.press_toggle, true, "Toggle").on_hover_text("Each press switches P on/off");
            });
            ui.checkbox(&mut nd.reset_on_press, "Press resets to 0");
            if ui.button("Reset value to 0").clicked() {
                nd.value = 0.0;
            }
        });
        if nd != cfg.dials[i] && !dr.dragged() {
            cfg.dials[i] = nd;
        }
        dr.on_hover_text("Drag to turn; click for settings. D = value out, P = press out");
    }

    if cfg != orig {
        send_device(state, module_id, cfg.to_json());
    }
}
