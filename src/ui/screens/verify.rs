//! "Verify note"'s panel: what the tuning screen shows, in place of the
//! instructions and the needle, while a note's takes are recorded and
//! analysed, then the report.

use ratatui::{
    style::Modifier,
    text::{Line, Span},
};

use crate::audio::verify::ValueSource;
use crate::audio::Recorder;
use crate::tuning::verification::{
    string_name, Phase, Reason, Report, Room, StringReading, Verification,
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

/// The panel for `v` as it stands (`recorder`: for the time left; `heard`:
/// what the microphone hears, shown before [Space]).
pub fn panel(v: &Verification, recorder: &Recorder, heard: Option<Heard>) -> VerifyPanel {
    let mut lines: Vec<Line<'static>> = Vec::new();
    let title = |text: String| Line::from(Span::styled(text, Theme::title()));
    let current = v.current();
    let take_line = |lines: &mut Vec<Line<'static>>| {
        if let Some((take, i, n)) = current {
            lines.push(title(format!("Verify {} · take {} of {}", v.note, i, n)));
            lines.push(Line::from(take.instruction(v.strings)));
        }
    };
    let tune = if v.strings > 1 {
        format!("[1-{}] Tune that string  ", v.strings)
    } else {
        "[1] Tune it  ".to_string()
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
            format!(
                "[Space] Record  {}[B] Previous take  [S] Skip verifying  [Esc] Back to tuning",
                tune
            )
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
            format!("{}[R] Restart this take  [Esc] Back to tuning", tune)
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
            format!("[Space] Record it again  {}[G] Keep it anyway  [B] Previous take  [Esc] Back to tuning", tune)
        }
        Phase::Analyzing => {
            lines.push(title(format!("Verify {}", v.note)));
            lines.push(Line::from(""));
            lines.push(Line::from("Analysing the takes..."));
            format!("{}[Esc] Back to tuning", tune)
        }
        Phase::Failed(e) => {
            lines.push(title(format!("Verify {}", v.note)));
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                format!("! The analysis failed: {}", e),
                Theme::warning(),
            )));
            format!(
                "{}[V] Verify again  [S] Skip verifying  [Esc] Back to tuning",
                tune
            )
        }
        Phase::Done(report) => {
            report_lines(report, &mut lines);
            if report.strings > 1 {
                format!(
                    "[Enter] Done  [1-{}] Touch up that string  [B] Redo the {}  [V] Verify again  [Esc] Back to tuning",
                    report.strings,
                    if report.beats_measurable { "unison" } else { "last take" }
                )
            } else {
                "[Enter] Done  [1] Touch it up  [B] Redo the take  [V] Verify again  [Esc] Back to tuning"
                    .to_string()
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
        let (comment, style) = match advice.map(|a| a.reason) {
            Some(Reason::OffTarget) => (
                format!(
                    "{:.1} c {} the target",
                    r.cents.abs(),
                    if r.cents < 0.0 { "below" } else { "above" }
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
            "In tune: [Enter] to go on.",
            Theme::in_tune().add_modifier(Modifier::BOLD),
        )));
    }
    for a in &report.advice {
        let which = if report.strings > 1 {
            format!(
                "{} string ({})",
                string_name(a.string, report.strings),
                a.string
            )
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
    if !report.advice.is_empty() && report.strings > 1 {
        lines.push(Line::from(Span::styled(
            "The number goes straight to that string alone: the others aren't tuned again, and its [Space] verifies again.",
            Theme::muted(),
        )));
    }
    if report.advice.is_empty()
        && report.unison_beats()
        && report.overtone_beats.is_none()
        && report.overtone_agree.is_none()
    {
        // E2 to B2, Dec. 2026: no string beat alone on partials 2-5; the
        // unison's beats (1.4 to 5 c) came from overtones that don't line
        // up between the two strings, the needle reading them together.
        let text = if report.is_bass() {
            "The unison beats although the needle reads the strings together: their overtones don't line up (the strings differ), no peg position lines them all up. Each string is in tolerance, it can stay: [Enter] to go on."
        } else {
            "The unison beats although each string reads close: listen, and touch up if needed."
        };
        lines.push(Line::from(Span::styled(text, Theme::warning())));
    }
    if let (Some((now, best)), true) = (report.overtone_beats, report.advice.is_empty()) {
        lines.push(Line::from(Span::styled(
            format!(
                "The strings sit at the compromise for their overtones, which run apart: about {best:.1} beats a second in the unison, {now:.1} lined up on the needle. It can stay: [Enter] to go on."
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
    if report.is_bass()
        && !report.overtone_gaps.is_empty()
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

/// The touch-up line during a compromise: both strings' aims at once, so
/// both can be tuned before verifying again; the needle's target stays the
/// curve's, the aims are read off it.
fn compromise_hint(strings: u8, report: &Report, which: &str, n: u8) -> String {
    let aims: Vec<String> = report
        .advice
        .iter()
        .map(|a| format!("{} string {:+.1} c", string_name(a.string, strings), a.aim))
        .collect();
    let others: Vec<String> = report
        .advice
        .iter()
        .filter(|a| a.string != n)
        .map(|a| a.string.to_string())
        .collect();
    let next = if others.is_empty() {
        String::new()
    } else {
        format!(
            " (on its first screen, {} for the other string)",
            others.join(" or ")
        )
    };
    format!(
        "Compromise: {} on the needle (its target doesn't change). Now {}, then both strings: stop where the unison beats slowest. [Space] verifies again{}",
        aims.join(", "),
        which,
        next
    )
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

/// The touch-up line for string `n` of a note of `strings` strings: where
/// to bring it, from `report` if there is one.
pub fn touch_up_hint(strings: u8, report: Option<&Report>, n: u8) -> String {
    let which = if strings > 1 {
        format!(
            "the {} string alone (mute the others)",
            string_name(n, strings)
        )
    } else {
        "the note".to_string()
    };
    if let Some(r) = report.filter(|r| r.advice.iter().any(|a| a.reason == Reason::Overtones)) {
        return compromise_hint(strings, r, &which, n);
    }
    match report.and_then(|r| r.advice.iter().find(|a| a.string == n)) {
        Some(a) => format!(
            "Touch-up: {}, {}{}{}, then [Space] verifies again",
            which,
            bring(a.now, a.aim),
            report.map_or("", |r| swings(r, n)),
            report.map_or("", |r| by_ear(r, n))
        ),
        None => format!("Touch-up: {}, then [Space] verifies again", which),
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
            recordings: None,
            at: chrono::Utc::now(),
        }
    }

    #[test]
    fn the_first_take_asks_for_the_left_string_and_space() {
        let v = Verification::new("B5", 83, 989.44, 3, 2.0, 48_000, None);
        let p = panel(&v, &Recorder::new(), None);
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
        let t = text(&panel(&v, &recorder, None));
        assert!(t.contains("Listening to the room"), "{t}");
        assert!(!t.contains("Strike!"), "{t}");
        assert!(t.contains("wait about half a second after [Space]"), "{t}");
        recorder.push(&vec![0.001f32; 24_000]);
        let t = text(&panel(&v, &recorder, None));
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
        r.midi = 60;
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
        let hint = touch_up_hint(2, Some(&r), 2);
        assert!(
            hint.contains("Compromise: left string +5.0 c, right string -4.0 c on the needle (its target doesn't change)"),
            "{hint}"
        );
        assert!(
            hint.contains("Now the right string alone (mute the others)"),
            "{hint}"
        );
        assert!(hint.contains("unison beats slowest"), "{hint}");
        assert!(hint.contains("1 for the other string"), "{hint}");
        // Only one string to move: no other string to pick.
        r.advice.remove(1);
        let hint = touch_up_hint(2, Some(&r), 1);
        assert!(hint.contains("left string +5.0 c on the needle"), "{hint}");
        assert!(!hint.contains("for the other string"), "{hint}");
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
        assert!(t.contains("It can stay"), "{t}");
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
            t.contains("Touch up the center string (2): bring it up to about +0.5 c"),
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
        assert!(touch_up_hint(3, Some(&r), 2).contains("aim their middle"));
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
        assert!(t.contains("In tune: [Enter] to go on."), "{t}");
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
        assert!(touch_up_hint(3, Some(&r), 2).contains("bring it down to about +0.5 c"));
    }
}
