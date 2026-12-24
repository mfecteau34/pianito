//! What makes a chord sound rough, and the smallest retouch that helps.
//!
//! Each note of the chord is recorded alone, then the chord. From each note
//! alone come its partials ([`measure_partials`]). Wherever a partial of one
//! note falls near a partial of another (C2's 5th and E2's 4th in a major
//! third), the two beat at their difference. The reference is the beat each
//! pair would have on a theoretical piano in equal temperament with the
//! notes on their targets and harmonic partials: the beat an
//! equal-tempered third or fifth is meant to have. A pair beating faster or
//! slower than that tells which way its notes are off.
//!
//! Only each interval's first coincidence counts (5:4 in a major third,
//! 6:5 in a minor third, 3:2 in a fifth), as for a tuner listening: higher
//! up, inharmonicity stretches the lower note's partials more than the
//! upper note's, a gap no tuning can close. The other pairs are shown.
//!
//! What is heard is the chord: where the chord take resolves a pair's two
//! peaks, their distance is the pair's beat; the notes alone give it
//! otherwise.
//!
//! The correction moves one note at a time, the others staying where they
//! are, by the amount that brings the first coincidences closest to equal
//! temperament (least squares in cents; a pair known from the notes alone
//! counts less than one measured in the chord).
//! Octaves and unisons are shown but left out of the fit: which of their
//! partials should be beatless is the stretch curve's choice, not equal
//! temperament's.

use rustfft::{num_complex::Complex, FftPlanner};

use crate::audio::verify::onset;
use crate::tuning::entropy::{measure_partials, NoteSpectrum};

/// Highest partial of the upper note considered in a pair.
const MAX_K: u32 = 16;
/// Highest frequency of a pair considered.
const MAX_HZ: f64 = 4000.0;
/// How far a pair may be from coinciding (cents): an equal-tempered third
/// is 14-16 c from just.
const NEAR_CENTS: f64 = 18.0;
/// Pairs whose weaker partial is under this (relative to each note's
/// strongest) are left out.
const MIN_WEIGHT: f64 = 0.01;
/// Window of the chord take analysed (s after the strike, length).
const CHORD_START: f64 = 0.5;
const CHORD_SECS: f64 = 8.0;
/// Weight in the fit of a pair known from the notes alone (one measured in
/// the chord counts 1): the notes alone can be a few cents off, a string
/// of a unison taking over from another between takes.
const ALONE_WEIGHT: f64 = 0.25;

/// One note recorded alone.
#[derive(Debug, Clone, Copy)]
pub struct NoteTake<'a> {
    pub midi: u8,
    /// The note's target (Hz).
    pub target_hz: f64,
    pub samples: &'a [f32],
    pub sample_rate: u32,
}

/// Beats measured in the chord take around one pair.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Beat {
    /// Main rate of the envelope (beats/s, unisons included).
    pub envelope: f64,
    /// How deep the envelope swings (0-1).
    pub depth: f64,
    /// Distance of the two peaks (Hz), when far enough apart to resolve.
    pub peaks: Option<f64>,
}

/// Two partials, of two notes, that nearly coincide.
#[derive(Debug, Clone, PartialEq)]
pub struct Pair {
    /// Indexes of the lower and the upper note in [`ChordAnalysis::notes`].
    pub lo: usize,
    pub hi: usize,
    pub k_lo: u32,
    pub k_hi: u32,
    pub hz_lo: f64,
    pub hz_hi: f64,
    /// Strength of the weaker partial, relative to its note's strongest.
    pub weight: f64,
    /// The pair's difference (Hz, upper minus lower) on the theoretical
    /// equal-tempered piano.
    pub reference: f64,
    /// Semitones between the notes.
    pub semitones: u8,
    /// The interval's first coincidence (the pair a tuner listens to).
    pub primary: bool,
    pub measured: Option<Beat>,
    /// The pair's difference (Hz, upper minus lower) in the chord take,
    /// when its two peaks are resolved there.
    pub measured_difference: Option<f64>,
}

impl Pair {
    /// Upper partial minus lower (Hz), from the notes alone.
    pub fn predicted(&self) -> f64 {
        self.hz_hi - self.hz_lo
    }

    /// Upper partial minus lower (Hz): its sign says which is higher, its
    /// size the beat rate. Measured in the chord when resolved there.
    pub fn difference(&self) -> f64 {
        self.measured_difference.unwrap_or_else(|| self.predicted())
    }

    /// In the fit: a first coincidence, not an octave.
    pub fn is_fitted(&self) -> bool {
        self.primary && !self.is_octave()
    }

    /// Its weight in the fit.
    pub fn trust(&self) -> f64 {
        if self.measured_difference.is_some() {
            1.0
        } else {
            ALONE_WEIGHT
        }
    }

    /// How far the difference is from the reference (Hz).
    pub fn excess(&self) -> f64 {
        self.difference() - self.reference
    }

    /// The same, in cents of the pair's frequency: how far the interval is
    /// from equal temperament at these partials.
    pub fn excess_cents(&self) -> f64 {
        1200.0 * ((self.hz_lo + self.difference()) / (self.hz_lo + self.reference)).log2()
    }

    /// Octaves and unisons: not in the fit.
    pub fn is_octave(&self) -> bool {
        self.semitones.is_multiple_of(12)
    }
}

/// Moving one note.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Correction {
    pub midi: u8,
    /// Cents to move it by.
    pub cents: f64,
    /// RMS distance of the first coincidences to equal temperament
    /// (cents), before and after.
    pub before: f64,
    pub after: f64,
}

/// The chord's analysis.
#[derive(Debug, Clone)]
pub struct ChordAnalysis {
    pub notes: Vec<NoteSpectrum>,
    pub targets: Vec<f64>,
    /// Pairs, lowest frequency first.
    pub pairs: Vec<Pair>,
}

/// Analyse a chord from its notes recorded alone (lowest first) and, if
/// there is one, the chord take.
pub fn analyse(notes: &[NoteTake], chord: Option<(&[f32], u32)>) -> anyhow::Result<ChordAnalysis> {
    anyhow::ensure!(notes.len() >= 2, "a chord needs two notes");
    let mut spectra = Vec::new();
    for n in notes {
        let mut s = measure_partials(n.samples, n.sample_rate, n.midi, n.target_hz)
            .ok_or_else(|| anyhow::anyhow!("MIDI {}: no partials found", n.midi))?;
        // Each partial again over the chord's window: the strings of a
        // note don't decay alike, so a partial drifts over time, and the
        // notes alone must be read where the chord is.
        let long = Spectrum::of(n.samples, n.sample_rate);
        for p in s.partials.iter_mut() {
            if let Some(hz) = long.peak(p.hz, (p.hz * 0.002).max(0.4)) {
                p.hz = hz;
            }
        }
        spectra.push(s);
    }
    let targets: Vec<f64> = notes.iter().map(|n| n.target_hz).collect();
    let mut pairs = find_pairs(&spectra, &targets, notes);
    if let Some((x, sr)) = chord {
        let spectrum = Spectrum::of(x, sr);
        for p in pairs.iter_mut() {
            let width = (p.difference().abs() + 2.0).max(6.0);
            let centre = (p.hz_lo + p.hz_hi) / 2.0;
            let d = p.predicted();
            let mut resolved = None;
            if d.abs() > 0.25 {
                let w = 0.3 + d.abs() * 0.25;
                if let (Some(a), Some(c)) = (spectrum.peak(p.hz_lo, w), spectrum.peak(p.hz_hi, w)) {
                    // Two distinct peaks, in the order the notes alone give.
                    if (c - a).abs() > 0.2 && (c - a).signum() == d.signum() {
                        resolved = Some(c - a);
                    }
                }
            }
            p.measured_difference = resolved;
            p.measured = beat(x, sr, centre, width).map(|mut b| {
                b.peaks = resolved.map(f64::abs);
                b
            });
        }
    }
    Ok(ChordAnalysis {
        notes: spectra,
        targets,
        pairs,
    })
}

/// The fitted pairs of several chords, each as (lower MIDI, upper MIDI,
/// gap in cents, trust).
fn fitted(analyses: &[ChordAnalysis]) -> Vec<(u8, u8, f64, f64)> {
    analyses
        .iter()
        .flat_map(|a| {
            a.pairs.iter().filter(|p| p.is_fitted()).map(move |p| {
                (
                    a.notes[p.lo].midi,
                    a.notes[p.hi].midi,
                    p.excess_cents(),
                    p.trust(),
                )
            })
        })
        .collect()
}

/// RMS gap to equal temperament (cents) of the fitted pairs of
/// `analyses`, with note `midi` moved by `cents`.
fn joint_distance(pairs: &[(u8, u8, f64, f64)], midi: u8, cents: f64) -> f64 {
    let (mut num, mut den) = (0.0, 0.0);
    for &(lo, hi, e, w) in pairs {
        let moved = e + if hi == midi { cents } else { 0.0 } - if lo == midi { cents } else { 0.0 };
        num += w * moved * moved;
        den += w;
    }
    if den > 0.0 {
        (num / den).sqrt()
    } else {
        0.0
    }
}

/// For each note of one or several chords (a note being the same MIDI
/// number across chords), the move that brings their intervals closest to
/// equal temperament with the other notes left where they are; best
/// first. Recording a second chord sharing a note with the first is how
/// two equally good corrections get told apart ([`deciding_chord`]).
pub fn corrections(analyses: &[ChordAnalysis]) -> Vec<Correction> {
    let midis: Vec<u8> = analyses
        .iter()
        .flat_map(|a| a.notes.iter().map(|n| n.midi))
        .collect();
    corrections_of(&fitted(analyses), midis)
}

/// [`corrections`] from fitted pairs (lower MIDI, upper MIDI, gap to equal
/// temperament in cents, trust), for the notes `midis`.
pub fn corrections_of(pairs: &[(u8, u8, f64, f64)], mut midis: Vec<u8>) -> Vec<Correction> {
    let pairs = pairs.to_vec();
    midis.sort_unstable();
    midis.dedup();
    let before = joint_distance(&pairs, 0, 0.0);
    let mut out: Vec<Correction> = midis
        .into_iter()
        .filter_map(|m| {
            // Moving the upper note by c adds c to a pair's gap, moving the
            // lower one takes it away.
            let (mut num, mut den) = (0.0, 0.0);
            for &(lo, hi, e, w) in &pairs {
                let a = if hi == m {
                    1.0
                } else if lo == m {
                    -1.0
                } else {
                    continue;
                };
                num += w * a * e;
                den += w;
            }
            (den > 0.0).then(|| {
                let cents = -num / den;
                Correction {
                    midi: m,
                    cents,
                    before,
                    after: joint_distance(&pairs, m, cents),
                }
            })
        })
        .collect();
    out.sort_by(|a, b| a.after.total_cmp(&b.after));
    out
}

/// The two best corrections when the second does nearly as well as the
/// first (at least 60 % of its gain): the chords recorded can't tell which
/// note is off.
pub fn ambiguity(corrections: &[Correction]) -> Option<(Correction, Correction)> {
    let (a, b) = (corrections.first()?, corrections.get(1)?);
    let (ga, gb) = (a.before - a.after, b.before - b.after);
    (ga > 0.0 && gb >= 0.6 * ga).then_some((*a, *b))
}

/// A triad with `note` and without `other`, to record so as to tell
/// whether `note` or `other` is the one off: `note` as root, third or
/// fifth of a major chord, then of a minor one.
pub fn deciding_chord(note: u8, other: u8) -> Option<[u8; 3]> {
    let n = note as i16;
    let shapes: [[i16; 3]; 6] = [
        [0, 4, 7],
        [-4, 0, 3],
        [-7, -3, 0],
        [0, 3, 7],
        [-3, 0, 4],
        [-7, -4, 0],
    ];
    shapes.iter().find_map(|s| {
        let c = [n + s[0], n + s[1], n + s[2]];
        let ok = c.iter().all(|m| (21..=108).contains(m)) && !c.contains(&(other as i16));
        ok.then(|| [c[0] as u8, c[1] as u8, c[2] as u8])
    })
}

fn find_pairs(spectra: &[NoteSpectrum], targets: &[f64], notes: &[NoteTake]) -> Vec<Pair> {
    let strongest: Vec<f64> = spectra
        .iter()
        .map(|s| s.partials.iter().fold(0.0, |m: f64, p| m.max(p.amp)))
        .collect();
    let mut pairs = Vec::new();
    for lo in 0..spectra.len() {
        for hi in lo + 1..spectra.len() {
            let semitones = notes[hi].midi.abs_diff(notes[lo].midi);
            let ratio = 2f64.powf(semitones as f64 / 12.0);
            for ph in &spectra[hi].partials {
                if ph.k > MAX_K {
                    continue;
                }
                let k_lo = (ph.k as f64 * ratio).round() as u32;
                if k_lo < 1
                    || (1200.0 * (k_lo as f64 / (ph.k as f64 * ratio)).log2()).abs() > NEAR_CENTS
                {
                    continue;
                }
                let Some(pl) = spectra[lo].partials.iter().find(|p| p.k == k_lo) else {
                    continue;
                };
                if (pl.hz + ph.hz) / 2.0 > MAX_HZ {
                    continue;
                }
                let weight = (pl.amp / strongest[lo]).min(ph.amp / strongest[hi]);
                if weight < MIN_WEIGHT {
                    continue;
                }
                pairs.push(Pair {
                    lo,
                    hi,
                    k_lo,
                    k_hi: ph.k,
                    hz_lo: pl.hz,
                    hz_hi: ph.hz,
                    weight,
                    reference: ph.k as f64 * targets[hi] - k_lo as f64 * targets[lo],
                    semitones,
                    primary: false,
                    measured: None,
                    measured_difference: None,
                });
            }
        }
    }
    // Each interval's first coincidence: its lowest pair.
    for lo in 0..spectra.len() {
        for hi in lo + 1..spectra.len() {
            if let Some(first) = pairs
                .iter_mut()
                .filter(|p| p.lo == lo && p.hi == hi)
                .min_by_key(|p| p.k_hi)
            {
                first.primary = true;
            }
        }
    }
    pairs.sort_by(|a, b| (a.hz_lo + a.hz_hi).total_cmp(&(b.hz_lo + b.hz_hi)));
    pairs
}

/// The chord take's window from just after the strike.
fn window(x: &[f32], sr: u32) -> &[f32] {
    let a = (onset(x, sr) + (CHORD_START * sr as f64) as usize).min(x.len());
    let b = (a + (CHORD_SECS * sr as f64) as usize).min(x.len());
    &x[a..b]
}

/// A long-window magnitude spectrum, for resolving close peaks.
struct Spectrum {
    mag: Vec<f64>,
    df: f64,
}

impl Spectrum {
    fn of(x: &[f32], sr: u32) -> Self {
        const N: usize = 1 << 20;
        let seg = window(x, sr);
        let mut buf = vec![Complex::new(0.0, 0.0); N];
        let len = seg.len().min(N);
        for (j, v) in seg[..len].iter().enumerate() {
            let w =
                0.5 - 0.5 * (2.0 * std::f64::consts::PI * j as f64 / (len.max(2) - 1) as f64).cos();
            buf[j] = Complex::new(*v as f64 * w, 0.0);
        }
        FftPlanner::new().plan_fft_forward(N).process(&mut buf);
        Self {
            mag: buf[..N / 2].iter().map(|c| c.norm()).collect(),
            df: sr as f64 / N as f64,
        }
    }

    /// Frequency of the strongest peak within `width` Hz of `f`.
    fn peak(&self, f: f64, width: f64) -> Option<f64> {
        let lo = ((f - width) / self.df).max(1.0) as usize;
        let hi = (((f + width) / self.df) as usize + 1).min(self.mag.len() - 1);
        let i = (lo..hi).max_by(|&a, &b| self.mag[a].total_cmp(&self.mag[b]))?;
        if i == 0 || i + 1 >= self.mag.len() {
            return None;
        }
        let (a, b, c) = (
            (self.mag[i - 1] + 1e-12).ln(),
            (self.mag[i] + 1e-12).ln(),
            (self.mag[i + 1] + 1e-12).ln(),
        );
        let den = a - 2.0 * b + c;
        let d = if den != 0.0 { 0.5 * (a - c) / den } else { 0.0 };
        Some((i as f64 + d) * self.df)
    }
}

/// Beats around `centre` Hz in a take: the band `centre ± width` brought
/// down to 0 Hz, its envelope freed of the decay, and the envelope's main
/// rate between 0.25 and 10 beats/s.
pub fn beat(x: &[f32], sr: u32, centre: f64, width: f64) -> Option<Beat> {
    let seg = window(x, sr);
    let n = seg.len();
    if n < sr as usize {
        return None;
    }
    let mut z: Vec<Complex<f64>> = seg
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let ph = -2.0 * std::f64::consts::PI * centre * i as f64 / sr as f64;
            Complex::new(*v as f64 * ph.cos(), *v as f64 * ph.sin())
        })
        .collect();
    let mut planner = FftPlanner::new();
    planner.plan_fft_forward(n).process(&mut z);
    for (i, c) in z.iter_mut().enumerate() {
        let f = if i <= n / 2 {
            i as f64
        } else {
            i as f64 - n as f64
        } * sr as f64
            / n as f64;
        if f.abs() > width {
            *c = Complex::new(0.0, 0.0);
        }
    }
    planner.plan_fft_inverse(n).process(&mut z);
    // Envelope at 100 Hz.
    let step = (sr / 100) as usize;
    let env: Vec<f64> = z
        .iter()
        .step_by(step)
        .map(|c| c.norm() / n as f64)
        .collect();
    let m = env.len();
    // Decay: straight line through the log of the envelope.
    let ts: Vec<f64> = (0..m).map(|i| i as f64 / 100.0).collect();
    let lg: Vec<f64> = env.iter().map(|e| (e + 1e-12).ln()).collect();
    let (st, sl) = (ts.iter().sum::<f64>(), lg.iter().sum::<f64>());
    let (stt, stl) = ts
        .iter()
        .zip(&lg)
        .fold((0.0, 0.0), |a, (t, l)| (a.0 + t * t, a.1 + t * l));
    let mf = m as f64;
    let slope = (mf * stl - st * sl) / (mf * stt - st * st);
    let icpt = (sl - slope * st) / mf;
    let e: Vec<f64> = env
        .iter()
        .zip(&ts)
        .map(|(v, t)| v / (icpt + slope * t).exp())
        .collect();
    let mean = e.iter().sum::<f64>() / mf;
    const NE: usize = 1 << 14;
    let mut buf = vec![Complex::new(0.0, 0.0); NE];
    for (i, v) in e.iter().enumerate().take(NE) {
        let w = 0.5 - 0.5 * (2.0 * std::f64::consts::PI * i as f64 / (m.max(2) - 1) as f64).cos();
        buf[i] = Complex::new((v - mean) * w, 0.0);
    }
    planner.plan_fft_forward(NE).process(&mut buf);
    let df = 100.0 / NE as f64;
    let lo = (0.25 / df).ceil() as usize;
    let hi = (10.0 / df) as usize;
    let i = (lo..hi).max_by(|&a, &b| buf[a].norm().total_cmp(&buf[b].norm()))?;
    let mut sorted = e.clone();
    sorted.sort_by(f64::total_cmp);
    let pct = |q: f64| sorted[((m - 1) as f64 * q) as usize];
    let (p5, p95) = (pct(0.05), pct(0.95));
    Some(Beat {
        envelope: i as f64 * df,
        depth: (p95 - p5) / (p95 + p5),
        peaks: None,
    })
}

/// Name of an interval of `semitones` (French, for the screens).
pub fn interval_name(semitones: u8) -> String {
    let base = match semitones % 12 {
        0 => "octave",
        1 => "seconde mineure",
        2 => "seconde majeure",
        3 => "tierce mineure",
        4 => "tierce majeure",
        5 => "quarte",
        6 => "triton",
        7 => "quinte",
        8 => "sixte mineure",
        9 => "sixte majeure",
        10 => "septième mineure",
        _ => "septième majeure",
    };
    match (semitones / 12, semitones % 12) {
        (0, 0) => "unisson".to_string(),
        (1, 0) | (0, _) => base.to_string(),
        (n, 0) => format!("{base} ×{n}"),
        (1, _) => format!("{base} + octave"),
        (n, _) => format!("{base} + {n} octaves"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A string: `n` partials with inharmonicity `b`, decaying, and two
    /// strings `unison` cents apart if given.
    fn note(f1: f64, b: f64, sr: u32, secs: f64) -> Vec<f32> {
        let f0 = f1 / (1.0 + b).sqrt();
        let lead = sr as usize / 2;
        let n = (secs * sr as f64) as usize;
        let mut x = vec![0.0f32; lead + n];
        for k in 1..=16u32 {
            let fk = k as f64 * f0 * (1.0 + b * (k * k) as f64).sqrt();
            let a = 0.3 / k as f64;
            for i in 0..n {
                let t = i as f64 / sr as f64;
                x[lead + i] +=
                    (a * (-t / 4.0).exp() * (2.0 * std::f64::consts::PI * fk * t).sin()) as f32;
            }
        }
        x
    }

    fn et(midi: u8) -> f64 {
        440.0 * 2f64.powf((midi as f64 - 69.0) / 12.0)
    }

    #[test]
    fn a_sharp_middle_note_is_the_one_to_move() {
        // C3-E3-G3 with harmonic partials, E3 6 c sharp.
        let sr = 22050;
        let off = 6.0;
        let freqs = [et(48), et(52) * 2f64.powf(off / 1200.0), et(55)];
        let takes: Vec<Vec<f32>> = freqs.iter().map(|f| note(*f, 0.0, sr, 3.0)).collect();
        let notes: Vec<NoteTake> = [48u8, 52, 55]
            .iter()
            .zip(&takes)
            .map(|(m, x)| NoteTake {
                midi: *m,
                target_hz: et(*m),
                samples: x,
                sample_rate: sr,
            })
            .collect();
        let a = analyse(&notes, None).unwrap();
        // The major third's C3 p5 / E3 p4 is there and beats too fast.
        let third = a
            .pairs
            .iter()
            .find(|p| p.lo == 0 && p.hi == 1 && p.k_lo == 5 && p.k_hi == 4)
            .expect("major third pair");
        assert!(third.primary);
        assert!(third.excess() > 0.5, "excess {}", third.excess());
        assert!(
            (third.excess_cents() - off).abs() < 0.3,
            "{} c",
            third.excess_cents()
        );
        let best = corrections(&[a])[0];
        assert_eq!(best.midi, 52);
        assert!((best.cents + off).abs() < 0.3, "move {} c", best.cents);
        assert!(best.after < 0.05 * best.before);
    }

    fn chord(midis: &[u8], offsets: &[f64]) -> ChordAnalysis {
        let sr = 22050;
        let takes: Vec<Vec<f32>> = midis
            .iter()
            .zip(offsets)
            .map(|(m, o)| note(et(*m) * 2f64.powf(o / 1200.0), 0.0, sr, 3.0))
            .collect();
        let notes: Vec<NoteTake> = midis
            .iter()
            .zip(&takes)
            .map(|(m, x)| NoteTake {
                midi: *m,
                target_hz: et(*m),
                samples: x,
                sample_rate: sr,
            })
            .collect();
        analyse(&notes, None).unwrap()
    }

    #[test]
    fn a_second_chord_tells_which_note_is_off() {
        // E3-G3 alone: E3 down or G3 up mend it equally.
        let one = chord(&[52, 55], &[5.0, 0.0]);
        let c = corrections(std::slice::from_ref(&one));
        let (a, b) = ambiguity(&c).expect("ambiguous");
        assert!([a.midi, b.midi].contains(&52) && [a.midi, b.midi].contains(&55));
        let decide = deciding_chord(52, 55).unwrap();
        assert!(decide.contains(&52) && !decide.contains(&55));
        // With C3-E3 too, E3 is the one.
        let two = chord(&[48, 52], &[0.0, 5.0]);
        let c = corrections(&[one, two]);
        assert!(ambiguity(&c).is_none());
        assert_eq!(c[0].midi, 52);
        assert!((c[0].cents + 5.0).abs() < 0.4, "{}", c[0].cents);
    }

    #[test]
    fn beats_are_measured_in_the_chord() {
        // Two tones 3 Hz apart: the envelope beats at 3/s.
        let sr = 22050;
        let x: Vec<f32> = (0..sr as usize * 10)
            .map(|i| {
                let t = i as f64 / sr as f64;
                let on = if t < 0.5 {
                    0.0
                } else {
                    (-(t - 0.5) / 5.0).exp()
                };
                (on * ((2.0 * std::f64::consts::PI * 400.0 * t).sin()
                    + (2.0 * std::f64::consts::PI * 403.0 * t).sin())
                    * 0.3) as f32
            })
            .collect();
        let b = beat(&x, sr, 401.5, 6.0).unwrap();
        assert!((b.envelope - 3.0).abs() < 0.05, "{}", b.envelope);
        assert!(b.depth > 0.8);
    }

    #[test]
    fn intervals_have_names() {
        assert_eq!(interval_name(4), "tierce majeure");
        assert_eq!(interval_name(12), "octave");
        assert_eq!(interval_name(16), "tierce majeure + octave");
        assert_eq!(interval_name(0), "unisson");
    }
}
