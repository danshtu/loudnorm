//! Keyboard mapping and held-key filtering (`02` §4.2, §4.4, `03` §7, `04` §6, D-57).
//!
//! Tracks pressed keys and debounces releases within 50 ms so held keys never
//! repeat even on X11 where GPUI's `is_held` is always `false`.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// The 24 QWERTY pad keys, in pad order (`02` §4.2).
pub const PAD_KEYS: [&str; 24] = [
    "1", "2", "3", "4", "5", "6", // row 1
    "Q", "W", "E", "R", "T", "Y", // row 2
    "A", "S", "D", "F", "G", "H", // row 3
    "Z", "X", "C", "V", "B", "N", // row 4
];

const X11_REPEAT_DEBOUNCE: Duration = Duration::from_millis(50);

/// Returns the label printed in the top-right corner of pad `index` (`"1"`..`"N"`, or `"–"` past 24).
#[must_use]
pub fn pad_key_label(index: usize) -> &'static str {
    PAD_KEYS.get(index).copied().unwrap_or("–")
}

/// Maps a GPUI key string (case-insensitive for Caps Lock safety, `04` §6) to a 0..24 pad index.
#[must_use]
pub fn pad_index_for_key(key: &str) -> Option<usize> {
    let upper = key.to_ascii_uppercase();
    PAD_KEYS.iter().position(|&k| k == upper)
}

/// Tracks currently pressed keys and recent release timestamps to block repeats on all platforms.
#[derive(Debug, Default)]
pub struct HeldKeyGuard {
    pressed: HashSet<String>,
    last_release: HashMap<String, Instant>,
}

impl HeldKeyGuard {
    /// Returns `true` if this key-down should be accepted (first press), or `false` if it is a repeat.
    pub fn on_key_down(&mut self, key: &str, is_held: bool) -> bool {
        if is_held {
            return false;
        }
        let norm = key.to_ascii_lowercase();
        if self.pressed.contains(&norm) {
            return false;
        }
        if let Some(rel) = self.last_release.get(&norm)
            && rel.elapsed() < X11_REPEAT_DEBOUNCE
        {
            return false;
        }
        self.pressed.insert(norm);
        true
    }

    pub fn on_key_up(&mut self, key: &str) {
        let norm = key.to_ascii_lowercase();
        self.pressed.remove(&norm);
        self.last_release.insert(norm, Instant::now());
    }

    /// Clears pressed-key state (e.g. when window loses focus so a missed key-up never sticks).
    pub fn clear(&mut self) {
        self.pressed.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_all_24_pad_keys_case_insensitively() {
        assert_eq!(pad_index_for_key("1"), Some(0));
        assert_eq!(pad_index_for_key("6"), Some(5));
        assert_eq!(pad_index_for_key("q"), Some(6));
        assert_eq!(pad_index_for_key("Q"), Some(6));
        assert_eq!(pad_index_for_key("n"), Some(23));
        assert_eq!(pad_index_for_key("N"), Some(23));
        assert_eq!(pad_index_for_key("m"), None);
        assert_eq!(pad_key_label(0), "1");
        assert_eq!(pad_key_label(23), "N");
        assert_eq!(pad_key_label(24), "–");
    }

    #[test]
    fn held_key_guard_blocks_repeats_and_fast_x11_bounce() {
        let mut g = HeldKeyGuard::default();
        assert!(g.on_key_down("enter", false));
        assert!(!g.on_key_down("enter", false)); // still held
        assert!(!g.on_key_down("enter", true)); // OS held flag
        g.on_key_up("enter");
        // Immediate press within 50 ms (X11 repeat pair) is ignored.
        assert!(!g.on_key_down("enter", false));
    }
}
