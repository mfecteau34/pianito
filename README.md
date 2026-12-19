# pianito

**A piano tuner for the terminal.** macOS and Linux, with guided coaching.

[![CI](https://github.com/4esv/pianito/actions/workflows/ci.yml/badge.svg)](https://github.com/4esv/pianito/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/pianito.svg)](https://crates.io/crates/pianito)
[![downloads](https://img.shields.io/crates/d/pianito.svg)](https://crates.io/crates/pianito)
[![license: MIT](https://img.shields.io/crates/l/pianito.svg)](./LICENSE)

<!-- TODO(#39): record the demo, then restore the hero image:
![pianito — a piano tuner for the terminal](docs/demo.gif)
-->

pianito is a command-line piano tuner. It does real-time pitch detection (the
YIN algorithm), measures each piano's inharmonicity from its own overtones, and
tunes to an equal-tempered scale with a Railsback stretch curve. Then it walks
you through the strings note by note. No GUI, no phone, no account. A
microphone, a terminal, and a piano.

If you searched "CLI piano tuner" or "open source piano tuning app" and landed
here, there isn't another terminal piano tuner as far as I can tell, so this is
the one.

## What it stacks up against

The professional apps are Entropy Piano Tuner (open source), Verituner, TuneLab
and PianoMeter. They set the vocabulary piano technicians scan for:
inharmonicity measurement, per-piano stretch, temperaments, pitch raise, a live
partial display. Here is where pianito stands against that bar today.

| Capability | pianito | Notes |
|---|:---:|---|
| Real-time pitch detection | ✅ | YIN fundamental + FFT partial analysis, with an octave sanity check |
| Inharmonicity measurement | ✅ | fits the stiffness coefficient *B* per note from recorded partials during Profile mode |
| Per-piano stretch tuning | ✅ | `--stretch profile` drives the target frequencies from the measured curve; the default is a generic Railsback curve |
| Equal temperament | ✅ | A4 configurable (concert pitch or the piano's own center) |
| Guided multi-string coaching | ✅ | the mute-and-match unison workflow — pianito's own thing; the pro apps measure, they don't coach |
| Scriptable CLI | ✅ | analyze a WAV, emit a reference tone, dump session history — composable with the rest of your shell |
| Historical / well temperaments | ❌ *not yet* | Verituner and TuneLab ship dozens; pianito is equal-temperament only |
| Pitch raise / overpull | ❌ *not yet* | TuneLab and Verituner compute overpull targets; pianito does not |
| Live spectrum / phase scope | ❌ | partials are measured during profiling, not shown as a running analyzer |
| Mobile / desktop GUI | ❌ *by design* | it runs in a terminal |

pianito already does the two things that separate a real tuner from a
chromatic-tuner app: it measures a specific piano's inharmonicity and
stretches the scale to fit it, and it adds step-by-step unison coaching the
others don't. It does not yet do historical temperaments or pitch-raise
overpull, and it will never be a phone app.

## Installation

### Homebrew (macOS)

```bash
brew install 4esv/tap/pianito
```

### Shell installer (macOS / Linux)

```bash
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/4esv/pianito/releases/latest/download/pianito-installer.sh | sh
```

### cargo

```bash
cargo install pianito
```

### cargo-binstall (prebuilt binary, no compile)

```bash
cargo binstall pianito
```

### From source

Requires Rust 1.82+. On Linux, first install the ALSA
development headers and `pkg-config`. cpal's ALSA backend links against
`libasound` at build time:

```bash
# Debian/Ubuntu
sudo apt install libasound2-dev pkg-config
```

macOS needs nothing extra. It links CoreAudio directly.

```bash
git clone https://github.com/4esv/pianito.git
cd pianito
cargo build --release
```

The binary will be at `target/release/pianito`.

On a minimal Linux install, the runtime also needs `libasound2` (present on
every desktop distro; `sudo apt install libasound2` if it isn't).

## Usage

### Interactive tuning

```bash
# Start interactive tuning (opens the tuning-file list)
pianito

# Resume the last tuning file's interrupted tuning
pianito --resume

# Tune to A4 = 442 Hz with a lock beep
pianito --a4 442 --beep

# Open the menu with Quick Tune preselected
pianito --quick
```

Flags:

- `--a4 <HZ>` sets the reference frequency for Concert Pitch and Profile
  sessions. Concert pitch means A4 = 440 Hz, so with any other value the
  menu entry reads "Fixed Pitch (A4 = ... Hz)" instead. It is also the fallback when you skip Quick Tune calibration, and
  it applies to the `reference` and `analyze` subcommands. On `--resume`, the
  session's original A4 wins.
- `--quick` preselects Quick Tune in the mode-select menu.
- `--beep` plays a short beep the moment a string first enters the in-tune
  zone (once per strike; silence re-arms it). It needs an audio output
  device. Without one, tuning continues and the status line shows a warning.
- `--stretch <off|railsback|profile|register|wide>` picks how tuning targets are
  stretched: pure equal temperament, the built-in Railsback curve (the
  default), or a per-piano curve fitted from a profile. `profile` sets each
  octave from its 2:1, 4:2 and 6:3 partials with the same weights everywhere.
  `register` widens octaves by register instead, the way tuners do: 8:4
  partials in the low bass, 4:2 through the middle, 2:1 in the treble. Its
  weights were fitted so that, on one upright, it follows a commercial
  tuner's computed curve to about 1 cent (4 cents at worst, A0); it has not
  been checked on other pianos yet. `wide` uses the same method with a
  wider rule, taken from a technician's tuning of that upright: 8:4 octaves
  from the bass up to about C4, then 2:1 through the treble. It puts the
  bass and tenor lower than `register` (about 8 cents at A0-B1) and the top
  octave a little higher. All three need a profile (made by profiling, or
  loaded with `--profile`) before any tuning starts: without one, Quick Tune
  and Concert Pitch refuse to start and say why, so a tuning never quietly
  falls back to Railsback. Profile Piano still works; Worst Notes First then
  tunes to the curve fitted from the profile it has just made (or refuses,
  if that profile has too few notes to fit). The profiling needle shows Railsback meanwhile, as
  the curve can't exist until the profile does. `--resume` doesn't resume
  (and says why) if the session's curve can't be rebuilt.
  `register` and `wide` also refuse a fitted curve no piano would want:
  one that steps down from a key to the next, puts A0 below -70 cents or C8
  above +70 cents (a bad profile, e.g. a string left unmuted). Past C7,
  where nothing is measured, the inharmonicity is extended no faster than a
  fixed rate, so a steep fit can't fold the top octave over.
- `--profile <FILE>` loads a saved profile (from the profiles folder) at
  start, so `--stretch profile`, `register` or `wide` can use it in Concert
  Pitch without profiling again. pianito only reads the file. It stops
  before the interface if the file can't be read or fitted, or if the
  stretch mode doesn't use a profile.
- `--tolerance <CENTS>` (default 2, range 0.5-50) sets the in-tune zone,
  in cents either side of the target: the meter's green zone and the
  needle's colour (green inside it, yellow up to 15 c or 3 tolerances,
  red beyond), the lock
  (and its beep), the warning when you confirm a note outside it, and the
  end-of-session breakdown. It overrides `tolerance` in the config file.
  The default is 2 because on a piano a 5-cent error already beats
  audibly against the octave (about 1.3 beats per second at A4), while
  the reading itself wobbles by about ±0.5-1 cent, so a 1-cent zone
  flickers. Unisons still need the ear: no zone is fine enough for them.
- `--max-deviation <CENTS>` (default 200, range 10-400) ignores readings
  further than this from the current note's target, in Tuning and Profile.
  200 is how far guided detection searches anyway, so the default changes
  nothing. Lower it (80 works well) if the key you just tuned, still ringing
  about 100 cents from the next target after you press Space, holds the
  needle in the red. Raise it, up to 400, for strings more than 2 semitones
  off their targets; the search widens to match. If readings keep being
  ignored for 2 s, the status line says so.
- `--raise-cap <CENTS>` (default 5, range 1-50) is the most a note goes up
  in one pitch-raise session (see below). 5 is gentle on old strings, which
  break at their friction points (pin, agraffe, bridge pins) rather than
  from the tension itself; a sound modern piano can take 20.
- `--raise-wait <DAYS>` (default 21, range 1-365) is the wait suggested
  between two pitch-raise sessions.
- `--touch-up <CENTS>` (default 3, range 0-50) is the touch-up threshold:
  Worst Notes First leaves out the notes already within that many cents of
  their target (the temperament octave's too) and ends when none is left.
  `0` tunes every note.
- `--strings <NOTE,NOTE>` (default `B1,A3`) says where 2 and 3 strings a
  note start on your piano, from the bass: the first 2-string note and the
  first 3-string note (look inside it; e.g. `--strings C2,G3`). Tuning
  guides each string from it (Fix note and the profiling note line too).
  Saved in the tuning file; also in its Options form ("2 strings from",
  "3 strings from": `Left`/`Right` one key, `PgUp`/`PgDn` an octave).
- `--unison <ear|needle>` (default `ear`) says how the other strings of a
  2- or 3-string note are tuned once the first is on target. `ear`: each
  sounds with the first and you tune until the beats stop. `needle`: each
  sounds **alone** (move the mutes) and the needle's target becomes the
  first string's reading, so the strings end up equal to each other even
  when the first sits a little off the note's target; a line above the meter
  shows that reading. Slow beats (one every 4-9 s for 1-2 c around G3) are
  hard to hear, most of all with a fan or other machine running; the needle
  reads a single string to about a cent. The note is saved against its own
  target. Saved in the tuning file; also in its Options form ("Unisons").
- `--verify` offers to check each note once tuned: after its last string,
  a short "tuned" screen offers `V`, and every string, then the unison
  (up to A5), is recorded for a few seconds and analysed with more time than the needle
  has (see [Verify note](#verify-note)); a report says which string to
  touch up. `--no-verify` turns it off (notes go on at once). Saved in the tuning file; also in
  its Options form ("Verify note"), and it can be turned on or off during
  a session (`O`).
- `--keep-recordings` keeps the takes of `--verify` as WAV files, with the
  report as `report.json`, in the data folder's `recordings/<tuning
  file>/<date>-<note>/<HHhMM>/` (`~/.local/share/pianito` on Linux): a
  history of each tuning, note by note. `--no-keep-recordings` stops.
  Saved in the tuning file; also in its Options form ("Keep recordings").
- `--target-curve <FILE>` tunes every key to a curve you supply, in place of
  `--stretch` (in Concert Pitch and Worst Notes First sessions).
  Use it to follow another tuner's computed targets or a technician's record.
  One line per key: the key (MIDI number `21`-`108` or name `A0`, `C#4`,
  `Bb3`) and its offset from equal temperament in cents:

  ```
  # my piano's targets
  A0, -35
  A4, 0
  C8, 40
  ```

  Fields may be separated by a comma, semicolon, tab or spaces; with a
  semicolon or tab, a decimal comma (`-1,5`) works, as spreadsheets export
  it. A header line, blank lines and `#` comments are skipped; extra columns
  are ignored. Keys left out are interpolated between their neighbours and
  held flat past the ends. Values are used as given, so a non-zero A4 moves
  A4 off `--a4`. A file that can't be read stops pianito before it starts.

  Where the targets come from is always shown on the top border of every
  screen, next to `[O] Options [?] Help`: `Targets: register`, or, in the
  warning colour, `Targets: curve retouche-5c.csv (overrides register)`
  (shortened on a narrow terminal). The tuning screen's title starts with
  the session's kind: `Worst Notes First · Tuning: D#6` (also `Quick Tune`,
  `Concert Pitch`, `Fixed Pitch`; `· Fix: D#6` while fixing a note).

### Tuning files

pianito opens on a list of **tuning files**, one per piano (or per job).
Each has a name and a free-text description (several lines: make, model,
serial number, owner, piano type...), and keeps every setting its last
session used: A4, tolerance, max deviation, stretch mode, beep, default mode,
a **copy** of the `--target-curve` file (so moving or editing the original
changes nothing) and a link to the piano's profile.

- `↑/↓` select, `Enter` open, `N` new, `E` edit the name and description,
  `O` edit the options (`S` works too), `D` delete (asks `Y` to confirm), `Q` quit. In the form, `Tab` switches
  between the name and the description, `Enter` starts a new line in the
  description, `Ctrl+S` (or `F2`) saves, `Esc` cancels.
- Opening a file restores its settings and profile, then shows the usual
  menu. If the file's latest tuning is unfinished, a **Resume tuning**
  entry comes first (a Worst Notes First session where nothing was tuned
  yet doesn't count). Once a newer tuning is finished, an older one left
  unfinished isn't offered again. On a selected "Resume tuning" or
  "Resume profiling" box, `D` (shown on the box) removes it from the menu,
  after its box asks to confirm (`Y`; any other key keeps it): the
  session or profile is only marked so, its file and notes are kept.
  `Esc` in the menu goes back to the list.
- `O` (in the list, or in the menu of the open file) edits the settings
  (`S` works too):
  A4, tolerance, max deviation, stretch mode, beep, default mode, the
  target-curve file (type a path; a copy is kept; empty for none), whether
  that curve is in use (off: kept in the file, the stretch mode decides), the
  pitch-raise cap and wait, the touch-up threshold, the stringing, how
  unisons are tuned (by ear or by needle), whether notes are verified and
  their takes kept, and the profile (pick a saved one with `←/→`). Numbers are checked against the
  same ranges as the options. From the menu, the new settings apply at once.
- Options given on the command line only go into a **new** tuning file
  created at start, or into the file named with `--tuning-file NAME` (they
  replace its settings and are saved into it). An existing file opened from
  the list keeps its own settings: the list says so while options are
  pending, and opening the file warns that they were not applied and how
  to apply them (restart with `--tuning-file "NAME"`, or edit with `O`).
  Once a file is opened, the options are dropped for the rest of the run. A new file starts from the
  config file and the options given. To switch something off again:
  `--no-beep`, `--no-quick`, `--no-target-curve`, `--no-profile`.
- A profile made with Profile Piano is linked to the open file
  automatically, and Worst Notes First tunes from it.
- Each tuning file keeps its profiles in its own folder,
  `profiles/<tuning file id>/` (shown in the `O` window as "Profiles
  folder"); a profile's name is its file name. At the end of a profiling
  the name can be changed (default: the date and time, at most 28
  characters); in the Options screen, `R` on the Profile field renames
  the profile (applied on save), and `D` deletes it
  (after `Y` to confirm; its file is removed on save, and the link with it). The Profile field only offers the file's
  own profiles (and the linked one if it lives elsewhere): to use another
  tuning file's profile, copy its JSON into this file's folder. A linked profile that can't be found is reported; with
  `--stretch profile`, `register` or `wide`, tuning is then refused.
- Deleting a tuning file keeps its profiles and sessions.
- `--resume` opens the most recently used tuning file (or the one named
  with `--tuning-file`) and resumes its unfinished tuning right away.

Tuning files are JSON files in the pianito data directory
(`~/.local/share/pianito/tuning-files/` on Linux,
`~/Library/Application Support/pianito/tuning-files/` on macOS).

### Keyboard controls

| Key | Action |
|-----|--------|
| `↑/↓` / `Tab` | Navigate menu options |
| `Enter` | Select / Confirm |
| `Space` | Confirm current step / note |
| `B` | Back to previous step / note |
| `P` | Toggle piano progress display |
| `N` / `E` / `O` / `D` | Tuning-file list: new / edit name and description / settings / delete (confirm with `Y`); `O` also in the menu (`S` works too) |
| `Ctrl+S` | Tuning-file form: save |
| `?` | Toggle the help overlay |
| `O` | Options. On the tuning-file list and the menu: the Options form (with what is in use under it: audio input, config file, profiles folder). During a session (profiling, tuning...): the options in use; the tolerance, touch-up threshold, unisons, Verify note, Keep recordings and lock beep can still change (`↑/↓` choose, `←/→` change, saved in the tuning file at once; unisons from the next note), the others are greyed: change them from the menu. `O` or `Esc` closes it. The audio input line carries a level meter (bar filling left to right from -60 to 0 dB, yellow from -12 dB, red from -3 dB: about to clip) and the background noise (the quietest level of the last 5 s): tap a microphone to see whether it is the one pianito hears |
| `S` | Skip current note (on the Quick Tune calibration screen: skip calibration, use the configured A4 reference) |
| `F` | During a tuning session: fix a note put out of tune by mistake (the wrong pin turned). Pick any note from the list (`Left`/`Right` one key, round the keyboard: left of A0 is C8; `PgUp`/`PgDn` an octave), `Enter`: all its strings are tuned again to this session's target, then you are back at the session's note. The session's order, position and completed notes don't change. `B`/`Space` stay within the fixed note; `Esc` comes back at once. In a pitch-raise session the target is at most the cap above the profile's reading (no start pitch is read again), unless "Raise limit" is set to ignore in the form |
| `V` | During a tuning session: verify a note (any, the option on or off), then fix it (`F` on its report) or come back to the session's note (see Verify note below) |
| `Esc` | Back: from a tuning session, calibration, profiling or the end screen to the menu (a tuning session is saved, and the menu's "Resume tuning" continues it where it was; during a fix, the first `Esc` ends the fix); from the menu to the tuning files |
| `Q` | Quit (progress is saved after each confirmed note, and again on quitting) |

Reference tones are played with the `pianito reference` subcommand, not from
the tuning screen.

### Commands

```bash
# Analyze a WAV file for pitch content
pianito analyze recording.wav

# Play a reference tone
pianito reference A4
pianito reference C5 --duration 3.0

# Show tuning session history
pianito history

# Clear all saved sessions
pianito reset
```

## Configuration

Configuration is read from the pianito config directory:

- macOS: `~/Library/Application Support/pianito/config.toml`
- Linux: `~/.config/pianito/config.toml` (or `$XDG_CONFIG_HOME/pianito/config.toml`)

```toml
# Default A4 reference frequency (CLI --a4 overrides)
a4 = 440.0

# Tolerance in cents for the "in tune" zone on the meter,
# direction hints, the lock beep and the end-of-session breakdown
# (CLI --tolerance overrides)
tolerance = 2.0

# Beep once when a note locks into the in-tune zone
# (CLI --beep also enables this)
beep = false

# Mode preselected in the menu: "concert" or "quick"
# (CLI --quick preselects quick)
default_mode = "concert"

# How stretch is applied to tuning targets: "off", "railsback", "profile",
# "register" or "wide"
# (CLI --stretch overrides)
stretch = "railsback"
```

## How it works

1. **Pitch Detection**: Uses the YIN algorithm to detect the fundamental frequency from microphone input
2. **Temperament**: Calculates equal temperament frequencies with optional Railsback stretch curve
3. **Tuning Order**: Follows traditional piano tuning order for stability:
   - Temperament octave (F3-F4): 13 notes
   - Octaves upward (F#4-C8): 43 notes
   - Octaves downward (E3-A0): 32 notes
4. **Multi-string Coaching**: Coaches each note based on its string count
   (by default; see `--strings` for your piano's):
   - A0-A#1 (1 string): tune directly
   - B1-G#3 (bichord, 2 strings): 3 steps. Mute the right string, tune the left, then unmute and match the right
   - A3-C8 (trichord, 3 strings): 4 steps. Mute the outer strings, tune the center, then left and right unisons
   - With `--unison needle`, each later string sounds alone and is matched
     to the first string's reading on the needle instead of by ear

### Verify note

With `--verify` (or "Verify note" in the Options), confirming a note's last
string doesn't move on at once: a short "tuned" screen shows each
string's last reading (by ear, the later strings are read with the first
sounding: "right string, with the left"), and offers `V` to verify the
note, `N` to go on to the next note with the needle's value, or `B` back
to its strings. A fix ("Fix a note", `F`) always ends on it, the option on
or off, with `Enter` back to the session instead of `N`. `V` gives the
needle's place to a short series of takes, shown step by step:

1. `Space`, then strike: the left string alone (mute the others as
   asked), struck once, firmly, left to ring. The take lasts 1 s more than
   its length, to reach the key. The room before the first take's strike,
   if quiet (30 dB under the strike), is subtracted from every analysis so
   a hum's peaks don't pose as partials: on the first take, wait about half
   a second after `Space` before striking. The screen says so, and while
   the take records it says "Listening to the room... wait", then
   "Strike!" once 0.35 s of room is heard; struck sooner, it says so
   (`R` restarts the take). A key click or a room noise isn't taken for a
   strike: it must stand 25 dB over the room and last 20 ms.
   Before `Space`, a line says which key the microphone hears, with a
   bar for how clearly: strike the key to check it is the right one
   ("Heard G3: the right key (+3 c)", or "Heard G#3, not G3: check the
   key"; keys up to two semitones away are told apart).
2. The same for each other string (move the mutes as asked), then, up to
   A5, the unison with every mute removed. Above A5 its beats are too fast
   to measure, so it is not recorded: the strings' mean gives the note's
   value. A take lasts 2 s from C6 up (the note fades within a second or
   two there), 5 s (C5-B5) to 10 s (below C2), a unison 8 to 15 s: its
   slow beats must pass several times.
   From C6 up only the note's first 20 dB are read (10 dB from C7, where
   the note loses that much in a quarter second), past the strike's first
   0.1 s: after that, what's left is the aftersound, a slower mode the
   note's strings share, a few cents off, then the room. The needle reads
   the strike too.
   `B` goes back a take.
3. Each take is checked: a strike standing at least 30 dB over the room
   before it (relative, so the input level doesn't matter: only clipping
   does), not clipped, the right key (from C6 up, judged by partial 1
   alone: the upper partials are near the noise there). Otherwise
   pianito says so: `Space` records it again, `G` keeps it anyway.

The takes are then analysed (a second or two). Each is searched for its
partials on a long, zero-padded spectrum, partial 1 is followed slice by
slice until the note fades and the medians are kept; the unison's partials
2-5 are searched for beats, each beat rate giving the gap between two
strings (partial 1 and the high partials beat on a single string too).
Between C3 and B4, as the needle there, a string is read by partials 2 and
up (partial 1 often sits off them, pulled by the bridge); elsewhere by
partial 1's own peak. Below C3 a string is read the way the needle reads
it: the take goes frame by frame through the needle's own chain and the
median is kept. The stiff-string model used there before followed a wound
string's stray partials (A2, G2 and F#2 read 3-4 c off while the needle
read them within 1 c and the unison didn't beat). Above C3, on 178
recorded takes, the analysis gives the same values as the independent
field-test analyzer it was ported from, to 0.01 c.

The unison line shows its beats: `no beats` (the strings sound
together), `beats N c, fine` (at most 1 c) or `beats N c`. No beats says
nothing about the pitch, only the strings' lines do; when a string is to
be touched up, the report says so. Below C3 the unison has no pitch of
its own (its stiff-string fit strays like the strings'), the note's
value is the strings' mean. Below C3 each of partials 2-5 counts its own
beat: two strings of different stiffness, together on the needle, beat
at a different gap on each partial (D#2: 4.4, 7.9, 13.0 and 15.0 c on
partials 3-6), which the grouping used higher up (two partials at the
same gap) missed entirely. A beat swinging the partial's sound by 5 to 15 % is
shown as `faint beats N c`: it is there, but how clearly depends on the
strike (D2: the same 6.5-6.9 c on partial 5 swung 56 % on one strike,
9 % on a harder one). A beat whose other tone stays as loud from the start of the
unison take to its end (under 6 dB down, 10 dB over the room) is a
steady sound in the room, not a string (a string's partial fades 20-37
dB over the take): it is left out and the report names it (D2: a fridge
at 297 Hz made partial 4 beat 4.8 times a second, read as 28 c). The
room take before the strike can't tell them apart: it often still holds
the note played just before. No string beat alone on partials 2-5 in the
takes from D#2 to B2: such beats come from the strings differing, and
match the gaps measured on each string alone.

From those gaps (the left string's partials 2-5 against the right
one's), when lined up on the needle the unison's fastest beat is over
once a second and moving the strings apart brings it down by at least
30 % (a shift of 2 c or more), the report advises that compromise: two
aims on the needle around the target, split where the fastest beat is
slowest, with the beats per second now and at the aims, the gaps
partial by partial, and a reminder to finish by ear where the unison
beats slowest (D#2: +5.0 / -4.0, from 2.8 beats a second to 0.8). The
compromise is judged from the strings lined up on the needle, so strings
already there (within 1 c of their aims) are told they can stay rather
than sent back to the target. The needle's target stays the curve's: the aims are read off
it.

Each report is kept as its note's latest, with the tuning file (in
`verifications/` next to the tuning files), from one session to the
next: the gaps between two strings' partials don't move when a string is
tuned (D#2: within 1 c across takes), so a verification made before
tuning gives aims that hold after. Whenever that note is tuned again, in
a session or a fix, a line under the needle gives both aims and which
verification they come from ("Compromise (verification of 18 Dec.
18h25): left string +5.0 c, right string -4.0 c, each alone on the
needle; then both, stop where the unison beats slowest"), or says the
overtones agree. Not in a pitch raise, whose targets are capped.
When the fastest beat lined up on the needle is once a second or less,
the report says the overtones agree, with that beat and its partial: no
compromise needed, the needle's aims stand (C#2: 0.9 a second, partial 5).
Otherwise, a unison that beats while the needle reads the strings
together is reported as overtones that don't line up, with the same
gaps: the note can stay.

The report takes the meter's place:

```
 B5 · verification
   1 left       +0.2 c   ok
   2 center     -0.9 c   1.4 c below the others
   3 right      +0.8 c   ok

 Touch up the center string: bring it up to about +0.5 c on the needle, finishing upward.
```

A reading may carry a tag, explained in a legend under the report:
`(needle)` below C3, read as the needle reads it;
`(estimated)` below C6 when the string's pitch wavered during the take
and the value is worked out from all its partials together (in the bass
when the needle couldn't read the take; from C6 up, where a note lasts only a few slices and that fit
strays, a wavering string keeps the median of its peaks); `(overtones)` from C3
to B4, where the needle and the reading follow partials 2-4; `(two
pitches, N c apart)` from C6 up, when a single string sounds two close
pitches at once (false beats, a bridge or string defect): the value is
halfway between, since which pitch is the louder changes from strike to
strike. Such a string is sent back only when both its pitches lie outside
the tolerance on the same side (the whole string is off); the advice then
says to aim the middle of the two values the needle swings between.

A string is sent back when it is outside the tolerance (the report says
how far above or below the target) or more than 1 c from the others (it's
the gap between strings that makes a unison beat).
The strings inside the tolerance are grouped, and the largest group sets
the level the others go to, so the fewest strings move; when most strings
are off, everything goes to +0.5 c (strings settle down after tuning).
On the report of the session's own note, `N` counts it done with the
verified value (the unison's, or the strings' mean above A5) and the
whole report, and moves on; `Enter` tunes it again from its first string,
with the report's compromise, if any, under the needle. On the report of
another note, `F` fixes that note at once (no list), with its compromise
under the needle, and `Enter` comes back to the session's note, the
report kept on the note if the session tuned it (its value becomes the
verified one). Either way `B` records the unison again alone (a take gone
wrong: a mute left in), keeping the strings' takes (above A5, the last
string's take); `V` verifies again from the start; `Esc` leaves (back to
the needle, or to the session's note from a detour). Not in a pitch
raise, which aims above on purpose.

`V` during a session verifies any note, the option on or off: a detour,
like "Fix a note" (`F`). The list opens on the note just tuned
(`Left`/`Right`, `PgUp`/`PgDn` for another); `Enter` starts the takes.
Verifying the session's own note this way (to see whether its strings
need a compromise before tuning it) gives its report `N` and `Enter`:
`Enter` comes back to it in the session, the compromise under the
needle. Within a fix, `V` verifies the note being fixed.

### Profile Piano and Worst Notes First

Profile Piano measures the whole piano and tunes nothing. Play all 88 keys
(A0→C8) one at a time, and pianito records each note's deviation in cents. The
profile is saved under the pianito data directory:

- macOS: `~/Library/Application Support/pianito/profiles`
- Linux: `~/.local/share/pianito/profiles` (or `$XDG_DATA_HOME/pianito/profiles`)

While profiling with `--stretch register`, `profile` or `wide` and no
profile loaded, the final targets don't exist yet (they are fitted from the
profile being made), so no target or needle is shown: only the note
detected, its frequency, and whether the reading is stable. In every other
case the target and the needle are shown as usual.

A reading stays up until the next key: frames the detector is unsure of
(common in the bass) are left out without erasing it, and Space after the
string has faded records the strike's last confident reading.

At the end, pianito recommends an A4, shown as a setting already filled in:
the piano's own pitch (the median deviation of A2-C7, or of C6-G7 if the
treble sits lower), rounded down to 0.1 Hz, so the fewest strings go up -
strings break while being raised. While editing the value, the screen
shows what it asks: notes raised by more than 2 and 5 cents, the largest
raise, notes lowered by more than 5 cents, and a pitch-raise warning when
a note must go up more than the pitch-raise cap (`--raise-cap`, 5 cents by
default). `Ctrl+S` (or `F2`) uses the value and
saves it in the tuning file; `Esc` keeps the current A4.

The same screen has a **Targets** field (`←/→`): `register`, `wide`,
`profile`, `railsback`, `off`, and the tuning file's curve if it has one.
Each choice recomputes the piano's pitch, the recommended A4 (the A4 field
follows it until you type in it), what tuning asks of the strings, and a
table of the targets and of how far the strings move, by register, then
the ten notes farthest from their targets (signed: + goes up). A mode
that can't be fitted from the profile shows why and can't be saved.
Choosing a stretch mode turns the curve off (it stays in the tuning file);
choosing the curve turns it back on.

**Review profile**, in the menu right after Profile Piano when a profile
is loaded, opens that screen again for it, to try other targets or another
A4 later: the A4 field starts at the A4 in use, `Esc` changes nothing, and
the screen points out a tuning in progress (resuming it uses the targets
chosen, at its own A4).

The menu preselects Profile Piano while no profile is loaded (otherwise
the default mode). `Esc` during a new profiling keeps the profile already
loaded and linked; the notes measured so far are left in a new, partial
profile file that is neither loaded nor linked, and marked "partial" in
the Options screen's profile list.

**Resume profiling**: while the open tuning file's most recently changed
profile is such an unfinished one (with at least one note), the menu
offers "Resume profiling" (after "Resume tuning", if any; preselected when
no profile is loaded and no tuning is to resume). It reopens that profile
at the key after the last one measured (keys skipped before stay
skipped), without the pitch check: its offsets are kept in the profile,
and the keys are read at the profile's own A4. The end is the same (A4 and
name screen, the name prefilled). If the last note is more than 7 days
old, the entry warns that the piano may have moved since. A newer
finished profile replaces it: nothing is offered then. `D` removes the
entry from the menu (see the tuning files above).

Then pianito goes back to the menu, with Worst Notes First selected: a
profile can be taken (or retaken) without committing to tune. Worst Notes
First tunes from the loaded profile (the one just made, the tuning file's,
or `--profile`) in a new order. The temperament octave (F3-F4) stays
first, and the remaining notes follow worst-deviation-first. Notes already
within the touch-up threshold of their target (`--touch-up`, 3 cents by
default) are left out, so the session only tunes what needs it and ends
by itself; the status line gives the count at the start, and Review
profile shows it under the farthest notes (e.g. `14 > 3 c`). When nothing
is beyond the threshold, the session doesn't start. The deviation
is each note's distance to the target it is about to be tuned to: with
`--stretch profile`, `register` or `wide`, that is the curve fitted from the
new profile, not the curve the needle used while profiling (Railsback, unless
`--profile` loaded one).

Profiling starts with a pitch check: A4 (read over the whole range),
then A2 and A5 (searched around A4's pitch); `Space` records, `S` skips.
A keyboard under the reading shows where the requested key is: the same
keyboard as on the profiling and tuning screens, whose name line names the
C keys (C1-C8) and the current key under it.
Each key is then searched around where it is expected - the previous
key's deviation, or the check's, interpolated - rather than around its
target, so a piano far off pitch (beyond `--max-deviation`) can still be
profiled. Deviations are still recorded against the targets.

Pitch raise: when the loaded profile has a note more than the pitch-raise
cap below its final target (`--raise-cap`, or "Pitch-raise cap" in the
Options screen; 5 cents by default), Worst Notes First and Concert Pitch
first offer a pitch-raise session. In it, each note is read once before
the pin is turned (its start pitch, read on the steady part of the note:
the attack, sharp and unsteady, is skipped - 1 s below C3, 0.6 s up to B5,
0.25 s up to B6, none from C7 up, where the note can fade within 0.3 s - then the median of 5 readings that agree within 2 c,
4 c below C3 where readings jitter more), then goes up at most the cap
(straight to its final target if closer); the needle and the green zone
follow that session target, and a line shows how far the final target
still is. The end screen counts the notes left below their final target
and suggests waiting (`--raise-wait`, 21 days by default), then profiling
again. Nothing is planned or stored between sessions; the pitch-raise
screen only warns if this tuning file's last pitch-raise session is more
recent than that wait.

On the profiling screen: `Space` confirms the current note, `B` goes back,
`S` skips a note, `Esc` goes back to the menu (the notes measured so far
stay in the profiles folder, but are not loaded), `Q` quits.

Profiling also records each note's partial spectrum, and pianito fits those
into a per-piano inharmonicity curve. Tune with `--stretch profile` (or
`stretch = "profile"` in config.toml) to have that curve drive the tuning
targets. [`docs/inharmonicity.md`](docs/inharmonicity.md) explains why the
stretch is necessary and how it's measured.

## Requirements

- Working microphone with permissions granted
- Terminal with Unicode support

| | macOS | Linux |
|---|---|---|
| Audio backend | CoreAudio, via cpal — works out of the box | ALSA, via cpal |
| Build-time deps | none beyond Rust | `libasound2-dev`, `pkg-config` |
| Runtime deps | none beyond the OS | `libasound2` |

The codebase has no `cfg(target_os)` branches and no macOS-specific APIs.
Audio I/O goes through cpal and paths through the `directories` crate, so Linux
runs the same code rather than a separate port. CI builds and tests on both
macOS and Ubuntu (see [`.github/workflows/ci.yml`](.github/workflows/ci.yml)).

ALSA loads its plugins via `dlopen` at runtime, so statically-linked musl
builds aren't supported. Use the glibc target (the prebuilt Linux binary
already does).

## License

MIT
