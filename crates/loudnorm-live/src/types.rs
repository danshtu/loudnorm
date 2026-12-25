//! Shared domain types for Loudnorm Live (`03` §3.5, §5, §6 and `05` §4).

use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Unique identifier for a track within a set.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TrackId(pub String);

/// Unique identifier for a set.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SetId(pub String);

/// Stable identifier for an audio output device (`cpal::DeviceId` string).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct OutputId(pub String);

/// SHA-256 content digest, serialized as 64 lower-case hex characters.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Sha256(pub [u8; 32]);

impl Sha256 {
    /// Returns the digest as a 64-character lower-case hex string.
    #[must_use]
    pub fn to_hex(&self) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut s = String::with_capacity(64);
        for &b in &self.0 {
            s.push(HEX[(b >> 4) as usize] as char);
            s.push(HEX[(b & 0x0f) as usize] as char);
        }
        s
    }

    /// Parses a 64-character hex string into a [`Sha256`].
    #[must_use]
    pub fn from_hex(s: &str) -> Option<Self> {
        let bytes = s.as_bytes();
        if bytes.len() != 64 {
            return None;
        }
        let mut out = [0u8; 32];
        for (i, pair) in bytes.as_chunks::<2>().0.iter().enumerate() {
            let hi = hex_nibble(pair[0])?;
            let lo = hex_nibble(pair[1])?;
            out[i] = (hi << 4) | lo;
        }
        Some(Self(out))
    }
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

impl fmt::Display for Sha256 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

impl fmt::Debug for Sha256 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Sha256({})", self.to_hex())
    }
}

impl Serialize for Sha256 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for Sha256 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Self::from_hex(&s).ok_or_else(|| serde::de::Error::custom("invalid 64-char hex sha256"))
    }
}

/// Pad colour chosen by the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Color {
    Rose,
    Amber,
    Sage,
    Teal,
    Blue,
    Indigo,
    Plum,
    #[default]
    Grey,
}

/// EBU R128 loudness measurement of a track (48 kHz stereo signal).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Loudness {
    pub integrated: f64,
    pub true_peak: f64,
}

/// Where a track's source audio lives relative to its set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrackSource {
    Copied(PathBuf),
    Linked(PathBuf),
}

/// One track entry in `set.json` (`03` §5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Track {
    pub id: TrackId,
    pub name: String,
    #[serde(default)]
    pub color: Color,
    #[serde(default, skip_serializing_if = "is_false")]
    pub continues: bool,
    pub source: TrackSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<Sha256>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loudness: Option<Loudness>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// On-disk representation of `set.json` (`03` §5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SetDocument {
    pub version: u32,
    pub id: SetId,
    pub name: String,
    pub edited: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<TrackId>,
    #[serde(default)]
    pub tracks: Vec<Track>,
    #[serde(flatten)]
    pub extra: serde_json::Map<String, serde_json::Value>,
}

/// Reference to a decoded 48 kHz stereo f32le PCM cache entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PcmRef {
    pub sha256: Sha256,
    pub path: PathBuf,
    pub frames: u64,
}

/// Track staged to start on the exact next sample when the current track ends.
#[derive(Debug, Clone, PartialEq)]
pub struct Follower {
    pub track: TrackId,
    pub source: PcmRef,
    pub gain_db: f32,
}

/// Commands sent from the session to the player thread (`03` §3.5).
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    Launch {
        track: TrackId,
        source: PcmRef,
        gain_db: f32,
    },
    Jump {
        to: Duration,
    },
    Pause,
    Resume,
    FadeOut,
    Stop,
    SetGain {
        gain_db: f32,
    },
    PreviewStart {
        track: TrackId,
        source: PcmRef,
        gain_db: f32,
        from: Duration,
    },
    PreviewStop,
    SetOutputs {
        main: Option<OutputId>,
        preview: Option<OutputId>,
    },
    SetFades {
        crossfade: Duration,
        fade_out: Duration,
        fade_in: bool,
    },
    SetFollower(Option<Follower>),
}

/// Which audio output a player event refers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Which {
    Main,
    Preview,
}

/// Why a track ended on the main output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EndReason {
    Finished,
    FadedOut,
    Stopped,
    Replaced,
}

/// Events emitted by the player thread (`03` §3.5).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlayerEvent {
    Started { track: TrackId },
    Continued { from: TrackId, to: TrackId },
    Ended { track: TrackId, why: EndReason },
    PreviewEnded { track: TrackId },
    OutputLost { which: Which, name: String },
    OutputReady { which: Which },
    Underrun { which: Which },
}

/// Result of analyzing one audio file in L2.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Analysis {
    pub sha256: Sha256,
    pub frames: u64,
    pub integrated_lufs: f64,
    pub true_peak_dbtp: f64,
    pub damaged: bool,
}

/// Why importing/analyzing a track failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ImportError {
    #[error("file not found or unreadable: {0}")]
    Unreadable(String),
    #[error("file is empty")]
    Empty,
    #[error("not a supported audio file: {0}")]
    NotAudio(String),
    #[error("audio is too short to measure (under 0.4 s)")]
    TooShort,
    #[error("audio is silent")]
    Silent,
    #[error("file is cut off or corrupt: {0}")]
    CutOff(String),
    #[error("not enough disk space")]
    DiskFull,
    #[error("import cancelled")]
    Cancelled,
    #[error("import failed: {0}")]
    Other(String),
}

/// Events emitted by the import queue (`L2` brief).
#[derive(Debug, Clone, PartialEq)]
pub enum ImportEvent {
    Progress {
        track: TrackId,
        fraction: Option<f32>,
    },
    Ready {
        track: TrackId,
        analysis: Analysis,
    },
    Failed {
        track: TrackId,
        reason: ImportError,
    },
}

/// Pad grid navigation direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}

/// Target for jumping within the playing track.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum JumpTo {
    Absolute(Duration),
    RelativeSecs(f64),
}

/// User and system intents handled by the pure session reducer (`03` §6).
#[derive(Debug, Clone, PartialEq)]
pub enum Intent {
    PadKey(usize),
    LaunchNext,
    Select(TrackId),
    MoveSelection(Direction),
    PauseResume,
    FadeOut,
    Stop,
    Jump(JumpTo),
    TogglePreview,
    PreviewJump(Duration),
    OpenSet(SetId),
    NewSet,
    DuplicateSet,
    RenameSet(String),
    CopyLinkedIn,
    OpenFromDisk(PathBuf),
    AddFiles(Vec<PathBuf>),
    Locate(TrackId, PathBuf),
    Move(TrackId, usize),
    RenameTrack(TrackId, String),
    Recolor(TrackId, Color),
    Remove(TrackId),
    ToggleContinue(TrackId),
    Player(PlayerEvent),
    Import(ImportEvent),
}

/// Side effects requested by the pure session reducer (`03` §6).
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    Player(Command),
    SaveSet(SetId),
    CreateSet,
    DuplicateSet(SetId),
    CopyLinkedIn(SetId),
    OpenFromDisk(PathBuf),
    Import {
        set: SetId,
        track: TrackId,
        path: PathBuf,
    },
    CancelImport {
        track: TrackId,
    },
}
