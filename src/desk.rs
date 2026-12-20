//! The desktop's files on the canvas floor.
//!
//! The files and folders of the user's Desktop and the Public Desktop are
//! drawn in one screen-sized area of the canvas (the "desktop" region, kept
//! with the layout's regions), on a grid like Explorer's: they pan and zoom
//! with everything else. The engine owns the items and their spots and
//! publishes a [`View`] the UI draws; this module holds the pure grid math,
//! the saved spots, reading and watching the folders, and the shell calls
//! behind opening, renaming, deleting, the right-click menu and dragging a
//! file into an app.
//!
//! Shell calls that run a modal loop (a menu, a drag, a confirmation) are
//! queued with [`defer`] and run by the engine once it has let go of the
//! canvas, so the canvas keeps working while they're up.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use serde::{Deserialize, Serialize};

use crate::settings::data_dir;

/// The name of the canvas region the desktop lives in.
pub const REGION: &str = "desktop";
/// Height (logical px) of the desktop box's title bar on the overview: the
/// handle that drags the whole desktop around the canvas.
pub const BAR_H: f64 = 22.0;
/// One grid cell, in logical pixels at zoom 1 (like Explorer's spacing at
/// its medium icon size).
pub const CELL_W: f64 = 84.0;
pub const CELL_H: f64 = 100.0;
/// Space between the region's edge and the first cells, logical pixels.
pub const MARGIN: f64 = 8.0;
/// Icon size, logical pixels at zoom 1.
pub const ICON: f64 = 48.0;

// ---- the grid -------------------------------------------------------------

/// A cell: column, row.
pub type Cell = (i32, i32);

/// The desktop region's grid, in canvas pixels. Columns fill top to bottom,
/// then left to right, as on the Windows desktop.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    pub origin: (f64, f64),
    pub cell: (f64, f64),
    pub cols: i32,
    pub rows: i32,
}

impl Grid {
    /// The grid for region `[x, y, w, h]` with cells `cell` big and `margin`
    /// around them.
    pub fn new([x, y, w, h]: [f64; 4], cell: (f64, f64), margin: f64) -> Grid {
        let fit = |len: f64, c: f64| (((len - 2.0 * margin) / c).floor() as i32).max(1);
        Grid { origin: (x + margin, y + margin), cell, cols: fit(w, cell.0), rows: fit(h, cell.1) }
    }

    /// Top-left of a cell on the canvas.
    pub fn pos(&self, (c, r): Cell) -> (f64, f64) {
        (self.origin.0 + c as f64 * self.cell.0, self.origin.1 + r as f64 * self.cell.1)
    }

    /// The cell under canvas point `p`, pulled into the grid.
    pub fn cell_at(&self, p: (f64, f64)) -> Cell {
        let c = ((p.0 - self.origin.0) / self.cell.0).floor() as i32;
        let r = ((p.1 - self.origin.1) / self.cell.1).floor() as i32;
        (c.clamp(0, self.cols - 1), r.clamp(0, self.rows - 1))
    }

    pub fn contains(&self, (c, r): Cell) -> bool {
        (0..self.cols).contains(&c) && (0..self.rows).contains(&r)
    }

    /// The first free cell in reading order (down the columns); past a full
    /// grid, further columns to the right.
    pub fn first_free(&self, taken: &HashSet<Cell>) -> Cell {
        (0..)
            .flat_map(|c| (0..self.rows).map(move |r| (c, r)))
            .find(|cell| !taken.contains(cell))
            .unwrap_or((0, 0))
    }

    /// The free cell nearest `want` (ties go to reading order), or
    /// `first_free` if the grid is full.
    pub fn nearest_free(&self, want: Cell, taken: &HashSet<Cell>) -> Cell {
        let mut best: Option<(i64, Cell)> = None;
        for c in 0..self.cols {
            for r in 0..self.rows {
                if taken.contains(&(c, r)) {
                    continue;
                }
                let (dc, dr) = ((c - want.0) as i64, (r - want.1) as i64);
                let d = dc * dc + dr * dr;
                if best.is_none_or(|(bd, _)| d < bd) {
                    best = Some((d, (c, r)));
                }
            }
        }
        best.map_or_else(|| self.first_free(taken), |(_, cell)| cell)
    }
}

/// Spots for `keys` on `grid`: a saved spot is kept if it's on the grid and
/// nobody before took it; everything else goes in the first free cells.
pub fn arrange(keys: &[String], saved: &HashMap<String, Cell>, grid: &Grid) -> Vec<Cell> {
    let mut taken = HashSet::new();
    let mut out: Vec<Option<Cell>> = keys
        .iter()
        .map(|k| {
            let cell = saved.get(k).copied().filter(|&c| grid.contains(c) && !taken.contains(&c))?;
            taken.insert(cell);
            Some(cell)
        })
        .collect();
    for slot in out.iter_mut().filter(|s| s.is_none()) {
        let cell = grid.first_free(&taken);
        taken.insert(cell);
        *slot = Some(cell);
    }
    out.into_iter().map(|c| c.unwrap_or((0, 0))).collect()
}

/// Where the items `moving` (indices into `cells`) land when dragged by
/// `delta` canvas pixels: each into the cell under its centre, or the free
/// cell nearest that if another item is there.
pub fn drop_cells(grid: &Grid, cells: &[Cell], moving: &[usize], delta: (f64, f64)) -> Vec<Cell> {
    let mut out = cells.to_vec();
    let mut taken: HashSet<Cell> = cells.iter().enumerate().filter(|(i, _)| !moving.contains(i)).map(|(_, &c)| c).collect();
    for &i in moving {
        let Some(&cell) = cells.get(i) else { continue };
        let (x, y) = grid.pos(cell);
        let centre = (x + grid.cell.0 / 2.0 + delta.0, y + grid.cell.1 / 2.0 + delta.1);
        let want = grid.cell_at(centre);
        let got = if taken.contains(&want) { grid.nearest_free(want, &taken) } else { want };
        taken.insert(got);
        out[i] = got;
    }
    out
}

/// The file name a rename to `typed` gives `file_name`, shown as `shown`.
/// Where the shown name hides the extension (shortcuts, and every file when
/// extensions are hidden), it's kept. None if the name can't be used.
pub fn renamed(file_name: &str, shown: &str, typed: &str) -> Option<String> {
    let typed = typed.trim().trim_end_matches('.');
    if typed.is_empty() || typed.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']) {
        return None;
    }
    let ext = Path::new(file_name).extension().and_then(|e| e.to_str()).filter(|_| file_name != shown);
    let name = match ext {
        Some(ext) if !typed.to_lowercase().ends_with(&format!(".{}", ext.to_lowercase())) => format!("{typed}.{ext}"),
        _ => typed.to_string(),
    };
    (name != file_name).then_some(name)
}

// ---- saved spots ------------------------------------------------------------

/// Where each file was put, by its lowercase path.
#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Store {
    pub cells: HashMap<String, Cell>,
}

impl Store {
    pub fn load() -> Store {
        Store::load_from(&data_dir().join("desktop.json"))
    }

    pub fn save(&self) {
        if let Err(e) = self.save_to(&data_dir().join("desktop.json")) {
            log!("desktop: couldn't save icon spots: {e}");
        }
    }

    fn load_from(path: &Path) -> Store {
        std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    fn save_to(&self, path: &Path) -> std::io::Result<()> {
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self).map_err(std::io::Error::other)?)?;
        std::fs::rename(&tmp, path)
    }
}

/// An item's key: its path, lowercase (Windows paths ignore case).
pub fn key(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}

// ---- what the UI draws -------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct ItemView {
    pub key: String,
    pub path: String,
    pub name: String,
    /// Top-left of its cell on the canvas.
    pub x: f64,
    pub y: f64,
    pub selected: bool,
}

/// Published by the engine whenever the desktop changes.
#[derive(Clone, Debug, Default)]
pub struct View {
    /// The region `[x, y, w, h]` on the canvas; None when the feature is off.
    pub region: Option<[f64; 4]>,
    /// Cell and icon size in canvas pixels.
    pub cell: (f64, f64),
    pub icon: f64,
    pub items: Vec<ItemView>,
    /// How far the selected items are being dragged, canvas pixels.
    pub drag: (f64, f64),
    /// The item being renamed (its label is an edit box meanwhile).
    pub renaming: Option<String>,
}

static VIEW: RwLock<Option<Arc<View>>> = RwLock::new(None);

pub fn publish(view: View) {
    *VIEW.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(view));
}

pub fn view() -> Arc<View> {
    VIEW.read().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_default()
}

// ---- the folders ----------------------------------------------------------------

use windows::core::{Interface, PCSTR, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Storage::FileSystem::{
    FindCloseChangeNotification, FindFirstChangeNotificationW, FindNextChangeNotification, FILE_FLAGS_AND_ATTRIBUTES,
    FILE_NOTIFY_CHANGE_ATTRIBUTES, FILE_NOTIFY_CHANGE_DIR_NAME, FILE_NOTIFY_CHANGE_FILE_NAME,
};
use windows::Win32::System::Com::{CoTaskMemFree, IDataObject};
use windows::Win32::System::Threading::{WaitForMultipleObjects, INFINITE};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn wide_path(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    p.as_os_str().encode_wide().chain(Some(0)).collect()
}

/// The user's Desktop folder and the Public Desktop, as they exist.
pub fn folders() -> Vec<PathBuf> {
    [FOLDERID_Desktop, FOLDERID_PublicDesktop]
        .iter()
        .filter_map(|id| unsafe {
            let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
            let path = p.to_string().ok().map(PathBuf::from);
            CoTaskMemFree(Some(p.0 as *const _));
            path
        })
        .filter(|p| p.is_dir())
        .collect()
}

/// A file or folder on the desktop and the name Explorer shows for it.
pub struct Found {
    pub path: PathBuf,
    pub name: String,
}

/// Everything on the desktop except hidden and system files (desktop.ini),
/// sorted by name.
pub fn scan() -> Vec<Found> {
    use std::os::windows::fs::MetadataExt;
    const HIDDEN: u32 = 0x2;
    const SYSTEM: u32 = 0x4;
    let mut out = Vec::new();
    for dir in folders() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for e in entries.flatten() {
            let Ok(meta) = e.metadata() else { continue };
            if meta.file_attributes() & (HIDDEN | SYSTEM) != 0 {
                continue;
            }
            let path = e.path();
            let name = display_name(&path).unwrap_or_else(|| e.file_name().to_string_lossy().into_owned());
            out.push(Found { path, name });
        }
    }
    out.sort_by_cached_key(|f| f.name.to_lowercase());
    out
}

/// The name Explorer shows (shortcuts without ".lnk", extensions hidden if
/// the user hides them).
fn display_name(path: &Path) -> Option<String> {
    let w = wide_path(path);
    let mut info = SHFILEINFOW::default();
    let ok = unsafe {
        SHGetFileInfoW(
            PCWSTR(w.as_ptr()),
            FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut info),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_DISPLAYNAME,
        )
    };
    if ok == 0 {
        return None;
    }
    let len = info.szDisplayName.iter().position(|&c| c == 0).unwrap_or(info.szDisplayName.len());
    Some(String::from_utf16_lossy(&info.szDisplayName[..len])).filter(|s| !s.is_empty())
}

/// Watches the desktop folders on a thread of its own; posts `msg` to
/// `engine` (a little after a burst of changes) whenever something in them
/// is added, removed or renamed.
pub fn watch(engine: isize, msg: u32) {
    let spawned = std::thread::Builder::new().name("desktop-watch".into()).spawn(move || unsafe {
        let handles: Vec<_> = folders()
            .iter()
            .filter_map(|dir| {
                let w = wide_path(dir);
                let filter = FILE_NOTIFY_CHANGE_FILE_NAME | FILE_NOTIFY_CHANGE_DIR_NAME | FILE_NOTIFY_CHANGE_ATTRIBUTES;
                FindFirstChangeNotificationW(PCWSTR(w.as_ptr()), false, filter).ok()
            })
            .collect();
        if handles.is_empty() {
            log!("desktop: can't watch the desktop folders");
            return;
        }
        loop {
            let i = WaitForMultipleObjects(&handles, false, INFINITE).0 as usize;
            let Some(&h) = handles.get(i) else { break };
            // Copies and unzips come in bursts.
            std::thread::sleep(std::time::Duration::from_millis(200));
            if FindNextChangeNotification(h).is_err() {
                break;
            }
            let _ = PostMessageW(Some(HWND(engine as *mut _)), msg, WPARAM(0), LPARAM(0));
        }
        for h in handles {
            let _ = FindCloseChangeNotification(h);
        }
    });
    if let Err(e) = spawned {
        log!("desktop: no folder watcher: {e}");
    }
}

// ---- shell calls ------------------------------------------------------------

/// A shell call that runs a modal loop, queued until the canvas is free.
pub enum Op {
    /// The shell's own right-click menu for these items, at a screen point.
    Menu(Vec<PathBuf>, (i32, i32)),
    Open(Vec<PathBuf>),
    /// To the Recycle Bin (or for good, with Shift), as Explorer does it,
    /// confirmation and all.
    Delete(Vec<PathBuf>, bool),
    Copy(Vec<PathBuf>, bool),
    /// Drag these into whatever app is under the pointer (the button is down).
    DragOut(Vec<PathBuf>),
}

/// What came of a shell call that the engine has to finish.
pub enum Outcome {
    /// "Rename" picked in the shell menu: rename inline.
    Rename(PathBuf),
    /// A drag into an app ended.
    Dropped,
}

thread_local! {
    static PENDING: RefCell<Vec<Op>> = const { RefCell::new(Vec::new()) };
    /// The shell menu that's up, for its owner-drawn submenus.
    static MENU: RefCell<Option<(Option<IContextMenu3>, Option<IContextMenu2>)>> = const { RefCell::new(None) };
}

pub fn defer(op: Op) {
    PENDING.with(|p| p.borrow_mut().push(op));
}

/// Runs the queued shell calls on this (the engine's) thread, owned by `owner`.
pub fn run_pending(owner: HWND) -> Vec<Outcome> {
    let ops = PENDING.with(|p| std::mem::take(&mut *p.borrow_mut()));
    let mut out = Vec::new();
    for op in ops {
        match op {
            Op::Menu(paths, at) => out.extend(shell_menu(owner, &paths, at)),
            Op::Open(paths) => paths.iter().for_each(|p| open(owner, p)),
            Op::Delete(paths, shift) => verb(owner, &paths, "delete", shift),
            Op::Copy(paths, cut) => verb(owner, &paths, if cut { "cut" } else { "copy" }, false),
            Op::DragOut(paths) => {
                drag_out(owner, &paths);
                out.push(Outcome::Dropped);
            }
        }
    }
    out
}

fn open(owner: HWND, path: &Path) {
    let file = wide_path(path);
    let dir = path.parent().map(wide_path);
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_INVOKEIDLIST | SEE_MASK_FLAG_LOG_USAGE,
        hwnd: owner,
        lpFile: PCWSTR(file.as_ptr()),
        lpDirectory: dir.as_ref().map_or(PCWSTR::null(), |d| PCWSTR(d.as_ptr())),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe {
        // The app that opens may bring its window to the front.
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        if let Err(e) = ShellExecuteExW(&mut info) {
            log!("desktop: couldn't open {}: {e}", path.display());
        }
    }
}

/// Absolute ID lists for paths, freed on drop.
struct Pidls(Vec<*mut ITEMIDLIST>);

impl Pidls {
    fn of(paths: &[PathBuf]) -> Pidls {
        let mut v = Vec::new();
        for p in paths {
            let w = wide_path(p);
            let mut pidl = std::ptr::null_mut();
            if unsafe { SHParseDisplayName(PCWSTR(w.as_ptr()), None, &mut pidl, 0, None) }.is_ok() && !pidl.is_null() {
                v.push(pidl);
            }
        }
        Pidls(v)
    }
}

impl Drop for Pidls {
    fn drop(&mut self) {
        for &p in &self.0 {
            unsafe { CoTaskMemFree(Some(p as *const _)) };
        }
    }
}

/// The folder holding `paths[0]` and the UI object `T` for the items in it
/// (the others only if they share that folder).
fn ui_object<T: windows::core::Interface>(owner: HWND, paths: &[PathBuf]) -> Option<T> {
    let first = paths.first()?;
    let same: Vec<PathBuf> = paths.iter().filter(|p| p.parent() == first.parent()).cloned().collect();
    let pidls = Pidls::of(&same);
    let head = *pidls.0.first()?;
    unsafe {
        let folder: IShellFolder = match SHBindToParent(head, None) {
            Ok(f) => f,
            Err(e) => {
                log!("desktop: no shell folder for {}: {e}", first.display());
                return None;
            }
        };
        let children: Vec<*const ITEMIDLIST> = pidls.0.iter().map(|&p| ILFindLastID(p) as *const _).collect();
        folder.GetUIObjectOf(owner, &children, None).map_err(|e| log!("desktop: shell object: {e}")).ok()
    }
}

const FIRST_CMD: u32 = 1;

fn shell_menu(owner: HWND, paths: &[PathBuf], (x, y): (i32, i32)) -> Option<Outcome> {
    let cm: IContextMenu = ui_object(owner, paths)?;
    unsafe {
        let menu = CreatePopupMenu().ok()?;
        let flags = CMF_NORMAL | CMF_CANRENAME | if windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState(0x10) < 0 { CMF_EXTENDEDVERBS } else { 0 };
        if cm.QueryContextMenu(menu, 0, FIRST_CMD, 0x7FFF, flags).is_err() {
            let _ = DestroyMenu(menu);
            return None;
        }
        MENU.with(|m| *m.borrow_mut() = Some((cm.cast().ok(), cm.cast().ok())));
        // Like a tray menu: owned by a window of ours in front, so a click
        // elsewhere closes it.
        let _ = SetForegroundWindow(owner);
        let cmd = TrackPopupMenuEx(menu, (TPM_RETURNCMD | TPM_RIGHTBUTTON).0, x, y, owner, None).0 as u32;
        let _ = PostMessageW(Some(owner), WM_NULL, WPARAM(0), LPARAM(0));
        MENU.with(|m| m.borrow_mut().take());
        let mut out = None;
        if cmd >= FIRST_CMD {
            let id = (cmd - FIRST_CMD) as usize;
            let mut name = [0u8; 64];
            let verb = cm
                .GetCommandString(id, GCS_VERBA, None, windows::core::PSTR(name.as_mut_ptr()), name.len() as u32)
                .ok()
                .map(|_| String::from_utf8_lossy(&name[..name.iter().position(|&b| b == 0).unwrap_or(0)]).into_owned());
            if verb.as_deref() == Some("rename") {
                out = paths.first().cloned().map(Outcome::Rename);
            } else {
                invoke(&cm, owner, PCSTR(id as *const u8), (x, y), false);
            }
        }
        let _ = DestroyMenu(menu);
        out
    }
}

/// Runs a named verb (`delete`, `copy`, ...) on the items.
fn verb(owner: HWND, paths: &[PathBuf], name: &str, shift: bool) {
    let Some(cm) = ui_object::<IContextMenu>(owner, paths) else { return };
    let name = std::ffi::CString::new(name).unwrap_or_default();
    unsafe {
        // Some handlers only know their verbs once the menu has been built.
        if let Ok(menu) = CreatePopupMenu() {
            let _ = cm.QueryContextMenu(menu, 0, FIRST_CMD, 0x7FFF, CMF_NORMAL);
            invoke(&cm, owner, PCSTR(name.as_ptr() as *const u8), (0, 0), shift);
            let _ = DestroyMenu(menu);
        }
    }
}

unsafe fn invoke(cm: &IContextMenu, owner: HWND, verb: PCSTR, (x, y): (i32, i32), shift: bool) {
    const CMIC_MASK_SHIFT_DOWN: u32 = 0x1000_0000;
    const CMIC_MASK_PTINVOKE: u32 = 0x2000_0000;
    let info = CMINVOKECOMMANDINFOEX {
        cbSize: std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32,
        fMask: CMIC_MASK_PTINVOKE | if shift { CMIC_MASK_SHIFT_DOWN } else { 0 },
        hwnd: owner,
        lpVerb: verb,
        nShow: SW_SHOWNORMAL.0,
        ptInvoke: POINT { x, y },
        ..Default::default()
    };
    let _ = AllowSetForegroundWindow(ASFW_ANY);
    if let Err(e) = cm.InvokeCommand(&info as *const _ as *const CMINVOKECOMMANDINFO) {
        log!("desktop: shell command failed: {e}");
    }
}

/// While the shell menu is up, its owner-drawn parts ("Send to", "Open
/// with") are drawn by the menu's handler: the owner's messages go there.
pub fn menu_msg(msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
    if !matches!(msg, WM_INITMENUPOPUP | WM_DRAWITEM | WM_MEASUREITEM | WM_MENUCHAR) {
        return None;
    }
    let (cm3, cm2) = MENU.with(|m| m.borrow().clone())?;
    unsafe {
        if let Some(cm3) = cm3 {
            let mut r = LRESULT(0);
            if cm3.HandleMenuMsg2(msg, wp, lp, Some(&mut r as *mut LRESULT)).is_ok() {
                return Some(r);
            }
        } else if let Some(cm2) = cm2 {
            if cm2.HandleMenuMsg(msg, wp, lp).is_ok() {
                return Some(LRESULT(0));
            }
        }
    }
    None
}

/// Hands the files to OLE drag and drop: the app under the pointer takes
/// them as it would from Explorer. Returns once they're dropped.
fn drag_out(owner: HWND, paths: &[PathBuf]) {
    use windows::Win32::System::Ole::{DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE};
    let Some(data) = ui_object::<IDataObject>(owner, paths) else { return };
    let effects = DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK;
    match unsafe { SHDoDragDrop(Some(owner), &data, None, effects) } {
        Ok(effect) => log!("desktop: dragged {} item(s) out ({:#x})", paths.len(), effect.0),
        Err(e) => log!("desktop: drag out failed: {e}"),
    }
}

/// Renames `path` to what was typed over its shown name. The new path, or
/// None if nothing changed or it failed (logged).
pub fn rename(path: &Path, shown: &str, typed: &str) -> Option<PathBuf> {
    let file_name = path.file_name()?.to_string_lossy().into_owned();
    let new_name = renamed(&file_name, shown, typed)?;
    let to = path.with_file_name(&new_name);
    if to.exists() && key(&to) != key(path) {
        log!("desktop: {new_name} already exists");
        return None;
    }
    match std::fs::rename(path, &to) {
        Ok(()) => {
            let (a, b) = (wide_path(path), wide_path(&to));
            unsafe {
                SHChangeNotify(SHCNE_RENAMEITEM, SHCNF_PATHW, Some(a.as_ptr() as *const _), Some(b.as_ptr() as *const _));
            }
            Some(to)
        }
        Err(e) => {
            log!("desktop: couldn't rename {}: {e}", path.display());
            None
        }
    }
}

// ---- renaming in place ------------------------------------------------------------

thread_local! {
    /// The edit box and its font.
    static EDIT: RefCell<Option<(HWND, windows::Win32::Graphics::Gdi::HFONT)>> = const { RefCell::new(None) };
}

/// Opens an edit box over the label at `r` (screen pixels) with `text`,
/// its name part selected. Enter or clicking away posts `done` to `owner`
/// with 1, Esc with 0.
pub fn start_edit(owner: HWND, done: u32, r: RECT, text: &str, font_px: i32) -> bool {
    use windows::Win32::Graphics::Gdi::{CreateFontIndirectW, LOGFONTW};
    end_edit();
    unsafe {
        let Ok(instance) = windows::Win32::System::LibraryLoader::GetModuleHandleW(None) else { return false };
        let style = WS_POPUP | WS_BORDER | WINDOW_STYLE((ES_CENTER | ES_AUTOHSCROLL) as u32);
        let Ok(edit) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            windows::core::w!("EDIT"),
            PCWSTR(wide(text).as_ptr()),
            style,
            r.left,
            r.top,
            r.right - r.left,
            r.bottom - r.top,
            Some(owner),
            None,
            Some(instance.into()),
            None,
        ) else {
            return false;
        };
        let mut lf = LOGFONTW::default();
        let _ = SystemParametersInfoW(
            SPI_GETICONTITLELOGFONT,
            std::mem::size_of::<LOGFONTW>() as u32,
            Some(&mut lf as *mut _ as *mut _),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        lf.lfHeight = -font_px.max(8);
        let font = CreateFontIndirectW(&lf);
        SendMessageW(edit, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
        let _ = SetWindowSubclass(edit, Some(edit_proc), 1, 0);
        *EDIT_TARGET.lock().unwrap_or_else(|e| e.into_inner()) = (owner.0 as isize, done);
        let _ = ShowWindow(edit, SW_SHOW);
        crate::engine::wins::activate(edit);
        let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(edit));
        // The name without its extension, as Explorer selects it.
        let stem = match text.rfind('.') {
            Some(i) if i > 0 => text[..i].encode_utf16().count(),
            _ => text.encode_utf16().count(),
        };
        const EM_SETSEL: u32 = 0x00B1;
        SendMessageW(edit, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(stem as isize)));
        EDIT.with(|e| *e.borrow_mut() = Some((edit, font)));
        true
    }
}

/// The edit box's owner and message, kept with it.
static EDIT_TARGET: std::sync::Mutex<(isize, u32)> = std::sync::Mutex::new((0, 0));

fn post_done(commit: bool) {
    let (owner, msg) = *EDIT_TARGET.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        let _ = PostMessageW(Some(HWND(owner as *mut _)), msg, WPARAM(commit as usize), LPARAM(0));
    }
}

unsafe extern "system" fn edit_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
    const VK_RETURN: usize = 0x0D;
    const VK_ESCAPE: usize = 0x1B;
    match msg {
        WM_GETDLGCODE => return LRESULT(DLGC_WANTALLKEYS as isize),
        WM_KEYDOWN if wp.0 == VK_RETURN => {
            post_done(true);
            return LRESULT(0);
        }
        WM_KEYDOWN if wp.0 == VK_ESCAPE => {
            post_done(false);
            return LRESULT(0);
        }
        // No beep for the Enter and Esc the box doesn't type.
        WM_CHAR if wp.0 == VK_RETURN || wp.0 == VK_ESCAPE => return LRESULT(0),
        WM_KILLFOCUS => post_done(true),
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

/// What's typed in the edit box, if one is open.
pub fn edit_text() -> Option<String> {
    let (edit, _) = EDIT.with(|e| *e.borrow())?;
    unsafe {
        let len = GetWindowTextLengthW(edit).max(0) as usize;
        let mut buf = vec![0u16; len + 1];
        let n = GetWindowTextW(edit, &mut buf).max(0) as usize;
        Some(String::from_utf16_lossy(&buf[..n]))
    }
}

/// Closes the edit box, if one is open.
pub fn end_edit() {
    let Some((edit, font)) = EDIT.with(|e| e.borrow_mut().take()) else { return };
    unsafe {
        let _ = RemoveWindowSubclass(edit, Some(edit_proc), 1);
        let _ = DestroyWindow(edit);
        let _ = windows::Win32::Graphics::Gdi::DeleteObject(font.into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid() -> Grid {
        // 1920x1080 at 100%: 22 columns, 10 rows.
        Grid::new([0.0, 0.0, 1920.0, 1080.0], (CELL_W, CELL_H), MARGIN)
    }

    #[test]
    fn grid_fits_the_region() {
        let g = grid();
        assert_eq!((g.cols, g.rows), (22, 10));
        assert_eq!(g.pos((0, 0)), (8.0, 8.0));
        assert_eq!(g.pos((2, 1)), (8.0 + 2.0 * CELL_W, 8.0 + CELL_H));
        assert_eq!(g.cell_at((9.0, 9.0)), (0, 0));
        assert_eq!(g.cell_at((8.0 + CELL_W * 2.5, 8.0 + CELL_H * 1.5)), (2, 1));
        // Off the grid pulls back in.
        assert_eq!(g.cell_at((-500.0, 99999.0)), (0, 9));
        // A region smaller than a cell still has one.
        let tiny = Grid::new([0.0, 0.0, 10.0, 10.0], (CELL_W, CELL_H), MARGIN);
        assert_eq!((tiny.cols, tiny.rows), (1, 1));
    }

    #[test]
    fn free_cells_go_down_the_columns() {
        let g = Grid::new([0.0, 0.0, 300.0, 316.0], (100.0, 100.0), 8.0);
        assert_eq!((g.cols, g.rows), (2, 3));
        let mut taken = HashSet::new();
        assert_eq!(g.first_free(&taken), (0, 0));
        taken.extend([(0, 0), (0, 1)]);
        assert_eq!(g.first_free(&taken), (0, 2));
        taken.extend([(0, 2), (1, 0), (1, 1), (1, 2)]);
        // Full: the next column past the grid.
        assert_eq!(g.first_free(&taken), (2, 0));
        assert_eq!(g.nearest_free((1, 1), &taken), (2, 0));
        taken.remove(&(1, 2));
        assert_eq!(g.nearest_free((0, 0), &taken), (1, 2));
    }

    #[test]
    fn arranging_keeps_saved_spots_and_fills_the_rest() {
        let g = grid();
        let keys: Vec<String> = ["a", "b", "c", "d"].iter().map(|s| s.to_string()).collect();
        let mut saved = HashMap::new();
        saved.insert("b".to_string(), (5, 5));
        // Two items saved on the same cell: the second moves.
        saved.insert("c".to_string(), (5, 5));
        // Off the grid (a smaller screen now): placed afresh.
        saved.insert("d".to_string(), (40, 0));
        assert_eq!(arrange(&keys, &saved, &g), vec![(0, 0), (5, 5), (0, 1), (0, 2)]);
    }

    #[test]
    fn dropping_snaps_and_avoids_others() {
        let g = grid();
        let cells = vec![(0, 0), (0, 1), (3, 3)];
        // Dragged a cell and a bit right: lands one column over.
        assert_eq!(drop_cells(&g, &cells, &[0], (CELL_W * 1.2, 0.0)), vec![(1, 0), (0, 1), (3, 3)]);
        // Dropped onto another item: the nearest free cell instead.
        let out = drop_cells(&g, &cells, &[0], (CELL_W * 3.0, CELL_H * 3.0));
        assert_ne!(out[0], (3, 3));
        let (dc, dr) = (out[0].0 - 3, out[0].1 - 3);
        assert_eq!(dc * dc + dr * dr, 1);
        // Two dragged together keep apart, even onto each other's spots.
        let out = drop_cells(&g, &cells, &[0, 1], (0.0, CELL_H));
        assert_eq!(out[..2], [(0, 1), (0, 2)]);
        // Dragged far off the region: pulled to its edge.
        assert_eq!(drop_cells(&g, &cells, &[2], (-9999.0, 0.0))[2], (0, 3));
    }

    #[test]
    fn renames_keep_hidden_extensions() {
        assert_eq!(renamed("Notes.txt", "Notes.txt", "Plan.txt").as_deref(), Some("Plan.txt"));
        assert_eq!(renamed("Notes.txt", "Notes", "Plan").as_deref(), Some("Plan.txt"));
        assert_eq!(renamed("Chrome.lnk", "Chrome", "Browser").as_deref(), Some("Browser.lnk"));
        // Typing the hidden extension doesn't double it.
        assert_eq!(renamed("Chrome.lnk", "Chrome", "Browser.LNK").as_deref(), Some("Browser.LNK"));
        assert_eq!(renamed("Folder", "Folder", " Stuff ").as_deref(), Some("Stuff"));
        assert_eq!(renamed("a.txt", "a.txt", "a.txt"), None);
        assert_eq!(renamed("a.txt", "a.txt", "  "), None);
        assert_eq!(renamed("a.txt", "a.txt", "a/b"), None);
    }

    #[test]
    fn spots_round_trip() {
        let path = std::env::temp_dir().join(format!("apeiron-test-desk-{}.json", std::process::id()));
        let mut s = Store::default();
        s.cells.insert(r"c:\users\x\desktop\a.txt".into(), (2, 3));
        s.save_to(&path).unwrap();
        assert_eq!(Store::load_from(&path), s);
        let _ = std::fs::remove_file(&path);
        assert_eq!(Store::load_from(&path), Store::default());
    }
}
