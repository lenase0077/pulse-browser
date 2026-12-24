# downloads-gate memory

## 2026-12-05 - First isolated work unit (no download enabling)

- Added `experiments/rune-shell/downloads-gate/` as a pure isolated Rust crate (own workspace, #![forbid(unsafe_code)], no COM, no file writes, no IPC). Dependency: `url = "2"` for robust source URL parsing.
- Implemented strict Windows filename validation/sanitization for untrusted download names:
  - trims Unicode whitespace
  - rejects control chars and risky bidi/format controls (U+00AD, U+034F, U+061C, U+200B-U+200F, U+202A-U+202E, U+2060-U+2069, U+FEFF)
  - rejects path separators, ADS/drive `:`, Windows-invalid chars
  - rejects traversal segments (`.`/`..`) and trailing-dot names after trim
  - rejects reserved DOS device names case-insensitively, including extension forms and space-before-dot aliases: CON/PRN/AUX/NUL/CONIN$/CONOUT$/CLOCK$/COM0-9/LPT0-9
  - rejects COM/LPT Unicode numeric lookalikes (superscripts/fullwidth digits) in the device-number slot
  - rejects names > 255 UTF-16 code units
  - no lossy char replacement; invalid => error; optional explicit fallback helper
- Implemented conservative source URL validation: http/https only, robust `url::Url` parse, no credentials (including explicit `@` authority rejection), host required, control chars rejected, max 2048 bytes.
- Implemented pure consent/deferral state machine:
  - begin validates request/URL/filename
  - deferral required before consent resolution; deferral allowed exactly once
  - second deferral => denied
  - cancel/error/deny => denied
  - allow => approved plan only (no file write performed)
  - terminal states preserved (no reason overwrite); post-terminal transitions return original terminal state
  - no `Clone` on authority types (prevents in-process duplication); no global OS-level exactly-once claim
- Focused tests pass (26): traversal/reserved/unicode/control+bidi/format, space-dot aliases, COM/LPT lookalikes, trailing dot/space, UTF-16 length, URL policy, deferral-required, consent cancel/error/deny, double deferral, terminal preservation/double completion.
- Not wired into `experiments/rune-shell/src/main.rs`. Existing Wry download handlers remain deny-by-default.
- No GUI/global input. No release overwrite. No existing files modified.

## 2026-12-05 - Wry 0.58.2 audit + minimal patch + native single-owner cancel groundwork

- **Wry 0.58.2 audit (local source, Windows/WebView2 path)**:
  - `WebViewAttributes::default()` sets `download_started_handler = Some(|_, _| true)` (allow-all default).
  - `src/webview2/mod.rs` registers `add_DownloadStarting` when either started or completed handler is Some. If only completed handler is set, no cancel/handled is applied (unsafe for deny intent).
  - In vendored source, `attach_handlers` is called at line 522 and initial navigation occurs later at line 641; DownloadStarting registration is inside `attach_handlers` (before initial navigation). Rune-shell's initial nav is `about:blank` and remote navs happen later.
  - No upstream API to opt out of DownloadStarting registration.
- **Minimal isolated patch**: vendored `wry` 0.58.2 to `experiments/rune-shell/vendor/wry-0.58.2/` (licenses preserved) and added `download_starting_registration_suppressed: bool` (default false) + builder method. Default behavior unchanged. Patched only the Windows webview2 registration gate. Wired into rune-shell workspace via `[patch.crates-io]` (no Cargo registry mutation).
- **Native single-owner cancel gate**: added `experiments/rune-shell/downloads-native-gate/` (COM isolated; no forbid(unsafe_code) in that crate; rune-shell keeps deny(unsafe_code)). Registers one DownloadStarting handler that always `Cancel=true`, `Handled=true` (best effort), no file writes, no UI.
- **Rune-shell wiring (optional, experimental, fail-closed)**: env `RUNE_SHELL_EXPERIMENTAL_NATIVE_DOWNLOAD_CANCEL=1` builds webview with no initial URL, suppresses Wry DownloadStarting registration, registers native cancel handler, then navigates to `about:blank`. Registration failure / initial blank nav failure => tab build error (fail closed). Default path unchanged: explicit Wry deny handler remains.
- **Tradeoff / limitation**: vendoring copies full wry 0.58.2 source but diff is tiny and auditable; isolated to experiment workspace. Experimental path loses the old Wry-callback "Download blocked" status text because it uses the native cancel handler (no app callback). No GUI/WebView2 runtime verification performed. No downloads enabled.


## 2026-12-05 - Native DownloadStarting deferral+Complete (experimental, deny-only)

- Extended `experiments/rune-shell/downloads-native-gate/` (still experimental, env-gated, default path unchanged).
- Handler now takes a WebView2 deferral via `GetDeferral()`, attempts `SetCancel(true)` and best-effort `SetHandled(true)`, then calls `Complete()` exactly once.
- Ordering guarantee is structural via `CancelBeforeCompleteGuard` (test seam): cancel is attempted before complete on explicit deny path and on panic/drop (teardown) paths. Complete is attempted exactly once (idempotent finish + Drop guard).
- If `GetDeferral()` fails, code falls back to cancel+handled without deferral and logs honestly (no complete possible).
- If `SetCancel` / `SetHandled` / `Complete` fail, errors are logged and outcome is reported honestly (no false "cancelled/complete confirmed" claim).
- No allow path, no `ResultFilePath` set, no file writes, no remote IPC, no UI.
- Rune-shell wiring/API unchanged (`register_always_cancel` same signature; main.rs still env-gated, fail-closed registration before initial blank nav).
- Proof: focused unit/mock tests in `downloads-native-gate` pass (8 tests) covering cancel-before-complete ordering, exactly-once complete, drop/panic paths, cancel/handled/complete error reporting, and no-deferral fallback. `cargo check -p rune-shell` (workspace) finished with warnings-only (pre-existing dead_code warnings), no errors.
- NOT proven: real WebView2 runtime DownloadStarting firing, real deferral object behavior, or actual cancellation effect in a live browser session. No isolated desktop WebView2 runtime test was run (would require GUI/WebView2 runtime; no foreground/global input used). No download was enabled.

## 2026-12-07 - Consent binding model (pure, no IO/COM)

- Added a separately testable pure consent binding model in `src/lib.rs`: `OpaqueNativeIdentity`, `ConsentBindingInput`, `ConsentBinding`, `ConsentBindingError`, `ConsentBindingMismatch`.
- Binding captures exact validated source URL + exact validated output name (`sanitize_windows_filename`, no auto-rename, no fallback) + opaque destination identity + opaque request identity supplied by the native layer.
- Any destination/name/source/identity change invalidates the binding (`matches`/`first_mismatch`).
- No IO/COM/filesystem/path canonicalization/OS-handle verification. The crate does not claim verified identities or OS-level guarantees.
- Existing APIs left intact; no browser wiring; no download enabling.
- Focused tests added/passing in this crate: `cargo test` => 36 passed, 0 failed.

## 2026-12-07 - Consent binding narrow audit fix

- **Name exactness**: `ConsentBindingInput::new` now rejects changed exact output names when `sanitize_windows_filename` would normalize them (`sanitized != raw` => `FilenameError::NotExact`). Prevents silent trim of a contrary exact destination name.
- **URL canonical length**: `validate_source_url` rejects canonicalized output that exceeds `MAX_SOURCE_URL_BYTES` (policy bound applies to trimmed raw input and canonicalized output).
- **Docs**: Binding documented as advisory equality only (not actual consent, not authority to write, not revocation/invalidation of external consent state, not OS/handle/path identity verification). Clarified raw-vs-canonical URL comparison (stored canonical string) and that `Clone`/`Eq` reuse is not fresh consent/verified identity. Fixed misleading "ASCII whitespace" trim wording to Unicode `str::trim()`.
- **APIs**: Preserved existing APIs; added `FilenameError::NotExact` (additive). No IO/COM/wiring/download enabling.
- **Verification**: `cargo test` in `experiments/rune-shell/downloads-gate` PASS (39 passed, 0 failed).
