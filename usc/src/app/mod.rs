pub mod about;
pub mod header;
pub mod lyrics;
pub mod tap;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::time::Duration;

use eframe::egui;
use eframe::egui::containers::menu::{MenuButton, MenuConfig, SubMenuButton};

use crate::app::about::AboutTopic;
use crate::audio::AudioEngine;
use crate::lyrics::{Role, clean, syllabify, syllabify_with_sep, syllables};
use crate::media::{
    FolderMedia, ImageSlot, detect_language, dictionaries_dir, find_master_audio_in_dir,
    is_near_square, read_tags, save_image_as_slot, scan_folder,
};
use crate::romaji::{
    HatsuonMode, LongVowelMode, RomajiConfig, contains_japanese, convert_text_with_romaji,
};
use crate::song::{Header, render};
use crate::stems::{
    BpmDetector, ComputeDevice, SourceMode, StemsEvent, StemsJob, VideoPreset, default_songs_dir,
    get_ffmpeg_path, get_ytdlp_path, normalize_url_input, process_media, resolve_base_name,
    resolve_song_output_dir, run_tools_setup,
};
use crate::tapping::{Filter, Note, Session};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ThemeMode {
    System,
    Light,
    Dark,
}

impl ThemeMode {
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
pub enum PlaybackState {
    NoSong,
    Initialized,
    Playing,
    Paused,
    Stopped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PreviewState {
    Unavailable,
    Stopped,
    Playing,
    Paused,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MonitorTrack {
    Mix,
    Vocals,
    Instrumental,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FinishModal {
    DuetPass { tapped: usize, total: usize },
    SongComplete,
}

struct FirstRunModal {
    open: bool,
    creator: String,
    songs_dir: String,
}

struct PendingDroppedImage {
    bytes: Vec<u8>,
    width: u32,
    height: u32,
}

struct StagedArtwork {
    bytes: Vec<u8>,
    label: String,
}

struct StemsModalState {
    open: bool,
    source_mode: SourceMode,
    file_path: String,
    url_input: String,
    existing_dir_path: String,
    output_dir_override: Option<PathBuf>,
    artist: String,
    title: String,
    preset: VideoPreset,
    device: ComputeDevice,
    split_stems: bool,
    staged_cover: Option<StagedArtwork>,
    staged_bg: Option<StagedArtwork>,
    running: bool,
    cancel_flag: Arc<AtomicBool>,
    progress: f32,
    status_line: String,
    logs: Vec<String>,
    rx: Option<Receiver<StemsEvent>>,
}

impl Default for StemsModalState {
    fn default() -> Self {
        Self {
            open: false,
            source_mode: SourceMode::File,
            file_path: String::new(),
            url_input: String::new(),
            existing_dir_path: String::new(),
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
            logs: Vec::new(),
            rx: None,
        }
    }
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
            stems_modal: StemsModalState::default(),
            about_modal: None,
            confirm_close_modal: false,
            allowed_to_close: false,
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
        write_settings_map(&map);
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
        } else {
            self.output_text = render(&h, &[], &[]);
        }
    }

    fn load_audio(&mut self, path: PathBuf) {
        self.load_audio_with_bpm(path, None);
    }

    fn load_audio_with_bpm(&mut self, path: PathBuf, precomputed_bpm: Option<f64>) {
        if !path.is_file() {
            self.status = format!("Audio file not found: {}", path.display());
            return;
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

        let creator = self.header.creator.clone();
        let mut bpm = precomputed_bpm.unwrap_or(400.0);
        let mut duration_s = 0.0;
        if let Ok(engine) = &self.audio {
            if precomputed_bpm.is_some() {
                match engine.duration_s(&path) {
                    Ok(dur) => duration_s = dur,
                    Err(err) => self.error_banner = Some(err),
                }
            } else {
                match engine.analyze(&path) {
                    Ok(info) => {
                        bpm = info.bpm;
                        duration_s = info.duration_s;
                    }
                    Err(err) => {
                        self.error_banner = Some(err);
                    }
                }
            }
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
        self.audio_path = Some(path);
        self.monitor_track = MonitorTrack::Mix;
        self.duration_s = duration_s;
        self.session = None;
        self.kept_notes.clear();
        self.state = PlaybackState::Initialized;
        self.preview_state = if self.audio.is_ok() {
            PreviewState::Stopped
        } else {
            PreviewState::Unavailable
        };
        self.finish_modal = None;
        self.status = "Audio loaded. Paste or open lyrics, then press Play (Ctrl+P).".into();
        self.refresh_output();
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
        self.header.background =
            keep_or(&self.header.background, &media.images, &media.background);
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
        let _ = engine.set_tempo(tempo);
        engine.seek_ms(pos_ms);
        if was_playing && let Err(err) = engine.resume() {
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
                let _ = engine.set_tempo((self.speed_pct - 100) as f32);
                if let Err(err) = engine.play() {
                    self.error_banner = Some(err);
                    return;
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

    fn reset_tapping(&mut self) {
        if let Ok(engine) = &mut self.audio {
            engine.stop();
        }
        self.mouse_tapping = false;
        self.session = None;
        self.kept_notes.clear();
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
            session.release(t_ms)
        } else {
            false
        };
        self.refresh_output();

        if finished {
            let (total_tapped, total_syls) = self
                .session
                .as_ref()
                .map_or((0, 0), |s| (s.notes().len(), s.syllables().len()));
            self.stop_tapping();
            if self.is_duet && total_tapped < total_syls {
                self.finish_modal = Some(FinishModal::DuetPass {
                    tapped: total_tapped,
                    total: total_syls,
                });
            } else {
                self.finish_modal = Some(FinishModal::SongComplete);
            }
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
                let _ = engine.set_tempo(0.0);
                if let Err(err) = engine.play() {
                    self.error_banner = Some(err);
                    return;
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
        let mut dlg = rfd::FileDialog::new()
            .add_filter("Audio files", &["mp3", "ogg", "m4a"]);
        if let Some(dir) = &self.default_dir {
            dlg = dlg.set_directory(dir);
        }
        if let Some(path) = dlg.pick_file() {
            self.load_audio(path);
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
                let text = String::from_utf8_lossy(&bytes).into_owned();
                self.handle_new_lyrics(text);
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
                Ok(()) => self.status = format!("Saved {}", path.display()),
                Err(err) => self.status = format!("Save failed: {err}"),
            }
        }
    }

    fn apply_role_assignment(&mut self, role: Role) {
        if !self.is_duet || matches!(self.state, PlaybackState::Playing | PlaybackState::Paused) {
            return;
        }
        let (updated, sel) = lyrics::toggle_role_on_lines(&self.lyrics_text, self.lyrics_cursor, role);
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
                if key == egui::Key::Q && modifiers.ctrl && !modifiers.alt {
                    self.request_close(ctx);
                    return;
                }
                if key == egui::Key::O && modifiers.ctrl && !modifiers.alt && !locked {
                    self.open_audio_dialog();
                    continue;
                }
                if key == egui::Key::S && modifiers.ctrl && !modifiers.alt {
                    self.save_output_dialog();
                    continue;
                }
                if key == egui::Key::F5 && !locked {
                    self.refresh_media();
                    continue;
                }
                if key == egui::Key::P && modifiers.ctrl && !modifiers.alt {
                    self.toggle_play_pause();
                    continue;
                }
                if key == egui::Key::R
                    && modifiers.ctrl
                    && !modifiers.alt
                    && matches!(
                        self.state,
                        PlaybackState::Initialized | PlaybackState::Paused | PlaybackState::Stopped
                    )
                {
                    self.reset_tapping();
                    continue;
                }
                if modifiers.alt && !modifiers.ctrl && !modifiers.shift && self.is_duet && !locked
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
                if key == egui::Key::Z && modifiers.ctrl && !modifiers.alt {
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
                && !modifiers.any()
                && matches!(key, egui::Key::Space | egui::Key::V)
                && self.state == PlaybackState::Playing
            {
                self.on_tap_release();
            }
        }
    }

    fn open_stems_modal(&mut self, initial_source: Option<PathBuf>) {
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
        self.stems_modal.logs.clear();
        self.stems_modal.rx = Some(rx);

        std::thread::spawn(move || {
            let tx_done = tx.clone();
            let res = run_tools_setup(false, cancel, Some(tx));
            let _ = tx_done.send(StemsEvent::SetupFinished(res));
        });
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
        self.stems_modal.logs.clear();
        self.stems_modal.rx = Some(rx);

        std::thread::spawn(move || {
            let tx_done = tx.clone();
            let res = process_media(&job, cancel, Some(tx), bpm_detector);
            let _ = tx_done.send(StemsEvent::Finished(res));
        });
    }

    fn cancel_stems_processing(&mut self) {
        if !self.stems_modal.running {
            return;
        }
        self.stems_modal.cancel_flag.store(true, Ordering::Relaxed);
        self.stems_modal.status_line = "Stopping…".into();
        self.stems_modal
            .logs
            .push("Cancellation requested by user; stopping workers…".into());
    }

    fn poll_stems_worker(&mut self, ctx: &egui::Context) {
        let mut finished_result = None;
        let mut setup_result = None;
        if let Some(rx) = &self.stems_modal.rx {
            while let Ok(ev) = rx.try_recv() {
                match ev {
                    StemsEvent::Log(msg) => {
                        self.stems_modal.logs.push(msg);
                    }
                    StemsEvent::Progress { fraction, status } => {
                        self.stems_modal.progress = fraction;
                        self.stems_modal.status_line = status;
                    }
                    StemsEvent::SetupFinished(res) => {
                        setup_result = Some(res);
                    }
                    StemsEvent::Finished(res) => {
                        finished_result = Some(res);
                    }
                }
            }
        }
        if self.stems_modal.running {
            ctx.request_repaint_after(Duration::from_millis(80));
        }
        if let Some(res) = setup_result {
            self.stems_modal.running = false;
            self.stems_modal.rx = None;
            match res {
                Ok(()) => {
                    self.stems_modal.progress = 1.0;
                    self.stems_modal.status_line =
                        "Tools ready! FFmpeg & yt-dlp are available.".into();
                }
                Err(err) => {
                    self.stems_modal.status_line = format!("Setup failed: {err}");
                    self.stems_modal.logs.push(format!("ERROR: {err}"));
                }
            }
        }
        if let Some(res) = finished_result {
            self.stems_modal.running = false;
            self.stems_modal.rx = None;
            match res {
                Ok(derived) => {
                    let has_stems = derived.vocals.is_some();
                    self.stems_modal.progress = 1.0;
                    self.stems_modal.status_line = if has_stems {
                        "Complete! Loaded separated stems & muted video into project.".into()
                    } else {
                        "Complete! Loaded prepared media into project.".into()
                    };
                    self.stems_modal.open = false;
                    self.load_audio_with_bpm(derived.mp3, derived.detected_bpm);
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
                    self.stems_modal.logs.push(format!("ERROR: {err}"));
                }
            }
        }
    }

    fn show_prepare_media_panel(&mut self, ui: &mut egui::Ui) {
        let mut start_clicked = false;
        let mut stop_clicked = false;
        let mut setup_clicked = false;
        let mut open_existing_master: Option<PathBuf> = None;
        let running = self.stems_modal.running;
        let ffmpeg_ok = get_ffmpeg_path().is_some();
        let ytdlp_ok = get_ytdlp_path().is_some();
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
            (!trimmed.is_empty())
                .then(|| find_master_audio_in_dir(Path::new(trimmed)))
                .flatten()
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
                                    if ui.button("Paste").clicked()
                                        && let Ok(mut cb) = arboard::Clipboard::new()
                                        && let Ok(text) = cb.get_text()
                                    {
                                        self.stems_modal.url_input = text.trim().to_owned();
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
                            if let Some(master) = &existing_master {
                                let media = scan_folder(master);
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
                                let master_name = master
                                    .file_name()
                                    .and_then(|n| n.to_str())
                                    .unwrap_or("audio");
                                let summary = if found.is_empty() {
                                    format!("Found: {master_name}")
                                } else {
                                    format!("Found: {master_name} (+ {})", found.join(", "))
                                };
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
                    let tools_ready =
                        ffmpeg_ok && (self.stems_modal.source_mode != SourceMode::Url || ytdlp_ok);
                    let can_start = !running && tools_ready && has_source && has_artist && has_title;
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

                if !is_existing_mode && !self.stems_modal.logs.is_empty() {
                    ui.add_space(6.0);
                    let used_h = (ui.cursor().top() - content_top).max(0.0);
                    let log_h = (panel_height - used_h - 24.0).max(120.0);
                    egui::Frame::new()
                        .fill(ui.visuals().extreme_bg_color)
                        .stroke(ui.visuals().widgets.noninteractive.bg_stroke)
                        .corner_radius(4.0)
                        .inner_margin(egui::Margin::same(6))
                        .show(ui, |ui| {
                            let log_text = self.stems_modal.logs.join("\n");
                            let mut readonly = log_text.as_str();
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
            self.load_audio(master_path);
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
            self.status = if saved_art.is_empty() {
                "Opened existing song folder.".into()
            } else {
                format!(
                    "Opened existing song folder (saved {}).",
                    saved_art.join(" & ")
                )
            };
        } else if stop_clicked {
            self.cancel_stems_processing();
        } else if setup_clicked {
            self.start_tools_setup();
        } else if start_clicked {
            self.start_stems_processing();
        }
    }

    fn save_dropped_image(&mut self, bytes: &[u8], slot: ImageSlot) {
        let Some(audio_path) = &self.audio_path else {
            self.status = "Load or prepare a song first before dropping a Cover/Background image.".into();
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
            self.status = "Load or prepare a song first before dropping a Cover/Background image.".into();
            return;
        }
        let Ok(img) = image::load_from_memory(&bytes) else {
            self.status = "Dropped file could not be decoded as an image.".into();
            return;
        };
        let (w, h) = (img.width(), img.height());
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
        let Ok(img) = image::load_from_memory(&bytes) else {
            self.status = "Image file could not be decoded (supported: JPG, PNG, WebP).".into();
            return;
        };
        let label = format_artwork_label(name_hint, img.width(), img.height());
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

    fn browse_artwork_for_slot(&mut self, slot: ImageSlot, stage_for_prep: bool) {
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

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        if matches!(self.state, PlaybackState::Playing | PlaybackState::Paused) {
            return;
        }
        let drop_pos = ctx.input(|i| i.pointer.hover_pos().or(i.pointer.latest_pos()));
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
                        self.load_audio(path);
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
            let slot = if let Some(s) = explicit_slot {
                s
            } else if let Ok(img) = image::load_from_memory(&bytes)
                && !is_near_square(img.width(), img.height())
            {
                ImageSlot::Background
            } else {
                ImageSlot::Cover
            };
            self.stage_artwork(bytes, name_hint, slot);
        } else if let Some(slot) = explicit_slot {
            self.save_dropped_image(&bytes, slot);
        } else {
            self.process_dropped_image(bytes);
        }
    }
}

impl eframe::App for UscApp {
    fn save(&mut self, _storage: &mut dyn eframe::Storage) {
        self.save_settings();
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save_settings();
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        match self.theme {
            ThemeMode::System => {}
            ThemeMode::Light => ctx.set_visuals(egui::Visuals::light()),
            ThemeMode::Dark => ctx.set_visuals(egui::Visuals::dark()),
        }

        self.poll_stems_worker(ctx);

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

        egui::TopBottomPanel::top("menu_bar").show(ctx, |ui| {
            egui::MenuBar::new().ui(ui, |ui| {
                ui.menu_button("File", |ui| {
                    if ui
                        .add_enabled(!locked, egui::Button::new("Open Audio... (Ctrl+O)"))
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
                            egui::Button::new("Save UltraStar File... (Ctrl+S)"),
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
                    if ui.button("Quit (Ctrl+Q)").clicked() {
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
                                let preview = convert_text_with_romaji(sample, &self.romaji_cfg);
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
                                        ui.label(egui::RichText::new(format!("→ {preview}")).strong());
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
                            if let Ok(engine) = &self.audio
                                && locked
                            {
                                let _ = engine.set_tempo((self.speed_pct - 100) as f32);
                            }
                        }
                        if ui.button("Reset Speed (100%)").clicked() {
                            self.speed_pct = 100;
                            save_prefs = true;
                            if let Ok(engine) = &self.audio
                                && locked
                            {
                                let _ = engine.set_tempo(0.0);
                            }
                        }
                        if save_prefs {
                            self.save_settings();
                        }
                    });

                about::show_menu(ui, &mut self.about_modal);
            });
        });

        if let Some(err) = self.error_banner.clone() {
            egui::TopBottomPanel::top("error_banner").show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.colored_label(egui::Color32::from_rgb(220, 38, 38), format!("Audio error: {err}"));
                    if ui.button("Dismiss").clicked() {
                        self.error_banner = None;
                    }
                });
            });
        }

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

        egui::SidePanel::left("header_panel")
            .default_width(320.0)
            .min_width(270.0)
            .max_width(480.0)
            .show(ctx, |ui| {
                if self.stems_modal.open {
                    self.show_prepare_media_panel(ui);
                } else {
                    let prev_duet = self.is_duet;
                    let prev_creator = self.header.creator.clone();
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
                    if self.is_duet != prev_duet {
                        self.invalidate_session();
                    } else if act.changed {
                        if self.header.creator != prev_creator {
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
                if act.speed_changed
                    && let Ok(engine) = &self.audio
                    && locked
                {
                    let _ = engine.set_tempo((self.speed_pct - 100) as f32);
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
                        self.session = Some(Session::new(syls, new_filter, self.kept_notes.clone()));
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
            if act.paste
                && let Ok(mut cb) = arboard::Clipboard::new()
                && let Ok(text) = cb.get_text()
            {
                self.handle_new_lyrics(text);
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

        if self.about_modal.is_some() {
            let bass_versions = self.audio.as_ref().ok().map(AudioEngine::versions);
            about::show_modal(
                ctx,
                &mut self.about_modal,
                bass_versions,
                get_ffmpeg_path().is_some(),
                get_ytdlp_path().is_some(),
            );
        }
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
            "/System/Library/Fonts/Hiragino Sans GB.ttc",
            "/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc",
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
            fonts
                .font_data
                .insert("cjk_fallback".into(), Arc::new(egui::FontData::from_owned(bytes)));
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
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("usc.ini")))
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

pub fn parse_settings_ini(content: &str) -> HashMap<String, String> {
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

pub fn serialize_settings_ini(map: &BTreeMap<&str, String>) -> String {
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

fn write_settings_map(map: &BTreeMap<&str, String>) {
    let content = serialize_settings_ini(map);
    if let Some(portable) = portable_settings_path()
        && std::fs::write(&portable, &content).is_ok()
    {
        return;
    }
    if let Some(fallback) = fallback_settings_path() {
        if let Some(parent) = fallback.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&fallback, content);
    }
}

pub fn should_show_first_run_setup(
    setup_completed: bool,
    has_saved_songs_dir: bool,
    creator: &str,
) -> bool {
    !setup_completed && (!has_saved_songs_dir || creator.trim().is_empty())
}

pub fn needs_close_confirmation(has_audio: bool, stems_running: bool, lyrics_text: &str) -> bool {
    has_audio || stems_running || !lyrics_text.trim().is_empty()
}

pub const fn is_play_enabled(state: PlaybackState) -> bool {
    matches!(
        state,
        PlaybackState::Initialized | PlaybackState::Playing | PlaybackState::Paused
    )
}

pub(crate) fn help_icon(ui: &mut egui::Ui, tip: &str) {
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

fn ctx_has_hovered_files(ctx: &egui::Context) -> bool {
    ctx.input(|i| !i.raw.hovered_files.is_empty())
}

pub fn format_artwork_label(name_hint: Option<&str>, width: u32, height: u32) -> String {
    match name_hint.map(str::trim).filter(|s| !s.is_empty()) {
        Some(name) => format!("{name} ({width}×{height})"),
        None => format!("{width}×{height}"),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn artwork_slot_widget(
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
        egui::Stroke::new(1.5_f32, ui.visuals().selection.stroke.color.gamma_multiply(0.7))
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

pub fn format_time(seconds: f64) -> String {
    if !seconds.is_finite() || seconds <= 0.0 {
        return "0:00".into();
    }
    let total = seconds.floor() as u64;
    format!("{}:{:02}", total / 60, total % 60)
}

pub fn sanitize_filename(name: &str) -> String {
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
        assert!(base.to_lowercase().contains("kai"), "expected takai in {base}");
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
        map.insert(
            "songs_dir",
            r"D:\Karaoke Songs\HNTA Club".to_owned(),
        );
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
        assert_eq!(parsed.get("romaji_split_char").map(String::as_str), Some("•"));
        assert_eq!(parsed.get("empty_key").map(String::as_str), Some(""));
        assert_eq!(parsed.get("stripped").map(String::as_str), Some("ab"));
    }
}
