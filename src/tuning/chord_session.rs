//! Recording a chord in pianito ([C] while tuning): the room alone, each
//! note alone (all its strings, no mutes), then the chord, take by take as
//! "Verify note" records a note; then the analysis
//! ([`super::chord_advice::analyse_takes`]), on its own thread.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use crate::audio::verify::{onset, peak_dbfs};
use crate::audio::Recorder;

use super::chord::{silence_file_name, Chord, ChordRecord, ChordTake, KeptTake, SILENCE_SECS};
use super::chord_advice::{analyse_takes, ChordTakes, KeptChord};
use super::verification::{check_take, write_wav, TakeProblem, REACH_SECS};

/// One step of a chord's recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChordStep {
    /// The room alone, nothing played.
    Silence,
    /// A take of the chord.
    Take(ChordTake),
}

impl ChordStep {
    /// What to do, in a sentence.
    pub fn instruction(self) -> String {
        match self {
            Self::Silence => "The room alone: play nothing, keep quiet.".to_string(),
            Self::Take(ChordTake::Note(m)) => format!(
                "{} alone: no mutes, hold the key down until the end.",
                super::chord::note_name(m)
            ),
            Self::Take(ChordTake::All) => {
                "The chord: every note at once, evenly, held until the end.".to_string()
            }
        }
    }
}

/// Where the recording stands.
#[derive(Debug)]
pub enum ChordPhase {
    /// Waiting for Space to start the current step.
    Ready,
    /// Recording the current step.
    Recording,
    /// The take has problems: record it again, or keep it anyway.
    Problem(Vec<TakeProblem>),
    /// The takes are being analysed.
    Analyzing,
    /// Done.
    Done(Box<KeptChord>),
    /// The analysis failed.
    Failed(String),
}

/// Extra time past a take's length before an input that delivers nothing
/// counts as dead.
const NO_AUDIO_GRACE: Duration = Duration::from_secs(3);

/// A chord's recording, step by step.
#[derive(Debug)]
pub struct ChordRecording {
    pub chord: Chord,
    /// Each note's target on the model (MIDI, Hz).
    targets: Vec<(u8, f64)>,
    sample_rate: u32,
    plan: Vec<ChordStep>,
    step: usize,
    silence: Vec<f32>,
    takes: Vec<(ChordTake, Vec<f32>, Vec<TakeProblem>)>,
    pending: Vec<f32>,
    phase: ChordPhase,
    started: Option<Instant>,
    keep_in: Option<PathBuf>,
    tuning_file: Option<(String, f32)>,
    job: Option<Receiver<Result<KeptChord, String>>>,
}

impl ChordRecording {
    /// Record `chord`, its notes' targets in `targets`. `keep_in`: the
    /// folder to keep the takes in, if they are kept; `tuning_file`: its
    /// name and A4, for `chord.json`.
    pub fn new(
        chord: Chord,
        targets: Vec<(u8, f64)>,
        sample_rate: u32,
        keep_in: Option<PathBuf>,
        tuning_file: Option<(String, f32)>,
    ) -> Self {
        let mut plan = vec![ChordStep::Silence];
        plan.extend(chord.plan().into_iter().map(ChordStep::Take));
        Self {
            chord,
            targets,
            sample_rate,
            plan,
            step: 0,
            silence: Vec::new(),
            takes: Vec::new(),
            pending: Vec::new(),
            phase: ChordPhase::Ready,
            started: None,
            keep_in,
            tuning_file,
            job: None,
        }
    }

    pub fn phase(&self) -> &ChordPhase {
        &self.phase
    }

    /// The current step, its number and the count (1-based).
    pub fn current(&self) -> Option<(ChordStep, usize, usize)> {
        self.plan
            .get(self.step)
            .map(|&s| (s, self.step + 1, self.plan.len()))
    }

    /// Seconds a step records.
    pub fn secs(&self, step: ChordStep) -> f32 {
        match step {
            ChordStep::Silence => SILENCE_SECS,
            ChordStep::Take(_) => self.chord.take_secs() + REACH_SECS,
        }
    }

    fn samples(&self, secs: f32) -> usize {
        (secs * self.sample_rate as f32) as usize
    }

    /// Seconds left in the current step, once started.
    pub fn seconds_left(&self, recorder: &Recorder) -> f32 {
        match (&self.phase, self.current()) {
            (ChordPhase::Recording, Some((step, _, _))) => {
                let end = self.samples(self.secs(step));
                end.saturating_sub(recorder.len()) as f32 / self.sample_rate as f32
            }
            _ => 0.0,
        }
    }

    /// Start the current step (Space).
    pub fn start(&mut self, recorder: &Recorder, now: Instant) {
        if !matches!(self.phase, ChordPhase::Ready | ChordPhase::Problem(_)) {
            return;
        }
        let Some((step, _, _)) = self.current() else {
            return;
        };
        self.pending.clear();
        recorder.start(self.samples(self.secs(step) + 1.0));
        self.started = Some(now);
        self.phase = ChordPhase::Recording;
    }

    /// Advance with time. Returns `true` when something changed.
    pub fn tick(&mut self, recorder: &Recorder, now: Instant) -> bool {
        match self.phase {
            ChordPhase::Recording => {
                let step = self.current().unwrap().0;
                let secs = self.secs(step);
                if recorder.len() >= self.samples(secs) {
                    let x = recorder.stop();
                    let problems = match step {
                        ChordStep::Silence => Vec::new(),
                        ChordStep::Take(t) => {
                            check_take(&x, self.sample_rate, t.check_midi(&self.chord))
                        }
                    };
                    self.pending = x;
                    if problems.is_empty() {
                        self.accept_pending(Vec::new());
                    } else {
                        self.phase = ChordPhase::Problem(problems);
                    }
                    return true;
                }
                let late = self.started.is_some_and(|s| {
                    now.saturating_duration_since(s)
                        > Duration::from_secs_f32(secs) + NO_AUDIO_GRACE
                }) && recorder.len() < self.samples(secs).max(1);
                if late {
                    recorder.stop();
                    self.phase = ChordPhase::Problem(vec![TakeProblem::NoAudio]);
                    return true;
                }
                false
            }
            ChordPhase::Analyzing => {
                let Some(job) = &self.job else {
                    return false;
                };
                let result = match job.try_recv() {
                    Ok(r) => r,
                    Err(mpsc::TryRecvError::Empty) => return false,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        Err("the analysis stopped".to_string())
                    }
                };
                self.job = None;
                self.phase = match result {
                    Ok(k) => ChordPhase::Done(Box::new(k)),
                    Err(e) => ChordPhase::Failed(e),
                };
                true
            }
            _ => false,
        }
    }

    /// Keep the take just judged despite its problems (`G`).
    pub fn keep_anyway(&mut self) {
        if let ChordPhase::Problem(p) = &self.phase {
            if !self.pending.is_empty() {
                let p = p.clone();
                self.accept_pending(p);
            }
        }
    }

    /// Redo the current step (`R` while recording).
    pub fn redo(&mut self, recorder: &Recorder) {
        recorder.stop();
        self.pending.clear();
        self.phase = ChordPhase::Ready;
    }

    fn accept_pending(&mut self, problems: Vec<TakeProblem>) {
        let x = std::mem::take(&mut self.pending);
        match self.current().unwrap().0 {
            ChordStep::Silence => self.silence = x,
            ChordStep::Take(t) => self.takes.push((t, x, problems)),
        }
        self.step += 1;
        if self.step < self.plan.len() {
            self.phase = ChordPhase::Ready;
        } else {
            self.analyze();
        }
    }

    /// Back to the previous step (`B`); on the report, record the chord
    /// itself again.
    pub fn back(&mut self, recorder: &Recorder) {
        recorder.stop();
        self.pending.clear();
        self.job = None;
        let back = matches!(
            self.phase,
            ChordPhase::Ready
                | ChordPhase::Problem(_)
                | ChordPhase::Done(_)
                | ChordPhase::Failed(_)
        );
        if self.step > 0 && back {
            self.step -= 1;
            if self.step == 0 {
                self.silence.clear();
            }
            self.takes.truncate(self.step.saturating_sub(1));
        }
        self.phase = ChordPhase::Ready;
    }

    /// Start over from the room alone.
    pub fn restart(&mut self, recorder: &Recorder) {
        recorder.stop();
        self.step = 0;
        self.silence.clear();
        self.takes.clear();
        self.pending.clear();
        self.job = None;
        self.phase = ChordPhase::Ready;
    }

    /// The result, once done.
    pub fn result(&self) -> Option<&KeptChord> {
        match &self.phase {
            ChordPhase::Done(k) => Some(k),
            _ => None,
        }
    }

    fn analyze(&mut self) {
        let job = Job {
            chord: self.chord.clone(),
            targets: self.targets.clone(),
            sample_rate: self.sample_rate,
            silence: self.silence.clone(),
            takes: self.takes.clone(),
            keep_in: self.keep_in.clone(),
            tuning_file: self.tuning_file.clone(),
        };
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(job.run());
        });
        self.job = Some(rx);
        self.phase = ChordPhase::Analyzing;
    }

    /// Run the analysis on this thread (tests).
    #[cfg(test)]
    fn wait(&mut self) {
        if let Some(job) = self.job.take() {
            self.phase = match job.recv() {
                Ok(Ok(k)) => ChordPhase::Done(Box::new(k)),
                Ok(Err(e)) => ChordPhase::Failed(e),
                Err(_) => ChordPhase::Failed("stopped".into()),
            };
        }
    }
}

struct Job {
    chord: Chord,
    targets: Vec<(u8, f64)>,
    sample_rate: u32,
    silence: Vec<f32>,
    takes: Vec<(ChordTake, Vec<f32>, Vec<TakeProblem>)>,
    keep_in: Option<PathBuf>,
    tuning_file: Option<(String, f32)>,
}

impl Job {
    fn run(self) -> Result<KeptChord, String> {
        let notes: Vec<(u8, &[f32])> = self
            .takes
            .iter()
            .filter_map(|(t, x, _)| match t {
                ChordTake::Note(m) => Some((*m, x.as_slice())),
                ChordTake::All => None,
            })
            .collect();
        let all = self
            .takes
            .iter()
            .find(|t| t.0 == ChordTake::All)
            .map(|t| t.1.as_slice());
        let targets = self.targets.clone();
        let target = move |m: u8| {
            targets
                .iter()
                .find(|t| t.0 == m)
                .map_or(440.0 * 2f64.powf((m as f64 - 69.0) / 12.0), |t| t.1)
        };
        let (_, mut kept) = analyse_takes(
            &ChordTakes {
                chord: &self.chord,
                sample_rate: self.sample_rate,
                silence: (!self.silence.is_empty()).then_some(self.silence.as_slice()),
                notes,
                all,
            },
            &target,
        )
        .map_err(|e| e.to_string())?;
        if let Some(folder) = &self.keep_in {
            self.keep(folder)
                .map_err(|e| format!("recordings not kept: {}", e))?;
            kept.recordings = Some(folder.clone());
        }
        Ok(kept)
    }

    /// The takes and `chord.json`, as `enregistre-accord` keeps them.
    fn keep(&self, folder: &Path) -> anyhow::Result<()> {
        std::fs::create_dir_all(folder)?;
        let sr = self.sample_rate;
        write_wav(
            &folder.join(silence_file_name(&self.chord)),
            &self.silence,
            sr,
        )?;
        let mut takes = Vec::new();
        for (t, x, problems) in &self.takes {
            let file = t.file_name(&self.chord);
            write_wav(&folder.join(&file), x, sr)?;
            takes.push(KeptTake {
                take: *t,
                file,
                secs: x.len() as f32 / sr as f32,
                strike_secs: onset(x, sr) as f32 / sr as f32,
                peak_dbfs: peak_dbfs(x),
                problems: problems.iter().map(TakeProblem::describe).collect(),
            });
        }
        let record = ChordRecord {
            chord: self.chord.name(),
            midis: self.chord.midis.clone(),
            tuning_file: self.tuning_file.as_ref().map(|t| t.0.clone()),
            a4: self.tuning_file.as_ref().map(|t| t.1),
            recorded_at: chrono::Local::now(),
            sample_rate: sr,
            silence_file: silence_file_name(&self.chord),
            silence_secs: self.silence.len() as f32 / sr as f32,
            takes,
        };
        std::fs::write(
            folder.join("chord.json"),
            serde_json::to_string_pretty(&record)?,
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SR: u32 = 48_000;

    /// A piano-like note: harmonic partials decaying, struck after
    /// `REACH_SECS`.
    fn note(f0: f64, secs: f32) -> Vec<f32> {
        let n = (secs * SR as f32) as usize;
        let start = (REACH_SECS * SR as f32) as usize;
        (0..n)
            .map(|i| {
                if i < start {
                    return 0.0;
                }
                let t = (i - start) as f64 / SR as f64;
                let mut v = 0.0;
                for k in 1..=8 {
                    let fk = k as f64 * f0 * (1.0 + 0.0002 * (k * k) as f64).sqrt();
                    v += (2.0 * std::f64::consts::PI * fk * t).sin() / k as f64;
                }
                (0.3 * v * (-t / 4.0).exp()) as f32
            })
            .collect()
    }

    #[test]
    fn records_the_room_each_note_then_the_chord() {
        let chord = Chord::parse("c3-e3").unwrap();
        let hz = |m: u8| 440.0 * 2f64.powf((m as f64 - 69.0) / 12.0);
        let dir = tempfile::tempdir().unwrap();
        let mut r = ChordRecording::new(
            chord.clone(),
            vec![(48, hz(48)), (52, hz(52))],
            SR,
            Some(dir.path().join("take")),
            Some(("Willis".into(), 440.0)),
        );
        assert_eq!(r.current(), Some((ChordStep::Silence, 1, 4)));
        let secs = r.secs(ChordStep::Take(ChordTake::All));
        let quiet: Vec<f32> = (0..SR as usize * 3)
            .map(|i| 1e-4 * ((i * 7919) % 13) as f32 / 13.0)
            .collect();
        r.silence = quiet.clone();
        r.step = 1;
        r.pending = note(hz(48), secs);
        r.accept_pending(Vec::new());
        assert_eq!(
            r.current(),
            Some((ChordStep::Take(ChordTake::Note(52)), 3, 4))
        );
        r.pending = note(hz(52), secs);
        r.accept_pending(Vec::new());
        let a = note(hz(48), secs);
        let b = note(hz(52), secs);
        r.pending = a.iter().zip(&b).map(|(x, y)| x + y).collect();
        r.accept_pending(Vec::new());
        assert!(matches!(r.phase(), ChordPhase::Analyzing));
        r.wait();
        let k = r.result().unwrap_or_else(|| panic!("{:?}", r.phase()));
        assert_eq!(k.chord, "C3-E3");
        assert!(!k.pairs.is_empty());
        let folder = dir.path().join("take");
        assert!(folder.join("C3-E3_chord.wav").exists());
        assert!(folder.join("C3-E3_silence.wav").exists());
        let record: ChordRecord =
            serde_json::from_str(&std::fs::read_to_string(folder.join("chord.json")).unwrap())
                .unwrap();
        assert_eq!(record.takes.len(), 3);
        assert_eq!(k.recordings.as_deref(), Some(folder.as_path()));
    }

    #[test]
    fn back_goes_one_step_back() {
        let chord = Chord::parse("c3-e3").unwrap();
        let mut r = ChordRecording::new(chord, vec![], SR, None, None);
        r.pending = vec![0.0; 10];
        r.accept_pending(Vec::new());
        r.pending = vec![0.0; 10];
        r.accept_pending(Vec::new());
        assert_eq!(r.takes.len(), 1);
        let rec = Recorder::new();
        r.back(&rec);
        assert_eq!(r.current().unwrap().1, 2);
        assert!(r.takes.is_empty());
        r.back(&rec);
        assert_eq!(r.current().unwrap().1, 1);
        assert!(r.silence.is_empty());
    }
}
