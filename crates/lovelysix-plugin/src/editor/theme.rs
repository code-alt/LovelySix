//! Colours and lettering of the panel.

use nih_plug_egui::egui::{
    text::{LayoutJob, TextFormat},
    Align2, Color32, FontId, Painter, Pos2, Rect, Stroke,
};

pub const CHASSIS: Color32 = Color32::from_rgb(24, 21, 30);
pub const PLATE: Color32 = Color32::from_rgb(42, 37, 52);
pub const PLATE_EDGE: Color32 = Color32::from_rgb(61, 54, 75);
pub const SLOT: Color32 = Color32::from_rgb(17, 14, 22);
pub const TICK: Color32 = Color32::from_rgb(88, 80, 104);
pub const CAP: Color32 = Color32::from_rgb(233, 224, 209);
pub const CAP_SHADE: Color32 = Color32::from_rgb(176, 165, 150);
/// Main lettering.
pub const INK: Color32 = Color32::from_rgb(238, 229, 215);
/// Secondary lettering: switch positions that are not selected, hints.
pub const FAINT: Color32 = Color32::from_rgb(172, 162, 184);
pub const LAMP_OFF: Color32 = Color32::from_rgb(70, 62, 84);
pub const SCREEN: Color32 = Color32::from_rgb(13, 17, 20);

// One colour per job.
pub const CORAL: Color32 = Color32::from_rgb(255, 128, 97);
pub const AMBER: Color32 = Color32::from_rgb(247, 190, 72);
pub const TEAL: Color32 = Color32::from_rgb(88, 207, 186);
pub const ROSE: Color32 = Color32::from_rgb(242, 124, 172);
pub const IRIS: Color32 = Color32::from_rgb(152, 166, 255);

/// A line of a width and colour.
pub fn pen(width: f32, color: Color32) -> Stroke {
    Stroke { width, color }
}

/// Mixes two opaque colours.
pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let m = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
    Color32::from_rgb(m(a.r(), b.r()), m(a.g(), b.g()), m(a.b(), b.b()))
}

/// Lettering in the style of a printed panel. The built-in font is light, so it is struck twice.
pub fn label(
    painter: &Painter,
    at: Pos2,
    anchor: Align2,
    text: &str,
    size: f32,
    color: Color32,
) -> Rect {
    spaced(painter, at, anchor, text, size, 0.0, color)
}

pub fn spaced(
    painter: &Painter,
    at: Pos2,
    anchor: Align2,
    text: &str,
    size: f32,
    spacing: f32,
    color: Color32,
) -> Rect {
    let format = TextFormat {
        font_id: FontId::proportional(size),
        extra_letter_spacing: spacing,
        color,
        ..Default::default()
    };
    let galley = painter.layout_job(LayoutJob::single_section(text.to_string(), format));
    let rect = anchor.anchor_size(at, galley.size());
    let min = rect.min.round();
    painter.galley(min, galley.clone(), color);
    painter.galley(min + nih_plug_egui::egui::vec2(0.4, 0.0), galley, color);
    rect
}
