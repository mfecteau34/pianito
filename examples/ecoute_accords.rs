//! ecoute-accords : fait entendre des accords du piano tels qu'ils
//! sonneraient avec les cibles actuelles, avec la courbe « entropie », ou
//! tels qu'ils sont maintenant, pour décider à l'oreille avant de toucher
//! au piano.
//!
//! Chaque note est sa propre prise (corde 1), déplacée de quelques cents :
//! le timbre et la tenue sont ceux du piano, et deux versions ne diffèrent
//! que par la place des notes.
//!
//! Usage : ecoute-accords [ACCORD ...] [--tableau FICHIER] [--duree S] [--temoin C] [--wav DIR]
//!   ACCORD      par exemple c2-e2-g2 ou a0-a1 (défaut : une liste du grave à l'aigu)
//!   --tableau   tableau.csv d'entropie (défaut : le plus récent)
//!   --duree     durée de chaque accord en secondes (défaut 6)
//!   --temoin    de combien la version témoin désaccorde sa note (cents, défaut 8)
//!   --wav DIR   sans jouer : écrire chaque accord en fichiers
//!               (<accord>_maintenant.wav, _actuelles.wav, _entropie.wav, _temoin.wav)
//!
//! Touches :
//!   haut/bas (ou k/j)  choisir l'accord
//!   a  cibles actuelles     e  entropie     m  maintenant
//!   r  arpège (notes l'une après l'autre) ou plaqué
//!   t  témoin : comme maintenant, mais une note (celle du milieu, ou celle
//!      du haut d'un intervalle) désaccordée exprès
//!   x  écoute à l'aveugle, entropie contre cibles actuelles : 1 et 2 jouent
//!      les deux versions dans un ordre tiré au hasard, v pour dire laquelle
//!      est la meilleure
//!   c  écoute à l'aveugle, témoin contre maintenant (même déroulement) :
//!      vérifie que l'écoute permet d'entendre une vraie différence
//!   Espace  arrêter     q  quitter

use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use crossterm::{cursor, terminal, QueueableCommand};

use pianito::audio::AudioOutput;
use pianito::tuning::chord::{note_name, Chord};
use pianito::tuning::listen::{
    chord_shifts, common_gain, control_note, from_strike, mix, shift, ListenNote, Version,
    DEFAULT_CHORDS,
};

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

/// Une touche (minuscule ; Espace et Entrée donnent ' ', haut '<', bas '>'),
/// ou None. Ctrl-C et Échap donnent 'q'.
fn key(wait: Duration) -> Option<char> {
    if !event::poll(wait).ok()? {
        return None;
    }
    match event::read().ok()? {
        Event::Key(k) if k.kind != KeyEventKind::Release => match k.code {
            KeyCode::Char('c') if k.modifiers.contains(KeyModifiers::CONTROL) => Some('q'),
            KeyCode::Enter | KeyCode::Char(' ') => Some(' '),
            KeyCode::Esc => Some('q'),
            KeyCode::Up => Some('<'),
            KeyCode::Down => Some('>'),
            KeyCode::Char('k') => Some('<'),
            KeyCode::Char('j') => Some('>'),
            KeyCode::Char(c) => Some(c.to_ascii_lowercase()),
            _ => None,
        },
        _ => None,
    }
}

/// Le tableau d'entropie : par note, où elle est, où la met l'entropie,
/// sa prise.
struct Table {
    path: PathBuf,
    notes: HashMap<u8, (ListenNote, PathBuf)>,
}

fn read_table(path: &Path) -> anyhow::Result<Table> {
    let text = std::fs::read_to_string(path)?;
    let mut lines = text.lines();
    let head: Vec<&str> = lines
        .next()
        .ok_or_else(|| anyhow::anyhow!("tableau vide"))?
        .split(',')
        .collect();
    let col = |name: &str| {
        head.iter().position(|h| *h == name).ok_or_else(|| {
            anyhow::anyhow!(
                "{} : colonne « {name} » absente (refaire le calcul avec entropie)",
                path.display()
            )
        })
    };
    let (midi, now, change, take, file) = (
        col("midi")?,
        col("lecture_c")?,
        col("changement_c")?,
        col("lecture_fichier_c")?,
        col("fichier")?,
    );
    let mut notes = HashMap::new();
    for line in lines.filter(|l| !l.trim().is_empty()) {
        let f: Vec<&str> = line.split(',').collect();
        let num = |i: usize| f.get(i).and_then(|v| v.trim().parse::<f64>().ok());
        let m = num(midi).ok_or_else(|| anyhow::anyhow!("ligne illisible : {line}"))? as u8;
        let note = ListenNote {
            midi: m,
            now: num(now).unwrap_or(0.0),
            entropy: num(change).unwrap_or(0.0),
            take: num(take).unwrap_or(0.0),
        };
        // Le chemin est la dernière colonne (il pourrait contenir une virgule).
        let p = f[file..].join(",");
        notes.insert(m, (note, PathBuf::from(p)));
    }
    Ok(Table {
        path: path.to_path_buf(),
        notes,
    })
}

/// Le tableau.csv le plus récent sous ~/.local/share/pianito/entropy/.
fn latest_table() -> Option<PathBuf> {
    let root = directories::ProjectDirs::from("", "", "pianito")?
        .data_dir()
        .join("entropy");
    let mut found: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for file in std::fs::read_dir(root).ok()?.flatten() {
        for run in std::fs::read_dir(file.path())
            .into_iter()
            .flatten()
            .flatten()
        {
            let t = run.path().join("tableau.csv");
            if let Ok(meta) = std::fs::metadata(&t) {
                found.push((meta.modified().ok()?, t));
            }
        }
    }
    found.into_iter().max().map(|(_, p)| p)
}

struct Args {
    chords: Vec<String>,
    table: Option<PathBuf>,
    secs: f64,
    control: f64,
    wav: Option<PathBuf>,
}

fn args() -> Result<Args, String> {
    let usage = "Usage : ecoute-accords [ACCORD ...] [--tableau FICHIER] [--duree S] [--temoin C] [--wav DIR]";
    let mut a = Args {
        chords: Vec::new(),
        table: None,
        secs: 6.0,
        control: 8.0,
        wav: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(x) = it.next() {
        match x.as_str() {
            "--wav" => a.wav = Some(PathBuf::from(it.next().ok_or(usage)?)),
            "--tableau" => a.table = Some(PathBuf::from(it.next().ok_or(usage)?)),
            "--temoin" => {
                a.control = it
                    .next()
                    .and_then(|v| v.replace(',', ".").parse().ok())
                    .filter(|v: &f64| v.abs() > 0.0 && v.abs() <= 50.0)
                    .ok_or(usage)?
            }
            "--duree" => {
                a.secs = it
                    .next()
                    .and_then(|v| v.replace(',', ".").parse().ok())
                    .filter(|v: &f64| *v > 0.5 && *v < 60.0)
                    .ok_or(usage)?
            }
            s if s.starts_with('-') => return Err(usage.into()),
            s => a.chords.push(s.to_string()),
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

/// Écoute à l'aveugle en cours : quelle version est 1, laquelle 2.
struct Blind {
    order: [Version; 2],
    voting: bool,
}

struct App {
    chords: Vec<Chord>,
    table: Table,
    out: Option<AudioOutput>,
    sr: u32,
    len: usize,
    selected: usize,
    arpeggio: bool,
    blind: Option<Blind>,
    message: String,
    takes: HashMap<u8, (Vec<f32>, u32)>,
    /// Cents dont le témoin désaccorde sa note.
    control: f64,
    /// (accord, arpège) -> les versions de VERSIONS, au même gain.
    renders: HashMap<(usize, bool), Vec<Vec<f32>>>,
    log: PathBuf,
}

const VERSIONS: [Version; 4] = [
    Version::Now,
    Version::Current,
    Version::Entropy,
    Version::Control,
];

impl App {
    fn take(&mut self, midi: u8) -> anyhow::Result<&(Vec<f32>, u32)> {
        if !self.takes.contains_key(&midi) {
            let (_, path) = self
                .table
                .notes
                .get(&midi)
                .ok_or_else(|| anyhow::anyhow!("{} absente du tableau", note_name(midi)))?;
            let (x, sr) = read_mono(path)?;
            let x = from_strike(&x, sr).to_vec();
            self.takes.insert(midi, (x, sr));
        }
        Ok(&self.takes[&midi])
    }

    fn render(&mut self) -> anyhow::Result<&[Vec<f32>]> {
        let k = (self.selected, self.arpeggio);
        if !self.renders.contains_key(&k) {
            let sr = self.sr;
            let spread = if self.arpeggio {
                (0.35 * sr as f64) as usize
            } else {
                0
            };
            let midis = self.chords[self.selected].midis.clone();
            let len = self.len + spread * (midis.len() - 1);
            let listen: Vec<ListenNote> = midis
                .iter()
                .map(|m| self.table.notes[m].0.clone())
                .collect();
            let mut all: Vec<Vec<f32>> = Vec::new();
            for v in VERSIONS {
                let cents = chord_shifts(&listen, v, self.control);
                let mut notes = Vec::new();
                for (&m, c) in midis.iter().zip(cents) {
                    let (x, from) = self.take(m)?;
                    notes.push(shift(x, *from, c, sr, len));
                }
                all.push(mix(&notes, spread, len, sr as usize / 3));
            }
            let g = common_gain(&all, 0.6);
            for r in all.iter_mut() {
                r.iter_mut().for_each(|v| *v *= g);
            }
            self.renders.insert(k, all);
        }
        Ok(&self.renders[&k])
    }

    fn play(&mut self, v: Version) -> anyhow::Result<()> {
        let i = VERSIONS.iter().position(|x| *x == v).expect("version");
        let samples = self.render()?[i].clone();
        if let Some(out) = &self.out {
            out.clear();
            out.queue(&samples);
        }
        Ok(())
    }

    fn stop(&self) {
        if let Some(out) = &self.out {
            out.clear();
        }
    }

    fn draw(&self) {
        let mut o = std::io::stdout();
        let _ = o.queue(terminal::Clear(terminal::ClearType::All));
        let _ = o.queue(cursor::MoveTo(0, 0));
        let mut s = String::new();
        s += &format!("Écoute des accords — {}\n", self.table.path.display());
        s += "a cibles actuelles   e entropie   m maintenant   t témoin   r arpège\n";
        s += "x aveugle entropie/actuelles   c aveugle témoin/maintenant   Espace arrêter   q quitter\n\n";
        for (i, c) in self.chords.iter().enumerate() {
            let mark = if i == self.selected { ">" } else { " " };
            let biggest = c
                .midis
                .iter()
                .map(|m| {
                    self.table
                        .notes
                        .get(m)
                        .map_or(0.0, |(n, _)| n.entropy.abs())
                })
                .fold(0.0, f64::max);
            s += &format!(
                "{mark} {:16} écart entropie jusqu'à {:4.1} c\n",
                c.name(),
                biggest
            );
        }
        let c = &self.chords[self.selected];
        s += &format!(
            "\n{}  ({})\n",
            c.name(),
            if self.arpeggio { "arpège" } else { "plaqué" }
        );
        s += "note   maintenant   entropie   (cents par rapport à la cible actuelle)\n";
        for m in &c.midis {
            if let Some((n, _)) = self.table.notes.get(m) {
                s += &format!("{:5}  {:+8.1}   {:+8.1}\n", note_name(*m), n.now, n.entropy);
            }
        }
        let odd = c.midis[control_note(c.midis.len())];
        s += &format!(
            "témoin : {} désaccordée de {:+.0} c\n",
            note_name(odd),
            self.control
        );
        if let Some(b) = &self.blind {
            s += if b.voting {
                "\nAveugle : laquelle est la meilleure ? 1, 2, ou 0 si pareil\n"
            } else {
                "\nAveugle : 1 et 2 pour écouter, v pour voter\n"
            };
        }
        s += &format!("\n{}\n", self.message);
        for line in s.split('\n') {
            let _ = write!(o, "{line}\r\n");
        }
        let _ = o.flush();
    }

    fn vote(&mut self, k: char) {
        let Some(b) = self.blind.take() else { return };
        let choice = match k {
            '1' => b.order[0].label(),
            '2' => b.order[1].label(),
            _ => "pareil",
        };
        let entry = serde_json::json!({
            "date": chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
            "accord": self.chords[self.selected].name(),
            "arpege": self.arpeggio,
            "temoin_c": if b.order.contains(&Version::Control) { Some(self.control) } else { None },
            "version_1": b.order[0].label(),
            "version_2": b.order[1].label(),
            "choix": choice,
        });
        let saved = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log)
            .and_then(|mut f| writeln!(f, "{entry}"));
        let verdict = if b.order.contains(&Version::Control) {
            if choice == Version::Now.label() {
                " Le témoin a été reconnu."
            } else {
                " Le témoin n'a pas été reconnu."
            }
        } else {
            ""
        };
        self.message = format!(
            "1 était « {} », 2 était « {} ». Choix : {}.{}{}",
            b.order[0].label(),
            b.order[1].label(),
            choice,
            verdict,
            if saved.is_err() { " (non noté)" } else { "" }
        );
    }
}

fn run(a: Args) -> anyhow::Result<()> {
    let path = match a.table {
        Some(p) => p,
        None => latest_table()
            .ok_or_else(|| anyhow::anyhow!("aucun tableau d'entropie : lancer entropie d'abord"))?,
    };
    let table = read_table(&path)?;
    let names: Vec<String> = if a.chords.is_empty() {
        DEFAULT_CHORDS.iter().map(|s| s.to_string()).collect()
    } else {
        a.chords
    };
    let chords = names
        .iter()
        .map(|n| Chord::parse(n).map_err(|e| anyhow::anyhow!("{n} : {e}")))
        .collect::<anyhow::Result<Vec<_>>>()?;
    let out = match a.wav {
        Some(_) => None,
        None => Some(AudioOutput::new().map_err(|e| anyhow::anyhow!("sortie audio : {e}"))?),
    };
    let sr = out.as_ref().map_or(48_000, |o| o.sample_rate());
    let len = (a.secs * sr as f64) as usize;
    let log = path.with_file_name("ecoute.jsonl");
    let mut app = App {
        chords,
        table,
        out,
        sr,
        len,
        selected: 0,
        arpeggio: false,
        blind: None,
        message: String::new(),
        takes: HashMap::new(),
        renders: HashMap::new(),
        log,
        control: a.control,
    };
    if let Some(dir) = a.wav {
        return write_all(&mut app, &dir);
    }
    let _raw = Raw::on()?;
    app.draw();
    loop {
        let Some(k) = key(Duration::from_millis(250)) else {
            if let Some(e) = app.out.as_ref().and_then(|o| o.take_error()) {
                app.message = format!("Sortie audio : {e}");
                app.draw();
            }
            continue;
        };
        let voting = app.blind.as_ref().is_some_and(|b| b.voting);
        let result: anyhow::Result<()> = match k {
            'q' => break,
            '1' | '2' | '0' if voting => {
                app.vote(k);
                Ok(())
            }
            _ if voting => Ok(()),
            '<' | '>' => {
                let n = app.chords.len();
                app.selected = if k == '<' {
                    (app.selected + n - 1) % n
                } else {
                    (app.selected + 1) % n
                };
                app.stop();
                app.blind = None;
                app.message.clear();
                Ok(())
            }
            ' ' => {
                app.stop();
                Ok(())
            }
            'r' => {
                app.arpeggio = !app.arpeggio;
                Ok(())
            }
            'a' | 'e' | 'm' | 't' if app.blind.is_none() => {
                let v = match k {
                    'a' => Version::Current,
                    'e' => Version::Entropy,
                    't' => Version::Control,
                    _ => Version::Now,
                };
                app.message = format!("Joue : {}", v.label());
                app.draw();
                app.play(v)
            }
            'x' | 'c' => {
                let pair = if k == 'x' {
                    [Version::Current, Version::Entropy]
                } else {
                    [Version::Now, Version::Control]
                };
                let flip = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.subsec_nanos())
                    % 2
                    == 1;
                let order = if flip { [pair[1], pair[0]] } else { pair };
                app.blind = Some(Blind {
                    order,
                    voting: false,
                });
                app.message = if k == 'x' {
                    "Aveugle, entropie contre cibles actuelles : ordre tiré au hasard.".into()
                } else {
                    "Aveugle, témoin contre maintenant : ordre tiré au hasard.".into()
                };
                Ok(())
            }
            '1' | '2' if app.blind.is_some() => {
                let b = app.blind.as_ref().expect("blind");
                let v = b.order[if k == '1' { 0 } else { 1 }];
                app.message = format!("Joue : version {k}");
                app.draw();
                app.play(v)
            }
            'v' if app.blind.is_some() => {
                app.blind.as_mut().expect("blind").voting = true;
                Ok(())
            }
            _ => Ok(()),
        };
        if let Err(e) = result {
            app.message = format!("Erreur : {e}");
        }
        app.draw();
    }
    app.stop();
    Ok(())
}

/// Chaque accord, plaqué, en trois fichiers.
fn write_all(app: &mut App, dir: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(dir)?;
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: app.sr,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    for i in 0..app.chords.len() {
        app.selected = i;
        let name = app.chords[i].name();
        let all = app.render()?.to_vec();
        for (v, samples) in VERSIONS.iter().zip(all.iter()) {
            let tag = match v {
                Version::Now => "maintenant",
                Version::Current => "actuelles",
                Version::Entropy => "entropie",
                Version::Control => "temoin",
            };
            let mut w = hound::WavWriter::create(dir.join(format!("{name}_{tag}.wav")), spec)?;
            for s in samples {
                w.write_sample(*s)?;
            }
            w.finalize()?;
        }
        println!("{name}");
    }
    Ok(())
}
