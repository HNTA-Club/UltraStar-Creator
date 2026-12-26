use std::collections::BTreeMap;

use crate::lyrics::{Role, Syllable};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Note {
    pub syllable: usize,
    pub start_ms: f64,
    pub dur_ms: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    All,
    P1AndBoth,
    P2AndBoth,
    P1Only,
    P2Only,
    BothOnly,
}

impl TryFrom<&str> for Filter {
    // TODO: Return actual error
    type Error = ();

    fn try_from(filter_name: &str) -> Result<Self, Self::Error> {
        Ok(match filter_name {
            "All" => Self::All,
            "P1AndBoth" => Self::P1AndBoth,
            "P2AndBoth" => Self::P2AndBoth,
            "P1Only" => Self::P1Only,
            "P2Only" => Self::P2Only,
            "BothOnly" => Self::BothOnly,
            _other => return Err(()),
        })
    }
}

impl Filter {
    pub const fn includes(self, role: Role) -> bool {
        matches!(
            (self, role),
            (_, Role::Solo)
                | (Self::All, _)
                | (Self::P1AndBoth, Role::P1 | Role::Both)
                | (Self::P2AndBoth, Role::P2 | Role::Both)
                | (Self::P1Only, Role::P1)
                | (Self::P2Only, Role::P2)
                | (Self::BothOnly, Role::Both)
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DuetProgress {
    pub p1_tapped: usize,
    pub p1_total: usize,
    pub p2_tapped: usize,
    pub p2_total: usize,
    pub both_tapped: usize,
    pub both_total: usize,
}

impl DuetProgress {
    pub fn compute(syllables: &[Syllable], notes: &[Note]) -> Self {
        let mut tapped = vec![false; syllables.len()];
        for n in notes {
            if let Some(slot) = tapped.get_mut(n.syllable) {
                *slot = true;
            }
        }
        let mut p = Self::default();
        for (s, &is_tapped) in syllables.iter().zip(&tapped) {
            match s.role {
                Role::P1 => {
                    p.p1_total += 1;
                    if is_tapped {
                        p.p1_tapped += 1;
                    }
                }
                Role::P2 => {
                    p.p2_total += 1;
                    if is_tapped {
                        p.p2_tapped += 1;
                    }
                }
                Role::Both => {
                    p.both_total += 1;
                    if is_tapped {
                        p.both_tapped += 1;
                    }
                }
                Role::Solo => {}
            }
        }
        p
    }

    pub const fn total_tapped(self) -> usize {
        self.p1_tapped + self.p2_tapped + self.both_tapped
    }

    pub const fn total_syllables(self) -> usize {
        self.p1_total + self.p2_total + self.both_total
    }

    pub const fn p1_remaining(self) -> usize {
        self.p1_total - self.p1_tapped
    }

    pub const fn p2_remaining(self) -> usize {
        self.p2_total - self.p2_tapped
    }

    pub const fn both_remaining(self) -> usize {
        self.both_total - self.both_tapped
    }

    pub const fn has_untapped(self) -> bool {
        self.total_tapped() < self.total_syllables()
    }

    pub const fn p1_track_empty(self) -> bool {
        self.p1_total + self.both_total == 0
    }

    pub const fn p2_track_empty(self) -> bool {
        self.p2_total + self.both_total == 0
    }

    pub const fn recommended_next_filter(self) -> Option<Filter> {
        match (
            self.p1_remaining() > 0,
            self.p2_remaining() > 0,
            self.both_remaining() > 0,
        ) {
            (false, true, false) => Some(Filter::P2Only),
            (false, true, true) => Some(Filter::P2AndBoth),
            (true, false, false) => Some(Filter::P1Only),
            (true, false, true) => Some(Filter::P1AndBoth),
            (false, false, true) => Some(Filter::BothOnly),
            (true, true, true) => Some(Filter::P1AndBoth),
            (true, true, false) => Some(Filter::P1Only),
            (false, false, false) => None,
        }
    }
}

pub struct Session {
    syllables: Vec<Syllable>,
    queue: Vec<usize>,
    pos: usize,
    notes: BTreeMap<usize, Note>,
    pressed: Option<f64>,
}

impl Session {
    pub fn new(syllables: Vec<Syllable>, filter: Filter, earlier: Vec<Note>) -> Self {
        let queue = syllables
            .iter()
            .enumerate()
            .filter_map(|(i, s)| filter.includes(s.role).then_some(i))
            .collect();
        let notes = earlier.into_iter().map(|n| (n.syllable, n)).collect();
        Self {
            syllables,
            queue,
            pos: 0,
            notes,
            pressed: None,
        }
    }

    pub const fn press(&mut self, t_ms: f64) {
        if self.pressed.is_some() || self.pos >= self.queue.len() {
            return;
        }
        self.pressed = Some(t_ms);
    }

    pub fn release(&mut self, t_ms: f64) -> bool {
        let Some(start_ms) = self.pressed.take() else {
            return false;
        };
        let Some(&syllable) = self.queue.get(self.pos) else {
            return false;
        };
        self.notes.insert(
            syllable,
            Note {
                syllable,
                start_ms,
                dur_ms: (t_ms - start_ms).max(0.0),
            },
        );
        self.pos += 1;
        self.pos == self.queue.len()
    }

    pub fn undo(&mut self) -> f64 {
        self.pressed = None;
        if self.pos == 0 {
            return 0.0;
        }
        self.pos -= 1;
        let removed = self
            .queue
            .get(self.pos)
            .and_then(|syllable| self.notes.remove(syllable));
        if self.pos == 0 {
            return 0.0;
        }
        removed.map_or(0.0, |n| (n.start_ms - 1000.0).max(0.0))
    }

    pub fn undo_row(&mut self) -> f64 {
        self.pressed = None;
        if self.pos == 0 {
            return 0.0;
        }
        let start = self
            .queue
            .windows(2)
            .take(self.pos - 1)
            .enumerate()
            .rev()
            .find_map(|(idx, pair)| {
                let [previous, current] = pair else {
                    return None;
                };
                self.syllables
                    .iter()
                    .take(*current)
                    .skip(*previous)
                    .any(|syllable| syllable.line_end)
                    .then_some(idx + 1)
            })
            .unwrap_or(0);

        let earliest = self
            .queue
            .iter()
            .take(self.pos)
            .skip(start)
            .filter_map(|&syl_idx| self.notes.remove(&syl_idx))
            .map(|note| note.start_ms)
            .reduce(f64::min);
        self.pos = start;

        if self.pos == 0 {
            return 0.0;
        }
        earliest.map_or(0.0, |t| (t - 2000.0).max(0.0))
    }

    pub fn current(&self) -> Option<usize> {
        self.queue.get(self.pos).copied()
    }

    pub fn notes(&self) -> Vec<Note> {
        self.notes.values().copied().collect()
    }

    pub fn syllables(&self) -> &[Syllable] {
        &self.syllables
    }

    pub const fn cancel_press(&mut self) {
        self.pressed = None;
    }

    pub const fn progress(&self) -> (usize, usize) {
        (self.pos, self.queue.len())
    }

    pub const fn is_pressed(&self) -> bool {
        self.pressed.is_some()
    }

    pub fn duet_progress(&self) -> DuetProgress {
        DuetProgress::compute(&self.syllables, &self.notes())
    }

    pub fn queued_lines(&self) -> (Vec<Vec<usize>>, usize) {
        let mut lines: Vec<Vec<usize>> = Vec::new();
        let mut current_line: Vec<usize> = Vec::new();
        let mut active_line = 0usize;

        for (q_idx, &syl_idx) in self.queue.iter().enumerate() {
            if q_idx == self.pos {
                active_line = lines.len();
            }
            current_line.push(syl_idx);
            let line_ended = if let Some(&next_syl_idx) = self.queue.get(q_idx + 1) {
                self.syllables
                    .iter()
                    .take(next_syl_idx)
                    .skip(syl_idx)
                    .any(|syllable| syllable.line_end)
            } else {
                true
            };
            if line_ended {
                lines.push(std::mem::take(&mut current_line));
            }
        }
        if self.pos >= self.queue.len() {
            active_line = lines.len();
        }
        (lines, active_line)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solo(n_per_line: &[usize]) -> Vec<Syllable> {
        let mut out = Vec::new();
        let mut idx = 0;
        for &count in n_per_line {
            for j in 0..count {
                out.push(Syllable {
                    text: format!("s{idx}"),
                    role: Role::Solo,
                    line_end: j + 1 == count,
                });
                idx += 1;
            }
        }
        out
    }

    #[test]
    fn taps_record_notes() {
        let mut s = Session::new(solo(&[3]), Filter::All, vec![]);
        s.press(1000.0);
        assert!(!s.release(1200.0));
        s.press(1300.0);
        s.release(1400.0);
        assert_eq!(
            s.notes(),
            vec![
                Note {
                    syllable: 0,
                    start_ms: 1000.0,
                    dur_ms: 200.0
                },
                Note {
                    syllable: 1,
                    start_ms: 1300.0,
                    dur_ms: 100.0
                },
            ]
        );
        assert_eq!(s.current(), Some(2));
        s.press(1500.0);
        assert!(s.release(1600.0));
        assert_eq!(s.current(), None);
    }

    #[test]
    fn undo_seeks_one_second_before() {
        let mut s = Session::new(solo(&[3]), Filter::All, vec![]);
        s.press(1000.0);
        s.release(1200.0);
        s.press(1300.0);
        s.release(1400.0);
        assert_eq!(s.undo(), 300.0);
        assert_eq!(s.notes().len(), 1);
        assert_eq!(s.undo(), 0.0);
        assert!(s.notes().is_empty());
        assert_eq!(s.undo(), 0.0);
    }

    #[test]
    fn undo_row_back_to_line_start() {
        let mut s = Session::new(solo(&[2, 2]), Filter::All, vec![]);
        for t in [1000.0, 2000.0, 3000.0] {
            s.press(t);
            s.release(t + 100.0);
        }
        assert_eq!(s.undo_row(), 1000.0);
        assert_eq!(s.current(), Some(2));
        for t in [3000.0, 4000.0] {
            s.press(t);
            s.release(t + 100.0);
        }
        assert_eq!(s.undo_row(), 1000.0);
        assert_eq!(s.notes().len(), 2);
    }

    #[test]
    fn undo_cancels_held_press() {
        let mut s = Session::new(solo(&[3]), Filter::All, vec![]);
        s.press(1000.0);
        s.release(1100.0);
        s.press(1500.0);
        s.undo();
        assert!(!s.release(1600.0));
        assert!(s.notes().is_empty());
    }

    #[test]
    fn ignores_repeat_and_stray_events() {
        let mut s = Session::new(solo(&[1]), Filter::All, vec![]);
        assert!(!s.release(500.0));
        s.press(1000.0);
        s.press(1050.0);
        assert!(s.release(1200.0));
        s.press(1300.0);
        assert!(!s.release(1400.0));
        assert_eq!(
            s.notes(),
            vec![Note {
                syllable: 0,
                start_ms: 1000.0,
                dur_ms: 200.0
            }]
        );
        let mut empty = Session::new(vec![], Filter::All, vec![]);
        empty.press(0.0);
        assert!(!empty.release(1.0));
        assert_eq!(empty.undo_row(), 0.0);
    }

    #[test]
    fn filter_and_two_passes() {
        let syl = vec![
            Syllable {
                text: "x".into(),
                role: Role::P1,
                line_end: true,
            },
            Syllable {
                text: "y".into(),
                role: Role::P2,
                line_end: true,
            },
            Syllable {
                text: "z".into(),
                role: Role::Both,
                line_end: true,
            },
        ];
        let mut p1 = Session::new(syl.clone(), Filter::P1Only, vec![]);
        p1.press(1000.0);
        assert!(p1.release(1100.0));
        let mut p2 = Session::new(syl, Filter::P2AndBoth, p1.notes());
        assert_eq!(p2.current(), Some(1));
        p2.press(2000.0);
        p2.release(2100.0);
        p2.press(3000.0);
        p2.release(3100.0);
        assert_eq!(
            p2.notes().iter().map(|n| n.syllable).collect::<Vec<_>>(),
            [0, 1, 2]
        );
    }

    #[test]
    fn undo_row_filtered_stops_at_line_boundary() {
        let syl = vec![
            Syllable {
                text: "a".into(),
                role: Role::P1,
                line_end: false,
            },
            Syllable {
                text: "b".into(),
                role: Role::P2,
                line_end: true,
            },
            Syllable {
                text: "c".into(),
                role: Role::P1,
                line_end: true,
            },
        ];
        let mut s = Session::new(syl, Filter::P1Only, vec![]);
        s.press(1000.0);
        s.release(1100.0);
        s.press(3000.0);
        s.release(3100.0);
        assert_eq!(s.undo_row(), 1000.0);
        assert_eq!(s.current(), Some(2));
        assert_eq!(s.notes().len(), 1);
    }

    #[test]
    fn progress_and_cancel_press() {
        let mut s = Session::new(solo(&[3]), Filter::All, vec![]);
        assert_eq!(s.progress(), (0, 3));
        s.press(50.0);
        assert!(s.is_pressed());
        s.cancel_press();
        assert!(!s.is_pressed());
        assert!(!s.release(80.0));
        assert!(s.notes().is_empty());
        s.press(100.0);
        s.release(200.0);
        assert_eq!(s.progress(), (1, 3));
        s.press(300.0);
        s.release(400.0);
        s.press(500.0);
        s.release(600.0);
        assert_eq!(s.progress(), (3, 3));
    }

    #[test]
    fn queued_lines_groups_by_line_boundaries_and_tracks_active_line() {
        let syl = vec![
            Syllable {
                text: "Hel".into(),
                role: Role::P1,
                line_end: false,
            },
            Syllable {
                text: "lo".into(),
                role: Role::P1,
                line_end: false,
            },
            Syllable {
                text: "skip".into(),
                role: Role::P2,
                line_end: true,
            },
            Syllable {
                text: "world".into(),
                role: Role::P1,
                line_end: true,
            },
            Syllable {
                text: "bye".into(),
                role: Role::P1,
                line_end: true,
            },
        ];
        let mut s = Session::new(syl, Filter::P1Only, vec![]);
        let (lines, active) = s.queued_lines();
        assert_eq!(lines, vec![vec![0, 1], vec![3], vec![4]]);
        assert_eq!(active, 0);
        assert_eq!(s.current(), Some(0));
        assert!(!s.is_pressed());

        s.press(100.0);
        assert!(s.is_pressed());
        s.release(200.0);
        assert!(!s.is_pressed());
        assert_eq!(s.queued_lines().1, 0);
        assert_eq!(s.current(), Some(1));

        s.press(300.0);
        s.release(400.0);
        assert_eq!(s.queued_lines().1, 1);
        assert_eq!(s.current(), Some(3));
    }

    #[test]
    fn duet_progress_tracks_roles_and_recommends_next_filter() {
        let syls = vec![
            Syllable {
                text: "a".into(),
                role: Role::P1,
                line_end: true,
            },
            Syllable {
                text: "b".into(),
                role: Role::P2,
                line_end: true,
            },
            Syllable {
                text: "c".into(),
                role: Role::Both,
                line_end: true,
            },
        ];
        let note = |syllable| Note {
            syllable,
            start_ms: 100.0,
            dur_ms: 100.0,
        };

        // P1 tapped -> P2 + Both remaining
        let p = DuetProgress::compute(&syls, &[note(0)]);
        assert!(p.has_untapped());
        assert_eq!(p.p1_tapped, 1);
        assert_eq!(p.p2_tapped, 0);
        assert_eq!(p.both_tapped, 0);
        assert_eq!(p.recommended_next_filter(), Some(Filter::P2AndBoth));

        // P1 + Both tapped -> P2 only remaining
        let p = DuetProgress::compute(&syls, &[note(0), note(2)]);
        assert!(p.has_untapped());
        assert_eq!(p.recommended_next_filter(), Some(Filter::P2Only));

        // P2 + Both tapped -> P1 only remaining
        let p = DuetProgress::compute(&syls, &[note(1), note(2)]);
        assert!(p.has_untapped());
        assert_eq!(p.recommended_next_filter(), Some(Filter::P1Only));

        // P2 tapped -> P1 + Both remaining
        let p = DuetProgress::compute(&syls, &[note(1)]);
        assert_eq!(p.recommended_next_filter(), Some(Filter::P1AndBoth));

        // P1 + P2 tapped -> Both only remaining
        let p = DuetProgress::compute(&syls, &[note(0), note(1)]);
        assert_eq!(p.recommended_next_filter(), Some(Filter::BothOnly));

        // All tapped -> complete, no recommendation
        let p = DuetProgress::compute(&syls, &[note(0), note(1), note(2)]);
        assert!(!p.has_untapped());
        assert!(!p.p1_track_empty());
        assert!(!p.p2_track_empty());
        assert_eq!(p.recommended_next_filter(), None);

        // Missing P2 lyrics in duet mode
        let p1_only = vec![Syllable {
            text: "a".into(),
            role: Role::P1,
            line_end: true,
        }];
        let p = DuetProgress::compute(&p1_only, &[note(0)]);
        assert!(!p.has_untapped());
        assert!(!p.p1_track_empty());
        assert!(p.p2_track_empty());
    }
}
