//! Plays every factory preset through the engine and checks that it is usable.

use lovelysix_dsp::seq::{Pattern, SeqMode, Transport};
use lovelysix_dsp::{NoteId, SynthLayer};
use lovelysix_plugin::params::{Preview, SynthParams};
use lovelysix_plugin::preset::{self, Preset};
use std::sync::Arc;

const RATE: f32 = 48_000.0;

fn db(x: f32) -> f32 {
    20.0 * x.max(1.0e-9).log10()
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

/// What a listener would play to try the preset out.
fn phrase(category: &str) -> &'static [u8] {
    match category {
        "Bass" => &[36],
        "Lead" => &[64],
        "Sequence" => &[48, 55, 60, 64],
        "Texture" => &[36, 43],
        _ => &[48, 55, 60, 64, 71],
    }
}

/// Holds the phrase for four seconds, lets go for another four, and returns one line of
/// measurements and whatever is wrong.
fn audition(preset: &Preset) -> (String, Vec<String>) {
    let params = SynthParams::default();
    let (values, _) = preset.values(&params);
    let engine = params.engine(&Preview(&values));
    let mut layer = SynthLayer::new(RATE, 6);
    let pattern = Arc::new(Pattern::default());
    if let Some(s) = &preset.sequence {
        s.write(&pattern);
    }
    layer.set_pattern(pattern);
    layer.set_params(&engine);
    layer.snap_params();

    // A stored sequence needs a single key.
    let notes = if engine.seq.on && engine.seq.mode == SeqMode::Sequence {
        &[60][..]
    } else {
        phrase(&preset.category)
    };
    for n in notes {
        layer.note_on(NoteId::new(0, *n), 0.85);
    }
    let held = (4.0 * RATE) as usize;
    let (mut l, mut r) = (vec![0.0; held * 2], vec![0.0; held * 2]);
    let (l1, l2) = l.split_at_mut(held);
    let (r1, r2) = r.split_at_mut(held);
    layer.process(l1, r1, &Transport::default());
    for n in notes {
        layer.note_off(NoteId::new(0, *n));
    }
    layer.process(l2, r2, &Transport::default());

    let peak = l.iter().chain(&r).fold(0.0f32, |m, x| m.max(x.abs()));
    let body = rms(&l[..held]).max(rms(&r[..held]));
    let balance = db(rms(&l[..held])) - db(rms(&r[..held]));
    // Correlation of the two ears while the notes are held.
    let (mut lr, mut ll, mut rr) = (0.0f64, 0.0f64, 0.0f64);
    for (a, b) in l[..held].iter().zip(&r[..held]) {
        lr += (a * b) as f64;
        ll += (a * a) as f64;
        rr += (b * b) as f64;
    }
    let width = lr / (ll * rr).sqrt().max(1.0e-12);
    // How fast the signal changes compared with its size: the frequency its energy centres on.
    let steps: Vec<f32> = l[..held].windows(2).map(|w| w[1] - w[0]).collect();
    let centre = rms(&steps) / rms(&l[..held]).max(1.0e-9) * RATE / std::f32::consts::TAU;
    let tail = db(rms(&l[held * 2 - 4_800..]));
    let line = format!(
        "{:<20} peak {:6.1} dB  rms {:6.1} dB  L-R {balance:+.1} dB  corr {width:+.2}  centre {centre:5.0} Hz  tail {tail:.0} dB",
        preset.name,
        db(peak),
        db(body),
    );

    let mut problems = Vec::new();
    let mut check = |ok: bool, what: String| {
        if !ok {
            problems.push(format!("{}: {what}", preset.name));
        }
    };
    check(
        l.iter().chain(&r).all(|x| x.is_finite()),
        "not finite".to_string(),
    );
    check(
        (-16.0..=-1.0).contains(&db(peak)),
        format!("peak {:.1} dB", db(peak)),
    );
    check(
        (-32.0..=-13.0).contains(&db(body)),
        format!("rms {:.1} dB", db(body)),
    );
    check(balance.abs() <= 3.0, format!("leans {balance:+.1} dB"));
    check(
        layer.active_voices() == 0,
        "still sounding 4 s after release".to_string(),
    );
    (line, problems)
}

#[test]
fn every_factory_preset_plays_at_a_sensible_level() {
    let presets = preset::factory();
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let results: Vec<_> = std::thread::scope(|scope| {
        let workers: Vec<_> = presets
            .chunks(presets.len().div_ceil(threads))
            .map(|part| scope.spawn(move || part.iter().map(audition).collect::<Vec<_>>()))
            .collect();
        workers
            .into_iter()
            .flat_map(|w| w.join().unwrap())
            .collect()
    });
    let mut failures = Vec::new();
    for (line, problems) in results {
        println!("{line}");
        failures.extend(problems);
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

/// Level in dB and centre frequency of a held phrase while a performance control is moved.
fn character(preset: &Preset, play: impl Fn(&mut SynthLayer)) -> (f32, f32) {
    let params = SynthParams::default();
    let (values, _) = preset.values(&params);
    let engine = params.engine(&Preview(&values));
    let mut layer = SynthLayer::new(RATE, 6);
    let pattern = Arc::new(Pattern::default());
    if let Some(s) = &preset.sequence {
        s.write(&pattern);
    }
    layer.set_pattern(pattern);
    layer.set_params(&engine);
    layer.snap_params();
    play(&mut layer);
    for n in phrase(&preset.category) {
        layer.note_on(NoteId::new(0, *n), 0.7);
    }
    let len = (2.0 * RATE) as usize;
    let (mut l, mut r) = (vec![0.0; len], vec![0.0; len]);
    layer.process(&mut l, &mut r, &Transport::default());
    assert!(
        l.iter().chain(&r).all(|x| x.abs() < 1.0),
        "{} clips",
        preset.name
    );
    let steps: Vec<f32> = l.windows(2).map(|w| w[1] - w[0]).collect();
    let centre = rms(&steps) / rms(&l).max(1.0e-9) * RATE / std::f32::consts::TAU;
    (db(rms(&l).max(rms(&r))), centre)
}

/// With an MPE controller, pressing and sliding should do something in every preset.
#[test]
fn every_factory_preset_answers_to_pressure_and_slide() {
    let presets = preset::factory();
    let failures: Vec<String> = std::thread::scope(|scope| {
        let workers: Vec<_> = presets
            .iter()
            .map(|p| {
                scope.spawn(move || {
                    let rest = character(p, |_| {});
                    let mut problems = Vec::new();
                    let mut check = |what, (level, centre): (f32, f32)| {
                        let tone = 12.0 * (centre / rest.1).log2();
                        let level = level - rest.0;
                        println!(
                            "{:<20} {what:<10} level {level:+5.1} dB  tone {tone:+5.1}",
                            p.name
                        );
                        if level.abs() < 0.7 && tone.abs() < 0.7 {
                            problems.push(format!("{}: {what} does next to nothing", p.name));
                        }
                    };
                    check("pressure", character(p, |s| s.channel_pressure(0, 1.0)));
                    check("slide", character(p, |s| s.slide(0, 1.0)));
                    problems
                })
            })
            .collect();
        workers
            .into_iter()
            .flat_map(|w| w.join().unwrap())
            .collect()
    });
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}
