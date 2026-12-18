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

/// The panel for `v` as it stands (`recorder`: for the time left).
pub fn panel(v: &Verification, recorder: &Recorder) -> VerifyPanel {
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
            Some(g) => (format!("clean (beats {:.1} c)", g), Theme::in_tune()),
            None => ("clean".to_string(), Theme::in_tune()),
        };
        let value = report
            .unison_cents
            .map_or("    -   ".to_string(), |c| format!("{:>+6.1} c   ", c));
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
                "Touch up the {}: {}{}.",
                which,
                bring(a.now, a.aim),
                swings(report, a.string)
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
    if report.advice.is_empty() && report.unison_beats() {
        lines.push(Line::from(Span::styled(
            "The unison beats although each string reads close: listen, and touch up if needed.",
            Theme::warning(),
        )));
    }
    for (source, text) in LEGEND {
        if report.readings.iter().any(|r| r.source == source) {
            lines.push(Line::from(Span::styled(text.to_string(), Theme::muted())));
        }
    }
    if report.is_bass() {
        lines.push(Line::from(Span::styled(
            "Bass note: partial 1 is weak here, the reading is less certain.",
            Theme::muted(),
        )));
        // A2, 17 Dec. 2026: string 2's partials 3 and 5 sat 5-10 c over the
        // rest, the model read +4.8 c, the needle +0.6 c, and the unison
        // showed no beat. Too few bass takes yet to tell such a string
        // from the reading.
        if !report.advice.is_empty() {
            lines.push(Line::from(Span::styled(
                "A wound string's partials can be irregular: if the needle reads it in tolerance and the unison doesn't beat, it can stay.",
                Theme::muted(),
            )));
        }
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
const LEGEND: [(ValueSource, &str); 3] = [
    (
        ValueSource::Model,
        "(estimated): below C6, the string's pitch wavered during the take, so it is worked out from all its partials together (in the bass, always).",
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
    match report.and_then(|r| r.advice.iter().find(|a| a.string == n)) {
        Some(a) => format!(
            "Touch-up: {}, {}{}, then [Space] verifies again",
            which,
            bring(a.now, a.aim),
            report.map_or("", |r| swings(r, n))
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
            beats_measurable: false,
            advice,
            recordings: None,
            at: chrono::Utc::now(),
        }
    }

    #[test]
    fn the_first_take_asks_for_the_left_string_and_space() {
        let v = Verification::new("B5", 83, 989.44, 3, 2.0, 48_000, None);
        let p = panel(&v, &Recorder::new());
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
        let t = text(&panel(&v, &recorder));
        assert!(t.contains("Listening to the room"), "{t}");
        assert!(!t.contains("Strike!"), "{t}");
        assert!(t.contains("wait about half a second after [Space]"), "{t}");
        recorder.push(&vec![0.001f32; 24_000]);
        let t = text(&panel(&v, &recorder));
        assert!(t.contains("Strike!"), "{t}");
        assert!(t.contains("wait about half a second after [Space]"), "{t}");
    }

    #[test]
    fn a_bass_touch_up_says_the_needle_may_disagree() {
        let mut r = report(vec![Advice {
            string: 2,
            now: 4.8,
            aim: 0.5,
            reason: Reason::OffTarget,
        }]);
        r.midi = 45;
        let mut lines = Vec::new();
        report_lines(&r, &mut lines);
        let t = text(&VerifyPanel {
            lines,
            help: String::new(),
        });
        assert!(t.contains("partials can be irregular"), "{t}");
        r.advice.clear();
        let mut lines = Vec::new();
        report_lines(&r, &mut lines);
        let t = text(&VerifyPanel {
            lines,
            help: String::new(),
        });
        assert!(!t.contains("partials can be irregular"), "{t}");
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
