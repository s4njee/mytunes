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

/// A phone paired with this library.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Type)]
pub struct PairedDevice {
    /// Device id chosen by the phone.
    pub id: String,
    /// Name the owner gave the phone.
    pub name: String,
    /// Hardware model, if reported.
    pub model: Option<String>,
    /// `ios` or `android`.
    pub platform: String,
    /// When the phone paired, ms since the Unix epoch.
    #[specta(type = specta_typescript::Number)]
    pub paired_at: i64,
    /// When the last sync finished, ms since the Unix epoch.
    #[specta(type = Option<specta_typescript::Number>)]
    pub last_sync_at: Option<i64>,
    /// Device volume size at the most recent sync start.
    #[specta(type = Option<specta_typescript::Number>)]
    pub capacity_bytes: Option<i64>,
    /// Device volume free space at the most recent sync start.
    #[specta(type = Option<specta_typescript::Number>)]
    pub free_bytes: Option<i64>,
    /// Size of the local audio library at sync start, if reported.
    #[specta(type = Option<specta_typescript::Number>)]
    pub audio_bytes: Option<i64>,
}
