//! Narrowly-scoped WebView2 AcceleratorKeyPressed handling for rune-shell.
//!
//! Wry 0.58.2 does not expose the WebView2 AcceleratorKeyPressed event. When a
//! WebView2 child HWND has focus, Rune's window-level key capture never sees
//! key presses, so native shortcuts are lost. This crate registers a per-
//! webview ICoreWebView2Controller AcceleratorKeyPressed handler.
//!
//! Safety / scope:
//! - Unsafe COM is isolated here; rune-shell keeps `#![forbid(unsafe_code)]`.
//! - No remote IPC. No injected scripts. No system-wide hooks (no
//!   RegisterHotKey). Attached only to this app's WebView2 controllers.
//! - Caller decides which chords to handle. Only matched chords are marked
//!   `Handled=true`, and only after `SetHandled` succeeds; non-matching
//!   input is left untouched.
//! - Registration token is removed on drop.

#[cfg(windows)]
mod windows_impl {
    use std::panic::{catch_unwind, AssertUnwindSafe};

    use webview2_com::{AcceleratorKeyPressedEventHandler, Microsoft::Web::WebView2::Win32::*};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyState, SetFocus, VK_CONTROL, VK_LWIN, VK_RWIN, VK_SHIFT,
    };
    use wry::{WebView, WebViewExtWindows};

    /// A key event observed by WebView2's AcceleratorKeyPressed. All fields are
    /// plain data so the caller can make a pure chord decision.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct AcceleratorKeyEvent {
        /// Win32 virtual key (VK_*). For letter keys, this is the uppercase
        /// ASCII value ('T', 'W', ...).
        pub virtual_key: u32,
        /// True for KEY_DOWN / SYSTEM_KEY_DOWN.
        pub is_key_down: bool,
        /// True when the key was already down before this event (auto-repeat),
        /// from lParam bit 30.
        pub is_repeat: bool,
        pub ctrl: bool,
        pub alt: bool,
        pub shift: bool,
        /// Windows logo key (either side). Included so callers can reject
        /// chords that include it.
        pub logo: bool,
    }

    /// What the caller wants done for a key event.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum AcceleratorDecision {
        /// Not an app chord: leave the event untouched.
        Ignore,
        /// App chord, but do not dispatch (e.g. auto-repeat). Consume it so the
        /// webview/page does not also process it.
        Consume,
        /// App chord: consume it and dispatch the app action after SetHandled
        /// succeeds.
        Dispatch,
    }

    fn key_down(vk: i32) -> bool {
        // High-order bit set => key is down.
        unsafe { GetKeyState(vk) as u16 & 0x8000 != 0 }
    }

    fn mods_from_lparam(lparam: i32) -> (bool, bool, bool, bool) {
        // lParam bit 29 is the context/alt code (1 = alt down).
        let alt = (lparam & (1 << 29)) != 0;
        let ctrl = key_down(VK_CONTROL.0 as i32);
        let shift = key_down(VK_SHIFT.0 as i32);
        let logo = key_down(VK_LWIN.0 as i32) || key_down(VK_RWIN.0 as i32);
        (ctrl, alt, shift, logo)
    }

    /// Per-webview registration. Removes the AcceleratorKeyPressed token on
    /// drop. Drop this BEFORE dropping the WebView so the controller is still
    /// alive when removing the handler.
    pub struct AcceleratorRegistration {
        controller: ICoreWebView2Controller,
        token: i64,
    }

    /// Best-effort Win32 focus for a WebView2 child. Only focuses when the
    /// app's top-level window is already foreground, to avoid stealing focus
    /// from another application. Sets focus on the controller's parent HWND
    /// (the Wry container window), which triggers the container's WM_SETFOCUS
    /// to focus the WebView2 document, then issues MoveFocus as a WebView2-level
    /// fallback. Returns true only when focus is verified or MoveFocus succeeds.
    /// No-op on failure; never panics.
    pub fn focus_webview(webview: &WebView) -> bool {
        use windows::Win32::Foundation::HWND;
        use windows::Win32::System::Threading::GetCurrentThreadId;
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
        use windows::Win32::UI::WindowsAndMessaging::{
            GetAncestor, GetForegroundWindow, GetWindowThreadProcessId, IsChild, GA_ROOT,
        };

        let controller = webview.controller();
        unsafe {
            let mut parent = HWND::default();
            if controller.ParentWindow(&mut parent).is_err() || parent.0.is_null() {
                return false;
            }

            let root = GetAncestor(parent, GA_ROOT);
            let root = if root.0.is_null() { parent } else { root };
            let foreground = GetForegroundWindow();
            if foreground.0.is_null() || (foreground != root && !IsChild(root, foreground).as_bool()) {
                // Never steal focus from another app/window.
                return false;
            }

            let mut root_thread = 0u32;
            GetWindowThreadProcessId(root, Some(&mut root_thread));
            if root_thread == 0 || root_thread != GetCurrentThreadId() {
                // Only focus from the owning UI thread.
                return false;
            }

            let _ = SetFocus(Some(parent));
            let current = GetFocus();
            let focus_in_container = current == parent || IsChild(parent, current).as_bool();
            let move_ok = controller
                .MoveFocus(COREWEBVIEW2_MOVE_FOCUS_REASON_PROGRAMMATIC)
                .is_ok();

            // Truthful result: verified Win32 focus in container subtree, or
            // MoveFocus succeeded (WebView2-level) after an explicit foreground
            // and thread check.
            focus_in_container || move_ok
        }
    }

    impl Drop for AcceleratorRegistration {
        fn drop(&mut self) {
            // Best-effort removal. If the controller is already gone/closing,
            // ignore the error; dropping in that state must not panic.
            unsafe {
                let _ = self.controller.remove_AcceleratorKeyPressed(self.token);
            }
        }
    }

    // Intentionally NOT Send/Sync: ICoreWebView2Controller is an STA COM
    // object. rune-shell stores registrations in a UI-thread thread_local and
    // drops them on that same UI thread.

    /// Register an AcceleratorKeyPressed handler on `webview`.
    ///
    /// `decide` is called on the WebView2 UI thread for key-down/system
    /// key-down events. Return `Ignore` to leave input untouched,
    /// `Consume` to mark handled with no dispatch, or `Dispatch` to mark
    /// handled and then call `dispatch`.
    ///
    /// Ordering/safety: for Consume/Dispatch we call `SetHandled(true)` first;
    /// the action is dispatched only if `SetHandled` succeeds. This prevents
    /// duplicate handling (both app and WebView2). COM arg read failures are
    /// treated as Ignore. Panics are caught at the FFI boundary.
    pub fn register<D, F>(
        webview: &WebView,
        decide: D,
        dispatch: F,
    ) -> Result<AcceleratorRegistration, String>
    where
        D: Fn(&AcceleratorKeyEvent) -> AcceleratorDecision + 'static,
        F: Fn(AcceleratorKeyEvent) + 'static,
    {
        let controller = webview.controller();
        let handler = AcceleratorKeyPressedEventHandler::create(Box::new(
            move |_controller, args| {
                let result = catch_unwind(AssertUnwindSafe(|| {
                    let Some(args) = args else {
                        return;
                    };

                    let mut kind = COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN;
                    if unsafe { args.KeyEventKind(&mut kind) }.is_err() {
                        return;
                    }
                    let is_key_down = matches!(
                        kind,
                        COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
                            | COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN
                    );
                    if !is_key_down {
                        return;
                    }

                    let mut vk = 0u32;
                    if unsafe { args.VirtualKey(&mut vk) }.is_err() {
                        return;
                    }
                    let mut lparam = 0i32;
                    if unsafe { args.KeyEventLParam(&mut lparam) }.is_err() {
                        return;
                    }
                    let is_repeat = (lparam & (1 << 30)) != 0;

                    let (ctrl, alt, shift, logo) = mods_from_lparam(lparam);
                    let ev = AcceleratorKeyEvent {
                        virtual_key: vk,
                        is_key_down,
                        is_repeat,
                        ctrl,
                        alt,
                        shift,
                        logo,
                    };

                    let decision = decide(&ev);
                    match decision {
                        AcceleratorDecision::Ignore => {}
                        AcceleratorDecision::Consume => {
                            let _ = unsafe { args.SetHandled(true) };
                        }
                        AcceleratorDecision::Dispatch => {
                            if unsafe { args.SetHandled(true) }.is_ok() {
                                dispatch(ev);
                            }
                        }
                    }
                }));
                if result.is_err() {
                    eprintln!("RUNE_SHELL accelerator handler panicked; event ignored");
                }
                Ok(())
            },
        ));

        let mut token = 0i64;
        unsafe { controller.add_AcceleratorKeyPressed(&handler, &mut token) }
            .map_err(|e| format!("add_AcceleratorKeyPressed failed: {e}"))?;
        Ok(AcceleratorRegistration { controller, token })
    }
}

#[cfg(windows)]
pub use windows_impl::{
    focus_webview, register, AcceleratorDecision, AcceleratorKeyEvent, AcceleratorRegistration,
};

/// Non-Windows stub: WebView2 accelerator handling is Windows-only.
#[cfg(not(windows))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AcceleratorKeyEvent {
    pub virtual_key: u32,
    pub is_key_down: bool,
    pub is_repeat: bool,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub logo: bool,
}

#[cfg(not(windows))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AcceleratorDecision {
    Ignore,
    Consume,
    Dispatch,
}

#[cfg(not(windows))]
pub struct AcceleratorRegistration;

#[cfg(not(windows))]
pub fn register<D, F>(
    _webview: &wry::WebView,
    _decide: D,
    _dispatch: F,
) -> Result<AcceleratorRegistration, String>
where
    D: Fn(&AcceleratorKeyEvent) -> AcceleratorDecision + 'static,
    F: Fn(AcceleratorKeyEvent) + 'static,
{
    Err("WebView2 AcceleratorKeyPressed is only supported on Windows".to_string())
}

#[cfg(not(windows))]
pub fn focus_webview(_webview: &wry::WebView) -> bool {
    false
}
