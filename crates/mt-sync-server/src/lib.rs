//! Desktop sync server (`docs/sync-protocol.md`, story E8.S2).
//!
//! [`SyncServer::start`] opens its own connection to the desktop library,
//! loads or creates the server identity, listens with TLS 1.3 and (optionally)
//! advertises over mDNS. Authorization is by client certificate fingerprint
//! against the library's `devices` table.

pub mod identity;
mod listener;
pub mod mdns;
pub mod music;
pub mod progress;
pub mod routes;
pub mod store;
pub mod tls;

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use mt_sync_proto::wire::PairingQr;
use tokio::sync::watch;
use tokio::task::{JoinHandle, JoinSet};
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
    /// A specific address, or an unspecified address to bind only local LAN
    /// interfaces and loopback. Port 0 chooses a shared ephemeral port.
    pub bind: SocketAddr,
    /// Advertise over mDNS.
    pub advertise: bool,
}

impl ServerConfig {
    /// Eligible private IPv4 LAN interfaces on a random port, advertised.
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
    local: watch::Receiver<Vec<SocketAddr>>,
    shutdown: watch::Sender<bool>,
    task: JoinHandle<()>,
}

impl SyncServer {
    /// Number of authenticated audio file requests handled by this listener.
    pub fn file_request_count(&self) -> u64 {
        self.state
            .file_requests
            .load(std::sync::atomic::Ordering::Relaxed)
    }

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
        let fingerprint = identity.fingerprint();
        let state = Arc::new(AppState::new(store, library_id, config.server_name.clone()));
        let (listeners, local) = bind_listeners(config.bind).await?;
        let port = local[0].port();
        let (current_addresses, local) = watch::channel(local);
        let (shutdown, receiver) = watch::channel(false);
        let mut network = Network::new(port, tls, routes::router(state.clone()));
        for socket in listeners {
            network.add(socket)?;
        }
        network.advertise = config.advertise.then_some((library_id, config.server_name));
        let initial = local.borrow().clone();
        network.refresh_advertisement(&initial).await?;
        let dynamic = config.bind.ip().is_unspecified();
        let task = tokio::spawn(network.serve(dynamic, current_addresses, receiver));
        Ok(Self {
            state,
            fingerprint,
            local,
            shutdown,
            task,
        })
    }

    /// The bound address (port is real even if 0 was requested).
    pub fn local_addr(&self) -> SocketAddr {
        self.local.borrow()[0]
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

    /// The running (or last) sync's progress, for the desktop's sync view.
    pub fn progress(&self) -> tokio::sync::watch::Receiver<Option<progress::SyncProgress>> {
        self.state.progress.subscribe()
    }

    /// Phones that have made an authenticated request in the past minute
    /// and have not been disconnected by the desktop user.
    pub fn online_devices(&self) -> Vec<Uuid> {
        self.state.online_devices()
    }

    /// Queues a sync for a phone that's visible to the desktop.
    ///
    /// # Errors
    ///
    /// The library or its saved selection is unavailable.
    pub async fn queue_sync(&self, id: Uuid) -> Result<music::QueueSync, store::StoreError> {
        let state = self.state.clone();
        tokio::task::spawn_blocking(move || state.queue_sync(id))
            .await
            .map_err(|_| store::StoreError::MusicSettings)?
    }

    /// Ends a phone's current session, without forgetting the pairing.
    pub async fn disconnect_device(&self, id: Uuid) {
        let state = self.state.clone();
        let _ = tokio::task::spawn_blocking(move || state.disconnect(id)).await;
    }

    /// Notifies each phone that completes pairing (for the desktop's pairing sheet).
    pub fn paired_devices(&self) -> tokio::sync::broadcast::Receiver<store::Device> {
        self.state.paired.subscribe()
    }

    /// `ip:port` candidates for the pairing QR code: this machine's IPv4
    /// addresses, private LAN ranges first, without loopback or link-local.
    pub fn lan_hosts(&self) -> Vec<String> {
        self.local
            .borrow()
            .iter()
            .filter(|address| !address.ip().is_loopback())
            .take(MAX_PAIRING_HOSTS)
            .map(SocketAddr::to_string)
            .collect()
    }

    /// Closes any open pairing window.
    pub async fn cancel_pairing(&self) {
        let state = self.state.clone();
        // A pairing commit is serialized with cancellation on a blocking worker.
        let _ = tokio::task::spawn_blocking(move || state.cancel_pairing()).await;
    }

    /// Stops advertising, refuses new connections and waits for the accept loop.
    pub async fn stop(self) {
        let _ = self.shutdown.send(true);
        let _ = self.task.await;
    }
}

// Close only the sockets for vanished addresses. Other listeners retain the
// same port, TLS identity, router and in-flight sessions.
struct Network {
    port: u16,
    tls: Arc<rustls::ServerConfig>,
    router: axum::Router,
    active: HashMap<IpAddr, watch::Sender<bool>>,
    tasks: JoinSet<()>,
    advertise: Option<(Uuid, String)>,
    advertiser: Option<mdns::Advertiser>,
}

impl Network {
    fn new(port: u16, tls: Arc<rustls::ServerConfig>, router: axum::Router) -> Self {
        Self {
            port,
            tls,
            router,
            active: HashMap::new(),
            tasks: JoinSet::new(),
            advertise: None,
            advertiser: None,
        }
    }

    fn add(&mut self, socket: tokio::net::TcpListener) -> io::Result<()> {
        let ip = socket.local_addr()?.ip();
        let (stop, receiver) = watch::channel(false);
        self.active.insert(ip, stop);
        self.tasks.spawn(listener::serve(
            socket,
            self.tls.clone(),
            self.router.clone(),
            receiver,
        ));
        Ok(())
    }

    async fn reconcile(&mut self, wanted: &[IpAddr]) -> Vec<SocketAddr> {
        self.active.retain(|ip, stop| {
            let keep = wanted.contains(ip);
            if !keep {
                let _ = stop.send(true);
            }
            keep
        });
        for &ip in wanted {
            if self.active.contains_key(&ip) {
                continue;
            }
            let address = SocketAddr::new(ip, self.port);
            let result = match tokio::net::TcpListener::bind(address).await {
                Ok(socket) => self.add(socket),
                Err(error) => Err(error),
            };
            if let Err(error) = result {
                eprintln!("could not listen for Wi-Fi sync on {address}: {error}");
            }
        }
        wanted
            .iter()
            .filter(|ip| self.active.contains_key(ip))
            .map(|&ip| SocketAddr::new(ip, self.port))
            .collect()
    }

    async fn refresh_advertisement(
        &mut self,
        addresses: &[SocketAddr],
    ) -> Result<(), mdns_sd::Error> {
        let Some((library_id, name)) = &self.advertise else {
            return Ok(());
        };
        let lan = addresses
            .iter()
            .map(SocketAddr::ip)
            .filter(|ip| !ip.is_loopback())
            .collect::<Vec<_>>();
        if let Some(advertiser) = self.advertiser.take() {
            advertiser.stop().await;
        }
        if !lan.is_empty() {
            self.advertiser = Some(mdns::Advertiser::start(*library_id, name, self.port, &lan)?);
        }
        Ok(())
    }

    async fn serve(
        mut self,
        dynamic: bool,
        current: watch::Sender<Vec<SocketAddr>>,
        mut shutdown: watch::Receiver<bool>,
    ) {
        let mut changes = tokio::time::interval(Duration::from_secs(2));
        changes.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut retry_advertisement = false;
        loop {
            tokio::select! {
                biased;
                _ = shutdown.changed() => break,
                _ = self.tasks.join_next(), if !self.tasks.is_empty() => {},
                _ = changes.tick(), if dynamic => {
                    if let Ok(wanted) = listen_ips(Ipv4Addr::UNSPECIFIED.into()) {
                        let addresses = self.reconcile(&wanted).await;
                        let changed = current.send_if_modified(|previous| {
                            if *previous == addresses {
                                return false;
                            }
                            *previous = addresses.clone();
                            true
                        });
                        if changed || retry_advertisement {
                            retry_advertisement = self.refresh_advertisement(&addresses).await.is_err();
                        }
                    }
                }
            }
        }
        if let Some(advertiser) = self.advertiser.take() {
            advertiser.stop().await;
        }
        for stop in self.active.into_values() {
            let _ = stop.send(true);
        }
        while self.tasks.join_next().await.is_some() {}
    }
}

fn listen_ips(bind: IpAddr) -> io::Result<Vec<IpAddr>> {
    if bind.is_unspecified() {
        let mut lan = lan_addresses()?;
        // Local diagnostics remain available even without an active LAN, but
        // loopback can't appear in a QR code or mDNS record.
        lan.push(Ipv4Addr::LOCALHOST);
        Ok(lan.into_iter().map(IpAddr::V4).collect())
    } else {
        Ok(vec![bind])
    }
}

async fn bind_listeners(
    bind: SocketAddr,
) -> io::Result<(Vec<tokio::net::TcpListener>, Vec<SocketAddr>)> {
    bind_addresses(&listen_ips(bind.ip())?, bind.port()).await
}

async fn bind_addresses(
    ips: &[IpAddr],
    mut port: u16,
) -> io::Result<(Vec<tokio::net::TcpListener>, Vec<SocketAddr>)> {
    let mut listeners = Vec::with_capacity(ips.len());
    let mut addresses = Vec::with_capacity(ips.len());
    for &ip in ips {
        let socket = tokio::net::TcpListener::bind(SocketAddr::new(ip, port)).await?;
        let local = socket.local_addr()?;
        port = local.port();
        addresses.push(local);
        listeners.push(socket);
    }
    Ok((listeners, addresses))
}

fn lan_addresses() -> io::Result<Vec<Ipv4Addr>> {
    let mut addresses: Vec<Ipv4Addr> = if_addrs::get_if_addrs()?
        .iter()
        .filter_map(lan_ipv4)
        .collect();
    let rank = |ip: &Ipv4Addr| match ip.octets() {
        [192, 168, ..] => 0,
        [10, ..] => 1,
        [172, b, ..] if (16..32).contains(&b) => 2,
        _ => 3,
    };
    addresses.sort_by_key(|ip| (rank(ip), *ip));
    addresses.dedup();
    Ok(addresses)
}

/// At most this many addresses go in the QR code; the first one usually works.
const MAX_PAIRING_HOSTS: usize = 4;

fn lan_ipv4(interface: &if_addrs::Interface) -> Option<Ipv4Addr> {
    // Tunnel names can be customized. Use the platform's point-to-point flag
    // too, and keep unknown status since not every OS provides link state.
    if interface.is_p2p()
        || !matches!(
            interface.oper_status,
            if_addrs::IfOperStatus::Up | if_addrs::IfOperStatus::Unknown
        )
    {
        return None;
    }
    match interface.ip() {
        IpAddr::V4(ip) if is_lan_ipv4(&interface.name, ip) => Some(ip),
        _ => None,
    }
}

/// Private LANs on real interfaces, excluding container and VPN routes.
fn is_lan_ipv4(name: &str, addr: Ipv4Addr) -> bool {
    const PREFIXES: &[&str] = &[
        "docker",
        "br-",
        "veth",
        "virbr",
        "vboxnet",
        "vmnet",
        "podman",
        "cni",
        "flannel",
        "lxc",
        "lxd",
        "incusbr",
        "waydroid",
        "tailscale",
        "tun",
        "tap",
        "utun",
        "wg",
        "vethernet",
    ];
    let name = name.to_ascii_lowercase();
    addr.is_private() && !PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lan_selection_uses_adapter_metadata_even_with_an_unremarkable_name() {
        use if_addrs::{IfAddr, IfOperStatus, Ifv4Addr, Interface};

        let ip = Ipv4Addr::new(192, 168, 1, 7);
        let mut adapter = Interface {
            name: "Office Link".into(),
            addr: IfAddr::V4(Ifv4Addr {
                ip,
                netmask: Ipv4Addr::new(255, 255, 255, 0),
                prefixlen: 24,
                broadcast: None,
            }),
            index: None,
            oper_status: IfOperStatus::Up,
            is_p2p: false,
            #[cfg(windows)]
            adapter_name: "{TEST-ADAPTER}".into(),
        };
        assert_eq!(lan_ipv4(&adapter), Some(ip));

        adapter.is_p2p = true;
        assert_eq!(lan_ipv4(&adapter), None, "point-to-point tunnel");
        adapter.is_p2p = false;
        adapter.oper_status = IfOperStatus::LowerLayerDown;
        assert_eq!(lan_ipv4(&adapter), None, "known inactive adapter");
        adapter.oper_status = IfOperStatus::Unknown;
        assert_eq!(lan_ipv4(&adapter), Some(ip), "missing status alone");
    }

    #[test]
    fn virtual_interfaces_and_non_lan_addresses_are_skipped() {
        let lan = Ipv4Addr::new(192, 168, 1, 7);
        for name in [
            "docker0",
            "br-1a2b3c",
            "veth12ab",
            "virbr0",
            "vboxnet0",
            "tailscale0",
            "utun0",
            "vEthernet (WSL)",
        ] {
            assert!(!is_lan_ipv4(name, lan), "{name}");
        }
        for name in ["wlan0", "enp5s0", "eth0", "wlp3s0", "en0"] {
            assert!(is_lan_ipv4(name, lan), "{name}");
        }
        assert!(!is_lan_ipv4("eth0", Ipv4Addr::new(8, 8, 8, 8)));
        assert!(!is_lan_ipv4("en0", Ipv4Addr::new(169, 254, 2, 1)));
        assert!(!is_lan_ipv4("lo", Ipv4Addr::LOCALHOST));
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn listeners_share_an_ephemeral_port_without_binding_the_wildcard() {
        let ips = [Ipv4Addr::new(127, 0, 0, 1), Ipv4Addr::new(127, 0, 0, 2)].map(IpAddr::V4);
        let (_listeners, local) = bind_addresses(&ips, 0).await.unwrap();
        assert_eq!(local.len(), 2);
        assert_eq!(local[0].port(), local[1].port());
        assert_ne!(local[0].port(), 0);
        assert_eq!(local.iter().map(SocketAddr::ip).collect::<Vec<_>>(), ips);
        assert!(
            tokio::net::TcpStream::connect((Ipv4Addr::new(127, 0, 0, 3), local[0].port()))
                .await
                .is_err()
        );
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn network_reconciles_addresses_without_restarting_surviving_listeners() {
        let root = tempfile::tempdir().unwrap();
        let identity = Identity::load_or_create(root.path(), "Network test").unwrap();
        let local = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let other = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2));
        let failed = tokio::net::TcpListener::bind(SocketAddr::new(other, 0))
            .await
            .unwrap();
        let port = failed.local_addr().unwrap().port();
        let first = tokio::net::TcpListener::bind(SocketAddr::new(local, port))
            .await
            .unwrap();
        let mut network = Network::new(
            port,
            tls::server_config(&identity).unwrap(),
            axum::Router::new(),
        );
        network.add(first).unwrap();
        let existing = network.active.get(&local).unwrap().clone();
        assert_eq!(
            network.reconcile(&[local, other]).await,
            vec![SocketAddr::new(local, port)]
        );

        drop(failed);
        assert_eq!(
            network.reconcile(&[local, other]).await,
            [local, other].map(|ip| SocketAddr::new(ip, port))
        );
        assert!(existing.same_channel(network.active.get(&local).unwrap()));
        assert!(tokio::net::TcpStream::connect((other, port)).await.is_ok());
        assert_eq!(
            network.reconcile(&[local]).await,
            vec![SocketAddr::new(local, port)]
        );
        tokio::time::timeout(Duration::from_secs(1), network.tasks.join_next())
            .await
            .unwrap();
        assert!(tokio::net::TcpStream::connect((other, port)).await.is_err());
        assert!(tokio::net::TcpStream::connect((local, port)).await.is_ok());
    }

    #[tokio::test]
    async fn stop_closes_a_peer_that_never_finishes_tls() {
        use tokio::io::AsyncReadExt;

        let root = tempfile::tempdir().unwrap();
        let mut config = ServerConfig::new(
            root.path().join("library.sqlite"),
            root.path().join("identity"),
            "shutdown check".into(),
        );
        config.bind = SocketAddr::new(Ipv4Addr::LOCALHOST.into(), 0);
        config.advertise = false;
        let server = SyncServer::start(config).await.unwrap();
        let addr = server.local_addr();
        let mut peer = tokio::net::TcpStream::connect(addr).await.unwrap();
        tokio::time::timeout(Duration::from_secs(3), server.stop())
            .await
            .unwrap();
        let read = tokio::time::timeout(Duration::from_secs(1), peer.read(&mut [0; 1]))
            .await
            .unwrap();
        assert!(read.is_err() || read.unwrap() == 0);
        assert!(tokio::net::TcpStream::connect(addr).await.is_err());
    }
}
