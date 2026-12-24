//! Piano profiling screen for measuring deviation of all 88 keys.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use ratatui::{
    buffer::Buffer,
    layout::{Alignment, Constraint, Layout, Rect},
    style::Modifier,
    text::{Line, Span},
    widgets::{Block, Borders, Paragraph, Widget},
};

use crate::audio::Partial;
use crate::tuning::notes::{Note, NOTES};
use crate::tuning::profile::PianoProfile;
use crate::tuning::temperament::Temperament;
use crate::ui::components::{Meter, NeedleTrail, Piano, Progress};
use crate::ui::theme::{Shortcuts, Theme};

/// Profiling screen for measuring all 88 keys sequentially.
pub struct ProfilingScreen {
    /// Current note index (0-87, chromatic order A0→C8).
    current_note_idx: usize,
    /// Current detected frequency.
    current_freq: Option<f32>,
    /// Current cents deviation.
    current_cents: Option<f32>,
    /// Current pitch-detection confidence, alongside `current_freq`/
    /// `current_cents` (set/cleared together so a confirmed note always has
    /// all three or none).
    current_confidence: Option<f32>,
    /// Target frequency for the current note. Kept in sync by App so the
    /// info panel shows the same target the meter's cents are computed from.
    target_freq: f32,
    /// In-tune tolerance in cents (from config; drives the meter zone).
    tolerance: f32,
    /// Partials measured for the current reading, reduced from every frame
    /// captured since the last note advance (issue #86). Set by `App`
    /// alongside `update`, once a raw audio window is available to run the
    /// FFT analyzer against; empty until then, or after
    /// `confirm_note`/`skip_note`/`go_back`.
    current_partials: Vec<Partial>,
    /// The raw per-frame partial captures `current_partials` is reduced from
    /// (issue #86). The analyzer runs once per pitch update and each run is
    /// noisy, so a confirmed note is fitted from the median across the
    /// strike's frames instead of whichever one happened to arrive last.
    /// Reset on a note advance only - NOT by `clear`, which fires whenever a
    /// frame drops below the confidence floor, i.e. mid-strike.
    ///
    /// Each frame keeps the pitch it was read at. The previous key can still
    /// be ringing when the note advances, and its frames must not count
    /// towards the new strike (issue #96).
    partial_frames: Vec<(f32, Vec<Partial>)>,
    /// The profile being built.
    profile: PianoProfile,
    /// Needle smoothing and trail, as on the tuning screen (issue #32), so
    /// the meter glides between the ~10 Hz readings instead of jumping.
    /// Display only: a confirm still records the reading itself.
    needle_trail: NeedleTrail,
    /// Last render tick, for the smoothing's time step.
    last_tick: Option<Instant>,
    /// Whether the target (and the needle against it) is shown. Off while
    /// the final targets can't exist yet: a stretch fitted from the profile
    /// being made (`register`, `profile`, `wide`) - showing the Railsback
    /// stand-in would suggest targets that are not the ones tuned to.
    show_target: bool,
    /// The current note's latest readings (Hz), for the stability shown
    /// when the target is hidden.
    recent_freqs: Vec<f32>,
    /// Whether the note is still sounding: `false` once the detector
    /// reports silence. The reading itself is kept (see [`Self::clear`]).
    sounding: bool,
    /// Pitch check before the 88 keys: index into [`PITCH_CHECK_MIDI`] of
    /// the reference note being read, `None` once done (or never started).
    pitch_check: Option<usize>,
    /// The reference notes' offsets from their targets: (MIDI, cents).
    check_offsets: Vec<(u8, f32)>,
    /// How many strings each note has, for the note line.
    stringing: crate::tuning::Stringing,
}

/// Pitch-check notes, in the order asked: A4 (read over the whole range,
/// so a piano far off pitch is found), then A2 and A5 (searched around
/// A4's offset), for how bass and treble drift from it.
pub const PITCH_CHECK_MIDI: [u8; 3] = [69, 45, 81];

/// `cents` folded into -600..=600: a piano is never an octave off, so a
/// reading an octave away (a partial, a sub-harmonic) is the same pitch.
fn fold_octaves(cents: f32, around: f32) -> f32 {
    cents - 1200.0 * ((cents - around) / 1200.0).round()
}

/// Readings that must agree for a reading to count as stable.
const STABLE_READINGS: usize = 5;
/// Spread (cents, highest minus lowest) of those readings to be stable.
const STABLE_SPREAD_CENTS: f32 = 2.0;

impl ProfilingScreen {
    /// Create a new profiling screen.
    pub fn new() -> Self {
        Self {
            current_note_idx: 0,
            current_freq: None,
            current_cents: None,
            current_confidence: None,
            // NOTE: pre-sync default only; App overwrites this via
            // set_target_freq with the stretch/a4-adjusted target
            target_freq: Temperament::new().frequency(NOTES[0].midi),
            tolerance: crate::config::DEFAULT_TOLERANCE_CENTS,
            current_partials: Vec::new(),
            partial_frames: Vec::new(),
            profile: PianoProfile::new(),
            needle_trail: NeedleTrail::new(),
            last_tick: None,
            show_target: true,
            recent_freqs: Vec::new(),
            sounding: false,
            pitch_check: None,
            check_offsets: Vec::new(),
            stringing: crate::tuning::Stringing::default(),
        }
    }

    /// This piano's stringing, for the "Strings: N" of the note line.
    pub fn set_stringing(&mut self, stringing: crate::tuning::Stringing) {
        self.stringing = stringing;
    }

    /// Start with the pitch check (A4, A2, A5) before the 88 keys.
    pub fn start_pitch_check(&mut self) {
        self.pitch_check = Some(0);
        self.check_offsets.clear();
        self.profile.pitch_check.clear();
    }

    /// Continue `profile`, a profiling stopped midway: at the key after the
    /// last one measured, without the pitch check (its offsets, kept in the
    /// profile, still guide the search).
    pub fn resume(profile: PianoProfile) -> Self {
        let mut screen = Self::new();
        screen.current_note_idx = profile.resume_index();
        screen.check_offsets = profile.pitch_check.clone();
        screen.profile = profile;
        screen
    }

    /// Leave the pitch check without measuring (as if every check note
    /// were skipped).
    pub fn skip_pitch_check(&mut self) {
        while let Some(step) = self.pitch_check {
            self.next_check(step);
        }
    }

    /// Whether the pitch check is in progress.
    pub fn is_checking_pitch(&self) -> bool {
        self.pitch_check.is_some()
    }

    /// The reference offsets measured by the pitch check: (MIDI, cents).
    pub fn check_offsets(&self) -> &[(u8, f32)] {
        &self.check_offsets
    }

    /// MIDI note being read now: the pitch-check note, else the key.
    pub fn current_midi(&self) -> u8 {
        match self.pitch_check {
            Some(step) => PITCH_CHECK_MIDI[step],
            None => self.current_note().midi,
        }
    }

    /// The offset (cents) the current key is expected at: the previous
    /// key's, if it was measured (the piano drifts slowly along the
    /// keyboard), else the pitch check's, interpolated between its notes;
    /// 0 without either.
    pub fn expected_offset(&self) -> f32 {
        if let Some(step) = self.pitch_check {
            // A2 and A5 are searched around A4's offset.
            return if step == 0 {
                0.0
            } else {
                self.check_offsets
                    .iter()
                    .find(|(m, _)| *m == PITCH_CHECK_MIDI[0])
                    .map(|&(_, c)| c)
                    .unwrap_or(0.0)
            };
        }
        let idx = self.current_note_idx;
        if let Some(previous) = idx
            .checked_sub(1)
            .and_then(|i| self.profile.notes[i].as_ref())
        {
            return previous.cents;
        }
        let midi = self.current_note().midi as f32;
        let mut points: Vec<(f32, f32)> = self
            .check_offsets
            .iter()
            .map(|&(m, c)| (m as f32, c))
            .collect();
        points.sort_by(|a, b| a.0.total_cmp(&b.0));
        match points.as_slice() {
            [] => 0.0,
            [(_, c)] => *c,
            _ => {
                let first = points[0];
                let last = points[points.len() - 1];
                if midi <= first.0 {
                    first.1
                } else if midi >= last.0 {
                    last.1
                } else {
                    let w = points.windows(2).find(|w| midi <= w[1].0).unwrap();
                    let t = (midi - w[0].0) / (w[1].0 - w[0].0);
                    w[0].1 + t * (w[1].1 - w[0].1)
                }
            }
        }
    }

    /// Frequency the detection should search around: the target moved by
    /// [`Self::expected_offset`]. `None` for the first pitch-check note,
    /// read over the whole range.
    pub fn detection_center(&self) -> Option<f32> {
        if self.pitch_check == Some(0) {
            return None;
        }
        Some(self.target_freq * 2f32.powf(self.expected_offset() / 1200.0))
    }

    /// Record the pitch-check note being read (Space). Returns `false`
    /// without a reading.
    fn confirm_check(&mut self, step: usize) -> bool {
        let Some(freq) = self.current_freq else {
            return false;
        };
        let raw = cents_between(freq, self.target_freq);
        let around = if step == 0 {
            0.0
        } else {
            self.expected_offset()
        };
        let offset = (PITCH_CHECK_MIDI[step], fold_octaves(raw, around));
        self.check_offsets.push(offset);
        self.profile.pitch_check.push(offset);
        self.next_check(step);
        true
    }

    /// Next pitch-check note, or the keys after the last one.
    fn next_check(&mut self, step: usize) {
        self.pitch_check = (step + 1 < PITCH_CHECK_MIDI.len()).then_some(step + 1);
        self.current_freq = None;
        self.current_cents = None;
        self.current_confidence = None;
        self.sounding = false;
        self.reset_partials();
        self.reset_needle();
    }

    /// Show the target and the needle (`true`, the default), or only the
    /// detected note and frequency.
    pub fn set_show_target(&mut self, show: bool) {
        self.show_target = show;
    }

    /// Whether the target is shown.
    pub fn shows_target(&self) -> bool {
        self.show_target
    }

    /// Whether the latest readings agree (see [`STABLE_SPREAD_CENTS`]).
    pub fn is_stable(&self) -> bool {
        if self.recent_freqs.len() < STABLE_READINGS {
            return false;
        }
        let last = &self.recent_freqs[self.recent_freqs.len() - STABLE_READINGS..];
        let lo = last.iter().copied().fold(f32::INFINITY, f32::min);
        let hi = last.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        lo > 0.0 && cents_between(hi, lo) <= STABLE_SPREAD_CENTS
    }

    /// Advance the needle smoothing by one render tick. Between readings
    /// (a frame below the confidence floor, or silence) the needle holds
    /// where it was rather than drifting back to centre, so the next
    /// reading of the same strike continues from there.
    pub fn advance_animation(&mut self, now: Instant) {
        let dt = match self.last_tick {
            Some(prev) => now.saturating_duration_since(prev),
            None => Duration::ZERO,
        };
        self.last_tick = Some(now);
        if let Some(cents) = self.current_cents {
            self.needle_trail.update(cents, dt);
        }
    }

    /// Start the needle (and the stability readings) afresh for a new note.
    fn reset_needle(&mut self) {
        self.needle_trail = NeedleTrail::new();
        self.recent_freqs.clear();
    }

    /// Set the in-tune tolerance in cents.
    pub fn set_tolerance(&mut self, tolerance: f32) {
        self.tolerance = tolerance;
    }

    /// Where the profile is (auto)saved; its file name is its name.
    pub fn set_profile_path(&mut self, path: std::path::PathBuf) {
        self.profile.path = Some(path);
    }

    /// Set the A4 reference frequency this profile is being measured under.
    pub fn set_a4_reference(&mut self, a4_reference: f32) {
        self.profile.set_a4_reference(a4_reference);
    }

    /// Get the current note to profile.
    pub fn current_note(&self) -> &'static Note {
        &NOTES[self.current_note_idx]
    }

    /// Get the current note index.
    pub fn current_note_idx(&self) -> usize {
        self.current_note_idx
    }

    /// Update with detected pitch and the detector's confidence in it.
    pub fn update(&mut self, freq: f32, cents: f32, confidence: f32) {
        self.recent_freqs.push(freq);
        if self.recent_freqs.len() > STABLE_READINGS {
            self.recent_freqs.remove(0);
        }
        self.current_freq = Some(freq);
        self.current_cents = Some(cents);
        self.current_confidence = Some(confidence);
        self.sounding = true;
    }

    /// The note faded (the detector reports silence).
    ///
    /// The last confident reading is kept, as on the tuning screen (issue
    /// #80): Space after the string decays records it, and the screen does
    /// not blink back to "Listening" between strikes. Frames below the
    /// confidence floor never reach here (`App` simply ignores them), so a
    /// bass note whose confidence hovers near the floor no longer flickers
    /// the reading off and on, leaving Space to land on a gap.
    ///
    /// The strike's accumulated partial frames are kept too (issue #86).
    /// Only a note advance resets the reading and the frames.
    pub fn clear(&mut self) {
        self.sounding = false;
    }

    /// Add one frame's measured partial spectrum to the current strike
    /// (issues #22 / #86). Called by `App` alongside `update`, once a raw
    /// audio window is available to analyze. Frames accumulate until the note
    /// is confirmed/skipped or stepped back; [`Self::current_partials`]
    /// exposes their reduction.
    ///
    /// `reading_hz` is the pitch detected in the same window. The reduction
    /// covers only the frames that agree with it.
    pub fn set_current_partials(&mut self, reading_hz: f32, partials: Vec<Partial>) {
        self.partial_frames.push((reading_hz, partials));
        self.current_partials = self.partials_at(reading_hz);
    }

    /// Reduce the frames read within [`READING_AGREEMENT_CENTS`] of
    /// `reading_hz`.
    fn partials_at(&self, reading_hz: f32) -> Vec<Partial> {
        let frames: Vec<Vec<Partial>> = self
            .partial_frames
            .iter()
            .filter(|(hz, _)| cents_between(*hz, reading_hz).abs() <= READING_AGREEMENT_CENTS)
            .map(|(_, partials)| partials.clone())
            .collect();
        reduce_partial_frames(&frames)
    }

    /// The partials measured for the current reading: the per-partial median
    /// across every frame captured since the last note advance (issue #86).
    pub fn current_partials(&self) -> &[Partial] {
        &self.current_partials
    }

    /// Forget the strike's accumulated frames: the next note starts from
    /// nothing (issue #86).
    fn reset_partials(&mut self) {
        self.partial_frames.clear();
        self.current_partials.clear();
    }

    /// Set the target frequency for the current note.
    pub fn set_target_freq(&mut self, freq: f32) {
        self.target_freq = freq;
    }

    /// Get the target frequency for the current note.
    pub fn target_freq(&self) -> f32 {
        self.target_freq
    }

    /// Confirm the current note measurement.
    /// Returns true if profiling is now complete.
    ///
    /// Without a pitch reading this is a no-op: advancing silently would
    /// leave a hole that `TuningOrder::from_profile` treats as unknown/worst
    /// deviation and queues first (after the temperament octave). Use skip
    /// to pass over a note deliberately.
    pub fn confirm_note(&mut self) -> bool {
        if let Some(step) = self.pitch_check {
            self.confirm_check(step);
            return false;
        }
        let (Some(freq), Some(cents), Some(confidence)) = (
            self.current_freq,
            self.current_cents,
            self.current_confidence,
        ) else {
            return false;
        };

        let note = self.current_note();
        // Record the reading with BOTH its measurement context (#20: the
        // target it was measured against + detection confidence) and its
        // captured partial spectrum (#22) - the latter reduced across the
        // strike's frames rather than taken from the last one (#86).
        // Only frames that agree with the confirmed reading count (#96).
        let partials = self.partials_at(freq);
        self.reset_partials();
        self.reset_needle();
        self.profile.record_note_full(
            note.midi,
            freq,
            cents,
            self.target_freq,
            confidence,
            partials,
        );

        self.current_note_idx += 1;
        self.current_freq = None;
        self.current_cents = None;
        self.current_confidence = None;
        self.sounding = false;

        self.is_complete()
    }

    /// Skip the current note without recording.
    /// Returns true if profiling is now complete.
    pub fn skip_note(&mut self) -> bool {
        if let Some(step) = self.pitch_check {
            self.next_check(step);
            return false;
        }
        self.current_note_idx += 1;
        self.current_freq = None;
        self.current_cents = None;
        self.current_confidence = None;
        self.sounding = false;
        self.reset_partials();
        self.reset_needle();

        self.is_complete()
    }

    /// Go back to the previous note.
    pub fn go_back(&mut self) {
        if self.pitch_check.is_none() && self.current_note_idx > 0 {
            self.current_note_idx -= 1;
            self.current_freq = None;
            self.current_cents = None;
            self.current_confidence = None;
            self.sounding = false;
            self.reset_partials();
            self.reset_needle();
        }
    }

    /// Check if profiling is complete (all 88 notes visited).
    pub fn is_complete(&self) -> bool {
        self.current_note_idx >= 88
    }

    /// Take the completed profile.
    pub fn take_profile(self) -> PianoProfile {
        self.profile
    }

    /// Get a reference to the profile.
    pub fn profile(&self) -> &PianoProfile {
        &self.profile
    }

    /// Get progress as (current, total).
    pub fn progress(&self) -> (usize, usize) {
        (self.current_note_idx, 88)
    }
}

/// How far a frame's reading may sit from the confirmed one and still belong
/// to the same strike. Half a semitone keeps the previous key out (issue #96).
const READING_AGREEMENT_CENTS: f32 = 50.0;

/// Frames whose own f0 estimate sits further than this from the strike's
/// median f0 are dropped before reducing (issue #86). The analyzer
/// occasionally locks onto an octave (or two) of a noisy strike - the field
/// test saw f0 errors of -1267 and -1775 cents - while genuine frame-to-frame
/// scatter on a clean strike is a few cents, so a semitone separates the two
/// cleanly.
const F0_AGREEMENT_CENTS: f32 = 100.0;

/// A frame's own fundamental estimate: the median of its partials'
/// `freq_hz / n`. Independent of whether partial 1 was recovered at all (the
/// bass fundamental often isn't), and a median rather than a mean so one
/// mis-located high partial can't drag it.
fn frame_f0(frame: &[Partial]) -> Option<f32> {
    let mut ratios: Vec<f32> = frame
        .iter()
        .filter(|p| p.n > 0 && p.freq_hz > 0.0)
        .map(|p| p.freq_hz / f32::from(p.n))
        .collect();
    median(&mut ratios)
}

/// Median of `values`, averaging the two middle entries for an even count.
/// `None` for an empty slice, so callers have a single empty case to handle.
fn median(values: &mut [f32]) -> Option<f32> {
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

/// `a` relative to `b` in cents.
fn cents_between(a: f32, b: f32) -> f32 {
    1200.0 * (a / b).log2()
}

/// Reduce a strike's per-frame partial captures to the one partial set a
/// confirmed note is recorded with (issue #86).
///
/// The strike's reference f0 is the median of the frames' own f0 estimates
/// (robust to the minority of frames the analyzer locks onto an octave of),
/// and frames disagreeing with it by more than [`F0_AGREEMENT_CENTS`] are
/// dropped - their "partials" describe a different pitch family. Each
/// surviving partial number then takes the median of its frequency and
/// amplitude across the remaining frames, and a number that fewer than half
/// of them found is left out: one stray partial isn't a measurement.
///
/// A single frame reduces to itself, so a note captured once behaves exactly
/// as it did before frames accumulated.
fn reduce_partial_frames<F: AsRef<[Partial]>>(frames: &[F]) -> Vec<Partial> {
    let f0s: Vec<Option<f32>> = frames
        .iter()
        .map(|frame| frame_f0(frame.as_ref()))
        .collect();
    let mut present: Vec<f32> = f0s.iter().flatten().copied().collect();
    let Some(reference_f0) = median(&mut present) else {
        return Vec::new();
    };

    let kept: Vec<&[Partial]> = frames
        .iter()
        .zip(&f0s)
        .filter_map(|(frame, f0)| match f0 {
            Some(f0) if cents_between(*f0, reference_f0).abs() <= F0_AGREEMENT_CENTS => {
                Some(frame.as_ref())
            }
            _ => None,
        })
        .collect();
    if kept.is_empty() {
        return Vec::new();
    }

    let min_frames = kept.len().div_ceil(2);
    let mut orders: Vec<u16> = kept
        .iter()
        .flat_map(|frame| frame.iter().map(|p| p.n))
        .collect();
    orders.sort_unstable();
    orders.dedup();

    let mut reduced = Vec::with_capacity(orders.len());
    for n in orders {
        let mut freqs: Vec<f32> = Vec::new();
        let mut amplitudes: Vec<f32> = Vec::new();
        for frame in &kept {
            if let Some(partial) = frame.iter().find(|p| p.n == n) {
                freqs.push(partial.freq_hz);
                amplitudes.push(partial.amplitude);
            }
        }
        if freqs.len() < min_frames {
            continue;
        }
        let (Some(freq_hz), Some(amplitude)) = (median(&mut freqs), median(&mut amplitudes)) else {
            continue;
        };
        reduced.push(Partial {
            n,
            freq_hz,
            amplitude,
        });
    }
    reduced
}

impl Default for ProfilingScreen {
    fn default() -> Self {
        Self::new()
    }
}

impl Widget for &ProfilingScreen {
    fn render(self, area: Rect, buf: &mut Buffer) {
        if let Some(step) = self.pitch_check {
            self.render_pitch_check(step, area, buf);
            return;
        }
        let note = self.current_note();
        let title = format!(" Profile: {} ", note.display_name());

        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Theme::border())
            .title(title)
            .title_style(Theme::title());

        let inner = block.inner(area);
        block.render(area, buf);

        // Minimum for the reduced layout below (progress + info + meter + help)
        if inner.height < 16 || inner.width < 40 {
            let msg = "Terminal too small";
            buf.set_string(inner.x, inner.y, msg, Theme::warning());
            return;
        }

        // Full layout needs 22 rows (a stock 80x24 terminal); below that,
        // drop the piano and spacers so the meter (the core feedback)
        // keeps its full height.
        let (progress_area, piano_area, info_area, meter_area, help_area) = if inner.height >= 22 {
            let chunks = Layout::vertical([
                Constraint::Length(2),                   // Progress bar
                Constraint::Length(Piano::LABELED_ROWS), // Piano and its names
                Constraint::Length(4),                   // Note info
                Constraint::Length(1),                   // Spacer
                Constraint::Length(8),                   // Meter
                Constraint::Length(2),                   // Help text
            ])
            .split(inner);
            (chunks[0], Some(chunks[1]), chunks[2], chunks[4], chunks[5])
        } else {
            let chunks = Layout::vertical([
                Constraint::Length(2), // Progress bar
                Constraint::Length(4), // Note info
                Constraint::Length(8), // Meter
                Constraint::Min(0),    // Filler
                Constraint::Length(2), // Help text
            ])
            .split(inner);
            (chunks[0], None, chunks[1], chunks[2], chunks[4])
        };

        // Progress indicator
        let (completed, total) = self.progress();
        let progress = Progress::new(completed, total, note.display_name(), "Profiling");
        progress.render(progress_area, buf);

        // Piano visualization with profiled notes colored by deviation
        if let Some(piano_area) = piano_area {
            let deviations: HashMap<usize, f32> = self
                .profile
                .notes
                .iter()
                .enumerate()
                .filter_map(|(i, n)| n.as_ref().map(|note| (i, note.cents)))
                .collect();

            let piano = if self.show_target {
                Piano::full().with_deviations(deviations)
            } else {
                // No judgement while the targets don't exist: measured keys
                // are only marked as done.
                Piano::full().highlighted(deviations.keys().copied().collect())
            };
            piano
                .current(Some(self.current_note_idx))
                .render(piano_area, buf);
        }

        // Note info panel
        let target = self.show_target.then_some(self.target_freq);
        render_note_info(
            note,
            self.stringing.strings(note.midi),
            target,
            &self.profile,
            info_area,
            buf,
        );

        // Cents meter, or the bare reading without a target
        if !self.show_target {
            self.render_reading(meter_area, buf);
        } else if let Some(cents) = self.current_cents {
            let meter = Meter::new(cents)
                .tolerance(self.tolerance)
                .smoothed(self.needle_trail.smoothed())
                .trail(self.needle_trail.trail());
            meter.render(meter_area, buf);
        } else {
            let meter = Meter::listening().tolerance(self.tolerance);
            meter.render(meter_area, buf);
        }

        // Help text
        let help_text = format!(
            "{} Confirm  {} Back  {} Skip  [Esc] Menu  {} Quit",
            Shortcuts::SPACE,
            Shortcuts::BACK,
            Shortcuts::SKIP,
            Shortcuts::QUIT
        );
        let help = Paragraph::new(help_text)
            .style(Theme::muted())
            .alignment(Alignment::Center);
        help.render(help_area, buf);
    }
}

impl ProfilingScreen {
    /// The pitch check: which reference note to play, the reading, and the
    /// offsets found so far.
    fn render_pitch_check(&self, step: usize, area: Rect, buf: &mut Buffer) {
        let name = NOTES[PITCH_CHECK_MIDI[step] as usize - 21].display_name();
        let block = Block::default()
            .borders(Borders::ALL)
            .border_style(Theme::border())
            .title(format!(
                " Pitch check {}/{}: {} ",
                step + 1,
                PITCH_CHECK_MIDI.len(),
                name
            ))
            .title_style(Theme::title());
        let inner = block.inner(area);
        block.render(area, buf);
        if inner.height < 14 || inner.width < 40 {
            buf.set_string(inner.x, inner.y, "Terminal too small", Theme::warning());
            return;
        }
        let found: Vec<String> = self
            .check_offsets
            .iter()
            .map(|&(m, c)| format!("{} {:+.0} c", NOTES[m as usize - 21].display_name(), c))
            .collect();
        let mut lines = vec![
            Line::from(Span::styled(
                format!("Play {} (one string).", name),
                Theme::accent().add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
            Line::from(
                "Before the 88 keys, A4, A2 and A5 give the piano's general pitch: each key is \
                 then searched around it, so a piano far off pitch can be profiled.",
            ),
        ];
        if !found.is_empty() {
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                format!("Found so far: {}", found.join(", ")),
                Theme::muted(),
            )));
        }
        // The keyboard and its name line, when it fits.
        let keyboard_height = if inner.height >= 20 {
            Piano::LABELED_ROWS
        } else {
            0
        };
        let [text_area, reading_area, keyboard_area, help_area] = Layout::vertical([
            Constraint::Min(5),
            Constraint::Length(8),
            Constraint::Length(keyboard_height),
            Constraint::Length(1),
        ])
        .areas(inner);
        Paragraph::new(lines)
            .alignment(Alignment::Center)
            .wrap(ratatui::widgets::Wrap { trim: true })
            .render(text_area, buf);
        self.render_reading(reading_area, buf);
        if keyboard_height > 0 {
            Piano::full()
                .current(Some(PITCH_CHECK_MIDI[step] as usize - 21))
                .render(keyboard_area, buf);
        }
        Paragraph::new("[Space] Record  [S] Skip this check  [Esc] Menu  [Q] Quit")
            .style(Theme::muted())
            .alignment(Alignment::Center)
            .render(help_area, buf);
    }

    /// The reading without a target: the note detected and its frequency,
    /// and whether the reading has settled.
    fn render_reading(&self, area: Rect, buf: &mut Buffer) {
        // Unset (0) until App syncs it: the naming falls back to 440.
        let a4 = if self.profile.a4_reference > 0.0 {
            self.profile.a4_reference
        } else {
            440.0
        };
        let (reading, state) = match self.current_freq {
            Some(freq) if freq > 0.0 => {
                let midi = (69.0 + 12.0 * (freq / a4).log2()).round();
                let name = if (21.0..=108.0).contains(&midi) {
                    NOTES[midi as usize - 21].display_name()
                } else {
                    "?".to_string()
                };
                let state = match (self.sounding, self.is_stable()) {
                    (true, true) => ("Reading stable: [Space] to record it", Theme::accent()),
                    (true, false) => ("Settling...", Theme::muted()),
                    (false, true) => (
                        "Note faded, reading kept: [Space] to record it",
                        Theme::accent(),
                    ),
                    (false, false) => ("Faded before settling: play it again", Theme::muted()),
                };
                (format!("{}  {:.2} Hz", name, freq), state)
            }
            _ => (
                "Listening...".to_string(),
                ("Play the note (strings muted to one)", Theme::muted()),
            ),
        };
        let lines = vec![
            Line::from(""),
            Line::from(Span::styled(
                reading,
                Theme::title().add_modifier(Modifier::BOLD),
            )),
            Line::from(""),
            Line::from(Span::styled(state.0, state.1)),
            Line::from(""),
            Line::from(Span::styled(
                if self.pitch_check == Some(0) {
                    "Read over the whole range: no target."
                } else if self.pitch_check.is_some() {
                    "Searched around A4's pitch."
                } else {
                    "No target yet: the stretch is fitted from this profile."
                },
                Theme::muted(),
            )),
        ];
        Paragraph::new(lines)
            .alignment(Alignment::Center)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .border_style(Theme::muted()),
            )
            .render(area, buf);
    }
}

/// Render note info panel. `target_freq`: `None` when the target is hidden.
fn render_note_info(
    note: &Note,
    strings: u8,
    target_freq: Option<f32>,
    profile: &PianoProfile,
    area: Rect,
    buf: &mut Buffer,
) {
    if area.height < 3 {
        return;
    }

    // Note name and target frequency (as synced from App's temperament)
    let info_line = match target_freq {
        Some(target) => format!(
            "{}  Target: {:.1} Hz  Strings: {}",
            note.display_name(),
            target,
            strings
        ),
        None => format!("{}  Strings: {}", note.display_name(), strings),
    };

    let info = Paragraph::new(info_line)
        .style(Theme::accent())
        .alignment(Alignment::Center);

    let info_area = Rect {
        x: area.x,
        y: area.y,
        width: area.width,
        height: 1,
    };
    info.render(info_area, buf);

    // Profile summary
    let (completed, total) = profile.progress();
    let summary = match target_freq {
        Some(_) => format!(
            "Profiled: {}/{}  Avg deviation: {:.1} cents",
            completed,
            total,
            profile.average_deviation()
        ),
        None => format!("Profiled: {}/{}", completed, total),
    };

    let summary_para = Paragraph::new(summary)
        .style(Theme::muted())
        .alignment(Alignment::Center);

    let summary_area = Rect {
        x: area.x,
        y: area.y + 2,
        width: area.width,
        height: 1,
    };
    summary_para.render(summary_area, buf);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render_to_string(screen: &ProfilingScreen, width: u16, height: u16) -> String {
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

    #[test]
    fn test_confirm_without_reading_is_noop() {
        let mut screen = ProfilingScreen::new();

        assert!(!screen.confirm_note());
        assert_eq!(screen.current_note_idx(), 0, "must not advance");
        assert_eq!(screen.profile().progress(), (0, 88), "must not record");
    }

    #[test]
    fn test_confirm_records_at_current_index() {
        let mut screen = ProfilingScreen::new();
        screen.update(27.5, 3.0, 0.9);

        assert!(!screen.confirm_note());
        assert_eq!(screen.current_note_idx(), 1);
        assert_eq!(screen.profile().progress(), (1, 88));

        let recorded = screen.profile().notes[0].as_ref().expect("A0 recorded");
        assert_eq!(recorded.midi, 21);
        assert!((recorded.cents - 3.0).abs() < 0.01);
    }

    fn sample_partials() -> Vec<Partial> {
        vec![
            Partial {
                n: 1,
                freq_hz: 27.6,
                amplitude: 0.2,
            },
            Partial {
                n: 2,
                freq_hz: 55.3,
                amplitude: 1.0,
            },
        ]
    }

    #[test]
    fn test_confirm_persists_current_partials() {
        let mut screen = ProfilingScreen::new();
        screen.update(27.5, 3.0, 0.9);
        screen.set_current_partials(27.5, sample_partials());

        assert_eq!(screen.current_partials(), sample_partials().as_slice());
        screen.confirm_note();

        let recorded = screen.profile().notes[0].as_ref().expect("A0 recorded");
        assert_eq!(recorded.partials, sample_partials());
    }

    #[test]
    fn test_confirm_without_partials_records_empty() {
        let mut screen = ProfilingScreen::new();
        screen.update(27.5, 3.0, 0.9);
        screen.confirm_note();

        let recorded = screen.profile().notes[0].as_ref().expect("A0 recorded");
        assert!(recorded.partials.is_empty());
    }

    #[test]
    fn test_confirm_does_not_leak_partials_into_next_note() {
        let mut screen = ProfilingScreen::new();
        screen.update(27.5, 3.0, 0.9);
        screen.set_current_partials(27.5, sample_partials());
        screen.confirm_note();

        // Next note's reading arrives with no partials set yet.
        screen.update(55.0, -1.0, 0.9);
        screen.confirm_note();

        let recorded = screen.profile().notes[1].as_ref().expect("A#0 recorded");
        assert!(
            recorded.partials.is_empty(),
            "stale partials from the previous note must not carry over"
        );
    }

    #[test]
    fn test_clear_keeps_the_strikes_partials() {
        // Issue #86: `clear` fires whenever a frame drops below the
        // confidence floor, which happens mid-strike - wiping the capture
        // there would discard exactly the frames confirm is meant to reduce.
        let mut screen = ProfilingScreen::new();
        screen.set_current_partials(27.5, sample_partials());
        screen.clear();
        assert_eq!(screen.current_partials(), sample_partials().as_slice());
    }

    #[test]
    fn test_reading_survives_the_note_fading() {
        let mut screen = ProfilingScreen::new();
        screen.update(27.6, 6.0, 0.9);
        screen.clear();
        assert_eq!(screen.current_freq, Some(27.6), "kept for Space");
        assert!(!screen.sounding);
        assert!(!screen.confirm_note());
        assert!(screen.profile().notes[0].is_some(), "recorded after fading");
        assert_eq!(screen.current_freq, None, "the next key starts afresh");
    }

    #[test]
    fn test_faded_reading_tells_whether_it_settled() {
        let mut screen = ProfilingScreen::new();
        screen.set_show_target(false);
        for _ in 0..STABLE_READINGS {
            screen.update(27.6, 6.0, 0.9);
        }
        screen.clear();
        let text = render_to_string(&screen, 80, 30);
        assert!(text.contains("reading kept: [Space]"), "{text}");

        let mut screen = ProfilingScreen::new();
        screen.set_show_target(false);
        screen.update(27.6, 6.0, 0.9);
        screen.clear();
        let text = render_to_string(&screen, 80, 30);
        assert!(text.contains("Faded before settling"), "{text}");
    }

    #[test]
    fn test_confirm_ignores_frames_of_the_previous_key() {
        // Issue #96: right after a confirm the previous key's tail reads
        // against the new target, and can outnumber the new strike's frames.
        let mut screen = ProfilingScreen::new();
        let previous = 27.5 * 2.0f32.powf(-1.0 / 12.0);
        for _ in 0..5 {
            screen.set_current_partials(previous, harmonic_frame(previous, &[(1, 0.9), (2, 0.6)]));
        }
        for _ in 0..3 {
            screen.set_current_partials(27.5, harmonic_frame(27.5, &[(1, 0.5), (2, 0.4)]));
        }
        screen.update(27.5, 0.0, 0.9);
        screen.confirm_note();

        let recorded = screen.profile().notes[0].as_ref().expect("A0 recorded");
        assert_eq!(
            recorded.partials,
            harmonic_frame(27.5, &[(1, 0.5), (2, 0.4)])
        );
    }

    #[test]
    fn test_skip_note_resets_partials() {
        let mut screen = ProfilingScreen::new();
        screen.set_current_partials(27.5, sample_partials());
        screen.skip_note();
        assert!(screen.current_partials().is_empty());
    }

    #[test]
    fn test_go_back_resets_partials() {
        let mut screen = ProfilingScreen::new();
        screen.skip_note();
        screen.set_current_partials(27.5, sample_partials());
        screen.go_back();
        assert!(screen.current_partials().is_empty());
    }

    #[test]
    fn test_confirm_clears_reading_for_next_note() {
        let mut screen = ProfilingScreen::new();
        screen.update(27.5, 3.0, 0.9);
        screen.confirm_note();

        // The old reading must not leak into the next note
        assert!(!screen.confirm_note());
        assert_eq!(screen.current_note_idx(), 1);
    }

    #[test]
    fn test_skip_advances_without_recording() {
        let mut screen = ProfilingScreen::new();
        screen.update(27.5, 3.0, 0.9);

        assert!(!screen.skip_note());
        assert_eq!(screen.current_note_idx(), 1);
        assert_eq!(screen.profile().progress(), (0, 88));
    }

    #[test]
    fn test_go_back_at_zero_stays_at_zero() {
        let mut screen = ProfilingScreen::new();
        screen.go_back();
        assert_eq!(screen.current_note_idx(), 0);
    }

    #[test]
    fn test_go_back_steps_to_previous_note() {
        let mut screen = ProfilingScreen::new();
        screen.skip_note();
        screen.skip_note();
        screen.go_back();
        assert_eq!(screen.current_note_idx(), 1);
    }

    #[test]
    fn test_confirming_all_88_notes_completes() {
        let mut screen = ProfilingScreen::new();

        for i in 0..88 {
            screen.update(440.0, 1.0, 0.9);
            let done = screen.confirm_note();
            assert_eq!(done, i == 87, "only the 88th confirm completes");
        }

        assert!(screen.is_complete());
        assert_eq!(screen.profile().progress(), (88, 88));
        assert!(screen.profile().is_complete());
    }

    #[test]
    fn test_target_freq_roundtrip() {
        let mut screen = ProfilingScreen::new();
        screen.set_target_freq(27.3);
        assert!((screen.target_freq() - 27.3).abs() < f32::EPSILON);
    }

    #[test]
    fn test_confirm_records_measurement_context() {
        // #20: the note recorded on confirm must carry the a4 reference,
        // the target it was measured against, and detection confidence.
        let mut screen = ProfilingScreen::new();
        screen.set_a4_reference(442.0);
        screen.set_target_freq(27.3);
        screen.update(27.5, 3.0, 0.87);

        assert!(!screen.confirm_note());

        assert!((screen.profile().a4_reference - 442.0).abs() < 0.01);
        let recorded = screen.profile().notes[0].as_ref().expect("A0 recorded");
        assert!((recorded.target_freq - 27.3).abs() < 0.01);
        assert!((recorded.confidence - 0.87).abs() < 0.01);
    }

    // ---- Partial accumulation across a strike (issue #86) ----------------

    /// A harmonic frame of `f0`: partial `n` at `n * f0` with the given
    /// amplitudes, in ascending partial order like the analyzer's output.
    fn harmonic_frame(f0: f32, amplitudes: &[(u16, f32)]) -> Vec<Partial> {
        amplitudes
            .iter()
            .map(|&(n, amplitude)| Partial {
                n,
                freq_hz: f32::from(n) * f0,
                amplitude,
            })
            .collect()
    }

    #[test]
    fn test_partials_accumulate_across_frames_of_one_strike() {
        // Issue #86: the second frame must not simply overwrite the first.
        let mut screen = ProfilingScreen::new();
        screen.set_current_partials(55.0, harmonic_frame(55.0, &[(1, 0.8), (2, 0.4)]));
        screen.set_current_partials(55.0, harmonic_frame(55.0, &[(1, 0.9), (2, 0.6)]));

        let reduced = screen.current_partials();
        assert_eq!(reduced.len(), 2);
        assert!(
            (reduced[0].amplitude - 0.85).abs() < 1e-6,
            "expected the median of both frames, got {}",
            reduced[0].amplitude
        );
        assert!((reduced[1].amplitude - 0.5).abs() < 1e-6);
    }

    #[test]
    fn test_confirm_ignores_the_previous_keys_ringing_tail() {
        // Right after confirming F#6, profiling targets G6 while F#6 still
        // rings. Guided detection reads that tail (~-100 c) and its frames
        // arrive first and outnumber the new strike's (treble decays fast).
        // The recorded partials must be G6's, as in the field profile where
        // G6 came out with F#6's partial 1.
        let (prev, cur) = (1486.96, 1578.22);
        let mut screen = ProfilingScreen::new();
        for _ in 0..6 {
            screen.update(prev, -100.0, 0.9);
            screen.set_current_partials(prev, harmonic_frame(prev, &[(1, 1.0), (2, 0.4)]));
        }
        for _ in 0..3 {
            screen.update(cur, 2.0, 0.9);
            screen.set_current_partials(cur, harmonic_frame(cur, &[(1, 0.8), (2, 0.3)]));
        }
        screen.confirm_note();

        let recorded = screen.profile().notes[0].as_ref().expect("recorded");
        let p1 = recorded
            .partials
            .iter()
            .find(|p| p.n == 1)
            .expect("partial 1");
        assert!(
            cents_between(p1.freq_hz, cur).abs() < 1.0,
            "partial 1 at {} Hz, expected the struck note's {cur}",
            p1.freq_hz
        );
    }

    #[test]
    fn test_reduce_partial_frames_medians_out_noisy_frames() {
        // Issue #86: several noisy frames plus one good frame must reduce to
        // a partial set close to the good frame - not to the last frame, and
        // not to whatever a single noisy frame happened to show.
        let good = harmonic_frame(55.0, &[(1, 0.90), (2, 0.50), (3, 0.20)]);
        let frames = vec![
            harmonic_frame(55.02, &[(1, 0.86), (2, 0.47), (3, 0.23)]),
            good.clone(),
            harmonic_frame(54.99, &[(1, 0.94), (2, 0.52), (3, 0.18)]),
            harmonic_frame(55.01, &[(1, 0.89), (2, 0.51), (3, 0.19)]),
        ];

        let reduced = reduce_partial_frames(&frames);

        assert_eq!(reduced.len(), good.len(), "every partial survives");
        for (reduced, good) in reduced.iter().zip(good.iter()) {
            assert_eq!(reduced.n, good.n);
            assert!(
                (reduced.freq_hz - good.freq_hz).abs() < 0.1,
                "partial {} should sit near the good frame's {} Hz, got {}",
                good.n,
                good.freq_hz,
                reduced.freq_hz
            );
            assert!(
                (reduced.amplitude - good.amplitude).abs() < 0.05,
                "partial {} amplitude should track the good frame's {}, got {}",
                good.n,
                good.amplitude,
                reduced.amplitude
            );
        }
    }

    #[test]
    fn test_reduce_partial_frames_drops_octave_wrong_frames() {
        // Issue #86: 10-20% of frames lock onto an octave of the note (in
        // either direction). Their partials describe a different pitch
        // family and must not enter the median at all.
        let good_frames = vec![
            harmonic_frame(55.0, &[(1, 0.9), (2, 0.5), (3, 0.2)]),
            harmonic_frame(55.01, &[(1, 0.9), (2, 0.5), (3, 0.2)]),
            harmonic_frame(54.99, &[(1, 0.9), (2, 0.5), (3, 0.2)]),
        ];
        let mut frames = good_frames.clone();
        frames.push(harmonic_frame(110.0, &[(1, 1.0), (2, 0.95), (3, 0.9)])); // octave up
        frames.push(harmonic_frame(27.5, &[(1, 1.0), (2, 0.95), (3, 0.9)])); // octave down

        let reduced = reduce_partial_frames(&frames);
        let clean = reduce_partial_frames(&good_frames);

        assert_eq!(reduced.len(), clean.len());
        for (reduced, clean) in reduced.iter().zip(clean.iter()) {
            assert_eq!(reduced.n, clean.n);
            assert!(
                (reduced.freq_hz - clean.freq_hz).abs() < 1e-3,
                "an octave-wrong frame leaked into partial {}",
                clean.n
            );
            assert!(
                (reduced.amplitude - clean.amplitude).abs() < 1e-6,
                "an octave-wrong frame's amplitude leaked into partial {}",
                clean.n
            );
        }
    }

    #[test]
    fn test_reduce_partial_frames_is_empty_without_any_partials() {
        assert!(reduce_partial_frames::<Vec<Partial>>(&[]).is_empty());
        assert!(reduce_partial_frames(&[Vec::new(), Vec::new()]).is_empty());
    }

    #[test]
    fn test_reduce_partial_frames_drops_a_one_off_partial() {
        // A partial number only one frame of four reports is noise, not a
        // measurement: the median of "missing" isn't a value.
        let frames = vec![
            harmonic_frame(55.0, &[(1, 0.9), (2, 0.5)]),
            harmonic_frame(55.0, &[(1, 0.9), (2, 0.5)]),
            harmonic_frame(55.0, &[(1, 0.9), (2, 0.5)]),
            harmonic_frame(55.0, &[(1, 0.9), (2, 0.5), (7, 0.9)]),
        ];

        let reduced = reduce_partial_frames(&frames);

        assert_eq!(reduced.len(), 2, "partial 7 must not survive on one frame");
        assert!(reduced.iter().all(|p| p.n <= 2));
    }

    #[test]
    fn test_small_terminal_drops_piano_keeps_meter() {
        // Stock 80x24 shows the piano (next test); one row less drops it.
        let screen = ProfilingScreen::new();
        let rendered = render_to_string(&screen, 80, 23);

        assert!(!rendered.contains("Terminal too small"));
        assert!(rendered.contains("Listening..."), "meter must be visible");
        assert!(rendered.contains("Profiled: 0/88"), "info must be visible");
        assert!(!rendered.contains('╚'), "piano dropped at this height");
    }

    #[test]
    fn test_stock_80x24_shows_the_piano_and_its_names() {
        let screen = ProfilingScreen::new();
        let rendered = render_to_string(&screen, 80, 24);
        assert!(rendered.contains('╚'), "piano visible:\n{rendered}");
        assert!(rendered.contains("A0  C1"), "names visible:\n{rendered}");
        assert!(rendered.contains("Listening..."));
        assert!(rendered.contains("[Space] Confirm"));
    }

    #[test]
    fn test_full_terminal_shows_piano() {
        let screen = ProfilingScreen::new();
        let rendered = render_to_string(&screen, 110, 30);

        assert!(rendered.contains('╚'), "piano visible");
        assert!(rendered.contains("Listening..."));
    }

    #[test]
    fn test_too_small_terminal_shows_message() {
        let screen = ProfilingScreen::new();
        let rendered = render_to_string(&screen, 80, 10);
        assert!(rendered.contains("Terminal too small"));
    }

    #[test]
    fn needle_glides_toward_a_reading_instead_of_jumping() {
        let mut screen = ProfilingScreen::new();
        let t0 = Instant::now();
        screen.advance_animation(t0);
        screen.update(440.0, 10.0, 0.9);
        screen.advance_animation(t0 + Duration::from_millis(50));
        let after_one_tick = screen.needle_trail.smoothed();
        assert!(
            after_one_tick > 0.0 && after_one_tick < 10.0,
            "one 50 ms tick should move part of the way, got {after_one_tick}"
        );
        screen.advance_animation(t0 + Duration::from_secs(2));
        assert!((screen.needle_trail.smoothed() - 10.0).abs() < 0.01);
    }

    #[test]
    fn needle_holds_between_readings_of_a_strike() {
        let mut screen = ProfilingScreen::new();
        let t0 = Instant::now();
        screen.advance_animation(t0);
        screen.update(440.0, 8.0, 0.9);
        screen.advance_animation(t0 + Duration::from_secs(2));
        // The string decays: the needle must not sag to 0.
        screen.clear();
        screen.advance_animation(t0 + Duration::from_secs(3));
        assert!((screen.needle_trail.smoothed() - 8.0).abs() < 0.01);
    }

    #[test]
    fn needle_restarts_for_the_next_note() {
        let mut screen = ProfilingScreen::new();
        let t0 = Instant::now();
        screen.advance_animation(t0);
        screen.update(27.5, -20.0, 0.9);
        screen.advance_animation(t0 + Duration::from_secs(2));
        assert!(!screen.confirm_note());
        assert_eq!(screen.needle_trail.smoothed(), 0.0);

        screen.update(29.1, 15.0, 0.9);
        screen.advance_animation(t0 + Duration::from_secs(4));
        screen.skip_note();
        assert_eq!(screen.needle_trail.smoothed(), 0.0);

        screen.update(30.9, 5.0, 0.9);
        screen.advance_animation(t0 + Duration::from_secs(6));
        screen.go_back();
        assert_eq!(screen.needle_trail.smoothed(), 0.0);
    }

    #[test]
    fn confirm_records_the_reading_not_the_smoothed_needle() {
        let mut screen = ProfilingScreen::new();
        let t0 = Instant::now();
        screen.advance_animation(t0);
        screen.update(27.6, 6.0, 0.9);
        // Only a sliver of smoothing has happened yet.
        screen.advance_animation(t0 + Duration::from_millis(10));
        screen.confirm_note();
        let recorded = screen.profile.notes[0].as_ref().expect("A0 recorded").cents;
        assert!((recorded - 6.0).abs() < 1e-4, "recorded {recorded}");
    }

    #[test]
    fn test_hidden_target_shows_only_the_reading() {
        let mut screen = ProfilingScreen::new();
        screen.set_show_target(false);
        let text = render_to_string(&screen, 80, 30);
        assert!(!text.contains("Target:"), "{text}");
        assert!(!text.contains("Avg deviation"), "{text}");
        assert!(text.contains("Listening..."), "{text}");

        // A0, read at 27.4 Hz: the note and the frequency, settling first.
        for _ in 0..STABLE_READINGS - 1 {
            screen.update(27.4, -6.3, 0.9);
        }
        let text = render_to_string(&screen, 80, 30);
        assert!(text.contains("A0  27.40 Hz"), "{text}");
        assert!(text.contains("Settling..."), "{text}");
        screen.update(27.4, -6.3, 0.9);
        assert!(screen.is_stable());
        let text = render_to_string(&screen, 80, 30);
        assert!(text.contains("Reading stable"), "{text}");
        assert!(!text.contains("-6.3"), "no deviation shown: {text}");
    }

    #[test]
    fn test_target_shown_by_default() {
        let screen = ProfilingScreen::new();
        assert!(screen.shows_target());
        assert!(render_to_string(&screen, 80, 30).contains("Target:"));
    }

    #[test]
    fn test_expected_offset_interpolates_then_follows_the_previous_key() {
        let mut screen = ProfilingScreen::new();
        screen.check_offsets = vec![(69, -100.0), (45, -200.0), (81, -60.0)];
        // A0 is below A2: A2's offset.
        assert_eq!(screen.expected_offset(), -200.0);
        screen.current_note_idx = 57 - 21; // A3, between A2 and A4
        assert!((screen.expected_offset() + 150.0).abs() < 0.01);
        screen.profile.record_note(56, 200.0, -120.0); // G#3 measured
        assert_eq!(screen.expected_offset(), -120.0);
    }

    #[test]
    fn test_resume_continues_after_the_last_measured_key() {
        let mut profile = PianoProfile::new();
        profile.record_note(21, 27.5, 0.0);
        profile.record_note(24, 32.7, -3.0); // C1, index 3
        profile.pitch_check = vec![(69, -40.0), (45, -45.0)];
        let screen = ProfilingScreen::resume(profile);
        assert_eq!(screen.current_note_idx(), 4, "C#1, after C1");
        assert!(!screen.is_checking_pitch());
        assert_eq!(screen.check_offsets(), &[(69, -40.0), (45, -45.0)]);
        assert_eq!(screen.expected_offset(), -3.0, "around the previous key");
        assert_eq!(screen.progress().0, 4);
    }

    #[test]
    fn test_pitch_check_offsets_are_kept_in_the_profile() {
        let mut screen = ProfilingScreen::new();
        screen.start_pitch_check();
        screen.set_target_freq(440.0);
        screen.update(440.0 * 2f32.powf(-30.0 / 1200.0), -30.0, 0.9);
        screen.confirm_note();
        assert_eq!(screen.profile().pitch_check.len(), 1);
        assert!((screen.profile().pitch_check[0].1 + 30.0).abs() < 0.01);
    }

    #[test]
    fn test_pitch_check_screen_asks_for_a4_first() {
        let mut screen = ProfilingScreen::new();
        screen.start_pitch_check();
        assert_eq!(screen.current_midi(), 69);
        assert_eq!(screen.detection_center(), None);
        let text = render_to_string(&screen, 80, 24);
        assert!(text.contains("Pitch check 1/3: A4"), "{text}");
        assert!(text.contains("[S] Skip this check"), "{text}");
        // The keyboard shows where A4 is: its name under it, C names.
        let lines: Vec<&str> = text.lines().collect();
        let border = lines.iter().position(|l| l.contains("╩═╩")).expect(&text);
        let names = lines[border + 1];
        assert!(names.contains("A4") && names.contains("C3"), "{text}");
        assert!(!screen.confirm_note(), "no reading: stays");
        assert_eq!(screen.current_midi(), 69);
        screen.skip_note();
        assert_eq!(screen.current_midi(), 45, "then A2");
    }
}
