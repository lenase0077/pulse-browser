//! Windows-only WebView2 audio state & mute adapter (`ICoreWebView2_8`).

#![cfg(windows)]

use webview2_com::{IsDocumentPlayingAudioChangedEventHandler, Microsoft::Web::WebView2::Win32::*};
use windows::core::{BOOL, Interface};
use wry::{WebView, WebViewExtWindows};

/// RAII subscription holding the WebView2 audio-playing event token.
/// Drop BEFORE dropping the associated `WebView`.
pub struct AudioSubscription {
    core8: ICoreWebView2_8,
    token: i64,
}

impl Drop for AudioSubscription {
    fn drop(&mut self) {
        unsafe {
            let _ = self.core8.remove_IsDocumentPlayingAudioChanged(self.token);
        }
    }
}

/// Subscribes to `IsDocumentPlayingAudioChanged` on a page WebView.
pub fn attach(
    webview: &WebView,
    on_playing_changed: impl Fn(bool) + Send + Sync + 'static,
) -> Result<AudioSubscription, String> {
    let core8: ICoreWebView2_8 = webview
        .webview()
        .cast()
        .map_err(|e| format!("ICoreWebView2_8 unavailable: {e}"))?;
    let handler =
        IsDocumentPlayingAudioChangedEventHandler::create(Box::new(move |sender, _args| {
            if let Some(sender) = sender
                && let Ok(sender8) = sender.cast::<ICoreWebView2_8>()
            {
                let mut playing = BOOL::default();
                if unsafe { sender8.IsDocumentPlayingAudio(&mut playing) }.is_ok() {
                    on_playing_changed(playing.as_bool());
                }
            }
            Ok(())
        }));
    let mut token = 0i64;
    unsafe { core8.add_IsDocumentPlayingAudioChanged(&handler, &mut token) }
        .map_err(|e| format!("add_IsDocumentPlayingAudioChanged failed: {e}"))?;
    Ok(AudioSubscription { core8, token })
}

/// Mutes or unmutes a page WebView natively.
pub fn set_muted(webview: &WebView, muted: bool) -> Result<(), String> {
    let core8: ICoreWebView2_8 = webview
        .webview()
        .cast()
        .map_err(|e| format!("ICoreWebView2_8 unavailable: {e}"))?;
    unsafe { core8.SetIsMuted(muted) }.map_err(|e| format!("SetIsMuted failed: {e}"))
}
