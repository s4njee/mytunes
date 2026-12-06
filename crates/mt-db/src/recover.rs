//! Reconnect moved audio to existing library IDs.

use std::collections::HashMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};

use mt_meta::scan::FileStamp;
use mt_types::TrackId;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior};

/// Why a missing file could not be located.
#[derive(Debug, thiserror::Error)]
pub enum RecoverError {
    /// The file cannot be opened or changed during verification.
    #[error("Could not read the selected file or folder.")]
    Io(#[from] std::io::Error),
    /// The selected bytes do not match the original song.
    #[error("This file does not match the library’s original song.")]
    Different,
    /// Linking one file to two library entries would be ambiguous.
    #[error("This file is already in the library.")]
    InUse,
    /// The entry has gone or no longer needs recovery.
    #[error("This song is no longer missing from the library.")]
    NotMissing,
    /// SQLite did not commit the path change.
    #[error("Could not save the recovered file location.")]
    Database(#[from] rusqlite::Error),
}

fn verify(path: &Path) -> Result<([u8; 32], FileStamp), RecoverError> {
    let before = FileStamp::from_metadata(&fs::metadata(path)?)?;
    let mut hasher = blake3::Hasher::new();
    hasher.update_reader(File::open(path)?)?;
    if FileStamp::from_metadata(&fs::metadata(path)?)? != before {
        return Err(std::io::Error::other("file changed during verification").into());
    }
    Ok((*hasher.finalize().as_bytes(), before))
}

fn update(db: &Connection, id: &str, path: &Path, stamp: FileStamp) -> Result<(), RecoverError> {
    let path = path
        .to_str()
        .ok_or_else(|| std::io::Error::other("non-Unicode path"))?;
    if db
        .prepare_cached("SELECT 1 FROM tracks WHERE file_path = ?1 AND id <> ?2")?
        .exists((path, id))?
    {
        return Err(RecoverError::InUse);
    }
    db.execute(
        "UPDATE tracks SET file_path = ?2, size_bytes = ?3, file_mtime_ns = ?4, missing = 0
        WHERE id = ?1",
        (id, path, stamp.size_bytes, stamp.mtime_ns),
    )?;
    Ok(())
}

/// Link a moved copy after verifying the original content fingerprint.
pub fn locate_track(
    db: &mut Connection,
    id: &TrackId,
    candidate: &Path,
) -> Result<(), RecoverError> {
    let candidate = candidate.canonicalize()?;
    let (hash, stamp) = verify(&candidate)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (path, expected, missing): (String, Option<Vec<u8>>, bool) = tx
        .query_row(
            "SELECT file_path, file_hash, missing FROM tracks WHERE id = ?1",
            [&id.0],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?
        .ok_or(RecoverError::NotMissing)?;
    if !missing && Path::new(&path).is_file() {
        return Err(RecoverError::NotMissing);
    }
    if expected.as_deref() != Some(hash.as_slice()) {
        return Err(RecoverError::Different);
    }
    update(&tx, &id.0, &candidate, stamp)?;
    tx.commit()?;
    Ok(())
}

/// Relink any uniquely matching missing songs in the located song's folder.
/// Unknown-fingerprint and ambiguous candidates stay unchanged.
pub fn locate_neighbors(db: &mut Connection, id: &TrackId) -> Result<u32, RecoverError> {
    let path: String = db.query_row(
        "SELECT file_path FROM tracks WHERE id = ?1",
        [&id.0],
        |row| row.get(0),
    )?;
    let parent = Path::new(&path)
        .parent()
        .ok_or_else(|| std::io::Error::other("no parent"))?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut missing = HashMap::<Vec<u8>, Vec<String>>::new();
    let mut sizes = std::collections::HashSet::new();
    let mut occupied = std::collections::HashSet::new();
    {
        let mut query = tx.prepare("SELECT id, file_path, file_hash, size_bytes, missing FROM tracks WHERE file_hash IS NOT NULL")?;
        let mut rows = query.query([])?;
        while let Some(row) = rows.next()? {
            let path = PathBuf::from(row.get::<_, String>(1)?);
            if row.get::<_, bool>(4)? || !path.is_file() {
                missing.entry(row.get(2)?).or_default().push(row.get(0)?);
                sizes.insert(row.get::<_, Option<i64>>(3)?.unwrap_or(-1));
            } else {
                occupied.insert(path);
            }
        }
    }
    let mut candidates = HashMap::<Vec<u8>, Vec<(PathBuf, FileStamp)>>::new();
    for entry in fs::read_dir(parent)?.flatten() {
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        let path = entry.path();
        if occupied.contains(&path)
            || !entry.metadata().is_ok_and(|metadata| {
                i64::try_from(metadata.len()).is_ok_and(|size| sizes.contains(&size))
            })
        {
            continue;
        }
        if let Ok((hash, stamp)) = verify(&path)
            && missing.contains_key(hash.as_slice())
        {
            candidates
                .entry(hash.to_vec())
                .or_default()
                .push((path, stamp));
        }
    }
    let mut count = 0u32;
    for (hash, files) in candidates {
        if let Some(ids) = missing.get(&hash)
            && let ([id], [(path, stamp)]) = (ids.as_slice(), files.as_slice())
        {
            match update(&tx, id, path, *stamp) {
                Ok(()) => count = count.saturating_add(1),
                Err(RecoverError::InUse) => {}
                Err(error) => return Err(error),
            }
        }
    }
    tx.commit()?;
    Ok(count)
}
