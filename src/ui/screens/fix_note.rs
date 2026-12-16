//! "Fix a note", from a tuning session (F): retune one note knocked out of
//! tune by mistake (the wrong pin turned), any of the 88 (picked from a
//! list, Left/Right round the keyboard), all its strings,
//! without touching the session's order or progress.

use crossterm::event::KeyCode;
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph, Widget, Wrap},
};

use crate::tuning::pitch_advice::note_name;
use crate::ui::theme::Theme;

/// What the form asks for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FixNoteAction {
    /// Still filling it in.
    None,
    /// Esc: back to the session, nothing changed.
    Cancel,
    /// Fix `midi`; `ignore_cap`: straight to its final target even in a
    /// pitch-raise session.
    Fix { midi: u8, ignore_cap: bool },
    /// "Verify note" (V): verify `midi`, then touch it up if needed.
    Verify { midi: u8 },
}

/// The form.
pub struct FixNoteForm {
    /// The chosen note (MIDI, A0 = 21 ... C8 = 108).
    midi: u8,
    /// The session's pitch-raise cap, if it is a pitch-raise session: only
    /// then is the raise-limit field shown.
    cap: Option<f32>,
    ignore_cap: bool,
    /// 0: note, 1: raise limit.
    field: usize,
    /// The session note to come back to (1-based, as on screen).
    back_to: usize,
    /// Opened by "Verify note" (V) rather than "Fix a note" (F).
    verify: bool,
}

impl FixNoteForm {
    /// For a session at note `back_to` (1-based), with its pitch-raise
    /// `cap` if any.
    pub fn new(back_to: usize, cap: Option<f32>) -> Self {
        Self {
            midi: 21,
            cap,
            ignore_cap: false,
            field: 0,
            back_to,
            verify: false,
        }
    }

    /// "Verify note" (V): the same list, starting at `midi` (the note just
    /// tuned), and no raise limit (the target is the session's).
    pub fn verify(back_to: usize, midi: u8) -> Self {
        Self {
            midi: midi.clamp(21, 108),
            cap: None,
            ignore_cap: false,
            field: 0,
            back_to,
            verify: true,
        }
    }

    /// Whether it was opened by "Verify note".
    pub fn is_verify(&self) -> bool {
        self.verify
    }

    pub fn handle_key(&mut self, key: KeyCode) -> FixNoteAction {
        match key {
            KeyCode::Esc => return FixNoteAction::Cancel,
            KeyCode::Enter if self.verify => return FixNoteAction::Verify { midi: self.midi },
            KeyCode::Enter => {
                return FixNoteAction::Fix {
                    midi: self.midi,
                    ignore_cap: self.cap.is_some() && self.ignore_cap,
                };
            }
            KeyCode::Up | KeyCode::Down | KeyCode::Tab | KeyCode::BackTab if self.cap.is_some() => {
                self.field = 1 - self.field;
            }
            // The 88 notes as a ring: left of A0 is C8, right of C8 is A0.
            KeyCode::Left if self.field == 0 => self.step(-1),
            KeyCode::Right if self.field == 0 => self.step(1),
            // An octave at a time.
            KeyCode::PageDown if self.field == 0 => self.step(-12),
            KeyCode::PageUp if self.field == 0 => self.step(12),
            KeyCode::Left | KeyCode::Right | KeyCode::Char(' ') if self.field == 1 => {
                self.ignore_cap = !self.ignore_cap;
            }
            _ => {}
        }
        FixNoteAction::None
    }

    /// Move the chosen note by `by` semitones, round the 88 keys.
    fn step(&mut self, by: i32) {
        self.midi = (21 + (self.midi as i32 - 21 + by).rem_euclid(88)) as u8;
    }

    /// The chosen note (MIDI).
    pub fn midi(&self) -> u8 {
        self.midi
    }

    fn lines(&self) -> Vec<Line<'static>> {
        let mut lines = if self.verify {
            vec![
                Line::from(
                    "Record each string alone and the unison, and read how far each \
                     is from this session's target. Any note, tuned in this session \
                     or not. The report says which string to touch up, if any: that \
                     string alone is then tuned, and verified again.",
                ),
                Line::from(format!(
                    "The session's order and progress don't change: Enter on the \
                     report, or Esc, comes back to note {}.",
                    self.back_to
                ))
                .style(Theme::muted()),
                Line::from(""),
            ]
        } else {
            vec![
                Line::from(
                    "For a note knocked out of tune by mistake (the wrong pin turned): \
                     retune all its strings to this session's target. Any note, \
                     in this session's list or not.",
                ),
                Line::from(format!(
                    "The session's order and progress don't change: Space on the last \
                     string, or Esc, comes back to note {}.",
                    self.back_to
                ))
                .style(Theme::muted()),
                Line::from(""),
            ]
        };
        let label = |i: usize, text: &str| {
            let style = if self.field == i {
                Theme::accent()
            } else {
                Theme::muted()
            };
            Span::styled(format!("{:<13}", text), style)
        };
        lines.push(Line::from(vec![
            label(0, "Note"),
            Span::raw(format!("< {:<3} >", note_name(self.midi))),
            Span::styled(
                "  Left/Right: one key, PgUp/PgDn: an octave",
                Theme::muted(),
            ),
        ]));
        if let Some(cap) = self.cap {
            let value = if self.ignore_cap {
                "ignore: straight to the final target".to_string()
            } else {
                format!("keep: at most +{:.0} c above the profile", cap)
            };
            lines.push(Line::from(vec![label(1, "Raise limit"), Span::raw(value)]));
        }
        lines.push(Line::from(""));
        let keys = if self.verify {
            "[Enter] Verify  [Left/Right] Note  [Esc] Cancel"
        } else if self.cap.is_some() {
            "[Enter] Fix  [Up/Down] Field  [Left/Right] Change  [Esc] Cancel"
        } else {
            "[Enter] Fix  [Left/Right] Note  [Esc] Cancel"
        };
        lines.push(Line::from(keys).style(Theme::muted()));
        lines
    }
}

impl Widget for &FixNoteForm {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let width = area.width.saturating_sub(4).min(70);
        let lines = self.lines();
        // Wrapped height, estimated conservatively.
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
            .title(if self.verify {
                " Verify a note "
            } else {
                " Fix a note "
            })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_note_list_starts_at_a0_and_wraps_round_the_keyboard() {
        let mut form = FixNoteForm::new(1, None);
        assert_eq!(form.midi(), 21, "A0");
        form.handle_key(KeyCode::Left);
        assert_eq!(form.midi(), 108, "left of A0 is C8");
        form.handle_key(KeyCode::Right);
        assert_eq!(form.midi(), 21, "right of C8 is A0");
        form.handle_key(KeyCode::PageUp);
        assert_eq!(form.midi(), 33, "an octave up: A1");
        form.handle_key(KeyCode::PageDown);
        form.handle_key(KeyCode::PageDown);
        assert_eq!(form.midi(), 97, "an octave down from A0: C#7");
        // Letters do nothing: it is a list, not a text field.
        form.handle_key(KeyCode::Char('q'));
        assert_eq!(form.midi(), 97);
    }

    fn render(form: &FixNoteForm) -> String {
        let area = Rect::new(0, 0, 80, 24);
        let mut buf = Buffer::empty(area);
        form.render(area, &mut buf);
        (0..24)
            .map(|y| (0..80).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn test_form_explains_itself_and_fixes_the_typed_note() {
        let mut form = FixNoteForm::new(26, Some(10.0));
        let text = render(&form);
        assert!(text.contains("knocked out of tune by mistake"), "{text}");
        assert!(text.contains("note 26"), "{text}");
        assert!(text.contains("keep: at most +10 c"), "{text}");
        assert!(text.contains("< A0  >"), "{text}");
        for _ in 0..22 {
            assert_eq!(form.handle_key(KeyCode::Left), FixNoteAction::None);
        }
        assert!(render(&form).contains("< D#6 >"));
        form.handle_key(KeyCode::Down);
        form.handle_key(KeyCode::Right);
        assert!(render(&form).contains("ignore: straight to the final target"));
        assert_eq!(
            form.handle_key(KeyCode::Enter),
            FixNoteAction::Fix {
                midi: 87,
                ignore_cap: true
            }
        );
    }

    #[test]
    fn test_form_hides_the_limit_without_a_raise() {
        let mut form = FixNoteForm::new(3, None);
        assert!(!render(&form).contains("Raise limit"));
        // Up/Down don't leave the note field when it is the only one.
        form.handle_key(KeyCode::Down);
        form.handle_key(KeyCode::Right);
        assert_eq!(form.midi(), 22);
        assert_eq!(form.handle_key(KeyCode::Esc), FixNoteAction::Cancel);
    }
}
