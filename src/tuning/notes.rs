//! 88-key piano note definitions.

/// A piano note with its properties.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Note {
    /// MIDI note number (21 = A0, 108 = C8).
    pub midi: u8,
    /// Note name (e.g., "A", "C#").
    pub name: &'static str,
    /// Octave number.
    pub octave: i8,
    /// Number of strings for this note (1, 2, or 3).
    pub strings: u8,
}

impl Note {
    /// Create a new note.
    pub const fn new(midi: u8, name: &'static str, octave: i8, strings: u8) -> Self {
        Self {
            midi,
            name,
            octave,
            strings,
        }
    }

    /// Get display name (e.g., "A4", "C#5").
    pub fn display_name(&self) -> String {
        format!("{}{}", self.name, self.octave)
    }

    /// Check if this is a trichord (3 strings).
    pub fn is_trichord(&self) -> bool {
        self.strings == 3
    }

    /// Get note by MIDI number.
    pub fn from_midi(midi: u8) -> Option<&'static Note> {
        if !(21..=108).contains(&midi) {
            return None;
        }
        NOTES.get((midi - 21) as usize)
    }

    /// Get note by name (e.g., "A4", "C#5").
    pub fn from_name(name: &str) -> Option<&'static Note> {
        // PERF: parse name/octave instead of allocating a display_name
        // String per note while scanning.
        let digit_pos = name.find(|c: char| c.is_ascii_digit())?;
        let (note_name, octave_str) = name.split_at(digit_pos);
        let octave: i8 = octave_str.parse().ok()?;
        NOTES
            .iter()
            .find(|n| n.name == note_name && n.octave == octave)
    }
}

/// How many strings each note has, from the bass up: one string below
/// `two_from`, two from `two_from`, three from `three_from` (MIDI numbers).
/// It varies from piano to piano; the default is a common upright layout
/// (B1 and A3). Saved in the tuning file (`--strings`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Stringing {
    /// First note with 2 strings.
    pub two_from: u8,
    /// First note with 3 strings.
    pub three_from: u8,
}

impl Default for Stringing {
    fn default() -> Self {
        Self {
            two_from: 35,   // B1
            three_from: 57, // A3
        }
    }
}

impl Stringing {
    /// Strings of the note `midi` (1, 2 or 3).
    pub fn strings(&self, midi: u8) -> u8 {
        if midi >= self.three_from {
            3
        } else if midi >= self.two_from {
            2
        } else {
            1
        }
    }

    /// Whether both notes are on the keyboard, 2 strings starting at or
    /// below 3 strings.
    pub fn is_valid(&self) -> bool {
        (21..=108).contains(&self.two_from)
            && (21..=108).contains(&self.three_from)
            && self.two_from <= self.three_from
    }

    /// For display: "1 string up to B1, 2 from C2, 3 from G3".
    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        if self.two_from > 21 {
            parts.push(format!("1 string up to {}", name_of(self.two_from - 1)));
        }
        if self.three_from > self.two_from {
            parts.push(format!("2 from {}", name_of(self.two_from)));
        }
        parts.push(format!("3 from {}", name_of(self.three_from)));
        parts.join(", ")
    }

    /// Parse `--strings`: the first 2-string note and the first 3-string
    /// note, e.g. "C2,G3" (sharps or flats: "F#3", "Gb3").
    pub fn parse(s: &str) -> Result<Self, String> {
        let parts: Vec<&str> = s.split(',').map(str::trim).collect();
        let [two, three] = parts.as_slice() else {
            return Err(format!(
                "'{}': give the first 2-string note and the first 3-string note, e.g. C2,G3",
                s
            ));
        };
        let stringing = Self {
            two_from: parse_note(two)?,
            three_from: parse_note(three)?,
        };
        if !stringing.is_valid() {
            return Err(format!(
                "'{}': the first 2-string note must not be above the first 3-string note",
                s
            ));
        }
        Ok(stringing)
    }
}

/// "A0" ... "C8" for a MIDI number on the keyboard.
fn name_of(midi: u8) -> String {
    Note::from_midi(midi)
        .map(Note::display_name)
        .unwrap_or_else(|| format!("MIDI {}", midi))
}

/// A note name, A0 to C8: "C2", "f#3", "Gb3".
fn parse_note(text: &str) -> Result<u8, String> {
    let bad = || format!("'{}' is not a note from A0 to C8 (e.g. C2, F#3)", text);
    let mut chars = text.chars();
    let letter = chars.next().ok_or_else(bad)?.to_ascii_uppercase();
    let rest: String = chars.collect();
    let (accidental, octave) = match rest.chars().next() {
        Some('#') => (1i32, &rest[1..]),
        Some('b') => (-1, &rest[1..]),
        _ => (0, rest.as_str()),
    };
    let octave: i32 = octave.parse().map_err(|_| bad())?;
    let semitone = match letter {
        'C' => 0,
        'D' => 2,
        'E' => 4,
        'F' => 5,
        'G' => 7,
        'A' => 9,
        'B' => 11,
        _ => return Err(bad()),
    };
    let midi = 12 * (octave + 1) + semitone + accidental;
    if (21..=108).contains(&midi) {
        Ok(midi as u8)
    } else {
        Err(bad())
    }
}

/// Note names in chromatic order.
const NOTE_NAMES: [&str; 12] = [
    "A", "A#", "B", "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#",
];

/// Generate all 88 piano notes.
/// Piano range: A0 (MIDI 21) to C8 (MIDI 108)
///
/// String counts:
/// - A0 to Bb1 (MIDI 21-34): 1 string (monochord)
/// - B1 to G#3 (MIDI 35-56): 2 strings (bichord)
/// - A3 to C8 (MIDI 57-108): 3 strings (trichord)
const fn generate_notes() -> [Note; 88] {
    let mut notes = [Note::new(0, "", 0, 0); 88];
    let mut i = 0;

    while i < 88 {
        let midi = (i + 21) as u8;

        // Calculate octave and note index
        // MIDI 21 = A0, MIDI 24 = C1, etc.
        // A is at position 0 in our NOTE_NAMES array
        let semitones_from_a0 = i;
        let octave = if semitones_from_a0 < 3 {
            0 // A0, A#0, B0
        } else {
            ((semitones_from_a0 - 3) / 12 + 1) as i8
        };

        let note_idx = semitones_from_a0 % 12;

        // Determine string count
        // Bb1 (A#1) = MIDI 34, B1 = MIDI 35, A3 = MIDI 57
        let strings = if midi <= 34 {
            1 // A0-Bb1: monochord
        } else if midi <= 56 {
            2 // B1-G#3: bichord
        } else {
            3 // A3-C8: trichord
        };

        notes[i] = Note::new(midi, NOTE_NAMES[note_idx], octave, strings);
        i += 1;
    }

    notes
}

/// All 88 piano notes from A0 to C8.
pub static NOTES: [Note; 88] = generate_notes();

/// Get a note by index (0 = A0, 87 = C8).
pub fn note_at(index: usize) -> Option<&'static Note> {
    NOTES.get(index)
}

/// Total number of notes on a standard piano.
pub const NOTE_COUNT: usize = 88;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_stringing_default_matches_the_note_table() {
        let stringing = Stringing::default();
        for note in NOTES.iter() {
            assert_eq!(stringing.strings(note.midi), note.strings, "{:?}", note);
        }
    }

    #[test]
    fn test_stringing_of_a_willis_upright() {
        let willis = Stringing::parse("C2,G3").unwrap();
        assert_eq!(willis.two_from, 36);
        assert_eq!(willis.three_from, 55);
        assert_eq!(willis.strings(35), 1, "B1");
        assert_eq!(willis.strings(36), 2, "C2");
        assert_eq!(willis.strings(54), 2, "F#3");
        assert_eq!(willis.strings(55), 3, "G3");
        assert_eq!(willis.strings(56), 3, "G#3");
        assert_eq!(willis.describe(), "1 string up to B1, 2 from C2, 3 from G3");
    }

    #[test]
    fn test_stringing_parse_accepts_sharps_flats_and_rejects_nonsense() {
        assert_eq!(Stringing::parse("b1, a3").unwrap(), Stringing::default());
        assert_eq!(
            Stringing::parse("C#2,Gb3").unwrap(),
            Stringing {
                two_from: 37,
                three_from: 54
            }
        );
        for bad in ["C2", "C2,G3,A4", "H2,G3", "C9,C9", "G3,C2", "C2,"] {
            assert!(Stringing::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn test_note_count() {
        assert_eq!(NOTES.len(), 88);
    }

    #[test]
    fn test_first_note_a0() {
        let a0 = &NOTES[0];
        assert_eq!(a0.midi, 21);
        assert_eq!(a0.name, "A");
        assert_eq!(a0.octave, 0);
        assert_eq!(a0.strings, 1);
        assert_eq!(a0.display_name(), "A0");
    }

    #[test]
    fn test_last_note_c8() {
        let c8 = &NOTES[87];
        assert_eq!(c8.midi, 108);
        assert_eq!(c8.name, "C");
        assert_eq!(c8.octave, 8);
        assert_eq!(c8.strings, 3);
        assert_eq!(c8.display_name(), "C8");
    }

    #[test]
    fn test_middle_c() {
        // Middle C is C4, MIDI 60
        let c4 = Note::from_midi(60).expect("C4 should exist");
        assert_eq!(c4.name, "C");
        assert_eq!(c4.octave, 4);
        assert_eq!(c4.display_name(), "C4");
    }

    #[test]
    fn test_a4_concert_pitch() {
        // A4 is MIDI 69
        let a4 = Note::from_midi(69).expect("A4 should exist");
        assert_eq!(a4.name, "A");
        assert_eq!(a4.octave, 4);
        assert_eq!(a4.display_name(), "A4");
    }

    #[test]
    fn test_string_counts() {
        // Monochord: A0-Bb1 (MIDI 21-34)
        assert_eq!(Note::from_midi(21).unwrap().strings, 1); // A0
        assert_eq!(Note::from_midi(34).unwrap().strings, 1); // Bb1 (A#1)

        // Bichord: B1-G#3 (MIDI 35-56)
        assert_eq!(Note::from_midi(35).unwrap().strings, 2); // B1
        assert_eq!(Note::from_midi(56).unwrap().strings, 2); // G#3

        // Trichord: A3-C8 (MIDI 57-108)
        assert_eq!(Note::from_midi(57).unwrap().strings, 3); // A3
        assert_eq!(Note::from_midi(108).unwrap().strings, 3); // C8
    }

    #[test]
    fn test_from_name() {
        let a4 = Note::from_name("A4").expect("A4 should exist");
        assert_eq!(a4.midi, 69);

        let csharp5 = Note::from_name("C#5").expect("C#5 should exist");
        assert_eq!(csharp5.midi, 73);

        // Every display name round-trips.
        for note in NOTES.iter() {
            let found = Note::from_name(&note.display_name()).expect("round-trip");
            assert_eq!(found.midi, note.midi);
        }

        // Invalid names return None.
        assert!(Note::from_name("").is_none());
        assert!(Note::from_name("A").is_none());
        assert!(Note::from_name("X4").is_none());
        assert!(Note::from_name("A9").is_none());
    }

    #[test]
    fn test_trichord_detection() {
        assert!(!Note::from_midi(21).unwrap().is_trichord()); // A0 (monochord)
        assert!(!Note::from_midi(35).unwrap().is_trichord()); // B1 (bichord)
        assert!(!Note::from_midi(56).unwrap().is_trichord()); // G#3 (bichord)
        assert!(Note::from_midi(57).unwrap().is_trichord()); // A3 (trichord)
        assert!(Note::from_midi(69).unwrap().is_trichord()); // A4 (trichord)
    }

    #[test]
    fn test_midi_sequence() {
        // Verify MIDI numbers are sequential
        for (i, note) in NOTES.iter().enumerate() {
            assert_eq!(note.midi as usize, i + 21);
        }
    }

    #[test]
    fn test_chromatic_sequence() {
        // Check that notes follow chromatic order
        let expected_sequence = [
            ("A", 0),
            ("A#", 0),
            ("B", 0),
            ("C", 1),
            ("C#", 1),
            ("D", 1),
            ("D#", 1),
            ("E", 1),
            ("F", 1),
            ("F#", 1),
            ("G", 1),
            ("G#", 1),
            ("A", 1),
            ("A#", 1),
            ("B", 1),
            ("C", 2),
        ];

        for (i, &(name, octave)) in expected_sequence.iter().enumerate() {
            let note = &NOTES[i];
            assert_eq!(note.name, name, "Note {} should be {}", i, name);
            assert_eq!(
                note.octave, octave,
                "Note {} octave should be {}",
                i, octave
            );
        }
    }
}
