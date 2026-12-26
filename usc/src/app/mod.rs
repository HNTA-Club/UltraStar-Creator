mod about;
mod artwork;
mod header;
mod lyrics;
mod menu;
mod modals;
mod prepare_media;
mod tap;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::thread::JoinHandle;
use std::time::Duration;

use eframe::egui;

use crate::app::about::AboutTopic;
use crate::audio::AudioEngine;
use crate::lyrics::{Role, clean, syllabify, syllabify_with_sep, syllables};
use crate::media::{
    FolderMedia, ImageSlot, detect_language, dictionaries_dir, find_ultrastar_txt_in_dir,
    read_tags, scan_folder,
};
use crate::romaji::{
    HatsuonMode, LongVowelMode, RomajiConfig, contains_japanese, convert_text_with_romaji,
};
use crate::song::{
    Header, ParsedSong, decode_txt_bytes, is_ultrastar_txt, parse as parse_ultrastar_txt, render,
};
use crate::stems::default_songs_dir;
use crate::tapping::{DuetProgress, Filter, Note, Session};
use artwork::PendingDroppedImage;
#[cfg(test)]
use artwork::format_artwork_label;
pub(crate) use artwork::{artwork_slot_widget, ctx_has_hovered_files, help_icon};
use modals::{FinishModal, FirstRunModal};
use prepare_media::StemsModalState;

pub(super) const MOD_LABEL: &str = if cfg!(target_os = "macos") {
    "Cmd"
} else {
    "Ctrl"
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ThemeMode {
    System,
    Light,
    Dark,
}

impl ThemeMode {
    const fn to_egui(self) -> egui::ThemePreference {
        match self {
            Self::System => egui::ThemePreference::System,
            Self::Light => egui::ThemePreference::Light,
            Self::Dark => egui::ThemePreference::Dark,
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    fn from_str(s: &str) -> Self {
        match s {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::System,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PlaybackState {
    NoSong,
    Initialized,
    Playing,
    Paused,
    Stopped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PreviewState {
    Unavailable,
    Stopped,
    Playing,
    Paused,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MonitorTrack {
    Mix,
    Vocals,
    Instrumental,
}

pub struct UscApp {
    audio: Result<AudioEngine, String>,
    audio_path: Option<PathBuf>,
    monitor_track: MonitorTrack,
    duration_s: f64,
    header: Header,
    is_duet: bool,
    singer_p1: String,
    singer_p2: String,
    folder_media: FolderMedia,
    lyrics_text: String,
    lyrics_cursor: (usize, usize),
    pending_cursor: Option<(usize, usize)>,
    romaji_cfg: RomajiConfig,
    songs_dir: PathBuf,
    session: Option<Session>,
    kept_notes: Vec<Note>,
    filter: Filter,
    output_text: String,
    state: PlaybackState,
    preview_state: PreviewState,
    speed_pct: i32,
    input_font_size: f32,
    output_font_size: f32,
    theme: ThemeMode,
    default_dir: Option<PathBuf>,
    mouse_tapping: bool,
    clear_focus: bool,
    status: String,
    error_banner: Option<String>,
    finish_modal: Option<FinishModal>,
    pending_image: Option<PendingDroppedImage>,
    stems_modal: StemsModalState,
    about_modal: Option<AboutTopic>,
    confirm_close_modal: bool,
    allowed_to_close: bool,
    dirty: bool,
    pending_audio_load: Option<PathBuf>,
    bpm_rx: Option<Receiver<(PathBuf, Option<f64>)>>,
    bpm_handle: Option<JoinHandle<()>>,
    pending_bpm_path: Option<PathBuf>,
    romaji_preview_cache: Option<(RomajiConfig, String)>,
    cover_drop_rect: Option<egui::Rect>,
    bg_drop_rect: Option<egui::Rect>,
    setup_completed: bool,
    first_run: FirstRunModal,
}

impl UscApp {
    pub fn new(cc: &eframe::CreationContext<'_>, initial_audio: Option<PathBuf>) -> Self {
        configure_cjk_fallback_font(&cc.egui_ctx);
        let settings = load_settings_map();
        let get = |k: &str| settings.get(k).cloned();
        let theme = get("theme").map_or(ThemeMode::System, |s| ThemeMode::from_str(&s));
        cc.egui_ctx.set_theme(theme.to_egui());
        let creator = get("creator").unwrap_or_default();
        let default_dir = get("default_dir").map(PathBuf::from);
        let input_font_size = get("input_font_size")
            .and_then(|s| s.parse().ok())
            .unwrap_or(13.0_f32)
            .clamp(8.0, 24.0);
        let output_font_size = get("output_font_size")
            .and_then(|s| s.parse().ok())
            .unwrap_or(12.0_f32)
            .clamp(8.0, 24.0);
        let speed_pct = get("speed_pct")
            .and_then(|s| s.parse::<i32>().ok())
            .unwrap_or(100)
            .clamp(50, 150);
        let saved_songs_dir = get("songs_dir").filter(|s| !s.trim().is_empty());
        let has_saved_songs_dir = saved_songs_dir.is_some();
        let songs_dir = saved_songs_dir
            .map(PathBuf::from)
            .unwrap_or_else(default_songs_dir);
        let setup_completed = get("setup_completed").is_some_and(|s| s == "true");
        let first_run = FirstRunModal {
            open: should_show_first_run_setup(setup_completed, has_saved_songs_dir, &creator),
            creator: creator.clone(),
            songs_dir: songs_dir.to_string_lossy().into_owned(),
        };
        let mut romaji_cfg = RomajiConfig::default();
        if let Some(ch) = get("romaji_split_char") {
            romaji_cfg.split_char = if ch == "+" { '+' } else { '•' };
        }
        if let Some(lv) = get("romaji_long_vowels") {
            romaji_cfg.long_vowels = match lv.as_str() {
                "double" => LongVowelMode::Double,
                "macron" => LongVowelMode::Macron,
                _ => LongVowelMode::Ascii,
            };
        }
        if let Some(ha) = get("romaji_hatsuon") {
            romaji_cfg.hatsuon = match ha.as_str() {
                "standalone" => HatsuonMode::Standalone,
                _ => HatsuonMode::Attach,
            };
        }
        if let Some(md) = get("romaji_merge_diphthongs") {
            romaji_cfg.merge_diphthongs = md != "false";
        }
        if let Some(sm) = get("romaji_strict_mora") {
            romaji_cfg.strict_mora = sm == "true";
        }

        let audio = AudioEngine::new();
        let error_banner = audio.as_ref().err().cloned();

        let mut stems_modal = StemsModalState::default();
        stems_modal.refresh_tools_status();

        let mut app = Self {
            audio,
            audio_path: None,
            monitor_track: MonitorTrack::Mix,
            duration_s: 0.0,
            header: Header {
                creator,
                bpm: 400.0,
                ..Default::default()
            },
            is_duet: false,
            singer_p1: String::new(),
            singer_p2: String::new(),
            folder_media: FolderMedia::default(),
            lyrics_text: String::new(),
            lyrics_cursor: (0, 0),
            pending_cursor: None,
            romaji_cfg,
            songs_dir,
            session: None,
            kept_notes: Vec::new(),
            filter: Filter::All,
            output_text: String::new(),
            state: PlaybackState::NoSong,
            preview_state: PreviewState::Unavailable,
            speed_pct,
            input_font_size,
            output_font_size,
            theme,
            default_dir,
            mouse_tapping: false,
            clear_focus: false,
            status: "Open or drop an audio/video file to begin.".into(),
            error_banner,
            finish_modal: None,
            pending_image: None,
            stems_modal,
            about_modal: None,
            confirm_close_modal: false,
            allowed_to_close: false,
            dirty: false,
            pending_audio_load: None,
            bpm_rx: None,
            bpm_handle: None,
            pending_bpm_path: None,
            romaji_preview_cache: None,
            cover_drop_rect: None,
            bg_drop_rect: None,
            setup_completed,
            first_run,
        };

        if let Some(path) = initial_audio {
            app.load_audio(path);
        }
        app
    }

    fn save_settings(&self) {
        let mut map = BTreeMap::new();
        map.insert("theme", self.theme.as_str().to_owned());
        map.insert("creator", self.header.creator.clone());
        if let Some(dir) = &self.default_dir {
            map.insert("default_dir", dir.to_string_lossy().into_owned());
        }
        map.insert("input_font_size", self.input_font_size.to_string());
        map.insert("output_font_size", self.output_font_size.to_string());
        map.insert("speed_pct", self.speed_pct.to_string());
        map.insert("songs_dir", self.songs_dir.to_string_lossy().into_owned());
        map.insert("romaji_split_char", self.romaji_cfg.split_char.to_string());
        map.insert(
            "romaji_long_vowels",
            match self.romaji_cfg.long_vowels {
                LongVowelMode::Ascii => "ascii",
                LongVowelMode::Double => "double",
                LongVowelMode::Macron => "macron",
            }
            .to_owned(),
        );
        map.insert(
            "romaji_hatsuon",
            match self.romaji_cfg.hatsuon {
                HatsuonMode::Attach => "attach",
                HatsuonMode::Standalone => "standalone",
            }
            .to_owned(),
        );
        map.insert(
            "romaji_merge_diphthongs",
            if self.romaji_cfg.merge_diphthongs {
                "true"
            } else {
                "false"
            }
            .to_owned(),
        );
        map.insert(
            "romaji_strict_mora",
            if self.romaji_cfg.strict_mora {
                "true"
            } else {
                "false"
            }
            .to_owned(),
        );
        map.insert(
            "setup_completed",
            if self.setup_completed {
                "true"
            } else {
                "false"
            }
            .to_owned(),
        );
        if let Err(err) = write_settings_map(&map) {
            eprintln!("Failed to save settings: {err}");
        }
    }

    fn apply_tempo(&mut self, offset: f32) {
        if let Ok(engine) = &self.audio
            && let Err(err) = engine.set_tempo(offset)
        {
            self.error_banner = Some(err);
        }
    }

    fn request_load_audio(&mut self, path: PathBuf) {
        if self.dirty && (!self.kept_notes.is_empty() || self.session.is_some()) {
            self.pending_audio_load = Some(path);
        } else {
            self.load_audio(path);
        }
    }

    fn poll_bpm_worker(&mut self, ctx: &egui::Context) {
        let mut received = None;
        let mut disconnected = false;
        if let Some(rx) = &self.bpm_rx {
            match rx.try_recv() {
                Ok(msg) => received = Some(msg),
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(100));
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    disconnected = true;
                }
            }
        }
        if disconnected && received.is_none() {
            self.bpm_rx = None;
            if let Some(handle) = self.bpm_handle.take() {
                let _ = handle.join();
            }
        }
        if let Some((path, detected)) = received {
            self.bpm_rx = None;
            if let Some(handle) = self.bpm_handle.take() {
                let _ = handle.join();
            }
            if self.pending_bpm_path.as_ref() == Some(&path)
                && self.audio_path.as_ref() == Some(&path)
                && self.session.is_none()
                && self.kept_notes.is_empty()
            {
                self.pending_bpm_path = None;
                if let Some(bpm) = detected {
                    self.header.bpm = bpm;
                    self.refresh_output();
                }
            }
        }
    }

    fn should_confirm_close(&self) -> bool {
        needs_close_confirmation(
            self.audio_path.is_some(),
            self.stems_modal.running,
            &self.lyrics_text,
        )
    }

    fn request_close(&mut self, ctx: &egui::Context) {
        if self.allowed_to_close || !self.should_confirm_close() {
            self.allowed_to_close = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else {
            self.confirm_close_modal = true;
        }
    }

    fn effective_header(&self) -> Header {
        let mut h = self.header.clone();
        h.duet = self
            .is_duet
            .then(|| (self.singer_p1.clone(), self.singer_p2.clone()));
        h
    }

    fn refresh_output(&mut self) {
        if self.audio_path.is_none() {
            self.output_text.clear();
            return;
        }
        let h = self.effective_header();
        if let Some(session) = &self.session {
            self.output_text = render(&h, session.syllables(), &session.notes());
        } else if !self.kept_notes.is_empty() {
            let syls = syllables(&clean(&self.lyrics_text), self.is_duet);
            self.output_text = render(&h, &syls, &self.kept_notes);
        } else {
            self.output_text = render(&h, &[], &[]);
        }
    }

    fn apply_parsed_song(&mut self, parsed: ParsedSong, song_dir: Option<&Path>) {
        let non_empty = |new_val: String, cur: &mut String| {
            if !new_val.trim().is_empty() {
                *cur = new_val;
            }
        };
        non_empty(parsed.header.title, &mut self.header.title);
        non_empty(parsed.header.artist, &mut self.header.artist);
        non_empty(parsed.header.language, &mut self.header.language);
        non_empty(parsed.header.edition, &mut self.header.edition);
        non_empty(parsed.header.genre, &mut self.header.genre);
        non_empty(parsed.header.year, &mut self.header.year);
        non_empty(parsed.header.creator, &mut self.header.creator);
        if parsed.header.bpm > 0.0 {
            self.header.bpm = parsed.header.bpm;
        }

        let apply_media = |new_val: String, cur: &mut String| {
            if !new_val.trim().is_empty() && song_dir.is_none_or(|dir| dir.join(&new_val).is_file())
            {
                *cur = new_val;
            }
        };
        apply_media(parsed.header.cover, &mut self.header.cover);
        apply_media(parsed.header.background, &mut self.header.background);
        apply_media(parsed.header.video, &mut self.header.video);
        apply_media(parsed.header.vocals, &mut self.header.vocals);
        apply_media(parsed.header.instrumental, &mut self.header.instrumental);

        if let Some((p1, p2)) = parsed.header.duet {
            self.is_duet = true;
            self.singer_p1 = if p1.trim().is_empty() {
                "Singer 1".into()
            } else {
                p1
            };
            self.singer_p2 = if p2.trim().is_empty() {
                "Singer 2".into()
            } else {
                p2
            };
            self.filter = Filter::All;
        } else {
            self.is_duet = false;
            self.filter = Filter::All;
        }

        self.lyrics_text = parsed.lyrics_text;
        if self.header.language.trim().is_empty()
            && !self.lyrics_text.trim().is_empty()
            && let Some(lang) = detect_language(&self.lyrics_text)
        {
            self.header.language = lang.to_string();
        }
        self.kept_notes = parsed.notes;
        self.session = None;
        if self.audio_path.is_some() {
            self.state = PlaybackState::Initialized;
        }
    }

    pub(super) fn load_audio(&mut self, path: PathBuf) -> bool {
        self.load_audio_with_bpm(path, None, true)
    }

    pub(super) fn load_audio_with_bpm(
        &mut self,
        path: PathBuf,
        precomputed_bpm: Option<f64>,
        load_existing_txt: bool,
    ) -> bool {
        if !path.is_file() {
            self.status = format!("Audio file not found: {}", path.display());
            return false;
        }
        if let Ok(engine) = &mut self.audio {
            engine.stop();
        }
        if let Some(parent) = path.parent() {
            self.default_dir = Some(parent.to_path_buf());
        }

        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();

        let tags = read_tags(&path);
        let media = scan_folder(&path);

        let parsed_txt: Option<(String, ParsedSong)> = if load_existing_txt
            && let Some(txt_path) = path
                .parent()
                .and_then(|d| find_ultrastar_txt_in_dir(d, Some(&path)))
            && let Ok(bytes) = std::fs::read(&txt_path)
            && let Ok(parsed) =
                parse_ultrastar_txt(&decode_txt_bytes(&bytes), self.romaji_cfg.split_char)
        {
            let name = txt_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("song.txt")
                .to_owned();
            Some((name, parsed))
        } else {
            None
        };

        let effective_bpm = precomputed_bpm.or_else(|| {
            parsed_txt
                .as_ref()
                .and_then(|(_, p)| (p.header.bpm > 0.0).then_some(p.header.bpm))
        });

        let creator = self.header.creator.clone();
        let mut bpm = effective_bpm.unwrap_or(400.0);
        let mut duration_s = 0.0;
        self.pending_bpm_path = None;
        if let Ok(engine) = &self.audio {
            match engine.duration_s(&path) {
                Ok(dur) => duration_s = dur,
                Err(err) => self.error_banner = Some(err),
            }
            if effective_bpm.is_none() {
                let libs = engine.libs();
                let path_bg = path.clone();
                let (tx, rx) = std::sync::mpsc::channel();
                self.pending_bpm_path = Some(path.clone());
                self.bpm_rx = Some(rx);
                if let Some(old) = self.bpm_handle.take() {
                    std::thread::spawn(move || {
                        let _ = old.join();
                    });
                }
                self.bpm_handle = Some(std::thread::spawn(move || {
                    let detected = libs.detect_bpm(&path_bg);
                    let _ = tx.send((path_bg, detected));
                }));
            }
        } else if let Some(b) = effective_bpm {
            bpm = b;
        }

        let preserved_language = if !self.lyrics_text.trim().is_empty() {
            self.header.language.clone()
        } else {
            String::new()
        };
        self.header = Header {
            title: tags.title,
            artist: tags.artist,
            language: preserved_language,
            genre: tags.genre,
            year: tags.year,
            creator,
            mp3: file_name,
            instrumental: media.instrumental.clone().unwrap_or_default(),
            vocals: media.vocals.clone().unwrap_or_default(),
            cover: media.cover.clone().unwrap_or_default(),
            background: media.background.clone().unwrap_or_default(),
            video: media.video.clone().unwrap_or_default(),
            bpm,
            ..Default::default()
        };
        self.folder_media = media;
        self.audio_path = Some(path.clone());
        self.monitor_track = MonitorTrack::Mix;
        self.duration_s = duration_s;
        self.session = None;
        self.kept_notes.clear();
        self.dirty = false;
        self.state = PlaybackState::Initialized;
        self.preview_state = if self.audio.is_ok() {
            PreviewState::Stopped
        } else {
            PreviewState::Unavailable
        };
        self.finish_modal = None;

        if let Some((txt_name, parsed)) = parsed_txt {
            let note_count = parsed.notes.len();
            self.apply_parsed_song(parsed, path.parent());
            self.refresh_output();
            self.status = if note_count > 0 {
                format!(
                    "Loaded {txt_name} ({note_count} notes). Edit or press Play ({MOD_LABEL}+P) to re-tap."
                )
            } else {
                format!(
                    "Loaded {txt_name} (headers only). Paste lyrics, then press Play ({MOD_LABEL}+P)."
                )
            };
            true
        } else {
            self.status =
                format!("Audio loaded. Paste or open lyrics, then press Play ({MOD_LABEL}+P).");
            self.refresh_output();
            false
        }
    }

    fn refresh_media(&mut self) {
        let Some(path) = &self.audio_path else {
            return;
        };
        let media = scan_folder(path);
        let keep_or = |current: &str, list: &[String], fallback: &Option<String>| -> String {
            if !current.is_empty() && list.iter().any(|item| item == current) {
                current.to_string()
            } else {
                fallback.clone().unwrap_or_default()
            }
        };
        self.header.cover = keep_or(&self.header.cover, &media.images, &media.cover);
        self.header.background = keep_or(&self.header.background, &media.images, &media.background);
        self.header.video = keep_or(&self.header.video, &media.videos, &media.video);
        self.header.instrumental = keep_or(
            &self.header.instrumental,
            &media.audios,
            &media.instrumental,
        );
        self.header.vocals = keep_or(&self.header.vocals, &media.audios, &media.vocals);
        self.folder_media = media;
        self.refresh_output();
        self.status = "Media folder refreshed.".into();
    }

    fn invalidate_session(&mut self) {
        self.session = None;
        self.kept_notes.clear();
        if self.state == PlaybackState::Stopped {
            self.state = PlaybackState::Initialized;
        }
        self.refresh_output();
    }

    fn handle_new_lyrics(&mut self, raw: String) {
        self.lyrics_text = raw.replace("\r\n", "\n").replace('\r', "\n");
        if self.header.language.trim().is_empty()
            && let Some(lang) = detect_language(&self.lyrics_text)
        {
            self.header.language = lang.to_string();
        }
        self.invalidate_session();
        self.status = "Lyrics loaded. Check language and click Split Syllables when ready.".into();
    }

    fn active_audio_file(&self) -> Option<PathBuf> {
        let base_path = self.audio_path.as_ref()?;
        let dir = base_path.parent()?;
        match self.monitor_track {
            MonitorTrack::Mix => Some(base_path.clone()),
            MonitorTrack::Vocals => {
                let v = self.header.vocals.trim();
                if !v.is_empty() {
                    let p = dir.join(v);
                    if p.is_file() {
                        return Some(p);
                    }
                }
                Some(base_path.clone())
            }
            MonitorTrack::Instrumental => {
                let i = self.header.instrumental.trim();
                if !i.is_empty() {
                    let p = dir.join(i);
                    if p.is_file() {
                        return Some(p);
                    }
                }
                Some(base_path.clone())
            }
        }
    }

    fn switch_monitor_track(&mut self, new_track: MonitorTrack) {
        if self.monitor_track == new_track {
            return;
        }
        self.monitor_track = new_track;
        let Some(target_path) = self.active_audio_file() else {
            return;
        };

        let is_tapping = matches!(self.state, PlaybackState::Playing | PlaybackState::Paused);
        let is_preview = matches!(
            self.preview_state,
            PreviewState::Playing | PreviewState::Paused
        );
        if !is_tapping && !is_preview {
            return;
        }

        let Ok(engine) = &mut self.audio else {
            return;
        };
        let pos_ms = engine.position_ms();
        let was_playing = engine.is_playing();
        if let Err(err) = engine.open(&target_path) {
            self.error_banner = Some(err);
            return;
        }
        let tempo = if is_tapping {
            (self.speed_pct - 100) as f32
        } else {
            0.0
        };
        let tempo_err = engine.set_tempo(tempo).err();
        engine.seek_ms(pos_ms);
        if was_playing && let Err(err) = engine.resume() {
            self.error_banner = Some(err);
        } else if let Some(err) = tempo_err {
            self.error_banner = Some(err);
        }
        if is_tapping {
            self.clear_focus = true;
        }
    }

    fn split_japanese_or_romaji(&mut self) {
        if self.header.language.trim().is_empty() {
            self.header.language = "Japanese".into();
        }

        let mut used_en_dict = false;
        let mut text = self.lyrics_text.clone();
        if let Some(dir) = dictionaries_dir()
            && let Ok(dict) = std::fs::read_to_string(dir.join("English.txt"))
        {
            text = syllabify_with_sep(&text, &dict, self.romaji_cfg.split_char);
            used_en_dict = true;
        }

        self.lyrics_text = convert_text_with_romaji(&text, &self.romaji_cfg);
        self.invalidate_session();
        self.status = if used_en_dict {
            "Split Japanese / Romaji morae (+ English.txt).".into()
        } else {
            "Split Japanese / Romaji morae.".into()
        };
    }

    fn syllabify_current(&mut self) {
        if contains_japanese(&self.lyrics_text)
            || self.header.language.trim().eq_ignore_ascii_case("Japanese")
        {
            self.split_japanese_or_romaji();
            return;
        }

        if self.header.language.trim().is_empty() {
            if let Some(lang) = detect_language(&self.lyrics_text) {
                self.header.language = lang.to_string();
            } else {
                self.status = "Select a song Language first to syllabify.".into();
                return;
            }
        }

        let dict_lang = self.header.language.trim().to_owned();
        if let Some(dir) = dictionaries_dir() {
            let dict_path = dir.join(format!("{dict_lang}.txt"));
            if let Ok(dict) = std::fs::read_to_string(&dict_path) {
                self.lyrics_text = syllabify(&self.lyrics_text, &dict);
                self.invalidate_session();
                self.status = format!("Syllabified using {dict_lang}.txt.");
                return;
            }
        }

        self.status = format!("No syllabification dictionary for '{dict_lang}'.");
    }

    fn toggle_play_pause(&mut self) {
        let Some(audio_path) = self.active_audio_file() else {
            return;
        };
        match self.state {
            PlaybackState::Initialized => {
                let cleaned = clean(&self.lyrics_text);
                if cleaned.is_empty() {
                    self.status = "Enter song lyrics before tapping.".into();
                    return;
                }
                self.lyrics_text = cleaned.clone();
                let syls = syllables(&cleaned, self.is_duet);
                if syls.is_empty() {
                    self.status = "No syllables found in lyrics.".into();
                    return;
                }
                let session = Session::new(syls, self.filter, self.kept_notes.clone());
                if session.current().is_none() {
                    self.status = "No syllables match the selected singer filter.".into();
                    return;
                }

                let Ok(engine) = &mut self.audio else {
                    return;
                };
                if let Err(err) = engine.open(&audio_path) {
                    self.error_banner = Some(err);
                    return;
                }
                let tempo_err = engine.set_tempo((self.speed_pct - 100) as f32).err();
                if let Err(err) = engine.play() {
                    self.error_banner = Some(err);
                    return;
                }
                if let Some(err) = tempo_err {
                    self.error_banner = Some(err);
                }

                self.session = Some(session);
                self.preview_state = PreviewState::Stopped;
                self.state = PlaybackState::Playing;
                self.clear_focus = true;
                self.finish_modal = None;
                self.refresh_output();
                self.status = "Tapping: hold Space or V for each syllable.".into();
            }
            PlaybackState::Playing => {
                if let Ok(engine) = &self.audio {
                    engine.pause();
                }
                if let Some(session) = &mut self.session {
                    session.cancel_press();
                }
                self.mouse_tapping = false;
                self.state = PlaybackState::Paused;
                self.status = "Paused.".into();
            }
            PlaybackState::Paused => {
                if let Ok(engine) = &self.audio
                    && let Err(err) = engine.resume()
                {
                    self.error_banner = Some(err);
                    return;
                }
                self.state = PlaybackState::Playing;
                self.clear_focus = true;
                self.status = "Tapping resumed.".into();
            }
            PlaybackState::NoSong | PlaybackState::Stopped => {}
        }
    }

    fn stop_tapping(&mut self) {
        if !matches!(self.state, PlaybackState::Playing | PlaybackState::Paused) {
            return;
        }
        if let Ok(engine) = &mut self.audio {
            engine.stop();
        }
        self.mouse_tapping = false;
        if let Some(session) = &self.session {
            self.kept_notes = session.notes();
        }
        self.state = PlaybackState::Stopped;
        self.refresh_output();
        self.status = "Stopped.".into();
    }

    pub(super) fn prepare_filter_pass(&mut self, next_filter: Filter) {
        self.filter = next_filter;
        self.finish_modal = None;
        if self.audio_path.is_some() {
            self.state = PlaybackState::Initialized;
        }
        let syls = syllables(&clean(&self.lyrics_text), self.is_duet);
        if !syls.is_empty() {
            self.session = Some(Session::new(syls, next_filter, self.kept_notes.clone()));
        } else {
            self.session = None;
        }
        self.refresh_output();
        self.status = format!(
            "Ready to tap {}. Press Play ({MOD_LABEL}+P) when ready.",
            tap::filter_label(next_filter)
        );
    }

    pub(super) fn reset_filter_pass(&mut self, filter: Filter) {
        if let Ok(engine) = &mut self.audio {
            engine.stop();
        }
        self.mouse_tapping = false;
        self.finish_modal = None;
        let syls = syllables(&clean(&self.lyrics_text), self.is_duet);
        self.kept_notes.retain(|n| {
            syls.get(n.syllable)
                .is_some_and(|s| !filter.includes(s.role))
        });
        self.dirty = !self.kept_notes.is_empty();
        self.filter = filter;
        if !syls.is_empty() {
            self.session = Some(Session::new(syls, filter, self.kept_notes.clone()));
        } else {
            self.session = None;
        }
        if self.audio_path.is_some() {
            self.state = PlaybackState::Initialized;
            self.preview_state = if self.audio.is_ok() {
                PreviewState::Stopped
            } else {
                PreviewState::Unavailable
            };
        } else {
            self.state = PlaybackState::NoSong;
        }
        self.refresh_output();
        self.status = format!(
            "Cleared {} pass. Press Play ({MOD_LABEL}+P) to re-tap.",
            tap::filter_label(filter)
        );
    }

    fn reset_tapping(&mut self) {
        if let Ok(engine) = &mut self.audio {
            engine.stop();
        }
        self.mouse_tapping = false;
        self.session = None;
        self.kept_notes.clear();
        self.dirty = false;
        self.finish_modal = None;
        if self.audio_path.is_some() {
            self.state = PlaybackState::Initialized;
            self.preview_state = if self.audio.is_ok() {
                PreviewState::Stopped
            } else {
                PreviewState::Unavailable
            };
        } else {
            self.state = PlaybackState::NoSong;
        }
        self.refresh_output();
        self.status = "Reset tapping progress.".into();
    }

    fn on_tap_press(&mut self) {
        if self.state != PlaybackState::Playing {
            return;
        }
        let Ok(engine) = &self.audio else {
            return;
        };
        let t_ms = engine.position_ms();
        if let Some(session) = &mut self.session {
            session.press(t_ms);
        }
    }

    fn on_tap_release(&mut self) {
        if self.state != PlaybackState::Playing {
            return;
        }
        let Ok(engine) = &self.audio else {
            return;
        };
        let t_ms = engine.position_ms();
        let finished = if let Some(session) = &mut self.session {
            let done = session.release(t_ms);
            self.dirty = true;
            done
        } else {
            false
        };
        self.refresh_output();

        if finished {
            let progress = self
                .session
                .as_ref()
                .map_or_else(DuetProgress::default, Session::duet_progress);
            self.stop_tapping();
            self.finish_modal = Some(choose_finish_modal(self.is_duet, progress, self.filter));
        }
    }

    fn on_undo(&mut self) {
        if !matches!(self.state, PlaybackState::Playing | PlaybackState::Paused) {
            return;
        }
        let Some(session) = &mut self.session else {
            return;
        };
        let seek_ms = session.undo();
        self.dirty = true;
        if let Ok(engine) = &self.audio {
            engine.seek_ms(seek_ms);
        }
        self.refresh_output();
    }

    fn on_undo_row(&mut self, pause_after: bool) {
        if !matches!(self.state, PlaybackState::Playing | PlaybackState::Paused) {
            return;
        }
        let Some(session) = &mut self.session else {
            return;
        };
        let seek_ms = session.undo_row();
        self.dirty = true;
        if let Ok(engine) = &self.audio {
            engine.seek_ms(seek_ms);
            if pause_after && self.state == PlaybackState::Playing {
                engine.pause();
                self.state = PlaybackState::Paused;
            }
        }
        self.refresh_output();
    }

    fn toggle_preview(&mut self) {
        if matches!(self.state, PlaybackState::Playing | PlaybackState::Paused) {
            return;
        }
        let Some(audio_path) = self.active_audio_file() else {
            return;
        };
        let Ok(engine) = &mut self.audio else {
            return;
        };
        match self.preview_state {
            PreviewState::Stopped => {
                if let Err(err) = engine.open(&audio_path) {
                    self.error_banner = Some(err);
                    return;
                }
                let tempo_err = engine.set_tempo(0.0).err();
                if let Err(err) = engine.play() {
                    self.error_banner = Some(err);
                    return;
                }
                if let Some(err) = tempo_err {
                    self.error_banner = Some(err);
                }
                self.preview_state = PreviewState::Playing;
            }
            PreviewState::Playing => {
                engine.pause();
                self.preview_state = PreviewState::Paused;
            }
            PreviewState::Paused => {
                if let Err(err) = engine.resume() {
                    self.error_banner = Some(err);
                    return;
                }
                self.preview_state = PreviewState::Playing;
            }
            PreviewState::Unavailable => {}
        }
    }

    fn open_audio_dialog(&mut self) {
        let mut dlg = rfd::FileDialog::new().add_filter("Audio files", &["mp3", "ogg", "m4a"]);
        if let Some(dir) = &self.default_dir {
            dlg = dlg.set_directory(dir);
        }
        if let Some(path) = dlg.pick_file() {
            self.request_load_audio(path);
        }
    }

    fn open_lyrics_dialog(&mut self) {
        let mut dlg = rfd::FileDialog::new().add_filter("Text files", &["txt"]);
        if let Some(dir) = &self.default_dir {
            dlg = dlg.set_directory(dir);
        }
        if let Some(path) = dlg.pick_file() {
            self.load_lyrics_file(&path);
        }
    }

    fn load_lyrics_file(&mut self, path: &Path) {
        match std::fs::read(path) {
            Ok(bytes) => {
                let text = decode_txt_bytes(&bytes);
                if is_ultrastar_txt(&text)
                    && let Ok(parsed) = parse_ultrastar_txt(&text, self.romaji_cfg.split_char)
                {
                    let note_count = parsed.notes.len();
                    let txt_name = path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("song.txt");
                    let song_dir = self
                        .audio_path
                        .as_deref()
                        .and_then(Path::parent)
                        .map(Path::to_path_buf);
                    self.apply_parsed_song(parsed, song_dir.as_deref());
                    self.refresh_output();
                    self.status =
                        format!("Imported UltraStar file {txt_name} ({note_count} notes).");
                } else {
                    self.handle_new_lyrics(text);
                }
            }
            Err(err) => {
                self.status = format!("Failed to read {}: {err}", path.display());
            }
        }
    }

    fn save_output_dialog(&mut self) {
        if self.audio_path.is_none() {
            return;
        }
        if self.state == PlaybackState::Playing {
            self.toggle_play_pause();
        }
        self.refresh_output();
        let artist = if self.header.artist.trim().is_empty() {
            "Unknown Artist"
        } else {
            self.header.artist.trim()
        };
        let title = if self.header.title.trim().is_empty() {
            "Unknown Title"
        } else {
            self.header.title.trim()
        };
        let suggested = sanitize_filename(&format!("{artist} - {title}.txt"));
        let mut dlg = rfd::FileDialog::new()
            .add_filter("UltraStar text", &["txt"])
            .set_file_name(&suggested);
        if let Some(dir) = self.audio_path.as_ref().and_then(|p| p.parent()) {
            dlg = dlg.set_directory(dir);
        }
        if let Some(path) = dlg.save_file() {
            match std::fs::write(&path, self.output_text.as_bytes()) {
                Ok(()) => {
                    self.dirty = false;
                    self.status = format!("Saved {}", path.display());
                }
                Err(err) => self.status = format!("Save failed: {err}"),
            }
        }
    }

    fn apply_role_assignment(&mut self, role: Role) {
        if !self.is_duet || matches!(self.state, PlaybackState::Playing | PlaybackState::Paused) {
            return;
        }
        let (updated, sel) =
            lyrics::toggle_role_on_lines(&self.lyrics_text, self.lyrics_cursor, role);
        self.lyrics_text = updated;
        self.lyrics_cursor = sel;
        self.pending_cursor = Some(sel);
        self.invalidate_session();
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        let locked = matches!(self.state, PlaybackState::Playing | PlaybackState::Paused);
        let text_focused = ctx.wants_keyboard_input();

        let events = ctx.input(|i| i.events.clone());
        for ev in events {
            let egui::Event::Key {
                key,
                pressed,
                repeat,
                modifiers,
                ..
            } = ev
            else {
                continue;
            };

            if pressed && !repeat {
                if key == egui::Key::Q && modifiers.command && !modifiers.alt {
                    self.request_close(ctx);
                    return;
                }
                if key == egui::Key::O && modifiers.command && !modifiers.alt && !locked {
                    self.open_audio_dialog();
                    continue;
                }
                if key == egui::Key::S && modifiers.command && !modifiers.alt {
                    self.save_output_dialog();
                    continue;
                }
                if key == egui::Key::F5 && !locked {
                    self.refresh_media();
                    continue;
                }
                if key == egui::Key::P && modifiers.command && !modifiers.alt {
                    self.toggle_play_pause();
                    continue;
                }
                if key == egui::Key::R
                    && modifiers.command
                    && !modifiers.alt
                    && matches!(
                        self.state,
                        PlaybackState::Initialized | PlaybackState::Paused | PlaybackState::Stopped
                    )
                {
                    self.reset_tapping();
                    continue;
                }
                if modifiers.alt
                    && !modifiers.command
                    && !modifiers.shift
                    && self.is_duet
                    && !locked
                {
                    match key {
                        egui::Key::Num1 => self.apply_role_assignment(Role::P1),
                        egui::Key::Num2 => self.apply_role_assignment(Role::P2),
                        egui::Key::Num3 => self.apply_role_assignment(Role::Both),
                        _ => {}
                    }
                    continue;
                }
            }

            if text_focused {
                continue;
            }

            if pressed && !repeat {
                if key == egui::Key::Z && modifiers.command && !modifiers.alt {
                    self.on_undo_row(true);
                    continue;
                }
                if modifiers.any() {
                    continue;
                }
                match key {
                    egui::Key::Z => self.on_undo_row(false),
                    egui::Key::X => self.on_undo(),
                    egui::Key::S => self.stop_tapping(),
                    egui::Key::Space | egui::Key::V => {
                        if self.state == PlaybackState::Playing {
                            self.on_tap_press();
                        } else if matches!(
                            self.state,
                            PlaybackState::Initialized | PlaybackState::Paused
                        ) {
                            self.toggle_play_pause();
                        }
                    }
                    _ => {}
                }
            } else if !pressed
                && !repeat
                && matches!(key, egui::Key::Space | egui::Key::V)
                && self.state == PlaybackState::Playing
            {
                self.on_tap_release();
            }
        }
    }
}

impl eframe::App for UscApp {
    fn save(&mut self, _storage: &mut dyn eframe::Storage) {
        self.save_settings();
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.stems_modal.join_worker();
        self.bpm_rx = None;
        if let Some(handle) = self.bpm_handle.take() {
            let _ = handle.join();
        }
        self.save_settings();
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll_stems_worker(ctx);
        self.poll_bpm_worker(ctx);

        if ctx.input(|i| i.viewport().close_requested()) && !self.allowed_to_close {
            if self.should_confirm_close() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.confirm_close_modal = true;
            } else {
                self.allowed_to_close = true;
            }
        }

        // Poll stream playback state
        let mut pos_s = 0.0;
        if let Ok(engine) = &self.audio {
            if self.state == PlaybackState::Playing {
                if engine.is_playing() {
                    pos_s = engine.position_ms() / 1000.0;
                    ctx.request_repaint_after(Duration::from_millis(30));
                } else {
                    self.stop_tapping();
                }
            } else if self.state == PlaybackState::Paused {
                pos_s = engine.position_ms() / 1000.0;
            } else if self.preview_state == PreviewState::Playing {
                if engine.is_playing() {
                    pos_s = engine.position_ms() / 1000.0;
                    ctx.request_repaint_after(Duration::from_millis(30));
                } else {
                    self.preview_state = PreviewState::Stopped;
                }
            } else if self.preview_state == PreviewState::Paused {
                pos_s = engine.position_ms() / 1000.0;
            }
        }

        if self.clear_focus {
            self.clear_focus = false;
            if let Some(focused) = ctx.memory(|m| m.focused()) {
                ctx.memory_mut(|m| m.surrender_focus(focused));
            }
        }

        self.cover_drop_rect = None;
        self.bg_drop_rect = None;
        self.handle_shortcuts(ctx);

        let locked = matches!(self.state, PlaybackState::Playing | PlaybackState::Paused);

        self.show_menu_bar(ctx, locked);
        self.show_error_banner(ctx);
        self.show_status_bar(ctx);

        egui::SidePanel::left("header_panel")
            .default_width(320.0)
            .min_width(270.0)
            .max_width(480.0)
            .show(ctx, |ui| {
                if self.stems_modal.open {
                    self.show_prepare_media_panel(ui);
                } else {
                    let prev_duet = self.is_duet;
                    let stems_progress = self
                        .stems_modal
                        .running
                        .then_some(self.stems_modal.progress);
                    let files_being_dragged = ctx_has_hovered_files(ctx);
                    let act = header::show(
                        ui,
                        &mut self.header,
                        &mut self.is_duet,
                        &mut self.singer_p1,
                        &mut self.singer_p2,
                        &self.folder_media,
                        self.audio_path.is_some(),
                        locked,
                        stems_progress,
                        files_being_dragged,
                    );
                    self.cover_drop_rect = act.cover_drop_rect;
                    self.bg_drop_rect = act.bg_drop_rect;
                    if act.prepare_stems {
                        self.open_stems_modal(None);
                    }
                    if act.refresh_media {
                        self.refresh_media();
                    }
                    if act.browse_cover {
                        self.browse_artwork_for_slot(ImageSlot::Cover, false);
                    }
                    if act.browse_background {
                        self.browse_artwork_for_slot(ImageSlot::Background, false);
                    }
                    if act.bpm_changed {
                        self.pending_bpm_path = None;
                    }
                    if self.is_duet != prev_duet {
                        self.invalidate_session();
                    } else if act.changed {
                        if act.creator_changed {
                            self.save_settings();
                        }
                        self.refresh_output();
                    }
                }
            });

        self.handle_dropped_files(ctx);

        egui::SidePanel::right("tap_panel")
            .default_width(360.0)
            .min_width(300.0)
            .show(ctx, |ui| {
                let tap_pos_s = if locked { pos_s } else { 0.0 };
                let has_vocals = !self.header.vocals.trim().is_empty();
                let has_instrumental = !self.header.instrumental.trim().is_empty();
                let act = tap::show(
                    ui,
                    self.state,
                    self.audio.is_ok(),
                    self.audio_path.is_some(),
                    has_vocals,
                    has_instrumental,
                    self.monitor_track,
                    self.is_duet,
                    tap_pos_s,
                    self.duration_s,
                    &mut self.speed_pct,
                    self.filter,
                    self.session.as_ref(),
                    &mut self.mouse_tapping,
                    &self.output_text,
                    &mut self.output_font_size,
                );
                if act.toggle_play {
                    self.toggle_play_pause();
                }
                if act.stop {
                    self.stop_tapping();
                }
                if act.reset {
                    self.reset_tapping();
                }
                if let Some(s) = act.seek_s
                    && let Ok(engine) = &self.audio
                {
                    engine.seek_ms(s * 1000.0);
                }
                if act.speed_changed && locked {
                    self.apply_tempo((self.speed_pct - 100) as f32);
                }
                if let Some(new_mon) = act.monitor_changed {
                    self.switch_monitor_track(new_mon);
                }
                if let Some(new_filter) = act.filter_changed {
                    self.filter = new_filter;
                    if self.state == PlaybackState::Stopped {
                        self.state = PlaybackState::Initialized;
                    }
                    let syls = syllables(&clean(&self.lyrics_text), self.is_duet);
                    if !syls.is_empty() {
                        self.session =
                            Some(Session::new(syls, new_filter, self.kept_notes.clone()));
                    }
                    self.refresh_output();
                }
                if act.tap_press {
                    self.on_tap_press();
                }
                if act.tap_release {
                    self.on_tap_release();
                }
                if act.undo {
                    self.on_undo();
                }
                if act.undo_row {
                    self.on_undo_row(false);
                }
                if act.save {
                    self.save_output_dialog();
                }
            });

        egui::CentralPanel::default().show(ctx, |ui| {
            let prev_pos_s = if !locked { pos_s } else { 0.0 };
            let act = lyrics::show(
                ui,
                &mut self.lyrics_text,
                &mut self.input_font_size,
                &mut self.lyrics_cursor,
                &mut self.pending_cursor,
                self.is_duet,
                locked,
                self.audio_path.is_some(),
                self.audio.is_ok(),
                self.preview_state,
                prev_pos_s,
                self.duration_s,
                self.session.as_ref(),
                &mut self.header.language,
            );
            if act.paste {
                match arboard::Clipboard::new().and_then(|mut cb| cb.get_text()) {
                    Ok(text) => self.handle_new_lyrics(text),
                    Err(err) => self.status = format!("Clipboard unavailable: {err}"),
                }
            }
            if act.syllabify {
                self.syllabify_current();
            }
            if act.language_changed {
                self.refresh_output();
            }
            if act.preview_toggle {
                self.toggle_preview();
            }
            if let Some(s) = act.preview_seek_s
                && let Ok(engine) = &self.audio
            {
                engine.seek_ms(s * 1000.0);
            }
            if let Some(role) = act.assign_role {
                self.apply_role_assignment(role);
            } else if act.text_changed {
                if self.header.language.trim().is_empty()
                    && !self.lyrics_text.trim().is_empty()
                    && let Some(lang) = detect_language(&self.lyrics_text)
                {
                    self.header.language = lang.to_string();
                }
                self.invalidate_session();
            }
        });

        self.show_modals(ctx);
    }
}

fn configure_cjk_fallback_font(ctx: &egui::Context) {
    let mut candidates: Vec<PathBuf> = Vec::new();
    #[cfg(target_os = "windows")]
    {
        let fonts_dir = std::env::var_os("WINDIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
            .join("Fonts");
        for name in [
            "meiryo.ttc",
            "YuGothM.ttc",
            "YuGothR.ttc",
            "msgothic.ttc",
            "msyh.ttc",
        ] {
            candidates.push(fonts_dir.join(name));
        }
    }
    #[cfg(target_os = "macos")]
    {
        for p in [
            "/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc",
            "/System/Library/Fonts/Hiragino Sans GB.ttc",
            "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
        ] {
            candidates.push(PathBuf::from(p));
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        for p in [
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/truetype/noto/NotoSansJP-Regular.ttf",
            "/usr/share/fonts/opentype/ipafont-gothic/ipag.ttf",
            "/usr/share/fonts/truetype/fonts-japanese-gothic.ttf",
            "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
        ] {
            candidates.push(PathBuf::from(p));
        }
    }

    for path in candidates {
        if let Ok(bytes) = std::fs::read(&path) {
            let mut fonts = egui::FontDefinitions::default();
            fonts.font_data.insert(
                "cjk_fallback".into(),
                Arc::new(egui::FontData::from_owned(bytes)),
            );
            for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                fonts
                    .families
                    .entry(family)
                    .or_default()
                    .push("cjk_fallback".into());
            }
            ctx.set_fonts(fonts);
            break;
        }
    }
}

fn portable_settings_path() -> Option<PathBuf> {
    std::env::current_exe().ok().and_then(|exe| {
        let dir = exe.parent()?;
        if cfg!(target_os = "macos") && dir.ends_with(Path::new("Contents/MacOS")) {
            return None;
        }
        Some(dir.join("usc.ini"))
    })
}

fn fallback_settings_path() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("APPDATA")
            .map(|p| PathBuf::from(p).join("UltraStar Creator").join("usc.ini"))
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME").map(|p| {
            PathBuf::from(p)
                .join("Library")
                .join("Application Support")
                .join("UltraStar Creator")
                .join("usc.ini")
        })
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".config")))
            .map(|dir| dir.join("ultrastar-creator").join("usc.ini"))
    }
}

pub(super) fn parse_settings_ini(content: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with(';') {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim();
            if !key.is_empty() {
                map.insert(key.to_owned(), v.trim_end_matches(['\r', '\n']).to_owned());
            }
        }
    }
    map
}

pub(super) fn serialize_settings_ini(map: &BTreeMap<&str, String>) -> String {
    let mut out = String::new();
    for (k, v) in map {
        let clean_v = v.replace(['\r', '\n'], "");
        out.push_str(k);
        out.push('=');
        out.push_str(&clean_v);
        out.push('\n');
    }
    out
}

fn load_settings_map() -> HashMap<String, String> {
    for candidate in [portable_settings_path(), fallback_settings_path()]
        .into_iter()
        .flatten()
    {
        if candidate.is_file()
            && let Ok(content) = std::fs::read_to_string(&candidate)
        {
            return parse_settings_ini(&content);
        }
    }
    HashMap::new()
}

fn write_settings_map(map: &BTreeMap<&str, String>) -> Result<(), String> {
    let content = serialize_settings_ini(map);
    let mut last_err = None;
    if let Some(portable) = portable_settings_path() {
        match std::fs::write(&portable, &content) {
            Ok(()) => return Ok(()),
            Err(err) => last_err = Some(format!("{}: {err}", portable.display())),
        }
    }
    if let Some(fallback) = fallback_settings_path() {
        if let Some(parent) = fallback.parent()
            && let Err(err) = std::fs::create_dir_all(parent)
        {
            return Err(format!("{}: {err}", parent.display()));
        }
        return std::fs::write(&fallback, content)
            .map_err(|err| format!("{}: {err}", fallback.display()));
    }
    Err(last_err.unwrap_or_else(|| "no writable settings path available".into()))
}

pub(super) fn should_show_first_run_setup(
    setup_completed: bool,
    has_saved_songs_dir: bool,
    creator: &str,
) -> bool {
    !setup_completed && (!has_saved_songs_dir || creator.trim().is_empty())
}

pub(super) fn needs_close_confirmation(
    has_audio: bool,
    stems_running: bool,
    lyrics_text: &str,
) -> bool {
    has_audio || stems_running || !lyrics_text.trim().is_empty()
}

pub(super) const fn is_play_enabled(state: PlaybackState) -> bool {
    matches!(
        state,
        PlaybackState::Initialized | PlaybackState::Playing | PlaybackState::Paused
    )
}

pub(super) fn format_time(seconds: f64) -> String {
    if !seconds.is_finite() || seconds <= 0.0 {
        return "0:00".into();
    }
    let total = seconds.floor() as u64;
    format!("{}:{:02}", total / 60, total % 60)
}

fn choose_finish_modal(
    is_duet: bool,
    progress: DuetProgress,
    finished_filter: Filter,
) -> FinishModal {
    if !is_duet {
        FinishModal::SongComplete {
            duet: None,
            finished_filter,
        }
    } else if progress.has_untapped() {
        FinishModal::DuetPass {
            progress,
            finished_filter,
        }
    } else if progress.p1_track_empty() || progress.p2_track_empty() {
        FinishModal::DuetMissingTrack {
            progress,
            finished_filter,
        }
    } else {
        FinishModal::SongComplete {
            duet: Some(progress),
            finished_filter,
        }
    }
}

pub(super) fn sanitize_filename(name: &str) -> String {
    name.chars()
        .map(|c| match c {
            '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            _ => c,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_time_formats_and_clamps() {
        assert_eq!(format_time(0.0), "0:00");
        assert_eq!(format_time(5.9), "0:05");
        assert_eq!(format_time(125.9), "2:05");
        assert_eq!(format_time(-3.0), "0:00");
        assert_eq!(format_time(f64::NAN), "0:00");
    }

    #[test]
    fn sanitize_filename_replaces_illegal_chars() {
        assert_eq!(
            sanitize_filename("A/B: C*D? \"E\"<F>|G\\H.txt"),
            "A_B_ C_D_ _E__F__G_H.txt"
        );
    }

    #[test]
    fn play_disabled_when_stopped() {
        assert!(!is_play_enabled(PlaybackState::NoSong));
        assert!(!is_play_enabled(PlaybackState::Stopped));
        assert!(is_play_enabled(PlaybackState::Initialized));
        assert!(is_play_enabled(PlaybackState::Playing));
        assert!(is_play_enabled(PlaybackState::Paused));
    }

    #[test]
    fn romaji_preview_reflects_all_five_options() {
        let sample = "たかい とうきょう ラーメン";
        let base_cfg = RomajiConfig::default();
        let base = convert_text_with_romaji(sample, &base_cfg);

        let plus = convert_text_with_romaji(
            sample,
            &RomajiConfig {
                split_char: '+',
                ..base_cfg.clone()
            },
        );
        let double = convert_text_with_romaji(
            sample,
            &RomajiConfig {
                long_vowels: LongVowelMode::Double,
                ..base_cfg.clone()
            },
        );
        let macron = convert_text_with_romaji(
            sample,
            &RomajiConfig {
                long_vowels: LongVowelMode::Macron,
                ..base_cfg.clone()
            },
        );
        let standalone_n = convert_text_with_romaji(
            sample,
            &RomajiConfig {
                hatsuon: HatsuonMode::Standalone,
                ..base_cfg.clone()
            },
        );
        let no_merge = convert_text_with_romaji(
            sample,
            &RomajiConfig {
                merge_diphthongs: false,
                ..base_cfg.clone()
            },
        );
        let strict = convert_text_with_romaji(
            sample,
            &RomajiConfig {
                strict_mora: true,
                ..base_cfg
            },
        );

        assert_ne!(plus, base, "split_char must change preview");
        assert_ne!(double, base, "long_vowels Double must change preview");
        assert_ne!(macron, base, "long_vowels Macron must change preview");
        assert_ne!(standalone_n, base, "hatsuon Standalone must change preview");
        assert_ne!(no_merge, base, "merge_diphthongs must change preview");
        assert_ne!(strict, base, "strict_mora must change preview");
        assert!(
            base.to_lowercase().contains("kai"),
            "expected takai in {base}"
        );
    }

    #[test]
    fn needs_close_confirmation_checks_audio_running_and_lyrics() {
        assert!(!needs_close_confirmation(false, false, ""));
        assert!(!needs_close_confirmation(false, false, "   \n\t "));
        assert!(needs_close_confirmation(true, false, ""));
        assert!(needs_close_confirmation(false, true, ""));
        assert!(needs_close_confirmation(false, false, "hello"));
    }

    #[test]
    fn format_artwork_label_formats_with_and_without_name() {
        assert_eq!(
            format_artwork_label(Some("cover.png"), 640, 640),
            "cover.png (640×640)"
        );
        assert_eq!(format_artwork_label(Some("  "), 1280, 720), "1280×720");
        assert_eq!(format_artwork_label(None, 800, 600), "800×600");
    }

    #[test]
    fn should_show_first_run_setup_logic() {
        assert!(should_show_first_run_setup(false, false, ""));
        assert!(should_show_first_run_setup(false, true, ""));
        assert!(should_show_first_run_setup(false, true, "   "));
        assert!(should_show_first_run_setup(false, false, "alice"));
        assert!(!should_show_first_run_setup(false, true, "alice"));
        assert!(!should_show_first_run_setup(true, false, ""));
    }

    #[test]
    fn settings_ini_roundtrips_paths_unicode_and_empty_values() {
        let mut map = BTreeMap::new();
        map.insert("creator", "takai".to_owned());
        map.insert("songs_dir", r"D:\Karaoke Songs\HNTA Club".to_owned());
        map.insert("romaji_split_char", "•".to_owned());
        map.insert("empty_key", String::new());
        map.insert("stripped", "a\r\nb".to_owned());

        let text = serialize_settings_ini(&map);
        let parsed = parse_settings_ini(&text);

        assert_eq!(parsed.get("creator").map(String::as_str), Some("takai"));
        assert_eq!(
            parsed.get("songs_dir").map(String::as_str),
            Some(r"D:\Karaoke Songs\HNTA Club")
        );
        assert_eq!(
            parsed.get("romaji_split_char").map(String::as_str),
            Some("•")
        );
        assert_eq!(parsed.get("empty_key").map(String::as_str), Some(""));
        assert_eq!(parsed.get("stripped").map(String::as_str), Some("ab"));
    }

    #[test]
    fn choose_finish_modal_handles_unmapped_and_missing_duet_tracks() {
        let partial = DuetProgress {
            p1_tapped: 4,
            p1_total: 4,
            p2_tapped: 0,
            p2_total: 3,
            both_tapped: 0,
            both_total: 2,
        };
        assert_eq!(
            choose_finish_modal(true, partial, Filter::P1Only),
            FinishModal::DuetPass {
                progress: partial,
                finished_filter: Filter::P1Only,
            }
        );

        let missing_p2 = DuetProgress {
            p1_tapped: 4,
            p1_total: 4,
            p2_tapped: 0,
            p2_total: 0,
            both_tapped: 0,
            both_total: 0,
        };
        assert_eq!(
            choose_finish_modal(true, missing_p2, Filter::P1Only),
            FinishModal::DuetMissingTrack {
                progress: missing_p2,
                finished_filter: Filter::P1Only,
            }
        );

        let complete_duet = DuetProgress {
            p1_tapped: 4,
            p1_total: 4,
            p2_tapped: 3,
            p2_total: 3,
            both_tapped: 2,
            both_total: 2,
        };
        assert_eq!(
            choose_finish_modal(true, complete_duet, Filter::P2AndBoth),
            FinishModal::SongComplete {
                duet: Some(complete_duet),
                finished_filter: Filter::P2AndBoth,
            }
        );

        assert_eq!(
            choose_finish_modal(false, DuetProgress::default(), Filter::All),
            FinishModal::SongComplete {
                duet: None,
                finished_filter: Filter::All,
            }
        );
    }
}
