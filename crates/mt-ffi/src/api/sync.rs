//! Wi-Fi sync for the phone (E9.S3), exported to Dart.
//!
//! Dart keeps the phone's identity in the Keychain or Android Keystore and the
//! paired computer in its settings; these functions do the protocol work. Each
//! long call runs on its own Tokio runtime off the Dart isolate.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use flutter_rust_bridge::frb;
use mt_sync_client::device::{DeviceSession, Storage, SyncProgress, library_root, sync_device};
use mt_sync_client::identity::{ClientIdentity, parse_fingerprint};
use mt_sync_client::{SyncClient, SyncError};
use mt_sync_proto::wire::{PairRequest, PairingQr};
use uuid::Uuid;

use crate::frb_generated::StreamSink;

/// The phone's TLS identity. Store `key_der` in the Keychain or Android Keystore.
pub struct SyncIdentity {
    pub cert_der: Vec<u8>,
    pub key_der: Vec<u8>,
}

/// A computer this phone is paired with. Persist it to sync again later.
#[derive(Clone)]
pub struct PairedComputer {
    pub library_id: String,
    pub server_name: String,
    /// The `ip:port` that answered during pairing (tried first next time).
    pub host: String,
    /// Other `ip:port` candidates from the pairing code.
    pub other_hosts: Vec<String>,
    /// SHA-256 of the computer's certificate, hex.
    pub fingerprint: String,
    /// This phone's id on that computer.
    pub device_id: String,
}

/// What a scanned pairing code says, before pairing.
pub struct PairingCodeInfo {
    pub server_name: String,
    pub hosts: Vec<String>,
    /// Seconds since the Unix epoch.
    pub expires_at: i64,
}

/// Storage figures for a sync, from the platform.
pub struct PhoneStorage {
    pub capacity_bytes: u64,
    pub free_bytes: u64,
    pub reserve_bytes: u64,
}

/// Where a sync is.
pub enum SyncStage {
    /// Talking to the computer before files move.
    Preparing,
    /// The plan is known: `files_total`, `bytes_total` and `removed` are set.
    Planned,
    /// An album was published; the `*_done` counts and `title` are set.
    AlbumReady,
    /// Finished; the computer recorded the sync.
    Complete,
}

/// Sync progress for the sync screen (E9.S4).
pub struct SyncUpdate {
    pub stage: SyncStage,
    pub files_done: u32,
    pub files_total: u32,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub removed: u32,
    /// A track title from the album just published.
    pub title: Option<String>,
    /// What the sync did; set on [`SyncStage::Complete`].
    pub report: Option<SyncReport>,
}

/// What a finished sync did.
pub struct SyncReport {
    pub albums: u32,
    pub added: u32,
    pub removed: u32,
    pub downloaded_bytes: u64,
    pub events_acked: u32,
    pub skipped: u32,
    pub files_deleted: u32,
}

/// Lets Dart cancel a running sync. Finished albums stay on the phone.
#[frb(opaque)]
pub struct SyncCancel(Arc<AtomicBool>);

impl SyncCancel {
    #[frb(sync)]
    pub fn new() -> SyncCancel {
        SyncCancel(Arc::new(AtomicBool::new(false)))
    }

    #[frb(sync)]
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

impl Default for SyncCancel {
    fn default() -> Self {
        Self::new()
    }
}

/// Generates a new identity for this phone (do this once, at first pairing).
pub fn sync_new_identity(device_name: String) -> Result<SyncIdentity> {
    let identity =
        ClientIdentity::generate(&device_name).context("Could not create a sync identity")?;
    Ok(SyncIdentity {
        cert_der: identity.cert_der,
        key_der: identity.key_der,
    })
}

/// Reads a scanned code. `None` if it isn't a MyTunes pairing code.
#[frb(sync)]
pub fn sync_parse_qr(text: String) -> Option<PairingCodeInfo> {
    PairingQr::from_qr_text(&text).map(|qr| PairingCodeInfo {
        server_name: qr.name,
        hosts: qr.hosts,
        expires_at: qr.exp,
    })
}

fn runtime() -> Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .context("Could not start the sync runtime")
}

fn identity_of(identity: &SyncIdentity) -> ClientIdentity {
    ClientIdentity {
        cert_der: identity.cert_der.clone(),
        key_der: identity.key_der.clone(),
    }
}

fn explain(error: SyncError) -> anyhow::Error {
    match error {
        SyncError::Status { status, message } if status == 401 => {
            anyhow!("This phone is no longer paired with that computer. Pair again. ({message})")
        }
        SyncError::Status { status, .. } if status == 426 => {
            anyhow!("Update MyTunes so this phone and the computer use the same sync version.")
        }
        SyncError::Http(_) => anyhow!(
            "Can't reach the computer. Make sure MyTunes is open with Wi-Fi sync on, on the same network."
        ),
        SyncError::Cancelled => anyhow!("Sync cancelled."),
        other => anyhow!(other),
    }
}

/// Pairs with the computer in a scanned code, trying each address in turn.
pub fn sync_pair(
    qr_text: String,
    identity: SyncIdentity,
    device_name: String,
    platform: String,
    model: Option<String>,
) -> Result<PairedComputer> {
    let qr = PairingQr::from_qr_text(&qr_text).context("That isn't a MyTunes pairing code.")?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    if qr.exp < now {
        bail!("This pairing code has expired. Choose New Code on the computer.");
    }
    let pin = parse_fingerprint(&qr.fp).context("The pairing code is damaged.")?;
    let phone = identity_of(&identity);
    let device_id = Uuid::new_v4();
    runtime()?.block_on(async {
        let mut last = anyhow!("The pairing code lists no addresses.");
        for host in &qr.hosts {
            let client = match SyncClient::new(host, pin, &phone) {
                Ok(client) => client,
                Err(error) => {
                    last = explain(error);
                    continue;
                }
            };
            if tokio::time::timeout(Duration::from_secs(4), client.hello())
                .await
                .is_err()
            {
                last = anyhow!("Can't reach {host}. Make sure the phone is on the same network.");
                continue;
            }
            let paired = client
                .pair(&PairRequest {
                    token: qr.token.clone(),
                    device_id,
                    device_name: device_name.clone(),
                    model: model.clone(),
                    platform: platform.clone(),
                })
                .await;
            match paired {
                Ok(response) => {
                    return Ok(PairedComputer {
                        library_id: response.library_id.to_string(),
                        server_name: response.server_name,
                        host: host.clone(),
                        other_hosts: qr.hosts.iter().filter(|h| *h != host).cloned().collect(),
                        fingerprint: qr.fp.clone(),
                        device_id: device_id.to_string(),
                    });
                }
                Err(SyncError::Status { status, .. }) if status == 401 => {
                    bail!("The computer refused this code. Choose New Code and scan again.")
                }
                Err(error) => last = explain(error),
            }
        }
        Err(last)
    })
}

/// Runs one sync with a paired computer into the library at `db_path`,
/// streaming progress. The last update is [`SyncStage::Complete`] with the
/// report; a failure ends the stream with an error instead.
pub fn sync_run(
    db_path: String,
    computer: PairedComputer,
    identity: SyncIdentity,
    storage: PhoneStorage,
    cancel: &SyncCancel,
    sink: StreamSink<SyncUpdate>,
) -> Result<()> {
    let pin = parse_fingerprint(&computer.fingerprint)
        .context("The saved computer is damaged. Pair again.")?;
    let device_id = Uuid::parse_str(&computer.device_id)
        .context("The saved computer is damaged. Pair again.")?;
    let phone = identity_of(&identity);
    let db_path = std::path::PathBuf::from(db_path);
    let root = library_root(&db_path);
    let cancel = cancel.0.clone();
    cancel.store(false, Ordering::Relaxed);
    runtime()?.block_on(async {
        let hosts = std::iter::once(&computer.host).chain(&computer.other_hosts);
        let mut client = None;
        for host in hosts {
            let candidate = SyncClient::new(host, pin, &phone).map_err(explain)?;
            if matches!(
                tokio::time::timeout(Duration::from_secs(4), candidate.hello()).await,
                Ok(Ok(_))
            ) {
                client = Some(candidate);
                break;
            }
        }
        let client = client.ok_or_else(|| {
            anyhow!(
                "Can't find {}. Make sure MyTunes is open with Wi-Fi sync on, on the same network.",
                computer.server_name
            )
        })?;
        let session = DeviceSession {
            device_id,
            storage: Storage {
                capacity_bytes: storage.capacity_bytes,
                free_bytes: storage.free_bytes,
                reserve_bytes: storage.reserve_bytes,
            },
            concurrency: 4,
        };
        let summary = sync_device(&client, &db_path, &root, &session, cancel, |progress| {
            let blank = |stage| SyncUpdate {
                stage,
                files_done: 0,
                files_total: 0,
                bytes_done: 0,
                bytes_total: 0,
                removed: 0,
                title: None,
                report: None,
            };
            let update = match progress {
                SyncProgress::Preparing => blank(SyncStage::Preparing),
                SyncProgress::Planned {
                    files,
                    bytes,
                    removed,
                } => SyncUpdate {
                    files_total: files,
                    bytes_total: bytes,
                    removed,
                    ..blank(SyncStage::Planned)
                },
                SyncProgress::AlbumReady {
                    files_done,
                    files_total,
                    bytes_done,
                    bytes_total,
                    title,
                } => SyncUpdate {
                    files_done,
                    files_total,
                    bytes_done,
                    bytes_total,
                    title,
                    ..blank(SyncStage::AlbumReady)
                },
                // Sent below, with the report, once the sync returns.
                SyncProgress::Complete => return,
            };
            // A closed stream means the screen went away; the sync carries on.
            let _ = sink.add(update);
        })
        .await
        .map_err(explain)?;
        let report = SyncReport {
            albums: summary.batches,
            added: summary.added,
            removed: summary.removed,
            downloaded_bytes: summary.downloaded_bytes,
            events_acked: summary.events_acked,
            skipped: summary.skipped.len() as u32,
            files_deleted: summary.files_deleted,
        };
        let _ = sink.add(SyncUpdate {
            stage: SyncStage::Complete,
            files_done: report.added,
            files_total: report.added,
            bytes_done: report.downloaded_bytes,
            bytes_total: report.downloaded_bytes,
            removed: report.removed,
            title: None,
            report: Some(report),
        });
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server_and_code(
        hosts_first: Option<&str>,
    ) -> (
        tokio::runtime::Runtime,
        mt_sync_server::SyncServer,
        String,
        tempfile::TempDir,
    ) {
        let dir = tempfile::tempdir().expect("create a temporary directory");
        mt_db::open_desktop(dir.path().join("library.sqlite")).expect("create the library");
        let rt = runtime().expect("runtime");
        let server = rt.block_on(async {
            let mut config = mt_sync_server::ServerConfig::new(
                dir.path().join("library.sqlite"),
                dir.path().join("identity"),
                "Test PC".into(),
            );
            config.bind = "127.0.0.1:0".parse().expect("loopback");
            config.advertise = false;
            mt_sync_server::SyncServer::start(config)
                .await
                .expect("start the server")
        });
        let mut hosts: Vec<String> = hosts_first.map(str::to_owned).into_iter().collect();
        hosts.push(server.local_addr().to_string());
        let qr = server
            .begin_pairing(hosts, Duration::from_secs(300))
            .to_qr_text();
        (rt, server, qr, dir)
    }

    #[test]
    fn pairs_through_the_first_reachable_address_and_codes_are_single_use() {
        // A dead address first: pairing falls through to the live one.
        let (rt, server, qr, _dir) = server_and_code(Some("127.0.0.1:9"));
        let info = sync_parse_qr(qr.clone()).expect("a MyTunes code");
        assert_eq!(
            (info.server_name.as_str(), info.hosts.len()),
            ("Test PC", 2)
        );
        assert!(sync_parse_qr("https://example.com".into()).is_none());

        let identity = sync_new_identity("Phone".into()).expect("identity");
        let computer =
            sync_pair(qr.clone(), identity, "Phone".into(), "ios".into(), None).expect("pair");
        assert_eq!(computer.host, server.local_addr().to_string());
        assert_eq!(computer.other_hosts, vec!["127.0.0.1:9".to_owned()]);
        assert_eq!(computer.library_id, server.library_id().to_string());

        let again = sync_new_identity("Other".into()).expect("identity");
        let refused = sync_pair(qr, again, "Other".into(), "ios".into(), None)
            .err()
            .expect("a used code is refused");
        assert!(
            refused.to_string().contains("refused this code"),
            "{refused}"
        );
        assert!(
            sync_pair(
                "not a code".into(),
                sync_new_identity("x".into()).expect("id"),
                "x".into(),
                "ios".into(),
                None
            )
            .is_err()
        );
        rt.block_on(server.stop());
    }
}
