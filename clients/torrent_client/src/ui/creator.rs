//! Create Torrent Wizard modal backed by `bittorrent_rs::TorrentBuilder`.
//!
//! Supports BitTorrent v1, v2 (BEP 52), and Hybrid (v1+v2) `.torrent` generation
//! with configurable piece length, trackers, web seeds, private flag, and comment.

use crate::app::TorrentClientApp;
use eframe::egui;
use std::path::PathBuf;
use std::sync::mpsc;

/// Target torrent format for the Create Torrent Wizard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CreateTorrentFormat {
    V1,
    V2,
    #[default]
    Hybrid,
}

impl CreateTorrentFormat {
    pub fn label(self) -> &'static str {
        match self {
            Self::V1 => "BitTorrent v1 (SHA-1, Legacy)",
            Self::V2 => "BitTorrent v2 (BEP 52 SHA-256)",
            Self::Hybrid => "Hybrid v1 + v2 (Recommended)",
        }
    }
}

/// Interactive state for the Create Torrent Wizard dialog.
pub struct CreateTorrentState {
    pub source_path: String,
    pub output_path: String,
    pub format: CreateTorrentFormat,
    /// `0` = Auto piece size, otherwise explicit bytes (power of two).
    pub piece_length: u32,
    pub trackers_text: String,
    pub web_seeds_text: String,
    pub comment: String,
    pub is_private: bool,
    pub start_seeding: bool,
    pub building: bool,
    pub status_message: Option<String>,
    pub error_message: Option<String>,
    pub result_rx: Option<mpsc::Receiver<Result<PathBuf, String>>>,
}

impl Default for CreateTorrentState {
    fn default() -> Self {
        Self {
            source_path: String::new(),
            output_path: String::new(),
            format: CreateTorrentFormat::Hybrid,
            piece_length: 0,
            trackers_text: String::new(),
            web_seeds_text: String::new(),
            comment: String::new(),
            is_private: false,
            start_seeding: true,
            building: false,
            status_message: None,
            error_message: None,
            result_rx: None,
        }
    }
}

impl TorrentClientApp {
    /// Renders the Create Torrent Wizard modal window.
    pub fn draw_create_torrent_dialog(&mut self, ctx: &egui::Context) {
        let Some(ref mut wizard) = self.create_torrent_modal else {
            return;
        };

        // Poll background build result if running
        let mut seed_after_build: Option<(String, String)> = None;
        if let Some(ref rx) = wizard.result_rx
            && let Ok(res) = rx.try_recv()
        {
            wizard.building = false;
            wizard.result_rx = None;
            match res {
                Ok(out_path) => {
                    wizard.status_message =
                        Some(format!("Created torrent: {}", out_path.display()));
                    wizard.error_message = None;
                    if wizard.start_seeding {
                        let parent_dir = PathBuf::from(&wizard.source_path)
                            .parent()
                            .map(|p| p.to_string_lossy().to_string())
                            .unwrap_or_else(|| self.download_dir.clone());
                        seed_after_build =
                            Some((out_path.to_string_lossy().to_string(), parent_dir));
                    }
                }
                Err(e) => {
                    wizard.error_message = Some(e);
                    wizard.status_message = None;
                }
            }
        }

        let mut is_open = true;
        let mut close_clicked = false;

        egui::Window::new("🛠 Create New Torrent")
            .collapsible(false)
            .resizable(true)
            .default_width(520.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .open(&mut is_open)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Source File/Folder:");
                    ui.add_sized(
                        [260.0, 20.0],
                        egui::TextEdit::singleline(&mut wizard.source_path),
                    );
                    if ui.button("📄 File").clicked()
                        && let Some(p) = rfd::FileDialog::new().pick_file()
                    {
                        wizard.source_path = p.to_string_lossy().to_string();
                        if wizard.output_path.is_empty() {
                            wizard.output_path = format!("{}.torrent", wizard.source_path);
                        }
                    }
                    if ui.button("📁 Folder").clicked()
                        && let Some(p) = rfd::FileDialog::new().pick_folder()
                    {
                        wizard.source_path = p.to_string_lossy().to_string();
                        if wizard.output_path.is_empty() {
                            wizard.output_path = format!("{}.torrent", wizard.source_path);
                        }
                    }
                });

                ui.horizontal(|ui| {
                    ui.label("Output .torrent:");
                    ui.add_sized(
                        [300.0, 20.0],
                        egui::TextEdit::singleline(&mut wizard.output_path),
                    );
                    if ui.button("Save As...").clicked()
                        && let Some(p) = rfd::FileDialog::new()
                            .add_filter("Torrent Files", &["torrent"])
                            .save_file()
                    {
                        wizard.output_path = p.to_string_lossy().to_string();
                    }
                });

                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label("Format:");
                    egui::ComboBox::from_id_source("create_torrent_format")
                        .selected_text(wizard.format.label())
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut wizard.format,
                                CreateTorrentFormat::Hybrid,
                                CreateTorrentFormat::Hybrid.label(),
                            );
                            ui.selectable_value(
                                &mut wizard.format,
                                CreateTorrentFormat::V2,
                                CreateTorrentFormat::V2.label(),
                            );
                            ui.selectable_value(
                                &mut wizard.format,
                                CreateTorrentFormat::V1,
                                CreateTorrentFormat::V1.label(),
                            );
                        });

                    ui.label("Piece Size:");
                    let piece_label = match wizard.piece_length {
                        0 => "Auto",
                        16_384 => "16 KiB",
                        65_536 => "64 KiB",
                        262_144 => "256 KiB",
                        524_288 => "512 KiB",
                        1_048_576 => "1 MiB",
                        4_194_304 => "4 MiB",
                        _ => "Custom",
                    };
                    egui::ComboBox::from_id_source("create_torrent_piece_size")
                        .selected_text(piece_label)
                        .show_ui(ui, |ui| {
                            for (val, name) in [
                                (0u32, "Auto"),
                                (16_384, "16 KiB"),
                                (65_536, "64 KiB"),
                                (262_144, "256 KiB"),
                                (524_288, "512 KiB"),
                                (1_048_576, "1 MiB"),
                                (4_194_304, "4 MiB"),
                            ] {
                                ui.selectable_value(&mut wizard.piece_length, val, name);
                            }
                        });
                });

                ui.add_space(4.0);
                ui.label("Trackers (one URL per line):");
                ui.add_sized(
                    [490.0, 56.0],
                    egui::TextEdit::multiline(&mut wizard.trackers_text)
                        .hint_text("udp://tracker.opentrackr.org:1337/announce"),
                );

                ui.label("WebSeeds (optional, one HTTP/HTTPS URL per line):");
                ui.add_sized(
                    [490.0, 38.0],
                    egui::TextEdit::multiline(&mut wizard.web_seeds_text),
                );

                ui.horizontal(|ui| {
                    ui.label("Comment:");
                    ui.add_sized(
                        [380.0, 20.0],
                        egui::TextEdit::singleline(&mut wizard.comment),
                    );
                });

                ui.horizontal(|ui| {
                    ui.checkbox(&mut wizard.is_private, "Private torrent (BEP 27)");
                    ui.checkbox(&mut wizard.start_seeding, "Start seeding immediately");
                });

                if let Some(ref msg) = wizard.status_message {
                    ui.colored_label(self.settings.theme.success_color(), msg);
                }
                if let Some(ref err) = wizard.error_message {
                    ui.colored_label(self.settings.theme.error_color(), err);
                }

                ui.separator();
                ui.horizontal(|ui| {
                    let can_build = !wizard.building
                        && !wizard.source_path.trim().is_empty()
                        && !wizard.output_path.trim().is_empty();
                    if ui
                        .add_enabled(can_build, egui::Button::new("🔨 Create .torrent"))
                        .clicked()
                    {
                        let src = PathBuf::from(wizard.source_path.trim());
                        let out = PathBuf::from(wizard.output_path.trim());
                        let format = wizard.format;
                        let piece_len = wizard.piece_length;
                        let trackers: Vec<String> = wizard
                            .trackers_text
                            .lines()
                            .map(|l| l.trim().to_string())
                            .filter(|l| !l.is_empty())
                            .collect();
                        let web_seeds: Vec<String> = wizard
                            .web_seeds_text
                            .lines()
                            .map(|l| l.trim().to_string())
                            .filter(|l| !l.is_empty())
                            .collect();
                        let comment = wizard.comment.trim().to_string();
                        let is_private = wizard.is_private;

                        let (tx, rx) = mpsc::channel();
                        wizard.building = true;
                        wizard.status_message = Some("Hashing files...".to_string());
                        wizard.error_message = None;
                        wizard.result_rx = Some(rx);

                        std::thread::spawn(move || {
                            let res = (|| -> Result<PathBuf, String> {
                                let name = src
                                    .file_name()
                                    .map(|n| n.to_string_lossy().to_string())
                                    .unwrap_or_else(|| "torrent".to_string());
                                let mut builder = bittorrent_rs::TorrentBuilder::new(name.clone());
                                if piece_len > 0 {
                                    builder = builder.piece_length(piece_len as usize);
                                }
                                if !trackers.is_empty() {
                                    builder = builder.trackers(trackers);
                                }
                                for ws in web_seeds {
                                    builder = builder.web_seed(ws);
                                }
                                if !comment.is_empty() {
                                    builder = builder.comment(comment);
                                }
                                if is_private {
                                    builder = builder.private(true);
                                }
                                builder = if src.is_dir() {
                                    builder
                                        .add_dir(&src)
                                        .map_err(|e| format!("Failed to scan folder: {}", e))?
                                } else {
                                    builder
                                        .add_file_from_path(name, &src)
                                        .map_err(|e| format!("Failed to read file: {}", e))?
                                };
                                let bytes = match format {
                                    CreateTorrentFormat::V1 => builder.build_v1(),
                                    CreateTorrentFormat::V2 => builder.build_v2(),
                                    CreateTorrentFormat::Hybrid => builder.build_hybrid(),
                                }
                                .map_err(|e| format!("Failed to build torrent: {}", e))?;
                                std::fs::write(&out, bytes)
                                    .map_err(|e| format!("Failed to write output: {}", e))?;
                                Ok(out)
                            })();
                            let _ = tx.send(res);
                        });
                    }

                    if wizard.building {
                        ui.add(egui::Spinner::new());
                    }

                    if ui.button("Close").clicked() {
                        close_clicked = true;
                    }
                });
            });

        if close_clicked || !is_open {
            self.create_torrent_modal = None;
        }

        if let Some((torrent_file, dl_dir)) = seed_after_build {
            self.add_session_with_options(torrent_file, dl_dir, None, None, false, true);
        }
    }
}
