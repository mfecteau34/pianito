//! After profiling: the recommended A4, shown as a setting to confirm.
//!
//! The field starts at the recommendation; `Ctrl+S` (or `F2`) uses the
//! value typed, `Esc` keeps the current A4. While typing, the impact of the
//! value (how many strings go up, and by how much) is recomputed.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::Modifier,
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph, Widget, Wrap},
};

use crate::tuning::pitch_advice::{note_name, PitchAdvice, PITCH_RAISE_CENTS};
use crate::ui::screens::file_settings::A4_RANGE;
use crate::ui::screens::files::TextField;
use crate::ui::theme::Theme;

/// What a key did.
#[derive(Debug, Clone, PartialEq)]
pub enum A4AdviceAction {
    /// Still editing.
    None,
    /// Use this A4.
    Use(f32),
    /// Keep the current A4.
    Keep,
}

/// The screen's state.
pub struct A4AdviceScreen {
    advice: PitchAdvice,
    recommended: Option<f32>,
    field: TextField,
    /// Notes measured in the profile.
    measured: usize,
    error: Option<String>,
}

impl A4AdviceScreen {
    /// Screen for `advice`, the field set to the recommendation (or to the
    /// current A4 when there is none). `measured`: notes in the profile.
    pub fn new(advice: PitchAdvice, measured: usize) -> Self {
        let recommended = advice.recommended_a4();
        let start = recommended.unwrap_or(advice.reference_a4());
        Self {
            field: TextField::new(&format_a4(start), false),
            advice,
            recommended,
            measured,
            error: None,
        }
    }

    /// The recommendation, if the profile allowed one.
    pub fn recommended(&self) -> Option<f32> {
        self.recommended
    }

    /// The value typed, if it is a valid A4.
    fn value(&self) -> Result<f32, String> {
        let text = self.field.text().trim().replace(',', ".");
        match text.parse::<f32>() {
            Ok(v) if A4_RANGE.contains(&v) => Ok(v),
            _ => Err(format!(
                "A4 must be a number from {} to {} Hz",
                A4_RANGE.start(),
                A4_RANGE.end()
            )),
        }
    }

    /// Feed a key.
    pub fn handle_key(&mut self, key: KeyEvent) -> A4AdviceAction {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if (ctrl && matches!(key.code, KeyCode::Char('s') | KeyCode::Char('S')))
            || key.code == KeyCode::F(2)
        {
            return match self.value() {
                Ok(v) => A4AdviceAction::Use(v),
                Err(e) => {
                    self.error = Some(e);
                    A4AdviceAction::None
                }
            };
        }
        if key.code == KeyCode::Esc {
            return A4AdviceAction::Keep;
        }
        if self.field.handle(&key) {
            self.error = None;
        }
        A4AdviceAction::None
    }
}

/// `439.1`, or `440` for a whole number.
fn format_a4(a4: f32) -> String {
    if (a4 - a4.round()).abs() < 0.05 {
        format!("{:.0}", a4)
    } else {
        format!("{:.1}", a4)
    }
}

/// Signed cents, one decimal.
fn cents(c: f32) -> String {
    format!("{:+.1} c", c)
}

impl Widget for &A4AdviceScreen {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Theme::border())
            .title(" Recommended A4 ")
            .title_style(Theme::title());
        let inner = block.inner(area);
        block.render(area, buf);
        if inner.width < 20 || inner.height < 4 {
            return;
        }

        let reference = format_a4(self.advice.reference_a4());
        let mut lines: Vec<Line> = vec![
            Line::from(Span::styled(
                format!("Profile saved: {}/88 notes measured.", self.measured),
                Theme::accent(),
            )),
            Line::from(""),
        ];
        match (self.advice.pitch_center(), self.recommended) {
            (Some(center), Some(recommended)) => {
                let treble = self
                    .advice
                    .treble_center()
                    .map(|t| format!(", treble (C6-G7) {}", cents(t)))
                    .unwrap_or_default();
                lines.push(Line::from(format!(
                    "Piano's pitch, from its targets at A4 = {} Hz: middle (A2-C7) {}{}.",
                    reference,
                    cents(center),
                    treble
                )));
                lines.push(Line::from(vec![
                    Span::raw("Recommended: "),
                    Span::styled(
                        format!("A4 = {} Hz", format_a4(recommended)),
                        Theme::accent().add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(
                        " - the piano's own pitch (the lower of the two), rounded down, \
                         so the fewest strings go up: strings break while being raised.",
                    ),
                ]));
            }
            _ => lines.push(Line::from(Span::styled(
                "Not enough notes measured between A2 and C7 for a recommendation.",
                Theme::warning(),
            ))),
        }
        lines.push(Line::from(""));

        // The field, its cursor drawn reversed.
        let chars: Vec<char> = self.field.text().chars().collect();
        let cursor = self.field.cursor().min(chars.len());
        let before: String = chars[..cursor].iter().collect();
        let at: String = chars
            .get(cursor)
            .map(|c| c.to_string())
            .unwrap_or(" ".into());
        let after: String = chars.iter().skip(cursor + 1).collect();
        lines.push(Line::from(vec![
            Span::styled(
                "▶ A4 reference (Hz)  ",
                Theme::selected().add_modifier(Modifier::BOLD),
            ),
            Span::raw(before),
            Span::styled(at, Theme::selected().add_modifier(Modifier::REVERSED)),
            Span::raw(after),
        ]));
        lines.push(Line::from(""));

        match self.value() {
            Ok(a4) => {
                let impact = self.advice.impact(a4);
                lines.push(Line::from(Span::styled(
                    format!("Tuning to A4 = {} Hz:", format_a4(a4)),
                    Theme::muted(),
                )));
                lines.push(Line::from(format!(
                    "  raised more than 2 c: {} notes, more than 5 c: {}",
                    impact.raised_over_2, impact.raised_over_5
                )));
                lines.push(Line::from(match impact.max_raise {
                    Some((midi, c)) => format!("  largest raise: {} {}", note_name(midi), cents(c)),
                    None => "  no string goes up".to_string(),
                }));
                lines.push(Line::from(format!(
                    "  lowered more than 5 c: {} notes",
                    impact.lowered_over_5
                )));
                if impact.raised_over_pitch_raise > 0 {
                    lines.push(Line::from(Span::styled(
                        format!(
                            "  {} notes go up more than {:.0} c: a rough first pass (pitch raise) is safer.",
                            impact.raised_over_pitch_raise, PITCH_RAISE_CENTS
                        ),
                        Theme::warning(),
                    )));
                }
            }
            Err(e) => lines.push(Line::from(Span::styled(e, Theme::warning()))),
        }
        if let Some(error) = &self.error {
            lines.push(Line::from(Span::styled(error.clone(), Theme::warning())));
        }
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            format!(
                "[Ctrl+S] Use this A4 (saved in the tuning file)  [Esc] Keep A4 = {} Hz",
                reference
            ),
            Theme::accent(),
        )));

        let text_area = Rect::new(
            inner.x + 1,
            inner.y + 1,
            inner.width.saturating_sub(2),
            inner.height.saturating_sub(1),
        );
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .render(text_area, buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tuning::profile::PianoProfile;

    fn et(midi: u8) -> f32 {
        440.0 * 2f32.powf((midi as f32 - 69.0) / 12.0)
    }

    fn screen(cents: f32) -> A4AdviceScreen {
        let mut profile = PianoProfile::new();
        for midi in 21..=108u8 {
            profile.record_note(midi, et(midi) * 2f32.powf(cents / 1200.0), cents);
        }
        A4AdviceScreen::new(PitchAdvice::new(&profile, 440.0, et), 88)
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn save() -> KeyEvent {
        KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL)
    }

    fn render(screen: &A4AdviceScreen) -> String {
        let area = Rect::new(0, 0, 80, 24);
        let mut buf = Buffer::empty(area);
        screen.render(area, &mut buf);
        let text: String = (0..24)
            .map(|y| {
                (0..80)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join(" ");
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn test_field_starts_at_the_recommendation_and_ctrl_s_uses_it() {
        let mut screen = screen(-10.0);
        assert_eq!(screen.recommended(), Some(437.4));
        assert_eq!(screen.handle_key(save()), A4AdviceAction::Use(437.4));
    }

    #[test]
    fn test_edited_value_is_used_and_esc_keeps() {
        let mut screen = screen(-10.0);
        for _ in 0..5 {
            screen.handle_key(key(KeyCode::Backspace));
        }
        for c in "440".chars() {
            screen.handle_key(key(KeyCode::Char(c)));
        }
        assert_eq!(screen.handle_key(save()), A4AdviceAction::Use(440.0));
        assert_eq!(screen.handle_key(key(KeyCode::Esc)), A4AdviceAction::Keep);
    }

    #[test]
    fn test_invalid_value_is_refused() {
        let mut screen = screen(0.0);
        screen.handle_key(key(KeyCode::Char('x')));
        assert_eq!(screen.handle_key(save()), A4AdviceAction::None);
        assert!(render(&screen).contains("A4 must be a number"));
    }

    #[test]
    fn test_impact_follows_the_typed_value() {
        let mut screen = screen(-10.0);
        let text = render(&screen);
        assert!(text.contains("A4 = 437.4 Hz"), "{text}");
        assert!(text.contains("no string goes up"), "{text}");
        for _ in 0..5 {
            screen.handle_key(key(KeyCode::Backspace));
        }
        for c in "440".chars() {
            screen.handle_key(key(KeyCode::Char(c)));
        }
        let text = render(&screen);
        assert!(text.contains("more than 5 c: 88"), "{text}");
        assert!(text.contains("[Esc] Keep A4 = 440 Hz"), "{text}");
    }
}
