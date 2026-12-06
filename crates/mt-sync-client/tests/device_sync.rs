//! E9.S3: the phone's sync engine against a real desktop server and real
//! device database. AC2 (album-batch commits, orphan cleanup) and AC3 (any
//! interruption leaves a playable library; resuming reuses verified files).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use mt_sync_client::device::{
    self, DeviceSession, Storage, SyncProgress, have_list, library_root, stage, sync_device,
};
use mt_sync_client::identity::{ClientIdentity, parse_fingerprint};
use mt_sync_client::{SyncClient, SyncError, part_path};
use mt_sync_proto::wire::{BeginRequest, PairRequest};
use mt_sync_server::progress::SyncStage;
use mt_sync_server::{ServerConfig, SyncServer};
use uuid::Uuid;

struct Desktop {
    _dir: tempfile::TempDir,
    db: PathBuf,
    media: PathBuf,
    identity: PathBuf,
    art: String,
}

/// Adds a track whose file content is derived from `seed`.
fn add_track(
    desktop: &Desktop,
    seed: u8,
    album: &str,
    track_no: i64,
    with_art: bool,
) -> (Uuid, u64) {
    let db = mt_db::open_desktop(&desktop.db).expect("open the desktop library");
    let id = Uuid::now_v7();
    let content: Vec<u8> = (0..150_000u32)
        .map(|i| (i as u8).wrapping_mul(seed | 1) ^ seed)
        .collect();
    let path = desktop.media.join(format!("{id}.mp3"));
    std::fs::write(&path, &content).expect("write a media file");
    db.execute(
        "INSERT INTO tracks (id, file_path, file_rev, file_hash, size_bytes, title, artist, album_artist,
                             album, track_no, disc_no, codec, artwork_id)
         VALUES (?1, ?2, 1, ?3, ?4, ?5, 'Artist', 'Artist', ?6, ?7, 1, 'mp3', ?8)",
        rusqlite::params![
            id.to_string(),
            path.to_string_lossy(),
            blake3::hash(&content).as_bytes().to_vec(),
            content.len() as i64,
            format!("{album} {track_no}"),
            album,
            track_no,
            with_art.then(|| desktop.art.clone()),
        ],
    )
    .expect("seed a track");
    (id, content.len() as u64)
}

fn desktop() -> Desktop {
    let dir = tempfile::tempdir().expect("create a temporary directory");
    let desktop = Desktop {
        db: dir.path().join("library.sqlite"),
        media: dir.path().join("media"),
        identity: dir.path().join("identity"),
        art: "cd".repeat(32),
        _dir: dir,
    };
    std::fs::create_dir_all(&desktop.media).expect("create the media folder");
    let db = mt_db::open_desktop(&desktop.db).expect("open the desktop library");
    db.execute(
        "INSERT INTO artwork (id, thumb_300, thumb_600) VALUES (?1, X'FFD8AA', X'FFD8BBCC')",
        [&desktop.art],
    )
    .expect("seed artwork");
    desktop
}

struct Phone {
    _dir: tempfile::TempDir,
    db: PathBuf,
    client: SyncClient,
    session: DeviceSession,
}

async fn pair(desktop: &Desktop) -> (SyncServer, Phone) {
    let mut config = ServerConfig::new(
        desktop.db.clone(),
        desktop.identity.clone(),
        "Test PC".into(),
    );
    config.bind = "127.0.0.1:0".parse().expect("loopback address");
    config.advertise = false;
    let server = SyncServer::start(config)
        .await
        .expect("start the sync server");
    let host = server.local_addr().to_string();
    let qr = server.begin_pairing(vec![host.clone()], Duration::from_secs(300));
    let identity = ClientIdentity::generate("Phone").expect("generate an identity");
    let client = SyncClient::new(&host, parse_fingerprint(&qr.fp).expect("pin"), &identity)
        .expect("build the client");
    let device_id = Uuid::new_v4();
    client
        .pair(&PairRequest {
            token: qr.token,
            device_id,
            device_name: "Phone".into(),
            model: None,
            platform: "ios".into(),
        })
        .await
        .expect("pair");
    let dir = tempfile::tempdir().expect("create the phone directory");
    let db = dir.path().join("device.sqlite");
    mt_db::open_device(&db).expect("create the device library");
    let phone = Phone {
        db,
        client,
        session: DeviceSession {
            device_id,
            storage: Storage {
                capacity_bytes: 100_000_000,
                free_bytes: 50_000_000,
                reserve_bytes: 0,
            },
            concurrency: 1,
        },
        _dir: dir,
    };
    (server, phone)
}

/// Every visible track's file exists, has its recorded size, and matches the
/// digest in its name; no staged metadata is visible.
fn assert_consistent(db_path: &Path) -> usize {
    let root = library_root(db_path);
    let db = mt_db::open_device(db_path).expect("open the device library");
    let mut statement = db
        .prepare("SELECT rel_path, size_bytes FROM tracks")
        .expect("query tracks");
    let rows: Vec<(String, i64)> = statement
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .expect("read tracks")
        .collect::<Result<_, _>>()
        .expect("read tracks");
    for (rel_path, size) in &rows {
        let bytes =
            std::fs::read(root.join(rel_path)).unwrap_or_else(|_| panic!("{rel_path} is missing"));
        assert_eq!(bytes.len() as i64, *size, "{rel_path} has the wrong size");
        let stem = Path::new(rel_path)
            .file_stem()
            .and_then(|s| s.to_str())
            .expect("file name");
        assert_eq!(
            blake3::hash(&bytes).to_hex().as_str(),
            stem,
            "{rel_path} is corrupt"
        );
    }
    rows.len()
}

fn count(db_path: &Path, sql: &str) -> i64 {
    mt_db::open_device(db_path)
        .expect("open the device library")
        .query_row(sql, [], |r| r.get(0))
        .expect("count")
}

#[tokio::test(flavor = "multi_thread")]
async fn full_sync_publishes_albums_skips_duplicates_and_returns_plays() {
    let desktop = desktop();
    let (a1, a1_size) = add_track(&desktop, 1, "Alpha", 1, true);
    let (_, a2_size) = add_track(&desktop, 2, "Alpha", 2, true);
    let (_, b1_size) = add_track(&desktop, 3, "Beta", 1, false);
    // A byte-identical copy of Alpha 1 in another album goes to the phone once.
    let (dup, _) = add_track(&desktop, 1, "Gamma", 1, false);
    let (server, phone) = pair(&desktop).await;

    let mut seen = Vec::new();
    let summary = sync_device(
        &phone.client,
        &phone.db,
        &library_root(&phone.db),
        &phone.session,
        Arc::new(AtomicBool::new(false)),
        |p| seen.push(p),
    )
    .await
    .expect("sync");
    assert_eq!((summary.batches, summary.added, summary.removed), (2, 3, 0));
    assert_eq!(summary.downloaded_bytes, a1_size + a2_size + b1_size);
    assert_eq!(summary.skipped, vec![(dup, "duplicate".to_owned())]);
    assert!(matches!(seen.first(), Some(SyncProgress::Preparing)));
    assert!(matches!(
        seen.get(1),
        Some(SyncProgress::Planned { files: 3, .. })
    ));
    assert_eq!(
        seen.iter()
            .filter(|p| matches!(p, SyncProgress::AlbumReady { .. }))
            .count(),
        2
    );
    assert!(matches!(seen.last(), Some(SyncProgress::Complete)));

    // The desktop saw the same sync from its side.
    let desktop_view = server
        .progress()
        .borrow()
        .clone()
        .expect("desktop progress");
    assert_eq!(desktop_view.stage, SyncStage::Complete);
    assert_eq!((desktop_view.files_done, desktop_view.files_total), (3, 3));
    assert_eq!(
        (desktop_view.bytes_done, desktop_view.bytes_total),
        (summary.downloaded_bytes, summary.downloaded_bytes)
    );
    assert_eq!(
        (desktop_view.albums_done, desktop_view.albums_total),
        (2, 2)
    );
    assert_eq!(desktop_view.current_title, None);

    assert_eq!(assert_consistent(&phone.db), 3);
    assert_eq!(
        count(&phone.db, "SELECT count(*) FROM sync_staged_tracks"),
        0
    );
    assert_eq!(
        count(
            &phone.db,
            "SELECT count(*) FROM tracks WHERE artwork_id IS NOT NULL"
        ),
        2
    );
    assert_eq!(count(&phone.db, "SELECT count(*) FROM artwork"), 1);

    // The next sync moves no audio but delivers a play and two wheel ratings.
    {
        let db = mt_db::open_device(&phone.db).expect("open the device library");
        db.execute(
            "INSERT INTO events (event_id, ts, kind, payload) VALUES (?1, 5000, 'play', ?2)",
            rusqlite::params![Uuid::new_v4(), format!(r#"{{"track":"{a1}"}}"#)],
        )
        .expect("record a play");
        for (ts, rating) in [(5100, 60), (5101, 80)] {
            db.execute(
                "INSERT INTO events (event_id, ts, kind, payload) VALUES (?1, ?2, 'rating', ?3)",
                rusqlite::params![
                    Uuid::new_v4(),
                    ts,
                    serde_json::json!({"track": a1.to_string(), "rating": rating}).to_string(),
                ],
            )
            .expect("record a rating");
        }
    }
    let again = sync_device(
        &phone.client,
        &phone.db,
        &library_root(&phone.db),
        &phone.session,
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .await
    .expect("second sync");
    assert_eq!(
        (again.batches, again.downloaded_bytes, again.events_acked),
        (0, 0, 3)
    );
    assert_eq!(
        count(&phone.db, "SELECT count(*) FROM events WHERE acked = 0"),
        0
    );
    let (plays, rating): (i64, i64) = mt_db::open_desktop(&desktop.db)
        .expect("open the desktop library")
        .query_row(
            "SELECT play_count, rating FROM tracks WHERE id = ?1",
            [a1.to_string()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .expect("read plays");
    assert_eq!(plays, 1);
    assert_eq!(rating, 80);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn on_the_go_retries_before_ack_and_preserves_later_additions() {
    use mt_db::device::DeviceStore;

    let desktop = desktop();
    let (alpha, _) = add_track(&desktop, 1, "Alpha", 1, false);
    let (beta, _) = add_track(&desktop, 2, "Beta", 1, false);
    let (server, phone) = pair(&desktop).await;
    let library = library_root(&phone.db);
    let run_sync = || {
        sync_device(
            &phone.client,
            &phone.db,
            &library,
            &phone.session,
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
    };
    run_sync().await.expect("populate the phone");
    let db = mt_db::open_device(&phone.db).expect("open the phone library");
    let store = DeviceStore::new(&db);
    let tracks = [beta.to_string(), alpha.to_string(), beta.to_string()];
    assert_eq!(store.append_on_the_go(&tracks).expect("add to draft"), 3);
    let id = store
        .stage_on_the_go()
        .expect("stage the upload")
        .expect("nonempty draft");
    let events = device::pending_events(&db, 100).expect("read the staged event");
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0].payload.tracks.as_deref(),
        Some([beta, alpha, beta].as_slice())
    );

    // The desktop commits the event but the phone doesn't persist the reply.
    let started = phone
        .client
        .begin(&BeginRequest {
            device_id: phone.session.device_id,
            schema_v: device::DEVICE_ROW_FORMAT,
            capacity_bytes: phone.session.storage.capacity_bytes,
            free_bytes: phone.session.storage.free_bytes,
            reserve_bytes: phone.session.storage.reserve_bytes,
            audio_bytes: None,
            track_count: 2,
            last_plan_id: None,
        })
        .await
        .expect("begin the interrupted session");
    assert_eq!(
        phone
            .client
            .send_events(&started.session, &events)
            .await
            .expect("desktop acknowledgement"),
        [id],
    );
    phone
        .client
        .end_session(&started.session)
        .await
        .expect("interrupt the session");
    assert_eq!(
        store.on_the_go_ids().expect("draft before acknowledgement"),
        tracks
    );
    store
        .append_on_the_go(&[alpha.to_string()])
        .expect("add a later track");
    drop(db);

    let retry = run_sync().await.expect("retry the same snapshot");
    assert_eq!(retry.events_acked, 1);
    let db = mt_db::open_device(&phone.db).expect("reopen the phone");
    assert_eq!(
        DeviceStore::new(&db)
            .on_the_go_ids()
            .expect("draft after acknowledgement"),
        [alpha.to_string()]
    );
    let desktop_db = mt_db::open_desktop(&desktop.db).expect("open the desktop");
    let saved: Vec<String> = desktop_db
        .prepare(
            "SELECT i.track_id FROM playlist_items i JOIN playlists p ON p.id = i.playlist_id
                  WHERE p.name = 'On-The-Go 1' ORDER BY i.position",
        )
        .expect("read the playlist")
        .query_map([], |row| row.get(0))
        .expect("read the tracks")
        .collect::<rusqlite::Result<_>>()
        .expect("read track IDs");
    assert_eq!(saved, tracks);
    let count_playlists = || {
        desktop_db
            .query_row(
                "SELECT count(*) FROM playlists WHERE kind = 'otg'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .expect("count the desktop playlists")
    };
    assert_eq!(count_playlists(), 1);
    run_sync().await.expect("upload the later addition");
    assert!(
        DeviceStore::new(&db)
            .on_the_go_ids()
            .expect("final draft")
            .is_empty()
    );
    assert_eq!(count_playlists(), 2);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_keeps_finished_albums_and_the_next_sync_fetches_only_the_rest() {
    let desktop = desktop();
    add_track(&desktop, 1, "Alpha", 1, false);
    add_track(&desktop, 2, "Alpha", 2, false);
    let (_, b1_size) = add_track(&desktop, 3, "Beta", 1, false);
    let (server, phone) = pair(&desktop).await;

    let cancel = Arc::new(AtomicBool::new(false));
    let flag = cancel.clone();
    let result = sync_device(
        &phone.client,
        &phone.db,
        &library_root(&phone.db),
        &phone.session,
        cancel,
        move |p| {
            if matches!(p, SyncProgress::AlbumReady { .. }) {
                flag.store(true, Ordering::Relaxed);
            }
        },
    )
    .await;
    assert!(matches!(result, Err(SyncError::Cancelled)), "{result:?}");
    // Exactly the first album is visible and playable; the rest is only staged.
    assert_eq!(assert_consistent(&phone.db), 2);
    assert_eq!(
        count(&phone.db, "SELECT count(*) FROM sync_staged_tracks"),
        1
    );

    let summary = sync_device(
        &phone.client,
        &phone.db,
        &library_root(&phone.db),
        &phone.session,
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .await
    .expect("resume");
    // A download already in flight when the owner cancelled may have finished and
    // is reused; Alpha's files are never fetched again.
    assert_eq!(summary.batches, 1);
    assert!(
        summary.downloaded_bytes <= b1_size,
        "{}",
        summary.downloaded_bytes
    );
    assert_eq!(assert_consistent(&phone.db), 3);
    assert_eq!(
        count(&phone.db, "SELECT count(*) FROM sync_staged_tracks"),
        0
    );
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn crash_after_staging_and_mid_download_then_removal_cleans_up() {
    let desktop = desktop();
    add_track(&desktop, 1, "Alpha", 1, false);
    let (beta, _) = add_track(&desktop, 3, "Beta", 1, false);
    let (server, phone) = pair(&desktop).await;
    let root = library_root(&phone.db);
    sync_device(
        &phone.client,
        &phone.db,
        &root,
        &phone.session,
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .await
    .expect("first sync");
    assert_eq!(assert_consistent(&phone.db), 2);

    // The owner deselects Beta and adds Delta on the desktop.
    mt_db::open_desktop(&desktop.db)
        .expect("open the desktop library")
        .execute(
            "UPDATE tracks SET checked = 0 WHERE id = ?1",
            [beta.to_string()],
        )
        .expect("uncheck Beta");
    let (_, delta_size) = add_track(&desktop, 9, "Delta", 1, false);

    // Phone runs the session up to staging, starts Delta's download, then dies.
    let mut db = mt_db::open_device(&phone.db).expect("open the device library");
    let begin = phone
        .client
        .begin(&BeginRequest {
            device_id: phone.session.device_id,
            schema_v: device::DEVICE_ROW_FORMAT,
            capacity_bytes: 100_000_000,
            free_bytes: 50_000_000,
            audio_bytes: None,
            reserve_bytes: 0,
            track_count: 2,
            last_plan_id: None,
        })
        .await
        .expect("begin");
    phone
        .client
        .put_have(&begin.session, &have_list(&db).expect("have-list"))
        .await
        .expect("have");
    let plan = phone.client.plan(&begin.session).await.expect("plan");
    let rows = phone
        .client
        .metadata_page(&begin.session, 0)
        .await
        .expect("metadata");
    stage(&mut db, &plan, &rows).expect("stage");
    let delta = plan.batches[0].files[0].clone();
    let destination = root.join(&delta.rel_path);
    std::fs::create_dir_all(destination.parent().expect("parent")).expect("create music dir");
    let full = std::fs::read(
        desktop
            .media
            .read_dir()
            .expect("media")
            .flatten()
            .find(|e| {
                std::fs::read(e.path())
                    .is_ok_and(|b| blake3::hash(&b).to_hex().as_str() == delta.hash)
            })
            .expect("Delta's source")
            .path(),
    )
    .expect("read Delta");
    let part = part_path(&destination);
    assert!(part.starts_with(root.join("tmp/sync")));
    std::fs::create_dir_all(part.parent().unwrap()).unwrap();
    std::fs::write(&part, &full[..40_000]).expect("write a partial download");
    drop(db);

    // Between staging and commit, both previous tracks are still visible.
    assert_eq!(assert_consistent(&phone.db), 2);
    assert_eq!(
        count(&phone.db, "SELECT count(*) FROM sync_staged_tracks"),
        1
    );

    let summary = sync_device(
        &phone.client,
        &phone.db,
        &root,
        &phone.session,
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .await
    .expect("resume");
    assert_eq!(summary.batches, 1);
    assert_eq!(
        summary.downloaded_bytes,
        delta_size - 40_000,
        "the partial file is resumed"
    );
    assert_eq!(summary.files_deleted, 1, "Beta's file is deleted");
    assert_eq!(assert_consistent(&phone.db), 2);
    let files = walk(&root.join("music"));
    assert_eq!(files.len(), 2, "only Alpha and Delta remain: {files:?}");
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replacement_commit_keeps_playlist_membership_and_removes_only_after_success() {
    let desktop = desktop();
    let (alpha, _) = add_track(&desktop, 1, "Alpha", 1, false);
    let (beta, _) = add_track(&desktop, 2, "Beta", 1, false);
    let (server, phone) = pair(&desktop).await;
    let root = library_root(&phone.db);
    let cancel = Arc::new(AtomicBool::new(false));
    sync_device(
        &phone.client,
        &phone.db,
        &root,
        &phone.session,
        cancel.clone(),
        |_| {},
    )
    .await
    .unwrap();

    let db = mt_db::open_device(&phone.db).unwrap();
    db.execute(
        "INSERT INTO playlists (id,name,kind) VALUES ('local','My Playlist','manual')",
        [],
    )
    .unwrap();
    db.execute(
        "INSERT INTO playlist_items (playlist_id,position,track_id) VALUES ('local',0,?1)",
        [alpha.to_string()],
    )
    .unwrap();
    let old: String = db
        .query_row(
            "SELECT rel_path FROM tracks WHERE id = ?1",
            [alpha.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    drop(db);

    let source = mt_db::open_desktop(&desktop.db).unwrap();
    let path: String = source
        .query_row(
            "SELECT file_path FROM tracks WHERE id = ?1",
            [alpha.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    let replacement = vec![77u8; 105_000];
    std::fs::write(path, &replacement).unwrap();
    source.execute(
        "UPDATE tracks SET file_rev = 2, file_hash = ?2, size_bytes = ?3, title = 'New Alpha' WHERE id = ?1",
        rusqlite::params![alpha.to_string(), blake3::hash(&replacement).as_bytes().as_slice(), replacement.len() as i64],
    ).unwrap();
    source
        .execute(
            "UPDATE tracks SET checked = 0 WHERE id = ?1",
            [beta.to_string()],
        )
        .unwrap();
    drop(source);

    let cancel_early = cancel.clone();
    let interrupted = sync_device(
        &phone.client,
        &phone.db,
        &root,
        &phone.session,
        cancel.clone(),
        |step| {
            if matches!(step, SyncProgress::Planned { .. }) {
                cancel_early.store(true, Ordering::Relaxed);
            }
        },
    )
    .await;
    assert!(matches!(interrupted, Err(SyncError::Cancelled)));
    assert_eq!(assert_consistent(&phone.db), 2);
    assert!(root.join(&old).is_file());
    let db = mt_db::open_device(&phone.db).unwrap();
    let revision: i64 = db
        .query_row(
            "SELECT file_rev FROM tracks WHERE id = ?1",
            [alpha.to_string()],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(revision, 1);
    drop(db);

    cancel.store(false, Ordering::Relaxed);
    let done = sync_device(
        &phone.client,
        &phone.db,
        &root,
        &phone.session,
        cancel,
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!((done.added, done.removed), (1, 1));
    assert_eq!(assert_consistent(&phone.db), 1);
    assert!(!root.join(&old).exists());
    let db = mt_db::open_device(&phone.db).unwrap();
    let (revision, path): (i64, String) = db.query_row(
        "SELECT t.file_rev, t.rel_path FROM playlist_items p JOIN tracks t ON t.id = p.track_id WHERE p.playlist_id = 'local'",
        [], |row| Ok((row.get(0)?, row.get(1)?)),
    ).unwrap();
    assert_eq!(revision, 2);
    assert_eq!(std::fs::read(root.join(path)).unwrap(), replacement);
    server.stop().await;
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if entry.path().is_dir() {
            out.extend(walk(&entry.path()));
        } else {
            out.push(entry.path());
        }
    }
    out
}

#[tokio::test(flavor = "multi_thread")]
async fn selected_playlists_commit_with_audio_and_preserve_local_lists() {
    use mt_sync_server::music::{MusicMode, MusicSettings};
    use mt_sync_server::store::DesktopStore;

    let desk = desktop();
    let (alpha, _) = add_track(&desk, 1, "Alpha", 1, false);
    let (beta, _) = add_track(&desk, 3, "Beta", 1, false);
    let desktop_db = mt_db::open_desktop(&desk.db).expect("desktop library");
    desktop_db
        .execute_batch(
            "INSERT INTO playlists (id, name, kind) VALUES ('root', 'Mixes', 'folder');
         INSERT INTO playlists (id, name, kind, parent_id) VALUES
            ('favorites', 'Favorites', 'manual', 'root'),
            ('other', 'Other', 'manual', 'root');",
        )
        .expect("desktop folders");
    for (index, track) in [beta, alpha, beta].into_iter().enumerate() {
        desktop_db
            .execute(
                "INSERT INTO playlist_items VALUES ('favorites', ?1, ?2)",
                rusqlite::params![index as i64, track.to_string()],
            )
            .expect("playlist member");
    }

    let (server, phone) = pair(&desk).await;
    let library = library_root(&phone.db);
    let db = mt_db::open_device(&phone.db).expect("phone library");
    db.execute(
        "INSERT INTO playlists (id,name,kind)
         VALUES ('sync-playlist:0:favorites', 'Local Favorites', 'manual')",
        [],
    )
    .expect("local ID intentionally collides");
    drop(db);
    let cancel = Arc::new(AtomicBool::new(false));
    sync_device(
        &phone.client,
        &phone.db,
        &library,
        &phone.session,
        cancel.clone(),
        |_| {},
    )
    .await
    .expect("first sync");
    let db = mt_db::open_device(&phone.db).expect("reopen phone library");
    let favorite: String = db
        .query_row(
            "SELECT local_id FROM sync_playlist_ids WHERE remote_id = 'favorites'",
            [],
            |row| row.get(0),
        )
        .expect("remote playlist mapping");
    assert_ne!(favorite, "sync-playlist:0:favorites");
    let names_and_members = |db: &rusqlite::Connection| -> (String, Vec<String>) {
        let name = db
            .query_row(
                "SELECT name FROM playlists WHERE id = ?1",
                [&favorite],
                |row| row.get(0),
            )
            .expect("synced playlist name");
        let members = db
            .prepare("SELECT track_id FROM playlist_items WHERE playlist_id = ?1 ORDER BY position")
            .expect("members query")
            .query_map([&favorite], |row| row.get(0))
            .expect("members")
            .collect::<rusqlite::Result<_>>()
            .expect("member IDs");
        (name, members)
    };
    assert_eq!(
        names_and_members(&db),
        (
            "Favorites".into(),
            vec![beta.to_string(), alpha.to_string(), beta.to_string()]
        )
    );
    db.execute(
        "UPDATE playlists SET parent_id = (SELECT local_id FROM sync_playlist_ids WHERE remote_id='root')
         WHERE id = 'sync-playlist:0:favorites'", [],
    ).expect("move local playlist under the synced folder");
    db.execute(
        "INSERT INTO playlist_items VALUES ('sync-playlist:0:favorites', 0, ?1)",
        [alpha.to_string()],
    )
    .expect("local entry");
    drop(db);

    let store = DesktopStore::open(&desk.db).expect("desktop sync store");
    let mut selection = MusicSettings {
        mode: MusicMode::Selected,
        playlists: vec!["favorites".into()],
        ..MusicSettings::default()
    };
    store
        .save_music(phone.session.device_id, selection.clone())
        .expect("select Favorites");
    desktop_db
        .execute(
            "UPDATE playlists SET name = 'New Favorites' WHERE id = 'favorites'",
            [],
        )
        .expect("rename playlist");
    desktop_db
        .execute(
            "UPDATE tracks SET checked = 0 WHERE id = ?1",
            [beta.to_string()],
        )
        .expect("deselect Beta");
    let stop = cancel.clone();
    let interrupted = sync_device(
        &phone.client,
        &phone.db,
        &library,
        &phone.session,
        cancel.clone(),
        |update| {
            if matches!(update, SyncProgress::Planned { .. }) {
                stop.store(true, Ordering::Relaxed);
            }
        },
    )
    .await;
    assert!(matches!(interrupted, Err(SyncError::Cancelled)));
    let old = mt_db::open_device(&phone.db).expect("old library");
    assert_eq!(names_and_members(&old).0, "Favorites");
    assert_eq!(names_and_members(&old).1.len(), 3);
    assert_eq!(assert_consistent(&phone.db), 2);
    drop(old);

    cancel.store(false, Ordering::Relaxed);
    sync_device(
        &phone.client,
        &phone.db,
        &library,
        &phone.session,
        cancel.clone(),
        |_| {},
    )
    .await
    .expect("commit selected playlists");
    let db = mt_db::open_device(&phone.db).expect("committed library");
    assert_eq!(
        names_and_members(&db),
        ("New Favorites".into(), vec![alpha.to_string()])
    );
    assert_eq!(assert_consistent(&phone.db), 1);
    assert_eq!(
        count(&phone.db, "SELECT count(*) FROM sync_playlist_ids"),
        2
    );
    drop(db);

    // Selecting tracks by artist without selecting a playlist removes only
    // owned playlists. The local child and its membership survive.
    selection.playlists.clear();
    selection.artists.push("Artist".into());
    store
        .save_music(phone.session.device_id, selection)
        .expect("artist only");
    sync_device(
        &phone.client,
        &phone.db,
        &library,
        &phone.session,
        cancel,
        |_| {},
    )
    .await
    .expect("remove synced lists");
    let db = mt_db::open_device(&phone.db).expect("local only");
    let (name, parent, track): (String, Option<String>, String) = db.query_row(
        "SELECT p.name, p.parent_id, i.track_id FROM playlists p JOIN playlist_items i ON p.id=i.playlist_id",
        [], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    ).expect("local playlist survived");
    assert_eq!(
        (name, parent, track),
        ("Local Favorites".into(), None, alpha.to_string())
    );
    assert_eq!(
        count(&phone.db, "SELECT count(*) FROM sync_playlist_ids"),
        0
    );
    assert_eq!(count(&phone.db, "SELECT count(*) FROM playlists"), 1);
    server.stop().await;
}

#[tokio::test]
async fn a_selected_live_smart_playlist_sends_its_newly_matching_tracks() {
    use mt_sync_server::music::{MusicMode, MusicSettings};
    use mt_sync_server::store::DesktopStore;

    let desk = desktop();
    let (alpha, _) = add_track(&desk, 9, "Alpha", 1, false);
    let (beta, _) = add_track(&desk, 11, "Beta", 1, false);
    let mut db = mt_db::open_desktop(&desk.db).expect("desktop library");
    mt_db::playlists::install_smart_defaults(&mut db).expect("install built-ins");
    let id = db
        .query_row(
            "SELECT id FROM playlists WHERE name = 'Top Rated'",
            [],
            |row| row.get::<_, String>(0),
        )
        .expect("rated playlist");
    let (server, phone) = pair(&desk).await;
    let store = DesktopStore::open(&desk.db).expect("desktop sync store");
    store
        .save_music(
            phone.session.device_id,
            MusicSettings {
                mode: MusicMode::Selected,
                playlists: vec![id.clone()],
                ..Default::default()
            },
        )
        .expect("select an empty smart playlist");
    db.execute(
        "UPDATE tracks SET rating = 80 WHERE id = ?1",
        [alpha.to_string()],
    )
    .expect("rate Alpha");
    db.execute(
        "UPDATE tracks SET rating = 100 WHERE id = ?1",
        [beta.to_string()],
    )
    .expect("rate Beta");
    sync_device(
        &phone.client,
        &phone.db,
        &library_root(&phone.db),
        &phone.session,
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .await
    .expect("sync rated tracks");
    let phone_db = mt_db::open_device(&phone.db).expect("phone library");
    let members = phone_db
        .prepare(
            "SELECT item.track_id FROM playlist_items item
         JOIN sync_playlist_ids mapping ON mapping.local_id = item.playlist_id
         WHERE mapping.remote_id = ?1 ORDER BY item.position",
        )
        .expect("member query")
        .query_map([id], |row| row.get::<_, String>(0))
        .expect("read members")
        .collect::<rusqlite::Result<Vec<_>>>()
        .expect("member IDs");
    assert_eq!(members, [beta.to_string(), alpha.to_string()]);
    assert_eq!(assert_consistent(&phone.db), 2);
    server.stop().await;
}

#[tokio::test]
async fn desktop_tag_edit_updates_phone_metadata_without_a_file_request() {
    use mt_meta::tag_write::{TagEdit, TagEdits};
    use mt_types::TrackId;

    let desk = desktop();
    let path = desk.media.join("Original.wav");
    std::fs::write(&path, include_bytes!("../../../fixtures/audio/smoke.wav"))
        .expect("WAV fixture");
    let mut db = mt_db::open_desktop(&desk.db).expect("desktop library");
    mt_db::scan_library_folder(&mut db, &desk.media, |_| {}).expect("import a real WAV");
    let id: String = db
        .query_row("SELECT id FROM tracks", [], |row| row.get(0))
        .expect("imported song");
    let (server, phone) = pair(&desk).await;
    let root = library_root(&phone.db);
    let cancel = Arc::new(AtomicBool::new(false));
    sync_device(
        &phone.client,
        &phone.db,
        &root,
        &phone.session,
        cancel.clone(),
        |_| {},
    )
    .await
    .expect("initial audio sync");
    let requests = server.file_request_count();
    assert!(requests >= 1);

    let before = std::fs::read(&path).expect("original container");
    let mut artwork = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(8, 8)
        .write_to(&mut artwork, image::ImageFormat::Png)
        .expect("generate cover");
    mt_db::edit_track_info(
        &mut db,
        &TrackId(id.clone()),
        &TagEdits {
            title: TagEdit::Set("Renamed on the desktop".into()),
            artist: TagEdit::Set("Updated artist".into()),
            front_cover: TagEdit::Set(artwork.into_inner()),
            ..Default::default()
        },
        mt_db::TrackOptionEdits {
            remember_position: Some(true),
            skip_when_shuffling: Some(true),
        },
    )
    .expect("change the embedded tags and desktop library");
    assert_ne!(std::fs::read(&path).expect("new tags in file"), before);

    for _ in 0..2 {
        let outcome = sync_device(
            &phone.client,
            &phone.db,
            &root,
            &phone.session,
            cancel.clone(),
            |_| {},
        )
        .await
        .expect("metadata-only sync");
        assert_eq!(server.file_request_count(), requests);
        assert_eq!(outcome.downloaded_bytes, 0);
        let device = mt_db::open_device(&phone.db).expect("phone library");
        let (title, artist, revision): (String, String, i64) = device
            .query_row(
                "SELECT title, artist, file_rev FROM tracks WHERE id = ?1",
                [&id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .expect("updated metadata");
        assert_eq!(
            (title.as_str(), artist.as_str(), revision),
            ("Renamed on the desktop", "Updated artist", 1)
        );
        let (remember, skip, small, large): (bool, bool, Vec<u8>, Vec<u8>) = device.query_row(
            "SELECT remember_position, skip_when_shuffling, thumb_300, thumb_600 FROM tracks JOIN artwork ON artwork.id = tracks.artwork_id WHERE tracks.id = ?1",
            [&id], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        ).expect("metadata-only thumbnails and options");
        assert!(remember && skip);
        assert!(small.starts_with(&[0xff, 0xd8]) && large.starts_with(&[0xff, 0xd8]));
    }
    assert_eq!(assert_consistent(&phone.db), 1);
    server.stop().await;
}

#[tokio::test]
async fn manual_mode_adds_and_removes_only_queued_songs() {
    use mt_sync_server::music::{ManualMusicEdit, MusicMode, MusicSettings};
    use mt_sync_server::store::DesktopStore;

    let desk = desktop();
    let (alpha, _) = add_track(&desk, 19, "Alpha", 1, false);
    let (beta, _) = add_track(&desk, 21, "Beta", 1, false);
    let db = mt_db::open_desktop(&desk.db).expect("desktop library");
    db.execute(
        "INSERT INTO playlists (id, name, kind) VALUES ('beta', 'Beta', 'manual')",
        [],
    )
    .expect("playlist");
    db.execute("INSERT INTO playlist_items (playlist_id, position, track_id) VALUES ('beta', 0, ?1), ('beta', 1, ?1)", [beta.to_string()]).expect("repeat a song");
    let (server, phone) = pair(&desk).await;
    let store = DesktopStore::open(&desk.db).expect("connect desktop store");
    let device = phone.session.device_id;
    let root = library_root(&phone.db);
    let run = || {
        sync_device(
            &phone.client,
            &phone.db,
            &root,
            &phone.session,
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
    };
    let mut settings = MusicSettings {
        mode: MusicMode::Selected,
        albums: vec![],
        ..Default::default()
    };
    settings.playlists.push("beta".into());
    store
        .save_music(device, settings.clone())
        .expect("select one playlist");
    run().await.expect("send Beta");
    settings.mode = MusicMode::Manual;
    store
        .save_music(device, settings.clone())
        .expect("switch and seed installed list");
    let installed = store.manual_tracks(device).expect("manual queue");
    assert_eq!(installed.len(), 1);
    assert_eq!(installed[0].id, beta.to_string());
    assert!(installed[0].installed);
    store
        .edit_manual_tracks(
            device,
            ManualMusicEdit::AddTracks {
                ids: vec![alpha.to_string()],
            },
        )
        .expect("queue Alpha");
    let (_, estimate) = store.estimate_music(device).expect("project both songs");
    let estimate = estimate.expect("capacity was reported by the phone");
    assert_eq!(estimate.tracks, 2);
    assert_eq!(estimate.audio_bytes, 300_000);
    store
        .edit_manual_tracks(
            device,
            ManualMusicEdit::RemoveTracks {
                ids: vec![beta.to_string()],
            },
        )
        .expect("queue Beta removal");
    let (_, estimate) = store.estimate_music(device).expect("project only Alpha");
    let estimate = estimate.expect("capacity was reported by the phone");
    assert_eq!(estimate.tracks, 1);
    assert_eq!(estimate.audio_bytes, 150_000);
    let sync = run().await.expect("apply manual edits");
    assert_eq!((sync.added, sync.removed), (1, 1));
    let requested = store
        .edit_manual_tracks(device, ManualMusicEdit::AddPlaylist { id: "beta".into() })
        .expect("queue playlist contents");
    assert_eq!(
        requested.len(),
        2,
        "repeated playlist items only transfer once"
    );
    let sync = run().await.expect("send playlist contents");
    assert_eq!((sync.added, sync.removed), (1, 0));
    assert_eq!(assert_consistent(&phone.db), 2);
    settings.mode = MusicMode::Selected;
    store
        .save_music(device, settings)
        .expect("restore automatic selection");
    assert!(
        store
            .manual_tracks(device)
            .expect("discard manual choices")
            .is_empty()
    );
    let sync = run().await.expect("apply automatic selection");
    assert_eq!((sync.added, sync.removed), (0, 1));
    assert_eq!(assert_consistent(&phone.db), 1);
    server.stop().await;
}
