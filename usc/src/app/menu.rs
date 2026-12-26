use eframe::egui;
use eframe::egui::containers::menu::{MenuButton, MenuConfig, SubMenuButton};

use super::{MOD_LABEL, ThemeMode, UscApp, about};
use crate::romaji::{HatsuonMode, LongVowelMode, convert_text_with_romaji};
use crate::stems::default_songs_dir;

impl UscApp {
    pub(super) fn show_menu_bar(&mut self, ctx: &egui::Context, locked: bool) {
        egui::TopBottomPanel::top("menu_bar").show(ctx, |ui| {
            egui::MenuBar::new().ui(ui, |ui| {
                ui.menu_button("File", |ui| {
                    if ui
                        .add_enabled(
                            !locked,
                            egui::Button::new(format!("Open Audio... ({MOD_LABEL}+O)")),
                        )
                        .clicked()
                    {
                        ui.close();
                        self.open_audio_dialog();
                    }
                    if ui
                        .add_enabled(!locked, egui::Button::new("Prepare Media..."))
                        .clicked()
                    {
                        ui.close();
                        self.open_stems_modal(None);
                    }
                    if ui
                        .add_enabled(!locked, egui::Button::new("Open Lyrics..."))
                        .clicked()
                    {
                        ui.close();
                        self.open_lyrics_dialog();
                    }
                    if ui
                        .add_enabled(
                            self.audio_path.is_some(),
                            egui::Button::new(format!("Save UltraStar File... ({MOD_LABEL}+S)")),
                        )
                        .clicked()
                    {
                        ui.close();
                        self.save_output_dialog();
                    }
                    if ui
                        .add_enabled(
                            self.audio_path.is_some() && !locked,
                            egui::Button::new("Refresh Media (F5)"),
                        )
                        .clicked()
                    {
                        ui.close();
                        self.refresh_media();
                    }
                    ui.separator();
                    if ui.button(format!("Quit ({MOD_LABEL}+Q)")).clicked() {
                        ui.close();
                        self.request_close(ctx);
                    }
                });

                MenuButton::new("Options")
                    .config(
                        MenuConfig::new()
                            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside),
                    )
                    .ui(ui, |ui| {
                        let mut save_prefs = false;
                        ui.menu_button("Theme", |ui| {
                            for (mode, label) in [
                                (ThemeMode::System, "Follow System"),
                                (ThemeMode::Light, "Light"),
                                (ThemeMode::Dark, "Dark"),
                            ] {
                                if ui.selectable_value(&mut self.theme, mode, label).clicked() {
                                    ctx.set_theme(self.theme.to_egui());
                                    save_prefs = true;
                                    ui.close();
                                }
                            }
                        });
                        ui.menu_button("Songs Folder", |ui| {
                            ui.label(
                                egui::RichText::new(self.songs_dir.display().to_string())
                                    .small()
                                    .weak(),
                            );
                            ui.separator();
                            if ui.button("Change Songs Folder…").clicked() {
                                let mut dlg = rfd::FileDialog::new();
                                if self.songs_dir.is_dir() {
                                    dlg = dlg.set_directory(&self.songs_dir);
                                }
                                if let Some(folder) = dlg.pick_folder() {
                                    self.songs_dir = folder;
                                    save_prefs = true;
                                }
                                ui.close();
                            }
                            if ui.button("Reset to Default").clicked() {
                                self.songs_dir = default_songs_dir();
                                save_prefs = true;
                                ui.close();
                            }
                        });
                        SubMenuButton::new("Japanese / Romaji")
                            .config(
                                MenuConfig::new()
                                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside),
                            )
                            .ui(ui, |ui| {
                                let sample = "たかい とうきょう ラーメン";
                                let needs_recompute = self
                                    .romaji_preview_cache
                                    .as_ref()
                                    .is_none_or(|(cfg, _)| cfg != &self.romaji_cfg);
                                if needs_recompute {
                                    let text = convert_text_with_romaji(sample, &self.romaji_cfg);
                                    self.romaji_preview_cache =
                                        Some((self.romaji_cfg.clone(), text));
                                }
                                let preview = self
                                    .romaji_preview_cache
                                    .as_ref()
                                    .map_or("", |(_, s)| s.as_str());
                                egui::Frame::new()
                                    .fill(ui.visuals().faint_bg_color)
                                    .corner_radius(4.0)
                                    .inner_margin(egui::Margin::symmetric(8, 6))
                                    .show(ui, |ui| {
                                        ui.set_min_width(ui.available_width());
                                        ui.label(
                                            egui::RichText::new(format!("Preview: {sample}"))
                                                .small()
                                                .weak(),
                                        );
                                        ui.label(
                                            egui::RichText::new(format!("→ {preview}")).strong(),
                                        );
                                    });
                                ui.separator();
                                ui.horizontal(|ui| {
                                    ui.label("Split char:");
                                    save_prefs |= ui
                                        .selectable_value(
                                            &mut self.romaji_cfg.split_char,
                                            '•',
                                            "• (Bullet)",
                                        )
                                        .changed();
                                    save_prefs |= ui
                                        .selectable_value(
                                            &mut self.romaji_cfg.split_char,
                                            '+',
                                            "+ (Plus)",
                                        )
                                        .changed();
                                });
                                ui.horizontal(|ui| {
                                    ui.label("Long vowels:");
                                    save_prefs |= ui
                                        .selectable_value(
                                            &mut self.romaji_cfg.long_vowels,
                                            LongVowelMode::Ascii,
                                            "ASCII (tou)",
                                        )
                                        .changed();
                                    save_prefs |= ui
                                        .selectable_value(
                                            &mut self.romaji_cfg.long_vowels,
                                            LongVowelMode::Double,
                                            "Double (too)",
                                        )
                                        .changed();
                                    save_prefs |= ui
                                        .selectable_value(
                                            &mut self.romaji_cfg.long_vowels,
                                            LongVowelMode::Macron,
                                            "Macron (tō)",
                                        )
                                        .changed();
                                });
                                ui.horizontal(|ui| {
                                    ui.label("Hatsuon (ん):");
                                    save_prefs |= ui
                                        .selectable_value(
                                            &mut self.romaji_cfg.hatsuon,
                                            HatsuonMode::Attach,
                                            "Attach (shin)",
                                        )
                                        .changed();
                                    save_prefs |= ui
                                        .selectable_value(
                                            &mut self.romaji_cfg.hatsuon,
                                            HatsuonMode::Standalone,
                                            "Standalone (shi•n)",
                                        )
                                        .changed();
                                });
                                save_prefs |= ui
                                    .checkbox(
                                        &mut self.romaji_cfg.merge_diphthongs,
                                        "Merge diphthongs (tai•you, se•kai)",
                                    )
                                    .changed();
                                save_prefs |= ui
                                    .checkbox(
                                        &mut self.romaji_cfg.strict_mora,
                                        "Strict mora (split ー)",
                                    )
                                    .changed();
                            });
                        ui.separator();
                        ui.label("Playback Speed:");
                        if ui
                            .add(egui::Slider::new(&mut self.speed_pct, 50..=150).suffix("%"))
                            .changed()
                        {
                            save_prefs = true;
                            if locked {
                                self.apply_tempo((self.speed_pct - 100) as f32);
                            }
                        }
                        if ui.button("Reset Speed (100%)").clicked() {
                            self.speed_pct = 100;
                            save_prefs = true;
                            if locked {
                                self.apply_tempo(0.0);
                            }
                        }
                        if save_prefs {
                            self.save_settings();
                        }
                    });

                if about::show_menu(ui, &mut self.about_modal) {
                    self.stems_modal.refresh_tools_status();
                }
            });
        });
    }

    pub(super) fn show_error_banner(&mut self, ctx: &egui::Context) {
        if let Some(err) = self.error_banner.clone() {
            egui::TopBottomPanel::top("error_banner").show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.colored_label(
                        egui::Color32::from_rgb(220, 38, 38),
                        format!("Audio error: {err}"),
                    );
                    if ui.button("Dismiss").clicked() {
                        self.error_banner = None;
                    }
                });
            });
        }
    }

    pub(super) fn show_status_bar(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("status_bar").show(ctx, |ui| {
            let mut open_stems = false;
            let mut cancel_stems = false;
            ui.horizontal(|ui| {
                ui.label(&self.status);
                if let Some(session) = &self.session {
                    let (done, total) = session.progress();
                    let frac = if total > 0 {
                        done as f32 / total as f32
                    } else {
                        0.0
                    };
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add(
                            egui::ProgressBar::new(frac)
                                .desired_width(180.0)
                                .text(format!("{done}/{total}")),
                        );
                    });
                } else if self.stems_modal.running && !self.stems_modal.open {
                    let frac = self.stems_modal.progress.clamp(0.0, 1.0);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.small_button("Cancel").clicked() {
                            cancel_stems = true;
                        }
                        if ui.small_button("View").clicked() {
                            open_stems = true;
                        }
                        ui.add(
                            egui::ProgressBar::new(frac)
                                .desired_width(150.0)
                                .text(format!("Preparing: {:.0}%", frac * 100.0))
                                .animate(true),
                        );
                    });
                }
            });
            if open_stems {
                self.stems_modal.open = true;
            } else if cancel_stems {
                self.cancel_stems_processing();
            }
        });
    }
}
