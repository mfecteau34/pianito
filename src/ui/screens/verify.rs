//! "Verify note"'s panel: what the tuning screen shows, in place of the
//! instructions and the needle, while a note's takes are recorded and
//! analysed, then the report.

use ratatui::{
    style::Modifier,
    text::{Line, Span},
};

use crate::audio::Recorder;
use crate::tuning::verification::{string_name, Phase, Reason, Report, Take, Verification};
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
    let help = match v.phase() {
        Phase::Ready => {
            take_line(&mut lines);
            lines.push(Line::from(""));
            let secs = current.map_or(0.0, |(t, _, _)| t.secs(v.midi));
            lines.push(Line::from(format!(
                "[Space] to record {:.0} s, then strike once, firmly, and let it ring.",
                secs
            )));
            "[Space] Record  [B] Previous take  [S] Skip verifying  [Esc] Back to tuning"
                .to_string()
        }
        Phase::Silence => {
            take_line(&mut lines);
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                format!(
                    "Silence, please: the room alone...  {:.1} s",
                    v.seconds_left(recorder)
                ),
                Theme::warning().add_modifier(Modifier::BOLD),
            )));
            "[R] Restart this take  [Esc] Back to tuning".to_string()
        }
        Phase::Recording => {
            take_line(&mut lines);
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                format!("Strike!  Let it ring...  {:.1} s", v.seconds_left(recorder)),
                Theme::in_tune().add_modifier(Modifier::BOLD),
            )));
            "[R] Restart this take  [Esc] Back to tuning".to_string()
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
            "[Enter] Record it again  [G] Keep it anyway  [B] Previous take  [Esc] Back to tuning"
                .to_string()
        }
        Phase::Analyzing => {
            lines.push(title(format!("Verify {}", v.note)));
            lines.push(Line::from(""));
            lines.push(Line::from("Analysing the takes..."));
            "[Esc] Back to tuning".to_string()
        }
        Phase::Failed(e) => {
            lines.push(title(format!("Verify {}", v.note)));
            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                format!("! The analysis failed: {}", e),
                Theme::warning(),
            )));
            "[V] Verify again  [S] Skip verifying  [Esc] Back to tuning".to_string()
        }
        Phase::Done(report) => {
            report_lines(report, &mut lines);
            if report.strings > 1 {
                format!(
                    "[Enter] Next note  [1-{}] Touch up that string  [V] Verify again  [Esc] Back to tuning",
                    report.strings
                )
            } else {
                "[Enter] Next note  [1] Touch it up  [V] Verify again  [Esc] Back to tuning"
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
            Some(Reason::OffTarget) => ("outside the tolerance".to_string(), Theme::out_of_tune()),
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
            Span::styled(
                match r.source {
                    crate::audio::verify::ValueSource::Peak => "",
                    crate::audio::verify::ValueSource::Model => "  (model)",
                    crate::audio::verify::ValueSource::Upper => "  (partials 2-4)",
                }
                .to_string(),
                Theme::muted(),
            ),
        ]));
    }
    if report.strings > 1 {
        let beats = match (report.beats_measurable, report.unison_gap) {
            (false, _) => ("beats too fast to measure here".to_string(), Theme::muted()),
            (true, Some(g)) if g > crate::tuning::verification::SPREAD_LIMIT_CENTS => {
                (format!("beats {:.1} c", g), Theme::warning())
            }
            (true, Some(g)) => (format!("clean (beats {:.1} c)", g), Theme::in_tune()),
            (true, None) => ("clean".to_string(), Theme::in_tune()),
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
            "In tune: [Enter] for the next note.",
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
                "Touch up the {}: bring it to about {:+.1} c on the needle, finishing upward.",
                which, a.aim
            ),
            Theme::warning().add_modifier(Modifier::BOLD),
        )));
    }
    if report.advice.is_empty() && report.unison_beats() {
        lines.push(Line::from(Span::styled(
            "The unison beats although each string reads close: listen, and touch up if needed.",
            Theme::warning(),
        )));
    }
    if report.is_bass() {
        lines.push(Line::from(Span::styled(
            "Bass note: partial 1 is weak here, the reading is less certain.",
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

/// The touch-up line for string `n`: where to bring it, from the report.
pub fn touch_up_hint(report: &Report, n: u8) -> String {
    let which = if report.strings > 1 {
        format!(
            "the {} string alone (mute the others)",
            string_name(n, report.strings)
        )
    } else {
        "the note".to_string()
    };
    match report.advice.iter().find(|a| a.string == n) {
        Some(a) => format!(
            "Touch-up: {}, bring it to about {:+.1} c, then [Space] verifies again",
            which, a.aim
        ),
        None => format!("Touch-up: {}, then [Space] verifies again", which),
    }
}

/// Seconds of the whole verification, for the help text.
pub fn total_secs(midi: u8, strings: u8) -> f32 {
    crate::tuning::verification::SILENCE_SECS
        + Take::plan(strings)
            .iter()
            .map(|t| t.secs(midi))
            .sum::<f32>()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tuning::verification::{Advice, StringReading};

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
        assert!(t.contains("Verify B5 · take 1 of 4"), "{t}");
        assert!(t.contains("Left string alone: mute the others."), "{t}");
        assert!(p.help.contains("[Space] Record"), "{}", p.help);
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
            t.contains("Touch up the center string (2): bring it to about +0.5 c"),
            "{t}"
        );
        assert!(t.contains("beats too fast to measure here"), "{t}");
    }

    #[test]
    fn a_clean_report_says_so() {
        let mut lines = Vec::new();
        report_lines(&report(vec![]), &mut lines);
        let t = text(&VerifyPanel {
            lines,
            help: String::new(),
        });
        assert!(t.contains("In tune: [Enter] for the next note."), "{t}");
    }

    #[test]
    fn total_time_of_a_mid_trichord() {
        assert_eq!(total_secs(62, 3), 2.0 + 3.0 * 7.0 + 10.0);
    }
}
