//! enregistre-piano : tournée de vérification. « Verify note » sur chaque
//! note d'une plage, l'une après l'autre : chaque corde seule (sourdine sur
//! les autres), puis l'unisson, comme dans pianito. Chaque rapport est gardé
//! dans la mémoire des vérifications du fichier d'accordage (ce que pianito
//! montre sous l'aiguille : compromis d'unisson, visée d'accord) et dans son
//! historique (tuning-files/history/, jamais réécrit), et la
//! tournée peut être reprise là où elle s'est arrêtée. À la fin, la liste
//! des notes à retoucher.
//!
//! Usage : enregistre-piano [PLAGE] [--fichier NOM] [--nouvelle] [--sans-prises]
//!   PLAGE          a0-c8 (défaut), c2-b3, f#3...
//!   --fichier      fichier d'accordage (défaut : le plus récemment utilisé)
//!   --nouvelle     recommencer une tournée (défaut : reprendre celle en cours
//!                  si elle porte sur la même plage)
//!   --sans-prises  ne pas garder les prises (défaut : gardées comme pianito
//!                  les garde, dans recordings/<fichier>/<date>-<note>/<HHhMM>/)
//!
//! Touches (sans Entrée) :
//!   avant une note      Espace commencer, s passer la note, q quitter
//!   avant une prise     Espace enregistrer, b prise précédente, q quitter
//!   pendant une prise   r recommencer, q quitter
//!   prise douteuse      Espace refaire, g garder quand même, b précédente, q quitter
//!   rapport             Espace note suivante, v refaire la note, b refaire la
//!                       dernière prise, q quitter
//!
//! Ferme pianito avant (même micro). La logique de la tournée est dans
//! `pianito::tuning::tour`, pour l'intégrer à pianito.

use std::io::Write;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::terminal;

use pianito::audio::{AudioSource, MicCapture};
use pianito::tuning::chord::{note_name, recordings_root};
use pianito::tuning::chord_advice::ChordStore;
use pianito::tuning::history::{self, Observation, Origin};
use pianito::tuning::tour::Tour;
use pianito::tuning::tuning_file::{TuningFile, TuningFileStore};
use pianito::tuning::verification::{
    recordings_folder, Overtones, Phase, Reason, Report, Room, Take, TakeProblem, Verification,
    Verifications,
};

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
/// ou None. Ctrl-C et Échap donnent 'q'.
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

fn string_fr(n: u8, strings: u8) -> &'static str {
    match (strings, n) {
        (3, 1) | (2, 1) => "gauche",
        (3, 2) => "milieu",
        (3, 3) | (2, 2) => "droite",
        _ => "la corde",
    }
}

fn instruction_fr(take: Take, strings: u8) -> String {
    match take {
        Take::String(n) if strings > 1 => format!(
            "Corde {} ({}) seule : sourdine sur {}.",
            n,
            string_fr(n, strings),
            if strings > 2 { "les autres" } else { "l'autre" }
        ),
        Take::String(_) => "La note.".to_string(),
        Take::Unison => "Unisson : retirer toutes les sourdines.".to_string(),
    }
}

fn problem_fr(p: &TakeProblem) -> String {
    match p {
        TakeProblem::TooQuiet(db) => format!(
            "à peine au-dessus de la pièce ({:.0} dB) : la note a-t-elle été frappée ?",
            db
        ),
        TakeProblem::Clipped(db) => format!(
            "saturée ({:.1} dBFS) : frappe moins fort ou baisse le gain du H1",
            db
        ),
        TakeProblem::StrikeTooEarly => "frappée trop tôt : à refaire".into(),
        TakeProblem::StrikeTooLate => "frappée trop tard : pas assez de son après la frappe".into(),
        TakeProblem::WrongNote(c) => {
            format!("la note entendue est à {:+} c : mauvaise touche ?", c)
        }
        TakeProblem::NoAudio => {
            "aucun son du micro (H1 branché ? pianito ouvert sur le même micro ?)".into()
        }
    }
}

/// Le rapport, en français.
fn print_report(r: &Report) {
    for x in &r.readings {
        let name = if r.strings > 1 {
            format!("corde {} ({})", x.string, string_fr(x.string, r.strings))
        } else {
            "note".to_string()
        };
        let verdict = match r.advice.iter().find(|a| a.string == x.string) {
            None => "ok".to_string(),
            Some(a) => format!(
                "à retoucher : viser {:+.1} ({})",
                a.aim,
                match a.reason {
                    Reason::OffTarget => "hors tolérance",
                    Reason::AwayFromOthers => "loin des autres cordes",
                    Reason::Overtones => "compromis d'unisson",
                }
            ),
        };
        say(&format!(
            "    {:<18} {:+6.1} c   {}",
            name, x.cents, verdict
        ));
    }
    if r.strings > 1 && r.beats_measurable {
        let beats = match r.unison_gap {
            Some(g) => format!("battement {:.1} c", g),
            None => "pas de battement".to_string(),
        };
        say(&format!("    {:<18}            {}", "unisson", beats));
    }
    match r.overtones() {
        Some(Overtones::Compromise { aims, best_hz, .. }) => say(&format!(
            "  Compromis d'unisson : gauche {:+.1}, droite {:+.1} (environ {:.1} battement/s).",
            aims[0].1, aims[1].1, best_hz
        )),
        Some(Overtones::Agree { hz, .. }) => say(&format!(
            "  Partiels des deux cordes d'accord ({:.1} battement/s au plus) : pas de compromis.",
            hz
        )),
        None => {}
    }
    if let Some(c) = &r.chord {
        let text = if c.reached() {
            format!(
                "  Compromis d'accord {} atteint : la note à {:+.1}, visée {:+.1}.",
                c.chords, c.mean, c.shift
            )
        } else if c.judged {
            format!(
                "  Accord {} : visée {:+.1}, la note à {:+.1} ; jugée autour de cette visée.",
                c.chords, c.shift, c.mean
            )
        } else {
            format!(
                "  Compromis d'accord {} non atteint : la note à {:+.1}, visée {:+.1} (voulu ?).",
                c.chords, c.mean, c.shift
            )
        };
        say(&text);
    }
    if r.readings.is_empty() {
        say("  Aucune prise lisible : refaire la note.");
    } else if r.advice.is_empty() && !r.unison_beats() {
        say("  Juste.");
    } else if r.advice.is_empty() {
        say("  Cordes dans la tolérance ; l'unisson bat un peu.");
    }
}

struct Args {
    range: Option<(u8, u8)>,
    file: Option<String>,
    fresh: bool,
    keep_takes: bool,
}

fn args() -> Result<Args, String> {
    let usage = "Usage : enregistre-piano [PLAGE] [--fichier NOM] [--nouvelle] [--sans-prises]\n\
                 Exemples : enregistre-piano          (A0 à C8, reprend la tournée en cours)\n\
                 \x20          enregistre-piano c2-b3";
    let mut a = Args {
        range: None,
        file: None,
        fresh: false,
        keep_takes: true,
    };
    let mut it = std::env::args().skip(1);
    while let Some(x) = it.next() {
        match x.as_str() {
            "-h" | "--help" => return Err(usage.into()),
            "--fichier" => a.file = Some(it.next().ok_or(usage)?),
            "--nouvelle" => a.fresh = true,
            "--sans-prises" => a.keep_takes = false,
            s if s.starts_with('-') => return Err(usage.into()),
            s if a.range.is_none() => a.range = Some(Tour::parse_range(s)?),
            _ => return Err(usage.into()),
        }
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

/// Ce que l'utilisateur veut après une note.
enum After {
    Next,
    Quit,
}

fn run(a: Args) -> anyhow::Result<()> {
    let store =
        TuningFileStore::user().ok_or_else(|| anyhow::anyhow!("dossier de données introuvable"))?;
    let tf = tuning_file(&store, a.file.as_deref())?;
    let a4 = tf.settings.a4 as f64;
    let tolerance = tf.settings.tolerance as f64;
    let stringing = tf.settings.stringing;
    let (curve, curve_name) = tf.target_cents()?;
    let target = |m: u8| {
        a4 * 2f64.powf((m as f64 - 69.0) / 12.0) * 2f64.powf(curve[(m - 21) as usize] / 1200.0)
    };
    let verif_path = store.dir().join("verifications").join(tf.file_name());
    let tour_path = store.dir().join("tours").join(tf.file_name());
    let history_path = history::path(store.dir(), &tf.file_name());
    let chords = ChordStore::load(&store.dir().join("chords").join(tf.file_name()));
    let mut verifications = Verifications::load(&verif_path);
    let data = directories::ProjectDirs::from("", "", "pianito")
        .ok_or_else(|| anyhow::anyhow!("dossier de données introuvable"))?
        .data_dir()
        .join("recordings");
    let root = recordings_root(&data, Some(&tf.name));

    // Reprendre la tournée en cours, si elle porte sur la même plage.
    let wanted = a.range.unwrap_or((21, 108));
    let mut tour = match Tour::load(&tour_path) {
        Some(t)
            if !a.fresh
                && !t.is_finished()
                && t.notes.first() == Some(&wanted.0.min(wanted.1))
                && t.notes.last() == Some(&wanted.0.max(wanted.1)) =>
        {
            t
        }
        _ => Tour::new(wanted.0, wanted.1),
    };

    let mic = MicCapture::new()?;
    let sr = mic.sample_rate();
    let recorder = mic.recorder();

    let (behind, count) = tour.progress();
    say(&format!(
        "Tournée de vérification, {} à {} ({} notes{}), fichier « {} », A4 = {}, tolérance {} c, courbe {}.",
        note_name(tour.notes[0]),
        note_name(*tour.notes.last().unwrap()),
        count,
        if behind > 0 {
            format!(", reprise : {} déjà faites", behind)
        } else {
            String::new()
        },
        tf.name,
        tf.settings.a4,
        tf.settings.tolerance,
        curve_name
    ));
    say(&format!("Micro : {} ({} Hz).", mic.device_name(), sr));
    say("H1 à sa place habituelle, gain inchangé. Ferme pianito s'il est ouvert (même micro).");
    say("Première prise de chaque note : attends « Frappe ! » (la pièce est écoutée seule d'abord).");
    let _raw = Raw::on()?;

    while let Some(midi) = tour.next() {
        let name = note_name(midi);
        let strings = stringing.strings(midi);
        let (behind, count) = tour.progress();
        say("");
        say(&format!(
            "── {} ({}/{}) · {} corde{} · cible {:.2} Hz",
            name,
            behind + 1,
            count,
            strings,
            if strings > 1 { "s" } else { "" },
            target(midi)
        ));
        match wait_for(
            "   [Espace] commencer  [s] passer cette note  [q] quitter ",
            "\nsq",
        ) {
            'q' => break,
            's' => {
                tour.skip(midi);
                tour.save(&tour_path)?;
                continue;
            }
            _ => {}
        }
        let keep_in = a
            .keep_takes
            .then(|| recordings_folder(&root, &name, chrono::Local::now()));
        let mut v = Verification::new(&name, midi, target(midi), strings, tolerance, sr, keep_in);
        v.set_chord(chords.aim(midi, tolerance).map(|c| (c.chords, c.shift)));
        match verify(&mut v, &recorder, strings)? {
            None => break,
            Some((report, after)) => {
                let mut obs = Observation::of(&report, Origin::Check);
                obs.tour = Some(tour.started);
                history::append(&history_path, &obs)?;
                verifications.keep(report.clone());
                verifications.save(&verif_path)?;
                tour.keep(&report);
                tour.save(&tour_path)?;
                if matches!(after, After::Quit) {
                    break;
                }
            }
        }
    }
    drop(_raw);

    let (behind, count) = tour.progress();
    println!();
    if tour.is_finished() {
        println!("Tournée terminée ({} notes).", count);
    } else {
        println!(
            "Tournée interrompue : {} notes sur {}. Relance enregistre-piano pour la reprendre.",
            behind, count
        );
    }
    if !tour.skipped.is_empty() {
        let names: Vec<String> = tour.skipped.iter().map(|&m| note_name(m)).collect();
        println!("Passées : {}.", names.join(", "));
    }
    let list = tour.to_touch_up();
    if list.is_empty() {
        println!("Aucune note à retoucher parmi celles vérifiées.");
    } else {
        println!("À retoucher ({}) :", list.len());
        for (_, line) in list {
            println!("  {}", line);
        }
    }
    println!("Rapports gardés dans {}", verif_path.display());
    Ok(())
}

/// Une note, prise par prise, jusqu'au rapport. `None` : quitter sans
/// rapport.
fn verify(
    v: &mut Verification,
    recorder: &pianito::audio::Recorder,
    strings: u8,
) -> anyhow::Result<Option<(Report, After)>> {
    loop {
        let now = Instant::now();
        match v.phase() {
            Phase::Ready => {
                let (take, i, n) = v.current().expect("a take");
                say(&format!(
                    "   Prise {}/{} · {}",
                    i,
                    n,
                    instruction_fr(take, strings)
                ));
                match wait_for(
                    &format!(
                        "   [Espace] enregistrer {:.0} s  [b] prise précédente  [q] quitter ",
                        take.secs(v.midi)
                    ),
                    "\nbq",
                ) {
                    'q' => return Ok(None),
                    'b' => v.back(recorder),
                    _ => v.start(recorder, now),
                }
            }
            Phase::Recording => {
                v.tick(recorder, now);
                if !matches!(v.phase(), Phase::Recording) {
                    print!("\r{:78}\r", "");
                    continue;
                }
                let status = match v.room(recorder) {
                    Some(Room::Listening) => "Écoute la pièce… attends".to_string(),
                    Some(Room::StruckTooSoon) => {
                        "Frappé trop tôt ([r] recommence la prise)".to_string()
                    }
                    _ => format!("Frappe !  {:4.1} s", v.seconds_left(recorder)),
                };
                print!("\r   ● {:<44} [r] recommencer  [q] quitter ", status);
                let _ = std::io::stdout().flush();
                match key(Duration::from_millis(50)) {
                    Some('r') => {
                        say("");
                        v.redo(recorder);
                    }
                    Some('q') => {
                        recorder.stop();
                        say("");
                        return Ok(None);
                    }
                    _ => {}
                }
            }
            Phase::Problem(problems) => {
                for p in problems {
                    say(&format!("   ! {}", problem_fr(p)));
                }
                match wait_for(
                    "   [Espace] refaire  [g] garder quand même  [b] précédente  [q] quitter ",
                    "\ngbq",
                ) {
                    'q' => return Ok(None),
                    'g' => v.keep_anyway(),
                    'b' => v.back(recorder),
                    _ => v.start(recorder, now),
                }
            }
            Phase::Analyzing => {
                print!("\r   Analyse…");
                let _ = std::io::stdout().flush();
                std::thread::sleep(Duration::from_millis(100));
                v.tick(recorder, now);
                if !matches!(v.phase(), Phase::Analyzing) {
                    print!("\r{:20}\r", "");
                }
            }
            Phase::Failed(e) => {
                say(&format!("   ! L'analyse a échoué : {}", e));
                match wait_for(
                    "   [v] refaire la note  [b] refaire la dernière prise  [q] quitter ",
                    "vbq",
                ) {
                    'q' => return Ok(None),
                    'b' => v.back(recorder),
                    _ => v.restart(recorder),
                }
            }
            Phase::Done(report) => {
                let report = (**report).clone();
                print_report(&report);
                match wait_for(
                    "   [Espace] note suivante  [v] refaire la note  [b] refaire la dernière prise  [q] quitter ",
                    "\nvbq",
                ) {
                    'q' => return Ok(Some((report, After::Quit))),
                    'v' => v.restart(recorder),
                    'b' => v.back(recorder),
                    _ => return Ok(Some((report, After::Next))),
                }
            }
        }
    }
}
