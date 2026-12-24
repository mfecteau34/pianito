//! Per-piano inharmonicity engine (issue #23): the physically-grounded
//! replacement for the placeholder `StretchCurve::from_profile`.
//!
//! A real piano string is stiff, so its partials are stretched sharp of exact
//! integer multiples of the fundamental:
//!
//! ```text
//! f_n = n * f0 * sqrt(1 + B * n^2)
//! ```
//!
//! `B` (the inharmonicity coefficient) is what makes stretch tuning necessary
//! and what distinguishes one piano from the population average. This module:
//!
//! 1. Fits `B` per measured note from that note's recorded partials
//!    ([`fit_note_inharmonicity`]) — *robustly*, because the deepest bass
//!    notes can carry a couple of mislocated high-order partials from the
//!    `B = 0` harmonic search (issue #22), and a naive least-squares over the
//!    raw partial list would be corrupted by them.
//! 2. Smooths `log(B)` across the keyboard ([`smooth_log_b`]) — `B` spans
//!    orders of magnitude and the bass-bridge break is a regional feature, so
//!    a local kernel in log space beats one global polynomial.
//! 3. Derives the 88 per-key stretch offsets ([`stretch_offsets_from_b`]) by
//!    widening each octave just enough to still the beats of its coincident
//!    partial pairs (2:1 / 4:2 / 6:3), integrated octave-by-octave outward
//!    from A4.

use std::cmp::Ordering;

use anyhow::{anyhow, Result};

use crate::audio::Partial;

use super::notes::NOTE_COUNT;
use super::profile::PianoProfile;

/// Index of A4 (MIDI 69) in the 0..88 keyboard array. The stretch curve is
/// anchored here (offset 0) and integrated outward.
const A4_INDEX: usize = 48;

/// Fewest partials that make the `(f0, B)` line fit well-posed.
const MIN_PARTIALS_FOR_FIT: usize = 2;

/// Never trim the partial set below this many points: a two-point fit is
/// exact (zero residual) and would happily "explain" any leftover pair, so we
/// keep enough spread that `B` stays pinned by real data, not by whichever two
/// peaks survived.
const MIN_PARTIALS_AFTER_TRIM: usize = 3;

/// A partial whose measured frequency lands more than this many cents from the
/// current model — sharp *or* flat — is treated as mislocated and dropped
/// before refitting. A clean partial sits within a couple of cents; a bass
/// partial the `B = 0` search snapped onto the wrong peak (or an octave-error /
/// cross-talk peak) is off by tens to hundreds of cents, so this threshold
/// separates them cleanly without discarding honest noise.
const OUTLIER_CENTS: f32 = 25.0;

/// Highest partial number used to *seed* the robust fit. Low-order partials
/// have low leverage in the linearized `(n^2, (f_n/n)^2)` fit, so a single
/// mislocated high partial — however sharp — cannot rotate the seed line. The
/// seed anchors a trustworthy `(f0, B)` that every partial is then vetted
/// against, before the final refit sharpens `B` on the clean survivors.
const SEED_MAX_ORDER: f64 = 3.0;

/// Fewest notes with a usable `B` fit needed to define a per-piano curve.
/// Below this (a legacy profile with no partials, or one where nothing fit)
/// [`stretch_from_profile`] errors so the caller can fall back to the
/// population-average Railsback curve.
const MIN_FITTED_NOTES: usize = 3;

/// Gaussian smoothing bandwidth (in semitones) for `log(B)` across the
/// keyboard. Wide enough to reject per-note fit noise, narrow enough that the
/// bass-bridge break stays a break rather than being averaged into the tenor.
const SMOOTH_SIGMA_SEMITONES: f64 = 4.0;

/// Floor applied to `B` before taking its logarithm, so a note that fits an
/// essentially harmonic `B ~= 0` can't produce `ln(0) = -inf`.
const B_FLOOR: f64 = 1e-6;

/// Coincident partial pairs used to set each octave's width, as
/// `(j, weight)` where the pair is partial `2j` of the lower note against
/// partial `j` of the upper (j=1 -> 2:1, j=2 -> 4:2, j=3 -> 6:3). Lower pairs
/// beat more audibly and are measured more reliably, so they carry more
/// weight; the higher pairs pull the octave wider the way a tuner hears it in
/// the bass.
const OCTAVE_PAIR_WEIGHTS: [(f64, f64); 3] = [(1.0, 1.0), (2.0, 0.5), (3.0, 0.25)];

/// A fitted inharmonicity model for a single note.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NoteFit {
    /// Fitted fundamental frequency in Hz.
    pub f0: f32,
    /// Fitted inharmonicity coefficient `B` (clamped `>= 0`: stiffness only
    /// ever stretches partials sharp).
    pub b: f32,
}

/// Robustly fit `(f0, B)` for one note from its measured partials via the
/// linearization `(f_n / n)^2 = f0^2 + (f0^2 * B) * n^2` — an exact algebraic
/// rearrangement of `f_n = n*f0*sqrt(1+B*n^2)`.
///
/// The fit is robust to the mislocated high-order partials the bass `B = 0`
/// search can leave in a profile (issue #22) *symmetrically* — a sharp
/// cross-talk / octave-error peak is handled just like a flat harmonic-grid
/// snap — in three principled stages, all amplitude-weighted:
///
/// 1. **Seed from the low-order partials** (`n <= `[`SEED_MAX_ORDER`]). These
///    anchor `(f0, B)` with low leverage, so no single mislocated *high*
///    partial can rotate the seed line toward itself.
/// 2. **Reject against the seed, in either direction.** Any partial landing
///    more than [`OUTLIER_CENTS`] from the seed prediction — sharp or flat — is
///    dropped. This is a one-shot Huber-style vet against a trustworthy anchor,
///    not the old "chase the worst residual" loop that a high-leverage sharp
///    outlier could invert into trimming the honest low partials.
/// 3. **Refit on the clean survivors.** The high-order clean partials, where
///    `B`'s signature is strongest, now sharpen the estimate instead of a
///    mislocated one corrupting it.
///
/// [`MIN_PARTIALS_AFTER_TRIM`] spread is preserved: if rejection would leave too
/// few points, the closest-fitting partials are kept so `B` stays pinned by
/// real data.
///
/// Returns `None` when fewer than [`MIN_PARTIALS_FOR_FIT`] usable partials are
/// present or the fit is degenerate/unphysical.
pub fn fit_note_inharmonicity(partials: &[Partial]) -> Option<NoteFit> {
    let pts: Vec<(f64, f64, f64)> = partials
        .iter()
        .filter(|p| p.n >= 1 && p.freq_hz > 0.0 && p.amplitude > 0.0)
        .map(|p| (f64::from(p.n), f64::from(p.freq_hz), f64::from(p.amplitude)))
        .collect();

    if pts.len() < MIN_PARTIALS_FOR_FIT {
        return None;
    }

    // Stage 1: seed from the lowest-order partials only. Prefer those with
    // `n <= SEED_MAX_ORDER`; if too few carry that low, fall back to the
    // lowest-order partials available (never fewer than MIN_PARTIALS_FOR_FIT).
    let mut ordered = pts.clone();
    ordered.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(Ordering::Equal));
    let low_count = ordered
        .iter()
        .filter(|&&(n, _, _)| n <= SEED_MAX_ORDER)
        .count();
    let seed_count = low_count.clamp(MIN_PARTIALS_FOR_FIT, ordered.len());
    let (seed_f0, seed_b) = model_from(&ordered[..seed_count])?;

    // Stage 2: reject every partial more than OUTLIER_CENTS from the seed
    // prediction, in EITHER direction (the residual is an absolute value).
    let mut survivors: Vec<(f64, f64, f64)> = pts
        .iter()
        .copied()
        .filter(|&(n, freq, _)| {
            residual_cents(seed_f0, seed_b, n, freq) <= f64::from(OUTLIER_CENTS)
        })
        .collect();

    // Keep enough spread that B stays pinned by real data: if rejection left
    // too few survivors, fall back to the closest-fitting partials up to the
    // guard floor (these include the survivors).
    let keep = MIN_PARTIALS_AFTER_TRIM.min(pts.len());
    if survivors.len() < keep {
        let mut by_fit = pts.clone();
        by_fit.sort_by(|&(na, fa, _), &(nb, fb, _)| {
            residual_cents(seed_f0, seed_b, na, fa)
                .partial_cmp(&residual_cents(seed_f0, seed_b, nb, fb))
                .unwrap_or(Ordering::Equal)
        });
        by_fit.truncate(keep);
        survivors = by_fit;
    }

    // Stage 3: refit on the clean survivors for the final, sharpened B.
    let (f0, b) = model_from(&survivors)?;
    Some(NoteFit {
        f0: f0 as f32,
        b: b as f32,
    })
}

/// Solve the amplitude-weighted linear model for `(f0, B)`, returning `None`
/// when the normal equations are singular or the result is unphysical
/// (`f0^2 <= 0`). `B` is clamped `>= 0` (stiffness only stretches sharp).
fn model_from(pts: &[(f64, f64, f64)]) -> Option<(f64, f64)> {
    let (f0_sq, slope) = weighted_line_fit(pts)?;
    if !f0_sq.is_finite() || f0_sq <= 0.0 || !slope.is_finite() {
        return None;
    }
    let f0 = f0_sq.sqrt();
    let b = (slope / f0_sq).max(0.0);
    Some((f0, b))
}

/// Absolute cents between an observed partial frequency and the stiff-string
/// model's prediction for partial `n` at `(f0, b)`.
fn residual_cents(f0: f64, b: f64, n: f64, freq: f64) -> f64 {
    let predicted = n * f0 * (1.0 + b * n * n).sqrt();
    (1200.0 * (freq / predicted).log2()).abs()
}

/// Amplitude-weighted least-squares line fit `y = intercept + slope * x` over
/// the linearized partials (`x = n^2`, `y = (f_n / n)^2`, `w = amplitude`).
/// Returns `(intercept, slope)` = `(f0^2, f0^2 * B)`, or `None` when the
/// normal equations are singular (all partials share one `n`).
fn weighted_line_fit(pts: &[(f64, f64, f64)]) -> Option<(f64, f64)> {
    let (mut sw, mut swx, mut swy, mut swxx, mut swxy) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for &(n, freq, amp) in pts {
        let x = n * n;
        let y = (freq / n).powi(2);
        sw += amp;
        swx += amp * x;
        swy += amp * y;
        swxx += amp * x * x;
        swxy += amp * x * y;
    }
    let denom = sw * swxx - swx * swx;
    if denom.abs() < 1e-12 {
        return None;
    }
    let slope = (sw * swxy - swx * swy) / denom;
    let intercept = (swy - slope * swx) / sw;
    Some((intercept, slope))
}

/// Build the 88 per-key stretch offsets (in cents) for a profile, fitting `B`
/// per note, smoothing `log(B)` across the keyboard, and integrating the
/// octave-coincidence widening outward from A4.
///
/// Errors when the profile carries too few notes with usable partials
/// ([`MIN_FITTED_NOTES`]) to define a curve — the caller falls back to the
/// Railsback default (legacy profiles with no partials land here).
pub fn stretch_from_profile(profile: &PianoProfile) -> Result<[f32; NOTE_COUNT]> {
    let mut measured: Vec<(usize, f32)> = Vec::new();
    for (idx, slot) in profile.notes.iter().enumerate().take(NOTE_COUNT) {
        let Some(note) = slot.as_ref() else { continue };
        if note.partials.is_empty() {
            continue;
        }
        if let Some(fit) = fit_note_inharmonicity(&note.partials) {
            if fit.b.is_finite() && fit.b > 0.0 {
                measured.push((idx, fit.b));
            }
        }
    }

    if measured.len() < MIN_FITTED_NOTES {
        return Err(anyhow!(
            "profile has too few notes with usable partials ({} < {}) to fit a per-piano stretch curve",
            measured.len(),
            MIN_FITTED_NOTES
        ));
    }

    let b = smooth_log_b(&measured)
        .ok_or_else(|| anyhow!("could not smooth inharmonicity across the keyboard"))?;
    Ok(stretch_offsets_from_b(&b))
}

/// Smooth the measured per-note `B` values into a `B` for every one of the 88
/// keys, working in `log(B)` space with a Gaussian kernel of
/// [`SMOOTH_SIGMA_SEMITONES`]. `measured` is `(key index, B)`; keys with no
/// measurement nearby fall back to the nearest measured value. Returns `None`
/// only for an empty input.
fn smooth_log_b(measured: &[(usize, f32)]) -> Option<[f32; NOTE_COUNT]> {
    if measured.is_empty() {
        return None;
    }

    let mut out = [0.0f32; NOTE_COUNT];
    for (i, slot) in out.iter_mut().enumerate() {
        let mut wsum = 0.0f64;
        let mut lnsum = 0.0f64;
        for &(idx, b) in measured {
            let d = i as f64 - idx as f64;
            let w = (-0.5 * (d / SMOOTH_SIGMA_SEMITONES).powi(2)).exp();
            wsum += w;
            lnsum += w * f64::from(b).max(B_FLOOR).ln();
        }
        let ln_b = if wsum > 1e-12 {
            lnsum / wsum
        } else {
            let nearest = measured
                .iter()
                .min_by_key(|(idx, _)| (*idx as i64 - i as i64).abs())
                .expect("measured is non-empty");
            f64::from(nearest.1).max(B_FLOOR).ln()
        };
        *slot = ln_b.exp() as f32;
    }
    Some(out)
}

/// `B` at a keyboard index, extrapolated above the top key by continuing the
/// top-octave `log(B)` slope. Needed because the upward octave step at the
/// highest keys reaches partners past C8, and treble `B` keeps climbing there.
fn b_at(b: &[f32; NOTE_COUNT], idx: i32) -> f32 {
    if idx < 0 {
        return b[0];
    }
    let i = idx as usize;
    if i < NOTE_COUNT {
        return b[i];
    }
    let top = NOTE_COUNT - 1; // 87
    let reference = top - 12; // 75
    let ln_top = f64::from(b[top]).max(B_FLOOR).ln();
    let ln_ref = f64::from(b[reference]).max(B_FLOOR).ln();
    let slope = (ln_top - ln_ref) / 12.0;
    (ln_top + slope * (i - top) as f64).exp() as f32
}

/// Cents by which the octave from a note with `b_lower` to the note an octave
/// above (`b_upper`) must be widened past a pure 2:1 to still the beats of its
/// coincident partial pairs.
///
/// For pair `j` the beatless ratio `f_upper / f_lower` that makes partial `2j`
/// of the lower note coincide with partial `j` of the upper is
/// `2j*sqrt(1+b_lower*(2j)^2) / (j*sqrt(1+b_upper*j^2))`. The pairs disagree
/// (all pull wider, by different amounts), so the tuned ratio is their
/// weighted mean — the compromise that minimizes the weighted partial-beat
/// residual. The widening is `1200 * log2(ratio / 2)`.
fn octave_widening_cents(b_lower: f32, b_upper: f32) -> f32 {
    let bl = f64::from(b_lower);
    let bu = f64::from(b_upper);
    let (mut num, mut den) = (0.0f64, 0.0f64);
    for (j, w) in OCTAVE_PAIR_WEIGHTS {
        let lower_partial = 2.0 * j * (1.0 + bl * (2.0 * j) * (2.0 * j)).sqrt();
        let upper_partial = j * (1.0 + bu * j * j).sqrt();
        num += w * (lower_partial / upper_partial);
        den += w;
    }
    let ratio = num / den;
    (1200.0 * (ratio / 2.0).log2()) as f32
}

/// Integrate the octave-coincidence widening into 88 per-key stretch offsets
/// (cents from equal temperament), anchored at A4 (offset 0) and accumulated
/// outward. The local per-semitone slope is the octave widening at that key
/// spread over its 12 semitones, so the curve stays smooth and every pitch
/// class — not just A — gets an offset.
fn stretch_offsets_from_b(b: &[f32; NOTE_COUNT]) -> [f32; NOTE_COUNT] {
    let rate = |j: i32| octave_widening_cents(b_at(b, j), b_at(b, j + 12)) / 12.0;

    let mut offsets = [0.0f32; NOTE_COUNT];
    for i in (A4_INDEX + 1)..NOTE_COUNT {
        offsets[i] = offsets[i - 1] + rate(i as i32 - 1);
    }
    for i in (0..A4_INDEX).rev() {
        offsets[i] = offsets[i + 1] - rate(i as i32);
    }
    offsets
}

/// Highest key whose measured `B` the register model trusts (C7, index 75).
/// Above it a profile's partials are too few and too weak to fit `B`
/// (often two partials, the second above 4 kHz), so the model extrapolates
/// the treble trend instead.
const REGISTER_TOP_INDEX: usize = 75;
/// Fewest notes with a usable `B` the register model needs.
const REGISTER_MIN_NOTES: usize = 12;
/// Fewest of those on each side of the bass-bridge break.
const REGISTER_MIN_PER_SIDE: usize = 4;
/// Break positions searched for the two-line `ln B` fit, as key indices
/// (C2..B3: MIDI 36..59), where the wound bass strings end on most pianos.
const REGISTER_BREAK_RANGE: std::ops::RangeInclusive<usize> = 15..=38;
/// Weight cap per note (its partial count, capped here), so one note with
/// many partials can't dominate the `B` trend.
const REGISTER_MAX_NOTE_WEIGHT: f64 = 6.0;
/// Octave pairs `(j, a, b)` for the register-weighted octave: pair `j` is
/// partial `2j` of the lower note against partial `j` of the upper; its
/// weight is the softmax of `a + b * t` over the four pairs, `t` being the
/// lower note's distance from A4 in octaves (2:1 is the reference, logit 0).
///
/// Fitted (28 Nov 2026, field test) so the resulting curve follows a
/// commercial tuner's computed curve for one upright piano from that
/// piano's measured `B` alone: RMS 1.2 c, worst 4.3 c (A0), and 1.3 c with a
/// second profile of the same piano. The weights come out smooth and as
/// tuners describe it: 8:4 octaves in the low bass, 4:2 through the middle,
/// 2:1 in the treble. One piano only: the fit says nothing yet about others.
const REGISTER_PAIRS: OctaveBlend = [
    (1.0, 0.0, 0.0),
    (2.0, 1.654_724_482_720_594, -1.989_499_434_172_334),
    (3.0, -3.871_282_420_114_681, 0.862_501_438_885_910),
    (4.0, -0.740_139_789_027_818, -3.0),
];

/// A register-weighted octave rule: four `(j, a, b)` pairs, as described
/// at [`REGISTER_PAIRS`].
pub type OctaveBlend = [(f64, f64, f64); 4];

/// The octave rule behind `--stretch wide`, same form as
/// [`REGISTER_PAIRS`]. Fitted (28 Nov 2026, field test) to a technician's
/// tuning of one upright, read two years after it was done (smoothed note
/// to note, so single strings that drifted don't count), from that piano's
/// measured `B`: RMS 2.4 c, 1.9 c without the bottom three keys (A0 sits
/// 12 c below the rule: tuned lower by ear, or drifted). The rule keeps
/// 8:4 octaves from the bass up to about C4 (still more than half at C4),
/// then moves to 2:1 through the treble with some 6:3 at the top: a wider
/// stretch than [`REGISTER_PAIRS`], deeper bass and tenor, a little higher
/// treble. One tuning of one piano: drift since cannot be separated out.
const WIDE_PAIRS: OctaveBlend = [
    (1.0, 0.0, 0.0),
    (2.0, -0.957_854_663_091_478, -2.452_424_708_590_882),
    (3.0, -4.661_832_709_920_165, 1.515_994_720_272_498),
    (4.0, -0.761_655_009_020_001, -2.999_984_201_286_492),
];

/// Two straight lines in `ln B` meeting at a break: `B` falls gently down
/// into the bass strings and climbs steeply up the treble. Fitted robustly
/// (Tukey-weighted), with the break placed where the fit is best.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HingeB {
    /// Key index of the break.
    pub break_index: usize,
    /// `ln B` at the break.
    pub ln_b_at_break: f64,
    /// `ln B` per semitone below the break.
    pub slope_below: f64,
    /// `ln B` per semitone above the break.
    pub slope_above: f64,
}

/// Steepest climb of `ln B` per semitone used past C7, where nothing is
/// measured. At `ln 4 / 12` (≈ 0.116), `B` quadruples every octave and
/// partial 2 of a note climbs exactly as fast as partial 1 an octave up,
/// so a 2:1 octave needs no widening; past it the model narrows octaves,
/// which no piano does. Real trebles climb more slowly (about 0.09 on the
/// upright this was fitted on); a fit steeper than this cap, carried 2
/// octaves past its data, turned the top octave into nonsense (C8 from
/// +68 to -274 c as the slope went from 0.09 to 0.14).
pub const MAX_EXTRAPOLATED_B_SLOPE: f64 = 0.10;

impl HingeB {
    /// `B` at a key index, from the two fitted lines; any index, including
    /// past C8.
    pub fn b_at(&self, index: f64) -> f64 {
        let d = index - self.break_index as f64;
        (self.ln_b_at_break + self.slope_below * d.min(0.0) + self.slope_above * d.max(0.0)).exp()
    }

    /// `B` for the stretch: [`Self::b_at`] up to C7, the top of the fitted
    /// data; past it, climbing no faster than [`MAX_EXTRAPOLATED_B_SLOPE`].
    pub fn b_for_stretch(&self, index: f64) -> f64 {
        let top = REGISTER_TOP_INDEX as f64;
        if index <= top {
            return self.b_at(index);
        }
        let slope = self.slope_above.min(MAX_EXTRAPOLATED_B_SLOPE);
        (self.b_at(top).ln() + slope * (index - top)).exp()
    }
}

/// Fit [`HingeB`] to per-note `(key index, B, partial count)` measurements.
/// `None` when the points can't pin both lines.
pub fn fit_hinge_b(measured: &[(usize, f64, usize)]) -> Option<HingeB> {
    let pts: Vec<(f64, f64, f64)> = measured
        .iter()
        .filter(|&&(_, b, _)| b.is_finite() && b > 0.0)
        .map(|&(i, b, n)| (i as f64, b.ln(), (n as f64).min(REGISTER_MAX_NOTE_WEIGHT)))
        .collect();
    let mut best: Option<(f64, HingeB)> = None;
    for brk in REGISTER_BREAK_RANGE {
        let below = pts.iter().filter(|p| p.0 < brk as f64).count();
        let above = pts.iter().filter(|p| p.0 > brk as f64).count();
        if below < REGISTER_MIN_PER_SIDE || above < REGISTER_MIN_PER_SIDE {
            continue;
        }
        let row = |x: f64| {
            let d = x - brk as f64;
            [1.0, d.min(0.0), d.max(0.0)]
        };
        let mut w: Vec<f64> = pts.iter().map(|p| p.2).collect();
        let mut coef = [0.0; 3];
        let mut resid = vec![0.0; pts.len()];
        let mut ok = true;
        for _ in 0..5 {
            let Some(c) = weighted_lstsq3(&pts, &w, row) else {
                ok = false;
                break;
            };
            coef = c;
            for (r, p) in resid.iter_mut().zip(&pts) {
                let x = row(p.0);
                *r = p.1 - (c[0] * x[0] + c[1] * x[1] + c[2] * x[2]);
            }
            let scale = median_abs(&resid) * 1.4826 + 1e-6;
            for ((wi, r), p) in w.iter_mut().zip(&resid).zip(&pts) {
                let u = (1.0 - (r / (4.0 * scale)).powi(2)).clamp(0.0, 1.0);
                *wi = p.2 * u * u;
            }
        }
        if !ok {
            continue;
        }
        let cost: f64 = w.iter().zip(&resid).map(|(wi, r)| wi * r * r).sum();
        let hinge = HingeB {
            break_index: brk,
            ln_b_at_break: coef[0],
            slope_below: coef[1],
            slope_above: coef[2],
        };
        if best.as_ref().is_none_or(|(c, _)| cost < *c) {
            best = Some((cost, hinge));
        }
    }
    best.map(|(_, h)| h)
}

/// Weighted least squares for three coefficients, by the normal equations.
fn weighted_lstsq3(
    pts: &[(f64, f64, f64)],
    w: &[f64],
    row: impl Fn(f64) -> [f64; 3],
) -> Option<[f64; 3]> {
    let mut a = [[0.0f64; 3]; 3];
    let mut v = [0.0f64; 3];
    for (p, &wi) in pts.iter().zip(w) {
        let x = row(p.0);
        for r in 0..3 {
            v[r] += wi * x[r] * p.1;
            for c in 0..3 {
                a[r][c] += wi * x[r] * x[c];
            }
        }
    }
    solve3(a, v)
}

/// Solve a 3x3 linear system by Gaussian elimination with partial pivoting.
fn solve3(mut a: [[f64; 3]; 3], mut v: [f64; 3]) -> Option<[f64; 3]> {
    for col in 0..3 {
        let pivot = (col..3).max_by(|&i, &j| {
            a[i][col]
                .abs()
                .partial_cmp(&a[j][col].abs())
                .unwrap_or(Ordering::Equal)
        })?;
        if a[pivot][col].abs() < 1e-12 {
            return None;
        }
        a.swap(col, pivot);
        v.swap(col, pivot);
        for r in (col + 1)..3 {
            let f = a[r][col] / a[col][col];
            for c in col..3 {
                a[r][c] -= f * a[col][c];
            }
            v[r] -= f * v[col];
        }
    }
    let mut x = [0.0; 3];
    for r in (0..3).rev() {
        let s: f64 = ((r + 1)..3).map(|c| a[r][c] * x[c]).sum();
        x[r] = (v[r] - s) / a[r][r];
    }
    Some(x)
}

fn median_abs(values: &[f64]) -> f64 {
    let mut v: Vec<f64> = values.iter().map(|x| x.abs()).collect();
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Ordering::Equal));
    let m = v.len() / 2;
    if v.len().is_multiple_of(2) {
        0.5 * (v[m - 1] + v[m])
    } else {
        v[m]
    }
}

/// Pair weights of an [`OctaveBlend`] for the octave whose lower note is at
/// `index`.
fn blend_pair_weights(blend: &OctaveBlend, index: usize) -> [f64; 4] {
    let t = (index as f64 - A4_INDEX as f64) / 12.0;
    let logits = blend.map(|(_, a, b)| a + b * t);
    let top = logits.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    let e = logits.map(|z| (z - top).exp());
    let sum: f64 = e.iter().sum();
    e.map(|x| x / sum)
}

/// Widening (cents past a pure 2:1) of the octave from `index` to
/// `index + 12`, with register-dependent pair weights.
///
/// Never negative: stiffness only widens octaves. A narrower result can only
/// come from an unphysical `B`, and would bend the curve back on itself.
fn blend_octave_widening_cents(blend: &OctaveBlend, hinge: &HingeB, index: usize) -> f64 {
    let bl = hinge.b_for_stretch(index as f64);
    let bu = hinge.b_for_stretch(index as f64 + 12.0);
    let weights = blend_pair_weights(blend, index);
    let (mut num, mut den) = (0.0, 0.0);
    for ((j, _, _), w) in blend.iter().zip(weights) {
        let lower = 2.0 * j * (1.0 + bl * (2.0 * j) * (2.0 * j)).sqrt();
        let upper = j * (1.0 + bu * j * j).sqrt();
        num += w * lower / upper;
        den += w;
    }
    (1200.0 * (num / den / 2.0).log2()).max(0.0)
}

/// 88 stretch offsets from a [`HingeB`], with register-weighted octaves,
/// anchored at A4 and integrated outward like [`stretch_offsets_from_b`].
pub fn register_offsets_from_hinge(hinge: &HingeB) -> [f32; NOTE_COUNT] {
    blend_offsets_from_hinge(&REGISTER_PAIRS, hinge)
}

/// 88 stretch offsets from a [`HingeB`] under the `--stretch wide` rule
/// ([`WIDE_PAIRS`]).
pub fn wide_offsets_from_hinge(hinge: &HingeB) -> [f32; NOTE_COUNT] {
    blend_offsets_from_hinge(&WIDE_PAIRS, hinge)
}

fn blend_offsets_from_hinge(blend: &OctaveBlend, hinge: &HingeB) -> [f32; NOTE_COUNT] {
    let rate = |i: usize| blend_octave_widening_cents(blend, hinge, i) / 12.0;
    let mut offsets = [0.0f64; NOTE_COUNT];
    for i in (A4_INDEX + 1)..NOTE_COUNT {
        offsets[i] = offsets[i - 1] + rate(i - 1);
    }
    for i in (0..A4_INDEX).rev() {
        offsets[i] = offsets[i + 1] - rate(i);
    }
    offsets.map(|o| o as f32)
}

/// Register-weighted stretch for a profile (`--stretch register`): fit `B`
/// per note up to C7, model `ln B` as two lines with a break, and set each
/// octave's width from coincident partials weighted by register (8:4 in the
/// low bass, 4:2 in the middle, 2:1 in the treble; see [`REGISTER_PAIRS`]).
///
/// Errors when the profile has too few usable notes, or too few on either
/// side of the break; the caller falls back to Railsback.
pub fn register_stretch_from_profile(profile: &PianoProfile) -> Result<[f32; NOTE_COUNT]> {
    let offsets = register_offsets_from_hinge(&profile_hinge_b(profile)?);
    check_plausible_stretch(&offsets)?;
    Ok(offsets)
}

/// Lowest A0 offset accepted from a fitted curve, in cents. Generous: the
/// deepest bass seen on the upright this was fitted on is about -56 c (a
/// technician's tuning), PianoMeter's about -35 c.
pub const PLAUSIBLE_A0_MIN_CENTS: f32 = -70.0;
/// Highest C8 offset accepted from a fitted curve, in cents (that upright:
/// about +40 c for `register`, +60 c for `wide`).
pub const PLAUSIBLE_C8_MAX_CENTS: f32 = 70.0;

/// Refuse a fitted curve no real piano would want, before anyone turns a
/// pin to it. A bad profile (a string left unmuted, the previous key still
/// ringing, noise) can push `B` far off; integrated over four octaves, that
/// shows up at the ends, where a target 100 c above the string means a
/// treble string raised a semitone and likely broken. Checks: the curve
/// never steps down from one key to the next, A0 sits no lower than
/// [`PLAUSIBLE_A0_MIN_CENTS`], C8 no higher than [`PLAUSIBLE_C8_MAX_CENTS`].
pub fn check_plausible_stretch(offsets: &[f32; NOTE_COUNT]) -> Result<()> {
    if let Some(i) = (1..NOTE_COUNT).find(|&i| offsets[i] < offsets[i - 1] - 0.01) {
        return Err(anyhow!(
            "fitted curve goes down at key {} ({:+.1} c after {:+.1} c): check the profile",
            i + 1,
            offsets[i],
            offsets[i - 1]
        ));
    }
    let (a0, c8) = (offsets[0], offsets[NOTE_COUNT - 1]);
    if a0 < PLAUSIBLE_A0_MIN_CENTS {
        return Err(anyhow!(
            "fitted curve puts A0 at {:+.0} c (limit {:+.0}): re-profile, one string per note",
            a0,
            PLAUSIBLE_A0_MIN_CENTS
        ));
    }
    if c8 > PLAUSIBLE_C8_MAX_CENTS {
        return Err(anyhow!(
            "fitted curve puts C8 at {:+.0} c (limit {:+.0}): re-profile, one string per note",
            c8,
            PLAUSIBLE_C8_MAX_CENTS
        ));
    }
    Ok(())
}

/// Wide stretch for a profile (`--stretch wide`): as
/// [`register_stretch_from_profile`], with the [`WIDE_PAIRS`] rule.
pub fn wide_stretch_from_profile(profile: &PianoProfile) -> Result<[f32; NOTE_COUNT]> {
    let offsets = wide_offsets_from_hinge(&profile_hinge_b(profile)?);
    check_plausible_stretch(&offsets)?;
    Ok(offsets)
}

/// Fit `B` per note up to C7 and model it as a [`HingeB`], for the
/// register-weighted modes.
fn profile_hinge_b(profile: &PianoProfile) -> Result<HingeB> {
    let mut measured = Vec::new();
    for (idx, slot) in profile
        .notes
        .iter()
        .enumerate()
        .take(REGISTER_TOP_INDEX + 1)
    {
        let Some(note) = slot.as_ref() else { continue };
        if let Some(fit) = fit_note_inharmonicity(&note.partials) {
            if fit.b.is_finite() && fit.b > 0.0 {
                measured.push((idx, f64::from(fit.b), note.partials.len()));
            }
        }
    }
    if measured.len() < REGISTER_MIN_NOTES {
        return Err(anyhow!(
            "profile has too few notes with usable partials up to C7 ({} < {}) for a register-weighted stretch",
            measured.len(),
            REGISTER_MIN_NOTES
        ));
    }
    fit_hinge_b(&measured).ok_or_else(|| {
        anyhow!("profile does not cover both the bass and the treble well enough to model inharmonicity")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Synthesize the partial stack of a stiff string with known `(f0, B)`.
    fn inharmonic_partials(f0: f32, b: f32, spec: &[(u16, f32)]) -> Vec<Partial> {
        spec.iter()
            .map(|&(n, amplitude)| {
                let nf = n as f32;
                Partial {
                    n,
                    freq_hz: nf * f0 * (1.0 + b * nf * nf).sqrt(),
                    amplitude,
                }
            })
            .collect()
    }

    fn cents(measured: f32, reference: f32) -> f32 {
        1200.0 * (measured / reference).log2()
    }

    #[test]
    fn fit_recovers_known_b() {
        let f0 = 110.0; // A2
        let b = 0.0008;
        let partials = inharmonic_partials(
            f0,
            b,
            &[(1, 1.0), (2, 0.7), (3, 0.5), (4, 0.4), (5, 0.3), (6, 0.2)],
        );

        let fit = fit_note_inharmonicity(&partials).expect("well-posed fit");
        assert!(cents(fit.f0, f0).abs() < 1.0, "f0 fit {} vs {}", fit.f0, f0);
        assert!((fit.b - b).abs() < 5e-5, "B fit {} vs true {}", fit.b, b);
    }

    #[test]
    fn fit_is_robust_to_mislocated_high_partials() {
        // A0-like: strong low overtones from a stiff string, but the two
        // highest-order "partials" are mislocated onto the harmonic (B = 0)
        // grid the bass search used — flat of where a B = 0.008 string
        // actually puts them. A naive least-squares over all seven would be
        // dragged toward a much smaller B; the robust fit must trim them.
        let f0 = 27.5;
        let b = 0.008;
        let mut partials =
            inharmonic_partials(f0, b, &[(1, 0.1), (2, 1.0), (3, 0.9), (4, 0.7), (5, 0.5)]);
        // Bad high-order partials placed at the *harmonic* positions n*f0.
        partials.push(Partial {
            n: 6,
            freq_hz: 6.0 * f0,
            amplitude: 0.4,
        });
        partials.push(Partial {
            n: 7,
            freq_hz: 7.0 * f0,
            amplitude: 0.3,
        });

        let fit = fit_note_inharmonicity(&partials).expect("robust fit");
        assert!(
            (fit.b - b).abs() < 1.5e-3,
            "robust B fit {} should stay near true {} despite bad partials",
            fit.b,
            b
        );
        assert!(cents(fit.f0, f0).abs() < 5.0, "f0 fit {} vs {}", fit.f0, f0);

        // Guard the guard: the naive fit over the raw list really is corrupted,
        // so the robustness above is doing work.
        let pts: Vec<(f64, f64, f64)> = partials
            .iter()
            .map(|p| (f64::from(p.n), f64::from(p.freq_hz), f64::from(p.amplitude)))
            .collect();
        let (f0_sq, slope) = weighted_line_fit(&pts).expect("naive fit");
        let naive_b = (slope / f0_sq) as f32;
        assert!(
            (naive_b - b).abs() > 1.5e-3,
            "naive fit B {} should be visibly corrupted (else the test proves nothing)",
            naive_b
        );
    }

    #[test]
    fn fit_is_robust_to_sharp_mislocated_high_partial() {
        // A stiff bass string with a modest, well-defined B. One high-order
        // partial is mislocated ~150 cents SHARP — an octave-error / cross-talk
        // peak the B=0 harmonic search can latch onto — and it carries real
        // amplitude. A high-order point has high leverage in the linearized
        // (n^2, (f_n/n)^2) fit, so a *sharp* outlier rotates the line up,
        // inflating B and dragging f0; the old trim-the-worst rejection then
        // blames the honest low partials and trims the wrong points. The robust
        // fit must reject the sharp outlier symmetrically, not just flat ones.
        let f0 = 110.0; // A2
        let b = 0.0008;
        let mut partials = inharmonic_partials(
            f0,
            b,
            &[(1, 1.0), (2, 0.7), (3, 0.5), (4, 0.4), (5, 0.3), (6, 0.2)],
        );
        // Corrupt the highest partial: shove it 150 cents sharp, amplitude ~0.3.
        // With the old trim-the-worst rejection this rotates the line up, the
        // honest mid partials (n=3,4,5) then read as the outliers and get
        // trimmed one by one, and the fit converges on {n=1, n=2, bad n=6} with
        // B ~= 0.0066 (8x true) and f0 ~11 cents flat.
        let sharp = 2f32.powf(150.0 / 1200.0);
        let last = partials.last_mut().expect("stack is non-empty");
        last.freq_hz *= sharp;
        last.amplitude = 0.3;

        let fit = fit_note_inharmonicity(&partials).expect("robust fit");
        assert!(
            (fit.b - b).abs() < 1.5e-3,
            "robust B fit {} should stay near true {} despite the sharp outlier",
            fit.b,
            b
        );
        assert!(cents(fit.f0, f0).abs() < 5.0, "f0 fit {} vs {}", fit.f0, f0);

        // Guard the guard: the naive fit over the raw list really is corrupted
        // (B rotates high), so the robustness above is doing work.
        let pts: Vec<(f64, f64, f64)> = partials
            .iter()
            .map(|p| (f64::from(p.n), f64::from(p.freq_hz), f64::from(p.amplitude)))
            .collect();
        let (f0_sq, slope) = weighted_line_fit(&pts).expect("naive fit");
        let naive_b = (slope / f0_sq) as f32;
        assert!(
            (naive_b - b).abs() > 1.5e-3,
            "naive fit B {} should be visibly corrupted (else the test proves nothing)",
            naive_b
        );
    }

    #[test]
    fn fit_rejects_too_few_partials() {
        assert!(fit_note_inharmonicity(&[]).is_none());
        assert!(fit_note_inharmonicity(&[Partial {
            n: 2,
            freq_hz: 110.0,
            amplitude: 1.0
        }])
        .is_none());
    }

    #[test]
    fn octave_widening_is_zero_without_inharmonicity() {
        assert!(
            octave_widening_cents(0.0, 0.0).abs() < 1e-4,
            "a perfectly harmonic octave needs no widening"
        );
    }

    #[test]
    fn octave_widening_grows_with_inharmonicity() {
        let mild = octave_widening_cents(0.0003, 0.0002);
        let strong = octave_widening_cents(0.0012, 0.0006);
        assert!(mild > 0.0, "any inharmonicity widens the octave: {mild}");
        assert!(
            strong > mild,
            "more inharmonicity widens it further: {strong} vs {mild}"
        );
    }

    #[test]
    fn octave_widening_matches_independent_beatless_formula() {
        // Re-derive the weighted-mean beatless ratio straight from the
        // stiff-string partial formula (weights hardcoded as the spec) and
        // check the implementation reproduces it. If the production weights
        // ever change, this fails loudly rather than drifting silently.
        let expected = |b_l: f64, b_u: f64| -> f64 {
            let weights = [(1.0f64, 1.0f64), (2.0, 0.5), (3.0, 0.25)];
            let (mut num, mut den) = (0.0, 0.0);
            for (j, w) in weights {
                let lower = 2.0 * j * (1.0 + b_l * (2.0 * j) * (2.0 * j)).sqrt();
                let upper = j * (1.0 + b_u * j * j).sqrt();
                num += w * (lower / upper);
                den += w;
            }
            1200.0 * (num / den / 2.0).log2()
        };

        for &(b_l, b_u) in &[(0.0005, 0.0003), (0.002, 0.001), (0.0001, 0.00008)] {
            let got = octave_widening_cents(b_l as f32, b_u as f32) as f64;
            assert!(
                (got - expected(b_l, b_u)).abs() < 0.01,
                "widening({b_l},{b_u}) = {got}, expected {}",
                expected(b_l, b_u)
            );
        }
    }

    #[test]
    fn zero_inharmonicity_yields_flat_stretch() {
        let offsets = stretch_offsets_from_b(&[0.0; NOTE_COUNT]);
        for (i, &o) in offsets.iter().enumerate() {
            assert!(
                o.abs() < 1e-2,
                "key {i} offset {o} should be ~0 for a harmonic (B=0) piano"
            );
        }
    }

    /// A realistic keyboard `B`: lowest in the tenor, rising toward both ends
    /// (the classic inharmonicity valley), in grand-piano-plausible ranges.
    fn realistic_b() -> [f32; NOTE_COUNT] {
        let mut b = [0.0f32; NOTE_COUNT];
        for (i, slot) in b.iter_mut().enumerate() {
            let midi = (i + 21) as f32;
            let bass = ((69.0 - midi) / 48.0).max(0.0);
            let treble = ((midi - 69.0) / 39.0).max(0.0);
            *slot = 0.0002 + 0.0006 * bass * bass + 0.0006 * treble * treble;
        }
        b
    }

    #[test]
    fn stretch_from_realistic_b_is_monotonic_and_railsback_shaped() {
        let offsets = stretch_offsets_from_b(&realistic_b());

        // A4 is the anchor.
        assert_eq!(offsets[A4_INDEX], 0.0);

        // Monotonic non-decreasing across the whole keyboard (widening is
        // positive at every step for a physical B curve).
        for i in 1..NOTE_COUNT {
            assert!(
                offsets[i] >= offsets[i - 1] - 1e-4,
                "curve dips at key {i}: {} < {}",
                offsets[i],
                offsets[i - 1]
            );
        }

        // Bass flat, treble sharp, temperament zone near zero.
        assert!(
            offsets[0] < -2.0,
            "A0 should be clearly flat: {}",
            offsets[0]
        );
        assert!(
            offsets[NOTE_COUNT - 1] > 2.0,
            "C8 should be clearly sharp: {}",
            offsets[NOTE_COUNT - 1]
        );
        assert!(
            offsets[39].abs() < 6.0,
            "C4 should stay near the temperament zone: {}",
            offsets[39]
        );

        // Published Railsback magnitudes live in the low tens of cents at the
        // extremes; a physical fit must not blow past that.
        assert!(
            (-45.0..=-2.0).contains(&offsets[0]),
            "A0 stretch {} outside a Railsback-plausible range",
            offsets[0]
        );
        assert!(
            (2.0..=45.0).contains(&offsets[NOTE_COUNT - 1]),
            "C8 stretch {} outside a Railsback-plausible range",
            offsets[NOTE_COUNT - 1]
        );
    }

    /// A full 88-key profile whose notes carry the partial stacks of a piano
    /// with the [`realistic_b`] inharmonicity curve.
    fn profile_with_inharmonicity() -> PianoProfile {
        let mut profile = PianoProfile::new();
        let b = realistic_b();
        for (i, &b_i) in b.iter().enumerate() {
            let midi = (i + 21) as u8;
            let f0 = 440.0 * 2f32.powf((midi as f32 - 69.0) / 12.0);
            let partials = inharmonic_partials(
                f0,
                b_i,
                &[
                    (1, 1.0),
                    (2, 0.7),
                    (3, 0.5),
                    (4, 0.35),
                    (5, 0.25),
                    (6, 0.18),
                ],
            );
            profile.record_note_with_partials(midi, f0, 0.0, partials);
        }
        profile
    }

    #[test]
    fn stretch_from_profile_recovers_a_sane_curve() {
        let profile = profile_with_inharmonicity();
        let offsets = stretch_from_profile(&profile).expect("full profile fits a curve");

        assert_eq!(offsets[A4_INDEX], 0.0);
        assert!(offsets[0] < -2.0, "A0 flat: {}", offsets[0]);
        assert!(
            offsets[NOTE_COUNT - 1] > 2.0,
            "C8 sharp: {}",
            offsets[NOTE_COUNT - 1]
        );
        for i in 1..NOTE_COUNT {
            assert!(offsets[i] >= offsets[i - 1] - 1e-3, "curve dips at key {i}");
        }
    }

    #[test]
    fn stretch_from_profile_errors_without_partials() {
        // A legacy profile (measurements but no partials) can't be fit; the
        // caller must fall back to Railsback.
        let mut profile = PianoProfile::new();
        for i in 0..NOTE_COUNT {
            profile.record_note((i + 21) as u8, 440.0, 0.0);
        }
        assert!(
            stretch_from_profile(&profile).is_err(),
            "no partials -> no fit -> error (Railsback fallback)"
        );
    }

    #[test]
    fn stretch_from_profile_errors_with_too_few_fitted_notes() {
        let mut profile = PianoProfile::new();
        // Only two notes carry partials — below MIN_FITTED_NOTES.
        for midi in [33u8, 69] {
            let f0 = 440.0 * 2f32.powf((midi as f32 - 69.0) / 12.0);
            let partials = inharmonic_partials(f0, 0.0004, &[(1, 1.0), (2, 0.7), (3, 0.5)]);
            profile.record_note_with_partials(midi, f0, 0.0, partials);
        }
        assert!(stretch_from_profile(&profile).is_err());
    }

    // --- register-weighted stretch (`--stretch register`) ---

    /// Reference values from the field-test analysis script that fitted
    /// REGISTER_PAIRS, for a synthetic two-line B with its break at A3.
    fn hinge_with(slope_below: f64, slope_above: f64) -> HingeB {
        HingeB {
            break_index: 36,
            ln_b_at_break: (-8.2286f64),
            slope_below,
            slope_above,
        }
    }

    #[test]
    fn steep_treble_fit_no_longer_folds_the_top_octave() {
        // A treble slope past ln4/12 used to narrow the top octaves (C8 far
        // below C7). Capped and floored, the curve keeps climbing.
        for slope in [0.12, 0.14, 0.2] {
            let offsets = register_offsets_from_hinge(&hinge_with(-0.0135, slope));
            for i in 1..NOTE_COUNT {
                assert!(
                    offsets[i] >= offsets[i - 1] - 1e-4,
                    "slope {slope}: key {i} {} < {}",
                    offsets[i],
                    offsets[i - 1]
                );
            }
        }
    }

    #[test]
    fn slopes_under_the_cap_are_unchanged() {
        // The 27 Nov profile's fit (slope above 0.088): C8 stays where the
        // bench put it.
        let offsets = register_offsets_from_hinge(&hinge_with(-0.013_459, 0.087_885));
        assert!((offsets[87] - 41.7).abs() < 0.5, "C8 {}", offsets[87]);
        assert!((offsets[0] + 31.1).abs() < 0.5, "A0 {}", offsets[0]);
    }

    #[test]
    fn plausibility_check_accepts_this_piano_and_rejects_extremes() {
        let fine = register_offsets_from_hinge(&hinge_with(-0.013_459, 0.087_885));
        assert!(check_plausible_stretch(&fine).is_ok());
        // Bass B doubling toward A0 (bad mutes): A0 near -83 c.
        let deep = register_offsets_from_hinge(&hinge_with(-0.05, 0.087_885));
        let err = check_plausible_stretch(&deep).unwrap_err().to_string();
        assert!(err.contains("A0"), "{err}");
        // Steep treble: C8 far past +70 c.
        let sharp = register_offsets_from_hinge(&hinge_with(-0.013_459, 0.2));
        let err = check_plausible_stretch(&sharp).unwrap_err().to_string();
        assert!(err.contains("C8"), "{err}");
        // A curve that steps down is refused.
        let mut bent = fine;
        bent[60] = bent[59] - 1.0;
        let err = check_plausible_stretch(&bent).unwrap_err().to_string();
        assert!(err.contains("goes down"), "{err}");
    }

    #[test]
    fn register_offsets_match_the_fitting_script() {
        let hinge = HingeB {
            break_index: 36,
            ln_b_at_break: 3.5e-4f64.ln(),
            slope_below: -0.01,
            slope_above: 0.105,
        };
        let offsets = register_offsets_from_hinge(&hinge);
        for (midi, expected) in [
            (21, -35.3637),
            (33, -18.7932),
            (45, -6.991),
            (57, -1.3959),
            (69, 0.0),
            (81, 3.108),
            // Past C7 the slope (0.105) is capped at 0.10: values from
            // the fitting script with that cap.
            (93, 10.3353),
            (108, 47.102),
        ] {
            let got = offsets[midi - 21];
            assert!(
                (got - expected).abs() < 0.02,
                "MIDI {midi}: {got} vs {expected}"
            );
        }
    }

    #[test]
    fn hinge_fit_recovers_two_lines_and_ignores_outliers() {
        let truth = HingeB {
            break_index: 30,
            ln_b_at_break: 3.0e-4f64.ln(),
            slope_below: -0.02,
            slope_above: 0.09,
        };
        let mut measured: Vec<(usize, f64, usize)> = (0..=75)
            .step_by(2)
            .map(|i| (i, truth.b_at(i as f64), 6))
            .collect();
        // Two wild fits, as a bad strike would give.
        measured.push((41, truth.b_at(41.0) * 20.0, 6));
        measured.push((61, truth.b_at(61.0) / 30.0, 6));

        let fit = fit_hinge_b(&measured).expect("fit");
        assert_eq!(fit.break_index, 30);
        assert!(
            (fit.slope_below - truth.slope_below).abs() < 1e-3,
            "{fit:?}"
        );
        assert!(
            (fit.slope_above - truth.slope_above).abs() < 1e-3,
            "{fit:?}"
        );
        assert!((fit.b_at(87.0) / truth.b_at(87.0) - 1.0).abs() < 0.02);
    }

    #[test]
    fn register_pairs_go_from_wide_bass_octaves_to_plain_treble_ones() {
        let bass = blend_pair_weights(&REGISTER_PAIRS, 0);
        let middle = blend_pair_weights(&REGISTER_PAIRS, A4_INDEX);
        let treble = blend_pair_weights(&REGISTER_PAIRS, 75);
        assert!(bass[3] > 0.8, "A0 leans on 8:4: {bass:?}");
        assert!(middle[1] > 0.7, "A4 leans on 4:2: {middle:?}");
        assert!(treble[0] > 0.8, "C7 leans on 2:1: {treble:?}");
    }

    #[test]
    fn register_stretch_is_deeper_in_the_bass_than_profile_stretch() {
        // The same synthetic piano through both modes: the register mode
        // widens bass octaves on higher partials, so its A0 sits lower.
        let hinge = HingeB {
            break_index: 36,
            ln_b_at_break: 3.5e-4f64.ln(),
            slope_below: -0.01,
            slope_above: 0.088,
        };
        let mut profile = PianoProfile::new();
        for idx in 0..NOTE_COUNT {
            let b = hinge.b_at(idx as f64) as f32;
            let f0 = 27.5 * 2f32.powf(idx as f32 / 12.0);
            let spec: Vec<(u16, f32)> = (1..=6).map(|n| (n, 1.0 / n as f32)).collect();
            profile.record_note_with_partials(
                (idx + 21) as u8,
                f0,
                0.0,
                inharmonic_partials(f0, b, &spec),
            );
        }
        let register = register_stretch_from_profile(&profile).expect("register");
        let plain = stretch_from_profile(&profile).expect("profile");
        assert!(
            register[0] < plain[0] - 10.0,
            "A0: register {} vs profile {}",
            register[0],
            plain[0]
        );
        assert_eq!(register[A4_INDEX], 0.0);
    }

    #[test]
    fn register_stretch_needs_bass_and_treble_notes() {
        let mut profile = PianoProfile::new();
        // Only the middle of the keyboard: nothing pins the bass line.
        for idx in 40..60 {
            let f0 = 27.5 * 2f32.powf(idx as f32 / 12.0);
            let spec: Vec<(u16, f32)> = (1..=6).map(|n| (n, 1.0 / n as f32)).collect();
            profile.record_note_with_partials(
                (idx + 21) as u8,
                f0,
                0.0,
                inharmonic_partials(f0, 8e-4, &spec),
            );
        }
        assert!(register_stretch_from_profile(&profile).is_err());
    }

    // --- wide stretch (`--stretch wide`) ---

    /// Reference values from the field-test script that fitted WIDE_PAIRS,
    /// same synthetic piano as `register_offsets_match_the_fitting_script`.
    #[test]
    fn wide_offsets_match_the_fitting_script() {
        let hinge = HingeB {
            break_index: 36,
            ln_b_at_break: 3.5e-4f64.ln(),
            slope_below: -0.01,
            slope_above: 0.105,
        };
        let offsets = wide_offsets_from_hinge(&hinge);
        for (midi, expected) in [
            (21, -45.3979),
            (33, -26.8748),
            (45, -11.281),
            (57, -2.2263),
            (69, 0.0),
            (81, 2.4718),
            (93, 8.759),
            (108, 59.0509),
        ] {
            let got = offsets[midi - 21];
            assert!(
                (got - expected).abs() < 0.02,
                "MIDI {midi}: {got} vs {expected}"
            );
        }
    }

    #[test]
    fn wide_keeps_bass_octaves_wide_further_up_than_register() {
        // 8:4 still carries most of the weight at C3 and half at C4 under
        // the wide rule; the register rule has handed over to 4:2 by then.
        let c3 = 27;
        let c4 = 39;
        assert!(blend_pair_weights(&WIDE_PAIRS, c3)[3] > 0.7);
        assert!(blend_pair_weights(&WIDE_PAIRS, c4)[3] > 0.5);
        assert!(blend_pair_weights(&REGISTER_PAIRS, c4)[3] < 0.2);
        // Both hand over to 2:1 in the treble.
        assert!(blend_pair_weights(&WIDE_PAIRS, 63)[0] > 0.9);
    }

    #[test]
    fn wide_stretch_is_deeper_than_register_in_the_bass() {
        let hinge = HingeB {
            break_index: 36,
            ln_b_at_break: 3.5e-4f64.ln(),
            slope_below: -0.01,
            slope_above: 0.088,
        };
        let wide = wide_offsets_from_hinge(&hinge);
        let register = register_offsets_from_hinge(&hinge);
        for idx in [0, 12, 24] {
            assert!(
                wide[idx] < register[idx] - 3.0,
                "key {idx}: wide {} vs register {}",
                wide[idx],
                register[idx]
            );
        }
        assert_eq!(wide[A4_INDEX], 0.0);
    }
}
