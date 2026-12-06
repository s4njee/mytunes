//! MyTunes desktop backend.
//!
//! Commands are thin wrappers over the desktop use cases and managed channels.
//! Tauri Specta generates their TypeScript bindings on debug startup and in CI.

mod artwork;
pub mod events;
mod import;
mod media;
mod playback;
mod playlists;
mod sync;
mod tracks;

use std::sync::Arc;

use events::{
    DesktopChannels, DeviceOnline, LibraryChanged, ScanUpdate, SyncProgress, ToggleColumnBrowser,
};
use import::ImportService;
use media::DesktopMedia;
use mt_app::{
    BrowserFacets, TrackRow,
    library::{AppError, DesktopLibrary, OpenedView, SelectionStats, ViewSpec},
    window::WindowSettings,
};
use mt_audio::PlayerEvent;
use mt_types::Pong;
use playback::DesktopPlayer;
use tauri::{
    DragDropEvent, Manager, RunEvent, State, Url, WebviewWindowBuilder, WindowEvent, async_runtime,
    ipc::Channel,
    menu::{Menu, MenuItemBuilder, SubmenuBuilder},
};
use tauri_plugin_window_state::{StateFlags, WindowExt};
use tauri_specta::{Builder, ErrorHandlingMode, Event, collect_commands, collect_events};

const SHOW_COLUMN_BROWSER: &str = "show_column_browser";
const VIEW_AS_ALBUMS: &str = "view_as_albums";
const VIEW_AS_SONGS: &str = "view_as_songs";

/// Where the generated TypeScript bindings live, relative to this crate.
pub const BINDINGS_PATH: &str = "../src/bindings.ts";

/// Connectivity check between the webview and the Rust core.
#[tauri::command]
#[specta::specta]
fn ping() -> Result<Pong, AppError> {
    Ok(mt_app::ping())
}

/// Materialize a sorted track view and return its handle and totals.
#[tauri::command]
#[specta::specta]
async fn view_open(
    library: State<'_, Arc<DesktopLibrary>>,
    spec: ViewSpec,
) -> Result<OpenedView, AppError> {
    let library = library.inner().clone();
    async_runtime::spawn_blocking(move || library.view_open(&spec))
        .await
        .map_err(|_| AppError::Unavailable)?
}

/// Fetch a page of at most 200 tracks for a previously opened view.
#[tauri::command]
#[specta::specta]
async fn view_rows(
    library: State<'_, Arc<DesktopLibrary>>,
    view_id: String,
    offset: u32,
    limit: u32,
) -> Result<Vec<TrackRow>, AppError> {
    let library = library.inner().clone();
    async_runtime::spawn_blocking(move || library.view_rows(&view_id, offset, limit))
        .await
        .map_err(|_| AppError::Unavailable)?
}

/// Read totals for the selected rows of the current snapshot.
#[tauri::command]
#[specta::specta]
async fn view_selection_stats(
    library: State<'_, Arc<DesktopLibrary>>,
    view_id: String,
    indexes: Vec<u32>,
) -> Result<SelectionStats, AppError> {
    let library = library.inner().clone();
    async_runtime::spawn_blocking(move || library.selection_stats(&view_id, &indexes))
        .await
        .map_err(|_| AppError::Unavailable)?
}

/// List the available genre, artist and album choices for a view.
#[tauri::command]
#[specta::specta]
async fn browser_facets(
    library: State<'_, Arc<DesktopLibrary>>,
    spec: ViewSpec,
) -> Result<BrowserFacets, AppError> {
    let library = library.inner().clone();
    async_runtime::spawn_blocking(move || library.browser_facets(&spec))
        .await
        .map_err(|_| AppError::Unavailable)?
}

/// Read the window layout and theme from the library settings.
#[tauri::command]
#[specta::specta]
async fn window_settings_get(
    library: State<'_, Arc<DesktopLibrary>>,
) -> Result<WindowSettings, AppError> {
    let library = library.inner().clone();
    async_runtime::spawn_blocking(move || library.window_settings())
        .await
        .map_err(|_| AppError::Unavailable)?
}

/// Save the window layout and theme to the library.
#[tauri::command]
#[specta::specta]
async fn window_settings_save(
    library: State<'_, Arc<DesktopLibrary>>,
    settings: WindowSettings,
) -> Result<WindowSettings, AppError> {
    let library = library.inner().clone();
    async_runtime::spawn_blocking(move || library.save_window_settings(settings))
        .await
        .map_err(|_| AppError::Unavailable)?
}

/// Subscribe to the current transport snapshot and subsequent player events.
#[tauri::command]
#[specta::specta]
fn subscribe_player(
    channels: State<'_, DesktopChannels>,
    channel: Channel<PlayerEvent>,
) -> Result<(), AppError> {
    channels.player.subscribe(channel)
}

/// Subscribe to library scan progress.
#[tauri::command]
#[specta::specta]
fn subscribe_scan(
    channels: State<'_, DesktopChannels>,
    channel: Channel<ScanUpdate>,
) -> Result<(), AppError> {
    channels.scan.subscribe(channel)
}

/// Subscribe to device sync progress.
#[tauri::command]
#[specta::specta]
fn subscribe_sync(
    channels: State<'_, DesktopChannels>,
    channel: Channel<SyncProgress>,
) -> Result<(), AppError> {
    channels.sync.subscribe(channel)
}

/// Builds the Tauri Specta command and event registry.
pub fn specta_builder() -> Builder<tauri::Wry> {
    Builder::<tauri::Wry>::new()
        .error_handling(ErrorHandlingMode::Result)
        .commands(collect_commands![
            ping,
            view_open,
            view_rows,
            view_selection_stats,
            browser_facets,
            window_settings_get,
            window_settings_save,
            import::import_choose_folder,
            import::import_settings_get,
            import::import_set_copy,
            import::import_set_organize,
            import::import_add_watch,
            import::import_remove_watch,
            playback::play_view,
            playback::player_toggle,
            playback::player_control,
            tracks::track_get,
            tracks::tracks_info,
            tracks::tracks_save_info,
            tracks::track_choose_artwork,
            tracks::album_list,
            tracks::album_track_ids,
            tracks::track_locate,
            tracks::track_locate_neighbors,
            tracks::track_set_checked,
            tracks::track_reveal,
            tracks::tracks_remove,
            playlists::playlist_list,
            playlists::playlist_smart_get,
            playlists::playlist_edit,
            playlists::view_track_ids,
            subscribe_player,
            subscribe_scan,
            subscribe_sync,
            sync::sync_status_get,
            sync::sync_set_enabled,
            sync::sync_set_fixed_port,
            sync::sync_pair_begin,
            sync::sync_pair_cancel,
            sync::sync_devices_list,
            sync::sync_device_music_get,
            sync::sync_device_music_save,
            sync::sync_device_manual_tracks,
            sync::sync_device_manual_edit,
            sync::sync_device_start,
            sync::sync_devices_online,
            sync::sync_device_disconnect,
            sync::sync_device_forget
        ])
        .events(collect_events![
            LibraryChanged,
            DeviceOnline,
            ToggleColumnBrowser,
            events::SwitchAlbumView,
            events::ArtworkDropped,
            sync::DevicePaired
        ])
}

/// Writes the TypeScript bindings for [`specta_builder`] to [`BINDINGS_PATH`].
///
/// # Errors
/// Returns an error if a type cannot be exported or the file cannot be written.
pub fn export_bindings(builder: &Builder<tauri::Wry>) -> Result<(), Box<dyn std::error::Error>> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(BINDINGS_PATH);
    let directory = path
        .parent()
        .ok_or_else(|| std::io::Error::other("Missing bindings directory"))?;
    let staged = tempfile::NamedTempFile::new_in(directory)?;
    builder.export(specta_typescript::Typescript::default(), staged.path())?;
    let raw = std::fs::read_to_string(staged.path())?;
    let normalized = raw
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    if std::fs::read_to_string(&path).ok().as_deref() != Some(normalized.as_str()) {
        std::fs::write(staged.path(), normalized)?;
        staged.persist(path)?;
    }
    Ok(())
}

fn local_navigation(url: &Url, dev: Option<&Url>) -> bool {
    matches!(
        (url.scheme(), url.host_str(), url.port()),
        ("tauri", Some("localhost"), None) | ("http" | "https", Some("tauri.localhost"), None)
    ) || dev.is_some_and(|origin| url.origin() == origin.origin())
}

/// Starts the desktop app.
pub fn run() {
    let builder = specta_builder();
    let window_state = StateFlags::SIZE | StateFlags::POSITION | StateFlags::MAXIMIZED;

    #[cfg(debug_assertions)]
    if let Err(e) = export_bindings(&builder) {
        eprintln!("failed to export TypeScript bindings: {e}");
    }

    let result = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
        }))
        .plugin(
            tauri_plugin_window_state::Builder::default()
                .with_state_flags(window_state)
                .skip_initial_state("main")
                .build(),
        )
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .menu(|app| {
            let menu = Menu::default(app)?;
            let add = MenuItemBuilder::with_id(import::ADD_FOLDER, "Add Folder to Library…")
                .accelerator("CmdOrCtrl+O")
                .build(app)?;
            let browser =
                MenuItemBuilder::with_id(SHOW_COLUMN_BROWSER, "Show Column Browser").build(app)?;
            let albums = MenuItemBuilder::with_id(VIEW_AS_ALBUMS, "as Albums").build(app)?;
            let songs = MenuItemBuilder::with_id(VIEW_AS_SONGS, "as Songs").build(app)?;
            let mut has_file = false;
            let mut has_view = false;
            for item in menu.items()? {
                if let Some(submenu) = item.as_submenu() {
                    match submenu.text()?.as_str() {
                        "File" => {
                            submenu.insert(&add, 0)?;
                            has_file = true;
                        }
                        "View" => {
                            submenu.insert(&browser, 0)?;
                            submenu.insert(&albums, 1)?;
                            submenu.insert(&songs, 2)?;
                            has_view = true;
                        }
                        _ => {}
                    }
                }
            }
            if !has_file {
                menu.prepend(&SubmenuBuilder::new(app, "File").item(&add).build()?)?;
            }
            if !has_view {
                menu.insert(
                    &SubmenuBuilder::new(app, "View")
                        .item(&browser)
                        .item(&albums)
                        .item(&songs)
                        .build()?,
                    2,
                )?;
            }
            Ok(menu)
        })
        .on_menu_event(|app, event| {
            if event.id() == SHOW_COLUMN_BROWSER {
                let _ = ToggleColumnBrowser.emit(app);
            }
            if event.id() == VIEW_AS_ALBUMS || event.id() == VIEW_AS_SONGS {
                let _ = events::SwitchAlbumView {
                    albums: event.id() == VIEW_AS_ALBUMS,
                }
                .emit(app);
            }
            if event.id() == import::ADD_FOLDER
                && let Err(error) = import::pick_import_folder(app)
            {
                eprintln!("could not open folder picker: {error}");
            }
        })
        .invoke_handler(builder.invoke_handler())
        .register_asynchronous_uri_scheme_protocol("mtart", |context, request, responder| {
            let library = context
                .app_handle()
                .try_state::<Arc<DesktopLibrary>>()
                .map(|state| state.inner().clone());
            async_runtime::spawn_blocking(move || {
                responder.respond(artwork::serve(library.as_deref(), &request));
            });
        })
        .manage(DesktopChannels::default())
        .setup(move |app| {
            let data = app.path().app_data_dir()?;
            std::fs::create_dir_all(&data)?;
            let data = data.canonicalize()?;
            let db_path = data.join("library.sqlite");
            let music = app.path().audio_dir().unwrap_or_else(|_| data.clone());
            let media = music.canonicalize().unwrap_or(music).join("MyTunes Media");
            let library = DesktopLibrary::open(&db_path)?.with_media(media.clone());
            let playback_session = library.playback_session().unwrap_or_else(|error| {
                eprintln!("could not read the saved queue: {error}");
                Default::default()
            });
            let _ = app.state::<DesktopChannels>().player.publish(PlayerEvent {
                volume_percent: playback_session.volume_percent.min(100),
                ..PlayerEvent::default()
            });
            app.manage(DesktopPlayer::new(playback_session));
            app.manage(Arc::new(library));
            app.manage(ImportService::start(app.handle(), &db_path, media)?);
            let sync_service = sync::SyncService::new(db_path.clone(), data.join("sync"));
            sync_service.attach(app.handle().clone());
            app.manage(sync_service);
            {
                let handle = app.handle().clone();
                let library = handle.state::<Arc<DesktopLibrary>>().inner().clone();
                async_runtime::spawn(async move {
                    match handle.state::<sync::SyncService>().restore(library).await {
                        Ok(sync::SyncStatus {
                            error: Some(error), ..
                        }) => {
                            eprintln!("could not start Wi-Fi sync: {error}");
                        }
                        Err(error) => eprintln!("could not read Wi-Fi sync preferences: {error:?}"),
                        _ => {}
                    }
                });
            }
            builder.mount_events(app);
            let window = app
                .config()
                .app
                .windows
                .first()
                .ok_or(AppError::Unavailable)?;
            let dev = if cfg!(dev) {
                app.config().build.dev_url.clone()
            } else {
                None
            };
            let window_builder = WebviewWindowBuilder::from_config(app, window)?
                .on_navigation(move |url| local_navigation(url, dev.as_ref()));
            let main = window_builder.build()?;
            match DesktopMedia::start(app.handle(), &main) {
                Ok(controls) => {
                    app.manage(controls);
                }
                Err(error) => eprintln!("could not start system media controls: {error}"),
            }
            let handle = app.handle().clone();
            main.on_window_event(move |event| {
                if let WindowEvent::DragDrop(DragDropEvent::Drop {
                    paths, position, ..
                }) = event
                {
                    if let [path] = paths.as_slice()
                        && path
                            .extension()
                            .and_then(|ext| ext.to_str())
                            .is_some_and(|ext| {
                                matches!(
                                    ext.to_ascii_lowercase().as_str(),
                                    "jpg" | "jpeg" | "png" | "bmp" | "webp" | "gif"
                                )
                            })
                        && let Some(path) = path.to_str()
                    {
                        let scale = handle
                            .get_webview_window("main")
                            .and_then(|window| window.scale_factor().ok())
                            .unwrap_or(1.0);
                        let _ = events::ArtworkDropped {
                            path: path.into(),
                            x: position.x / scale,
                            y: position.y / scale,
                        }
                        .emit(&handle);
                        return;
                    }
                    handle.state::<ImportService>().enqueue(paths.clone());
                }
            });
            if let Err(error) = main.restore_state(window_state) {
                eprintln!("could not restore the desktop window: {error}");
            }
            main.show()?;
            let handle = app.handle().clone();
            async_runtime::spawn_blocking(move || {
                if let Err(error) = handle.state::<DesktopPlayer>().restore(&handle) {
                    eprintln!("could not restore the saved queue: {error}");
                }
            });
            Ok(())
        })
        .build(tauri::generate_context!());

    match result {
        Ok(app) => app.run(|handle, event| {
            if let RunEvent::Exit = event {
                handle.state::<ImportService>().stop();
                if let Some(service) = handle.try_state::<sync::SyncService>() {
                    async_runtime::block_on(service.stop());
                }
                let library = handle.state::<Arc<DesktopLibrary>>();
                if let Err(error) = handle.state::<DesktopPlayer>().shutdown(&library) {
                    eprintln!("could not save the playback session: {error}");
                }
                if let Some(media) = handle.try_state::<DesktopMedia>() {
                    media.stop();
                }
            }
        }),
        Err(e) => {
            eprintln!("error while running MyTunes: {e}");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bindings_are_exported() {
        export_bindings(&specta_builder()).expect("export bindings");
    }

    #[test]
    fn ping_returns_pong() {
        assert_eq!(ping().expect("ping returns normally").message, "pong");
    }

    #[test]
    fn webview_navigation_stays_on_the_app_and_configured_dev_origin() {
        let dev = Url::parse("http://localhost:1420/").expect("parse dev origin");
        for local in [
            "tauri://localhost/index.html",
            "http://tauri.localhost/index.html",
            "http://localhost:1420/path",
        ] {
            assert!(local_navigation(
                &Url::parse(local).expect("parse local URL"),
                Some(&dev)
            ));
        }
        for remote in [
            "https://example.org",
            "http://localhost:1421/",
            "http://tauri.localhost.example.org/",
            "file:///tmp/test.html",
        ] {
            assert!(!local_navigation(
                &Url::parse(remote).expect("parse remote URL"),
                Some(&dev)
            ));
        }
    }
}
