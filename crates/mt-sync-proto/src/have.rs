//! The have-list: what the phone already holds, sent once per sync.
//!
//! Wire format (before zstd compression): fixed 20-byte records, sorted by
//! track bytes with no duplicates. Bytes 0..16 are the track UUID and bytes
//! 16..20 the file revision, big-endian.

use crate::TrackKey;

/// Size of one encoded record.
pub const RECORD_LEN: usize = 20;

/// One track on the phone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HaveEntry {
    /// Track UUID bytes.
    pub track: TrackKey,
    /// File revision the phone holds.
    pub file_rev: u32,
}

/// Why a have-list was rejected.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HaveError {
    /// The body isn't a whole number of records.
    #[error("have-list length {0} is not a multiple of {RECORD_LEN}")]
    Length(usize),
    /// Records are out of order or repeated, at this record index.
    #[error("have-list is not strictly sorted at record {0}")]
    Order(usize),
}

/// Encodes entries, sorting them and dropping exact duplicates first.
///
/// Two entries for the same track with different revisions are both kept, and
/// [`decode`] then rejects the list; callers must not produce that.
pub fn encode(entries: &[HaveEntry]) -> Vec<u8> {
    let mut sorted = entries.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let mut out = Vec::with_capacity(sorted.len() * RECORD_LEN);
    for entry in sorted {
        out.extend_from_slice(&entry.track);
        out.extend_from_slice(&entry.file_rev.to_be_bytes());
    }
    out
}

/// Decodes and validates a have-list: whole records, strictly increasing track keys.
///
/// # Errors
///
/// [`HaveError`] if the length is wrong or tracks are unsorted or repeated.
pub fn decode(bytes: &[u8]) -> Result<Vec<HaveEntry>, HaveError> {
    if !bytes.len().is_multiple_of(RECORD_LEN) {
        return Err(HaveError::Length(bytes.len()));
    }
    let mut out: Vec<HaveEntry> = Vec::with_capacity(bytes.len() / RECORD_LEN);
    for (index, record) in bytes.as_chunks::<RECORD_LEN>().0.iter().enumerate() {
        let mut track = [0u8; 16];
        track.copy_from_slice(&record[..16]);
        let file_rev = u32::from_be_bytes([record[16], record[17], record[18], record[19]]);
        if out.last().is_some_and(|previous| previous.track >= track) {
            return Err(HaveError::Order(index));
        }
        out.push(HaveEntry { track, file_rev });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(byte: u8, file_rev: u32) -> HaveEntry {
        HaveEntry {
            track: [byte; 16],
            file_rev,
        }
    }

    #[test]
    fn round_trips_and_sorts() {
        let bytes = encode(&[entry(3, 1), entry(1, 7), entry(2, 2), entry(1, 7)]);
        assert_eq!(bytes.len(), 3 * RECORD_LEN);
        assert_eq!(
            decode(&bytes).unwrap(),
            vec![entry(1, 7), entry(2, 2), entry(3, 1)]
        );
    }

    #[test]
    fn rejects_bad_length_and_order() {
        assert_eq!(decode(&[0; 21]), Err(HaveError::Length(21)));
        let mut bytes = encode(&[entry(1, 1)]);
        bytes.extend(encode(&[entry(1, 2)]));
        assert_eq!(decode(&bytes), Err(HaveError::Order(1)));
    }
}
