//! Sync protocol v1: wire types and the pure (IO-free) logic shared by the
//! desktop server and the phone client.
//!
//! The protocol is specified in `docs/sync-protocol.md`. This crate holds:
//!
//! - [`have`]: the phone's compact, sorted list of tracks it already has.
//! - [`plan`]: the desktop's decision of what to remove and add, in album batches.
//! - [`events`]: merging phone play, skip and rating events into desktop statistics.
//! - [`wire`]: the JSON request and response bodies.

pub mod events;
pub mod have;
pub mod plan;
pub mod wire;

/// Protocol version spoken by this build.
pub const PROTOCOL_VERSION: u32 = 1;

/// Oldest protocol version this build still accepts.
pub const MIN_SUPPORTED_VERSION: u32 = 1;

/// A track identifier as 16 UUID bytes (the desktop stores it as a hyphenated
/// UUIDv7 string).
pub type TrackKey = [u8; 16];

/// Where a synced file lives inside the phone's library directory.
///
/// Matches the development seeder (`mt-db::seed`), so seeded and synced
/// libraries share one layout: `music/<first two hex digits>/<blake3 hex>.<ext>`.
pub fn device_rel_path(blake3_hex: &str, extension: &str) -> String {
    let prefix = blake3_hex.get(..2).unwrap_or("00");
    format!(
        "music/{prefix}/{blake3_hex}.{}",
        extension.to_ascii_lowercase()
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn rel_path_matches_the_seeder_layout() {
        let hash = "ab".repeat(32);
        assert_eq!(
            super::device_rel_path(&hash, "MP3"),
            format!("music/ab/{hash}.mp3")
        );
    }
}
