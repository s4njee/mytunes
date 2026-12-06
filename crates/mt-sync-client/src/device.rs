//! The phone's side of a sync (E9.S3): reads and writes the device library.
//!
//! [`sync_device`] runs one whole session against a paired desktop:
//!
//! 1. send the have-list and unacknowledged play/skip/rating/On-The-Go events;
//! 2. fetch the plan and **stage** incoming metadata without changing visible tracks,
//!    with rows for tracks not yet downloaded kept invisible in
//!    `sync_staged_tracks`;
//! 3. download and verify new media. A wholly new album can become visible
//!    immediately, but anything replacing old tracks stays staged;
//! 4. make replacements, metadata changes and removals visible atomically,
//!    commit with the desktop and clean up unreferenced media.
//!
//! Interrupting at any point (crash, cancel, network loss) leaves `tracks` a set
//! of complete, playable albums. The next sync resumes: verified files and
//! partial downloads are reused, published albums aren't planned again.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use mt_db::device::DeviceStore;
use mt_sync_proto::have::HaveEntry;
use mt_sync_proto::wire::{
    BeginRequest, EventPayload, PlanResponse, WireBatch, WireEvent, WirePlaylist,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;
use uuid::Uuid;

use crate::{SyncClient, SyncError, crash_checkpoint, safe_rel_path};

/// Shape of the track rows this build sends in `begin` (`schema_v`).
pub const DEVICE_ROW_FORMAT: u32 = 1;

/// Columns of a device `tracks` row that metadata pages may set.
const TRACK_COLUMNS: &[&str] = &[
    "id",
    "rel_path",
    "file_rev",
    "size_bytes",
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

fn playback_flag(column: &str) -> bool {
    matches!(column, "remember_position" | "skip_when_shuffling")
}

type Result<T> = std::result::Result<T, SyncError>;

fn db_error(error: impl std::fmt::Display) -> SyncError {
    SyncError::Io(std::io::Error::other(format!("device library: {error}")))
}

/// Storage figures the phone reports in `begin`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Storage {
    /// Total capacity in bytes.
    pub capacity_bytes: u64,
    /// Free bytes now.
    pub free_bytes: u64,
    /// Bytes the owner wants kept free.
    pub reserve_bytes: u64,
}

/// What the sync screen shows (E9.S4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncProgress {
    /// Talking to the desktop before any files move.
    Preparing,
    /// The plan is known.
    Planned {
        /// Files to download.
        files: u32,
        /// Bytes to download.
        bytes: u64,
        /// Tracks removed from the phone.
        removed: u32,
    },
    /// An album was published.
    AlbumReady {
        /// Files published so far.
        files_done: u32,
        /// All files in the plan.
        files_total: u32,
        /// Bytes published so far.
        bytes_done: u64,
        /// All bytes in the plan.
        bytes_total: u64,
        /// A title from the album, for display.
        title: Option<String>,
    },
    /// Done; the desktop recorded the sync.
    Complete,
}

/// Outcome of [`sync_device`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncSummary {
    /// Albums (batches) published.
    pub batches: u32,
    /// Tracks added or replaced.
    pub added: u32,
    /// Tracks removed.
    pub removed: u32,
    /// Bytes fetched over the network (excludes files reused from earlier attempts).
    pub downloaded_bytes: u64,
    /// Phone events the desktop acknowledged.
    pub events_acked: u32,
    /// Selected tracks left out, by reason.
    pub skipped: Vec<(Uuid, String)>,
    /// Files deleted because nothing refers to them any more.
    pub files_deleted: u32,
}

/// The phone's identity in a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceSession {
    /// The paired device id.
    pub device_id: Uuid,
    /// Storage figures.
    pub storage: Storage,
    /// Files downloading at once (the protocol suggests 4).
    pub concurrency: usize,
}

/// Everything the phone holds, for the have-list.
///
/// # Errors
///
/// A storage error if the library can't be read.
pub fn have_list(db: &Connection) -> Result<Vec<HaveEntry>> {
    let mut statement = db
        .prepare("SELECT id, file_rev FROM tracks")
        .map_err(db_error)?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })
        .map_err(db_error)?;
    let mut out = Vec::new();
    for row in rows {
        let (id, rev) = row.map_err(db_error)?;
        // Development-seeded tracks have UUIDs too; anything else can't be synced.
        if let Ok(uuid) = Uuid::parse_str(&id) {
            out.push(HaveEntry {
                track: *uuid.as_bytes(),
                file_rev: u32::try_from(rev).unwrap_or(0),
            });
        }
    }
    Ok(out)
}

/// Unacknowledged phone events in wire form. Events whose payload doesn't fit
/// the wire shape are sent with an empty payload; the desktop acknowledges and
/// drops them, so they don't block the log.
///
/// # Errors
///
/// A storage error if the event log can't be read.
pub fn pending_events(db: &Connection, limit: u32) -> Result<Vec<WireEvent>> {
    let events = DeviceStore::new(db)
        .pending_events(limit)
        .map_err(db_error)?;
    Ok(events
        .into_iter()
        .map(|event| WireEvent {
            event_id: event.event_id,
            ts: event.ts,
            kind: match event.kind {
                mt_db::device::DeviceEventKind::Play => "play",
                mt_db::device::DeviceEventKind::Skip => "skip",
                mt_db::device::DeviceEventKind::Rating => "rating",
                mt_db::device::DeviceEventKind::OnTheGo => "otg",
            }
            .to_owned(),
            payload: serde_json::from_value::<EventPayload>(Value::Object(event.payload))
                .unwrap_or_default(),
        })
        .collect())
}

/// Stages metadata for files still to download. The previous library stays
/// visible and playable until the verified files and final transaction are ready.
///
/// # Errors
///
/// A storage error; nothing is applied then.
pub fn stage(db: &mut Connection, plan: &PlanResponse, rows: &[Value]) -> Result<()> {
    let plan_id = plan.plan_id.to_string();
    let tx = db.transaction().map_err(db_error)?;
    tx.execute(
        "DELETE FROM sync_staged_tracks WHERE plan_id <> ?1",
        [&plan_id],
    )
    .map_err(db_error)?;
    let incoming: HashSet<Uuid> = plan
        .batches
        .iter()
        .flat_map(|b| &b.files)
        .map(|f| f.track)
        .collect();
    for row in rows {
        let Some(id) = row.get("id").and_then(Value::as_str) else {
            continue;
        };
        let Ok(uuid) = Uuid::parse_str(id) else {
            continue;
        };
        if incoming.contains(&uuid) {
            let rel_path = row
                .get("rel_path")
                .and_then(Value::as_str)
                .unwrap_or_default();
            tx.execute(
                "INSERT OR REPLACE INTO sync_staged_tracks (id, plan_id, rel_path, row) VALUES (?1, ?2, ?3, ?4)",
                params![id, plan_id, rel_path, row.to_string()],
            )
            .map_err(db_error)?;
        }
    }
    DeviceStore::new(&tx)
        .set_state("sync.plan", &Value::String(plan_id))
        .map_err(db_error)?;
    crash_checkpoint("staging-transaction");
    tx.commit().map_err(db_error)
}

/// Updates a kept track's metadata (never its file columns).
fn update_metadata(tx: &rusqlite::Transaction<'_>, row: &Value) -> Result<()> {
    let Some(id) = row.get("id").and_then(Value::as_str) else {
        return Ok(());
    };
    let columns: Vec<&str> = TRACK_COLUMNS
        .iter()
        .copied()
        .filter(|c| !matches!(*c, "id" | "rel_path" | "file_rev" | "size_bytes"))
        .collect();
    let sql = format!(
        "UPDATE tracks SET {} WHERE id = ?1",
        columns
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let slot = i + 2;
                if *c == "artwork_id" {
                    format!("artwork_id = CASE WHEN ?{slot} IS NULL OR EXISTS(SELECT 1 FROM artwork WHERE id = ?{slot}) THEN ?{slot} ELSE artwork_id END")
                } else if *c == "remember_position" {
                    format!("remember_position = coalesce(?{slot}, remember_position), resume_position_ms = CASE WHEN ?{slot} = 0 THEN 0 ELSE resume_position_ms END")
                } else if playback_flag(c) {
                    format!("{c} = coalesce(?{slot}, {c})")
                } else {
                    format!("{c} = ?{slot}")
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    );
    let mut values: Vec<rusqlite::types::Value> = vec![id.to_owned().into()];
    values.extend(columns.iter().map(|c| sql_value(row.get(*c))));
    tx.execute(&sql, rusqlite::params_from_iter(values))
        .map_err(db_error)?;
    Ok(())
}

fn sql_value(value: Option<&Value>) -> rusqlite::types::Value {
    use rusqlite::types::Value as Sql;
    match value {
        Some(Value::Bool(b)) => Sql::Integer(i64::from(*b)),
        Some(Value::Number(n)) => n
            .as_i64()
            .map(Sql::Integer)
            .or_else(|| n.as_f64().map(Sql::Real))
            .unwrap_or(Sql::Null),
        Some(Value::String(s)) => Sql::Text(s.clone()),
        _ => Sql::Null,
    }
}

/// Checks the files exist at their planned paths before opening a write transaction.
/// The download path has already verified their full content hash.
fn verify_batch(root: &Path, batch: &WireBatch) -> Result<()> {
    for file in &batch.files {
        let path = root.join(safe_rel_path(&file.rel_path, &file.hash)?);
        let size = std::fs::metadata(&path)
            .map(|m| m.len())
            .unwrap_or(u64::MAX);
        if size != file.size {
            return Err(SyncError::Malformed(format!(
                "{} is not complete",
                file.rel_path
            )));
        }
    }
    Ok(())
}

fn install_artwork(tx: &rusqlite::Transaction<'_>, artwork: &crate::ArtworkFrames) -> Result<()> {
    // Artwork id -> (300 px JPEG, 600 px JPEG); both are needed to store a row.
    type ThumbPair<'a> = (Option<&'a [u8]>, Option<&'a [u8]>);
    let mut pairs: std::collections::HashMap<&str, ThumbPair<'_>> =
        std::collections::HashMap::new();
    for (id, class, jpeg) in artwork {
        let entry = pairs.entry(id.as_str()).or_default();
        match class {
            3 => entry.0 = Some(jpeg),
            6 => entry.1 = Some(jpeg),
            _ => {}
        }
    }
    for (id, pair) in pairs {
        if let (Some(small), Some(large)) = pair {
            tx.execute(
                "INSERT INTO artwork (id, thumb_300, thumb_600) VALUES (?1, ?2, ?3)
                 ON CONFLICT (id) DO NOTHING",
                params![id, small, large],
            )
            .map_err(db_error)?;
        }
    }
    Ok(())
}

fn install_batch(tx: &rusqlite::Transaction<'_>, batch: &WireBatch) -> Result<()> {
    let placeholders = (1..=TRACK_COLUMNS.len())
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(", ");
    let updates = TRACK_COLUMNS
        .iter()
        .filter(|&&col| col != "id")
        .map(|col| if *col == "remember_position" {
            "remember_position = excluded.remember_position, resume_position_ms = CASE WHEN excluded.remember_position = 0 THEN 0 ELSE tracks.resume_position_ms END".into()
        } else { format!("{col} = excluded.{col}") })
        .collect::<Vec<_>>()
        .join(", ");
    let insert = format!(
        "INSERT INTO tracks ({}) VALUES ({placeholders}) ON CONFLICT (id) DO UPDATE SET {updates}",
        TRACK_COLUMNS.join(", ")
    );
    for file in &batch.files {
        let id = file.track.to_string();
        let staged: Option<String> = tx
            .query_row(
                "SELECT row FROM sync_staged_tracks WHERE id = ?1",
                [&id],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_error)?;
        let staged =
            staged.ok_or_else(|| SyncError::Malformed(format!("no metadata for track {id}")))?;
        let mut row: Value =
            serde_json::from_str(&staged).map_err(|e| SyncError::Malformed(e.to_string()))?;
        let old_flags: Option<(i64, i64)> = tx
            .query_row(
                "SELECT remember_position, skip_when_shuffling FROM tracks WHERE id = ?1",
                [&id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(db_error)?;
        if let Some(object) = row.as_object_mut() {
            // The file just verified is the source of truth for these.
            object.insert("rel_path".into(), Value::String(file.rel_path.clone()));
            object.insert("file_rev".into(), Value::from(file.rev));
            object.insert("size_bytes".into(), Value::from(file.size));
            if object
                .get("artwork_id")
                .and_then(Value::as_str)
                .is_some_and(|art| {
                    tx.query_row("SELECT 1 FROM artwork WHERE id = ?1", [art], |_| Ok(()))
                        .optional()
                        .ok()
                        .flatten()
                        .is_none()
                })
            {
                object.insert("artwork_id".into(), Value::Null);
            }
        }
        let values: Vec<rusqlite::types::Value> = TRACK_COLUMNS
            .iter()
            .map(|c| {
                if playback_flag(c) && row.get(*c).is_none_or(serde_json::Value::is_null) {
                    old_flags
                        .map_or(0, |(remember, skip)| {
                            if *c == "remember_position" {
                                remember
                            } else {
                                skip
                            }
                        })
                        .into()
                } else {
                    sql_value(row.get(*c))
                }
            })
            .collect();
        tx.execute(&insert, rusqlite::params_from_iter(values))
            .map_err(db_error)?;
        tx.execute("DELETE FROM sync_staged_tracks WHERE id = ?1", [&id])
            .map_err(db_error)?;
    }
    Ok(())
}

/// Publishes a wholly new, verified album. A batch that replaces or aliases
/// any part of the old library stays staged for the final transaction.
fn publish_or_stage(
    db: &mut Connection,
    root: &Path,
    batch: &WireBatch,
    artwork: &crate::ArtworkFrames,
) -> Result<bool> {
    verify_batch(root, batch)?;
    let tx = db.transaction().map_err(db_error)?;
    install_artwork(&tx, artwork)?;
    let mut defer = false;
    {
        let mut conflicts = tx
            .prepare_cached("SELECT EXISTS(SELECT 1 FROM tracks WHERE id = ?1 OR rel_path = ?2)")
            .map_err(db_error)?;
        for file in &batch.files {
            if conflicts
                .query_row(params![file.track.to_string(), file.rel_path], |r| r.get(0))
                .map_err(db_error)?
            {
                defer = true;
                break;
            }
        }
    }
    if !defer {
        install_batch(&tx, batch)?;
    }
    tx.commit().map_err(db_error)?;
    Ok(!defer)
}

fn install_playlists(tx: &rusqlite::Transaction<'_>, manifest: &[WirePlaylist]) -> Result<()> {
    let desired: HashSet<&str> = manifest
        .iter()
        .map(|playlist| playlist.id.as_str())
        .collect();
    if desired.len() != manifest.len() {
        return Err(SyncError::Malformed("duplicate playlist id".into()));
    }
    let mut local: HashMap<String, String> = tx
        .prepare("SELECT remote_id, local_id FROM sync_playlist_ids")
        .map_err(db_error)?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(db_error)?
        .collect::<rusqlite::Result<_>>()
        .map_err(db_error)?;
    for id in local.keys().filter(|id| !desired.contains(id.as_str())) {
        let previous = &local[id];
        // A local playlist may have been moved into a synced folder. Detach
        // it rather than deleting it when the desktop drops that folder.
        tx.execute(
            "UPDATE playlists SET parent_id = NULL WHERE parent_id = ?1",
            [previous],
        )
        .map_err(db_error)?;
        tx.execute("DELETE FROM playlists WHERE id = ?1", [previous])
            .map_err(db_error)?;
    }
    for playlist in manifest {
        let id = if let Some(id) = local.get(&playlist.id) {
            id.clone()
        } else {
            // A desktop's arbitrary ID must not overwrite a local playlist.
            // The mapping is stable across renames and future syncs.
            let mut attempt = 0u64;
            loop {
                let candidate = format!("sync-playlist:{attempt}:{}", playlist.id);
                let exists: bool = tx
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM playlists WHERE id = ?1)",
                        [&candidate],
                        |row| row.get(0),
                    )
                    .map_err(db_error)?;
                if !exists {
                    break candidate;
                }
                attempt += 1;
            }
        };
        tx.execute(
            "INSERT INTO playlists (id, name, kind, sort_order) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (id) DO UPDATE SET
                name = excluded.name, kind = excluded.kind, sort_order = excluded.sort_order,
                parent_id = NULL",
            params![id, playlist.name, playlist.kind, playlist.sort_order],
        )
        .map_err(db_error)?;
        tx.execute(
            "INSERT OR IGNORE INTO sync_playlist_ids (remote_id, local_id) VALUES (?1, ?2)",
            params![playlist.id, id],
        )
        .map_err(db_error)?;
        local.insert(playlist.id.clone(), id);
    }
    let folders: HashSet<_> = manifest
        .iter()
        .filter(|p| p.kind == "folder")
        .map(|p| p.id.as_str())
        .collect();
    let mut parent = tx
        .prepare_cached("UPDATE playlists SET parent_id = ?2 WHERE id = ?1")
        .map_err(db_error)?;
    let mut clear = tx
        .prepare_cached("DELETE FROM playlist_items WHERE playlist_id = ?1")
        .map_err(db_error)?;
    let mut add = tx
        .prepare_cached(
            "INSERT INTO playlist_items (playlist_id, position, track_id)
         SELECT ?1, ?2, id FROM tracks WHERE id = ?3",
        )
        .map_err(db_error)?;
    for playlist in manifest {
        let id = &local[&playlist.id];
        let parent_id = playlist
            .parent_id
            .as_deref()
            .filter(|parent| *parent != playlist.id && folders.contains(parent))
            .and_then(|parent| local.get(parent));
        parent.execute(params![id, parent_id]).map_err(db_error)?;
        clear.execute([id]).map_err(db_error)?;
        // Tracks skipped by the planner or not present for any other reason
        // do not create dangling references. Keep all repeats and ordering.
        for (position, track) in playlist.tracks.iter().enumerate() {
            add.execute(params![id, position as i64, track.to_string()])
                .map_err(db_error)?;
        }
    }
    Ok(())
}

fn commit_library(
    db: &mut Connection,
    root: &Path,
    plan: &PlanResponse,
    rows: &[Value],
    deferred: &[WireBatch],
    playlists: Option<&[WirePlaylist]>,
) -> Result<()> {
    for batch in deferred {
        verify_batch(root, batch)?;
    }
    let tx = db.transaction().map_err(db_error)?;
    for removed in &plan.remove {
        tx.execute("DELETE FROM tracks WHERE id = ?1", [removed.to_string()])
            .map_err(db_error)?;
    }
    // Existing volumes can hold a track whose old path is now used by a
    // different track. Release all paths before installing any replacements;
    // the temporary names are never visible across the transaction boundary.
    for batch in deferred {
        for file in &batch.files {
            let id = file.track.to_string();
            tx.execute(
                "UPDATE tracks SET rel_path = ?2 WHERE id = ?1",
                params![id, format!(".sync-replacing/{id}")],
            )
            .map_err(db_error)?;
        }
    }
    for batch in deferred {
        install_batch(&tx, batch)?;
    }
    let incoming: HashSet<Uuid> = plan
        .batches
        .iter()
        .flat_map(|b| &b.files)
        .map(|f| f.track)
        .collect();
    for row in rows {
        if row
            .get("id")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok())
            .is_some_and(|id| !incoming.contains(&id))
        {
            update_metadata(&tx, row)?;
        }
    }
    if let Some(playlists) = playlists {
        install_playlists(&tx, playlists)?;
    }
    tx.execute("DELETE FROM sync_staged_tracks", [])
        .map_err(db_error)?;
    DeviceStore::new(&tx)
        .set_state("sync.last_plan", &Value::String(plan.plan_id.to_string()))
        .map_err(db_error)?;
    crash_checkpoint("library-transaction");
    tx.commit().map_err(db_error)
}

/// After a committed sync: clears staging and deletes files under `music/`
/// that no track refers to, including leftover partial downloads.
///
/// # Errors
///
/// A storage error if the library can't be read or staging can't be cleared.
pub fn finish(db: &Connection, root: &Path) -> Result<u32> {
    db.execute("DELETE FROM sync_staged_tracks", [])
        .map_err(db_error)?;
    let mut referenced = HashSet::new();
    {
        let mut statement = db
            .prepare("SELECT rel_path FROM tracks")
            .map_err(db_error)?;
        let rows = statement
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(db_error)?;
        for row in rows {
            referenced.insert(root.join(row.map_err(db_error)?));
        }
    }
    let mut deleted = 0;
    for store in [root.join("music"), root.join("tmp/sync")] {
        let Ok(prefixes) = std::fs::read_dir(&store) else {
            continue;
        };
        for prefix in prefixes.flatten() {
            let Ok(files) = std::fs::read_dir(prefix.path()) else {
                continue;
            };
            for file in files.flatten() {
                let path = file.path();
                if file.file_type().is_ok_and(|t| t.is_file())
                    && !referenced.contains(&path)
                    && std::fs::remove_file(&path).is_ok()
                {
                    deleted += 1;
                }
            }
            let _ = std::fs::remove_dir(prefix.path());
        }
    }
    Ok(deleted)
}

/// Runs one whole sync session. `db_path` is the device library and `root` the
/// directory media paths resolve against (the database's directory).
/// `cancel` stops the session between files; finished albums stay.
///
/// # Errors
///
/// [`SyncError::Cancelled`] if cancelled, or the first network, server or
/// storage error. The library stays consistent in every case.
pub async fn sync_device(
    client: &SyncClient,
    db_path: &Path,
    root: &Path,
    session: &DeviceSession,
    cancel: Arc<AtomicBool>,
    mut progress: impl FnMut(SyncProgress) + Send,
) -> Result<SyncSummary> {
    let check = |cancel: &AtomicBool| {
        if cancel.load(Ordering::Relaxed) {
            Err(SyncError::Cancelled)
        } else {
            Ok(())
        }
    };
    check(&cancel)?;
    progress(SyncProgress::Preparing);
    let mut db = mt_db::open_device(db_path).map_err(db_error)?;
    let have = have_list(&db)?;
    let audio_bytes: i64 = db
        .query_row(
            "SELECT coalesce(sum(size_bytes), 0) FROM tracks",
            [],
            |row| row.get(0),
        )
        .map_err(db_error)?;
    let begin = client
        .begin(&BeginRequest {
            device_id: session.device_id,
            schema_v: DEVICE_ROW_FORMAT,
            capacity_bytes: session.storage.capacity_bytes,
            free_bytes: session.storage.free_bytes,
            audio_bytes: Some(audio_bytes.max(0) as u64),
            reserve_bytes: session.storage.reserve_bytes,
            track_count: have.len() as u64,
            last_plan_id: None,
        })
        .await?;
    let sid = begin.session;
    let result = async {
        client.put_have(&sid, &have).await?;
        check(&cancel)?;
        DeviceStore::new(&db).stage_on_the_go().map_err(db_error)?;

        let mut summary = SyncSummary::default();
        loop {
            let events = pending_events(&db, 5_000)?;
            if events.is_empty() {
                break;
            }
            let acked = client.send_events(&sid, &events).await?;
            crash_checkpoint("event-remote-ack");
            DeviceStore::new(&db)
                .acknowledge_events(&acked)
                .map_err(db_error)?;
            summary.events_acked += acked.len() as u32;
            if acked.len() < events.len() {
                break;
            }
        }
        check(&cancel)?;

        let plan = client.plan(&sid).await?;
        let playlists = client.playlists(&sid).await?;
        let mut rows = Vec::new();
        for page in 0..plan.metadata_pages {
            check(&cancel)?;
            rows.extend(client.metadata_page(&sid, page).await?);
        }
        check(&cancel)?;
        stage(&mut db, &plan, &rows)?;
        crash_checkpoint("staged");
        summary.removed = plan.remove.len() as u32;
        summary.skipped = plan
            .skipped
            .iter()
            .map(|s| (s.track, s.reason.clone()))
            .collect();
        let files_total: u32 = plan.batches.iter().map(|b| b.files.len() as u32).sum();
        progress(SyncProgress::Planned {
            files: files_total,
            bytes: plan.bytes_to_add,
            removed: summary.removed,
        });

        let titles: std::collections::HashMap<Uuid, String> = rows
            .iter()
            .filter_map(|r| {
                Some((
                    Uuid::parse_str(r.get("id")?.as_str()?).ok()?,
                    r.get("title")?.as_str()?.to_owned(),
                ))
            })
            .collect();
        let mut files_done = 0u32;
        let mut bytes_done = 0u64;
        let mut deferred = Vec::new();
        let report = crate::run_plan_controlled(
            client,
            &sid,
            &plan,
            root,
            session.concurrency,
            &cancel,
            |batch, art| {
                if !publish_or_stage(&mut db, root, batch, art)? {
                    deferred.push(batch.clone());
                    return Ok(false);
                }
                files_done += batch.files.len() as u32;
                bytes_done += batch.bytes;
                summary.added += batch.files.len() as u32;
                summary.batches += 1;
                progress(SyncProgress::AlbumReady {
                    files_done,
                    files_total,
                    bytes_done,
                    bytes_total: plan.bytes_to_add,
                    title: batch
                        .files
                        .first()
                        .and_then(|f| titles.get(&f.track).cloned()),
                });
                Ok(true)
            },
        )
        .await?;
        summary.downloaded_bytes = report.downloaded_bytes;
        check(&cancel)?;

        if plan.artwork_by_id {
            let referenced = rows
                .iter()
                .filter_map(|row| row.get("artwork_id").and_then(Value::as_str))
                .collect::<HashSet<_>>();
            let missing = {
                let mut present = db
                    .prepare_cached("SELECT 1 FROM artwork WHERE id = ?1")
                    .map_err(db_error)?;
                let mut missing = Vec::new();
                for id in referenced {
                    if !present.exists([id]).map_err(db_error)? {
                        missing.push(id.to_owned());
                    }
                }
                missing.sort_unstable();
                missing
            };
            for ids in missing.chunks(32) {
                check(&cancel)?;
                let frames = client.artwork_by_id(&sid, ids).await?;
                let tx = db.transaction().map_err(db_error)?;
                install_artwork(&tx, &frames)?;
                tx.commit().map_err(db_error)?;
            }
        }

        commit_library(&mut db, root, &plan, &rows, &deferred, playlists.as_deref())?;
        crash_checkpoint("library-committed");
        if !deferred.is_empty() {
            let batches = deferred.iter().map(|batch| batch.batch).collect();
            client.progress(&sid, plan.plan_id, batches).await?;
            summary.added += deferred
                .iter()
                .map(|batch| batch.files.len() as u32)
                .sum::<u32>();
            summary.batches += deferred.len() as u32;
        }
        client.commit(&sid, plan.plan_id).await?;
        crash_checkpoint("desktop-committed");
        summary.files_deleted = finish(&db, root)?;
        DeviceStore::new(&db).prune_events().map_err(db_error)?;
        progress(SyncProgress::Complete);
        Ok(summary)
    }
    .await;
    if result.is_err() {
        // Release the desktop's session on error or cancellation; the
        // verified audio and partial files still belong to the next run.
        let _ =
            tokio::time::timeout(std::time::Duration::from_secs(2), client.end_session(&sid)).await;
    }
    result
}

/// The directory media paths resolve against: the device database's folder.
pub fn library_root(db_path: &Path) -> PathBuf {
    db_path
        .parent()
        .map_or_else(PathBuf::new, Path::to_path_buf)
}
