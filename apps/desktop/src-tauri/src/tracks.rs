use std::sync::Arc;

use mt_app::{
    TrackRow,
    library::{
        AlbumCard, AppError, DesktopLibrary, RemovalOutcome, TrackInfo, TrackInfoPatch,
        TrackInfoSave,
    },
};
use mt_types::TrackId;
use tauri::{AppHandle, State, async_runtime};
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;
use tauri_specta::Event;

use crate::events::LibraryChanged;

/// List the compact metadata required for the desktop album grid.
#[tauri::command]
#[specta::specta]
pub async fn album_list(
    library: State<'_, Arc<DesktopLibrary>>,
) -> Result<Vec<AlbumCard>, AppError> {
    let library = library.inner().clone();
    async_runtime::spawn_blocking(move || library.album_cards())
        .await
        .map_err(|_| AppError::Unavailable)?
}

/// Resolve the selected album release into stable track IDs for bulk artwork.
#[tauri::command]
#[specta::specta]
pub async fn album_track_ids(
    library: State<'_, Arc<DesktopLibrary>>,
    key: String,
) -> Result<Vec<TrackId>, AppError> {
    let library = library.inner().clone();
    async_runtime::spawn_blocking(move || library.album_track_ids(&key))
        .await
        .map_err(|_| AppError::Unavailable)?
}

/// Get the current tags for a track, including a track outside the viewport.
#[tauri::command]
#[specta::specta]
pub async fn track_get(
    library: State<'_, Arc<DesktopLibrary>>,
    id: TrackId,
) -> Result<TrackRow, AppError> {
    let library = library.inner().clone();
    async_runtime::spawn_blocking(move || library.track(&id))
        .await
        .map_err(|_| AppError::Unavailable)?
}

/// Read the distinct tracks from the selected positions for Get Info.
#[tauri::command]
#[specta::specta]
pub async fn tracks_info(
    library: State<'_, Arc<DesktopLibrary>>,
    view_id: String,
    indexes: Vec<u32>,
) -> Result<Vec<TrackInfo>, AppError> {
    let library = library.inner().clone();
    async_runtime::spawn_blocking(move || library.track_info_selection(&view_id, &indexes))
        .await
        .map_err(|_| AppError::Unavailable)?
}

/// Write only changed tags or options, leaving independent files untouched if
/// their edits fail. Inform the library window about every committed change.
#[tauri::command]
#[specta::specta]
pub async fn tracks_save_info(
    app: AppHandle,
    library: State<'_, Arc<DesktopLibrary>>,
    ids: Vec<TrackId>,
    patch: TrackInfoPatch,
) -> Result<TrackInfoSave, AppError> {
    let library = library.inner().clone();
    async_runtime::spawn_blocking(move || {
        let (revision, report) = library.save_track_info(&ids, patch)?;
        if let Some(revision) = revision {
            let _ = LibraryChanged { revision }.emit(&app);
        }
        Ok(report)
    })
    .await
    .map_err(|_| AppError::Unavailable)?
}

/// Choose an image in the native picker without exposing its bytes to JavaScript.
#[tauri::command]
#[specta::specta]
pub async fn track_choose_artwork(app: AppHandle) -> Result<Option<String>, AppError> {
    let picked = async_runtime::spawn_blocking(move || {
        app.dialog()
            .file()
            .set_title("Choose Album Artwork")
            .add_filter("Images", &["jpg", "jpeg", "png", "webp", "gif", "bmp"])
            .blocking_pick_file()
    })
    .await
    .map_err(|_| AppError::Unavailable)?;
    picked
        .map(|file| {
            file.into_path()
                .map_err(|_| AppError::Unavailable)
                .and_then(|path| {
                    path.into_os_string()
                        .into_string()
                        .map_err(|_| AppError::Unavailable)
                })
        })
        .transpose()
}

/// Ask for a missing track's new location and verify it before changing the row.
#[tauri::command]
#[specta::specta]
pub async fn track_locate(
    app: AppHandle,
    library: State<'_, Arc<DesktopLibrary>>,
    id: TrackId,
) -> Result<bool, AppError> {
    let library = library.inner().clone();
    async_runtime::spawn_blocking(move || {
        let Some(file) = app
            .dialog()
            .file()
            .set_title("Locate the Original Song")
            .blocking_pick_file()
        else {
            return Ok(false);
        };
        let file = file.into_path().map_err(|_| AppError::TrackUnavailable)?;
        let revision = library.locate_track(&id, &file)?;
        let _ = LibraryChanged { revision }.emit(&app);
        Ok(true)
    })
    .await
    .map_err(|_| AppError::Unavailable)?
}

/// Search only the folder the listener just used to locate a song.
#[tauri::command]
#[specta::specta]
pub async fn track_locate_neighbors(
    app: AppHandle,
    library: State<'_, Arc<DesktopLibrary>>,
    id: TrackId,
) -> Result<u32, AppError> {
    let library = library.inner().clone();
    async_runtime::spawn_blocking(move || {
        let (count, revision) = library.locate_neighbors(&id)?;
        if let Some(revision) = revision {
            let _ = LibraryChanged { revision }.emit(&app);
        }
        Ok(count)
    })
    .await
    .map_err(|_| AppError::Unavailable)?
}

/// Change whether the track is included in sync.
#[tauri::command]
#[specta::specta]
pub async fn track_set_checked(
    app: AppHandle,
    library: State<'_, Arc<DesktopLibrary>>,
    id: TrackId,
    checked: bool,
) -> Result<(), AppError> {
    let library = library.inner().clone();
    async_runtime::spawn_blocking(move || {
        let revision = library.set_checked(&id, checked)?;
        let _ = LibraryChanged { revision }.emit(&app);
        Ok(())
    })
    .await
    .map_err(|_| AppError::Unavailable)?
}

/// Reveal a known track in the platform file manager.
#[tauri::command]
#[specta::specta]
pub async fn track_reveal(
    app: AppHandle,
    library: State<'_, Arc<DesktopLibrary>>,
    id: TrackId,
) -> Result<(), AppError> {
    let library = library.inner().clone();
    async_runtime::spawn_blocking(move || {
        let path = library.file_to_reveal(&id)?;
        app.opener().reveal_item_in_dir(path).map_err(|error| {
            eprintln!("could not reveal track: {error}");
            AppError::Unavailable
        })
    })
    .await
    .map_err(|_| AppError::Unavailable)?
}

/// Remove selected positions from a current library view.
#[tauri::command]
#[specta::specta]
pub async fn tracks_remove(
    app: AppHandle,
    library: State<'_, Arc<DesktopLibrary>>,
    view_id: String,
    indexes: Vec<u32>,
    trash_files: bool,
) -> Result<RemovalOutcome, AppError> {
    let library = library.inner().clone();
    async_runtime::spawn_blocking(move || {
        let (revision, outcome) = library.remove_tracks(&view_id, &indexes, trash_files)?;
        let _ = LibraryChanged { revision }.emit(&app);
        Ok(outcome)
    })
    .await
    .map_err(|_| AppError::Unavailable)?
}
