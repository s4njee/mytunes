//! Mobile library reads, thumbnail cache, state and event log.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use anyhow::{Context, Result, anyhow, ensure};
use flutter_rust_bridge::frb;
use mt_db::device::{DeviceEvent, DeviceEventKind, DeviceStore};
use rusqlite::{Connection, OptionalExtension, Params, Row, params};

const MAX_PAGE: u32 = 200;
const TRACK_FIELDS: &str = "t.id, t.title, t.artist, t.album, t.duration_ms, t.artwork_id,
    t.codec, t.sample_rate, t.bit_depth, t.bitrate, t.disc_no, t.track_no";
pub(super) const ALBUM_ARTIST: &str = "CASE WHEN t.compilation THEN 'Various Artists'
    ELSE coalesce(nullif(t.album_artist, ''), nullif(t.artist, '')) END";

/// One opened device library and its lazily initialized player.
#[frb(opaque)]
pub struct DeviceLibrary {
    db: Mutex<Connection>,
    pub(super) root: PathBuf,
    pub(super) db_path: PathBuf,
    pub(super) player: Mutex<Option<super::playback::DevicePlayer>>,
}

/// Open or migrate a device database and use its recorded media directory.
pub fn open_device_db(path: String) -> Result<DeviceLibrary> {
    open_library(path, None)
}

/// Open the private device database with audio in the system Music directory.
pub fn open_device_db_with_music(path: String, music: String) -> Result<DeviceLibrary> {
    open_library(path, Some(Path::new(&music)))
}

fn open_library(path: String, music: Option<&Path>) -> Result<DeviceLibrary> {
    let db = mt_db::open_device(&path).context("Could not open the device library")?;
    let file = fs::canonicalize(path).context("Could not resolve the device library path")?;
    let internal = file.parent().context("The library file has no directory")?;
    let root = crate::media_storage::open_root(&db, internal, music)?;
    Ok(DeviceLibrary {
        db: Mutex::new(db),
        root,
        db_path: file,
        player: Mutex::new(None),
    })
}

/// A window into an ordered list. A request can contain up to 200 items.
pub struct LibraryPage {
    pub offset: u32,
    pub limit: u32,
}

impl LibraryPage {
    fn validate(&self) -> Result<()> {
        ensure!(
            self.limit <= MAX_PAGE,
            "A library page can contain at most {MAX_PAGE} items"
        );
        Ok(())
    }
}

/// Counts for the mobile library display.
pub struct LibraryCounts {
    pub songs: u32,
    pub albums: u32,
    pub artists: u32,
    pub playlists: u32,
}

/// All the fields that distinguish one album in the device schema.
pub struct AlbumId {
    pub title: String,
    pub artist: Option<String>,
    pub year: Option<i32>,
    pub compilation: bool,
}

/// Album metadata and the identity accepted by `album_tracks`.
pub struct DeviceAlbum {
    pub id: AlbumId,
    pub track_count: u32,
    pub artwork_id: Option<String>,
}

/// A credited track artist and their song count.
pub struct DeviceArtist {
    pub name: String,
    pub track_count: u32,
}

/// A metadata field that the phone can group its local tracks by.
pub enum BrowseFacet {
    Artist,
    Genre,
    Composer,
}

/// One value in a metadata group, and the number of matching tracks.
pub struct BrowseGroup {
    pub name: String,
    pub track_count: u32,
}

/// The tags inherited from the preceding Music menus. `None` leaves a tag unfiltered.
#[derive(Default)]
pub struct BrowseFilter {
    pub artist: Option<String>,
    pub genre: Option<String>,
    pub composer: Option<String>,
    /// Exclude songs marked Skip when shuffling from a generated queue.
    pub for_shuffle: Option<bool>,
}

const BROWSE_FILTER: &str = "(?1 IS NULL OR t.artist = ?1)
    AND (?2 IS NULL OR t.genre = ?2) AND (?3 IS NULL OR t.composer = ?3)";
const SONG_ORDER: &str = "t.sort_key IS NULL, t.sort_key, t.title COLLATE mytunes_unicode_v1, t.id";
const ALBUM_ORDER: &str =
    "album COLLATE mytunes_unicode_v1, group_artist COLLATE mytunes_unicode_v1,
    year, compilation, album, group_artist";
const ALBUM_TRACK_ORDER: &str = "coalesce(nullif(t.disc_no, 0), 1), t.track_no IS NULL,
    t.track_no, t.title COLLATE mytunes_unicode_v1, t.id";

/// Display metadata for a locally stored track. Playback takes the ID.
pub struct DeviceTrack {
    pub id: String,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub duration_ms: Option<i64>,
    pub artwork_id: Option<String>,
    pub codec: Option<String>,
    pub sample_rate: Option<u32>,
    pub bit_depth: Option<u32>,
    pub bitrate: Option<u32>,
    pub disc_number: Option<u32>,
    pub track_number: Option<u32>,
}

/// The paged Music lists that have a title-sorted alphabet index.
pub enum AlphabetList {
    Songs,
    Albums,
}

/// The first row of a contiguous run of the same display initial.
pub struct AlphabetAnchor {
    pub index: u32,
    pub letter: String,
}

/// Playlist metadata and hierarchy, in stored display order.
pub struct DevicePlaylist {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub parent_id: Option<String>,
    pub track_count: u32,
}

/// Available artwork thumbnail sizes.
pub enum ThumbnailSize {
    Small,
    Large,
}

/// Kind of change to add to the device event log.
pub enum LibraryEventKind {
    Play,
    Skip,
    Rating,
    OnTheGo,
}

/// An event with its caller-supplied UUID and JSON object payload.
pub struct LibraryEvent {
    pub id: String,
    pub timestamp_ms: i64,
    pub kind: LibraryEventKind,
    pub payload_json: String,
}

impl DeviceLibrary {
    pub(super) fn connection(&self) -> Result<MutexGuard<'_, Connection>> {
        self.db
            .lock()
            .map_err(|_| anyhow!("The device library was interrupted. Reopen it to retry."))
    }

    /// Close the database and stop the audio worker off the Dart isolate.
    pub fn close(self) {
        drop(self);
    }

    /// Count tracks, album groups, credited artists and playlists.
    pub fn library_counts(&self) -> Result<LibraryCounts> {
        Ok(self.connection()?.query_row(
            "SELECT (SELECT count(*) FROM tracks), (SELECT count(*) FROM albums),
                    (SELECT count(DISTINCT artist) FROM tracks WHERE trim(artist) <> ''),
                    (SELECT count(*) FROM playlists)",
            [],
            |row| {
                Ok(LibraryCounts {
                    songs: row.get(0)?,
                    albums: row.get(1)?,
                    artists: row.get(2)?,
                    playlists: row.get(3)?,
                })
            },
        )?)
    }

    /// Return album groups ordered by title, then artist and release.
    pub fn albums(&self, page: LibraryPage) -> Result<Vec<DeviceAlbum>> {
        page.validate()?;
        self.rows(
            &format!(
                "SELECT album, group_artist, year, compilation, track_count, artwork_id
                      FROM albums ORDER BY {ALBUM_ORDER} LIMIT ?1 OFFSET ?2"
            ),
            params![page.limit, page.offset],
            |row| {
                Ok(DeviceAlbum {
                    id: AlbumId {
                        title: row.get(0)?,
                        artist: row.get(1)?,
                        year: row.get(2)?,
                        compilation: row.get(3)?,
                    },
                    track_count: row.get(4)?,
                    artwork_id: row.get(5)?,
                })
            },
        )
    }

    /// Return one album's tracks in disc and track order.
    pub fn album_tracks(&self, id: AlbumId) -> Result<Vec<DeviceTrack>> {
        self.rows(
            &format!("SELECT {TRACK_FIELDS} FROM tracks t
                      WHERE t.album = ?1 AND ({ALBUM_ARTIST}) IS ?2 AND t.year IS ?3 AND t.compilation = ?4
                      ORDER BY coalesce(nullif(t.disc_no, 0), 1), t.track_no IS NULL, t.track_no,
                               t.title COLLATE mytunes_unicode_v1, t.id"),
            params![id.title, id.artist, id.year, id.compilation],
            read_track,
        )
    }

    /// Return each credited artist once, with their track count.
    pub fn artists(&self) -> Result<Vec<DeviceArtist>> {
        self.rows(
            "SELECT artist, count(*) FROM tracks WHERE trim(artist) <> '' GROUP BY artist
             ORDER BY mytunes_artist_v1(artist) COLLATE mytunes_unicode_v1, artist",
            [],
            |row| {
                Ok(DeviceArtist {
                    name: row.get(0)?,
                    track_count: row.get(1)?,
                })
            },
        )
    }

    /// List the tagged groups inside the current Music menu, with track counts.
    pub fn browse_groups(
        &self,
        facet: BrowseFacet,
        filter: BrowseFilter,
    ) -> Result<Vec<BrowseGroup>> {
        let (column, sort) = match facet {
            BrowseFacet::Artist => ("t.artist", "mytunes_artist_v1(t.artist)"),
            BrowseFacet::Genre => ("t.genre", "t.genre"),
            BrowseFacet::Composer => ("t.composer", "t.composer"),
        };
        self.rows(
            &format!(
                "SELECT {column}, count(*) FROM tracks t
                 WHERE {BROWSE_FILTER} AND trim({column}) <> ''
                 GROUP BY {column} ORDER BY {sort} COLLATE mytunes_unicode_v1, {column}"
            ),
            params![filter.artist, filter.genre, filter.composer],
            |row| {
                Ok(BrowseGroup {
                    name: row.get(0)?,
                    track_count: row.get(1)?,
                })
            },
        )
    }

    /// List albums within the selected artist, genre or composer, retaining release identity.
    pub fn browse_albums(&self, filter: BrowseFilter) -> Result<Vec<DeviceAlbum>> {
        self.rows(
            &format!(
                "SELECT t.album, ({ALBUM_ARTIST}) AS group_artist, t.year, t.compilation,
                        count(*), min(t.artwork_id) FROM tracks t
                 WHERE {BROWSE_FILTER} AND trim(t.album) <> ''
                 GROUP BY t.album, group_artist, t.year, t.compilation
                 ORDER BY t.album COLLATE mytunes_unicode_v1, group_artist COLLATE mytunes_unicode_v1,
                          t.year, t.compilation, t.album, group_artist"
            ),
            params![filter.artist, filter.genre, filter.composer],
            |row| {
                Ok(DeviceAlbum {
                    id: AlbumId {
                        title: row.get(0)?, artist: row.get(1)?, year: row.get(2)?, compilation: row.get(3)?,
                    },
                    track_count: row.get(4)?,
                    artwork_id: row.get(5)?,
                })
            },
        )
    }

    /// Read a scoped playback list, in song order or in disc/track order for one album.
    pub fn browse_songs(
        &self,
        filter: BrowseFilter,
        album: Option<AlbumId>,
    ) -> Result<Vec<DeviceTrack>> {
        let shuffle = if filter.for_shuffle.unwrap_or(false) {
            " AND t.skip_when_shuffling = 0"
        } else {
            ""
        };
        match album {
            None => self.rows(
                &format!("SELECT {TRACK_FIELDS} FROM tracks t WHERE {BROWSE_FILTER}{shuffle} ORDER BY {SONG_ORDER}"),
                params![filter.artist, filter.genre, filter.composer],
                read_track,
            ),
            Some(album) => self.rows(
                &format!("SELECT {TRACK_FIELDS} FROM tracks t WHERE {BROWSE_FILTER}
                           AND t.album = ?4 AND ({ALBUM_ARTIST}) IS ?5 AND t.year IS ?6
                           AND t.compilation = ?7{shuffle} ORDER BY {ALBUM_TRACK_ORDER}"),
                params![filter.artist, filter.genre, filter.composer, album.title, album.artist, album.year, album.compilation],
                read_track,
            ),
        }
    }

    /// Return a page of songs using the synced sort keys when present.
    pub fn songs(&self, page: LibraryPage) -> Result<Vec<DeviceTrack>> {
        page.validate()?;
        self.rows(
            &format!(
                "SELECT {TRACK_FIELDS} FROM tracks t ORDER BY {SONG_ORDER} LIMIT ?1 OFFSET ?2"
            ),
            params![page.limit, page.offset],
            read_track,
        )
    }

    /// Scan initials in the exact page order, only when requested by a fast wheel scroll.
    pub fn alphabet_anchors(&self, list: AlphabetList) -> Result<Vec<AlphabetAnchor>> {
        let sql = match list {
            AlphabetList::Songs => format!("SELECT t.title FROM tracks t ORDER BY {SONG_ORDER}"),
            AlphabetList::Albums => format!("SELECT album FROM albums ORDER BY {ALBUM_ORDER}"),
        };
        let db = self.connection()?;
        let mut query = db.prepare_cached(&sql)?;
        let mut rows = query.query([])?;
        let mut index = 0;
        let mut anchors: Vec<AlphabetAnchor> = Vec::new();
        while let Some(row) = rows.next()? {
            let title: Option<String> = row.get(0)?;
            let letter = alphabet_letter(title.as_deref());
            if anchors
                .last()
                .is_none_or(|previous| previous.letter != letter)
            {
                anchors.push(AlphabetAnchor { index, letter });
            }
            index += 1;
        }
        Ok(anchors)
    }

    /// Read tracks in the requested order, retaining repeats and skipping removed IDs.
    pub fn tracks_by_ids(&self, ids: Vec<String>) -> Result<Vec<DeviceTrack>> {
        self.rows(
            &format!(
                "SELECT {TRACK_FIELDS} FROM json_each(?1) saved
                 JOIN tracks t ON t.id = saved.value ORDER BY saved.key"
            ),
            [serde_json::to_string(&ids)?],
            read_track,
        )
    }

    /// List the phone's editable On-The-Go draft in append order.
    pub fn on_the_go_tracks(&self) -> Result<Vec<DeviceTrack>> {
        self.rows(
            &format!(
                "SELECT {TRACK_FIELDS} FROM on_the_go_items o
                 JOIN tracks t ON t.id = o.track_id ORDER BY o.position"
            ),
            [],
            read_track,
        )
    }

    /// Append the selected track or album's ordered tracks to On-The-Go.
    pub fn append_on_the_go(&self, track_ids: Vec<String>) -> Result<u32> {
        let db = self.connection()?;
        Ok(u32::try_from(
            DeviceStore::new(&db).append_on_the_go(&track_ids)?,
        )?)
    }

    /// Clear the editable On-The-Go draft without altering an in-flight snapshot.
    pub fn clear_on_the_go(&self) -> Result<()> {
        let db = self.connection()?;
        DeviceStore::new(&db).clear_on_the_go()?;
        Ok(())
    }

    /// Return playlists and folders in their stored order.
    pub fn playlists(&self) -> Result<Vec<DevicePlaylist>> {
        self.rows(
            "SELECT p.id, p.name, p.kind, p.parent_id,
                    (SELECT count(*) FROM playlist_items WHERE playlist_id = p.id)
             FROM playlists p ORDER BY p.sort_order, p.name COLLATE mytunes_unicode_v1, p.id",
            [],
            |row| {
                Ok(DevicePlaylist {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    kind: row.get(2)?,
                    parent_id: row.get(3)?,
                    track_count: row.get(4)?,
                })
            },
        )
    }

    /// Return a playlist's tracks in position order, including repeated tracks.
    pub fn playlist_tracks(&self, id: String) -> Result<Vec<DeviceTrack>> {
        self.rows(
            &format!(
                "SELECT {TRACK_FIELDS} FROM playlist_items p JOIN tracks t ON t.id = p.track_id
                      WHERE p.playlist_id = ?1 ORDER BY p.position"
            ),
            [id],
            read_track,
        )
    }

    /// Directory containing the audio tree. On Android this is the app's
    /// external Music storage, not the private directory holding SQLite.
    pub fn media_root(&self) -> Result<String> {
        Ok(self
            .root
            .to_str()
            .context("The Music path is not valid text")?
            .to_owned())
    }

    /// Materialize an immutable thumbnail beside the device database, if present.
    pub fn artwork_path(&self, id: String, size: ThumbnailSize) -> Result<Option<String>> {
        let (size, pixels) = match size {
            ThumbnailSize::Small => (mt_db::ArtworkSize::Small, 300),
            ThumbnailSize::Large => (mt_db::ArtworkSize::Large, 600),
        };
        let cache = self
            .db_path
            .parent()
            .context("The library file has no directory")?
            .join("artwork-cache");
        let key = blake3::hash(id.as_bytes());
        let path = cache.join(format!("{key}-{pixels}.jpg"));
        if !path.is_file() {
            let bytes = {
                let db = self.connection()?;
                mt_db::artwork_thumbnail(&db, &id, size)?
            };
            let Some(bytes) = bytes else { return Ok(None) };
            fs::create_dir_all(&cache)?;
            let mut file = tempfile::NamedTempFile::new_in(cache)?;
            file.write_all(&bytes)?;
            file.persist(&path).map_err(|error| error.error)?;
        }
        Ok(Some(
            path.into_os_string()
                .into_string()
                .map_err(|_| anyhow!("Artwork path is not valid text"))?,
        ))
    }

    /// Read a JSON setting. Missing keys return `None`; JSON null returns `"null"`.
    pub fn settings_get(&self, key: String) -> Result<Option<String>> {
        let db = self.connection()?;
        Ok(DeviceStore::new(&db)
            .state(&key)?
            .map(|value| value.to_string()))
    }

    /// Replace one JSON setting.
    pub fn settings_set(&self, key: String, value_json: String) -> Result<()> {
        let value = serde_json::from_str(&value_json).context("Invalid JSON setting")?;
        let db = self.connection()?;
        Ok(DeviceStore::new(&db).set_state(&key, &value)?)
    }

    /// Read a track's local 0–5 star rating, including any unsynced edit.
    pub fn track_rating(&self, id: String) -> Result<Option<u8>> {
        Ok(self
            .connection()?
            .query_row(
                "SELECT rating / 20 FROM tracks WHERE id = ?1",
                [id],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Set 0–5 stars and queue the change for the desktop in the same transaction.
    pub fn rate_track(&self, id: String, stars: u8) -> Result<()> {
        ensure!(stars <= 5, "Rating must be between zero and five stars");
        let track: uuid::Uuid = id.parse().context("Rating track must be a UUID")?;
        let key = track.to_string();
        let rating = i64::from(stars) * 20;
        let mut db = self.connection()?;
        let tx = db.transaction()?;
        let (old, previous_ts): (i64, Option<i64>) = tx
            .query_row(
                "SELECT rating, rating_updated_at FROM tracks WHERE id = ?1",
                [&key],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .context("Rating track is not in the device library")?;
        if old == rating {
            return Ok(());
        }
        let now: i64 = tx.query_row(
            "SELECT CAST(unixepoch('subsec') * 1000 AS INTEGER)",
            [],
            |r| r.get(0),
        )?;
        // The desktop merges by timestamp. Preserve the order when several
        // wheel detents arrive in one frame or the phone's clock goes back.
        let ts = if let Some(prior) = previous_ts {
            now.max(prior.checked_add(1).context("Rating timestamp overflow")?)
        } else {
            now
        };
        let event = DeviceEvent {
            event_id: uuid::Uuid::new_v4(),
            ts,
            kind: DeviceEventKind::Rating,
            payload: [
                ("track".to_owned(), key.clone().into()),
                ("rating".to_owned(), rating.into()),
            ]
            .into_iter()
            .collect(),
        };
        write_rating(&tx, &event, &key, rating)?;
        tx.commit()?;
        Ok(())
    }

    /// Append one event for future sync. A rating also updates the local track atomically.
    pub fn record_event(&self, event: LibraryEvent) -> Result<()> {
        let kind = match event.kind {
            LibraryEventKind::Play => DeviceEventKind::Play,
            LibraryEventKind::Skip => DeviceEventKind::Skip,
            LibraryEventKind::Rating => DeviceEventKind::Rating,
            LibraryEventKind::OnTheGo => DeviceEventKind::OnTheGo,
        };
        let event = DeviceEvent {
            event_id: event.id.parse().context("Event ID must be a UUID")?,
            ts: event.timestamp_ms,
            kind,
            payload: serde_json::from_str(&event.payload_json)
                .context("Event payload must be a JSON object")?,
        };
        let mut db = self.connection()?;
        if kind == DeviceEventKind::Rating {
            let track: uuid::Uuid = event
                .payload
                .get("track")
                .and_then(|value| value.as_str())
                .context("Rating requires a track UUID")?
                .parse()
                .context("Rating track must be a UUID")?;
            let rating = event
                .payload
                .get("rating")
                .and_then(serde_json::Value::as_u64)
                .filter(|value| *value <= 100 && *value % 20 == 0)
                .context("Rating must be on the 0–100 scale in steps of 20")?
                as i64;
            let key = track.to_string();
            let tx = db.transaction()?;
            let exists: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM tracks WHERE id = ?1)",
                [&key],
                |row| row.get(0),
            )?;
            ensure!(exists, "Rating track is not in the device library");
            write_rating(&tx, &event, &key, rating)?;
            tx.commit()?;
            return Ok(());
        }
        Ok(DeviceStore::new(&db).append_event(&event)?)
    }

    fn rows<T>(
        &self,
        sql: &str,
        args: impl Params,
        read: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>> {
        let db = self.connection()?;
        let mut query = db.prepare_cached(sql)?;
        Ok(query
            .query_map(args, read)?
            .collect::<rusqlite::Result<_>>()?)
    }
}

fn alphabet_letter(title: Option<&str>) -> String {
    title
        .and_then(|title| title.trim_start().chars().next())
        .filter(|initial| initial.is_alphabetic())
        .map(|initial| initial.to_uppercase().collect())
        .unwrap_or_else(|| "#".into())
}

fn write_rating(tx: &Connection, event: &DeviceEvent, id: &str, value: i64) -> Result<()> {
    DeviceStore::new(tx).append_event(event)?;
    tx.execute(
        "UPDATE tracks SET rating = ?2, rating_updated_at = ?3 WHERE id = ?1
         AND (rating_updated_at IS NULL OR rating_updated_at < ?3)",
        params![id, value, event.ts],
    )?;
    Ok(())
}

fn read_track(row: &Row<'_>) -> rusqlite::Result<DeviceTrack> {
    Ok(DeviceTrack {
        id: row.get(0)?,
        title: row.get(1)?,
        artist: row.get(2)?,
        album: row.get(3)?,
        duration_ms: row.get(4)?,
        artwork_id: row.get(5)?,
        codec: row.get(6)?,
        sample_rate: row.get(7)?,
        bit_depth: row.get(8)?,
        bitrate: row.get(9)?,
        disc_number: row.get(10)?,
        track_number: row.get(11)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_paged_songs_album_groups_and_repeated_playlist_entries() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = open_device_db(dir.path().join("device.sqlite").display().to_string())?;
        library.connection()?.execute_batch(
            "INSERT INTO artwork VALUES ('cover', X'00', X'01');
             INSERT INTO tracks (id, rel_path, title, artist, album, compilation, year, disc_no, track_no, sort_key, artwork_id) VALUES
                ('a', 'music/a.wav', 'Zulu', 'Juno', 'Sessions', 1, NULL, 2, 1, X'00', 'cover'),
                ('b', 'music/b.wav', 'Écho', 'Élodie', 'Sessions', 1, NULL, 1, 2, NULL, 'cover'),
                ('c', 'music/c.wav', 'Dawn', 'Juno', 'Sessions', 0, NULL, NULL, NULL, NULL, NULL);
             INSERT INTO playlists (id, name, kind) VALUES ('mix', 'Mix', 'otg');
             INSERT INTO playlist_items VALUES ('mix', 0, 'b'), ('mix', 1, 'a'), ('mix', 2, 'b');",
        )?;
        let counts = library.library_counts()?;
        assert_eq!(
            (
                counts.songs,
                counts.albums,
                counts.artists,
                counts.playlists
            ),
            (3, 2, 2, 1)
        );
        assert_eq!(
            library.songs(LibraryPage {
                offset: 1,
                limit: 1
            })?[0]
                .id,
            "c"
        );
        assert!(
            library
                .songs(LibraryPage {
                    offset: 0,
                    limit: MAX_PAGE + 1
                })
                .is_err()
        );
        assert!(
            library
                .alphabet_anchors(AlphabetList::Songs)?
                .iter()
                .map(|anchor| (anchor.index, anchor.letter.as_str()))
                .eq([(0, "Z"), (1, "D"), (2, "É")])
        );
        assert!(
            library
                .alphabet_anchors(AlphabetList::Albums)?
                .iter()
                .map(|anchor| (anchor.index, anchor.letter.as_str()))
                .eq([(0, "S")])
        );
        let compilation = library
            .albums(LibraryPage {
                offset: 0,
                limit: 2,
            })?
            .into_iter()
            .find(|album| album.id.compilation)
            .context("missing compilation")?;
        assert_eq!(compilation.id.artist.as_deref(), Some("Various Artists"));
        assert_eq!(compilation.artwork_id.as_deref(), Some("cover"));
        let album_tracks = library.album_tracks(compilation.id)?;
        assert!(
            album_tracks
                .iter()
                .map(|track| track.id.as_str())
                .eq(["b", "a"])
        );
        assert_eq!(library.artists()?[0].name, "Élodie");
        assert_eq!(library.playlists()?[0].track_count, 3);
        let playlist_tracks = library.playlist_tracks("mix".into())?;
        assert!(
            playlist_tracks
                .iter()
                .map(|track| track.id.as_str())
                .eq(["b", "a", "b"])
        );
        assert!(
            library
                .tracks_by_ids(vec!["b".into(), "missing".into(), "c".into(), "b".into()])?
                .iter()
                .map(|track| track.id.as_str())
                .eq(["b", "c", "b"])
        );

        let small = library
            .artwork_path("cover".into(), ThumbnailSize::Small)?
            .context("missing thumbnail")?;
        let large = library
            .artwork_path("cover".into(), ThumbnailSize::Large)?
            .context("missing thumbnail")?;
        assert_ne!(small, large);
        assert_eq!(fs::read(small)?, [0]);
        assert_eq!(fs::read(large)?, [1]);
        assert!(
            library
                .artwork_path("../cover".into(), ThumbnailSize::Small)?
                .is_none()
        );
        Ok(())
    }

    #[test]
    fn music_filters_keep_genre_artist_and_album_release_scoped() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = open_device_db(dir.path().join("device.sqlite").display().to_string())?;
        library.connection()?.execute_batch(
            "INSERT INTO tracks (id, rel_path, artist, album, genre, composer, year, disc_no, track_no) VALUES
                 ('a', 'music/a.wav', 'Élodie', 'Same Title', 'Jazz', 'Jo', 2020, 2, 1),
                 ('b', 'music/b.wav', 'Élodie', 'Same Title', 'Jazz', 'Jo', 2020, 1, 2),
                 ('c', 'music/c.wav', 'Élodie', 'Same Title', 'Jazz', 'Na', 2021, 1, 1),
                 ('d', 'music/d.wav', 'Élodie', 'Same Title', 'Folk', 'Na', 2020, 1, 1),
                 ('e', 'music/e.wav', 'The Grove', '', 'Folk', '   ', NULL, NULL, NULL);",
        )?;
        let jazz = || BrowseFilter {
            genre: Some("Jazz".into()),
            ..Default::default()
        };
        let artist = || BrowseFilter {
            artist: Some("Élodie".into()),
            ..jazz()
        };
        let groups = library.browse_groups(BrowseFacet::Artist, jazz())?;
        assert_eq!(groups.len(), 1);
        assert_eq!(
            (groups[0].name.as_str(), groups[0].track_count),
            ("Élodie", 3)
        );
        let composers = library.browse_groups(BrowseFacet::Composer, BrowseFilter::default())?;
        assert!(
            composers
                .iter()
                .map(|group| group.name.as_str())
                .eq(["Jo", "Na"])
        );
        let albums = library.browse_albums(artist())?;
        assert!(
            albums
                .iter()
                .map(|album| (album.id.year, album.track_count))
                .eq([(Some(2020), 2), (Some(2021), 1)])
        );
        let album = albums.into_iter().next().context("missing 2020 release")?;
        let tracks = library.browse_songs(artist(), Some(album.id))?;
        assert!(tracks.iter().map(|track| track.id.as_str()).eq(["b", "a"]));
        assert_eq!(library.browse_songs(artist(), None)?.len(), 3);
        assert!(
            library
                .browse_songs(
                    BrowseFilter {
                        genre: Some("' OR 1=1 --".into()),
                        ..Default::default()
                    },
                    None
                )?
                .is_empty()
        );
        Ok(())
    }

    #[test]
    fn settings_and_events_survive_reopening_the_library() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("device.sqlite").display().to_string();
        let library = open_device_db(file.clone())?;
        assert!(library.settings_get("theme".into())?.is_none());
        library.settings_set("theme".into(), "null".into())?;
        let played = || LibraryEvent {
            id: "a1b2c3d4-0000-4000-8000-000000000000".into(),
            timestamp_ms: 25,
            kind: LibraryEventKind::Play,
            payload_json: r#"{"track_id":"played"}"#.into(),
        };
        library.record_event(played())?;
        assert!(library.record_event(played()).is_err());
        drop(library);

        let library = open_device_db(file)?;
        assert_eq!(
            library.settings_get("theme".into())?.as_deref(),
            Some("null")
        );
        let db = library.connection()?;
        let pending = DeviceStore::new(&db).pending_events(10)?;
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].kind, DeviceEventKind::Play);
        assert_eq!(pending[0].payload["track_id"], "played");
        Ok(())
    }

    #[test]
    fn wheel_ratings_apply_in_order_and_keep_the_last_event_for_sync() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("device.sqlite");
        let library = open_device_db(path.display().to_string())?;
        let track = uuid::Uuid::from_u128(7).to_string();
        let future = 4_102_444_800_000i64;
        library.connection()?.execute(
            "INSERT INTO tracks (id, rel_path, rating, rating_updated_at)
             VALUES (?1, 'music/a.wav', 20, ?2)",
            params![track, future],
        )?;
        assert_eq!(library.track_rating(track.clone())?, Some(1));
        library.rate_track(track.clone(), 4)?;
        library.rate_track(track.clone(), 2)?;
        library.rate_track(track.clone(), 2)?;
        library.rate_track(track.clone(), 0)?;
        assert!(library.rate_track(track.clone(), 6).is_err());
        assert_eq!(library.track_rating(track)?, Some(0));
        let db = library.connection()?;
        let pending = mt_sync_client::device::pending_events(&db, 10)?;
        assert!(
            pending
                .iter()
                .map(|event| event.payload.rating)
                .eq([Some(80), Some(40), Some(0),])
        );
        assert!(
            pending
                .iter()
                .map(|event| event.ts)
                .eq([future + 1, future + 2, future + 3])
        );
        Ok(())
    }

    #[test]
    fn a_rating_updates_the_device_row_and_event_log_in_one_transaction() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = open_device_db(dir.path().join("device.sqlite").display().to_string())?;
        let track = uuid::Uuid::from_u128(41).to_string();
        library.connection()?.execute(
            "INSERT INTO tracks (id, rel_path) VALUES (?1, 'music/a.wav')",
            [&track],
        )?;
        let rating = |id, timestamp_ms, value| LibraryEvent {
            id: uuid::Uuid::from_u128(id).to_string(),
            timestamp_ms,
            kind: LibraryEventKind::Rating,
            payload_json: serde_json::json!({ "track": track, "rating": value }).to_string(),
        };

        library.record_event(rating(1, 50, 80))?;
        library.record_event(rating(2, 49, 60))?;
        assert!(library.record_event(rating(1, 55, 100)).is_err());
        assert!(library.record_event(rating(3, 56, 79)).is_err());

        let db = library.connection()?;
        let stored: (i64, i64) = db.query_row(
            "SELECT rating, rating_updated_at FROM tracks WHERE id = ?1",
            [&track],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        assert_eq!(stored, (80, 50));
        let wire = mt_sync_client::device::pending_events(&db, 10)?;
        assert_eq!(wire.len(), 2);
        assert_eq!(wire[1].payload.rating, Some(80));
        Ok(())
    }
}
