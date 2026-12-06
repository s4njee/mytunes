//! Phone sync client (`docs/sync-protocol.md`). Async, on Tokio.
//!
//! [`SyncClient`] speaks protocol v1 to one paired desktop over pinned mutual
//! TLS and HTTP/2. [`run_plan`] downloads a plan's files with several in
//! flight, resumes partial files, verifies blake3 and reports each completed
//! album batch. Applying metadata to the phone's database is the caller's job
//! (E9.S3), done in the `on_batch` callback.

pub mod device;
pub mod identity;
pub mod tls;

#[cfg(test)]
mod recovery_tests;

/// No fault injection is compiled into the app.
#[inline(always)]
fn crash_checkpoint(_point: &str) {
    #[cfg(test)]
    recovery_tests::checkpoint(_point);
}

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::time::{Duration, Instant};

use mt_sync_proto::have::{self, HaveEntry};
use mt_sync_proto::wire::{
    BeginRequest, BeginResponse, CommitRequest, DeviceStatus, EventsRequest, EventsResponse, Hello,
    PairRequest, PairResponse, PlanResponse, ProgressRequest, SYNC_SESSION_HEADER, WireBatch,
    WireEvent, WireFile, WirePlaylist,
};
use reqwest::{StatusCode, header};
use serde::de::DeserializeOwned;
use tokio::io::AsyncWriteExt;
use uuid::Uuid;

use crate::identity::ClientIdentity;

/// Client errors.
#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    /// Building the TLS configuration failed.
    #[error("tls setup: {0}")]
    Tls(#[from] rustls::Error),
    /// The connection or request failed (includes a server certificate that
    /// doesn't match the pin).
    #[error("network: {0}")]
    Http(#[from] reqwest::Error),
    /// The server answered with an error status.
    #[error("server returned {status}: {message}")]
    Status {
        /// HTTP status.
        status: StatusCode,
        /// Server message.
        message: String,
    },
    /// A downloaded file didn't match its digest.
    #[error("{0}: content does not match its digest")]
    Digest(String),
    /// The server sent a destination path outside the expected layout.
    #[error("refusing unsafe destination path {0:?}")]
    UnsafePath(String),
    /// Local storage failed.
    #[error("storage: {0}")]
    Io(#[from] std::io::Error),
    /// A compressed or encoded body was malformed.
    #[error("malformed response: {0}")]
    Malformed(String),
    /// The owner cancelled the sync. Finished albums stay on the phone.
    #[error("sync cancelled")]
    Cancelled,
}

type Result<T> = std::result::Result<T, SyncError>;

/// A connection to one paired (or pairing) desktop.
#[derive(Clone)]
pub struct SyncClient {
    http: reqwest::Client,
    base: String,
}

impl SyncClient {
    /// Connects to `host` (`ip:port`), trusting only `server_fingerprint`.
    ///
    /// # Errors
    ///
    /// [`SyncError::Tls`] or [`SyncError::Http`] if the client can't be built.
    pub fn new(
        host: &str,
        server_fingerprint: [u8; 32],
        identity: &ClientIdentity,
    ) -> Result<Self> {
        let tls = tls::client_config(server_fingerprint, identity)?;
        let http = reqwest::Client::builder()
            .tls_backend_preconfigured(tls)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .http2_initial_stream_window_size(8 * 1024 * 1024)
            .http2_initial_connection_window_size(32 * 1024 * 1024)
            .connect_timeout(std::time::Duration::from_secs(10))
            .pool_max_idle_per_host(2)
            .build()?;
        Ok(Self {
            http,
            base: format!("https://{host}"),
        })
    }

    async fn check(response: reqwest::Response) -> Result<reqwest::Response> {
        if response.status().is_success() {
            return Ok(response);
        }
        let status = response.status();
        let message = response.text().await.unwrap_or_default();
        Err(SyncError::Status { status, message })
    }

    async fn get_json<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        let response = self.http.get(format!("{}{path}", self.base)).send().await?;
        Ok(Self::check(response).await?.json().await?)
    }

    async fn post_json<B: serde::Serialize, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T> {
        let response = self
            .http
            .post(format!("{}{path}", self.base))
            .json(body)
            .send()
            .await?;
        Ok(Self::check(response).await?.json().await?)
    }

    async fn post_empty<B: serde::Serialize>(&self, path: &str, body: &B) -> Result<()> {
        let response = self
            .http
            .post(format!("{}{path}", self.base))
            .json(body)
            .send()
            .await?;
        Self::check(response).await?;
        Ok(())
    }

    /// `GET /v1/hello`.
    ///
    /// # Errors
    ///
    /// [`SyncError`] on network or server failure.
    pub async fn hello(&self) -> Result<Hello> {
        self.get_json("/v1/hello").await
    }

    /// Reports foreground presence to the paired desktop.
    ///
    /// # Errors
    ///
    /// [`SyncError`] on network failure or if the phone is not paired.
    pub async fn ping_device(&self) -> Result<()> {
        let response = self
            .http
            .get(format!("{}/v1/device/status", self.base))
            .send()
            .await?;
        Self::check(response).await?;
        Ok(())
    }

    /// Reports presence and reads a pending desktop sync request.
    ///
    /// # Errors
    ///
    /// [`SyncError`] on network failure or if the device was forgotten.
    pub async fn poll_device(&self, allow_auto: bool) -> Result<DeviceStatus> {
        // Legacy desktops returned only a presence acknowledgement.
        let response = Self::check(
            self.http
                .get(format!(
                    "{}/v1/device/status?allow_auto={allow_auto}",
                    self.base
                ))
                .send()
                .await?,
        )
        .await?;
        if response.status() == StatusCode::NO_CONTENT {
            return Ok(DeviceStatus { start_sync: None });
        }
        Ok(response.json().await?)
    }

    /// The HTTP version negotiated with the desktop (expected: HTTP/2), for diagnostics.
    ///
    /// # Errors
    ///
    /// [`SyncError`] on network or server failure.
    pub async fn negotiated_version(&self) -> Result<reqwest::Version> {
        let response = self
            .http
            .get(format!("{}/v1/hello", self.base))
            .send()
            .await?;
        Ok(Self::check(response).await?.version())
    }

    /// `POST /v1/pair` with the QR code's token.
    ///
    /// # Errors
    ///
    /// [`SyncError::Status`] with 401 if the code is wrong, used or expired.
    pub async fn pair(&self, request: &PairRequest) -> Result<PairResponse> {
        self.post_json("/v1/pair", request).await
    }

    /// `POST /v1/sync/begin`.
    ///
    /// # Errors
    ///
    /// [`SyncError`] on network or server failure (401 if no longer paired).
    pub async fn begin(&self, request: &BeginRequest) -> Result<BeginResponse> {
        self.post_json("/v1/sync/begin", request).await
    }

    /// Releases an incomplete session when the phone stops syncing.
    ///
    /// # Errors
    ///
    /// [`SyncError`] on network or server failure.
    pub async fn end_session(&self, session: &str) -> Result<()> {
        let response = self
            .http
            .delete(format!("{}/v1/sync/{session}", self.base))
            .send()
            .await?;
        Self::check(response).await?;
        Ok(())
    }

    /// Gets the playlist snapshot frozen into this plan. No snapshot means
    /// local playlists stay unchanged, including when talking to an old desktop.
    ///
    /// # Errors
    ///
    /// [`SyncError`] on network or server failure other than an unsupported route.
    pub async fn playlists(&self, session: &str) -> Result<Option<Vec<WirePlaylist>>> {
        match self
            .get_json(&format!("/v1/sync/{session}/playlists"))
            .await
        {
            Err(SyncError::Status {
                status: StatusCode::NOT_FOUND,
                ..
            }) => Ok(None),
            result => result,
        }
    }

    /// `PUT /v1/sync/{session}/have` with the phone's tracks.
    ///
    /// # Errors
    ///
    /// [`SyncError`] on network or server failure.
    pub async fn put_have(&self, session: &str, entries: &[HaveEntry]) -> Result<()> {
        let body = zstd::encode_all(&have::encode(entries)[..], 3)?;
        let response = self
            .http
            .put(format!("{}/v1/sync/{session}/have", self.base))
            .header(header::CONTENT_TYPE, "application/vnd.mytunes.have.v1+zstd")
            .body(body)
            .send()
            .await?;
        Self::check(response).await?;
        Ok(())
    }

    /// `POST /v1/sync/{session}/events`, in chunks of 5,000. Returns acknowledged ids.
    ///
    /// # Errors
    ///
    /// [`SyncError`] on network or server failure.
    pub async fn send_events(&self, session: &str, events: &[WireEvent]) -> Result<Vec<Uuid>> {
        let mut acked = Vec::new();
        for chunk in events.chunks(5_000) {
            let response: EventsResponse = self
                .post_json(
                    &format!("/v1/sync/{session}/events"),
                    &EventsRequest {
                        events: chunk.to_vec(),
                    },
                )
                .await?;
            acked.extend(response.acked);
        }
        Ok(acked)
    }

    /// `GET /v1/sync/{session}/plan`.
    ///
    /// # Errors
    ///
    /// [`SyncError`] on network or server failure.
    pub async fn plan(&self, session: &str) -> Result<PlanResponse> {
        self.get_json(&format!("/v1/sync/{session}/plan")).await
    }

    /// One metadata page as device `tracks` rows.
    ///
    /// # Errors
    ///
    /// [`SyncError::Malformed`] if the page isn't zstd NDJSON.
    pub async fn metadata_page(&self, session: &str, page: u32) -> Result<Vec<serde_json::Value>> {
        let response = self
            .http
            .get(format!(
                "{}/v1/sync/{session}/metadata?page={page}",
                self.base
            ))
            .send()
            .await?;
        let bytes = Self::check(response).await?.bytes().await?;
        let ndjson =
            zstd::decode_all(&bytes[..]).map_err(|e| SyncError::Malformed(e.to_string()))?;
        ndjson
            .split(|b| *b == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| {
                serde_json::from_slice(line).map_err(|e| SyncError::Malformed(e.to_string()))
            })
            .collect()
    }

    /// Thumbnails for one batch: `(artwork id, size class 3 or 6, JPEG)`.
    ///
    /// # Errors
    ///
    /// [`SyncError::Malformed`] if the frames are truncated.
    pub async fn artwork(&self, session: &str, batch: u32) -> Result<Vec<(String, u8, Vec<u8>)>> {
        let response = self
            .http
            .get(format!("{}/v1/sync/{session}/artwork/{batch}", self.base))
            .send()
            .await?;
        let bytes = Self::check(response).await?.bytes().await?;
        parse_artwork_frames(&bytes)
    }

    /// Fetch new thumbnail pairs for retained tracks, without downloading audio.
    pub async fn artwork_by_id(
        &self,
        session: &str,
        ids: &[String],
    ) -> Result<Vec<(String, u8, Vec<u8>)>> {
        let response = self
            .http
            .post(format!("{}/v1/sync/{session}/artwork", self.base))
            .json(ids)
            .send()
            .await?;
        parse_artwork_frames(&Self::check(response).await?.bytes().await?)
    }

    /// `POST /v1/sync/{session}/progress`.
    ///
    /// # Errors
    ///
    /// [`SyncError`] on network or server failure.
    pub async fn progress(&self, session: &str, plan_id: Uuid, batches: Vec<u32>) -> Result<()> {
        self.post_empty(
            &format!("/v1/sync/{session}/progress"),
            &ProgressRequest { plan_id, batches },
        )
        .await
    }

    /// `POST /v1/sync/{session}/commit`.
    ///
    /// # Errors
    ///
    /// [`SyncError`] on network or server failure.
    pub async fn commit(&self, session: &str, plan_id: Uuid) -> Result<()> {
        self.post_empty(
            &format!("/v1/sync/{session}/commit"),
            &CommitRequest { plan_id },
        )
        .await
    }

    /// Downloads one file into `root`, resuming `<rel_path>.part` if present,
    /// verifying blake3 and renaming into place. Returns the final path.
    ///
    /// # Errors
    ///
    /// [`SyncError::UnsafePath`], [`SyncError::Digest`], or a network/storage error.
    pub async fn download(&self, root: &Path, file: &WireFile) -> Result<PathBuf> {
        Ok(self.download_counted(root, file).await?.0)
    }

    /// Like [`SyncClient::download`], also returning how many bytes came over
    /// the network (0 when an already verified file was reused).
    ///
    /// # Errors
    ///
    /// As for [`SyncClient::download`].
    pub async fn download_counted(&self, root: &Path, file: &WireFile) -> Result<(PathBuf, u64)> {
        let (path, timing) = self.download_timed(root, file).await?;
        Ok((path, timing.bytes))
    }

    /// [`SyncClient::download_counted`], also timing each step (for the
    /// transfer benchmark, ET0).
    ///
    /// # Errors
    ///
    /// As [`SyncClient::download`].
    pub async fn download_timed(
        &self,
        root: &Path,
        file: &WireFile,
    ) -> Result<(PathBuf, FileTiming)> {
        self.download_in_session(root, file, None).await
    }

    async fn download_in_session(
        &self,
        root: &Path,
        file: &WireFile,
        session: Option<&str>,
    ) -> Result<(PathBuf, FileTiming)> {
        let mut timing = FileTiming::default();
        let mut fetched = 0u64;
        let relative = safe_rel_path(&file.rel_path, &file.hash)?;
        let destination = root.join(&relative);
        if let Some(dir) = destination.parent() {
            tokio::fs::create_dir_all(dir).await?;
        }
        if tokio::fs::metadata(&destination)
            .await
            .is_ok_and(|m| m.len() == file.size)
            && hash_file(&destination).await? == file.hash
        {
            return Ok((destination, timing));
        }
        let part = part_path(&destination);
        if let Some(dir) = part.parent() {
            tokio::fs::create_dir_all(dir).await?;
        }
        // Existing installs can have an interrupted download by the final
        // path. Move it to the new staging directory without fetching it again.
        let legacy = append_part_extension(&destination);
        if legacy != part
            && !tokio::fs::try_exists(&part).await?
            && tokio::fs::try_exists(&legacy).await?
        {
            tokio::fs::rename(&legacy, &part).await?;
        }
        let mut offset = tokio::fs::metadata(&part).await.map_or(0, |m| m.len());
        if offset > file.size {
            tokio::fs::remove_file(&part).await?;
            offset = 0;
        }
        if offset < file.size {
            let mut request = self.http.get(format!(
                "{}/v1/files/{}/{}",
                self.base, file.track, file.rev
            ));
            if let Some(session) = session {
                request = request.header(SYNC_SESSION_HEADER, session);
            }
            if offset > 0 {
                request = request.header(header::RANGE, format!("bytes={offset}-"));
            }
            let started = Instant::now();
            let mut response = Self::check(request.send().await?).await?;
            timing.first_byte = started.elapsed();
            let mut out = if offset > 0 && response.status() == StatusCode::PARTIAL_CONTENT {
                tokio::fs::OpenOptions::new()
                    .append(true)
                    .open(&part)
                    .await?
            } else {
                tokio::fs::File::create(&part).await?
            };
            let body = Instant::now();
            while let Some(chunk) = response.chunk().await? {
                let write = Instant::now();
                out.write_all(&chunk).await?;
                crash_checkpoint("download-partial");
                timing.write += write.elapsed();
                fetched += chunk.len() as u64;
            }
            timing.body = body.elapsed();
            let sync = Instant::now();
            out.sync_all().await?;
            crash_checkpoint("download-synced");
            timing.fsync = sync.elapsed();
        }
        let verify = Instant::now();
        let digest = hash_file(&part).await?;
        timing.verify = verify.elapsed();
        timing.bytes = fetched;
        if digest != file.hash {
            let _ = tokio::fs::remove_file(&part).await;
            return Err(SyncError::Digest(file.rel_path.clone()));
        }
        crash_checkpoint("download-verified");
        tokio::fs::rename(&part, &destination).await?;
        crash_checkpoint("download-renamed");
        Ok((destination, timing))
    }
}

/// Where one file download spent its time (ET0).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FileTiming {
    /// Bytes that came over the network.
    pub bytes: u64,
    /// Request sent to response headers.
    pub first_byte: Duration,
    /// Response headers to the last body byte (includes `write`).
    pub body: Duration,
    /// Writing body bytes to the partial file.
    pub write: Duration,
    /// `fsync` of the finished file.
    pub fsync: Duration,
    /// Reading the file back to check its blake3 digest.
    pub verify: Duration,
}

/// Where a partial download of a library file is kept, under `tmp/sync`.
/// Older adjacent parts are adopted on the next download.
pub fn part_path(destination: &Path) -> PathBuf {
    if let Some(prefix) = destination.parent()
        && let Some(music) = prefix.parent()
        && music.file_name().is_some_and(|name| name == "music")
        && let (Some(root), Some(prefix), Some(file)) =
            (music.parent(), prefix.file_name(), destination.file_name())
    {
        return append_part_extension(&root.join("tmp/sync").join(prefix).join(file));
    }
    append_part_extension(destination)
}

fn append_part_extension(destination: &Path) -> PathBuf {
    let mut name = destination.as_os_str().to_owned();
    name.push(".part");
    PathBuf::from(name)
}

/// Accepts only `music/<2 hex>/<64 hex>.<1-8 alphanumerics>`, matching the
/// file's digest, so a server can never write outside the library folder.
///
/// # Errors
///
/// [`SyncError::UnsafePath`] for anything else.
pub fn safe_rel_path(rel_path: &str, hash: &str) -> Result<PathBuf> {
    let unsafe_path = || SyncError::UnsafePath(rel_path.to_owned());
    let path = Path::new(rel_path);
    if path
        .components()
        .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(unsafe_path());
    }
    let parts: Vec<&str> = rel_path.split('/').collect();
    let [music, prefix, name] = parts.as_slice() else {
        return Err(unsafe_path());
    };
    let (stem, extension) = name.rsplit_once('.').ok_or_else(unsafe_path)?;
    let hex = |s: &str| {
        s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    };
    let ok = *music == "music"
        && prefix.len() == 2
        && hex(prefix)
        && stem.len() == 64
        && hex(stem)
        && stem == hash
        && stem.starts_with(*prefix)
        && (1..=8).contains(&extension.len())
        && extension.bytes().all(|b| b.is_ascii_alphanumeric());
    if ok {
        Ok(path.to_path_buf())
    } else {
        Err(unsafe_path())
    }
}

async fn hash_file(path: &Path) -> Result<String> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || -> std::io::Result<String> {
        let mut hasher = blake3::Hasher::new();
        hasher.update_reader(std::fs::File::open(path)?)?;
        Ok(hasher.finalize().to_hex().to_string())
    })
    .await
    .map_err(|e| SyncError::Io(std::io::Error::other(e)))?
    .map_err(SyncError::Io)
}

/// Parses the framed artwork body: `id (64) | class (1) | length (u32 BE) | JPEG`.
///
/// # Errors
///
/// [`SyncError::Malformed`] if a frame is truncated.
pub fn parse_artwork_frames(mut bytes: &[u8]) -> Result<Vec<(String, u8, Vec<u8>)>> {
    let mut frames = Vec::new();
    while !bytes.is_empty() {
        if bytes.len() < 69 {
            return Err(SyncError::Malformed("truncated artwork frame".into()));
        }
        let id = String::from_utf8(bytes[..64].to_vec())
            .map_err(|_| SyncError::Malformed("artwork id".into()))?;
        let class = bytes[64];
        let length = u32::from_be_bytes([bytes[65], bytes[66], bytes[67], bytes[68]]) as usize;
        let rest = &bytes[69..];
        if rest.len() < length {
            return Err(SyncError::Malformed("truncated artwork frame".into()));
        }
        frames.push((id, class, rest[..length].to_vec()));
        bytes = &rest[length..];
    }
    Ok(frames)
}

/// Outcome of [`run_plan`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunReport {
    /// Batches published, in plan order.
    pub batches: Vec<u32>,
    /// Bytes in published batches.
    pub bytes: u64,
    /// Bytes that came over the network (files reused from earlier attempts excluded).
    pub downloaded_bytes: u64,
}

/// Artwork frames for one batch: `(artwork id, size class 3 or 6, JPEG)`.
pub type ArtworkFrames = [(String, u8, Vec<u8>)];

/// Downloads every file of `plan` into `root`, at most `concurrency` at a
/// time, in plan order. When all files of a batch are verified, calls
/// `on_batch` (publish it locally) and reports it to the desktop.
///
/// # Errors
///
/// The first download, callback or reporting error. Finished batches stay
/// published; partial files stay for the next attempt.
pub async fn run_plan<F>(
    client: &SyncClient,
    session: &str,
    plan: &PlanResponse,
    root: &Path,
    concurrency: usize,
    mut on_batch: F,
) -> Result<RunReport>
where
    F: FnMut(&WireBatch) -> Result<()>,
{
    let never = AtomicBool::new(false);
    run_plan_with(
        client,
        session,
        plan,
        root,
        concurrency,
        &never,
        |batch, _| on_batch(batch),
    )
    .await
}

/// [`run_plan`] with cancellation, also fetching each batch's artwork before
/// handing it to `on_batch`. Once `cancel` is set no new download starts, the
/// in-flight ones are abandoned (their partial files stay for resumption) and
/// [`SyncError::Cancelled`] is returned.
///
/// # Errors
///
/// [`SyncError::Cancelled`], or the first download, callback or reporting error.
pub async fn run_plan_with<F>(
    client: &SyncClient,
    session: &str,
    plan: &PlanResponse,
    root: &Path,
    concurrency: usize,
    cancel: &AtomicBool,
    mut on_batch: F,
) -> Result<RunReport>
where
    F: FnMut(&WireBatch, &ArtworkFrames) -> Result<()>,
{
    run_plan_controlled(
        client,
        session,
        plan,
        root,
        concurrency,
        cancel,
        |batch, artwork| on_batch(batch, artwork).map(|()| true),
    )
    .await
}

/// Like `run_plan_with`, but a verified batch can be held until the local
/// transaction. A held batch is not acknowledged to the desktop yet.
pub(crate) async fn run_plan_controlled<F>(
    client: &SyncClient,
    session: &str,
    plan: &PlanResponse,
    root: &Path,
    concurrency: usize,
    cancel: &AtomicBool,
    mut on_batch: F,
) -> Result<RunReport>
where
    F: FnMut(&WireBatch, &ArtworkFrames) -> Result<bool>,
{
    let semaphore = Arc::new(tokio::sync::Semaphore::new(concurrency.max(1)));
    let mut state = RunState {
        remaining: plan
            .batches
            .iter()
            .map(|b| (b.batch, b.files.len()))
            .collect(),
        downloaded: 0,
        order: &plan.batches,
        next: 0,
        client,
        session,
        plan_id: plan.plan_id,
        cancel,
    };
    let scoped_session = Arc::<str>::from(session);
    let mut tasks = tokio::task::JoinSet::new();
    let outcome: Result<()> = async {
        for batch in &plan.batches {
            for file in &batch.files {
                if cancel.load(AtomicOrdering::Relaxed) {
                    return Err(SyncError::Cancelled);
                }
                let permit = semaphore
                    .clone()
                    .acquire_owned()
                    .await
                    .map_err(|e| SyncError::Io(std::io::Error::other(e)))?;
                let task_client = client.clone();
                let root = root.to_path_buf();
                let file = file.clone();
                let index = batch.batch;
                let scoped_session = scoped_session.clone();
                tasks.spawn(async move {
                    let result = task_client
                        .download_in_session(&root, &file, Some(&scoped_session))
                        .await
                        .map(|(_, timing)| (index, timing.bytes));
                    drop(permit);
                    result
                });
                // Reap finished downloads as we go, so batches publish early.
                while let Some(done) = tasks.try_join_next() {
                    state.finish(done, &mut on_batch).await?;
                }
            }
        }
        while let Some(done) = tasks.join_next().await {
            if cancel.load(AtomicOrdering::Relaxed) {
                return Err(SyncError::Cancelled);
            }
            state.finish(done, &mut on_batch).await?;
        }
        Ok(())
    }
    .await;
    if outcome.is_err() {
        tasks.abort_all();
    }
    outcome?;
    let done: Vec<&WireBatch> = plan
        .batches
        .iter()
        .filter(|b| state.remaining.get(&b.batch) == Some(&0))
        .collect();
    Ok(RunReport {
        batches: done.iter().map(|b| b.batch).collect(),
        bytes: done.iter().map(|b| b.bytes).sum(),
        downloaded_bytes: state.downloaded,
    })
}

/// One [`run_plan_with`] call: per-batch countdown and the session it reports to.
struct RunState<'a> {
    remaining: HashMap<u32, usize>,
    downloaded: u64,
    order: &'a [WireBatch],
    next: usize,
    client: &'a SyncClient,
    session: &'a str,
    plan_id: Uuid,
    cancel: &'a AtomicBool,
}

impl RunState<'_> {
    /// Accounts for one finished download; publishes its batch when complete.
    async fn finish<F>(
        &mut self,
        done: std::result::Result<Result<(u32, u64)>, tokio::task::JoinError>,
        on_batch: &mut F,
    ) -> Result<()>
    where
        F: FnMut(&WireBatch, &ArtworkFrames) -> Result<bool>,
    {
        let (index, fetched) = done.map_err(|e| SyncError::Io(std::io::Error::other(e)))??;
        self.downloaded += fetched;
        // The one place batches publish, so a cancel can never be overtaken by a
        // download that finished just after it.
        if self.cancel.load(AtomicOrdering::Relaxed) {
            return Err(SyncError::Cancelled);
        }
        let left = self.remaining.entry(index).or_default();
        *left = left.saturating_sub(1);
        while let Some(batch) = self.order.get(self.next) {
            if self.remaining.get(&batch.batch) != Some(&0) {
                break;
            }
            // Downloads overlap, but publish in plan order. A fast later
            // album must not jump ahead of the one the user sees first.
            if self.cancel.load(AtomicOrdering::Relaxed) {
                return Err(SyncError::Cancelled);
            }
            // An artwork request also checks the session for an album whose
            // audio was wholly cached, including albums with no artwork.
            let artwork = self.client.artwork(self.session, batch.batch).await?;
            if self.cancel.load(AtomicOrdering::Relaxed) {
                return Err(SyncError::Cancelled);
            }
            if on_batch(batch, &artwork)? {
                self.client
                    .progress(self.session, self.plan_id, vec![batch.batch])
                    .await?;
            }
            self.next += 1;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_library_layout_paths_are_accepted() {
        let hash = format!("ab{}", "c".repeat(62));
        assert!(safe_rel_path(&format!("music/ab/{hash}.mp3"), &hash).is_ok());
        for bad in [
            format!("music/ab/{hash}.mp3/../../etc/passwd"),
            format!("/music/ab/{hash}.mp3"),
            format!("music/cd/{hash}.mp3"),
            format!("music/ab/{hash}.m p3"),
            format!("other/ab/{hash}.mp3"),
            "music/ab/short.mp3".to_owned(),
        ] {
            assert!(safe_rel_path(&bad, &hash).is_err(), "{bad}");
        }
        assert!(safe_rel_path(&format!("music/ab/{hash}.mp3"), &"d".repeat(64)).is_err());
    }

    #[test]
    fn artwork_frames_round_trip() {
        let id = "a".repeat(64);
        let mut body = Vec::new();
        body.extend_from_slice(id.as_bytes());
        body.push(3);
        body.extend_from_slice(&2u32.to_be_bytes());
        body.extend_from_slice(&[1, 2]);
        assert_eq!(
            parse_artwork_frames(&body).unwrap(),
            vec![(id, 3, vec![1, 2])]
        );
        assert!(parse_artwork_frames(&body[..70]).is_err());
    }
}
