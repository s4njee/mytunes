//! mDNS advertising of `_mytunes._tcp` while the server runs.

use std::net::IpAddr;
use std::time::Duration;

use mdns_sd::{IfKind, ServiceDaemon, ServiceInfo};
use uuid::Uuid;

/// Service type advertised by the desktop.
pub const SERVICE_TYPE: &str = "_mytunes._tcp.local.";

/// Keeps the advertisement alive until dropped or [`Advertiser::stop`]ped.
pub struct Advertiser {
    daemon: ServiceDaemon,
    fullname: String,
}

impl Advertiser {
    /// Advertises only the addresses on which the sync server accepts connections.
    ///
    /// # Errors
    ///
    /// An mdns-sd error if the daemon or registration fails.
    pub fn start(
        library_id: Uuid,
        name: &str,
        port: u16,
        addresses: &[IpAddr],
    ) -> Result<Self, mdns_sd::Error> {
        let daemon = ServiceDaemon::new()?;
        daemon.disable_interface(IfKind::All)?;
        daemon.enable_interface(
            addresses
                .iter()
                .copied()
                .map(IfKind::Addr)
                .collect::<Vec<_>>(),
        )?;
        let short = &library_id.simple().to_string()[..8];
        let host = format!("mytunes-{short}.local.");
        let instance = format!("{name} ({short})");
        let properties = [
            ("v", "1".to_owned()),
            ("lib", library_id.to_string()),
            ("name", name.to_owned()),
        ];
        let info = ServiceInfo::new(
            SERVICE_TYPE,
            &instance,
            &host,
            addresses,
            port,
            &properties[..],
        )?;
        let fullname = info.get_fullname().to_owned();
        daemon.register(info)?;
        Ok(Self { daemon, fullname })
    }

    /// Withdraws the advertisement and stops the daemon.
    pub async fn stop(self) {
        // Wait for the goodbye before publishing a replacement under the
        // same service name, otherwise the old daemon can flush the new one.
        if let Ok(unregistered) = self.daemon.unregister(&self.fullname) {
            let _ =
                tokio::time::timeout(Duration::from_millis(500), unregistered.recv_async()).await;
        }
        if let Ok(shutdown) = self.daemon.shutdown() {
            let _ = tokio::time::timeout(Duration::from_millis(500), shutdown.recv_async()).await;
        }
    }
}
