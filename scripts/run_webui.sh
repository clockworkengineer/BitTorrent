#!/usr/bin/env sh
# ==============================================================================
# BitTorrent-rs Web UI Launcher (Linux, macOS, Unix)
# ==============================================================================
# Starts bt_daemon in the background and bt_webui in the foreground, using
# prebuilt binaries when available (or building via cargo automatically).
# Cleanly stops bt_daemon on exit or Ctrl+C.
#
# Usage:
#   ./scripts/run_webui.sh [OPTIONS]
#
# Options:
#   --host <IP>            IPv4 bind address for bt_webui (default: 127.0.0.1)
#   --port <PORT>          HTTP port for bt_webui (default: 8080)
#   --stream-port <PORT>   HTTP Range media streaming port (default: 8081)
#   --allowed-root <DIR>   Confine bt_daemon torrent/download paths to DIR
#   --auth-token <TOKEN>   Explicit Bearer auth token for bt_webui
#   --no-auth              Disable Bearer token auth (trusted loopback only)
#   --no-browser           Do not open http://<host>:<port> in the default browser
#   --skip-build           Do not run cargo build if binaries are missing
#   -h, --help             Show this help message
# ==============================================================================

set -e

HOST="127.0.0.1"
PORT="8080"
STREAM_PORT="8081"
ALLOWED_ROOT=""
AUTH_TOKEN=""
NO_AUTH=false
OPEN_BROWSER=true
SKIP_BUILD=false

while [ $# -gt 0 ]; do
    case "$1" in
        --host|-H)
            HOST="$2"; shift 2 ;;
        --port|-p)
            PORT="$2"; shift 2 ;;
        --stream-port|-s)
            STREAM_PORT="$2"; shift 2 ;;
        --allowed-root)
            ALLOWED_ROOT="$2"; shift 2 ;;
        --auth-token)
            AUTH_TOKEN="$2"; shift 2 ;;
        --no-auth)
            NO_AUTH=true; shift ;;
        --no-browser)
            OPEN_BROWSER=false; shift ;;
        --open)
            OPEN_BROWSER=true; shift ;;
        --skip-build)
            SKIP_BUILD=true; shift ;;
        --help|-h)
            sed -n '2,23p' "$0" | sed 's/^# \{0,1\}//'
            exit 0 ;;
        *)
            echo "[ERR] Unknown option: $1" >&2
            exit 1 ;;
    esac
done

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="${SCRIPT_DIR}"
if [ ! -f "${REPO_ROOT}/Cargo.toml" ] && [ -f "${SCRIPT_DIR}/../Cargo.toml" ]; then
    REPO_ROOT="$(cd "${SCRIPT_DIR}/.." && pwd)"
fi

find_bin() {
    name="$1"
    for cand in \
        "${SCRIPT_DIR}/${name}" \
        "${SCRIPT_DIR}/bin/${name}" \
        "${REPO_ROOT}/target/release/${name}" \
        "${REPO_ROOT}/target/debug/${name}"; do
        if [ -x "${cand}" ]; then
            echo "${cand}"
            return 0
        fi
    done
    if command -v "${name}" >/dev/null 2>&1; then
        command -v "${name}"
        return 0
    fi
    echo ""
}

DAEMON_BIN="$(find_bin bt_daemon)"
WEBUI_BIN="$(find_bin bt_webui)"

if { [ -z "${DAEMON_BIN}" ] || [ -z "${WEBUI_BIN}" ]; } && [ "${SKIP_BUILD}" = "false" ]; then
    if [ ! -f "${REPO_ROOT}/Cargo.toml" ]; then
        echo "[ERR] Could not find bt_daemon / bt_webui binaries or Cargo.toml." >&2
        exit 1
    fi
    echo "[INFO] Building bt_daemon and bt_webui (release)..."
    (cd "${REPO_ROOT}" && cargo build --release -p bt_daemon -p bt_webui)
    DAEMON_BIN="$(find_bin bt_daemon)"
    WEBUI_BIN="$(find_bin bt_webui)"
fi

if [ -z "${DAEMON_BIN}" ] || [ -z "${WEBUI_BIN}" ]; then
    echo "[ERR] Missing binaries: bt_daemon='${DAEMON_BIN}', bt_webui='${WEBUI_BIN}'." >&2
    exit 1
fi

DAEMON_PID=""
cleanup() {
    if [ -n "${DAEMON_PID}" ] && kill -0 "${DAEMON_PID}" 2>/dev/null; then
        echo ""
        echo "[INFO] Stopping bt_daemon (PID ${DAEMON_PID})..."
        kill "${DAEMON_PID}" 2>/dev/null || true
        wait "${DAEMON_PID}" 2>/dev/null || true
    fi
}
trap cleanup EXIT INT TERM

DASHBOARD_URL="http://${HOST}:${PORT}"

echo "=========================================================="
echo "  BitTorrent-rs Web UI Launcher"
echo "  Dashboard : ${DASHBOARD_URL}"
echo "  Streaming : http://127.0.0.1:${STREAM_PORT}"
echo "  Press Ctrl+C to stop both bt_webui and bt_daemon."
echo "=========================================================="

if [ -n "${ALLOWED_ROOT}" ]; then
    "${DAEMON_BIN}" --stream-port "${STREAM_PORT}" --allowed-root "${ALLOWED_ROOT}" &
else
    "${DAEMON_BIN}" --stream-port "${STREAM_PORT}" &
fi
DAEMON_PID=$!

sleep 1

if [ "${OPEN_BROWSER}" = "true" ]; then
    if command -v xdg-open >/dev/null 2>&1; then
        xdg-open "${DASHBOARD_URL}" >/dev/null 2>&1 &
    elif command -v open >/dev/null 2>&1; then
        open "${DASHBOARD_URL}" >/dev/null 2>&1 &
    fi
fi

if [ "${NO_AUTH}" = "true" ]; then
    "${WEBUI_BIN}" --host "${HOST}" --port "${PORT}" --stream-port "${STREAM_PORT}" --no-auth
elif [ -n "${AUTH_TOKEN}" ]; then
    "${WEBUI_BIN}" --host "${HOST}" --port "${PORT}" --stream-port "${STREAM_PORT}" --auth-token "${AUTH_TOKEN}"
else
    "${WEBUI_BIN}" --host "${HOST}" --port "${PORT}" --stream-port "${STREAM_PORT}"
fi
