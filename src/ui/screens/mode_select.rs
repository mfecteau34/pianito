//! Mode selection screen.

use ratatui::{
    buffer::Buffer,
    layout::{Alignment, Constraint, Layout, Rect},
    style::{Modifier, Style},
    widgets::{Block, Borders, Paragraph, Widget},
};

use crate::tuning::session::TuningMode;
use crate::ui::theme::{Shortcuts, Theme};

/// Selected tuning mode.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SelectedMode {
    #[default]
    QuickTune,
    ConcertPitch,
    Profile,
}

impl SelectedMode {
    /// Get the mode title. `a4` is the configured reference (`--a4`).
    pub fn title(&self, a4: f32) -> String {
        match self {
            Self::QuickTune => "Quick Tune".to_string(),
            // "Concert pitch" is A4 = 440 Hz by definition (ISO 16); any
            // other reference gets a name that doesn't claim it.
            Self::ConcertPitch if is_concert_pitch(a4) => "Concert Pitch (A4 = 440 Hz)".to_string(),
            Self::ConcertPitch => format!("Fixed Pitch (A4 = {})", format_hz(a4)),
            Self::Profile => "Profile Piano".to_string(),
        }
    }

    /// Get the mode description. `a4` is the configured reference.
    pub fn description(&self, a4: f32) -> String {
        match self {
            Self::QuickTune => "Calibrate to the piano's current pitch center, then tune all strings relative to that. Best for regular maintenance.".to_string(),
            Self::ConcertPitch if is_concert_pitch(a4) => "Tune all strings to standard concert pitch (A4 = 440 Hz). Use for pianos that are already close to pitch.".to_string(),
            Self::ConcertPitch => format!(
                "Tune all strings to A4 = {} (set by --a4; concert pitch is 440 Hz). Use for pianos already close to that pitch.",
                format_hz(a4)
            ),
            Self::Profile => "Play all 88 keys (A0→C8) to measure deviations, then tune worst notes first while preserving the temperament octave.".to_string(),
        }
    }
}

/// Whether `a4` is concert pitch, 440 Hz (to the display's 0.1 Hz).
fn is_concert_pitch(a4: f32) -> bool {
    (a4 - 440.0).abs() < 0.05
}

/// `440 Hz`, or `442.5 Hz` when the reference isn't a whole number.
fn format_hz(hz: f32) -> String {
    if (hz - hz.round()).abs() < 0.05 {
        format!("{:.0} Hz", hz)
    } else {
        format!("{:.1} Hz", hz)
    }
}

impl From<SelectedMode> for TuningMode {
    /// The single source of truth for the selected-mode -> tuning-mode
    /// mapping (previously duplicated verbatim in `start_session` and
    /// `start_tuning`).
    fn from(mode: SelectedMode) -> Self {
        match mode {
            SelectedMode::QuickTune => TuningMode::Quick,
            SelectedMode::ConcertPitch => TuningMode::Concert,
            SelectedMode::Profile => TuningMode::Profile,
        }
    }
}

/// Mode selection screen.
pub struct ModeSelectScreen {
    selected: SelectedMode,
    /// Configured A4 reference, shown in the Concert Pitch entry.
    a4: f32,
}

impl ModeSelectScreen {
    /// Create a new mode select screen.
    pub fn new() -> Self {
        Self {
            selected: SelectedMode::default(),
            a4: 440.0,
        }
    }

    /// Set the A4 reference shown in the Concert Pitch entry.
    pub fn set_a4(&mut self, a4: f32) {
        self.a4 = a4;
    }

    /// Get the currently selected mode.
    pub fn selected(&self) -> SelectedMode {
        self.selected
    }

    /// Preselect a mode (used to honor the configured default mode).
    pub fn select(&mut self, mode: SelectedMode) {
        self.selected = mode;
    }

    /// Select the next mode.
    pub fn next(&mut self) {
        self.selected = match self.selected {
            SelectedMode::QuickTune => SelectedMode::ConcertPitch,
            SelectedMode::ConcertPitch => SelectedMode::Profile,
            SelectedMode::Profile => SelectedMode::QuickTune,
        };
    }

    /// Select the previous mode.
    pub fn prev(&mut self) {
        self.selected = match self.selected {
            SelectedMode::QuickTune => SelectedMode::Profile,
            SelectedMode::ConcertPitch => SelectedMode::QuickTune,
            SelectedMode::Profile => SelectedMode::ConcertPitch,
        };
    }
}

impl Default for ModeSelectScreen {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for &ModeSelectScreen {
    fn render(self, area: Rect, buf: &mut Buffer) {
        // Main container
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Theme::border())
            .title(" pianito - Piano Tuner ")
            .title_style(Theme::title());

        let inner = block.inner(area);
        block.render(area, buf);

        if inner.height < 10 || inner.width < 40 {
            let msg = "Terminal too small";
            buf.set_string(inner.x, inner.y, msg, Theme::warning());
            return;
        }

        // Layout: title area, mode options, help text
        let chunks = Layout::vertical([
            Constraint::Length(1), // Title
            Constraint::Length(1), // Spacer
            Constraint::Min(8),    // Mode options
            Constraint::Length(3), // Help text
        ])
        .split(inner);

        // Title
        let title = Paragraph::new("Select Tuning Mode")
            .style(Theme::title())
            .alignment(Alignment::Center);
        title.render(chunks[0], buf);

        // Mode options
        let modes = [
            SelectedMode::QuickTune,
            SelectedMode::ConcertPitch,
            SelectedMode::Profile,
        ];
        let options_area = chunks[2];
        // Two description lines when the three boxes fit with them (a
        // stock 80x24 terminal does), else one.
        let option_height = if options_area.height >= 3 * 5 + 2 {
            5
        } else {
            4
        };

        for (i, mode) in modes.iter().enumerate() {
            let is_selected = *mode == self.selected;
            let y_offset = i as u16 * (option_height + 1);

            if y_offset + option_height > options_area.height {
                break;
            }

            let option_area = Rect {
                x: options_area.x + 2,
                y: options_area.y + y_offset,
                width: options_area.width.saturating_sub(4),
                height: option_height,
            };

            render_mode_option(*mode, is_selected, self.a4, option_area, buf);
        }

        // Help text at bottom
        let help_text = format!(
            "{} Navigate  {} Select  {} Quit",
            Shortcuts::ARROWS,
            Shortcuts::ENTER,
            Shortcuts::QUIT
        );
        let help = Paragraph::new(help_text)
            .style(Theme::muted())
            .alignment(Alignment::Center);
        help.render(chunks[3], buf);
    }
}

fn render_mode_option(
    mode: SelectedMode,
    is_selected: bool,
    a4: f32,
    area: Rect,
    buf: &mut Buffer,
) {
    let (border_style, title_style) = if is_selected {
        (Theme::selected(), Theme::selected())
    } else {
        (Theme::muted(), Style::default())
    };

    let prefix = if is_selected { "▶ " } else { "  " };

    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(border_style);

    let inner = block.inner(area);
    block.render(area, buf);

    if inner.height < 2 {
        return;
    }

    // Title line
    let title_line = format!("{}{}", prefix, mode.title(a4));
    buf.set_string(
        inner.x,
        inner.y,
        &title_line,
        title_style.add_modifier(Modifier::BOLD),
    );

    // Description, word-wrapped over the lines left under the title; cut
    // with "…" only if even those can't hold it.
    if inner.height >= 2 && inner.width > 4 {
        let width = inner.width.saturating_sub(2) as usize;
        let max_lines = inner.height.saturating_sub(1) as usize;
        for (i, line) in wrap_words(&mode.description(a4), width, max_lines)
            .iter()
            .enumerate()
        {
            buf.set_string(inner.x + 2, inner.y + 1 + i as u16, line, Theme::muted());
        }
    }
}

/// Word-wrap `text` into at most `max_lines` lines of `width` characters.
/// When it doesn't fit, the last line ends with "…".
fn wrap_words(text: &str, width: usize, max_lines: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        let needed = if current.is_empty() {
            word.chars().count()
        } else {
            current.chars().count() + 1 + word.chars().count()
        };
        if needed > width && !current.is_empty() {
            lines.push(std::mem::take(&mut current));
        }
        if !current.is_empty() {
            current.push(' ');
        }
        current.push_str(word);
    }
    if !current.is_empty() {
        lines.push(current);
    }
    if lines.len() > max_lines && max_lines > 0 {
        lines.truncate(max_lines);
        let last = lines.last_mut().expect("max_lines > 0");
        let keep = width.saturating_sub(1).min(last.chars().count());
        *last = last.chars().take(keep).collect::<String>() + "…";
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_wrap_words() {
        assert_eq!(wrap_words("one two three", 7, 3), vec!["one two", "three"]);
        assert_eq!(wrap_words("one two three", 7, 1), vec!["one tw…"]);
    }

    #[test]
    fn test_descriptions_are_not_cut_at_80x24() {
        let screen = ModeSelectScreen::new();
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
            .join(" ");
        let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(!text.contains('…'), "{}", text);
        for ending in [
            "regular maintenance.",
            "close to pitch.",
            "temperament octave.",
        ] {
            assert!(text.contains(ending), "missing {:?} in {}", ending, text);
        }
    }

    #[test]
    fn test_concert_pitch_shows_configured_a4() {
        assert_eq!(
            SelectedMode::ConcertPitch.title(442.0),
            "Fixed Pitch (A4 = 442 Hz)"
        );
        let description = SelectedMode::ConcertPitch.description(439.5);
        assert!(description.contains("A4 = 439.5 Hz"), "{}", description);
        assert!(!description.contains("standard concert pitch"));
        assert_eq!(
            SelectedMode::ConcertPitch.title(432.0),
            "Fixed Pitch (A4 = 432 Hz)"
        );
        assert_eq!(
            SelectedMode::ConcertPitch.title(440.0),
            "Concert Pitch (A4 = 440 Hz)"
        );
    }

    #[test]
    fn test_selected_mode_maps_to_tuning_mode() {
        assert_eq!(TuningMode::from(SelectedMode::QuickTune), TuningMode::Quick);
        assert_eq!(
            TuningMode::from(SelectedMode::ConcertPitch),
            TuningMode::Concert
        );
        assert_eq!(TuningMode::from(SelectedMode::Profile), TuningMode::Profile);
    }
}
