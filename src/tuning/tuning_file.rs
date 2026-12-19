//! Tuning files: one per piano (or per job), chosen on the start screen.
//!
//! A tuning file names the piano, describes it in free text (make, model,
//! serial number, owner...), and keeps every setting the last session used:
//! A4, tolerance, max deviation, pitch-raise cap and wait, stretch mode, beep, default mode, a copy of
//! the `--target-curve` file and a link to the piano's profile. Opening it
//! restores them; a setting given on the command line replaces the saved one
//! and is saved in its place. Tuning sessions are linked to their file
//! (`Session::tuning_file_id`) so an unfinished one can be resumed from it.
//!
//! Stored as JSON, one file each, in `<data dir>/tuning-files/`. Deleting a
//! tuning file leaves its profiles and sessions on disk.

use std::fs;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};

use crate::tuning::notes::Stringing;
use crate::tuning::profile::PianoProfile;
use crate::tuning::stretch::{StretchCurve, StretchMode};

/// Current schema version.
pub const SCHEMA_VERSION: u32 = 1;

fn default_schema_version() -> u32 {
    SCHEMA_VERSION
}

/// Default pitch-raise cap: the most a note goes up in one pitch-raise
/// session, in cents. Low on purpose: old strings break at their friction
/// points (pin, agraffe, bridge), not from the tension itself.
pub const DEFAULT_RAISE_CAP_CENTS: f32 = 5.0;
/// Pitch-raise cap range (cents), as `--raise-cap`.
pub const RAISE_CAP_RANGE: std::ops::RangeInclusive<f32> = 1.0..=50.0;
/// Default wait suggested between two pitch-raise sessions, in days.
pub const DEFAULT_RAISE_WAIT_DAYS: u32 = 21;
/// Pitch-raise wait range (days), as `--raise-wait`.
pub const RAISE_WAIT_RANGE: std::ops::RangeInclusive<u32> = 1..=365;

fn default_raise_cap() -> f32 {
    DEFAULT_RAISE_CAP_CENTS
}

/// Worst Notes First skips the notes within this many cents of their
/// target (0: every note).
pub const DEFAULT_TOUCH_UP_CENTS: f32 = 3.0;
/// Accepted touch-up thresholds (cents).
pub const TOUCH_UP_RANGE: std::ops::RangeInclusive<f32> = 0.0..=50.0;

fn default_touch_up() -> f32 {
    DEFAULT_TOUCH_UP_CENTS
}

fn default_raise_wait_days() -> u32 {
    DEFAULT_RAISE_WAIT_DAYS
}

/// How the other strings of a 2- or 3-string note are tuned once the first
/// one is on target (`--unison`). Doc comments double as `--help` text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum UnisonMethod {
    /// By ear: each string, sounding with the first, until the beats stop
    #[default]
    Ear,
    /// By needle: each string alone, to the first string's reading
    Needle,
}

impl UnisonMethod {
    /// Short label for the Options screens.
    pub fn label(self) -> &'static str {
        match self {
            Self::Ear => "by ear",
            Self::Needle => "by needle",
        }
    }
}

/// A copy of a `--target-curve` file, so the tuning file keeps working when
/// the original is moved, edited or deleted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredCurve {
    /// Where the copy was taken from (for display only).
    pub source: String,
    /// The file's text, parsed again with [`StretchCurve::from_table`].
    pub content: String,
    /// Whether the curve gives the targets. Off: kept in the file, but the
    /// stretch mode decides (turned back on from Review profile or the
    /// settings).
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

impl StoredCurve {
    /// Read `path` and check that it parses.
    pub fn from_file(path: &Path) -> anyhow::Result<Self> {
        let content = fs::read_to_string(path)
            .map_err(|e| anyhow::anyhow!("cannot read {}: {}", path.display(), e))?;
        StretchCurve::from_table(&content)
            .map_err(|e| anyhow::anyhow!("{}: {}", path.display(), e))?;
        Ok(Self {
            source: path.display().to_string(),
            content,
            enabled: true,
        })
    }

    /// The curve.
    pub fn curve(&self) -> anyhow::Result<StretchCurve> {
        StretchCurve::from_table(&self.content)
            .map_err(|e| anyhow::anyhow!("target curve copied from {}: {}", self.source, e))
    }

    /// File name of the source, for short displays.
    pub fn source_name(&self) -> String {
        Path::new(&self.source)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.source.clone())
    }
}

/// Link to the piano's profile: its path, with its ID as a fallback when the
/// file has moved (it is then looked up among the saved profiles).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProfileRef {
    /// Path the profile was loaded from or saved to.
    pub path: String,
    /// The profile's ID.
    pub id: String,
}

impl ProfileRef {
    /// Load the profile: from `path`, else the saved profile with `id`.
    pub fn load(&self) -> anyhow::Result<PianoProfile> {
        if let Ok(profile) = PianoProfile::load(&self.path) {
            return Ok(profile);
        }
        PianoProfile::list_all()
            .ok()
            .and_then(|all| all.into_iter().find(|p| p.id == self.id))
            .ok_or_else(|| anyhow::anyhow!("profile not found: {}", self.path))
    }
}

/// Every setting a tuning file restores.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TuningSettings {
    /// A4 reference (Hz).
    pub a4: f32,
    /// In-tune zone (cents).
    pub tolerance: f32,
    /// Readings further than this from the target are ignored (cents).
    pub max_deviation: f32,
    /// Pitch raise: the most a note goes up in one session (cents).
    #[serde(default = "default_raise_cap")]
    pub raise_cap: f32,
    /// Pitch raise: days suggested between two sessions.
    #[serde(default = "default_raise_wait_days")]
    pub raise_wait_days: u32,
    /// Worst Notes First skips the notes within this many cents of their
    /// target (0: every note).
    #[serde(default = "default_touch_up")]
    pub touch_up: f32,
    /// How many strings each note has (where 2 and 3 strings start).
    #[serde(default)]
    pub stringing: Stringing,
    /// How the other strings of a unison are tuned.
    #[serde(default)]
    pub unison: UnisonMethod,
    /// Stretch mode.
    pub stretch: StretchMode,
    /// Lock beep.
    pub beep: bool,
    /// After each note, record every string and the unison and check them
    /// with the offline analysis ("Verify note").
    #[serde(default)]
    pub verify: bool,
    /// Keep the takes of "Verify note" as WAV files, one folder per note.
    #[serde(default)]
    pub keep_recordings: bool,
    /// Quick Tune preselected in the menu.
    pub quick_mode: bool,
    /// Copy of the target curve, if any.
    #[serde(default)]
    pub target_curve: Option<StoredCurve>,
    /// The piano's profile, if any.
    #[serde(default)]
    pub profile: Option<ProfileRef>,
}

/// A tuning file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TuningFile {
    /// Schema version.
    #[serde(default = "default_schema_version")]
    pub version: u32,
    /// Unique ID (creation timestamp).
    pub id: String,
    /// Short name, shown in the list.
    pub name: String,
    /// Free text: make, model, serial number, owner, anything.
    #[serde(default)]
    pub description: String,
    /// Creation time.
    pub created_at: DateTime<Utc>,
    /// Last time the file was opened or changed; the list is sorted on it.
    pub modified_at: DateTime<Utc>,
    /// Settings restored on opening.
    pub settings: TuningSettings,
}

impl TuningFile {
    /// Each key's target (A0 first) in cents from equal temperament at the
    /// file's A4, as the needle aims: the stored target curve when enabled,
    /// else the stretch curve (from the profile when the mode needs one).
    /// Also a short description of where the targets come from.
    pub fn target_cents(&self) -> anyhow::Result<(Vec<f64>, String)> {
        let s = &self.settings;
        if let Some(c) = s.target_curve.as_ref().filter(|c| c.enabled) {
            let curve = StretchCurve::from_table(&c.content)?;
            return Ok((
                (21..=108).map(|m| curve.offset_cents(m) as f64).collect(),
                format!("curve \"{}\"", c.source),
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
            format!("stretch {:?}", s.stretch).to_lowercase(),
        ))
    }

    /// A new tuning file with `settings`.
    pub fn new(
        name: impl Into<String>,
        description: impl Into<String>,
        settings: TuningSettings,
    ) -> Self {
        let now = Utc::now();
        Self {
            version: SCHEMA_VERSION,
            id: now.to_rfc3339(),
            name: name.into(),
            description: description.into(),
            created_at: now,
            modified_at: now,
            settings,
        }
    }

    /// File name for this tuning file (`:` is not allowed everywhere).
    pub fn file_name(&self) -> String {
        format!("{}.json", self.id.replace(':', "-"))
    }
}

/// Command-line settings that replace a tuning file's own (and are saved
/// into it). `None` / `false`: not given.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct SettingOverrides {
    /// `--a4`.
    pub a4: Option<f32>,
    /// `--tolerance`.
    pub tolerance: Option<f32>,
    /// `--max-deviation`.
    pub max_deviation: Option<f32>,
    /// `--raise-cap`.
    pub raise_cap: Option<f32>,
    /// `--raise-wait`.
    pub raise_wait_days: Option<u32>,
    /// `--touch-up`.
    pub touch_up: Option<f32>,
    /// `--strings`.
    pub stringing: Option<Stringing>,
    /// `--unison`.
    pub unison: Option<UnisonMethod>,
    /// `--stretch`.
    pub stretch: Option<StretchMode>,
    /// `--beep` (`Some(true)`) / `--no-beep` (`Some(false)`).
    pub beep: Option<bool>,
    /// `--verify` / `--no-verify`.
    pub verify: Option<bool>,
    /// `--keep-recordings` / `--no-keep-recordings`.
    pub keep_recordings: Option<bool>,
    /// `--quick` (`Some(true)`) / `--no-quick` (`Some(false)`).
    pub quick_mode: Option<bool>,
    /// `--target-curve`, already read.
    pub target_curve: Option<StoredCurve>,
    /// `--no-target-curve`.
    pub clear_target_curve: bool,
    /// `--profile`, already loaded.
    pub profile: Option<ProfileRef>,
    /// `--no-profile`.
    pub clear_profile: bool,
}

impl SettingOverrides {
    /// Whether nothing was given.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The options given, as typed (`--tolerance`, `--no-beep`...).
    pub fn names(&self) -> Vec<&'static str> {
        let mut names = Vec::new();
        if self.a4.is_some() {
            names.push("--a4");
        }
        if self.tolerance.is_some() {
            names.push("--tolerance");
        }
        if self.max_deviation.is_some() {
            names.push("--max-deviation");
        }
        if self.raise_cap.is_some() {
            names.push("--raise-cap");
        }
        if self.raise_wait_days.is_some() {
            names.push("--raise-wait");
        }
        if self.touch_up.is_some() {
            names.push("--touch-up");
        }
        if self.stringing.is_some() {
            names.push("--strings");
        }
        if self.unison.is_some() {
            names.push("--unison");
        }
        if self.stretch.is_some() {
            names.push("--stretch");
        }
        match self.beep {
            Some(true) => names.push("--beep"),
            Some(false) => names.push("--no-beep"),
            None => {}
        }
        match self.verify {
            Some(true) => names.push("--verify"),
            Some(false) => names.push("--no-verify"),
            None => {}
        }
        match self.keep_recordings {
            Some(true) => names.push("--keep-recordings"),
            Some(false) => names.push("--no-keep-recordings"),
            None => {}
        }
        match self.quick_mode {
            Some(true) => names.push("--quick"),
            Some(false) => names.push("--no-quick"),
            None => {}
        }
        if self.target_curve.is_some() {
            names.push("--target-curve");
        }
        if self.clear_target_curve {
            names.push("--no-target-curve");
        }
        if self.profile.is_some() {
            names.push("--profile");
        }
        if self.clear_profile {
            names.push("--no-profile");
        }
        names
    }

    /// Apply to `settings`. Returns the names of the settings changed (for
    /// the status line).
    pub fn apply(&self, settings: &mut TuningSettings) -> Vec<&'static str> {
        let mut changed = Vec::new();
        macro_rules! set {
            ($field:ident, $name:literal) => {
                if let Some(value) = &self.$field {
                    if settings.$field != *value {
                        settings.$field = value.clone();
                        changed.push($name);
                    }
                }
            };
        }
        set!(a4, "--a4");
        set!(tolerance, "--tolerance");
        set!(max_deviation, "--max-deviation");
        set!(raise_cap, "--raise-cap");
        set!(raise_wait_days, "--raise-wait");
        set!(touch_up, "--touch-up");
        set!(stringing, "--strings");
        set!(unison, "--unison");
        set!(stretch, "--stretch");
        set!(beep, "--beep");
        set!(verify, "--verify");
        set!(keep_recordings, "--keep-recordings");
        set!(quick_mode, "--quick");
        if self.clear_target_curve && settings.target_curve.is_some() {
            settings.target_curve = None;
            changed.push("--no-target-curve");
        }
        if let Some(curve) = &self.target_curve {
            if settings.target_curve.as_ref() != Some(curve) {
                settings.target_curve = Some(curve.clone());
                changed.push("--target-curve");
            }
        }
        if self.clear_profile && settings.profile.is_some() {
            settings.profile = None;
            changed.push("--no-profile");
        }
        if let Some(profile) = &self.profile {
            if settings.profile.as_ref() != Some(profile) {
                settings.profile = Some(profile.clone());
                changed.push("--profile");
            }
        }
        changed
    }
}

/// Where tuning files live.
#[derive(Debug, Clone)]
pub struct TuningFileStore {
    dir: PathBuf,
}

impl TuningFileStore {
    /// The store in the user's data directory.
    pub fn user() -> Option<Self> {
        ProjectDirs::from("", "", "pianito")
            .map(|dirs| Self::at(dirs.data_dir().join("tuning-files")))
    }

    /// A store in `dir` (tests use a temporary one).
    pub fn at(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    /// The directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Every readable tuning file, most recently used first. Unreadable
    /// files are skipped and counted.
    pub fn list(&self) -> (Vec<TuningFile>, usize) {
        let mut files = Vec::new();
        let mut unreadable = 0;
        if let Ok(entries) = fs::read_dir(&self.dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.extension().is_some_and(|e| e == "json") {
                    match fs::read_to_string(&path)
                        .ok()
                        .and_then(|text| serde_json::from_str::<TuningFile>(&text).ok())
                    {
                        Some(file) => files.push(file),
                        None => unreadable += 1,
                    }
                }
            }
        }
        files.sort_by_key(|f| std::cmp::Reverse(f.modified_at));
        (files, unreadable)
    }

    /// Save `file` (written to a temporary file, then renamed, so a crash
    /// never leaves half a file).
    pub fn save(&self, file: &TuningFile) -> anyhow::Result<()> {
        fs::create_dir_all(&self.dir)?;
        let path = self.dir.join(file.file_name());
        let tmp = self.dir.join(format!(".{}.tmp", file.file_name()));
        fs::write(&tmp, serde_json::to_string_pretty(file)?)?;
        fs::rename(&tmp, &path)?;
        Ok(())
    }

    /// The tuning file `wanted` names: its name (case and surrounding
    /// spaces ignored), its ID, or the path of its JSON file.
    pub fn find(&self, wanted: &str) -> Result<TuningFile, String> {
        let (files, _) = self.list();
        let key = wanted.trim().to_lowercase();
        let path = Path::new(wanted);
        let matches: Vec<&TuningFile> = files
            .iter()
            .filter(|f| {
                f.name.trim().to_lowercase() == key
                    || f.id == wanted
                    || path
                        .file_name()
                        .is_some_and(|n| n.to_string_lossy() == f.file_name())
            })
            .collect();
        match matches.as_slice() {
            [one] => Ok((*one).clone()),
            [] => {
                let names: Vec<String> = files.iter().map(|f| format!("\"{}\"", f.name)).collect();
                Err(if names.is_empty() {
                    format!("no tuning file named \"{}\" (there are none yet)", wanted)
                } else {
                    format!(
                        "no tuning file named \"{}\"; existing: {}",
                        wanted,
                        names.join(", ")
                    )
                })
            }
            many => Err(format!(
                "{} tuning files are named \"{}\": rename one (E on the start screen)",
                many.len(),
                wanted
            )),
        }
    }

    /// Delete `file` (its profiles and sessions are kept).
    pub fn delete(&self, file: &TuningFile) -> anyhow::Result<()> {
        let path = self.dir.join(file.file_name());
        if path.exists() {
            fs::remove_file(path)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn settings() -> TuningSettings {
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

    #[test]
    fn test_older_files_get_the_pitch_raise_defaults() {
        let mut json = serde_json::to_value(settings()).unwrap();
        let map = json.as_object_mut().unwrap();
        map.remove("raise_cap");
        map.remove("raise_wait_days");
        let read: TuningSettings = serde_json::from_value(json).unwrap();
        assert_eq!(read.raise_cap, 5.0);
        assert_eq!(read.raise_wait_days, 21);
    }

    #[test]
    fn test_raise_overrides_are_saved() {
        let mut s = settings();
        let overrides = SettingOverrides {
            raise_cap: Some(10.0),
            raise_wait_days: Some(28),
            ..Default::default()
        };
        assert_eq!(overrides.apply(&mut s), vec!["--raise-cap", "--raise-wait"]);
        assert_eq!((s.raise_cap, s.raise_wait_days), (10.0, 28));
    }

    #[test]
    fn test_save_list_delete_round_trip() {
        let dir = TempDir::new().unwrap();
        let store = TuningFileStore::at(dir.path());
        let mut older = TuningFile::new("Old", "", settings());
        older.modified_at = Utc::now() - chrono::Duration::days(1);
        let newer = TuningFile::new("Étude, salon", "Marque X\nModèle Y\nN° 1234", settings());
        store.save(&older).unwrap();
        store.save(&newer).unwrap();

        let (files, unreadable) = store.list();
        assert_eq!(unreadable, 0);
        assert_eq!(files.len(), 2);
        assert_eq!(files[0], newer, "most recently used first, text kept as is");
        assert_eq!(files[1].name, "Old");

        store.delete(&older).unwrap();
        assert_eq!(store.list().0, vec![newer]);
    }

    #[test]
    fn test_find_by_name_id_or_path() {
        let dir = TempDir::new().unwrap();
        let store = TuningFileStore::at(dir.path());
        let file = TuningFile::new("Étude Salon", "", settings());
        store.save(&file).unwrap();
        assert_eq!(store.find("  étude salon ").unwrap().id, file.id);
        assert_eq!(store.find(&file.id).unwrap().id, file.id);
        let path = dir.path().join(file.file_name());
        assert_eq!(store.find(&path.display().to_string()).unwrap().id, file.id);
        let err = store.find("Autre").unwrap_err();
        assert!(err.contains("\"Étude Salon\""), "{err}");
        store
            .save(&TuningFile::new("étude salon", "", settings()))
            .unwrap();
        assert!(store
            .find("Étude salon")
            .unwrap_err()
            .contains("2 tuning files"));
    }

    #[test]
    fn test_unreadable_files_are_counted_not_fatal() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("junk.json"), "{ not json").unwrap();
        let store = TuningFileStore::at(dir.path());
        store.save(&TuningFile::new("Ok", "", settings())).unwrap();
        let (files, unreadable) = store.list();
        assert_eq!((files.len(), unreadable), (1, 1));
    }

    #[test]
    fn test_missing_dir_lists_nothing() {
        let store = TuningFileStore::at("/nonexistent/pianito-test-dir");
        assert_eq!(store.list().0.len(), 0);
    }

    #[test]
    fn test_overrides_replace_and_report() {
        let mut s = settings();
        let overrides = SettingOverrides {
            tolerance: Some(3.0),
            stretch: Some(StretchMode::Register),
            a4: Some(440.0), // same value: not reported
            ..Default::default()
        };
        let changed = overrides.apply(&mut s);
        assert_eq!(s.tolerance, 3.0);
        assert_eq!(s.stretch, StretchMode::Register);
        assert_eq!(changed, vec!["--tolerance", "--stretch"]);
    }

    #[test]
    fn test_clear_flags_remove_curve_and_profile() {
        let mut s = settings();
        s.target_curve = Some(StoredCurve {
            source: "/x/a.csv".into(),
            content: "A4, 0\n".into(),
            enabled: true,
        });
        s.profile = Some(ProfileRef {
            path: "/x/p.json".into(),
            id: "p".into(),
        });
        let overrides = SettingOverrides {
            clear_target_curve: true,
            clear_profile: true,
            ..Default::default()
        };
        overrides.apply(&mut s);
        assert!(s.target_curve.is_none() && s.profile.is_none());
    }

    #[test]
    fn test_old_settings_load_with_the_default_stringing() {
        let mut value = serde_json::to_value(settings()).unwrap();
        value.as_object_mut().unwrap().remove("stringing");
        let loaded: TuningSettings = serde_json::from_value(value).unwrap();
        assert_eq!(loaded.stringing, Stringing::default());
    }

    #[test]
    fn test_strings_option_is_saved_into_the_file() {
        let mut s = settings();
        let willis = Stringing::parse("C2,G3").unwrap();
        let overrides = SettingOverrides {
            stringing: Some(willis),
            ..Default::default()
        };
        assert_eq!(overrides.names(), vec!["--strings"]);
        assert_eq!(overrides.apply(&mut s), vec!["--strings"]);
        assert_eq!(s.stringing, willis);
        assert!(overrides.apply(&mut s).is_empty(), "already saved");
    }

    #[test]
    fn test_old_settings_load_with_the_default_touch_up() {
        let mut value = serde_json::to_value(settings()).unwrap();
        value.as_object_mut().unwrap().remove("touch_up");
        let loaded: TuningSettings = serde_json::from_value(value).unwrap();
        assert_eq!(loaded.touch_up, DEFAULT_TOUCH_UP_CENTS);
    }

    #[test]
    fn test_old_settings_load_with_unisons_by_ear() {
        let mut value = serde_json::to_value(settings()).unwrap();
        value.as_object_mut().unwrap().remove("unison");
        let loaded: TuningSettings = serde_json::from_value(value).unwrap();
        assert_eq!(loaded.unison, UnisonMethod::Ear);
        let mut needle = settings();
        needle.unison = UnisonMethod::Needle;
        let json = serde_json::to_string(&needle).unwrap();
        assert!(json.contains("\"unison\":\"needle\""), "{json}");
    }

    #[test]
    fn test_old_stored_curve_loads_turned_on() {
        let json = r#"{"source": "/x/a.csv", "content": "A4, 0\n"}"#;
        let curve: StoredCurve = serde_json::from_str(json).unwrap();
        assert!(curve.enabled);
    }

    #[test]
    fn test_stored_curve_survives_the_original_file() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("curve.csv");
        fs::write(&path, "A0, -30\nA4, 0\nC8, 40\n").unwrap();
        let stored = StoredCurve::from_file(&path).unwrap();
        fs::remove_file(&path).unwrap();
        let curve = stored.curve().unwrap();
        assert!((curve.offset_cents(21) + 30.0).abs() < 1e-3);
        assert_eq!(stored.source_name(), "curve.csv");
    }

    #[test]
    fn test_stored_curve_rejects_a_bad_file() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("bad.csv");
        fs::write(&path, "Z9, nope\n").unwrap();
        assert!(StoredCurve::from_file(&path).is_err());
    }
}
