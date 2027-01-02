//! Embedded server helper for running the API inside another process (e.g. GUI).

use crate::{create_app_with_cors, resolve_bind_address, serve, AppError, AppState};
use localpaste_core::config::api_discovery_prefix;
use std::{
    fs,
    net::SocketAddr,
    path::PathBuf,
    sync::{mpsc, Arc},
    thread::{self, JoinHandle},
};
use tokio::sync::oneshot;
use tracing::{info, warn};

/// Handle to an embedded API server running on a background thread.
pub struct EmbeddedServer {
    shutdown: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
    addr: SocketAddr,
    used_fallback: bool,
    api_addr_path: Option<PathBuf>,
}

impl EmbeddedServer {
    /// Start an API server that notifies the host after each committed HTTP mutation.
    ///
    /// # Arguments
    /// - `state`: Shared application state (config, db, locks).
    /// - `allow_public`: Whether to allow cross-origin requests from any origin.
    /// - `notify`: A brief callback that can run concurrently on server threads.
    ///   It runs with mutation guards released and before the HTTP response.
    ///
    /// # Returns
    /// A running [`EmbeddedServer`] with the bound address.
    ///
    /// # Errors
    /// Returns an error if the runtime or server socket cannot be created.
    pub fn start_with_mutation_callback(
        mut state: AppState,
        allow_public: bool,
        notify: impl Fn() + Send + Sync + 'static,
    ) -> Result<Self, AppError> {
        state.api_mutation_callback = Some(Arc::new(notify));
        Self::start(state, allow_public)
    }

    /// Start the API server on a background thread.
    ///
    /// The server binds to `BIND` or `127.0.0.1:PORT` from `Config`. If the
    /// requested address is in use, it will fall back to an auto-assigned port.
    ///
    /// # Arguments
    /// - `state`: Shared application state (config, db, locks).
    /// - `allow_public`: Whether to allow cross-origin requests from any origin.
    ///
    /// # Returns
    /// A running [`EmbeddedServer`] with the bound address.
    ///
    /// # Errors
    /// Returns an error if the runtime or server socket cannot be created.
    pub fn start(state: AppState, allow_public: bool) -> Result<Self, AppError> {
        // The configured path may be a symlink that changed after the store opened.
        // Only the owner of a directory can advertise or remove its discovery file.
        let directory = state.db.owned_directory().map(PathBuf::from);
        let (shutdown_tx, shutdown_rx) = oneshot::channel();
        let (ready_tx, ready_rx) = mpsc::channel();

        let thread = thread::Builder::new()
            .name("localpaste-embedded-server".into())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(err) => {
                        let _ = ready_tx.send(Err(format!("failed to start runtime: {}", err)));
                        return;
                    }
                };

                let bind_addr = resolve_bind_address(state.config.port, allow_public)
                    .unwrap_or_else(|err| {
                        warn!("{err}. Falling back to {}", err.fallback);
                        err.fallback
                    });
                let mut used_fallback = false;
                let listener = match rt.block_on(tokio::net::TcpListener::bind(bind_addr)) {
                    Ok(listener) => listener,
                    Err(err) if err.kind() == std::io::ErrorKind::AddrInUse => {
                        warn!(
                            "API bind address {} is in use; falling back to an auto port",
                            bind_addr
                        );
                        used_fallback = true;
                        let fallback_addr = SocketAddr::new(bind_addr.ip(), 0);
                        match rt.block_on(tokio::net::TcpListener::bind(fallback_addr)) {
                            Ok(listener) => listener,
                            Err(fallback_err) => {
                                let _ = ready_tx.send(Err(format!(
                                    "failed to bind server socket: {}",
                                    fallback_err
                                )));
                                return;
                            }
                        }
                    }
                    Err(err) => {
                        let _ =
                            ready_tx.send(Err(format!("failed to bind server socket: {}", err)));
                        return;
                    }
                };

                let actual_addr = listener.local_addr().unwrap_or(bind_addr);
                let api_addr = format!("http://{}", actual_addr);
                let mut app = create_app_with_cors(state, allow_public, actual_addr.port());
                let mut published = None;
                if let Some(directory) = directory {
                    let path = directory.join(localpaste_core::API_ADDR_FILE_NAME);
                    // Keep ordinary /api URLs available to explicit clients. Discovered
                    // requests only match the routes for this particular store.
                    let publish = api_discovery_prefix(&directory).and_then(|prefix| {
                        fs::write(&path, api_addr.as_bytes())?;
                        Ok(prefix)
                    });
                    match publish {
                        Ok(prefix) => {
                            app = app.clone().nest(&prefix, app);
                            published = Some(path);
                        }
                        Err(err) => warn!(
                            "failed to publish API discovery file '{}': {}",
                            path.display(),
                            err
                        ),
                    }
                }
                if used_fallback {
                    warn!(
                        "API listening on http://{} (auto port; {} was in use)",
                        actual_addr, bind_addr
                    );
                } else {
                    info!("API listening on http://{}", actual_addr);
                }
                let _ = ready_tx.send(Ok((actual_addr, used_fallback, published)));

                let shutdown = async {
                    let _ = shutdown_rx.await;
                };

                rt.block_on(serve::serve(listener, app, shutdown));
            })
            .map_err(|err| AppError::StorageMessage(format!("failed to spawn server: {}", err)))?;

        let mut thread_handle = Some(thread);

        match ready_rx.recv() {
            Ok(Ok((addr, used_fallback, api_addr_path))) => {
                if !addr.ip().is_loopback() {
                    warn!("binding to non-localhost address {}", addr);
                }
                Ok(Self {
                    shutdown: Some(shutdown_tx),
                    thread: thread_handle.take(),
                    addr,
                    used_fallback,
                    api_addr_path,
                })
            }
            Ok(Err(message)) => {
                let _ = shutdown_tx.send(());
                if let Some(handle) = thread_handle.take() {
                    let _ = handle.join();
                }
                Err(AppError::StorageMessage(message))
            }
            Err(_) => {
                let _ = shutdown_tx.send(());
                if let Some(handle) = thread_handle.take() {
                    let _ = handle.join();
                }
                Err(AppError::Internal)
            }
        }
    }

    /// Address the server is listening on.
    ///
    /// # Returns
    /// The bound socket address for the API.
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Whether the server had to fall back to an auto-assigned port.
    ///
    /// # Returns
    /// `true` if the requested bind address was in use and an auto port was used.
    pub fn used_fallback(&self) -> bool {
        self.used_fallback
    }
}

impl Drop for EmbeddedServer {
    fn drop(&mut self) {
        if let Some(path) = self.api_addr_path.take().filter(|path| {
            fs::read_to_string(path).is_ok_and(|value| value == format!("http://{}", self.addr))
        }) {
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => {
                    warn!(
                        "failed to remove API discovery file '{}': {}",
                        path.display(),
                        err
                    );
                }
            }
        }
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{models::paste::Paste, Config, Database, LockOwnerId};
    use localpaste_core::env::{env_lock, EnvGuard};
    use reqwest::{RequestBuilder, StatusCode};
    use serde_json::{json, Value};
    use std::time::Duration;
    use tempfile::TempDir;

    async fn json_response(request: RequestBuilder, status: StatusCode) -> Value {
        let response = request.send().await.expect("HTTP response");
        assert_eq!(response.status(), status);
        response.json().await.expect("JSON body")
    }

    #[tokio::test]
    async fn mutation_callback_observes_only_committed_http_writes() {
        let dir = TempDir::new().expect("temp dir");
        let config = Config {
            port: 0,
            db_path: dir.path().join("db").to_string_lossy().into_owned(),
            max_paste_size: 64,
            auto_save_interval: 1000,
            auto_backup: false,
            search_case_sensitive: false,
        };
        let db = Database::new(&config.db_path).expect("open test DB");
        let paste = Paste::new("original".into(), "test paste".into());
        db.pastes.create(&paste).expect("seed paste");
        let observer = db.share().expect("share DB");
        let state = AppState::new(config, db);
        let locks = state.locks.clone();
        let observer_locks = locks.clone();
        let paste_id = paste.id;
        let observed_id = paste_id.clone();
        let (tx, rx) = mpsc::channel();

        let server = {
            let _lock = env_lock().lock().expect("env lock");
            let _bind = EnvGuard::remove("BIND");
            EmbeddedServer::start_with_mutation_callback(state, false, move || {
                let row = observer
                    .pastes
                    .get(&observed_id)
                    .expect("read committed paste");
                let unguarded = observer_locks
                    .begin_mutation([observed_id.as_str()], None)
                    .is_ok();
                tx.send((row.map(|paste| paste.content), unguarded))
                    .expect("send observation");
            })
            .expect("start embedded server")
        };
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()
            .expect("HTTP client");
        let base = format!("http://{}", server.addr());
        let paste_url = format!("{base}/api/paste/{paste_id}");
        let versions_url = format!("{paste_url}/versions");
        let check_empty = || assert!(matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)));
        let check_observation = |content: Option<&str>| {
            let (observed, unlocked) = rx.try_recv().expect("mutation notification");
            assert_eq!(observed.as_deref(), content);
            assert!(
                unlocked,
                "API must release the mutation guard before notifying"
            );
            check_empty();
        };

        let owner = LockOwnerId::new("editor");
        locks.acquire(&paste_id, &owner).expect("lock paste");
        let update = || client.put(&paste_url).json(&json!({"content": "changed"}));
        json_response(update(), StatusCode::LOCKED).await;
        locks.release(&paste_id, &owner).expect("release paste");
        json_response(
            client.post(format!("{versions_url}/0/restore")),
            StatusCode::NOT_FOUND,
        )
        .await;
        json_response(client.get(&paste_url), StatusCode::OK).await;
        check_empty();

        json_response(update(), StatusCode::OK).await;
        check_observation(Some("changed"));
        let versions = json_response(client.get(&versions_url), StatusCode::OK).await;
        let target = &versions[0]["version_id_ms"];
        let history_url = format!("{versions_url}/{target}");
        let references = json!({"left": {"paste_id": paste_id}, "right": {"paste_id": paste_id}});
        for route in ["diff", "equal"] {
            json_response(
                client.post(format!("{base}/api/{route}")).json(&references),
                StatusCode::OK,
            )
            .await;
        }
        check_empty();

        for (operation, content) in [
            ("duplicate", "changed"),
            ("restore", "original"),
            ("reset-hard", "original"),
        ] {
            json_response(
                client.post(format!("{history_url}/{operation}")),
                StatusCode::OK,
            )
            .await;
            check_observation(Some(content));
        }

        let folder = json_response(
            client
                .post(format!("{base}/api/folder"))
                .json(&json!({"name": "folder"})),
            StatusCode::OK,
        )
        .await;
        check_observation(Some("original"));
        let folder_id = folder["id"].as_str().expect("folder ID");
        let folder_url = format!("{base}/api/folder/{folder_id}");
        let foldered = json_response(
            client
                .post(format!("{base}/api/paste"))
                .json(&json!({"content": "in folder", "folder_id": folder_id})),
            StatusCode::OK,
        )
        .await;
        check_observation(Some("original"));
        let foldered_id = foldered["id"].as_str().expect("paste ID");
        let foldered_url = format!("{base}/api/paste/{foldered_id}");
        json_response(
            client
                .put(&folder_url)
                .json(&json!({"name": "renamed folder"})),
            StatusCode::OK,
        )
        .await;
        check_observation(Some("original"));
        json_response(client.delete(&folder_url), StatusCode::OK).await;
        check_observation(Some("original"));
        json_response(client.delete(&folder_url), StatusCode::NOT_FOUND).await;
        let row = json_response(client.get(&foldered_url), StatusCode::OK).await;
        assert!(row["folder_id"].is_null());
        check_empty();

        json_response(client.delete(&paste_url), StatusCode::OK).await;
        check_observation(None);
        json_response(client.delete(&paste_url), StatusCode::NOT_FOUND).await;
        check_empty();
    }
}
