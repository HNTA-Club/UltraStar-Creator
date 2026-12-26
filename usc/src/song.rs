use crate::lyrics::{Role, Syllable};
use crate::tapping::Note;

#[derive(Clone, Debug, Default)]
pub struct Header {
    pub title: String,
    pub artist: String,
    pub language: String,
    pub edition: String,
    pub genre: String,
    pub year: String,
    pub creator: String,
    pub mp3: String,
    pub instrumental: String,
    pub vocals: String,
    pub cover: String,
    pub background: String,
    pub video: String,
    pub bpm: f64,
    pub duet: Option<(String, String)>,
}

#[derive(Clone, Debug)]
pub struct ParsedSong {
    pub header: Header,
    pub lyrics_text: String,
    pub notes: Vec<Note>,
    pub gap_ms: f64,
}

/// Decodes raw `.txt` bytes as UTF-8 when valid, falling back to Windows-1252.
/// Strips a leading UTF-8 BOM (`\u{feff}`) if present.
pub fn decode_txt_bytes(bytes: &[u8]) -> String {
    const CP1252_HIGH: [char; 32] = [
        '€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8D}', 'Ž',
        '\u{8F}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9D}',
        'ž', 'Ÿ',
    ];
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let raw = std::str::from_utf8(bytes).map_or_else(
        |_| {
            bytes
                .iter()
                .map(|&b| match b {
                    0x80..=0x9F => CP1252_HIGH
                        .get(usize::from(b - 0x80))
                        .copied()
                        .unwrap_or(b as char),
                    other => other as char,
                })
                .collect()
        },
        str::to_owned,
    );
    raw.strip_prefix('\u{feff}')
        .map(str::to_owned)
        .unwrap_or(raw)
}

/// Returns `true` when `content` looks like an UltraStar `.txt` song file
/// rather than plain lyrics.
pub fn is_ultrastar_txt(content: &str) -> bool {
    let text = content.strip_prefix('\u{feff}').unwrap_or(content);
    let mut has_bpm = false;
    let mut header_hits = 0usize;
    let mut saw_header = false;
    let mut seen_non_empty = 0usize;

    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        seen_non_empty += 1;
        if seen_non_empty > 80 {
            break;
        }
        if !trimmed.starts_with('#') {
            if saw_header {
                break;
            }
            continue;
        }
        saw_header = true;
        let Some((key, _)) = trimmed.strip_prefix('#').and_then(|s| s.split_once(':')) else {
            continue;
        };
        let key_upper = key.trim().to_ascii_uppercase();
        if matches!(
            key_upper.as_str(),
            "BPM" | "TITLE" | "ARTIST" | "MP3" | "AUDIO" | "GAP"
        ) {
            header_hits += 1;
            if key_upper == "BPM" {
                has_bpm = true;
            }
        }
    }

    has_bpm || header_hits >= 2
}

/// Parses an UltraStar note line (`: start len pitch text`, `*`, `F`, `R`, `G`),
/// stripping at most one space after `pitch` so leading-space lyrics stay intact.
fn parse_note_line(line: &str) -> Option<(i64, i64, &str)> {
    let mut chars = line.char_indices();
    let (_, first) = chars.next()?;
    let is_note = matches!(first, ':' | '*' | 'F' | 'f' | 'R' | 'r' | 'G' | 'g');
    if !is_note {
        return None;
    }
    let bytes = line.as_bytes();
    let mut idx = first.len_utf8();
    if !matches!(bytes.get(idx), Some(b' ' | b'\t')) {
        return None;
    }

    let mut nums = [0i64; 3];
    for slot in &mut nums {
        while matches!(bytes.get(idx), Some(b' ' | b'\t')) {
            idx += 1;
        }
        let start = idx;
        if bytes.get(idx) == Some(&b'-') {
            idx += 1;
        }
        let digits_start = idx;
        while bytes.get(idx).is_some_and(u8::is_ascii_digit) {
            idx += 1;
        }
        if idx == digits_start {
            return None;
        }
        *slot = line.get(start..idx)?.parse::<i64>().ok()?;
    }

    // Strip at most ONE space separator after pitch (preserve leading space in lyric).
    if bytes.get(idx) == Some(&b' ') {
        idx += 1;
    }
    Some((nums[0], nums[1], line.get(idx..)?))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RawTrack {
    Solo,
    P1,
    P2,
}

#[derive(Clone, Debug)]
struct RawNote {
    start_beat: i64,
    len_beats: i64,
    text: String,
}

#[derive(Clone, Debug)]
struct RawLine {
    track: RawTrack,
    first_start_beat: i64,
    notes: Vec<RawNote>,
    text: String,
}

fn join_line_notes(notes: &[RawNote], split_char: char) -> String {
    let mut out = String::new();
    for (i, rn) in notes.iter().enumerate() {
        if i == 0 {
            out.push_str(rn.text.trim_start());
        } else {
            let prev_ends_delim = out.ends_with(' ') || out.ends_with('-');
            let cur_starts_delim = rn.text.starts_with(' ') || rn.text.starts_with('-');
            if !prev_ends_delim && !cur_starts_delim {
                out.push(split_char);
            }
            out.push_str(&rn.text);
        }
    }
    out.trim_end().to_owned()
}

pub fn parse(content: &str, split_char: char) -> Result<ParsedSong, String> {
    let normalized = content.replace("\r\n", "\n").replace('\r', "\n");
    let text = normalized.strip_prefix('\u{feff}').unwrap_or(&normalized);

    let mut header = Header::default();
    let mut gap_ms = 0.0_f64;
    let mut p1_name = String::new();
    let mut p2_name = String::new();
    let mut relative = false;

    let mut raw_lines: Vec<RawLine> = Vec::new();
    let mut cur_notes: Vec<RawNote> = Vec::new();
    let mut track = RawTrack::Solo;
    let mut saw_duet_tracks = false;
    let mut beat_offset: i64 = 0;

    let flush_line =
        |cur_notes: &mut Vec<RawNote>, track: RawTrack, raw_lines: &mut Vec<RawLine>| {
            if cur_notes.is_empty() {
                return;
            }
            let notes = std::mem::take(cur_notes);
            let joined = join_line_notes(&notes, split_char);
            if !joined.is_empty()
                && let Some(first_note) = notes.first()
            {
                let first_start_beat = first_note.start_beat;
                raw_lines.push(RawLine {
                    track,
                    first_start_beat,
                    notes,
                    text: joined,
                });
            }
        };

    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix('#') {
            if let Some((key, val)) = rest.split_once(':') {
                let key_upper = key.trim().to_ascii_uppercase();
                let value = val.trim();
                match key_upper.as_str() {
                    "TITLE" => header.title = value.to_owned(),
                    "ARTIST" => header.artist = value.to_owned(),
                    "LANGUAGE" => header.language = value.to_owned(),
                    "EDITION" => header.edition = value.to_owned(),
                    "GENRE" => header.genre = value.to_owned(),
                    "YEAR" => header.year = value.to_owned(),
                    "CREATOR" => header.creator = value.to_owned(),
                    "MP3" | "AUDIO" => header.mp3 = value.to_owned(),
                    "INSTRUMENTAL" => header.instrumental = value.to_owned(),
                    "VOCALS" => header.vocals = value.to_owned(),
                    "COVER" => header.cover = value.to_owned(),
                    "BACKGROUND" => header.background = value.to_owned(),
                    "VIDEO" => header.video = value.to_owned(),
                    "BPM" => {
                        if let Ok(v) = value.replace(',', ".").parse::<f64>()
                            && v.is_finite()
                            && v > 0.0
                        {
                            header.bpm = v;
                        }
                    }
                    "GAP" => {
                        if let Ok(v) = value.replace(',', ".").parse::<f64>()
                            && v.is_finite()
                        {
                            gap_ms = v;
                        }
                    }
                    "DUETSINGERP1" | "P1" => p1_name = value.to_owned(),
                    "DUETSINGERP2" | "P2" => p2_name = value.to_owned(),
                    "RELATIVE" => {
                        relative = value.eq_ignore_ascii_case("yes")
                            || value == "1"
                            || value.eq_ignore_ascii_case("true");
                    }
                    _ => {}
                }
            }
            continue;
        }

        if trimmed == "E" || trimmed == "e" {
            flush_line(&mut cur_notes, track, &mut raw_lines);
            break;
        }

        let upper = trimmed.to_ascii_uppercase();
        if upper == "P 1" || upper == "P1" {
            flush_line(&mut cur_notes, track, &mut raw_lines);
            track = RawTrack::P1;
            saw_duet_tracks = true;
            beat_offset = 0;
            continue;
        }
        if upper == "P 2" || upper == "P2" {
            flush_line(&mut cur_notes, track, &mut raw_lines);
            track = RawTrack::P2;
            saw_duet_tracks = true;
            beat_offset = 0;
            continue;
        }

        if let Some(after_dash) = trimmed.strip_prefix('-')
            && (after_dash.is_empty() || after_dash.starts_with(char::is_whitespace))
        {
            flush_line(&mut cur_notes, track, &mut raw_lines);
            if relative {
                let ints: Vec<i64> = after_dash
                    .split_whitespace()
                    .filter_map(|tok| tok.parse::<i64>().ok())
                    .collect();
                if let Some(&b2) = ints.get(1) {
                    beat_offset = beat_offset.saturating_add(b2);
                } else if let Some(&b1) = ints.first() {
                    beat_offset = beat_offset.saturating_add(b1);
                }
            }
            continue;
        }

        if let Some((start_beat, len_beats, lyric)) = parse_note_line(line)
            && !lyric.trim().is_empty()
        {
            cur_notes.push(RawNote {
                start_beat: start_beat.saturating_add(beat_offset),
                len_beats: len_beats.max(1),
                text: lyric.to_owned(),
            });
        }
    }

    flush_line(&mut cur_notes, track, &mut raw_lines);

    let is_duet = saw_duet_tracks;
    struct OrderedLine {
        role: Role,
        first_start_beat: i64,
        notes: Vec<RawNote>,
        text: String,
    }

    let mut ordered: Vec<OrderedLine> = Vec::new();
    if is_duet {
        header.duet = Some((p1_name, p2_name));
        let mut p1_lines: Vec<RawLine> = Vec::new();
        let mut p2_lines: Vec<RawLine> = Vec::new();
        for rl in raw_lines {
            match rl.track {
                RawTrack::P1 | RawTrack::Solo => p1_lines.push(rl),
                RawTrack::P2 => p2_lines.push(rl),
            }
        }
        let mut p2_matched = vec![false; p2_lines.len()];
        for l1 in p1_lines {
            let match_idx = p2_lines.iter().enumerate().find_map(|(idx, l2)| {
                (!p2_matched.get(idx).copied().unwrap_or(true)
                    && l2.first_start_beat == l1.first_start_beat
                    && l2.text == l1.text)
                    .then_some(idx)
            });
            if let Some(idx) = match_idx {
                if let Some(flag) = p2_matched.get_mut(idx) {
                    *flag = true;
                }
                ordered.push(OrderedLine {
                    role: Role::Both,
                    first_start_beat: l1.first_start_beat,
                    notes: l1.notes,
                    text: l1.text,
                });
            } else {
                ordered.push(OrderedLine {
                    role: Role::P1,
                    first_start_beat: l1.first_start_beat,
                    notes: l1.notes,
                    text: l1.text,
                });
            }
        }
        for (idx, l2) in p2_lines.into_iter().enumerate() {
            if !p2_matched.get(idx).copied().unwrap_or(true) {
                ordered.push(OrderedLine {
                    role: Role::P2,
                    first_start_beat: l2.first_start_beat,
                    notes: l2.notes,
                    text: l2.text,
                });
            }
        }
        ordered.sort_by_key(|l| {
            let role_rank = match l.role {
                Role::P1 => 0u8,
                Role::P2 => 1u8,
                Role::Both | Role::Solo => 2u8,
            };
            (l.first_start_beat, role_rank)
        });
    } else {
        ordered = raw_lines
            .into_iter()
            .map(|l| OrderedLine {
                role: Role::Solo,
                first_start_beat: l.first_start_beat,
                notes: l.notes,
                text: l.text,
            })
            .collect();
    }

    let eff_bpm = if header.bpm.is_finite() && header.bpm > 0.0 {
        header.bpm
    } else {
        300.0
    };
    let mut lyrics_lines: Vec<String> = Vec::with_capacity(ordered.len());
    let mut notes: Vec<Note> = Vec::new();
    let mut syl_idx = 0usize;

    for line in ordered {
        let line_text = if is_duet {
            let tag = match line.role {
                Role::P1 => "[P1] ",
                Role::P2 => "[P2] ",
                Role::Both | Role::Solo => "[BOTH] ",
            };
            format!("{tag}{}", line.text)
        } else {
            line.text
        };
        let line_syl_start = syl_idx;
        let line_syl_count =
            crate::lyrics::syllables(&crate::lyrics::clean(&line_text), is_duet).len();
        let line_syl_end = line_syl_start + line_syl_count;
        let line_notes_start = notes.len();
        lyrics_lines.push(line_text);

        for rn in line.notes {
            let sub = crate::lyrics::syllables(&crate::lyrics::clean(&rn.text), false).len();
            let start_ms = gap_ms + (rn.start_beat as f64) * 15000.0 / eff_bpm;
            let dur_ms = (rn.len_beats as f64) * 15000.0 / eff_bpm;
            if sub == 0 {
                if notes.len() > line_notes_start
                    && let Some(last) = notes.last_mut()
                {
                    let end_ms = start_ms + dur_ms;
                    if end_ms > last.start_ms {
                        last.dur_ms = (end_ms - last.start_ms).max(last.dur_ms);
                    }
                }
                continue;
            }
            let slice_ms = dur_ms / (sub as f64);
            for k in 0..sub {
                if syl_idx >= line_syl_end {
                    break;
                }
                notes.push(Note {
                    syllable: syl_idx,
                    start_ms: (k as f64).mul_add(slice_ms, start_ms),
                    dur_ms: slice_ms,
                });
                syl_idx += 1;
            }
        }
        syl_idx = line_syl_end;
    }

    Ok(ParsedSong {
        header,
        lyrics_text: lyrics_lines.join("\n"),
        notes,
        gap_ms,
    })
}

pub fn render(header: &Header, syllables: &[Syllable], notes: &[Note]) -> String {
    let mut lines: Vec<String> = Vec::new();

    let title = non_empty_sanitized_or(&header.title, "Unknown Title");
    let artist = non_empty_sanitized_or(&header.artist, "Unknown Artist");
    lines.push(format!("#TITLE:{title}"));
    lines.push(format!("#ARTIST:{artist}"));

    for (tag, val) in [
        ("LANGUAGE", &header.language),
        ("EDITION", &header.edition),
        ("GENRE", &header.genre),
        ("YEAR", &header.year),
        ("CREATOR", &header.creator),
        ("MP3", &header.mp3),
        ("INSTRUMENTAL", &header.instrumental),
        ("VOCALS", &header.vocals),
        ("COVER", &header.cover),
        ("BACKGROUND", &header.background),
        ("VIDEO", &header.video),
    ] {
        let cleaned = sanitize_header_value(val);
        if !cleaned.is_empty() {
            lines.push(format!("#{tag}:{cleaned}"));
        }
    }

    let eff_bpm = if header.bpm.is_finite() && header.bpm > 0.0 {
        header.bpm
    } else {
        300.0
    };
    lines.push(format!("#BPM:{eff_bpm}"));

    let min_start = notes
        .iter()
        .filter(|n| n.syllable < syllables.len() && n.start_ms.is_finite())
        .map(|n| n.start_ms)
        .fold(f64::INFINITY, f64::min);
    let gap_ms = if min_start.is_finite() {
        let rounded = (min_start / 10.0).round() * 10.0;
        let gap = if rounded <= 0.0 { 0.0 } else { rounded };
        lines.push(format!("#GAP:{gap:.0}"));
        gap
    } else {
        0.0
    };

    if let Some((p1, p2)) = &header.duet {
        let s1 = non_empty_sanitized_or(p1, "Singer 1");
        let s2 = non_empty_sanitized_or(p2, "Singer 2");
        lines.push(format!("#DUETSINGERP1:{s1}"));
        lines.push(format!("#P1:{s1}"));
        lines.push(format!("#DUETSINGERP2:{s2}"));
        lines.push(format!("#P2:{s2}"));

        lines.push("P 1".into());
        render_track(&mut lines, syllables, notes, gap_ms, eff_bpm, |role| {
            matches!(role, Role::P1 | Role::Both | Role::Solo)
        });

        lines.push("P 2".into());
        render_track(&mut lines, syllables, notes, gap_ms, eff_bpm, |role| {
            matches!(role, Role::P2 | Role::Both)
        });
    } else {
        render_track(&mut lines, syllables, notes, gap_ms, eff_bpm, |_| true);
    }

    lines.push("E".into());
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

fn sanitize_header_value(value: &str) -> String {
    value.replace(['\r', '\n'], " ").trim().to_owned()
}

fn non_empty_sanitized_or(value: &str, fallback: &str) -> String {
    let cleaned = sanitize_header_value(value);
    if cleaned.is_empty() {
        fallback.to_owned()
    } else {
        cleaned
    }
}

fn render_track(
    lines: &mut Vec<String>,
    syllables: &[Syllable],
    notes: &[Note],
    gap_ms: f64,
    bpm: f64,
    include: impl Fn(Role) -> bool,
) {
    struct RenderNote<'a> {
        syllable_idx: usize,
        start: i64,
        len: i64,
        text: &'a str,
    }

    let mut track: Vec<RenderNote<'_>> = notes
        .iter()
        .filter_map(|n| {
            let syl = syllables.get(n.syllable)?;
            if !include(syl.role) {
                return None;
            }
            let start_f = ((n.start_ms - gap_ms) * bpm) / 15000.0;
            let len_f = (n.dur_ms * bpm) / 15000.0;
            let start = if start_f.is_finite() {
                start_f.round() as i64
            } else {
                0
            };
            let len = if len_f.is_finite() {
                len_f.round() as i64
            } else {
                1
            };
            Some(RenderNote {
                syllable_idx: n.syllable,
                start: start.max(0),
                len: len.max(1),
                text: &syl.text,
            })
        })
        .collect();

    if track.is_empty() {
        return;
    }

    track.sort_by_key(|rn| rn.syllable_idx);
    let break_between = |a: usize, b: usize| {
        syllables
            .iter()
            .take(b)
            .skip(a)
            .any(|syllable| syllable.line_end)
    };

    let mut notes = track.iter_mut();
    if let Some(mut prev) = notes.next() {
        for current in notes {
            let need_break = break_between(prev.syllable_idx, current.syllable_idx);
            let min_start = prev.start.saturating_add(if need_break { 2 } else { 1 });
            if current.start < min_start {
                current.start = min_start;
            }
            let max_prev_end = current.start.saturating_sub(if need_break { 1 } else { 0 });
            if prev.start.saturating_add(prev.len) > max_prev_end {
                prev.len = max_prev_end.saturating_sub(prev.start).max(1);
            }
            prev = current;
        }
    }

    let mut notes = track.iter().peekable();
    while let Some(rn) = notes.next() {
        lines.push(format!(": {} {} 0 {}", rn.start, rn.len, rn.text));
        if let Some(next) = notes.peek()
            && break_between(rn.syllable_idx, next.syllable_idx)
        {
            let prev_end = rn.start.saturating_add(rn.len);
            let next_start = next.start;
            let mid = prev_end.saturating_add(next_start.saturating_sub(prev_end) / 2);
            let break_beat = if prev_end <= next_start {
                mid.clamp(prev_end, next_start)
            } else {
                prev_end
            };
            lines.push(format!("- {break_beat}"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Role::*;

    fn h() -> Header {
        Header {
            title: "T".into(),
            artist: "A".into(),
            mp3: "a.mp3".into(),
            bpm: 300.0,
            ..Default::default()
        }
    }

    fn s(text: &str, role: Role, line_end: bool) -> Syllable {
        Syllable {
            text: text.into(),
            role,
            line_end,
        }
    }

    fn n(syllable: usize, start_ms: f64, dur_ms: f64) -> Note {
        Note {
            syllable,
            start_ms,
            dur_ms,
        }
    }

    #[test]
    fn solo_basic() {
        let syl = [
            s("Hel", Solo, false),
            s("lo ", Solo, false),
            s("world", Solo, true),
        ];
        let notes = [
            n(0, 1000.0, 200.0),
            n(1, 1250.0, 150.0),
            n(2, 1500.0, 400.0),
        ];
        assert_eq!(
            render(&h(), &syl, &notes),
            "#TITLE:T\n#ARTIST:A\n#MP3:a.mp3\n#BPM:300\n#GAP:1000\n: 0 4 0 Hel\n: 5 3 0 lo \n: 10 8 0 world\nE\n"
        );
    }

    #[test]
    fn linebreak_midpoint() {
        let syl = [s("a", Solo, true), s("b", Solo, true)];
        let out = render(&h(), &syl, &[n(0, 2000.0, 500.0), n(1, 3000.0, 100.0)]);
        assert!(out.ends_with("#GAP:2000\n: 0 10 0 a\n- 15\n: 20 2 0 b\nE\n"));
    }

    #[test]
    fn collision_trims_previous() {
        let syl = [s("a", Solo, true), s("b", Solo, true)];
        let out = render(&h(), &syl, &[n(0, 1000.0, 480.0), n(1, 1490.0, 100.0)]);
        assert!(out.ends_with(": 0 9 0 a\n- 9\n: 10 2 0 b\nE\n"));
    }

    #[test]
    fn same_beat_forced_apart() {
        let syl = [s("a", Solo, false), s("b", Solo, false)];
        let out = render(&h(), &syl, &[n(0, 1000.0, 20.0), n(1, 1010.0, 20.0)]);
        assert!(out.ends_with(": 0 1 0 a\n: 1 1 0 b\nE\n"));
    }

    #[test]
    fn bpm_1500_zero_length_taps() {
        let mut hd = h();
        hd.bpm = 1500.0;
        let syl = [
            s("a", Solo, false),
            s("b", Solo, false),
            s("c", Solo, false),
        ];
        let out = render(&hd, &syl, &[n(0, 0.0, 0.0), n(1, 0.0, 0.0), n(2, 1.0, 0.0)]);
        assert!(out.ends_with("#BPM:1500\n#GAP:0\n: 0 1 0 a\n: 1 1 0 b\n: 2 1 0 c\nE\n"));
    }

    #[test]
    fn lyrics_order_not_time_order() {
        let syl = [s("a", Solo, false), s("b", Solo, false)];
        let out = render(&h(), &syl, &[n(1, 1000.0, 100.0), n(0, 2000.0, 100.0)]);
        assert!(out.ends_with("#GAP:1000\n: 20 1 0 a\n: 21 2 0 b\nE\n"));
    }

    #[test]
    fn duplicate_and_invalid_syllable_indices() {
        let syl = [s("a", Solo, true), s("b", Solo, false)];
        let notes = [
            n(0, 1000.0, 100.0),
            n(0, 1000.0, 100.0),
            n(2, 1000.0, 100.0),
            n(1, 1000.0, 100.0),
        ];
        let out = render(&h(), &syl, &notes);
        assert!(out.ends_with(": 0 1 0 a\n: 1 1 0 a\n- 2\n: 3 2 0 b\nE\n"));
    }

    #[test]
    fn header_defaults_and_bpm_decimal() {
        let hd = Header {
            bpm: 287.5,
            mp3: "a.mp3".into(),
            genre: "Pop".into(),
            ..Default::default()
        };
        assert_eq!(
            render(&hd, &[], &[]),
            "#TITLE:Unknown Title\n#ARTIST:Unknown Artist\n#GENRE:Pop\n#MP3:a.mp3\n#BPM:287.5\nE\n"
        );
    }

    #[test]
    fn duet_tracks() {
        let mut hd = h();
        hd.duet = Some(("Ann".into(), "Bob".into()));
        let syl = [s("x", P1, true), s("y", P2, true), s("z", Both, true)];
        let notes = [
            n(0, 1000.0, 100.0),
            n(1, 2000.0, 100.0),
            n(2, 3000.0, 100.0),
        ];
        assert_eq!(
            render(&hd, &syl, &notes),
            "#TITLE:T\n#ARTIST:A\n#MP3:a.mp3\n#BPM:300\n#GAP:1000\n\
             #DUETSINGERP1:Ann\n#P1:Ann\n#DUETSINGERP2:Bob\n#P2:Bob\n\
             P 1\n: 0 2 0 x\n- 21\n: 40 2 0 z\nP 2\n: 20 2 0 y\n- 31\n: 40 2 0 z\nE\n"
        );
    }

    #[test]
    fn duet_empty_singer_names() {
        let mut hd = h();
        hd.duet = Some((String::new(), " ".into()));
        let out = render(&hd, &[], &[]);
        assert!(out.contains(
            "#DUETSINGERP1:Singer 1\n#P1:Singer 1\n#DUETSINGERP2:Singer 2\n#P2:Singer 2\nP 1\nP 2\nE\n"
        ));
    }

    #[test]
    fn duet_shared_line_emits_linebreak() {
        let mut hd = h();
        hd.duet = Some(("Ann".into(), "Bob".into()));
        let syl = [s("Foo ", P1, false), s("Bar", P2, true), s("Baz", P1, true)];
        let notes = [
            n(0, 1000.0, 100.0),
            n(1, 1200.0, 100.0),
            n(2, 2000.0, 100.0),
        ];
        let out = render(&hd, &syl, &notes);
        assert!(
            out.contains("P 1\n: 0 2 0 Foo \n- 11\n: 20 2 0 Baz\n"),
            "got:\n{out}"
        );
    }

    #[test]
    fn parse_and_roundtrip_solo_song() {
        let raw = "\
#TITLE:Test Song\r
#ARTIST:Test Artist\r
#LANGUAGE:English\r
#BPM:300,5\r
#GAP:1000\r
: 0 4 0 Hel\r
* 4 3 2 lo \r
F 8 4 0 well-\r
: 12 6 0 known\r
- 20\r
: 24 4 0 world\r
E\r
";
        assert!(is_ultrastar_txt(raw));
        let parsed = parse(raw, '•').expect("parse solo song");
        assert_eq!(parsed.header.title, "Test Song");
        assert_eq!(parsed.header.artist, "Test Artist");
        assert_eq!(parsed.header.language, "English");
        assert_eq!(parsed.header.bpm, 300.5);
        assert_eq!(parsed.gap_ms, 1000.0);
        assert!(parsed.header.duet.is_none());
        assert_eq!(parsed.lyrics_text, "Hel•lo well-known\nworld");

        let syls = crate::lyrics::syllables(&crate::lyrics::clean(&parsed.lyrics_text), false);
        assert_eq!(syls.len(), parsed.notes.len());
        let rerendered = render(&parsed.header, &syls, &parsed.notes);
        assert!(rerendered.contains("#BPM:300.5\n#GAP:1000\n"));
        assert!(rerendered.contains(": 0 4 0 Hel\n"));
        assert!(rerendered.contains(": 4 3 0 lo \n"));
        assert!(rerendered.contains(": 8 4 0 well-\n"));
        assert!(rerendered.contains(": 12 6 0 known\n"));
        assert!(rerendered.contains(": 24 4 0 world\n"));
    }

    #[test]
    fn parse_leading_space_style_and_cp1252() {
        let mut bytes: Vec<u8> = b"\xEF\xBB\xBF#TITLE:Lead\n#ARTIST:A\n#BPM:300\n#GAP:0\n: 0 2 0 Hel\n: 2 2 0 lo\n: 4 4 0  it".to_vec();
        bytes.push(0x92);
        bytes.extend_from_slice(b"s\nE\n");
        let decoded = decode_txt_bytes(&bytes);
        assert!(!decoded.starts_with('\u{feff}'));
        assert!(decoded.contains("it’s"));

        let parsed = parse(&decoded, '•').expect("parse leading-space cp1252");
        assert_eq!(parsed.lyrics_text, "Hel•lo it’s");
        let syls = crate::lyrics::syllables(&crate::lyrics::clean(&parsed.lyrics_text), false);
        assert_eq!(syls.len(), parsed.notes.len());
        assert_eq!(parsed.notes.len(), 3);
    }

    #[test]
    fn parse_duet_song_merges_both_lines_and_roundtrips() {
        let raw = "\
#TITLE:Duet\n\
#ARTIST:Duo\n\
#MP3:d.mp3\n\
#BPM:300\n\
#GAP:1000\n\
#DUETSINGERP1:Ann\n\
#DUETSINGERP2:Bob\n\
P 1\n\
: 0 2 0 Hi\n\
- 10\n\
: 20 2 0 All\n\
P 2\n\
: 10 2 0 Hey\n\
- 15\n\
: 20 2 0 All\n\
E\n\
";
        let parsed = parse(raw, '•').expect("parse duet");
        assert_eq!(parsed.header.duet, Some(("Ann".into(), "Bob".into())));
        assert_eq!(parsed.lyrics_text, "[P1] Hi\n[P2] Hey\n[BOTH] All");

        let syls = crate::lyrics::syllables(&crate::lyrics::clean(&parsed.lyrics_text), true);
        assert_eq!(syls.len(), parsed.notes.len());
        let out = render(&parsed.header, &syls, &parsed.notes);
        assert!(out.contains("P 1\n: 0 2 0 Hi\n"));
        assert!(out.contains(": 20 2 0 All\nP 2\n: 10 2 0 Hey\n"));
        assert!(out.contains(": 20 2 0 All\nE\n"));
    }

    #[test]
    fn parse_relative_timing_file() {
        let raw = "\
#TITLE:Rel\n\
#ARTIST:A\n\
#BPM:300\n\
#GAP:0\n\
#RELATIVE:YES\n\
: 0 2 0 One\n\
- 4 10\n\
: 2 2 0 Two\n\
E\n\
";
        let parsed = parse(raw, '•').expect("parse relative");
        assert_eq!(parsed.lyrics_text, "One\nTwo");
        assert_eq!(parsed.notes.len(), 2);
        // Beat 0 at 300 BPM = 0 ms; offset 10 + beat 2 = beat 12 = 12 * 15000 / 300 = 600 ms.
        assert_eq!(parsed.notes[0].start_ms, 0.0);
        assert_eq!(parsed.notes[1].start_ms, 600.0);
    }

    #[test]
    fn is_ultrastar_txt_rejects_plain_lyrics() {
        assert!(!is_ultrastar_txt("Hello world\nThis is just lyrics\n"));
        assert!(!is_ultrastar_txt("#TITLE:Only One Header\nHello world\n"));
        assert!(is_ultrastar_txt("#TITLE:Song\n#ARTIST:Band\n"));
        assert!(is_ultrastar_txt("#BPM:240\n"));
    }

    #[test]
    fn parse_keeps_alignment_with_dash_melisma_and_all_tag() {
        let raw = "\
#TITLE:Dash\n\
#ARTIST:A\n\
#BPM:300\n\
#GAP:0\n\
: 0 4 0 oh\n\
: 4 4 0 -\n\
: 8 4 0 yeah\n\
- 14\n\
: 16 4 0 next\n\
E\n\
";
        let parsed = parse(raw, '•').expect("parse dash");
        let syls = crate::lyrics::syllables(&crate::lyrics::clean(&parsed.lyrics_text), false);
        assert_eq!(syls.len(), parsed.notes.len());
        assert_eq!(syls.len(), 3);
        assert_eq!(parsed.notes[0].start_ms, 0.0);
        assert_eq!(parsed.notes[0].dur_ms, 400.0); // extended across '-' note
        assert_eq!(parsed.notes[1].start_ms, 400.0);
        assert_eq!(parsed.notes[2].start_ms, 800.0);

        let duet_raw = "\
#TITLE:All\n\
#ARTIST:A\n\
#BPM:300\n\
#GAP:0\n\
P 1\n\
: 0 4 0 [All] hey\n\
- 6\n\
: 8 4 0 bye\n\
P 2\n\
: 0 4 0 [All] hey\n\
E\n\
";
        let duet_parsed = parse(duet_raw, '•').expect("parse duet [All]");
        let duet_syls =
            crate::lyrics::syllables(&crate::lyrics::clean(&duet_parsed.lyrics_text), true);
        let last_note = duet_parsed.notes.last().unwrap();
        assert_eq!(last_note.start_ms, 400.0);
        assert!(last_note.syllable < duet_syls.len());
    }

    #[test]
    fn parse_and_render_handle_extreme_beats_without_panic() {
        let raw = "\
#TITLE:Huge\n\
#ARTIST:A\n\
#BPM:300\n\
#GAP:0\n\
#RELATIVE:YES\n\
- 0 9223372036854775807\n\
: 10 1 0 a\n\
- 12\n\
: 9223372036854775807 1 0 b\n\
E\n\
";
        let parsed = parse(raw, '•').expect("parse huge relative");
        let syls = crate::lyrics::syllables(&crate::lyrics::clean(&parsed.lyrics_text), false);
        let out = render(&parsed.header, &syls, &parsed.notes);
        assert!(out.contains("\nE\n"));

        let bad_notes = vec![
            Note {
                syllable: 0,
                start_ms: f64::MAX / 2.0,
                dur_ms: 1e20,
            },
            Note {
                syllable: 1,
                start_ms: f64::MAX / 2.0,
                dur_ms: 10.0,
            },
        ];
        let out2 = render(&h(), &[s("a", Solo, true), s("b", Solo, true)], &bad_notes);
        assert!(out2.contains("\nE\n"));
    }

    #[test]
    fn decode_txt_bytes_maps_full_cp1252_range() {
        let bytes = [0x63, 0x9C, 0x75, 0x72, 0x20, 0x9A, 0x9E, 0x20, 0x84, 0x80];
        assert_eq!(decode_txt_bytes(&bytes), "cœur šž „€");
    }

    #[test]
    fn render_sanitizes_multiline_headers_negative_gap_and_zero_bpm() {
        let header = Header {
            title: "Line 1\r\nLine 2".into(),
            artist: "Band\nName".into(),
            bpm: 0.0,
            ..Default::default()
        };
        let syls = vec![s("Hi", Solo, true)];
        let notes = vec![
            Note {
                syllable: 0,
                start_ms: -200.0,
                dur_ms: 100.0,
            },
            Note {
                syllable: 99,
                start_ms: -9999.0,
                dur_ms: 50.0,
            },
        ];
        let out = render(&header, &syls, &notes);
        assert!(out.contains("#TITLE:Line 1  Line 2\n"));
        assert!(out.contains("#ARTIST:Band Name\n"));
        assert!(out.contains("#BPM:300\n"));
        assert!(out.contains("#GAP:0\n"));
    }
}
