//! Desktop playlist hierarchy and ordered membership.

use std::collections::HashSet;

use mt_types::{PlaylistId, TrackId};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use specta::Type;
use uuid::Uuid;

/// A source shown in the desktop playlist tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, Type)]
#[serde(rename_all = "snake_case")]
pub enum PlaylistKind {
    /// Listener-curated track order.
    Manual,
    /// Playlist generated from rules.
    Smart,
    /// Container with no tracks of its own.
    Folder,
    /// An editable playlist copied from the phone.
    Otg,
}

impl rusqlite::types::FromSql for PlaylistKind {
    fn column_result(value: rusqlite::types::ValueRef<'_>) -> rusqlite::types::FromSqlResult<Self> {
        match value.as_str()? {
            "manual" => Ok(Self::Manual),
            "smart" => Ok(Self::Smart),
            "folder" => Ok(Self::Folder),
            "otg" => Ok(Self::Otg),
            _ => Err(rusqlite::types::FromSqlError::InvalidType),
        }
    }
}

/// One node in the playlist hierarchy, keyed independently of its name.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Type)]
pub struct PlaylistNode {
    /// Stable playlist identifier.
    pub id: PlaylistId,
    /// Display name.
    pub name: String,
    /// Playlist or folder behavior.
    pub kind: PlaylistKind,
    /// Immediate parent, absent for a root source.
    pub parent_id: Option<PlaylistId>,
}

/// A desktop playlist could not be changed.
#[derive(Debug, thiserror::Error)]
pub enum PlaylistError {
    /// A visible label is required.
    #[error("Enter a name for the playlist or folder.")]
    NameRequired,
    /// The playlist was deleted or the request came from a stale view.
    #[error("This playlist or selection is no longer available.")]
    Missing,
    /// The requested parent is not a folder.
    #[error("Choose a playlist folder.")]
    NotFolder,
    /// Rule playlists and folders do not accept manual tracks.
    #[error("This playlist does not accept manually ordered tracks.")]
    NotEditable,
    /// The library could not be changed.
    #[error("Could not update the playlist library.")]
    Database(#[from] rusqlite::Error),
    /// A bound playlist-edit argument could not be encoded.
    #[error("Could not read the playlist selection.")]
    Json(#[from] serde_json::Error),
}

/// List the source tree in sibling order. Each parent precedes its children
/// when the caller builds the tree from the returned parent identifiers.
pub fn list(db: &Connection) -> Result<Vec<PlaylistNode>, PlaylistError> {
    Ok(db
        .prepare_cached(
            "SELECT id, name, kind, parent_id FROM playlists
             ORDER BY sort_order, name COLLATE mytunes_unicode_v1, id",
        )?
        .query_map([], |row| {
            Ok(PlaylistNode {
                id: PlaylistId(row.get(0)?),
                name: row.get(1)?,
                kind: row.get(2)?,
                parent_id: row.get::<_, Option<String>>(3)?.map(PlaylistId),
            })
        })?
        .collect::<rusqlite::Result<_>>()?)
}

fn name(value: &str) -> Result<&str, PlaylistError> {
    let value = value.trim();
    if value.is_empty() {
        return Err(PlaylistError::NameRequired);
    }
    Ok(value)
}

fn kind(db: &Connection, id: &PlaylistId) -> Result<PlaylistKind, PlaylistError> {
    db.query_row("SELECT kind FROM playlists WHERE id = ?1", [&id.0], |row| {
        row.get(0)
    })
    .optional()?
    .ok_or(PlaylistError::Missing)
}

fn ensure_editable(db: &Connection, id: &PlaylistId) -> Result<(), PlaylistError> {
    match kind(db, id)? {
        PlaylistKind::Manual | PlaylistKind::Otg => Ok(()),
        PlaylistKind::Smart | PlaylistKind::Folder => Err(PlaylistError::NotEditable),
    }
}

/// Create an empty manual playlist or folder under the given folder.
pub fn create(
    db: &mut Connection,
    label: &str,
    folder: bool,
    parent: Option<&PlaylistId>,
) -> Result<PlaylistId, PlaylistError> {
    let label = name(label)?;
    let tx = db.transaction()?;
    if let Some(parent) = parent
        && kind(&tx, parent)? != PlaylistKind::Folder
    {
        return Err(PlaylistError::NotFolder);
    }
    let id = PlaylistId(Uuid::now_v7().to_string());
    tx.execute(
        "INSERT INTO playlists (id, name, kind, parent_id, sort_order)
         VALUES (?1, ?2, ?3, ?4, COALESCE((SELECT MAX(sort_order) + 1
                 FROM playlists WHERE parent_id IS ?4), 0))",
        params![
            id.0,
            label,
            if folder { "folder" } else { "manual" },
            parent.map(|id| id.0.as_str())
        ],
    )?;
    tx.commit()?;
    Ok(id)
}

/// Rename a source without changing its relationships.
pub fn rename(db: &Connection, id: &PlaylistId, label: &str) -> Result<(), PlaylistError> {
    if db.execute(
        "UPDATE playlists SET name = ?2 WHERE id = ?1",
        params![id.0, name(label)?],
    )? == 0
    {
        return Err(PlaylistError::Missing);
    }
    Ok(())
}

/// Delete the source, not its library tracks. Deleting a folder lifts its
/// children into the folder's former parent.
pub fn delete(db: &mut Connection, id: &PlaylistId) -> Result<(), PlaylistError> {
    let tx = db.transaction()?;
    let parent: Option<String> = tx
        .query_row(
            "SELECT parent_id FROM playlists WHERE id = ?1",
            [&id.0],
            |row| row.get(0),
        )
        .optional()?
        .ok_or(PlaylistError::Missing)?;
    tx.execute(
        "UPDATE playlists SET parent_id = ?2 WHERE parent_id = ?1",
        params![id.0, parent],
    )?;
    tx.execute("DELETE FROM playlists WHERE id = ?1", [&id.0])?;
    tx.commit()?;
    Ok(())
}

/// Append track IDs in order, preserving repeated picks.
pub fn append(
    db: &mut Connection,
    id: &PlaylistId,
    tracks: &[TrackId],
) -> Result<(), PlaylistError> {
    let tx = db.transaction()?;
    ensure_editable(&tx, id)?;
    let base: i64 = tx.query_row(
        "SELECT COALESCE(MAX(position) + 1, 0) FROM playlist_items WHERE playlist_id = ?1",
        [&id.0],
        |row| row.get(0),
    )?;
    tx.execute(
        "INSERT INTO playlist_items (playlist_id, position, track_id)
         SELECT ?1, ?3 + items.key, items.value
         FROM json_each(?2) items ORDER BY items.key",
        params![id.0, serde_json::to_string(tracks)?, base],
    )?;
    tx.commit()?;
    Ok(())
}

/// Remove individual entries by stored position, not by track ID.
pub fn remove(
    db: &mut Connection,
    id: &PlaylistId,
    positions: &[i64],
) -> Result<(), PlaylistError> {
    let tx = db.transaction()?;
    ensure_editable(&tx, id)?;
    let removed = tx.execute(
        "DELETE FROM playlist_items WHERE playlist_id = ?1
         AND position IN (SELECT value FROM json_each(?2))",
        params![id.0, serde_json::to_string(positions)?],
    )?;
    if removed != positions.iter().collect::<HashSet<_>>().len() {
        return Err(PlaylistError::Missing);
    }
    tx.commit()?;
    Ok(())
}

/// Move entries as a block before the anchor, or to the end if there is no
/// anchor. The group retains the playlist's original order.
pub fn move_items(
    db: &mut Connection,
    id: &PlaylistId,
    positions: &[i64],
    before: Option<i64>,
) -> Result<(), PlaylistError> {
    let tx = db.transaction()?;
    ensure_editable(&tx, id)?;
    let selected: HashSet<_> = positions.iter().copied().collect();
    let rows: Vec<(i64, String)> = tx
        .prepare_cached(
            "SELECT position, track_id FROM playlist_items WHERE playlist_id = ?1 ORDER BY position",
        )?
        .query_map([&id.0], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let (moving, mut rest): (Vec<_>, Vec<_>) = rows
        .into_iter()
        .partition(|(position, _)| selected.contains(position));
    if moving.len() != selected.len() {
        return Err(PlaylistError::Missing);
    }
    if before.is_some_and(|position| selected.contains(&position)) {
        return Ok(());
    }
    let anchor = match before {
        Some(position) => rest
            .iter()
            .position(|(value, _)| *value == position)
            .ok_or(PlaylistError::Missing)?,
        None => rest.len(),
    };
    rest.splice(anchor..anchor, moving);
    tx.execute("DELETE FROM playlist_items WHERE playlist_id = ?1", [&id.0])?;
    {
        let mut insert = tx.prepare_cached(
            "INSERT INTO playlist_items (playlist_id, position, track_id) VALUES (?1, ?2, ?3)",
        )?;
        for (position, (_, track)) in (0i64..).zip(&rest) {
            insert.execute(params![id.0, position, track])?;
        }
    }
    tx.commit()?;
    Ok(())
}
