//! Wi-Fi sync service: runs the protocol v1 server while the owner allows it
//! (E8.S2). The server keeps its own connection to the library and its TLS
//! identity in the app data directory.

use std::path::PathBuf;
use std::sync::Arc;

use mt_app::library::{AppError, DesktopLibrary};
use mt_app::sync::SyncSettings;
use mt_sync_server::{ServerConfig, SyncServer};
use serde::Serialize;
use specta::Type;
use tauri::{State, async_runtime};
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

/// Owns the running server, if any.
pub struct SyncService {
    library_db: PathBuf,
    identity_dir: PathBuf,
    server: Mutex<Option<SyncServer>>,
    last_error: std::sync::Mutex<Option<String>>,
}

impl SyncService {
    /// Prepares the service; nothing listens until [`SyncService::apply`].
    pub fn new(library_db: PathBuf, identity_dir: PathBuf) -> Self {
        Self {
            library_db,
            identity_dir,
            server: Mutex::new(None),
            last_error: std::sync::Mutex::new(None),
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

    /// Stops the server, if running (used on exit).
    pub async fn stop(&self) {
        if let Some(running) = self.server.lock().await.take() {
            running.stop().await;
        }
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
