//! Plays every factory preset through the engine and checks that it is usable.

use lovelysix_dsp::seq::{Pattern, SeqMode, Transport};
use lovelysix_dsp::{NoteId, SynthLayer};
use lovelysix_plugin::params::{Preview, SynthParams};
use lovelysix_plugin::preset;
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

#[test]
fn every_factory_preset_plays_at_a_sensible_level() {
    let params = SynthParams::default();
    let mut failures = Vec::new();
    for preset in preset::factory() {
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
        let tail = db(rms(&l[held * 2 - 4_800..]));
        println!(
            "{:<20} peak {:6.1} dB  rms {:6.1} dB  L-R {balance:+.1} dB  corr {width:+.2}  tail {tail:.0} dB",
            preset.name,
            db(peak),
            db(body),
        );
        if !l.iter().chain(&r).all(|x| x.is_finite()) {
            failures.push(format!("{}: not finite", preset.name));
        }
        if !(-16.0..=-1.0).contains(&db(peak)) {
            failures.push(format!("{}: peak {:.1} dB", preset.name, db(peak)));
        }
        if !(-32.0..=-13.0).contains(&db(body)) {
            failures.push(format!("{}: rms {:.1} dB", preset.name, db(body)));
        }
        if balance.abs() > 3.0 {
            failures.push(format!("{}: leans {balance:+.1} dB", preset.name));
        }
        if layer.active_voices() != 0 {
            failures.push(format!("{}: still sounding 4 s after release", preset.name));
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}
