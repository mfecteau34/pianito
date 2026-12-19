//! CLI arguments and configuration.

use clap::{Parser, Subcommand};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

use crate::tuning::profile::PianoProfile;
use crate::tuning::stretch::{StretchCurve, StretchMode};

/// CLI Piano Tuner with guided coaching.
#[derive(Parser, Debug)]
#[command(name = "pianito")]
#[command(author, version, about, long_about = None)]
pub struct Args {
    #[command(subcommand)]
    pub command: Option<Command>,

    /// Open the most recently used tuning file (or the one given with
    /// --tuning-file) and resume its unfinished tuning right away.
    #[arg(long)]
    pub resume: bool,

    /// Open this tuning file directly (its name, as on the start screen)
    /// and apply the other options given to it, saving them. Without it,
    /// options only go into a new tuning file created at start; an existing
    /// file opened from the list keeps its own settings.
    #[arg(long, value_name = "NAME")]
    pub tuning_file: Option<String>,

    /// Start with Quick Tune preselected (tune relative to current pitch center).
    #[arg(long, conflicts_with = "no_quick")]
    pub quick: bool,

    /// Preselect Concert Pitch again in a tuning file saved with --quick.
    #[arg(long)]
    pub no_quick: bool,

    /// Custom A4 reference frequency in Hz.
    #[arg(long)]
    pub a4: Option<f32>,

    /// Beep once when a note locks into the in-tune zone.
    #[arg(long, conflicts_with = "no_beep")]
    pub beep: bool,

    /// Turn the lock beep off (in a tuning file saved with --beep).
    #[arg(long)]
    pub no_beep: bool,

    /// After each note, offer to verify it: every string and the unison
    /// recorded and checked with a slower, more reliable analysis; a report
    /// tells which string to touch up. Saved in the tuning file.
    #[arg(long, conflicts_with = "no_verify")]
    pub verify: bool,

    /// Stop verifying notes (in a tuning file saved with --verify).
    #[arg(long)]
    pub no_verify: bool,

    /// Keep the takes of --verify as WAV files, one folder per note, in the
    /// data folder's `recordings`. Saved in the tuning file.
    #[arg(long, conflicts_with = "no_keep_recordings")]
    pub keep_recordings: bool,

    /// Stop keeping the takes (in a tuning file saved with
    /// --keep-recordings).
    #[arg(long)]
    pub no_keep_recordings: bool,

    /// How piano stretch is applied to tuning targets.
    #[arg(long, value_enum)]
    pub stretch: Option<StretchMode>,

    /// Largest gap, in cents, between a reading and the current note's
    /// target for the reading to count as that note (10-400). The default,
    /// 200, is the guided search's own reach. Lower it (e.g. 80) to keep the
    /// previous key, still ringing after you move on, off the needle; raise
    /// it, up to 400, for a piano whose strings sit further than 2 semitones
    /// from their targets.
    #[arg(long, value_name = "CENTS", value_parser = parse_max_deviation)]
    pub max_deviation: Option<f32>,

    /// Width of the in-tune zone, in cents either side of the target
    /// (0.5-50; default 2, or `tolerance` in the config file). Drives the
    /// meter's green zone, the lock and its beep, the confirm warning and
    /// the end-of-session breakdown.
    #[arg(long, value_name = "CENTS", value_parser = parse_tolerance)]
    pub tolerance: Option<f32>,

    /// Pitch raise: the most a note goes up in one pitch-raise session, in
    /// cents (1-50; default 5). Saved in the tuning file.
    #[arg(long, value_name = "CENTS", value_parser = parse_raise_cap)]
    pub raise_cap: Option<f32>,

    /// Pitch raise: days suggested between two pitch-raise sessions (1-365;
    /// default 21). Saved in the tuning file.
    #[arg(long = "raise-wait", value_name = "DAYS", value_parser = parse_raise_wait)]
    pub raise_wait_days: Option<u32>,

    /// Worst Notes First skips the notes already within this many cents of
    /// their target, and ends when none is left (0-50; 0 = every note;
    /// default 3). Saved in the tuning file.
    #[arg(long = "touch-up", value_name = "CENTS", value_parser = parse_touch_up)]
    pub touch_up: Option<f32>,

    /// Where 2 and 3 strings a note start, from the bass: the first
    /// 2-string note and the first 3-string note, e.g. `C2,G3` (default
    /// `B1,A3`). Look inside the piano. Saved in the tuning file.
    #[arg(long = "strings", value_name = "NOTE,NOTE", value_parser = crate::tuning::Stringing::parse)]
    pub stringing: Option<crate::tuning::Stringing>,

    /// How the other strings of a 2- or 3-string note are tuned once the
    /// first is on target (default: ear). Saved in the tuning file
    #[arg(long, value_enum, value_name = "METHOD")]
    pub unison: Option<crate::tuning::tuning_file::UnisonMethod>,

    /// Tune to a target curve read from FILE instead of the stretch mode:
    /// one `note, cents` line per key (cents from equal temperament; keys
    /// left out are interpolated). See the README for the format.
    #[arg(long, value_name = "FILE", conflicts_with = "no_target_curve")]
    pub target_curve: Option<PathBuf>,

    /// Stop using the target curve saved in the tuning file (back to
    /// --stretch).
    #[arg(long)]
    pub no_target_curve: bool,

    /// Load a saved profile (a JSON file from the profiles folder) so
    /// `--stretch profile`, `register` or `wide` can use it without
    /// profiling again.
    #[arg(long, value_name = "FILE", conflicts_with = "no_profile")]
    pub profile: Option<PathBuf>,

    /// Unlink the profile saved in the tuning file.
    #[arg(long)]
    pub no_profile: bool,
}

impl Args {
    /// The settings given on the command line, to replace (and be saved
    /// into) a tuning file's. The target curve and profile are read by
    /// `main` and filled in there.
    pub fn setting_overrides(&self) -> crate::tuning::tuning_file::SettingOverrides {
        crate::tuning::tuning_file::SettingOverrides {
            a4: self.a4,
            tolerance: self.tolerance,
            max_deviation: self.max_deviation,
            raise_cap: self.raise_cap,
            raise_wait_days: self.raise_wait_days,
            touch_up: self.touch_up,
            stringing: self.stringing,
            unison: self.unison,
            stretch: self.stretch,
            beep: match (self.beep, self.no_beep) {
                (true, _) => Some(true),
                (_, true) => Some(false),
                _ => None,
            },
            verify: match (self.verify, self.no_verify) {
                (true, _) => Some(true),
                (_, true) => Some(false),
                _ => None,
            },
            keep_recordings: match (self.keep_recordings, self.no_keep_recordings) {
                (true, _) => Some(true),
                (_, true) => Some(false),
                _ => None,
            },
            quick_mode: match (self.quick, self.no_quick) {
                (true, _) => Some(true),
                (_, true) => Some(false),
                _ => None,
            },
            target_curve: None,
            clear_target_curve: self.no_target_curve,
            profile: None,
            clear_profile: self.no_profile,
        }
    }
}

/// Default for `--max-deviation`: the guided search's default reach
/// (`PitchDetector::DEFAULT_TARGET_BAND_CENTS`), so by default nothing it
/// finds is dropped and behaviour matches the plain guided detector.
pub const DEFAULT_MAX_DEVIATION_CENTS: f32 = 200.0;

/// Parse and validate `--max-deviation`. Above 200 c the guided search
/// widens to match, up to 400 c (4 semitones: wider would hold too many
/// other notes to tell which one is being tuned); below 10 c it would
/// reject a note that is merely being tuned.
fn parse_max_deviation(s: &str) -> Result<f32, String> {
    let cents: f32 = s
        .parse()
        .map_err(|_| format!("'{}' is not a valid number", s))?;
    if !(10.0..=400.0).contains(&cents) {
        return Err("max deviation must be between 10 and 400 cents".to_string());
    }
    Ok(cents)
}

fn parse_raise_cap(s: &str) -> Result<f32, String> {
    use crate::tuning::tuning_file::RAISE_CAP_RANGE;
    let cents: f32 = s
        .parse()
        .map_err(|_| format!("'{}' is not a valid number", s))?;
    if !RAISE_CAP_RANGE.contains(&cents) {
        return Err(format!(
            "raise cap must be between {} and {} cents",
            RAISE_CAP_RANGE.start(),
            RAISE_CAP_RANGE.end()
        ));
    }
    Ok(cents)
}

fn parse_touch_up(s: &str) -> Result<f32, String> {
    use crate::tuning::tuning_file::TOUCH_UP_RANGE;
    let cents: f32 = s
        .parse()
        .map_err(|_| format!("'{}' is not a valid number", s))?;
    if !TOUCH_UP_RANGE.contains(&cents) {
        return Err(format!(
            "touch-up threshold must be between {} and {} cents",
            TOUCH_UP_RANGE.start(),
            TOUCH_UP_RANGE.end()
        ));
    }
    Ok(cents)
}

fn parse_raise_wait(s: &str) -> Result<u32, String> {
    use crate::tuning::tuning_file::RAISE_WAIT_RANGE;
    let days: u32 = s
        .parse()
        .map_err(|_| format!("'{}' is not a whole number of days", s))?;
    if !RAISE_WAIT_RANGE.contains(&days) {
        return Err(format!(
            "raise wait must be between {} and {} days",
            RAISE_WAIT_RANGE.start(),
            RAISE_WAIT_RANGE.end()
        ));
    }
    Ok(days)
}

/// Accepted tolerances (cents).
pub const TOLERANCE_RANGE: std::ops::RangeInclusive<f32> = 0.5..=50.0;

fn parse_tolerance(s: &str) -> Result<f32, String> {
    let cents: f32 = s
        .parse()
        .map_err(|_| format!("'{}' is not a valid number", s))?;
    if !TOLERANCE_RANGE.contains(&cents) {
        return Err("tolerance must be between 0.5 and 50 cents".to_string());
    }
    Ok(cents)
}

/// Subcommands.
#[derive(Subcommand, Debug)]
pub enum Command {
    /// Analyze a recording for pitch.
    Analyze {
        /// Path to WAV file.
        file: String,
    },
    /// Generate a reference tone.
    Reference {
        /// Note name (e.g., "A4", "C5").
        note: String,
        /// Duration in seconds (0-60).
        #[arg(long, default_value = "2.0", value_parser = parse_duration)]
        duration: f32,
    },
    /// Show tuning history.
    History,
    /// Clear saved sessions.
    Reset,
}

/// Parse and validate the reference tone duration.
///
/// NOTE: `Duration::from_secs_f32` panics on negative/NaN values and huge
/// values overflow the sample buffer allocation, so reject them at the CLI
/// edge. The range check also rejects NaN and infinity.
fn parse_duration(s: &str) -> Result<f32, String> {
    let duration: f32 = s
        .parse()
        .map_err(|_| format!("'{}' is not a valid number", s))?;
    if !(0.0..=60.0).contains(&duration) {
        return Err("duration must be between 0 and 60 seconds".to_string());
    }
    Ok(duration)
}

/// Application configuration loaded from file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    /// Default A4 reference.
    #[serde(default = "default_a4")]
    pub a4: f32,
    /// Default tolerance in cents.
    #[serde(default = "default_tolerance")]
    pub tolerance: f32,
    /// Enable beep on lock.
    #[serde(default)]
    pub beep: bool,
    /// Default tuning mode ("concert" or "quick").
    #[serde(default = "default_mode")]
    pub default_mode: String,
    /// How stretch is applied to tuning targets ("off", "railsback", or
    /// "profile"); see [`StretchMode`].
    #[serde(default)]
    pub stretch: StretchMode,
}

fn default_a4() -> f32 {
    440.0
}

/// Default in-tune zone, in cents. 2 rather than a guitar tuner's 5: on a
/// piano a 5-cent error beats audibly against the octave (about 1.3 beats/s
/// at A4), while the reading's own jitter (about ±0.5-1 c) would make a
/// 1-cent zone flicker.
pub const DEFAULT_TOLERANCE_CENTS: f32 = 2.0;

fn default_tolerance() -> f32 {
    DEFAULT_TOLERANCE_CENTS
}

fn default_mode() -> String {
    "concert".to_string()
}

impl Default for Config {
    fn default() -> Self {
        Self {
            a4: default_a4(),
            tolerance: default_tolerance(),
            beep: false,
            default_mode: default_mode(),
            stretch: StretchMode::default(),
        }
    }
}

impl Config {
    /// Get the config file path.
    pub fn config_path() -> Option<PathBuf> {
        ProjectDirs::from("", "", "pianito").map(|dirs| dirs.config_dir().join("config.toml"))
    }

    /// Load configuration from `config.toml` in the platform config dir (see
    /// [`Self::config_path`] — XDG on Linux, `Application Support` on macOS,
    /// `%APPDATA%` on Windows).
    pub fn load() -> Self {
        match Self::config_path() {
            Some(path) => Self::load_from(&path),
            None => Self::default(),
        }
    }

    /// Load configuration from a specific path, falling back to defaults on a
    /// missing file, read error, or parse error.
    ///
    /// NOTE: split out from `load()` so tests can exercise the load logic
    /// against a `TempDir` path instead of the real user config dir.
    pub fn load_from(path: &Path) -> Self {
        if !path.exists() {
            return Self::default();
        }

        match fs::read_to_string(path) {
            Ok(content) => toml::from_str(&content).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }

    /// Save configuration to file.
    pub fn save(&self) -> anyhow::Result<()> {
        let path = Self::config_path()
            .ok_or_else(|| anyhow::anyhow!("Could not determine config directory"))?;

        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }

        let content = toml::to_string_pretty(self)?;
        fs::write(&path, content)?;

        Ok(())
    }

    /// The settings a new tuning file starts from: this config (and the
    /// built-in defaults), before any command-line option.
    pub fn base_settings(&self) -> crate::tuning::tuning_file::TuningSettings {
        crate::tuning::tuning_file::TuningSettings {
            a4: self.a4,
            tolerance: self.tolerance,
            max_deviation: DEFAULT_MAX_DEVIATION_CENTS,
            raise_cap: crate::tuning::tuning_file::DEFAULT_RAISE_CAP_CENTS,
            raise_wait_days: crate::tuning::tuning_file::DEFAULT_RAISE_WAIT_DAYS,
            touch_up: crate::tuning::tuning_file::DEFAULT_TOUCH_UP_CENTS,
            stringing: Default::default(),
            unison: Default::default(),
            stretch: self.stretch,
            beep: self.beep,
            verify: false,
            keep_recordings: false,
            quick_mode: self.default_mode == "quick",
            target_curve: None,
            profile: None,
        }
    }

    /// Merge CLI args with config, returning effective settings.
    pub fn merge_with_args(&self, args: &Args) -> EffectiveConfig {
        EffectiveConfig {
            a4: args.a4.unwrap_or(self.a4),
            tolerance: args.tolerance.unwrap_or(self.tolerance),
            beep: (args.beep || self.beep) && !args.no_beep,
            verify: args.verify,
            keep_recordings: args.keep_recordings,
            quick_mode: (args.quick || self.default_mode == "quick") && !args.no_quick,
            resume: args.resume,
            stretch: args.stretch.unwrap_or(self.stretch),
            max_deviation: args.max_deviation.unwrap_or(DEFAULT_MAX_DEVIATION_CENTS),
            raise_cap: args
                .raise_cap
                .unwrap_or(crate::tuning::tuning_file::DEFAULT_RAISE_CAP_CENTS),
            raise_wait_days: args
                .raise_wait_days
                .unwrap_or(crate::tuning::tuning_file::DEFAULT_RAISE_WAIT_DAYS),
            touch_up: args
                .touch_up
                .unwrap_or(crate::tuning::tuning_file::DEFAULT_TOUCH_UP_CENTS),
            stringing: args.stringing.unwrap_or_default(),
            unison: args.unison.unwrap_or_default(),
            target_curve_path: args.target_curve.clone(),
            target_curve: None,
            profile_path: args.profile.clone(),
            profile: None,
        }
    }
}

/// Effective configuration after merging config file and CLI args.
#[derive(Debug, Clone)]
pub struct EffectiveConfig {
    /// A4 reference frequency.
    pub a4: f32,
    /// Tolerance in cents.
    pub tolerance: f32,
    /// Enable beep on lock.
    pub beep: bool,
    /// Verify each note after tuning it.
    pub verify: bool,
    /// Keep the verification takes as WAV files.
    pub keep_recordings: bool,
    /// Use quick tune mode.
    pub quick_mode: bool,
    /// Resume previous session.
    pub resume: bool,
    /// How stretch is applied to tuning targets.
    pub stretch: StretchMode,
    /// Readings further than this from the target, in cents, are ignored
    /// (CLI only: `--max-deviation`).
    pub max_deviation: f32,
    /// Pitch raise: the most a note goes up in one session, in cents.
    pub raise_cap: f32,
    /// Pitch raise: days suggested between two sessions.
    pub raise_wait_days: u32,
    /// Worst Notes First skips the notes within this many cents of their
    /// target (0: every note).
    pub touch_up: f32,
    /// How many strings each note has.
    pub stringing: crate::tuning::Stringing,
    /// How the other strings of a unison are tuned.
    pub unison: crate::tuning::tuning_file::UnisonMethod,
    /// `--target-curve` file, if given (CLI only). `main` loads it into
    /// [`Self::target_curve`] before the TUI starts, so a bad file is
    /// reported on the terminal instead of inside the interface.
    pub target_curve_path: Option<PathBuf>,
    /// The loaded `--target-curve`. When set, it replaces the curve the
    /// stretch mode would give.
    pub target_curve: Option<StretchCurve>,
    /// `--profile` file, if given (CLI only). `main` loads it into
    /// [`Self::profile`] before the TUI starts.
    pub profile_path: Option<PathBuf>,
    /// The loaded `--profile`: what `--stretch profile` / `register` / `wide` fit
    /// their curve from until a new profiling run replaces it.
    pub profile: Option<PianoProfile>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn test_default_config_values() {
        let config = Config::default();
        assert_eq!(config.a4, 440.0);
        assert_eq!(config.tolerance, DEFAULT_TOLERANCE_CENTS);
        assert!(!config.beep);
        assert_eq!(config.default_mode, "concert");
        assert_eq!(config.stretch, StretchMode::Railsback);
    }

    #[test]
    fn test_default_functions() {
        assert_eq!(default_a4(), 440.0);
        assert_eq!(default_tolerance(), 2.0);
        assert_eq!(default_mode(), "concert");
    }

    #[test]
    fn test_merge_with_args_defaults() {
        let config = Config::default();
        let args = Args {
            command: None,
            resume: false,
            quick: false,
            a4: None,
            beep: false,
            stretch: None,
            max_deviation: None,
            tolerance: None,
            raise_cap: None,
            raise_wait_days: None,
            touch_up: None,
            stringing: Default::default(),
            unison: Default::default(),
            no_beep: false,
            verify: false,
            no_verify: false,
            keep_recordings: false,
            no_keep_recordings: false,
            tuning_file: None,
            no_quick: false,
            no_target_curve: false,
            no_profile: false,
            target_curve: None,
            profile: None,
        };
        let effective = config.merge_with_args(&args);

        assert_eq!(effective.a4, 440.0);
        assert_eq!(effective.tolerance, DEFAULT_TOLERANCE_CENTS);
        assert!(!effective.beep);
        assert!(!effective.quick_mode);
        assert!(!effective.resume);
    }

    #[test]
    fn test_merge_with_args_overrides_a4() {
        let config = Config::default();
        let args = Args {
            command: None,
            resume: false,
            quick: false,
            a4: Some(442.0),
            beep: false,
            stretch: None,
            max_deviation: None,
            tolerance: None,
            raise_cap: None,
            raise_wait_days: None,
            touch_up: None,
            stringing: Default::default(),
            unison: Default::default(),
            no_beep: false,
            verify: false,
            no_verify: false,
            keep_recordings: false,
            no_keep_recordings: false,
            tuning_file: None,
            no_quick: false,
            no_target_curve: false,
            no_profile: false,
            target_curve: None,
            profile: None,
        };
        let effective = config.merge_with_args(&args);
        assert_eq!(effective.a4, 442.0);
    }

    #[test]
    fn test_merge_with_args_enables_beep() {
        let config = Config::default();
        let args = Args {
            command: None,
            resume: false,
            quick: false,
            a4: None,
            beep: true,
            stretch: None,
            max_deviation: None,
            tolerance: None,
            raise_cap: None,
            raise_wait_days: None,
            touch_up: None,
            stringing: Default::default(),
            unison: Default::default(),
            no_beep: false,
            verify: false,
            no_verify: false,
            keep_recordings: false,
            no_keep_recordings: false,
            tuning_file: None,
            no_quick: false,
            no_target_curve: false,
            no_profile: false,
            target_curve: None,
            profile: None,
        };
        let effective = config.merge_with_args(&args);
        assert!(effective.beep);
    }

    #[test]
    fn test_merge_with_args_quick_mode_from_arg() {
        let config = Config::default();
        let args = Args {
            command: None,
            resume: false,
            quick: true,
            a4: None,
            beep: false,
            stretch: None,
            max_deviation: None,
            tolerance: None,
            raise_cap: None,
            raise_wait_days: None,
            touch_up: None,
            stringing: Default::default(),
            unison: Default::default(),
            no_beep: false,
            verify: false,
            no_verify: false,
            keep_recordings: false,
            no_keep_recordings: false,
            tuning_file: None,
            no_quick: false,
            no_target_curve: false,
            no_profile: false,
            target_curve: None,
            profile: None,
        };
        let effective = config.merge_with_args(&args);
        assert!(effective.quick_mode);
    }

    #[test]
    fn test_merge_with_args_quick_mode_from_config() {
        let config = Config {
            default_mode: "quick".to_string(),
            ..Config::default()
        };
        let args = Args {
            command: None,
            resume: false,
            quick: false,
            a4: None,
            beep: false,
            stretch: None,
            max_deviation: None,
            tolerance: None,
            raise_cap: None,
            raise_wait_days: None,
            touch_up: None,
            stringing: Default::default(),
            unison: Default::default(),
            no_beep: false,
            verify: false,
            no_verify: false,
            keep_recordings: false,
            no_keep_recordings: false,
            tuning_file: None,
            no_quick: false,
            no_target_curve: false,
            no_profile: false,
            target_curve: None,
            profile: None,
        };
        let effective = config.merge_with_args(&args);
        assert!(effective.quick_mode);
    }

    #[test]
    fn test_merge_with_args_resume_flag() {
        let config = Config::default();
        let args = Args {
            command: None,
            resume: true,
            quick: false,
            a4: None,
            beep: false,
            stretch: None,
            max_deviation: None,
            tolerance: None,
            raise_cap: None,
            raise_wait_days: None,
            touch_up: None,
            stringing: Default::default(),
            unison: Default::default(),
            no_beep: false,
            verify: false,
            no_verify: false,
            keep_recordings: false,
            no_keep_recordings: false,
            tuning_file: None,
            no_quick: false,
            no_target_curve: false,
            no_profile: false,
            target_curve: None,
            profile: None,
        };
        let effective = config.merge_with_args(&args);
        assert!(effective.resume);
    }

    #[test]
    fn test_merge_beep_from_config() {
        let config = Config {
            beep: true,
            ..Config::default()
        };
        let args = Args {
            command: None,
            resume: false,
            quick: false,
            a4: None,
            beep: false,
            stretch: None,
            max_deviation: None,
            tolerance: None,
            raise_cap: None,
            raise_wait_days: None,
            touch_up: None,
            stringing: Default::default(),
            unison: Default::default(),
            no_beep: false,
            verify: false,
            no_verify: false,
            keep_recordings: false,
            no_keep_recordings: false,
            tuning_file: None,
            no_quick: false,
            no_target_curve: false,
            no_profile: false,
            target_curve: None,
            profile: None,
        };
        let effective = config.merge_with_args(&args);
        assert!(effective.beep); // Config beep is true
    }

    #[test]
    fn test_config_serialization() {
        let config = Config {
            a4: 442.0,
            tolerance: 10.0,
            beep: true,
            default_mode: "quick".to_string(),
            stretch: StretchMode::Off,
        };

        let toml = toml::to_string(&config).expect("Should serialize");
        assert!(toml.contains("a4 = 442"));
        assert!(toml.contains("tolerance = 10"));
        assert!(toml.contains("beep = true"));
        assert!(toml.contains("default_mode = \"quick\""));
        assert!(toml.contains("stretch = \"off\""));
    }

    #[test]
    fn test_config_deserialization() {
        let toml = r#"
            a4 = 442.0
            tolerance = 10.0
            beep = true
            default_mode = "quick"
        "#;

        let config: Config = toml::from_str(toml).expect("Should deserialize");
        assert_eq!(config.a4, 442.0);
        assert_eq!(config.tolerance, 10.0);
        assert!(config.beep);
        assert_eq!(config.default_mode, "quick");
    }

    #[test]
    fn test_config_partial_deserialization_uses_defaults() {
        let toml = r#"
            a4 = 442.0
        "#;

        let config: Config = toml::from_str(toml).expect("Should deserialize");
        assert_eq!(config.a4, 442.0);
        assert_eq!(config.tolerance, DEFAULT_TOLERANCE_CENTS); // default
        assert!(!config.beep); // default
        assert_eq!(config.default_mode, "concert"); // default
    }

    #[test]
    fn test_config_load_missing_file_returns_default() {
        // Hermetic: point at a path inside a fresh TempDir that does not
        // exist, so the result never depends on the developer's real
        // ~/.config/pianito (a dogfooded a4=442 must not break this test).
        let temp_dir = TempDir::new().expect("Should create temp dir");
        let missing = temp_dir.path().join("config.toml");
        assert!(!missing.exists());

        let config = Config::load_from(&missing);
        assert_eq!(config.a4, 440.0);
        assert_eq!(config.tolerance, DEFAULT_TOLERANCE_CENTS);
    }

    #[test]
    fn test_config_save_and_load_roundtrip() {
        let temp_dir = TempDir::new().expect("Should create temp dir");
        let config_path = temp_dir.path().join("config.toml");

        let original = Config {
            a4: 442.0,
            tolerance: 10.0,
            beep: true,
            default_mode: "quick".to_string(),
            stretch: StretchMode::Profile,
        };

        // Save to temp file
        let content = toml::to_string_pretty(&original).expect("Should serialize");
        fs::write(&config_path, content).expect("Should write");

        // Load from temp file
        let content = fs::read_to_string(&config_path).expect("Should read");
        let loaded: Config = toml::from_str(&content).expect("Should deserialize");

        assert_eq!(loaded.a4, 442.0);
        assert_eq!(loaded.tolerance, 10.0);
        assert!(loaded.beep);
        assert_eq!(loaded.default_mode, "quick");
        assert_eq!(loaded.stretch, StretchMode::Profile);
    }

    #[test]
    fn test_invalid_toml_falls_back_to_default() {
        let invalid_toml = "this is not valid toml {{{}";
        let config: Config = toml::from_str(invalid_toml).unwrap_or_default();
        assert_eq!(config.a4, 440.0); // Should fall back to default
    }

    fn args(a4: Option<f32>, quick: bool, beep: bool) -> Args {
        Args {
            command: None,
            resume: false,
            quick,
            a4,
            beep,
            stretch: None,
            max_deviation: None,
            tolerance: None,
            raise_cap: None,
            raise_wait_days: None,
            touch_up: None,
            stringing: Default::default(),
            unison: Default::default(),
            no_beep: false,
            verify: false,
            no_verify: false,
            keep_recordings: false,
            no_keep_recordings: false,
            tuning_file: None,
            no_quick: false,
            no_target_curve: false,
            no_profile: false,
            target_curve: None,
            profile: None,
        }
    }

    #[test]
    fn empty_toml_is_all_defaults() {
        let config: Config = toml::from_str("").unwrap();
        assert_eq!(config.a4, 440.0);
        assert_eq!(config.tolerance, DEFAULT_TOLERANCE_CENTS);
        assert!(!config.beep);
        assert_eq!(config.default_mode, "concert");
    }

    #[test]
    fn malformed_field_fails_the_whole_parse() {
        // WARNING: pins the behavior behind load()'s unwrap_or_default():
        // one bad field (e.g. a quoted number) discards the ENTIRE config,
        // silently reverting a4 to 440.
        assert!(toml::from_str::<Config>("a4 = \"442\"").is_err());
        assert!(toml::from_str::<Config>("a4 = 442.0\ntolerance = true").is_err());
    }

    #[test]
    fn cli_a4_overrides_config_a4() {
        let config = Config {
            a4: 442.0,
            ..Config::default()
        };
        let effective = config.merge_with_args(&args(Some(443.0), false, false));
        assert_eq!(effective.a4, 443.0);
    }

    #[test]
    fn config_a4_used_without_cli_override() {
        let config = Config {
            a4: 442.0,
            ..Config::default()
        };
        let effective = config.merge_with_args(&args(None, false, false));
        assert_eq!(effective.a4, 442.0);
    }

    #[test]
    fn duration_accepts_valid_values() {
        assert_eq!(parse_duration("2.0").unwrap(), 2.0);
        assert_eq!(parse_duration("60").unwrap(), 60.0);
        assert_eq!(parse_duration("0").unwrap(), 0.0);
    }

    #[test]
    fn duration_rejects_out_of_range_and_non_finite() {
        assert!(parse_duration("-1").is_err());
        assert!(parse_duration("60.1").is_err());
        assert!(parse_duration("1e30").is_err());
        assert!(parse_duration("NaN").is_err());
        assert!(parse_duration("inf").is_err());
        assert!(parse_duration("abc").is_err());
    }

    #[test]
    fn cli_parses_each_stretch_mode() {
        let off = Args::try_parse_from(["pianito", "--stretch", "off"]).expect("valid");
        assert_eq!(off.stretch, Some(StretchMode::Off));

        let railsback = Args::try_parse_from(["pianito", "--stretch", "railsback"]).expect("valid");
        assert_eq!(railsback.stretch, Some(StretchMode::Railsback));

        let profile = Args::try_parse_from(["pianito", "--stretch", "profile"]).expect("valid");
        assert_eq!(profile.stretch, Some(StretchMode::Profile));
    }

    #[test]
    fn cli_rejects_unknown_stretch_mode() {
        assert!(Args::try_parse_from(["pianito", "--stretch", "bogus"]).is_err());
    }

    #[test]
    fn cli_omitted_stretch_flag_is_none() {
        let args = Args::try_parse_from(["pianito"]).expect("valid");
        assert!(args.stretch.is_none());
    }

    #[test]
    fn toml_parses_each_stretch_mode() {
        for (text, expected) in [
            ("stretch = \"off\"", StretchMode::Off),
            ("stretch = \"railsback\"", StretchMode::Railsback),
            ("stretch = \"profile\"", StretchMode::Profile),
        ] {
            let config: Config = toml::from_str(text).expect("valid stretch key");
            assert_eq!(config.stretch, expected);
        }
    }

    #[test]
    fn missing_stretch_key_defaults_to_railsback() {
        let config: Config = toml::from_str("").unwrap();
        assert_eq!(config.stretch, StretchMode::Railsback);
    }

    #[test]
    fn cli_stretch_flag_overrides_config_stretch() {
        let config = Config {
            stretch: StretchMode::Railsback,
            ..Config::default()
        };
        let args = Args {
            stretch: Some(StretchMode::Off),
            ..args(None, false, false)
        };
        let effective = config.merge_with_args(&args);
        assert_eq!(effective.stretch, StretchMode::Off);
    }

    #[test]
    fn config_stretch_used_without_cli_override() {
        let config = Config {
            stretch: StretchMode::Profile,
            ..Config::default()
        };
        let effective = config.merge_with_args(&args(None, false, false));
        assert_eq!(effective.stretch, StretchMode::Profile);
    }
}

#[cfg(test)]
mod raise_tests {
    use super::*;

    #[test]
    fn defaults_to_five_cents_and_three_weeks() {
        let args = Args::try_parse_from(["pianito"]).unwrap();
        let effective = Config::default().merge_with_args(&args);
        assert_eq!(effective.raise_cap, 5.0);
        assert_eq!(effective.raise_wait_days, 21);
    }

    #[test]
    fn strings_option_is_parsed_and_checked() {
        let args = Args::try_parse_from(["pianito", "--strings", "C2,G3"]).unwrap();
        assert_eq!(
            args.stringing,
            Some(crate::tuning::Stringing::parse("C2,G3").unwrap())
        );
        assert_eq!(args.setting_overrides().names(), vec!["--strings"]);
        for bad in ["C2", "G3,C2", "X1,G3"] {
            assert!(
                Args::try_parse_from(["pianito", "--strings", bad]).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn unison_defaults_to_ear_and_takes_needle() {
        use crate::tuning::tuning_file::UnisonMethod;
        let args = Args::try_parse_from(["pianito"]).unwrap();
        assert_eq!(
            Config::default().merge_with_args(&args).unison,
            UnisonMethod::Ear
        );
        let args = Args::try_parse_from(["pianito", "--unison", "needle"]).unwrap();
        assert_eq!(args.unison, Some(UnisonMethod::Needle));
        assert_eq!(
            Config::default().merge_with_args(&args).unison,
            UnisonMethod::Needle
        );
        assert_eq!(args.setting_overrides().names(), vec!["--unison"]);
        let mut settings = Config::default().base_settings();
        assert_eq!(
            args.setting_overrides().apply(&mut settings),
            vec!["--unison"]
        );
        assert_eq!(settings.unison, UnisonMethod::Needle);
        assert!(Args::try_parse_from(["pianito", "--unison", "eye"]).is_err());
    }

    #[test]
    fn touch_up_defaults_to_three_cents_and_is_checked() {
        let args = Args::try_parse_from(["pianito"]).unwrap();
        assert_eq!(Config::default().merge_with_args(&args).touch_up, 3.0);
        let args = Args::try_parse_from(["pianito", "--touch-up", "0"]).unwrap();
        assert_eq!(args.touch_up, Some(0.0));
        assert_eq!(args.setting_overrides().names(), vec!["--touch-up"]);
        for bad in ["-1", "60", "abc"] {
            assert!(
                Args::try_parse_from(["pianito", "--touch-up", bad]).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn parses_and_checks_the_flags() {
        let args =
            Args::try_parse_from(["pianito", "--raise-cap", "10", "--raise-wait", "28"]).unwrap();
        assert_eq!(args.raise_cap, Some(10.0));
        assert_eq!(args.raise_wait_days, Some(28));
        let overrides = args.setting_overrides();
        assert_eq!(overrides.names(), vec!["--raise-cap", "--raise-wait"]);
        for bad in ["0", "60", "abc"] {
            assert!(
                Args::try_parse_from(["pianito", "--raise-cap", bad]).is_err(),
                "{bad}"
            );
        }
        for bad in ["0", "400", "2.5"] {
            assert!(
                Args::try_parse_from(["pianito", "--raise-wait", bad]).is_err(),
                "{bad}"
            );
        }
    }
}

#[cfg(test)]
mod max_deviation_tests {
    use super::*;

    #[test]
    fn defaults_to_the_guided_search_reach() {
        let args = Args::try_parse_from(["pianito"]).unwrap();
        assert_eq!(args.max_deviation, None);
        let effective = Config::default().merge_with_args(&args);
        assert_eq!(effective.max_deviation, 200.0);
    }

    #[test]
    fn accepts_a_wider_window_for_an_out_of_tune_piano() {
        let args = Args::try_parse_from(["pianito", "--max-deviation", "400"]).unwrap();
        assert_eq!(args.max_deviation, Some(400.0));
        let args = Args::try_parse_from(["pianito", "--max-deviation", "80"]).unwrap();
        assert_eq!(args.max_deviation, Some(80.0));
    }

    #[test]
    fn rejects_values_outside_ten_to_four_hundred() {
        for bad in ["5", "450", "-60", "abc", "NaN"] {
            assert!(
                Args::try_parse_from(["pianito", "--max-deviation", bad]).is_err(),
                "{bad} should be rejected"
            );
        }
    }

    #[test]
    fn profile_flag_is_parsed_and_carried_into_the_config() {
        let args = Args::try_parse_from([
            "pianito",
            "--stretch",
            "register",
            "--profile",
            "saved.json",
        ])
        .unwrap();
        assert_eq!(args.stretch, Some(StretchMode::Register));
        let effective = Config::default().merge_with_args(&args);
        assert_eq!(effective.profile_path, Some(PathBuf::from("saved.json")));
        assert!(effective.profile.is_none(), "main loads the file");
    }
}

#[cfg(test)]
mod tolerance_tests {
    use super::*;

    #[test]
    fn test_default_tolerance_is_two_cents() {
        let args = Args::try_parse_from(["pianito"]).unwrap();
        assert_eq!(args.tolerance, None);
        let effective = Config::default().merge_with_args(&args);
        assert_eq!(effective.tolerance, 2.0);
    }

    #[test]
    fn test_cli_tolerance_overrides_config() {
        let args = Args::try_parse_from(["pianito", "--tolerance", "1.5"]).unwrap();
        let config = Config {
            tolerance: 5.0,
            ..Config::default()
        };
        assert_eq!(config.merge_with_args(&args).tolerance, 1.5);
    }

    #[test]
    fn test_config_tolerance_used_without_flag() {
        let args = Args::try_parse_from(["pianito"]).unwrap();
        let config = Config {
            tolerance: 4.0,
            ..Config::default()
        };
        assert_eq!(config.merge_with_args(&args).tolerance, 4.0);
    }

    #[test]
    fn test_tolerance_out_of_range_is_rejected() {
        for bad in ["0", "0.4", "51", "abc", "-2"] {
            assert!(
                Args::try_parse_from(["pianito", "--tolerance", bad]).is_err(),
                "{} must be rejected",
                bad
            );
        }
    }
}

#[cfg(test)]
mod override_tests {
    use super::*;

    #[test]
    fn test_only_given_options_become_overrides() {
        let args = Args::try_parse_from(["pianito"]).unwrap();
        assert!(args.setting_overrides().is_empty());
        let args = Args::try_parse_from([
            "pianito",
            "--tolerance",
            "3",
            "--max-deviation",
            "80",
            "--stretch",
            "register",
            "--no-beep",
            "--quick",
            "--no-target-curve",
        ])
        .unwrap();
        let o = args.setting_overrides();
        assert_eq!(o.tolerance, Some(3.0));
        assert_eq!(o.max_deviation, Some(80.0));
        assert_eq!(o.stretch, Some(StretchMode::Register));
        assert_eq!(o.beep, Some(false));
        assert_eq!(o.quick_mode, Some(true));
        assert!(o.clear_target_curve && !o.clear_profile);
        assert_eq!(o.a4, None);
    }

    #[test]
    fn test_on_and_off_flags_conflict() {
        assert!(Args::try_parse_from(["pianito", "--beep", "--no-beep"]).is_err());
        assert!(
            Args::try_parse_from(["pianito", "--target-curve", "a.csv", "--no-target-curve"])
                .is_err()
        );
        assert!(Args::try_parse_from(["pianito", "--profile", "p.json", "--no-profile"]).is_err());
    }

    #[test]
    fn test_base_settings_come_from_the_config() {
        let config = Config {
            a4: 442.0,
            tolerance: 4.0,
            beep: true,
            default_mode: "quick".into(),
            stretch: StretchMode::Off,
        };
        let s = config.base_settings();
        assert_eq!(
            (s.a4, s.tolerance, s.beep, s.quick_mode),
            (442.0, 4.0, true, true)
        );
        assert_eq!(s.stretch, StretchMode::Off);
        assert_eq!(s.max_deviation, DEFAULT_MAX_DEVIATION_CENTS);
    }
}
