//! Transfer benchmark (ET0 in `backlog-transfer.md`).
//!
//! `serve` builds a synthetic library (deterministic random files grouped into
//! albums), starts a sync server on it and prints pairing codes. `client`
//! pairs once (keeping its identity in a state file), replays a full sync
//! into a scratch folder and appends one JSON line of measurements.
//!
//! ```text
//! cargo run --release -p mt-sync-bench -- serve <data-dir> [--files N] [--median-mb M] [--per-album K] [--port P]
//! cargo run --release -p mt-sync-bench -- client --label <name> [--code <text> | --code-file <path>]
//!     [--state <file>] [--out <dir>] [--concurrency N] [--results <file.jsonl>]
//! ```

use std::error::Error;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use mt_sync_client::identity::{ClientIdentity, parse_fingerprint};
use mt_sync_client::{FileTiming, SyncClient};
use mt_sync_proto::wire::{BeginRequest, PairRequest, PairingQr, WireFile};
use mt_sync_server::{ServerConfig, SyncServer};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const USAGE: &str = "usage:
  mt-sync-bench serve <data-dir> [--files N] [--median-mb M] [--per-album K] [--port P]
  mt-sync-bench client --label <name> [--code <text> | --code-file <path>] [--state <file>]
                       [--out <dir>] [--concurrency N] [--results <file.jsonl>]";

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    match args.first().map(String::as_str) {
        Some("serve") => runtime.block_on(serve(&args[1..])),
        Some("client") => runtime.block_on(client(&args[1..])),
        _ => Err(USAGE.into()),
    }
}

/// `--name value` from `args`, if present.
fn option<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|pair| pair[0] == name)
        .map(|pair| pair[1].as_str())
}

fn number<T: std::str::FromStr>(args: &[String], name: &str, default: T) -> Result<T> {
    match option(args, name) {
        Some(text) => text
            .parse()
            .map_err(|_| format!("{name} expects a number, got {text}").into()),
        None => Ok(default),
    }
}

// ---------------------------------------------------------------- server ---

/// What a synthetic library was built from; a change rebuilds it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct LibrarySpec {
    files: u32,
    median_mb: f64,
    per_album: u32,
}

/// xorshift64*: fast, deterministic bytes and sizes for the synthetic library.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// A file size around `median` bytes: log-normal, σ = 0.35 (most tracks
    /// within ±40%).
    fn size(&mut self, median: f64) -> u64 {
        let (u1, u2) = (self.unit().max(1e-12), self.unit());
        let normal = (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos();
        (median * (0.35 * normal).exp()).max(4096.0) as u64
    }
}

/// Writes `size` pseudo-random bytes to `path`, returning their blake3 digest.
fn write_file(path: &Path, size: u64, rng: &mut Rng) -> Result<[u8; 32]> {
    let mut out = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(path)?);
    let mut hasher = blake3::Hasher::new();
    let mut buffer = vec![0u8; 1 << 20];
    let mut left = size;
    while left > 0 {
        let n = left.min(buffer.len() as u64) as usize;
        for chunk in buffer[..n].chunks_mut(8) {
            let word = rng.next().to_le_bytes();
            chunk.copy_from_slice(&word[..chunk.len()]);
        }
        hasher.update(&buffer[..n]);
        out.write_all(&buffer[..n])?;
        left -= n as u64;
    }
    out.flush()?;
    Ok(*hasher.finalize().as_bytes())
}

/// Builds (or reuses) the synthetic library in `data`.
fn build_library(data: &Path, spec: &LibrarySpec) -> Result<PathBuf> {
    let db_path = data.join("library.sqlite");
    let spec_path = data.join("library-spec.json");
    let existing: Option<LibrarySpec> = std::fs::read(&spec_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok());
    if existing.as_ref() == Some(spec) && db_path.exists() {
        eprintln!("reusing the synthetic library in {}", data.display());
        return Ok(db_path);
    }
    let media = data.join("media");
    let _ = std::fs::remove_dir_all(&media);
    let _ = std::fs::remove_file(&db_path);
    std::fs::create_dir_all(&media)?;
    let mut db = mt_db::open_desktop(&db_path)?;
    let transaction = db.transaction()?;
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    let median = spec.median_mb * 1e6;
    let mut total = 0u64;
    let started = Instant::now();
    for index in 0..spec.files {
        let album = index / spec.per_album.max(1);
        let track_no = index % spec.per_album.max(1) + 1;
        let id = Uuid::now_v7();
        let path = media.join(format!("{id}.mp3"));
        let size = rng.size(median);
        let hash = write_file(&path, size, &mut rng)?;
        total += size;
        transaction.execute(
            "INSERT INTO tracks (id, file_path, file_rev, file_hash, size_bytes, title, artist,
                                 album_artist, album, track_no, disc_no, codec)
             VALUES (?1, ?2, 1, ?3, ?4, ?5, ?6, ?6, ?7, ?8, 1, 'mp3')",
            rusqlite::params![
                id.to_string(),
                path.to_string_lossy(),
                hash.to_vec(),
                size as i64,
                format!("Track {track_no}"),
                format!("Bench Artist {album}"),
                format!("Bench Album {album}"),
                track_no,
            ],
        )?;
    }
    transaction.commit()?;
    std::fs::write(&spec_path, serde_json::to_vec_pretty(spec)?)?;
    eprintln!(
        "built {} files, {:.2} GB in {:.1} s",
        spec.files,
        total as f64 / 1e9,
        started.elapsed().as_secs_f64()
    );
    Ok(db_path)
}

async fn serve(args: &[String]) -> Result<()> {
    let data = PathBuf::from(args.first().ok_or(USAGE)?);
    let spec = LibrarySpec {
        files: number(args, "--files", 300)?,
        median_mb: number(args, "--median-mb", 7.7)?,
        per_album: number(args, "--per-album", 12)?,
    };
    std::fs::create_dir_all(&data)?;
    let library = {
        let data = data.clone();
        let spec = spec.clone();
        tokio::task::spawn_blocking(move || build_library(&data, &spec).map_err(|e| e.to_string()))
            .await??
    };
    let mut config = ServerConfig::new(library, data.join("sync"), "MyTunes bench".into());
    config.bind.set_port(number(args, "--port", 0)?);
    config.advertise = false;
    let server = SyncServer::start(config).await?;
    let port = server.local_addr().port();
    let mut hosts = server.lan_hosts();
    hosts.push(format!("127.0.0.1:{port}"));
    eprintln!("listening on port {port} ({})", hosts.join(", "));
    let mut paired = server.paired_devices();
    loop {
        let code = server
            .begin_pairing(hosts.clone(), Duration::from_secs(3600))
            .to_qr_text();
        std::fs::write(data.join("pair-code.txt"), &code)?;
        println!("{code}");
        match tokio::time::timeout(Duration::from_secs(3600), paired.recv()).await {
            Ok(Ok(device)) => eprintln!("paired: {}", device.name),
            Ok(Err(_)) => break,
            Err(_) => {}
        }
    }
    server.stop().await;
    Ok(())
}

// ---------------------------------------------------------------- client ---

/// What a client keeps between runs so it pairs only once.
#[derive(Serialize, Deserialize)]
struct ClientState {
    host: String,
    fingerprint: String,
    device_id: Uuid,
    cert_der: String,
    key_der: String,
}

impl ClientState {
    fn client(&self) -> Result<SyncClient> {
        let identity = ClientIdentity {
            cert_der: data_encoding::HEXLOWER.decode(self.cert_der.as_bytes())?,
            key_der: data_encoding::HEXLOWER.decode(self.key_der.as_bytes())?,
        };
        let pin =
            parse_fingerprint(&self.fingerprint).ok_or("bad fingerprint in the state file")?;
        Ok(SyncClient::new(&self.host, pin, &identity)?)
    }
}

/// Pairs with the server in `code`, trying each of its addresses.
async fn pair(code: &str, name: &str) -> Result<ClientState> {
    let qr = PairingQr::from_qr_text(code).ok_or("not a MyTunes pairing code")?;
    let pin = parse_fingerprint(&qr.fp).ok_or("bad fingerprint in the pairing code")?;
    let identity = ClientIdentity::generate(name)?;
    for host in &qr.hosts {
        let Ok(client) = SyncClient::new(host, pin, &identity) else {
            continue;
        };
        if !matches!(
            tokio::time::timeout(Duration::from_secs(4), client.hello()).await,
            Ok(Ok(_))
        ) {
            eprintln!("{host} didn't answer");
            continue;
        }
        let device_id = Uuid::new_v4();
        client
            .pair(&PairRequest {
                token: qr.token.clone(),
                device_id,
                device_name: name.to_owned(),
                model: None,
                platform: "android".into(),
            })
            .await?;
        eprintln!("paired with {} at {host}", qr.name);
        return Ok(ClientState {
            host: host.clone(),
            fingerprint: qr.fp.clone(),
            device_id,
            cert_der: data_encoding::HEXLOWER.encode(&identity.cert_der),
            key_der: data_encoding::HEXLOWER.encode(&identity.key_der),
        });
    }
    Err("no address in the pairing code answered".into())
}

/// One benchmark run, as a line of `docs/measurements/transfer-*.jsonl`.
#[derive(Serialize)]
struct Run {
    label: String,
    started: String,
    client_host: String,
    server: String,
    http: String,
    concurrency: usize,
    files: usize,
    bytes: u64,
    wall_s: f64,
    effective_mb_s: f64,
    raw_single_stream_mb_s: f64,
    effective_vs_raw: f64,
    first_byte_ms: Percentiles,
    per_file_overhead_ms: Percentiles,
    write_share: f64,
    fsync_share: f64,
    verify_share: f64,
    fsync_ms: Percentiles,
    verify_ms: Percentiles,
}

#[derive(Serialize)]
struct Percentiles {
    p50: f64,
    p95: f64,
    max: f64,
}

fn percentiles(mut values: Vec<f64>) -> Percentiles {
    values.sort_by(f64::total_cmp);
    let at = |q: f64| {
        values
            .get(((values.len() as f64 - 1.0) * q).round() as usize)
            .copied()
            .unwrap_or(0.0)
    };
    Percentiles {
        p50: at(0.5),
        p95: at(0.95),
        max: at(1.0),
    }
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1e3
}

/// Downloads `files` into `out`, at most `concurrency` at once.
async fn download_all(
    client: &SyncClient,
    files: &[WireFile],
    out: &Path,
    concurrency: usize,
) -> Result<(Duration, Vec<FileTiming>)> {
    let semaphore = Arc::new(tokio::sync::Semaphore::new(concurrency.max(1)));
    let mut tasks = tokio::task::JoinSet::new();
    let started = Instant::now();
    for file in files {
        let permit = semaphore.clone().acquire_owned().await?;
        let (client, out, file) = (client.clone(), out.to_path_buf(), file.clone());
        tasks.spawn(async move {
            let result = client.download_timed(&out, &file).await;
            drop(permit);
            result.map(|(_, timing)| timing)
        });
    }
    let mut timings = Vec::with_capacity(files.len());
    while let Some(done) = tasks.join_next().await {
        timings.push(done??);
    }
    Ok((started.elapsed(), timings))
}

async fn client(args: &[String]) -> Result<()> {
    let label = option(args, "--label")
        .ok_or("--label is required")?
        .to_owned();
    let home = std::env::var_os("HOME").map_or_else(|| PathBuf::from("."), PathBuf::from);
    let state_path = option(args, "--state").map_or_else(
        || home.join(".cache/mytunes-bench/client.json"),
        PathBuf::from,
    );
    let out = option(args, "--out")
        .map_or_else(|| home.join(".cache/mytunes-bench/download"), PathBuf::from);
    let concurrency: usize = number(args, "--concurrency", 4)?;
    let results = option(args, "--results").map_or_else(
        || PathBuf::from(format!("docs/measurements/transfer-{label}.jsonl")),
        PathBuf::from,
    );
    let code = match (option(args, "--code"), option(args, "--code-file")) {
        (Some(code), _) => Some(code.to_owned()),
        (None, Some(path)) => Some(std::fs::read_to_string(path)?),
        (None, None) => None,
    };
    let client_host = std::fs::read_to_string("/etc/hostname")
        .map(|h| h.trim().to_owned())
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "unknown".into());

    let state = match (code, std::fs::read(&state_path)) {
        (Some(code), _) => {
            let state = pair(&code, &format!("bench {client_host}")).await?;
            if let Some(dir) = state_path.parent() {
                std::fs::create_dir_all(dir)?;
            }
            std::fs::write(&state_path, serde_json::to_vec_pretty(&state)?)?;
            state
        }
        (None, Ok(bytes)) => serde_json::from_slice(&bytes)?,
        (None, Err(_)) => return Err("no state file yet: pass --code or --code-file once".into()),
    };
    let client = state.client()?;
    let http = format!("{:?}", client.negotiated_version().await?);

    // A full plan against an empty phone.
    let session = client
        .begin(&BeginRequest {
            device_id: state.device_id,
            schema_v: 1,
            capacity_bytes: u64::MAX / 4,
            free_bytes: u64::MAX / 4,
            audio_bytes: None,
            reserve_bytes: 0,
            track_count: 0,
            last_plan_id: None,
        })
        .await?
        .session;
    client.put_have(&session, &[]).await?;
    let plan = client.plan(&session).await?;
    let files: Vec<WireFile> = plan
        .batches
        .iter()
        .flat_map(|batch| batch.files.iter().cloned())
        .collect();
    let largest = files
        .iter()
        .max_by_key(|file| file.size)
        .cloned()
        .ok_or("the plan has no files")?;

    // The link's raw speed: the largest file alone.
    let raw_dir = out.join("raw");
    let _ = std::fs::remove_dir_all(&raw_dir);
    let (_, raw) = download_all(&client, std::slice::from_ref(&largest), &raw_dir, 1).await?;
    let raw_mb_s = raw.first().map_or(0.0, |t| {
        t.bytes as f64 / t.body.as_secs_f64().max(1e-9) / 1e6
    });
    let _ = std::fs::remove_dir_all(&raw_dir);

    // The whole plan.
    let run_dir = out.join("run");
    let _ = std::fs::remove_dir_all(&run_dir);
    eprintln!(
        "downloading {} files ({:.2} GB) from {}, {concurrency} at a time",
        files.len(),
        plan.bytes_to_add as f64 / 1e9,
        state.host
    );
    let (wall, timings) = download_all(&client, &files, &run_dir, concurrency).await?;
    let _ = std::fs::remove_dir_all(&run_dir);

    let bytes: u64 = timings.iter().map(|t| t.bytes).sum();
    let file_time = |t: &FileTiming| t.first_byte + t.body + t.fsync + t.verify;
    let total: f64 = timings.iter().map(|t| file_time(t).as_secs_f64()).sum();
    let share = |part: fn(&FileTiming) -> Duration| {
        timings.iter().map(|t| part(t).as_secs_f64()).sum::<f64>() / total.max(1e-9)
    };
    let effective = bytes as f64 / wall.as_secs_f64() / 1e6;
    let run = Run {
        label,
        started: format!(
            "{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_secs()
        ),
        client_host,
        server: state.host.clone(),
        http,
        concurrency,
        files: timings.len(),
        bytes,
        wall_s: wall.as_secs_f64(),
        effective_mb_s: effective,
        raw_single_stream_mb_s: raw_mb_s,
        effective_vs_raw: effective / raw_mb_s.max(1e-9),
        first_byte_ms: percentiles(timings.iter().map(|t| ms(t.first_byte)).collect()),
        per_file_overhead_ms: percentiles(
            timings
                .iter()
                .map(|t| ms(t.first_byte + t.fsync + t.verify))
                .collect(),
        ),
        write_share: share(|t| t.write),
        fsync_share: share(|t| t.fsync),
        verify_share: share(|t| t.verify),
        fsync_ms: percentiles(timings.iter().map(|t| ms(t.fsync)).collect()),
        verify_ms: percentiles(timings.iter().map(|t| ms(t.verify)).collect()),
    };
    let line = serde_json::to_string(&run)?;
    if let Some(dir) = results.parent()
        && !dir.as_os_str().is_empty()
    {
        std::fs::create_dir_all(dir)?;
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&results)?;
    writeln!(file, "{line}")?;
    eprintln!(
        "{} files, {:.2} GB in {:.1} s: {:.1} MB/s effective, {:.1} MB/s single stream ({:.0}%)",
        run.files,
        bytes as f64 / 1e9,
        run.wall_s,
        effective,
        raw_mb_s,
        run.effective_vs_raw * 100.0
    );
    eprintln!(
        "per file: first byte p50 {:.1} ms, overhead p50 {:.1} / p95 {:.1} ms; time shares: write {:.0}%, fsync {:.0}%, verify {:.0}%",
        run.first_byte_ms.p50,
        run.per_file_overhead_ms.p50,
        run.per_file_overhead_ms.p95,
        run.write_share * 100.0,
        run.fsync_share * 100.0,
        run.verify_share * 100.0
    );
    eprintln!("appended to {}", results.display());
    Ok(())
}
