//! Listening to chords as they would sound with other targets.
//!
//! Each note is its own kept take (one string), moved by a few cents by
//! resampling: every partial moves together, the timbre and the decay stay
//! the piano's. The notes of a chord are then laid together, the same way
//! for every version, so two versions differ only by where their notes are.

use crate::audio::verify::onset;

/// Where a version puts a note, in cents from the note's current target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Version {
    /// As the piano is now (the needle's last reading).
    Now,
    /// Every note on its current target.
    Current,
    /// Every note on the entropy curve.
    Entropy,
    /// As now, but one note ([`control_note`]) put out of tune on purpose:
    /// if this can't be told from [`Version::Now`], the listening can't
    /// tell the others apart either.
    Control,
}

impl Version {
    pub fn label(self) -> &'static str {
        match self {
            Version::Now => "maintenant",
            Version::Current => "cibles actuelles",
            Version::Entropy => "entropie",
            Version::Control => "témoin",
        }
    }
}

/// What is known of one note for listening.
#[derive(Debug, Clone, PartialEq)]
pub struct ListenNote {
    pub midi: u8,
    /// Where the note is now, from its current target (cents).
    pub now: f64,
    /// Where the entropy curve puts it, from its current target (cents).
    pub entropy: f64,
    /// Where the take itself is, from the current target (cents).
    pub take: f64,
}

impl ListenNote {
    /// Cents to move the take by for `version`.
    pub fn shift(&self, version: Version) -> f64 {
        let at = match version {
            Version::Now | Version::Control => self.now,
            Version::Current => 0.0,
            Version::Entropy => self.entropy,
        };
        at - self.take
    }
}

/// The note a [`Version::Control`] puts out of tune: the middle one of
/// a chord, the upper one of an interval.
pub fn control_note(notes: usize) -> usize {
    if notes < 3 {
        notes.saturating_sub(1)
    } else {
        notes / 2
    }
}

/// Cents to move each note's take by for `version`; `control` is how far
/// [`Version::Control`] puts its note out.
pub fn chord_shifts(notes: &[ListenNote], version: Version, control: f64) -> Vec<f64> {
    let odd = control_note(notes.len());
    notes
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let extra = if version == Version::Control && i == odd {
                control
            } else {
                0.0
            };
            n.shift(version) + extra
        })
        .collect()
}

/// Chords to compare, bass first: where the entropy curve differs most
/// and where it is least sure, with a middle chord where nothing changes
/// to hear what "the same" sounds like.
pub const DEFAULT_CHORDS: &[&str] = &[
    "a0-a1",
    "c1-c2",
    "c1-e1-g1",
    "c1-g1-c2-e2",
    "e1-e2",
    "f1-a1-c2",
    "g1-b1-d2",
    "a1-c#2-e2",
    "c2-e2-g2",
    "c2-e2",
    "e2-g2",
    "d2-f#2-a2",
    "c3-e3-g3",
    "c3-c4",
    "a3-c#4-e4",
    "f5-a5-c6",
    "a5-c#6-e6",
    "d6-f#6-a6",
    "a6-a7",
    "c7-e7-g7",
    "e7-a7-c8",
];

/// Windowed-sinc half length (taps on each side).
const HALF: isize = 16;

/// Fractional positions tabulated per sample in [`shift`]'s kernel.
const PHASES: usize = 1024;

/// `x` (at `from_sr`) moved up by `cents` and brought to `to_sr`, `len`
/// samples long (zeros past the end of `x`).
pub fn shift(x: &[f32], from_sr: u32, cents: f64, to_sr: u32, len: usize) -> Vec<f32> {
    let step = 2f64.powf(cents / 1200.0) * from_sr as f64 / to_sr as f64;
    // Low-pass under the lower of the two Nyquists.
    let cut = 0.97 * (1.0 / step).min(1.0);
    let taps = (2 * HALF) as usize;
    // Kernel (Blackman-windowed sinc) at PHASES + 1 fractional offsets:
    // row p holds the taps for frac = p / PHASES.
    let kernel: Vec<f32> = (0..=PHASES)
        .flat_map(|p| {
            let frac = p as f64 / PHASES as f64;
            (-HALF + 1..=HALF).map(move |j| {
                let t = j as f64 - frac;
                let sinc = if t.abs() < 1e-9 {
                    cut
                } else {
                    (std::f64::consts::PI * cut * t).sin() / (std::f64::consts::PI * t)
                };
                let u = (t + HALF as f64) / (2 * HALF) as f64;
                let w = 0.42 - 0.5 * (2.0 * std::f64::consts::PI * u).cos()
                    + 0.08 * (4.0 * std::f64::consts::PI * u).cos();
                (sinc * w) as f32
            })
        })
        .collect();
    let mut y = vec![0.0f32; len];
    for (n, out) in y.iter_mut().enumerate() {
        let pos = n as f64 * step;
        let i0 = pos.floor() as isize;
        let f = (pos - i0 as f64) * PHASES as f64;
        let p = (f as usize).min(PHASES - 1);
        let mu = (f - p as f64) as f32;
        let (k0, k1) = (
            &kernel[p * taps..(p + 1) * taps],
            &kernel[(p + 1) * taps..(p + 2) * taps],
        );
        let first = i0 - HALF + 1;
        let (mut a, mut b) = (0.0f32, 0.0f32);
        if first >= 0 && (first as usize + taps) <= x.len() {
            let xs = &x[first as usize..first as usize + taps];
            for t in 0..taps {
                a += xs[t] * k0[t];
                b += xs[t] * k1[t];
            }
        } else {
            for t in 0..taps {
                let i = first + t as isize;
                if i >= 0 && (i as usize) < x.len() {
                    a += x[i as usize] * k0[t];
                    b += x[i as usize] * k1[t];
                }
            }
        }
        *out = a + (b - a) * mu;
    }
    y
}

/// A take from just before its strike.
pub fn from_strike(x: &[f32], sr: u32) -> &[f32] {
    let start = onset(x, sr).saturating_sub(sr as usize / 100);
    &x[start.min(x.len())..]
}

/// The notes (already shifted, at the output rate) laid together:
/// note `i` starts `i × spread` samples in (0: struck together), the
/// whole lasts `len` samples with a fade over the last `fade`.
pub fn mix(notes: &[Vec<f32>], spread: usize, len: usize, fade: usize) -> Vec<f32> {
    let mut y = vec![0.0f32; len];
    for (i, note) in notes.iter().enumerate() {
        let at = i * spread;
        for (j, v) in note.iter().enumerate() {
            if at + j >= len {
                break;
            }
            y[at + j] += v;
        }
    }
    let fade = fade.min(len);
    for (j, v) in y[len - fade..].iter_mut().enumerate() {
        *v *= 1.0 - j as f32 / fade as f32;
    }
    y
}

/// One gain for several renderings (so none is louder): their loudest
/// sample to `peak`.
pub fn common_gain(renderings: &[Vec<f32>], peak: f32) -> f32 {
    let top = renderings
        .iter()
        .flat_map(|r| r.iter())
        .fold(0.0f32, |m, v| m.max(v.abs()));
    if top > 0.0 {
        peak / top
    } else {
        1.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(f: f64, sr: u32, secs: f64) -> Vec<f32> {
        (0..(secs * sr as f64) as usize)
            .map(|i| (2.0 * std::f64::consts::PI * f * i as f64 / sr as f64).sin() as f32)
            .collect()
    }

    /// Frequency of a pure tone by counting zero crossings.
    fn freq(x: &[f32], sr: u32) -> f64 {
        let x = &x[1000..x.len() - 1000];
        let ups: Vec<f64> = x
            .windows(2)
            .enumerate()
            .filter(|(_, w)| w[0] <= 0.0 && w[1] > 0.0)
            .map(|(i, w)| i as f64 + (-w[0] / (w[1] - w[0])) as f64)
            .collect();
        (ups.len() - 1) as f64 / (ups[ups.len() - 1] - ups[0]) * sr as f64
    }

    #[test]
    fn a_shift_moves_the_pitch_by_its_cents() {
        let x = sine(440.0, 44100, 2.0);
        for cents in [-12.0, 3.0, 25.0] {
            let y = shift(&x, 44100, cents, 48000, 48000);
            let got = 1200.0 * (freq(&y, 48000) / 440.0).log2();
            assert!((got - cents).abs() < 0.05, "{cents} c gave {got} c");
        }
    }

    #[test]
    fn versions_place_the_take() {
        let n = ListenNote {
            midi: 40,
            now: -4.5,
            entropy: -2.5,
            take: -4.0,
        };
        assert!((n.shift(Version::Now) + 0.5).abs() < 1e-9);
        assert!((n.shift(Version::Current) - 4.0).abs() < 1e-9);
        assert!((n.shift(Version::Entropy) - 1.5).abs() < 1e-9);
    }

    #[test]
    fn the_control_puts_one_note_out() {
        let n = |now| ListenNote {
            midi: 48,
            now,
            entropy: 5.0,
            take: 1.0,
        };
        let chord = [n(0.0), n(2.0), n(1.0)];
        assert_eq!(
            chord_shifts(&chord, Version::Control, 8.0),
            vec![-1.0, 9.0, 0.0]
        );
        assert_eq!(
            chord_shifts(&chord, Version::Now, 8.0),
            vec![-1.0, 1.0, 0.0]
        );
        assert_eq!(control_note(2), 1);
        assert_eq!(control_note(4), 2);
    }

    #[test]
    fn the_mix_fades_out_and_one_gain_serves_all() {
        let a = vec![vec![0.5f32; 100], vec![0.5f32; 100]];
        let y = mix(&a, 10, 100, 20);
        assert_eq!(y[5], 0.5);
        assert_eq!(y[50], 1.0);
        assert!(y[99] < 0.1);
        let g = common_gain(&[y.clone(), vec![2.0]], 0.5);
        assert!((g - 0.25).abs() < 1e-6);
        assert!(DEFAULT_CHORDS
            .iter()
            .all(|c| crate::tuning::chord::Chord::parse(c).is_ok()));
    }
}
