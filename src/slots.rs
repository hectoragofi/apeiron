//! Saved layouts: up to nine whole arrangements (camera, every window's
//! spot, size and maximized state, tab groups) kept in `layouts.json`, to
//! be put back later. Apps closed since are started again from what was
//! recorded of them: the exe, a packaged app's id, and the command line.
//!
//! Windows are recognised the way the layout does it (see
//! `layout::assign_by`): exe + class + title, then exe + class.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::layout::{assign_by, SavedTabs, WinKey};
use crate::settings::data_dir;

/// Slots are numbered 1 to this.
pub const SLOTS: u8 = 9;

/// One window as saved in a slot.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SlotWin {
    #[serde(flatten)]
    pub key: WinKey,
    /// Canvas rect of the whole window (invisible borders included).
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub maximized: bool,
    /// A maximized one's size when it isn't.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub normal: Option<(i32, i32)>,
    /// How to start it again: its exe's full path...
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
    /// ...a packaged app's id (started through the shell instead)...
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub aumid: String,
    /// ...and the arguments it was started with (often the document).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub args: String,
}

impl SlotWin {
    /// What starts it again: `(target, args)` for the shell, or None if
    /// nothing was recorded.
    pub fn launch(&self) -> Option<(String, String)> {
        if !self.aumid.is_empty() {
            return Some((format!("shell:AppsFolder\\{}", self.aumid), String::new()));
        }
        (!self.path.is_empty()).then(|| (self.path.clone(), launch_args(&self.args)))
    }
}

/// Arguments that only make sense from whoever started the process (COM
/// servers, a packaged app's host), or that start it without a window (a
/// browser kept running in the background), are dropped: started by hand,
/// it opens a plain window instead.
fn launch_args(args: &str) -> String {
    let lower = args.to_ascii_lowercase();
    const NOT_BY_HAND: [&str; 7] = [
        "-embedding",
        "/embedding",
        "-servername:",
        "/automation",
        "--no-startup-window",
        "--win-session-start",
        "--from-installer",
    ];
    if NOT_BY_HAND.iter().any(|a| lower.contains(a)) {
        String::new()
    } else {
        args.to_string()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Slot {
    /// 1 to `SLOTS`.
    pub n: u8,
    pub name: String,
    /// When it was saved (Unix seconds).
    pub saved: u64,
    /// Camera at 1:1 to land on.
    pub camera: (f64, f64),
    pub windows: Vec<SlotWin>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tabs: Vec<SavedTabs>,
    /// Index into `windows` of the one that had the keyboard.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focused: Option<usize>,
}

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Slots {
    slots: Vec<Slot>,
}

fn path() -> PathBuf {
    data_dir().join("layouts.json")
}

impl Slots {
    pub fn load() -> Slots {
        Slots::load_from(&path())
    }

    fn load_from(path: &Path) -> Slots {
        let Ok(json) = std::fs::read_to_string(path) else { return Slots::default() };
        match serde_json::from_str::<Slots>(&json) {
            Ok(mut s) => {
                s.slots.retain(|s| (1..=SLOTS).contains(&s.n));
                s.slots.sort_by_key(|s| s.n);
                s.slots.dedup_by_key(|s| s.n);
                s
            }
            Err(e) => {
                log!("ignoring unreadable layouts.json: {e}");
                Slots::default()
            }
        }
    }

    pub fn save(&self) {
        self.save_to(&path());
    }

    /// Written beside and renamed over, so a crash mid-write never leaves a
    /// torn file.
    fn save_to(&self, path: &Path) {
        let json = match serde_json::to_string_pretty(self) {
            Ok(j) => j,
            Err(e) => {
                log!("couldn't serialize layouts: {e}");
                return;
            }
        };
        let tmp = path.with_extension("json.tmp");
        if let Err(e) = std::fs::write(&tmp, json).and_then(|_| std::fs::rename(&tmp, path)) {
            log!("couldn't save layouts: {e}");
        }
    }

    /// Every saved slot, by number.
    pub fn all(&self) -> &[Slot] {
        &self.slots
    }

    pub fn get(&self, n: u8) -> Option<&Slot> {
        self.slots.iter().find(|s| s.n == n)
    }

    /// Stores `slot` under its number, replacing what was there.
    pub fn put(&mut self, slot: Slot) {
        self.slots.retain(|s| s.n != slot.n);
        self.slots.push(slot);
        self.slots.sort_by_key(|s| s.n);
    }

    pub fn remove(&mut self, n: u8) -> bool {
        let before = self.slots.len();
        self.slots.retain(|s| s.n != n);
        self.slots.len() != before
    }

    /// Where a save without a number goes: the first empty slot, or, with
    /// all nine taken, the one saved longest ago.
    pub fn next_free(&self) -> u8 {
        match (1..=SLOTS).find(|&n| self.get(n).is_none()) {
            Some(n) => n,
            None => self.slots.iter().min_by_key(|s| (s.saved, s.n)).map_or(1, |s| s.n),
        }
    }

    /// Bit `n` set for each slot `n` that's saved.
    pub fn mask(&self) -> u16 {
        self.slots.iter().fold(0, |m, s| m | (1 << s.n))
    }
}

/// For each live window (`keys`), the slot window it is, if any; each slot
/// window goes to one live window at most.
pub fn match_windows(slot: &Slot, keys: &[WinKey]) -> Vec<Option<usize>> {
    assign_by(&slot.windows, |w| &w.key, keys)
}

/// What to start again for the slot windows not `found`: one launch per
/// distinct target and arguments (an app asked twice for the same thing
/// opens it once), in slot order.
pub fn relaunches(slot: &Slot, found: &[bool]) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for (w, _) in slot.windows.iter().zip(found).filter(|(_, f)| !**f) {
        if let Some(l) = w.launch() {
            if !out.contains(&l) {
                out.push(l);
            }
        }
    }
    out
}

/// A name for a new slot from its apps: "Code, Chrome and 2 more".
pub fn default_name(wins: &[SlotWin]) -> String {
    let mut apps: Vec<String> = Vec::new();
    for w in wins {
        let app = w.key.exe.trim_end_matches(".exe");
        if app.is_empty() {
            continue;
        }
        let mut c = app.chars();
        let pretty: String = c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default();
        if !apps.contains(&pretty) {
            apps.push(pretty);
        }
    }
    match apps.len() {
        0 => "Empty canvas".into(),
        1 => apps[0].clone(),
        2 => format!("{} and {}", apps[0], apps[1]),
        3 => format!("{}, {} and {}", apps[0], apps[1], apps[2]),
        n => format!("{}, {} and {} more", apps[0], apps[1], n - 2),
    }
}

/// "just now", "5 minutes ago", "yesterday", "3 days ago".
pub fn ago(then: u64, now: u64) -> String {
    let s = now.saturating_sub(then);
    let plural = |n: u64, unit: &str| if n == 1 { format!("1 {unit} ago") } else { format!("{n} {unit}s ago") };
    match s {
        0..60 => "just now".into(),
        60..3600 => plural(s / 60, "minute"),
        3600..86400 => plural(s / 3600, "hour"),
        86400..172800 => "yesterday".into(),
        _ if s < 60 * 86400 => plural(s / 86400, "day"),
        _ => plural(s / (30 * 86400), "month"),
    }
}

/// The arguments of a process command line: everything after the program,
/// which may be quoted.
pub fn args_of(cmdline: &str) -> String {
    let s = cmdline.trim_start();
    let rest = match s.strip_prefix('"') {
        Some(q) => q.find('"').map_or("", |i| &q[i + 1..]),
        None => s.find(char::is_whitespace).map_or("", |i| &s[i..]),
    };
    rest.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(exe: &str, class: &str, title: &str) -> WinKey {
        WinKey { exe: exe.into(), class: class.into(), title: title.into() }
    }

    fn win(k: WinKey, x: f64) -> SlotWin {
        SlotWin { key: k, x, y: 0.0, w: 800.0, h: 600.0, maximized: false, normal: None, path: String::new(), aumid: String::new(), args: String::new() }
    }

    fn slot(n: u8, saved: u64, windows: Vec<SlotWin>) -> Slot {
        Slot { n, name: format!("s{n}"), saved, camera: (1.0, 2.0), windows, tabs: Vec::new(), focused: None }
    }

    #[test]
    fn slots_save_load_and_replace() {
        let dir = std::env::temp_dir().join(format!("apeiron-test-slots-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("layouts.json");
        let mut s = Slots::default();
        let mut w = win(key("code.exe", "Chrome_WidgetWin_1", "main.rs"), -300.5);
        (w.maximized, w.path, w.args) = (true, r"C:\Code\Code.exe".into(), r#""C:\a b\x.rs""#.into());
        s.put(slot(3, 10, vec![w]));
        s.put(slot(1, 20, Vec::new()));
        s.put(slot(3, 30, Vec::new()));
        s.save_to(&file);
        assert!(!dir.join("layouts.json.tmp").exists());
        let back = Slots::load_from(&file);
        assert_eq!(back.all().iter().map(|s| (s.n, s.saved)).collect::<Vec<_>>(), vec![(1, 20), (3, 30)]);
        assert_eq!(back.mask(), 0b1010);
        let mut back = back;
        assert!(back.remove(1));
        assert!(!back.remove(1));
        // Bad numbers and duplicates in a hand-edited file are dropped.
        std::fs::write(&file, r#"{"slots":[{"n":0,"name":"","saved":0,"camera":[0,0],"windows":[]},
            {"n":2,"name":"a","saved":0,"camera":[0,0],"windows":[]},{"n":2,"name":"b","saved":0,"camera":[0,0],"windows":[]}]}"#)
            .unwrap();
        assert_eq!(Slots::load_from(&file).all().len(), 1);
        std::fs::write(&file, "{ nope").unwrap();
        assert_eq!(Slots::load_from(&file), Slots::default());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn next_free_fills_gaps_then_reuses_the_oldest() {
        let mut s = Slots::default();
        assert_eq!(s.next_free(), 1);
        s.put(slot(1, 5, Vec::new()));
        s.put(slot(3, 1, Vec::new()));
        assert_eq!(s.next_free(), 2);
        for n in 1..=SLOTS {
            if s.get(n).is_none() {
                s.put(slot(n, 100 + n as u64, Vec::new()));
            }
        }
        assert_eq!(s.next_free(), 3);
    }

    #[test]
    fn windows_match_exactly_then_by_app() {
        let s = slot(
            1,
            0,
            vec![
                win(key("code.exe", "C", "a.rs"), 1.0),
                win(key("code.exe", "C", "b.rs"), 2.0),
                win(key("notepad.exe", "N", "x"), 3.0),
            ],
        );
        let live = [key("code.exe", "C", "renamed"), key("code.exe", "C", "a.rs"), key("paint.exe", "P", "")];
        assert_eq!(match_windows(&s, &live), vec![Some(1), Some(0), None]);
        let found = [true, true, false];
        assert!(relaunches(&s, &found).is_empty());
    }

    #[test]
    fn relaunches_once_per_target() {
        let mut a = win(key("notepad.exe", "N", "x"), 1.0);
        a.path = r"C:\Windows\notepad.exe".into();
        a.args = "x.txt".into();
        let b = a.clone();
        let mut c = a.clone();
        c.args = "y.txt".into();
        let mut d = win(key("applicationframehost.exe", "ApplicationFrameWindow", "Calculator"), 0.0);
        d.aumid = "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App".into();
        d.path = r"C:\Windows\System32\ApplicationFrameHost.exe".into();
        let mut e = a.clone();
        e.args = "-Embedding".into();
        let none = win(key("x.exe", "X", ""), 0.0);
        let s = slot(1, 0, vec![a, b, c, d, e, none]);
        assert_eq!(
            relaunches(&s, &[false; 6]),
            vec![
                (r"C:\Windows\notepad.exe".to_string(), "x.txt".to_string()),
                (r"C:\Windows\notepad.exe".to_string(), "y.txt".to_string()),
                (r"shell:AppsFolder\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App".to_string(), String::new()),
                (r"C:\Windows\notepad.exe".to_string(), String::new()),
            ]
        );
    }

    #[test]
    fn command_line_arguments() {
        assert_eq!(args_of(r#""C:\Program Files\App\app.exe" --new "C:\a b.txt""#), r#"--new "C:\a b.txt""#);
        assert_eq!(args_of(r"C:\Windows\notepad.exe  x.txt"), "x.txt");
        assert_eq!(args_of(r"C:\Windows\Explorer.EXE"), "");
        assert_eq!(args_of(r#""C:\x.exe""#), "");
    }

    #[test]
    fn names_and_ages() {
        let w = |e: &str| win(key(e, "", ""), 0.0);
        assert_eq!(default_name(&[]), "Empty canvas");
        assert_eq!(default_name(&[w("code.exe"), w("code.exe")]), "Code");
        assert_eq!(default_name(&[w("code.exe"), w("chrome.exe"), w("")]), "Code and Chrome");
        assert_eq!(default_name(&[w("a.exe"), w("b.exe"), w("c.exe"), w("d.exe"), w("e.exe")]), "A, B and 3 more");
        assert_eq!(ago(100, 130), "just now");
        assert_eq!(ago(0, 60), "1 minute ago");
        assert_eq!(ago(0, 7300), "2 hours ago");
        assert_eq!(ago(0, 90000), "yesterday");
        assert_eq!(ago(0, 5 * 86400), "5 days ago");
        assert_eq!(ago(0, 90 * 86400), "3 months ago");
    }
}
