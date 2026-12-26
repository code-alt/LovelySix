//! The pass/fail measurements. Each one renders audio and compares a number with a limit.

use lovelysix_dsp::filter::{Drive, HighPass};
use lovelysix_dsp::math::{note_to_hz, Rng};
use lovelysix_dsp::matrix::{DESTS, SOURCES};
use lovelysix_dsp::osc::{Dds1Wave, Dds2Wave};
use lovelysix_dsp::params::{
    Amount3, ChorusMode, Dds2Mode, Env1Mode, FilterEnv, Lfo1Audio, Lfo1Mode, Lfo1Range, Lfo1Wave,
    Lfo2Trigger, OscSelect, SpreadSource, SuperMode, UnisonShape, VcaEnv, VoiceMode,
};
use lovelysix_dsp::seq::{SeqMode, Step};
use lovelysix_dsp::{LayerParams, NoteId, Oversampling, SynthLayer, Transport};

use crate::analysis::{alias_db, cents, correlation, db, peak, rms, thd_percent, Spectrum};
use crate::guard::heap_operations;
use crate::render::{bench_patch, chord, layer, stepped_wave, Stereo, RATE};

pub struct Outcome {
    pub name: String,
    pub detail: String,
    pub pass: bool,
}

pub fn outcome(name: impl Into<String>, pass: bool, detail: impl Into<String>) -> Outcome {
    Outcome {
        name: name.into(),
        detail: detail.into(),
        pass,
    }
}

pub type Check = fn() -> Vec<Outcome>;

/// Checks by phase, in the order they are reported.
pub const PHASE_1: &[(&str, Check)] = &[
    ("numeric health", numeric_health),
    ("alias suppression", alias_suppression),
    ("distortion", distortion),
    ("filter self-oscillation", self_oscillation),
    ("binaural image", binaural_image),
    ("clickless controls", clickless_controls),
    ("real-time safety", real_time_safety),
];

pub const BOTH: [Oversampling; 2] = [Oversampling::X4, Oversampling::X8];

/// Settings picked at random from the whole panel, including combinations nobody would choose.
pub fn random_patch(rng: &mut Rng) -> LayerParams {
    let mut p = LayerParams::default();
    fn pick<T: Copy>(rng: &mut Rng, options: &[T]) -> T {
        options[(rng.next_u32() as usize) % options.len()]
    }
    let amounts = [Amount3::Off, Amount3::Half, Amount3::Full];
    p.voice.mode = pick(
        rng,
        &[
            VoiceMode::Solo,
            VoiceMode::Legato,
            VoiceMode::Unison,
            VoiceMode::Poly1,
            VoiceMode::Poly2,
        ],
    );
    p.voice.unison = pick(
        rng,
        &[
            UnisonShape::Three,
            UnisonShape::Six,
            UnisonShape::MajorChord,
        ],
    );
    p.voice.binaural = pick(rng, &[true, false]);
    p.voice.double = pick(rng, &[true, false]);
    p.lfo1.phase = rng.unipolar();
    p.voice.drift = rng.unipolar();
    p.voice.glide = pick(rng, &[0.0, 0.0, 0.1, 2.0]);
    p.dds1.wave = pick(
        rng,
        &[
            Dds1Wave::Sine,
            Dds1Wave::Saw,
            Dds1Wave::Square,
            Dds1Wave::Triangle,
            Dds1Wave::Noise,
            Dds1Wave::Wave,
            Dds1Wave::User,
        ],
    );
    p.dds1.octave = pick(rng, &[-3, -2, -1, 0, 1, 2]);
    p.dds1.morph = 15.0 * rng.unipolar();
    p.dds1.super_mode = pick(rng, &[SuperMode::Off, SuperMode::Half, SuperMode::Full]);
    p.dds1.detune = rng.unipolar();
    p.dds2.wave = pick(
        rng,
        &[
            Dds2Wave::Sine,
            Dds2Wave::Saw,
            Dds2Wave::Square,
            Dds2Wave::Triangle,
            Dds2Wave::Noise,
            Dds2Wave::Pulse,
        ],
    );
    p.dds2.octave = pick(rng, &[None, Some(-2), Some(-1), Some(0), Some(1), Some(2)]);
    p.dds2.tune = 12.0 * rng.bipolar();
    p.dds2.mode = pick(rng, &[Dds2Mode::Norm, Dds2Mode::XFade, Dds2Mode::Sync]);
    p.dds2.width = 0.02 + 0.96 * rng.unipolar();
    p.dds_mod.cross_mod = pick(rng, &[0.0, 1.0]) * rng.unipolar();
    p.dds_mod.cross_mod_linear = pick(rng, &[true, false]);
    p.mix = rng.unipolar();
    p.vcf.cutoff_hz = 20.0 * 2f32.powf(10.0 * rng.unipolar());
    let anywhere = rng.unipolar();
    p.vcf.resonance = pick(rng, &[0.0, 1.0, anywhere]);
    p.vcf.drive = pick(rng, &[Drive::Off, Drive::One, Drive::Two]);
    p.vcf.high_pass = pick(rng, &[HighPass::Off, HighPass::Fixed, HighPass::Track]);
    p.vcf.high_pass_hz = 20.0 * 2f32.powf(8.0 * rng.unipolar());
    p.vcf.keytrack = pick(rng, &amounts);
    p.vca.env = pick(rng, &[VcaEnv::Env2, VcaEnv::Gate, VcaEnv::GateRelease]);
    p.vca.level = rng.unipolar();
    p.vca.dynamics = pick(rng, &amounts);
    p.env2.attack = 0.001 + 0.1 * rng.unipolar();
    p.env2.decay = 0.001 + 0.3 * rng.unipolar();
    p.env2.sustain = rng.unipolar();
    p.env2.release = 0.001 + 0.2 * rng.unipolar();

    let half = |rng: &mut Rng| {
        if rng.unipolar() < 0.5 {
            0.0
        } else {
            rng.unipolar()
        }
    };
    let targets = [OscSelect::Dds1, OscSelect::Both, OscSelect::Dds2];
    p.dds_mod.env1_pitch = half(rng);
    p.dds_mod.lfo1_pitch = half(rng);
    p.dds_mod.pitch_target = pick(rng, &targets);
    p.dds_mod.super_mod = half(rng);
    p.dds_mod.width_mod = half(rng);
    p.dds_mod.spread_source = pick(
        rng,
        &[SpreadSource::Lfo1, SpreadSource::Both, SpreadSource::Env1],
    );
    p.lfo1.wave = pick(
        rng,
        &[
            Lfo1Wave::Triangle,
            Lfo1Wave::Sine,
            Lfo1Wave::Saw,
            Lfo1Wave::Square,
            Lfo1Wave::Random,
            Lfo1Wave::Wave,
            Lfo1Wave::User,
        ],
    );
    p.lfo1.range = pick(rng, &[Lfo1Range::Low, Lfo1Range::Wide, Lfo1Range::Track]);
    p.lfo1.rate = rng.unipolar();
    p.lfo1.mode = pick(rng, &[Lfo1Mode::Free, Lfo1Mode::Once, Lfo1Mode::Reset]);
    p.lfo1.audio = pick(rng, &[Lfo1Audio::Off, Lfo1Audio::Dds1, Lfo1Audio::Dds2]);
    p.lfo2.hz = 0.1 + 20.0 * rng.unipolar();
    p.lfo2.delay = half(rng);
    p.lfo2.trigger = pick(
        rng,
        &[Lfo2Trigger::Wheel, Lfo2Trigger::WheelTouch, Lfo2Trigger::On],
    );
    p.lfo2.pitch = half(rng);
    p.lfo2.pitch_target = pick(rng, &targets);
    p.lfo2.vcf = half(rng);
    p.lfo2.vca = half(rng);
    p.bend.range = 24.0 * rng.unipolar();
    p.bend.target = pick(rng, &targets);
    p.bend.vcf = half(rng);
    p.vcf.env = half(rng);
    p.vcf.env_source = pick(rng, &[FilterEnv::Env1, FilterEnv::Both, FilterEnv::Env2]);
    p.vcf.lfo1 = half(rng);
    p.vcf.dds2 = half(rng);
    p.vca.lfo1 = half(rng);
    p.env1.delay = 0.05 * half(rng);
    p.env1.attack = 0.001 + 0.05 * rng.unipolar();
    p.env1.hold = 0.05 * half(rng);
    p.env1.decay = 0.001 + 0.2 * rng.unipolar();
    p.env1.sustain = rng.unipolar();
    p.env1.release = 0.001 + 0.2 * rng.unipolar();
    p.env1_mode = pick(rng, &[Env1Mode::Normal, Env1Mode::Inverted, Env1Mode::Loop]);
    p.env1_keytrack = pick(rng, &amounts);
    for _ in 0..rng.next_u32() % 12 {
        let (s, d) = (
            rng.next_u32() as usize % SOURCES,
            rng.next_u32() as usize % DESTS,
        );
        p.matrix.0[s][d] = rng.bipolar();
    }
    p.seq.on = pick(rng, &[false, false, true]);
    p.seq.mode = pick(
        rng,
        &[
            SeqMode::Up,
            SeqMode::Down,
            SeqMode::UpDown,
            SeqMode::Random,
            SeqMode::Sequence,
        ],
    );
    p.seq.range = 1 + rng.next_u32() % 4;
    p.seq.hold = pick(rng, &[true, false]);
    p.seq.tempo = 40.0 + 260.0 * rng.unipolar();
    p.seq.division = 9 + rng.next_u32() as usize % 9;
    p.seq.swing = rng.next_u32() % 5;
    p.seq.gate = rng.unipolar();
    p.fx.chorus = pick(
        rng,
        &[
            ChorusMode::Off,
            ChorusMode::One,
            ChorusMode::Two,
            ChorusMode::Both,
        ],
    );
    p.fx.delay_time = rng.unipolar();
    p.fx.delay_feedback = rng.unipolar();
    p.fx.delay_level = half(rng);
    p.fx.delay_freeze = rng.unipolar() < 0.15;
    p.sync = pick(rng, &[true, false]);
    p.volume = 1.0;
    p
}

/// Turns every controller at random.
fn fidget(s: &mut SynthLayer, rng: &mut Rng) {
    s.pitch_bend(0, rng.bipolar());
    s.mod_wheel(rng.unipolar());
    s.channel_pressure(0, rng.unipolar());
    s.slide(0, rng.unipolar());
}

fn fill_pattern(s: &SynthLayer, rng: &mut Rng) {
    s.pattern().set_length(1 + rng.next_u32() as usize % 64);
    for i in 0..64 {
        let mut step = Step::note((36 + rng.next_u32() % 48) as u8);
        step.count = rng.next_u32() as usize % 4;
        step.notes[1] = 60;
        step.notes[2] = 67;
        step.tie = rng.unipolar() < 0.3;
        step.accent = rng.unipolar() < 0.3;
        step.rest = rng.unipolar() < 0.2;
        s.pattern().set_step(i, step);
    }
}

fn numeric_health() -> Vec<Outcome> {
    const PATCHES: usize = 300;
    let mut rng = Rng::new(2026);
    let (mut bad, mut tiny, mut loudest) = (0usize, 0usize, 0.0f32);
    for i in 0..PATCHES {
        let mut s = layer(&random_patch(&mut rng), BOTH[i % 2]);
        fill_pattern(&s, &mut rng);
        let mut buf = Stereo::silence(700);
        for step in 0..12 {
            // Change the whole patch under held notes now and then.
            if step == 6 {
                s.set_params(&random_patch(&mut rng));
            }
            let id = NoteId::new(0, (12 + rng.next_u32() % 108) as u8);
            s.note_on(id, rng.unipolar());
            fidget(&mut s, &mut rng);
            s.process(&mut buf.left, &mut buf.right, &Transport::default());
            if step % 3 == 0 {
                s.note_off(id);
            }
            for x in buf.left.iter().chain(&buf.right) {
                bad += !x.is_finite() as usize;
                tiny += x.is_subnormal() as usize;
                loudest = loudest.max(x.abs());
            }
        }
    }
    vec![
        outcome(
            "no NaN or infinity",
            bad == 0,
            format!("{bad} bad samples in {PATCHES} random patches"),
        ),
        outcome(
            "no denormals",
            tiny == 0,
            format!("{tiny} denormal samples"),
        ),
        outcome(
            "bounded output",
            loudest < 8.0,
            format!("loudest sample {loudest:.2}"),
        ),
    ]
}

/// The same sounds made the naive way at 48 kHz, to show how much the engine removes.
fn naive(kind: &str, f1: f32, f2: f32) -> Vec<f32> {
    let (mut a, mut b) = (0.0f64, 0.0f64);
    (0..1usize << 16)
        .map(|_| {
            let mut inc = f1 as f64 / RATE as f64;
            let inc2 = f2 as f64 / RATE as f64;
            b += inc2;
            if kind == "fm" {
                b %= 1.0;
                inc *= 1.0 + 0.36 * 8.0 * (std::f64::consts::TAU * b).sin();
            }
            a += inc;
            if a >= 1.0 && kind == "sync" {
                b = a.fract() * f2 as f64 / f1 as f64;
            }
            a = a.rem_euclid(1.0);
            (if kind == "sync" {
                2.0 * b.fract() - 1.0
            } else {
                2.0 * a - 1.0
            }) as f32
        })
        .collect()
}

fn alias_suppression() -> Vec<Outcome> {
    const NOTE: u8 = 93;
    let f0 = note_to_hz(NOTE as f32) as f64;
    let mut out = Vec::new();

    let mut saw = bench_patch();
    saw.dds1.wave = Dds1Wave::Saw;

    let mut wave = bench_patch();
    wave.dds1.wave = Dds1Wave::Wave;
    wave.dds1.morph = 10.0;

    let mut own = bench_patch();
    own.dds1.wave = Dds1Wave::User;

    let mut sync = bench_patch();
    sync.mix = 1.0;
    sync.dds2.mode = Dds2Mode::Sync;
    sync.dds2.tune = 7.31;

    let mut sync_sine = sync;
    sync_sine.dds2.wave = Dds2Wave::Sine;

    let mut fm = bench_patch();
    fm.dds1.wave = Dds1Wave::Saw;
    fm.dds2.wave = Dds2Wave::Sine;
    fm.dds2.octave = Some(1);
    fm.dds_mod.cross_mod = 0.6;
    fm.dds_mod.cross_mod_linear = true;

    let semis = |s: f64| (f0 * 2f64.powf(s / 12.0)) as f32;
    let naive_sync = alias_db(&naive("sync", f0 as f32, semis(7.31)), RATE, f0);
    let naive_fm = alias_db(&naive("fm", f0 as f32, semis(12.0)), RATE, f0);

    for (name, patch, limits, reference) in [
        ("saw", saw, [-72.0, -80.0], None),
        ("wave slot", wave, [-75.0, -80.0], None),
        ("imported wave", own, [-75.0, -80.0], None),
        ("hard sync saw", sync, [-60.0, -75.0], Some(naive_sync)),
        ("hard sync sine", sync_sine, [-60.0, -75.0], None),
        ("linear FM", fm, [-55.0, -70.0], Some(naive_fm)),
    ] {
        for (os, limit) in BOTH.into_iter().zip(limits) {
            let x = chord(&patch, os, &[NOTE], 2.0, 0.0).skip(0.3);
            let level = alias_db(&x.left, RATE, f0);
            let versus = reference.map_or(String::new(), |r| format!(", naive 48 kHz {r:.0} dB"));
            out.push(outcome(
                format!("{name} at {:?}", os),
                level < limit && reference.is_none_or(|r| level < r - 30.0),
                format!("{level:.1} dB (limit {limit:.0}{versus})"),
            ));
        }
    }
    out
}

fn distortion() -> Vec<Outcome> {
    const NOTE: u8 = 57;
    let f0 = note_to_hz(NOTE as f32) as f64;
    let measure = |drive: Drive| {
        let mut p = bench_patch();
        p.dds1.wave = Dds1Wave::Sine;
        p.vca.level = 0.25;
        p.vcf.drive = drive;
        thd_percent(
            &chord(&p, Oversampling::X4, &[NOTE], 2.0, 0.0)
                .skip(0.3)
                .left,
            RATE,
            f0,
        )
    };
    let (off, one, two) = (
        measure(Drive::Off),
        measure(Drive::One),
        measure(Drive::Two),
    );
    vec![
        outcome(
            "clean sine THD",
            off < 0.5,
            format!("{off:.3}% (limit 0.5%)"),
        ),
        outcome(
            "drive adds distortion in order",
            one > off * 3.0 && two > one * 1.5,
            format!("off {off:.2}%, 1 {one:.1}%, 2 {two:.1}%"),
        ),
    ]
}

fn self_oscillation() -> Vec<Outcome> {
    let mut worst = 0.0f64;
    let mut levels = Vec::new();
    let mut detail = String::new();
    for note in [36u8, 48, 60, 72, 84, 96] {
        let mut p = bench_patch();
        p.vcf.resonance = 1.0;
        p.vcf.keytrack = Amount3::Full;
        p.vcf.cutoff_hz = note_to_hz(60.0);
        p.vca.dynamics = Amount3::Off;
        // Tip the ladder into oscillation with a quiet noise source, as circuit noise would.
        p.dds1.wave = Dds1Wave::Noise;
        p.mix = 0.999;
        p.dds2.octave = None;
        let x = chord(&p, Oversampling::X4, &[note], 4.0, 0.0).skip(1.2);
        let error = cents(
            Spectrum::of(&x.left, RATE).peak_hz(),
            note_to_hz(note as f32) as f64,
        );
        worst = worst.max(error.abs());
        levels.push(rms(&x.left));
        detail += &format!("{error:+.1} ");
    }
    let quietest = levels.iter().copied().fold(f64::MAX, f64::min);
    let loudest = levels.iter().copied().fold(0.0, f64::max);
    vec![
        outcome(
            "tracks the keyboard C2 to C7",
            worst < 8.0,
            format!("cents off: {detail}(limit 8)"),
        ),
        outcome(
            "even level across the keyboard",
            quietest > 0.005 && db((loudest / quietest).powi(2)) < 3.0,
            format!("RMS {quietest:.3} to {loudest:.3}"),
        ),
    ]
}

fn binaural_image() -> Vec<Outcome> {
    let mut out = Vec::new();
    let notes = [48u8, 55, 64];
    let image = |p: &LayerParams, notes: &[u8]| {
        let x = chord(p, Oversampling::X4, notes, 4.0, 0.0).skip(0.5);
        let balance = db((rms(&x.left) / rms(&x.right)).powi(2));
        (correlation(&x.left, &x.right), balance)
    };

    let mut pad = LayerParams::default();
    pad.dds1.super_mode = SuperMode::Full;
    pad.dds1.detune = 0.6;
    pad.vcf.cutoff_hz = 4_000.0;
    let (c, b) = image(&pad, &notes);
    out.push(outcome(
        "binaural Super Wave is decorrelated",
        c.abs() < 0.3,
        format!("L/R correlation {c:+.3} (limit 0.3)"),
    ));
    out.push(outcome(
        "and stays centred",
        b.abs() < 1.5,
        format!("L/R balance {b:+.2} dB"),
    ));

    let mut single = LayerParams::default();
    single.voice.drift = 1.0;
    let (c, _) = image(&single, &notes);
    out.push(outcome(
        "plain binaural saws are not mono",
        c < 0.9,
        format!("L/R correlation {c:+.3} (limit 0.9)"),
    ));

    pad.voice.binaural = false;
    pad.lfo1.phase = 0.0;
    let (c, _) = image(&pad, &notes);
    out.push(outcome(
        "binaural off, spread 0 is mono",
        c > 0.999_99,
        format!("L/R correlation {c:+.5}"),
    ));

    pad.lfo1.phase = 1.0;
    let (c, _) = image(&pad, &[48, 55]);
    out.push(outcome(
        "spread separates mono voices",
        c.abs() < 0.3,
        format!("L/R correlation {c:+.3}"),
    ));
    out
}

fn clickless_controls() -> Vec<Outcome> {
    // A low sine has nothing up high, so anything above 6 kHz is the control stepping.
    let mut p = bench_patch();
    p.dds1.wave = Dds1Wave::Sine;
    p.vca.dynamics = Amount3::Off;
    type Edit = fn(&mut LayerParams, bool);
    let edits: [(&str, Edit); 4] = [
        ("cutoff", |p, up| {
            p.vcf.cutoff_hz = if up { 12_000.0 } else { 300.0 }
        }),
        ("resonance", |p, up| {
            p.vcf.resonance = if up { 0.8 } else { 0.0 }
        }),
        ("VCA level", |p, up| {
            p.vca.level = if up { 1.0 } else { 0.1 }
        }),
        ("mix", |p, up| p.mix = if up { 0.6 } else { 0.0 }),
    ];
    let mut out = Vec::new();
    for (name, edit) in edits {
        let mut q = p;
        q.dds2.wave = Dds2Wave::Sine;
        if name == "resonance" {
            q.vcf.cutoff_hz = 800.0;
        }
        edit(&mut q, true);
        let mut s = layer(&q, Oversampling::X4);
        s.note_on(NoteId::new(0, 45), 1.0);
        let mut x = Stereo::silence((RATE * 3.0) as usize);
        for (i, (l, r)) in x
            .left
            .chunks_mut(4_800)
            .zip(x.right.chunks_mut(4_800))
            .enumerate()
        {
            edit(&mut q, i % 2 == 0);
            s.set_params(&q);
            s.process(l, r, &Transport::default());
        }
        let spectrum = Spectrum::of(&x.skip(0.2).left, RATE);
        let level = db(spectrum.band(6_000.0, 20_000.0) / spectrum.band(20.0, 6_000.0));
        // A hard jump of the same size measures around -40 dB here.
        out.push(outcome(
            format!("{name} jumps are smoothed"),
            level < -70.0,
            format!("{level:.0} dB above 6 kHz (limit -70)"),
        ));
    }
    out
}

fn real_time_safety() -> Vec<Outcome> {
    let mut rng = Rng::new(77);
    let mut operations = 0;
    for i in 0..60 {
        let mut s = layer(&random_patch(&mut rng), BOTH[i % 2]);
        let next = random_patch(&mut rng);
        fill_pattern(&s, &mut rng);
        s.set_mpe(i % 3 == 0);
        let mut buf = Stereo::silence(512);
        let mut wave = Some(stepped_wave());
        operations += heap_operations(|| {
            for n in 0..14u8 {
                s.note_on(NoteId::new(0, 40 + 3 * n), 0.8);
                fidget(&mut s, &mut rng);
                s.pitch_bend(1 + n, 0.3);
                s.process(&mut buf.left, &mut buf.right, &Transport::default());
                if n == 7 {
                    s.change_patch();
                    let new = std::mem::take(&mut wave);
                    wave = new.map(|w| s.set_user_wave(w));
                    s.set_params(&next);
                    s.sustain(true);
                }
                s.note_off(NoteId::new(0, 37 + 3 * n));
            }
            s.sustain(false);
            s.all_notes_off();
            s.process(&mut buf.left, &mut buf.right, &Transport::default());
        });
    }
    vec![outcome(
        "no heap use while playing",
        operations == 0,
        format!("{operations} heap operations across 60 patches"),
    )]
}

/// How many times faster than real time every voice runs. Informational: it depends on the PC.
pub fn speed() -> Vec<(String, f64, f32)> {
    [false, true]
        .iter()
        .flat_map(|double| BOTH.iter().map(move |os| (*double, os)))
        .map(|(double, os)| {
            let mut p = LayerParams::default();
            p.dds1.super_mode = SuperMode::Full;
            p.vcf.drive = Drive::Two;
            p.mix = 0.5;
            p.dds_mod.cross_mod = 0.3;
            p.dds_mod.lfo1_pitch = 0.2;
            p.vcf.lfo1 = 0.3;
            p.lfo1.rate = 0.5;
            p.fx.chorus = ChorusMode::Both;
            p.fx.delay_level = 0.3;
            p.voice.double = double;
            let notes = if double { 12 } else { 6 };
            let mut s = layer(&p, *os);
            for n in 0..notes {
                s.note_on(NoteId::new(0, 48 + 3 * n), 1.0);
            }
            let mut x = Stereo::silence((RATE * 5.0) as usize);
            let start = std::time::Instant::now();
            s.process(&mut x.left, &mut x.right, &Transport::default());
            let seconds = start.elapsed().as_secs_f64();
            (
                format!(
                    "{os:?}, {notes} x 2 voices, Super Wave, LFO 1 on pitch and cutoff, chorus, delay"
                ),
                5.0 / seconds,
                peak(&x.left),
            )
        })
        .collect()
}
