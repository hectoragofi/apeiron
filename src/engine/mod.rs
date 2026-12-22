//! The engine thread: owns the canvas model, the raw touchpad input, the
//! hotkeys and the animation ticks, and moves real windows. It talks to the
//! GPUI thread through `Snapshot`/`UiEvent` out and `Command` in.

pub mod canvas;
pub mod keys;
pub mod mouse;
pub mod placement;
pub mod procinfo;
pub mod tidy;
pub mod ticker;
pub mod trace;
pub mod snap;
pub mod touchpad;
pub mod wins;

use std::cell::RefCell;
use std::sync::mpsc::{self, Receiver};

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::RemoteDesktop::{WTSRegisterSessionNotification, NOTIFY_FOR_THIS_SESSION};
use windows::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::shared::{Command, EngineHandle, Shared};
use canvas::Canvas;
use ticker::Ticker;
use touchpad::Touchpads;

/// Posted by `EngineHandle::send` to wake the message loop.
pub const WM_APP_CMD: u32 = WM_APP + 1;
/// Posted by the ticker once per composed frame while animating.
pub const WM_APP_TICK: u32 = WM_APP + 2;
/// Posted by the UI when one of its windows sees the display or its scale change.
pub const WM_APP_SCREEN: u32 = WM_APP + 3;
/// Posted by the keyboard hook: Tab (or an arrow) with Alt held.
pub const WM_APP_SWITCH: u32 = WM_APP + 4;
/// Posted by the keyboard hook: Alt let go (accept) or Esc (cancel).
pub const WM_APP_SWITCH_END: u32 = WM_APP + 5;
/// Posted by the mouse hook (see `mouse`).
pub const WM_APP_MOUSE: u32 = WM_APP + 6;
/// Space held over a window in the overview: `keys::PEEK_*` in `wparam`.
pub const WM_APP_PEEK: u32 = WM_APP + 7;
/// From the keyboard hook: typing or the Windows key for the search
/// (`keys::TYPE_*` in `wparam`, a typed character in `lparam`).
pub const WM_APP_TYPE: u32 = WM_APP + 8;
/// The installed apps have been read again.
pub const WM_APP_APPS: u32 = WM_APP + 9;
/// Something on the desktop was added, removed or renamed.
pub const WM_APP_DESK: u32 = WM_APP + 40;
/// The desktop file's rename box closed: `wparam` 1 to keep the new name.
pub const WM_APP_DESK_RENAME: u32 = WM_APP + 41;
/// Win+Tab or Win+D in takeover mode (`keys::TAKEOVER_*` in `wparam`).
pub const WM_APP_TAKEOVER: u32 = WM_APP + 42;
/// From the keyboard hook: AltGr went down (`wparam` 1) or up (0).
pub const WM_APP_ALTGR: u32 = WM_APP + 43;
/// From the keyboard hook, in the overview: Ctrl+S (`wparam` 0) saves the
/// layout, a digit restores that slot.
pub const WM_APP_SLOT: u32 = WM_APP + 21;

pub const HOTKEY_OVERVIEW: i32 = 1;
pub const HOTKEY_QUIT: i32 = 2;
pub const HOTKEY_ESC: i32 = 3;
pub const HOTKEY_FIND: i32 = 4;
pub const HOTKEY_TIDY: i32 = 5;
/// Delete, only while the overview is up.
pub const HOTKEY_DELETE: i32 = 6;
/// The next and previous tab of the group in front.
pub const HOTKEY_NEXT_TAB: i32 = 20;
pub const HOTKEY_PREV_TAB: i32 = 21;
/// Tab 1 of the group in front; up to `+ 8` for tab 9 (the last).
pub const HOTKEY_TAB_1: i32 = 31;
const HOTKEY_TAB_9: i32 = HOTKEY_TAB_1 + 8;
/// The settings window, and its How to use page.
pub const HOTKEY_SETTINGS: i32 = 90;
pub const HOTKEY_MANUAL: i32 = 91;
/// Picture in picture for the window in front.
pub const HOTKEY_PIP: i32 = 45;
/// Move & Resize: `+ k` for `placement::Place::ALL[k]`.
pub const HOTKEY_PLACE_0: i32 = 100;
const HOTKEY_PLACE_LAST: i32 = HOTKEY_PLACE_0 + placement::Place::ALL.len() as i32 - 1;
/// Save the layout into the next free slot; restore slot 1 to 9.
pub const HOTKEY_SLOT_SAVE: i32 = 130;
pub const HOTKEY_SLOT_1: i32 = 131;
const HOTKEY_SLOT_9: i32 = HOTKEY_SLOT_1 + 8;
/// Enter, only while the pointer is over a window in the overview.
pub const HOTKEY_ENTER: i32 = 60;

/// Retries draining commands that arrived while the canvas was busy.
const TIMER_DRAIN: usize = 50;

const WTS_SESSION_LOCK: usize = 7;
const WTS_SESSION_UNLOCK: usize = 8;

thread_local! {
    static CANVAS: RefCell<Option<Canvas>> = const { RefCell::new(None) };
    static PADS: RefCell<Touchpads> = RefCell::new(Touchpads::default());
    static COMMANDS: RefCell<Option<Receiver<Command>>> = const { RefCell::new(None) };
    static TICKER: RefCell<Option<Ticker>> = const { RefCell::new(None) };
    static ENGINE: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
}

/// Starts the engine thread and waits for its window to exist.
pub fn spawn(shared: Shared) -> Result<EngineHandle, String> {
    let (cmd_tx, cmd_rx) = mpsc::channel();
    let (ready_tx, ready_rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("engine".into())
        .spawn(move || run(shared, cmd_rx, ready_tx))
        .map_err(|e| e.to_string())?;
    let hwnd = ready_rx.recv().map_err(|_| "engine thread died".to_string())??;
    Ok(EngineHandle::new(cmd_tx, hwnd))
}

fn run(shared: Shared, commands: Receiver<Command>, ready: mpsc::Sender<Result<isize, String>>) {
    let hwnd = match create_window() {
        Ok(h) => h,
        Err(e) => {
            let _ = ready.send(Err(format!("couldn't create the engine window: {e}")));
            return;
        }
    };
    ENGINE.with(|e| e.set(hwnd.0 as isize));
    // The desktop's files drag into apps and copy to the clipboard: OLE.
    if let Err(e) = unsafe { windows::Win32::System::Ole::OleInitialize(None) } {
        log!("warning: no OLE on the engine thread (dragging desktop files out won't work): {e}");
    }
    if let Err(e) = touchpad::register(hwnd) {
        log!("warning: couldn't register for touchpad input: {e}");
    }
    keys::spawn_hook(hwnd);
    mouse::spawn_hook(hwnd);
    hook_window_events();
    if let Err(e) = unsafe { WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION) } {
        log!("warning: no session lock notifications: {e}");
    }
    COMMANDS.with(|c| *c.borrow_mut() = Some(commands));
    let ticker = Ticker::spawn(hwnd);
    TICKER.with(|t| *t.borrow_mut() = Some(ticker.clone()));
    CANVAS.with(|c| *c.borrow_mut() = Some(Canvas::new(hwnd, shared, ticker)));
    with_canvas(|c| c.apply_keys());
    let _ = ready.send(Ok(hwnd.0 as isize));

    let mut msg = MSG::default();
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    log!("engine stopped");
}

/// A hidden top-level window rather than a message-only one: only top-level
/// windows hear broadcasts such as end-of-session and display changes.
fn create_window() -> windows::core::Result<HWND> {
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            lpszClassName: w!("ApeironEngine"),
            ..Default::default()
        };
        RegisterClassW(&class);
        CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class.lpszClassName,
            w!("Apeiron engine"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance.into()),
            None,
        )
    }
}

/// Window switches, opens, closes, moves and minimizes elsewhere on the
/// desktop. Deliberately narrow ranges: focus events fire for every caret
/// blink, and location events for every cursor move (those are dropped at
/// the top of the callback).
fn hook_window_events() {
    let ranges = [
        (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND),
        (EVENT_SYSTEM_MOVESIZESTART, EVENT_SYSTEM_MOVESIZEEND),
        (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND),
        (EVENT_OBJECT_CREATE, EVENT_OBJECT_HIDE),
        (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE),
        // Virtual desktop switches cloak and uncloak windows.
        (EVENT_OBJECT_CLOAKED, EVENT_OBJECT_UNCLOAKED),
    ];
    for (min, max) in ranges {
        let hook = unsafe {
            SetWinEventHook(min, max, None, Some(on_win_event), 0, 0, WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS)
        };
        if hook.is_invalid() {
            log!("warning: couldn't watch window events {min:#x}..{max:#x}");
        }
    }
}

unsafe extern "system" fn on_win_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    object: i32,
    child: i32,
    _thread: u32,
    _time: u32,
) {
    if hwnd.is_invalid() || object != OBJID_WINDOW.0 || child != CHILDID_SELF as i32 {
        return;
    }
    if GetAncestor(hwnd, GA_ROOT) != hwnd {
        return;
    }
    with_canvas(|c| match event {
        EVENT_OBJECT_LOCATIONCHANGE => c.window_moved(hwnd),
        EVENT_OBJECT_CLOAKED => c.desktop_changed(hwnd),
        // Store apps' windows appear by being uncloaked, others by showing.
        EVENT_OBJECT_UNCLOAKED => {
            c.window_appeared(hwnd);
            c.desktop_changed(hwnd);
        }
        EVENT_OBJECT_SHOW => {
            c.window_appeared(hwnd);
            c.window_opened(hwnd);
            c.windows_changed();
        }
        EVENT_SYSTEM_MOVESIZESTART => c.movesize_start(hwnd),
        EVENT_SYSTEM_MOVESIZEEND => {
            c.movesize_end(hwnd);
            c.windows_changed();
        }
        EVENT_SYSTEM_FOREGROUND => {
            c.foreground_changed(hwnd);
            c.windows_changed();
        }
        _ => c.windows_changed(),
    });
}

/// Runs `f` against the canvas unless it's already borrowed, then publishes
/// whatever changed. Win32 calls made from inside the canvas can re-enter
/// this window procedure synchronously; those nested messages are skipped.
fn with_canvas<R>(f: impl FnOnce(&mut Canvas) -> R) -> Option<R> {
    let r = CANVAS.with(|c| {
        let mut guard = c.try_borrow_mut().ok()?;
        let canvas = guard.as_mut()?;
        let r = f(canvas);
        canvas.flush();
        Some(r)
    });
    if r.is_some() {
        run_shell_calls();
    }
    r
}

/// Shell calls the canvas queued (menus, drags, confirmations: modal
/// loops), run once it has let go so it keeps working meanwhile.
fn run_shell_calls() {
    let hwnd = HWND(ENGINE.with(|e| e.get()) as *mut _);
    for outcome in crate::desk::run_pending(hwnd) {
        with_canvas(|c| c.desk_outcome(outcome));
    }
}

/// Applies every queued command under one borrow and publishes once. If the
/// canvas is busy (a re-entrant call), they stay queued and a timer retries.
fn drain_commands(hwnd: HWND) {
    let done = with_canvas(|c| {
        let pending: Vec<Command> = COMMANDS.with(|q| {
            let guard = q.borrow();
            guard.as_ref().map(|rx| rx.try_iter().collect()).unwrap_or_default()
        });
        for cmd in coalesce(pending) {
            c.command(cmd);
        }
    });
    if done.is_none() {
        unsafe {
            SetTimer(Some(hwnd), TIMER_DRAIN, 10, None);
        }
    }
}

/// Only the latest of a run of mouse moves matters, and a run of wheel
/// steps adds up to one.
fn coalesce(cmds: Vec<Command>) -> Vec<Command> {
    let mut out: Vec<Command> = Vec::with_capacity(cmds.len());
    for cmd in cmds {
        let merged = match (out.last_mut(), &cmd) {
            (Some(Command::MouseMove { x, y }), Command::MouseMove { x: nx, y: ny }) => {
                (*x, *y) = (*nx, *ny);
                true
            }
            (
                Some(Command::Wheel { dx, dy, pinch, mouse, shift, x, y }),
                Command::Wheel { dx: ndx, dy: ndy, pinch: npinch, mouse: nmouse, shift: nshift, x: nx, y: ny },
            ) if pinch == npinch && mouse == nmouse && shift == nshift => {
                (*dx, *dy, *x, *y) = (*dx + ndx, *dy + ndy, *nx, *ny);
                true
            }
            _ => false,
        };
        if !merged {
            out.push(cmd);
        }
    }
    out
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // The desktop files' shell menu draws its submenus through its owner.
    if let Some(r) = crate::desk::menu_msg(msg, wp, lp) {
        return r;
    }
    match msg {
        WM_APP_DESK => {
            with_canvas(|c| c.desk_rescan());
            return LRESULT(0);
        }
        WM_APP_DESK_RENAME => {
            with_canvas(|c| c.desk_rename_done(wp.0 == 1));
            return LRESULT(0);
        }
        WM_APP_ALTGR => {
            keys::altgr_held(hwnd, wp.0 == 1);
            return LRESULT(0);
        }
        WM_APP_TAKEOVER => {
            with_canvas(|c| c.takeover_key(wp.0));
            return LRESULT(0);
        }
        // It has the keyboard after a desktop file was clicked; Alt+F4
        // there must not close the engine.
        WM_CLOSE => return LRESULT(0),
        // This window has the keyboard after a desktop file was clicked.
        WM_KEYDOWN if with_canvas(|c| c.desk_key(wp.0 as u16)) == Some(true) => {
            return LRESULT(0);
        }
        WM_INPUT => {
            let frame = PADS.with(|p| {
                let sw = GetSystemMetrics(SM_CXSCREEN) as f64;
                p.try_borrow_mut().ok()?.on_input(lp.0, sw)
            });
            if let Some(fingers) = frame {
                with_canvas(|c| c.on_fingers(&fingers));
            }
            // WM_INPUT must still reach DefWindowProc for cleanup.
        }
        WM_INPUT_DEVICE_CHANGE if wp.0 as u32 == GIDC_REMOVAL => {
            PADS.with(|p| {
                if let Ok(mut p) = p.try_borrow_mut() {
                    p.remove(lp.0);
                }
            });
        }
        WM_APP_CMD => {
            drain_commands(hwnd);
            return LRESULT(0);
        }
        WM_APP_SWITCH => {
            with_canvas(|c| c.switch_step(wp.0 == keys::STEP_BACK));
            return LRESULT(0);
        }
        WM_APP_SWITCH_END => {
            with_canvas(|c| c.switch_end(wp.0 == keys::END_ACCEPT));
            return LRESULT(0);
        }
        WM_APP_PEEK => {
            with_canvas(|c| c.on_peek(wp.0));
            return LRESULT(0);
        }
        WM_APP_TYPE => {
            with_canvas(|c| c.on_type(wp.0, lp.0 as u32));
            return LRESULT(0);
        }
        WM_APP_APPS => {
            with_canvas(|c| c.apps_loaded());
            return LRESULT(0);
        }
        WM_APP_SLOT => {
            with_canvas(|c| match wp.0 {
                0 => c.command(Command::SaveSlot(None)),
                n => c.command(Command::RestoreSlot(n as u8)),
            });
            return LRESULT(0);
        }
        WM_APP_MOUSE => {
            with_canvas(|c| c.on_mouse_hook(wp.0, mouse::unpack(lp)));
            return LRESULT(0);
        }
        WM_APP_TICK => {
            // Acknowledged even if the canvas is busy, or no tick would come again.
            TICKER.with(|t| t.borrow().as_ref().map(Ticker::taken));
            with_canvas(|c| c.on_tick());
            return LRESULT(0);
        }
        WM_TIMER => {
            match wp.0 {
                TIMER_DRAIN => {
                    let _ = KillTimer(Some(hwnd), TIMER_DRAIN);
                    drain_commands(hwnd);
                }
                ticker::TIMER_TICK => {
                    with_canvas(|c| c.on_tick());
                }
                id => {
                    with_canvas(|c| c.on_timer(id));
                }
            }
            return LRESULT(0);
        }
        WM_HOTKEY => {
            with_canvas(|c| match wp.0 as i32 {
                HOTKEY_OVERVIEW => c.command(Command::ToggleOverview),
                HOTKEY_FIND => c.command(Command::OpenSearch),
                HOTKEY_TIDY => c.command(Command::Tidy),
                HOTKEY_QUIT => c.command(Command::Quit),
                HOTKEY_ESC => c.escape(),
                HOTKEY_DELETE => c.delete_key(),
                HOTKEY_ENTER => c.enter_key(),
                HOTKEY_NEXT_TAB => c.step_tabs(1),
                HOTKEY_PREV_TAB => c.step_tabs(-1),
                k @ HOTKEY_TAB_1..=HOTKEY_TAB_9 => c.jump_to_tab((k - HOTKEY_TAB_1) as usize + 1),
                HOTKEY_SETTINGS => c.emit(crate::shared::UiEvent::OpenSettings),
                HOTKEY_MANUAL => c.emit(crate::shared::UiEvent::OpenManual),
                HOTKEY_PIP => c.pip_key(),
                k @ HOTKEY_PLACE_0..=HOTKEY_PLACE_LAST => c.place_key(placement::Place::ALL[(k - HOTKEY_PLACE_0) as usize]),
                HOTKEY_SLOT_SAVE => c.command(Command::SaveSlot(None)),
                k @ HOTKEY_SLOT_1..=HOTKEY_SLOT_9 => c.command(Command::RestoreSlot((k - HOTKEY_SLOT_1) as u8 + 1)),
                _ => {}
            });
            return LRESULT(0);
        }
        WM_DISPLAYCHANGE | WM_DPICHANGED | WM_APP_SCREEN => {
            with_canvas(|c| c.screen_changed());
            return LRESULT(0);
        }
        WM_SETTINGCHANGE if wp.0 == SPI_SETDESKWALLPAPER.0 as usize => {
            crate::wallpaper::reload();
        }
        WM_SETTINGCHANGE if wp.0 == SPI_SETWORKAREA.0 as usize => {
            with_canvas(|c| c.screen_changed());
        }
        // Sign-out, shutdown or restart: the process is about to be killed
        // without unwinding, so put every window back now.
        WM_QUERYENDSESSION => {
            with_canvas(|c| c.end_session());
            return LRESULT(1);
        }
        WM_ENDSESSION => {
            with_canvas(|c| if wp.0 != 0 { c.end_session() } else { c.session_stays() });
            return LRESULT(0);
        }
        WM_WTSSESSION_CHANGE => match wp.0 {
            WTS_SESSION_LOCK => {
                with_canvas(|c| c.set_locked(true));
            }
            WTS_SESSION_UNLOCK => {
                with_canvas(|c| c.set_locked(false));
            }
            _ => {}
        },
        m if m == taskbar_created() => {
            // Explorer started again: its icons are back up. Its desktop
            // comes a moment after its taskbar.
            SetTimer(Some(hwnd), canvas::TIMER_EXPLORER, 2000, None);
        }
        _ => {}
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

/// The message Explorer broadcasts when it (re)starts.
fn taskbar_created() -> u32 {
    static MSG: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *MSG.get_or_init(|| unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesces_moves_and_wheel_runs() {
        let cmds = vec![
            Command::MouseMove { x: 1.0, y: 1.0 },
            Command::MouseMove { x: 5.0, y: 6.0 },
            Command::MouseUp,
            Command::Wheel { dx: 1.0, dy: 2.0, pinch: false, mouse: false, shift: false, x: 0.0, y: 0.0 },
            Command::Wheel { dx: 3.0, dy: 4.0, pinch: false, mouse: false, shift: false, x: 9.0, y: 9.0 },
            Command::Wheel { dx: 0.0, dy: 60.0, pinch: true, mouse: false, shift: false, x: 9.0, y: 9.0 },
        ];
        let out = coalesce(cmds);
        assert_eq!(out.len(), 4);
        assert!(matches!(out[0], Command::MouseMove { x, y } if (x, y) == (5.0, 6.0)));
        assert!(matches!(out[1], Command::MouseUp));
        assert!(matches!(out[2], Command::Wheel { dx, dy, pinch: false, x, .. } if (dx, dy, x) == (4.0, 6.0, 9.0)));
        assert!(matches!(out[3], Command::Wheel { pinch: true, .. }));
    }
}
