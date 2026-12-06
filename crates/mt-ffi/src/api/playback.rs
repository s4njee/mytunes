//! Mobile controls for the shared playback engine.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, anyhow, ensure};
use flutter_rust_bridge::frb;
use mt_audio::{
    PlaybackAccounting, Player, PlayerEvent, PlayerFlags, PlayerState, QueueItem, RepeatMode,
    ShuffleMode, SoundCheck, SoundEffect,
};
use mt_db::device::{DeviceEvent, DeviceEventKind, DeviceStore};
use mt_types::TrackId;
use rusqlite::{Connection, OptionalExtension};
use uuid::Uuid;

use super::device::{ALBUM_ARTIST, DeviceLibrary};
use crate::frb_generated::StreamSink;

/// Current transport state.
pub enum PlaybackState {
    Empty,
    Paused,
    Playing,
    Ended,
    Error,
}

/// A player snapshot, emitted on changes and during playback.
pub struct PlaybackEvent {
    pub state: PlaybackState,
    pub position_ms: u64,
    pub track_id: Option<String>,
    pub queue_index: Option<u32>,
    pub pass: u64,
    pub played_ms: u64,
    pub volume_percent: u8,
    pub ended: bool,
    pub skipped: bool,
    pub error: Option<String>,
}

impl From<PlayerEvent> for PlaybackEvent {
    fn from(event: PlayerEvent) -> Self {
        Self {
            state: match event.state {
                PlayerState::Empty => PlaybackState::Empty,
                PlayerState::Paused => PlaybackState::Paused,
                PlayerState::Playing => PlaybackState::Playing,
                PlayerState::Ended => PlaybackState::Ended,
                PlayerState::Error => PlaybackState::Error,
            },
            position_ms: event.position_ms,
            track_id: event.track_id.map(|id| id.0),
            queue_index: event.queue_index,
            pass: event.pass,
            played_ms: event.played_ms,
            volume_percent: event.volume_percent,
            ended: event.ended,
            skipped: event.skipped,
            error: event.error,
        }
    }
}

/// ReplayGain selection for Sound Check.
pub enum PlaybackSoundCheck {
    Off,
    Track,
    Album,
}

/// Order in which queued tracks play.
pub enum PlaybackShuffle {
    Off,
    Songs,
    Albums,
}

/// Action when a track or the queue reaches its end.
pub enum PlaybackRepeat {
    Off,
    One,
    All,
}

/// Owns one player subscription. Dart disposes it when its stream is cancelled.
#[frb(opaque)]
pub struct PlayerEventSubscription {
    receiver: Mutex<Option<Receiver<PlayerEvent>>>,
    cancelled: Arc<AtomicBool>,
}

impl PlayerEventSubscription {
    /// Forward snapshots on a separate thread until the subscription is disposed.
    #[frb(stream_dart_await)]
    pub fn stream(&self, sink: StreamSink<PlaybackEvent>) -> Result<()> {
        let events = self
            .receiver
            .lock()
            .map_err(|_| anyhow!("The player subscription was interrupted"))?
            .take()
            .context("The player subscription has already started")?;
        let cancelled = Arc::clone(&self.cancelled);
        thread::Builder::new()
            .name("mt-mobile-events".into())
            .spawn(move || {
                while !cancelled.load(Ordering::Relaxed) {
                    match events.recv_timeout(Duration::from_secs(1)) {
                        Ok(event) => {
                            if cancelled.load(Ordering::Relaxed) || sink.add(event.into()).is_err()
                            {
                                break;
                            }
                        }
                        Err(RecvTimeoutError::Timeout) => continue,
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                }
            })
            .context("Could not start the player event stream")?;
        Ok(())
    }
}

impl Drop for PlayerEventSubscription {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

/// Keeps one stats subscriber for the player, independent of any Flutter screen.
pub(super) struct DevicePlayer {
    engine: Option<Player>,
    stats: Option<JoinHandle<()>>,
}

impl DevicePlayer {
    fn new(db_path: &Path) -> Result<Self> {
        let db = mt_db::open_device(db_path).context("Could not open the listening log")?;
        let engine = Player::new()?;
        let updates = engine.events()?;
        let stats = thread::Builder::new()
            .name("mt-mobile-listens".into())
            .spawn(move || log_playback(db, updates))
            .context("Could not start the listening log")?;
        Ok(Self {
            engine: Some(engine),
            stats: Some(stats),
        })
    }
}

impl Drop for DevicePlayer {
    fn drop(&mut self) {
        // Drop the event sender before waiting for the subscriber to drain.
        drop(self.engine.take());
        if let Some(stats) = self.stats.take() {
            let _ = stats.join();
        }
    }
}

fn unix_ms() -> i64 {
    SystemTime::UNIX_EPOCH
        .elapsed()
        .ok()
        .and_then(|duration| i64::try_from(duration.as_millis()).ok())
        .unwrap_or_default()
}

fn log_playback(mut db: Connection, updates: Receiver<PlayerEvent>) {
    let mut accounting = PlaybackAccounting::default();
    let mut pending = VecDeque::new();
    let mut previous = None;
    let mut duration = None;
    let mut checkpoint = (None, 0u64);
    for event in updates {
        if let Some(id) = &event.track_id {
            let ms = if event.ended { 0 } else { event.position_ms };
            if (event.ended || event.skipped || event.state == PlayerState::Paused || checkpoint.0.as_ref() != Some(id) || checkpoint.1.abs_diff(ms) >= 10_000)
                && let Ok(position) = i64::try_from(ms)
                && db.execute("UPDATE tracks SET resume_position_ms = ?2 WHERE id = ?1 AND remember_position = 1 AND resume_position_ms <> ?2", (&id.0, position)).is_ok()
            { checkpoint = (Some(id.clone()), ms); }
            let marker = (event.pass, id.clone());
            if previous.as_ref() != Some(&marker) {
                match db
                    .query_row(
                        "SELECT duration_ms FROM tracks WHERE id = ?1",
                        [&id.0],
                        |row| row.get::<_, Option<i64>>(0),
                    )
                    .optional()
                {
                    Ok(found) => {
                        duration = found.flatten().and_then(|ms| u64::try_from(ms).ok());
                        previous = Some(marker);
                    }
                    Err(error) => {
                        duration = None;
                        eprintln!("mobile listening log could not read the track: {error}");
                    }
                }
            }
            if let Ok(track) = id.0.parse::<Uuid>() {
                let change = accounting.observe(&event, duration);
                let ts = unix_ms();
                let mut events = Vec::new();
                for (include, kind) in [
                    (change.play, DeviceEventKind::Play),
                    (change.skip, DeviceEventKind::Skip),
                ] {
                    if include {
                        events.push(DeviceEvent {
                            event_id: Uuid::new_v4(),
                            ts,
                            kind,
                            payload: [("track".into(), track.to_string().into())]
                                .into_iter()
                                .collect(),
                        });
                    }
                }
                if !events.is_empty() {
                    pending.push_back(events);
                }
            }
        }
        flush_playback_log(&mut db, &mut pending);
    }
    flush_playback_log(&mut db, &mut pending);
}

fn flush_playback_log(db: &mut Connection, pending: &mut VecDeque<Vec<DeviceEvent>>) {
    while let Some(events) = pending.front() {
        let result = (|| -> Result<()> {
            let tx = db.transaction()?;
            for event in events {
                DeviceStore::new(&tx).append_event(event)?;
            }
            tx.commit()?;
            Ok(())
        })();
        match result {
            Ok(()) => {
                pending.pop_front();
            }
            Err(error) => {
                eprintln!("mobile listening log could not save an event: {error}");
                break;
            }
        }
    }
}

impl DeviceLibrary {
    /// Replace the queue from library IDs and select the initial item, paused.
    pub fn load_queue(&self, track_ids: Vec<String>, start_index: u32) -> Result<()> {
        let index = start_index as usize;
        ensure!(
            index < track_ids.len() || (track_ids.is_empty() && index == 0),
            "The selected track is not in the playback queue"
        );
        let items = self.queue_items(&track_ids)?;
        self.with_player(|player| Ok(player.load_queue(items, index)?))
    }

    /// Resume the current track.
    pub fn play(&self) -> Result<()> {
        self.with_player(|player| Ok(player.play()?))
    }

    /// Pause the current track.
    pub fn pause(&self) -> Result<()> {
        self.with_player(|player| Ok(player.pause()?))
    }

    /// Toggle between playback and pause.
    pub fn toggle(&self) -> Result<()> {
        self.with_player(|player| Ok(player.toggle()?))
    }

    /// Seek within the current track, in milliseconds.
    pub fn seek(&self, position_ms: u64) -> Result<()> {
        self.with_player(|player| Ok(player.seek(position_ms)?))
    }

    /// Play the next queue item.
    pub fn next(&self) -> Result<()> {
        self.with_player(|player| Ok(player.next()?))
    }

    /// Restart the track after four seconds or go back one queue item.
    pub fn prev(&self) -> Result<()> {
        self.with_player(|player| Ok(player.prev()?))
    }

    /// Apply the five EQ gains in decibels, with the lowest band first.
    pub fn set_eq(&self, gains: Vec<i8>) -> Result<()> {
        let gains = gains
            .try_into()
            .map_err(|_| anyhow!("The equalizer requires five gains"))?;
        self.with_player(|player| Ok(player.set_eq(gains)?))
    }

    /// Set the linear volume from 0 to 1.
    pub fn set_volume(&self, volume: f32) -> Result<()> {
        self.with_player(|player| Ok(player.set_volume(volume)?))
    }

    /// Set gapless playback, Sound Check and the linear volume cap.
    pub fn set_flags(
        &self,
        gapless: bool,
        sound_check: PlaybackSoundCheck,
        volume_limit: f32,
    ) -> Result<()> {
        let sound_check = match sound_check {
            PlaybackSoundCheck::Off => SoundCheck::Off,
            PlaybackSoundCheck::Track => SoundCheck::Track,
            PlaybackSoundCheck::Album => SoundCheck::Album,
        };
        let flags = PlayerFlags {
            gapless,
            sound_check,
            volume_limit,
        };
        self.with_player(|player| Ok(player.set_flags(flags)?))
    }

    /// Set the active shuffle mode.
    pub fn set_shuffle(&self, mode: PlaybackShuffle) -> Result<()> {
        let mode = match mode {
            PlaybackShuffle::Off => ShuffleMode::Off,
            PlaybackShuffle::Songs => ShuffleMode::Songs,
            PlaybackShuffle::Albums => ShuffleMode::Albums,
        };
        self.with_player(|player| Ok(player.set_shuffle(mode)?))
    }

    /// Set the active repeat mode.
    pub fn set_repeat(&self, mode: PlaybackRepeat) -> Result<()> {
        let mode = match mode {
            PlaybackRepeat::Off => RepeatMode::Off,
            PlaybackRepeat::One => RepeatMode::One,
            PlaybackRepeat::All => RepeatMode::All,
        };
        self.with_player(|player| Ok(player.set_repeat(mode)?))
    }

    /// Play a click using the platform's UI audio channel.
    pub fn play_click(&self) -> Result<()> {
        self.with_player(|player| Ok(player.play_sfx(SoundEffect::Click)?))
    }

    /// Subscribe to transport changes, including an initial snapshot.
    pub fn subscribe_player(&self) -> Result<PlayerEventSubscription> {
        let receiver = self.with_player(|player| Ok(player.events()?))?;
        Ok(PlayerEventSubscription {
            receiver: Mutex::new(Some(receiver)),
            cancelled: Arc::new(AtomicBool::new(false)),
        })
    }

    fn queue_items(&self, ids: &[String]) -> Result<Vec<QueueItem>> {
        let db = self.connection()?;
        let mut query = db.prepare_cached(&format!(
            "SELECT t.id, t.rel_path,
                    CASE WHEN trim(t.album) <> '' THEN json_array(t.album, {ALBUM_ARTIST}, t.year, t.compilation) END,
                    t.skip_when_shuffling,
                    CASE WHEN t.remember_position AND (t.duration_ms IS NULL OR t.resume_position_ms < t.duration_ms) THEN t.resume_position_ms END
             FROM json_each(?1) selected JOIN tracks t ON t.id = selected.value ORDER BY selected.key"
        ))?;
        let items = query
            .query_map([serde_json::to_string(ids)?], |row| {
                Ok(QueueItem {
                    id: TrackId(row.get(0)?),
                    path: self.root.join(row.get::<_, String>(1)?),
                    album: row.get(2)?,
                    skip_when_shuffling: row.get(3)?,
                    resume_position_ms: row
                        .get::<_, Option<i64>>(4)?
                        .and_then(|ms| u64::try_from(ms).ok()),
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        ensure!(
            items.len() == ids.len(),
            "A queued track is no longer in the device library"
        );
        Ok(items)
    }

    fn with_player<T>(&self, action: impl FnOnce(&Player) -> Result<T>) -> Result<T> {
        #[cfg(target_os = "android")]
        ensure!(
            crate::android::audio_ready(),
            "Android audio has not been initialized"
        );
        let mut guard = self
            .player
            .lock()
            .map_err(|_| anyhow!("The player was interrupted. Reopen the library to retry."))?;
        if guard.is_none() {
            *guard = Some(DevicePlayer::new(&self.db_path)?);
        }
        action(
            guard
                .as_ref()
                .and_then(|player| player.engine.as_ref())
                .context("The player is unavailable")?,
        )
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::api::device::open_device_db;

    #[test]
    fn listening_is_logged_once_per_pass_with_the_shared_thresholds() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("device.sqlite");
        let db = mt_db::open_device(&path)?;
        let track = Uuid::from_u128(41).to_string();
        db.execute(
            "INSERT INTO tracks (id, rel_path, duration_ms) VALUES (?1, 'music/a.wav', 12000)",
            [&track],
        )?;
        let (send, events) = std::sync::mpsc::channel();
        for (pass, played_ms, skipped) in [
            (1, 0, false),
            (1, 5999, false),
            (1, 6000, false),
            (1, 6200, false),
            (1, 6200, true),
            (1, 6200, true),
            (2, 6000, false),
            (3, 2000, true),
        ] {
            send.send(PlayerEvent {
                track_id: Some(TrackId(track.clone())),
                position_ms: 11_000,
                played_ms,
                pass,
                skipped,
                ..PlayerEvent::default()
            })?;
        }
        drop(send);
        log_playback(db, events);
        let db = mt_db::open_device(&path)?;
        let wire = mt_sync_client::device::pending_events(&db, 10)?;
        assert_eq!(wire.iter().filter(|e| e.kind == "play").count(), 2);
        assert_eq!(wire.iter().filter(|e| e.kind == "skip").count(), 1);
        assert!(
            wire.iter()
                .all(|e| e.payload.track == Some(Uuid::from_u128(41)))
        );
        Ok(())
    }

    #[test]
    #[ignore = "requires a CPAL playback device or a clocked private audio sink"]
    fn sync_then_listen_then_sync_updates_desktop_plays() -> Result<()> {
        let desktop = tempfile::tempdir()?;
        let desktop_path = desktop.path().join("library.sqlite");
        let desktop_db = mt_db::open_desktop(&desktop_path)?;
        let track = Uuid::from_u128(41);
        let media = desktop.path().join("test.wav");
        let audio_len = 48_000_u32 * 2 * 2;
        let mut wav = Vec::new();
        wav.extend(b"RIFF");
        wav.extend((36 + audio_len).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16_u32.to_le_bytes());
        wav.extend(1_u16.to_le_bytes()); // PCM.
        wav.extend(1_u16.to_le_bytes()); // Mono.
        wav.extend(48_000_u32.to_le_bytes());
        wav.extend(96_000_u32.to_le_bytes());
        wav.extend(2_u16.to_le_bytes());
        wav.extend(16_u16.to_le_bytes());
        wav.extend(b"data");
        wav.extend(audio_len.to_le_bytes());
        wav.resize((44 + audio_len) as usize, 0);
        std::fs::write(&media, &wav)?;
        desktop_db.execute(
            "INSERT INTO tracks
                (id, file_path, file_rev, file_hash, size_bytes, title, album, codec, duration_ms)
             VALUES (?1, ?2, 1, ?3, ?4, 'Quiet track', 'Fixture', 'wav', 2000)",
            rusqlite::params![
                track.to_string(),
                media.to_string_lossy(),
                blake3::hash(&wav).as_bytes().as_slice(),
                wav.len() as i64
            ],
        )?;
        drop(desktop_db);
        rehearse_sync_and_listening(desktop.path(), track, 1, wav.len() as u64)?;
        Ok(())
    }

    #[test]
    #[ignore = "requires a linked 2,000-track M4 fixture, 11 GB free and a CPAL output"]
    fn m4_playable_fixture_native_loopback_rehearsal() -> Result<()> {
        let fixture = std::env::var_os("MYTUNES_M4_FIXTURE_DIR")
            .context("Set MYTUNES_M4_FIXTURE_DIR to the generated WAV folder")?;
        let desktop = tempfile::tempdir()?;
        let mut source = mt_db::open_desktop(desktop.path().join("library.sqlite"))?;
        let imported = mt_db::import_library_paths(
            &mut source,
            &[fixture.into()],
            &mt_db::ManagedMedia {
                folder: &desktop.path().join("media"),
                copy_files: false,
                organize: false,
            },
            |_| {},
        )?;
        assert_eq!((imported.read, imported.duplicates), (2_000, 0));
        assert!(imported.file_errors.is_empty() && imported.walk_errors.is_empty());
        let (tracks, bytes, hashed): (u32, i64, u32) = source.query_row(
            "SELECT count(*), coalesce(sum(size_bytes), 0), count(DISTINCT file_hash)
             FROM tracks WHERE missing = 0 AND codec = 'wav' AND duration_ms = 28345",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        assert_eq!((tracks, bytes, hashed), (2_000, 10_000_272_000, 2_000));
        let track: String = source.query_row(
            "SELECT id FROM tracks WHERE title = 'Wi-Fi Test Track 0001' AND missing = 0",
            [],
            |row| row.get(0),
        )?;
        drop(source);
        rehearse_sync_and_listening(desktop.path(), track.parse()?, tracks, bytes.try_into()?)
    }

    fn rehearse_sync_and_listening(
        desktop: &std::path::Path,
        track: Uuid,
        tracks: u32,
        bytes: u64,
    ) -> Result<()> {
        use mt_sync_client::SyncClient;
        use mt_sync_client::device::{DeviceSession, Storage, sync_device};
        use mt_sync_client::identity::{ClientIdentity, parse_fingerprint};
        use mt_sync_proto::wire::PairRequest;

        let desktop_path = desktop.join("library.sqlite");
        let phone = tempfile::tempdir()?;
        let phone_path = phone.path().join("device.sqlite");
        let desktop_db = mt_db::open_desktop(&desktop_path)?;
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        rt.block_on(async {
            let mut config = mt_sync_server::ServerConfig::new(
                desktop_path,
                desktop.join("identity"),
                "Listening test desktop".into(),
            );
            config.bind = "127.0.0.1:0".parse()?;
            config.advertise = false;
            let server = mt_sync_server::SyncServer::start(config).await?;
            let host = server.local_addr().to_string();
            let qr = server.begin_pairing(vec![host.clone()], Duration::from_secs(300));
            let client = SyncClient::new(
                &host,
                parse_fingerprint(&qr.fp).context("test server fingerprint")?,
                &ClientIdentity::generate("Phone")?,
            )?;
            let device_id = Uuid::new_v4();
            client
                .pair(&PairRequest {
                    token: qr.token,
                    device_id,
                    device_name: "Phone".into(),
                    model: None,
                    platform: "android".into(),
                })
                .await?;
            let session = DeviceSession {
                device_id,
                storage: Storage {
                    capacity_bytes: 64_000_000_000,
                    free_bytes: 32_000_000_000,
                    reserve_bytes: 1_000_000_000,
                },
                concurrency: 4,
            };
            let sync = || {
                sync_device(
                    &client,
                    &phone_path,
                    phone.path(),
                    &session,
                    Arc::new(AtomicBool::new(false)),
                    |_| {},
                )
            };
            let start = Instant::now();
            let first = sync().await?;
            eprintln!(
                "native first sync: {} files, {} bytes, {:.3}s",
                first.added,
                first.downloaded_bytes,
                start.elapsed().as_secs_f64()
            );
            assert_eq!(
                (first.added, first.removed, first.downloaded_bytes),
                (tracks, 0, bytes)
            );
            assert!(first.skipped.is_empty());
            let phone_db = mt_db::open_device(&phone_path)?;
            let actual: (u32, i64) =
                phone_db.query_row("SELECT count(*), sum(size_bytes) FROM tracks", [], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })?;
            assert_eq!(actual, (tracks, bytes.try_into()?));
            drop(phone_db);

            let start = Instant::now();
            let unchanged = sync().await?;
            eprintln!(
                "native unchanged sync: {} added, {} removed, {} bytes, {:.3}s",
                unchanged.added,
                unchanged.removed,
                unchanged.downloaded_bytes,
                start.elapsed().as_secs_f64()
            );
            assert_eq!(unchanged, Default::default());

            let library = open_device_db(phone_path.to_string_lossy().into_owned())?;
            library.load_queue(vec![track.to_string()], 0)?;
            library.play()?;
            let deadline = Instant::now() + Duration::from_secs(if tracks == 1 { 6 } else { 25 });
            loop {
                let recorded = {
                    let db = library.connection()?;
                    !DeviceStore::new(&db).pending_events(10)?.is_empty()
                };
                if recorded {
                    break;
                }
                ensure!(
                    Instant::now() < deadline,
                    "The shared audio player did not record a play"
                );
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
            library.close();
            let second = sync().await?;
            assert_eq!((second.downloaded_bytes, second.events_acked), (0, 1));
            assert_eq!(sync().await?.events_acked, 0);
            let row = desktop_db.query_row(
                "SELECT play_count, last_played_at FROM tracks WHERE id = ?1",
                [track.to_string()],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Option<i64>>(1)?)),
            )?;
            assert_eq!(row.0, 1);
            assert!(row.1.is_some());
            eprintln!(
                "native playback resync: 1 play, Last Played set, no duplicate or files copied"
            );
            server.stop().await;
            Ok(())
        })
    }

    #[test]
    fn a_queue_resolves_known_paths_and_preserves_repeated_positions() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let library = open_device_db(dir.path().join("device.sqlite").display().to_string())?;
        library.connection()?.execute_batch(
            "INSERT INTO tracks (id, rel_path, album, album_artist) VALUES
                ('a', 'music/a.wav', 'Sessions', 'Jane'),
                ('b', 'music/b.wav', 'Sessions', 'Les');",
        )?;
        let items = library.queue_items(&["b".into(), "a".into(), "b".into()])?;
        assert!(
            items
                .iter()
                .map(|item| item.id.0.as_str())
                .eq(["b", "a", "b"])
        );
        assert_eq!(
            items[0].path,
            dir.path().canonicalize()?.join("music/b.wav")
        );
        assert_ne!(items[0].album, items[1].album);
        assert_eq!(items[0].album, items[2].album);
        assert!(
            library
                .queue_items(&["a".into(), "missing".into()])
                .is_err()
        );
        Ok(())
    }
}
