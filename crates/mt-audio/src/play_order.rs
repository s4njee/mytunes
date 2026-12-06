use std::collections::HashMap;

use rand::seq::SliceRandom;

use crate::player::{QueueItem, RepeatMode, ShuffleMode};

#[derive(Clone, Default)]
pub(crate) struct PlayOrder {
    pub items: Vec<QueueItem>,
    indices: Vec<usize>,
}

impl PlayOrder {
    pub(crate) fn new(items: Vec<QueueItem>, shuffle: ShuffleMode, current: usize) -> Self {
        let mut order = Self {
            items,
            ..Self::default()
        };
        order.shuffle(shuffle, current);
        order
    }

    pub(crate) fn shuffle(&mut self, shuffle: ShuffleMode, current: usize) {
        self.indices = match shuffle {
            ShuffleMode::Off => (0..self.items.len()).collect(),
            ShuffleMode::Songs => {
                let mut list: Vec<_> = self
                    .items
                    .iter()
                    .enumerate()
                    .filter_map(|(index, item)| {
                        (!item.skip_when_shuffling || index == current).then_some(index)
                    })
                    .collect();
                list.shuffle(&mut rand::rng());
                if let Some(index) = list.iter().position(|&index| index == current) {
                    list.swap(0, index);
                }
                list
            }
            ShuffleMode::Albums => {
                let mut groups: Vec<Vec<usize>> = Vec::new();
                let mut album_groups = HashMap::new();
                for (index, item) in self.items.iter().enumerate() {
                    if item.skip_when_shuffling && index != current {
                        continue;
                    }
                    if let Some(album) = &item.album {
                        let group = *album_groups.entry(album).or_insert_with(|| {
                            groups.push(Vec::new());
                            groups.len() - 1
                        });
                        groups[group].push(index);
                    } else {
                        groups.push(vec![index]);
                    }
                }
                groups.shuffle(&mut rand::rng());
                if let Some(index) = groups.iter().position(|group| group.contains(&current)) {
                    groups.swap(0, index);
                }
                groups.into_iter().flatten().collect()
            }
        };
    }

    pub(crate) fn first(&self) -> Option<usize> {
        self.indices.first().copied()
    }

    pub(crate) fn neighbor(&self, current: usize, next: bool) -> Option<usize> {
        let at = self.indices.iter().position(|&index| index == current)?;
        let length = self.indices.len();
        let offset = if next { 1 } else { length - 1 };
        Some(self.indices[(at + offset) % length])
    }

    pub(crate) fn from(&self, current: usize, repeat: RepeatMode) -> Option<Vec<usize>> {
        let at = self.indices.iter().position(|&index| index == current)?;
        Some(if repeat == RepeatMode::One {
            vec![current]
        } else {
            self.indices[at..].to_vec()
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use mt_types::TrackId;

    use super::*;

    fn items() -> Vec<QueueItem> {
        [Some("A"), Some("B"), Some("A"), None, Some("B"), Some("C")]
            .into_iter()
            .enumerate()
            .map(|(index, album)| QueueItem {
                id: TrackId(index.to_string()),
                path: PathBuf::new(),
                album: album.map(str::to_owned),
                skip_when_shuffling: false,
                resume_position_ms: None,
            })
            .collect()
    }

    #[test]
    fn song_shuffle_covers_each_track_and_keeps_the_selection() {
        let order = PlayOrder::new(items(), ShuffleMode::Songs, 3);
        let mut sequence = order.from(3, RepeatMode::Off).unwrap();
        assert_eq!(sequence.first(), Some(&3));
        sequence.sort_unstable();
        assert_eq!(sequence, [0, 1, 2, 3, 4, 5]);
    }

    #[test]
    fn album_shuffle_keeps_groups_contiguous_and_preserves_their_track_order() {
        let order = PlayOrder::new(items(), ShuffleMode::Albums, 2);
        let sequence = order.from(0, RepeatMode::Off).unwrap();
        assert_eq!(sequence[..2], [0, 2]);
        assert!(sequence.windows(2).any(|pair| pair == [1, 4]));
        assert_eq!(sequence.len(), 6);
    }

    #[test]
    fn shuffle_skips_flagged_songs_except_the_explicit_selection() {
        let mut queue = items();
        queue[1].skip_when_shuffling = true;
        queue[2].skip_when_shuffling = true;
        for mode in [ShuffleMode::Songs, ShuffleMode::Albums] {
            let order = PlayOrder::new(queue.clone(), mode, 1);
            let at = if mode == ShuffleMode::Songs {
                1
            } else {
                order.first().expect("a first song")
            };
            let sequence = order.from(at, RepeatMode::Off).expect("shuffled queue");
            assert!(sequence.contains(&1));
            assert!(!sequence.contains(&2));
        }
        let original = PlayOrder::new(queue, ShuffleMode::Off, 0);
        assert!(
            original
                .from(0, RepeatMode::Off)
                .expect("original order")
                .contains(&2)
        );
    }
}
