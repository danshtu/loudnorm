//! Loudness-coloured BGRA [`RenderImage`] generator for waveforms (`04` §5).
//!
//! Draws each waveform once into a BGRA pixel buffer (peaks at 55%/45% opacity,
//! RMS body on top at 100%/90%), cached by `(track_id, style, width, height, gain_tenths)`.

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
    /// Big Now Playing waveform: peaks 55%, RMS 100%, loudness-coloured.
    Main,
    /// Next row / List row waveform: peaks 45%, RMS 90%, loudness-coloured.
    Compact,
    /// Pad bottom silhouette: white 20%.
    PadSilhouette,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct CacheKey {
    track_id: TrackId,
    style: WaveformStyle,
    width: u32,
    height: u32,
    /// Track gain + house-level offset quantized to 0.1 dB so redrawing happens
    /// automatically when house level changes (`04` §5).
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
        // Keep cache bounded so resizing doesn't grow unbounded.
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

    let (peak_alpha, rms_alpha) = match style {
        WaveformStyle::Main => (0.55f32, 1.00f32),
        WaveformStyle::Compact => (0.45f32, 0.90f32),
        WaveformStyle::PadSilhouette => (0.20f32, 0.20f32),
    };

    let linear_gain = 10.0_f32.powf(gain_db / 20.0);
    let mid_y = (h as f32) * 0.5;

    for x in 0..w {
        let start = (x * n) / w;
        let end = (((x + 1) * n) / w).max(start + 1).min(n);

        let mut max_peak = 0.0f32;
        let mut max_rms = 0.0f32;
        let mut max_mom = f32::NEG_INFINITY;
        for b in &waveform.buckets[start..end] {
            let p = (f32::from(b.peak) / 255.0 * linear_gain).clamp(0.0, 1.0);
            let r = (f32::from(b.rms) / 255.0 * linear_gain).clamp(0.0, 1.0);
            let m = b.momentary_lufs() + gain_db;
            if p > max_peak {
                max_peak = p;
            }
            if r > max_rms {
                max_rms = r;
            }
            if m > max_mom {
                max_mom = m;
            }
        }

        let (cr, cg, cb) = match style {
            WaveformStyle::PadSilhouette => (255u8, 255u8, 255u8),
            WaveformStyle::Main | WaveformStyle::Compact => {
                loudness_rgb(max_mom - house_level_lufs)
            }
        };

        if matches!(style, WaveformStyle::PadSilhouette) {
            // Bottom-aligned silhouette for pads (`02` §7, `04` §4).
            let bar_h = ((max_peak * (h as f32)).round() as usize).clamp(1, h);
            let y0 = h - bar_h;
            let a = (peak_alpha * 255.0).round() as u8;
            for y in y0..h {
                let idx = (y * w + x) * 4;
                // Premultiplied/straight BGRA for GPUI RenderImage:
                bgra[idx] = cb;
                bgra[idx + 1] = cg;
                bgra[idx + 2] = cr;
                bgra[idx + 3] = a;
            }
        } else {
            // Centered waveform: peak layer first, RMS body on top.
            let half_peak = (max_peak * mid_y).max(1.0);
            let half_rms = (max_rms * mid_y).min(half_peak);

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
