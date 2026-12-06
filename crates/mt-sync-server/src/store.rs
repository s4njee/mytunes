//! The server's view of the desktop library (its own SQLite connection).
//!
//! All methods block; call them from `tokio::task::spawn_blocking`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use mt_sync_proto::TrackKey;
use mt_sync_proto::events::{ApplyReport, Event, TrackStats, apply_events};
use mt_sync_proto::have::HaveEntry;
use mt_sync_proto::plan::{LibraryTrack, TrackStatus};
use mt_sync_proto::wire::{PairRequest, WirePlaylist};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::music::{
    DeviceMusic, ManualMusicEdit, ManualTrack, MusicChoice, MusicChoices, MusicEstimate, MusicMode,
    MusicSettings, StorageSnapshot, estimate,
};

const GROUP_ARTIST: &str = "CASE WHEN compilation THEN 'Various Artists'
    ELSE coalesce(nullif(album_artist, ''), nullif(artist, ''), '') END";

/// Store errors.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// Opening the library failed.
    #[error("library: {0}")]
    Open(#[from] mt_db::DbError),
    /// A query failed.
    #[error("query: {0}")]
    Sql(#[from] rusqlite::Error),
    /// The phone is no longer paired.
    #[error("phone not found")]
    DeviceMissing,
    /// Sync selection settings could not be decoded, or exceed valid bounds.
    #[error("invalid music preferences")]
    MusicSettings,
    /// Smart playlist membership could not be evaluated for this sync.
    #[error("smart playlists: {0}")]
    Playlist(#[from] mt_db::playlists::PlaylistError),
    /// Only manually managed phones accept explicit track edits.
    #[error("Switch this phone to Manually manage music before editing its songs.")]
    NotManual,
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

/// A frozen copy of the selection and its desktop objects.
pub struct SyncLibrary {
    /// Saved settings applicable to this device.
    pub settings: MusicSettings,
    /// Rows for the transfer planner.
    pub tracks: Vec<LibraryRow>,
    /// Playlists to publish once the transfer completes. None is manual mode.
    pub playlists: Option<Vec<WirePlaylist>>,
    /// Restrict manual removals to songs this desktop actually delivered.
    pub manual_managed: Option<HashSet<TrackKey>>,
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
        /// Track title and artist, for the desktop's sync view.
        title: Option<String>,
        /// See `title`.
        artist: Option<String>,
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
    "remember_position",
    "skip_when_shuffling",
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
                "SELECT id, name FROM devices WHERE cert_fingerprint = ?1 ORDER BY rowid LIMIT 1",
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

    /// Registers a phone or updates its existing record when it presents the
    /// same certificate on a new QR. Its selection and past sync stay intact.
    ///
    /// # Errors
    ///
    /// [`StoreError::Sql`] on database failure.
    pub fn register_device(
        &self,
        request: &PairRequest,
        fingerprint: &[u8; 32],
        now_ms: i64,
    ) -> Result<Uuid> {
        let mut db = self.db();
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let known_id: Option<String> = tx
            .query_row(
                "SELECT id FROM devices WHERE cert_fingerprint = ?1 ORDER BY rowid LIMIT 1",
                [fingerprint.as_slice()],
                |row| row.get(0),
            )
            .optional()?;
        let id = known_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id).ok())
            .unwrap_or(request.device_id);
        tx.execute(
            "INSERT INTO devices (id, name, model, platform, cert_fingerprint, paired_at, sync_mode)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'all')
             ON CONFLICT (id) DO UPDATE SET name = excluded.name, model = excluded.model,
                 platform = excluded.platform, cert_fingerprint = excluded.cert_fingerprint,
                 paired_at = excluded.paired_at",
            params![
                id.to_string(),
                request.device_name,
                request.model,
                request.platform,
                fingerprint.as_slice(),
                now_ms
            ],
        )?;
        tx.commit()?;
        Ok(id)
    }

    /// Preferences and planner rows from the same library read.
    ///
    /// # Errors
    ///
    /// Missing phone, invalid preferences, or a library query failure.
    pub fn library(&self, device: Uuid) -> Result<SyncLibrary> {
        let mut db = self.db();
        let read = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let settings = read_music(&read, device)?;
        if settings.mode != MusicMode::Manual {
            mt_db::playlists::refresh_live_sources(&read)?;
        }
        let tracks = library_for_music(&read, device, &settings)?;
        let playlists = playlist_manifest(&read, &settings)?;
        let manual_managed = if settings.mode == MusicMode::Manual {
            let ids = read
                .prepare_cached("SELECT track_id FROM device_tracks WHERE device_id = ?1")?
                .query_map([device.to_string()], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Some(
                ids.iter()
                    .filter_map(|id| Uuid::parse_str(id).ok().map(|id| *id.as_bytes()))
                    .collect(),
            )
        } else {
            None
        };
        read.commit()?;
        Ok(SyncLibrary {
            settings,
            tracks,
            playlists,
            manual_managed,
        })
    }

    /// Music preferences for a paired phone.
    ///
    /// # Errors
    ///
    /// Missing phone, invalid preferences, or a library query failure.
    pub fn music_settings(&self, device: Uuid) -> Result<MusicSettings> {
        read_music(&self.db(), device)
    }

    /// Gets the Music tab from a consistent snapshot.
    ///
    /// # Errors
    ///
    /// Missing phone, invalid preferences, or a library query failure.
    pub fn device_music(&self, device: Uuid) -> Result<DeviceMusic> {
        let mut db = self.db();
        let read = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let settings = read_music(&read, device)?;
        if settings.mode == MusicMode::Selected && !settings.playlists.is_empty() {
            mt_db::playlists::refresh_live_sources(&read)?;
        }
        let result = DeviceMusic {
            choices: music_choices(&read)?,
            estimate: music_estimate(&read, device, &settings)?,
            settings,
        };
        read.commit()?;
        Ok(result)
    }

    /// Reads the current music policy and projects the saved selection.
    ///
    /// # Errors
    ///
    /// Missing phone or unreadable library/settings.
    pub fn estimate_music(&self, device: Uuid) -> Result<(MusicSettings, Option<MusicEstimate>)> {
        let mut db = self.db();
        let read = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let settings = read_music(&read, device)?;
        if settings.mode == MusicMode::Selected && !settings.playlists.is_empty() {
            mt_db::playlists::refresh_live_sources(&read)?;
        }
        let estimate = music_estimate(&read, device, &settings)?;
        read.commit()?;
        Ok((settings, estimate))
    }

    /// Saves the preferences and returns their new projective estimate.
    ///
    /// # Errors
    ///
    /// Missing phone, invalid preferences, or a library write failure.
    pub fn save_music(
        &self,
        device: Uuid,
        mut settings: MusicSettings,
    ) -> Result<Option<MusicEstimate>> {
        settings.normalize();
        let reserve = i64::try_from(settings.reserve_bytes.unwrap_or(0))
            .map_err(|_| StoreError::MusicSettings)?;
        let json = serde_json::to_string(&settings).map_err(|_| StoreError::MusicSettings)?;
        let mut db = self.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let previous = read_music(&tx, device)?.mode;
        if tx.execute(
            "UPDATE devices SET sync_mode = ?2, sync_selection = ?3, reserve_free_bytes = ?4 WHERE id = ?1",
            params![device.to_string(), settings.mode.key(), json, reserve],
        )? != 1 {
            return Err(StoreError::DeviceMissing);
        }
        if previous != settings.mode
            && (previous == MusicMode::Manual || settings.mode == MusicMode::Manual)
        {
            tx.execute(
                "DELETE FROM device_manual_tracks WHERE device_id = ?1",
                [device.to_string()],
            )?;
            if settings.mode == MusicMode::Manual {
                tx.execute(
                    "INSERT INTO device_manual_tracks (device_id, track_id)
                    SELECT device_id, track_id FROM device_tracks WHERE device_id = ?1",
                    [device.to_string()],
                )?;
            }
        }
        if settings.mode == MusicMode::Selected && !settings.playlists.is_empty() {
            mt_db::playlists::refresh_live_sources(&tx)?;
        }
        let estimate = music_estimate(&tx, device, &settings)?;
        tx.commit()?;
        Ok(estimate)
    }

    /// Read the requested manual list, including songs waiting for sync.
    pub fn manual_tracks(&self, device: Uuid) -> Result<Vec<ManualTrack>> {
        manual_tracks(&self.db(), device)
    }

    /// Change the requested list without touching the phone or desktop files.
    pub fn edit_manual_tracks(
        &self,
        device: Uuid,
        edit: ManualMusicEdit,
    ) -> Result<Vec<ManualTrack>> {
        let mut db = self.db();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if read_music(&tx, device)?.mode != MusicMode::Manual {
            return Err(StoreError::NotManual);
        }
        let id = device.to_string();
        match edit {
            ManualMusicEdit::AddTracks { ids } => {
                let encoded = serde_json::to_string(&ids).map_err(|_| StoreError::MusicSettings)?;
                tx.execute("INSERT OR IGNORE INTO device_manual_tracks (device_id, track_id)
                   SELECT ?1, tracks.id FROM tracks JOIN json_each(?2) chosen ON tracks.id = chosen.value", params![id, encoded])?;
            }
            ManualMusicEdit::AddPlaylist { id: playlist } => {
                mt_db::playlists::refresh_live_sources(&tx)?;
                tx.execute(
                    "INSERT OR IGNORE INTO device_manual_tracks (device_id, track_id)
                   SELECT DISTINCT ?1, track_id FROM playlist_items WHERE playlist_id = ?2",
                    params![id, playlist],
                )?;
            }
            ManualMusicEdit::RemoveTracks { ids } => {
                let encoded = serde_json::to_string(&ids).map_err(|_| StoreError::MusicSettings)?;
                tx.execute("DELETE FROM device_manual_tracks WHERE device_id = ?1 AND track_id IN (SELECT value FROM json_each(?2))", params![id, encoded])?;
            }
        }
        let rows = manual_tracks(&tx, device)?;
        tx.commit()?;
        Ok(rows)
    }

    /// Resolves a file by track id and revision. Ids come from the request, so
    /// they're only ever used as SQL parameters, never as paths.
    ///
    /// # Errors
    ///
    /// [`StoreError::Sql`] on database failure.
    pub fn file(&self, track: &str, file_rev: u32) -> Result<FileLookup> {
        /// Path, revision, size, blake3, the missing flag, title and artist of one track.
        type FileRow = (
            String,
            i64,
            Option<i64>,
            Option<Vec<u8>>,
            bool,
            Option<String>,
            Option<String>,
        );
        let row: Option<FileRow> = self
            .db()
            .query_row(
                "SELECT file_path, file_rev, size_bytes, file_hash, missing, title,
                        coalesce(nullif(artist, ''), nullif(album_artist, ''))
                 FROM tracks WHERE id = ?1",
                [track],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                    ))
                },
            )
            .optional()?;
        Ok(match row {
            Some((_, rev, ..)) if i64::from(file_rev) != rev => FileLookup::WrongRevision,
            Some((path, _, Some(size), Some(hash), false, title, artist))
                if hash.len() == 32 && size >= 0 =>
            {
                FileLookup::Found {
                    path: PathBuf::from(path),
                    size: size as u64,
                    hash_hex: crate::identity::hex(&hash),
                    title,
                    artist,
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

    /// Stores the real on-device figures together when a sync begins, even
    /// if copying never reaches commit.
    ///
    /// # Errors
    ///
    /// [`StoreError::Sql`] on database failure.
    pub fn report_storage(
        &self,
        device: Uuid,
        capacity: i64,
        free: i64,
        audio: Option<i64>,
        reserve: i64,
    ) -> Result<()> {
        self.db().execute(
            "UPDATE devices SET capacity_bytes = ?2, free_bytes = ?3,
             audio_bytes = ?4, reported_reserve_bytes = ?5 WHERE id = ?1",
            params![device.to_string(), capacity, free, audio, reserve],
        )?;
        Ok(())
    }

    /// Finishes a sync: forgets removed tracks and records when it finished.
    ///
    /// # Errors
    ///
    /// [`StoreError::Sql`] on database failure.
    pub fn finish_sync(&self, device: Uuid, removed: &[String], now_ms: i64) -> Result<()> {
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
            "UPDATE devices SET last_sync_at = ?2 WHERE id = ?1",
            params![device.to_string(), now_ms],
        )?;
        tx.commit()?;
        Ok(())
    }
}

fn playlist_manifest(
    db: &Connection,
    settings: &MusicSettings,
) -> Result<Option<Vec<WirePlaylist>>> {
    if settings.mode == MusicMode::Manual {
        return Ok(None);
    }
    let mut entries = db
        .prepare(
            "SELECT id, name, kind, parent_id, sort_order FROM playlists
         ORDER BY sort_order, name COLLATE NOCASE, id",
        )?
        .query_map([], |row| {
            Ok(WirePlaylist {
                id: row.get(0)?,
                name: row.get(1)?,
                kind: row.get(2)?,
                parent_id: row.get(3)?,
                sort_order: row.get(4)?,
                tracks: Vec::new(),
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let parents: HashMap<String, Option<String>> = entries
        .iter()
        .filter(|playlist| playlist.kind == "folder")
        .map(|playlist| (playlist.id.clone(), playlist.parent_id.clone()))
        .collect();

    // Include the ancestors of chosen playlists, but not their unchosen
    // siblings. Folder selectors are reserved for desktop use.
    let mut chosen = HashSet::new();
    if settings.mode == MusicMode::Selected {
        let selected: HashSet<_> = settings.playlists.iter().map(String::as_str).collect();
        for playlist in entries
            .iter()
            .filter(|p| p.kind != "folder" && selected.contains(p.id.as_str()))
        {
            chosen.insert(playlist.id.clone());
            let mut ancestor = playlist.parent_id.as_deref();
            while let Some(folder) = ancestor {
                let Some(parent) = parents.get(folder) else {
                    break;
                };
                if !chosen.insert(folder.to_owned()) {
                    break;
                }
                ancestor = parent.as_deref();
            }
        }
        entries.retain(|p| chosen.contains(&p.id));
    }
    let mut contents = db.prepare_cached(
        "SELECT track_id FROM playlist_items WHERE playlist_id = ?1 ORDER BY position",
    )?;
    for entry in &mut entries {
        // A malformed desktop parent chain must not build a loop on the Pod.
        let mut seen = HashSet::from([entry.id.as_str()]);
        let mut ancestor = entry.parent_id.as_deref();
        let mut valid = true;
        while let Some(folder) = ancestor {
            let Some(parent) = parents.get(folder) else {
                valid = false;
                break;
            };
            if !seen.insert(folder) {
                valid = false;
                break;
            }
            ancestor = parent.as_deref();
        }
        if !valid {
            entry.parent_id = None;
        }
        if entry.kind != "folder" {
            entry.tracks = contents
                .query_map([&entry.id], |row| row.get::<_, String>(0))?
                .filter_map(|track| match track {
                    Ok(id) => Uuid::parse_str(&id).ok().map(Ok),
                    Err(error) => Some(Err(error)),
                })
                .collect::<rusqlite::Result<_>>()?;
        }
    }
    Ok(Some(entries))
}

fn read_music(db: &Connection, id: Uuid) -> Result<MusicSettings> {
    let (mode, json, reserve): (String, Option<String>, i64) = db
        .query_row(
            "SELECT sync_mode, sync_selection, reserve_free_bytes FROM devices WHERE id = ?1",
            [id.to_string()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?
        .ok_or(StoreError::DeviceMissing)?;
    let mut settings: MusicSettings = match json.as_deref() {
        None | Some("null") => MusicSettings::default(),
        Some(raw) => serde_json::from_str(raw).map_err(|_| StoreError::MusicSettings)?,
    };
    settings.mode = match mode.as_str() {
        "all" => MusicMode::All,
        "selected" => MusicMode::Selected,
        "manual" => MusicMode::Manual,
        _ => return Err(StoreError::MusicSettings),
    };
    if settings.reserve_bytes.is_none() && reserve > 0 {
        settings.reserve_bytes = Some(reserve as u64);
    }
    Ok(settings)
}

fn album_key(artist: &str, title: &str, year: Option<i64>, compilation: bool) -> String {
    // Escaped components don't collide, while tag text still sorts before the
    // year and compilation tie-breakers in the transfer planner.
    serde_json::json!([artist, title, year, compilation]).to_string()
}

fn music_choices(db: &Connection) -> Result<MusicChoices> {
    let labels = |sql: &str| -> rusqlite::Result<Vec<MusicChoice>> {
        db.prepare(sql)?
            .query_map([], |row| {
                let label: String = row.get(0)?;
                Ok(MusicChoice {
                    id: label.clone(),
                    label,
                })
            })?
            .collect()
    };
    let playlists = db.prepare(
        "SELECT id, name FROM playlists WHERE kind <> 'folder' ORDER BY name COLLATE NOCASE, id"
    )?.query_map([], |row| Ok(MusicChoice { id: row.get(0)?, label: row.get(1)? }))?
        .collect::<rusqlite::Result<_>>()?;
    let albums = db
        .prepare(&format!(
            "SELECT DISTINCT {GROUP_ARTIST} AS group_artist, album, year, compilation
         FROM tracks WHERE trim(album) <> ''
         ORDER BY album COLLATE NOCASE, group_artist COLLATE NOCASE, year, compilation"
        ))?
        .query_map([], |row| {
            let artist: String = row.get(0)?;
            let title: String = row.get(1)?;
            let year: Option<i64> = row.get(2)?;
            let compilation: bool = row.get(3)?;
            let mut label = title.clone();
            if !artist.is_empty() {
                label.push_str(&format!(" — {artist}"));
            }
            if let Some(year) = year {
                label.push_str(&format!(" ({year})"));
            }
            Ok(MusicChoice {
                id: album_key(&artist, &title, year, compilation),
                label,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let artists = labels(
        "SELECT DISTINCT artist FROM tracks WHERE trim(artist) <> '' ORDER BY artist COLLATE NOCASE, artist",
    )?;
    let genres = labels(
        "SELECT DISTINCT genre FROM tracks WHERE trim(genre) <> '' ORDER BY genre COLLATE NOCASE, genre",
    )?;
    Ok(MusicChoices {
        playlists,
        artists,
        albums,
        genres,
    })
}

fn music_estimate(
    db: &Connection,
    device: Uuid,
    settings: &MusicSettings,
) -> Result<Option<MusicEstimate>> {
    let report: (Option<i64>, Option<i64>, Option<i64>, Option<i64>) = db.query_row(
        "SELECT capacity_bytes, free_bytes, audio_bytes, reported_reserve_bytes FROM devices WHERE id = ?1",
        [device.to_string()],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
    )?;
    let (Some(capacity), Some(free), audio, reserve) = report else {
        return Ok(None);
    };
    if capacity <= 0 {
        return Ok(None);
    }
    let rows = library_for_music(db, device, settings)?;
    let available = rows.into_iter().map(|row| row.track).collect::<Vec<_>>();
    let stored = db
        .prepare("SELECT track_id, file_rev FROM device_tracks WHERE device_id = ?1")?
        .query_map([device.to_string()], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let have: Vec<_> = stored
        .into_iter()
        .filter_map(|(id, revision)| {
            Some(HaveEntry {
                track: *Uuid::parse_str(&id).ok()?.as_bytes(),
                file_rev: u32::try_from(revision).ok()?,
            })
        })
        .collect();
    let capacity = capacity as u64;
    let free = free.clamp(0, capacity as i64) as u64;
    let audio = audio
        .map_or_else(
            || {
                let revisions: HashMap<_, _> = have
                    .iter()
                    .map(|entry| (entry.track, entry.file_rev))
                    .collect();
                available
                    .iter()
                    .filter(|row| revisions.get(&row.track) == Some(&row.file_rev))
                    .fold(0u64, |size, row| size.saturating_add(row.size))
            },
            |bytes| bytes.max(0) as u64,
        )
        .min(capacity - free);
    let reserve = reserve.map_or(1_000_000_000u64.min(capacity / 10), |bytes| {
        bytes.max(0) as u64
    });
    Ok(Some(estimate(
        &available,
        settings,
        have,
        StorageSnapshot {
            capacity,
            free,
            audio,
            reserve,
        },
    )))
}

fn manual_tracks(db: &Connection, device: Uuid) -> Result<Vec<ManualTrack>> {
    Ok(db.prepare_cached("SELECT t.id, t.title, t.artist, t.album,
                  coalesce(sent.file_rev = t.file_rev, 0), t.missing
           FROM device_manual_tracks requested JOIN tracks t ON t.id = requested.track_id
           LEFT JOIN device_tracks sent ON sent.device_id = requested.device_id AND sent.track_id = t.id
           WHERE requested.device_id = ?1 ORDER BY t.title COLLATE mytunes_unicode_v1, t.id")?
        .query_map([device.to_string()], |row| Ok(ManualTrack {id: row.get(0)?, title: row.get(1)?, artist: row.get(2)?, album: row.get(3)?, installed: row.get(4)?, missing: row.get(5)?}))?
        .collect::<rusqlite::Result<_>>()?)
}

fn library_for_music(
    db: &Connection,
    device: Uuid,
    settings: &MusicSettings,
) -> Result<Vec<LibraryRow>> {
    let playlist_ids =
        serde_json::to_string(&settings.playlists).map_err(|_| StoreError::MusicSettings)?;
    let members: HashSet<String> =
        if settings.mode == MusicMode::Selected && !settings.playlists.is_empty() {
            let mut query = db.prepare(
                "SELECT DISTINCT items.track_id FROM playlist_items items
                 JOIN json_each(?1) chosen ON chosen.value = items.playlist_id",
            )?;
            query
                .query_map([playlist_ids], |row| row.get(0))?
                .collect::<std::result::Result<_, _>>()?
        } else if settings.mode == MusicMode::Manual {
            db.prepare_cached("SELECT track_id FROM device_manual_tracks WHERE device_id = ?1")?
                .query_map([device.to_string()], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?
        } else {
            HashSet::new()
        };
    let artists: HashSet<&str> = settings.artists.iter().map(String::as_str).collect();
    let albums: HashSet<&str> = settings.albums.iter().map(String::as_str).collect();
    let genres: HashSet<&str> = settings.genres.iter().map(String::as_str).collect();
    let mut statement = db.prepare(&format!(
        "SELECT id, file_rev, size_bytes, file_hash, file_path, missing, checked,
                    {GROUP_ARTIST}, album, disc_no, track_no, artwork_id,
                    artist, genre, year, compilation FROM tracks"
    ))?;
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
        let credited_artist: Option<String> = r.get(12)?;
        let genre: Option<String> = r.get(13)?;
        let year: Option<i64> = r.get(14)?;
        let compilation: bool = r.get(15)?;
        Ok((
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
            credited_artist,
            genre,
            year,
            compilation,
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
            credited_artist,
            genre,
            year,
            compilation,
        ) = row?;
        let Ok(uuid) = Uuid::parse_str(&id) else {
            continue;
        };
        let hash_ok = hash.as_ref().is_some_and(|h| h.len() == 32);
        let album_id = album
            .as_deref()
            .filter(|name| !name.trim().is_empty())
            .map(|album| album_key(&artist, album, year, compilation));
        let selected = (settings.mode == MusicMode::Manual || !settings.only_checked || checked)
            && match settings.mode {
                MusicMode::All => true,
                MusicMode::Selected => {
                    members.contains(&id)
                        || credited_artist
                            .as_deref()
                            .is_some_and(|artist| artists.contains(artist))
                        || album_id.as_deref().is_some_and(|id| albums.contains(id))
                        || genre.as_deref().is_some_and(|genre| genres.contains(genre))
                }
                MusicMode::Manual => members.contains(&id),
            };
        let album_key = album_id.unwrap_or_else(|| format!("single:{id}"));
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
                selected,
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
