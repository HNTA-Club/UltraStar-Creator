use std::path::PathBuf;

use eframe::egui;

use super::artwork::help_icon;
use super::{PlaybackState, UscApp, about};
use crate::audio::AudioEngine;
use crate::media::ImageSlot;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FinishModal {
    DuetPass { tapped: usize, total: usize },
    SongComplete,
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
            egui::Window::new(match modal {
                FinishModal::DuetPass { .. } => "Pass Finished",
                FinishModal::SongComplete => "Tapping Finished",
            })
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| match modal {
                FinishModal::DuetPass { tapped, total } => {
                    ui.label(format!(
                        "Finished tapping this pass ({tapped}/{total} syllables tapped overall).\nSwitch singer filter to continue tapping another singer, or save."
                    ));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Continue With Another Singer").clicked() {
                            self.state = PlaybackState::Initialized;
                            self.finish_modal = None;
                        }
                        if ui.button("Save UltraStar File").clicked() {
                            self.state = PlaybackState::Initialized;
                            self.finish_modal = None;
                            self.save_output_dialog();
                        }
                    });
                }
                FinishModal::SongComplete => {
                    ui.label("Congratulations! You successfully tapped this song.");
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if ui.button("Try Again (Reset)").clicked() {
                            self.finish_modal = None;
                            self.reset_tapping();
                        }
                        if ui.button("Save UltraStar File").clicked() {
                            self.state = PlaybackState::Initialized;
                            self.finish_modal = None;
                            self.save_output_dialog();
                        }
                    });
                }
            });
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
