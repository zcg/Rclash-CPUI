use cpui::{Color, Theme};
use rclash_core::config::{CustomThemePreferences, CUSTOM_PALETTE_ID};
use rclash_core::theme::PaletteSpec;

fn color(c: rclash_core::theme::RgbColor) -> Color {
    Color::hex((u32::from(c.r) << 16) | (u32::from(c.g) << 8) | u32::from(c.b))
}

/// Maps an Rclash palette onto an official CPUI [`Theme`] without overriding CPUI's
/// geometry tokens (spacing = 8, radii 4/6/10, control heights 24/32/40, row height 28).
///
/// `ui.set_zoom` handles overall scaling so font sizes and control proportions stay aligned.
pub fn cpui_theme(
    palette_id: &str,
    dark: bool,
    custom: &CustomThemePreferences,
    _zoom: f32,
    reduce_motion: bool,
) -> Theme {
    let spec = PaletteSpec::resolve_with_custom(palette_id, dark, custom);
    let accent = color(spec.accent);
    let base = if dark { Theme::dark() } else { Theme::light() };
    // 14 px body size matches CPUI's default control-height baseline on every platform.
    let tuned = base.with_accent(accent).with_font_size(14.0);

    let background = color(spec.bg);
    let surface = if dark {
        color(spec.surface).mix(background, 0.25)
    } else {
        // Keep inputs/cards crisp above a lightly tinted window background.
        color(spec.surface).mix(Color::hex(0xffffff), 0.35)
    };
    let foreground = color(spec.text_primary);
    let muted_foreground = color(spec.text_muted);
    let muted = if dark {
        background.mix(surface, 0.65)
    } else {
        background
            .mix(Color::hex(0xf4f4f5), 0.45)
            .mix(Color::hex(0x000000), 0.012)
    };
    let border = color(spec.border);
    let border_strong = muted_foreground.mix(foreground, 0.28).alpha(0.55);
    let secondary = if dark {
        surface.mix(Color::hex(0x333337), 0.45)
    } else {
        muted.mix(Color::hex(0xe9e9eb), 0.55)
    };

    Theme {
        background,
        foreground,
        surface,
        muted,
        muted_foreground,
        border,
        border_strong,
        secondary,
        secondary_foreground: foreground,
        shadow: if dark {
            Color::hex(0x000000).alpha(0.28)
        } else {
            Color::hex(0x000000).alpha(0.05)
        },
        motion: if reduce_motion { 0.0 } else { tuned.motion },
        motion_effects: if reduce_motion {
            cpui::MotionEffects { scroll: false, reorder: false, popup: false, feedback: false }
        } else {
            tuned.motion_effects
        },
        ..tuned
    }
}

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

/// Palette-aware chart colors `(upload, download)` for self-painted canvases.
pub fn chart_colors(
    palette_id: &str,
    dark: bool,
    custom: &CustomThemePreferences,
) -> (Color, Color) {
    let spec = PaletteSpec::resolve_with_custom(palette_id, dark, custom);
    let net = spec.network_colors();
    (color(net.chart_upload), color(net.chart_download))
}

/// Delay text color following CPUI's semantic token roles.
pub fn delay_color(theme: &Theme, delay: Option<u32>) -> Color {
    match delay {
        Some(ms) if ms < 150 => theme.success,
        Some(ms) if ms < 400 => theme.warning,
        Some(_) => theme.danger,
        None => theme.muted_foreground,
    }
}

pub fn is_custom_palette(palette_id: &str) -> bool {
    palette_id == CUSTOM_PALETTE_ID
}
