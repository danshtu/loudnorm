//! Zero-allocation real-time output meter (`03` §3.3).
//!
//! Computes post-limiter per-channel peak and EBU R128 3-second short-term
//! loudness (K-weighted, 100 ms hops over 30 blocks) inside the audio callback
//! and publishes readings to lock-free atomics for the UI thread.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

/// Snapshot of the output meter read by the UI thread each frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MeterReading {
    /// Post-limiter left channel peak in dBFS (`−inf` when silent).
    pub peak_left_db: f32,
    /// Post-limiter right channel peak in dBFS (`−inf` when silent).
    pub peak_right_db: f32,
    /// Post-limiter EBU R128 short-term loudness (3 s window) in LUFS (`−inf` when silent).
    pub short_term_lufs: f32,
}

/// Atomic storage shared between the audio callback and the UI thread.
pub struct MeterAtomics {
    peak_l: AtomicU32,
    peak_r: AtomicU32,
    short_term: AtomicU32,
}

impl MeterAtomics {
    #[must_use]
    pub fn new() -> Self {
        let neg_inf = f32::NEG_INFINITY.to_bits();
        Self {
            peak_l: AtomicU32::new(neg_inf),
            peak_r: AtomicU32::new(neg_inf),
            short_term: AtomicU32::new(neg_inf),
        }
    }

    #[inline]
    pub fn store(&self, peak_l_db: f32, peak_r_db: f32, short_term_lufs: f32) {
        self.peak_l.store(peak_l_db.to_bits(), Ordering::Relaxed);
        self.peak_r.store(peak_r_db.to_bits(), Ordering::Relaxed);
        self.short_term
            .store(short_term_lufs.to_bits(), Ordering::Relaxed);
    }

    #[must_use]
    pub fn load(&self) -> MeterReading {
        MeterReading {
            peak_left_db: f32::from_bits(self.peak_l.load(Ordering::Relaxed)),
            peak_right_db: f32::from_bits(self.peak_r.load(Ordering::Relaxed)),
            short_term_lufs: f32::from_bits(self.short_term.load(Ordering::Relaxed)),
        }
    }
}

impl Default for MeterAtomics {
    fn default() -> Self {
        Self::new()
    }
}

/// Second-order Direct Form II transposed biquad filter (zero alloc).
#[derive(Clone, Copy)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    #[inline]
    fn process(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }

    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
}

/// ITU-R BS.1770-4 K-weighting stage 1 (high-shelf) and stage 2 (high-pass)
/// coefficients computed for any sample rate via bilinear transform.
fn k_weighting_filters(sample_rate: u32) -> (Biquad, Biquad) {
    let fs = f64::from(sample_rate);
    // Stage 1: pre-filter high-shelf (+3.999843853973347 dB, f0=1681.974450955533 Hz, Q=0.7071752369554196)
    let db = 3.999_843_853_973_347_f64;
    let f0 = 1_681.974_450_955_533_f64;
    let q1 = 0.707_175_236_955_419_6_f64;
    let k1 = (std::f64::consts::PI * f0 / fs).tan();
    let vh = 10.0_f64.powf(db / 20.0);
    let vb = vh.powf(0.499_666_774_154_541_6);
    let a0_1 = 1.0 + k1 / q1 + k1 * k1;
    let shelf = Biquad {
        b0: (vh + vb * k1 / q1 + k1 * k1) / a0_1,
        b1: 2.0 * (k1 * k1 - vh) / a0_1,
        b2: (vh - vb * k1 / q1 + k1 * k1) / a0_1,
        a1: 2.0 * (k1 * k1 - 1.0) / a0_1,
        a2: (1.0 - k1 / q1 + k1 * k1) / a0_1,
        z1: 0.0,
        z2: 0.0,
    };

    // Stage 2: RLB high-pass (f0=38.13547087602444 Hz, Q=0.5003270373238773)
    let f2 = 38.135_470_876_024_44_f64;
    let q2 = 0.500_327_037_323_877_3_f64;
    let k2 = (std::f64::consts::PI * f2 / fs).tan();
    let a0_2 = 1.0 + k2 / q2 + k2 * k2;
    let hp = Biquad {
        b0: 1.0 / a0_2,
        b1: -2.0 / a0_2,
        b2: 1.0 / a0_2,
        a1: 2.0 * (k2 * k2 - 1.0) / a0_2,
        a2: (1.0 - k2 / q2 + k2 * k2) / a0_2,
        z1: 0.0,
        z2: 0.0,
    };

    (shelf, hp)
}

const SHORT_TERM_HOPS: usize = 30; // 30 × 100 ms = 3.0 s

/// Zero-alloc real-time output meter living inside the audio callback.
pub struct OutputMeter {
    atomics: Arc<MeterAtomics>,
    peak_l: f32,
    peak_r: f32,
    peak_decay: f32,
    // K-weighting biquads per channel (L, R).
    shelf_l: Biquad,
    hp_l: Biquad,
    shelf_r: Biquad,
    hp_r: Biquad,
    // 100 ms hop accumulator + 30-hop (3.0 s) fixed ring buffer.
    hop_frames: usize,
    hop_count: usize,
    hop_energy: f64,
    ring: [f64; SHORT_TERM_HOPS],
    ring_pos: usize,
    ring_filled: usize,
    short_term_lufs: f32,
}

impl OutputMeter {
    #[must_use]
    pub fn new(sample_rate: u32, atomics: Arc<MeterAtomics>) -> Self {
        let (shelf, hp) = k_weighting_filters(sample_rate);
        let hop_frames = ((f64::from(sample_rate) * 0.1).round() as usize).max(1);
        // Peak meter decay (~20 dB/s).
        let peak_decay = (10.0_f64.powf(-20.0 / 20.0 / f64::from(sample_rate))) as f32;
        Self {
            atomics,
            peak_l: 0.0,
            peak_r: 0.0,
            peak_decay,
            shelf_l: shelf,
            hp_l: hp,
            shelf_r: shelf,
            hp_r: hp,
            hop_frames,
            hop_count: 0,
            hop_energy: 0.0,
            ring: [0.0; SHORT_TERM_HOPS],
            ring_pos: 0,
            ring_filled: 0,
            short_term_lufs: f32::NEG_INFINITY,
        }
    }

    /// Processes one post-limiter stereo frame with zero allocations.
    #[inline]
    pub fn process_frame(&mut self, l: f32, r: f32) {
        let al = l.abs();
        let ar = r.abs();
        self.peak_l = if al >= self.peak_l {
            al
        } else {
            self.peak_l * self.peak_decay
        };
        self.peak_r = if ar >= self.peak_r {
            ar
        } else {
            self.peak_r * self.peak_decay
        };

        let kl = self.hp_l.process(self.shelf_l.process(f64::from(l)));
        let kr = self.hp_r.process(self.shelf_r.process(f64::from(r)));
        self.hop_energy += kl * kl + kr * kr;
        self.hop_count += 1;

        if self.hop_count >= self.hop_frames {
            let mean_sq = self.hop_energy / (self.hop_count as f64);
            self.ring[self.ring_pos] = mean_sq;
            self.ring_pos = (self.ring_pos + 1) % SHORT_TERM_HOPS;
            if self.ring_filled < SHORT_TERM_HOPS {
                self.ring_filled += 1;
            }
            self.hop_energy = 0.0;
            self.hop_count = 0;

            let sum: f64 = self.ring.iter().take(self.ring_filled).sum();
            let avg = sum / (self.ring_filled as f64);
            self.short_term_lufs = if avg > 1e-12 {
                (-0.691 + 10.0 * avg.log10()) as f32
            } else {
                f32::NEG_INFINITY
            };
        }
    }

    /// Publishes current peak and short-term loudness to atomics (called once per callback).
    #[inline]
    pub fn publish(&self) {
        let pl = if self.peak_l > 1e-7 {
            20.0 * self.peak_l.log10()
        } else {
            f32::NEG_INFINITY
        };
        let pr = if self.peak_r > 1e-7 {
            20.0 * self.peak_r.log10()
        } else {
            f32::NEG_INFINITY
        };
        self.atomics.store(pl, pr, self.short_term_lufs);
    }

    pub fn reset(&mut self) {
        self.peak_l = 0.0;
        self.peak_r = 0.0;
        self.shelf_l.reset();
        self.hp_l.reset();
        self.shelf_r.reset();
        self.hp_r.reset();
        self.hop_count = 0;
        self.hop_energy = 0.0;
        self.ring = [0.0; SHORT_TERM_HOPS];
        self.ring_pos = 0;
        self.ring_filled = 0;
        self.short_term_lufs = f32::NEG_INFINITY;
        self.publish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measures_1khz_stereo_sine_short_term_loudness_accurately() {
        // Cross-check our zero-alloc BS.1770-4 K-weighted short-term meter directly
        // against ebur128 on a 3-second 997 Hz stereo sine at −20 dBFS peak.
        let atomics = Arc::new(MeterAtomics::new());
        let mut meter = OutputMeter::new(48_000, atomics.clone());
        let mut ref_meter = ebur128::EbuR128::new(2, 48_000, ebur128::Mode::S).expect("ebur128");
        let amp = 0.1f32; // -20 dBFS peak
        let mut buf = Vec::with_capacity(48_000 * 3 * 2);
        for i in 0..(48_000 * 3) {
            let s = (2.0 * std::f32::consts::PI * 997.0 * (i as f32) / 48_000.0).sin() * amp;
            meter.process_frame(s, s);
            buf.push(s);
            buf.push(s);
        }
        ref_meter.add_frames_f32(&buf).unwrap();
        let expected_s = ref_meter.loudness_shortterm().unwrap() as f32;
        meter.publish();
        let r = atomics.load();
        assert!(
            (r.peak_left_db - (-20.0)).abs() < 0.15,
            "peak={}",
            r.peak_left_db
        );
        assert!(
            (r.short_term_lufs - expected_s).abs() < 0.1,
            "short_term={}, expected={expected_s}",
            r.short_term_lufs
        );
    }
}
