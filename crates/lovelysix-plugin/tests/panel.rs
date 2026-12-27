//! Draws the panel without a window, saves pictures of it, and operates every control.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex, OnceLock};

use egui_baseview::egui::{
    epaint::{ClippedPrimitive, Primitive},
    pos2, vec2, Color32, Context, DroppedFile, Event, Id, ImageData, Modifiers, MouseWheelUnit,
    PointerButton, Pos2, RawInput, Rect, TextureId,
};
use lovelysix_plugin::editor::{draw, Panel, HEIGHT, WIDTH};
use lovelysix_plugin::params::SynthParams;
use lovelysix_plugin::preset::{self, Preset};
use lovelysix_plugin::shared::Shared;
use nih_plug::prelude::*;

/// A host that writes down what the panel asks for.
struct Host {
    api: PluginApi,
    changes: Mutex<Vec<(ParamPtr, f32)>>,
    open: Mutex<HashSet<ParamPtr>>,
}

impl GuiContext for Host {
    fn plugin_api(&self) -> PluginApi {
        self.api
    }

    fn request_resize(&self) -> bool {
        true
    }

    unsafe fn raw_begin_set_parameter(&self, param: ParamPtr) {
        assert!(self.open.lock().unwrap().insert(param), "gesture nested");
    }

    unsafe fn raw_set_parameter_normalized(&self, param: ParamPtr, normalized: f32) {
        assert!(self.open.lock().unwrap().contains(&param), "no gesture");
        self.changes.lock().unwrap().push((param, normalized));
    }

    unsafe fn raw_end_set_parameter(&self, param: ParamPtr) {
        assert!(self.open.lock().unwrap().remove(&param), "gesture missing");
    }

    fn get_state(&self) -> PluginState {
        unreachable!()
    }

    fn set_state(&self, _: PluginState) {
        unreachable!()
    }
}

/// Keeps whatever the player really has out of the tests, and the tests out of there.
fn scratch() -> &'static Path {
    static FOLDER: OnceLock<PathBuf> = OnceLock::new();
    FOLDER.get_or_init(|| {
        let folder = std::env::temp_dir().join("lovelysix-panel-test");
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(folder.join("presets")).unwrap();
        std::env::set_var("LOVELYSIX_SETTINGS", folder.join("settings"));
        std::env::set_var("LOVELYSIX_PRESETS", folder.join("presets"));
        std::env::set_var("LOVELYSIX_WAVES", folder.join("waveforms"));
        folder
    })
}

struct Atlas {
    size: [usize; 2],
    pixels: Vec<Color32>,
}

struct Rig {
    ctx: Context,
    host: Host,
    params: Arc<SynthParams>,
    shared: Arc<Shared>,
    panel: Panel,
    scale: f32,
    time: f64,
    atlas: HashMap<TextureId, Atlas>,
    shapes: Vec<ClippedPrimitive>,
}

impl Rig {
    fn new(api: PluginApi, scale: f32) -> Self {
        scratch();
        let params = Arc::new(SynthParams::default());
        let shared = Arc::new(Shared::default());
        let mut rig = Self {
            ctx: Context::default(),
            host: Host {
                api,
                changes: Mutex::default(),
                open: Mutex::default(),
            },
            panel: Panel::new(params.clone(), shared.clone()),
            params,
            shared,
            scale,
            time: 0.0,
            atlas: HashMap::new(),
            shapes: Vec::new(),
        };
        rig.frame(vec![]);
        rig.frame(vec![]);
        rig
    }

    fn frame(&mut self, events: Vec<Event>) {
        self.frame_with(events, vec![]);
    }

    fn frame_with(&mut self, events: Vec<Event>, dropped_files: Vec<DroppedFile>) {
        self.time += 1.0 / 60.0;
        let mut input = RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                vec2(WIDTH as f32, HEIGHT as f32),
            )),
            time: Some(self.time),
            focused: true,
            events,
            dropped_files,
            ..Default::default()
        };
        input
            .viewports
            .get_mut(&input.viewport_id)
            .unwrap()
            .native_pixels_per_point = Some(self.scale);
        let setter = ParamSetter::new(&self.host);
        let panel = &mut self.panel;
        let out = self.ctx.run(input, |ctx| draw(ctx, &setter, panel));
        for (id, delta) in &out.textures_delta.set {
            let (size, pixels) = match &delta.image {
                ImageData::Color(i) => (i.size, i.pixels.clone()),
                ImageData::Font(i) => (i.size, i.srgba_pixels(None).collect()),
            };
            match delta.pos {
                None => {
                    self.atlas.insert(*id, Atlas { size, pixels });
                }
                Some([x, y]) => {
                    let whole = self.atlas.get_mut(id).unwrap();
                    for row in 0..size[1] {
                        let from = &pixels[row * size[0]..][..size[0]];
                        whole.pixels[(y + row) * whole.size[0] + x..][..size[0]]
                            .copy_from_slice(from);
                    }
                }
            }
        }
        self.shapes = self.ctx.tessellate(out.shapes, out.pixels_per_point);
    }

    fn button(&mut self, at: Pos2, pressed: bool) {
        self.frame(vec![Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        }]);
    }

    fn point(&mut self, at: Pos2) {
        self.frame(vec![Event::PointerMoved(at)]);
    }

    fn click(&mut self, at: Pos2) {
        self.point(at);
        self.button(at, true);
        self.button(at, false);
        self.time += 1.0;
        self.frame(vec![]);
    }

    fn drag(&mut self, from: Pos2, to: Pos2) {
        self.point(from);
        self.button(from, true);
        for i in 1..=4 {
            self.point(from + (to - from) * i as f32 / 4.0);
        }
        self.button(to, false);
        self.time += 1.0;
        self.frame(vec![]);
    }

    fn rect(&self, id: Id) -> Option<Rect> {
        self.ctx.read_response(id).map(|r| r.rect)
    }

    fn changes(&self) -> Vec<(ParamPtr, f32)> {
        assert!(self.host.open.lock().unwrap().is_empty(), "gesture open");
        std::mem::take(&mut self.host.changes.lock().unwrap())
    }

    /// Paints the last frame the way the graphics card would.
    fn save(&self, name: &str) {
        let (w, h) = (
            (WIDTH as f32 * self.scale) as usize,
            (HEIGHT as f32 * self.scale) as usize,
        );
        let mut image = vec![[0.0f32; 3]; w * h];
        for ClippedPrimitive {
            clip_rect,
            primitive,
        } in &self.shapes
        {
            let Primitive::Mesh(mesh) = primitive else {
                continue;
            };
            let atlas = &self.atlas[&mesh.texture_id];
            let clip = *clip_rect * self.scale;
            let clip = Rect::from_min_max(clip.min.round(), clip.max.round());
            for t in mesh.indices.as_chunks::<3>().0 {
                let v = [0, 1, 2].map(|i| mesh.vertices[t[i] as usize]);
                let q = v.map(|v| v.pos * self.scale);
                let area = (q[1] - q[0]).x * (q[2] - q[0]).y - (q[1] - q[0]).y * (q[2] - q[0]).x;
                if area == 0.0 {
                    continue;
                }
                let bounds = Rect::from_points(&q)
                    .intersect(clip)
                    .intersect(Rect::from_min_size(Pos2::ZERO, vec2(w as f32, h as f32)));
                for y in bounds.top().floor() as usize..(bounds.bottom().ceil() as usize).min(h) {
                    for x in bounds.left().floor() as usize..(bounds.right().ceil() as usize).min(w)
                    {
                        let at = pos2(x as f32 + 0.5, y as f32 + 0.5);
                        if !clip.contains(at) {
                            continue;
                        }
                        let edge = |a: Pos2, b: Pos2| {
                            ((b - a).x * (at - a).y - (b - a).y * (at - a).x) / area
                        };
                        let k = [edge(q[1], q[2]), edge(q[2], q[0]), edge(q[0], q[1])];
                        // Shared edges belong to one side only.
                        let inside = (0..3).all(|i| {
                            let d = (q[(i + 2) % 3] - q[(i + 1) % 3]) * area.signum();
                            k[i] > 0.0 || k[i] == 0.0 && (d.y < 0.0 || d.y == 0.0 && d.x > 0.0)
                        });
                        if !inside {
                            continue;
                        }
                        let mut color = [0.0f32; 4];
                        let (mut u, mut tv) = (0.0, 0.0);
                        for i in 0..3 {
                            let c = v[i].color.to_array();
                            for j in 0..4 {
                                color[j] += k[i] * c[j] as f32 / 255.0;
                            }
                            u += k[i] * v[i].uv.x;
                            tv += k[i] * v[i].uv.y;
                        }
                        let texel = sample(atlas, u, tv);
                        let alpha = color[3] * texel[3];
                        let pixel = &mut image[y * w + x];
                        for j in 0..3 {
                            pixel[j] = color[j] * texel[j] + pixel[j] * (1.0 - alpha);
                        }
                    }
                }
            }
        }
        let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/panel");
        std::fs::create_dir_all(&folder).unwrap();
        let file = std::fs::File::create(folder.join(format!("{name}.png"))).unwrap();
        let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), w as u32, h as u32);
        encoder.set_color(png::ColorType::Rgb);
        let bytes: Vec<u8> = image
            .iter()
            .flatten()
            .map(|c| (c * 255.0).round().clamp(0.0, 255.0) as u8)
            .collect();
        encoder
            .write_header()
            .unwrap()
            .write_image_data(&bytes)
            .unwrap();
    }
}

/// Bilinear lookup, colours from 0 to 1.
fn sample(atlas: &Atlas, u: f32, v: f32) -> [f32; 4] {
    let [w, h] = atlas.size;
    let x = (u * w as f32 - 0.5).clamp(0.0, w as f32 - 1.0);
    let y = (v * h as f32 - 0.5).clamp(0.0, h as f32 - 1.0);
    let (x0, y0) = (x as usize, y as usize);
    let (fx, fy) = (x - x0 as f32, y - y0 as f32);
    let at = |x: usize, y: usize| atlas.pixels[y.min(h - 1) * w + x.min(w - 1)].to_array();
    let (a, b) = (at(x0, y0), at(x0 + 1, y0));
    let (c, d) = (at(x0, y0 + 1), at(x0 + 1, y0 + 1));
    std::array::from_fn(|i| {
        let top = a[i] as f32 * (1.0 - fx) + b[i] as f32 * fx;
        let bottom = c[i] as f32 * (1.0 - fx) + d[i] as f32 * fx;
        (top * (1.0 - fy) + bottom * fy) / 255.0
    })
}

/// Where a parameter's control is: a fader, button or cell, or the positions of a switch.
fn places(rig: &Rig, name: &str) -> Vec<Rect> {
    if let Some(r) = rig.rect(Id::new(("param", name))) {
        return vec![r];
    }
    (0..16usize)
        .map_while(|i| rig.rect(Id::new(("position", name, i))))
        .collect()
}

#[test]
fn every_parameter_has_its_own_control_that_works() {
    let mut rig = Rig::new(PluginApi::Clap, 1.0);
    let screen = Rect::from_min_size(Pos2::ZERO, vec2(WIDTH as f32, HEIGHT as f32));
    let mut taken: Vec<(String, Rect, bool)> = Vec::new();
    let map = rig.params.param_map();
    assert!(map.len() > 170, "only {} parameters", map.len());
    for (id, ptr, _) in map {
        // SAFETY: `rig.params` owns the parameter and is alive.
        let name = unsafe { ptr.name() }.to_string();
        let mut rects = places(&rig, &name);
        for page in 0..3 {
            // The matrix shows its columns in parts.
            if rects.is_empty() && id.starts_with("mx_") {
                rig.panel.page = page;
                rig.frame(vec![]);
                taken.retain(|(_, _, in_matrix)| !in_matrix);
                rects = places(&rig, &name);
            }
        }
        assert!(!rects.is_empty(), "{id} ({name}) is not on the panel");
        for r in &rects {
            assert!(screen.contains_rect(*r), "{name} leaves the panel");
            for (other, o, _) in &taken {
                let shared = r.intersect(*o);
                assert!(
                    shared.width() <= 0.01 || shared.height() <= 0.01,
                    "{name} overlaps {other}"
                );
            }
            taken.push((name.clone(), *r, id.starts_with("mx_")));
        }

        // SAFETY: as above.
        let (now, steps) = unsafe { (ptr.unmodulated_normalized_value(), ptr.step_count()) };
        if rects.len() > 1 {
            // Every position of a switch but the current one sets its own value.
            assert_eq!(steps, Some(rects.len() - 1), "{name}");
            for (i, r) in rects.iter().enumerate() {
                rig.click(r.center());
                let goal = i as f32 / (rects.len() - 1) as f32;
                let expected = if (goal - now).abs() < 1.0e-4 {
                    vec![]
                } else {
                    vec![(ptr, goal)]
                };
                assert_eq!(rig.changes(), expected, "{name} position {i}");
            }
        } else {
            let c = rects[0].center();
            if let ParamPtr::BoolParam(_) = ptr {
                rig.click(c);
            } else {
                let by = if now > 0.5 { 70.0 } else { -70.0 };
                rig.drag(c, c + vec2(0.0, by));
            }
            let changes = rig.changes();
            assert!(!changes.is_empty(), "{name} does nothing");
            assert!(changes.iter().all(|c| c.0 == ptr), "{name} moves others");
            assert!(changes.last().unwrap().1 != now, "{name} did not move");
        }
    }
}

#[test]
fn keyboard_wheels_and_computer_keys_send_midi() {
    let mut rig = Rig::new(PluginApi::Standalone, 1.0);
    let sent = |rig: &Rig| std::iter::from_fn(|| rig.shared.inbox.pop()).collect::<Vec<_>>();
    let keys = rig.rect(Id::new("keys")).unwrap();

    // A slide along the white keys plays one after another and leaves none hanging.
    let y = keys.bottom() - 4.0;
    rig.drag(pos2(keys.left() + 3.0, y), pos2(keys.left() + 90.0, y));
    let notes = sent(&rig);
    let ons = notes.iter().filter(|m| m[0] == 0x90).count();
    let offs = notes.iter().filter(|m| m[0] == 0x80).count();
    assert!(ons >= 3 && ons == offs, "{notes:?}");
    assert_eq!(notes[0][..2], [0x90, 24]);

    // The pitch wheel springs back, the modulation wheel stays.
    let pitch = rig.rect(Id::new(("wheel", 0usize))).unwrap().center();
    rig.drag(pitch, pitch - vec2(0.0, 200.0));
    let bends = sent(&rig);
    assert!(bends.contains(&[0xE0, 127, 127]), "{bends:?}");
    assert_eq!(bends.last(), Some(&[0xE0, 0, 64]));
    let wheel = rig.rect(Id::new(("wheel", 1usize))).unwrap().center();
    rig.drag(wheel, wheel - vec2(0.0, 200.0));
    assert_eq!(sent(&rig).last(), Some(&[0xB0, 1, 127]));
    let pedal = rig.rect(Id::new(("wheel", 2usize))).unwrap().center();
    rig.drag(pedal, pedal - vec2(0.0, 200.0));
    assert_eq!(sent(&rig).last(), Some(&[0xB0, 11, 127]));

    let key = |key, pressed| Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    use egui_baseview::egui::Key;
    rig.frame(vec![key(Key::A, true)]);
    rig.frame(vec![key(Key::X, true)]);
    rig.frame(vec![key(Key::A, false), key(Key::X, false)]);
    rig.frame(vec![key(Key::A, true)]);
    rig.frame(vec![key(Key::A, false)]);
    let played: Vec<u8> = sent(&rig).iter().map(|m| m[1]).collect();
    assert_eq!(played, [60, 60, 72, 72]);

    // Inside a host those keys belong to the host.
    let mut rig = Rig::new(PluginApi::Vst3, 1.0);
    rig.frame(vec![key(Key::A, true)]);
    assert!(sent(&rig).is_empty());
}

#[test]
fn the_mpe_button_follows_the_host_and_can_be_put_out() {
    let mut rig = Rig::new(PluginApi::Vst3, 1.0);
    let button = places(&rig, "MPE")[0].center();
    rig.shared.mpe.store(true, Relaxed);
    rig.click(button);
    assert!(rig.changes().iter().all(|c| c.1 == 0.0));
    assert!(!rig.shared.mpe.load(Relaxed) && rig.shared.mpe_off.swap(false, Relaxed));
    rig.click(button);
    assert_eq!(rig.changes().last().map(|c| c.1), Some(1.0));
    assert!(!rig.shared.mpe_off.load(Relaxed));
}
#[test]
fn the_corner_resizes_a_plugin_window() {
    let corner = pos2(WIDTH as f32 - 5.0, HEIGHT as f32 - 5.0);
    let mut rig = Rig::new(PluginApi::Vst3, 1.0);
    rig.point(corner);
    rig.button(corner, true);
    rig.point(corner + vec2(100.0, 60.0));
    rig.point(corner + vec2(333.0, 200.0));
    let wanted = rig.panel.sizing.wanted.take().expect("nothing happened");
    assert!((wanted - 1.25).abs() < 0.01, "{wanted}");
    rig.button(corner, false);
    assert!(rig.changes().is_empty());

    // The app's window has a frame to drag.
    let mut rig = Rig::new(PluginApi::Standalone, 1.0);
    assert!(rig.rect(Id::new("corner")).is_none());
    rig.drag(corner, corner + vec2(50.0, 50.0));
    assert!(rig.panel.sizing.wanted.is_none());
}

#[test]
fn every_matrix_cell_has_its_place() {
    let mut rig = Rig::new(PluginApi::Clap, 2.0);
    let params = rig.params.clone();
    let cells = &params.matrix.cells;
    // The tabs are at the right end of the plate.
    for (page, tab) in [(1, 382.0), (2, 466.0), (0, 298.0)] {
        rig.click(pos2(tab + 40.0, 498.0));
        rig.frame(vec![]);
        assert_eq!(rig.panel.page, page);
        let columns = [0..12, 12..22, 22..34][page].clone();
        for row in cells {
            for (d, cell) in row.iter().enumerate() {
                let seen = !places(&rig, cell.name()).is_empty();
                assert_eq!(seen, columns.contains(&d), "{} on page {page}", cell.name());
            }
        }
        let cell = &cells[12][columns.start];
        let at = places(&rig, cell.name())[0].center();
        rig.drag(at, at - vec2(0.0, 40.0));
        assert!(rig.changes().last().is_some_and(|c| c.1 > 0.5));
        rig.save(&format!("matrix_{page}"));
    }
}

#[test]
fn steps_can_be_edited() {
    let mut rig = Rig::new(PluginApi::Clap, 1.0);
    let pattern = rig.params.sequence.0.clone();
    pattern.clear();
    let step = |rig: &Rig, i: usize| rig.rect(Id::new(("step", i))).unwrap().center();
    let at = step(&rig, 5);
    rig.drag(at, at - vec2(0.0, 30.0));
    let s = pattern.step(5);
    assert_eq!((s.count, s.notes[0]), (1, 65));
    assert_eq!(pattern.step(4).count, 0);

    let grid = rig.rect(Id::new(("step", 48usize))).unwrap();
    let right = rig.rect(Id::new(("step", 63usize))).unwrap().right();
    let width = (right - grid.left()) / 6.0;
    let button = |i: usize| pos2(grid.left() + width * (i as f32 + 0.5), grid.bottom() + 16.0);
    rig.click(button(1));
    rig.click(button(2));
    rig.click(button(4));
    let s = pattern.step(5);
    assert!(s.tie && s.accent && !s.rest, "{s:?}");
    assert_eq!(pattern.length(), 6);
    rig.click(button(0));
    assert!(pattern.is_recording());
    rig.click(button(0));
    rig.click(button(5));
    assert_eq!(pattern.step(5).count, 0);
}

#[test]
fn a_long_list_of_own_presets_scrolls() {
    let folder = scratch().join("presets");
    for i in 0..120 {
        let name = if i == 2 {
            "Own 002 with a name as long as they come".to_string()
        } else {
            format!("Own {i:03}")
        };
        let preset = Preset::capture(&SynthParams::default(), &name);
        std::fs::write(folder.join(format!("{i:03}.json")), preset.to_json()).unwrap();
    }
    let mut rig = Rig::new(PluginApi::Clap, 2.0);
    let list = rig.rect(Id::new("preset")).unwrap().center();
    rig.click(list);
    let first = preset::FACTORY.len();
    let shown = |rig: &Rig, i: usize| rig.rect(Id::new(("load", first + i))).is_some();
    // A factory sound is in use, so the list opens there.
    assert!(!shown(&rig, 0));
    let tab = rig.rect(Id::new(("tab", 1usize))).unwrap().center();
    rig.click(tab);
    assert!(shown(&rig, 0) && shown(&rig, 95) && !shown(&rig, 96));
    rig.save("long_list");

    for _ in 0..3 {
        rig.frame(vec![Event::MouseWheel {
            unit: MouseWheelUnit::Line,
            delta: vec2(0.0, -1.0),
            modifiers: Modifiers::NONE,
        }]);
    }
    rig.frame(vec![]);
    rig.frame(vec![]);
    assert!(!shown(&rig, 31) && shown(&rig, 32) && shown(&rig, 119));
    let last = rig.rect(Id::new(("load", first + 119))).unwrap().center();
    rig.click(last);
    let name = rig.params.preset_name.read().unwrap().clone();
    assert_eq!(name, "Own 119");
}

#[test]
fn dropped_waveforms_can_be_played_and_missing_ones_are_named() {
    let mut rig = Rig::new(PluginApi::Vst3, 2.0);
    let source = scratch()
        .join("source")
        .join("Hand Drawn")
        .join("waveforms");
    std::fs::create_dir_all(&source).unwrap();
    for i in 1..=20usize {
        let point = |n: usize| {
            let x = n as f32 / 4_096.0 * std::f32::consts::TAU;
            let y = (x + (i as f32 * x).sin() * 0.7).sin() * 0.6 + (x * i as f32).sin() * 0.3;
            (y * 32_000.0) as i16
        };
        let bytes: Vec<u8> = (0..4_096).flat_map(|n| point(n).to_le_bytes()).collect();
        std::fs::write(source.join(format!("w{i}_Sketch_XY.ws6")), bytes).unwrap();
    }
    let dropped = DroppedFile {
        path: Some(source.parent().unwrap().to_path_buf()),
        ..Default::default()
    };
    rig.frame_with(vec![], vec![dropped]);
    // The list opens by itself once everything is in.
    let first = Id::new(("wave", 0usize));
    for _ in 0..500 {
        std::thread::sleep(std::time::Duration::from_millis(10));
        rig.frame(vec![]);
        if rig.rect(first).is_some() {
            break;
        }
    }
    rig.frame(vec![]);
    rig.save("waves");
    assert!(rig.rect(Id::new(("wave", 19usize))).is_some());

    // A click plays one in DDS 1 and leaves the list open for the next.
    rig.changes();
    let third = rig.rect(Id::new(("wave", 2usize))).unwrap().center();
    rig.click(third);
    let wave = rig.params.wave.0.chosen().expect("no wave chosen");
    assert_eq!(wave.name, "03 Sketch");
    let changes = rig.changes();
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].0, rig.params.dds1.wave.as_ptr());
    assert_eq!(changes[0].1, 1.0);
    assert!(rig.params.wave.0.take().is_some());
    assert!(rig.rect(first).is_some());

    // One imported patch finds its waveform, the other does not.
    let folder = scratch().join("presets").join("Imported");
    std::fs::create_dir_all(&folder).unwrap();
    for (name, id) in [("A1 Alive", wave.id.as_str()), ("A2 Gone", "0123")] {
        let mut patch = Preset::new(&name[3..]);
        patch.params.insert("dds1_wave".into(), "USER".into());
        patch.wave = Some(preset::WaveRef {
            name: "Some Wave".to_string(),
            id: id.to_string(),
        });
        std::fs::write(folder.join(format!("{name}.json")), patch.to_json()).unwrap();
    }
    let mut rig = Rig::new(PluginApi::Vst3, 1.0);
    let list = rig.rect(Id::new("preset")).unwrap().center();
    rig.click(list);
    let tab = rig.rect(Id::new(("tab", 2usize))).unwrap().center();
    rig.click(tab);
    let count = rig.panel.preset_count();
    let entry = |rig: &Rig, i: usize| rig.rect(Id::new(("load", i))).unwrap().center();
    let gone = entry(&rig, count - 1);
    rig.click(gone);
    assert!(rig.changes().is_empty(), "loaded without its waveform");
    assert!(rig.params.wave.0.chosen().is_none());
    rig.save("missing_wave");
    let here = entry(&rig, count - 2);
    rig.click(here);
    assert_eq!(rig.params.wave.0.chosen().unwrap().id, wave.id);
    assert_eq!(*rig.params.preset_name.read().unwrap(), "Alive");
    // A preset without a waveform takes it away again.
    rig.frame(vec![]);
    let next = pos2(247.0, 28.0);
    rig.click(next);
    assert!(rig.params.wave.0.chosen().is_none());
}

#[test]
fn any_number_of_imported_patches_can_be_reached() {
    let mut rig = Rig::new(PluginApi::Vst3, 1.0);
    let before = rig.panel.preset_count();
    let folder = scratch().join("presets").join("Imported");
    for pack in 0..9 {
        // Behind everything other tests may put there.
        let folder = folder.join(format!("Zz Pack {pack}"));
        std::fs::create_dir_all(&folder).unwrap();
        for i in 0..40 {
            let patch = Preset::new(&format!("Sound {pack} {i:02}"));
            std::fs::write(folder.join(format!("{i}.json")), patch.to_json()).unwrap();
        }
    }
    let list = rig.rect(Id::new("preset")).unwrap().center();
    let shown = |rig: &Rig, i: usize| rig.rect(Id::new(("load", i)));
    let tab = |rig: &Rig| rig.rect(Id::new(("tab", 2usize))).unwrap().center();
    rig.click(list);
    let at = tab(&rig);
    rig.click(at);
    rig.save("imported");
    assert!(rig.panel.preset_count() >= before + 360);

    // The list opens where the loaded patch is, however far down that may be.
    let name = |rig: &Rig, name: &str| *rig.params.preset_name.write().unwrap() = name.to_string();
    name(&rig, "Sound 8 20");
    rig.click(pos2(5.0, 790.0));
    rig.click(list);
    let place = rig.panel.preset_count() - 40 + 20;
    let entry = shown(&rig, place).expect("out of sight").center();
    rig.save("imported_far");
    rig.click(entry);
    assert_eq!(*rig.params.preset_name.read().unwrap(), "Sound 8 20");
    for pack in 0..9 {
        std::fs::remove_dir_all(folder.join(format!("Zz Pack {pack}"))).unwrap();
    }
}

#[test]
fn preset_list_and_save_box_open_over_the_panel() {
    let mut rig = Rig::new(PluginApi::Clap, 2.0);
    rig.save("panel");

    // Something to look at: lights, held keys and a pattern.
    for note in [48, 55, 60, 64, 70] {
        rig.shared.set_key(note, true);
    }
    rig.shared.lfo1.set(0.7);
    rig.shared.env1.set(0.8);
    rig.shared
        .voices
        .store(0x3FF, std::sync::atomic::Ordering::Relaxed);
    let pattern = rig.params.sequence.0.clone();
    for i in 0..24 {
        let mut s = lovelysix_dsp::seq::Step::note(48 + (i * 7 % 24) as u8);
        s.accent = i % 8 == 0;
        s.tie = i % 6 == 3;
        s.rest = i % 11 == 10;
        if i == 12 {
            s.notes[1] = 67;
            s.count = 2;
        }
        pattern.set_step(i, s);
    }
    pattern.set_length(24);
    rig.shared.peak[0].set(0.5);
    rig.shared.peak[1].set(0.3);
    let cutoff = places(&rig, rig.params.vcf.cutoff.name())[0];
    rig.point(cutoff.center());
    rig.save("busy");

    let preset = rig.rect(Id::new("preset")).unwrap().center();
    rig.click(preset);
    let entry = rig.rect(Id::new(("load", 3usize))).unwrap().center();
    rig.point(entry);
    rig.save("list");
    rig.click(entry);
    let changes = rig.changes();
    assert!(changes.len() > 10, "loading a preset changed {changes:?}");
    let name = rig.params.preset_name.read().unwrap().clone();
    assert_eq!(name, preset::factory()[3].name);
    // This one has no steps of its own, so the ones from before are gone, and so is their sound.
    assert!((0..64).all(|i| pattern.step(i).count == 0));
    assert!(rig
        .shared
        .new_patch
        .load(std::sync::atomic::Ordering::Relaxed));
    // The curtain is gone: the panel takes clicks again.
    rig.frame(vec![]);
    let binaural = places(&rig, rig.params.voice.binaural.name())[0].center();
    rig.click(binaural);
    assert_eq!(rig.changes().len(), 1);

    rig.click(pos2(951.0, 28.0));
    rig.frame(vec![]);
    rig.save("save");
    assert!(rig.rect(Id::new(("save", 0usize))).is_some());
    // While the box is open nothing behind it can be moved.
    rig.point(binaural);
    rig.button(binaural, true);
    assert!(rig.changes().is_empty());
}
