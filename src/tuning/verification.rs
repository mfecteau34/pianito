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

/// Room kept before the strike in each take: the analysis finds the strike
/// in it, and the first take's, if quiet, is the room noise subtracted from
/// every spectrum so a hum's peaks don't pose as partials.
pub const PREROLL_SECS: f32 = 1.0;
/// A strike: a 10 ms block at least this loud (dBFS)...
const STRIKE_MIN_DBFS: f32 = -40.0;
/// ...and this much above the loudest of the 80 ms before it (dB). On 203
/// takes, strikes rose 20 dB or more; other sounds before them, 14 at most.
const STRIKE_JUMP_DB: f32 = 15.0;
/// Seconds after a strike to tell which note it was.
const CONFIRM_SECS: f32 = 1.2;
/// While listening, keep at most this much (s), trimmed to [`LISTEN_KEEP_SECS`].
const LISTEN_MAX_SECS: f32 = 6.0;
const LISTEN_KEEP_SECS: f32 = 2.0;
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
const DURATIONS: [(u8, (f32, f32)); 5] = [
    (72, (5.0, 8.0)),  // C5 and up
    (60, (7.0, 10.0)), // C4-B4
    (48, (7.0, 14.0)), // C3-B3
    (36, (8.0, 20.0)), // C2-B2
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
    /// The takes of a note with `strings` strings: each string, then the
    /// unison (not for a single string).
    pub fn plan(strings: u8) -> Vec<Take> {
        let mut plan: Vec<Take> = (1..=strings.max(1)).map(Take::String).collect();
        if strings > 1 {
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
    /// Barely any sound (peak dBFS): no strike?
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
            Self::TooQuiet(db) => format!("Very quiet ({:.0} dBFS): was the note struck?", db),
            Self::Clipped(db) => format!(
                "Clipped ({:.1} dBFS): strike softer or lower the input gain.",
                db
            ),
            Self::StrikeTooEarly => "Struck before listening began: strike again.".to_string(),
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
    let mut problems = Vec::new();
    if peak >= -0.5 {
        problems.push(TakeProblem::Clipped(peak));
    } else if peak < -30.0 {
        return vec![TakeProblem::TooQuiet(peak)];
    }
    let sr = sample_rate as f64;
    let len = x.len() as f64 / sr;
    let strike = onset(x, sample_rate) as f64 / sr;
    if strike < 0.05 {
        problems.push(TakeProblem::StrikeTooEarly);
    }
    // At least 3 s of sound after the strike (4 s on long takes).
    let needed = 3.0f64.max(4.0f64.min(len - 2.0));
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
    let mut best = (f64::NEG_INFINITY, 0);
    for c in (-300..=300).step_by(10) {
        let f = f0 * 2f64.powf(c as f64 / 1200.0);
        let mut score = 0.0;
        for h in 1..=6 {
            let fh = h as f64 * f;
            if fh >= sr / 2.0 - 50.0 {
                break;
            }
            let i = (fh / df) as usize;
            if i < 2 || i + 3 > s.len() {
                break;
            }
            let m = s[i - 2..i + 3].iter().cloned().fold(0.0, f64::max);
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
    /// that moved too much), or partials 2 and up (C3-B4).
    pub source: ValueSource,
}

/// Why a string should be touched up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// Outside the tolerance.
    OffTarget,
    /// Too far from the other strings.
    AwayFromOthers,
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
    /// Whether unison beats can be measured at this pitch.
    pub beats_measurable: bool,
    /// What to touch up (empty: nothing).
    pub advice: Vec<Advice>,
    /// Where the takes were kept, if they were.
    pub recordings: Option<String>,
    /// When it was made.
    pub at: chrono::DateTime<chrono::Utc>,
}

impl Report {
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
        for (take, analysis) in analyses {
            let Some(a) = analysis else { continue };
            match take {
                Take::String(n) => {
                    if let Some((cents, source)) = a.value(midi, true) {
                        readings.push(StringReading {
                            string: *n,
                            cents,
                            source,
                        });
                    }
                }
                Take::Unison => {
                    unison_cents = a.value(midi, false).map(|v| v.0);
                    unison_gap = a.beats.as_ref().and_then(|b| b.widest_upper());
                }
            }
        }
        let advice = advise(&readings, tolerance);
        Self {
            note: note.to_string(),
            midi,
            target_hz,
            strings,
            tolerance,
            readings,
            unison_cents,
            unison_gap,
            beats_measurable: midi <= BEATS_MAX_MIDI,
            advice,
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

    /// Below C3: partial 1 is weak, the reading less certain.
    pub fn is_bass(&self) -> bool {
        self.midi < BASS_MIDI
    }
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
    readings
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
        .collect()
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

/// Where the verification stands.
#[derive(Debug)]
pub enum Phase {
    /// Listening for the strike of the current take.
    Ready,
    /// Recording the current take, struck.
    Recording,
    /// The take has problems: strike again to redo it, or keep it anyway
    /// (listening meanwhile).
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
    /// Next sample to scan for a strike, and the last blocks' levels (dB).
    scanned: usize,
    levels: Vec<f32>,
    /// The strike of the take being recorded (sample in the recorder).
    onset: usize,
    confirmed: bool,
    /// The last strike ignored: another note, this far (c).
    ignored: Option<i32>,
    keep_in: Option<PathBuf>,
    job: Option<Receiver<Result<Report, String>>>,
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
            plan: Take::plan(strings),
            step: 0,
            silence: Vec::new(),
            takes: Vec::new(),
            pending: Vec::new(),
            phase: Phase::Ready,
            started: None,
            scanned: 0,
            levels: Vec::new(),
            onset: 0,
            confirmed: false,
            ignored: None,
            keep_in,
            job: None,
        }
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

    /// Seconds left in the current take, once struck.
    pub fn seconds_left(&self, recorder: &Recorder) -> f32 {
        match (&self.phase, self.current()) {
            (Phase::Recording, Some((take, _, _))) => {
                let end = self.onset + self.samples(take.secs(self.midi));
                end.saturating_sub(recorder.len()) as f32 / self.sample_rate as f32
            }
            _ => 0.0,
        }
    }

    /// The last sound heard that was another note: how far, in cents.
    pub fn ignored(&self) -> Option<i32> {
        self.ignored
    }

    fn samples(&self, secs: f32) -> usize {
        (secs * self.sample_rate as f32) as usize
    }

    /// Whether it is waiting for a strike.
    fn listening(&self) -> bool {
        matches!(self.phase, Phase::Ready | Phase::Problem(_)) && self.current().is_some()
    }

    fn listen(&mut self, recorder: &Recorder, now: Instant) {
        let secs = self.current().map_or(0.0, |(t, _, _)| t.secs(self.midi));
        recorder.start(self.samples(LISTEN_MAX_SECS.max(PREROLL_SECS + secs) + 1.0));
        self.started = Some(now);
        self.onset = 0;
        self.scanned = 0;
        self.levels.clear();
    }

    /// Scan what came in since the last call for a strike: a sample index.
    fn find_strike(&mut self, recorder: &Recorder) -> Option<usize> {
        let block = (self.sample_rate / 100).max(1) as usize;
        let x = recorder.since(self.scanned);
        for c in x.chunks_exact(block) {
            let rms = (c.iter().map(|&v| v * v).sum::<f32>() / block as f32).sqrt();
            let db = 20.0 * (rms + 1e-9).log10();
            let before = self.levels.len().saturating_sub(2);
            let floor = self.levels[..before]
                .iter()
                .cloned()
                .fold(f32::NEG_INFINITY, f32::max);
            let at = self.scanned;
            self.scanned += block;
            if self.levels.len() >= 8 && db >= STRIKE_MIN_DBFS && db - floor >= STRIKE_JUMP_DB {
                self.levels.clear();
                return Some(at);
            }
            self.levels.push(db);
            if self.levels.len() > 10 {
                self.levels.remove(0);
            }
        }
        None
    }

    /// Advance with time: listen for the strike, end a take once long
    /// enough, pick up the analysis once done. Returns `true` when
    /// something changed.
    pub fn tick(&mut self, recorder: &Recorder, now: Instant) -> bool {
        let mut changed = false;
        if self.listening() {
            if !recorder.is_recording() {
                self.listen(recorder, now);
                return false;
            }
            match self.find_strike(recorder) {
                Some(at) => {
                    self.onset = at;
                    self.confirmed = false;
                    self.pending.clear();
                    self.started = Some(now);
                    self.phase = Phase::Recording;
                    changed = true;
                }
                None => {
                    if recorder.len() > self.samples(LISTEN_MAX_SECS) {
                        let dropped = recorder.keep_last(self.samples(LISTEN_KEEP_SECS));
                        self.scanned = self.scanned.saturating_sub(dropped);
                    }
                    if matches!(self.phase, Phase::Ready) {
                        return self.check_dead(recorder, 0.0, now);
                    }
                    return false;
                }
            }
        }
        match self.phase {
            Phase::Recording => {
                let take = self.current().unwrap().0;
                let len = recorder.len();
                let pre = self.onset.min(self.samples(PREROLL_SECS));
                if !self.confirmed && len >= self.onset + self.samples(CONFIRM_SECS) {
                    let x = recorder.since(self.onset - pre);
                    let strike = pre as f64 / self.sample_rate as f64;
                    match heard_offset(&x, self.sample_rate, self.midi, strike) {
                        Some(off) if off.abs() > 70 => {
                            // Another key, or a knock: keep listening.
                            recorder.stop();
                            self.ignored = Some(off);
                            self.phase = Phase::Ready;
                            return true;
                        }
                        _ => {
                            self.confirmed = true;
                            self.ignored = None;
                        }
                    }
                }
                let end = self.onset + self.samples(take.secs(self.midi));
                if self.confirmed && len >= end {
                    let full = recorder.stop();
                    let x = full[self.onset - pre..end.min(full.len())].to_vec();
                    if self.silence.is_empty() {
                        // The room before the first strike, if quiet.
                        let quiet_end = self.onset.saturating_sub(self.samples(0.05));
                        let room = full.get(self.onset - pre..quiet_end).unwrap_or(&[]);
                        if room.len() >= self.samples(0.5) && peak_dbfs(room) <= -30.0 {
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
                changed | self.check_dead(recorder, take.secs(self.midi), now)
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
        }) && recorder.len() < self.onset + self.samples(secs).max(1);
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

    /// Go back to the previous take (`B`).
    pub fn back(&mut self, recorder: &Recorder) {
        recorder.stop();
        self.pending.clear();
        if self.step > 0 && matches!(self.phase, Phase::Ready | Phase::Problem(_)) {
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
        }
    }

    #[test]
    fn durations_follow_the_register() {
        assert_eq!(durations(64), (7.0, 10.0));
        assert_eq!(durations(83), (5.0, 8.0));
        assert_eq!(durations(50), (7.0, 14.0));
        assert_eq!(durations(30), (10.0, 20.0));
        assert_eq!(
            Take::plan(3),
            vec![
                Take::String(1),
                Take::String(2),
                Take::String(3),
                Take::Unison
            ]
        );
        assert_eq!(Take::plan(1), vec![Take::String(1)]);
        assert_eq!(Take::String(2).file_name("C#4"), "C#4_string2.wav");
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
            // Listening starts by itself; no key.
            assert!(!v.tick(&recorder, now));
            assert!(recorder.is_recording());
            let (t, _, _) = v.current().unwrap();
            let x = match t {
                Take::String(n) => take(target, cents[n as usize - 1], t.secs(62) + 1.0),
                Take::Unison => take(target, 0.0, t.secs(62) + 1.0),
            };
            // Half a second of room: still listening.
            recorder.push(&x[..SR as usize / 2]);
            assert!(!v.tick(&recorder, now));
            assert!(matches!(v.phase(), Phase::Ready));
            // The strike, then the ring: the take ends by itself.
            recorder.push(&x[SR as usize / 2..]);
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
    fn a_knock_or_another_key_is_ignored_and_listening_goes_on() {
        let target = 293.66;
        let recorder = Recorder::new();
        let mut v = Verification::new("D4", 62, target, 1, 2.0, SR, None);
        let now = Instant::now();
        v.tick(&recorder, now);
        // Two and a half semitones above: another key.
        recorder.push(&take(target * 2f64.powf(250.0 / 1200.0), 0.0, 3.0));
        assert!(v.tick(&recorder, now));
        assert!(matches!(v.phase(), Phase::Ready), "{:?}", v.phase());
        assert!(v.ignored().is_some_and(|c| c > 150), "{:?}", v.ignored());
        // Then the right key: recorded.
        v.tick(&recorder, now);
        recorder.push(&take(target, 0.0, 8.0));
        assert!(v.tick(&recorder, now));
        assert!(matches!(v.phase(), Phase::Analyzing), "{:?}", v.phase());
        assert_eq!(v.ignored(), None);
    }

    #[test]
    fn listening_long_keeps_little_and_still_finds_the_strike() {
        let target = 293.66;
        let recorder = Recorder::new();
        let mut v = Verification::new("D4", 62, target, 1, 2.0, SR, None);
        let now = Instant::now();
        v.tick(&recorder, now);
        // A minute of a quiet room, a second at a time, with a soft hum.
        for s in 0..60 {
            let hum: Vec<f32> = (0..SR as usize)
                .map(|i| {
                    let t = (s * SR as usize + i) as f32 / SR as f32;
                    0.001 * (std::f32::consts::TAU * 60.0 * t).sin()
                })
                .collect();
            recorder.push(&hum);
            assert!(!v.tick(&recorder, now));
            assert!(recorder.len() <= (LISTEN_MAX_SECS * SR as f32) as usize + SR as usize);
        }
        recorder.push(&take(target, 0.0, 8.0));
        assert!(v.tick(&recorder, now));
        assert!(matches!(v.phase(), Phase::Analyzing), "{:?}", v.phase());
        v.wait();
        let r = v.report().expect("a report");
        assert!(r.readings[0].cents.abs() < 0.3, "{:?}", r.readings);
    }

    #[test]
    fn a_dead_input_is_reported() {
        let recorder = Recorder::new();
        let mut v = Verification::new("D4", 62, 293.66, 1, 2.0, SR, None);
        let now = Instant::now();
        assert!(!v.tick(&recorder, now));
        assert!(!v.tick(&recorder, now));
        assert!(v.tick(&recorder, now + Duration::from_secs(10)));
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
        v.tick(&recorder, now);
        let mut x = vec![0.0001f32; SR as usize];
        x.extend(take(target, 0.0, 8.0));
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
