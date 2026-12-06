//! E8.S2 AC4: an in-process server and the real client pair, sync and commit
//! against a desktop library on disk.

use std::path::PathBuf;
use std::time::Duration;

use mt_sync_client::identity::{ClientIdentity, parse_fingerprint};
use mt_sync_client::{SyncClient, SyncError, part_path, run_plan};
use mt_sync_proto::have::HaveEntry;
use mt_sync_proto::wire::{
    BeginRequest, EventPayload, PairRequest, SYNC_SESSION_HEADER, WireEvent,
};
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
        audio_bytes: Some(1_000_000),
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
async fn only_current_qr_tokens_can_pair_and_attempts_are_limited() {
    let fixture = library();
    let server = start(&fixture).await;
    let host = server.local_addr().to_string();
    let issue = |ttl| server.begin_pairing(vec![host.clone()], ttl);
    let expired = issue(Duration::ZERO);
    let pin = parse_fingerprint(&expired.fp).unwrap();
    let phone = ClientIdentity::generate("Test iPhone").unwrap();
    let client = SyncClient::new(&host, pin, &phone).unwrap();
    let mut request = PairRequest {
        token: expired.token,
        device_id: Uuid::new_v4(),
        device_name: "Test iPhone".into(),
        model: None,
        platform: "ios".into(),
    };
    assert_eq!(
        status_of(client.pair(&request).await.unwrap_err()),
        StatusCode::UNAUTHORIZED
    );

    let ttl = Duration::from_secs(300);
    request.token = issue(ttl).token;
    server.cancel_pairing().await;
    assert_eq!(
        status_of(client.pair(&request).await.unwrap_err()),
        StatusCode::UNAUTHORIZED
    );
    request.token = issue(ttl).token;
    let fresh = issue(ttl);
    assert_eq!(
        status_of(client.pair(&request).await.unwrap_err()),
        StatusCode::UNAUTHORIZED
    );
    request.token = "one two three four five six".into();
    for _ in 0..2 {
        assert_eq!(
            status_of(client.pair(&request).await.unwrap_err()),
            StatusCode::UNAUTHORIZED
        );
    }
    request.token = fresh.token;
    assert_eq!(
        status_of(client.pair(&request).await.unwrap_err()),
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        status_of(
            client
                .begin(&begin_request(request.device_id, 0))
                .await
                .unwrap_err()
        ),
        StatusCode::UNAUTHORIZED
    );
    server.stop().await;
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
    let db = mt_db::open_desktop(&fixture.db).unwrap();
    let storage = || {
        db.query_row(
            "SELECT capacity_bytes, free_bytes, audio_bytes, last_sync_at FROM devices WHERE id = ?1",
            [device.to_string()],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get::<_, i64>(2)?, row.get::<_, Option<i64>>(3)?)),
        )
        .unwrap()
    };
    assert_eq!(storage(), (10_000_000, 5_000_000, 1_000_000, None));
    assert_eq!(
        status_of(
            client
                .begin(&BeginRequest {
                    free_bytes: 10_000_001,
                    ..begin_request(device, 0)
                })
                .await
                .unwrap_err()
        ),
        StatusCode::BAD_REQUEST
    );
    assert_eq!(storage(), (10_000_000, 5_000_000, 1_000_000, None));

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

    // A fresh QR can repair the saved endpoint without adding a duplicate
    // device or discarding its past sync history.
    let replacement = server.begin_pairing(vec![host], Duration::from_secs(300));
    let response = client
        .pair(&PairRequest {
            token: replacement.token,
            device_id: Uuid::new_v4(),
            ..pair
        })
        .await
        .unwrap();
    assert_eq!(response.device_id, Some(device));
    let (devices, tracks): (i64, i64) = db
        .query_row(
            "SELECT (SELECT count(*) FROM devices), (SELECT count(*) FROM device_tracks)",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((devices, tracks), (1, 3));

    // Forgetting the phone invalidates even an already connected TLS client.
    db.execute("DELETE FROM devices WHERE id = ?1", [device.to_string()])
        .unwrap();
    assert_eq!(
        status_of(client.begin(&begin_request(device, 3)).await.unwrap_err()),
        StatusCode::UNAUTHORIZED
    );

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
    let legacy = destination.with_file_name(format!(
        "{}.part",
        destination.file_name().unwrap().to_string_lossy(),
    ));
    std::fs::write(&legacy, &content[..123_456]).unwrap();
    let (path, downloaded) = client
        .download_counted(&fixture.phone_root, &file)
        .await
        .unwrap();
    assert_eq!(downloaded, file.size - 123_456);
    assert!(!legacy.exists());
    assert_eq!(std::fs::read(&path).unwrap(), *content);
    assert!(!part_path(&destination).exists());

    // A corrupted partial file is detected and discarded.
    let other = plan.batches[1].files[0].clone();
    let other_destination = fixture.phone_root.join(&other.rel_path);
    std::fs::create_dir_all(other_destination.parent().unwrap()).unwrap();
    let part = part_path(&other_destination);
    std::fs::create_dir_all(part.parent().unwrap()).unwrap();
    std::fs::write(part, vec![0u8; 1_000]).unwrap();
    assert!(matches!(
        client.download(&fixture.phone_root, &other).await,
        Err(SyncError::Digest(_))
    ));
    assert!(!part_path(&other_destination).exists());
    client.download(&fixture.phone_root, &other).await.unwrap();

    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn disconnect_aborts_an_active_file_and_session_but_keeps_the_pairing() {
    let fixture = library();
    let server = start(&fixture).await;
    let host = server.local_addr().to_string();
    let device = Uuid::new_v4();
    let qr = server.begin_pairing(vec![host.clone()], Duration::from_secs(300));
    let pin = parse_fingerprint(&qr.fp).unwrap();
    let phone = ClientIdentity::generate("Travel iPhone").unwrap();
    let client = SyncClient::new(&host, pin, &phone).unwrap();
    assert_eq!(
        status_of(client.ping_device().await.unwrap_err()),
        StatusCode::UNAUTHORIZED
    );
    assert!(server.online_devices().is_empty());

    client
        .pair(&PairRequest {
            token: qr.token,
            device_id: device,
            device_name: "Travel iPhone".into(),
            model: None,
            platform: "ios".into(),
        })
        .await
        .unwrap();
    client.ping_device().await.unwrap();
    assert_eq!(server.online_devices(), vec![device]);

    let session = client
        .begin(&begin_request(device, 0))
        .await
        .unwrap()
        .session;
    client.put_have(&session, &[]).await.unwrap();
    let plan = client.plan(&session).await.unwrap();

    // A sparse fixture bigger than the receive window stays in flight while
    // the test holds the response. No large file is written to disk.
    let track = fixture.tracks[0].0;
    let db = mt_db::open_desktop(&fixture.db).unwrap();
    let path: String = db
        .query_row(
            "SELECT file_path FROM tracks WHERE id = ?1",
            [track.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap()
        .set_len(128 << 20)
        .unwrap();
    db.execute(
        "UPDATE tracks SET size_bytes = ?1 WHERE id = ?2",
        rusqlite::params![128_i64 << 20, track.to_string()],
    )
    .unwrap();

    let http = reqwest::Client::builder()
        .tls_backend_preconfigured(mt_sync_client::tls::client_config(pin, &phone).unwrap())
        .no_proxy()
        .http2_initial_stream_window_size(64 * 1024)
        .build()
        .unwrap();
    let url = format!("https://{host}/v1/files/{track}/1");
    let mut file = http
        .get(&url)
        .header(SYNC_SESSION_HEADER, &session)
        .send()
        .await
        .unwrap();
    assert_eq!(file.status(), StatusCode::OK);
    assert!(file.chunk().await.unwrap().is_some());
    server.disconnect_device(device).await;
    assert_eq!(
        server.progress().borrow().as_ref().unwrap().stage,
        mt_sync_server::progress::SyncStage::Disconnected
    );
    let interrupted = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match file.chunk().await {
                Err(_) => break true,
                Ok(None) => break false,
                Ok(Some(_)) => continue,
            }
        }
    })
    .await
    .unwrap();
    assert!(interrupted, "Disconnect must interrupt the response body");
    assert!(server.online_devices().is_empty());
    assert_eq!(
        status_of(client.commit(&session, plan.plan_id).await.unwrap_err()),
        StatusCode::GONE
    );
    assert_eq!(
        status_of(client.put_have(&session, &[]).await.unwrap_err()),
        StatusCode::GONE
    );
    assert_eq!(
        http.get(&url).send().await.unwrap().status(),
        StatusCode::GONE
    );

    // A heartbeat doesn't undo an explicit disconnect. Starting a new sync does.
    client.ping_device().await.unwrap();
    assert!(server.online_devices().is_empty());
    let fresh = client
        .begin(&begin_request(device, 0))
        .await
        .unwrap()
        .session;
    assert_ne!(session, fresh);
    assert_eq!(server.online_devices(), vec![device]);
    assert_eq!(
        http.get(&url)
            .header(SYNC_SESSION_HEADER, &session)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::GONE
    );
    client.put_have(&fresh, &[]).await.unwrap();
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn music_choices_and_preview_agree_with_the_plan_and_desktop_start() {
    use mt_sync_server::music::{MusicMode, MusicSettings, QueueSync};

    let fixture = library();
    let source = mt_db::open_desktop(&fixture.db).expect("desktop library");
    let [first, second, third] = [
        fixture.tracks[0].0,
        fixture.tracks[1].0,
        fixture.tracks[2].0,
    ];
    source
        .execute(
            "INSERT INTO playlists(id,name,kind) VALUES ('p','Favorites','manual')",
            [],
        )
        .expect("create Favorites");
    source
        .execute(
            "INSERT INTO playlist_items(playlist_id, position, track_id) VALUES ('p',0,?1)",
            [first.to_string()],
        )
        .expect("add a favorite");
    source
        .execute(
            "UPDATE tracks SET genre = 'Jazz' WHERE id = ?1",
            [first.to_string()],
        )
        .expect("first genre");
    source
        .execute(
            "UPDATE tracks SET genre = 'Soul', checked = 0 WHERE id = ?1",
            [second.to_string()],
        )
        .expect("uncheck second");
    let store = mt_sync_server::store::DesktopStore::open(&fixture.db).expect("sync store");
    let server = start(&fixture).await;
    let host = server.local_addr().to_string();
    let qr = server.begin_pairing(vec![host.clone()], Duration::from_secs(300));
    let phone = ClientIdentity::generate("Test iPhone").expect("phone identity");
    let client = SyncClient::new(
        &host,
        parse_fingerprint(&qr.fp).expect("server pin"),
        &phone,
    )
    .expect("sync client");
    let device = Uuid::new_v4();
    client
        .pair(&PairRequest {
            token: qr.token,
            device_id: device,
            device_name: "Test iPhone".into(),
            model: None,
            platform: "ios".into(),
        })
        .await
        .expect("pair");

    assert_eq!(
        server.queue_sync(device).await.expect("offline"),
        QueueSync::Offline
    );
    assert!(
        client
            .poll_device(false)
            .await
            .expect("presence only")
            .start_sync
            .is_none()
    );
    let automatic = client
        .poll_device(true)
        .await
        .expect("auto on first contact")
        .start_sync
        .expect("auto sync request");
    assert_eq!(
        client
            .poll_device(true)
            .await
            .expect("wait for begin")
            .start_sync,
        Some(automatic)
    );
    let initial = client
        .begin(&begin_request(device, 0))
        .await
        .expect("automatic begin")
        .session;
    assert_eq!(
        server.queue_sync(device).await.expect("while active"),
        QueueSync::Busy
    );
    client
        .end_session(&initial)
        .await
        .expect("cancel initial sync");
    assert!(
        client
            .poll_device(true)
            .await
            .expect("already offered")
            .start_sync
            .is_none()
    );

    let detail = store.device_music(device).expect("Music tab");
    let red = detail
        .choices
        .albums
        .iter()
        .find(|item| item.label.starts_with("Red"))
        .expect("Red album")
        .id
        .clone();
    assert!(
        detail
            .choices
            .playlists
            .iter()
            .any(|item| item.id == "p" && item.label == "Favorites")
    );
    assert!(detail.choices.artists.iter().any(|item| item.id == "Miles"));
    assert!(detail.choices.genres.iter().any(|item| item.id == "Soul"));

    // The first track is reached both by a playlist and artist, but counted
    // once. The unchecked track matches by artist and genre and is excluded.
    let mut settings = MusicSettings {
        mode: MusicMode::Selected,
        playlists: vec!["p".into()],
        albums: vec![red],
        artists: vec!["Miles".into()],
        genres: vec!["Soul".into()],
        reserve_bytes: Some(4_300_000),
        auto_sync: false,
        ..MusicSettings::default()
    };
    let preview = store
        .save_music(device, settings.clone())
        .expect("save selection")
        .expect("known storage");
    assert_eq!(
        (preview.audio_bytes, preview.tracks, preview.extra_bytes),
        (600_000, 2, 0)
    );
    assert_eq!(
        store.music_settings(device).expect("settings persist"),
        settings
    );
    assert_eq!(
        server.queue_sync(device).await.expect("queue selected"),
        QueueSync::Queued
    );
    assert!(
        client
            .poll_device(false)
            .await
            .expect("manual despite auto opt-out")
            .start_sync
            .is_some()
    );
    let session = client
        .begin(&begin_request(device, 0))
        .await
        .expect("desktop-requested begin")
        .session;
    client.put_have(&session, &[]).await.expect("have");
    let planned = client.plan(&session).await.expect("selected plan");
    assert_eq!(planned.bytes_to_add, preview.audio_bytes);
    assert_eq!(planned.budget_bytes, 700_000);
    let ids: std::collections::HashSet<_> = planned
        .batches
        .iter()
        .flat_map(|b| &b.files)
        .map(|file| file.track)
        .collect();
    assert_eq!(ids, [first, third].into());
    client.end_session(&session).await.expect("release session");

    settings.only_checked = false;
    let over = store
        .save_music(device, settings.clone())
        .expect("include unchecked")
        .expect("known storage");
    assert_eq!(
        (over.audio_bytes, over.tracks, over.extra_bytes),
        (900_000, 3, 200_000)
    );
    assert_eq!(
        server.queue_sync(device).await.expect("over capacity"),
        QueueSync::OverCapacity
    );
    assert!(
        client
            .poll_device(false)
            .await
            .expect("not queued")
            .start_sync
            .is_none()
    );

    // If storage changes between the saved preview and the phone's next
    // report, a desktop-requested run must not quietly copy a subset.
    settings.reserve_bytes = Some(0);
    store.save_music(device, settings).expect("remove reserve");
    assert_eq!(
        server
            .queue_sync(device)
            .await
            .expect("fits previous report"),
        QueueSync::Queued
    );
    let close = BeginRequest {
        free_bytes: 400_000,
        ..begin_request(device, 0)
    };
    let small = client.begin(&close).await.expect("fresh storage").session;
    client.put_have(&small, &[]).await.expect("have");
    assert_eq!(
        status_of(
            client
                .plan(&small)
                .await
                .expect_err("reject partial desktop sync")
        ),
        StatusCode::INSUFFICIENT_STORAGE
    );
    client
        .end_session(&small)
        .await
        .expect("release rejected session");
    assert_eq!(
        server.queue_sync(device).await.expect("new report used"),
        QueueSync::OverCapacity
    );
    server.stop().await;
}
