# Headless Daemon (`bt_daemon`) & Web UI (`bt_webui`) Operational Guide

This document describes how to deploy, configure, and operate **`bt_daemon`** (the headless BitTorrent server daemon) and **`bt_webui`** (the modern glassmorphic web dashboard gateway).

---

## 1. System Architecture

```
                               ┌─────────────────────────────┐
                               │     Web Browser Client      │
                               │  (http://localhost:8080)    │
                               └─────────────────────────────┘
                                              ▲
                                              │ HTTP / JSON API / HTML5 Video
                                              ▼
                               ┌─────────────────────────────┐
                               │   Web UI Gateway (bt_webui) │
                               │  Serves assets on port 8080 │
                               └─────────────────────────────┘
                                              ▲
                                              │ Local IPC Protocol
                                              │ (Unix Domain Socket / Named Pipe)
                                              ▼
┌────────────────────────┐     ┌─────────────────────────────┐
│  CLI Tool (bt-cli)     │────►│    Server Daemon (bt_daemon) │
│  Scripts / Crontab     │     │  - Swarm Manager            │
└────────────────────────┘     │  - FastResume Persistence   │
                               │  - Media Server (:8081)     │
                               └─────────────────────────────┘
```

---

## 2. Headless Daemon (`bt_daemon`)

`bt_daemon` is a lightweight, zero-GUI background service designed for Linux/macOS servers, Docker containers, and home NAS appliances.

### 2.1 Starting the Daemon
```bash
# Launch with default download directory
bt_daemon --stream-port 8081 --allowed-root /var/lib/bittorrent/downloads
```

### Command-Line Arguments
| Option | Default | Description |
| :--- | :--- | :--- |
| `--dir <path>` | `./downloads` | Default target directory for downloaded files. |
| `--data-dir <path>` | `~/.bittorrent` | Directory where `.fastresume` state files are persisted. |
| `--ipc <path>` | `/tmp/bt_daemon.sock` (Unix) or `\\.\pipe\bt_daemon_ipc` (Windows) | IPC socket endpoint. |
| `--stream-port <port>` | `8081` | Port for the embedded HTTP media streaming server. |
| `--port <port>` | `6881` | TCP/UDP listening port for peer connections. |

### 2.2 systemd Service Setup (Linux)
To run `bt_daemon` as a persistent system service on Ubuntu, Debian, or CentOS:

1. Create `/etc/systemd/system/bt-daemon.service`:
```ini
[Unit]
Description=BitTorrent Headless Server Daemon
After=network.target

[Service]
Type=simple
User=bittorrent
Group=bittorrent
ExecStart=/usr/local/bin/bt_daemon --stream-port 8081 --allowed-root /var/torrents/downloads
Restart=on-failure
RestartSec=5s
LimitNOFILE=65536

[Install]
WantedBy=multi-user.target
```

2. Enable and start the service:
```bash
sudo systemctl daemon-reload
sudo systemctl enable --now bt-daemon
```

---

## 3. Web UI Gateway (`bt_webui`)

`bt_webui` serves the modern glassmorphic web control interface and acts as a REST gateway translating browser HTTP requests into IPC calls for `bt_daemon`.

### 3.1 Starting the Web UI
```bash
bt_webui --port 8080
```

At startup, `bt_webui` prints a randomly generated 64-hex-character Bearer authentication token to stdout unless one is configured via `--auth-token` / `BT_WEBUI_TOKEN` or disabled with `--no-auth`.

| Option / Env | Default | Description |
| :--- | :--- | :--- |
| `--host`, `-H <ipv4>` | `127.0.0.1` | IPv4 interface to bind. Defaults to loopback only. |
| `--port`, `-p <port>` | `8080` | HTTP port for the Web UI and REST API. |
| `--stream-port`, `-s <port>` | `8081` | Port of the daemon's embedded media streaming server. |
| `--auth-token <token>` / `BT_WEBUI_TOKEN` | Random 64-hex token | Sets the Bearer authentication token required on `/api/*` endpoints. |
| `--no-auth` | Disabled (`false`) | Explicitly disables Bearer token authentication (use only on trusted loopback setups). |

Open `http://localhost:8080` in your web browser.

### 3.2 Security & Authentication

- **Bearer Token Auth (`bt_webui`)**: All `/api/*` endpoints require `Authorization: Bearer <token>` (or `?token=<token>` for SSE/media requests), verified using constant-time comparison. Pass `--auth-token <token>` or set `BT_WEBUI_TOKEN` for deterministic automation, or pass `--no-auth` to opt out.
- **DNS Rebinding, CSRF & Clickjacking Protection**: `bt_webui` validates `Host` and `Origin` headers, sets `X-Frame-Options: DENY`, and validates that `:hash` route parameters are canonical 40- or 64-character hexadecimal info-hashes.
- **IPC Isolation (`bt_daemon`)**:
  - **Unix**: Domain socket permissions are restricted to `0o600` (owner read/write only).
  - **Windows**: Named pipes are created with `PIPE_REJECT_REMOTE_CLIENTS` and an owner-only SDDL DACL (`D:P(A;;GA;;;OW)(A;;GA;;;SY)`).
  - **Bounds**: IPC message frames are capped at **64 KiB**, and concurrent IPC connections are capped at **32**.
- **Loopback Streaming & Confined Deletion**: The daemon's embedded HTTP streaming server binds to `127.0.0.1` with a **32-stream** concurrency cap. Removing a torrent with `?purge=true` (`delete_data`) canonicalizes every file path and refuses to unlink anything outside the torrent's download root.

For the full threat model and CVE mitigation matrix, see [`SECURITY-ARCHITECTURE.md`](SECURITY-ARCHITECTURE.md).

---

## 4. REST API Reference

`bt_webui` exposes a complete JSON REST API:

### 4.1 Swarm Management

| Method | Endpoint | Description |
| :--- | :--- | :--- |
| `GET` | `/api/torrents` | Returns list of all active torrents with progress, speeds, and state. |
| `POST` | `/api/torrents` | Adds a torrent (JSON payload: `{"path": "...", "dir": "..."}`). |
| `POST` | `/api/torrents/:hash/pause` | Pauses the specified torrent. |
| `POST` | `/api/torrents/:hash/resume` | Resumes the specified torrent. |
| `DELETE` | `/api/torrents/:hash` | Removes the torrent (supports `?purge=true` to delete files). |
| `POST` | `/api/torrents/:hash/super-seeding` | Toggles BEP 16 Super-Seeding (`{"enabled": true|false}`). |

### 4.2 Swarm Visualizer & Piece Heatmap

| Method | Endpoint | Description |
| :--- | :--- | :--- |
| `GET` | `/api/torrents/:hash/files` | Returns array of files, sizes, and priorities. |
| `POST` | `/api/torrents/:hash/files/:index/priority` | Updates priority: `{"priority": "skip"\|"low"\|"normal"\|"high"}`. |
| `GET` | `/api/torrents/:hash/peers` | Returns connected peers, client software tags, speeds, and transport (`TCP`, `uTP`, `WebRTC`). |
| `GET` | `/api/torrents/:hash/pieces` | Returns piece completion bitmask and swarm rarity counts for the heatmap. |

### 4.3 Media Streaming Endpoint
| Method | Endpoint | Description |
| :--- | :--- | :--- |
| `GET` | `/stream/:hash/:file_index` | Streams media using HTTP `206 Partial Content` with range seeking support. |

---

## 5. Web UI Features

- **Glassmorphic Responsive Dashboard**: Dark-mode aesthetic tailored for high-DPI displays.
- **Real-Time Swarm & Piece Visualizer**: Dynamic grid canvas color-coding pieces in emerald green (verified local), sky blue (swarm availability), or slate grey (missing).
- **Client Identification**: Displays parsed client badges (`qBittorrent`, `Transmission`, `Deluge`, `WebTorrent`).
- **HTML5 In-Browser Video Player**: Interactive video modal allowing users to stream downloading video files before download finishes.
- **Upload Torrent File (`POST /api/torrents/upload`)**: Browser dashboard includes an **Upload Torrent File** button that encodes local `.torrent` files (up to 10 MiB, sanitized filename saved to temp uploads dir) and dispatches them directly to `bt_daemon`.
- **Seamless Browser Session Auth**: `GET /` automatically sets `Set-Cookie: bt_webui_token=<token>; HttpOnly; SameSite=Strict; Path=/` alongside `Cache-Control: no-store`, authenticating `/api/ws`, `/api/torrents/*`, and `/api/stream/*` automatically in browsers while still rejecting unauthenticated API calls with `401 Unauthorized`.
- **Filesystem Confinement (`--allowed-root`)**: `bt_daemon --allowed-root <DIR>` strictly confines all added `.torrent` file reads and download directory writes to the configured root, blocking path traversal and symlink escapes.
- **Global Rate Limits**: `Engine::set_global_rate_limits(down_bps, up_bps)` enforces shared token-bucket limits across all daemon sessions.
- **qBittorrent Web API v2 Compatibility (`/api/v2/*`)**: `bt_webui` mounts a drop-in qBittorrent v2 API shim (`qbit_compat.rs`) supporting Sonarr, Radarr, Lidarr, Prowlarr, Autobrr, and mobile remote apps (see [`AUTOMATION-AND-INTEGRATIONS.md`](AUTOMATION-AND-INTEGRATIONS.md)).

### Quick-Start Launcher Scripts

To start both `bt_daemon` and `bt_webui` together (with automatic cleanup on `Ctrl+C`):

```cmd
:: Windows (double-click or run in CMD/PowerShell)
scripts\run_webui.bat
```

```bash
# Linux / macOS / Unix — starts daemon + Web UI and opens the browser automatically
./scripts/run_webui.sh
```
