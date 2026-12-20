//! A verification tour: "Verify note" on every note of a range, one after
//! the other, to see where the piano stands before a session (which notes
//! are off, which unisons need a compromise) and to refresh the
//! verifications kept (see [`super::verification::Verifications`]).
//!
//! This module holds what doesn't depend on a screen: the notes to verify,
//! where the tour stands (kept on disk, so it can be resumed), and its
//! summary. The field tool `examples/enregistre_piano.rs` drives it from a
//! terminal; pianito can drive it from a screen the same way.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::chord::{note_name, Chord};
use super::verification::{Reason, Report};

/// A note verified in the tour: what its report said.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TourNote {
    pub at: chrono::DateTime<chrono::Utc>,
    /// Each string's reading (cents from the model's target).
    pub readings: Vec<f64>,
    /// Strings to touch up: (string, now, aim, why).
    pub advice: Vec<(u8, f64, f64, String)>,
    /// The unison's beats (cents), when measured.
    pub unison_gap: Option<f64>,
    /// A unison compromise is advised or made.
    pub compromise: bool,
}

impl TourNote {
    /// From a verification's report.
    pub fn of(report: &Report) -> Self {
        Self {
            at: report.at,
            readings: report.readings.iter().map(|r| r.cents).collect(),
            advice: report
                .advice
                .iter()
                .map(|a| {
                    let why = match a.reason {
                        Reason::OffTarget => "off target",
                        Reason::AwayFromOthers => "away from the others",
                        Reason::Overtones => "unison compromise",
                    };
                    (a.string, a.now, a.aim, why.to_string())
                })
                .collect(),
            unison_gap: report.unison_gap,
            compromise: report.overtone_beats.is_some(),
        }
    }

    /// A string to touch up.
    pub fn needs_work(&self) -> bool {
        !self.advice.is_empty()
    }
}

/// A tour, kept as it goes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tour {
    pub started: chrono::DateTime<chrono::Utc>,
    /// The notes to verify, in order (MIDI).
    pub notes: Vec<u8>,
    /// The notes verified, with what their report said.
    #[serde(default)]
    pub done: BTreeMap<u8, TourNote>,
    /// The notes skipped.
    #[serde(default)]
    pub skipped: Vec<u8>,
}

impl Tour {
    /// Every note from `from` to `to` (MIDI, both included), low to high.
    pub fn new(from: u8, to: u8) -> Self {
        let (lo, hi) = (from.min(to).max(21), from.max(to).min(108));
        Self {
            started: chrono::Utc::now(),
            notes: (lo..=hi).collect(),
            done: BTreeMap::new(),
            skipped: Vec::new(),
        }
    }

    /// Read a range: `a0-c8`, `c2-b3`, `f#3` (one note).
    pub fn parse_range(text: &str) -> Result<(u8, u8), String> {
        let parts: Vec<&str> = text.split('-').filter(|p| !p.is_empty()).collect();
        let note = |p: &str| -> Result<u8, String> {
            // A chord of the note and one far away gives the note.
            let other = if p.eq_ignore_ascii_case("c8") {
                "a0"
            } else {
                "c8"
            };
            let c = Chord::parse(&format!("{p}-{other}"))?;
            Ok(if other == "a0" {
                c.midis[1]
            } else {
                c.midis[0]
            })
        };
        match parts.as_slice() {
            [one] => {
                let m = note(one)?;
                Ok((m, m))
            }
            [a, b] => Ok((note(a)?, note(b)?)),
            _ => Err(format!(
                "\"{text}\": a range like a0-c8 or c2-b3, or one note"
            )),
        }
    }

    /// The next note to verify (neither done nor skipped).
    pub fn next(&self) -> Option<u8> {
        self.notes
            .iter()
            .copied()
            .find(|m| !self.done.contains_key(m) && !self.skipped.contains(m))
    }

    /// How many notes are behind (done or skipped), and the count.
    pub fn progress(&self) -> (usize, usize) {
        let behind = self
            .notes
            .iter()
            .filter(|m| self.done.contains_key(m) || self.skipped.contains(m))
            .count();
        (behind, self.notes.len())
    }

    /// Keep a note's report.
    pub fn keep(&mut self, report: &Report) {
        self.skipped.retain(|&m| m != report.midi);
        self.done.insert(report.midi, TourNote::of(report));
    }

    /// Skip `midi`.
    pub fn skip(&mut self, midi: u8) {
        if !self.skipped.contains(&midi) {
            self.skipped.push(midi);
        }
    }

    /// Done: every note verified or skipped.
    pub fn is_finished(&self) -> bool {
        self.next().is_none()
    }

    /// The notes to touch up, in order, as text lines (English).
    pub fn to_touch_up(&self) -> Vec<(u8, String)> {
        self.notes
            .iter()
            .filter_map(|m| self.done.get(m).map(|n| (*m, n)))
            .filter(|(_, n)| n.needs_work())
            .map(|(m, n)| {
                let what: Vec<String> = n
                    .advice
                    .iter()
                    .map(|(s, now, aim, why)| format!("string {s} {now:+.1} -> {aim:+.1} ({why})"))
                    .collect();
                (m, format!("{}: {}", note_name(m), what.join(", ")))
            })
            .collect()
    }

    /// Read from `path` (none or unreadable: `None`).
    pub fn load(path: &Path) -> Option<Self> {
        serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tuning::verification::{advise, StringReading};

    fn report(midi: u8, cents: &[f64]) -> Report {
        let mut r = Report::build("X", midi, 440.0, cents.len() as u8, 2.0, &[]);
        r.readings = cents
            .iter()
            .enumerate()
            .map(|(i, &c)| StringReading {
                string: i as u8 + 1,
                cents: c,
                source: crate::audio::verify::ValueSource::Peak,
                apart: None,
            })
            .collect();
        r.advice = advise(&r.readings, 2.0);
        r
    }

    #[test]
    fn reads_a_range() {
        assert_eq!(Tour::parse_range("a0-c8"), Ok((21, 108)));
        assert_eq!(Tour::parse_range("C2-B3"), Ok((36, 59)));
        assert_eq!(Tour::parse_range("f#3"), Ok((54, 54)));
        assert_eq!(Tour::parse_range("c8"), Ok((108, 108)));
        assert!(Tour::parse_range("c2-h3").is_err());
    }

    #[test]
    fn goes_note_by_note_and_lists_what_to_touch_up() {
        let mut t = Tour::new(53, 55);
        assert_eq!(t.next(), Some(53));
        t.keep(&report(53, &[1.1, 2.9]));
        t.skip(54);
        assert_eq!(t.next(), Some(55));
        t.keep(&report(55, &[0.2, 0.4, 0.1]));
        assert!(t.is_finished());
        assert_eq!(t.progress(), (3, 3));
        let list = t.to_touch_up();
        assert_eq!(list.len(), 1);
        assert!(
            list[0].1.starts_with("F3: string 2 +2.9 -> +0.5"),
            "{list:?}"
        );
        // A skipped note verified later counts as done.
        t.keep(&report(54, &[0.3, 0.6]));
        assert!(t.skipped.is_empty());
    }

    #[test]
    fn kept_on_disk_to_resume() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tours").join("piano.json");
        assert_eq!(Tour::load(&path), None);
        let mut t = Tour::new(21, 108);
        t.keep(&report(21, &[0.0]));
        t.save(&path).unwrap();
        let back = Tour::load(&path).unwrap();
        assert_eq!(back, t);
        assert_eq!(back.next(), Some(22));
    }
}
