# Automation, Queueing & Arr-Stack Integrations

This guide documents the power-user automation, queueing, and remote integration subsystems in `torrent_client_shared`, `bt_daemon`, `bt_webui`, and `torrent_client`.

---

## 1. Queue Management, Seeding Limits & Incomplete Storage

Implemented in [`clients/torrent_client_shared/src/queue.rs`](../clients/torrent_client_shared/src/queue.rs):

- **`QueuePolicy`**: Caps concurrent active downloads (`max_active_downloads`), active uploads (`max_active_uploads`), and total active torrents (`max_active_total`), with optional `dont_count_slow_torrents` exemption (`slow_threshold_bps`, default 2 KiB/s) and `force_start` overrides.
- **`SeedLimitPolicy`**: Automatically applies `SeedLimitAction` (`Pause`, `Remove`, or `RemoveWithData`) once a seeding torrent reaches `max_ratio` (`uploaded / downloaded`) or `max_seeding_minutes`.
- **`move_completed_files`**: Relocates finished files from `incomplete_dir` to final `download_dir` via atomic `rename`, falling back to `copy + remove_file` across filesystem boundaries while rejecting path-traversal segments.

---

## 2. Categories, Tags & Watch Folders

Implemented in [`clients/torrent_client_shared/src/metadata.rs`](../clients/torrent_client_shared/src/metadata.rs):

- **`MetadataStore`**: Persists named `Category { name, save_path, auto_move }` definitions and per-torrent `TorrentMeta { category, tags, added_at_epoch, completed_at_epoch }`.
- **`WatchFolderConfig` & `scan_watch_folder`**: Monitors directories for `.torrent` and `.magnet` files with configurable target `download_dir`, `category`, `tags`, `start_paused`, and `WatchPostIngest` (`MoveToProcessed`, `Delete`, or `Keep`).

---

## 3. Shell-Free Post-Download Hooks

Implemented in [`clients/torrent_client_shared/src/hooks.rs`](../clients/torrent_client_shared/src/hooks.rs):

`HookConfig` executes an external program directly via `std::process::Command::new(program).args(...)` **without invoking a shell**, preventing command injection even if a torrent name contains shell metacharacters (`;`, `$()`, backticks).

Supported template tokens in `args`:
- `%N` — Torrent display name
- `%F` — Primary content file or folder path
- `%D` — Save directory
- `%I` — Info-hash (hex)
- `%L` — Category name
- `%T` — Primary tracker URL

---

## 4. RSS 2.0 / Atom Auto-Downloader

Implemented in [`clients/torrent_client_shared/src/rss.rs`](../clients/torrent_client_shared/src/rss.rs):

- Zero-dependency XML parser (`parse_rss_xml`) supporting RSS 2.0 `<item>` / `<enclosure>` and Atom `<entry>` / `<link href="...">` with CDATA and entity decoding.
- `RssRule` matching engine supporting case-insensitive substring and wildcard (`*`) patterns (`must_contain`, `must_not_contain`), `min_size_bytes` / `max_size_bytes`, target `category` / `save_path`, and persistent GUID deduplication (`RssState::downloaded_guids`).

---

## 5. Torznab / Jackett / Prowlarr Search

Implemented in [`clients/torrent_client_shared/src/search.rs`](../clients/torrent_client_shared/src/search.rs):

- `build_torznab_search_url` constructs standard `?t=search&apikey=...&q=...&cat=...` queries.
- `parse_torznab_xml` extracts `seeders`, `leechers`, `size_bytes`, `magneturl`, and `<enclosure>` links, sorting results by seeders descending.

---

## 6. qBittorrent Web API v2 Compatibility Shim (`bt_webui`)

Implemented in [`clients/bt_webui/src/qbit_compat.rs`](../clients/bt_webui/src/qbit_compat.rs), `bt_webui` mounts a drop-in `/api/v2/*` compatibility layer backed by `DaemonClient`:

| Endpoint | Method | Purpose |
| :--- | :---: | :--- |
| `/api/v2/auth/login` | `POST` | Authenticate compatible Arr-stack & mobile clients |
| `/api/v2/app/version` | `GET` | Reports `bt_webui` version (`v0.4.0`) |
| `/api/v2/app/webapiVersion` | `GET` | Reports Web API compatibility level (`2.9.3`) |
| `/api/v2/app/preferences` | `GET` | Returns daemon queue & protocol settings |
| `/api/v2/torrents/info` | `GET` | Lists active torrents with qBittorrent state mapping, ETA, and ratio |
| `/api/v2/torrents/add` | `POST` | Adds magnet URIs or `.torrent` paths (`urls`, `savepath`) |
| `/api/v2/torrents/pause` / `stop` | `POST` | Pauses pipe-delimited `hashes` |
| `/api/v2/torrents/resume` / `start` | `POST` | Resumes pipe-delimited `hashes` |
| `/api/v2/torrents/delete` | `POST` | Removes pipe-delimited `hashes` (`deleteFiles=true|false`) |
| `/api/v2/torrents/files` | `GET` | Returns per-file metadata and priorities (`?hash=...`) |
| `/api/v2/torrents/categories` | `GET` | Lists configured categories |

### Connecting Sonarr / Radarr / Prowlarr
1. Start `bt_daemon` and `bt_webui` (`--port 8080`, pass `--token` or `--no-auth` on trusted loopback).
2. In Sonarr/Radarr/Prowlarr, add a **qBittorrent** download client pointing to `http://127.0.0.1:8080`.
3. Mobile apps such as **qBitController**, **LunaSea**, and **nzb360** connect using the same `/api/v2/*` endpoints.
