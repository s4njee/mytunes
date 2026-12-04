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
use tauri::{AppHandle, State, async_runtime};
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
    /// Why the server isn't running although it's enabled.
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

/// Owns the running server, if any.
pub struct SyncService {
    library_db: PathBuf,
    identity_dir: PathBuf,
    server: Mutex<Option<SyncServer>>,
    last_error: std::sync::Mutex<Option<String>>,
    pairing_watch: std::sync::Mutex<Option<async_runtime::JoinHandle<()>>>,
}

impl SyncService {
    /// Prepares the service; nothing listens until [`SyncService::apply`].
    pub fn new(library_db: PathBuf, identity_dir: PathBuf) -> Self {
        Self {
            library_db,
            identity_dir,
            server: Mutex::new(None),
            last_error: std::sync::Mutex::new(None),
            pairing_watch: std::sync::Mutex::new(None),
        }
    }

    /// Starts or stops the server to match `enabled`, returning the new status.
    pub async fn apply(&self, enabled: bool) -> SyncStatus {
        let mut server = self.server.lock().await;
        if !enabled {
            if let Some(running) = server.take() {
                running.stop().await;
            }
            self.set_error(None);
            return SyncStatus::default();
        }
        if server.is_none() {
            let config = ServerConfig::new(
                self.library_db.clone(),
                self.identity_dir.clone(),
                computer_name(),
            );
            match SyncServer::start(config).await {
                Ok(started) => {
                    *server = Some(started);
                    self.set_error(None);
                }
                Err(error) => self.set_error(Some(error.to_string())),
            }
        }
        self.status_of(enabled, server.as_ref())
    }

    /// Current status for `enabled`.
    pub async fn status(&self, enabled: bool) -> SyncStatus {
        let server = self.server.lock().await;
        self.status_of(enabled, server.as_ref())
    }

    fn status_of(&self, enabled: bool, server: Option<&SyncServer>) -> SyncStatus {
        SyncStatus {
            enabled,
            running: server.is_some(),
            port: server.map(|s| s.local_addr().port()),
            error: self.last_error.lock().ok().and_then(|e| e.clone()),
        }
    }

    fn set_error(&self, error: Option<String>) {
        if let Ok(mut slot) = self.last_error.lock() {
            *slot = error;
        }
    }

    /// Opens a pairing window and watches for the phone. The server must be running.
    async fn begin_pairing(&self, app: AppHandle) -> Option<PairingSheet> {
        let server = self.server.lock().await;
        let server = server.as_ref()?;
        let mut paired = server.paired_devices();
        let hosts = server.lan_hosts();
        let qr = server.begin_pairing(hosts.clone(), PAIRING_WINDOW);
        let watch = async_runtime::spawn(async move {
            if let Ok(Ok(device)) = tokio::time::timeout(PAIRING_WINDOW, paired.recv()).await {
                let event = DevicePaired {
                    id: device.id.to_string(),
                    name: device.name,
                };
                if let Err(error) = event.emit(&app) {
                    eprintln!("could not announce the paired phone: {error}");
                }
            }
        });
        if let Ok(mut slot) = self.pairing_watch.lock()
            && let Some(previous) = slot.replace(watch)
        {
            previous.abort();
        }
        Some(PairingSheet {
            qr_svg: render_qr(&qr.to_qr_text()),
            hosts,
            expires_at: qr.exp * 1_000,
            server_name: qr.name,
        })
    }

    /// Closes the pairing window, if open.
    async fn cancel_pairing(&self) {
        if let Some(server) = self.server.lock().await.as_ref() {
            server.cancel_pairing();
        }
        if let Ok(mut slot) = self.pairing_watch.lock()
            && let Some(watch) = slot.take()
        {
            watch.abort();
        }
    }

    /// Stops the server, if running (used on exit).
    pub async fn stop(&self) {
        if let Some(running) = self.server.lock().await.take() {
            running.stop().await;
        }
    }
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
    let library = library.inner().clone();
    let settings = async_runtime::spawn_blocking(move || library.sync_settings())
        .await
        .map_err(|_| AppError::Unavailable)??;
    Ok(service.status(settings.enabled).await)
}

/// Saves the "Allow Wi-Fi sync" preference, then starts or stops the server.
#[tauri::command]
#[specta::specta]
pub async fn sync_set_enabled(
    enabled: bool,
    library: State<'_, Arc<DesktopLibrary>>,
    service: State<'_, SyncService>,
) -> Result<SyncStatus, AppError> {
    let library = library.inner().clone();
    async_runtime::spawn_blocking(move || library.save_sync_settings(&SyncSettings { enabled }))
        .await
        .map_err(|_| AppError::Unavailable)??;
    Ok(service.apply(enabled).await)
}

/// Turns Wi-Fi sync on (pairing needs the server) and opens a five-minute
/// pairing window. Returns `None` if the server couldn't start; the status
/// from `sync_status_get` then explains why.
#[tauri::command]
#[specta::specta]
pub async fn sync_pair_begin(
    app: AppHandle,
    library: State<'_, Arc<DesktopLibrary>>,
    service: State<'_, SyncService>,
) -> Result<Option<PairingSheet>, AppError> {
    let library = library.inner().clone();
    async_runtime::spawn_blocking(move || {
        library.save_sync_settings(&SyncSettings { enabled: true })
    })
    .await
    .map_err(|_| AppError::Unavailable)??;
    service.apply(true).await;
    Ok(service.begin_pairing(app).await)
}

/// Closes the pairing window.
#[tauri::command]
#[specta::specta]
pub async fn sync_pair_cancel(service: State<'_, SyncService>) -> Result<(), AppError> {
    service.cancel_pairing().await;
    Ok(())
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

/// Forgets a paired phone. Its next request is refused (E8.S3 AC4).
#[tauri::command]
#[specta::specta]
pub async fn sync_device_forget(
    id: String,
    library: State<'_, Arc<DesktopLibrary>>,
) -> Result<bool, AppError> {
    let library = library.inner().clone();
    async_runtime::spawn_blocking(move || library.forget_device(&id))
        .await
        .map_err(|_| AppError::Unavailable)?
}

#[cfg(test)]
mod tests {
    #[test]
    fn pairing_qr_renders_as_svg() {
        let svg = super::render_qr("mytunes-pair:1:eyJ2IjoxfQ");
        assert!(svg.starts_with("<?xml") || svg.starts_with("<svg"));
        assert!(svg.contains("</svg>") && svg.contains("#000000"));
    }
}
