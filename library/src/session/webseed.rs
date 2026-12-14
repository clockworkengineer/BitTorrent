//! BEP 17 / BEP 19 HTTP WebSeed mirror download worker with BEP 38 health scoring,
//! circuit-breaker failover, SSRF validation, and token-bucket rate limiting.

use crate::constants::BLOCK_SIZE;
use crate::core::torrent_context::{TorrentContext, TorrentStatus};
use crate::error::BitTorrentError;
use crate::utils::util::LockExt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Starts a background thread driving WebSeed HTTP mirror block requests.
pub fn start_webseed_loop(
    context: Arc<Mutex<TorrentContext>>,
    web_seeds: Vec<String>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        // Register initial WebSeeds into the context's mirror tracker if not already present
        {
            let ctx = context.lock_safe();
            let mut tracker = ctx.webseed_tracker.lock_safe();
            for ws in &web_seeds {
                tracker.register_mirror(ws);
            }
        }

        loop {
            let (status, num_pieces, piece_length, enable_tracker, timeout_secs) = {
                let ctx = context.lock_safe();
                (
                    ctx.status,
                    ctx.number_of_pieces,
                    ctx.piece_length,
                    ctx.config.enable_webseed_health_tracker,
                    ctx.config.webseed_timeout_secs,
                )
            };

            if status == TorrentStatus::Ended {
                break;
            }

            if status != TorrentStatus::Downloading {
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }

            // Find next missing block to request
            let next_block = {
                let ctx = context.lock_safe();
                let mut missing = None;
                for p in 0..num_pieces as u32 {
                    if !ctx.is_piece_local(p) && ctx.is_piece_wanted(p) {
                        if let Some((begin, length)) = ctx.next_pending_block(p) {
                            let block_index = begin / BLOCK_SIZE as u32;
                            if ctx.reserve_block_request(p, block_index) {
                                missing = Some((p, begin, length));
                                break;
                            }
                        }
                    }
                }
                missing
            };

            if let Some((piece, begin, length)) = next_block {
                let global_offset = (piece as u64) * (piece_length as u64) + begin as u64;
                let mut success = false;

                // Select ranked mirrors dynamically based on health scores and latency
                let candidate_mirrors = {
                    let ctx = context.lock_safe();
                    if enable_tracker {
                        let ranked = ctx.webseed_tracker.lock_safe().select_ranked_mirrors();
                        if ranked.is_empty() {
                            ctx.web_seeds.clone()
                        } else {
                            ranked
                        }
                    } else {
                        ctx.web_seeds.clone()
                    }
                };

                // Try downloading from candidate web seed mirrors in ranked order
                for url in &candidate_mirrors {
                    let (global_dl, session_dl) = {
                        let ctx = context.lock_safe();
                        (
                            ctx.config.global_download_limiter.clone(),
                            ctx.download_limiter.clone(),
                        )
                    };
                    crate::network::rate_limiter::acquire_pair_blocking(
                        global_dl.as_ref(),
                        &session_dl,
                        length as u64,
                        Duration::from_secs(2),
                    );
                    let req_start = Instant::now();
                    match download_block_from_webseed(
                        &context,
                        url,
                        global_offset,
                        length,
                        timeout_secs,
                    ) {
                        Ok(data) => {
                            let req_duration = req_start.elapsed();
                            let mut ctx = context.lock_safe();
                            if enable_tracker {
                                ctx.webseed_tracker.lock_safe().record_success(
                                    url,
                                    req_duration,
                                    data.len(),
                                );
                            }
                            let storage = ctx.storage.clone();
                            if ctx
                                .process_piece_block(&*storage, piece, begin, &data, url)
                                .is_ok()
                            {
                                success = true;
                                break;
                            }
                        }
                        Err(e) => {
                            crate::log_debug!("WebSeed download failed from {}: {}", url, e);
                            let ctx = context.lock_safe();
                            if enable_tracker {
                                ctx.webseed_tracker.lock_safe().record_failure(url);
                            }
                        }
                    }
                }

                if !success {
                    let ctx = context.lock_safe();
                    let block_index = begin / BLOCK_SIZE as u32;
                    ctx.release_block_request(piece, block_index);
                    // Sleep briefly on failure to avoid busy looping
                    std::thread::sleep(Duration::from_millis(100));
                }
            } else {
                // No blocks available or download complete
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    })
}

/// Segregated parameter bundle for WebSeed block downloads (ISP & DIP).
pub struct WebSeedDownloadParams<'a> {
    pub files: &'a [crate::metainfo::FileDetails],
    pub http_client: &'a dyn crate::io_traits::HttpClient,
    pub block_private_ips: bool,
    pub timeout_secs: u64,
}

fn download_block_from_webseed(
    context: &Mutex<TorrentContext>,
    web_seed_url: &str,
    global_offset: u64,
    length: u32,
    timeout_secs: u64,
) -> Result<Vec<u8>, BitTorrentError> {
    let (files, http_client, block_private_ips) = {
        let ctx = context.lock_safe();
        (
            ctx.files_to_download.clone(),
            ctx.config.http_client.clone(),
            ctx.config.block_private_tracker_ips,
        )
    };
    let params = WebSeedDownloadParams {
        files: &files,
        http_client: &*http_client,
        block_private_ips,
        timeout_secs,
    };
    download_block_with_params(&params, web_seed_url, global_offset, length)
}

/// Downloads a contiguous block across one or more files from a BEP 19 WebSeed mirror
/// using an injected [`HttpClient`](crate::io_traits::HttpClient) (DIP & ISP).
pub fn download_block_with_params(
    params: &WebSeedDownloadParams<'_>,
    web_seed_url: &str,
    global_offset: u64,
    length: u32,
) -> Result<Vec<u8>, BitTorrentError> {
    if params.block_private_ips {
        crate::utils::util::validate_public_http_url(web_seed_url)?;
    }

    let is_multi_file = params.files.len() > 1;
    let mut block_data = Vec::with_capacity(length as usize);
    let mut current_offset = global_offset;
    let mut remaining = length;

    for file in params.files {
        if remaining == 0 {
            break;
        }
        let file_start = file.offset;
        let file_end = file.offset.saturating_add(file.length);

        if current_offset >= file_start && current_offset < file_end {
            let file_segment_len =
                std::cmp::min(remaining as u64, file_end - current_offset) as u32;
            let file_offset = current_offset - file_start;

            let segment_data = download_segment(
                params.http_client,
                web_seed_url,
                &file.torrent_path,
                is_multi_file,
                file_offset,
                file_segment_len,
                params.timeout_secs,
            )?;
            block_data.extend_from_slice(&segment_data);

            current_offset += file_segment_len as u64;
            remaining -= file_segment_len;
        }
    }

    if block_data.len() != length as usize {
        return Err(BitTorrentError::Parse(format!(
            "WebSeed mapped length mismatch: expected {}, got {}",
            length,
            block_data.len()
        )));
    }

    Ok(block_data)
}

fn download_segment(
    http_client: &dyn crate::io_traits::HttpClient,
    web_seed_url: &str,
    rel_path: &str,
    is_multi_file: bool,
    file_offset: u64,
    length: u32,
    timeout_secs: u64,
) -> Result<Vec<u8>, BitTorrentError> {
    let lower = web_seed_url.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return Err(BitTorrentError::Parse(format!(
            "WebSeed URL must use http:// or https:// scheme: {}",
            web_seed_url
        )));
    }

    let target_url = if is_multi_file {
        let base = web_seed_url.trim_end_matches('/');
        let path = rel_path.trim_start_matches('/');
        format!("{}/{}", base, path)
    } else {
        web_seed_url.to_string()
    };

    let data = http_client.get_range(
        &target_url,
        file_offset,
        file_offset + length as u64 - 1,
        Duration::from_secs(timeout_secs.max(1)),
        length as usize,
    )?;

    if data.len() != length as usize {
        return Err(BitTorrentError::Parse(format!(
            "WebSeed segment length mismatch: expected {}, got {}",
            length,
            data.len()
        )));
    }

    Ok(data)
}
