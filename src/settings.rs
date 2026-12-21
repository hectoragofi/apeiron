//! User settings, stored as JSON next to the saved layout.
//!
//! The settings window edits them live: it writes the shared copy, saves the
//! file and tells the engine, which reads the shared copy on every use.

use std::path::{Path, PathBuf};
use std::sync::Once;

use serde::{Deserialize, Serialize};

use crate::engine::placement::Place;

/// Anything added here must keep a serde default so old files still load.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub pan_speed: f64,
    pub pinch_speed: f64,
    /// Seconds of release velocity a flick carries.
    pub flick: f64,
    /// Two fingers over empty canvas pan and zoom it.
    pub two_finger_canvas: bool,
    /// Three fingers pan and zoom from anywhere.
    pub three_finger: bool,
    pub background: Background,
    /// How far the wallpaper scrolls per pixel the canvas pans; below 1 it
    /// reads as distant scenery.
    pub parallax: f64,
    /// Dots on the canvas when the background is the dot grid.
    pub show_grid: bool,
    pub show_labels: bool,
    pub show_minimap: bool,
    pub remember_layout: bool,
    pub autostart: bool,
    /// Space left between windows, in canvas pixels.
    pub gap: f64,
    /// Every start tidies the windows into rows, instead of keeping the
    /// saved layout.
    pub tidy_on_launch: bool,
    /// Four-finger swipes and taps, and a three-finger tap. Four fingers are
    /// only Apeiron's when Windows' own four-finger gestures are off.
    pub four_up: GestureAction,
    pub four_down: GestureAction,
    pub four_left: GestureAction,
    pub four_right: GestureAction,
    pub four_tap: GestureAction,
    pub three_tap: GestureAction,
    /// In the overview, the window under the pointer gets the keyboard.
    pub hover_focus: bool,
    /// In the overview, holding Space over a window shows it at 1:1 until
    /// Space is let go.
    pub peek: bool,
    /// In the overview, the mouse works the window under it as if it were
    /// full size: click, type, scroll, select. Its title bar still moves it
    /// on the canvas, and Alt hands the whole window back to the canvas.
    pub live_windows: bool,
    /// The infinite canvas itself. Off, Apeiron only does tabbed windows:
    /// no gestures, overview or canvas desktop, and windows stay put.
    pub canvas: bool,
    /// Dropping a window by its title bar onto another's makes them tabs.
    pub tabs_by_title_bar: bool,
    /// The search lists installed apps after the windows, to launch.
    pub search_apps: bool,
    /// In the overview, typing with the pointer over empty canvas opens the
    /// search with what's typed.
    pub type_to_search: bool,
    /// In the overview, a tap of the Windows key opens the search instead of
    /// the Start menu.
    pub win_key_search: bool,
    /// A newly opened window joins the layout at the end of a row (or a new
    /// one) instead of wherever it opened, and the camera takes you there.
    pub place_new: bool,
    /// Also place windows opened at 1:1 (outside the overview and the
    /// search) that way. Off: they stay where Windows opens them.
    pub place_new_idle: bool,
    /// Landing back on 1:1 frames the window it lands on, whole.
    pub land_framed: bool,
    /// A flick stops on the next window in its direction.
    pub magnetic_flick: bool,
    /// A pinch that ends near a window's (or group's) fit zoom snaps to it.
    pub zoom_fit: bool,
    /// Zoomed-out pans come to rest centred on a group of windows.
    pub overview_snap: bool,
    /// Dragged windows line up with their neighbours' edges.
    pub window_snap: bool,
    /// Download new releases in the background.
    pub auto_update: bool,
    /// Global shortcuts, written like "Ctrl+Alt+Z" (see `hotkey`); empty
    /// means unbound.
    pub key_overview: String,
    pub key_find: String,
    pub key_tidy: String,
    pub key_quit: String,
    /// The next and previous tab of the group in front.
    pub key_next_tab: String,
    pub key_prev_tab: String,
    /// Its modifiers with 1 to 9 pick that tab of the group in front (9 is
    /// the last); stored with the key 1.
    pub key_tab_n: String,
    /// Alt+Tab opens Apeiron's own window switcher instead of Windows'.
    pub alt_tab: bool,
    /// Holding the middle button pans the canvas from any app, and the
    /// wheel zooms while it's held.
    pub middle_pan: bool,
    /// A middle click that didn't move, the mouse's back and forward side
    /// buttons, and pushing the cursor into a screen corner.
    pub middle_click: GestureAction,
    pub mouse_back: GestureAction,
    pub mouse_forward: GestureAction,
    pub corner_tl: GestureAction,
    pub corner_tr: GestureAction,
    pub corner_bl: GestureAction,
    pub corner_br: GestureAction,

    // ---- desktop files, Show Desktop and takeover mode ----
    /// The desktop's files are drawn on the canvas floor (in the "desktop"
    /// region) instead of by Explorer, whose own desktop icons hide.
    pub desktop_on_canvas: bool,
    /// Apeiron takes over from Windows: the taskbar auto-hides, Win+Tab is
    /// the overview, Win+D is Show Desktop, and Windows' own three- and
    /// four-finger touchpad gestures are off so Apeiron gets them. All put
    /// back on quit or pause.
    pub takeover: bool,
    // ---- Backgrounds and the How to use page --------------------------------
    /// The colour behind the windows when the background is a solid colour,
    /// 0xRRGGBB.
    pub bg_color: u32,
    /// The gradient's two colours (0xRRGGBB), and its angle in degrees the
    /// CSS way: 0 runs from the bottom up to the top, 90 from left to right.
    pub bg_gradient_from: u32,
    pub bg_gradient_to: u32,
    pub bg_gradient_angle: u32,
    /// The picture file shown when the background is a picture of your own.
    pub bg_image: String,
    /// How blurred and how dimmed the background gets as you zoom out, 0 to
    /// 1 (none at 1:1, all of it far out).
    pub bg_blur: f64,
    pub bg_dim: f64,
    /// Opens the settings window, and its How to use page.
    pub key_settings: String,
    pub key_manual: String,
    // ---- picture in picture ----
    /// Shrinks the window in front into a live tile in a screen corner (or
    /// brings the newest tile back when there's none).
    pub key_pip: String,
    // ---- Move & Resize keys and layout slots --------------------------------
    /// Move & Resize: puts the window in front in a part of its screen (see
    /// `engine::placement::Place`; `key_place` reads them by place).
    pub key_place_left: String,
    pub key_place_right: String,
    pub key_place_top: String,
    pub key_place_bottom: String,
    pub key_place_top_left: String,
    pub key_place_top_right: String,
    pub key_place_bottom_left: String,
    pub key_place_bottom_right: String,
    pub key_place_first_third: String,
    pub key_place_centre_third: String,
    pub key_place_last_third: String,
    pub key_place_first_two_thirds: String,
    pub key_place_last_two_thirds: String,
    pub key_place_full: String,
    pub key_place_centre: String,
    /// Saves the whole layout into the next free slot.
    pub key_layout_save: String,
    /// Its modifiers with 1 to 9 restore that slot; stored with the key 1.
    pub key_layout_n: String,
    /// Which default shortcuts the file was written with; older files get
    /// the ones that moved (tab switching, find, tidy) brought up to date
    /// once (see `migrate_keys`). Missing in a file means 0.
    #[serde(default)]
    pub keys_version: u32,
    // ---- canvas touchpad model (gestures v2) ----------------------------------
    /// Which touchpad scheme drives the canvas: two-finger pan and pinch with
    /// four-finger drag, tap and spread, or the older three-finger one.
    pub gesture_style: GestureStyle,
    /// While a window is dragged on the canvas, the windows it runs into
    /// slide out of its way.
    pub push_aside: bool,
    /// False only in files written before the canvas touchpad model; those
    /// are brought over once on load (see `migrate_gestures`).
    #[serde(default)]
    pub gestures_v2: bool,
    /// False only in files from when "Nothing" for the four-finger tap still
    /// opened the overview in the Canvas style (see `migrate_four_tap`).
    #[serde(default)]
    pub four_tap_v2: bool,
}

/// What a custom gesture does.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GestureAction {
    #[default]
    Nothing,
    /// Open the overview (no-op if it's open).
    Overview,
    ToggleOverview,
    /// Leave the overview, back to the windows.
    Back,
    Tidy,
    Search,
    NextDesktop,
    PrevDesktop,
    TaskView,
    ShowDesktop,
}

impl GestureAction {
    pub const ALL: [GestureAction; 10] = [
        GestureAction::Nothing,
        GestureAction::Overview,
        GestureAction::ToggleOverview,
        GestureAction::Back,
        GestureAction::Tidy,
        GestureAction::Search,
        GestureAction::NextDesktop,
        GestureAction::PrevDesktop,
        GestureAction::TaskView,
        GestureAction::ShowDesktop,
    ];

    pub fn label(self) -> &'static str {
        match self {
            GestureAction::Nothing => "Nothing",
            GestureAction::Overview => "Open overview",
            GestureAction::ToggleOverview => "Toggle overview",
            GestureAction::Back => "Back to windows",
            GestureAction::Tidy => "Tidy up",
            GestureAction::Search => "Find a window",
            GestureAction::NextDesktop => "Next desktop",
            GestureAction::PrevDesktop => "Previous desktop",
            GestureAction::TaskView => "Task View",
            GestureAction::ShowDesktop => "Show Desktop",
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            pan_speed: 1.0,
            pinch_speed: 1.0,
            flick: 0.25,
            two_finger_canvas: true,
            three_finger: true,
            background: Background::Wallpaper,
            parallax: 0.35,
            show_grid: true,
            show_labels: true,
            show_minimap: true,
            remember_layout: true,
            autostart: false,
            gap: 40.0,
            tidy_on_launch: false,
            four_up: GestureAction::Overview,
            four_down: GestureAction::Back,
            four_left: GestureAction::NextDesktop,
            four_right: GestureAction::PrevDesktop,
            four_tap: GestureAction::ToggleOverview,
            three_tap: GestureAction::Nothing,
            hover_focus: true,
            peek: true,
            // Off: in the overview a click steps into a window, which a live
            // window would take for itself.
            live_windows: false,
            canvas: true,
            tabs_by_title_bar: true,
            search_apps: true,
            type_to_search: true,
            win_key_search: true,
            place_new: true,
            place_new_idle: false,
            land_framed: true,
            magnetic_flick: true,
            zoom_fit: true,
            overview_snap: true,
            window_snap: true,
            auto_update: true,
            key_overview: "Ctrl+Alt+Z".into(),
            // F and T are Move & Resize thirds.
            key_find: "Ctrl+Alt+S".into(),
            key_tidy: "Ctrl+Alt+R".into(),
            key_quit: "Ctrl+Alt+Q".into(),
            key_next_tab: "Ctrl+Alt+PageDown".into(),
            key_prev_tab: "Ctrl+Alt+PageUp".into(),
            key_tab_n: "Ctrl+Alt+1".into(),
            alt_tab: true,
            middle_pan: true,
            // Left alone: browsers use it to open links in new tabs and to autoscroll.
            middle_click: GestureAction::Nothing,
            mouse_back: GestureAction::Nothing,
            mouse_forward: GestureAction::Nothing,
            corner_tl: GestureAction::Nothing,
            corner_tr: GestureAction::Nothing,
            corner_bl: GestureAction::Nothing,
            corner_br: GestureAction::Nothing,
            // ---- desktop files, Show Desktop and takeover mode ----
            desktop_on_canvas: true,
            takeover: false,
            // ---- Backgrounds and the How to use page ----
            bg_color: 0x1d2230,
            bg_gradient_from: 0x2d3f66,
            bg_gradient_to: 0x0f1115,
            bg_gradient_angle: 135,
            bg_image: String::new(),
            bg_blur: 0.5,
            bg_dim: 0.3,
            key_settings: "Ctrl+Alt+,".into(),
            key_manual: "Ctrl+Alt+/".into(),
            // ---- picture in picture ----
            key_pip: "Ctrl+Alt+P".into(),

            // ---- Move & Resize keys and layout slots ----------------------------
            key_place_left: Place::Left.default_key().into(),
            key_place_right: Place::Right.default_key().into(),
            key_place_top: Place::Top.default_key().into(),
            key_place_bottom: Place::Bottom.default_key().into(),
            key_place_top_left: Place::TopLeft.default_key().into(),
            key_place_top_right: Place::TopRight.default_key().into(),
            key_place_bottom_left: Place::BottomLeft.default_key().into(),
            key_place_bottom_right: Place::BottomRight.default_key().into(),
            key_place_first_third: Place::FirstThird.default_key().into(),
            key_place_centre_third: Place::CentreThird.default_key().into(),
            key_place_last_third: Place::LastThird.default_key().into(),
            key_place_first_two_thirds: Place::FirstTwoThirds.default_key().into(),
            key_place_last_two_thirds: Place::LastTwoThirds.default_key().into(),
            key_place_full: Place::Full.default_key().into(),
            key_place_centre: Place::Centre.default_key().into(),
            key_layout_save: "Ctrl+Alt+Shift+S".into(),
            key_layout_n: "Ctrl+Alt+Shift+1".into(),
            keys_version: KEYS_VERSION,
            gesture_style: GestureStyle::Canvas,
            push_aside: false,
            gestures_v2: true,
            four_tap_v2: true,
        }
    }
}

/// The current default shortcuts' version (see `Settings::keys_version`).
pub const KEYS_VERSION: u32 = 1;

impl Settings {
    /// The shortcut for a Move & Resize place.
    pub fn key_place(&self, p: Place) -> &String {
        match p {
            Place::Left => &self.key_place_left,
            Place::Right => &self.key_place_right,
            Place::Top => &self.key_place_top,
            Place::Bottom => &self.key_place_bottom,
            Place::TopLeft => &self.key_place_top_left,
            Place::TopRight => &self.key_place_top_right,
            Place::BottomLeft => &self.key_place_bottom_left,
            Place::BottomRight => &self.key_place_bottom_right,
            Place::FirstThird => &self.key_place_first_third,
            Place::CentreThird => &self.key_place_centre_third,
            Place::LastThird => &self.key_place_last_third,
            Place::FirstTwoThirds => &self.key_place_first_two_thirds,
            Place::LastTwoThirds => &self.key_place_last_two_thirds,
            Place::Full => &self.key_place_full,
            Place::Centre => &self.key_place_centre,
        }
    }

    pub fn key_place_mut(&mut self, p: Place) -> &mut String {
        match p {
            Place::Left => &mut self.key_place_left,
            Place::Right => &mut self.key_place_right,
            Place::Top => &mut self.key_place_top,
            Place::Bottom => &mut self.key_place_bottom,
            Place::TopLeft => &mut self.key_place_top_left,
            Place::TopRight => &mut self.key_place_top_right,
            Place::BottomLeft => &mut self.key_place_bottom_left,
            Place::BottomRight => &mut self.key_place_bottom_right,
            Place::FirstThird => &mut self.key_place_first_third,
            Place::CentreThird => &mut self.key_place_centre_third,
            Place::LastThird => &mut self.key_place_last_third,
            Place::FirstTwoThirds => &mut self.key_place_first_two_thirds,
            Place::LastTwoThirds => &mut self.key_place_last_two_thirds,
            Place::Full => &mut self.key_place_full,
            Place::Centre => &mut self.key_place_centre,
        }
    }

    /// A file written before the Move & Resize keys: shortcuts still on
    /// their old defaults move to the new ones (Ctrl+Alt+Left/Right now
    /// place windows, F and T are thirds), and a place whose key the user
    /// gave to something else is left unbound rather than fighting it.
    fn migrate_keys(mut self) -> Settings {
        if self.keys_version >= KEYS_VERSION {
            return self;
        }
        let d = Settings::default();
        let moved = [
            (&mut self.key_next_tab, "Ctrl+Alt+Right", &d.key_next_tab),
            (&mut self.key_prev_tab, "Ctrl+Alt+Left", &d.key_prev_tab),
            (&mut self.key_find, "Ctrl+Alt+F", &d.key_find),
            (&mut self.key_tidy, "Ctrl+Alt+T", &d.key_tidy),
        ];
        for (field, old, new) in moved {
            if crate::hotkey::normalized(field) == old {
                *field = new.clone();
            }
        }
        let mut taken: Vec<String> = [
            &self.key_overview,
            &self.key_find,
            &self.key_tidy,
            &self.key_quit,
            &self.key_next_tab,
            &self.key_prev_tab,
        ]
        .iter()
        .map(|k| crate::hotkey::normalized(k))
        .collect();
        taken.extend((1..=9).map(|n| crate::hotkey::with_key(&self.key_tab_n, &n.to_string())));
        for p in Place::ALL {
            let k = self.key_place_mut(p);
            if taken.contains(k) {
                k.clear();
            }
        }
        self.keys_version = KEYS_VERSION;
        self
    }
}

/// What the canvas is painted with behind the windows.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Background {
    /// The desktop wallpaper, mirror-tiled into one endless scene. Falls
    /// back to the dot grid when there's no picture to show.
    #[default]
    Wallpaper,
    DotGrid,
    /// One colour (`bg_color`).
    Solid,
    /// Two colours blending at an angle (`bg_gradient_*`).
    Gradient,
    /// A picture file of your own (`bg_image`), shown like the wallpaper.
    /// Falls back to the dot grid when it can't be read.
    Image,
}

impl Background {
    /// Painted from a picture: these drift with parallax and blur.
    pub fn is_picture(self) -> bool {
        matches!(self, Background::Wallpaper | Background::Image)
    }
}

/// Which touchpad scheme drives the canvas.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum GestureStyle {
    /// Two fingers scroll and pinch the canvas (over a window at 1:1 they
    /// stay the app's, except a pinch out); four fingers drag it from
    /// anywhere, a four-finger tap is the overview, a spread Show Desktop.
    #[default]
    Canvas,
    /// Three fingers pan and pinch from anywhere, two only over the canvas;
    /// four-finger swipes and taps do what they're set to.
    Classic,
}

/// The range a numeric setting may take and how far one stepper click moves it.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub min: f64,
    pub max: f64,
    pub step: f64,
}

pub const PAN_SPEED: Limits = Limits { min: 0.25, max: 3.0, step: 0.25 };
pub const PINCH_SPEED: Limits = Limits { min: 0.25, max: 3.0, step: 0.25 };
pub const FLICK: Limits = Limits { min: 0.0, max: 1.0, step: 0.05 };
pub const GAP: Limits = Limits { min: 0.0, max: 200.0, step: 10.0 };
pub const PARALLAX: Limits = Limits { min: 0.0, max: 1.0, step: 0.05 };
pub const BG_BLUR: Limits = Limits { min: 0.0, max: 1.0, step: 0.1 };
pub const BG_DIM: Limits = Limits { min: 0.0, max: 0.8, step: 0.1 };

impl Limits {
    pub fn clamp(&self, v: f64, default: f64) -> f64 {
        if v.is_finite() {
            v.clamp(self.min, self.max)
        } else {
            default
        }
    }

    /// `v` moved `dir` steps, landing on a whole step and staying in range.
    pub fn step(&self, v: f64, dir: f64) -> f64 {
        let n = ((v - self.min) / self.step).round() + dir;
        // Rounded to hundredths so the JSON doesn't fill up with 0.30000000000000004.
        let v = ((self.min + n * self.step) * 100.0).round() / 100.0;
        v.clamp(self.min, self.max)
    }

    pub fn at_min(&self, v: f64) -> bool {
        v <= self.min + 1e-9
    }

    pub fn at_max(&self, v: f64) -> bool {
        v >= self.max - 1e-9
    }
}

/// `%APPDATA%\Apeiron`, created on demand.
pub fn data_dir() -> PathBuf {
    static MIGRATED: Once = Once::new();
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let dir = base.join("Apeiron");
    MIGRATED.call_once(|| migrate(&base.join(LEGACY_DIR), &dir));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// The data folder's name before the app was called Apeiron.
const LEGACY_DIR: &str = "infinite-canvas";

/// Carries settings, the saved layout and the parked-window record over
/// from the old data folder, once: only when the new folder doesn't exist.
fn migrate(old: &Path, new: &Path) {
    if new.exists() || !old.is_dir() || std::fs::create_dir_all(new).is_err() {
        return;
    }
    for name in ["settings.json", "layout.json", "parked.txt"] {
        let from = old.join(name);
        if from.is_file() {
            let _ = std::fs::copy(&from, new.join(name));
        }
    }
}

/// Writes `text` beside `path` and renames it over, so a crash or a full
/// disk leaves the old file, never half of one.
pub fn write_whole(path: &Path, text: &str) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text).and_then(|_| std::fs::rename(&tmp, path)).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

fn path() -> PathBuf {
    data_dir().join("settings.json")
}

impl Settings {
    pub fn load() -> Settings {
        std::fs::read_to_string(path()).map(|s| Settings::from_json(&s)).unwrap_or_default()
    }

    pub fn save(&self) {
        let path = path();
        // Written beside and renamed over, so a crash mid-write can't leave
        // half a file behind.
        let tmp = path.with_extension("json.tmp");
        if let Err(e) = std::fs::write(&tmp, self.to_json()).and_then(|_| std::fs::rename(&tmp, &path)) {
            log!("couldn't save settings: {e}");
        }
    }

    /// Unreadable files fall back to the defaults; out-of-range values are
    /// pulled back into range.
    pub fn from_json(s: &str) -> Settings {
        // Both one-time migrations run, each guarded by its own marker; they
        // touch different fields (gestures: style and live windows; keys:
        // shortcuts), so neither undoes the other.
        serde_json::from_str::<Settings>(s)
            .map(|s| s.migrate_gestures().migrate_four_tap().migrate_keys().sanitized())
            .unwrap_or_default()
    }

    /// Settings from before the canvas touchpad model: a click in the
    /// overview now steps into the window, so live windows (which would take
    /// that click) go off; the style is the new default, Canvas.
    fn migrate_gestures(self) -> Settings {
        if self.gestures_v2 {
            return self;
        }
        Settings { gestures_v2: true, gesture_style: GestureStyle::Canvas, live_windows: false, ..self }
    }

    /// "Nothing" used to open the overview all the same in the Canvas style;
    /// there it's now set to what it did.
    fn migrate_four_tap(self) -> Settings {
        if self.four_tap_v2 {
            return self;
        }
        let was = self.four_tap;
        let quiet = was == GestureAction::Nothing && self.gesture_style == GestureStyle::Canvas;
        Settings { four_tap_v2: true, four_tap: if quiet { GestureAction::ToggleOverview } else { was }, ..self }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    pub fn sanitized(self) -> Settings {
        let d = Settings::default();
        Settings {
            pan_speed: PAN_SPEED.clamp(self.pan_speed, d.pan_speed),
            pinch_speed: PINCH_SPEED.clamp(self.pinch_speed, d.pinch_speed),
            flick: FLICK.clamp(self.flick, d.flick),
            gap: GAP.clamp(self.gap, d.gap),
            parallax: PARALLAX.clamp(self.parallax, d.parallax),
            key_overview: crate::hotkey::normalized(&self.key_overview),
            key_find: crate::hotkey::normalized(&self.key_find),
            key_tidy: crate::hotkey::normalized(&self.key_tidy),
            key_quit: crate::hotkey::normalized(&self.key_quit),
            key_next_tab: crate::hotkey::normalized(&self.key_next_tab),
            key_prev_tab: crate::hotkey::normalized(&self.key_prev_tab),
            key_tab_n: crate::hotkey::with_key(&self.key_tab_n, "1"),
            // ---- Backgrounds and the How to use page ----
            bg_color: self.bg_color & 0xffffff,
            bg_gradient_from: self.bg_gradient_from & 0xffffff,
            bg_gradient_to: self.bg_gradient_to & 0xffffff,
            bg_gradient_angle: self.bg_gradient_angle % 360,
            bg_blur: BG_BLUR.clamp(self.bg_blur, d.bg_blur),
            bg_dim: BG_DIM.clamp(self.bg_dim, d.bg_dim),
            key_settings: crate::hotkey::normalized(&self.key_settings),
            key_manual: crate::hotkey::normalized(&self.key_manual),
            key_pip: crate::hotkey::normalized(&self.key_pip),
            key_place_left: crate::hotkey::normalized(&self.key_place_left),
            key_place_right: crate::hotkey::normalized(&self.key_place_right),
            key_place_top: crate::hotkey::normalized(&self.key_place_top),
            key_place_bottom: crate::hotkey::normalized(&self.key_place_bottom),
            key_place_top_left: crate::hotkey::normalized(&self.key_place_top_left),
            key_place_top_right: crate::hotkey::normalized(&self.key_place_top_right),
            key_place_bottom_left: crate::hotkey::normalized(&self.key_place_bottom_left),
            key_place_bottom_right: crate::hotkey::normalized(&self.key_place_bottom_right),
            key_place_first_third: crate::hotkey::normalized(&self.key_place_first_third),
            key_place_centre_third: crate::hotkey::normalized(&self.key_place_centre_third),
            key_place_last_third: crate::hotkey::normalized(&self.key_place_last_third),
            key_place_first_two_thirds: crate::hotkey::normalized(&self.key_place_first_two_thirds),
            key_place_last_two_thirds: crate::hotkey::normalized(&self.key_place_last_two_thirds),
            key_place_full: crate::hotkey::normalized(&self.key_place_full),
            key_place_centre: crate::hotkey::normalized(&self.key_place_centre),
            key_layout_save: crate::hotkey::normalized(&self.key_layout_save),
            key_layout_n: crate::hotkey::with_key(&self.key_layout_n, "1"),
            ..self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_through_json() {
        let s = Settings {
            pan_speed: 1.5,
            pinch_speed: 0.75,
            flick: 0.4,
            two_finger_canvas: false,
            three_finger: true,
            background: Background::DotGrid,
            parallax: 0.5,
            show_grid: false,
            show_labels: true,
            show_minimap: false,
            remember_layout: false,
            autostart: true,
            gap: 60.0,
            tidy_on_launch: true,
            four_up: GestureAction::Tidy,
            four_down: GestureAction::Nothing,
            four_left: GestureAction::PrevDesktop,
            four_right: GestureAction::NextDesktop,
            four_tap: GestureAction::Search,
            three_tap: GestureAction::ToggleOverview,
            hover_focus: false,
            peek: false,
            live_windows: false,
            canvas: true,
            tabs_by_title_bar: true,
            search_apps: false,
            type_to_search: false,
            win_key_search: false,
            place_new: false,
            place_new_idle: false,
            land_framed: true,
            magnetic_flick: false,
            zoom_fit: true,
            overview_snap: false,
            window_snap: true,
            auto_update: false,
            key_overview: "Shift+Win+O".into(),
            key_find: String::new(),
            key_tidy: "Ctrl+Alt+T".into(),
            key_quit: "Ctrl+Alt+F12".into(),
            key_next_tab: "Ctrl+Alt+PageDown".into(),
            key_prev_tab: String::new(),
            key_tab_n: "Shift+Win+1".into(),
            alt_tab: false,
            middle_pan: false,
            middle_click: GestureAction::ToggleOverview,
            mouse_back: GestureAction::Back,
            mouse_forward: GestureAction::Overview,
            corner_tl: GestureAction::ToggleOverview,
            corner_tr: GestureAction::Nothing,
            corner_bl: GestureAction::TaskView,
            corner_br: GestureAction::ShowDesktop,
            gesture_style: GestureStyle::Classic,
            push_aside: true,
            gestures_v2: true,
            four_tap_v2: true,
            desktop_on_canvas: false,
            takeover: true,
            // ---- Backgrounds and the How to use page ----
            bg_color: 0x123456,
            bg_gradient_from: 0x111111,
            bg_gradient_to: 0x222222,
            bg_gradient_angle: 90,
            bg_image: r"C:\pictures\sea.jpg".into(),
            bg_blur: 0.7,
            bg_dim: 0.4,
            key_settings: String::new(),
            key_manual: "Ctrl+Alt+/".into(),
            key_pip: "Ctrl+Alt+F9".into(),
            key_place_left: "Shift+Win+Left".into(),
            key_place_centre: String::new(),
            key_layout_n: "Shift+Win+1".into(),
            ..Settings::default()
        };
        assert_eq!(Settings::from_json(&s.to_json()), s);
        assert_eq!(Settings::from_json(&Settings::default().to_json()), Settings::default());
    }

    #[test]
    fn missing_fields_take_defaults() {
        let s = Settings::from_json(r#"{ "pan_speed": 2.0, "unknown": 1 }"#);
        assert_eq!(s, Settings { pan_speed: 2.0, ..Settings::default() });
    }

    #[test]
    fn bad_input_is_repaired() {
        assert_eq!(Settings::from_json("not json"), Settings::default());
        let s = Settings::from_json(r#"{ "pan_speed": -4, "flick": 9, "gap": 1e9, "parallax": 3 }"#);
        assert_eq!((s.pan_speed, s.flick, s.gap, s.parallax), (PAN_SPEED.min, FLICK.max, GAP.max, PARALLAX.max));
    }

    #[test]
    fn old_default_keys_move_once() {
        // Written before the Move & Resize keys, with the old defaults and
        // one place's key already given to the overview.
        let old = r#"{ "key_next_tab": "Ctrl+Alt+Right", "key_prev_tab": "Ctrl+Alt+Left", "key_find": "Ctrl+Alt+F",
            "key_tidy": "Ctrl+Alt+T", "key_overview": "Ctrl+Alt+C" }"#;
        let s = Settings::from_json(old);
        let d = Settings::default();
        assert_eq!((s.key_next_tab.as_str(), s.key_prev_tab.as_str()), ("Ctrl+Alt+PageDown", "Ctrl+Alt+PageUp"));
        assert_eq!((&s.key_find, &s.key_tidy), (&d.key_find, &d.key_tidy));
        assert_eq!(s.key_place_centre, "");
        assert_eq!(s.key_place_left, "Ctrl+Alt+Left");
        assert_eq!(s.keys_version, KEYS_VERSION);
        // Chosen again later, they stay.
        let mut again = s.clone();
        again.key_next_tab = "Ctrl+Alt+Right".into();
        assert_eq!(Settings::from_json(&again.to_json()).key_next_tab, "Ctrl+Alt+Right");
        // Custom keys from back then are left alone.
        let s = Settings::from_json(r#"{ "key_next_tab": "Win+Shift+N" }"#);
        assert_eq!(s.key_next_tab, "Shift+Win+N");
    }

    #[test]
    fn default_keys_never_clash() {
        let s = Settings::default();
        let mut keys: Vec<String> = Place::ALL.iter().map(|&p| s.key_place(p).clone()).collect();
        keys.extend([&s.key_overview, &s.key_find, &s.key_tidy, &s.key_quit, &s.key_next_tab, &s.key_prev_tab, &s.key_layout_save].into_iter().cloned());
        keys.extend([&s.key_pip, &s.key_settings, &s.key_manual].into_iter().cloned());
        keys.extend((1..=9).map(|n| crate::hotkey::with_key(&s.key_tab_n, &n.to_string())));
        keys.extend((1..=9).map(|n| crate::hotkey::with_key(&s.key_layout_n, &n.to_string())));
        let n = keys.len();
        assert!(keys.iter().all(|k| crate::hotkey::parse(k).is_some()), "{keys:?}");
        keys.sort();
        keys.dedup();
        assert_eq!(keys.len(), n);
    }

    #[test]
    fn a_v0_6_0_file_takes_both_migrations() {
        // What v0.6.0 wrote with its defaults: none of this wave's settings,
        // live windows on, the old tab, find and tidy keys.
        let mut v = serde_json::to_value(Settings::default()).unwrap();
        let o = v.as_object_mut().unwrap();
        o.retain(|k, _| {
            !(k.starts_with("key_place_")
                || k.starts_with("key_layout_")
                || k.starts_with("bg_")
                || ["gestures_v2", "four_tap", "four_tap_v2", "keys_version", "gesture_style", "push_aside", "key_pip", "key_settings", "key_manual"]
                    .contains(&k.as_str())
                || ["desktop_on_canvas", "takeover"].contains(&k.as_str()))
        });
        for (k, val) in [
            ("live_windows", "true"),
            ("key_find", "\"Ctrl+Alt+F\""),
            ("key_tidy", "\"Ctrl+Alt+T\""),
            ("key_next_tab", "\"Ctrl+Alt+Right\""),
            ("key_prev_tab", "\"Ctrl+Alt+Left\""),
        ] {
            o.insert(k.into(), serde_json::from_str(val).unwrap());
        }
        let s = Settings::from_json(&v.to_string());
        let d = Settings::default();
        // Gestures: the canvas model, live windows off.
        assert_eq!((s.gesture_style, s.live_windows, s.gestures_v2), (GestureStyle::Canvas, false, true));
        // Keys: moved, and every Move & Resize key bound (nothing clashes).
        assert_eq!((&s.key_find, &s.key_tidy, &s.key_next_tab, &s.key_prev_tab), (&d.key_find, &d.key_tidy, &d.key_next_tab, &d.key_prev_tab));
        assert!(Place::ALL.iter().all(|&p| s.key_place(p) == d.key_place(p)));
        assert_eq!(s.keys_version, KEYS_VERSION);
        // The rest of this wave comes in at its defaults.
        assert_eq!((s.key_pip.as_str(), s.desktop_on_canvas, s.takeover, s.push_aside), ("Ctrl+Alt+P", true, false, false));
        assert_eq!(s, d);
        // Saved and read again, nothing runs twice: choices made since stick.
        let chosen = Settings { live_windows: true, key_next_tab: "Ctrl+Alt+Right".into(), key_place_right: String::new(), ..s };
        assert_eq!(Settings::from_json(&chosen.to_json()), chosen);
    }

    #[test]
    fn old_files_move_to_the_canvas_model_once() {
        let old = Settings::from_json(r#"{ "live_windows": true, "three_finger": true }"#);
        assert_eq!((old.gesture_style, old.live_windows, old.gestures_v2), (GestureStyle::Canvas, false, true));
        assert!(old.three_finger);
        // Once migrated, choices stick.
        let now = Settings::from_json(r#"{ "gestures_v2": true, "live_windows": true, "gesture_style": "classic" }"#);
        assert_eq!((now.gesture_style, now.live_windows), (GestureStyle::Classic, true));
    }

    #[test]
    fn a_silent_four_finger_tap_keeps_doing_what_it_did() {
        let tap = |json| Settings::from_json(json).four_tap;
        assert_eq!(tap(r#"{ "gestures_v2": true, "four_tap": "nothing", "gesture_style": "canvas" }"#), GestureAction::ToggleOverview);
        assert_eq!(tap(r#"{ "gestures_v2": true, "four_tap": "nothing", "gesture_style": "classic" }"#), GestureAction::Nothing);
        assert_eq!(tap(r#"{ "gestures_v2": true, "four_tap": "tidy", "gesture_style": "canvas" }"#), GestureAction::Tidy);
        // Chosen since: nothing means nothing.
        assert_eq!(tap(r#"{ "gestures_v2": true, "four_tap_v2": true, "four_tap": "nothing", "gesture_style": "canvas" }"#), GestureAction::Nothing);
    }

    #[test]
    fn background_is_stored_by_name() {
        assert!(Settings::default().to_json().contains(r#""background": "wallpaper""#));
        let s = Settings::from_json(r#"{ "background": "dot_grid" }"#);
        assert_eq!(s.background, Background::DotGrid);
        let s = Settings::from_json(r#"{ "background": "gradient", "bg_blur": 7, "bg_dim": -1, "bg_gradient_angle": 450 }"#);
        assert_eq!((s.background, s.bg_blur, s.bg_dim, s.bg_gradient_angle), (Background::Gradient, BG_BLUR.max, BG_DIM.min, 90));
    }

    #[test]
    fn migrates_the_old_data_folder_once() {
        let root = std::env::temp_dir().join(format!("apeiron-test-migrate-{}", std::process::id()));
        let (old, new) = (root.join("old"), root.join("new"));
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("settings.json"), "{}").unwrap();
        std::fs::write(old.join("log.txt"), "x").unwrap();
        migrate(&old, &new);
        assert!(new.join("settings.json").is_file());
        assert!(!new.join("log.txt").exists());
        // An existing new folder is never overwritten.
        std::fs::write(old.join("layout.json"), "{}").unwrap();
        migrate(&old, &new);
        assert!(!new.join("layout.json").exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn steps_land_on_whole_steps() {
        assert_eq!(FLICK.step(0.25, 1.0), 0.3);
        assert_eq!(FLICK.step(0.0, -1.0), 0.0);
        assert_eq!(PAN_SPEED.step(1.1, 1.0), 1.25);
        assert_eq!(GAP.step(200.0, 1.0), 200.0);
        assert!(GAP.at_max(GAP.step(190.0, 1.0)));
    }
}
