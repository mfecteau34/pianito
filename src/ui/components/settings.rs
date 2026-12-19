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
pub const KEY_HINT: &str = " [O] Options  [?] Help ";

/// Under the options: which pianito this is.
pub const VERSION_LINE: &str = concat!("pianito ", env!("CARGO_PKG_VERSION"));

/// Overlay open/closed state. `o` opens it from anywhere; while open, only
/// `o` or `Esc` closes it, and every key is consumed so nothing reaches the
/// screen underneath.
#[derive(Debug, Default)]
pub struct SettingsOverlay {
    open: bool,
    /// During a session: which of the options that can still change is
    /// selected (an index into [`SESSION_EDITABLE`]).
    selected: usize,
}

/// The options that can still change during a session, in the overlay's
/// order: they don't touch the targets or how the session unfolds. The
/// others are locked until the menu.
pub const SESSION_EDITABLE: [&str; 6] = [
    "Tolerance",
    "Touch-up threshold",
    "Unisons",
    "Verify note",
    "Keep recordings",
    "Lock beep",
];

impl SettingsOverlay {
    /// Create a new, closed overlay.
    pub fn new() -> Self {
        Self {
            open: false,
            selected: 0,
        }
    }

    /// During a session: the selected option's label.
    pub fn selected(&self) -> &'static str {
        SESSION_EDITABLE[self.selected % SESSION_EDITABLE.len()]
    }

    /// During a session: select the next (`down`) or previous option that
    /// can still change.
    pub fn move_selection(&mut self, down: bool) {
        let n = SESSION_EDITABLE.len();
        self.selected = if down {
            (self.selected + 1) % n
        } else {
            (self.selected + n - 1) % n
        };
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
            self.selected = 0;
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
    /// Opened during a session: only [`SESSION_EDITABLE`] can change here.
    in_session: bool,
    /// During a session: the selected option.
    selected: Option<&'static str>,
    /// The audio input's level and background noise (dBFS), drawn on the
    /// "Audio input" row.
    level_db: Option<f32>,
    noise_db: Option<f32>,
}

impl<'a> SettingsView<'a> {
    /// View over `rows`, drawn in order.
    pub fn new(rows: &'a [SettingsRow]) -> Self {
        Self {
            rows,
            in_session: false,
            selected: None,
            level_db: None,
            noise_db: None,
        }
    }

    /// The audio input's current `level` and background `noise` (dBFS),
    /// shown as a level meter on the "Audio input" row.
    pub fn input_meter(mut self, level: Option<f32>, noise: Option<f32>) -> Self {
        self.level_db = level;
        self.noise_db = noise;
        self
    }

    /// Opened during a session (profiling, tuning...): the footer says
    /// where they are changed.
    pub fn in_session(mut self, in_session: bool) -> Self {
        self.in_session = in_session;
        self
    }

    /// During a session: the option selected for a change.
    pub fn selected(mut self, label: &'static str) -> Self {
        self.selected = Some(label);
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
const SESSION_FOOTER: &str = "[Up/Down] Choose  [Left/Right] Change (saved in the tuning file)  [O] or [Esc] Close. Greyed options are locked during a session: change them from the menu (O).";

/// The row the level meter is drawn on.
const METER_ROW: &str = "Audio input";
/// Cells in the level meter's bar.
const METER_BAR: usize = 16;
/// Horizontal eighth blocks, for the bar's last, partly filled cell.
const EIGHTHS: [char; 8] = ['▏', '▎', '▍', '▌', '▋', '▊', '▉', '█'];

/// The level meter: a bar filling left to right from -60 dB to 0 dB, the
/// level in dB, then (`with_noise`) the background noise. Green, yellow
/// from -12 dB (loud), red from -3 dB (about to clip).
pub(crate) fn meter_spans(level: f32, noise: Option<f32>, with_noise: bool) -> Vec<Span<'static>> {
    let floor = crate::audio::level::FLOOR_DB;
    let fill = ((level - floor) / -floor).clamp(0.0, 1.0) * METER_BAR as f32;
    let full = fill.floor() as usize;
    let mut bar: String = "█".repeat(full);
    if full < METER_BAR {
        let eighths = ((fill - full as f32) * 8.0) as usize;
        if eighths > 0 {
            bar.push(EIGHTHS[eighths - 1]);
        }
    }
    let empty = METER_BAR - bar.chars().count();
    let style = if level >= -3.0 {
        Theme::out_of_tune()
    } else if level >= -12.0 {
        Theme::warning()
    } else {
        Theme::in_tune()
    };
    let mut spans = vec![
        Span::styled("▕", Theme::muted()),
        Span::styled(bar, style),
        Span::styled(" ".repeat(empty), Theme::muted()),
        Span::styled("▏", Theme::muted()),
        Span::raw(format!("{:>4.0} dB", level)),
    ];
    if let (true, Some(noise)) = (with_noise, noise) {
        spans.push(Span::styled(
            format!("  noise {:.0} dB", noise),
            Theme::muted(),
        ));
    }
    spans
}

pub(crate) fn spans_width(spans: &[Span]) -> usize {
    spans.iter().map(|s| s.width()).sum()
}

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
            Span::styled(format!("{:<LABEL_WIDTH$}", "Option"), Theme::muted()),
            Span::styled(
                format!("{:<SOURCE_WIDTH$}", "Flag / source"),
                Theme::muted(),
            ),
            Span::styled("Value", Theme::muted()),
        ])];
        for (label, source, value) in self.rows {
            let parts = wrap_value(value, value_width);
            // The level meter: right of the value when both fit, else on
            // its own line under it (without the noise if need be).
            let meter = match self.level_db {
                Some(level) if *label == METER_ROW => Some(level),
                _ => None,
            };
            let mut beside: Option<Vec<Span>> = None;
            let mut below: Option<Vec<Span>> = None;
            if let Some(level) = meter {
                let full = meter_spans(level, self.noise_db, true);
                let first = parts[0].chars().count();
                if parts.len() == 1 && first + 2 + spans_width(&full) <= value_width {
                    let pad = value_width - first - spans_width(&full);
                    let mut spans = vec![Span::raw(" ".repeat(pad))];
                    spans.extend(full);
                    beside = Some(spans);
                } else if spans_width(&full) <= value_width {
                    below = Some(full);
                } else {
                    let short = meter_spans(level, None, false);
                    if spans_width(&short) <= value_width {
                        below = Some(short);
                    }
                }
            }
            // During a session the options that can still change stand
            // out (the selected one marked); the locked ones are greyed.
            let editable = SESSION_EDITABLE.contains(label);
            let locked = self.in_session && !editable && *label != METER_ROW;
            let chosen = self.in_session && self.selected == Some(*label);
            let label_style = if chosen {
                Theme::selected()
            } else if locked {
                Theme::muted()
            } else {
                Theme::accent()
            };
            let value_style = if locked {
                Theme::muted()
            } else {
                ratatui::style::Style::default()
            };
            let shown = if self.in_session && editable {
                format!("{}{}", if chosen { "▶ " } else { "  " }, label)
            } else if self.in_session {
                format!("  {}", label)
            } else {
                label.to_string()
            };
            for (i, part) in parts.into_iter().enumerate() {
                lines.push(if i == 0 {
                    let mut spans = vec![
                        Span::styled(format!("{:<LABEL_WIDTH$}", shown), label_style),
                        Span::styled(format!("{:<SOURCE_WIDTH$}", source), Theme::muted()),
                        Span::styled(part, value_style),
                    ];
                    spans.extend(beside.take().unwrap_or_default());
                    Line::from(spans)
                } else {
                    Line::from(vec![Span::raw(indent.clone()), Span::raw(part)])
                });
            }
            if let Some(spans) = below {
                let mut line = vec![Span::raw(indent.clone())];
                line.extend(spans);
                lines.push(Line::from(line));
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
            .chain(std::iter::once(Line::from(Span::styled(
                VERSION_LINE,
                Theme::muted(),
            ))))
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
            .title(" Options ")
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

    fn render_meter(width: u16, level: f32) -> String {
        let rows = vec![(
            "Audio input",
            "system default",
            "H1essential @ 48000 Hz".to_string(),
        )];
        let area = Rect::new(0, 0, width, 12);
        let mut buf = Buffer::empty(area);
        SettingsView::new(&rows)
            .input_meter(Some(level), Some(-52.0))
            .render(area, &mut buf);
        (0..12)
            .map(|y| {
                (0..width)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn test_meter_fills_left_to_right() {
        let bar = |level: f32| -> String { meter_spans(level, None, false)[1].content.to_string() };
        assert_eq!(bar(-60.0), "");
        assert_eq!(bar(0.0), "█".repeat(METER_BAR));
        // Half way: -30 dB fills 8 of the 16 cells.
        assert_eq!(bar(-30.0), "█".repeat(8));
        // A partly filled last cell: -28 dB is 8.53 cells, half of the ninth.
        assert_eq!(bar(-28.0), format!("{}▌", "█".repeat(8)));
        // The bar keeps its width, filled or not.
        for level in [-60.0, -41.3, -28.0, 0.0] {
            assert_eq!(
                spans_width(&meter_spans(level, None, false)),
                2 + METER_BAR + 7
            );
        }
    }

    #[test]
    fn test_meter_colour_warns_before_clipping() {
        let style = |level: f32| meter_spans(level, None, false)[1].style;
        assert_eq!(style(-30.0), Theme::in_tune());
        assert_eq!(style(-8.0), Theme::warning());
        assert_eq!(style(-1.0), Theme::out_of_tune());
    }

    #[test]
    fn test_meter_beside_the_input_on_a_wide_terminal() {
        let text = render_meter(120, -18.0);
        let row = text
            .lines()
            .find(|l| l.contains("H1essential"))
            .expect("input row");
        assert!(row.contains("-18 dB"), "{text}");
        assert!(row.contains("noise -52 dB"), "{text}");
    }

    #[test]
    fn test_meter_under_the_input_when_narrow() {
        let text = render_meter(80, -18.0);
        let row = text.lines().find(|l| l.contains("H1essential")).unwrap();
        assert!(!row.contains("dB"), "{text}");
        let next = text
            .lines()
            .skip_while(|l| !l.contains("H1essential"))
            .nth(1)
            .unwrap();
        assert!(next.contains("-18 dB"), "{text}");
        assert!(next.contains("noise -52 dB"), "{text}");
        // Narrower still: the noise goes first, the input's name is never cut.
        let text = render_meter(64, -18.0);
        assert!(text.contains("H1essential @ 48000 Hz"), "{text}");
        assert!(text.contains("-18 dB"), "{text}");
        assert!(!text.contains("noise"), "{text}");
    }

    #[test]
    fn test_no_meter_on_other_rows_or_before_a_read() {
        let rows = vec![("Stretch", "--stretch", "register".to_string())];
        let area = Rect::new(0, 0, 120, 10);
        let mut buf = Buffer::empty(area);
        SettingsView::new(&rows)
            .input_meter(Some(-18.0), Some(-52.0))
            .render(area, &mut buf);
        let text: String = (0..10)
            .flat_map(|y| (0..120).map(move |x| (x, y)))
            .map(|(x, y)| buf[(x, y)].symbol().to_string())
            .collect();
        assert!(!text.contains("dB"));
        assert!(!render_to_string(
            &[("Audio input", "system default", "H1".to_string())],
            120,
            10
        )
        .contains("dB"));
    }

    #[test]
    fn test_view_renders_rows_and_footer() {
        let rows = vec![
            ("A4 reference", "--a4", "440.0 Hz".to_string()),
            ("Stretch", "--stretch", "register".to_string()),
        ];
        let rendered = render_to_string(&rows, 80, 24);
        assert!(rendered.contains("Options"));
        assert!(rendered.contains("A4 reference"));
        assert!(rendered.contains("440.0 Hz"));
        assert!(rendered.contains("register"));
        assert!(rendered.contains("--stretch"));
        assert!(rendered.contains("[O] or [Esc] Close"));
        assert!(rendered.contains("pianito 0.5.0"), "{rendered}");
    }
}
