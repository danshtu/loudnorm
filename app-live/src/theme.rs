//! Exact colour tokens, loudness gradient, track palettes, and tabular time
//! formatting from `docs/04-live-ui-spec.md` §2–§3.

use gpui_kit::{Hsla, Rgba, rgb, rgba};
use loudnorm_live::types::Color;

// Surface & text tokens (`04` §2)
pub fn bg_top() -> Hsla {
    rgb(0x151517).into()
}
pub fn bg_set() -> Hsla {
    rgb(0x1C1C1E).into()
}
pub fn bg_popover() -> Hsla {
    rgb(0x2A2A2D).into()
}
pub fn text_primary() -> Hsla {
    rgb(0xF5F5F7).into()
}
pub fn text_dim() -> Hsla {
    rgb(0xA9A9B0).into()
}
pub fn text_popover() -> Hsla {
    rgb(0xB4B4BB).into()
}
pub fn warn() -> Hsla {
    rgb(0xFFC471).into()
}
pub fn preview_accent() -> Hsla {
    rgb(0x7CC4FF).into()
}
pub fn button_bg() -> Hsla {
    rgba(0xFFFFFF12).into() // white 7%
}
pub fn button_hover() -> Hsla {
    rgba(0xFFFFFF1F).into() // white 12%
}
pub fn button_main_bg() -> Hsla {
    rgb(0xF5F5F7).into()
}
pub fn button_main_text() -> Hsla {
    rgb(0x151517).into()
}
pub fn segment_selected() -> Hsla {
    rgba(0xFFFFFF29).into() // white 16%
}
pub fn continue_on_bg() -> Hsla {
    rgba(0xFFFFFF33).into() // white 20%
}
pub fn link_pill() -> Hsla {
    rgb(0xD5DBE2).into()
}
pub fn link_arrow() -> Hsla {
    rgb(0x151517).into()
}
pub fn empty_slot_bg() -> Hsla {
    rgba(0xFFFFFF08).into() // white 3%
}
pub fn played_overlay() -> Hsla {
    rgba(0x151517AD).into() // bg.top at 68%
}
pub fn key_chip_bg() -> Hsla {
    rgba(0x0000004D).into() // black 30%
}

/// Complete colour set for one pad/track colour (`04` §2).
#[derive(Debug, Clone, Copy)]
pub struct TrackPalette {
    pub pad: u32,
    pub playing_rest: u32,
    pub playing_played: u32,
    pub previewed: u32,
    pub list_chip: u32,
    pub list_row_playing: u32,
}

/// Returns the spec palette for `color`.
/// Note: `04` §2 intentionally omits amber/orange track colours (amber = loud/warn),
/// so any legacy `Amber`/`Sage`/`Indigo` maps cleanly to the 5 spec track colours.
#[must_use]
pub fn track_palette(color: Color) -> TrackPalette {
    match color {
        Color::Blue | Color::Indigo => TrackPalette {
            pad: 0x294875,
            playing_rest: 0x1F3D69,
            playing_played: 0x3B71BF,
            previewed: 0x355B92,
            list_chip: 0x5286D3,
            list_row_playing: 0x20385C,
        },
        Color::Rose | Color::Amber => TrackPalette {
            pad: 0x69334E,
            playing_rest: 0x5D2843,
            playing_played: 0xA94C7D,
            previewed: 0x834163,
            list_chip: 0xBF6291,
            list_row_playing: 0x52273D,
        },
        Color::Teal | Color::Sage => TrackPalette {
            pad: 0x00564E,
            playing_rest: 0x004B43,
            playing_played: 0x00897C,
            previewed: 0x006C62,
            list_chip: 0x009E90,
            list_row_playing: 0x00433D,
        },
        Color::Plum => TrackPalette {
            pad: 0x4E3C6F,
            playing_rest: 0x433263,
            playing_played: 0x7C5DB5,
            previewed: 0x624D8B,
            list_chip: 0x9073CA,
            list_row_playing: 0x3D2F57,
        },
        Color::Grey => TrackPalette {
            pad: 0x44484E,
            playing_rest: 0x3A3D44,
            playing_played: 0x6E7279,
            previewed: 0x575B62,
            list_chip: 0x82868E,
            list_row_playing: 0x35383E,
        },
    }
}

/// The 5 selectable track colours shown in the right-click Colour menu (`04` §2).
pub const SELECTABLE_COLORS: [(Color, &str); 5] = [
    (Color::Blue, "Blue"),
    (Color::Rose, "Rose"),
    (Color::Teal, "Teal"),
    (Color::Plum, "Purple"),
    (Color::Grey, "Grey"),
];

/// Returns RGB `(r, g, b)` for a momentary loudness value (after leveling) relative to
/// house level (`04` §2):
/// - `<= -12 LU` -> `#547ABA` (blue)
/// - `  -4 LU`   -> `#A0B2C4` (grey-blue)
/// - `>= +2 LU`  -> `#F4B662` (amber)
#[must_use]
pub fn loudness_rgb(rel_lu: f32) -> (u8, u8, u8) {
    const BLUE: (f32, f32, f32) = (0x54 as f32, 0x7A as f32, 0xBA as f32);
    const MID: (f32, f32, f32) = (0xA0 as f32, 0xB2 as f32, 0xC4 as f32);
    const AMBER: (f32, f32, f32) = (0xF4 as f32, 0xB6 as f32, 0x62 as f32);

    if rel_lu <= -12.0 {
        (BLUE.0 as u8, BLUE.1 as u8, BLUE.2 as u8)
    } else if rel_lu < -4.0 {
        let t = (rel_lu - (-12.0)) / 8.0;
        lerp_rgb(BLUE, MID, t)
    } else if rel_lu < 2.0 {
        let t = (rel_lu - (-4.0)) / 6.0;
        lerp_rgb(MID, AMBER, t)
    } else {
        (AMBER.0 as u8, AMBER.1 as u8, AMBER.2 as u8)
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

/// Converts a 0xRRGGBB hex literal to `Rgba` with `alpha` in `0.0..=1.0`.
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

/// Formats a LUFS number with a real minus sign (`−18`, `−18.4`).
#[must_use]
pub fn format_lufs_int(lufs: f64) -> String {
    if lufs < 0.0 {
        format!("−{:.0}", lufs.abs())
    } else {
        format!("{lufs:.0}")
    }
}
