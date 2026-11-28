//! 'o' settings overlay: a centered modal listing every setting the
//! running app uses (CLI flags, config file, audio input). `App` builds the
//! rows each frame, so the values are always the live ones; this module
//! only holds the open/closed state and draws them.

use crossterm::event::KeyCode;
use ratatui::{
    buffer::Buffer,
    layout::{Constraint, Layout, Rect},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Padding, Paragraph, Widget, Wrap},
};

use crate::ui::theme::Theme;

/// Key that opens and closes the overlay.
pub const SETTINGS_KEY: char = 'o';

/// Always-visible hint for the overlay keys, drawn on the top border of
/// every screen.
pub const KEY_HINT: &str = " [O] Settings  [?] Help ";

/// Overlay open/closed state. `o` opens it from anywhere; while open, only
/// `o` or `Esc` closes it, and every key is consumed so nothing reaches the
/// screen underneath.
#[derive(Debug, Default)]
pub struct SettingsOverlay {
    open: bool,
}

impl SettingsOverlay {
    /// Create a new, closed overlay.
    pub fn new() -> Self {
        Self { open: false }
    }

    /// Whether the overlay is currently shown.
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Feed a keypress to the overlay. Returns `true` if the overlay
    /// consumed it, in which case the caller must not forward the key
    /// anywhere else.
    ///
    /// - closed + `o` -> opens, consumed.
    /// - open + `o` or `Esc` -> closes, consumed.
    /// - open + anything else -> stays open, consumed (a stray `s` or `q`
    ///   must not skip a note or quit behind the modal).
    /// - closed + anything else -> not consumed.
    pub fn handle_key(&mut self, key: KeyCode) -> bool {
        let toggle = matches!(key, KeyCode::Char(c) if c.eq_ignore_ascii_case(&SETTINGS_KEY));
        if self.open {
            if toggle || key == KeyCode::Esc {
                self.open = false;
            }
            true
        } else if toggle {
            self.open = true;
            true
        } else {
            false
        }
    }
}

/// One overlay row: label, where the setting comes from (its CLI flag, or
/// e.g. "config file"), and its value.
pub type SettingsRow = (&'static str, &'static str, String);

/// One frame's view of the overlay.
pub struct SettingsView<'a> {
    rows: &'a [SettingsRow],
}

impl<'a> SettingsView<'a> {
    /// View over `rows`, drawn in order.
    pub fn new(rows: &'a [SettingsRow]) -> Self {
        Self { rows }
    }
}

/// Width of the label column, including its trailing gap.
const LABEL_WIDTH: usize = 15;
/// Width of the source (CLI flag) column, including its trailing gap.
const SOURCE_WIDTH: usize = 17;

impl Widget for SettingsView<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let height = (self.rows.len() as u16).saturating_add(6);
        let popup = centered_rect(area, 76, height);
        Clear.render(popup, buf);

        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Theme::border())
            .title(" Settings ")
            .title_style(Theme::title())
            .padding(Padding::horizontal(1));
        let inner = block.inner(popup);
        block.render(popup, buf);

        if inner.height < 2 || inner.width < 20 {
            return;
        }

        let [rows_area, footer_area] =
            Layout::vertical([Constraint::Min(0), Constraint::Length(2)]).areas(inner);

        let value_width = (rows_area.width as usize).saturating_sub(LABEL_WIDTH + SOURCE_WIDTH);
        let lines: Vec<Line> = self
            .rows
            .iter()
            .map(|(label, source, value)| {
                let value = keep_end(value, value_width);
                Line::from(vec![
                    Span::styled(format!("{:<LABEL_WIDTH$}", label), Theme::accent()),
                    Span::styled(format!("{:<SOURCE_WIDTH$}", source), Theme::muted()),
                    Span::raw(value),
                ])
            })
            .collect();
        let header = Line::from(vec![
            Span::styled(format!("{:<LABEL_WIDTH$}", "Setting"), Theme::muted()),
            Span::styled(
                format!("{:<SOURCE_WIDTH$}", "Flag / source"),
                Theme::muted(),
            ),
            Span::styled("Value", Theme::muted()),
        ]);
        let lines: Vec<Line> = std::iter::once(header).chain(lines).collect();
        Paragraph::new(lines).render(rows_area, buf);

        Paragraph::new(Line::from(Span::styled(
            "Read-only: set with CLI flags or the config file.   [O] or [Esc] Close",
            Theme::muted(),
        )))
        .wrap(Wrap { trim: false })
        .render(footer_area, buf);
    }
}

/// `value` cut to `width` characters, keeping its end (a path's file name
/// matters more than its leading folders) behind a leading `…`.
fn keep_end(value: &str, width: usize) -> String {
    let len = value.chars().count();
    if len <= width || width == 0 {
        return value.to_string();
    }
    let tail: String = value.chars().skip(len - (width - 1)).collect();
    format!("…{}", tail)
}

/// A rect of `width` columns by `height` rows, centered in `area` and
/// clamped so it never exceeds it.
fn centered_rect(area: Rect, width: u16, height: u16) -> Rect {
    let width = width.min(area.width);
    let height = height.min(area.height);
    let x = area.x + (area.width.saturating_sub(width)) / 2;
    let y = area.y + (area.height.saturating_sub(height)) / 2;
    Rect::new(x, y, width, height)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render_to_string(rows: &[SettingsRow], width: u16, height: u16) -> String {
        let area = Rect::new(0, 0, width, height);
        let mut buf = Buffer::empty(area);
        SettingsView::new(rows).render(area, &mut buf);
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn test_keep_end_cuts_from_the_left() {
        assert_eq!(keep_end("abc", 5), "abc");
        assert_eq!(keep_end("/a/b/retouche.csv", 10), "…ouche.csv");
        assert_eq!(keep_end("/a/b/retouche.csv", 10).chars().count(), 10);
    }

    #[test]
    fn test_o_opens_when_closed() {
        let mut overlay = SettingsOverlay::new();
        assert!(overlay.handle_key(KeyCode::Char('o')));
        assert!(overlay.is_open());
    }

    #[test]
    fn test_uppercase_o_opens_too() {
        let mut overlay = SettingsOverlay::new();
        assert!(overlay.handle_key(KeyCode::Char('O')));
        assert!(overlay.is_open());
    }

    #[test]
    fn test_closed_ignores_other_keys() {
        let mut overlay = SettingsOverlay::new();
        for key in [KeyCode::Char('s'), KeyCode::Char('p'), KeyCode::Esc] {
            assert!(!overlay.handle_key(key), "{:?} must fall through", key);
            assert!(!overlay.is_open());
        }
    }

    #[test]
    fn test_o_or_esc_closes() {
        for key in [KeyCode::Char('o'), KeyCode::Char('O'), KeyCode::Esc] {
            let mut overlay = SettingsOverlay::new();
            overlay.handle_key(KeyCode::Char('o'));
            assert!(overlay.handle_key(key));
            assert!(!overlay.is_open(), "{:?} must close", key);
        }
    }

    #[test]
    fn test_other_keys_while_open_are_consumed_and_keep_it_open() {
        let mut overlay = SettingsOverlay::new();
        overlay.handle_key(KeyCode::Char('o'));
        for key in [
            KeyCode::Char('s'),
            KeyCode::Char('q'),
            KeyCode::Char('?'),
            KeyCode::Char(' '),
            KeyCode::Enter,
        ] {
            assert!(overlay.handle_key(key), "{:?} must be consumed", key);
            assert!(overlay.is_open(), "{:?} must not close", key);
        }
    }

    #[test]
    fn test_view_renders_rows_and_footer() {
        let rows = vec![
            ("A4 reference", "--a4", "440.0 Hz".to_string()),
            ("Stretch", "--stretch", "register".to_string()),
        ];
        let rendered = render_to_string(&rows, 80, 24);
        assert!(rendered.contains("Settings"));
        assert!(rendered.contains("A4 reference"));
        assert!(rendered.contains("440.0 Hz"));
        assert!(rendered.contains("register"));
        assert!(rendered.contains("--stretch"));
        assert!(rendered.contains("[O] or [Esc] Close"));
    }
}
