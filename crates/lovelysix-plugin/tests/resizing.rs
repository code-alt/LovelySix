//! Drags the corner of the real panel window, inside a host window that agrees or refuses.
//!
//! Needs a desktop and OpenGL, so it runs only when asked for:
//! `cargo test --release -p lovelysix-plugin --test resizing -- --ignored`
#![cfg(windows)]

use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;
use std::time::{Duration, Instant};

use lovelysix_plugin::editor::{open, Panel};
use lovelysix_plugin::params::SynthParams;
use lovelysix_plugin::shared::Shared;
use nih_plug::prelude::*;
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::UI::Controls::WM_MOUSELEAVE;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, GetClientRect, GetWindow, PeekMessageW,
    PostMessageW, GW_CHILD, MSG, PM_REMOVE, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WS_CLIPCHILDREN, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP, WS_VISIBLE,
};

struct Context {
    agrees: AtomicBool,
}

impl GuiContext for Context {
    fn plugin_api(&self) -> PluginApi {
        PluginApi::Vst3
    }

    fn request_resize(&self) -> bool {
        self.agrees.load(Relaxed)
    }

    unsafe fn raw_begin_set_parameter(&self, _: ParamPtr) {}

    unsafe fn raw_set_parameter_normalized(&self, _: ParamPtr, _: f32) {}

    unsafe fn raw_end_set_parameter(&self, _: ParamPtr) {}

    fn get_state(&self) -> PluginState {
        unreachable!()
    }

    fn set_state(&self, _: PluginState) {
        unreachable!()
    }
}

fn run(milliseconds: u64) {
    let end = Instant::now() + Duration::from_millis(milliseconds);
    while Instant::now() < end {
        // SAFETY: an ordinary message loop.
        unsafe {
            let mut message: MSG = std::mem::zeroed();
            while Instant::now() < end
                && PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) != 0
            {
                // The real pointer is somewhere else.
                if message.message != WM_MOUSELEAVE {
                    DispatchMessageW(&message);
                }
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn size(window: HWND) -> (i32, i32) {
    let mut r = RECT::default();
    // SAFETY: `r` is valid for writing.
    unsafe { GetClientRect(window, &mut r) };
    (r.right, r.bottom)
}

fn mouse(window: HWND, message: u32, x: i32, y: i32) {
    let at = (y as isize) << 16 | (x as isize & 0xFFFF);
    // SAFETY: posting to a window of this thread.
    unsafe { PostMessageW(window, message, usize::from(message != WM_LBUTTONUP), at) };
    run(60);
}

/// Drags the panel's bottom right corner by this much.
fn drag(window: HWND, dx: i32, dy: i32) {
    let (w, h) = size(window);
    let (x, y) = (w - 5, h - 5);
    mouse(window, WM_MOUSEMOVE, x, y);
    mouse(window, WM_LBUTTONDOWN, x, y);
    for i in 1..=5 {
        mouse(window, WM_MOUSEMOVE, x + dx * i / 5, y + dy * i / 5);
    }
    mouse(window, WM_LBUTTONUP, x + dx, y + dy);
    run(100);
}

#[test]
#[ignore = "opens a window"]
fn dragging_the_corner_resizes_the_window() {
    let folder = std::env::temp_dir().join("lovelysix-resizing-test");
    let _ = std::fs::remove_dir_all(&folder);
    // SAFETY: the only test in this file, and nothing else is running yet.
    #[allow(unused_unsafe)]
    unsafe {
        std::env::set_var("LOVELYSIX_SETTINGS", &folder)
    };
    let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
    // SAFETY: a plain window of a class every Windows has, off the screen.
    let host = unsafe {
        CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            class.as_ptr(),
            null(),
            WS_POPUP | WS_VISIBLE | WS_CLIPCHILDREN,
            -6_000,
            0,
            3_000,
            2_000,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        )
    };
    assert!(!host.is_null());
    let parent = ParentWindowHandle::Win32Hwnd(host as _);
    let panel = || {
        Panel::new(
            Arc::new(SynthParams::default()),
            Arc::new(Shared::default()),
        )
    };
    let context = Arc::new(Context {
        agrees: AtomicBool::new(true),
    });

    let editor = open(panel()).unwrap();
    assert_eq!(editor.size(), (1_332, 800));
    let handle = editor.spawn(parent, context.clone());
    run(500);
    // SAFETY: the host window exists.
    let window = unsafe { GetWindow(host, GW_CHILD) };
    assert_eq!(size(window), (1_332, 800));

    let near = |(w, h): (i32, i32), (x, y): (i32, i32)| (w - x).abs() <= 6 && (h - y).abs() <= 6;
    drag(window, 333, 200);
    assert!(near(size(window), (1_665, 1_000)), "{:?}", size(window));
    let (w, h) = editor.size();
    assert_eq!(
        (w as i32, h as i32),
        size(window),
        "the host was told another size"
    );

    // The corner is still where the pointer finds it, at the new scale.
    drag(window, -666, -400);
    assert!(near(size(window), (999, 600)), "{:?}", size(window));

    // Not smaller than half.
    drag(window, -900, -560);
    assert_eq!(size(window), (666, 400));

    // A host that refuses keeps its window.
    context.agrees.store(false, Relaxed);
    drag(window, 300, 200);
    assert_eq!(size(window), (666, 400));
    assert_eq!(editor.size(), (666, 400));
    context.agrees.store(true, Relaxed);
    drag(window, 333, 200);
    assert!(near(size(window), (999, 600)), "{:?}", size(window));
    let last = editor.size();
    drop(handle);
    run(100);

    // The next window opens in the size of the last.
    assert_eq!(open(panel()).unwrap().size(), last);

    // SAFETY: our own window.
    unsafe { DestroyWindow(host) };
    let _ = std::fs::remove_dir_all(&folder);
}
