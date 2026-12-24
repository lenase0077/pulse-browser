# downloads-native-gate

Experimental native single-owner WebView2 `DownloadStarting` handler for rune-shell.

## Status

**No downloads enabled.** Experimental only. Default rune-shell path unchanged.

## What it does

- Registers one `DownloadStarting` handler on a WebView2 core (`ICoreWebView2_4`).
- Takes a deferral (`GetDeferral`) when available.
- Attempts `SetCancel(true)` and best-effort `SetHandled(true)`.
- Calls `Complete()` exactly once.
- Ordering is structural: cancel is attempted before complete.
- Panic/drop safety: RAII guard attempts cancel-before-complete and complete-once.

## What it does NOT do

- No allow path.
- No `ResultFilePath` selection.
- No file writes.
- No UI / consent prompt.
- No remote IPC / scripts / navigation interception.
- No default-path wiring.

## Test instrumentation (opt-in only)

- Default builds do **not** read/download-gate test env vars for structured logging and do **not** append any log file.
- To compile the isolated harness instrumentation, enable the non-default Cargo feature `download-gate-test-log`.
- When that feature is enabled, `RUNE_SHELL_DOWNLOAD_GATE_TEST_LOG=1` emits a structured outcome line and `RUNE_SHELL_DOWNLOAD_GATE_TEST_LOG_FILE=<path>` appends that same line to the given file (test harness use only).
- Normal release builds must not enable this feature.

## Proof / limits

- Unit/mock tests prove orchestration ordering, exactly-once completion, panic/drop behavior, and honest error reporting.
- Prior isolated real-WebView2 desktop run evidence (recorded in session, not reproduced by this patch): deferral acquired, cancel confirmed, complete confirmed, foreground unchanged, no probe download file found in checked locations. This is harness evidence, not a full OS/filesystem/download-manager guarantee.
- Not proven here: complete real-WebView2 runtime coverage across all download sources/OS states (no broad GUI/runtime matrix run in this patch).
