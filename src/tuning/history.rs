//! Every verification of a tuning file, kept for good: one line each in
//! `tuning-files/history/<file>.jsonl`, never rewritten. With it, checks
//! months apart tell how each string moves (one that keeps going down: a
//! slipping pin, a string still stretching), where the verifications kept
//! ([`super::verification::Verifications`]) only hold each note's latest.
//!
//! Each string is kept in Hz as well as in cents from the target of the
//! day: a change of curve or profile between two checks doesn't change
//! what was heard.

use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::audio::verify::{analyze_take, ValueSource};

use super::verification::{Report, Take};

/// Where an observation comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// "Verify note", during a session.
    Verify,
    /// Check Piano or `enregistre-piano`.
    Check,
    /// Kept takes analysed again afterwards.
    Reconstituted,
}

/// One string, as heard.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StringObservation {
    pub string: u8,
    pub hz: f64,
    /// Cents from the target of the day.
    pub cents: f64,
    pub source: ValueSource,
}

/// One verification of a note.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Observation {
    pub at: chrono::DateTime<chrono::Utc>,
    pub midi: u8,
    pub note: String,
    pub origin: Origin,
    /// The check it belongs to (its start), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tour: Option<chrono::DateTime<chrono::Utc>>,
    /// The target of the day (Hz).
    pub target_hz: f64,
    pub strings: Vec<StringObservation>,
    /// The unison's beats (cents), when measured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unison_gap: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recordings: Option<String>,
}

impl Observation {
    /// From a verification's report.
    pub fn of(report: &Report, origin: Origin) -> Self {
        Self {
            at: report.at,
            midi: report.midi,
            note: report.note.clone(),
            origin,
            tour: None,
            target_hz: report.target_hz,
            strings: report
                .readings
                .iter()
                .map(|r| StringObservation {
                    string: r.string,
                    hz: report.target_hz * 2f64.powf(r.cents / 1200.0),
                    cents: r.cents,
                    source: r.source,
                })
                .collect(),
            unison_gap: report.unison_gap,
            recordings: report.recordings.clone(),
        }
    }
}

/// The history file of a tuning file whose file name is `file_name`
/// (`<id>.json`), under the tuning files' folder `dir`.
pub fn path(dir: &Path, file_name: &str) -> PathBuf {
    let stem = file_name.strip_suffix(".json").unwrap_or(file_name);
    dir.join("history").join(format!("{stem}.jsonl"))
}

/// Add `obs` at the end of `path`.
pub fn append(path: &Path, obs: &Observation) -> anyhow::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(f, "{}", serde_json::to_string(obs)?)?;
    Ok(())
}

/// Every observation in `path`, oldest first (unreadable lines skipped).
pub fn load(path: &Path) -> Vec<Observation> {
    let mut all: Vec<Observation> = std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    all.sort_by_key(|o| o.at);
    all
}

/// Write `all` to `path` in place of what it held (a temporary file, then
/// renamed): only for putting the past back, never in the run of things.
pub fn rewrite(path: &Path, all: &[Observation]) -> anyhow::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("jsonl.tmp");
    let mut text = String::new();
    for o in all {
        text.push_str(&serde_json::to_string(o)?);
        text.push('\n');
    }
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// When a folder of takes was recorded, from its name as pianito and
/// `enregistre-note` name them: `<YYYY-MM-DD>-<note>/<HHhMM>` (local
/// time).
pub fn folder_time(folder: &Path) -> Option<chrono::DateTime<chrono::Utc>> {
    use chrono::TimeZone;
    let time = folder.file_name()?.to_str()?;
    let day = folder.parent()?.file_name()?.to_str()?.get(..10)?;
    let at = chrono::NaiveDateTime::parse_from_str(
        &format!("{day} {}", time.get(..5)?),
        "%Y-%m-%d %Hh%M",
    )
    .ok()?;
    Some(
        chrono::Local
            .from_local_datetime(&at)
            .earliest()?
            .with_timezone(&chrono::Utc),
    )
}

/// The report "Verify note" makes of a folder of takes named as
/// pianito names them (`NOTE_string1.wav`, `NOTE_unison.wav`) or as
/// `enregistre-note` does (`NOTE_corde1.wav`, `NOTE_unisson.wav`), with
/// `NOTE_silence.wav` if there. `None` when no take is there.
pub fn report_from_folder(
    folder: &Path,
    note: &str,
    midi: u8,
    target_hz: f64,
    strings: u8,
    tolerance: f64,
) -> Option<Report> {
    let find = |names: &[String]| {
        names
            .iter()
            .map(|n| folder.join(n))
            .find(|p| p.exists())
            .and_then(|p| read_mono(&p).ok())
    };
    let silence = find(&[format!("{note}_silence.wav")]).map(|(x, _)| x);
    let mut analyses = Vec::new();
    for take in Take::plan(strings, midi) {
        let names = match take {
            Take::String(n) => vec![take.file_name(note), format!("{note}_corde{n}.wav")],
            Take::Unison => vec![take.file_name(note), format!("{note}_unisson.wav")],
        };
        let Some((x, sr)) = find(&names) else {
            continue;
        };
        analyses.push((
            take,
            analyze_take(&x, sr, midi, target_hz, silence.as_deref()),
        ));
    }
    if analyses.is_empty() {
        return None;
    }
    let mut r = Report::build(note, midi, target_hz, strings, tolerance, &analyses);
    if let Some(at) = folder_time(folder) {
        r.at = at;
    }
    r.recordings = Some(folder.display().to_string());
    Some(r)
}

/// A WAV file as mono samples, and its sample rate.
pub fn read_mono(path: &Path) -> anyhow::Result<(Vec<f32>, u32)> {
    let mut r = hound::WavReader::open(path)?;
    let spec = r.spec();
    let raw: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => r.samples::<f32>().collect::<Result<_, _>>()?,
        hound::SampleFormat::Int => {
            let full = (1i64 << (spec.bits_per_sample - 1)) as f32;
            r.samples::<i32>()
                .map(|s| s.map(|v| v as f32 / full))
                .collect::<Result<_, _>>()?
        }
    };
    let ch = spec.channels as usize;
    Ok((
        raw.chunks_exact(ch)
            .map(|c| c.iter().sum::<f32>() / ch as f32)
            .collect(),
        spec.sample_rate,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tuning::verification::StringReading;

    #[test]
    fn appended_and_read_back_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let p = path(dir.path(), "2026-11-28T21-08-58+00-00.json");
        assert!(p.ends_with("history/2026-11-28T21-08-58+00-00.jsonl"));
        let mut r = Report::build("A4", 69, 440.0, 1, 2.0, &[]);
        r.readings = vec![StringReading {
            string: 1,
            cents: 1200.0 * (441.0f64 / 440.0).log2(),
            source: ValueSource::Peak,
            apart: None,
        }];
        let later = Observation::of(&r, Origin::Check);
        r.at -= chrono::Duration::days(180);
        let earlier = Observation::of(&r, Origin::Verify);
        append(&p, &later).unwrap();
        append(&p, &earlier).unwrap();
        let all = load(&p);
        assert_eq!(all, vec![earlier, later]);
        assert!((all[0].strings[0].hz - 441.0).abs() < 1e-9);
    }

    #[test]
    fn a_folder_tells_when_it_was_recorded() {
        let at = folder_time(Path::new("/x/Willis/2026-12-16-B5/18h59")).unwrap();
        let local = at.with_timezone(&chrono::Local);
        assert_eq!(
            local.format("%Y-%m-%d %H:%M").to_string(),
            "2026-12-16 18:59"
        );
        assert!(folder_time(Path::new("/x/Willis/2026-12-11-G3/reprise2")).is_none());
    }
}
