//! "Fix a note", from a tuning session (F): retune one note knocked out of
//! tune by mistake (the wrong pin turned), any of the 88, all its strings,
//! without touching the session's order or progress.

use crossterm::event::KeyCode;
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph, Widget, Wrap},
};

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
}

/// A note name ("D#6", "eb6", "C8") as MIDI, within the piano (A0-C8).
pub fn parse_note(text: &str) -> Option<u8> {
    let text = text.trim();
    let mut chars = text.chars();
    let pitch_class: i32 = match chars.next()?.to_ascii_uppercase() {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return None,
    };
    let rest = chars.as_str();
    let (shift, octave) = if let Some(o) = rest.strip_prefix('#') {
        (1, o)
    } else if let Some(o) = rest.strip_prefix('b').or_else(|| rest.strip_prefix('♭')) {
        (-1, o)
    } else {
        (0, rest)
    };
    if octave.is_empty() || !octave.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let octave: i32 = octave.parse().ok()?;
    let midi = (octave + 1) * 12 + pitch_class + shift;
    (21..=108).contains(&midi).then_some(midi as u8)
}

/// The form.
pub struct FixNoteForm {
    input: String,
    /// The session's pitch-raise cap, if it is a pitch-raise session: only
    /// then is the raise-limit field shown.
    cap: Option<f32>,
    ignore_cap: bool,
    /// 0: note, 1: raise limit.
    field: usize,
    error: Option<String>,
    /// The session note to come back to (1-based, as on screen).
    back_to: usize,
}

impl FixNoteForm {
    /// For a session at note `back_to` (1-based), with its pitch-raise
    /// `cap` if any.
    pub fn new(back_to: usize, cap: Option<f32>) -> Self {
        Self {
            input: String::new(),
            cap,
            ignore_cap: false,
            field: 0,
            error: None,
            back_to,
        }
    }

    pub fn handle_key(&mut self, key: KeyCode) -> FixNoteAction {
        match key {
            KeyCode::Esc => return FixNoteAction::Cancel,
            KeyCode::Enter => {
                return match parse_note(&self.input) {
                    Some(midi) => FixNoteAction::Fix {
                        midi,
                        ignore_cap: self.cap.is_some() && self.ignore_cap,
                    },
                    None => {
                        self.field = 0;
                        self.error = Some(if self.input.trim().is_empty() {
                            "Type a note, e.g. D#6".to_string()
                        } else {
                            format!("Not a piano note (A0-C8): {}", self.input.trim())
                        });
                        FixNoteAction::None
                    }
                };
            }
            KeyCode::Up | KeyCode::Down | KeyCode::Tab | KeyCode::BackTab if self.cap.is_some() => {
                self.field = 1 - self.field;
            }
            KeyCode::Left | KeyCode::Right | KeyCode::Char(' ') if self.field == 1 => {
                self.ignore_cap = !self.ignore_cap;
            }
            KeyCode::Backspace if self.field == 0 => {
                self.input.pop();
                self.error = None;
            }
            KeyCode::Char(c) if self.field == 0 && !c.is_whitespace() => {
                if self.input.chars().count() < 4 {
                    self.input.push(c);
                }
                self.error = None;
            }
            _ => {}
        }
        FixNoteAction::None
    }

    fn lines(&self) -> Vec<Line<'static>> {
        let mut lines = vec![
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
        ];
        let label = |i: usize, text: &str| {
            let style = if self.field == i {
                Theme::accent()
            } else {
                Theme::muted()
            };
            Span::styled(format!("{:<13}", text), style)
        };
        let cursor = if self.field == 0 { "_" } else { "" };
        lines.push(Line::from(vec![
            label(0, "Note"),
            Span::raw(format!("{}{}", self.input, cursor)),
        ]));
        if let Some(cap) = self.cap {
            let value = if self.ignore_cap {
                "ignore: straight to the final target".to_string()
            } else {
                format!("keep: at most +{:.0} c above the profile", cap)
            };
            lines.push(Line::from(vec![label(1, "Raise limit"), Span::raw(value)]));
        }
        lines.push(match &self.error {
            Some(e) => Line::from(e.clone()).style(Theme::warning()),
            None => Line::from(""),
        });
        let keys = if self.cap.is_some() {
            "[Enter] Fix  [Up/Down] Field  [Left/Right] Change  [Esc] Cancel"
        } else {
            "[Enter] Fix  [Esc] Cancel"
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
            .title(" Fix a note ")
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
    fn test_parse_note_names() {
        assert_eq!(parse_note("D#6"), Some(87));
        assert_eq!(parse_note(" eb6 "), Some(87));
        assert_eq!(parse_note("A0"), Some(21));
        assert_eq!(parse_note("C8"), Some(108));
        assert_eq!(parse_note("A4"), Some(69));
        assert_eq!(parse_note("G#0"), None, "below the piano");
        assert_eq!(parse_note("C#8"), None, "above the piano");
        assert_eq!(parse_note("H2"), None);
        assert_eq!(parse_note("D#"), None);
        assert_eq!(parse_note(""), None);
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
        for c in "d#6".chars() {
            assert_eq!(form.handle_key(KeyCode::Char(c)), FixNoteAction::None);
        }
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
    fn test_form_refuses_a_bad_name_and_hides_the_limit_without_a_raise() {
        let mut form = FixNoteForm::new(3, None);
        assert!(!render(&form).contains("Raise limit"));
        form.handle_key(KeyCode::Char('X'));
        assert_eq!(form.handle_key(KeyCode::Enter), FixNoteAction::None);
        assert!(render(&form).contains("Not a piano note"));
        assert_eq!(form.handle_key(KeyCode::Esc), FixNoteAction::Cancel);
    }
}
