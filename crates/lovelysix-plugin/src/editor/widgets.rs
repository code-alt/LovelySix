//! Sliders, switches, lamps and buttons. Everything is painted by hand and placed by the caller.

use egui_baseview::egui::{
    pos2, vec2, Align2, Color32, Id, Painter, PointerButton, Pos2, Rect, Response, Sense,
    StrokeKind, Ui,
};
use nih_plug::prelude::*;

use super::theme::*;

/// What a control wants shown in the header: its name and value.
#[derive(Clone, Default)]
pub struct Readout {
    pub name: String,
    pub value: String,
}

/// Everything a control needs while the panel is being drawn.
pub struct Kit<'a> {
    pub ui: &'a Ui,
    pub setter: &'a ParamSetter<'a>,
    /// Filled in by the control under the pointer.
    pub readout: Option<Readout>,
}

/// Height of one position in a switch.
pub const ROW: f32 = 14.0;

impl Kit<'_> {
    pub fn painter(&self) -> &Painter {
        self.ui.painter()
    }

    fn set<P: Param>(&self, param: &P, normalized: f32) {
        self.setter.begin_set_parameter(param);
        self.setter.set_parameter_normalized(param, normalized);
        self.setter.end_set_parameter(param);
    }

    fn show<P: Param>(&mut self, param: &P, text: Option<String>) {
        self.readout = Some(Readout {
            name: param.name().to_uppercase(),
            value: text.unwrap_or_else(|| param.to_string()),
        });
    }

    /// Dragging, wheel, and double-click to reset, shared by every continuous control.
    fn adjust<P: Param>(&mut self, param: &P, rect: Rect, travel: f32) -> Response {
        let id = Id::new(("param", param.name()));
        let response = self.ui.interact(rect, id, Sense::click_and_drag());
        let fine = self.ui.input(|i| i.modifiers.shift);

        if response.drag_started_by(PointerButton::Primary) {
            self.setter.begin_set_parameter(param);
            let start = param.unmodulated_normalized_value();
            self.ui.data_mut(|d| d.insert_temp(id, start));
        }
        if response.dragged_by(PointerButton::Primary) {
            let start = param.unmodulated_normalized_value();
            // Read before `data_mut`, which holds the lock that `drag_delta` needs.
            let speed = if fine { 0.1 } else { 1.0 };
            let by = -response.drag_delta().y / travel * speed;
            let at = self.ui.data_mut(|d| {
                let at: &mut f32 = d.get_temp_mut_or(id, start);
                *at = (*at + by).clamp(0.0, 1.0);
                *at
            });
            // Stepped controls only report whole steps.
            let snapped = param.preview_normalized(param.preview_plain(at));
            if snapped != start {
                self.setter.set_parameter_normalized(param, snapped);
            }
        }
        if response.drag_stopped_by(PointerButton::Primary) {
            self.setter.end_set_parameter(param);
        }
        if response.double_clicked() || response.secondary_clicked() {
            self.set(param, param.default_normalized_value());
        }
        if response.hovered() && !response.dragged() {
            let scroll = self.ui.input(|i| i.raw_scroll_delta.y);
            if scroll != 0.0 {
                let now = param.unmodulated_normalized_value();
                let next = if param.step_count().is_some() {
                    if scroll > 0.0 {
                        param.next_normalized_step(now, false)
                    } else {
                        param.previous_normalized_step(now, false)
                    }
                } else {
                    let step = if fine { 0.002 } else { 0.02 };
                    (now + scroll.signum() * step).clamp(0.0, 1.0)
                };
                if next != now {
                    self.set(param, next);
                }
            }
        }
        response
    }

    /// A vertical fader with its label underneath. `text` replaces the value in the readout.
    pub fn slider<P: Param>(
        &mut self,
        param: &P,
        rect: Rect,
        name: &str,
        color: Color32,
        text: Option<String>,
    ) {
        self.fader(param, rect, name, color, text, 0.0);
    }

    /// A fader whose resting position is the middle.
    pub fn centred<P: Param>(&mut self, param: &P, rect: Rect, name: &str, color: Color32) {
        self.fader(param, rect, name, color, None, 0.5);
    }

    fn fader<P: Param>(
        &mut self,
        param: &P,
        rect: Rect,
        name: &str,
        color: Color32,
        text: Option<String>,
        rest: f32,
    ) {
        const LABEL: f32 = 15.0;
        const CAP_H: f32 = 13.0;
        let track = Rect::from_min_max(
            pos2(rect.center().x - 2.0, rect.top() + CAP_H * 0.5),
            pos2(
                rect.center().x + 2.0,
                rect.bottom() - LABEL - CAP_H * 0.5 - 1.0,
            ),
        );
        let response = self.adjust(param, rect, track.height());
        let active = response.hovered() || response.dragged();
        if active {
            self.show(param, text);
        }

        let p = self.ui.painter();
        for i in 0..=10 {
            let y = (track.top() + track.height() * i as f32 / 10.0).round() + 0.5;
            let half = if i % 5 == 0 { 11.0 } else { 7.0 };
            let x = rect.center().x;
            p.hline(x - half..=x + half, y, pen(1.0, TICK));
        }
        p.rect_filled(track.expand2(vec2(1.5, 3.0)), 3.0, SLOT);

        let y_of = |n: f32| track.bottom() - n * track.height();
        let value = param.unmodulated_normalized_value();
        let y = y_of(value);
        let from = y_of(rest);
        p.rect_filled(
            Rect::from_x_y_ranges(track.x_range(), y.min(from)..=y.max(from)),
            2.0,
            mix(SLOT, color, 0.75),
        );
        // Where host modulation has moved it to.
        let modulated = param.modulated_normalized_value();
        if (modulated - value).abs() > 1.0e-3 {
            let y = y_of(modulated);
            let x = rect.center().x;
            p.hline(x - 11.0..=x + 11.0, y, pen(2.0, color));
        }

        let cap = Rect::from_center_size(
            pos2(rect.center().x, y.round()),
            vec2((rect.width() - 8.0).min(20.0), CAP_H),
        );
        p.rect_filled(
            cap.translate(vec2(0.0, 2.0)),
            2.5,
            Color32::from_black_alpha(110),
        );
        p.rect_filled(cap, 2.5, CAP_SHADE);
        let face = Rect::from_min_max(cap.min, cap.max - vec2(0.0, 2.0));
        p.rect_filled(face, 2.5, if active { Color32::WHITE } else { CAP });
        p.hline(
            cap.x_range().shrink(1.0),
            cap.center().y - 0.5,
            pen(2.5, color),
        );

        label(
            p,
            pos2(rect.center().x, rect.bottom()),
            Align2::CENTER_BOTTOM,
            name,
            10.5,
            if active { Color32::WHITE } else { INK },
        );
    }

    /// Positions under a title. Two and three positions get a toggle lever, more get a lamp each.
    /// Returns the height used.
    pub fn switch<T: Enum + PartialEq + 'static>(
        &mut self,
        param: &EnumParam<T>,
        at: Pos2,
        width: f32,
        title: &str,
        color: Color32,
    ) -> f32 {
        self.positions(param, T::variants(), at, width, title, color)
    }

    /// The same for a stepped number, lowest at the top.
    pub fn int_switch(
        &mut self,
        param: &IntParam,
        at: Pos2,
        width: f32,
        title: &str,
        color: Color32,
    ) -> f32 {
        let count = param.step_count().unwrap_or(1) + 1;
        let names: Vec<String> = (0..count)
            .map(|i| param.normalized_value_to_string(i as f32 / (count - 1) as f32, false))
            .collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        self.positions(param, &names, at, width, title, color)
    }

    fn positions<P: Param>(
        &mut self,
        param: &P,
        names: &[&str],
        at: Pos2,
        width: f32,
        title: &str,
        color: Color32,
    ) -> f32 {
        let last = names.len().max(2) - 1;
        let chosen = (param.unmodulated_normalized_value() * last as f32).round() as usize;
        let top = at.y + if title.is_empty() { 0.0 } else { 15.0 };
        let lever = names.len() <= 3;
        let body = Rect::from_min_size(pos2(at.x, top), vec2(width, ROW * names.len() as f32));
        let mut hot = None;
        for (i, name) in names.iter().enumerate() {
            let row = Rect::from_min_size(pos2(at.x, top + ROW * i as f32), vec2(width, ROW));
            let id = Id::new(("position", param.name(), i));
            let response = self.ui.interact(row, id, Sense::click());
            if response.clicked() && i != chosen {
                self.set(param, i as f32 / last as f32);
            }
            if response.hovered() {
                hot = Some(i);
                self.show(param, None);
            }
            let p = self.ui.painter();
            let lamp = pos2(at.x + 7.0, row.center().y);
            if !lever {
                self::lamp(p, lamp, 3.0, color, if i == chosen { 1.0 } else { 0.0 });
            }
            let ink = if i == chosen || hot == Some(i) {
                INK
            } else {
                FAINT
            };
            label(
                p,
                pos2(at.x + 16.0, row.center().y),
                Align2::LEFT_CENTER,
                name,
                10.5,
                ink,
            );
        }
        if lever {
            // The wheel or a click on the lever steps through the positions.
            let slot =
                Rect::from_min_size(pos2(at.x + 2.5, top + 2.0), vec2(9.0, body.height() - 4.0));
            let p = self.ui.painter();
            p.rect_filled(slot, 4.5, SLOT);
            p.rect_stroke(slot, 4.5, pen(1.0, TICK), StrokeKind::Inside);
            let y = top + ROW * (chosen as f32 + 0.5);
            let knob = Rect::from_center_size(pos2(slot.center().x, y), vec2(9.0, 10.0));
            p.rect_filled(knob, 3.0, if hot.is_some() { Color32::WHITE } else { CAP });
            p.hline(knob.x_range().shrink(2.0), y, pen(2.0, color));
        }
        if !title.is_empty() {
            label(
                self.ui.painter(),
                pos2(at.x, at.y),
                Align2::LEFT_TOP,
                title,
                10.5,
                FAINT,
            );
        }
        body.bottom() - at.y
    }

    /// A square push button with a lamp, for on/off settings.
    pub fn toggle(&mut self, param: &BoolParam, rect: Rect, name: &str, color: Color32) {
        self.toggle_reading(param, rect, name, color, None);
    }

    /// The same with another text in the readout.
    pub fn toggle_reading(
        &mut self,
        param: &BoolParam,
        rect: Rect,
        name: &str,
        color: Color32,
        text: Option<String>,
    ) {
        let on = param.unmodulated_plain_value();
        self.toggle_lit(param, rect, name, color, text, on);
    }

    /// The same for a switch that something else can turn on as well. A click puts out what is lit.
    /// Returns whether it was clicked.
    pub fn toggle_lit(
        &mut self,
        param: &BoolParam,
        rect: Rect,
        name: &str,
        color: Color32,
        text: Option<String>,
        on: bool,
    ) -> bool {
        let id = Id::new(("param", param.name()));
        let response = self.ui.interact(rect, id, Sense::click());
        if response.clicked() {
            self.set(param, if on { 0.0 } else { 1.0 });
        }
        if response.hovered() {
            self.show(param, text);
        }
        button(self.ui.painter(), rect, name, color, on, response.hovered());
        response.clicked()
    }

    /// A momentary push button. Returns whether it was pressed.
    pub fn push(&mut self, rect: Rect, name: &str, color: Color32, lit: bool, hint: &str) -> bool {
        let id = Id::new(("push", name, rect.min.x as i32, rect.min.y as i32));
        let response = self.ui.interact(rect, id, Sense::click());
        if response.hovered() && !hint.is_empty() {
            self.readout = Some(Readout {
                name: name.to_string(),
                value: hint.to_string(),
            });
        }
        button(
            self.ui.painter(),
            rect,
            name,
            color,
            lit,
            response.hovered(),
        );
        response.clicked()
    }

    /// One matrix amount: a bar that grows left or right from the middle.
    pub fn cell(&mut self, param: &FloatParam, rect: Rect, color: Color32) {
        let response = self.adjust(param, rect, 90.0);
        let active = response.hovered() || response.dragged();
        if active {
            self.show(param, None);
        }
        let p = self.ui.painter();
        let r = rect.shrink2(vec2(1.5, 1.5));
        p.rect_filled(r, 2.0, SLOT);
        let v = param.unmodulated_plain_value();
        let middle = r.center().x;
        if v.abs() > 0.005 {
            let end = middle + v * (r.width() * 0.5 - 1.0);
            let bar =
                Rect::from_x_y_ranges(middle.min(end)..=middle.max(end), r.shrink(2.0).y_range());
            p.rect_filled(bar, 1.0, color);
        }
        p.vline(middle, r.shrink(2.0).y_range(), pen(1.0, TICK));
        if active {
            p.rect_stroke(r, 2.0, pen(1.0, CAP), StrokeKind::Inside);
        }
    }
}

pub fn button(p: &Painter, rect: Rect, name: &str, color: Color32, on: bool, hover: bool) {
    let face = if on {
        mix(PLATE_EDGE, color, 0.35)
    } else {
        PLATE_EDGE
    };
    p.rect_filled(
        rect.translate(vec2(0.0, 1.5)),
        3.0,
        Color32::from_black_alpha(110),
    );
    p.rect_filled(
        rect,
        3.0,
        if hover {
            mix(face, Color32::WHITE, 0.12)
        } else {
            face
        },
    );
    lamp(
        p,
        pos2(rect.left() + 8.0, rect.center().y),
        2.6,
        color,
        on as u8 as f32,
    );
    label(
        p,
        pos2(rect.left() + 15.0, rect.center().y),
        Align2::LEFT_CENTER,
        name,
        10.5,
        if on || hover { Color32::WHITE } else { INK },
    );
}

/// A lamp with a soft halo. `level` runs from 0 to 1.
pub fn lamp(p: &Painter, at: Pos2, radius: f32, color: Color32, level: f32) {
    let level = level.clamp(0.0, 1.0);
    if level > 0.02 {
        let halo = color.gamma_multiply(0.22 * level);
        p.circle_filled(at, radius + 3.0, halo);
        p.circle_filled(at, radius + 1.5, halo);
    }
    p.circle_filled(at, radius, mix(LAMP_OFF, color, level));
    if level > 0.6 {
        p.circle_filled(
            at - vec2(radius * 0.25, radius * 0.25),
            radius * 0.4,
            mix(color, Color32::WHITE, 0.6),
        );
    }
}

/// A titled plate. Returns the area inside, below the title.
pub fn plate(p: &Painter, rect: Rect, title: &str, color: Color32) -> Rect {
    p.rect_filled(rect, 5.0, PLATE);
    p.rect_stroke(rect, 5.0, pen(1.0, PLATE_EDGE), StrokeKind::Inside);
    let bar = Rect::from_min_size(rect.min + vec2(8.0, 7.5), vec2(3.0, 10.0));
    p.rect_filled(bar, 1.0, color);
    spaced(
        p,
        rect.min + vec2(16.0, 5.5),
        Align2::LEFT_TOP,
        title,
        12.0,
        1.2,
        color,
    );
    Rect::from_min_max(rect.min + vec2(8.0, 24.0), rect.max - vec2(8.0, 6.0))
}
