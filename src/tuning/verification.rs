//! "Verify note": once a note is tuned, record each string and the unison,
//! analyse them offline ([`crate::audio::verify`]) and say which string to
//! touch up.
//!
//! This module holds what doesn't draw: the takes and how long each lasts,
//! the checks on a take (a strike, not clipped, the right key), the report
//! and its advice, the record saved with the session and as `report.json`
//! next to the kept recordings, and [`Verification`], the step-by-step
//! state the tuning screen walks through.
//!
//! Durations come from field tests (12 Dec. 2026, D3-C#4, takes cut
//! shorter and shorter): single strings need ~6 s after the strike, a
//! unison ~8 s (its slow beats must pass several times), and they grow
//! towards the bass. The strike comes about 1 s after a take starts.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::audio::verify::{analyze_take, onset, peak_dbfs, TakeAnalysis, ValueSource};
use crate::audio::Recorder;

/// Seconds added to each take for reaching the key after Space. The room
/// before the first take's strike, if quiet, is subtracted from every
/// spectrum so a hum's peaks don't pose as partials.
pub const REACH_SECS: f32 = 1.0;
/// Two strings further apart than this (cents) are worth a touch-up, even
/// inside the tolerance: it's the gap between strings that makes a unison
/// beat.
pub const SPREAD_LIMIT_CENTS: f64 = 1.0;
/// Where a touched-up string should land on the needle when nothing else
/// says: a little above the target, since strings settle down after
/// tuning (field notes, Dec. 2026).
pub const AIM_CENTS: f64 = 0.5;
/// Above this note (A5), unison beats are too fast for the analysis: the
/// report relies on the gap between strings.
pub const BEATS_MAX_MIDI: u8 = 81;
/// Below this note (C3) partial 1 is weak and the reading less certain.
pub const BASS_MIDI: u8 = 48;

/// (lowest MIDI, (string, unison) seconds per take), treble first.
const DURATIONS: [(u8, (f32, f32)); 6] = [
    (84, (2.0, 2.0)),  // C6 and up: the note fades within a second or two
    (72, (5.0, 8.0)),  // C5-B5
    (60, (7.0, 10.0)), // C4-B4
    (48, (7.0, 14.0)), // C3-B3
    (36, (8.0, 15.0)), // C2-B2: 44 dB down 8 s after the strike (B2, 17 Dec.)
    (0, (10.0, 20.0)), // below C2 (single strings)
];

/// Seconds a take of `midi` lasts: `(string, unison)`.
pub fn durations(midi: u8) -> (f32, f32) {
    DURATIONS
        .iter()
        .find(|(floor, _)| midi >= *floor)
        .map(|(_, d)| *d)
        .unwrap_or((10.0, 20.0))
}

/// One take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Take {
    /// String `n` (1 = leftmost) alone, the others muted.
    String(u8),
    /// Every string, mutes removed.
    Unison,
}

impl Take {
    /// The takes of `midi` with `strings` strings: each string, then the
    /// unison (not for a single string, nor above A5, where its beats are
    /// too fast to measure and the strings' mean gives its value).
    pub fn plan(strings: u8, midi: u8) -> Vec<Take> {
        let mut plan: Vec<Take> = (1..=strings.max(1)).map(Take::String).collect();
        if strings > 1 && midi <= BEATS_MAX_MIDI {
            plan.push(Take::Unison);
        }
        plan
    }

    /// File name of the take, e.g. `C#4_string2.wav`.
    pub fn file_name(self, note: &str) -> String {
        match self {
            Take::String(n) => format!("{}_string{}.wav", note, n),
            Take::Unison => format!("{}_unison.wav", note),
        }
    }

    /// Seconds the take lasts.
    pub fn secs(self, midi: u8) -> f32 {
        let (string, unison) = durations(midi);
        match self {
            Take::String(_) => string,
            Take::Unison => unison,
        }
    }

    /// What to do for this take.
    pub fn instruction(self, strings: u8) -> String {
        match self {
            Take::String(n) if strings > 1 => format!(
                "{} string alone: mute the other{}.",
                capitalize(string_name(n, strings)),
                if strings > 2 { "s" } else { "" }
            ),
            Take::String(_) => "The note.".to_string(),
            Take::Unison => "Unison: remove every mute.".to_string(),
        }
    }
}

/// `left`, `center`, `right` (or `the string` for a single one).
pub fn string_name(n: u8, strings: u8) -> &'static str {
    match (strings, n) {
        (3, 1) | (2, 1) => "left",
        (3, 2) => "center",
        (3, 3) | (2, 2) => "right",
        _ => "the string",
    }
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

/// Something wrong with a take.
#[derive(Debug, Clone, PartialEq)]
pub enum TakeProblem {
    /// The strike stands only this many dB over the room: no strike, or
    /// the wrong microphone? (Relative, so the input level doesn't matter.)
    TooQuiet(f32),
    /// Clipped (peak dBFS): strike softer, or lower the input gain.
    Clipped(f32),
    /// The strike came right at the start: it must come after "Strike!".
    StrikeTooEarly,
    /// The strike came too late to leave enough sound after it.
    StrikeTooLate,
    /// The note heard is this many cents from the key: the wrong key?
    WrongNote(i32),
    /// No audio arrived from the input.
    NoAudio,
}

impl TakeProblem {
    /// One line for the screen.
    pub fn describe(&self) -> String {
        match self {
            Self::TooQuiet(db) => format!(
                "Barely over the room ({:.0} dB): was the note struck, on the right microphone?",
                db
            ),
            Self::Clipped(db) => format!(
                "Clipped ({:.1} dBFS): strike softer or lower the input gain.",
                db
            ),
            Self::StrikeTooEarly => "Struck before [Space]: record it again.".to_string(),
            Self::StrikeTooLate => {
                "Struck too late: not enough sound after the strike.".to_string()
            }
            Self::WrongNote(c) => format!("The note heard is {:+} c off: the wrong key?", c),
            Self::NoAudio => "No sound from the audio input.".to_string(),
        }
    }
}

/// Check a take of `midi` (`silence`: the room alone).
pub fn check_take(x: &[f32], sample_rate: u32, midi: u8) -> Vec<TakeProblem> {
    if x.is_empty() {
        return vec![TakeProblem::NoAudio];
    }
    let peak = peak_dbfs(x);
    let sr = sample_rate as f64;
    let len = x.len() as f64 / sr;
    let at = onset(x, sample_rate);
    let strike = at as f64 / sr;
    let over = over_room_db(x, sample_rate, at);
    if over < MIN_OVER_ROOM_DB {
        return vec![TakeProblem::TooQuiet(over)];
    }
    let mut problems = Vec::new();
    if peak >= -0.5 {
        problems.push(TakeProblem::Clipped(peak));
    }
    if strike < 0.05 {
        problems.push(TakeProblem::StrikeTooEarly);
    }
    // At least 3 s of sound after the strike (4 s on long takes), or the
    // take's length less half a second on the short treble takes.
    let needed = 3.0f64
        .max(4.0f64.min(len - 2.0))
        .min(durations(midi).0 as f64 - 0.5);
    if len - strike < needed {
        problems.push(TakeProblem::StrikeTooLate);
    }
    if let Some(off) = heard_offset(x, sample_rate, midi, strike) {
        if off.abs() > 70 {
            problems.push(TakeProblem::WrongNote(off));
        }
    }
    problems
}

/// A strike must stand this many dB over the room. Measured against the
/// room, not full scale, so any input level does: the takes kept from
/// B5 to C#7 stand 40 to 55 dB over it.
pub const MIN_OVER_ROOM_DB: f32 = 30.0;

/// How far the take's peak stands over the room (dB): the room is the
/// median level of the 50 ms blocks before the strike (`at`, in samples),
/// or the quietest tenth of the take's blocks when the strike came too soon
/// to leave 0.1 s of room before it.
fn over_room_db(x: &[f32], sample_rate: u32, at: usize) -> f32 {
    let b = ((sample_rate as usize) / 20).max(1);
    let rms =
        |c: &[f32]| (c.iter().map(|&v| (v as f64).powi(2)).sum::<f64>() / c.len() as f64).sqrt();
    let before = at.saturating_sub(b);
    let mut blocks: Vec<f64> = if before >= 2 * b {
        x[..before].chunks_exact(b).map(rms).collect()
    } else {
        x.chunks_exact(b).map(rms).collect()
    };
    if blocks.is_empty() {
        return 0.0;
    }
    blocks.sort_by(f64::total_cmp);
    let room = if before >= 2 * b {
        blocks[blocks.len() / 2]
    } else {
        blocks[blocks.len() / 10]
    };
    let peak = x.iter().fold(0.0f32, |m, v| m.max(v.abs())) as f64;
    if peak <= 0.0 {
        return 0.0;
    }
    if room <= 0.0 {
        return f32::INFINITY;
    }
    (20.0 * (peak / room).log10()) as f32
}

/// Where the note heard sits, in cents from `midi` in equal temperament:
/// the sum of partials 1-6 is searched over ±3 semitones, in 10 c steps.
fn heard_offset(x: &[f32], sample_rate: u32, midi: u8, strike: f64) -> Option<i32> {
    use rustfft::{num_complex::Complex, FftPlanner};
    let sr = sample_rate as f64;
    let a = ((strike + 0.15) * sr) as usize;
    let b = (a + sample_rate as usize).min(x.len());
    if b <= a + 1024 {
        return None;
    }
    let seg = &x[a..b];
    let n = 1usize << 19;
    let mut buf = vec![Complex::new(0.0f64, 0.0); n];
    let k = std::f64::consts::TAU / (seg.len() - 1) as f64;
    for (i, &v) in seg.iter().enumerate() {
        buf[i] = Complex::new(v as f64 * (0.5 - 0.5 * (k * i as f64).cos()), 0.0);
    }
    FftPlanner::new().plan_fft_forward(n).process(&mut buf);
    let s: Vec<f64> = buf[..n / 2].iter().map(|c| c.norm()).collect();
    let df = sr / n as f64;
    let f0 = 440.0 * 2f64.powf((midi as f64 - 69.0) / 12.0);
    // From C6 up, partial 1 alone: it dominates there, and the upper
    // partials are near the noise. Summing them let a candidate whose
    // partial 6 passed the Nyquist limit (G7 at 44.1 kHz: +280 c) count one
    // weak partial less and win.
    let partials = if midi >= crate::audio::verify::TREBLE_MIDI {
        1
    } else {
        6
    };
    let mut best = (f64::NEG_INFINITY, 0);
    for c in (-300..=300).step_by(10) {
        let f = f0 * 2f64.powf(c as f64 / 1200.0);
        let mut score = 0.0;
        for h in 1..=partials {
            let fh = h as f64 * f;
            if fh >= sr / 2.0 - 50.0 {
                break;
            }
            // Half the 10 c step around each candidate: up high a partial's
            // line is narrower than the step (A#7: 1 Hz for 22 Hz), and a
            // string between two candidates was missed, leaving the score
            // to noise (-180 c for a string at +2).
            let i = (fh / df) as usize;
            let w = 2usize.max((fh * (2f64.powf(5.0 / 1200.0) - 1.0) / df) as usize);
            if i < w || i + w + 1 > s.len() {
                break;
            }
            let m = s[i - w..i + w + 1].iter().cloned().fold(0.0, f64::max);
            score += (m + 1e-9).ln();
        }
        if score > best.0 {
            best = (score, c);
        }
    }
    Some(best.1)
}

/// One string's reading.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct StringReading {
    /// String number, 1 = leftmost.
    pub string: u8,
    /// Cents from the note's target.
    pub cents: f64,
    /// How it was read: partial 1's peak, the model (bass, or a partial 1
    /// that moved too much), partials 2 and up (C3-B4), or halfway between
    /// two pitches (false beats, C6 and up).
    pub source: ValueSource,
    /// With two pitches: how far apart they are (cents).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apart: Option<f64>,
}

/// Why a string should be touched up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// Outside the tolerance.
    OffTarget,
    /// Too far from the other strings.
    AwayFromOthers,
    /// Below C3: the two strings' overtones run apart, the aims split them
    /// where the unison beats slowest (see [`compromise`]).
    Overtones,
}

/// A touch-up to make.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Advice {
    /// String number, 1 = leftmost.
    pub string: u8,
    /// Where it is (cents from the target).
    pub now: f64,
    /// Where to bring it on the needle (cents).
    pub aim: f64,
    /// Why.
    pub reason: Reason,
}

/// The report of one verification, also saved with the session and as
/// `report.json` next to the recordings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Report {
    /// Note name, e.g. `C#4`.
    pub note: String,
    /// MIDI note number.
    pub midi: u8,
    /// The note's target (Hz).
    pub target_hz: f64,
    /// How many strings.
    pub strings: u8,
    /// The tolerance it was judged with (cents).
    pub tolerance: f64,
    /// Each string alone (those whose take could be read).
    pub readings: Vec<StringReading>,
    /// The unison's pitch (cents from the target).
    pub unison_cents: Option<f64>,
    /// The widest gap the unison's beats show on partials 2-5 (cents).
    pub unison_gap: Option<f64>,
    /// Below C3, without a clear beat: the widest faint one (cents).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unison_faint: Option<f64>,
    /// Below C3: a partial whose beat was left out, a steady sound in the
    /// room making it (partial number, that sound in Hz).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unison_room_tone: Option<(u8, f64)>,
    /// Whether unison beats can be measured at this pitch.
    pub beats_measurable: bool,
    /// What to touch up (empty: nothing).
    pub advice: Vec<Advice>,
    /// Two strings: partials 2-5 of string 1 minus string 2's
    /// (partial number, cents), what the unison's beats come from.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overtone_gaps: Vec<(u8, f64)>,
    /// With a compromise (advised, or already made): the unison's fastest
    /// beat on partials 2-5 with the strings lined up on the needle, and
    /// at the aims (beats per second).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overtone_beats: Option<(f64, f64)>,
    /// Two strings, no compromise: the unison's fastest beat on
    /// partials 2-5 with the strings lined up on the needle (per second,
    /// partial number), when under [`COMPROMISE_MIN_HZ`]: the overtones
    /// agree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overtone_agree: Option<(f64, u8)>,
    /// The note's aim from the chords recorded with it, if any, and how
    /// the strings stand against it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chord: Option<ChordCheck>,
    /// Where the takes were kept, if they were.
    pub recordings: Option<String>,
    /// When it was made.
    pub at: chrono::DateTime<chrono::Utc>,
}

/// How near its chords' aim (see
/// [`crate::tuning::chord_advice::ChordAim`]) a note's strings' mean must
/// be for it to count as reached (cents).
pub const CHORD_SLACK: f64 = 1.0;

/// A verified note against its chords' aim.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChordCheck {
    /// `C2-E2-G2`.
    pub chords: String,
    /// The aim, cents from the model's target.
    pub shift: f64,
    /// The strings' mean on the needle.
    pub mean: f64,
    /// The strings were judged around the chord's aim (nearer it than the
    /// model's target): the tuner went for it.
    pub judged: bool,
}

impl ChordCheck {
    /// Judged around the chord's aim, and there.
    pub fn reached(&self) -> bool {
        self.judged && (self.mean - self.shift).abs() <= CHORD_SLACK
    }
}

impl Report {
    /// Take the note's chords' aim (`shift` cents from the model's target)
    /// into account. Strings nearer it than the model's target are judged
    /// around it: the advice keeps them there (the unison compromise moved
    /// by as much), and nothing at the aim counts as off target. Strings
    /// nearer the model's target are judged as before: not going for the
    /// chord's aim may be meant.
    pub fn apply_chord(&mut self, chords: &str, shift: f64) {
        if self.readings.is_empty() {
            return;
        }
        let mean = self.readings.iter().map(|r| r.cents).sum::<f64>() / self.readings.len() as f64;
        let judged = (mean - shift).abs() < (mean - AIM_CENTS).abs();
        if judged {
            // advise() aims at AIM_CENTS: move the readings so that its aim
            // falls on the chord's.
            let offset = shift - AIM_CENTS;
            let moved: Vec<StringReading> = self
                .readings
                .iter()
                .map(|r| StringReading {
                    cents: r.cents - offset,
                    ..*r
                })
                .collect();
            let mut advice = advise(&moved, self.tolerance);
            let mut beats = None;
            if let Some((a, b)) = compromise_advice(&moved, &self.overtone_gaps, self.target_hz) {
                advice = a;
                beats = Some(b);
            }
            for a in advice.iter_mut() {
                a.now += offset;
                a.aim += offset;
            }
            self.advice = advice;
            self.overtone_beats = beats;
        }
        self.chord = Some(ChordCheck {
            chords: chords.to_string(),
            shift,
            mean: round1(mean),
            judged,
        });
    }

    /// Build the report from each take's analysis.
    pub fn build(
        note: &str,
        midi: u8,
        target_hz: f64,
        strings: u8,
        tolerance: f64,
        analyses: &[(Take, Option<TakeAnalysis>)],
    ) -> Self {
        let mut readings = Vec::new();
        let mut unison_cents = None;
        let mut unison_gap = None;
        let mut unison_faint = None;
        let mut unison_room_tone = None;
        let mut overtones: Vec<(u8, &[(u8, f64)])> = Vec::new();
        for (take, analysis) in analyses {
            let Some(a) = analysis else { continue };
            match take {
                Take::String(n) => {
                    overtones.push((*n, &a.overtones));
                    if let Some((cents, source)) = a.value(midi, true) {
                        readings.push(StringReading {
                            string: *n,
                            cents,
                            source,
                            apart: a
                                .two_pitches
                                .map(|(lo, hi)| hi - lo)
                                .filter(|_| source == ValueSource::TwoPitches),
                        });
                    }
                }
                Take::Unison => {
                    // Below C3 the unison's pitch comes from the stiff-string
                    // fit, which wound strings mislead (F#2, 18 Dec. 2026:
                    // -2.7 c while the needle read +0.2): only its beats are
                    // kept, the note's value is the strings' mean.
                    unison_cents = a
                        .value(midi, false)
                        .map(|v| v.0)
                        .filter(|_| midi >= BASS_MIDI);
                    unison_gap = a.beats.as_ref().and_then(|b| b.widest_upper());
                    unison_faint = a
                        .beats
                        .as_ref()
                        .and_then(|b| b.faint_upper_cents.first().copied())
                        .filter(|_| unison_gap.is_none());
                    unison_room_tone = a.beats.as_ref().and_then(|b| b.room_tones.first().copied());
                }
            }
        }
        let mut advice = advise(&readings, tolerance);
        // E2, 18 Dec. 2026: strings 0.9 c apart on the needle, the unison
        // beating 5 c: string 1's partials 3-5 ran 3-6 c over string 2's,
        // its partial 2 4 c under. Neither string beat alone. C3, 19 Dec.
        // 2026: partial 5 7 c apart, 2.8 beats a second lined up: any note
        // with two strings, not only the bass.
        let mut overtone_gaps = Vec::new();
        if strings == 2 {
            let of = |n: u8| overtones.iter().find(|o| o.0 == n).map(|o| o.1);
            if let (Some(a), Some(b)) = (of(1), of(2)) {
                for &(k, ca) in a {
                    if let Some(&(_, cb)) = b.iter().find(|o| o.0 == k) {
                        overtone_gaps.push((k, ((ca - cb) * 10.0).round() / 10.0));
                    }
                }
            }
        }
        let mut overtone_beats = None;
        if let Some((a, beats)) = compromise_advice(&readings, &overtone_gaps, target_hz) {
            advice = a;
            overtone_beats = Some(beats);
        }
        // C#2, 19 Dec. 2026: p2-p4 within 2 c, p5 5 c apart: 0.95 beat a
        // second lined up, no compromise, and the report said nothing of it.
        let overtone_agree = overtone_beats
            .is_none()
            .then(|| lined_up_fastest(&readings, &overtone_gaps, target_hz))
            .flatten()
            .filter(|&(hz, _)| hz <= COMPROMISE_MIN_HZ)
            .map(|(hz, k)| (round1(hz), k));
        Self {
            note: note.to_string(),
            midi,
            target_hz,
            strings,
            tolerance,
            readings,
            unison_cents,
            unison_gap,
            unison_faint,
            unison_room_tone,
            beats_measurable: midi <= BEATS_MAX_MIDI,
            advice,
            overtone_gaps,
            overtone_beats,
            overtone_agree,
            chord: None,
            recordings: None,
            at: chrono::Utc::now(),
        }
    }

    /// Nothing to touch up, and (where beats are measured) a clean unison.
    pub fn is_ok(&self) -> bool {
        self.advice.is_empty() && !self.unison_beats()
    }

    /// The unison beats more than [`SPREAD_LIMIT_CENTS`] (where measured).
    pub fn unison_beats(&self) -> bool {
        self.beats_measurable && self.unison_gap.is_some_and(|g| g > SPREAD_LIMIT_CENTS)
    }

    /// The note's value to save: the unison's, else the strings' mean.
    pub fn note_cents(&self) -> Option<f64> {
        self.unison_cents.or_else(|| {
            (!self.readings.is_empty()).then(|| {
                self.readings.iter().map(|r| r.cents).sum::<f64>() / self.readings.len() as f64
            })
        })
    }

    /// Below C3: strings read as the needle does, unison by its beats only.
    pub fn is_bass(&self) -> bool {
        self.midi < BASS_MIDI
    }

    /// What this report says of the strings' overtones (two strings),
    /// worked out again from its readings and gaps: reports saved before
    /// the compromise was kept say it too.
    pub fn overtones(&self) -> Option<Overtones> {
        if self.strings != 2 || self.overtone_gaps.is_empty() {
            return None;
        }
        // Read as the live needle reads: below C3 the needle itself, in
        // C3-B4 partials 2 and up.
        if self
            .readings
            .iter()
            .any(|r| !matches!(r.source, ValueSource::Needle | ValueSource::Upper))
        {
            return None;
        }
        if let Some((aims, c)) =
            compromise_aims(&self.readings, &self.overtone_gaps, self.target_hz)
        {
            return Some(Overtones::Compromise {
                aims,
                now_hz: round1(c.now_hz),
                best_hz: round1(c.best_hz),
            });
        }
        lined_up_fastest(&self.readings, &self.overtone_gaps, self.target_hz)
            .filter(|&(hz, _)| hz <= COMPROMISE_MIN_HZ)
            .map(|(hz, partial)| Overtones::Agree {
                hz: round1(hz),
                partial,
            })
    }
}

/// The unison's fastest beat (per second) worth splitting: below that, the
/// needle's aims stand.
pub const COMPROMISE_MIN_HZ: f64 = 1.0;
/// The compromise must bring the fastest beat under this share of it now.
pub const COMPROMISE_GAIN: f64 = 0.7;
/// A string this close to its compromise aim (cents) is left: the
/// unison's slowest beat is found by ear around it.
pub const COMPROMISE_SLACK: f64 = 1.0;
/// Nor is a shift under this (cents) worth advising. F#3, 22 Dec. 2026:
/// at 2 c, a best shift of 1.7 c (1.0 -> 0.5 beat a second on partials
/// 2-5, 2.7 -> 0.6 up to partial 8) went unadvised while the unison
/// sounded plainly off; at 1 c, C#3, F#2 and G2 get one too (1.5 to 2 c),
/// the other compromises unchanged.
pub const COMPROMISE_MIN_SHIFT: f64 = 1.0;

/// Where two strings whose overtones run apart beat slowest.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Compromise {
    /// How much to raise string 1 against string 2 on the needle (cents).
    pub shift: f64,
    /// The fastest beat on partials 2-5 now (per second).
    pub now_hz: f64,
    /// The same after the shift.
    pub best_hz: f64,
}

/// From `gaps` (partial k, string 1 minus string 2 in cents, partials
/// 2-5) of a note at `f0` Hz: the shift between the strings that makes the
/// fastest beat (k f0 gap / 1731 per second) slowest, when it is worth it
/// ([`COMPROMISE_MIN_HZ`], [`COMPROMISE_GAIN`], [`COMPROMISE_MIN_SHIFT`]).
/// D#2, 18 Dec. 2026: gaps -0.7, -4.1, -7.9, -12.5 c, beats up to 2.8 per
/// second lined up on the needle, 0.8 with string 1 9 c over string 2.
pub fn compromise(gaps: &[(u8, f64)], f0: f64) -> Option<Compromise> {
    if gaps.len() < 3 {
        return None;
    }
    let fastest = |x: f64| {
        gaps.iter()
            .map(|&(k, g)| k as f64 * f0 * (g + x).abs() / 1731.2)
            .fold(0.0, f64::max)
    };
    let now_hz = fastest(0.0);
    let (shift, best_hz) = (-200..=200)
        .map(|i| i as f64 / 10.0)
        .map(|x| (x, fastest(x)))
        .min_by(|a, b| a.1.total_cmp(&b.1))?;
    (now_hz > COMPROMISE_MIN_HZ
        && best_hz < COMPROMISE_GAIN * now_hz
        && shift.abs() >= COMPROMISE_MIN_SHIFT)
        .then_some(Compromise {
            shift,
            now_hz: round1(now_hz),
            best_hz: round1(best_hz),
        })
}

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

/// The touch-ups for two strings whose overtones run apart (see
/// [`compromise`]), judged from the strings lined up on the needle, so that
/// strings already at the compromise stay there (D#2, 18 Dec. 2026: brought
/// to +5.0 / -3.9, they were sent back to +0.5). With the beats per second
/// lined up and at the aims; `None` when no compromise is worth it.
pub fn compromise_advice(
    readings: &[StringReading],
    gaps: &[(u8, f64)],
    target_hz: f64,
) -> Option<(Vec<Advice>, (f64, f64))> {
    let (aims, c) = compromise_aims(readings, gaps, target_hz)?;
    let advice = readings
        .iter()
        .zip(aims)
        .filter(|(r, (_, aim))| (r.cents - aim).abs() > COMPROMISE_SLACK)
        .map(|(r, (_, aim))| Advice {
            string: r.string,
            now: r.cents,
            aim,
            reason: Reason::Overtones,
        })
        .collect();
    Some((advice, (c.now_hz, c.best_hz)))
}

/// Both strings' aims on the needle (string, cents, rounded to 0.5) for
/// two strings whose overtones run apart, and the compromise they come
/// from (see [`compromise_advice`]).
fn compromise_aims(
    readings: &[StringReading],
    gaps: &[(u8, f64)],
    target_hz: f64,
) -> Option<([(u8, f64); 2], Compromise)> {
    let [r1, r2] = readings else { return None };
    if (r1.string, r2.string) != (1, 2) {
        return None;
    }
    let d = r1.cents - r2.cents;
    let lined_up: Vec<(u8, f64)> = gaps.iter().map(|&(k, g)| (k, g - d)).collect();
    let c = compromise(&lined_up, target_hz)?;
    let round = |v: f64| (v * 2.0).round() / 2.0;
    Some((
        [
            (1, round(AIM_CENTS + c.shift / 2.0)),
            (2, round(AIM_CENTS - c.shift / 2.0)),
        ],
        c,
    ))
}

/// What a verification says of two bass strings' overtones, for as long
/// as the strings stay (their gaps don't move when a string is tuned:
/// D#2, 18 Dec. 2026, within 1 c across takes).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Overtones {
    /// They run apart: both strings' aims on the needle (string, cents),
    /// with the unison's fastest beat lined up and at the aims.
    Compromise {
        aims: [(u8, f64); 2],
        now_hz: f64,
        best_hz: f64,
    },
    /// They agree: the unison's fastest beat lined up (per second, its
    /// partial).
    Agree { hz: f64, partial: u8 },
}

/// The unison's fastest beat on partials 2-5 (per second, and its partial) for two strings lined up on the needle, from `gaps`
/// (partial k, string 1 minus string 2 in cents); `None` without enough
/// partials.
pub fn lined_up_fastest(
    readings: &[StringReading],
    gaps: &[(u8, f64)],
    target_hz: f64,
) -> Option<(f64, u8)> {
    let [r1, r2] = readings else { return None };
    if (r1.string, r2.string) != (1, 2) || gaps.len() < 3 {
        return None;
    }
    let d = r1.cents - r2.cents;
    gaps.iter()
        .map(|&(k, g)| (k as f64 * target_hz * (g - d).abs() / 1731.2, k))
        .max_by(|a, b| a.0.total_cmp(&b.0))
}

/// Which strings to touch up, and where to bring them.
///
/// The strings inside the tolerance are grouped (a group spans at most
/// [`SPREAD_LIMIT_CENTS`]); the largest group, then the one nearest the
/// target, sets the level the others are brought to, so the fewest strings
/// move. When that group isn't a majority and some string is outside the
/// tolerance, the level is [`AIM_CENTS`] instead: the note as a whole is
/// off. A string is advised when it is outside the tolerance or further
/// than [`SPREAD_LIMIT_CENTS`] from the level. Aims are rounded to 0.5 c,
/// what a needle can show.
pub fn advise(readings: &[StringReading], tolerance: f64) -> Vec<Advice> {
    // A string sounding two pitches can't be read closer than their gap:
    // no advice for it, and it doesn't set the level for the others...
    let sure: Vec<StringReading> = readings
        .iter()
        .filter(|r| r.source != ValueSource::TwoPitches)
        .copied()
        .collect();
    let all = readings;
    let readings = &sure[..];
    let round = |v: f64| (v * 2.0).round() / 2.0;
    let n = readings.len();
    let mut good: Vec<f64> = readings
        .iter()
        .map(|r| r.cents)
        .filter(|c| c.abs() <= tolerance)
        .collect();
    good.sort_by(f64::total_cmp);
    let mut groups: Vec<Vec<f64>> = Vec::new();
    for c in good {
        match groups.last_mut() {
            Some(g) if c - g[0] <= SPREAD_LIMIT_CENTS => g.push(c),
            _ => groups.push(vec![c]),
        }
    }
    let mean = |g: &Vec<f64>| g.iter().sum::<f64>() / g.len() as f64;
    let best = groups.iter().max_by(|a, b| {
        a.len()
            .cmp(&b.len())
            .then(mean(b).abs().total_cmp(&mean(a).abs()))
    });
    let any_off = readings.iter().any(|r| r.cents.abs() > tolerance);
    let level = match best {
        Some(g) if 2 * g.len() > n || !any_off => mean(g),
        _ => AIM_CENTS,
    };
    let aim = round(level).clamp(-tolerance, tolerance);
    let mut advice: Vec<Advice> = readings
        .iter()
        .filter_map(|r| {
            let reason = if r.cents.abs() > tolerance {
                Reason::OffTarget
            } else if (r.cents - level).abs() > SPREAD_LIMIT_CENTS {
                Reason::AwayFromOthers
            } else {
                return None;
            };
            Some(Advice {
                string: r.string,
                now: r.cents,
                aim,
                reason,
            })
        })
        .collect();
    // Unless both its pitches lie outside the tolerance, on the same side:
    // then the whole string is off (A#7, 17 Dec. 2026: +2.7 and +11.4 c).
    advice.extend(all.iter().filter_map(|r| {
        let half = r.apart? / 2.0;
        (r.source == ValueSource::TwoPitches && r.cents.abs() - half > tolerance).then_some(
            Advice {
                string: r.string,
                now: r.cents,
                aim,
                reason: Reason::OffTarget,
            },
        )
    }));
    advice.sort_by_key(|a| a.string);
    advice
}

/// The latest verification of each note of a tuning file, kept from one
/// session to the next (the compromise between two bass strings holds as
/// long as the strings do).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Verifications {
    /// By MIDI number.
    #[serde(default)]
    pub reports: std::collections::BTreeMap<u8, Report>,
}

impl Verifications {
    /// Read from `path` (none or unreadable: empty).
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    /// Write to `path` (a temporary file, then renamed).
    pub fn save(&self, path: &Path) -> anyhow::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self)?)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    /// Keep `report` as its note's latest.
    pub fn keep(&mut self, report: Report) {
        self.reports.insert(report.midi, report);
    }

    /// The latest report of `midi`.
    pub fn latest(&self, midi: u8) -> Option<&Report> {
        self.reports.get(&midi)
    }
}

/// Where a note's takes are kept: `<root>/<YYYY-MM-DD>-<note>/<HHhMM>/`.
pub fn recordings_folder(root: &Path, note: &str, at: chrono::DateTime<chrono::Local>) -> PathBuf {
    root.join(format!("{}-{}", at.format("%Y-%m-%d"), note))
        .join(at.format("%Hh%M").to_string())
}

/// Write a take as 32-bit float mono WAV.
pub fn write_wav(path: &Path, samples: &[f32], sample_rate: u32) -> anyhow::Result<()> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut w = hound::WavWriter::create(path, spec)?;
    for &s in samples {
        w.write_sample(s)?;
    }
    w.finalize()?;
    Ok(())
}

/// Everything the analysis needs, handed to a background thread.
struct Job {
    note: String,
    midi: u8,
    target_hz: f64,
    strings: u8,
    tolerance: f64,
    sample_rate: u32,
    silence: Vec<f32>,
    takes: Vec<(Take, Vec<f32>)>,
    keep_in: Option<PathBuf>,
    chord: Option<(String, f64)>,
}

impl Job {
    fn run(self) -> Result<Report, String> {
        let noise = (!self.silence.is_empty()).then_some(self.silence.as_slice());
        let analyses: Vec<(Take, Option<TakeAnalysis>)> = self
            .takes
            .iter()
            .map(|(take, x)| {
                (
                    *take,
                    analyze_take(x, self.sample_rate, self.midi, self.target_hz, noise),
                )
            })
            .collect();
        let mut report = Report::build(
            &self.note,
            self.midi,
            self.target_hz,
            self.strings,
            self.tolerance,
            &analyses,
        );
        if let Some((chords, shift)) = &self.chord {
            report.apply_chord(chords, *shift);
        }
        if let Some(folder) = &self.keep_in {
            match self.keep(folder, &report) {
                Ok(()) => report.recordings = Some(folder.display().to_string()),
                Err(e) => return Err(format!("recordings not kept: {}", e)),
            }
        }
        Ok(report)
    }

    fn keep(&self, folder: &Path, report: &Report) -> anyhow::Result<()> {
        std::fs::create_dir_all(folder)?;
        if !self.silence.is_empty() {
            write_wav(
                &folder.join(format!("{}_silence.wav", self.note)),
                &self.silence,
                self.sample_rate,
            )?;
        }
        for (take, x) in &self.takes {
            write_wav(
                &folder.join(take.file_name(&self.note)),
                x,
                self.sample_rate,
            )?;
        }
        let mut kept = report.clone();
        kept.recordings = Some(folder.display().to_string());
        std::fs::write(
            folder.join("report.json"),
            serde_json::to_string_pretty(&kept)?,
        )?;
        Ok(())
    }
}

/// While the first take records: whether the room has been heard alone
/// before the strike (the analysis subtracts it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Room {
    /// Not long enough yet, and nothing struck: wait.
    Listening,
    /// Heard alone long enough: strike.
    Heard,
    /// Struck before the room was heard alone.
    StruckTooSoon,
}

/// Room to hear before the strike: the analysis wants 0.3 s, ending 50 ms
/// before it.
pub const ROOM_SECS: f32 = 0.35;

/// Where the verification stands.
#[derive(Debug)]
pub enum Phase {
    /// Waiting for Space to start the current take.
    Ready,
    /// Recording the current take.
    Recording,
    /// The take has problems: record it again, or keep it anyway.
    Problem(Vec<TakeProblem>),
    /// The takes are being analysed.
    Analyzing,
    /// Done.
    Done(Box<Report>),
    /// The analysis failed.
    Failed(String),
}

/// A note's verification, take by take.
#[derive(Debug)]
pub struct Verification {
    /// Note name, e.g. `C#4`.
    pub note: String,
    /// MIDI note number.
    pub midi: u8,
    /// The note's target (Hz).
    pub target_hz: f64,
    /// How many strings.
    pub strings: u8,
    tolerance: f64,
    sample_rate: u32,
    plan: Vec<Take>,
    step: usize,
    silence: Vec<f32>,
    takes: Vec<(Take, Vec<f32>)>,
    /// The take being judged (kept until redone or accepted).
    pending: Vec<f32>,
    phase: Phase,
    /// When listening or recording started (for a dead input).
    started: Option<Instant>,
    keep_in: Option<PathBuf>,
    job: Option<Receiver<Result<Report, String>>>,
    /// The note's chords' aim, if any (chords, cents from the model's
    /// target).
    chord: Option<(String, f64)>,
}

/// Extra time past a take's length before an input that delivers nothing
/// counts as dead.
const NO_AUDIO_GRACE: Duration = Duration::from_secs(3);

impl Verification {
    /// Start verifying `note` (`strings` strings, target `target_hz`).
    /// `keep_in`: the folder to keep the takes in, if they are kept.
    pub fn new(
        note: &str,
        midi: u8,
        target_hz: f64,
        strings: u8,
        tolerance: f64,
        sample_rate: u32,
        keep_in: Option<PathBuf>,
    ) -> Self {
        Self {
            note: note.to_string(),
            midi,
            target_hz,
            strings,
            tolerance,
            sample_rate,
            plan: Take::plan(strings, midi),
            step: 0,
            silence: Vec::new(),
            takes: Vec::new(),
            pending: Vec::new(),
            phase: Phase::Ready,
            started: None,
            keep_in,
            job: None,
            chord: None,
        }
    }

    /// Judge the report against the note's chords' aim too (see
    /// [`Report::apply_chord`]).
    pub fn set_chord(&mut self, chord: Option<(String, f64)>) {
        self.chord = chord;
    }

    /// Where it stands.
    pub fn phase(&self) -> &Phase {
        &self.phase
    }

    /// The current take, and its number and the count (1-based).
    pub fn current(&self) -> Option<(Take, usize, usize)> {
        self.plan
            .get(self.step)
            .map(|&t| (t, self.step + 1, self.plan.len()))
    }

    /// While the first take records (no room heard yet in this
    /// verification): where the room stands. A strike is a 5 ms block
    /// 25 dB over the median of the blocks before it, the next 20 ms
    /// staying 20 dB over: a key click or a room noise doesn't last (on
    /// the 175 takes kept, the 9 struck within 0.35 s are caught, no other).
    pub fn room(&self, recorder: &Recorder) -> Option<Room> {
        if !matches!(self.phase, Phase::Recording) || !self.silence.is_empty() {
            return None;
        }
        const HOLD: usize = 4;
        let b = self.samples(0.005).max(1);
        let need = self.samples(ROOM_SECS);
        let x = recorder.head(need + (HOLD + 1) * b);
        let rms: Vec<f64> = x
            .chunks_exact(b)
            .map(|c| (c.iter().map(|&v| (v as f64).powi(2)).sum::<f64>() / b as f64).sqrt())
            .collect();
        let mut before: Vec<f64> = Vec::new();
        for i in 0..rms.len().min(need / b) {
            if !before.is_empty() {
                let mut sorted = before.clone();
                sorted.sort_by(f64::total_cmp);
                let med = sorted[sorted.len() / 2].max(1e-9);
                if rms[i] >= 10f64.powf(25.0 / 20.0) * med {
                    let Some(next) = rms.get(i + 1..i + 1 + HOLD) else {
                        return Some(Room::Listening); // too early to tell
                    };
                    if next.iter().all(|&r| r >= 10.0 * med) {
                        return Some(Room::StruckTooSoon);
                    }
                }
            }
            before.push(rms[i]);
        }
        Some(if x.len() >= need {
            Room::Heard
        } else {
            Room::Listening
        })
    }

    /// Seconds left in the current take, once started.
    pub fn seconds_left(&self, recorder: &Recorder) -> f32 {
        match (&self.phase, self.current()) {
            (Phase::Recording, Some((take, _, _))) => {
                let end = self.samples(take.secs(self.midi) + REACH_SECS);
                end.saturating_sub(recorder.len()) as f32 / self.sample_rate as f32
            }
            _ => 0.0,
        }
    }

    fn samples(&self, secs: f32) -> usize {
        (secs * self.sample_rate as f32) as usize
    }

    /// Start the current take (Space): the recording starts at once, and
    /// the key is struck right after.
    pub fn start(&mut self, recorder: &Recorder, now: Instant) {
        if !matches!(self.phase, Phase::Ready | Phase::Problem(_)) {
            return;
        }
        let Some((take, _, _)) = self.current() else {
            return;
        };
        self.pending.clear();
        recorder.start(self.samples(take.secs(self.midi) + REACH_SECS + 1.0));
        self.started = Some(now);
        self.phase = Phase::Recording;
    }

    /// Advance with time: end a take once long enough, pick up the
    /// analysis once done. Returns `true` when something changed.
    pub fn tick(&mut self, recorder: &Recorder, now: Instant) -> bool {
        match self.phase {
            Phase::Recording => {
                let take = self.current().unwrap().0;
                let secs = take.secs(self.midi) + REACH_SECS;
                if recorder.len() >= self.samples(secs) {
                    let x = recorder.stop();
                    if self.silence.is_empty() {
                        // The room before the first strike, if quiet: 30 dB
                        // under the strike, whatever the input level.
                        let quiet_end =
                            onset(&x, self.sample_rate).saturating_sub(self.samples(0.05));
                        let room = &x[..quiet_end.min(x.len())];
                        if room.len() >= self.samples(0.3)
                            && peak_dbfs(room) <= peak_dbfs(&x) - MIN_OVER_ROOM_DB
                        {
                            self.silence = room.to_vec();
                        }
                    }
                    let problems = check_take(&x, self.sample_rate, self.midi);
                    self.pending = x;
                    if problems.is_empty() {
                        self.accept_pending();
                    } else {
                        self.phase = Phase::Problem(problems);
                    }
                    return true;
                }
                self.check_dead(recorder, secs, now)
            }
            Phase::Analyzing => {
                let Some(job) = &self.job else {
                    return false;
                };
                match job.try_recv() {
                    Ok(Ok(report)) => {
                        self.phase = Phase::Done(Box::new(report));
                        self.job = None;
                        true
                    }
                    Ok(Err(e)) => {
                        self.phase = Phase::Failed(e);
                        self.job = None;
                        true
                    }
                    Err(mpsc::TryRecvError::Empty) => false,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        self.phase = Phase::Failed("the analysis stopped".to_string());
                        self.job = None;
                        true
                    }
                }
            }
            _ => false,
        }
    }

    fn check_dead(&mut self, recorder: &Recorder, secs: f32, now: Instant) -> bool {
        let late = self.started.is_some_and(|s| {
            now.saturating_duration_since(s) > Duration::from_secs_f32(secs) + NO_AUDIO_GRACE
        }) && recorder.len() < self.samples(secs).max(1);
        if late {
            recorder.stop();
            self.phase = Phase::Problem(vec![TakeProblem::NoAudio]);
            return true;
        }
        false
    }

    /// Keep the take just judged despite its problems (`G`).
    pub fn keep_anyway(&mut self) {
        if matches!(self.phase, Phase::Problem(_)) && !self.pending.is_empty() {
            self.accept_pending();
        }
    }

    /// Redo the current take (`Enter` on a problem, `R` while recording).
    pub fn redo(&mut self, recorder: &Recorder) {
        recorder.stop();
        self.pending.clear();
        self.phase = Phase::Ready;
    }

    fn accept_pending(&mut self) {
        let take = self.current().unwrap().0;
        self.takes.push((take, std::mem::take(&mut self.pending)));
        self.step += 1;
        if self.step < self.plan.len() {
            self.phase = Phase::Ready;
        } else {
            self.analyze();
        }
    }

    /// Go back to the previous take (`B`); on the report, record the last
    /// take (the unison, or the last string above A5) again, keeping the others.
    pub fn back(&mut self, recorder: &Recorder) {
        recorder.stop();
        self.pending.clear();
        self.job = None;
        let back = matches!(
            self.phase,
            Phase::Ready | Phase::Problem(_) | Phase::Done(_) | Phase::Failed(_)
        );
        if self.step > 0 && back {
            self.step -= 1;
            self.takes.truncate(self.step);
        }
        self.phase = Phase::Ready;
    }

    fn analyze(&mut self) {
        let job = Job {
            note: self.note.clone(),
            midi: self.midi,
            target_hz: self.target_hz,
            strings: self.strings,
            tolerance: self.tolerance,
            sample_rate: self.sample_rate,
            silence: self.silence.clone(),
            takes: self.takes.clone(),
            keep_in: self.keep_in.clone(),
            chord: self.chord.clone(),
        };
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(job.run());
        });
        self.job = Some(rx);
        self.phase = Phase::Analyzing;
    }

    /// Start over from the first take (`V` on the report).
    pub fn restart(&mut self, recorder: &Recorder) {
        recorder.stop();
        self.step = 0;
        self.takes.clear();
        self.pending.clear();
        self.silence.clear();
        self.job = None;
        self.phase = Phase::Ready;
    }

    /// The report, once done.
    pub fn report(&self) -> Option<&Report> {
        match &self.phase {
            Phase::Done(r) => Some(r),
            _ => None,
        }
    }

    /// Run the analysis on this thread (tests).
    #[cfg(test)]
    fn wait(&mut self) {
        if let Some(job) = self.job.take() {
            self.phase = match job.recv() {
                Ok(Ok(r)) => Phase::Done(Box::new(r)),
                Ok(Err(e)) => Phase::Failed(e),
                Err(_) => Phase::Failed("stopped".into()),
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 48_000;

    fn reading(string: u8, cents: f64) -> StringReading {
        StringReading {
            string,
            cents,
            source: ValueSource::Peak,
            apart: None,
        }
    }

    #[test]
    fn durations_follow_the_register() {
        assert_eq!(durations(64), (7.0, 10.0));
        assert_eq!(durations(83), (5.0, 8.0));
        assert_eq!(durations(94), (2.0, 2.0));
        assert_eq!(durations(50), (7.0, 14.0));
        assert_eq!(durations(30), (10.0, 20.0));
        assert_eq!(durations(47), (8.0, 15.0));
        assert_eq!(
            Take::plan(3, 60),
            vec![
                Take::String(1),
                Take::String(2),
                Take::String(3),
                Take::Unison
            ]
        );
        assert_eq!(Take::plan(1, 60), vec![Take::String(1)]);
        assert_eq!(
            Take::plan(3, 103),
            vec![Take::String(1), Take::String(2), Take::String(3)]
        );
        assert_eq!(Take::String(2).file_name("C#4"), "C#4_string2.wav");
    }

    #[test]
    fn a_string_with_two_pitches_gets_no_advice() {
        let mut r = [reading(1, 0.2), reading(2, -4.5), reading(3, 0.1)];
        r[1].source = ValueSource::TwoPitches;
        assert!(advise(&r, 2.0).is_empty());
    }

    #[test]
    fn a_string_with_both_pitches_off_is_brought_back() {
        // A#7, 17 Dec. 2026: string 2 sounded +2.7 and +11.4 c.
        let mut r = [reading(1, -3.3), reading(2, 7.6), reading(3, -2.1)];
        for (x, apart) in r.iter_mut().zip([9.4, 8.7, 10.9]) {
            x.source = ValueSource::TwoPitches;
            x.apart = Some(apart);
        }
        let a = advise(&r, 2.0);
        assert_eq!(a.len(), 1, "{a:?}");
        assert_eq!(a[0].string, 2);
        assert_eq!(a[0].reason, Reason::OffTarget);
        assert!(a[0].aim < a[0].now);
    }

    #[test]
    fn a_tight_note_needs_nothing() {
        let r = [reading(1, 0.2), reading(2, -0.4), reading(3, 0.1)];
        assert!(advise(&r, 2.0).is_empty());
    }

    #[test]
    fn the_center_string_below_the_others_is_brought_to_their_level() {
        // A#5, 15 Dec. 2026: +2.7 / -1.9 / +1.8 with a 3 c tolerance.
        let r = [reading(1, 2.7), reading(2, -1.9), reading(3, 1.8)];
        let a = advise(&r, 3.0);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].string, 2);
        assert_eq!(a[0].reason, Reason::AwayFromOthers);
        assert_eq!(a[0].aim, 2.5); // (2.7 + 1.8) / 2, rounded to 0.5
    }

    #[test]
    fn the_fewest_strings_move() {
        // E5, 15 Dec. 2026: one string on target, two together 1.5 c low:
        // the lone one joins them.
        let r = [reading(1, 0.1), reading(2, -1.8), reading(3, -1.3)];
        let a = advise(&r, 2.0);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].string, 1);
        assert_eq!(a[0].aim, -1.5);
    }

    #[test]
    fn a_note_mostly_off_goes_back_to_the_aim() {
        // C6, 16 Dec. 2026: -1.6 / -8.4 / +1.5: the center far off, the
        // two others 3 c apart. Everything to +0.5; the right one is
        // close enough already.
        let r = [reading(1, -1.6), reading(2, -8.4), reading(3, 1.5)];
        let a = advise(&r, 2.0);
        let moved: Vec<u8> = a.iter().map(|a| a.string).collect();
        assert_eq!(moved, vec![1, 2]);
        assert!(a.iter().all(|a| a.aim == AIM_CENTS));
    }

    #[test]
    fn a_string_off_target_goes_back_to_the_aim() {
        let r = [reading(1, 0.0), reading(2, -5.2), reading(3, 1.0)];
        let a = advise(&r, 2.0);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].string, 2);
        assert_eq!(a[0].reason, Reason::OffTarget);
        assert_eq!(a[0].aim, AIM_CENTS);
    }

    #[test]
    fn with_two_strings_the_one_further_from_the_target_moves() {
        let r = [reading(1, -0.2), reading(2, -1.7)];
        let a = advise(&r, 2.0);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].string, 2);
        assert_eq!(a[0].aim, 0.0);
    }

    #[test]
    fn checks_flag_a_missing_strike_and_a_clipped_one() {
        let quiet = vec![0.001f32; SR as usize * 4];
        assert!(matches!(
            check_take(&quiet, SR, 60)[0],
            TakeProblem::TooQuiet(_)
        ));
        let mut loud = vec![0.0f32; SR as usize * 4];
        for (i, v) in loud.iter_mut().enumerate().skip(SR as usize) {
            *v = (std::f32::consts::TAU * 261.6 * i as f32 / SR as f32).sin();
        }
        let p = check_take(&loud, SR, 60);
        assert!(
            p.iter().any(|p| matches!(p, TakeProblem::Clipped(_))),
            "{p:?}"
        );
    }

    #[test]
    fn a_quiet_input_passes_when_the_strike_stands_over_the_room() {
        // The same take at -40 dBFS: a quiet microphone, not a missing
        // strike. And a strike barely over a loud room fails at any level.
        let take = |gain: f32, room: f32| -> Vec<f32> {
            (0..SR as usize * 4)
                .map(|i| {
                    let t = i as f32 / SR as f32;
                    let hiss = room * (((i * 7919) % 1000) as f32 / 500.0 - 1.0);
                    let note = if t < 1.0 {
                        0.0
                    } else {
                        (std::f32::consts::TAU * 261.6 * t).sin() * (-(t - 1.0) / 2.0).exp()
                    };
                    gain * (note + hiss)
                })
                .collect()
        };
        let quiet = check_take(&take(0.01, 0.001), SR, 60);
        assert!(
            !quiet.iter().any(|p| matches!(p, TakeProblem::TooQuiet(_))),
            "{quiet:?}"
        );
        let noisy = check_take(&take(0.5, 0.1), SR, 60);
        assert!(matches!(noisy[0], TakeProblem::TooQuiet(_)), "{noisy:?}");
    }

    #[test]
    fn the_wrong_key_is_caught() {
        // A D4 struck for a C4.
        let mut x = vec![0.0f32; SR as usize * 5];
        for (i, v) in x.iter_mut().enumerate().skip(SR as usize) {
            let t = (i - SR as usize) as f32 / SR as f32;
            *v = 0.3 * (std::f32::consts::TAU * 293.66 * t).sin() * (-t).exp();
        }
        let p = check_take(&x, SR, 60);
        assert!(
            p.iter()
                .any(|p| matches!(p, TakeProblem::WrongNote(c) if *c > 150)),
            "{p:?}"
        );
    }

    #[test]
    fn a_treble_note_is_not_taken_for_the_wrong_key() {
        // G7 at 44.1 kHz: partial 1 over a faint hiss. Partial 6 of a note
        // 280 c higher passes the Nyquist limit; it must not win for that.
        let sr = 44_100u32;
        let mut x = vec![0.0f32; sr as usize * 3];
        for (i, v) in x.iter_mut().enumerate() {
            let hiss = 0.003 * (((i * 7919) % 1000) as f32 / 500.0 - 1.0);
            let t = i as f32 / sr as f32 - 0.5;
            let note = if t < 0.0 {
                0.0
            } else {
                0.3 * (std::f32::consts::TAU * 3180.0 * t).sin() * (-t * 2.0).exp()
            };
            *v = note + hiss;
        }
        let p = check_take(&x, sr, 103);
        assert!(
            !p.iter().any(|p| matches!(p, TakeProblem::WrongNote(_))),
            "{p:?}"
        );
    }

    #[test]
    fn a_string_between_two_candidates_is_still_heard() {
        // A#7 (17 Dec. 2026): its stretched target sits 34 c over equal
        // temperament; a string at +2 c from it falls between the 30 and
        // 40 c candidates, whose 1 Hz-wide lines missed it.
        let sr = 44_100u32;
        let f = 3803.48 * 2f32.powf(1.7 / 1200.0);
        let mut x = vec![0.0f32; sr as usize * 3];
        for (i, v) in x.iter_mut().enumerate() {
            let hiss = 0.003 * (((i * 7919) % 1000) as f32 / 500.0 - 1.0);
            let t = i as f32 / sr as f32 - 0.5;
            let note = if t < 0.0 {
                0.0
            } else {
                0.3 * (std::f32::consts::TAU * f * t).sin() * (-t * 4.0).exp()
            };
            *v = note + hiss;
        }
        let p = check_take(&x, sr, 106);
        assert!(
            !p.iter().any(|p| matches!(p, TakeProblem::WrongNote(_))),
            "{p:?}"
        );
    }

    /// A string at `cents` from `target`, struck 1 s in.
    fn take(target: f64, cents: f64, secs: f32) -> Vec<f32> {
        let f = target * 2f64.powf(cents / 1200.0);
        let n = (secs * SR as f32) as usize;
        (0..n)
            .map(|i| {
                if i < SR as usize {
                    return 0.0;
                }
                let t = (i - SR as usize) as f64 / SR as f64;
                let mut v = 0.0;
                for k in 1..=6 {
                    v += (std::f64::consts::TAU * k as f64 * f * t).sin() / k as f64;
                }
                (0.2 * v * (-t / 3.0).exp()) as f32
            })
            .collect()
    }

    #[test]
    fn walks_through_every_take_to_a_report() {
        let target = 293.66;
        let recorder = Recorder::new();
        let mut v = Verification::new("D4", 62, target, 3, 2.0, SR, None);
        let now = Instant::now();
        let cents = [0.0, -3.0, 0.2];
        for i in 0..4 {
            assert!(matches!(v.phase(), Phase::Ready), "take {i}");
            // Nothing is recorded before Space.
            assert!(!v.tick(&recorder, now));
            assert!(!recorder.is_recording());
            v.start(&recorder, now);
            assert!(matches!(v.phase(), Phase::Recording));
            let (t, _, _) = v.current().unwrap();
            let x = match t {
                Take::String(n) => take(target, cents[n as usize - 1], t.secs(62) + REACH_SECS),
                Take::Unison => take(target, 0.0, t.secs(62) + REACH_SECS),
            };
            recorder.push(&x[..SR as usize]);
            assert!(!v.tick(&recorder, now));
            recorder.push(&x[SR as usize..]);
            assert!(v.tick(&recorder, now));
        }
        assert!(matches!(v.phase(), Phase::Analyzing));
        v.wait();
        let report = v.report().expect("a report");
        assert_eq!(report.readings.len(), 3);
        assert!(
            (report.readings[1].cents + 3.0).abs() < 0.2,
            "{:?}",
            report.readings
        );
        assert_eq!(report.advice.len(), 1);
        assert_eq!(report.advice[0].string, 2);
        assert!(report.unison_cents.is_some());
        assert!(!report.is_ok());
    }

    #[test]
    fn a_report_says_what_its_overtones_ask_for() {
        let mut r = Report::build("C#2", 37, 68.757, 2, 2.0, &[]);
        r.readings = vec![
            StringReading {
                source: ValueSource::Needle,
                ..reading(1, -7.92)
            },
            StringReading {
                source: ValueSource::Needle,
                ..reading(2, -7.39)
            },
        ];
        // C#2, 19 Dec. 2026, 08h03: they agree.
        r.overtone_gaps = vec![(2, -0.3), (3, 0.7), (4, -2.1), (5, -5.3)];
        assert_eq!(
            r.overtones(),
            Some(Overtones::Agree {
                hz: 0.9,
                partial: 5
            })
        );
        // D#2, 18 Dec. 2026, 18h25: a compromise.
        r.midi = 39;
        r.target_hz = 77.24;
        r.readings[0].cents = -0.69;
        r.readings[1].cents = 0.66;
        r.overtone_gaps = vec![(2, -1.4), (3, -5.2), (4, -9.0), (5, -13.4)];
        assert!(
            matches!(r.overtones(), Some(Overtones::Compromise { aims, .. }) if aims == [(1, 5.0), (2, -4.0)]),
            "{:?}",
            r.overtones()
        );
        // Readings not from the needle (before 18 Dec.): nothing said.
        r.readings[0].source = ValueSource::Model;
        assert_eq!(r.overtones(), None);
        // C3, 19 Dec. 2026: two strings above the bass, read as the live
        // needle reads there (partials 2 and up); partial 5 7 c apart.
        r.midi = 48;
        r.target_hz = 130.81;
        for x in r.readings.iter_mut() {
            x.source = ValueSource::Upper;
            x.cents = 0.0;
        }
        r.overtone_gaps = vec![(2, -0.4), (3, 2.2), (4, 1.8), (5, 7.3)];
        assert!(
            matches!(r.overtones(), Some(Overtones::Compromise { aims, now_hz, best_hz })
                if aims[0].1 < 0.0 && aims[1].1 > 1.0 && now_hz > 2.5 && best_hz < 1.1),
            "{:?}",
            r.overtones()
        );
        // Three strings: no compromise between two.
        r.strings = 3;
        assert_eq!(r.overtones(), None);
    }

    #[test]
    fn a_small_compromise_is_advised_too() {
        // F#3, 22 Dec. 2026: -0.5 / +2.3 on the needle, the unison plainly
        // off; best shift 1.7 c between the strings.
        let gaps = vec![(2, -1.8), (3, -6.2), (4, -3.5), (5, -4.0)];
        let readings = [reading(1, -0.455), reading(2, 2.285)];
        let (advice, (now, best)) = compromise_advice(&readings, &gaps, 184.42).unwrap();
        assert!(now > 1.0 && best < 0.7 * now, "{now} {best}");
        let aim = |s: u8| advice.iter().find(|a| a.string == s).map(|a| a.aim);
        assert_eq!((aim(1), aim(2)), (Some(1.5), Some(-0.5)), "{advice:?}");
    }

    #[test]
    fn a_chords_aim_reached_is_not_off_target() {
        // E2 brought to -2.5 for C2-E2-G2: out of tolerance from the
        // model's target, at the chord's aim.
        let mut r = Report::build("E2", 40, 82.3, 2, 2.0, &[]);
        r.readings = vec![reading(1, -2.3), reading(2, -2.7)];
        r.advice = advise(&r.readings, 2.0);
        assert!(!r.advice.is_empty());
        r.apply_chord("C2-E2-G2", -2.5);
        assert!(r.advice.is_empty(), "{:?}", r.advice);
        assert!(r.chord.as_ref().unwrap().reached());

        // Left at the model's target: judged as before, the chord's aim
        // not reached (maybe on purpose).
        let mut r = Report::build("E2", 40, 82.3, 2, 2.0, &[]);
        r.readings = vec![reading(1, 0.3), reading(2, 0.6)];
        r.apply_chord("C2-E2-G2", -2.5);
        let c = r.chord.as_ref().unwrap();
        assert!(r.advice.is_empty() && !c.judged && !c.reached());

        // Going for it, one string still off: brought to the chord's aim.
        let mut r = Report::build("E2", 40, 82.3, 2, 2.0, &[]);
        r.readings = vec![reading(1, -2.5), reading(2, -5.5)];
        r.apply_chord("C2-E2-G2", -2.5);
        assert!(r.chord.as_ref().unwrap().judged);
        assert_eq!(r.advice.len(), 1, "{:?}", r.advice);
        assert_eq!(r.advice[0].string, 2);
        assert!((r.advice[0].aim + 2.5).abs() <= 1.0, "{:?}", r.advice);
    }

    #[test]
    fn both_compromises_reached_are_kept() {
        // D#2: the unison compromise (+5.0 / -4.0 from the model's
        // target), moved by a chord's -2.5: +2.0 / -7.0.
        // The gaps were measured with the strings at -0.69 / +0.66; they
        // move with the strings.
        let at = |l: f64, r: f64| -> Vec<(u8, f64)> {
            [(2, -1.4), (3, -5.2), (4, -9.0), (5, -13.4)]
                .iter()
                .map(|&(k, g)| (k, g + (l - r) - (-0.69 - 0.66)))
                .collect()
        };
        let mut r = Report::build("D#2", 39, 77.24, 2, 2.0, &[]);
        r.overtone_gaps = at(2.0, -7.0);
        r.readings = vec![reading(1, 2.0), reading(2, -7.0)];
        r.apply_chord("C2-D#2-G2", -2.5);
        assert!(r.advice.is_empty(), "{:?}", r.advice);
        assert!(r.overtone_beats.is_some());
        assert!(r.chord.as_ref().unwrap().reached());
        // The unison compromise alone: kept too, the chord's aim not
        // reached.
        r.readings = vec![reading(1, 5.0), reading(2, -4.0)];
        r.overtone_gaps = at(5.0, -4.0);
        r.advice = compromise_advice(&r.readings, &r.overtone_gaps, r.target_hz)
            .unwrap()
            .0;
        r.overtone_beats = None;
        r.apply_chord("C2-D#2-G2", -2.5);
        assert!(r.advice.is_empty(), "{:?}", r.advice);
        assert!(!r.chord.as_ref().unwrap().judged);
    }

    #[test]
    fn verifications_keep_each_notes_latest_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("verifications").join("piano.json");
        let mut v = Verifications::load(&path);
        assert!(v.reports.is_empty());
        let mut r = Report::build("C#2", 37, 68.757, 2, 2.0, &[]);
        v.keep(r.clone());
        r.tolerance = 3.0;
        v.keep(r.clone());
        v.save(&path).unwrap();
        let back = Verifications::load(&path);
        assert_eq!(back.reports.len(), 1);
        assert_eq!(back.latest(37), Some(&r));
        assert_eq!(back.latest(38), None);
    }

    #[test]
    fn overtones_that_agree_give_their_fastest_beat_lined_up() {
        // C#2, 19 Dec. 2026, 08h03: p5 5 c apart, 0.95 beat a second.
        let readings = [reading(1, -7.92), reading(2, -7.39)];
        let gaps = [(2, -0.3), (3, 0.7), (4, -2.1), (5, -5.3)];
        let (hz, k) = lined_up_fastest(&readings, &gaps, 68.757).expect("a beat");
        assert_eq!(k, 5);
        assert!((hz - 0.95).abs() < 0.01, "{hz}");
        assert!(compromise_advice(&readings, &gaps, 68.757).is_none());
    }

    #[test]
    fn strings_at_the_compromise_stay_there() {
        let reading = |string, cents| StringReading {
            string,
            cents,
            source: ValueSource::Needle,
            apart: None,
        };
        // D#2, 18 Dec. 2026, 18h25: lined up on the needle.
        let (advice, (now, best)) = compromise_advice(
            &[reading(1, -0.69), reading(2, 0.66)],
            &[(2, -1.4), (3, -5.2), (4, -9.0), (5, -13.4)],
            77.24,
        )
        .expect("a compromise");
        let aims: Vec<(u8, f64)> = advice.iter().map(|a| (a.string, a.aim)).collect();
        assert_eq!(aims, vec![(1, 5.0), (2, -4.0)]);
        assert!(advice.iter().all(|a| a.reason == Reason::Overtones));
        assert!(now > 2.5 && best < 1.0, "{now} {best}");
        // 18h30: brought there; they were sent back to +0.5.
        let (advice, _) = compromise_advice(
            &[reading(1, 4.99), reading(2, -3.9)],
            &[(2, 8.5), (3, 5.1), (4, 1.5), (5, -3.2)],
            77.24,
        )
        .expect("still the compromise");
        assert!(advice.is_empty(), "{advice:?}");
    }

    #[test]
    fn strings_whose_overtones_run_apart_are_split_where_the_unison_beats_slowest() {
        // D#2, 18 Dec. 2026, after tuning to the needle.
        let gaps = [(2, -0.7), (3, -4.1), (4, -7.9), (5, -12.5)];
        let c = compromise(&gaps, 77.24).expect("worth a compromise");
        assert!((c.shift - 9.1).abs() < 0.3, "{c:?}");
        assert!(c.now_hz > 2.5 && c.best_hz < 1.0, "{c:?}");
        // F2: small gaps, the needle's aims stand.
        assert_eq!(
            compromise(&[(2, -1.7), (3, -0.3), (4, 1.2), (5, 1.5)], 87.3),
            None
        );
        assert_eq!(compromise(&[(2, -0.7), (3, -4.1)], 77.24), None);
    }

    #[test]
    fn below_c3_the_unison_gives_no_pitch_and_the_note_is_the_strings_mean() {
        let target = 110.0;
        let a = |cents| {
            crate::audio::verify::analyze_take(&take(target, cents, 4.0), SR, 45, target, None)
        };
        let r = Report::build(
            "A2",
            45,
            target,
            2,
            2.0,
            &[
                (Take::String(1), a(0.0)),
                (Take::String(2), a(1.0)),
                (Take::Unison, a(0.5)),
            ],
        );
        assert_eq!(r.unison_cents, None);
        assert!(
            r.readings.iter().all(|x| x.source == ValueSource::Needle),
            "{r:?}"
        );
        let mean = (r.readings[0].cents + r.readings[1].cents) / 2.0;
        assert_eq!(r.note_cents(), Some(mean));
        // String 1 minus string 2, partial by partial.
        assert_eq!(
            r.overtone_gaps.iter().map(|g| g.0).collect::<Vec<_>>(),
            vec![2, 3, 4, 5],
            "{r:?}"
        );
        assert!(
            r.overtone_gaps.iter().all(|g| (g.1 + 1.0).abs() < 0.2),
            "{r:?}"
        );
    }

    #[test]
    fn the_unison_alone_can_be_recorded_again_from_the_report() {
        let target = 293.66;
        let recorder = Recorder::new();
        let mut v = Verification::new("D4", 62, target, 2, 2.0, SR, None);
        let now = Instant::now();
        let record = |v: &mut Verification, cents: f64| {
            v.start(&recorder, now);
            let (t, _, _) = v.current().unwrap();
            recorder.push(&take(target, cents, t.secs(62) + REACH_SECS));
            v.tick(&recorder, now);
        };
        record(&mut v, 0.0);
        record(&mut v, 0.0);
        // A wrong unison: one string still muted, say. Here: way off.
        record(&mut v, 6.0);
        v.wait();
        assert!(v.report().is_some());
        v.back(&recorder);
        assert!(matches!(v.phase(), Phase::Ready));
        assert_eq!(v.current(), Some((Take::Unison, 3, 3)));
        record(&mut v, 0.0);
        v.wait();
        let r = v.report().expect("a report");
        assert_eq!(r.readings.len(), 2, "the strings' takes are kept");
        assert!(r.unison_cents.is_some_and(|c| c.abs() < 0.5), "{r:?}");
    }

    #[test]
    fn the_room_is_heard_before_the_first_strike() {
        let recorder = Recorder::new();
        let mut v = Verification::new("D4", 62, 293.66, 1, 2.0, SR, None);
        let now = Instant::now();
        assert_eq!(v.room(&recorder), None, "not recording");
        v.start(&recorder, now);
        let hiss = |n: usize| -> Vec<f32> {
            (0..n)
                .map(|i| 0.001 * (((i * 7919) % 1000) as f32 / 500.0 - 1.0))
                .collect()
        };
        recorder.push(&hiss(SR as usize / 10));
        assert_eq!(v.room(&recorder), Some(Room::Listening));
        // A key click (5 ms) is no strike.
        recorder.push(&vec![0.2f32; SR as usize / 200]);
        recorder.push(&hiss(SR as usize / 20));
        assert_eq!(v.room(&recorder), Some(Room::Listening));
        recorder.push(&hiss(SR as usize / 2));
        assert_eq!(v.room(&recorder), Some(Room::Heard));
        // A strike now changes nothing.
        recorder.push(&take(293.66, 0.0, 1.0)[SR as usize - 10..]);
        assert_eq!(v.room(&recorder), Some(Room::Heard));

        // Struck 0.1 s in: too soon.
        let mut v = Verification::new("D4", 62, 293.66, 1, 2.0, SR, None);
        v.start(&recorder, now);
        recorder.push(&hiss(SR as usize / 10));
        recorder.push(&take(293.66, 0.0, 1.5)[SR as usize - 10..]);
        assert_eq!(v.room(&recorder), Some(Room::StruckTooSoon));
    }

    #[test]
    fn a_dead_input_is_reported() {
        let recorder = Recorder::new();
        let mut v = Verification::new("D4", 62, 293.66, 1, 2.0, SR, None);
        let now = Instant::now();
        v.start(&recorder, now);
        assert!(!v.tick(&recorder, now));
        assert!(v.tick(&recorder, now + Duration::from_secs(20)));
        assert!(matches!(v.phase(), Phase::Problem(p) if p == &vec![TakeProblem::NoAudio]));
    }

    #[test]
    fn kept_takes_land_in_a_folder_with_their_report() {
        let dir = std::env::temp_dir().join(format!("pianito-verify-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let target = 440.0;
        let recorder = Recorder::new();
        let mut v = Verification::new("A4", 69, target, 1, 2.0, SR, Some(dir.clone()));
        let now = Instant::now();
        v.start(&recorder, now);
        let mut x = vec![0.0001f32; SR as usize / 2];
        x.extend(take(target, 0.0, 7.5));
        recorder.push(&x);
        v.tick(&recorder, now);
        v.wait();
        let report = v.report().expect("a report");
        assert!(report.is_ok(), "{report:?}");
        assert!(dir.join("A4_silence.wav").exists());
        assert!(dir.join("A4_string1.wav").exists());
        let saved: Report =
            serde_json::from_str(&std::fs::read_to_string(dir.join("report.json")).unwrap())
                .unwrap();
        assert_eq!(saved.readings.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
