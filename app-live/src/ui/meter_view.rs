//! Realistic hardware-style neon LED stereo output meter with GPU Gaussian bloom,
//! recessed dark-glass bezel, IEC-style non-linear dB scale, floating peak-hold LEDs,
//! and white-hot diode cores (`paint_drop_shadows` + `paint_inset_shadows`).

use std::time::Instant;

use gpui_kit::*;
use loudnorm_live::player::meter::MeterReading;

use crate::theme::{bg_scope, border_subtle, tabular_nums, text_dim};

const PEAK_HOLD_SECS: f32 = 1.1;
const PEAK_FALL_DB_PER_SEC: f32 = 26.0;
const HOLD_FALL_DB_PER_SEC: f32 = 18.0;
const FLOOR_DB: f32 = -60.0;

/// Smoothed ballistics & peak-hold state for the stereo output meter.
#[derive(Debug, Clone)]
pub struct MeterBallistics {
    pub display_l_db: f32,
    pub display_r_db: f32,
    pub hold_l_db: f32,
    pub hold_r_db: f32,
    hold_l_until: Instant,
    hold_r_until: Instant,
    last_tick: Instant,
}

impl Default for MeterBallistics {
    fn default() -> Self {
        let now = Instant::now();
        Self {
            display_l_db: FLOOR_DB,
            display_r_db: FLOOR_DB,
            hold_l_db: FLOOR_DB,
            hold_r_db: FLOOR_DB,
            hold_l_until: now,
            hold_r_until: now,
            last_tick: now,
        }
    }
}

impl MeterBallistics {
    /// Updates smoothed bar levels and floating peak-hold latches from the latest audio reading.
    pub fn update(&mut self, reading: MeterReading) {
        let now = Instant::now();
        let dt = now
            .duration_since(self.last_tick)
            .as_secs_f32()
            .clamp(0.0, 0.1);
        self.last_tick = now;

        let target_l = sanitize_db(reading.peak_left_db);
        let target_r = sanitize_db(reading.peak_right_db);

        Self::step_channel(
            target_l,
            dt,
            now,
            &mut self.display_l_db,
            &mut self.hold_l_db,
            &mut self.hold_l_until,
        );
        Self::step_channel(
            target_r,
            dt,
            now,
            &mut self.display_r_db,
            &mut self.hold_r_db,
            &mut self.hold_r_until,
        );
    }

    fn step_channel(
        target_db: f32,
        dt: f32,
        now: Instant,
        display: &mut f32,
        hold: &mut f32,
        hold_until: &mut Instant,
    ) {
        // Instant attack, smooth PPM-style fall
        if target_db >= *display {
            *display = target_db;
        } else {
            *display = (*display - PEAK_FALL_DB_PER_SEC * dt)
                .max(target_db)
                .max(FLOOR_DB);
        }

        // Peak-hold latch
        if target_db >= *hold {
            *hold = target_db;
            *hold_until = now + std::time::Duration::from_secs_f32(PEAK_HOLD_SECS);
        } else if now >= *hold_until {
            *hold = (*hold - HOLD_FALL_DB_PER_SEC * dt)
                .max(*display)
                .max(FLOOR_DB);
        }
    }
}

fn sanitize_db(db: f32) -> f32 {
    if db.is_finite() {
        db.clamp(FLOOR_DB, 0.0)
    } else {
        FLOOR_DB
    }
}

/// Broadcast / IEC-style non-linear dB mapping (`0 dB` → `1.0`, `−60 dB` → `0.0`)
/// giving generous resolution in the top 24 dB where music lives.
fn db_to_norm(db: f32) -> f32 {
    if db <= FLOOR_DB || !db.is_finite() {
        return 0.0;
    }
    if db >= 0.0 {
        return 1.0;
    }
    // Control points: (dB, normalized height)
    const PTS: [(f32, f32); 8] = [
        (-60.0, 0.00),
        (-36.0, 0.12),
        (-24.0, 0.26),
        (-18.0, 0.42),
        (-12.0, 0.58),
        (-6.0, 0.76),
        (-3.0, 0.88),
        (0.0, 1.00),
    ];
    for w in PTS.windows(2) {
        let (db0, y0) = w[0];
        let (db1, y1) = w[1];
        if db <= db1 {
            let t = (db - db0) / (db1 - db0);
            return y0 + t * (y1 - y0);
        }
    }
    1.0
}

/// Returns `(r, g, b)` neon phosphor colour for a segment at normalized height `norm` (`0..1`).
fn segment_rgb(norm: f32) -> (f32, f32, f32) {
    const CYAN: (f32, f32, f32) = (0.00, 0.90, 1.00); // #00E5FF  (−60 .. −20 dB)
    const MINT: (f32, f32, f32) = (0.00, 0.96, 0.63); // #00F5A0  (−18 .. −10 dB)
    const GOLD: (f32, f32, f32) = (1.00, 0.72, 0.00); // #FFB800  ( −9 ..  −3 dB)
    const CORAL: (f32, f32, f32) = (1.00, 0.16, 0.37); // #FF2A5F  ( > −3 dB / ceiling)

    if norm < 0.36 {
        let t = (norm / 0.36).clamp(0.0, 1.0);
        lerp3(CYAN, MINT, t * 0.45)
    } else if norm < 0.64 {
        let t = ((norm - 0.36) / 0.28).clamp(0.0, 1.0);
        lerp3(MINT, GOLD, t)
    } else if norm < 0.86 {
        let t = ((norm - 0.64) / 0.22).clamp(0.0, 1.0);
        lerp3(GOLD, CORAL, t * 0.85)
    } else {
        CORAL
    }
}

fn lerp3(a: (f32, f32, f32), b: (f32, f32, f32), t: f32) -> (f32, f32, f32) {
    (
        a.0 + (b.0 - a.0) * t,
        a.1 + (b.1 - a.1) * t,
        a.2 + (b.2 - a.2) * t,
    )
}

fn rgba_hsla((r, g, b): (f32, f32, f32), a: f32) -> Hsla {
    Rgba { r, g, b, a }.into()
}

/// Renders the glowing segmented stereo output meter + dB scale + short-term LUFS readout.
pub fn render_glow_meter(
    ballistics: &MeterBallistics,
    short_term_lufs: f32,
    height: f32,
) -> impl IntoElement {
    let l_norm = db_to_norm(ballistics.display_l_db);
    let r_norm = db_to_norm(ballistics.display_r_db);
    let hl_norm = db_to_norm(ballistics.hold_l_db);
    let hr_norm = db_to_norm(ballistics.hold_r_db);

    let lufs_str = if !short_term_lufs.is_finite() {
        "−∞".to_owned()
    } else if short_term_lufs <= -0.05 {
        format!("−{:.1}", short_term_lufs.abs())
    } else {
        format!("{short_term_lufs:+.1}")
    };
    let lufs_color: Hsla = if !short_term_lufs.is_finite() {
        text_dim()
    } else if short_term_lufs > -10.0 {
        rgb(0xFF3D71).into()
    } else if short_term_lufs > -16.0 {
        rgb(0xFFB800).into()
    } else {
        rgb(0x00E5FF).into()
    };

    let footer_h = 20.0;
    let meter_h = (height - footer_h - 4.0).max(56.0);

    // Subtle dB tick marks aligned to the exact IEC curve (`04` §3 tabular numerals)
    let ticks: &[(&str, f32)] = &[
        ("0", 0.0),
        ("−6", -6.0),
        ("−12", -12.0),
        ("−18", -18.0),
        ("−30", -30.0),
    ];

    let mut scale_col = div().relative().w(px(22.)).h(px(meter_h));
    for &(label, db) in ticks {
        let y_from_top = (1.0 - db_to_norm(db)) * (meter_h - 10.0);
        scale_col = scale_col.child(
            div()
                .absolute()
                .right(px(2.))
                .top(px(y_from_top.max(0.0)))
                .font_features(tabular_nums())
                .text_size(px(9.))
                .text_color(rgba(0x949BB099))
                .child(label),
        );
    }

    // Fixed dark anodized-metal / smoked-glass twin LED chamber (bezel never flashes colour;
    // instead, each lit LED zone radiates its own localized colour bloom through the glass).
    let led_chamber = div()
        .w(px(36.))
        .h(px(meter_h))
        .rounded(px(7.))
        .bg(rgb(0x050609))
        .border_1()
        .border_color(rgba(0xFFFFFF1A))
        .child(
            canvas(
                |_, _, _| {},
                move |bounds, (), window, _| {
                    // 1. Recessed machined glass inset shadow (stays constant like real hardware)
                    window.paint_inset_shadows(
                        bounds,
                        Corners::all(px(6.)),
                        &[
                            BoxShadow {
                                color: rgba(0x000000D8).into(),
                                offset: point(px(0.), px(2.)),
                                blur_radius: px(7.),
                                spread_radius: px(1.),
                                inset: true,
                            },
                            BoxShadow {
                                color: rgba(0x00000080).into(),
                                offset: point(px(0.), px(-1.)),
                                blur_radius: px(3.),
                                spread_radius: px(0.),
                                inset: true,
                            },
                        ],
                    );

                    let pad_x = 4.5f32;
                    let pad_y = 4.0f32;
                    let gap_lr = 4.0f32;
                    let inner_w = (f32::from(bounds.size.width) - pad_x * 2.0 - gap_lr).max(6.0);
                    let col_w = inner_w * 0.5;
                    let inner_h = (f32::from(bounds.size.height) - pad_y * 2.0).max(24.0);

                    // Pick crisp integer segment count (~5 px pitch: ~3.2 px LED + ~1.8 px gap)
                    let seg_count = ((inner_h / 5.0).round() as usize).clamp(14, 36);
                    let pitch = inner_h / (seg_count as f32);
                    let seg_h = (pitch - 1.6).max(2.0);

                    let channels = [
                        (f32::from(bounds.origin.x) + pad_x, l_norm, hl_norm),
                        (
                            f32::from(bounds.origin.x) + pad_x + col_w + gap_lr,
                            r_norm,
                            hr_norm,
                        ),
                    ];
                    let bottom_y = f32::from(bounds.origin.y) + pad_y + inner_h;

                    // 2. Spatially-local zoned Gaussian bloom: each phosphor band emits only its
                    //    own colour where those LEDs physically sit (cyan stays cyan at the base,
                    //    gold only glows in the upper band, coral only blooms at the red ceiling).
                    const ZONES: [(f32, f32, f32); 4] = [
                        (0.00, 0.36, 0.18), // cyan base
                        (0.36, 0.64, 0.50), // mint mid
                        (0.64, 0.86, 0.76), // gold upper
                        (0.86, 1.00, 0.94), // coral peak
                    ];

                    for &(col_x, level, hold) in &channels {
                        if level > 0.02 {
                            for &(z_lo, z_hi, sample_norm) in &ZONES {
                                if level <= z_lo {
                                    break;
                                }
                                let z_top = level.min(z_hi);
                                let z_h = ((z_top - z_lo) * inner_h).max(seg_h * 0.8);
                                let z_y = bottom_y - z_top * inner_h;
                                let z_bounds = Bounds::new(
                                    point(px(col_x), px(z_y)),
                                    size(px(col_w), px(z_h)),
                                );
                                let z_rgb = segment_rgb(sample_norm);
                                let z_intensity = 0.22 + 0.18 * sample_norm;
                                window.paint_drop_shadows(
                                    z_bounds,
                                    Corners::all(px(2.)),
                                    &[
                                        // Soft localized diffusion inside the smoked glass
                                        BoxShadow {
                                            color: rgba_hsla(z_rgb, z_intensity * 0.50),
                                            offset: point(px(0.), px(0.)),
                                            blur_radius: px(10.),
                                            spread_radius: px(0.5),
                                            inset: false,
                                        },
                                        // Tight phosphor halo hugging the LED column
                                        BoxShadow {
                                            color: rgba_hsla(z_rgb, z_intensity * 0.85),
                                            offset: point(px(0.), px(0.)),
                                            blur_radius: px(4.),
                                            spread_radius: px(0.),
                                            inset: false,
                                        },
                                    ],
                                );
                            }
                        }

                        // 3. Draw every micro-LED segment (unlit dark-tinted phosphor vs lit diode)
                        let lit_segs = (level * (seg_count as f32)).round() as usize;
                        let hold_idx = if hold > 0.02 {
                            Some(
                                ((hold * (seg_count as f32)).ceil() as usize)
                                    .saturating_sub(1)
                                    .min(seg_count - 1),
                            )
                        } else {
                            None
                        };

                        for s in 0..seg_count {
                            let seg_norm = (s as f32 + 0.5) / (seg_count as f32);
                            let col = segment_rgb(seg_norm);
                            let y = bottom_y - ((s + 1) as f32) * pitch + (pitch - seg_h) * 0.5;
                            let seg_rect =
                                Bounds::new(point(px(col_x), px(y)), size(px(col_w), px(seg_h)));
                            let radius = Corners::all(px(1.2));

                            let is_lit = s < lit_segs;
                            let is_hold = hold_idx == Some(s);

                            if is_hold {
                                // Floating peak-hold LED with localized bloom + white-hot core
                                window.paint_drop_shadows(
                                    seg_rect,
                                    radius,
                                    &[BoxShadow {
                                        color: rgba_hsla(col, 0.78),
                                        offset: point(px(0.), px(0.)),
                                        blur_radius: px(6.),
                                        spread_radius: px(0.5),
                                        inset: false,
                                    }],
                                );
                                window.paint_quad(PaintQuad {
                                    bounds: seg_rect,
                                    corner_radii: radius,
                                    background: rgba_hsla(col, 1.0).into(),
                                    border_widths: Edges::default(),
                                    border_color: Hsla::transparent_black(),
                                    border_style: BorderStyle::Solid,
                                });
                                let core = Bounds::new(
                                    point(px(col_x + 1.5), px(y + seg_h * 0.25)),
                                    size(px((col_w - 3.0).max(1.0)), px((seg_h * 0.5).max(1.0))),
                                );
                                window.paint_quad(fill(core, rgba(0xFFFFFFCC)));
                            } else if is_lit {
                                // Subtle local halo on the active crest segment(s)
                                let near_crest = lit_segs > 0 && s + 2 >= lit_segs;
                                if near_crest || seg_norm > 0.72 {
                                    window.paint_drop_shadows(
                                        seg_rect,
                                        radius,
                                        &[BoxShadow {
                                            color: rgba_hsla(col, 0.45),
                                            offset: point(px(0.), px(0.)),
                                            blur_radius: px(3.5),
                                            spread_radius: px(0.),
                                            inset: false,
                                        }],
                                    );
                                }
                                window.paint_quad(PaintQuad {
                                    bounds: seg_rect,
                                    corner_radii: radius,
                                    background: rgba_hsla(col, 0.94).into(),
                                    border_widths: Edges::default(),
                                    border_color: Hsla::transparent_black(),
                                    border_style: BorderStyle::Solid,
                                });
                                // Subtle specular diode core highlight along each lit LED
                                let core = Bounds::new(
                                    point(px(col_x + 1.5), px(y + seg_h * 0.28)),
                                    size(px((col_w - 3.0).max(1.0)), px((seg_h * 0.40).max(1.0))),
                                );
                                window.paint_quad(fill(core, rgba(0xFFFFFF38)));
                            } else {
                                // Unlit smoked-glass phosphor cavity
                                window.paint_quad(PaintQuad {
                                    bounds: seg_rect,
                                    corner_radii: radius,
                                    background: rgba_hsla(col, 0.07).into(),
                                    border_widths: Edges::default(),
                                    border_color: Hsla::transparent_black(),
                                    border_style: BorderStyle::Solid,
                                });
                            }
                        }
                    }

                    // 4. Subtle smoked-glass surface reflection along the left inside edge
                    let glass_sheen = Bounds::new(
                        point(bounds.origin.x + px(2.), bounds.origin.y + px(3.)),
                        size(px(1.5), (bounds.size.height - px(6.)).max(px(0.))),
                    );
                    window.paint_quad(fill(glass_sheen, rgba(0xFFFFFF0D)));
                },
            )
            .size_full(),
        );

    div()
        .w(px(66.))
        .h(px(height))
        .flex_shrink_0()
        .flex()
        .flex_col()
        .items_end()
        .justify_between()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(3.))
                .child(scale_col)
                .child(led_chamber),
        )
        .child(
            div()
                .w(px(66.))
                .h(px(footer_h))
                .rounded(px(5.))
                .bg(bg_scope())
                .border_1()
                .border_color(border_subtle())
                .px(px(4.))
                .flex()
                .items_center()
                .justify_center()
                .gap(px(3.))
                .child(
                    div()
                        .font_features(tabular_nums())
                        .text_size(px(10.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(lufs_color)
                        .child(lufs_str),
                )
                .child(
                    div()
                        .text_size(px(7.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(text_dim())
                        .child("LUFS"),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn iec_curve_is_monotonic_with_top_end_resolution() {
        let low = db_to_norm(-60.0);
        let mid = db_to_norm(-18.0);
        let hot = db_to_norm(-6.0);
        let top = db_to_norm(0.0);
        assert_eq!(low, 0.0);
        assert_eq!(top, 1.0);
        assert!(mid > 0.35 && mid < 0.50);
        assert!(hot > 0.70 && hot < 0.85);
        assert!(low < mid && mid < hot && hot < top);
        assert_eq!(db_to_norm(f32::NEG_INFINITY), 0.0);
        assert_eq!(db_to_norm(f32::NAN), 0.0);
    }

    #[::core::prelude::v1::test]
    fn ballistics_attack_instantly_and_hold_peak() {
        let mut b = MeterBallistics::default();
        b.update(MeterReading {
            peak_left_db: -6.0,
            peak_right_db: -12.0,
            short_term_lufs: -14.0,
        });
        assert_eq!(b.display_l_db, -6.0);
        assert_eq!(b.display_r_db, -12.0);
        assert_eq!(b.hold_l_db, -6.0);
        assert_eq!(b.hold_r_db, -12.0);

        // Drop signal immediately: hold stays latched at peak while bar falls or holds
        b.update(MeterReading {
            peak_left_db: -60.0,
            peak_right_db: -60.0,
            short_term_lufs: f32::NEG_INFINITY,
        });
        assert_eq!(b.hold_l_db, -6.0);
        assert_eq!(b.hold_r_db, -12.0);
    }
}
