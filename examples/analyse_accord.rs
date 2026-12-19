//! analyse-accord : dit pourquoi un accord sonne mal et la plus petite
//! retouche qui l'améliore, d'après un ou plusieurs dossiers
//! d'enregistre-accord.
//!
//! Usage : analyse-accord [DOSSIER ...] [--fichier NOM] [--detail] [--garder]
//!   DOSSIER    dossier d'une prise d'enregistre-accord (contient chord.json) ;
//!              plusieurs : analysés ensemble, une note étant la même d'un
//!              accord à l'autre ; défaut : la prise la plus récente
//!   --fichier  fichier d'accordage (défaut : celui de la prise, sinon le plus récent)
//!   --detail   montrer toutes les paires de partiels
//!   --garder   garder ces accords dans la mémoire des accords du fichier
//!              d'accordage (ce que pianito montre sous l'aiguille et dans
//!              Verify note) ; chaque accord y remplace un enregistrement
//!              antérieur des mêmes notes
//!
//! Référence : les battements qu'aurait chaque intervalle, à sa première
//! coïncidence de partiels (5:4 dans une tierce majeure, 6:5 dans une tierce
//! mineure, 3:2 dans une quinte), sur un piano théorique au tempérament égal :
//! notes sur leur cible, partiels harmoniques. Ce sont les battements qu'un
//! accordeur à l'oreille compte.

use std::path::{Path, PathBuf};

use pianito::tuning::chord::{note_name, Chord, ChordRecord, ChordTake};
use pianito::tuning::chord_advice::{
    analyse_takes, ChordAdvice, ChordStore, ChordTakes, KeptChord,
};
use pianito::tuning::chord_analysis::{
    ambiguity, corrections, deciding_chord, interval_name, ChordAnalysis,
};
use pianito::tuning::tuning_file::{TuningFile, TuningFileStore};

fn read_mono(path: &Path) -> anyhow::Result<(Vec<f32>, u32)> {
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

struct Args {
    folders: Vec<PathBuf>,
    file: Option<String>,
    detail: bool,
    keep: bool,
}

fn args() -> Result<Args, String> {
    let usage = "Usage : analyse-accord [DOSSIER ...] [--fichier NOM] [--detail] [--garder]";
    let mut a = Args {
        folders: Vec::new(),
        file: None,
        detail: false,
        keep: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(x) = it.next() {
        match x.as_str() {
            "--fichier" => a.file = Some(it.next().ok_or(usage)?),
            "--detail" => a.detail = true,
            "--garder" => a.keep = true,
            s if s.starts_with('-') => return Err(usage.into()),
            s => a.folders.push(PathBuf::from(s)),
        }
    }
    Ok(a)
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

/// Le dossier d'accord (avec chord.json) le plus récent sous `root`.
fn latest_chord(root: &Path) -> Option<PathBuf> {
    let mut found: Vec<(chrono::DateTime<chrono::Local>, PathBuf)> = Vec::new();
    for day in std::fs::read_dir(root).ok()?.flatten() {
        for t in std::fs::read_dir(day.path())
            .into_iter()
            .flatten()
            .flatten()
        {
            let j = t.path().join("chord.json");
            if let Ok(text) = std::fs::read_to_string(&j) {
                if let Ok(r) = serde_json::from_str::<ChordRecord>(&text) {
                    found.push((r.recorded_at, t.path()));
                }
            }
        }
    }
    found.into_iter().max().map(|(_, p)| p)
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

fn run(a: Args) -> anyhow::Result<()> {
    let store =
        TuningFileStore::user().ok_or_else(|| anyhow::anyhow!("dossier de données introuvable"))?;
    let folders = if a.folders.is_empty() {
        let tf = tuning_file(&store, a.file.as_deref())?;
        let data = directories::ProjectDirs::from("", "", "pianito")
            .ok_or_else(|| anyhow::anyhow!("dossier de données introuvable"))?
            .data_dir()
            .join("recordings");
        let root = pianito::tuning::chord::recordings_root(&data, Some(&tf.name));
        vec![latest_chord(&root).ok_or_else(|| anyhow::anyhow!("aucune prise d'accord"))?]
    } else {
        a.folders.clone()
    };
    let records: Vec<ChordRecord> = folders
        .iter()
        .map(|f| {
            let text = std::fs::read_to_string(f.join("chord.json"))
                .map_err(|e| anyhow::anyhow!("{} : {e}", f.display()))?;
            Ok(serde_json::from_str(&text)?)
        })
        .collect::<anyhow::Result<_>>()?;
    let tf = tuning_file(
        &store,
        a.file.as_deref().or(records[0].tuning_file.as_deref()),
    )?;
    let a4 = tf.settings.a4 as f64;
    let tolerance = tf.settings.tolerance as f64;
    let (curve, _) = tf.target_cents()?;
    let target = |m: u8| {
        a4 * 2f64.powf((m as f64 - 69.0) / 12.0) * 2f64.powf(curve[(m - 21) as usize] / 1200.0)
    };

    let mut analyses: Vec<ChordAnalysis> = Vec::new();
    // Lectures de l'aiguille de chaque note, d'après les prises seules.
    let mut readings: Vec<(u8, f64)> = Vec::new();
    let mut kept = Vec::new();
    for (folder, record) in folders.iter().zip(&records) {
        let (analysis, k) = chord(folder, record, &target, &mut readings, a.detail)?;
        analyses.push(analysis);
        kept.push(k);
    }
    if a.keep {
        let path = store.dir().join("chords").join(tf.file_name());
        let mut chords = ChordStore::load(&path);
        for k in kept {
            chords.keep(k);
        }
        chords.save(&path)?;
        println!("Gardé dans {} :", path.display());
        for advice in chords.advice(tolerance) {
            println!("  {} : {}", advice.chords().join(", "), describe(&advice));
        }
        println!();
    }

    let found = corrections(&analyses);
    let what = if analyses.len() > 1 {
        "ces accords"
    } else {
        "cet accord"
    };
    println!("Correction d'une seule note (les autres restant où elles sont) :");
    if found.is_empty() {
        println!("  aucun intervalle hors octave : rien à calculer.");
        return Ok(());
    }
    for c in &found {
        println!(
            "  {:4} {:+5.1} c : écart des intervalles au tempérament égal {:.1} c -> {:.1} c",
            note_name(c.midi),
            c.cents,
            c.before,
            c.after
        );
    }

    println!();
    if records.iter().any(|r| r.midis[0] < 36) {
        println!("Attention : sous C2, l'inharmonicité rend ce conseil peu sûr.");
    }
    let best = found[0];
    let gain = 1.0 - best.after / best.before.max(1e-9);
    if best.cents.abs() < tolerance || gain < 0.3 {
        println!(
            "Conseil : rien à faire (la meilleure retouche, {} {:+.1} c, est {}).",
            note_name(best.midi),
            best.cents,
            if best.cents.abs() < tolerance {
                format!("sous la tolérance de {tolerance:.1} c")
            } else {
                "sans gain net".to_string()
            }
        );
        return Ok(());
    }
    if let Some((x, y)) = ambiguity(&found).filter(|(_, y)| y.cents.abs() >= tolerance) {
        println!(
            "Deux retouches se valent pour {what} : {} {:+.1} c ou {} {:+.1} c.",
            note_name(x.midi),
            x.cents,
            note_name(y.midi),
            y.cents
        );
        println!(
            "Pour savoir laquelle est la bonne, enregistrer un accord qui contient l'une sans l'autre,"
        );
        println!("puis analyser les accords ensemble :");
        for (n, o) in [(x.midi, y.midi), (y.midi, x.midi)] {
            if let Some(c) = deciding_chord(n, o) {
                let name = c
                    .iter()
                    .map(|m| note_name(*m))
                    .collect::<Vec<_>>()
                    .join("-");
                println!("  enregistre-accord {}", name.to_lowercase());
            }
        }
        println!(
            "  analyse-accord {} <dossier du nouvel accord>",
            folders
                .iter()
                .map(|f| f.display().to_string())
                .collect::<Vec<_>>()
                .join(" ")
        );
        return Ok(());
    }
    let verb = if best.cents < 0.0 {
        "baisser"
    } else {
        "monter"
    };
    let aim = readings
        .iter()
        .rev()
        .find(|(m, _)| *m == best.midi)
        .map_or(String::new(), |(_, r)| {
            format!(
                "\nÀ l'aiguille : viser {:+.1} (lecture actuelle {:+.1}) ; pour une note à plusieurs cordes, déplacer chaque corde d'autant.",
                r + best.cents,
                r
            )
        });
    println!(
        "Conseil : {} {} de {:.1} c.{}",
        verb,
        note_name(best.midi),
        best.cents.abs(),
        aim
    );
    Ok(())
}

/// Le conseil gardé, en mots.
fn describe(a: &ChordAdvice) -> String {
    match a {
        ChordAdvice::Aim {
            midi,
            shift,
            before,
            after,
            ..
        } => format!(
            "{} à {:+.1} c de la cible du modèle (écart au tempérament égal {:.1} -> {:.1} c)",
            note_name(*midi),
            shift,
            before,
            after
        ),
        ChordAdvice::Nothing { .. } => "rien à faire".to_string(),
        ChordAdvice::Undecided { first, second, .. } => format!(
            "indécis : {} {:+.1} c ou {} {:+.1} c",
            note_name(first.midi),
            first.cents,
            note_name(second.midi),
            second.cents
        ),
    }
}

/// Analyse un dossier d'accord et en montre les intervalles.
fn chord(
    folder: &Path,
    record: &ChordRecord,
    target: &dyn Fn(u8) -> f64,
    readings: &mut Vec<(u8, f64)>,
    detail: bool,
) -> anyhow::Result<(ChordAnalysis, KeptChord)> {
    let noise = read_mono(&folder.join(&record.silence_file))
        .ok()
        .map(|(n, _)| n);
    let mut takes = Vec::new();
    for &m in &record.midis {
        let kept = record
            .takes
            .iter()
            .find(|t| t.take == ChordTake::Note(m))
            .ok_or_else(|| anyhow::anyhow!("{} : prise seule absente", note_name(m)))?;
        takes.push((m, read_mono(&folder.join(&kept.file))?));
    }
    let chord_take = record
        .takes
        .iter()
        .find(|t| t.take == ChordTake::All)
        .map(|k| read_mono(&folder.join(&k.file)))
        .transpose()?;
    let parsed = Chord {
        midis: record.midis.clone(),
    };
    let (analysis, mut kept) = analyse_takes(
        &ChordTakes {
            chord: &parsed,
            sample_rate: record.sample_rate,
            silence: noise.as_deref(),
            notes: takes.iter().map(|(m, (x, _))| (*m, x.as_slice())).collect(),
            all: chord_take.as_ref().map(|(x, _)| x.as_slice()),
        },
        target,
    )?;
    kept.at = record.recorded_at.with_timezone(&chrono::Utc);
    kept.recordings = Some(folder.to_path_buf());

    let name = |i: usize| note_name(record.midis[i]);
    println!(
        "Accord {}  ({}, {})",
        record.chord,
        record.recorded_at.format("%Y-%m-%d %Hh%M"),
        folder.display()
    );
    if chord_take.is_none() {
        println!("  (pas de prise de l'accord : battements d'après les notes seules)");
    }
    print!("  Notes seules, aiguille :");
    for (i, (m, _)) in takes.iter().enumerate() {
        let reading = kept.readings.iter().find(|r| r.0 == *m).map(|r| r.1);
        if let Some(r) = reading {
            readings.push((*m, r));
        }
        print!(
            "  {} {}",
            name(i),
            reading.map_or("?".to_string(), |v| format!("{v:+.1} c"))
        );
    }
    println!();

    for lo in 0..record.midis.len() {
        for hi in lo + 1..record.midis.len() {
            let Some(top) = analysis
                .pairs
                .iter()
                .find(|p| p.lo == lo && p.hi == hi && p.primary)
            else {
                continue;
            };
            let speed = if top.is_octave() {
                ""
            } else if top.difference().abs() > top.reference.abs() + 0.15 {
                "  trop vite"
            } else if top.difference().abs() + 0.15 < top.reference.abs() {
                "  trop lent"
            } else {
                "  juste"
            };
            let source = match (top.measured_difference, top.measured) {
                (Some(_), _) => format!(
                    "mesuré dans l'accord ; notes seules {:.2}/s",
                    top.predicted().abs()
                ),
                (None, Some(b)) => format!(
                    "d'après les notes seules, moins sûr ; enveloppe dans l'accord {:.2}/s",
                    b.envelope
                ),
                (None, None) => "d'après les notes seules, moins sûr".to_string(),
            };
            println!(
                "  {:16} {}-{}  p{}/p{} à {:.0} Hz : {:.2}/s, tempérament égal {:.2}/s{}  ({})",
                interval_name(top.semitones),
                name(lo),
                name(hi),
                top.k_lo,
                top.k_hi,
                (top.hz_lo + top.hz_hi) / 2.0,
                top.difference().abs(),
                top.reference.abs(),
                speed,
                source
            );
            if top.is_octave() {
                println!(
                    "  {:16} octave : montrée, mais hors du calcul de correction",
                    ""
                );
            } else {
                println!(
                    "  {:16} écart au tempérament égal : {:+.1} c",
                    "",
                    top.excess_cents()
                );
            }
        }
    }
    if detail {
        println!("  Toutes les paires :");
        for p in &analysis.pairs {
            println!(
                "    {} p{:<2} / {} p{:<2} {:6.0} Hz  {:+6.2}/s (réf. {:+6.2})  écart {:+5.1} c  poids {:.2}{}",
                name(p.lo),
                p.k_lo,
                name(p.hi),
                p.k_hi,
                (p.hz_lo + p.hz_hi) / 2.0,
                p.difference(),
                p.reference,
                p.excess_cents(),
                p.weight,
                if p.is_octave() {
                    "  octave"
                } else if p.primary {
                    "  première coïncidence"
                } else {
                    ""
                }
            );
        }
    }
    println!();
    Ok((analysis, kept))
}
