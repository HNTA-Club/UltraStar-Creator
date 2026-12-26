use eframe::egui;

use super::{PlaybackState, UscApp};
use crate::media::{ImageSlot, is_near_square, save_image_as_slot};
use crate::stems::resolve_base_name;

pub(super) struct PendingDroppedImage {
    pub(super) bytes: Vec<u8>,
    pub(super) width: u32,
    pub(super) height: u32,
}

pub(super) struct StagedArtwork {
    pub(super) bytes: Vec<u8>,
    pub(super) label: String,
}

pub(super) fn help_icon(ui: &mut egui::Ui, tip: &str) {
    let resp = ui
        .add(
            egui::Label::new(egui::RichText::new("(?)").small().weak())
                .selectable(false)
                .sense(egui::Sense::hover()),
        )
        .on_hover_cursor(egui::CursorIcon::Help);
    if resp.hovered() || (!resp.enabled() && resp.contains_pointer()) {
        egui::Tooltip::for_widget(&resp).show(|ui| {
            ui.set_max_width(ui.spacing().tooltip_width);
            ui.label(tip);
        });
    }
}

pub(super) fn ctx_has_hovered_files(ctx: &egui::Context) -> bool {
    ctx.input(|i| !i.raw.hovered_files.is_empty())
}

pub(super) fn format_artwork_label(name_hint: Option<&str>, width: u32, height: u32) -> String {
    name_hint
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(
            || format!("{width}×{height}"),
            |name| format!("{name} ({width}×{height})"),
        )
}

fn image_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
}

#[expect(clippy::too_many_arguments, reason = "immediate-mode egui panel state")]
pub(super) fn artwork_slot_widget(
    ui: &mut egui::Ui,
    id_salt: &str,
    title: &str,
    subtitle: Option<&str>,
    has_value: bool,
    show_clear: bool,
    slot_w: f32,
    files_being_dragged: bool,
    enabled: bool,
) -> (egui::Rect, bool, bool) {
    let pointer_pos = ui.ctx().input(|i| i.pointer.hover_pos());
    let slot_id = ui.make_persistent_id(id_salt);
    let prev_rect = ui.data(|d| d.get_temp::<egui::Rect>(slot_id));
    let drag_over = files_being_dragged
        && pointer_pos.is_some_and(|p| prev_rect.is_some_and(|r| r.contains(p)));

    let ok_color = egui::Color32::from_rgb(22, 163, 74);
    let fill = if drag_over {
        ui.visuals().selection.bg_fill.gamma_multiply(0.35)
    } else if has_value {
        ui.visuals().faint_bg_color
    } else {
        ui.visuals().extreme_bg_color
    };
    let stroke = if drag_over {
        ui.visuals().selection.stroke
    } else if files_being_dragged {
        egui::Stroke::new(
            1.5_f32,
            ui.visuals().selection.stroke.color.gamma_multiply(0.7),
        )
    } else if has_value {
        egui::Stroke::new(1.0_f32, ok_color.gamma_multiply(0.8))
    } else {
        ui.visuals().widgets.noninteractive.bg_stroke
    };

    let frame_resp = egui::Frame::new()
        .fill(fill)
        .stroke(stroke)
        .corner_radius(5.0)
        .inner_margin(egui::Margin::symmetric(6, 5))
        .show(ui, |ui| {
            ui.set_width((slot_w - 14.0).max(60.0));
            ui.set_min_height(34.0);
            ui.vertical(|ui| {
                let heading = if has_value {
                    egui::RichText::new(format!("✓ {title}"))
                        .small()
                        .strong()
                        .color(ok_color)
                } else {
                    egui::RichText::new(format!("+ {title}")).small().strong()
                };
                ui.add(egui::Label::new(heading).selectable(false).truncate());
                let sub = subtitle.unwrap_or("Drop or click");
                ui.add(
                    egui::Label::new(egui::RichText::new(sub).small().weak())
                        .selectable(false)
                        .truncate(),
                );
            });
        });

    let rect = frame_resp.response.rect;
    ui.data_mut(|d| d.insert_temp(slot_id, rect));

    let interact_resp = if enabled {
        ui.interact(rect, slot_id.with("click"), egui::Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        frame_resp.response
    };

    // Place the clear button AFTER ui.interact so hit-testing always routes
    // clicks on × to the clear button instead of the slot background.
    let mut clicked_clear = false;
    if show_clear && has_value && enabled {
        let clear_rect = egui::Rect::from_min_size(
            egui::pos2(rect.right() - 20.0, rect.top() + 3.0),
            egui::vec2(16.0, 16.0),
        );
        if ui
            .put(
                clear_rect,
                egui::Button::new(egui::RichText::new("×").small()).frame(false),
            )
            .on_hover_text(format!("Clear {title}"))
            .clicked()
        {
            clicked_clear = true;
        }
    }

    let clicked_browse = enabled && !clicked_clear && interact_resp.clicked();
    if let Some(sub) = subtitle {
        interact_resp.on_hover_text(sub);
    }
    (rect, clicked_browse, clicked_clear)
}

impl UscApp {
    pub(super) fn save_dropped_image(&mut self, bytes: &[u8], slot: ImageSlot) {
        let Some(audio_path) = &self.audio_path else {
            self.status =
                "Load or prepare a song first before dropping a Cover/Background image.".into();
            return;
        };
        let Some(song_dir) = audio_path.parent() else {
            return;
        };
        let fallback = audio_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("song");
        let base_name = resolve_base_name(&self.header.artist, &self.header.title, fallback);
        match save_image_as_slot(bytes, song_dir, &base_name, slot) {
            Ok((filename, w, h)) => {
                match slot {
                    ImageSlot::Cover => self.header.cover = filename.clone(),
                    ImageSlot::Background => self.header.background = filename.clone(),
                }
                self.refresh_media();
                self.status = format!("Saved {filename} ({w}×{h}).");
            }
            Err(err) => {
                self.status = err;
            }
        }
    }

    fn process_dropped_image(&mut self, bytes: Vec<u8>) {
        if self.audio_path.is_none() {
            self.status =
                "Load or prepare a song first before dropping a Cover/Background image.".into();
            return;
        }
        let Some((w, h)) = image_dimensions(&bytes) else {
            self.status = "Dropped file could not be decoded as an image.".into();
            return;
        };
        if is_near_square(w, h) {
            self.save_dropped_image(&bytes, ImageSlot::Cover);
        } else {
            self.pending_image = Some(PendingDroppedImage {
                bytes,
                width: w,
                height: h,
            });
        }
    }

    fn stage_artwork(&mut self, bytes: Vec<u8>, name_hint: Option<&str>, slot: ImageSlot) {
        let Some((w, h)) = image_dimensions(&bytes) else {
            self.status = "Image file could not be decoded (supported: JPG, PNG, WebP).".into();
            return;
        };
        let label = format_artwork_label(name_hint, w, h);
        let staged = StagedArtwork {
            bytes,
            label: label.clone(),
        };
        match slot {
            ImageSlot::Cover => {
                self.stems_modal.staged_cover = Some(staged);
                self.status = format!("Queued Cover: {label}");
            }
            ImageSlot::Background => {
                self.stems_modal.staged_bg = Some(staged);
                self.status = format!("Queued Background: {label}");
            }
        }
    }

    pub(super) fn browse_artwork_for_slot(&mut self, slot: ImageSlot, stage_for_prep: bool) {
        let mut dlg = rfd::FileDialog::new().add_filter("Images", &["jpg", "jpeg", "png", "webp"]);
        if let Some(dir) = &self.default_dir {
            dlg = dlg.set_directory(dir);
        }
        let Some(path) = dlg.pick_file() else {
            return;
        };
        if let Some(parent) = path.parent() {
            self.default_dir = Some(parent.to_path_buf());
        }
        let Ok(bytes) = std::fs::read(&path) else {
            self.status = format!("Failed to read {}", path.display());
            return;
        };
        let name = path.file_name().and_then(|n| n.to_str());
        if stage_for_prep {
            self.stage_artwork(bytes, name, slot);
        } else {
            self.save_dropped_image(&bytes, slot);
        }
    }

    pub(super) fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        if matches!(self.state, PlaybackState::Playing | PlaybackState::Paused) {
            return;
        }
        let drop_pos = ctx.input(|i| i.pointer.hover_pos().or_else(|| i.pointer.latest_pos()));
        let explicit_slot = drop_pos.and_then(|pos| {
            if self.cover_drop_rect.is_some_and(|r| r.contains(pos)) {
                Some(ImageSlot::Cover)
            } else if self.bg_drop_rect.is_some_and(|r| r.contains(pos)) {
                Some(ImageSlot::Background)
            } else {
                None
            }
        });

        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        for file in dropped {
            if let Some(path) = file.path {
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .map(str::to_ascii_lowercase)
                    .unwrap_or_default();
                if matches!(ext.as_str(), "mp3" | "ogg" | "m4a") {
                    if !self.stems_modal.running {
                        self.request_load_audio(path);
                    }
                } else if matches!(
                    ext.as_str(),
                    "mp4" | "mkv" | "webm" | "mov" | "avi" | "flac" | "wav"
                ) {
                    if !self.stems_modal.running {
                        self.open_stems_modal(Some(path));
                    }
                } else if ext == "txt" {
                    self.load_lyrics_file(&path);
                } else if matches!(ext.as_str(), "jpg" | "jpeg" | "png" | "webp")
                    && let Ok(bytes) = std::fs::read(&path)
                {
                    let name = path.file_name().and_then(|n| n.to_str());
                    self.handle_dropped_image_bytes(bytes, name, explicit_slot);
                }
            } else if let Some(bytes) = file.bytes {
                self.handle_dropped_image_bytes(bytes.to_vec(), None, explicit_slot);
            }
        }
    }

    fn handle_dropped_image_bytes(
        &mut self,
        bytes: Vec<u8>,
        name_hint: Option<&str>,
        explicit_slot: Option<ImageSlot>,
    ) {
        if self.stems_modal.open {
            let slot = explicit_slot.unwrap_or_else(|| {
                if let Some((w, h)) = image_dimensions(&bytes)
                    && !is_near_square(w, h)
                {
                    ImageSlot::Background
                } else {
                    ImageSlot::Cover
                }
            });
            self.stage_artwork(bytes, name_hint, slot);
        } else if let Some(slot) = explicit_slot {
            self.save_dropped_image(&bytes, slot);
        } else {
            self.process_dropped_image(bytes);
        }
    }
}
