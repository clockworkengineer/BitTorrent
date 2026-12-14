# BitTorrent-rs Scripts

Utility scripts for launching the Web UI stack and installing **BitTorrent-rs** across Windows, Linux, macOS, and BSD.

---

## 1. Web UI Launchers

| Script | Platform | Description |
| :--- | :--- | :--- |
| [`run_webui.bat`](run_webui.bat) | **Windows** | Pure Windows batch launcher (no PowerShell execution-policy prompt). Starts `bt_daemon.exe` and `bt_webui.exe` (building release binaries if missing), opens `http://127.0.0.1:8080` in your default browser, and cleanly stops both processes when you press any key. |
| [`run_webui.sh`](run_webui.sh) | **Linux / macOS / Unix** | POSIX launcher supporting `--host`, `--port`, `--stream-port`, `--allowed-root`, `--auth-token`, `--no-auth`, `--no-browser`, and `--skip-build`. Automatically stops `bt_daemon` on `Ctrl+C` / exit. |

### Quick Start
```cmd
:: Windows (double-click in File Explorer or run from repo root)
scripts\run_webui.bat
```
```bash
# Linux / macOS / Unix
./scripts/run_webui.sh
```

---

## 2. Cross-Platform Installers

| Script | Platform | Description |
| :--- | :--- | :--- |
| [`install.ps1`](install.ps1) | **Windows** | PowerShell installer supporting custom `-InstallDir`, `.torrent` / `magnet:` protocol registration, Start Menu / Desktop shortcuts, user `PATH` registration, `-DaemonOnly`, and `-Uninstall`. |
| [`install.sh`](install.sh) | **Linux / macOS / BSD** | Universal POSIX installer supporting `--prefix=<PATH>`, `--systemd`, `--daemon-only`, and `--uninstall`. |

See [`docs/PACKAGING-AND-DISTRIBUTION.md`](../docs/PACKAGING-AND-DISTRIBUTION.md) for full installer options and distribution packaging.
