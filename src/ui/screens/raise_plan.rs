//! Before a tuning session, when the loaded profile shows notes far below
//! their targets: offer a pitch-raise session (each note goes up at most
//! the tuning file's cap this time), or the final targets anyway.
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

/// A wait in days, as said on screen: "3 weeks", "1 week", "10 days".
pub fn wait_text(days: u32) -> String {
    match days {
        7 => "1 week".to_string(),
        d if d % 7 == 0 => format!("{} weeks", d / 7),
        1 => "1 day".to_string(),
        d => format!("{} days", d),
    }
}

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

const CHOICES: [RaiseChoice; 3] = [RaiseChoice::Raise, RaiseChoice::Full, RaiseChoice::Back];

/// The screen.
pub struct RaisePlanScreen {
    impact: Impact,
    /// Days since this tuning file's last pitch-raise session, if any.
    days_since_last: Option<i64>,
    /// Most a note goes up in one session (cents).
    cap: f32,
    /// Days suggested between two sessions.
    wait_days: u32,
    selected: usize,
}

impl RaisePlanScreen {
    /// For `impact` (tuning every measured note to its final target),
    /// with the tuning file's `cap` (cents) and `wait_days`.
    pub fn new(impact: Impact, days_since_last: Option<i64>, cap: f32, wait_days: u32) -> Self {
        Self {
            impact,
            days_since_last,
            cap,
            wait_days,
            selected: 0,
        }
    }

    /// Whether `impact` calls for this screen: a note more than `cap`
    /// cents below its target.
    pub fn needed(impact: &Impact, cap: f32) -> bool {
        impact.max_raise.is_some_and(|(_, cents)| cents > cap)
    }

    /// Sessions needed at the cap each, from the largest raise.
    pub fn sessions_needed(&self) -> usize {
        let max = self.impact.max_raise.map(|(_, c)| c).unwrap_or(0.0);
        (max / self.cap).ceil().max(1.0) as usize
    }

    fn label(&self, choice: RaiseChoice) -> String {
        match choice {
            RaiseChoice::Raise => format!(
                "Pitch-raise session: each note goes up at most {} c this time (recommended)",
                cents(self.cap)
            ),
            RaiseChoice::Full => "Tune to the final targets anyway (strings may break)".to_string(),
            _ => "Back to the menu".to_string(),
        }
    }

    /// Feed a key.
    pub fn handle_key(&mut self, key: KeyCode) -> RaiseChoice {
        match key {
            KeyCode::Up => self.selected = (self.selected + CHOICES.len() - 1) % CHOICES.len(),
            KeyCode::Down | KeyCode::Tab => self.selected = (self.selected + 1) % CHOICES.len(),
            KeyCode::Enter => return CHOICES[self.selected],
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
                    "{} notes must go up more than {} c; the largest raise is {} {:+.0} c.",
                    self.impact.raised_over_cap,
                    cents(self.cap),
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
                 then goes up at most {} c (straight to its final target if it is closer).",
                cents(self.cap)
            )),
            Line::from(""),
            Line::from(Span::styled(
                format!(
                    "Suggestion: about {} sessions, about {} apart; before each one, \
                     Profile Piano again (and name the profile, e.g. \"Raise 2\").",
                    self.sessions_needed(),
                    wait_text(self.wait_days)
                ),
                Theme::muted(),
            )),
        ];
        if let Some(days) = self.days_since_last.filter(|&d| d < self.wait_days as i64) {
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                format!(
                    "The last pitch-raise session of this tuning file was {} days ago; about {} \
                     {} recommended between two. Enter to start anyway.",
                    days,
                    wait_text(self.wait_days),
                    if self.wait_days == 7 || self.wait_days == 1 {
                        "is"
                    } else {
                        "are"
                    }
                ),
                Theme::warning(),
            )));
        }
        lines.push(Line::from(""));
        for (i, &choice) in CHOICES.iter().enumerate() {
            let label = self.label(choice);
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

/// Cents as typed: "5", "12.5".
fn cents(c: f32) -> String {
    if (c - c.round()).abs() < 0.05 {
        format!("{:.0}", c)
    } else {
        format!("{:.1}", c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_wait_text() {
        assert_eq!(wait_text(21), "3 weeks");
        assert_eq!(wait_text(7), "1 week");
        assert_eq!(wait_text(10), "10 days");
        assert_eq!(wait_text(1), "1 day");
    }

    fn impact(max: f32) -> Impact {
        Impact {
            measured: 88,
            raised_over_2: 40,
            raised_over_5: 30,
            raised_over_cap: 12,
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
        assert!(RaisePlanScreen::needed(&impact(20.5), 20.0));
        assert!(!RaisePlanScreen::needed(&impact(20.0), 20.0));
        assert!(RaisePlanScreen::needed(&impact(5.5), 5.0));
    }

    #[test]
    fn test_sessions_and_choice() {
        let mut screen = RaisePlanScreen::new(impact(95.0), None, 20.0, 21);
        assert_eq!(screen.sessions_needed(), 5);
        assert_eq!(screen.handle_key(KeyCode::Enter), RaiseChoice::Raise);
        screen.handle_key(KeyCode::Down);
        assert_eq!(screen.handle_key(KeyCode::Enter), RaiseChoice::Full);
        assert_eq!(screen.handle_key(KeyCode::Esc), RaiseChoice::Back);
        let text = render(&screen);
        assert!(text.contains("A0 +95 c"), "{text}");
        assert!(text.contains("about 5 sessions"), "{text}");
        assert!(text.contains("about 3 weeks apart"), "{text}");
        assert!(text.contains("at most 20 c"), "{text}");
        assert!(!text.contains("days ago"), "{text}");
        let screen = RaisePlanScreen::new(impact(95.0), None, 5.0, 10);
        assert_eq!(screen.sessions_needed(), 19);
        let text = render(&screen);
        assert!(text.contains("at most 5 c"), "{text}");
        assert!(text.contains("about 10 days apart"), "{text}");
    }

    #[test]
    fn test_warns_when_the_last_raise_is_recent() {
        let screen = RaisePlanScreen::new(impact(60.0), Some(10), 20.0, 21);
        let text = render(&screen);
        assert!(text.contains("10 days ago"), "{text}");
        assert!(text.contains("Back to the menu"), "{text}");
        let screen = RaisePlanScreen::new(impact(60.0), Some(30), 20.0, 21);
        assert!(!render(&screen).contains("days ago"));
    }
}
