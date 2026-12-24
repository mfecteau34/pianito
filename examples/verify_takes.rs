//! Run "Verify note"'s offline analysis on recorded takes, one JSON line
//! each (same fields as the field-test tool `truth.py`, to compare).
//!
//! Usage: verify_takes [--noise SILENCE.wav] <wav> <midi>@<target_hz> [...]
//!        verify_takes --report <folder> <note> <midi>@<target_hz> <strings> <tolerance>
//!          the report "Verify note" would show for a folder of takes named
//!          as `enregistre-note` names them (NOTE_silence, NOTE_corde1...,
//!          NOTE_unisson) or as pianito keeps them (NOTE_string1, NOTE_unison).
//!          With `--keep VERIFICATIONS.json` after them, the report is also
//!          kept there as its note's latest (dated from the folder's
//!          `<date>-<note>/<HHhMM>` names, as pianito keeps them).

use pianito::audio::verify::analyze_take;

fn read_mono(path: &str) -> (Vec<f32>, u32) {
    let mut r = hound::WavReader::open(path).expect("open wav");
    let spec = r.spec();
    let raw: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => r.samples::<f32>().map(|s| s.unwrap()).collect(),
        hound::SampleFormat::Int => {
            let full = (1i64 << (spec.bits_per_sample - 1)) as f32;
            r.samples::<i32>()
                .map(|s| s.unwrap() as f32 / full)
                .collect()
        }
    };
    let ch = spec.channels as usize;
    (
        raw.chunks_exact(ch)
            .map(|c| c.iter().sum::<f32>() / ch as f32)
            .collect(),
        spec.sample_rate,
    )
}

fn report(args: &[String]) {
    use pianito::tuning::verification::{Report, Take};
    let (folder, note) = (std::path::Path::new(&args[0]), &args[1]);
    let (m, t) = args[2].split_once('@').expect("midi@target");
    let (midi, target): (u8, f64) = (m.parse().unwrap(), t.parse().unwrap());
    let strings: u8 = args[3].parse().unwrap();
    let tolerance: f64 = args[4].parse().unwrap();
    let find = |names: &[String]| {
        names
            .iter()
            .map(|n| folder.join(n))
            .find(|p| p.exists())
            .map(|p| read_mono(p.to_str().unwrap()))
    };
    let silence = find(&[format!("{}_silence.wav", note)]).map(|(x, _)| x);
    let mut analyses = Vec::new();
    for take in Take::plan(strings, midi) {
        let names = match take {
            Take::String(n) => vec![take.file_name(note), format!("{}_corde{}.wav", note, n)],
            Take::Unison => vec![take.file_name(note), format!("{}_unisson.wav", note)],
        };
        let Some((x, sr)) = find(&names) else {
            continue;
        };
        analyses.push((
            take,
            pianito::audio::verify::analyze_take(&x, sr, midi, target, silence.as_deref()),
        ));
    }
    let mut r = Report::build(note, midi, target, strings, tolerance, &analyses);
    if let (Some("--keep"), Some(store)) = (args.get(5).map(String::as_str), args.get(6)) {
        let canonical = folder.canonicalize().expect("folder");
        let time = canonical
            .file_name()
            .and_then(|t| t.to_str())
            .expect("HHhMM");
        let day = canonical
            .parent()
            .and_then(|d| d.file_name())
            .and_then(|d| d.to_str())
            .map(|d| d[..10].to_string())
            .expect("YYYY-MM-DD-note");
        let at = chrono::NaiveDateTime::parse_from_str(&format!("{day} {time}"), "%Y-%m-%d %Hh%M")
            .expect("a date");
        use chrono::TimeZone;
        r.at = chrono::Local
            .from_local_datetime(&at)
            .single()
            .expect("a local time")
            .with_timezone(&chrono::Utc);
        r.recordings = Some(canonical.display().to_string());
        let path = std::path::Path::new(store);
        let mut kept = pianito::tuning::verification::Verifications::load(path);
        kept.keep(r.clone());
        kept.save(path).expect("kept");
    }
    let readings: Vec<String> = r
        .readings
        .iter()
        .map(|s| {
            format!(
                "{}:{:+.1}{}",
                s.string,
                s.cents,
                match s.source {
                    pianito::audio::verify::ValueSource::Peak => "",
                    pianito::audio::verify::ValueSource::Model => "m",
                    pianito::audio::verify::ValueSource::Upper => "u",
                    pianito::audio::verify::ValueSource::TwoPitches => "d",
                    pianito::audio::verify::ValueSource::Needle => "n",
                }
            )
        })
        .collect();
    let advice: Vec<String> = r
        .advice
        .iter()
        .map(|a| {
            format!(
                "string {} {:+.1} -> {:+.1} ({:?})",
                a.string, a.now, a.aim, a.reason
            )
        })
        .collect();
    println!(
        "{} {}  unison {}  gap {}  overtones {:?}  ok {}  advice: {}",
        folder.display(),
        readings.join(" "),
        r.unison_cents.map_or("-".into(), |c| format!("{:+.1}", c)),
        r.unison_gap.map_or("-".into(), |c| format!("{:.1}", c)),
        r.overtone_gaps,
        r.is_ok(),
        if advice.is_empty() {
            "none".into()
        } else {
            advice.join("; ")
        }
    );
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--report") {
        report(&args[1..]);
        return;
    }
    let noise = if args.first().map(String::as_str) == Some("--noise") {
        let n = read_mono(&args[1]).0;
        args.drain(..2);
        Some(n)
    } else {
        None
    };
    for pair in args.chunks(2) {
        let (m, t) = pair[1].split_once('@').expect("midi@target");
        let midi: u8 = m.parse().unwrap();
        let target: f64 = t.parse().unwrap();
        let (x, sr) = read_mono(&pair[0]);
        let started = std::time::Instant::now();
        let a = analyze_take(&x, sr, midi, target, noise.as_deref());
        let ms = started.elapsed().as_millis();
        match a {
            None => println!("{{\"path\": \"{}\", \"error\": \"no analysis\"}}", pair[0]),
            Some(a) => {
                let stats = |s: Option<pianito::audio::verify::SeriesStats>| {
                    match s {
                    None => "null".to_string(),
                    Some(s) => format!(
                        "{{\"med\": {:.2}, \"p10\": {:.2}, \"p90\": {:.2}, \"early\": {}, \"late\": {}}}",
                        s.median,
                        s.p10,
                        s.p90,
                        s.early.map_or("null".into(), |v| format!("{:.2}", v)),
                        s.late.map_or("null".into(), |v| format!("{:.2}", v))
                    ),
                }
                };
                println!(
                    "{{\"path\": \"{}\", \"ms\": {}, \"B\": {:.3e}, \"p1_cents\": {:.2}, \"p1_series\": {}, \"p1_peak_series\": {}, \"upper_series\": {}, \"gaps_c\": {:?}}}",
                    pair[0],
                    ms,
                    a.b,
                    a.p1_model_cents,
                    stats(a.model),
                    stats(a.peak),
                    stats(a.upper),
                    a.beats.map(|b| (b.gaps_cents, b.upper_gaps_cents)).unwrap_or_default()
                );
            }
        }
    }
}
