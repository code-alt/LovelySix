//! The list over the panel: factory banks, own presets, imported patches and waveforms.

use egui_baseview::egui::{self, pos2, vec2, Align2, Id, Pos2, Rect, Sense, Shape, Ui};
use nih_plug::prelude::ParamSetter;

use super::theme::*;
use super::{curtain, place, widgets, Overlay, Panel, BANK};
use crate::import::{Ask, Job, HAS_DIALOG};

const COLUMNS: usize = 6;
const COLUMN: f32 = 214.0;
const ROW: f32 = 26.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Factory,
    Yours,
    Imported,
    Waves,
}

/// One column: a heading and the numbers of its entries.
struct Column {
    title: String,
    entries: std::ops::Range<usize>,
}

impl Panel {
    /// Where the presets of a tab are among all presets.
    fn range(&self, tab: Tab) -> std::ops::Range<usize> {
        let first = self.factory.len();
        let second = first + self.user.len();
        match tab {
            Tab::Factory => 0..first,
            Tab::Yours => first..second,
            Tab::Imported => second..second + self.imported.len(),
            Tab::Waves => 0..0,
        }
    }

    /// The tab a preset is on.
    pub(super) fn tab_of(&self, index: usize) -> Tab {
        [Tab::Yours, Tab::Imported]
            .into_iter()
            .find(|t| self.range(*t).contains(&index))
            .unwrap_or_default()
    }

    fn columns(&self) -> Vec<Column> {
        let range = self.range(self.tab);
        let chunks = |range: std::ops::Range<usize>| {
            range.clone().step_by(BANK).map(move |start| Column {
                title: String::new(),
                entries: start..(start + BANK).min(range.end),
            })
        };
        match self.tab {
            Tab::Factory => chunks(range)
                .enumerate()
                .map(|(i, column)| Column {
                    title: format!("BANK {}", (b'A' + i as u8) as char),
                    ..column
                })
                .collect(),
            Tab::Yours => chunks(range).collect(),
            Tab::Imported | Tab::Waves => {
                // Every pack starts a column.
                let packs: Vec<&str> = match self.tab {
                    Tab::Waves => self.library.waves.iter().map(|w| &*w.pack).collect(),
                    _ => self.imported.iter().map(|p| &*p.pack).collect(),
                };
                let mut columns: Vec<Column> = Vec::new();
                let mut start = 0;
                while start < packs.len() {
                    let pack = packs[start];
                    let count = packs[start..].iter().take_while(|p| **p == pack);
                    let end = start + count.count();
                    let title = match pack {
                        "" => "IMPORTED EARLIER".to_string(),
                        pack => pack.to_uppercase(),
                    };
                    let entries = range.start + start..range.start + end;
                    columns.extend(chunks(entries).map(|column| Column {
                        title: title.clone(),
                        ..column
                    }));
                    start = end;
                }
                columns
            }
        }
    }

    /// Scrolls to the preset that is loaded.
    pub(super) fn show_loaded(&mut self) {
        let at = self.position();
        let columns = self.columns();
        let column = columns
            .iter()
            .position(|c| at.is_some_and(|at| c.entries.contains(&at)));
        self.scroll = (column.unwrap_or(0) + 1).saturating_sub(COLUMNS);
    }
}

/// The list itself. Closes when a preset is picked; waveforms can be tried one after another.
pub(super) fn browser(ui: &Ui, setter: &ParamSetter, panel: &mut Panel) {
    let size = vec2(
        COLUMN * COLUMNS as f32 + 24.0,
        ROW * BANK as f32 + 24.0 + 86.0,
    );
    let window = Rect::from_min_size(pos2(12.0, 54.0), size);
    let mut open = !curtain(ui, window);
    let painter = ui.painter();
    let origin = window.min + vec2(12.0, 10.0);

    let tabs = [
        ("FACTORY", AMBER, Tab::Factory),
        ("YOURS", TEAL, Tab::Yours),
        ("IMPORTED", IRIS, Tab::Imported),
        ("WAVES", CORAL, Tab::Waves),
    ];
    for (i, (name, color, tab)) in tabs.into_iter().enumerate() {
        let r = Rect::from_min_size(origin + vec2(86.0 * i as f32, 0.0), vec2(80.0, 21.0));
        let response = ui.interact(r, Id::new(("tab", i)), Sense::click());
        if response.clicked() && panel.tab != tab {
            panel.tab = tab;
            panel.scroll = 0;
            panel.outcome = None;
        }
        let lit = panel.tab == tab;
        widgets::button(painter, r, name, color, lit, response.hovered());
    }
    if HAS_DIALOG {
        let buttons = [("IMPORT FILES", Ask::Files), ("IMPORT FOLDER", Ask::Folder)];
        for (i, (name, what)) in buttons.into_iter().enumerate() {
            let min = pos2(window.right() - 248.0 + 118.0 * i as f32, origin.y);
            let r = Rect::from_min_size(min, vec2(112.0, 21.0));
            let response = ui.interact(r, Id::new(("import", i)), Sense::click());
            widgets::button(painter, r, name, CORAL, false, response.hovered());
            if response.clicked() && panel.job.is_none() {
                panel.job = Some(Job::ask(what));
            }
        }
    }

    // More than fit are reached with the wheel, a column at a time.
    let columns = panel.columns();
    let hidden = columns.len().saturating_sub(COLUMNS);
    if hidden > 0 {
        let wheel = ui.input(|i| i.raw_scroll_delta.y);
        if wheel < 0.0 {
            panel.scroll += 1;
        } else if wheel > 0.0 {
            panel.scroll = panel.scroll.saturating_sub(1);
        }
        let at = pos2(window.right() - 262.0, origin.y + 10.0);
        let text = "WHEEL FOR MORE";
        label(painter, at, Align2::RIGHT_CENTER, text, 10.5, FAINT);
    }
    panel.scroll = panel.scroll.min(hidden);

    let top = origin.y + 30.0;
    let empty = match panel.tab {
        Tab::Yours => "SAVE puts your own sounds here.",
        Tab::Imported => "Super 6 patches (.s6) that you import are kept here. Import the waveforms they play first.",
        Tab::Waves => "Waveforms that you import are kept here: .ws6 files, and .wav files with a single cycle.",
        Tab::Factory => "",
    };
    if columns.is_empty() {
        let at = pos2(origin.x + 6.0, top + 24.0);
        label(painter, at, Align2::LEFT_TOP, empty, 13.0, FAINT);
    }

    let mut notes = String::new();
    let mut picked = None;
    let shown = columns.iter().skip(panel.scroll).take(COLUMNS);
    for (i, column) in shown.enumerate() {
        let left = origin.x + COLUMN * i as f32;
        let ink = match panel.tab {
            Tab::Waves => CORAL,
            Tab::Imported => IRIS,
            _ => AMBER,
        };
        let head = Rect::from_min_size(pos2(left, top - 4.0), vec2(COLUMN - 8.0, 22.0));
        spaced(
            &painter.with_clip_rect(head),
            pos2(left + 6.0, top),
            Align2::LEFT_TOP,
            &column.title,
            11.5,
            1.2,
            ink,
        );
        for (row, index) in column.entries.clone().enumerate() {
            let min = pos2(left, top + 18.0 + ROW * row as f32);
            let r = Rect::from_min_size(min, vec2(COLUMN - 8.0, ROW - 2.0));
            let clicked = if panel.tab == Tab::Waves {
                wave_entry(ui, panel, r, index)
            } else {
                preset_entry(ui, panel, r, index, &mut notes)
            };
            if clicked {
                picked = Some(index);
            }
        }
    }
    match picked {
        Some(index) if panel.tab == Tab::Waves => panel.load_wave(index, setter),
        Some(index) => {
            if panel.load_at(index, setter) {
                open = false;
            }
        }
        None => {}
    }

    // Below: what is under the pointer, or how an import went, or what to do.
    let mut ink = INK;
    if let Some(job) = &panel.job {
        notes = match job.progress() {
            Some((done, total)) => format!("Importing {done} of {total}."),
            None => String::new(),
        };
    } else if notes.is_empty() {
        if let Some((text, clean)) = &panel.outcome {
            notes.clone_from(text);
            ink = if *clean { TEAL } else { AMBER };
        }
    }
    if notes.is_empty() {
        notes = match panel.tab {
            Tab::Factory => {
                "Click a sound to load it. The best come first, so bank A is the place to start."
            }
            Tab::Yours => "Click a sound to load it.",
            Tab::Imported => {
                "Click a patch to load it. Files and folders can also be dropped anywhere on the panel."
            }
            Tab::Waves => {
                "Click a waveform to hear it in DDS 1. Files and folders can also be dropped anywhere on the panel."
            }
        }
        .to_string();
    }
    let foot = Rect::from_min_max(
        pos2(window.left() + 18.0, window.bottom() - 40.0),
        window.max - vec2(14.0, 6.0),
    );
    let galley = painter.layout(notes, egui::FontId::proportional(12.5), ink, foot.width());
    painter.galley(foot.min, galley, ink);
    if open {
        panel.overlay = Overlay::Browse;
    } else {
        panel.outcome = None;
    }
}

/// Highlights an entry. Returns whether it was clicked, and whether the pointer is on it.
fn entry(ui: &Ui, r: Rect, id: Id, chosen: bool) -> (bool, bool) {
    let response = ui.interact(r, id, Sense::click());
    if response.hovered() || chosen {
        let face = if chosen { PLATE_EDGE } else { PLATE };
        ui.painter().rect_filled(r, 3.0, face);
    }
    (response.clicked(), response.hovered())
}

fn preset_entry(ui: &Ui, panel: &Panel, r: Rect, index: usize, notes: &mut String) -> bool {
    let Some(preset) = panel.presets().nth(index) else {
        return false;
    };
    let chosen = panel.position() == Some(index);
    let (clicked, hovered) = entry(ui, r, Id::new(("load", index)), chosen);
    if hovered && !preset.notes.is_empty() {
        notes.clone_from(&preset.notes);
    }
    let own = index - panel.range(panel.tab).start;
    let (number, color, kind) = match panel.tab {
        // Your own have no category, so their names get the room.
        Tab::Yours => (format!("{:02}", own + 1), TEAL, String::new()),
        Tab::Imported => (format!("{:02}", own + 1), IRIS, String::new()),
        _ => {
            let kind = preset.category.to_uppercase();
            (place(index)[1..].to_string(), AMBER, kind)
        }
    };
    let painter = ui.painter();
    let y = r.center().y;
    let left = pos2(r.left() + 6.0, y);
    let number = label(painter, left, Align2::LEFT_CENTER, &number, 11.0, color);
    let right = pos2(r.right() - 6.0, y);
    let kind = label(painter, right, Align2::RIGHT_CENTER, &kind, 9.5, FAINT);
    let room = Rect::from_min_max(r.min, pos2(kind.left() - 4.0, r.bottom()));
    let ink = if panel.lacks_wave(preset) { FAINT } else { INK };
    label(
        &painter.with_clip_rect(room),
        pos2(number.right().max(r.left() + 20.0) + 6.0, y),
        Align2::LEFT_CENTER,
        &preset.name,
        13.0,
        ink,
    );
    clicked
}

fn wave_entry(ui: &Ui, panel: &Panel, r: Rect, index: usize) -> bool {
    let wave = &panel.library.waves[index];
    let chosen = panel.playing_wave().is_some_and(|w| w.id == wave.id);
    let (clicked, _) = entry(ui, r, Id::new(("wave", index)), chosen);
    let painter = ui.painter();
    let view = Rect::from_min_max(
        pos2(r.right() - 58.0, r.top() + 4.0),
        r.max - vec2(6.0, 4.0),
    );
    let line: Vec<Pos2> = (0..=52)
        .map(|i| {
            let x = i as f32 / 52.0;
            let y = wave.at(x * 0.999).clamp(-1.0, 1.0);
            pos2(
                view.left() + x * view.width(),
                view.center().y - y * view.height() * 0.5,
            )
        })
        .collect();
    painter.add(Shape::line(line, pen(1.0, CORAL)));
    let room = Rect::from_min_max(r.min, pos2(view.left() - 4.0, r.bottom()));
    label(
        &painter.with_clip_rect(room),
        pos2(r.left() + 6.0, r.center().y),
        Align2::LEFT_CENTER,
        &wave.name,
        13.0,
        INK,
    );
    clicked
}
