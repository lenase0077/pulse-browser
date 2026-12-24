# Rune dev tools for rune-shell (non-disruptive)

This experiment uses Rune + Rune Kit at pinned rev `72250ec391bf3d2528b84f2c4616f36e9ffcf9a4`
(`https://github.com/anomalyco/rune`). These scripts add practical, non-disruptive
developer workflows alongside Rune Kit. They do **not** modify `src/main.rs`, do **not**
install anything globally, and do **not** auto-restart or foreground GUI windows.

## Rune CLI: `rune check` / `rune doctor`

Script: `scripts/rune-cli.ps1`

Runs Rune CLI commands when available, using the pinned Rune checkout/rev. Resolution order:

1. `RUNE_CLI_BIN` env var (explicit binary path)
2. `rune` on PATH
3. Pinned cargo-git checkout under `CARGO_HOME/git/checkouts/rune-*/72250ec` (runs via
   `cargo run --manifest-path ... -p rune-cli -- ...` with `CARGO_TARGET_DIR` in temp; no
   global install; checkout source not modified)
4. `cargo run --git https://github.com/anomalyco/rune --rev <pinned> -p rune-cli -- ...`
   (Cargo git cache; no global install)

Examples (from `experiments/rune-shell`):

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\rune-cli.ps1 doctor
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\rune-cli.ps1 check
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\rune-cli.ps1 check --pins-only
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\rune-cli.ps1 doctor -DryRun
```

Notes:
- `rune check`/`doctor` are Rune CLI diagnostics. They may report project pin/layout issues;
  treat output as developer guidance, not a production guarantee.
- No GUI windows are opened by these commands.

## Headless UI snapshots (Rune tooling)

Script: `scripts/headless-ui-snapshot.ps1`

Uses Rune's headless tooling flags (`--tree`, `--snap`, `--size`, `--at`, `--settle`)
to capture offscreen UI snapshots without opening a visible window. Runs with isolated
`LOCALAPPDATA`/`TEMP`/session/bookmarks under `%TEMP%\opencode\rune-shell-headless-*`.

Examples:

```powershell
# Headless element tree snapshot (JSON)
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\headless-ui-snapshot.ps1 -Mode tree -Settle -OutFile .\artifacts\ui-tree.json

# Headless offscreen image snapshot (PNG) - requires a built binary or -Build
powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\headless-ui-snapshot.ps1 -Mode snap -Settle -Build -OutFile .\artifacts\ui-snap.png
```

Honesty/caveats:
- Headless/offscreen capture; **no visible foreground window** is intended.
- `--tree` is a structural/UI tree snapshot, not a pixel render.
- `--snap` is Rune offscreen rendering. **WebView2 child composition/page pixels may be
  unverified/unavailable** in this capture path; do not claim it proves page visuals.
- No production Pulse data is touched. No global install. No autorestart.
