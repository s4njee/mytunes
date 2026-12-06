//! Accept loop: TLS handshake, then HTTP/2 or HTTP/1.1, with the connection's
//! client certificate fingerprint attached to every request as [`Peer`].

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto;
use hyper_util::service::TowerToHyperService;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio_rustls::TlsAcceptor;

use crate::identity::fingerprint;
use crate::routes::Peer;

/// Serves `router` on `listener` until `shutdown` becomes true.
pub(crate) async fn serve(
    listener: TcpListener,
    tls: Arc<rustls::ServerConfig>,
    router: Router,
    mut shutdown: watch::Receiver<bool>,
) {
    let acceptor = TlsAcceptor::from(tls);
    let mut connections = JoinSet::new();
    loop {
        let accepted = tokio::select! {
            biased;
            _ = shutdown.changed() => break,
            _ = connections.join_next(), if !connections.is_empty() => continue,
            accepted = listener.accept() => accepted,
        };
        let Ok((tcp, addr)) = accepted else { continue };
        let _ = tcp.set_nodelay(true);
        let acceptor = acceptor.clone();
        let router = router.clone();
        let mut connection_shutdown = shutdown.clone();
        connections.spawn(async move {
            let handshake = tokio::select! {
                biased;
                _ = connection_shutdown.changed() => return,
                accepted = tokio::time::timeout(Duration::from_secs(10), acceptor.accept(tcp)) => accepted,
            };
            let Ok(Ok(stream)) = handshake else { return };
            let peer = Peer {
                fingerprint: stream
                    .get_ref()
                    .1
                    .peer_certificates()
                    .and_then(|certs| certs.first())
                    .map(|cert| fingerprint(cert.as_ref())),
                addr,
            };
            let service = TowerToHyperService::new(router.layer(axum::Extension(peer)));
            let mut builder = auto::Builder::new(TokioExecutor::new());
            builder
                .http2()
                .initial_stream_window_size(8 * 1024 * 1024)
                .initial_connection_window_size(32 * 1024 * 1024)
                .max_concurrent_streams(64);
            let connection = builder.serve_connection(TokioIo::new(stream), service);
            tokio::pin!(connection);
            tokio::select! {
                _ = connection.as_mut() => {}
                _ = connection_shutdown.changed() => {
                    connection.as_mut().graceful_shutdown();
                    let _ = connection.await;
                }
            }
        });
    }
    // An idle device or a stalled download must not hold the old listener's
    // connections open forever. A canceled transfer can use Range on retry.
    if tokio::time::timeout(Duration::from_secs(2), async {
        while connections.join_next().await.is_some() {}
    })
    .await
    .is_err()
    {
        connections.shutdown().await;
    }
}
