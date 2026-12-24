//! Windows-only WebView2 adapter for Pulse Shield (`adblock-rust`).
//!
//! Blocks matching ad/tracker/miner/subframe network requests before they
//! download and injects per-site cosmetic CSS to hide ad overlays. Media
//! streams (YouTube video/audio chunks), fonts, stylesheets, websockets, and
//! manifests intentionally bypass the UI-thread filter for maximum speed.

#![cfg(windows)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};

use pulse_browser::shield::ShieldEngine;
use webview2_com::{
    Microsoft::Web::WebView2::Win32::*, WebResourceRequestedEventHandler, take_pwstr,
};
use windows::core::{PWSTR, w};
use wry::{WebView, WebViewExtWindows};

/// Targeted resource contexts inspected by Pulse Shield.
const SHIELD_CONTEXTS: &[COREWEBVIEW2_WEB_RESOURCE_CONTEXT] = &[
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_PING,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_OTHER,
];

fn map_request_type(ctx: COREWEBVIEW2_WEB_RESOURCE_CONTEXT) -> &'static str {
    match ctx {
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT => "script",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST => "xmlhttprequest",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH => "fetch",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_PING => "ping",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE => "image",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT => "sub_frame",
        _ => "other",
    }
}

/// RAII subscription holding the WebView2 event token.
/// Drop BEFORE dropping the associated `WebView`.
pub struct ShieldSubscription {
    core: ICoreWebView2,
    token: i64,
}

impl Drop for ShieldSubscription {
    fn drop(&mut self) {
        if let Err(error) = unsafe { self.core.remove_WebResourceRequested(self.token) } {
            eprintln!("shield: remove_WebResourceRequested failed: {error}");
        }
    }
}

/// Attaches Pulse Shield request interception to a page WebView.
pub fn attach(
    webview: &WebView,
    engine: Arc<RwLock<ShieldEngine>>,
    enabled: Arc<AtomicBool>,
    tab_current_url: Arc<RwLock<String>>,
    on_blocked: impl Fn() + Send + Sync + 'static,
) -> Result<ShieldSubscription, String> {
    let core = webview.webview();
    let env = webview.environment();
    for &ctx in SHIELD_CONTEXTS {
        unsafe { core.AddWebResourceRequestedFilter(w!("https://*"), ctx) }
            .map_err(|e| format!("Could not add HTTPS shield filter: {e}"))?;
        unsafe { core.AddWebResourceRequestedFilter(w!("http://*"), ctx) }
            .map_err(|e| format!("Could not add HTTP shield filter: {e}"))?;
    }

    let handler = WebResourceRequestedEventHandler::create(Box::new(move |_sender, args| {
        if !enabled.load(Ordering::Relaxed) {
            return Ok(());
        }
        let Some(args) = args else {
            return Ok(());
        };
        let mut ctx = COREWEBVIEW2_WEB_RESOURCE_CONTEXT_OTHER;
        let _ = unsafe { args.ResourceContext(&mut ctx) };
        let Ok(request) = (unsafe { args.Request() }) else {
            return Ok(());
        };
        let mut raw_uri = PWSTR::null();
        if unsafe { request.Uri(&mut raw_uri) }.is_err() {
            return Ok(());
        }
        let uri = take_pwstr(raw_uri);
        let source_url = tab_current_url
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();

        // Never block top-level user navigations; inspect DOCUMENT only for subframes.
        if ctx == COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT
            && (source_url.is_empty() || uri == source_url)
        {
            return Ok(());
        }

        let request_type = map_request_type(ctx);
        let should_block = engine
            .read()
            .map(|guard| guard.check_network(&uri, &source_url, request_type))
            .unwrap_or(false);
        if should_block
            && let Ok(response) = unsafe {
                env.CreateWebResourceResponse(
                    None,
                    403,
                    w!("Blocked by Pulse Shield"),
                    w!("Content-Type: text/plain\r\nCache-Control: no-store"),
                )
            }
        {
            let _ = unsafe { args.SetResponse(&response) };
            on_blocked();
        }
        Ok(())
    }));

    let mut token = 0i64;
    unsafe { core.add_WebResourceRequested(&handler, &mut token) }
        .map_err(|e| format!("Could not attach Pulse Shield handler: {e}"))?;

    Ok(ShieldSubscription { core, token })
}

/// Injects or updates the cosmetic CSS stylesheet inside a loaded page WebView.
pub fn inject_cosmetic_css(webview: &WebView, css: &str) {
    let Ok(css_json) = serde_json::to_string(css) else {
        return;
    };
    let script = format!(
        "(()=>{{let s=document.getElementById('pulse-shield-cosmetic');if(!s){{s=document.createElement('style');s.id='pulse-shield-cosmetic';(document.head||document.documentElement)?.appendChild(s);}}if(s)s.textContent={css_json};}})();"
    );
    let _ = webview.evaluate_script(&script);
}
