//! Entropy tuning: every note's target chosen so that the partials of all
//! the notes, taken together, line up as well as they can.
//!
//! The method is the one of the Entropy Piano Tuner (Haye Hinrichsen,
//! "Entropy-based tuning of musical instruments", Rev. Bras. Ensino Fís.
//! 34, 2301, 2012; and its program, GPL-3). This is a new implementation
//! from the published method and from what the program does; no code was
//! copied.
//!
//! 1. Each note's partials are measured on one take of one string
//!    ([`measure_partials`]).
//! 2. Each note's spectrum is put on a grid of one cent: partial powers
//!    (normalised), weighted as the ear hears them (dB(A)), and widened as
//!    the ear blurs them (`55/f + f/2000` Hz).
//! 3. A starting curve is built from the notes' inharmonicity (A3-A5
//!    linear, then octaves outwards: 4:2 and 2:1 up, 6:3 and 10:5 down),
//!    with a band around it each note stays in (5 c at A4, 15 c at A2/A6,
//!    30 c at A0/A7).
//! 4. Zero-temperature Monte Carlo: move one note (±10 c) or a whole side
//!    of the keyboard (±1 c); keep the move if the entropy of the sum of all
//!    spectra goes down. A4 never moves.
//!
//! The result is a shift per note from where its take was recorded; with
//! the needle's reading of that take, [`Result::curve`] turns it into
//! targets on the needle (cents from equal temperament), the format of
//! `--target-curve`.

use rustfft::{num_complex::Complex, FftPlanner};

use crate::audio::verify::onset;

/// Grid: one cent per bin from [`FMIN`], nine octaves.
const NB: usize = 10800;
/// Frequency of the grid's first bin (Hz).
const FMIN: f64 = 20.601722;
/// A4's index on the keyboard (0 = A0).
const A4: usize = 48;
/// Bins left empty at each end, so a spectrum can shift.
const EDGE: usize = 100;

/// Bin (real) of `f` Hz.
fn bin(f: f64) -> f64 {
    1200.0 * (f / FMIN).log2()
}

/// Equal temperament at A4 = 440 Hz.
fn et440(midi: u8) -> f64 {
    440.0 * 2f64.powf((midi as f64 - 69.0) / 12.0)
}

/// One measured partial.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Partial {
    pub k: u32,
    pub hz: f64,
    pub amp: f64,
}

/// A note's measured partials.
#[derive(Debug, Clone, PartialEq)]
pub struct NoteSpectrum {
    pub midi: u8,
    /// Partial 1 by the stiff-string fit (Hz).
    pub f1: f64,
    /// Inharmonicity coefficient of the fit.
    pub b: f64,
    pub partials: Vec<Partial>,
}

impl NoteSpectrum {
    /// The same note `cents` higher (every partial moved).
    pub fn shifted(&self, cents: f64) -> Self {
        let r = 2f64.powf(cents / 1200.0);
        Self {
            midi: self.midi,
            f1: self.f1 * r,
            b: self.b,
            partials: self
                .partials
                .iter()
                .map(|p| Partial { hz: p.hz * r, ..*p })
                .collect(),
        }
    }
}

/// Partials 1 to 40 (below 10 kHz) of one take of `midi` (at least one;
/// `b` is 0 when fewer than three were found), searched near
/// `guess_hz` (partial 1): the steady part of the note, from 0.25 s after
/// the strike for up to 3 s (less if it falls 35 dB first), each partial
/// found near where the stiff-string fit of those before puts it.
pub fn measure_partials(
    x: &[f32],
    sample_rate: u32,
    midi: u8,
    guess_hz: f64,
) -> Option<NoteSpectrum> {
    let sr = sample_rate as f64;
    let on = onset(x, sample_rate);
    let a = on + (0.25 * sr) as usize;
    if a + (0.5 * sr) as usize > x.len() {
        return None;
    }
    // End: 3 s, or 35 dB under the level at the start.
    let hop = (0.01 * sr) as usize;
    let rms = |i: usize| {
        let s = &x[i..(i + hop).min(x.len())];
        (s.iter().map(|v| (*v as f64).powi(2)).sum::<f64>() / s.len().max(1) as f64).sqrt()
    };
    let start = rms(a);
    let mut b = (a + (3.0 * sr) as usize).min(x.len());
    let mut i = a;
    while i + hop < b {
        if rms(i) < start * 10f64.powf(-35.0 / 20.0) {
            b = i;
            break;
        }
        i += hop;
    }
    b = b.max(a + (0.5 * sr) as usize).min(x.len());
    let len = b - a;
    const N: usize = 1 << 20;
    let mut buf: Vec<Complex<f64>> = vec![Complex::new(0.0, 0.0); N];
    for (j, v) in x[a..b].iter().enumerate() {
        let w = 0.5 - 0.5 * (2.0 * std::f64::consts::PI * j as f64 / (len - 1) as f64).cos();
        buf[j] = Complex::new(*v as f64 * w, 0.0);
    }
    FftPlanner::new().plan_fft_forward(N).process(&mut buf);
    let mag: Vec<f64> = buf[..N / 2].iter().map(|c| c.norm()).collect();
    let df = sr / N as f64;

    // Strongest peak within `cents` of `fc`: frequency, amplitude, how far
    // it stands over its surroundings (dB).
    let peak_near = |fc: f64, cents: f64| -> Option<(f64, f64, f64)> {
        let lo = (fc * 2f64.powf(-cents / 1200.0) / df) as usize;
        let hi = (fc * 2f64.powf(cents / 1200.0) / df) as usize + 1;
        if hi + 2 >= mag.len() || lo < 2 {
            return None;
        }
        let i = (lo..hi).max_by(|&p, &q| mag[p].total_cmp(&mag[q]))?;
        if i == lo || i == hi - 1 {
            return None;
        }
        let (y0, y1, y2) = (
            (mag[i - 1] + 1e-20).ln(),
            (mag[i] + 1e-20).ln(),
            (mag[i + 1] + 1e-20).ln(),
        );
        let den = y0 - 2.0 * y1 + y2;
        let d = if den != 0.0 {
            0.5 * (y0 - y2) / den
        } else {
            0.0
        };
        let hz = (i as f64 + d) * df;
        let amp = (y1 - 0.25 * (y0 - y2) * d).exp();
        let w = (fc * 0.06 / df) as usize + 50;
        let mut around: Vec<f64> = mag[lo.saturating_sub(w)..lo]
            .iter()
            .chain(mag[hi..(hi + w).min(mag.len())].iter())
            .copied()
            .collect();
        if around.is_empty() {
            return None;
        }
        around.sort_by(f64::total_cmp);
        let snr = 20.0 * (amp / (around[around.len() / 2] + 1e-20)).log10();
        Some((hz, amp, snr))
    };

    let mut bcoef = if midi < 60 {
        3e-4
    } else {
        1e-3 * 2f64.powf((midi as f64 - 69.0) / 12.0)
    };
    let mut f0 = guess_hz / (1.0 + bcoef).sqrt();
    let mut found: Vec<Partial> = Vec::new();
    for k in 1..=40u32 {
        let kf = k as f64;
        let pred = kf * f0 * (1.0 + bcoef * kf * kf).sqrt();
        if pred > 10_000.0 {
            break;
        }
        let width = match k {
            1 if midi < 84 => 25.0,
            1 => 45.0,
            2..=4 => 20.0,
            _ => 15.0,
        };
        if let Some((hz, amp, snr)) = peak_near(pred, width) {
            if snr > 12.0 {
                found.push(Partial { k, hz, amp });
                if found.len() >= 3 {
                    // (f_k/k)² = f0² + f0² B k², weighted by √amp.
                    let (mut s00, mut s01, mut s11, mut t0, mut t1) = (0.0, 0.0, 0.0, 0.0, 0.0);
                    for p in &found {
                        let w = p.amp.sqrt();
                        let kk = (p.k * p.k) as f64;
                        let y = (p.hz / p.k as f64).powi(2);
                        s00 += w;
                        s01 += w * kk;
                        s11 += w * kk * kk;
                        t0 += w * y;
                        t1 += w * kk * y;
                    }
                    let det = s00 * s11 - s01 * s01;
                    if det.abs() > 0.0 {
                        let c0 = (t0 * s11 - t1 * s01) / det;
                        let c1 = (s00 * t1 - s01 * t0) / det;
                        if c0 > 0.0 && c1 > 0.0 {
                            f0 = c0.sqrt();
                            bcoef = c1 / c0;
                        }
                    }
                } else {
                    let p = found[0];
                    let pk = p.k as f64;
                    f0 = p.hz / pk / (1.0 + bcoef * pk * pk).sqrt();
                }
            }
        }
    }
    if found.is_empty() {
        return None;
    }
    // Under three partials B isn't measured: 0, for the neighbours to fill.
    let measured = found.len() >= 3;
    Some(NoteSpectrum {
        midi,
        f1: f0 * (1.0 + bcoef).sqrt(),
        b: if measured { bcoef } else { 0.0 },
        partials: found,
    })
}

/// A-weighting (dB) at `f` Hz.
fn dba(f: f64) -> f64 {
    let f2 = f * f;
    let ra = 12200f64.powi(2) * f2 * f2
        / (f2 + 20.6f64.powi(2))
        / ((f2 + 107.7f64.powi(2)) * (f2 + 737.9f64.powi(2))).sqrt()
        / (f2 + 12200f64.powi(2));
    2.0 + 20.0 * ra.log10()
}

/// A note's spectrum on the grid, as runs of bins around its partials
/// (first bin, values): shifting it touches only those.
#[derive(Debug, Clone)]
struct Template {
    runs: Vec<(usize, Vec<f64>)>,
}

impl Template {
    /// Every (bin, value) of the spectrum shifted by `shift` bins, inside
    /// the grid's usable part.
    fn cells(&self, shift: i64) -> impl Iterator<Item = (usize, f64)> + '_ {
        self.runs.iter().flat_map(move |(start, values)| {
            values.iter().enumerate().filter_map(move |(j, v)| {
                let i = *start as i64 + j as i64 + shift;
                (i > EDGE as i64 && i < (NB - EDGE) as i64).then_some((i as usize, *v))
            })
        })
    }
}

fn template(n: &NoteSpectrum) -> Template {
    let mut dense = vec![0.0; NB];
    let total: f64 = n.partials.iter().map(|p| p.amp * p.amp).sum();
    for p in n.partials.iter().filter(|p| p.hz > 20.0 && p.hz < 10_000.0) {
        let power = p.amp * p.amp / total * 10f64.powf(dba(p.hz) / 10.0);
        let m = bin(p.hz);
        let dm = bin(p.hz + 55.0 / p.hz + p.hz / 2000.0) - m;
        let lo = ((m - 3.0 * dm) as isize - 1).max(0) as usize;
        let hi = ((m + 3.0 * dm) as usize + 2).min(NB);
        let weights: Vec<f64> = (lo..hi)
            .map(|i| (-((i as f64 - m).powi(2)) / (dm * dm)).exp())
            .collect();
        let sum: f64 = weights.iter().sum();
        for (i, w) in (lo..hi).zip(weights) {
            dense[i] += power * w / sum;
        }
    }
    let mut runs = Vec::new();
    let mut i = 0;
    while i < NB {
        if dense[i] > 0.0 {
            let start = i;
            while i < NB && dense[i] > 0.0 {
                i += 1;
            }
            runs.push((start, dense[start..i].to_vec()));
        } else {
            i += 1;
        }
    }
    Template { runs }
}

/// Inharmonicity per key: measured, but from A4 − 8 up the outliers (more
/// than 0.2 off in log B) replaced by the exponential fit of the others,
/// as the treble's B grows smoothly; a missing value in the bass, 1e-4.
fn smooth_b(b: &[f64]) -> Vec<f64> {
    let mut out = b.to_vec();
    let k0 = A4 - 8;
    let mut keys: Vec<usize> = (k0..b.len()).filter(|&k| b[k] > 0.0).collect();
    let mut fit = (0.0, 0.0);
    for _ in 0..2 {
        if keys.len() < 3 {
            break;
        }
        let n = keys.len() as f64;
        let (sx, sy, sxx, sxy) = keys.iter().fold((0.0, 0.0, 0.0, 0.0), |a, &k| {
            let (x, y) = (k as f64, b[k].ln());
            (a.0 + x, a.1 + y, a.2 + x * x, a.3 + x * y)
        });
        let slope = (n * sxy - sx * sy) / (n * sxx - sx * sx);
        fit = (slope, (sy - slope * sx) / n);
        keys.retain(|&k| (b[k].ln() - (fit.0 * k as f64 + fit.1)).abs() < 0.2);
    }
    for (k, v) in out.iter_mut().enumerate() {
        if k >= k0 {
            let be = (fit.0 * k as f64 + fit.1).exp();
            if *v <= 0.0 || (*v / be).ln().abs() > 0.2 {
                *v = be;
            }
        } else if *v <= 0.0 {
            *v = 1e-4;
        }
    }
    out
}

/// The starting curve (cents from ET 440 at each key's partial 1).
#[allow(clippy::needless_range_loop)] // keys reached by index arithmetic (k ± 12)
fn initial_curve(b: &[f64]) -> Vec<f64> {
    let c = |k: usize, n: f64| 600.0 / 2f64.ln() * ((1.0 + n * n * b[k]) / (1.0 + b[k])).ln();
    let mut p = vec![0.0; 88];
    let (a3, a5) = (A4 - 12, A4 + 12);
    let p5 = c(A4, 2.0);
    let p3 = c(A4, 2.0) - c(a3, 4.0);
    for k in a3..A4 {
        p[k] = p3 * (A4 - k) as f64 / 12.0;
    }
    for k in A4 + 1..=a5 {
        p[k] = p5 * (k - A4) as f64 / 12.0;
    }
    for k in a5 + 1..88 {
        p[k] = 0.3 * (p[k - 12] + c(k - 12, 4.0) - c(k, 2.0)) + 0.7 * (p[k - 12] + c(k - 12, 2.0));
    }
    for k in (0..a3).rev() {
        let fr = k as f64 / a3 as f64;
        p[k] = (p[k + 12] + c(k + 12, 3.0) - c(k, 6.0)) * fr
            + (p[k + 12] + c(k + 12, 5.0) - c(k, 10.0)) * (1.0 - fr);
    }
    p
}

/// How far (cents) a key may stray from the starting curve.
fn tolerance(k: usize) -> f64 {
    let (t0, t2, t4, t6, t7) = (30.0, 15.0, 5.0, 15.0, 30.0);
    let d = k as f64 - A4 as f64;
    let (a, b) = if d < 0.0 {
        (
            (-t0 + 8.0 * t2 - 7.0 * t4) / 2304.0,
            (-t0 + 4.0 * t2 - 3.0 * t4) / 55296.0,
        )
    } else {
        (
            (-19.0 * t4 + 27.0 * t6 - 8.0 * t7) / 5184.0,
            (5.0 * t4 - 9.0 * t6 + 4.0 * t7) / 62208.0,
        )
    };
    (t4 + a * d * d + b * d * d * d).round()
}

/// `x ln x`, 0 at 0.
fn xlnx(x: f64) -> f64 {
    if x > 0.0 {
        x * x.ln()
    } else {
        0.0
    }
}

/// The sum of all the shifted spectra, with what its entropy needs kept
/// up to date as spectra come and go: `S = Σ a` and `Q = Σ a ln a`, so the
/// entropy of the normalised sum, `ln S − Q/S`, costs nothing to read and
/// a move only touches the bins of the spectra it shifts.
struct Accumulator {
    a: Vec<f64>,
    s: f64,
    q: f64,
    /// Bins changed by the batch under way, with their value before it
    /// (see [`Self::begin`]); `mark` says which bins are listed.
    touched: Vec<(usize, f64)>,
    mark: Vec<bool>,
}

impl Accumulator {
    fn new() -> Self {
        Self {
            a: vec![0.0; NB],
            s: 0.0,
            q: 0.0,
            touched: Vec::new(),
            mark: vec![false; NB],
        }
    }

    /// Add (`sign` 1) or take away (−1) `t` shifted by `shift` bins.
    fn add(&mut self, t: &Template, shift: i64, sign: f64) {
        for (i, v) in t.cells(shift) {
            let old = self.a[i];
            let mut new = old + sign * v;
            if new < 0.0 && new > -1e-12 {
                new = 0.0;
            }
            self.a[i] = new;
            self.s += new - old;
            self.q += xlnx(new) - xlnx(old);
        }
    }

    /// Start a batch of moves ([`Self::add_batch`]), settled at once by
    /// [`Self::settle`]: cheaper when many spectra move together.
    fn begin(&mut self) {
        for &(i, _) in &self.touched {
            self.mark[i] = false;
        }
        self.touched.clear();
    }

    fn add_batch(&mut self, t: &Template, shift: i64, sign: f64) {
        for (i, v) in t.cells(shift) {
            if !self.mark[i] {
                self.mark[i] = true;
                self.touched.push((i, self.a[i]));
            }
            let cell = &mut self.a[i];
            *cell += sign * v;
            if *cell < 0.0 && *cell > -1e-12 {
                *cell = 0.0;
            }
        }
    }

    /// Bring `S` and `Q` up to date with the batch.
    fn settle(&mut self) {
        for &(i, old) in &self.touched {
            let new = self.a[i];
            self.s += new - old;
            self.q += xlnx(new) - xlnx(old);
        }
    }

    /// Undo the batch.
    fn undo(&mut self) {
        for &(i, old) in &self.touched {
            let new = self.a[i];
            self.s += old - new;
            self.q += xlnx(old) - xlnx(new);
            self.a[i] = old;
        }
    }

    /// Recompute `S` and `Q` from scratch (rounding drifts over many moves).
    fn refresh(&mut self) {
        self.s = self.a.iter().sum();
        self.q = self.a.iter().map(|&v| xlnx(v)).sum();
    }

    /// Shannon entropy of the normalised sum.
    fn entropy(&self) -> f64 {
        if self.s <= 0.0 {
            0.0
        } else {
            self.s.ln() - self.q / self.s
        }
    }
}

/// Small deterministic generator (SplitMix64): a run is repeatable from
/// its seed.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    /// Binomial(20, ½) − 10.
    fn step(&mut self) -> i64 {
        (self.next() & 0xFFFFF).count_ones() as i64 - 10
    }
}

/// What the calculation needs about one key.
#[derive(Debug, Clone)]
pub struct NoteInput {
    pub spectrum: NoteSpectrum,
    /// The needle's reading of the take, in cents from the key's current
    /// target.
    pub reading: f64,
}

/// Settings of a run.
#[derive(Debug, Clone)]
pub struct Settings {
    /// Seeds: one run each, the result is their mean.
    pub seeds: Vec<u64>,
    /// Most cents a key's new target may stray from its current one
    /// (`None`: no limit).
    pub cap: Option<f64>,
    /// The same for A0-B1 (keys 0-14), where the result depends most on
    /// how the ear is modelled.
    pub cap_low_bass: Option<f64>,
    /// A run stops after this many tries in a row without progress...
    pub patience: usize,
    /// ...or this many tries in all.
    pub max_tries: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            seeds: vec![1, 2, 3],
            cap: None,
            cap_low_bass: None,
            patience: 60_000,
            max_tries: 400_000,
        }
    }
}

/// The outcome for 88 keys.
#[derive(Debug, Clone)]
pub struct Outcome {
    /// Cents to move each key from where its take was recorded (mean over
    /// the seeds; A4 doesn't move).
    pub shift: Vec<f64>,
    /// How much the seeds disagree on it (standard deviation, cents).
    pub spread: Vec<f64>,
    /// The needle readings the shifts start from.
    pub reading: Vec<f64>,
    /// Entropy at the start and the end of each run.
    pub entropy: Vec<(f64, f64)>,
}

impl Outcome {
    /// New target of each key in cents from equal temperament (the
    /// `--target-curve` quantity), from the current ones: where the key is
    /// now (current target + reading), moved by its shift, the whole
    /// keyboard moved so A4 stays at its current target.
    pub fn curve(&self, current: &[f64]) -> Vec<f64> {
        (0..88)
            .map(|k| current[k] + self.reading[k] + self.shift[k] - self.reading[A4])
            .collect()
    }
}

/// Run the calculation on 88 keys (A0 first).
pub fn compute(
    notes: &[NoteInput],
    current: &[f64],
    settings: &Settings,
) -> anyhow::Result<Outcome> {
    anyhow::ensure!(notes.len() == 88 && current.len() == 88, "88 keys needed");
    let templates: Vec<Template> = notes.iter().map(|n| template(&n.spectrum)).collect();
    let rec: Vec<f64> = notes
        .iter()
        .map(|n| 1200.0 * (n.spectrum.f1 / et440(n.spectrum.midi)).log2())
        .collect();
    let b = smooth_b(&notes.iter().map(|n| n.spectrum.b).collect::<Vec<_>>());
    let start = initial_curve(&b);
    let reading: Vec<f64> = notes.iter().map(|n| n.reading).collect();
    // Limits on the pitch (cents from ET 440 at partial 1) from the caps:
    // new target − current target = reading + (pitch − rec) − reading(A4).
    let limits: Vec<(f64, f64)> = (0..88)
        .map(|k| {
            let cap = if k < 15 {
                settings.cap_low_bass.or(settings.cap)
            } else {
                settings.cap
            };
            match cap {
                Some(c) => {
                    let mid = rec[k] - reading[k] + reading[A4];
                    (mid - c, mid + c)
                }
                None => (f64::NEG_INFINITY, f64::INFINITY),
            }
        })
        .collect();

    let runs: Vec<(Vec<i64>, f64, f64)> = std::thread::scope(|s| {
        let handles: Vec<_> = settings
            .seeds
            .iter()
            .map(|&seed| {
                let (t, r, st, li) = (&templates, &rec, &start, &limits);
                s.spawn(move || run(t, r, st, li, seed, settings))
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("run"))
            .collect()
    });

    let shifts: Vec<Vec<f64>> = runs
        .iter()
        .map(|(pitch, _, _)| {
            let raw: Vec<f64> = (0..88).map(|k| pitch[k] as f64 - rec[k].round()).collect();
            let a4 = raw[A4];
            raw.iter().map(|v| v - a4).collect()
        })
        .collect();
    let n = shifts.len() as f64;
    let shift: Vec<f64> = (0..88)
        .map(|k| shifts.iter().map(|s| s[k]).sum::<f64>() / n)
        .collect();
    let spread: Vec<f64> = (0..88)
        .map(|k| {
            (shifts
                .iter()
                .map(|s| (s[k] - shift[k]).powi(2))
                .sum::<f64>()
                / n)
                .sqrt()
        })
        .collect();
    Ok(Outcome {
        shift,
        spread,
        reading,
        entropy: runs.iter().map(|(_, h0, h1)| (*h0, *h1)).collect(),
    })
}

/// One run: the pitches it ends on (cents, integer), entropy before and
/// after.
fn run(
    templates: &[Template],
    rec: &[f64],
    start: &[f64],
    limits: &[(f64, f64)],
    seed: u64,
    settings: &Settings,
) -> (Vec<i64>, f64, f64) {
    let mut rng = Rng(seed);
    let rec_i: Vec<i64> = rec.iter().map(|r| r.round() as i64).collect();
    let in_limits = |k: usize, p: i64| (limits[k].0..=limits[k].1).contains(&(p as f64));
    let mut pitch: Vec<i64> = (0..88)
        .map(|k| {
            let p = start[k].round();
            p.clamp(
                limits[k].0.ceil(),
                limits[k].1.floor().max(limits[k].0.ceil()),
            ) as i64
        })
        .collect();
    pitch[A4] = start[A4].round() as i64;

    let mut acc = Accumulator::new();
    for k in 0..88 {
        acc.add(&templates[k], pitch[k] - rec_i[k], 1.0);
    }
    acc.refresh();
    let h0 = acc.entropy();
    let mut h = h0;
    let mut ratio = 1.0;
    let mut quiet = 0usize;
    for tries in 0..settings.max_tries {
        if tries % 5000 == 4999 {
            acc.refresh();
            h = acc.entropy();
        }
        let mut k = A4;
        while k == A4 {
            k = rng.below(88);
        }
        if rng.unit() > ratio {
            // One key.
            let old = pitch[k];
            let tol = tolerance(k);
            let new = loop {
                let new = old + rng.step();
                if new == old {
                    continue;
                }
                if (old as f64 - start[k]).abs() < tol && (new as f64 - start[k]).abs() > tol {
                    continue;
                }
                break new;
            };
            if !in_limits(k, new) {
                quiet += 1;
                continue;
            }
            let t = &templates[k];
            acc.add(t, old - rec_i[k], -1.0);
            acc.add(t, new - rec_i[k], 1.0);
            let hn = acc.entropy();
            if hn < h {
                h = hn;
                pitch[k] = new;
                quiet /= 2;
            } else {
                acc.add(t, new - rec_i[k], -1.0);
                acc.add(t, old - rec_i[k], 1.0);
                quiet += 1;
            }
        } else {
            // A whole side of the keyboard, from this key outwards.
            let sign = if rng.unit() < 0.5 { 1 } else { -1 };
            let keys = if k < A4 { 0..k + 1 } else { k..88 };
            if keys.clone().any(|j| !in_limits(j, pitch[j] + sign)) {
                quiet += 1;
                continue;
            }
            acc.begin();
            for j in keys.clone() {
                acc.add_batch(&templates[j], pitch[j] - rec_i[j], -1.0);
                acc.add_batch(&templates[j], pitch[j] + sign - rec_i[j], 1.0);
            }
            acc.settle();
            let hn = acc.entropy();
            if hn < h {
                h = hn;
                for j in keys {
                    pitch[j] += sign;
                }
                ratio *= 0.995;
                quiet /= 2;
            } else {
                acc.undo();
                quiet += 1;
            }
        }
        if quiet > settings.patience {
            break;
        }
    }
    acc.refresh();
    let h = acc.entropy();
    (pitch, h0, h)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A struck stiff string: partials with inharmonicity `b`, decaying.
    fn string(f1: f64, b: f64, secs: f64, sr: u32) -> Vec<f32> {
        let f0 = f1 / (1.0 + b).sqrt();
        let n = (secs * sr as f64) as usize;
        let lead = sr as usize / 2;
        let mut x = vec![0.0f32; lead + n];
        for k in 1..=30u32 {
            let fk = k as f64 * f0 * (1.0 + b * (k * k) as f64).sqrt();
            if fk > sr as f64 / 2.5 {
                break;
            }
            let a = 0.3 / k as f64;
            for i in 0..n {
                let t = i as f64 / sr as f64;
                x[lead + i] +=
                    (a * (-t / 3.0).exp() * (2.0 * std::f64::consts::PI * fk * t).sin()) as f32;
            }
        }
        x
    }

    #[test]
    fn measures_a_stiff_string() {
        let sr = 44100;
        let (f1, b) = (110.0 * 2f64.powf(3.0 / 1200.0), 4e-4);
        let x = string(f1, b, 4.0, sr);
        let s = measure_partials(&x, sr, 45, 110.0).expect("partials");
        assert!(s.partials.len() >= 20, "{} partials", s.partials.len());
        let cents = 1200.0 * (s.f1 / f1).log2();
        assert!(cents.abs() < 0.3, "partial 1 off by {cents} c");
        assert!((s.b / b - 1.0).abs() < 0.05, "B = {}", s.b);
    }

    /// 88 synthetic keys: harmonic-ish partials with a smooth B.
    fn keyboard() -> Vec<NoteSpectrum> {
        (21u8..=108)
            .map(|midi| {
                let f1 = et440(midi);
                let b = 1e-4 * 2f64.powf((midi as f64 - 60.0) / 18.0);
                let partials = (1..=20u32)
                    .filter_map(|k| {
                        let kf = k as f64;
                        let hz = kf * f1 * ((1.0 + b * kf * kf) / (1.0 + b)).sqrt();
                        (hz < 10_000.0).then_some(Partial {
                            k,
                            hz,
                            amp: 1.0 / kf,
                        })
                    })
                    .collect();
                NoteSpectrum {
                    midi,
                    f1,
                    b,
                    partials,
                }
            })
            .collect()
    }

    fn quick() -> Settings {
        Settings {
            seeds: vec![7],
            patience: 4000,
            max_tries: 20_000,
            ..Settings::default()
        }
    }

    #[test]
    fn the_entropy_goes_down_and_a4_stays() {
        let notes: Vec<NoteInput> = keyboard()
            .into_iter()
            .map(|spectrum| NoteInput {
                spectrum,
                reading: 0.0,
            })
            .collect();
        let current = vec![0.0; 88];
        let out = compute(&notes, &current, &quick()).unwrap();
        let (h0, h1) = out.entropy[0];
        assert!(h1 < h0, "{h0} -> {h1}");
        assert_eq!(out.shift[A4], 0.0);
        assert_eq!(out.curve(&current)[A4], 0.0);
    }

    #[test]
    fn a_cap_keeps_every_key_near_its_target() {
        let notes: Vec<NoteInput> = keyboard()
            .into_iter()
            .map(|spectrum| NoteInput {
                spectrum,
                reading: 0.5,
            })
            .collect();
        let current: Vec<f64> = (0..88).map(|k| (k as f64 - 48.0) * 0.3).collect();
        let settings = Settings {
            cap: Some(2.0),
            ..quick()
        };
        let out = compute(&notes, &current, &settings).unwrap();
        for (k, (new, old)) in out.curve(&current).iter().zip(&current).enumerate() {
            assert!((new - old).abs() <= 2.0 + 1.0, "key {k}: {old} -> {new}");
        }
    }

    #[test]
    fn a_detuned_octave_is_brought_back() {
        // Key 60 (A5) recorded 8 c sharp of its neighbours: its shift
        // brings it most of the way back.
        let mut notes: Vec<NoteInput> = keyboard()
            .into_iter()
            .map(|spectrum| NoteInput {
                spectrum,
                reading: 0.0,
            })
            .collect();
        notes[60].spectrum = notes[60].spectrum.shifted(8.0);
        notes[60].reading = 8.0;
        let current = vec![0.0; 88];
        let settings = Settings {
            seeds: vec![3],
            patience: 10_000,
            max_tries: 60_000,
            ..Settings::default()
        };
        let out = compute(&notes, &current, &settings).unwrap();
        let moved = out.curve(&current)[60] - out.curve(&current)[59];
        assert!(moved.abs() < 4.0, "A5 still {moved} c off its neighbour");
    }
}
