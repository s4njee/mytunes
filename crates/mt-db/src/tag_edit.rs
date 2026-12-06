use std::path::Path;
use std::time::SystemTime;

use mt_meta::tag_write::{PreparedTagWrite, TagEdit, TagEdits, TagWriteError};
use mt_types::TrackId;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};

use crate::artwork::{INSERT_ARTWORK, assign_album_artwork};
use crate::import::{PendingCopies, UPSERT_TRACK, copy_media, save_track};
use crate::track_info::{TrackOptionEdits, apply_options};

/// Failure to update a track's file or library row.
#[derive(Debug, thiserror::Error)]
pub enum EditTrackError {
    /// The selected track is absent from the library.
    #[error("This track is no longer in the library.")]
    TrackNotFound,
    /// The music file could not be edited.
    #[error(transparent)]
    File(#[from] TagWriteError),
    /// SQLite rejected the edit.
    #[error("Could not update the music library.")]
    Database(#[from] rusqlite::Error),
    /// Filesystem failure while staging an organized destination.
    #[error("Could not organize the edited file: {0}")]
    Organize(#[from] mt_meta::scan::ScanFileError),
}

/// Apply Get Info field changes to the audio file and its desktop library row.
///
/// The operation holds the library's writer lock while staging and verifying the
/// replacement. It leaves the track's identity, playback history and file
/// revision intact. Files that differ from their imported hash must be rescanned
/// before editing. Call on a background thread for large files or artwork.
///
/// # Errors
///
/// Returns a typed error if the track is missing, the source is read-only or
/// changed, the edit cannot be encoded, or SQLite rejects the update.
pub fn edit_track_tags(
    db: &mut Connection,
    id: &TrackId,
    edits: &TagEdits,
) -> Result<(), EditTrackError> {
    edit_track_info(db, id, edits, TrackOptionEdits::default())
}

/// Apply changed tags and library options together. A failed file write leaves
/// the selected track's library-only options untouched as well.
pub fn edit_track_info(
    db: &mut Connection,
    id: &TrackId,
    edits: &TagEdits,
    options: TrackOptionEdits,
) -> Result<(), EditTrackError> {
    edit_track_info_in_media(db, id, edits, options, None)
}

/// Save Get Info and, for a file already inside MyTunes Media, publish an
/// organized path in the same transaction without changing the file revision.
pub fn edit_track_info_in_media(
    db: &mut Connection,
    id: &TrackId,
    edits: &TagEdits,
    options: TrackOptionEdits,
    media: Option<&Path>,
) -> Result<(), EditTrackError> {
    let transaction = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut new_files = PendingCopies::default();
    let (path, expected_hash) = transaction
        .query_row(
            "SELECT file_path, file_hash FROM tracks WHERE id = ?1",
            [&id.0],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<Vec<u8>>>(1)?)),
        )
        .optional()?
        .ok_or(EditTrackError::TrackNotFound)?;
    if edits == &TagEdits::default() {
        apply_options(&transaction, id, options)?;
        transaction.commit()?;
        return Ok(());
    }
    let mut replacement = PreparedTagWrite::prepare(Path::new(&path), edits)?;
    if expected_hash
        .as_deref()
        .is_some_and(|hash| hash != replacement.original_hash)
    {
        return Err(TagWriteError::Changed.into());
    }
    let source = Path::new(&path);
    let mut moved = None;
    if let Some(root) = media.and_then(|folder| folder.canonicalize().ok())
        && let Ok(actual) = source.canonicalize()
        && actual.starts_with(&root)
    {
        let relative = crate::organize::relative_path(source, &replacement.track.metadata);
        let destination =
            crate::organize::choose_path(&transaction, &root, &relative, Some(&actual))
                .map_err(mt_meta::scan::ScanFileError::Io)?;
        if destination != actual {
            let staging = replacement.replacement_path().to_owned();
            if copy_media(&staging, &destination, &mut replacement.track)? {
                new_files.0.push(destination.clone());
            }
            moved = Some(destination);
        }
    }
    let artwork = replacement.artwork.as_deref();
    if let Some(cover) = artwork
        && let Some(jpeg) = &cover.thumbnails
    {
        transaction.execute(INSERT_ARTWORK, (&cover.id, &jpeg.small, &jpeg.large))?;
    }
    {
        let mut upsert = transaction.prepare(UPSERT_TRACK)?;
        save_track(&mut upsert, &path, &replacement.track, None, artwork, false)?;
    }
    match edits.front_cover {
        TagEdit::Set(_) => {
            transaction.execute(
                "UPDATE tracks SET artwork_edit_order = (SELECT coalesce(max(artwork_edit_order), 0) + 1 FROM tracks) WHERE id = ?1",
                [&id.0],
            )?;
        }
        TagEdit::Clear => {
            transaction.execute(
                "UPDATE tracks SET artwork_edit_order = 0 WHERE id = ?1",
                [&id.0],
            )?;
        }
        TagEdit::Keep => {}
    }
    if let Some(rating) = edits.rating_value() {
        let timestamp = SystemTime::UNIX_EPOCH
            .elapsed()
            .ok()
            .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok());
        transaction.execute(
            "UPDATE tracks SET rating = ?1, rating_updated_at = ?2 WHERE id = ?3",
            (rating, timestamp, &id.0),
        )?;
    }
    if let Some(destination) = &moved {
        let destination = destination
            .to_str()
            .ok_or(mt_meta::scan::ScanFileError::NonUtf8Path)?;
        transaction.execute(
            "UPDATE tracks SET file_path = ?1 WHERE id = ?2",
            (destination, &id.0),
        )?;
    }
    assign_album_artwork(&transaction)?;
    apply_options(&transaction, id, options)?;

    let published = replacement.publish()?;
    if let Err(error) = transaction.commit() {
        published.restore()?;
        return Err(error.into());
    }
    new_files.0.clear();
    if moved.is_some()
        && let Err(error) = std::fs::remove_file(source)
    {
        eprintln!("could not remove the superseded managed copy: {error}");
    }
    Ok(())
}
