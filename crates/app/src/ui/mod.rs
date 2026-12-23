pub mod home;
pub mod library;
pub mod player;
pub mod settings;

use eframe::egui::{self, Color32, CornerRadius, Stroke, Style, Visuals};

pub const ACCENT: Color32 = Color32::from_rgb(124, 92, 255);
pub const GREEN: Color32 = Color32::from_rgb(46, 204, 113);
pub const RED: Color32 = Color32::from_rgb(235, 77, 75);
pub const CARD_BG: Color32 = Color32::from_rgb(24, 26, 34);
pub const BG: Color32 = Color32::from_rgb(16, 17, 23);
pub const MUTED: Color32 = Color32::from_rgb(148, 155, 172);

pub fn apply_theme(ctx: &egui::Context) {
    let mut visuals = Visuals::dark();
    visuals.panel_fill = BG;
    visuals.window_fill = CARD_BG;
    visuals.extreme_bg_color = Color32::from_rgb(12, 13, 18);
    visuals.faint_bg_color = Color32::from_rgb(30, 33, 44);
    visuals.selection.bg_fill = ACCENT;
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(34, 37, 50);
    visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(34, 37, 50);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(48, 52, 70);
    visuals.widgets.active.bg_fill = ACCENT;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, Color32::from_rgb(42, 46, 62));
    visuals.widgets.inactive.corner_radius = CornerRadius::same(6);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(6);
    visuals.widgets.active.corner_radius = CornerRadius::same(6);
    let mut style = Style { visuals, ..Default::default() };
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(12.0, 6.0);
    ctx.set_global_style(style);
}

pub fn format_duration(secs: f64) -> String {
    let s = secs.max(0.0).round() as u64;
    let m = s / 60;
    let r = s % 60;
    format!("{m:02}:{r:02}")
}

pub fn format_bytes(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = MB * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else {
        format!("{:.0} KB", b / 1024.0)
    }
}
