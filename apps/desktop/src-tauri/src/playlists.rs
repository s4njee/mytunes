use std::sync::Arc;

use mt_app::library::{
    AppError, DesktopLibrary, PlaylistEdit, PlaylistEditOutcome, PlaylistNode, SmartPlaylist,
};
use mt_types::{PlaylistId, TrackId};
use tauri::{AppHandle, State, async_runtime};
use tauri_specta::Event;

use crate::events::LibraryChanged;

/// List playlist sources in sibling order.
#[tauri::command]
#[specta::specta]
pub async fn playlist_list(
    library: State<'_, Arc<DesktopLibrary>>,
) -> Result<Vec<PlaylistNode>, AppError> {
    let library = library.inner().clone();
    async_runtime::spawn_blocking(move || library.playlists())
        .await
        .map_err(|_| AppError::Unavailable)?
}

/// Read a smart playlist's rules for the desktop editor.
#[tauri::command]
#[specta::specta]
pub async fn playlist_smart_get(
    library: State<'_, Arc<DesktopLibrary>>,
    id: PlaylistId,
) -> Result<SmartPlaylist, AppError> {
    let library = library.inner().clone();
    async_runtime::spawn_blocking(move || library.smart_playlist(&id))
        .await
        .map_err(|_| AppError::Unavailable)?
}

/// Edit a playlist or folder and invalidate its track views.
#[tauri::command]
#[specta::specta]
pub async fn playlist_edit(
    app: AppHandle,
    library: State<'_, Arc<DesktopLibrary>>,
    edit: PlaylistEdit,
) -> Result<PlaylistEditOutcome, AppError> {
    let library = library.inner().clone();
    async_runtime::spawn_blocking(move || {
        let outcome = library.edit_playlist(edit)?;
        let _ = LibraryChanged {
            revision: outcome.revision,
        }
        .emit(&app);
        Ok(outcome)
    })
    .await
    .map_err(|_| AppError::Unavailable)?
}

/// Resolve selected snapshot rows to the track IDs carried in a drag payload.
#[tauri::command]
#[specta::specta]
pub async fn view_track_ids(
    library: State<'_, Arc<DesktopLibrary>>,
    view_id: String,
    indexes: Vec<u32>,
) -> Result<Vec<TrackId>, AppError> {
    let library = library.inner().clone();
    async_runtime::spawn_blocking(move || library.view_track_ids(&view_id, &indexes))
        .await
        .map_err(|_| AppError::Unavailable)?
}
