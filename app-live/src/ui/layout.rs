//! Responsive layout metrics computed from `window.viewport_size()` and
//! `window.is_fullscreen()` so the window scales cleanly from 960×640 up to
//! fullscreen / 5K displays with zero cut-offs and zero dead space.

use gpui_kit::{Pixels, Point, Size, px};
use loudnorm_live::session::GRID_COLUMNS;

/// Computed logical-pixel dimensions and breakpoints for the current frame.
#[derive(Debug, Clone, Copy)]
pub struct LayoutMetrics {
    pub viewport_w: f32,
    pub viewport_h: f32,
    pub scale: f32,
    pub is_fullscreen: bool,

    pub side_pad: f32,
    pub list_side_pad: f32,
    pub pad_gap: f32,

    pub toolbar_h: f32,
    pub np_header_mt: f32,
    pub np_header_h: f32,
    pub np_title_size: f32,
    pub np_rem_size: f32,
    pub np_wf_mt: f32,
    pub np_wf_h: f32,
    pub np_wf_mb: f32,
    pub show_transport_shortcuts: bool,

    pub next_row_h: f32,
    pub next_wf_h: f32,
    pub next_info_w: f32,
    pub show_next_shortcuts: bool,

    pub set_header_h: f32,
    pub pad_rows: usize,
    pub pad_h: f32,
    pub pad_sil_h: f32,
    pub list_row_h: f32,

    pub popover_toolbar_top: f32,
    pub popover_set_menu_top: f32,
    pub settings_max_h: f32,
    pub rename_left: f32,
    pub rename_top: f32,
}

impl LayoutMetrics {
    #[must_use]
    pub fn compute(
        viewport: Size<Pixels>,
        scale_factor: f32,
        is_fullscreen: bool,
        track_count: usize,
        has_banner: bool,
    ) -> Self {
        let w = f32::from(viewport.width).max(640.0);
        let h = f32::from(viewport.height).max(480.0);
        let scale = scale_factor.clamp(1.0, 3.0);

        let compact_h = h < 680.0;
        let narrow_w = w < 1080.0;

        let side_pad = if narrow_w { 16.0 } else { 24.0 };
        let list_side_pad = if narrow_w { 10.0 } else { 14.0 };
        let pad_gap = if narrow_w { 8.0 } else { 12.0 };

        let toolbar_h = if compact_h { 42.0 } else { 48.0 };
        let np_header_mt = if compact_h { 4.0 } else { 10.0 };
        let np_header_h = if compact_h { 40.0 } else { 48.0 };
        let np_title_size = if compact_h { 18.0 } else { 21.0 };
        let np_rem_size = if compact_h { 24.0 } else { 30.0 };
        let np_wf_mt = if compact_h { 6.0 } else { 12.0 };
        let np_wf_mb = if compact_h { 6.0 } else { 10.0 };

        // Smoothly scale main waveform from 88 px (short windows) through 132 px (800 px ref)
        // up to 200 px (tall / fullscreen displays).
        let np_wf_h = ((h - 600.0) * 0.20 + 92.0).clamp(88.0, 200.0);

        let next_row_h: f32 = if compact_h {
            54.0
        } else if h > 980.0 {
            74.0
        } else {
            68.0
        };
        let next_wf_h = (next_row_h - 24.0).clamp(32.0, 48.0);

        // Spec `04` §1: Next info column 324 px wide on wide windows, down to 220 px when narrow.
        let next_t = ((w - 1040.0) / (1320.0 - 1040.0)).clamp(0.0, 1.0);
        let next_info_w = 220.0 + next_t * (324.0 - 220.0);

        let show_transport_shortcuts = w >= 1040.0;
        let show_next_shortcuts = w >= 1060.0;

        let banner_h = if has_banner { 36.0 } else { 0.0 };
        let set_header_h = if compact_h { 44.0 } else { 56.0 };

        let top_half_h =
            toolbar_h + np_header_mt + np_header_h + np_wf_mt + np_wf_h + np_wf_mb + next_row_h;

        let bottom_pad = side_pad;
        let grid_avail_h = (h - top_half_h - banner_h - set_header_h - bottom_pad).max(160.0);

        // Show all 4 keyboard rows (24 slots: 1–6, Q–Y, A–H, Z–N) whenever the window can fit
        // 4 rows cleanly; in short windows show the exact number of rows that fit without clipping
        // (and scroll cleanly if more tracks exist).
        let min_pad_h = 88.0;
        let max_pad_h = 180.0;
        let fitting_rows = ((grid_avail_h + pad_gap) / (min_pad_h + pad_gap)).floor() as usize;
        let min_visible_rows = if h >= 720.0 {
            4
        } else {
            fitting_rows.clamp(2, 4)
        };
        let track_rows = track_count.div_ceil(GRID_COLUMNS);
        let pad_rows = track_rows.max(min_visible_rows);

        // Fit up to 4 visible keyboard rows cleanly into `grid_avail_h` with zero dead space.
        let fit_rows = pad_rows.clamp(2, 4);
        let ideal_pad_h = (grid_avail_h - pad_gap * ((fit_rows - 1) as f32)) / (fit_rows as f32);
        let pad_h = ideal_pad_h.clamp(min_pad_h, max_pad_h);
        let pad_sil_h = (pad_h * 0.30).clamp(26.0, 48.0);

        let list_row_h = if compact_h {
            34.0
        } else if h > 980.0 {
            42.0
        } else {
            38.0
        };

        let popover_toolbar_top = toolbar_h - 2.0;
        let popover_set_menu_top =
            (top_half_h + banner_h + set_header_h - 4.0).min((h - 320.0).max(toolbar_h));
        let settings_max_h = (h - toolbar_h - 24.0).clamp(240.0, 640.0);
        let rename_left = ((w - 420.0) * 0.5).max(16.0);
        let rename_top = ((h - 160.0) * 0.32).max(toolbar_h + 16.0);

        Self {
            viewport_w: w,
            viewport_h: h,
            scale,
            is_fullscreen,
            side_pad,
            list_side_pad,
            pad_gap,
            toolbar_h,
            np_header_mt,
            np_header_h,
            np_title_size,
            np_rem_size,
            np_wf_mt,
            np_wf_h,
            np_wf_mb,
            show_transport_shortcuts,
            next_row_h,
            next_wf_h,
            next_info_w,
            show_next_shortcuts,
            set_header_h,
            pad_rows,
            pad_h,
            pad_sil_h,
            list_row_h,
            popover_toolbar_top,
            popover_set_menu_top,
            settings_max_h,
            rename_left,
            rename_top,
        }
    }

    /// Quantized physical pixel dimensions for the main Now Playing waveform `RenderImage`.
    #[must_use]
    pub fn main_wf_img_size(&self) -> (u32, u32) {
        let logical_w = (self.viewport_w - self.side_pad * 2.0 - 70.0).max(200.0);
        (
            quantize_px(logical_w * self.scale, 64).clamp(256, 4096),
            quantize_px(self.np_wf_h * self.scale, 16).clamp(64, 512),
        )
    }

    /// Quantized physical pixel dimensions for the Next row waveform `RenderImage`.
    #[must_use]
    pub fn next_wf_img_size(&self) -> (u32, u32) {
        let logical_w =
            (self.viewport_w - self.side_pad * 2.0 - self.next_info_w - 300.0).max(160.0);
        (
            quantize_px(logical_w * self.scale, 64).clamp(160, 2048),
            quantize_px(self.next_wf_h * self.scale, 16).clamp(32, 256),
        )
    }

    /// Quantized physical pixel dimensions for a pad's bottom waveform silhouette.
    #[must_use]
    pub fn pad_sil_img_size(&self) -> (u32, u32) {
        let pad_w = ((self.viewport_w - self.side_pad * 2.0 - self.pad_gap * 5.0) / 6.0).max(90.0);
        (
            quantize_px(pad_w * self.scale, 32).clamp(96, 640),
            quantize_px(self.pad_sil_h * self.scale, 8).clamp(24, 128),
        )
    }

    /// Clamps a right-click context menu position so it never overflows the window edges.
    #[must_use]
    pub fn clamp_song_menu(&self, pos: Point<Pixels>) -> (Pixels, Pixels) {
        let menu_w = 244.0;
        let menu_h = 295.0;
        let x = f32::from(pos.x).clamp(8.0, (self.viewport_w - menu_w - 8.0).max(8.0));
        let y = f32::from(pos.y).clamp(
            self.toolbar_h,
            (self.viewport_h - menu_h - 8.0).max(self.toolbar_h),
        );
        (px(x), px(y))
    }
}

fn quantize_px(v: f32, step: u32) -> u32 {
    let raw = v.round().max(step as f32) as u32;
    raw.div_ceil(step) * step
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fits_three_rows_cleanly_at_short_height_and_four_rows_at_reference_and_fullscreen() {
        // Short 1100x600 window: fits 3 rows cleanly with zero mid-pad clipping
        let short = LayoutMetrics::compute(size_px(1100.0, 600.0), 2.0, false, 3, false);
        assert!(short.pad_rows >= 2 && short.pad_rows <= 3);
        assert!(short.pad_h >= 88.0);
        assert!(short.np_wf_h >= 88.0 && short.np_wf_h <= 100.0);

        // Reference 1280x800 window: fits all 4 keyboard rows (24 slots) cleanly
        let ref_m = LayoutMetrics::compute(size_px(1280.0, 800.0), 2.0, false, 3, false);
        assert_eq!(ref_m.pad_rows, 4);
        assert!((ref_m.np_wf_h - 132.0).abs() < 1.0);
        assert!(ref_m.pad_h >= 88.0);

        // Fullscreen MacBook Pro 1728x1117: fills tall space with larger waveform and tall pads
        let full = LayoutMetrics::compute(size_px(1728.0, 1117.0), 2.0, true, 3, false);
        assert_eq!(full.pad_rows, 4);
        assert!(full.np_wf_h >= 190.0 && full.np_wf_h <= 200.0);
        assert!(full.pad_h >= 140.0 && full.pad_h <= 180.0);
    }

    fn size_px(w: f32, h: f32) -> Size<Pixels> {
        Size {
            width: px(w),
            height: px(h),
        }
    }
}
