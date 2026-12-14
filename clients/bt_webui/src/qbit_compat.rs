//! qBittorrent Web API v2 Compatibility Shim (`bt_webui`)
//!
//! Implements the core `/api/v2/*` endpoints used by Sonarr, Radarr, Lidarr,
//! Readarr, Prowlarr, Autobrr, Cross-Seed, and mobile remote controllers
//! (qBitController, LunaSea, nzb360), backed directly by [`torrent_client_shared::DaemonClient`].

use crate::AppState;
use axum::{
    Json, Router,
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use std::collections::HashMap;
use torrent_client_shared::{IpcMessage, IpcReply, TorrentStatusInfo};

/// Mounts the `/api/v2/*` qBittorrent compatibility routes onto an Axum [`Router`].
pub fn qbit_v2_routes() -> Router<AppState> {
    Router::new()
        .route("/api/v2/auth/login", post(qbit_login))
        .route("/api/v2/app/version", get(qbit_app_version))
        .route("/api/v2/app/webapiVersion", get(qbit_webapi_version))
        .route("/api/v2/app/preferences", get(qbit_preferences))
        .route("/api/v2/torrents/info", get(qbit_torrents_info))
        .route("/api/v2/torrents/add", post(qbit_torrents_add))
        .route("/api/v2/torrents/pause", post(qbit_torrents_pause))
        .route("/api/v2/torrents/stop", post(qbit_torrents_pause))
        .route("/api/v2/torrents/resume", post(qbit_torrents_resume))
        .route("/api/v2/torrents/start", post(qbit_torrents_resume))
        .route("/api/v2/torrents/delete", post(qbit_torrents_delete))
        .route("/api/v2/torrents/files", get(qbit_torrents_files))
        .route("/api/v2/torrents/categories", get(qbit_categories))
}

async fn qbit_login() -> impl IntoResponse {
    (StatusCode::OK, "Ok.")
}

async fn qbit_app_version() -> impl IntoResponse {
    (StatusCode::OK, concat!("v", env!("CARGO_PKG_VERSION")))
}

async fn qbit_webapi_version() -> impl IntoResponse {
    (StatusCode::OK, "2.9.3")
}

async fn qbit_preferences() -> impl IntoResponse {
    Json(serde_json::json!({
        "save_path": "",
        "max_connec": 200,
        "dht": true,
        "pex": true,
        "lsd": true,
        "encryption": 0,
        "queueing_enabled": true,
        "max_active_downloads": 5,
        "max_active_uploads": 5,
        "max_active_torrents": 8
    }))
}

fn map_qbit_state(t: &TorrentStatusInfo) -> &'static str {
    match t.status.as_str() {
        "Downloading" => "downloading",
        "Fetching Metadata" => "metaDL",
        "Seeding" => {
            if t.upload_rate > 0 {
                "uploading"
            } else {
                "stalledUP"
            }
        }
        "Paused" => {
            if t.progress >= 1.0 {
                "pausedUP"
            } else {
                "pausedDL"
            }
        }
        "Ended" => "stoppedDL",
        _ => "checkingDL",
    }
}

async fn qbit_torrents_info(State(state): State<AppState>) -> Response {
    match state.daemon.send(&IpcMessage::Status) {
        Ok(IpcReply::StatusList { torrents }) => {
            let mapped: Vec<serde_json::Value> = torrents
                .iter()
                .map(|t| {
                    let ratio = if t.downloaded > 0 {
                        t.uploaded as f64 / t.downloaded as f64
                    } else {
                        0.0
                    };
                    let amount_left = t.total_size.saturating_sub(t.downloaded);
                    let eta = if t.download_rate > 0 && amount_left > 0 {
                        amount_left / t.download_rate
                    } else {
                        8_640_000
                    };
                    serde_json::json!({
                        "hash": t.info_hash,
                        "name": t.name,
                        "size": t.total_size,
                        "progress": t.progress,
                        "dlspeed": t.download_rate,
                        "upspeed": t.upload_rate,
                        "num_seeds": t.peers_active,
                        "num_leechs": t.peers_connected.saturating_sub(t.peers_active),
                        "ratio": ratio,
                        "eta": eta,
                        "state": map_qbit_state(t),
                        "downloaded": t.downloaded,
                        "uploaded": t.uploaded,
                        "amount_left": amount_left,
                        "save_path": t.download_dir,
                        "category": "",
                        "tags": "",
                        "super_seeding": t.is_super_seeding,
                    })
                })
                .collect();
            (StatusCode::OK, Json(mapped)).into_response()
        }
        Ok(IpcReply::Error { reason }) => (StatusCode::BAD_REQUEST, reason).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e).into_response(),
        _ => (StatusCode::INTERNAL_SERVER_ERROR, "Unexpected daemon reply").into_response(),
    }
}

/// Parses `application/x-www-form-urlencoded` key/value pairs cleanly without extra crates.
fn parse_form_urlencoded(body: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in body.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            map.insert(percent_decode(k), percent_decode(v));
        }
    }
    map
}

fn percent_decode(input: &str) -> String {
    let mut out = Vec::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((h << 4) | l);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

async fn qbit_torrents_add(State(state): State<AppState>, body: String) -> Response {
    let form = parse_form_urlencoded(&body);
    let urls = form.get("urls").cloned().unwrap_or_default();
    let savepath = form.get("savepath").cloned().filter(|s| !s.is_empty());

    let mut added = 0usize;
    for line in urls.lines().map(|l| l.trim()).filter(|l| !l.is_empty()) {
        if let Ok(IpcReply::Success { .. }) = state.daemon.send(&IpcMessage::Add {
            torrent_path: line.to_string(),
            download_dir: savepath.clone(),
        }) {
            added += 1;
        }
    }

    if added > 0 {
        state.notify.notify_waiters();
        (StatusCode::OK, "Ok.").into_response()
    } else {
        (StatusCode::BAD_REQUEST, "Fails.").into_response()
    }
}

async fn qbit_torrents_pause(State(state): State<AppState>, body: String) -> Response {
    let form = parse_form_urlencoded(&body);
    let hashes = form.get("hashes").cloned().unwrap_or_default();
    for h in hashes.split('|').filter(|s| !s.is_empty()) {
        let _ = state.daemon.send(&IpcMessage::Pause {
            info_hash: h.to_string(),
        });
    }
    state.notify.notify_waiters();
    (StatusCode::OK, "Ok.").into_response()
}

async fn qbit_torrents_resume(State(state): State<AppState>, body: String) -> Response {
    let form = parse_form_urlencoded(&body);
    let hashes = form.get("hashes").cloned().unwrap_or_default();
    for h in hashes.split('|').filter(|s| !s.is_empty()) {
        let _ = state.daemon.send(&IpcMessage::Resume {
            info_hash: h.to_string(),
        });
    }
    state.notify.notify_waiters();
    (StatusCode::OK, "Ok.").into_response()
}

async fn qbit_torrents_delete(State(state): State<AppState>, body: String) -> Response {
    let form = parse_form_urlencoded(&body);
    let hashes = form.get("hashes").cloned().unwrap_or_default();
    let delete_files = form
        .get("deleteFiles")
        .map(|v| v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    for h in hashes.split('|').filter(|s| !s.is_empty()) {
        let _ = state.daemon.send(&IpcMessage::Remove {
            info_hash: h.to_string(),
            delete_data: delete_files,
        });
    }
    state.notify.notify_waiters();
    (StatusCode::OK, "Ok.").into_response()
}

#[derive(serde::Deserialize)]
struct HashQuery {
    hash: String,
}

async fn qbit_torrents_files(
    State(state): State<AppState>,
    Query(q): Query<HashQuery>,
) -> Response {
    match state.daemon.send(&IpcMessage::Files { info_hash: q.hash }) {
        Ok(IpcReply::FileList { files }) => {
            let mapped: Vec<serde_json::Value> = files
                .iter()
                .map(|f| {
                    let prio_num = match f.priority.as_str() {
                        "skip" => 0,
                        "high" => 7,
                        _ => 1,
                    };
                    serde_json::json!({
                        "index": f.index,
                        "name": f.name,
                        "size": f.length,
                        "progress": 0.0,
                        "priority": prio_num,
                    })
                })
                .collect();
            (StatusCode::OK, Json(mapped)).into_response()
        }
        _ => (StatusCode::NOT_FOUND, "Not Found").into_response(),
    }
}

async fn qbit_categories() -> impl IntoResponse {
    Json(serde_json::json!({}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use torrent_client_shared::DaemonClient;

    struct StubDaemon;
    impl DaemonClient for StubDaemon {
        fn send(&self, msg: &IpcMessage) -> Result<IpcReply, String> {
            match msg {
                IpcMessage::Status => Ok(IpcReply::StatusList {
                    torrents: vec![TorrentStatusInfo {
                        info_hash: "0123456789abcdef0123456789abcdef01234567".into(),
                        name: "ubuntu.iso".into(),
                        progress: 0.5,
                        status: "Downloading".into(),
                        peers_connected: 10,
                        peers_active: 4,
                        download_rate: 1_000_000,
                        upload_rate: 250_000,
                        downloaded: 500_000_000,
                        total_size: 1_000_000_000,
                        uploaded: 100_000_000,
                        download_dir: "/downloads".into(),
                        is_super_seeding: false,
                    }],
                }),
                IpcMessage::Add { .. }
                | IpcMessage::Pause { .. }
                | IpcMessage::Resume { .. }
                | IpcMessage::Remove { .. } => Ok(IpcReply::Success {
                    message: "OK".into(),
                }),
                _ => Ok(IpcReply::Error {
                    reason: "unsupported".into(),
                }),
            }
        }
    }

    #[test]
    fn test_parse_form_urlencoded_and_state_mapping() {
        let form = parse_form_urlencoded("urls=magnet%3A%3Fxt%3Durn%3Abtih%3Aabcd&savepath=%2Fdl");
        assert_eq!(form.get("urls").unwrap(), "magnet:?xt=urn:btih:abcd");
        assert_eq!(form.get("savepath").unwrap(), "/dl");

        let info = TorrentStatusInfo {
            info_hash: "abcd".into(),
            name: "test".into(),
            progress: 1.0,
            status: "Paused".into(),
            peers_connected: 0,
            peers_active: 0,
            download_rate: 0,
            upload_rate: 0,
            downloaded: 100,
            total_size: 100,
            uploaded: 200,
            download_dir: "/downloads".into(),
            is_super_seeding: false,
        };
        assert_eq!(map_qbit_state(&info), "pausedUP");
    }

    #[tokio::test]
    async fn test_qbit_v2_endpoints_via_router() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let state = AppState {
            notify: Arc::new(tokio::sync::Notify::new()),
            stream_port: 8081,
            auth_token: None,
            daemon: Arc::new(StubDaemon),
        };
        let app = crate::build_router(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        s.write_all(
            format!(
                "GET /api/v2/torrents/info HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
                addr.port()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        let mut resp = String::new();
        s.read_to_string(&mut resp).await.unwrap();
        assert!(resp.contains("200 OK"));
        assert!(resp.contains("ubuntu.iso"));
        assert!(resp.contains("\"state\":\"downloading\""));
    }
}
