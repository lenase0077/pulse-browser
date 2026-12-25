//! Windows-only WebView2 adapter for non-destructive tab suspension
//! (`TrySuspend` / `Resume`), tracking prevention, and cookie/site-data cleanup.

#![cfg(windows)]

use std::cell::RefCell;
use std::rc::Rc;

use pulse_browser::preferences::TrackingPrevention;
use webview2_com::{
    ClearBrowsingDataCompletedHandler, Microsoft::Web::WebView2::Win32::*,
    TrySuspendCompletedHandler,
};
use windows::core::Interface;
use wry::{WebView, WebViewExtWindows};

/// Freezes a hidden background tab without destroying its DOM, scroll position,
/// or loaded state. Calls `on_done(true)` when WebView2 suspended the tab.
pub fn try_suspend(webview: &WebView, on_done: impl FnOnce(bool) + 'static) -> Result<(), String> {
    let core3: ICoreWebView2_3 = webview
        .webview()
        .cast()
        .map_err(|e| format!("WebView2 suspend API unavailable: {e}"))?;
    let slot = Rc::new(RefCell::new(Some(on_done)));
    let callback_slot = Rc::clone(&slot);
    let handler = TrySuspendCompletedHandler::create(Box::new(move |result, is_successful| {
        if let Some(cb) = callback_slot.borrow_mut().take() {
            cb(result.is_ok() && is_successful);
        }
        Ok(())
    }));
    unsafe { core3.TrySuspend(&handler) }.map_err(|e| format!("TrySuspend failed: {e}"))
}

/// Resumes a previously suspended tab instantaneously without reloading it.
pub fn resume(webview: &WebView) -> Result<(), String> {
    let core3: ICoreWebView2_3 = webview
        .webview()
        .cast()
        .map_err(|e| format!("WebView2 resume API unavailable: {e}"))?;
    unsafe { core3.Resume() }.map_err(|e| format!("Resume failed: {e}"))
}

/// Sets WebView2's native third-party tracking prevention level on the profile.
pub fn apply_tracking_prevention(
    webview: &WebView,
    level: TrackingPrevention,
) -> Result<(), String> {
    let core13: ICoreWebView2_13 = webview
        .webview()
        .cast()
        .map_err(|e| format!("WebView2 profile API unavailable: {e}"))?;
    let profile3: ICoreWebView2Profile3 = unsafe { core13.Profile() }
        .and_then(|profile| profile.cast())
        .map_err(|e| format!("WebView2 tracking prevention API unavailable: {e}"))?;
    let native_level = match level {
        TrackingPrevention::None => COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_NONE,
        TrackingPrevention::Balanced => COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_BALANCED,
        TrackingPrevention::Strict => COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_STRICT,
    };
    unsafe { profile3.SetPreferredTrackingPreventionLevel(native_level) }
        .map_err(|e| format!("SetPreferredTrackingPreventionLevel failed: {e}"))
}

/// Clears cookies, DOM storage, IndexedDB, service workers, and site caches
/// for the browser profile.
pub fn clear_browsing_data(
    webview: &WebView,
    on_done: impl FnOnce(Result<(), String>) + 'static,
) -> Result<(), String> {
    let core13: ICoreWebView2_13 = webview
        .webview()
        .cast()
        .map_err(|e| format!("WebView2 profile API unavailable: {e}"))?;
    let profile2: ICoreWebView2Profile2 = unsafe { core13.Profile() }
        .and_then(|profile| profile.cast())
        .map_err(|e| format!("WebView2 ClearBrowsingData API unavailable: {e}"))?;
    let slot = Rc::new(RefCell::new(Some(on_done)));
    let callback_slot = Rc::clone(&slot);
    let handler = ClearBrowsingDataCompletedHandler::create(Box::new(move |result| {
        if let Some(cb) = callback_slot.borrow_mut().take() {
            cb(result.map_err(|e| format!("Could not clear site data: {e}")));
        }
        Ok(())
    }));
    unsafe { profile2.ClearBrowsingData(COREWEBVIEW2_BROWSING_DATA_KINDS_ALL_SITE, &handler) }
        .map_err(|e| format!("ClearBrowsingData failed: {e}"))
}

/// Configures WebView2's native DPAPI-encrypted password autosave and general
/// form autofill (emails, usernames, addresses). Always pass `false` for
/// private/incognito tabs.
pub fn apply_autofill_settings(webview: &WebView, enabled: bool) -> Result<(), String> {
    let settings: ICoreWebView2Settings4 = unsafe { webview.webview().Settings() }
        .and_then(|s| s.cast())
        .map_err(|e| format!("WebView2 autofill settings API unavailable: {e}"))?;
    unsafe { settings.SetIsGeneralAutofillEnabled(enabled) }
        .map_err(|e| format!("SetIsGeneralAutofillEnabled failed: {e}"))?;
    unsafe { settings.SetIsPasswordAutosaveEnabled(enabled) }
        .map_err(|e| format!("SetIsPasswordAutosaveEnabled failed: {e}"))
}

/// Clears saved passwords and general form autofill data for the profile.
pub fn clear_autofill_data(
    webview: &WebView,
    on_done: impl FnOnce(Result<(), String>) + 'static,
) -> Result<(), String> {
    let core13: ICoreWebView2_13 = webview
        .webview()
        .cast()
        .map_err(|e| format!("WebView2 profile API unavailable: {e}"))?;
    let profile2: ICoreWebView2Profile2 = unsafe { core13.Profile() }
        .and_then(|profile| profile.cast())
        .map_err(|e| format!("WebView2 ClearBrowsingData API unavailable: {e}"))?;
    let slot = Rc::new(RefCell::new(Some(on_done)));
    let callback_slot = Rc::clone(&slot);
    let handler = ClearBrowsingDataCompletedHandler::create(Box::new(move |result| {
        if let Some(cb) = callback_slot.borrow_mut().take() {
            cb(result.map_err(|e| format!("Could not clear autofill data: {e}")));
        }
        Ok(())
    }));
    let kinds = COREWEBVIEW2_BROWSING_DATA_KINDS_PASSWORD_AUTOSAVE
        | COREWEBVIEW2_BROWSING_DATA_KINDS_GENERAL_AUTOFILL;
    unsafe { profile2.ClearBrowsingData(kinds, &handler) }
        .map_err(|e| format!("ClearBrowsingData (autofill) failed: {e}"))
}
