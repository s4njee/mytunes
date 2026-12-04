//! The server's view of the desktop library (its own SQLite connection).
//!
//! All methods block; call them from `tokio::task::spawn_blocking`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use mt_sync_proto::TrackKey;
use mt_sync_proto::events::{ApplyReport, Event, TrackStats, apply_events};
use mt_sync_proto::plan::{LibraryTrack, TrackStatus};
use mt_sync_proto::wire::PairRequest;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Map, Value};
use uuid::Uuid;

/// Store errors.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// Opening the library failed.
    #[error("library: {0}")]
    Open(#[from] mt_db::DbError),
    /// A query failed.
    #[error("query: {0}")]
    Sql(#[from] rusqlite::Error),
}

type Result<T> = std::result::Result<T, StoreError>;

/// A paired phone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Device {
    /// Device id.
    pub id: Uuid,
    /// Owner-visible name.
    pub name: String,
}

/// One library track with the fields sync needs.
#[derive(Debug, Clone)]
pub struct LibraryRow {
    /// Planner input.
    pub track: LibraryTrack,
    /// Track id string as stored.
    pub id: String,
    /// blake3 of the file, hex (empty if not hashed yet).
    pub hash_hex: String,
    /// Lowercase file extension.
    pub extension: String,
    /// Artwork id, if any.
    pub artwork_id: Option<String>,
}

/// Result of looking up a file to serve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileLookup {
    /// Serve this path; the file has this size and blake3 hex.
    Found {
        /// Path on disk.
        path: PathBuf,
        /// Size in bytes.
        size: u64,
        /// blake3 hex.
        hash_hex: String,
    },
    /// The track exists at a different revision.
    WrongRevision,
    /// Unknown track or no usable file.
    Missing,
}

/// Desktop library access for the sync server.
pub struct DesktopStore {
    db: Mutex<Connection>,
}

const TRACK_METADATA_COLUMNS: &[&str] = &[
    "codec",
    "sample_rate",
    "bit_depth",
    "bitrate",
    "channels",
    "duration_ms",
    "title",
    "artist",
    "album_artist",
    "album",
    "composer",
    "genre",
    "year",
    "track_no",
    "track_total",
    "disc_no",
    "disc_total",
    "compilation",
    "rating",
    "rating_updated_at",
    "play_count",
    "skip_count",
    "last_played_at",
    "date_added",
    "replaygain_track_db",
    "replaygain_album_db",
    "artwork_id",
];

impl DesktopStore {
    /// Opens the desktop library at `path`.
    ///
    /// # Errors
    ///
    /// [`StoreError::Open`] if the database can't be opened or migrated.
    pub fn open(path: &Path) -> Result<Self> {
        Ok(Self {
            db: Mutex::new(mt_db::open_desktop(path)?),
        })
    }

    fn db(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.db
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The library's stable id, created on first use and kept in `settings`.
    ///
    /// # Errors
    ///
    /// [`StoreError::Sql`] on database failure.
    pub fn library_id(&self) -> Result<Uuid> {
        let db = self.db();
        let stored: Option<String> = db
            .query_row(
                "SELECT value FROM settings WHERE key = 'sync.library_id'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(id) = stored.and_then(|v| serde_json::from_str::<Uuid>(&v).ok()) {
            return Ok(id);
        }
        let id = Uuid::new_v4();
        db.execute(
            "INSERT OR REPLACE INTO settings (key, value) VALUES ('sync.library_id', ?1)",
            [Value::String(id.to_string()).to_string()],
        )?;
        Ok(id)
    }

    /// Finds the paired device that owns a client certificate fingerprint.
    ///
    /// # Errors
    ///
    /// [`StoreError::Sql`] on database failure.
    pub fn device_by_fingerprint(&self, fingerprint: &[u8; 32]) -> Result<Option<Device>> {
        let row: Option<(String, String)> = self
            .db()
            .query_row(
                "SELECT id, name FROM devices WHERE cert_fingerprint = ?1",
                [fingerprint.as_slice()],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?;
        Ok(row.and_then(|(id, name)| {
            Some(Device {
                id: Uuid::parse_str(&id).ok()?,
                name,
            })
        }))
    }

    /// Registers a phone, or re-registers it with a new certificate.
    ///
    /// # Errors
    ///
    /// [`StoreError::Sql`] on database failure.
    pub fn register_device(
        &self,
        request: &PairRequest,
        fingerprint: &[u8; 32],
        now_ms: i64,
    ) -> Result<()> {
        self.db().execute(
            "INSERT INTO devices (id, name, model, platform, cert_fingerprint, paired_at, sync_mode)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'all')
             ON CONFLICT (id) DO UPDATE SET name = excluded.name, model = excluded.model,
                 platform = excluded.platform, cert_fingerprint = excluded.cert_fingerprint,
                 paired_at = excluded.paired_at",
            params![
                request.device_id.to_string(),
                request.device_name,
                request.model,
                request.platform,
                fingerprint.as_slice(),
                now_ms
            ],
        )?;
        Ok(())
    }

    /// Every library track, marked selected per the device's sync settings.
    ///
    /// Sync mode `all` selects checked tracks. Files flagged missing, or not yet
    /// hashed, are reported as incomplete so the planner never sends them.
    ///
    /// # Errors
    ///
    /// [`StoreError::Sql`] on database failure.
    pub fn library(&self, device: Uuid) -> Result<Vec<LibraryRow>> {
        let db = self.db();
        let mode: Option<String> = db
            .query_row(
                "SELECT sync_mode FROM devices WHERE id = ?1",
                [device.to_string()],
                |r| r.get(0),
            )
            .optional()?;
        let all = mode.as_deref() == Some("all");
        let mut statement = db.prepare(
            "SELECT id, file_rev, size_bytes, file_hash, file_path, missing, checked,
                    CASE WHEN compilation THEN 'Various Artists'
                         ELSE coalesce(nullif(album_artist, ''), nullif(artist, ''), '') END,
                    album, disc_no, track_no, artwork_id
             FROM tracks",
        )?;
        let rows = statement.query_map([], |r| {
            let id: String = r.get(0)?;
            let file_rev: i64 = r.get(1)?;
            let size: Option<i64> = r.get(2)?;
            let hash: Option<Vec<u8>> = r.get(3)?;
            let path: String = r.get(4)?;
            let missing: bool = r.get(5)?;
            let checked: bool = r.get(6)?;
            let artist: String = r.get(7)?;
            let album: Option<String> = r.get(8)?;
            let disc: Option<i64> = r.get(9)?;
            let track_no: Option<i64> = r.get(10)?;
            let artwork_id: Option<String> = r.get(11)?;
            Ok((
                id, file_rev, size, hash, path, missing, checked, artist, album, disc, track_no,
                artwork_id,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (
                id,
                file_rev,
                size,
                hash,
                path,
                missing,
                checked,
                artist,
                album,
                disc,
                track_no,
                artwork_id,
            ) = row?;
            let Ok(uuid) = Uuid::parse_str(&id) else {
                continue;
            };
            let hash_ok = hash.as_ref().is_some_and(|h| h.len() == 32);
            let album_key = match album.filter(|a| !a.trim().is_empty()) {
                Some(album) => format!("{artist}\u{1f}{album}"),
                None => format!("\u{1f}single\u{1f}{id}"),
            };
            let extension = Path::new(&path)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("bin")
                .to_ascii_lowercase();
            out.push(LibraryRow {
                track: LibraryTrack {
                    track: *uuid.as_bytes(),
                    file_rev: u32::try_from(file_rev).unwrap_or(u32::MAX),
                    size: size.and_then(|s| u64::try_from(s).ok()).unwrap_or(0),
                    selected: all && checked,
                    status: if missing || !hash_ok {
                        TrackStatus::Incomplete
                    } else {
                        TrackStatus::Ok
                    },
                    album_key,
                    priority: 0,
                    disc: disc.and_then(|d| u32::try_from(d).ok()).unwrap_or(0),
                    track_no: track_no.and_then(|t| u32::try_from(t).ok()).unwrap_or(0),
                    content: hash.as_deref().and_then(|h| <[u8; 32]>::try_from(h).ok()),
                },
                hash_hex: hash.map(|h| crate::identity::hex(&h)).unwrap_or_default(),
                extension,
                id,
                artwork_id,
            });
        }
        Ok(out)
    }

    /// Resolves a file by track id and revision. Ids come from the request, so
    /// they're only ever used as SQL parameters, never as paths.
    ///
    /// # Errors
    ///
    /// [`StoreError::Sql`] on database failure.
    pub fn file(&self, track: &str, file_rev: u32) -> Result<FileLookup> {
        /// Path, revision, size, blake3 and the missing flag of one track.
        type FileRow = (String, i64, Option<i64>, Option<Vec<u8>>, bool);
        let row: Option<FileRow> = self
            .db()
            .query_row(
                "SELECT file_path, file_rev, size_bytes, file_hash, missing FROM tracks WHERE id = ?1",
                [track],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?;
        Ok(match row {
            Some((_, rev, ..)) if i64::from(file_rev) != rev => FileLookup::WrongRevision,
            Some((path, _, Some(size), Some(hash), false)) if hash.len() == 32 && size >= 0 => {
                FileLookup::Found {
                    path: PathBuf::from(path),
                    size: size as u64,
                    hash_hex: crate::identity::hex(&hash),
                }
            }
            _ => FileLookup::Missing,
        })
    }

    /// Device `tracks` rows (as JSON objects) for these track ids, in order.
    /// `rel_paths` gives each track's location on the phone.
    ///
    /// # Errors
    ///
    /// [`StoreError::Sql`] on database failure.
    pub fn metadata_rows(
        &self,
        ids: &[String],
        rel_paths: &HashMap<String, (String, u32, u64)>,
    ) -> Result<Vec<Value>> {
        let db = self.db();
        let sql = format!(
            "SELECT {} FROM tracks WHERE id = ?1",
            TRACK_METADATA_COLUMNS.join(", ")
        );
        let mut statement = db.prepare_cached(&sql)?;
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            let Some((rel_path, file_rev, size)) = rel_paths.get(id) else {
                continue;
            };
            let row = statement
                .query_row([id], |r| {
                    let mut object = Map::new();
                    object.insert("id".into(), Value::String(id.clone()));
                    object.insert("rel_path".into(), Value::String(rel_path.clone()));
                    object.insert("file_rev".into(), Value::from(*file_rev));
                    object.insert("size_bytes".into(), Value::from(*size));
                    for (index, column) in TRACK_METADATA_COLUMNS.iter().enumerate() {
                        let value = match r.get_ref(index)? {
                            rusqlite::types::ValueRef::Null => Value::Null,
                            rusqlite::types::ValueRef::Integer(i) => Value::from(i),
                            rusqlite::types::ValueRef::Real(f) => Value::from(f),
                            rusqlite::types::ValueRef::Text(t) => {
                                Value::String(String::from_utf8_lossy(t).into_owned())
                            }
                            rusqlite::types::ValueRef::Blob(_) => Value::Null,
                        };
                        object.insert((*column).to_owned(), value);
                    }
                    Ok(Value::Object(object))
                })
                .optional()?;
            if let Some(row) = row {
                out.push(row);
            }
        }
        Ok(out)
    }

    /// Both thumbnail sizes of an artwork id.
    ///
    /// # Errors
    ///
    /// [`StoreError::Sql`] on database failure.
    pub fn artwork(&self, id: &str) -> Result<Option<(Vec<u8>, Vec<u8>)>> {
        Ok(self
            .db()
            .query_row(
                "SELECT thumb_300, thumb_600 FROM artwork WHERE id = ?1",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?)
    }

    /// Applies phone events in one transaction (statistics plus `applied_events`).
    ///
    /// # Errors
    ///
    /// [`StoreError::Sql`] on database failure; nothing is applied then.
    pub fn apply_events(&self, device: Uuid, events: &[Event]) -> Result<ApplyReport> {
        let mut db = self.db();
        let tx = db.transaction()?;
        let device_id = device.to_string();
        let mut applied: HashSet<[u8; 16]> = HashSet::new();
        {
            let mut seen = tx.prepare_cached(
                "SELECT 1 FROM applied_events WHERE device_id = ?1 AND event_id = ?2",
            )?;
            for event in events {
                if seen.exists(params![device_id, Uuid::from_bytes(event.id).to_string()])? {
                    applied.insert(event.id);
                }
            }
        }
        let mut tracks: HashSet<TrackKey> = HashSet::new();
        for event in events {
            if let mt_sync_proto::events::EventKind::Play { track }
            | mt_sync_proto::events::EventKind::Skip { track }
            | mt_sync_proto::events::EventKind::Rating { track, .. } = &event.kind
            {
                tracks.insert(*track);
            }
        }
        let mut stats: HashMap<TrackKey, TrackStats> = HashMap::new();
        {
            let mut load = tx.prepare_cached(
                "SELECT play_count, skip_count, last_played_at, rating, rating_updated_at FROM tracks WHERE id = ?1",
            )?;
            for track in &tracks {
                let id = Uuid::from_bytes(*track).to_string();
                if let Some(s) = load
                    .query_row([&id], |r| {
                        Ok(TrackStats {
                            play_count: r.get::<_, i64>(0)?.max(0) as u64,
                            skip_count: r.get::<_, i64>(1)?.max(0) as u64,
                            last_played_at: r.get(2)?,
                            rating: r.get::<_, i64>(3)?.clamp(0, 100) as u8,
                            rating_stamp: r.get::<_, Option<i64>>(4)?.map(|ts| (ts, [0; 16])),
                        })
                    })
                    .optional()?
                {
                    stats.insert(*track, s);
                }
            }
        }
        let report = apply_events(&mut stats, &mut applied, events);
        {
            let mut save = tx.prepare_cached(
                "UPDATE tracks SET play_count = ?2, skip_count = ?3, last_played_at = ?4, rating = ?5,
                        rating_updated_at = ?6 WHERE id = ?1",
            )?;
            for (track, s) in &stats {
                save.execute(params![
                    Uuid::from_bytes(*track).to_string(),
                    s.play_count as i64,
                    s.skip_count as i64,
                    s.last_played_at,
                    i64::from(s.rating),
                    s.rating_stamp.map(|(ts, _)| ts)
                ])?;
            }
            let mut mark = tx.prepare_cached(
                "INSERT OR IGNORE INTO applied_events (device_id, event_id) VALUES (?1, ?2)",
            )?;
            for id in &report.newly_applied {
                mark.execute(params![device_id, Uuid::from_bytes(*id).to_string()])?;
            }
            for (otg_id, items) in &report.on_the_go {
                let playlist = Uuid::from_bytes(*otg_id).to_string();
                let number: i64 = tx.query_row(
                    "SELECT count(*) + 1 FROM playlists WHERE kind = 'otg'",
                    [],
                    |r| r.get(0),
                )?;
                tx.execute(
                    "INSERT INTO playlists (id, name, kind) VALUES (?1, ?2, 'otg') ON CONFLICT (id) DO NOTHING",
                    params![playlist, format!("On-The-Go {number}")],
                )?;
                tx.execute(
                    "DELETE FROM playlist_items WHERE playlist_id = ?1",
                    [&playlist],
                )?;
                let mut position = 0i64;
                for item in items {
                    let id = Uuid::from_bytes(*item).to_string();
                    let exists: bool = tx.query_row(
                        "SELECT EXISTS(SELECT 1 FROM tracks WHERE id = ?1)",
                        [&id],
                        |r| r.get(0),
                    )?;
                    if exists {
                        tx.execute(
                            "INSERT INTO playlist_items (playlist_id, position, track_id) VALUES (?1, ?2, ?3)",
                            params![playlist, position, id],
                        )?;
                        position += 1;
                    }
                }
            }
        }
        tx.commit()?;
        Ok(report)
    }

    /// Records tracks the phone now holds (after a published batch).
    ///
    /// # Errors
    ///
    /// [`StoreError::Sql`] on database failure.
    pub fn record_tracks(&self, device: Uuid, tracks: &[(String, u32)], now_ms: i64) -> Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        {
            let mut upsert = tx.prepare_cached(
                "INSERT INTO device_tracks (device_id, track_id, file_rev, synced_at) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (device_id, track_id) DO UPDATE SET file_rev = excluded.file_rev, synced_at = excluded.synced_at",
            )?;
            for (track, file_rev) in tracks {
                upsert.execute(params![
                    device.to_string(),
                    track,
                    i64::from(*file_rev),
                    now_ms
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Finishes a sync: forgets removed tracks and records the phone's storage.
    ///
    /// # Errors
    ///
    /// [`StoreError::Sql`] on database failure.
    pub fn finish_sync(
        &self,
        device: Uuid,
        removed: &[String],
        free_bytes: u64,
        capacity_bytes: u64,
        now_ms: i64,
    ) -> Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        {
            let mut forget = tx.prepare_cached(
                "DELETE FROM device_tracks WHERE device_id = ?1 AND track_id = ?2",
            )?;
            for track in removed {
                forget.execute(params![device.to_string(), track])?;
            }
        }
        tx.execute(
            "UPDATE devices SET last_sync_at = ?2, free_bytes = ?3, capacity_bytes = ?4 WHERE id = ?1",
            params![device.to_string(), now_ms, free_bytes as i64, capacity_bytes as i64],
        )?;
        tx.commit()?;
        Ok(())
    }
}
