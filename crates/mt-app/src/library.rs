//! Desktop IPC use cases with bounded paging and immutable view membership.

use std::collections::{HashSet, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use mt_audio::QueueItem;
use mt_db::playlists;
pub use mt_db::playlists::{PlaylistNode, SmartPlaylist};
pub use mt_db::queries::AlbumCard;
use mt_db::queries::{
    BrowserFacets, LibraryQueries, TrackFilter, TrackRow, TrackSearch, TrackSort, ViewTrack,
};
use mt_db::{ArtworkSize, artwork_thumbnail, open_desktop};
pub use mt_db::{TrackInfo, TrackOptionEdits};
use mt_meta::tag_write::{TagEdit, TagEdits};
use mt_types::{PlaylistId, TrackId};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use specta::Type;

use crate::{
    playback::{PlaybackChange, PlaybackSession},
    settings,
    window::{self, WindowSettings},
};

/// Maximum track rows in one response.
pub const PAGE_SIZE: u32 = 200;
const MAX_VIEWS: usize = 8;
const PLAYBACK_KEY: &str = "desktop.playback";

/// Errors returned by desktop commands.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Type, thiserror::Error)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AppError {
    /// A page request is outside the supported size.
    #[error("A library page must have between 1 and {maximum} tracks.")]
    PageLimit {
        /// Maximum supported page size.
        maximum: u32,
    },
    /// The frontend should open a new view after a library change or eviction.
    #[error("This library view expired. Open it again to refresh the list.")]
    ViewExpired,
    /// SQLite could not read or write the library.
    #[error("Could not access the music library.")]
    Library,
    /// A folder cannot be monitored for filesystem changes.
    #[error("Could not watch this folder.")]
    WatchFolder,
    /// A track's file is unavailable or the selection is stale.
    #[error("This track is unavailable.")]
    TrackUnavailable,
    /// The selected track remains in the library but its original file is gone.
    #[error("The song could not be used because the original file could not be found.")]
    MissingTrack { id: TrackId, revision: Option<u32> },
    /// A locate operation could not link the selected file.
    #[error("{message}")]
    LocateTrack { message: String },
    /// Opening, decoding, or controlling the player failed.
    #[error("Could not play music.")]
    Playback,
    /// A desktop service could not handle the request.
    #[error("The desktop service is temporarily unavailable.")]
    Unavailable,
    /// The playlist edit is not valid for the current source.
    #[error("{message}")]
    Playlist {
        /// Short explanation the user can act on.
        message: String,
    },
    /// Get Info could not prepare a submitted edit.
    #[error("{message}")]
    TrackEdit {
        /// Actionable reason the edit could not be saved.
        message: String,
    },
    /// The requested music edit is not available for this device.
    #[error("{message}")]
    DeviceMusic { message: String },
}

/// A change to the embedded front cover. Only an explicit replacement reads a
/// local image, and the image bytes stay in Rust.
#[derive(Clone, Debug, Default, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CoverEdit {
    #[default]
    Keep,
    Remove,
    Replace {
        path: String,
    },
}

/// Fields changed in Get Info. All omitted fields are preserved on each track.
#[derive(Clone, Debug, Default, Deserialize, Type)]
#[serde(default)]
pub struct TrackInfoPatch {
    pub tags: TagEdits,
    pub options: TrackOptionEdits,
    pub cover: CoverEdit,
}

/// A song that remained unchanged during a batch save.
#[derive(Clone, Debug, Serialize, Type)]
pub struct TrackInfoIssue {
    pub title: String,
    pub message: String,
}

/// Report mixed success without discarding which songs were saved. All edits
/// to a single song are atomic, and independent songs can still be updated.
#[derive(Clone, Debug, Serialize, Type)]
pub struct TrackInfoSave {
    pub saved: u32,
    pub failures: Vec<TrackInfoIssue>,
}

/// A desktop playlist edit. Membership edits refer to the displayed snapshot
/// positions where two rows can represent the same track.
#[derive(Clone, Debug, Deserialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PlaylistEdit {
    /// Add a playlist or folder, optionally inside a folder.
    Create {
        name: String,
        folder: bool,
        parent_id: Option<PlaylistId>,
    },
    /// Create or update a smart playlist and evaluate its rules once.
    SaveSmart {
        id: Option<PlaylistId>,
        name: String,
        parent_id: Option<PlaylistId>,
        rules: SmartPlaylist,
    },
    /// Change a source's name.
    Rename { id: PlaylistId, name: String },
    /// Remove a source without removing library tracks.
    Delete { id: PlaylistId },
    /// Add tracks to the end of a source.
    Append {
        id: PlaylistId,
        tracks: Vec<TrackId>,
    },
    /// Remove selected rows from their playlist only.
    Remove { view_id: String, indexes: Vec<u32> },
    /// Move selected rows before another row or to the end.
    Reorder {
        view_id: String,
        indexes: Vec<u32>,
        before: Option<u32>,
    },
}

/// The library generation and any newly created playlist.
#[derive(Clone, Debug, Serialize, Type)]
pub struct PlaylistEditOutcome {
    /// The updated library generation.
    pub revision: u32,
    /// The ID returned by Create.
    pub created: Option<PlaylistId>,
}

/// The source of a track view.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize, Type)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ViewSource {
    /// The whole music library.
    #[default]
    Library,
    /// A stored playlist in position order unless a sort is specified.
    Playlist {
        /// Stable playlist ID.
        playlist_id: PlaylistId,
    },
    /// All tracks in one exact album release.
    Album { key: String },
}

/// The source, sort, and filters used to build a library snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize, Type)]
#[serde(default)]
pub struct ViewSpec {
    /// Library or playlist membership.
    pub source: ViewSource,
    /// Optional user sort. The library defaults to title order.
    pub sort: Option<TrackSort>,
    /// Literal prefix search across indexed tags.
    pub query: Option<String>,
    /// Selected genre in the column browser, if any.
    pub genre: Option<String>,
    /// Selected artist in the column browser, if any.
    pub artist: Option<String>,
    /// Limit to tagged compilations or ordinary tracks when an artist is selected.
    pub compilation: Option<bool>,
    /// Selected album in the column browser, if any.
    pub album: Option<String>,
}

impl ViewSpec {
    fn filter(&self) -> TrackFilter<'_> {
        let playlist = match &self.source {
            ViewSource::Library | ViewSource::Album { .. } => None,
            ViewSource::Playlist { playlist_id } => Some(playlist_id),
        };
        TrackFilter {
            playlist,
            release: match &self.source {
                ViewSource::Album { key } => Some(key),
                _ => None,
            },
            genre: self.genre.as_deref(),
            artist: self.artist.as_deref(),
            compilation: self.compilation,
            album: self.album.as_deref(),
        }
    }

    fn search(&self) -> TrackSearch<'_> {
        self.query
            .as_deref()
            .map_or(TrackSearch::All, TrackSearch::Prefix)
    }
}

/// Handle to an ordered snapshot retained in the backend.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Type)]
pub struct OpenedView {
    /// Opaque identifier used to page the sorted snapshot.
    pub view_id: String,
    /// Number of tracks in the snapshot.
    pub count: u32,
    /// Duration and file size of all rows in the view.
    pub totals: ViewTotals,
    /// Current library generation.
    pub revision: u32,
}

/// Combined duration and file size for a view or selection.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Type)]
pub struct ViewTotals {
    /// Sum of known durations in milliseconds.
    #[specta(type = specta_typescript::Number)]
    pub duration_ms: u64,
    /// Sum of known file sizes in bytes.
    #[specta(type = specta_typescript::Number)]
    pub size_bytes: u64,
}

impl ViewTotals {
    fn add(&mut self, track: &ViewTrack) {
        self.duration_ms = self.duration_ms.saturating_add(track.duration_ms);
        self.size_bytes = self.size_bytes.saturating_add(track.size_bytes);
    }
}

/// Statistics for the selected positions in a snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Type)]
pub struct SelectionStats {
    /// Number of distinct selected positions.
    pub count: u32,
    /// Duration and file size of the selected rows.
    pub totals: ViewTotals,
}

/// Result of removing tracks and optionally moving their files to Trash.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Type)]
pub struct RemovalOutcome {
    /// Files that could not be moved to Trash.
    pub trash_errors: u32,
}

struct ViewSnapshot {
    handle: OpenedView,
    ordered_tracks: Arc<[ViewTrack]>,
    positions: Vec<usize>,
    playlist: Option<PlaylistId>,
}

impl ViewSnapshot {
    fn track(&self, index: u32) -> Result<&ViewTrack, AppError> {
        self.positions
            .get(index as usize)
            .map(|&position| &self.ordered_tracks[position])
            .ok_or(AppError::TrackUnavailable)
    }

    fn track_ids(&self, positions: &[usize]) -> Vec<TrackId> {
        positions
            .iter()
            .map(|&position| self.ordered_tracks[position].id.clone())
            .collect()
    }

    fn playlist_position(&self, index: u32) -> Result<i64, AppError> {
        self.track(index)?
            .playlist_position
            .ok_or(AppError::ViewExpired)
    }
}

struct LibraryState {
    db: Connection,
    base_order: Option<(ViewSpec, Arc<[ViewTrack]>)>,
    views: VecDeque<ViewSnapshot>,
    revision: u32,
    next_id: u64,
}

impl LibraryState {
    fn snapshot(&self, id: &str) -> Result<&ViewSnapshot, AppError> {
        self.views
            .iter()
            .find(|view| view.handle.view_id == id)
            .ok_or(AppError::ViewExpired)
    }

    fn invalidate(&mut self) -> Result<u32, AppError> {
        self.revision = self.revision.checked_add(1).ok_or(AppError::Unavailable)?;
        self.base_order = None;
        self.views.clear();
        Ok(self.revision)
    }
}

/// The open desktop library and its active views.
pub struct DesktopLibrary {
    state: Mutex<LibraryState>,
    browser: Mutex<Connection>,
    media: Option<PathBuf>,
}

impl DesktopLibrary {
    /// Open or initialize the SQLite library at a desktop app-data path.
    ///
    /// # Errors
    /// Returns a library error if SQLite cannot open or migrate the file.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, AppError> {
        let path = path.as_ref();
        let mut db = open_desktop(path).map_err(|_| AppError::Library)?;
        playlists::install_smart_defaults(&mut db).map_err(playlist_error)?;
        Ok(Self {
            state: Mutex::new(LibraryState {
                db,
                base_order: None,
                views: VecDeque::new(),
                revision: 0,
                next_id: 0,
            }),
            browser: Mutex::new(open_desktop(path).map_err(|_| AppError::Library)?),
            media: None,
        })
    }

    /// Set the managed root shared with the import worker.
    pub fn with_media(mut self, root: PathBuf) -> Self {
        self.media = Some(root);
        self
    }

    fn state(&self) -> Result<MutexGuard<'_, LibraryState>, AppError> {
        self.state.lock().map_err(|_| AppError::Unavailable)
    }

    /// Create a stable order of track IDs at the current library revision.
    ///
    /// # Errors
    /// Returns an error if the library cannot create the view.
    pub fn view_open(&self, spec: &ViewSpec) -> Result<OpenedView, AppError> {
        let mut state = self.state()?;
        if let ViewSource::Playlist { playlist_id } = &spec.source
            && playlists::refresh_live_source(&mut state.db, playlist_id).map_err(playlist_error)?
        {
            state.base_order = None;
        }
        let base = ViewSpec {
            source: spec.source.clone(),
            sort: match &spec.source {
                ViewSource::Library => Some(spec.sort.unwrap_or_default()),
                ViewSource::Album { .. } => Some(spec.sort.unwrap_or(TrackSort {
                    column: mt_db::queries::TrackColumn::Album,
                    direction: mt_db::queries::SortDirection::Ascending,
                })),
                ViewSource::Playlist { .. } => spec.sort,
            },
            ..ViewSpec::default()
        };
        if state
            .base_order
            .as_ref()
            .is_none_or(|(existing, _)| *existing != base)
        {
            let sorted = LibraryQueries::new(&state.db)
                .ordered_view_tracks(base.sort, base.filter())
                .map_err(|_| AppError::Library)?;
            state.base_order = Some((base, sorted.into()));
        }
        let matches = LibraryQueries::new(&state.db)
            .matching_row_ids(spec.search())
            .map_err(|_| AppError::Library)?;
        let (_, sorted) = state.base_order.as_ref().ok_or(AppError::Library)?;
        let ordered_tracks = Arc::clone(sorted);
        let mut positions = Vec::with_capacity(sorted.len());
        let mut totals = ViewTotals::default();
        let filter = spec.filter();
        let has_facets = filter.genre.is_some()
            || filter.artist.is_some()
            || filter.compilation.is_some()
            || filter.album.is_some();
        for (position, track) in sorted.iter().enumerate() {
            if (!has_facets || filter.matches_facets(track))
                && matches.as_ref().is_none_or(|set| set.contains(track.rowid))
            {
                positions.push(position);
                totals.add(track);
            }
        }
        let opened = OpenedView {
            view_id: state.next_id.to_string(),
            count: u32::try_from(positions.len()).map_err(|_| AppError::Library)?,
            totals,
            revision: state.revision,
        };
        state.next_id = state.next_id.checked_add(1).ok_or(AppError::Unavailable)?;
        if state.views.len() == MAX_VIEWS {
            state.views.pop_front();
        }
        state.views.push_back(ViewSnapshot {
            handle: opened.clone(),
            ordered_tracks,
            positions,
            playlist: filter.playlist.cloned(),
        });
        Ok(opened)
    }

    /// List playlist sources in sibling order.
    pub fn playlists(&self) -> Result<Vec<PlaylistNode>, AppError> {
        playlists::list(&self.state()?.db).map_err(playlist_error)
    }

    /// List album grid tiles without loading the album's track rows.
    pub fn album_cards(&self) -> Result<Vec<AlbumCard>, AppError> {
        let db = self.browser.lock().map_err(|_| AppError::Unavailable)?;
        LibraryQueries::new(&db)
            .album_cards()
            .map_err(|_| AppError::Library)
    }

    /// Resolve all members of one album for a bulk edit.
    pub fn album_track_ids(&self, key: &str) -> Result<Vec<TrackId>, AppError> {
        let db = self.browser.lock().map_err(|_| AppError::Unavailable)?;
        LibraryQueries::new(&db)
            .track_ids_in(
                None,
                TrackSearch::All,
                TrackFilter {
                    release: Some(key),
                    ..Default::default()
                },
            )
            .map_err(|_| AppError::Library)
    }

    /// Read the persisted editable rules for a smart playlist.
    pub fn smart_playlist(&self, id: &PlaylistId) -> Result<SmartPlaylist, AppError> {
        playlists::smart_definition(&self.state()?.db, id).map_err(playlist_error)
    }

    /// Read IDs for selected positions, including entries outside the rendered page.
    pub fn view_track_ids(&self, view_id: &str, indexes: &[u32]) -> Result<Vec<TrackId>, AppError> {
        let state = self.state()?;
        let snapshot = state.snapshot(view_id)?;
        indexes
            .iter()
            .map(|&index| snapshot.track(index).map(|track| track.id.clone()))
            .collect()
    }

    /// Apply a playlist edit while holding the same lock used to build views.
    pub fn edit_playlist(&self, edit: PlaylistEdit) -> Result<PlaylistEditOutcome, AppError> {
        let mut state = self.state()?;
        let mut created = None;
        match edit {
            PlaylistEdit::Create {
                name,
                folder,
                parent_id,
            } => {
                created = Some(
                    playlists::create(&mut state.db, &name, folder, parent_id.as_ref())
                        .map_err(playlist_error)?,
                );
            }
            PlaylistEdit::SaveSmart {
                id,
                name,
                parent_id,
                rules,
            } => {
                let saved = playlists::save_smart(
                    &mut state.db,
                    id.as_ref(),
                    &name,
                    parent_id.as_ref(),
                    &rules,
                )
                .map_err(playlist_error)?;
                if id.is_none() {
                    created = Some(saved);
                }
            }
            PlaylistEdit::Rename { id, name } => {
                playlists::rename(&state.db, &id, &name).map_err(playlist_error)?;
            }
            PlaylistEdit::Delete { id } => {
                playlists::delete(&mut state.db, &id).map_err(playlist_error)?
            }
            PlaylistEdit::Append { id, tracks } => {
                playlists::append(&mut state.db, &id, &tracks).map_err(playlist_error)?
            }
            PlaylistEdit::Remove { view_id, indexes } => {
                let snapshot = state.snapshot(&view_id)?;
                let id = snapshot.playlist.clone().ok_or(AppError::ViewExpired)?;
                let positions = indexes
                    .into_iter()
                    .map(|index| snapshot.playlist_position(index))
                    .collect::<Result<Vec<_>, _>>()?;
                playlists::remove(&mut state.db, &id, &positions).map_err(playlist_error)?;
            }
            PlaylistEdit::Reorder {
                view_id,
                indexes,
                before,
            } => {
                let snapshot = state.snapshot(&view_id)?;
                let id = snapshot.playlist.clone().ok_or(AppError::ViewExpired)?;
                let positions = indexes
                    .into_iter()
                    .map(|index| snapshot.playlist_position(index))
                    .collect::<Result<Vec<_>, _>>()?;
                let anchor = before
                    .map(|index| snapshot.playlist_position(index))
                    .transpose()?;
                playlists::move_items(&mut state.db, &id, &positions, anchor)
                    .map_err(playlist_error)?;
            }
        }
        Ok(PlaylistEditOutcome {
            revision: state.invalidate()?,
            created,
        })
    }

    /// Return the progressively filtered browser choices.
    ///
    /// # Errors
    /// Returns an error if the browser cannot query the library.
    pub fn browser_facets(&self, spec: &ViewSpec) -> Result<BrowserFacets, AppError> {
        let mut db = self.browser.lock().map_err(|_| AppError::Unavailable)?;
        let snapshot = db.transaction().map_err(|_| AppError::Library)?;
        let facets = LibraryQueries::new(&snapshot)
            .browser_facets(spec.search(), spec.filter())
            .map_err(|_| AppError::Library)?;
        snapshot.commit().map_err(|_| AppError::Library)?;
        Ok(facets)
    }

    /// Read a bounded page in the snapshot's original track order.
    ///
    /// # Errors
    /// Returns an error if the view expired, the page is too large, or a row cannot be read.
    pub fn view_rows(
        &self,
        view_id: &str,
        offset: u32,
        limit: u32,
    ) -> Result<Vec<TrackRow>, AppError> {
        if !(1..=PAGE_SIZE).contains(&limit) {
            return Err(AppError::PageLimit { maximum: PAGE_SIZE });
        }
        let mut state = self.state()?;
        let slot = state
            .views
            .iter()
            .position(|view| view.handle.view_id == view_id)
            .ok_or(AppError::ViewExpired)?;
        let view = state.views.remove(slot).ok_or(AppError::ViewExpired)?;
        let start = (offset as usize).min(view.positions.len());
        let end = start
            .saturating_add(limit as usize)
            .min(view.positions.len());
        let ids = view.track_ids(&view.positions[start..end]);
        let rows = LibraryQueries::new(&state.db)
            .track_page(&ids)
            .map_err(|_| AppError::Library);
        state.views.push_back(view);
        rows
    }

    /// Calculate statistics for the selected positions in the retained view.
    ///
    /// # Errors
    /// Returns an error if the snapshot expired or a position is out of range.
    pub fn selection_stats(
        &self,
        view_id: &str,
        indexes: &[u32],
    ) -> Result<SelectionStats, AppError> {
        let state = self.state()?;
        let view = state.snapshot(view_id)?;
        let mut seen = HashSet::new();
        let mut stats = SelectionStats::default();
        for &index in indexes {
            if seen.insert(index) {
                stats.totals.add(view.track(index)?);
                stats.count += 1;
            }
        }
        Ok(stats)
    }

    /// Invalidate views after a library change and return the new revision.
    ///
    /// # Errors
    /// Returns an error if the library cannot be updated.
    pub fn invalidate_views(&self) -> Result<u32, AppError> {
        self.state()?.invalidate()
    }

    /// Build a playback queue from a view, skipping unavailable files.
    ///
    /// # Errors
    /// Returns an error if the view expired or the requested track is unavailable.
    pub fn playback_queue(
        &self,
        view_id: &str,
        index: u32,
    ) -> Result<(Vec<QueueItem>, usize), AppError> {
        let mut state = self.state()?;
        let snapshot = state.snapshot(view_id)?;
        let id = snapshot.track(index)?.id.clone();
        let (path, marked): (String, bool) = state
            .db
            .query_row(
                "SELECT file_path, missing FROM tracks WHERE id = ?1",
                [&id.0],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(|_| AppError::TrackUnavailable)?;
        if marked || !Path::new(&path).is_file() {
            let revision = if marked {
                None
            } else {
                state
                    .db
                    .execute("UPDATE tracks SET missing = 1 WHERE id = ?1", [&id.0])
                    .map_err(|_| AppError::Library)?;
                Some(state.invalidate()?)
            };
            return Err(AppError::MissingTrack { id, revision });
        }
        let snapshot = state.snapshot(view_id)?;
        resolve_queue(&state.db, &snapshot.track_ids(&snapshot.positions), index)
    }

    /// Find the relocated song and invalidate its old visible row.
    pub fn locate_track(&self, id: &TrackId, path: &Path) -> Result<u32, AppError> {
        let mut state = self.state()?;
        mt_db::recover::locate_track(&mut state.db, id, path).map_err(|error| {
            AppError::LocateTrack {
                message: error.to_string(),
            }
        })?;
        state.invalidate()
    }

    /// Relink uniquely matching neighbors and invalidate changed rows.
    pub fn locate_neighbors(&self, id: &TrackId) -> Result<(u32, Option<u32>), AppError> {
        let mut state = self.state()?;
        let count = mt_db::recover::locate_neighbors(&mut state.db, id).map_err(|error| {
            AppError::LocateTrack {
                message: error.to_string(),
            }
        })?;
        let revision = if count > 0 {
            Some(state.invalidate()?)
        } else {
            None
        };
        Ok((count, revision))
    }

    /// Rebuild the saved queue using the current file locations.
    ///
    /// # Errors
    /// Returns an error if the saved track is no longer available.
    pub fn restore_queue(
        &self,
        session: &PlaybackSession,
    ) -> Result<(Vec<QueueItem>, usize), AppError> {
        resolve_queue(&self.state()?.db, &session.queue, session.index)
    }

    /// Read the saved queue and transport state.
    ///
    /// # Errors
    /// Returns a library error if the saved state cannot be read.
    pub fn playback_session(&self) -> Result<PlaybackSession, AppError> {
        settings::load(&self.state()?.db, PLAYBACK_KEY)
    }

    /// Persist playback state at shutdown.
    ///
    /// # Errors
    /// Returns a library error if the state cannot be saved.
    pub fn save_playback_session(&self, session: &PlaybackSession) -> Result<(), AppError> {
        settings::save(&self.state()?.db, PLAYBACK_KEY, session)
    }

    /// Record a local resume position only for songs that opt in.
    pub fn save_track_position(&self, id: &TrackId, ms: u64) -> Result<(), AppError> {
        let ms = i64::try_from(ms).map_err(|_| AppError::Library)?;
        self.state()?
            .db
            .execute(
                "UPDATE tracks SET resume_position_ms = ?2
           WHERE id = ?1 AND remember_position = 1 AND resume_position_ms <> ?2",
                (&id.0, ms),
            )
            .map_err(|_| AppError::Library)?;
        Ok(())
    }

    /// Update the counters for the track and invalidate displayed changes.
    ///
    /// # Errors
    /// Returns a library error if SQLite cannot record the counters.
    pub fn record_playback(
        &self,
        id: &TrackId,
        change: PlaybackChange,
    ) -> Result<Option<u32>, AppError> {
        let mut state = self.state()?;
        let now = std::time::UNIX_EPOCH
            .elapsed()
            .ok()
            .and_then(|duration| i64::try_from(duration.as_millis()).ok());
        let updated = state
            .db
            .execute(
                "UPDATE tracks SET play_count = play_count + ?1, skip_count = skip_count + ?2,
                last_played_at = CASE WHEN ?1 AND ?3 IS NOT NULL THEN ?3 ELSE last_played_at END
             WHERE id = ?4",
                (change.play, change.skip, now, &id.0),
            )
            .map_err(|_| AppError::Library)?;
        if change.play && updated > 0 {
            state.invalidate().map(Some)
        } else {
            Ok(None)
        }
    }

    /// Read the current metadata of a track by its library identifier.
    ///
    /// # Errors
    /// Returns an error if the track is no longer present.
    pub fn track(&self, id: &TrackId) -> Result<TrackRow, AppError> {
        let state = self.state()?;
        LibraryQueries::new(&state.db)
            .track_page(std::slice::from_ref(id))
            .map_err(|_| AppError::Library)?
            .pop()
            .ok_or(AppError::TrackUnavailable)
    }

    /// Load information for distinct songs selected in a track view. Repeated
    /// playlist copies do not result in editing the same file more than once.
    pub fn track_info_selection(
        &self,
        view_id: &str,
        indexes: &[u32],
    ) -> Result<Vec<TrackInfo>, AppError> {
        let state = self.state()?;
        let snapshot = state.snapshot(view_id)?;
        let mut seen = HashSet::new();
        let mut info = Vec::new();
        for &index in indexes {
            let track = snapshot.track(index)?;
            if seen.insert(&track.id) {
                info.push(
                    mt_db::track_info(&state.db, &track.id)
                        .map_err(|_| AppError::Library)?
                        .ok_or(AppError::TrackUnavailable)?,
                );
            }
        }
        Ok(info)
    }

    /// Save a reviewed batch edit against stable IDs rather than a window
    /// position that could shift while the dialog is open.
    pub fn save_track_info(
        &self,
        ids: &[TrackId],
        mut patch: TrackInfoPatch,
    ) -> Result<(Option<u32>, TrackInfoSave), AppError> {
        patch.tags.front_cover = match patch.cover {
            CoverEdit::Keep => TagEdit::Keep,
            CoverEdit::Remove => TagEdit::Clear,
            CoverEdit::Replace { path } => TagEdit::Set(read_cover(&path)?),
        };
        let mut report = TrackInfoSave {
            saved: 0,
            failures: Vec::new(),
        };
        if patch.tags == TagEdits::default() && patch.options == TrackOptionEdits::default() {
            return Ok((None, report));
        }
        let mut state = self.state()?;
        let preferences: crate::import::ImportSettings =
            settings::load(&state.db, crate::import::KEY)?;
        let media = self.media.as_deref().filter(|_| preferences.organize_media);
        let mut seen = HashSet::new();
        for id in ids {
            if !seen.insert(id) {
                continue;
            }
            let title = mt_db::track_info(&state.db, id)
                .ok()
                .flatten()
                .and_then(|row| row.tags.title)
                .unwrap_or_else(|| "Unavailable song".into());
            match mt_db::edit_track_info_in_media(
                &mut state.db,
                id,
                &patch.tags,
                patch.options,
                media,
            ) {
                Ok(()) => report.saved = report.saved.saturating_add(1),
                Err(error) => report.failures.push(TrackInfoIssue {
                    title,
                    message: error.to_string(),
                }),
            }
        }
        let revision = if report.saved > 0 {
            Some(state.invalidate()?)
        } else {
            None
        };
        Ok((revision, report))
    }

    /// Resolve a track's local path for the native file manager.
    ///
    /// # Errors
    /// Returns an error if the track or its file is unavailable.
    pub fn file_to_reveal(&self, id: &TrackId) -> Result<PathBuf, AppError> {
        let state = self.state()?;
        LibraryQueries::new(&state.db)
            .playback_tracks(std::slice::from_ref(id))
            .map_err(|_| AppError::Library)?
            .pop()
            .map(|(_, track)| track.path)
            .filter(|path| path.is_file())
            .ok_or(AppError::TrackUnavailable)
    }

    /// Set a track's inclusion in sync and invalidate open views.
    ///
    /// # Errors
    /// Returns an error if the track is gone or the update fails.
    pub fn set_checked(&self, id: &TrackId, checked: bool) -> Result<u32, AppError> {
        let mut state = self.state()?;
        let changed = state
            .db
            .execute(
                "UPDATE tracks SET checked = ?1 WHERE id = ?2",
                (checked, &id.0),
            )
            .map_err(|_| AppError::Library)?;
        if changed == 0 {
            return Err(AppError::TrackUnavailable);
        }
        state.invalidate()
    }

    /// Remove the selected snapshot positions. Move available files to Trash if requested.
    ///
    /// # Errors
    /// Returns an error if the view expired, a position is invalid, or SQLite rejects the delete.
    pub fn remove_tracks(
        &self,
        view_id: &str,
        indexes: &[u32],
        trash_files: bool,
    ) -> Result<(u32, RemovalOutcome), AppError> {
        let (revision, paths) = {
            let mut state = self.state()?;
            let snapshot = state.snapshot(view_id)?;
            if snapshot.playlist.is_some() {
                return Err(AppError::Playlist {
                    message: "Remove the entry from this playlist instead.".into(),
                });
            }
            let ids = indexes
                .iter()
                .map(|&index| snapshot.track(index).map(|track| &track.id))
                .collect::<Result<HashSet<_>, _>>()?;
            let encoded = serde_json::to_string(&ids).map_err(|_| AppError::Library)?;
            let transaction = state.db.transaction().map_err(|_| AppError::Library)?;
            let paths = {
                let mut delete = transaction.prepare(
                    "DELETE FROM tracks WHERE id IN (SELECT value FROM json_each(?1)) RETURNING file_path"
                ).map_err(|_| AppError::Library)?;
                let rows = delete
                    .query_map([encoded], |row| row.get::<_, String>(0))
                    .map_err(|_| AppError::Library)?;
                rows.collect::<rusqlite::Result<Vec<_>>>()
                    .map_err(|_| AppError::Library)?
            };
            transaction.commit().map_err(|_| AppError::Library)?;
            (state.invalidate()?, paths)
        };
        let mut trash_errors = 0u32;
        if trash_files {
            for path in paths {
                if !std::fs::symlink_metadata(&path).is_ok_and(|metadata| metadata.is_file()) {
                    trash_errors = trash_errors.saturating_add(1);
                    continue;
                }
                if let Err(error) = trash::delete(&path) {
                    eprintln!("could not move {path} to Trash: {error}");
                    trash_errors = trash_errors.saturating_add(1);
                }
            }
        }
        Ok((revision, RemovalOutcome { trash_errors }))
    }

    /// Read the saved desktop layout and appearance.
    ///
    /// # Errors
    /// Returns an error when the library cannot read its settings.
    pub fn window_settings(&self) -> Result<WindowSettings, AppError> {
        window::load(&self.state()?.db)
    }

    /// Persist the desktop layout and return the stored settings.
    ///
    /// # Errors
    /// Returns an error when the library cannot save its settings.
    pub fn save_window_settings(
        &self,
        settings: WindowSettings,
    ) -> Result<WindowSettings, AppError> {
        window::save(&self.state()?.db, settings)
    }

    /// Read the saved Wi-Fi sync preferences.
    ///
    /// # Errors
    /// Returns an error when the library cannot read its settings.
    pub fn sync_settings(&self) -> Result<crate::sync::SyncSettings, AppError> {
        crate::settings::load(&self.state()?.db, crate::sync::KEY)
    }

    /// Persist Wi-Fi sync preferences.
    ///
    /// # Errors
    /// Returns an error when the library cannot save its settings.
    pub fn save_sync_settings(&self, value: &crate::sync::SyncSettings) -> Result<(), AppError> {
        crate::settings::save(&self.state()?.db, crate::sync::KEY, value)
    }

    /// The explicitly configured Wi-Fi sync port, or automatic if absent.
    ///
    /// # Errors
    /// Returns an error when the library cannot read the setting.
    pub fn sync_fixed_port(&self) -> Result<Option<u16>, AppError> {
        crate::settings::load(&self.state()?.db, "desktop.sync.fixed_port")
    }

    /// Stores the port separately from the enable preference. Choosing a
    /// port before pairing does not change the default first-pairing behavior.
    ///
    /// # Errors
    /// Returns an error for port zero or when the library cannot save.
    pub fn save_sync_fixed_port(&self, port: Option<u16>) -> Result<(), AppError> {
        if port == Some(0) {
            return Err(AppError::Unavailable);
        }
        crate::settings::save(&self.state()?.db, "desktop.sync.fixed_port", &port)
    }

    /// The last automatic port, reused when free so saved QR endpoints
    /// continue to work after a desktop restart on the same network.
    ///
    /// # Errors
    /// Returns an error when the library cannot read the setting.
    pub fn sync_last_auto_port(&self) -> Result<Option<u16>, AppError> {
        crate::settings::load(&self.state()?.db, "desktop.sync.last_auto_port")
    }

    /// Remembers the bound port after an automatic start.
    ///
    /// # Errors
    /// Returns an error when the library cannot save the setting.
    pub fn remember_sync_auto_port(&self, port: u16) -> Result<(), AppError> {
        crate::settings::save(&self.state()?.db, "desktop.sync.last_auto_port", &port)
    }

    /// Phones paired with this library, most recently paired first.
    ///
    /// # Errors
    /// Returns an error when the library cannot be read.
    pub fn paired_devices(&self) -> Result<Vec<crate::sync::PairedDevice>, AppError> {
        let state = self.state()?;
        let mut statement = state
            .db
            .prepare(
                "SELECT id, name, model, platform, paired_at, last_sync_at, capacity_bytes, free_bytes, audio_bytes FROM devices
                 ORDER BY paired_at DESC, name",
            )
            .map_err(|_| AppError::Library)?;
        let rows = statement
            .query_map([], |row| {
                Ok(crate::sync::PairedDevice {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    model: row.get(2)?,
                    platform: row.get(3)?,
                    paired_at: row.get(4)?,
                    last_sync_at: row.get(5)?,
                    capacity_bytes: row.get(6)?,
                    free_bytes: row.get(7)?,
                    audio_bytes: row.get(8)?,
                })
            })
            .map_err(|_| AppError::Library)?;
        rows.collect::<Result<_, _>>()
            .map_err(|_| AppError::Library)
    }

    /// Forgets a paired phone: its certificate stops working immediately and
    /// its synced-track records are removed. Returns whether it existed.
    ///
    /// # Errors
    /// Returns an error when the library cannot be written.
    pub fn forget_device(&self, id: &str) -> Result<bool, AppError> {
        let state = self.state()?;
        let removed = state
            .db
            .execute("DELETE FROM devices WHERE id = ?1", [id])
            .map_err(|_| AppError::Library)?;
        Ok(removed > 0)
    }

    /// Read an artwork JPEG by content digest and size.
    ///
    /// # Errors
    /// Returns a library error if the thumbnail cannot be read.
    pub fn artwork(&self, id: &str, size: ArtworkSize) -> Result<Option<Vec<u8>>, AppError> {
        artwork_thumbnail(&self.state()?.db, id, size).map_err(|_| AppError::Library)
    }
}

fn playlist_error(error: playlists::PlaylistError) -> AppError {
    AppError::Playlist {
        message: error.to_string(),
    }
}

fn read_cover(path: &str) -> Result<Vec<u8>, AppError> {
    const MAX_COVER_BYTES: u64 = 32 * 1024 * 1024;
    let unavailable = || AppError::TrackEdit {
        message: "Could not open the selected artwork file.".into(),
    };
    if !std::fs::metadata(path)
        .map_err(|_| unavailable())?
        .is_file()
    {
        return Err(unavailable());
    }
    let file = std::fs::File::open(path).map_err(|_| unavailable())?;
    if !file.metadata().map_err(|_| unavailable())?.is_file() {
        return Err(unavailable());
    }
    let mut bytes = Vec::new();
    file.take(MAX_COVER_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| unavailable())?;
    if bytes.len() as u64 > MAX_COVER_BYTES {
        return Err(AppError::TrackEdit {
            message: "Choose an artwork image smaller than 32 MB.".into(),
        });
    }
    Ok(bytes)
}

fn resolve_queue(
    db: &Connection,
    ids: &[TrackId],
    index: u32,
) -> Result<(Vec<QueueItem>, usize), AppError> {
    if index as usize >= ids.len() {
        return Err(AppError::TrackUnavailable);
    }
    let tracks = LibraryQueries::new(db)
        .playback_tracks(ids)
        .map_err(|_| AppError::Library)?;
    let start = tracks
        .iter()
        .position(|(position, _)| *position == index)
        .ok_or(AppError::TrackUnavailable)?;
    let queue = tracks
        .into_iter()
        .map(|(_, track)| QueueItem {
            id: track.id,
            path: track.path,
            album: track.album_key,
            skip_when_shuffling: track.skip_when_shuffling,
            resume_position_ms: track.resume_position_ms,
        })
        .collect();
    Ok((queue, start))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn library_with_tracks() -> (tempfile::TempDir, DesktopLibrary) {
        let dir = tempfile::tempdir().expect("create temporary library directory");
        let library =
            DesktopLibrary::open(dir.path().join("library.sqlite")).expect("open test library");
        library
            .state()
            .expect("lock test library")
            .db
            .execute_batch(
                "INSERT INTO tracks (id, file_path, title, artist, album, genre, compilation) VALUES
                 ('b', '/b', 'Blue Signal', 'The Makers', 'Coast', 'Electronic', 0),
                 ('a', '/a', 'Afterimage', 'The Makers', 'Coast', 'Electronic', 0),
                 ('c', '/c', 'Blue Room', 'Guests', 'Collections', 'Jazz', 1);
                 INSERT INTO playlists (id, name, kind) VALUES ('recent', 'Recent', 'manual');
                 INSERT INTO playlist_items (playlist_id, position, track_id) VALUES
                 ('recent', 0, 'b'), ('recent', 1, 'c'), ('recent', 2, 'b'), ('recent', 3, 'a');",
            )
            .expect("seed test library");
        (dir, library)
    }

    #[test]
    fn first_successful_pairing_defaults_sync_on_but_respects_an_explicit_off() {
        let (_dir, library) = library_with_tracks();
        assert!(!library.sync_settings().expect("default preference").enabled);
        library
            .save_sync_fixed_port(Some(47123))
            .expect("choose a port");
        assert!(
            !library
                .sync_settings()
                .expect("port does not enable sync")
                .enabled
        );
        let add_device = |id: &str, fingerprint: Vec<u8>| {
            library.state().expect("lock test library").db.execute(
                "INSERT INTO devices (id, name, platform, cert_fingerprint, paired_at, sync_mode)
                 VALUES (?1, 'Phone', 'ios', ?2, 10, 'all')",
                rusqlite::params![id, fingerprint],
            ).expect("successful pairing");
        };
        add_device("first", vec![1]);
        assert!(
            library
                .sync_settings()
                .expect("first pair enables sync")
                .enabled
        );
        library
            .save_sync_settings(&crate::sync::SyncSettings { enabled: false })
            .expect("explicit off");
        add_device("second", vec![2]);
        assert!(
            !library
                .sync_settings()
                .expect("explicit off survives pairing")
                .enabled
        );
    }

    #[test]
    fn paired_devices_list_and_forget_cascades() {
        let (_dir, library) = library_with_tracks();
        library
            .state()
            .expect("lock test library")
            .db
            .execute_batch(
                "INSERT INTO devices (id, name, model, platform, cert_fingerprint, paired_at, sync_mode)
                 VALUES ('phone', 'iPhone', 'iPhone14,2', 'ios', X'01', 10, 'all'),
                        ('tablet', 'Tab', NULL, 'android', X'02', 20, 'all');
                 INSERT INTO device_tracks (device_id, track_id, file_rev, synced_at)
                 VALUES ('phone', 'a', 1, 11), ('tablet', 'b', 1, 21);",
            )
            .expect("seed devices");
        let names: Vec<_> = library
            .paired_devices()
            .expect("list devices")
            .into_iter()
            .map(|d| d.name)
            .collect();
        assert_eq!(names, vec!["Tab", "iPhone"]);
        assert!(library.forget_device("phone").expect("forget"));
        assert!(!library.forget_device("phone").expect("forget again"));
        let remaining: i64 = library
            .state()
            .expect("lock test library")
            .db
            .query_row("SELECT count(*) FROM device_tracks", [], |r| r.get(0))
            .expect("count device tracks");
        assert_eq!(remaining, 1);
    }

    fn track_ids(rows: Vec<TrackRow>) -> Vec<String> {
        rows.into_iter().map(|row| row.id.0).collect()
    }

    #[test]
    fn totals_follow_the_filtered_snapshot_and_count_selected_positions() {
        let (_dir, library) = library_with_tracks();
        library
            .state()
            .expect("lock library")
            .db
            .execute_batch(
                "UPDATE tracks SET duration_ms = 120000, size_bytes = 1000000 WHERE id = 'b';
                 UPDATE tracks SET duration_ms = 60000, size_bytes = 2000000 WHERE id = 'c';
                 UPDATE tracks SET size_bytes = -1 WHERE id = 'a';",
            )
            .expect("seed durations and sizes");
        let all = library
            .view_open(&ViewSpec::default())
            .expect("open library");
        assert_eq!(all.count, 3);
        assert_eq!(
            all.totals,
            ViewTotals {
                duration_ms: 180_000,
                size_bytes: 3_000_000
            }
        );

        let filtered = library
            .view_open(&ViewSpec {
                source: ViewSource::Playlist {
                    playlist_id: PlaylistId("recent".into()),
                },
                query: Some("blue".into()),
                ..ViewSpec::default()
            })
            .expect("open filtered playlist");
        assert_eq!(filtered.count, 3);
        assert_eq!(
            filtered.totals,
            ViewTotals {
                duration_ms: 300_000,
                size_bytes: 4_000_000
            }
        );
        let selected = library
            .selection_stats(&filtered.view_id, &[0, 0, 2])
            .expect("read selection");
        assert_eq!(selected.count, 2);
        assert_eq!(
            selected.totals,
            ViewTotals {
                duration_ms: 240_000,
                size_bytes: 2_000_000
            }
        );
        assert_eq!(
            library.selection_stats(&filtered.view_id, &[3]),
            Err(AppError::TrackUnavailable)
        );
        library.invalidate_views().expect("invalidate the snapshot");
        assert_eq!(
            library.selection_stats(&filtered.view_id, &[0]),
            Err(AppError::ViewExpired)
        );
    }

    #[test]
    fn browser_refines_facets_and_distinguishes_tagged_compilations() {
        let (_dir, library) = library_with_tracks();
        library
            .state()
            .expect("lock library")
            .db
            .execute(
                "INSERT INTO tracks (id, file_path, title, artist, album, genre)
                      VALUES ('d', '/d', 'Blue Lantern', 'Compilations', 'Light', 'Jazz')",
                [],
            )
            .expect("add an artist whose name matches the compilation group");
        let spec = ViewSpec {
            query: Some("blue".into()),
            genre: Some("Jazz".into()),
            compilation: Some(true),
            ..ViewSpec::default()
        };
        let facets = library.browser_facets(&spec).expect("load browser facets");
        assert_eq!(
            facets
                .genres
                .iter()
                .map(|item| item.name.as_str())
                .collect::<Vec<_>>(),
            ["Electronic", "Jazz"]
        );
        assert_eq!(
            facets
                .artists
                .iter()
                .map(|item| (&*item.name, item.compilation))
                .collect::<Vec<_>>(),
            [("Compilations", true), ("Compilations", false)]
        );
        assert_eq!(
            facets
                .albums
                .iter()
                .map(|item| item.name.as_str())
                .collect::<Vec<_>>(),
            ["Collections"]
        );
        let view = library.view_open(&spec).expect("open the filtered view");
        assert_eq!(
            track_ids(library.view_rows(&view.view_id, 0, 3).expect("fetch page")),
            ["c"]
        );
    }

    #[test]
    fn queues_and_removals_use_the_same_snapshot_positions() {
        let (dir, library) = library_with_tracks();
        let file = dir.path().join("available.wav");
        std::fs::write(&file, b"test file").expect("create library file");
        {
            let state = library.state().expect("lock test library");
            state
                .db
                .execute("UPDATE tracks SET missing = 1 WHERE id = 'c'", [])
                .expect("mark track missing");
            state
                .db
                .execute(
                    "UPDATE tracks SET file_path = ?1 WHERE id = 'b'",
                    [file.to_str()],
                )
                .expect("attach local file");
        }
        let view = library
            .view_open(&ViewSpec::default())
            .expect("open sorted tracks");
        let (queue, start) = library
            .playback_queue(&view.view_id, 2)
            .expect("make playback queue");
        assert_eq!(start, 1);
        assert_eq!(
            queue
                .iter()
                .map(|item| item.id.0.as_str())
                .collect::<Vec<_>>(),
            ["a", "b"]
        );
        assert_eq!(queue[start].path, file);
        assert!(
            matches!(library.playback_queue(&view.view_id, 1), Err(AppError::MissingTrack { id, revision: None }) if id.0 == "c")
        );

        assert_eq!(
            library.remove_tracks(&view.view_id, &[60], false),
            Err(AppError::TrackUnavailable)
        );
        let (_, removed) = library
            .remove_tracks(&view.view_id, &[2, 2], false)
            .expect("remove track once");
        assert_eq!(removed.trash_errors, 0);
        assert!(file.is_file());
        assert_eq!(
            library.track(&TrackId("b".into())),
            Err(AppError::TrackUnavailable)
        );
        assert_eq!(
            library.view_rows(&view.view_id, 0, 3),
            Err(AppError::ViewExpired)
        );
    }

    #[test]
    fn view_snapshots_keep_order_and_compose_search_with_playlist_and_facets() {
        let (_dir, library) = library_with_tracks();
        let whole = library
            .view_open(&ViewSpec::default())
            .expect("open library");
        assert_eq!(whole.count, 3);
        assert_eq!(whole.revision, 0);
        assert_eq!(
            track_ids(library.view_rows(&whole.view_id, 1, 2).expect("fetch page")),
            ["c", "b"]
        );
        assert!(
            library
                .view_rows(&whole.view_id, whole.count, PAGE_SIZE)
                .expect("fetch empty page")
                .is_empty()
        );

        let playlist = ViewSource::Playlist {
            playlist_id: PlaylistId("recent".into()),
        };
        let view = library
            .view_open(&ViewSpec {
                source: playlist.clone(),
                query: Some("blu".into()),
                ..ViewSpec::default()
            })
            .expect("open searched playlist");
        assert_eq!(
            track_ids(
                library
                    .view_rows(&view.view_id, 0, 3)
                    .expect("fetch playlist")
            ),
            ["b", "c", "b"]
        );

        let view = library
            .view_open(&ViewSpec {
                source: playlist,
                query: Some("blue".into()),
                artist: Some("Various Artists".into()),
                genre: Some("Jazz".into()),
                album: Some("Collections".into()),
                ..ViewSpec::default()
            })
            .expect("open filtered playlist");
        assert_eq!(view.count, 1);
        assert_eq!(
            track_ids(
                library
                    .view_rows(&view.view_id, 0, 3)
                    .expect("fetch filter")
            ),
            ["c"]
        );
    }

    #[test]
    fn manual_playlists_preserve_repeats_and_folder_deletion_keeps_children() {
        let (_dir, library) = library_with_tracks();
        let create = |name: &str, folder, parent_id| {
            library
                .edit_playlist(PlaylistEdit::Create {
                    name: name.into(),
                    folder,
                    parent_id,
                })
                .expect("create playlist or folder")
                .created
                .expect("created ID")
        };
        let folder = create("Mixes", true, None);
        let child = create("Live", true, Some(folder.clone()));
        let id = create("Tonight", false, Some(child.clone()));
        library
            .edit_playlist(PlaylistEdit::Rename {
                id: id.clone(),
                name: "Set list".into(),
            })
            .expect("rename");
        let spec = ViewSpec {
            source: ViewSource::Playlist {
                playlist_id: id.clone(),
            },
            ..Default::default()
        };
        library
            .edit_playlist(PlaylistEdit::Append {
                id: id.clone(),
                tracks: ["b", "c", "b", "a"]
                    .into_iter()
                    .map(|name| TrackId(name.into()))
                    .collect(),
            })
            .expect("append tracks");
        let open = || library.view_open(&spec).expect("playlist").view_id;
        let ids = |view: &str| track_ids(library.view_rows(view, 0, 20).expect("playlist rows"));
        let first = open();
        assert_eq!(ids(&first), ["b", "c", "b", "a"]);
        assert!(library.remove_tracks(&first, &[0], true).is_err());
        library
            .edit_playlist(PlaylistEdit::Reorder {
                view_id: first.clone(),
                indexes: vec![2, 3],
                before: Some(1),
            })
            .expect("move just the indicated copies");
        assert_eq!(library.view_rows(&first, 0, 1), Err(AppError::ViewExpired));
        assert_eq!(ids(&open()), ["b", "b", "a", "c"]);

        let filtered = library
            .view_open(&ViewSpec {
                query: Some("blue".into()),
                ..spec.clone()
            })
            .expect("search within playlist");
        assert_eq!(ids(&filtered.view_id), ["b", "b", "c"]);
        library
            .edit_playlist(PlaylistEdit::Remove {
                view_id: filtered.view_id,
                indexes: vec![1],
            })
            .expect("remove one repeat");
        assert_eq!(ids(&open()), ["b", "a", "c"]);
        assert_eq!(
            library
                .view_open(&ViewSpec::default())
                .expect("whole library")
                .count,
            3
        );
        library
            .edit_playlist(PlaylistEdit::Delete { id: child })
            .expect("remove only the folder");
        let node = library
            .playlists()
            .expect("list sources")
            .into_iter()
            .find(|node| node.id == id)
            .expect("playlist still exists");
        assert_eq!(node.name, "Set list");
        assert_eq!(node.parent_id, Some(folder));
    }

    #[test]
    fn smart_playlists_are_seeded_once_and_live_mode_refreshes_membership() {
        let (dir, library) = library_with_tracks();
        let defaults = library.playlists().expect("smart defaults");
        let top = defaults
            .iter()
            .find(|item| item.name == "Top Rated")
            .expect("top rated");
        assert_eq!(
            defaults
                .iter()
                .filter(|item| matches!(
                    item.name.as_str(),
                    "Recently Added" | "Most Played" | "Recently Played" | "Top Rated"
                ))
                .count(),
            4
        );
        let rules = || {
            serde_json::from_value::<SmartPlaylist>(serde_json::json!({
            "rule": { "kind": "compare", "column": "rating", "test": { "op": "greater_than", "value": 2 } },
            "order": "highest_rated", "limit": null, "live": false,
        })).expect("test rules")
        };
        let id = library
            .edit_playlist(PlaylistEdit::SaveSmart {
                id: None,
                name: "Keepers".into(),
                parent_id: None,
                rules: rules(),
            })
            .expect("create frozen playlist")
            .created
            .expect("new ID");
        library
            .state()
            .expect("library state")
            .db
            .execute("UPDATE tracks SET rating = 80 WHERE id = 'a'", [])
            .expect("rate a song");
        let spec = ViewSpec {
            source: ViewSource::Playlist {
                playlist_id: id.clone(),
            },
            ..Default::default()
        };
        assert_eq!(
            library
                .view_open(&spec)
                .expect("open static playlist")
                .count,
            0
        );

        let mut live = rules();
        live.live = true;
        library
            .edit_playlist(PlaylistEdit::SaveSmart {
                id: Some(id.clone()),
                name: "Keepers".into(),
                parent_id: None,
                rules: live,
            })
            .expect("enable live updates");
        assert!(library.smart_playlist(&id).expect("saved rules").live);
        let original = library.view_open(&spec).expect("open live playlist");
        assert_eq!(
            track_ids(
                library
                    .view_rows(&original.view_id, 0, 3)
                    .expect("first live rows")
            ),
            ["a"]
        );
        library
            .state()
            .expect("library state")
            .db
            .execute("UPDATE tracks SET rating = 100 WHERE id = 'b'", [])
            .expect("rate another song");
        let refreshed = library.view_open(&spec).expect("open refreshed playlist");
        assert_eq!(
            track_ids(
                library
                    .view_rows(&refreshed.view_id, 0, 3)
                    .expect("updated live rows")
            ),
            ["b", "a"]
        );
        assert_eq!(
            track_ids(
                library
                    .view_rows(&original.view_id, 0, 3)
                    .expect("original view stays ordered")
            ),
            ["a"]
        );

        library
            .edit_playlist(PlaylistEdit::Delete { id: top.id.clone() })
            .expect("remove built-in");
        drop(library);
        let reopened =
            DesktopLibrary::open(dir.path().join("library.sqlite")).expect("reopen library");
        assert!(
            !reopened
                .playlists()
                .expect("sources after reopen")
                .iter()
                .any(|item| item.name == "Top Rated")
        );
    }

    #[test]
    fn view_cache_is_bounded_and_library_revisions_expire_existing_handles() {
        let (_dir, library) = library_with_tracks();
        let open = || {
            library
                .view_open(&ViewSpec::default())
                .expect("open library")
        };
        let first = open();
        let second = open();
        for _ in 2..MAX_VIEWS {
            open();
        }
        library
            .view_rows(&first.view_id, 0, 1)
            .expect("keep first recent");
        open();
        assert_eq!(
            library.view_rows(&second.view_id, 0, 1),
            Err(AppError::ViewExpired)
        );
        assert_eq!(
            library.view_rows(&first.view_id, 0, 201),
            Err(AppError::PageLimit { maximum: PAGE_SIZE })
        );
        assert_eq!(library.invalidate_views(), Ok(1));
        assert_eq!(
            library.view_rows(&first.view_id, 0, 1),
            Err(AppError::ViewExpired)
        );
        let current = open();
        assert_eq!(current.revision, 1);
        assert_ne!(first.view_id, current.view_id);
    }
}
