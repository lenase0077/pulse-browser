//! Windows-only WebView2 adapter for Pulse Shield (`adblock-rust`).
//!
//! Blocks matching ad/tracker/miner/subframe network requests before they
//! download, injects per-site cosmetic CSS and uBlock-compatible scriptlets,
//! and registers a `document_start` YouTube ad pruner via
//! `AddScriptToExecuteOnDocumentCreated` so ads inside `ytInitialPlayerResponse`
//! and `/youtubei/v1/player` are stripped before YouTube's player executes.
//! Media streams, images, fonts, stylesheets, websockets, and manifests bypass
//! the UI-thread filter for maximum speed.

#![cfg(windows)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use pulse_browser::shield::ShieldEngine;
use webview2_com::{
    AddScriptToExecuteOnDocumentCreatedCompletedHandler, Microsoft::Web::WebView2::Win32::*,
    WebResourceRequestedEventHandler, take_pwstr,
};
use windows::core::{HSTRING, PCWSTR, PWSTR, w};
use wry::{WebView, WebViewExtWindows};

/// Targeted resource contexts inspected by Pulse Shield.
const SHIELD_CONTEXTS: &[COREWEBVIEW2_WEB_RESOURCE_CONTEXT] = &[
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_PING,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT,
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_OTHER,
];

/// Runs at `document_start` inside every frame, but immediately exits on any
/// host other than `youtube.com` / `*.youtube.com`.
const YOUTUBE_DOC_START_SCRIPT: &str = r#"(() => {
  'use strict';
  if (!/(^|\.)youtube\.com$/i.test(location.hostname)) return;
  if (window.__pulseYtShield) return;
  window.__pulseYtShield = true;

  const AD_KEYS = ['adPlacements', 'playerAds', 'adSlots', 'adBreakHeartbeatParams'];
  const PLAYER_URL_RE = /\/youtubei\/v1\/(?:player|next)|\/playlist(?:\?|$)/;

  const pruneObject = obj => {
    if (!obj || typeof obj !== 'object') return obj;
    if (Array.isArray(obj)) {
      for (let i = 0; i < obj.length; i++) pruneObject(obj[i]);
      return obj;
    }
    for (let i = 0; i < AD_KEYS.length; i++) {
      const k = AD_KEYS[i];
      if (k in obj) {
        try { delete obj[k]; } catch (_) { obj[k] = undefined; }
      }
    }
    if (obj.playerResponse && typeof obj.playerResponse === 'object') {
      pruneObject(obj.playerResponse);
    }
    return obj;
  };

  // 1. Trap `window.ytInitialPlayerResponse` before YouTube reads it.
  try {
    let initialVal = pruneObject(window.ytInitialPlayerResponse);
    Object.defineProperty(window, 'ytInitialPlayerResponse', {
      configurable: true,
      get() { return initialVal; },
      set(v) { initialVal = pruneObject(v); }
    });
  } catch (_) {}

  // 2. Prune parsed JSON payloads carrying YouTube ad keys.
  try {
    const origParse = JSON.parse;
    JSON.parse = function () {
      const res = origParse.apply(this, arguments);
      return pruneObject(res);
    };
  } catch (_) {}

  // 3. Prune `Response.prototype.json` and `window.fetch` for player endpoints.
  try {
    const origJson = Response.prototype.json;
    Response.prototype.json = function () {
      return origJson.apply(this, arguments).then(pruneObject);
    };
  } catch (_) {}

  try {
    const origFetch = window.fetch;
    window.fetch = function (input, init) {
      const url = typeof input === 'string' ? input : (input && input.url) || '';
      const p = origFetch.apply(this, arguments);
      if (!PLAYER_URL_RE.test(url)) return p;
      return p.then(resp => {
        try {
          const clone = resp.clone();
          return clone.text().then(text => {
            if (!text || (!text.includes('adPlacements') && !text.includes('playerAds') && !text.includes('adSlots'))) {
              return resp;
            }
            const pruned = JSON.stringify(pruneObject(JSON.parse(text)));
            return new Response(pruned, {
              status: resp.status,
              statusText: resp.statusText,
              headers: resp.headers
            });
          }).catch(() => resp);
        } catch (_) {
          return resp;
        }
      });
    };
  } catch (_) {}

  // 4. Prune XHR player/playlist responses.
  try {
    const origOpen = XMLHttpRequest.prototype.open;
    const origRespText = Object.getOwnPropertyDescriptor(XMLHttpRequest.prototype, 'responseText');
    const origResp = Object.getOwnPropertyDescriptor(XMLHttpRequest.prototype, 'response');
    XMLHttpRequest.prototype.open = function (method, url) {
      this.__pulseYtUrl = String(url || '');
      return origOpen.apply(this, arguments);
    };
    if (origRespText && origRespText.get) {
      Object.defineProperty(XMLHttpRequest.prototype, 'responseText', {
        configurable: true,
        get() {
          const txt = origRespText.get.call(this);
          if (this.__pulseYtUrl && PLAYER_URL_RE.test(this.__pulseYtUrl) && typeof txt === 'string' &&
              (txt.includes('adPlacements') || txt.includes('playerAds') || txt.includes('adSlots'))) {
            try { return JSON.stringify(pruneObject(JSON.parse(txt))); } catch (_) {}
          }
          return txt;
        }
      });
    }
    if (origResp && origResp.get) {
      Object.defineProperty(XMLHttpRequest.prototype, 'response', {
        configurable: true,
        get() {
          const val = origResp.get.call(this);
          if (this.__pulseYtUrl && PLAYER_URL_RE.test(this.__pulseYtUrl) && val && typeof val === 'object') {
            try { return pruneObject(val); } catch (_) {}
          }
          return val;
        }
      });
    }
  } catch (_) {}

  // 5. Instant cosmetic hiding for feed ads, banner promos, overlays, and anti-adblock modals.
  const injectYtStyle = () => {
    if (document.getElementById('pulse-yt-shield-css')) return;
    const style = document.createElement('style');
    style.id = 'pulse-yt-shield-css';
    style.textContent = [
      'ytd-ad-slot-renderer',
      'ytd-in-feed-ad-layout-renderer',
      'ytd-promoted-sparkles-web-renderer',
      'ytd-promoted-video-renderer',
      'ytd-banner-promo-renderer',
      'ytd-display-ad-renderer',
      'ytd-companion-slot-renderer',
      'ytd-action-companion-ad-renderer',
      'ytd-statement-banner-renderer',
      'ytd-masthead-ad-v3-renderer',
      '#player-ads',
      '.ytp-ad-overlay-container',
      '.ytp-ad-message-container',
      '.ytp-ad-image-overlay',
      'tp-yt-paper-dialog:has(ytd-enforcement-message-view-model)',
      'ytd-enforcement-message-view-model'
    ].join(',') + '{display:none!important;visibility:hidden!important;}';
    (document.head || document.documentElement)?.appendChild(style);
  };
  injectYtStyle();
  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', injectYtStyle, { once: true });
  }

  // 6. Fast-skip fallback for any server-side stitched ad (`SSAP`).
  let wasMuted = null;
  const skipActiveAd = () => {
    const player = document.getElementById('movie_player');
    if (!player) return;
    const isAd = player.classList.contains('ad-showing') || player.classList.contains('ad-interrupting');
    const video = player.querySelector('video');
    if (!isAd) {
      if (wasMuted !== null && video) {
        try { video.muted = wasMuted; } catch (_) {}
        wasMuted = null;
      }
      return;
    }
    const skipBtn = document.querySelector('.ytp-skip-ad-button, .ytp-ad-skip-button-modern, .ytp-ad-skip-button');
    if (skipBtn) {
      try { skipBtn.click(); } catch (_) {}
    }
    if (video && Number.isFinite(video.duration) && video.duration > 0) {
      if (wasMuted === null) wasMuted = video.muted;
      try {
        video.muted = true;
        if (video.currentTime < video.duration - 0.1) video.currentTime = video.duration;
      } catch (_) {}
    }
  };
  const startObserver = () => {
    skipActiveAd();
    const target = document.getElementById('movie_player') || document.body || document.documentElement;
    if (!target) return;
    new MutationObserver(skipActiveAd).observe(target, {
      subtree: true,
      childList: true,
      attributes: true,
      attributeFilter: ['class']
    });
  };
  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', startObserver, { once: true });
  } else {
    startObserver();
  }
})();"#;

fn map_request_type(ctx: COREWEBVIEW2_WEB_RESOURCE_CONTEXT) -> &'static str {
    match ctx {
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT => "script",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST => "xmlhttprequest",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH => "fetch",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_PING => "ping",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT => "sub_frame",
        _ => "other",
    }
}

fn install_youtube_doc_script(core: &ICoreWebView2, slot: &Arc<Mutex<Option<String>>>) {
    if slot.lock().ok().is_some_and(|g| g.is_some()) {
        return;
    }
    let script = HSTRING::from(YOUTUBE_DOC_START_SCRIPT);
    let slot_cb = Arc::clone(slot);
    let handler =
        AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(move |err, id| {
            if err.is_ok()
                && !id.is_empty()
                && let Ok(mut guard) = slot_cb.lock()
            {
                *guard = Some(id);
            }
            Ok(())
        }));
    if let Err(error) =
        unsafe { core.AddScriptToExecuteOnDocumentCreated(PCWSTR(script.as_ptr()), &handler) }
    {
        eprintln!("shield: AddScriptToExecuteOnDocumentCreated failed: {error}");
    }
}

fn remove_youtube_doc_script(core: &ICoreWebView2, slot: &Arc<Mutex<Option<String>>>) {
    let id = slot.lock().ok().and_then(|mut g| g.take());
    if let Some(id) = id {
        let h_id = HSTRING::from(id);
        let _ = unsafe { core.RemoveScriptToExecuteOnDocumentCreated(PCWSTR(h_id.as_ptr())) };
    }
}

/// RAII subscription holding the WebView2 event token and optional
/// `document_start` script id. Drop BEFORE dropping the associated `WebView`.
pub struct ShieldSubscription {
    core: ICoreWebView2,
    token: i64,
    doc_script_id: Arc<Mutex<Option<String>>>,
}

impl ShieldSubscription {
    /// Installs or removes the `document_start` YouTube pruner when Shield toggles.
    pub fn sync_enabled(&self, enabled: bool) {
        if enabled {
            install_youtube_doc_script(&self.core, &self.doc_script_id);
        } else {
            remove_youtube_doc_script(&self.core, &self.doc_script_id);
        }
    }
}

impl Drop for ShieldSubscription {
    fn drop(&mut self) {
        remove_youtube_doc_script(&self.core, &self.doc_script_id);
        if let Err(error) = unsafe { self.core.remove_WebResourceRequested(self.token) } {
            eprintln!("shield: remove_WebResourceRequested failed: {error}");
        }
    }
}

/// Attaches Pulse Shield request interception and `document_start` YouTube ad
/// pruning to a page WebView.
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

    let enabled_for_handler = Arc::clone(&enabled);
    let handler = WebResourceRequestedEventHandler::create(Box::new(move |_sender, args| {
        if !enabled_for_handler.load(Ordering::Relaxed) {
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

    let doc_script_id = Arc::new(Mutex::new(None));
    if enabled.load(Ordering::Relaxed) {
        install_youtube_doc_script(&core, &doc_script_id);
    }

    Ok(ShieldSubscription {
        core,
        token,
        doc_script_id,
    })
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

/// Injects uBlock-compatible scriptlets (`##+js(...)`) into a page WebView.
pub fn inject_scriptlets(webview: &WebView, script: &str) {
    let _ = webview.evaluate_script(script);
}
