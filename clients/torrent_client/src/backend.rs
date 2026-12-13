//! Pluggable execution backend for the desktop GUI (`Local` vs. `RemoteDaemon`).
//!
//! Allows `torrent_client` to control a headless local or remote `bt_daemon`
//! via [`torrent_client_shared::DaemonClient`] without modifying UI views.

use std::sync::Arc;
use torrent_client_shared::{
    DaemonClient, IpcDaemonClient, IpcMessage, IpcReply, TorrentStatusInfo,
};

/// Connection mode for the desktop GUI.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum BackendMode {
    /// Run embedded `TorrentSession` instances in-process (default).
    #[default]
    Local,
    /// Control a headless `bt_daemon` over local named pipe / Unix domain socket.
    DaemonIpc { socket_name: String },
}

/// Thin-client adapter wrapping a [`DaemonClient`] for controlling `bt_daemon`.
pub struct RemoteDaemonBackend {
    client: Arc<dyn DaemonClient>,
}

impl RemoteDaemonBackend {
    pub fn from_ipc(socket_name: impl Into<String>) -> Self {
        Self {
            client: Arc::new(IpcDaemonClient::new(socket_name)),
        }
    }

    pub fn with_client(client: Arc<dyn DaemonClient>) -> Self {
        Self { client }
    }

    pub fn list_torrents(&self) -> Result<Vec<TorrentStatusInfo>, String> {
        match self.client.send(&IpcMessage::Status)? {
            IpcReply::StatusList { torrents } => Ok(torrents),
            IpcReply::Error { reason } => Err(reason),
            _ => Err("Unexpected daemon reply".into()),
        }
    }

    pub fn add_torrent(
        &self,
        path: String,
        download_dir: Option<String>,
    ) -> Result<String, String> {
        match self.client.send(&IpcMessage::Add {
            torrent_path: path,
            download_dir,
        })? {
            IpcReply::Success { message } => Ok(message),
            IpcReply::Error { reason } => Err(reason),
            _ => Err("Unexpected daemon reply".into()),
        }
    }

    pub fn pause(&self, info_hash: String) -> Result<String, String> {
        match self.client.send(&IpcMessage::Pause { info_hash })? {
            IpcReply::Success { message } => Ok(message),
            IpcReply::Error { reason } => Err(reason),
            _ => Err("Unexpected daemon reply".into()),
        }
    }

    pub fn resume(&self, info_hash: String) -> Result<String, String> {
        match self.client.send(&IpcMessage::Resume { info_hash })? {
            IpcReply::Success { message } => Ok(message),
            IpcReply::Error { reason } => Err(reason),
            _ => Err("Unexpected daemon reply".into()),
        }
    }

    pub fn remove(&self, info_hash: String, delete_data: bool) -> Result<String, String> {
        match self.client.send(&IpcMessage::Remove {
            info_hash,
            delete_data,
        })? {
            IpcReply::Success { message } => Ok(message),
            IpcReply::Error { reason } => Err(reason),
            _ => Err("Unexpected daemon reply".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockDaemon;
    impl DaemonClient for MockDaemon {
        fn send(&self, msg: &IpcMessage) -> Result<IpcReply, String> {
            match msg {
                IpcMessage::Status => Ok(IpcReply::StatusList { torrents: vec![] }),
                IpcMessage::Pause { info_hash } => Ok(IpcReply::Success {
                    message: format!("Paused {}", info_hash),
                }),
                _ => Ok(IpcReply::Success {
                    message: "OK".into(),
                }),
            }
        }
    }

    #[test]
    fn test_remote_daemon_backend_calls_ipc() {
        let backend = RemoteDaemonBackend::with_client(Arc::new(MockDaemon));
        assert!(backend.list_torrents().unwrap().is_empty());
        assert_eq!(backend.pause("abcd".into()).unwrap(), "Paused abcd");
    }
}
