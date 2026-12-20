//! Main application state machine.

use std::time::{Duration, Instant};

use clap::ValueEnum;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::{layout::Rect, widgets::Paragraph, Frame};

use crate::audio::{LevelMeter, PartialAnalyzer, PitchDetector, Recorder, SilenceWatchdog};
use crate::config::EffectiveConfig;
use crate::tuning::flow::TuningFlow;
use crate::tuning::order::TuningOrder;
use crate::tuning::pitch_advice::PitchAdvice;
use crate::tuning::profile::PianoProfile;
use crate::tuning::session::{Session, TuningMode};
use crate::tuning::stretch::{StretchCurve, StretchMode};
use crate::tuning::temperament::Temperament;
use crate::tuning::tuning_file::{
    ProfileRef, SettingOverrides, TuningFile, TuningFileStore, TuningSettings, UnisonMethod,
};
use crate::tuning::verification::{Phase, Report, Verification};
use crate::tuning::Stringing;

use super::components::{settings, HelpOverlay, SettingsOverlay, SettingsView};
use super::screens::{
    a4_advice::{TargetChoice, TargetOption},
    files::{FileEntry, FilesAction},
    chord::{ChordForm, ChordFormAction},
    fix_note::{FixNoteAction, FixNoteForm},
    mode_select::SelectedMode,
    raise_plan::{RaiseChoice, RaisePlanScreen},
    A4AdviceAction, A4AdviceScreen, CalibrationScreen, CompleteScreen, FilesScreen,
    ModeSelectScreen, ProfilingScreen, TuningScreen,
};
use super::status::{Severity, StatusId, StatusQueue};
use super::theme::Theme;

/// Rows `msg` takes once word-wrapped to `width` columns.
fn wrapped_rows(msg: &str, width: usize) -> usize {
    if width == 0 {
        return 1;
    }
    let mut rows = 1;
    let mut col = 0;
    for word in msg.split_whitespace() {
        let w = word.chars().count();
        let need = if col == 0 { w } else { col + 1 + w };
        if need <= width {
            col = need;
        } else {
            rows += 1 + (w.saturating_sub(1)) / width;
            col = if w > width { w % width } else { w };
        }
    }
    rows
}

/// How long a reading stays on the verification's "heard" line.
const HEARD_FOR: Duration = Duration::from_millis(1500);

/// Application screen state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppState {
    /// Start screen: the list of tuning files.
    Files,
    /// Mode selection screen.
    ModeSelect,
    /// Calibration (for quick tune).
    Calibration,
    /// Profiling all 88 keys.
    Profiling,
    /// After profiling: the recommended A4, to confirm or edit.
    A4Advice,
    /// Before a session, notes far below their targets: pitch raise?
    RaisePlan,
    /// Main tuning screen.
    Tuning,
    /// Session complete.
    Complete,
    /// Check Piano: Verify note on every key, one after the other.
    Checkup,
}

/// Main application.
pub struct App {
    /// Current state.
    state: AppState,
    /// Tuning-session state machine (target note, progress, lock latch);
    /// `Some` only while a session is active (Tuning, and retained through
    /// Complete until `reset`).
    flow: Option<TuningFlow>,
    /// Should quit flag.
    should_quit: bool,
    /// Mode select screen.
    mode_select: ModeSelectScreen,
    /// Calibration screen.
    calibration: CalibrationScreen,
    /// Profiling screen (for profile mode).
    profiling: Option<ProfilingScreen>,
    /// The A4 recommendation shown after profiling.
    a4_advice: Option<A4AdviceScreen>,
    /// The pitch-raise choice, and the mode it is for.
    raise_plan: Option<(RaisePlanScreen, SelectedMode)>,
    /// Cap (cents) for the next session `start_tuning` opens: a pitch
    /// raise. Taken by it.
    next_raise_cap: Option<f32>,
    /// Pitch raise: notes confirmed short of their final target (MIDI,
    /// cents left), for the end screen.
    raise_left: Vec<(u8, f32)>,
    /// Profiles folder in place of the user's (tests).
    #[cfg(test)]
    profiles_root: Option<std::path::PathBuf>,
    /// Piano profile (from profiling mode).
    profile: Option<PianoProfile>,
    /// Tuning screen (created when tuning starts).
    tuning: Option<TuningScreen>,
    /// "Fix a note" form (F during a tuning session), while open.
    fix_form: Option<FixNoteForm>,
    /// Complete screen (created when session ends).
    complete: Option<CompleteScreen>,
    /// Temperament calculator. Drives calibration/profiling target math
    /// before a session (and its own `TuningFlow`) exists; a copy is
    /// handed to the flow when the session starts.
    temperament: Temperament,
    /// Configured A4 reference (from CLI/config file) for new sessions.
    configured_a4: f32,
    /// In-tune tolerance in cents (from CLI/config file).
    tolerance: f32,
    /// Readings further than this from the target, in cents, are not the
    /// note being tuned (`--max-deviation`): the previous key, still
    /// ringing after a confirm or skip, sits ~100 c away and would pin the
    /// needle in the red until it decays.
    max_deviation: f32,
    /// Pitch raise: the most a note goes up in one session (cents).
    raise_cap: f32,
    /// Pitch raise: days suggested between two sessions.
    raise_wait_days: u32,
    /// Worst Notes First skips the notes within this many cents of their
    /// target (0: every note).
    touch_up: f32,
    stringing: Stringing,
    /// How the other strings of a unison are tuned (`--unison`).
    unison: UnisonMethod,
    /// Verify each note after tuning it (`--verify`).
    verify: bool,
    /// Keep the verification takes as WAV files (`--keep-recordings`).
    keep_recordings: bool,
    /// Records the input in full for "Verify note" (`main` hands over the
    /// microphone's; tests push samples into it).
    recorder: Recorder,
    /// The note being verified, if any.
    verification: Option<Verification>,
    /// The needle's value when the verification started: saved if it is
    /// skipped.
    verify_needle: f32,
    /// While a verification waits for [Space]: the last confident reading
    /// (cents from the note's target, confidence, when), for its "heard"
    /// line.
    verify_heard: Option<(f32, f32, Instant)>,
    /// The note's last string is confirmed: the "tuned" screen offers to
    /// verify it before going on (the needle's value in `verify_needle`).
    tuned: bool,
    /// The verification on screen has its report kept in `verifications`.
    report_kept: bool,
    /// The latest verification of each note of the open tuning file, kept
    /// from one session to the next (see [`Self::verifications_path`]).
    verifications: crate::tuning::verification::Verifications,
    /// The tuning file `verifications` was read for (its ID).
    verifications_of: Option<String>,
    /// "Record a chord" (C): its form, open.
    chord_form: Option<ChordForm>,
    /// The chord being recorded, if any.
    chord_recording: Option<crate::tuning::chord_session::ChordRecording>,
    /// The chord on screen is kept in `chords`.
    chord_kept: bool,
    /// The chords recorded on the open tuning file (see
    /// [`Self::chords_path`]).
    chords: crate::tuning::chord_advice::ChordStore,
    /// The tuning file `chords` was read for (its ID).
    chords_of: Option<String>,
    /// Check Piano, under way (see [`Self::tour_path`]).
    tour: Option<crate::tuning::tour::Tour>,
    /// Check Piano's panel as it stands.
    tour_panel: Option<super::screens::tuning::VerifyPanel>,
    /// Where kept recordings go (tests set one; else the data folder's
    /// `recordings`).
    recordings_root: Option<std::path::PathBuf>,
    /// Since when confident readings have been landing beyond
    /// `max_deviation` without one inside it (`None` while readings count).
    out_of_range_since: Option<Instant>,
    /// Mode preselected in the menu (from CLI/config file); re-applied
    /// when the menu comes back after a completed session.
    default_mode: SelectedMode,
    /// Whether to beep when a note locks into the in-tune zone.
    beep_enabled: bool,
    /// A beep is due; the main loop drains this via `take_beep` (the App
    /// has no audio output of its own).
    beep_pending: bool,
    /// Configured stretch mode (from CLI/config file); resolved to `stretch`
    /// via [`StretchMode::resolve`] whenever the mode or the loaded profile
    /// changes.
    stretch_mode: StretchMode,
    /// Stretch curve applied to targets, resolved from `stretch_mode` (None
    /// = pure equal temperament). Same role as `temperament`: pre-session
    /// copy, handed to the flow when the session starts.
    stretch: Option<StretchCurve>,
    /// `--target-curve`: when set, `recompute_stretch` uses it in place of
    /// whatever `stretch_mode` resolves to, profile or not.
    custom_curve: Option<StretchCurve>,
    /// Why the stretch mode can't give its curve (it needs a profile and
    /// none is loaded, or the loaded one can't be fitted). While set, no
    /// tuning starts: `stretch` then only holds Railsback for the
    /// profiling needle, and tuning to it would silently swap modes.
    stretch_error: Option<String>,
    /// `--profile`: the saved profile loaded at start. `profile` starts as
    /// this, and a new session from the menu goes back to it.
    cli_profile: Option<PianoProfile>,
    /// Multi-message status line (issue #34): audio warnings, save
    /// failures, resume notes, and the silence-watchdog hint each keep
    /// their own slot instead of one overwriting another.
    status: StatusQueue,
    /// Tracks time since the last mic read that carried real signal, to
    /// surface a "check your microphone" hint on a dead (but error-free)
    /// input stream — e.g. a macOS TCC permission denial, which delivers
    /// silent zero samples rather than a `cpal` error (issue #34). Anchored
    /// to `Instant::now()` at construction, so the idle clock starts
    /// counting from app startup.
    watchdog: SilenceWatchdog,
    /// '?' help overlay. Checked before any screen-specific key handling so
    /// its input never leaks through to the screen underneath.
    help: HelpOverlay,
    /// 'o' settings overlay. Like `help`, sees every key before the screen.
    settings: SettingsOverlay,
    /// `--target-curve` / `--profile` file paths, shown in the settings
    /// overlay (the loaded contents live in `custom_curve` / `cli_profile`).
    target_curve_path: Option<std::path::PathBuf>,
    profile_path: Option<std::path::PathBuf>,
    /// `--resume` was given.
    resume: bool,
    /// Name of the audio input device, set by `main` once it is open.
    input_device: Option<String>,
    /// The audio input's level, for the settings overlay's meter.
    input_meter: LevelMeter,
    /// Recent input peaks (dBFS) and the last re-strike heard, to grey the
    /// needle again when a still-sounding note is struck anew.
    restrike: Restrike,
    /// Sample rate of the active audio input. Defaults to a placeholder
    /// until `main` calls `set_sample_rate` once the real device is open;
    /// only used to size the partial analyzer's register window (issue #22).
    sample_rate: u32,
    /// FFT partial analyzer used to capture each profiled note's overtone
    /// structure at confirm time (issue #22). Rebuilt by `set_sample_rate`
    /// so its bin-width math matches the real device rate.
    partial_analyzer: PartialAnalyzer,
    /// Set once the user has been warned that the note's last reading is
    /// outside tolerance (issue #81). The next confirm press saves it; the
    /// flag is cleared whenever the note or step changes, so a fresh reading
    /// is judged on its own.
    out_of_tolerance_confirmed: bool,
    /// Where tuning files are kept; `None` runs without them (straight to
    /// the menu, as before tuning files existed).
    store: Option<TuningFileStore>,
    /// The start screen.
    files: FilesScreen,
    /// Settings given on the command line: replace each opened file's own,
    /// and are saved into it.
    overrides: SettingOverrides,
    /// Settings a new tuning file starts from (config file and defaults).
    base_settings: Option<TuningSettings>,
    /// The open tuning file.
    current_file: Option<TuningFile>,
    /// The open file's unfinished session, offered as "Resume tuning".
    resumable: Option<Session>,
    /// The open file's profile left by a Profile Piano stopped midway,
    /// offered as "Resume profiling".
    resumable_profile: Option<PianoProfile>,
    /// The settings form was opened from the menu: go back to it after.
    settings_from_menu: bool,
    /// Sessions to look in instead of the user's saved ones (tests only).
    #[cfg(test)]
    test_sessions: Vec<Session>,
}

impl App {
    /// Placeholder sample rate before `set_sample_rate` is called with the
    /// real device rate. Never reaches a real analysis: `main` sets the
    /// actual rate before the capture loop starts.
    const DEFAULT_SAMPLE_RATE: u32 = 44_100;

    /// Create a new application.
    pub fn new() -> Self {
        Self {
            state: AppState::ModeSelect,
            flow: None,
            should_quit: false,
            mode_select: ModeSelectScreen::new(),
            calibration: CalibrationScreen::new(),
            profiling: None,
            a4_advice: None,
            raise_plan: None,
            next_raise_cap: None,
            raise_left: Vec::new(),
            #[cfg(test)]
            profiles_root: None,
            profile: None,
            tuning: None,
            fix_form: None,
            complete: None,
            temperament: Temperament::new(),
            configured_a4: 440.0,
            tolerance: crate::config::DEFAULT_TOLERANCE_CENTS,
            max_deviation: crate::config::DEFAULT_MAX_DEVIATION_CENTS,
            raise_cap: crate::tuning::tuning_file::DEFAULT_RAISE_CAP_CENTS,
            raise_wait_days: crate::tuning::tuning_file::DEFAULT_RAISE_WAIT_DAYS,
            touch_up: crate::tuning::tuning_file::DEFAULT_TOUCH_UP_CENTS,
            stringing: Default::default(),
            unison: UnisonMethod::default(),
            verify: false,
            keep_recordings: false,
            recorder: Recorder::new(),
            verification: None,
            verify_needle: 0.0,
            verify_heard: None,
            tuned: false,
            report_kept: false,
            verifications: Default::default(),
            verifications_of: None,
            chord_form: None,
            chord_recording: None,
            chord_kept: false,
            chords: Default::default(),
            chords_of: None,
            tour: None,
            tour_panel: None,
            recordings_root: None,
            out_of_range_since: None,
            default_mode: SelectedMode::default(),
            beep_enabled: false,
            beep_pending: false,
            stretch_mode: StretchMode::default(),
            stretch: Some(StretchCurve::railsback_default()),
            custom_curve: None,
            stretch_error: None,
            cli_profile: None,
            status: StatusQueue::new(),
            watchdog: SilenceWatchdog::new(SilenceWatchdog::DEFAULT_TIMEOUT, Instant::now()),
            help: HelpOverlay::new(),
            settings: SettingsOverlay::new(),
            target_curve_path: None,
            profile_path: None,
            resume: false,
            input_device: None,
            input_meter: LevelMeter::new(),
            restrike: Restrike::default(),
            sample_rate: Self::DEFAULT_SAMPLE_RATE,
            partial_analyzer: PartialAnalyzer::new(Self::DEFAULT_SAMPLE_RATE),
            out_of_tolerance_confirmed: false,
            store: None,
            files: FilesScreen::new(),
            overrides: SettingOverrides::default(),
            base_settings: None,
            current_file: None,
            resumable: None,
            resumable_profile: None,
            settings_from_menu: false,
            #[cfg(test)]
            test_sessions: Vec::new(),
        }
    }

    /// Create a new application honoring the effective CLI/config settings:
    /// A4 reference, in-tune tolerance, lock beep, stretch mode, and the
    /// default mode preselected in the menu.
    pub fn with_config(config: &EffectiveConfig) -> Self {
        let mut app = Self::new();
        app.apply_config(config);
        app
    }

    /// Start on the tuning-file list (the normal interactive start). A new
    /// file starts from `base`; `overrides` (the command line) replace the
    /// settings of whichever file is opened, and are saved into it.
    pub fn with_tuning_files(
        store: TuningFileStore,
        base: TuningSettings,
        overrides: SettingOverrides,
    ) -> Self {
        let mut app = Self::new();
        app.store = Some(store);
        app.base_settings = Some(base);
        app.overrides = overrides;
        app.state = AppState::Files;
        app.refresh_files(None);
        app
    }

    /// Apply `config` to this app: every setting, the target curve and the
    /// profile. Leaves the app on the menu.
    fn apply_config(&mut self, config: &EffectiveConfig) {
        let app = self;
        app.state = AppState::ModeSelect;
        app.flow = None;
        app.profiling = None;
        app.tuning = None;
        app.complete = None;
        app.temperament = Temperament::with_a4(config.a4);
        app.calibration = CalibrationScreen::new();
        app.mode_select = ModeSelectScreen::new();
        app.status.clear(StatusId::ProfileStretch);
        app.status.clear(StatusId::TargetCurve);
        app.status.clear(StatusId::StretchUnavailable);
        app.status.clear(StatusId::ResumeWarning);
        app.configured_a4 = config.a4;
        app.tolerance = config.tolerance;
        app.max_deviation = config.max_deviation;
        app.raise_cap = config.raise_cap;
        app.raise_wait_days = config.raise_wait_days;
        app.touch_up = config.touch_up;
        app.stringing = config.stringing;
        app.unison = config.unison;
        app.beep_enabled = config.beep;
        app.verify = config.verify;
        app.keep_recordings = config.keep_recordings;
        app.default_mode = if config.quick_mode {
            SelectedMode::QuickTune
        } else {
            SelectedMode::ConcertPitch
        };
        app.mode_select.set_a4(app.configured_a4);
        app.custom_curve = config.target_curve.clone();
        app.target_curve_path = config.target_curve_path.clone();
        app.profile_path = config.profile_path.clone();
        app.resume = config.resume;
        app.cli_profile = config.profile.clone();
        app.profile = config.profile.clone();
        app.sync_menu_profile();
        app.mode_select.select(app.menu_default());
        app.set_stretch_mode(config.stretch);
        if app.custom_curve.is_none() {
            app.announce_profile_stretch(config);
        }
        if let (Some(_), Some(path)) = (&app.custom_curve, &config.target_curve_path) {
            let name = path
                .file_name()
                .unwrap_or(path.as_os_str())
                .to_string_lossy();
            app.status.upsert(
                StatusId::TargetCurve,
                format!("Targets from {} (stretch mode ignored)", name),
                Severity::Info,
                Some(Duration::from_secs(6)),
                Instant::now(),
            );
        }
    }

    /// Create app with an existing session (for resume). Tolerance and beep
    /// come from the config; the A4 reference comes from the session (the
    /// piano is mid-tune at that reference, so the config value must not
    /// silently retarget the remaining notes). `configured_a4` keeps the
    /// CLI/config value: it only feeds sessions started later from the menu.
    pub fn with_session(session: Session, config: &EffectiveConfig) -> Self {
        let mut app = Self::with_config(config);
        app.resume_session(session);
        app
    }

    /// Resume `session` with the settings already applied. Returns `false`
    /// (and stays on the menu) when its stretch curve can't be rebuilt.
    fn resume_session(&mut self, session: Session) -> bool {
        let app = self;
        app.temperament = Temperament::with_a4(session.a4_reference);

        // Profile sessions were ordered by measured deviation; resuming with
        // the traditional order would drop the user on an unrelated note and
        // re-queue notes already tuned.
        let mut tuning_order = TuningOrder::new();
        if session.mode == TuningMode::Profile {
            match Self::profile_for_session(&session) {
                Some(profile) => {
                    app.profile = Some(profile);
                }
                None => {
                    // WARNING: without the saved profile the deviation order
                    // cannot be rebuilt; say so instead of switching silently.
                    app.status.upsert(
                        StatusId::ResumeWarning,
                        "Saved profile not found - resuming in traditional order",
                        Severity::Info,
                        None,
                        Instant::now(),
                    );
                }
            }
            app.recompute_stretch();
            // Same order the session started with: deviations from the
            // targets being tuned to (see `finish_profiling`).
            if let Some(profile) = &app.profile {
                tuning_order = app.profile_order(profile, session.touch_up.unwrap_or(0.0));
            }
        }

        // Without its curve the session would go on in Railsback; leave it
        // on the menu instead (`main` reports `stretch_error` and stops).
        if let Some(reason) = app.stretch_error.clone() {
            app.status.upsert(
                StatusId::StretchUnavailable,
                format!("Can't resume: {}", reason),
                Severity::Warning,
                Some(Duration::from_secs(20)),
                Instant::now(),
            );
            return false;
        }

        app.flow = Some(
            TuningFlow::resume(session, tuning_order, app.temperament, app.stretch.clone())
                .with_stringing(app.stringing),
        );
        app.state = AppState::Tuning;
        app.setup_current_note();
        true
    }

    // ----- Tuning files -------------------------------------------------

    /// Sessions to look in for unfinished tunings.
    fn saved_sessions(&self) -> Vec<Session> {
        #[cfg(test)]
        {
            self.test_sessions.clone()
        }
        #[cfg(not(test))]
        {
            Session::list_all().unwrap_or_default()
        }
    }

    /// A session's kind, as the menu names it.
    fn mode_label(mode: TuningMode) -> &'static str {
        match mode {
            TuningMode::Quick => "Quick Tune",
            TuningMode::Concert => "Concert/Fixed Pitch",
            TuningMode::Profile => "Worst Notes First",
        }
    }

    /// A session's kind in the tuning screen's title, kept short (the
    /// targets badge shares the top border): as the menu names it.
    fn title_label(&self, mode: TuningMode) -> &'static str {
        match mode {
            TuningMode::Quick => "Quick Tune",
            TuningMode::Concert if (self.configured_a4 - 440.0).abs() < 0.05 => "Concert Pitch",
            TuningMode::Concert => "Fixed Pitch",
            TuningMode::Profile => "Worst Notes First",
        }
    }

    /// One-line summary of an unfinished session.
    fn session_summary(session: &Session) -> String {
        let mode = Self::mode_label(session.mode);
        format!(
            "{}, {}/88 notes done, last saved {}",
            mode,
            session.completed_notes.len(),
            session
                .updated_at
                .with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
        )
    }

    /// Reload the file list from the store, selecting `select_id`.
    fn refresh_files(&mut self, select_id: Option<&str>) {
        let Some(store) = &self.store else { return };
        let (files, unreadable) = store.list();
        let sessions = self.saved_sessions();
        let entries = files
            .into_iter()
            .map(|file| {
                let unfinished =
                    Session::latest_unfinished_for(&sessions, &file.id).map(Self::session_summary);
                FileEntry { file, unfinished }
            })
            .collect();
        self.files.set_entries(entries, select_id);
        let mut notices = Vec::new();
        let pending = self.overrides.names();
        if !pending.is_empty() {
            notices.push(format!(
                "Options {} will go into a NEW file (N) only; existing files keep their own options.",
                pending.join(" ")
            ));
        }
        if unreadable > 0 {
            notices.push(format!(
                "{} unreadable file(s) in {} skipped",
                unreadable,
                store.dir().display()
            ));
        }
        self.files
            .set_notice((!notices.is_empty()).then(|| notices.join("\n")));
    }

    /// Save the open tuning file, reporting a failure on the status line.
    fn save_current_file(&mut self) {
        let (Some(store), Some(file)) = (&self.store, &self.current_file) else {
            return;
        };
        if let Err(e) = store.save(file) {
            self.status.upsert(
                StatusId::SaveError,
                format!("Tuning file not saved: {}", e),
                Severity::Warning,
                None,
                Instant::now(),
            );
        }
    }

    /// Carry out what the start screen asked for.
    fn do_files_action(&mut self, action: FilesAction) {
        match action {
            FilesAction::None => {}
            FilesAction::Quit => self.quit(),
            FilesAction::EditSettings(index) => {
                let file = self.files.entries().get(index).map(|e| e.file.clone());
                let choices = self.profile_choices(file.as_ref());
                let info = self.settings_info();
                self.files.start_settings(index, choices, info);
                self.files
                    .set_input_meter(self.input_meter.level_db(), self.input_meter.noise_db());
            }
            FilesAction::SettingsCancelled => {
                if std::mem::take(&mut self.settings_from_menu) {
                    if let Some(file) = self.selected_file() {
                        self.open_file(file);
                    }
                }
            }
            FilesAction::SaveSettings {
                index,
                mut settings,
                renames,
                deletions,
            } => {
                let Some(mut file) = self.files.entries().get(index).map(|e| e.file.clone()) else {
                    return;
                };
                for reference in deletions {
                    self.delete_profile_file(&reference, &mut settings);
                }
                for (reference, name) in renames {
                    let old = std::path::PathBuf::from(&reference.path);
                    match Self::rename_profile_file(&old, &name) {
                        Ok(new) => {
                            if let Some(link) = &mut settings.profile {
                                if link.path == reference.path {
                                    link.path = new.display().to_string();
                                }
                            }
                            self.profile_moved(&old, &new);
                        }
                        Err(e) => self.status.upsert(
                            StatusId::SaveError,
                            e,
                            Severity::Warning,
                            Some(Duration::from_secs(10)),
                            Instant::now(),
                        ),
                    }
                }
                file.settings = settings;
                file.modified_at = chrono::Utc::now();
                if let Some(store) = &self.store {
                    if let Err(e) = store.save(&file) {
                        self.status.upsert(
                            StatusId::SaveError,
                            format!("Tuning file not saved: {}", e),
                            Severity::Warning,
                            None,
                            Instant::now(),
                        );
                        return;
                    }
                }
                self.refresh_files(Some(&file.id));
                if std::mem::take(&mut self.settings_from_menu) {
                    self.open_file(file);
                } else {
                    self.status.upsert(
                        StatusId::ResumeWarning,
                        format!("Options saved for \"{}\"", file.name),
                        Severity::Info,
                        Some(Duration::from_secs(5)),
                        Instant::now(),
                    );
                }
            }
            FilesAction::Open(index) => {
                if let Some(entry) = self.files.entries().get(index) {
                    let file = entry.file.clone();
                    self.open_file(file);
                }
            }
            FilesAction::Create { name, description } => {
                let mut settings = self
                    .base_settings
                    .clone()
                    .unwrap_or_else(|| crate::config::Config::default().base_settings());
                // The options typed for this run go into a file created at
                // start (they are dropped once any file has been opened).
                std::mem::take(&mut self.overrides).apply(&mut settings);
                let file = TuningFile::new(name, description, settings);
                if let Some(store) = &self.store {
                    if let Err(e) = store.save(&file) {
                        self.status.upsert(
                            StatusId::SaveError,
                            format!("Tuning file not saved: {}", e),
                            Severity::Warning,
                            None,
                            Instant::now(),
                        );
                        return;
                    }
                }
                self.open_file(file);
            }
            FilesAction::Update {
                index,
                name,
                description,
            } => {
                let Some(mut file) = self.files.entries().get(index).map(|e| e.file.clone()) else {
                    return;
                };
                file.name = name;
                file.description = description;
                file.modified_at = chrono::Utc::now();
                if let Some(store) = &self.store {
                    if let Err(e) = store.save(&file) {
                        self.status.upsert(
                            StatusId::SaveError,
                            format!("Tuning file not saved: {}", e),
                            Severity::Warning,
                            None,
                            Instant::now(),
                        );
                    }
                }
                self.refresh_files(Some(&file.id));
            }
            FilesAction::Delete(index) => {
                let Some(file) = self.files.entries().get(index).map(|e| e.file.clone()) else {
                    return;
                };
                if let Some(store) = &self.store {
                    if let Err(e) = store.delete(&file) {
                        self.status.upsert(
                            StatusId::SaveError,
                            format!("Tuning file not deleted: {}", e),
                            Severity::Warning,
                            None,
                            Instant::now(),
                        );
                    }
                }
                self.refresh_files(None);
            }
        }
    }

    /// Open an existing `file` from the list: its own settings, the
    /// command line ignored (and discarded, with a warning saying how to
    /// apply it: restart with `--tuning-file`, or edit with S).
    pub fn open_file(&mut self, file: TuningFile) {
        let ignored = std::mem::take(&mut self.overrides).names();
        let name = file.name.clone();
        self.open_file_inner(file, &SettingOverrides::default());
        if !ignored.is_empty() && self.state == AppState::ModeSelect {
            self.status.upsert(
                StatusId::ResumeWarning,
                format!(
                    "Not applied to this existing file: {}. To apply them, restart with --tuning-file \"{}\" (or press O here).",
                    ignored.join(", "),
                    name
                ),
                Severity::Warning,
                Some(Duration::from_secs(30)),
                Instant::now(),
            );
        }
    }

    /// Open `file` named on the command line (`--tuning-file`): the other
    /// options given replace its settings and are saved into it.
    pub fn open_file_with_overrides(&mut self, file: TuningFile) {
        let overrides = std::mem::take(&mut self.overrides);
        self.open_file_inner(file, &overrides);
    }

    /// Open `file`, applying `overrides` (saved into it), restore every
    /// setting, its target curve and profile, then show the menu, with
    /// "Resume tuning" if it has an unfinished session.
    fn open_file_inner(&mut self, mut file: TuningFile, overrides: &SettingOverrides) {
        let changed = overrides.apply(&mut file.settings);
        let settings = file.settings.clone();

        // A curve turned off stays in the file; the stretch mode decides.
        let active_curve = settings.target_curve.as_ref().filter(|c| c.enabled);
        let target_curve = match active_curve {
            Some(stored) => match stored.curve() {
                Ok(curve) => Some(curve),
                Err(e) => {
                    self.status.upsert(
                        StatusId::StretchUnavailable,
                        format!("Can't open {}: {}", file.name, e),
                        Severity::Warning,
                        Some(Duration::from_secs(20)),
                        Instant::now(),
                    );
                    return;
                }
            },
            None => None,
        };
        let (profile, profile_problem) = match &settings.profile {
            Some(reference) => match reference.load() {
                Ok(profile) => (Some(profile), None),
                Err(e) => (None, Some(e.to_string())),
            },
            None => (None, None),
        };

        file.modified_at = chrono::Utc::now();
        let config = EffectiveConfig {
            a4: settings.a4,
            tolerance: settings.tolerance,
            beep: settings.beep,
            verify: settings.verify,
            keep_recordings: settings.keep_recordings,
            quick_mode: settings.quick_mode,
            resume: false,
            stretch: settings.stretch,
            max_deviation: settings.max_deviation,
            raise_cap: settings.raise_cap,
            raise_wait_days: settings.raise_wait_days,
            touch_up: settings.touch_up,
            stringing: settings.stringing,
            unison: settings.unison,
            target_curve_path: active_curve.map(|c| std::path::PathBuf::from(&c.source)),
            target_curve,
            profile_path: settings
                .profile
                .as_ref()
                .map(|p| std::path::PathBuf::from(&p.path)),
            profile,
        };
        self.apply_config(&config);
        self.current_file = Some(file);
        self.save_current_file();
        self.after_file_opened();

        if !changed.is_empty() {
            self.status.upsert(
                StatusId::ResumeWarning,
                format!("Saved in this tuning file: {}", changed.join(", ")),
                Severity::Info,
                Some(Duration::from_secs(8)),
                Instant::now(),
            );
        }
        if let Some(problem) = profile_problem {
            self.status.upsert(
                StatusId::ResumeWarning,
                format!("Profile of this tuning file not loaded ({})", problem),
                Severity::Warning,
                Some(Duration::from_secs(20)),
                Instant::now(),
            );
        }
    }

    /// Menu title and "Resume tuning" entry for the open file.
    fn after_file_opened(&mut self) {
        let Some(file) = &self.current_file else {
            return;
        };
        let id = file.id.clone();
        self.mode_select.set_file_name(Some(file.name.clone()));
        let sessions = self.saved_sessions();
        self.resumable = Session::latest_unfinished_for(&sessions, &id).cloned();
        self.mode_select
            .set_resume(self.resumable.as_ref().map(Self::session_summary));
        self.resumable_profile = self
            .profiles_folder()
            .and_then(|dir| PianoProfile::list_in(&dir).ok())
            .and_then(|all| PianoProfile::resumable(&all).cloned());
        self.mode_select.set_resume_profiling(
            self.resumable_profile
                .as_ref()
                .map(|p| Self::profiling_summary(p, chrono::Utc::now())),
        );
        // No profile yet, nothing to tune: continuing the profile comes
        // first.
        if self.resumable.is_none() && self.profile.is_none() {
            self.mode_select.select_resume_profiling();
        }
    }

    /// Remove the selected resume entry from the menu: its session (or
    /// profile) is marked so and saved, its file and notes kept.
    fn dismiss_resume(&mut self) {
        let removed = if self.mode_select.is_resume_selected() {
            let Some(mut session) = self.resumable.take() else {
                return;
            };
            session.dismissed = true;
            let summary = Self::session_summary(&session);
            #[cfg(test)]
            let saved: anyhow::Result<()> = {
                for s in &mut self.test_sessions {
                    if s.id == session.id {
                        s.dismissed = true;
                    }
                }
                Ok(())
            };
            #[cfg(not(test))]
            let saved = session.save();
            saved.map(|()| summary)
        } else if self.mode_select.is_resume_profiling_selected() {
            let Some(mut profile) = self.resumable_profile.take() else {
                return;
            };
            profile.dismissed = true;
            let name = profile.name().unwrap_or_else(|| profile.default_name());
            let saved = match profile.path.clone() {
                Some(path) => profile.save_to(path),
                None => profile.save(),
            };
            saved.map(|()| format!("profiling \"{}\"", name))
        } else {
            return;
        };
        match removed {
            Ok(what) => self.status.upsert(
                StatusId::ResumeWarning,
                format!("Removed from the menu: {what} (its file and notes are kept)"),
                Severity::Info,
                Some(Duration::from_secs(10)),
                Instant::now(),
            ),
            Err(e) => self.status.upsert(
                StatusId::SaveError,
                format!("Not removed: {e}"),
                Severity::Warning,
                None,
                Instant::now(),
            ),
        }
        self.after_file_opened();
    }

    /// A profile older than this (since its last note) may no longer
    /// match the piano: humidity and season move it.
    const RESUME_PROFILE_WARN_DAYS: i64 = 7;

    /// "Resume profiling" entry text for `profile`.
    fn profiling_summary(profile: &PianoProfile, now: chrono::DateTime<chrono::Utc>) -> String {
        let name = profile.name().unwrap_or_else(|| profile.default_name());
        let measured = profile.progress().0;
        let next = PianoProfile::note_at(profile.resume_index())
            .map(|n| n.display_name())
            .unwrap_or_default();
        let days = (now - profile.last_activity()).num_days();
        let mut text = format!("{}: {}/88 measured, continues at {}.", name, measured, next);
        if days > Self::RESUME_PROFILE_WARN_DAYS {
            text.push_str(&format!(
                " Last note {} days ago: the piano may have moved since; Profile Piano again is safer.",
                days
            ));
        }
        text
    }

    /// Continue the profiling stopped midway ("Resume profiling").
    fn resume_profiling(&mut self) {
        let Some(profile) = self.resumable_profile.take() else {
            return;
        };
        // The keys measured so far were read against this A4: the rest
        // must be too.
        let a4 = if profile.a4_reference > 0.0 {
            profile.a4_reference
        } else {
            self.configured_a4
        };
        self.temperament = Temperament::with_a4(a4);
        let mut profiling = ProfilingScreen::resume(profile);
        profiling.set_tolerance(self.tolerance);
        profiling.set_stringing(self.stringing);
        profiling.set_show_target(!self.targets_wait_for_profile());
        let measured = profiling.profile().progress().0;
        let next = profiling.current_note().display_name();
        self.profiling = Some(profiling);
        self.state = AppState::Profiling;
        self.sync_profiling_target();
        self.status.upsert(
            StatusId::ResumeWarning,
            format!(
                "Profiling resumed at {} ({}/88 already measured)",
                next, measured
            ),
            Severity::Info,
            Some(Duration::from_secs(8)),
            Instant::now(),
        );
    }

    /// The file selected in the list.
    fn selected_file(&self) -> Option<TuningFile> {
        let id = self.current_file.as_ref().map(|f| f.id.clone());
        let entries = self.files.entries();
        id.and_then(|id| entries.iter().find(|e| e.file.id == id))
            .or_else(|| entries.first())
            .map(|e| e.file.clone())
    }

    /// Saved profiles the settings form can link, newest first.
    fn profile_choices(
        &self,
        file: Option<&TuningFile>,
    ) -> Vec<crate::ui::screens::file_settings::ProfileChoice> {
        use crate::ui::screens::file_settings::ProfileChoice;
        // Only this tuning file's own profiles (its folder), plus the one
        // it links to if that lives elsewhere (made before the folders, or
        // given with --profile). Another file's profile must be copied in
        // by hand (see the documentation).
        let folder = self
            .profiles_root()
            .zip(file)
            .map(|(root, f)| PianoProfile::dir_for_tuning_file_in(&root, &f.file_name()));
        let mut profiles: Vec<PianoProfile> = folder
            .as_ref()
            .and_then(|d| PianoProfile::list_in(d).ok())
            .unwrap_or_default();
        if let Some(link) = file.and_then(|f| f.settings.profile.as_ref()) {
            if !profiles.iter().any(|p| p.id == link.id) {
                if let Ok(linked) = link.load() {
                    profiles.push(linked);
                }
            }
        }
        profiles
            .into_iter()
            .filter_map(|p| {
                let path = p.saved_path()?;
                let measured = p.notes.iter().filter(|n| n.is_some()).count();
                let inside = folder
                    .as_ref()
                    .is_some_and(|d| path.parent() == Some(d.as_path()));
                let name = if inside {
                    p.name().unwrap_or_else(|| p.default_name())
                } else {
                    format!("{} (elsewhere)", p.default_name())
                };
                Some(ProfileChoice {
                    label: format!(
                        "{} ({}{}/88)",
                        name,
                        // Stopped before C8 (Esc, quit): easy to pick by
                        // mistake otherwise.
                        if p.is_partial() { "partial, " } else { "" },
                        measured
                    ),
                    name: inside.then_some(name),
                    new_name: None,
                    reference: Some(ProfileRef {
                        path: path.display().to_string(),
                        id: p.id.clone(),
                    }),
                })
            })
            .collect()
    }

    /// From the menu: edit the open file's settings, then come back to the
    /// menu with them applied.
    fn edit_settings_from_menu(&mut self) {
        let Some(id) = self.current_file.as_ref().map(|f| f.id.clone()) else {
            return;
        };
        self.back_to_files();
        // Keep the file as "current" for the way back (cancel reopens it).
        if let Some(index) = self.files.select_id(&id) {
            self.current_file = self.files.entries().get(index).map(|e| e.file.clone());
            self.settings_from_menu = true;
            self.do_files_action(FilesAction::EditSettings(index));
        }
    }

    /// Back from the menu to the tuning-file list.
    fn back_to_files(&mut self) {
        let id = self.current_file.as_ref().map(|f| f.id.clone());
        self.current_file = None;
        self.resumable = None;
        self.state = AppState::Files;
        self.refresh_files(id.as_deref());
    }

    /// `--resume`: open the most recently used tuning file and resume its
    /// unfinished tuning. `Err` says why not (no file, nothing to resume,
    /// curve unavailable); the app is then on the list or the menu.
    pub fn resume_last(&mut self) -> Result<(), String> {
        let name = match &self.current_file {
            // Already open (--tuning-file): resume that one.
            Some(file) => file.name.clone(),
            None => {
                let Some(entry) = self.files.entries().first() else {
                    return Err("no tuning file yet".to_string());
                };
                let file = entry.file.clone();
                let name = file.name.clone();
                self.open_file(file);
                name
            }
        };
        if self.state != AppState::ModeSelect {
            return Err(format!("can't open \"{}\"", name));
        }
        match self.resumable.clone() {
            Some(session) => {
                if self.resume_session(session) {
                    Ok(())
                } else {
                    Err(self
                        .stretch_error
                        .clone()
                        .unwrap_or_else(|| "curve unavailable".to_string()))
                }
            }
            None => Err(format!("\"{}\" has no unfinished tuning", name)),
        }
    }

    /// Note shown above the tuning-file list, if any.
    pub fn files_notice(&self) -> Option<&str> {
        self.files.notice()
    }

    /// The open tuning file, if any.
    pub fn current_file(&self) -> Option<&TuningFile> {
        self.current_file.as_ref()
    }

    /// `--max-deviation` in force (the worker's search band follows it).
    pub fn max_deviation(&self) -> f32 {
        self.max_deviation
    }

    /// Whether the lock beep is on.
    pub fn beep_enabled(&self) -> bool {
        self.beep_enabled
    }

    /// Find the profile that produced a Profile-mode session.
    fn profile_for_session(session: &Session) -> Option<PianoProfile> {
        let profiles = PianoProfile::list_all().ok()?;
        Self::find_matching_profile(session, &profiles).cloned()
    }

    /// Match a session to its profile: prefer the explicit `profile_id` link
    /// (set on every session since it was introduced); fall back to "the
    /// most recent profile saved at or before the session was created" for
    /// sessions saved before the link existed (the profile is written
    /// immediately before the session starts, so recency alone used to be
    /// the only signal).
    ///
    /// Split out from `profile_for_session` so the matching logic can be
    /// unit-tested without touching the real user data dir that
    /// `PianoProfile::list_all` reads from. `profiles` must be sorted
    /// most-recent-first, as `list_all` returns them.
    fn find_matching_profile<'a>(
        session: &Session,
        profiles: &'a [PianoProfile],
    ) -> Option<&'a PianoProfile> {
        match &session.profile_id {
            Some(profile_id) => profiles.iter().find(|p| &p.id == profile_id),
            None => profiles.iter().find(|p| p.created_at <= session.created_at),
        }
    }

    /// Say on the status line where a profile-based stretch comes from, or
    /// that it has no profile yet and uses Railsback meanwhile.
    fn announce_profile_stretch(&mut self, config: &EffectiveConfig) {
        let mode = match self.stretch_mode {
            StretchMode::Profile => "profile",
            StretchMode::Register => "register",
            StretchMode::Wide => "wide",
            StretchMode::Off | StretchMode::Railsback => return,
        };
        let (text, severity) = match &config.profile_path {
            Some(path) if self.profile.is_some() => (
                format!(
                    "Stretch {} from {}",
                    mode,
                    path.file_name()
                        .unwrap_or(path.as_os_str())
                        .to_string_lossy()
                ),
                Severity::Info,
            ),
            _ => (
                format!(
                    "--stretch {} needs a profile: pick Profile Piano, or use --profile",
                    mode
                ),
                Severity::Warning,
            ),
        };
        self.status.upsert(
            StatusId::ProfileStretch,
            text,
            severity,
            Some(Duration::from_secs(8)),
            Instant::now(),
        );
    }

    /// Set the stretch mode and re-resolve the active curve from it (and
    /// the currently loaded profile, if any - see [`StretchMode::resolve`]).
    pub fn set_stretch_mode(&mut self, mode: StretchMode) {
        self.stretch_mode = mode;
        self.recompute_stretch();
    }

    /// Re-resolve `stretch` from `stretch_mode` and `profile`. Called
    /// whenever either changes: directly from `set_stretch_mode`, and after
    /// `profile` goes from `None` to `Some` (`finish_profiling`, and
    /// `with_session` resuming a profile-linked session) - moments
    /// `with_config`'s initial resolve couldn't have accounted for.
    fn recompute_stretch(&mut self) {
        self.stretch_error = None;
        if let Some(curve) = &self.custom_curve {
            self.stretch = Some(curve.clone());
            return;
        }
        self.stretch = self.stretch_mode.resolve(self.profile.as_ref());
        if self.stretch_mode.needs_profile() {
            let name = self.stretch_mode_name();
            self.stretch_error = match &self.profile {
                None => Some(format!(
                    "--stretch {} needs a profile: pick Profile Piano, or use --profile",
                    name
                )),
                Some(profile) => {
                    let fit = match self.stretch_mode {
                        StretchMode::Profile => StretchCurve::from_profile(profile),
                        StretchMode::Register => StretchCurve::from_profile_register(profile),
                        _ => StretchCurve::from_profile_wide(profile),
                    };
                    match fit {
                        Ok(curve) => {
                            self.stretch = Some(curve);
                            None
                        }
                        Err(e) => Some(format!(
                            "Can't fit --stretch {} from this profile ({}). Profile again",
                            name, e
                        )),
                    }
                }
            };
        }
    }

    /// The open tuning file's target curve, on or off.
    fn stored_curve(&self) -> Option<&crate::tuning::tuning_file::StoredCurve> {
        self.current_file.as_ref()?.settings.target_curve.as_ref()
    }

    /// What gives the targets, for the top border: the longest text first,
    /// then shorter ones for a narrow terminal, and the style (a curve
    /// overriding the stretch mode stands out).
    fn targets_badge(&self) -> (Vec<String>, ratatui::style::Style) {
        let mode = self.stretch_mode_name();
        if self.custom_curve.is_some() {
            let name = self
                .target_curve_path
                .as_ref()
                .and_then(|p| p.file_name())
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "file".to_string());
            return (
                vec![
                    format!("Targets: curve {} (overrides {})", name, mode),
                    format!("Targets: curve {}", name),
                    format!("Curve: {}", name),
                    // Narrow, beside a long title: the file alone, still
                    // in the warning colour.
                    name.clone(),
                    "Curve".to_string(),
                ],
                Theme::warning(),
            );
        }
        let (note, style) = match &self.stretch_error {
            None => ("", Theme::muted()),
            Some(_) if self.profile.is_none() => (" (needs a profile)", Theme::muted()),
            Some(_) => (" (can't be fitted)", Theme::warning()),
        };
        (
            vec![
                format!("Targets: {}{}", mode, note),
                format!("Targets: {}", mode),
                mode,
            ],
            style,
        )
    }

    /// The stretch mode as typed on the command line (`register`, ...).
    fn stretch_mode_name(&self) -> String {
        self.stretch_mode
            .to_possible_value()
            .map(|v| v.get_name().to_string())
            .unwrap_or_else(|| format!("{:?}", self.stretch_mode))
    }

    /// Why no tuning can start with the current stretch mode, if so (see
    /// `stretch_error`). `main` checks it before resuming a session.
    pub fn stretch_error(&self) -> Option<&str> {
        self.stretch_error.as_deref()
    }

    /// Refuse to start a tuning when the stretch curve isn't available:
    /// back to the menu with the reason on the status line. Returns `true`
    /// when refused.
    fn refuse_tuning_without_curve(&mut self) -> bool {
        let Some(reason) = self.stretch_error.clone() else {
            return false;
        };
        self.flow = None;
        self.tuning = None;
        self.state = AppState::ModeSelect;
        self.status.upsert(
            StatusId::StretchUnavailable,
            reason,
            Severity::Warning,
            Some(Duration::from_secs(20)),
            Instant::now(),
        );
        true
    }

    /// Error from the most recent save (session or profile), if any. Also
    /// rendered in the status line; available for printing after terminal
    /// restore.
    pub fn save_error(&self) -> Option<&str> {
        self.status.text_for(StatusId::SaveError)
    }

    /// Record an audio-stream error (e.g. microphone unplugged) for display
    /// in the status line. The main loop forwards the pitch worker's
    /// `take_audio_warning` here instead of writing to stderr while the
    /// terminal is in raw mode.
    pub fn set_audio_warning(&mut self, msg: String) {
        self.status.upsert(
            StatusId::AudioWarning,
            msg,
            Severity::Warning,
            None,
            Instant::now(),
        );
    }

    /// Record the pitch worker's latest mic-read signal state (issue #34/#28):
    /// feeds the silence watchdog with whether the most recent read carried
    /// real signal, independent of whether a pitch was actually detected in
    /// it (a quiet moment between strikes is not a dead mic). A signal-bearing
    /// read re-arms the idle timer; a run of exact-zero reads (a dead but
    /// error-free stream) lets it elapse.
    pub fn observe_audio_signal(&mut self, has_signal: bool, now: Instant) {
        self.watchdog.observe(has_signal, now);
    }

    /// Feed the audio input's latest `peak` and `rms` (full scale = 1.0)
    /// to the settings overlay's level meter.
    pub fn observe_input_level(&mut self, peak: f32, rms: f32, now: Instant) {
        self.input_meter.observe(peak, rms, now);
        let noise = self.input_meter.noise_db();
        let peak_db = crate::audio::level::to_db(peak);
        if self.restrike.observe(peak_db, noise, now) {
            if let Some(tuning) = self.tuning.as_mut() {
                tuning.note_strike(now);
            }
        }
        self.files
            .set_input_meter(self.input_meter.level_db(), self.input_meter.noise_db());
    }

    /// Per-render-tick upkeep for time-driven state: raises or clears the
    /// silence-watchdog hint, and expires/rotates the status queue. Runs at
    /// render cadence so it advances even on ticks with no pitch event
    /// (`now` is explicit so both are deterministic under test).
    pub fn tick(&mut self, now: Instant) {
        if self.watchdog.is_idle(now) {
            self.status.upsert(
                StatusId::SilenceWatchdog,
                "No audio input detected - check the microphone permissions",
                Severity::Warning,
                None,
                now,
            );
        } else {
            self.status.clear(StatusId::SilenceWatchdog);
        }
        self.status.tick(now);

        // Hero tuning screen animation (issue #32): needle smoothing/trail
        // and the lock-flash state machine advance once per render tick,
        // independent of whether a new pitch reading arrived this tick.
        if let Some(tuning) = &mut self.tuning {
            tuning.advance_animation(now);
        }
        if let Some(profiling) = &mut self.profiling {
            profiling.advance_animation(now);
        }
        if let Some(v) = &mut self.verification {
            v.tick(&self.recorder, now);
        }
        if let Some(c) = &mut self.chord_recording {
            c.tick(&self.recorder, now);
        }
        self.keep_verification();
        self.keep_chord();
        if self.state == AppState::Checkup {
            self.refresh_checkup_panel();
        } else {
            self.refresh_verify_panel();
        }
    }

    /// Where the open tuning file's verifications are kept:
    /// `<tuning files>/verifications/<its file name>`.
    fn verifications_path(&self) -> Option<std::path::PathBuf> {
        let (store, file) = (self.store.as_ref()?, self.current_file.as_ref()?);
        Some(store.dir().join("verifications").join(file.file_name()))
    }

    /// The open tuning file's verifications, read again when another file
    /// is open.
    fn verifications(&mut self) -> &crate::tuning::verification::Verifications {
        let id = self.current_file.as_ref().map(|f| f.id.clone());
        if id != self.verifications_of {
            self.verifications = match self.verifications_path() {
                Some(path) => crate::tuning::verification::Verifications::load(&path),
                None => Default::default(),
            };
            self.verifications_of = id;
        }
        &self.verifications
    }

    /// A verification's report, once there: kept as its note's latest,
    /// and saved with the tuning file's verifications.
    fn keep_verification(&mut self) {
        // Until there's a report (again, after [B] or [V]): none kept.
        let Some(report) = self.verification.as_ref().and_then(|v| v.report()).cloned() else {
            self.report_kept = false;
            return;
        };
        if self.report_kept {
            return;
        }
        self.report_kept = true;
        // For good, in the tuning file's history: how each string moves
        // from one check to the next.
        if let (Some(store), Some(file)) = (&self.store, &self.current_file) {
            use crate::tuning::history::{self, Observation, Origin};
            let path = history::path(store.dir(), &file.file_name());
            let mut obs = Observation::of(
                &report,
                if self.state == AppState::Checkup {
                    Origin::Check
                } else {
                    Origin::Verify
                },
            );
            obs.tour = self
                .tour
                .as_ref()
                .filter(|_| self.state == AppState::Checkup)
                .map(|t| t.started);
            if let Err(e) = history::append(&path, &obs) {
                self.status.upsert(
                    StatusId::SaveError,
                    format!("Verification not kept in the history: {}", e),
                    Severity::Warning,
                    None,
                    Instant::now(),
                );
            }
        }
        self.verifications();
        self.verifications.keep(report);
        if let Some(path) = self.verifications_path() {
            if let Err(e) = self.verifications.save(&path) {
                self.status.upsert(
                    StatusId::SaveError,
                    format!("Verification not kept: {}", e),
                    Severity::Warning,
                    None,
                    Instant::now(),
                );
            }
        }
    }

    /// Under the needle: what the note's last verification says to aim
    /// for (not in a pitch raise, whose targets are capped).
    fn show_stored_advice(&mut self) {
        let raising = self
            .flow
            .as_ref()
            .is_some_and(|f| f.session().raise_cap.is_some());
        let Some(midi) = self.tuning.as_ref().map(TuningScreen::midi) else {
            return;
        };
        let advice = if raising { None } else { self.aim_line(midi) };
        if let Some(tuning) = &mut self.tuning {
            tuning.set_advice(advice);
        }
    }

    /// What to aim for on `midi`: its last verification's unison
    /// compromise and its chords' aim, apart and together.
    fn aim_line(&mut self, midi: u8) -> Option<ratatui::text::Line<'static>> {
        let report = self.verifications().latest(midi).cloned();
        let tolerance = self.tolerance as f64;
        let chord = self.chords().aim(midi, tolerance);
        crate::ui::screens::verify::stored_advice(report.as_ref(), chord.as_ref())
    }

    /// Whether the note on screen is the session's own (not a fix of
    /// another note): its report counts it done with [N].
    fn verify_exit(&self) -> crate::ui::screens::verify::Exit {
        use crate::ui::screens::verify::Exit;
        let Some(tuning) = &self.tuning else {
            return Exit::OtherNote;
        };
        let session_midi = self
            .flow
            .as_ref()
            .and_then(TuningFlow::current_note)
            .map(|n| n.midi);
        if !tuning.is_fix() || session_midi == Some(tuning.midi()) {
            Exit::SessionNote
        } else {
            Exit::OtherNote
        }
    }

    /// The input recorder "Verify note" reads (`main` passes the
    /// microphone's).
    pub fn set_recorder(&mut self, recorder: Recorder) {
        self.recorder = recorder;
    }

    /// Show the verification's panel on the tuning screen (or take it off).
    fn refresh_verify_panel(&mut self) {
        let exit = self.verify_exit();
        let tuned_advice = if self.tuned {
            self.tuning
                .as_ref()
                .map(TuningScreen::midi)
                .and_then(|midi| self.aim_line(midi))
        } else {
            None
        };
        let chord_advice = self.chord_recording.as_ref().and_then(|c| {
            c.result().map(|k| k.chord.clone())
        });
        let chord_advice = chord_advice.and_then(|name| {
            let tolerance = self.tolerance as f64;
            self.chords().advice_for_chord(&name, tolerance)
        });
        if let (Some(tuning), Some(c)) = (&mut self.tuning, &self.chord_recording) {
            tuning.set_panel(Some(crate::ui::screens::chord::panel(
                c,
                &self.recorder,
                chord_advice.as_ref(),
            )));
            return;
        }
        if let Some(tuning) = &mut self.tuning {
            let panel = match &self.verification {
                Some(v) => {
                    let heard = self.verify_heard.filter(|h| h.2.elapsed() < HEARD_FOR).map(
                        |(cents, confidence, _)| crate::ui::screens::verify::Heard {
                            cents,
                            confidence,
                        },
                    );
                    Some(crate::ui::screens::verify::panel(v, &self.recorder, heard, exit))
                }
                None if self.tuned => Some(crate::ui::screens::verify::tuned_panel(
                    tuning.note_name(),
                    &tuning.string_readings(),
                    tuned_advice,
                    tuning.is_fix(),
                )),
                None => None,
            };
            if panel.is_some() || tuning.has_panel() {
                tuning.set_panel(panel);
            }
        }
    }

    /// Set the sample rate of the active audio input (called once by `main`
    /// after the mic opens). Rebuilds the partial analyzer so its internal
    /// bin-width math matches the real device rate (issue #22).
    /// Record the audio input device's name for the settings overlay.
    pub fn set_input_device(&mut self, name: impl Into<String>) {
        self.input_device = Some(name.into());
    }

    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        self.sample_rate = sample_rate;
        self.partial_analyzer = PartialAnalyzer::new(sample_rate);
    }

    /// Confidence floor below which a pitch reading is treated as noise
    /// during profiling. Mirrors the floor `update_pitch`'s Profiling arm
    /// gates the frequency/cents reading on, so partial capture describes
    /// the same reading rather than a rejected one.
    const PROFILING_CONFIDENCE_FLOOR: f32 = 0.6;

    /// How far below `n * f0` a captured partial may sit. Stiffness only
    /// sharpens partials and the reading is within a few cents, while the
    /// previous key (often still ringing) sits 100 c below: half-way between.
    const PROFILING_MAX_FLAT_CENTS: f32 = 50.0;

    /// How long readings must keep landing beyond `max_deviation` before
    /// the status line says why the needle shows nothing. Longer than a
    /// confirm-to-next-strike gap, so the previous key's tail alone rarely
    /// triggers it; short enough that a badly out-of-tune string isn't met
    /// with an unexplained blank meter.
    const OUT_OF_RANGE_HINT_AFTER: Duration = Duration::from_secs(2);

    /// Track a confident reading `cents` from the target that fell beyond
    /// `max_deviation` (`Some`), or one inside it (`None`), and show or
    /// retract the out-of-range hint accordingly.
    fn observe_range(&mut self, rejected_cents: Option<f32>, now: Instant) {
        let Some(cents) = rejected_cents else {
            self.out_of_range_since = None;
            self.status.clear(StatusId::OutOfRange);
            return;
        };
        let since = *self.out_of_range_since.get_or_insert(now);
        if now.saturating_duration_since(since) >= Self::OUT_OF_RANGE_HINT_AFTER {
            self.status.upsert(
                StatusId::OutOfRange,
                format!(
                    "Hearing {:+.0} cents from target: ignored (beyond {:.0}; raise --max-deviation)",
                    cents, self.max_deviation
                ),
                Severity::Info,
                Some(Duration::from_secs(3)),
                now,
            );
        }
    }

    /// How long the "confirm again" warning for an out-of-tolerance reading
    /// stays on the status line (issue #81). Long enough to read, short
    /// enough that it can't be mistaken for the state of a later note.
    const OUT_OF_TOLERANCE_WARNING_TTL: Duration = Duration::from_secs(5);

    /// Capture the partial spectrum backing the current profiling reading
    /// (issue #22): analyzes `samples` (the raw audio window that produced
    /// `freq`) so confirming the note can persist `Vec<Partial>` alongside
    /// it, for the future inharmonicity fit (issue #23).
    ///
    /// No-op outside `Profiling`, or below [`Self::PROFILING_CONFIDENCE_FLOOR`].
    pub fn capture_profiling_partials(&mut self, freq: f32, confidence: f32, samples: &[f32]) {
        if confidence <= Self::PROFILING_CONFIDENCE_FLOOR || self.state != AppState::Profiling {
            return;
        }
        let Some(profiling) = &mut self.profiling else {
            return;
        };
        // The pitch check records no partials.
        if profiling.is_checking_pitch() {
            return;
        }
        // Same gate as the reading itself: a still-ringing previous key's
        // spectrum is not this note's.
        let center = profiling
            .detection_center()
            .unwrap_or(profiling.target_freq());
        let cents = self.temperament.cents_from_target(freq, center);
        if cents.abs() > self.max_deviation {
            return;
        }

        // Bass notes get the whole window; treble is trimmed to its shorter
        // register window (the same tiering `PitchDetector::detect_for_target`
        // uses) so a long buffer's decayed tail or the next strike doesn't
        // dilute the FFT.
        let window = PitchDetector::window_for_target(profiling.target_freq());
        let want = (self.sample_rate as f64 * window.as_secs_f64()).round() as usize;
        let trimmed = if want > 0 && samples.len() > want {
            &samples[samples.len() - want..]
        } else {
            samples
        };

        // Bounded below so a still-ringing previous key, a semitone down,
        // can't pass for this note's partials.
        let partials = self.partial_analyzer.analyze_excluding_flat(
            trimmed,
            freq,
            Self::PROFILING_MAX_FLAT_CENTS,
        );
        profiling.set_current_partials(freq, partials);
    }

    /// Drain the pending beep request. Returns true at most once per lock:
    /// the main loop polls this each iteration and plays the confirmation
    /// tone (the App itself never touches the audio output).
    pub fn take_beep(&mut self) -> bool {
        std::mem::take(&mut self.beep_pending)
    }

    /// Get current state.
    pub fn state(&self) -> AppState {
        self.state
    }

    /// Check if the app should quit.
    pub fn should_quit(&self) -> bool {
        self.should_quit
    }

    /// Request quit.
    pub fn quit(&mut self) {
        self.should_quit = true;
    }

    /// Get current session.
    pub fn session(&self) -> Option<&Session> {
        self.flow.as_ref().map(TuningFlow::session)
    }

    /// Get mutable session.
    pub fn session_mut(&mut self) -> Option<&mut Session> {
        self.flow.as_mut().map(TuningFlow::session_mut)
    }

    /// Get target frequency for current note, or `None` when the current
    /// screen has no note to target (mode select, calibration, complete).
    ///
    /// Profiling is included (issue #83): without a target the pitch worker
    /// falls back to full-range `detect()`, which can't read the bottom
    /// octave at all and locks onto octaves higher up - exactly what
    /// profiling must not do, since its whole job is measuring how far off
    /// pitch each key is.
    pub fn current_target_freq(&self) -> Option<f32> {
        match self.state {
            AppState::Tuning => self.tuning.as_ref().map(|t| t.detection_center()),
            // Around the piano's general pitch (pitch check), not the bare
            // target: a piano far off pitch must still be found.
            AppState::Profiling => self.profiling.as_ref().and_then(|p| p.detection_center()),
            AppState::Checkup => self.verification.as_ref().map(|v| v.target_hz as f32),
            _ => None,
        }
    }

    /// The muting-step level/VU indicator's current level, if a tuning
    /// screen is active (issue #32 deferred item).
    pub fn tuning_mute_level(&self) -> Option<f32> {
        self.tuning.as_ref().map(|t| t.mute_level())
    }

    /// Handle key press event. The help overlay gets first look at every
    /// key, on every screen: `?` opens it, and while open it swallows
    /// whatever key closes it, so that key never also acts on the screen
    /// underneath (e.g. `s` closing the overlay must not also skip a note).
    /// Handle a key press with its modifiers (Ctrl+S saves the tuning-file
    /// form). On the start screen, a form or confirmation being open takes
    /// every key: `q`, `o` or `?` are then text, not commands.
    pub fn handle_key_event(&mut self, key: KeyEvent) {
        if self.state == AppState::Files && self.files.is_modal() {
            let action = self.files.handle_key(key);
            self.do_files_action(action);
            return;
        }
        // A field being typed in: every key is text or an edit (no `?`/`O`
        // overlay over it).
        if self.state == AppState::A4Advice {
            self.handle_a4_advice_key(key);
            return;
        }
        self.handle_key(key.code);
    }

    pub fn handle_key(&mut self, key: KeyCode) {
        if self.state == AppState::A4Advice {
            self.handle_a4_advice_key(KeyEvent::new(key, KeyModifiers::NONE));
            return;
        }
        // The "Fix a note" form keeps every key: they are text there.
        if self.state == AppState::Tuning && self.fix_form.is_some() {
            self.handle_fix_form_key(key);
            return;
        }
        if self.state == AppState::Tuning && self.chord_form.is_some() {
            self.handle_chord_form_key(key);
            return;
        }
        // An open settings overlay keeps every key (only `o`/`Esc` close
        // it), so `?` can't stack the help on top of it.
        if self.settings.is_open() {
            if self.in_session() && self.change_session_setting(key) {
                return;
            }
            self.settings.handle_key(key);
            return;
        }
        // O is Settings everywhere: on the list and the menu it opens the
        // form (S still works there); elsewhere, the read-only view.
        if matches!(key, KeyCode::Char('o') | KeyCode::Char('O')) && !self.help.is_open() {
            match self.state {
                AppState::ModeSelect if self.current_file.is_some() => {
                    self.edit_settings_from_menu();
                    return;
                }
                AppState::Files if !self.files.entries().is_empty() => {
                    let action = self
                        .files
                        .handle_key(KeyEvent::new(key, KeyModifiers::NONE));
                    self.do_files_action(action);
                    return;
                }
                _ => {}
            }
        }
        if self.help.handle_key(key) || self.settings.handle_key(key) {
            return;
        }

        match self.state {
            AppState::Files => {
                let action = self
                    .files
                    .handle_key(KeyEvent::new(key, KeyModifiers::NONE));
                self.do_files_action(action);
            }
            AppState::ModeSelect => self.handle_mode_select_key(key),
            AppState::Calibration => self.handle_calibration_key(key),
            AppState::Profiling => self.handle_profiling_key(key),
            AppState::A4Advice => self.handle_a4_advice_key(KeyEvent::new(key, KeyModifiers::NONE)),
            AppState::RaisePlan => self.handle_raise_plan_key(key),
            AppState::Tuning => self.handle_tuning_key(key),
            AppState::Complete => self.handle_complete_key(key),
            AppState::Checkup => self.handle_checkup_key(key),
        }
    }

    fn handle_mode_select_key(&mut self, key: KeyCode) {
        // A resume entry's box asks to confirm its removal: Y removes it,
        // any other key keeps it.
        if self.mode_select.is_confirming_dismiss() {
            self.mode_select.end_dismiss();
            if matches!(key, KeyCode::Char('y') | KeyCode::Char('Y')) {
                self.dismiss_resume();
            }
            return;
        }
        match key {
            KeyCode::Char('d') | KeyCode::Char('D') => {
                self.mode_select.ask_dismiss();
            }
            KeyCode::Up => {
                self.mode_select.prev();
            }
            KeyCode::Down | KeyCode::Tab => {
                self.mode_select.next();
            }
            KeyCode::Enter => {
                if self.mode_select.is_resume_selected() {
                    if let Some(session) = self.resumable.clone() {
                        self.resume_session(session);
                    }
                } else if self.mode_select.is_resume_profiling_selected() {
                    self.resume_profiling();
                } else if self.mode_select.is_review_profile_selected() {
                    self.open_profile_review();
                } else {
                    self.start_session();
                }
            }
            KeyCode::Esc if self.store.is_some() => self.back_to_files(),
            KeyCode::Char('s') | KeyCode::Char('S') if self.current_file.is_some() => {
                self.edit_settings_from_menu()
            }
            KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc => {
                self.quit();
            }
            _ => {}
        }
    }

    fn handle_calibration_key(&mut self, key: KeyCode) {
        match key {
            KeyCode::Char('s') | KeyCode::Char('S') => {
                // Skip calibration, use the configured A4 reference
                self.temperament = Temperament::with_a4(self.configured_a4);
                self.start_tuning(TuningMode::Quick, TuningOrder::new());
            }
            KeyCode::Esc => self.reset(),
            KeyCode::Char('q') | KeyCode::Char('Q') => {
                self.quit();
            }
            _ => {}
        }
    }

    fn handle_tuning_key(&mut self, key: KeyCode) {
        if self.chord_recording.is_some() {
            self.handle_chord_key(key);
            return;
        }
        if self.verification.is_some() {
            self.handle_verify_key(key);
            return;
        }
        if self.tuned {
            self.handle_tuned_key(key);
            return;
        }
        let fixing = self.tuning.as_ref().is_some_and(TuningScreen::is_fix);
        match key {
            KeyCode::Char('f') | KeyCode::Char('F') if !fixing => {
                self.open_fix_form();
                return;
            }
            KeyCode::Char('v') | KeyCode::Char('V') if !fixing => {
                self.open_verify_form();
                return;
            }
            KeyCode::Char('c') | KeyCode::Char('C') if !fixing => {
                self.open_chord_form();
                return;
            }
            // In a fix: verify the note being fixed, now.
            KeyCode::Char('v') | KeyCode::Char('V') => {
                if let Some(tuning) = &mut self.tuning {
                    tuning.set_fix_verify();
                }
                self.start_verification(0.0);
                return;
            }
            // A fix stays on its note: no skipping, Esc comes back to the
            // session's note.
            KeyCode::Char('s') | KeyCode::Char('S') if fixing => return,
            KeyCode::Esc if fixing => {
                self.end_fix();
                return;
            }
            _ => {}
        }
        match key {
            KeyCode::Char(' ') => {
                // Confirm current note/step
                self.confirm_note();
            }
            KeyCode::Char('b') | KeyCode::Char('B') => {
                // Go back to previous step or note
                self.go_back();
            }
            KeyCode::Char('p') | KeyCode::Char('P') => {
                // Toggle piano progress display
                self.toggle_piano_progress();
            }
            KeyCode::Char('s') | KeyCode::Char('S') => {
                // Skip current note
                self.skip_note();
            }
            KeyCode::Esc => {
                // Back to the menu: the session is saved, and the menu
                // offers "Resume tuning" to continue it where it was.
                self.autosave_session();
                let failed = self
                    .status
                    .text_for(StatusId::SaveError)
                    .map(str::to_string);
                self.reset();
                match failed {
                    // reset() clears it: a failed save must stay in view.
                    Some(text) => self.status.upsert(
                        StatusId::SaveError,
                        text,
                        Severity::Warning,
                        None,
                        Instant::now(),
                    ),
                    None => self.status.upsert(
                        StatusId::ResumeWarning,
                        "Session saved: Resume tuning continues it",
                        Severity::Info,
                        Some(Duration::from_secs(10)),
                        Instant::now(),
                    ),
                }
            }
            KeyCode::Char('q') | KeyCode::Char('Q') => {
                // Save session before quitting; a failure is kept in
                // save_error so the caller can report it after restore
                self.autosave_session();
                self.quit();
            }
            _ => {}
        }
    }

    /// Start verifying the note just tuned (`needle_cents`: the needle's
    /// value, saved if the verification is skipped).
    fn start_verification(&mut self, needle_cents: f32) {
        let Some(tuning) = &self.tuning else {
            return;
        };
        let note = tuning.note_name().to_string();
        let (midi, strings, target) = (tuning.midi(), tuning.string_count(), tuning.note_target());
        let keep_in = if self.keep_recordings {
            self.recordings_root().map(|root| {
                crate::tuning::verification::recordings_folder(&root, &note, chrono::Local::now())
            })
        } else {
            None
        };
        self.verify_needle = needle_cents;
        self.verify_heard = None;
        self.tuned = false;
        self.report_kept = false;
        let raising = self
            .flow
            .as_ref()
            .is_some_and(|f| f.session().raise_cap.is_some());
        let tolerance = self.tolerance as f64;
        let chord = if raising {
            None
        } else {
            self.chords()
                .aim(midi, tolerance)
                .map(|a| (a.chords, a.shift))
        };
        let mut v = Verification::new(
            &note,
            midi,
            target as f64,
            strings,
            self.tolerance as f64,
            self.sample_rate,
            keep_in,
        );
        v.set_chord(chord);
        self.verification = Some(v);
        self.refresh_verify_panel();
    }

    /// Where this tuning file's recordings are kept: the data folder's
    /// `recordings/<file name>`.
    fn recordings_root(&self) -> Option<std::path::PathBuf> {
        let base = match &self.recordings_root {
            Some(root) => root.clone(),
            None => directories::ProjectDirs::from("", "", "pianito")?
                .data_dir()
                .join("recordings"),
        };
        let name: String = self
            .current_file
            .as_ref()
            .map_or("no tuning file".to_string(), |f| f.name.clone())
            .chars()
            .map(|c| {
                if c.is_alphanumeric() || " -_.".contains(c) {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        Some(base.join(name.trim()))
    }

    /// Keys while a note is verified.
    fn handle_verify_key(&mut self, key: KeyCode) {
        use crate::ui::screens::verify::Exit;
        #[derive(Clone, Copy, PartialEq)]
        enum At {
            Ready,
            Recording,
            Problem,
            Analyzing,
            Done,
            Failed,
        }
        let exit = self.verify_exit();
        let Some(v) = &mut self.verification else {
            return;
        };
        let at = match v.phase() {
            Phase::Ready => At::Ready,
            Phase::Recording => At::Recording,
            Phase::Problem(_) => At::Problem,
            Phase::Analyzing => At::Analyzing,
            Phase::Done(_) => At::Done,
            Phase::Failed(_) => At::Failed,
        };
        let now = Instant::now();
        let lower = match key {
            KeyCode::Char(c) => Some(c.to_ascii_lowercase()),
            _ => None,
        };
        let fixing = self.tuning.as_ref().is_some_and(TuningScreen::is_fix);
        match (at, key, lower) {
            // A verification opened with V (or after a fix) is a detour:
            // Esc closes it, back to the session's note.
            (_, KeyCode::Esc, _) if fixing => {
                self.recorder.stop();
                self.verification = None;
                self.end_fix();
            }
            // After the session's note: back to its last string.
            (_, KeyCode::Esc, _) => {
                self.recorder.stop();
                self.verification = None;
            }
            (At::Ready | At::Problem, KeyCode::Enter, _)
            | (At::Ready | At::Problem, _, Some(' ')) => v.start(&self.recorder, now),
            (At::Ready | At::Problem | At::Done | At::Failed, _, Some('b')) => {
                v.back(&self.recorder)
            }
            (At::Recording, _, Some('r')) => v.redo(&self.recorder),
            (At::Problem, _, Some('g')) => v.keep_anyway(),
            (At::Done | At::Failed, _, Some('v')) => v.restart(&self.recorder),
            // The session's note: done, with the report's value.
            (At::Done, _, Some('n')) if exit == Exit::SessionNote => {
                let Some(report) = v.report().cloned() else {
                    return;
                };
                if report.readings.is_empty() {
                    return;
                }
                self.verification = None;
                let cents = self.verify_needle;
                if fixing {
                    self.end_fix();
                }
                self.record_note(cents, Some(report));
            }
            // The session's note: tune it again, from its first string,
            // the report's compromise under the needle.
            (At::Done, KeyCode::Enter, _) if exit == Exit::SessionNote => {
                self.verification = None;
                if fixing {
                    self.end_fix();
                } else {
                    self.setup_current_note();
                }
            }
            // Another note: back to the session's...
            (At::Done, KeyCode::Enter, _) => {
                let report = v.report().cloned();
                self.verification = None;
                if let Some(report) = report {
                    self.keep_report_on_note(report);
                }
                self.end_fix();
            }
            // ...or fix it now, the report's compromise under the needle.
            (At::Done, _, Some('f')) if exit == Exit::OtherNote => {
                let midi = v.midi;
                let report = v.report().cloned();
                self.verification = None;
                if let Some(report) = report {
                    self.keep_report_on_note(report);
                }
                self.start_fix(midi, false);
            }
            _ => {}
        }
        self.refresh_verify_panel();
    }

    /// Keys on the "tuned" screen, after a note's last string: verify it,
    /// or go on (the session's note: [N]; a fix: [Enter] back to the
    /// session), or back to its strings.
    fn handle_tuned_key(&mut self, key: KeyCode) {
        let fixing = self.tuning.as_ref().is_some_and(TuningScreen::is_fix);
        let lower = match key {
            KeyCode::Char(c) => Some(c.to_ascii_lowercase()),
            _ => None,
        };
        match (key, lower) {
            (_, Some('v')) => {
                self.tuned = false;
                let cents = self.verify_needle;
                self.start_verification(cents);
            }
            (_, Some('n')) if !fixing => {
                self.tuned = false;
                let cents = self.verify_needle;
                self.record_note(cents, None);
            }
            (KeyCode::Enter | KeyCode::Esc, _) if fixing => {
                self.tuned = false;
                self.end_fix();
            }
            (KeyCode::Esc, _) | (_, Some('b')) => self.tuned = false,
            _ => {}
        }
        self.refresh_verify_panel();
    }

    /// F during a session: open the "Fix a note" form.
    fn open_fix_form(&mut self) {
        let Some(flow) = &self.flow else {
            return;
        };
        if flow.is_finished() {
            return;
        }
        let back_to = flow.current_note_index() + 1;
        self.fix_form = Some(FixNoteForm::new(back_to, flow.session().raise_cap));
    }

    fn handle_fix_form_key(&mut self, key: KeyCode) {
        let Some(form) = &mut self.fix_form else {
            return;
        };
        match form.handle_key(key) {
            FixNoteAction::None => {}
            FixNoteAction::Cancel => self.fix_form = None,
            FixNoteAction::Fix { midi, ignore_cap } => {
                self.fix_form = None;
                self.start_fix(midi, ignore_cap);
            }
            FixNoteAction::Verify { midi } => {
                self.fix_form = None;
                self.start_fix(midi, false);
                if let Some(tuning) = &mut self.tuning {
                    if tuning.is_fix() {
                        tuning.set_fix_verify();
                        self.start_verification(0.0);
                    }
                }
            }
        }
    }

    /// Where the open tuning file's Check Piano tour is kept (shared with
    /// `enregistre-piano`).
    fn tour_path(&self) -> Option<std::path::PathBuf> {
        let (store, file) = (self.store.as_ref()?, self.current_file.as_ref()?);
        Some(store.dir().join("tours").join(file.file_name()))
    }

    /// Check Piano: resume the tour under way on every key, or start one.
    fn start_checkup(&mut self) {
        use crate::tuning::tour::Tour;
        self.temperament = Temperament::with_a4(self.configured_a4);
        let tour = self
            .tour_path()
            .and_then(|p| Tour::load(&p))
            .filter(|t| !t.is_finished() && t.notes.len() == 88)
            .unwrap_or_else(|| Tour::new(21, 108));
        self.tour = Some(tour);
        self.state = AppState::Checkup;
        self.next_tour_note();
    }

    /// Verify the tour's next key (none left: the summary).
    fn next_tour_note(&mut self) {
        self.recorder.stop();
        self.verification = None;
        self.report_kept = false;
        self.verify_heard = None;
        let Some(midi) = self.tour.as_ref().and_then(|t| t.next()) else {
            self.refresh_checkup_panel();
            return;
        };
        let note = crate::tuning::chord::note_name(midi);
        let keep_in = if self.keep_recordings {
            self.recordings_root().map(|root| {
                crate::tuning::verification::recordings_folder(&root, &note, chrono::Local::now())
            })
        } else {
            None
        };
        let tolerance = self.tolerance as f64;
        let chord = self.chords().aim(midi, tolerance).map(|a| (a.chords, a.shift));
        let mut v = Verification::new(
            &note,
            midi,
            self.target_for_midi(midi) as f64,
            self.stringing.strings(midi),
            tolerance,
            self.sample_rate,
            keep_in,
        );
        v.set_chord(chord);
        self.verification = Some(v);
        self.refresh_checkup_panel();
    }

    fn save_tour(&mut self) {
        let (Some(tour), Some(path)) = (&self.tour, self.tour_path()) else {
            return;
        };
        if let Err(e) = tour.save(&path) {
            self.status.upsert(
                StatusId::SaveError,
                format!("Check Piano not saved: {}", e),
                Severity::Warning,
                None,
                Instant::now(),
            );
        }
    }

    fn refresh_checkup_panel(&mut self) {
        use crate::ui::screens::verify::{panel, Exit, Heard};
        let Some(tour) = &self.tour else {
            self.tour_panel = None;
            return;
        };
        self.tour_panel = Some(match &self.verification {
            None => crate::ui::screens::checkup::summary(tour),
            Some(v) => {
                let heard = self
                    .verify_heard
                    .filter(|h| h.2.elapsed() < HEARD_FOR)
                    .map(|(cents, confidence, _)| Heard { cents, confidence });
                let mut p = panel(v, &self.recorder, heard, Exit::Tour);
                let first = v.current().is_some_and(|(_, i, _)| i == 1);
                if first && matches!(v.phase(), Phase::Ready) {
                    p.help = "[Space] Record  [S] Skip this note  [Esc] Stop (resumes later)"
                        .to_string();
                }
                p
            }
        });
    }

    /// Keys in Check Piano.
    fn handle_checkup_key(&mut self, key: KeyCode) {
        let lower = match key {
            KeyCode::Char(c) => Some(c.to_ascii_lowercase()),
            _ => None,
        };
        // Stop, the tour kept: Check Piano resumes it.
        if key == KeyCode::Esc || lower == Some('q') {
            let finished = self.verification.is_none();
            self.recorder.stop();
            self.save_tour();
            self.verification = None;
            self.tour = None;
            self.tour_panel = None;
            if lower == Some('q') {
                self.quit();
                return;
            }
            self.state = AppState::ModeSelect;
            if !finished {
                self.status.upsert(
                    StatusId::ResumeWarning,
                    "Check Piano saved: pick it again to resume",
                    Severity::Info,
                    Some(Duration::from_secs(10)),
                    Instant::now(),
                );
            }
            return;
        }
        let Some(v) = &mut self.verification else {
            // The summary.
            if key == KeyCode::Enter {
                self.tour = None;
                self.tour_panel = None;
                self.state = AppState::ModeSelect;
            }
            return;
        };
        let now = Instant::now();
        let first = v.current().is_some_and(|(_, i, _)| i == 1);
        match (v.phase(), key, lower) {
            (Phase::Ready, _, Some('s')) if first => {
                let midi = v.midi;
                if let Some(t) = &mut self.tour {
                    t.skip(midi);
                }
                self.save_tour();
                self.next_tour_note();
                return;
            }
            (Phase::Ready | Phase::Problem(_), KeyCode::Enter, _)
            | (Phase::Ready | Phase::Problem(_), _, Some(' ')) => v.start(&self.recorder, now),
            (Phase::Ready | Phase::Problem(_) | Phase::Done(_) | Phase::Failed(_), _, Some('b')) => {
                v.back(&self.recorder)
            }
            (Phase::Recording, _, Some('r')) => v.redo(&self.recorder),
            (Phase::Problem(_), _, Some('g')) => v.keep_anyway(),
            (Phase::Done(_) | Phase::Failed(_), _, Some('v')) => v.restart(&self.recorder),
            (Phase::Done(report), KeyCode::Enter, _) | (Phase::Done(report), _, Some('n')) => {
                let report = (**report).clone();
                if let Some(t) = &mut self.tour {
                    t.keep(&report);
                }
                self.save_tour();
                self.next_tour_note();
                return;
            }
            _ => {}
        }
        self.refresh_checkup_panel();
    }

    /// C during a session: open "Record a chord", the major triad on the
    /// note on screen to start with.
    fn open_chord_form(&mut self) {
        if self.flow.as_ref().is_none_or(|f| f.is_finished()) {
            return;
        }
        let midi = self.tuning.as_ref().map_or(48, TuningScreen::midi);
        self.chord_form = Some(ChordForm::new(midi));
    }

    fn handle_chord_form_key(&mut self, key: KeyCode) {
        let Some(form) = &mut self.chord_form else {
            return;
        };
        match form.handle_key(key) {
            ChordFormAction::None => {}
            ChordFormAction::Cancel => self.chord_form = None,
            ChordFormAction::Record(chord) => {
                self.chord_form = None;
                self.start_chord(chord);
            }
        }
    }

    /// Start recording `chord`, its notes' targets the session's.
    fn start_chord(&mut self, chord: crate::tuning::chord::Chord) {
        let targets = chord
            .midis
            .iter()
            .map(|&m| (m, self.target_for_midi(m) as f64))
            .collect();
        let keep_in = if self.keep_recordings {
            self.recordings_root().map(|root| {
                crate::tuning::verification::recordings_folder(
                    &root,
                    &chord.name(),
                    chrono::Local::now(),
                )
            })
        } else {
            None
        };
        let file = self
            .current_file
            .as_ref()
            .map(|f| (f.name.clone(), f.settings.a4));
        self.recorder.stop();
        self.chord_kept = false;
        self.chord_recording = Some(crate::tuning::chord_session::ChordRecording::new(
            chord,
            targets,
            self.sample_rate,
            keep_in,
            file,
        ));
        self.refresh_verify_panel();
    }

    /// Keys while a chord is recorded.
    fn handle_chord_key(&mut self, key: KeyCode) {
        use crate::tuning::chord_advice::ChordAdvice;
        use crate::tuning::chord_session::ChordPhase;
        let Some(c) = &mut self.chord_recording else {
            return;
        };
        let lower = match key {
            KeyCode::Char(ch) => Some(ch.to_ascii_lowercase()),
            _ => None,
        };
        let now = Instant::now();
        let (ready, recording, problem, done, failed) = match c.phase() {
            ChordPhase::Ready => (true, false, false, false, false),
            ChordPhase::Recording => (false, true, false, false, false),
            ChordPhase::Problem(_) => (false, false, true, false, false),
            ChordPhase::Analyzing => (false, false, false, false, false),
            ChordPhase::Done(_) => (false, false, false, true, false),
            ChordPhase::Failed(_) => (false, false, false, false, true),
        };
        let name = c.result().map(|k| k.chord.clone());
        match (key, lower) {
            (KeyCode::Esc, _) => {
                self.recorder.stop();
                self.chord_recording = None;
            }
            (KeyCode::Enter, _) if done => {
                self.chord_recording = None;
            }
            (KeyCode::Enter, _) | (_, Some(' ')) if ready || problem => c.start(&self.recorder, now),
            (_, Some('b')) if ready || problem || done || failed => c.back(&self.recorder),
            (_, Some('r')) if recording => c.redo(&self.recorder),
            (_, Some('g')) if problem => c.keep_anyway(),
            (_, Some('c')) if done || failed => c.restart(&self.recorder),
            (_, Some('f')) | (_, Some('d')) if done => {
                let tolerance = self.tolerance as f64;
                let advice =
                    name.and_then(|n| self.chords().advice_for_chord(&n, tolerance));
                match (lower, advice) {
                    (Some('f'), Some(ChordAdvice::Aim { midi, .. })) => {
                        self.chord_recording = None;
                        self.start_fix(midi, false);
                    }
                    (Some('d'), Some(ChordAdvice::Undecided { deciding, .. }))
                        if !deciding.is_empty() =>
                    {
                        let chord = crate::tuning::chord::Chord {
                            midis: deciding[0].to_vec(),
                        };
                        self.start_chord(chord);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
        if self.chord_recording.is_none() {
            if let Some(tuning) = &mut self.tuning {
                tuning.set_panel(None);
            }
            // The chord's aim, if any, under the needle now.
            self.show_stored_advice();
        }
        self.refresh_verify_panel();
    }

    /// Where the open tuning file's chords are kept.
    fn chords_path(&self) -> Option<std::path::PathBuf> {
        let (store, file) = (self.store.as_ref()?, self.current_file.as_ref()?);
        Some(store.dir().join("chords").join(file.file_name()))
    }

    /// The open tuning file's chords, read again when another file is
    /// open.
    fn chords(&mut self) -> &crate::tuning::chord_advice::ChordStore {
        let id = self.current_file.as_ref().map(|f| f.id.clone());
        if id != self.chords_of {
            self.chords = match self.chords_path() {
                Some(path) => crate::tuning::chord_advice::ChordStore::load(&path),
                None => Default::default(),
            };
            self.chords_of = id;
        }
        &self.chords
    }

    /// A chord's analysis, once there: kept with the tuning file's chords.
    fn keep_chord(&mut self) {
        let Some(kept) = self
            .chord_recording
            .as_ref()
            .and_then(|c| c.result())
            .cloned()
        else {
            self.chord_kept = false;
            return;
        };
        if self.chord_kept {
            return;
        }
        self.chord_kept = true;
        self.chords();
        self.chords.keep(kept);
        if let Some(path) = self.chords_path() {
            if let Err(e) = self.chords.save(&path) {
                self.status.upsert(
                    StatusId::SaveError,
                    format!("Chord not kept: {}", e),
                    Severity::Warning,
                    None,
                    Instant::now(),
                );
            }
        }
    }

    /// V during a session: open "Verify note" on the note just tuned (or
    /// the session's note before any), to pick any other.
    fn open_verify_form(&mut self) {
        let Some(flow) = &self.flow else {
            return;
        };
        if flow.is_finished() {
            return;
        }
        let midi = flow
            .session()
            .completed_notes
            .last()
            .map(|n| n.midi)
            .filter(|m| *m >= 21)
            .or_else(|| flow.current_note().map(|n| n.midi))
            .unwrap_or(69);
        let back_to = flow.current_note_index() + 1;
        self.fix_form = Some(FixNoteForm::verify(back_to, midi));
    }

    /// Retune `midi`, any note, all its strings, to this session's target
    /// for it, then come back to the session's note: the session's order,
    /// position and completed notes are left as they are. In a pitch-raise
    /// session the target is capped from the profile's reading (the note
    /// is already tuned or close: reading a start pitch again would raise
    /// it once more), unless `ignore_cap`.
    fn start_fix(&mut self, midi: u8, ignore_cap: bool) {
        let Some(flow) = &self.flow else {
            return;
        };
        let Some(note) = crate::tuning::notes::Note::from_midi(midi) else {
            return;
        };
        let final_target = flow.target_for_midi(midi);
        let cap = flow.session().raise_cap.filter(|_| !ignore_cap);
        let measured = self
            .profile
            .as_ref()
            .and_then(|p| p.notes.get(midi as usize - 21)?.as_ref())
            .map(|n| n.frequency)
            .filter(|f| *f > 0.0);
        let target = match (cap, measured) {
            (Some(cap), Some(f)) => final_target.min(f * 2f32.powf(cap / 1200.0)),
            _ => final_target,
        };
        let Some(current) = flow.current_note() else {
            return;
        };
        let mut tuning = TuningScreen::new(
            note.display_name(),
            current.note_index,
            current.total_notes,
            target,
            self.stringing.strings(midi),
            midi,
        );
        tuning.set_completed_notes(current.completed_chromatic_indices);
        tuning.set_tolerance(self.tolerance);
        tuning.set_fix(current.note_index + 1);
        tuning.set_mode_label(self.title_label(flow.session().mode));
        tuning.set_unison(self.unison);
        self.tuning = Some(tuning);
        self.show_stored_advice();
        self.out_of_tolerance_confirmed = false;
        self.status.clear(StatusId::OutOfTolerance);
        if let Some(flow) = &mut self.flow {
            flow.rearm_beep_latch();
        }
    }

    /// End a "Fix a note" detour: back to the session's note, afresh.
    fn end_fix(&mut self) {
        self.out_of_tolerance_confirmed = false;
        self.status.clear(StatusId::OutOfTolerance);
        if let Some(flow) = &mut self.flow {
            flow.rearm_beep_latch();
        }
        self.setup_current_note();
    }

    /// Toggle piano progress display.
    fn toggle_piano_progress(&mut self) {
        if let Some(tuning) = &mut self.tuning {
            tuning.toggle_piano_progress();
        }
    }

    fn handle_complete_key(&mut self, key: KeyCode) {
        match key {
            KeyCode::Enter | KeyCode::Esc => {
                // Back to the menu
                self.reset();
            }
            KeyCode::Char('q') | KeyCode::Char('Q') => {
                self.quit();
            }
            _ => {}
        }
    }

    /// Start a new tuning session based on selected mode.
    fn start_session(&mut self) {
        let selected = self.mode_select.selected();

        // Worst Notes First is ordered by the profile: without one there
        // is nothing to order by.
        if selected == SelectedMode::WorstFirst && self.profile.is_none() {
            self.status.upsert(
                StatusId::StretchUnavailable,
                "Worst Notes First needs a profile: run Profile Piano first",
                Severity::Warning,
                Some(Duration::from_secs(10)),
                Instant::now(),
            );
            return;
        }

        // Profiling makes the profile the curve needs; the other modes
        // would tune right away, so check first (before calibrating).
        if selected != SelectedMode::Profile && self.refuse_tuning_without_curve() {
            return;
        }

        // Notes far below their targets: offer a pitch raise first.
        if matches!(
            selected,
            SelectedMode::WorstFirst | SelectedMode::ConcertPitch
        ) {
            if let Some(screen) = self.raise_plan_screen() {
                self.raise_plan = Some((screen, selected));
                self.state = AppState::RaisePlan;
                return;
            }
        }
        self.begin_session(selected);
    }

    /// The pitch-raise screen, if the loaded profile has a note more than
    /// the pitch-raise cap below its final target (at the configured A4).
    fn raise_plan_screen(&self) -> Option<RaisePlanScreen> {
        let profile = self.profile.as_ref()?;
        let temperament = Temperament::with_a4(self.configured_a4);
        let target = |midi: u8| {
            let base = temperament.frequency(midi);
            match &self.stretch {
                Some(curve) => curve.apply(base, midi),
                None => base,
            }
        };
        let impact = PitchAdvice::new(profile, self.configured_a4, target)
            .impact(self.configured_a4, self.raise_cap);
        RaisePlanScreen::needed(&impact, self.raise_cap).then(|| {
            RaisePlanScreen::new(
                impact,
                self.days_since_last_raise(),
                self.raise_cap,
                self.raise_wait_days,
            )
        })
    }

    /// Days since the open tuning file's last pitch-raise session.
    fn days_since_last_raise(&self) -> Option<i64> {
        let id = self.current_file.as_ref()?.id.clone();
        self.saved_sessions()
            .iter()
            .filter(|s| s.raise_cap.is_some() && s.tuning_file_id.as_deref() == Some(&id))
            .map(|s| s.updated_at)
            .max()
            .map(|last| (chrono::Utc::now() - last).num_days())
    }

    /// Key on the pitch-raise screen.
    fn handle_raise_plan_key(&mut self, key: KeyCode) {
        let Some((screen, mode)) = &mut self.raise_plan else {
            self.state = AppState::ModeSelect;
            return;
        };
        let mode = *mode;
        match screen.handle_key(key) {
            RaiseChoice::None => {}
            RaiseChoice::Back => {
                self.raise_plan = None;
                self.state = AppState::ModeSelect;
            }
            RaiseChoice::Full => {
                self.raise_plan = None;
                self.begin_session(mode);
            }
            RaiseChoice::Raise => {
                self.raise_plan = None;
                self.next_raise_cap = Some(self.raise_cap);
                self.begin_session(mode);
                self.next_raise_cap = None;
            }
        }
    }

    /// Start `selected` (its checks done).
    fn begin_session(&mut self, selected: SelectedMode) {
        match selected {
            SelectedMode::QuickTune => {
                self.state = AppState::Calibration;
                self.calibration.reset();
            }
            SelectedMode::ConcertPitch => {
                self.temperament = Temperament::with_a4(self.configured_a4);
                self.start_tuning(TuningMode::Concert, TuningOrder::new());
            }
            SelectedMode::Profile => {
                self.start_profiling();
            }
            SelectedMode::Check => self.start_checkup(),
            SelectedMode::WorstFirst => {
                self.temperament = Temperament::with_a4(self.configured_a4);
                let tuning_order = match &self.profile {
                    Some(profile) => self.profile_order(profile, self.touch_up),
                    None => return,
                };
                if tuning_order.is_empty() {
                    self.status.upsert(
                        StatusId::ResumeWarning,
                        format!(
                            "Every note is within {} c of its target: nothing to touch up (set the threshold in Options, O)",
                            trim_cents(self.touch_up)
                        ),
                        Severity::Info,
                        Some(Duration::from_secs(10)),
                        Instant::now(),
                    );
                    return;
                }
                let count = tuning_order.len();
                self.start_tuning(TuningMode::Profile, tuning_order);
                if let Some(flow) = &mut self.flow {
                    flow.session_mut().touch_up = (self.touch_up > 0.0).then_some(self.touch_up);
                }
                if self.touch_up > 0.0 {
                    self.status.upsert(
                        StatusId::ResumeWarning,
                        format!(
                            "Worst Notes First: {} notes beyond {} c of their target, farthest first",
                            count,
                            trim_cents(self.touch_up)
                        ),
                        Severity::Info,
                        Some(Duration::from_secs(10)),
                        Instant::now(),
                    );
                }
            }
        }
    }

    /// Start the profiling phase.
    fn start_profiling(&mut self) {
        self.temperament = Temperament::with_a4(self.configured_a4);
        let mut profiling = ProfilingScreen::new();
        profiling.set_tolerance(self.tolerance);
        profiling.set_stringing(self.stringing);
        profiling.set_a4_reference(self.configured_a4);
        // The targets a stretch fitted from this very profile will give
        // don't exist yet: show the readings only, not the Railsback
        // stand-in (which the detection still aims at, out of sight).
        profiling.set_show_target(!self.targets_wait_for_profile());
        // First the pitch check (A4, A2, A5): the piano's general pitch,
        // around which every key is then searched.
        profiling.start_pitch_check();
        // Saved (and autosaved) in the open tuning file's folder, under its
        // default name; the name can be changed at the end.
        if let Some(dir) = self.profiles_folder() {
            let name = profiling.profile().default_name();
            profiling.set_profile_path(PianoProfile::free_path(&dir, &name));
        }
        self.profiling = Some(profiling);
        self.state = AppState::Profiling;
        self.sync_profiling_target();
    }

    /// Handle key press in profiling state.
    fn handle_profiling_key(&mut self, key: KeyCode) {
        match key {
            KeyCode::Char(' ') => {
                // Confirm current note (no-op without a pitch reading)
                let before = self
                    .profiling
                    .as_ref()
                    .map(ProfilingScreen::current_note_idx);
                let was_checking = self
                    .profiling
                    .as_ref()
                    .is_some_and(ProfilingScreen::is_checking_pitch);
                let complete = match &mut self.profiling {
                    Some(profiling) => profiling.confirm_note(),
                    None => return,
                };
                self.announce_pitch_check(was_checking);
                if complete {
                    self.finish_profiling();
                    return;
                }
                // Autosave the partial profile (issue #87), but only when a
                // measurement was actually recorded: a silent confirm leaves
                // the profile unchanged.
                let advanced = self
                    .profiling
                    .as_ref()
                    .map(ProfilingScreen::current_note_idx)
                    != before;
                if advanced {
                    self.autosave_profile();
                }
                self.sync_profiling_target();
            }
            KeyCode::Char('b') | KeyCode::Char('B') => {
                // Go back to previous note
                if let Some(profiling) = &mut self.profiling {
                    profiling.go_back();
                }
                self.sync_profiling_target();
            }
            KeyCode::Char('s') | KeyCode::Char('S') => {
                // Skip current note
                let was_checking = self
                    .profiling
                    .as_ref()
                    .is_some_and(ProfilingScreen::is_checking_pitch);
                let complete = match &mut self.profiling {
                    Some(profiling) => profiling.skip_note(),
                    None => return,
                };
                self.announce_pitch_check(was_checking);
                if complete {
                    self.finish_profiling();
                    return;
                }
                // Issue #87: a skip is progress too - what was measured so
                // far must survive a mid-keyboard quit.
                self.autosave_profile();
                self.sync_profiling_target();
            }
            KeyCode::Esc => {
                // Back to the menu. What was measured so far is already
                // autosaved in the profiles folder, but not loaded nor
                // linked to the tuning file: an unfinished profile.
                let measured = self
                    .profiling
                    .as_ref()
                    .map(|p| p.profile().progress().0)
                    .unwrap_or(0);
                self.reset();
                if measured > 0 {
                    self.status.upsert(
                        StatusId::ResumeWarning,
                        format!(
                            "Profiling stopped ({}/88 notes kept): Resume profiling continues it",
                            measured
                        ),
                        Severity::Info,
                        Some(Duration::from_secs(10)),
                        Instant::now(),
                    );
                }
            }
            KeyCode::Char('q') | KeyCode::Char('Q') => {
                self.quit();
            }
            _ => {}
        }
    }

    /// Entry preselected in the menu: Profile Piano while no profile is
    /// loaded (the work starts there), else the configured default mode.
    fn menu_default(&self) -> SelectedMode {
        if self.profile.is_none() {
            SelectedMode::Profile
        } else {
            self.default_mode
        }
    }

    /// When the pitch check has just ended: say what it found.
    fn announce_pitch_check(&mut self, was_checking: bool) {
        let Some(profiling) = &self.profiling else {
            return;
        };
        if !was_checking || profiling.is_checking_pitch() {
            return;
        }
        let offsets = profiling.check_offsets();
        let message = if offsets.is_empty() {
            "Pitch check skipped: keys are searched around their targets".to_string()
        } else {
            let parts: Vec<String> = offsets
                .iter()
                .map(|&(m, c)| format!("{} {:+.0} c", crate::tuning::pitch_advice::note_name(m), c))
                .collect();
            format!(
                "General pitch: {}. Keys are searched around it",
                parts.join(", ")
            )
        };
        self.status.upsert(
            StatusId::ResumeWarning,
            message,
            Severity::Info,
            Some(Duration::from_secs(10)),
            Instant::now(),
        );
    }

    /// Whether the final targets need the profile being made: a stretch
    /// fitted from a profile, none loaded, and no target curve file.
    fn targets_wait_for_profile(&self) -> bool {
        self.custom_curve.is_none() && self.stretch_mode.needs_profile() && self.profile.is_none()
    }

    /// Key in the A4, targets and name screen: `Ctrl+S` uses the values
    /// (saved in the open tuning file), `Esc` changes nothing; either way,
    /// back to the menu (after a profiling, with Worst Notes First
    /// selected).
    fn handle_a4_advice_key(&mut self, key: KeyEvent) {
        let Some(screen) = &mut self.a4_advice else {
            self.state = AppState::ModeSelect;
            return;
        };
        let review = screen.is_review();
        let action = screen.handle_key(key);
        let message = match action {
            A4AdviceAction::None => return,
            A4AdviceAction::Keep if review => "Profile review: nothing changed".to_string(),
            A4AdviceAction::Keep => format!(
                "A4 kept at {:.1} Hz. Worst Notes First tunes from the new profile",
                self.configured_a4
            ),
            A4AdviceAction::Use { a4, name, targets } => {
                if let Err(e) = self.rename_loaded_profile(&name) {
                    if let Some(screen) = &mut self.a4_advice {
                        screen.set_error(e);
                    }
                    return;
                }
                self.set_configured_a4(a4);
                if let Some(choice) = targets {
                    self.apply_target_choice(choice);
                }
                format!(
                    "A4 {:.1} Hz, targets {}, profile \"{}\". Worst Notes First tunes from it",
                    a4,
                    self.targets_badge().0.last().cloned().unwrap_or_default(),
                    name
                )
            }
        };
        self.a4_advice = None;
        self.state = AppState::ModeSelect;
        if !review {
            self.mode_select.select(SelectedMode::WorstFirst);
        }
        self.sync_menu_profile();
        self.status.upsert(
            StatusId::ResumeWarning,
            message,
            Severity::Info,
            Some(Duration::from_secs(10)),
            Instant::now(),
        );
    }

    /// Use `choice` for the targets from now on, and save it in the open
    /// tuning file: a stretch mode turns the file's curve off (kept), the
    /// curve turns it back on.
    fn apply_target_choice(&mut self, choice: TargetChoice) {
        match choice {
            TargetChoice::Curve => {
                let stored = self.stored_curve().cloned();
                if let Some(stored) = stored {
                    match stored.curve() {
                        Ok(curve) => {
                            self.custom_curve = Some(curve);
                            self.target_curve_path = Some(std::path::PathBuf::from(&stored.source));
                        }
                        Err(_) => return,
                    }
                    if let Some(file) = &mut self.current_file {
                        if let Some(c) = &mut file.settings.target_curve {
                            c.enabled = true;
                        }
                    }
                }
                // (Without a file, `custom_curve` is the curve offered.)
                self.recompute_stretch();
            }
            TargetChoice::Stretch(mode) => {
                self.custom_curve = None;
                self.target_curve_path = None;
                if let Some(file) = &mut self.current_file {
                    file.settings.stretch = mode;
                    if let Some(c) = &mut file.settings.target_curve {
                        c.enabled = false;
                    }
                }
                self.set_stretch_mode(mode);
            }
        }
        self.status.clear(StatusId::TargetCurve);
        self.save_current_file();
    }

    /// The choices of targets for `profile`, each with what it gives at
    /// the configured A4, and the index of the one in use.
    fn target_options(&self, profile: &PianoProfile) -> (Vec<TargetOption>, usize) {
        let temperament = Temperament::with_a4(self.configured_a4);
        let make = |curve: Option<&StretchCurve>| {
            let advice = PitchAdvice::new(profile, self.configured_a4, |midi| {
                let base = temperament.frequency(midi);
                curve.map_or(base, |c| c.apply(base, midi))
            });
            let offsets = (21..=108u8)
                .map(|m| curve.map_or(0.0, |c| c.offset_cents(m)))
                .collect();
            (advice, Some(offsets))
        };
        let modes: [(StretchMode, &str); 5] = [
            (
                StretchMode::Register,
                "From this profile: octaves 8:4 (bass), 4:2 (middle), 2:1 (treble).",
            ),
            (
                StretchMode::Wide,
                "From this profile, wider: octaves 8:4 up to the tenor, 2:1 above.",
            ),
            (
                StretchMode::Profile,
                "From this profile: beatless 2:1 octaves from its inharmonicity.",
            ),
            (
                StretchMode::Railsback,
                "Built-in curve, the same for every piano.",
            ),
            (StretchMode::Off, "Equal temperament, no stretch."),
        ];
        let mut options: Vec<TargetOption> = modes
            .into_iter()
            .map(|(mode, about)| {
                let curve = match mode {
                    StretchMode::Register => StretchCurve::from_profile_register(profile).map(Some),
                    StretchMode::Wide => StretchCurve::from_profile_wide(profile).map(Some),
                    StretchMode::Profile => StretchCurve::from_profile(profile).map(Some),
                    other => Ok(other.resolve(None)),
                };
                TargetOption {
                    choice: Some(TargetChoice::Stretch(mode)),
                    label: format!("{:?}", mode).to_lowercase(),
                    about: about.to_string(),
                    fit: curve.map(|c| make(c.as_ref())).map_err(|e| e.to_string()),
                }
            })
            .collect();
        let stored = match self.stored_curve() {
            Some(stored) => Some((
                stored.source_name(),
                stored.curve().map_err(|e| e.to_string()),
            )),
            None => self.custom_curve.as_ref().map(|c| {
                (
                    self.target_curve_path
                        .as_ref()
                        .and_then(|p| p.file_name())
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or_else(|| "file".to_string()),
                    Ok(c.clone()),
                )
            }),
        };
        if let Some((name, curve)) = stored {
            options.push(TargetOption {
                choice: Some(TargetChoice::Curve),
                label: format!("curve {}", name),
                about: "Its targets as written, whatever the stretch mode.".to_string(),
                fit: curve.map(|c| make(Some(&c))),
            });
        }
        let selected = if self.custom_curve.is_some() {
            options.len() - 1
        } else {
            options
                .iter()
                .position(|o| o.choice == Some(TargetChoice::Stretch(self.stretch_mode)))
                .unwrap_or(0)
        };
        (options, selected)
    }

    /// The A4, targets and name screen for the loaded profile.
    fn advice_screen(&self, profile: &PianoProfile) -> A4AdviceScreen {
        let measured = profile.notes.iter().filter(|n| n.is_some()).count();
        let name = profile.name().unwrap_or_else(|| profile.default_name());
        let (options, selected) = self.target_options(profile);
        let temperament = Temperament::with_a4(self.configured_a4);
        let advice = PitchAdvice::new(profile, self.configured_a4, |midi| {
            let base = temperament.frequency(midi);
            self.stretch.as_ref().map_or(base, |c| c.apply(base, midi))
        });
        A4AdviceScreen::new(advice, measured, &name)
            .with_targets(options, selected)
            .with_raise_cap(self.raise_cap)
            .with_touch_up(self.touch_up)
    }

    /// The menu's profile entries follow the loaded profile.
    fn sync_menu_profile(&mut self) {
        self.mode_select.set_has_profile(self.profile.is_some());
        self.mode_select.set_review_profile(
            self.profile
                .as_ref()
                .map(|p| p.name().unwrap_or_else(|| p.default_name())),
        );
    }

    /// Review profile (menu): the A4, targets and name screen again, for
    /// the loaded profile.
    fn open_profile_review(&mut self) {
        let Some(profile) = &self.profile else {
            return;
        };
        let tuning_in_progress = self.mode_select.has_resume();
        let screen = self.advice_screen(profile).for_review(tuning_in_progress);
        self.a4_advice = Some(screen);
        self.state = AppState::A4Advice;
    }

    /// Folder for the profiles of the open tuning file (the profiles
    /// folder itself without one).
    fn profiles_folder(&self) -> Option<std::path::PathBuf> {
        let root = self.profiles_root()?;
        Some(match &self.current_file {
            Some(file) => PianoProfile::dir_for_tuning_file_in(&root, &file.file_name()),
            None => root,
        })
    }

    /// The profiles folder (in tests: only the one a test sets, never the
    /// user's).
    fn profiles_root(&self) -> Option<std::path::PathBuf> {
        #[cfg(test)]
        {
            self.profiles_root.clone()
        }
        #[cfg(not(test))]
        {
            PianoProfile::profiles_dir()
        }
    }

    /// Rename the profile file at `old` to `name` (same folder). Returns
    /// the new path. Fails, changing nothing, if that name is taken.
    fn rename_profile_file(
        old: &std::path::Path,
        name: &str,
    ) -> Result<std::path::PathBuf, String> {
        let name = crate::tuning::profile::validate_profile_name(name)?;
        let dir = old.parent().ok_or("profile without a folder")?;
        let new = dir.join(format!("{}.json", name));
        if new == old {
            return Ok(new);
        }
        if new.exists() {
            return Err(format!("A profile named \"{}\" already exists", name));
        }
        if old.exists() {
            std::fs::rename(old, &new).map_err(|e| format!("Can't rename the profile: {}", e))?;
        } else if !cfg!(test) {
            // (Tests don't write the profiles they make.)
            return Err(format!(
                "Can't rename the profile: {} not found",
                old.display()
            ));
        }
        Ok(new)
    }

    /// Delete a profile's file (from the settings form). The link, if it
    /// is `settings`'s, goes; a loaded copy is unloaded.
    fn delete_profile_file(
        &mut self,
        reference: &crate::tuning::tuning_file::ProfileRef,
        settings: &mut crate::tuning::tuning_file::TuningSettings,
    ) {
        let path = std::path::PathBuf::from(&reference.path);
        if let Err(e) = std::fs::remove_file(&path) {
            if path.exists() || !cfg!(test) {
                self.status.upsert(
                    StatusId::SaveError,
                    format!("Can't delete the profile: {}", e),
                    Severity::Warning,
                    Some(Duration::from_secs(10)),
                    Instant::now(),
                );
                return;
            }
        }
        if settings
            .profile
            .as_ref()
            .is_some_and(|l| l.id == reference.id)
        {
            settings.profile = None;
        }
        if self.profile.as_ref().is_some_and(|p| p.id == reference.id) {
            self.profile = None;
        }
        self.status.upsert(
            StatusId::ResumeWarning,
            format!(
                "Profile \"{}\" deleted",
                path.file_stem().unwrap_or_default().to_string_lossy()
            ),
            Severity::Info,
            Some(Duration::from_secs(5)),
            Instant::now(),
        );
    }

    /// After a profile file moved from `old` to `new`: every reference to
    /// it (loaded profile, open tuning file's link) follows.
    fn profile_moved(&mut self, old: &std::path::Path, new: &std::path::Path) {
        for profile in [&mut self.profile, &mut self.cli_profile]
            .into_iter()
            .flatten()
        {
            if profile.path.as_deref() == Some(old) {
                profile.path = Some(new.to_path_buf());
            }
        }
        if self.profile_path.as_deref() == Some(old) {
            self.profile_path = Some(new.to_path_buf());
        }
        let old_text = old.display().to_string();
        let mut changed = false;
        if let Some(file) = &mut self.current_file {
            if let Some(link) = &mut file.settings.profile {
                if link.path == old_text {
                    link.path = new.display().to_string();
                    changed = true;
                }
            }
        }
        if changed {
            self.save_current_file();
        }
    }

    /// Rename the loaded profile (the one just made) to `name`.
    fn rename_loaded_profile(&mut self, name: &str) -> Result<(), String> {
        let Some(old) = self.profile.as_ref().and_then(|p| p.path.clone()) else {
            return Ok(());
        };
        let new = Self::rename_profile_file(&old, name)?;
        if new != old {
            self.profile_moved(&old, &new);
        }
        Ok(())
    }

    /// Use `a4` from now on, and save it in the open tuning file.
    fn set_configured_a4(&mut self, a4: f32) {
        self.configured_a4 = a4;
        self.temperament = Temperament::with_a4(a4);
        self.mode_select.set_a4(a4);
        if let Some(file) = &mut self.current_file {
            file.settings.a4 = a4;
            self.save_current_file();
        }
    }

    /// Write the in-progress partial profile to disk (issue #87) so quitting
    /// mid-keyboard keeps every measurement taken so far; the note's `None`
    /// holes are simply keys not visited yet. Failures are parked in
    /// `save_error` for the status line, like `finish_profiling`'s.
    fn autosave_profile(&mut self) {
        // NOTE: unit tests drive the profiling screen in-memory; don't write
        // to the user's real data dir from the test suite (same guard as
        // `autosave_session`).
        if cfg!(test) {
            return;
        }
        let result = match &self.profiling {
            Some(profiling) => profiling.profile().save(),
            None => return,
        };
        match result {
            Ok(()) => self.status.clear(StatusId::SaveError),
            Err(e) => self.status.upsert(
                StatusId::SaveError,
                format!("Failed to save profile: {}", e),
                Severity::Warning,
                None,
                Instant::now(),
            ),
        }
    }

    /// Push the current note's target into the profiling screen so the info
    /// panel and the meter read from the same number.
    fn sync_profiling_target(&mut self) {
        let midi = match &self.profiling {
            Some(profiling) if profiling.is_checking_pitch() || !profiling.is_complete() => {
                profiling.current_midi()
            }
            _ => return,
        };
        let target = self.target_for_midi(midi);
        if let Some(profiling) = &mut self.profiling {
            profiling.set_target_freq(target);
        }
    }

    /// Target frequency for a MIDI note: equal temperament plus the optional
    /// Railsback stretch.
    fn target_for_midi(&self, midi: u8) -> f32 {
        let base = self.temperament.frequency(midi);
        match &self.stretch {
            Some(curve) => curve.apply(base, midi),
            None => base,
        }
    }

    /// Worst-first tuning order for `profile`, from each measured note's
    /// distance to the target it will now be tuned to. A note without a
    /// usable frequency falls back to the deviation it recorded.
    fn profile_order(&self, profile: &PianoProfile, touch_up: f32) -> TuningOrder {
        let deviations: Vec<Option<f32>> = (0..88)
            .map(|i| {
                profile.notes.get(i).and_then(|n| n.as_ref()).map(|note| {
                    let target = self.target_for_midi(21 + i as u8);
                    if note.frequency > 0.0 && target > 0.0 {
                        1200.0 * (note.frequency / target).log2()
                    } else {
                        note.cents
                    }
                })
            })
            .collect();
        TuningOrder::from_deviations_beyond(&deviations, touch_up)
    }

    /// Finish profiling: save the profile, link it to the open tuning file
    /// and go back to the menu with Worst Notes First preselected. Nothing
    /// is tuned yet - measuring and tuning are separate choices, so a
    /// profile can be taken (or retaken) without committing to tune.
    fn finish_profiling(&mut self) {
        if let Some(profiling) = self.profiling.take() {
            let mut profile = profiling.take_profile();
            profile.mark_finished();
            let measured = profile.notes.iter().filter(|n| n.is_some()).count();

            // Save the profile; continue tuning either way. NOTE: no
            // eprintln! here — the TUI owns the terminal, so the failure is
            // parked in save_error for the status line (and for printing
            // after restore on quit).
            let saved: anyhow::Result<()> = if cfg!(test) {
                // Tests never write to the user's profiles folder.
                Ok(())
            } else {
                profile.save()
            };
            let save_error = saved.as_ref().err().map(|e| e.to_string());
            // This run uses the new profile from here on (Worst Notes
            // First, the profile-fitted stretch modes), saved or not.
            self.cli_profile = Some(profile.clone());
            match saved {
                Err(_) => {}
                Ok(()) => {
                    // The open tuning file now uses this profile, and a new
                    // session from its menu starts from it.
                    if let (Some(file), Some(path)) = (&mut self.current_file, profile.saved_path())
                    {
                        file.settings.profile = Some(ProfileRef {
                            path: path.display().to_string(),
                            id: profile.id.clone(),
                        });
                        self.profile_path = Some(path);
                        self.save_current_file();
                    }
                }
            }

            // Back to the menu; `reset` reloads the profile from
            // `cli_profile` and re-resolves the stretch (`--stretch
            // profile`, `register`, `wide` fit their curve from it), and
            // Worst Notes First orders from the targets it will tune to.
            self.reset();
            self.mode_select.select(SelectedMode::WorstFirst);

            // Then the A4 recommendation, from the final targets at the
            // configured A4.
            if let Some(profile) = &self.profile {
                self.temperament = Temperament::with_a4(self.configured_a4);
                self.a4_advice = Some(self.advice_screen(profile));
                self.state = AppState::A4Advice;
            }
            match save_error {
                Some(e) => self.status.upsert(
                    StatusId::SaveError,
                    format!("Failed to save profile: {} (kept for this run)", e),
                    Severity::Warning,
                    None,
                    Instant::now(),
                ),
                None => self.status.upsert(
                    StatusId::ResumeWarning,
                    format!(
                        "Profile saved ({}/88 notes). Worst Notes First tunes from it",
                        measured
                    ),
                    Severity::Info,
                    Some(Duration::from_secs(10)),
                    Instant::now(),
                ),
            }
        }
    }

    /// Start a tuning session in `mode` following `tuning_order`. The mode
    /// is passed in explicitly rather than re-derived from the mode-select
    /// widget: this state can be reached after profiling, where the widget
    /// no longer reflects the mode actually in progress.
    fn start_tuning(&mut self, mode: TuningMode, tuning_order: TuningOrder) {
        if self.refuse_tuning_without_curve() {
            return;
        }
        self.status.clear(StatusId::StretchUnavailable);
        let mut flow = TuningFlow::new(mode, tuning_order, self.temperament, self.stretch.clone())
            .with_stringing(self.stringing);
        // Profile mode: link the session to the profile that ordered it, so
        // resuming can't reattach a different piano's profile (see
        // `find_matching_profile`). `self.profile` is set by
        // `finish_profiling` before this runs, or by `--profile`.
        if let Some(profile) = &self.profile {
            flow.session_mut().profile_id = Some(profile.id.clone());
        }
        flow.session_mut().tuning_file_id = self.current_file.as_ref().map(|f| f.id.clone());
        flow.session_mut().raise_cap = self.next_raise_cap.take();
        self.raise_left.clear();
        self.flow = Some(flow);
        self.state = AppState::Tuning;
        self.setup_current_note();
    }

    /// Set up the tuning screen for the current note, or transition to the
    /// complete screen once the flow has run out of notes.
    fn setup_current_note(&mut self) {
        self.leave_verification();
        let is_finished = match &self.flow {
            Some(flow) => flow.is_finished(),
            None => return,
        };

        if is_finished {
            self.finish_session();
            return;
        }

        let current = self.flow.as_ref().and_then(TuningFlow::current_note);
        if let Some(current) = current {
            let mut tuning = TuningScreen::new(
                current.display_name,
                current.note_index,
                current.total_notes,
                current.target_freq,
                current.string_count,
                current.midi,
            );
            tuning.set_completed_notes(current.completed_chromatic_indices);
            tuning.set_tolerance(self.tolerance);
            tuning.set_unison(self.unison);
            if let Some(flow) = &self.flow {
                tuning.set_mode_label(self.title_label(flow.session().mode));
            }
            // Pitch raise: the target waits for the start pitch, searched
            // where the profile measured the note.
            let cap = self.flow.as_ref().and_then(|f| f.session().raise_cap);
            if let Some(cap) = cap {
                let expected = self
                    .profile
                    .as_ref()
                    .and_then(|p| p.notes.get(current.midi as usize - 21)?.as_ref())
                    .filter(|n| n.frequency > 0.0)
                    .map(|n| 1200.0 * (n.frequency / current.target_freq).log2())
                    .unwrap_or(0.0);
                tuning.set_raise(expected, cap);
            }
            self.tuning = Some(tuning);
            self.show_stored_advice();
        }
    }

    /// Update with detected pitch.
    pub fn update_pitch(&mut self, freq: f32, confidence: f32) {
        match self.state {
            AppState::Calibration => {
                if confidence > 0.8 {
                    self.calibration.update(freq);
                    if self.calibration.is_complete() {
                        if let Some(a4) = self.calibration.result() {
                            self.temperament = Temperament::with_a4(a4);
                        }
                        self.start_tuning(TuningMode::Quick, TuningOrder::new());
                    }
                }
            }
            AppState::Profiling => {
                if let Some(profiling) = &mut self.profiling {
                    // Use the screen's synced target so meter and info
                    // panel agree
                    let target = profiling.target_freq();
                    let cents = self.temperament.cents_from_target(freq, target);
                    // The gate is around where the key is expected (the
                    // piano's general pitch), not around its target. The
                    // first pitch-check note (A4) takes any reading; A2 and
                    // A5 at least the whole guided band.
                    let (off_center, limit) = match profiling.detection_center() {
                        None => (0.0, f32::INFINITY),
                        Some(center) => {
                            let off = self.temperament.cents_from_target(freq, center);
                            if profiling.is_checking_pitch() {
                                (off, self.max_deviation.max(200.0))
                            } else {
                                (off, self.max_deviation)
                            }
                        }
                    };
                    if confidence > 0.6 && off_center.abs() <= limit {
                        profiling.update(freq, cents, confidence);
                        self.observe_range(None, Instant::now());
                    } else {
                        // A rejected frame is left out, not taken as
                        // silence: clearing here made a bass note whose
                        // confidence hovers near the floor blink between
                        // its reading and "Listening", and Space only
                        // registered while the reading was up.
                        if confidence > 0.6 {
                            self.observe_range(Some(off_center), Instant::now());
                        }
                    }
                }
            }
            AppState::Checkup => {
                // What the microphone hears before [Space]: the key struck.
                if let Some(v) = &self.verification {
                    if confidence > 0.6 && freq > 0.0 {
                        let cents = 1200.0 * (freq as f64 / v.target_hz).log2();
                        self.verify_heard = Some((cents as f32, confidence, Instant::now()));
                    }
                }
            }
            AppState::Tuning => {
                // Verifying: the takes are being recorded, no needle and
                // no lock beep (the microphone would record it).
                if self.chord_recording.is_some() {
                    return;
                }
                if let Some(v) = &self.verification {
                    if confidence > 0.6 && freq > 0.0 {
                        let cents = 1200.0 * (freq as f64 / v.target_hz).log2();
                        self.verify_heard = Some((cents as f32, confidence, Instant::now()));
                    }
                    return;
                }
                // Pitch raise: first the start pitch (no target yet).
                if let Some(tuning) = self.tuning.as_mut().filter(|t| t.awaits_start_pitch()) {
                    let center = tuning.detection_center();
                    let off = 1200.0 * (freq / center).log2();
                    if confidence > 0.6
                        && off.abs() <= self.max_deviation.max(200.0)
                        && tuning.feed_start_reading(freq, Instant::now())
                    {
                        if let Some(flow) = &mut self.flow {
                            flow.rearm_beep_latch();
                        }
                    }
                    return;
                }
                if let Some(tuning) = &mut self.tuning {
                    let target = tuning.target_freq();
                    let cents = match &self.flow {
                        Some(flow) => flow.cents_from_target(freq, target),
                        None => 0.0,
                    };
                    if confidence > 0.6 && cents.abs() <= self.max_deviation {
                        tuning.update(freq, cents);

                        // Lock beep: fire once when the strike first enters
                        // the in-tune zone. The latch is NOT re-armed by an
                        // out-of-tolerance reading — the microphone may pick
                        // up the beep itself and the retrigger would loop.
                        let is_muting = tuning.shows_mute_level();
                        if is_muting {
                            // No pitch target to compare against while
                            // muting - feed the meter area's level/VU
                            // indicator from detection confidence instead
                            // (issue #32 deferred item) so it isn't blank.
                            tuning.set_mute_level(confidence);
                        }
                        // Not while the attack sounds: the reading isn't
                        // reliable yet (the needle is grey).
                        let settling = tuning.is_settling();
                        let locked = match &mut self.flow {
                            Some(flow) if !settling => {
                                flow.observe_lock(cents, self.tolerance, is_muting)
                            }
                            _ => false,
                        };
                        if locked && self.beep_enabled {
                            self.beep_pending = true;
                        }
                        self.observe_range(None, Instant::now());
                    } else {
                        // A rejected frame is left out, not taken as
                        // silence (as in profiling): clearing here hid the
                        // needle on bass notes whose confidence hovers near
                        // the floor. Only silence (`clear_pitch`) clears it.
                        if confidence > 0.6 {
                            self.observe_range(Some(cents), Instant::now());
                        }
                    }
                }
            }
            _ => {}
        }
    }

    /// Clear pitch detection (silence).
    pub fn clear_pitch(&mut self) {
        self.out_of_range_since = None;
        // Silence between strikes re-arms the lock beep
        if let Some(flow) = &mut self.flow {
            flow.rearm_beep_latch();
        }
        match self.state {
            AppState::Calibration => {
                self.calibration.clear();
            }
            AppState::Profiling => {
                if let Some(profiling) = &mut self.profiling {
                    profiling.clear();
                }
            }
            AppState::Tuning => {
                if let Some(tuning) = &mut self.tuning {
                    tuning.clear();
                }
            }
            _ => {}
        }
    }

    /// Confirm current note is tuned.
    fn confirm_note(&mut self) {
        let Some(tuning) = &mut self.tuning else {
            return;
        };
        if tuning.awaits_start_pitch() {
            self.status.upsert(
                StatusId::OutOfTolerance,
                "Pitch raise: strike the note once first, to read its start pitch",
                Severity::Info,
                Some(Self::OUT_OF_TOLERANCE_WARNING_TTL),
                Instant::now(),
            );
            return;
        }

        // For multi-string notes (bichord/trichord), advance through steps
        if tuning.is_multi_string() && tuning.next_step() {
            // New step, new strike: re-arm the lock beep, and judge the new
            // string's reading on its own (issue #81)
            self.out_of_tolerance_confirmed = false;
            if let Some(flow) = &mut self.flow {
                flow.rearm_beep_latch();
            }
            return;
        }

        // Issue #80: save the last confident reading of the strike, not the
        // live value `clear()` resets to 0.0 once the note decays. With no
        // reading at all there is nothing to save, so refuse to move on and
        // record a hole (mirroring `ProfilingScreen::confirm_note`).
        let Some(cents) = self
            .tuning
            .as_ref()
            .and_then(|tuning| tuning.last_confident_cents())
        else {
            return;
        };

        // Issue #81: a reading this far out is not confirmed by one keypress -
        // warn first, and let the second press save the real value.
        if cents.abs() > self.tolerance && !self.out_of_tolerance_confirmed {
            self.out_of_tolerance_confirmed = true;
            self.status.upsert(
                StatusId::OutOfTolerance,
                format!(
                    "{:+.1} cents off target - press Space again to confirm",
                    cents
                ),
                Severity::Warning,
                Some(Self::OUT_OF_TOLERANCE_WARNING_TTL),
                Instant::now(),
            );
            return;
        }
        self.out_of_tolerance_confirmed = false;
        self.status.clear(StatusId::OutOfTolerance);

        // The "tuned" screen: verify the note ([V]) or go on. Always after
        // a fix; after the session's notes with "Verify note" on. Not in a
        // pitch raise, which aims above on purpose.
        let raising = self
            .flow
            .as_ref()
            .is_some_and(|f| f.session().raise_cap.is_some());
        let fixing = self.tuning.as_ref().is_some_and(TuningScreen::is_fix);
        if (self.verify || fixing) && !raising {
            if let Some(tuning) = &mut self.tuning {
                tuning.keep_reading();
            }
            self.verify_needle = cents;
            self.tuned = true;
            self.refresh_verify_panel();
            return;
        }
        self.record_note(cents, None);
    }

    /// Record the tuned note (the needle's `cents`, or the verified value
    /// of `report`) and move on.
    fn record_note(&mut self, cents: f32, report: Option<Report>) {
        self.tuned = false;
        // A fix's last string: back to the session, nothing recorded but a
        // verification's report, on the note if the session tuned it.
        if self.tuning.as_ref().is_some_and(TuningScreen::is_fix) {
            if let Some(report) = report {
                self.keep_report_on_note(report);
            }
            self.end_fix();
            return;
        }

        // Pitch raise: remember how far this note still is from its final
        // target, for the end screen.
        let left = self.tuning.as_ref().and_then(TuningScreen::raise_remaining);
        let midi = self
            .flow
            .as_ref()
            .and_then(TuningFlow::current_note)
            .map(|n| n.midi);
        if let (Some(left), Some(midi)) = (left, midi) {
            if left > self.tolerance {
                self.raise_left.push((midi, left));
            }
        }

        // Unisons by needle: the last string was judged against the first
        // one's reading; the note saves its distance to the note's target.
        let cents = self
            .tuning
            .as_ref()
            .and_then(TuningScreen::note_cents)
            .unwrap_or(cents);
        let verified = report
            .as_ref()
            .and_then(Report::note_cents)
            .map(|c| c as f32);
        let finished = self.flow.as_mut().map(|flow| match report {
            Some(report) => flow.confirm_verified_note(verified.unwrap_or(cents), report),
            None => flow.confirm_current_note(cents),
        });
        self.after_note_advance(finished);
    }

    /// A detour's verification report, kept on the session's note for it
    /// (the latest, if tuned more than once), whose value it becomes.
    fn keep_report_on_note(&mut self, report: Report) {
        let Some(flow) = &mut self.flow else {
            return;
        };
        let Some(note) = flow
            .session_mut()
            .completed_notes
            .iter_mut()
            .rev()
            .find(|n| n.midi == report.midi)
        else {
            return;
        };
        if let Some(c) = report.note_cents() {
            note.final_cents = c as f32;
        }
        note.verification = Some(report);
        self.autosave_session();
    }

    /// Whether a session (profiling, tuning...) is on: the Options overlay
    /// then only changes [`settings::SESSION_EDITABLE`].
    fn in_session(&self) -> bool {
        !matches!(self.state, AppState::Files | AppState::ModeSelect)
    }

    /// Options overlay during a session: Up/Down choose among the options
    /// that can still change, Left/Right (Enter, Space) change it; saved in
    /// the tuning file at once. Returns `true` when the key was used.
    fn change_session_setting(&mut self, key: KeyCode) -> bool {
        let forward = match key {
            KeyCode::Up | KeyCode::Down => {
                self.settings.move_selection(key == KeyCode::Down);
                return true;
            }
            KeyCode::Right | KeyCode::Enter | KeyCode::Char(' ') => true,
            KeyCode::Left => false,
            _ => return false,
        };
        let step = |v: f32, range: std::ops::RangeInclusive<f32>| {
            let next = if forward { v + 0.5 } else { v - 0.5 };
            next.clamp(*range.start(), *range.end())
        };
        let now = Instant::now();
        match self.settings.selected() {
            "Tolerance" => {
                self.tolerance = step(self.tolerance, crate::config::TOLERANCE_RANGE);
                if let Some(tuning) = &mut self.tuning {
                    tuning.set_tolerance(self.tolerance);
                }
            }
            "Touch-up threshold" => {
                self.touch_up = step(self.touch_up, crate::tuning::tuning_file::TOUCH_UP_RANGE);
            }
            "Unisons" => {
                self.unison = match self.unison {
                    UnisonMethod::Ear => UnisonMethod::Needle,
                    UnisonMethod::Needle => UnisonMethod::Ear,
                };
                self.status.upsert(
                    StatusId::ResumeWarning,
                    format!("Unisons {}: from the next note", self.unison.label()),
                    Severity::Info,
                    Some(Duration::from_secs(6)),
                    now,
                );
            }
            "Verify note" => self.verify = !self.verify,
            "Keep recordings" => self.keep_recordings = !self.keep_recordings,
            "Lock beep" => self.beep_enabled = !self.beep_enabled,
            _ => return true,
        }
        if let Some(file) = &mut self.current_file {
            let s = &mut file.settings;
            s.tolerance = self.tolerance;
            s.touch_up = self.touch_up;
            s.unison = self.unison;
            s.verify = self.verify;
            s.keep_recordings = self.keep_recordings;
            s.beep = self.beep_enabled;
            file.modified_at = chrono::Utc::now();
        }
        self.save_current_file();
        true
    }

    /// Drop any verification or "tuned" screen (another note, the menu).
    fn leave_verification(&mut self) {
        if self.verification.take().is_some() | self.chord_recording.take().is_some() {
            self.recorder.stop();
        }
        self.chord_form = None;
        self.tuned = false;
    }

    /// Go back to previous step or previous note.
    fn go_back(&mut self) {
        // Try to go to previous step first
        if let Some(tuning) = &mut self.tuning {
            if tuning.prev_step() {
                // Back on the previous string: judge its reading afresh
                // (issue #81)
                self.out_of_tolerance_confirmed = false;
                if let Some(flow) = &mut self.flow {
                    flow.rearm_beep_latch();
                }
                return;
            }
        }

        // A fix stays on its note.
        if self.tuning.as_ref().is_some_and(TuningScreen::is_fix) {
            return;
        }

        // Otherwise go to previous note
        let went_back = self
            .flow
            .as_mut()
            .map(|flow| flow.go_back_note())
            .unwrap_or(false);
        if went_back {
            self.out_of_tolerance_confirmed = false;
            self.autosave_session();
            self.setup_current_note();

            // For multi-string notes, go to last step
            if let Some(tuning) = &mut self.tuning {
                while tuning.next_step() {}
            }
        }
    }

    /// Skip current note.
    fn skip_note(&mut self) {
        // Advance without recording a completion: a skipped note is untuned
        // and must not count as 0.0 cents in progress or history
        let finished = self.flow.as_mut().map(|flow| flow.skip_current_note());
        self.after_note_advance(finished);
    }

    /// Persist progress after a note advances (confirm or skip) and route
    /// to the next screen: the tuning screen for the next note, or the
    /// complete screen once `flow` reports the session finished. No-op if
    /// there was no active flow to advance.
    fn after_note_advance(&mut self, finished: Option<bool>) {
        let Some(finished) = finished else {
            return;
        };
        // A new note is judged on its own reading (issue #81)
        self.out_of_tolerance_confirmed = false;
        // Persist progress, including the final advance to 88, so a
        // finished session is stored complete and --resume doesn't reopen
        // it.
        self.autosave_session();
        if finished {
            self.finish_session();
        } else {
            self.setup_current_note();
        }
    }

    /// Finish the tuning session. The session is kept (not taken) so the
    /// completed state remains inspectable until reset.
    fn finish_session(&mut self) {
        let completed_notes = self
            .flow
            .as_ref()
            .map(|flow| flow.session().completed_notes.clone())
            .unwrap_or_default();
        let mut complete = CompleteScreen::new(completed_notes, self.tolerance);
        if self
            .flow
            .as_ref()
            .is_some_and(|f| f.session().raise_cap.is_some())
        {
            let max_left = self.raise_left.iter().map(|&(_, c)| c).fold(0.0, f32::max);
            complete =
                complete.with_raise_summary(self.raise_left.len(), max_left, self.raise_wait_days);
        }
        self.complete = Some(complete);
        self.state = AppState::Complete;
        // Stored finished, so it isn't offered to resume (a session resumed
        // already past the end of its list reaches here without a save).
        self.autosave_session();
    }

    /// Persist the current session, capturing failures for display instead
    /// of discarding them.
    fn autosave_session(&mut self) {
        // NOTE: unit tests drive the tuning flow in-memory; don't write to
        // the user's real data dir from the test suite
        if cfg!(test) {
            return;
        }
        let result = match &self.flow {
            Some(flow) => flow.session().save(),
            None => return,
        };
        match result {
            Ok(()) => self.status.clear(StatusId::SaveError),
            Err(e) => self.status.upsert(
                StatusId::SaveError,
                format!("Session save failed: {}", e),
                Severity::Warning,
                None,
                Instant::now(),
            ),
        }
    }

    /// Reset to start a new session.
    fn reset(&mut self) {
        self.leave_verification();
        self.tour = None;
        self.tour_panel = None;
        self.state = AppState::ModeSelect;
        self.flow = None;
        self.profiling = None;
        self.profile = self.cli_profile.clone();
        self.recompute_stretch();
        self.tuning = None;
        self.fix_form = None;
        self.complete = None;
        self.mode_select = ModeSelectScreen::new();
        self.mode_select.select(self.menu_default());
        self.mode_select.set_a4(self.configured_a4);
        self.sync_menu_profile();
        self.after_file_opened();
        self.calibration = CalibrationScreen::new();
        self.status.clear(StatusId::SaveError);
        self.status.clear(StatusId::ResumeWarning);
        self.beep_pending = false;
        self.out_of_tolerance_confirmed = false;
        // NOTE: tolerance and beep_enabled are config-scoped and survive
        // reset, like configured_a4.
        // NOTE: AudioWarning and SilenceWatchdog are deliberately kept
        // across reset — a dead mic stays dead in the next session and cpal
        // fatal stream errors fire only once, so clearing here would hide
        // the only sign of it.
    }

    /// Render the current screen.
    pub fn render(&self, frame: &mut Frame) {
        let area = frame.area();

        match self.state {
            AppState::Files => {
                frame.render_widget(&self.files, area);
            }
            AppState::ModeSelect => {
                frame.render_widget(&self.mode_select, area);
            }
            AppState::Calibration => {
                frame.render_widget(&self.calibration, area);
            }
            AppState::Profiling => {
                if let Some(profiling) = &self.profiling {
                    frame.render_widget(profiling, area);
                }
            }
            AppState::A4Advice => {
                if let Some(screen) = &self.a4_advice {
                    frame.render_widget(screen, area);
                }
            }
            AppState::RaisePlan => {
                if let Some((screen, _)) = &self.raise_plan {
                    frame.render_widget(screen, area);
                }
            }
            AppState::Tuning => {
                if let Some(tuning) = &self.tuning {
                    frame.render_widget(tuning, area);
                }
            }
            AppState::Complete => {
                if let Some(complete) = &self.complete {
                    frame.render_widget(complete, area);
                }
            }
            AppState::Checkup => {
                if let (Some(tour), Some(panel)) = (&self.tour, &self.tour_panel) {
                    let midi = self.verification.as_ref().map(|v| v.midi);
                    frame.render_widget(
                        super::screens::checkup::CheckupView {
                            title: super::screens::checkup::title(tour, midi),
                            panel,
                        },
                        area,
                    );
                }
            }
        }

        // Status line: audio errors / save failures / resume notes / the
        // silence-watchdog hint each keep their own slot in `status` and
        // rotate through, drawn over the bottom border of every screen so
        // it can't be missed (these can occur in any state).
        if let Some((msg, severity)) = self.status.current() {
            if area.height > 2 && area.width > 4 {
                let status_area = Rect::new(
                    area.x + 2,
                    area.y + area.height - 1,
                    area.width.saturating_sub(4),
                    1,
                );
                let style = match severity {
                    Severity::Warning => Theme::warning(),
                    Severity::Info => Theme::muted(),
                };
                // A message wider than the border also takes the rows above
                // it (as many as it wraps to, up to a third of the screen),
                // so it is never cut.
                let rows = (wrapped_rows(msg, status_area.width as usize) as u16)
                    .min((area.height / 3).max(1));
                let status_area = if rows > 1 && area.height > 4 {
                    let up = Rect::new(
                        status_area.x,
                        status_area.y + 1 - rows,
                        status_area.width,
                        rows,
                    );
                    frame.render_widget(ratatui::widgets::Clear, up);
                    up
                } else {
                    status_area
                };
                let status_line = Paragraph::new(msg)
                    .style(style)
                    .wrap(ratatui::widgets::Wrap { trim: true });
                frame.render_widget(status_line, status_area);
            }
        }

        // Overlay keys, always shown: right end of the top border, clear
        // of the screen's title on the left.
        let hint_width = settings::KEY_HINT.chars().count() as u16;
        // Not while typing in the tuning-file form: O and ? are text there.
        let typing = self.state == AppState::Files && self.files.is_modal();
        let mut right_end = area.x + area.width.saturating_sub(1);
        if !typing && area.height > 2 && area.width >= hint_width + 34 {
            let hint_area = Rect::new(area.x + area.width - hint_width - 2, area.y, hint_width, 1);
            frame.render_widget(
                Paragraph::new(settings::KEY_HINT).style(Theme::muted()),
                hint_area,
            );
            right_end = hint_area.x;
        }

        // Where the targets come from, always shown once a file is open:
        // on the top border, between the title and the overlay keys.
        if !typing && self.state != AppState::Files && area.height > 2 {
            // The title ends at the last cell that isn't border.
            let buf = frame.buffer_mut();
            let title_end = (area.x + 1..right_end)
                .rev()
                .find(|&x| !matches!(buf[(x, area.y)].symbol(), "─" | "┐" | "╮"))
                .map_or(area.x + 1, |x| x + 1);
            let room = right_end.saturating_sub(title_end + 2);
            let (variants, style) = self.targets_badge();
            if let Some(text) = variants
                .iter()
                .map(|v| format!(" {} ", v))
                .find(|v| v.chars().count() as u16 <= room)
            {
                let width = text.chars().count() as u16;
                let x = right_end.saturating_sub(width + 1);
                frame.render_widget(
                    Paragraph::new(text).style(style),
                    Rect::new(x, area.y, width, 1),
                );
            }
        }

        if let (AppState::Tuning, Some(form)) = (self.state, &self.fix_form) {
            frame.render_widget(form, area);
        }
        if let (AppState::Tuning, Some(form)) = (self.state, &self.chord_form) {
            frame.render_widget(form, area);
        }

        // Overlays render last so they sit on top of the screen and the
        // status line, on any state.
        if self.help.is_open() {
            frame.render_widget(&self.help, area);
        }
        if self.settings.is_open() {
            let rows = self.settings_rows();
            let in_session = self.in_session();
            frame.render_widget(
                SettingsView::new(&rows)
                    .in_session(in_session)
                    .selected(self.settings.selected())
                    .input_meter(self.input_meter.level_db(), self.input_meter.noise_db()),
                area,
            );
        }
    }

    /// The settings overlay's rows, from the live app state.
    /// Read-only lines under the settings form: what is in use that the
    /// form doesn't set.
    fn settings_info(&self) -> Vec<String> {
        let input = match &self.input_device {
            Some(name) => format!("{} @ {} Hz", name, self.sample_rate),
            None => format!("{} Hz", self.sample_rate),
        };
        let mut first = format!("In use: audio input {}", input);
        let in_use = self.temperament.a4();
        if (in_use - self.configured_a4).abs() > 0.05 {
            first.push_str(&format!(", A4 {:.1} Hz (calibrated)", in_use));
        }
        let config = crate::config::Config::config_path()
            .map(|p| short_path(&p))
            .unwrap_or_else(|| "unknown".to_string());
        let profiles = self
            .profiles_folder()
            .map(|d| short_path(&d))
            .unwrap_or_else(|| "unknown".to_string());
        vec![
            first,
            format!("Config file {}", config),
            format!("Profiles {}", profiles),
        ]
    }

    fn settings_rows(&self) -> Vec<settings::SettingsRow> {
        fn on_off(on: bool) -> String {
            if on { "on" } else { "off" }.to_string()
        }

        let mut a4 = format!("{:.1} Hz", self.configured_a4);
        let in_use = self.temperament.a4();
        if (in_use - self.configured_a4).abs() > 0.05 {
            a4.push_str(&format!(", {:.1} Hz in use (calibrated)", in_use));
        }

        let mode_name = self.stretch_mode_name();
        let stretch = match (&self.custom_curve, &self.stretch_error) {
            (Some(_), _) => format!("{} (ignored: target curve file)", mode_name),
            (None, Some(_)) if self.profile.is_none() => {
                format!("{} (no profile yet: profile before tuning)", mode_name)
            }
            (None, Some(_)) => format!("{} (this profile can't be fitted)", mode_name),
            (None, None) => mode_name,
        };

        let target_curve = match (&self.target_curve_path, &self.custom_curve) {
            (Some(path), Some(_)) => short_path(path),
            _ => match self.stored_curve() {
                Some(stored) => format!(
                    "{} (off: the stretch mode decides)",
                    short_path(std::path::Path::new(&stored.source))
                ),
                None => "none".to_string(),
            },
        };

        let profile = match &self.profile {
            None => "none".to_string(),
            Some(profile) => {
                let measured = profile.notes.iter().filter(|n| n.is_some()).count();
                let from_file = self
                    .cli_profile
                    .as_ref()
                    .is_some_and(|cli| cli.id == profile.id);
                match (&self.profile_path, from_file) {
                    (Some(path), true) => {
                        format!("{} ({}/88 notes)", short_path(path), measured)
                    }
                    _ => format!("measured this session ({}/88 notes)", measured),
                }
            }
        };

        let default_mode = match self.default_mode {
            SelectedMode::QuickTune => "Quick Tune",
            SelectedMode::ConcertPitch => "Concert Pitch",
            SelectedMode::Profile => "Profile",
            SelectedMode::WorstFirst => "Worst Notes First",
            SelectedMode::Check => "Check Piano",
        };

        let input = match &self.input_device {
            Some(name) => format!("{} @ {} Hz", name, self.sample_rate),
            None => format!("{} Hz", self.sample_rate),
        };

        let config_file = crate::config::Config::config_path()
            .map(|p| short_path(&p))
            .unwrap_or_else(|| "unknown".to_string());

        let tuning_file = match &self.current_file {
            Some(file) => file.name.clone(),
            None => "none".to_string(),
        };

        vec![
            ("Tuning file", "start screen", tuning_file),
            (
                "Profiles folder",
                "data folder",
                self.profiles_folder()
                    .map(|d| short_path(&d))
                    .unwrap_or_else(|| "unknown".to_string()),
            ),
            ("A4 reference", "--a4", a4),
            (
                "Tolerance",
                "--tolerance",
                format!("±{:.1} c", self.tolerance),
            ),
            (
                "Max deviation",
                "--max-deviation",
                format!("{:.0} c", self.max_deviation),
            ),
            (
                "Pitch raise",
                "--raise-cap",
                format!(
                    "at most {:.1} c a session, {} apart",
                    self.raise_cap,
                    crate::ui::screens::raise_plan::wait_text(self.raise_wait_days)
                ),
            ),
            (
                "Touch-up threshold",
                "--touch-up",
                if self.touch_up > 0.0 {
                    format!(
                        "Worst Notes First skips notes within {} c",
                        trim_cents(self.touch_up)
                    )
                } else {
                    "0: Worst Notes First tunes every note".to_string()
                },
            ),
            ("Strings", "--strings", self.stringing.describe()),
            (
                "Unisons",
                "--unison",
                match self.unison {
                    UnisonMethod::Ear => "by ear: with the first string, until the beats stop",
                    UnisonMethod::Needle => "by needle: each string alone, to the first's reading",
                }
                .to_string(),
            ),
            (
                "Verify note",
                "--verify",
                if self.verify {
                    "on: after each note, offer to verify it ([V])".to_string()
                } else {
                    "off".to_string()
                },
            ),
            (
                "Keep recordings",
                "--keep-recordings",
                match (self.keep_recordings, self.recordings_root()) {
                    (true, Some(root)) => format!("on: {}", short_path(&root)),
                    (true, None) => "on".to_string(),
                    (false, _) => "off".to_string(),
                },
            ),
            ("Stretch", "--stretch", stretch),
            ("Target curve", "--target-curve", target_curve),
            ("Profile", "--profile", profile),
            ("Lock beep", "--beep", on_off(self.beep_enabled)),
            ("Default mode", "--quick", default_mode.to_string()),
            ("Resume", "--resume", on_off(self.resume)),
            ("Audio input", "system default", input),
            ("Config file", "", config_file),
        ]
    }
}

impl Default for App {
    fn default() -> Self {
        Self::new()
    }
}

/// `path` with the home folder shown as `~`.
fn short_path(path: &std::path::Path) -> String {
    let full = path.display().to_string();
    match std::env::var("HOME") {
        Ok(home) if !home.is_empty() && full.starts_with(&home) => {
            format!("~{}", &full[home.len()..])
        }
        _ => full,
    }
}

/// `3`, or `2.5` when not a whole number.
fn trim_cents(c: f32) -> String {
    if (c - c.round()).abs() < 0.05 {
        format!("{:.0}", c)
    } else {
        format!("{:.1}", c)
    }
}

/// Hears a new strike on a note that still sounds: the input peak jumps
/// [`Restrike::JUMP_DB`] over its lowest of the last moment, well over the
/// room. (A strike after silence is the first reading instead.)
#[derive(Debug, Default)]
struct Restrike {
    recent: std::collections::VecDeque<(Instant, f32)>,
    last: Option<Instant>,
}

impl Restrike {
    /// Rise that makes a strike, in dB.
    const JUMP_DB: f32 = 6.0;
    /// The strike must stand this far over the room's noise, in dB.
    const OVER_ROOM_DB: f32 = 20.0;
    /// The peaks compared with: this last stretch.
    const WINDOW: Duration = Duration::from_millis(400);
    /// One strike at most this often.
    const GAP: Duration = Duration::from_millis(500);

    /// Feed the latest input peak (dBFS) at `now`, with the room's noise
    /// (dBFS) if known. `true`: a new strike.
    fn observe(&mut self, peak_db: f32, noise_db: Option<f32>, now: Instant) -> bool {
        while let Some(&(t, _)) = self.recent.front() {
            if now.saturating_duration_since(t) > Self::WINDOW {
                self.recent.pop_front();
            } else {
                break;
            }
        }
        let lowest = self.recent.iter().map(|&(_, db)| db).reduce(f32::min);
        self.recent.push_back((now, peak_db));
        let loud = noise_db.is_none_or(|n| peak_db >= n + Self::OVER_ROOM_DB);
        let spaced = self
            .last
            .is_none_or(|t| now.saturating_duration_since(t) >= Self::GAP);
        let strike = loud && spaced && lowest.is_some_and(|low| peak_db - low >= Self::JUMP_DB);
        if strike {
            self.last = Some(now);
        }
        strike
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_jump_in_level_is_a_new_strike() {
        let mut r = Restrike::default();
        let t = Instant::now();
        let at = |ms: u64| t + Duration::from_millis(ms);
        let room = Some(-60.0);
        // A note decaying: no strike.
        assert!(!r.observe(-20.0, room, at(0)));
        assert!(!r.observe(-21.0, room, at(50)));
        assert!(!r.observe(-22.0, room, at(100)));
        // Struck again: the peak jumps.
        assert!(r.observe(-12.0, room, at(150)));
        // Not twice for the same strike.
        assert!(!r.observe(-4.0, room, at(200)));
        // Later, a real new strike.
        assert!(!r.observe(-14.0, room, at(900)));
        assert!(r.observe(-6.0, room, at(950)));
        // A jump that stays near the room is noise, not a strike.
        let mut q = Restrike::default();
        assert!(!q.observe(-58.0, room, at(0)));
        assert!(!q.observe(-45.0, room, at(50)));
    }

    use std::time::Duration;

    use super::*;
    use crate::audio::TestAudioSource;
    use crate::ui::screens::profiling::PITCH_CHECK_MIDI;

    fn test_config(a4: f32) -> EffectiveConfig {
        EffectiveConfig {
            a4,
            tolerance: 5.0,
            beep: false,
            verify: false,
            keep_recordings: false,
            quick_mode: false,
            resume: false,
            stretch: StretchMode::Railsback,
            max_deviation: crate::config::DEFAULT_MAX_DEVIATION_CENTS,
            raise_cap: crate::tuning::tuning_file::DEFAULT_RAISE_CAP_CENTS,
            raise_wait_days: crate::tuning::tuning_file::DEFAULT_RAISE_WAIT_DAYS,
            touch_up: crate::tuning::tuning_file::DEFAULT_TOUCH_UP_CENTS,
            stringing: Default::default(),
            unison: Default::default(),
            target_curve_path: None,
            target_curve: None,
            profile_path: None,
            profile: None,
        }
    }

    /// App in Tuning state with a Concert session (no disk I/O in tests:
    /// autosave_session is a no-op under cfg(test)).
    fn concert_app() -> App {
        let mut app = App::new();
        app.mode_select.select(SelectedMode::ConcertPitch);
        app.start_session();
        assert_eq!(app.state(), AppState::Tuning);
        app
    }

    /// Confirm through all steps of the current note until it's recorded,
    /// feeding an in-tolerance reading before each press (a confirm with no
    /// reading at all is a no-op, and one outside tolerance takes two
    /// presses - see issues #80/#81).
    fn confirm_note_fully(app: &mut App) {
        let before = app.flow.as_ref().unwrap().session().completed_notes.len();
        while app.flow.as_ref().unwrap().session().completed_notes.len() == before {
            let target = app.current_target_freq().unwrap();
            app.update_pitch(target, 0.9);
            app.confirm_note();
        }
    }

    #[test]
    fn test_mode_select_up_wraps_backward() {
        let mut app = App::new();

        // Quick Tune is the last entry.
        app.handle_key(KeyCode::Down);
        assert_eq!(app.mode_select.selected(), SelectedMode::Profile, "wraps");

        app.handle_key(KeyCode::Up);
        assert_eq!(app.mode_select.selected(), SelectedMode::QuickTune);
        app.handle_key(KeyCode::Up);
        assert_eq!(app.mode_select.selected(), SelectedMode::ConcertPitch);
    }

    #[test]
    fn test_configured_a4_used_for_concert_session() {
        // with_config preselects ConcertPitch (quick_mode: false)
        let mut app = App::with_config(&test_config(442.0));
        app.mode_select.select(app.default_mode);
        app.start_session();

        assert!((app.temperament.a4() - 442.0).abs() < f32::EPSILON);
        let session = app.flow.as_ref().unwrap().session();
        assert!((session.a4_reference - 442.0).abs() < f32::EPSILON);
    }

    #[test]
    fn test_configured_a4_used_for_profile_session() {
        let mut app = App::with_config(&test_config(442.0));
        app.mode_select.select(SelectedMode::Profile);
        app.start_session();

        assert_eq!(app.state(), AppState::Profiling);
        assert!((app.temperament.a4() - 442.0).abs() < f32::EPSILON);
    }

    #[test]
    fn test_configured_a4_used_when_skipping_calibration() {
        let config = EffectiveConfig {
            quick_mode: true,
            ..test_config(438.0)
        };
        let mut app = App::with_config(&config);
        app.mode_select.select(app.default_mode);
        app.start_session(); // QuickTune -> Calibration
        assert_eq!(app.state(), AppState::Calibration);

        app.handle_key(KeyCode::Char('s'));
        assert!((app.temperament.a4() - 438.0).abs() < f32::EPSILON);
    }

    #[test]
    fn test_skip_note_is_not_recorded_as_completed() {
        let mut app = concert_app();
        app.skip_note();

        let flow = app.flow.as_ref().unwrap();
        assert!(
            flow.session().completed_notes.is_empty(),
            "skipped notes must not count as tuned at 0.0 cents"
        );
        assert_eq!(flow.session().current_note_index, 1);
        assert_eq!(flow.current_note_index(), 1);
    }

    #[test]
    fn test_go_back_removes_stale_completion() {
        let mut app = concert_app();
        confirm_note_fully(&mut app);
        assert_eq!(
            app.flow.as_ref().unwrap().session().completed_notes.len(),
            1
        );

        app.go_back();
        assert_eq!(app.flow.as_ref().unwrap().current_note_index(), 0);
        assert!(
            app.flow
                .as_ref()
                .unwrap()
                .session()
                .completed_notes
                .is_empty(),
            "record removed so re-confirming can't duplicate it"
        );

        confirm_note_fully(&mut app);
        assert_eq!(
            app.flow.as_ref().unwrap().session().completed_notes.len(),
            1,
            "re-confirm must not create a duplicate entry"
        );
    }

    // -- saving the strike that was actually played (issues #80/#81) -------

    /// Config-driven app in Tuning state, advanced past the first note's mute
    /// step so the meter is live. Same as `beeping_app`, with the beep off.
    fn live_tuning_app(tolerance: f32) -> App {
        let config = EffectiveConfig {
            tolerance,
            ..test_config(440.0)
        };
        let mut app = App::with_config(&config);
        app.mode_select.select(SelectedMode::ConcertPitch);
        app.start_session();
        assert_eq!(app.state(), AppState::Tuning);
        // The first note is a bichord: past its mute step and its left
        // string, to the last step, where Space records the note.
        while app.tuning.as_mut().unwrap().next_step() {}
        app
    }

    // ---- Fix a note (F) -------------------------------------------------

    fn type_fix(app: &mut App, note: &str) {
        app.handle_key(KeyCode::Char('f'));
        assert!(app.fix_form.is_some(), "F opens the form");
        let midi = (21..=108u8)
            .find(|m| crate::tuning::pitch_advice::note_name(*m) == note)
            .unwrap();
        while app.fix_form.as_ref().unwrap().midi() != midi {
            app.handle_key(KeyCode::Right);
        }
    }

    #[test]
    fn test_fix_note_retunes_any_note_and_leaves_the_session_as_it_was() {
        let mut app = concert_app();
        confirm_note_fully(&mut app);
        confirm_note_fully(&mut app);
        let index = app.flow.as_ref().unwrap().current_note_index();
        let names = |app: &App| -> Vec<String> {
            let flow = app.flow.as_ref().unwrap();
            flow.session()
                .completed_notes
                .iter()
                .map(|c| c.note.clone())
                .collect()
        };
        let completed = names(&app);
        let session_note = app.current_target_freq().unwrap();

        type_fix(&mut app, "D#6");
        // Keys go to the form, not to the tuning screen.
        app.handle_key(KeyCode::Char('s'));
        assert_eq!(app.state(), AppState::Tuning);
        app.handle_key(KeyCode::Enter);
        assert!(app.fix_form.is_none());
        let tuning = app.tuning.as_ref().unwrap();
        assert!(tuning.is_fix());
        assert_eq!(
            tuning.tuning_step(),
            Some(crate::ui::components::instructions::TuningStep::MuteOuter)
        );
        let target = app.flow.as_ref().unwrap().target_for_midi(87);
        assert!((tuning.target_freq() - target).abs() < 1e-3);

        // B never leaves the note, S doesn't skip.
        app.handle_key(KeyCode::Char('b'));
        app.handle_key(KeyCode::Char('s'));
        assert!(app.tuning.as_ref().unwrap().is_fix());
        assert_eq!(app.flow.as_ref().unwrap().current_note_index(), index);

        // All its strings, the "tuned" screen, then back to the session's
        // note.
        let mut presses = 0;
        while !app.tuned {
            app.update_pitch(target, 0.9);
            app.confirm_note();
            presses += 1;
            assert!(presses <= 4, "four steps for three strings");
        }
        assert_eq!(presses, 4);
        app.tick(Instant::now());
        let t = screen_text(&app, 120, 40);
        assert!(t.contains("D#6 · tuned"), "{t}");
        assert!(t.contains("[V] Verify it  [Enter] Back to the session"), "{t}");
        app.handle_key(KeyCode::Enter);
        assert!(!app.tuning.as_ref().unwrap().is_fix());
        let flow = app.flow.as_ref().unwrap();
        assert_eq!(flow.current_note_index(), index);
        assert_eq!(names(&app), completed);
        assert!((app.current_target_freq().unwrap() - session_note).abs() < 1e-3);
    }

    #[test]
    fn test_tuning_title_names_the_session_kind() {
        let render = |app: &App| {
            let mut t =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 30)).unwrap();
            t.draw(|f| app.render(f)).unwrap();
            let b = t.backend().buffer();
            (0..100).map(|x| b[(x, 0)].symbol()).collect::<String>()
        };
        let mut app = concert_app();
        assert!(
            render(&app).contains("Concert Pitch · Tuning: "),
            "{}",
            render(&app)
        );
        type_fix(&mut app, "D#6");
        app.handle_key(KeyCode::Enter);
        assert!(
            render(&app).contains("Concert Pitch · Fix: D#6"),
            "{}",
            render(&app)
        );
        app.flow.as_mut().unwrap().session_mut().mode = TuningMode::Profile;
        app.handle_key(KeyCode::Esc);
        assert!(
            render(&app).contains("Worst Notes First · Tuning: "),
            "{}",
            render(&app)
        );
    }

    #[test]
    fn test_fix_note_esc_comes_back_and_the_form_can_be_cancelled() {
        let mut app = concert_app();
        let index = app.flow.as_ref().unwrap().current_note_index();
        type_fix(&mut app, "A0");
        app.handle_key(KeyCode::Esc);
        assert!(app.fix_form.is_none(), "Esc cancels the form");
        assert!(!app.tuning.as_ref().unwrap().is_fix());

        type_fix(&mut app, "C8");
        app.handle_key(KeyCode::Enter);
        assert!(app.tuning.as_ref().unwrap().is_fix());
        app.handle_key(KeyCode::Esc);
        assert_eq!(
            app.state(),
            AppState::Tuning,
            "Esc ends the fix, not the session"
        );
        assert!(!app.tuning.as_ref().unwrap().is_fix());
        assert_eq!(app.flow.as_ref().unwrap().current_note_index(), index);
    }

    #[test]
    fn test_esc_leaves_a_session_for_the_menu_and_q_quits() {
        // Tuning: Esc back to the menu, the app keeps running.
        let mut app = concert_app();
        app.handle_key(KeyCode::Esc);
        assert_eq!(app.state(), AppState::ModeSelect);
        assert!(!app.should_quit());
        assert!(app.flow.is_none());
        // Q in a session quits.
        let mut app = concert_app();
        app.handle_key(KeyCode::Char('q'));
        assert!(app.should_quit());

        // During a fix, the first Esc ends the fix, the second leaves.
        let mut app = concert_app();
        type_fix(&mut app, "C8");
        app.handle_key(KeyCode::Enter);
        app.handle_key(KeyCode::Esc);
        assert_eq!(app.state(), AppState::Tuning);
        app.handle_key(KeyCode::Esc);
        assert_eq!(app.state(), AppState::ModeSelect);

        // Calibration (Quick Tune): Esc back to the menu.
        let config = EffectiveConfig {
            quick_mode: true,
            ..test_config(440.0)
        };
        let mut app = App::with_config(&config);
        app.mode_select.select(app.default_mode);
        app.start_session();
        assert_eq!(app.state(), AppState::Calibration);
        app.handle_key(KeyCode::Esc);
        assert_eq!(app.state(), AppState::ModeSelect);
        assert!(!app.should_quit());

        // The end screen: Esc back to the menu too.
        let mut app = concert_app();
        for _ in 0..87 {
            app.skip_note();
        }
        confirm_note_fully(&mut app);
        assert_eq!(app.state(), AppState::Complete);
        app.handle_key(KeyCode::Esc);
        assert_eq!(app.state(), AppState::ModeSelect);
        assert!(!app.should_quit());
    }

    #[test]
    fn test_fix_note_raise_limit_from_the_profile_unless_ignored() {
        let mut app = concert_app();
        app.flow.as_mut().unwrap().session_mut().raise_cap = Some(10.0);
        let final_target = app.flow.as_ref().unwrap().target_for_midi(87);
        let measured = final_target * 2f32.powf(-30.0 / 1200.0);
        let mut profile = PianoProfile::new();
        profile.record_note_with_partials(87, measured, -30.0, Vec::new());
        app.profile = Some(profile);

        type_fix(&mut app, "D#6");
        app.handle_key(KeyCode::Enter);
        let raised = 1200.0 * (app.tuning.as_ref().unwrap().target_freq() / measured).log2();
        assert!((raised - 10.0).abs() < 0.05, "capped: {raised}");
        assert!(
            !app.tuning.as_ref().unwrap().awaits_start_pitch(),
            "no start pitch read again"
        );
        app.handle_key(KeyCode::Esc);

        type_fix(&mut app, "D#6");
        app.handle_key(KeyCode::Down);
        app.handle_key(KeyCode::Right); // ignore the limit
        app.handle_key(KeyCode::Enter);
        let target = app.tuning.as_ref().unwrap().target_freq();
        assert!((target - final_target).abs() < 1e-3, "final target");
    }

    #[test]
    fn test_confirm_after_silence_saves_the_pre_silence_reading() {
        // Issue #80: the note decays, `clear_pitch` resets the live value to
        // 0.0, and Space then saved a flawless 0.0 for a note that was never
        // in tune. The strike's last confident reading is what gets recorded.
        let mut app = live_tuning_app(5.0);
        let target = app.current_target_freq().unwrap();
        app.update_pitch(sharp(target, 4.0), 0.9);
        app.clear_pitch(); // the string decays: the normal thing before Space

        app.handle_key(KeyCode::Char(' '));

        let completed = &app.flow.as_ref().unwrap().session().completed_notes;
        assert_eq!(completed.len(), 1, "the note must still be confirmed");
        assert!(
            (completed[0].final_cents - 4.0).abs() < 0.5,
            "expected the pre-silence reading, got {}",
            completed[0].final_cents
        );
    }

    #[test]
    fn test_confirm_without_any_reading_records_nothing() {
        // Issue #80: with no reading at all there is no measurement to save;
        // advancing anyway would file the note as tuned.
        let mut app = live_tuning_app(5.0);
        app.handle_key(KeyCode::Char(' '));

        let session = app.flow.as_ref().unwrap().session();
        assert!(session.completed_notes.is_empty(), "nothing to save");
        assert_eq!(session.current_note_index, 0, "must not advance");
    }

    #[test]
    fn test_confirm_outside_tolerance_needs_a_second_press() {
        // Issue #81: a note was confirmed at +60.9 cents with nothing flagging
        // it. The first press warns; the second saves the real value.
        let mut app = live_tuning_app(5.0);
        let target = app.current_target_freq().unwrap();
        app.update_pitch(sharp(target, 60.9), 0.9);

        app.handle_key(KeyCode::Char(' '));
        let session = app.flow.as_ref().unwrap().session();
        assert!(
            session.completed_notes.is_empty(),
            "the first press must not save"
        );
        assert_eq!(session.current_note_index, 0, "nor advance");
        assert!(
            app.status.text_for(StatusId::OutOfTolerance).is_some(),
            "the out-of-tolerance reading must be flagged"
        );

        app.handle_key(KeyCode::Char(' '));
        let completed = &app.flow.as_ref().unwrap().session().completed_notes;
        assert_eq!(completed.len(), 1, "the second press confirms");
        assert!(
            (completed[0].final_cents - 60.9).abs() < 0.5,
            "the real value must be saved, not clamped: {}",
            completed[0].final_cents
        );
        assert!(
            app.status.text_for(StatusId::OutOfTolerance).is_none(),
            "the warning goes away once the note is confirmed"
        );
    }

    #[test]
    fn test_out_of_tolerance_warning_does_not_block_an_in_tune_reading() {
        // The arming belongs to the reading it warned about, not to the note:
        // once the string is pulled inside tolerance, one press confirms.
        let mut app = live_tuning_app(5.0);
        let target = app.current_target_freq().unwrap();
        app.update_pitch(sharp(target, 60.0), 0.9);
        app.handle_key(KeyCode::Char(' ')); // warns

        app.update_pitch(sharp(target, 2.0), 0.9);
        app.handle_key(KeyCode::Char(' '));

        let completed = &app.flow.as_ref().unwrap().session().completed_notes;
        assert_eq!(completed.len(), 1);
        assert!((completed[0].final_cents - 2.0).abs() < 0.5);
    }

    #[test]
    fn test_out_of_tolerance_arming_resets_for_the_next_note() {
        // A warning about one note must not let the next note through on a
        // single press.
        let mut app = live_tuning_app(5.0);
        let target = app.current_target_freq().unwrap();
        app.update_pitch(sharp(target, 60.0), 0.9);
        app.handle_key(KeyCode::Char(' ')); // warns
        app.handle_key(KeyCode::Char(' ')); // confirms: F3 done

        app.handle_key(KeyCode::Char(' ')); // next note, past its mute step
        let target = app.current_target_freq().unwrap();
        app.update_pitch(sharp(target, 60.0), 0.9);
        app.handle_key(KeyCode::Char(' ')); // must warn, not save

        assert_eq!(
            app.flow.as_ref().unwrap().session().completed_notes.len(),
            1,
            "the next note needs its own warning first"
        );
    }

    /// A struck string `cents` from `target`, 1 s into a take of `secs`.
    fn struck(target: f32, cents: f32, secs: f32, sample_rate: u32) -> Vec<f32> {
        let f = target as f64 * 2f64.powf(cents as f64 / 1200.0);
        let n = (secs * sample_rate as f32) as usize;
        (0..n)
            .map(|i| {
                let i0 = sample_rate as usize;
                if i < i0 {
                    return 0.0;
                }
                let t = (i - i0) as f64 / sample_rate as f64;
                let v: f64 = (1..=6)
                    .map(|k| (std::f64::consts::TAU * k as f64 * f * t).sin() / k as f64)
                    .sum();
                (0.2 * v * (-t / 3.0).exp()) as f32
            })
            .collect()
    }

    /// Record every take of the verification under way, string `n` at
    /// `cents[n - 1]` from the note's target, then wait for the report.
    fn record_takes(app: &mut App, cents: &[f32]) {
        let sr = app.sample_rate;
        let target = app.tuning.as_ref().unwrap().note_target();
        let midi = app.tuning.as_ref().unwrap().midi();
        while let Some((take, _, _)) = app.verification.as_ref().unwrap().current() {
            if !matches!(app.verification.as_ref().unwrap().phase(), Phase::Ready) {
                break;
            }
            app.handle_key(KeyCode::Char(' '));
            let c = match take {
                crate::tuning::verification::Take::String(n) => cents[n as usize - 1],
                crate::tuning::verification::Take::Unison => {
                    cents.iter().sum::<f32>() / cents.len() as f32
                }
            };
            app.recorder
                .push(&struck(target, c, take.secs(midi) + 1.0, sr));
            app.tick(Instant::now());
        }
        let started = Instant::now();
        while matches!(app.verification.as_ref().unwrap().phase(), Phase::Analyzing)
            && started.elapsed() < Duration::from_secs(300)
        {
            std::thread::sleep(Duration::from_millis(20));
            app.tick(Instant::now());
        }
    }

    #[test]
    fn test_the_verification_says_which_key_it_hears_before_space() {
        let mut app = App::new();
        app.set_sample_rate(48_000);
        app.stringing = Stringing::parse("C2,G3").unwrap();
        app.verify = true;
        app.mode_select.select(SelectedMode::ConcertPitch);
        app.start_session();
        while app.tuning.as_ref().unwrap().note_name() != "G3" {
            app.skip_note();
        }
        let note = app.current_target_freq().unwrap();
        for _ in 0..3 {
            app.confirm_note();
        }
        app.update_pitch(note, 0.9);
        app.confirm_note();
        app.handle_key(KeyCode::Char('v'));
        assert!(app.verification.is_some());
        app.tick(Instant::now());
        let t = screen_text(&app, 120, 40);
        assert!(t.contains("Check the key: strike G3"), "{t}");
        app.update_pitch(note * 2f32.powf(0.3 / 1200.0 * 10.0), 0.9);
        app.tick(Instant::now());
        let t = screen_text(&app, 120, 40);
        assert!(t.contains("Heard G3: the right key (+3 c)"), "{t}");
        // A semitone up: G#3.
        app.update_pitch(note * 2f32.powf(1.0 / 12.0), 0.9);
        app.tick(Instant::now());
        let t = screen_text(&app, 120, 40);
        assert!(t.contains("Heard G#3, not G3: check the key"), "{t}");
    }

    #[test]
    fn test_a_long_status_message_takes_the_rows_it_needs() {
        assert_eq!(wrapped_rows("short", 20), 1);
        assert_eq!(wrapped_rows("aaaa bbbb cccc", 9), 2);
        assert_eq!(wrapped_rows("aaaa bbbb cccc dddd", 9), 2);
        assert_eq!(wrapped_rows("aaaa bbbb cccc dddd eeee", 9), 3);
        let mut app = concert_app();
        let msg = "Compromise: left string +5.0 c, right string -4.0 c on the needle (its target doesn't change). Now the left string alone (mute the others), then both strings: stop where the unison beats slowest. [Space] verifies again; on its first screen, 2 for the other string";
        app.status
            .upsert(StatusId::SaveError, msg, Severity::Info, None, Instant::now());
        let t = screen_text(&app, 100, 40).replace('\n', " ");
        let squeezed: String = t.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(squeezed.contains("2 for the other string"), "{t}");
        assert!(squeezed.contains("Compromise: left string +5.0 c"), "{t}");
    }

    #[test]
    fn test_verify_note_records_each_string_then_tunes_again_or_goes_on() {
        let mut app = App::new();
        app.set_sample_rate(48_000);
        app.stringing = Stringing::parse("C2,G3").unwrap();
        app.verify = true;
        app.mode_select.select(SelectedMode::ConcertPitch);
        app.start_session();
        while app.tuning.as_ref().unwrap().note_name() != "G3" {
            app.skip_note();
        }
        let note = app.current_target_freq().unwrap();
        app.confirm_note(); // mute -> center
        app.update_pitch(note, 0.9);
        app.confirm_note(); // center -> left
        app.confirm_note(); // left -> right
        app.update_pitch(note, 0.9);
        let before = app.flow.as_ref().unwrap().session().completed_notes.len();
        app.confirm_note(); // last string: the "tuned" screen
        assert!(app.tuned);
        assert!(app.verification.is_none(), "no verification by itself");
        app.tick(Instant::now());
        let text = screen_text(&app, 120, 40);
        assert!(text.contains("G3 · tuned"), "{text}");
        assert!(text.contains("center string"), "{text}");
        assert!(text.contains("right string, with the center"), "{text}");
        assert!(text.contains("[V] Verify it  [N] Done, next note"), "{text}");
        app.handle_key(KeyCode::Char('v'));
        assert!(app.verification.is_some());
        assert_eq!(
            app.flow.as_ref().unwrap().session().completed_notes.len(),
            before,
            "nothing recorded before the report"
        );
        app.tick(Instant::now());
        let text = screen_text(&app, 100, 40);
        assert!(text.contains("Verify G3 · take 1 of 4"), "{text}");
        assert!(text.contains("[Space] Record"), "{text}");
        assert!(!text.contains("[1-3]"), "{text}");

        // Readings are ignored while verifying (no needle, no beep).
        let off = note * 2f32.powf(30.0 / 1200.0);
        app.update_pitch(off, 0.9);
        assert!(app.tuning.as_ref().unwrap().cents().abs() < 0.01);

        // The center string 3 c low: the report sends it back.
        record_takes(&mut app, &[0.0, -3.0, 0.2]);
        let report = app.verification.as_ref().unwrap().report().cloned();
        let report = report.unwrap_or_else(|| {
            panic!(
                "no report: {:?}",
                app.verification.as_ref().unwrap().phase()
            )
        });
        assert_eq!(report.advice.len(), 1, "{report:?}");
        assert_eq!(report.advice[0].string, 2);
        app.tick(Instant::now());
        assert_eq!(app.verifications.latest(55), Some(&report), "kept");
        let text = screen_text(&app, 120, 40);
        assert!(text.contains("Touch up the center string: "), "{text}");
        assert!(
            text.contains("[N] Done, next note  [Enter] Tune it again"),
            "{text}"
        );

        // Enter: G3 again, from its first string.
        app.handle_key(KeyCode::Enter);
        assert!(app.verification.is_none());
        let tuning = app.tuning.as_ref().unwrap();
        assert_eq!(tuning.note_name(), "G3");
        assert_eq!(
            tuning.tuning_step(),
            Some(crate::ui::components::instructions::TuningStep::MuteOuter)
        );
        assert_eq!(
            app.flow.as_ref().unwrap().session().completed_notes.len(),
            before
        );
        for _ in 0..3 {
            app.update_pitch(note, 0.9);
            app.confirm_note();
        }
        app.update_pitch(note, 0.9);
        app.confirm_note();
        app.handle_key(KeyCode::Char('v'));
        record_takes(&mut app, &[0.0, 0.1, 0.2]);
        let report = app.verification.as_ref().unwrap().report().cloned();
        assert!(report.as_ref().is_some_and(Report::is_ok), "{report:?}");

        // N: done, with the report.
        app.handle_key(KeyCode::Char('n'));
        let session = app.flow.as_ref().unwrap().session();
        assert_eq!(session.completed_notes.len(), before + 1);
        let saved = session.completed_notes.last().unwrap();
        assert_eq!(saved.note, "G3");
        let verified = saved.verification.as_ref().expect("the report is kept");
        assert_eq!(verified.readings.len(), 3);
        assert!(
            (saved.final_cents as f64 - verified.unison_cents.unwrap()).abs() < 0.01,
            "the verified unison is saved"
        );
        assert_ne!(app.tuning.as_ref().unwrap().note_name(), "G3");
    }

    #[test]
    fn test_the_tuned_screen_goes_on_or_back() {
        let mut app = App::new();
        app.set_sample_rate(48_000);
        app.verify = true;
        app.mode_select.select(SelectedMode::ConcertPitch);
        app.start_session();
        // A single-string note.
        while app.tuning.as_ref().unwrap().string_count() > 1 {
            app.skip_note();
        }
        let name = app.tuning.as_ref().unwrap().note_name().to_string();
        let note = app.current_target_freq().unwrap();
        app.update_pitch(note * 2f32.powf(0.4 / 1200.0), 0.9);
        app.confirm_note();
        assert!(app.tuned);
        // B: back to the note.
        app.handle_key(KeyCode::Char('b'));
        assert!(!app.tuned);
        assert_eq!(app.state(), AppState::Tuning);
        assert_eq!(app.tuning.as_ref().unwrap().note_name(), name);
        // Esc out of its verification: back to the note too.
        app.confirm_note();
        app.handle_key(KeyCode::Char('v'));
        assert!(app.verification.is_some());
        app.handle_key(KeyCode::Esc);
        assert!(app.verification.is_none());
        assert!(!app.tuned);
        assert_eq!(app.tuning.as_ref().unwrap().note_name(), name);
        // N: the needle's value, no verification.
        app.confirm_note();
        app.handle_key(KeyCode::Char('n'));
        let saved = app
            .flow
            .as_ref()
            .unwrap()
            .session()
            .completed_notes
            .last()
            .cloned();
        let saved = saved.expect("N records the needle's value");
        assert!((saved.final_cents - 0.4).abs() < 0.05);
        assert!(saved.verification.is_none());
    }

    /// D#2's report of 18 Dec. 2026, 18h25: strings lined up on the
    /// needle, overtones apart (a compromise +5.0 / -4.0).
    pub(super) fn d_sharp_2_report() -> Report {
        serde_json::from_value(serde_json::json!({
            "note": "D#2", "midi": 39, "target_hz": 77.24, "strings": 2,
            "tolerance": 2.0,
            "readings": [
                {"string": 1, "cents": -0.69, "source": "needle"},
                {"string": 2, "cents": 0.66, "source": "needle"}
            ],
            "unison_cents": null, "unison_gap": 13.0, "beats_measurable": true,
            "advice": [],
            "overtone_gaps": [[2, -1.4], [3, -5.2], [4, -9.0], [5, -13.4]],
            "recordings": null,
            "at": "2026-12-18T23:25:00Z"
        }))
        .unwrap()
    }

    #[test]
    fn test_a_kept_compromise_shows_under_the_needle() {
        let mut app = App::new();
        app.stringing = Stringing::parse("C2,G3").unwrap();
        app.mode_select.select(SelectedMode::ConcertPitch);
        app.start_session();
        app.verifications.keep(d_sharp_2_report());
        while app.tuning.as_ref().unwrap().note_name() != "D#2" {
            app.skip_note();
        }
        let t = screen_text(&app, 120, 40).replace('\n', " ");
        let t: String = t.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(t.contains("Compromise (verification of 18 Dec. "), "{t}");
        assert!(
            t.contains("left string +5.0 c, right string -4.0 c, each alone on the needle"),
            "{t}"
        );
        // Another note: nothing.
        app.skip_note();
        let t = screen_text(&app, 120, 40);
        assert!(!t.contains("Compromise ("), "{t}");
    }

    #[test]
    fn test_check_piano_verifies_key_after_key() {
        let mut app = App::new();
        app.set_sample_rate(48_000);
        app.stringing = Stringing::parse("C2,G3").unwrap();
        app.mode_select.select(SelectedMode::Check);
        app.start_session();
        assert_eq!(app.state, AppState::Checkup);
        let v = app.verification.as_ref().expect("A0 first");
        assert_eq!((v.midi, v.strings), (21, 1));
        let help = &app.tour_panel.as_ref().unwrap().help;
        assert!(help.contains("[S] Skip this note"), "{help}");
        // The microphone listens around the key's target.
        assert!(app.current_target_freq().is_some_and(|f| (f - 27.5).abs() < 1.0));
        // S skips it: A#0 next.
        app.handle_key(KeyCode::Char('s'));
        assert_eq!(app.verification.as_ref().unwrap().midi, 22);
        assert_eq!(app.tour.as_ref().unwrap().skipped, vec![21]);
        // Space records its first take.
        app.handle_key(KeyCode::Char(' '));
        assert!(matches!(app.verification.as_ref().unwrap().phase(), Phase::Recording));
        // Esc stops, back to the menu.
        app.handle_key(KeyCode::Esc);
        assert_eq!(app.state, AppState::ModeSelect);
        assert!(app.tour.is_none() && app.verification.is_none());
    }

    #[test]
    fn test_record_a_chord_is_a_detour() {
        let mut app = App::new();
        app.set_sample_rate(48_000);
        app.mode_select.select(SelectedMode::ConcertPitch);
        app.start_session();
        while app.tuning.as_ref().unwrap().note_name() != "E2" {
            app.skip_note();
        }
        // C: the form, on the major triad of the note on screen.
        app.handle_key(KeyCode::Char('c'));
        assert_eq!(app.chord_form.as_ref().unwrap().text(), "E2-G#2-B2");
        // Its keys are text: q doesn't quit.
        app.handle_key(KeyCode::Char('q'));
        assert!(app.chord_form.is_some());
        app.handle_key(KeyCode::Backspace);
        app.handle_key(KeyCode::Enter);
        let c = app.chord_recording.as_ref().expect("Enter starts the recording");
        assert_eq!(c.chord.name(), "E2-G#2-B2");
        assert!(app.tuning.as_ref().unwrap().has_panel());
        // No needle while recording; Esc comes back to the note.
        app.handle_key(KeyCode::Esc);
        assert!(app.chord_recording.is_none());
        assert!(!app.tuning.as_ref().unwrap().has_panel());
        assert_eq!(app.tuning.as_ref().unwrap().note_name(), "E2");
    }

    #[test]
    fn test_verify_note_is_a_detour_like_fix_note() {
        let mut app = App::new();
        app.set_sample_rate(48_000);
        app.stringing = Stringing::parse("C2,G3").unwrap();
        // The option is off: V still verifies.
        app.verify = false;
        app.mode_select.select(SelectedMode::ConcertPitch);
        app.start_session();
        while app.tuning.as_ref().unwrap().note_name() != "G3" {
            app.skip_note();
        }
        let note = app.current_target_freq().unwrap();
        for _ in 0..3 {
            app.confirm_note();
        }
        app.update_pitch(note, 0.9);
        app.confirm_note(); // G3 recorded, no verification: the option is off
        assert!(app.verification.is_none());
        let session_note = app.tuning.as_ref().unwrap().note_name().to_string();
        assert_ne!(session_note, "G3");

        // V: the list opens on the note just tuned.
        app.handle_key(KeyCode::Char('v'));
        let form = app.fix_form.as_ref().expect("V opens the list");
        assert!(form.is_verify());
        assert_eq!(form.midi(), 55, "G3, just tuned");
        app.handle_key(KeyCode::Enter);
        assert!(app.fix_form.is_none());
        assert!(app.tuning.as_ref().unwrap().is_fix());
        assert!(app.verification.is_some(), "Enter starts verifying at once");
        app.tick(Instant::now());
        let text = screen_text(&app, 120, 40);
        assert!(text.contains("Verify: G3"), "{text}");

        // A bad unison take: B on the report records it alone again.
        record_takes(&mut app, &[0.0, -3.0, 0.2]);
        assert!(app.verification.as_ref().unwrap().report().is_some());
        app.handle_key(KeyCode::Char('b'));
        let v = app.verification.as_ref().unwrap();
        assert_eq!(
            v.current(),
            Some((crate::tuning::verification::Take::Unison, 4, 4))
        );
        record_takes(&mut app, &[0.0, -3.0, 0.2]);
        let report = app
            .verification
            .as_ref()
            .unwrap()
            .report()
            .cloned()
            .unwrap();
        assert_eq!(report.advice.len(), 1);
        assert_eq!(report.advice[0].string, 2);

        app.tick(Instant::now());
        let text = screen_text(&app, 120, 40);
        assert!(
            text.contains("[F] Fix this note  [Enter] Back to the session"),
            "{text}"
        );

        // F: G3 fixed at once, from its first string, no list.
        app.handle_key(KeyCode::Char('f'));
        assert!(app.verification.is_none());
        assert!(app.fix_form.is_none());
        let tuning = app.tuning.as_ref().unwrap();
        assert!(tuning.is_fix(), "still in the detour");
        assert_eq!(tuning.note_name(), "G3");
        assert_eq!(
            tuning.tuning_step(),
            Some(crate::ui::components::instructions::TuningStep::MuteOuter)
        );
        for _ in 0..4 {
            app.update_pitch(note, 0.9);
            app.confirm_note();
        }
        assert!(app.tuned, "the fix's \"tuned\" screen, although the option is off");
        app.handle_key(KeyCode::Char('v'));
        assert!(app.verification.is_some());
        record_takes(&mut app, &[0.0, 0.1, 0.2]);
        assert!(app.verification.as_ref().unwrap().report().is_some());

        // Enter: back to the session's note, the report kept on G3.
        app.handle_key(KeyCode::Enter);
        assert!(app.verification.is_none());
        let tuning = app.tuning.as_ref().unwrap();
        assert!(!tuning.is_fix());
        assert_eq!(tuning.note_name(), session_note);
        let g3 = app
            .flow
            .as_ref()
            .unwrap()
            .session()
            .completed_notes
            .iter()
            .rev()
            .find(|n| n.midi == 55)
            .cloned()
            .unwrap();
        assert!(g3.verification.is_some(), "the report is kept on G3");

        // Esc during a detour's verification: back to the session at once.
        app.handle_key(KeyCode::Char('v'));
        app.handle_key(KeyCode::Enter);
        assert!(app.verification.is_some());
        app.handle_key(KeyCode::Esc);
        assert!(app.verification.is_none());
        assert!(!app.tuning.as_ref().unwrap().is_fix());
        assert_eq!(app.tuning.as_ref().unwrap().note_name(), session_note);
    }

    #[test]
    fn test_verifying_the_session_note_with_v_counts_it_with_n() {
        let mut app = App::new();
        app.set_sample_rate(48_000);
        app.stringing = Stringing::parse("C2,G3").unwrap();
        app.mode_select.select(SelectedMode::ConcertPitch);
        app.start_session();
        while app.tuning.as_ref().unwrap().note_name() != "G3" {
            app.skip_note();
        }
        let before = app.flow.as_ref().unwrap().session().completed_notes.len();
        // V on the session's own note, before tuning it.
        app.handle_key(KeyCode::Char('v'));
        app.handle_key(KeyCode::Enter);
        assert!(app.verification.is_some());
        record_takes(&mut app, &[0.0, 0.1, 0.2]);
        app.tick(Instant::now());
        let text = screen_text(&app, 120, 40);
        assert!(
            text.contains("[N] Done, next note  [Enter] Tune it again"),
            "{text}"
        );
        // Enter: back to the session on G3, to tune it.
        app.handle_key(KeyCode::Enter);
        let tuning = app.tuning.as_ref().unwrap();
        assert!(!tuning.is_fix());
        assert_eq!(tuning.note_name(), "G3");
        // V again, then N: G3 done in the session.
        app.handle_key(KeyCode::Char('v'));
        app.handle_key(KeyCode::Enter);
        record_takes(&mut app, &[0.0, 0.1, 0.2]);
        app.handle_key(KeyCode::Char('n'));
        let session = app.flow.as_ref().unwrap().session();
        assert_eq!(session.completed_notes.len(), before + 1);
        let saved = session.completed_notes.last().unwrap();
        assert_eq!(saved.note, "G3");
        assert!(saved.verification.is_some());
        assert_ne!(app.tuning.as_ref().unwrap().note_name(), "G3");
    }

    #[test]
    fn test_unison_by_needle_saves_the_note_against_its_target() {
        let mut app = App::new();
        app.stringing = Stringing::parse("C2,G3").unwrap();
        app.unison = UnisonMethod::Needle;
        app.mode_select.select(SelectedMode::ConcertPitch);
        app.start_session();
        while app
            .flow
            .as_ref()
            .unwrap()
            .current_note()
            .unwrap()
            .display_name
            != "G3"
        {
            app.skip_note();
        }
        let note = app.current_target_freq().unwrap();
        let at = |c: f32| note * 2f32.powf(c / 1200.0);
        app.confirm_note(); // mute -> center
        app.update_pitch(at(-1.0), 0.9);
        app.confirm_note(); // center -> left: target = the center's reading
        let left_target = app.current_target_freq().unwrap();
        assert!((1200.0 * (left_target / note).log2() + 1.0).abs() < 0.05);
        app.update_pitch(at(-0.8), 0.9);
        let cents = app.tuning.as_ref().unwrap().cents();
        assert!((cents - 0.2).abs() < 0.05, "needle vs the center: {cents}");
        app.confirm_note(); // left -> right
        app.update_pitch(at(-1.2), 0.9);
        let before = app.flow.as_ref().unwrap().session().completed_notes.len();
        app.confirm_note(); // the note is saved
        let session = app.flow.as_ref().unwrap().session();
        assert_eq!(session.completed_notes.len(), before + 1);
        let saved = session.completed_notes.last().unwrap();
        assert_eq!(saved.note, "G3");
        assert!(
            (saved.final_cents + 1.2).abs() < 0.05,
            "vs the note's target: {}",
            saved.final_cents
        );

        let rows = app.settings_rows();
        let (_, source, value) = rows.iter().find(|r| r.0 == "Unisons").unwrap();
        assert_eq!(*source, "--unison");
        assert!(value.starts_with("by needle"), "{value}");
    }

    #[test]
    fn test_tuning_steps_follow_the_pianos_stringing() {
        let mut app = App::new();
        app.stringing = Stringing::parse("C2,G3").unwrap();
        app.mode_select.select(SelectedMode::ConcertPitch);
        app.start_session();
        let steps_of = |app: &mut App, name: &str| {
            let midi = (21..=108u8)
                .find(|m| crate::tuning::pitch_advice::note_name(*m) == name)
                .unwrap();
            while app.flow.as_ref().unwrap().current_note().unwrap().midi != midi {
                app.skip_note();
            }
            let tuning = app.tuning.as_ref().unwrap();
            tuning.tuning_step().map(|s| s.total_steps()).unwrap_or(1)
        };
        assert_eq!(steps_of(&mut app, "G3"), 4, "G3: 3 strings on this piano");
        let mut app = App::new();
        app.stringing = Stringing::parse("C2,G3").unwrap();
        app.mode_select.select(SelectedMode::ConcertPitch);
        app.start_session();
        assert_eq!(steps_of(&mut app, "B1"), 1, "B1: 1 string");

        // Fix note too.
        type_fix(&mut app, "G#3");
        app.handle_key(KeyCode::Enter);
        let step = app.tuning.as_ref().unwrap().tuning_step().unwrap();
        assert_eq!(step.total_steps(), 4);

        // And the settings overlay says it.
        let rows = app.settings_rows();
        let (_, source, value) = rows.iter().find(|r| r.0 == "Strings").unwrap();
        assert_eq!(*source, "--strings");
        assert_eq!(value, "1 string up to B1, 2 from C2, 3 from G3");
    }

    #[test]
    fn test_worst_notes_first_finishes_after_its_last_note() {
        // A shorter list than the keyboard (notes already in tune left
        // out): Space on the last note's last string ends the session, it
        // doesn't stay on that note.
        let mut deviations = vec![Some(0.5f32); 88];
        deviations[18] = Some(-12.0); // D#2, a bichord
        deviations[64] = Some(-6.0);
        let order = TuningOrder::from_deviations_beyond(&deviations, 3.0);
        let len = order.len();
        assert!(len < 88);
        let mut app = App::new();
        app.start_tuning(TuningMode::Profile, order);
        for _ in 0..len {
            assert_eq!(app.state(), AppState::Tuning);
            confirm_note_fully(&mut app);
        }
        assert_eq!(app.state(), AppState::Complete);
        let session = app.flow.as_ref().unwrap().session();
        assert_eq!(session.completed_notes.len(), len);
        assert!(session.is_complete());
    }

    #[test]
    fn test_finished_session_is_marked_complete() {
        let mut app = concert_app();

        // Skip through to the last note (index 87) via the real state
        // machine rather than poking internals directly.
        for _ in 0..87 {
            app.skip_note();
        }
        confirm_note_fully(&mut app);

        assert_eq!(app.state(), AppState::Complete);
        let session = app
            .flow
            .as_ref()
            .expect("session retained on finish")
            .session();
        assert_eq!(session.current_note_index, 88);
        assert!(
            session.is_complete(),
            "a finished session must not be resumable"
        );
    }

    #[test]
    fn test_stretch_applied_to_targets() {
        let app = App::new();

        // Railsback: bass flat of pure ET, treble sharp
        assert!(app.target_for_midi(21) < app.temperament.frequency(21));
        assert!(app.target_for_midi(108) > app.temperament.frequency(108));

        // Small near the temperament zone
        let a4_delta = (app.target_for_midi(69) - app.temperament.frequency(69)).abs();
        assert!(a4_delta < 1.0);
    }

    #[test]
    fn test_stretch_can_be_disabled() {
        let mut app = App::new();
        app.set_stretch_mode(StretchMode::Off);
        assert_eq!(app.target_for_midi(21), app.temperament.frequency(21));
        assert_eq!(app.target_for_midi(108), app.temperament.frequency(108));
    }

    #[test]
    fn test_with_config_off_yields_no_stretch() {
        let config = EffectiveConfig {
            stretch: StretchMode::Off,
            ..test_config(440.0)
        };
        let app = App::with_config(&config);
        assert!(app.stretch.is_none());
    }

    #[test]
    fn test_target_curve_sets_the_targets() {
        let config = EffectiveConfig {
            stretch: StretchMode::Railsback,
            target_curve: Some(StretchCurve::from_table("A0,-35\nA4,0\nC8,40\n").unwrap()),
            ..test_config(440.0)
        };
        let app = App::with_config(&config);
        let cents = |midi: u8| {
            1200.0 * (app.target_for_midi(midi) / app.temperament.frequency(midi)).log2()
        };
        assert!((cents(21) + 35.0).abs() < 0.01, "A0 at {} c", cents(21));
        assert!(cents(69).abs() < 0.01);
        assert!((cents(108) - 40.0).abs() < 0.01);
    }

    #[test]
    fn test_target_curve_survives_a_loaded_profile() {
        // Profile mode re-resolves the curve once profiling ends; the file
        // given on the command line must still win.
        let config = EffectiveConfig {
            stretch: StretchMode::Profile,
            target_curve: Some(StretchCurve::from_table("A0,-35\nC8,40\n").unwrap()),
            ..test_config(440.0)
        };
        let mut app = App::with_config(&config);
        app.profile = Some(PianoProfile::new());
        app.recompute_stretch();
        assert_eq!(app.stretch.as_ref().unwrap().offset_cents(21), -35.0);
    }

    #[test]
    fn test_with_config_railsback_yields_railsback_curve() {
        let config = EffectiveConfig {
            stretch: StretchMode::Railsback,
            ..test_config(440.0)
        };
        let app = App::with_config(&config);
        assert_eq!(
            app.stretch.as_ref().unwrap().offset_cents(21),
            StretchCurve::railsback_default().offset_cents(21)
        );
    }

    #[test]
    fn test_with_config_profile_without_loaded_profile_falls_back_to_railsback() {
        let config = EffectiveConfig {
            stretch: StretchMode::Profile,
            ..test_config(440.0)
        };
        let app = App::with_config(&config);
        assert_eq!(
            app.stretch.as_ref().unwrap().offset_cents(21),
            StretchCurve::railsback_default().offset_cents(21)
        );
    }

    /// A profile of a stiff-string piano with partials on every key.
    fn stiff_profile() -> PianoProfile {
        let mut profile = PianoProfile::new();
        for i in 0..88u8 {
            let midi = i + 21;
            let bass = ((69.0 - midi as f32) / 48.0).max(0.0);
            let treble = ((midi as f32 - 69.0) / 39.0).max(0.0);
            let b = 0.0002 + 0.0006 * bass * bass + 0.0006 * treble * treble;
            let f0 = 440.0 * 2f32.powf((midi as f32 - 69.0) / 12.0);
            let partials: Vec<crate::audio::Partial> = (1..=6u16)
                .map(|n| {
                    let nf = n as f32;
                    crate::audio::Partial {
                        n,
                        freq_hz: nf * f0 * (1.0 + b * nf * nf).sqrt(),
                        amplitude: 1.0 / nf,
                    }
                })
                .collect();
            profile.record_note_with_partials(midi, f0, 0.0, partials);
        }
        profile
    }

    #[test]
    fn test_profile_order_uses_the_final_targets_not_the_recorded_cents() {
        // Every note sits exactly on the register target except D6, 9 c
        // flat; the recorded cents (as if measured against Railsback) make
        // the bass look far worse.
        let stiff = stiff_profile();
        let mut app = App::new();
        app.set_stretch_mode(StretchMode::Register);
        app.profile = Some(stiff.clone());
        app.recompute_stretch();

        let d6 = 86 - 21;
        let mut profile = PianoProfile::new();
        for (i, stiff_note) in stiff.notes.iter().enumerate() {
            let midi = 21 + i as u8;
            let target = app.target_for_midi(midi);
            let freq = if i == d6 {
                target * 2f32.powf(-9.0 / 1200.0)
            } else {
                target
            };
            let recorded = if i < 15 { -20.0 } else { 0.0 };
            let partials = stiff_note.as_ref().unwrap().partials.clone();
            profile.record_note_with_partials(midi, freq, recorded, partials);
        }

        let order = app.profile_order(&profile, 0.0);
        assert_eq!(
            order.indices()[13],
            d6,
            "D6 is the only note off its final target, so it comes first after the temperament octave"
        );
        // The recorded cents alone would have put the bass first.
        assert!(TuningOrder::from_profile(&profile).indices()[13] < 15);
    }

    #[test]
    fn test_cli_profile_drives_register_stretch_from_the_start() {
        let profile = stiff_profile();
        let expected = StretchCurve::from_profile_register(&profile).unwrap();
        let config = EffectiveConfig {
            stretch: StretchMode::Register,
            profile_path: Some(std::path::PathBuf::from("/profiles/piano.json")),
            profile: Some(profile),
            ..test_config(440.0)
        };
        let app = App::with_config(&config);
        let stretch = app.stretch.as_ref().unwrap();
        for midi in [21, 45, 69, 96, 108] {
            assert_eq!(stretch.offset_cents(midi), expected.offset_cents(midi));
        }
        assert!(app
            .status
            .text_for(StatusId::ProfileStretch)
            .is_some_and(|t| t.contains("register") && t.contains("piano.json")));
    }

    /// App with `stiff_profile`, a tuning file whose curve is on, and
    /// `register` as its stretch mode, on the menu.
    fn app_with_curve_and_profile() -> App {
        let curve_text = "A0, -35\nA4, 0\nC8, 40\n";
        let config = EffectiveConfig {
            stretch: StretchMode::Register,
            target_curve_path: Some(std::path::PathBuf::from("/x/retouche-5c.csv")),
            target_curve: Some(StretchCurve::from_table(curve_text).unwrap()),
            profile_path: Some(std::path::PathBuf::from("/profiles/piano.json")),
            profile: Some(stiff_profile()),
            ..test_config(440.0)
        };
        let mut app = App::with_config(&config);
        let mut settings = crate::tuning::tuning_file::TuningSettings {
            a4: 440.0,
            tolerance: 2.0,
            max_deviation: 80.0,
            raise_cap: 5.0,
            raise_wait_days: 21,
            touch_up: 3.0,
            stringing: Default::default(),
            unison: Default::default(),
            stretch: StretchMode::Register,
            beep: false,
            verify: false,
            keep_recordings: false,
            quick_mode: false,
            target_curve: None,
            profile: None,
        };
        settings.target_curve = Some(crate::tuning::tuning_file::StoredCurve {
            source: "/x/retouche-5c.csv".into(),
            content: curve_text.into(),
            enabled: true,
        });
        app.current_file = Some(crate::tuning::tuning_file::TuningFile::new(
            "Piano", "", settings,
        ));
        app.sync_menu_profile();
        app
    }

    fn ctrl_s() -> KeyEvent {
        KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL)
    }

    #[test]
    fn test_review_profile_switches_from_the_curve_to_register_and_back() {
        let mut app = app_with_curve_and_profile();
        assert!(app.custom_curve.is_some());

        // Menu: Review profile, right after Profile Piano.
        app.mode_select.select(SelectedMode::Profile);
        app.handle_key(KeyCode::Down);
        assert!(app.mode_select.is_review_profile_selected());
        app.handle_key(KeyCode::Enter);
        assert_eq!(app.state(), AppState::A4Advice);
        let text = screen_text(&app, 80, 24);
        assert!(text.contains("Review profile"), "{text}");
        assert!(
            text.contains("curve retouche-5c.csv"),
            "the one in use: {text}"
        );

        // Esc: nothing changed.
        app.handle_key(KeyCode::Esc);
        assert_eq!(app.state(), AppState::ModeSelect);
        assert!(app.custom_curve.is_some());

        // Targets → register (first), Ctrl+S: the curve is kept, off.
        app.open_profile_review();
        app.handle_key(KeyCode::Up);
        app.handle_key(KeyCode::Right);
        let text = screen_text(&app, 80, 24);
        assert!(text.contains("◀ register ▶"), "{text}");
        assert!(text.contains("curve file kept, off"), "{text}");
        app.handle_key_event(ctrl_s());
        assert_eq!(app.state(), AppState::ModeSelect);
        assert!(app.custom_curve.is_none());
        assert_eq!(app.stretch_mode, StretchMode::Register);
        let expected = StretchCurve::from_profile_register(&stiff_profile()).unwrap();
        assert_eq!(
            app.stretch.as_ref().unwrap().offset_cents(21),
            expected.offset_cents(21)
        );
        let stored = app.stored_curve().unwrap();
        assert!(!stored.enabled, "kept, off");
        assert!(screen_text(&app, 80, 24)
            .lines()
            .next()
            .unwrap()
            .contains("Targets: register"));

        // And back to the curve.
        app.open_profile_review();
        app.handle_key(KeyCode::Up);
        app.handle_key(KeyCode::Left);
        app.handle_key_event(ctrl_s());
        assert!(app.custom_curve.is_some());
        assert!(app.stored_curve().unwrap().enabled);
        assert!((app.stretch.as_ref().unwrap().offset_cents(21) + 35.0).abs() < 1e-3);
    }

    #[test]
    fn test_targets_choice_recomputes_the_recommendation() {
        let mut app = app_with_curve_and_profile();
        app.open_profile_review();
        let screen = app.a4_advice.as_ref().unwrap();
        let with_curve = screen.recommended();
        app.handle_key(KeyCode::Up);
        app.handle_key(KeyCode::Left); // off (equal temperament)
        let off = app.a4_advice.as_ref().unwrap().recommended();
        assert_ne!(
            with_curve, off,
            "the targets change what the piano's pitch is"
        );
        let text = screen_text(&app, 80, 24);
        assert!(text.contains("◀ off ▶"), "{text}");
        assert!(text.contains("By register"), "{text}");
        assert!(text.contains("Strings move"), "{text}");
    }

    #[test]
    fn test_cli_profile_drives_wide_stretch() {
        let profile = stiff_profile();
        let expected = StretchCurve::from_profile_wide(&profile).unwrap();
        let register = StretchCurve::from_profile_register(&profile).unwrap();
        let config = EffectiveConfig {
            stretch: StretchMode::Wide,
            profile_path: Some(std::path::PathBuf::from("piano.json")),
            profile: Some(profile),
            ..test_config(440.0)
        };
        let app = App::with_config(&config);
        let stretch = app.stretch.as_ref().unwrap();
        assert_eq!(stretch.offset_cents(21), expected.offset_cents(21));
        assert!(stretch.offset_cents(21) < register.offset_cents(21));
        assert!(app
            .status
            .text_for(StatusId::ProfileStretch)
            .is_some_and(|t| t.contains("wide")));
    }

    #[test]
    fn test_cli_profile_comes_back_for_the_next_session() {
        let profile = stiff_profile();
        let expected = StretchCurve::from_profile_register(&profile).unwrap();
        let config = EffectiveConfig {
            stretch: StretchMode::Register,
            profile_path: Some(std::path::PathBuf::from("piano.json")),
            profile: Some(profile),
            ..test_config(440.0)
        };
        let mut app = App::with_config(&config);
        app.profile = None;
        app.recompute_stretch();
        app.reset();
        assert_eq!(
            app.stretch.as_ref().unwrap().offset_cents(21),
            expected.offset_cents(21)
        );
    }

    fn register_app_without_profile() -> App {
        let config = EffectiveConfig {
            stretch: StretchMode::Register,
            ..test_config(440.0)
        };
        App::with_config(&config)
    }

    #[test]
    fn test_register_without_profile_warns_and_blocks_tuning() {
        let app = register_app_without_profile();
        assert!(app
            .status
            .text_for(StatusId::ProfileStretch)
            .is_some_and(|t| t.contains("needs a profile")));
        assert!(app.stretch_error().is_some());
    }

    #[test]
    fn test_register_without_profile_refuses_concert_and_quick() {
        for mode in [SelectedMode::ConcertPitch, SelectedMode::QuickTune] {
            let mut app = register_app_without_profile();
            app.mode_select.select(mode);
            app.handle_key(KeyCode::Enter);
            assert_eq!(app.state, AppState::ModeSelect, "{:?} must not start", mode);
            assert!(app.flow.is_none());
            assert!(app
                .status
                .text_for(StatusId::StretchUnavailable)
                .is_some_and(|t| t.contains("needs a profile")));
        }
    }

    #[test]
    fn test_register_without_profile_still_allows_profiling() {
        let mut app = register_app_without_profile();
        app.mode_select.select(SelectedMode::Profile);
        app.handle_key(KeyCode::Enter);
        assert_eq!(app.state, AppState::Profiling);
    }

    #[test]
    fn test_unfittable_profile_refuses_tuning_after_profiling() {
        // A profile with three notes can't be fitted: tuning must not start
        // on the Railsback fallback.
        let mut app = register_app_without_profile();
        let mut thin = PianoProfile::new();
        for (i, note) in stiff_profile().notes.into_iter().enumerate() {
            if i % 30 == 0 {
                thin.notes[i] = note;
            }
        }
        app.profile = Some(thin);
        app.recompute_stretch();
        assert!(app.stretch_error().is_some_and(|e| e.contains("Can't fit")));
        app.start_tuning(TuningMode::Profile, TuningOrder::new());
        assert_eq!(app.state, AppState::ModeSelect);
        assert!(app.flow.is_none());
    }

    #[test]
    fn test_fitted_profile_clears_the_block() {
        let mut app = register_app_without_profile();
        app.profile = Some(stiff_profile());
        app.recompute_stretch();
        assert!(app.stretch_error().is_none());
        app.start_tuning(TuningMode::Concert, TuningOrder::new());
        assert_eq!(app.state, AppState::Tuning);
        let expected = StretchCurve::from_profile_register(&stiff_profile()).unwrap();
        assert_eq!(
            app.stretch.as_ref().unwrap().offset_cents(21),
            expected.offset_cents(21)
        );
    }

    #[test]
    fn test_railsback_and_target_curve_never_block() {
        let mut app = App::new();
        app.set_stretch_mode(StretchMode::Railsback);
        assert!(app.stretch_error().is_none());
        let config = EffectiveConfig {
            stretch: StretchMode::Register,
            target_curve: Some(StretchCurve::railsback_default()),
            ..test_config(440.0)
        };
        assert!(App::with_config(&config).stretch_error().is_none());
    }

    #[test]
    fn test_profile_mode_uses_fitted_curve_once_profile_is_loaded() {
        let config = EffectiveConfig {
            stretch: StretchMode::Profile,
            ..test_config(440.0)
        };
        let mut app = App::with_config(&config);

        // A profile carrying partials across the keyboard yields the fitted
        // per-piano inharmonicity curve (issue #23).
        let mut profile = PianoProfile::new();
        for i in 0..88u8 {
            let midi = i + 21;
            let bass = ((69.0 - midi as f32) / 48.0).max(0.0);
            let treble = ((midi as f32 - 69.0) / 39.0).max(0.0);
            let b = 0.0002 + 0.0006 * bass * bass + 0.0006 * treble * treble;
            let f0 = 440.0 * 2f32.powf((midi as f32 - 69.0) / 12.0);
            let partials: Vec<crate::audio::Partial> = (1..=6u16)
                .map(|n| {
                    let nf = n as f32;
                    crate::audio::Partial {
                        n,
                        freq_hz: nf * f0 * (1.0 + b * nf * nf).sqrt(),
                        amplitude: 1.0 / nf,
                    }
                })
                .collect();
            profile.record_note_with_partials(midi, f0, 0.0, partials);
        }
        app.profile = Some(profile);
        app.recompute_stretch();

        let stretch = app.stretch.as_ref().unwrap();
        assert!(stretch.offset_cents(21) < 0.0, "A0 fitted flat");
        assert!(stretch.offset_cents(108) > 0.0, "C8 fitted sharp");
        // The fitted curve, not the Railsback fallback.
        assert_ne!(
            stretch.offset_cents(21),
            StretchCurve::railsback_default().offset_cents(21)
        );
    }

    #[test]
    fn test_profile_mode_without_partials_falls_back_to_railsback() {
        let config = EffectiveConfig {
            stretch: StretchMode::Profile,
            ..test_config(440.0)
        };
        let mut app = App::with_config(&config);

        // A legacy profile (no partials) can't be fit; Profile mode resolves
        // to the Railsback default rather than a flat/zero curve.
        let mut profile = PianoProfile::new();
        profile.record_note(21, 27.0, -12.5);
        app.profile = Some(profile);
        app.recompute_stretch();

        assert_eq!(
            app.stretch.as_ref().unwrap().offset_cents(21),
            StretchCurve::railsback_default().offset_cents(21)
        );
    }

    #[test]
    fn test_partial_profile_still_fits_a_stretch_curve() {
        // Issue #87: a profile autosaved partway through the keyboard has
        // fewer than 88 notes filled in, and must still be usable by
        // `--stretch profile` - fitted from what was measured, not dropped.
        let config = EffectiveConfig {
            stretch: StretchMode::Profile,
            ..test_config(440.0)
        };
        let mut app = App::with_config(&config);

        let mut partial = PianoProfile::new();
        for midi in [33u8, 45, 57, 69, 81] {
            let f0 = 440.0 * 2f32.powf((midi as f32 - 69.0) / 12.0);
            let b = 0.0002 + 0.0006 * ((midi as f32 - 69.0) / 39.0).powi(2);
            let partials: Vec<crate::audio::Partial> = (1..=6u16)
                .map(|n| {
                    let nf = n as f32;
                    crate::audio::Partial {
                        n,
                        freq_hz: nf * f0 * (1.0 + b * nf * nf).sqrt(),
                        amplitude: 1.0 / nf,
                    }
                })
                .collect();
            partial.record_note_full(midi, f0, 0.0, f0, 0.9, partials);
        }
        assert!(!partial.is_complete(), "fixture must be a partial profile");

        app.profile = Some(partial);
        app.recompute_stretch();

        let stretch = app.stretch.as_ref().expect("profile stretch resolves");
        assert_ne!(
            stretch.offset_cents(21),
            StretchCurve::railsback_default().offset_cents(21),
            "the measured keys must drive the curve, not the Railsback fallback"
        );
    }

    #[test]
    fn test_resume_uses_session_a4_and_index() {
        let mut session = Session::new(TuningMode::Concert, 441.0);
        session.current_note_index = 5;

        let app = App::with_session(session, &test_config(440.0));
        assert_eq!(app.state(), AppState::Tuning);
        assert_eq!(app.flow.as_ref().unwrap().current_note_index(), 5);
        assert!((app.temperament.a4() - 441.0).abs() < f32::EPSILON);
        // configured_a4 stays config-scoped: a new session started after
        // this resume must not inherit the resumed session's A4
        assert!((app.configured_a4 - 440.0).abs() < f32::EPSILON);
        assert!(app.status.text_for(StatusId::ResumeWarning).is_none());
    }

    #[test]
    fn test_start_tuning_links_profile_id_when_profile_present() {
        let mut app = App::with_config(&test_config(440.0));
        app.mode_select.select(SelectedMode::Profile);
        let profile = PianoProfile::new();
        let profile_id = profile.id.clone();
        app.profile = Some(profile);

        app.start_tuning(TuningMode::Profile, TuningOrder::new());

        let session = app.flow.as_ref().expect("session created").session();
        assert_eq!(session.profile_id.as_deref(), Some(profile_id.as_str()));
    }

    #[test]
    fn test_start_tuning_leaves_profile_id_none_without_profile() {
        let app = concert_app(); // Concert mode: no profile involved
        let session = app.flow.as_ref().expect("session created").session();
        assert!(session.profile_id.is_none());
    }

    /// Build a minimal profile with a given id/created_at for matching tests.
    fn test_profile(id: &str, created_at: chrono::DateTime<chrono::Utc>) -> PianoProfile {
        let mut profile = PianoProfile::new();
        profile.id = id.to_string();
        profile.created_at = created_at;
        profile
    }

    #[test]
    fn test_find_matching_profile_prefers_explicit_link_over_recency() {
        // Regression for #21: profile A, then profile B (more recent), then
        // resume A's session must reattach A - not silently pick B.
        let now = chrono::Utc::now();
        let profile_a = test_profile("profile-a", now - chrono::Duration::minutes(10));
        let profile_b = test_profile("profile-b", now - chrono::Duration::minutes(1));
        // list_all() returns most-recent-first.
        let profiles = vec![profile_b, profile_a];

        let mut session = Session::new(TuningMode::Profile, 440.0);
        session.created_at = now;
        session.profile_id = Some("profile-a".to_string());

        let found = App::find_matching_profile(&session, &profiles).expect("profile found");
        assert_eq!(
            found.id, "profile-a",
            "explicit link must win over the more recent profile"
        );
    }

    #[test]
    fn test_find_matching_profile_falls_back_to_recency_heuristic_without_link() {
        // Legacy sessions (saved before profile_id existed) keep the old
        // "most recent profile at or before the session" behavior.
        let now = chrono::Utc::now();
        let profile_a = test_profile("profile-a", now - chrono::Duration::minutes(10));
        let profile_b = test_profile("profile-b", now - chrono::Duration::minutes(1));
        let profiles = vec![profile_b, profile_a];

        let mut session = Session::new(TuningMode::Profile, 440.0);
        session.created_at = now;
        session.profile_id = None;

        let found = App::find_matching_profile(&session, &profiles).expect("profile found");
        assert_eq!(
            found.id, "profile-b",
            "legacy sessions use the most-recent-at-or-before heuristic"
        );
    }

    #[test]
    fn test_find_matching_profile_returns_none_when_linked_profile_missing() {
        // A dangling profile_id (e.g. the profile was deleted) must not
        // silently fall back to the heuristic and reattach the wrong piano.
        let now = chrono::Utc::now();
        let profiles = vec![test_profile(
            "profile-b",
            now - chrono::Duration::minutes(1),
        )];

        let mut session = Session::new(TuningMode::Profile, 440.0);
        session.created_at = now;
        session.profile_id = Some("missing-profile".to_string());

        assert!(App::find_matching_profile(&session, &profiles).is_none());
    }

    /// Config-driven app in Tuning state on the first note (F3, a bichord),
    /// advanced past the mute step so the meter is live.
    fn beeping_app(tolerance: f32) -> App {
        let config = EffectiveConfig {
            tolerance,
            beep: true,
            ..test_config(440.0)
        };
        let mut app = App::with_config(&config);
        app.mode_select.select(SelectedMode::ConcertPitch);
        app.start_session();
        assert_eq!(app.state(), AppState::Tuning);
        app.handle_key(KeyCode::Char(' ')); // past the bichord mute step
        app
    }

    /// Frequency `cents` sharp of `freq`.
    fn sharp(freq: f32, cents: f32) -> f32 {
        freq * 2f32.powf(cents / 1200.0)
    }

    #[test]
    fn test_with_config_preselects_default_mode() {
        // No profile: the work starts with Profile Piano.
        let app = App::with_config(&test_config(440.0));
        assert_eq!(app.mode_select.selected(), SelectedMode::Profile);

        // A profile loaded: the configured default mode.
        let mut profile = PianoProfile::new();
        profile.record_note(69, 440.0, 0.0);
        let config = EffectiveConfig {
            profile: Some(profile.clone()),
            ..test_config(440.0)
        };
        let app = App::with_config(&config);
        assert_eq!(app.mode_select.selected(), SelectedMode::ConcertPitch);

        let config = EffectiveConfig {
            quick_mode: true,
            profile: Some(profile),
            ..test_config(440.0)
        };
        let app = App::with_config(&config);
        assert_eq!(app.mode_select.selected(), SelectedMode::QuickTune);
    }

    #[test]
    fn test_reset_restores_configured_default_mode() {
        let mut profile = PianoProfile::new();
        profile.record_note(69, 440.0, 0.0);
        let config = EffectiveConfig {
            quick_mode: true,
            profile: Some(profile),
            ..test_config(440.0)
        };
        let mut app = App::with_config(&config);
        app.mode_select.select(SelectedMode::Profile);
        app.reset();
        assert_eq!(app.mode_select.selected(), SelectedMode::QuickTune);
    }

    #[test]
    fn test_beep_fires_once_per_strike_on_lock() {
        let mut app = beeping_app(5.0);
        let target = app.current_target_freq().unwrap();

        // Out of tune: no beep
        app.update_pitch(sharp(target, 30.0), 0.9);
        assert!(!app.take_beep());

        // Pulls into the zone: exactly one beep
        app.update_pitch(sharp(target, 1.0), 0.9);
        assert!(app.take_beep());
        app.update_pitch(target, 0.9);
        assert!(!app.take_beep(), "still locked: no retrigger");

        // Drifting out and back WITHOUT silence must not re-beep — the
        // microphone may be hearing the beep itself
        app.update_pitch(sharp(target, 30.0), 0.9);
        app.update_pitch(target, 0.9);
        assert!(!app.take_beep());

        // Silence re-arms; the next in-tune strike beeps again
        app.clear_pitch();
        app.update_pitch(target, 0.9);
        assert!(app.take_beep());
    }

    #[test]
    fn test_no_beep_when_disabled() {
        let mut app = App::with_config(&test_config(440.0)); // beep: false
        app.mode_select.select(SelectedMode::ConcertPitch);
        app.start_session();
        app.handle_key(KeyCode::Char(' '));

        let target = app.current_target_freq().unwrap();
        app.update_pitch(target, 0.9);
        assert!(!app.take_beep());
    }

    #[test]
    fn test_no_beep_during_muting_step() {
        let mut app = beeping_app(5.0);
        app.handle_key(KeyCode::Char('b')); // back to the mute step

        let target = app.current_target_freq().unwrap();
        app.update_pitch(target, 0.9);
        assert!(!app.take_beep());
    }

    // -- muting-step level/VU indicator (issue #32 deferred item) --

    #[test]
    fn test_mute_level_reflects_confidence_during_muting_step() {
        let mut app = App::with_config(&test_config(440.0));
        app.mode_select.select(app.default_mode);
        app.start_session();
        assert_eq!(app.state(), AppState::Tuning); // still on the mute step

        let target = app.current_target_freq().unwrap();
        app.update_pitch(target, 0.85);
        assert_eq!(app.tuning_mute_level(), Some(0.85));
    }

    #[test]
    fn test_mute_level_not_set_outside_a_muting_step() {
        let mut app = beeping_app(5.0); // advanced past the mute step
        let target = app.current_target_freq().unwrap();
        app.update_pitch(target, 0.85);
        assert_eq!(
            app.tuning_mute_level(),
            Some(0.0),
            "no muting step active - level stays at its default"
        );
    }

    #[test]
    fn test_configured_tolerance_drives_lock() {
        // +10 cents locks at tolerance 20 but not at 5
        let mut app = beeping_app(20.0);
        let target = app.current_target_freq().unwrap();
        app.update_pitch(sharp(target, 10.0), 0.9);
        assert!(app.take_beep());

        let mut app = beeping_app(5.0);
        let target = app.current_target_freq().unwrap();
        app.update_pitch(sharp(target, 10.0), 0.9);
        assert!(!app.take_beep());
    }

    #[test]
    fn test_question_mark_opens_help_overlay_from_tuning() {
        let mut app = concert_app();
        assert!(!app.help.is_open());

        app.handle_key(KeyCode::Char('?'));
        assert!(app.help.is_open());
    }

    #[test]
    fn test_key_that_closes_overlay_does_not_leak_to_tuning_screen() {
        // Regression for #29: while the overlay is open, the keystroke that
        // dismisses it must not also act on the screen underneath.
        let mut app = concert_app();
        let index_before = app.flow.as_ref().unwrap().current_note_index();

        app.handle_key(KeyCode::Char('?'));
        assert!(app.help.is_open());

        app.handle_key(KeyCode::Char('s')); // would skip the note if it leaked
        assert!(!app.help.is_open(), "key must close the overlay");
        assert_eq!(
            app.flow.as_ref().unwrap().current_note_index(),
            index_before,
            "the closing keystroke must not also skip the note"
        );

        // Overlay is closed now, so 's' works normally again.
        app.handle_key(KeyCode::Char('s'));
        assert_eq!(
            app.flow.as_ref().unwrap().current_note_index(),
            index_before + 1
        );
    }

    #[test]
    fn test_esc_closes_overlay_without_quitting() {
        let mut app = concert_app();
        app.handle_key(KeyCode::Char('?'));

        app.handle_key(KeyCode::Esc);
        assert!(!app.help.is_open());
        assert!(!app.should_quit(), "Esc must close the overlay, not quit");
    }

    fn screen_text(app: &App, width: u16, height: u16) -> String {
        use ratatui::{backend::TestBackend, Terminal};
        let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
        terminal.draw(|f| app.render(f)).unwrap();
        let buffer = terminal.backend().buffer();
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn test_profile_stretch_warning_fits_one_status_row() {
        for mode in [
            StretchMode::Profile,
            StretchMode::Register,
            StretchMode::Wide,
        ] {
            let mut config = test_config(440.0);
            config.stretch = mode;
            let app = App::with_config(&config);
            let (msg, _) = app.status.current().expect("warning shown");
            assert!(msg.chars().count() <= 76, "{} chars: {}", msg.len(), msg);
        }
    }

    #[test]
    fn test_long_status_message_wraps_instead_of_being_cut() {
        let mut app = App::new();
        let msg = "Audio input error: a deliberately long message that cannot fit on \
                   one row of an eighty-column terminal - END";
        app.set_audio_warning(msg.to_string());
        let text = screen_text(&app, 80, 24);
        let joined = text
            .lines()
            .map(|l| l.trim_matches(|c| c == '│' || c == '└' || c == '┘' || c == '─'))
            .collect::<Vec<_>>()
            .join(" ");
        let joined = joined.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(joined.contains("terminal - END"), "{}", text);
    }

    #[test]
    fn test_o_opens_and_closes_settings_overlay() {
        let mut app = concert_app();
        app.handle_key(KeyCode::Char('o'));
        assert!(app.settings.is_open());
        app.handle_key(KeyCode::Char('o'));
        assert!(!app.settings.is_open());
    }

    #[test]
    fn test_settings_overlay_keeps_keys_from_the_screen() {
        let mut app = concert_app();
        let index_before = app.flow.as_ref().unwrap().current_note_index();
        app.handle_key(KeyCode::Char('o'));

        for key in [KeyCode::Char('s'), KeyCode::Char('q'), KeyCode::Char('?')] {
            app.handle_key(key);
            assert!(app.settings.is_open(), "{:?} must not close settings", key);
        }
        assert!(!app.help.is_open(), "? must not stack help on settings");
        assert!(!app.should_quit(), "q must not quit behind settings");
        assert_eq!(
            app.flow.as_ref().unwrap().current_note_index(),
            index_before,
            "s must not skip behind settings"
        );

        app.handle_key(KeyCode::Esc);
        assert!(!app.settings.is_open());
        assert!(!app.should_quit(), "Esc must close settings, not quit");
    }

    #[test]
    fn test_o_while_help_open_only_closes_help() {
        let mut app = concert_app();
        app.handle_key(KeyCode::Char('?'));
        app.handle_key(KeyCode::Char('o'));
        assert!(!app.help.is_open());
        assert!(!app.settings.is_open());
    }

    #[test]
    fn test_p_still_toggles_piano_progress_not_settings() {
        let mut app = concert_app();
        app.handle_key(KeyCode::Char('p'));
        assert!(!app.settings.is_open());
    }

    #[test]
    fn test_settings_rows_show_live_values() {
        let mut config = test_config(442.0);
        config.max_deviation = 80.0;
        config.target_curve_path = Some(std::path::PathBuf::from("/x/retouche-5c.csv"));
        config.target_curve = Some(StretchCurve::railsback_default());
        let mut app = App::with_config(&config);
        app.set_input_device("H1essential");
        app.set_sample_rate(48_000);

        let rows = app.settings_rows();
        let value = |label: &str| {
            rows.iter()
                .find(|(l, _, _)| *l == label)
                .map(|(_, _, v)| v.clone())
                .unwrap_or_else(|| panic!("missing row {}", label))
        };
        assert!(value("A4 reference").starts_with("442.0 Hz"));
        assert_eq!(value("Max deviation"), "80 c");
        let source = |label: &str| rows.iter().find(|(l, _, _)| *l == label).unwrap().1;
        assert_eq!(source("Stretch"), "--stretch");
        assert_eq!(source("Target curve"), "--target-curve");
        assert_eq!(source("Profile"), "--profile");
        assert!(value("Target curve").ends_with("retouche-5c.csv"));
        assert!(value("Stretch").contains("ignored"));
        assert_eq!(value("Profile"), "none");
        assert_eq!(value("Audio input"), "H1essential @ 48000 Hz");
    }

    #[test]
    fn test_key_hint_is_drawn_on_every_screen() {
        use ratatui::{backend::TestBackend, Terminal};
        let mut app = concert_app();
        for state in [AppState::Tuning, AppState::ModeSelect] {
            app.state = state;
            let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
            terminal.draw(|f| app.render(f)).unwrap();
            let top: String = (0..80)
                .map(|x| terminal.backend().buffer()[(x, 0)].symbol().to_string())
                .collect();
            assert!(top.contains("[O] Options"), "{:?}: {}", state, top);
        }
    }

    /// The top row of every main screen at `width` x 24.
    fn top_rows(app: &mut App, width: u16) -> Vec<(AppState, String)> {
        let states = [AppState::ModeSelect, AppState::Tuning, AppState::Profiling];
        if app.profiling.is_none() {
            app.profiling = Some(ProfilingScreen::new());
        }
        states
            .into_iter()
            .map(|state| {
                app.state = state;
                let text = screen_text(app, width, 24);
                (state, text.lines().next().unwrap().to_string())
            })
            .collect()
    }

    #[test]
    fn test_targets_are_named_on_every_screen() {
        let mut app = concert_app();
        for (state, top) in top_rows(&mut app, 80) {
            assert!(top.contains(" Targets: railsback "), "{:?}: {}", state, top);
            assert!(top.contains("[O] Options"), "{:?}: {}", state, top);
        }
    }

    #[test]
    fn test_a_curve_overriding_the_stretch_is_named_on_every_screen() {
        let mut config = test_config(440.0);
        config.stretch = StretchMode::Register;
        config.target_curve_path = Some(std::path::PathBuf::from("/x/retouche-5c.csv"));
        config.target_curve = Some(StretchCurve::railsback_default());
        let mut app = App::with_config(&config);
        app.mode_select.select(SelectedMode::ConcertPitch);
        app.start_session();
        for (state, top) in top_rows(&mut app, 80) {
            assert!(top.contains("retouche-5c.csv"), "{:?}: {}", state, top);
            assert!(top.contains("[O] Options"), "{:?}: {}", state, top);
        }
        for (state, top) in top_rows(&mut app, 140) {
            assert!(
                top.contains(" Targets: curve retouche-5c.csv (overrides register) "),
                "{:?}: {}",
                state,
                top
            );
        }
    }

    #[test]
    fn test_question_mark_toggles_overlay_from_mode_select() {
        let mut app = App::new();
        app.handle_key(KeyCode::Char('?'));
        assert!(app.help.is_open());

        app.handle_key(KeyCode::Char('?'));
        assert!(!app.help.is_open());
        // The mode-select screen never saw either '?' as a key of its own.
        assert_eq!(app.mode_select.selected(), SelectedMode::QuickTune);
    }

    #[test]
    fn test_profiling_target_stays_synced_with_note() {
        let mut app = App::new();
        app.mode_select.select(SelectedMode::Profile);
        app.start_session();
        skip_pitch_check(&mut app);

        let profiling = app.profiling.as_ref().unwrap();
        let expected = app.target_for_midi(profiling.current_note().midi);
        assert!((profiling.target_freq() - expected).abs() < f32::EPSILON);

        // Skipping advances the note; the target must follow
        app.handle_key(KeyCode::Char('s'));
        let profiling = app.profiling.as_ref().unwrap();
        let expected = app.target_for_midi(profiling.current_note().midi);
        assert!((profiling.target_freq() - expected).abs() < f32::EPSILON);
    }

    #[test]
    fn test_current_target_freq_is_set_during_profiling() {
        // Issue #83: profiling used to leave this `None`, so the worker fell
        // back to full-range `detect()` - no bottom octave at all, and octave
        // errors up the keyboard - instead of guided detection on the note
        // being measured.
        let mut app = App::with_config(&test_config(440.0));
        app.mode_select.select(SelectedMode::Profile);
        app.start_session();
        skip_pitch_check(&mut app);
        assert_eq!(app.state(), AppState::Profiling);

        let target = app
            .current_target_freq()
            .expect("profiling must target the note it is measuring");
        let expected = app.target_for_midi(app.profiling.as_ref().unwrap().current_note().midi);
        assert!((target - expected).abs() < f32::EPSILON);

        // Skipping advances the note; the worker's target must follow.
        app.handle_key(KeyCode::Char('s'));
        let next = app.current_target_freq().expect("target follows the note");
        let expected = app.target_for_midi(app.profiling.as_ref().unwrap().current_note().midi);
        assert!((next - expected).abs() < f32::EPSILON);
    }

    #[test]
    fn test_profiling_records_a_note_that_is_far_off_pitch() {
        // Issue #83's companion check: measuring how far off each key is is
        // the profile's whole purpose, so a badly out-of-tune reading must
        // still be recorded rather than rejected.
        let mut app = profiling_app();
        let target = app.profiling.as_ref().unwrap().target_freq();
        let freq = sharp(target, 60.0);

        app.update_pitch(freq, 0.9);
        app.handle_key(KeyCode::Char(' '));

        let recorded = app.profiling.as_ref().unwrap().profile().notes[0]
            .as_ref()
            .expect("A0 recorded");
        assert!(
            (recorded.cents - 60.0).abs() < 0.5,
            "the deviation is the point: {}",
            recorded.cents
        );
    }

    #[test]
    fn test_profiling_space_works_between_low_confidence_frames() {
        // A bass note's confidence hovers near the 0.6 floor: frames just
        // under it used to erase the reading, so Space only registered when
        // it happened to land on a confident frame.
        let mut app = profiling_app();
        let target = app.profiling.as_ref().unwrap().target_freq();
        app.update_pitch(sharp(target, 7.0), 0.75);
        app.update_pitch(sharp(target, 30.0), 0.55); // under the floor: left out
        app.handle_key(KeyCode::Char(' '));

        let profiling = app.profiling.as_ref().unwrap();
        assert_eq!(profiling.current_note_idx(), 1, "Space must take the note");
        let recorded = profiling.profile().notes[0].as_ref().expect("A0 recorded");
        assert!(
            (recorded.cents - 7.0).abs() < 0.5,
            "the confident reading, not the rejected frame: {}",
            recorded.cents
        );
    }

    #[test]
    fn test_profiling_space_after_the_note_fades_records_its_reading() {
        // As on the tuning screen (issue #80): the string decays before
        // Space, and the strike's reading is what gets recorded.
        let mut app = profiling_app();
        let target = app.profiling.as_ref().unwrap().target_freq();
        app.update_pitch(sharp(target, -12.0), 0.9);
        app.clear_pitch();
        app.handle_key(KeyCode::Char(' '));

        let profiling = app.profiling.as_ref().unwrap();
        assert_eq!(profiling.current_note_idx(), 1);
        let recorded = profiling.profile().notes[0].as_ref().expect("A0 recorded");
        assert!((recorded.cents + 12.0).abs() < 0.5, "{}", recorded.cents);
    }

    #[test]
    fn test_profiling_space_without_any_reading_still_records_nothing() {
        let mut app = profiling_app();
        let target = app.profiling.as_ref().unwrap().target_freq();
        app.update_pitch(target, 0.55); // never confident enough
        app.clear_pitch();
        app.handle_key(KeyCode::Char(' '));
        assert_eq!(app.profiling.as_ref().unwrap().current_note_idx(), 0);
    }

    // ---- Partial spectra capture during profiling (issue #22) -------------

    const TEST_SAMPLE_RATE: u32 = 44_100;

    #[test]
    fn test_piano_far_below_pitch_can_be_profiled() {
        // 300 c (3 semitones) flat everywhere, max deviation 80 c: without
        // the pitch check no key would ever be accepted.
        let flat = |hz: f32| hz * 2f32.powf(-300.0 / 1200.0);
        let mut app = App::with_config(&test_config(440.0));
        app.max_deviation = 80.0;
        app.start_profiling();
        assert!(app.profiling.as_ref().unwrap().is_checking_pitch());
        assert_eq!(app.current_target_freq(), None, "A4: whole range");

        for midi in PITCH_CHECK_MIDI {
            let target = app.target_for_midi(midi);
            if midi != PITCH_CHECK_MIDI[0] {
                let center = app.current_target_freq().unwrap();
                assert!((1200.0 * (center / flat(target)).log2()).abs() < 1.0);
            }
            app.update_pitch(flat(target), 0.9);
            app.handle_key(KeyCode::Char(' '));
        }
        let profiling = app.profiling.as_ref().unwrap();
        assert!(!profiling.is_checking_pitch());
        assert!(profiling
            .check_offsets()
            .iter()
            .all(|(_, c)| (c + 300.0).abs() < 1.0));
        assert!(app
            .status
            .text_for(StatusId::ResumeWarning)
            .is_some_and(|t| t.contains("General pitch: A4 -300 c")));

        // A0, A#0: searched around the general pitch, then the previous key.
        for midi in [21u8, 22] {
            let target = app.target_for_midi(midi);
            app.update_pitch(flat(target), 0.9);
            app.handle_key(KeyCode::Char(' '));
            let note = app.profiling.as_ref().unwrap().profile().notes[midi as usize - 21]
                .clone()
                .expect("recorded");
            assert!((note.cents + 300.0).abs() < 1.0, "{}", note.cents);
        }
    }

    #[test]
    fn test_pitch_check_folds_an_octave_error() {
        let mut app = App::with_config(&test_config(440.0));
        app.start_profiling();
        // A4 read an octave up, 20 c flat: the piano is 20 c flat.
        app.update_pitch(880.0 * 2f32.powf(-20.0 / 1200.0), 0.9);
        app.handle_key(KeyCode::Char(' '));
        let offsets = app.profiling.as_ref().unwrap().check_offsets().to_vec();
        assert_eq!(offsets.len(), 1);
        assert!((offsets[0].1 + 20.0).abs() < 0.5, "{offsets:?}");
    }

    /// Skip the pitch check (S on A4, A2 and A5): keys are then searched
    /// around their targets, as before the check existed.
    fn skip_pitch_check(app: &mut App) {
        for _ in 0..PITCH_CHECK_MIDI.len() {
            app.handle_key(KeyCode::Char('s'));
        }
        assert!(!app.profiling.as_ref().unwrap().is_checking_pitch());
    }

    /// App in Profiling state with a known sample rate.
    fn profiling_app() -> App {
        let mut app = App::with_config(&test_config(440.0));
        app.mode_select.select(SelectedMode::Profile);
        app.start_session();
        skip_pitch_check(&mut app);
        app.set_sample_rate(TEST_SAMPLE_RATE);
        assert_eq!(app.state(), AppState::Profiling);
        app
    }

    #[test]
    fn test_capture_profiling_partials_matches_analyzer_output() {
        let mut app = profiling_app();

        // A0 is deep bass: window_for_target keeps the whole (short, in this
        // test) buffer, so what's captured must equal the analyzer run
        // directly on the same samples.
        let f0 = 27.5;
        let b = 0.009;
        let src = TestAudioSource::inharmonic(
            f0,
            b,
            &[(1, 0.05), (2, 1.0), (3, 0.9), (4, 0.7), (5, 0.5)],
            0.3,
            TEST_SAMPLE_RATE,
        );

        app.capture_profiling_partials(f0, 0.9, src.samples());

        let expected = PartialAnalyzer::new(TEST_SAMPLE_RATE).analyze_excluding_flat(
            src.samples(),
            f0,
            App::PROFILING_MAX_FLAT_CENTS,
        );
        assert!(!expected.is_empty(), "fixture must yield partials");

        let profiling = app.profiling.as_ref().unwrap();
        assert_eq!(profiling.current_partials(), expected.as_slice());
    }

    #[test]
    fn test_capture_profiling_partials_ignored_outside_profiling() {
        let mut app = concert_app();
        app.set_sample_rate(TEST_SAMPLE_RATE);
        let src = TestAudioSource::inharmonic(440.0, 0.0, &[(1, 1.0)], 0.1, TEST_SAMPLE_RATE);

        // Must not panic; Tuning state has no profiling screen to record into.
        app.capture_profiling_partials(440.0, 0.9, src.samples());
        assert!(app.profiling.is_none());
    }

    #[test]
    fn test_capture_profiling_partials_below_confidence_floor_is_noop() {
        let mut app = profiling_app();
        let src =
            TestAudioSource::inharmonic(27.5, 0.009, &[(2, 1.0), (3, 0.8)], 0.3, TEST_SAMPLE_RATE);

        app.capture_profiling_partials(27.5, 0.5, src.samples());

        let profiling = app.profiling.as_ref().unwrap();
        assert!(profiling.current_partials().is_empty());
    }

    #[test]
    fn test_capture_profiling_partials_accumulates_across_frames() {
        // Issue #86: two frames of one strike must both reach the recorded
        // set, instead of the second overwriting the first.
        let mut app = profiling_app();
        let f0 = 27.5;
        let b = 0.009;
        let first = TestAudioSource::inharmonic(
            f0,
            b,
            &[(1, 0.05), (2, 1.0), (3, 0.9)],
            0.3,
            TEST_SAMPLE_RATE,
        );
        let second = TestAudioSource::inharmonic(
            f0,
            b,
            &[(1, 0.06), (2, 0.95), (3, 0.85)],
            0.3,
            TEST_SAMPLE_RATE,
        );

        app.capture_profiling_partials(f0, 0.9, first.samples());
        app.capture_profiling_partials(f0, 0.9, second.samples());

        let analyzer = PartialAnalyzer::new(TEST_SAMPLE_RATE);
        let expected_first =
            analyzer.analyze_excluding_flat(first.samples(), f0, App::PROFILING_MAX_FLAT_CENTS);
        let expected_second =
            analyzer.analyze_excluding_flat(second.samples(), f0, App::PROFILING_MAX_FLAT_CENTS);
        assert!(
            !expected_first.is_empty() && !expected_second.is_empty(),
            "fixtures must yield partials"
        );

        let captured = app.profiling.as_ref().unwrap().current_partials();
        assert!(!captured.is_empty());
        assert_ne!(
            captured,
            expected_first.as_slice(),
            "the first frame's capture must not be discarded"
        );
        assert_ne!(
            captured,
            expected_second.as_slice(),
            "the last frame must not simply overwrite the earlier ones"
        );
    }

    #[test]
    fn test_capture_profiling_partials_trims_to_register_window() {
        let mut app = profiling_app();
        // Force a treble target (window_for_target trims to 60ms above C6)
        // regardless of which note is actually "current".
        app.profiling.as_mut().unwrap().set_target_freq(2000.0);

        let f0 = 2000.0;
        let src =
            TestAudioSource::inharmonic(f0, 0.0, &[(1, 1.0), (2, 0.5)], 0.3, TEST_SAMPLE_RATE);
        let samples = src.samples();

        app.capture_profiling_partials(f0, 0.9, samples);

        let want = (TEST_SAMPLE_RATE as f64 * 0.06).round() as usize;
        assert_ne!(
            want,
            samples.len(),
            "fixture must be long enough to actually exercise trimming"
        );
        let trimmed = &samples[samples.len() - want..];
        let expected = PartialAnalyzer::new(TEST_SAMPLE_RATE).analyze_excluding_flat(
            trimmed,
            f0,
            App::PROFILING_MAX_FLAT_CENTS,
        );

        let profiling = app.profiling.as_ref().unwrap();
        assert_eq!(profiling.current_partials(), expected.as_slice());
    }

    #[test]
    fn test_capture_profiling_partials_ignores_previous_note_still_ringing() {
        // Profiling walks up chromatically, so when a key is struck the one
        // just confirmed (a semitone below) is often still ringing, and
        // louder. Its partials sit ~100 c flat of the new note's, inside the
        // analyzer's +-0.42*f0 search band: they must not be recorded as the
        // new note's.
        let mut app = profiling_app();
        let prev = 1046.50; // C6, still ringing
        let cur = 1108.73; // C#6, just struck
        app.profiling.as_mut().unwrap().set_target_freq(cur);
        let partials = [(1, 1.0), (2, 0.5), (3, 0.3)];
        let ringing = TestAudioSource::inharmonic(prev, 0.002, &partials, 0.3, TEST_SAMPLE_RATE);
        let struck = TestAudioSource::inharmonic(cur, 0.002, &partials, 0.3, TEST_SAMPLE_RATE);
        let mix: Vec<f32> = ringing
            .samples()
            .iter()
            .zip(struck.samples())
            .map(|(a, b)| a + 0.4 * b)
            .collect();

        app.capture_profiling_partials(cur, 0.9, &mix);

        let captured = app.profiling.as_ref().unwrap().current_partials();
        assert!(!captured.is_empty(), "the struck note's partials are there");
        for p in captured {
            let off = 1200.0 * (p.freq_hz / (f32::from(p.n) * cur)).log2();
            assert!(
                off > -50.0,
                "partial {} at {:.1} Hz is {:.0} c flat: the previous note's",
                p.n,
                p.freq_hz,
                off
            );
        }
    }

    // ---- Silence watchdog + multi-message status line (issue #34) --------

    /// A fresh app plus an `Instant` guaranteed to be at or after the
    /// watchdog's internal `Instant::now()` anchor from construction (taken
    /// *after* `App::new()` returns) — so timeouts measured from it never
    /// undercount the elapsed time relative to that anchor.
    fn app_with_now() -> (App, Instant) {
        let app = App::new();
        (app, Instant::now())
    }

    #[test]
    fn test_watchdog_hint_appears_after_timeout_with_no_signal() {
        let (mut app, t0) = app_with_now();

        // Ticks alone (no pitch events at all) must be enough to raise the
        // hint — the render loop advances independent of pitch arrival.
        app.tick(t0);
        assert!(app.status.current().is_none(), "must not warn immediately");

        app.tick(t0 + SilenceWatchdog::DEFAULT_TIMEOUT);
        let (msg, severity) = app.status.current().expect("hint must be shown once idle");
        assert!(msg.contains("microphone permissions"));
        assert_eq!(severity, Severity::Warning);
    }

    #[test]
    fn test_watchdog_hint_clears_once_signal_returns() {
        let (mut app, t0) = app_with_now();

        app.tick(t0 + SilenceWatchdog::DEFAULT_TIMEOUT);
        assert!(app.status.current().is_some());

        let t1 = t0 + SilenceWatchdog::DEFAULT_TIMEOUT + Duration::from_secs(1);
        app.observe_audio_signal(true, t1);
        app.tick(t1);

        assert!(app.status.current().is_none(), "signal must clear the hint");
    }

    #[test]
    fn test_silent_reads_do_not_reset_the_watchdog() {
        // A read with no signal (dead mic) must not itself count as
        // "activity" and postpone the hint.
        let (mut app, t0) = app_with_now();

        app.observe_audio_signal(false, t0 + Duration::from_secs(5));
        app.tick(t0 + SilenceWatchdog::DEFAULT_TIMEOUT);

        assert!(app.status.current().is_some());
    }

    #[test]
    fn test_multiple_status_messages_rotate_without_masking_each_other() {
        // Regression for the old single-Option priority chain: a persistent
        // audio warning used to permanently mask a save error.
        let t0 = Instant::now();
        let mut app = App::new();
        app.set_audio_warning("mic unplugged".to_string());
        app.status.upsert(
            StatusId::SaveError,
            "save failed",
            Severity::Warning,
            None,
            t0,
        );

        assert_eq!(app.save_error(), Some("save failed"));
        assert!(
            app.status.text_for(StatusId::AudioWarning).is_some(),
            "the audio warning must still be enqueued, not overwritten"
        );

        // Both are reachable via rotation, not just the first-set one.
        let mut seen = std::collections::HashSet::new();
        let mut now = t0;
        for _ in 0..4 {
            app.tick(now);
            if let Some((msg, _)) = app.status.current() {
                seen.insert(msg.to_string());
            }
            now += StatusQueue::ROTATE_INTERVAL;
        }
        assert!(seen.contains("mic unplugged"));
        assert!(seen.contains("save failed"));
    }
    // --- --max-deviation: the previous key's tail is not this note ------

    #[test]
    fn test_reading_beyond_max_deviation_is_ignored_in_tuning() {
        let mut app = live_tuning_app(5.0);
        app.max_deviation = 80.0; // --max-deviation 80
        let target = app.current_target_freq().unwrap();
        // The previous key, a semitone down, still ringing.
        app.update_pitch(sharp(target, -100.0), 0.9);
        assert!(
            app.tuning
                .as_ref()
                .unwrap()
                .last_confident_cents()
                .is_none(),
            "the previous key must not drive the needle"
        );
        // The new key's own strike counts as usual.
        app.update_pitch(sharp(target, -30.0), 0.9);
        let cents = app.tuning.as_ref().unwrap().cents();
        assert!((cents + 30.0).abs() < 0.5, "got {cents}");
    }

    #[test]
    fn test_tuning_needle_stays_between_low_confidence_frames() {
        // A bass note's confidence hovers near the 0.6 floor: a frame just
        // under it is left out, not taken as silence, so the needle stays.
        let mut app = live_tuning_app(5.0);
        let target = app.current_target_freq().unwrap();
        app.update_pitch(sharp(target, -7.0), 0.75);
        app.update_pitch(sharp(target, 30.0), 0.55); // under the floor
        let cents = app.tuning.as_ref().unwrap().cents();
        assert!((cents + 7.0).abs() < 0.5, "needle kept: {cents}");
        // Silence still clears it.
        app.clear_pitch();
        assert_eq!(app.tuning.as_ref().unwrap().cents(), 0.0);
    }

    #[test]
    fn test_wider_max_deviation_accepts_a_badly_out_of_tune_note() {
        let config = EffectiveConfig {
            max_deviation: 400.0,
            raise_cap: crate::tuning::tuning_file::DEFAULT_RAISE_CAP_CENTS,
            raise_wait_days: crate::tuning::tuning_file::DEFAULT_RAISE_WAIT_DAYS,
            touch_up: crate::tuning::tuning_file::DEFAULT_TOUCH_UP_CENTS,
            stringing: Default::default(),
            target_curve_path: None,
            target_curve: None,
            ..test_config(440.0)
        };
        let mut app = App::with_config(&config);
        app.mode_select.select(SelectedMode::ConcertPitch);
        app.start_session();
        let target = app.current_target_freq().unwrap();
        app.update_pitch(sharp(target, -320.0), 0.9);
        let cents = app.tuning.as_ref().unwrap().cents();
        assert!((cents + 320.0).abs() < 0.5, "got {cents}");
    }

    #[test]
    fn test_out_of_range_hint_appears_only_when_rejections_persist() {
        let mut app = concert_app();
        app.max_deviation = 80.0;
        let t0 = Instant::now();
        app.observe_range(Some(-100.0), t0);
        app.observe_range(Some(-100.0), t0 + Duration::from_millis(500));
        assert!(
            app.status.text_for(StatusId::OutOfRange).is_none(),
            "a short tail of the previous key is no reason to talk"
        );
        app.observe_range(Some(-100.0), t0 + Duration::from_millis(2100));
        assert!(app.status.text_for(StatusId::OutOfRange).is_some());
        // A reading inside the window retracts it at once.
        app.observe_range(None, t0 + Duration::from_millis(2200));
        assert!(app.status.text_for(StatusId::OutOfRange).is_none());
    }

    #[test]
    fn test_profiling_ignores_and_skips_partials_beyond_max_deviation() {
        let mut app = profiling_app();
        app.max_deviation = 80.0;
        let target = app.current_target_freq().unwrap();
        let prev = sharp(target, -100.0);
        app.update_pitch(prev, 0.9);
        let samples = TestAudioSource::sine(prev, 0.4, TEST_SAMPLE_RATE)
            .samples()
            .to_vec();
        app.capture_profiling_partials(prev, 0.9, &samples);
        assert!(
            app.profiling
                .as_ref()
                .unwrap()
                .current_partials()
                .is_empty(),
            "the previous key's spectrum must not be captured"
        );
    }
}

#[cfg(test)]
mod tuning_file_tests {
    use super::*;
    use crate::tuning::stretch::StretchMode;
    use crate::tuning::tuning_file::StoredCurve;
    use tempfile::TempDir;

    fn base() -> TuningSettings {
        TuningSettings {
            a4: 440.0,
            tolerance: 2.0,
            max_deviation: 200.0,
            raise_cap: crate::tuning::tuning_file::DEFAULT_RAISE_CAP_CENTS,
            raise_wait_days: crate::tuning::tuning_file::DEFAULT_RAISE_WAIT_DAYS,
            touch_up: crate::tuning::tuning_file::DEFAULT_TOUCH_UP_CENTS,
            stringing: Default::default(),
            unison: Default::default(),
            stretch: StretchMode::Railsback,
            beep: false,
            verify: false,
            keep_recordings: false,
            quick_mode: false,
            target_curve: None,
            profile: None,
        }
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn type_text(app: &mut App, text: &str) {
        for c in text.chars() {
            let k = if c == '\n' {
                key(KeyCode::Enter)
            } else {
                key(KeyCode::Char(c))
            };
            app.handle_key_event(k);
        }
    }

    fn save_key(app: &mut App) {
        app.handle_key_event(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
    }

    fn app_with(dir: &TempDir, overrides: SettingOverrides) -> App {
        App::with_tuning_files(TuningFileStore::at(dir.path()), base(), overrides)
    }

    fn render_text(app: &App, width: u16, height: u16) -> String {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, height)).unwrap();
        terminal.draw(|f| app.render(f)).unwrap();
        let buffer = terminal.backend().buffer();
        (0..height)
            .map(|y| {
                (0..width)
                    .map(|x| buffer[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn test_options_during_a_session_change_only_what_is_safe() {
        let dir = TempDir::new().unwrap();
        let store = TuningFileStore::at(dir.path());
        store.save(&TuningFile::new("Piano", "", base())).unwrap();
        let mut app = app_with(&dir, SettingOverrides::default());
        app.handle_key_event(key(KeyCode::Enter));
        app.mode_select.select(SelectedMode::ConcertPitch);
        app.handle_key_event(key(KeyCode::Enter));
        assert_eq!(app.state(), AppState::Tuning);
        let a4 = app.configured_a4;
        app.handle_key_event(key(KeyCode::Char('o')));
        // Tolerance, Touch-up, Unisons, Verify note.
        for _ in 0..3 {
            app.handle_key_event(key(KeyCode::Down));
        }
        assert_eq!(app.settings.selected(), "Verify note");
        let text = render_text(&app, 110, 40);
        assert!(text.contains("▶ Verify note"), "{text}");
        app.handle_key_event(key(KeyCode::Right));
        assert!(app.verify);
        assert!(app.settings.is_open(), "the overlay stays open");
        app.handle_key_event(key(KeyCode::Up));
        app.handle_key_event(key(KeyCode::Up));
        app.handle_key_event(key(KeyCode::Up));
        let tolerance = app.tolerance;
        app.handle_key_event(key(KeyCode::Left));
        assert_eq!(app.tolerance, tolerance - 0.5);
        assert_eq!(app.configured_a4, a4, "locked options don't move");
        let (saved, _) = store.list();
        let saved = &saved[0].settings;
        assert!(saved.verify, "saved in the tuning file");
        assert_eq!(saved.tolerance, tolerance - 0.5);
        app.handle_key_event(key(KeyCode::Char('o')));
        assert!(!app.settings.is_open());
    }

    #[test]
    fn test_o_opens_the_settings_form_from_the_list_and_the_menu() {
        let dir = TempDir::new().unwrap();
        let store = TuningFileStore::at(dir.path());
        store.save(&TuningFile::new("Piano", "", base())).unwrap();
        let mut app = app_with(&dir, SettingOverrides::default());

        // From the list.
        app.handle_key_event(key(KeyCode::Char('o')));
        assert!(app.files.is_modal(), "the form, not the read-only view");
        assert!(!app.settings.is_open());
        let text = render_text(&app, 80, 24);
        assert!(text.contains("Touch-up (c)"), "{text}");
        assert!(text.contains("[Ctrl+S] Save"), "{text}");
        app.handle_key_event(key(KeyCode::Esc));
        assert!(!app.files.is_modal());

        // From the menu: the form, and Esc back to the menu.
        app.handle_key_event(key(KeyCode::Enter));
        assert_eq!(app.state(), AppState::ModeSelect);
        app.handle_key_event(key(KeyCode::Char('o')));
        assert!(app.files.is_modal());
        assert!(!app.settings.is_open());
        let text = render_text(&app, 80, 30);
        assert!(text.contains("In use: audio input"), "{text}");
        app.handle_key_event(key(KeyCode::Esc));
        assert_eq!(app.state(), AppState::ModeSelect);
    }

    #[test]
    fn test_input_level_meter_in_the_settings_form_and_the_overlay() {
        let dir = TempDir::new().unwrap();
        let store = TuningFileStore::at(dir.path());
        store.save(&TuningFile::new("Piano", "", base())).unwrap();
        let mut app = app_with(&dir, SettingOverrides::default());
        app.set_input_device("H1essential");
        let now = Instant::now();
        // The room, then a tap on the microphone (peak 0.125: -18 dB).
        app.observe_input_level(0.003, 0.0025, now);
        app.observe_input_level(0.125, 0.05, now + Duration::from_millis(50));

        // The settings form (from the list): on the audio input's line.
        app.handle_key_event(key(KeyCode::Char('o')));
        let text = render_text(&app, 120, 30);
        let row = text
            .lines()
            .find(|l| l.contains("In use: audio input"))
            .expect("in use line");
        assert!(row.contains("-18 dB"), "{text}");
        assert!(row.contains("noise -52 dB"), "{text}");
        // Live: the form follows the level while it is open.
        app.observe_input_level(1.0, 0.5, now + Duration::from_millis(100));
        assert!(render_text(&app, 120, 30).contains("   0 dB"));
        app.handle_key_event(key(KeyCode::Esc));

        // The read-only overlay during a session.
        app.handle_key_event(key(KeyCode::Enter));
        app.handle_key_event(key(KeyCode::Enter));
        app.settings.handle_key(KeyCode::Char('o'));
        assert!(app.settings.is_open());
        let text = render_text(&app, 120, 40);
        let row = text
            .lines()
            .find(|l| l.contains("H1essential"))
            .expect("audio input row");
        assert!(row.contains("noise -52 dB"), "{text}");
    }

    #[test]
    fn test_o_during_a_session_is_read_only_and_says_where_to_change() {
        let dir = TempDir::new().unwrap();
        let store = TuningFileStore::at(dir.path());
        store.save(&TuningFile::new("Piano", "", base())).unwrap();
        let mut app = app_with(&dir, SettingOverrides::default());
        app.handle_key_event(key(KeyCode::Enter));
        app.mode_select.select(SelectedMode::ConcertPitch);
        app.handle_key_event(key(KeyCode::Enter));
        assert_eq!(app.state(), AppState::Tuning);
        app.handle_key_event(key(KeyCode::Char('o')));
        assert!(app.settings.is_open());
        let text = render_text(&app, 100, 30)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        assert!(text.contains("change them from the menu (O)"), "{text}");
    }

    #[test]
    fn test_curve_turned_off_leaves_the_stretch_mode() {
        let dir = TempDir::new().unwrap();
        let store = TuningFileStore::at(dir.path());
        let mut settings = base();
        settings.stretch = StretchMode::Railsback;
        settings.target_curve = Some(StoredCurve {
            source: "/gone/retouche-5c.csv".into(),
            content: "A0, -30\nA4, 0\nC8, 40\n".into(),
            enabled: false,
        });
        store.save(&TuningFile::new("Piano", "", settings)).unwrap();

        let mut app = app_with(&dir, SettingOverrides::default());
        app.handle_key_event(key(KeyCode::Enter));
        assert_eq!(app.state(), AppState::ModeSelect);
        assert!(app.custom_curve.is_none(), "off: not used");
        let railsback = StretchCurve::railsback_default().offset_cents(21);
        assert!((app.stretch.as_ref().unwrap().offset_cents(21) - railsback).abs() < 1e-3);
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        terminal.draw(|f| app.render(f)).unwrap();
        let top: String = (0..80)
            .map(|x| terminal.backend().buffer()[(x, 0)].symbol().to_string())
            .collect();
        assert!(top.contains("Targets: railsback"), "{top}");
        assert!(
            app.stored_curve().is_some_and(|c| !c.enabled),
            "still in the file"
        );
    }

    fn create(app: &mut App, name: &str, description: &str) {
        app.handle_key_event(key(KeyCode::Char('n')));
        type_text(app, name);
        app.handle_key_event(key(KeyCode::Tab));
        type_text(app, description);
        save_key(app);
    }

    #[test]
    fn test_starts_on_an_empty_list() {
        let dir = TempDir::new().unwrap();
        let app = app_with(&dir, SettingOverrides::default());
        assert_eq!(app.state(), AppState::Files);
        assert!(app.files.entries().is_empty());
    }

    #[test]
    fn test_create_saves_the_file_and_opens_its_menu() {
        let dir = TempDir::new().unwrap();
        let overrides = SettingOverrides {
            max_deviation: Some(80.0),
            ..Default::default()
        };
        let mut app = app_with(&dir, overrides);
        create(&mut app, "Étude salon", "Marque X\nSérie 1234");
        assert_eq!(app.state(), AppState::ModeSelect);
        assert_eq!(app.current_file().unwrap().name, "Étude salon");
        assert_eq!(
            app.max_deviation(),
            80.0,
            "the options typed go into the new file"
        );

        let (files, _) = TuningFileStore::at(dir.path()).list();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].description, "Marque X\nSérie 1234");
        assert_eq!(files[0].settings.max_deviation, 80.0);
        assert_eq!(files[0].settings.tolerance, 2.0, "the rest from the base");
    }

    #[test]
    fn test_typing_q_o_question_mark_in_the_form_is_text() {
        let dir = TempDir::new().unwrap();
        let mut app = app_with(&dir, SettingOverrides::default());
        app.handle_key_event(key(KeyCode::Char('n')));
        type_text(&mut app, "qo?");
        assert!(!app.should_quit());
        assert!(!app.settings.is_open() && !app.help.is_open());
        save_key(&mut app);
        assert_eq!(app.current_file().unwrap().name, "qo?");
    }

    #[test]
    fn test_open_restores_settings_and_saves_overrides() {
        let dir = TempDir::new().unwrap();
        let store = TuningFileStore::at(dir.path());
        let mut settings = base();
        settings.tolerance = 3.5;
        settings.a4 = 442.0;
        settings.max_deviation = 80.0;
        settings.target_curve = Some(StoredCurve {
            source: "/gone/retouche-5c.csv".into(),
            content: "A0, -30\nA4, 0\nC8, 40\n".into(),
            enabled: true,
        });
        store.save(&TuningFile::new("Piano", "", settings)).unwrap();

        // Without options: everything as saved, the curve from the copy.
        let mut app = app_with(&dir, SettingOverrides::default());
        app.handle_key_event(key(KeyCode::Enter));
        assert_eq!(app.state(), AppState::ModeSelect);
        assert_eq!(app.tolerance, 3.5);
        assert_eq!(app.configured_a4, 442.0);
        assert_eq!(app.max_deviation(), 80.0);
        let curve = app.stretch.as_ref().unwrap();
        assert!(
            (curve.offset_cents(21) + 30.0).abs() < 1e-3,
            "copy used, original gone"
        );

        // With --tolerance 2.5, opened from the list: ignored, with a
        // warning that says how to apply it.
        let overrides = SettingOverrides {
            tolerance: Some(2.5),
            ..Default::default()
        };
        let mut app = app_with(&dir, overrides.clone());
        assert!(app
            .files_notice()
            .is_some_and(|n| n.contains("--tolerance") && n.contains("NEW")));
        app.handle_key_event(key(KeyCode::Enter));
        assert_eq!(app.tolerance, 3.5, "existing file keeps its own");
        assert_eq!(store.list().0[0].settings.tolerance, 3.5);
        let warning = app
            .status
            .text_for(StatusId::ResumeWarning)
            .unwrap()
            .to_string();
        assert!(
            warning.contains("--tolerance") && warning.contains("--tuning-file \"Piano\""),
            "{warning}"
        );

        // Named with --tuning-file: applied and saved.
        let mut app = app_with(&dir, overrides);
        let file = TuningFileStore::at(dir.path()).find("piano").unwrap();
        app.open_file_with_overrides(file);
        assert_eq!(app.tolerance, 2.5);
        assert_eq!(app.configured_a4, 442.0, "others still from the file");
        assert_eq!(store.list().0[0].settings.tolerance, 2.5);
        assert!(app
            .status
            .text_for(StatusId::ResumeWarning)
            .is_some_and(|t| t.contains("Saved in this tuning file: --tolerance")));
    }

    #[test]
    fn test_esc_returns_to_the_list_and_q_quits() {
        let dir = TempDir::new().unwrap();
        let mut app = app_with(&dir, SettingOverrides::default());
        create(&mut app, "A", "");
        app.handle_key(KeyCode::Esc);
        assert_eq!(app.state(), AppState::Files);
        assert!(app.current_file().is_none());
        assert!(!app.should_quit());
        app.handle_key(KeyCode::Enter);
        app.handle_key(KeyCode::Char('q'));
        assert!(app.should_quit());
    }

    #[test]
    fn test_edit_and_delete_with_confirmation() {
        let dir = TempDir::new().unwrap();
        let store = TuningFileStore::at(dir.path());
        store.save(&TuningFile::new("Old", "x", base())).unwrap();
        let mut app = app_with(&dir, SettingOverrides::default());
        app.handle_key_event(key(KeyCode::Char('e')));
        app.handle_key_event(key(KeyCode::End));
        type_text(&mut app, "er");
        save_key(&mut app);
        assert_eq!(store.list().0[0].name, "Older");
        assert_eq!(app.state(), AppState::Files);

        app.handle_key_event(key(KeyCode::Char('d')));
        app.handle_key_event(key(KeyCode::Char('n'))); // cancel
        assert_eq!(store.list().0.len(), 1);
        app.handle_key_event(key(KeyCode::Char('d')));
        app.handle_key_event(key(KeyCode::Char('y')));
        assert!(store.list().0.is_empty());
        assert!(app.files.entries().is_empty());
    }

    #[test]
    fn test_tuning_sessions_are_linked_and_resumable() {
        let dir = TempDir::new().unwrap();
        let mut app = app_with(&dir, SettingOverrides::default());
        create(&mut app, "A", "");
        let id = app.current_file().unwrap().id.clone();
        app.mode_select.select(SelectedMode::ConcertPitch);
        app.handle_key(KeyCode::Enter);
        assert_eq!(app.state(), AppState::Tuning);
        let mut session = app.flow.as_ref().unwrap().session().clone();
        assert_eq!(session.tuning_file_id.as_deref(), Some(id.as_str()));

        // As if saved after a few notes, then pianito closed and reopened.
        session.current_note_index = 5;
        session.complete_note("F3", 0.5);
        let expected = session.current_note_index;
        let mut app = app_with(&dir, SettingOverrides::default());
        app.test_sessions = vec![session];
        app.refresh_files(None);
        assert!(app.files.entries()[0].unfinished.is_some());
        app.handle_key_event(key(KeyCode::Enter));
        assert!(app.mode_select.is_resume_selected(), "resume offered first");
        app.handle_key(KeyCode::Enter);
        assert_eq!(app.state(), AppState::Tuning);
        assert_eq!(app.flow.as_ref().unwrap().current_note_index(), expected);
    }

    #[test]
    fn test_verifications_are_kept_with_the_tuning_file() {
        let dir = tempfile::tempdir().unwrap();
        let file = TuningFile::new("Piano", "", base());
        let path = dir.path().join("verifications").join(file.file_name());
        let mut kept = crate::tuning::verification::Verifications::default();
        kept.keep(super::tests::d_sharp_2_report());
        kept.save(&path).unwrap();
        let mut app = app_with(&dir, SettingOverrides::default());
        app.open_file(file);
        app.stringing = Stringing::parse("C2,G3").unwrap();
        app.mode_select.select(SelectedMode::ConcertPitch);
        app.start_session();
        while app.tuning.as_ref().unwrap().note_name() != "D#2" {
            app.skip_note();
        }
        let t = render_text(&app, 120, 40).replace('\n', " ");
        let t: String = t.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(t.contains("Compromise (verification of 18 Dec. "), "{t}");
    }

    #[test]
    fn test_sessions_of_other_files_are_not_offered() {
        let dir = TempDir::new().unwrap();
        let store = TuningFileStore::at(dir.path());
        store.save(&TuningFile::new("Mine", "", base())).unwrap();
        let mut other = Session::concert_pitch(440.0);
        other.tuning_file_id = Some("someone-else".into());
        let mut app = app_with(&dir, SettingOverrides::default());
        app.test_sessions = vec![other, Session::concert_pitch(440.0)];
        app.refresh_files(None);
        app.handle_key_event(key(KeyCode::Enter));
        assert!(!app.mode_select.is_resume_selected());
    }

    #[test]
    fn test_resume_last_opens_newest_file_and_resumes() {
        let dir = TempDir::new().unwrap();
        let store = TuningFileStore::at(dir.path());
        let mut old = TuningFile::new("Old", "", base());
        old.modified_at = chrono::Utc::now() - chrono::Duration::days(2);
        let new = TuningFile::new("New", "", base());
        store.save(&old).unwrap();
        store.save(&new).unwrap();
        let mut session = Session::concert_pitch(440.0);
        session.tuning_file_id = Some(new.id.clone());
        session.current_note_index = 3;

        let mut app = app_with(&dir, SettingOverrides::default());
        app.test_sessions = vec![session];
        app.refresh_files(None);
        assert!(app.resume_last().is_ok());
        assert_eq!(app.state(), AppState::Tuning);
        assert_eq!(app.current_file().unwrap().name, "New");

        let mut app = app_with(&dir, SettingOverrides::default());
        let err = app.resume_last().unwrap_err();
        assert!(err.contains("no unfinished tuning"), "{err}");
        assert_eq!(app.state(), AppState::ModeSelect);
    }

    #[test]
    fn test_missing_profile_warns_and_blocks_register() {
        let dir = TempDir::new().unwrap();
        let store = TuningFileStore::at(dir.path());
        let mut settings = base();
        settings.stretch = StretchMode::Register;
        settings.profile = Some(ProfileRef {
            path: "/nonexistent/profile.json".into(),
            id: "no-such-profile-id".into(),
        });
        store.save(&TuningFile::new("P", "", settings)).unwrap();
        let mut app = app_with(&dir, SettingOverrides::default());
        app.handle_key_event(key(KeyCode::Enter));
        assert!(app
            .status
            .text_for(StatusId::ResumeWarning)
            .is_some_and(|t| t.contains("not loaded")));
        assert!(
            app.stretch_error().is_some(),
            "register without its profile: no tuning"
        );
    }

    /// A profile saved as `name` in `file`'s folder under `root`.
    fn saved_profile(root: &std::path::Path, file: &TuningFile, name: &str) -> PianoProfile {
        let mut profile = PianoProfile::new();
        profile.record_note(69, 440.0, 0.0);
        let dir = PianoProfile::dir_for_tuning_file_in(root, &file.file_name());
        profile.path = Some(dir.join(format!("{}.json", name)));
        profile.save().unwrap();
        profile
    }

    #[test]
    fn test_settings_offer_only_the_files_own_profiles() {
        let dir = TempDir::new().unwrap();
        let root = TempDir::new().unwrap();
        let store = TuningFileStore::at(dir.path());
        let a = TuningFile::new("A", "", base());
        let b = TuningFile::new("B", "", base());
        store.save(&a).unwrap();
        store.save(&b).unwrap();
        let mut app = app_with(&dir, SettingOverrides::default());
        app.profiles_root = Some(root.path().to_path_buf());
        saved_profile(root.path(), &a, "Avant accord");

        let for_a = app.profile_choices(Some(&a));
        assert_eq!(for_a.len(), 1);
        assert_eq!(for_a[0].name.as_deref(), Some("Avant accord"));
        assert_eq!(for_a[0].label, "Avant accord (partial, 1/88)");
        assert!(
            app.profile_choices(Some(&b)).is_empty(),
            "A's profile is not B's"
        );
    }

    #[test]
    fn test_profile_renamed_from_the_settings_follows_the_link() {
        let dir = TempDir::new().unwrap();
        let root = TempDir::new().unwrap();
        let store = TuningFileStore::at(dir.path());
        let mut file = TuningFile::new("A", "", base());
        store.save(&file).unwrap();
        let profile = saved_profile(root.path(), &file, "Avant");
        let old = profile.path.clone().unwrap();
        let link = ProfileRef {
            path: old.display().to_string(),
            id: profile.id.clone(),
        };
        file.settings.profile = Some(link.clone());
        store.save(&file).unwrap();
        let mut app = app_with(&dir, SettingOverrides::default());
        app.profiles_root = Some(root.path().to_path_buf());

        app.do_files_action(FilesAction::SaveSettings {
            index: 0,
            settings: file.settings.clone(),
            renames: vec![(link, "Après".into())],
            deletions: vec![],
        });
        let new = old.with_file_name("Après.json");
        assert!(new.exists() && !old.exists());
        let saved = &TuningFileStore::at(dir.path()).list().0[0];
        assert_eq!(
            saved.settings.profile.as_ref().map(|p| p.path.clone()),
            Some(new.display().to_string())
        );
    }

    #[test]
    fn test_profile_deleted_from_the_settings_unlinks_it() {
        let dir = TempDir::new().unwrap();
        let root = TempDir::new().unwrap();
        let store = TuningFileStore::at(dir.path());
        let mut file = TuningFile::new("A", "", base());
        store.save(&file).unwrap();
        let profile = saved_profile(root.path(), &file, "Vieux");
        let path = profile.path.clone().unwrap();
        let link = ProfileRef {
            path: path.display().to_string(),
            id: profile.id.clone(),
        };
        file.settings.profile = Some(link.clone());
        store.save(&file).unwrap();
        let mut app = app_with(&dir, SettingOverrides::default());
        app.profiles_root = Some(root.path().to_path_buf());
        app.profile = Some(profile);

        app.do_files_action(FilesAction::SaveSettings {
            index: 0,
            settings: file.settings.clone(),
            renames: vec![],
            deletions: vec![link],
        });
        assert!(!path.exists(), "file deleted");
        assert!(app.profile.is_none(), "unloaded");
        let saved = &TuningFileStore::at(dir.path()).list().0[0];
        assert_eq!(saved.settings.profile, None, "unlinked");
    }

    /// A tuning file and, in its profiles folder, a profile stopped
    /// midway (`notes` measured from A0) `days_old` days ago.
    fn app_with_partial_profile(notes: usize, days_old: i64) -> (TempDir, TempDir, App) {
        let dir = TempDir::new().unwrap();
        let root = TempDir::new().unwrap();
        let store = TuningFileStore::at(dir.path());
        let file = TuningFile::new("A", "", base());
        store.save(&file).unwrap();
        let mut profile = PianoProfile::new();
        profile.set_a4_reference(440.0);
        for i in 0..notes {
            profile.record_note(21 + i as u8, 27.5 * 2f32.powf(i as f32 / 12.0), -20.0);
        }
        let when = chrono::Utc::now() - chrono::Duration::days(days_old);
        profile.created_at = when;
        for note in profile.notes.iter_mut().flatten() {
            note.timestamp = when;
        }
        profile.pitch_check = vec![(69, -20.0)];
        let folder = PianoProfile::dir_for_tuning_file_in(root.path(), &file.file_name());
        profile.path = Some(folder.join("Moitié.json"));
        profile.save().unwrap();
        let mut app = app_with(&dir, SettingOverrides::default());
        app.profiles_root = Some(root.path().to_path_buf());
        app.open_file(file);
        (dir, root, app)
    }

    #[test]
    fn test_profiling_stopped_midway_is_offered_and_resumed() {
        let (_dir, _root, mut app) = app_with_partial_profile(10, 0);
        assert!(
            app.mode_select.is_resume_profiling_selected(),
            "preselected"
        );
        let area = Rect::new(0, 0, 80, 24);
        let mut buf = ratatui::buffer::Buffer::empty(area);
        ratatui::widgets::Widget::render(&app.mode_select, area, &mut buf);
        let text: String = (0..24)
            .flat_map(|y| (0..80).map(move |x| (x, y)))
            .map(|(x, y)| buf[(x, y)].symbol().to_string())
            .collect();
        assert!(text.contains("Resume profiling"), "{text}");
        assert!(text.contains("10/88 measured"), "{text}");
        assert!(!text.contains("days ago"), "{text}");

        app.handle_key(KeyCode::Enter);
        assert_eq!(app.state(), AppState::Profiling);
        let profiling = app.profiling.as_ref().unwrap();
        assert!(!profiling.is_checking_pitch(), "no pitch check again");
        assert_eq!(profiling.current_note_idx(), 10, "after the last measured");
        assert_eq!(profiling.profile().progress().0, 10);
        assert_eq!(profiling.profile().name().as_deref(), Some("Moitié"));
        assert_eq!(profiling.check_offsets(), &[(69, -20.0)]);
    }

    #[test]
    fn test_d_removes_a_resume_entry_after_confirming() {
        let dir = TempDir::new().unwrap();
        let mut app = app_with(&dir, SettingOverrides::default());
        create(&mut app, "A", "");
        let id = app.current_file().unwrap().id.clone();
        let mut session = Session::new(TuningMode::Profile, 440.0);
        session.tuning_file_id = Some(id);
        session.complete_note("A0", 0.5);
        app.test_sessions = vec![session];
        app.after_file_opened();
        assert!(app.mode_select.is_resume_selected());
        let menu = |app: &App| {
            let area = Rect::new(0, 0, 100, 40);
            let mut buf = ratatui::buffer::Buffer::empty(area);
            ratatui::widgets::Widget::render(&app.mode_select, area, &mut buf);
            (0..40)
                .map(|y| (0..100).map(|x| buf[(x, y)].symbol()).collect::<String>() + "\n")
                .collect::<String>()
        };
        let t = menu(&app);
        assert!(t.contains("[D] Remove from the menu"), "{t}");
        // Not on a mode's box.
        app.handle_key(KeyCode::Down);
        assert!(!menu(&app).contains("[D] Remove"));
        app.handle_key(KeyCode::Char('d'));
        assert!(!app.mode_select.is_confirming_dismiss());
        app.handle_key(KeyCode::Up);
        // D asks; any key but Y keeps it.
        app.handle_key(KeyCode::Char('d'));
        let t = menu(&app);
        assert!(t.contains("Remove this session from the menu?"), "{t}");
        assert!(t.contains("[Y] Remove  [N] Keep"), "{t}");
        app.handle_key(KeyCode::Char('n'));
        assert!(app.mode_select.has_resume());
        assert!(menu(&app).contains("Worst Notes First, 1/88"));
        // Y removes it: marked, its notes kept.
        app.handle_key(KeyCode::Char('d'));
        app.handle_key(KeyCode::Char('y'));
        assert!(!app.mode_select.has_resume());
        assert!(app.resumable.is_none());
        assert!(app.test_sessions[0].dismissed);
        assert_eq!(app.test_sessions[0].completed_notes.len(), 1);
        assert_eq!(app.state(), AppState::ModeSelect);
    }

    #[test]
    fn test_d_removes_a_profiling_from_the_menu() {
        let (_dir, root, mut app) = app_with_partial_profile(10, 0);
        assert!(app.mode_select.is_resume_profiling_selected());
        app.handle_key(KeyCode::Char('d'));
        app.handle_key(KeyCode::Char('y'));
        assert!(app.resumable_profile.is_none());
        assert!(!app.mode_select.is_resume_profiling_selected());
        // Saved: not offered again on opening the file.
        let file = app.current_file.clone().unwrap();
        app.open_file(file.clone());
        assert!(app.resumable_profile.is_none());
        let folder = PianoProfile::dir_for_tuning_file_in(root.path(), &file.file_name());
        let kept = PianoProfile::list_in(&folder).unwrap();
        assert_eq!(kept.len(), 1, "the profile is kept");
        assert!(kept[0].dismissed);
        assert_eq!(kept[0].progress().0, 10);
    }

    #[test]
    fn test_old_profiling_warns_and_finished_one_is_not_offered() {
        let (_dir, _root, app) = app_with_partial_profile(10, 9);
        let summary =
            App::profiling_summary(app.resumable_profile.as_ref().unwrap(), chrono::Utc::now());
        assert!(summary.contains("9 days ago"), "{summary}");

        // A newer finished profile replaces it.
        let (_dir, root, mut app) = app_with_partial_profile(10, 1);
        let file = app.current_file.clone().unwrap();
        let mut done = PianoProfile::new();
        done.record_note(69, 440.0, 0.0);
        done.mark_finished();
        let folder = PianoProfile::dir_for_tuning_file_in(root.path(), &file.file_name());
        done.path = Some(folder.join("Complet.json"));
        done.save().unwrap();
        app.open_file(file);
        assert!(app.resumable_profile.is_none());
        assert!(!app.mode_select.is_resume_profiling_selected());
    }

    #[test]
    fn test_profile_named_at_the_end_of_profiling() {
        let dir = TempDir::new().unwrap();
        let root = TempDir::new().unwrap();
        let mut app = app_with(&dir, SettingOverrides::default());
        app.profiles_root = Some(root.path().to_path_buf());
        create(&mut app, "A", "");
        app.start_profiling();
        let path = app
            .profiling
            .as_ref()
            .unwrap()
            .profile()
            .path
            .clone()
            .unwrap();
        let file = app.current_file.clone().unwrap();
        assert_eq!(
            path.parent().unwrap(),
            PianoProfile::dir_for_tuning_file_in(root.path(), &file.file_name()),
            "saved in the tuning file's folder"
        );
        app.finish_profiling();
        assert_eq!(app.state(), AppState::A4Advice);
        app.handle_key_event(key(KeyCode::Down)); // to the name
        for _ in 0..30 {
            app.handle_key_event(key(KeyCode::Backspace));
        }
        type_text(&mut app, "Avant accord");
        save_key(&mut app);
        assert_eq!(app.state(), AppState::ModeSelect);
        let named = path.with_file_name("Avant accord.json");
        assert_eq!(app.profile.as_ref().unwrap().path.as_ref(), Some(&named));
        let saved = &TuningFileStore::at(dir.path()).list().0[0];
        assert_eq!(
            saved.settings.profile.as_ref().map(|p| p.path.clone()),
            Some(named.display().to_string())
        );
    }

    #[test]
    fn test_finished_profile_is_marked_finished() {
        let mut app = App::new();
        app.start_profiling();
        assert!(app.profiling.as_ref().unwrap().profile().is_partial());
        app.finish_profiling();
        assert!(!app.profile.as_ref().unwrap().is_partial());
    }

    #[test]
    fn test_finished_profile_is_linked_to_the_file() {
        let dir = TempDir::new().unwrap();
        let mut app = app_with(&dir, SettingOverrides::default());
        create(&mut app, "A", "");
        app.start_profiling();
        app.finish_profiling();
        let file = &TuningFileStore::at(dir.path()).list().0[0];
        let linked = file.settings.profile.as_ref().expect("profile linked");
        assert_eq!(Some(&linked.id), app.profile.as_ref().map(|p| &p.id));
    }

    #[test]
    fn test_profiling_ends_on_the_menu_without_starting_a_tuning() {
        let mut app = App::new();
        app.mode_select.select(SelectedMode::Profile);
        app.start_session();
        assert_eq!(app.state(), AppState::Profiling);
        app.finish_profiling();
        assert_eq!(app.state(), AppState::A4Advice);
        app.handle_key_event(key(KeyCode::Esc));
        assert_eq!(app.state(), AppState::ModeSelect);
        assert!(app.flow.is_none(), "no tuning session opened");
        assert!(app.profile.is_some(), "the new profile is loaded");
        assert_eq!(app.mode_select.selected(), SelectedMode::WorstFirst);
        assert!(app
            .status
            .text_for(StatusId::ResumeWarning)
            .is_some_and(|t| t.contains("A4 kept")));
    }

    /// A profile `cents` off equal temperament at 440 on every key.
    fn offset_profile(cents: f32) -> PianoProfile {
        let mut profile = PianoProfile::new();
        for midi in 21..=108u8 {
            let et = 440.0 * 2f32.powf((midi as f32 - 69.0) / 12.0);
            profile.record_note(midi, et * 2f32.powf(cents / 1200.0), cents);
        }
        profile
    }

    /// App with a profile `cents` off on every key, Worst Notes First
    /// selected.
    fn flat_app(cents: f32) -> App {
        let mut app = App::new();
        app.set_stretch_mode(StretchMode::Off);
        app.profile = Some(offset_profile(cents));
        app.mode_select.select(SelectedMode::WorstFirst);
        app
    }

    #[test]
    fn test_notes_far_below_offer_a_pitch_raise() {
        let mut app = flat_app(-60.0);
        app.handle_key(KeyCode::Enter);
        assert_eq!(app.state(), AppState::RaisePlan);
        app.handle_key(KeyCode::Esc);
        assert_eq!(app.state(), AppState::ModeSelect, "Back");

        // Within the cap (5 c by default): no pitch-raise screen.
        let mut app = flat_app(-4.0);
        app.handle_key(KeyCode::Enter);
        assert_eq!(app.state(), AppState::Tuning);
        assert_eq!(app.flow.as_ref().unwrap().session().raise_cap, None);
    }

    #[test]
    fn test_recent_pitch_raise_is_warned() {
        let dir = TempDir::new().unwrap();
        let mut app = app_with(&dir, SettingOverrides::default());
        create(&mut app, "A", "");
        let id = app.current_file.as_ref().unwrap().id.clone();
        let mut last = Session::new(TuningMode::Profile, 440.0);
        last.tuning_file_id = Some(id);
        last.raise_cap = Some(app.raise_cap);
        last.updated_at = chrono::Utc::now() - chrono::Duration::days(10);
        app.test_sessions = vec![last];
        assert_eq!(app.days_since_last_raise(), Some(10));
        app.set_stretch_mode(StretchMode::Off);
        app.profile = Some(offset_profile(-60.0));
        let screen = app.raise_plan_screen().expect("pitch raise offered");
        let area = Rect::new(0, 0, 80, 24);
        let mut buf = ratatui::buffer::Buffer::empty(area);
        ratatui::widgets::Widget::render(&screen, area, &mut buf);
        let text: String = (0..24)
            .flat_map(|y| (0..80).map(move |x| (x, y)))
            .map(|(x, y)| buf[(x, y)].symbol().to_string())
            .collect();
        assert!(text.contains("10 days ago"), "{text}");
    }

    #[test]
    fn test_full_targets_anyway() {
        let mut app = flat_app(-60.0);
        app.handle_key(KeyCode::Enter);
        app.handle_key(KeyCode::Down);
        app.handle_key(KeyCode::Enter);
        assert_eq!(app.state(), AppState::Tuning);
        assert_eq!(app.flow.as_ref().unwrap().session().raise_cap, None);
        assert!(!app.tuning.as_ref().unwrap().awaits_start_pitch());
    }

    #[test]
    fn test_pitch_raise_session_caps_each_note_from_its_start_pitch() {
        let mut app = flat_app(-60.0);
        app.handle_key(KeyCode::Enter); // pitch-raise screen
        app.handle_key(KeyCode::Enter); // pitch-raise session
        assert_eq!(app.state(), AppState::Tuning);
        assert_eq!(app.flow.as_ref().unwrap().session().raise_cap, Some(5.0));
        // First note of the order: skip a muting step if there is one.
        while app.tuning.as_ref().unwrap().shows_mute_level() {
            app.handle_key(KeyCode::Char(' '));
        }
        let tuning = app.tuning.as_ref().unwrap();
        assert!(tuning.awaits_start_pitch());
        let final_target = tuning.target_freq();
        let start = final_target * 2f32.powf(-60.0 / 1200.0);
        let center = app.current_target_freq().unwrap();
        assert!(
            (1200.0 * (center / start).log2()).abs() < 0.5,
            "searched at the start"
        );

        // Space before the start pitch: refused.
        app.handle_key(KeyCode::Char(' '));
        assert!(app.tuning.as_ref().unwrap().awaits_start_pitch());

        // The attack first (left out), then the steady part.
        app.update_pitch(start, 0.9);
        app.tuning
            .as_mut()
            .unwrap()
            .backdate_strike(Duration::from_secs(2));
        for _ in 0..5 {
            app.update_pitch(start, 0.9);
        }
        let tuning = app.tuning.as_ref().unwrap();
        assert!(!tuning.awaits_start_pitch());
        let raised = 1200.0 * (tuning.target_freq() / start).log2();
        assert!((raised - 5.0).abs() < 0.1, "{raised}");
        assert!((tuning.raise_remaining().unwrap() - 55.0).abs() < 0.1);

        // In tune at the session target: green, and 55 c left.
        let target = tuning.target_freq();
        app.update_pitch(target, 0.9);
        let index = app.flow.as_ref().unwrap().current_note_index();
        while app.flow.as_ref().unwrap().current_note_index() == index {
            app.update_pitch(target, 0.9);
            app.handle_key(KeyCode::Char(' '));
        }
        assert_eq!(app.raise_left.len(), 1);
        assert!((app.raise_left[0].1 - 55.0).abs() < 0.1);
    }

    #[test]
    fn test_recommended_a4_is_saved_in_the_tuning_file() {
        let dir = TempDir::new().unwrap();
        let mut app = app_with(&dir, SettingOverrides::default());
        create(&mut app, "A", "");
        app.set_stretch_mode(StretchMode::Off);
        app.start_profiling();
        // As if all 88 keys had been measured 10 c flat.
        app.profiling = None;
        app.cli_profile = Some(offset_profile(-10.0));
        app.reset();
        let profile = app.profile.clone().unwrap();
        let advice = PitchAdvice::new(&profile, 440.0, |m| app.target_for_midi(m));
        app.a4_advice = Some(A4AdviceScreen::new(advice, 88, "2026-11-28 18h45"));
        app.state = AppState::A4Advice;
        // 'o' and '?' are text here, not the overlays.
        app.handle_key_event(key(KeyCode::Char('o')));
        assert!(!app.settings.is_open());
        app.handle_key_event(key(KeyCode::Backspace));
        save_key(&mut app);
        assert_eq!(app.state(), AppState::ModeSelect);
        assert!((app.configured_a4 - 437.4).abs() < 1e-3);
        let file = &TuningFileStore::at(dir.path()).list().0[0];
        assert!((file.settings.a4 - 437.4).abs() < 1e-3);
        assert_eq!(app.mode_select.selected(), SelectedMode::WorstFirst);
    }

    #[test]
    fn test_esc_while_profiling_keeps_the_loaded_profile() {
        let dir = TempDir::new().unwrap();
        let mut app = app_with(&dir, SettingOverrides::default());
        create(&mut app, "A", "");
        app.start_profiling();
        app.finish_profiling();
        app.handle_key_event(key(KeyCode::Esc)); // A4 kept
        let loaded = app.profile.as_ref().unwrap().id.clone();

        // Profile again, a few notes, then Esc.
        app.mode_select.select(SelectedMode::Profile);
        app.handle_key_event(key(KeyCode::Enter));
        assert_eq!(app.state(), AppState::Profiling);
        app.handle_key_event(key(KeyCode::Char('s')));
        app.handle_key_event(key(KeyCode::Esc));

        assert_eq!(app.state(), AppState::ModeSelect);
        assert_eq!(app.profile.as_ref().map(|p| &p.id), Some(&loaded));
        let file = &TuningFileStore::at(dir.path()).list().0[0];
        assert_eq!(file.settings.profile.as_ref().map(|p| &p.id), Some(&loaded));
        assert_eq!(app.mode_select.selected(), app.default_mode);
    }

    #[test]
    fn test_esc_while_profiling_goes_back_to_the_menu() {
        let mut app = App::new();
        app.mode_select.select(SelectedMode::Profile);
        app.start_session();
        app.handle_key(KeyCode::Esc);
        assert_eq!(app.state(), AppState::ModeSelect);
        assert!(!app.should_quit());
        assert!(app.profiling.is_none());
    }

    #[test]
    fn test_target_hidden_only_while_the_curve_waits_for_the_profile() {
        let mut app = App::new();
        app.set_stretch_mode(StretchMode::Register);
        app.start_profiling();
        assert!(!app.profiling.as_ref().unwrap().shows_target());

        app.profile = Some(offset_profile(0.0));
        app.start_profiling();
        assert!(
            app.profiling.as_ref().unwrap().shows_target(),
            "profile loaded"
        );

        let mut app = App::new();
        app.set_stretch_mode(StretchMode::Railsback);
        app.start_profiling();
        assert!(app.profiling.as_ref().unwrap().shows_target(), "railsback");
    }

    #[test]
    fn test_worst_first_needs_a_profile() {
        let mut app = App::new();
        app.mode_select.select(SelectedMode::WorstFirst);
        app.handle_key(KeyCode::Enter);
        assert_eq!(app.state(), AppState::ModeSelect);
        assert!(app.flow.is_none());
        assert!(app
            .status
            .text_for(StatusId::StretchUnavailable)
            .is_some_and(|t| t.contains("run Profile Piano first")));
    }

    #[test]
    fn test_worst_first_tunes_in_the_profile_order() {
        let mut app = App::new();
        // Every note on its target except D6, 9 c flat.
        let d6 = 86 - 21;
        let mut profile = PianoProfile::new();
        for i in 0..88usize {
            let midi = 21 + i as u8;
            let target = app.target_for_midi(midi);
            let freq = if i == d6 {
                target * 2f32.powf(-9.0 / 1200.0)
            } else {
                target
            };
            profile.record_note(midi, freq, 0.0);
        }
        app.profile = Some(profile);
        app.raise_cap = 20.0; // D6 is 9 c flat: no pitch raise
        app.touch_up = 0.0; // every note
        app.mode_select.select(SelectedMode::WorstFirst);
        app.handle_key(KeyCode::Enter);
        assert_eq!(app.state(), AppState::Tuning);
        let flow = app.flow.as_mut().unwrap();
        assert_eq!(flow.session().mode, TuningMode::Profile);
        assert_eq!(flow.session().touch_up, None);
        // The temperament octave first, then the worst note.
        for _ in 0..13 {
            flow.skip_current_note();
        }
        assert_eq!(flow.current_note().unwrap().midi, 86);
    }

    /// App with a profile where every note is on its target except
    /// `off`: (MIDI, cents).
    fn app_with_offsets(off: &[(u8, f32)]) -> App {
        let mut app = App::new();
        let mut profile = PianoProfile::new();
        for midi in 21..=108u8 {
            let cents = off
                .iter()
                .find(|(m, _)| *m == midi)
                .map_or(0.0, |&(_, c)| c);
            let freq = app.target_for_midi(midi) * 2f32.powf(cents / 1200.0);
            profile.record_note(midi, freq, 0.0);
        }
        app.profile = Some(profile);
        app.raise_cap = 20.0;
        app.mode_select.select(SelectedMode::WorstFirst);
        app
    }

    #[test]
    fn test_touch_up_tunes_only_the_notes_beyond_the_threshold() {
        // Default threshold 3 c: D6 (9 c flat), C4 (4 c sharp, in the
        // temperament octave) and A0 (-3.5 c); E5 (2 c) is close enough.
        let mut app = app_with_offsets(&[(86, -9.0), (60, 4.0), (21, -3.5), (76, 2.0)]);
        assert_eq!(app.touch_up, 3.0);
        app.handle_key(KeyCode::Enter);
        assert_eq!(app.state(), AppState::Tuning);
        let flow = app.flow.as_mut().unwrap();
        assert_eq!(flow.session().touch_up, Some(3.0), "kept for resuming");
        assert_eq!(flow.current_note().unwrap().total_notes, 3);
        let mut order = Vec::new();
        while let Some(note) = flow.current_note() {
            order.push(note.midi);
            flow.skip_current_note();
        }
        assert_eq!(
            order,
            vec![60, 86, 21],
            "temperament octave, then worst first"
        );
        assert!(app
            .status
            .text_for(StatusId::ResumeWarning)
            .is_some_and(|t| t.contains("3 notes beyond 3 c")));
    }

    #[test]
    fn test_touch_up_with_nothing_beyond_stays_on_the_menu() {
        let mut app = app_with_offsets(&[(60, 2.5)]);
        app.handle_key(KeyCode::Enter);
        assert_eq!(app.state(), AppState::ModeSelect);
        assert!(app.flow.is_none());
        assert!(app
            .status
            .text_for(StatusId::ResumeWarning)
            .is_some_and(|t| t.contains("nothing to touch up")));
    }

    fn set_tolerance_in_form(app: &mut App, value: &str) {
        app.handle_key_event(key(KeyCode::Down)); // A4 -> tolerance
        for _ in 0..10 {
            app.handle_key_event(key(KeyCode::Backspace));
        }
        type_text(app, value);
    }

    #[test]
    fn test_settings_edited_from_the_list_are_saved() {
        let dir = TempDir::new().unwrap();
        let store = TuningFileStore::at(dir.path());
        store.save(&TuningFile::new("P", "", base())).unwrap();
        let mut app = app_with(&dir, SettingOverrides::default());
        app.handle_key_event(key(KeyCode::Char('s')));
        assert!(app.files.is_typing());
        set_tolerance_in_form(&mut app, "q3"); // 'q' is text here, and invalid
        save_key(&mut app);
        assert!(app.files.is_typing(), "invalid value: form stays open");
        assert!(!app.should_quit());
        app.handle_key_event(key(KeyCode::Home));
        app.handle_key_event(key(KeyCode::Delete));
        save_key(&mut app);
        assert_eq!(app.state(), AppState::Files);
        assert_eq!(store.list().0[0].settings.tolerance, 3.0);
    }

    #[test]
    fn test_settings_edited_from_the_menu_apply_at_once() {
        let dir = TempDir::new().unwrap();
        let mut app = app_with(&dir, SettingOverrides::default());
        create(&mut app, "P", "");
        assert_eq!(app.tolerance, 2.0);
        app.handle_key(KeyCode::Char('s'));
        assert_eq!(app.state(), AppState::Files);
        set_tolerance_in_form(&mut app, "1.5");
        save_key(&mut app);
        assert_eq!(app.state(), AppState::ModeSelect, "back to the menu");
        assert_eq!(app.current_file().unwrap().name, "P");
        assert_eq!(app.tolerance, 1.5);

        // Esc from the form also goes back to the menu, unchanged.
        app.handle_key(KeyCode::Char('s'));
        app.handle_key_event(key(KeyCode::Esc));
        assert_eq!(app.state(), AppState::ModeSelect);
        assert_eq!(app.tolerance, 1.5);
    }

    #[test]
    fn test_command_line_is_dropped_once_a_file_is_opened() {
        let dir = TempDir::new().unwrap();
        let store = TuningFileStore::at(dir.path());
        store.save(&TuningFile::new("A", "", base())).unwrap();
        let overrides = SettingOverrides {
            tolerance: Some(4.0),
            ..Default::default()
        };
        let mut app = app_with(&dir, overrides);
        app.handle_key_event(key(KeyCode::Enter)); // A, from the list
        assert_eq!(app.tolerance, 2.0);
        app.handle_key(KeyCode::Esc);
        assert!(app.files_notice().is_none(), "no longer pending");
        // A file created now doesn't get them either.
        create(&mut app, "B", "");
        assert_eq!(app.tolerance, 2.0);
        assert!(store.list().0.iter().all(|f| f.settings.tolerance == 2.0));
    }

    #[test]
    fn test_resume_with_a_named_file_resumes_that_one() {
        let dir = TempDir::new().unwrap();
        let store = TuningFileStore::at(dir.path());
        let named = TuningFile::new("Named", "", base());
        let mut newer = TuningFile::new("Newer", "", base());
        newer.modified_at = chrono::Utc::now() + chrono::Duration::hours(1);
        store.save(&named).unwrap();
        store.save(&newer).unwrap();
        let mut session = Session::concert_pitch(440.0);
        session.tuning_file_id = Some(named.id.clone());
        let mut app = app_with(&dir, SettingOverrides::default());
        app.test_sessions = vec![session];
        app.open_file_with_overrides(named);
        assert!(app.resume_last().is_ok());
        assert_eq!(app.current_file().unwrap().name, "Named");
        assert_eq!(app.state(), AppState::Tuning);
    }

    #[test]
    fn test_settings_overlay_names_the_file() {
        let dir = TempDir::new().unwrap();
        let mut app = app_with(&dir, SettingOverrides::default());
        create(&mut app, "Étude salon", "");
        let rows = app.settings_rows();
        assert_eq!(rows[0].0, "Tuning file");
        assert_eq!(rows[0].2, "Étude salon");
    }
}
