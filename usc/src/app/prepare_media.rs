use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::thread::JoinHandle;
use std::time::Duration;

use eframe::egui;

use super::UscApp;
use super::artwork::{StagedArtwork, artwork_slot_widget, ctx_has_hovered_files, help_icon};
use crate::media::{ImageSlot, find_master_audio_in_dir, find_ultrastar_txt_in_dir, scan_folder};
use crate::stems::{
    BpmDetector, ComputeDevice, SourceMode, StemsEvent, StemsJob, VideoPreset, get_ffmpeg_path,
    get_ytdlp_path, normalize_url_input, process_media, resolve_base_name, resolve_song_output_dir,
    run_tools_setup,
};

pub(super) struct StemsModalState {
    pub(super) open: bool,
    pub(super) source_mode: SourceMode,
    pub(super) file_path: String,
    pub(super) url_input: String,
    pub(super) existing_dir_path: String,
    existing_scan_dir: String,
    existing_scan_master: Option<PathBuf>,
    existing_scan_summary: Option<String>,
    pub(super) output_dir_override: Option<PathBuf>,
    pub(super) artist: String,
    pub(super) title: String,
    pub(super) preset: VideoPreset,
    pub(super) device: ComputeDevice,
    pub(super) split_stems: bool,
    pub(super) staged_cover: Option<StagedArtwork>,
    pub(super) staged_bg: Option<StagedArtwork>,
    pub(super) running: bool,
    pub(super) cancel_flag: Arc<AtomicBool>,
    pub(super) progress: f32,
    pub(super) status_line: String,
    pub(super) log_text: String,
    pub(super) ffmpeg_ok: bool,
    pub(super) ytdlp_ok: bool,
    pub(super) rx: Option<Receiver<StemsEvent>>,
    pub(super) worker_handle: Option<JoinHandle<()>>,
}

impl Default for StemsModalState {
    fn default() -> Self {
        Self {
            open: false,
            source_mode: SourceMode::File,
            file_path: String::new(),
            url_input: String::new(),
            existing_dir_path: String::new(),
            existing_scan_dir: String::new(),
            existing_scan_master: None,
            existing_scan_summary: None,
            output_dir_override: None,
            artist: String::new(),
            title: String::new(),
            preset: VideoPreset::Compact,
            device: ComputeDevice::Auto,
            split_stems: true,
            staged_cover: None,
            staged_bg: None,
            running: false,
            cancel_flag: Arc::new(AtomicBool::new(false)),
            progress: 0.0,
            status_line: "Ready.".into(),
            log_text: String::new(),
            ffmpeg_ok: false,
            ytdlp_ok: false,
            rx: None,
            worker_handle: None,
        }
    }
}

impl StemsModalState {
    pub(super) fn push_log(&mut self, msg: &str) {
        if !self.log_text.is_empty() {
            self.log_text.push('\n');
        }
        self.log_text.push_str(msg);
    }

    pub(super) fn refresh_tools_status(&mut self) {
        self.ffmpeg_ok = get_ffmpeg_path().is_some();
        self.ytdlp_ok = get_ytdlp_path().is_some();
    }

    pub(super) fn join_worker(&mut self) {
        self.cancel_flag.store(true, Ordering::Relaxed);
        self.rx = None;
        if let Some(handle) = self.worker_handle.take() {
            let _ = handle.join();
        }
        self.running = false;
    }
}

impl UscApp {
    pub(super) fn open_stems_modal(&mut self, initial_source: Option<PathBuf>) {
        self.stems_modal.refresh_tools_status();
        self.stems_modal.open = true;
        if let Some(src) = initial_source {
            self.stems_modal.source_mode = SourceMode::File;
            self.stems_modal.file_path = src.to_string_lossy().into_owned();
            if self.stems_modal.artist.trim().is_empty()
                && self.stems_modal.title.trim().is_empty()
                && let Some(stem) = src.file_stem().and_then(|s| s.to_str())
                && let Some((a, t)) = stem.split_once(" - ")
            {
                let a = a.trim();
                let t = t.trim();
                if !a.is_empty() && !t.is_empty() {
                    self.stems_modal.artist = a.to_owned();
                    self.stems_modal.title = t.to_owned();
                }
            }
        }
    }

    fn start_tools_setup(&mut self) {
        if self.stems_modal.running {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.stems_modal.cancel_flag = cancel.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.stems_modal.running = true;
        self.stems_modal.progress = 0.05;
        self.stems_modal.status_line = "Checking & downloading FFmpeg / yt-dlp into ./bin…".into();
        self.stems_modal.log_text.clear();
        self.stems_modal.rx = Some(rx);

        let handle = std::thread::spawn(move || {
            let tx_done = tx.clone();
            let res = run_tools_setup(false, cancel, Some(tx));
            let _ = tx_done.send(StemsEvent::SetupFinished(res));
        });
        self.stems_modal.worker_handle = Some(handle);
    }

    fn start_stems_processing(&mut self) {
        if self.stems_modal.running {
            return;
        }
        let source_input = match self.stems_modal.source_mode {
            SourceMode::File => self.stems_modal.file_path.trim().to_owned(),
            SourceMode::Url => normalize_url_input(&self.stems_modal.url_input),
            SourceMode::ExistingDir => return,
        };
        if source_input.is_empty() {
            self.stems_modal.status_line = match self.stems_modal.source_mode {
                SourceMode::File => "Please select a local video or audio file first.".into(),
                SourceMode::Url => "Please enter a media URL first.".into(),
                SourceMode::ExistingDir => return,
            };
            return;
        }
        let artist = self.stems_modal.artist.trim().to_owned();
        let title = self.stems_modal.title.trim().to_owned();
        if artist.is_empty() || title.is_empty() {
            self.stems_modal.status_line = "Please enter both Artist and Title first.".into();
            return;
        }
        let output_dir = self
            .stems_modal
            .output_dir_override
            .clone()
            .unwrap_or_else(|| self.songs_dir.clone());
        let job = StemsJob {
            source_input,
            output_dir,
            artist,
            title,
            preset: self.stems_modal.preset,
            device: self.stems_modal.device,
            split_stems: self.stems_modal.split_stems,
        };
        let bpm_detector: Option<BpmDetector> = self.audio.as_ref().ok().map(|engine| {
            let libs = engine.libs();
            Arc::new(move |p: &Path| libs.detect_bpm(p)) as BpmDetector
        });
        let cancel = Arc::new(AtomicBool::new(false));
        self.stems_modal.cancel_flag = cancel.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        self.stems_modal.running = true;
        self.stems_modal.progress = 0.01;
        self.stems_modal.status_line = if job.split_stems {
            "Starting parallel media & HTDemucs pipeline…".into()
        } else {
            "Starting media preparation (stem splitting off)…".into()
        };
        self.stems_modal.log_text.clear();
        self.stems_modal.rx = Some(rx);

        let handle = std::thread::spawn(move || {
            let tx_done = tx.clone();
            let res = process_media(&job, cancel, Some(tx), bpm_detector);
            let _ = tx_done.send(StemsEvent::Finished(res));
        });
        self.stems_modal.worker_handle = Some(handle);
    }

    pub(super) fn cancel_stems_processing(&mut self) {
        if !self.stems_modal.running {
            return;
        }
        self.stems_modal.cancel_flag.store(true, Ordering::Relaxed);
        self.stems_modal.status_line = "Stopping…".into();
        self.stems_modal
            .push_log("Cancellation requested by user; stopping workers…");
    }

    pub(super) fn poll_stems_worker(&mut self, ctx: &egui::Context) {
        let mut finished_result = None;
        let mut setup_result = None;
        let mut disconnected = false;
        let mut new_logs = Vec::new();
        if let Some(rx) = &self.stems_modal.rx {
            loop {
                match rx.try_recv() {
                    Ok(StemsEvent::Log(msg)) => {
                        new_logs.push(msg);
                    }
                    Ok(StemsEvent::Progress { fraction, status }) => {
                        self.stems_modal.progress = fraction;
                        self.stems_modal.status_line = status;
                    }
                    Ok(StemsEvent::SetupFinished(res)) => {
                        setup_result = Some(res);
                    }
                    Ok(StemsEvent::Finished(res)) => {
                        finished_result = Some(res);
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }
        for msg in new_logs {
            self.stems_modal.push_log(&msg);
        }
        if self.stems_modal.running {
            ctx.request_repaint_after(Duration::from_millis(80));
        }
        if disconnected && setup_result.is_none() && finished_result.is_none() {
            self.stems_modal.running = false;
            self.stems_modal.rx = None;
            if let Some(handle) = self.stems_modal.worker_handle.take() {
                let _ = handle.join();
            }
            self.stems_modal.status_line = "Worker thread terminated unexpectedly.".into();
            self.stems_modal
                .push_log("ERROR: Worker thread terminated unexpectedly.");
        }
        if let Some(res) = setup_result {
            self.stems_modal.running = false;
            self.stems_modal.rx = None;
            if let Some(handle) = self.stems_modal.worker_handle.take() {
                let _ = handle.join();
            }
            self.stems_modal.refresh_tools_status();
            match res {
                Ok(()) => {
                    self.stems_modal.progress = 1.0;
                    self.stems_modal.status_line =
                        "Tools ready! FFmpeg & yt-dlp are available.".into();
                }
                Err(err) => {
                    self.stems_modal.status_line = format!("Setup failed: {err}");
                    self.stems_modal.push_log(&format!("ERROR: {err}"));
                }
            }
        }
        if let Some(res) = finished_result {
            self.stems_modal.running = false;
            self.stems_modal.rx = None;
            if let Some(handle) = self.stems_modal.worker_handle.take() {
                let _ = handle.join();
            }
            match res {
                Ok(derived) => {
                    let has_stems = derived.vocals.is_some();
                    let expected_mp3 = derived.mp3.clone();
                    self.stems_modal.progress = 1.0;
                    self.stems_modal.status_line = if has_stems {
                        "Complete! Loaded separated stems & muted video into project.".into()
                    } else {
                        "Complete! Loaded prepared media into project.".into()
                    };
                    self.stems_modal.open = false;
                    let _ = self.load_audio_with_bpm(
                        derived.mp3,
                        derived.detected_bpm,
                        self.lyrics_text.trim().is_empty(),
                    );
                    if self.audio_path.as_deref() != Some(expected_mp3.as_path()) {
                        return;
                    }
                    if !derived.artist.is_empty() {
                        self.header.artist = derived.artist;
                    }
                    if !derived.title.is_empty() {
                        self.header.title = derived.title;
                    }
                    let mut saved_art = Vec::new();
                    if let Some(cov) = self.stems_modal.staged_cover.take() {
                        self.save_dropped_image(&cov.bytes, ImageSlot::Cover);
                        saved_art.push("Cover");
                    }
                    if let Some(bg) = self.stems_modal.staged_bg.take() {
                        self.save_dropped_image(&bg.bytes, ImageSlot::Background);
                        saved_art.push("Background");
                    }
                    self.refresh_output();
                    let art_note = if saved_art.is_empty() {
                        String::new()
                    } else {
                        format!(" Saved {}.", saved_art.join(" & "))
                    };
                    self.status = if has_stems {
                        format!(
                            "Media & stems prepared!{art_note} Toggle [Mix | Vocals | Inst] in the right pane while tapping."
                        )
                    } else {
                        format!(
                            "Media prepared!{art_note} Paste lyrics, check language, and click Split Syllables."
                        )
                    };
                }
                Err(err) => {
                    self.stems_modal.status_line = format!("Failed: {err}");
                    self.stems_modal.push_log(&format!("ERROR: {err}"));
                }
            }
        }
    }

    pub(super) fn show_prepare_media_panel(&mut self, ui: &mut egui::Ui) {
        let mut start_clicked = false;
        let mut stop_clicked = false;
        let mut setup_clicked = false;
        let mut open_existing_master: Option<PathBuf> = None;
        let running = self.stems_modal.running;
        let ffmpeg_ok = self.stems_modal.ffmpeg_ok;
        let ytdlp_ok = self.stems_modal.ytdlp_ok;
        let both_tools_ok = ffmpeg_ok && ytdlp_ok;

        ui.horizontal(|ui| {
            ui.heading("Prepare Media");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let back_tip = if running {
                    "Return to Song Header (processing continues in background)"
                } else {
                    "Return to Song Header"
                };
                if ui.button("← Back").on_hover_text(back_tip).clicked() {
                    self.stems_modal.open = false;
                }
            });
        });
        ui.add_space(4.0);

        let panel_height = ui.available_height();
        let effective_dir = self
            .stems_modal
            .output_dir_override
            .clone()
            .unwrap_or_else(|| self.songs_dir.clone());
        let is_existing_mode = self.stems_modal.source_mode == SourceMode::ExistingDir;
        let existing_master = if is_existing_mode {
            let trimmed = self.stems_modal.existing_dir_path.trim();
            if trimmed != self.stems_modal.existing_scan_dir {
                self.stems_modal.existing_scan_dir = trimmed.to_owned();
                if trimmed.is_empty() {
                    self.stems_modal.existing_scan_master = None;
                    self.stems_modal.existing_scan_summary = None;
                } else {
                    let dir = Path::new(trimmed);
                    let master = find_master_audio_in_dir(dir);
                    let summary = master.as_ref().map(|m| {
                        let media = scan_folder(m);
                        let mut found = Vec::new();
                        if media.vocals.is_some() {
                            found.push("Vocals");
                        }
                        if media.instrumental.is_some() {
                            found.push("Inst");
                        }
                        if media.video.is_some() {
                            found.push("Video");
                        }
                        if media.cover.is_some() {
                            found.push("Cover");
                        }
                        if find_ultrastar_txt_in_dir(dir, Some(m)).is_some() {
                            found.push("UltraStar .txt");
                        }
                        let master_name = m.file_name().and_then(|n| n.to_str()).unwrap_or("audio");
                        if found.is_empty() {
                            format!("Found: {master_name}")
                        } else {
                            format!("Found: {master_name} (+ {})", found.join(", "))
                        }
                    });
                    self.stems_modal.existing_scan_master = master;
                    self.stems_modal.existing_scan_summary = summary;
                }
            }
            self.stems_modal.existing_scan_master.clone()
        } else {
            None
        };

        egui::ScrollArea::vertical()
            .id_salt("prepare_media_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let content_top = ui.cursor().top();
                ui.add_enabled_ui(!running, |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Source:");
                        help_icon(
                            ui,
                            "Choose a local video/audio file, download from a web URL via yt-dlp, or open an already-prepared song folder.",
                        );
                    });
                    ui.horizontal_wrapped(|ui| {
                        ui.radio_value(
                            &mut self.stems_modal.source_mode,
                            SourceMode::File,
                            "New Local File",
                        );
                        ui.radio_value(
                            &mut self.stems_modal.source_mode,
                            SourceMode::Url,
                            "Media URL (yt-dlp)",
                        );
                        ui.radio_value(
                            &mut self.stems_modal.source_mode,
                            SourceMode::ExistingDir,
                            "Existing Working Directory",
                        );
                    });
                    ui.add_space(4.0);

                    match self.stems_modal.source_mode {
                        SourceMode::File => {
                            ui.horizontal(|ui| {
                                ui.label("File Path:");
                                help_icon(
                                    ui,
                                    "Supported video (.mp4, .mkv, .webm, .mov, .avi) or audio (.flac, .wav, .mp3, .ogg, .m4a, .opus) file.",
                                );
                            });
                            ui.allocate_ui_with_layout(
                                egui::vec2(ui.available_width(), ui.spacing().interact_size.y),
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.button("Browse…").clicked() {
                                        let mut dlg = rfd::FileDialog::new().add_filter(
                                            "Media files",
                                            &[
                                                "mp4", "mkv", "webm", "mov", "avi", "flac", "wav",
                                                "mp3", "ogg", "m4a", "opus",
                                            ],
                                        );
                                        if let Some(dir) = &self.default_dir {
                                            dlg = dlg.set_directory(dir);
                                        }
                                        if let Some(p) = dlg.pick_file() {
                                            if let Some(parent) = p.parent() {
                                                self.default_dir = Some(parent.to_path_buf());
                                            }
                                            self.stems_modal.file_path =
                                                p.to_string_lossy().into_owned();
                                            if self.stems_modal.artist.trim().is_empty()
                                                && self.stems_modal.title.trim().is_empty()
                                                && let Some(stem) =
                                                    p.file_stem().and_then(|s| s.to_str())
                                                && let Some((a, t)) = stem.split_once(" - ")
                                            {
                                                let a = a.trim();
                                                let t = t.trim();
                                                if !a.is_empty() && !t.is_empty() {
                                                    self.stems_modal.artist = a.to_owned();
                                                    self.stems_modal.title = t.to_owned();
                                                }
                                            }
                                        }
                                    }
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.stems_modal.file_path)
                                            .hint_text("Select video or audio file…")
                                            .desired_width(f32::INFINITY),
                                    );
                                },
                            );
                        }
                        SourceMode::Url => {
                            ui.horizontal(|ui| {
                                ui.label("Media URL:");
                                help_icon(
                                    ui,
                                    "Any web URL or direct media link supported by yt-dlp (e.g. YouTube, animethemes.moe).",
                                );
                            });
                            ui.allocate_ui_with_layout(
                                egui::vec2(ui.available_width(), ui.spacing().interact_size.y),
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.button("Paste").clicked() {
                                        match arboard::Clipboard::new()
                                            .and_then(|mut cb| cb.get_text())
                                        {
                                            Ok(text) => {
                                                self.stems_modal.url_input = text.trim().to_owned();
                                            }
                                            Err(err) => {
                                                self.stems_modal.status_line =
                                                    format!("Clipboard unavailable: {err}");
                                            }
                                        }
                                    }
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.stems_modal.url_input)
                                            .hint_text("https://…")
                                            .desired_width(f32::INFINITY),
                                    );
                                },
                            );
                            ui.small(
                                "Use only with media you own, have permission to use, or that is freely licensed.",
                            );
                        }
                        SourceMode::ExistingDir => {
                            ui.horizontal(|ui| {
                                ui.label("Song Folder:");
                                help_icon(
                                    ui,
                                    "Choose an already-prepared song folder containing your master .mp3 (and optional [Vocals], [Instrumental], muted video, or artwork).",
                                );
                            });
                            ui.allocate_ui_with_layout(
                                egui::vec2(ui.available_width(), ui.spacing().interact_size.y),
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.button("Browse…").clicked() {
                                        let mut dlg = rfd::FileDialog::new();
                                        let cur =
                                            PathBuf::from(self.stems_modal.existing_dir_path.trim());
                                        if cur.is_dir() {
                                            dlg = dlg.set_directory(&cur);
                                        } else if self.songs_dir.is_dir() {
                                            dlg = dlg.set_directory(&self.songs_dir);
                                        }
                                        if let Some(folder) = dlg.pick_folder() {
                                            self.stems_modal.existing_dir_path =
                                                folder.to_string_lossy().into_owned();
                                        }
                                    }
                                    ui.add(
                                        egui::TextEdit::singleline(
                                            &mut self.stems_modal.existing_dir_path,
                                        )
                                        .hint_text("Select existing song folder…")
                                        .desired_width(f32::INFINITY),
                                    );
                                },
                            );
                            ui.add_space(4.0);
                            if let Some(summary) = &self.stems_modal.existing_scan_summary {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(summary)
                                            .small()
                                            .color(egui::Color32::from_rgb(22, 163, 74)),
                                    )
                                    .truncate(),
                                );
                            } else if !self.stems_modal.existing_dir_path.trim().is_empty() {
                                ui.colored_label(
                                    egui::Color32::from_rgb(220, 38, 38),
                                    egui::RichText::new(
                                        "No master audio (.mp3/.ogg/.m4a) found in this folder.",
                                    )
                                    .small(),
                                );
                            }
                        }
                    }

                    if !is_existing_mode {
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.label("Artist *:");
                            help_icon(
                                ui,
                                "Required. Used to name the song folder (<Artist> - <Title>) and auto-fill #ARTIST.",
                            );
                        });
                        ui.add(
                            egui::TextEdit::singleline(&mut self.stems_modal.artist)
                                .hint_text("Required (e.g. YOASOBI)")
                                .desired_width(f32::INFINITY),
                        );

                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.label("Title *:");
                            help_icon(
                                ui,
                                "Required. Used to name the song folder (<Artist> - <Title>) and auto-fill #TITLE.",
                            );
                        });
                        ui.add(
                            egui::TextEdit::singleline(&mut self.stems_modal.title)
                                .hint_text("Required (e.g. Idol)")
                                .desired_width(f32::INFINITY),
                        );

                        let artist_trimmed = self.stems_modal.artist.trim();
                        let title_trimmed = self.stems_modal.title.trim();
                        let preview_line =
                            if !artist_trimmed.is_empty() && !title_trimmed.is_empty() {
                                let base = resolve_base_name(artist_trimmed, title_trimmed, "song");
                                let dest = resolve_song_output_dir(&effective_dir, &base);
                                format!("Saves to: {}", dest.display())
                            } else {
                                format!(
                                    "Saves to: {} (enter Artist & Title)",
                                    effective_dir.join("<Artist> - <Title>").display()
                                )
                            };
                        ui.add_space(4.0);
                        ui.add(
                            egui::Label::new(egui::RichText::new(&preview_line).small().weak())
                                .truncate(),
                        )
                        .on_hover_text(&preview_line);
                    }
                });

                // Artwork drop slots stay active & un-dimmed even while stems are running.
                let files_being_dragged = ctx_has_hovered_files(ui.ctx());
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label("Artwork (optional):");
                    help_icon(
                        ui,
                        "Optional cover ([CO].jpg) and background ([BG].jpg) images. You can drop or pick images before or during processing—they are saved automatically into the song folder when finished.",
                    );
                });
                let slot_w = ((ui.available_width() - 8.0) / 2.0).max(90.0);
                let mut pick_slot: Option<ImageSlot> = None;
                ui.horizontal(|ui| {
                    let cover_sub = self
                        .stems_modal
                        .staged_cover
                        .as_ref()
                        .map(|a| a.label.as_str());
                    let bg_sub = self
                        .stems_modal
                        .staged_bg
                        .as_ref()
                        .map(|a| a.label.as_str());
                    let (c_rect, c_browse, c_clear) = artwork_slot_widget(
                        ui,
                        "stems_cover_slot",
                        "Cover",
                        cover_sub,
                        cover_sub.is_some(),
                        true,
                        slot_w,
                        files_being_dragged,
                        true,
                    );
                    let (b_rect, b_browse, b_clear) = artwork_slot_widget(
                        ui,
                        "stems_bg_slot",
                        "Background",
                        bg_sub,
                        bg_sub.is_some(),
                        true,
                        slot_w,
                        files_being_dragged,
                        true,
                    );
                    self.cover_drop_rect = Some(c_rect);
                    self.bg_drop_rect = Some(b_rect);
                    if c_clear {
                        self.stems_modal.staged_cover = None;
                    } else if c_browse {
                        pick_slot = Some(ImageSlot::Cover);
                    }
                    if b_clear {
                        self.stems_modal.staged_bg = None;
                    } else if b_browse {
                        pick_slot = Some(ImageSlot::Background);
                    }
                });
                if let Some(slot) = pick_slot {
                    self.browse_artwork_for_slot(slot, true);
                }

                if is_existing_mode {
                    ui.add_space(8.0);
                    let can_open = !running && existing_master.is_some();
                    let mut btn_resp = ui.add_enabled(
                        can_open,
                        egui::Button::new(egui::RichText::new("Open Song Folder").strong()),
                    );
                    if !can_open {
                        btn_resp = btn_resp.on_disabled_hover_text(if running {
                            "Wait for current processing to finish"
                        } else {
                            "Select a folder containing a master .mp3/.ogg/.m4a file"
                        });
                    }
                    if btn_resp.clicked() {
                        open_existing_master = existing_master.clone();
                    }
                } else {
                    ui.add_space(6.0);
                    ui.add_enabled_ui(!running, |ui| {
                        egui::CollapsingHeader::new("Advanced Settings")
                            .default_open(false)
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label("Split Stems:");
                                    help_icon(
                                        ui,
                                        "Runs HTDemucs AI to create isolated [Vocals] and [Instrumental] MP3s. Uncheck to only generate the master .mp3 and muted .mp4.",
                                    );
                                });
                                ui.checkbox(
                                    &mut self.stems_modal.split_stems,
                                    "Split Vocals & Instrumental (HTDemucs)",
                                );

                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    ui.label("Output Folder:");
                                    help_icon(
                                        ui,
                                        "Overrides your default Songs Folder (from Options → Songs Folder) for this song only.",
                                    );
                                });
                                let mut out_str = effective_dir.to_string_lossy().into_owned();
                                if ui
                                    .add(
                                        egui::TextEdit::singleline(&mut out_str)
                                            .desired_width(f32::INFINITY),
                                    )
                                    .changed()
                                {
                                    let trimmed = out_str.trim();
                                    self.stems_modal.output_dir_override = if trimmed.is_empty() {
                                        None
                                    } else {
                                        Some(PathBuf::from(trimmed))
                                    };
                                }
                                ui.horizontal(|ui| {
                                    if ui.button("Browse…").clicked() {
                                        let mut dlg = rfd::FileDialog::new();
                                        if effective_dir.is_dir() {
                                            dlg = dlg.set_directory(&effective_dir);
                                        }
                                        if let Some(folder) = dlg.pick_folder() {
                                            self.stems_modal.output_dir_override = Some(folder);
                                        }
                                    }
                                    if ui
                                        .add_enabled(
                                            self.stems_modal.output_dir_override.is_some(),
                                            egui::Button::new("Reset"),
                                        )
                                        .on_hover_text("Use default Songs Folder")
                                        .clicked()
                                    {
                                        self.stems_modal.output_dir_override = None;
                                    }
                                });

                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    ui.label("Video Preset:");
                                    help_icon(
                                        ui,
                                        "Resolution and CRF quality for the muted H.264 .mp4 background video. Ignored for audio-only inputs.",
                                    );
                                });
                                egui::ComboBox::from_id_salt("stems_video_preset")
                                    .selected_text(self.stems_modal.preset.label())
                                    .width(220.0)
                                    .truncate()
                                    .show_ui(ui, |ui| {
                                        for p in [
                                            VideoPreset::Compact,
                                            VideoPreset::Balanced,
                                            VideoPreset::High,
                                            VideoPreset::Source,
                                        ] {
                                            ui.selectable_value(
                                                &mut self.stems_modal.preset,
                                                p,
                                                p.label(),
                                            );
                                        }
                                    });

                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    ui.label("Device:");
                                    help_icon(
                                        ui,
                                        "Compute backend for HTDemucs stem separation. Auto picks the best available; CPU is the safest fallback.",
                                    );
                                });
                                egui::ComboBox::from_id_salt("stems_compute_device")
                                    .selected_text(self.stems_modal.device.label())
                                    .width(220.0)
                                    .truncate()
                                    .show_ui(ui, |ui| {
                                        for d in [
                                            ComputeDevice::Auto,
                                            ComputeDevice::Cpu,
                                            ComputeDevice::DirectML,
                                            ComputeDevice::CoreML,
                                        ] {
                                            ui.selectable_value(
                                                &mut self.stems_modal.device,
                                                d,
                                                d.label(),
                                            );
                                        }
                                    });

                                if both_tools_ok {
                                    ui.add_space(4.0);
                                    if ui
                                        .button("Re-check / Download Tools")
                                        .on_hover_text(
                                            "Verify portable FFmpeg, FFprobe, and yt-dlp in ./bin/",
                                        )
                                        .clicked()
                                    {
                                        setup_clicked = true;
                                    }
                                }
                            });
                    });

                    ui.add_space(8.0);
                    let ok_color = egui::Color32::from_rgb(22, 163, 74);
                    let miss_color = egui::Color32::from_rgb(220, 38, 38);
                    if both_tools_ok {
                        ui.colored_label(ok_color, "● FFmpeg & yt-dlp ready");
                    } else {
                        ui.horizontal_wrapped(|ui| {
                            ui.colored_label(
                                if ffmpeg_ok { ok_color } else { miss_color },
                                if ffmpeg_ok {
                                    "● FFmpeg: Ready"
                                } else {
                                    "○ FFmpeg: Missing"
                                },
                            );
                            ui.colored_label(
                                if ytdlp_ok { ok_color } else { miss_color },
                                if ytdlp_ok {
                                    "● yt-dlp: Ready"
                                } else {
                                    "○ yt-dlp: Missing"
                                },
                            );
                        });
                        if ui
                            .add_enabled(
                                !running,
                                egui::Button::new("Check / Download Tools (FFmpeg + yt-dlp)"),
                            )
                            .on_hover_text(
                                "Automatically download portable FFmpeg, FFprobe, and yt-dlp into ./bin/",
                            )
                            .clicked()
                        {
                            setup_clicked = true;
                        }
                    }

                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        let has_source = match self.stems_modal.source_mode {
                            SourceMode::File => !self.stems_modal.file_path.trim().is_empty(),
                            SourceMode::Url => !self.stems_modal.url_input.trim().is_empty(),
                            SourceMode::ExistingDir => false,
                        };
                        let has_artist = !self.stems_modal.artist.trim().is_empty();
                        let has_title = !self.stems_modal.title.trim().is_empty();
                        let tools_ready = ffmpeg_ok
                            && (self.stems_modal.source_mode != SourceMode::Url || ytdlp_ok);
                        let can_start =
                            !running && tools_ready && has_source && has_artist && has_title;
                        let disabled_reason = if running {
                            "Processing is already running"
                        } else if !ffmpeg_ok {
                            "FFmpeg is missing — click Check / Download Tools first"
                        } else if self.stems_modal.source_mode == SourceMode::Url && !ytdlp_ok {
                            "yt-dlp is missing — click Check / Download Tools first"
                        } else if !has_source {
                            "Select a local media file or enter a URL first"
                        } else if !has_artist || !has_title {
                            "Enter both Artist and Title (required)"
                        } else {
                            ""
                        };
                        let mut btn_resp =
                            ui.add_enabled(can_start, egui::Button::new("Start Processing"));
                        if !disabled_reason.is_empty() {
                            btn_resp = btn_resp.on_disabled_hover_text(disabled_reason);
                        }
                        if btn_resp.clicked() {
                            start_clicked = true;
                        }
                        if ui
                            .add_enabled(running, egui::Button::new("Stop / Cancel"))
                            .on_hover_text(
                                "Abort current download/encoding/separation and clean up temp files",
                            )
                            .clicked()
                        {
                            stop_clicked = true;
                        }
                    });

                    ui.add_space(4.0);
                    ui.label(egui::RichText::new(&self.stems_modal.status_line).small());
                    ui.add(
                        egui::ProgressBar::new(self.stems_modal.progress)
                            .show_percentage()
                            .animate(running),
                    );
                }

                if !is_existing_mode && !self.stems_modal.log_text.is_empty() {
                    ui.add_space(6.0);
                    let used_h = (ui.cursor().top() - content_top).max(0.0);
                    let log_h = (panel_height - used_h - 24.0).max(120.0);
                    egui::Frame::new()
                        .fill(ui.visuals().extreme_bg_color)
                        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                        .corner_radius(4.0)
                        .inner_margin(egui::Margin::same(6))
                        .show(ui, |ui| {
                            let mut readonly = self.stems_modal.log_text.as_str();
                            egui::ScrollArea::vertical()
                                .id_salt("stems_log_scroll")
                                .auto_shrink([false, false])
                                .min_scrolled_height(log_h)
                                .max_height(log_h)
                                .stick_to_bottom(true)
                                .show(ui, |ui| {
                                    ui.add(
                                        egui::TextEdit::multiline(&mut readonly)
                                            .frame(false)
                                            .font(egui::FontId::monospace(11.0))
                                            .desired_width(f32::INFINITY)
                                            .min_size(egui::vec2(ui.available_width(), log_h)),
                                    );
                                });
                        });
                }
            });

        if let Some(master_path) = open_existing_master {
            let loaded_txt = self.load_audio(master_path);
            let txt_status = loaded_txt.then(|| self.status.clone());
            let mut saved_art = Vec::new();
            if let Some(cov) = self.stems_modal.staged_cover.take() {
                self.save_dropped_image(&cov.bytes, ImageSlot::Cover);
                saved_art.push("Cover");
            }
            if let Some(bg) = self.stems_modal.staged_bg.take() {
                self.save_dropped_image(&bg.bytes, ImageSlot::Background);
                saved_art.push("Background");
            }
            self.stems_modal.open = false;
            self.refresh_output();
            self.status = txt_status.map_or_else(
                || {
                    if saved_art.is_empty() {
                        "Opened existing song folder.".into()
                    } else {
                        format!(
                            "Opened existing song folder (saved {}).",
                            saved_art.join(" & ")
                        )
                    }
                },
                |msg| {
                    if saved_art.is_empty() {
                        msg
                    } else {
                        format!("{msg} (saved {})", saved_art.join(" & "))
                    }
                },
            );
        } else if stop_clicked {
            self.cancel_stems_processing();
        } else if setup_clicked {
            self.start_tools_setup();
        } else if start_clicked {
            self.start_stems_processing();
        }
    }
}
