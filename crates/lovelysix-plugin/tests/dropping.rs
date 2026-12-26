//! Drops a file on the real panel window, the way Explorer does.
//!
//! Needs a desktop and OpenGL, so it runs only when asked for:
//! `cargo test --release -p lovelysix-plugin --test dropping -- --ignored`
#![cfg(windows)]

use std::ffi::c_void;
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::time::{Duration, Instant};

use lovelysix_plugin::editor::{open, Panel};
use lovelysix_plugin::params::SynthParams;
use lovelysix_plugin::shared::Shared;
use lovelysix_plugin::waves::Library;
use nih_plug::prelude::*;
use windows_sys::core::{GUID, HRESULT};
use windows_sys::Win32::Foundation::{E_NOTIMPL, POINT, S_OK};
use windows_sys::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, DispatchMessageW, GetPropW, GetWindow, PeekMessageW, GW_CHILD,
    MSG, PM_REMOVE, WS_CLIPCHILDREN, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP, WS_VISIBLE,
};

struct Context;

impl GuiContext for Context {
    fn plugin_api(&self) -> PluginApi {
        PluginApi::Vst3
    }

    fn request_resize(&self) -> bool {
        false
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

/// The start of `IDropTarget`'s method table.
#[repr(C)]
struct TargetTable {
    unknown: [usize; 3],
    enter: unsafe extern "system" fn(*mut c_void, *mut Files, u32, POINT, *mut u32) -> HRESULT,
    over: unsafe extern "system" fn(*mut c_void, u32, POINT, *mut u32) -> HRESULT,
    leave: unsafe extern "system" fn(*mut c_void) -> HRESULT,
    drop: unsafe extern "system" fn(*mut c_void, *mut Files, u32, POINT, *mut u32) -> HRESULT,
}

/// `STGMEDIUM` holding global memory.
#[repr(C)]
struct Medium {
    kind: u32,
    memory: *mut c_void,
    owner: *mut c_void,
}

/// An `IDataObject` that offers one file and nothing else.
#[repr(C)]
struct Files {
    table: *const DataTable,
    path: Vec<u16>,
}

#[repr(C)]
struct DataTable {
    query: unsafe extern "system" fn(*mut Files, *const GUID, *mut *mut c_void) -> HRESULT,
    add: unsafe extern "system" fn(*mut Files) -> u32,
    release: unsafe extern "system" fn(*mut Files) -> u32,
    get: unsafe extern "system" fn(*mut Files, *const u16, *mut Medium) -> HRESULT,
}

unsafe extern "system" fn query(_: *mut Files, _: *const GUID, _: *mut *mut c_void) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "system" fn count(_: *mut Files) -> u32 {
    1
}

/// Writes a `DROPFILES` block: a 20-byte header, then the path and two zeros in UTF-16.
unsafe extern "system" fn get(this: *mut Files, format: *const u16, out: *mut Medium) -> HRESULT {
    const CF_HDROP: u16 = 15;
    const TYMED_HGLOBAL: u32 = 1;
    if *format != CF_HDROP {
        return E_NOTIMPL;
    }
    let path = &(*this).path;
    let memory = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, 20 + 2 * (path.len() + 2));
    let to = GlobalLock(memory).cast::<u8>();
    to.cast::<u32>().write(20);
    to.add(16).cast::<u32>().write(1);
    std::ptr::copy_nonoverlapping(path.as_ptr().cast::<u8>(), to.add(20), 2 * path.len());
    GlobalUnlock(memory);
    out.write(Medium {
        kind: TYMED_HGLOBAL,
        memory: memory.cast(),
        owner: null_mut(),
    });
    S_OK
}

static TABLE: DataTable = DataTable {
    query,
    add: count,
    release: count,
    get,
};

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

fn run_until(done: impl Fn() -> bool) -> bool {
    let end = Instant::now() + Duration::from_secs(10);
    while Instant::now() < end {
        // SAFETY: an ordinary message loop.
        unsafe {
            let mut message: MSG = std::mem::zeroed();
            // Drawing takes longer than the timer that asks for it, so the queue may never be empty.
            for _ in 0..8 {
                if PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) == 0 {
                    break;
                }
                DispatchMessageW(&message);
            }
        }
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    false
}

#[test]
#[ignore = "opens a window"]
fn a_file_dropped_on_the_window_is_imported() {
    let folder = std::env::temp_dir().join("lovelysix-dropping-test");
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(folder.join("My Waves")).unwrap();
    // The only test in this file, and nothing else is running yet.
    std::env::set_var("LOVELYSIX_SETTINGS", folder.join("settings"));
    std::env::set_var("LOVELYSIX_PRESETS", folder.join("presets"));
    std::env::set_var("LOVELYSIX_WAVES", folder.join("waveforms"));
    let file = folder.join("My Waves").join("w1_Ramp_XY.ws6");
    let ramp: Vec<u8> = (0..4_096i32)
        .flat_map(|i| ((i - 2_048) as i16 * 15).to_le_bytes())
        .collect();
    std::fs::write(&file, ramp).unwrap();

    // SAFETY: a plain window of a class every Windows has, off the screen.
    let host = unsafe {
        CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
            wide("STATIC").as_ptr(),
            null(),
            WS_POPUP | WS_VISIBLE | WS_CLIPCHILDREN,
            -6_000,
            0,
            1_400,
            900,
            null_mut(),
            null_mut(),
            null_mut(),
            null(),
        )
    };
    assert!(!host.is_null());
    let editor = open(Panel::new(
        Arc::new(SynthParams::default()),
        Arc::new(Shared::default()),
    ))
    .unwrap();
    let handle = editor.spawn(ParentWindowHandle::Win32Hwnd(host as _), Arc::new(Context));
    let start = Instant::now();
    run_until(|| start.elapsed() > Duration::from_millis(500));

    drop_file(host, &file);
    let arrived = run_until(|| !Library::open().waves.is_empty());
    assert!(arrived, "nothing was imported");
    let library = Library::open();
    assert_eq!(library.waves[0].name, "01 Ramp");
    assert_eq!(library.waves[0].pack, "My Waves");

    drop(handle);
    // SAFETY: our own window.
    unsafe { DestroyWindow(host) };
    let _ = std::fs::remove_dir_all(&folder);
}

fn drop_file(host: windows_sys::Win32::Foundation::HWND, file: &Path) {
    let mut data = Files {
        table: &TABLE,
        path: file.to_string_lossy().encode_utf16().collect(),
    };
    let at = POINT { x: -5_400, y: 400 };
    // SAFETY: `RegisterDragDrop` leaves the window's `IDropTarget` in this property, and the window
    // belongs to this thread. The calls follow the order of a real drag.
    unsafe {
        let window = GetWindow(host, GW_CHILD);
        let target = GetPropW(window, wide("OleDropTargetInterface").as_ptr());
        assert!(!target.is_null(), "the window takes no drops");
        let table = &**target.cast::<*const TargetTable>();
        let mut effect = 1;
        assert_eq!((table.enter)(target, &mut data, 1, at, &mut effect), S_OK);
        assert_eq!(effect, 1, "the pointer would show a stop sign");
        assert_eq!((table.over)(target, 1, at, &mut effect), S_OK);
        assert_eq!(effect, 1);
        assert_eq!((table.drop)(target, &mut data, 0, at, &mut effect), S_OK);
        assert_eq!(effect, 1, "the file was not taken");
    }
}
