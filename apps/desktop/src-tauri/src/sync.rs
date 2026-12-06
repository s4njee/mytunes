//! Wi-Fi sync service: runs the protocol v1 server while the owner allows it
//! (E8.S2). The server keeps its own connection to the library and its TLS
//! identity in the app data directory.

use std::path::PathBuf;
use std::sync::Arc;

use mt_app::library::{AppError, DesktopLibrary};
use mt_app::sync::{PairedDevice, SyncSettings};
use mt_sync_server::{ServerConfig, SyncServer};
use serde::{Deserialize, Serialize};
use specta::Type;
use tauri::{AppHandle, Manager, State, async_runtime};
use tauri_specta::Event;
use tokio::sync::Mutex;

/// What the preferences panel shows about sync.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Type)]
pub struct SyncStatus {
    /// The owner allows Wi-Fi sync.
    pub enabled: bool,
    /// The server is listening.
    pub running: bool,
    /// The TCP port, while running.
    pub port: Option<u16>,
    /// Explicitly configured port. None selects automatic.
    pub fixed_port: Option<u16>,
    /// Why starting the server or changing its port failed.
    pub error: Option<String>,
}

/// A phone finished pairing while the pairing sheet was open.
#[derive(Clone, Debug, Deserialize, Serialize, Type, tauri_specta::Event)]
pub struct DevicePaired {
    /// The new device's id.
    pub id: String,
    /// The name the owner gave the phone.
    pub name: String,
}

/// Where a phone's sync is, for the sync view.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, Type, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SyncStage {
    /// The phone started a session; the plan isn't known yet.
    Preparing,
    /// Files are being copied.
    Copying,
    /// The phone finished the sync.
    Complete,
    /// The desktop user disconnected the phone.
    Disconnected,
    /// The phone stopped the sync without completing.
    Stopped,
}

/// The running (or last) sync, as the desktop sync view shows it. It carries
/// the same figures as the phone's sync screen (ADR-0035).
#[derive(Clone, Debug, Deserialize, Serialize, Type)]
pub struct SyncProgress {
    /// The syncing phone's id.
    pub device_id: String,
    /// Its name, as listed under Devices.
    pub device_name: String,
    /// Where the sync is.
    pub stage: SyncStage,
    /// Files fully sent.
    pub files_done: u32,
    /// Files in the plan.
    pub files_total: u32,
    /// Bytes sent so far.
    #[specta(type = specta_typescript::Number)]
    pub bytes_done: u64,
    /// Bytes in the plan.
    #[specta(type = specta_typescript::Number)]
    pub bytes_total: u64,
    /// Albums ready to play on the phone.
    pub albums_done: u32,
    /// Albums in the plan.
    pub albums_total: u32,
    /// Tracks the sync removes from the phone.
    pub removed: u32,
    /// The track being sent.
    pub current_title: Option<String>,
    /// Its artist.
    pub current_artist: Option<String>,
    /// Last change, ms since the Unix epoch.
    #[specta(type = specta_typescript::Number)]
    pub updated_ms: i64,
}

impl From<mt_sync_server::progress::SyncProgress> for SyncProgress {
    fn from(p: mt_sync_server::progress::SyncProgress) -> Self {
        use mt_sync_server::progress::SyncStage as Stage;
        let count = |n: u64| u32::try_from(n).unwrap_or(u32::MAX);
        Self {
            device_id: p.device_id.to_string(),
            device_name: p.device_name,
            stage: match p.stage {
                Stage::Preparing => SyncStage::Preparing,
                Stage::Copying => SyncStage::Copying,
                Stage::Complete => SyncStage::Complete,
                Stage::Disconnected => SyncStage::Disconnected,
                Stage::Stopped => SyncStage::Stopped,
            },
            files_done: count(p.files_done),
            files_total: count(p.files_total),
            bytes_done: p.bytes_done,
            bytes_total: p.bytes_total,
            albums_done: count(p.albums_done),
            albums_total: count(p.albums_total),
            removed: count(p.removed),
            current_title: p.current_title,
            current_artist: p.current_artist,
            updated_ms: p.updated_ms,
        }
    }
}

/// At most this often the sync view hears about progress.
const PROGRESS_INTERVAL: std::time::Duration = std::time::Duration::from_millis(250);

/// What the pairing sheet shows.
#[derive(Clone, Debug, Serialize, Type)]
pub struct PairingSheet {
    /// The QR code as an SVG document.
    pub qr_svg: String,
    /// `ip:port` addresses the phone will try, most likely first.
    pub hosts: Vec<String>,
    /// When the code stops working, ms since the Unix epoch.
    #[specta(type = specta_typescript::Number)]
    pub expires_at: i64,
    /// The computer's name, as phones will show it.
    pub server_name: String,
}

/// How long a pairing code stays valid (E8.S3 AC1).
const PAIRING_WINDOW: std::time::Duration = std::time::Duration::from_secs(5 * 60);

#[derive(Default)]
struct LiveSync {
    server: Option<SyncServer>,
    error: Option<String>,
    pairing: u64,
    pairing_watch: Option<async_runtime::JoinHandle<()>>,
}

impl LiveSync {
    fn status(&self, preferences: &SyncPreferences) -> SyncStatus {
        SyncStatus {
            enabled: preferences.enabled,
            fixed_port: preferences.fixed_port,
            running: self.server.is_some(),
            port: self
                .server
                .as_ref()
                .map(|server| server.local_addr().port()),
            error: self.error.clone(),
        }
    }

    fn replace_window(&mut self) {
        self.pairing = self.pairing.wrapping_add(1);
        if let Some(watch) = self.pairing_watch.take() {
            watch.abort();
        }
    }

    async fn stop(&mut self) {
        if let Some(server) = self.server.take() {
            server.stop().await;
        }
    }
}

/// Owns the running server and serializes preference and pairing transitions.
pub struct SyncService {
    library_db: PathBuf,
    identity_dir: PathBuf,
    live: Arc<Mutex<LiveSync>>,
    app: std::sync::OnceLock<AppHandle>,
}

struct SyncPreferences {
    enabled: bool,
    fixed_port: Option<u16>,
    last_auto_port: Option<u16>,
}

async fn sync_preferences(library: Arc<DesktopLibrary>) -> Result<SyncPreferences, AppError> {
    async_runtime::spawn_blocking(move || {
        Ok(SyncPreferences {
            enabled: library.sync_settings()?.enabled,
            fixed_port: library.sync_fixed_port()?,
            last_auto_port: library.sync_last_auto_port()?,
        })
    })
    .await
    .map_err(|_| AppError::Unavailable)?
}

async fn remember_port(library: Arc<DesktopLibrary>, port: u16) {
    if let Ok(Err(error)) =
        async_runtime::spawn_blocking(move || library.remember_sync_auto_port(port)).await
    {
        eprintln!("could not remember the automatic sync port: {error:?}");
    }
}

impl SyncService {
    /// Prepares the service without opening a listener.
    pub fn new(library_db: PathBuf, identity_dir: PathBuf) -> Self {
        Self {
            library_db,
            identity_dir,
            live: Arc::default(),
            app: std::sync::OnceLock::new(),
        }
    }

    /// Lets the service announce sync progress to the window.
    pub fn attach(&self, app: AppHandle) {
        let _ = self.app.set(app);
    }

    /// Publishes the server's progress on the sync stream until the server
    /// stops. The stream keeps the latest value for a view opened later.
    fn forward_progress(&self, server: &SyncServer) {
        let Some(app) = self.app.get().cloned() else {
            return;
        };
        let mut progress = server.progress();
        async_runtime::spawn(async move {
            while progress.changed().await.is_ok() {
                let snapshot = progress.borrow_and_update().clone();
                if let Some(snapshot) = snapshot {
                    if snapshot.stage == mt_sync_server::progress::SyncStage::Complete {
                        let app = app.clone();
                        async_runtime::spawn_blocking(move || {
                            let library = app.state::<Arc<DesktopLibrary>>();
                            if let Ok(revision) = library.invalidate_views() {
                                let _ = crate::events::LibraryChanged { revision }.emit(&app);
                            }
                        });
                    }
                    if let Err(error) = app
                        .state::<crate::events::DesktopChannels>()
                        .sync
                        .publish(SyncProgress::from(snapshot))
                    {
                        eprintln!("could not publish sync progress: {error:?}");
                    }
                }
                tokio::time::sleep(PROGRESS_INTERVAL).await;
            }
        });
    }

    fn server_config(&self, port: u16) -> ServerConfig {
        let mut config = ServerConfig::new(
            self.library_db.clone(),
            self.identity_dir.clone(),
            computer_name(),
        );
        config.bind.set_port(port);
        #[cfg(test)]
        {
            // Unit tests exercise real listeners without publishing test
            // libraries or depending on the test runner’s network.
            config.bind.set_ip(std::net::Ipv4Addr::LOCALHOST.into());
            config.advertise = false;
        }
        config
    }

    async fn ensure_server(
        &self,
        live: &mut LiveSync,
        library: Arc<DesktopLibrary>,
        preferences: &SyncPreferences,
    ) {
        if live.server.is_some() {
            return;
        }
        let preferred = preferences
            .fixed_port
            .or(preferences.last_auto_port)
            .unwrap_or(0);
        let mut start = SyncServer::start(self.server_config(preferred)).await;
        if preferences.fixed_port.is_none()
            && preferred != 0
            && matches!(&start, Err(mt_sync_server::ServerError::Io(error)) if error.kind() == std::io::ErrorKind::AddrInUse)
        {
            start = SyncServer::start(self.server_config(0)).await;
        }
        match start {
            Ok(started) => {
                if preferences.fixed_port.is_none() {
                    remember_port(library, started.local_addr().port()).await;
                }
                self.forward_progress(&started);
                live.server = Some(started);
                live.error = None;
            }
            Err(error) => live.error = Some(error.to_string()),
        }
    }

    /// Restore the saved preference on application startup.
    pub async fn restore(&self, library: Arc<DesktopLibrary>) -> Result<SyncStatus, AppError> {
        let mut live = self.live.lock().await;
        let preferences = sync_preferences(library.clone()).await?;
        if preferences.enabled {
            self.ensure_server(&mut live, library, &preferences).await;
        }
        Ok(live.status(&preferences))
    }

    async fn set_enabled(
        &self,
        library: Arc<DesktopLibrary>,
        enabled: bool,
    ) -> Result<SyncStatus, AppError> {
        let mut live = self.live.lock().await;
        let db = library.clone();
        async_runtime::spawn_blocking(move || db.save_sync_settings(&SyncSettings { enabled }))
            .await
            .map_err(|_| AppError::Unavailable)??;
        let preferences = sync_preferences(library.clone()).await?;
        if enabled {
            self.ensure_server(&mut live, library, &preferences).await;
        } else {
            live.replace_window();
            if let Some(server) = &live.server {
                server.cancel_pairing().await;
            }
            live.stop().await;
            live.error = None;
        }
        Ok(live.status(&preferences))
    }

    async fn set_fixed_port(
        &self,
        library: Arc<DesktopLibrary>,
        port: Option<u16>,
    ) -> Result<SyncStatus, AppError> {
        if port == Some(0) {
            return Err(AppError::Unavailable);
        }
        let mut live = self.live.lock().await;
        let mut preferences = sync_preferences(library.clone()).await?;
        let running_port = live
            .server
            .as_ref()
            .map(|server| server.local_addr().port());
        let mut replacement = None;
        if let Some((current, requested)) = running_port.zip(port)
            && requested != current
        {
            // Keep the old listener available if the new port is occupied.
            // Start the candidate without publishing a duplicate mDNS record.
            let mut config = self.server_config(requested);
            config.advertise = false;
            match SyncServer::start(config).await {
                Ok(server) => replacement = Some(server),
                Err(error) => {
                    live.error = Some(format!("Could not use port {requested}: {error}"));
                    return Ok(live.status(&preferences));
                }
            }
        }
        let db = library.clone();
        let saved = async_runtime::spawn_blocking(move || db.save_sync_fixed_port(port))
            .await
            .map_err(|_| AppError::Unavailable)
            .and_then(|result| result);
        if let Some(candidate) = replacement {
            candidate.stop().await;
            saved?;
            live.replace_window();
            if let Some(server) = &live.server {
                server.cancel_pairing().await;
            }
            live.stop().await;
        } else {
            saved?;
        }
        preferences.fixed_port = port;
        if let Some(current) = running_port
            && port.is_none()
        {
            remember_port(library.clone(), current).await;
        }
        live.error = None;
        if preferences.enabled {
            self.ensure_server(&mut live, library, &preferences).await;
        }
        Ok(live.status(&preferences))
    }

    async fn status(&self, library: Arc<DesktopLibrary>) -> Result<SyncStatus, AppError> {
        let live = self.live.lock().await;
        Ok(live.status(&sync_preferences(library).await?))
    }

    /// The listener may run temporarily while a pairing code is active.
    async fn begin_pairing(
        &self,
        library: Arc<DesktopLibrary>,
        ttl: std::time::Duration,
    ) -> Result<Option<PairingSheet>, AppError> {
        let mut live = self.live.lock().await;
        let preferences = sync_preferences(library.clone()).await?;
        self.ensure_server(&mut live, library.clone(), &preferences)
            .await;
        live.replace_window();
        let Some(server) = live.server.as_ref() else {
            return Ok(None);
        };
        let hosts = server.lan_hosts();
        if hosts.is_empty() {
            server.cancel_pairing().await;
            if !preferences.enabled {
                live.stop().await;
            }
            live.error =
                Some("No local Wi-Fi or Ethernet address is available for pairing.".into());
            return Ok(None);
        }
        live.error = None;
        let server = live.server.as_ref().ok_or(AppError::Unavailable)?;
        let mut paired = server.paired_devices();
        let qr = server.begin_pairing(hosts.clone(), ttl);
        let generation = live.pairing;
        let runtime = self.live.clone();
        let app = self.app.get().cloned();
        live.pairing_watch = Some(async_runtime::spawn(async move {
            let result = tokio::time::timeout(ttl, paired.recv()).await;
            if let Ok(Ok(device)) = result
                && let Some(app) = app
            {
                let event = DevicePaired {
                    id: device.id.to_string(),
                    name: device.name,
                };
                if let Err(error) = event.emit(&app) {
                    eprintln!("could not announce the paired phone: {error}");
                }
            }
            if let Err(error) = close_pairing(&runtime, library, Some(generation)).await {
                eprintln!("could not restore Wi-Fi sync after pairing: {error:?}");
            }
        }));
        Ok(Some(PairingSheet {
            qr_svg: render_qr(&qr.to_qr_text()),
            hosts,
            expires_at: qr.exp * 1_000,
            server_name: qr.name,
        }))
    }

    /// Stops the server, if running (used on exit).
    pub async fn stop(&self) {
        let mut live = self.live.lock().await;
        live.replace_window();
        if let Some(server) = &live.server {
            server.cancel_pairing().await;
        }
        live.stop().await;
    }
}

async fn close_pairing(
    runtime: &Mutex<LiveSync>,
    library: Arc<DesktopLibrary>,
    generation: Option<u64>,
) -> Result<(), AppError> {
    let mut live = runtime.lock().await;
    if let Some(generation) = generation {
        if live.pairing != generation {
            return Ok(());
        }
        // This is the watcher itself. Dropping its handle must not abort it.
        live.pairing_watch.take();
        live.pairing = live.pairing.wrapping_add(1);
    } else {
        live.replace_window();
    }
    if let Some(server) = &live.server {
        server.cancel_pairing().await;
    }
    let preferences = sync_preferences(library).await;
    if !preferences.as_ref().is_ok_and(|settings| settings.enabled) {
        live.stop().await;
    }
    preferences.map(|_| ())
}

/// Renders QR text as a black-on-white SVG with the standard quiet zone.
fn render_qr(text: &str) -> String {
    match qrcode::QrCode::with_error_correction_level(text, qrcode::EcLevel::M) {
        Ok(code) => code
            .render::<qrcode::render::svg::Color<'_>>()
            .min_dimensions(240, 240)
            .quiet_zone(true)
            .dark_color(qrcode::render::svg::Color("#000000"))
            .light_color(qrcode::render::svg::Color("#ffffff"))
            .build(),
        Err(_) => String::new(),
    }
}

/// The name phones show for this computer.
fn computer_name() -> String {
    let from_env = ["COMPUTERNAME", "HOSTNAME"]
        .iter()
        .find_map(|key| std::env::var(key).ok())
        .filter(|name| !name.trim().is_empty());
    from_env
        .or_else(|| {
            std::fs::read_to_string("/etc/hostname")
                .ok()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "MyTunes".to_owned())
}

/// Reads the sync preference and server state.
#[tauri::command]
#[specta::specta]
pub async fn sync_status_get(
    library: State<'_, Arc<DesktopLibrary>>,
    service: State<'_, SyncService>,
) -> Result<SyncStatus, AppError> {
    service.status(library.inner().clone()).await
}

/// Saves the "Allow Wi-Fi sync" preference, then starts or stops the server.
#[tauri::command]
#[specta::specta]
pub async fn sync_set_enabled(
    enabled: bool,
    library: State<'_, Arc<DesktopLibrary>>,
    service: State<'_, SyncService>,
) -> Result<SyncStatus, AppError> {
    service.set_enabled(library.inner().clone(), enabled).await
}

/// Sets a fixed port or switches back to automatic selection.
#[tauri::command]
#[specta::specta]
pub async fn sync_set_fixed_port(
    port: Option<u16>,
    library: State<'_, Arc<DesktopLibrary>>,
    service: State<'_, SyncService>,
) -> Result<SyncStatus, AppError> {
    service.set_fixed_port(library.inner().clone(), port).await
}

/// Opens a five-minute pairing window without changing saved preferences.
/// Returns `None` if the server couldn't start. The status explains why.
#[tauri::command]
#[specta::specta]
pub async fn sync_pair_begin(
    library: State<'_, Arc<DesktopLibrary>>,
    service: State<'_, SyncService>,
) -> Result<Option<PairingSheet>, AppError> {
    service
        .begin_pairing(library.inner().clone(), PAIRING_WINDOW)
        .await
}

/// Closes the pairing window and stops a listener started for pairing only.
#[tauri::command]
#[specta::specta]
pub async fn sync_pair_cancel(
    library: State<'_, Arc<DesktopLibrary>>,
    service: State<'_, SyncService>,
) -> Result<(), AppError> {
    close_pairing(&service.live, library.inner().clone(), None).await
}

/// Lists paired phones.
#[tauri::command]
#[specta::specta]
pub async fn sync_devices_list(
    library: State<'_, Arc<DesktopLibrary>>,
) -> Result<Vec<PairedDevice>, AppError> {
    let library = library.inner().clone();
    async_runtime::spawn_blocking(move || library.paired_devices())
        .await
        .map_err(|_| AppError::Unavailable)?
}

/// Reads the phone's saved preferences, available collections and estimate.
#[tauri::command]
#[specta::specta]
pub async fn sync_device_music_get(
    id: String,
    service: State<'_, SyncService>,
) -> Result<mt_sync_server::music::DeviceMusic, AppError> {
    let device = id.parse().map_err(|_| AppError::Unavailable)?;
    let path = service.library_db.clone();
    async_runtime::spawn_blocking(move || {
        mt_sync_server::store::DesktopStore::open(&path)
            .and_then(|store| store.device_music(device))
            .map_err(|_| AppError::Library)
    })
    .await
    .map_err(|_| AppError::Unavailable)?
}

/// Saves device music preferences and returns the new capacity estimate.
#[tauri::command]
#[specta::specta]
pub async fn sync_device_music_save(
    id: String,
    settings: mt_sync_server::music::MusicSettings,
    service: State<'_, SyncService>,
) -> Result<Option<mt_sync_server::music::MusicEstimate>, AppError> {
    let device = id.parse().map_err(|_| AppError::Unavailable)?;
    let path = service.library_db.clone();
    async_runtime::spawn_blocking(move || {
        mt_sync_server::store::DesktopStore::open(&path)
            .and_then(|store| store.save_music(device, settings))
            .map_err(|_| AppError::Library)
    })
    .await
    .map_err(|_| AppError::Unavailable)?
}

/// List the requested songs for a manually managed phone.
#[tauri::command]
#[specta::specta]
pub async fn sync_device_manual_tracks(
    id: String,
    service: State<'_, SyncService>,
) -> Result<Vec<mt_sync_server::music::ManualTrack>, AppError> {
    let device = id.parse().map_err(|_| AppError::Unavailable)?;
    let path = service.library_db.clone();
    async_runtime::spawn_blocking(move || {
        mt_sync_server::store::DesktopStore::open(&path)
            .and_then(|store| store.manual_tracks(device))
            .map_err(|_| AppError::Library)
    })
    .await
    .map_err(|_| AppError::Unavailable)?
}

/// Queue additions or removals for the phone's next sync.
#[tauri::command]
#[specta::specta]
pub async fn sync_device_manual_edit(
    id: String,
    edit: mt_sync_server::music::ManualMusicEdit,
    service: State<'_, SyncService>,
) -> Result<Vec<mt_sync_server::music::ManualTrack>, AppError> {
    let device = id.parse().map_err(|_| AppError::Unavailable)?;
    let path = service.library_db.clone();
    async_runtime::spawn_blocking(move || {
        mt_sync_server::store::DesktopStore::open(&path)
            .and_then(|store| store.edit_manual_tracks(device, edit))
            .map_err(|error| match error {
                mt_sync_server::store::StoreError::NotManual => AppError::DeviceMusic {
                    message: error.to_string(),
                },
                _ => AppError::Library,
            })
    })
    .await
    .map_err(|_| AppError::Unavailable)?
}

/// Paired phones currently sending requests to this desktop.
#[tauri::command]
#[specta::specta]
pub async fn sync_devices_online(service: State<'_, SyncService>) -> Result<Vec<String>, AppError> {
    let live = service.live.lock().await;
    Ok(live.server.as_ref().map_or_else(Vec::new, |server| {
        server
            .online_devices()
            .into_iter()
            .map(|id| id.to_string())
            .collect()
    }))
}

/// Asks a foreground phone to start syncing.
#[tauri::command]
#[specta::specta]
pub async fn sync_device_start(
    id: String,
    service: State<'_, SyncService>,
) -> Result<mt_sync_server::music::QueueSync, AppError> {
    let device = id.parse().map_err(|_| AppError::Unavailable)?;
    let live = service.live.lock().await;
    match &live.server {
        Some(server) => server
            .queue_sync(device)
            .await
            .map_err(|_| AppError::Library),
        None => Ok(mt_sync_server::music::QueueSync::Offline),
    }
}

/// Ends an active sync without deleting the phone or its settings.
#[tauri::command]
#[specta::specta]
pub async fn sync_device_disconnect(
    id: String,
    service: State<'_, SyncService>,
) -> Result<(), AppError> {
    let id = id.parse().map_err(|_| AppError::Unavailable)?;
    let live = service.live.lock().await;
    if let Some(server) = &live.server {
        server.disconnect_device(id).await;
    }
    Ok(())
}

/// Forgets a paired phone. Its next request is refused (E8.S3 AC4).
#[tauri::command]
#[specta::specta]
pub async fn sync_device_forget(
    id: String,
    library: State<'_, Arc<DesktopLibrary>>,
    service: State<'_, SyncService>,
) -> Result<bool, AppError> {
    let device = id.parse().ok();
    let library = library.inner().clone();
    let removed = async_runtime::spawn_blocking(move || library.forget_device(&id))
        .await
        .map_err(|_| AppError::Unavailable)??;
    if let Some(device) = device
        && removed
        && let Some(server) = &service.live.lock().await.server
    {
        server.disconnect_device(device).await;
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn closing_temporary_pairing_stops_the_listener_without_saving_on() {
        let dir = tempfile::tempdir().expect("temporary library");
        let path = dir.path().join("library.sqlite");
        let library = Arc::new(DesktopLibrary::open(&path).expect("open library"));
        let mut config = ServerConfig::new(path, dir.path().join("identity"), "Test PC".into());
        config.bind = "127.0.0.1:0".parse().expect("loopback");
        config.advertise = false;
        let server = SyncServer::start(config).await.expect("start listener");
        let addr = server.local_addr();
        server.begin_pairing(vec![addr.to_string()], PAIRING_WINDOW);
        let state = Mutex::new(LiveSync {
            server: Some(server),
            pairing: 2,
            ..Default::default()
        });
        assert!(!library.sync_settings().expect("preference").enabled);

        close_pairing(&state, library.clone(), Some(1))
            .await
            .expect("stale timeout");
        assert!(state.lock().await.server.is_some());
        close_pairing(&state, library.clone(), None)
            .await
            .expect("cancel pairing");
        assert!(state.lock().await.server.is_none());
        assert!(tokio::net::TcpStream::connect(addr).await.is_err());
        assert!(!library.sync_settings().expect("preference").enabled);
    }

    #[tokio::test]
    async fn closing_pairing_does_not_stop_an_explicitly_enabled_listener() {
        let dir = tempfile::tempdir().expect("temporary library");
        let path = dir.path().join("library.sqlite");
        let library = Arc::new(DesktopLibrary::open(&path).expect("open library"));
        library
            .save_sync_settings(&SyncSettings { enabled: true })
            .expect("enable sync");
        let mut config = ServerConfig::new(path, dir.path().join("identity"), "Test PC".into());
        config.bind = "127.0.0.1:0".parse().expect("loopback");
        config.advertise = false;
        let server = SyncServer::start(config).await.expect("start listener");
        let state = Mutex::new(LiveSync {
            server: Some(server),
            ..Default::default()
        });
        close_pairing(&state, library, Some(0))
            .await
            .expect("expire pairing");
        assert!(state.lock().await.server.is_some());
        state.lock().await.stop().await;
    }

    #[tokio::test]
    async fn fixed_port_is_persisted_and_automatic_keeps_a_working_endpoint() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("library.sqlite");
        let library = Arc::new(DesktopLibrary::open(&path).unwrap());
        let service = SyncService::new(path, dir.path().join("identity"));
        let blocker = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = blocker.local_addr().unwrap().port();
        drop(blocker);
        let prefs = service
            .set_fixed_port(library.clone(), Some(port))
            .await
            .unwrap();
        assert_eq!(prefs.fixed_port, Some(port));
        assert!(!prefs.enabled && !prefs.running);

        let prefs = service.set_enabled(library.clone(), true).await.unwrap();
        assert_eq!(prefs.port, Some(port));
        let blocker = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let unavailable = blocker.local_addr().unwrap().port();
        let prefs = service
            .set_fixed_port(library.clone(), Some(unavailable))
            .await
            .unwrap();
        assert_eq!(prefs.fixed_port, Some(port));
        assert_eq!(prefs.port, Some(port));
        assert!(prefs.error.is_some());

        drop(blocker);
        let prefs = service
            .set_fixed_port(library.clone(), Some(unavailable))
            .await
            .unwrap();
        assert_eq!(prefs.fixed_port, Some(unavailable));
        assert_eq!(prefs.port, Some(unavailable));
        assert!(prefs.error.is_none());
        assert!(
            tokio::net::TcpStream::connect(("127.0.0.1", port))
                .await
                .is_err()
        );

        let prefs = service.set_fixed_port(library.clone(), None).await.unwrap();
        assert_eq!(prefs.fixed_port, None);
        assert_eq!(prefs.port, Some(unavailable));
        service.stop().await;
        assert_eq!(
            service.restore(library).await.unwrap().port,
            Some(unavailable)
        );
        service.stop().await;
    }

    #[test]
    fn pairing_qr_renders_as_svg() {
        let svg = super::render_qr("mytunes-pair:1:eyJ2IjoxfQ");
        assert!(svg.starts_with("<?xml") || svg.starts_with("<svg"));
        assert!(svg.contains("</svg>") && svg.contains("#000000"));
    }
}
