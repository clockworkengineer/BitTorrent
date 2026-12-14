@echo off
setlocal
REM BitTorrent-rs Web UI Launcher (Pure Windows Batch — no PowerShell required)

set "SCRIPT_DIR=%~dp0"
set "REPO_ROOT=%SCRIPT_DIR%.."
set "DAEMON_EXE="
set "WEBUI_EXE="

if exist "%SCRIPT_DIR%bt_daemon.exe" set "DAEMON_EXE=%SCRIPT_DIR%bt_daemon.exe"
if not defined DAEMON_EXE if exist "%REPO_ROOT%\target\release\bt_daemon.exe" set "DAEMON_EXE=%REPO_ROOT%\target\release\bt_daemon.exe"
if not defined DAEMON_EXE if exist "%REPO_ROOT%\target\debug\bt_daemon.exe" set "DAEMON_EXE=%REPO_ROOT%\target\debug\bt_daemon.exe"

if exist "%SCRIPT_DIR%bt_webui.exe" set "WEBUI_EXE=%SCRIPT_DIR%bt_webui.exe"
if not defined WEBUI_EXE if exist "%REPO_ROOT%\target\release\bt_webui.exe" set "WEBUI_EXE=%REPO_ROOT%\target\release\bt_webui.exe"
if not defined WEBUI_EXE if exist "%REPO_ROOT%\target\debug\bt_webui.exe" set "WEBUI_EXE=%REPO_ROOT%\target\debug\bt_webui.exe"

if not defined DAEMON_EXE goto :build
if not defined WEBUI_EXE goto :build
goto :launch

:build
echo [INFO] Building bt_daemon and bt_webui (release)...
pushd "%REPO_ROOT%"
cargo build --release -p bt_daemon -p bt_webui
if errorlevel 1 (
    popd
    echo [ERROR] Build failed.
    pause
    exit /b 1
)
popd
set "DAEMON_EXE=%REPO_ROOT%\target\release\bt_daemon.exe"
set "WEBUI_EXE=%REPO_ROOT%\target\release\bt_webui.exe"

:launch
echo ==========================================================
echo   BitTorrent-rs Web UI Launcher
echo   Dashboard : http://127.0.0.1:8080
echo   Streaming : http://127.0.0.1:8081
echo ==========================================================

start "bt_daemon" /B "%DAEMON_EXE%" --stream-port 8081
ping -n 2 127.0.0.1 >nul
start "bt_webui" /B "%WEBUI_EXE%" --host 127.0.0.1 --port 8080 --stream-port 8081
ping -n 2 127.0.0.1 >nul

start "" "http://127.0.0.1:8080"

echo.
echo Web UI is running at http://127.0.0.1:8080
echo Press any key in this window to stop bt_webui and bt_daemon...
pause >nul

taskkill /IM bt_webui.exe /F >nul 2>&1
taskkill /IM bt_daemon.exe /F >nul 2>&1
endlocal
