//! Main tuning screen.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use ratatui::{
    buffer::Buffer,
    layout::{Alignment, Constraint, Layout, Rect},
    style::Modifier,
    text::Line,
    widgets::{Block, Borders, Clear, Paragraph, Widget, Wrap},
};

use crate::tuning::tuning_file::UnisonMethod;
use crate::ui::components::animation::{LockAnimation, NeedleTrail};
use crate::ui::components::instructions::TuningStep;
use crate::ui::components::meter::MuteLevel;
use crate::ui::components::{Instructions, Meter, NoteGlyph, Piano, Progress};
use crate::ui::theme::{Shortcuts, Theme};

/// Progressive small-terminal degradation for the tuning screen (issue
/// #31). The full layout wants a lot of vertical real estate (the note
/// glyph header, the piano, capped instructions, a flexible meter, and
/// help text); rather than a single "too small" wall, each optional
/// element is dropped in turn - piano, then the large note glyph, then
/// instructions, then help - so the essential needle+note+cents stay
/// visible as long as there's room for a full-featured [`Meter`] (the
/// [`Meter`] widget itself degrades further below that, see `meter.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TuningLayoutPlan {
    show_piano: bool,
    show_glyph: bool,
    show_instructions: bool,
    show_help: bool,
}

impl TuningLayoutPlan {
    /// Row cost of the header when showing the large 5-row note glyph
    /// beside the progress line.
    const GLYPH_HEADER_ROWS: u16 = 5;
    /// Row cost of the header once the glyph is dropped - just the
    /// progress line's own compact 1-row form.
    const PLAIN_HEADER_ROWS: u16 = 1;
    /// Breathing room between the header and the piano, shown only when
    /// the piano itself is shown (issue #31: the other spacers from the
    /// original layout are cut entirely to buy back rows for the piano at
    /// 80x24).
    const HEADER_SPACER_ROWS: u16 = 1;
    /// The keyboard and its name line ([`Piano::LABELED_ROWS`]).
    const PIANO_ROWS: u16 = Piano::LABELED_ROWS;
    /// Instructions capped at ~4 rows (issue #32 deferred item), instead
    /// of the `Min(6)` that used to let prose soak up the meter's space.
    const INSTRUCTIONS_ROWS: u16 = 4;
    const HELP_ROWS: u16 = 2;
    /// Rows [`Meter`] needs to show its full tick/needle/cents display;
    /// below this it falls back to a compact one-liner rather than a
    /// blank area, so starving it below this floor is a last resort, not
    /// a first one.
    const MIN_FULL_METER_ROWS: u16 = 5;

    /// Combinations to try, most generous first. Each is a strict subset
    /// of the previous one (never re-adds something an earlier, more
    /// generous combination dropped), which is what makes this a
    /// monotonic staircase rather than an arbitrary search.
    const COMBOS: [(bool, bool, bool, bool); 5] = [
        // (piano, glyph, instructions, help)
        (true, true, true, true),
        (false, true, true, true),
        (false, false, true, true),
        (false, false, false, true),
        (false, false, false, false),
    ];

    /// Decide which optional elements fit in `height` inner rows: the
    /// most generous combination that still leaves the meter its full
    /// height, or the leanest combination if none does.
    fn compute(height: u16) -> Self {
        for (piano, glyph, instructions, help) in Self::COMBOS {
            let fixed = Self::fixed_rows(piano, glyph, instructions, help);
            if height >= fixed.saturating_add(Self::MIN_FULL_METER_ROWS) {
                return Self {
                    show_piano: piano,
                    show_glyph: glyph,
                    show_instructions: instructions,
                    show_help: help,
                };
            }
        }
        let (piano, glyph, instructions, help) = Self::COMBOS[Self::COMBOS.len() - 1];
        Self {
            show_piano: piano,
            show_glyph: glyph,
            show_instructions: instructions,
            show_help: help,
        }
    }

    /// Total fixed (non-meter) rows this combination costs.
    fn fixed_rows(piano: bool, glyph: bool, instructions: bool, help: bool) -> u16 {
        let header = if glyph {
            Self::GLYPH_HEADER_ROWS
        } else {
            Self::PLAIN_HEADER_ROWS
        };
        let spacer = if piano { Self::HEADER_SPACER_ROWS } else { 0 };
        let piano_rows = if piano { Self::PIANO_ROWS } else { 0 };
        let instructions_rows = if instructions {
            Self::INSTRUCTIONS_ROWS
        } else {
            0
        };
        let help_rows = if help { Self::HELP_ROWS } else { 0 };
        header + spacer + piano_rows + instructions_rows + help_rows
    }
}

/// Resolved screen regions for a [`TuningLayoutPlan`], the actual
/// [`Layout`] split against `inner`. Kept separate from `TuningLayoutPlan`
/// so the plan's drop-order decision and the constraint resolution (issue
/// #32's flexible meter height) are each independently testable.
struct TuningAreas {
    header: Rect,
    piano: Option<Rect>,
    instructions: Option<Rect>,
    meter: Rect,
    help: Option<Rect>,
}

fn layout_areas(inner: Rect, plan: TuningLayoutPlan) -> TuningAreas {
    let mut constraints = Vec::with_capacity(6);
    constraints.push(Constraint::Length(if plan.show_glyph {
        TuningLayoutPlan::GLYPH_HEADER_ROWS
    } else {
        TuningLayoutPlan::PLAIN_HEADER_ROWS
    }));
    if plan.show_piano {
        constraints.push(Constraint::Length(TuningLayoutPlan::HEADER_SPACER_ROWS));
        constraints.push(Constraint::Length(TuningLayoutPlan::PIANO_ROWS));
    }
    if plan.show_instructions {
        constraints.push(Constraint::Length(TuningLayoutPlan::INSTRUCTIONS_ROWS));
    }
    // The meter gets whatever's left (issue #32 deferred item): a `Min`
    // constraint instead of a fixed `Length`, so extra vertical space
    // flows to it rather than to the instructions prose.
    constraints.push(Constraint::Min(0));
    if plan.show_help {
        constraints.push(Constraint::Length(TuningLayoutPlan::HELP_ROWS));
    }

    let chunks = Layout::vertical(constraints).split(inner);

    let mut idx = 0;
    let header = chunks[idx];
    idx += 1;
    let piano = if plan.show_piano {
        idx += 1; // skip the spacer
        let rect = chunks[idx];
        idx += 1;
        Some(rect)
    } else {
        None
    };
    let instructions = if plan.show_instructions {
        let rect = chunks[idx];
        idx += 1;
        Some(rect)
    } else {
        None
    };
    let meter = chunks[idx];
    idx += 1;
    let help = if plan.show_help {
        Some(chunks[idx])
    } else {
        None
    };

    TuningAreas {
        header,
        piano,
        instructions,
        meter,
        help,
    }
}

/// Minimum inner width/height below which nothing coherent fits even the
/// leanest [`TuningLayoutPlan`] (a [`Progress`] header needs 20 columns to
/// draw anything at all) - the only remaining hard wall, much smaller than
/// the old 40x19 one (issue #31).
const MIN_USABLE_WIDTH: u16 = 20;
const MIN_USABLE_HEIGHT: u16 = 3;

/// Offset that centers `content` units within `container` units, clamped
/// to zero rather than underflowing when the content doesn't fit (issue
/// #31 item 4: no more raw `x + width/2 - len/2` arithmetic).
fn centered_start(container: u16, content: u16) -> u16 {
    container.saturating_sub(content) / 2
}

/// Render a centered "too small" message, with the required and current
/// dimensions (issue #31 item 3), instead of a bare left-aligned string.
fn render_too_small_message(inner: Rect, buf: &mut Buffer) {
    let lines = [
        "Terminal too small".to_string(),
        format!(
            "Need at least {MIN_USABLE_WIDTH}x{MIN_USABLE_HEIGHT}, have {}x{}",
            inner.width, inner.height
        ),
    ];

    let start_y = inner.y + centered_start(inner.height, lines.len() as u16);
    for (i, line) in lines.iter().enumerate() {
        let y = start_y + i as u16;
        if y >= inner.y + inner.height {
            break;
        }
        let x = inner.x + centered_start(inner.width, line.len() as u16);
        buf.set_string(x, y, line, Theme::warning());
    }
}

/// What "Verify note" shows in place of the instructions and the needle.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct VerifyPanel {
    /// The panel's lines.
    pub lines: Vec<Line<'static>>,
    /// The help line's keys.
    pub help: String,
}

/// Main tuning screen state.
pub struct TuningScreen {
    /// "Verify note" running: drawn instead of the instructions and meter.
    panel: Option<VerifyPanel>,
    /// Current note name.
    note_name: String,
    /// Current note index in tuning order.
    note_index: usize,
    /// Chromatic note index (0=A0, 87=C8) for piano display.
    chromatic_index: usize,
    /// Total notes to tune.
    total_notes: usize,
    /// Target frequency in Hz.
    target_freq: f32,
    /// Detected frequency (if any).
    detected_freq: Option<f32>,
    /// Cents deviation from target.
    cents_deviation: f32,
    /// Cents deviation of the last confident reading, kept across
    /// [`Self::clear`] (issue #80). `clear` resets `cents_deviation` to 0.0
    /// the moment the note decays, so confirming afterwards used to save a
    /// perfect 0.0 for whatever the string was actually tuned to; this field
    /// remembers the strike instead. `None` until the first reading of this
    /// note arrives (`App` builds a fresh screen per note).
    last_cents: Option<f32>,
    /// Number of strings for this note.
    string_count: u8,
    /// Current tuning step (for multi-string notes).
    tuning_step: Option<TuningStep>,
    /// Phase name for display.
    phase_name: String,
    /// Whether to show piano progress view.
    show_piano_progress: bool,
    /// Set of completed chromatic indices.
    completed_notes: HashSet<usize>,
    /// In-tune tolerance in cents (from config; drives the meter zone and
    /// direction hints).
    tolerance: f32,
    /// Needle smoothing + fading trail (issue #32), advanced once per
    /// render tick by [`Self::advance_animation`] regardless of whether a
    /// new pitch reading arrived this tick.
    needle_trail: NeedleTrail,
    /// Lock-flash state machine (issue #32): flashes when the reading
    /// settles into the in-tune zone, then holds until it drifts back out.
    lock_anim: LockAnimation,
    /// Timestamp of the last `advance_animation` call, so `dt` can be
    /// derived instead of assuming a fixed frame interval (`None` before
    /// the first tick since this note started).
    last_tick: Option<Instant>,
    /// When the strike being read began: the first reading after silence,
    /// or a re-strike heard while the note still sounds (see
    /// [`Self::note_strike`]). The needle is grey for [`settle_time`] after.
    strike_at: Option<Instant>,
    /// Level shown by the muting-step VU indicator (issue #32 deferred
    /// item), `0.0..=1.0`. Fed from pitch-detection confidence while
    /// muting - see [`Self::set_mute_level`].
    mute_level: f32,
    /// Pitch-raise session: this note's start pitch and capped target.
    raise: Option<RaiseNote>,
    /// "Fix a note": the session note (1-based) to come back to.
    fix_back: Option<usize>,
    /// The fix was opened by "Verify note" (V): titled so.
    fix_verify: bool,
    /// The session's kind ("Worst Notes First"), first in the title.
    mode_label: Option<&'static str>,
    /// How the other strings of a unison are tuned.
    unison: UnisonMethod,
    /// Last confident frequency of this string (Hz), kept across
    /// [`Self::clear`] like `last_cents`.
    last_freq: Option<f32>,
    /// Unisons by needle: the first string's reading when its step was
    /// confirmed, the other strings' target. `None` before that, or when it
    /// was confirmed without a reading (the note's target is used then).
    reference_freq: Option<f32>,
    /// Under the needle: what the note's last verification says to aim
    /// for (a compromise between two bass strings), with its date.
    advice: Option<Line<'static>>,
    /// Each tuned step's last reading (cents from the note's target), for
    /// the "tuned" screen.
    readings: Vec<(Option<TuningStep>, f32)>,
}

/// Readings that must agree for the start pitch to be taken.
const START_READINGS: usize = 5;

/// How long after the strike the start pitch begins to be read: the attack
/// sounds sharp and unsteady (most in the bass, where the hammer's blow
/// stretches the string), so only the steady part of the note counts. The
/// treble decays fast: a short skip there, and none from C7 up, where a
/// struck string can fade within 0.3-0.4 s (C8 on an upright): its start
/// pitch is read from the attack, as the top octave always was (#85).
fn attack_skip(midi: u8) -> Duration {
    match midi {
        ..48 => Duration::from_millis(1000),
        48..84 => Duration::from_millis(600),
        84..96 => Duration::from_millis(250),
        _ => Duration::ZERO,
    }
}
/// How long the needle stays grey after a strike: the attack's mix of
/// partials isn't the steady note's, so on strings whose partials don't
/// line up the reading moves for a second or two (E2: −5 c for 2 s, then
/// −3 c, 19 Dec. 2026). Measured on the kept takes (steady reading within
/// 0.7 c of its end value): 1-2 s below C3, 0.5-1 s from C3 to B5 (a few
/// notes longer), at once higher up, where the note also fades fast.
pub fn settle_time(midi: u8) -> Duration {
    match midi {
        ..48 => Duration::from_millis(2000),
        48..84 => Duration::from_millis(1000),
        84..96 => Duration::from_millis(400),
        _ => Duration::from_millis(200),
    }
}

/// Their largest spread, in cents. Bass readings jitter by a few cents
/// even on a steady string (few periods per analysis window): 2 c there
/// kept the start unread for many seconds. The median of the readings is
/// still the start, so the wider spread costs little precision.
fn start_spread_cents(midi: u8) -> f32 {
    if midi < 48 {
        4.0
    } else {
        2.0
    }
}

/// A note in a pitch-raise session. Its target is not known until the
/// start pitch is read (one strike, before the pin is turned): then it is
/// the start pitch raised by at most `cap` cents, never past the final
/// target (a note already within `cap` of it, or above it, goes straight
/// to it).
#[derive(Debug, Clone)]
struct RaiseNote {
    /// The real target (temperament + stretch).
    final_target: f32,
    /// Most this session raises the note, in cents.
    cap: f32,
    /// Where the start pitch is searched: `final_target` moved by the
    /// note's deviation in the profile.
    expected: f32,
    /// Latest readings while waiting for the start pitch (after the
    /// attack).
    readings: Vec<f32>,
    /// When the strike being read began (its first reading); reset by
    /// silence.
    strike_started: Option<Instant>,
    /// The start pitch, once read.
    start: Option<f32>,
}

fn cents_between(a: f32, b: f32) -> f32 {
    1200.0 * (a / b).log2()
}

impl TuningScreen {
    /// Create a new tuning screen.
    pub fn new(
        note_name: impl Into<String>,
        note_index: usize,
        total_notes: usize,
        target_freq: f32,
        string_count: u8,
        midi: u8,
    ) -> Self {
        // Use first_for_strings to get the starting step for bi/trichord notes
        let tuning_step = TuningStep::first_for_strings(string_count);

        let phase_name = if string_count == 3 {
            "Trichord".to_string()
        } else if string_count == 2 {
            "Bichord".to_string()
        } else {
            "Single".to_string()
        };

        // Chromatic index: 0=A0 (MIDI 21), 87=C8 (MIDI 108)
        let chromatic_index = (midi - 21) as usize;

        Self {
            panel: None,
            note_name: note_name.into(),
            note_index,
            chromatic_index,
            total_notes,
            target_freq,
            detected_freq: None,
            cents_deviation: 0.0,
            last_cents: None,
            string_count,
            tuning_step,
            phase_name,
            show_piano_progress: false,
            completed_notes: HashSet::new(),
            tolerance: crate::config::DEFAULT_TOLERANCE_CENTS,
            needle_trail: NeedleTrail::new(),
            lock_anim: LockAnimation::new(),
            last_tick: None,
            strike_at: None,
            mute_level: 0.0,
            raise: None,
            fix_back: None,
            fix_verify: false,
            mode_label: None,
            unison: UnisonMethod::default(),
            last_freq: None,
            reference_freq: None,
            advice: None,
            readings: Vec::new(),
        }
    }

    /// The line under the needle from the note's last verification
    /// (`None`: none).
    pub fn set_advice(&mut self, advice: Option<Line<'static>>) {
        self.advice = advice;
    }

    /// Keep this step's last reading (a tuning step, or the note when it
    /// has one string), replacing an earlier one of the same step.
    pub fn keep_reading(&mut self) {
        if self.tuning_step.is_some_and(|s| s.is_muting()) {
            return;
        }
        let Some(cents) = self.note_cents() else {
            return;
        };
        let step = self.tuning_step;
        self.readings.retain(|(s, _)| *s != step);
        self.readings.push((step, cents));
    }

    /// Each tuned step's last reading: what was tuned ("left string",
    /// "right string, with the left" by ear) and its cents from the
    /// note's target.
    pub fn string_readings(&self) -> Vec<(String, f32)> {
        let by_ear = self.unison == UnisonMethod::Ear;
        self.readings
            .iter()
            .map(|&(step, cents)| {
                let what = match step {
                    None => "note".to_string(),
                    Some(step) => {
                        let name = step.title().trim_start_matches("Tune ").to_string();
                        let first = if self.string_count == 3 { "center" } else { "left" };
                        if step.is_match() && by_ear {
                            format!("{name}, with the {first}")
                        } else if step.is_match() {
                            format!("{name} alone")
                        } else {
                            name
                        }
                    }
                };
                (what, cents)
            })
            .collect()
    }

    /// Show "Verify note"'s panel instead of the instructions and meter
    /// (`None`: back to them).
    pub fn set_panel(&mut self, panel: Option<VerifyPanel>) {
        self.panel = panel;
    }

    /// Whether "Verify note"'s panel is shown.
    pub fn has_panel(&self) -> bool {
        self.panel.is_some()
    }

    /// The note's name, e.g. `C#4`.
    pub fn note_name(&self) -> &str {
        &self.note_name
    }

    /// The note's MIDI number.
    pub fn midi(&self) -> u8 {
        self.chromatic_index as u8 + 21
    }

    /// How many strings the note has.
    pub fn string_count(&self) -> u8 {
        self.string_count
    }

    /// The note's own target (Hz), whatever a matched string is tuned to.
    pub fn note_target(&self) -> f32 {
        self.target_freq
    }

    /// How the other strings of a unison are tuned (`--unison`).
    pub fn set_unison(&mut self, unison: UnisonMethod) {
        self.unison = unison;
    }

    /// Whether this step matches a string to the first one's reading.
    fn matches_reference(&self) -> bool {
        self.unison == UnisonMethod::Needle && self.tuning_step.is_some_and(|s| s.is_match())
    }

    /// Unisons by needle: the first string's reading as cents from the
    /// note's target, once taken.
    pub fn reference_cents(&self) -> Option<f32> {
        self.reference_freq
            .map(|f| 1200.0 * (f / self.target_freq).log2())
    }

    /// The last confident reading as cents from the *note's* target (not
    /// the first string's reading a matched string is tuned to): what a
    /// confirmed note saves.
    pub fn note_cents(&self) -> Option<f32> {
        if self.matches_reference() && self.reference_freq.is_some() {
            self.last_freq
                .map(|f| 1200.0 * (f / self.target_freq).log2())
        } else {
            self.last_cents
        }
    }

    /// A new string sounds (unisons by needle): forget the last one's
    /// reading, so the needle, the lock and a confirm judge this one.
    fn new_string(&mut self) {
        if self.unison == UnisonMethod::Needle {
            self.detected_freq = None;
            self.cents_deviation = 0.0;
            self.last_cents = None;
            self.last_freq = None;
        }
    }

    /// Make this a pitch-raise note: the target waits for the start pitch
    /// (see [`RaiseNote`]). `expected_cents`: the note's deviation from
    /// `final_target` in the profile (where its start is searched); `cap`:
    /// the most it goes up this session.
    pub fn set_raise(&mut self, expected_cents: f32, cap: f32) {
        let final_target = self.target_freq;
        self.raise = Some(RaiseNote {
            final_target,
            cap,
            expected: final_target * 2f32.powf(expected_cents / 1200.0),
            readings: Vec::new(),
            strike_started: None,
            start: None,
        });
    }

    /// Whether the start pitch is still being read (pitch raise, a string
    /// to tune - not a muting step).
    pub fn awaits_start_pitch(&self) -> bool {
        !self.shows_mute_level() && self.raise.as_ref().is_some_and(|r| r.start.is_none())
    }

    /// Frequency the detection should search around: the expected start
    /// while it is being read, else the target.
    pub fn detection_center(&self) -> f32 {
        match &self.raise {
            Some(r) if r.start.is_none() => r.expected,
            _ => self.target_freq(),
        }
    }

    /// "Fix a note": this screen retunes a note outside the session's
    /// order; `back_to` (1-based) is the session note to come back to.
    pub fn set_fix(&mut self, back_to: usize) {
        self.fix_back = Some(back_to);
    }

    /// "Verify note" (V): the same detour as "Fix a note", opened to
    /// verify the note first.
    pub fn set_fix_verify(&mut self) {
        self.fix_verify = true;
    }

    /// The session's kind, shown first in the title.
    pub fn set_mode_label(&mut self, label: &'static str) {
        self.mode_label = Some(label);
    }

    /// Whether this screen is a "Fix a note" detour.
    pub fn is_fix(&self) -> bool {
        self.fix_back.is_some()
    }

    /// A reading (at `now`) while the start pitch is being read. The
    /// strike's attack is left out (see [`attack_skip`]); once
    /// [`START_READINGS`] after it agree, the start is their median and the
    /// session's target is set from it. Returns `true` then.
    pub fn feed_start_reading(&mut self, freq: f32, now: Instant) -> bool {
        self.detected_freq = Some(freq);
        let midi = self.chromatic_index as u8 + 21;
        let skip = attack_skip(midi);
        let Some(raise) = &mut self.raise else {
            return false;
        };
        if raise.start.is_some() {
            return false;
        }
        let started = *raise.strike_started.get_or_insert(now);
        if now.saturating_duration_since(started) < skip {
            return false;
        }
        raise.readings.push(freq);
        if raise.readings.len() > START_READINGS {
            raise.readings.remove(0);
        }
        if raise.readings.len() < START_READINGS {
            return false;
        }
        let lo = raise.readings.iter().copied().fold(f32::INFINITY, f32::min);
        let hi = raise
            .readings
            .iter()
            .copied()
            .fold(f32::NEG_INFINITY, f32::max);
        if cents_between(hi, lo) > start_spread_cents(midi) {
            return false;
        }
        let mut sorted = raise.readings.clone();
        sorted.sort_by(f32::total_cmp);
        let start = sorted[sorted.len() / 2];
        raise.start = Some(start);
        let below = cents_between(raise.final_target, start);
        self.target_freq = if below > raise.cap {
            start * 2f32.powf(raise.cap / 1200.0)
        } else {
            raise.final_target
        };
        self.detected_freq = None;
        true
    }

    /// Pitch raise: how far (cents) the session's target is below the
    /// final one; `None` outside a raise or before the start pitch.
    pub fn raise_remaining(&self) -> Option<f32> {
        let raise = self.raise.as_ref()?;
        raise.start?;
        Some(cents_between(raise.final_target, self.target_freq).max(0.0))
    }

    /// The pitch-raise line shown above the meter, if any.
    fn raise_line(&self) -> Option<String> {
        let raise = self.raise.as_ref()?;
        Some(match raise.start {
            None => match self.detected_freq {
                Some(_) if raise.readings.is_empty() => {
                    "Pitch raise: let it ring, don't turn the pin (skipping the attack)..."
                        .to_string()
                }
                Some(f) => format!(
                    "Pitch raise: let it ring, don't turn the pin. Start pitch: {:.2} Hz...",
                    f
                ),
                None => "Pitch raise: strike once, let it ring; don't turn the pin yet".to_string(),
            },
            Some(start) => {
                let remaining = cents_between(raise.final_target, self.target_freq).max(0.0);
                let raised = cents_between(self.target_freq, start);
                if remaining < 0.05 {
                    format!(
                        "Pitch raise: this note goes to its final target ({:+.0} c)",
                        raised
                    )
                } else {
                    format!(
                        "Pitch raise: +{:.0} c this session; final target {:.0} c higher",
                        raised, remaining
                    )
                }
            }
        })
    }

    /// Set the in-tune tolerance in cents.
    pub fn set_tolerance(&mut self, tolerance: f32) {
        self.tolerance = tolerance;
    }

    /// Advance frame-driven animation state (issue #32): the needle's
    /// smoothing/trail and the lock-flash state machine. Called once per
    /// render tick regardless of whether a new pitch reading arrived this
    /// tick, so the needle keeps interpolating between the sparser raw
    /// detections (issue #28's ~60fps loop vs. ~10Hz pitch updates).
    pub fn advance_animation(&mut self, now: Instant) {
        let dt = match self.last_tick {
            Some(prev) => now.saturating_duration_since(prev),
            None => Duration::ZERO,
        };
        self.last_tick = Some(now);

        self.needle_trail.update(self.cents_deviation, dt);

        let is_muting = self.tuning_step.map(|s| s.is_muting()).unwrap_or(false);
        let in_tune = !is_muting
            && !self.is_settling()
            && self.detected_freq.is_some()
            && self.cents_deviation.abs() <= self.tolerance;
        self.lock_anim.update(in_tune);
    }

    /// Toggle piano progress display.
    pub fn toggle_piano_progress(&mut self) {
        self.show_piano_progress = !self.show_piano_progress;
    }

    /// Set the completed notes for progress display.
    pub fn set_completed_notes(&mut self, completed: HashSet<usize>) {
        self.completed_notes = completed;
    }

    /// Update with detected pitch.
    pub fn update(&mut self, freq: f32, cents: f32) {
        if self.detected_freq.is_none() {
            // The first reading after silence: a new strike.
            self.strike_at = Some(self.last_tick.unwrap_or_else(Instant::now));
        }
        self.detected_freq = Some(freq);
        self.cents_deviation = cents;
        self.last_cents = Some(cents);
        self.last_freq = Some(freq);
    }

    /// A new strike heard while the note still sounds (the input level
    /// jumped): the needle is grey again for [`settle_time`].
    pub fn note_strike(&mut self, now: Instant) {
        self.strike_at = Some(now);
    }

    /// Whether the strike's attack is still sounding: the needle is drawn
    /// grey, the reading not yet reliable.
    pub fn is_settling(&self) -> bool {
        let midi = self.chromatic_index as u8 + 21;
        match (self.strike_at, self.last_tick) {
            (Some(at), Some(now)) => {
                self.detected_freq.is_some()
                    && now.saturating_duration_since(at) < settle_time(midi)
            }
            _ => false,
        }
    }

    /// Clear detected pitch (silence/no detection).
    ///
    /// Deliberately does NOT forget [`Self::last_confident_cents`]: the note
    /// decaying is not the same thing as the reading being wrong (issue #80).
    pub fn clear(&mut self) {
        self.detected_freq = None;
        self.cents_deviation = 0.0;
        self.mute_level = 0.0;
        // Silence while the start pitch is read: the next strike starts
        // afresh, attack skipped again.
        if let Some(raise) = self.raise.as_mut().filter(|r| r.start.is_none()) {
            raise.strike_started = None;
            raise.readings.clear();
        }
    }

    /// Tests: make the strike being read `by` older (past its attack).
    #[cfg(test)]
    pub fn backdate_strike(&mut self, by: Duration) {
        if let Some(started) = self.raise.as_mut().and_then(|r| r.strike_started.as_mut()) {
            *started -= by;
        }
    }

    /// Get current cents deviation.
    pub fn cents(&self) -> f32 {
        self.cents_deviation
    }

    /// The last confident reading's cents deviation, which survives
    /// [`Self::clear`] (issue #80): what a confirm press must save, and what
    /// the out-of-tolerance check (issue #81) must judge. `None` before this
    /// note's first reading — there is then nothing to save.
    pub fn last_confident_cents(&self) -> Option<f32> {
        self.last_cents
    }

    /// Set the level shown by the muting-step VU indicator (issue #32
    /// deferred item), clamped to `0.0..=1.0`. Only meaningful (i.e.
    /// rendered) while [`Self::shows_mute_level`] is true.
    pub fn set_mute_level(&mut self, level: f32) {
        self.mute_level = level.clamp(0.0, 1.0);
    }

    /// The muting-step VU indicator's current level.
    pub fn mute_level(&self) -> f32 {
        self.mute_level
    }

    /// Whether the meter area should show the mute-step level/VU indicator
    /// instead of the normal cents meter: true only during a muting step
    /// (there is no pitch *target* to plot while damping strings), false
    /// otherwise - including for monochord notes, which have no steps at
    /// all.
    pub fn shows_mute_level(&self) -> bool {
        self.tuning_step.map(|s| s.is_muting()).unwrap_or(false)
    }

    /// Check if this note has multiple strings (bichord or trichord).
    pub fn is_multi_string(&self) -> bool {
        self.string_count >= 2
    }

    /// Get current tuning step.
    pub fn tuning_step(&self) -> Option<TuningStep> {
        self.tuning_step
    }

    /// Advance to next tuning step (for multi-string notes).
    pub fn next_step(&mut self) -> bool {
        if let Some(step) = self.tuning_step {
            if let Some(next) = step.next() {
                self.keep_reading();
                // Unisons by needle: the first string's reading becomes
                // the other strings' target.
                if self.unison == UnisonMethod::Needle && step.is_reference() {
                    self.reference_freq = self.last_freq;
                }
                self.tuning_step = Some(next);
                self.new_string();
                return true;
            }
        }
        false
    }

    /// Go back to previous tuning step.
    pub fn prev_step(&mut self) -> bool {
        if let Some(step) = &self.tuning_step {
            if let Some(prev) = step.prev() {
                self.tuning_step = Some(prev);
                self.new_string();
                return true;
            }
        }
        false
    }

    /// The target the needle shows: the note's, or, while a string is
    /// matched to the first one by needle, that string's reading.
    pub fn target_freq(&self) -> f32 {
        match self.reference_freq {
            Some(reference) if self.matches_reference() => reference,
            _ => self.target_freq,
        }
    }

    /// One line above the meter while a string is matched by needle.
    fn reference_line(&self) -> Option<String> {
        if !self.matches_reference() {
            return None;
        }
        let first = if self.string_count == 3 {
            "center"
        } else {
            "left"
        };
        Some(match self.reference_cents() {
            Some(c) => {
                format!("Target: the {first} string's reading ({c:+.1} c from the note's target)")
            }
            None => format!("No reading of the {first} string: target is the note's"),
        })
    }
}

impl Widget for &TuningScreen {
    fn render(self, area: Rect, buf: &mut Buffer) {
        // Main container
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Theme::border())
            .title({
                let what = match (self.is_fix(), self.fix_verify) {
                    (true, true) => "Verify",
                    (true, false) => "Fix",
                    _ => "Tuning",
                };
                match self.mode_label {
                    Some(mode) => format!(" {} · {}: {} ", mode, what, self.note_name),
                    None => format!(" {}: {} ", what, self.note_name),
                }
            })
            .title_style(Theme::title());

        let inner = block.inner(area);
        block.render(area, buf);

        // The only remaining hard wall (issue #31): below this, nothing
        // coherent fits even the leanest layout plan. Everything above it
        // degrades progressively instead - see `TuningLayoutPlan`.
        if inner.width < MIN_USABLE_WIDTH || inner.height < MIN_USABLE_HEIGHT {
            render_too_small_message(inner, buf);
            return;
        }

        let plan = TuningLayoutPlan::compute(inner.height);
        let areas = layout_areas(inner, plan);

        // Header: the current note as a large glyph (issue #32 - it used to
        // be the smallest text on screen, the border title) beside the
        // progress indicator. Dropped first at small heights (`plan`), and
        // also skipped below a width that would otherwise starve `Progress`
        // (which itself needs >=20 columns), even when `plan` kept it.
        let glyph_width = NoteGlyph::new(&self.note_name).width();
        let glyph_style = if self.lock_anim.is_locked() {
            Theme::in_tune().add_modifier(Modifier::BOLD)
        } else {
            Theme::accent()
        };
        let progress_area = if plan.show_glyph && areas.header.width >= glyph_width + 2 + 20 {
            let chunks = Layout::horizontal([
                Constraint::Length(glyph_width),
                Constraint::Length(2), // Gap
                Constraint::Min(20),
            ])
            .split(areas.header);
            NoteGlyph::new(&self.note_name)
                .style(glyph_style)
                .render(chunks[0], buf);
            chunks[2]
        } else {
            areas.header
        };

        // Progress indicator
        let progress = Progress::new(
            self.note_index,
            self.total_notes,
            &self.note_name,
            &self.phase_name,
        );
        progress.render(progress_area, buf);

        // Piano visualization (full 88-key piano, A0=MIDI 21)
        if let Some(piano_area) = areas.piano {
            let piano = if self.show_piano_progress {
                Piano::full()
                    .highlighted(self.completed_notes.clone())
                    .current(Some(self.chromatic_index))
            } else {
                Piano::full().current(Some(self.chromatic_index))
            };
            piano.render(piano_area, buf);
        }

        // "Verify note": its panel over the instructions and the meter.
        if let Some(panel) = &self.panel {
            let top = areas.instructions.unwrap_or(areas.meter);
            let area = Rect {
                height: areas.meter.y + areas.meter.height - top.y,
                ..top
            };
            Clear.render(area, buf);
            Paragraph::new(panel.lines.clone())
                .wrap(Wrap { trim: false })
                .render(
                    Rect {
                        x: area.x + 2,
                        width: area.width.saturating_sub(4),
                        ..area
                    },
                    buf,
                );
            if let Some(help_area) = areas.help {
                Paragraph::new(panel.help.as_str())
                    .style(Theme::muted())
                    .alignment(Alignment::Center)
                    .render(help_area, buf);
            }
            return;
        }

        // Instructions panel
        if let Some(instructions_area) = areas.instructions {
            if let Some(step) = self.tuning_step {
                // Multi-string note (bichord or trichord)
                let by_needle = self.unison == UnisonMethod::Needle;
                let instructions = if self.shows_mute_level() {
                    // Don't show direction hints during muting
                    Instructions::for_step(step, self.string_count).by_needle(by_needle)
                } else {
                    Instructions::for_step(step, self.string_count)
                        .by_needle(by_needle)
                        .with_direction_hint(self.cents_deviation, self.tolerance)
                };
                instructions.render(instructions_area, buf);
            } else {
                // Monochord note - simple instruction
                let instructions = Instructions::simple()
                    .with_direction_hint(self.cents_deviation, self.tolerance);
                instructions.render(instructions_area, buf);
            }
        }

        // Meter area: the muting-step level/VU indicator (issue #32
        // deferred item - there's no pitch target to plot while damping
        // strings, but the area shouldn't just sit blank), or the normal
        // cents meter otherwise.
        // Pitch raise: one line above the meter.
        let mut meter_area = areas.meter;
        let fix_line = self.fix_back.map(|back| {
            if self.fix_verify {
                format!(
                    "Verifying {}, touching it up if needed, then back to note {}",
                    self.note_name, back
                )
            } else {
                format!(
                    "Fixing {}: all its strings, then back to note {}",
                    self.note_name, back
                )
            }
        });
        if let Some(line) = fix_line
            .or_else(|| self.raise_line())
            .or_else(|| self.reference_line())
        {
            if meter_area.height > 1 {
                Paragraph::new(line)
                    .style(Theme::accent())
                    .alignment(Alignment::Center)
                    .render(
                        Rect {
                            height: 1,
                            ..meter_area
                        },
                        buf,
                    );
                meter_area.y += 1;
                meter_area.height -= 1;
            }
        }
        // The note's last verification: what to aim for, under the needle
        // (two rows when the meter keeps its full height).
        if let Some(advice) = &self.advice {
            // Wrapped length, estimated: up to three rows (unison, chord
            // and both) when the meter keeps its full height.
            let width = meter_area.width.saturating_sub(2).max(1) as usize;
            let needed = advice.width().div_ceil(width).clamp(1, 3) as u16;
            let room = meter_area
                .height
                .saturating_sub(TuningLayoutPlan::MIN_FULL_METER_ROWS);
            let rows = if room >= 2 {
                needed.min(room).max(2)
            } else if meter_area.height > 1 {
                1
            } else {
                0
            };
            if rows > 0 {
                meter_area.height -= rows;
                Paragraph::new(advice.clone())
                    .alignment(Alignment::Center)
                    .wrap(Wrap { trim: true })
                    .render(
                        Rect {
                            x: meter_area.x + 1,
                            y: meter_area.y + meter_area.height,
                            width: meter_area.width.saturating_sub(2),
                            height: rows,
                        },
                        buf,
                    );
            }
        }
        if self.shows_mute_level() {
            MuteLevel::new(self.mute_level).render(meter_area, buf);
        } else if self.awaits_start_pitch() {
            // No target yet: nothing to judge.
            Meter::listening()
                .tolerance(self.tolerance)
                .render(meter_area, buf);
        } else {
            let meter = if self.detected_freq.is_some() {
                Meter::new(self.cents_deviation)
                    .tolerance(self.tolerance)
                    .smoothed(self.needle_trail.smoothed())
                    .trail(self.needle_trail.trail())
                    .flashing(self.lock_anim.is_flashing())
                    .settling(self.is_settling())
            } else {
                Meter::listening().tolerance(self.tolerance)
            };
            meter.render(meter_area, buf);
        }

        // Help text
        if let Some(help_area) = areas.help {
            let help_text = match self.fix_back {
                Some(back) => format!(
                    "{} Confirm  {} Back  {} Verify  {} Back to note {} now",
                    Shortcuts::SPACE,
                    Shortcuts::BACK,
                    Shortcuts::VERIFY,
                    Shortcuts::ESC,
                    back
                ),
                None => {
                    let full = format!(
                        "{} Confirm  {} Back  {} Progress  {} Skip  {} Fix  {} Verify  {} Chord  {} Menu  {} Quit",
                        Shortcuts::SPACE,
                        Shortcuts::BACK,
                        Shortcuts::PIANO,
                        Shortcuts::SKIP,
                        Shortcuts::FIX,
                        Shortcuts::VERIFY,
                        Shortcuts::CHORD,
                        Shortcuts::ESC,
                        Shortcuts::QUIT
                    );
                    // Narrow: Progress goes, then Chord (both stay in
                    // the ? help).
                    let fits = |t: &String| t.chars().count() <= help_area.width as usize;
                    let no_progress = format!(
                        "{} Confirm  {} Back  {} Skip  {} Fix  {} Verify  {} Chord  {} Menu  {} Quit",
                        Shortcuts::SPACE,
                        Shortcuts::BACK,
                        Shortcuts::SKIP,
                        Shortcuts::FIX,
                        Shortcuts::VERIFY,
                        Shortcuts::CHORD,
                        Shortcuts::ESC,
                        Shortcuts::QUIT
                    );
                    if fits(&full) {
                        full
                    } else if fits(&no_progress) {
                        no_progress
                    } else {
                        format!(
                            "{} Confirm  {} Back  {} Skip  {} Fix  {} Verify  {} Menu  {} Quit",
                            Shortcuts::SPACE,
                            Shortcuts::BACK,
                            Shortcuts::SKIP,
                            Shortcuts::FIX,
                            Shortcuts::VERIFY,
                            Shortcuts::ESC,
                            Shortcuts::QUIT
                        )
                    }
                }
            };
            let help = Paragraph::new(help_text)
                .style(Theme::muted())
                .alignment(Alignment::Center);
            help.render(help_area, buf);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_help_line_offers_the_menu_and_fits_80_columns() {
        for (width, progress, chord) in [(110u16, true, true), (100, false, true), (80, false, false)] {
            let screen = TuningScreen::new("A4", 0, 88, 440.0, 1, 69);
            let area = Rect::new(0, 0, width, 30);
            let mut buf = Buffer::empty(area);
            (&screen).render(area, &mut buf);
            let text: String = (0..30)
                .map(|y| (0..width).map(|x| buf[(x, y)].symbol()).collect::<String>() + "\n")
                .collect();
            assert!(text.contains("[Esc] Menu  [Q] Quit"), "{text}");
            assert!(text.contains("[F] Fix  [V] Verify"), "{text}");
            assert_eq!(text.contains("[P] Progress"), progress, "{text}");
            assert_eq!(text.contains("[C] Chord"), chord, "{text}");
        }
    }

    fn render_to_string(screen: &TuningScreen, width: u16, height: u16) -> String {
        let area = Rect::new(0, 0, width, height);
        let mut buf = Buffer::empty(area);
        screen.render(area, &mut buf);
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn monochord_screen() -> TuningScreen {
        // A0 (MIDI 21) is a single-string note: no muting step, meter visible
        TuningScreen::new("A0", 87, 88, 27.5, 1, 21)
    }

    #[test]
    fn test_stock_80x24_shows_everything_including_the_piano() {
        // Issue #31: a stock 80x24 terminal (inner 78x22) used to drop the
        // piano entirely (the old full layout needed >=28 rows). The
        // tightened layout (capped instructions, flexible meter, single
        // header spacer) must now fit piano + glyph + instructions + meter
        // + help all at once at this size.
        let screen = monochord_screen();
        let rendered = render_to_string(&screen, 80, 24);

        assert!(!rendered.contains("Terminal too small"));
        assert!(rendered.contains("Listening..."), "meter must be visible");
        assert!(rendered.contains("Confirm"), "help line must be visible");
        assert!(rendered.contains('╚'), "piano must survive at 80x24");
        assert!(
            rendered.contains('█'),
            "note glyph must also survive at 80x24"
        );
    }

    #[test]
    fn test_full_terminal_shows_piano() {
        let screen = monochord_screen();
        let rendered = render_to_string(&screen, 110, 30);

        assert!(rendered.contains('╚'), "piano visible");
        assert!(rendered.contains("Listening..."));
    }

    #[test]
    fn test_moderately_small_terminal_degrades_instead_of_a_hard_wall() {
        // Issue #31's flagged regression: 18-20 *inner* rows used to hit
        // the "too small" wall. This is even smaller (inner ~8 rows) and
        // must still render real content, not a message.
        let screen = monochord_screen();
        let rendered = render_to_string(&screen, 80, 10);

        assert!(!rendered.contains("Terminal too small"));
        assert!(
            rendered.contains("Listening..."),
            "meter must still be visible when everything else is dropped"
        );
    }

    #[test]
    fn test_extremely_narrow_terminal_still_shows_the_message() {
        // Inner width 19, just below the 20-column wall; wide enough
        // overall (21 cols) that the first line isn't clipped.
        let screen = monochord_screen();
        let rendered = render_to_string(&screen, 21, 25);

        assert!(rendered.contains("Terminal too small"));
        assert!(
            rendered.contains("Need at least"),
            "message should state the required dimensions"
        );
    }

    #[test]
    fn test_too_small_message_reports_current_dimensions() {
        // Inner height 2, below the 3-row wall; plenty of width so the
        // message renders without clipping.
        let screen = monochord_screen();
        let rendered = render_to_string(&screen, 80, 4);
        assert!(
            rendered.contains("78x2"),
            "expected the actual inner dimensions in the message:\n{rendered}"
        );
    }

    #[test]
    fn test_configured_tolerance_widens_in_tune_zone() {
        // +8 cents: out of tune at the default 5-cent tolerance...
        let mut screen = monochord_screen();
        screen.update(27.63, 8.0);
        let rendered = render_to_string(&screen, 80, 24);
        assert!(rendered.contains("Loosen"), "hint shown outside tolerance");

        // ...but in tune once the configured tolerance is 10 cents
        screen.set_tolerance(10.0);
        let rendered = render_to_string(&screen, 80, 24);
        assert!(
            !rendered.contains("Loosen") && !rendered.contains("Tighten"),
            "no hint inside the configured tolerance"
        );
    }

    // -- hero screen: note glyph, needle animation, lock flash (issue #32) --

    #[test]
    fn test_note_glyph_renders_in_the_header() {
        let screen = monochord_screen();
        let rendered = render_to_string(&screen, 80, 24);
        assert!(
            rendered.contains('█'),
            "expected the large note glyph's block characters in the header"
        );
    }

    /// Whether any glyph-ink cell ('█') in the rendered screen carries the
    /// `BOLD` modifier - the note glyph's "locked" style, distinguishing it
    /// from the plain accent style used before a lock. Checked via the
    /// modifier (not color) so the assertion holds under `NO_COLOR`, where
    /// every fg color collapses to the same `Reset`.
    fn any_glyph_ink_is_bold(screen: &TuningScreen, width: u16, height: u16) -> bool {
        let area = Rect::new(0, 0, width, height);
        let mut buf = Buffer::empty(area);
        screen.render(area, &mut buf);
        (0..height).any(|y| {
            (0..width).any(|x| {
                let cell = &buf[(x, y)];
                cell.symbol() == "█" && cell.style().add_modifier.contains(Modifier::BOLD)
            })
        })
    }

    #[test]
    fn test_note_glyph_is_not_bold_before_any_lock() {
        let mut screen = monochord_screen();
        screen.update(27.5, 2.0); // within default 5-cent tolerance, but no ticks yet
        assert!(!any_glyph_ink_is_bold(&screen, 80, 24));
    }

    #[test]
    fn test_note_glyph_turns_bold_once_locked() {
        let mut screen = monochord_screen();
        screen.update(27.5, 2.0); // within default 5-cent tolerance

        // The lock waits for the strike's attack to pass (grey needle).
        let mut now = Instant::now() + settle_time(21);
        for _ in 0..(LockAnimation::FLASH_FRAMES as u32 + 2) {
            now += Duration::from_millis(16);
            screen.advance_animation(now);
        }

        assert!(
            any_glyph_ink_is_bold(&screen, 80, 24),
            "glyph must switch to the locked style once the lock holds"
        );
    }

    /// Whether the meter area shows "(settling)".
    fn shows_settling(screen: &TuningScreen) -> bool {
        let area = Rect::new(0, 0, 80, 24);
        let mut buf = Buffer::empty(area);
        screen.render(area, &mut buf);
        (0..24).any(|y| {
            (0..80)
                .map(|x| buf[(x, y)].symbol().to_string())
                .collect::<String>()
                .contains("(settling)")
        })
    }

    #[test]
    fn the_needle_is_grey_while_the_strike_settles() {
        let mut screen = monochord_screen(); // A0: 2 s
        let t0 = Instant::now();
        screen.advance_animation(t0);
        screen.update(27.5, -4.0); // first reading after silence: a strike
        screen.advance_animation(t0 + Duration::from_millis(500));
        assert!(screen.is_settling());
        assert!(shows_settling(&screen));
        screen.advance_animation(t0 + settle_time(21) + Duration::from_millis(50));
        assert!(!screen.is_settling());
        assert!(!shows_settling(&screen));

        // A re-strike while it still sounds: grey again.
        let t1 = t0 + Duration::from_secs(5);
        screen.note_strike(t1);
        screen.advance_animation(t1 + Duration::from_millis(100));
        assert!(screen.is_settling());

        // Silence, then the next strike's first reading: grey again.
        screen.advance_animation(t1 + Duration::from_secs(4));
        assert!(!screen.is_settling());
        screen.clear();
        assert!(!screen.is_settling(), "nothing to grey while listening");
        screen.update(27.5, 1.0);
        screen.advance_animation(t1 + Duration::from_millis(4100));
        assert!(screen.is_settling());
    }

    #[test]
    fn settle_time_follows_the_register() {
        assert_eq!(settle_time(40), Duration::from_millis(2000)); // E2
        assert_eq!(settle_time(60), Duration::from_millis(1000)); // C4
        assert_eq!(settle_time(86), Duration::from_millis(400)); // D6
        assert_eq!(settle_time(108), Duration::from_millis(200)); // C8
    }

    #[test]
    fn test_advance_animation_does_not_panic_without_a_prior_tick() {
        // Guards the `last_tick == None` first-call path.
        let mut screen = monochord_screen();
        screen.update(27.5, 2.0);
        screen.advance_animation(Instant::now());
    }

    #[test]
    fn test_render_smoke_across_sizes_does_not_panic() {
        let mut screen = monochord_screen();
        screen.update(27.63, 3.0);
        screen.advance_animation(Instant::now());

        for (w, h) in [
            (0, 0),
            (1, 1),
            (10, 5),
            (19, 20), // just under the width gate
            (20, 2),  // just under the height gate
            (20, 3),  // exactly at both gates
            (40, 8),
            (40, 12),
            (40, 16),
            (60, 21),  // just below the full-plan floor
            (78, 22),  // stock 80x24 minus border
            (108, 28), // old full layout threshold
            (200, 60),
        ] {
            let _ = render_to_string(&screen, w, h);
        }
    }

    // -- graceful small-terminal degradation (issue #31) --

    mod layout_plan {
        use super::*;

        #[test]
        fn test_generous_height_shows_everything() {
            let plan = TuningLayoutPlan::compute(40);
            assert_eq!(
                plan,
                TuningLayoutPlan {
                    show_piano: true,
                    show_glyph: true,
                    show_instructions: true,
                    show_help: true,
                }
            );
        }

        #[test]
        fn test_stock_80x24_inner_height_keeps_everything() {
            // 80x24 terminal -> inner height 22 (2 rows for the border).
            // The whole point of issue #31: the piano must survive here.
            let plan = TuningLayoutPlan::compute(22);
            assert!(plan.show_piano, "piano must survive at 80x24");
            assert!(plan.show_glyph);
            assert!(plan.show_instructions);
            assert!(plan.show_help);
        }

        #[test]
        fn test_drops_piano_first() {
            // Enough for glyph+instructions+help+full meter, not for piano too.
            let plan = TuningLayoutPlan::compute(20);
            assert!(!plan.show_piano);
            assert!(plan.show_glyph);
            assert!(plan.show_instructions);
            assert!(plan.show_help);
        }

        #[test]
        fn test_drops_glyph_next() {
            let plan = TuningLayoutPlan::compute(15);
            assert!(!plan.show_piano);
            assert!(!plan.show_glyph);
            assert!(plan.show_instructions);
            assert!(plan.show_help);
        }

        #[test]
        fn test_drops_instructions_next() {
            let plan = TuningLayoutPlan::compute(11);
            assert!(!plan.show_piano);
            assert!(!plan.show_glyph);
            assert!(!plan.show_instructions);
            assert!(plan.show_help);
        }

        #[test]
        fn test_drops_help_last() {
            let plan = TuningLayoutPlan::compute(7);
            assert!(!plan.show_piano);
            assert!(!plan.show_glyph);
            assert!(!plan.show_instructions);
            assert!(!plan.show_help);
        }

        #[test]
        fn test_leanest_plan_used_below_its_own_floor_without_panicking() {
            // Height 0: even the leanest combination needs more than this,
            // but `compute` must still return *something* rather than panic.
            let plan = TuningLayoutPlan::compute(0);
            assert_eq!(
                plan,
                TuningLayoutPlan {
                    show_piano: false,
                    show_glyph: false,
                    show_instructions: false,
                    show_help: false,
                }
            );
        }

        #[test]
        fn test_dropping_is_monotonic_as_height_shrinks() {
            // Once something is dropped at some height, it must stay dropped
            // at every smaller height too (no flickering back in).
            let heights = [40, 22, 21, 20, 19, 16, 15, 12, 11, 8, 7, 6, 3, 0];
            let mut prev = TuningLayoutPlan::compute(heights[0]);
            for &h in &heights[1..] {
                let plan = TuningLayoutPlan::compute(h);
                assert!(
                    !plan.show_piano || prev.show_piano,
                    "piano reappeared at h={h}"
                );
                assert!(
                    !plan.show_glyph || prev.show_glyph,
                    "glyph reappeared at h={h}"
                );
                assert!(
                    !plan.show_instructions || prev.show_instructions,
                    "instructions reappeared at h={h}"
                );
                assert!(
                    !plan.show_help || prev.show_help,
                    "help reappeared at h={h}"
                );
                prev = plan;
            }
        }
    }

    mod layout_areas_tests {
        use super::*;

        #[test]
        fn test_meter_absorbs_extra_space_beyond_the_fixed_elements() {
            // Issue #32 deferred item: the meter gets a flexible `Min`
            // constraint instead of a fixed height, so extra room grows it
            // rather than the instructions panel.
            let plan = TuningLayoutPlan {
                show_piano: false,
                show_glyph: true,
                show_instructions: true,
                show_help: true,
            };
            let small = layout_areas(Rect::new(0, 0, 40, 16), plan);
            let large = layout_areas(Rect::new(0, 0, 40, 26), plan);

            assert_eq!(small.header.height, 5);
            assert_eq!(small.instructions.unwrap().height, 4);
            assert_eq!(large.header.height, 5, "header stays fixed");
            assert_eq!(
                large.instructions.unwrap().height,
                4,
                "instructions stay capped, not absorbing the extra space"
            );
            assert!(
                large.meter.height > small.meter.height,
                "the meter should grow with the extra space: {} vs {}",
                large.meter.height,
                small.meter.height
            );
        }

        #[test]
        fn test_dropped_elements_have_no_area() {
            let plan = TuningLayoutPlan {
                show_piano: false,
                show_glyph: false,
                show_instructions: false,
                show_help: false,
            };
            let areas = layout_areas(Rect::new(0, 0, 40, 10), plan);
            assert!(areas.piano.is_none());
            assert!(areas.instructions.is_none());
            assert!(areas.help.is_none());
            assert_eq!(
                areas.header.height, 1,
                "plain 1-row header without the glyph"
            );
        }

        #[test]
        fn test_piano_area_gets_its_keys_and_name_line() {
            let plan = TuningLayoutPlan {
                show_piano: true,
                show_glyph: true,
                show_instructions: true,
                show_help: true,
            };
            let areas = layout_areas(Rect::new(0, 0, 40, 22), plan);
            assert_eq!(areas.piano.unwrap().height, Piano::LABELED_ROWS);
        }
    }

    mod too_small_message {
        use super::*;

        #[test]
        fn test_centered_start_centers_when_content_fits() {
            assert_eq!(centered_start(80, 20), 30);
        }

        #[test]
        fn test_centered_start_saturates_instead_of_underflowing() {
            // Content wider than the container must not panic or wrap
            // around via unsigned underflow.
            assert_eq!(centered_start(5, 20), 0);
        }

        #[test]
        fn test_centered_start_zero_container_does_not_panic() {
            assert_eq!(centered_start(0, 0), 0);
        }
    }

    // -- muting-step level/VU indicator (issue #32 deferred item) --

    fn bichord_screen() -> TuningScreen {
        // D#2, 2 strings: starts at the MuteBichord step.
        TuningScreen::new("D#2", 10, 88, 77.8, 2, 39)
    }

    #[test]
    fn test_shows_mute_level_true_during_muting_step() {
        let screen = bichord_screen();
        assert_eq!(screen.tuning_step(), Some(TuningStep::MuteBichord));
        assert!(screen.shows_mute_level());
    }

    #[test]
    fn test_shows_mute_level_false_once_past_the_muting_step() {
        let mut screen = bichord_screen();
        assert!(screen.next_step(), "must advance to TuneBichord");
        assert_eq!(screen.tuning_step(), Some(TuningStep::TuneBichord));
        assert!(!screen.shows_mute_level());
    }

    #[test]
    fn test_shows_mute_level_false_for_monochord_notes() {
        let screen = monochord_screen();
        assert_eq!(screen.tuning_step(), None);
        assert!(!screen.shows_mute_level());
    }

    #[test]
    fn test_mute_level_defaults_to_zero() {
        let screen = bichord_screen();
        assert_eq!(screen.mute_level(), 0.0);
    }

    #[test]
    fn test_set_mute_level_clamps_to_unit_range() {
        let mut screen = bichord_screen();
        screen.set_mute_level(1.5);
        assert_eq!(screen.mute_level(), 1.0);
        screen.set_mute_level(-0.5);
        assert_eq!(screen.mute_level(), 0.0);
        screen.set_mute_level(0.42);
        assert_eq!(screen.mute_level(), 0.42);
    }

    #[test]
    fn test_clear_resets_mute_level() {
        let mut screen = bichord_screen();
        screen.set_mute_level(0.8);
        screen.clear();
        assert_eq!(screen.mute_level(), 0.0);
    }

    // -- last confident reading (issue #80) --

    #[test]
    fn test_last_confident_cents_is_none_before_any_reading() {
        let screen = monochord_screen();
        assert_eq!(screen.last_confident_cents(), None);
    }

    #[test]
    fn test_last_confident_cents_survives_clear() {
        // Issue #80: silence must not erase the strike's reading - confirming
        // after the note decays is the normal thing to do.
        let mut screen = monochord_screen();
        screen.update(27.63, 8.0);
        screen.clear();

        assert_eq!(screen.cents(), 0.0, "the live value still resets");
        assert_eq!(screen.last_confident_cents(), Some(8.0));
    }

    #[test]
    fn test_last_confident_cents_follows_the_latest_reading() {
        let mut screen = monochord_screen();
        screen.update(27.55, 3.0);
        screen.update(27.63, 8.0);
        assert_eq!(screen.last_confident_cents(), Some(8.0));
    }

    #[test]
    fn test_muting_step_renders_level_indicator_not_a_blank_meter() {
        let mut screen = bichord_screen();
        screen.set_mute_level(0.7);
        let rendered = render_to_string(&screen, 80, 24);

        assert!(
            !rendered.contains("Listening..."),
            "the normal meter must not render during a muting step"
        );
        assert!(
            rendered.contains("Muting"),
            "expected the level indicator's label in the meter area, got:\n{rendered}"
        );
    }

    #[test]
    fn test_tune_step_renders_normal_meter_not_the_level_indicator() {
        let mut screen = bichord_screen();
        screen.next_step(); // TuneBichord: no longer muting
        let rendered = render_to_string(&screen, 80, 24);

        assert!(rendered.contains("Listening..."), "normal meter expected");
    }

    /// Cents of `freq` over `target`.
    fn cents_of(freq: f32, target: f32) -> f32 {
        1200.0 * (freq / target).log2()
    }

    /// `target` moved by `cents`.
    fn moved(target: f32, cents: f32) -> f32 {
        target * 2f32.powf(cents / 1200.0)
    }

    #[test]
    fn test_unisons_by_needle_match_the_first_strings_reading() {
        let note = 196.0;
        let mut screen = TuningScreen::new("G3", 0, 88, note, 3, 55);
        screen.set_unison(UnisonMethod::Needle);
        assert!(screen.next_step(), "mute -> center");
        let center = moved(note, -1.0);
        screen.update(center, cents_of(center, note));
        assert!(screen.next_step(), "center -> left");
        assert_eq!(screen.tuning_step(), Some(TuningStep::TuneLeft));
        assert!(
            (screen.target_freq() - center).abs() < 1e-4,
            "left matches the center"
        );
        assert!((screen.detection_center() - center).abs() < 1e-4);
        assert_eq!(
            screen.last_confident_cents(),
            None,
            "the left string is judged afresh"
        );
        assert!((screen.reference_cents().unwrap() + 1.0).abs() < 0.01);
        let left = moved(center, 0.4);
        screen.update(left, cents_of(left, screen.target_freq()));
        assert!((screen.last_confident_cents().unwrap() - 0.4).abs() < 0.01);
        assert!(
            (screen.note_cents().unwrap() + 0.6).abs() < 0.01,
            "saved vs the note"
        );
        assert!(screen.next_step(), "left -> right");
        assert!(
            (screen.target_freq() - center).abs() < 1e-4,
            "right matches the center too"
        );
        let line = screen.reference_line().unwrap();
        assert!(line.contains("center string's reading (-1.0 c"), "{line}");
        // Back to the center string: the note's target again.
        assert!(screen.prev_step() && screen.prev_step());
        assert_eq!(screen.tuning_step(), Some(TuningStep::TuneCenter));
        assert!((screen.target_freq() - note).abs() < 1e-4);
        assert_eq!(screen.reference_line(), None);
    }

    #[test]
    fn test_unisons_by_ear_keep_the_notes_target() {
        let note = 196.0;
        let mut screen = TuningScreen::new("G3", 0, 88, note, 3, 55);
        screen.next_step();
        let center = moved(note, -1.0);
        screen.update(center, cents_of(center, note));
        screen.next_step();
        assert!((screen.target_freq() - note).abs() < 1e-4);
        assert_eq!(screen.reference_line(), None);
        assert!(
            screen.last_confident_cents().is_some(),
            "unchanged behaviour"
        );
    }

    #[test]
    fn test_unison_by_needle_without_a_first_reading_uses_the_notes_target() {
        let note = 207.0;
        let mut screen = TuningScreen::new("G#3", 0, 88, note, 2, 56);
        screen.set_unison(UnisonMethod::Needle);
        screen.next_step(); // mute -> left
        screen.next_step(); // left (no reading) -> right
        assert_eq!(screen.tuning_step(), Some(TuningStep::TuneBichordRight));
        assert!((screen.target_freq() - note).abs() < 1e-4);
        let line = screen.reference_line().unwrap();
        assert!(line.contains("No reading of the left string"), "{line}");
    }

    #[test]
    fn test_raise_note_close_to_its_target_goes_straight_to_it() {
        let target = 440.0;
        for (start_cents, expected_target) in [(-10.0, 440.0), (5.0, 440.0)] {
            let mut screen = TuningScreen::new("A4", 0, 88, target, 1, 69);
            screen.set_raise(start_cents, 20.0);
            let start = target * 2f32.powf(start_cents / 1200.0);
            let t0 = Instant::now();
            screen.feed_start_reading(start, t0); // the strike begins
            for i in 0..=START_READINGS {
                screen.feed_start_reading(start, t0 + Duration::from_millis(700 + 100 * i as u64));
            }
            assert!(!screen.awaits_start_pitch());
            assert!((screen.target_freq() - expected_target).abs() < 1e-3);
            assert_eq!(screen.raise_remaining(), Some(0.0));
        }
    }

    #[test]
    fn test_start_pitch_skips_the_attack_by_register() {
        // A0: the first second is the attack, sharp and unsteady; the
        // start is read on the steady part after it.
        let mut screen = TuningScreen::new("A0", 0, 88, 27.5, 1, 21);
        screen.set_raise(-25.0, 10.0);
        let steady = 27.5 * 2f32.powf(-25.0 / 1200.0);
        let attack = steady * 2f32.powf(6.0 / 1200.0);
        let t0 = Instant::now();
        for i in 0..9u64 {
            let at = t0 + Duration::from_millis(100 * i);
            assert!(!screen.feed_start_reading(attack, at), "attack left out");
        }
        let text = render_to_string(&screen, 80, 24);
        assert!(
            text.contains("(skipping the attack)..."),
            "whole line: {text}"
        );
        let mut taken = false;
        for i in 10..10 + START_READINGS as u64 {
            taken = screen.feed_start_reading(steady, t0 + Duration::from_millis(100 * i));
        }
        assert!(taken);
        let raised = 1200.0 * (screen.target_freq() / steady).log2();
        assert!(
            (raised - 10.0).abs() < 0.05,
            "from the steady pitch: {raised}"
        );

        // Silence before the start is read: the next strike skips its
        // attack again.
        let mut screen = TuningScreen::new("A0", 0, 88, 27.5, 1, 21);
        screen.set_raise(-25.0, 10.0);
        screen.feed_start_reading(steady, t0);
        screen.feed_start_reading(steady, t0 + Duration::from_millis(1100));
        screen.clear();
        let later = t0 + Duration::from_secs(5);
        assert!(!screen.feed_start_reading(steady, later));
        for i in 1..=START_READINGS as u64 {
            assert!(!screen.feed_start_reading(steady, later + Duration::from_millis(100 * i)));
        }
        assert!(
            screen.awaits_start_pitch(),
            "still in the new strike's attack"
        );

        // The treble decays fast: a short skip.
        let mut screen = TuningScreen::new("C6", 0, 88, 1046.5, 1, 84);
        screen.set_raise(-25.0, 10.0);
        let c6 = 1046.5 * 2f32.powf(-25.0 / 1200.0);
        screen.feed_start_reading(c6, t0);
        for i in 0..START_READINGS as u64 {
            screen.feed_start_reading(c6, t0 + Duration::from_millis(250 + 20 * i));
        }
        assert!(!screen.awaits_start_pitch(), "read within 0.35 s");

        // From C7 up, none: C8 can fade within 0.3 s, so the start is read
        // from the strike's first readings.
        let mut screen = TuningScreen::new("C8", 0, 88, 4186.0, 1, 108);
        screen.set_raise(-25.0, 10.0);
        let c8 = 4186.0 * 2f32.powf(-25.0 / 1200.0);
        for i in 0..START_READINGS as u64 {
            screen.feed_start_reading(c8, t0 + Duration::from_millis(20 * i));
        }
        assert!(!screen.awaits_start_pitch(), "read within 0.1 s");

        let mut screen = TuningScreen::new("C7", 0, 88, 2093.0, 1, 96);
        screen.set_raise(-25.0, 10.0);
        let c7 = 2093.0 * 2f32.powf(-25.0 / 1200.0);
        screen.feed_start_reading(c7, t0);
        for i in 0..START_READINGS as u64 {
            screen.feed_start_reading(c7, t0 + Duration::from_millis(250 + 20 * i));
        }
        assert!(!screen.awaits_start_pitch(), "read within 0.35 s");
    }

    #[test]
    fn test_start_spread_is_wider_in_the_bass() {
        // Readings 3 c apart: taken on A0 (bass jitter), not on A4.
        for (name, midi, nominal, taken) in [("A0", 21, 27.5, true), ("A4", 69, 440.0, false)] {
            let mut screen = TuningScreen::new(name, midi as usize - 21, 88, nominal, 1, midi);
            screen.set_raise(-25.0, 10.0);
            let base = nominal * 2f32.powf(-25.0 / 1200.0);
            let t0 = Instant::now();
            screen.feed_start_reading(base, t0);
            for (i, c) in [0.0, 3.0, 1.0, 2.5, 0.5].into_iter().enumerate() {
                let hz = base * 2f32.powf(c / 1200.0);
                screen.feed_start_reading(hz, t0 + Duration::from_millis(1100 + 100 * i as u64));
            }
            assert_eq!(!screen.awaits_start_pitch(), taken, "{name}");
        }
    }

    #[test]
    fn test_unsteady_start_readings_are_not_taken() {
        let mut screen = TuningScreen::new("A4", 0, 88, 440.0, 1, 69);
        screen.set_raise(-60.0, 20.0);
        let t0 = Instant::now();
        screen.feed_start_reading(425.0, t0);
        for (i, hz) in [425.0, 426.0, 427.0, 428.0, 429.0].into_iter().enumerate() {
            assert!(
                !screen.feed_start_reading(hz, t0 + Duration::from_millis(700 + 100 * i as u64))
            );
        }
        assert!(screen.awaits_start_pitch());
        let text = render_to_string(&screen, 80, 24);
        assert!(text.contains("Pitch raise: let it ring"), "{text}");
    }
}
