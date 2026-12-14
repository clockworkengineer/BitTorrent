//! BitTorrent WebUI Gateway Binary (`bt_webui`)
//!
//! Parses CLI arguments, configures the [`AppState`], and starts the Axum server.

use bt_webui::{AppState, build_router, generate_auth_token};
use std::net::SocketAddr;
use std::sync::Arc;
use torrent_client_shared::IpcDaemonClient;

#[tokio::main]
async fn main() {
    let mut host = [127, 0, 0, 1];
    let mut port = 8080;
    let mut stream_port = 8081;
    let mut no_auth = false;
    let mut auth_token: Option<String> = std::env::var("BT_WEBUI_TOKEN")
        .ok()
        .filter(|s| !s.is_empty());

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

    let addr = SocketAddr::from((host, port));
    println!("WebUI Server running at http://{}", addr);

    let state = AppState {
        notify: Arc::new(tokio::sync::Notify::new()),
        stream_port,
        auth_token: auth_token.map(Arc::new),
        daemon: Arc::new(IpcDaemonClient::new("bt-daemon")),
    };

    let app = build_router(state);

    let listener = tokio::net::TcpListener::bind(addr).await.unwrap();
    axum::serve(listener, app).await.unwrap();
}
