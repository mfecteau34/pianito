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
    /// Measure all 88 keys and save the piano's profile; tunes nothing.
    Profile,
    /// Tune the notes farthest from their targets first, in the order the
    /// profile gives (the session's mode is `TuningMode::Profile`).
    WorstFirst,
    /// "Verify note" on every key, one after the other: where each string
    /// and unison stands; tunes nothing (see [`crate::tuning::tour`]).
    Check,
}

impl SelectedMode {
    /// Every entry, in menu order.
    /// Workflow order: measure the piano, tune its worst notes, a full
    /// pass at a fixed A4, then the maintenance pass at the piano's own
    /// pitch.
    pub const ALL: [SelectedMode; 5] = [
        SelectedMode::Profile,
        SelectedMode::Check,
        SelectedMode::WorstFirst,
        SelectedMode::ConcertPitch,
        SelectedMode::QuickTune,
    ];

    /// Get the mode title. `a4` is the configured reference (`--a4`).
    pub fn title(&self, a4: f32) -> String {
        match self {
            Self::QuickTune => "Quick Tune".to_string(),
            // "Concert pitch" is A4 = 440 Hz by definition (ISO 16); any
            // other reference gets a name that doesn't claim it.
            Self::ConcertPitch if is_concert_pitch(a4) => "Concert Pitch (A4 = 440 Hz)".to_string(),
            Self::ConcertPitch => format!("Fixed Pitch (A4 = {})", format_hz(a4)),
            Self::Profile => "Profile Piano".to_string(),
            Self::WorstFirst => "Worst Notes First".to_string(),
            Self::Check => "Check Piano".to_string(),
        }
    }

    /// Get the mode description. `a4` is the configured reference;
    /// `has_profile` whether a profile is loaded (Worst Notes First needs
    /// one).
    pub fn description(&self, a4: f32, has_profile: bool) -> String {
        match self {
            Self::QuickTune => "Calibrate to the piano's current pitch center, then tune all strings relative to that. Best for regular maintenance.".to_string(),
            Self::ConcertPitch if is_concert_pitch(a4) => "Tune all strings to standard concert pitch (A4 = 440 Hz). Use for pianos that are already close to pitch.".to_string(),
            Self::ConcertPitch => format!(
                "Tune all strings to A4 = {} (set by --a4; concert pitch is 440 Hz). Use for pianos already close to that pitch.",
                format_hz(a4)
            ),
            Self::Profile => "Play all 88 keys (A0→C8) to measure each string and save the piano's profile. Nothing is tuned: pick Worst Notes First afterwards.".to_string(),
            Self::WorstFirst if has_profile => "Tune the notes farthest from their targets first, in the order the saved profile gives, while preserving the temperament octave.".to_string(),
            Self::WorstFirst => NEEDS_PROFILE.to_string(),
            Self::Check => "Verify every key, as Verify note does: each string alone, then the unison, against its target. Says which notes to touch up and keeps each note's unison compromise. Nothing is tuned; stop any time, it resumes where it stopped.".to_string(),
        }
    }

    /// One-line description, for a menu too short for [`Self::description`].
    pub fn short_description(&self, a4: f32, has_profile: bool) -> String {
        match self {
            // On the title's line when the menu is short: each fits there
            // at 80 columns.
            Self::QuickTune => "Calibrate to the piano's pitch, then tune to it.".to_string(),
            Self::ConcertPitch => format!("Tune all strings to A4 = {}.", format_hz(a4)),
            Self::Profile => "Measure all 88 keys for the targets. Tunes nothing.".to_string(),
            Self::WorstFirst if has_profile => {
                "The farthest-off notes first, from the profile.".to_string()
            }
            Self::WorstFirst => "Needs a profile: run Profile Piano first.".to_string(),
            Self::Check => "Verify every key, string by string. Tunes nothing.".to_string(),
        }
    }
}

/// Worst Notes First's description while no profile is loaded.
const NEEDS_PROFILE: &str = "Needs a profile: run Profile Piano first (or start with --profile).";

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
            // Check Piano tunes nothing; its targets are the fixed A4's.
            SelectedMode::ConcertPitch | SelectedMode::Check => TuningMode::Concert,
            // Profile only measures; the session Worst Notes First starts
            // is a Profile-mode session (ordered by the profile).
            SelectedMode::Profile | SelectedMode::WorstFirst => TuningMode::Profile,
        }
    }
}

/// A menu entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Entry {
    /// "Resume tuning".
    ResumeTuning,
    /// "Resume profiling".
    ResumeProfiling,
    /// "Review profile" (after Profile Piano).
    ReviewProfile,
    /// A mode.
    Mode(SelectedMode),
}

/// Mode selection screen.
pub struct ModeSelectScreen {
    /// The mode last selected (the selection when `focus` is `None`).
    selected: SelectedMode,
    /// A resume entry selected instead of a mode.
    focus: Option<Entry>,
    /// Configured A4 reference, shown in the Concert Pitch entry.
    a4: f32,
    /// One-line summary of the open tuning file's unfinished tuning: adds
    /// a "Resume tuning" entry at the top of the menu.
    resume: Option<String>,
    /// One-line summary of a profiling stopped midway: adds a "Resume
    /// profiling" entry (after "Resume tuning").
    resume_profiling: Option<String>,
    /// Name of the open tuning file, shown in the title.
    file_name: Option<String>,
    /// Whether a profile is loaded (Worst Notes First's description).
    has_profile: bool,
    /// The loaded profile's name: adds "Review profile" after Profile
    /// Piano.
    review_profile: Option<String>,
    /// `D` was pressed on a resume entry: its box asks to confirm.
    confirm_dismiss: bool,
}

impl ModeSelectScreen {
    /// Create a new mode select screen.
    pub fn new() -> Self {
        Self {
            selected: SelectedMode::default(),
            a4: 440.0,
            focus: None,
            resume: None,
            resume_profiling: None,
            file_name: None,
            has_profile: false,
            review_profile: None,
            confirm_dismiss: false,
        }
    }

    /// `D`: on a resume entry, ask to remove it from the menu (its box
    /// asks to confirm). Returns whether it asks.
    pub fn ask_dismiss(&mut self) -> bool {
        self.confirm_dismiss =
            matches!(self.focused(), Entry::ResumeTuning | Entry::ResumeProfiling);
        self.confirm_dismiss
    }

    /// Whether a resume entry's box asks to confirm its removal.
    pub fn is_confirming_dismiss(&self) -> bool {
        self.confirm_dismiss
    }

    /// The removal was answered (or the selection moved).
    pub fn end_dismiss(&mut self) {
        self.confirm_dismiss = false;
    }

    /// Whether a profile is loaded, for Worst Notes First's description.
    pub fn set_has_profile(&mut self, has_profile: bool) {
        self.has_profile = has_profile;
    }

    /// Offer "Review profile" for the loaded profile named `name`, or
    /// withdraw it (`None`).
    pub fn set_review_profile(&mut self, name: Option<String>) {
        self.review_profile = name;
    }

    /// Whether "Review profile" is the selected entry.
    pub fn is_review_profile_selected(&self) -> bool {
        self.focused() == Entry::ReviewProfile
    }

    /// Whether "Resume tuning" is offered (a tuning is in progress).
    pub fn has_resume(&self) -> bool {
        self.resume.is_some()
    }

    /// Offer (`Some(summary)`) or withdraw the "Resume tuning" entry. When
    /// offered it is preselected: it is what an unfinished tuning wants.
    pub fn set_resume(&mut self, resume: Option<String>) {
        self.resume = resume;
        if self.resume.is_some() {
            self.focus = Some(Entry::ResumeTuning);
        }
    }

    /// Whether "Resume tuning" is the selected entry.
    pub fn is_resume_selected(&self) -> bool {
        self.focused() == Entry::ResumeTuning
    }

    /// Offer (`Some(summary)`) or withdraw the "Resume profiling" entry
    /// (not selected: see [`Self::select_resume_profiling`]).
    pub fn set_resume_profiling(&mut self, summary: Option<String>) {
        self.resume_profiling = summary;
    }

    /// Select "Resume profiling", if offered.
    pub fn select_resume_profiling(&mut self) {
        if self.resume_profiling.is_some() {
            self.focus = Some(Entry::ResumeProfiling);
        }
    }

    /// Whether "Resume profiling" is the selected entry.
    pub fn is_resume_profiling_selected(&self) -> bool {
        self.focused() == Entry::ResumeProfiling
    }

    /// The entries, in order: the resumes offered, then the modes.
    fn entries(&self) -> Vec<Entry> {
        let mut entries = Vec::new();
        if self.resume.is_some() {
            entries.push(Entry::ResumeTuning);
        }
        if self.resume_profiling.is_some() {
            entries.push(Entry::ResumeProfiling);
        }
        for mode in SelectedMode::ALL {
            entries.push(Entry::Mode(mode));
            if mode == SelectedMode::Profile && self.review_profile.is_some() {
                entries.push(Entry::ReviewProfile);
            }
        }
        entries
    }

    /// The selected entry.
    fn focused(&self) -> Entry {
        match self.focus {
            Some(entry) if self.entries().contains(&entry) => entry,
            _ => Entry::Mode(self.selected),
        }
    }

    /// Move the selection by `step` entries (wrapping).
    fn move_by(&mut self, step: isize) {
        self.confirm_dismiss = false;
        let entries = self.entries();
        let n = entries.len() as isize;
        let i = entries
            .iter()
            .position(|&e| e == self.focused())
            .unwrap_or(0) as isize;
        match entries[(i + step).rem_euclid(n) as usize] {
            Entry::Mode(mode) => {
                self.selected = mode;
                self.focus = None;
            }
            other => self.focus = Some(other),
        }
    }

    /// Name of the open tuning file, for the title.
    pub fn set_file_name(&mut self, name: Option<String>) {
        self.file_name = name;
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
        self.focus = None;
    }

    /// Select the next entry (the resumes, when offered, sit before the
    /// first mode; the list wraps).
    pub fn next(&mut self) {
        self.move_by(1);
    }

    /// Select the previous entry.
    pub fn prev(&mut self) {
        self.move_by(-1);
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
            .title(match &self.file_name {
                Some(name) => format!(" pianito - {} ", name),
                None => " pianito - Piano Tuner ".to_string(),
            })
            .title_style(Theme::title());

        let inner = block.inner(area);
        block.render(area, buf);

        if inner.height < 10 || inner.width < 40 {
            let msg = "Terminal too small";
            buf.set_string(inner.x, inner.y, msg, Theme::warning());
            return;
        }

        // Entries: "Resume tuning" first when offered, then the modes.
        // Each: title, description, one-line description, selected.
        let mut entries: Vec<(String, String, String, bool)> = Vec::new();
        // A resume entry's own key, on its box's bottom border when it is
        // selected: removing it from the menu (asked to confirm).
        let confirming = self.confirm_dismiss;
        let resume_box = |what: &str, summary: String, selected: bool| {
            if selected && confirming {
                let ask = format!(
                    "Remove this {what} from the menu? Its file and notes are kept; it just won't be offered here again. [Y] Remove  [N] Keep"
                );
                (ask.clone(), ask)
            } else {
                (summary.clone(), summary)
            }
        };
        let focused = self.focused();
        for entry in self.entries() {
            let selected = entry == focused;
            entries.push(match entry {
                Entry::ResumeTuning => {
                    let summary = self.resume.clone().unwrap_or_default();
                    let (long, short) = resume_box("session", summary, selected);
                    ("Resume tuning".to_string(), long, short, selected)
                }
                Entry::ResumeProfiling => {
                    let summary = self.resume_profiling.clone().unwrap_or_default();
                    let (long, short) = resume_box("profiling", summary, selected);
                    ("Resume profiling".to_string(), long, short, selected)
                }
                Entry::ReviewProfile => {
                    let name = self.review_profile.clone().unwrap_or_default();
                    (
                        "Review profile".to_string(),
                        format!(
                            "Profile \"{}\": see and change the A4, the targets (stretch mode or curve) and its name, with what each choice asks of the strings.",
                            name
                        ),
                        format!("\"{}\": A4, targets and name, with their effect.", name),
                        selected,
                    )
                }
                Entry::Mode(mode) => (
                    mode.title(self.a4),
                    mode.description(self.a4, self.has_profile),
                    mode.short_description(self.a4, self.has_profile),
                    selected,
                ),
            });
        }
        let n = entries.len() as u16;

        // Layout: title, mode options, help text. The roomiest that fits:
        // two description lines and a gap between boxes, then no gap, then
        // one description line.
        // Title (1 row) and help (1 row) around the options.
        let available = inner.height.saturating_sub(2);
        let (option_height, gap, spacer) = [
            (5u16, 1u16, 1u16),
            (5, 0, 1),
            (5, 0, 0),
            (4, 1, 1),
            (4, 0, 0),
            // Title and short description on one line.
            (3, 0, 0),
            // Every entry offered (resumes, review, six modes): one row
            // each, no box.
            (1, 0, 0),
        ]
        .into_iter()
        .find(|&(h, g, s)| n * h + (n - 1) * g + s <= available)
        .unwrap_or((1, 0, 0));
        // Still too many entries: the "Select Tuning Mode" line goes.
        let title_height = u16::from(n * option_height <= available);
        let chunks = Layout::vertical([
            Constraint::Length(title_height), // Title
            Constraint::Length(spacer),       // Spacer
            Constraint::Min(4),               // Mode options
            Constraint::Length(1),            // Help text
        ])
        .split(inner);

        // Title
        let title = Paragraph::new("Select Tuning Mode")
            .style(Theme::title())
            .alignment(Alignment::Center);
        title.render(chunks[0], buf);

        let options_area = chunks[2];
        let resumes = self
            .entries()
            .iter()
            .filter(|e| matches!(e, Entry::ResumeTuning | Entry::ResumeProfiling))
            .count();
        for (i, (title, description, short, is_selected)) in entries.iter().enumerate() {
            let y_offset = i as u16 * (option_height + gap);
            if y_offset + option_height > options_area.height {
                break;
            }
            let option_area = Rect {
                x: options_area.x + 2,
                y: options_area.y + y_offset,
                width: options_area.width.saturating_sub(4),
                height: option_height,
            };
            if option_height == 1 {
                let (style, prefix) = if *is_selected {
                    (Theme::selected(), "▶ ")
                } else {
                    (Style::default(), "  ")
                };
                let head = format!("{prefix}{title}");
                buf.set_string(
                    option_area.x,
                    option_area.y,
                    &head,
                    style.add_modifier(Modifier::BOLD),
                );
                let used = head.chars().count() + 3;
                let width = (option_area.width as usize).saturating_sub(used);
                if let Some(line) = wrap_words(short, width, 1).first() {
                    buf.set_string(
                        option_area.x + used as u16,
                        option_area.y,
                        line,
                        Theme::muted(),
                    );
                }
                continue;
            }
            let bottom = match (i < resumes && *is_selected, confirming) {
                (true, true) => Some("[Y] Remove  [N] Keep"),
                (true, false) => Some("[D] Remove from the menu"),
                _ => None,
            };
            render_mode_option(
                title,
                description,
                short,
                *is_selected,
                bottom,
                option_area,
                buf,
            );
        }

        // Help text at bottom
        let help_text = if self.file_name.is_some() {
            format!(
                "{} Navigate  {} Select  [Esc] Tuning files  {} Quit",
                Shortcuts::ARROWS,
                Shortcuts::ENTER,
                Shortcuts::QUIT
            )
        } else {
            format!(
                "{} Navigate  {} Select  {} Quit",
                Shortcuts::ARROWS,
                Shortcuts::ENTER,
                Shortcuts::QUIT
            )
        };
        let help = Paragraph::new(help_text)
            .style(Theme::muted())
            .alignment(Alignment::Center);
        help.render(chunks[3], buf);
    }
}

fn render_mode_option(
    title: &str,
    description: &str,
    short: &str,
    is_selected: bool,
    bottom: Option<&str>,
    area: Rect,
    buf: &mut Buffer,
) {
    let (border_style, title_style) = if is_selected {
        (Theme::selected(), Theme::selected())
    } else {
        (Theme::muted(), Style::default())
    };

    let prefix = if is_selected { "▶ " } else { "  " };

    let mut block = Block::default()
        .borders(Borders::ALL)
        .border_style(border_style);
    if let Some(keys) = bottom {
        block = block.title_bottom(
            ratatui::text::Line::from(ratatui::text::Span::styled(
                format!(" {keys} "),
                Theme::selected(),
            ))
            .right_aligned(),
        );
    }

    let inner = block.inner(area);
    block.render(area, buf);

    if inner.height < 1 {
        return;
    }

    // Title line
    let title_line = format!("{}{}", prefix, title);
    buf.set_string(
        inner.x,
        inner.y,
        &title_line,
        title_style.add_modifier(Modifier::BOLD),
    );
    // One row only: the short description after the title.
    if inner.height == 1 {
        let used = title_line.chars().count() + 3;
        let width = (inner.width as usize).saturating_sub(used);
        if width > 4 {
            if let Some(line) = wrap_words(short, width, 1).first() {
                buf.set_string(inner.x + used as u16, inner.y, line, Theme::muted());
            }
        }
        return;
    }

    // Description, word-wrapped over the lines left under the title; the
    // one-line version when it doesn't fit, cut with "…" only if even that
    // can't.
    if inner.height >= 2 && inner.width > 4 {
        let width = inner.width.saturating_sub(2) as usize;
        let max_lines = inner.height.saturating_sub(1) as usize;
        let text = if wrap_words(description, width, usize::MAX).len() <= max_lines {
            description
        } else {
            short
        };
        for (i, line) in wrap_words(text, width, max_lines).iter().enumerate() {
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
        // Five modes: the one-line descriptions, whole.
        for ending in [
            "then tune to it.",
            "A4 = 440 Hz.",
            "Tunes nothing.",
            "Profile Piano first",
            "string by string.",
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
        let description = SelectedMode::ConcertPitch.description(439.5, false);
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
    fn test_both_resumes_fit_and_navigate() {
        let mut screen = ModeSelectScreen::new();
        screen.set_resume(Some("Concert Pitch, note C5, 30/88 done".into()));
        screen.set_resume_profiling(Some("Moitié: 10/88 measured, continues at G1.".into()));
        assert!(screen.is_resume_selected(), "resume tuning first");
        screen.next();
        assert!(screen.is_resume_profiling_selected());
        screen.next();
        assert_eq!(screen.selected(), SelectedMode::ALL[0]);
        assert!(!screen.is_resume_profiling_selected());
        screen.prev();
        assert!(screen.is_resume_profiling_selected());
        screen.select_resume_profiling();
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
            .join("\n");
        for entry in [
            "Resume tuning",
            "Resume profiling",
            "Profile Piano",
            "Quick Tune",
        ] {
            assert!(text.contains(entry), "{entry} missing:\n{text}");
        }
        screen.set_resume_profiling(None);
        assert!(!screen.is_resume_profiling_selected(), "withdrawn");
    }

    #[test]
    fn test_review_profile_follows_profile_piano_and_all_seven_fit() {
        let mut screen = ModeSelectScreen::new();
        screen.select(SelectedMode::Profile);
        screen.next();
        assert!(!screen.is_review_profile_selected(), "not offered");
        screen.set_review_profile(Some("Une corde".into()));
        screen.select(SelectedMode::Profile);
        screen.next();
        assert!(screen.is_review_profile_selected());
        screen.next();
        assert_eq!(screen.selected(), SelectedMode::Check);

        screen.set_resume(Some("Concert Pitch, note C5, 30/88 done".into()));
        screen.set_resume_profiling(Some("Moitié: 10/88 measured, continues at G1.".into()));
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
            .join("\n");
        for entry in [
            "Resume tuning",
            "Resume profiling",
            "Profile Piano",
            "Review profile",
            "Worst Notes First",
            "Quick Tune",
            "[Enter] Select",
        ] {
            assert!(text.contains(entry), "{entry} missing:\n{text}");
        }
    }

    #[test]
    fn test_resume_entry_is_preselected_and_navigable() {
        let mut screen = ModeSelectScreen::new();
        screen.set_resume(Some("Concert, 12/88 done".into()));
        assert!(screen.is_resume_selected());
        screen.next();
        assert!(!screen.is_resume_selected());
        assert_eq!(screen.selected(), SelectedMode::Profile, "first mode");
        screen.next();
        assert_eq!(screen.selected(), SelectedMode::Check);
        screen.prev();
        screen.prev();
        assert!(screen.is_resume_selected());
        screen.prev();
        assert_eq!(screen.selected(), SelectedMode::QuickTune, "last mode");
        screen.next();
        assert!(screen.is_resume_selected(), "last entry wraps to resume");
        screen.set_resume(None);
        assert!(!screen.is_resume_selected());
        screen.select(SelectedMode::Profile);
        screen.prev();
        assert_eq!(
            screen.selected(),
            SelectedMode::QuickTune,
            "no resume: wraps"
        );
        screen.next();
        assert_eq!(screen.selected(), SelectedMode::Profile);
    }

    #[test]
    fn test_five_entries_fit_at_80x24_without_cutting_text() {
        let mut screen = ModeSelectScreen::new();
        screen.set_has_profile(true);
        screen.set_resume(Some("Concert Pitch, note C5, 30/88 done".into()));
        screen.set_file_name(Some("Étude salon".into()));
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
        assert!(text.contains("Étude salon"), "{text}");
        assert!(
            text.contains("Resume tuning") && text.contains("30/88 done"),
            "{text}"
        );
        assert!(text.contains("Tunes nothing."), "{text}");
        assert!(text.contains("from the profile."), "{text}");
        assert!(text.contains("Check Piano"), "{text}");
        assert!(text.contains("[Esc] Tuning files"), "{text}");
        assert!(!text.contains('…'), "{text}");
    }

    #[test]
    fn test_selected_mode_maps_to_tuning_mode() {
        assert_eq!(TuningMode::from(SelectedMode::QuickTune), TuningMode::Quick);
        assert_eq!(
            TuningMode::from(SelectedMode::ConcertPitch),
            TuningMode::Concert
        );
        assert_eq!(TuningMode::from(SelectedMode::Profile), TuningMode::Profile);
        assert_eq!(
            TuningMode::from(SelectedMode::WorstFirst),
            TuningMode::Profile
        );
    }

    #[test]
    fn test_worst_first_says_when_it_needs_a_profile() {
        let without = SelectedMode::WorstFirst.description(440.0, false);
        assert!(without.contains("run Profile Piano first"), "{without}");
        let with = SelectedMode::WorstFirst.description(440.0, true);
        assert!(with.contains("farthest from their targets"), "{with}");
    }
}
