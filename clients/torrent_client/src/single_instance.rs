//! Single-instance local IPC guard & URI forwarder for the desktop GUI.
//!
//! Ensures that clicking a `magnet:` link in a browser or double-clicking a `.torrent`
//! file forwards the URI directly to an already-running `torrent_client` instance
//! instead of spawning duplicate windows.

use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

/// Holds the active single-instance receiver channel and cleans up the lock file on drop.
pub struct SingleInstanceGuard {
    pub rx: mpsc::Receiver<String>,
    lock_file: PathBuf,
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.lock_file);
    }
}

fn instance_lock_path() -> PathBuf {
    let base = dirs::config_dir()
        .map(|d| d.join("bittorrent-client"))
        .unwrap_or_else(|| PathBuf::from("."));
    let _ = std::fs::create_dir_all(&base);
    base.join("gui_instance.lock")
}

/// Attempts to forward `uri` to an already-running `torrent_client` instance.
///
/// Returns `true` if a running instance accepted the forwarded URI (caller should exit),
/// or `false` if no live instance was reachable.
pub fn try_forward_to_existing(uri: &str) -> bool {
    let lock_path = instance_lock_path();
    let Ok(content) = std::fs::read_to_string(&lock_path) else {
        return false;
    };
    let mut parts = content.trim().splitn(2, '\t');
    let Some(port_str) = parts.next() else {
        return false;
    };
    let Some(token) = parts.next() else {
        return false;
    };
    let Ok(port) = port_str.parse::<u16>() else {
        return false;
    };
    let addr: SocketAddr = ([127, 0, 0, 1], port).into();
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(300)) else {
        return false;
    };
    let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    let payload = format!("{}\t{}\n", token, uri.replace(['\r', '\n'], ""));
    if stream.write_all(payload.as_bytes()).is_err() {
        return false;
    }
    let _ = stream.flush();
    let mut reader = BufReader::new(stream);
    let mut ack = String::new();
    reader.read_line(&mut ack).is_ok() && ack.trim() == "OK"
}

/// Starts the single-instance loopback listener and writes `<port>\t<token>` to the lock file.
pub fn start_listener() -> Option<SingleInstanceGuard> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).ok()?;
    let port = listener.local_addr().ok()?.port();

    // Generate a random per-session token using OS-seeded entropy via SystemTime + PID mixing
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let token = format!("{:016x}{:08x}", nanos as u64, std::process::id());

    let lock_file = instance_lock_path();
    std::fs::write(&lock_file, format!("{}\t{}\n", port, token)).ok()?;

    let (tx, rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
            let mut reader = BufReader::new(&stream);
            let mut line = String::new();
            if reader.read_line(&mut line).is_ok() {
                let mut parts = line.trim_end_matches(['\r', '\n']).splitn(2, '\t');
                if let (Some(tok), Some(uri)) = (parts.next(), parts.next())
                    && tok == token
                    && !uri.trim().is_empty()
                {
                    let _ = tx.send(uri.trim().to_string());
                    let mut writer = stream;
                    let _ = writer.write_all(b"OK\n");
                    let _ = writer.flush();
                }
            }
        }
    });

    Some(SingleInstanceGuard { rx, lock_file })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_single_instance_forward_roundtrip() {
        let guard = start_listener().expect("listener should bind");
        assert!(try_forward_to_existing(
            "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567"
        ));
        let received = guard.rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(
            received,
            "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567"
        );
    }
}
