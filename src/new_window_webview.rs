//! Windows-only WebView2 adapter that distinguishes genuine user clicks on
//! `<a href="..." target="_blank" rel="noopener">` links from unsolicited
//! `window.open(...)` popups using a per-tab, one-time keyed MAC token passed
//! via `ICoreWebView2NewWindowRequestedEventArgs2::Name`.
//!
//! Security model:
//! - The 64-bit random key `(k0, k1)` lives only inside a private
//!   `document_start` closure (never exposed on `window`).
//! - Only trusted, non-prevented, unmodified primary-button clicks on `<a>`
//!   elements with `http(s):` hrefs and a non-`_self`/`_parent`/`_top` target
//!   mint a token.
//! - Each sequence number is single-use and cleared on main-frame navigation.
//! - Pulse still denies the native popup window and opens an isolated tab
//!   (no `window.opener`, no referer leakage), and Pulse Shield still checks
//!   the URL for ad/popup rules.

#![cfg(windows)]

use std::collections::HashSet;
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex};

use webview2_com::{
    Microsoft::Web::WebView2::Win32::*, NewWindowRequestedEventHandler, take_pwstr,
};
use windows::core::{Interface, PWSTR};
use wry::{WebView, WebViewExtWindows};

const MAX_CONSUMED_SEQS: usize = 2048;

/// Deterministic 32-bit-lane keyed PRF (bit-exact in Rust and JavaScript).
pub fn compute_anchor_mac(k0: u32, k1: u32, seq: u32) -> u64 {
    let mut a = k0 ^ seq.wrapping_mul(0x9e37_79b1);
    let mut b = k1 ^ seq.wrapping_mul(0x85eb_ca77);
    a = (a ^ (a >> 16)).wrapping_mul(0x7feb_352d);
    b = (b ^ (b >> 15)).wrapping_mul(0x846c_a68b);
    a ^= b.rotate_left(13);
    b = (b ^ (a >> 16)).wrapping_mul(0xc2b2_ae3d);
    a = (a ^ (a >> 16)).wrapping_mul(0x27d4_eb2f);
    ((a as u64) << 32) | (b as u64)
}

#[cfg(test)]
pub fn format_anchor_token(k0: u32, k1: u32, seq: u32) -> String {
    format!("__pulse_a_{seq}_{:016x}", compute_anchor_mac(k0, k1, seq))
}

pub fn verify_and_consume_anchor_token(
    name: &str,
    k0: u32,
    k1: u32,
    consumed: &mut HashSet<u32>,
) -> bool {
    let Some(rest) = name.strip_prefix("__pulse_a_") else {
        return false;
    };
    let Some((seq_str, mac_hex)) = rest.split_once('_') else {
        return false;
    };
    if mac_hex.len() != 16 {
        return false;
    }
    let Ok(seq) = seq_str.parse::<u32>() else {
        return false;
    };
    if seq == 0 || consumed.contains(&seq) {
        return false;
    }
    let Ok(provided) = u64::from_str_radix(mac_hex, 16) else {
        return false;
    };
    let expected = compute_anchor_mac(k0, k1, seq);
    if provided != expected {
        return false;
    }
    if consumed.len() >= MAX_CONSUMED_SEQS {
        consumed.clear();
    }
    consumed.insert(seq);
    true
}

fn random_u32_pair() -> (u32, u32) {
    let mut h1 = RandomState::new().build_hasher();
    h1.write_u64(0x5075_6c73_654b_3031);
    let mut h2 = RandomState::new().build_hasher();
    h2.write_u64(0x5075_6c73_654b_3032);
    let k0 = h1.finish() as u32;
    let k1 = h2.finish() as u32;
    (k0 | 1, k1 | 1)
}

/// Shared per-tab state between the synchronous `NewWindowRequested` observer
/// and wry's deferred `with_new_window_req_handler`.
pub struct AnchorLinkState {
    k0: u32,
    k1: u32,
    consumed_seqs: Mutex<HashSet<u32>>,
    verified_url: Mutex<Option<String>>,
}

impl Default for AnchorLinkState {
    fn default() -> Self {
        Self::new()
    }
}

impl AnchorLinkState {
    pub fn new() -> Self {
        let (k0, k1) = random_u32_pair();
        Self {
            k0,
            k1,
            consumed_seqs: Mutex::new(HashSet::new()),
            verified_url: Mutex::new(None),
        }
    }

    #[cfg(test)]
    fn with_keys(k0: u32, k1: u32) -> Self {
        Self {
            k0,
            k1,
            consumed_seqs: Mutex::new(HashSet::new()),
            verified_url: Mutex::new(None),
        }
    }

    pub fn reset_document(&self) {
        if let Ok(mut consumed) = self.consumed_seqs.lock() {
            consumed.clear();
        }
        if let Ok(mut url) = self.verified_url.lock() {
            *url = None;
        }
    }

    pub fn verify_and_record(&self, name: &str, uri: &str) -> bool {
        let valid = self.consumed_seqs.lock().is_ok_and(|mut consumed| {
            verify_and_consume_anchor_token(name, self.k0, self.k1, &mut consumed)
        });
        if valid {
            if let Ok(mut slot) = self.verified_url.lock() {
                *slot = Some(uri.to_string());
            }
            true
        } else {
            false
        }
    }

    pub fn take_verified_url(&self) -> Option<String> {
        self.verified_url
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
    }

    /// Builds the `document_start` script registered via `wry::WebViewBuilder::with_initialization_script`
    /// so it is guaranteed to be installed synchronously before the first navigation.
    pub fn build_script(&self) -> String {
        let k0 = self.k0;
        let k1 = self.k1;
        format!(
            r#"(() => {{
  'use strict';
  if (window !== window.top) return;
  const K0 = {k0} >>> 0;
  const K1 = {k1} >>> 0;
  let seq = 0;
  const macHex = s => {{
    let a = (K0 ^ Math.imul(s, 0x9e3779b1)) >>> 0;
    let b = (K1 ^ Math.imul(s, 0x85ebca77)) >>> 0;
    a = Math.imul((a ^ (a >>> 16)) >>> 0, 0x7feb352d) >>> 0;
    b = Math.imul((b ^ (b >>> 15)) >>> 0, 0x846ca68b) >>> 0;
    a = (a ^ (((b << 13) | (b >>> 19)) >>> 0)) >>> 0;
    b = Math.imul((b ^ (a >>> 16)) >>> 0, 0xc2b2ae3d) >>> 0;
    a = Math.imul((a ^ (a >>> 16)) >>> 0, 0x27d4eb2f) >>> 0;
    return a.toString(16).padStart(8, '0') + b.toString(16).padStart(8, '0');
  }};
  window.addEventListener('click', event => {{
    try {{
      if (!event.isTrusted || event.defaultPrevented) return;
      if (event.button !== 0 || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
      const t = event.target;
      const el = t && t.closest ? t.closest('a[href]') : null;
      if (!el || el.hasAttribute('download')) return;
      const proto = (el.protocol || '').toLowerCase();
      if (proto !== 'http:' && proto !== 'https:') return;
      const target = (el.getAttribute('target') || '').trim();
      const tl = target.toLowerCase();
      if (!target || tl === '_self' || tl === '_parent' || tl === '_top') return;
      seq = (seq + 1) >>> 0;
      if (seq === 0) seq = 1;
      const prevTarget = target;
      const hadRel = el.hasAttribute('rel');
      const prevRel = hadRel ? el.getAttribute('rel') : null;
      el.setAttribute('target', '__pulse_a_' + seq + '_' + macHex(seq));
      if (hadRel) el.removeAttribute('rel');
      setTimeout(() => {{
        try {{
          el.setAttribute('target', prevTarget);
          if (hadRel && prevRel !== null) el.setAttribute('rel', prevRel);
        }} catch (_) {{}}
      }}, 0);
    }} catch (_) {{}}
  }}, false);
}})();"#
        )
    }
}

/// RAII subscription holding the WebView2 `NewWindowRequested` token.
/// Drop BEFORE dropping the associated `WebView`.
pub struct NewWindowSubscription {
    webview: ICoreWebView2,
    token: i64,
}

impl Drop for NewWindowSubscription {
    fn drop(&mut self) {
        unsafe {
            let _ = self.webview.remove_NewWindowRequested(self.token);
        }
    }
}

/// Registers the synchronous `NewWindowRequested` verifier on `webview`.
/// Callers must register `state.build_script()` via `with_initialization_script`
/// on the `WebViewBuilder` so the tagger runs before the first document commits.
pub fn attach(
    webview: &WebView,
    state: Arc<AnchorLinkState>,
) -> Result<NewWindowSubscription, String> {
    let core = webview.webview();
    let state_for_handler = Arc::clone(&state);
    let handler = NewWindowRequestedEventHandler::create(Box::new(move |_wv, args| {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let Some(args) = args else {
                return;
            };
            let Ok(args2) = args.cast::<ICoreWebView2NewWindowRequestedEventArgs2>() else {
                return;
            };
            let mut raw_name = PWSTR::null();
            if unsafe { args2.Name(&mut raw_name) }.is_err() {
                return;
            }
            let name = take_pwstr(raw_name);
            if !name.starts_with("__pulse_a_") {
                return;
            }
            let mut raw_uri = PWSTR::null();
            if unsafe { args.Uri(&mut raw_uri) }.is_err() {
                return;
            }
            let uri = take_pwstr(raw_uri);
            let _ = state_for_handler.verify_and_record(&name, &uri);
        }));
        Ok(())
    }));
    let mut token = 0_i64;
    unsafe { core.add_NewWindowRequested(&handler, &mut token) }
        .map_err(|error| format!("add_NewWindowRequested failed: {error}"))?;

    Ok(NewWindowSubscription {
        webview: core,
        token,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_is_deterministic_and_verifies_once() {
        let state = AnchorLinkState::with_keys(0x1234_5678, 0x9abc_def0);
        let tok = format_anchor_token(0x1234_5678, 0x9abc_def0, 1);
        assert!(tok.starts_with("__pulse_a_1_"));
        assert!(state.verify_and_record(&tok, "https://cc0-models.com/"));
        assert_eq!(
            state.take_verified_url().as_deref(),
            Some("https://cc0-models.com/")
        );
        assert_eq!(state.take_verified_url(), None);
        // Replay must be rejected.
        assert!(!state.verify_and_record(&tok, "https://evil.example/"));
        assert_eq!(state.take_verified_url(), None);
    }

    #[test]
    fn rejects_tampered_and_invalid_tokens() {
        let mut consumed = HashSet::new();
        let tok = format_anchor_token(0x1111_2222, 0x3333_4444, 7);
        let bad = format!("{}0", &tok[..tok.len() - 1]);
        let bad = if bad == tok {
            format!("{}1", &tok[..tok.len() - 1])
        } else {
            bad
        };
        assert!(!verify_and_consume_anchor_token(
            &bad,
            0x1111_2222,
            0x3333_4444,
            &mut consumed
        ));
        assert!(!verify_and_consume_anchor_token(
            "_blank",
            0x1111_2222,
            0x3333_4444,
            &mut consumed
        ));
        assert!(!verify_and_consume_anchor_token(
            &format_anchor_token(0x1111_2222, 0x3333_4444, 0),
            0x1111_2222,
            0x3333_4444,
            &mut consumed
        ));
    }

    #[test]
    fn reset_document_clears_consumed_and_pending_url() {
        let state = AnchorLinkState::with_keys(0xaaaa_bbbb, 0xcccc_dddd);
        let tok = format_anchor_token(0xaaaa_bbbb, 0xcccc_dddd, 1);
        assert!(state.verify_and_record(&tok, "https://example.com/"));
        state.reset_document();
        assert_eq!(state.take_verified_url(), None);
        assert!(state.verify_and_record(&tok, "https://example.com/2"));
    }
}
