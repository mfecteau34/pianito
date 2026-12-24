# pianito: an unofficial fork for an upright tuned by an amateur

This is an unofficial fork of [4esv/pianito](https://github.com/4esv/pianito)
(MIT, copyright Axel Stevens). It was developed and field-tested on one
upright piano by its owner, an amateur, working with Claude Code.

A professional tuner was not easy to reach, so the owner set out to tune the
piano with pianito, and to improve pianito until it met that need. The goal
was a piano in tune for recording French spiritual hymns, sung to the glory
of God: <https://canadienfrancais.org/fr/page/view/30>. The hymns already
there were recorded with a poor microphone, before the piano was tuned; the
next recordings will be better.

Nothing here is meant as a finished pull request. These notes are meant to
make it easy to see what exists and pick whatever is useful.

- **Using pianito**: installation, keys and options are in the original
  [README](../README.md), kept up to date with this fork's changes. To
  install this fork from source:
  `cargo install --git https://github.com/mfecteau34/pianito --branch feat/verify-note --locked`
- **Recordings**: a full Check Piano of this upright (every string of all 88
  keys, alone and as a unison), reconstituted from the kept takes, is attached
  to the [v0.5.0-fork release](https://github.com/mfecteau34/pianito/releases/tag/v0.5.0-fork).
- **For upstream**: this page is `.github/README.md`, which GitHub shows
  instead of the root README. Leave it out when merging this branch, or the
  upstream home page would show it too.

## Where it stands

- Branch: `feat/verify-note`, version 0.5.0. It forked from upstream
  `379ab15` ("scrub paths, planning files...") and has since merged upstream
  `main` up to `61c9ca2` (#106), on 24 Dec. 2026. On top of that: 108 commits
  of its own.
- Merging this branch into upstream `main` (as of `61c9ca2`) gives no
  conflict.
- `cargo test --release`: 865 tests pass. Clippy is clean, except the
  `homepage` warning and the unused `dasp` dependency already there upstream.
- Tested on one upright only (three registers of stringing: one string up to
  B1, two from C2, three from G3).

## Intended workflow

The fork is built for someone who can't tune unisons by ear: they can't hear
slow beats between strings, and can't tell which compromise to take when two
strings' partials don't line up once both sit on the needle. Check Piano
exists for that reason: it measures every string alone, ahead of the tuning,
and the tuning then says where to aim each string.

For a beginner, from the first start:

1. **Options** (O): set "2 strings from" and "3 strings from" to this
   piano's stringing, and turn "Keep recordings" and "Verify note" on.
2. **Profile Piano**, then **Review profile**: pick the stretch and the A4.
   The `register` stretch is the recommended one. For A4, take the one Review
   profile recommends: the one that asks the smallest moves of the strings.
3. **Check Piano**: every string of every note recorded alone, the others
   muted. Plan about an hour, in a room as quiet as possible (fridge and
   furnace off, at night if need be). This long step replaces what a tuner
   does by ear: it finds, note by note, the compromise between strings whose
   partials run apart. The compromise comes from the gaps between the
   strings' partials, and these don't move when a string is tuned (checked on
   D#2: within 1 c across takes), so it stays valid during the tuning.
4. **Fixed Pitch** (shown as "Concert Pitch" when A4 is 440 Hz): the tuning
   itself. The needle always aims at the stretch curve. When Check Piano
   found a compromise for a note, the aim for each string is shown as text
   under the needle. With "Verify note" on, check each note right after
   tuning it: its strings are recorded again and judged.
5. **Chords**: play chords across the keyboard. If one sounds wrong in some
   octave, press [C] while tuning to record it, notes alone then together.
   The analysis gives the compromise on the note or notes that would make it
   sound right. A chord can sound wrong even when every note and every unison
   is on target:
   - in equal temperament, thirds and fifths are never pure: a major third is
     about 14 c wide and always beats;
   - inharmonicity moves the partials that should coincide, and not by the
     same amount from note to note, above all between the bass and the
     middle;
   - the errors the tolerance allows add up: one note at +2 c and another at
     -2 c put 4 c into the chord;
   - each note carries its unison's compromise into the chord.

   Moving a note for one chord changes every other chord that uses it.
6. **Later**: the tuning is done. A few days later, once the strings have
   settled (a string just tuned can still move in the following hours), run
   Check Piano again. With "Keep recordings" on, the verification history
   (`historique`) shows which strings held and which moved. Repeat weeks or
   months later in the same way.

**Unisons "by needle" were removed** (`902b4f8`). With `--unison needle`,
the strings after the first aimed at the first string's reading, while the
compromise gives each string its own aim on the note's target: the two
disagreed, and the needle no longer aimed at the stretch curve. Unisons now
always follow the mute-and-match steps; Verify note's per-string touch-ups
take care of strings left apart.

## Overlap with upstream

The fork's first three commits are the fixes reported in #96. #97 covers all
three with the same design. Measured on the 26 Nov. single-string sweep of the
upright (guided reading against `truth.py`'s partial 1), the two read within
0.9 c of each other on every key, with the same share of frames read. When the
fork merged upstream, it kept #97's code and dropped its own copies:

| Fork commit | Superseded by |
|---|---|
| `f604d2d` fix(profile): keep the previous key's partials out of a note's profile | #97 |
| `e937f6b` fix(pitch): read the fundamental, not YIN's period, from C3 up | #97 |
| `b46e804` fix(pitch): stop room noise from tripping the octave-below guard | #97 |

The merge (`e4391b6`) also takes #104, #105 and #106 as they are. Two
choices differ from upstream:

- **#95 (auto-start) is left out.** The fork starts on the tuning-file list,
  then the menu, because its workflow goes through several menu entries
  (Profile Piano, Review profile, Check Piano, the tuning). `--profile` also
  already meant something else here: it loads a saved profile file
  (`--profile FILE`). So there is no `--menu`, and `--quick` preselects Quick
  Tune in the menu.
- The top-octave spectral reading (section 1) runs behind #106's octave
  guard.

Checked after the merge: the 26 Nov. sweep reads the same as before it
(guided within 0.3 c, steady within 0.9 c on every key), and the 95 Verify
note folders kept on the upright give byte-identical reports.

## How to take something from the fork

Since the fork contains upstream `main`, the whole branch merges into it
without conflict. Taking only part of it is harder: most commits build on the
ones before them. Ask for any item below and it can be carved into its own
branch on top of upstream `main`.

## What the fork adds, by area

Commits are listed in order. Short ids are the fork's.

### 1. Readings (audio)

- **Steady reading** (`93c62cb`): the live needle reads the steadiest partials
  of the strike instead of partial 1 frame by frame.
- **Top octave from the band's spectral peak** (`45f73ea`), start pitch of the
  top octave from the strike (`3188b13`).
- **Stiffness model for partial 1 in C3-B4** (`1aff326`): places partial 1
  from the fitted inharmonicity where it reads unevenly.
- Keep the reading through unsure frames and silence (`2dd06df`, `126bf91`),
  read the pitch-raise start pitch after the attack (`c3a4b18`), grey needle
  while the attack sounds (`4010ada`).
- `--max-deviation`: ignore readings too far from the target (`1bcd8b0`,
  `26aed63`).

### 2. Targets and stretch

- `--target-curve FILE`: tune to a curve read from a file (`51f0e53`).
- `--stretch register` (register-weighted octaves) and `--stretch wide` (wide
  octaves fitted from a technician's tuning) (`97a69d3`, `712ee32`), kept
  physical (`f22e8f0`), never silently falling back to Railsback (`a8f6be5`).
- Targets chosen after profiling, their source named on every screen
  (`1aa370e`, `99c3f6a`, `638df29`).

These came out of the stretch question in #96. `wide` is an experiment.

`register` is the one the workflow recommends. It does not copy PianoMeter's
algorithm, which is unknown. Its octave weights (8:4 in the bass, 4:2 in the
middle, 2:1 in the treble) were tuned to match PianoMeter Plus's curve on
this upright, rebuilt from the owner's PianoMeter readings on all 88 keys:
RMS 1.2 c, at most 4.3 c (A0). An entropy analysis in the spirit of Entropy
Piano Tuner also ranked it closest to its optimum, after PianoMeter itself.
The weights come from one piano only.

### 3. Tuning files and profiles

- **Tuning files** (`ae6a92a`, `fbebea1`, `eb4b1f6`): one file per piano with
  its A4, tolerance, stretch and stringing, picked at start.
- Profiles: one folder per tuning file, named and renamable (`9320145`),
  partial profiles marked (`1672e96`), resume a stopped profiling (`002ebf7`),
  delete from the settings (`50eb0ce`), list the ten notes farthest from their
  targets (`3fc56e5`).
- Profiling separated from tuning, with a pitch check first so a piano far off
  pitch can be profiled (`e2393c1`, `54bcb54`, `b43b7ec`).

### 4. Sessions

- Pitch-raise sessions, each note raised at most a set amount (`1a21f99`,
  `d0bd19d`).
- Touch-up threshold for Worst Notes First (`7341ae2`, `4fe5030`).
- Fix one note put out of tune by mistake, picked from a list (`1ad56b1`,
  `edd63f0`).
- Each piano's stringing, and a step per string of a bichord or trichord
  (`cc83bd5`). Unisons by needle (`742d1ff`) were later removed
  (`902b4f8`, see the workflow above).
- `--tolerance`, 2 c default (`134e9c7`); order the tuning by distance to the
  final targets (`ebe1373`).

### 5. Interface

- Settings overlay on O ("Options"), showing each setting's CLI flag
  (`556b2dd`, `e6c4365`, `2d9a639`, `db3d5e1`, `bec98ff`, `7ec17ed`).
- Input level meter beside the audio input (`f49baa2`); needle green only
  inside the tolerance (`cad33ae`); Esc back to the menu, Q quits (`4131faf`).
- Menu in workflow order (`f3c4155`, `7792859`); name line under the keyboard
  (`ebb48ab`); session kind in the title (`ee829b9`); wrapping instead of
  cutting text (`c6db60e`); configured A4 in the menu (`7a620f3`).

### 6. Verify note and Check Piano (the largest part)

After a note is tuned, **Verify note** records each string alone, then the
unison, and analyses the takes: each string's pitch against the target, the
unison's beats per partial, and touch-up advice. Built on tuning files and the
stringing above.

The analysis (`src/audio/verify.rs`) is a Rust port of
`tools/field-test/truth.py`, the field-test harness's independent reference:
when it was ported (16 Dec. 2026), it gave the same results within 0.01 c on 178 takes. On top of it: a
reading from partials 2 and up in C3-B4, and unison beats on partials 2-5.

- First version and flow: `9ffab8c` to `e9f663a`.
- Treble: read before the aftersound, at the strike in the top octave, key
  check on partial 1 (`003a0a3`, `b069274`, `31ccb04`, `d26749a`, `c55b7fc`).
- Bass below C3: read strings as the needle does, count each partial's beats,
  advise a compromise between strings (`d36dead` to `d524937`, `d33a65e`).
- Room and level: judge takes against the room, ignore a steady room sound
  (`6cbda91`, `02f9cd1`, `dd29b0b`).
- Kept reports and a history per tuning file (`07e42ad`, `f177caa`).
- Unison compromise for any two-string note, advised from 1 c apart
  (`ab4aa77`, `3c7cc03`).
- **Check Piano** (`2326853`, `9a047a6`): a verification tour, note after
  note.

### 7. Chords (experimental)

Record a chord while tuning ([C]), keep its compromise per tuning file, show
it under the needle, and take it into account in Verify note (`25cda14`,
`a440d07`, `f7e6d64`, `e508a7e`, `e28d02e`, `6321dbe`).

### 8. Diagnostics and field tools (probably not for upstream)

`examples/`: `verify_takes` (re-analyse kept takes), `entropie` and
`ecoute_accords` (an entropy-based target experiment, paused), `analyse_accord`,
`enregistre_accord`, `enregistre_piano`, `historique`. Several have French
names and messages: they were written for the fork owner's own use.

## Known rough edges

- Single piano: thresholds in Verify note (bass compromise, treble timing)
  were tuned on one upright.
- `Cargo.toml` keeps the unused `dasp` dependency, as upstream does.
- Some commit messages in December don't follow the conventional-commit
  prefix used upstream.
