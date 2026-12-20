<h1 align="center">Apeiron</h1>

<p align="center">
  An infinite-canvas window manager for Windows.<br>
  Pan and zoom your desktop like a Figma board, where every object is a live app.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Windows-10%20%7C%2011-0d0f17?style=flat-square&logo=windows" alt="Windows">
  <img src="https://img.shields.io/badge/Rust-GPUI-0d0f17?style=flat-square&logo=rust" alt="Rust + GPUI">
  <img src="https://img.shields.io/github/v/release/hectoragofi/apeiron?style=flat-square&color=0d0f17&label=version" alt="Latest release">
  <img src="https://img.shields.io/badge/license-MIT-0d0f17?style=flat-square" alt="MIT">
</p>

<p align="center">
  <img src="assets/demo.gif" alt="Apeiron demo: overview, dragging windows, search and tidy" width="100%">
</p>

---

*Apeiron* is Greek for "the boundless". Your screen becomes a window onto an endless plane. Lay apps out side by side, glide between them with three fingers, zoom out to see everything at once.

## Gestures

| | |
|---|---|
| **Three-finger drag** | Pan from anywhere, even over a window (two fingers always stay the app's scroll and pinch) |
| **Three-finger pinch** | Zoom around the cursor |
| **Four-finger swipe up / down** | Overview / back in (each direction can be set in Settings) |
| **Four-finger tap** | Overview; tap again to step back into the window you came from |
| **Four-finger spread** (thumb and three fingers apart) | Show Desktop |
| **Click a window** (zoomed out) | Step into it where it is |
| **Double-click a window** (zoomed out) | Bring it to the middle, then step in |
| **Enter** (zoomed out, over a window) | Step into it |
| **Drag a window** (zoomed out) | Move it on the canvas; edges snap to neighbours and settle on the dot grid (hold `Alt` to drag freely). Turn on **Settings › Smart camera › Windows push each other** to have it shove the others aside |
| **Hover a window** (zoomed out) | Type into it without leaving the overview (off by default: **Settings › Smart camera › Type into the window under the pointer**) |
| **Esc** (zoomed out) | Back to where you started |

The older scheme (where two fingers can also pan over the empty desktop) is still there: **Settings › Touchpad › Style › Classic**.

## Mouse

| | |
|---|---|
| **Hold middle + move** | Pan, over any app |
| **Hold middle + scroll** | Zoom around the cursor; let go zoomed out to browse, near 1:1 to land |
| **Middle click** | Left to the app (open in new tab, autoscroll); bind it to an action if you like |
| **Scroll wheel** (desktop or zoomed out) | Zoom; **Shift + scroll** pans sideways |
| **Double-click the desktop** | Overview |

Middle click, the back/forward side buttons and the four screen corners can each be given an action in **Settings › Mouse**.

## Shortcuts

| | |
|---|---|
| `Ctrl` `Alt` `Z` | Overview: fit everything, or zoom back in |
| `Ctrl` `Alt` `S` | Find a window |
| `Ctrl` `Alt` `R` | Tidy up |
| `Ctrl` `Alt` `←` `→` `↑` `↓` | Move & Resize the window in front: halves (press again for two thirds, then one third) |
| `Ctrl` `Alt` `U` `I` `J` `K` | Quarters: top left, top right, bottom left, bottom right |
| `Ctrl` `Alt` `D` `F` `G` / `E` `T` | Thirds: left, centre, right / two thirds: left, right |
| `Ctrl` `Alt` `Enter` / `C` | Fill the screen / centre it |
| `Ctrl` `Alt` `Shift` `S` | Save the layout into the next free slot (in the overview over empty canvas: `Ctrl` `S`) |
| `Ctrl` `Alt` `Shift` `1`–`9` | Bring back layout 1 to 9 (in the overview over empty canvas: `1`–`9`) |
| `Ctrl` `Alt` `PageDown` / `PageUp` | Next / previous tab; `Ctrl` `Alt` `1`–`8` picks tab N, `9` the last tab |
| `Ctrl` `Alt` `,` | Settings |
| `Ctrl` `Alt` `/` | How to use: every gesture and key, acted out |
| `Ctrl` `Alt` `P` | Picture in Picture: the window in front shrinks into a live tile in a corner |
| `Ctrl` `Alt` `Q` | Quit |

## Features

- **Live everything.** Motion runs on GPU-composited DWM thumbnails, so apps keep rendering while you fly.
- **Wallpaper as the world.** Your wallpaper (or any picture) tiles endlessly and drifts behind windows with parallax. Or pick a colour, a gradient or a calm dot grid. Zooming out softly blurs and dims it so the windows stand out (**Settings › Background**).
- **Minimap.** A live map in the corner. Click or drag it to travel.
- **Smart camera.** Flicks stop on the next window, landing frames the window you land on, pinches snap to fit a window or group, and zoomed-out pans settle on groups. Each one can be turned off in Settings.
- **Remembers your layout** between sessions. Or tidy everything into rows on every start (**Settings › Canvas › Tidy up on launch**).
- **Search, labels and tidy** for when the canvas gets crowded.
- **Your desktop on the canvas.** The files on your desktop lie on the canvas where the screen first was, and pan and zoom with everything else. Double-click opens, drag moves, `F2` or a slow second click renames, `Delete` sends to the Recycle Bin, right-click gives the usual Explorer menu, and dragging a file onto an app hands it over. **Show Desktop** (pick it for a gesture, mouse button or corner) flies there and, again, back. In the overview the Desktop box moves by its title bar (snapping to windows like they do; Alt moves it freely), resizes by its edges and corners, and shows on the minimap. Clicking its empty floor or its title bar flies there, and zooming in on it snaps to it like a window. Turn it off in **Settings › General › Desktop**.
- **Takeover mode** (off by default, **Settings › General › Desktop**): the taskbar auto-hides, `Win` `Tab` opens the overview, `Win` `D` is Show Desktop, and Windows' own three- and four-finger touchpad gestures are switched to Nothing so Apeiron gets them. The original settings are kept in `%APPDATA%\Apeiron\takeover.json` and put back when Apeiron quits, is paused, or crashes (the watchdog, the next start or `apeiron rescue` does it).
- **Picture in Picture.** Any window (right-click it in the overview, or `Ctrl` `Alt` `P`) flies into a corner as a small live tile that stays above everything. Drag it to another corner, push it past a side edge to tuck it away, scroll on it to resize, click it to fly back.
- **Tray icon, settings and autostart.**

## Install

Download `apeiron.exe` from the [latest release](https://github.com/hectoragofi/apeiron/releases/latest), put it somewhere it can stay (say `%LOCALAPPDATA%\Apeiron`) and run it. It keeps itself up to date: new versions download in the background and install the next time it starts, or straight away from the tray's **Restart to update**. Turn that off in Settings if you'd rather not.

Or build it yourself:

```sh
git clone https://github.com/hectoragofi/apeiron
cd apeiron
cargo build --release
target\release\apeiron.exe
```

Then hand the four-finger gestures to Apeiron:
**Settings › Bluetooth & devices › Touchpad › Four-finger gestures › Nothing** (and the same for three-finger gestures if you keep **Three fingers anywhere** on, or use the Classic scheme).

## Safe by design

Apeiron only moves windows. The only system settings it touches are the ones above (desktop icons, and in takeover mode the taskbar and touchpad gestures), and it writes down the originals before it does. Anything parked off-screen comes back when you quit, when the app crashes, or when it's killed (a small watchdog process handles that). If all else fails:

```sh
apeiron rescue
```

Logs, settings and layout live in `%APPDATA%\Apeiron`.

## How it works

Windows can't scale real windows, and apps repaint late when moved. So Apeiron never animates them directly:

1. A gesture starts. A fullscreen overlay appears with a 1:1 live thumbnail of every window, indistinguishable from the desktop.
2. You pan and zoom. Only the thumbnails move, composited by DWM on the GPU.
3. You let go near 100% zoom. Real windows snap to where their thumbnails are and the overlay fades away.

An engine thread reads raw touchpad input and owns the canvas. A GPUI thread draws the backdrop, labels, minimap and search. Details in [`docs/PLAN.md`](docs/PLAN.md).

## Limits

- Every display shows its part of the one canvas, but the minimap stays on the primary display and the Desktop's files start out there. Tab strips are sized for the primary display's scale.
- Minimizing a window (its button, the taskbar, Win+D) sends it to the back instead, so nothing stays minimized and every window keeps a live thumbnail. Anything already minimized comes back when the overview opens. Hidden windows are not shown.
- Elevated (admin) windows only move if Apeiron also runs as admin.

## License

[MIT](LICENSE)
