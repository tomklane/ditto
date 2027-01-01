//! Neutral greys, like a grading suite: nothing on screen should tint how you see footage.

use eframe::egui::{
    self, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Stroke, TextStyle,
};
use std::sync::Arc;

pub const BG: Color32 = Color32::from_rgb(24, 24, 24);
pub const PANEL: Color32 = Color32::from_rgb(32, 32, 32);
pub const RAISED: Color32 = Color32::from_rgb(46, 46, 46);
pub const HOVER: Color32 = Color32::from_rgb(58, 58, 58);
pub const LINE: Color32 = Color32::from_rgb(56, 56, 56);
pub const SELECTED: Color32 = Color32::from_rgb(42, 66, 70);
pub const TEXT: Color32 = Color32::from_rgb(222, 222, 222);
pub const DIM: Color32 = Color32::from_rgb(156, 156, 156);
pub const ACCENT: Color32 = Color32::from_rgb(108, 190, 196);
pub const GOOD: Color32 = Color32::from_rgb(136, 190, 120);
pub const WARN: Color32 = Color32::from_rgb(228, 176, 98);
pub const BAD: Color32 = Color32::from_rgb(230, 124, 112);
pub const PART: Color32 = Color32::from_rgb(201, 163, 230);

pub fn strong() -> FontFamily {
    FontFamily::Name("strong".into())
}

pub fn apply(ctx: &egui::Context) {
    let mut f = FontDefinitions::default();
    f.font_data.insert(
        "plex".into(),
        Arc::new(FontData::from_static(include_bytes!(
            "../assets/IBMPlexSans_400Regular.ttf"
        ))),
    );
    f.font_data.insert(
        "plex-strong".into(),
        Arc::new(FontData::from_static(include_bytes!(
            "../assets/IBMPlexSans_600SemiBold.ttf"
        ))),
    );
    let prop = f.families.get_mut(&FontFamily::Proportional).unwrap();
    prop.insert(0, "plex".into());
    let mut s = prop.clone();
    s.insert(0, "plex-strong".into());
    f.families.insert(strong(), s);
    ctx.set_fonts(f);

    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        s.text_styles = [
            (TextStyle::Heading, FontId::new(24.0, strong())),
            (TextStyle::Body, FontId::new(15.0, FontFamily::Proportional)),
            (
                TextStyle::Button,
                FontId::new(15.0, FontFamily::Proportional),
            ),
            (
                TextStyle::Small,
                FontId::new(13.5, FontFamily::Proportional),
            ),
            (
                TextStyle::Monospace,
                FontId::new(12.5, FontFamily::Monospace),
            ),
        ]
        .into();
        s.spacing.item_spacing = egui::vec2(8.0, 6.0);
        s.spacing.button_padding = egui::vec2(13.0, 7.0);
        s.spacing.interact_size.y = 30.0;
        s.spacing.window_margin = egui::Margin::same(20);
        s.interaction.selectable_labels = false;
        let v = &mut s.visuals;
        v.dark_mode = true;
        v.panel_fill = BG;
        v.window_fill = PANEL;
        v.window_stroke = Stroke::new(1.0, LINE);
        v.extreme_bg_color = Color32::from_rgb(17, 17, 17);
        v.faint_bg_color = Color32::from_rgb(28, 28, 28);
        v.override_text_color = Some(TEXT);
        v.hyperlink_color = ACCENT;
        v.selection.bg_fill = SELECTED;
        v.selection.stroke = Stroke::new(1.0, ACCENT);
        let r = CornerRadius::same(7);
        for w in [
            &mut v.widgets.noninteractive,
            &mut v.widgets.inactive,
            &mut v.widgets.hovered,
            &mut v.widgets.active,
            &mut v.widgets.open,
        ] {
            w.corner_radius = r;
            w.expansion = 0.0;
        }
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0, LINE);
        v.widgets.inactive.weak_bg_fill = RAISED;
        v.widgets.inactive.bg_fill = RAISED;
        v.widgets.inactive.bg_stroke = Stroke::NONE;
        v.widgets.hovered.weak_bg_fill = HOVER;
        v.widgets.hovered.bg_fill = HOVER;
        v.widgets.hovered.bg_stroke = Stroke::NONE;
        v.widgets.active.weak_bg_fill = HOVER;
        v.widgets.active.bg_fill = HOVER;
        v.widgets.active.bg_stroke = Stroke::new(1.0, ACCENT);
        v.widgets.open.weak_bg_fill = HOVER;
    });
}
