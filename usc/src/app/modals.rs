use std::path::PathBuf;

use eframe::egui;

use super::artwork::help_icon;
use super::{PlaybackState, UscApp, about, tap};
use crate::audio::AudioEngine;
use crate::media::ImageSlot;
use crate::tapping::{DuetProgress, Filter};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FinishModal {
    DuetPass {
        progress: DuetProgress,
        finished_filter: Filter,
    },
    DuetMissingTrack {
        progress: DuetProgress,
        finished_filter: Filter,
    },
    SongComplete {
        duet: Option<DuetProgress>,
        finished_filter: Filter,
    },
}

fn render_duet_summary(ui: &mut egui::Ui, progress: DuetProgress, p1_name: &str, p2_name: &str) {
    let label_for = |name: &str, fallback: &str| {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            fallback.to_owned()
        } else {
            format!("{fallback} ({trimmed})")
        }
    };
    let status_line = |ui: &mut egui::Ui, label: &str, tapped: usize, total: usize| {
        let suffix = if tapped == total {
            "✓ done"
        } else if tapped == 0 {
            "not tapped yet"
        } else {
            "incomplete"
        };
        ui.label(format!("• {label}: {tapped}/{total} syllables ({suffix})"));
    };

    if progress.p1_total > 0 {
        status_line(
            ui,
            &label_for(p1_name, "P1"),
            progress.p1_tapped,
            progress.p1_total,
        );
    }
    if progress.p2_total > 0 {
        status_line(
            ui,
            &label_for(p2_name, "P2"),
            progress.p2_tapped,
            progress.p2_total,
        );
    }
    if progress.both_total > 0 {
        status_line(ui, "Both", progress.both_tapped, progress.both_total);
    }
}

pub(super) struct FirstRunModal {
    pub(super) open: bool,
    pub(super) creator: String,
    pub(super) songs_dir: String,
}

impl UscApp {
    pub(super) fn show_modals(&mut self, ctx: &egui::Context) {
        if let Some(pending) = self.pending_image.take() {
            let mut chosen_slot: Option<ImageSlot> = None;
            let mut keep_open = true;
            egui::Window::new("Dropped Image")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(format!(
                        "Dropped image is {}×{} (not square). Save as Cover or Background?",
                        pending.width, pending.height
                    ));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Save as Cover ([CO].jpg)").clicked() {
                            chosen_slot = Some(ImageSlot::Cover);
                            keep_open = false;
                        }
                        if ui.button("Save as Background ([BG].jpg)").clicked() {
                            chosen_slot = Some(ImageSlot::Background);
                            keep_open = false;
                        }
                        if ui.button("Cancel").clicked() {
                            keep_open = false;
                        }
                    });
                });
            if let Some(slot) = chosen_slot {
                self.save_dropped_image(&pending.bytes, slot);
            } else if keep_open {
                self.pending_image = Some(pending);
            }
        }

        if let Some(modal) = self.finish_modal {
            let mut next_filter_to_prepare: Option<Filter> = None;
            let mut filter_to_retap: Option<Filter> = None;
            let mut close_only = false;
            let mut save_now = false;
            let mut reset_all = false;

            egui::Window::new(match modal {
                FinishModal::DuetPass { .. } => "Duet Pass Finished",
                FinishModal::DuetMissingTrack { .. } => "Duet Track Missing",
                FinishModal::SongComplete { .. } => "Tapping Finished",
            })
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| match modal {
                FinishModal::DuetPass {
                    progress,
                    finished_filter,
                } => {
                    ui.label("This duet pass is done, but some tracks are still untapped:");
                    ui.add_space(4.0);
                    render_duet_summary(ui, progress, &self.singer_p1, &self.singer_p2);
                    if progress.p1_track_empty() {
                        ui.add_space(4.0);
                        ui.label("Note: P1 has no lyrics tagged yet ([P1] or [Both]).");
                    }
                    if progress.p2_track_empty() {
                        ui.add_space(4.0);
                        ui.label("Note: P2 has no lyrics tagged yet ([P2] or [Both]).");
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if let Some(next_filter) = progress.recommended_next_filter() {
                            let label = format!("Continue: {}", tap::filter_label(next_filter));
                            if ui.button(egui::RichText::new(label).strong()).clicked() {
                                next_filter_to_prepare = Some(next_filter);
                            }
                        } else if ui.button("Continue With Another Singer").clicked() {
                            close_only = true;
                        }
                        if ui.button("Re-tap This Pass").clicked() {
                            filter_to_retap = Some(finished_filter);
                        }
                        if ui.button("Close").clicked() {
                            close_only = true;
                        }
                    });
                }
                FinishModal::DuetMissingTrack {
                    progress,
                    finished_filter,
                } => {
                    let missing = match (progress.p1_track_empty(), progress.p2_track_empty()) {
                        (true, true) => "Neither P1 nor P2 has lyrics assigned yet.",
                        (true, false) => "P1 has no lyrics assigned yet.",
                        (false, true) => "P2 has no lyrics assigned yet.",
                        (false, false) => "A duet track has no lyrics assigned yet.",
                    };
                    ui.label(format!(
                        "{missing} Tag lines with [P1]/[P2]/[Both] in the lyrics editor (or uncheck Duet song) before saving."
                    ));
                    ui.add_space(4.0);
                    render_duet_summary(ui, progress, &self.singer_p1, &self.singer_p2);
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui
                            .button(egui::RichText::new("Back to Editor").strong())
                            .clicked()
                        {
                            close_only = true;
                        }
                        if ui.button("Re-tap This Pass").clicked() {
                            filter_to_retap = Some(finished_filter);
                        }
                        if ui.button("Save Anyway…").clicked() {
                            save_now = true;
                        }
                    });
                }
                FinishModal::SongComplete {
                    duet,
                    finished_filter,
                } => {
                    if let Some(progress) = duet {
                        ui.label("All duet tracks are tapped!");
                        ui.add_space(4.0);
                        render_duet_summary(ui, progress, &self.singer_p1, &self.singer_p2);
                    } else {
                        ui.label("Congratulations! You successfully tapped this song.");
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui
                            .button(egui::RichText::new("Save UltraStar File").strong())
                            .clicked()
                        {
                            save_now = true;
                        }
                        if duet.is_some() && finished_filter != Filter::All
                            && ui.button("Re-tap This Pass").clicked()
                        {
                            filter_to_retap = Some(finished_filter);
                        }
                        let reset_lbl = if duet.is_some() {
                            "Reset All"
                        } else {
                            "Try Again (Reset)"
                        };
                        if ui.button(reset_lbl).clicked() {
                            reset_all = true;
                        }
                        if ui.button("Close").clicked() {
                            close_only = true;
                        }
                    });
                }
            });

            if let Some(next_filter) = next_filter_to_prepare {
                self.prepare_filter_pass(next_filter);
            } else if let Some(filter) = filter_to_retap {
                self.reset_filter_pass(filter);
            } else if save_now {
                self.state = PlaybackState::Initialized;
                self.finish_modal = None;
                self.save_output_dialog();
            } else if reset_all {
                self.finish_modal = None;
                self.reset_tapping();
            } else if close_only {
                self.state = PlaybackState::Initialized;
                self.finish_modal = None;
            }
        }

        if self.confirm_close_modal {
            let mut cancel = false;
            let mut save_first = false;
            let mut quit_anyway = false;
            let running = self.stems_modal.running;
            let can_save = self.audio_path.is_some() && !self.output_text.is_empty();

            egui::Window::new("Quit UltraStar Creator?")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    let msg = if running {
                        "Media preparation is still running. Closing now will cancel it and discard any unsaved lyrics or tapping progress."
                    } else {
                        "Closing now will discard any unsaved lyrics or tapping progress for the current song."
                    };
                    ui.label(msg);
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Cancel").clicked() {
                            cancel = true;
                        }
                        if can_save && ui.button("Save .txt…").clicked() {
                            save_first = true;
                        }
                        if ui.button("Quit Anyway").clicked() {
                            quit_anyway = true;
                        }
                    });
                });

            if cancel {
                self.confirm_close_modal = false;
            } else if save_first {
                self.confirm_close_modal = false;
                self.save_output_dialog();
            } else if quit_anyway {
                if running {
                    self.cancel_stems_processing();
                }
                self.confirm_close_modal = false;
                self.allowed_to_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }

        if self.first_run.open && !self.confirm_close_modal {
            let mut save_clicked = false;
            let mut skip_clicked = false;

            egui::Window::new("Welcome to UltraStar Creator")
                .collapsible(false)
                .resizable(false)
                .default_width(440.0)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(
                        "Set your creator name and default songs folder (you can change these anytime later).",
                    );
                    ui.add_space(8.0);

                    ui.horizontal(|ui| {
                        ui.label("Creator Name:");
                        help_icon(
                            ui,
                            "Your username or handle, automatically written to #CREATOR in every song you make.",
                        );
                    });
                    ui.add(
                        egui::TextEdit::singleline(&mut self.first_run.creator)
                            .hint_text("e.g. your nickname")
                            .desired_width(f32::INFINITY),
                    );

                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label("Songs Folder:");
                        help_icon(
                            ui,
                            "Base folder where Prepare Media creates an <Artist> - <Title> subfolder for each song.",
                        );
                    });
                    ui.allocate_ui_with_layout(
                        egui::vec2(ui.available_width(), ui.spacing().interact_size.y),
                        egui::Layout::right_to_left(egui::Align::Center),
                        |ui| {
                            if ui.button("Browse…").clicked() {
                                let mut dlg = rfd::FileDialog::new();
                                let cur = PathBuf::from(self.first_run.songs_dir.trim());
                                if cur.is_dir() {
                                    dlg = dlg.set_directory(&cur);
                                }
                                if let Some(folder) = dlg.pick_folder() {
                                    self.first_run.songs_dir =
                                        folder.to_string_lossy().into_owned();
                                }
                            }
                            ui.add(
                                egui::TextEdit::singleline(&mut self.first_run.songs_dir)
                                    .desired_width(f32::INFINITY),
                            );
                        },
                    );

                    ui.add_space(10.0);
                    ui.separator();
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .button(egui::RichText::new("Save & Continue").strong())
                            .clicked()
                        {
                            save_clicked = true;
                        }
                        if ui.button("Skip for now").clicked() {
                            skip_clicked = true;
                        }
                    });
                });

            if save_clicked {
                self.header.creator = self.first_run.creator.trim().to_owned();
                let dir_trimmed = self.first_run.songs_dir.trim();
                if !dir_trimmed.is_empty() {
                    self.songs_dir = PathBuf::from(dir_trimmed);
                }
                self.setup_completed = true;
                self.first_run.open = false;
                self.save_settings();
                self.refresh_output();
            } else if skip_clicked {
                self.setup_completed = true;
                self.first_run.open = false;
                self.save_settings();
            }
        }

        if let Some(pending_path) = self.pending_audio_load.clone()
            && !self.confirm_close_modal
        {
            let mut cancel = false;
            let mut save_first = false;
            let mut discard_and_open = false;
            let can_save = self.audio_path.is_some();

            egui::Window::new("Unsaved Tapping Progress")
                .collapsible(false)
                .resizable(false)
                .default_width(380.0)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(
                        "You have unsaved tapping progress. Save it before opening another song?",
                    );
                    ui.add_space(8.0);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("Cancel").clicked() {
                            cancel = true;
                        }
                        if can_save && ui.button("Save .txt…").clicked() {
                            save_first = true;
                        }
                        if ui.button("Discard & Open").clicked() {
                            discard_and_open = true;
                        }
                    });
                });

            if cancel {
                self.pending_audio_load = None;
            } else if save_first {
                self.save_output_dialog();
                if !self.dirty {
                    self.pending_audio_load = None;
                    self.load_audio(pending_path);
                }
            } else if discard_and_open {
                self.pending_audio_load = None;
                self.load_audio(pending_path);
            }
        }

        if self.about_modal.is_some() {
            let bass_versions = self.audio.as_ref().ok().map(AudioEngine::versions);
            about::show_modal(
                ctx,
                &mut self.about_modal,
                bass_versions,
                self.stems_modal.ffmpeg_ok,
                self.stems_modal.ytdlp_ok,
            );
        }
    }
}
