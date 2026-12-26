// SPDX-FileCopyrightText: 2026 Robin Petereit
// SPDX-License-Identifier: Apache-2.0

use eframe::egui::{
    self, Color32, CornerRadius, FontFamily, FontId, Margin, RichText, Stroke, TextStyle, Theme,
    vec2,
};
use std::cell::Cell;

const ACCENT: Color32 = Color32::from_rgb(52, 120, 204);

thread_local! {
    /// Colours are asked for in many places, all on the window's thread.
    static LIGHT: Cell<bool> = const { Cell::new(false) };
}

/// Call at the start of every frame.
pub fn follow(ctx: &egui::Context) {
    LIGHT.set(ctx.theme() == Theme::Light);
}

fn pick(dark: Color32, light: Color32) -> Color32 {
    if LIGHT.get() { light } else { dark }
}

pub fn good() -> Color32 {
    pick(
        Color32::from_rgb(88, 190, 120),
        Color32::from_rgb(25, 125, 55),
    )
}

pub fn warn() -> Color32 {
    pick(
        Color32::from_rgb(230, 176, 70),
        Color32::from_rgb(160, 95, 0),
    )
}

pub fn bad() -> Color32 {
    pick(
        Color32::from_rgb(240, 105, 95),
        Color32::from_rgb(195, 35, 30),
    )
}

/// Lines and text that must stand out in a plot.
pub fn strong() -> Color32 {
    pick(Color32::WHITE, Color32::BLACK)
}

pub fn soft() -> Color32 {
    pick(Color32::LIGHT_GRAY, Color32::from_gray(70))
}

pub fn border() -> Color32 {
    pick(Color32::from_gray(165), Color32::from_gray(110))
}

/// Edge of dots and arrows, and background of the readout.
pub fn contrast(alpha: u8) -> Color32 {
    pick(
        Color32::from_black_alpha(alpha),
        Color32::from_white_alpha(alpha),
    )
}

pub fn shade() -> Color32 {
    pick(Color32::from_white_alpha(18), Color32::from_black_alpha(18))
}

pub const TRACES: usize = 8;

/// Trace colours that stay apart, for a dark and for a light background.
pub fn trace(i: usize) -> Color32 {
    const COLORS: [([u8; 3], [u8; 3]); TRACES] = [
        ([255, 209, 84], [160, 115, 0]),
        ([90, 190, 255], [0, 105, 190]),
        ([255, 122, 150], [210, 35, 85]),
        ([120, 220, 140], [20, 130, 50]),
        ([200, 150, 255], [125, 65, 205]),
        ([255, 160, 90], [200, 85, 0]),
        ([110, 225, 215], [0, 125, 125]),
        ([210, 210, 210], [85, 85, 85]),
    ];
    let (dark, light) = COLORS[i % TRACES];
    let rgb = |c: [u8; 3]| Color32::from_rgb(c[0], c[1], c[2]);
    pick(rgb(dark), rgb(light))
}

pub fn apply(ctx: &egui::Context) {
    ctx.all_styles_mut(|s| {
        s.spacing.item_spacing = vec2(8.0, 6.0);
        s.spacing.button_padding = vec2(10.0, 4.0);
        s.spacing.interact_size.y = 24.0;
        s.spacing.window_margin = Margin::same(14);
        for (style, size) in [
            (TextStyle::Body, 13.5),
            (TextStyle::Button, 13.5),
            (TextStyle::Heading, 19.0),
            (TextStyle::Small, 11.0),
        ] {
            s.text_styles
                .insert(style, FontId::new(size, FontFamily::Proportional));
        }
        let v = &mut s.visuals;
        v.selection.stroke = Stroke::new(1.0, Color32::WHITE);
        v.hyperlink_color = ACCENT;
        for w in [
            &mut v.widgets.inactive,
            &mut v.widgets.hovered,
            &mut v.widgets.active,
            &mut v.widgets.open,
        ] {
            w.corner_radius = CornerRadius::same(5);
        }
    });
    ctx.style_mut_of(Theme::Dark, |s| {
        let v = &mut s.visuals;
        v.panel_fill = Color32::from_rgb(27, 30, 35);
        v.window_fill = Color32::from_rgb(33, 37, 43);
        v.extreme_bg_color = Color32::from_rgb(18, 20, 24);
        v.faint_bg_color = Color32::from_rgb(32, 35, 41);
        v.selection.bg_fill = Color32::from_rgb(44, 86, 138);
        v.widgets.noninteractive.fg_stroke.color = Color32::from_rgb(205, 210, 218);
        v.widgets.inactive.fg_stroke.color = Color32::from_rgb(220, 224, 230);
        v.widgets.inactive.weak_bg_fill = Color32::from_rgb(48, 53, 62);
        v.widgets.hovered.weak_bg_fill = Color32::from_rgb(60, 67, 78);
    });
    ctx.style_mut_of(Theme::Light, |s| {
        let v = &mut s.visuals;
        v.panel_fill = Color32::from_rgb(243, 244, 246);
        v.window_fill = Color32::from_rgb(252, 252, 253);
        v.extreme_bg_color = Color32::WHITE;
        v.faint_bg_color = Color32::from_rgb(233, 235, 239);
        v.selection.bg_fill = ACCENT;
        v.widgets.noninteractive.fg_stroke.color = Color32::from_rgb(45, 50, 58);
        v.widgets.inactive.fg_stroke.color = Color32::from_rgb(35, 40, 48);
        v.widgets.inactive.bg_fill = Color32::from_rgb(208, 213, 220);
        v.widgets.inactive.weak_bg_fill = Color32::from_rgb(221, 225, 231);
        v.widgets.hovered.weak_bg_fill = Color32::from_rgb(205, 211, 220);
    });
}

pub fn primary(text: &str) -> egui::Button<'static> {
    egui::Button::new(
        RichText::new(text.to_owned())
            .color(Color32::WHITE)
            .strong(),
    )
    .fill(ACCENT)
}
