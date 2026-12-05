//! Merging phone events into desktop statistics (`docs/sync-protocol.md` §4).
//!
//! [`apply_events`] is pure: the desktop loads the affected rows, applies a
//! batch, and writes the result together with the newly applied event ids in
//! one transaction. Applying the same batch again changes nothing.

use std::collections::{HashMap, HashSet};

use crate::TrackKey;

/// An event id (UUID bytes).
pub type EventKey = [u8; 16];

/// What happened on the phone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventKind {
    /// A play that met the play threshold.
    Play {
        /// The track.
        track: TrackKey,
    },
    /// A skip inside the skip window.
    Skip {
        /// The track.
        track: TrackKey,
    },
    /// A rating change, 0 to 100 in steps of 20.
    Rating {
        /// The track.
        track: TrackKey,
        /// New rating.
        rating: u8,
    },
    /// An On-The-Go playlist snapshot.
    OnTheGo {
        /// Stable id of this On-The-Go list on the phone.
        otg_id: [u8; 16],
        /// Tracks in order.
        tracks: Vec<TrackKey>,
    },
}

/// One phone event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    /// Unique id assigned on the phone.
    pub id: EventKey,
    /// Milliseconds since the Unix epoch, phone clock.
    pub ts: i64,
    /// What happened.
    pub kind: EventKind,
}

/// Desktop statistics for one track.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TrackStats {
    /// Completed plays.
    pub play_count: u64,
    /// Early skips.
    pub skip_count: u64,
    /// Latest play, ms since epoch.
    pub last_played_at: Option<i64>,
    /// Rating, 0 to 100.
    pub rating: u8,
    /// When the rating was last set, and by which event (for ties).
    pub rating_stamp: Option<(i64, EventKey)>,
}

/// What a batch changed besides track statistics.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApplyReport {
    /// Every event in the batch, applied now or earlier. The phone may mark these acknowledged.
    pub acked: Vec<EventKey>,
    /// Events applied for the first time in this batch.
    pub newly_applied: Vec<EventKey>,
    /// On-The-Go snapshots to store as desktop playlists, latest per `otg_id`.
    pub on_the_go: Vec<([u8; 16], Vec<TrackKey>)>,
    /// Events that referenced tracks the desktop no longer has (acknowledged and dropped).
    pub unknown_tracks: Vec<EventKey>,
}

/// Applies `events` to `stats`, skipping ids already in `applied` and adding
/// new ones to it.
///
/// Ratings use last-writer-wins by `(ts, event id)`, so the result doesn't
/// depend on the order events arrive in. Ratings outside 0..=100 in steps of
/// 20 are ignored.
pub fn apply_events(
    stats: &mut HashMap<TrackKey, TrackStats>,
    applied: &mut HashSet<EventKey>,
    events: &[Event],
) -> ApplyReport {
    let mut report = ApplyReport::default();
    let mut otg: HashMap<[u8; 16], (i64, EventKey, Vec<TrackKey>)> = HashMap::new();

    for event in events {
        report.acked.push(event.id);
        if !applied.insert(event.id) {
            continue;
        }
        report.newly_applied.push(event.id);
        let track = match &event.kind {
            EventKind::Play { track }
            | EventKind::Skip { track }
            | EventKind::Rating { track, .. } => Some(*track),
            EventKind::OnTheGo { .. } => None,
        };
        if let Some(track) = track {
            let Some(entry) = stats.get_mut(&track) else {
                report.unknown_tracks.push(event.id);
                continue;
            };
            match &event.kind {
                EventKind::Play { .. } => {
                    entry.play_count += 1;
                    entry.last_played_at =
                        Some(entry.last_played_at.map_or(event.ts, |t| t.max(event.ts)));
                }
                EventKind::Skip { .. } => entry.skip_count += 1,
                EventKind::Rating { rating, .. } => {
                    let valid = *rating <= 100 && rating % 20 == 0;
                    let newer = entry
                        .rating_stamp
                        .is_none_or(|stamp| (event.ts, event.id) > stamp);
                    if valid && newer {
                        entry.rating = *rating;
                        entry.rating_stamp = Some((event.ts, event.id));
                    }
                }
                EventKind::OnTheGo { .. } => {}
            }
        } else if let EventKind::OnTheGo { otg_id, tracks } = &event.kind {
            let newer = otg
                .get(otg_id)
                .is_none_or(|(ts, id, _)| (event.ts, event.id) > (*ts, *id));
            if newer {
                otg.insert(*otg_id, (event.ts, event.id, tracks.clone()));
            }
        }
    }

    let mut lists: Vec<_> = otg
        .into_iter()
        .map(|(id, (_, _, tracks))| (id, tracks))
        .collect();
    lists.sort_by_key(|(id, _)| *id);
    report.on_the_go = lists;
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(id: u8, ts: i64, kind: EventKind) -> Event {
        Event {
            id: [id; 16],
            ts,
            kind,
        }
    }

    #[test]
    fn plays_skips_and_ratings_merge_once() {
        let track = [1; 16];
        let mut stats = HashMap::from([(track, TrackStats::default())]);
        let mut applied = HashSet::new();
        let batch = [
            ev(1, 100, EventKind::Play { track }),
            ev(2, 50, EventKind::Play { track }),
            ev(3, 60, EventKind::Skip { track }),
            ev(4, 70, EventKind::Rating { track, rating: 80 }),
            ev(5, 65, EventKind::Rating { track, rating: 20 }),
            ev(6, 10, EventKind::Play { track: [9; 16] }),
        ];
        let report = apply_events(&mut stats, &mut applied, &batch);
        let s = stats[&track];
        assert_eq!(
            (s.play_count, s.skip_count, s.last_played_at, s.rating),
            (2, 1, Some(100), 80)
        );
        assert_eq!(report.unknown_tracks, vec![[6; 16]]);
        assert_eq!(report.acked.len(), 6);

        let again = apply_events(&mut stats, &mut applied, &batch);
        assert!(again.newly_applied.is_empty());
        assert_eq!(stats[&track], s);
    }
}
