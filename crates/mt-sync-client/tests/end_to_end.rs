//! E8.S2 AC4: an in-process server and the real client pair, sync and commit
//! against a desktop library on disk.

use std::path::PathBuf;
use std::time::Duration;

use mt_sync_client::identity::{ClientIdentity, parse_fingerprint};
use mt_sync_client::{SyncClient, SyncError, part_path, run_plan};
use mt_sync_proto::have::HaveEntry;
use mt_sync_proto::wire::{BeginRequest, EventPayload, PairRequest, WireEvent};
use mt_sync_server::{ServerConfig, SyncServer};
use reqwest::StatusCode;
use uuid::Uuid;

struct Fixture {
    _dir: tempfile::TempDir,
    db: PathBuf,
    identity_dir: PathBuf,
    phone_root: PathBuf,
    tracks: Vec<(Uuid, Vec<u8>)>,
}

/// Three tracks over two albums (one with artwork), each a real file on disk.
fn library() -> Fixture {
    let dir = tempfile::tempdir().expect("create a temporary directory");
    let db_path = dir.path().join("library.sqlite");
    let media = dir.path().join("media");
    std::fs::create_dir_all(&media).expect("create the media folder");
    let db = mt_db::open_desktop(&db_path).expect("open the desktop library");
    let art_id = "ab".repeat(32);
    db.execute(
        "INSERT INTO artwork (id, thumb_300, thumb_600) VALUES (?1, X'FFD8AA', X'FFD8BBCC')",
        [&art_id],
    )
    .expect("seed the desktop library");
    let mut tracks = Vec::new();
    for (n, (album, artist, track_no)) in [
        ("Blue", "Miles", 1),
        ("Blue", "Miles", 2),
        ("Red", "Ann", 1),
    ]
    .into_iter()
    .enumerate()
    {
        let id = Uuid::now_v7();
        // Distinct contents, ~300 KB so ranges and streaming are exercised.
        let content: Vec<u8> = (0..300_000u32)
            .map(|i| (i as u8) ^ (n as u8 * 37))
            .collect();
        let path = media.join(format!("{n}.mp3"));
        std::fs::write(&path, &content).expect("write a media file");
        db.execute(
            "INSERT INTO tracks (id, file_path, file_rev, file_hash, size_bytes, title, artist, album_artist,
                                 album, track_no, disc_no, codec, artwork_id)
             VALUES (?1, ?2, 1, ?3, ?4, ?5, ?6, ?6, ?7, ?8, 1, 'mp3', ?9)",
            rusqlite::params![
                id.to_string(),
                path.to_string_lossy(),
                blake3::hash(&content).as_bytes().to_vec(),
                content.len() as i64,
                format!("Song {n}"),
                artist,
                album,
                track_no,
                (album == "Blue").then_some(art_id.clone()),
            ],
        )
        .expect("seed the desktop library");
        tracks.push((id, content));
    }
    drop(db);
    Fixture {
        db: db_path,
        identity_dir: dir.path().join("identity"),
        phone_root: dir.path().join("phone"),
        _dir: dir,
        tracks,
    }
}

async fn start(fixture: &Fixture) -> SyncServer {
    let mut config = ServerConfig::new(
        fixture.db.clone(),
        fixture.identity_dir.clone(),
        "Test PC".into(),
    );
    config.bind = "127.0.0.1:0".parse().expect("loopback address");
    config.advertise = false;
    SyncServer::start(config)
        .await
        .expect("start the sync server")
}

fn begin_request(device: Uuid, count: u64) -> BeginRequest {
    BeginRequest {
        device_id: device,
        schema_v: 1,
        capacity_bytes: 10_000_000,
        free_bytes: 5_000_000,
        reserve_bytes: 0,
        track_count: count,
        last_plan_id: None,
    }
}

fn status_of(error: SyncError) -> StatusCode {
    match error {
        SyncError::Status { status, .. } => status,
        other => panic!("expected an HTTP status, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn pair_sync_commit_then_nothing_to_do() {
    let fixture = library();
    let server = start(&fixture).await;
    let host = server.local_addr().to_string();
    let qr = server.begin_pairing(vec![host.clone()], Duration::from_secs(300));
    let pin = parse_fingerprint(&qr.fp).unwrap();
    let mut paired = server.paired_devices();
    for host in server.lan_hosts() {
        let addr: std::net::SocketAddr = host.parse().unwrap();
        assert!(!addr.ip().is_loopback() && addr.port() == server.local_addr().port());
    }

    // Pair.
    let phone = ClientIdentity::generate("Test iPhone").unwrap();
    let client = SyncClient::new(&host, pin, &phone).unwrap();
    assert_eq!(
        client.hello().await.unwrap().library_id,
        server.library_id()
    );
    assert_eq!(
        client.negotiated_version().await.unwrap(),
        reqwest::Version::HTTP_2
    );
    let device = Uuid::new_v4();
    let pair = PairRequest {
        token: qr.token.clone(),
        device_id: device,
        device_name: "Test iPhone".into(),
        model: Some("iPhone14,2".into()),
        platform: "ios".into(),
    };
    client.pair(&pair).await.unwrap();
    let announced = tokio::time::timeout(Duration::from_secs(5), paired.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (announced.id, announced.name.as_str()),
        (device, "Test iPhone")
    );
    // Tokens are single use.
    assert_eq!(
        status_of(client.pair(&pair).await.unwrap_err()),
        StatusCode::UNAUTHORIZED
    );

    // Sync from empty.
    let session = client
        .begin(&begin_request(device, 0))
        .await
        .unwrap()
        .session;
    client.put_have(&session, &[]).await.unwrap();
    let (played, _) = &fixture.tracks[0];
    let events = vec![
        WireEvent {
            event_id: Uuid::new_v4(),
            ts: 1_000,
            kind: "play".into(),
            payload: EventPayload {
                track: Some(*played),
                ..EventPayload::default()
            },
        },
        WireEvent {
            event_id: Uuid::new_v4(),
            ts: 2_000,
            kind: "rating".into(),
            payload: EventPayload {
                track: Some(*played),
                rating: Some(80),
                ..EventPayload::default()
            },
        },
    ];
    let acked = client.send_events(&session, &events).await.unwrap();
    assert_eq!(acked.len(), 2);
    // Replaying the same events is acknowledged but changes nothing.
    client.send_events(&session, &events).await.unwrap();

    let plan = client.plan(&session).await.unwrap();
    assert!(plan.remove.is_empty());
    assert_eq!(plan.batches.len(), 2, "one batch per album");
    assert_eq!(plan.metadata_pages, 1);
    let rows = client.metadata_page(&session, 0).await.unwrap();
    assert_eq!(rows.len(), 3);
    assert!(
        rows.iter()
            .all(|r| r["rel_path"].as_str().unwrap().starts_with("music/"))
    );
    let blue = plan.batches.iter().find(|b| !b.artwork.is_empty()).unwrap();
    let art = client.artwork(&session, blue.batch).await.unwrap();
    assert_eq!(
        art.iter().map(|(_, class, _)| *class).collect::<Vec<_>>(),
        vec![3, 6]
    );

    let mut published = Vec::new();
    let report = run_plan(&client, &session, &plan, &fixture.phone_root, 4, |batch| {
        published.push(batch.batch);
        Ok(())
    })
    .await
    .unwrap();
    published.sort_unstable();
    assert_eq!(published, vec![0, 1]);
    assert_eq!(report.bytes, 900_000);
    for file in plan.batches.iter().flat_map(|b| &b.files) {
        let bytes = std::fs::read(fixture.phone_root.join(&file.rel_path)).unwrap();
        assert_eq!(blake3::hash(&bytes).to_hex().as_str(), file.hash);
    }
    client.commit(&session, plan.plan_id).await.unwrap();

    // The desktop recorded the phone, its tracks, the play and the rating.
    let db = mt_db::open_desktop(&fixture.db).unwrap();
    let (synced, last_sync): (i64, Option<i64>) = db
        .query_row(
            "SELECT (SELECT count(*) FROM device_tracks WHERE device_id = ?1), last_sync_at FROM devices WHERE id = ?1",
            [device.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(synced, 3);
    assert!(last_sync.is_some());
    let (plays, rating): (i64, i64) = db
        .query_row(
            "SELECT play_count, rating FROM tracks WHERE id = ?1",
            [played.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((plays, rating), (1, 80));

    // Second sync: the phone has everything, so the plan is empty.
    let have: Vec<HaveEntry> = fixture
        .tracks
        .iter()
        .map(|(id, _)| HaveEntry {
            track: *id.as_bytes(),
            file_rev: 1,
        })
        .collect();
    let session = client
        .begin(&begin_request(device, 3))
        .await
        .unwrap()
        .session;
    client.put_have(&session, &have).await.unwrap();
    let again = client.plan(&session).await.unwrap();
    assert!(again.batches.is_empty() && again.remove.is_empty());
    assert_eq!(client.metadata_page(&session, 0).await.unwrap().len(), 3);
    client.commit(&session, again.plan_id).await.unwrap();

    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn strangers_wrong_pins_and_resumed_downloads() {
    let fixture = library();
    let server = start(&fixture).await;
    let host = server.local_addr().to_string();
    let qr = server.begin_pairing(vec![host.clone()], Duration::from_secs(300));
    let pin = parse_fingerprint(&qr.fp).unwrap();

    // An unpaired phone can say hello but nothing else.
    let stranger =
        SyncClient::new(&host, pin, &ClientIdentity::generate("Stranger").unwrap()).unwrap();
    stranger.hello().await.unwrap();
    let status = status_of(
        stranger
            .begin(&begin_request(Uuid::new_v4(), 0))
            .await
            .unwrap_err(),
    );
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // A client pinned to another certificate never completes the handshake.
    let wrong = SyncClient::new(
        &host,
        [7; 32],
        &ClientIdentity::generate("Wrong pin").unwrap(),
    )
    .unwrap();
    assert!(matches!(wrong.hello().await, Err(SyncError::Http(_))));

    // A paired phone resumes a half-downloaded file.
    let phone = ClientIdentity::generate("Phone").unwrap();
    let client = SyncClient::new(&host, pin, &phone).unwrap();
    let device = Uuid::new_v4();
    client
        .pair(&PairRequest {
            token: qr.token,
            device_id: device,
            device_name: "Phone".into(),
            model: None,
            platform: "android".into(),
        })
        .await
        .unwrap();
    let session = client
        .begin(&begin_request(device, 0))
        .await
        .unwrap()
        .session;
    client.put_have(&session, &[]).await.unwrap();
    let plan = client.plan(&session).await.unwrap();
    let file = plan.batches[0].files[0].clone();
    let (_, content) = fixture
        .tracks
        .iter()
        .find(|(id, _)| *id == file.track)
        .unwrap();
    let destination = fixture.phone_root.join(&file.rel_path);
    std::fs::create_dir_all(destination.parent().unwrap()).unwrap();
    std::fs::write(part_path(&destination), &content[..123_456]).unwrap();
    let path = client.download(&fixture.phone_root, &file).await.unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), *content);
    assert!(!part_path(&destination).exists());

    // A corrupted partial file is detected and discarded.
    let other = plan.batches[1].files[0].clone();
    let other_destination = fixture.phone_root.join(&other.rel_path);
    std::fs::create_dir_all(other_destination.parent().unwrap()).unwrap();
    std::fs::write(part_path(&other_destination), vec![0u8; 1_000]).unwrap();
    assert!(matches!(
        client.download(&fixture.phone_root, &other).await,
        Err(SyncError::Digest(_))
    ));
    assert!(!part_path(&other_destination).exists());
    client.download(&fixture.phone_root, &other).await.unwrap();

    server.stop().await;
}
