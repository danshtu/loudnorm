//! Reader-thread stereo resampler (`03` §3.2).
//!
//! Bit-exact pass-through when `src_rate == dst_rate` (48 kHz); uses `rubato`
//! sinc interpolation when the output device runs at another rate (e.g. 44.1 kHz
//! or 96 kHz), never running in the audio callback.

use rubato::audioadapter_buffers::direct::InterleavedSlice;
use rubato::{
    Async, FixedAsync, Indexing, Resampler, SincInterpolationParameters, SincInterpolationType,
    WindowFunction,
};

const CHUNK_FRAMES: usize = 512;

/// Resamples interleaved stereo `f32` audio from `src_rate` to `dst_rate`.
pub struct StreamResampler {
    inner: Option<RubatoState>,
}

struct RubatoState {
    resampler: Async<f32>,
    in_acc: Vec<f32>,
    out_scratch: Vec<f32>,
    pending_delay_frames: usize,
    total_in_frames: usize,
    total_out_emitted: usize,
    ratio: f64,
}

impl StreamResampler {
    /// Creates a new stereo resampler from `src_rate` to `dst_rate`.
    #[must_use]
    pub fn new(src_rate: u32, dst_rate: u32) -> Self {
        if src_rate == dst_rate {
            return Self { inner: None };
        }
        let ratio = f64::from(dst_rate) / f64::from(src_rate);
        let params = SincInterpolationParameters {
            sinc_len: 64,
            f_cutoff: Some(0.95),
            interpolation: SincInterpolationType::Cubic,
            oversampling_factor: 64,
            window: WindowFunction::BlackmanHarris2,
        };
        let resampler =
            Async::<f32>::new_sinc(ratio, 1.1, &params, CHUNK_FRAMES, 2, FixedAsync::Input)
                .expect("valid rubato parameters");
        let delay = resampler.output_delay();
        let max_out_frames = resampler.output_frames_max();
        Self {
            inner: Some(RubatoState {
                resampler,
                in_acc: Vec::with_capacity(CHUNK_FRAMES * 4),
                out_scratch: vec![0.0; max_out_frames * 2],
                pending_delay_frames: delay,
                total_in_frames: 0,
                total_out_emitted: 0,
                ratio,
            }),
        }
    }

    /// Returns `true` when `src_rate == dst_rate` (zero-delay pass-through).
    #[must_use]
    pub fn is_passthrough(&self) -> bool {
        self.inner.is_none()
    }

    /// Feeds interleaved stereo input samples (`input.len()` even) and appends
    /// interleaved stereo output samples to `out`.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        let Some(st) = self.inner.as_mut() else {
            out.extend_from_slice(input);
            return;
        };
        st.in_acc.extend_from_slice(input);
        st.total_in_frames += input.len() / 2;

        loop {
            let need_frames = st.resampler.input_frames_next();
            let need_samples = need_frames * 2;
            if st.in_acc.len() < need_samples {
                break;
            }
            let in_adapter = InterleavedSlice::new(&st.in_acc[..need_samples], 2, need_frames)
                .expect("valid input slice");
            let max_out = st.out_scratch.len() / 2;
            let mut out_adapter =
                InterleavedSlice::new_mut(&mut st.out_scratch[..max_out * 2], 2, max_out)
                    .expect("valid output slice");
            let (_in_used, out_written) = st
                .resampler
                .process_into_buffer(&in_adapter, &mut out_adapter, None)
                .expect("rubato process");
            st.in_acc.drain(..need_samples);
            st.emit_trimmed(out_written, out);
        }
    }

    /// Flushes remaining buffered input and filter delay at EOF.
    pub fn finish(&mut self, out: &mut Vec<f32>) {
        let Some(st) = self.inner.as_mut() else {
            return;
        };
        let expected_total_out = ((st.total_in_frames as f64) * st.ratio).round() as usize;

        // Process any remaining partial input chunk first.
        let rem_frames = st.in_acc.len() / 2;
        if rem_frames > 0 {
            let need_frames = st.resampler.input_frames_next();
            st.in_acc.resize(need_frames * 2, 0.0);
            let in_adapter = InterleavedSlice::new(&st.in_acc[..need_frames * 2], 2, need_frames)
                .expect("valid partial input");
            let max_out = st.out_scratch.len() / 2;
            let mut out_adapter =
                InterleavedSlice::new_mut(&mut st.out_scratch[..max_out * 2], 2, max_out)
                    .expect("valid output");
            let indexing = Indexing::new().partial_len(rem_frames);
            let (_in_used, out_written) = st
                .resampler
                .process_into_buffer(&in_adapter, &mut out_adapter, Some(&indexing))
                .expect("rubato partial");
            st.in_acc.clear();
            st.emit_trimmed(out_written, out);
        }

        // Flush filter tail with zero chunks until we reach expected output length.
        let zeros = vec![0.0f32; CHUNK_FRAMES * 2];
        while st.total_out_emitted < expected_total_out {
            let need_frames = st.resampler.input_frames_next();
            let zero_slice = if zeros.len() >= need_frames * 2 {
                &zeros[..need_frames * 2]
            } else {
                break;
            };
            let in_adapter = InterleavedSlice::new(zero_slice, 2, need_frames).unwrap();
            let max_out = st.out_scratch.len() / 2;
            let mut out_adapter =
                InterleavedSlice::new_mut(&mut st.out_scratch[..max_out * 2], 2, max_out).unwrap();
            let (_in_used, out_written) = st
                .resampler
                .process_into_buffer(&in_adapter, &mut out_adapter, None)
                .expect("rubato flush");
            if out_written == 0 {
                break;
            }
            st.emit_trimmed(out_written, out);
        }

        // Trim any overshoot from the final padded chunk to match the exact resampled length.
        if st.total_out_emitted > expected_total_out {
            let excess = st.total_out_emitted - expected_total_out;
            out.truncate(out.len().saturating_sub(excess * 2));
            st.total_out_emitted = expected_total_out;
        }
    }
}

impl RubatoState {
    fn emit_trimmed(&mut self, out_written: usize, out: &mut Vec<f32>) {
        let skip = self.pending_delay_frames.min(out_written);
        self.pending_delay_frames -= skip;
        let keep = out_written - skip;
        if keep > 0 {
            out.extend_from_slice(&self.out_scratch[skip * 2..(skip + keep) * 2]);
            self.total_out_emitted += keep;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passthrough_is_bit_exact() {
        let mut r = StreamResampler::new(48_000, 48_000);
        assert!(r.is_passthrough());
        let input = vec![0.1f32, -0.2, 0.3, -0.4];
        let mut out = Vec::new();
        r.process(&input, &mut out);
        r.finish(&mut out);
        assert_eq!(out, input);
    }

    #[test]
    fn resamples_48k_to_44k1_with_expected_length() {
        let mut r = StreamResampler::new(48_000, 44_100);
        assert!(!r.is_passthrough());
        let mut input = Vec::with_capacity(48_000 * 2);
        for i in 0..48_000 {
            let s = (2.0 * std::f32::consts::PI * 440.0 * (i as f32) / 48_000.0).sin() * 0.5;
            input.push(s);
            input.push(s);
        }
        let mut out = Vec::new();
        for chunk in input.chunks(4096) {
            r.process(chunk, &mut out);
        }
        r.finish(&mut out);
        let out_frames = out.len() / 2;
        assert!(
            (out_frames as isize - 44_100).abs() <= 4,
            "got {out_frames} frames, expected ~44100"
        );
    }
}
