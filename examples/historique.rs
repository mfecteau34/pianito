//! historique : l'historique des vérifications d'un fichier d'accordage
//! (tuning-files/history/<fichier>.jsonl), pour suivre chaque corde d'une
//! vérification à l'autre.
//!
//! Usage : historique [--fichier NOM] NOTE
//!           chaque vérification de NOTE, chaque corde en cents de sa cible
//!           actuelle (et en Hz)
//!         historique [--fichier NOM] --reconstituer [--terrain DIR]
//!           réanalyse toutes les prises gardées, avec l'analyse actuelle,
//!           et les met dans l'historique (remplace les entrées déjà
//!           reconstituées ; garde les autres) :
//!           - pianito : recordings/<fichier>/<date>-<note>/<HHhMM>/ ;
//!           - enregistre-note : DIR/<date>-<note>/<HHhMM>/ (défaut
//!             ~/pianito-field).
//!           Les dossiers d'accords sont laissés de côté.

use std::path::{Path, PathBuf};

use pianito::tuning::chord::note_name;
use pianito::tuning::history::{self, Observation, Origin};
use pianito::tuning::tour::Tour;
use pianito::tuning::tuning_file::{TuningFile, TuningFileStore};

struct Args {
    file: Option<String>,
    rebuild: bool,
    field: Option<PathBuf>,
    note: Option<u8>,
}

fn args() -> Result<Args, String> {
    let usage = "Usage : historique [--fichier NOM] NOTE\n\
                 \x20       historique [--fichier NOM] --reconstituer [--terrain DIR]";
    let mut a = Args {
        file: None,
        rebuild: false,
        field: None,
        note: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(x) = it.next() {
        match x.as_str() {
            "-h" | "--help" => return Err(usage.into()),
            "--fichier" => a.file = Some(it.next().ok_or(usage)?),
            "--reconstituer" => a.rebuild = true,
            "--terrain" => a.field = Some(PathBuf::from(it.next().ok_or(usage)?)),
            s if s.starts_with('-') => return Err(usage.into()),
            s => {
                let (lo, hi) = Tour::parse_range(s)?;
                if lo != hi {
                    return Err(usage.into());
                }
                a.note = Some(lo);
            }
        }
    }
    if !a.rebuild && a.note.is_none() {
        return Err(usage.into());
    }
    Ok(a)
}

fn tuning_file(store: &TuningFileStore, wanted: Option<&str>) -> anyhow::Result<TuningFile> {
    match wanted {
        Some(n) => store.find(n).map_err(anyhow::Error::msg),
        None => store
            .list()
            .0
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("aucun fichier d'accordage")),
    }
}

fn main() {
    let a = match args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    if let Err(e) = run(a) {
        eprintln!("Erreur : {e}");
        std::process::exit(1);
    }
}

fn run(a: Args) -> anyhow::Result<()> {
    let store =
        TuningFileStore::user().ok_or_else(|| anyhow::anyhow!("dossier de données introuvable"))?;
    let tf = tuning_file(&store, a.file.as_deref())?;
    let a4 = tf.settings.a4 as f64;
    let (curve, _) = tf.target_cents()?;
    let target = |m: u8| {
        a4 * 2f64.powf((m as f64 - 69.0) / 12.0) * 2f64.powf(curve[(m - 21) as usize] / 1200.0)
    };
    let path = history::path(store.dir(), &tf.file_name());

    if a.rebuild {
        let data = directories::ProjectDirs::from("", "", "pianito")
            .ok_or_else(|| anyhow::anyhow!("dossier de données introuvable"))?
            .data_dir()
            .join("recordings");
        let field = a.field.clone().unwrap_or_else(|| {
            directories::UserDirs::new()
                .map(|d| d.home_dir().join("pianito-field"))
                .unwrap_or_default()
        });
        let roots = [
            pianito::tuning::chord::recordings_root(&data, Some(&tf.name)),
            field,
        ];
        let tolerance = tf.settings.tolerance as f64;
        let mut found = Vec::new();
        let mut skipped = Vec::new();
        for root in &roots {
            for folder in take_folders(root) {
                let day = folder
                    .parent()
                    .and_then(|d| d.file_name())
                    .and_then(|d| d.to_str())
                    .unwrap_or_default()
                    .to_string();
                let Some(midi) = day.get(11..).and_then(|n| match Tour::parse_range(n) {
                    Ok((lo, hi)) if lo == hi => Some(lo),
                    _ => None,
                }) else {
                    continue;
                };
                let note = day[11..].to_string();
                let strings = tf.settings.stringing.strings(midi);
                match history::report_from_folder(
                    &folder,
                    &note,
                    midi,
                    target(midi),
                    strings,
                    tolerance,
                ) {
                    Some(mut r) if !r.readings.is_empty() => {
                        if history::folder_time(&folder).is_none() {
                            r.at = made_at(&folder).unwrap_or(r.at);
                        }
                        found.push(Observation::of(&r, Origin::Reconstituted));
                    }
                    _ => skipped.push(folder.display().to_string()),
                }
            }
        }
        let mut all: Vec<Observation> = history::load(&path)
            .into_iter()
            .filter(|o| o.origin != Origin::Reconstituted)
            .collect();
        let added = found.len();
        all.extend(found);
        all.sort_by_key(|o| o.at);
        history::rewrite(&path, &all)?;
        println!(
            "{} vérifications reconstituées dans {}",
            added,
            path.display()
        );
        let mut days: std::collections::BTreeMap<String, usize> = Default::default();
        for o in all.iter().filter(|o| o.origin == Origin::Reconstituted) {
            *days
                .entry(
                    o.at.with_timezone(&chrono::Local)
                        .format("%Y-%m-%d")
                        .to_string(),
                )
                .or_default() += 1;
        }
        for (d, n) in days {
            println!("  {d} : {n}");
        }
        if !skipped.is_empty() {
            println!("Illisibles ({}) :", skipped.len());
            for s in skipped {
                println!("  {s}");
            }
        }
    }

    if let Some(midi) = a.note {
        let all: Vec<Observation> = history::load(&path)
            .into_iter()
            .filter(|o| o.midi == midi)
            .collect();
        let t = target(midi);
        println!(
            "{} : {} vérification{} (cents de la cible actuelle, {:.2} Hz)",
            note_name(midi),
            all.len(),
            if all.len() > 1 { "s" } else { "" },
            t
        );
        for o in &all {
            let strings: Vec<String> = o
                .strings
                .iter()
                .map(|s| format!("corde {} {:+5.1}", s.string, 1200.0 * (s.hz / t).log2()))
                .collect();
            let origin = match o.origin {
                Origin::Verify => "vérif.",
                Origin::Check => "tournée",
                Origin::Reconstituted => "reconst.",
            };
            println!(
                "  {}  {:<8}  {}{}",
                o.at.with_timezone(&chrono::Local).format("%Y-%m-%d %Hh%M"),
                origin,
                strings.join("   "),
                o.unison_gap
                    .map_or(String::new(), |g| format!("   unisson bat {g:.1} c"))
            );
        }
    }
    Ok(())
}

/// The folders of takes under `root`: `<date>-<note>/<anything>/` holding
/// a string take and no `chord.json`.
fn take_folders(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(days) = std::fs::read_dir(root) else {
        return out;
    };
    for day in days.flatten() {
        let Ok(times) = std::fs::read_dir(day.path()) else {
            continue;
        };
        for t in times.flatten() {
            let p = t.path();
            if !p.is_dir() || p.join("chord.json").exists() {
                continue;
            }
            let has_take = std::fs::read_dir(&p)
                .into_iter()
                .flatten()
                .flatten()
                .any(|f| {
                    let n = f.file_name().to_string_lossy().to_string();
                    n.contains("_string") || n.contains("_corde")
                });
            if has_take {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

/// When a folder without a time in its name was recorded: its first take's
/// date.
fn made_at(folder: &Path) -> Option<chrono::DateTime<chrono::Utc>> {
    std::fs::read_dir(folder)
        .ok()?
        .flatten()
        .filter(|f| f.file_name().to_string_lossy().ends_with(".wav"))
        .filter_map(|f| f.metadata().ok()?.modified().ok())
        .min()
        .map(chrono::DateTime::<chrono::Utc>::from)
}
