//! Types a preset name into the real panel window, inside a host that keeps every key for itself.
//!
//! Needs a desktop and OpenGL, so it runs only when asked for:
//! `cargo test --release -p lovelysix-plugin --test typing -- --ignored`
#![cfg(windows)]

use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::time::{Duration, Instant};

use lovelysix_plugin::editor::{open, Panel};
use lovelysix_plugin::params::SynthParams;
use lovelysix_plugin::shared::Shared;
use nih_plug::prelude::*;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus, VK_RETURN};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, PeekMessageW, PostMessageW, MSG, PM_REMOVE,
    WM_KEYDOWN, WM_KEYFIRST, WM_KEYLAST, WM_KEYUP, WS_CLIPCHILDREN, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_POPUP, WS_VISIBLE,
};

struct Context;

impl GuiContext for Context {
    fn plugin_api(&self) -> PluginApi {
        PluginApi::Vst3
    }

    fn request_resize(&self) -> bool {
        true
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

/// Runs the host's message loop for a while. Returns the keys the host took for itself.
fn run(milliseconds: u64) -> Vec<usize> {
    let end = Instant::now() + Duration::from_millis(milliseconds);
    let mut taken = Vec::new();
    while Instant::now() < end {
        // SAFETY: an ordinary message loop.
        unsafe {
            let mut message: MSG = std::mem::zeroed();
            // The clock counts here too: slow frames make the panel's timer fill the queue.
            while Instant::now() < end
                && PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) != 0
            {
                if (WM_KEYFIRST..=WM_KEYLAST).contains(&message.message) {
                    if message.message == WM_KEYDOWN {
                        taken.push(message.wParam);
                    }
                } else {
                    DispatchMessageW(&message);
                }
            }
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    taken
}

/// Presses a key the way Windows does: on whichever window has the focus.
fn press(key: usize) -> Vec<usize> {
    // SAFETY: posting to a window of this thread.
    unsafe { PostMessageW(GetFocus(), WM_KEYDOWN, key, 1) };
    let mut taken = run(40);
    // SAFETY: as above.
    unsafe { PostMessageW(GetFocus(), WM_KEYUP, key, 0xC000_0001) };
    taken.extend(run(40));
    taken
}

fn focus() -> HWND {
    // SAFETY: no arguments.
    unsafe { GetFocus() }
}

#[test]
#[ignore = "opens a window"]
fn a_name_can_be_typed_in_a_host_that_takes_all_keys() {
    let folder = std::env::temp_dir().join("lovelysix-typing-test");
    let _ = std::fs::remove_dir_all(&folder);
    // SAFETY: the only test in this file, and nothing else is running yet.
    #[allow(unused_unsafe)]
    unsafe {
        std::env::set_var("LOVELYSIX_PRESETS", &folder)
    };

    let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
    // Off the screen, and never in front of anything.
    // SAFETY: a plain window of a class every Windows has.
    let host = unsafe {
        CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            class.as_ptr(),
            null(),
            WS_POPUP | WS_VISIBLE | WS_CLIPCHILDREN,
            -4_000,
            0,
            1_332,
            800,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        )
    };
    assert!(!host.is_null());
    // SAFETY: a window of this thread.
    unsafe { SetFocus(host) };
    assert_eq!(focus(), host);

    let panel = || {
        Panel::new(
            Arc::new(SynthParams::default()),
            Arc::new(Shared::default()),
        )
    };
    let parent = ParentWindowHandle::Win32Hwnd(host as _);

    // Without a text field the host keeps its keys.
    let editor = open(panel()).unwrap();
    let handle = editor.spawn(parent, Arc::new(Context));
    run(500);
    assert_eq!(focus(), host, "the panel took the focus without need");
    assert_eq!(press(b'A' as usize), [b'A' as usize]);
    drop(handle);
    run(100);

    // With one they reach the panel, and Enter saves.
    let mut typing = panel();
    typing.begin_save();
    let editor = open(typing).unwrap();
    let handle = editor.spawn(parent, Arc::new(Context));
    run(500);
    assert_ne!(focus(), host, "the text field did not get the focus");
    for key in b"LOON 2" {
        assert!(press(*key as usize).is_empty(), "the host took a key");
    }
    press(VK_RETURN as usize);
    run(200);
    let files: Vec<String> = std::fs::read_dir(&folder)
        .unwrap()
        .map(|f| f.unwrap().file_name().to_string_lossy().to_lowercase())
        .collect();
    assert_eq!(files, ["loon 2.json"]);
    assert_eq!(focus(), host, "the host did not get the focus back");
    assert_eq!(press(b'A' as usize), [b'A' as usize]);
    drop(handle);
    run(100);

    // Closing the panel halfway through a name leaves nothing behind.
    let mut typing = panel();
    typing.begin_save();
    let editor = open(typing).unwrap();
    let handle = editor.spawn(parent, Arc::new(Context));
    run(500);
    assert_ne!(focus(), host);
    drop(handle);
    run(100);
    assert_eq!(focus(), host);
    assert_eq!(press(b'A' as usize), [b'A' as usize]);

    // SAFETY: our own window.
    unsafe { DestroyWindow(host) };
    let _ = std::fs::remove_dir_all(&folder);
}
