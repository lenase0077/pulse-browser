# Local Wry patch (isolated to rune-shell experiment)

- **Upstream**: `wry` 0.58.2 from crates.io (Apache-2.0 OR MIT). Original
  license files are preserved in this directory (`LICENSE-APACHE`,
  `LICENSE-MIT`, `LICENSE.spdx`).
- **Why this is vendored here**: rune-shell needs an explicit, opt-in way to
  suppress Wry's WebView2 `DownloadStarting` handler registration so an
  experimental native single-owner always-cancel handler can be registered
  without two handlers owning the same event. This is isolated to the
  `experiments/rune-shell` workspace via `[patch.crates-io]`; the Cargo
  registry is not modified.
- **Scope of code change (minimal)**:
  - `src/lib.rs`: added
    `WebViewAttributes::download_starting_registration_suppressed: bool`
    (default `false`) and builder method
    `with_download_starting_registration_suppressed(bool)`.
  - `src/webview2/mod.rs`: when the flag is `true`, skip the
    `add_DownloadStarting` registration block. Default `false` preserves
    upstream behavior exactly.
- **Default behavior**: unchanged. Existing callers that do not set the flag
  get the same Wry 0.58.2 behavior.
- **Non-goals / not wired by default**: this patch does not enable downloads,
  does not add a download UI, and does not change rune-shell's default deny
  path. rune-shell's default release path continues to use Wry's explicit deny
  handler.
- **Safety note**: suppressing Wry registration means the caller owns download
  safety. The caller must register a native cancel handler before any remote
  navigation to avoid a momentary default-allow window. rune-shell only uses
  this in an optional experimental path that builds without an initial
  navigation, registers the native cancel handler, then navigates to the
  internal blank/home page.
- **Tradeoffs**: vendoring copies the full upstream crate (large) but keeps the
  diff tiny, auditable, and isolated; no registry mutation; no upstream API
  breakage. An alternative would be a smaller source patch applied at build
  time, but that is harder to audit/build reproducibly in this workspace.
