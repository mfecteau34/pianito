//! Input level meter for the settings overlay: how loud the open audio
//! input is right now, and how quiet the room is between sounds, so one can
//! tap a microphone and see whether it is the one pianito hears.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Bottom of the meter's scale: an empty bar.
pub const FLOOR_DB: f32 = -60.0;

/// How fast the shown level falls back after a sound, in dB per second:
/// a strike stays readable for a moment instead of flashing by.
const FALL_DB_PER_SEC: f32 = 40.0;

/// The background noise is the quietest moment of this last stretch.
const NOISE_WINDOW: Duration = Duration::from_secs(5);

/// `amplitude` (full scale = 1.0) in dBFS, never below [`FLOOR_DB`].
pub fn to_db(amplitude: f32) -> f32 {
    if amplitude <= 0.0 {
        return FLOOR_DB;
    }
    (20.0 * amplitude.log10()).max(FLOOR_DB)
}

/// Peak and RMS of `samples` (full scale = 1.0).
pub fn peak_and_rms(samples: &[f32]) -> (f32, f32) {
    if samples.is_empty() {
        return (0.0, 0.0);
    }
    let peak = samples.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    let rms = (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt();
    (peak, rms)
}

/// The meter's state: the shown peak level (rises at once, falls slowly)
/// and the recent RMS levels the background noise is read from.
#[derive(Debug, Default)]
pub struct LevelMeter {
    shown_db: Option<f32>,
    last: Option<Instant>,
    recent: VecDeque<(Instant, f32)>,
}

impl LevelMeter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed the latest read's `peak` and `rms` (full scale = 1.0) at `now`.
    pub fn observe(&mut self, peak: f32, rms: f32, now: Instant) {
        let peak_db = to_db(peak);
        let fallen = match (self.shown_db, self.last) {
            (Some(db), Some(t)) => db - FALL_DB_PER_SEC * now.duration_since(t).as_secs_f32(),
            _ => FLOOR_DB,
        };
        self.shown_db = Some(peak_db.max(fallen).max(FLOOR_DB));
        self.last = Some(now);

        self.recent.push_back((now, to_db(rms)));
        while let Some(&(t, _)) = self.recent.front() {
            if now.duration_since(t) > NOISE_WINDOW {
                self.recent.pop_front();
            } else {
                break;
            }
        }
    }

    /// The level to show, in dBFS, once anything has been read.
    pub fn level_db(&self) -> Option<f32> {
        self.shown_db
    }

    /// The background noise: the quietest RMS of the last few seconds, in
    /// dBFS.
    pub fn noise_db(&self) -> Option<f32> {
        self.recent.iter().map(|&(_, db)| db).reduce(f32::min)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_to_db() {
        assert_eq!(to_db(1.0), 0.0);
        assert!((to_db(0.1) + 20.0).abs() < 1e-4);
        assert_eq!(to_db(0.0), FLOOR_DB);
        assert_eq!(to_db(1e-9), FLOOR_DB);
    }

    #[test]
    fn test_peak_and_rms() {
        let (peak, rms) = peak_and_rms(&[0.5, -1.0, 0.5, -0.5]);
        assert_eq!(peak, 1.0);
        assert!((rms - (1.75f32 / 4.0).sqrt()).abs() < 1e-6);
        assert_eq!(peak_and_rms(&[]), (0.0, 0.0));
    }

    #[test]
    fn test_level_rises_at_once_and_falls_slowly() {
        let t0 = Instant::now();
        let mut meter = LevelMeter::new();
        assert_eq!(meter.level_db(), None);
        meter.observe(0.5, 0.1, t0);
        let strike = meter.level_db().unwrap();
        assert!((strike - to_db(0.5)).abs() < 1e-4);
        // Quiet again: a quarter second later it has fallen 10 dB, not to
        // the floor.
        meter.observe(0.001, 0.001, t0 + Duration::from_millis(250));
        assert!((meter.level_db().unwrap() - (strike - 10.0)).abs() < 0.01);
        // And it reaches the floor in the end.
        meter.observe(0.0, 0.0, t0 + Duration::from_secs(3));
        assert_eq!(meter.level_db(), Some(FLOOR_DB));
    }

    #[test]
    fn test_noise_is_the_quietest_of_the_last_seconds() {
        let t0 = Instant::now();
        let mut meter = LevelMeter::new();
        meter.observe(0.01, 0.003, t0); // the room: about -50 dB
        meter.observe(0.8, 0.3, t0 + Duration::from_secs(1)); // a strike
        assert!((meter.noise_db().unwrap() - to_db(0.003)).abs() < 1e-4);
        // Six seconds of ringing later, the quiet moment has left the window.
        meter.observe(0.5, 0.1, t0 + Duration::from_secs(7));
        assert!((meter.noise_db().unwrap() - to_db(0.1)).abs() < 1e-4);
    }
}
