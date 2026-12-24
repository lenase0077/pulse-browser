# downloads-destination-gate memory

## 2026-12-05 - Isolated prototype (QUARANTINED: UNSAFE FOR INTEGRATION)

- Added `experiments/rune-shell/downloads-destination-gate/` as an isolated Rust crate (own workspace, `#![forbid(unsafe_code)]`, no WebView2/COM/UI/network/download enabling). **Not wired. Not safe to wire as-is.**
- Prototype behavior (for analysis only): pure/testable collision planning via injected exists predicate; deterministic temp suffix `.pulse-download-partial`; commit helper uses `hard_link(temp, final)` then `remove_file(temp)`; no file precreation.
- Empirical Windows validation (local): Rust `std::fs::rename` overwrites existing destination (probe); `std::fs::hard_link` fails with `AlreadyExists` when destination exists and preserves both files (probe). Rename is not used.

### Independent review blockers (must fix before any integration)

- **Predictable unowned temp path**: deterministic temp name in target dir; attacker can precreate/swap.
- **Hardlink source provenance / inode sharing**: no source identity verification; hardlink can alias attacker-owned inode/content.
- **Junction/symlink/reparse swaps**: no canonicalization/containment/reparse-point trust checks.
- **Partial-commit misleading outcome**: if hard_link succeeds and temp removal fails, API returns Err but final already exists and temp remains (exact outcome covered by regression test).
- **Auto-rename without exact consent**: planner selects `name (n).ext` automatically; real flow needs explicit user consent for renamed target (covered by regression test).
- **Windows filename validation gaps**: only basic single-component checks here; full Windows policy must come from `downloads-gate` + integration enforcement.
- **TOCTOU**: existence checks are racy.
- **Not atomic**: no atomic no-overwrite Windows guarantee.

### Tests (focused, Windows)

- `cargo test` in `downloads-destination-gate`: 14 passed, 0 failed.
- Includes regression tests: auto-rename without consent; partial-commit returns Err while final exists and temp remains (deterministic remove-failure seam).

### Status

Prototype quarantined/docs marked UNSAFE FOR INTEGRATION. No wiring. No GUI.
