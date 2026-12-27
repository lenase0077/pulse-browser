<div align="center">

<img src="assets/banner.svg" alt="Pulse Browser — Lightweight native Windows browser built in Rust" width="100%" />

<br />

[![Rust Edition 2024](https://img.shields.io/badge/Rust-Edition_2024-e43717?style=for-the-badge&logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![Platform Windows](https://img.shields.io/badge/Platform-Windows_10%2F11-0078D6?style=for-the-badge&logo=windows&logoColor=white)](https://developer.microsoft.com/en-us/microsoft-edge/webview2/)
[![Latest Release](https://img.shields.io/badge/Download-v0.1.5-ff4d5f?style=for-the-badge&logo=github&logoColor=white)](https://github.com/lenase0077/pulse-browser/releases/latest)
[![License MIT](https://img.shields.io/badge/License-MIT-ff4d5f?style=for-the-badge)](LICENSE)
[![Tests Passing](https://img.shields.io/badge/Tests-237_passing-10b981?style=for-the-badge)](tests/)
[![Ko-fi](https://img.shields.io/badge/Support-Ko--fi-ff5e5b?style=for-the-badge&logo=ko-fi&logoColor=white)](https://ko-fi.com/linceros)

<p>
  <strong>A fast, customizable, privacy-first Windows browser shell built in Rust + WebView2.</strong><br />
  Zero Electron bloat · Workspaces · Zero-reload tab sleep · Built-in ad blocker · Friendly settings.
</p>

<p>
  <a href="#features">Features</a> ·
  <a href="#footprint--benchmarks">Benchmarks</a> ·
  <a href="#screenshots">Screenshots</a> ·
  <a href="#quick-start">Quick Start</a> ·
  <a href="#architecture">Architecture</a> ·
  <a href="#security-model">Security</a> ·
  <a href="#support">Support</a>
</p>

</div>

---

## Showcase

<div align="center">
  <img src="assets/pulse-showcase.gif" alt="Pulse Browser animated feature showcase" width="100%" />
  <p>
    <a href="assets/pulse-showcase.mp4"><strong>▶ Watch full HD promo video (MP4)</strong></a>
    &nbsp;·&nbsp;
    <a href="https://lenase0077.github.io/pulse-browser/docs/showcase.html"><strong>🧭 Launch interactive spotlight tour</strong></a>
    &nbsp;·&nbsp;
    <a href="https://github.com/lenase0077/pulse-browser/releases/latest"><strong>⬇ Download v0.1.5 (Windows)</strong></a>
  </p>
</div>

> **Note:** Open the [live interactive spotlight tour](https://lenase0077.github.io/pulse-browser/docs/showcase.html) (or [`docs/showcase.html`](docs/showcase.html) locally) to click through zooming hotspots, switch accent colors live, and watch the full 1280×720 promo video.

---

## Features

| Feature | What it does |
| --- | --- |
| **Workspaces** | 4 built-in workspaces (`General`, `Gaming`, `Work`, `Study`) via `Ctrl+Alt+1–4`. Outgoing tabs freeze via WebView2 `TrySuspend` — **0% CPU, zero page reloads** when switching back. |
| **Pulse Shield** | Native Brave [`adblock-rust`](https://github.com/brave/adblock-rust) engine with network blocking, cosmetic filtering, **31 uBlock-compatible scriptlets**, and silent background list updates. |
| **Simple & Detailed Settings** | Opens in a calm, jargon-free **Simple** mode (5 everyday categories) for normal users. One click unlocks **Detailed** mode (8 categories, telemetry, Tracking Prevention, HTTPS-First, per-site permissions & shortcuts). |
| **Offline Zero-JS Speed Dial** | Static start page at `https://pulse-home.localhost/` with strict `script-src 'none'` CSP, PNG favicon caching, custom local wallpapers (`PNG`/`JPEG`/`WebP`), zero-JS gadgets, and a native **`+ Add shortcut`** bar. |
| **Top Bar or Vertical Sidebar** | Toggle between a classic top tabstrip and a vertical sidebar using the exact same single chrome WebView — **zero extra processes or RAM**. |
| **Privacy-First Defaults** | Fail-closed startup permission reset, default-DENY site permissions, HTTPS-First upgrades, private tabs, DPAPI-encrypted native password/autofill storage (always off in private tabs), and one-click cookie clearing. |
| **Frameless Custom Chrome** | Undecorated native window with rounded corners, drop shadow, tapered neon active tab accent, Command Palette (`Ctrl+K`), slide-in resizable right drawer (`History`, `Downloads`, `Bookmarks`), and 6 built-in themes + custom hex accent. |
| **Multi-Window & Import** | Full multi-window support (`Ctrl+N`, `Move tab to new window`) and safe bookmark import with folders from Opera GX, Chrome, Edge, Brave, Vivaldi, or Firefox HTML exports. |

---

## Footprint & Benchmarks

Measured on Windows 11 with a cold start on the default Start Page (isolated profile, release build). Unlike many shell benchmarks that only report the tiny host executable, we measure the **entire WebView2 process tree** honestly:

| Metric | Measured | Notes |
| --- | ---: | --- |
| **Release executable (`pulse-browser.exe`)** | **6.07 MB** | Standalone native Rust binary — zero bundled Chromium / zero Electron |
| **Rust shell process only** | **4.3 MB** Private (`24.2 MB` WS) | Chrome host, `adblock-rust`, Workspaces, session worker |
| **WebView2 tree (`7 × msedgewebview2.exe`)** | **216.9 MB** Private (`380.4 MB` WS) | Shared OS Edge WebView2 runtime rendering Chrome + Start Page |
| **Total cold-start RAM (full tree)** | **~221 MB** Private (`~405 MB` WS) | Complete end-to-end footprint with zero hidden child processes |

- Background tabs in inactive Workspaces (or after the sleep timeout) are suspended via WebView2 `TrySuspend` — **0% CPU** and instant resume without reloading.
- Heavy web apps (YouTube, Discord, etc.) consume Chromium rendering memory regardless of browser shell; Pulse minimizes the **browser overhead**, not the site's JavaScript.

---

## Screenshots

<table>
  <tr>
    <td width="50%" align="center">
      <img src="assets/screenshots/hero-start.png" alt="Pulse Crimson start page with Speed Dial and Workspaces" />
      <br /><sub><b>Pulse Crimson</b> — Workspaces, Speed Dial &amp; <code>+ Add shortcut</code></sub>
    </td>
    <td width="50%" align="center">
      <img src="assets/screenshots/theme-cyan.png" alt="Cyber Cyan theme with Nebula wallpaper" />
      <br /><sub><b>Cyber Cyan + Nebula</b> — 6 themes &amp; custom local wallpapers</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <img src="assets/screenshots/sidebar-violet.png" alt="Vertical Sidebar mode with Neon Violet theme" />
      <br /><sub><b>Vertical Sidebar</b> — Single WebView, zero extra RAM</sub>
    </td>
    <td width="50%" align="center">
      <img src="assets/screenshots/settings-simple.png" alt="Simple Settings mode" />
      <br /><sub><b>Settings (Simple Mode)</b> — Clean &amp; friendly by default</sub>
    </td>
  </tr>
  <tr>
    <td colspan="2" align="center">
      <img src="assets/screenshots/settings-detailed.png" alt="Detailed Settings mode" width="75%" />
      <br /><sub><b>Settings (Detailed Mode)</b> — Full power-user control one click away</sub>
    </td>
  </tr>
</table>

---

## Quick Start

### Prerequisites
- Windows 10/11 with the [Microsoft Edge WebView2 Runtime](https://developer.microsoft.com/en-us/microsoft-edge/webview2/) (preinstalled on most Windows 11 systems)
- [Rust](https://www.rust-lang.org/tools/install) (Edition 2024)

### Build & Run

```powershell
git clone https://github.com/lenase0077/pulse-browser.git
cd pulse-browser
cargo run --release
```

### Optional Shortcuts (Start Menu & Desktop)

```powershell
.\scripts\install-shortcut.ps1 -Desktop
```

### Live UI Development

Reload `src/chrome.html` and `src/start.html` on save without recompiling Rust (debug builds only; release embeds all assets verbatim):

```powershell
.\scripts\dev-ui.ps1
```

---

## Architecture

Pulse Browser keeps a small, auditable, modular Rust codebase with **zero** Electron or Node runtime dependencies:

```text
src/
├── main.rs               # Thin crate root (35 lines) -> app::run()
├── lib.rs                # Core domain library (bookmarks, history, import, preferences, session, shield, tabs)
├── app/
│   ├── mod.rs            # App struct & startup bootstrap
│   ├── types.rs          # Shared enums, events, IPC DTOs & CLI parsing
│   ├── layout.rs         # Native bounds math (top bar, sidebar, drawer, bookmarks bar)
│   ├── security.rs       # Strict URL/origin guards, reserved namespace & shortcut validation
│   ├── storage.rs        # Startup loaders, favicons cache, wallpapers, session worker & file picker
│   ├── webviews.rs       # WebView2 creation, custom protocols & visibility/layout sync
│   ├── ui_bridge.rs      # Native -> chrome/drawer/settings state bridge
│   ├── tabs_ops.rs       # Tabs, Workspaces, zero-reload suspend & multi-window
│   ├── data_ops.rs       # Bookmarks, shortcuts, history & preferences mutations
│   ├── ipc.rs            # Domain-split trusted IPC dispatcher
│   ├── events.rs         # winit ApplicationHandler & global keyboard accelerators
│   └── icon.rs           # Procedural 32×32 RGBA window/taskbar icon
├── chrome.html           # Trusted browser chrome & slide-in drawer UI
├── settings.html         # Full-viewport Simple / Detailed Settings UI
└── start.html            # Zero-JS static offline Speed Dial page
```

### Verification

```powershell
cargo fmt --all -- --check
cargo test --all-targets          # 237 passed (121 lib + 110 bin + 6 example)
cargo clippy --all-targets -- -D warnings
node tests\panel-exclusivity.cjs  # Chrome UI, panels, omnibox, shortcuts & ARIA

# Isolated Win32 UIA smoke tests (never touch your real profile)
powershell -NoProfile -ExecutionPolicy Bypass -File tests\start-page-smoke.ps1
powershell -NoProfile -ExecutionPolicy Bypass -File tests\bookmarks-smoke.ps1
powershell -NoProfile -ExecutionPolicy Bypass -File tests\security-smoke.ps1
```

---

## Security Model

Pulse Browser is honest about what it is and is not:

- **WebView2 engine:** websites render using the installed Microsoft Edge WebView2 runtime, not a custom engine.
- **No IPC on remote pages:** only trusted local chrome WebViews (`pulse://localhost/`) receive an IPC handler, verified by exact origin and byte cap (`MAX_IPC_BYTES = 4096`).
- **Zero-JS Start Page:** `src/start.html` enforces `script-src 'none'` and has no IPC; the `+ Add shortcut` link is intercepted strictly when the active tab is the exact `https://pulse-home.localhost/` origin.
- **Fail-closed startup:** existing WebView2 permission grants are reset to DENY before any remote page loads (with a 5-second timeout).
- **Trusted OAuth / SSO popups:** scripted and ad popups stay blocked, while explicit user gestures (`Middle-click`, `Ctrl+Click`) open tabs and a strict HTTPS allowlist (`accounts.google.com`, `login.microsoftonline.com`, `appleid.apple.com`, `github.com/login`, `discord.com/oauth2/`, `checkout.stripe.com`, `*.auth0.com`, `*.okta.com`, `*.firebaseapp.com/__/auth/`, etc.) preserves `window.opener` so sign-in flows work natively (unless blocked by Shield).
- **Local data only:** session, bookmarks, history, preferences, favicons, and custom wallpaper live under `%LOCALAPPDATA%\Pulse Browser\`. No telemetry is sent anywhere.
- **Unsigned indie binaries:** if you distribute prebuilt `.exe` binaries without a code-signing certificate, Windows SmartScreen will show an "Unknown publisher" warning. Building from source avoids it completely.

---

<details>
<summary><strong>⌨️ Keyboard Shortcuts</strong></summary>

<br />

| Shortcut | Action |
| --- | --- |
| `Ctrl+T` / `Ctrl+N` / `Ctrl+Shift+N` | New tab / New window / Private tab |
| `Ctrl+W` / `Ctrl+Shift+T` | Close tab / Reopen closed tab |
| `Ctrl+Alt+1–4` | Switch workspace (`General`, `Gaming`, `Work`, `Study`) |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | Cycle tabs inside active workspace |
| `Ctrl+1–9` | Jump to tab index inside active workspace |
| `Ctrl+L` / `Ctrl+K` / `Ctrl+F` | Focus address bar / Command Palette / Find in page |
| `Ctrl+H` / `Ctrl+J` / `Ctrl+,` | History drawer / Downloads drawer / Full Settings |
| `Ctrl+D` / `Ctrl+Shift+B` / `Ctrl+Shift+O` | Bookmarks / Toggle bookmarks bar / Bookmarks Manager |
| `Ctrl++` / `Ctrl+-` / `Ctrl+0` | Zoom in / out / reset |
| `F11` / `F12` | Fullscreen / DevTools |

</details>

---

## Credits

- Built with [`wry`](https://github.com/tauri-apps/wry), [`winit`](https://github.com/rust-windowing/winit), [`webview2-com`](https://github.com/tauri-apps/webview2-com), and [`windows-rs`](https://github.com/microsoft/windows-rs).
- Ad & tracker blocking powered by Brave's [`adblock-rust`](https://github.com/brave/adblock-rust) (MPL-2.0) and community filter lists fetched at runtime ([uBlock Origin uAssets](https://github.com/uBlockOrigin/uAssets), EasyList, EasyPrivacy, AdGuard).

---

## Support

Pulse Browser is free and open source under the [MIT License](LICENSE).
If you enjoy the project or want to support future releases:

<div align="center">
  <a href="https://ko-fi.com/linceros">
    <img src="https://img.shields.io/badge/Buy_me_a_coffee-ko--fi.com%2Flinceros-ff5e5b?style=for-the-badge&logo=ko-fi&logoColor=white" alt="Support on Ko-fi" />
  </a>
</div>
