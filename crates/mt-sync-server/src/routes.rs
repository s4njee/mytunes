//! Protocol v1 endpoints (`docs/sync-protocol.md` §3).

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Read;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Extension, Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use mt_sync_proto::events::{Event, EventKind};
use mt_sync_proto::have::{self, HaveEntry};
use mt_sync_proto::plan::{DeviceInputs, PlanOptions, plan_sync};
use mt_sync_proto::wire::{
    BeginRequest, BeginResponse, CommitRequest, EventsRequest, EventsResponse, Hello, PairRequest,
    PairResponse, PlanResponse, ProgressRequest, WireBatch, WireFile, WireSkipped,
};
use mt_sync_proto::{MIN_SUPPORTED_VERSION, PROTOCOL_VERSION, device_rel_path};
use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use uuid::Uuid;

use crate::store::{DesktopStore, Device, FileLookup};

const SESSION_TTL: Duration = Duration::from_secs(15 * 60);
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
    rel_paths: HashMap<String, (String, u32, u64)>,
}

struct Session {
    device: Uuid,
    begin: BeginRequest,
    have: Option<Vec<HaveEntry>>,
    plan: Option<Arc<StoredPlan>>,
    last_seen: Instant,
}

/// Shared server state.
pub struct AppState {
    pub(crate) store: Arc<DesktopStore>,
    pub(crate) library_id: Uuid,
    pub(crate) server_name: String,
    pairing: Mutex<Option<PairingToken>>,
    pair_attempts: Mutex<HashMap<IpAddr, VecDeque<Instant>>>,
    sessions: Mutex<HashMap<String, Session>>,
    pub(crate) paired: tokio::sync::broadcast::Sender<Device>,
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
            paired: tokio::sync::broadcast::channel(8).0,
        }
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
        .route("/v1/sync/begin", post(begin))
        .route(
            "/v1/sync/{session}/have",
            put(put_have).layer(DefaultBodyLimit::max(MAX_HAVE_BYTES)),
        )
        .route("/v1/sync/{session}/events", post(events))
        .route("/v1/sync/{session}/plan", get(plan))
        .route("/v1/sync/{session}/metadata", get(metadata))
        .route("/v1/sync/{session}/artwork/{batch}", get(artwork))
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
            request.extensions_mut().insert(device);
            next.run(request).await
        }
        Ok(None) => ApiError(StatusCode::UNAUTHORIZED, "unknown device").into_response(),
        Err(error) => error.into_response(),
    }
}

async fn hello(State(state): State<Arc<AppState>>) -> Json<Hello> {
    Json(Hello {
        protocol: PROTOCOL_VERSION,
        min_supported: MIN_SUPPORTED_VERSION,
        library_id: state.library_id,
        server_name: state.server_name.clone(),
    })
}

async fn pair(
    State(state): State<Arc<AppState>>,
    Extension(peer): Extension<Peer>,
    Json(request): Json<PairRequest>,
) -> ApiResult<Json<PairResponse>> {
    {
        let mut attempts = lock(&state.pair_attempts);
        let window = attempts.entry(peer.addr.ip()).or_default();
        let now = Instant::now();
        while window
            .front()
            .is_some_and(|t| now.duration_since(*t) > Duration::from_secs(60))
        {
            window.pop_front();
        }
        if window.len() >= PAIR_ATTEMPTS_PER_MINUTE {
            return Err(ApiError(
                StatusCode::TOO_MANY_REQUESTS,
                "too many pairing attempts",
            ));
        }
        window.push_back(now);
    }
    let Some(fingerprint) = peer.fingerprint else {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "client certificate required",
        ));
    };
    {
        let mut pairing = lock(&state.pairing);
        let valid = pairing.as_ref().is_some_and(|p| {
            p.expires > Instant::now()
                && constant_time_eq(p.token.as_bytes(), request.token.as_bytes())
        });
        if !valid {
            return Err(ApiError(
                StatusCode::UNAUTHORIZED,
                "invalid or expired pairing code",
            ));
        }
        // Single use: consumed even if registration below fails.
        *pairing = None;
    }
    if request.platform != "ios" && request.platform != "android" {
        return Err(ApiError(StatusCode::BAD_REQUEST, "unknown platform"));
    }
    let paired = Device {
        id: request.device_id,
        name: request.device_name.clone(),
    };
    let store = state.store.clone();
    blocking(move || Ok(store.register_device(&request, &fingerprint, now_ms())?)).await?;
    // Nobody listening (no pairing sheet open) is fine.
    let _ = state.paired.send(paired);
    Ok(Json(PairResponse {
        library_id: state.library_id,
        server_name: state.server_name.clone(),
    }))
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
    let id = Uuid::new_v4().simple().to_string();
    let mut sessions = lock(&state.sessions);
    sessions.retain(|_, s| s.device != device.id && s.last_seen.elapsed() < SESSION_TTL);
    sessions.insert(
        id.clone(),
        Session {
            device: device.id,
            begin: request,
            have: None,
            plan: None,
            last_seen: Instant::now(),
        },
    );
    Ok(Json(BeginResponse {
        session: id,
        expires_in: SESSION_TTL.as_secs() as u32,
    }))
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
) -> ApiResult<StoredPlan> {
    let rows = store.library(device)?;
    let library: Vec<_> = rows.iter().map(|r| r.track.clone()).collect();
    let inputs = DeviceInputs {
        have: have.to_vec(),
        free_bytes: begin.free_bytes,
        reserve_bytes: begin.reserve_bytes,
    };
    let plan = plan_sync(&library, &inputs, PlanOptions::default());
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
    let mut metadata_ids: Vec<String> = rel_paths.keys().cloned().collect();
    metadata_ids.sort();
    let id = Uuid::new_v4();
    let response = PlanResponse {
        plan_id: id,
        bytes_to_add: plan.bytes_to_add,
        budget_bytes: plan.budget_bytes,
        remove: plan.remove.iter().map(|k| Uuid::from_bytes(*k)).collect(),
        metadata_pages: metadata_ids.len().div_ceil(METADATA_PAGE) as u32,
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
        rel_paths,
    })
}

async fn plan(
    State(state): State<Arc<AppState>>,
    Extension(device): Extension<Device>,
    Path(session): Path<String>,
) -> ApiResult<Json<PlanResponse>> {
    let (begin, have, existing) = with_session(&state, &session, &device, |s| {
        let have = s.have.clone().ok_or(ApiError(
            StatusCode::BAD_REQUEST,
            "send the have-list first",
        ))?;
        Ok((s.begin.clone(), have, s.plan.clone()))
    })?;
    if let Some(plan) = existing {
        return Ok(Json(plan.response.clone()));
    }
    let store = state.store.clone();
    let device_id = device.id;
    let built = Arc::new(blocking(move || build_plan(&store, device_id, &begin, &have)).await?);
    let response = built.response.clone();
    with_session(&state, &session, &device, |s| {
        s.plan = Some(built);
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
    let store = state.store.clone();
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
    Path((track, rev)): Path<(String, u32)>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    let id =
        Uuid::parse_str(&track).map_err(|_| ApiError(StatusCode::NOT_FOUND, "unknown track"))?;
    let store = state.store.clone();
    let lookup = blocking(move || Ok(store.file(&id.to_string(), rev)?)).await?;
    let (path, size, hash) = match lookup {
        FileLookup::Found {
            path,
            size,
            hash_hex,
        } => (path, size, hash_hex),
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
    let stream = tokio_util::io::ReaderStream::with_capacity(handle.take(length), 256 * 1024);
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
    for batch in request.batches {
        let items = plan
            .batch_tracks
            .get(batch as usize)
            .ok_or(ApiError(StatusCode::BAD_REQUEST, "no such batch"))?;
        tracks.extend(items.iter().cloned());
    }
    let store = state.store.clone();
    let device_id = device.id;
    blocking(move || Ok(store.record_tracks(device_id, &tracks, now_ms())?)).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn commit(
    State(state): State<Arc<AppState>>,
    Extension(device): Extension<Device>,
    Path(session): Path<String>,
    Json(request): Json<CommitRequest>,
) -> ApiResult<StatusCode> {
    let plan = session_plan(&state, &session, &device)?;
    if plan.id != request.plan_id {
        return Err(ApiError(StatusCode::CONFLICT, "plan changed"));
    }
    let (free, capacity) = with_session(&state, &session, &device, |s| {
        Ok((
            s.begin
                .free_bytes
                .saturating_sub(plan.response.bytes_to_add),
            s.begin.capacity_bytes,
        ))
    })?;
    let store = state.store.clone();
    let device_id = device.id;
    let removed = plan.removed.clone();
    blocking(move || Ok(store.finish_sync(device_id, &removed, free, capacity, now_ms())?)).await?;
    lock(&state.sessions).remove(&session);
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::parse_range;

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
