//! Tray icon and its menu. Created on the GPUI thread; clicks and menu events
//! arrive through GPUI's message loop on that same thread, so the icon and
//! the Pause item live in a thread-local the handlers can reach.

use std::cell::RefCell;
use std::time::Duration;

use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSMICON};

use crate::shared::{Command, EngineHandle, Shared, UiEvent};
use crate::ui::theme;

const ID_OVERVIEW: &str = "overview";
const ID_FIND: &str = "find";
const ID_TIDY: &str = "tidy";
const ID_SETTINGS: &str = "settings";
const ID_MANUAL: &str = "manual";
const ID_PAUSE: &str = "pause";
const ID_UPDATE: &str = "update";
const ID_QUIT: &str = "quit";
/// Layout slots: save into the next free one; restore, save to and delete
/// slot N (the id ends in N).
const ID_SLOT_SAVE: &str = "slot_save";
const ID_SLOT_RESTORE: &str = "slot_restore_";
const ID_SLOT_SAVE_TO: &str = "slot_save_to_";
const ID_SLOT_DELETE: &str = "slot_delete_";

struct State {
    icon: TrayIcon,
    /// Overview, find, tidy, quit: their labels show the shortcuts.
    keyed: [MenuItem; 4],
    pause: MenuItem,
    paused: bool,
    update: MenuItem,
    /// The saved layouts, rebuilt whenever they change.
    layouts: Submenu,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// Keeps the tray icon alive; dropping it removes the icon.
pub struct Tray;

impl gpui::Global for Tray {}

impl Drop for Tray {
    fn drop(&mut self) {
        remove();
    }
}

pub fn create(shared: &Shared, engine: &EngineHandle) -> Option<Tray> {
    let pause = MenuItem::with_id(ID_PAUSE, "Pause", true, None);
    let s = shared.settings();
    let keyed = [
        MenuItem::with_id(ID_OVERVIEW, keyed_text(KEYED[0], &s.key_overview), true, None),
        MenuItem::with_id(ID_FIND, keyed_text(KEYED[1], &s.key_find), true, None),
        MenuItem::with_id(ID_TIDY, keyed_text(KEYED[2], &s.key_tidy), true, None),
        MenuItem::with_id(ID_QUIT, keyed_text(KEYED[3], &s.key_quit), true, None),
    ];
    let update = MenuItem::with_id(ID_UPDATE, update_text(&crate::update::status()), true, None);
    let layouts = Submenu::new("Layouts", true);
    fill_layouts(&layouts, &s);
    let menu = match Menu::with_items(&[
        &keyed[0],
        &keyed[1],
        &keyed[2],
        &layouts,
        &PredefinedMenuItem::separator(),
        &MenuItem::with_id(ID_SETTINGS, "Settings…", true, None),
        &MenuItem::with_id(ID_MANUAL, "How to use", true, None),
        &pause,
        &update,
        &PredefinedMenuItem::separator(),
        &keyed[3],
    ]) {
        Ok(m) => m,
        Err(e) => {
            log!("tray: couldn't build the menu: {e}");
            return None;
        }
    };

    let click = engine.clone();
    TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
        if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
            click.send(Command::ToggleOverview);
        }
    }));
    let (shared, engine) = (shared.clone(), engine.clone());
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| match event.id.as_ref() {
        ID_OVERVIEW => engine.send(Command::ToggleOverview),
        ID_FIND => engine.send(Command::OpenSearch),
        ID_TIDY => engine.send(Command::Tidy),
        ID_SETTINGS => shared.emit(UiEvent::OpenSettings),
        ID_MANUAL => shared.emit(UiEvent::OpenManual),
        ID_PAUSE => toggle_pause(&engine),
        ID_UPDATE => match crate::update::status() {
            crate::update::Status::Ready(_) => {
                if crate::update::restart_now() {
                    quit(&engine);
                }
            }
            crate::update::Status::Checking => {}
            _ => crate::update::check_now(&shared),
        },
        ID_QUIT => quit(&engine),
        ID_SLOT_SAVE => engine.send(Command::SaveSlot(None)),
        id => {
            let slot = |prefix: &str| id.strip_prefix(prefix).and_then(|n| n.parse::<u8>().ok());
            if let Some(n) = slot(ID_SLOT_RESTORE) {
                engine.send(Command::RestoreSlot(n));
            } else if let Some(n) = slot(ID_SLOT_SAVE_TO) {
                engine.send(Command::SaveSlot(Some(n)));
            } else if let Some(n) = slot(ID_SLOT_DELETE) {
                engine.send(Command::DeleteSlot(n));
            }
        }
    }));

    let icon = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .with_tooltip(tooltip(false))
        .with_icon(icon(false)?)
        .build()
        .map_err(|e| log!("tray: couldn't create the icon: {e}"))
        .ok()?;
    STATE.with(|s| *s.borrow_mut() = Some(State { icon, keyed, pause, paused: false, update, layouts }));
    Some(Tray)
}

/// Takes the icon out of the notification area. Safe to call more than once.
pub fn remove() {
    let state = STATE.with(|s| s.try_borrow_mut().ok().and_then(|mut s| s.take()));
    if let Some(state) = state {
        let _ = state.icon.set_visible(false);
    }
}

/// Asks the engine to quit. If it's stuck and the process is still here a
/// few seconds later, bring windows back from this side and exit anyway.
fn quit(engine: &EngineHandle) {
    engine.send(Command::Quit);
    let spawned = std::thread::Builder::new().name("quit-fallback".into()).spawn(|| {
        std::thread::sleep(QUIT_GRACE);
        log!("engine didn't quit; rescuing windows and exiting");
        crate::engine::wins::rescue_all();
        crate::takeover::restore_all();
        std::process::exit(0);
    });
    if let Err(e) = spawned {
        log!("couldn't start the quit fallback: {e}");
    }
}

/// The engine's own quit takes well under a second; it exits after 3 s even
/// if the UI hangs.
const QUIT_GRACE: Duration = Duration::from_secs(5);

const KEYED: [&str; 4] = ["Overview", "Find window…", "Tidy up", "Quit"];

fn keyed_text(label: &str, key: &str) -> String {
    if key.is_empty() { label.to_string() } else { format!("{label}\t{key}") }
}

/// Shows the current shortcuts next to the menu items.
pub fn show_keys(s: &crate::settings::Settings) {
    STATE.with(|st| {
        let Ok(guard) = st.try_borrow() else { return };
        if let Some(state) = guard.as_ref() {
            let keys = [&s.key_overview, &s.key_find, &s.key_tidy, &s.key_quit];
            for ((item, label), key) in state.keyed.iter().zip(KEYED).zip(keys) {
                item.set_text(keyed_text(label, key));
            }
            fill_layouts(&state.layouts, s);
        }
    });
}

/// Brings the Layouts submenu in line with the saved slots.
pub fn show_layouts(s: &crate::settings::Settings) {
    STATE.with(|st| {
        let Ok(guard) = st.try_borrow() else { return };
        if let Some(state) = guard.as_ref() {
            fill_layouts(&state.layouts, s);
        }
    });
}

/// Save, then each saved slot to restore, then Save to and Delete.
fn fill_layouts(menu: &Submenu, s: &crate::settings::Settings) {
    while menu.remove_at(0).is_some() {}
    let slots = crate::slots::Slots::load();
    let add = |item: &dyn tray_icon::menu::IsMenuItem| {
        if let Err(e) = menu.append(item) {
            log!("tray: couldn't add a layout item: {e}");
        }
    };
    add(&MenuItem::with_id(ID_SLOT_SAVE, keyed_text("Save layout", &s.key_layout_save), true, None));
    add(&PredefinedMenuItem::separator());
    if slots.all().is_empty() {
        add(&MenuItem::new("No saved layouts", false, None));
    }
    for slot in slots.all() {
        let key = crate::hotkey::with_key(&s.key_layout_n, &slot.n.to_string());
        let text = keyed_text(&format!("{}  {}", slot.n, slot.name), &key);
        add(&MenuItem::with_id(format!("{ID_SLOT_RESTORE}{}", slot.n), text, true, None));
    }
    add(&PredefinedMenuItem::separator());
    let save_to = Submenu::new("Save to", true);
    for n in 1..=crate::slots::SLOTS {
        let name = slots.get(n).map_or("Empty".to_string(), |s| s.name.clone());
        let _ = save_to.append(&MenuItem::with_id(format!("{ID_SLOT_SAVE_TO}{n}"), format!("{n}  {name}"), true, None));
    }
    add(&save_to);
    let delete = Submenu::new("Delete", !slots.all().is_empty());
    for slot in slots.all() {
        let _ = delete.append(&MenuItem::with_id(format!("{ID_SLOT_DELETE}{}", slot.n), format!("{}  {}", slot.n, slot.name), true, None));
    }
    add(&delete);
}

/// Brings the tray's update item in line with the update check.
pub fn show_update() {
    STATE.with(|s| {
        let Ok(guard) = s.try_borrow() else { return };
        if let Some(state) = guard.as_ref() {
            state.update.set_text(update_text(&crate::update::status()));
        }
    });
}

fn update_text(s: &crate::update::Status) -> String {
    use crate::update::Status;
    match s {
        Status::Idle => "Check for updates".into(),
        Status::Checking => "Checking for updates…".into(),
        Status::UpToDate => "Up to date (check again)".into(),
        Status::Ready(v) => format!("Restart to update to {v}"),
        Status::Failed => "Couldn't check (try again)".into(),
    }
}

fn toggle_pause(engine: &EngineHandle) {
    STATE.with(|s| {
        let Ok(mut guard) = s.try_borrow_mut() else { return };
        let Some(state) = guard.as_mut() else { return };
        state.paused = !state.paused;
        engine.send(Command::SetPaused(state.paused));
        state.pause.set_text(if state.paused { "Resume" } else { "Pause" });
        let _ = state.icon.set_tooltip(Some(tooltip(state.paused)));
        if let Some(icon) = icon(state.paused) {
            let _ = state.icon.set_icon(Some(icon));
        }
    });
}

fn tooltip(paused: bool) -> &'static str {
    if paused {
        "Apeiron (paused)"
    } else {
        "Apeiron"
    }
}

fn icon(paused: bool) -> Option<Icon> {
    let size = unsafe { GetSystemMetrics(SM_CXSMICON) }.clamp(16, 64) as u32;
    Icon::from_rgba(draw_icon(size, paused), size, size)
        .map_err(|e| log!("tray: bad icon: {e}"))
        .ok()
}

/// Two overlapping windows: an outlined one behind, a filled accent one in
/// front with a gap cut around it. Grey all over while paused. Drawn on a
/// 32-unit grid, antialiased with signed distances, RGBA out.
fn draw_icon(size: u32, paused: bool) -> Vec<u8> {
    const BACK: u32 = 0x9aa0ad;
    let front = if paused { 0x6b7080 } else { theme::ACCENT };
    let k = size as f64 / 32.0;
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    for py in 0..size {
        for px in 0..size {
            // Pixel centre in design units.
            let (x, y) = ((px as f64 + 0.5) / k, (py as f64 + 0.5) / k);
            let cover = |d: f64| (0.5 - d * k).clamp(0.0, 1.0);
            let back = cover(rounded_rect(x, y, (3.0, 4.0, 21.0, 20.0), 3.5))
                - cover(rounded_rect(x, y, (5.5, 6.5, 18.5, 17.5), 1.5));
            let gap = cover(rounded_rect(x, y, (9.0, 10.0, 31.0, 30.0), 5.5));
            let fill = cover(rounded_rect(x, y, (11.0, 12.0, 29.0, 28.0), 3.5));

            // Back outline, knocked out around the front window, then the front on top.
            let back_a = back.max(0.0) * (1.0 - gap);
            let a = fill + back_a * (1.0 - fill);
            let mix = |ch: u32| {
                let (f, b) = (((front >> ch) & 0xff) as f64, ((BACK >> ch) & 0xff) as f64);
                if a > 0.0 {
                    ((f * fill + b * back_a * (1.0 - fill)) / a).round() as u8
                } else {
                    0
                }
            };
            out.extend_from_slice(&[mix(16), mix(8), mix(0), (a * 255.0).round() as u8]);
        }
    }
    out
}

/// Signed distance from (x, y) to a rounded rectangle given as (x0, y0, x1, y1).
fn rounded_rect(x: f64, y: f64, (x0, y0, x1, y1): (f64, f64, f64, f64), r: f64) -> f64 {
    let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    let (hx, hy) = ((x1 - x0) / 2.0 - r, (y1 - y0) / 2.0 - r);
    let (qx, qy) = ((x - cx).abs() - hx, (y - cy).abs() - hy);
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_has_both_windows_and_a_clear_corner() {
        for size in [16, 24, 32] {
            let px = draw_icon(size, false);
            assert_eq!(px.len(), (size * size * 4) as usize);
            let at = |x: u32, y: u32| &px[((y * size + x) * 4) as usize..][..4];
            // Top-right corner is empty, the front window's middle is solid accent.
            assert_eq!(at(size - 1, 0)[3], 0);
            let mid = at(size * 20 / 32, size * 20 / 32);
            assert_eq!(mid, &[0x6c, 0x8c, 0xff, 0xff]);
        }
    }
}
