//! Offline analysis of a recorded take, for "Verify note".
//!
//! The live needle reads 400 ms windows as the note sounds. Once a note is
//! tuned, each string (and the unison) is recorded for several seconds and
//! analysed here, with all the time it needs:
//!
//! - the strike is found in the take (first 5 ms block at 30 % of the
//!   loudest one);
//! - a grid search over `f0` (±250 c of the target) and the stiffness `B`
//!   finds where the partials are, on a long, zero-padded spectrum; each
//!   partial's peak is then located to sub-bin precision and `(f0, B)` is
//!   refitted by least squares;
//! - partial 1 is then followed slice by slice (0.5 s, 1 s below C3) until
//!   the note fades: its own peak (`peak`) and the stiff-string model value
//!   `f0 sqrt(1 + B)` (`model`), as medians with their spread;
//! - for a unison, each partial's envelope is searched for a beat: three
//!   strings beat pairwise, so the rates fall in groups, one per pair, each
//!   giving the gap between two strings in cents.
//!
//! A silence take (the room alone) is subtracted from every spectrum, so a
//! hum's peaks don't pose as partials.
//!
//! This is a port of the field-test tool `truth.py`, which was checked
//! against tuning by fifths and by ear on a real upright; `cargo run
//! --release --example verify_takes` runs it on recorded takes.

use rustfft::{num_complex::Complex, FftPlanner};
use serde::{Deserialize, Serialize};

/// Zero-padded FFT length of every spectrum (~0.05 Hz bins at 48 kHz).
const FFT_LEN: usize = 1 << 20;
/// Beat periods a partial must last for its rate to count.
const BEAT_PERIODS: f64 = 2.5;
/// A beat swinging a partial's envelope less than this is not taken.
const BEAT_DEPTH: f64 = 0.15;
/// Below C3, a beat from this swing up to [`BEAT_DEPTH`] is reported as
/// faint.
const FAINT_DEPTH: f64 = 0.05;
/// Partial 1's p10-p90 spread (cents) beyond which a single string's
/// partial 1 is too unstable to read its peak: the model value is used.
/// Stable strings measured 1.3-3.0 c, unstable ones 4.4-4.7 c.
pub const UNSTABLE_SPREAD_CENTS: f64 = 3.5;
/// Below this MIDI note (C3), partial 1 is too weak to trust its peak: the
/// model value is used.
pub const BASS_MIDI: u8 = 48;
/// How far apart (cents) two peaks of a single string count as the two
/// pitches of false beats: closer ones aren't parted in half a second;
/// further ones are another note.
pub const TWO_PITCHES_CENTS: std::ops::Range<f64> = 3.0..15.0;
/// The second of two pitches is at least this strong next to the first
/// (amplitude): weaker, it hardly moves the pitch heard. On the takes kept
/// from C6 to E7 the second pitches run 0.45 to 0.96; single pitches show
/// sidelobes and room peaks under 0.4.
pub const TWO_PITCHES_RATIO: f64 = 0.4;
/// From this note (C7) up, only the note's first 10 dB are read. The note
/// loses 15 to 20 dB in its first quarter second there, and what follows is
/// the aftersound the strings of the note share, a cent or more off: B7
/// (17 Dec. 2026) read -2.3 / -1.9 / -2.1 c, -1.4 / -1.9 / -1.1 at the
/// strike, where the needle reads it. One slice or two, at that pace.
pub const FAST_DECAY_MIDI: u8 = 96;
/// From this note (C6) up, the note's reading is taken from its first
/// 20 dB only, in quarter-second slices: it fades within a second or two.
pub const TREBLE_MIDI: u8 = 84;

fn cents(f: f64, target: f64) -> f64 {
    1200.0 * (f / target).log2()
}

/// Median, p10, p90 and the medians before and after 2 s, in cents.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SeriesStats {
    /// Slices counted.
    pub n: usize,
    /// Median over the note.
    pub median: f64,
    /// 10th percentile.
    pub p10: f64,
    /// 90th percentile.
    pub p90: f64,
    /// Median of the slices before 2 s.
    pub early: Option<f64>,
    /// Median of the slices from 2 s on.
    pub late: Option<f64>,
}

impl SeriesStats {
    fn of(points: &[(f64, f64)]) -> Option<Self> {
        if points.is_empty() {
            return None;
        }
        let values: Vec<f64> = points.iter().map(|&(_, v)| v).collect();
        let early: Vec<f64> = points.iter().filter(|p| p.0 < 2.0).map(|p| p.1).collect();
        let late: Vec<f64> = points.iter().filter(|p| p.0 >= 2.0).map(|p| p.1).collect();
        Some(Self {
            n: values.len(),
            median: median(&values)?,
            p10: percentile(&values, 10.0),
            p90: percentile(&values, 90.0),
            early: median(&early),
            late: median(&late),
        })
    }

    /// p90 - p10.
    pub fn spread(&self) -> f64 {
        self.p90 - self.p10
    }
}

/// Beats found in a take.
#[derive(Debug, Clone, PartialEq)]
pub struct Beats {
    /// Gaps between two strings (cents), widest first: one per group of
    /// partials beating at the same rate.
    pub gaps_cents: Vec<f64>,
    /// The same from partials 2-5 only (below C3, each partial's own gap,
    /// see [`Analyzer::beats`]). Partial 1 (pulled by the bridge)
    /// and the high partials beat on a single string too (a mute letting a
    /// neighbour ring, the string's two planes of vibration): partials
    /// 2-5 are the ones that tell strings apart.
    pub upper_gaps_cents: Vec<f64>,
    /// The smallest gap this take could show (slower beats don't fit).
    pub limit_cents: f64,
    /// Below C3: partials 2-5 whose beat swings the sound only
    /// [`FAINT_DEPTH`] to [`BEAT_DEPTH`] (gaps, widest first). The beat is
    /// there, how clearly depends on the strike (D2, 18 Dec. 2026: the
    /// same 6.5-6.9 c on partial 5 swung 56 % at 18h14, 9 % at 21h07).
    pub faint_upper_cents: Vec<f64>,
    /// Below C3: partials 2-5 whose beat was left out because the room,
    /// before the strike, already held a steady sound where the beat puts
    /// the other tone (partial number, that sound in Hz).
    pub room_tones: Vec<(u8, f64)>,
}

impl Beats {
    /// The widest gap, the one to fix first.
    pub fn widest(&self) -> Option<f64> {
        self.gaps_cents.first().copied()
    }

    /// The widest gap partials 2-5 show.
    pub fn widest_upper(&self) -> Option<f64> {
        self.upper_gaps_cents.first().copied()
    }
}

/// What one take says.
#[derive(Debug, Clone, PartialEq)]
pub struct TakeAnalysis {
    /// Strike, seconds from the start of the take.
    pub onset_s: f64,
    /// Fitted stiffness coefficient.
    pub b: f64,
    /// Partial 1 by the stiff-string model, from one long window (cents).
    pub p1_model_cents: f64,
    /// Partial 1's own peak in that window (cents).
    pub p1_peak_cents: Option<f64>,
    /// Partial 1 by the model, slice by slice.
    pub model: Option<SeriesStats>,
    /// Partial 1's own peak, slice by slice.
    pub peak: Option<SeriesStats>,
    /// Partial 1 where partials 2 and up place it (stiff-string fit
    /// without partial 1), slice by slice: what the live needle follows in
    /// [`crate::audio::steady::STIFFNESS_RANGE_HZ`].
    pub upper: Option<SeriesStats>,
    /// Beats (not below C2... see [`analyze_take`]).
    pub beats: Option<Beats>,
    /// Partials found in the long window.
    pub partials: usize,
    /// From C6 up, a single string sounding two close pitches at once
    /// (false beats): the two, in cents from the target, lower first.
    pub two_pitches: Option<(f64, f64)>,
    /// Below C3: what the live needle reads over the take (median, cents
    /// from the target), see [`needle_cents`].
    pub needle: Option<f64>,
    /// Partials 2-5 found in the long window: number, and `f_k / k` in
    /// cents from the target (to compare two strings partial by partial).
    pub overtones: Vec<(u8, f64)>,
}

/// How a take's value was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValueSource {
    /// Partial 1's own peak.
    Peak,
    /// The stiff-string model (bass, or an unstable partial 1).
    Model,
    /// Partials 2 and up (C3-B4, as the needle reads there).
    Upper,
    /// Halfway between the two pitches a string with false beats sounds
    /// (C6 and up).
    TwoPitches,
    /// What the live needle reads over the take (below C3).
    Needle,
}

impl TakeAnalysis {
    /// The take's pitch in cents from the target, and how it was read:
    /// partial 1's peak (median over the note), except
    /// - in [`crate::audio::steady::STIFFNESS_RANGE_HZ`] (C3-B4), where the
    ///   needle reads partials 2-4 and partial 1 often sits off them (the
    ///   bridge pulls it): partials 2 and up, so the verdict agrees with
    ///   the needle and the strings' upper partials, which make a unison
    ///   beat, line up;
    /// - below C3, on a single string: what the needle reads over the take
    ///   (a wound string's partials can stray from the stiff-string curve,
    ///   which then misplaces it: A2, G2 and F#2, Dec. 2026, a string read
    ///   3-4 c off while the needle read it within 1 c and the unison
    ///   didn't beat); the model if the needle couldn't read it;
    /// - below C3, the unison take: the model (shown nowhere, see
    ///   [`crate::tuning::verification::Report::build`]);
    /// - on a single string whose partial 1 moves more than
    ///   [`UNSTABLE_SPREAD_CENTS`] over the note: the model, below C6 (from
    ///   C6 up the note lasts a few slices and the model, fitted on them,
    ///   strays: A#7, 17 Dec. 2026, +1.7 c for a string at +3 and +12 c,
    ///   whose peaks' median read +7);
    /// - from C6 up, on a single string sounding two pitches: halfway
    ///   between them (which one is the louder changes from strike to
    ///   strike).
    pub fn value(&self, midi: u8, single_string: bool) -> Option<(f64, ValueSource)> {
        if let (true, Some((lo, hi))) = (single_string && midi >= TREBLE_MIDI, self.two_pitches) {
            return Some((round2((lo + hi) / 2.0), ValueSource::TwoPitches));
        }
        let model = self.model.map(|s| s.median).or(Some(self.p1_model_cents));
        let target = 440.0 * 2f32.powf((midi as f32 - 69.0) / 12.0);
        if crate::audio::steady::STIFFNESS_RANGE_HZ.contains(&target) {
            if let Some(upper) = self.upper {
                return Some((upper.median, ValueSource::Upper));
            }
        }
        if midi < BASS_MIDI {
            if let (true, Some(n)) = (single_string, self.needle) {
                return Some((n, ValueSource::Needle));
            }
            return model.map(|v| (v, ValueSource::Model));
        }
        match self.peak {
            Some(peak)
                if single_string && peak.spread() > UNSTABLE_SPREAD_CENTS && midi < TREBLE_MIDI =>
            {
                model.map(|v| (v, ValueSource::Model))
            }
            Some(peak) => Some((peak.median, ValueSource::Peak)),
            None => model.map(|v| (v, ValueSource::Model)),
        }
    }
}

/// Strike onset in samples: the first 5 ms block whose RMS reaches 30 % of
/// the loudest block.
pub fn onset(x: &[f32], sample_rate: u32) -> usize {
    let b = ((sample_rate as f64 * 0.005) as usize).max(1);
    let rms: Vec<f64> = x
        .chunks_exact(b)
        .map(|c| (c.iter().map(|&v| (v as f64) * (v as f64)).sum::<f64>() / b as f64).sqrt())
        .collect();
    let max = rms.iter().cloned().fold(0.0, f64::max);
    rms.iter().position(|&r| r >= 0.3 * max).unwrap_or(0) * b
}

/// Peak level of a take in dBFS.
pub fn peak_dbfs(x: &[f32]) -> f32 {
    let peak = x.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    20.0 * (peak + 1e-12).log10()
}

/// Analyse a take of the note `midi` whose target is `target_hz`.
/// `noise` is a silence take (the room alone), if one was recorded. Beats
/// are searched from C2 up (`midi >= 35`), as `truth.py` does.
pub fn analyze_take(
    x: &[f32],
    sample_rate: u32,
    midi: u8,
    target_hz: f64,
    noise: Option<&[f32]>,
) -> Option<TakeAnalysis> {
    let mut a = Analyzer::new(x, sample_rate, noise);
    let mut analysis = a.run(midi, target_hz)?;
    if midi < BASS_MIDI {
        analysis.needle = needle_cents(x, sample_rate, target_hz);
    }
    Some(analysis)
}

/// How long after the strike the needle is read (seconds), and from when
/// its readings count (as [`analyze_take`]'s bass window).
const NEEDLE_SECS: f64 = 3.0;
const NEEDLE_FROM_SECS: f64 = 0.25;

/// What the live needle reads over a take, in cents from `target_hz`: the
/// take fed frame by frame (every 20 ms) through the same chain as the
/// pitch worker (guided detection, [`crate::audio::SteadyReading`], median
/// filter), keeping the frames the meter would show (confidence over 0.6)
/// from [`NEEDLE_FROM_SECS`] to [`NEEDLE_SECS`] after the strike; their
/// median.
pub fn needle_cents(x: &[f32], sample_rate: u32, target_hz: f64) -> Option<f64> {
    use crate::audio::{MedianFilter, PitchDetector, SteadyReading};
    let target = target_hz as f32;
    let det = PitchDetector::new(sample_rate);
    let win = PitchDetector::max_window_samples(sample_rate);
    let hop = (sample_rate as usize / 50).max(1);
    let sr = sample_rate as f64;
    let on = onset(x, sample_rate);
    let stop = x.len().min(on + (NEEDLE_SECS * sr) as usize);
    let from = on + (NEEDLE_FROM_SECS * sr) as usize;
    let mut steady = SteadyReading::new(sample_rate);
    let mut filter = MedianFilter::new(MedianFilter::DEFAULT_WINDOW);
    let mut read = Vec::new();
    let mut end = on + hop;
    while end <= stop {
        let w = &x[end.saturating_sub(win)..end];
        if let Ok(p) = det.detect_for_target(w, target) {
            let t = std::time::Duration::from_secs_f64((end - on) as f64 / sr);
            let f = filter.push(steady.push(t, w, p.frequency, target));
            if p.confidence > 0.6 && end >= from && f > 0.0 {
                read.push(1200.0 * (f as f64 / target_hz).log2());
            }
        }
        end += hop;
    }
    median(&read).map(round2)
}

struct Analyzer<'a> {
    x: &'a [f32],
    sr: f64,
    noise: Option<&'a [f32]>,
    planner: FftPlanner<f64>,
    /// Noise spectra already computed, by window length in samples.
    noise_cache: Vec<(usize, Vec<f64>)>,
}

/// A located partial: number, frequency, amplitude.
type Part = (usize, f64, f64);

impl<'a> Analyzer<'a> {
    fn new(x: &'a [f32], sample_rate: u32, noise: Option<&'a [f32]>) -> Self {
        Self {
            x,
            sr: sample_rate as f64,
            noise: noise.filter(|n| !n.is_empty()),
            planner: FftPlanner::new(),
            noise_cache: Vec::new(),
        }
    }

    fn df(&self) -> f64 {
        self.sr / FFT_LEN as f64
    }

    /// Hann-windowed, zero-padded magnitude spectrum of `seg`.
    fn spectrum(&mut self, seg: &[f32]) -> Vec<f64> {
        let n = seg.len();
        let mut buf = vec![Complex::new(0.0f64, 0.0); FFT_LEN];
        if n > 1 {
            let k = std::f64::consts::TAU / (n - 1) as f64;
            for (i, &v) in seg.iter().take(FFT_LEN).enumerate() {
                let w = 0.5 - 0.5 * (k * i as f64).cos();
                buf[i] = Complex::new(v as f64 * w, 0.0);
            }
        }
        let fft = self.planner.plan_fft_forward(FFT_LEN);
        fft.process(&mut buf);
        buf[..FFT_LEN / 2 + 1].iter().map(|c| c.norm()).collect()
    }

    /// The silence take's spectrum for a window of `len` samples.
    fn noise_spectrum(&mut self, len: usize) -> Option<Vec<f64>> {
        let noise = self.noise?;
        if let Some((_, s)) = self.noise_cache.iter().find(|(l, _)| *l == len) {
            return Some(s.clone());
        }
        let tiled: Vec<f32> = noise.iter().copied().cycle().take(len).collect();
        let s = self.spectrum(&tiled);
        self.noise_cache.push((len, s.clone()));
        Some(s)
    }

    /// Spectrum of `secs` seconds from `t0`, the room's hum subtracted
    /// (2x over-subtraction, floored at 1e-3 of the signal).
    fn clean_spectrum(&mut self, t0: f64, secs: f64) -> (Vec<f64>, Option<Vec<f64>>) {
        let a = ((t0 * self.sr) as usize).min(self.x.len());
        let b = (((t0 + secs) * self.sr) as usize).min(self.x.len());
        let x = self.x;
        let mut s = self.spectrum(&x[a..b]);
        let sn = self.noise_spectrum(((secs * self.sr) as usize).max(1));
        if let Some(sn) = &sn {
            for (v, n) in s.iter_mut().zip(sn) {
                *v = (*v - 2.0 * n).max(*v * 1e-3);
            }
        }
        (s, sn)
    }

    fn run(&mut self, midi: u8, target: f64) -> Option<TakeAnalysis> {
        if self.x.len() < (self.sr * 0.5) as usize {
            return None;
        }
        let t_on = onset(self.x, self.sr as u32) as f64 / self.sr;
        // Treble dies fast; bass wants long windows for resolution.
        let (t0, secs) = if midi < 48 {
            (0.25, 2.5)
        } else if midi < 84 {
            (0.15, 1.2)
        } else {
            (0.05, 0.35)
        };
        let (s, _) = self.clean_spectrum(t_on + t0, secs);
        let df = self.df();
        let nmax = ((16.0f64).min(7000.0 / target) as usize).max(1);
        let ls: Vec<f64> = s.iter().map(|v| (v + 1e-12).ln()).collect();

        let bs: Vec<f64> = if nmax < 3 {
            vec![0.0]
        } else {
            // np.geomspace(1e-5, 2e-2, 40)
            (0..40)
                .map(|i| 1e-5 * (2e-2f64 / 1e-5).powf(i as f64 / 39.0))
                .collect()
        };
        let mut best = (f64::NEG_INFINITY, target, 0.0);
        let mut c = -250.0;
        while c <= 250.0 {
            let f0 = target * 2f64.powf(c / 1200.0);
            for &b in &bs {
                let mut sum = 0.0;
                let mut count = 0;
                for n in 1..=nmax {
                    let nf = n as f64;
                    let i = (nf * f0 * (1.0 + b * nf * nf).sqrt() / df) as usize;
                    if i + 1 >= ls.len() || i < 2 {
                        continue;
                    }
                    sum += ls[i - 2..=i + 2]
                        .iter()
                        .cloned()
                        .fold(f64::NEG_INFINITY, f64::max);
                    count += 1;
                }
                if count > 0 {
                    let score = sum / count as f64;
                    if score > best.0 {
                        best = (score, f0, b);
                    }
                }
            }
            c += 2.0;
        }
        let (_, f0, b) = best;
        let (fit_f0, fit_b, parts) = refit(&s, df, f0, b, nmax, 35.0);
        let peak1 = parts.iter().find(|p| p.0 == 1).map(|p| p.1);

        let series = self.series(t_on, target, fit_f0, fit_b, nmax, midi);
        let model_pts: Vec<(f64, f64)> = series.iter().map(|r| (r.0, r.1)).collect();
        let peak_pts: Vec<(f64, f64)> = series
            .iter()
            .filter_map(|r| r.2.map(|p| (r.0, p)))
            .collect();
        let upper_pts: Vec<(f64, f64)> = series
            .iter()
            .filter_map(|r| r.3.map(|p| (r.0, p)))
            .collect();
        let beats = if midi >= 35 {
            self.beats(t_on, fit_f0, fit_b, nmax, midi < BASS_MIDI)
        } else {
            None
        };
        let two_pitches = if midi >= TREBLE_MIDI {
            self.two_pitches(t_on, peak1.unwrap_or(fit_f0 * (1.0 + fit_b).sqrt()), target)
        } else {
            None
        };
        Some(TakeAnalysis {
            onset_s: t_on,
            b: fit_b,
            p1_model_cents: cents(fit_f0 * (1.0 + fit_b).sqrt(), target),
            p1_peak_cents: peak1.map(|f| cents(f, target)),
            model: SeriesStats::of(&model_pts),
            peak: SeriesStats::of(&peak_pts),
            upper: SeriesStats::of(&upper_pts),
            beats,
            partials: parts.len(),
            two_pitches,
            needle: None,
            overtones: parts
                .iter()
                .filter(|p| (2..=5).contains(&p.0))
                .map(|p| (p.0 as u8, round2(cents(p.1 / p.0 as f64, target))))
                .collect(),
        })
    }

    /// Two pitches near partial 1 (`p1` Hz), in cents from `target`, when
    /// the string sounds both: in half a second from 0.1 s after the strike
    /// (fine enough to part peaks 3 c apart up there), a second peak at
    /// [`TWO_PITCHES_RATIO`] as strong as the first, [`TWO_PITCHES_CENTS`]
    /// from it.
    fn two_pitches(&mut self, t_on: f64, p1: f64, target: f64) -> Option<(f64, f64)> {
        let (s, _) = self.clean_spectrum(t_on + 0.1, 0.5);
        let df = self.df();
        let bin = |f: f64| ((f / df) as usize).min(s.len() - 2).max(1);
        let (lo, hi) = (
            bin(p1 * 2f64.powf(-40.0 / 1200.0)),
            bin(p1 * 2f64.powf(40.0 / 1200.0)),
        );
        let top = (lo..=hi).max_by(|&a, &b| s[a].total_cmp(&s[b]))?;
        let f_top = top as f64 * df;
        let (near_lo, near_hi) = (
            bin(f_top * 2f64.powf(-TWO_PITCHES_CENTS.end / 1200.0)),
            bin(f_top * 2f64.powf(TWO_PITCHES_CENTS.end / 1200.0)),
        );
        let second = (near_lo..=near_hi)
            .filter(|&i| s[i] > s[i - 1] && s[i] >= s[i + 1] && i != top)
            .filter(|&i| {
                TWO_PITCHES_CENTS.contains(&cents(i as f64 * df, f_top).abs())
                    && s[i] >= TWO_PITCHES_RATIO * s[top]
            })
            .max_by(|&a, &b| s[a].total_cmp(&s[b]))?;
        let (a, b) = (cents(f_top, target), cents(second as f64 * df, target));
        // Far from the target it's no tuned string's false beats (a take
        // without the note, a pitch raise): the usual reading stands.
        if a.abs().max(b.abs()) > 25.0 {
            return None;
        }
        Some((round2(a.min(b)), round2(a.max(b))))
    }

    /// Partial 1 slice by slice from the strike until the note fades:
    /// `(t, model cents, peak cents)`.
    fn series(
        &mut self,
        t_on: f64,
        target: f64,
        f0: f64,
        b: f64,
        nmax: usize,
        midi: u8,
    ) -> Vec<(f64, f64, Option<f64>, Option<f64>)> {
        // From C6 up the note sounds for about a second: shorter slices
        // see it, and only its first 20 dB count (10 dB from C7). Later on
        // what's left is the aftersound, a slower mode a few cents off,
        // then the room.
        let treble = midi >= TREBLE_MIDI;
        let secs: f64 = if midi < 48 {
            1.0
        } else if treble {
            0.25
        } else {
            0.5
        };
        let hop = secs.min(0.5);
        let floor = if midi >= FAST_DECAY_MIDI {
            0.316 // 10 dB
        } else if treble {
            0.1
        } else {
            0.01
        };
        let df = self.df();
        let dur = self.x.len() as f64 / self.sr;
        let mut out = Vec::new();
        let mut reference: Option<f64> = None;
        let mut a1: Option<f64> = None;
        // The strike's first instants (hammer, modes settling) mislead
        // the short treble slices.
        let mut t = if treble { 0.1 } else { 0.0 };
        while t_on + t + secs <= dur {
            let a = ((t_on + t) * self.sr) as usize;
            let e = (((t_on + t + secs) * self.sr) as usize).min(self.x.len());
            let seg = &self.x[a..e];
            let level =
                (seg.iter().map(|&v| (v as f64).powi(2)).sum::<f64>() / seg.len() as f64).sqrt();
            let r = *reference.get_or_insert(level);
            if level < r * floor {
                break; // 40 dB (20 dB from C6, 10 from C7) below the first slice
            }
            let (s, sn) = self.clean_spectrum(t_on + t, secs);
            let (g, gb, parts) = refit(&s, df, f0, b, nmax, 25.0);
            let upper =
                fit_upper(&parts).map(|(uf, ub)| round2(cents(uf * (1.0 + ub).sqrt(), target)));
            if !parts.is_empty() {
                let mut pk = parts.iter().find(|p| p.0 == 1).map(|p| (p.1, p.2));
                if let Some((f, amp)) = pk {
                    // The fundamental often dies first; once it has sunk
                    // into the room noise its "peak" is noise. With a
                    // silence take: keep it while it stands 15 dB over the
                    // noise around it. Without: while it is within 40 dB
                    // of its first slice.
                    match &sn {
                        Some(sn) => {
                            let i = (f / df) as usize;
                            let w =
                                3usize.max((f * (2f64.powf(25.0 / 1200.0) - 1.0) / df) as usize);
                            let lo = i.saturating_sub(w);
                            let hi = (i + w + 1).min(sn.len());
                            let around = sn[lo.min(hi)..hi].iter().cloned().fold(0.0, f64::max);
                            if amp < 10f64.powf(15.0 / 20.0) * around {
                                pk = None;
                            }
                        }
                        None => {
                            let first = *a1.get_or_insert(amp);
                            if amp < first * 0.01 {
                                pk = None;
                            }
                        }
                    }
                }
                out.push((
                    round2(t),
                    round2(cents(g * (1.0 + gb).sqrt(), target)),
                    pk.map(|(f, _)| round2(cents(f, target))),
                    upper,
                ));
            }
            t += hop;
        }
        out
    }

    /// Beat rate of each partial's envelope -> gaps between unison strings.
    /// `each`: partials 2-5 are kept one by one, not only when two beat
    /// at the same gap (below C3, where a unison's two strings can have
    /// overtones that run apart: D#2, 18 Dec. 2026, partials 3-6 beat at
    /// 4.4, 7.9, 13.0 and 15.0 c and the grouping kept none).
    fn beats(&mut self, t_on: f64, f0: f64, b: f64, nmax: usize, each: bool) -> Option<Beats> {
        let start = (((t_on + 0.3) * self.sr) as usize).min(self.x.len());
        let end = (start + (12.0 * self.sr) as usize).min(self.x.len());
        let seg = &self.x[start..end];
        let len = seg.len();
        if len < self.sr as usize {
            return None;
        }
        // Below C3: the window's first and last seconds, to tell a string
        // (it fades) from a steady sound in the room (it doesn't).
        let ends = if each && len as f64 >= 2.0 * STEADY_SECS * self.sr {
            let w = (STEADY_SECS * self.sr) as usize;
            Some((self.spectrum(&seg[..w]), self.spectrum(&seg[len - w..])))
        } else {
            None
        };
        let mut spec: Vec<Complex<f64>> =
            seg.iter().map(|&v| Complex::new(v as f64, 0.0)).collect();
        self.planner.plan_fft_forward(len).process(&mut spec);
        let inverse = self.planner.plan_fft_inverse(len);
        // np.fft.fftfreq: bins above half the length are negative.
        let freq = |k: usize| -> f64 {
            let k = if k < len.div_ceil(2) {
                k as f64
            } else {
                k as f64 - len as f64
            };
            k * self.sr / len as f64
        };
        let bw = (f0 / 3.0).min(12.0);
        let step = (self.sr as usize) / 100;
        let mut found: Vec<(usize, f64)> = Vec::new(); // (n, cents)
        let mut faint: Vec<f64> = Vec::new();
        let mut room_tones: Vec<(u8, f64)> = Vec::new();
        for n in 1..=nmax.min(8) {
            let nf = n as f64;
            let fnn = nf * f0 * (1.0 + b * nf * nf).sqrt();
            if fnn + bw > self.sr / 2.0 {
                break;
            }
            let mut y: Vec<Complex<f64>> = (0..len)
                .map(|k| {
                    let f = freq(k);
                    if f > fnn - bw && f < fnn + bw {
                        spec[k] * 2.0
                    } else {
                        Complex::new(0.0, 0.0)
                    }
                })
                .collect();
            inverse.process(&mut y);
            // 100 Hz envelope (rustfft's inverse is unnormalized).
            let env: Vec<f64> = y
                .chunks_exact(step)
                .map(|c| c.iter().map(|v| v.norm() / len as f64).sum::<f64>() / step as f64)
                .collect();
            let max = env.iter().cloned().fold(0.0, f64::max);
            if max <= 0.0 {
                continue;
            }
            // Keep while the partial stands within 30 dB of its peak.
            let floor = max * 10f64.powf(-30.0 / 20.0);
            let alive: Vec<usize> = (0..env.len()).filter(|&i| env[i] > floor).collect();
            if alive.len() < 150 {
                continue;
            }
            let env = &env[..alive[alive.len() - 1] + 1];
            let tt: Vec<f64> = (0..env.len()).map(|i| i as f64 / 100.0).collect();
            let mut le: Vec<f64> = env.iter().map(|v| (v + 1e-12).ln()).collect();
            let fit = polyfit2(&tt, &le);
            for (v, &t) in le.iter_mut().zip(&tt) {
                *v -= fit[0] * t * t + fit[1] * t + fit[2];
            }
            let span = tt[tt.len() - 1];
            let nfft = 1usize << 16;
            let m = le.len();
            let mut buf = vec![Complex::new(0.0f64, 0.0); nfft];
            let k = std::f64::consts::TAU / (m.max(2) - 1) as f64;
            for (i, &v) in le.iter().enumerate() {
                buf[i] = Complex::new(v * (0.5 - 0.5 * (k * i as f64).cos()), 0.0);
            }
            self.planner.plan_fft_forward(nfft).process(&mut buf);
            let (lo_hz, hi_hz) = (BEAT_PERIODS / span, bw.min(10.0));
            let band: Vec<usize> = (0..=nfft / 2)
                .filter(|&i| {
                    let f = i as f64 * 100.0 / nfft as f64;
                    f >= lo_hz && f <= hi_hz
                })
                .collect();
            let Some(&first) = band.first() else {
                continue;
            };
            let i = *band
                .iter()
                .max_by(|&&a, &&b| buf[a].norm().total_cmp(&buf[b].norm()))
                .unwrap();
            // A peak on the band's low edge is decay left over by the
            // detrend (two-stage decay), not a beat.
            if i <= first + 2 {
                continue;
            }
            let beat = i as f64 * 100.0 / nfft as f64;
            let (mut sc, mut ss) = (0.0, 0.0);
            for (v, &t) in le.iter().zip(&tt) {
                let ph = std::f64::consts::TAU * beat * t;
                sc += v * ph.cos();
                ss += v * ph.sin();
            }
            let depth = 2.0 * (sc / m as f64).hypot(ss / m as f64);
            if let (Some((early, late)), true) = (&ends, (2..=5).contains(&n)) {
                if let Some(hz) = room_tone(early, late, self.df(), fnn, beat) {
                    room_tones.push((n as u8, round2(hz)));
                    continue;
                }
            }
            if depth < BEAT_DEPTH {
                // ~15 % swing: below that, no clear beat
                if each && depth >= FAINT_DEPTH && (2..=5).contains(&n) {
                    faint.push(round2(1731.2 * beat / fnn));
                }
                continue;
            }
            found.push((n, 1731.2 * beat / fnn));
        }
        let gaps = group_gaps(found.iter().map(|f| f.1));
        let upper = found.iter().filter(|f| (2..=5).contains(&f.0)).map(|f| f.1);
        let upper_gaps = if each {
            let mut g: Vec<f64> = upper.map(round2).collect();
            g.sort_by(|a, b| b.total_cmp(a));
            g
        } else {
            group_gaps(upper)
        };
        let limit = 1731.2 * BEAT_PERIODS / (len as f64 / self.sr) / (nmax.min(8) as f64 * f0);
        Some(Beats {
            gaps_cents: gaps,
            upper_gaps_cents: upper_gaps,
            limit_cents: round2(limit),
            faint_upper_cents: {
                faint.sort_by(|a, b| b.total_cmp(a));
                faint
            },
            room_tones,
        })
    }
}

/// A steady sound in the room where a beat of `beat` Hz on a partial
/// near `fnn` Hz puts the other tone, judged on the unison take's first
/// (`early`) and last (`late`) [`STEADY_SECS`] (spectra, bins `df` Hz
/// apart): a string's partial there fades (20-37 dB over the take, D#2,
/// D2, E2, A2), a room's sound doesn't (under [`STEADY_FADE_DB`]) and stands
/// [`STEADY_OVER_DB`] over the late spectrum's median within 30 Hz. The
/// take before the strike can't tell them apart: it often still holds the
/// note played just before. D2, 18 Dec. 2026: a fridge at 296.9 Hz
/// (-89 dB, then -88) made partial 4 (292 Hz) beat 4.8 times a second,
/// read as a 28 c gap between strings whose partials 4 agreed to 0.2 c.
fn room_tone(early: &[f64], late: &[f64], df: f64, fnn: f64, beat: f64) -> Option<f64> {
    if beat < STEADY_MIN_BEAT_HZ {
        return None;
    }
    let bin = |f: f64| ((f.max(0.0) / df).round() as usize).min(late.len() - 1);
    let db = |v: f64| 20.0 * (v + 1e-15).log10();
    // The partial itself, where it peaks.
    let (a, b) = (bin(fnn * 0.99), bin(fnn * 1.01));
    let fp = (a + early[a..=b]
        .iter()
        .enumerate()
        .max_by(|x, y| x.1.total_cmp(y.1))?
        .0) as f64
        * df;
    let mut around: Vec<f64> = late[bin(fp - 30.0)..=bin(fp + 30.0)].to_vec();
    around.sort_by(f64::total_cmp);
    let floor = db(*around.get(around.len() / 2)?);
    [fp - beat, fp + beat].into_iter().find(|&f| {
        let (a, b) = (bin(f - STEADY_REACH_HZ), bin(f + STEADY_REACH_HZ));
        let peak = |s: &[f64]| s[a..=b].iter().cloned().fold(0.0, f64::max);
        let (e, l) = (db(peak(early)), db(peak(late)));
        e - l < STEADY_FADE_DB && l > floor + STEADY_OVER_DB
    })
}

/// The unison take's stretches compared for a steady sound (seconds).
const STEADY_SECS: f64 = 3.0;
/// A sound fading less than this over the take is steady (dB).
const STEADY_FADE_DB: f64 = 6.0;
/// And must stand this far over the room's floor at the end (dB).
const STEADY_OVER_DB: f64 = 10.0;
/// Where the other tone is looked for around `partial ± beat` (Hz).
const STEADY_REACH_HZ: f64 = 0.4;
/// Slower beats put the other tone within the partial's own peak (Hz).
const STEADY_MIN_BEAT_HZ: f64 = 1.0;

/// Group nearby beat gaps (sorted, within 20 % + 0.2 c of the group's
/// first one); a group needs two partials. Widest first.
fn group_gaps(cents: impl Iterator<Item = f64>) -> Vec<f64> {
    let mut sorted: Vec<f64> = cents.collect();
    sorted.sort_by(f64::total_cmp);
    let mut gaps = Vec::new();
    let mut group: Vec<f64> = Vec::new();
    for item in sorted.into_iter().map(Some).chain(std::iter::once(None)) {
        match item {
            Some(c) if !group.is_empty() && c <= group[0] * 1.2 + 0.2 => group.push(c),
            _ => {
                if group.len() >= 2 {
                    gaps.push(round2(median(&group).unwrap()));
                }
                group = item.into_iter().collect();
            }
        }
    }
    gaps.sort_by(|a, b| b.total_cmp(a));
    gaps
}

/// Peak near `f` (±`tol_c`), refined on the log spectrum. `None` when the
/// band's maximum sits on its edge (no real peak inside).
fn peak_near(s: &[f64], df: f64, f: f64, tol_c: f64) -> Option<(f64, f64)> {
    let lo = (f * 2f64.powf(-tol_c / 1200.0) / df) as usize;
    let hi = (f * 2f64.powf(tol_c / 1200.0) / df) as usize + 1;
    if hi + 1 >= s.len() || lo < 1 {
        return None;
    }
    let mut i = lo;
    for j in lo..hi {
        if s[j] > s[i] {
            i = j;
        }
    }
    if i <= lo || i >= hi - 1 {
        return None;
    }
    let (y0, y1, y2) = (
        (s[i - 1] + 1e-20).ln(),
        (s[i] + 1e-20).ln(),
        (s[i + 1] + 1e-20).ln(),
    );
    let d = 0.5 * (y0 - y2) / (y0 - 2.0 * y1 + y2);
    Some(((i as f64 + d) * df, s[i]))
}

/// Peaks at the predicted partials, then weighted least squares on
/// `(f_n / n)^2 = f0^2 + f0^2 B n^2`. With one or two partials (top
/// octave), partial 1 as heard, `B` kept.
fn refit(s: &[f64], df: f64, f0: f64, b: f64, nmax: usize, tol_c: f64) -> (f64, f64, Vec<Part>) {
    let mut parts: Vec<Part> = Vec::new();
    for n in 1..=nmax {
        let nf = n as f64;
        if let Some((f, a)) = peak_near(s, df, nf * f0 * (1.0 + b * nf * nf).sqrt(), tol_c) {
            parts.push((n, f, a));
        }
    }
    let amp_max = parts.iter().map(|p| p.2).fold(f64::NEG_INFINITY, f64::max);
    let amp_max = if parts.is_empty() { 1.0 } else { amp_max };
    parts.retain(|p| p.2 > amp_max * 0.01);
    let (mut f0, mut b) = (f0, b);
    if parts.len() >= 3 {
        if let Some((f, bb)) = least_squares(&parts) {
            f0 = f;
            b = bb;
        }
    } else if let Some(&(n, f, _)) = parts.iter().max_by(|a, b| a.2.total_cmp(&b.2)) {
        let nf = n as f64;
        f0 = f / nf / (1.0 + b * nf * nf).sqrt();
    }
    (f0, b, parts)
}

/// Weighted least squares of `(f_n / n)^2 = f0^2 + f0^2 B n^2` (rows
/// weighted by amplitude): `(f0, B)`, when it makes sense (`f0^2 > 0`,
/// `B >= 0`).
fn least_squares(parts: &[Part]) -> Option<(f64, f64)> {
    let (mut s00, mut s01, mut s11, mut r0, mut r1) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for &(n, f, w) in parts {
        let n2 = (n * n) as f64;
        let y = (f / n as f64).powi(2);
        let w2 = w * w;
        s00 += w2;
        s01 += w2 * n2;
        s11 += w2 * n2 * n2;
        r0 += w2 * y;
        r1 += w2 * n2 * y;
    }
    let det = s00 * s11 - s01 * s01;
    if det.abs() > 0.0 {
        let c0 = (r0 * s11 - r1 * s01) / det;
        let c1 = (s00 * r1 - s01 * r0) / det;
        if c0 > 0.0 && c1 >= 0.0 {
            return Some((c0.sqrt(), c1 / c0));
        }
    }
    None
}

/// The stiff-string fit of partials 2 and up only (at least three):
/// where they place partial 1, whatever partial 1 itself does.
fn fit_upper(parts: &[Part]) -> Option<(f64, f64)> {
    let upper: Vec<Part> = parts.iter().copied().filter(|p| p.0 >= 2).collect();
    if upper.len() < 3 {
        return None;
    }
    least_squares(&upper)
}

/// Least-squares quadratic `[a, b, c]` of `y = a t^2 + b t + c`.
fn polyfit2(t: &[f64], y: &[f64]) -> [f64; 3] {
    let mut m = [[0.0f64; 4]; 3];
    for (&ti, &yi) in t.iter().zip(y) {
        let p = [ti * ti, ti, 1.0];
        for r in 0..3 {
            for c in 0..3 {
                m[r][c] += p[r] * p[c];
            }
            m[r][3] += p[r] * yi;
        }
    }
    // Gaussian elimination with partial pivoting.
    for col in 0..3 {
        let piv = (col..3)
            .max_by(|&a, &b| m[a][col].abs().total_cmp(&m[b][col].abs()))
            .unwrap();
        m.swap(col, piv);
        if m[col][col].abs() < 1e-300 {
            return [0.0, 0.0, 0.0];
        }
        for r in 0..3 {
            if r != col {
                let k = m[r][col] / m[col][col];
                for c in col..4 {
                    m[r][c] -= k * m[col][c];
                }
            }
        }
    }
    [m[0][3] / m[0][0], m[1][3] / m[1][1], m[2][3] / m[2][2]]
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// Median (mean of the two middle values for an even count), as NumPy.
fn median(v: &[f64]) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    let n = s.len();
    Some(if n % 2 == 1 {
        s[n / 2]
    } else {
        (s[n / 2 - 1] + s[n / 2]) / 2.0
    })
}

/// Percentile with linear interpolation, as NumPy's default.
fn percentile(v: &[f64], p: f64) -> f64 {
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.total_cmp(b));
    let pos = (s.len() - 1) as f64 * p / 100.0;
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    s[lo] + (s[hi] - s[lo]) * (pos - lo as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 48_000;

    /// A decaying stiff string: partials 1-8 at `f0 sqrt(1 + B n^2)`,
    /// struck at 0.5 s.
    fn string(f0: f64, b: f64, secs: f64, second: Option<f64>) -> Vec<f32> {
        let n = (secs * SR as f64) as usize;
        let strike = SR as usize / 2;
        (0..n)
            .map(|i| {
                if i < strike {
                    return 0.0;
                }
                let t = (i - strike) as f64 / SR as f64;
                let mut v = 0.0;
                for k in 1..=8 {
                    let kf = k as f64;
                    let fk = kf * f0 * (1.0 + b * kf * kf).sqrt();
                    v += (std::f64::consts::TAU * fk * t).sin() / kf;
                    if let Some(f1) = second {
                        let fk2 = kf * f1 * (1.0 + b * kf * kf).sqrt();
                        v += (std::f64::consts::TAU * fk2 * t).sin() / kf;
                    }
                }
                (0.2 * v * (-t / 3.0).exp()) as f32
            })
            .collect()
    }

    #[test]
    fn finds_the_strike() {
        let x = string(440.0, 4e-4, 2.0, None);
        let on = onset(&x, SR) as f64 / SR as f64;
        assert!((on - 0.5).abs() < 0.01, "{on}");
    }

    #[test]
    fn reads_a_stiff_string_against_its_target() {
        // Partial 1 sounds at f0 sqrt(1 + B); the target sits 3 c below.
        let (f0, b) = (440.0, 4e-4);
        let p1 = f0 * (1.0f64 + b).sqrt();
        let target = p1 * 2f64.powf(-3.0 / 1200.0);
        let x = string(f0, b, 4.0, None);
        let a = analyze_take(&x, SR, 69, target, None).unwrap();
        // A4 is in the needle's stiffness range: partials 2 and up, which
        // on this ideal string agree with partial 1.
        let (v, source) = a.value(69, true).unwrap();
        assert_eq!(source, ValueSource::Upper);
        assert!((v - 3.0).abs() < 0.1, "{v}");
        let peak = a.peak.unwrap().median;
        assert!((peak - 3.0).abs() < 0.1, "{peak}");
        assert!((a.p1_model_cents - 3.0).abs() < 0.1, "{}", a.p1_model_cents);
        assert!((a.b - b).abs() / b < 0.05, "{}", a.b);
        // A clean single string beats with nothing.
        assert!(a.beats.unwrap().gaps_cents.is_empty());
    }

    #[test]
    fn a_mistuned_unison_beats_at_its_gap() {
        // Two strings 2 c apart: every partial beats at n * delta f.
        let f0 = 300.0;
        let f1 = f0 * 2f64.powf(2.0 / 1200.0);
        let x = string(f0, 3e-4, 10.0, Some(f1));
        let a = analyze_take(&x, SR, 62, f0, None).unwrap();
        let gap = a.beats.unwrap().widest().unwrap();
        assert!((gap - 2.0).abs() < 0.3, "{gap}");
    }

    #[test]
    fn above_b4_partial_1_is_read() {
        let (f0, b) = (700.0, 8e-4);
        let target = f0 * (1.0f64 + b).sqrt();
        let x = string(f0, b, 4.0, None);
        let a = analyze_take(&x, SR, 77, target, None).unwrap();
        let (v, source) = a.value(77, true).unwrap();
        assert_eq!(source, ValueSource::Peak);
        assert!(v.abs() < 0.1, "{v}");
    }

    #[test]
    fn the_treble_is_read_before_its_aftersound() {
        // A#6 at +0.5 c, fading within a second, then a weak slow mode at
        // -5 c that outlasts it.
        let target = 1876.7;
        let (f1, f2) = (
            target * 2f64.powf(0.5 / 1200.0),
            target * 2f64.powf(-5.0 / 1200.0),
        );
        let x: Vec<f32> = (0..(3.0 * SR as f64) as usize)
            .map(|i| {
                let t = i as f64 / SR as f64 - 0.5;
                if t < 0.0 {
                    return 0.0;
                }
                let w = std::f64::consts::TAU * t;
                (0.3 * (w * f1).sin() * (-t / 0.15).exp()
                    + 0.003 * (w * f2).sin() * (-t / 2.0).exp()) as f32
            })
            .collect();
        let a = analyze_take(&x, SR, 94, target, None).unwrap();
        let (v, source) = a.value(94, true).unwrap();
        assert_eq!(source, ValueSource::Peak);
        assert!((v - 0.5).abs() < 0.3, "{v}");
    }

    #[test]
    fn the_top_octave_is_read_at_the_strike() {
        // B7 at -1.3 c, losing 20 dB in its first quarter second, over the
        // aftersound the note's strings share, at -3.5 c (B7, 17 Dec. 2026).
        let target = 4037.49;
        let (f1, f2) = (
            target * 2f64.powf(-1.3 / 1200.0),
            target * 2f64.powf(-3.5 / 1200.0),
        );
        let x: Vec<f32> = (0..(3.0 * SR as f64) as usize)
            .map(|i| {
                let t = i as f64 / SR as f64 - 0.5;
                if t < 0.0 {
                    return 0.0;
                }
                let w = std::f64::consts::TAU * t;
                (0.3 * (w * f1).sin() * (-t / 0.12).exp()
                    + 0.01 * (w * f2).sin() * (-t / 1.5).exp()) as f32
            })
            .collect();
        let a = analyze_take(&x, SR, 107, target, None).unwrap();
        let (v, source) = a.value(107, true).unwrap();
        assert_eq!(source, ValueSource::Peak);
        assert!((v + 1.3).abs() < 0.4, "{v}");
    }

    #[test]
    fn a_string_sounding_two_pitches_reads_halfway() {
        // E7 with false beats: -6 c and +2 c, the second 0.7 as strong.
        let target = 2666.75;
        let f = |c: f64| target * 2f64.powf(c / 1200.0);
        let (f1, f2) = (f(-6.0), f(2.0));
        let take = |second: f64| -> Vec<f32> {
            (0..(3.0 * SR as f64) as usize)
                .map(|i| {
                    let t = i as f64 / SR as f64 - 0.5;
                    if t < 0.0 {
                        return 0.0;
                    }
                    let w = std::f64::consts::TAU * t;
                    (0.3 * ((w * f1).sin() + second * (w * f2).sin()) * (-t / 0.3).exp()) as f32
                })
                .collect()
        };
        let a = analyze_take(&take(0.7), SR, 100, target, None).unwrap();
        let (v, source) = a.value(100, true).unwrap();
        assert_eq!(source, ValueSource::TwoPitches);
        assert!((v + 2.0).abs() < 0.5, "{v}");
        // A faint second pitch is not two pitches; nor is the unison.
        let a = analyze_take(&take(0.1), SR, 100, target, None).unwrap();
        assert_ne!(a.value(100, true).unwrap().1, ValueSource::TwoPitches);
        let a = analyze_take(&take(0.7), SR, 100, target, None).unwrap();
        assert_ne!(a.value(100, false).unwrap().1, ValueSource::TwoPitches);
    }

    #[test]
    fn a_wavering_treble_string_keeps_its_peaks_median() {
        // A#7, 17 Dec. 2026: peaks +2.7 to +11.2 c (median +7.0), the model
        // strayed to +1.7.
        let stats = |median, p10, p90| SeriesStats {
            n: 3,
            median,
            p10,
            p90,
            early: Some(median),
            late: None,
        };
        let a = TakeAnalysis {
            onset_s: 0.5,
            b: 0.0,
            p1_model_cents: 12.5,
            p1_peak_cents: Some(12.5),
            model: Some(stats(1.7, -1.7, 34.9)),
            peak: Some(stats(7.0, 2.7, 11.2)),
            upper: None,
            beats: None,
            partials: 1,
            two_pitches: None,
            needle: None,
            overtones: vec![],
        };
        assert_eq!(a.value(106, true), Some((7.0, ValueSource::Peak)));
        assert_eq!(a.value(80, true), Some((1.7, ValueSource::Model)));
    }

    #[test]
    fn the_bass_reads_a_string_as_the_needle_does() {
        let x = string(110.0, 2e-4, 4.0, None);
        let a = analyze_take(&x, SR, 45, 110.0, None).unwrap();
        let needle = a.needle.expect("the needle reads the take");
        assert_eq!(a.value(45, true), Some((needle, ValueSource::Needle)));
        // The unison keeps the model (only its beats are shown).
        assert_eq!(a.value(45, false).unwrap().1, ValueSource::Model);
        // Above C3 the needle isn't run.
        let x = string(220.0, 2e-4, 3.0, None);
        assert_eq!(analyze_take(&x, SR, 57, 220.0, None).unwrap().needle, None);
    }

    #[test]
    fn a_bass_unison_whose_overtones_run_apart_still_beats() {
        // D#2, 18 Dec. 2026: two strings of different stiffness, together
        // on partial 1, beat at a different gap on each partial; the
        // grouping (two partials at the same gap) kept none.
        let f0 = 78.0;
        let n = 12 * SR as usize;
        let strike = SR as usize / 2;
        let x: Vec<f32> = (0..n)
            .map(|i| {
                if i < strike {
                    return 0.0;
                }
                let t = (i - strike) as f64 / SR as f64;
                let mut v = 0.0;
                for b in [1e-4, 6e-4] {
                    for k in 1..=8 {
                        let kf = k as f64;
                        let fk = kf * f0 * (1.0 + b * kf * kf).sqrt() / (1.0 + b).sqrt();
                        v += (std::f64::consts::TAU * fk * t).sin() / kf;
                    }
                }
                (0.1 * v * (-t / 4.0).exp()) as f32
            })
            .collect();
        let a = analyze_take(&x, SR, 39, f0, None).unwrap();
        let beats = a.beats.unwrap();
        // Partial k: 1731 * 5e-4 * (k^2 - 1) / 2 c, 10.4 c on partial 5.
        let widest = beats.widest_upper().expect("the unison beats");
        assert!(widest > 6.0, "{beats:?}");
        assert!(beats.upper_gaps_cents.len() >= 2, "{beats:?}");
    }

    #[test]
    fn a_faint_bass_beat_is_kept_apart() {
        // D2, 18 Dec. 2026: one string's partial 5 6.5 c over the other's,
        // the beat swinging 56 % on one strike, 9 % on the next.
        let unison = |p5_second: f64| -> Vec<f32> {
            let f0 = 73.4;
            let n = 14 * SR as usize;
            let strike = SR as usize / 2;
            (0..n)
                .map(|i| {
                    if i < strike {
                        return 0.0;
                    }
                    let t = (i - strike) as f64 / SR as f64;
                    let mut v = 0.0;
                    for k in 1..=8 {
                        let kf = k as f64;
                        let fk = kf * f0;
                        // String 1, then string 2: partial 5 off and
                        // weaker by `p5_second`.
                        v += (std::f64::consts::TAU * fk * t).sin() / kf;
                        let (f2, a2) = if k == 5 {
                            (fk * 2f64.powf(6.5 / 1200.0), p5_second)
                        } else {
                            (fk, 1.0)
                        };
                        v += a2 * (std::f64::consts::TAU * f2 * t).sin() / kf;
                    }
                    (0.1 * v * (-t / 5.0).exp()) as f32
                })
                .collect()
        };
        let clear = analyze_take(&unison(1.0), SR, 38, 73.4, None)
            .unwrap()
            .beats
            .unwrap();
        assert!(
            clear.widest_upper().is_some_and(|g| (g - 6.5).abs() < 1.0),
            "{clear:?}"
        );
        let faint = analyze_take(&unison(0.12), SR, 38, 73.4, None)
            .unwrap()
            .beats
            .unwrap();
        assert_eq!(faint.widest_upper(), None, "{faint:?}");
        assert!(
            faint
                .faint_upper_cents
                .first()
                .is_some_and(|g| (g - 6.5).abs() < 1.0),
            "{faint:?}"
        );
    }

    #[test]
    fn a_steady_sound_in_the_room_is_no_beat() {
        // D2, 18 Dec. 2026, 21h21: a fridge at 296.9 Hz next to partial 4
        // (292 Hz) beat 4.8 times a second; partial 5 really beat, 7 c.
        let f0 = 73.0;
        let n = 15 * SR as usize;
        let strike = SR as usize / 2;
        let x: Vec<f32> = (0..n)
            .map(|i| {
                let t = i as f64 / SR as f64;
                let hum = 0.0005 * (std::f64::consts::TAU * 296.9 * t).sin();
                if i < strike {
                    return hum as f32;
                }
                let t = (i - strike) as f64 / SR as f64;
                let mut v = 0.0;
                for k in 1..=8 {
                    let kf = k as f64;
                    let fk = kf * f0;
                    let f2 = if k == 5 {
                        fk * 2f64.powf(7.0 / 1200.0)
                    } else {
                        fk
                    };
                    v += ((std::f64::consts::TAU * fk * t).sin()
                        + (std::f64::consts::TAU * f2 * t).sin())
                        / kf;
                }
                (0.05 * v * (-t / 1.5).exp() + hum) as f32
            })
            .collect();
        let beats = analyze_take(&x, SR, 38, f0, None).unwrap().beats.unwrap();
        assert!(
            beats
                .room_tones
                .iter()
                .any(|&(k, hz)| k == 4 && (hz - 296.9).abs() < 0.5),
            "{beats:?}"
        );
        assert!(
            beats.widest_upper().is_some_and(|g| (g - 7.0).abs() < 1.0),
            "{beats:?}"
        );
    }

    #[test]
    fn a_bass_string_with_irregular_partials_reads_as_the_needle() {
        // A2/G2/F#2, Dec. 2026: partials 3 and 5 sat several cents over the
        // stiff-string curve; the model followed them, the needle did not.
        let f0 = 110.0;
        let b = 2e-4;
        let n = 4 * SR as usize;
        let strike = SR as usize / 2;
        let x: Vec<f32> = (0..n)
            .map(|i| {
                if i < strike {
                    return 0.0;
                }
                let t = (i - strike) as f64 / SR as f64;
                let mut v = 0.0;
                for k in 1..=8 {
                    let kf = k as f64;
                    let off = if k == 3 || k == 5 { 12.0 } else { 0.0 };
                    let fk = kf * f0 * (1.0 + b * kf * kf).sqrt() * 2f64.powf(off / 1200.0);
                    v += (std::f64::consts::TAU * fk * t).sin() / kf;
                }
                (0.2 * v * (-t / 3.0).exp()) as f32
            })
            .collect();
        let a = analyze_take(&x, SR, 45, f0, None).unwrap();
        let (cents, source) = a.value(45, true).unwrap();
        assert_eq!(source, ValueSource::Needle);
        let model = a.model.map(|s| s.median).unwrap_or(a.p1_model_cents);
        assert!(
            (cents - model).abs() > 1.0,
            "needle {cents} vs model {model}"
        );
    }

    #[test]
    fn numpy_median_and_percentile() {
        assert_eq!(median(&[3.0, 1.0, 2.0, 4.0]), Some(2.5));
        assert_eq!(percentile(&[1.0, 2.0, 3.0, 4.0, 5.0], 10.0), 1.4);
        let q = polyfit2(&[0.0, 1.0, 2.0, 3.0], &[1.0, 3.0, 9.0, 19.0]);
        assert!((q[0] - 2.0).abs() < 1e-9 && q[1].abs() < 1e-9 && (q[2] - 1.0).abs() < 1e-9);
    }
}
