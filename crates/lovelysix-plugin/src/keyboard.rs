//! Getting key presses to the panel.
//!
//! The panel is a child window inside the host's. Windows sends keys to the one window that has the
//! focus, and never moves the focus to a child by itself. So the panel has to ask for it:
//!
//! - In the app it takes the focus whenever the app has it, because the computer keyboard plays
//!   notes there.
//! - In a host it takes the focus only while a name is being typed, and gives it back afterwards, so
//!   the host's own shortcuts keep working. Hosts may also pick keys out of their message queue for
//!   those shortcuts before any window sees them; meanwhile a hook delivers them to the panel.

use std::any::Any;
use std::sync::atomic::{AtomicIsize, Ordering::Relaxed};
use std::sync::Arc;

use nih_plug::prelude::*;

/// The panel's window while it is open, 0 otherwise.
pub type Window = Arc<AtomicIsize>;

/// An editor that notes down which window it opened.
pub struct Tracked {
    pub inner: Box<dyn Editor>,
    pub window: Window,
}

struct Open {
    window: Window,
    _inner: Box<dyn Any + Send>,
}

impl Drop for Open {
    fn drop(&mut self) {
        // Runs before the window closes. No hook may outlive it.
        platform::give_back(self.window.swap(0, Relaxed));
    }
}

impl Editor for Tracked {
    fn spawn(
        &self,
        parent: ParentWindowHandle,
        context: Arc<dyn GuiContext>,
    ) -> Box<dyn Any + Send> {
        let inner = self.inner.spawn(parent, context);
        self.window.store(platform::panel_in(parent), Relaxed);
        Box::new(Open {
            window: self.window.clone(),
            _inner: inner,
        })
    }

    fn size(&self) -> (u32, u32) {
        self.inner.size()
    }

    fn set_scale_factor(&self, factor: f32) -> bool {
        self.inner.set_scale_factor(factor)
    }

    fn param_value_changed(&self, id: &str, normalized_value: f32) {
        self.inner.param_value_changed(id, normalized_value);
    }

    fn param_modulation_changed(&self, id: &str, modulation_offset: f32) {
        self.inner.param_modulation_changed(id, modulation_offset);
    }

    fn param_values_changed(&self) {
        self.inner.param_values_changed();
    }
}

/// Keeps the focus where it belongs. Lives in the panel and is asked once per frame.
#[derive(Default)]
pub struct Keyboard {
    pub window: Window,
    typing: bool,
}

impl Keyboard {
    /// For the app: takes over the focus of the outer window. Returns whether keys arrive here.
    pub fn follow_app(&self) -> bool {
        match self.window.load(Relaxed) {
            0 => true,
            window => platform::adopt(window),
        }
    }

    /// For hosts: `typing` while a text field is open, `clicked` when the panel was clicked.
    pub fn follow_typing(&mut self, typing: bool, clicked: bool) {
        let window = self.window.load(Relaxed);
        if window != 0 {
            if typing && (!self.typing || clicked) {
                platform::take(window);
            } else if !typing && self.typing {
                platform::give_back(window);
            }
        }
        self.typing = typing;
    }
}

#[cfg(windows)]
mod platform {
    use std::cell::Cell;
    use std::ptr::null_mut;

    use nih_plug::prelude::ParentWindowHandle;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, GetAncestor, GetClassNameW, GetWindow, SetWindowsHookExW,
        TranslateMessage, UnhookWindowsHookEx, GA_ROOT, GW_CHILD, GW_HWNDNEXT, HC_ACTION, HHOOK,
        MSG, PM_REMOVE, WH_GETMESSAGE, WM_KEYFIRST, WM_KEYLAST, WM_NULL,
    };

    /// A name being typed on this thread.
    #[derive(Clone, Copy)]
    struct Session {
        window: HWND,
        /// Had the focus before.
        previous: HWND,
        hook: HHOOK,
    }

    thread_local! {
        static SESSION: Cell<Option<Session>> = const { Cell::new(None) };
    }

    /// Finds the window that was just opened inside `parent`.
    pub fn panel_in(parent: ParentWindowHandle) -> isize {
        let ParentWindowHandle::Win32Hwnd(parent) = parent else {
            return 0;
        };
        // SAFETY: the host guarantees that `parent` is a window; the calls accept any other result.
        unsafe {
            let mut child = GetWindow(parent as HWND, GW_CHILD);
            while !child.is_null() {
                let mut name = [0u16; 64];
                let n = GetClassNameW(child, name.as_mut_ptr(), name.len() as i32);
                let name = String::from_utf16_lossy(&name[..n.max(0) as usize]);
                if name.starts_with("Baseview") {
                    return child as isize;
                }
                child = GetWindow(child, GW_HWNDNEXT);
            }
        }
        0
    }

    pub fn adopt(window: isize) -> bool {
        let window = window as HWND;
        // SAFETY: plain calls on the thread that owns `window`.
        unsafe {
            let focus = GetFocus();
            if focus == window {
                return true;
            }
            if !focus.is_null() && focus == GetAncestor(window, GA_ROOT) {
                SetFocus(window);
                return true;
            }
        }
        false
    }

    pub fn take(window: isize) {
        let window = window as HWND;
        let running = SESSION.get().filter(|s| s.window == window);
        // SAFETY: plain calls on the thread that owns `window`. The hook is removed by
        // `give_back`, at the latest when the window closes.
        unsafe {
            let focus = GetFocus();
            if running.is_some() && focus == window {
                return;
            }
            if let Some(old) = SESSION.take() {
                UnhookWindowsHookEx(old.hook);
            }
            SetFocus(window);
            let previous = if focus == window { null_mut() } else { focus };
            SESSION.set(Some(Session {
                window,
                previous,
                hook: SetWindowsHookExW(
                    WH_GETMESSAGE,
                    Some(deliver),
                    null_mut(),
                    GetCurrentThreadId(),
                ),
            }));
        }
    }

    pub fn give_back(window: isize) {
        let window = window as HWND;
        let Some(session) = SESSION.get().filter(|s| s.window == window) else {
            return;
        };
        SESSION.set(None);
        // SAFETY: the hook is ours, and focusing a window that has gone away does nothing.
        unsafe {
            UnhookWindowsHookEx(session.hook);
            if GetFocus() == window && !session.previous.is_null() {
                SetFocus(session.previous);
            }
        }
    }

    /// Sees every message the host takes from its queue. Hands the panel its keys right away and
    /// leaves the host an empty message.
    unsafe extern "system" fn deliver(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code == HC_ACTION as i32 && wparam == PM_REMOVE as usize {
            // SAFETY: for this kind of hook Windows passes a valid message.
            let message = unsafe { &mut *(lparam as *mut MSG) };
            let ours = SESSION.get().is_some_and(|s| s.window == message.hwnd);
            if ours && (WM_KEYFIRST..=WM_KEYLAST).contains(&message.message) {
                let key = *message;
                message.message = WM_NULL;
                // SAFETY: `key` is a complete message for a window of this thread.
                unsafe {
                    TranslateMessage(&key);
                    DispatchMessageW(&key);
                }
            }
        }
        // SAFETY: passes the arguments on unchanged.
        unsafe { CallNextHookEx(null_mut(), code, wparam, lparam) }
    }
}

#[cfg(not(windows))]
mod platform {
    use nih_plug::prelude::ParentWindowHandle;

    pub fn panel_in(_: ParentWindowHandle) -> isize {
        0
    }

    pub fn adopt(_: isize) -> bool {
        true
    }

    pub fn take(_: isize) {}

    pub fn give_back(_: isize) {}
}
