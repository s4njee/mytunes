//! mDNS advertising of `_mytunes._tcp` while the server runs.

use mdns_sd::{ServiceDaemon, ServiceInfo};
use uuid::Uuid;

/// Service type advertised by the desktop.
pub const SERVICE_TYPE: &str = "_mytunes._tcp.local.";

/// Keeps the advertisement alive until dropped or [`Advertiser::stop`]ped.
pub struct Advertiser {
    daemon: ServiceDaemon,
    fullname: String,
}

impl Advertiser {
    /// Advertises the library on every interface mdns-sd manages.
    ///
    /// # Errors
    ///
    /// An mdns-sd error if the daemon or registration fails.
    pub fn start(library_id: Uuid, name: &str, port: u16) -> Result<Self, mdns_sd::Error> {
        let daemon = ServiceDaemon::new()?;
        let short = &library_id.simple().to_string()[..8];
        let host = format!("mytunes-{short}.local.");
        let instance = format!("{name} ({short})");
        let properties = [
            ("v", "1".to_owned()),
            ("lib", library_id.to_string()),
            ("name", name.to_owned()),
        ];
        let info = ServiceInfo::new(SERVICE_TYPE, &instance, &host, "", port, &properties[..])?
            .enable_addr_auto();
        let fullname = info.get_fullname().to_owned();
        daemon.register(info)?;
        Ok(Self { daemon, fullname })
    }

    /// Withdraws the advertisement and stops the daemon.
    pub fn stop(self) {
        let _ = self.daemon.unregister(&self.fullname);
        let _ = self.daemon.shutdown();
    }
}
