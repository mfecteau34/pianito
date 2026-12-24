//! Chord compromises kept from one session to the next.
//!
//! A chord recorded in pianito ([`super::chord`]) is analysed
//! ([`super::chord_analysis`]) and kept here: its intervals' first
//! coincidences, each as its gap to equal temperament with both notes on
//! the model's target (the needle readings of the notes alone, at the
//! time, are taken out). So the advice says where a note should sit from
//! the model's target, whatever it was tuned to when the chord was
//! recorded: once E2 is brought to +3, the chord recorded again still says
//! +3 (it reads E2 at +3 and the intervals right).
//!
//! Like the gaps between a unison's strings, this holds as long as the
//! strings do. The needle keeps the model's target; the chord's aim is
//! shown as text.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::chord::{note_name, Chord};
use super::chord_analysis::{
    ambiguity, analyse, corrections_of, deciding_chord, ChordAnalysis, Correction, NoteTake,
};
use crate::audio::verify::analyze_take;

/// A move is worth advising when it takes this much (or more) of the
/// intervals' distance to equal temperament away.
pub const MIN_GAIN: f64 = 0.3;

/// One interval's first coincidence, as kept.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeptPair {
    /// Lower and upper note (MIDI).
    pub lo: u8,
    pub hi: u8,
    /// Partials that coincide (5 and 4 in a major third).
    pub k_lo: u32,
    pub k_hi: u32,
    pub semitones: u8,
    /// Gap to equal temperament (cents) with both notes on the model's
    /// target.
    pub gap: f64,
    /// Weight in the fit (1: measured in the chord; less: from the notes
    /// alone).
    pub trust: f64,
    /// Beats per second, as recorded, and in equal temperament.
    pub beats: f64,
    pub reference: f64,
}

impl KeptPair {
    /// In the fit: not an octave.
    pub fn is_fitted(&self) -> bool {
        !self.semitones.is_multiple_of(12)
    }
}

/// A chord recorded and analysed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct KeptChord {
    /// `C2-E2-G2`.
    pub chord: String,
    pub midis: Vec<u8>,
    pub at: chrono::DateTime<chrono::Utc>,
    /// Each note alone on the needle (cents from the model's target), when
    /// read.
    pub readings: Vec<(u8, f64)>,
    pub pairs: Vec<KeptPair>,
    /// Where its takes are kept, if they are.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recordings: Option<PathBuf>,
}

impl KeptChord {
    /// From an analysis and the notes' needle readings (a note not read
    /// counts as on its target).
    pub fn from_analysis(chord: &Chord, analysis: &ChordAnalysis, readings: &[(u8, f64)]) -> Self {
        let read = |m: u8| readings.iter().find(|r| r.0 == m).map_or(0.0, |r| r.1);
        let pairs = analysis
            .pairs
            .iter()
            .filter(|p| p.primary)
            .map(|p| {
                let (lo, hi) = (analysis.notes[p.lo].midi, analysis.notes[p.hi].midi);
                KeptPair {
                    lo,
                    hi,
                    k_lo: p.k_lo,
                    k_hi: p.k_hi,
                    semitones: p.semitones,
                    gap: p.excess_cents() - (read(hi) - read(lo)),
                    trust: p.trust(),
                    beats: p.difference().abs(),
                    reference: p.reference.abs(),
                }
            })
            .collect();
        Self {
            chord: chord.name(),
            midis: chord.midis.clone(),
            at: chrono::Utc::now(),
            readings: readings.to_vec(),
            pairs,
            recordings: None,
        }
    }

    /// Its gap to equal temperament (cents) as recorded, the notes where
    /// they were then.
    pub fn gap_as_recorded(&self, pair: &KeptPair) -> f64 {
        let read = |m: u8| self.readings.iter().find(|r| r.0 == m).map_or(0.0, |r| r.1);
        pair.gap + read(pair.hi) - read(pair.lo)
    }
}

/// A chord's takes, as recorded.
pub struct ChordTakes<'a> {
    pub chord: &'a Chord,
    pub sample_rate: u32,
    /// The room alone, if recorded.
    pub silence: Option<&'a [f32]>,
    /// Each note alone (MIDI, samples).
    pub notes: Vec<(u8, &'a [f32])>,
    /// All the notes together.
    pub all: Option<&'a [f32]>,
}

/// Analyse a chord's takes (`target`: each note's target on the model, in
/// Hz): the analysis, and what is kept of it, with each note alone read as
/// the needle reads it.
pub fn analyse_takes(
    takes: &ChordTakes,
    target: &dyn Fn(u8) -> f64,
) -> anyhow::Result<(ChordAnalysis, KeptChord)> {
    let sr = takes.sample_rate;
    let notes: Vec<NoteTake> = takes
        .notes
        .iter()
        .map(|&(midi, samples)| NoteTake {
            midi,
            target_hz: target(midi),
            samples,
            sample_rate: sr,
        })
        .collect();
    let analysis = analyse(&notes, takes.all.map(|x| (x, sr)))?;
    let readings: Vec<(u8, f64)> = takes
        .notes
        .iter()
        .filter_map(|&(m, x)| {
            analyze_take(x, sr, m, target(m), takes.silence)
                .and_then(|a| a.value(m, true))
                .map(|(v, _)| (m, v))
        })
        .collect();
    let kept = KeptChord::from_analysis(takes.chord, &analysis, &readings);
    Ok((analysis, kept))
}

/// What the chords recorded say, for the notes they share.
#[derive(Debug, Clone, PartialEq)]
pub enum ChordAdvice {
    /// Bring `midi` to `shift` cents from the model's target (rounded to
    /// 0.5): the intervals' RMS gap to equal temperament goes from
    /// `before` to `after` (cents).
    Aim {
        midi: u8,
        shift: f64,
        before: f64,
        after: f64,
        chords: Vec<String>,
    },
    /// No move worth it: the best one, if any, is under the tolerance or
    /// gains too little.
    Nothing {
        best: Option<Correction>,
        chords: Vec<String>,
    },
    /// Two notes' moves do nearly as well: record a chord with one and
    /// not the other (`deciding`) to tell.
    Undecided {
        first: Correction,
        second: Correction,
        deciding: Vec<[u8; 3]>,
        chords: Vec<String>,
    },
}

impl ChordAdvice {
    /// The chords it comes from.
    pub fn chords(&self) -> &[String] {
        match self {
            Self::Aim { chords, .. }
            | Self::Nothing { chords, .. }
            | Self::Undecided { chords, .. } => chords,
        }
    }

    /// Whether it concerns `midi` (one of its chords holds it).
    pub fn holds(&self, kept: &ChordStore, midi: u8) -> bool {
        kept.chords
            .iter()
            .any(|c| self.chords().contains(&c.chord) && c.midis.contains(&midi))
    }
}

/// A note's aim from its chords: `shift` cents from the model's target.
#[derive(Debug, Clone, PartialEq)]
pub struct ChordAim {
    pub shift: f64,
    /// `C2-E2-G2` (several: joined with `, `).
    pub chords: String,
}

/// The chords recorded on a tuning file: the latest of each.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ChordStore {
    #[serde(default)]
    pub chords: Vec<KeptChord>,
}

impl ChordStore {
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

    /// Keep `chord`, in place of an earlier recording of the same notes.
    pub fn keep(&mut self, chord: KeptChord) {
        self.chords.retain(|c| c.midis != chord.midis);
        self.chords.push(chord);
    }

    /// The advice of each group of chords sharing notes (a chord alone is
    /// a group), in the order they were first recorded.
    pub fn advice(&self, tolerance: f64) -> Vec<ChordAdvice> {
        groups(&self.chords)
            .into_iter()
            .map(|g| advise(&g, tolerance))
            .collect()
    }

    /// The advice of the group `chord` belongs to.
    pub fn advice_for_chord(&self, chord: &str, tolerance: f64) -> Option<ChordAdvice> {
        self.advice(tolerance)
            .into_iter()
            .find(|a| a.chords().iter().any(|c| c == chord))
    }

    /// Where the chords recorded want `midi`, when they advise moving it.
    pub fn aim(&self, midi: u8, tolerance: f64) -> Option<ChordAim> {
        self.advice(tolerance).into_iter().find_map(|a| match a {
            ChordAdvice::Aim {
                midi: m,
                shift,
                chords,
                ..
            } if m == midi => Some(ChordAim {
                shift,
                chords: chords.join(", "),
            }),
            _ => None,
        })
    }
}

/// Chords sharing notes, together.
fn groups(chords: &[KeptChord]) -> Vec<Vec<&KeptChord>> {
    let mut groups: Vec<Vec<&KeptChord>> = Vec::new();
    for c in chords {
        let mut merged = vec![c];
        groups.retain(|g| {
            let shares = g
                .iter()
                .any(|o| o.midis.iter().any(|m| c.midis.contains(m)));
            if shares {
                merged.extend(g.iter().copied());
            }
            !shares
        });
        groups.push(merged);
    }
    for g in groups.iter_mut() {
        g.sort_by_key(|c| c.at);
    }
    groups.sort_by_key(|g| g[0].at);
    groups
}

fn advise(group: &[&KeptChord], tolerance: f64) -> ChordAdvice {
    let chords: Vec<String> = group.iter().map(|c| c.chord.clone()).collect();
    let pairs: Vec<(u8, u8, f64, f64)> = group
        .iter()
        .flat_map(|c| c.pairs.iter())
        .filter(|p| p.is_fitted())
        .map(|p| (p.lo, p.hi, p.gap, p.trust))
        .collect();
    let midis: Vec<u8> = group.iter().flat_map(|c| c.midis.iter().copied()).collect();
    let found = corrections_of(&pairs, midis);
    let Some(&best) = found.first() else {
        return ChordAdvice::Nothing { best: None, chords };
    };
    let gain = 1.0 - best.after / best.before.max(1e-9);
    if best.cents.abs() < tolerance || gain < MIN_GAIN {
        return ChordAdvice::Nothing {
            best: Some(best),
            chords,
        };
    }
    if let Some((first, second)) = ambiguity(&found).filter(|(_, b)| b.cents.abs() >= tolerance) {
        // Already settled by tuning one of them there (E2, 19 Dec. 2026:
        // E2 -2.6 or G2 +2.6 from the model's target, E2 tuned to -2.7).
        let there = |c: &Correction| {
            latest_reading(group, c.midi).is_some_and(|r| (r - c.cents).abs() <= SETTLED_CENTS)
        };
        let settled = match (there(&first), there(&second)) {
            (true, false) => Some(first),
            (false, true) => Some(second),
            _ => None,
        };
        if let Some(c) = settled {
            return ChordAdvice::Aim {
                midi: c.midi,
                shift: (c.cents * 2.0).round() / 2.0,
                before: c.before,
                after: c.after,
                chords,
            };
        }
        let deciding = [(first.midi, second.midi), (second.midi, first.midi)]
            .iter()
            .filter_map(|&(n, o)| deciding_chord(n, o))
            .collect();
        return ChordAdvice::Undecided {
            first,
            second,
            deciding,
            chords,
        };
    }
    ChordAdvice::Aim {
        midi: best.midi,
        shift: (best.cents * 2.0).round() / 2.0,
        before: best.before,
        after: best.after,
        chords,
    }
}

/// How near its aim a note must have been read, in the latest chord with
/// it, for two equally good moves to count as settled (cents).
pub const SETTLED_CENTS: f64 = 1.0;

/// `midi` on the needle (cents from the model's target) in the latest
/// chord of `group` that read it.
fn latest_reading(group: &[&KeptChord], midi: u8) -> Option<f64> {
    group
        .iter()
        .filter_map(|c| c.readings.iter().find(|r| r.0 == midi).map(|r| (c.at, r.1)))
        .max_by_key(|x| x.0)
        .map(|x| x.1)
}

/// `C2-E2-G2` for three MIDI numbers.
pub fn chord_name(midis: &[u8]) -> String {
    midis
        .iter()
        .map(|&m| note_name(m))
        .collect::<Vec<_>>()
        .join("-")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pair(lo: u8, hi: u8, gap: f64) -> KeptPair {
        KeptPair {
            lo,
            hi,
            k_lo: 5,
            k_hi: 4,
            semitones: hi - lo,
            gap,
            trust: 1.0,
            beats: 3.0,
            reference: 3.0,
        }
    }

    fn chord(name: &str, pairs: Vec<KeptPair>, readings: Vec<(u8, f64)>, minute: u32) -> KeptChord {
        let c = Chord::parse(name).unwrap();
        KeptChord {
            chord: c.name(),
            midis: c.midis,
            at: chrono::DateTime::from_timestamp(1_766_000_000 + 60 * minute as i64, 0).unwrap(),
            readings,
            pairs,
            recordings: None,
        }
    }

    #[test]
    fn a_note_off_in_two_chords_gets_its_aim() {
        // E2 4 c flat in C2-E2-G2 and in E2-G#2-B2: E2 should go +4.
        let mut s = ChordStore::default();
        s.keep(chord(
            "c2-e2-g2",
            vec![pair(36, 40, -4.0), pair(40, 43, 4.0), pair(36, 43, 0.2)],
            vec![],
            0,
        ));
        // Alone, E2 or G2 would do as well? C2-G2 says G2 stays.
        s.keep(chord(
            "e2-g#2-b2",
            vec![pair(40, 44, 4.0), pair(44, 47, 0.1), pair(40, 47, 3.8)],
            vec![],
            1,
        ));
        let advice = s.advice(2.0);
        assert_eq!(advice.len(), 1, "{advice:?}");
        assert!(
            matches!(&advice[0], ChordAdvice::Aim { midi: 40, shift, .. } if *shift == 4.0),
            "{advice:?}"
        );
        assert_eq!(s.aim(40, 2.0).unwrap().chords, "C2-E2-G2, E2-G#2-B2");
        assert_eq!(s.aim(36, 2.0), None);
    }

    #[test]
    fn the_aim_holds_once_the_note_is_there() {
        // Recorded with E2 already at +4: the intervals sound right, the
        // aim is still +4 from the model's target.
        let mut s = ChordStore::default();
        let c = Chord::parse("c2-e2-g2").unwrap();
        let mut kept = chord("c2-e2-g2", vec![], vec![], 0);
        kept.pairs = vec![pair(36, 40, -4.0), pair(40, 43, 4.0), pair(36, 43, 0.0)];
        kept.readings = vec![(36, 0.0), (40, 4.0), (43, 0.0)];
        assert_eq!(kept.gap_as_recorded(&kept.pairs[0]), 0.0);
        s.keep(kept);
        assert_eq!(s.chords[0].midis, c.midis);
        // The same notes again replace it.
        s.keep(chord(
            "c2-e2-g2",
            vec![pair(36, 40, -4.0), pair(40, 43, 4.0)],
            vec![],
            1,
        ));
        assert_eq!(s.chords.len(), 1);
        assert!(s.aim(40, 2.0).is_some_and(|a| a.shift == 4.0));
    }

    #[test]
    fn small_or_unclear_moves_are_not_advised() {
        let mut s = ChordStore::default();
        s.keep(chord(
            "c2-e2-g2",
            vec![pair(36, 40, -1.0), pair(40, 43, 1.0)],
            vec![],
            0,
        ));
        assert!(matches!(
            &s.advice(2.0)[0],
            ChordAdvice::Nothing { best: Some(_), .. }
        ));
        // E2 -4 or G2 +4 fit as well: record a deciding chord.
        let mut s = ChordStore::default();
        s.keep(chord("e2-g2", vec![pair(40, 43, 4.0)], vec![], 0));
        let a = s.advice(2.0);
        assert!(
            matches!(&a[0], ChordAdvice::Undecided { deciding, .. } if !deciding.is_empty()),
            "{a:?}"
        );
        assert_eq!(s.aim(40, 2.0), None);
        // E2 tuned to its aim since: settled.
        let mut again = chord(
            "e2-g2",
            vec![pair(40, 43, 4.0)],
            vec![(40, 3.6), (43, 0.1)],
            1,
        );
        again.midis = vec![40, 43];
        s.keep(again);
        assert!(
            s.aim(40, 2.0).is_some_and(|a| a.shift == 4.0),
            "{:?}",
            s.advice(2.0)
        );
        assert_eq!(s.aim(43, 2.0), None);
        s.keep(chord("e2-g2", vec![pair(40, 43, 4.0)], vec![], 1));
        // Unrelated chords are judged apart.
        s.keep(chord("c4-e4-g4", vec![pair(60, 64, 0.1)], vec![], 1));
        assert_eq!(s.advice(2.0).len(), 2);
        assert!(s.advice_for_chord("C4-E4-G4", 2.0).is_some());
    }

    #[test]
    fn kept_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("chords").join("piano.json");
        let mut s = ChordStore::load(&path);
        s.keep(chord(
            "c2-e2-g2",
            vec![pair(36, 40, -4.0)],
            vec![(40, 1.0)],
            0,
        ));
        s.save(&path).unwrap();
        assert_eq!(ChordStore::load(&path), s);
        assert_eq!(chord_name(&[36, 40, 43]), "C2-E2-G2");
    }
}
