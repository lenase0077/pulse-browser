# downloads-gate

Isolated, pure-Rust download safety decisions for `rune-shell`.

## Status (honest)

**No downloads are enabled.** This crate is pure policy groundwork. Existing
rune-shell default path still uses Wry's explicit deny handler
(`with_download_started_handler(|_, _| false)`). No download UI, no file
writes, no allow path.

New related groundwork (still not enabling downloads):
- `../downloads-native-gate/` provides an experimental native single-owner
  WebView2 `DownloadStarting` handler that **always cancels** (COM-isolated,
  no file writes). It takes a WebView2 deferral, attempts cancel before
  `Complete()`, and completes exactly once via an RAII/test-seamed guard
  (including panic/drop paths). It is only used by an optional env-gated
  rune-shell path.
- `../vendor/wry-0.58.2/` is a minimal local patch of Wry 0.58.2 (default
  behavior unchanged) adding an opt-out flag for DownloadStarting registration
  so the native single-owner handler can be used without double-registration.
  See `../vendor/wry-0.58.2/PATCH.md`.

This is a pure policy foundation, not OS-level enforcement. Real download safety also
requires native handle/lifecycle wiring, atomic destination selection, and platform-specific
checks in a future integration layer.

## What this crate provides

- Pure untrusted filename validation/sanitization for Windows-safe single filename
  components (no paths).
- Pure source URL validation (conservative policy): `http`/`https` only, robust
  `url::Url` parse, no credentials, no control chars, host required, max 2048 bytes.
- A pure consent/deferral state machine for a single download request.
- A pure advisory consent-binding equality model for an exact validated output
  name and opaque native-layer destination/request identities (no auto-rename;
  mismatch is advisory equality only, not revocation/authority/verified identity).

## What this crate does NOT do

- No file writes.
- No COM / WebView2 calls.
- No network / IPC.
- No UI.
- No download enabling.
- No changes to `src/main.rs` or existing Wry deny handlers.
- No global OS-level exactly-once guarantee (in-process authority is modeled by consuming
  the state machine; no `Clone` on authority types).

## Filename validation decisions (exact)

`sanitize_windows_filename(raw)` trims surrounding Unicode whitespace (`str::trim()`)
and then validates the trimmed name. It returns the trimmed name on success or an error.
No lossy character replacement is performed.

Rejected:
- Empty / whitespace-only.
- Any Unicode control character (`char::is_control()`).
- Risky Unicode bidi/format controls: U+00AD, U+034F, U+061C, U+200B-U+200F, U+202A-U+202E,
  U+2060-U+2069, U+FEFF.
- Path separators: `/` and `\`.
- `:` (NTFS alternate data stream / drive separator; also blocks drive-like prefixes).
- Windows-invalid filename characters: `<`, `>`, `"`, `|`, `?`, `*`.
- Traversal/dot segments: `.` and `..` (exact match after trim).
- Names ending with `.` after trim (Windows strips trailing dots; rejecting avoids ambiguity/collisions).
  Trailing Unicode whitespace is removed by trim as an explicit normalization.
- Reserved DOS device names, case-insensitively, including extension forms and
  trailing-space/dot aliases in the device base:
  `CON`, `PRN`, `AUX`, `NUL`, `CONIN$`, `CONOUT$`, `CLOCK$`,
  `COM0`-`COM9`, `LPT0`-`LPT9` (also rejects Unicode numeric lookalikes in the COM/LPT slot,
  e.g. superscripts/fullwidth digits).
- Names longer than 255 UTF-16 code units.

Accepted examples: `report.pdf`, `my file (1).zip`, Unicode names without forbidden controls.

## Consent/deferral state machine

`DownloadConsentState` models one download request:

1. `begin(request)` validates source URL and filename. Invalid input => `Denied`.
2. `AwaitingConsent { deferral_used: false }` means the native/UI layer must defer once.
3. `defer()` consumes the single deferral. A second deferral => `Denied(DeferralAlreadyUsed)`.
4. `resolve_consent(Allow|Deny|Cancel|Error)` is only valid after deferral.
   - before deferral => `Denied(DeferralRequired)`
   - `Allow` => `Approved { plan }` (plan only; **no file write**)
   - `Deny` / `Cancel` / `Error` => `Denied`
5. Terminal states are preserved (no reason overwrite). Invalid post-terminal transitions return
   the original terminal state.

The state machine is pure and deterministic. It does not perform IO. It prevents in-process
authority duplication by consuming `self` and not implementing `Clone` for authority types.

## Consent binding model (exact target, advisory equality)

`ConsentBinding` is a separate, testable pure model that captures an exact
validated target for advisory equality comparison:

- `source_url` (validated by the same URL policy; stored as the canonicalized URL string)
- `exact_output_name` (validated by `sanitize_windows_filename`; must already be exact — if normalization would change it, construction is rejected; **no auto-rename, no fallback**)
- `destination_identity` (opaque token supplied by the native layer)
- `request_identity` (opaque token supplied by the native layer)

Rules:

- Equality is advisory only: a match means the compared stored strings are equal. It is **not** actual user consent, **not** authority to write, **not** OS/handle/path identity verification, and **not** a revocation mechanism.
- A mismatch means the compared values differ; it does not itself revoke or invalidate any external consent state.
- Source URL comparison is raw-vs-canonical in practice: callers must compare against the stored canonicalized URL value (an un-canonicalized raw string will not match unless identical).
- Exact output name construction rejects changed names (`sanitized != raw`) instead of silently trimming.
- `OpaqueNativeIdentity` is trimmed and must be non-empty. It is treated as an exact opaque value only; this crate does not verify identity.
- The binding is `Clone`/`Eq` for comparison convenience only; reuse does not prove fresh consent or verified identity.
- No IO, no COM, no filesystem/path canonicalization, no OS/handle identity verification.
- No download enabling, no browser wiring.

## Tests

Focused unit tests cover traversal/separators/ADS, reserved device names (including CLOCK$,
space-before-dot aliases, COM/LPT Unicode numeric lookalikes), invalid chars, control/bidi/format
Unicode, trailing dot/space, UTF-16 length, source URL policy (including canonicalized-length
bound), deferral-required, consent cancel/error/deny, double deferral, terminal-state
preservation/double completion, and the consent binding model (exact validated output name,
reject changed/non-exact names, no auto-rename/fallback, opaque identity validation, stored
canonical URL / raw-vs-canonical comparison, and advisory mismatch on source/name/destination
identity/request identity change).

Run:

```powershell
cd experiments/rune-shell/downloads-gate
cargo test
```
