//! A headless sync server for rehearsing pairing and sync without the desktop
//! app: imports folders into a library, starts the server and prints a
//! pairing code (paste it into a debug phone build with the PASTE button).
//!
//! ```text
//! cargo run -p mt-sync-server --example serve -- <data-dir> <name> [folder...]
//! ```
//!
//! `<data-dir>` holds `library.sqlite` and `sync/`, like the desktop app's data
//! directory. Files are referenced in place, never copied.

use std::path::PathBuf;
use std::time::Duration;

use mt_db::{ManagedMedia, import_library_paths, open_desktop};
use mt_sync_server::{ServerConfig, SyncServer};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let usage = "usage: serve <data-dir> <name> [folder...]";
    let data = PathBuf::from(args.next().ok_or(usage)?);
    let name = args.next().ok_or(usage)?.to_string_lossy().into_owned();
    let folders: Vec<PathBuf> = args.map(PathBuf::from).collect();
    std::fs::create_dir_all(&data)?;
    let db_path = data.join("library.sqlite");

    let mut db = open_desktop(&db_path)?;
    if !folders.is_empty() {
        let media = data.join("media");
        let imported = import_library_paths(
            &mut db,
            &folders,
            &ManagedMedia {
                folder: &media,
                copy_files: false,
                organize: false,
            },
            |_| {},
        )?;
        eprintln!("import: {imported:?}");
    }
    let (tracks, bytes): (i64, i64) = db.query_row(
        "SELECT count(*), coalesce(sum(size_bytes), 0) FROM tracks WHERE missing = 0",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    eprintln!("library: {tracks} tracks, {:.1} GB", bytes as f64 / 1e9);
    drop(db);

    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async move {
            let server =
                SyncServer::start(ServerConfig::new(db_path, data.join("sync"), name)).await?;
            let hosts = server.lan_hosts();
            eprintln!(
                "listening on {} ({})",
                server.local_addr(),
                hosts.join(", ")
            );
            let mut paired = server.paired_devices();
            loop {
                let qr = server.begin_pairing(hosts.clone(), Duration::from_secs(300));
                println!("{}", qr.to_qr_text());
                match tokio::time::timeout(Duration::from_secs(300), paired.recv()).await {
                    Ok(Ok(device)) => eprintln!("paired: {device:?}"),
                    Ok(Err(_)) => break,
                    // The code expired: print a fresh one.
                    Err(_) => {}
                }
            }
            server.stop().await;
            Ok::<_, Box<dyn std::error::Error>>(())
        })
}
