//! JSON bodies for protocol v1 (`docs/sync-protocol.md`).
//!
//! IDs travel as hyphenated UUID strings, digests as lowercase hex. Unknown
//! fields are ignored when decoding so that additive changes stay compatible.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// `GET /v1/hello` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    /// Protocol version spoken by the server.
    pub protocol: u32,
    /// Oldest version the server accepts.
    pub min_supported: u32,
    /// Stable id of the desktop library.
    pub library_id: Uuid,
    /// Name shown on the phone.
    pub server_name: String,
}

/// Contents of the pairing QR code (base64url JSON).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingQr {
    /// Payload version, 1.
    pub v: u32,
    /// Desktop library id.
    pub lib: Uuid,
    /// Desktop display name.
    pub name: String,
    /// `ip:port` candidates.
    pub hosts: Vec<String>,
    /// SHA-256 of the server certificate DER, lowercase hex.
    pub fp: String,
    /// One-time pairing token (128-bit, base32).
    pub token: String,
    /// Expiry, seconds since the Unix epoch.
    pub exp: i64,
}

/// Prefix of the text inside the pairing QR code (format version 1).
pub const PAIRING_QR_PREFIX: &str = "mytunes-pair:1:";

impl PairingQr {
    /// The text to encode in the QR code: `mytunes-pair:1:` then base64url JSON.
    pub fn to_qr_text(&self) -> String {
        let json = serde_json::to_vec(self).unwrap_or_default();
        format!(
            "{PAIRING_QR_PREFIX}{}",
            data_encoding::BASE64URL_NOPAD.encode(&json)
        )
    }

    /// Parses QR text produced by [`PairingQr::to_qr_text`]. Returns `None`
    /// for anything else, including other apps' QR codes.
    pub fn from_qr_text(text: &str) -> Option<Self> {
        let encoded = text.trim().strip_prefix(PAIRING_QR_PREFIX)?;
        let json = data_encoding::BASE64URL_NOPAD
            .decode(encoded.as_bytes())
            .ok()?;
        let parsed: Self = serde_json::from_slice(&json).ok()?;
        (parsed.v == 1 && parsed.fp.len() == 64).then_some(parsed)
    }
}

/// `POST /v1/pair` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairRequest {
    /// The token from the QR code.
    pub token: String,
    /// New id the phone chose for itself.
    pub device_id: Uuid,
    /// Phone name, as set by the owner.
    pub device_name: String,
    /// Hardware model, for display.
    pub model: Option<String>,
    /// `ios` or `android`.
    pub platform: String,
}

/// `POST /v1/pair` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairResponse {
    /// Desktop library id.
    pub library_id: Uuid,
    /// Desktop display name.
    pub server_name: String,
    /// The desktop's existing device ID on re-pair, or the new requested ID.
    /// Older servers leave this out and use the request's device ID.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_id: Option<Uuid>,
}

/// Desktop instructions returned to a foreground paired phone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceStatus {
    /// A one-shot sync request. Its ID is unchanged until the phone starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_sync: Option<Uuid>,
}

/// Associates a media request with the sync that scheduled it.
pub const SYNC_SESSION_HEADER: &str = "x-mytunes-sync-session";

/// `POST /v1/sync/begin` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BeginRequest {
    /// The paired phone.
    pub device_id: Uuid,
    /// Device database schema version.
    pub schema_v: u32,
    /// Total storage of the phone.
    pub capacity_bytes: u64,
    /// Free storage of the phone.
    pub free_bytes: u64,
    /// Bytes of synced audio in the visible device library, if reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio_bytes: Option<u64>,
    /// Bytes the owner wants left free.
    pub reserve_bytes: u64,
    /// Tracks on the phone (must match the have-list length).
    pub track_count: u64,
    /// The last plan the phone fully committed, if any.
    pub last_plan_id: Option<Uuid>,
}

/// `POST /v1/sync/begin` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BeginResponse {
    /// Session id (128-bit, lowercase hex).
    pub session: String,
    /// Seconds of inactivity before the session expires.
    pub expires_in: u32,
}

/// One phone event on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireEvent {
    /// Event id.
    pub event_id: Uuid,
    /// Milliseconds since the Unix epoch.
    pub ts: i64,
    /// `play`, `skip`, `rating` or `otg`.
    pub kind: String,
    /// Kind-specific fields.
    pub payload: EventPayload,
}

/// Kind-specific event fields. All are optional so one shape fits every kind.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventPayload {
    /// The track (play, skip, rating).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub track: Option<Uuid>,
    /// New rating (rating).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rating: Option<u8>,
    /// On-The-Go list id (otg).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub otg_id: Option<Uuid>,
    /// On-The-Go tracks in order (otg).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracks: Option<Vec<Uuid>>,
}

/// `POST /v1/sync/{session}/events` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventsRequest {
    /// Up to 5,000 events.
    pub events: Vec<WireEvent>,
}

/// `POST /v1/sync/{session}/events` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventsResponse {
    /// Events the phone may mark acknowledged.
    pub acked: Vec<Uuid>,
}

/// A file in a plan batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireFile {
    /// Track id.
    pub track: Uuid,
    /// File revision to request.
    pub rev: u32,
    /// Size in bytes.
    pub size: u64,
    /// blake3 of the file, lowercase hex.
    pub hash: String,
    /// Destination inside the phone's library directory.
    pub rel_path: String,
}

/// A plan batch on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireBatch {
    /// Batch index.
    pub batch: u32,
    /// Opaque album key.
    pub key: String,
    /// Total bytes.
    pub bytes: u64,
    /// Artwork ids the batch needs.
    pub artwork: Vec<String>,
    /// Files in order.
    pub files: Vec<WireFile>,
}

/// A skipped track on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireSkipped {
    /// Track id.
    pub track: Uuid,
    /// `incomplete`, `unplayable` or `over_budget`.
    pub reason: String,
}

/// `GET /v1/sync/{session}/plan` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlanResponse {
    /// Plan id, echoed in progress and commit.
    pub plan_id: Uuid,
    /// Total bytes the batches add.
    pub bytes_to_add: u64,
    /// Bytes the plan was allowed to fill.
    pub budget_bytes: u64,
    /// Tracks to delete.
    pub remove: Vec<Uuid>,
    /// Number of metadata pages to fetch.
    pub metadata_pages: u32,
    /// Supports fetching missing thumbnails for tracks already present.
    #[serde(default)]
    pub artwork_by_id: bool,
    /// Additions in order.
    pub batches: Vec<WireBatch>,
    /// Selected tracks left out.
    pub skipped: Vec<WireSkipped>,
}

/// A desktop playlist or folder included in a sync plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WirePlaylist {
    /// Stable playlist id in the desktop library.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Playlist kind, including folders.
    pub kind: String,
    /// Desktop folder id, if this playlist has a parent.
    pub parent_id: Option<String>,
    /// Library display order.
    pub sort_order: i64,
    /// Tracks in playlist order, including repeats.
    pub tracks: Vec<Uuid>,
}

/// `POST /v1/sync/{session}/progress` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgressRequest {
    /// The plan being executed.
    pub plan_id: Uuid,
    /// Batches published on the phone since the last report.
    pub batches: Vec<u32>,
}

/// `POST /v1/sync/{session}/commit` request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitRequest {
    /// The plan that finished.
    pub plan_id: Uuid,
}

impl From<crate::plan::SkipReason> for &'static str {
    fn from(reason: crate::plan::SkipReason) -> Self {
        match reason {
            crate::plan::SkipReason::Incomplete => "incomplete",
            crate::plan::SkipReason::Unplayable => "unplayable",
            crate::plan::SkipReason::OverBudget => "over_budget",
            crate::plan::SkipReason::Duplicate => "duplicate",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairing_qr_text_round_trips_and_rejects_other_codes() {
        let qr = PairingQr {
            v: 1,
            lib: Uuid::nil(),
            name: "Sanjee's PC".into(),
            hosts: vec!["192.168.50.10:47123".into()],
            fp: "ab".repeat(32),
            token: "TOKEN".into(),
            exp: 1,
        };
        let text = qr.to_qr_text();
        assert!(text.starts_with(PAIRING_QR_PREFIX));
        assert_eq!(PairingQr::from_qr_text(&text), Some(qr));
        assert_eq!(PairingQr::from_qr_text("one two three four five six"), None);
        assert_eq!(PairingQr::from_qr_text("https://example.com"), None);
        assert_eq!(PairingQr::from_qr_text("mytunes-pair:1:%%%"), None);
    }

    #[test]
    fn unknown_fields_are_ignored_and_options_omitted() {
        let json = r#"{"event_id":"0190f5e0-0000-7000-8000-000000000001","ts":5,"kind":"play",
                       "payload":{"track":"0190f5e0-0000-7000-8000-000000000002"},"future":true}"#;
        let event: WireEvent = serde_json::from_str(json).expect("decode");
        assert_eq!(event.kind, "play");
        let back = serde_json::to_string(&event.payload).expect("encode");
        assert_eq!(back, r#"{"track":"0190f5e0-0000-7000-8000-000000000002"}"#);
    }
}
