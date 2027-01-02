//! HTTP connection ownership and graceful shutdown.

use axum::Router;
use hyper_util::{
    rt::{TokioExecutor, TokioIo},
    server::{conn::auto::Builder, graceful::GracefulShutdown},
    service::TowerToHyperService,
};
use std::{future::Future, io::ErrorKind, time::Duration};
use tokio::{net::TcpListener, task::JoinSet};

const DRAIN_TIMEOUT: Duration = Duration::from_secs(2);

/// Serve a router until shutdown, then drain active requests and close stragglers.
///
/// # Arguments
/// - `listener`: TCP listener owned by the server.
/// - `router`: Router cloned for each accepted connection.
/// - `shutdown`: Future that resolves when new connections should stop.
pub(super) async fn serve(
    listener: TcpListener,
    router: Router,
    shutdown: impl Future<Output = ()>,
) {
    let drain = GracefulShutdown::new();
    let mut connections = JoinSet::new();
    tokio::pin!(shutdown);
    loop {
        tokio::select! {
            biased;
            () = &mut shutdown => break,
            Some(result) = connections.join_next(), if !connections.is_empty() => {
                if let Err(err) = result {
                    tracing::error!("HTTP connection task failed: {err}");
                }
            }
            accepted = accept(&listener) => {
                let watcher = drain.watcher();
                let service = TowerToHyperService::new(router.clone());
                connections.spawn(async move {
                    let builder = Builder::new(TokioExecutor::new());
                    let connection = builder.serve_connection(TokioIo::new(accepted), service);
                    if let Err(err) = watcher.watch(connection).await {
                        tracing::debug!("HTTP connection closed with error: {err}");
                    }
                });
            }
        }
    }
    drop(listener);

    if tokio::time::timeout(DRAIN_TIMEOUT, drain.shutdown())
        .await
        .is_err()
    {
        tracing::warn!("HTTP shutdown timed out, closing remaining connections");
    }
    // JoinSet owns the tasks, so returning also releases their sockets and state
    // when this server runs inside a longer-lived runtime.
    connections.shutdown().await;
}

/// Accept the next connection, backing off on persistent listener errors.
async fn accept(listener: &TcpListener) -> tokio::net::TcpStream {
    loop {
        match listener.accept().await {
            Ok((stream, _)) => return stream,
            Err(err)
                if matches!(
                    err.kind(),
                    ErrorKind::ConnectionRefused
                        | ErrorKind::ConnectionAborted
                        | ErrorKind::ConnectionReset
                ) => {}
            Err(err) => {
                tracing::error!("HTTP accept failed: {err}");
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
    }
}
