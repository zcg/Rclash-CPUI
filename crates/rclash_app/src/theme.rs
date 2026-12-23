use cpui::{Color, Theme};
use rclash_core::config::CustomThemePreferences;
use rclash_core::theme::PaletteSpec;

fn color(c: rclash_core::theme::RgbColor) -> Color {
    Color::hex((u32::from(c.r) << 16) | (u32::from(c.g) << 8) | u32::from(c.b))
}

/// Maps the shared Rclash design tokens onto a CPUI [`Theme`].
pub fn cpui_theme(
    palette_id: &str,
    dark: bool,
    custom: &CustomThemePreferences,
    zoom: f32,
    reduce_motion: bool,
) -> Theme {
    let spec = PaletteSpec::resolve_with_custom(palette_id, dark, custom);
    let net = spec.network_colors();
    let mut theme = if dark { Theme::dark() } else { Theme::light() };
    theme.background = color(spec.bg);
    theme.foreground = color(spec.text_primary);
    theme.surface = color(spec.surface);
    theme.muted = color(spec.card_bg());
    theme.muted_foreground = color(spec.text_muted);
    theme.border = color(spec.border);
    theme.border_strong = color(spec.accent);
    theme.accent = color(spec.accent);
    theme.accent_hover = color(spec.accent).mix(Color::hex(0xffffff), 0.20);
    theme.accent_active = color(spec.accent).mix(Color::hex(0x000000), 0.26);
    theme.accent_foreground = Color::hex(0xffffff);
    theme.secondary = color(spec.card_bg());
    theme.secondary_foreground = color(spec.text_primary);
    theme.shadow = Color::hex(0x000000).alpha(if dark { 0.35 } else { 0.10 });
    theme.danger = color(net.delay_slow);
    theme.success = color(net.delay_fast);
    theme.warning = color(net.delay_medium);
    theme.ring = color(spec.accent);
    theme.selection = color(spec.accent).alpha(0.25);
    let size = (theme.font_size * zoom.clamp(0.8, 1.5)).clamp(10.0, 24.0);
    let theme = theme.with_font_size(size).with_radius(8.0);
    let _ = reduce_motion;
    theme
}

/// The two themes passed to CPUI so the OS appearance switch keeps working.
pub fn theme_pair(
    palette_id: &str,
    custom: &CustomThemePreferences,
    zoom: f32,
    reduce_motion: bool,
) -> (Theme, Theme) {
    (
        cpui_theme(palette_id, false, custom, zoom, reduce_motion),
        cpui_theme(palette_id, true, custom, zoom, reduce_motion),
    )
}

/// Semantic colors used by self-painted canvases (traffic chart, orbits).
pub fn semantic() -> (Color, Color) {
    (Color::hex(0xC27646), Color::hex(0x3D6599))
}
