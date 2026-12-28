//! High-contrast, full-height neon BGRA [`RenderImage`] generator for waveforms (`04` §5).
//!
//! Auto-normalizes visual height to the track's own peak so leveled tracks always
//! fill ~92% of the waveform height cleanly, while colouring each column by its
//! true leveled loudness relative to house level and enhancing visual contrast
//! between quiet passages and loud choruses/drops.

use std::collections::HashMap;
use std::sync::Arc;

use gpui_kit::RenderImage;
use image::{Frame, RgbaImage};
use loudnorm_live::types::TrackId;
use loudnorm_live::waveform::Waveform;
use smallvec::smallvec;

use crate::theme::loudness_rgb;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WaveformStyle {
    /// Big Now Playing waveform: peaks 50% translucent aura, RMS body 100% vivid neon.
    Main,
    /// Next row / List row waveform: peaks 45%, RMS 95%.
    Compact,
    /// Pad bottom silhouette: crisp white 22%.
    PadSilhouette,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct CacheKey {
    track_id: TrackId,
    style: WaveformStyle,
    width: u32,
    height: u32,
    gain_tenths: i32,
    bucket_count: usize,
}

/// Cache of pre-rendered BGRA [`RenderImage`] waveforms.
#[derive(Default)]
pub struct WaveformImageCache {
    images: HashMap<CacheKey, Arc<RenderImage>>,
}

impl WaveformImageCache {
    #[allow(clippy::too_many_arguments)]
    pub fn get_or_render(
        &mut self,
        track_id: &TrackId,
        waveform: &Waveform,
        style: WaveformStyle,
        width: u32,
        height: u32,
        gain_db: f64,
        house_level_lufs: f64,
    ) -> Arc<RenderImage> {
        let w = width.clamp(16, 4096);
        let h = height.clamp(8, 512);
        let gain_tenths = ((gain_db - house_level_lufs) * 10.0).round() as i32;
        let key = CacheKey {
            track_id: track_id.clone(),
            style,
            width: w,
            height: h,
            gain_tenths,
            bucket_count: waveform.buckets.len(),
        };
        if let Some(img) = self.images.get(&key) {
            return Arc::clone(img);
        }
        if self.images.len() > 256 {
            self.images.clear();
        }
        let img = Arc::new(render_waveform_image(
            waveform,
            style,
            w,
            h,
            gain_db as f32,
            house_level_lufs as f32,
        ));
        self.images.insert(key, Arc::clone(&img));
        img
    }

    pub fn clear(&mut self) {
        self.images.clear();
    }
}

/// Renders `waveform` into a BGRA [`RenderImage`] of size `width × height`.
#[must_use]
pub fn render_waveform_image(
    waveform: &Waveform,
    style: WaveformStyle,
    width: u32,
    height: u32,
    gain_db: f32,
    house_level_lufs: f32,
) -> RenderImage {
    let w = width.max(1) as usize;
    let h = height.max(1) as usize;
    let mut bgra = vec![0u8; w * h * 4];
    let n = waveform.buckets.len();
    if n == 0 {
        let img = RgbaImage::from_raw(width.max(1), height.max(1), bgra).expect("valid buffer");
        return RenderImage::new(smallvec![Frame::new(img)]);
    }

    // Auto-scale vertical envelope to the track's own peak so tracks leveled down by −12 dB
    // still fill ~94% of the waveform height cleanly instead of becoming a thin line.
    let track_max_peak = waveform
        .buckets
        .iter()
        .map(|b| f32::from(b.peak) / 255.0)
        .fold(0.0f32, f32::max)
        .max(0.05);
    let inv_peak = 0.94 / track_max_peak;

    // Also find track median/p75 RMS so we can accentuate dynamic contrast between quiet & loud parts.
    let (peak_alpha, rms_alpha) = match style {
        WaveformStyle::Main => (0.48f32, 1.00f32),
        WaveformStyle::Compact => (0.42f32, 0.95f32),
        WaveformStyle::PadSilhouette => (0.24f32, 0.24f32),
    };

    let mid_y = (h as f32) * 0.5;

    for x in 0..w {
        let start = (x * n) / w;
        let end = (((x + 1) * n) / w).max(start + 1).min(n);
        let count = (end - start) as f32;

        let mut col_peak = 0.0f32;
        let mut col_rms_sum = 0.0f32;
        let mut col_mom_sum = 0.0f32;
        let mut col_mom_cnt = 0.0f32;

        for b in &waveform.buckets[start..end] {
            let p = (f32::from(b.peak) / 255.0 * inv_peak).clamp(0.0, 0.96);
            let r = (f32::from(b.rms) / 255.0 * inv_peak).clamp(0.0, 0.96);
            if p > col_peak {
                col_peak = p;
            }
            col_rms_sum += r;
            let mom = b.momentary_lufs();
            if mom > -69.5 {
                col_mom_sum += mom + gain_db;
                col_mom_cnt += 1.0;
            }
        }

        let avg_rms = (col_rms_sum / count).clamp(0.0, 0.96);
        let col_lufs = if col_mom_cnt > 0.0 {
            col_mom_sum / col_mom_cnt
        } else {
            house_level_lufs - 18.0
        };
        let rel_lu = col_lufs - house_level_lufs;

        // Perceptual contrast curve: quiet sections look visibly narrower, loud drops fill the height!
        let dyn_boost = ((rel_lu + 12.0) / 14.0).clamp(0.28, 1.08);
        let vis_peak = (col_peak.powf(1.20) * (0.45 + 0.55 * dyn_boost)).clamp(0.0, 0.96);
        let vis_rms = (avg_rms.powf(1.30) * (0.40 + 0.65 * dyn_boost)).clamp(0.0, vis_peak);

        let (cr, cg, cb) = match style {
            WaveformStyle::PadSilhouette => (255u8, 255u8, 255u8),
            WaveformStyle::Main | WaveformStyle::Compact => loudness_rgb(rel_lu),
        };

        if matches!(style, WaveformStyle::PadSilhouette) {
            let bar_h = ((vis_peak * (h as f32)).round() as usize).clamp(1, h);
            let y0 = h - bar_h;
            let a = (peak_alpha * 255.0).round() as u8;
            for y in y0..h {
                let idx = (y * w + x) * 4;
                bgra[idx] = cb;
                bgra[idx + 1] = cg;
                bgra[idx + 2] = cr;
                bgra[idx + 3] = a;
            }
        } else {
            let half_peak = (vis_peak * mid_y).max(1.0);
            let half_rms = (vis_rms * mid_y).min(half_peak);

            let py0 = ((mid_y - half_peak).floor().max(0.0)) as usize;
            let py1 = ((mid_y + half_peak).ceil().min(h as f32)) as usize;
            let pa = (peak_alpha * 255.0).round() as u8;
            for y in py0..py1 {
                let idx = (y * w + x) * 4;
                bgra[idx] = cb;
                bgra[idx + 1] = cg;
                bgra[idx + 2] = cr;
                bgra[idx + 3] = pa;
            }

            let ry0 = ((mid_y - half_rms).floor().max(0.0)) as usize;
            let ry1 = ((mid_y + half_rms).ceil().min(h as f32)) as usize;
            let ra = (rms_alpha * 255.0).round() as u8;
            for y in ry0..ry1 {
                let idx = (y * w + x) * 4;
                bgra[idx] = cb;
                bgra[idx + 1] = cg;
                bgra[idx + 2] = cr;
                bgra[idx + 3] = ra;
            }
        }
    }

    let img = RgbaImage::from_raw(width.max(1), height.max(1), bgra).expect("valid BGRA buffer");
    RenderImage::new(smallvec![Frame::new(img)])
}
