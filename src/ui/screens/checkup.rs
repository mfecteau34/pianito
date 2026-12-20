//! "Check Piano": "Verify note" on every key, one after the other (see
//! [`crate::tuning::tour`]). The screen shows the verification's panel
//! (as on the tuning screen) under the tour's progress, then the summary.

use ratatui::{
    buffer::Buffer,
    layout::{Alignment, Rect},
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph, Widget, Wrap},
};

use crate::tuning::chord::note_name;
use crate::tuning::tour::Tour;
use crate::ui::screens::tuning::VerifyPanel;
use crate::ui::theme::Theme;

/// The screen: a title and the panel.
pub struct CheckupView<'a> {
    pub title: String,
    pub panel: &'a VerifyPanel,
}

impl Widget for CheckupView<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Theme::border())
            .title(format!(" {} ", self.title))
            .title_style(Theme::title());
        let inner = block.inner(area);
        block.render(area, buf);
        if inner.height < 2 || inner.width < 4 {
            return;
        }
        let body = Rect {
            x: inner.x + 1,
            y: inner.y + 1,
            width: inner.width.saturating_sub(2),
            height: inner.height.saturating_sub(3),
        };
        Paragraph::new(self.panel.lines.clone())
            .wrap(Wrap { trim: true })
            .render(body, buf);
        Paragraph::new(self.panel.help.clone())
            .style(Theme::muted())
            .alignment(Alignment::Center)
            .render(
                Rect {
                    y: inner.y + inner.height - 1,
                    height: 1,
                    ..inner
                },
                buf,
            );
    }
}

/// The title: the note on screen and where the tour stands.
pub fn title(tour: &Tour, midi: Option<u8>) -> String {
    let (behind, count) = tour.progress();
    match midi {
        Some(m) => format!(
            "Check Piano · {} · {} of {}",
            note_name(m),
            behind + 1,
            count
        ),
        None => format!("Check Piano · {} of {} done", behind, count),
    }
}

/// Once every key is verified (or skipped): what to touch up.
pub fn summary(tour: &Tour) -> VerifyPanel {
    let (behind, count) = tour.progress();
    let mut lines = vec![
        Line::from(Span::styled(
            format!("Check done: {} of {} keys.", behind, count),
            Theme::title(),
        )),
        Line::from(""),
    ];
    let list = tour.to_touch_up();
    if list.is_empty() {
        lines.push(Line::from(Span::styled(
            "No note to touch up among those verified.",
            Theme::in_tune(),
        )));
    } else {
        lines.push(Line::from(format!("To touch up ({}):", list.len())));
        for (_, text) in list {
            lines.push(Line::from(Span::styled(
                format!("  {text}"),
                Theme::warning(),
            )));
        }
    }
    if !tour.skipped.is_empty() {
        let names: Vec<String> = tour.skipped.iter().map(|&m| note_name(m)).collect();
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            format!("Skipped: {}.", names.join(", ")),
            Theme::muted(),
        )));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "Each report is kept: its compromise shows under the needle when the note is tuned.",
        Theme::muted(),
    )));
    VerifyPanel {
        lines,
        help: "[Enter] Back to the menu".to_string(),
    }
}
