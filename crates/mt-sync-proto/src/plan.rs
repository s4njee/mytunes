//! Sync planning: what the phone removes, and what it adds in album batches.
//!
//! [`plan_sync`] is pure and deterministic. The desktop calls it with its own
//! view of the library and the phone's have-list. Rules (see
//! `docs/sync-protocol.md` §3.5):
//!
//! - A track the phone has at the library's current revision, and the device
//!   still selects, is **kept**: never removed and never re-sent.
//! - Deselected and deleted tracks are **removed** at commit. A changed
//!   revision replaces its old file only if it fits and is verified.
//! - Selected tracks marked incomplete or unplayable are **skipped**.
//! - Additions are grouped by album and filled in priority order. An album is
//!   added whole or not at all; one that doesn't fit is skipped as over budget
//!   and smaller albums later in the order may still fit.
//! - The added bytes never exceed `free - reserve`. Old files, including real
//!   removals, stay on disk and playable until commit.

use std::collections::{BTreeMap, HashMap};

use crate::TrackKey;
use crate::have::HaveEntry;

/// Default upper bound on a batch's size. Larger albums are split.
pub const DEFAULT_MAX_BATCH_BYTES: u64 = 1_000_000_000;

/// Whether a library file can be sent to a phone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TrackStatus {
    /// Fully present and decodable.
    Ok,
    /// Sparse, truncated or a placeholder (backlog-transfer ET1).
    Incomplete,
    /// Present, but the first frames don't decode.
    Unplayable,
}

/// One library track as the planner sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryTrack {
    /// Track UUID bytes.
    pub track: TrackKey,
    /// Current file revision on the desktop.
    pub file_rev: u32,
    /// File size in bytes.
    pub size: u64,
    /// Whether this device's sync selection includes the track.
    pub selected: bool,
    /// Whether the file can be sent.
    pub status: TrackStatus,
    /// Groups tracks into one batch (album artist + album, or similar).
    pub album_key: String,
    /// Lower sorts first. Albums are ordered by their smallest track priority.
    pub priority: u32,
    /// Disc number, for ordering within an album.
    pub disc: u32,
    /// Track number, for ordering within an album.
    pub track_no: u32,
    /// Content digest of the file. Byte-identical files go to the phone once
    /// (backlog-transfer ET2 AC3); the phone's paths are content-addressed.
    pub content: Option<[u8; 32]>,
}

/// The phone's side of the inputs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeviceInputs {
    /// Tracks on the phone (any order; duplicates are not allowed by the wire format).
    pub have: Vec<HaveEntry>,
    /// Free bytes reported by the phone.
    pub free_bytes: u64,
    /// Bytes the owner wants left free.
    pub reserve_bytes: u64,
}

/// Planner settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlanOptions {
    /// Upper bound on a batch's size. A single larger file gets its own batch.
    pub max_batch_bytes: u64,
}

impl Default for PlanOptions {
    fn default() -> Self {
        Self {
            max_batch_bytes: DEFAULT_MAX_BATCH_BYTES,
        }
    }
}

/// One file to send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlannedFile {
    /// Track UUID bytes.
    pub track: TrackKey,
    /// Revision to send.
    pub file_rev: u32,
    /// Size in bytes.
    pub size: u64,
}

/// Files the phone publishes together once all of them are verified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Batch {
    /// Position in the plan, from 0.
    pub index: u32,
    /// The album key this batch belongs to.
    pub album_key: String,
    /// Total bytes of `files`.
    pub bytes: u64,
    /// Files in disc and track order.
    pub files: Vec<PlannedFile>,
}

/// Why a selected track isn't in the plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SkipReason {
    /// The file is incomplete.
    Incomplete,
    /// The file doesn't decode.
    Unplayable,
    /// Its album didn't fit the budget.
    OverBudget,
    /// A byte-identical file is already on the phone or earlier in the plan.
    Duplicate,
}

/// A selected track left out of the plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Skipped {
    /// Track UUID bytes.
    pub track: TrackKey,
    /// Why it was left out.
    pub reason: SkipReason,
}

/// The planner's decision.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncPlan {
    /// Tracks the phone deletes, sorted and unique.
    pub remove: Vec<TrackKey>,
    /// Additions, in order.
    pub batches: Vec<Batch>,
    /// Selected tracks left out, sorted by track.
    pub skipped: Vec<Skipped>,
    /// Bytes the phone may fill without deleting a previously playable file.
    pub budget_bytes: u64,
    /// Total bytes in `batches`.
    pub bytes_to_add: u64,
}

impl SyncPlan {
    /// True if the plan changes nothing on the phone.
    pub fn is_empty(&self) -> bool {
        self.remove.is_empty() && self.batches.is_empty()
    }
}

/// Plans one sync. See the module docs for the rules.
pub fn plan_sync(
    library: &[LibraryTrack],
    device: &DeviceInputs,
    options: PlanOptions,
) -> SyncPlan {
    let by_key: HashMap<TrackKey, &LibraryTrack> =
        library.iter().map(|track| (track.track, track)).collect();

    let mut kept = std::collections::HashSet::new();
    let mut remove = Vec::new();
    for entry in &device.have {
        match by_key.get(&entry.track) {
            Some(track) if track.selected => {
                if track.file_rev == entry.file_rev {
                    kept.insert(entry.track);
                }
            }
            _ => remove.push(entry.track),
        }
    }
    remove.sort_unstable();
    remove.dedup();

    let budget_bytes = device.free_bytes.saturating_sub(device.reserve_bytes);

    let mut skipped = Vec::new();
    let mut albums: BTreeMap<&str, Vec<&LibraryTrack>> = BTreeMap::new();
    for track in library {
        if !track.selected || kept.contains(&track.track) {
            continue;
        }
        match track.status {
            TrackStatus::Ok => albums.entry(&track.album_key).or_default().push(track),
            TrackStatus::Incomplete => skipped.push(Skipped {
                track: track.track,
                reason: SkipReason::Incomplete,
            }),
            TrackStatus::Unplayable => skipped.push(Skipped {
                track: track.track,
                reason: SkipReason::Unplayable,
            }),
        }
    }

    let mut ordered: Vec<(u32, &str, Vec<&LibraryTrack>)> = albums
        .into_iter()
        .map(|(key, mut tracks)| {
            tracks.sort_by_key(|t| (t.disc, t.track_no, t.track));
            let priority = tracks.iter().map(|t| t.priority).min().unwrap_or(u32::MAX);
            (priority, key, tracks)
        })
        .collect();
    ordered.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));

    let max_batch = options.max_batch_bytes.max(1);
    let mut batches: Vec<Batch> = Vec::new();
    let mut used: u64 = 0;
    // One owner per content: the copy the phone keeps, otherwise the first copy in
    // plan order. Every other copy is a duplicate, whether or not its owner's album
    // fits, so the plan doesn't change from one sync to the next.
    let mut owner: HashMap<[u8; 32], TrackKey> = device
        .have
        .iter()
        .filter(|h| kept.contains(&h.track))
        .filter_map(|h| {
            by_key
                .get(&h.track)
                .and_then(|t| t.content)
                .map(|c| (c, h.track))
        })
        .collect();
    for (_, _, album) in &ordered {
        for track in album {
            if let Some(c) = track.content {
                owner.entry(c).or_insert(track.track);
            }
        }
    }
    for (_, key, album) in ordered {
        let mut tracks = Vec::with_capacity(album.len());
        for track in album {
            match track.content.and_then(|c| owner.get(&c)) {
                Some(first) if *first != track.track => skipped.push(Skipped {
                    track: track.track,
                    reason: SkipReason::Duplicate,
                }),
                _ => tracks.push(track),
            }
        }
        if tracks.is_empty() {
            continue;
        }
        let album_bytes = tracks
            .iter()
            .fold(0u64, |sum, t| sum.saturating_add(t.size));
        if album_bytes > budget_bytes.saturating_sub(used) {
            skipped.extend(tracks.iter().map(|t| Skipped {
                track: t.track,
                reason: SkipReason::OverBudget,
            }));
            continue;
        }
        used += album_bytes;
        let mut current: Vec<PlannedFile> = Vec::new();
        let mut current_bytes = 0u64;
        for track in tracks {
            if !current.is_empty() && current_bytes.saturating_add(track.size) > max_batch {
                batches.push(Batch {
                    index: batches.len() as u32,
                    album_key: key.to_owned(),
                    bytes: current_bytes,
                    files: std::mem::take(&mut current),
                });
                current_bytes = 0;
            }
            current_bytes = current_bytes.saturating_add(track.size);
            current.push(PlannedFile {
                track: track.track,
                file_rev: track.file_rev,
                size: track.size,
            });
        }
        if !current.is_empty() {
            batches.push(Batch {
                index: batches.len() as u32,
                album_key: key.to_owned(),
                bytes: current_bytes,
                files: current,
            });
        }
    }

    skipped.sort_by_key(|s| s.track);
    SyncPlan {
        remove,
        batches,
        skipped,
        budget_bytes,
        bytes_to_add: used,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: u8, album: &str, size: u64) -> LibraryTrack {
        LibraryTrack {
            track: [id; 16],
            file_rev: 1,
            size,
            selected: true,
            status: TrackStatus::Ok,
            album_key: album.to_owned(),
            priority: 0,
            disc: 1,
            track_no: u32::from(id),
            content: Some([id; 32]),
        }
    }

    fn have(id: u8, file_rev: u32) -> HaveEntry {
        HaveEntry {
            track: [id; 16],
            file_rev,
        }
    }

    #[test]
    fn keeps_current_tracks_and_replaces_changed_ones() {
        let mut changed = track(2, "a", 10);
        changed.file_rev = 2;
        let library = [track(1, "a", 10), changed, track(3, "b", 10)];
        let device = DeviceInputs {
            have: vec![have(1, 1), have(2, 1), have(9, 1)],
            free_bytes: 1_000,
            reserve_bytes: 0,
        };
        let plan = plan_sync(&library, &device, PlanOptions::default());
        assert_eq!(plan.remove, vec![[9; 16]]);
        let sent: Vec<_> = plan
            .batches
            .iter()
            .flat_map(|b| &b.files)
            .map(|f| f.track[0])
            .collect();
        assert_eq!(sent, vec![2, 3]);
        // Existing files are not counted as free until after commit.
        assert_eq!(plan.budget_bytes, 1_000);
    }

    #[test]
    fn retains_removed_files_until_commit_and_honours_the_reserve() {
        let mut deselected = track(1, "a", 400);
        deselected.selected = false;
        let library = [deselected, track(2, "b", 450)];
        let device = DeviceInputs {
            have: vec![have(1, 1)],
            free_bytes: 100,
            reserve_bytes: 50,
        };
        let plan = plan_sync(&library, &device, PlanOptions::default());
        assert_eq!(plan.budget_bytes, 50);
        assert_eq!(plan.bytes_to_add, 0);
        assert_eq!(plan.remove, vec![[1; 16]]);
        assert_eq!(plan.skipped[0].reason, SkipReason::OverBudget);
    }

    #[test]
    fn an_unaffordable_replacement_does_not_remove_the_playable_copy() {
        let mut replacement = track(1, "a", 500);
        replacement.file_rev = 2;
        let device = DeviceInputs {
            have: vec![have(1, 1)],
            free_bytes: 400,
            reserve_bytes: 0,
        };
        let plan = plan_sync(&[replacement], &device, PlanOptions::default());
        assert!(plan.remove.is_empty() && plan.batches.is_empty());
        assert_eq!(plan.skipped[0].reason, SkipReason::OverBudget);
    }

    #[test]
    fn whole_albums_only_and_smaller_ones_still_fit() {
        let library = [
            track(1, "big", 600),
            track(2, "big", 600),
            track(3, "small", 300),
        ];
        let device = DeviceInputs {
            free_bytes: 1_000,
            ..DeviceInputs::default()
        };
        let plan = plan_sync(&library, &device, PlanOptions::default());
        assert_eq!(plan.batches.len(), 1);
        assert_eq!(plan.batches[0].album_key, "small");
        assert!(
            plan.skipped
                .iter()
                .filter(|s| s.reason == SkipReason::OverBudget)
                .count()
                == 2
        );
    }

    #[test]
    fn identical_files_go_once_even_across_albums() {
        let mut twin = track(2, "b", 10);
        twin.content = Some([1; 32]);
        let mut twin_of_kept = track(3, "c", 10);
        twin_of_kept.content = Some([9; 32]);
        let library = [track(1, "a", 10), twin, twin_of_kept, track(9, "z", 10)];
        let device = DeviceInputs {
            have: vec![have(9, 1)],
            free_bytes: 1_000,
            reserve_bytes: 0,
        };
        let plan = plan_sync(&library, &device, PlanOptions::default());
        let sent: Vec<_> = plan
            .batches
            .iter()
            .flat_map(|b| &b.files)
            .map(|f| f.track[0])
            .collect();
        assert_eq!(sent, vec![1]);
        let dups: Vec<_> = plan
            .skipped
            .iter()
            .filter(|s| s.reason == SkipReason::Duplicate)
            .map(|s| s.track[0])
            .collect();
        assert_eq!(dups, vec![2, 3]);
    }

    #[test]
    fn splits_large_albums_and_skips_bad_files() {
        let mut incomplete = track(4, "a", 5);
        incomplete.status = TrackStatus::Incomplete;
        let library = [
            track(1, "a", 60),
            track(2, "a", 60),
            track(3, "a", 60),
            incomplete,
        ];
        let device = DeviceInputs {
            free_bytes: 1_000,
            ..DeviceInputs::default()
        };
        let plan = plan_sync(
            &library,
            &device,
            PlanOptions {
                max_batch_bytes: 100,
            },
        );
        let sizes: Vec<_> = plan.batches.iter().map(|b| b.files.len()).collect();
        assert_eq!(sizes, vec![1, 1, 1]);
        assert_eq!(
            plan.skipped,
            vec![Skipped {
                track: [4; 16],
                reason: SkipReason::Incomplete
            }]
        );
    }
}
