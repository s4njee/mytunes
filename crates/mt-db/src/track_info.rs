//! Desktop Get Info rows and library-only playback options.

use mt_types::TrackId;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use specta::Type;

/// The tags shown in the Get Info editor. Missing values stay distinct from
/// strings entered by the listener, which matters in multi-track editing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Type)]
pub struct InfoTags {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub genre: Option<String>,
    pub composer: Option<String>,
    pub sort_title: Option<String>,
    pub sort_artist: Option<String>,
    pub sort_album: Option<String>,
    pub sort_album_artist: Option<String>,
    pub year: Option<u16>,
    pub track_number: Option<u16>,
    pub track_total: Option<u16>,
    pub disc_number: Option<u16>,
    pub disc_total: Option<u16>,
    pub compilation: bool,
}

/// All data needed to show a Get Info panel without exposing a file handle.
#[derive(Clone, Debug, PartialEq, Serialize, Type)]
pub struct TrackInfo {
    pub id: TrackId,
    pub path: String,
    pub codec: Option<String>,
    #[specta(type = Option<specta_typescript::Number>)]
    pub size_bytes: Option<i64>,
    pub bitrate_kbps: Option<u32>,
    pub sample_rate_hz: Option<u32>,
    #[specta(type = Option<specta_typescript::Number>)]
    pub date_added_ms: Option<i64>,
    pub play_count: u32,
    pub tags: InfoTags,
    /// This file's embedded cover, if any, rather than the shared album cover.
    pub artwork_id: Option<String>,
    pub rating: u8,
    pub track_gain_db: Option<f64>,
    pub album_gain_db: Option<f64>,
    pub remember_position: bool,
    pub skip_when_shuffling: bool,
}

/// Changed library-only playback options. An absent field is deliberately
/// ignored so a batch edit cannot overwrite a mixed value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Type)]
#[serde(default)]
pub struct TrackOptionEdits {
    pub remember_position: Option<bool>,
    pub skip_when_shuffling: Option<bool>,
}

/// Read exactly one library row for Get Info, without opening the media file.
pub fn track_info(db: &Connection, id: &TrackId) -> rusqlite::Result<Option<TrackInfo>> {
    db.prepare_cached(
        "SELECT id, file_path, codec, size_bytes, bitrate, sample_rate, date_added, play_count,
                title, artist, album, album_artist, genre, composer, sort_title, sort_artist,
                sort_album, sort_album_artist, year, track_no, track_total, disc_no, disc_total,
                compilation, CASE WHEN artwork_source_kind < 2 THEN artwork_source_id END,
                rating, replaygain_track_db, replaygain_album_db,
                remember_position, skip_when_shuffling
         FROM tracks WHERE id = ?1",
    )?
    .query_row([&id.0], |row| {
        Ok(TrackInfo {
            id: TrackId(row.get(0)?),
            path: row.get(1)?,
            codec: row.get(2)?,
            size_bytes: row.get(3)?,
            bitrate_kbps: row.get(4)?,
            sample_rate_hz: row.get(5)?,
            date_added_ms: row.get(6)?,
            play_count: row.get(7)?,
            tags: InfoTags {
                title: row.get(8)?,
                artist: row.get(9)?,
                album: row.get(10)?,
                album_artist: row.get(11)?,
                genre: row.get(12)?,
                composer: row.get(13)?,
                sort_title: row.get(14)?,
                sort_artist: row.get(15)?,
                sort_album: row.get(16)?,
                sort_album_artist: row.get(17)?,
                year: row.get(18)?,
                track_number: row.get(19)?,
                track_total: row.get(20)?,
                disc_number: row.get(21)?,
                disc_total: row.get(22)?,
                compilation: row.get(23)?,
            },
            artwork_id: row.get(24)?,
            rating: row.get(25)?,
            track_gain_db: row.get(26)?,
            album_gain_db: row.get(27)?,
            remember_position: row.get(28)?,
            skip_when_shuffling: row.get(29)?,
        })
    })
    .optional()
}

pub(crate) fn apply_options(
    db: &Connection,
    id: &TrackId,
    options: TrackOptionEdits,
) -> rusqlite::Result<()> {
    if options == TrackOptionEdits::default() {
        return Ok(());
    }
    db.execute(
        "UPDATE tracks SET remember_position = coalesce(?2, remember_position),
                skip_when_shuffling = coalesce(?3, skip_when_shuffling),
                resume_position_ms = CASE WHEN ?2 = 0 THEN 0 ELSE resume_position_ms END
         WHERE id = ?1",
        params![id.0, options.remember_position, options.skip_when_shuffling],
    )?;
    Ok(())
}
