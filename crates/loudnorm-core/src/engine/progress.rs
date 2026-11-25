//! Turning `ffmpeg -progress pipe:1` output into a 0–100 percentage.
//!
//! FFmpeg writes `key=value` lines and ends each block with
//! `progress=continue` or `progress=end`. The position is `out_time_us`;
//! `out_time_ms` is also in microseconds (a long-standing FFmpeg quirk).

use std::time::{Duration, Instant};

/// Minimum time between two reported values (about 10 per second).
pub(crate) const MIN_INTERVAL: Duration = Duration::from_millis(100);

/// Tracks one normalize run: monotonic and rate-limited. The final 100 is
/// not produced by the `-progress` output but by [`Progress::finish`],
/// which the caller invokes only after ffmpeg exited successfully.
pub(crate) struct Progress {
    duration_us: f64,
    last_sent: f32,
    last_at: Option<Instant>,
    done: bool,
}

impl Progress {
    /// `None` when the duration is unknown or not positive: then nothing is
    /// reported and the UI shows an indeterminate state.
    pub(crate) fn new(duration_secs: Option<f64>) -> Option<Self> {
        let d = duration_secs.filter(|d| d.is_finite() && *d > 0.0)?;
        Some(Self {
            duration_us: d * 1_000_000.0,
            last_sent: 0.0,
            last_at: None,
            done: false,
        })
    }

    /// Feeds one line of `-progress` output. Returns the value to send now,
    /// if any.
    pub(crate) fn line(&mut self, line: &str, now: Instant) -> Option<f32> {
        if self.done {
            return None;
        }
        let (key, value) = line.trim().split_once('=')?;
        match key {
            "progress" if value == "end" => {
                self.done = true;
                None
            }
            "out_time_us" | "out_time_ms" => {
                // `N/A` before the first frame; negative at stream start.
                let us = value.parse::<i64>().ok()?;
                let pct = ((us.max(0) as f64 / self.duration_us) * 100.0).clamp(0.0, 100.0) as f32;
                if pct <= self.last_sent {
                    return None;
                }
                if self
                    .last_at
                    .is_some_and(|t| now.duration_since(t) < MIN_INTERVAL)
                {
                    return None;
                }
                self.last_sent = pct;
                self.last_at = Some(now);
                Some(pct)
            }
            _ => None,
        }
    }

    /// After a successful exit: the closing 100, unless it was already
    /// sent.
    pub(crate) fn finish(&mut self) -> Option<f32> {
        self.done = true;
        let already = self.last_sent >= 100.0;
        self.last_sent = 100.0;
        (!already).then_some(100.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: [f32; 0] = [];

    fn feed(p: &mut Progress, t: Instant, lines: &[&str]) -> Vec<f32> {
        lines.iter().filter_map(|l| p.line(l, t)).collect()
    }

    #[test]
    fn unknown_duration_reports_nothing() {
        assert!(Progress::new(None).is_none());
        assert!(Progress::new(Some(0.0)).is_none());
        assert!(Progress::new(Some(f64::NAN)).is_none());
    }

    #[test]
    fn percent_monotonic_throttled_and_end() {
        let t0 = Instant::now();
        let mut p = Progress::new(Some(10.0)).unwrap();
        // out_time_ms is microseconds too.
        assert_eq!(
            feed(&mut p, t0, &["out_time_us=N/A", "out_time_ms=1000000"]),
            [10.0]
        );
        // Too soon: dropped.
        assert_eq!(
            feed(
                &mut p,
                t0 + Duration::from_millis(50),
                &["out_time_us=2000000"]
            ),
            NONE
        );
        // Going backwards: dropped.
        let t1 = t0 + Duration::from_millis(200);
        assert_eq!(feed(&mut p, t1, &["out_time_us=500000"]), NONE);
        assert_eq!(
            feed(&mut p, t1, &["out_time_us=5000000", "out_time_us=6000000"]),
            [50.0]
        );
        // `progress=end` stops updates but does not send 100 itself
        // (ffmpeg may still fail after it).
        assert_eq!(
            feed(&mut p, t1, &["out_time_us=7000000", "progress=end"]),
            NONE
        );
        // `finish` bypasses the rate limit, once.
        assert_eq!(p.finish(), Some(100.0));
        assert_eq!(p.finish(), None);
        assert_eq!(
            feed(
                &mut p,
                t1 + Duration::from_secs(1),
                &["out_time_us=1", "progress=end"]
            ),
            NONE
        );

        // Past the end clamps to 100, and `finish` then sends nothing more.
        let mut p = Progress::new(Some(1.0)).unwrap();
        assert_eq!(feed(&mut p, t0, &["out_time_us=5000000"]), [100.0]);
        assert_eq!(feed(&mut p, t0, &["progress=end"]), NONE);
        assert_eq!(p.finish(), None);
    }
}
