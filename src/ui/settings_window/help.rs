//! Settings › How to use: the manual (`ui::manual::MANUAL`) drawn as calm
//! cards, each gesture acted out by fingers on a little touchpad.

use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::*;

use super::{card, cap, dim, row, section, SettingsView, CARD};
use crate::settings::Settings;
use crate::ui::manual::{self, Gesture, Keys, Show, MANUAL};
use crate::ui::theme;

/// The touchpad drawing, logical pixels.
const PAD: (f32, f32) = (152., 96.);
/// A resting finger's diameter.
const FINGER: f32 = 13.;
const PAD_FILL: u32 = 0x24262d;
const WINDOW_FILL: u32 = 0x363a45;

impl SettingsView {
    /// `playing`: the gestures move; otherwise each holds one telling pose.
    pub(super) fn manual(&mut self, s: &Settings, playing: bool) -> Vec<Div> {
        let playing = playing && !crate::ui::motion::reduced();
        let mut out = Vec::new();
        for chapter in MANUAL {
            out.push(section(chapter.title));
            if !chapter.intro.is_empty() {
                out.push(dim(chapter.intro).mb(px(10.)).px(px(2.)).text_size(px(12.)).line_height(px(18.)));
            }
            let gestures: Vec<Div> = chapter
                .entries
                .iter()
                .filter_map(|e| match e.show {
                    Show::Gesture(g) => Some(gesture_card(g, e.title, e.body, playing)),
                    _ => None,
                })
                .collect();
            let acted = !gestures.is_empty();
            if acted {
                out.push(div().flex().flex_wrap().gap(px(10.)).children(gestures));
            }
            let rows: Vec<Div> = chapter
                .entries
                .iter()
                .filter_map(|e| match e.show {
                    Show::Keys(k) => Some(row(e.title, e.body).child(keys(k, s))),
                    Show::Text => Some(row(e.title, e.body)),
                    Show::Gesture(_) => None,
                })
                .collect();
            if !rows.is_empty() {
                // Space above a card that follows the gesture cards.
                out.push(card(rows).when(acted, |d| d.mt(px(10.))));
            }
        }
        out.push(section("Every shortcut"));
        out.push(card(manual::all_keys().map(|(title, k)| row(title, "").child(keys(k, s))).collect()));
        out
    }
}

/// Key caps, or a quiet "Not set".
fn keys(k: Keys, s: &Settings) -> Div {
    let caps = k.caps(s);
    if caps.is_empty() {
        return div().flex_none().child(dim("Not set").text_size(px(12.)));
    }
    div().flex_none().flex().gap(px(4.)).children(caps.into_iter().map(cap))
}

/// A gesture: the touchpad acting it out, its name and what it does.
fn gesture_card(g: Gesture, title: &'static str, body: &'static str, playing: bool) -> Div {
    div()
        .w(px(PAD.0 + 26.))
        .flex()
        .flex_col()
        .gap(px(6.))
        .p(px(12.))
        .rounded(px(12.))
        .border_1()
        .border_color(theme::color_a(theme::BORDER))
        .bg(theme::color(CARD))
        .child(touchpad(g, playing))
        .child(div().mt(px(4.)).text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(title))
        .child(dim(body).text_size(px(12.)).line_height(px(17.)))
}

/// The touchpad outline with the gesture's fingers (and window) moving on it.
/// Still, it's the pose halfway through.
fn touchpad(g: Gesture, playing: bool) -> Div {
    let loop_for = || Animation::new(Duration::from_secs_f32(manual::period(g))).repeat();
    let key = g as usize * 10;
    let pose_window = move |el: Div, t: f32| match manual::frame(g, t).window {
        Some(r) => el
            .left(px(r.x * PAD.0))
            .top(px(r.y * PAD.1))
            .w(px(r.w * PAD.0))
            .h(px(r.h * PAD.1))
            .opacity(r.alpha),
        None => el.opacity(0.),
    };
    let pose_finger = move |el: Div, t: f32, i: usize| match manual::frame(g, t).dots[i] {
        Some(d) => {
            let r = FINGER * d.size / 2.;
            el.left(px(d.x * PAD.0 - r)).top(px(d.y * PAD.1 - r)).size(px(2. * r)).opacity(d.alpha * 0.92)
        }
        None => el.size(px(0.)).opacity(0.),
    };
    let window = div()
        .absolute()
        .rounded(px(4.))
        .bg(theme::color(WINDOW_FILL))
        .border_1()
        .border_color(theme::color_a(0xffffff30));
    let window = if playing {
        window.with_animation(("manual_window", key), loop_for(), pose_window).into_any_element()
    } else {
        pose_window(window, 0.5).into_any_element()
    };
    let fingers = (0..4).map(move |i| {
        let finger = div().absolute().rounded_full().bg(theme::color(0xf2f4f8)).shadow_sm();
        if playing {
            finger
                .with_animation(("manual_finger", key + i), loop_for(), move |el, t| pose_finger(el, t, i))
                .into_any_element()
        } else {
            pose_finger(finger, 0.5, i).into_any_element()
        }
    });
    div()
        .relative()
        .w(px(PAD.0))
        .h(px(PAD.1))
        .rounded(px(12.))
        .overflow_hidden()
        .bg(theme::color(PAD_FILL))
        .border_1()
        .border_color(theme::color_a(theme::BORDER))
        .child(window)
        .children(fingers)
}
