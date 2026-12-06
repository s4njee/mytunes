//! E9.S3 AC3. Kill the real sync client in a separate process, including while
//! SQLite write transactions are open. The parent keeps the TLS server alive.
#![allow(clippy::unwrap_used)]
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, atomic::AtomicBool};
use std::time::Duration;

use mt_db::device::{DeviceEvent, DeviceEventKind, DeviceStore};
use mt_sync_proto::wire::PairRequest;
use mt_sync_server::{ServerConfig, SyncServer};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::SyncClient;
use crate::device::{DeviceSession, Storage, SyncSummary, library_root, sync_device};
use crate::identity::{ClientIdentity, parse_fingerprint};

const CHILD_CASE: &str = "MYTUNES_RECOVERY_CHILD_CASE";
const PCM_BYTES: u32 = 300_000;
const FILE_BYTES: u64 = 44 + PCM_BYTES as u64;

#[derive(Serialize, Deserialize)]
struct PhoneFixture {
    device: Uuid,
    address: String,
    fingerprint: String,
    cert_der: Vec<u8>,
    key_der: Vec<u8>,
    db: PathBuf,
}

impl PhoneFixture {
    async fn sync(&self) -> SyncSummary {
        let identity = ClientIdentity {
            cert_der: self.cert_der.clone(),
            key_der: self.key_der.clone(),
        };
        let client = SyncClient::new(
            &self.address,
            parse_fingerprint(&self.fingerprint).unwrap(),
            &identity,
        )
        .unwrap();
        let session = DeviceSession {
            device_id: self.device,
            storage: Storage {
                capacity_bytes: 100_000_000,
                free_bytes: 50_000_000,
                reserve_bytes: 0,
            },
            concurrency: 1,
        };
        sync_device(
            &client,
            &self.db,
            &library_root(&self.db),
            &session,
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .await
        .unwrap()
    }
}

pub(super) fn checkpoint(point: &str) {
    let Ok(target) = std::env::var("MYTUNES_RECOVERY_POINT") else {
        return;
    };
    if target != point {
        return;
    }
    let path = PathBuf::from(std::env::var_os(CHILD_CASE).unwrap());
    std::fs::write(path.with_extension("reached"), point).unwrap();
    loop {
        std::thread::park();
    }
}

#[tokio::test]
async fn crash_child() {
    let Some(path) = std::env::var_os(CHILD_CASE) else {
        return;
    };
    let fixture: PhoneFixture = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    fixture.sync().await;
    panic!("the child must be killed at its checkpoint");
}

// Clean up after a panic too, so a stalled child never outlives the test.
struct KillChild(Child);

impl Drop for KillChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn add_track(db: &Connection, id: Uuid, file: &Path, byte: u8, rev: i64) {
    let mut bytes = Vec::with_capacity(FILE_BYTES as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(PCM_BYTES + 36).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&[1, 0, 1, 0]); // PCM, one channel.
    bytes.extend_from_slice(&44_100u32.to_le_bytes());
    bytes.extend_from_slice(&88_200u32.to_le_bytes());
    bytes.extend_from_slice(&[2, 0, 16, 0]); // block alignment, bits per sample.
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&PCM_BYTES.to_le_bytes());
    bytes.resize(FILE_BYTES as usize, byte);
    std::fs::write(file, &bytes).unwrap();
    db.execute(
        "INSERT INTO tracks (id, file_path, file_rev, file_hash, size_bytes, title, album, codec)
         VALUES (?1, ?2, ?3, ?4, ?5, ?1, ?1, 'wav')
         ON CONFLICT(id) DO UPDATE SET
         file_rev = excluded.file_rev, file_hash = excluded.file_hash",
        params![
            id.to_string(),
            file.to_string_lossy(),
            rev,
            blake3::hash(&bytes).as_bytes().as_slice(),
            bytes.len() as i64
        ],
    )
    .unwrap();
}

fn state(phone: &PhoneFixture, alpha: Uuid, beta: Uuid) -> (i64, bool) {
    let db = mt_db::open_device(&phone.db).unwrap();
    let root = library_root(&phone.db);
    let mut tracks = db
        .prepare("SELECT id, rel_path, size_bytes, file_rev FROM tracks")
        .unwrap();
    let mut revision = None;
    let mut found_beta = false;
    let mut count = 0;
    let rows = tracks
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
            ))
        })
        .unwrap();
    for row in rows {
        let (id, rel_path, size, rev) = row.unwrap();
        let bytes = std::fs::read(root.join(&rel_path)).unwrap();
        assert_eq!(bytes.len() as i64, size);
        assert_eq!(&bytes[..4], b"RIFF");
        assert!(rel_path.contains(blake3::hash(&bytes).to_hex().as_str()));
        if id == alpha.to_string() {
            revision = Some(rev);
        }
        found_beta |= id == beta.to_string();
        count += 1;
    }
    assert_eq!(count, 1 + usize::from(found_beta));
    (revision.unwrap(), found_beta)
}

fn playlist(phone: &PhoneFixture) -> String {
    mt_db::open_device(&phone.db)
        .unwrap()
        .query_row(
            "SELECT name FROM playlists WHERE id = (
            SELECT local_id FROM sync_playlist_ids WHERE remote_id = 'recovery'
         )",
            [],
            |row| row.get(0),
        )
        .unwrap()
}

#[tokio::test]
async fn ten_process_crashes_preserve_the_library_and_resume_verified_media() {
    for (point, reused, committed) in [
        ("event-remote-ack", false, false),
        ("staging-transaction", false, false),
        ("staged", false, false),
        ("download-partial", false, false),
        ("download-synced", true, false),
        ("download-verified", true, false),
        ("download-renamed", true, false),
        ("library-transaction", true, false),
        ("library-committed", true, true),
        ("desktop-committed", true, true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let desktop_db = dir.path().join("library.sqlite");
        let db = mt_db::open_desktop(&desktop_db).unwrap();
        let alpha = Uuid::new_v4();
        let beta = Uuid::new_v4();
        let alpha_file = dir.path().join("alpha.wav");
        add_track(&db, alpha, &alpha_file, 13, 1);
        add_track(&db, beta, &dir.path().join("beta.wav"), 42, 1);

        db.execute(
            "INSERT INTO playlists (id, name, kind) VALUES ('recovery', 'Old mix', 'manual')",
            [],
        )
        .unwrap();
        db.execute(
            "INSERT INTO playlist_items VALUES ('recovery', 0, ?1)",
            [alpha.to_string()],
        )
        .unwrap();

        let mut config =
            ServerConfig::new(desktop_db, dir.path().join("identity"), "Recovery".into());
        config.bind = "127.0.0.1:0".parse().unwrap();
        config.advertise = false;
        let server = SyncServer::start(config).await.unwrap();
        let address = server.local_addr().to_string();
        let qr = server.begin_pairing(vec![address.clone()], Duration::from_secs(60));
        let identity = ClientIdentity::generate("Recovery phone").unwrap();
        let client =
            SyncClient::new(&address, parse_fingerprint(&qr.fp).unwrap(), &identity).unwrap();
        let device = Uuid::new_v4();
        client
            .pair(&PairRequest {
                token: qr.token,
                device_id: device,
                device_name: "Recovery phone".into(),
                platform: "ios".into(),
                model: None,
            })
            .await
            .unwrap();
        let phone_dir = dir.path().join("phone");
        std::fs::create_dir(&phone_dir).unwrap();
        let phone = PhoneFixture {
            device,
            address,
            fingerprint: qr.fp,
            cert_der: identity.cert_der,
            key_der: identity.key_der,
            db: phone_dir.join("device.sqlite"),
        };
        phone.sync().await;
        assert_eq!(state(&phone, alpha, beta), (1, true), "{point}");
        assert_eq!(playlist(&phone), "Old mix", "{point}");

        // Replace Alpha, deselect Beta, and upload one independent play.
        add_track(&db, alpha, &alpha_file, 91, 2);
        db.execute(
            "UPDATE tracks SET checked = 0 WHERE id = ?1",
            [beta.to_string()],
        )
        .unwrap();
        db.execute(
            "UPDATE playlists SET name = 'New mix' WHERE id = 'recovery'",
            [],
        )
        .unwrap();
        let local = mt_db::open_device(&phone.db).unwrap();
        DeviceStore::new(&local)
            .append_event(&DeviceEvent {
                event_id: Uuid::new_v4(),
                ts: 1_000,
                kind: DeviceEventKind::Play,
                payload: serde_json::json!({ "track": alpha })
                    .as_object()
                    .unwrap()
                    .clone(),
            })
            .unwrap();
        drop(local);

        let run = dir.path().join("child.json");
        std::fs::write(&run, serde_json::to_vec(&phone).unwrap()).unwrap();
        let mut child = KillChild(
            Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "recovery_tests::crash_child", "--nocapture"])
                .env(CHILD_CASE, &run)
                .env("MYTUNES_RECOVERY_POINT", point)
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let reached = run.with_extension("reached");
        tokio::time::timeout(Duration::from_secs(15), async {
            while !reached.exists() {
                assert!(
                    child.0.try_wait().unwrap().is_none(),
                    "child exited before {point}"
                );
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap_or_else(|_| panic!("checkpoint was not reached: {point}"));
        child.0.kill().unwrap();
        assert!(!child.0.wait().unwrap().success());
        assert_eq!(
            state(&phone, alpha, beta),
            if committed { (2, false) } else { (1, true) },
            "{point}",
        );

        assert_eq!(
            playlist(&phone),
            if committed { "New mix" } else { "Old mix" },
            "{point}"
        );
        let recovered = phone.sync().await;
        assert_eq!(state(&phone, alpha, beta), (2, false), "{point}");
        assert_eq!(playlist(&phone), "New mix", "{point}");
        if reused {
            assert_eq!(recovered.downloaded_bytes, 0, "{point}");
        } else if point == "download-partial" {
            assert!(recovered.downloaded_bytes < FILE_BYTES, "{point}");
        } else {
            assert_eq!(recovered.downloaded_bytes, FILE_BYTES, "{point}");
        }
        let plays: Option<i64> = db
            .query_row(
                "SELECT play_count FROM tracks WHERE id = ?1",
                [alpha.to_string()],
                |r| r.get(0),
            )
            .optional()
            .unwrap();
        assert_eq!(
            plays,
            Some(1),
            "replaying the event is idempotent at {point}"
        );
        assert_eq!(
            std::fs::read_dir(phone_dir.join("music")).unwrap().count(),
            1,
            "{point}: orphan cleanup"
        );
        server.stop().await;
    }
}
