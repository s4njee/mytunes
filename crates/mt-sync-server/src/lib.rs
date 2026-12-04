//! Desktop sync server (`docs/sync-protocol.md`, story E8.S2).
//!
//! [`SyncServer::start`] opens its own connection to the desktop library,
//! loads or creates the server identity, listens with TLS 1.3 and (optionally)
//! advertises over mDNS. Authorization is by client certificate fingerprint
//! against the library's `devices` table.

pub mod identity;
mod listener;
pub mod mdns;
pub mod routes;
pub mod store;
pub mod tls;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use mt_sync_proto::wire::PairingQr;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use uuid::Uuid;

use crate::identity::{Identity, hex};
use crate::routes::AppState;
use crate::store::DesktopStore;

/// Server settings.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// The desktop library database.
    pub library_db: PathBuf,
    /// Where the server identity is stored (app data dir).
    pub identity_dir: PathBuf,
    /// Name shown on phones.
    pub server_name: String,
    /// Address to bind. Port 0 picks a free port.
    pub bind: SocketAddr,
    /// Advertise over mDNS.
    pub advertise: bool,
}

impl ServerConfig {
    /// All IPv4 interfaces on a random port, advertised.
    pub fn new(library_db: PathBuf, identity_dir: PathBuf, server_name: String) -> Self {
        Self {
            library_db,
            identity_dir,
            server_name,
            bind: SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0),
            advertise: true,
        }
    }
}

/// Server start-up failures.
#[derive(Debug, thiserror::Error)]
pub enum ServerError {
    /// Identity load or generation failed.
    #[error(transparent)]
    Identity(#[from] identity::IdentityError),
    /// The library couldn't be opened.
    #[error(transparent)]
    Store(#[from] store::StoreError),
    /// TLS setup failed.
    #[error("tls: {0}")]
    Tls(#[from] rustls::Error),
    /// Binding the listener failed.
    #[error("listen: {0}")]
    Io(#[from] std::io::Error),
    /// mDNS registration failed.
    #[error("mdns: {0}")]
    Mdns(#[from] mdns_sd::Error),
}

/// A running sync server. Stop it with [`SyncServer::stop`].
pub struct SyncServer {
    state: Arc<AppState>,
    fingerprint: [u8; 32],
    local: SocketAddr,
    shutdown: watch::Sender<bool>,
    task: JoinHandle<()>,
    advertiser: Option<mdns::Advertiser>,
}

impl SyncServer {
    /// Starts the server on the current Tokio runtime.
    ///
    /// # Errors
    ///
    /// [`ServerError`] if the identity, library, TLS, listener or mDNS setup fails.
    pub async fn start(config: ServerConfig) -> Result<Self, ServerError> {
        let identity_dir = config.identity_dir.clone();
        let name = config.server_name.clone();
        let identity =
            tokio::task::spawn_blocking(move || Identity::load_or_create(&identity_dir, &name))
                .await
                .map_err(|e| ServerError::Io(std::io::Error::other(e)))??;
        let db = config.library_db.clone();
        let store = Arc::new(
            tokio::task::spawn_blocking(move || DesktopStore::open(&db))
                .await
                .map_err(|e| ServerError::Io(std::io::Error::other(e)))??,
        );
        let library_id = store.library_id()?;
        let tls = tls::server_config(&identity)?;
        let state = Arc::new(AppState::new(store, library_id, config.server_name.clone()));
        let listener = tokio::net::TcpListener::bind(config.bind).await?;
        let local = listener.local_addr()?;
        let advertiser = if config.advertise {
            Some(mdns::Advertiser::start(
                library_id,
                &config.server_name,
                local.port(),
            )?)
        } else {
            None
        };
        let (shutdown, receiver) = watch::channel(false);
        let router = routes::router(state.clone());
        let task = tokio::spawn(listener::serve(listener, tls, router, receiver));
        Ok(Self {
            state,
            fingerprint: identity.fingerprint(),
            local,
            shutdown,
            task,
            advertiser,
        })
    }

    /// The bound address (port is real even if 0 was requested).
    pub fn local_addr(&self) -> SocketAddr {
        self.local
    }

    /// SHA-256 of the server certificate.
    pub fn fingerprint(&self) -> [u8; 32] {
        self.fingerprint
    }

    /// The library id phones pair with.
    pub fn library_id(&self) -> Uuid {
        self.state.library_id
    }

    /// Opens a pairing window and returns the QR payload. `hosts` are the
    /// `ip:port` strings the phone should try.
    pub fn begin_pairing(&self, hosts: Vec<String>, ttl: Duration) -> PairingQr {
        let token = self.state.new_pairing_token(ttl);
        let exp = std::time::SystemTime::now()
            .checked_add(ttl)
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs() as i64);
        PairingQr {
            v: 1,
            lib: self.state.library_id,
            name: self.state.server_name.clone(),
            hosts,
            fp: hex(&self.fingerprint),
            token,
            exp,
        }
    }

    /// Closes any open pairing window.
    pub fn cancel_pairing(&self) {
        self.state.cancel_pairing();
    }

    /// Stops advertising, refuses new connections and waits for the accept loop.
    pub async fn stop(self) {
        if let Some(advertiser) = self.advertiser {
            advertiser.stop();
        }
        let _ = self.shutdown.send(true);
        let _ = self.task.await;
    }
}
