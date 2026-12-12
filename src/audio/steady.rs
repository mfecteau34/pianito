//! Steady guided reading: a stateful layer over per-frame guided detection.
//!
//! Each guided frame reads partial 1 (spectral refinement, see
//! `PitchDetector::refine_spectral`). On a real string partial 1 is often
//! the *least* steady partial: on an upright's single string, C3-B5, it
//! wanders ±1-9 c within 0.4 s while another partial of the same note holds
//! within ±0.1-0.3 c (A4: partial 1 ±1.4 c, partial 2 ±0.1 c), coupling with
//! the soundboard being the likely cause. Longer windows don't fix that:
//! the wander is in the sound, not in the analysis. The needle trembles by
//! as much.
//!
//! [`SteadyReading`] keeps the reading on partial 1's scale (targets,
//! profiles and the stretch curve all speak partial 1) but takes its
//! frame-to-frame motion from the steadiest partials:
//!
//! - for every partial `k` in 1..=[`MAX_PARTIAL`] it learns, over the
//!   strike, the median offset between `f_k / k` and partial 1. A pin
//!   turn moves every partial together, so the offset holds while tuning;
//! - each frame, it maps every partial onto partial 1's scale with that
//!   offset and averages them, each weighted by the inverse square of its
//!   recent jitter. A wandering partial 1 then counts for little, and a
//!   steady partial 2 or 4 carries the needle.
//!
//! In C3-B4 ([`STIFFNESS_RANGE_HZ`]) the offsets of partials 2..=4 come
//! from the stiff-string model instead (a stiffness slope learned from the
//! upper partials alone), so a partial 1 that is weak or settles slowly
//! can't drag the reading off: the reading is then the model's partial 1,
//! `f0 sqrt(1 + B)`, as `truth.py`'s fit defines it.
//!
//! In the treble ([`TREBLE_FLOOR_HZ`] and up) partial 1 is the only partial
//! with real weight, so the reading is a plain rolling median over
//! [`TREBLE_MEDIAN_SPAN`] instead.
//!
//! On the 88-key single-string sweep, replayed the way the worker reads
//! (p10-p90 half-width over the steady part, before → after): A0-B2 1.1 →
//! 0.5 c, C3-B3 2.4 → 0.5 c, C4-B4 1.5 → 0.3 c, C5-B5 1.1 → 0.7 c, C6-B6
//! 1.6 → 0.5 c, C7-C8 1.7 → 1.2 c. The median reading moves 0.1-0.4 c,
//! more only where partial 1 wanders by several cents (D#3, A3), whose
//! "partial 1" is not defined any better than that.

use std::collections::VecDeque;
use std::time::Duration;

use super::spectrum::PartialAnalyzer;

/// Highest partial tracked. Partials 5+ add little: in the mid range they
/// are weak or crowded, and 1-4 already include a steady one on almost
/// every key of the sweep.
pub const MAX_PARTIAL: usize = 4;

/// From here up (C6, ET at A4 = 440), only partial 1 carries the note and
/// the reading is a rolling median of the per-frame readings.
pub const TREBLE_FLOOR_HZ: f32 = 1046.502;

/// Span of the treble rolling median. Half of it is the added lag (~0.25 s).
pub const TREBLE_MEDIAN_SPAN: Duration = Duration::from_millis(500);

/// Span over which each partial's jitter is measured.
pub const JITTER_SPAN: Duration = Duration::from_millis(500);

/// Frames closer than this to the last analyzed one return the last
/// reading unchanged. The worker reads overlapping 400 ms windows as fast as
/// it can; consecutive ones carry almost no new audio, and a fixed cadence
/// keeps the learned medians' horizon independent of CPU speed.
pub const MIN_HOP: Duration = Duration::from_millis(20);

/// Partials below this fraction of the strongest one are ignored: their
/// peak is as much noise as note.
const MIN_PARTIAL_RATIO: f32 = 0.05;

/// A partial whose `f_k / k` sits further than this from partial 1 is not
/// this note's (a neighbour, a hum): stiffness moves `f_k / k` by a few
/// cents in the range this layer serves.
const MAX_PARTIAL_OFFSET_CENTS: f32 = 30.0;

/// Offsets learned before a partial is trusted to steer the reading.
const MIN_OFFSET_SAMPLES: usize = 10;

/// Recent values a partial needs before its jitter counts (~0.2 s at
/// [`MIN_HOP`]).
const MIN_JITTER_SAMPLES: usize = 8;

/// Cap on stored offsets per partial (the median of the latest ones).
const MAX_OFFSET_SAMPLES: usize = 400;

/// How long a partial's last value keeps steering the reading after the
/// analyzer stops finding it (~3 frames at [`MIN_HOP`]). During a 20 c/s
/// pin turn that's ~1 c of lag on that partial alone.
const MAX_PARTIAL_AGE: Duration = Duration::from_millis(60);

/// Targets where partial 1 is placed by the stiff-string model from
/// partials 2..=[`MAX_PARTIAL`] instead of by its own learned offsets (C3 to
/// B4 at any usual A4). There a weak or slow-settling partial 1 can sit
/// 5-15 c off the rest of the string during the strike, and the offsets
/// learned from it then carry that error: on the field upright's D3 the
/// learned-offset needle read +1 and +15 c for strings a D3-A3 fifth put at
/// +7 and +8 c. Below C3 the upper partials are too close together for the
/// slope, and above B4 partial 1 is strong and steady (replay of the 88-key
/// sweep: worse in both).
pub const STIFFNESS_RANGE_HZ: std::ops::Range<f32> = 130.0..520.0;

/// Floor added to every partial's jitter, in cents, so a momentarily
/// perfectly still partial can't take an infinite weight.
const JITTER_FLOOR_CENTS: f32 = 0.02;

fn cents(f: f32, reference: f32) -> f32 {
    1200.0 * (f / reference).log2()
}

fn median(values: impl Iterator<Item = f32>) -> Option<f32> {
    let mut v: Vec<f32> = values.collect();
    if v.is_empty() {
        return None;
    }
    v.sort_unstable_by(f32::total_cmp);
    Some(v[v.len() / 2])
}

/// Per-partial history for one note.
#[derive(Default)]
struct PartialTrack {
    /// `(time, cents of f_k / k vs target)` within [`JITTER_SPAN`].
    recent: VecDeque<(Duration, f32)>,
    /// `f_k / k` minus partial 1, in cents, for each frame it was seen.
    offsets: VecDeque<f32>,
}

impl PartialTrack {
    fn push(&mut self, t: Duration, c: f32, offset: f32) {
        self.recent.push_back((t, c));
        self.offsets.push_back(offset);
        if self.offsets.len() > MAX_OFFSET_SAMPLES {
            self.offsets.pop_front();
        }
    }

    fn expire(&mut self, t: Duration) {
        while self
            .recent
            .front()
            .is_some_and(|&(u, _)| t.saturating_sub(u) > JITTER_SPAN)
        {
            self.recent.pop_front();
        }
    }

    /// Mean absolute deviation from the recent median, in cents. `None`
    /// until there are enough recent values to judge: one fresh value has
    /// no deviation at all, and must not take the whole weight.
    fn jitter(&self) -> Option<f32> {
        if self.recent.len() < MIN_JITTER_SAMPLES {
            return None;
        }
        let m = median(self.recent.iter().map(|&(_, c)| c))?;
        let n = self.recent.len() as f32;
        Some(self.recent.iter().map(|&(_, c)| (c - m).abs()).sum::<f32>() / n)
    }
}

/// Stateful steady-reading layer over guided detection. One per worker;
/// [`reset`](Self::reset) on silence and whenever the target changes.
pub struct SteadyReading {
    analyzer: PartialAnalyzer,
    target_hz: Option<f32>,
    tracks: Vec<PartialTrack>,
    /// Treble: `(time, reading in cents vs target)` within the median span.
    treble: VecDeque<(Duration, f32)>,
    /// Time and output of the last analyzed frame (see [`MIN_HOP`]).
    last: Option<(Duration, f32)>,
    /// Stiffness slopes, cents of `f_k / k` per unit of `k^2`, from pairs
    /// of partials 2..=MAX_PARTIAL seen in the same frame.
    slopes: VecDeque<f32>,
}

impl SteadyReading {
    /// A reading layer for audio at `sample_rate`.
    pub fn new(sample_rate: u32) -> Self {
        Self {
            analyzer: PartialAnalyzer::new(sample_rate),
            target_hz: None,
            tracks: (0..=MAX_PARTIAL).map(|_| PartialTrack::default()).collect(),
            treble: VecDeque::new(),
            last: None,
            slopes: VecDeque::new(),
        }
    }

    /// Forget everything learned (new note, or the string went quiet).
    pub fn reset(&mut self) {
        self.target_hz = None;
        for track in &mut self.tracks {
            *track = PartialTrack::default();
        }
        self.treble.clear();
        self.last = None;
        self.slopes.clear();
    }

    /// Feed one guided reading: `reading_hz` from
    /// `PitchDetector::detect_for_target(samples, target_hz)` at time `t`
    /// (any monotonic origin). Returns the steady reading, in Hz.
    ///
    /// A target different from the previous call's resets the layer first.
    pub fn push(&mut self, t: Duration, samples: &[f32], reading_hz: f32, target_hz: f32) -> f32 {
        if self.target_hz != Some(target_hz) {
            self.reset();
            self.target_hz = Some(target_hz);
        }
        if let Some((at, out)) = self.last {
            if t.saturating_sub(at) < MIN_HOP && t >= at {
                return out;
            }
        }
        let out = self.analyze(t, samples, reading_hz, target_hz);
        self.last = Some((t, out));
        out
    }

    fn analyze(&mut self, t: Duration, samples: &[f32], reading_hz: f32, target_hz: f32) -> f32 {
        let c1 = cents(reading_hz, target_hz);

        if target_hz >= TREBLE_FLOOR_HZ {
            self.treble.push_back((t, c1));
            while self
                .treble
                .front()
                .is_some_and(|&(u, _)| t.saturating_sub(u) > TREBLE_MEDIAN_SPAN)
            {
                self.treble.pop_front();
            }
            let m = median(self.treble.iter().map(|&(_, c)| c)).unwrap_or(c1);
            return target_hz * 2f32.powf(m / 1200.0);
        }

        let partials = self.analyzer.analyze(samples, reading_hz);
        let strongest = partials.iter().map(|p| p.amplitude).fold(0.0f32, f32::max);
        let mut upper: Vec<(usize, f32)> = vec![];
        for track in &mut self.tracks {
            track.expire(t);
        }
        for p in &partials {
            let k = usize::from(p.n);
            if k == 0 || k > MAX_PARTIAL || p.amplitude < MIN_PARTIAL_RATIO * strongest {
                continue;
            }
            let ck = cents(p.freq_hz / k as f32, target_hz);
            if (ck - c1).abs() > MAX_PARTIAL_OFFSET_CENTS {
                continue;
            }
            self.tracks[k].push(t, ck, ck - c1);
            upper.push((k, ck));
        }
        // Stiffness from the upper partials only: f_k / k rises as
        // B k^2 (in cents, ~866 B (k^2 - 1) above partial 1), so each pair
        // seen in the same frame gives one slope, free of partial 1.
        upper.retain(|&(k, _)| k >= 2);
        for (i, &(j, cj)) in upper.iter().enumerate() {
            for &(k, ck) in &upper[i + 1..] {
                let d = (k * k) as f32 - (j * j) as f32;
                self.slopes.push_back((ck - cj) / d);
            }
        }
        while self.slopes.len() > 3 * MAX_OFFSET_SAMPLES {
            self.slopes.pop_front();
        }
        let slope =
            if STIFFNESS_RANGE_HZ.contains(&target_hz) && self.slopes.len() >= MIN_OFFSET_SAMPLES {
                median(self.slopes.iter().copied())
            } else {
                None
            };

        let (mut sum, mut weight) = (0.0f32, 0.0f32);
        // The model needs an upper partial steering this frame; without
        // one, partial 1 alone reads as before.
        let model_ready = slope.is_some()
            && self.tracks[2..].iter().any(|tr| {
                tr.recent
                    .back()
                    .is_some_and(|&(seen, _)| t.saturating_sub(seen) <= MAX_PARTIAL_AGE)
                    && tr.jitter().is_some()
            });
        for (k, track) in self.tracks.iter().enumerate().skip(1) {
            // Partial 1's distance from the model is exactly what the
            // model is there to ignore: a steady but offset partial 1
            // would still pull the average by its weight.
            if k == 1 && model_ready {
                continue;
            }
            // Only partials seen lately steer it: a frame where the
            // analyzer misses a steady partial must not hand the needle to
            // a wandering one.
            let Some(&(seen, c)) = track.recent.back() else {
                continue;
            };
            if t.saturating_sub(seen) > MAX_PARTIAL_AGE || track.offsets.len() < MIN_OFFSET_SAMPLES
            {
                continue;
            }
            let (Some(jitter), Some(offset)) =
                (track.jitter(), median(track.offsets.iter().copied()))
            else {
                continue;
            };
            // In the stiffness range, partial k sits `slope * (k^2 - 1)`
            // above partial 1 by the stiff-string model, whatever partial 1
            // itself did during the strike.
            let offset = match slope {
                Some(b) if model_ready => b * (k * k - 1) as f32,
                _ => offset,
            };
            let w = 1.0 / (jitter + JITTER_FLOOR_CENTS).powi(2);
            sum += w * (c - offset);
            weight += w;
        }
        if weight > 0.0 {
            target_hz * 2f32.powf(sum / weight / 1200.0)
        } else {
            reading_hz
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    const SR: u32 = 48_000;

    /// A stiff string whose partial 1 wanders (a slow vibrato of `wobble`
    /// cents) while partials 2-4 hold still: the field case this layer is
    /// for. `glide` cents/s moves every partial together (a pin turn).
    fn frame(t0: f32, len: f32, f0: f32, wobble: f32, glide: f32) -> Vec<f32> {
        let b = 4e-4f32;
        let n = (len * SR as f32) as usize;
        (0..n)
            .map(|i| {
                let t = t0 + i as f32 / SR as f32;
                let g = 2f32.powf(glide * t / 1200.0);
                (1..=4)
                    .map(|k| {
                        let kf = k as f32;
                        let fk = kf * f0 * (1.0 + b * kf * kf).sqrt() * g;
                        let fk = if k == 1 {
                            fk * 2f32.powf(wobble * (TAU * 1.7 * t).sin() / 1200.0)
                        } else {
                            fk
                        };
                        (TAU * fk * t).sin() / kf
                    })
                    .sum::<f32>()
            })
            .collect()
    }

    /// Partial 1 as it sounds, wobble aside.
    fn p1(f0: f32) -> f32 {
        f0 * (1.0f32 + 4e-4).sqrt()
    }

    /// Per-frame partial 1 reading of a wobbling string, without needing
    /// the YIN path: the exact wobbling frequency at the frame's end.
    fn wobbly_reading(t: f32, f0: f32, wobble: f32) -> f32 {
        p1(f0) * 2f32.powf(wobble * (TAU * 1.7 * t).sin() / 1200.0)
    }

    #[test]
    fn steady_partials_hold_the_reading_when_partial_1_wanders() {
        let f0 = 220.0;
        let mut s = SteadyReading::new(SR);
        let mut raw = vec![];
        let mut out = vec![];
        // 25 ms hops (above MIN_HOP), 4 s of note: the learned offsets
        // settle over the first couple of wobble periods.
        for ms in (400..4000).step_by(25) {
            let t = ms as f32 / 1000.0;
            let x = frame(t - 0.4, 0.4, f0, 6.0, 0.0);
            let r = wobbly_reading(t, f0, 6.0);
            let o = s.push(Duration::from_millis(ms), &x, r, f0);
            if t > 2.0 {
                raw.push(cents(r, p1(f0)));
                out.push(cents(o, p1(f0)));
            }
        }
        let spread = |v: &[f32]| {
            v.iter().cloned().fold(f32::MIN, f32::max) - v.iter().cloned().fold(f32::MAX, f32::min)
        };
        assert!(
            spread(&raw) > 10.0,
            "test string must wander: {}",
            spread(&raw)
        );
        assert!(spread(&out) < 2.0, "steady reading spread {}", spread(&out));
        let mid = median(out.iter().copied()).unwrap();
        assert!(mid.abs() < 1.0, "steady reading centre {mid} c");
    }

    #[test]
    fn a_pin_turn_moves_the_reading_without_lag() {
        // 20 c/s glide on every partial: the offsets stay put, so the
        // reading follows the frame, not a lagging average.
        let f0 = 220.0;
        let glide = 20.0;
        let mut s = SteadyReading::new(SR);
        let mut last_err = f32::NAN;
        for ms in (400..2500).step_by(25) {
            let t = ms as f32 / 1000.0;
            let x = frame(t - 0.4, 0.4, f0, 0.0, glide);
            // What the frame's partial 1 is at the window's centre.
            let r = p1(f0) * 2f32.powf(glide * (t - 0.2) / 1200.0);
            let o = s.push(Duration::from_millis(ms), &x, r, f0);
            last_err = cents(o, r);
        }
        assert!(
            last_err.abs() < 1.0,
            "reading lags the glide by {last_err} c"
        );
    }

    /// A stiff string whose partial 1 sounds `p1_off` cents away from where
    /// the stiff-string model puts it, partials 2-4 on the model. Returns
    /// the steady reading's median after 1 s, in cents vs the model's
    /// partial 1.
    fn read_offset_partial_1(f0: f32, p1_off: f32) -> f32 {
        let b = 4e-4f32;
        let mut s = SteadyReading::new(SR);
        let mut out = vec![];
        for ms in (400..3000).step_by(25) {
            let t = ms as f32 / 1000.0;
            let n = (0.4 * SR as f32) as usize;
            let x: Vec<f32> = (0..n)
                .map(|i| {
                    let tt = t - 0.4 + i as f32 / SR as f32;
                    (1..=4)
                        .map(|k| {
                            let kf = k as f32;
                            let mut fk = kf * f0 * (1.0 + b * kf * kf).sqrt();
                            if k == 1 {
                                fk *= 2f32.powf(p1_off / 1200.0);
                            }
                            (TAU * fk * tt).sin() / kf
                        })
                        .sum()
                })
                .collect();
            let r = p1(f0) * 2f32.powf(p1_off / 1200.0);
            let o = s.push(Duration::from_millis(ms), &x, r, f0);
            if t > 1.0 {
                out.push(cents(o, p1(f0)));
            }
        }
        median(out.into_iter()).unwrap()
    }

    #[test]
    fn in_the_stiffness_range_an_offset_partial_1_does_not_drag_the_reading() {
        // D3: partial 1 sounds 8 c below the rest of the string.
        let c = read_offset_partial_1(146.8, -8.0);
        assert!(c.abs() < 1.0, "reading {c} c from the model's partial 1");
    }

    #[test]
    fn outside_the_stiffness_range_partial_1_keeps_its_own_offsets() {
        // C5: same string shape, the reading stays on partial 1 as heard.
        let c = read_offset_partial_1(523.0, -8.0);
        assert!((c + 8.0).abs() < 1.0, "reading {c} c, partial 1 at -8 c");
    }

    #[test]
    fn treble_reading_is_a_rolling_median() {
        let f0 = 2093.0; // C7
        let mut s = SteadyReading::new(SR);
        let x = vec![0.0f32; 1024];
        let mut last = 0.0;
        for i in 0..50 {
            // Alternating ±2 c around the true pitch, one 8 c glitch.
            let c = if i == 40 {
                8.0
            } else if i % 2 == 0 {
                2.0
            } else {
                -2.0
            };
            let r = f0 * 2f32.powf(c / 1200.0);
            last = s.push(Duration::from_millis(25 * i), &x, r, f0);
        }
        assert!(
            cents(last, f0).abs() <= 2.0 + 1e-3,
            "got {} c",
            cents(last, f0)
        );
    }

    #[test]
    fn a_new_target_starts_from_scratch() {
        let mut s = SteadyReading::new(SR);
        let x = frame(0.0, 0.4, 220.0, 0.0, 0.0);
        for i in 0..20 {
            s.push(Duration::from_millis(25 * i), &x, p1(220.0), 220.0);
        }
        // Same audio, new target an octave up: nothing learned for 220 Hz
        // may leak into it, so the first frame passes the reading through.
        let r = 440.0 * 1.001;
        let o = s.push(
            Duration::from_millis(500),
            &frame(0.0, 0.4, 440.0, 0.0, 0.0),
            r,
            440.0,
        );
        assert_eq!(o, r);
    }
}
