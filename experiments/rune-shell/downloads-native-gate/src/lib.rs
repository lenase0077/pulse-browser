//! Experimental native single-owner DownloadStarting handler for rune-shell.
//!
//! Goal: register ONE WebView2 DownloadStarting handler that ALWAYS cancels the
//! download. No file is written, no dialog is shown, no allow path exists.
//!
//! Safety / scope:
//! - Unsafe COM is isolated here; rune-shell keeps `#![forbid(unsafe_code)]`.
//! - No remote IPC. No scripts. No navigation interception.
//! - This is groundwork only. The default rune-shell path does NOT use it.
//! - The caller must ensure there is no momentary default-allow window:
//!   register before any remote navigation. If Wry also registers a
//!   DownloadStarting handler, ownership is no longer single-owner; do not do
//!   both.
//! - Uses the same wry/webview2-com/windows versions as rune-shell.
//!
//! Deferral/Complete contract (this increment):
//! - The handler takes a WebView2 deferral (GetDeferral) and completes it
//!   exactly once (Complete) before returning.
//! - Cancel is attempted before Complete on the explicit deny path and on
//!   panic/error/teardown via an RAII guard.
//! - The real COM outcome depends on WebView2 honoring SetCancel/Complete; we
//!   do not claim runtime success beyond what COM returns. Failures are logged
//!   honestly (no "cancelled" claim when SetCancel/Complete failed).

/// Result of a single deny+complete attempt. Used by tests/diagnostics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DenyCompleteOutcome {
    pub deferral_acquired: bool,
    pub cancel_attempted: bool,
    pub cancel_error: Option<String>,
    pub handled_attempted: bool,
    pub handled_error: Option<String>,
    pub complete_attempted: bool,
    pub complete_error: Option<String>,
}

impl DenyCompleteOutcome {
    fn no_deferral() -> Self {
        Self {
            deferral_acquired: false,
            cancel_attempted: false,
            cancel_error: None,
            handled_attempted: false,
            handled_error: None,
            complete_attempted: false,
            complete_error: None,
        }
    }

    /// True only when cancel was attempted and the COM call reported success.
    pub fn cancel_confirmed(&self) -> bool {
        self.cancel_attempted && self.cancel_error.is_none()
    }

    /// True only when Complete was attempted and the COM call reported success.
    pub fn complete_confirmed(&self) -> bool {
        self.complete_attempted && self.complete_error.is_none()
    }
}

/// Minimal seam for the download-starting args operations we need.
/// Real impl is the WebView2 COM args; tests use a mock.
pub trait DownloadCancelArgs {
    fn set_cancel(&mut self, cancel: bool) -> Result<(), String>;
    fn set_handled(&mut self, handled: bool) -> Result<(), String>;
}

/// Minimal seam for a WebView2 deferral. Real impl wraps ICoreWebView2Deferral.
pub trait DownloadDeferral {
    fn complete(&mut self) -> Result<(), String>;
}

/// RAII guard that guarantees: cancel is attempted before Complete, and
/// Complete is attempted exactly once, even on panic/early return.
///
/// This is the test seam for ordering/lifecycle. It does NOT prove WebView2
/// runtime behavior; it proves our orchestration orders calls correctly.
pub struct CancelBeforeCompleteGuard<A: DownloadCancelArgs, D: DownloadDeferral> {
    args: A,
    deferral: Option<D>,
    outcome: DenyCompleteOutcome,
    finished: bool,
}

impl<A: DownloadCancelArgs, D: DownloadDeferral> CancelBeforeCompleteGuard<A, D> {
    pub fn new(args: A, deferral: D) -> Self {
        let mut outcome = DenyCompleteOutcome::no_deferral();
        outcome.deferral_acquired = true;
        Self { args, deferral: Some(deferral), outcome, finished: false }
    }

    /// Explicit deny path: attempt Cancel(true), then best-effort Handled(true),
    /// then Complete() exactly once. Safe to call only once; subsequent calls are no-ops.
    pub fn deny_and_complete(mut self) -> DenyCompleteOutcome {
        self.finish();
        self.outcome.clone()
    }

    fn attempt_cancel(&mut self) {
        if self.outcome.cancel_attempted {
            return;
        }
        self.outcome.cancel_attempted = true;
        self.outcome.cancel_error = self.args.set_cancel(true).err();
    }

    fn attempt_handled_best_effort(&mut self) {
        if self.outcome.handled_attempted {
            return;
        }
        self.outcome.handled_attempted = true;
        // Best-effort: failure is recorded but does not block cancel/complete.
        self.outcome.handled_error = self.args.set_handled(true).err();
    }

    fn attempt_complete_once(&mut self) {
        if self.outcome.complete_attempted {
            return;
        }
        let Some(deferral) = self.deferral.take() else {
            return;
        };
        self.outcome.complete_attempted = true;
        let mut deferral = deferral;
        self.outcome.complete_error = deferral.complete().err();
    }

    fn finish(&mut self) {
        if self.finished {
            return;
        }
        // Ordering guarantee: cancel BEFORE complete.
        self.attempt_cancel();
        self.attempt_handled_best_effort();
        self.attempt_complete_once();
        self.finished = true;
    }
}

impl<A: DownloadCancelArgs, D: DownloadDeferral> Drop for CancelBeforeCompleteGuard<A, D> {
    fn drop(&mut self) {
        // Panic/error/teardown safety: still enforce cancel-before-complete and
        // exactly-once complete. We never swallow an existing panic; we only do
        // best-effort COM cleanup.
        if !self.finished {
            self.finish();
        }
    }
}

/// Orchestrate a deny decision when deferral acquisition already failed.
/// We still attempt Cancel+Handled but there is no deferral to complete.
pub fn deny_without_deferral<A: DownloadCancelArgs>(args: &mut A) -> DenyCompleteOutcome {
    let mut outcome = DenyCompleteOutcome::no_deferral();
    outcome.cancel_attempted = true;
    outcome.cancel_error = args.set_cancel(true).err();
    outcome.handled_attempted = true;
    outcome.handled_error = args.set_handled(true).err();
    outcome
}

#[cfg(windows)]
mod windows_impl {
    use std::panic::{catch_unwind, AssertUnwindSafe};

    use webview2_com::{
        DownloadStartingEventHandler,
        Microsoft::Web::WebView2::Win32::{
            ICoreWebView2_4, ICoreWebView2Deferral, ICoreWebView2DownloadStartingEventArgs,
        },
    };
    use windows::core::Interface;
    use wry::{WebView, WebViewExtWindows};

    use super::{deny_without_deferral, CancelBeforeCompleteGuard, DownloadCancelArgs, DownloadDeferral};

    struct ComArgs<'a> {
        inner: &'a ICoreWebView2DownloadStartingEventArgs,
    }

    impl DownloadCancelArgs for ComArgs<'_> {
        fn set_cancel(&mut self, cancel: bool) -> Result<(), String> {
            unsafe { self.inner.SetCancel(cancel) }.map_err(|e| format!("SetCancel({cancel}) failed: {e}"))
        }

        fn set_handled(&mut self, handled: bool) -> Result<(), String> {
            unsafe { self.inner.SetHandled(handled) }.map_err(|e| format!("SetHandled({handled}) failed: {e}"))
        }
    }

    struct ComDeferral {
        inner: ICoreWebView2Deferral,
    }

    impl DownloadDeferral for ComDeferral {
        fn complete(&mut self) -> Result<(), String> {
            unsafe { self.inner.Complete() }.map_err(|e| format!("Complete() failed: {e}"))
        }
    }

    /// Per-webview DownloadStarting registration that always cancels.
    /// Removes the handler on drop. Drop before dropping the WebView.
    pub struct DownloadCancelRegistration {
        core: ICoreWebView2_4,
        token: i64,
    }

    impl Drop for DownloadCancelRegistration {
        fn drop(&mut self) {
            unsafe {
                let _ = self.core.remove_DownloadStarting(self.token);
            }
        }
    }

    #[cfg(feature = "download-gate-test-log")]
    fn test_log_enabled() -> bool {
        std::env::var("RUNE_SHELL_DOWNLOAD_GATE_TEST_LOG")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false)
    }

    fn log_outcome(prefix: &str, outcome: &super::DenyCompleteOutcome) {
        if let Some(err) = &outcome.cancel_error {
            eprintln!("RUNE_SHELL downloads-native-gate: {prefix} cancel not confirmed: {err}");
        }
        if let Some(err) = &outcome.handled_error {
            eprintln!("RUNE_SHELL downloads-native-gate: {prefix} SetHandled(true) failed (best effort): {err}");
        }
        if let Some(err) = &outcome.complete_error {
            eprintln!("RUNE_SHELL downloads-native-gate: {prefix} deferral Complete() failed: {err}");
        }
        if !outcome.deferral_acquired {
            eprintln!("RUNE_SHELL downloads-native-gate: {prefix} no deferral acquired; cancel attempted without deferral");
        }
        // Test-only instrumentation (opt-in feature + env-gated): structured outcome for isolated
        // harness assertions. Compiled out unless the non-default `download-gate-test-log` feature
        // is enabled, so normal release builds cannot enable file logging or probe output via env.
        #[cfg(feature = "download-gate-test-log")]
        if test_log_enabled() {
            static INVOCATIONS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = INVOCATIONS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            let line = format!(
                "RUNE_SHELL_DOWNLOAD_GATE_TEST outcome prefix={} invocation={} deferral_acquired={} cancel_attempted={} cancel_confirmed={} handled_attempted={} complete_attempted={} complete_confirmed={} cancel_error={} handled_error={} complete_error={}",
                prefix,
                n,
                outcome.deferral_acquired,
                outcome.cancel_attempted,
                outcome.cancel_confirmed(),
                outcome.handled_attempted,
                outcome.complete_attempted,
                outcome.complete_confirmed(),
                outcome.cancel_error.as_deref().unwrap_or("none"),
                outcome.handled_error.as_deref().unwrap_or("none"),
                outcome.complete_error.as_deref().unwrap_or("none"),
            );
            println!("{}", line);
            if let Ok(path) = std::env::var("RUNE_SHELL_DOWNLOAD_GATE_TEST_LOG_FILE") {
                if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
                    use std::io::Write as _;
                    let _ = writeln!(f, "{}", line);
                }
            }
        }
    }

    /// Register a single-owner DownloadStarting handler that ALWAYS attempts to
    /// cancel downloads.
    ///
    /// This never writes files and never allows downloads. It takes a deferral
    /// when available, sets Cancel=true and best-effort Handled=true, then
    /// completes the deferral exactly once. Cancel is attempted before Complete.
    /// On panic/error, the RAII guard still attempts cancel-before-complete.
    ///
    /// This does NOT claim the download was cancelled when SetCancel/Complete
    /// fails; failures are logged honestly. Registration must happen before any
    /// navigation because a missing/failed handler cannot be proven safe.
    pub fn register_always_cancel(
        webview: &WebView,
    ) -> Result<DownloadCancelRegistration, String> {
        let core: ICoreWebView2_4 = webview
            .webview()
            .cast()
            .map_err(|e| format!("ICoreWebView2_4 cast failed: {e}"))?;
        let mut token = 0i64;
        unsafe {
            core.add_DownloadStarting(
                &DownloadStartingEventHandler::create(Box::new(move |_sender, args| {
                    let result = catch_unwind(AssertUnwindSafe(|| {
                        let Some(args) = args else {
                            eprintln!(
                                "RUNE_SHELL downloads-native-gate: DownloadStarting args missing; cannot set Cancel/Complete (no file write performed)"
                            );
                            return;
                        };

                        // Take deferral first so we control completion lifetime.
                        let deferral = match args.GetDeferral() {
                            Ok(d) => Some(ComDeferral { inner: d }),
                            Err(e) => {
                                eprintln!(
                                    "RUNE_SHELL downloads-native-gate: GetDeferral() failed; will attempt cancel without deferral: {e}"
                                );
                                None
                            }
                        };

                        let mut com_args = ComArgs { inner: &args };
                        let outcome = match deferral {
                            Some(deferral) => {
                                // RAII guard: cancel before complete, complete exactly once,
                                // including on panic inside this scope.
                                let guard = CancelBeforeCompleteGuard::new(com_args, deferral);
                                guard.deny_and_complete()
                            }
                            None => deny_without_deferral(&mut com_args),
                        };

                        // Never touch ResultFilePath. Never allow.
                        log_outcome("deny", &outcome);
                    }));
                    if result.is_err() {
                        // The guard's Drop runs during unwind for the deferral case.
                        // Logging must not panic across FFI.
                        let _ = catch_unwind(AssertUnwindSafe(|| {
                            eprintln!(
                                "RUNE_SHELL downloads-native-gate: handler panicked; RAII guard attempted cancel-before-complete (no file write performed)"
                            );
                        }));
                    }
                    Ok(())
                })),
                &mut token,
            )
        }
        .map_err(|e| format!("add_DownloadStarting failed: {e}"))?;

        Ok(DownloadCancelRegistration { core, token })
    }
}

#[cfg(windows)]
pub use windows_impl::{register_always_cancel, DownloadCancelRegistration};

#[cfg(not(windows))]
pub struct DownloadCancelRegistration;

#[cfg(not(windows))]
pub fn register_always_cancel(_webview: &wry::WebView) -> Result<DownloadCancelRegistration, String> {
    Err("WebView2 download cancel registration is only supported on Windows".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    #[derive(Clone, Default)]
    struct MockState {
        calls: Vec<String>,
        cancel_result: Option<String>,
        handled_result: Option<String>,
        complete_result: Option<String>,
    }

    #[derive(Clone)]
    struct MockArgs(Rc<RefCell<MockState>>);
    #[derive(Clone)]
    struct MockDeferral(Rc<RefCell<MockState>>);

    impl DownloadCancelArgs for MockArgs {
        fn set_cancel(&mut self, cancel: bool) -> Result<(), String> {
            let mut s = self.0.borrow_mut();
            s.calls.push(format!("cancel:{cancel}"));
            match &s.cancel_result {
                Some(e) => Err(e.clone()),
                None => Ok(()),
            }
        }
        fn set_handled(&mut self, handled: bool) -> Result<(), String> {
            let mut s = self.0.borrow_mut();
            s.calls.push(format!("handled:{handled}"));
            match &s.handled_result {
                Some(e) => Err(e.clone()),
                None => Ok(()),
            }
        }
    }

    impl DownloadDeferral for MockDeferral {
        fn complete(&mut self) -> Result<(), String> {
            let mut s = self.0.borrow_mut();
            s.calls.push("complete".to_string());
            match &s.complete_result {
                Some(e) => Err(e.clone()),
                None => Ok(()),
            }
        }
    }

    fn mock(cancel_err: Option<&str>, handled_err: Option<&str>, complete_err: Option<&str>) -> (MockArgs, MockDeferral, Rc<RefCell<MockState>>) {
        let state = Rc::new(RefCell::new(MockState {
            calls: Vec::new(),
            cancel_result: cancel_err.map(|s| s.to_string()),
            handled_result: handled_err.map(|s| s.to_string()),
            complete_result: complete_err.map(|s| s.to_string()),
        }));
        (MockArgs(state.clone()), MockDeferral(state.clone()), state)
    }

    #[test]
    fn deny_path_cancels_before_complete_exactly_once() {
        let (args, deferral, state) = mock(None, None, None);
        let guard = CancelBeforeCompleteGuard::new(args, deferral);
        let outcome = guard.deny_and_complete();
        assert!(outcome.deferral_acquired);
        assert!(outcome.cancel_confirmed());
        assert!(outcome.complete_confirmed());
        assert_eq!(state.borrow().calls, vec!["cancel:true", "handled:true", "complete"]);
    }

    #[test]
    fn drop_guard_completes_once_when_not_finished() {
        let (args, deferral, state) = mock(None, None, None);
        {
            let _guard = CancelBeforeCompleteGuard::new(args, deferral);
        }
        assert_eq!(state.borrow().calls, vec!["cancel:true", "handled:true", "complete"]);
    }

    #[test]
    fn panic_path_still_cancels_before_complete() {
        let (args, deferral, state) = mock(None, None, None);
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = CancelBeforeCompleteGuard::new(args, deferral);
            panic!("boom");
        }));
        assert!(r.is_err());
        assert_eq!(state.borrow().calls, vec!["cancel:true", "handled:true", "complete"]);
    }

    #[test]
    fn cancel_error_still_completes_and_reports_error() {
        let (args, deferral, state) = mock(Some("setcancel failed"), None, None);
        let guard = CancelBeforeCompleteGuard::new(args, deferral);
        let outcome = guard.deny_and_complete();
        assert!(outcome.cancel_attempted);
        assert_eq!(outcome.cancel_error.as_deref(), Some("setcancel failed"));
        assert!(!outcome.cancel_confirmed());
        assert!(outcome.complete_attempted);
        assert!(outcome.complete_confirmed());
        assert_eq!(state.borrow().calls, vec!["cancel:true", "handled:true", "complete"]);
    }

    #[test]
    fn complete_error_is_reported_honestly() {
        let (args, deferral, state) = mock(None, None, Some("complete failed"));
        let guard = CancelBeforeCompleteGuard::new(args, deferral);
        let outcome = guard.deny_and_complete();
        assert!(outcome.cancel_confirmed());
        assert!(outcome.complete_attempted);
        assert_eq!(outcome.complete_error.as_deref(), Some("complete failed"));
        assert!(!outcome.complete_confirmed());
        assert_eq!(state.borrow().calls, vec!["cancel:true", "handled:true", "complete"]);
    }

    #[test]
    fn handled_error_does_not_block_cancel_or_complete() {
        let (args, deferral, state) = mock(None, Some("handled failed"), None);
        let guard = CancelBeforeCompleteGuard::new(args, deferral);
        let outcome = guard.deny_and_complete();
        assert!(outcome.cancel_confirmed());
        assert_eq!(outcome.handled_error.as_deref(), Some("handled failed"));
        assert!(outcome.complete_confirmed());
        assert_eq!(state.borrow().calls, vec!["cancel:true", "handled:true", "complete"]);
    }

    #[test]
    fn deny_without_deferral_attempts_cancel_and_handled() {
        let (mut args, _deferral, state) = mock(None, None, None);
        let outcome = deny_without_deferral(&mut args);
        assert!(!outcome.deferral_acquired);
        assert!(outcome.cancel_confirmed());
        assert!(outcome.handled_attempted);
        assert!(!outcome.complete_attempted);
        assert_eq!(state.borrow().calls, vec!["cancel:true", "handled:true"]);
    }

    #[test]
    fn explicit_finish_is_idempotent_no_double_complete() {
        let (args, deferral, state) = mock(None, None, None);
        let mut guard = CancelBeforeCompleteGuard::new(args, deferral);
        guard.finish();
        guard.finish();
        drop(guard);
        assert_eq!(state.borrow().calls, vec!["cancel:true", "handled:true", "complete"]);
    }
}
