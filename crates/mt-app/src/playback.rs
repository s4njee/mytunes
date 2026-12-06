//! Desktop playback session and shared listening statistics.

pub use mt_audio::{PlaybackAccounting, PlaybackChange};
use mt_types::TrackId;
use serde::{Deserialize, Serialize};

/// The queue and transport state saved when the desktop application exits.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct PlaybackSession {
    /// Original order of the queue, including repeated entries.
    pub queue: Vec<TrackId>,
    /// Selected position in the original queue.
    pub index: u32,
    /// Position within the selected entry in milliseconds.
    pub position_ms: u64,
    /// Playback volume on a 0–100 scale.
    pub volume_percent: u8,
}

impl Default for PlaybackSession {
    fn default() -> Self {
        Self {
            queue: Vec::new(),
            index: 0,
            position_ms: 0,
            volume_percent: 65,
        }
    }
}
