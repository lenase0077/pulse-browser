//! Fail-closed WebView2 startup permission revocation, matching Pulse Browser
//! production semantics (see production src/permissions.rs, reused
//! UNMODIFIED under cfg(windows)).
//!
//! Production Pulse builds only its trusted chrome webview first, runs this
//! gate on the shared profile, and creates NO remote page until revocation of
//! every preexisting saved ALLOW -> DENY completes; on error/timeout it exits.
//! rune-shell replicates that ordering. All unsafe COM lives in this crate;
//! rune-shell keeps its no-unsafe posture. No remote IPC is added.

// Production Pulse gate, unmodified: pub fn start(webview, done).
#[cfg(windows)]
#[path = "../../../../src/permissions.rs"]
mod pulse_permissions;

/// On Windows, re-export production's fail-closed gate verbatim.
/// Fail-closed startup revocation. On success, every preexisting
/// COREWEBVIEW2_PERMISSION_STATE_ALLOW on the shared profile has been reset
/// to COREWEBVIEW2_PERMISSION_STATE_DENY; done(Err(..)) on any failure.
/// The caller must NOT navigate any remote page before done(Ok(())) and
/// must treat any Err as fatal. Per-request deny remains separate.
#[cfg(windows)]
pub fn revoke_saved_allows(
    webview: &wry::WebView,
    done: Box<dyn FnOnce(Result<(), String>)>,
) -> Result<(), String> {
    pulse_permissions::start(webview, done)
}

/// Non-Windows: WebView2 permission verification is unsupported -> fail closed,
/// matching production Pulse. Callers must not navigate remote content.
#[cfg(not(windows))]
pub fn revoke_saved_allows(
    _webview: &wry::WebView,
    done: Box<dyn FnOnce(Result<(), String>)>,
) -> Result<(), String> {
    done(Err(
        "WebView2 permission verification is only supported on Windows".to_string(),
    ));
    Ok(())
}
