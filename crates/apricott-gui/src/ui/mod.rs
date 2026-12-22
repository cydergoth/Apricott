pub mod cable_overlay;
pub mod cable_tweak_panel;
pub mod catalog;
pub mod control_panels;
pub mod deck_panels;
pub mod decor_ui;
pub mod file_menu;
pub mod jack_widget;
pub mod lcd;
pub mod module_widget;
pub mod new_rack_dialog;
pub mod panel;
pub mod profile_dialog;
pub mod gutter_warning;
pub mod profile_warning;
pub mod rack_viewport;
mod routing_notices;
mod service_notice;
pub mod settings_panel;
pub mod status_indicator;
pub mod toolbar;

use crate::state::AppState;

pub use service_notice::assets_missing;

pub fn draw(ctx: &egui::Context, state: &mut AppState) {
    toolbar::draw(ctx, state);
    service_notice::draw(ctx, state);
    catalog_keys(ctx, state);
    catalog::draw(ctx, state);
    // stale while the service is away
    if state.ipc.is_some() {
        routing_notices::draw(ctx, state);
    }
    rack_viewport::draw(ctx, state);
    settings_panel::draw(ctx, state);
    file_menu::draw(ctx, state);
    new_rack_dialog::draw(ctx, state);
    profile_dialog::draw(ctx, state);
    profile_warning::draw(ctx, state);
    gutter_warning::draw(ctx, state);
    if state.ipc.is_some() {
        status_indicator::draw(ctx, state);
    }
    cable_tweak_panel::draw(ctx, state);
    rack_viewport::draw_color_popup(ctx, state);
    decor_ui::tool_hint(ctx, state);
    decor_ui::popups(ctx, state);
}

// C closes the catalog while its search is empty
fn catalog_keys(ctx: &egui::Context, state: &mut AppState) {
    if !state.catalog_open || !state.catalog_search.is_empty() {
        return;
    }
    let (key, letter) = (egui::Key::C, "c");
    let mut hit = false;
    ctx.input_mut(|i| {
        if !i.modifiers.is_none() && !i.modifiers.shift_only() {
            return;
        }
        hit = i.events.iter().any(|e| matches!(e, egui::Event::Key { key: k, pressed: true, .. } if *k == key));
        if hit {
            // eat the key and its letter so the canvas shortcut doesn't reopen it
            i.events.retain(|e| match e {
                egui::Event::Key { key: k, .. } => *k != key,
                egui::Event::Text(t) => !t.eq_ignore_ascii_case(letter),
                _ => true,
            });
            i.keys_down.remove(&key);
        }
    });
    if hit {
        state.catalog_open = false;
    }
}
