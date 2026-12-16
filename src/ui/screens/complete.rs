//! Session complete summary screen.

use ratatui::{
    buffer::Buffer,
    layout::{Alignment, Constraint, Layout, Rect},
    widgets::{Block, Borders, Paragraph, Widget},
};

use crate::tuning::session::CompletedNote;
use crate::ui::theme::{Shortcuts, Theme};

/// Session complete screen with summary.
pub struct CompleteScreen {
    /// Completed notes from the session.
    completed_notes: Vec<CompletedNote>,
    /// Average absolute deviation in cents.
    avg_deviation: f32,
    /// In-tune tolerance in cents (`--tolerance`).
    tolerance: f32,
    /// Notes within tolerance.
    notes_in_tune: usize,
    /// Notes beyond tolerance, up to `OUT_OF_TUNE_CENTS`.
    notes_warning: usize,
    /// Notes out of tune (>±15 cents).
    notes_out_of_tune: usize,
    /// Pitch-raise session: what is left to do, and the suggestion.
    raise_note: Option<String>,
    /// Total tuning duration.
    duration_secs: u64,
}

impl CompleteScreen {
    /// Beyond this many cents a note counts as out of tune (or beyond the
    /// tolerance, if that is wider).
    const OUT_OF_TUNE_CENTS: f32 = 15.0;

    /// Create a new complete screen. `tolerance` is the in-tune zone the
    /// session was tuned to, in cents.
    pub fn new(completed_notes: Vec<CompletedNote>, tolerance: f32) -> Self {
        let out_of_tune = Self::OUT_OF_TUNE_CENTS.max(tolerance);
        let avg_deviation = if completed_notes.is_empty() {
            0.0
        } else {
            let sum: f32 = completed_notes.iter().map(|n| n.final_cents.abs()).sum();
            sum / completed_notes.len() as f32
        };

        let notes_in_tune = completed_notes
            .iter()
            .filter(|n| n.final_cents.abs() <= tolerance)
            .count();

        let notes_warning = completed_notes
            .iter()
            .filter(|n| n.final_cents.abs() > tolerance && n.final_cents.abs() <= out_of_tune)
            .count();

        let notes_out_of_tune = completed_notes
            .iter()
            .filter(|n| n.final_cents.abs() > out_of_tune)
            .count();

        Self {
            completed_notes,
            tolerance,
            avg_deviation,
            notes_in_tune,
            notes_warning,
            notes_out_of_tune,
            duration_secs: 0,
            raise_note: None,
        }
    }

    /// After a pitch-raise session: `still_below` notes stopped short of
    /// their final target, by up to `max_left` cents; `wait_days`: the
    /// wait suggested before the next one.
    pub fn with_raise_summary(mut self, still_below: usize, max_left: f32, wait_days: u32) -> Self {
        self.raise_note = Some(if still_below == 0 {
            "Pitch raise: every note reached its final target. Let the piano settle, \
             then Profile Piano again to check it held."
                .to_string()
        } else {
            format!(
                "Pitch raise: {} notes still below their final target (up to {:.0} c). \
                 Wait about {}, then Profile Piano again (e.g. \"Raise 2\").",
                still_below,
                max_left,
                crate::ui::screens::raise_plan::wait_text(wait_days)
            )
        });
        self
    }

    /// Set the session duration.
    pub fn with_duration(mut self, secs: u64) -> Self {
        self.duration_secs = secs;
        self
    }

    /// Get the number of completed notes.
    pub fn note_count(&self) -> usize {
        self.completed_notes.len()
    }

    /// Get average deviation.
    pub fn avg_deviation(&self) -> f32 {
        self.avg_deviation
    }
}

impl Widget for &CompleteScreen {
    fn render(self, area: Rect, buf: &mut Buffer) {
        // Main container
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Theme::border())
            .title(" Tuning Complete! ")
            .title_style(Theme::title());

        let inner = block.inner(area);
        block.render(area, buf);

        if inner.height < 12 || inner.width < 40 {
            let msg = "Terminal too small";
            buf.set_string(inner.x, inner.y, msg, Theme::warning());
            return;
        }

        // Layout
        let chunks = Layout::vertical([
            Constraint::Length(3), // Title/congrats
            Constraint::Length(1), // Spacer
            Constraint::Length(6), // Summary stats
            Constraint::Length(1), // Spacer
            Constraint::Min(4),    // Quality breakdown
            Constraint::Length(2), // Help text
        ])
        .split(inner);

        // Congratulations message
        let quality = if self.avg_deviation <= 3.0 {
            ("Excellent tuning!", Theme::in_tune())
        } else if self.avg_deviation <= 8.0 {
            ("Good tuning!", Theme::in_tune())
        } else if self.avg_deviation <= 15.0 {
            ("Acceptable tuning", Theme::warning())
        } else {
            ("Tuning needs improvement", Theme::out_of_tune())
        };

        let congrats = Paragraph::new(quality.0)
            .style(quality.1)
            .alignment(Alignment::Center);
        congrats.render(chunks[0], buf);
        if let Some(note) = &self.raise_note {
            let below = Rect {
                y: chunks[0].y + 1,
                height: chunks[0].height.saturating_sub(1),
                ..chunks[0]
            };
            Paragraph::new(note.as_str())
                .style(Theme::accent())
                .alignment(Alignment::Center)
                .wrap(ratatui::widgets::Wrap { trim: true })
                .render(below, buf);
        }

        // Summary stats
        let stats_area = chunks[2];
        let stats = [
            format!("Notes tuned: {}", self.completed_notes.len()),
            format!("Average deviation: {:.1} cents", self.avg_deviation),
            format!(
                "Duration: {}:{:02}",
                self.duration_secs / 60,
                self.duration_secs % 60
            ),
        ];

        for (i, stat) in stats.iter().enumerate() {
            let y = stats_area.y + i as u16;
            if y < stats_area.y + stats_area.height {
                let x = stats_area.x + stats_area.width / 2 - stat.len() as u16 / 2;
                buf.set_string(x, y, stat, Theme::muted());
            }
        }

        // Quality breakdown
        let breakdown_area = chunks[4];
        let breakdown_block = Block::default()
            .borders(Borders::ALL)
            .border_style(Theme::muted())
            .title(" Breakdown ")
            .title_style(Theme::muted());

        let breakdown_inner = breakdown_block.inner(breakdown_area);
        breakdown_block.render(breakdown_area, buf);

        if breakdown_inner.height >= 3 {
            let tol = format_cents(self.tolerance);
            let out = format_cents(CompleteScreen::OUT_OF_TUNE_CENTS.max(self.tolerance));
            let in_tune_text = format!("● In tune (±{}¢): {}", tol, self.notes_in_tune);
            let warning_text = format!("● Warning (±{}-{}¢): {}", tol, out, self.notes_warning);
            let out_text = format!("● Out of tune (>±{}¢): {}", out, self.notes_out_of_tune);

            buf.set_string(
                breakdown_inner.x + 2,
                breakdown_inner.y,
                &in_tune_text,
                Theme::in_tune(),
            );
            if breakdown_inner.height >= 2 {
                buf.set_string(
                    breakdown_inner.x + 2,
                    breakdown_inner.y + 1,
                    &warning_text,
                    Theme::warning(),
                );
            }
            if breakdown_inner.height >= 3 {
                buf.set_string(
                    breakdown_inner.x + 2,
                    breakdown_inner.y + 2,
                    &out_text,
                    Theme::out_of_tune(),
                );
            }
        }

        // Help text
        let help_text = format!(
            "{} / {} Menu  {} Quit",
            Shortcuts::ENTER,
            Shortcuts::ESC,
            Shortcuts::QUIT
        );
        let help = Paragraph::new(help_text)
            .style(Theme::muted())
            .alignment(Alignment::Center);
        help.render(chunks[5], buf);
    }
}
/// `2`, or `1.5` when the value isn't a whole number of cents.
fn format_cents(cents: f32) -> String {
    if (cents - cents.round()).abs() < 0.05 {
        format!("{:.0}", cents)
    } else {
        format!("{:.1}", cents)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    fn notes(cents: &[f32]) -> Vec<CompletedNote> {
        cents
            .iter()
            .map(|&c| CompletedNote {
                note: "A4".to_string(),
                midi: 69,
                final_cents: c,
                timestamp: Utc::now(),
                verification: None,
            })
            .collect()
    }

    #[test]
    fn test_breakdown_follows_the_tolerance() {
        let all = [0.5, -1.8, 3.0, -4.9, 12.0, 20.0];
        let two = CompleteScreen::new(notes(&all), 2.0);
        assert_eq!(
            (two.notes_in_tune, two.notes_warning, two.notes_out_of_tune),
            (2, 3, 1)
        );
        let five = CompleteScreen::new(notes(&all), 5.0);
        assert_eq!(
            (
                five.notes_in_tune,
                five.notes_warning,
                five.notes_out_of_tune
            ),
            (4, 1, 1)
        );
    }

    #[test]
    fn test_tolerance_wider_than_out_of_tune_band_leaves_no_gap() {
        let screen = CompleteScreen::new(notes(&[18.0, 25.0]), 20.0);
        assert_eq!(
            (
                screen.notes_in_tune,
                screen.notes_warning,
                screen.notes_out_of_tune
            ),
            (1, 0, 1)
        );
    }

    #[test]
    fn test_breakdown_labels_show_the_tolerance() {
        let screen = CompleteScreen::new(notes(&[0.5]), 2.0);
        let area = Rect::new(0, 0, 80, 24);
        let mut buf = Buffer::empty(area);
        (&screen).render(area, &mut buf);
        let text: String = (0..24)
            .map(|y| {
                (0..80)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("In tune (±2¢): 1"), "{}", text);
        assert!(text.contains("Warning (±2-15¢): 0"), "{}", text);
    }
}
