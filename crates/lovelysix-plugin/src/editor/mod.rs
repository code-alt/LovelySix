//! The panel: one fixed layout with every control in view.

use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;

use egui_baseview::egui::{
    self, pos2, vec2, Align2, Color32, Id, Key, PointerButton, Pos2, Rect, Sense, Shape,
    StrokeKind, Ui,
};
use lovelysix_dsp::fx::{delay_division, delay_seconds, synced_delay};
use lovelysix_dsp::lfo;
use lovelysix_dsp::matrix::{DEST_NAMES, SOURCES, SOURCE_NAMES};
use lovelysix_dsp::seq::{division_at, Step, DIVISIONS, STEPS};
use lovelysix_dsp::wavetable::{self, WaveBank, WAVE_NAMES};
use nih_plug::prelude::*;

use crate::import::Job;
use crate::keyboard::Keyboard;
use crate::params::{hertz_text, seconds_text, LfoRange, Super, SynthParams, Trigger, Wave1};
use crate::preset::{self, Preset};
use crate::shared::Shared;
use crate::waves::{Library, Wave};
use crate::window::{PanelEditor, Remembered, Sizing, LARGEST, SMALLEST};

mod list;
pub mod theme;
pub mod widgets;

use list::Tab;
use theme::*;
use widgets::{lamp, plate, Kit, Readout};

pub const WIDTH: u32 = 1332;
pub const HEIGHT: u32 = 800;

/// Computer keys that play notes, from C upwards.
const KEYS: [Key; 18] = [
    Key::A,
    Key::W,
    Key::S,
    Key::E,
    Key::D,
    Key::F,
    Key::T,
    Key::G,
    Key::Y,
    Key::H,
    Key::U,
    Key::J,
    Key::K,
    Key::O,
    Key::L,
    Key::P,
    Key::Semicolon,
    Key::Quote,
];

/// Presets in a bank.
const BANK: usize = 16;

/// The on-screen keyboard, C1 to C7.
const LOWEST: u8 = 24;
const HIGHEST: u8 = 96;
const WHITE_KEYS: usize = 43;

#[derive(Default)]
enum Overlay {
    #[default]
    None,
    Browse,
    Save {
        name: String,
        /// Already on screen, so the name is no longer selected as a whole.
        shown: bool,
    },
}

/// Interface state that is not part of the sound.
pub struct Panel {
    params: Arc<SynthParams>,
    shared: Arc<Shared>,
    bank: Arc<WaveBank>,
    factory: Vec<Preset>,
    user: Vec<Preset>,
    imported: Vec<Preset>,
    /// Every waveform the player has imported.
    library: Library,
    /// Files on their way in, and how the last ones did: a text, and whether all went well.
    job: Option<Job>,
    outcome: Option<(String, bool)>,
    overlay: Overlay,
    /// Text shown in the header until a time.
    message: Option<(String, f64)>,
    /// Lowest octave of the computer keyboard.
    octave: i32,
    typed: [Option<u8>; KEYS.len()],
    pub(crate) keyboard: Keyboard,
    pub sizing: Sizing,
    /// What the list shows, and the columns it is scrolled by.
    tab: Tab,
    scroll: usize,
    /// The preset loaded last. Names alone may occur twice.
    at: usize,
    clicked: Option<u8>,
    pitch: f32,
    wheel: f32,
    pedal: f32,
    /// Columns of the matrix on show.
    pub page: usize,
    step: usize,
    meters: [f32; 2],
}

impl Panel {
    pub fn new(params: Arc<SynthParams>, shared: Arc<Shared>) -> Self {
        Self {
            params,
            shared,
            bank: WaveBank::shared(),
            factory: preset::factory(),
            user: preset::user(),
            imported: preset::imported(),
            library: Library::open(),
            job: None,
            outcome: None,
            overlay: Overlay::None,
            message: None,
            octave: 4,
            typed: [None; KEYS.len()],
            keyboard: Keyboard::default(),
            sizing: Sizing::default(),
            tab: Tab::Factory,
            scroll: 0,
            at: 0,
            clicked: None,
            pitch: 0.0,
            wheel: 0.0,
            pedal: 0.0,
            page: 0,
            step: 0,
            meters: [0.0; 2],
        }
    }

    fn note(&self, note: u8, velocity: u8) {
        let status = if velocity > 0 { 0x90 } else { 0x80 };
        self.shared.inbox.push([status, note, velocity]);
    }

    fn preset_name(&self) -> String {
        let name = self.params.preset_name.read();
        name.map(|n| n.clone()).unwrap_or_default()
    }

    fn presets(&self) -> impl Iterator<Item = &Preset> {
        self.factory.iter().chain(&self.user).chain(&self.imported)
    }

    pub fn preset_count(&self) -> usize {
        self.presets().count()
    }

    /// Which preset is loaded, if it is one of the list.
    fn position(&self) -> Option<usize> {
        let name = self.preset_name();
        let last = self.presets().nth(self.at);
        if last.is_some_and(|p| p.name == name) {
            return Some(self.at);
        }
        self.presets().position(|p| p.name == name)
    }

    /// Whether a preset plays a waveform that is not here.
    fn lacks_wave(&self, preset: &Preset) -> bool {
        let wave = preset.wave.as_ref();
        wave.is_some_and(|w| self.library.find(&w.id).is_none())
    }

    fn load(&self, preset: &Preset, setter: &ParamSetter) {
        // First of all, so the old sound is gone before its settings start to change.
        self.shared.new_patch.store(true, Relaxed);
        let wave = preset.wave.as_ref().and_then(|w| self.library.find(&w.id));
        preset.load(&self.params, wave.cloned(), setter.raw_context);
    }

    /// Loads a preset of the list. Refuses, and says so, if its waveform is missing.
    fn load_at(&mut self, index: usize, setter: &ParamSetter) -> bool {
        let Some(preset) = self.presets().nth(index) else {
            return false;
        };
        if let Some(wave) = preset.wave.as_ref().filter(|_| self.lacks_wave(preset)) {
            let text = format!(
                "{} plays the waveform \"{}\", which is not in your library. Import it first.",
                preset.name, wave.name
            );
            self.outcome = Some((text, false));
            return false;
        }
        self.load(preset, setter);
        self.at = index;
        true
    }

    /// Loads the preset `by` places further on, wrapping around and skipping silent ones.
    fn browse(&mut self, by: isize, setter: &ParamSetter) {
        let count = self.presets().count();
        let mut next = match self.position() {
            Some(i) => i,
            None if by > 0 => count.saturating_sub(1),
            None => 0,
        };
        for _ in 0..count {
            next = (next as isize + by).rem_euclid(count as isize) as usize;
            if self
                .presets()
                .nth(next)
                .is_some_and(|p| !self.lacks_wave(p))
            {
                self.load_at(next, setter);
                return;
            }
        }
    }

    /// The imported wave, if DDS 1 plays it.
    fn playing_wave(&self) -> Option<Arc<Wave>> {
        let on = self.params.dds1.wave.value() == Wave1::User;
        self.params.wave.0.chosen().filter(|_| on)
    }

    /// Puts a wave of the library into DDS 1.
    fn load_wave(&self, index: usize, setter: &ParamSetter) {
        self.params
            .wave
            .0
            .choose(self.library.waves.get(index).cloned());
        let wave = &self.params.dds1.wave;
        if wave.value() != Wave1::User {
            setter.begin_set_parameter(wave);
            setter.set_parameter(wave, Wave1::User);
            setter.end_set_parameter(wave);
        }
    }

    /// Reads the presets and waveforms again, in case files came or went.
    fn refresh(&mut self) {
        self.user = preset::user();
        self.imported = preset::imported();
        self.library = Library::open();
    }

    fn open_list(&mut self, tab: Tab) {
        self.refresh();
        self.scroll = 0;
        self.tab = tab;
        self.overlay = Overlay::Browse;
    }

    /// Takes files that were dropped on the panel and looks after those on their way in.
    fn follow_imports(&mut self, ctx: &egui::Context) {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        let paths: Vec<_> = dropped.into_iter().filter_map(|f| f.path).collect();
        if !paths.is_empty() && self.job.is_none() {
            self.job = Some(Job::files(paths));
            self.outcome = None;
            self.open_list(Tab::Imported);
        }
        if self.job.as_ref().is_some_and(Job::is_finished) {
            let report = self.job.take().and_then(Job::finish);
            if let Some(report) = report {
                self.outcome = Some((report.text(), report.is_clean()));
                let tab = match report.patches + report.waiting {
                    0 => Tab::Waves,
                    _ => Tab::Imported,
                };
                self.open_list(tab);
            }
        }
    }

    fn save(&mut self, name: &str, now: f64) {
        // A project may have brought a wave along that this computer does not have yet.
        if let Some(wave) = self.playing_wave() {
            if self.library.find(&wave.id).is_none() {
                let _ = self.library.add((*wave).clone());
            }
        }
        let result = preset::save(&Preset::capture(&self.params, name.trim()));
        let text = match result {
            Ok(_) => {
                self.user = preset::user();
                if let Ok(mut current) = self.params.preset_name.write() {
                    *current = name.trim().to_string();
                }
                "Saved in Documents, LovelySix, Presets".to_string()
            }
            Err(e) => format!("Not saved: {e}"),
        };
        self.message = Some((text, now + 5.0));
    }

    /// Opens the box that asks for a name.
    pub fn begin_save(&mut self) {
        self.overlay = Overlay::Save {
            name: self.fresh_name(),
            shown: false,
        };
    }

    /// A suggestion: the loaded preset if it is one of the user's, otherwise an unused name.
    fn fresh_name(&self) -> String {
        let current = self.preset_name();
        if self.user.iter().any(|p| p.name == current) {
            return current;
        }
        (1..)
            .map(|i| format!("My Patch {i}"))
            .find(|n| !self.user.iter().any(|p| p.name == *n))
            .unwrap_or(current)
    }
}

/// Creates the editor for a host window.
pub fn create(params: Arc<SynthParams>, shared: Arc<Shared>) -> Option<Box<dyn Editor>> {
    open(Panel::new(params, shared))
}

/// The same for a panel that has been set up already.
pub fn open(panel: Panel) -> Option<Box<dyn Editor>> {
    Some(Box::new(PanelEditor::new(panel)))
}

/// Draws one frame and handles its input.
pub fn draw(ctx: &egui::Context, setter: &ParamSetter, panel: &mut Panel) {
    panel.follow_imports(ctx);
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE.fill(CHASSIS))
        .show(ctx, |ui| {
            let mut kit = Kit {
                ui,
                setter,
                readout: None,
            };
            let params = panel.params.clone();
            let p = &*params;

            // Four rows of plates between the header and the bottom edge.
            const GAP: f32 = 5.0;
            let mut row = Row::new(8.0, 56.0, 210.0, GAP);
            lfo1(&mut kit, p, panel, row.next(239.0));
            dds_mod(&mut kit, p, row.next(262.0));
            dds1(&mut kit, p, panel, row.next(212.0));
            dds2(&mut kit, p, row.next(236.0));
            vcf(&mut kit, p, row.rest());

            let mut row = Row::new(8.0, 271.0, 210.0, GAP);
            voice(&mut kit, p, &panel.shared, row.next(286.0));
            lfo2(&mut kit, p, row.next(251.0));
            vca(&mut kit, p, row.next(148.0));
            env1(&mut kit, p, panel, row.next(234.0));
            env2(&mut kit, p, row.next(178.0));
            effects(&mut kit, p, panel, row.rest());

            let mut row = Row::new(8.0, 486.0, 206.0, GAP);
            matrix(&mut kit, p, panel, row.next(540.0));
            sequencer(&mut kit, p, panel, row.rest());

            let mut row = Row::new(8.0, 697.0, 95.0, GAP);
            keyboard(&mut kit, p, panel, row.rest());

            header(&mut kit, p, panel);
            corner(&mut kit, panel);
            let readout = kit.readout.take();
            screen(&mut kit, panel, readout);

            match std::mem::take(&mut panel.overlay) {
                Overlay::None => {}
                Overlay::Browse => list::browser(ui, setter, panel),
                Overlay::Save { name, shown } => save_box(ui, panel, name, shown),
            }
            if ui.input(|i| !i.raw.hovered_files.is_empty()) {
                landing(ui);
            }
            keyboard_input(ui, setter, panel);
        });
}

/// Shows that files held over the panel may be dropped.
fn landing(ui: &Ui) {
    let all = Rect::from_min_size(Pos2::ZERO, vec2(WIDTH as f32, HEIGHT as f32));
    let painter = ui.painter();
    painter.rect_filled(all, 0.0, Color32::from_black_alpha(170));
    painter.rect_stroke(all.shrink(10.0), 8.0, pen(2.0, CORAL), StrokeKind::Inside);
    label(
        painter,
        all.center(),
        Align2::CENTER_CENTER,
        "Drop to import waveforms and patches",
        24.0,
        INK,
    );
}

/// The corner that resizes the window. The app's window has a frame for that.
fn corner(kit: &mut Kit, panel: &mut Panel) {
    if kit.setter.raw_context.plugin_api() == PluginApi::Standalone {
        return;
    }
    let end = pos2(WIDTH as f32, HEIGHT as f32);
    let r = Rect::from_min_max(end - vec2(15.0, 15.0), end);
    let response = kit
        .ui
        .interact(r, Id::new("corner"), Sense::click_and_drag())
        .on_hover_cursor(egui::CursorIcon::ResizeNwSe);
    let lit = response.hovered() || response.dragged();
    for i in 1..=3 {
        let d = 4.0 * i as f32;
        let ends = [end - vec2(d + 1.0, 2.0), end - vec2(2.0, d + 1.0)];
        let ink = if lit { INK } else { FAINT };
        kit.painter().line_segment(ends, pen(1.0, ink));
    }

    let sizing = &mut panel.sizing;
    let zoom = sizing.zoom.get();
    let ppp = kit.ui.ctx().pixels_per_point();
    // Pointer in units the window size is given in. They do not change while the panel scales.
    let pointer = kit.ui.input(|i| i.pointer.latest_pos());
    if response.drag_started() {
        let display = ppp / zoom;
        // The drag is only recognised some pixels after the press.
        let pressed = kit.ui.input(|i| i.pointer.press_origin());
        sizing.grab = pressed.map(|p| {
            let away = (end - p) * zoom;
            (away.x, away.y, display)
        });
    }
    if let (true, Some(p), Some((x, y, display))) = (response.dragged(), pointer, sizing.grab) {
        let at = p * ppp / display;
        let across = (at.x + x) / WIDTH as f32;
        let down = (at.y + y) / HEIGHT as f32;
        let goal = across.max(down).clamp(SMALLEST, LARGEST);
        if (goal - zoom).abs() * WIDTH as f32 >= 1.0 {
            sizing.wanted = Some(goal);
        }
    }
    if response.double_clicked() {
        sizing.wanted = Some(1.0);
    }
    if response.drag_stopped() || response.double_clicked() {
        sizing.grab = None;
        let goal = sizing.wanted.unwrap_or(zoom);
        Remembered::update(|sizes| sizes.plugin = goal);
    }
    if lit {
        kit.readout = Some(Readout {
            name: "WINDOW SIZE".to_string(),
            value: format!("{:.0} %", zoom * 100.0),
        });
    }
}

/// Hands out plates from left to right.
struct Row {
    x: f32,
    y: f32,
    height: f32,
    gap: f32,
}

impl Row {
    fn new(x: f32, y: f32, height: f32, gap: f32) -> Self {
        Self { x, y, height, gap }
    }

    fn next(&mut self, width: f32) -> Rect {
        let r = Rect::from_min_size(pos2(self.x, self.y), vec2(width, self.height));
        self.x += width + self.gap;
        r
    }

    fn rest(&mut self) -> Rect {
        self.next(WIDTH as f32 - 8.0 - self.x)
    }
}

/// Cuts columns off the left of an area.
struct Columns {
    area: Rect,
    x: f32,
}

impl Columns {
    fn new(area: Rect) -> Self {
        Self {
            area,
            x: area.left(),
        }
    }

    fn next(&mut self, width: f32) -> Rect {
        let r = Rect::from_min_size(
            pos2(self.x, self.area.top()),
            vec2(width, self.area.height()),
        );
        self.x += width;
        r
    }
}

const FADER: f32 = 33.0;

fn lfo1(kit: &mut Kit, p: &SynthParams, panel: &Panel, r: Rect) {
    let mut c = Columns::new(plate(kit.painter(), r, "LFO 1", TEAL));
    let q = &p.lfo1;
    let rate = q.rate.value();
    let text = if p.seq.sync.value() {
        DIVISIONS[division_at(rate)].0.to_string()
    } else {
        match q.range.value() {
            LfoRange::Track => format!("x{:.3} OF THE NOTE", lfo::lfo1_ratio(rate)),
            range => hertz_text(lfo::lfo1_hz(range.into(), rate)),
        }
    };
    kit.slider(&q.rate, c.next(FADER), "RATE", TEAL, Some(text));
    kit.slider(&q.delay, c.next(FADER), "DELAY", TEAL, None);
    let name = if p.voice.binaural.value() {
        "LR PH"
    } else {
        "WIDTH"
    };
    kit.slider(&q.phase, c.next(FADER), name, TEAL, None);
    c.next(7.0);
    let a = c.next(62.0);
    let h = kit.switch(&q.wave, a.min, 58.0, "WAVE", TEAL);
    kit.switch(&q.audio, a.min + vec2(0.0, h + 6.0), 58.0, "TO MIX", TEAL);
    let b = c.next(58.0);
    let h = kit.switch(&q.range, b.min, 56.0, "RANGE", TEAL);
    let h2 = kit.switch(&q.mode, b.min + vec2(0.0, h + 6.0), 56.0, "MODE", TEAL);
    let level = panel.shared.lfo1.get() * 0.5 + 0.5;
    let at = pos2(b.left() + 22.0, b.top() + h + h2 + 32.0);
    lamp(kit.painter(), at, 7.0, TEAL, level);
}

fn dds_mod(kit: &mut Kit, p: &SynthParams, r: Rect) {
    let mut c = Columns::new(plate(kit.painter(), r, "DDS MODULATION", CORAL));
    let q = &p.dds_mod;
    kit.slider(&q.env1, c.next(35.0), "ENV 1", CORAL, None);
    kit.slider(&q.lfo1, c.next(35.0), "LFO 1", CORAL, None);
    kit.slider(&q.swm, c.next(35.0), "SWM", CORAL, None);
    kit.slider(&q.pwm, c.next(35.0), "PWM", CORAL, None);
    kit.slider(&q.cross, c.next(37.0), "X-MOD", CORAL, None);
    c.next(8.0);
    let a = c.next(64.0);
    let h = kit.switch(&q.target, a.min, 62.0, "PITCH TO", CORAL);
    let h2 = kit.switch(
        &q.spread,
        a.min + vec2(0.0, h + 8.0),
        62.0,
        "SWM/PWM",
        CORAL,
    );
    let button = Rect::from_min_size(a.min + vec2(0.0, h + h2 + 20.0), vec2(62.0, 19.0));
    kit.toggle(&q.linear, button, "LINEAR", CORAL);
}

fn dds1(kit: &mut Kit, p: &SynthParams, panel: &mut Panel, r: Rect) {
    let mut c = Columns::new(plate(kit.painter(), r, "DDS 1", CORAL));
    let q = &p.dds1;
    let a = c.next(62.0);
    let h = kit.switch(&q.wave, a.min, 60.0, "WAVE", CORAL);
    kit.switch(
        &q.super_mode,
        a.min + vec2(0.0, h + 6.0),
        60.0,
        "SUPER",
        CORAL,
    );
    let b = c.next(52.0);
    let h = kit.int_switch(&q.range, b.min, 48.0, "RANGE", CORAL);
    let view = Rect::from_min_max(
        b.min + vec2(0.0, h + 14.0),
        pos2(b.right() - 4.0, b.bottom() - 4.0),
    );
    if scope(kit, p, panel, view) {
        panel.open_list(Tab::Waves);
    }
    c.next(4.0);
    let morph = q.morph.value();
    let slot = (morph.round() as usize).min(WAVE_NAMES.len() - 1);
    let text = match q.wave.value() {
        Wave1::User => "For the built-in waves".to_string(),
        _ => format!("{:.2} {}", morph + 1.0, WAVE_NAMES[slot]),
    };
    kit.slider(&q.morph, c.next(35.0), "SLOT", CORAL, Some(text));
    kit.slider(&q.detune, c.next(42.0), "DETUNE", CORAL, None);
}

/// Draws one cycle of the wave DDS 1 is set to. Returns whether it was clicked.
fn scope(kit: &mut Kit, p: &SynthParams, panel: &Panel, r: Rect) -> bool {
    let q = &p.dds1;
    let user = panel.params.wave.0.chosen();
    let response = kit.ui.interact(r, Id::new("scope"), Sense::click());
    if response.hovered() {
        let value = match (q.wave.value(), &user) {
            (Wave1::User, Some(wave)) => wave.name.clone(),
            (Wave1::User, None) => "Click to choose one".to_string(),
            _ => "Click for your own".to_string(),
        };
        kit.readout = Some(Readout {
            name: "WAVEFORM".to_string(),
            value,
        });
    }
    let painter = kit.painter();
    painter.rect_filled(r, 3.0, SCREEN);
    if response.hovered() {
        painter.rect_stroke(r, 3.0, pen(1.0, CORAL), StrokeKind::Inside);
    }
    let morph = q.morph.value().clamp(0.0, 15.0);
    let slot = morph as usize;
    let value = |x: f32| -> f32 {
        let phase = (x.fract() * 4_294_967_040.0) as u32;
        match q.wave.value() {
            Wave1::Sine => wavetable::read(panel.bank.sine(), phase),
            Wave1::Saw => 2.0 * x.fract() - 1.0,
            Wave1::Square => (0.5 - x.fract()).signum(),
            Wave1::Triangle => 1.0 - 4.0 * (x.fract() - 0.5).abs(),
            Wave1::Noise => ((x * 91.7).sin() * 4_375.5).fract() * 0.9,
            Wave1::Wave => {
                let a = wavetable::read(panel.bank.table(slot, 0), phase);
                let b = wavetable::read(panel.bank.table((slot + 1).min(15), 0), phase);
                a + (b - a) * (morph - slot as f32)
            }
            Wave1::User => match &user {
                Some(wave) => wave.at(x),
                None => wavetable::read(panel.bank.sine(), phase),
            },
        }
    };
    let inner = r.shrink(4.0);
    let line = |shift: f32| -> Vec<Pos2> {
        let n = inner.width() as usize * 2;
        (0..=n)
            .map(|i| {
                let x = i as f32 / n as f32;
                let y = value(x * 0.999 + shift).clamp(-1.2, 1.2) / 1.2;
                pos2(
                    inner.left() + x * inner.width(),
                    inner.center().y - y * inner.height() * 0.5,
                )
            })
            .collect()
    };
    let painter = painter.with_clip_rect(r);
    if q.super_mode.value() != Super::Off {
        let shade = pen(1.0, mix(SCREEN, CORAL, 0.4));
        painter.add(Shape::line(line(0.10), shade));
        painter.add(Shape::line(line(0.90), shade));
    }
    painter.add(Shape::line(line(0.0), pen(1.4, CORAL)));
    response.clicked()
}

fn dds2(kit: &mut Kit, p: &SynthParams, r: Rect) {
    let mut c = Columns::new(plate(kit.painter(), r, "DDS 2", CORAL));
    let q = &p.dds2;
    let a = c.next(62.0);
    let h = kit.switch(&q.wave, a.min, 60.0, "WAVE", CORAL);
    kit.switch(&q.mode, a.min + vec2(0.0, h + 6.0), 60.0, "MODE", CORAL);
    let b = c.next(52.0);
    kit.switch(&q.range, b.min, 48.0, "RANGE", CORAL);
    c.next(4.0);
    kit.centred(&q.tune, c.next(FADER), "TUNE", CORAL);
    kit.centred(&q.width, c.next(FADER), "PW", CORAL);
    c.next(3.0);
    kit.slider(&q.mix, c.next(FADER), "MIX", CORAL, None);
    let hint = b.min + vec2(0.0, 118.0);
    for (i, text) in ["MIX runs", "from 1", "up to 2"].into_iter().enumerate() {
        let at = hint + vec2(0.0, 13.0 * i as f32);
        label(kit.painter(), at, Align2::LEFT_TOP, text, 10.0, FAINT);
    }
}

fn vcf(kit: &mut Kit, p: &SynthParams, r: Rect) {
    let mut c = Columns::new(plate(kit.painter(), r, "FILTER", AMBER));
    let q = &p.vcf;
    let a = c.next(70.0);
    let h = kit.switch(&q.hpf_mode, a.min, 66.0, "HIGH-PASS", AMBER);
    kit.switch(&q.drive, a.min + vec2(0.0, h + 8.0), 66.0, "DRIVE", AMBER);
    kit.slider(&q.hpf, c.next(FADER - 2.0), "HPF", AMBER, None);
    c.next(3.0);
    kit.slider(&q.cutoff, c.next(FADER + 1.0), "FREQ", AMBER, None);
    kit.slider(&q.resonance, c.next(FADER + 1.0), "RES", AMBER, None);
    c.next(3.0);
    kit.slider(&q.env, c.next(FADER - 2.0), "ENV", AMBER, None);
    kit.slider(&q.lfo1, c.next(FADER - 2.0), "LFO 1", AMBER, None);
    kit.slider(&q.dds2, c.next(FADER - 2.0), "DDS 2", AMBER, None);
    c.next(4.0);
    let b = c.next(58.0);
    let h = kit.switch(&q.env_source, b.min, 58.0, "ENV FROM", AMBER);
    kit.switch(&q.key, b.min + vec2(0.0, h + 8.0), 58.0, "KEY TRACK", AMBER);
}

fn voice(kit: &mut Kit, p: &SynthParams, shared: &Shared, r: Rect) {
    let mut c = Columns::new(plate(kit.painter(), r, "VOICE", IRIS));
    let q = &p.voice;
    let a = c.next(62.0);
    let h = kit.switch(&q.mode, a.min, 60.0, "MODE", IRIS);
    kit.switch(&q.unison, a.min + vec2(0.0, h + 7.0), 60.0, "UNISON", IRIS);
    let b = c.next(76.0);
    let button = |y: f32| Rect::from_min_size(b.min + vec2(0.0, y), vec2(70.0, 19.0));
    kit.toggle(&q.binaural, button(1.0), "BINAURAL", IRIS);
    let (name, text) = match (q.binaural.value(), q.double.value()) {
        (true, false) => ("12 VOICES", "6 STEREO"),
        (true, true) => ("12 VOICES", "12 STEREO"),
        (false, false) => ("24 VOICES", "12 MONO"),
        (false, true) => ("24 VOICES", "24 MONO"),
    };
    kit.toggle_reading(&q.double, button(24.0), name, IRIS, Some(text.to_string()));
    let lit = q.mpe.value() || shared.mpe.load(Relaxed);
    let detected = lit && !q.mpe.value();
    let text = detected.then(|| "ON (DETECTED)".to_string());
    if kit.toggle_lit(&q.mpe, button(47.0), "MPE", IRIS, text, lit) && lit {
        shared.mpe.store(false, Relaxed);
        shared.mpe_off.store(true, Relaxed);
    }
    let h = kit.switch(
        &q.bend_target,
        b.min + vec2(0.0, 71.0),
        68.0,
        "BEND TO",
        IRIS,
    );
    kit.switch(
        &q.quality,
        b.min + vec2(0.0, 71.0 + h + 4.0),
        68.0,
        "OVERSAMP.",
        IRIS,
    );
    kit.slider(&q.glide, c.next(FADER), "GLIDE", IRIS, None);
    kit.slider(&q.drift, c.next(FADER), "DRIFT", IRIS, None);
    kit.slider(&q.bend_range, c.next(FADER), "BEND", IRIS, None);
    kit.slider(&q.bend_vcf, c.next(FADER), "B-VCF", IRIS, None);
}

fn lfo2(kit: &mut Kit, p: &SynthParams, r: Rect) {
    let mut c = Columns::new(plate(kit.painter(), r, "LFO 2", TEAL));
    let q = &p.lfo2;
    kit.slider(&q.rate, c.next(FADER), "RATE", TEAL, None);
    kit.slider(&q.delay, c.next(35.0), "DELAY", TEAL, None);
    kit.slider(&q.pitch, c.next(FADER), "DDS", TEAL, None);
    kit.slider(&q.vcf, c.next(FADER), "VCF", TEAL, None);
    kit.slider(&q.vca, c.next(FADER), "VCA", TEAL, None);
    let a = c.next(62.0).translate(vec2(3.0, 0.0));
    let h = kit.switch(&q.trigger, a.min, 60.0, "DEPTH BY", TEAL);
    let h2 = kit.switch(
        &q.target,
        a.min + vec2(0.0, h + 8.0),
        60.0,
        "PITCH TO",
        TEAL,
    );
    if q.trigger.value() == Trigger::On {
        for (i, text) in ["ON: pressure", "bends notes"].into_iter().enumerate() {
            let at = a.min + vec2(0.0, h + h2 + 16.0 + 13.0 * i as f32);
            label(kit.painter(), at, Align2::LEFT_TOP, text, 10.0, FAINT);
        }
    }
}

fn vca(kit: &mut Kit, p: &SynthParams, r: Rect) {
    let mut c = Columns::new(plate(kit.painter(), r, "AMPLIFIER", ROSE));
    let q = &p.vca;
    kit.slider(&q.level, c.next(35.0), "LEVEL", ROSE, None);
    kit.slider(&q.lfo1, c.next(35.0), "LFO 1", ROSE, None);
    let a = c.next(62.0).translate(vec2(3.0, 0.0));
    let h = kit.switch(&q.env, a.min, 60.0, "SHAPE", ROSE);
    kit.switch(
        &q.dynamics,
        a.min + vec2(0.0, h + 8.0),
        60.0,
        "DYNAMICS",
        ROSE,
    );
}

const ENV_FADER: f32 = 27.0;

fn env1(kit: &mut Kit, p: &SynthParams, panel: &Panel, r: Rect) {
    let mut c = Columns::new(plate(kit.painter(), r, "ENV 1", ROSE));
    let q = &p.env1;
    kit.slider(&q.delay, c.next(ENV_FADER), "DLY", ROSE, None);
    kit.slider(&q.attack, c.next(ENV_FADER), "A", ROSE, None);
    kit.slider(&q.hold, c.next(ENV_FADER), "H", ROSE, None);
    kit.slider(&q.decay, c.next(ENV_FADER), "D", ROSE, None);
    kit.slider(&q.sustain, c.next(ENV_FADER), "S", ROSE, None);
    kit.slider(&q.release, c.next(ENV_FADER), "R", ROSE, None);
    let a = c.next(56.0).translate(vec2(3.0, 0.0));
    let h = kit.switch(&q.mode, a.min, 54.0, "MODE", ROSE);
    kit.switch(&q.key, a.min + vec2(0.0, h + 8.0), 54.0, "KEY TRK", ROSE);
    let at = pos2(a.left() + 22.0, a.bottom() - 22.0);
    lamp(kit.painter(), at, 7.0, ROSE, panel.shared.env1.get());
}

fn env2(kit: &mut Kit, p: &SynthParams, r: Rect) {
    let mut c = Columns::new(plate(kit.painter(), r, "ENV 2", ROSE));
    let q = &p.env2;
    kit.slider(&q.delay, c.next(ENV_FADER), "DLY", ROSE, None);
    kit.slider(&q.attack, c.next(ENV_FADER), "A", ROSE, None);
    kit.slider(&q.hold, c.next(ENV_FADER), "H", ROSE, None);
    kit.slider(&q.decay, c.next(ENV_FADER), "D", ROSE, None);
    kit.slider(&q.sustain, c.next(ENV_FADER), "S", ROSE, None);
    kit.slider(&q.release, c.next(ENV_FADER), "R", ROSE, None);
}

fn effects(kit: &mut Kit, p: &SynthParams, panel: &Panel, r: Rect) {
    let mut c = Columns::new(plate(kit.painter(), r, "EFFECTS", IRIS));
    let q = &p.fx;
    let a = c.next(62.0);
    let h = kit.switch(&q.chorus, a.min, 58.0, "CHORUS", IRIS);
    let button = Rect::from_min_size(a.min + vec2(0.0, h + 16.0), vec2(56.0, 20.0));
    kit.toggle(&q.freeze, button, "FREEZE", IRIS);
    let time = q.time.value();
    let text = if p.seq.sync.value() {
        let (name, beats) = DIVISIONS[delay_division(time)];
        let tempo = panel.shared.tempo.get().max(20.0) as f64;
        format!("{name} ({})", seconds_text(synced_delay(beats, tempo)))
    } else {
        seconds_text(delay_seconds(time))
    };
    kit.slider(&q.time, c.next(FADER), "TIME", IRIS, Some(text));
    kit.slider(&q.feedback, c.next(39.0), "FEEDB", IRIS, None);
    kit.slider(&q.level, c.next(35.0), "LEVEL", IRIS, None);
}

/// The matrix has more columns than fit, so they are on pages: title, first column, colour of each.
const PAGES: [(&str, &str, &[Color32]); 3] = [
    (
        "SOUND",
        "PITCH, WAVES, FILTER AND LEVEL",
        &[
            CORAL, CORAL, CORAL, CORAL, CORAL, CORAL, CORAL, AMBER, AMBER, ROSE, ROSE, TEAL,
        ],
    ),
    (
        "ENVELOPES",
        "ENVELOPE TIMES, SUSTAIN AND GLIDE",
        &[
            ROSE, ROSE, ROSE, ROSE, ROSE, AMBER, AMBER, AMBER, AMBER, IRIS,
        ],
    ),
    (
        "DEPTHS",
        "MODULATION DEPTHS, LFOS AND DELAY",
        &[
            CORAL, AMBER, AMBER, AMBER, ROSE, TEAL, TEAL, TEAL, TEAL, IRIS, IRIS, IRIS,
        ],
    ),
];

fn matrix(kit: &mut Kit, p: &SynthParams, panel: &mut Panel, r: Rect) {
    let area = plate(kit.painter(), r, "MODULATION MATRIX", TEAL);
    let mut first = 0;
    let mut shown = 0..0;
    for (i, (name, hint, colors)) in PAGES.iter().enumerate() {
        let columns = first..first + colors.len();
        first = columns.end;
        let at = pos2(
            area.right() - 84.0 * (PAGES.len() - i) as f32 + 4.0,
            r.top() + 4.0,
        );
        let tab = Rect::from_min_size(at, vec2(80.0, 16.0));
        if kit.push(tab, name, TEAL, panel.page == i, hint) {
            panel.page = i;
        }
        // A light on pages that are in use, so nothing works out of sight.
        let used = p
            .matrix
            .cells
            .iter()
            .any(|row| row[columns.clone()].iter().any(|c| c.value() != 0.0));
        if used {
            let at = pos2(tab.right() - 7.0, tab.center().y);
            kit.painter().circle_filled(at, 2.0, AMBER);
        }
        if panel.page == i {
            shown = columns;
        }
    }
    let colors = PAGES[panel.page].2;
    let left = area.left() + 44.0;
    let top = area.top() + 14.0;
    let w = (area.right() - left) / shown.len() as f32;
    let h = (area.bottom() + 2.0 - top) / SOURCES as f32;
    for (i, name) in DEST_NAMES[shown.clone()].iter().enumerate() {
        let at = pos2(left + w * (i as f32 + 0.5), area.top() - 1.0);
        label(kit.painter(), at, Align2::CENTER_TOP, name, 10.0, INK);
    }
    for s in 0..SOURCES {
        let y = top + h * s as f32;
        let at = pos2(area.left(), y + h * 0.5);
        label(
            kit.painter(),
            at,
            Align2::LEFT_CENTER,
            SOURCE_NAMES[s],
            10.5,
            INK,
        );
        for (i, cell) in p.matrix.cells[s][shown.clone()].iter().enumerate() {
            let at = Rect::from_min_size(pos2(left + w * i as f32, y), vec2(w, h));
            kit.cell(cell, at, colors[i]);
        }
    }
}

const NOTE_NAMES: [&str; 12] = [
    "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
];

fn note_name(note: u8) -> String {
    format!("{}{}", NOTE_NAMES[note as usize % 12], note as i32 / 12 - 1)
}

fn sequencer(kit: &mut Kit, p: &SynthParams, panel: &mut Panel, r: Rect) {
    let mut c = Columns::new(plate(kit.painter(), r, "SEQUENCER AND ARPEGGIATOR", IRIS));
    let q = &p.seq;
    let a = c.next(66.0);
    let button =
        |i: usize| Rect::from_min_size(a.min + vec2(0.0, 2.0 + 27.0 * i as f32), vec2(60.0, 20.0));
    kit.toggle(&q.on, button(0), "ON", IRIS);
    kit.toggle(&q.hold, button(1), "HOLD", IRIS);
    kit.toggle(&q.external, button(2), "HOST", IRIS);
    kit.toggle(&q.sync, button(3), "SYNC", IRIS);
    for (i, text) in ["SYNC ties", "LFO 1 and", "delay time", "to the clock"]
        .iter()
        .enumerate()
    {
        let at = a.min + vec2(0.0, 113.0 + 13.0 * i as f32);
        label(kit.painter(), at, Align2::LEFT_TOP, text, 10.0, FAINT);
    }
    let b = c.next(58.0);
    let h = kit.switch(&q.mode, b.min, 54.0, "MODE", IRIS);
    kit.int_switch(&q.range, b.min + vec2(0.0, h + 6.0), 54.0, "OCTAVES", IRIS);
    let tempo = panel.shared.tempo.get();
    let text = (tempo > 0.0 && q.external.value()).then(|| format!("{tempo:.1} BPM IN USE"));
    kit.slider(&q.tempo, c.next(38.0), "TEMPO", IRIS, text);
    kit.slider(&q.division, c.next(35.0), "STEP", IRIS, None);
    kit.slider(&q.swing, c.next(39.0), "SWING", IRIS, None);
    kit.slider(&q.gate, c.next(35.0), "GATE", IRIS, None);
    c.next(8.0);
    let grid = Rect::from_min_max(pos2(c.x, r.top() + 8.0), r.max - vec2(8.0, 6.0));
    steps(kit, p, panel, grid);
}

fn steps(kit: &mut Kit, p: &SynthParams, panel: &mut Panel, area: Rect) {
    let pattern = &p.sequence.0;
    let recording = pattern.is_recording();
    if recording {
        panel.step = pattern.cursor();
    }
    let length = pattern.length();
    let playing = pattern.playing();
    let (w, h) = (area.width() / 16.0, (area.height() - 27.0) / 4.0);
    for i in 0..STEPS {
        let min = area.min + vec2(w * (i % 16) as f32, h * (i / 16) as f32);
        let cell = Rect::from_min_size(min, vec2(w, h)).shrink(1.5);
        let id = Id::new(("step", i));
        let response = kit.ui.interact(cell, id, Sense::click_and_drag());
        let mut step = pattern.step(i);
        if response.is_pointer_button_down_on() || response.clicked() {
            panel.step = i;
            pattern.set_cursor(i);
        }

        // Dragging or the wheel moves the whole chord by semitones.
        let mut by = 0;
        if response.dragged_by(PointerButton::Primary) {
            // Read before `data_mut`, which holds the lock that `drag_delta` needs.
            let delta = response.drag_delta().y / 6.0;
            let moved = kit.ui.data_mut(|d| {
                let left: &mut f32 = d.get_temp_mut_or(id, 0.0);
                *left -= delta;
                let whole = left.trunc();
                *left -= whole;
                whole
            });
            by = moved as i32;
        } else if response.hovered() {
            let scroll = kit.ui.input(|i| i.raw_scroll_delta.y);
            by = if scroll == 0.0 {
                0
            } else {
                scroll.signum() as i32
            };
        }
        if by != 0 {
            if step.count == 0 {
                step = Step::note(60);
            }
            for n in &mut step.notes[..step.count] {
                *n = (*n as i32 + by).clamp(0, 127) as u8;
            }
            pattern.set_step(i, step);
        }
        if response.secondary_clicked() {
            step = Step::default();
            pattern.set_step(i, step);
        }
        if response.hovered() || response.dragged() {
            let notes: Vec<String> = step.notes[..step.count]
                .iter()
                .map(|n| note_name(*n))
                .collect();
            let value = match (step.rest, step.count) {
                (true, _) => "REST".to_string(),
                (_, 0) => "EMPTY. DRAG TO SET A NOTE".to_string(),
                _ => notes.join(" "),
            };
            kit.readout = Some(Readout {
                name: format!("STEP {}", i + 1),
                value,
            });
        }

        let painter = kit.painter();
        let inside = i < length;
        let filled = step.count > 0 && !step.rest;
        let mut face = if (i / 4) % 2 == 0 {
            SLOT
        } else {
            mix(SLOT, PLATE_EDGE, 0.3)
        };
        if filled {
            face = mix(face, IRIS, if step.accent { 0.55 } else { 0.3 });
        }
        if !inside {
            face = mix(face, PLATE, 0.75);
        }
        painter.rect_filled(cell, 3.0, face);
        if filled && step.tie {
            let y = cell.bottom() - 3.0;
            let x = cell.left() + 4.0..=cell.right() + 3.0;
            painter.hline(x, y, pen(2.0, if inside { AMBER } else { TICK }));
        }
        let ink = if inside { INK } else { FAINT };
        if step.rest {
            label(
                painter,
                cell.center(),
                Align2::CENTER_CENTER,
                "REST",
                9.5,
                FAINT,
            );
        } else if step.count > 0 {
            let name = note_name(step.notes[0]);
            let lift = if step.count > 1 { 6.0 } else { 0.0 };
            let at = cell.center() - vec2(0.0, lift);
            label(painter, at, Align2::CENTER_CENTER, &name, 11.0, ink);
            if step.count > 1 {
                let more = format!("+{}", step.count - 1);
                let at = cell.center() + vec2(0.0, 6.0);
                label(painter, at, Align2::CENTER_CENTER, &more, 10.0, ink);
            }
        }
        if playing == Some(i) {
            painter.rect_stroke(cell, 3.0, pen(2.0, AMBER), StrokeKind::Inside);
        } else if panel.step == i {
            let color = if recording { CORAL } else { CAP };
            painter.rect_stroke(cell, 3.0, pen(1.5, color), StrokeKind::Inside);
        }
    }

    // Buttons that act on the selected step.
    let i = panel.step;
    let mut step = pattern.step(i);
    let bw = area.width() / 6.0;
    let place = |n: usize| {
        let min = pos2(area.left() + bw * n as f32 + 1.5, area.bottom() - 20.0);
        Rect::from_min_size(min, vec2(bw - 5.0, 19.0))
    };
    let hint = "PLAY NOTES OR CHORDS TO FILL THE STEPS";
    if kit.push(place(0), "RECORD", CORAL, recording, hint) {
        pattern.set_recording(!recording);
        pattern.set_cursor(i);
    }
    let hint = "HOLD THE SELECTED STEP INTO THE NEXT";
    if kit.push(place(1), "TIE", AMBER, step.tie, hint) {
        step.tie = !step.tie;
        pattern.set_step(i, step);
    }
    if kit.push(
        place(2),
        "ACCENT",
        IRIS,
        step.accent,
        "PLAY THE SELECTED STEP LOUDER",
    ) {
        step.accent = !step.accent;
        pattern.set_step(i, step);
    }
    if kit.push(
        place(3),
        "REST",
        IRIS,
        step.rest,
        "MAKE THE SELECTED STEP SILENT",
    ) {
        step.rest = !step.rest;
        pattern.set_step(i, step);
    }
    if kit.push(
        place(4),
        "LAST",
        IRIS,
        length == i + 1,
        "END THE PATTERN AT THE SELECTED STEP",
    ) {
        pattern.set_length(i + 1);
    }
    if kit.push(place(5), "CLEAR", IRIS, false, "ERASE THE WHOLE PATTERN") {
        pattern.clear();
        panel.step = 0;
    }
}

/// Position of a key on the keyboard: its white key index, and whether it is black.
fn key_place(note: u8) -> (usize, bool) {
    let n = (note - LOWEST) as usize;
    const WHITE: [usize; 12] = [0, 0, 1, 1, 2, 3, 3, 4, 4, 5, 5, 6];
    let black = [1, 3, 6, 8, 10].contains(&(n % 12));
    (n / 12 * 7 + WHITE[n % 12], black)
}

fn keyboard(kit: &mut Kit, p: &SynthParams, panel: &mut Panel, r: Rect) {
    let painter = kit.painter().clone();
    painter.rect_filled(r, 5.0, PLATE);
    painter.rect_stroke(r, 5.0, pen(1.0, PLATE_EDGE), StrokeKind::Inside);
    let area = r.shrink2(vec2(8.0, 6.0));

    // Wheels and the expression pedal. The pitch wheel springs back.
    let strips = [
        ("PITCH", "WHEEL"),
        ("MOD", "WHEEL"),
        ("PEDAL", "EXPRESSION"),
    ];
    for (i, (name, kind)) in strips.into_iter().enumerate() {
        let slot = Rect::from_min_size(
            area.min + vec2(4.0 + 38.0 * i as f32, 1.0),
            vec2(26.0, area.height() - 16.0),
        );
        let response = kit
            .ui
            .interact(slot, Id::new(("wheel", i)), Sense::click_and_drag());
        let value = match i {
            0 => &mut panel.pitch,
            1 => &mut panel.wheel,
            _ => &mut panel.pedal,
        };
        let before = *value;
        if response.dragged() {
            let step = -response.drag_delta().y / slot.height();
            *value = if i == 0 {
                (*value + 2.0 * step).clamp(-1.0, 1.0)
            } else {
                (*value + step).clamp(0.0, 1.0)
            };
        } else if i == 0 {
            *value = 0.0;
        }
        if response.double_clicked() {
            *value = 0.0;
        }
        let value = *value;
        if value != before {
            let message = if i == 0 {
                let raw = (value * 8_191.0 + 8_192.0).round().clamp(0.0, 16_383.0) as u16;
                [0xE0, (raw & 127) as u8, (raw >> 7) as u8]
            } else {
                [0xB0, [0, 1, 11][i], (value * 127.0).round() as u8]
            };
            panel.shared.inbox.push(message);
        }
        if response.hovered() || response.dragged() {
            kit.readout = Some(Readout {
                name: format!("{name} {kind}"),
                value: format!("{:.0}%", value * 100.0),
            });
        }
        painter.rect_filled(slot, 5.0, SLOT);
        let place = if i == 0 { value * 0.5 + 0.5 } else { value };
        let y = slot.bottom() - 8.0 - place * (slot.height() - 16.0);
        for k in -3..=3 {
            let line = y + k as f32 * 8.0;
            if slot.shrink(3.0).y_range().contains(line) {
                let shade = 1.0 - (k as f32).abs() / 4.0;
                let stroke = pen(1.5, mix(SLOT, PLATE_EDGE, 0.5 + shade));
                painter.hline(slot.x_range().shrink(3.0), line, stroke);
            }
        }
        painter.hline(
            slot.x_range().shrink(3.0),
            y,
            pen(3.0, [IRIS, TEAL, AMBER][i]),
        );
        let at = pos2(slot.center().x, area.bottom() + 1.0);
        label(&painter, at, Align2::CENTER_BOTTOM, name, 10.5, INK);
    }

    // Volume and meters on the right.
    let out = Rect::from_min_max(
        pos2(area.right() - 74.0, area.top() - 2.0),
        area.max + vec2(0.0, 2.0),
    );
    kit.slider(
        &p.voice.volume,
        Rect::from_min_size(out.min, vec2(44.0, out.height())),
        "VOLUME",
        ROSE,
        None,
    );
    for (i, name) in ["L", "R"].into_iter().enumerate() {
        let now = panel.shared.peak[i].take();
        panel.meters[i] = now.max(panel.meters[i] * 0.93);
        let slot = Rect::from_min_size(
            pos2(out.left() + 49.0 + 13.0 * i as f32, out.top() + 5.0),
            vec2(8.0, out.height() - 22.0),
        );
        painter.rect_filled(slot, 2.0, SLOT);
        // From -48 dB at the bottom to 0 dB at the top.
        let level = 1.0 + 20.0 * panel.meters[i].max(1.0e-6).log10() / 48.0;
        let top = slot.bottom() - level.clamp(0.0, 1.0) * slot.height();
        let color = if panel.meters[i] >= 1.0 { CORAL } else { TEAL };
        let bar = Rect::from_min_max(pos2(slot.left(), top), slot.max);
        painter.rect_filled(bar, 2.0, color);
        let at = pos2(slot.center().x, out.bottom());
        label(&painter, at, Align2::CENTER_BOTTOM, name, 10.5, INK);
    }

    // The keys.
    let keys = Rect::from_min_max(
        pos2(area.left() + 124.0, area.top()),
        pos2(out.left() - 8.0, area.bottom()),
    );
    let w = keys.width() / WHITE_KEYS as f32;
    let rect_of = |note: u8| {
        let (white, black) = key_place(note);
        let x = keys.left() + w * white as f32;
        if black {
            Rect::from_min_size(
                pos2(x + w * 0.7, keys.top()),
                vec2(w * 0.6, keys.height() * 0.6),
            )
        } else {
            Rect::from_min_size(pos2(x, keys.top()), vec2(w, keys.height()))
        }
    };
    let response = kit
        .ui
        .interact(keys, Id::new("keys"), Sense::click_and_drag());
    let pressed = response
        .is_pointer_button_down_on()
        .then(|| response.interact_pointer_pos())
        .flatten();
    let hit = pressed.and_then(|at| {
        let on = |black: bool| {
            (LOWEST..=HIGHEST).find(|n| key_place(*n).1 == black && rect_of(*n).contains(at))
        };
        on(true).or_else(|| on(false))
    });
    if hit != panel.clicked {
        if let Some(old) = panel.clicked.take() {
            panel.note(old, 0);
        }
        if let (Some(note), Some(at)) = (hit, pressed) {
            // Lower on the key plays harder.
            let r = rect_of(note);
            let force = ((at.y - r.top()) / r.height()).clamp(0.0, 1.0);
            panel.note(note, (45.0 + 82.0 * force) as u8);
        }
        panel.clicked = hit;
    }
    for black in [false, true] {
        for note in LOWEST..=HIGHEST {
            if key_place(note).1 != black {
                continue;
            }
            let r = rect_of(note);
            let down = panel.shared.key(note);
            if black {
                let face = if down {
                    TEAL
                } else {
                    Color32::from_rgb(34, 29, 42)
                };
                painter.rect_filled(r, 2.0, face);
                painter.rect_stroke(r, 2.0, pen(1.0, CHASSIS), StrokeKind::Outside);
            } else {
                let face = if down { mix(CAP, TEAL, 0.75) } else { CAP };
                let r = Rect::from_min_max(r.min, r.max - vec2(1.0, 0.0));
                painter.rect_filled(r, 2.0, face);
                if note % 12 == 0 {
                    let name = note_name(note);
                    let at = pos2(r.center().x, r.bottom() - 2.0);
                    label(&painter, at, Align2::CENTER_BOTTOM, &name, 10.5, CHASSIS);
                }
            }
        }
    }
}

fn header(kit: &mut Kit, p: &SynthParams, panel: &mut Panel) {
    let painter = kit.painter().clone();
    // The mark: six voices, left and right.
    for i in 0..6 {
        let at = pos2(20.0 + 9.0 * (i % 2) as f32, 19.0 + 9.0 * (i / 2) as f32);
        painter.circle_filled(at, 3.0, [CORAL, IRIS][i % 2]);
    }
    spaced(
        &painter,
        pos2(42.0, 28.0),
        Align2::LEFT_CENTER,
        "LovelySix",
        27.0,
        0.8,
        INK,
    );

    let button = |x: f32, w: f32| Rect::from_min_size(pos2(x, 18.0), vec2(w, 21.0));
    if kit.push(button(186.0, 38.0), "<", AMBER, false, "PREVIOUS PRESET") {
        panel.browse(-1, kit.setter);
    }
    if kit.push(button(228.0, 38.0), ">", AMBER, false, "NEXT PRESET") {
        panel.browse(1, kit.setter);
    }
    if kit.push(
        button(920.0, 62.0),
        "SAVE",
        AMBER,
        false,
        "KEEP THIS SOUND AS YOUR OWN PRESET",
    ) {
        panel.begin_save();
    }
    if kit.push(
        button(986.0, 54.0),
        "INIT",
        AMBER,
        false,
        "START FROM A PLAIN SOUND",
    ) {
        let mut blank = Preset::capture(p, "Init");
        blank.params.clear();
        blank.matrix.clear();
        blank.sequence = None;
        panel.load(&blank, kit.setter);
    }

    // One lamp per voice, left ear above right.
    let voices = panel.shared.voices.load(Relaxed);
    let double = p.voice.double.value();
    let title = match (p.voice.binaural.value(), double) {
        (true, false) => "6 STEREO VOICES",
        (true, true) => "12 STEREO VOICES",
        (false, false) => "12 MONO VOICES",
        (false, true) => "24 MONO VOICES",
    };
    label(
        &painter,
        pos2(1_322.0, 22.0),
        Align2::RIGHT_CENTER,
        title,
        10.5,
        FAINT,
    );
    label(
        &painter,
        pos2(1_322.0, 36.0),
        Align2::RIGHT_CENTER,
        "BINAURAL HYBRID",
        10.5,
        FAINT,
    );
    let (count, step, radius) = if double {
        (24, 10.5, 3.2)
    } else {
        (12, 19.0, 4.0)
    };
    for v in 0..count {
        let at = pos2(
            1_082.0 + step * (v / 2) as f32,
            21.0 + 15.0 * (v % 2) as f32,
        );
        let on = (voices >> v & 1) as f32;
        lamp(&painter, at, radius, [CORAL, IRIS][v % 2], on);
    }
    for (name, y) in [("L", 21.0), ("R", 36.0)] {
        label(
            &painter,
            pos2(1_068.0, y),
            Align2::CENTER_CENTER,
            name,
            10.5,
            FAINT,
        );
    }
}

/// The display: preset on the left, the control under the pointer on the right.
fn screen(kit: &mut Kit, panel: &mut Panel, readout: Option<Readout>) {
    let r = Rect::from_min_max(pos2(274.0, 9.0), pos2(912.0, 48.0));
    let painter = kit.painter().clone();
    painter.rect_filled(r, 5.0, SCREEN);
    painter.rect_stroke(r, 5.0, pen(1.0, PLATE_EDGE), StrokeKind::Inside);
    let middle = r.left() + 306.0;
    painter.vline(middle, r.y_range().shrink(7.0), pen(1.0, PLATE_EDGE));

    let left = Rect::from_min_max(r.min, pos2(middle, r.bottom()));
    let response = kit.ui.interact(left, Id::new("preset"), Sense::click());
    let name = panel.preset_name();
    if response.clicked() {
        panel.outcome = None;
        panel.open_list(Tab::Factory);
        let found = panel.position();
        panel.tab = found.map_or(Tab::Factory, |i| panel.tab_of(i));
    }
    let found = panel.position();
    let small = match found.map(|i| (i, panel.tab_of(i))) {
        Some((i, Tab::Factory)) => {
            let kind = panel.factory[i].category.to_uppercase();
            format!("{}  {kind}", place(i))
        }
        Some((_, Tab::Yours)) => "YOURS".to_string(),
        Some((i, _)) => {
            let place = panel.presets().nth(i).map(|p| p.place.clone());
            format!("{}  IMPORTED", place.unwrap_or_default())
        }
        None => "PRESET".to_string(),
    };
    let ink = if response.hovered() {
        Color32::WHITE
    } else {
        INK
    };
    label(
        &painter,
        r.min + vec2(12.0, 5.0),
        Align2::LEFT_TOP,
        &small,
        10.5,
        AMBER,
    );
    label(
        &painter,
        r.min + vec2(12.0, 17.0),
        Align2::LEFT_TOP,
        &name,
        15.0,
        ink,
    );
    let hint = pos2(middle - 12.0, r.center().y);
    label(
        &painter,
        hint,
        Align2::RIGHT_CENTER,
        "LIST",
        10.5,
        if response.hovered() { INK } else { FAINT },
    );

    let now = kit.ui.input(|i| i.time);
    let at = pos2(middle + 14.0, r.top());
    let note = panel.message.as_ref().filter(|(_, until)| now < *until);
    let (small, large) = match (readout, note) {
        (Some(readout), _) => (readout.name, readout.value),
        (None, Some((text, _))) => ("PRESET".to_string(), text.clone()),
        (None, None) => (
            "DRAG TO SET, SHIFT FOR FINE".to_string(),
            "Double-click resets".to_string(),
        ),
    };
    let size = if large.chars().count() > 34 {
        12.0
    } else {
        15.0
    };
    label(
        &painter,
        at + vec2(0.0, 5.0),
        Align2::LEFT_TOP,
        &small,
        10.5,
        TEAL,
    );
    label(
        &painter,
        at + vec2(0.0, 27.0),
        Align2::LEFT_CENTER,
        &large,
        size,
        INK,
    );
}

/// Dims the panel and keeps clicks from reaching it. Returns whether the dimmed part was clicked.
fn curtain(ui: &Ui, window: Rect) -> bool {
    let all = Rect::from_min_size(Pos2::ZERO, vec2(WIDTH as f32, HEIGHT as f32));
    let outside = ui.interact(all, Id::new("curtain"), Sense::click_and_drag());
    ui.painter()
        .rect_filled(all, 0.0, Color32::from_black_alpha(130));
    ui.interact(window, Id::new("window"), Sense::click_and_drag());
    ui.painter().rect_filled(window, 6.0, SCREEN);
    ui.painter()
        .rect_stroke(window, 6.0, pen(1.0, TICK), StrokeKind::Inside);
    outside.clicked() || ui.input(|i| i.key_pressed(Key::Escape))
}

/// Where a factory preset is: a bank letter and a number.
fn place(index: usize) -> String {
    let bank = (b'A' + (index / BANK) as u8) as char;
    format!("{bank}{:02}", index % BANK + 1)
}

fn save_box(ui: &mut Ui, panel: &mut Panel, mut name: String, shown: bool) {
    let window = Rect::from_min_size(pos2(640.0, 54.0), vec2(370.0, 116.0));
    let mut open = !curtain(ui, window);
    let origin = window.min + vec2(14.0, 12.0);
    spaced(
        ui.painter(),
        origin,
        Align2::LEFT_TOP,
        "SAVE AS",
        12.0,
        1.2,
        AMBER,
    );
    let field = Rect::from_min_size(origin + vec2(0.0, 22.0), vec2(342.0, 28.0));
    let id = Id::new("preset name");
    if !shown {
        // Start with the whole suggestion selected, so typing replaces it.
        let mut state = egui::text_edit::TextEditState::default();
        let ends = [0, name.chars().count()].map(egui::text::CCursor::new);
        let range = egui::text::CCursorRange::two(ends[0], ends[1]);
        state.cursor.set_char_range(Some(range));
        state.store(ui.ctx(), id);
    }
    let edit = egui::TextEdit::singleline(&mut name)
        .id(id)
        .char_limit(40)
        .font(egui::FontId::proportional(15.0))
        .text_color(INK)
        .background_color(PLATE)
        .margin(vec2(8.0, 5.0));
    let response = ui.put(field, edit);
    if !response.has_focus() && !response.lost_focus() {
        response.request_focus();
    }
    let enter = ui.input(|i| i.key_pressed(Key::Enter));
    let place =
        |i: usize| Rect::from_min_size(origin + vec2(74.0 * i as f32, 62.0), vec2(68.0, 22.0));
    let mut pressed = [false; 2];
    for (i, text) in ["SAVE", "CANCEL"].into_iter().enumerate() {
        let r = ui.interact(place(i), Id::new(("save", i)), Sense::click());
        widgets::button(ui.painter(), place(i), text, AMBER, false, r.hovered());
        pressed[i] = r.clicked();
    }
    let exists = panel.user.iter().any(|p| p.name == name.trim());
    if exists {
        let at = origin + vec2(156.0, 73.0);
        let text = "Replaces the preset of this name";
        label(ui.painter(), at, Align2::LEFT_CENTER, text, 11.5, CORAL);
    }
    if (pressed[0] || enter) && !name.trim().is_empty() {
        let now = ui.input(|i| i.time);
        panel.save(&name, now);
        open = false;
    }
    if open && !pressed[1] {
        panel.overlay = Overlay::Save { name, shown: true };
    }
}

/// Makes sure typed names arrive, and plays notes from the computer keyboard. The notes are only for
/// the app: a host has its own use for the keys.
fn keyboard_input(ui: &Ui, setter: &ParamSetter, panel: &mut Panel) {
    let typing = matches!(panel.overlay, Overlay::Save { .. });
    if setter.raw_context.plugin_api() != PluginApi::Standalone {
        let clicked = ui.input(|i| i.pointer.any_pressed());
        panel.keyboard.follow_typing(typing, clicked);
        return;
    }
    let focused = panel.keyboard.follow_app();
    if !focused {
        // Whatever is held now will be released somewhere else.
        ui.ctx().input_mut(|i| i.keys_down.clear());
    }
    let (down, lower, higher) = ui.input(|i| {
        let down = KEYS.map(|k| i.key_down(k));
        (down, i.key_pressed(Key::Z), i.key_pressed(Key::X))
    });
    if !typing {
        panel.octave = (panel.octave + higher as i32 - lower as i32).clamp(0, 8);
    }
    for (i, down) in down.into_iter().enumerate() {
        let down = down && focused && !typing;
        match panel.typed[i] {
            None if down => {
                let note = (12 * (panel.octave + 1) + i as i32).clamp(0, 127) as u8;
                panel.note(note, 100);
                panel.typed[i] = Some(note);
            }
            Some(note) if !down => {
                panel.note(note, 0);
                panel.typed[i] = None;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_sit_where_a_piano_has_them() {
        assert_eq!(key_place(24), (0, false));
        assert_eq!(key_place(25), (0, true));
        assert_eq!(key_place(29), (3, false));
        assert_eq!(key_place(36), (7, false));
        assert_eq!(key_place(47), (13, false));
        assert_eq!(key_place(HIGHEST), (WHITE_KEYS - 1, false));
        assert_eq!(note_name(60), "C4");
    }
}
