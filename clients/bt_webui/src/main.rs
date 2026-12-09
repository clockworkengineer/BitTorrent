//! BitTorrent WebUI Gateway (bt_webui)
//!
//! Exposes an Axum HTTP and WebSocket server that serves an embedded HTML dashboard
//! and forwards commands to the running bt_daemon via Unix Domain Sockets or Named Pipes.

use axum::{
    Json, Router,
    extract::{
        Path as AxumPath, Query, Request, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::{HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use torrent_client_shared::{
    IpcClient, IpcMessage, IpcReply, is_allowed_local_host, is_allowed_local_origin,
};

#[derive(Clone)]
struct AppState {
    notify: Arc<tokio::sync::Notify>,
    stream_port: u16,
    auth_token: Option<Arc<String>>,
}

fn is_valid_info_hash(hash: &str) -> bool {
    (hash.len() == 40 || hash.len() == 64) && hash.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Constant-time byte-slice equality check to prevent timing side-channels on auth tokens.
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Generates a cryptographically random 32-byte (64-hex-char) startup auth token.
fn generate_auth_token() -> String {
    use rand::RngCore;
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    let mut hex = String::with_capacity(64);
    for b in bytes {
        hex.push_str(&format!("{:02x}", b));
    }
    hex
}

fn extract_query_token(query: Option<&str>) -> Option<&str> {
    let q = query?;
    for pair in q.split('&') {
        if let Some(val) = pair.strip_prefix("token=") {
            if !val.is_empty() {
                return Some(val);
            }
        }
    }
    None
}

fn execute_ipc(msg: IpcMessage) -> Result<IpcReply, String> {
    IpcClient::send("bt-daemon", &msg)
}

// REST Handlers

fn map_ipc_result(
    res: Result<IpcReply, String>,
    notify: Option<&AppState>,
) -> axum::response::Response {
    if let Ok(IpcReply::Success { .. }) = &res {
        if let Some(state) = notify {
            state.notify.notify_waiters();
        }
    }
    match res {
        Ok(IpcReply::Success { message }) => (
            StatusCode::OK,
            Json(serde_json::json!({ "status": "success", "message": message })),
        )
            .into_response(),
        Ok(IpcReply::Error { reason }) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "status": "error", "reason": reason })),
        )
            .into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "status": "error", "reason": err })),
        )
            .into_response(),
        _ => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "status": "error", "reason": "Unexpected daemon reply" })),
        )
            .into_response(),
    }
}

#[derive(serde::Deserialize)]
struct AddPayload {
    torrent_path: String,
    download_dir: Option<String>,
}

async fn add_torrent(
    State(state): State<AppState>,
    Json(payload): Json<AddPayload>,
) -> impl IntoResponse {
    map_ipc_result(
        execute_ipc(IpcMessage::Add {
            torrent_path: payload.torrent_path,
            download_dir: payload.download_dir,
        }),
        Some(&state),
    )
}

async fn pause_torrent(
    State(state): State<AppState>,
    AxumPath(info_hash): AxumPath<String>,
) -> impl IntoResponse {
    map_ipc_result(execute_ipc(IpcMessage::Pause { info_hash }), Some(&state))
}

async fn resume_torrent(
    State(state): State<AppState>,
    AxumPath(info_hash): AxumPath<String>,
) -> impl IntoResponse {
    map_ipc_result(execute_ipc(IpcMessage::Resume { info_hash }), Some(&state))
}

#[derive(serde::Deserialize)]
struct DeleteParams {
    #[serde(default)]
    purge: bool,
}

async fn delete_torrent(
    State(state): State<AppState>,
    AxumPath(info_hash): AxumPath<String>,
    Query(params): Query<DeleteParams>,
) -> impl IntoResponse {
    map_ipc_result(
        execute_ipc(IpcMessage::Remove {
            info_hash,
            delete_data: params.purge,
        }),
        Some(&state),
    )
}

async fn get_torrent_files(AxumPath(info_hash): AxumPath<String>) -> impl IntoResponse {
    match execute_ipc(IpcMessage::Files { info_hash }) {
        Ok(IpcReply::FileList { files }) => (
            StatusCode::OK,
            Json(serde_json::json!({ "status": "success", "files": files })),
        )
            .into_response(),
        other => map_ipc_result(other, None),
    }
}

#[derive(serde::Deserialize)]
struct SetPriorityPayload {
    priority: String,
}

async fn set_file_priority(
    AxumPath((info_hash, file_index)): AxumPath<(String, usize)>,
    Json(payload): Json<SetPriorityPayload>,
) -> impl IntoResponse {
    map_ipc_result(
        execute_ipc(IpcMessage::SetFilePriority {
            info_hash,
            file_index,
            priority: payload.priority,
        }),
        None,
    )
}

#[derive(serde::Deserialize)]
struct SetSuperSeedingPayload {
    enabled: bool,
}

async fn set_super_seeding(
    State(state): State<AppState>,
    AxumPath(info_hash): AxumPath<String>,
    Json(payload): Json<SetSuperSeedingPayload>,
) -> impl IntoResponse {
    map_ipc_result(
        execute_ipc(IpcMessage::SetSuperSeeding {
            info_hash,
            enabled: payload.enabled,
        }),
        Some(&state),
    )
}

async fn get_torrent_peers(AxumPath(info_hash): AxumPath<String>) -> impl IntoResponse {
    match execute_ipc(IpcMessage::Peers { info_hash }) {
        Ok(IpcReply::PeerList { peers }) => (
            StatusCode::OK,
            Json(serde_json::json!({ "status": "success", "peers": peers })),
        )
            .into_response(),
        other => map_ipc_result(other, None),
    }
}

async fn get_torrent_pieces(AxumPath(info_hash): AxumPath<String>) -> impl IntoResponse {
    match execute_ipc(IpcMessage::Pieces { info_hash }) {
        Ok(IpcReply::PieceStates { info }) => (
            StatusCode::OK,
            Json(serde_json::json!({ "status": "success", "pieces": info })),
        )
            .into_response(),
        other => map_ipc_result(other, None),
    }
}

async fn stream_redirect(
    State(state): State<AppState>,
    AxumPath(info_hash): AxumPath<String>,
) -> impl IntoResponse {
    if !is_valid_info_hash(&info_hash) {
        return (StatusCode::BAD_REQUEST, "Invalid info_hash").into_response();
    }
    let url = format!(
        "http://127.0.0.1:{}/stream/{}",
        state.stream_port, info_hash
    );
    axum::response::Redirect::temporary(&url).into_response()
}

async fn stream_file_redirect(
    State(state): State<AppState>,
    AxumPath((info_hash, file_index)): AxumPath<(String, usize)>,
) -> impl IntoResponse {
    if !is_valid_info_hash(&info_hash) {
        return (StatusCode::BAD_REQUEST, "Invalid info_hash").into_response();
    }
    let url = format!(
        "http://127.0.0.1:{}/stream/{}/{}",
        state.stream_port, info_hash, file_index
    );
    axum::response::Redirect::temporary(&url).into_response()
}

// WebSocket Handler

async fn ws_handler(ws: WebSocketUpgrade, State(state): State<AppState>) -> impl IntoResponse {
    ws.on_upgrade(move |socket| handle_socket(socket, state))
}

async fn handle_socket(mut socket: WebSocket, state: AppState) {
    loop {
        let reply = match execute_ipc(IpcMessage::Status) {
            Ok(IpcReply::StatusList { torrents }) => {
                serde_json::json!({ "torrents": torrents })
            }
            Ok(IpcReply::Error { reason }) => {
                serde_json::json!({ "error": reason })
            }
            Err(e) => {
                serde_json::json!({ "error": e })
            }
            _ => {
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
        };

        if let Ok(serialized) = serde_json::to_string(&reply)
            && socket.send(Message::Text(serialized)).await.is_err()
        {
            break;
        }

        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(1)) => {}
            _ = state.notify.notified() => {}
        }
    }
}

// Embedded Static Assets

async fn serve_html() -> impl IntoResponse {
    Html(include_str!("../frontend/index.html"))
}

async fn serve_css() -> impl IntoResponse {
    (
        [("content-type", "text/css")],
        include_str!("../frontend/style.css"),
    )
}

async fn serve_js() -> impl IntoResponse {
    (
        [("content-type", "application/javascript")],
        include_str!("../frontend/app.js"),
    )
}

async fn serve_icon() -> impl IntoResponse {
    (
        [("content-type", "image/png")],
        &include_bytes!("../frontend/icon.png")[..],
    )
}

async fn serve_favicon() -> impl IntoResponse {
    (
        [("content-type", "image/png")],
        &include_bytes!("../frontend/favicon.png")[..],
    )
}

async fn health_check() -> impl IntoResponse {
    (
        StatusCode::OK,
        Json(serde_json::json!({ "status": "ok", "service": "bt_webui" })),
    )
}

/// Security middleware protecting local WebUI against DNS Rebinding (Transmission Project Zero / CWE-350),
/// CSRF (`Origin` check), Clickjacking (CVE-2026-38978), and optional bearer-token authentication.
async fn security_headers_and_host_guard(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    let host_ok = req
        .headers()
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(is_allowed_local_host)
        .unwrap_or(false);

    if !host_ok {
        return (
            StatusCode::FORBIDDEN,
            "Forbidden: invalid Host header (DNS rebinding protection)",
        )
            .into_response();
    }

    if let Some(origin_val) = req.headers().get(header::ORIGIN) {
        let origin_ok = origin_val
            .to_str()
            .map(is_allowed_local_origin)
            .unwrap_or(false);
        if !origin_ok {
            return (
                StatusCode::FORBIDDEN,
                "Forbidden: cross-origin request rejected",
            )
                .into_response();
        }
    }

    if let Some(ref expected_token) = state.auth_token {
        let path = req.uri().path();
        if path.starts_with("/api/") && path != "/api/health" {
            let auth_header_ok = req
                .headers()
                .get(header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.strip_prefix("Bearer "))
                .map(|t| constant_time_eq(t.as_bytes(), expected_token.as_bytes()))
                .unwrap_or(false);
            let query_token_ok = extract_query_token(req.uri().query())
                .map(|t| constant_time_eq(t.as_bytes(), expected_token.as_bytes()))
                .unwrap_or(false);
            if !auth_header_ok && !query_token_ok {
                return (StatusCode::UNAUTHORIZED, "Unauthorized").into_response();
            }
        }
    }

    let mut res = next.run(req).await;
    res.headers_mut()
        .insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    res.headers_mut().insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    res
}

#[tokio::main]
async fn main() {
    let mut host = [127, 0, 0, 1];
    let mut port = 8080;
    let mut stream_port = 8081;
    let mut no_auth = false;
    let mut auth_token: Option<String> = std::env::var("BT_WEBUI_TOKEN")
        .ok()
        .filter(|s| !s.is_empty());

    // Parse arguments
    let args: Vec<String> = std::env::args().collect();
    let mut i = 1;
    while i < args.len() {
        if (args[i] == "--port" || args[i] == "-p") && i + 1 < args.len() {
            if let Ok(p) = args[i + 1].parse::<u16>() {
                port = p;
            }
            i += 2;
        } else if (args[i] == "--host" || args[i] == "-H") && i + 1 < args.len() {
            if let Ok(ip) = args[i + 1].parse::<std::net::Ipv4Addr>() {
                host = ip.octets();
            }
            i += 2;
        } else if (args[i] == "--stream-port" || args[i] == "-s") && i + 1 < args.len() {
            if let Ok(sp) = args[i + 1].parse::<u16>() {
                stream_port = sp;
            }
            i += 2;
        } else if args[i] == "--auth-token" && i + 1 < args.len() {
            if !args[i + 1].is_empty() {
                auth_token = Some(args[i + 1].clone());
            }
            i += 2;
        } else if args[i] == "--no-auth" {
            no_auth = true;
            i += 1;
        } else {
            i += 1;
        }
    }

    if no_auth {
        auth_token = None;
    } else if auth_token.is_none() {
        let generated = generate_auth_token();
        println!("WebUI Auth Token (Bearer): {}", generated);
        auth_token = Some(generated);
    }

    let notify = Arc::new(tokio::sync::Notify::new());
    let state = AppState {
        notify,
        stream_port,
        auth_token: auth_token.map(Arc::new),
    };

    let app = Router::new()
        // Serve SPA assets
        .route("/", get(serve_html))
        .route("/style.css", get(serve_css))
        .route("/app.js", get(serve_js))
        .route("/icon.png", get(serve_icon))
        .route("/favicon.png", get(serve_favicon))
        // Health check endpoint
        .route("/api/health", get(health_check))
        // API routes
        .route("/api/ws", get(ws_handler))
        .route("/api/torrents/add", post(add_torrent))
        .route("/api/torrents/:info_hash/pause", post(pause_torrent))
        .route("/api/torrents/:info_hash/resume", post(resume_torrent))
        .route("/api/torrents/:info_hash/files", get(get_torrent_files))
        .route(
            "/api/torrents/:info_hash/files/:file_index/priority",
            post(set_file_priority),
        )
        .route(
            "/api/torrents/:info_hash/super-seeding",
            post(set_super_seeding),
        )
        .route("/api/torrents/:info_hash/peers", get(get_torrent_peers))
        .route("/api/torrents/:info_hash/pieces", get(get_torrent_pieces))
        .route(
            "/api/torrents/:info_hash",
            axum::routing::delete(delete_torrent),
        )
        // Stream redirect routes
        .route("/api/stream/:info_hash", get(stream_redirect))
        .route(
            "/api/stream/:info_hash/:file_index",
            get(stream_file_redirect),
        )
        .layer(middleware::from_fn_with_state(
            state.clone(),
            security_headers_and_host_guard,
        ))
        .with_state(state);

    let addr = SocketAddr::from((host, port));
    println!("WebUI Server running at http://{}", addr);

    let listener = tokio::net::TcpListener::bind(addr).await.unwrap();
    axum::serve(listener, app).await.unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_hardening_webui_auth_token_and_infohash_validation() {
        let t1 = generate_auth_token();
        let t2 = generate_auth_token();
        assert_eq!(t1.len(), 64);
        assert_ne!(t1, t2);
        assert!(constant_time_eq(t1.as_bytes(), t1.as_bytes()));
        assert!(!constant_time_eq(t1.as_bytes(), t2.as_bytes()));
        assert!(!constant_time_eq(b"short", b"longer"));

        assert_eq!(extract_query_token(Some("foo=1&token=abc123&bar=2")), Some("abc123"));
        assert_eq!(extract_query_token(Some("token=")), None);

        assert!(is_valid_info_hash("0123456789abcdef0123456789abcdef01234567"));
        assert!(!is_valid_info_hash("../evil"));
        assert!(!is_valid_info_hash("0123456789abcdef\r\nLocation: http://evil.com"));
    }
}
