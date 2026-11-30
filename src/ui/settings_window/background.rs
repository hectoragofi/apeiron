//! Settings › Background: what's behind the windows (with small previews),
//! and how it blurs and dims as you zoom out.

use std::path::PathBuf;

use gpui::prelude::FluentBuilder;
use gpui::*;

use super::{card, dim, row, section, SettingsView, Thumb, CONTROL, CONTROL_HOVER, ICONS};
use crate::settings::{self, Background, Settings};
use crate::ui::{backdrop, theme};

/// Calm colours for the solid and gradient backgrounds, dark to light.
const SWATCHES: [u32; 12] =
    [0x0f1115, 0x1d2230, 0x1f2a3a, 0x2d3f66, 0x3a4f8f, 0x3b2d4f, 0x5a2e4a, 0x4a2633, 0x2c3b2f, 0x3f4a3a, 0x5a6577, 0xcfc8bd];

/// Gradient directions offered, as (angle, arrow): where the second colour lies.
const ANGLES: [(u32, &str); 4] = [(180, "\u{2193}"), (135, "\u{2198}"), (90, "\u{2192}"), (45, "\u{2197}")];

/// The choices, in the order shown.
const CHOICES: [(Background, &str); 5] = [
    (Background::Wallpaper, "Wallpaper"),
    (Background::Image, "Picture"),
    (Background::Solid, "Colour"),
    (Background::Gradient, "Gradient"),
    (Background::DotGrid, "Dot grid"),
];

/// Preview size, logical pixels; thumbnails are made a bit larger for
/// high-DPI screens.
const PREVIEW: (f32, f32) = (104., 64.);
const THUMB: (u32, u32) = (208, 128);

impl SettingsView {
    pub(super) fn background_page(&mut self, s: &Settings, cx: &mut Context<Self>) -> Vec<Div> {
        let desktop = crate::wallpaper::desktop_path();
        let picture = (!s.bg_image.trim().is_empty()).then(|| PathBuf::from(s.bg_image.trim()));
        for p in desktop.iter().chain(&picture) {
            self.want_thumb(p.clone(), cx);
        }
        let tiles: Vec<AnyElement> = CHOICES
            .into_iter()
            .enumerate()
            .map(|(i, (option, name))| {
                let path = match option {
                    Background::Wallpaper => desktop.as_ref(),
                    Background::Image => picture.as_ref(),
                    _ => None,
                };
                let thumb = path.and_then(|p| self.thumbs.get(p));
                let on = s.background == option;
                let needs_file = option == Background::Image && picture.is_none();
                div()
                    .id(("bg_choice", i))
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(6.))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if needs_file {
                            this.choose_picture(cx);
                        } else {
                            this.apply(cx, |s| s.background = option);
                        }
                    }))
                    .child(
                        div()
                            .p(px(2.))
                            .rounded(px(10.))
                            .border_2()
                            .border_color(if on { theme::color(theme::ACCENT) } else { theme::color_a(0x00000000) })
                            .child(preview(option, s, thumb)),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme::color(if on { theme::TEXT } else { theme::TEXT_DIM }))
                            .child(name),
                    )
                    .into_any_element()
            })
            .collect();
        let mut out = vec![
            section("Background"),
            div().flex().flex_wrap().gap(px(14.)).px(px(2.)).children(tiles),
        ];
        out.push(self.choice_details(s, picture.as_ref(), cx));
        if s.background.is_picture() {
            out.push(section("Depth"));
            out.push(card(vec![self.stepper(
                "parallax",
                "Picture depth",
                "How far the picture drifts as you pan: lower feels further away.",
                s.parallax,
                settings::PARALLAX,
                |v| if v <= 0.0 { "Still".into() } else { format!("{:.0}%", v * 100.0) },
                |s| &mut s.parallax,
                cx,
            )]));
        }
        let percent = |v: f64| if v <= 0.0 { "Off".into() } else { format!("{:.0}%", v * 100.0) };
        let mut zoom_rows = Vec::new();
        if s.background.is_picture() {
            zoom_rows.push(self.stepper(
                "bg_blur",
                "Blur",
                "None at 1:1, softening as you zoom out, so the windows stand out.",
                s.bg_blur,
                settings::BG_BLUR,
                percent,
                |s| &mut s.bg_blur,
                cx,
            ));
        }
        zoom_rows.push(self.stepper(
            "bg_dim",
            "Dim",
            "Darkens the background the further out you zoom.",
            s.bg_dim,
            settings::BG_DIM,
            percent,
            |s| &mut s.bg_dim,
            cx,
        ));
        out.push(section("Zooming out"));
        out.push(card(zoom_rows));
        out
    }

    /// The controls for the chosen background.
    fn choice_details(&mut self, s: &Settings, picture: Option<&PathBuf>, cx: &mut Context<Self>) -> Div {
        let details = match s.background {
            Background::Wallpaper => vec![row(
                "Your Windows wallpaper",
                "Mirrored at its edges into one endless scene. Change it in Windows and the canvas follows.",
            )
            .child(self.button(
                "bg_windows",
                "Change…",
                |_, cx| cx.open_url("ms-settings:personalization-background"),
                cx,
            ))],
            Background::Image => {
                let failed = picture.is_some_and(|p| matches!(self.thumbs.get(p), Some(Thumb::Failed)));
                let hint = if failed { "Couldn't read this picture. PNG, JPEG and BMP work." } else { "Mirrored at its edges into one endless scene, like the wallpaper." };
                let shown: SharedString = picture
                    .map(|p| p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| p.display().to_string()))
                    .unwrap_or_else(|| "None chosen yet".into())
                    .into();
                vec![row("Picture", hint).child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(dim(shown).text_size(px(12.)).max_w(px(180.)).overflow_hidden())
                        .child(self.button("bg_choose", "Choose…", |this, cx| this.choose_picture(cx), cx)),
                )]
            }
            Background::Solid => {
                vec![row("Colour", "").child(self.swatches("bg_color", s.bg_color, |s| &mut s.bg_color, cx))]
            }
            Background::Gradient => vec![
                row("From", "").child(self.swatches("bg_from", s.bg_gradient_from, |s| &mut s.bg_gradient_from, cx)),
                row("To", "").child(self.swatches("bg_to", s.bg_gradient_to, |s| &mut s.bg_gradient_to, cx)),
                row("Direction", "").child(self.angles(s.bg_gradient_angle, cx)),
            ],
            Background::DotGrid => vec![self.toggle("grid", "Dots", "", s.show_grid, |s| &mut s.show_grid, cx)],
        };
        card(details).mt(px(16.))
    }

    /// A row of colour swatches; the one matching `value` is ringed.
    fn swatches(&self, id: &'static str, value: u32, field: fn(&mut Settings) -> &mut u32, cx: &mut Context<Self>) -> Div {
        let dots = SWATCHES.into_iter().enumerate().map(move |(i, c)| {
            let on = c == value;
            div()
                .id((id, i))
                .size(px(22.))
                .rounded_full()
                .p(px(2.))
                .border_2()
                .border_color(if on { theme::color(theme::ACCENT) } else { theme::color_a(0x00000000) })
                .cursor_pointer()
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.apply(cx, |s| *field(s) = c)))
                .child(div().size_full().rounded_full().bg(theme::color(c)).border_1().border_color(theme::color_a(theme::BORDER)))
        });
        div().flex_none().flex().flex_wrap().justify_end().max_w(px(300.)).gap(px(4.)).children(dots)
    }

    /// The gradient's direction presets as a segmented control.
    fn angles(&self, value: u32, cx: &mut Context<Self>) -> Div {
        let segments = ANGLES.into_iter().enumerate().map(|(i, (angle, arrow))| {
            let on = angle == value;
            div()
                .id(("bg_angle", i))
                .w(px(34.))
                .py(px(4.))
                .flex()
                .justify_center()
                .rounded(px(6.))
                .text_size(px(14.))
                .when(on, |d| d.bg(theme::color(theme::ACCENT)).text_color(theme::color(0xffffff)))
                .when(!on, |d| {
                    d.cursor_pointer().hover(|s| s.bg(theme::color(CONTROL_HOVER))).on_click(
                        cx.listener(move |this, _: &ClickEvent, _, cx| this.apply(cx, |s| s.bg_gradient_angle = angle)),
                    )
                })
                .child(arrow)
        });
        div().flex_none().flex().p(px(3.)).gap(px(2.)).rounded(px(8.)).bg(theme::color(CONTROL)).children(segments)
    }

    /// Starts making a preview of `path` unless one is made or on its way.
    fn want_thumb(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.thumbs.contains_key(&path) {
            return;
        }
        self.thumbs.insert(path.clone(), Thumb::Loading);
        cx.spawn(async move |this, cx| {
            let from = path.clone();
            let made = cx.background_executor().spawn(async move { crate::wallpaper::thumbnail(&from, THUMB.0, THUMB.1) }).await;
            let _ = this.update(cx, |this, cx| {
                this.thumbs.insert(path, made.map_or(Thumb::Failed, Thumb::Ready));
                cx.notify();
            });
        })
        .detach();
    }

    /// Asks for a picture file and shows it.
    fn choose_picture(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Use as background".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else { return };
            let Some(path) = paths.into_iter().next() else { return };
            let _ = this.update(cx, |this, cx| {
                // Read afresh: the file may have changed since its last preview.
                this.thumbs.remove(&path);
                this.apply(cx, |s| {
                    s.bg_image = path.display().to_string();
                    s.background = Background::Image;
                });
            });
        })
        .detach();
    }
}

/// A small picture of what `option` looks like with the current settings.
fn preview(option: Background, s: &Settings, thumb: Option<&Thumb>) -> Div {
    let frame = div()
        .w(px(PREVIEW.0))
        .h(px(PREVIEW.1))
        .relative()
        .overflow_hidden()
        .rounded(px(8.))
        .border_1()
        .border_color(theme::color_a(theme::BORDER))
        .bg(theme::color(theme::BG));
    let centred = |d: Div| d.flex().items_center().justify_center();
    match option {
        Background::Wallpaper | Background::Image => match thumb {
            Some(Thumb::Ready(img)) => frame.child(img_of(img.clone())),
            Some(Thumb::Loading) => frame.bg(theme::color(CONTROL)),
            _ if option == Background::Image => centred(frame.bg(theme::color(CONTROL)))
                .child(div().font_family(ICONS).text_size(px(16.)).text_color(theme::color(theme::TEXT_DIM)).child("\u{E710}")),
            _ => centred(frame.bg(theme::color(CONTROL))).child(dim("No picture").text_size(px(11.))),
        },
        Background::Solid => frame.bg(theme::color(s.bg_color)),
        Background::Gradient => frame.bg(backdrop::gradient(s)),
        Background::DotGrid => frame.child(
            canvas(|_, _, _| (), |bounds, _, window, _| {
                let dot = theme::color(theme::DOT);
                let mut y = 6.0;
                while y < PREVIEW.1 {
                    let mut x = 6.0;
                    while x < PREVIEW.0 {
                        let at = bounds.origin + point(px(x), px(y));
                        window.paint_quad(fill(Bounds::new(at, size(px(1.5), px(1.5))), dot));
                        x += 10.0;
                    }
                    y += 10.0;
                }
            })
            .absolute()
            .size_full(),
        ),
    }
}

fn img_of(image: std::sync::Arc<RenderImage>) -> impl IntoElement {
    img(image).absolute().size_full().object_fit(ObjectFit::Cover)
}
