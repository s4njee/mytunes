//! Portable paths for files managed by MyTunes.

use std::io;
use std::path::{Path, PathBuf};

pub(crate) fn component(value: &str, fallback: &str) -> String {
    let mut safe = String::new();
    for ch in value.trim().chars() {
        if safe.len() + ch.len_utf8() > 74 {
            break;
        }
        safe.push(if ch.is_control() || "<>:\"/\\|?*".contains(ch) {
            '_'
        } else {
            ch
        });
    }
    let safe = safe.trim_matches([' ', '.']);
    if safe.is_empty() {
        return fallback.into();
    }
    let stem = safe
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let reserved = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|suffix| {
            matches!(
                suffix,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    });
    if reserved {
        format!("_{safe}")
    } else {
        safe.into()
    }
}

pub(crate) fn relative_path(source: &Path, tags: &mt_meta::TrackMetadata) -> PathBuf {
    let artist = tags
        .album_artist
        .as_deref()
        .filter(|name| !name.trim().is_empty())
        .or(tags.artist.as_deref())
        .unwrap_or_default();
    let album = tags.album.as_deref().unwrap_or_default();
    let title = component(&tags.title, "Untitled");
    let disc = tags.disc_number.unwrap_or(1);
    let track = tags.track_number.unwrap_or(0);
    let ext = source
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default();
    let ext = component(&ext.to_ascii_lowercase(), "audio");
    PathBuf::from(component(artist, "Unknown Artist"))
        .join(component(album, "Unknown Album"))
        .join(format!("{disc}-{track:02} {title}.{ext}"))
}

pub(crate) fn choose_path(
    db: &rusqlite::Connection,
    root: &Path,
    relative: &Path,
    same: Option<&Path>,
) -> io::Result<PathBuf> {
    use std::fs;

    fs::create_dir_all(root)?;
    let canonical = root.canonicalize()?;
    let parent = relative
        .parent()
        .ok_or_else(|| io::Error::other("missing media directory"))?;
    let mut directory = canonical.clone();
    for level in parent {
        directory.push(level);
        match fs::create_dir(&directory) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
        if !fs::symlink_metadata(&directory)?.is_dir()
            || !directory.canonicalize()?.starts_with(&canonical)
        {
            return Err(io::Error::other("invalid managed media directory"));
        }
    }
    let stem = relative
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or_else(|| io::Error::other("invalid media name"))?;
    let ext = relative
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("audio");
    let mut busy = db
        .prepare_cached("SELECT 1 FROM tracks WHERE file_path = ?1")
        .map_err(io::Error::other)?;
    for number in 1..10000 {
        let name = if number == 1 {
            format!("{stem}.{ext}")
        } else {
            format!("{stem} ({number}).{ext}")
        };
        let candidate = directory.join(name);
        if same == Some(candidate.as_path()) {
            return Ok(candidate);
        }
        let mut on_disk = false;
        match fs::symlink_metadata(&candidate) {
            Ok(_) => on_disk = true,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let string = candidate
            .to_str()
            .ok_or_else(|| io::Error::other("non-Unicode media path"))?;
        if !on_disk && !busy.exists([string]).map_err(io::Error::other)? {
            return Ok(candidate);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "too many files with the same organized name",
    ))
}

#[cfg(test)]
mod tests {
    use super::component;

    #[test]
    fn path_components_are_portable_and_bounded() {
        assert_eq!(component("b/\\ad:*? ", "missing"), "b__ad___");
        assert_eq!(component("..", "missing"), "missing");
        assert_eq!(component("cOn.txt", "missing"), "_cOn.txt");
        assert_eq!(component("LPT²", "missing"), "_LPT²");
        assert!(component(&"🎶".repeat(80), "missing").len() <= 74);
    }
}
