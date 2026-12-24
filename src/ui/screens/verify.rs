//! "Verify note"'s panel: what the tuning screen shows, in place of the
//! instructions and the needle, while a note's takes are recorded and
//! analysed, then the report.

use ratatui::{
    style::Modifier,
    text::{Line, Span},
};

use crate::audio::verify::ValueSource;
use crate::audio::Recorder;
use crate::tuning::chord_advice::ChordAim;
use crate::tuning::verification::{
    string_name, Overtones, Phase, Reason, Report, Room, StringReading, Verification, AIM_CENTS,
};
use crate::ui::screens::tuning::VerifyPanel;
use crate::ui::theme::Theme;

/// What the microphone hears while a take waits for [Space]: the last
/// confident reading.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Heard {
    /// Cents from the note's target.
    pub cents: f32,
    /// The detection's confidence (0-1).
    pub confidence: f32,
}

/// Before [Space]: strike the key to check it is the one expected, as the
/// tuning screen's first step shows (a key next to it reads a semitone or
/// two off; the detector looks two semitones around the target).
fn heard_lines(v: &Verification, heard: Option<Heard>, lines: &mut Vec<Line<'static>>) {
    lines.push(Line::from(""));
    let Some(h) = heard else {
        lines.push(Line::from(Span::styled(
            format!("Check the key: strike {} once, nothing heard yet.", v.note),
            Theme::muted(),
        )));
        return;
    };
    let steps = (h.cents / 100.0).round() as i32;
    let bar = {
        let n = (h.confidence.clamp(0.0, 1.0) * 12.0).round() as usize;
        format!("{}{}", "█".repeat(n), "░".repeat(12 - n))
    };
    if steps == 0 {
        lines.push(Line::from(vec![
            Span::styled(
                format!("Heard {}: the right key ({:+.0} c)  ", v.note, h.cents),
                Theme::in_tune(),
            ),
            Span::styled(bar, Theme::accent()),
        ]));
    } else {
        let midi = (v.midi as i32 + steps).clamp(21, 108) as u8;
        lines.push(Line::from(vec![
            Span::styled(
                format!(
                    "Heard {}, not {}: check the key  ",
                    crate::tuning::pitch_advice::note_name(midi),
                    v.note
                ),
                Theme::warning().add_modifier(Modifier::BOLD),
            ),
            Span::styled(bar, Theme::muted()),
        ]));
    }
}

/// Where a verification's report leads, by its keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    /// The session's own note: [N] counts it done, [Enter] tunes it again.
    SessionNote,
    /// Another note: [F] fixes it, [Enter] goes back to the session.
    OtherNote,
    /// Check Piano: [Enter] goes on to the next key.
    Tour,
}

/// The panel for `v` as it stands (`recorder`: for the time left; `heard`:
/// what the microphone hears, shown before [Space]; `exit`: the report's
/// keys).
pub fn panel(
    v: &Verification,
    recorder: &Recorder,
    heard: Option<Heard>,
    exit: Exit,
) -> VerifyPanel {
    let mut lines: Vec<Line<'static>> = Vec::new();
    let title = |text: String| Line::from(Span::styled(text, Theme::title()));
    let current = v.current();
    let take_line = |lines: &mut Vec<Line<'static>>| {
        if let Some((take, i, n)) = current {
            lines.push(title(format!("Verify {} · take {} of {}", v.note, i, n)));
            lines.push(Line::from(take.instruction(v.strings)));
        }
    };
    let help = match v.phase() {
        Phase::Ready => {
            take_line(&mut lines);
            lines.push(Line::from(""));
            let secs = current.map_or(0.0, |(t, _, _)| t.secs(v.midi));
            lines.push(Line::from(format!(
                "[Space] starts a {:.0} s take: then strike once, firmly, and let it ring.",
                secs
            )));
            if current.is_some_and(|(_, i, _)| i == 1) {
                lines.push(Line::from(Span::styled(FIRST_TAKE_HINT, Theme::muted())));
            }
            heard_lines(v, heard, &mut lines);
            "[Space] Record  [B] Previous take  [Esc] Leave".to_string()
        }
        Phase::Recording => {
            take_line(&mut lines);
            lines.push(Line::from(""));
            let strike = Line::from(Span::styled(
                format!("Strike!  Let it ring...  {:.1} s", v.seconds_left(recorder)),
                Theme::in_tune().add_modifier(Modifier::BOLD),
            ));
            match v.room(recorder) {
                None => lines.push(strike),
                Some(room) => {
                    match room {
                        Room::Listening => lines.push(Line::from(Span::styled(
                            "Listening to the room...  wait.",
                            Theme::warning().add_modifier(Modifier::BOLD),
                        ))),
                        Room::Heard => lines.push(strike),
                        Room::StruckTooSoon => lines.push(Line::from(Span::styled(
                            "Struck too soon: the room wasn't heard alone. [R] restarts this take.",
                            Theme::warning().add_modifier(Modifier::BOLD),
                        ))),
                    }
                    lines.push(Line::from(Span::styled(FIRST_TAKE_HINT, Theme::muted())));
                }
            }
            "[R] Restart this take  [Esc] Leave".to_string()
        }
        Phase::Problem(problems) => {
            take_line(&mut lines);
            lines.push(Line::from(""));
            for p in problems {
                lines.push(Line::from(Span::styled(
                    format!("! {}", p.describe()),
                    Theme::warning(),
                )));
            }
            heard_lines(v, heard, &mut lines);
            "[Space] Record it again  [G] Keep it anyway  [B] Previous take  [Esc] Leave"
                .to_string()
        }
        Phase::Analyzing => {
            lines.push(title(format!("Verify {}", v.note)));
            lines.push(Line::from(""));
            lines.push(Line::from("Analysing the takes..."));
            "[Esc] Leave".to_string()
        }
        Phase::Failed(e) => {
            lines.push(title(format!("Verify {}", v.note)));
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                format!("! The analysis failed: {}", e),
                Theme::warning(),
            )));
            "[V] Verify again  [Esc] Leave".to_string()
        }
        Phase::Done(report) => {
            report_lines(report, &mut lines);
            let redo = if report.strings > 1 && report.beats_measurable {
                "unison"
            } else {
                "last take"
            };
            match exit {
                Exit::SessionNote => format!(
                    "[N] Done, next note  [Enter] Tune it again  [B] Redo the {redo}  [V] Verify again"
                ),
                Exit::OtherNote => format!(
                    "[F] Fix this note  [Enter] Back to the session  [B] Redo the {redo}  [V] Verify again"
                ),
                Exit::Tour => format!(
                    "[Enter] Next note  [B] Redo the {redo}  [V] Verify again  [Esc] Stop (resumes later)"
                ),
            }
        }
    };
    VerifyPanel { lines, help }
}

/// The report: each string, the unison, then the verdict.
fn report_lines(report: &Report, lines: &mut Vec<Line<'static>>) {
    lines.push(Line::from(Span::styled(
        format!("{} · verification", report.note),
        Theme::title(),
    )));
    let others = |string: u8| -> Option<f64> {
        let o: Vec<f64> = report
            .readings
            .iter()
            .filter(|r| r.string != string)
            .map(|r| r.cents)
            .collect();
        (!o.is_empty()).then(|| o.iter().sum::<f64>() / o.len() as f64)
    };
    for r in &report.readings {
        let name = if report.strings > 1 {
            format!("{} {}", r.string, string_name(r.string, report.strings))
        } else {
            "note".to_string()
        };
        let advice = report.advice.iter().find(|a| a.string == r.string);
        // Judged around the chords' aim: off that aim, not the model's.
        let (aim, what) = match report.chord.as_ref().filter(|c| c.judged) {
            Some(c) => (c.shift, "the chord's aim"),
            None => (0.0, "the target"),
        };
        let (comment, style) = match advice.map(|a| a.reason) {
            Some(Reason::OffTarget) => (
                format!(
                    "{:.1} c {} {what}",
                    (r.cents - aim).abs(),
                    if r.cents < aim { "below" } else { "above" }
                ),
                Theme::out_of_tune(),
            ),
            Some(Reason::AwayFromOthers) => {
                let d = r.cents - others(r.string).unwrap_or(0.0);
                (
                    format!(
                        "{:.1} c {} the others",
                        d.abs(),
                        if d < 0.0 { "below" } else { "above" }
                    ),
                    Theme::warning(),
                )
            }
            Some(Reason::Overtones) => (
                "overtones apart from the other string's".to_string(),
                Theme::warning(),
            ),
            None => ("ok".to_string(), Theme::in_tune()),
        };
        lines.push(Line::from(vec![
            Span::raw(format!("  {:<10}", name)),
            Span::raw(format!("{:>+6.1} c   ", r.cents)),
            Span::styled(comment, style),
            Span::styled(source_tag(r), Theme::muted()),
        ]));
    }
    if report.strings > 1 && report.beats_measurable {
        let beats = match report.unison_gap {
            Some(g) if g > crate::tuning::verification::SPREAD_LIMIT_CENTS => {
                (format!("beats {:.1} c", g), Theme::warning())
            }
            Some(g) => (format!("beats {:.1} c, fine", g), Theme::in_tune()),
            None => match report.unison_faint {
                Some(f) => (format!("faint beats {:.1} c", f), Theme::muted()),
                None => ("no beats".to_string(), Theme::in_tune()),
            },
        };
        // Below C3 the unison has no pitch of its own (see Report::build).
        let value = match report.unison_cents {
            Some(c) => format!("{:>+6.1} c   ", c),
            None if report.is_bass() => " ".repeat(11),
            None => "    -   ".to_string(),
        };
        lines.push(Line::from(vec![
            Span::raw(format!("  {:<10}", "unison")),
            Span::raw(value),
            Span::styled(beats.0, beats.1),
        ]));
    }
    lines.push(Line::from(""));
    if report.readings.is_empty() {
        lines.push(Line::from(Span::styled(
            "No take could be read: verify again.",
            Theme::warning(),
        )));
    } else if report.advice.is_empty() && !report.unison_beats() {
        lines.push(Line::from(Span::styled(
            "In tune.",
            Theme::in_tune().add_modifier(Modifier::BOLD),
        )));
    }
    for a in &report.advice {
        let which = if report.strings > 1 {
            format!("{} string", string_name(a.string, report.strings))
        } else {
            "the note".to_string()
        };
        lines.push(Line::from(Span::styled(
            format!(
                "Touch up the {}: {}{}{}.",
                which,
                bring(a.now, a.aim),
                swings(report, a.string),
                by_ear(report, a.string)
            ),
            Theme::warning().add_modifier(Modifier::BOLD),
        )));
    }
    if let Some(c) = &report.chord {
        let (text, style) = if c.reached() {
            (
                format!(
                    "Chord {} compromise reached: the note at {:+.1} c, its aim {:+.1} c from the model's target.",
                    c.chords, c.mean, c.shift
                ),
                Theme::in_tune(),
            )
        } else if c.judged {
            (
                format!(
                    "Chord {}: its aim is {:+.1} c from the model's target, the note at {:+.1} c. The strings are judged around that aim.",
                    c.chords, c.shift, c.mean
                ),
                Theme::warning(),
            )
        } else {
            (
                format!(
                    "Chord {} compromise not reached: the note at {:+.1} c, the chord's aim {:+.1} c from the model's target (fine if left on purpose).",
                    c.chords, c.mean, c.shift
                ),
                Theme::muted(),
            )
        };
        lines.push(Line::from(Span::styled(text, style)));
    }
    if report.advice.is_empty()
        && report.unison_beats()
        && report.overtone_beats.is_none()
        && report.overtone_agree.is_none()
    {
        // E2 to B2, Dec. 2026: no string beat alone on partials 2-5; the
        // unison's beats (1.4 to 5 c) came from overtones that don't line
        // up between the two strings, the needle reading them together.
        let text = if report.is_bass() || !report.overtone_gaps.is_empty() {
            "The unison beats although the needle reads the strings together: their overtones don't line up (the strings differ), no peg position lines them all up. Each string is in tolerance, it can stay."
        } else {
            "The unison beats although each string reads close: listen, and touch up if needed."
        };
        lines.push(Line::from(Span::styled(text, Theme::warning())));
    }
    if let (Some((now, best)), true) = (report.overtone_beats, report.advice.is_empty()) {
        lines.push(Line::from(Span::styled(
            format!(
                "The strings sit at the compromise for their overtones, which run apart: about {best:.1} beats a second in the unison, {now:.1} lined up on the needle. They can stay."
            ),
            Theme::in_tune(),
        )));
    } else if let Some((now, best)) = report.overtone_beats {
        lines.push(Line::from(Span::styled(
            format!(
                "The two strings' overtones run apart: lined up on the needle, the unison beats up to {now:.1} times a second; at these aims, about {best:.1}. The needle is only a guide here: finish by ear, where the unison beats slowest."
            ),
            Theme::warning(),
        )));
    }
    if let Some((hz, k)) = report.overtone_agree {
        lines.push(Line::from(Span::styled(
            format!(
                "The two strings' overtones agree: lined up on the needle, the unison beats at most {hz:.1} times a second (partial {k}). No compromise needed."
            ),
            Theme::in_tune(),
        )));
    }
    if !report.overtone_gaps.is_empty()
        && (report.overtone_beats.is_some() || (report.advice.is_empty() && report.unison_beats()))
    {
        let gaps: Vec<String> = report
            .overtone_gaps
            .iter()
            .map(|(k, c)| format!("partial {k} {c:+.1} c"))
            .collect();
        lines.push(Line::from(Span::styled(
            format!(
                "Left string's overtones against the right one's: {}.",
                gaps.join(", ")
            ),
            Theme::muted(),
        )));
    }
    if !report.advice.is_empty()
        && report.strings > 1
        && report.beats_measurable
        && !report.unison_beats()
        && report.unison_faint.is_none()
        && !report.advice.iter().any(|a| a.reason == Reason::Overtones)
    {
        lines.push(Line::from(Span::styled(
            "No beats in the unison only means the strings sound together, not that they are at the target: the strings' lines tell that.",
            Theme::muted(),
        )));
    }
    for (source, text) in LEGEND {
        if report.readings.iter().any(|r| r.source == source) {
            lines.push(Line::from(Span::styled(text.to_string(), Theme::muted())));
        }
    }
    if let Some((k, hz)) = report.unison_room_tone {
        lines.push(Line::from(Span::styled(
            format!(
                "A steady sound near {hz:.0} Hz in the room (a fridge, a fan?) made partial {k} seem to beat: left out. Verify again once it stops, if you can."
            ),
            Theme::warning(),
        )));
    }
    if report.is_bass() && report.strings > 1 && report.beats_measurable {
        lines.push(Line::from(Span::styled(
            "Bass note: the unison is judged by its beats only; the note's value is the strings' mean.",
            Theme::muted(),
        )));
    }
    if let Some(folder) = &report.recordings {
        lines.push(Line::from(Span::styled(
            format!("Takes kept in {}", crate::ui::short_path_str(folder)),
            Theme::muted(),
        )));
    }
}

/// Under the first take, before and while it records.
const FIRST_TAKE_HINT: &str =
    "First take: wait about half a second after [Space] before striking, so the room is heard alone.";

/// For a string sounding two pitches: how to read the needle on it.
fn swings(report: &Report, string: u8) -> &'static str {
    if report
        .readings
        .iter()
        .any(|r| r.string == string && r.source == ValueSource::TwoPitches)
    {
        " (it sounds two pitches: the needle swings between two values, aim their middle)"
    } else {
        ""
    }
}

/// For a string moved to split two strings' overtones: finish by ear.
fn by_ear(report: &Report, string: u8) -> &'static str {
    if report
        .advice
        .iter()
        .any(|a| a.string == string && a.reason == Reason::Overtones)
    {
        ", then play both strings and stop where the unison beats slowest"
    } else {
        ""
    }
}

/// Where to bring a string read at `now` (cents), and which way: down
/// means going a little below `aim` and back up, so the pin sets rising.
fn bring(now: f64, aim: f64) -> String {
    if aim < now {
        format!(
            "bring it down to about {:+.1} c on the needle: go a little below, then back up to it",
            aim
        )
    } else {
        format!(
            "bring it up to about {:+.1} c on the needle, finishing upward",
            aim
        )
    }
}

/// What the tag after a reading means, one line each, shown under the
/// report for the tags it carries.
const LEGEND: [(ValueSource, &str); 4] = [
    (
        ValueSource::Needle,
        "(needle): below C3, read the way the needle reads it, over the take (a wound string's partials are too irregular to work it out from them).",
    ),
    (
        ValueSource::Model,
        "(estimated): below C6, the string's pitch wavered during the take, so it is worked out from all its partials together (in the bass, when the needle couldn't read it).",
    ),
    (
        ValueSource::Upper,
        "(overtones): from C3 to B4 the needle follows partials 2-4, the overtones, and so does this reading.",
    ),
    (
        ValueSource::TwoPitches,
        "(two pitches): the string sounds two close pitches at once (false beats: a bridge or string defect). The value is halfway between; a touch-up is advised only when both pitches are off target on the same side, nothing can read it closer.",
    ),
];

/// The tag after a reading: how it was read, when not straight off its
/// own peak (see [`LEGEND`]).
fn source_tag(r: &StringReading) -> String {
    match r.source {
        ValueSource::Peak => String::new(),
        ValueSource::Model => "  (estimated)".to_string(),
        ValueSource::Upper => "  (overtones)".to_string(),
        ValueSource::Needle => "  (needle)".to_string(),
        ValueSource::TwoPitches => match r.apart {
            Some(a) => format!("  (two pitches, {:.0} c apart)", a),
            None => "  (two pitches)".to_string(),
        },
    }
}

/// "19 Dec. 09h21": when a report was made, in local time.
fn when(report: &Report) -> String {
    report
        .at
        .with_timezone(&chrono::Local)
        .format("%-d %b. %Hh%M")
        .to_string()
}

/// Under the needle while a note is tuned: what its last verification
/// says of its two strings' overtones, and when it was made. The
/// needle's target stays the curve's: a compromise's aims are read off it.
pub fn stored_advice(report: Option<&Report>, chord: Option<&ChordAim>) -> Option<Line<'static>> {
    let from = report.map(|r| format!("verification of {}", when(r)));
    let overtones = report.and_then(Report::overtones);
    match (overtones, chord) {
        (Some(Overtones::Compromise { aims, best_hz, .. }), Some(c)) => {
            let both = |a: f64| a - AIM_CENTS + c.shift;
            Some(Line::from(Span::styled(
                format!(
                    "Aims, each string alone on the needle: unison L {:+.1} R {:+.1} ({}) · chord {} {:+.1} (every string) · both L {:+.1} R {:+.1}. Then both strings: stop where the unison beats slowest (about {best_hz:.1} a second).",
                    aims[0].1,
                    aims[1].1,
                    from.unwrap_or_default(),
                    c.chords,
                    c.shift,
                    both(aims[0].1),
                    both(aims[1].1),
                ),
                Theme::warning(),
            )))
        }
        (Some(Overtones::Compromise { aims, best_hz, .. }), None) => Some(Line::from(Span::styled(
            format!(
                "Compromise ({}): left string {:+.1} c, right string {:+.1} c, each alone on the needle; then both, stop where the unison beats slowest (about {best_hz:.1} a second).",
                from.unwrap_or_default(),
                aims[0].1, aims[1].1
            ),
            Theme::warning(),
        ))),
        (agree, Some(c)) => {
            let unison = match (agree, &from) {
                (Some(Overtones::Agree { .. }), Some(f)) => format!(" Overtones agree ({f})."),
                _ => String::new(),
            };
            Some(Line::from(Span::styled(
                format!(
                    "Chord {}: every string at {:+.1} c on the needle (its 0 is the model's target).{unison}",
                    c.chords, c.shift
                ),
                Theme::warning(),
            )))
        }
        (Some(Overtones::Agree { .. }), None) => Some(Line::from(Span::styled(
            format!(
                "Overtones agree ({}): each string to the needle's target.",
                from.unwrap_or_default()
            ),
            Theme::muted(),
        ))),
        (None, None) => None,
    }
}

/// After the last string of a note (`readings`: each tuned step's last
/// reading), before going on: verify it, or not.
pub fn tuned_panel(
    note: &str,
    readings: &[(String, f32)],
    advice: Option<Line<'static>>,
    fixing: bool,
) -> VerifyPanel {
    let mut lines = vec![
        Line::from(Span::styled(format!("{note} · tuned"), Theme::title())),
        Line::from(""),
    ];
    for (what, cents) in readings {
        lines.push(Line::from(format!("  {what:<26}{cents:>+6.1} c")));
    }
    if let Some(advice) = advice {
        lines.push(Line::from(""));
        lines.push(advice);
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        "[V] verifies it: each string alone, then the unison, recorded and analysed.",
        Theme::muted(),
    )));
    let help = if fixing {
        "[V] Verify it  [Enter] Back to the session  [B] Back to its strings"
    } else {
        "[V] Verify it  [N] Done, next note  [B] Back to its strings"
    };
    VerifyPanel {
        lines,
        help: help.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tuning::verification::Advice;

    fn text(panel: &VerifyPanel) -> String {
        panel
            .lines
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
                    + "\n"
            })
            .collect()
    }

    fn report(advice: Vec<Advice>) -> Report {
        let r = |string, cents| StringReading {
            string,
            cents,
            source: crate::audio::verify::ValueSource::Peak,
            apart: None,
        };
        Report {
            note: "B5".into(),
            midi: 83,
            target_hz: 989.44,
            strings: 3,
            tolerance: 2.0,
            readings: vec![r(1, 0.2), r(2, -0.9), r(3, 0.8)],
            unison_cents: Some(0.7),
            unison_gap: Some(0.6),
            unison_faint: None,
            unison_room_tone: None,
            beats_measurable: false,
            advice,
            overtone_gaps: vec![],
            overtone_beats: None,
            overtone_agree: None,
            chord: None,
            recordings: None,
            at: chrono::Utc::now(),
        }
    }

    #[test]
    fn the_report_tells_whether_the_chords_aim_is_reached() {
        use crate::tuning::verification::ChordCheck;
        let mut r = report(vec![]);
        r.chord = Some(ChordCheck {
            chords: "C2-E2-G2".into(),
            shift: -2.5,
            mean: -2.3,
            judged: true,
        });
        let t = lines_of(&r);
        assert!(t.contains("Chord C2-E2-G2 compromise reached"), "{t}");
        r.chord = Some(ChordCheck {
            chords: "C2-E2-G2".into(),
            shift: -2.5,
            mean: 0.4,
            judged: false,
        });
        let t = lines_of(&r);
        assert!(
            t.contains("compromise not reached: the note at +0.4 c"),
            "{t}"
        );
        assert!(t.contains("fine if left on purpose"), "{t}");
        // Judged around it, a string off: off the chord's aim.
        r.chord = Some(ChordCheck {
            chords: "C2-E2-G2".into(),
            shift: -2.5,
            mean: -4.0,
            judged: true,
        });
        r.advice = vec![Advice {
            string: 2,
            now: -0.9,
            aim: -2.5,
            reason: Reason::OffTarget,
        }];
        let t = lines_of(&r);
        assert!(t.contains("1.6 c above the chord's aim"), "{t}");
    }

    #[test]
    fn the_line_under_the_needle_tells_each_compromise_and_both() {
        let chord = ChordAim {
            shift: -2.5,
            chords: "C2-E2-G2".into(),
        };
        let line = |r: Option<&Report>, c: Option<&ChordAim>| {
            stored_advice(r, c)
                .map(|l| l.to_string())
                .unwrap_or_default()
        };
        // D#2, 18 Dec. 2026: a unison compromise (+5.0 / -4.0).
        let mut r = report(vec![]);
        r.midi = 39;
        r.target_hz = 77.24;
        r.strings = 2;
        r.readings.truncate(2);
        for (x, c) in r.readings.iter_mut().zip([-0.69, 0.66]) {
            x.source = crate::audio::verify::ValueSource::Needle;
            x.cents = c;
        }
        r.overtone_gaps = vec![(2, -1.4), (3, -5.2), (4, -9.0), (5, -13.4)];
        let t = line(Some(&r), None);
        assert!(t.contains("left string +5.0 c, right string -4.0 c"), "{t}");
        let t = line(Some(&r), Some(&chord));
        assert!(t.contains("unison L +5.0 R -4.0"), "{t}");
        assert!(t.contains("chord C2-E2-G2 -2.5 (every string)"), "{t}");
        assert!(t.contains("both L +2.0 R -7.0"), "{t}");
        // The chord alone.
        let t = line(None, Some(&chord));
        assert!(t.contains("Chord C2-E2-G2: every string at -2.5 c"), "{t}");
        // Overtones that agree, and the chord.
        r.overtone_gaps = vec![(2, -0.3), (3, 0.7), (4, -0.4), (5, -0.5)];
        let t = line(Some(&r), Some(&chord));
        assert!(
            t.contains("every string at -2.5 c") && t.contains("Overtones agree"),
            "{t}"
        );
        assert_eq!(line(None, None), "");
    }

    #[test]
    fn the_first_take_asks_for_the_left_string_and_space() {
        let v = Verification::new("B5", 83, 989.44, 3, 2.0, 48_000, None);
        let p = panel(&v, &Recorder::new(), None, Exit::SessionNote);
        let t = text(&p);
        assert!(
            t.contains("Verify B5 · take 1 of 3"),
            "no unison above A5: {t}"
        );
        assert!(t.contains("Left string alone: mute the others."), "{t}");
        assert!(p.help.contains("[Space] Record"), "{}", p.help);
        assert!(t.contains("wait about half a second after [Space]"), "{t}");
    }

    #[test]
    fn the_first_take_keeps_its_hint_while_recording() {
        let recorder = Recorder::new();
        let mut v = Verification::new("E3", 52, 164.8, 2, 2.0, 48_000, None);
        v.start(&recorder, std::time::Instant::now());
        recorder.push(&vec![0.001f32; 4_800]);
        let t = text(&panel(&v, &recorder, None, Exit::SessionNote));
        assert!(t.contains("Listening to the room"), "{t}");
        assert!(!t.contains("Strike!"), "{t}");
        assert!(t.contains("wait about half a second after [Space]"), "{t}");
        recorder.push(&vec![0.001f32; 24_000]);
        let t = text(&panel(&v, &recorder, None, Exit::SessionNote));
        assert!(t.contains("Strike!"), "{t}");
        assert!(t.contains("wait about half a second after [Space]"), "{t}");
    }

    fn lines_of(r: &Report) -> String {
        let mut lines = Vec::new();
        report_lines(r, &mut lines);
        text(&VerifyPanel {
            lines,
            help: String::new(),
        })
    }

    #[test]
    fn a_bass_unison_shows_its_beats_not_a_pitch() {
        // F#2, 18 Dec. 2026: the unison read -2.7 c "clean" next to strings
        // at +0.1 and +0.2 on the needle.
        let mut r = report(vec![]);
        r.midi = 42;
        r.strings = 2;
        r.readings.truncate(2);
        r.unison_cents = None;
        r.unison_gap = None;
        r.beats_measurable = true;
        let t = lines_of(&r);
        let unison = t.lines().find(|l| l.contains("unison")).unwrap();
        assert!(unison.contains("no beats"), "{t}");
        assert!(!unison.contains(" c") && !unison.contains('-'), "{t}");
        assert!(t.contains("judged by its beats only"), "{t}");
        assert!(t.contains("In tune"), "{t}");
    }

    #[test]
    fn bass_beats_with_strings_together_show_the_overtones() {
        // B2, 17 Dec. 2026: 1.4 c of beats, the needle 0.6 c apart.
        let mut r = report(vec![]);
        r.midi = 47;
        r.strings = 2;
        r.readings.truncate(2);
        r.unison_cents = None;
        r.unison_gap = Some(1.4);
        r.beats_measurable = true;
        let t = lines_of(&r);
        assert!(t.contains("beats 1.4 c"), "{t}");
        assert!(t.contains("overtones don't line up"), "{t}");
        assert!(t.contains("it can stay"), "{t}");
        assert!(!t.contains("Left string's overtones"), "{t}");
        // E2, 18 Dec. 2026.
        r.unison_gap = Some(4.95);
        r.overtone_gaps = vec![(2, -3.9), (3, 2.6), (4, 5.2), (5, 5.9)];
        let t = lines_of(&r);
        assert!(
            t.contains("Left string's overtones against the right one's: partial 2 -3.9 c, partial 3 +2.6 c, partial 4 +5.2 c, partial 5 +5.9 c."),
            "{t}"
        );
        // C3, 19 Dec. 2026: two strings above the bass, overtones apart.
        r.midi = 48;
        let t = lines_of(&r);
        assert!(t.contains("overtones don't line up"), "{t}");
        assert!(t.contains("Left string's overtones"), "{t}");
        // Without the strings' overtones: listen.
        r.midi = 60;
        r.overtone_gaps.clear();
        let t = lines_of(&r);
        assert!(!t.contains("overtones don't line up"), "{t}");
        assert!(t.contains("listen, and touch up"), "{t}");
    }

    #[test]
    fn a_compromise_says_to_finish_by_ear() {
        let mut r = report(vec![
            Advice {
                string: 1,
                now: 0.3,
                aim: 5.0,
                reason: Reason::Overtones,
            },
            Advice {
                string: 2,
                now: 0.9,
                aim: -4.0,
                reason: Reason::Overtones,
            },
        ]);
        r.midi = 39;
        r.strings = 2;
        r.readings.truncate(2);
        r.unison_cents = None;
        r.unison_gap = Some(13.0);
        r.beats_measurable = true;
        r.overtone_gaps = vec![(2, -0.7), (3, -4.1), (4, -7.9), (5, -12.5)];
        r.overtone_beats = Some((2.8, 0.8));
        let t = lines_of(&r);
        assert!(t.contains("overtones apart from the other string's"), "{t}");
        assert!(t.contains("bring it up to about +5.0 c"), "{t}");
        assert!(t.contains("bring it down to about -4.0 c"), "{t}");
        assert!(t.contains("stop where the unison beats slowest"), "{t}");
        assert!(
            t.contains("beats up to 2.8 times a second; at these aims, about 0.8"),
            "{t}"
        );
        assert!(t.contains("partial 5 -12.5 c"), "{t}");
        assert!(!t.contains("it can stay"), "{t}");
    }

    #[test]
    fn strings_at_the_compromise_are_told_they_can_stay() {
        let mut r = report(vec![]);
        r.midi = 39;
        r.strings = 2;
        r.readings.truncate(2);
        r.unison_cents = None;
        r.unison_gap = Some(4.8);
        r.beats_measurable = true;
        r.overtone_gaps = vec![(2, 8.5), (3, 5.1), (4, 1.5), (5, -3.2)];
        r.overtone_beats = Some((3.0, 0.8));
        let t = lines_of(&r);
        assert!(t.contains("sit at the compromise"), "{t}");
        assert!(t.contains("They can stay"), "{t}");
        assert!(!t.contains("the needle reads the strings together"), "{t}");
        assert!(t.contains("partial 2 +8.5 c"), "{t}");
    }

    #[test]
    fn overtones_that_agree_are_told_so() {
        // C#2, 19 Dec. 2026, 08h03.
        let mut r = report(vec![]);
        r.midi = 37;
        r.strings = 2;
        r.readings.truncate(2);
        r.unison_cents = None;
        r.unison_gap = Some(5.5);
        r.beats_measurable = true;
        r.overtone_gaps = vec![(2, -0.3), (3, 0.7), (4, -2.1), (5, -5.3)];
        r.overtone_agree = Some((0.9, 5));
        let t = lines_of(&r);
        assert!(
            t.contains("The two strings' overtones agree: lined up on the needle, the unison beats at most 0.9 times a second (partial 5). No compromise needed."),
            "{t}"
        );
        assert!(!t.contains("no peg position"), "{t}");
    }

    #[test]
    fn a_steady_room_sound_is_named() {
        let mut r = report(vec![]);
        r.midi = 38;
        r.unison_room_tone = Some((4, 296.86));
        let t = lines_of(&r);
        assert!(
            t.contains("A steady sound near 297 Hz in the room (a fridge, a fan?) made partial 4 seem to beat: left out."),
            "{t}"
        );
    }

    #[test]
    fn a_faint_bass_beat_is_shown_as_such() {
        // D2, 18 Dec. 2026, 21h07: 6.5 c on partial 5, 9 % swing.
        let mut r = report(vec![Advice {
            string: 2,
            now: 0.8,
            aim: 2.5,
            reason: Reason::Overtones,
        }]);
        r.midi = 38;
        r.strings = 2;
        r.readings.truncate(2);
        r.unison_cents = None;
        r.unison_gap = None;
        r.unison_faint = Some(6.5);
        r.beats_measurable = true;
        let t = lines_of(&r);
        assert!(t.contains("faint beats 6.5 c"), "{t}");
        assert!(!t.contains("no beats"), "{t}");
        assert!(!t.contains("not that they are at the target"), "{t}");
        // A compromise without any beat found: no pitch reminder either.
        r.unison_faint = None;
        let t = lines_of(&r);
        assert!(t.contains("no beats"), "{t}");
        assert!(!t.contains("not that they are at the target"), "{t}");
    }

    #[test]
    fn no_beats_next_to_a_touch_up_says_it_is_not_the_pitch() {
        let mut r = report(vec![Advice {
            string: 1,
            now: 3.0,
            aim: 0.5,
            reason: Reason::OffTarget,
        }]);
        r.beats_measurable = true;
        r.unison_gap = None;
        let t = lines_of(&r);
        assert!(t.contains("not that they are at the target"), "{t}");
        r.advice.clear();
        let t = lines_of(&r);
        assert!(!t.contains("not that they are at the target"), "{t}");
    }

    #[test]
    fn a_needle_reading_is_tagged_and_explained() {
        let mut r = report(vec![]);
        r.midi = 45;
        for x in &mut r.readings {
            x.source = crate::audio::verify::ValueSource::Needle;
        }
        let t = lines_of(&r);
        assert!(t.contains("(needle)"), "{t}");
        assert!(t.contains("read the way the needle reads it"), "{t}");
    }

    #[test]
    fn a_report_names_the_string_to_touch_up() {
        let mut lines = Vec::new();
        report_lines(
            &report(vec![Advice {
                string: 2,
                now: -0.9,
                aim: 0.5,
                reason: Reason::AwayFromOthers,
            }]),
            &mut lines,
        );
        let t = text(&VerifyPanel {
            lines,
            help: String::new(),
        });
        assert!(t.contains("2 center"), "{t}");
        assert!(t.contains("1.4 c below the others"), "{t}");
        assert!(
            t.contains("Touch up the center string: bring it up to about +0.5 c"),
            "{t}"
        );
        assert!(!t.contains("unison"), "no unison line above A5: {t}");
    }

    #[test]
    fn a_string_with_two_pitches_is_aimed_by_their_middle() {
        let mut r = report(vec![Advice {
            string: 2,
            now: 7.6,
            aim: 0.5,
            reason: Reason::OffTarget,
        }]);
        r.readings[1].cents = 7.6;
        r.readings[1].source = ValueSource::TwoPitches;
        r.readings[1].apart = Some(8.7);
        let mut lines = Vec::new();
        report_lines(&r, &mut lines);
        let t = text(&VerifyPanel {
            lines,
            help: String::new(),
        });
        assert!(t.contains("7.6 c above the target"), "{t}");
        assert!(t.contains("aim their middle"), "{t}");
    }

    #[test]
    fn a_tag_comes_with_its_legend() {
        let mut r = report(vec![]);
        r.readings[0].source = ValueSource::TwoPitches;
        r.readings[0].apart = Some(7.4);
        let mut lines = Vec::new();
        report_lines(&r, &mut lines);
        let t = text(&VerifyPanel {
            lines,
            help: String::new(),
        });
        assert!(t.contains("(two pitches, 7 c apart)"), "{t}");
        assert!(t.contains("(two pitches): the string sounds"), "{t}");
        assert!(!t.contains("(estimated):"), "{t}");
    }

    #[test]
    fn a_clean_report_says_so() {
        let mut lines = Vec::new();
        report_lines(&report(vec![]), &mut lines);
        let t = text(&VerifyPanel {
            lines,
            help: String::new(),
        });
        assert!(t.contains("In tune."), "{t}");
    }

    #[test]
    fn a_string_above_the_target_is_said_to_go_down() {
        let mut r = report(vec![Advice {
            string: 2,
            now: 2.1,
            aim: 0.5,
            reason: Reason::OffTarget,
        }]);
        r.readings[1].cents = 2.1;
        let mut lines = Vec::new();
        report_lines(&r, &mut lines);
        let t = text(&VerifyPanel {
            lines,
            help: String::new(),
        });
        assert!(t.contains("2.1 c above the target"), "{t}");
        assert!(t.contains("bring it down to about +0.5 c"), "{t}");
    }
}
