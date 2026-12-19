//! "Record a chord" ([C] while tuning): the form that asks for the
//! chord's notes, and the panel shown in place of the needle while it is
//! recorded and analysed, then its report.

use crossterm::event::KeyCode;
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::Modifier,
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph, Widget, Wrap},
};

use crate::audio::Recorder;
use crate::tuning::chord::{note_name, Chord};
use crate::tuning::chord_advice::{chord_name, ChordAdvice, KeptChord};
use crate::tuning::chord_session::{ChordPhase, ChordRecording, ChordStep};
use crate::ui::screens::tuning::VerifyPanel;
use crate::ui::theme::Theme;

/// What the form asks for.
#[derive(Debug, Clone, PartialEq)]
pub enum ChordFormAction {
    None,
    Cancel,
    Record(Chord),
}

/// The form: the chord's notes, typed (`c2-e2-g2`).
pub struct ChordForm {
    text: String,
    error: Option<String>,
}

impl ChordForm {
    /// Starting with the major triad on `midi`.
    pub fn new(midi: u8) -> Self {
        let root = midi.clamp(21, 101);
        Self {
            text: chord_name(&[root, root + 4, root + 7]),
            error: None,
        }
    }

    /// The text as typed.
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn handle_key(&mut self, key: KeyCode) -> ChordFormAction {
        match key {
            KeyCode::Esc => return ChordFormAction::Cancel,
            KeyCode::Enter => match Chord::parse(&self.text) {
                Ok(c) => return ChordFormAction::Record(c),
                Err(e) => self.error = Some(e),
            },
            KeyCode::Backspace => {
                self.text.pop();
                self.error = None;
            }
            KeyCode::Char(c) if c.is_ascii_alphanumeric() || "#- ,".contains(c) => {
                if self.text.len() < 40 {
                    self.text.push(c);
                }
                self.error = None;
            }
            _ => {}
        }
        ChordFormAction::None
    }

    fn lines(&self) -> Vec<Line<'static>> {
        let mut lines = vec![
            Line::from(
                "For a chord that sounds rough although each note is on the needle: \
                 record the room, each note alone (no mutes), then the chord. The \
                 report says which note to move, if any, and by how much from the \
                 model's target: shown under the needle when that note is tuned, \
                 the needle keeping the model's target.",
            ),
            Line::from("The session's order and progress don't change.").style(Theme::muted()),
            Line::from(""),
            Line::from(vec![
                Span::styled(format!("{:<13}", "Notes"), Theme::accent()),
                Span::raw(format!("{}_", self.text)),
                Span::styled("  e.g. c2-e2-g2, f#3-a#3", Theme::muted()),
            ]),
        ];
        if let Some(e) = &self.error {
            lines.push(Line::from(Span::styled(format!("! {e}"), Theme::warning())));
        }
        lines.push(Line::from(""));
        lines.push(
            Line::from("[Enter] Record  [Backspace] Erase  [Esc] Cancel").style(Theme::muted()),
        );
        lines
    }
}

impl Widget for &ChordForm {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let width = area.width.saturating_sub(4).min(70);
        let lines = self.lines();
        let text_width = width.saturating_sub(4).max(1) as usize;
        let rows: u16 = lines
            .iter()
            .map(|l| (l.width().max(1)).div_ceil(text_width) as u16)
            .sum();
        let height = (rows + 2).min(area.height);
        let popup = Rect::new(
            area.x + (area.width - width) / 2,
            area.y + area.height.saturating_sub(height) / 2,
            width,
            height,
        );
        Clear.render(popup, buf);
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Theme::border())
            .title(" Record a chord ")
            .title_style(Theme::title());
        let inner = block.inner(popup);
        block.render(popup, buf);
        let inner = Rect {
            x: inner.x + 1,
            width: inner.width.saturating_sub(2),
            ..inner
        };
        Paragraph::new(lines)
            .wrap(Wrap { trim: true })
            .render(inner, buf);
    }
}

/// The panel while `r` records, analyses, or reports (`advice`: what the
/// chords kept say, once this one is kept).
pub fn panel(r: &ChordRecording, recorder: &Recorder, advice: Option<&ChordAdvice>) -> VerifyPanel {
    let mut lines: Vec<Line<'static>> = Vec::new();
    let title = |text: String| Line::from(Span::styled(text, Theme::title()));
    let name = r.chord.name();
    let current = r.current();
    let step_line = |lines: &mut Vec<Line<'static>>| {
        if let Some((step, i, n)) = current {
            lines.push(title(format!("Chord {} · take {} of {}", name, i, n)));
            lines.push(Line::from(step.instruction()));
        }
    };
    let help = match r.phase() {
        ChordPhase::Ready => {
            step_line(&mut lines);
            lines.push(Line::from(""));
            let what = match current.map(|c| c.0) {
                Some(ChordStep::Silence) => format!(
                    "[Space] starts {:.0} s of the room alone.",
                    current.map_or(0.0, |c| r.secs(c.0))
                ),
                _ => format!(
                    "[Space] starts a {:.0} s take: then strike once, firmly, and hold.",
                    current.map_or(0.0, |c| r.secs(c.0))
                ),
            };
            lines.push(Line::from(what));
            "[Space] Record  [B] Previous take  [Esc] Leave".to_string()
        }
        ChordPhase::Recording => {
            step_line(&mut lines);
            lines.push(Line::from(""));
            let text = match current.map(|c| c.0) {
                Some(ChordStep::Silence) => {
                    format!("Quiet...  {:.1} s", r.seconds_left(recorder))
                }
                _ => format!("Strike!  Hold...  {:.1} s", r.seconds_left(recorder)),
            };
            lines.push(Line::from(Span::styled(
                text,
                Theme::in_tune().add_modifier(Modifier::BOLD),
            )));
            "[R] Restart this take  [Esc] Leave".to_string()
        }
        ChordPhase::Problem(problems) => {
            step_line(&mut lines);
            lines.push(Line::from(""));
            for p in problems {
                lines.push(Line::from(Span::styled(
                    format!("! {}", p.describe()),
                    Theme::warning(),
                )));
            }
            "[Space] Record it again  [G] Keep it anyway  [B] Previous take  [Esc] Leave"
                .to_string()
        }
        ChordPhase::Analyzing => {
            lines.push(title(format!("Chord {}", name)));
            lines.push(Line::from(""));
            lines.push(Line::from("Analysing the takes..."));
            "[Esc] Leave".to_string()
        }
        ChordPhase::Failed(e) => {
            lines.push(title(format!("Chord {}", name)));
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                format!("! The analysis failed: {}", e),
                Theme::warning(),
            )));
            "[C] Record again  [B] Previous take  [Esc] Leave".to_string()
        }
        ChordPhase::Done(kept) => {
            report_lines(kept, advice, &mut lines);
            let mut keys = String::new();
            match advice {
                Some(ChordAdvice::Aim { midi, .. }) => {
                    keys.push_str(&format!("[F] Tune {}  ", note_name(*midi)));
                }
                Some(ChordAdvice::Undecided { deciding, .. }) if !deciding.is_empty() => {
                    keys.push_str(&format!("[D] Record {}  ", chord_name(&deciding[0])));
                }
                _ => {}
            }
            keys.push_str("[C] Record again  [B] The chord again  [Enter] Back");
            keys
        }
    };
    VerifyPanel { lines, help }
}

/// The report: each interval's beats, then what the chords kept say.
pub fn report_lines(
    kept: &KeptChord,
    advice: Option<&ChordAdvice>,
    lines: &mut Vec<Line<'static>>,
) {
    lines.push(Line::from(Span::styled(
        format!("{} · chord", kept.chord),
        Theme::title(),
    )));
    let read: Vec<String> = kept
        .midis
        .iter()
        .map(|&m| {
            kept.readings
                .iter()
                .find(|r| r.0 == m)
                .map_or(format!("{} ?", note_name(m)), |r| {
                    format!("{} {:+.1} c", note_name(m), r.1)
                })
        })
        .collect();
    lines.push(Line::from(Span::styled(
        format!("Each note alone on the needle: {}", read.join(", ")),
        Theme::muted(),
    )));
    for p in &kept.pairs {
        let what = format!(
            "  {:<15} {}-{}  partials {}/{}",
            interval(p.semitones),
            note_name(p.lo),
            note_name(p.hi),
            p.k_lo,
            p.k_hi
        );
        if !p.is_fitted() {
            lines.push(Line::from(format!(
                "{what}: {:.2} beats/s (octave: the stretch curve's)",
                p.beats
            )));
            continue;
        }
        let gap = kept.gap_as_recorded(p);
        let verdict = if p.beats > p.reference + 0.15 {
            "too fast"
        } else if p.beats + 0.15 < p.reference {
            "too slow"
        } else {
            "right"
        };
        let style = if verdict == "right" {
            Theme::in_tune()
        } else {
            Theme::warning()
        };
        let sure = if p.trust < 1.0 {
            " (from the notes alone, less sure)"
        } else {
            ""
        };
        lines.push(Line::from(vec![
            Span::raw(format!(
                "{what}: {:.2} beats/s, equal temperament {:.2}: ",
                p.beats, p.reference
            )),
            Span::styled(format!("{verdict} ({gap:+.1} c)"), style),
            Span::styled(sure.to_string(), Theme::muted()),
        ]));
    }
    lines.push(Line::from(""));
    let Some(advice) = advice else {
        return;
    };
    let with = if advice.chords().len() > 1 {
        format!(" (with {})", advice.chords().join(", "))
    } else {
        String::new()
    };
    match advice {
        ChordAdvice::Aim {
            midi,
            shift,
            before,
            after,
            ..
        } => {
            lines.push(Line::from(Span::styled(
                format!(
                    "Chord compromise{with}: {} at {:+.1} c from the model's target \
                     (the intervals {:.1} c -> {:.1} c from equal temperament).",
                    note_name(*midi),
                    shift,
                    before,
                    after
                ),
                Theme::accent(),
            )));
            let now = kept.readings.iter().find(|r| r.0 == *midi).map(|r| r.1);
            if let Some(now) = now {
                if (now - shift).abs() <= 1.0 {
                    lines.push(Line::from(format!(
                        "{} is there ({:+.1} c): nothing to do.",
                        note_name(*midi),
                        now
                    )));
                } else {
                    lines.push(Line::from(format!(
                        "{} reads {:+.1} c: move every string by {:+.1} c. \
                         The needle keeps the model's target; the aim shows under it.",
                        note_name(*midi),
                        now,
                        shift - now
                    )));
                }
            }
        }
        ChordAdvice::Nothing { best, .. } => {
            let why = match best {
                Some(b) => format!(
                    " (the best move, {} {:+.1} c, is too small or gains too little)",
                    note_name(b.midi),
                    b.cents
                ),
                None => String::new(),
            };
            lines.push(Line::from(Span::styled(
                format!("Nothing to change{with}{why}."),
                Theme::in_tune(),
            )));
        }
        ChordAdvice::Undecided {
            first,
            second,
            deciding,
            ..
        } => {
            lines.push(Line::from(Span::styled(
                format!(
                    "Two moves do as well{with}: {} {:+.1} c or {} {:+.1} c from the \
                     model's target.",
                    note_name(first.midi),
                    first.cents,
                    note_name(second.midi),
                    second.cents
                ),
                Theme::warning(),
            )));
            if !deciding.is_empty() {
                let names: Vec<String> = deciding.iter().map(|d| chord_name(d)).collect();
                lines.push(Line::from(format!(
                    "To tell, record a chord with one and not the other: {}. \
                     Or tune the one you choose: it then counts as chosen.",
                    names.join(" or ")
                )));
            }
        }
    }
}

/// `major third`, `fifth + octave`...
fn interval(semitones: u8) -> String {
    let base = match semitones % 12 {
        0 => "octave",
        1 => "minor second",
        2 => "major second",
        3 => "minor third",
        4 => "major third",
        5 => "fourth",
        6 => "tritone",
        7 => "fifth",
        8 => "minor sixth",
        9 => "major sixth",
        10 => "minor seventh",
        _ => "major seventh",
    };
    match (semitones / 12, semitones % 12) {
        (0, 0) => "unison".to_string(),
        (1, 0) | (0, _) => base.to_string(),
        (n, 0) => format!("{n} octaves"),
        (1, _) => format!("{base} + octave"),
        (n, _) => format!("{base} + {n} octaves"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tuning::chord_advice::KeptPair;

    #[test]
    fn the_form_reads_the_chord() {
        let mut f = ChordForm::new(40);
        assert_eq!(f.text(), "E2-G#2-B2");
        for _ in 0..9 {
            f.handle_key(KeyCode::Backspace);
        }
        for c in "c2-e2-h2".chars() {
            f.handle_key(KeyCode::Char(c));
        }
        assert_eq!(f.handle_key(KeyCode::Enter), ChordFormAction::None);
        assert!(f.error.is_some());
        f.handle_key(KeyCode::Backspace);
        f.handle_key(KeyCode::Backspace);
        f.handle_key(KeyCode::Char('g'));
        f.handle_key(KeyCode::Char('2'));
        assert_eq!(
            f.handle_key(KeyCode::Enter),
            ChordFormAction::Record(Chord::parse("c2-e2-g2").unwrap())
        );
        assert_eq!(f.handle_key(KeyCode::Esc), ChordFormAction::Cancel);
    }

    #[test]
    fn the_report_says_where_the_note_goes() {
        let kept = KeptChord {
            chord: "C2-E2-G2".into(),
            midis: vec![36, 40, 43],
            at: chrono::Utc::now(),
            readings: vec![(36, 0.2), (40, 1.3), (43, 1.5)],
            pairs: vec![KeptPair {
                lo: 36,
                hi: 40,
                k_lo: 5,
                k_hi: 4,
                semitones: 4,
                gap: 2.0,
                trust: 1.0,
                beats: 3.65,
                reference: 3.13,
            }],
            recordings: None,
        };
        let advice = ChordAdvice::Aim {
            midi: 40,
            shift: -2.5,
            before: 2.7,
            after: 1.3,
            chords: vec!["C2-E2-G2".into()],
        };
        let mut lines = Vec::new();
        report_lines(&kept, Some(&advice), &mut lines);
        let t: String = lines
            .iter()
            .map(|l| l.to_string())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(t.contains("major third"), "{t}");
        assert!(t.contains("too fast (+3.1 c)"), "{t}");
        assert!(t.contains("E2 at -2.5 c from the model's target"), "{t}");
        assert!(t.contains("move every string by -3.8 c"), "{t}");
    }
}
