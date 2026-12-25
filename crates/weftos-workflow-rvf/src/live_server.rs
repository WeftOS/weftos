use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path as AxumPath, Query, State};
use axum::http::StatusCode;
use axum::middleware;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use ed25519_dalek::SigningKey;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, Mutex, Notify};
use tracing::info;

use crate::error::Result;
use crate::live_guard::{loopback_addrs, require_guard, write_discovery, DiscoveryFile, Guard};
use crate::live_types::{CreateEventInput, LiveWorldError, LiveWorldStats, SearchEngine};
use crate::live_world::LiveRvfWorld;

struct AppState {
    world: Mutex<LiveRvfWorld>,
    stream_notify: broadcast::Sender<String>,
    shutdown: Arc<Notify>,
}

impl IntoResponse for LiveWorldError {
    fn into_response(self) -> Response {
        match self {
            LiveWorldError::NotFound(msg) => (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": "RunNotFound", "message": msg })),
            )
                .into_response(),
            LiveWorldError::HookNotFound(msg) => (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": "HookNotFound", "message": msg })),
            )
                .into_response(),
            LiveWorldError::EntityConflict(msg) => (
                StatusCode::CONFLICT,
                Json(json!({ "error": "EntityConflict", "message": msg })),
            )
                .into_response(),
            LiveWorldError::RunExpired(msg) => (
                StatusCode::GONE,
                Json(json!({ "error": "RunExpired", "message": msg })),
            )
                .into_response(),
            LiveWorldError::TooEarly {
                message,
                retry_after,
            } => (
                StatusCode::TOO_EARLY,
                Json(json!({ "error": "TooEarly", "message": message, "retryAfter": retry_after })),
            )
                .into_response(),
            LiveWorldError::InBandSuperseded {
                message,
                seq,
                seq_in_band,
            } => (
                StatusCode::PRECONDITION_FAILED,
                Json(json!({
                    "error": "InBandSuperseded",
                    "message": message,
                    "seq": seq,
                    "seqInBand": seq_in_band
                })),
            )
                .into_response(),
            LiveWorldError::BadRequest(msg) => (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "BadRequest", "message": msg })),
            )
                .into_response(),
            LiveWorldError::Internal(msg) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "error": "Internal", "message": msg })),
            )
                .into_response(),
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResolveQuery {
    resolve_data: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListRunsQuery {
    workflow_name: Option<String>,
    status: Option<String>,
    cursor: Option<String>,
    limit: Option<usize>,
    resolve_data: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListEventsQuery {
    cursor: Option<String>,
    limit: Option<usize>,
    sort_order: Option<String>,
    resolve_data: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CorrelationQuery {
    correlation_id: String,
    resolve_data: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HookTokenQuery {
    token: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListHooksQuery {
    run_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StreamWriteBody {
    run_id: String,
    name: String,
    data_b64: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StreamCloseBody {
    run_id: String,
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StreamReadQuery {
    run_id: String,
    name: String,
    start_index: Option<usize>,
    wait_ms: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StreamListQuery {
    run_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RvfSearchBody {
    text: String,
    engine: Option<SearchEngine>,
    top_k: Option<usize>,
    record_kind: Option<String>,
    status: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RvfBranchBody {
    child_path: String,
}

pub fn discovery_path_for(rvf_path: &Path) -> PathBuf {
    let mut os = rvf_path.as_os_str().to_os_string();
    os.push(".server.json");
    PathBuf::from(os)
}

async fn health(State(st): State<Arc<AppState>>) -> Json<Value> {
    let stats = st.world.lock().await.stats();
    Json(json!({ "ok": true, "rvfPath": stats.rvf_path, "fileId": stats.file_id_hex }))
}

async fn shutdown_handler(State(st): State<Arc<AppState>>) -> Json<Value> {
    st.shutdown.notify_waiters();
    Json(json!({ "shuttingDown": true }))
}

async fn create_event(
    State(st): State<Arc<AppState>>,
    Json(body): Json<CreateEventInput>,
) -> std::result::Result<Json<Value>, LiveWorldError> {
    let res = st.world.lock().await.create_event(body)?;
    Ok(Json(serde_json::to_value(res)?))
}

async fn get_run(
    State(st): State<Arc<AppState>>,
    AxumPath(run_id): AxumPath<String>,
    Query(q): Query<ResolveQuery>,
) -> std::result::Result<Json<Value>, LiveWorldError> {
    let run = st
        .world
        .lock()
        .await
        .get_run(&run_id, q.resolve_data.as_deref())?;
    Ok(Json(serde_json::to_value(run)?))
}

async fn list_runs(
    State(st): State<Arc<AppState>>,
    Query(q): Query<ListRunsQuery>,
) -> std::result::Result<Json<Value>, LiveWorldError> {
    let statuses: Option<Vec<String>> = q.status.map(|s| {
        s.split(',')
            .filter(|x| !x.is_empty())
            .map(|x| x.to_string())
            .collect()
    });
    let (runs, cursor) = st.world.lock().await.list_runs(
        q.workflow_name.as_deref(),
        statuses.as_deref(),
        q.cursor.as_deref(),
        q.limit.unwrap_or(100),
        q.resolve_data.as_deref(),
    )?;
    Ok(Json(
        json!({ "data": runs, "cursor": cursor, "hasMore": cursor.is_some() }),
    ))
}

async fn get_step(
    State(st): State<Arc<AppState>>,
    AxumPath((run_id, step_id)): AxumPath<(String, String)>,
    Query(q): Query<ResolveQuery>,
) -> std::result::Result<Json<Value>, LiveWorldError> {
    let step = st
        .world
        .lock()
        .await
        .get_step(&run_id, &step_id, q.resolve_data.as_deref())?;
    Ok(Json(serde_json::to_value(step)?))
}

async fn list_steps(
    State(st): State<Arc<AppState>>,
    AxumPath(run_id): AxumPath<String>,
    Query(q): Query<ResolveQuery>,
) -> std::result::Result<Json<Value>, LiveWorldError> {
    let steps = st
        .world
        .lock()
        .await
        .list_steps(&run_id, q.resolve_data.as_deref());
    Ok(Json(
        json!({ "data": steps, "cursor": null, "hasMore": false }),
    ))
}

async fn get_event(
    State(st): State<Arc<AppState>>,
    AxumPath((run_id, event_id)): AxumPath<(String, String)>,
) -> std::result::Result<Json<Value>, LiveWorldError> {
    let ev = st.world.lock().await.get_event(&run_id, &event_id)?;
    Ok(Json(serde_json::to_value(ev)?))
}

async fn list_events(
    State(st): State<Arc<AppState>>,
    AxumPath(run_id): AxumPath<String>,
    Query(q): Query<ListEventsQuery>,
) -> std::result::Result<Json<Value>, LiveWorldError> {
    let (data, cursor, has_more, snapshot) = st.world.lock().await.list_events(
        &run_id,
        q.cursor.as_deref(),
        q.limit,
        q.sort_order.as_deref(),
        q.resolve_data.as_deref(),
    )?;
    Ok(Json(json!({
        "data": data,
        "cursor": cursor,
        "hasMore": has_more,
        "snapshot": snapshot,
    })))
}

async fn list_events_by_correlation(
    State(st): State<Arc<AppState>>,
    Query(q): Query<CorrelationQuery>,
) -> std::result::Result<Json<Value>, LiveWorldError> {
    let data = st
        .world
        .lock()
        .await
        .list_events_by_correlation_id(&q.correlation_id, q.resolve_data.as_deref());
    Ok(Json(
        json!({ "data": data, "cursor": null, "hasMore": false }),
    ))
}

async fn get_hook(
    State(st): State<Arc<AppState>>,
    AxumPath(hook_id): AxumPath<String>,
) -> std::result::Result<Json<Value>, LiveWorldError> {
    let hook = st.world.lock().await.get_hook(&hook_id)?;
    Ok(Json(serde_json::to_value(hook)?))
}

async fn get_hook_by_token(
    State(st): State<Arc<AppState>>,
    Query(q): Query<HookTokenQuery>,
) -> std::result::Result<Json<Value>, LiveWorldError> {
    let hook = st.world.lock().await.get_hook_by_token(&q.token)?;
    Ok(Json(serde_json::to_value(hook)?))
}

async fn list_hooks(
    State(st): State<Arc<AppState>>,
    Query(q): Query<ListHooksQuery>,
) -> std::result::Result<Json<Value>, LiveWorldError> {
    let hooks = st.world.lock().await.list_hooks(q.run_id.as_deref());
    Ok(Json(
        json!({ "data": hooks, "cursor": null, "hasMore": false }),
    ))
}

async fn stream_write(
    State(st): State<Arc<AppState>>,
    Json(body): Json<StreamWriteBody>,
) -> std::result::Result<Json<Value>, LiveWorldError> {
    let key = format!("{}::{}", body.run_id, body.name);
    let idx = st
        .world
        .lock()
        .await
        .stream_write(&body.run_id, &body.name, body.data_b64)?;
    let _ = st.stream_notify.send(key);
    Ok(Json(json!({ "index": idx })))
}

async fn stream_close(
    State(st): State<Arc<AppState>>,
    Json(body): Json<StreamCloseBody>,
) -> std::result::Result<Json<Value>, LiveWorldError> {
    let key = format!("{}::{}", body.run_id, body.name);
    st.world
        .lock()
        .await
        .stream_close(&body.run_id, &body.name)?;
    let _ = st.stream_notify.send(key);
    Ok(Json(json!({ "closed": true })))
}

async fn stream_chunks(
    State(st): State<Arc<AppState>>,
    Query(q): Query<StreamReadQuery>,
) -> std::result::Result<Json<Value>, LiveWorldError> {
    let start = q.start_index.unwrap_or(0);
    let key = format!("{}::{}", q.run_id, q.name);
    let mut rx = st.stream_notify.subscribe();

    let (chunks, closed) = st
        .world
        .lock()
        .await
        .stream_get_chunks(&q.run_id, &q.name, start);
    if !chunks.is_empty() || closed || q.wait_ms.unwrap_or(0) == 0 {
        return Ok(Json(json!({ "chunks": chunks, "closed": closed })));
    }

    let deadline = Duration::from_millis(q.wait_ms.unwrap_or(1000).min(10_000));
    let _ = tokio::time::timeout(deadline, async {
        loop {
            match rx.recv().await {
                Ok(changed) if changed == key => break,
                Ok(_) => continue,
                Err(_) => break,
            }
        }
    })
    .await;

    let (chunks, closed) = st
        .world
        .lock()
        .await
        .stream_get_chunks(&q.run_id, &q.name, start);
    Ok(Json(json!({ "chunks": chunks, "closed": closed })))
}

async fn stream_list(
    State(st): State<Arc<AppState>>,
    Query(q): Query<StreamListQuery>,
) -> Json<Value> {
    let names = st.world.lock().await.stream_list(&q.run_id);
    Json(json!({ "streams": names }))
}

async fn rvf_search(
    State(st): State<Arc<AppState>>,
    Json(body): Json<RvfSearchBody>,
) -> std::result::Result<Json<Value>, LiveWorldError> {
    let hits = st.world.lock().await.search(
        &body.text,
        body.engine.unwrap_or_default(),
        body.top_k.unwrap_or(10),
        body.record_kind.as_deref(),
        body.status.as_deref(),
    )?;
    Ok(Json(serde_json::to_value(hits)?))
}

async fn rvf_branch(
    State(st): State<Arc<AppState>>,
    Json(body): Json<RvfBranchBody>,
) -> std::result::Result<Json<Value>, LiveWorldError> {
    let report = st
        .world
        .lock()
        .await
        .branch_cow(Path::new(&body.child_path))?;
    Ok(Json(serde_json::to_value(report)?))
}

async fn rvf_verify(
    State(st): State<Arc<AppState>>,
) -> std::result::Result<Json<Value>, LiveWorldError> {
    let report = st.world.lock().await.verify_live()?;
    Ok(Json(serde_json::to_value(report)?))
}

async fn rvf_stats(State(st): State<Arc<AppState>>) -> Json<LiveWorldStats> {
    Json(st.world.lock().await.stats())
}

/// Runs the single-writer Live RVF World server on `listen_addr` (e.g. `127.0.0.1:0`).
///
/// Every request needs `Authorization: Bearer <token>`; the token is written to
/// the owner-only discovery file next to the `.rvf` file.
///
/// # Errors
///
/// Refuses a `listen_addr` that is not loopback, and fails if the world cannot
/// be opened or the address bound.
pub async fn serve_live_rvf_world(
    rvf_path: PathBuf,
    listen_addr: &str,
    signing_key: Option<SigningKey>,
) -> Result<()> {
    let addrs = loopback_addrs(listen_addr).await?;
    let world = LiveRvfWorld::open_or_create(&rvf_path, signing_key)?;
    let listener = TcpListener::bind(&addrs[..]).await?;
    let bound: SocketAddr = listener.local_addr()?;
    let url = format!("http://{bound}");

    let (stream_tx, _) = broadcast::channel::<String>(256);
    let shutdown = Arc::new(Notify::new());
    let guard = Arc::new(Guard::new(bound));
    let state = Arc::new(AppState {
        world: Mutex::new(world),
        stream_notify: stream_tx,
        shutdown: shutdown.clone(),
    });

    let app = Router::new()
        .route("/v1/health", get(health))
        .route("/v1/shutdown", post(shutdown_handler))
        .route("/v1/events", post(create_event))
        .route("/v1/events/by-correlation", get(list_events_by_correlation))
        .route("/v1/runs", get(list_runs))
        .route("/v1/runs/{run_id}", get(get_run))
        .route("/v1/runs/{run_id}/events", get(list_events))
        .route("/v1/runs/{run_id}/events/{event_id}", get(get_event))
        .route("/v1/runs/{run_id}/steps", get(list_steps))
        .route("/v1/runs/{run_id}/steps/{step_id}", get(get_step))
        .route("/v1/hooks", get(list_hooks))
        .route("/v1/hooks/by-token", get(get_hook_by_token))
        .route("/v1/hooks/{hook_id}", get(get_hook))
        .route("/v1/streams/write", post(stream_write))
        .route("/v1/streams/close", post(stream_close))
        .route("/v1/streams/chunks", get(stream_chunks))
        .route("/v1/streams/list", get(stream_list))
        .route("/v1/rvf/search", post(rvf_search))
        .route("/v1/rvf/branch", post(rvf_branch))
        .route("/v1/rvf/verify", get(rvf_verify))
        .route("/v1/rvf/stats", get(rvf_stats))
        .layer(middleware::from_fn_with_state(guard.clone(), require_guard))
        .with_state(state);

    // Write atomic discovery file so multiple Node processes share this single `.rvf` writer.
    let disc_path = discovery_path_for(&rvf_path);
    let rvf_text = rvf_path.display().to_string();
    write_discovery(
        &disc_path,
        &DiscoveryFile {
            url: &url,
            pid: std::process::id(),
            rvf_path: &rvf_text,
            token: guard.token(),
        },
    )?;

    // Single JSON ready line for auto-spawners. The token stays out of stdout,
    // which ends up in logs.
    println!(
        "{}",
        json!({ "url": url, "pid": std::process::id(), "rvfPath": rvf_text })
    );
    info!("weftos-workflow-rvf live server listening on {url} for {rvf_text}");

    let shutdown_signal = async move {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = shutdown.notified() => {}
        }
    };

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal)
        .await?;

    let _ = std::fs::remove_file(&disc_path);
    Ok(())
}
