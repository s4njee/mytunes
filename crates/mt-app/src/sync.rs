//! Wi-Fi sync preferences (E8.S2 AC1).

use serde::{Deserialize, Serialize};
use specta::Type;

/// Settings key for [`SyncSettings`].
pub(crate) const KEY: &str = "desktop.sync";

/// Whether the desktop offers sync to paired phones on the local network.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize, Type)]
#[serde(default)]
pub struct SyncSettings {
    /// Run the sync server. Off until the owner enables it or pairs a phone.
    pub enabled: bool,
}
