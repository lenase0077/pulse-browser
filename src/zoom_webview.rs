//! Windows-only WebView2 `ZoomFactorChanged` adapter so `Ctrl + Mouse Wheel`
//! and native zoom gestures update Pulse's per-tab zoom state without feedback loops.

#![cfg(windows)]

use std::panic::{AssertUnwindSafe, catch_unwind};

use webview2_com::{Microsoft::Web::WebView2::Win32::*, ZoomFactorChangedEventHandler};
use wry::{WebView, WebViewExtWindows};

/// RAII subscription holding the WebView2 zoom-factor token.
/// Drop BEFORE dropping the associated `WebView`.
pub struct ZoomSubscription {
    controller: ICoreWebView2Controller,
    token: i64,
}

impl Drop for ZoomSubscription {
    fn drop(&mut self) {
        unsafe {
            let _ = self.controller.remove_ZoomFactorChanged(self.token);
        }
    }
}

/// Registers a `ZoomFactorChanged` handler on `webview`.
pub fn attach(
    webview: &WebView,
    on_zoom: impl Fn(f64) + Send + Sync + 'static,
) -> Result<ZoomSubscription, String> {
    let controller = webview.controller();
    let handler = ZoomFactorChangedEventHandler::create(Box::new(move |ctrl, _args| {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let Some(ctrl) = ctrl else {
                return;
            };
            let mut factor = 1.0_f64;
            if unsafe { ctrl.ZoomFactor(&mut factor) }.is_ok() && factor.is_finite() {
                on_zoom(factor);
            }
        }));
        Ok(())
    }));
    let mut token = 0_i64;
    unsafe { controller.add_ZoomFactorChanged(&handler, &mut token) }
        .map_err(|error| format!("add_ZoomFactorChanged failed: {error}"))?;
    Ok(ZoomSubscription { controller, token })
}
