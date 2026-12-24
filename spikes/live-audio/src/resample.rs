/// Stereo linear resampler for the reader thread.
/// When `src_rate == dst_rate` (48 kHz), passes samples through bit-identically.
pub struct StereoResampler {
    src_rate: u32,
    dst_rate: u32,
    ratio: f64,
    /// Fractional position in source frames relative to the current `prev` frame.
    pos: f64,
    prev: [f32; 2],
    has_prev: bool,
}

impl StereoResampler {
    pub fn new(src_rate: u32, dst_rate: u32) -> Self {
        Self {
            src_rate,
            dst_rate,
            ratio: (src_rate as f64) / (dst_rate as f64),
            pos: 0.0,
            prev: [0.0, 0.0],
            has_prev: false,
        }
    }

    pub fn is_passthrough(&self) -> bool {
        self.src_rate == self.dst_rate
    }

    /// Process interleaved stereo input samples (`input.len()` must be even)
    /// and append interleaved stereo output samples into `out`.
    pub fn process(&mut self, input: &[f32], out: &mut Vec<f32>) {
        if self.is_passthrough() {
            out.extend_from_slice(input);
            return;
        }
        let in_frames = input.len() / 2;
        if in_frames == 0 {
            return;
        }

        // Frame 0 of this chunk sits at index 0 if !has_prev, else prev is at -1.0 and chunk[0] is at 0.0.
        let mut idx = 0usize;
        if !self.has_prev {
            self.prev = [input[0], input[1]];
            self.has_prev = true;
            self.pos = 0.0;
            idx = 1;
        }

        while idx < in_frames {
            let cur = [input[idx * 2], input[idx * 2 + 1]];
            while self.pos <= 1.0 {
                let t = self.pos as f32;
                let l = self.prev[0] + (cur[0] - self.prev[0]) * t;
                let r = self.prev[1] + (cur[1] - self.prev[1]) * t;
                out.push(l);
                out.push(r);
                self.pos += self.ratio;
            }
            self.pos -= 1.0;
            self.prev = cur;
            idx += 1;
        }
    }
}
