use eframe::egui::{
    self, Button, Color32, CornerRadius, Frame, Margin, Response, RichText, Stroke, Ui, Vec2,
    Visuals,
};

/// Authentic Rust-inspired dark palette.
pub const BG_BASE: Color32 = Color32::from_rgb(16, 15, 17); // #100F11 deep obsidian
pub const BG_SIDEBAR: Color32 = Color32::from_rgb(22, 20, 24); // #161418
pub const BG_CARD: Color32 = Color32::from_rgb(30, 27, 32); // #1E1B20
pub const BG_CARD_HOVER: Color32 = Color32::from_rgb(39, 34, 41); // #272229
pub const BG_INPUT: Color32 = Color32::from_rgb(25, 22, 27);
pub const BORDER_SUBTLE: Color32 = Color32::from_rgb(52, 46, 54); // #342E36

pub const RUST_PRIMARY: Color32 = Color32::from_rgb(206, 66, 43); // #CE422B official Rust orange-red
pub const RUST_HOVER: Color32 = Color32::from_rgb(226, 84, 58); // #E2543A
pub const RUST_BRIGHT: Color32 = Color32::from_rgb(244, 114, 52); // #F47234 warm copper
pub const RUST_SOFT_BG: Color32 = Color32::from_rgb(56, 26, 22); // subtle tinted rust surface

pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(243, 239, 234); // #F3EFEA warm off-white
pub const TEXT_MUTED: Color32 = Color32::from_rgb(158, 149, 142); // #9E958E

pub const STATUS_OK: Color32 = Color32::from_rgb(63, 185, 80); // #3FB950
pub const STATUS_WARN: Color32 = Color32::from_rgb(218, 165, 32); // #DAA520
pub const STATUS_ERR: Color32 = Color32::from_rgb(248, 81, 73); // #F85149

/// Applies the RustDroid dark + Rust-accent visual theme to the egui context.
pub fn apply_rust_dark_theme(ctx: &egui::Context) {
    let mut visuals = Visuals::dark();

    visuals.dark_mode = true;
    visuals.override_text_color = Some(TEXT_PRIMARY);
    visuals.panel_fill = BG_BASE;
    visuals.window_fill = BG_CARD;
    visuals.extreme_bg_color = BG_INPUT;
    visuals.faint_bg_color = Color32::from_rgb(26, 23, 28);
    visuals.code_bg_color = BG_INPUT;

    visuals.selection.bg_fill = RUST_PRIMARY;
    visuals.selection.stroke = Stroke::new(1.0_f32, Color32::WHITE);
    visuals.slider_trailing_fill = true;
    visuals.hyperlink_color = RUST_BRIGHT;
    visuals.warn_fg_color = STATUS_WARN;
    visuals.error_fg_color = STATUS_ERR;

    visuals.window_corner_radius = CornerRadius::same(10);
    visuals.window_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);

    visuals.widgets.noninteractive.bg_fill = BG_CARD;
    visuals.widgets.noninteractive.weak_bg_fill = BG_SIDEBAR;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER_SUBTLE);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.noninteractive.corner_radius = CornerRadius::same(6);

    visuals.widgets.inactive.bg_fill = Color32::from_rgb(48, 43, 52);
    visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(38, 34, 42);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(72, 64, 76));
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, TEXT_PRIMARY);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(6);

    visuals.widgets.hovered.bg_fill = BG_CARD_HOVER;
    visuals.widgets.hovered.weak_bg_fill = BG_CARD_HOVER;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, RUST_PRIMARY);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.5_f32, Color32::WHITE);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(6);

    visuals.widgets.active.bg_fill = RUST_PRIMARY;
    visuals.widgets.active.weak_bg_fill = RUST_PRIMARY;
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, RUST_BRIGHT);
    visuals.widgets.active.fg_stroke = Stroke::new(1.5_f32, Color32::WHITE);
    visuals.widgets.active.corner_radius = CornerRadius::same(6);

    visuals.widgets.open.bg_fill = BG_CARD_HOVER;
    visuals.widgets.open.weak_bg_fill = BG_CARD_HOVER;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0_f32, RUST_PRIMARY);
    visuals.widgets.open.corner_radius = CornerRadius::same(6);

    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(10.0, 8.0);
    style.spacing.button_padding = Vec2::new(12.0, 6.0);
    style.spacing.window_margin = Margin::same(14);
    style.spacing.indent = 16.0;
    style.spacing.slider_width = 210.0;
    ctx.set_style(style);
}

/// Styled container card with dark surface and subtle border.
pub fn card_frame() -> Frame {
    Frame::new()
        .fill(BG_CARD)
        .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(14))
}

/// Highlighted card with a subtle Rust-tinted accent border.
pub fn accent_card_frame() -> Frame {
    Frame::new()
        .fill(RUST_SOFT_BG)
        .stroke(Stroke::new(1.0_f32, RUST_PRIMARY))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::same(14))
}

/// Primary Rust-orange action button.
pub fn primary_button(ui: &mut Ui, label: &str) -> Response {
    ui.add(
        Button::new(RichText::new(label).strong().color(Color32::WHITE))
            .fill(RUST_PRIMARY)
            .stroke(Stroke::new(1.0_f32, RUST_HOVER))
            .corner_radius(CornerRadius::same(7))
            .min_size(Vec2::new(0.0, 32.0)),
    )
}

/// Secondary subtle dark button.
pub fn secondary_button(ui: &mut Ui, label: &str) -> Response {
    ui.add(
        Button::new(RichText::new(label).color(TEXT_PRIMARY))
            .fill(Color32::from_rgb(38, 34, 41))
            .stroke(Stroke::new(1.0_f32, BORDER_SUBTLE))
            .corner_radius(CornerRadius::same(7))
            .min_size(Vec2::new(0.0, 30.0)),
    )
}

/// Small colored status pill badge.
pub fn status_badge(ui: &mut Ui, label: &str, color: Color32) {
    let bg = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 32);
    Frame::new()
        .fill(bg)
        .stroke(Stroke::new(1.0_f32, color))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(Margin::symmetric(8, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(label).small().strong().color(color));
        });
}
