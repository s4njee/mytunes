//! Device music preferences and the desktop's capacity estimate. The live
//! transfer and the estimate apply the same preferences and planner.

use mt_sync_proto::have::HaveEntry;
use mt_sync_proto::plan::{DeviceInputs, LibraryTrack, PlanOptions, plan_sync};
use serde::{Deserialize, Serialize};
use specta::Type;

/// How the desktop chooses tracks for this phone.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum MusicMode {
    /// Include the entire library, subject to the checked-songs filter.
    #[default]
    All,
    /// Include the union of the specified collections.
    Selected,
    /// Include only tracks explicitly chosen for this phone.
    Manual,
}

impl MusicMode {
    pub(crate) fn key(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Selected => "selected",
            Self::Manual => "manual",
        }
    }
}

/// Per-device preferences. Collections are identifiers from the desktop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(default)]
pub struct MusicSettings {
    /// Which library is used for sync.
    pub mode: MusicMode,
    /// Selected playlists, by library id.
    pub playlists: Vec<String>,
    /// Selected artist names.
    pub artists: Vec<String>,
    /// Selected album identities (artist, title, year, and compilation).
    pub albums: Vec<String>,
    /// Selected genre names.
    pub genres: Vec<String>,
    /// Exclude tracks whose library checkbox is off.
    pub only_checked: bool,
    /// Use the phone's default reserve when no override is set.
    #[specta(type = Option<specta_typescript::Number>)]
    pub reserve_bytes: Option<u64>,
    /// Start syncing when this phone reconnects with the app in front.
    pub auto_sync: bool,
}

impl Default for MusicSettings {
    fn default() -> Self {
        Self {
            mode: MusicMode::All,
            playlists: Vec::new(),
            artists: Vec::new(),
            albums: Vec::new(),
            genres: Vec::new(),
            only_checked: true,
            reserve_bytes: None,
            auto_sync: true,
        }
    }
}

impl MusicSettings {
    /// Effective reserve for an actual transfer or its preview.
    pub fn reserve(&self, reported: u64) -> u64 {
        self.reserve_bytes.unwrap_or(reported)
    }

    pub(crate) fn normalize(&mut self) {
        for list in [
            &mut self.playlists,
            &mut self.artists,
            &mut self.albums,
            &mut self.genres,
        ] {
            list.sort_unstable();
            list.dedup();
        }
    }
}

/// One checkable item in the desktop's Music tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
pub struct MusicChoice {
    /// Stable id used in the selection.
    pub id: String,
    /// Display label.
    pub label: String,
}

/// Collections to choose from on the desktop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
pub struct MusicChoices {
    /// Library playlists.
    pub playlists: Vec<MusicChoice>,
    /// Library artists.
    pub artists: Vec<MusicChoice>,
    /// Library albums.
    pub albums: Vec<MusicChoice>,
    /// Library genres.
    pub genres: Vec<MusicChoice>,
}

/// Projected media bytes and extra space needed before transfer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
pub struct MusicEstimate {
    /// Projected audio bytes after a successful sync.
    #[specta(type = specta_typescript::Number)]
    pub audio_bytes: u64,
    /// Projected free bytes after copy and removals, floored at zero.
    #[specta(type = specta_typescript::Number)]
    pub free_bytes: u64,
    /// Stable baseline: used space other than the phone's reported music.
    #[specta(type = specta_typescript::Number)]
    pub other_bytes: u64,
    /// Extra bytes the transfer needs while the old library remains playable.
    #[specta(type = specta_typescript::Number)]
    pub extra_bytes: u64,
    /// Track count for the projected library.
    #[specta(type = specta_typescript::Number)]
    pub tracks: u64,
}

/// Initial state for the Music tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
pub struct DeviceMusic {
    /// Saved preferences.
    pub settings: MusicSettings,
    /// Currently eligible choices.
    pub choices: MusicChoices,
    /// Estimate from the last device report, if available.
    pub estimate: Option<MusicEstimate>,
}

/// A track selected for a manually managed phone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Type)]
pub struct ManualTrack {
    pub id: String,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    /// The current revision has already reached the phone.
    pub installed: bool,
    /// A deleted or missing file cannot be sent until it is restored.
    pub missing: bool,
}

/// One ordered desktop edit to the phone's requested list.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ManualMusicEdit {
    AddTracks { ids: Vec<String> },
    AddPlaylist { id: String },
    RemoveTracks { ids: Vec<String> },
}

/// Result of asking a paired phone to sync.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum QueueSync {
    /// The foreground phone will pick up the request.
    Queued,
    /// The phone is not connected.
    Offline,
    /// A sync is in progress already.
    Busy,
    /// The saved selection needs additional space.
    OverCapacity,
}

pub(crate) struct StorageSnapshot {
    pub capacity: u64,
    pub free: u64,
    pub audio: u64,
    pub reserve: u64,
}

pub(crate) fn estimate(
    library: &[LibraryTrack],
    settings: &MusicSettings,
    have: Vec<HaveEntry>,
    storage: StorageSnapshot,
) -> MusicEstimate {
    let used = storage.capacity.saturating_sub(storage.free);
    let other = used.saturating_sub(storage.audio);
    let known = have
        .iter()
        .map(|h| (h.track, h.file_rev))
        .collect::<std::collections::HashMap<_, _>>();
    // The unrestricted plan tells us what the selection wants (including the
    // planner's exact album grouping and duplicate handling), rather than
    // pretending the albums skipped by a constrained plan are not selected.
    let desired = plan_sync(
        library,
        &DeviceInputs {
            have,
            free_bytes: u64::MAX,
            reserve_bytes: 0,
        },
        PlanOptions::default(),
    );
    let kept = library
        .iter()
        .filter(|row| row.selected && known.get(&row.track) == Some(&row.file_rev));
    let (kept_bytes, kept_count) = kept.fold((0u64, 0u64), |(bytes, count), row| {
        (bytes.saturating_add(row.size), count + 1)
    });
    let adds = desired.batches.iter().flat_map(|batch| &batch.files);
    let (bytes_before_copy, projected_count) = if settings.mode == MusicMode::Manual {
        // Add the portion of the last report we cannot match to managed
        // tracks. Compute known copies from acknowledgments because the report
        // may still describe the phone before its last sync.
        let known_audio = library
            .iter()
            .filter(|row| known.get(&row.track) == Some(&row.file_rev))
            .fold(0u64, |bytes, row| bytes.saturating_add(row.size));
        let new_tracks = adds.filter(|file| !known.contains_key(&file.track)).count();
        (
            kept_bytes.saturating_add(storage.audio.saturating_sub(known_audio)),
            known
                .len()
                .saturating_sub(desired.remove.len())
                .saturating_add(new_tracks) as u64,
        )
    } else {
        (kept_bytes, kept_count + adds.count() as u64)
    };
    let audio = bytes_before_copy.saturating_add(desired.bytes_to_add);
    let budget = storage
        .free
        .saturating_sub(settings.reserve(storage.reserve));
    let extra = if desired.bytes_to_add == 0 {
        0
    } else {
        desired
            .bytes_to_add
            .saturating_add(settings.reserve(storage.reserve))
            .saturating_sub(storage.free)
    };
    debug_assert!(desired.bytes_to_add <= budget || extra != 0);
    MusicEstimate {
        audio_bytes: audio,
        free_bytes: storage.capacity.saturating_sub(other.saturating_add(audio)),
        other_bytes: other,
        extra_bytes: extra,
        tracks: projected_count,
    }
}
