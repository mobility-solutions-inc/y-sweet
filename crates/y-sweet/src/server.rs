use anyhow::{anyhow, Context, Result};
use axum::{
    body::Bytes,
    extract::{
        ws::{Message, WebSocket},
        DefaultBodyLimit, FromRequestParts, Path, Query, Request, State, WebSocketUpgrade,
    },
    http::{
        header::{HeaderMap, HeaderName},
        request::Parts,
        StatusCode,
    },
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use axum_extra::typed_header::TypedHeader;
use dashmap::{mapref::one::MappedRef, DashMap};
use futures::{stream, SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    convert::Infallible,
    sync::{Arc, Mutex, RwLock, Weak},
    time::Duration,
};
use tokio::{
    net::TcpListener,
    sync::{
        mpsc::{channel, Receiver},
        OwnedMutexGuard,
    },
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};
use tracing::{span, Instrument, Level};
use url::Url;
use y_sweet_core::{
    api_types::{
        validate_doc_name, AuthDocRequest, Authorization, ClientToken, DocCreationRequest,
        NewDocResponse,
    },
    auth::{Authenticator, ExpirationTimeEpochMillis, DEFAULT_EXPIRATION_SECONDS},
    doc_connection::DocConnection,
    doc_sync::DocWithSyncKv,
    store::{Store, StoreError},
    sync::awareness::Awareness,
    sync_kv::SyncKv,
};

const PLANE_VERIFIED_USER_DATA_HEADER: &str = "x-verified-user-data";

// Every 20 seconds, we send a ping to the client.
const PING_EVERY: Duration = Duration::from_secs(20);
// If we haven't received a pong in the last 40 seconds, we close the connection.
// All modern browsers will respond to websocket pings with a pong message.
const PONG_TIMEOUT: Duration = Duration::from_secs(40);
// How long to wait for a close frame to be sent before giving up on a timed-out connection.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(1);
// How long a shutdown waits for open requests. Docker kills a server that takes longer than 10
// seconds to stop, so this leaves time to save.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);
// How long the store has to answer a check, before the server reports that it doesn't work.
const CHECK_STORE_TIMEOUT: Duration = Duration::from_secs(10);

fn current_time_epoch_millis() -> u64 {
    let now = std::time::SystemTime::now();
    let duration_since_epoch = now.duration_since(std::time::UNIX_EPOCH).unwrap();
    duration_since_epoch.as_millis() as u64
}

#[derive(Debug)]
pub struct AppError(StatusCode, anyhow::Error);
impl std::error::Error for AppError {}
impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        if self.0.is_server_error() {
            tracing::error!("Request failed: {:#}", self.1);
        }
        (self.0, format!("Something went wrong: {}", self.1)).into_response()
    }
}
impl<E> From<(StatusCode, E)> for AppError
where
    E: Into<anyhow::Error>,
{
    fn from((status_code, err): (StatusCode, E)) -> Self {
        Self(status_code, err.into())
    }
}
impl std::fmt::Display for AppError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Status code: {} {}", self.0, self.1)?;
        Ok(())
    }
}

/// A lock for each document. A lock only exists while something holds it or waits for it.
#[derive(Default)]
struct DocLocks(Mutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>);

impl DocLocks {
    async fn lock(&self, doc_id: &str) -> OwnedMutexGuard<()> {
        let lock = {
            let mut locks = self.0.lock().unwrap();
            let lock = locks
                .get(doc_id)
                .and_then(Weak::upgrade)
                .unwrap_or_default();
            locks.retain(|_, lock| lock.strong_count() > 0);
            locks.insert(doc_id.to_owned(), Arc::downgrade(&lock));
            lock
        };
        lock.lock_owned().await
    }
}

pub struct Server {
    docs: Arc<DashMap<String, DocWithSyncKv>>,
    /// Held while a document is loaded.
    load_locks: DocLocks,
    doc_worker_tracker: TaskTracker,
    socket_tracker: TaskTracker,
    store: Option<Arc<Box<dyn Store>>>,
    checkpoint_freq: Duration,
    authenticator: Option<Authenticator>,
    url_prefix: Option<Url>,
    cancellation_token: CancellationToken,
    /// Whether to garbage collect docs that are no longer in use.
    /// Disabled for single-doc mode, since we only have one doc.
    doc_gc: bool,
    max_body_size: Option<usize>,
    /// Whether to skip garbage collection in Yrs documents.
    skip_gc: bool,
}

impl Server {
    pub async fn new(
        store: Option<Box<dyn Store>>,
        checkpoint_freq: Duration,
        authenticator: Option<Authenticator>,
        url_prefix: Option<Url>,
        cancellation_token: CancellationToken,
        doc_gc: bool,
        max_body_size: Option<usize>,
        skip_gc: bool,
    ) -> Result<Self> {
        Ok(Self {
            docs: Arc::new(DashMap::new()),
            load_locks: DocLocks::default(),
            doc_worker_tracker: TaskTracker::new(),
            socket_tracker: TaskTracker::new(),
            store: store.map(Arc::new),
            checkpoint_freq,
            authenticator,
            url_prefix,
            cancellation_token,
            doc_gc,
            max_body_size,
            skip_gc,
        })
    }

    pub async fn doc_exists(&self, doc_id: &str) -> Result<bool> {
        if self.docs.contains_key(doc_id) {
            return Ok(true);
        }
        if let Some(store) = &self.store {
            store
                .exists(&format!("{}/data.ysweet", doc_id))
                .await
                .with_context(|| format!("Failed to look up doc {doc_id:?}"))
        } else {
            Ok(false)
        }
    }

    async fn check_doc_exists(&self, doc_id: &str) -> Result<(), AppError> {
        let exists = self
            .doc_exists(doc_id)
            .await
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
        if !exists {
            Err((StatusCode::NOT_FOUND, anyhow!("Doc {} not found", doc_id)))?;
        }
        Ok(())
    }

    pub async fn create_doc(&self) -> Result<String> {
        let doc_id = nanoid::nanoid!();
        self.load_doc(&doc_id)
            .await
            .context("Failed to create doc")?;
        tracing::info!(doc_id=?doc_id, "Created doc");
        Ok(doc_id)
    }

    pub async fn load_doc(&self, doc_id: &str) -> Result<()> {
        // Several requests can ask for a document at once, for example when its clients reconnect
        // after a restart. Load it once, so that they all edit the same copy.
        let _lock = self.load_locks.lock(doc_id).await;
        if self.docs.contains_key(doc_id) {
            return Ok(());
        }

        let (send, recv) = channel(1024);

        let dwskv = DocWithSyncKv::new(
            doc_id,
            self.store.clone(),
            move || {
                // This fails for an edit that arrives during a shutdown, after the save loop has
                // ended. `serve_internal` saves those edits.
                let _ = send.try_send(());
            },
            self.skip_gc,
        )
        .await?;

        dwskv
            .sync_kv()
            .persist()
            .await
            .map_err(|e| anyhow!("Error persisting: {:?}", e))?;

        {
            let sync_kv = dwskv.sync_kv();
            let checkpoint_freq = self.checkpoint_freq;
            let doc_id = doc_id.to_string();
            let cancellation_token = self.cancellation_token.clone();

            // Spawn a task to save the document to the store when it changes.
            self.doc_worker_tracker.spawn(
                Self::doc_persistence_worker(
                    recv,
                    sync_kv,
                    checkpoint_freq,
                    doc_id.clone(),
                    cancellation_token.clone(),
                )
                .instrument(span!(Level::INFO, "save_loop", doc_id=?doc_id)),
            );

            if self.doc_gc {
                self.doc_worker_tracker.spawn(
                    Self::doc_gc_worker(
                        self.docs.clone(),
                        doc_id.clone(),
                        checkpoint_freq,
                        cancellation_token,
                    )
                    .instrument(span!(Level::INFO, "gc_loop", doc_id=?doc_id)),
                );
            }
        }

        self.docs.insert(doc_id.to_string(), dwskv);
        Ok(())
    }

    async fn doc_gc_worker(
        docs: Arc<DashMap<String, DocWithSyncKv>>,
        doc_id: String,
        checkpoint_freq: Duration,
        cancellation_token: CancellationToken,
    ) {
        let mut checkpoints_without_refs = 0;

        loop {
            tokio::select! {
                _ = tokio::time::sleep(checkpoint_freq) => {
                    if let Some(doc) = docs.get(&doc_id) {
                        let awareness = Arc::downgrade(&doc.awareness());
                        if awareness.strong_count() > 1 {
                            checkpoints_without_refs = 0;
                            tracing::debug!("doc is still alive - it has {} references", awareness.strong_count());
                        } else {
                            checkpoints_without_refs += 1;
                            tracing::info!("doc has only one reference, candidate for GC. checkpoints_without_refs: {}", checkpoints_without_refs);
                        }
                    } else {
                        break;
                    }

                    if checkpoints_without_refs >= 2 {
                        // Only unload a saved document. Otherwise the next request would load an
                        // old version of it. No request can use the document during this check.
                        if let Some((_, doc)) = docs.remove_if(&doc_id, |_, doc| doc.can_unload()) {
                            tracing::info!("GCing doc");
                            doc.sync_kv().shutdown();
                            break;
                        }
                    }
                }
                _ = cancellation_token.cancelled() => {
                    break;
                }
            };
        }
        tracing::info!("Exiting gc_loop");
    }

    async fn doc_persistence_worker(
        mut recv: Receiver<()>,
        sync_kv: Arc<SyncKv>,
        checkpoint_freq: Duration,
        doc_id: String,
        cancellation_token: CancellationToken,
    ) {
        let mut last_save = std::time::Instant::now();

        loop {
            let is_done = tokio::select! {
                v = recv.recv() => v.is_none(),
                _ = cancellation_token.cancelled() => true,
                _ = tokio::time::sleep(checkpoint_freq) => {
                    sync_kv.is_shutdown()
                }
            };

            tracing::info!("Received signal. done: {}", is_done);
            let now = std::time::Instant::now();
            if !is_done && now - last_save < checkpoint_freq {
                let sleep = tokio::time::sleep(checkpoint_freq - (now - last_save));
                tokio::pin!(sleep);
                tracing::info!("Throttling.");

                loop {
                    tokio::select! {
                        _ = &mut sleep => {
                            break;
                        }
                        v = recv.recv() => {
                            tracing::info!("Received dirty while throttling.");
                            if v.is_none() {
                                break;
                            }
                        }
                        _ = cancellation_token.cancelled() => {
                            tracing::info!("Received cancellation while throttling.");
                            break;
                        }

                    }
                    tracing::info!("Done throttling.");
                }
            }
            tracing::info!("Persisting.");
            if let Err(e) = sync_kv.persist().await {
                tracing::error!(?e, "Error persisting.");
            } else {
                tracing::info!("Done persisting.");
            }
            last_save = std::time::Instant::now();

            if is_done {
                break;
            }
        }
        tracing::info!("Terminating loop for {}", doc_id);
    }

    pub async fn get_or_create_doc(
        &self,
        doc_id: &str,
    ) -> Result<MappedRef<String, DocWithSyncKv, DocWithSyncKv>> {
        // The document can be unloaded at any time until this gets a reference to it.
        loop {
            if let Some(doc) = self.docs.get(doc_id) {
                return Ok(doc.map(|d| d));
            }
            tracing::info!(doc_id=?doc_id, "Loading doc");
            self.load_doc(doc_id)
                .await
                .with_context(|| format!("Failed to load doc {doc_id:?}"))?;
        }
    }

    pub fn check_auth(
        &self,
        auth_header: Option<TypedHeader<headers::Authorization<headers::authorization::Bearer>>>,
    ) -> Result<(), AppError> {
        if let Some(auth) = &self.authenticator {
            if let Some(TypedHeader(headers::Authorization(bearer))) = auth_header {
                if let Ok(()) =
                    auth.verify_server_token(bearer.token(), current_time_epoch_millis())
                {
                    return Ok(());
                }
            }
            Err((StatusCode::UNAUTHORIZED, anyhow!("Unauthorized.")))?
        } else {
            Ok(())
        }
    }

    pub async fn redact_error_middleware(req: Request, next: Next) -> impl IntoResponse {
        let resp = next.run(req).await;
        if resp.status().is_server_error() || resp.status().is_client_error() {
            // If we should redact errors, copy over only the status code and
            // not the response body.
            return resp.status().into_response();
        }
        resp
    }

    pub fn routes(self: &Arc<Self>) -> Router {
        Router::new()
            .route("/ready", get(ready))
            .route("/check_store", post(check_store))
            .route("/check_store", get(check_store_deprecated))
            .route("/doc/ws/{doc_id}", get(handle_socket_upgrade_deprecated))
            .route("/doc/new", post(new_doc))
            .route("/doc/{doc_id}/auth", post(auth_doc))
            .route("/doc/{doc_id}/as-update", get(get_doc_as_update_deprecated))
            .route("/doc/{doc_id}/update", post(update_doc_deprecated))
            .route("/d/{doc_id}/as-update", get(get_doc_as_update))
            .route("/d/{doc_id}/update", post(update_doc))
            .route(
                "/d/{doc_id}/ws/{doc_id2}",
                get(handle_socket_upgrade_full_path),
            )
            .with_state(self.clone())
    }

    pub fn single_doc_routes(self: &Arc<Self>) -> Router {
        Router::new()
            .route("/ws/{doc_id}", get(handle_socket_upgrade_single))
            .route("/as-update", get(get_doc_as_update_single))
            .route("/update", post(update_doc_single))
            .with_state(self.clone())
    }

    async fn serve_internal(
        self: Arc<Self>,
        listener: TcpListener,
        redact_errors: bool,
        routes: Router,
        shutdown_timeout: Duration,
    ) -> Result<()> {
        let token = self.cancellation_token.clone();

        let mut app = if let Some(max_body_size) = self.max_body_size {
            routes.layer(DefaultBodyLimit::max(max_body_size))
        } else {
            routes
        };

        if redact_errors {
            app = app.layer(middleware::from_fn(Self::redact_error_middleware));
        }

        let connections = async {
            axum::serve(listener, app.into_make_service())
                .with_graceful_shutdown(async move { token.cancelled().await })
                .await?;

            // Axum has finished every request, but it doesn't wait for sockets.
            self.socket_tracker.close();
            self.socket_tracker.wait().await;
            std::io::Result::Ok(())
        };
        let timeout = async {
            self.cancellation_token.cancelled().await;
            tokio::time::sleep(shutdown_timeout).await;
        };
        tokio::select! {
            result = connections => result?,
            _ = timeout => tracing::warn!("Some requests are still open. Shutting down without them."),
        }

        self.doc_worker_tracker.close();
        self.doc_worker_tracker.wait().await;

        // The save loops ended when the shutdown began. Save the edits that arrived after that. One
        // doc after the other would take too long if the store is slow, and all at once could need
        // more connections than the system allows.
        let docs: Vec<_> = self.docs.iter().map(|doc| doc.sync_kv()).collect();
        stream::iter(docs)
            .for_each_concurrent(100, |sync_kv| async move {
                if let Err(e) = sync_kv.persist().await {
                    tracing::error!(?e, "Error persisting.");
                }
            })
            .await;

        Ok(())
    }

    pub async fn serve(self, listener: TcpListener, redact_errors: bool) -> Result<()> {
        let s = Arc::new(self);
        let routes = s.routes();
        s.serve_internal(listener, redact_errors, routes, SHUTDOWN_TIMEOUT)
            .await
    }

    pub async fn serve_doc(self, listener: TcpListener, redact_errors: bool) -> Result<()> {
        let s = Arc::new(self);
        let routes = s.single_doc_routes();
        s.serve_internal(listener, redact_errors, routes, SHUTDOWN_TIMEOUT)
            .await
    }

    fn verify_doc_token(&self, token: Option<&str>, doc: &str) -> Result<Authorization, AppError> {
        if let Some(authenticator) = &self.authenticator {
            if let Some(token) = token {
                let authorization = authenticator
                    .verify_doc_token(token, doc, current_time_epoch_millis())
                    .map_err(|e| (StatusCode::UNAUTHORIZED, e))?;
                Ok(authorization)
            } else {
                Err((StatusCode::UNAUTHORIZED, anyhow!("No token provided.")))?
            }
        } else {
            Ok(Authorization::Full)
        }
    }

    fn get_single_doc_id(&self) -> Result<String, AppError> {
        self.docs
            .iter()
            .next()
            .map(|entry| entry.key().clone())
            .ok_or_else(|| AppError(StatusCode::NOT_FOUND, anyhow!("No document found")))
    }
}

#[derive(Deserialize)]
struct HandlerParams {
    token: Option<String>,
}

async fn get_doc_as_update(
    State(server_state): State<Arc<Server>>,
    Path(doc_id): Path<String>,
    AuthHeader(auth_header): AuthHeader,
) -> Result<Response, AppError> {
    // All authorization types allow reading the document.
    let token = get_token_from_header(auth_header);
    let _ = server_state.verify_doc_token(token.as_deref(), &doc_id)?;

    let dwskv = server_state
        .get_or_create_doc(&doc_id)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;

    let update = dwskv.as_update();
    tracing::debug!("update: {:?}", update);
    Ok(update.into_response())
}

async fn get_doc_as_update_deprecated(
    Path(doc_id): Path<String>,
    State(server_state): State<Arc<Server>>,
    auth_header: AuthHeader,
) -> Result<Response, AppError> {
    tracing::warn!("/doc/:doc_id/as-update is deprecated; call /doc/:doc_id/auth instead and then call as-update on the returned base URL.");
    get_doc_as_update(State(server_state), Path(doc_id), auth_header).await
}

async fn update_doc_deprecated(
    Path(doc_id): Path<String>,
    State(server_state): State<Arc<Server>>,
    auth_header: AuthHeader,
    body: Bytes,
) -> Result<Response, AppError> {
    tracing::warn!("/doc/:doc_id/update is deprecated; call /doc/:doc_id/auth instead and then call update on the returned base URL.");
    update_doc(Path(doc_id), State(server_state), auth_header, body).await
}

async fn get_doc_as_update_single(
    State(server_state): State<Arc<Server>>,
    auth_header: AuthHeader,
) -> Result<Response, AppError> {
    let doc_id = server_state.get_single_doc_id()?;
    get_doc_as_update(State(server_state), Path(doc_id), auth_header).await
}

async fn update_doc(
    Path(doc_id): Path<String>,
    State(server_state): State<Arc<Server>>,
    AuthHeader(auth_header): AuthHeader,
    body: Bytes,
) -> Result<Response, AppError> {
    let token = get_token_from_header(auth_header);
    let authorization = server_state.verify_doc_token(token.as_deref(), &doc_id)?;
    update_doc_inner(doc_id, server_state, authorization, body).await
}

async fn update_doc_inner(
    doc_id: String,
    server_state: Arc<Server>,
    authorization: Authorization,
    body: Bytes,
) -> Result<Response, AppError> {
    if !matches!(authorization, Authorization::Full) {
        return Err(AppError(StatusCode::FORBIDDEN, anyhow!("Unauthorized.")));
    }

    let dwskv = server_state
        .get_or_create_doc(&doc_id)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;

    dwskv
        .apply_update(&body)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;

    Ok(StatusCode::OK.into_response())
}

async fn update_doc_single(
    State(server_state): State<Arc<Server>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, AppError> {
    let doc_id = server_state.get_single_doc_id()?;
    // the doc server is meant to be run in Plane, so we expect verified plane
    // headers to be used for authorization.
    let authorization = get_authorization_from_plane_header(headers)?;
    update_doc_inner(doc_id, server_state, authorization, body).await
}

async fn handle_socket_upgrade(
    ws: WebSocketUpgrade,
    Path(doc_id): Path<String>,
    authorization: Authorization,
    State(server_state): State<Arc<Server>>,
) -> Result<Response, AppError> {
    // A read-only client can open any document that exists, but it can't create one.
    if !matches!(authorization, Authorization::Full) {
        server_state.check_doc_exists(&doc_id).await?;
    }

    let dwskv = server_state
        .get_or_create_doc(&doc_id)
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;
    let awareness = dwskv.awareness();
    let cancellation_token = server_state.cancellation_token.clone();
    let tracker_token = server_state.socket_tracker.token();

    Ok(ws.on_upgrade(move |socket| async move {
        handle_socket(
            socket,
            awareness,
            authorization,
            cancellation_token,
            PING_EVERY,
            PONG_TIMEOUT,
        )
        .await;
        drop(tracker_token);
    }))
}

async fn handle_socket_upgrade_deprecated(
    ws: WebSocketUpgrade,
    Path(doc_id): Path<String>,
    Query(params): Query<HandlerParams>,
    State(server_state): State<Arc<Server>>,
) -> Result<Response, AppError> {
    tracing::warn!(
        "/doc/ws/:doc_id is deprecated; call /doc/:doc_id/auth instead and use the returned URL."
    );
    let authorization = server_state.verify_doc_token(params.token.as_deref(), &doc_id)?;
    handle_socket_upgrade(ws, Path(doc_id), authorization, State(server_state)).await
}

async fn handle_socket_upgrade_full_path(
    ws: WebSocketUpgrade,
    Path((doc_id, doc_id2)): Path<(String, String)>,
    Query(params): Query<HandlerParams>,
    State(server_state): State<Arc<Server>>,
) -> Result<Response, AppError> {
    if doc_id != doc_id2 {
        return Err(AppError(
            StatusCode::BAD_REQUEST,
            anyhow!("For Yjs compatibility, the doc_id appears twice in the URL. It must be the same in both places, but we got {} and {}.", doc_id, doc_id2),
        ));
    }
    let authorization = server_state.verify_doc_token(params.token.as_deref(), &doc_id)?;
    handle_socket_upgrade(ws, Path(doc_id), authorization, State(server_state)).await
}

async fn handle_socket_upgrade_single(
    ws: WebSocketUpgrade,
    Path(doc_id): Path<String>,
    headers: HeaderMap,
    State(server_state): State<Arc<Server>>,
) -> Result<Response, AppError> {
    let single_doc_id = server_state.get_single_doc_id()?;
    if doc_id != single_doc_id {
        return Err(AppError(
            StatusCode::NOT_FOUND,
            anyhow!("Document not found"),
        ));
    }

    // the doc server is meant to be run in Plane, so we expect verified plane
    // headers to be used for authorization.
    let authorization = get_authorization_from_plane_header(headers)?;
    handle_socket_upgrade(ws, Path(single_doc_id), authorization, State(server_state)).await
}

async fn handle_socket(
    socket: WebSocket,
    awareness: Arc<RwLock<Awareness>>,
    authorization: Authorization,
    cancellation_token: CancellationToken,
    ping_every: Duration,
    pong_timeout: Duration,
) {
    let (mut sink, mut stream) = socket.split();
    let (send, mut recv) = channel(1024);

    let last_pong = Arc::new(RwLock::new(tokio::time::Instant::now()));
    let last_pong_clone = last_pong.clone();

    // If this task ends (pong timeout or send error), the main loop below ends too, so that
    // the DocConnection is dropped and the client's awareness state is cleared.
    let mut sender_task = tokio::spawn(async move {
        let mut ticker = tokio::time::interval(ping_every);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        loop {
            tokio::select! {
                msg = recv.recv() => {
                    let Some(msg) = msg else {
                        break;
                    };
                    if let Err(e) = sink.send(Message::Binary(msg)).await {
                        tracing::info!(?e, "Error sending message, closing connection");
                        break;
                    }
                }
                _ = ticker.tick() => {
                    if last_pong_clone.read().expect("Failed to get read lock on last_pong").elapsed() > pong_timeout {
                        tracing::info!("Pong timeout, closing connection");
                        // Best effort; the peer may be gone, so don't wait on it.
                        let _ = tokio::time::timeout(CLOSE_TIMEOUT, sink.send(Message::Close(None))).await;
                        break;
                    }
                    if let Err(e) = sink.send(Message::Ping(Bytes::new())).await {
                        tracing::info!(?e, "Error sending ping, closing connection");
                        break;
                    }
                }
            }
        }
    });

    let connection = DocConnection::new(awareness, authorization, move |bytes| {
        if let Err(e) = send.try_send(Bytes::copy_from_slice(bytes)) {
            tracing::warn!(?e, "Error sending message");
        }
    });

    loop {
        tokio::select! {
            msg = stream.next() => {
                let Some(msg) = msg else {
                    break;
                };
                let msg = match msg {
                    Ok(Message::Binary(bytes)) => bytes,
                    Ok(Message::Close(_)) => break,
                    Ok(Message::Pong(_)) => {
                        *last_pong.write().expect("Failed to get write lock on last_pong") = tokio::time::Instant::now();
                        continue;
                    }
                    Err(_e) => {
                        // The stream will complain about things like
                        // connections being lost without handshake.
                        continue;
                    }
                    msg => {
                        tracing::warn!(?msg, "Received non-binary message");
                        continue;
                    }
                };

                if let Err(e) = connection.send(&msg).await {
                    tracing::warn!(?e, "Error handling message");
                }
            }
            _ = &mut sender_task => {
                tracing::debug!("Closing doc connection because sender task ended...");
                break;
            }
            _ = cancellation_token.cancelled() => {
                tracing::debug!("Closing doc connection due to server cancel...");
                break;
            }
        }
    }

    sender_task.abort();
}

async fn check_store(
    AuthHeader(auth_header): AuthHeader,
    State(server_state): State<Arc<Server>>,
) -> Result<Json<Value>, AppError> {
    server_state.check_auth(auth_header)?;

    let Some(store) = &server_state.store else {
        return Ok(Json(json!({"ok": false, "error": "No store set."})));
    };

    let result = tokio::time::timeout(CHECK_STORE_TIMEOUT, store.check())
        .await
        .unwrap_or_else(|_| {
            let reason = format!("No answer within {CHECK_STORE_TIMEOUT:?}.");
            Err(StoreError::ConnectionError(reason))
        });
    if let Err(e) = result {
        tracing::error!("Store check failed: {e}");
        return Ok(Json(json!({"ok": false, "error": e.summary()})));
    }
    Ok(Json(json!({"ok": true})))
}

async fn check_store_deprecated(
    auth_header: AuthHeader,
    State(server_state): State<Arc<Server>>,
) -> Result<Json<Value>, AppError> {
    tracing::warn!(
        "GET check_store is deprecated, use POST check_store with an empty body instead."
    );
    check_store(auth_header, State(server_state)).await
}

/// Always returns a 200 OK response, as long as we are listening.
async fn ready() -> Result<Json<Value>, AppError> {
    Ok(Json(json!({"ok": true})))
}

async fn new_doc(
    AuthHeader(auth_header): AuthHeader,
    State(server_state): State<Arc<Server>>,
    Json(body): Json<DocCreationRequest>,
) -> Result<Json<NewDocResponse>, AppError> {
    server_state.check_auth(auth_header)?;

    let doc_id = if let Some(doc_id) = body.doc_id {
        if !validate_doc_name(doc_id.as_str()) {
            Err((StatusCode::BAD_REQUEST, anyhow!("Invalid document name")))?
        }

        server_state
            .get_or_create_doc(doc_id.as_str())
            .await
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?;

        doc_id
    } else {
        server_state
            .create_doc()
            .await
            .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e))?
    };

    Ok(Json(NewDocResponse { doc_id }))
}

async fn auth_doc(
    AuthHeader(auth_header): AuthHeader,
    TypedHeader(host): TypedHeader<headers::Host>,
    State(server_state): State<Arc<Server>>,
    Path(doc_id): Path<String>,
    body: Option<Json<AuthDocRequest>>,
) -> Result<Json<ClientToken>, AppError> {
    server_state.check_auth(auth_header)?;

    let Json(AuthDocRequest {
        authorization,
        valid_for_seconds,
        ..
    }) = body.unwrap_or_default();

    server_state.check_doc_exists(&doc_id).await?;

    let valid_for_seconds = valid_for_seconds.unwrap_or(DEFAULT_EXPIRATION_SECONDS);
    let expiration_time =
        ExpirationTimeEpochMillis(current_time_epoch_millis() + valid_for_seconds * 1000);

    let token = if let Some(auth) = &server_state.authenticator {
        let token = auth.gen_doc_token(&doc_id, authorization, expiration_time);
        Some(token)
    } else {
        None
    };

    let url = if let Some(url_prefix) = &server_state.url_prefix {
        let mut url = url_prefix.clone();
        let scheme = if url.scheme() == "https" { "wss" } else { "ws" };
        url.set_scheme(scheme).unwrap();
        url = url.join(&format!("/d/{doc_id}/ws")).unwrap();
        url.to_string()
    } else {
        format!("ws://{host}/d/{doc_id}/ws")
    };

    let base_url = if let Some(url_prefix) = &server_state.url_prefix {
        let mut url_prefix = url_prefix.to_string();
        if !url_prefix.ends_with('/') {
            url_prefix = format!("{url_prefix}/");
        }

        format!("{url_prefix}d/{doc_id}")
    } else {
        format!("http://{host}/d/{doc_id}")
    };

    Ok(Json(ClientToken {
        url,
        base_url: Some(base_url),
        doc_id,
        token,
        authorization,
    }))
}

/// The `Authorization: Bearer` header, or `None` if it is missing or malformed.
///
/// axum 0.7's `Option<TypedHeader<_>>` treated a malformed header (for example `Basic`
/// credentials added by a proxy) as missing. axum 0.8's rejects it with a 400 instead. This
/// keeps the old behavior: such requests get a 401 when auth is on, and are allowed when it
/// is off.
struct AuthHeader(Option<TypedHeader<headers::Authorization<headers::authorization::Bearer>>>);

impl<S: Send + Sync> FromRequestParts<S> for AuthHeader {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        Ok(Self(
            TypedHeader::from_request_parts(parts, state).await.ok(),
        ))
    }
}

fn get_token_from_header(
    auth_header: Option<TypedHeader<headers::Authorization<headers::authorization::Bearer>>>,
) -> Option<String> {
    if let Some(TypedHeader(headers::Authorization(bearer))) = auth_header {
        Some(bearer.token().to_string())
    } else {
        None
    }
}

#[derive(Deserialize)]
struct PlaneVerifiedUserData {
    authorization: Authorization,
}

fn get_authorization_from_plane_header(headers: HeaderMap) -> Result<Authorization, AppError> {
    if let Some(token) = headers.get(HeaderName::from_static(PLANE_VERIFIED_USER_DATA_HEADER)) {
        let token_str = token.to_str().map_err(|e| (StatusCode::BAD_REQUEST, e))?;
        let user_data: PlaneVerifiedUserData =
            serde_json::from_str(token_str).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
        Ok(user_data.authorization)
    } else {
        Err((StatusCode::UNAUTHORIZED, anyhow!("No token provided.")))?
    }
}

#[cfg(test)]
mod test {
    use super::*;
    use crate::stores::filesystem::FileSystemStore;
    use futures::FutureExt;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpStream,
        task::JoinHandle,
    };
    use y_sweet_core::{api_types::Authorization, store::Result as StoreResult};
    use yrs::{GetString, ReadTxn, Text, Transact};

    #[tokio::test]
    async fn test_auth_doc() {
        let server_state = Server::new(
            None,
            Duration::from_secs(60),
            None,
            None,
            CancellationToken::new(),
            true,
            None,
            false,
        )
        .await
        .unwrap();

        let doc_id = server_state.create_doc().await.unwrap();

        let token = auth_doc(
            AuthHeader(None),
            TypedHeader(headers::Host::from(http::uri::Authority::from_static(
                "localhost",
            ))),
            State(Arc::new(server_state)),
            Path(doc_id.clone()),
            Some(Json(AuthDocRequest {
                authorization: Authorization::Full,
                user_id: None,
                valid_for_seconds: None,
            })),
        )
        .await
        .unwrap();

        let expected_url = format!("ws://localhost/d/{doc_id}/ws");
        assert_eq!(token.url, expected_url);
        assert_eq!(token.doc_id, doc_id);
        assert!(token.token.is_none());
    }

    /// axum 0.8 panics on old-style `/:param` captures when building the router.
    #[tokio::test]
    async fn test_routes_build() {
        let server_state = Arc::new(
            Server::new(
                None,
                Duration::from_secs(60),
                None,
                None,
                CancellationToken::new(),
                true,
                None,
                false,
            )
            .await
            .unwrap(),
        );
        let _ = server_state.routes();
        let _ = server_state.single_doc_routes();
    }

    #[tokio::test]
    async fn test_auth_header_extractor() {
        async fn extract(value: Option<&str>) -> Option<String> {
            let mut builder = http::Request::builder();
            if let Some(value) = value {
                builder = builder.header("authorization", value);
            }
            let (mut parts, _) = builder.body(()).unwrap().into_parts();
            let Ok(AuthHeader(header)) = AuthHeader::from_request_parts(&mut parts, &()).await;
            get_token_from_header(header)
        }

        assert_eq!(extract(Some("Bearer abc")).await, Some("abc".to_string()));
        assert_eq!(extract(None).await, None);
        // Malformed headers count as missing rather than rejecting the request.
        assert_eq!(extract(Some("Basic dXNlcjpwYXNz")).await, None);
        assert_eq!(extract(Some("Bearer")).await, None);
    }

    #[tokio::test]
    async fn test_auth_doc_with_prefix() {
        let prefix: Url = "https://foo.bar".parse().unwrap();
        let server_state = Server::new(
            None,
            Duration::from_secs(60),
            None,
            Some(prefix),
            CancellationToken::new(),
            true,
            None,
            false,
        )
        .await
        .unwrap();

        let doc_id = server_state.create_doc().await.unwrap();

        let token = auth_doc(
            AuthHeader(None),
            TypedHeader(headers::Host::from(http::uri::Authority::from_static(
                "localhost",
            ))),
            State(Arc::new(server_state)),
            Path(doc_id.clone()),
            None,
        )
        .await
        .unwrap();

        let expected_url = format!("wss://foo.bar/d/{doc_id}/ws");
        assert_eq!(token.url, expected_url);
        assert_eq!(token.doc_id, doc_id);
        assert!(token.token.is_none());
    }

    fn temp_dir() -> std::path::PathBuf {
        std::env::temp_dir().join(format!("y-sweet-test-{}", nanoid::nanoid!()))
    }

    async fn server_with_store(store: impl Store + 'static, auth: Option<Authenticator>) -> Server {
        Server::new(
            Some(Box::new(store)),
            Duration::from_secs(60),
            auth,
            None,
            CancellationToken::new(),
            true,
            None,
            false,
        )
        .await
        .unwrap()
    }

    async fn file_server(dir: &std::path::Path, auth: Option<Authenticator>) -> Server {
        server_with_store(FileSystemStore::new(dir.to_owned()).unwrap(), auth).await
    }

    /// Serves `server` until its cancellation token is cancelled.
    async fn spawn_server(
        server: &Arc<Server>,
        redact_errors: bool,
        shutdown_timeout: Duration,
    ) -> (std::net::SocketAddr, JoinHandle<Result<()>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(server.clone().serve_internal(
            listener,
            redact_errors,
            server.routes(),
            shutdown_timeout,
        ));
        (addr, handle)
    }

    #[tokio::test]
    async fn test_new_doc_is_saved_without_edits() {
        let dir = temp_dir();
        let doc_id = file_server(&dir, None).await.create_doc().await.unwrap();

        let restarted = file_server(&dir, None).await;
        assert!(restarted.doc_exists(&doc_id).await.unwrap());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// An empty store that lets other requests run while it loads a doc, like a store that is
    /// reached over a network. A check of it never ends. It saves each doc once, and gives up after
    /// 20 seconds when it should save the doc again.
    #[derive(Default)]
    struct SlowStore(DashMap<String, ()>);

    #[async_trait::async_trait]
    impl Store for SlowStore {
        async fn init(&self) -> StoreResult<()> {
            Ok(())
        }

        async fn check(&self) -> StoreResult<()> {
            std::future::pending().await
        }

        async fn get(&self, _key: &str) -> StoreResult<Option<Vec<u8>>> {
            tokio::task::yield_now().await;
            Ok(None)
        }

        async fn set(&self, key: &str, _value: Vec<u8>) -> StoreResult<()> {
            if self.0.insert(key.to_owned(), ()).is_none() {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_secs(20)).await;
            Err(StoreError::ConnectionError("Test failure".to_owned()))
        }

        async fn remove(&self, _key: &str) -> StoreResult<()> {
            Ok(())
        }

        async fn exists(&self, _key: &str) -> StoreResult<bool> {
            Ok(false)
        }
    }

    #[tokio::test]
    async fn test_requests_at_the_same_time_share_one_copy_of_a_doc() {
        let server = server_with_store(SlowStore::default(), None).await;
        let open = || async { server.get_or_create_doc("doc").await.unwrap().awareness() };

        // A request that goes away while it loads the doc doesn't block the others.
        assert!(open().now_or_never().is_none());

        let (first, second) = tokio::join!(open(), open());
        assert!(Arc::ptr_eq(&first, &second));

        // The lock for "doc" isn't kept.
        server.load_doc("other").await.unwrap();
        assert_eq!(server.load_locks.0.lock().unwrap().len(), 1);
    }

    /// Sends a request without a body, and returns the whole response.
    async fn send(addr: std::net::SocketAddr, head: &str) -> String {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let request = format!("{head}\r\nHost: x\r\nConnection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        response
    }

    #[tokio::test]
    async fn test_redact_errors() {
        for (redact_errors, expected_body) in [
            (true, ""),
            (false, "Something went wrong: No token provided."),
        ] {
            let dir = temp_dir();
            let auth = Authenticator::gen_key().unwrap();
            let server = Arc::new(file_server(&dir, Some(auth)).await);
            let (addr, _) = spawn_server(&server, redact_errors, SHUTDOWN_TIMEOUT).await;

            let response = send(addr, "GET /d/doc/as-update HTTP/1.1").await;
            let (head, body) = response.split_once("\r\n\r\n").unwrap();
            assert!(head.starts_with("HTTP/1.1 401 "), "{head}");
            assert_eq!(body, expected_body);
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[tokio::test]
    async fn test_read_only_client_can_open_a_doc_that_is_not_in_memory() {
        let dir = temp_dir();
        file_server(&dir, None)
            .await
            .load_doc("saved")
            .await
            .unwrap();

        let auth = Authenticator::gen_key().unwrap();
        let [saved, missing] = ["saved", "missing"].map(|doc_id| {
            let expiration = ExpirationTimeEpochMillis(u64::MAX);
            let token = auth.gen_doc_token(doc_id, Authorization::ReadOnly, expiration);
            format!("/d/{doc_id}/ws/{doc_id}?token={token}")
        });
        let server = Arc::new(file_server(&dir, Some(auth)).await);
        let (addr, _) = spawn_server(&server, true, SHUTDOWN_TIMEOUT).await;
        let open = |path| tokio_tungstenite::connect_async(format!("ws://{addr}{path}"));

        open(saved).await.unwrap();

        // It can't create a document.
        let error = open(missing).await.unwrap_err();
        assert_eq!(error.to_string(), "HTTP error: 404 Not Found");
        assert!(!server.doc_exists("missing").await.unwrap());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Writes what this thread logs to a file, until the guard is dropped. Messages can get lost if
    /// another test logs the same ones without this.
    fn log_to(path: &std::path::Path) -> tracing::subscriber::DefaultGuard {
        let file = std::fs::File::create(path).unwrap();
        let subscriber = tracing_subscriber::fmt().with_writer(Mutex::new(file));
        tracing::subscriber::set_default(subscriber.finish())
    }

    #[tokio::test]
    async fn test_storage_error_is_not_reported_as_a_missing_doc() {
        let dir = temp_dir();
        let auth = Authenticator::gen_key().unwrap();
        let server_token = auth.server_token().to_owned();
        let expiration = ExpirationTimeEpochMillis(u64::MAX);
        let viewer_token = auth.gen_doc_token("doc", Authorization::ReadOnly, expiration);
        let server = Arc::new(file_server(&dir, Some(auth)).await);
        let (addr, _) = spawn_server(&server, true, SHUTDOWN_TIMEOUT).await;

        let _guard = log_to(&dir.join("log"));
        // Looking for "doc/data.ysweet" fails while "doc" is a file.
        std::fs::write(dir.join("doc"), "").unwrap();

        let auth_doc = "POST /doc/doc/auth HTTP/1.1\r\nAuthorization: Bearer";
        let response = send(addr, &format!("{auth_doc} {server_token}")).await;
        assert!(response.starts_with("HTTP/1.1 500 "), "{response}");

        let url = format!("ws://{addr}/d/doc/ws/doc?token={viewer_token}");
        let error = tokio_tungstenite::connect_async(url).await.unwrap_err();
        assert_eq!(error.to_string(), "HTTP error: 500 Internal Server Error");

        let log = std::fs::read_to_string(dir.join("log")).unwrap();
        let error = r#"Failed to look up doc "doc": Error connecting to store. Not a directory"#;
        assert_eq!(log.matches(error).count(), 2, "{log}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The answer to a `check_store` request, and what the server logs meanwhile.
    async fn check_store_and_log(server: &Arc<Server>) -> (Value, String) {
        let path = temp_dir();
        let guard = log_to(&path);
        let result = check_store(AuthHeader(None), State(server.clone())).await;
        drop(guard);

        let log = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        (result.unwrap().0, log)
    }

    #[tokio::test]
    async fn test_check_store_reports_a_storage_error() {
        let dir = temp_dir();
        let server = Arc::new(file_server(&dir, None).await);
        let (answer, log) = check_store_and_log(&server).await;
        assert_eq!(answer, json!({"ok": true}));
        assert_eq!(log, "");

        // This only works for an empty folder, so the check left nothing behind.
        std::fs::remove_dir(&dir).unwrap();
        let (answer, log) = check_store_and_log(&server).await;
        assert_eq!(answer, json!({"ok": false, "error": "Connection error."}));
        let error = "Store check failed: Error connecting to store. Error writing file: No such";
        assert!(log.contains(error), "{log}");
    }

    #[tokio::test(start_paused = true)]
    async fn test_check_store_does_not_wait_forever() {
        let server = Arc::new(server_with_store(SlowStore::default(), None).await);
        let (answer, log) = check_store_and_log(&server).await;
        assert_eq!(answer, json!({"ok": false, "error": "Connection error."}));
        assert!(log.contains("No answer within 10s."), "{log}");
    }

    fn update_with_text(text: &str) -> Vec<u8> {
        let doc = yrs::Doc::new();
        let content = doc.get_or_insert_text("text");
        content.insert(&mut doc.transact_mut(), 0, text);
        let update = doc
            .transact()
            .encode_state_as_update_v1(&yrs::StateVector::default());
        update
    }

    /// The text of a document that a new server loads from `dir`.
    async fn saved_text(dir: &std::path::Path, doc_id: &str) -> String {
        let server = file_server(dir, None).await;
        let doc = server.get_or_create_doc(doc_id).await.unwrap();
        let awareness = doc.awareness();
        let awareness = awareness.read().unwrap();
        let content = awareness.doc.get_or_insert_text("text");
        let text = content.get_string(&awareness.doc.transact());
        text
    }

    /// Starts to upload an edit. Returns once the server is waiting for the edit itself.
    async fn start_upload(addr: std::net::SocketAddr, doc_id: &str, update: &[u8]) -> TcpStream {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        let head = format!(
            "POST /d/{doc_id}/update HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\
            Expect: 100-continue\r\nContent-Length: {}\r\n\r\n",
            update.len()
        );
        stream.write_all(head.as_bytes()).await.unwrap();

        let expected = b"HTTP/1.1 100 Continue\r\n\r\n";
        let mut response = vec![0; expected.len()];
        stream.read_exact(&mut response).await.unwrap();
        assert_eq!(response, expected);
        stream
    }

    #[tokio::test]
    async fn test_doc_stays_loaded_until_it_is_saved() {
        let dir = temp_dir();
        let mut server = file_server(&dir, None).await;
        server.checkpoint_freq = Duration::from_millis(10);

        let doc = server.get_or_create_doc("doc").await.unwrap();
        // Saving "doc/data.ysweet" fails while "doc" is a file.
        std::fs::remove_dir_all(dir.join("doc")).unwrap();
        std::fs::write(dir.join("doc"), "").unwrap();
        doc.apply_update(&update_with_text("edit")).unwrap();
        drop(doc);
        tokio::time::sleep(server.checkpoint_freq * 20).await;
        assert!(server.docs.contains_key("doc"));

        std::fs::remove_file(dir.join("doc")).unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while !server.doc_worker_tracker.is_empty() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .expect("The document is still loaded");
        assert!(server.docs.is_empty());
        assert_eq!(saved_text(&dir, "doc").await, "edit");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn test_shutdown_saves_an_edit_that_arrives_after_the_save_loop_ended() {
        let dir = temp_dir();
        let server = Arc::new(file_server(&dir, None).await);
        server.load_doc("doc").await.unwrap();
        let (addr, handle) = spawn_server(&server, true, SHUTDOWN_TIMEOUT).await;

        let update = update_with_text("late");
        let mut stream = start_upload(addr, "doc", &update).await;
        server.cancellation_token.cancel();
        while !server.doc_worker_tracker.is_empty() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        stream.write_all(&update).await.unwrap();

        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 200 "), "{response}");

        handle.await.unwrap().unwrap();
        assert_eq!(saved_text(&dir, "doc").await, "late");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn test_shutdown_saves_an_edit_from_an_open_socket() {
        let dir = temp_dir();
        let server = Arc::new(file_server(&dir, None).await);
        server.load_doc("doc").await.unwrap();
        let (addr, handle) = spawn_server(&server, true, SHUTDOWN_TIMEOUT).await;

        let url = format!("ws://{addr}/d/doc/ws/doc");
        let _client = tokio_tungstenite::connect_async(url).await.unwrap();
        assert_eq!(server.socket_tracker.len(), 1);

        // This stands in for a socket that is busy with an edit when the shutdown begins.
        let busy_socket = server.socket_tracker.token();
        server.cancellation_token.cancel();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!handle.is_finished());
        let doc = server.get_or_create_doc("doc").await.unwrap();
        doc.apply_update(&update_with_text("late")).unwrap();
        drop(doc);
        drop(busy_socket);

        handle.await.unwrap().unwrap();
        assert_eq!(saved_text(&dir, "doc").await, "late");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn test_shutdown_does_not_wait_forever_for_a_request() {
        let dir = temp_dir();
        let server = Arc::new(file_server(&dir, None).await);
        let (addr, handle) = spawn_server(&server, true, Duration::from_millis(100)).await;

        let edit = update_with_text("saved");
        let doc = server.get_or_create_doc("doc").await.unwrap();
        doc.apply_update(&edit).unwrap();
        drop(doc);
        let _unfinished = start_upload(addr, "doc", &edit).await;
        server.cancellation_token.cancel();

        tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("The server is still waiting for the request")
            .unwrap()
            .unwrap();
        assert_eq!(saved_text(&dir, "doc").await, "saved");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn test_shutdown_saves_many_docs_at_the_same_time() {
        let server = Arc::new(server_with_store(SlowStore::default(), None).await);
        let edit = update_with_text("edit");
        for i in 0..150 {
            let doc = server.get_or_create_doc(&format!("doc{i}")).await.unwrap();
            doc.apply_update(&edit).unwrap();
        }
        let (_, handle) = spawn_server(&server, true, SHUTDOWN_TIMEOUT).await;

        let start = tokio::time::Instant::now();
        server.cancellation_token.cancel();
        handle.await.unwrap().unwrap();
        // Each save loop tries twice, all at the same time. Then the server tries to save 100 docs
        // at the same time, and then the other 50.
        assert_eq!(start.elapsed().as_secs(), (2 + 2) * 20);
    }

    const TEST_PING_EVERY: Duration = Duration::from_millis(50);
    const TEST_PONG_TIMEOUT: Duration = Duration::from_millis(200);

    /// Serves `handle_socket` with short ping/pong timeouts. Returns the server's address and
    /// a receiver that gets a message each time `handle_socket` returns.
    async fn spawn_socket_server(
        awareness: Arc<RwLock<Awareness>>,
    ) -> (std::net::SocketAddr, Receiver<()>) {
        let (done_send, done_recv) = channel(1);
        let app = Router::new().route(
            "/ws",
            get(move |ws: WebSocketUpgrade| async move {
                ws.on_upgrade(move |socket| async move {
                    handle_socket(
                        socket,
                        awareness,
                        Authorization::Full,
                        CancellationToken::new(),
                        TEST_PING_EVERY,
                        TEST_PONG_TIMEOUT,
                    )
                    .await;
                    let _ = done_send.send(()).await;
                })
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (addr, done_recv)
    }

    /// Connects a client, sends an awareness state for it, and waits until the server has it.
    async fn connect_with_awareness(
        addr: std::net::SocketAddr,
        awareness: &Arc<RwLock<Awareness>>,
    ) -> (
        tokio_tungstenite::WebSocketStream<
            tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
        >,
        u64,
    ) {
        use yrs::updates::encoder::Encode;

        let (mut client, _) = tokio_tungstenite::connect_async(format!("ws://{addr}/ws"))
            .await
            .unwrap();

        let mut client_awareness = Awareness::new(yrs::Doc::new());
        client_awareness.set_local_state(r#"{"user":"ghost"}"#);
        let client_id = client_awareness.client_id();
        let msg =
            y_sweet_core::sync::Message::Awareness(client_awareness.update().unwrap()).encode_v1();
        client
            .send(tokio_tungstenite::tungstenite::Message::Binary(msg.into()))
            .await
            .unwrap();

        tokio::time::timeout(Duration::from_secs(5), async {
            while !awareness.read().unwrap().clients().contains_key(&client_id) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("Server never received client awareness state");

        (client, client_id)
    }

    #[tokio::test]
    async fn test_pong_timeout_closes_connection() {
        let awareness = Arc::new(RwLock::new(Awareness::new(yrs::Doc::new())));
        let (addr, mut done_recv) = spawn_socket_server(awareness.clone()).await;

        // The client never reads from the socket after this, so it never answers pings,
        // like a peer that went away without closing the TCP connection.
        let (_client, client_id) = connect_with_awareness(addr, &awareness).await;

        tokio::time::timeout(Duration::from_secs(5), done_recv.recv())
            .await
            .expect("handle_socket did not return after pong timeout");
        assert!(!awareness.read().unwrap().clients().contains_key(&client_id));
    }

    #[tokio::test]
    async fn test_responsive_client_stays_connected() {
        let awareness = Arc::new(RwLock::new(Awareness::new(yrs::Doc::new())));
        let (addr, mut done_recv) = spawn_socket_server(awareness.clone()).await;

        let (client, client_id) = connect_with_awareness(addr, &awareness).await;
        let (_client_sink, mut client_stream) = client.split();
        // Reading lets tungstenite answer pings with pongs.
        tokio::spawn(async move { while client_stream.next().await.is_some() {} });

        assert!(
            tokio::time::timeout(TEST_PONG_TIMEOUT * 4, done_recv.recv())
                .await
                .is_err(),
            "handle_socket returned while client was answering pings"
        );
        assert!(awareness.read().unwrap().clients().contains_key(&client_id));
    }
}
