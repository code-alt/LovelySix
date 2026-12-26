//! The window around the panel: opening it inside the host's, and scaling the panel with it.
//!
//! The panel is laid out once, for `WIDTH` by `HEIGHT` points, and drawn at whatever scale fills its
//! window. What changes the window differs:
//!
//! - In the app the user resizes the frame. It keeps the panel's shape, and the panel follows it.
//! - In a host only the plugin can ask for another size, so the panel has a corner to drag.

use std::any::Any;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::{Arc, Mutex, PoisonError};

use baseview::gl::GlConfig;
use baseview::{Size, WindowHandle, WindowOpenOptions, WindowScalePolicy};
use egui_baseview::egui::{vec2, ViewportCommand};
use egui_baseview::EguiWindow;
use nih_plug::prelude::*;
use raw_window_handle::{HasRawWindowHandle, RawWindowHandle};
use serde::{Deserialize, Serialize};

use crate::editor::{draw, Panel, HEIGHT, WIDTH};
use crate::keyboard::{self, Window};
use crate::shared::Level;

/// Set when this runs as an app.
pub static STANDALONE: AtomicBool = AtomicBool::new(false);

/// Smallest and largest window, as a factor of the panel's own size.
pub const SMALLEST: f32 = 0.5;
pub const LARGEST: f32 = 3.0;

/// Window sizes from last time, as factors of the panel's own size at the display's scale.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Remembered {
    pub app: f32,
    pub plugin: f32,
}

impl Default for Remembered {
    fn default() -> Self {
        Self {
            app: 1.0,
            plugin: 1.0,
        }
    }
}

impl Remembered {
    fn file() -> Option<PathBuf> {
        let folder = match std::env::var_os("LOVELYSIX_SETTINGS").filter(|f| !f.is_empty()) {
            Some(folder) => folder.into(),
            None => dirs::config_dir()?.join("LovelySix"),
        };
        Some(folder.join("window.json"))
    }

    pub fn load() -> Self {
        let read = || serde_json::from_str(&std::fs::read_to_string(Self::file()?).ok()?).ok();
        let mut sizes: Self = read().unwrap_or_default();
        for zoom in [&mut sizes.app, &mut sizes.plugin] {
            *zoom = if zoom.is_finite() {
                zoom.clamp(SMALLEST, LARGEST)
            } else {
                1.0
            };
        }
        sizes
    }

    /// Changes one size and writes the file. A failure only means the size is forgotten.
    pub fn update(change: impl FnOnce(&mut Self)) {
        let old = Self::load();
        let mut new = old;
        change(&mut new);
        if (new.app - old.app).abs() < 0.002 && (new.plugin - old.plugin).abs() < 0.002 {
            return;
        }
        if let (Some(file), Ok(text)) = (Self::file(), serde_json::to_string(&new)) {
            if let Some(folder) = file.parent() {
                let _ = std::fs::create_dir_all(folder);
            }
            let _ = std::fs::write(file, text);
        }
    }
}

fn pixels(zoom: f32) -> (u32, u32) {
    (
        (WIDTH as f32 * zoom).round() as u32,
        (HEIGHT as f32 * zoom).round() as u32,
    )
}

/// The size of a plugin window, as the panel sees it.
pub struct Sizing {
    /// In use, as a factor of the panel's own size.
    pub zoom: Arc<Level>,
    /// Asked for by the panel in this frame.
    pub wanted: Option<f32>,
    /// While the corner is dragged: its distance from the pointer and the display's scale.
    pub grab: Option<(f32, f32, f32)>,
}

impl Default for Sizing {
    fn default() -> Self {
        let zoom = Level::default();
        zoom.set(1.0);
        Self {
            zoom: Arc::new(zoom),
            wanted: None,
            grab: None,
        }
    }
}

/// The editor nih-plug opens.
pub struct PanelEditor {
    panel: Arc<Mutex<Panel>>,
    window: Window,
    zoom: Arc<Level>,
    /// The host's display scale as bits, 0 until it names one.
    scale: AtomicU32,
}

impl PanelEditor {
    pub fn new(panel: Panel) -> Self {
        if !STANDALONE.load(Relaxed) {
            panel.sizing.zoom.set(Remembered::load().plugin);
        }
        Self {
            window: panel.keyboard.window.clone(),
            zoom: panel.sizing.zoom.clone(),
            panel: Arc::new(Mutex::new(panel)),
            scale: AtomicU32::new(0),
        }
    }
}

/// baseview uses an older version of the window handle types than nih-plug.
struct Parent(ParentWindowHandle);

// SAFETY: passes on the handle the host gave, which stays valid while the editor is open.
unsafe impl HasRawWindowHandle for Parent {
    fn raw_window_handle(&self) -> RawWindowHandle {
        match self.0 {
            ParentWindowHandle::X11Window(window) => {
                let mut handle = raw_window_handle::XcbWindowHandle::empty();
                handle.window = window;
                RawWindowHandle::Xcb(handle)
            }
            ParentWindowHandle::AppKitNsView(view) => {
                let mut handle = raw_window_handle::AppKitWindowHandle::empty();
                handle.ns_view = view;
                RawWindowHandle::AppKit(handle)
            }
            ParentWindowHandle::Win32Hwnd(window) => {
                let mut handle = raw_window_handle::Win32WindowHandle::empty();
                handle.hwnd = window;
                RawWindowHandle::Win32(handle)
            }
        }
    }
}

struct Open {
    window: Window,
    handle: WindowHandle,
}

// SAFETY: hosts open and close the editor on the same thread; the trait just cannot say so.
unsafe impl Send for Open {}

impl Drop for Open {
    fn drop(&mut self) {
        // Neither the keyboard hook nor the frame may use the window after this.
        frame::detach();
        keyboard::release(self.window.swap(0, Relaxed));
        self.handle.close();
    }
}

impl Editor for PanelEditor {
    fn spawn(
        &self,
        parent: ParentWindowHandle,
        context: Arc<dyn GuiContext>,
    ) -> Box<dyn Any + Send> {
        let (width, height) = self.size();
        let scale = match self.scale.load(Relaxed) {
            // The wrappers size the host's window for a scale of 1 if the host names none.
            0 if cfg!(not(target_os = "macos")) => WindowScalePolicy::ScaleFactor(1.0),
            0 => WindowScalePolicy::SystemScaleFactor,
            bits => WindowScalePolicy::ScaleFactor(f32::from_bits(bits) as f64),
        };
        let options = WindowOpenOptions {
            title: "LovelySix".to_string(),
            size: Size::new(width as f64, height as f64),
            scale,
            gl_config: Some(GlConfig {
                version: (3, 2),
                red_bits: 8,
                blue_bits: 8,
                green_bits: 8,
                alpha_bits: 8,
                depth_bits: 24,
                stencil_bits: 8,
                samples: None,
                srgb: true,
                double_buffer: true,
                vsync: true,
                ..Default::default()
            }),
        };
        let standalone = context.plugin_api() == PluginApi::Standalone;
        let zoom = self.zoom.clone();
        let handle = EguiWindow::open_parented(
            &Parent(parent),
            options,
            Default::default(),
            self.panel.clone(),
            |ctx, queue, _| {
                queue.design_size(vec2(WIDTH as f32, HEIGHT as f32));
                ctx.options_mut(|o| o.zoom_with_keyboard = false);
            },
            move |ctx, _, panel: &mut Arc<Mutex<Panel>>| {
                // The meters and lamps always move.
                ctx.request_repaint();
                let wanted = {
                    let mut panel = panel.lock().unwrap_or_else(PoisonError::into_inner);
                    draw(ctx, &ParamSetter::new(context.as_ref()), &mut panel);
                    panel.sizing.wanted.take()
                };
                if let Some(wanted) = wanted {
                    // The wrapper asks `size()` during the request, so the new size goes first.
                    let old = zoom.get();
                    zoom.set(wanted);
                    if context.request_resize() {
                        let (width, height) = pixels(wanted);
                        let size = vec2(width as f32, height as f32);
                        ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
                    } else {
                        zoom.set(old);
                    }
                }
            },
        );
        let window = keyboard::panel_in(parent);
        self.window.store(window, Relaxed);
        if standalone {
            frame::attach(parent, window);
        }
        Box::new(Open {
            window: self.window.clone(),
            handle,
        })
    }

    fn size(&self) -> (u32, u32) {
        pixels(self.zoom.get())
    }

    fn set_scale_factor(&self, factor: f32) -> bool {
        // An open window keeps its scale.
        if self.window.load(Relaxed) != 0 || !factor.is_finite() || factor <= 0.0 {
            return false;
        }
        self.scale.store(factor.to_bits(), Relaxed);
        true
    }

    // The panel is redrawn all the time anyway.
    fn param_value_changed(&self, _: &str, _: f32) {}

    fn param_modulation_changed(&self, _: &str, _: f32) {}

    fn param_values_changed(&self) {}
}

/// The app's frame: keeps the panel's shape while it is resized, and the panel in it.
#[cfg(windows)]
mod frame {
    use std::sync::atomic::{AtomicIsize, Ordering::Relaxed};

    use nih_plug::prelude::ParentWindowHandle;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        ExcludeClipRect, FillRect, GetStockObject, RedrawWindow, RestoreDC, SaveDC, SelectClipRgn,
        SetDCBrushColor, DC_BRUSH, HDC, RDW_ERASE, RDW_ERASENOW, RDW_INVALIDATE,
    };
    use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallWindowProcW, DefWindowProcW, GetClientRect, GetWindowRect, IsZoomed, SetWindowLongPtrW,
        SetWindowPos, GWLP_WNDPROC, MINMAXINFO, SIZE_MINIMIZED, SWP_NOACTIVATE, SWP_NOZORDER,
        WMSZ_BOTTOM, WMSZ_BOTTOMLEFT, WMSZ_LEFT, WMSZ_RIGHT, WMSZ_TOP, WMSZ_TOPLEFT, WMSZ_TOPRIGHT,
        WM_ERASEBKGND, WM_EXITSIZEMOVE, WM_GETMINMAXINFO, WM_SIZE, WM_SIZING, WNDPROC,
    };

    use super::{Remembered, HEIGHT, SMALLEST, WIDTH};
    use crate::editor::theme::CHASSIS;

    // An app has one window.
    static PANEL: AtomicIsize = AtomicIsize::new(0);
    static ORIGINAL: AtomicIsize = AtomicIsize::new(0);

    pub fn attach(parent: ParentWindowHandle, panel: isize) {
        let ParentWindowHandle::Win32Hwnd(frame) = parent else {
            return;
        };
        if panel == 0 {
            return;
        }
        PANEL.store(panel, Relaxed);
        // SAFETY: `frame` is the app's own window, and `handle` passes everything on to the
        // procedure it had.
        unsafe {
            let original = SetWindowLongPtrW(frame as HWND, GWLP_WNDPROC, handle as *const () as _);
            ORIGINAL.store(original, Relaxed);
        }
    }

    pub fn detach() {
        PANEL.store(0, Relaxed);
    }

    fn client(window: HWND) -> (i32, i32) {
        let mut r = RECT::default();
        // SAFETY: `r` is valid for writing.
        unsafe { GetClientRect(window, &mut r) };
        (r.right, r.bottom)
    }

    /// Width and height of title and borders.
    fn borders(window: HWND) -> (i32, i32) {
        let mut r = RECT::default();
        // SAFETY: `r` is valid for writing.
        unsafe { GetWindowRect(window, &mut r) };
        let (w, h) = client(window);
        (r.right - r.left - w, r.bottom - r.top - h)
    }

    /// The largest rectangle of the panel's shape in the middle of the frame.
    fn place(width: i32, height: i32) -> (i32, i32, i32, i32) {
        let scale = (width as f32 / WIDTH as f32).min(height as f32 / HEIGHT as f32);
        // A pixel lost to rounding is not worth a border.
        let snap = |size: f32, room: i32| {
            let size = size.round() as i32;
            if (room - size).abs() <= 2 {
                room
            } else {
                size
            }
        };
        let w = snap(WIDTH as f32 * scale, width);
        let h = snap(HEIGHT as f32 * scale, height);
        ((width - w) / 2, (height - h) / 2, w, h)
    }

    /// Gives the frame being dragged at `edge` the panel's shape.
    fn keep_shape(r: &mut RECT, edge: u32, (extra_w, extra_h): (i32, i32)) {
        let across = (r.right - r.left - extra_w) as f32 / WIDTH as f32;
        let down = (r.bottom - r.top - extra_h) as f32 / HEIGHT as f32;
        let scale = match edge {
            WMSZ_LEFT | WMSZ_RIGHT => across,
            WMSZ_TOP | WMSZ_BOTTOM => down,
            _ => across.max(down),
        }
        .max(SMALLEST);
        let w = (WIDTH as f32 * scale).round() as i32 + extra_w;
        let h = (HEIGHT as f32 * scale).round() as i32 + extra_h;
        if matches!(edge, WMSZ_LEFT | WMSZ_TOPLEFT | WMSZ_BOTTOMLEFT) {
            r.left = r.right - w;
        } else {
            r.right = r.left + w;
        }
        if matches!(edge, WMSZ_TOP | WMSZ_TOPLEFT | WMSZ_TOPRIGHT) {
            r.top = r.bottom - h;
        } else {
            r.bottom = r.top + h;
        }
    }

    unsafe extern "system" fn handle(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        // SAFETY: the value came from the window itself. `None` is a valid procedure too.
        let original: WNDPROC = unsafe { std::mem::transmute(ORIGINAL.load(Relaxed)) };
        let pass_on = || {
            // SAFETY: the arguments of this very message.
            unsafe {
                match original {
                    Some(_) => CallWindowProcW(original, window, message, wparam, lparam),
                    None => DefWindowProcW(window, message, wparam, lparam),
                }
            }
        };
        let panel = PANEL.load(Relaxed) as HWND;
        if panel.is_null() {
            return pass_on();
        }
        match message {
            WM_SIZING => {
                // SAFETY: for this message Windows passes a rectangle to adjust.
                let r = unsafe { &mut *(lparam as *mut RECT) };
                keep_shape(r, wparam as u32, borders(window));
                1
            }
            WM_GETMINMAXINFO => {
                let result = pass_on();
                let (w, h) = borders(window);
                // SAFETY: for this message Windows passes this structure to fill in.
                let limits = unsafe { &mut *(lparam as *mut MINMAXINFO) };
                limits.ptMinTrackSize.x = (WIDTH as f32 * SMALLEST) as i32 + w;
                limits.ptMinTrackSize.y = (HEIGHT as f32 * SMALLEST) as i32 + h;
                result
            }
            WM_SIZE => {
                let result = pass_on();
                if wparam as u32 != SIZE_MINIMIZED {
                    let (width, height) = client(window);
                    let (x, y, w, h) = place(width, height);
                    // SAFETY: both windows belong to this thread.
                    unsafe {
                        SetWindowPos(
                            panel,
                            std::ptr::null_mut(),
                            x,
                            y,
                            w,
                            h,
                            SWP_NOZORDER | SWP_NOACTIVATE,
                        );
                        let now = RDW_INVALIDATE | RDW_ERASE | RDW_ERASENOW;
                        RedrawWindow(window, std::ptr::null(), std::ptr::null_mut(), now);
                    }
                }
                result
            }
            WM_ERASEBKGND => {
                // Whatever a maximised frame leaves around the panel continues its colour.
                let (width, height) = client(window);
                let (x, y, w, h) = place(width, height);
                let all = RECT {
                    left: 0,
                    top: 0,
                    right: width,
                    bottom: height,
                };
                let [r, g, b, _] = CHASSIS.to_array().map(u32::from);
                // SAFETY: for this message `wparam` is a drawing context.
                unsafe {
                    let hdc = wparam as HDC;
                    // The window keeps its context, so what is excluded now would stay excluded.
                    let saved = SaveDC(hdc);
                    SelectClipRgn(hdc, std::ptr::null_mut());
                    ExcludeClipRect(hdc, x, y, x + w, y + h);
                    SetDCBrushColor(hdc, r | g << 8 | b << 16);
                    FillRect(hdc, &all, GetStockObject(DC_BRUSH));
                    RestoreDC(hdc, saved);
                }
                1
            }
            WM_EXITSIZEMOVE => {
                // SAFETY: plain questions about a window of this thread.
                let (maximised, dpi) = unsafe { (IsZoomed(window) != 0, GetDpiForWindow(window)) };
                if !maximised && dpi > 0 {
                    let scale = client(window).0 as f32 / WIDTH as f32;
                    Remembered::update(|sizes| sizes.app = scale / (dpi as f32 / 96.0));
                }
                pass_on()
            }
            _ => pass_on(),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
            RECT {
                left,
                top,
                right,
                bottom,
            }
        }

        #[test]
        fn the_frame_keeps_the_panels_shape() {
            for edge in 1..=8 {
                let mut r = rect(100, 100, 2_116, 1_000);
                keep_shape(&mut r, edge, (16, 39));
                let (w, h) = (r.right - r.left - 16, r.bottom - r.top - 39);
                let shape = w as f32 / h as f32;
                assert!((shape - 1.665).abs() < 0.003, "edge {edge}: {w} x {h}");
                // The edges that are not dragged stay put, at least one per direction.
                assert!(r.left == 100 || r.right == 2_116);
                assert!(r.top == 100 || r.bottom == 1_000);
            }
            let mut r = rect(0, 0, 50, 50);
            keep_shape(&mut r, WMSZ_BOTTOM, (16, 39));
            assert_eq!((r.right, r.bottom), (666 + 16, 400 + 39));
        }

        #[test]
        fn the_panel_fills_the_frame_or_sits_in_its_middle() {
            assert_eq!(place(1_332, 800), (0, 0, 1_332, 800));
            assert_eq!(place(1_998, 1_200), (0, 0, 1_998, 1_200));
            assert_eq!(place(1_001, 601), (0, 0, 1_001, 601));
            let (x, y, w, h) = place(2_560, 1_377);
            assert_eq!((y, h), (0, 1_377));
            assert_eq!((x, w), (133, 2_293));
        }
    }
}

#[cfg(not(windows))]
mod frame {
    use nih_plug::prelude::ParentWindowHandle;

    pub fn attach(_: ParentWindowHandle, _: isize) {}

    pub fn detach() {}
}
