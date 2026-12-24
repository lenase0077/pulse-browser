//! Windows-only WebView2 adapter for HTML5 element fullscreen (YouTube video
//! fullscreen, etc.) and on-demand DevTools window (`F12` / `Ctrl+Shift+I`).

#![cfg(windows)]

use std::panic::{AssertUnwindSafe, catch_unwind};

use webview2_com::{
    ContainsFullScreenElementChangedEventHandler, Microsoft::Web::WebView2::Win32::*,
};
use windows::core::BOOL;
use wry::{WebView, WebViewExtWindows};

/// RAII subscription holding the WebView2 fullscreen event token.
/// Drop BEFORE dropping the associated `WebView`.
pub struct FullscreenSubscription {
    core: ICoreWebView2,
    token: i64,
}

impl Drop for FullscreenSubscription {
    fn drop(&mut self) {
        unsafe {
            let _ = self
                .core
                .remove_ContainsFullScreenElementChanged(self.token);
        }
    }
}

/// Registers a `ContainsFullScreenElementChanged` handler on `webview`.
pub fn attach(
    webview: &WebView,
    on_change: impl Fn(bool) + Send + Sync + 'static,
) -> Result<FullscreenSubscription, String> {
    let core = webview.webview();
    let handler =
        ContainsFullScreenElementChangedEventHandler::create(Box::new(move |sender, _args| {
            let _ = catch_unwind(AssertUnwindSafe(|| {
                let Some(core) = sender else {
                    return;
                };
                let mut is_fs = BOOL(0);
                if unsafe { core.ContainsFullScreenElement(&mut is_fs) }.is_ok() {
                    on_change(is_fs.as_bool());
                }
            }));
            Ok(())
        }));
    let mut token = 0i64;
    unsafe { core.add_ContainsFullScreenElementChanged(&handler, &mut token) }
        .map_err(|e| format!("add_ContainsFullScreenElementChanged failed: {e}"))?;
    Ok(FullscreenSubscription { core, token })
}

/// Enables (if needed) and opens the native WebView2 DevTools window for `webview`.
pub fn open_devtools(webview: &WebView) -> Result<(), String> {
    let core = webview.webview();
    unsafe {
        if let Ok(settings) = core.Settings() {
            let _ = settings.SetAreDevToolsEnabled(true);
        }
        core.OpenDevToolsWindow()
            .map_err(|e| format!("OpenDevToolsWindow failed: {e}"))
    }
}
