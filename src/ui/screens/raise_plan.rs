//! Before a tuning session, when the loaded profile shows notes far below
//! their targets: offer a pitch-raise session (each note goes up at most
//! [`RAISE_CAP_CENTS`] this time), or the final targets anyway.
//!
//! Nothing is planned or stored: each session is decided from the latest
//! profile, and the screen only suggests when to come back.

use crossterm::event::KeyCode;
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::Modifier,
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph, Widget, Wrap},
};

use crate::tuning::pitch_advice::{note_name, Impact};
use crate::ui::theme::Theme;

/// Most a note goes up in one pitch-raise session, in cents.
pub const RAISE_CAP_CENTS: f32 = 20.0;
/// Suggested wait between two pitch-raise sessions, in days.
pub const RAISE_WAIT_DAYS: i64 = 21;

/// What was chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RaiseChoice {
    /// Still choosing.
    None,
    /// A pitch-raise session.
    Raise,
    /// The final targets, in one session.
    Full,
    /// Back to the menu.
    Back,
}

const CHOICES: [(RaiseChoice, &str); 3] = [
    (
        RaiseChoice::Raise,
        "Pitch-raise session: each note goes up at most 20 c this time (recommended)",
    ),
    (
        RaiseChoice::Full,
        "Tune to the final targets anyway (strings may break)",
    ),
    (RaiseChoice::Back, "Back to the menu"),
];

/// The screen.
pub struct RaisePlanScreen {
    impact: Impact,
    /// Days since this tuning file's last pitch-raise session, if any.
    days_since_last: Option<i64>,
    selected: usize,
}

impl RaisePlanScreen {
    /// For `impact` (tuning every measured note to its final target).
    pub fn new(impact: Impact, days_since_last: Option<i64>) -> Self {
        Self {
            impact,
            days_since_last,
            selected: 0,
        }
    }

    /// Whether `impact` calls for this screen: a note more than
    /// [`RAISE_CAP_CENTS`] below its target.
    pub fn needed(impact: &Impact) -> bool {
        impact
            .max_raise
            .is_some_and(|(_, cents)| cents > RAISE_CAP_CENTS)
    }

    /// Sessions needed at [`RAISE_CAP_CENTS`] each, from the largest raise.
    pub fn sessions_needed(&self) -> usize {
        let max = self.impact.max_raise.map(|(_, c)| c).unwrap_or(0.0);
        (max / RAISE_CAP_CENTS).ceil().max(1.0) as usize
    }

    /// Feed a key.
    pub fn handle_key(&mut self, key: KeyCode) -> RaiseChoice {
        match key {
            KeyCode::Up => self.selected = (self.selected + CHOICES.len() - 1) % CHOICES.len(),
            KeyCode::Down | KeyCode::Tab => self.selected = (self.selected + 1) % CHOICES.len(),
            KeyCode::Enter => return CHOICES[self.selected].0,
            KeyCode::Esc => return RaiseChoice::Back,
            _ => {}
        }
        RaiseChoice::None
    }
}

impl Widget for &RaisePlanScreen {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Theme::border())
            .title(" Pitch raise ")
            .title_style(Theme::title());
        let inner = block.inner(area);
        block.render(area, buf);
        if inner.width < 20 || inner.height < 4 {
            return;
        }

        let (max_note, max_cents) = self.impact.max_raise.unwrap_or((69, 0.0));
        let mut lines = vec![
            Line::from(Span::styled(
                format!(
                    "{} notes must go up more than {:.0} c; the largest raise is {} {:+.0} c.",
                    self.impact.raised_over_pitch_raise,
                    RAISE_CAP_CENTS,
                    note_name(max_note),
                    max_cents
                ),
                Theme::accent(),
            )),
            Line::from(""),
            Line::from(
                "Strings break while being raised, and raising many strings loads the \
                 soundboard, which then lets the others drop: a large raise is safer in \
                 several full passes, a few weeks apart.",
            ),
            Line::from(format!(
                "In a pitch-raise session, each note is read once before you turn the pin, \
                 then goes up at most {:.0} c (straight to its final target if it is closer).",
                RAISE_CAP_CENTS
            )),
            Line::from(""),
            Line::from(Span::styled(
                format!(
                    "Suggestion: about {} sessions, about {} weeks apart; before each one, \
                     Profile Piano again (and name the profile, e.g. \"Raise 2\").",
                    self.sessions_needed(),
                    RAISE_WAIT_DAYS / 7
                ),
                Theme::muted(),
            )),
        ];
        if let Some(days) = self.days_since_last.filter(|&d| d < RAISE_WAIT_DAYS) {
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                format!(
                    "The last pitch-raise session of this tuning file was {} days ago; about {} \
                     weeks are recommended between two. Enter to start anyway.",
                    days,
                    RAISE_WAIT_DAYS / 7
                ),
                Theme::warning(),
            )));
        }
        lines.push(Line::from(""));
        for (i, (_, label)) in CHOICES.iter().enumerate() {
            lines.push(if i == self.selected {
                Line::from(Span::styled(
                    format!("▶ {}", label),
                    Theme::selected().add_modifier(Modifier::BOLD),
                ))
            } else {
                Line::from(format!("  {}", label))
            });
        }
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "[↑/↓] Choose  [Enter] Start  [Esc] Back",
            Theme::muted(),
        )));

        let text = Rect::new(
            inner.x + 1,
            inner.y + 1,
            inner.width.saturating_sub(2),
            inner.height.saturating_sub(1),
        );
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .render(text, buf);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn impact(max: f32) -> Impact {
        Impact {
            measured: 88,
            raised_over_2: 40,
            raised_over_5: 30,
            raised_over_pitch_raise: 12,
            max_raise: Some((21, max)),
            lowered_over_5: 0,
        }
    }

    fn render(screen: &RaisePlanScreen) -> String {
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
    fn test_needed_above_the_cap() {
        assert!(RaisePlanScreen::needed(&impact(20.5)));
        assert!(!RaisePlanScreen::needed(&impact(20.0)));
    }

    #[test]
    fn test_sessions_and_choice() {
        let mut screen = RaisePlanScreen::new(impact(95.0), None);
        assert_eq!(screen.sessions_needed(), 5);
        assert_eq!(screen.handle_key(KeyCode::Enter), RaiseChoice::Raise);
        screen.handle_key(KeyCode::Down);
        assert_eq!(screen.handle_key(KeyCode::Enter), RaiseChoice::Full);
        assert_eq!(screen.handle_key(KeyCode::Esc), RaiseChoice::Back);
        let text = render(&screen);
        assert!(text.contains("A0 +95 c"), "{text}");
        assert!(text.contains("about 5 sessions"), "{text}");
        assert!(!text.contains("days ago"), "{text}");
    }

    #[test]
    fn test_warns_when_the_last_raise_is_recent() {
        let screen = RaisePlanScreen::new(impact(60.0), Some(10));
        let text = render(&screen);
        assert!(text.contains("10 days ago"), "{text}");
        assert!(text.contains("Back to the menu"), "{text}");
        let screen = RaisePlanScreen::new(impact(60.0), Some(30));
        assert!(!render(&screen).contains("days ago"));
    }
}
