//! After profiling (or from Review profile in the menu): the recommended
//! A4, the targets and the profile's name, shown as settings to confirm.
//!
//! The A4 field starts at the recommendation, the name at the profile's.
//! The targets (a stretch mode, or the tuning file's curve) are changed
//! with ←/→: everything shown - the piano's pitch, the recommendation
//! (followed by the A4 field until it is typed in), what tuning asks of
//! the strings, and the targets by register - is recomputed for them.
//! `Ctrl+S` (or `F2`) uses the values as shown, `Esc` changes nothing.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::Modifier,
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph, Widget, Wrap},
};

use crate::tuning::pitch_advice::{note_name, PitchAdvice};
use crate::tuning::profile::{validate_profile_name, PROFILE_NAME_MAX};
use crate::tuning::stretch::StretchMode;
use crate::tuning::tuning_file::DEFAULT_RAISE_CAP_CENTS;
use crate::ui::screens::file_settings::A4_RANGE;
use crate::ui::screens::files::TextField;
use crate::ui::theme::Theme;

/// Where the targets come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetChoice {
    /// A stretch mode (a curve file, if any, is kept but turned off).
    Stretch(StretchMode),
    /// The tuning file's target curve (turned on).
    Curve,
}

/// One choice of targets, with what it gives for this profile.
#[derive(Debug, Clone)]
pub struct TargetOption {
    /// `None`: the targets in use, not to be changed (no choice offered).
    pub choice: Option<TargetChoice>,
    /// Short name: `register`, `curve retouche-5c.csv`.
    pub label: String,
    /// One line on what it is.
    pub about: String,
    /// The deviations from these targets and the targets' offsets from
    /// equal temperament (cents, A0..C8), or why they can't be had.
    pub fit: Result<(PitchAdvice, Option<Vec<f32>>), String>,
}

/// What a key did.
#[derive(Debug, Clone, PartialEq)]
pub enum A4AdviceAction {
    /// Still editing.
    None,
    /// Use this A4 and these targets, and name the profile `name`.
    Use {
        /// The A4.
        a4: f32,
        /// The profile's name.
        name: String,
        /// The targets chosen (`None`: unchanged).
        targets: Option<TargetChoice>,
    },
    /// Change nothing.
    Keep,
}

/// The fields, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Field {
    Targets,
    A4,
    Name,
}

/// Registers of the "by register" table: (label, first MIDI, last MIDI).
const REGISTERS: [(&str, u8, u8); 7] = [
    ("A0-B1", 21, 35),
    ("C2-B2", 36, 47),
    ("C3-B3", 48, 59),
    ("C4-B4", 60, 71),
    ("C5-B5", 72, 83),
    ("C6-B6", 84, 95),
    ("C7-C8", 96, 108),
];

/// The screen's state.
pub struct A4AdviceScreen {
    options: Vec<TargetOption>,
    /// The option selected, and the one in use when the screen opened.
    target: usize,
    initial_target: usize,
    field: TextField,
    /// Whether the A4 was typed in (it no longer follows the
    /// recommendation of the targets chosen).
    a4_edited: bool,
    /// The profile's name.
    name: TextField,
    focus: Field,
    /// Notes measured in the profile.
    measured: usize,
    /// Pitch-raise cap (cents): notes raised more need pitch-raise sessions.
    raise_cap: f32,
    /// Worst Notes First's touch-up threshold (cents; 0: every note).
    touch_up: f32,
    /// Opened from the menu (Review profile), not after a profiling.
    review: bool,
    /// A tuning in progress will resume with the values chosen.
    tuning_in_progress: bool,
    error: Option<String>,
}

impl A4AdviceScreen {
    /// Screen for `advice` (the targets in use, not to be changed), the
    /// field set to the recommendation (or to the current A4 when there is
    /// none). `measured`: notes in the profile. `name`: the profile's name.
    pub fn new(advice: PitchAdvice, measured: usize, name: &str) -> Self {
        let option = TargetOption {
            choice: None,
            label: "in use".to_string(),
            about: String::new(),
            fit: Ok((advice, None)),
        };
        let mut screen = Self {
            options: vec![option],
            target: 0,
            initial_target: 0,
            field: TextField::new("", false),
            a4_edited: false,
            name: TextField::new(name, false),
            focus: Field::A4,
            measured,
            raise_cap: DEFAULT_RAISE_CAP_CENTS,
            touch_up: 0.0,
            review: false,
            tuning_in_progress: false,
            error: None,
        };
        screen.follow_recommendation();
        screen
    }

    /// With these choices of targets, `selected` (the one in use) first.
    pub fn with_targets(mut self, options: Vec<TargetOption>, selected: usize) -> Self {
        if !options.is_empty() {
            self.options = options;
            self.target = selected.min(self.options.len() - 1);
            self.initial_target = self.target;
            self.follow_recommendation();
        }
        self
    }

    /// With the tuning file's pitch-raise cap (cents).
    pub fn with_raise_cap(mut self, cap: f32) -> Self {
        self.raise_cap = cap;
        self
    }

    /// With Worst Notes First's touch-up threshold (cents; 0: every note):
    /// the list of the farthest notes says how many it would tune.
    pub fn with_touch_up(mut self, cents: f32) -> Self {
        self.touch_up = cents;
        self
    }

    /// Opened from the menu (Review profile): `Esc` goes back unchanged.
    /// `tuning_in_progress`: a tuning will resume with the values chosen.
    /// The A4 field starts at the A4 in use and stays there (it no longer
    /// follows the recommendation): changing it is a choice.
    pub fn for_review(mut self, tuning_in_progress: bool) -> Self {
        self.review = true;
        self.tuning_in_progress = tuning_in_progress;
        self.field = TextField::new(&format_a4(self.reference_a4()), false);
        self.a4_edited = true;
        self
    }

    /// Whether the screen was opened from the menu (Review profile).
    pub fn is_review(&self) -> bool {
        self.review
    }

    /// The selected option.
    fn option(&self) -> &TargetOption {
        &self.options[self.target]
    }

    /// The deviations from the selected targets, if they can be had.
    fn advice(&self) -> Option<&PitchAdvice> {
        self.option().fit.as_ref().ok().map(|(advice, _)| advice)
    }

    /// The recommendation for the selected targets, if any.
    pub fn recommended(&self) -> Option<f32> {
        self.advice().and_then(PitchAdvice::recommended_a4)
    }

    /// The A4 the screen opened with.
    fn reference_a4(&self) -> f32 {
        self.options
            .iter()
            .find_map(|o| o.fit.as_ref().ok())
            .map(|(advice, _)| advice.reference_a4())
            .unwrap_or(440.0)
    }

    /// Set the A4 field to the recommendation (or the current A4), unless
    /// it was typed in.
    fn follow_recommendation(&mut self) {
        if self.a4_edited {
            return;
        }
        let a4 = self.recommended().unwrap_or(self.reference_a4());
        self.field = TextField::new(&format_a4(a4), false);
    }

    /// Show `error` (e.g. a name already taken) and stay.
    pub fn set_error(&mut self, error: String) {
        self.error = Some(error);
        self.focus = Field::Name;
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

    /// Select the next (`forward`) or previous targets.
    fn change_targets(&mut self, forward: bool) {
        let n = self.options.len();
        self.target = if forward {
            (self.target + 1) % n
        } else {
            (self.target + n - 1) % n
        };
        self.error = None;
        self.follow_recommendation();
    }

    /// Feed a key.
    pub fn handle_key(&mut self, key: KeyEvent) -> A4AdviceAction {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if (ctrl && matches!(key.code, KeyCode::Char('s') | KeyCode::Char('S')))
            || key.code == KeyCode::F(2)
        {
            if let Err(e) = &self.option().fit {
                self.error = Some(format!("These targets can't be used: {}", e));
                self.focus = Field::Targets;
                return A4AdviceAction::None;
            }
            let checked = self.value().map_err(|e| (e, Field::A4)).and_then(|a4| {
                validate_profile_name(self.name.text())
                    .map(|name| (a4, name))
                    .map_err(|e| (e, Field::Name))
            });
            return match checked {
                Ok((a4, name)) => A4AdviceAction::Use {
                    a4,
                    name,
                    targets: self.option().choice,
                },
                Err((e, field)) => {
                    self.error = Some(e);
                    self.focus = field;
                    A4AdviceAction::None
                }
            };
        }
        let fields = if self.options.len() > 1 {
            vec![Field::Targets, Field::A4, Field::Name]
        } else {
            vec![Field::A4, Field::Name]
        };
        let at = fields.iter().position(|&f| f == self.focus).unwrap_or(0);
        match key.code {
            KeyCode::Esc => return A4AdviceAction::Keep,
            KeyCode::Down | KeyCode::Tab | KeyCode::Enter => {
                self.focus = fields[(at + 1) % fields.len()];
                return A4AdviceAction::None;
            }
            KeyCode::Up | KeyCode::BackTab => {
                self.focus = fields[(at + fields.len() - 1) % fields.len()];
                return A4AdviceAction::None;
            }
            _ => {}
        }
        match self.focus {
            Field::Targets => match key.code {
                KeyCode::Left => self.change_targets(false),
                KeyCode::Right | KeyCode::Char(' ') => self.change_targets(true),
                _ => {}
            },
            Field::A4 => {
                let before = self.field.text().to_string();
                if self.field.handle(&key) {
                    self.error = None;
                }
                if self.field.text() != before {
                    self.a4_edited = true;
                }
            }
            Field::Name => {
                if self.name.handle(&key) {
                    self.error = None;
                }
            }
        }
        A4AdviceAction::None
    }
}

/// A labelled one-line field; the focused one shows its cursor reversed.
fn field_line(label: &str, field: &TextField, focused: bool, note: &str) -> Line<'static> {
    let label = label_span(label, focused);
    let chars: Vec<char> = field.text().chars().collect();
    if !focused {
        return Line::from(vec![
            label,
            Span::raw(field.text().to_string()),
            Span::styled(note.to_string(), Theme::muted()),
        ]);
    }
    let cursor = field.cursor().min(chars.len());
    let before: String = chars[..cursor].iter().collect();
    let at: String = chars
        .get(cursor)
        .map(|c| c.to_string())
        .unwrap_or(" ".into());
    let after: String = chars.iter().skip(cursor + 1).collect();
    Line::from(vec![
        label,
        Span::raw(before),
        Span::styled(at, Theme::selected().add_modifier(Modifier::REVERSED)),
        Span::raw(after),
        Span::styled(note.to_string(), Theme::muted()),
    ])
}

/// A field's label, marked when focused.
fn label_span(label: &str, focused: bool) -> Span<'static> {
    if focused {
        Span::styled(
            format!("▶ {}  ", label),
            Theme::selected().add_modifier(Modifier::BOLD),
        )
    } else {
        Span::styled(format!("  {}  ", label), Theme::accent())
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

/// Median of `values`, if any.
fn median(mut values: Vec<f32>) -> Option<f32> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f32::total_cmp);
    let mid = values.len() / 2;
    Some(if values.len().is_multiple_of(2) {
        (values[mid - 1] + values[mid]) / 2.0
    } else {
        values[mid]
    })
}

/// Rows a line takes once wrapped to `width`.
fn rows_of(line: &Line, width: u16) -> usize {
    let width = width.max(1) as usize;
    // Word wrap leaves some room at the end of rows: count it short.
    line.width().div_ceil(width.saturating_sub(6).max(1)).max(1)
}

impl A4AdviceScreen {
    /// The "by register" table: targets (from equal temperament) and how
    /// far the strings move, median per register.
    fn register_table(&self, a4: f32) -> Vec<Line<'static>> {
        let Ok((advice, offsets)) = &self.option().fit else {
            return Vec::new();
        };
        let moves = advice.moves(a4);
        let mut header = format!("{:<14}", "By register");
        let mut targets = format!("{:<14}", "Target (c)");
        let mut moved = format!("{:<14}", "Strings move");
        let cell = |v: Option<f32>| match v {
            Some(v) => format!("{:>8}", format!("{:+.1}", v)),
            None => format!("{:>8}", "-"),
        };
        for (label, lo, hi) in REGISTERS {
            header.push_str(&format!("{:>8}", label));
            let target = offsets.as_ref().and_then(|o| {
                median(
                    (lo..=hi)
                        .filter_map(|m| o.get(m as usize - 21).copied())
                        .collect(),
                )
            });
            targets.push_str(&cell(target));
            moved.push_str(&cell(median(
                moves
                    .iter()
                    .filter(|(m, _)| (lo..=hi).contains(m))
                    .map(|&(_, c)| c)
                    .collect(),
            )));
        }
        let mut lines = vec![Line::from(Span::styled(header, Theme::muted()))];
        if offsets.is_some() {
            lines.push(Line::from(targets));
        }
        lines.push(Line::from(moved));

        // The ten notes farthest from their targets, farthest first; under
        // the label, how many Worst Notes First would tune.
        let beyond = (self.touch_up > 0.0).then(|| {
            let n = moves
                .iter()
                .filter(|(_, c)| c.abs() >= self.touch_up)
                .count();
            format!("{} > {} c", n, format_a4(self.touch_up))
        });
        let mut worst = moves;
        worst.sort_by(|a, b| b.1.abs().total_cmp(&a.1.abs()));
        worst.truncate(10);
        for (i, row) in worst.chunks(5).enumerate() {
            let label = if i == 0 {
                "Farthest off".to_string()
            } else {
                beyond.clone().unwrap_or_default()
            };
            let mut text = format!("{:<14}", label);
            for &(midi, c) in row {
                text.push_str(&format!("{:>12}", format!("{} {:+.1}", note_name(midi), c)));
            }
            lines.push(Line::from(text));
        }
        lines
    }
}

impl Widget for &A4AdviceScreen {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Theme::border())
            .title(if self.review {
                " Review profile: A4, targets and name "
            } else {
                " Profile saved: A4, targets and name "
            })
            .title_style(Theme::title());
        let inner = block.inner(area);
        block.render(area, buf);
        if inner.width < 20 || inner.height < 4 {
            return;
        }

        let reference = format_a4(self.reference_a4());
        let mut lines: Vec<Line> = vec![Line::from(Span::styled(
            if self.review {
                format!(
                    "Profile \"{}\": {}/88 notes measured.",
                    self.name.text(),
                    self.measured
                )
            } else {
                format!("Profile saved: {}/88 notes measured.", self.measured)
            },
            Theme::accent(),
        ))];
        if self.tuning_in_progress {
            lines.push(Line::from(Span::styled(
                "A tuning is in progress: resuming it uses the targets chosen here (at its own A4).",
                Theme::warning(),
            )));
        }
        lines.push(Line::from(""));
        match self.advice() {
            Some(advice) => match (advice.pitch_center(), self.recommended()) {
                (Some(center), Some(recommended)) => {
                    let treble = advice
                        .treble_center()
                        .map(|t| format!(", treble (C6-G7) {}", cents(t)))
                        .unwrap_or_default();
                    lines.push(Line::from(format!(
                        "Piano's pitch against these targets at A4 = {} Hz: middle (A2-C7) {}{}.",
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
                            " - the piano's own pitch (the lower of the two), rounded down: \
                             the fewest strings go up.",
                        ),
                    ]));
                }
                _ => lines.push(Line::from(Span::styled(
                    "Not enough notes measured between A2 and C7 for a recommendation.",
                    Theme::warning(),
                ))),
            },
            None => lines.push(Line::from(Span::styled(
                "These targets can't be had from this profile (see below).",
                Theme::warning(),
            ))),
        }
        lines.push(Line::from(""));

        if self.options.len() > 1 {
            let focused = self.focus == Field::Targets;
            let option = self.option();
            let curve_kept_off = matches!(option.choice, Some(TargetChoice::Stretch(_)))
                && self
                    .options
                    .iter()
                    .any(|o| o.choice == Some(TargetChoice::Curve));
            lines.push(Line::from(vec![
                label_span("Targets          ", focused),
                Span::styled(
                    format!("◀ {} ▶", option.label),
                    if focused {
                        Theme::selected()
                    } else {
                        ratatui::style::Style::default()
                    },
                ),
                Span::styled(
                    if curve_kept_off {
                        format!(
                            "  ({}/{}, curve file kept, off)",
                            self.target + 1,
                            self.options.len()
                        )
                    } else {
                        format!("  ({}/{})", self.target + 1, self.options.len())
                    },
                    Theme::muted(),
                ),
            ]));
            let about = match &option.fit {
                Err(e) => Line::from(Span::styled(
                    format!("  Can't be used: {}", e),
                    Theme::warning(),
                )),
                Ok(_) => Line::from(Span::styled(format!("  {}", option.about), Theme::muted())),
            };
            lines.push(about);
        }
        lines.push(field_line(
            "A4 reference (Hz)",
            &self.field,
            self.focus == Field::A4,
            if !self.a4_edited {
                "  (follows the recommendation)"
            } else if self
                .value()
                .is_ok_and(|a4| (a4 - self.reference_a4()).abs() < 0.05)
            {
                "  (in use)"
            } else {
                ""
            },
        ));
        lines.push(field_line(
            "Profile name     ",
            &self.name,
            self.focus == Field::Name,
            &format!("  (max {} characters)", PROFILE_NAME_MAX),
        ));
        lines.push(Line::from(""));

        match (self.value(), self.advice()) {
            (Ok(a4), Some(advice)) => {
                let impact = advice.impact(a4, self.raise_cap);
                let largest = match impact.max_raise {
                    Some((midi, c)) => format!("largest {} {}", note_name(midi), cents(c)),
                    None => "none goes up".to_string(),
                };
                lines.push(Line::from(format!(
                    "Tuning to A4 = {} Hz: up more than 2 c: {} notes, more than 5 c: {} ({}); \
                     down more than 5 c: {}.",
                    format_a4(a4),
                    impact.raised_over_2,
                    impact.raised_over_5,
                    largest,
                    impact.lowered_over_5
                )));
                if impact.raised_over_cap > 0 {
                    lines.push(Line::from(Span::styled(
                        format!(
                            "{} notes go up more than {:.0} c: Worst Notes First will offer a pitch-raise session.",
                            impact.raised_over_cap, self.raise_cap
                        ),
                        Theme::warning(),
                    )));
                }
                lines.push(Line::from(""));
                lines.extend(self.register_table(a4));
            }
            (Err(e), _) => lines.push(Line::from(Span::styled(e, Theme::warning()))),
            (Ok(_), None) => {}
        }
        if let Some(error) = &self.error {
            lines.push(Line::from(Span::styled(error.clone(), Theme::warning())));
        }
        lines.push(Line::from(""));
        let keys = if self.options.len() > 1 {
            "[↑/↓] Field  [←/→] Targets  [Ctrl+S] Use these"
        } else {
            "[↑/↓] Field  [Ctrl+S] Use these values"
        };
        lines.push(Line::from(Span::styled(
            if self.review {
                format!("{}  [Esc] Back, nothing changed", keys)
            } else {
                format!("{}  [Esc] Keep A4 = {} Hz", keys, reference)
            },
            Theme::accent(),
        )));

        let text_area = Rect::new(
            inner.x + 1,
            inner.y + 1,
            inner.width.saturating_sub(2),
            inner.height.saturating_sub(1),
        );
        // Too tall: the blank lines go first, then the top margin.
        let rows =
            |lines: &[Line]| -> usize { lines.iter().map(|l| rows_of(l, text_area.width)).sum() };
        let mut text_area = text_area;
        while rows(&lines) > text_area.height as usize {
            match lines.iter().position(|l| l.width() == 0) {
                Some(i) => {
                    lines.remove(i);
                }
                None => break,
            }
        }
        if rows(&lines) > text_area.height as usize {
            text_area = Rect::new(text_area.x, inner.y, text_area.width, inner.height);
        }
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
        A4AdviceScreen::new(
            PitchAdvice::new(&profile, 440.0, et),
            88,
            "2026-11-28 18h45",
        )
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
        assert_eq!(
            screen.handle_key(save()),
            A4AdviceAction::Use {
                a4: 437.4,
                name: "2026-11-28 18h45".into(),
                targets: None,
            }
        );
    }

    #[test]
    fn test_name_can_be_changed_and_is_checked() {
        let mut screen = screen(0.0);
        screen.handle_key(key(KeyCode::Down));
        for _ in 0..20 {
            screen.handle_key(key(KeyCode::Backspace));
        }
        assert_eq!(screen.handle_key(save()), A4AdviceAction::None, "empty");
        for c in "Avant accord".chars() {
            screen.handle_key(key(KeyCode::Char(c)));
        }
        assert_eq!(
            screen.handle_key(save()),
            A4AdviceAction::Use {
                a4: 440.0,
                name: "Avant accord".into(),
                targets: None,
            }
        );
        for _ in 0..PROFILE_NAME_MAX {
            screen.handle_key(key(KeyCode::Char('x')));
        }
        assert_eq!(screen.handle_key(save()), A4AdviceAction::None, "too long");
        assert!(render(&screen).contains("limited to"));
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
        assert!(matches!(
            screen.handle_key(save()),
            A4AdviceAction::Use { a4, .. } if a4 == 440.0
        ));
        assert_eq!(screen.handle_key(key(KeyCode::Esc)), A4AdviceAction::Keep);
    }

    #[test]
    fn test_review_keeps_the_a4_in_use() {
        let mut screen = screen(-10.0).for_review(false);
        assert_eq!(screen.recommended(), Some(437.4));
        let text = render(&screen);
        assert!(text.contains("440 (in use)"), "{text}");
        assert!(text.contains("[Esc] Back, nothing changed"), "{text}");
        assert!(matches!(
            screen.handle_key(save()),
            A4AdviceAction::Use { a4, .. } if a4 == 440.0
        ));
    }

    #[test]
    fn test_ten_farthest_notes_are_listed_farthest_first() {
        let mut profile = PianoProfile::new();
        for midi in 21..=108u8 {
            // C4 (60) 9 c flat, D5 (74) 7 c sharp, the rest in tune.
            let cents = match midi {
                60 => -9.0,
                74 => 7.0,
                _ => 0.0,
            };
            profile.record_note(midi, et(midi) * 2f32.powf(cents / 1200.0), cents);
        }
        let screen = A4AdviceScreen::new(PitchAdvice::new(&profile, 440.0, et), 88, "P");
        let text = render(&screen);
        assert!(text.contains("Farthest off C4 +9.0 D5 -7.0"), "{text}");
        // With the touch-up threshold: how many Worst Notes First tunes.
        let text = render(&screen.with_touch_up(3.0));
        assert!(text.contains("2 > 3 c"), "{text}");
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
        assert!(text.contains("more than 5 c: 0 (none"), "{text}");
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
