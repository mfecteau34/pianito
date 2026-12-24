//! A4 recommendation after profiling: the reference that asks the fewest
//! strings to go up.
//!
//! A string breaks almost only while being raised (tension grows about
//! 0.12 % per cent), while lowering a whole piano far leaves it unstable.
//! The most conservative reference is therefore the piano's own pitch: the
//! median deviation of the middle of the keyboard, or of the treble if that
//! sits lower (its thin, highly tensioned strings are the ones that break),
//! rounded down to 0.1 Hz.

use crate::tuning::notes::NOTES;
use crate::tuning::profile::PianoProfile;

/// Pitch center range: A2 to C7. The extremes (A0-G#2 bass, C#7-C8 top)
/// read least reliably and must not move the center.
const CENTER_MIDI: std::ops::RangeInclusive<u8> = 45..=96;
/// Treble range checked on its own: C6 to G7.
const TREBLE_MIDI: std::ops::RangeInclusive<u8> = 84..=103;
/// Fewest measured notes in the center range for a recommendation.
const MIN_CENTER_NOTES: usize = 12;
/// Fewest measured notes in the treble range for it to count.
const MIN_TREBLE_NOTES: usize = 5;

/// Each measured note's deviation from its target at a reference A4.
#[derive(Debug, Clone)]
pub struct PitchAdvice {
    /// The A4 the deviations are measured against.
    reference_a4: f32,
    /// (MIDI, cents from its target at `reference_a4`; negative = flat).
    deviations: Vec<(u8, f32)>,
}

/// What tuning to a given A4 asks of the strings.
#[derive(Debug, Clone, PartialEq)]
pub struct Impact {
    /// Notes measured.
    pub measured: usize,
    /// Notes to raise by more than 2 cents.
    pub raised_over_2: usize,
    /// Notes to raise by more than 5 cents.
    pub raised_over_5: usize,
    /// Notes to raise by more than the pitch-raise cap.
    pub raised_over_cap: usize,
    /// Largest raise: (MIDI, cents), when any note goes up.
    pub max_raise: Option<(u8, f32)>,
    /// Notes to lower by more than 5 cents.
    pub lowered_over_5: usize,
}

impl PitchAdvice {
    /// Deviations of `profile`'s measured notes from `target_for_midi`, the
    /// targets (temperament at `reference_a4` plus the stretch) they would
    /// be tuned to.
    pub fn new(
        profile: &PianoProfile,
        reference_a4: f32,
        target_for_midi: impl Fn(u8) -> f32,
    ) -> Self {
        let deviations = profile
            .notes
            .iter()
            .enumerate()
            .filter_map(|(i, note)| {
                let note = note.as_ref()?;
                let midi = 21 + i as u8;
                let target = target_for_midi(midi);
                (note.frequency > 0.0 && target > 0.0)
                    .then(|| (midi, 1200.0 * (note.frequency / target).log2()))
            })
            .collect();
        Self {
            reference_a4,
            deviations,
        }
    }

    /// The reference the deviations are measured against.
    pub fn reference_a4(&self) -> f32 {
        self.reference_a4
    }

    /// Median deviation over `range`, if it has at least `min` notes.
    fn center(&self, range: std::ops::RangeInclusive<u8>, min: usize) -> Option<f32> {
        let mut values: Vec<f32> = self
            .deviations
            .iter()
            .filter(|(midi, _)| range.contains(midi))
            .map(|&(_, cents)| cents)
            .collect();
        if values.len() < min {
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

    /// The piano's pitch center (A2-C7), in cents from the reference.
    pub fn pitch_center(&self) -> Option<f32> {
        self.center(CENTER_MIDI, MIN_CENTER_NOTES)
    }

    /// The treble's center (C6-G7), in cents from the reference.
    pub fn treble_center(&self) -> Option<f32> {
        self.center(TREBLE_MIDI, MIN_TREBLE_NOTES)
    }

    /// The recommended A4: the lower of the pitch center and the treble
    /// center, rounded down to 0.1 Hz. `None` without enough notes
    /// measured in the middle of the keyboard.
    pub fn recommended_a4(&self) -> Option<f32> {
        let center = self.pitch_center()?;
        let offset = match self.treble_center() {
            Some(treble) => center.min(treble),
            None => center,
        };
        let a4 = self.reference_a4 * 2f32.powf(offset / 1200.0);
        // Down, never up: + 1e-3 keeps an exact value (440.0) from
        // dropping a step to float noise.
        Some(((a4 * 10.0) + 1e-3).floor() / 10.0)
    }

    /// What tuning every measured note to its target at `a4` asks;
    /// `raise_cap`: the pitch-raise cap (cents).
    pub fn impact(&self, a4: f32, raise_cap: f32) -> Impact {
        let shift = 1200.0 * (a4 / self.reference_a4).log2();
        let mut impact = Impact {
            measured: self.deviations.len(),
            raised_over_2: 0,
            raised_over_5: 0,
            raised_over_cap: 0,
            max_raise: None,
            lowered_over_5: 0,
        };
        for &(midi, cents) in &self.deviations {
            // Positive: the string goes up.
            let change = shift - cents;
            if change > 2.0 {
                impact.raised_over_2 += 1;
            }
            if change > 5.0 {
                impact.raised_over_5 += 1;
            }
            if change > raise_cap {
                impact.raised_over_cap += 1;
            }
            if change < -5.0 {
                impact.lowered_over_5 += 1;
            }
            if change > 0.0 && impact.max_raise.is_none_or(|(_, max)| change > max) {
                impact.max_raise = Some((midi, change));
            }
        }
        impact
    }

    /// How far each measured note moves when tuned to its target at `a4`:
    /// (MIDI, cents; positive = the string goes up).
    pub fn moves(&self, a4: f32) -> Vec<(u8, f32)> {
        let shift = 1200.0 * (a4 / self.reference_a4).log2();
        self.deviations
            .iter()
            .map(|&(midi, cents)| (midi, shift - cents))
            .collect()
    }
}

/// Display name of a MIDI note ("A0" ... "C8").
pub fn note_name(midi: u8) -> String {
    NOTES
        .get(midi.wrapping_sub(21) as usize)
        .map(|n| n.display_name())
        .unwrap_or_else(|| format!("MIDI {}", midi))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn et(midi: u8) -> f32 {
        440.0 * 2f32.powf((midi as f32 - 69.0) / 12.0)
    }

    /// A profile with every note `cents(midi)` from equal temperament.
    fn profile(cents: impl Fn(u8) -> f32) -> PianoProfile {
        let mut profile = PianoProfile::new();
        for midi in 21..=108u8 {
            let c = cents(midi);
            profile.record_note(midi, et(midi) * 2f32.powf(c / 1200.0), c);
        }
        profile
    }

    #[test]
    fn test_in_tune_piano_keeps_the_reference() {
        let advice = PitchAdvice::new(&profile(|_| 0.0), 440.0, et);
        assert_eq!(advice.recommended_a4(), Some(440.0));
        let impact = advice.impact(440.0, 20.0);
        assert_eq!(impact.measured, 88);
        assert_eq!(impact.raised_over_2, 0);
        assert_eq!(impact.max_raise, None);
    }

    #[test]
    fn test_flat_piano_is_kept_where_it_is() {
        // 10 c flat everywhere: 440 * 2^(-10/1200) = 437.46 -> 437.4.
        let advice = PitchAdvice::new(&profile(|_| -10.0), 440.0, et);
        assert_eq!(advice.recommended_a4(), Some(437.4));
        let at_440 = advice.impact(440.0, 20.0);
        assert_eq!(at_440.raised_over_5, 88);
        let max = at_440.max_raise.unwrap();
        assert!((max.1 - 10.0).abs() < 0.01);
        let at_rec = advice.impact(437.4, 20.0);
        assert_eq!(at_rec.raised_over_2, 0, "rounded down: nothing goes up");
    }

    #[test]
    fn test_flat_treble_pulls_the_recommendation_down() {
        let advice = PitchAdvice::new(
            &profile(|m| if TREBLE_MIDI.contains(&m) { -8.0 } else { 0.0 }),
            440.0,
            et,
        );
        assert_eq!(advice.pitch_center(), Some(0.0));
        assert!((advice.treble_center().unwrap() + 8.0).abs() < 0.01);
        assert_eq!(advice.recommended_a4(), Some(437.9));
    }

    #[test]
    fn test_extremes_do_not_move_the_center() {
        let advice = PitchAdvice::new(
            &profile(|m| if CENTER_MIDI.contains(&m) { 0.0 } else { -40.0 }),
            440.0,
            et,
        );
        assert_eq!(advice.pitch_center(), Some(0.0));
        let impact = advice.impact(440.0, 20.0);
        assert!(impact.raised_over_cap > 0, "{impact:?}");
    }

    #[test]
    fn test_too_few_notes_gives_no_recommendation() {
        let mut thin = PianoProfile::new();
        thin.record_note(69, 440.0, 0.0);
        let advice = PitchAdvice::new(&thin, 440.0, et);
        assert_eq!(advice.recommended_a4(), None);
    }

    #[test]
    fn test_note_name() {
        assert_eq!(note_name(21), "A0");
        assert_eq!(note_name(69), "A4");
        assert_eq!(note_name(108), "C8");
    }
}
