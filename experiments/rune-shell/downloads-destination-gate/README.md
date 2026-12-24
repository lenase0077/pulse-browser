# downloads-destination-gate

**PROTOTYPE — UNSAFE FOR INTEGRATION (logical security; no Rust `unsafe` keyword).**

Isolated experiment for download destination planning/finalization for `rune-shell`.
No downloads are enabled. Not wired into `rune-shell`. No WebView2/COM/UI.

## Do not use as-is

This crate must NOT be wired into real download flows without redesign. It has
known logical-security blockers.

## Known blockers (not fixed here)

- **Predictable unowned temp path**: temp path is deterministic (`<final>.pulse-download-partial[-n]`) in the target dir. A sibling attacker can precreate/swap it.
- **Hardlink source provenance / inode sharing**: commit uses `hard_link(temp, final)` then `remove_file(temp)` without verifying temp identity/provenance. Hardlinking can alias an attacker-owned source inode.
- **Junction/symlink/reparse swaps**: no canonicalization/containment/reparse-point trust checks for target dir or paths.
- **Partial-commit misleading outcome**: if hard_link succeeds and temp removal fails, `finalize_no_overwrite` returns `Err` but the final file already exists and temp remains. Callers may treat this as failure and mishandle it.
- **Auto-rename without exact consent**: planner auto-selects `name (1).ext` etc. Real download UX must get explicit user consent before using a renamed path.
- **Windows filename validation gaps**: this crate only enforces basic single-component checks (no slash/backslash/colon/NUL/dot-segment). Full Windows policy (reserved devices, trailing dot/space, control/bidi/format chars, length, ADS semantics) is owned by `downloads-gate` and must be enforced by integration.
- **TOCTOU**: existence checks are racy.
- **Not atomic**: no atomic no-overwrite rename guarantee on Windows.

Do NOT claim canonicalize/random alone fixes these blockers.

## What the prototype currently does

- Pure/testable candidate selection with injected existence predicate.
- Plans a final path + temp path (no precreation).
- Commits temp->final with `hard_link + remove_file` (no overwrite on existing destination in observed Windows probe; not atomic; same-volume assumption).

## Empirical Windows notes (local probe, not a safety proof)

- Rust `std::fs::rename` overwrote an existing destination on Windows (observed). Not used.
- `std::fs::hard_link` failed with `AlreadyExists` when destination existed and preserved both files (observed).

## Tests

Focused tests use isolated temp dirs.

```powershell
cd experiments/rune-shell/downloads-destination-gate
cargo test
```
