//! Property tests for E8.S1 AC2: plans never exceed the budget, never remove
//! or re-send a current selected track, account for every selected track, keep
//! albums together, don't depend on input order, and are idempotent once
//! applied. Event merging is idempotent and order-independent.

use std::collections::{HashMap, HashSet};

use mt_sync_proto::TrackKey;
use mt_sync_proto::events::{Event, EventKind, TrackStats, apply_events};
use mt_sync_proto::have::{HaveEntry, decode, encode};
use mt_sync_proto::plan::{
    DeviceInputs, LibraryTrack, PlanOptions, SyncPlan, TrackStatus, plan_sync,
};
use proptest::prelude::*;

fn key(n: u8) -> TrackKey {
    let mut k = [0u8; 16];
    k[15] = n;
    k
}

fn status() -> impl Strategy<Value = TrackStatus> {
    prop_oneof![
        8 => Just(TrackStatus::Ok),
        1 => Just(TrackStatus::Incomplete),
        1 => Just(TrackStatus::Unplayable),
    ]
}

/// A library of up to 60 tracks (unique ids) across up to 8 albums, plus a
/// phone holding a random subset (some at stale revisions, some unknown).
fn scenario() -> impl Strategy<Value = (Vec<LibraryTrack>, DeviceInputs, PlanOptions)> {
    let track = (
        1u32..4,
        1u64..500,
        any::<bool>(),
        status(),
        0u8..8,
        0u32..5,
        1u32..3,
        1u32..30,
        // Few distinct contents, so byte-identical files are common.
        0u8..40,
    );
    (
        prop::collection::btree_map(0u8..200, track, 0..60),
        prop::collection::btree_map(0u8..255, (1u32..4, any::<bool>()), 0..40),
        0u64..8_000,
        0u64..2_000,
        50u64..2_000,
    )
        .prop_map(|(lib, phone, free, reserve, max_batch)| {
            let library: Vec<LibraryTrack> = lib
                .into_iter()
                .map(
                    |(id, (rev, size, selected, status, album, priority, disc, no, content))| {
                        LibraryTrack {
                            track: key(id),
                            file_rev: rev,
                            size,
                            selected,
                            status,
                            album_key: format!("album-{album}"),
                            priority,
                            disc,
                            track_no: no,
                            content: Some([content; 32]),
                        }
                    },
                )
                .collect();
            let by_id: HashMap<TrackKey, u32> =
                library.iter().map(|t| (t.track, t.file_rev)).collect();
            let have = phone
                .into_iter()
                .map(|(id, (rev, same))| {
                    let track = key(id);
                    let file_rev = match by_id.get(&track) {
                        Some(current) if same => *current,
                        _ => rev,
                    };
                    HaveEntry { track, file_rev }
                })
                .collect();
            (
                library,
                DeviceInputs {
                    have,
                    free_bytes: free,
                    reserve_bytes: reserve,
                },
                PlanOptions {
                    max_batch_bytes: max_batch,
                },
            )
        })
}

fn kept(library: &[LibraryTrack], device: &DeviceInputs) -> HashSet<TrackKey> {
    let by_id: HashMap<_, _> = library.iter().map(|t| (t.track, t)).collect();
    device
        .have
        .iter()
        .filter(|h| {
            by_id
                .get(&h.track)
                .is_some_and(|t| t.selected && t.file_rev == h.file_rev)
        })
        .map(|h| h.track)
        .collect()
}

/// Apply the plan while holding the free-space budget fixed apart from the
/// transferred data. A later measured increase in free space can admit more.
fn apply(device: &DeviceInputs, plan: &SyncPlan) -> DeviceInputs {
    let updated: HashSet<_> = plan
        .remove
        .iter()
        .copied()
        .chain(
            plan.batches
                .iter()
                .flat_map(|b| b.files.iter().map(|file| file.track)),
        )
        .collect();
    let mut have: Vec<HaveEntry> = device
        .have
        .iter()
        .filter(|h| !updated.contains(&h.track))
        .copied()
        .collect();
    for file in plan.batches.iter().flat_map(|b| &b.files) {
        have.push(HaveEntry {
            track: file.track,
            file_rev: file.file_rev,
        });
    }
    DeviceInputs {
        have,
        free_bytes: device.free_bytes.saturating_sub(plan.bytes_to_add),
        reserve_bytes: device.reserve_bytes,
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn never_exceeds_the_budget((library, device, options) in scenario()) {
        let plan = plan_sync(&library, &device, options);
        let added: u64 = plan.batches.iter().map(|b| b.bytes).sum();
        prop_assert_eq!(added, plan.bytes_to_add);
        prop_assert!(plan.bytes_to_add <= plan.budget_bytes);
        prop_assert_eq!(plan.budget_bytes, device.free_bytes.saturating_sub(device.reserve_bytes));
    }

    #[test]
    fn current_selected_tracks_are_left_alone((library, device, options) in scenario()) {
        let plan = plan_sync(&library, &device, options);
        for selected in library.iter().filter(|track| track.selected) {
            prop_assert!(!plan.remove.contains(&selected.track));
        }
        let kept = kept(&library, &device);
        for track in &kept {
            prop_assert!(!plan.remove.contains(track));
            prop_assert!(!plan.batches.iter().flat_map(|b| &b.files).any(|f| f.track == *track));
        }
        let mut sorted = plan.remove.clone();
        sorted.sort_unstable();
        sorted.dedup();
        prop_assert_eq!(&sorted, &plan.remove);
    }

    #[test]
    fn every_selected_track_is_accounted_for_once((library, device, options) in scenario()) {
        let plan = plan_sync(&library, &device, options);
        let kept = kept(&library, &device);
        let mut seen: HashMap<TrackKey, usize> = HashMap::new();
        for file in plan.batches.iter().flat_map(|b| &b.files) {
            *seen.entry(file.track).or_default() += 1;
        }
        for skipped in &plan.skipped {
            *seen.entry(skipped.track).or_default() += 1;
        }
        for track in &library {
            let expected = usize::from(track.selected && !kept.contains(&track.track));
            prop_assert_eq!(seen.get(&track.track).copied().unwrap_or(0), expected);
            if track.status != TrackStatus::Ok && expected == 1 {
                prop_assert!(plan.skipped.iter().any(|s| s.track == track.track));
            }
        }
    }

    #[test]
    fn batches_are_bounded_ordered_and_keep_albums_together((library, device, options) in scenario()) {
        let plan = plan_sync(&library, &device, options);
        let mut finished_albums: HashSet<&str> = HashSet::new();
        let mut previous: Option<&str> = None;
        for (i, batch) in plan.batches.iter().enumerate() {
            prop_assert_eq!(batch.index as usize, i);
            prop_assert!(!batch.files.is_empty());
            prop_assert!(batch.files.len() == 1 || batch.bytes <= options.max_batch_bytes);
            if previous != Some(batch.album_key.as_str()) {
                prop_assert!(finished_albums.insert(&batch.album_key), "album split across the plan");
                previous = Some(&batch.album_key);
            }
        }
    }

    #[test]
    fn input_order_does_not_matter((library, device, options) in scenario()) {
        let plan = plan_sync(&library, &device, options);
        let mut reversed_library = library.clone();
        reversed_library.reverse();
        let mut reversed_device = device.clone();
        reversed_device.have.reverse();
        prop_assert_eq!(plan, plan_sync(&reversed_library, &reversed_device, options));
    }

    #[test]
    fn replanning_after_a_sync_changes_nothing((library, device, options) in scenario()) {
        let plan = plan_sync(&library, &device, options);
        let after = apply(&device, &plan);
        let again = plan_sync(&library, &after, options);
        prop_assert!(again.is_empty(), "second plan: {:?}", again);
    }

    #[test]
    fn have_list_round_trips(entries in prop::collection::btree_map(any::<[u8; 16]>(), any::<u32>(), 0..200)) {
        let entries: Vec<HaveEntry> = entries.into_iter().map(|(track, file_rev)| HaveEntry { track, file_rev }).collect();
        prop_assert_eq!(decode(&encode(&entries)).unwrap(), entries);
    }

    #[test]
    fn events_are_idempotent_and_order_independent(
        raw in prop::collection::vec((0u8..6, 0u8..3, 0i64..50, 0u8..6), 0..40),
        seed in any::<u64>(),
    ) {
        let events: Vec<Event> = raw.iter().enumerate().map(|(i, (track, kind, ts, rating))| {
            let track = key(*track);
            Event {
                id: { let mut id = [0u8; 16]; id[..8].copy_from_slice(&(i as u64).to_be_bytes()); id },
                ts: *ts,
                kind: match kind {
                    0 => EventKind::Play { track },
                    1 => EventKind::Skip { track },
                    _ => EventKind::Rating { track, rating: rating * 20 },
                },
            }
        }).collect();
        let fresh = || (0u8..5).map(|n| (key(n), TrackStats::default())).collect::<HashMap<_, _>>();

        let mut once = fresh();
        let mut applied = HashSet::new();
        apply_events(&mut once, &mut applied, &events);
        let mut twice = once.clone();
        let report = apply_events(&mut twice, &mut applied, &events);
        prop_assert!(report.newly_applied.is_empty());
        prop_assert_eq!(&once, &twice);

        let mut shuffled = events.clone();
        let mut state = seed;
        for i in (1..shuffled.len()).rev() {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            shuffled.swap(i, (state >> 33) as usize % (i + 1));
        }
        let mut other = fresh();
        apply_events(&mut other, &mut HashSet::new(), &shuffled);
        prop_assert_eq!(once, other);
    }
}
