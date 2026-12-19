//! Form to edit a tuning file's settings: A4, tolerance, max deviation,
//! stretch mode, beep, default mode, target curve file, profile, and the
//! pitch-raise cap and wait.
//!
//! Numbers and the curve path are typed; the others are choices cycled
//! with ←/→ (or Space). Saving checks every value and returns the new
//! [`TuningSettings`]; nothing is written here.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::Modifier,
    text::{Line, Span},
    widgets::{Block, Borders, Clear, Paragraph, Widget, Wrap},
};

use crate::tuning::notes::Stringing;
use crate::tuning::pitch_advice::note_name;
use crate::tuning::profile::validate_profile_name;
use crate::tuning::stretch::StretchMode;
use crate::tuning::tuning_file::{
    ProfileRef, StoredCurve, TuningSettings, UnisonMethod, RAISE_CAP_RANGE, RAISE_WAIT_RANGE,
    TOUCH_UP_RANGE,
};
use crate::ui::screens::files::TextField;
use crate::ui::theme::Theme;

/// A4 range accepted (Hz): from baroque pitch (415) to modern high pitch.
pub const A4_RANGE: std::ops::RangeInclusive<f32> = 390.0..=500.0;
/// Tolerance range (cents), as `--tolerance`.
pub const TOLERANCE_RANGE: std::ops::RangeInclusive<f32> = 0.5..=50.0;
/// Max deviation range (cents), as `--max-deviation`.
pub const MAX_DEVIATION_RANGE: std::ops::RangeInclusive<f32> = 10.0..=400.0;

const STRETCH_MODES: [StretchMode; 5] = [
    StretchMode::Off,
    StretchMode::Railsback,
    StretchMode::Profile,
    StretchMode::Register,
    StretchMode::Wide,
];

/// A profile the form can link: a label for display and the link
/// (`None` = no profile).
#[derive(Debug, Clone, PartialEq)]
pub struct ProfileChoice {
    /// E.g. "Avant accord (87/88)"; starts with `name` when there is one.
    pub label: String,
    /// The profile's name, when it can be renamed here (a profile in the
    /// tuning file's own folder).
    pub name: Option<String>,
    /// New name typed with `R`, applied when the form is saved.
    pub new_name: Option<String>,
    /// The link.
    pub reference: Option<ProfileRef>,
}

impl ProfileChoice {
    /// The label, with the new name when one was typed.
    fn shown(&self) -> String {
        match (&self.name, &self.new_name) {
            (Some(name), Some(new)) => self.label.replacen(name.as_str(), new, 1),
            _ => self.label.clone(),
        }
    }
}

const FIELDS: usize = 17;
const A4: usize = 0;
const TOLERANCE: usize = 1;
const MAX_DEVIATION: usize = 2;
const STRETCH: usize = 3;
const BEEP: usize = 4;
const MODE: usize = 5;
const CURVE: usize = 6;
const CURVE_ON: usize = 7;
const RAISE_CAP: usize = 8;
const RAISE_WAIT: usize = 9;
const TOUCH_UP: usize = 10;
const TWO_STRINGS: usize = 11;
const THREE_STRINGS: usize = 12;
const UNISON: usize = 13;
const VERIFY: usize = 14;
const KEEP_RECORDINGS: usize = 15;
const PROFILE: usize = 16;

/// The form.
#[derive(Debug, Clone)]
pub struct SettingsForm {
    /// Name of the file, for the title.
    file_name: String,
    original: TuningSettings,
    a4: TextField,
    tolerance: TextField,
    max_deviation: TextField,
    stretch: usize,
    beep: bool,
    quick_mode: bool,
    /// Path typed; the original copy's source when untouched.
    curve: TextField,
    /// Whether the curve gives the targets (off: kept, the stretch mode
    /// decides).
    curve_on: bool,
    profiles: Vec<ProfileChoice>,
    profile: usize,
    raise_cap: TextField,
    raise_wait: TextField,
    touch_up: TextField,
    stringing: Stringing,
    unison: UnisonMethod,
    verify: bool,
    keep_recordings: bool,
    /// The selected profile's name being typed (`R` on the profile field).
    renaming: Option<TextField>,
    /// Asking to confirm deleting the selected profile (`D`).
    confirm_delete: bool,
    /// Profiles to delete when the form is saved.
    deletions: Vec<ProfileRef>,
    /// Read-only lines under the fields: what is in use (audio input,
    /// config file...).
    info: Vec<String>,
    /// The audio input's level and background noise (dBFS), drawn at the
    /// right of the first "in use" line (the audio input's).
    level_db: Option<f32>,
    noise_db: Option<f32>,
    focus: usize,
    error: Option<String>,
}

fn number(x: f32) -> String {
    if (x - x.round()).abs() < 0.005 {
        format!("{:.0}", x)
    } else {
        format!("{}", (x * 100.0).round() / 100.0)
    }
}

impl SettingsForm {
    /// A form showing `settings`. `profiles` are the saved profiles to
    /// choose from (newest first); "none" and the linked profile are added
    /// if missing.
    pub fn new(
        file_name: &str,
        settings: &TuningSettings,
        mut profiles: Vec<ProfileChoice>,
    ) -> Self {
        profiles.retain(|p| p.reference.is_some());
        if let Some(linked) = &settings.profile {
            if !profiles
                .iter()
                .any(|p| p.reference.as_ref().map(|r| &r.id) == Some(&linked.id))
            {
                profiles.insert(
                    0,
                    ProfileChoice {
                        label: format!("{} (linked)", linked.path),
                        name: None,
                        new_name: None,
                        reference: Some(linked.clone()),
                    },
                );
            }
        }
        profiles.insert(
            0,
            ProfileChoice {
                label: "none".to_string(),
                name: None,
                new_name: None,
                reference: None,
            },
        );
        let profile = settings
            .profile
            .as_ref()
            .and_then(|linked| {
                profiles
                    .iter()
                    .position(|p| p.reference.as_ref().map(|r| &r.id) == Some(&linked.id))
            })
            .unwrap_or(0);
        Self {
            file_name: file_name.to_string(),
            original: settings.clone(),
            a4: TextField::new(&number(settings.a4), false),
            tolerance: TextField::new(&number(settings.tolerance), false),
            max_deviation: TextField::new(&number(settings.max_deviation), false),
            stretch: STRETCH_MODES
                .iter()
                .position(|m| *m == settings.stretch)
                .unwrap_or(1),
            beep: settings.beep,
            quick_mode: settings.quick_mode,
            curve: TextField::new(
                &settings
                    .target_curve
                    .as_ref()
                    .map(|c| tilde(&c.source))
                    .unwrap_or_default(),
                false,
            ),
            curve_on: settings.target_curve.as_ref().is_none_or(|c| c.enabled),
            profiles,
            profile,
            raise_cap: TextField::new(&number(settings.raise_cap), false),
            raise_wait: TextField::new(&settings.raise_wait_days.to_string(), false),
            touch_up: TextField::new(&number(settings.touch_up), false),
            stringing: settings.stringing,
            unison: settings.unison,
            verify: settings.verify,
            keep_recordings: settings.keep_recordings,
            renaming: None,
            confirm_delete: false,
            deletions: Vec::new(),
            info: Vec::new(),
            level_db: None,
            noise_db: None,
            focus: 0,
            error: None,
        }
    }

    /// With read-only `info` lines (what is in use) under the fields.
    pub fn with_info(mut self, info: Vec<String>) -> Self {
        self.info = info;
        self
    }

    /// The audio input's current `level` and background `noise` (dBFS),
    /// updated every frame.
    pub fn set_input_meter(&mut self, level: Option<f32>, noise: Option<f32>) {
        self.level_db = level;
        self.noise_db = noise;
    }

    fn cycle(&mut self, forward: bool) {
        let step = |i: usize, n: usize| {
            if forward {
                (i + 1) % n
            } else {
                (i + n - 1) % n
            }
        };
        match self.focus {
            STRETCH => self.stretch = step(self.stretch, STRETCH_MODES.len()),
            BEEP => self.beep = !self.beep,
            VERIFY => self.verify = !self.verify,
            KEEP_RECORDINGS => self.keep_recordings = !self.keep_recordings,
            MODE => self.quick_mode = !self.quick_mode,
            CURVE_ON => self.curve_on = !self.curve_on,
            PROFILE => self.profile = step(self.profile, self.profiles.len()),
            TWO_STRINGS | THREE_STRINGS => self.move_stringing(if forward { 1 } else { -1 }),
            UNISON => {
                self.unison = match self.unison {
                    UnisonMethod::Ear => UnisonMethod::Needle,
                    UnisonMethod::Needle => UnisonMethod::Ear,
                }
            }
            _ => {}
        }
    }

    /// Move the focused "N strings from" note by `by` semitones, within the
    /// keyboard (the save checks their order).
    fn move_stringing(&mut self, by: i32) {
        let note = match self.focus {
            TWO_STRINGS => &mut self.stringing.two_from,
            THREE_STRINGS => &mut self.stringing.three_from,
            _ => return,
        };
        *note = (*note as i32 + by).clamp(21, 108) as u8;
    }

    fn text_field(&mut self) -> Option<&mut TextField> {
        match self.focus {
            A4 => Some(&mut self.a4),
            TOLERANCE => Some(&mut self.tolerance),
            MAX_DEVIATION => Some(&mut self.max_deviation),
            CURVE => Some(&mut self.curve),
            RAISE_CAP => Some(&mut self.raise_cap),
            RAISE_WAIT => Some(&mut self.raise_wait),
            TOUCH_UP => Some(&mut self.touch_up),
            _ => None,
        }
    }

    /// Profiles to rename when saved: (current link, new name).
    pub fn renames(&self) -> Vec<(ProfileRef, String)> {
        self.profiles
            .iter()
            .filter_map(|p| match (&p.reference, &p.new_name) {
                (Some(r), Some(new)) if p.name.as_ref() != Some(new) => {
                    Some((r.clone(), new.clone()))
                }
                _ => None,
            })
            .collect()
    }

    /// Profiles to delete when saved (files of this tuning file's folder).
    pub fn deletions(&self) -> Vec<ProfileRef> {
        self.deletions.clone()
    }

    /// The selected profile's name, as shown (with a pending new name).
    fn selected_name(&self) -> Option<&String> {
        let choice = &self.profiles[self.profile];
        choice.new_name.as_ref().or(choice.name.as_ref())
    }

    /// Take the name being typed: checked, and not another profile's.
    fn commit_rename(&mut self) -> Result<(), String> {
        let Some(field) = &self.renaming else {
            return Ok(());
        };
        let name = validate_profile_name(field.text())?;
        let taken = self.profiles.iter().enumerate().any(|(i, p)| {
            i != self.profile
                && (p.new_name.as_ref() == Some(&name)
                    || (p.new_name.is_none() && p.name.as_ref() == Some(&name)))
        });
        if taken {
            return Err(format!("A profile named \"{}\" already exists", name));
        }
        self.profiles[self.profile].new_name = Some(name);
        self.renaming = None;
        Ok(())
    }

    /// Feed a key. `Some(Ok(settings))` when saved, `Some(Err(()))` when
    /// cancelled, `None` while editing.
    pub fn handle_key(&mut self, key: KeyEvent) -> Option<Result<TuningSettings, ()>> {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let save = (ctrl && matches!(key.code, KeyCode::Char('s') | KeyCode::Char('S')))
            || key.code == KeyCode::F(2);
        if self.confirm_delete {
            self.confirm_delete = false;
            if matches!(key.code, KeyCode::Char('y') | KeyCode::Char('Y')) {
                let removed = self.profiles.remove(self.profile);
                if let Some(reference) = removed.reference {
                    self.deletions.push(reference);
                }
                self.profile = 0;
            }
            return None;
        }
        if self.renaming.is_some() && !save {
            match key.code {
                KeyCode::Enter => {
                    if let Err(e) = self.commit_rename() {
                        self.error = Some(e);
                    }
                }
                KeyCode::Esc => self.renaming = None,
                _ => {
                    self.error = None;
                    if let Some(field) = &mut self.renaming {
                        field.handle(&key);
                    }
                }
            }
            return None;
        }
        if save {
            if let Err(e) = self.commit_rename() {
                self.error = Some(e);
                return None;
            }
            return match self.validate() {
                Ok(settings) => Some(Ok(settings)),
                Err(e) => {
                    self.error = Some(e);
                    None
                }
            };
        }
        match key.code {
            KeyCode::Esc => return Some(Err(())),
            KeyCode::Up | KeyCode::BackTab => self.focus = (self.focus + FIELDS - 1) % FIELDS,
            KeyCode::Down | KeyCode::Tab | KeyCode::Enter => self.focus = (self.focus + 1) % FIELDS,
            _ => {
                self.error = None;
                let is_text = self.text_field().is_some();
                if is_text {
                    let before = self.curve.text().to_string();
                    if let Some(field) = self.text_field() {
                        field.handle(&key);
                    }
                    if self.curve.text() != before {
                        // A curve typed in is meant to be used.
                        self.curve_on = true;
                    }
                } else {
                    match key.code {
                        KeyCode::Left => self.cycle(false),
                        KeyCode::Right | KeyCode::Char(' ') => self.cycle(true),
                        KeyCode::PageUp => self.move_stringing(12),
                        KeyCode::PageDown => self.move_stringing(-12),
                        KeyCode::Char('d') | KeyCode::Char('D') if self.focus == PROFILE => {
                            let choice = &self.profiles[self.profile];
                            if choice.name.is_some() {
                                self.confirm_delete = true;
                            } else if choice.reference.is_some() {
                                self.error = Some(
                                    "Only this tuning file's own profiles can be deleted"
                                        .to_string(),
                                );
                            }
                        }
                        KeyCode::Char('r') | KeyCode::Char('R') if self.focus == PROFILE => {
                            let choice = &self.profiles[self.profile];
                            match choice.new_name.as_ref().or(choice.name.as_ref()) {
                                Some(name) => self.renaming = Some(TextField::new(name, false)),
                                None if choice.reference.is_some() => {
                                    self.error = Some(
                                        "Only this tuning file's own profiles can be renamed"
                                            .to_string(),
                                    )
                                }
                                None => {}
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        None
    }

    fn parse(
        field: &TextField,
        what: &str,
        range: std::ops::RangeInclusive<f32>,
    ) -> Result<f32, String> {
        let text = field.text().trim().replace(',', ".");
        let value: f32 = text
            .parse()
            .map_err(|_| format!("{}: \"{}\" is not a number", what, field.text().trim()))?;
        if !range.contains(&value) {
            return Err(format!(
                "{} must be between {} and {}",
                what,
                number(*range.start()),
                number(*range.end())
            ));
        }
        Ok(value)
    }

    fn validate(&self) -> Result<TuningSettings, String> {
        let a4 = Self::parse(&self.a4, "A4", A4_RANGE)?;
        let tolerance = Self::parse(&self.tolerance, "Tolerance", TOLERANCE_RANGE)?;
        let max_deviation = Self::parse(&self.max_deviation, "Max deviation", MAX_DEVIATION_RANGE)?;
        let raise_cap = Self::parse(&self.raise_cap, "Pitch-raise cap", RAISE_CAP_RANGE)?;
        let wait_text = self.raise_wait.text().trim();
        let raise_wait_days = wait_text
            .parse::<u32>()
            .ok()
            .filter(|d| RAISE_WAIT_RANGE.contains(d))
            .ok_or_else(|| {
                format!(
                    "Pitch-raise wait must be a whole number of days, {} to {}",
                    RAISE_WAIT_RANGE.start(),
                    RAISE_WAIT_RANGE.end()
                )
            })?;
        let touch_up = Self::parse(&self.touch_up, "Touch-up threshold", TOUCH_UP_RANGE)?;
        if !self.stringing.is_valid() {
            return Err(format!(
                "3 strings can't start below 2 strings ({} is below {})",
                note_name(self.stringing.three_from),
                note_name(self.stringing.two_from)
            ));
        }
        let path = self.curve.text().trim();
        let target_curve = if path.is_empty() {
            None
        } else if self
            .original
            .target_curve
            .as_ref()
            .is_some_and(|c| c.source == path || c.source == expand_home(path))
        {
            // Untouched: keep the copy, even if the original is gone.
            self.original.target_curve.clone().map(|c| StoredCurve {
                enabled: self.curve_on,
                ..c
            })
        } else {
            let expanded = expand_home(path);
            Some(StoredCurve {
                enabled: self.curve_on,
                ..StoredCurve::from_file(std::path::Path::new(&expanded))
                    .map_err(|e| e.to_string())?
            })
        };
        Ok(TuningSettings {
            a4,
            tolerance,
            max_deviation,
            raise_cap,
            raise_wait_days,
            touch_up,
            stringing: self.stringing,
            unison: self.unison,
            stretch: STRETCH_MODES[self.stretch],
            beep: self.beep,
            verify: self.verify,
            keep_recordings: self.keep_recordings,
            quick_mode: self.quick_mode,
            target_curve,
            profile: self.profiles[self.profile].reference.clone(),
        })
    }

    fn hint(&self) -> String {
        if self.confirm_delete {
            return format!(
                "Delete the profile \"{}\"? Its file is removed when you save (Ctrl+S). [Y] Yes  [any other key] No",
                self.selected_name().map(String::as_str).unwrap_or("")
            );
        }
        let hint = match self.focus {
            A4 => "Concert pitch is 440 Hz (390-500).",
            TOLERANCE => "In-tune zone either side of the target, in cents (0.5-50; 2 is a good start).",
            MAX_DEVIATION => "Readings further than this from the target are ignored (10-400; 80 keeps the previous key off the needle).",
            STRETCH => "railsback: generic. register / wide / profile: fitted from the profile (tuning needs one).",
            BEEP => "Beep once when a string enters the in-tune zone.",
            VERIFY => "After each note, a short screen offers to verify it ([V]): every string and the unison recorded and checked with a slower, more reliable analysis. A report tells which string to touch up. Off: notes go on at once. Can be changed during a session.",
            KEEP_RECORDINGS => "Keep the takes of Verify note as WAV files, one folder per note and date, in the data folder's recordings (a history of each tuning).",
            MODE => "Mode preselected in the menu.",
            RAISE_CAP => "Pitch raise: the most a note goes up in one session, in cents (1-50; 5 is gentle on old strings).",
            RAISE_WAIT => "Pitch raise: days suggested between two sessions (1-365; 21 = 3 weeks).",
            TWO_STRINGS => "First note with 2 strings, counting from the bass (look inside the piano). Tuning guides each string. Left/Right: one key, PgUp/PgDn: an octave.",
            THREE_STRINGS => "First note with 3 strings (often where the bass's wound strings end). Left/Right: one key, PgUp/PgDn: an octave.",
            UNISON => "The other strings of a 2- or 3-string note, once the first is on target. By ear: each sounding with the first, until the beats stop. By needle: each alone, to the first string's reading.",
            TOUCH_UP => "Worst Notes First skips the notes already this close to their target, in cents, and ends when none is left (0-50; 0 = every note).",
            CURVE => "Path of a target-curve file; a copy is kept. Empty: none (the stretch mode decides). Unchanged: keep the copy.",
            CURVE_ON => "on: the curve gives the targets, whatever the stretch. off: kept in the file, the stretch decides.",
            _ if self.renaming.is_some() => "New name, at most 28 characters. [Enter] OK  [Esc] Cancel (renamed when saved).",
            _ => "The piano's profile: register, wide and profile fit their curve from it. [R] Rename  [D] Delete.",
        };
        let mut hint = hint.to_string();
        if !self.deletions.is_empty() && self.focus == PROFILE && self.renaming.is_none() {
            hint.push_str(&format!(" {} to delete when saved.", self.deletions.len()));
        }
        hint
    }
}

/// `$HOME/x` → `~/x`, for display.
fn tilde(path: &str) -> String {
    match std::env::var("HOME") {
        Ok(home) if !home.is_empty() && path.starts_with(&format!("{}/", home)) => {
            format!("~{}", &path[home.len()..])
        }
        _ => path.to_string(),
    }
}

/// `~/x` → `$HOME/x`.
fn expand_home(path: &str) -> String {
    match (path.strip_prefix("~/"), std::env::var("HOME")) {
        (Some(rest), Ok(home)) => format!("{}/{}", home, rest),
        _ => path.to_string(),
    }
}

impl Widget for &SettingsForm {
    fn render(self, area: Rect, buf: &mut Buffer) {
        let width = area.width.saturating_sub(4).min(100);
        // Room for the "in use" lines when the terminal has it.
        let wanted = 27 + (self.info.len() as u16).min(3);
        let height = wanted
            .min(area.height.saturating_sub(2).max(27))
            .min(area.height);
        let popup = Rect::new(
            area.x + (area.width - width) / 2,
            area.y + (area.height - height) / 2,
            width,
            height,
        );
        Clear.render(popup, buf);
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Theme::border())
            .title(format!(" Options: {} ", self.file_name))
            .title_style(Theme::title())
            .title_bottom(
                ratatui::text::Line::from(ratatui::text::Span::styled(
                    format!(" {} ", crate::ui::components::settings::VERSION_LINE),
                    Theme::muted(),
                ))
                .right_aligned(),
            );
        let inner = block.inner(popup);
        block.render(popup, buf);
        if inner.height < 12 || inner.width < 40 {
            return;
        }

        let label_width = 23u16;
        let value_x = inner.x + 1 + label_width;
        let value_width = inner.width.saturating_sub(label_width + 2);
        let choice = |text: &str| format!("◀ {} ▶", text);
        let stretch_name = format!("{:?}", STRETCH_MODES[self.stretch]).to_lowercase();
        let rows: [(&str, Option<&TextField>, String); FIELDS] = [
            ("A4 reference (Hz)", Some(&self.a4), String::new()),
            ("Tolerance (c)", Some(&self.tolerance), String::new()),
            (
                "Max deviation (c)",
                Some(&self.max_deviation),
                String::new(),
            ),
            ("Stretch", None, choice(&stretch_name)),
            (
                "Lock beep",
                None,
                choice(if self.beep { "on" } else { "off" }),
            ),
            (
                "Default mode",
                None,
                choice(if self.quick_mode {
                    "Quick Tune"
                } else {
                    "Concert Pitch"
                }),
            ),
            ("Target curve file", Some(&self.curve), String::new()),
            (
                "Target curve in use",
                None,
                if self.curve.text().trim().is_empty() {
                    "(no curve)".to_string()
                } else {
                    choice(if self.curve_on { "on" } else { "off" })
                },
            ),
            ("Pitch-raise cap (c)", Some(&self.raise_cap), String::new()),
            (
                "Pitch-raise wait (d)",
                Some(&self.raise_wait),
                String::new(),
            ),
            ("Touch-up (c)", Some(&self.touch_up), String::new()),
            (
                "2 strings from",
                None,
                choice(&note_name(self.stringing.two_from)),
            ),
            (
                "3 strings from",
                None,
                choice(&note_name(self.stringing.three_from)),
            ),
            ("Unisons", None, choice(self.unison.label())),
            (
                "Verify note",
                None,
                choice(if self.verify { "on" } else { "off" }),
            ),
            (
                "Keep recordings",
                None,
                choice(if self.keep_recordings { "on" } else { "off" }),
            ),
            (
                "Profile",
                self.renaming.as_ref(),
                choice(&self.profiles[self.profile].shown()),
            ),
        ];
        for (i, (label, field, text)) in rows.iter().enumerate() {
            let y = inner.y + 1 + i as u16;
            let focused = i == self.focus;
            let label_style = if focused {
                Theme::selected().add_modifier(Modifier::BOLD)
            } else {
                Theme::accent()
            };
            buf.set_string(
                inner.x + 1,
                y,
                format!("{}{}", if focused { "▶ " } else { "  " }, label),
                label_style,
            );
            let value_area = Rect::new(value_x, y, value_width, 1);
            match field {
                Some(field) => {
                    let shown = if i == CURVE && field.text().is_empty() {
                        "(none)"
                    } else {
                        ""
                    };
                    if !shown.is_empty() && !focused {
                        buf.set_string(value_x, y, shown, Theme::muted());
                    } else {
                        render_one_line(field, focused, value_area, buf);
                    }
                }
                None => {
                    buf.set_stringn(
                        value_x,
                        y,
                        text,
                        value_width as usize,
                        if focused {
                            Theme::selected()
                        } else {
                            ratatui::style::Style::default()
                        },
                    );
                }
            }
        }

        let bottom = Rect::new(
            inner.x + 1,
            inner.y + 1 + FIELDS as u16 + 1,
            inner.width - 2,
            inner.height.saturating_sub(FIELDS as u16 + 2),
        );
        let hint_style = if self.confirm_delete {
            Theme::warning()
        } else {
            Theme::muted()
        };
        let mut lines = vec![Line::from(Span::styled(self.hint(), hint_style))];
        if let Some(error) = &self.error {
            lines.push(Line::from(Span::styled(error.clone(), Theme::warning())));
        }
        if bottom.height == 0 {
            return;
        }
        // The keys on the last row, the "in use" lines just above, as many
        // as fit under the hint.
        let keys_y = bottom.y + bottom.height - 1;
        buf.set_stringn(
            bottom.x,
            keys_y,
            "[↑/↓] Field  [←/→] Change  [Ctrl+S] Save  [Esc] Cancel",
            bottom.width as usize,
            Theme::accent(),
        );
        let hint_rows: u16 = lines
            .iter()
            .map(|l| (l.width() as u16).div_ceil(bottom.width.max(1)).max(1))
            .sum();
        let room = bottom.height.saturating_sub(1 + hint_rows + 1);
        let shown = self.info.len().min(room as usize);
        for (i, line) in self.info.iter().take(shown).enumerate() {
            let y = keys_y - shown as u16 + i as u16;
            buf.set_stringn(bottom.x, y, line, bottom.width as usize, Theme::muted());
            // The level meter at the right of the audio input's line, with
            // the noise if there is room, without it if not.
            if let (0, Some(level)) = (i, self.level_db) {
                use crate::ui::components::settings::{meter_spans, spans_width};
                let room = (bottom.width as usize).saturating_sub(line.chars().count() + 2);
                let meter = [true, false]
                    .into_iter()
                    .map(|noise| meter_spans(level, self.noise_db, noise))
                    .find(|spans| spans_width(spans) <= room);
                if let Some(spans) = meter {
                    let width = spans_width(&spans) as u16;
                    buf.set_line(
                        bottom.x + bottom.width - width,
                        y,
                        &Line::from(spans),
                        width,
                    );
                }
            }
        }
        let top = Rect::new(
            bottom.x,
            bottom.y,
            bottom.width,
            bottom.height.saturating_sub(1 + shown as u16),
        );
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .render(top, buf);
    }
}

/// One-line text field: scrolled so the cursor stays visible.
fn render_one_line(field: &TextField, focused: bool, area: Rect, buf: &mut Buffer) {
    let chars: Vec<char> = field.text().chars().collect();
    let cursor = field.cursor();
    let width = area.width as usize;
    let first = (cursor + 1).saturating_sub(width);
    let shown: String = chars.iter().skip(first).take(width).collect();
    buf.set_string(area.x, area.y, &shown, ratatui::style::Style::default());
    if focused {
        let x = area.x + (cursor - first) as u16;
        if x < area.x + area.width {
            buf[(x, area.y)].set_style(Theme::selected().add_modifier(Modifier::REVERSED));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn save() -> KeyEvent {
        KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL)
    }

    fn settings() -> TuningSettings {
        TuningSettings {
            a4: 440.0,
            tolerance: 2.0,
            max_deviation: 80.0,
            raise_cap: crate::tuning::tuning_file::DEFAULT_RAISE_CAP_CENTS,
            raise_wait_days: crate::tuning::tuning_file::DEFAULT_RAISE_WAIT_DAYS,
            touch_up: crate::tuning::tuning_file::DEFAULT_TOUCH_UP_CENTS,
            stringing: Default::default(),
            unison: Default::default(),
            stretch: StretchMode::Register,
            beep: false,
            verify: false,
            keep_recordings: false,
            quick_mode: false,
            target_curve: Some(StoredCurve {
                source: "/gone/retouche-5c.csv".into(),
                content: "A4, 0\n".into(),
                enabled: true,
            }),
            profile: None,
        }
    }

    fn clear_and_type(form: &mut SettingsForm, text: &str) {
        for _ in 0..20 {
            form.handle_key(key(KeyCode::Backspace));
        }
        for c in text.chars() {
            form.handle_key(key(KeyCode::Char(c)));
        }
    }

    #[test]
    fn test_unchanged_save_gives_the_same_settings() {
        let mut form = SettingsForm::new("P", &settings(), vec![]);
        assert_eq!(form.handle_key(save()), Some(Ok(settings())));
    }

    #[test]
    fn test_edit_numbers_and_choices() {
        let mut form = SettingsForm::new("P", &settings(), vec![]);
        clear_and_type(&mut form, "442,5"); // decimal comma accepted
        form.handle_key(key(KeyCode::Down));
        clear_and_type(&mut form, "3");
        form.handle_key(key(KeyCode::Down));
        form.handle_key(key(KeyCode::Down)); // stretch
        form.handle_key(key(KeyCode::Right)); // register -> wide
        form.handle_key(key(KeyCode::Down));
        form.handle_key(key(KeyCode::Char(' '))); // beep on
        form.handle_key(key(KeyCode::Down));
        form.handle_key(key(KeyCode::Left)); // quick
        let saved = form.handle_key(save()).unwrap().unwrap();
        assert_eq!(saved.a4, 442.5);
        assert_eq!(saved.tolerance, 3.0);
        assert_eq!(saved.stretch, StretchMode::Wide);
        assert!(saved.beep && saved.quick_mode);
        assert_eq!(
            saved.target_curve,
            settings().target_curve,
            "untouched copy kept"
        );
    }

    #[test]
    fn test_out_of_range_and_bad_numbers_are_refused() {
        let mut form = SettingsForm::new("P", &settings(), vec![]);
        form.handle_key(key(KeyCode::Down));
        clear_and_type(&mut form, "0.1");
        assert_eq!(form.handle_key(save()), None);
        assert!(form
            .error
            .as_deref()
            .unwrap()
            .contains("between 0.5 and 50"));
        clear_and_type(&mut form, "abc");
        assert_eq!(form.handle_key(save()), None);
        assert!(form.error.as_deref().unwrap().contains("not a number"));
    }

    #[test]
    fn test_pitch_raise_cap_and_wait() {
        let mut form = SettingsForm::new("P", &settings(), vec![]);
        for _ in 0..RAISE_CAP {
            form.handle_key(key(KeyCode::Down));
        }
        clear_and_type(&mut form, "10");
        form.handle_key(key(KeyCode::Down));
        clear_and_type(&mut form, "28");
        let saved = form.handle_key(save()).unwrap().unwrap();
        assert_eq!(saved.raise_cap, 10.0);
        assert_eq!(saved.raise_wait_days, 28);

        clear_and_type(&mut form, "2.5");
        assert_eq!(form.handle_key(save()), None);
        assert!(form
            .error
            .as_deref()
            .unwrap()
            .contains("whole number of days"));
        clear_and_type(&mut form, "21");
        form.handle_key(key(KeyCode::Up));
        clear_and_type(&mut form, "60");
        assert_eq!(form.handle_key(save()), None);
        assert!(form.error.as_deref().unwrap().contains("between 1 and 50"));
    }

    #[test]
    fn test_every_label_leaves_room_for_its_value() {
        // A label wider than its column ran into the value (issue seen
        // with "Touch-up threshold (c)": the field was hidden under it).
        let mut form = SettingsForm::new("P", &settings(), vec![]);
        for focus in 0..FIELDS {
            form.focus = focus;
            let area = Rect::new(0, 0, 80, 24);
            let mut buf = Buffer::empty(area);
            (&form).render(area, &mut buf);
            let text: String = (0..24)
                .map(|y| {
                    (0..80)
                        .map(|x| buf[(x, y)].symbol().to_string())
                        .collect::<String>()
                })
                .collect::<Vec<_>>()
                .join("\n");
            assert!(text.contains("Touch-up (c)"), "{text}");
            assert!(!text.contains("(3)"), "{text}");
            assert!(text.contains("Pitch-raise wait (d) 21"), "{text}");
        }
    }

    #[test]
    fn test_unison_method_toggles() {
        let mut form = SettingsForm::new("P", &settings(), vec![]);
        for _ in 0..UNISON {
            form.handle_key(key(KeyCode::Down));
        }
        form.handle_key(key(KeyCode::Right));
        assert_eq!(
            form.handle_key(save()).unwrap().unwrap().unison,
            UnisonMethod::Needle
        );
        form.handle_key(key(KeyCode::Left));
        assert_eq!(
            form.handle_key(save()).unwrap().unwrap().unison,
            UnisonMethod::Ear
        );
    }

    #[test]
    fn test_touch_up_threshold() {
        let mut form = SettingsForm::new("P", &settings(), vec![]);
        for _ in 0..TOUCH_UP {
            form.handle_key(key(KeyCode::Down));
        }
        clear_and_type(&mut form, "0");
        assert_eq!(form.handle_key(save()).unwrap().unwrap().touch_up, 0.0);
        clear_and_type(&mut form, "60");
        assert_eq!(form.handle_key(save()), None);
        assert!(form.error.as_deref().unwrap().contains("between 0 and 50"));
    }

    #[test]
    fn test_where_two_and_three_strings_start() {
        let mut form = SettingsForm::new("P", &settings(), vec![]);
        for _ in 0..TWO_STRINGS {
            form.handle_key(key(KeyCode::Down));
        }
        // B1 -> C2: one key right.
        form.handle_key(key(KeyCode::Right));
        form.handle_key(key(KeyCode::Down));
        // A3 -> G3: two keys left.
        form.handle_key(key(KeyCode::Left));
        form.handle_key(key(KeyCode::Left));
        let area = Rect::new(0, 0, 80, 24);
        let mut buf = Buffer::empty(area);
        (&form).render(area, &mut buf);
        let text: String = (0..24)
            .map(|y| (0..80).map(|x| buf[(x, y)].symbol()).collect::<String>() + "\n")
            .collect();
        assert!(text.contains("2 strings from"), "{text}");
        assert!(text.contains("◀ C2 ▶"), "{text}");
        assert!(text.contains("◀ G3 ▶"), "{text}");
        assert!(text.contains("First note with 3 strings"), "{text}");
        let saved = form.handle_key(save()).unwrap().unwrap();
        assert_eq!(saved.stringing, Stringing::parse("C2,G3").unwrap());

        // PgDn: an octave down, below where 2 strings start: refused.
        form.handle_key(key(KeyCode::PageDown));
        form.handle_key(key(KeyCode::PageDown));
        assert_eq!(form.stringing.three_from, 31, "G1");
        assert_eq!(form.handle_key(save()), None);
        assert!(form.error.as_deref().unwrap().contains("can't start below"));
        // Clamped at the ends of the keyboard.
        for _ in 0..8 {
            form.handle_key(key(KeyCode::PageUp));
        }
        assert_eq!(form.stringing.three_from, 108, "C8");
    }

    #[test]
    fn test_curve_turned_off_is_kept() {
        let mut form = SettingsForm::new("P", &settings(), vec![]);
        for _ in 0..CURVE_ON {
            form.handle_key(key(KeyCode::Down));
        }
        form.handle_key(key(KeyCode::Right));
        let saved = form.handle_key(save()).unwrap().unwrap();
        let curve = saved.target_curve.clone().expect("kept");
        assert!(!curve.enabled);
        assert_eq!(curve.source, "/gone/retouche-5c.csv");

        // Back on from the form.
        let mut form = SettingsForm::new("P", &saved, vec![]);
        for _ in 0..CURVE_ON {
            form.handle_key(key(KeyCode::Down));
        }
        form.handle_key(key(KeyCode::Left));
        let saved = form.handle_key(save()).unwrap().unwrap();
        assert!(saved.target_curve.unwrap().enabled);
    }

    #[test]
    fn test_curve_cleared_or_replaced() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("new.csv");
        std::fs::write(&path, "A0, -20\nA4, 0\n").unwrap();
        let mut form = SettingsForm::new("P", &settings(), vec![]);
        for _ in 0..CURVE {
            form.handle_key(key(KeyCode::Down));
        }
        for _ in 0..40 {
            form.handle_key(key(KeyCode::Backspace));
        }
        assert_eq!(form.handle_key(save()).unwrap().unwrap().target_curve, None);
        for c in path.display().to_string().chars() {
            form.handle_key(key(KeyCode::Char(c)));
        }
        let saved = form.handle_key(save()).unwrap().unwrap();
        assert_eq!(saved.target_curve.unwrap().source_name(), "new.csv");
        // A bad path is refused with the reason.
        form.handle_key(key(KeyCode::Char('x')));
        assert_eq!(form.handle_key(save()), None);
        assert!(form.error.as_deref().unwrap().contains("cannot read"));
    }

    #[test]
    fn test_profile_choice() {
        let p = ProfileRef {
            path: "/p/a.json".into(),
            id: "a".into(),
        };
        let choices = vec![ProfileChoice {
            label: "2026-11-27, 87/88 notes".into(),
            name: None,
            new_name: None,
            reference: Some(p.clone()),
        }];
        let mut form = SettingsForm::new("P", &settings(), choices);
        form.handle_key(key(KeyCode::Up)); // wraps from A4 to Profile
        assert_eq!(form.focus, PROFILE);
        form.handle_key(key(KeyCode::Right));
        assert_eq!(form.handle_key(save()).unwrap().unwrap().profile, Some(p));
    }

    fn named(name: &str, id: &str) -> ProfileChoice {
        ProfileChoice {
            label: format!("{} (88/88)", name),
            name: Some(name.into()),
            new_name: None,
            reference: Some(ProfileRef {
                path: format!("/p/{}.json", name),
                id: id.into(),
            }),
        }
    }

    fn to_profile_field(form: &mut SettingsForm, choice: usize) {
        form.handle_key(key(KeyCode::Up)); // wraps from A4 to Profile
        for _ in 0..choice {
            form.handle_key(key(KeyCode::Right));
        }
    }

    #[test]
    fn test_rename_profile_is_returned_on_save() {
        let mut form = SettingsForm::new(
            "P",
            &settings(),
            vec![named("Avant", "a"), named("Après", "b")],
        );
        to_profile_field(&mut form, 1);
        form.handle_key(key(KeyCode::Char('r')));
        for _ in 0..10 {
            form.handle_key(key(KeyCode::Backspace));
        }
        for c in "Après".chars() {
            form.handle_key(key(KeyCode::Char(c)));
        }
        form.handle_key(key(KeyCode::Enter));
        assert!(form
            .error
            .as_deref()
            .is_some_and(|e| e.contains("already exists")));
        for c in " 2".chars() {
            form.handle_key(key(KeyCode::Char(c)));
        }
        form.handle_key(key(KeyCode::Enter));
        assert!(form.renaming.is_none());
        assert_eq!(form.profiles[1].shown(), "Après 2 (88/88)");
        let saved = form.handle_key(save()).unwrap().unwrap();
        assert_eq!(saved.profile.unwrap().id, "a");
        assert_eq!(
            form.renames(),
            vec![(
                form.profiles[1].reference.clone().unwrap(),
                "Après 2".to_string()
            )]
        );
    }

    #[test]
    fn test_rename_esc_cancels_and_outside_profiles_refuse() {
        let mut outside = named("x", "o");
        outside.name = None;
        let mut form = SettingsForm::new("P", &settings(), vec![named("Avant", "a"), outside]);
        to_profile_field(&mut form, 1);
        form.handle_key(key(KeyCode::Char('r')));
        form.handle_key(key(KeyCode::Char('z')));
        form.handle_key(key(KeyCode::Esc));
        assert!(form.renaming.is_none());
        assert!(form.renames().is_empty());
        assert_eq!(form.focus, PROFILE, "Esc only left the rename");
        form.handle_key(key(KeyCode::Right));
        form.handle_key(key(KeyCode::Char('r')));
        assert!(form.renaming.is_none());
        assert!(form
            .error
            .as_deref()
            .is_some_and(|e| e.contains("own profiles")));
    }

    #[test]
    fn test_delete_profile_after_confirming() {
        let mut s = settings();
        s.profile = named("Avant", "a").reference;
        let mut form = SettingsForm::new("P", &s, vec![named("Avant", "a"), named("Après", "b")]);
        form.handle_key(key(KeyCode::Up)); // Profile, "Avant" selected (linked)
        form.handle_key(key(KeyCode::Char('d')));
        assert!(form.hint().contains("Delete the profile \"Avant\""));
        form.handle_key(key(KeyCode::Char('n'))); // no
        assert!(form.deletions().is_empty());
        assert_eq!(form.profiles.len(), 3);

        form.handle_key(key(KeyCode::Char('d')));
        form.handle_key(key(KeyCode::Char('y')));
        assert_eq!(
            form.deletions(),
            vec![named("Avant", "a").reference.unwrap()]
        );
        assert_eq!(form.profiles.len(), 2, "gone from the list");
        let saved = form.handle_key(save()).unwrap().unwrap();
        assert_eq!(saved.profile, None, "link removed");

        // "none" and outside profiles can't be deleted.
        let mut outside = named("x", "o");
        outside.name = None;
        let mut form = SettingsForm::new("P", &settings(), vec![outside]);
        to_profile_field(&mut form, 0);
        form.handle_key(key(KeyCode::Char('d')));
        assert!(!form.confirm_delete);
        form.handle_key(key(KeyCode::Right));
        form.handle_key(key(KeyCode::Char('d')));
        assert!(!form.confirm_delete);
        assert!(form
            .error
            .as_deref()
            .is_some_and(|e| e.contains("own profiles")));
    }

    #[test]
    fn test_linked_profile_not_in_list_is_kept() {
        let mut s = settings();
        s.profile = Some(ProfileRef {
            path: "/elsewhere/p.json".into(),
            id: "x".into(),
        });
        let mut form = SettingsForm::new("P", &s, vec![]);
        assert_eq!(form.handle_key(save()).unwrap().unwrap().profile, s.profile);
    }

    #[test]
    fn test_esc_cancels() {
        let mut form = SettingsForm::new("P", &settings(), vec![]);
        assert_eq!(form.handle_key(key(KeyCode::Esc)), Some(Err(())));
    }

    #[test]
    fn test_renders_every_field() {
        let form = SettingsForm::new("Étude salon", &settings(), vec![]);
        let area = Rect::new(0, 0, 80, 24);
        let mut buf = Buffer::empty(area);
        (&form).render(area, &mut buf);
        let text: String = (0..24)
            .map(|y| {
                (0..80)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        for s in [
            "Options: Étude salon",
            "pianito 0.5.0",
            "A4 reference",
            "440",
            "◀ register ▶",
            "◀ off ▶",
            "Concert Pitch",
            "retouche-5c.csv",
            "◀ none ▶",
            "Pitch-raise cap (c)",
            "Pitch-raise wait (d)",
            "21",
            "[Ctrl+S] Save",
        ] {
            assert!(text.contains(s), "{s} missing:\n{text}");
        }
    }
}
