//! IPC Command Handler (Single Responsibility Principle).
//!
//! Maps incoming `IpcMessage` requests to engine operations and formats responses.

use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

use torrent_client_shared::{
    IpcMessage, IpcReply, extract_file_infos, extract_peer_infos, extract_piece_availability,
};

use crate::engine::Engine;

fn with_engine<F>(engine: &Arc<Mutex<Engine>>, f: F) -> IpcReply
where
    F: FnOnce(&mut Engine) -> IpcReply,
{
    match engine.lock() {
        Ok(mut guard) => f(&mut guard),
        Err(_) => IpcReply::Error {
            reason: "Lock poisoned".to_string(),
        },
    }
}

fn map_unit_result(res: Result<(), String>, success_msg: &str) -> IpcReply {
    match res {
        Ok(()) => IpcReply::Success {
            message: success_msg.to_string(),
        },
        Err(reason) => IpcReply::Error { reason },
    }
}

/// Dispatches an incoming `IpcMessage` request to the daemon engine and produces an `IpcReply`.
pub fn handle_ipc_message(
    req: IpcMessage,
    engine: &Arc<Mutex<Engine>>,
    shutdown_tx: &Sender<()>,
) -> IpcReply {
    match req {
        IpcMessage::Add {
            torrent_path,
            download_dir,
        } => with_engine(engine, |e| {
            map_unit_result(
                e.add_session_in_dir(torrent_path, download_dir, None, None),
                "Torrent added successfully",
            )
        }),
        IpcMessage::Status => with_engine(engine, |e| IpcReply::StatusList {
            torrents: e.get_status_info(),
        }),
        IpcMessage::Pause { info_hash } => with_engine(engine, |e| {
            map_unit_result(e.pause_session(&info_hash), "Torrent paused")
        }),
        IpcMessage::Resume { info_hash } => with_engine(engine, |e| {
            map_unit_result(e.resume_session(&info_hash), "Torrent resumed")
        }),
        IpcMessage::Remove {
            info_hash,
            delete_data,
        } => with_engine(engine, |e| {
            map_unit_result(e.remove_session(&info_hash, delete_data), "Torrent removed")
        }),
        IpcMessage::Shutdown => {
            let _ = shutdown_tx.send(());
            IpcReply::Success {
                message: "Daemon shutting down...".to_string(),
            }
        }
        IpcMessage::Files { info_hash } => with_engine(engine, |e| {
            let files = e
                .pool
                .find_by_hash(&info_hash)
                .and_then(|s| {
                    let ctx_arc = s.session.context();
                    let guard = ctx_arc.lock().ok()?;
                    Some(extract_file_infos(&guard))
                })
                .unwrap_or_default();
            IpcReply::FileList { files }
        }),
        IpcMessage::Peers { info_hash } => with_engine(engine, |e| {
            let peers = e
                .pool
                .find_by_hash(&info_hash)
                .and_then(|s| {
                    let ctx_arc = s.session.context();
                    let guard = ctx_arc.lock().ok()?;
                    Some(extract_peer_infos(&guard))
                })
                .unwrap_or_default();
            IpcReply::PeerList { peers }
        }),
        IpcMessage::Pieces { info_hash } => with_engine(engine, |e| {
            let Some(s) = e.pool.find_by_hash(&info_hash) else {
                return IpcReply::Error {
                    reason: "Torrent not found".to_string(),
                };
            };
            match s.session.context().lock() {
                Ok(ctx) => IpcReply::PieceStates {
                    info: extract_piece_availability(&ctx),
                },
                Err(_) => IpcReply::Error {
                    reason: "Unable to lock session context".to_string(),
                },
            }
        }),
        IpcMessage::SetFilePriority {
            info_hash,
            file_index,
            priority,
        } => with_engine(engine, |e| {
            let Some(s) = e.pool.find_by_hash_mut(&info_hash) else {
                return IpcReply::Error {
                    reason: "Torrent not found".to_string(),
                };
            };
            let prio = bittorrent_rs::FilePriority::from_str_loose(&priority);
            map_unit_result(
                s.session
                    .set_file_priority(file_index, prio)
                    .map_err(|err| err.to_string()),
                &format!("Set file {} priority to {}", file_index, prio.as_str()),
            )
        }),
        IpcMessage::SetSuperSeeding { info_hash, enabled } => with_engine(engine, |e| {
            let Some(s) = e.pool.find_by_hash_mut(&info_hash) else {
                return IpcReply::Error {
                    reason: "Torrent not found".to_string(),
                };
            };
            s.session.set_super_seeding(enabled);
            IpcReply::Success {
                message: format!("Super-seeding set to {} for {}", enabled, info_hash),
            }
        }),
    }
}
