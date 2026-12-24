//! Windows-only native Find-in-Page adapter (`ICoreWebView2_28::Find`).

#![cfg(windows)]

use webview2_com::{FindStartCompletedHandler, Microsoft::Web::WebView2::Win32::*};
use windows::core::{Interface, PCWSTR};
use wry::{WebView, WebViewExtWindows};

fn read_counts(find: &ICoreWebView2Find) -> (i32, i32) {
    let mut active = -1i32;
    let mut count = 0i32;
    let _ = unsafe { find.ActiveMatchIndex(&mut active) };
    let _ = unsafe { find.MatchCount(&mut count) };
    (active, count)
}

/// Starts a native WebView2 find session with the default browser bar suppressed.
pub fn start_find(
    webview: &WebView,
    query: &str,
    on_counts: impl Fn(i32, i32) + Send + Sync + 'static,
) -> Result<(), String> {
    let core28: ICoreWebView2_28 = webview
        .webview()
        .cast()
        .map_err(|e| format!("WebView2 Find API unavailable: {e}"))?;
    let env15: ICoreWebView2Environment15 = webview
        .environment()
        .cast()
        .map_err(|e| format!("WebView2 FindOptions API unavailable: {e}"))?;
    let options = unsafe { env15.CreateFindOptions() }
        .map_err(|e| format!("CreateFindOptions failed: {e}"))?;
    let wide: Vec<u16> = query.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe { options.SetFindTerm(PCWSTR::from_raw(wide.as_ptr())) }
        .map_err(|e| format!("SetFindTerm failed: {e}"))?;
    let _ = unsafe { options.SetSuppressDefaultFindDialog(true) };

    let find = unsafe { core28.Find() }.map_err(|e| format!("Find failed: {e}"))?;
    let find_clone = find.clone();
    let handler = FindStartCompletedHandler::create(Box::new(move |result| {
        if result.is_ok() {
            let (active, count) = read_counts(&find_clone);
            on_counts(active, count);
        }
        Ok(())
    }));
    unsafe { find.Start(&options, &handler) }.map_err(|e| format!("Find::Start failed: {e}"))
}

/// Moves to the next match and returns `(active_index, total_count)`.
pub fn find_next(webview: &WebView) -> Result<(i32, i32), String> {
    let core28: ICoreWebView2_28 = webview
        .webview()
        .cast()
        .map_err(|e| format!("WebView2 Find API unavailable: {e}"))?;
    let find = unsafe { core28.Find() }.map_err(|e| format!("Find failed: {e}"))?;
    unsafe { find.FindNext() }.map_err(|e| format!("FindNext failed: {e}"))?;
    Ok(read_counts(&find))
}

/// Moves to the previous match and returns `(active_index, total_count)`.
pub fn find_previous(webview: &WebView) -> Result<(i32, i32), String> {
    let core28: ICoreWebView2_28 = webview
        .webview()
        .cast()
        .map_err(|e| format!("WebView2 Find API unavailable: {e}"))?;
    let find = unsafe { core28.Find() }.map_err(|e| format!("Find failed: {e}"))?;
    unsafe { find.FindPrevious() }.map_err(|e| format!("FindPrevious failed: {e}"))?;
    Ok(read_counts(&find))
}

/// Stops the active find session and clears page highlights.
pub fn stop_find(webview: &WebView) {
    if let Ok(core28) = webview.webview().cast::<ICoreWebView2_28>()
        && let Ok(find) = unsafe { core28.Find() }
    {
        let _ = unsafe { find.Stop() };
    }
}
