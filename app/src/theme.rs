//! Modern dark neon pro-audio colour tokens, 4-stop neon loudness spectrum,
//! track palettes, tabular numeral features, and time formatting.

use std::sync::{Arc, LazyLock};

use gpui_kit::{FontFeatures, Hsla, Rgba, rgb, rgba};
use loudnorm_live::types::Color;

/// OpenType tabular figures (`tnum`) so changing timers and meters never jitter horizontally.
#[must_use]
pub fn tabular_nums() -> FontFeatures {
    static TNUM: LazyLock<Arc<Vec<(String, u32)>>> =
        LazyLock::new(|| Arc::new(vec![("tnum".to_owned(), 1)]));
    FontFeatures(Arc::clone(&TNUM))
}

// Surface & text tokens (deep obsidian console)
pub fn bg_top() -> Hsla {
    rgb(0x0D0E12).into()
}
pub fn bg_scope() -> Hsla {
    rgb(0x08090D).into()
}
pub fn bg_set() -> Hsla {
    rgb(0x13151B).into()
}
pub fn bg_popover() -> Hsla {
    rgb(0x1B1E27).into()
}
pub fn border_subtle() -> Hsla {
    rgba(0xFFFFFF16).into()
}
pub fn text_primary() -> Hsla {
    rgb(0xF5F7FA).into()
}
pub fn text_dim() -> Hsla {
    rgb(0x949BB0).into()
}
pub fn text_popover() -> Hsla {
    rgb(0xB0B7CC).into()
}
pub fn warn() -> Hsla {
    rgb(0xFFB84D).into()
}
pub fn neon_cyan() -> Hsla {
    rgb(0x00E5FF).into()
}
pub fn preview_accent() -> Hsla {
    rgb(0x38BDF8).into()
}
pub fn button_bg() -> Hsla {
    rgba(0xFFFFFF0F).into()
}
pub fn button_hover() -> Hsla {
    rgba(0xFFFFFF1C).into()
}
pub fn keycap_bg() -> Hsla {
    rgba(0xFFFFFF14).into()
}
pub fn button_main_bg() -> Hsla {
    rgb(0x00E5FF).into()
}
pub fn button_main_text() -> Hsla {
    rgb(0x07090D).into()
}
pub fn segment_selected() -> Hsla {
    rgba(0x00E5FF29).into()
}
pub fn continue_on_bg() -> Hsla {
    rgba(0xA855F738).into()
}
pub fn continue_on_border() -> Hsla {
    rgb(0xC084FC).into()
}
pub fn link_pill() -> Hsla {
    rgb(0x00E5FF).into()
}
pub fn link_arrow() -> Hsla {
    rgb(0x07090D).into()
}
pub fn empty_slot_bg() -> Hsla {
    rgba(0xFFFFFF07).into()
}
pub fn played_overlay() -> Hsla {
    rgba(0x08090DB8).into() // deep dim on played waveform so upcoming peaks pop
}
pub fn key_chip_bg() -> Hsla {
    rgba(0x00000059).into()
}

/// Complete neon-accented dark colour set for one pad/track colour.
#[derive(Debug, Clone, Copy)]
pub struct TrackPalette {
    pub pad: u32,
    pub playing_rest: u32,
    pub playing_played: u32,
    pub previewed: u32,
    pub list_chip: u32,
    pub list_row_playing: u32,
}

/// Returns the neon-modern track palette for `color` (5 distinct hues, no amber/orange).
#[must_use]
pub fn track_palette(color: Color) -> TrackPalette {
    match color {
        Color::Blue | Color::Indigo => TrackPalette {
            pad: 0x162A4D,
            playing_rest: 0x10203D,
            playing_played: 0x1D4ED8,
            previewed: 0x1E3A6E,
            list_chip: 0x3B82F6,
            list_row_playing: 0x14274A,
        },
        Color::Rose | Color::Amber => TrackPalette {
            pad: 0x4A1838,
            playing_rest: 0x3B122C,
            playing_played: 0xBE185D,
            previewed: 0x6B214F,
            list_chip: 0xF43F5E,
            list_row_playing: 0x3D142E,
        },
        Color::Teal | Color::Sage => TrackPalette {
            pad: 0x0C3C3D,
            playing_rest: 0x082D2E,
            playing_played: 0x0D9488,
            previewed: 0x115254,
            list_chip: 0x14B8A6,
            list_row_playing: 0x0A3233,
        },
        Color::Plum => TrackPalette {
            pad: 0x301E57,
            playing_rest: 0x241645,
            playing_played: 0x7C3AED,
            previewed: 0x452A7A,
            list_chip: 0xA855F7,
            list_row_playing: 0x28194A,
        },
        Color::Grey => TrackPalette {
            pad: 0x282D38,
            playing_rest: 0x1E222B,
            playing_played: 0x475569,
            previewed: 0x363D4D,
            list_chip: 0x94A3B8,
            list_row_playing: 0x222731,
        },
    }
}

/// The 5 selectable track colours shown in the right-click Colour menu.
pub const SELECTABLE_COLORS: [(Color, &str); 5] = [
    (Color::Blue, "Blue"),
    (Color::Rose, "Rose"),
    (Color::Teal, "Teal"),
    (Color::Plum, "Purple"),
    (Color::Grey, "Grey"),
];

/// High-contrast 4-stop neon loudness spectrum relative to house level:
/// - `<= -10.0 LU` (quiet intro/breakdown) -> Electric Royal Blue `#2563EB`
/// - `  -4.0 LU`   (moderate / verse)      -> Neon Cyan `#00E5FF`
/// - `  +0.0 LU`   (house level / chorus)  -> Luminous Amber-Gold `#FFB800`
/// - `>= +3.0 LU`  (loud drop / peak)      -> Hot Neon Coral-Pink `#FF3D71`
#[must_use]
pub fn loudness_rgb(rel_lu: f32) -> (u8, u8, u8) {
    const DEEP_BLUE: (f32, f32, f32) = (0x25 as f32, 0x63 as f32, 0xEB as f32);
    const CYAN: (f32, f32, f32) = (0x00 as f32, 0xE5 as f32, 0xFF as f32);
    const GOLD: (f32, f32, f32) = (0xFF as f32, 0xB8 as f32, 0x00 as f32);
    const CORAL: (f32, f32, f32) = (0xFF as f32, 0x3D as f32, 0x71 as f32);

    if rel_lu <= -10.0 {
        (DEEP_BLUE.0 as u8, DEEP_BLUE.1 as u8, DEEP_BLUE.2 as u8)
    } else if rel_lu < -4.0 {
        let t = (rel_lu - (-10.0)) / 6.0;
        lerp_rgb(DEEP_BLUE, CYAN, t)
    } else if rel_lu < 0.0 {
        let t = (rel_lu - (-4.0)) / 4.0;
        lerp_rgb(CYAN, GOLD, t)
    } else if rel_lu < 3.0 {
        let t = rel_lu / 3.0;
        lerp_rgb(GOLD, CORAL, t)
    } else {
        (CORAL.0 as u8, CORAL.1 as u8, CORAL.2 as u8)
    }
}

fn lerp_rgb(a: (f32, f32, f32), b: (f32, f32, f32), t: f32) -> (u8, u8, u8) {
    let t = t.clamp(0.0, 1.0);
    (
        (a.0 + (b.0 - a.0) * t).round() as u8,
        (a.1 + (b.1 - a.1) * t).round() as u8,
        (a.2 + (b.2 - a.2) * t).round() as u8,
    )
}

/// Converts a 0xRRGGBB hex literal to `Hsla` with `alpha` in `0.0..=1.0`.
#[must_use]
pub fn hex_alpha(hex: u32, alpha: f32) -> Hsla {
    let r = ((hex >> 16) & 0xFF) as f32 / 255.0;
    let g = ((hex >> 8) & 0xFF) as f32 / 255.0;
    let b = (hex & 0xFF) as f32 / 255.0;
    Rgba { r, g, b, a: alpha }.into()
}

/// Formats seconds as `m:ss`, or `h:mm:ss` from one hour (`04` §3).
#[must_use]
pub fn format_time(secs: f64) -> String {
    let total = secs.max(0.0).floor() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Formats remaining time with a real Unicode minus sign (`−2:24`, `04` §3).
#[must_use]
pub fn format_remaining(secs: f64) -> String {
    format!("−{}", format_time(secs))
}

/// Formats a signed dB value using a real minus sign (`−9.1 dB`, `+1.0 dB`).
#[must_use]
pub fn format_signed_db(db: f64) -> String {
    if db < -0.05 {
        format!("−{:.1} dB", db.abs())
    } else if db > 0.05 {
        format!("+{db:.1} dB")
    } else {
        "0.0 dB".to_owned()
    }
}

/// Formats a LUFS number with a real minus sign (`−18`).
#[must_use]
pub fn format_lufs_int(lufs: f64) -> String {
    if lufs < 0.0 {
        format!("−{:.0}", lufs.abs())
    } else {
        format!("{lufs:.0}")
    }
}
