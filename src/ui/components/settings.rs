//! 'o' settings overlay: a centered modal listing every setting the
//! running app uses (CLI flags, config file, audio input). `App` builds the
//! rows each frame, so the values are always the live ones; this module
//! only holds the open/closed state and draws them.

use crossterm::event::KeyCode;
use ratatui::{
    buffer::Buffer,
    layout::{Constraint, Layout, Rect},
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Padding, Paragraph, Widget},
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
    /// Opened during a session: the settings are read-only here.
    in_session: bool,
}

impl<'a> SettingsView<'a> {
    /// View over `rows`, drawn in order.
    pub fn new(rows: &'a [SettingsRow]) -> Self {
        Self {
            rows,
            in_session: false,
        }
    }

    /// Opened during a session (profiling, tuning...): the footer says
    /// where they are changed.
    pub fn in_session(mut self, in_session: bool) -> Self {
        self.in_session = in_session;
        self
    }
}

/// Width of the label column, including its trailing gap.
const LABEL_WIDTH: usize = 15;
/// Width of the source (CLI flag) column, including its trailing gap.
const SOURCE_WIDTH: usize = 17;

/// Footer under the rows.
const FOOTER: &str = "Set with CLI flags; saved in the tuning file.  [O] or [Esc] Close";
/// Footer under the rows during a session.
const SESSION_FOOTER: &str =
    "Read-only during a session: change them from the menu (O).  [O] or [Esc] Close";

/// Widest the popup gets on a large terminal.
const MAX_POPUP_WIDTH: u16 = 110;

impl Widget for SettingsView<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        // As wide as the terminal allows (2 columns of margin): a value that
        // still doesn't fit wraps under its column, it is never cut.
        let popup_width = area.width.saturating_sub(2).min(MAX_POPUP_WIDTH);
        // Borders and horizontal padding take 4 columns.
        let value_width = (popup_width as usize)
            .saturating_sub(4 + LABEL_WIDTH + SOURCE_WIDTH)
            .max(1);

        let indent = " ".repeat(LABEL_WIDTH + SOURCE_WIDTH);
        let mut lines: Vec<Line> = vec![Line::from(vec![
            Span::styled(format!("{:<LABEL_WIDTH$}", "Setting"), Theme::muted()),
            Span::styled(
                format!("{:<SOURCE_WIDTH$}", "Flag / source"),
                Theme::muted(),
            ),
            Span::styled("Value", Theme::muted()),
        ])];
        for (label, source, value) in self.rows {
            for (i, part) in wrap_value(value, value_width).into_iter().enumerate() {
                lines.push(if i == 0 {
                    Line::from(vec![
                        Span::styled(format!("{:<LABEL_WIDTH$}", label), Theme::accent()),
                        Span::styled(format!("{:<SOURCE_WIDTH$}", source), Theme::muted()),
                        Span::raw(part),
                    ])
                } else {
                    Line::from(vec![Span::raw(indent.clone()), Span::raw(part)])
                });
            }
        }

        let footer: Vec<Line> = std::iter::once(Line::from(""))
            .chain(
                wrap_value(
                    if self.in_session {
                        SESSION_FOOTER
                    } else {
                        FOOTER
                    },
                    (popup_width as usize).saturating_sub(4).max(1),
                )
                .into_iter()
                .map(|l| Line::from(Span::styled(l, Theme::muted()))),
            )
            .collect();
        let footer_height = footer.len() as u16;

        // Rows + footer + borders.
        let height = (lines.len() as u16)
            .saturating_add(footer_height)
            .saturating_add(2);
        let popup = centered_rect(area, popup_width, height);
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
            Layout::vertical([Constraint::Min(0), Constraint::Length(footer_height)]).areas(inner);
        Paragraph::new(lines).render(rows_area, buf);

        Paragraph::new(footer).render(footer_area, buf);
    }
}

/// Split `value` into lines of at most `width` characters, breaking after
/// a space or a `/` when one falls in the line (words, path components),
/// mid-word only when none does. Nothing is dropped.
fn wrap_value(value: &str, width: usize) -> Vec<String> {
    let chars: Vec<char> = value.chars().collect();
    let mut lines = Vec::new();
    let mut start = 0;
    while chars.len() - start > width {
        let window = &chars[start..start + width + 1];
        let cut = window[..=width]
            .iter()
            .rposition(|&c| c == ' ' || c == '/')
            .filter(|&i| i > 0)
            .map(|i| i + 1)
            .unwrap_or(width)
            .min(width);
        let line: String = chars[start..start + cut].iter().collect();
        lines.push(line.trim_end().to_string());
        start += cut;
        while start < chars.len() && chars[start] == ' ' {
            start += 1;
        }
    }
    lines.push(chars[start..].iter().collect());
    lines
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
    fn test_wrap_value_keeps_everything() {
        assert_eq!(wrap_value("abc", 5), vec!["abc"]);
        assert_eq!(
            wrap_value("register (Railsback until a profile is loaded)", 20),
            vec!["register (Railsback", "until a profile is", "loaded)"]
        );
        assert_eq!(
            wrap_value("~/pianito-field/pianometer/retouche-5c.csv", 20),
            vec!["~/pianito-field/", "pianometer/", "retouche-5c.csv"]
        );
        assert_eq!(wrap_value("abcdefghij", 4), vec!["abcd", "efgh", "ij"]);
    }

    #[test]
    fn test_long_value_is_wrapped_not_cut() {
        let rows = vec![(
            "Stretch",
            "--stretch",
            "register (Railsback until a profile is loaded)".to_string(),
        )];
        // Narrow terminal: the value column is only a few characters wide.
        let rendered = render_to_string(&rows, 60, 24);
        assert!(rendered.contains("register"), "{}", rendered);
        assert!(rendered.contains("loaded)"), "{}", rendered);
        assert!(rendered.contains("[Esc] Close"), "{}", rendered);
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
