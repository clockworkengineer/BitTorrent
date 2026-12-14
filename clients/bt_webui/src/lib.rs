//! BitTorrent WebUI Gateway Library (`bt_webui`)
//!
//! Exposes the Axum HTTP/WebSocket router, security middleware, qBittorrent Web API v2
//! compatibility shim, and `AppState` backed by an injectable [`DaemonClient`] abstraction (DIP & SRP).

pub mod qbit_compat;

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
use std::sync::Arc;
use std::time::Duration;
use torrent_client_shared::{
    DaemonClient, IpcMessage, IpcReply, is_allowed_local_host, is_allowed_local_origin,
};

#[derive(Clone)]
pub struct AppState {
    pub notify: Arc<tokio::sync::Notify>,
    pub stream_port: u16,
    pub auth_token: Option<Arc<String>>,
    pub daemon: Arc<dyn DaemonClient>,
}

/// Validates that an info-hash is strictly 40 (v1) or 64 (v2) ASCII hex characters.
pub fn is_valid_info_hash(hash: &str) -> bool {
    (hash.len() == 40 || hash.len() == 64) && hash.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Constant-time byte-slice equality check to prevent timing side-channels on auth tokens.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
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
pub fn generate_auth_token() -> String {
    use rand::RngCore;
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    let mut hex = String::with_capacity(64);
    for b in bytes {
        hex.push_str(&format!("{:02x}", b));
    }
    hex
}

pub fn extract_query_token(query: Option<&str>) -> Option<&str> {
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

// REST Handlers

fn map_ipc_result(res: Result<IpcReply, String>, notify: Option<&AppState>) -> Response {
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

#[derive(serde::Deserialize)]
struct UploadPayload {
    filename: String,
    data_base64: String,
    download_dir: Option<String>,
}

async fn upload_torrent(
    State(state): State<AppState>,
    Json(payload): Json<UploadPayload>,
) -> impl IntoResponse {
    // Bound encoded payload (~10 MiB max .torrent file)
    if payload.data_base64.len() > 14 * 1024 * 1024 {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "status": "error", "reason": "Uploaded .torrent file exceeds 10 MiB limit" })),
        )
            .into_response();
    }
    let decoded = match decode_base64(&payload.data_base64) {
        Ok(bytes) if !bytes.is_empty() => bytes,
        _ => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "status": "error", "reason": "Invalid base64 .torrent data" })),
            )
                .into_response();
        }
    };
    let clean_name: String = std::path::Path::new(&payload.filename)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("uploaded.torrent")
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let final_name = if clean_name.to_ascii_lowercase().ends_with(".torrent") {
        clean_name
    } else {
        format!("{}.torrent", clean_name)
    };
    let upload_dir = std::env::temp_dir().join("BitTorrent-rs").join("uploads");
    if let Err(e) = std::fs::create_dir_all(&upload_dir) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "status": "error", "reason": format!("Failed to create uploads dir: {}", e) })),
        )
            .into_response();
    }
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let dest = upload_dir.join(format!("{}_{}", unique, final_name));
    if let Err(e) = std::fs::write(&dest, &decoded) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "status": "error", "reason": format!("Failed to save uploaded .torrent: {}", e) })),
        )
            .into_response();
    }
    map_ipc_result(
        state.daemon.send(&IpcMessage::Add {
            torrent_path: dest.to_string_lossy().to_string(),
            download_dir: payload.download_dir,
        }),
        Some(&state),
    )
}

fn decode_base64(input: &str) -> Result<Vec<u8>, ()> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0u8;
    for b in input.bytes() {
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' | b'\r' | b'\n' | b' ' | b'\t' => continue,
            _ => return Err(()),
        };
        buf = (buf << 6) | val as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    Ok(out)
}

async fn add_torrent(
    State(state): State<AppState>,
    Json(payload): Json<AddPayload>,
) -> impl IntoResponse {
    map_ipc_result(
        state.daemon.send(&IpcMessage::Add {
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
    map_ipc_result(
        state.daemon.send(&IpcMessage::Pause { info_hash }),
        Some(&state),
    )
}

async fn resume_torrent(
    State(state): State<AppState>,
    AxumPath(info_hash): AxumPath<String>,
) -> impl IntoResponse {
    map_ipc_result(
        state.daemon.send(&IpcMessage::Resume { info_hash }),
        Some(&state),
    )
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
        state.daemon.send(&IpcMessage::Remove {
            info_hash,
            delete_data: params.purge,
        }),
        Some(&state),
    )
}

async fn get_torrent_files(
    State(state): State<AppState>,
    AxumPath(info_hash): AxumPath<String>,
) -> impl IntoResponse {
    match state.daemon.send(&IpcMessage::Files { info_hash }) {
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
    State(state): State<AppState>,
    AxumPath((info_hash, file_index)): AxumPath<(String, usize)>,
    Json(payload): Json<SetPriorityPayload>,
) -> impl IntoResponse {
    map_ipc_result(
        state.daemon.send(&IpcMessage::SetFilePriority {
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
        state.daemon.send(&IpcMessage::SetSuperSeeding {
            info_hash,
            enabled: payload.enabled,
        }),
        Some(&state),
    )
}

async fn get_torrent_peers(
    State(state): State<AppState>,
    AxumPath(info_hash): AxumPath<String>,
) -> impl IntoResponse {
    match state.daemon.send(&IpcMessage::Peers { info_hash }) {
        Ok(IpcReply::PeerList { peers }) => (
            StatusCode::OK,
            Json(serde_json::json!({ "status": "success", "peers": peers })),
        )
            .into_response(),
        other => map_ipc_result(other, None),
    }
}

async fn get_torrent_pieces(
    State(state): State<AppState>,
    AxumPath(info_hash): AxumPath<String>,
) -> impl IntoResponse {
    match state.daemon.send(&IpcMessage::Pieces { info_hash }) {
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
        let reply = match state.daemon.send(&IpcMessage::Status) {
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

pub fn extract_cookie_token(cookie_header: Option<&str>) -> Option<&str> {
    let raw = cookie_header?;
    for part in raw.split(';') {
        if let Some(val) = part.trim().strip_prefix("bt_webui_token=") {
            if !val.is_empty() {
                return Some(val);
            }
        }
    }
    None
}

async fn serve_html(State(state): State<AppState>) -> Response {
    let mut res = (
        [(header::CACHE_CONTROL, "no-store")],
        Html(include_str!("../frontend/index.html")),
    )
        .into_response();
    if let Some(ref tok) = state.auth_token
        && let Ok(val) = HeaderValue::from_str(&format!(
            "bt_webui_token={}; HttpOnly; SameSite=Strict; Path=/",
            tok
        ))
    {
        res.headers_mut().insert(header::SET_COOKIE, val);
    }
    res
}

async fn serve_css() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/css"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        include_str!("../frontend/style.css"),
    )
}

async fn serve_js() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "application/javascript"),
            (header::CACHE_CONTROL, "no-store"),
        ],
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
/// CSRF (`Origin` check), Clickjacking (CVE-2026-38978), and bearer-token authentication.
pub async fn security_headers_and_host_guard(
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
            let cookie_token_ok = extract_cookie_token(
                req.headers()
                    .get(header::COOKIE)
                    .and_then(|v| v.to_str().ok()),
            )
            .map(|t| constant_time_eq(t.as_bytes(), expected_token.as_bytes()))
            .unwrap_or(false);
            if !auth_header_ok && !query_token_ok && !cookie_token_ok {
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

/// Builds the complete Axum router for `bt_webui` with security middleware attached.
pub fn build_router(state: AppState) -> Router {
    Router::new()
        .merge(qbit_compat::qbit_v2_routes())
        .route("/", get(serve_html))
        .route("/style.css", get(serve_css))
        .route("/app.js", get(serve_js))
        .route("/icon.png", get(serve_icon))
        .route("/favicon.png", get(serve_favicon))
        .route("/api/health", get(health_check))
        .route("/api/ws", get(ws_handler))
        .route("/api/torrents/add", post(add_torrent))
        .route("/api/torrents/upload", post(upload_torrent))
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
        .route("/api/stream/:info_hash", get(stream_redirect))
        .route(
            "/api/stream/:info_hash/:file_index",
            get(stream_file_redirect),
        )
        .layer(middleware::from_fn_with_state(
            state.clone(),
            security_headers_and_host_guard,
        ))
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockDaemonClient;
    impl DaemonClient for MockDaemonClient {
        fn send(&self, _msg: &IpcMessage) -> Result<IpcReply, String> {
            Ok(IpcReply::Success {
                message: "mock ok".to_string(),
            })
        }
    }

    #[test]
    fn test_hardening_webui_auth_token_and_infohash_validation() {
        let t1 = generate_auth_token();
        let t2 = generate_auth_token();
        assert_eq!(t1.len(), 64);
        assert_ne!(t1, t2);
        assert!(constant_time_eq(t1.as_bytes(), t1.as_bytes()));
        assert!(!constant_time_eq(t1.as_bytes(), t2.as_bytes()));
        assert!(!constant_time_eq(b"short", b"longer"));

        assert_eq!(
            extract_query_token(Some("foo=1&token=abc123&bar=2")),
            Some("abc123")
        );
        assert_eq!(extract_query_token(Some("token=")), None);

        assert!(is_valid_info_hash(
            "0123456789abcdef0123456789abcdef01234567"
        ));
        assert!(!is_valid_info_hash("../evil"));
        assert!(!is_valid_info_hash(
            "0123456789abcdef\r\nLocation: http://evil.com"
        ));
    }

    #[test]
    fn test_solid_webui_router_builds_with_mock_daemon_client() {
        let state = AppState {
            notify: Arc::new(tokio::sync::Notify::new()),
            stream_port: 8081,
            auth_token: Some(Arc::new("secret".to_string())),
            daemon: Arc::new(MockDaemonClient),
        };
        let _router = build_router(state);
    }

    struct DynamicMockDaemon {
        mode: std::sync::atomic::AtomicU8,
    }
    impl DaemonClient for DynamicMockDaemon {
        fn send(&self, msg: &IpcMessage) -> Result<IpcReply, String> {
            match self.mode.load(std::sync::atomic::Ordering::Relaxed) {
                1 => {
                    return Ok(IpcReply::Error {
                        reason: "bad req".into(),
                    });
                }
                2 => return Err("ipc down".into()),
                3 => return Ok(IpcReply::StatusList { torrents: vec![] }),
                _ => {}
            }
            match msg {
                IpcMessage::Files { .. } => Ok(IpcReply::FileList { files: vec![] }),
                IpcMessage::Peers { .. } => Ok(IpcReply::PeerList { peers: vec![] }),
                IpcMessage::Pieces { .. } => Ok(IpcReply::PieceStates {
                    info: torrent_client_shared::PieceAvailabilityInfo {
                        total_pieces: 1,
                        have_pieces: 1,
                        piece_length: 16384,
                        local_have: vec![true],
                        swarm_rarity: vec![1],
                    },
                }),
                _ => Ok(IpcReply::Success {
                    message: "ok".into(),
                }),
            }
        }
    }

    async fn send_raw_http(addr: std::net::SocketAddr, req: &str) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        stream.write_all(req.as_bytes()).await.unwrap();
        stream.flush().await.unwrap();
        let mut resp = Vec::new();
        let _ = stream.read_to_end(&mut resp).await;
        String::from_utf8_lossy(&resp).to_string()
    }

    #[tokio::test]
    async fn test_webui_all_routes_and_security_middleware() {
        let daemon = Arc::new(DynamicMockDaemon {
            mode: std::sync::atomic::AtomicU8::new(0),
        });
        let state = AppState {
            notify: Arc::new(tokio::sync::Notify::new()),
            stream_port: 8081,
            auth_token: Some(Arc::new("tok123".to_string())),
            daemon: daemon.clone(),
        };
        let app = build_router(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let hash = "0123456789abcdef0123456789abcdef01234567";

        // 1. Security middleware: bad Host -> 403
        let r = send_raw_http(
            addr,
            "GET /api/health HTTP/1.1\r\nHost: evil.com\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(r.starts_with("HTTP/1.1 403"));

        // 2. Security middleware: bad Origin -> 403
        let r = send_raw_http(addr, &format!("GET /api/health HTTP/1.1\r\nHost: {}\r\nOrigin: http://evil.com\r\nConnection: close\r\n\r\n", addr)).await;
        assert!(r.starts_with("HTTP/1.1 403"));

        // 3. Health check is unauthenticated -> 200 + security headers
        let r = send_raw_http(
            addr,
            &format!(
                "GET /api/health HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
                addr
            ),
        )
        .await;
        assert!(r.starts_with("HTTP/1.1 200"));
        assert!(r.to_ascii_lowercase().contains("x-frame-options: deny"));
        assert!(
            r.to_ascii_lowercase()
                .contains("x-content-type-options: nosniff")
        );

        // 4. Missing auth token on /api/* -> 401
        let r = send_raw_http(
            addr,
            &format!(
                "GET /api/torrents/{}/files HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
                hash, addr
            ),
        )
        .await;
        assert!(r.starts_with("HTTP/1.1 401"));

        // 5. Static assets -> 200
        for path in ["/", "/style.css", "/app.js", "/icon.png", "/favicon.png"] {
            let r = send_raw_http(
                addr,
                &format!(
                    "GET {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
                    path, addr
                ),
            )
            .await;
            assert!(
                r.starts_with("HTTP/1.1 200"),
                "static {} failed: {}",
                path,
                r
            );
        }

        // 6. Authenticated GET routes (via Bearer & ?token=)
        for path in [
            format!("/api/torrents/{}/files", hash),
            format!("/api/torrents/{}/peers", hash),
            format!("/api/torrents/{}/pieces", hash),
        ] {
            let r = send_raw_http(addr, &format!("GET {} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer tok123\r\nConnection: close\r\n\r\n", path, addr)).await;
            assert!(r.starts_with("HTTP/1.1 200"), "GET {} failed", path);
        }

        // 7. Stream redirects (valid + invalid hash)
        let r = send_raw_http(
            addr,
            &format!(
                "GET /api/stream/{}?token=tok123 HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
                hash, addr
            ),
        )
        .await;
        assert!(r.starts_with("HTTP/1.1 307"));
        let r = send_raw_http(addr, &format!("GET /api/stream/{}/0?token=tok123 HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n", hash, addr)).await;
        assert!(r.starts_with("HTTP/1.1 307"));
        let r = send_raw_http(addr, &format!("GET /api/stream/badhash?token=tok123 HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n", addr)).await;
        assert!(r.starts_with("HTTP/1.1 400"));
        let r = send_raw_http(addr, &format!("GET /api/stream/badhash/0?token=tok123 HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n", addr)).await;
        assert!(r.starts_with("HTTP/1.1 400"));

        // 8. Authenticated POST & DELETE routes
        let add_body = r#"{"torrent_path":"a.torrent","download_dir":null}"#;
        let r = send_raw_http(addr, &format!("POST /api/torrents/add HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer tok123\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", addr, add_body.len(), add_body)).await;
        assert!(r.starts_with("HTTP/1.1 200"));

        for path in [
            format!("/api/torrents/{}/pause", hash),
            format!("/api/torrents/{}/resume", hash),
        ] {
            let r = send_raw_http(addr, &format!("POST {} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer tok123\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", path, addr)).await;
            assert!(r.starts_with("HTTP/1.1 200"));
        }

        let prio_body = r#"{"priority":"high"}"#;
        let r = send_raw_http(addr, &format!("POST /api/torrents/{}/files/0/priority HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer tok123\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", hash, addr, prio_body.len(), prio_body)).await;
        assert!(r.starts_with("HTTP/1.1 200"));

        let ss_body = r#"{"enabled":true}"#;
        let r = send_raw_http(addr, &format!("POST /api/torrents/{}/super-seeding HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer tok123\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", hash, addr, ss_body.len(), ss_body)).await;
        assert!(r.starts_with("HTTP/1.1 200"));

        let r = send_raw_http(addr, &format!("DELETE /api/torrents/{}?purge=true HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer tok123\r\nConnection: close\r\n\r\n", hash, addr)).await;
        assert!(r.starts_with("HTTP/1.1 200"));

        // 9. Error / unexpected daemon reply branches (400, 500, unexpected)
        for (mode, expected) in [
            (1u8, "HTTP/1.1 400"),
            (2u8, "HTTP/1.1 500"),
            (3u8, "HTTP/1.1 500"),
        ] {
            daemon
                .mode
                .store(mode, std::sync::atomic::Ordering::Relaxed);
            let r = send_raw_http(addr, &format!("POST /api/torrents/{}/pause HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer tok123\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", hash, addr)).await;
            assert!(
                r.starts_with(expected),
                "mode {} expected {}, got {}",
                mode,
                expected,
                r
            );
        }

        server.abort();
    }
}
