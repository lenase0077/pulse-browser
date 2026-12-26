//! Windows-only WebView2 adapter for real page favicons (`ICoreWebView2_15`).
//!
//! Fetches PNG favicon bytes through WebView2's cache (no extra network request
//! from Rust), verifies the PNG signature, caps size at 32 KiB, and encodes as
//! a `data:image/png;base64,...` URI for trusted chrome rendering.

#![cfg(windows)]

use std::ffi::c_void;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use webview2_com::{
    FaviconChangedEventHandler, GetFaviconCompletedHandler, Microsoft::Web::WebView2::Win32::*,
};
use windows::Win32::System::Com::IStream;
use windows::core::Interface;
use wry::{WebView, WebViewExtWindows};

const MAX_FAVICON_BYTES: usize = 32 * 1024;
const PNG_MAGIC: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// RAII subscription holding the WebView2 `FaviconChanged` token.
/// Drop BEFORE dropping the associated `WebView`.
pub struct FaviconSubscription {
    core15: ICoreWebView2_15,
    token: i64,
}

impl Drop for FaviconSubscription {
    fn drop(&mut self) {
        unsafe {
            let _ = self.core15.remove_FaviconChanged(self.token);
        }
    }
}

/// Registers a `FaviconChanged` handler on `webview`.
pub fn attach(
    webview: &WebView,
    on_favicon: impl Fn(Option<String>) + Send + Sync + 'static,
) -> Result<FaviconSubscription, String> {
    let core15: ICoreWebView2_15 = webview
        .webview()
        .cast()
        .map_err(|e| format!("WebView2 favicon API unavailable: {e}"))?;
    let core15_cb = core15.clone();
    let on_favicon = Arc::new(on_favicon);

    let handler = FaviconChangedEventHandler::create(Box::new(move |_sender, _args| {
        let _ = catch_unwind(AssertUnwindSafe(|| {
            let cb = Arc::clone(&on_favicon);
            let done = GetFaviconCompletedHandler::create(Box::new(move |result, stream| {
                let data_uri = if result.is_ok() {
                    stream.and_then(|s| read_png_stream_as_data_uri(&s))
                } else {
                    None
                };
                cb(data_uri);
                Ok(())
            }));
            unsafe {
                let _ = core15_cb.GetFavicon(COREWEBVIEW2_FAVICON_IMAGE_FORMAT_PNG, &done);
            }
        }));
        Ok(())
    }));

    let mut token = 0i64;
    unsafe { core15.add_FaviconChanged(&handler, &mut token) }
        .map_err(|e| format!("add_FaviconChanged failed: {e}"))?;
    Ok(FaviconSubscription { core15, token })
}

fn read_png_stream_as_data_uri(stream: &IStream) -> Option<String> {
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let mut read = 0u32;
        let hr = unsafe {
            stream.Read(
                buf.as_mut_ptr() as *mut c_void,
                buf.len() as u32,
                Some(&mut read),
            )
        };
        if hr.is_err() || read == 0 {
            break;
        }
        let n = read as usize;
        if out.len() + n > MAX_FAVICON_BYTES {
            return None;
        }
        out.extend_from_slice(&buf[..n]);
    }
    png_bytes_to_data_uri(&out)
}

/// Validates PNG magic + size cap (<= 32 KiB) and encodes as a `data:image/png;base64,...` URI.
pub(crate) fn png_bytes_to_data_uri(bytes: &[u8]) -> Option<String> {
    if bytes.len() < PNG_MAGIC.len()
        || bytes.len() > MAX_FAVICON_BYTES
        || bytes[..PNG_MAGIC.len()] != PNG_MAGIC
    {
        return None;
    }
    let mut uri = String::from("data:image/png;base64,");
    encode_base64_into(bytes, &mut uri);
    Some(uri)
}

fn encode_base64_into(bytes: &[u8], out: &mut String) {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut chunks = bytes.chunks_exact(3);
    for c in &mut chunks {
        let n = ((c[0] as u32) << 16) | ((c[1] as u32) << 8) | (c[2] as u32);
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(TABLE[((n >> 6) & 63) as usize] as char);
        out.push(TABLE[(n & 63) as usize] as char);
    }
    let rem = chunks.remainder();
    if rem.len() == 1 {
        let n = (rem[0] as u32) << 16;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push('=');
        out.push('=');
    } else if rem.len() == 2 {
        let n = ((rem[0] as u32) << 16) | ((rem[1] as u32) << 8);
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(TABLE[((n >> 6) & 63) as usize] as char);
        out.push('=');
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_base64_rfc4648() {
        for (input, expected) in [
            (b"".as_slice(), ""),
            (b"f", "Zg=="),
            (b"fo", "Zm8="),
            (b"foo", "Zm9v"),
            (b"foobar", "Zm9vYmFy"),
        ] {
            let mut out = String::new();
            encode_base64_into(input, &mut out);
            assert_eq!(out, expected);
        }
    }
}
