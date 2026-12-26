use eframe::egui;

use crate::media::FolderMedia;
use crate::song::Header;

pub const SONGS_LANGUAGES: &[&str] = &[
    "",
    "Arabic",
    "Chinese",
    "Croatian",
    "Czech",
    "Danish",
    "Dutch",
    "English",
    "Finnish",
    "French",
    "German",
    "Hindi",
    "Italian",
    "Japanese",
    "Korean",
    "Latin",
    "Norwegian",
    "Polish",
    "Portuguese",
    "Portuguese (Brazil)",
    "Romanian",
    "Russian",
    "Slovak",
    "Slowenian",
    "Spanish",
    "Spanish (Latino)",
    "Swedish",
    "Turkish",
];

pub const SONGS_GENRES: &[&str] = &[
    "",
    "A capella",
    "Acid",
    "Acid Jazz",
    "Acid Punk",
    "Acoustic",
    "AlternRock",
    "Alternative",
    "Ambient",
    "Avantgarde",
    "Ballad",
    "Bass",
    "Bebob",
    "Big Band",
    "Bluegrass",
    "Blues",
    "Booty Bass",
    "Cabaret",
    "Celtic",
    "Chamber Music",
    "Chanson",
    "Chorus",
    "Christian Rap",
    "Classic Rock",
    "Classical",
    "Club",
    "Comedy",
    "Country",
    "Cult",
    "Dance",
    "Dance Hall",
    "Darkwave",
    "Death Metal",
    "Disco",
    "Dream",
    "Duet",
    "Easy Listening",
    "Electronic",
    "Ethnic",
    "Euro-House",
    "Euro-Techno",
    "Eurodance",
    "Fast Fusion",
    "Folk",
    "Folk-Rock",
    "Folklore",
    "Freestyle",
    "Funk",
    "Fusion",
    "Game",
    "Gangsta",
    "Gospel",
    "Gothic",
    "Gothic Rock",
    "Grunge",
    "Hard Rock",
    "Hip-Hop",
    "House",
    "Humour",
    "Industrial",
    "Instrumental",
    "Instrumental Pop",
    "Instrumental Rock",
    "Jazz",
    "Jazz+Funk",
    "Jungle",
    "Latin",
    "Lo-Fi",
    "Meditative",
    "Metal",
    "Musical",
    "National Folk",
    "Native American",
    "New Age",
    "New Wave",
    "Noise",
    "Oldies",
    "Opera",
    "Other",
    "Polka",
    "Pop",
    "Pop-Folk",
    "Pop/Funk",
    "Porn Groove",
    "Power Ballad",
    "Pranks",
    "Primus",
    "Progressive Rock",
    "Psychadelic",
    "Psychedelic Rock",
    "Punk",
    "Punk Rock",
    "R&B",
    "Rap",
    "Rave",
    "Reggae",
    "Retro",
    "Revival",
    "Rhythmic Soul",
    "Rock",
    "Rock & Roll",
    "Samba",
    "Satire",
    "Schlager",
    "Showtunes",
    "Ska",
    "Slow Jam",
    "Slow Rock",
    "Sonata",
    "Soul",
    "Sound Clip",
    "Soundtrack",
    "Southern Rock",
    "Space",
    "Speech",
    "Swing",
    "Symphonic Rock",
    "Symphony",
    "Tango",
    "Techno",
    "Techno-Industrial",
    "Top",
    "Trailer",
    "Trance",
    "Tribal",
    "Trip-Hop",
    "Vocal",
];

#[derive(Default)]
pub(super) struct HeaderActions {
    pub(super) prepare_stems: bool,
    pub(super) refresh_media: bool,
    pub(super) browse_cover: bool,
    pub(super) browse_background: bool,
    pub(super) cover_drop_rect: Option<egui::Rect>,
    pub(super) bg_drop_rect: Option<egui::Rect>,
    pub(super) changed: bool,
    pub(super) creator_changed: bool,
    pub(super) bpm_changed: bool,
}

#[expect(clippy::too_many_arguments, reason = "immediate-mode egui panel state")]
pub(super) fn show(
    ui: &mut egui::Ui,
    header: &mut Header,
    is_duet: &mut bool,
    singer_p1: &mut String,
    singer_p2: &mut String,
    media: &FolderMedia,
    has_audio: bool,
    locked: bool,
    stems_progress: Option<f32>,
    files_being_dragged: bool,
) -> HeaderActions {
    let mut actions = HeaderActions::default();

    ui.heading("Song Header");
    ui.add_space(4.0);

    ui.horizontal_wrapped(|ui| {
        let btn_label = match stems_progress {
            Some(frac) => format!("Preparing Media… ({:.0}%)", frac.clamp(0.0, 1.0) * 100.0),
            None => "Prepare Media…".to_string(),
        };
        if ui
            .add_enabled(
                !locked,
                egui::Button::new(egui::RichText::new(btn_label).strong()),
            )
            .on_hover_text(
                "Prepare a song from a local video/audio file or a media URL (optional HTDemucs stem splitting)",
            )
            .clicked()
        {
            actions.prepare_stems = true;
        }
        if has_audio
            && ui
                .add_enabled(!locked, egui::Button::new("Refresh (F5)"))
                .clicked()
        {
            actions.refresh_media = true;
        }
    });
    ui.add_space(6.0);

    if !has_audio {
        egui::Frame::new()
            .fill(ui.visuals().faint_bg_color)
            .corner_radius(6.0)
            .inner_margin(egui::Margin::same(12))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(egui::RichText::new("No song loaded yet.").strong());
                ui.add_space(4.0);
                ui.label(
                    "Click Prepare Media… to create a song from a video, audio file, or URL, or drag & drop a file here.",
                );
                ui.add_space(6.0);
                ui.label(
                    egui::RichText::new(format!(
                        "Have an existing MP3 folder? Use File → Open Audio… ({}+O) or drop the .mp3 here.",
                        super::MOD_LABEL
                    ))
                    .small()
                    .weak(),
                );
            });
        return actions;
    }

    egui::ScrollArea::vertical()
        .id_salt("header_scroll")
        .show(ui, |ui| {
            ui.add_enabled_ui(!locked, |ui| {
                egui::Grid::new("header_grid")
                    .num_columns(2)
                    .spacing([8.0, 6.0])
                    .show(ui, |ui| {
                        actions.changed |= text_row(ui, "Artist:", &mut header.artist);
                        actions.changed |= text_row(ui, "Title:", &mut header.title);

                        ui.label("Duet:");
                        if ui.checkbox(is_duet, "Duet song").changed() {
                            actions.changed = true;
                        }
                        ui.end_row();

                        if *is_duet {
                            actions.changed |= text_row(ui, "Singer P1:", singer_p1);
                            actions.changed |= text_row(ui, "Singer P2:", singer_p2);
                        }

                        actions.changed |=
                            combo_preset_row(ui, "Language:", &mut header.language, SONGS_LANGUAGES);
                        actions.changed |=
                            combo_preset_row(ui, "Genre:", &mut header.genre, SONGS_GENRES);
                        actions.changed |= text_row(ui, "Year:", &mut header.year);
                        if text_row(ui, "Creator:", &mut header.creator) {
                            actions.changed = true;
                            actions.creator_changed = true;
                        }

                        ui.label("MP3:");
                        ui.add(
                            egui::TextEdit::singleline(&mut header.mp3)
                                .desired_width(160.0)
                                .interactive(false),
                        )
                        .on_hover_text(&header.mp3);
                        ui.end_row();

                        actions.changed |=
                            media_combo_row(ui, "Instrumental:", &mut header.instrumental, &media.audios);
                        actions.changed |=
                            media_combo_row(ui, "Vocals:", &mut header.vocals, &media.audios);
                        actions.changed |=
                            media_combo_row(ui, "Cover:", &mut header.cover, &media.images);
                        actions.changed |=
                            media_combo_row(ui, "Background:", &mut header.background, &media.images);
                        actions.changed |=
                            media_combo_row(ui, "Video:", &mut header.video, &media.videos);

                        ui.label("BPM:");
                        ui.horizontal(|ui| {
                            if ui
                                .add(
                                    egui::DragValue::new(&mut header.bpm)
                                        .range(1.0..=1500.0)
                                        .speed(0.5)
                                        .max_decimals(1),
                                )
                                .changed()
                            {
                                actions.changed = true;
                                actions.bpm_changed = true;
                            }
                            if ui
                                .small_button("÷2")
                                .on_hover_text("Halve BPM")
                                .clicked()
                            {
                                header.bpm = crate::audio::scale_bpm(header.bpm, 0.5);
                                actions.changed = true;
                                actions.bpm_changed = true;
                            }
                            if ui
                                .small_button("×2")
                                .on_hover_text("Double BPM")
                                .clicked()
                            {
                                header.bpm = crate::audio::scale_bpm(header.bpm, 2.0);
                                actions.changed = true;
                                actions.bpm_changed = true;
                            }
                        });
                        ui.end_row();
                    });

                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("Artwork:").small().weak());
                    crate::app::help_icon(
                        ui,
                        "Drag & drop or click to add/replace Cover ([CO].jpg) or Background ([BG].jpg) artwork in the song folder.",
                    );
                });
                let slot_w = ((ui.available_width() - 8.0) / 2.0).max(90.0);
                ui.horizontal(|ui| {
                    let cover_sub = (!header.cover.trim().is_empty()).then_some(header.cover.as_str());
                    let bg_sub =
                        (!header.background.trim().is_empty()).then_some(header.background.as_str());
                    let (c_rect, c_browse, _) = crate::app::artwork_slot_widget(
                        ui,
                        "header_cover_slot",
                        "Cover",
                        cover_sub,
                        cover_sub.is_some(),
                        false,
                        slot_w,
                        files_being_dragged,
                        !locked,
                    );
                    let (b_rect, b_browse, _) = crate::app::artwork_slot_widget(
                        ui,
                        "header_bg_slot",
                        "Background",
                        bg_sub,
                        bg_sub.is_some(),
                        false,
                        slot_w,
                        files_being_dragged,
                        !locked,
                    );
                    actions.cover_drop_rect = Some(c_rect);
                    actions.bg_drop_rect = Some(b_rect);
                    actions.browse_cover = c_browse;
                    actions.browse_background = b_browse;
                });
            });
        });

    actions
}

fn text_row(ui: &mut egui::Ui, label: &str, value: &mut String) -> bool {
    ui.label(label);
    let changed = ui
        .add(egui::TextEdit::singleline(value).desired_width(f32::INFINITY))
        .changed();
    ui.end_row();
    changed
}

fn combo_preset_row(ui: &mut egui::Ui, label: &str, value: &mut String, presets: &[&str]) -> bool {
    ui.label(label);
    let mut changed = false;
    let display = if value.is_empty() {
        "(none)"
    } else {
        value.as_str()
    };
    egui::ComboBox::from_id_salt(label)
        .selected_text(display)
        .width(160.0)
        .truncate()
        .show_ui(ui, |ui| {
            if !value.is_empty() && !presets.contains(&value.as_str()) {
                let custom = value.clone();
                ui.selectable_value(value, custom.clone(), &custom);
            }
            for &item in presets {
                let text = if item.is_empty() { "(none)" } else { item };
                if ui.selectable_value(value, item.to_string(), text).changed() {
                    changed = true;
                }
            }
        });
    ui.end_row();
    changed
}

fn media_combo_row(ui: &mut egui::Ui, label: &str, value: &mut String, items: &[String]) -> bool {
    ui.label(label);
    let mut changed = false;
    let display = if value.is_empty() {
        "(none)"
    } else {
        value.as_str()
    };
    let resp = egui::ComboBox::from_id_salt(label)
        .selected_text(display)
        .width(160.0)
        .truncate()
        .show_ui(ui, |ui| {
            if ui
                .selectable_value(value, String::new(), "(none)")
                .changed()
            {
                changed = true;
            }
            for item in items {
                if ui.selectable_value(value, item.clone(), item).changed() {
                    changed = true;
                }
            }
        })
        .response;
    if !value.is_empty() {
        resp.on_hover_text(value.as_str());
    }
    ui.end_row();
    changed
}
