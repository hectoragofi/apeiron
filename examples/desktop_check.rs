//! Checks Apeiron on a real desktop: opens windows, works them with the
//! mouse and keyboard, and looks at what Windows really shows where.
//!
//!     desktop_check path\to\apeiron.exe [folder for screenshots]
//!
//! It takes over the screen, the mouse and the keyboard, so it only runs
//! where `APEIRON_DESKTOP_CHECK=1` says nobody is working (CI's machines).

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use windows::core::{w, BOOL, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).is_some_and(|a| a == "--app") {
        return app(&args[2]);
    }
    if std::env::var("APEIRON_DESKTOP_CHECK").as_deref() != Ok("1") {
        eprintln!("this takes over the mouse and keyboard; set APEIRON_DESKTOP_CHECK=1 on a machine nobody is using");
        std::process::exit(2);
    }
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let exe = args.get(1).expect("path to apeiron.exe");
    let shots = args.get(2).cloned();
    let failed = run(exe, shots.as_deref());
    if failed > 0 {
        eprintln!("{failed} failed");
        std::process::exit(1);
    }
}

// ---- the checks ----------------------------------------------------------------

fn run(exe: &str, shots: Option<&str>) -> usize {
    let data = std::env::temp_dir().join(format!("apeiron-check-{}", std::process::id()));
    std::fs::create_dir_all(data.join("Apeiron")).unwrap();
    let settings = json!({
        "middle_pan": true, "hover_focus": true, "takeover": false, "remember_layout": false,
        "auto_update": false, "autostart": false, "tidy_on_launch": false, "live_windows": false,
        "place_new": true, "win_key_search": false, "show_minimap": false,
    });
    std::fs::write(data.join("Apeiron/settings.json"), settings.to_string()).unwrap();
    let mut apeiron = Command::new(exe).env("APPDATA", &data).spawn().expect("start apeiron");
    let mut t = Check { pipe: Pipe::open(), failed: 0, shots: shots.map(Into::into) };

    let mut a = App::start("Browser");
    let mut b = App::start("Editor");
    let main = a.open("main", 60, 60, 760, 520);
    let other = b.open("main", 700, 300, 300, 330);
    sleep(900);

    // A small window an app opens on its own window: a sign-in page.
    click(at(main, 100, 12));
    let sign_in = a.open("main", 300, 180, 260, 240);
    sleep(900);
    t.check("a sign-in window opens in front", above(sign_in, main));

    click(at(main, 100, 12));
    sleep(700);
    t.check("clicking its app keeps the sign-in window in front", above(sign_in, main));
    t.check("and gives the app the keyboard", foreground() == main);

    // Resting the mouse on a window in the overview hands it the keyboard.
    click(at(other, 60, 12));
    sleep(500);
    t.overview();
    hover(t.on_canvas(main, 0.08, 0.5));
    sleep(500);
    t.check("hovering in the overview types into the window", foreground() == main);
    t.call(json!({"op":"leave_stage"}));
    sleep(400);
    t.check("after hovering its app, the sign-in window is still in front", above(sign_in, main));
    t.same_order("after leaving the overview");

    // Panning lands on the big window, not over the small one.
    click(at(sign_in, 60, 12));
    sleep(400);
    pan((512, 700), (-60, 20));
    sleep(1100);
    t.check("after a pan, the sign-in window is still in front", above(sign_in, main) && on_screen(sign_in));
    t.same_order("after a pan");

    // Moving the app takes its sign-in window along.
    let gap = apart(main, sign_in);
    drag(at(main, 100, 12), (40, 30));
    sleep(900);
    t.check("dragging the app takes the sign-in window along", close(apart(main, sign_in), gap));
    a.close(sign_in);
    sleep(700);

    // Dialogs go where their window goes.
    click(at(main, 100, 12));
    let dialog = a.open("dialog", 260, 200, 300, 200);
    sleep(700);
    let gap = apart(main, dialog);
    t.overview();
    t.shot("overview-with-dialog");
    t.call(json!({"op":"leave_stage"}));
    t.call(json!({"op":"focus_window","hwnd":other.0 as isize}));
    sleep(500);
    t.check("a dialog moves with its window", close(apart(main, dialog), gap));
    t.call(json!({"op":"focus_window","hwnd":main.0 as isize}));
    sleep(500);
    t.check("and comes back with it", close(apart(main, dialog), gap) && on_screen(dialog) && above(dialog, main));
    a.close(dialog);
    sleep(500);

    // A question asked while zoomed out.
    t.overview();
    let ask = a.open("modal", 260, 200, 300, 200);
    sleep(1600);
    let stage = t.call(json!({"op":"get_layout"}))["stage"] == json!(true);
    t.check("a question in the overview takes you to it", !stage && on_screen(ask) && above(ask, main) && foreground() == ask);
    a.close(ask);
    sleep(500);

    // Apps that reopen where they last were, which was off screen.
    let lost = b.open("main", -20000, -20000, 280, 200);
    sleep(1500);
    t.check("a window opening off screen comes into view", on_screen(lost));
    b.close(lost);
    sleep(500);

    // An app too busy to move its window right away.
    let spot = t.canvas_rect(main);
    a.busy(500);
    let far = |x: i64| json!({"op":"fly_to","canvas_rect":[x, 3000, 300, 300]});
    t.call(far(3000));
    a.busy(500);
    t.call(far(-3000));
    sleep(1500);
    let kept = close(t.canvas_rect(main), spot);
    t.check("a slow app keeps its spot through quick moves", kept);
    t.call(json!({"op":"focus_window","hwnd":main.0 as isize}));
    sleep(500);

    // Panned away from the window in use: a tooltip somewhere is no reason to
    // go back to it.
    click(at(main, 100, 12));
    sleep(500);
    t.call(far(3000));
    sleep(2000);
    let left = foreground() == main && !on_screen(main);
    let tip = b.open("tip", 200, 200, 120, 40);
    sleep(1500);
    b.close(tip);
    sleep(1500);
    t.check("after panning away, a tooltip doesn't pull the view back", left && !on_screen(main));
    t.call(json!({"op":"focus_window","hwnd":main.0 as isize}));
    sleep(500);

    // Esc mid-drag.
    let (spot, other_spot) = (t.canvas_rect(main), t.canvas_rect(other));
    t.overview();
    let from = t.on_canvas(main, 0.5, 0.5);
    hover(from);
    mouse(MOUSEEVENTF_LEFTDOWN);
    for k in 1..=8 {
        hover((from.0 + 12 * k, from.1 + 8 * k));
        sleep(16);
    }
    let dragged = !close(t.canvas_rect(main), spot);
    key(&[VK_ESCAPE]);
    sleep(150);
    mouse(MOUSEEVENTF_LEFTUP);
    sleep(300);
    let back = close(t.canvas_rect(main), spot) && close(t.canvas_rect(other), other_spot);
    t.check("Esc puts a dragged window back", dragged && back);
    t.call(json!({"op":"leave_stage"}));
    sleep(500);

    // Another resolution.
    let (spot, other_spot) = (t.canvas_rect(main), t.canvas_rect(other));
    let size = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    let smaller = if size.0 > 1024 { (1024, 768) } else { (800, 600) };
    if resolution(smaller) {
        sleep(3200);
        let kept = close(t.canvas_rect(main), spot) && close(t.canvas_rect(other), other_spot);
        t.check("another resolution leaves the canvas alone", kept);
        resolution(size);
        sleep(3200);
        let kept = close(t.canvas_rect(main), spot) && close(t.canvas_rect(other), other_spot);
        t.check("and so does going back", kept);
    } else {
        println!("skip  this display has no other resolution");
    }
    t.same_order("at the end");
    t.shot("end");

    drop((a, b));
    let alive = apeiron.try_wait().ok().flatten().is_none();
    t.check("Apeiron is still running", alive);
    let _ = apeiron.kill();
    let log = std::fs::read_to_string(data.join("Apeiron/log.txt")).unwrap_or_default();
    println!("---- Apeiron's log\n{log}");
    t.failed
}

struct Check {
    pipe: Pipe,
    failed: usize,
    shots: Option<std::path::PathBuf>,
}

impl Check {
    fn check(&mut self, what: &str, ok: bool) {
        println!("{}  {what}", if ok { "ok  " } else { "FAIL" });
        if !ok {
            self.failed += 1;
            self.shot(&format!("fail-{}", self.failed));
        }
    }

    fn call(&mut self, req: Value) -> Value {
        self.pipe.call(req)
    }

    fn overview(&mut self) {
        key(&[VK_CONTROL, VK_MENU, VK_Z]);
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(3) {
            sleep(100);
            let l = self.call(json!({"op":"get_layout"}));
            if l["stage"] == json!(true) && l["moving"] == json!(false) {
                sleep(150);
                return;
            }
        }
        self.check("the overview opens", false);
    }

    fn window(&mut self, h: HWND) -> Value {
        let l = self.call(json!({"op":"get_layout"}));
        let id = json!(h.0 as isize);
        l["windows"].as_array().and_then(|v| v.iter().find(|w| w["hwnd"] == id).cloned()).unwrap_or(Value::Null)
    }

    fn canvas_rect(&mut self, h: HWND) -> (i32, i32) {
        let r = &self.window(h)["canvas_rect"];
        let n = |k: usize| r[k].as_f64().map_or(i32::MIN / 2, |v| v.round() as i32);
        (n(0), n(1))
    }

    /// The screen point `fx`, `fy` of the way across `h`'s thumbnail.
    fn on_canvas(&mut self, h: HWND, fx: f64, fy: f64) -> (i32, i32) {
        let r = &self.window(h)["screen_rect"];
        let n = |k: usize| r[k].as_f64().unwrap_or(0.0);
        ((n(0) + n(2) * fx) as i32, (n(1) + n(3) * fy) as i32)
    }

    /// The canvas and Windows agree on what is in front of what.
    fn same_order(&mut self, when: &str) {
        let l = self.call(json!({"op":"get_layout"}));
        let canvas: Vec<isize> = l["windows"]
            .as_array()
            .map(|v| v.iter().filter(|w| w["away"] == json!(false) && w["tab_hidden"] == json!(false)).filter_map(|w| w["hwnd"].as_i64()).map(|h| h as isize).collect())
            .unwrap_or_default();
        let real: Vec<isize> = z_order().into_iter().map(|h| h.0 as isize).filter(|h| canvas.contains(h)).collect();
        self.check(&format!("windows are in the canvas's order {when}"), canvas == real);
    }

    fn shot(&self, name: &str) {
        let Some(dir) = &self.shots else { return };
        let _ = std::fs::create_dir_all(dir);
        unsafe {
            let (w, h) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
            let screen = GetDC(None);
            let mem = CreateCompatibleDC(Some(screen));
            let bmp = CreateCompatibleBitmap(screen, w, h);
            let old = SelectObject(mem, bmp.into());
            let _ = BitBlt(mem, 0, 0, w, h, Some(screen), 0, 0, SRCCOPY);
            let mut info = BITMAPINFO::default();
            info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
            (info.bmiHeader.biWidth, info.bmiHeader.biHeight) = (w, -h);
            (info.bmiHeader.biPlanes, info.bmiHeader.biBitCount) = (1, 32);
            let mut px = vec![0u8; (w * h * 4) as usize];
            GetDIBits(mem, bmp, 0, h as u32, Some(px.as_mut_ptr() as *mut _), &mut info, DIB_RGB_COLORS);
            for p in px.as_chunks_mut::<4>().0 {
                p.swap(0, 2);
                p[3] = 255;
            }
            SelectObject(mem, old);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(mem);
            ReleaseDC(None, screen);
            let _ = image::save_buffer(dir.join(format!("{name}.png")), &px, w as u32, h as u32, image::ColorType::Rgba8);
        }
    }
}

// ---- Apeiron's pipe --------------------------------------------------------------

struct Pipe {
    file: std::fs::File,
    reader: BufReader<std::fs::File>,
    id: u64,
}

impl Pipe {
    fn open() -> Pipe {
        let t = Instant::now();
        loop {
            if let Ok(file) = std::fs::OpenOptions::new().read(true).write(true).open(r"\\.\pipe\apeiron-v1") {
                let mut p = Pipe { reader: BufReader::new(file.try_clone().unwrap()), file, id: 0 };
                // Up once it answers with a layout.
                p.call(json!({"op":"get_layout"}));
                sleep(1500);
                return p;
            }
            assert!(t.elapsed() < Duration::from_secs(20), "Apeiron didn't start");
            sleep(200);
        }
    }

    fn call(&mut self, mut req: Value) -> Value {
        self.id += 1;
        req["id"] = json!(self.id);
        writeln!(self.file, "{req}").expect("Apeiron went away");
        let mut line = String::new();
        self.reader.read_line(&mut line).expect("Apeiron went away");
        let v: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
        if v["ok"] != json!(true) {
            println!("      {req} -> {}", line.trim());
        }
        v["data"].clone()
    }
}

// ---- mouse, keyboard, screen -------------------------------------------------------

fn sleep(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

fn send(i: INPUT) {
    unsafe { SendInput(&[i], std::mem::size_of::<INPUT>() as i32) };
}

fn mouse_input(flags: MOUSE_EVENT_FLAGS, x: i32, y: i32) {
    send(INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dx: x, dy: y, dwFlags: flags, ..Default::default() } } });
}

fn mouse(flags: MOUSE_EVENT_FLAGS) {
    mouse_input(flags, 0, 0);
}

fn hover((x, y): (i32, i32)) {
    let (w, h) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    let to = |v: i32, n: i32| (v * 65536 + 32768) / n;
    mouse_input(MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE, to(x, w), to(y, h));
}

fn click(p: (i32, i32)) {
    hover(p);
    sleep(60);
    mouse(MOUSEEVENTF_LEFTDOWN);
    sleep(40);
    mouse(MOUSEEVENTF_LEFTUP);
    // Never the first half of a double-click.
    sleep(600);
}

fn stroke(down: MOUSE_EVENT_FLAGS, up: MOUSE_EVENT_FLAGS, from: (i32, i32), by: (i32, i32)) {
    hover(from);
    sleep(80);
    mouse(down);
    sleep(80);
    for k in 1..=20 {
        hover((from.0 + by.0 * k / 20, from.1 + by.1 * k / 20));
        sleep(16);
    }
    // At rest before letting go: a drag, not a flick.
    sleep(250);
    mouse(up);
}

fn drag(from: (i32, i32), by: (i32, i32)) {
    stroke(MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, from, by);
}

fn pan(from: (i32, i32), by: (i32, i32)) {
    stroke(MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, from, by);
}

fn key(keys: &[VIRTUAL_KEY]) {
    let one = |vk: VIRTUAL_KEY, up: bool| {
        let flags = if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) };
        send(INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, dwFlags: flags, ..Default::default() } } });
        sleep(20);
    };
    keys.iter().for_each(|&k| one(k, false));
    keys.iter().rev().for_each(|&k| one(k, true));
}

fn rect(h: HWND) -> RECT {
    let mut r = RECT::default();
    let _ = unsafe { GetWindowRect(h, &mut r) };
    r
}

fn at(h: HWND, x: i32, y: i32) -> (i32, i32) {
    let r = rect(h);
    (r.left + x, r.top + y)
}

fn apart(a: HWND, b: HWND) -> (i32, i32) {
    let (a, b) = (rect(a), rect(b));
    (b.left - a.left, b.top - a.top)
}

fn close(a: (i32, i32), b: (i32, i32)) -> bool {
    let ok = (a.0 - b.0).abs() <= 2 && (a.1 - b.1).abs() <= 2;
    if !ok {
        println!("      {a:?} isn't {b:?}");
    }
    ok
}

/// Its middle is on the primary screen.
fn on_screen(h: HWND) -> bool {
    let r = rect(h);
    let (x, y) = ((r.left + r.right) / 2, (r.top + r.bottom) / 2);
    let (w, hgt) = unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) };
    x >= 0 && y >= 0 && x < w && y < hgt
}

fn foreground() -> HWND {
    unsafe { GetForegroundWindow() }
}

fn z_order() -> Vec<HWND> {
    unsafe extern "system" fn add(h: HWND, lp: LPARAM) -> BOOL {
        (*(lp.0 as *mut Vec<HWND>)).push(h);
        true.into()
    }
    let mut v: Vec<HWND> = Vec::new();
    let _ = unsafe { EnumWindows(Some(add), LPARAM(&mut v as *mut _ as isize)) };
    v
}

fn above(a: HWND, b: HWND) -> bool {
    let z = z_order();
    let at = |h| z.iter().position(|&o| o == h);
    matches!((at(a), at(b)), (Some(a), Some(b)) if a < b)
}

fn resolution((w, h): (i32, i32)) -> bool {
    let mode = DEVMODEW {
        dmSize: std::mem::size_of::<DEVMODEW>() as u16,
        dmFields: DM_PELSWIDTH | DM_PELSHEIGHT,
        dmPelsWidth: w as u32,
        dmPelsHeight: h as u32,
        ..Default::default()
    };
    unsafe { ChangeDisplaySettingsW(Some(&mode), CDS_TYPE(0)) == DISP_CHANGE_SUCCESSFUL }
}

// ---- a pretend app, in a process of its own ------------------------------------------

struct App {
    child: Child,
    to: ChildStdin,
    from: Receiver<String>,
}

impl App {
    fn start(name: &str) -> App {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--app", name])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let (tx, from) = channel();
        let out = child.stdout.take().unwrap();
        std::thread::spawn(move || BufReader::new(out).lines().map_while(Result::ok).for_each(|l| drop(tx.send(l))));
        App { to: child.stdin.take().unwrap(), child, from }
    }

    fn open(&mut self, kind: &str, x: i32, y: i32, w: i32, h: i32) -> HWND {
        writeln!(self.to, "{kind} {x} {y} {w} {h}").unwrap();
        let id = self.from.recv_timeout(Duration::from_secs(5)).expect("the app opens a window");
        HWND(id.parse::<isize>().unwrap() as *mut _)
    }

    fn close(&mut self, h: HWND) {
        writeln!(self.to, "close {}", h.0 as isize).unwrap();
    }

    /// The app does nothing else for `ms`.
    fn busy(&mut self, ms: u32) {
        writeln!(self.to, "busy {ms}").unwrap();
        sleep(60);
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.child.kill();
    }
}

const WM_LINE: u32 = WM_APP + 1;

fn app(name: &str) {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let class = WNDCLASSW {
            lpfnWndProc: Some(app_proc),
            lpszClassName: w!("ApeironCheck"),
            hbrBackground: HBRUSH(if name == "Editor" { 7 } else { 14 } as *mut _),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassW(&class);
        let thread = windows::Win32::System::Threading::GetCurrentThreadId();
        std::thread::spawn(move || {
            for line in std::io::stdin().lines().map_while(Result::ok) {
                let _ = PostThreadMessageW(thread, WM_LINE, WPARAM(0), LPARAM(Box::into_raw(Box::new(line)) as isize));
            }
            std::process::exit(0);
        });
        let mut first = None;
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if msg.hwnd.is_invalid() && msg.message == WM_LINE {
                command(name, &Box::from_raw(msg.lParam.0 as *mut String), &mut first);
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

unsafe fn command(name: &str, line: &str, first: &mut Option<HWND>) {
    let mut words = line.split(' ');
    let kind = words.next().unwrap_or("");
    let n: Vec<isize> = words.filter_map(|w| w.parse().ok()).collect();
    match kind {
        "busy" => sleep(n[0] as u64),
        "close" => {
            if let Some(f) = *first {
                let _ = EnableWindow(f, true);
            }
            let _ = DestroyWindow(HWND(n[0] as *mut _));
        }
        // Shown without taking the keyboard, as tooltips are.
        "tip" => {
            let (x, y, w, h) = (n[0] as i32, n[1] as i32, n[2] as i32, n[3] as i32);
            let ex = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST;
            let h = CreateWindowExW(ex, w!("ApeironCheck"), w!("tip"), WS_POPUP, x, y, w, h, None, None, None, None)
                .unwrap_or_default();
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            println!("{}", h.0 as isize);
        }
        _ => {
            let owner = if kind == "main" { None } else { *first };
            let title: Vec<u16> = format!("{name} {kind}").encode_utf16().chain([0]).collect();
            let (x, y, w, h) = (n[0] as i32, n[1] as i32, n[2] as i32, n[3] as i32);
            let style = if owner.is_some() { WS_POPUP | WS_CAPTION | WS_SYSMENU } else { WS_OVERLAPPEDWINDOW };
            let h = CreateWindowExW(WINDOW_EX_STYLE(0), w!("ApeironCheck"), PCWSTR(title.as_ptr()), style, x, y, w, h, owner, None, None, None)
                .unwrap_or_default();
            if kind == "modal" {
                if let Some(o) = owner {
                    let _ = EnableWindow(o, false);
                }
            }
            let _ = ShowWindow(h, SW_SHOW);
            let _ = SetForegroundWindow(h);
            first.get_or_insert(h);
            println!("{}", h.0 as isize);
        }
    }
}

unsafe extern "system" fn app_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_CLOSE {
        return LRESULT(0);
    }
    DefWindowProcW(h, msg, wp, lp)
}
