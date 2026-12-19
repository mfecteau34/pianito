//! Chord takes: several notes recorded alone, then together, to see which
//! of their overtones beat against each other (a bass chord that sounds
//! wrong although each note is on the needle).
//!
//! This module holds what doesn't depend on a screen: reading a chord's
//! name (`c2-e2-g2`), the takes to record, their length, their file names
//! and the record kept next to them (`chord.json`). The field tool
//! `examples/enregistre_accord.rs` drives it from a terminal; pianito can
//! drive it from a screen the same way.
//!
//! Every recording starts with [`SILENCE_SECS`] of the room alone (kept as
//! `<CHORD>_silence.wav`), so the analysis can tell a steady sound in the
//! room (a fridge) from a beat. Each take then leaves [`REACH_SECS`] before
//! the strike, as "Verify note" does.

use serde::{Deserialize, Serialize};

use super::notes::Note;
use super::verification::durations;
pub use super::verification::REACH_SECS;

/// Seconds of room alone recorded before the first take.
pub const SILENCE_SECS: f32 = 3.0;
/// At most this many notes in a chord.
pub const MAX_NOTES: usize = 6;

/// Notes, lowest first, no repeats.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chord {
    pub midis: Vec<u8>,
}

impl Chord {
    /// Read `c2-e2-g2`, `C2 E2 G2`, `c#2,f2,ab2`... (`#` or `b` for
    /// accidentals; `-`, `,`, `+` or spaces between notes).
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut midis = Vec::new();
        for part in text
            .split(|c: char| c == '-' || c == ',' || c == '+' || c.is_whitespace())
            .filter(|p| !p.is_empty())
        {
            midis.push(parse_note(part)?);
        }
        midis.sort_unstable();
        midis.dedup();
        if midis.len() < 2 {
            return Err(format!(
                "\"{}\": at least two different notes (example: c2-e2-g2)",
                text
            ));
        }
        if midis.len() > MAX_NOTES {
            return Err(format!("at most {} notes", MAX_NOTES));
        }
        Ok(Self { midis })
    }

    /// `C2-E2-G2`: the folder and file names use it.
    pub fn name(&self) -> String {
        self.midis
            .iter()
            .map(|&m| note_name(m))
            .collect::<Vec<_>>()
            .join("-")
    }

    /// The lowest note.
    pub fn lowest(&self) -> u8 {
        self.midis[0]
    }

    /// Each note alone, lowest first, then all of them together.
    pub fn plan(&self) -> Vec<ChordTake> {
        let mut plan: Vec<ChordTake> = self.midis.iter().map(|&m| ChordTake::Note(m)).collect();
        plan.push(ChordTake::All);
        plan
    }

    /// Seconds each take lasts after [`REACH_SECS`]: as long as the
    /// lowest note's unison take in "Verify note" (15 s from C2, 20 s
    /// below), since the beats to catch are as slow.
    pub fn take_secs(&self) -> f32 {
        durations(self.lowest()).1
    }
}

/// `C#2` for MIDI 37.
pub fn note_name(midi: u8) -> String {
    Note::from_midi(midi).map_or(format!("MIDI{}", midi), |n| n.display_name())
}

/// One note name, any case: `c2`, `C#2`, `db2` (A0 to C8).
fn parse_note(text: &str) -> Result<u8, String> {
    let bad = || format!("\"{}\" is not a note (examples: c2, f#3, bb1)", text);
    let mut chars = text.chars();
    let letter = chars.next().ok_or_else(bad)?.to_ascii_uppercase();
    let base: i32 = match letter {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return Err(bad()),
    };
    let rest = chars.as_str();
    let (shift, octave) = match rest.chars().next() {
        Some('#') => (1, &rest[1..]),
        Some('b') => (-1, &rest[1..]),
        _ => (0, rest),
    };
    let octave: i32 = octave.parse().map_err(|_| bad())?;
    let midi = 12 * (octave + 1) + base + shift;
    if !(21..=108).contains(&midi) {
        return Err(format!("{} is off the keyboard (A0 to C8)", text));
    }
    Ok(midi as u8)
}

/// Where a tuning file's recordings go, as pianito keeps them:
/// `<base>/<tuning file name>` (characters a folder name can't take become
/// `_`). Then [`recordings_folder`] adds `<date>-<chord>/<HHhMM>`.
///
/// [`recordings_folder`]: super::verification::recordings_folder
pub fn recordings_root(base: &std::path::Path, tuning_file: Option<&str>) -> std::path::PathBuf {
    let name: String = tuning_file
        .unwrap_or("no tuning file")
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || " -_.".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    base.join(name.trim())
}

/// One take of a chord.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChordTake {
    /// One note alone (all its strings, no mutes).
    Note(u8),
    /// Every note together.
    All,
}

impl ChordTake {
    /// `C2-E2-G2_E2.wav`, `C2-E2-G2_chord.wav`.
    pub fn file_name(self, chord: &Chord) -> String {
        match self {
            Self::Note(m) => format!("{}_{}.wav", chord.name(), note_name(m)),
            Self::All => format!("{}_chord.wav", chord.name()),
        }
    }

    /// The MIDI note a take check compares the sound with: the note
    /// itself, or the chord's lowest.
    pub fn check_midi(self, chord: &Chord) -> u8 {
        match self {
            Self::Note(m) => m,
            Self::All => chord.lowest(),
        }
    }
}

/// `<CHORD>_silence.wav`.
pub fn silence_file_name(chord: &Chord) -> String {
    format!("{}_silence.wav", chord.name())
}

/// What is kept next to the takes as `chord.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChordRecord {
    /// `C2-E2-G2`.
    pub chord: String,
    pub midis: Vec<u8>,
    /// Tuning file the takes belong to, if any.
    pub tuning_file: Option<String>,
    pub a4: Option<f32>,
    pub recorded_at: chrono::DateTime<chrono::Local>,
    pub sample_rate: u32,
    pub silence_file: String,
    pub silence_secs: f32,
    pub takes: Vec<KeptTake>,
}

/// One kept take.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeptTake {
    pub take: ChordTake,
    pub file: String,
    pub secs: f32,
    /// Seconds from the take's start to the strike.
    pub strike_secs: f32,
    pub peak_dbfs: f32,
    /// Problems found and kept anyway.
    pub problems: Vec<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_chord_any_way_it_is_written() {
        let c = Chord::parse("c2-e2-g2").unwrap();
        assert_eq!(c.midis, vec![36, 40, 43]);
        assert_eq!(c.name(), "C2-E2-G2");
        assert_eq!(Chord::parse("G2 E2,C2").unwrap(), c);
        assert_eq!(Chord::parse("db2-f2").unwrap().name(), "C#2-F2");
        assert_eq!(Chord::parse("C1+E1").unwrap().midis, vec![24, 28]);
    }

    #[test]
    fn refuses_what_is_no_chord() {
        assert!(Chord::parse("c2").is_err());
        assert!(Chord::parse("c2-c2").is_err());
        assert!(Chord::parse("c2-h2").is_err());
        assert!(Chord::parse("g0-c1").is_err());
        assert!(Chord::parse("c9-e9").is_err());
    }

    #[test]
    fn plans_each_note_then_the_chord() {
        let c = Chord::parse("c2-e2").unwrap();
        let plan = c.plan();
        assert_eq!(
            plan,
            vec![ChordTake::Note(36), ChordTake::Note(40), ChordTake::All]
        );
        assert_eq!(plan[1].file_name(&c), "C2-E2_E2.wav");
        assert_eq!(plan[2].file_name(&c), "C2-E2_chord.wav");
        assert_eq!(plan[2].check_midi(&c), 36);
        assert_eq!(silence_file_name(&c), "C2-E2_silence.wav");
    }

    #[test]
    fn bass_chords_get_long_takes() {
        assert_eq!(Chord::parse("c2-e2-g2").unwrap().take_secs(), 15.0);
        assert_eq!(Chord::parse("c1-e1-g1").unwrap().take_secs(), 20.0);
    }
}
