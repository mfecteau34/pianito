//! entropie : calcule, d'après les prises gardées de chaque note, la cible
//! de chaque note qui minimise l'entropie (méthode d'Entropy Piano Tuner,
//! voir `pianito::tuning::entropy`), et écrit une courbe utilisable avec
//! `pianito --target-curve`.
//!
//! Usage : entropie [--fichier NOM] [--graines N] [--plafond C] [--plafond-grave C]
//!                  [--sortie DIR] [--rapide]
//!   --fichier        fichier d'accordage (défaut : le plus récemment utilisé)
//!   --graines        nombre de calculs indépendants, moyennés (défaut 8)
//!   --plafond        écart maximal (cents) entre la nouvelle cible et l'actuelle
//!   --plafond-grave  le même pour A0-B1 seulement
//!   --sortie         dossier de sortie (défaut :
//!                    ~/.local/share/pianito/entropy/<fichier>/<date heure>)
//!   --rapide         calcul court (essais)
//!
//! Prises lues, la plus récente de chaque note, corde 1 :
//!   ~/.local/share/pianito/recordings/<fichier>/<date>-<note>/<HHhMM>/<note>_string1.wav
//!   ~/pianito-field/<date>-<note>/<HHhMM>/<note>_corde1.wav
//! À défaut, la série du 26 nov. (~/pianito-field/serie-1-sourdines/p1_sweep/takes),
//! placée à la valeur de fin de note de la dernière séance (« approximatif »).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use pianito::audio::verify::analyze_take;
use pianito::tuning::entropy::{compute, measure_partials, NoteInput, Settings};
use pianito::tuning::stretch::{StretchCurve, StretchMode};
use pianito::tuning::tuning_file::{TuningFile, TuningFileStore};
use pianito::tuning::Note;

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

fn name(midi: u8) -> String {
    Note::from_midi(midi).map_or(format!("MIDI{midi}"), |n| n.display_name())
}

/// `C#2` -> 37.
fn midi_of(text: &str) -> Option<u8> {
    (21..=108).find(|&m| name(m) == text)
}

/// La cible actuelle de chaque note (cents par rapport au tempérament égal).
fn current_curve(tf: &TuningFile) -> anyhow::Result<(Vec<f64>, String)> {
    let s = &tf.settings;
    if let Some(c) = s.target_curve.as_ref().filter(|c| c.enabled) {
        let curve = StretchCurve::from_table(&c.content)?;
        return Ok((
            (21..=108).map(|m| curve.offset_cents(m) as f64).collect(),
            format!("courbe « {} »", c.source),
        ));
    }
    let profile = s.profile.as_ref().map(|p| p.load()).transpose()?;
    let curve = match (s.stretch, &profile) {
        (StretchMode::Off, _) => None,
        (StretchMode::Register, Some(p)) => Some(StretchCurve::from_profile_register(p)?),
        (StretchMode::Wide, Some(p)) => Some(StretchCurve::from_profile_wide(p)?),
        (StretchMode::Profile, Some(p)) => Some(StretchCurve::from_profile(p)?),
        _ => Some(StretchCurve::railsback_default()),
    };
    Ok((
        (21..=108)
            .map(|m| curve.as_ref().map_or(0.0, |c| c.offset_cents(m) as f64))
            .collect(),
        format!("étirement {:?}", s.stretch).to_lowercase(),
    ))
}

/// La prise la plus récente de chaque note : (dossier, fichier corde 1, silence).
fn latest_takes(roots: &[PathBuf]) -> BTreeMap<u8, (String, PathBuf, Option<PathBuf>)> {
    let mut out: BTreeMap<u8, (String, PathBuf, Option<PathBuf>)> = BTreeMap::new();
    for root in roots {
        let Ok(days) = std::fs::read_dir(root) else {
            continue;
        };
        for day in days.flatten() {
            let dname = day.file_name().to_string_lossy().to_string();
            // AAAA-MM-JJ-NOTE
            if dname.len() < 13 || !dname[..10].chars().all(|c| c.is_ascii_digit() || c == '-') {
                continue;
            }
            let Some(midi) = midi_of(&dname[11..]) else {
                continue;
            };
            let note = name(midi);
            let Ok(times) = std::fs::read_dir(day.path()) else {
                continue;
            };
            for t in times.flatten() {
                let tname = t.file_name().to_string_lossy().to_string();
                if tname.contains("long") {
                    continue;
                }
                let take = [format!("{note}_string1.wav"), format!("{note}_corde1.wav")]
                    .into_iter()
                    .map(|f| t.path().join(f))
                    .find(|p| p.exists());
                let Some(take) = take else { continue };
                let key = format!("{}/{}", dname, tname);
                let silence =
                    Some(t.path().join(format!("{note}_silence.wav"))).filter(|p| p.exists());
                let newer = out.get(&midi).is_none_or(|(k, _, _)| {
                    key[..10].to_string() + &key[key.len() - 5..]
                        > k[..10].to_string() + &k[k.len() - 5..]
                });
                if newer {
                    out.insert(midi, (key, take, silence));
                }
            }
        }
    }
    out
}

/// La valeur de fin de note de chaque note dans la dernière séance du fichier.
fn session_values(tf: &TuningFile) -> BTreeMap<u8, f64> {
    let mut best: Option<(String, serde_json::Value)> = None;
    let dir =
        directories::ProjectDirs::from("", "", "pianito").map(|d| d.data_dir().join("sessions"));
    if let Some(Ok(entries)) = dir.map(std::fs::read_dir) {
        for e in entries.flatten() {
            let Ok(text) = std::fs::read_to_string(e.path()) else {
                continue;
            };
            let Ok(j) = serde_json::from_str::<serde_json::Value>(&text) else {
                continue;
            };
            if j["tuning_file_id"].as_str() != Some(tf.id.as_str()) {
                continue;
            }
            let at = j["updated_at"].as_str().unwrap_or("").to_string();
            if best.as_ref().is_none_or(|(b, _)| at > *b) {
                best = Some((at, j));
            }
        }
    }
    let mut out = BTreeMap::new();
    if let Some((_, j)) = best {
        for n in j["completed_notes"].as_array().into_iter().flatten() {
            if let (Some(m), Some(c)) = (n["midi"].as_u64(), n["final_cents"].as_f64()) {
                out.insert(m as u8, c);
            }
        }
    }
    out
}

struct Args {
    file: Option<String>,
    seeds: usize,
    cap: Option<f64>,
    cap_bass: Option<f64>,
    out: Option<PathBuf>,
    quick: bool,
}

fn args() -> Result<Args, String> {
    let usage = "Usage : entropie [--fichier NOM] [--graines N] [--plafond C] [--plafond-grave C] [--sortie DIR] [--rapide]";
    let mut a = Args {
        file: None,
        seeds: 8,
        cap: None,
        cap_bass: None,
        out: None,
        quick: false,
    };
    let mut it = std::env::args().skip(1);
    let num = |v: Option<String>| {
        v.and_then(|s| s.replace(',', ".").parse::<f64>().ok())
            .ok_or(usage)
    };
    while let Some(x) = it.next() {
        match x.as_str() {
            "--fichier" => a.file = Some(it.next().ok_or(usage)?),
            "--graines" => a.seeds = num(it.next())?.max(1.0) as usize,
            "--plafond" => a.cap = Some(num(it.next())?),
            "--plafond-grave" => a.cap_bass = Some(num(it.next())?),
            "--sortie" => a.out = Some(PathBuf::from(it.next().ok_or(usage)?)),
            "--rapide" => a.quick = true,
            _ => return Err(usage.into()),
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

fn run(a: Args) -> anyhow::Result<()> {
    let store =
        TuningFileStore::user().ok_or_else(|| anyhow::anyhow!("dossier de données introuvable"))?;
    let tf = match &a.file {
        Some(n) => store.find(n).map_err(anyhow::Error::msg)?,
        None => store
            .list()
            .0
            .into_iter()
            .next()
            .ok_or_else(|| anyhow::anyhow!("aucun fichier d'accordage"))?,
    };
    let a4 = tf.settings.a4 as f64;
    let (current, source) = current_curve(&tf)?;
    let data = directories::ProjectDirs::from("", "", "pianito")
        .ok_or_else(|| anyhow::anyhow!("dossier de données introuvable"))?
        .data_dir()
        .to_path_buf();
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    let roots = vec![
        pianito::tuning::chord::recordings_root(&data.join("recordings"), Some(&tf.name)),
        home.join("pianito-field"),
    ];
    let fallback = home.join("pianito-field/serie-1-sourdines/p1_sweep/takes");
    println!(
        "Fichier « {} », A4 = {}, cibles actuelles : {}",
        tf.name, a4, source
    );

    let takes = latest_takes(&roots);
    let finals = session_values(&tf);
    let target_hz =
        |k: usize| a4 * 2f64.powf((k as f64 - 48.0) / 12.0) * 2f64.powf(current[k] / 1200.0);
    let mut notes = Vec::with_capacity(88);
    let mut origin = Vec::with_capacity(88);
    // Le fichier de chaque note et l'aiguille lue sur ce fichier même.
    let mut files: Vec<(PathBuf, f64)> = Vec::with_capacity(88);
    for k in 0..88 {
        let midi = 21 + k as u8;
        let t = target_hz(k);
        let (input, from) = if let Some((key, take, silence)) = takes.get(&midi) {
            let (x, sr) = read_mono(take)?;
            let noise = silence
                .as_ref()
                .and_then(|p| read_mono(p).ok())
                .map(|(n, _)| n);
            let reading = analyze_take(&x, sr, midi, t, noise.as_deref())
                .and_then(|r| r.value(midi, true))
                .map(|(v, _)| v)
                .unwrap_or(0.0);
            let spectrum = measure_partials(&x, sr, midi, t * 2f64.powf(reading / 1200.0))
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "{} : partiels introuvables ({})",
                        name(midi),
                        take.display()
                    )
                })?;
            files.push((take.clone(), reading));
            (NoteInput { spectrum, reading }, key.clone())
        } else {
            // Série du 26 nov. : la forme de la note, placée où elle est maintenant.
            let file = std::fs::read_dir(&fallback)
                .ok()
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .is_some_and(|f| f.to_string_lossy().starts_with(&format!("n{midi:03}_")))
                })
                .max()
                .ok_or_else(|| anyhow::anyhow!("{} : aucune prise", name(midi)))?;
            let (x, sr) = read_mono(&file)?;
            let old = analyze_take(&x, sr, midi, t, None)
                .and_then(|r| r.value(midi, true))
                .map(|(v, _)| v)
                .unwrap_or(0.0);
            let now = finals.get(&midi).copied().unwrap_or(0.0);
            let spectrum = measure_partials(&x, sr, midi, t * 2f64.powf(old / 1200.0))
                .ok_or_else(|| anyhow::anyhow!("{} : partiels introuvables", name(midi)))?
                .shifted(now - old);
            files.push((file.clone(), old));
            (
                NoteInput {
                    spectrum,
                    reading: now,
                },
                "26 nov. (approximatif)".to_string(),
            )
        };
        notes.push(input);
        origin.push(from);
    }
    let fallbacks: Vec<String> = (0..88)
        .filter(|&k| origin[k].contains("approximatif"))
        .map(|k| name(21 + k as u8))
        .collect();
    println!(
        "Prises : {} notes récentes{}",
        88 - fallbacks.len(),
        if fallbacks.is_empty() {
            String::new()
        } else {
            format!(
                ", {} d'après le 26 nov. ({})",
                fallbacks.len(),
                fallbacks.join(", ")
            )
        }
    );

    let mut settings = Settings {
        seeds: (1..=a.seeds as u64).collect(),
        cap: a.cap,
        cap_low_bass: a.cap_bass,
        ..Settings::default()
    };
    if a.quick {
        settings.patience = 5_000;
        settings.max_tries = 30_000;
    }
    println!(
        "Calcul ({} graine{})…",
        settings.seeds.len(),
        if settings.seeds.len() > 1 { "s" } else { "" }
    );
    let out = compute(&notes, &current, &settings)?;
    let curve = out.curve(&current);

    let now = chrono::Local::now();
    let dir = a.out.unwrap_or_else(|| {
        pianito::tuning::chord::recordings_root(&data.join("entropy"), Some(&tf.name))
            .join(now.format("%Y-%m-%d-%Hh%M").to_string())
    });
    std::fs::create_dir_all(&dir)?;
    let mut csv = format!(
        "# Courbe « entropie » du fichier « {} », {}\n# Cible de chaque note en cents par rapport au tempérament égal (La4 = --a4).\n# Usage : pianito --target-curve {}\n# note, cents\n",
        tf.name,
        now.format("%Y-%m-%d %Hh%M"),
        dir.join("courbe.csv").display()
    );
    let mut table = String::from("note,midi,cible_actuelle_c,lecture_c,deplacement_c,dispersion_c,nouvelle_cible_c,changement_c,prise,lecture_fichier_c,fichier\n");
    for k in 0..88 {
        let n = name(21 + k as u8);
        csv += &format!("{n}, {:.1}\n", curve[k]);
        table += &format!(
            "{n},{},{:.1},{:.1},{:.1},{:.1},{:.1},{:.1},{},{:.2},{}\n",
            21 + k,
            current[k],
            out.reading[k],
            out.shift[k],
            out.spread[k],
            curve[k],
            curve[k] - current[k],
            origin[k],
            files[k].1,
            files[k].0.display()
        );
    }
    std::fs::write(dir.join("courbe.csv"), csv)?;
    std::fs::write(dir.join("tableau.csv"), table)?;

    println!("\nnote  lecture  déplacement (±)   visée à l'aiguille   prise");
    for k in 0..88 {
        let change = curve[k] - current[k];
        let flag = if out.spread[k] > 2.0 {
            "  incertain"
        } else {
            ""
        };
        println!(
            "{:4} {:+6.1}   {:+6.1} ({:.1})        {:+6.1}{}        {}",
            name(21 + k as u8),
            out.reading[k],
            out.shift[k],
            out.spread[k],
            change,
            flag,
            origin[k]
        );
    }
    println!("\nlecture : l'aiguille sur la prise ; déplacement : de combien bouger la note ;");
    println!("visée à l'aiguille : où amener l'aiguille (cible actuelle) pour être sur la courbe entropie.");
    for (lo, hi, lab) in [
        (0, 15, "A0-B1"),
        (15, 27, "C2-B2"),
        (27, 39, "C3-B3"),
        (39, 51, "C4-B4"),
        (51, 63, "C5-B5"),
        (63, 75, "C6-B6"),
        (75, 88, "C7-C8"),
    ] {
        let d: Vec<f64> = (lo..hi).map(|k| curve[k] - current[k]).collect();
        let mean = d.iter().sum::<f64>() / d.len() as f64;
        let big = d.iter().filter(|v| v.abs() >= 3.0).count();
        println!("{lab:6} écart moyen {mean:+5.1} c, {big} note(s) à 3 c ou plus");
    }
    for (i, (h0, h1)) in out.entropy.iter().enumerate() {
        println!("graine {} : entropie {:.4} -> {:.4}", i + 1, h0, h1);
    }
    println!(
        "\nCourbe : {}\nTableau : {}",
        dir.join("courbe.csv").display(),
        dir.join("tableau.csv").display()
    );
    Ok(())
}
