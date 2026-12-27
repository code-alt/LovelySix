//! Measurements for envelopes, LFOs, the matrix, the sequencer and the effects.

use lovelysix_dsp::math::note_to_hz;
use lovelysix_dsp::matrix::{Dest, Matrix, Source, DESTS, DEST_NAMES, SOURCES, SOURCE_NAMES};
use lovelysix_dsp::osc::{Dds1Wave, Dds2Wave};
use lovelysix_dsp::params::{
    Amount3, ChorusMode, Env1Mode, Lfo1Mode, Lfo1Range, Lfo1Wave, Lfo2Trigger, SuperMode,
};
use lovelysix_dsp::seq::{SeqMode, Step};
use lovelysix_dsp::{LayerParams, NoteId, Oversampling, SynthLayer, Transport};

use crate::analysis::{cents, correlation, db, peak, rms, Spectrum};
use crate::checks::{outcome, Check, Outcome};
use crate::render::{bench_patch, chord, layer, play, Stereo, RATE};

pub const PHASE_2: &[(&str, Check)] = &[
    ("envelopes", envelopes),
    ("LFO 1", lfo1),
    ("LFO 2 and performance", performance),
    ("modulation routing", routing),
    ("sequencer timing", sequencer),
    ("chorus and delay", effects),
];

const OS: Oversampling = Oversampling::X4;

/// A steady sine at C7 through a wide-open filter, so the waveform's outline is the amplifier.
fn tone() -> LayerParams {
    let mut p = bench_patch();
    p.dds1.wave = Dds1Wave::Sine;
    p.vca.dynamics = Amount3::Off;
    // Quiet enough that the amplifier's soft clipping does not bend the readings.
    p.vca.level = 0.1;
    // No vibrato when a test turns the wheel.
    p.lfo2.pitch = 0.0;
    p
}

/// Loudness over time: RMS in windows of `ms` milliseconds, one per `ms`.
fn outline(x: &[f32], ms: f32) -> Vec<f64> {
    x.chunks_exact((ms * 0.001 * RATE) as usize)
        .map(rms)
        .collect()
}

/// Mean pitch of a stretch, from its spectrum.
fn pitch(x: &[f32]) -> f64 {
    Spectrum::of(x, RATE).peak_hz()
}

fn window(x: &[f32], from: f32, to: f32) -> &[f32] {
    &x[(from * RATE) as usize..(to * RATE) as usize]
}

/// Period of a repeating outline in windows, by autocorrelation, refined between samples.
fn period(x: &[f64], low: usize, high: usize) -> f64 {
    let mean = x.iter().sum::<f64>() / x.len() as f64;
    let score = |lag: usize| -> f64 {
        let n = x.len() - high - 1;
        (0..n).map(|i| (x[i] - mean) * (x[i + lag] - mean)).sum()
    };
    let best = (low..=high)
        .max_by(|a, b| score(*a).total_cmp(&score(*b)))
        .unwrap_or(low);
    let (a, b, c) = (score(best - 1), score(best), score(best + 1));
    best as f64 + 0.5 * (a - c) / (a - 2.0 * b + c)
}

fn envelopes() -> Vec<Outcome> {
    let mut out = Vec::new();

    // ENV 2 stage times, read off the loudness.
    let mut p = tone();
    p.env2.attack = 0.1;
    p.env2.decay = 0.2;
    p.env2.sustain = 0.5;
    p.env2.release = 0.3;
    let x = chord(&p, OS, &[96], 0.6, 0.5);
    // Windows of ten whole cycles, so the readings do not ripple.
    let ms = 10_000.0 / note_to_hz(96.0);
    let e = outline(&x.left, ms);
    let first = |from: f32, test: &dyn Fn(f64) -> bool| {
        let skip = (from / ms) as usize;
        let i = e.iter().skip(skip).position(|v| test(*v)).unwrap_or(0);
        (i + skip) as f32 * ms
    };
    let top = e.iter().copied().fold(0.0, f64::max);
    let top_at = first(0.0, &|v| v == top);
    let held = rms(window(&x.left, 0.4, 0.6));
    let decayed = first(110.0, &|v| v < held * 1.01);
    let quiet = first(605.0, &|v| v < held * 0.002) - 600.0;
    let mut full = p;
    full.env2.sustain = 1.0;
    let full = rms(window(&chord(&full, OS, &[96], 0.6, 0.0).left, 0.4, 0.6));
    out.push(outcome(
        "ENV 2 attack 100 ms",
        (top_at + ms * 0.5 - 100.0).abs() < 5.0,
        format!("peak at {:.0} ms", top_at + ms * 0.5),
    ));
    out.push(outcome(
        "ENV 2 decay 200 ms to sustain 50%",
        (decayed - 270.0).abs() < 7.0 && (held / full - 0.5).abs() < 0.005,
        format!(
            "within 1% at {decayed:.0} ms (its curve gives 270), level {:.1}%",
            100.0 * held / full
        ),
    ));
    out.push(outcome(
        "ENV 2 release 300 ms",
        (270.0..=304.0).contains(&quiet),
        format!("below -54 dB after {quiet:.0} ms"),
    ));

    // ENV 1 polarity, heard as pitch: the fader gives 4 x^2 octaves.
    let mut p = tone();
    p.env1.sustain = 1.0;
    p.dds_mod.env1_pitch = 0.5;
    let up = pitch(&chord(&p, OS, &[60], 0.8, 0.0).skip(0.1).left);
    p.env1_mode = Env1Mode::Inverted;
    let down = pitch(&chord(&p, OS, &[60], 0.8, 0.0).skip(0.1).left);
    let base = note_to_hz(60.0) as f64;
    out.push(outcome(
        "ENV 1 normal and inverted",
        (cents(up, base) - 1200.0).abs() < 3.0 && (cents(down, base) + 1200.0).abs() < 3.0,
        format!(
            "{:+.0} and {:+.0} cents (wanted +1200 and -1200)",
            cents(up, base),
            cents(down, base)
        ),
    ));

    // Loop period, and its scaling with key tracking.
    let mut p = tone();
    p.env1_mode = Env1Mode::Loop;
    p.env1.attack = 0.02;
    p.env1.hold = 0.01;
    p.env1.decay = 0.07;
    p.env1.sustain = 0.0;
    p.matrix.set(Source::Env1, Dest::Level, -1.0);
    let period_ms = |p: &LayerParams, note: u8| {
        let x = chord(p, OS, &[note], 2.0, 0.0).skip(0.2);
        period(&outline(&x.left, 1.0), 30, 150)
    };
    let plain = period_ms(&p, 96);
    out.push(outcome(
        "ENV 1 loop period 100 ms",
        (plain - 100.0).abs() < 1.0,
        format!("{plain:.2} ms"),
    ));
    p.env1_keytrack = Amount3::Full;
    p.env1.decay = 0.56;
    // Three octaves up, the decay is an eighth as long: 70 ms.
    let tracked = period_ms(&p, 96);
    out.push(outcome(
        "ENV 1 key tracking",
        (tracked - 100.0).abs() < 1.0,
        format!("{tracked:.2} ms (wanted 100)"),
    ));
    out
}

/// Fader position that gives `hz` in the WIDE range.
fn wide(hz: f32) -> f32 {
    (hz / 0.05).log2() / 18.610
}

fn lfo1() -> Vec<Outcome> {
    let mut out = Vec::new();

    // Stereo phase: a tremolo whose right side lags by the fader setting.
    let mut p = tone();
    p.vca.lfo1 = 1.0;
    p.lfo1.wave = Lfo1Wave::Sine;
    p.lfo1.range = Lfo1Range::Wide;
    p.lfo1.rate = wide(5.0);
    for (phase, wanted) in [(0.0, 1.0), (0.25, 0.0), (0.5, -1.0)] {
        p.lfo1.phase = phase;
        let x = chord(&p, OS, &[96], 4.0, 0.0).skip(0.2);
        let to_f32 = |v: Vec<f64>| v.into_iter().map(|v| v as f32).collect::<Vec<_>>();
        let c = correlation(
            &to_f32(outline(&x.left, 2.0)),
            &to_f32(outline(&x.right, 2.0)),
        );
        out.push(outcome(
            format!("L/R phase {:.0} degrees", phase * 360.0),
            (c - wanted).abs() < 0.06,
            format!("tremolo correlation {c:+.3} (wanted {wanted:+.0})"),
        ));
    }

    // Audio rate: full amplitude modulation puts sidebands 6 dB down at carrier plus and minus.
    p.lfo1.phase = 0.0;
    p.lfo1.rate = wide(700.0);
    let x = chord(&p, OS, &[96], 2.0, 0.0).skip(0.3);
    let s = Spectrum::of(&x.left, RATE);
    let f = note_to_hz(96.0) as f64;
    let near = |hz: f64| s.band(hz - 12.0, hz + 12.0);
    let (low, high) = (db(near(f - 700.0) / near(f)), db(near(f + 700.0) / near(f)));
    out.push(outcome(
        "audio-rate sidebands at 700 Hz",
        (low + 6.0).abs() < 0.5 && (high + 6.0).abs() < 0.5,
        format!("{low:.2} and {high:.2} dB (theory -6.02)"),
    ));

    // Tracking: at ratio 1 the sidebands land on harmonics of the note.
    let mut p = tone();
    p.lfo1.wave = Lfo1Wave::Sine;
    p.lfo1.range = Lfo1Range::Track;
    p.lfo1.rate = 0.6;
    p.dds_mod.lfo1_pitch = 0.6;
    let mut worst = f64::MIN;
    let mut bright = f64::MAX;
    for note in [48u8, 60, 72] {
        let x = chord(&p, OS, &[note], 2.0, 0.0).skip(0.3);
        let s = Spectrum::of(&x.left, RATE);
        let f0 = note_to_hz(note as f32) as f64;
        // Exponential FM moves the mean pitch, so harmonicity is judged from the sideband grid.
        let peak = s.peak_hz();
        let grid = |k: f64| s.band(peak + k * 2.0 * f0 - 6.0, peak + k * 2.0 * f0 + 6.0);
        let on: f64 = (-3..=3).map(|k| grid(k as f64)).sum();
        let all = s.band(20.0, 20_000.0);
        worst = worst.max(db((all - on).max(0.0) / all));
        bright = bright.min(db(grid(1.0) / grid(0.0)));
    }
    out.push(outcome(
        "keyboard-tracked FM keeps its ratio",
        worst < -12.0 && bright > -40.0,
        format!("{worst:.0} dB off the ratio-2 grid, first sideband {bright:.0} dB"),
    ));

    // One-shot: a falling ramp on the level plays once and stays down.
    let mut p = tone();
    p.lfo1.wave = Lfo1Wave::Saw;
    p.lfo1.mode = Lfo1Mode::Once;
    p.lfo1.range = Lfo1Range::Wide;
    p.lfo1.rate = wide(4.0);
    p.vca.lfo1 = 1.0;
    let x = chord(&p, OS, &[96], 1.5, 0.0);
    let (start, mid, after) = (
        rms(window(&x.left, 0.01, 0.03)),
        rms(window(&x.left, 0.115, 0.135)),
        rms(window(&x.left, 0.3, 1.5)),
    );
    out.push(outcome(
        "one-shot plays a single cycle",
        (mid / start - 0.54).abs() < 0.03 && after < start * 1.0e-3,
        format!(
            "half way {:.0}%, afterwards {:.2}%",
            100.0 * mid / start,
            100.0 * after / start
        ),
    ));

    // Host sync: a quarter-note tremolo at 90 BPM repeats every 667 ms.
    let mut p = tone();
    p.vca.lfo1 = 1.0;
    p.lfo1.wave = Lfo1Wave::Sine;
    p.sync = true;
    p.lfo1.rate = 7.5 / 18.0;
    let mut s = layer(&p, OS);
    s.note_on(NoteId::new(0, 96), 1.0);
    let x = with_host(&mut s, 8.0, 90.0, 441, 0.0).skip(0.4);
    let ms = period(&outline(&x.left, 1.0), 500, 800);
    out.push(outcome(
        "locks to the host tempo",
        (ms - 666.67).abs() < 0.7,
        format!("{ms:.2} ms per quarter note at 90 BPM (wanted 666.67)"),
    ));
    out
}

/// Renders under a playing host in uneven blocks, with the song starting at `beat`.
fn with_host(s: &mut SynthLayer, seconds: f32, tempo: f64, block: usize, beat: f64) -> Stereo {
    let mut x = Stereo::silence((seconds * RATE) as usize);
    let (mut at, mut turn) = (0, 0);
    while at < x.left.len() {
        turn += 1;
        let n = (block + 37 * (turn % 3)).min(x.left.len() - at);
        let host = Transport {
            tempo: Some(tempo),
            playing: true,
            beats: Some(beat + at as f64 * tempo / 60.0 / RATE as f64),
        };
        s.process(&mut x.left[at..at + n], &mut x.right[at..at + n], &host);
        at += n;
    }
    x
}

fn performance() -> Vec<Outcome> {
    let mut out = Vec::new();
    let base = note_to_hz(72.0) as f64;
    let mut p = tone();
    p.voice.binaural = true;

    // Vibrato waits for its delay, then for the wheel.
    p.lfo2.hz = 6.0;
    p.lfo2.delay = 0.5;
    p.lfo2.vca = 1.0;
    p.lfo2.pitch = 0.0;
    p.lfo2.trigger = Lfo2Trigger::On;
    let x = chord(&p, OS, &[96], 2.0, 0.0);
    let ripple = |x: &[f32]| {
        let e = outline(x, 10.0);
        let (lo, hi) = e
            .iter()
            .fold((f64::MAX, 0.0f64), |(l, h), v| (l.min(*v), h.max(*v)));
        (hi - lo) / hi
    };
    let (before, after) = (
        ripple(window(&x.left, 0.1, 0.48)),
        ripple(window(&x.left, 1.2, 2.0)),
    );
    out.push(outcome(
        "LFO 2 fades in after its delay",
        before < 0.02 && after > 0.85,
        format!(
            "tremolo depth {:.0}% then {:.0}%",
            100.0 * before,
            100.0 * after
        ),
    ));
    p.lfo2.delay = 0.0;
    p.lfo2.trigger = Lfo2Trigger::Wheel;
    let mut s = layer(&p, OS);
    s.note_on(NoteId::new(0, 96), 1.0);
    let mut x = Stereo::silence(96_000);
    play(&mut s, &mut x, 0..48_000);
    s.mod_wheel(1.0);
    play(&mut s, &mut x, 48_000..96_000);
    let (before, after) = (
        ripple(window(&x.left, 0.1, 1.0)),
        ripple(window(&x.left, 1.1, 2.0)),
    );
    out.push(outcome(
        "mod wheel opens LFO 2",
        before < 0.02 && after > 0.85,
        format!(
            "tremolo depth {:.0}% then {:.0}%",
            100.0 * before,
            100.0 * after
        ),
    ));

    // LFO 1 has a delay of its own.
    let mut p = tone();
    p.lfo1.rate = 0.69;
    p.lfo1.delay = 0.5;
    p.vca.lfo1 = 1.0;
    let x = chord(&p, OS, &[96], 2.0, 0.0);
    let (before, after) = (
        ripple(window(&x.left, 0.1, 0.48)),
        ripple(window(&x.left, 1.2, 2.0)),
    );
    out.push(outcome(
        "LFO 1 fades in after its delay",
        before < 0.02 && after > 0.85,
        format!(
            "tremolo depth {:.0}% then {:.0}%",
            100.0 * before,
            100.0 * after
        ),
    ));

    // Bend, per-note tuning and MPE, all measured as pitch.
    let mut p = tone();
    p.bend.range = 7.0;
    let heard = |p: &LayerParams, prepare: &dyn Fn(&mut SynthLayer)| {
        let mut s = layer(p, OS);
        prepare(&mut s);
        let mut x = Stereo::silence(48_000);
        play(&mut s, &mut x, 0..48_000);
        cents(pitch(&x.skip(0.1).left), base)
    };
    let bend = heard(&p, &|s| {
        s.note_on(NoteId::new(0, 72), 1.0);
        s.pitch_bend(0, 1.0);
    });
    let mpe = heard(&p, &|s| {
        s.set_mpe(true);
        s.note_on(NoteId::new(3, 72), 1.0);
        s.pitch_bend(3, 5.0 / 48.0);
        s.pitch_bend(4, 1.0);
    });
    out.push(outcome(
        "pitch bend and MPE bend",
        (bend - 700.0).abs() < 2.0 && (mpe - 500.0).abs() < 2.0,
        format!("{bend:+.1} (wanted +700) and {mpe:+.1} cents (wanted +500)"),
    ));

    // The left half of the bender counts downwards, so the same amount lowers there and raises on
    // the right. An amount of 0.63 is an octave.
    let mut q = p;
    q.bend.range = 0.0;
    q.matrix.set(Source::BendLeft, Dest::Pitch1, 0.25f32.cbrt());
    let halves = [-1.0, 1.0].map(|to| {
        heard(&q, &|s| {
            s.note_on(NoteId::new(0, 72), 1.0);
            s.pitch_bend(0, to);
        })
    });
    q.bend.range = 7.0;
    q.matrix = Matrix::default();
    let pressed = [Lfo2Trigger::Wheel, Lfo2Trigger::On].map(|trigger| {
        q.lfo2.trigger = trigger;
        q.lfo2.pitch = 0.0;
        heard(&q, &|s| {
            s.note_on(NoteId::new(0, 72), 1.0);
            s.channel_pressure(0, 1.0);
        })
    });
    out.push(outcome(
        "bender halves and aftertouch as a bender",
        (halves[0] + 1_200.0).abs() < 2.0
            && halves[1].abs() < 2.0
            && pressed[0].abs() < 2.0
            && (pressed[1] - 700.0).abs() < 2.0,
        format!(
            "left {:+.0}, right {:+.0} (wanted -1200, 0); pressure {:+.0}, with LFO 2 ON {:+.0} cents (wanted 0, +700)",
            halves[0], halves[1], pressed[0], pressed[1]
        ),
    ));

    p.voice.mode = lovelysix_dsp::params::VoiceMode::Legato;
    p.voice.glide = 0.3;
    let mut s = layer(&p, OS);
    let mut x = Stereo::silence(48_000);
    s.note_on(NoteId::new(0, 60), 1.0);
    play(&mut s, &mut x, 0..12_000);
    s.note_on(NoteId::new(0, 72), 1.0);
    play(&mut s, &mut x, 12_000..48_000);
    // Half way through a 300 ms octave glide the pitch is six semitones up.
    let half = cents(pitch(window(&x.left, 0.4 - 0.0213, 0.4 + 0.0215)), base);
    let end = cents(pitch(window(&x.left, 0.6, 1.0)), base);
    out.push(outcome(
        "glide takes its set time",
        (half + 600.0).abs() < 60.0 && end.abs() < 2.0,
        format!("half way {half:+.0} cents, end {end:+.1}"),
    ));
    out
}

/// A patch where every destination has something to act on.
fn busy() -> LayerParams {
    let mut p = bench_patch();
    p.dds1.wave = Dds1Wave::Wave;
    p.dds1.morph = 5.0;
    p.dds1.super_mode = SuperMode::Half;
    p.dds1.detune = 0.4;
    p.dds2.wave = Dds2Wave::Pulse;
    p.dds2.tune = 7.0;
    p.dds_mod.cross_mod = 0.2;
    p.mix = 0.5;
    p.vcf.cutoff_hz = 1_200.0;
    p.vcf.resonance = 0.3;
    p.env1.decay = 0.2;
    p.lfo1.rate = 0.75;
    p.lfo1.mode = Lfo1Mode::Reset;
    p.lfo2.trigger = Lfo2Trigger::On;
    p.lfo2.pitch = 0.0;
    p.vcf.lfo1 = 0.2;
    // The slow routes move times and depths, so those need something to move too.
    p.voice.mode = lovelysix_dsp::params::VoiceMode::Solo;
    p.voice.glide = 0.03;
    p.env1.delay = 0.01;
    p.env1.attack = 0.05;
    p.env2.attack = 0.04;
    p.lfo1.phase = 0.3;
    p.lfo1.delay = 0.03;
    p.lfo2.delay = 0.03;
    p.vcf.dds2 = 0.2;
    p.env1.sustain = 0.4;
    p.env1.release = 0.1;
    p.env2.decay = 0.1;
    p.env2.sustain = 0.6;
    p.env2.release = 0.1;
    p.dds_mod.lfo1_pitch = 0.2;
    p.vcf.env = 0.3;
    p.vca.lfo1 = 0.2;
    p.lfo2.pitch = 0.3;
    p.lfo2.hz = 7.0;
    p.fx.delay_time = 0.25;
    p.fx.delay_feedback = 0.4;
    p.fx.delay_level = 0.4;
    p
}

fn routing() -> Vec<Outcome> {
    let render = |p: &LayerParams, bend: f32| {
        let mut s = layer(p, OS);
        s.mod_wheel(0.8);
        s.channel_pressure(0, 0.2);
        s.slide(0, 0.9);
        s.expression_pedal(0.7);
        s.pitch_bend(0, bend);
        s.snap_params();
        // The second note glides and starts while the envelopes and LFOs are under way.
        let mut x = Stereo::silence(16_000);
        s.note_on(NoteId::new(0, 62), 0.8);
        play(&mut s, &mut x, 0..6_000);
        s.note_on(NoteId::new(0, 74), 0.8);
        play(&mut s, &mut x, 6_000..11_000);
        s.note_off(NoteId::new(0, 74));
        s.note_off(NoteId::new(0, 62));
        play(&mut s, &mut x, 11_000..16_000);
        x
    };
    let difference = |a: &Stereo, b: &Stereo| {
        let d =
            |a: &[f32], b: &[f32]| rms(&a.iter().zip(b).map(|(a, b)| a - b).collect::<Vec<_>>());
        (d(&a.left, &b.left) + d(&a.right, &b.right)) / (rms(&a.left) + rms(&a.right))
    };
    let mut out = Vec::new();
    let plain = busy();
    let references = [-0.8, 0.8].map(|bend| render(&plain, bend));
    let same = difference(&references[1], &render(&plain, 0.8));

    let (mut dead, mut weakest) = (Vec::new(), (f64::MAX, String::new()));
    for s in 0..SOURCES {
        for d in 0..DESTS {
            let mut p = plain;
            p.matrix.0[s][d] = 0.7;
            let left = s == Source::BendLeft as usize;
            let bend = if left { -0.8 } else { 0.8 };
            let change = difference(&references[!left as usize], &render(&p, bend));
            let name = format!("{} > {}", SOURCE_NAMES[s], DEST_NAMES[d]);
            if change < 0.01 {
                dead.push(name.clone());
            }
            if change < weakest.0 {
                weakest = (change, name);
            }
        }
    }
    out.push(outcome(
        format!("all {} matrix routes work", SOURCES * DESTS),
        dead.is_empty() && same == 0.0,
        if dead.is_empty() {
            format!("weakest is {} at {:.0}%", weakest.1, 100.0 * weakest.0)
        } else {
            format!("no effect: {}", dead.join(", "))
        },
    ));

    type Edit = fn(&mut LayerParams);
    let faders: [(&str, Edit); 12] = [
        ("ENV 1 pitch", |p| p.dds_mod.env1_pitch = 0.4),
        ("LFO 1 pitch", |p| p.dds_mod.lfo1_pitch = 0.4),
        ("SWM", |p| p.dds_mod.super_mod = 0.5),
        ("PWM", |p| p.dds_mod.width_mod = 0.7),
        ("VCF ENV", |p| p.vcf.env = 0.4),
        ("VCF LFO 1", |p| p.vcf.lfo1 = 0.8),
        ("VCF DDS 2", |p| p.vcf.dds2 = 0.5),
        ("VCF key", |p| p.vcf.keytrack = Amount3::Full),
        ("VCA LFO 1", |p| p.vca.lfo1 = 0.6),
        ("LFO 2 pitch", |p| p.lfo2.pitch = 0.6),
        ("LFO 2 VCF", |p| p.lfo2.vcf = 0.6),
        ("LFO 2 VCA", |p| p.lfo2.vca = 0.6),
    ];
    let dead: Vec<&str> = faders
        .iter()
        .filter(|(_, edit)| {
            let mut p = plain;
            edit(&mut p);
            difference(&references[1], &render(&p, 0.8)) < 0.01
        })
        .map(|(name, _)| *name)
        .collect();
    out.push(outcome(
        "all 12 modulation faders work",
        dead.is_empty(),
        if dead.is_empty() {
            "each one changes the sound".to_string()
        } else {
            format!("no effect: {}", dead.join(", "))
        },
    ));

    // Amounts and signs.
    let base = note_to_hz(60.0) as f64;
    let wheel_pitch = |amount: f32| {
        let mut p = tone();
        p.matrix = Matrix::default().with(Source::Wheel, Dest::Pitch1, amount);
        let mut s = layer(&p, OS);
        s.mod_wheel(1.0);
        s.note_on(NoteId::new(0, 60), 1.0);
        let mut x = Stereo::silence(48_000);
        play(&mut s, &mut x, 0..48_000);
        cents(pitch(&x.skip(0.1).left), base)
    };
    let (up, down) = (wheel_pitch(0.5), wheel_pitch(-0.5));
    out.push(outcome(
        "matrix amounts are exact and signed",
        (up - 600.0).abs() < 2.0 && (down + 600.0).abs() < 2.0,
        format!("wheel to pitch {up:+.1} and {down:+.1} cents (wanted 600 each way)"),
    ));
    let mut p = tone();
    p.matrix.set(Source::Wheel, Dest::Pan, 1.0);
    let mut s = layer(&p, OS);
    s.mod_wheel(1.0);
    s.note_on(NoteId::new(0, 60), 1.0);
    let mut x = Stereo::silence(24_000);
    play(&mut s, &mut x, 0..24_000);
    let x = x.skip(0.1);
    out.push(outcome(
        "matrix pan reaches one side",
        rms(&x.left) < 0.01 * rms(&x.right),
        format!("L {:.4}, R {:.4}", rms(&x.left), rms(&x.right)),
    ));
    out
}

/// Samples where the signal starts after a gap. Works on the sample-to-sample change, which
/// ignores the slow recovery of the DC filter after each note.
fn onsets(x: &[f32]) -> Vec<usize> {
    let x: Vec<f32> = x.windows(2).map(|w| w[1] - w[0]).collect();
    let level = peak(&x) * 0.15;
    let mut found = Vec::new();
    let mut quiet_since = 0;
    for (i, v) in x.iter().enumerate() {
        if v.abs() > level {
            if i - quiet_since > 240 || found.is_empty() {
                found.push(i);
            }
            quiet_since = i;
        }
    }
    found
}

fn sequencer() -> Vec<Outcome> {
    let mut out = Vec::new();
    // DDS 2 restarts with every note, so each onset looks the same.
    let mut p = tone();
    p.dds2.wave = Dds2Wave::Sine;
    p.mix = 1.0;
    p.env2.attack = 0.001;
    p.env2.release = 0.005;
    p.seq.on = true;
    p.seq.external = false;
    p.seq.tempo = 137.0;
    p.seq.gate = 0.4;

    let steps = |x: &Stereo| onsets(&x.left);
    let worst = |found: &[usize], wanted: &dyn Fn(usize) -> f64| {
        found
            .iter()
            .enumerate()
            .map(|(i, t)| ((*t - found[0]) as f64 - wanted(i)).abs())
            .fold(0.0, f64::max)
    };
    let sixteenth = 60.0 / 137.0 / 4.0 * RATE as f64;
    let found = steps(&chord(&p, OS, &[72], 8.0, 0.0));
    let error = worst(&found, &|i| i as f64 * sixteenth);
    out.push(outcome(
        "internal clock at 137 BPM",
        error <= 1.5 && found.len() == 74,
        format!("{} notes, worst error {error:.2} samples", found.len()),
    ));

    p.seq.swing = 4;
    let found = steps(&chord(&p, OS, &[72], 4.0, 0.0));
    let error = worst(&found, &|i| {
        (i as f64 + if i % 2 == 1 { 1.0 / 3.0 } else { 0.0 }) * sixteenth
    });
    out.push(outcome(
        "swing",
        error <= 1.5,
        format!("worst error {error:.2} samples"),
    ));

    // Under a host the notes follow the song position whatever the block size.
    p.seq.swing = 0;
    p.seq.external = true;
    let host = |block: usize| {
        let mut s = layer(&p, OS);
        s.note_on(NoteId::new(0, 72), 1.0);
        // The song starts a third of the way into a sixteenth.
        steps(&with_host(&mut s, 4.0, 111.0, block, 7.0 / 12.0))
    };
    let (a, b) = (host(64), host(1_000));
    let sixteenth = 60.0 / 111.0 / 4.0 * RATE as f64;
    let first = a[0] as f64 - sixteenth * 2.0 / 3.0;
    let error = worst(&a, &|i| i as f64 * sixteenth);
    out.push(outcome(
        "follows the host position",
        error <= 1.5 && (0.0..=40.0).contains(&first),
        format!("worst error {error:.2} samples, first note {first:.0} samples after its beat"),
    ));
    out.push(outcome(
        "independent of block size",
        a == b,
        format!(
            "{} notes in blocks of 64, {} in blocks of 1000",
            a.len(),
            b.len()
        ),
    ));

    // A pattern: rest, tie with slide, accent, transposed by the key.
    p.seq.external = false;
    p.seq.tempo = 60.0;
    p.seq.mode = SeqMode::Sequence;
    p.seq.gate = 0.9;
    let mut s = layer(&p, OS);
    let pattern = s.pattern().clone();
    pattern.set_length(4);
    pattern.set_step(
        0,
        Step {
            tie: true,
            ..Step::note(60)
        },
    );
    pattern.set_step(1, Step::note(67));
    pattern.set_step(
        2,
        Step {
            rest: true,
            ..Step::note(64)
        },
    );
    pattern.set_step(
        3,
        Step {
            accent: true,
            ..Step::note(72)
        },
    );
    s.note_on(NoteId::new(0, 65), 1.0);
    let mut x = Stereo::silence(48_000);
    play(&mut s, &mut x, 0..48_000);
    let heard = |from: f32, to: f32, note: f32| {
        cents(pitch(window(&x.left, from, to)), note_to_hz(note) as f64).abs()
    };
    let pitches = [
        heard(0.03, 0.22, 65.0),
        heard(0.28, 0.46, 72.0),
        heard(0.78, 0.96, 77.0),
    ];
    let quiet = peak(window(&x.left, 0.52, 0.74));
    let joined = peak(window(&x.left, 0.2505, 0.254)) > 0.01;
    out.push(outcome(
        "tie, slide, rest and transpose",
        pitches.iter().all(|c| *c < 12.0) && quiet < 1.0e-3 && joined,
        format!(
            "cents off {:.1} {:.1} {:.1}, rest peak {quiet:.5}, tie {}",
            pitches[0],
            pitches[1],
            pitches[2],
            if joined { "holds" } else { "drops out" }
        ),
    ));

    // HOLD keeps going after the keys are up; switching off stops it.
    p.seq.mode = SeqMode::UpDown;
    p.seq.hold = true;
    p.seq.tempo = 120.0;
    let mut s = layer(&p, OS);
    for n in [60, 64, 67] {
        s.note_on(NoteId::new(0, n), 1.0);
        s.note_off(NoteId::new(0, n));
    }
    let mut x = Stereo::silence(96_000);
    play(&mut s, &mut x, 0..48_000);
    p.seq.on = false;
    s.set_params(&p);
    play(&mut s, &mut x, 48_000..96_000);
    let (held, stopped) = (
        rms(window(&x.left, 0.5, 1.0)),
        peak(window(&x.left, 1.1, 2.0)),
    );
    out.push(outcome(
        "hold latches, off releases",
        held > 0.005 && stopped < 1.0e-4 && s.active_voices() == 0,
        format!("held {held:.3}, after switching off {stopped:.6}"),
    ));
    out
}

fn effects() -> Vec<Outcome> {
    let mut out = Vec::new();
    let notes = [36u8, 43, 48, 52, 55, 60];

    // Everything loud into a delay with its feedback all the way up, for a minute.
    let mut loud = LayerParams::default();
    loud.dds1.super_mode = SuperMode::Full;
    loud.vca.level = 1.0;
    loud.volume = 1.0;
    loud.fx.chorus = ChorusMode::Both;
    loud.fx.delay_level = 0.5;
    loud.fx.delay_feedback = 1.0;
    loud.fx.delay_time = 0.33;
    let x = chord(&loud, OS, &notes, 20.0, 10.0);
    let highest = peak(&x.left).max(peak(&x.right));
    let bad = x.left.iter().chain(&x.right).any(|v| !v.is_finite());
    let growth = db((rms(window(&x.left, 15.0, 20.0)) / rms(window(&x.left, 5.0, 10.0))).powi(2));
    out.push(outcome(
        "full feedback stays bounded",
        !bad && highest < 6.0 && growth < 1.0,
        format!("peak {highest:.2}, {growth:+.1} dB between 10 s and 20 s"),
    ));

    loud.fx.delay_feedback = 0.6;
    let x = chord(&loud, OS, &notes, 1.0, 9.0);
    let tail = peak(window(&x.left, 9.0, 10.0));
    out.push(outcome(
        "moderate feedback dies away",
        tail < 1.0e-4,
        format!("peak {tail:.7} eight seconds after release"),
    ));

    // Freeze holds the loop and ignores new notes.
    loud.fx.chorus = ChorusMode::Off;
    loud.fx.delay_time = 0.707;
    let mut s = layer(&loud, OS);
    for n in notes {
        s.note_on(NoteId::new(0, n), 0.8);
    }
    let mut x = Stereo::silence((21.0 * RATE) as usize);
    let at = |t: f32| (t * RATE) as usize;
    play(&mut s, &mut x, 0..at(1.5));
    loud.fx.delay_freeze = true;
    s.set_params(&loud);
    play(&mut s, &mut x, at(1.5)..at(1.6));
    s.all_notes_off();
    play(&mut s, &mut x, at(1.6)..at(21.0));
    let (early, late) = (
        rms(window(&x.left, 2.0, 3.0)),
        rms(window(&x.left, 20.0, 21.0)),
    );
    let change = db((late / early).powi(2));
    out.push(outcome(
        "freeze holds its level",
        change.abs() < 0.1 && early > 0.01,
        format!("{change:+.3} dB over 18 seconds"),
    ));

    // Synced echoes land on the grid.
    let mut p = tone();
    p.vca.level = 0.5;
    p.env2.attack = 0.001;
    p.env2.decay = 0.01;
    p.env2.sustain = 0.0;
    p.fx.delay_level = 0.5;
    p.fx.delay_feedback = 0.5;
    p.sync = true;
    p.seq.external = false;
    p.seq.tempo = 100.0;
    let mut worst = 0.0f64;
    let mut lengths = Vec::new();
    for time in [0.2f32, 0.4, 0.6, 1.0] {
        p.fx.delay_time = time;
        let mut s = layer(&p, OS);
        let mut x = Stereo::silence(at(6.0));
        // Let the delay glide to its length first.
        play(&mut s, &mut x, 0..at(1.5));
        s.note_on(NoteId::new(0, 84), 1.0);
        play(&mut s, &mut x, at(1.5)..at(6.0));
        let echo = strongest_lag(&x.left[at(1.5)..], at(0.018), at(2.51));
        let beats = echo as f64 / RATE as f64 * 100.0 / 60.0;
        let nearest = lovelysix_dsp::seq::DIVISIONS
            .iter()
            .map(|d| d.1)
            .min_by(|a, b| (a - beats).abs().total_cmp(&(b - beats).abs()))
            .unwrap_or(1.0);
        worst = worst.max((beats - nearest).abs() * 60.0 / 100.0 * RATE as f64);
        lengths.push(format!("{nearest:.3}"));
    }
    out.push(outcome(
        "synced delay lands on note lengths",
        worst < 3.0,
        format!(
            "{} beats, worst error {worst:.1} samples",
            lengths.join(", ")
        ),
    ));

    // The chorus widens a mono signal and switches without clicks.
    let mut p = bench_patch();
    p.voice.binaural = false;
    p.fx.chorus = ChorusMode::One;
    let mut widths = Vec::new();
    for mode in [ChorusMode::One, ChorusMode::Two, ChorusMode::Both] {
        p.fx.chorus = mode;
        let x = chord(&p, OS, &[48, 55, 64], 3.0, 0.0).skip(0.5);
        widths.push(correlation(&x.left, &x.right));
    }
    out.push(outcome(
        "chorus widens mono in every mode",
        widths.iter().all(|c| *c < 0.9),
        format!(
            "L/R correlation {:+.2} {:+.2} {:+.2}",
            widths[0], widths[1], widths[2]
        ),
    ));

    let mut p = tone();
    type Edit = fn(&mut LayerParams, usize);
    let edits: [(&str, Edit); 3] = [
        ("chorus mode", |p, i| {
            p.fx.chorus = [
                ChorusMode::Off,
                ChorusMode::One,
                ChorusMode::Two,
                ChorusMode::Both,
            ][i % 4]
        }),
        ("delay time", |p, i| {
            p.fx.delay_level = 0.5;
            p.fx.delay_time = [0.32, 0.36][i % 2]
        }),
        ("delay level", |p, i| p.fx.delay_level = [0.0, 0.8][i % 2]),
    ];
    for (name, edit) in edits {
        edit(&mut p, 0);
        let mut s = layer(&p, OS);
        s.note_on(NoteId::new(0, 45), 1.0);
        let mut x = Stereo::silence(at(4.0));
        for i in 0..20 {
            edit(&mut p, i);
            s.set_params(&p);
            play(&mut s, &mut x, i * 9_600..(i + 1) * 9_600);
        }
        let spectrum = Spectrum::of(&x.skip(0.5).left, RATE);
        let level = db(spectrum.band(6_000.0, 20_000.0) / spectrum.band(20.0, 6_000.0));
        out.push(outcome(
            format!("{name} changes without clicks"),
            level < -65.0,
            format!("{level:.0} dB above 6 kHz (limit -65)"),
        ));
        p = tone();
    }
    out
}

/// Lag in samples, within a range, at which the signal best matches its own start.
fn strongest_lag(x: &[f32], low: usize, high: usize) -> usize {
    let n = 600;
    (low..=high)
        .max_by(|a, b| {
            let score = |lag: usize| -> f64 {
                (0..n)
                    .map(|i| x[i + 40] as f64 * x[i + 40 + lag] as f64)
                    .sum()
            };
            score(*a).total_cmp(&score(*b))
        })
        .unwrap_or(low)
}
