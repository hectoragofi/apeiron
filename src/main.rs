//! Apeiron: your desktop as an unbounded plane you pan and zoom with
//! touchpad gestures. See `docs/PLAN.md` for the architecture.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

// Declared first so every module below can use it.
macro_rules! log {
    ($($arg:tt)*) => { $crate::safety::log(format_args!($($arg)*)) };
}

mod apps;
mod autostart;
mod desk;
mod engine;
mod hotkey;
mod icons;
mod ipc;
mod layout;
mod safety;
mod settings;
mod shared;
mod takeover;
mod slots;
mod tray;
mod ui;
mod update;
mod wallpaper;

use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
use windows::Win32::System::Threading::CreateMutexW;

use settings::Settings;
use shared::Shared;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("rescue") => {
            safety::rescue_cli();
            return;
        }
        #[cfg(debug_assertions)]
        Some("--settings-preview") => {
            let (shared, _rx) = Shared::new(Settings::load());
            let (tx, _keep) = std::sync::mpsc::channel();
            ui::preview_settings(shared, shared::EngineHandle::new(tx, 0));
            return;
        }
        Some("--watchdog") => {
            safety::run_watchdog(args.get(2).and_then(|p| p.parse().ok()).unwrap_or(0));
            return;
        }
        _ => {}
    }

    safety::start_log();
    safety::install();

    // Held for the life of the process. A restart into an update starts
    // while the old process is still on its way out, so it waits for it.
    let patient = args.iter().any(|a| a == update::RESTARTED);
    let mut tries = 0;
    let _instance = loop {
        let m = unsafe { CreateMutexW(None, false, safety::INSTANCE_MUTEX) };
        if unsafe { GetLastError() } != ERROR_ALREADY_EXISTS {
            break m;
        }
        if !patient || tries == 50 {
            log!("already running");
            return;
        }
        if let Ok(h) = m {
            unsafe {
                let _ = CloseHandle(h);
            }
        }
        tries += 1;
        std::thread::sleep(std::time::Duration::from_millis(200));
    };
    // Only the one instance touches the files from here on.
    safety::rotate_log();
    // A waiting update starts in this one's place, once this has gone.
    if update::apply_pending() {
        return;
    }
    if safety::legacy_running() {
        log!("infinite-canvas (the old name of this app) is running; quit it first");
        return;
    }
    safety::spawn_watchdog();

    let settings = Settings::load();
    log!("Apeiron {} starting", env!("CARGO_PKG_VERSION"));
    autostart::sync(&settings);
    let (shared, ui_rx) = Shared::new(settings);
    let engine = match engine::spawn(shared.clone()) {
        Ok(e) => e,
        Err(e) => {
            log!("engine failed to start: {e}");
            return;
        }
    };

    ipc::start(shared.clone(), engine.clone());
    update::spawn_checker(shared.clone());
    ui::run(shared, engine, ui_rx);
    tray::remove();

    let n = engine::wins::rescue_all();
    takeover::restore_all();
    log!("bye ({n} windows brought back on screen)");
    update::finish();
}
