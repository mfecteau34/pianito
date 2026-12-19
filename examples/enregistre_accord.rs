//! enregistre-accord : enregistre un accord (chaque note seule, puis
//! l'accord), avec un silence au début, pour l'analyser après coup.
//!
//! Usage : enregistre-accord ACCORD [--fichier NOM] [--dossier DIR] [--duree S]
//!   ACCORD     c2-e2-g2, c2-e2, "C1 E1 G1", c#2-f2...
//!   --fichier  fichier d'accordage pianito (défaut : le plus récemment utilisé)
//!   --dossier  dossier de base (défaut : ~/.local/share/pianito/recordings)
//!   --duree    secondes de son après la frappe, pour chaque prise
//!              (défaut : 15 s à partir de C2, 20 s en dessous)
//!
//! Prises, dans <dossier>/<fichier d'accordage>/AAAA-MM-JJ-<ACCORD>/HHhMM/ :
//!   <ACCORD>_silence.wav  3 s de la pièce seule (bruits de fond)
//!   <ACCORD>_<NOTE>.wav   chaque note seule, toutes ses cordes, sans sourdine
//!   <ACCORD>_chord.wav    l'accord
//!   chord.json            ce qui a été enregistré
//!
//! Touches (sans Entrée) :
//!   avant une prise     Entrée ou Espace enregistrer, b précédente, q quitter
//!   pendant une prise   r recommencer, b précédente, q quitter
//!   prise douteuse      Entrée refaire, g garder quand même, b précédente, q quitter
//!
//! La logique (noms, prises, durées, chord.json) est dans
//! `pianito::tuning::chord`, pour l'intégrer à pianito plus tard.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal;

use pianito::audio::verify::{onset, peak_dbfs};
use pianito::audio::{AudioSource, MicCapture, Recorder};
use pianito::tuning::chord::{
    note_name, recordings_root, silence_file_name, Chord, ChordRecord, ChordTake, KeptTake,
    REACH_SECS, SILENCE_SECS,
};
use pianito::tuning::tuning_file::{TuningFile, TuningFileStore};
use pianito::tuning::verification::{check_take, recordings_folder, write_wav, TakeProblem};

/// Une ligne à l'écran (le terminal est en mode brut : \r\n).
fn say(text: &str) {
    let mut out = std::io::stdout();
    for line in text.split('\n') {
        let _ = write!(out, "{}\r\n", line);
    }
    let _ = out.flush();
}

/// Rend le terminal à son état normal, même en cas d'erreur.
struct Raw;

impl Raw {
    fn on() -> anyhow::Result<Self> {
        terminal::enable_raw_mode()?;
        Ok(Raw)
    }
}

impl Drop for Raw {
    fn drop(&mut self) {
        let _ = terminal::disable_raw_mode();
    }
}

/// Une touche dans le délai (minuscule ; Entrée et Espace donnent '\n'),
/// ou None. Ctrl-C donne 'q'.
fn key(wait: Duration) -> Option<char> {
    if !event::poll(wait).ok()? {
        return None;
    }
    match event::read().ok()? {
        Event::Key(k) if k.kind != KeyEventKind::Release => match k.code {
            KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => Some('q'),
            KeyCode::Enter | KeyCode::Char(' ') => Some('\n'),
            KeyCode::Esc => Some('q'),
            KeyCode::Char(c) => Some(c.to_ascii_lowercase()),
            _ => None,
        },
        _ => None,
    }
}

/// Attend une des touches `valid`.
fn wait_for(prompt: &str, valid: &str) -> char {
    print!("{}", prompt);
    let _ = std::io::stdout().flush();
    loop {
        if let Some(k) = key(Duration::from_millis(200)) {
            if valid.contains(k) {
                say("");
                return k;
            }
        }
    }
}

/// Comment une prise d'enregistrement s'est terminée.
enum Rec {
    Done(Vec<f32>),
    Key(char),
}

/// Enregistre `secs` secondes ; `strike` : afficher « Frappe ! ».
fn record(recorder: &Recorder, sr: u32, secs: f32, strike: bool) -> anyhow::Result<Rec> {
    let need = (secs * sr as f32) as usize;
    recorder.start(need + sr as usize);
    let start = Instant::now();
    loop {
        let got = recorder.len();
        if got >= need {
            let mut x = recorder.stop();
            x.truncate(need);
            print!("\r{:70}\r", "");
            return Ok(Rec::Done(x));
        }
        let elapsed = start.elapsed().as_secs_f32();
        if got == 0 && elapsed > 3.0 {
            recorder.stop();
            say("");
            anyhow::bail!(
                "aucun son n'arrive du micro (H1 branché ? pianito ouvert sur le même micro ?)"
            );
        }
        let left = (need - got) as f32 / sr as f32;
        let what = if strike { "Frappe !  " } else { "Silence…  " };
        print!(
            "\r  ● {}{:4.1} s   [r] recommencer  [b] précédente  [q] quitter ",
            what, left
        );
        let _ = std::io::stdout().flush();
        if let Some(k @ ('r' | 'b' | 'q')) = key(Duration::from_millis(100)) {
            recorder.stop();
            say("");
            return Ok(Rec::Key(k));
        }
    }
}

/// Les problèmes d'un silence : un bruit passager (porte, voix, pas) plus
/// de 12 dB au-dessus du niveau habituel de la pièce.
fn check_silence(x: &[f32], sr: u32) -> Vec<String> {
    let b = (sr as usize / 20).max(1);
    let mut rms: Vec<f64> = x
        .chunks_exact(b)
        .map(|c| (c.iter().map(|&v| (v as f64).powi(2)).sum::<f64>() / b as f64).sqrt())
        .collect();
    if rms.is_empty() {
        return vec!["silence vide".into()];
    }
    let loudest = rms.iter().cloned().fold(0.0, f64::max);
    rms.sort_by(f64::total_cmp);
    let usual = rms[rms.len() / 2].max(1e-9);
    let over = 20.0 * (loudest / usual).log10();
    if over > 12.0 {
        vec![format!(
            "un bruit passager pendant le silence ({:.0} dB au-dessus de la pièce)",
            over
        )]
    } else {
        Vec::new()
    }
}

/// Les problèmes d'une prise, en français.
fn problems_fr(p: &TakeProblem) -> String {
    match p {
        TakeProblem::TooQuiet(db) => format!(
            "à peine au-dessus de la pièce ({:.0} dB) : la note a-t-elle été frappée ?",
            db
        ),
        TakeProblem::Clipped(db) => format!(
            "saturée ({:.1} dBFS) : frappe moins fort ou baisse le gain du H1",
            db
        ),
        TakeProblem::StrikeTooEarly => "frappée avant « Frappe ! » : à refaire".into(),
        TakeProblem::StrikeTooLate => "frappée trop tard : pas assez de son après la frappe".into(),
        TakeProblem::WrongNote(c) => {
            format!("la note entendue est à {:+} c : mauvaise touche ?", c)
        }
        TakeProblem::NoAudio => "aucun son".into(),
    }
}

struct Args {
    chord: Chord,
    file: Option<String>,
    base: Option<PathBuf>,
    secs: Option<f32>,
}

fn args() -> Result<Args, String> {
    let usage = "Usage : enregistre-accord ACCORD [--fichier NOM] [--dossier DIR] [--duree S]\n\
                 Exemple : enregistre-accord c2-e2-g2";
    let mut chord = None;
    let (mut file, mut base, mut secs) = (None, None, None);
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "-h" | "--help" => return Err(usage.into()),
            "--fichier" => file = Some(it.next().ok_or(usage)?),
            "--dossier" => base = Some(PathBuf::from(it.next().ok_or(usage)?)),
            "--duree" => {
                let s: f32 = it
                    .next()
                    .and_then(|s| s.parse().ok())
                    .filter(|s: &f32| (3.0..=60.0).contains(s))
                    .ok_or("--duree : entre 3 et 60 secondes")?;
                secs = Some(s);
            }
            _ if chord.is_none() => chord = Some(Chord::parse(&a).map_err(|e| e.to_string())?),
            _ => return Err(usage.into()),
        }
    }
    Ok(Args {
        chord: chord.ok_or(usage)?,
        file,
        base,
        secs,
    })
}

fn tuning_file(wanted: Option<&str>) -> Result<Option<TuningFile>, String> {
    let Some(store) = TuningFileStore::user() else {
        return Ok(None);
    };
    match wanted {
        Some(name) => store.find(name).map(Some),
        None => Ok(store.list().0.into_iter().next()),
    }
}

fn save_record(folder: &Path, record: &ChordRecord) -> anyhow::Result<()> {
    std::fs::write(
        folder.join("chord.json"),
        serde_json::to_string_pretty(record)?,
    )?;
    Ok(())
}

fn main() {
    let a = match args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{}", e);
            std::process::exit(2);
        }
    };
    if let Err(e) = run(a) {
        let _ = terminal::disable_raw_mode();
        eprintln!("\nErreur : {}", e);
        std::process::exit(1);
    }
}

fn run(a: Args) -> anyhow::Result<()> {
    let chord = a.chord;
    let tf = tuning_file(a.file.as_deref()).map_err(anyhow::Error::msg)?;
    let base = match a.base {
        Some(b) => b,
        None => directories::ProjectDirs::from("", "", "pianito")
            .ok_or_else(|| anyhow::anyhow!("dossier de données introuvable"))?
            .data_dir()
            .join("recordings"),
    };
    let now = chrono::Local::now();
    let folder = recordings_folder(
        &recordings_root(&base, tf.as_ref().map(|f| f.name.as_str())),
        &chord.name(),
        now,
    );
    let secs = a.secs.unwrap_or_else(|| chord.take_secs());

    let mic = MicCapture::new()?;
    let sr = mic.sample_rate();
    let recorder = mic.recorder();

    println!(
        "Accord {} ({})",
        chord.name(),
        match &tf {
            Some(f) => format!("fichier d'accordage « {} », A4 = {}", f.name, f.settings.a4),
            None => "sans fichier d'accordage".into(),
        }
    );
    println!("Micro : {} ({} Hz)", mic.device_name(), sr);
    println!("Dossier : {}", folder.display());
    println!(
        "Prises : silence {} s, puis chaque note seule et l'accord, {} s de son chacune.",
        SILENCE_SECS, secs
    );
    println!(
        "H1 à sa place habituelle, gain inchangé, aucune sourdine. Force moyenne, sans pédale,"
    );
    println!("garde les touches enfoncées jusqu'à la fin de la prise.");
    println!("Ferme pianito s'il est ouvert (même micro).");

    let mut kept = ChordRecord {
        chord: chord.name(),
        midis: chord.midis.clone(),
        tuning_file: tf.as_ref().map(|f| f.name.clone()),
        a4: tf.as_ref().map(|f| f.settings.a4),
        recorded_at: now,
        sample_rate: sr,
        silence_file: silence_file_name(&chord),
        silence_secs: SILENCE_SECS,
        takes: Vec::new(),
    };

    // Étape 0 : le silence ; puis les prises.
    let plan = chord.plan();
    let steps = plan.len() + 1;
    let _raw = Raw::on()?;
    let mut i = 0;
    while i < steps {
        let take = (i > 0).then(|| plan[i - 1]);
        let what = match take {
            None => {
                "Silence : ne joue rien, ne bouge pas (bruits de fond de la pièce).".to_string()
            }
            Some(ChordTake::Note(m)) => format!("{} seule.", note_name(m)),
            Some(ChordTake::All) => format!(
                "L'accord {} : toutes les notes ensemble, en même temps.",
                chord.name()
            ),
        };
        say(&format!("\n▶ ({}/{}) {}", i + 1, steps, what));
        let mut k = wait_for(
            "  [Entrée] enregistrer  [b] précédente  [q] quitter ",
            "\nbq",
        );
        loop {
            match k {
                'q' => {
                    say("Arrêt.");
                    return Ok(());
                }
                'b' => {
                    if i == 0 {
                        say("  C'est déjà la première prise.");
                    }
                    i = i.saturating_sub(1);
                    break;
                }
                _ => {}
            }
            let length = match take {
                None => SILENCE_SECS,
                Some(_) => REACH_SECS + secs,
            };
            let x = match record(&recorder, sr, length, take.is_some())? {
                Rec::Key('r') => {
                    say("  On recommence.");
                    k = '\n';
                    continue;
                }
                Rec::Key(other) => {
                    k = other;
                    continue;
                }
                Rec::Done(x) => x,
            };
            let problems: Vec<String> = match take {
                None => check_silence(&x, sr),
                Some(t) => check_take(&x, sr, t.check_midi(&chord))
                    .iter()
                    // L'accord n'est pas une seule note : pas de contrôle de touche.
                    .filter(|p| !(t == ChordTake::All && matches!(p, TakeProblem::WrongNote(_))))
                    .map(problems_fr)
                    .collect(),
            };
            let peak = peak_dbfs(&x);
            let keep = if problems.is_empty() {
                true
            } else {
                for p in &problems {
                    say(&format!("  ⚠ {}", p));
                }
                k = wait_for(
                    "  [Entrée] refaire  [g] garder quand même  [b] précédente  [q] quitter ",
                    "\ngbq",
                );
                k == 'g'
            };
            if !keep {
                continue;
            }
            std::fs::create_dir_all(&folder)?;
            match take {
                None => {
                    write_wav(&folder.join(&kept.silence_file), &x, sr)?;
                    say(&format!(
                        "  OK (pièce, crête {:.0} dBFS) -> {}",
                        peak, kept.silence_file
                    ));
                }
                Some(t) => {
                    let file = t.file_name(&chord);
                    write_wav(&folder.join(&file), &x, sr)?;
                    kept.takes.retain(|kt| kt.take != t);
                    kept.takes.push(KeptTake {
                        take: t,
                        file: file.clone(),
                        secs: length,
                        strike_secs: onset(&x, sr) as f32 / sr as f32,
                        peak_dbfs: peak,
                        problems,
                    });
                    say(&format!("  OK (crête {:.0} dBFS) -> {}", peak, file));
                }
            }
            save_record(&folder, &kept)?;
            i += 1;
            break;
        }
    }
    say(&format!("\nPrises enregistrées dans {}", folder.display()));
    Ok(())
}
