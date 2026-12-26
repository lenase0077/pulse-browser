//! Windows-only WebView2 injector for **Pulse Mods** (per-site CSS and JS).
//!
//! Runs on `NavigationCompleted` for normal remote `http(s)` pages only; internal
//! `pulse://` and `pulse-home.localhost` pages are never touched.

#![cfg(windows)]

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, RwLock};

use pulse_browser::mods::{CompiledMod, url_matches_pattern};
use webview2_com::{
    ExecuteScriptCompletedHandler, Microsoft::Web::WebView2::Win32::*,
    NavigationCompletedEventHandler,
};
use windows::core::HSTRING;
use wry::{WebView, WebViewExtWindows};

/// RAII subscription holding the WebView2 `NavigationCompleted` token.
/// Drop BEFORE dropping the associated `WebView`.
pub struct ModSubscription {
    webview: ICoreWebView2,
    token: i64,
}

impl Drop for ModSubscription {
    fn drop(&mut self) {
        unsafe {
            let _ = self.webview.remove_NavigationCompleted(self.token);
        }
    }
}

fn build_injection_script(mods: &[CompiledMod], url: &str) -> Option<String> {
    let mut parts = Vec::new();
    for m in mods {
        if !m.enabled {
            continue;
        }
        for (idx, rule) in m.rules.iter().enumerate() {
            if !rule.matches.iter().any(|pat| url_matches_pattern(url, pat)) {
                continue;
            }
            if !rule.css.trim().is_empty() {
                let css_json = serde_json::to_string(&rule.css).unwrap_or_default();
                let marker = format!("{}-{idx}", m.id);
                let marker_json = serde_json::to_string(&marker).unwrap_or_default();
                parts.push(format!(
                    "try{{let s=document.querySelector('style[data-pulse-mod='+JSON.stringify({marker_json})+']');if(!s){{s=document.createElement('style');s.setAttribute('data-pulse-mod',{marker_json});(document.head||document.documentElement).appendChild(s);}}s.textContent={css_json};}}catch(_){{}}"
                ));
            }
            if !rule.js.trim().is_empty() {
                parts.push(format!("try{{(function(){{{}}})();}}catch(_){{}}", rule.js));
            }
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(format!("(()=>{{'use strict';{}}})();", parts.join("")))
    }
}

/// Attaches the Pulse Mods injector to a page WebView.
pub fn attach(
    webview: &WebView,
    mods: Arc<RwLock<Vec<CompiledMod>>>,
    tab_url: Arc<RwLock<String>>,
) -> Result<ModSubscription, String> {
    let core = webview.webview();
    let core_for_cb = core.clone();
    let handler = NavigationCompletedEventHandler::create(Box::new(move |_wv, args| {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            if let Some(args) = args {
                let mut ok = windows::core::BOOL::default();
                if unsafe { args.IsSuccess(&mut ok) }.is_ok() && !ok.as_bool() {
                    return;
                }
            }
            let url = tab_url.read().map(|g| g.clone()).unwrap_or_default();
            let script = mods
                .read()
                .ok()
                .and_then(|list| build_injection_script(&list, &url));
            if let Some(js) = script {
                let h = HSTRING::from(js);
                let done = ExecuteScriptCompletedHandler::create(Box::new(|_, _| Ok(())));
                let _ = unsafe { core_for_cb.ExecuteScript(&h, &done) };
            }
        }));
        Ok(())
    }));
    let mut token = 0_i64;
    unsafe { core.add_NavigationCompleted(&handler, &mut token) }
        .map_err(|e| format!("mods add_NavigationCompleted failed: {e}"))?;
    Ok(ModSubscription {
        webview: core,
        token,
    })
}
