//! Narrowly-scoped WebView2 NavigationStarting/NavigationCompleted handling
//! for rune-shell honest page-load status.
//!
//! Wry's `PageLoadEvent::Finished` does not expose `IsSuccess`, so it cannot
//! distinguish a successful load from a navigation error. This crate registers
//! WebView2 navigation handlers and reports the *proven* completion outcome for
//! the latest main-frame navigation id.
//!
//! Safety / scope:
//! - Unsafe COM is isolated here; rune-shell keeps `#![forbid(unsafe_code)]`.
//! - No remote IPC. No injected scripts. No navigation interception/cancel.
//! - Only the latest started navigation id can report a completion; stale/late
//!   completions are ignored (fail closed, no fabricated status).
//! - Read failures are fail-closed: IsSuccess read failure is never reported as
//!   a confirmed failure; WebErrorStatus read failure never fabricates error 0.
//! - Registration tokens are removed on drop.

#[cfg(windows)]
mod windows_impl {
    use std::panic::{catch_unwind, AssertUnwindSafe};
    use std::sync::{Arc, Mutex};

    use webview2_com::{
        Microsoft::Web::WebView2::Win32::*,
        take_pwstr, NavigationCompletedEventHandler, NavigationStartingEventHandler,
    };
    use windows::core::{BOOL, PWSTR};
    use wry::{WebView, WebViewExtWindows};

    /// Proven outcome of a main-frame NavigationCompleted for the latest
    /// NavigationStarting id observed by this registration.
    ///
    /// `is_success` and `web_error_status` are optional so read failures are
    /// represented honestly (unknown), never fabricated as failure/error 0.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct NavigationCompletedStatus {
        pub navigation_id: u64,
        /// None = IsSuccess could not be read; outcome is unknown.
        /// Some(true/false) = proven WebView2 NavigationCompleted outcome.
        pub is_success: Option<bool>,
        /// None = WebErrorStatus could not be read; do not fabricate 0.
        /// Some(code) = raw COREWEBVIEW2_WEB_ERROR_STATUS value.
        pub web_error_status: Option<i32>,
        /// Best-effort URI captured at NavigationStarting. Empty when unreadable.
        /// Used only for honest caller-side determinations (e.g. policy-blocked
        /// cancellations); never expose raw URI secrets to UI.
        pub uri: String,
    }

    #[derive(Clone, Debug)]
    struct StartedNavigation {
        id: u64,
        uri: String,
    }

    /// Per-webview registration. Removes NavigationStarting/Completed tokens on
    /// drop. Drop this BEFORE dropping the WebView so the core is still alive
    /// when removing handlers.
    pub struct NavigationStatusRegistration {
        core: ICoreWebView2,
        starting_token: i64,
        completed_token: i64,
    }

    impl Drop for NavigationStatusRegistration {
        fn drop(&mut self) {
            unsafe {
                let _ = self
                    .core
                    .remove_NavigationCompleted(self.completed_token);
                let _ = self
                    .core
                    .remove_NavigationStarting(self.starting_token);
            }
        }
    }

    // Intentionally NOT Send/Sync: COM objects are not Send/Sync.

    /// Register NavigationStarting/NavigationCompleted handlers on `webview`.
    ///
    /// `on_completed` is called only when NavigationCompleted reports the
    /// latest started navigation id for this registration. It is called on the
    /// WebView2 UI thread; callers should bounce to their UI/state thread.
    ///
    /// No navigation is cancelled or modified. Errors reading args are ignored
    /// (fail closed - no fabricated success/error status).
    pub fn register<F>(
        webview: &WebView,
        on_completed: F,
    ) -> Result<NavigationStatusRegistration, String>
    where
        F: Fn(NavigationCompletedStatus) + 'static,
    {
        let core: ICoreWebView2 = webview.webview().clone();
        let latest_started: Arc<Mutex<Option<StartedNavigation>>> = Arc::new(Mutex::new(None));

        let starting_latest = Arc::clone(&latest_started);
        let starting_handler = NavigationStartingEventHandler::create(Box::new(
            move |_sender, args| {
                let result = catch_unwind(AssertUnwindSafe(|| {
                    let Some(args) = args else { return; };
                    let mut navigation_id = 0u64;
                    if unsafe { args.NavigationId(&mut navigation_id) }.is_err() {
                        return;
                    }
                    let mut uri_pwstr = PWSTR::null();
                    let uri = if unsafe { args.Uri(&mut uri_pwstr) }.is_ok() {
                        take_pwstr(uri_pwstr)
                    } else {
                        String::new()
                    };
                    if let Ok(mut slot) = starting_latest.lock() {
                        *slot = Some(StartedNavigation {
                            id: navigation_id,
                            uri,
                        });
                    }
                }));
                if result.is_err() {
                    eprintln!("RUNE_SHELL navigation-gate starting handler panicked; ignored");
                }
                Ok(())
            },
        ));

        let mut starting_token = 0i64;
        unsafe { core.add_NavigationStarting(&starting_handler, &mut starting_token) }
            .map_err(|e| format!("add_NavigationStarting failed: {e}"))?;

        let completed_latest = Arc::clone(&latest_started);
        let completed_handler = NavigationCompletedEventHandler::create(Box::new(
            move |_sender, args| {
                let result = catch_unwind(AssertUnwindSafe(|| {
                    let Some(args) = args else { return; };
                    let mut navigation_id = 0u64;
                    if unsafe { args.NavigationId(&mut navigation_id) }.is_err() {
                        return;
                    }
                    let started = completed_latest
                        .lock()
                        .ok()
                        .and_then(|s| s.clone());
                    let Some(started) = started else {
                        return; // no known start: fail closed
                    };
                    if started.id != navigation_id {
                        return; // stale/late completion: fail closed
                    }

                    let mut success = BOOL::default();
                    let is_success = match unsafe { args.IsSuccess(&mut success) } {
                        Ok(()) => Some(success.as_bool()),
                        Err(_) => {
                            eprintln!(
                                "RUNE_SHELL navigation-gate completed IsSuccess read failed; unknown outcome nav_id={navigation_id}"
                            );
                            None
                        }
                    };

                    let mut web_error_status = COREWEBVIEW2_WEB_ERROR_STATUS::default();
                    let web_error_status =
                        match unsafe { args.WebErrorStatus(&mut web_error_status) } {
                            Ok(()) => Some(web_error_status.0),
                            Err(_) => {
                                eprintln!(
                                    "RUNE_SHELL navigation-gate completed WebErrorStatus read failed; unknown status nav_id={navigation_id}"
                                );
                                None
                            }
                        };
                    // IsSuccess read failure must not be reported as confirmed
                    // failed navigation. Report unknown outcome honestly.
                    // WebErrorStatus read failure must not fabricate error 0.

                    on_completed(NavigationCompletedStatus {
                        navigation_id,
                        is_success,
                        web_error_status,
                        uri: started.uri,
                    });
                }));
                if result.is_err() {
                    eprintln!("RUNE_SHELL navigation-gate completed handler panicked; ignored");
                }
                Ok(())
            },
        ));

        let mut completed_token = 0i64;
        if let Err(e) =
            unsafe { core.add_NavigationCompleted(&completed_handler, &mut completed_token) }
        {
            let _ = unsafe { core.remove_NavigationStarting(starting_token) };
            return Err(format!("add_NavigationCompleted failed: {e}"));
        }

        Ok(NavigationStatusRegistration {
            core,
            starting_token,
            completed_token,
        })
    }
}

#[cfg(windows)]
pub use windows_impl::{register, NavigationCompletedStatus, NavigationStatusRegistration};

/// Non-Windows stub: WebView2 navigation status is Windows-only.
#[cfg(not(windows))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavigationCompletedStatus {
    pub navigation_id: u64,
    pub is_success: Option<bool>,
    pub web_error_status: Option<i32>,
    pub uri: String,
}

#[cfg(not(windows))]
pub struct NavigationStatusRegistration;

#[cfg(not(windows))]
pub fn register<F>(
    _webview: &wry::WebView,
    _on_completed: F,
) -> Result<NavigationStatusRegistration, String>
where
    F: Fn(NavigationCompletedStatus) + 'static,
{
    Err("WebView2 navigation status is only supported on Windows".to_string())
}


// ---------------------------------------------------------------------------
// Proven production navigation tracker (reused from src/navigation.rs).
// This is the same proven NavigationStarting->NavigationCompleted tracker used
// by production Pulse: original consent generation snapshot per navigation ID
// including redirects, no trusting Wry Finished/source, fail-closed on
// unsafe/unprovable mapping. No weaker copy.
// ---------------------------------------------------------------------------

/// Minimal tab-id shim so production navigation.rs (which does
/// `use crate::tabs::TabId`) compiles in this standalone crate. Rune-shell
/// uses plain `u64` tab ids; the tracker is generic over the tab type.
pub mod tabs {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
    pub struct TabId(pub u64);
    impl TabId {
        pub fn from_raw(v: u64) -> Self { Self(v) }
        pub fn raw(self) -> u64 { self.0 }
    }
    impl std::fmt::Display for TabId {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            write!(f, "{}", self.0)
        }
    }
}

#[cfg(windows)]
#[path = "../../../../src/navigation.rs"]
mod proven;

#[cfg(windows)]
pub use proven::{
    attach, attach_with_generation, attach_with_generation_and_safety_handler,
    filter_completed, history_entry, sanitize_http_url, strip_fragment, HistoryEntry,
    NavigationCompleted, NavigationEvent, NavigationSafetyDisabled, NavigationSink,
    NavigationSubscription, NavigationTracker, StartedNavigation, MAX_NAVIGATIONS,
    MAX_TOMBSTONES,
};
