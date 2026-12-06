//! Protocol v1 endpoints (`docs/sync-protocol.md` §3).

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Read;
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Extension, Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use mt_sync_proto::events::{Event, EventKind};
use mt_sync_proto::have::{self, HaveEntry};
use mt_sync_proto::plan::{DeviceInputs, PlanOptions, plan_sync};
use mt_sync_proto::wire::{
    BeginRequest, BeginResponse, CommitRequest, DeviceStatus, EventsRequest, EventsResponse, Hello,
    PairRequest, PairResponse, PlanResponse, ProgressRequest, SYNC_SESSION_HEADER, WireBatch,
    WireFile, WirePlaylist, WireSkipped,
};
use mt_sync_proto::{MIN_SUPPORTED_VERSION, PROTOCOL_VERSION, device_rel_path};
use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::music::{MusicMode, QueueSync};
use crate::progress::{CountingReader, SyncProgress, SyncStage};

use crate::store::{DesktopStore, Device, FileLookup, SyncLibrary};

const SESSION_TTL: Duration = Duration::from_secs(15 * 60);
const PRESENCE_TTL: Duration = Duration::from_secs(60);
const PAIR_ATTEMPTS_PER_MINUTE: usize = 5;
const METADATA_PAGE: usize = 5_000;
const MAX_HAVE_BYTES: usize = 64 * 1024 * 1024;
const MAX_JSON_BYTES: usize = 8 * 1024 * 1024;

/// The connection's TLS client certificate fingerprint and remote address.
#[derive(Debug, Clone, Copy)]
pub struct Peer {
    /// SHA-256 of the client certificate, if one was presented.
    pub fingerprint: Option<[u8; 32]>,
    /// Remote address.
    pub addr: SocketAddr,
}

struct PairingToken {
    token: String,
    expires: Instant,
}

struct StoredPlan {
    id: Uuid,
    response: PlanResponse,
    batch_tracks: Vec<Vec<(String, u32)>>,
    removed: Vec<String>,
    metadata_ids: Vec<String>,
    artwork_ids: HashSet<String>,
    playlists: Option<Vec<WirePlaylist>>,
    rel_paths: HashMap<String, (String, u32, u64)>,
}

struct Session {
    device: Uuid,
    begin: BeginRequest,
    have: Option<Vec<HaveEntry>>,
    plan: Option<Arc<StoredPlan>>,
    last_seen: Instant,
    cancel: CancellationToken,
    desktop_requested: bool,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

#[derive(Default)]
struct Presence {
    devices: HashMap<Uuid, DevicePresence>,
}

struct DevicePresence {
    last_contact: Instant,
    disconnected: bool,
    automatic_seen: bool,
    request: Option<Uuid>,
}

impl Presence {
    fn contact(&mut self, id: Uuid, now: Instant) {
        let active = self.devices.entry(id).or_insert(DevicePresence {
            last_contact: now,
            disconnected: false,
            automatic_seen: false,
            request: None,
        });
        if now.saturating_duration_since(active.last_contact) >= PRESENCE_TTL {
            active.disconnected = false;
            active.automatic_seen = false;
            active.request = None;
        }
        active.last_contact = now;
    }

    fn online(&mut self, now: Instant) -> Vec<Uuid> {
        self.devices
            .retain(|_, device| now.saturating_duration_since(device.last_contact) < PRESENCE_TTL);
        self.devices
            .iter()
            .filter_map(|(&id, device)| (!device.disconnected).then_some(id))
            .collect()
    }
}

/// Shared server state.
pub struct AppState {
    pub(crate) store: Arc<DesktopStore>,
    pub(crate) library_id: Uuid,
    pub(crate) server_name: String,
    pairing: Mutex<Option<PairingToken>>,
    pair_attempts: Mutex<HashMap<IpAddr, VecDeque<Instant>>>,
    sessions: Mutex<HashMap<String, Session>>,
    presence: Mutex<Presence>,
    pub(crate) paired: tokio::sync::broadcast::Sender<Device>,
    pub(crate) progress: tokio::sync::watch::Sender<Option<SyncProgress>>,
    pub(crate) file_requests: AtomicU64,
}

impl AppState {
    pub(crate) fn new(store: Arc<DesktopStore>, library_id: Uuid, server_name: String) -> Self {
        Self {
            store,
            library_id,
            server_name,
            pairing: Mutex::new(None),
            pair_attempts: Mutex::new(HashMap::new()),
            sessions: Mutex::new(HashMap::new()),
            presence: Mutex::default(),
            paired: tokio::sync::broadcast::channel(8).0,
            progress: tokio::sync::watch::channel(None).0,
            file_requests: AtomicU64::new(0),
        }
    }

    pub(crate) fn online_devices(&self) -> Vec<Uuid> {
        lock(&self.presence).online(Instant::now())
    }

    pub(crate) fn queue_sync(&self, id: Uuid) -> Result<QueueSync, crate::store::StoreError> {
        let (_, estimate) = self.store.estimate_music(id)?;
        if estimate.is_some_and(|estimate| estimate.extra_bytes > 0) {
            return Ok(QueueSync::OverCapacity);
        }
        let sessions = lock(&self.sessions);
        if sessions
            .values()
            .any(|s| s.device == id && s.last_seen.elapsed() < SESSION_TTL)
        {
            return Ok(QueueSync::Busy);
        }
        let mut presence = lock(&self.presence);
        let Some(phone) = presence
            .devices
            .get_mut(&id)
            .filter(|p| !p.disconnected && p.last_contact.elapsed() < PRESENCE_TTL)
        else {
            return Ok(QueueSync::Offline);
        };
        phone.request = Some(Uuid::new_v4());
        Ok(QueueSync::Queued)
    }

    pub(crate) fn disconnect(&self, id: Uuid) {
        let mut sessions = lock(&self.sessions);
        sessions.retain(|_, session| session.device != id);
        lock(&self.presence).devices.insert(
            id,
            DevicePresence {
                last_contact: Instant::now(),
                disconnected: true,
                automatic_seen: true,
                request: None,
            },
        );
        self.update_progress(id, |progress| {
            if progress.stage != SyncStage::Complete {
                progress.stage = SyncStage::Disconnected;
                progress.current_title = None;
                progress.current_artist = None;
            }
        });
    }

    pub(crate) fn record_bytes(
        &self,
        id: Uuid,
        session: &str,
        update: impl FnOnce(&mut SyncProgress),
    ) {
        let mut sessions = lock(&self.sessions);
        if let Some(current) = sessions.get_mut(session) {
            current.last_seen = Instant::now();
            lock(&self.presence).contact(id, current.last_seen);
            self.update_progress(id, update);
        }
    }

    /// The plan is known: fill in the totals and start copying.
    fn plan_progress(&self, device: Uuid, plan: &PlanResponse) {
        self.update_progress(device, |p| {
            if p.stage == SyncStage::Preparing {
                p.stage = SyncStage::Copying;
                p.files_total = plan.batches.iter().map(|b| b.files.len() as u64).sum();
                p.bytes_total = plan.bytes_to_add;
                p.albums_total = plan.batches.len() as u64;
                p.removed = plan.remove.len() as u64;
            }
        });
    }

    /// Changes the progress of `device`'s sync, if it is the one shown.
    pub(crate) fn update_progress(&self, device: Uuid, change: impl FnOnce(&mut SyncProgress)) {
        self.progress.send_if_modified(|progress| match progress {
            Some(progress) if progress.device_id == device => {
                change(progress);
                progress.updated_ms = now_ms();
                true
            }
            _ => false,
        });
    }

    /// Opens a pairing window: a new single-use token, valid for `ttl`.
    pub(crate) fn new_pairing_token(&self, ttl: Duration) -> String {
        let mut bytes = [0u8; 16];
        bytes.copy_from_slice(Uuid::new_v4().as_bytes());
        let token = data_encoding::BASE32_NOPAD.encode(&bytes);
        *lock(&self.pairing) = Some(PairingToken {
            token: token.clone(),
            expires: Instant::now() + ttl,
        });
        token
    }

    /// Closes the pairing window.
    pub(crate) fn cancel_pairing(&self) {
        *lock(&self.pairing) = None;
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// An HTTP error with a status and a short reason.
#[derive(Debug)]
pub struct ApiError(StatusCode, &'static str);

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, self.1).into_response()
    }
}

impl From<crate::store::StoreError> for ApiError {
    fn from(_: crate::store::StoreError) -> Self {
        ApiError(StatusCode::INTERNAL_SERVER_ERROR, "library error")
    }
}

type ApiResult<T> = Result<T, ApiError>;

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> ApiResult<T> + Send + 'static,
) -> ApiResult<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "worker failed"))?
}

/// Builds the router.
pub(crate) fn router(state: Arc<AppState>) -> Router {
    let authed = Router::new()
        .route("/v1/device/status", get(device_status))
        .route("/v1/sync/begin", post(begin))
        .route("/v1/sync/{session}", delete(end_session))
        .route(
            "/v1/sync/{session}/have",
            put(put_have).layer(DefaultBodyLimit::max(MAX_HAVE_BYTES)),
        )
        .route("/v1/sync/{session}/events", post(events))
        .route("/v1/sync/{session}/plan", get(plan))
        .route("/v1/sync/{session}/playlists", get(playlists))
        .route("/v1/sync/{session}/metadata", get(metadata))
        .route("/v1/sync/{session}/artwork/{batch}", get(artwork))
        .route("/v1/sync/{session}/artwork", post(artwork_by_id))
        .route("/v1/sync/{session}/progress", post(progress))
        .route("/v1/sync/{session}/commit", post(commit))
        .route("/v1/files/{track}/{rev}", get(file))
        .route_layer(middleware::from_fn_with_state(state.clone(), authorize));
    Router::new()
        .route("/v1/hello", get(hello))
        .route("/v1/pair", post(pair))
        .merge(authed)
        .layer(DefaultBodyLimit::max(MAX_JSON_BYTES))
        .with_state(state)
}

async fn authorize(
    State(state): State<Arc<AppState>>,
    Extension(peer): Extension<Peer>,
    mut request: Request,
    next: Next,
) -> Response {
    let Some(fingerprint) = peer.fingerprint else {
        return ApiError(StatusCode::UNAUTHORIZED, "client certificate required").into_response();
    };
    let store = state.store.clone();
    match blocking(move || Ok(store.device_by_fingerprint(&fingerprint)?)).await {
        Ok(Some(device)) => {
            lock(&state.presence).contact(device.id, Instant::now());
            request.extensions_mut().insert(device);
            next.run(request).await
        }
        Ok(None) => ApiError(StatusCode::UNAUTHORIZED, "unknown device").into_response(),
        Err(error) => error.into_response(),
    }
}

#[derive(Deserialize)]
struct StatusQuery {
    #[serde(default)]
    allow_auto: bool,
}

async fn device_status(
    State(state): State<Arc<AppState>>,
    Extension(device): Extension<Device>,
    Query(query): Query<StatusQuery>,
) -> ApiResult<Json<DeviceStatus>> {
    let result = |start_sync| Ok(Json(DeviceStatus { start_sync }));
    {
        let presence = lock(&state.presence);
        let Some(phone) = presence.devices.get(&device.id) else {
            return result(None);
        };
        if phone.disconnected {
            return result(None);
        }
        if phone.request.is_some() || !query.allow_auto || phone.automatic_seen {
            return result(phone.request);
        }
    }
    let store = state.store.clone();
    let id = device.id;
    // Avoid reading the whole library if this phone has opted out.
    let ready = blocking(move || {
        let settings = store.music_settings(id)?;
        if !settings.auto_sync || settings.mode == MusicMode::Manual {
            return Ok(false);
        }
        let (_, estimate) = store.estimate_music(id)?;
        Ok(estimate.is_none_or(|estimate| estimate.extra_bytes == 0))
    })
    .await?;
    let sessions = lock(&state.sessions);
    let mut presence = lock(&state.presence);
    let Some(phone) = presence.devices.get_mut(&id).filter(|p| !p.disconnected) else {
        return result(None);
    };
    if !phone.automatic_seen && phone.request.is_none() {
        phone.automatic_seen = true;
        if ready
            && !sessions
                .values()
                .any(|s| s.device == id && s.last_seen.elapsed() < SESSION_TTL)
        {
            phone.request = Some(Uuid::new_v4());
        }
    }
    result(phone.request)
}

async fn hello(State(state): State<Arc<AppState>>) -> Json<Hello> {
    Json(Hello {
        protocol: PROTOCOL_VERSION,
        min_supported: MIN_SUPPORTED_VERSION,
        library_id: state.library_id,
        server_name: state.server_name.clone(),
    })
}

fn record_pair_attempt(state: &AppState, addr: IpAddr) -> ApiResult<()> {
    let mut attempts = lock(&state.pair_attempts);
    let now = Instant::now();
    attempts.retain(|_, window| {
        while window
            .front()
            .is_some_and(|t| now.duration_since(*t) >= Duration::from_secs(60))
        {
            window.pop_front();
        }
        !window.is_empty()
    });
    let window = attempts.entry(addr).or_default();
    if window.len() >= PAIR_ATTEMPTS_PER_MINUTE {
        return Err(ApiError(
            StatusCode::TOO_MANY_REQUESTS,
            "too many pairing attempts",
        ));
    }
    window.push_back(now);
    Ok(())
}

fn invalid_pairing() -> ApiError {
    ApiError(StatusCode::UNAUTHORIZED, "invalid or expired pairing code")
}

fn register_pair(
    state: &AppState,
    request: &PairRequest,
    fingerprint: &[u8; 32],
) -> ApiResult<PairResponse> {
    if request.platform != "ios" && request.platform != "android" {
        return Err(ApiError(StatusCode::BAD_REQUEST, "unknown platform"));
    }
    let id = state
        .store
        .register_device(request, fingerprint, now_ms())?;
    let _ = state.paired.send(Device {
        id,
        name: request.device_name.clone(),
    });
    Ok(PairResponse {
        library_id: state.library_id,
        server_name: state.server_name.clone(),
        device_id: Some(id),
    })
}

async fn pair(
    State(state): State<Arc<AppState>>,
    Extension(peer): Extension<Peer>,
    Json(request): Json<PairRequest>,
) -> ApiResult<Json<PairResponse>> {
    record_pair_attempt(&state, peer.addr.ip())?;
    let fingerprint = peer.fingerprint.ok_or(ApiError(
        StatusCode::BAD_REQUEST,
        "client certificate required",
    ))?;
    Ok(Json(
        blocking(move || {
            // Cancel races against the entire validate-and-register operation.
            let mut pairing = lock(&state.pairing);
            if !pairing.as_ref().is_some_and(|window| {
                window.expires > Instant::now()
                    && constant_time_eq(window.token.as_bytes(), request.token.as_bytes())
            }) {
                return Err(invalid_pairing());
            }
            *pairing = None;
            register_pair(&state, &request, &fingerprint)
        })
        .await?,
    ))
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

fn with_session<T>(
    state: &AppState,
    id: &str,
    device: &Device,
    f: impl FnOnce(&mut Session) -> ApiResult<T>,
) -> ApiResult<T> {
    let mut sessions = lock(&state.sessions);
    sessions.retain(|_, s| s.last_seen.elapsed() < SESSION_TTL);
    let session = sessions
        .get_mut(id)
        .ok_or(ApiError(StatusCode::GONE, "session expired or unknown"))?;
    if session.device != device.id {
        return Err(ApiError(
            StatusCode::NOT_FOUND,
            "session expired or unknown",
        ));
    }
    session.last_seen = Instant::now();
    f(session)
}

async fn begin(
    State(state): State<Arc<AppState>>,
    Extension(device): Extension<Device>,
    Json(request): Json<BeginRequest>,
) -> ApiResult<Json<BeginResponse>> {
    if request.device_id != device.id {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "device id does not match the certificate",
        ));
    }
    if request.schema_v != 1 {
        return Err(ApiError(
            StatusCode::UPGRADE_REQUIRED,
            "unsupported device schema",
        ));
    }
    if request.capacity_bytes > i64::MAX as u64 || request.free_bytes > request.capacity_bytes {
        return Err(ApiError(StatusCode::BAD_REQUEST, "invalid storage report"));
    }
    let store = state.store.clone();
    let device_id = device.id;
    let capacity = request.capacity_bytes;
    let free = request.free_bytes;
    // Volume free space and the media index aren't sampled atomically. Do
    // not let a stale audio total exceed the volume's observed used space.
    let audio = request
        .audio_bytes
        .map(|bytes| bytes.min(capacity - free) as i64);
    let reserve = i64::try_from(request.reserve_bytes).unwrap_or(i64::MAX);
    blocking(move || {
        Ok(store.report_storage(device_id, capacity as i64, free as i64, audio, reserve)?)
    })
    .await?;
    let id = Uuid::new_v4().simple().to_string();
    let mut sessions = lock(&state.sessions);
    sessions.retain(|_, s| s.device != device.id && s.last_seen.elapsed() < SESSION_TTL);
    let mut presence = lock(&state.presence);
    let desktop_requested = presence
        .devices
        .get(&device.id)
        .is_some_and(|p| p.request.is_some());
    sessions.insert(
        id.clone(),
        Session {
            device: device.id,
            begin: request,
            have: None,
            plan: None,
            last_seen: Instant::now(),
            cancel: CancellationToken::new(),
            desktop_requested,
        },
    );
    presence.devices.insert(
        device.id,
        DevicePresence {
            last_contact: Instant::now(),
            disconnected: false,
            automatic_seen: true,
            request: None,
        },
    );
    drop(presence);
    state.progress.send_replace(Some(SyncProgress::preparing(
        device.id,
        device.name.clone(),
        now_ms(),
    )));
    drop(sessions);
    Ok(Json(BeginResponse {
        session: id,
        expires_in: SESSION_TTL.as_secs() as u32,
    }))
}

async fn end_session(
    State(state): State<Arc<AppState>>,
    Extension(device): Extension<Device>,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let mut sessions = lock(&state.sessions);
    if let Some(session) = sessions.get(&id) {
        if session.device != device.id {
            return Err(ApiError(StatusCode::NOT_FOUND, "unknown session"));
        }
        sessions.remove(&id);
        state.update_progress(device.id, |progress| {
            progress.stage = SyncStage::Stopped;
            progress.current_title = None;
            progress.current_artist = None;
        });
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn put_have(
    State(state): State<Arc<AppState>>,
    Extension(device): Extension<Device>,
    Path(session): Path<String>,
    body: Bytes,
) -> ApiResult<StatusCode> {
    let entries = blocking(move || {
        let mut raw = Vec::new();
        zstd::stream::read::Decoder::new(&body[..])
            .map_err(|_| ApiError(StatusCode::BAD_REQUEST, "have-list is not zstd"))?
            .take(MAX_HAVE_BYTES as u64 + 1)
            .read_to_end(&mut raw)
            .map_err(|_| ApiError(StatusCode::BAD_REQUEST, "have-list is not zstd"))?;
        if raw.len() > MAX_HAVE_BYTES {
            return Err(ApiError(
                StatusCode::PAYLOAD_TOO_LARGE,
                "have-list too large",
            ));
        }
        have::decode(&raw).map_err(|_| ApiError(StatusCode::BAD_REQUEST, "have-list is malformed"))
    })
    .await?;
    with_session(&state, &session, &device, |s| {
        s.have = Some(entries);
        s.plan = None;
        Ok(StatusCode::NO_CONTENT)
    })
}

fn event_from_wire(event: &mt_sync_proto::wire::WireEvent) -> Option<Event> {
    let track = event.payload.track.map(|t| *t.as_bytes());
    let kind = match event.kind.as_str() {
        "play" => EventKind::Play { track: track? },
        "skip" => EventKind::Skip { track: track? },
        "rating" => EventKind::Rating {
            track: track?,
            rating: event.payload.rating?,
        },
        "otg" => EventKind::OnTheGo {
            otg_id: *event.payload.otg_id?.as_bytes(),
            tracks: event
                .payload
                .tracks
                .as_ref()?
                .iter()
                .map(|t| *t.as_bytes())
                .collect(),
        },
        _ => return None,
    };
    Some(Event {
        id: *event.event_id.as_bytes(),
        ts: event.ts,
        kind,
    })
}

async fn events(
    State(state): State<Arc<AppState>>,
    Extension(device): Extension<Device>,
    Path(session): Path<String>,
    Json(request): Json<EventsRequest>,
) -> ApiResult<Json<EventsResponse>> {
    if request.events.len() > 5_000 {
        return Err(ApiError(
            StatusCode::PAYLOAD_TOO_LARGE,
            "at most 5000 events per request",
        ));
    }
    with_session(&state, &session, &device, |_| Ok(()))?;
    // Malformed events are acknowledged and dropped, so the phone doesn't resend them forever.
    let mut acked: Vec<Uuid> = Vec::new();
    let parsed: Vec<Event> = request
        .events
        .iter()
        .filter_map(|e| {
            let parsed = event_from_wire(e);
            if parsed.is_none() {
                acked.push(e.event_id);
            }
            parsed
        })
        .collect();
    let store = state.store.clone();
    let device_id = device.id;
    let report = blocking(move || Ok(store.apply_events(device_id, &parsed)?)).await?;
    acked.extend(report.acked.iter().map(|id| Uuid::from_bytes(*id)));
    Ok(Json(EventsResponse { acked }))
}

fn build_plan(
    store: &DesktopStore,
    device: Uuid,
    begin: &BeginRequest,
    have: &[HaveEntry],
    desktop_requested: bool,
) -> ApiResult<StoredPlan> {
    let SyncLibrary {
        settings,
        tracks: rows,
        mut playlists,
        manual_managed,
    } = store.library(device)?;
    let library: Vec<_> = rows.iter().map(|r| r.track.clone()).collect();
    let inputs = DeviceInputs {
        have: have.to_vec(),
        free_bytes: begin.free_bytes,
        reserve_bytes: settings.reserve(begin.reserve_bytes),
    };
    let mut plan = plan_sync(&library, &inputs, PlanOptions::default());
    if let Some(managed) = manual_managed {
        plan.remove.retain(|id| managed.contains(id));
    }
    if desktop_requested
        && plan
            .skipped
            .iter()
            .any(|item| item.reason == mt_sync_proto::plan::SkipReason::OverBudget)
    {
        return Err(ApiError(
            StatusCode::INSUFFICIENT_STORAGE,
            "the selection no longer fits",
        ));
    }
    let by_key: HashMap<_, _> = rows.iter().map(|r| (r.track.track, r)).collect();

    let mut rel_paths: HashMap<String, (String, u32, u64)> = HashMap::new();
    let mut batches = Vec::with_capacity(plan.batches.len());
    let mut batch_tracks = Vec::with_capacity(plan.batches.len());
    for batch in &plan.batches {
        let mut files = Vec::with_capacity(batch.files.len());
        let mut tracks = Vec::with_capacity(batch.files.len());
        let mut artwork: Vec<String> = Vec::new();
        for planned in &batch.files {
            let Some(row) = by_key.get(&planned.track) else {
                continue;
            };
            let rel_path = device_rel_path(&row.hash_hex, &row.extension);
            rel_paths.insert(
                row.id.clone(),
                (rel_path.clone(), planned.file_rev, planned.size),
            );
            if let Some(art) = &row.artwork_id
                && !artwork.contains(art)
            {
                artwork.push(art.clone());
            }
            tracks.push((row.id.clone(), planned.file_rev));
            files.push(WireFile {
                track: Uuid::from_bytes(planned.track),
                rev: planned.file_rev,
                size: planned.size,
                hash: row.hash_hex.clone(),
                rel_path,
            });
        }
        batch_tracks.push(tracks);
        batches.push(WireBatch {
            batch: batch.index,
            key: data_encoding::HEXLOWER
                .encode(&blake3::hash(batch.album_key.as_bytes()).as_bytes()[..8]),
            bytes: batch.bytes,
            artwork,
            files,
        });
    }
    // Metadata covers every track the phone will hold: kept ones plus additions.
    let removed: HashSet<_> = plan.remove.iter().copied().collect();
    for entry in have {
        if removed.contains(&entry.track) {
            continue;
        }
        if let Some(row) = by_key.get(&entry.track) {
            rel_paths.insert(
                row.id.clone(),
                (
                    device_rel_path(&row.hash_hex, &row.extension),
                    entry.file_rev,
                    row.track.size,
                ),
            );
        }
    }
    if let Some(playlists) = &mut playlists {
        let visible = have
            .iter()
            .filter(|h| !removed.contains(&h.track))
            .map(|h| h.track)
            .chain(
                plan.batches
                    .iter()
                    .flat_map(|b| b.files.iter().map(|f| f.track)),
            )
            .collect::<HashSet<_>>();
        for playlist in playlists {
            playlist.tracks.retain(|id| visible.contains(id.as_bytes()));
        }
    }
    let mut metadata_ids: Vec<String> = rel_paths.keys().cloned().collect();
    metadata_ids.sort();
    let artwork_ids = rows
        .iter()
        .filter(|row| rel_paths.contains_key(&row.id))
        .filter_map(|row| row.artwork_id.clone())
        .collect();
    let id = Uuid::new_v4();
    let response = PlanResponse {
        plan_id: id,
        bytes_to_add: plan.bytes_to_add,
        budget_bytes: plan.budget_bytes,
        remove: plan.remove.iter().map(|k| Uuid::from_bytes(*k)).collect(),
        metadata_pages: metadata_ids.len().div_ceil(METADATA_PAGE) as u32,
        artwork_by_id: true,
        batches,
        skipped: plan
            .skipped
            .iter()
            .map(|s| WireSkipped {
                track: Uuid::from_bytes(s.track),
                reason: <&str>::from(s.reason).to_owned(),
            })
            .collect(),
    };
    Ok(StoredPlan {
        id,
        response,
        batch_tracks,
        removed: plan
            .remove
            .iter()
            .map(|k| Uuid::from_bytes(*k).to_string())
            .collect(),
        metadata_ids,
        artwork_ids,
        playlists,
        rel_paths,
    })
}

async fn plan(
    State(state): State<Arc<AppState>>,
    Extension(device): Extension<Device>,
    Path(session): Path<String>,
) -> ApiResult<Json<PlanResponse>> {
    let (begin, have, existing, desktop_requested) =
        with_session(&state, &session, &device, |s| {
            let have = s.have.clone().ok_or(ApiError(
                StatusCode::BAD_REQUEST,
                "send the have-list first",
            ))?;
            if let Some(plan) = &s.plan {
                state.plan_progress(device.id, &plan.response);
            }
            Ok((s.begin.clone(), have, s.plan.clone(), s.desktop_requested))
        })?;
    if let Some(plan) = existing {
        return Ok(Json(plan.response.clone()));
    }
    let store = state.store.clone();
    let device_id = device.id;
    let built = Arc::new(
        blocking(move || build_plan(&store, device_id, &begin, &have, desktop_requested)).await?,
    );
    let response = built.response.clone();
    with_session(&state, &session, &device, |s| {
        s.plan = Some(built);
        state.plan_progress(device.id, &response);
        Ok(())
    })?;
    Ok(Json(response))
}

fn session_plan(state: &AppState, session: &str, device: &Device) -> ApiResult<Arc<StoredPlan>> {
    with_session(state, session, device, |s| {
        s.plan
            .clone()
            .ok_or(ApiError(StatusCode::BAD_REQUEST, "request the plan first"))
    })
}

async fn playlists(
    State(state): State<Arc<AppState>>,
    Extension(device): Extension<Device>,
    Path(session): Path<String>,
) -> ApiResult<Json<Option<Vec<WirePlaylist>>>> {
    let plan = session_plan(&state, &session, &device)?;
    Ok(Json(plan.playlists.clone()))
}

#[derive(Deserialize)]
struct PageQuery {
    page: u32,
}

async fn metadata(
    State(state): State<Arc<AppState>>,
    Extension(device): Extension<Device>,
    Path(session): Path<String>,
    Query(query): Query<PageQuery>,
) -> ApiResult<Response> {
    let plan = session_plan(&state, &session, &device)?;
    let start = query.page as usize * METADATA_PAGE;
    if start >= plan.metadata_ids.len() && !(start == 0 && plan.metadata_ids.is_empty()) {
        return Err(ApiError(StatusCode::NOT_FOUND, "no such page"));
    }
    let store = state.store.clone();
    let body = blocking(move || {
        let ids = &plan.metadata_ids[start..(start + METADATA_PAGE).min(plan.metadata_ids.len())];
        let rows = store.metadata_rows(ids, &plan.rel_paths)?;
        let mut ndjson = Vec::new();
        for row in rows {
            ndjson.extend_from_slice(row.to_string().as_bytes());
            ndjson.push(b'\n');
        }
        zstd::encode_all(&ndjson[..], 3)
            .map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "compression failed"))
    })
    .await?;
    Ok((
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/x-ndjson+zstd"),
        )],
        body,
    )
        .into_response())
}

async fn artwork(
    State(state): State<Arc<AppState>>,
    Extension(device): Extension<Device>,
    Path((session, batch)): Path<(String, u32)>,
) -> ApiResult<Response> {
    let plan = session_plan(&state, &session, &device)?;
    let ids = plan
        .response
        .batches
        .get(batch as usize)
        .ok_or(ApiError(StatusCode::NOT_FOUND, "no such batch"))?
        .artwork
        .clone();
    render_artwork(state.store.clone(), ids).await
}

async fn artwork_by_id(
    State(state): State<Arc<AppState>>,
    Extension(device): Extension<Device>,
    Path(session): Path<String>,
    Json(ids): Json<Vec<String>>,
) -> ApiResult<Response> {
    let plan = session_plan(&state, &session, &device)?;
    if ids.len() > 32 {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "at most 32 artwork IDs per request",
        ));
    }
    if ids.iter().any(|id| !plan.artwork_ids.contains(id)) {
        return Err(ApiError(
            StatusCode::NOT_FOUND,
            "artwork not present in the current plan",
        ));
    }
    let mut ids = ids;
    ids.sort_unstable();
    ids.dedup();
    render_artwork(state.store.clone(), ids).await
}

async fn render_artwork(store: Arc<DesktopStore>, ids: Vec<String>) -> ApiResult<Response> {
    let body = blocking(move || {
        let mut out = Vec::new();
        for id in ids {
            if id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
                continue;
            }
            if let Some((small, large)) = store.artwork(&id)? {
                for (class, jpeg) in [(3u8, small), (6u8, large)] {
                    out.extend_from_slice(id.as_bytes());
                    out.push(class);
                    out.extend_from_slice(&(jpeg.len() as u32).to_be_bytes());
                    out.extend_from_slice(&jpeg);
                }
            }
        }
        Ok(out)
    })
    .await?;
    Ok((
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/vnd.mytunes.artwork.v1"),
        )],
        body,
    )
        .into_response())
}

fn parse_range(value: &str, size: u64) -> Option<(u64, u64)> {
    let (start, end) = value.strip_prefix("bytes=")?.split_once('-')?;
    let start: u64 = start.trim().parse().ok()?;
    let end: u64 = if end.trim().is_empty() {
        size.checked_sub(1)?
    } else {
        end.trim().parse::<u64>().ok()?.min(size.checked_sub(1)?)
    };
    (start <= end).then_some((start, end))
}

async fn file(
    State(state): State<Arc<AppState>>,
    Extension(device): Extension<Device>,
    Path((track, rev)): Path<(String, u32)>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    state.file_requests.fetch_add(1, Ordering::Relaxed);
    let session = headers
        .get(SYNC_SESSION_HEADER)
        .map(|value| {
            value
                .to_str()
                .map_err(|_| ApiError(StatusCode::BAD_REQUEST, "invalid session header"))
        })
        .transpose()?;
    let (session, cancel) = {
        let mut sessions = lock(&state.sessions);
        sessions.retain(|_, active| active.last_seen.elapsed() < SESSION_TTL);
        let active = match session {
            Some(id) => sessions.get_mut(id).map(|session| (id.to_owned(), session)),
            None => sessions
                .iter_mut()
                .find(|(_, session)| session.device == device.id)
                .map(|(id, session)| (id.clone(), session)),
        };
        let (id, active) = active
            .filter(|(_, active)| active.device == device.id)
            .ok_or(ApiError(StatusCode::GONE, "no active sync session"))?;
        active.last_seen = Instant::now();
        (id, active.cancel.clone())
    };
    let id =
        Uuid::parse_str(&track).map_err(|_| ApiError(StatusCode::NOT_FOUND, "unknown track"))?;
    let store = state.store.clone();
    let lookup = blocking(move || Ok(store.file(&id.to_string(), rev)?)).await?;
    let (path, size, hash) = match lookup {
        FileLookup::Found {
            path,
            size,
            hash_hex,
            title,
            artist,
        } => {
            state.record_bytes(device.id, &session, |p| {
                p.current_title = title;
                p.current_artist = artist;
            });
            (path, size, hash_hex)
        }
        FileLookup::WrongRevision => {
            return Err(ApiError(StatusCode::CONFLICT, "file revision changed"));
        }
        FileLookup::Missing => return Err(ApiError(StatusCode::NOT_FOUND, "unknown track")),
    };
    let mut handle = tokio::fs::File::open(&path)
        .await
        .map_err(|_| ApiError(StatusCode::NOT_FOUND, "file unavailable"))?;
    let range = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .map(|v| parse_range(v, size));
    let (status, start, end) = match range {
        None => (StatusCode::OK, 0, size.saturating_sub(1)),
        Some(Some((start, end))) => (StatusCode::PARTIAL_CONTENT, start, end),
        Some(None) => return Err(ApiError(StatusCode::RANGE_NOT_SATISFIABLE, "bad range")),
    };
    let length = if size == 0 { 0 } else { end - start + 1 };
    handle
        .seek(std::io::SeekFrom::Start(start))
        .await
        .map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "seek failed"))?;
    let counted = CountingReader::new(
        handle.take(length),
        state.clone(),
        device.id,
        session,
        cancel,
        length,
    );
    let stream = tokio_util::io::ReaderStream::with_capacity(counted, 256 * 1024);
    let mut response = Response::new(Body::from_stream(stream));
    *response.status_mut() = status;
    let h = response.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    h.insert(header::CONTENT_LENGTH, HeaderValue::from(length));
    h.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    if let Ok(etag) = HeaderValue::from_str(&format!("\"{hash}\"")) {
        h.insert(header::ETAG, etag);
    }
    if status == StatusCode::PARTIAL_CONTENT
        && let Ok(value) = HeaderValue::from_str(&format!("bytes {start}-{end}/{size}"))
    {
        h.insert(header::CONTENT_RANGE, value);
    }
    Ok(response)
}

async fn progress(
    State(state): State<Arc<AppState>>,
    Extension(device): Extension<Device>,
    Path(session): Path<String>,
    Json(request): Json<ProgressRequest>,
) -> ApiResult<StatusCode> {
    let plan = session_plan(&state, &session, &device)?;
    if plan.id != request.plan_id {
        return Err(ApiError(StatusCode::CONFLICT, "plan changed"));
    }
    let mut tracks = Vec::new();
    let albums = request.batches.len() as u64;
    for batch in request.batches {
        let items = plan
            .batch_tracks
            .get(batch as usize)
            .ok_or(ApiError(StatusCode::BAD_REQUEST, "no such batch"))?;
        tracks.extend(items.iter().cloned());
    }
    blocking(move || {
        with_session(&state, &session, &device, |current| {
            if !current
                .plan
                .as_ref()
                .is_some_and(|plan| plan.id == request.plan_id)
            {
                return Err(ApiError(StatusCode::CONFLICT, "plan changed"));
            }
            state.store.record_tracks(device.id, &tracks, now_ms())?;
            state.update_progress(device.id, |p| {
                p.albums_done = (p.albums_done + albums).min(p.albums_total);
            });
            Ok(())
        })
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn commit(
    State(state): State<Arc<AppState>>,
    Extension(device): Extension<Device>,
    Path(session): Path<String>,
    Json(request): Json<CommitRequest>,
) -> ApiResult<StatusCode> {
    blocking(move || {
        let mut sessions = lock(&state.sessions);
        let current = sessions
            .get(&session)
            .filter(|s| s.last_seen.elapsed() < SESSION_TTL)
            .ok_or(ApiError(StatusCode::GONE, "session expired or unknown"))?;
        if current.device != device.id {
            return Err(ApiError(
                StatusCode::NOT_FOUND,
                "session expired or unknown",
            ));
        }
        let plan = current
            .plan
            .as_ref()
            .ok_or(ApiError(StatusCode::BAD_REQUEST, "request the plan first"))?;
        if plan.id != request.plan_id {
            return Err(ApiError(StatusCode::CONFLICT, "plan changed"));
        }
        state
            .store
            .finish_sync(device.id, &plan.removed, now_ms())?;
        sessions.remove(&session);
        state.update_progress(device.id, |p| {
            p.stage = SyncStage::Complete;
            p.current_title = None;
            p.current_artist = None;
        });
        Ok(())
    })
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::{PRESENCE_TTL, Presence, parse_range};
    use std::time::{Duration, Instant};
    use uuid::Uuid;

    #[test]
    fn presence_expires_and_disconnect_survives_ordinary_heartbeats() {
        let now = Instant::now();
        let id = Uuid::new_v4();
        let mut seen = Presence::default();
        seen.contact(id, now);
        assert_eq!(seen.online(now + Duration::from_secs(59)), vec![id]);
        assert!(seen.online(now + PRESENCE_TTL).is_empty());
        seen.contact(id, now + PRESENCE_TTL);
        seen.devices.get_mut(&id).unwrap().disconnected = true;
        let heartbeat = now + PRESENCE_TTL + Duration::from_secs(15);
        seen.contact(id, heartbeat);
        assert!(seen.online(heartbeat).is_empty());
        seen.contact(id, heartbeat + PRESENCE_TTL);
        assert_eq!(seen.online(heartbeat + PRESENCE_TTL), vec![id]);
    }

    #[test]
    fn ranges() {
        assert_eq!(parse_range("bytes=0-", 10), Some((0, 9)));
        assert_eq!(parse_range("bytes=4-6", 10), Some((4, 6)));
        assert_eq!(parse_range("bytes=4-99", 10), Some((4, 9)));
        assert_eq!(parse_range("bytes=9-3", 10), None);
        assert_eq!(parse_range("bytes=0-", 0), None);
        assert_eq!(parse_range("items=0-1", 10), None);
    }
}
