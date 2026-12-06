//! The phone database remains in private app data. Android can place the
//! media tree on its app-specific Music volume without changing stored paths.

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use mt_db::device::DeviceStore;
use rusqlite::Connection;
use serde_json::Value;

const MUSIC_ROOT: &str = "storage.music_root";

/// Use the recorded volume when available. Never fork an existing library
/// into another volume if Android temporarily cannot mount the first one.
pub(crate) fn open_root(
    db: &Connection,
    internal: &Path,
    requested: Option<&Path>,
) -> Result<PathBuf> {
    let existing = stored_root(db)?;
    let root = match (existing, requested) {
        (None, None) => return Ok(internal.to_path_buf()),
        (None, Some(path)) => {
            let selected = path
                .canonicalize()
                .context("The phone's Music storage is unavailable")?;
            ensure!(selected.is_dir(), "Music storage is not a directory");
            let canonical_internal = internal.canonicalize()?;
            ensure!(
                !overlaps_legacy_media(&canonical_internal, &selected),
                "Music storage cannot be nested under the old media tree"
            );
            let name = selected
                .to_str()
                .context("The Music path is not valid text")?;
            // Set the destination before moving any tracks. Reopening after
            // an interruption resumes the same migration without losing paths.
            DeviceStore::new(db).set_state(MUSIC_ROOT, &Value::String(name.to_owned()))?;
            selected
        }
        (Some(saved), _) => saved
            .canonicalize()
            .context("The saved Music storage is unavailable")?,
    };
    if root != internal {
        migrate_tree(&internal.join("music"), &root.join("music"))
            .context("Could not move existing music to the app's Music directory")?;
        migrate_tree(&internal.join("tmp/sync"), &root.join("tmp/sync"))
            .context("Could not move incomplete downloads to Music storage")?;
    }
    Ok(root)
}

fn overlaps_legacy_media(internal: &Path, selected: &Path) -> bool {
    let Ok(relative) = selected.strip_prefix(internal) else {
        return false;
    };
    // APFS and NTFS can treat Music and music as the same directory.
    let mut parts = relative.iter();
    let Some(first) = parts.next() else {
        return false;
    };
    first.eq_ignore_ascii_case("music")
        || (first.eq_ignore_ascii_case("tmp")
            && parts
                .next()
                .is_some_and(|part| part.eq_ignore_ascii_case("sync")))
}

fn stored_root(db: &Connection) -> Result<Option<PathBuf>> {
    match DeviceStore::new(db).state(MUSIC_ROOT)? {
        None => Ok(None),
        Some(Value::String(path)) => Ok(Some(path.into())),
        Some(_) => anyhow::bail!("The saved Music location is invalid"),
    }
}

/// The media root used by the opened library, also used by the sync worker.
pub(crate) fn root_for_sync(db_path: &Path) -> Result<PathBuf> {
    let db = mt_db::open_device(db_path).context("Could not read the phone's Music location")?;
    if let Some(saved) = stored_root(&db)? {
        return saved
            .canonicalize()
            .context("The saved Music storage is unavailable");
    }
    Ok(mt_sync_client::device::library_root(db_path))
}

fn migrate_tree(from: &Path, to: &Path) -> io::Result<()> {
    match fs::symlink_metadata(from) {
        Ok(entry) if entry.is_dir() => {}
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a media directory",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    }
    let entries = fs::read_dir(from)?;
    for entry in entries {
        let entry = entry?;
        let target = to.join(entry.file_name());
        let typ = entry.file_type()?;
        if typ.is_dir() {
            migrate_tree(&entry.path(), &target)?;
        } else if typ.is_file() {
            fs::create_dir_all(to)?;
            relocate(&entry.path(), &target)?;
        }
    }
    // Never recurse through symlinks or remove anything unexpected.
    match fs::remove_dir(from) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::DirectoryNotEmpty => Ok(()),
        Err(error) => Err(error),
    }
}

fn fingerprint(path: &Path) -> io::Result<[u8; 32]> {
    let mut file = fs::File::open(path)?;
    let mut hash = blake3::Hasher::new();
    let mut buffer = [0u8; 65_536];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
    }
    Ok(*hash.finalize().as_bytes())
}

fn relocate(from: &Path, to: &Path) -> io::Result<()> {
    match fs::symlink_metadata(to) {
        Ok(meta) if meta.is_file() => {
            let original_len = fs::metadata(from)?.len();
            let same = original_len == meta.len() && fingerprint(from)? == fingerprint(to)?;
            if same {
                return fs::remove_file(from);
            }
            if to.extension().is_some_and(|ext| ext == "part") {
                // An unfinished file is re-verified by the downloader.
                if meta.len() >= original_len {
                    return fs::remove_file(from);
                }
            } else {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "conflicting Music files; both copies were preserved",
                ));
            }
        }
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Music destination is not a file",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }

    if fs::rename(from, to).is_ok() {
        return Ok(());
    }
    copy_then_retire(from, to)
}

fn copy_then_retire(from: &Path, to: &Path) -> io::Result<()> {
    // External emulated storage can be a different filesystem. A killed
    // copy leaves only this temporary path, never a truncated final file.
    let mut name = to.as_os_str().to_owned();
    name.push(".migrating");
    let copying = PathBuf::from(name);
    let mut source = fs::File::open(from)?;
    let mut staged = fs::File::create(&copying)?;
    io::copy(&mut source, &mut staged)?;
    // Windows requires a writable handle for FlushFileBuffers. Close both
    // handles before renaming the copy and retiring the original.
    staged.sync_all()?;
    drop(staged);
    drop(source);
    fs::rename(&copying, to)?;
    fs::remove_file(from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_keeps_paths_and_recovers_after_copy_before_source_cleanup() -> Result<()> {
        let app = tempfile::tempdir()?;
        let native = app.path().join("support");
        let music = app.path().join("Android/data/mytunes/files/Music");
        fs::create_dir_all(native.join("music/aa"))?;
        fs::create_dir_all(native.join("tmp/sync/bb"))?;
        fs::create_dir_all(music.join("music/aa"))?;
        fs::write(native.join("music/aa/track.wav"), b"a complete older track")?;
        fs::write(
            native.join("tmp/sync/bb/track.wav.part"),
            b"some resumable bytes",
        )?;
        fs::write(music.join("music/aa/track.wav"), b"a complete older track")?;
        let db_path = native.join("device.sqlite");
        let db = mt_db::open_device(&db_path)?;
        let device_root = open_root(&db, &native, Some(&music))?;
        assert_eq!(device_root, music.canonicalize()?);
        assert_eq!(root_for_sync(&db_path)?, device_root);
        assert!(!native.join("music/aa/track.wav").exists());
        assert!(!native.join("tmp/sync/bb/track.wav.part").exists());
        assert_eq!(
            fs::read(music.join("music/aa/track.wav"))?,
            b"a complete older track"
        );
        assert_eq!(
            fs::read(music.join("tmp/sync/bb/track.wav.part"))?,
            b"some resumable bytes"
        );

        // Database stays on the internal volume and reopening doesn't require
        // another platform-channel reply.
        assert!(db_path.is_file());
        assert_eq!(open_root(&db, &native, None)?, device_root);
        assert!(open_root(&db, &native, Some(&app.path().join("different"))).is_ok());
        Ok(())
    }

    #[test]
    fn cross_volume_copy_replaces_an_interrupted_temporary_file() -> Result<()> {
        let app = tempfile::tempdir()?;
        let source = app.path().join("original.wav");
        let destination = app.path().join("moved.wav");
        let staging = app.path().join("moved.wav.migrating");
        fs::write(&source, b"complete bytes from the private volume")?;
        fs::write(&staging, b"partial copy")?;
        copy_then_retire(&source, &destination)?;
        assert_eq!(
            fs::read(destination)?,
            b"complete bytes from the private volume"
        );
        assert!(!source.exists());
        assert!(!staging.exists());
        Ok(())
    }

    #[test]
    fn a_missing_recorded_volume_does_not_create_a_second_library() -> Result<()> {
        let app = tempfile::tempdir()?;
        let internal = app.path().join("support");
        let root = app.path().join("external/Music");
        fs::create_dir_all(&internal)?;
        fs::create_dir_all(&root)?;
        let db_path = internal.join("device.sqlite");
        let db = mt_db::open_device(&db_path)?;
        open_root(&db, &internal, Some(&root))?;
        fs::remove_dir(&root)?;
        assert!(open_root(&db, &internal, None).is_err());
        assert!(root_for_sync(&db_path).is_err());
        Ok(())
    }

    #[test]
    fn rejects_media_roots_that_alias_a_legacy_tree_on_case_insensitive_filesystems() -> Result<()>
    {
        let app = tempfile::tempdir()?;
        let root = app.path().join("Music");
        fs::create_dir(&root)?;
        let db = mt_db::open_device(app.path().join("device.sqlite"))?;
        assert!(open_root(&db, app.path(), Some(&root)).is_err());
        assert!(root.is_dir());
        assert!(stored_root(&db)?.is_none());
        Ok(())
    }
}
