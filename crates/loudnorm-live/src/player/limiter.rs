//! 2 ms look-ahead stereo peak limiter (`03` §3.3).
//!
//! Catches overshoots when two voices overlap during a crossfade, while doing
//! **nothing** (gain identically `1.0`, transparent pass-through after the fixed
//! 2 ms look-ahead delay) whenever the input stays at or below the ceiling.
//! Zero allocations in [`LookAheadLimiter::process_frame`].

/// Default true-peak ceiling (−1.0 dBTP, `05` §5).
pub const DEFAULT_CEILING_DB: f32 = -1.0;

/// Fixed-delay 2 ms look-ahead stereo limiter.
pub struct LookAheadLimiter {
    ceiling: f32,
    delay_frames: usize,
    /// Interleaved stereo look-ahead delay ring buffer (`delay_frames * 2`).
    delay_buf: Vec<f32>,
    /// Per-slot peak magnitude (`delay_frames`) for sliding-window max over the look-ahead.
    peak_buf: Vec<f32>,
    write_pos: usize,
    gain: f32,
    release_coeff: f32,
}

impl LookAheadLimiter {
    /// Creates a new limiter with a 2 ms look-ahead at `sample_rate` and ceiling `ceiling_db`.
    #[must_use]
    pub fn new(sample_rate: u32, ceiling_db: f32) -> Self {
        let delay_frames = ((f64::from(sample_rate) * 0.002).round() as usize).max(1);
        let ceiling = 10.0f32.powf(ceiling_db / 20.0);
        // 50 ms release time constant.
        let release_frames = (f64::from(sample_rate) * 0.050).max(1.0);
        let release_coeff = (-1.0 / release_frames).exp() as f32;
        Self {
            ceiling,
            delay_frames,
            delay_buf: vec![0.0; delay_frames * 2],
            peak_buf: vec![0.0; delay_frames],
            write_pos: 0,
            gain: 1.0,
            release_coeff,
        }
    }

    /// Look-ahead delay in frames (2 ms).
    #[must_use]
    pub fn delay_frames(&self) -> usize {
        self.delay_frames
    }

    /// Current linear gain applied (`1.0` when idle / transparent).
    #[must_use]
    pub fn current_gain(&self) -> f32 {
        self.gain
    }

    /// Linear ceiling amplitude.
    #[must_use]
    pub fn ceiling(&self) -> f32 {
        self.ceiling
    }

    /// Processes one stereo frame with zero allocations.
    #[inline]
    pub fn process_frame(&mut self, in_l: f32, in_r: f32) -> (f32, f32) {
        let idx = self.write_pos;
        let out_l = self.delay_buf[idx * 2];
        let out_r = self.delay_buf[idx * 2 + 1];

        self.delay_buf[idx * 2] = in_l;
        self.delay_buf[idx * 2 + 1] = in_r;
        self.peak_buf[idx] = in_l.abs().max(in_r.abs());

        self.write_pos += 1;
        if self.write_pos >= self.delay_frames {
            self.write_pos = 0;
        }

        // Sliding window maximum across the 2 ms look-ahead buffer (~96 frames at 48 kHz).
        let mut window_peak = 0.0f32;
        for &p in &self.peak_buf {
            if p > window_peak {
                window_peak = p;
            }
        }

        let target_gain = if window_peak > self.ceiling {
            self.ceiling / window_peak
        } else {
            1.0
        };

        if target_gain < self.gain {
            // Smooth linear attack over look-ahead so gain reaches target before the peak exits,
            // and never exceeds the ceiling on the current sample.
            let step = (self.gain - target_gain) / (self.delay_frames as f32);
            self.gain = (self.gain - step).max(target_gain);
        } else if self.gain < 1.0 {
            self.gain = target_gain - self.release_coeff * (target_gain - self.gain);
            if (1.0 - self.gain) < 1e-6 && target_gain >= 1.0 {
                self.gain = 1.0;
            }
        }

        // Final hard-safety clamp on the delayed sample's required gain so an abrupt step
        // at sample 0 can never slip over ceiling.
        let cur_peak = out_l.abs().max(out_r.abs());
        if cur_peak * self.gain > self.ceiling && cur_peak > 0.0 {
            self.gain = self.ceiling / cur_peak;
        }

        (out_l * self.gain, out_r * self.gain)
    }

    /// Resets delay line and gain to unity without reallocating.
    pub fn reset(&mut self) {
        self.delay_buf.fill(0.0);
        self.peak_buf.fill(0.0);
        self.write_pos = 0;
        self.gain = 1.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transparent_outside_overlaps() {
        let mut lim = LookAheadLimiter::new(48_000, -1.0);
        let delay = lim.delay_frames();
        assert_eq!(delay, 96);
        let amp = 0.8; // below −1.0 dBTP (~0.891)
        let mut input = Vec::new();
        let mut output = Vec::new();
        for i in 0..2000 {
            let s = (2.0 * std::f32::consts::PI * 440.0 * (i as f32) / 48_000.0).sin() * amp;
            input.push(s);
            let (ol, or) = lim.process_frame(s, -s);
            assert_eq!(lim.current_gain(), 1.0);
            output.push((ol, or));
        }
        // After the fixed 2 ms look-ahead delay, output is bit-identical to input.
        for i in delay..2000 {
            assert_eq!(output[i].0, input[i - delay]);
            assert_eq!(output[i].1, -input[i - delay]);
        }
    }

    #[test]
    fn catches_overlap_peaks_under_ceiling() {
        let mut lim = LookAheadLimiter::new(48_000, -1.0);
        let ceiling = lim.ceiling();
        let mut max_out = 0.0f32;
        for i in 0..4800 {
            // Two overlapping 0.8-amp waves summing up to 1.6 (+4 dBFS).
            let a = (2.0 * std::f32::consts::PI * 440.0 * (i as f32) / 48_000.0).sin() * 0.8;
            let b = (2.0 * std::f32::consts::PI * 443.0 * (i as f32) / 48_000.0).sin() * 0.8;
            let (ol, or) = lim.process_frame(a + b, a + b);
            max_out = max_out.max(ol.abs()).max(or.abs());
        }
        assert!(
            max_out <= ceiling + 1e-6,
            "peak {max_out} exceeded ceiling {ceiling}"
        );
        assert!(lim.current_gain() < 1.0);
    }
}
