//! PROTOTYPE — UNSAFE FOR INTEGRATION (logical security; no Rust `unsafe` keyword).
//!
//! This crate is an isolated experiment for destination path planning/finalization.
//! It is NOT safe to wire into real download flows as-is.
//!
//! # Known integration blockers (documented, not fixed here)
//!
//! - **Predictable unowned temp path**: temp name is deterministic/suffix-based in
//!   the target directory; an attacker-controlled sibling can precreate/swap it.
//! - **Hardlink source provenance / inode sharing**: commit uses
//!   `hard_link(temp, final)` then `remove_file(temp)`; source identity is not
//!   verified and hardlinking can share inode/content aliasing with an attacker-owned
//!   temp file.
//! - **Junction/symlink/reparse swaps**: directory/path trust is not established;
//!   canonicalization/reparse-point containment checks are not performed.
//! - **Partial-commit outcome is misleading**: if hard_link succeeds and temp
//!   removal fails, the function returns `Err` but the final file already exists
//!   (and temp remains). Callers can mis-handle this as a failed commit.
//! - **Auto-rename without exact consent**: planner auto-selects `name (n).ext`
//!   collisions; a real download UX requires explicit user consent for renamed paths.
//! - **Windows filename validation gaps**: this crate only checks single-component
//!   basics; full Windows device/ADS/trailing-dot/whitespace/length policy belongs
//!   to `downloads-gate` and integration must enforce it.
//! - **TOCTOU**: existence checks are racy; commit-time checks are not a full fix.
//! - **Not atomic**: no atomic no-overwrite rename guarantee on Windows.
//!
//! Do NOT claim canonicalize/random alone fixes these blockers.

#![forbid(unsafe_code)]

use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub const DEFAULT_MAX_COLLISION_ATTEMPTS: u32 = 10_000;
pub const DEFAULT_TEMP_SUFFIX: &str = ".pulse-download-partial";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DestinationError {
    EmptyFilename,
    InvalidFilenameComponent,
    DirectoryNotDirectory,
    TooManyCollisions { attempts: u32 },
    Io { context: &'static str, kind: io::ErrorKind, message: String },
}

impl fmt::Display for DestinationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DestinationError::EmptyFilename => f.write_str("filename is empty"),
            DestinationError::InvalidFilenameComponent => {
                f.write_str("filename must be a single path component")
            }
            DestinationError::DirectoryNotDirectory => {
                f.write_str("destination directory is not a directory")
            }
            DestinationError::TooManyCollisions { attempts } => {
                write!(f, "could not find a non-colliding destination after {attempts} attempts")
            }
            DestinationError::Io { context, kind, message } => {
                write!(f, "{context}: {kind:?}: {message}")
            }
        }
    }
}

impl std::error::Error for DestinationError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DestinationTransactionPlan {
    /// Directory where the download will be finalized.
    pub directory: PathBuf,
    /// Chosen no-overwrite filename (single component).
    pub final_name: String,
    /// Full final destination path (not precreated).
    pub final_path: PathBuf,
    /// Full temp path for a temp-then-commit flow (not precreated).
    pub temp_path: PathBuf,
}

impl DestinationTransactionPlan {
    /// The caller-controlled temp path where bytes may be written before commit.
    /// This crate does not create this file.
    pub fn temp_path(&self) -> &Path {
        &self.temp_path
    }

    /// The final no-overwrite destination path. This crate does not create this file.
    pub fn final_path(&self) -> &Path {
        &self.final_path
    }
}

/// UNSAFE FOR INTEGRATION (logical security): prototype planner.
///
/// Blockers: predictable temp name, TOCTOU, no dir/junction trust checks, and
/// automatic collision rename without explicit user consent.
/// Do not use as a real download destination decision without redesign.
pub fn plan_no_overwrite_destination(
    directory: &Path,
    preferred_filename: &str,
) -> Result<DestinationTransactionPlan, DestinationError> {
    ensure_directory(directory)?;
    let mut exists = |path: &Path| path_exists_no_follow(path);
    plan_no_overwrite_destination_with_exists(
        directory,
        preferred_filename,
        DEFAULT_MAX_COLLISION_ATTEMPTS,
        &mut exists,
    )
}

/// UNSAFE FOR INTEGRATION (logical security): pure planning core prototype.
///
/// Same blockers as `plan_no_overwrite_destination`: auto-rename without consent,
/// predictable temp naming, no path trust/junction containment, TOCTOU.
pub fn plan_no_overwrite_destination_with_exists<F>(
    directory: &Path,
    preferred_filename: &str,
    max_attempts: u32,
    exists: &mut F,
) -> Result<DestinationTransactionPlan, DestinationError>
where
    F: FnMut(&Path) -> Result<bool, DestinationError>,
{
    if max_attempts == 0 {
        return Err(DestinationError::TooManyCollisions { attempts: 0 });
    }
    let preferred = validate_single_filename_component(preferred_filename)?;
    let final_name = choose_no_overwrite_name(directory, &preferred, max_attempts, exists)?;
    let final_path = directory.join(&final_name);
    let temp_name = choose_no_overwrite_temp_name(directory, &final_path, max_attempts, exists)?;
    let temp_path = directory.join(temp_name);
    Ok(DestinationTransactionPlan {
        directory: directory.to_path_buf(),
        final_name,
        final_path,
        temp_path,
    })
}

fn ensure_directory(directory: &Path) -> Result<(), DestinationError> {
    let meta = fs::symlink_metadata(directory).map_err(|e| DestinationError::Io {
        context: "inspect destination directory",
        kind: e.kind(),
        message: e.to_string(),
    })?;
    if !meta.is_dir() {
        return Err(DestinationError::DirectoryNotDirectory);
    }
    Ok(())
}

fn validate_single_filename_component(name: &str) -> Result<String, DestinationError> {
    if name.is_empty() {
        return Err(DestinationError::EmptyFilename);
    }
    // Defense in depth: destination planning accepts only a single filename component.
    // downloads-gate owns the full Windows filename policy.
    if name == "." || name == ".." {
        return Err(DestinationError::InvalidFilenameComponent);
    }
    if name.contains('/') || name.contains('\\') || name.contains(':') {
        return Err(DestinationError::InvalidFilenameComponent);
    }
    // Also reject embedded NUL which would truncate in some APIs.
    if name.contains('\0') {
        return Err(DestinationError::InvalidFilenameComponent);
    }
    Ok(name.to_string())
}

fn choose_no_overwrite_name<F>(
    directory: &Path,
    preferred: &str,
    max_attempts: u32,
    exists: &mut F,
) -> Result<String, DestinationError>
where
    F: FnMut(&Path) -> Result<bool, DestinationError>,
{
    for n in 0..max_attempts {
        let candidate = if n == 0 {
            preferred.to_string()
        } else {
            suffixed_name(preferred, n)
        };
        let path = directory.join(&candidate);
        if !exists(&path)? {
            return Ok(candidate);
        }
    }
    Err(DestinationError::TooManyCollisions { attempts: max_attempts })
}

fn choose_no_overwrite_temp_name<F>(
    directory: &Path,
    final_path: &Path,
    max_attempts: u32,
    exists: &mut F,
) -> Result<OsString, DestinationError>
where
    F: FnMut(&Path) -> Result<bool, DestinationError>,
{
    let Some(file_name) = final_path.file_name() else {
        return Err(DestinationError::InvalidFilenameComponent);
    };
    for n in 0..max_attempts {
        let mut name = file_name.to_os_string();
        if n == 0 {
            name.push(DEFAULT_TEMP_SUFFIX);
        } else {
            name.push(format!("{DEFAULT_TEMP_SUFFIX}-{n}"));
        }
        let path = directory.join(&name);
        if !exists(&path)? {
            return Ok(name);
        }
    }
    Err(DestinationError::TooManyCollisions { attempts: max_attempts })
}

fn suffixed_name(preferred: &str, n: u32) -> String {
    let (stem, ext) = split_stem_ext(preferred);
    if ext.is_empty() {
        format!("{stem} ({n})")
    } else {
        format!("{stem} ({n}).{ext}")
    }
}

fn split_stem_ext(name: &str) -> (&str, &str) {
    // Avoid treating dotfiles like ".gitignore" as having an empty stem + ext.
    if let Some(dot) = name.rfind('.') {
        if dot > 0 {
            return (&name[..dot], &name[dot + 1..]);
        }
    }
    (name, "")
}

/// Checks path existence without following the final symlink.
///
/// Returns `Ok(false)` for `NotFound`. Returns an error for other I/O errors
/// (permission denied, invalid path, etc.) so callers do not mistake errors for
/// "safe to overwrite".
pub fn path_exists_no_follow(path: &Path) -> Result<bool, DestinationError> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(DestinationError::Io {
            context: "inspect destination path",
            kind: e.kind(),
            message: e.to_string(),
        }),
    }
}

/// UNSAFE FOR INTEGRATION (logical security): prototype commit helper.
///
/// Known blockers:
/// - no source provenance/inode identity verification (hard_link may alias attacker-owned temp)
/// - no directory/junction/reparse containment checks
/// - partial-commit outcome is misleading: on remove-temp failure this returns Err
///   even though final may already exist (hard_link succeeded)
/// - TOCTOU and non-atomic behavior
///
/// This function does NOT use `std::fs::rename` because on Windows `rename` can
/// replace an existing destination (empirically verified).
pub fn finalize_no_overwrite(temp_path: &Path, final_path: &Path) -> Result<(), DestinationError> {
    finalize_no_overwrite_with_remove(temp_path, final_path, &mut |p| fs::remove_file(p))
}

fn finalize_no_overwrite_with_remove<F>(
    temp_path: &Path,
    final_path: &Path,
    remove_temp: &mut F,
) -> Result<(), DestinationError>
where
    F: FnMut(&Path) -> io::Result<()>,
{
    if !path_exists_no_follow(temp_path)? {
        return Err(DestinationError::Io {
            context: "inspect temp download file",
            kind: io::ErrorKind::NotFound,
            message: "temp file does not exist".to_string(),
        });
    }
    // Do not precreate final. hard_link fails if final exists.
    // BLOCKER: no source provenance/inode identity verification.
    fs::hard_link(temp_path, final_path).map_err(|e| DestinationError::Io {
        context: "commit temp download to final destination (hard_link)",
        kind: e.kind(),
        message: e.to_string(),
    })?;
    // BLOCKER: if this fails, caller sees Err but final already exists (partial commit).
    remove_temp(temp_path).map_err(|e| DestinationError::Io {
        context: "remove temp download after commit",
        kind: e.kind(),
        message: e.to_string(),
    })?;
    Ok(())
}

/// Best-effort cleanup for a temp download file. Returns `Ok(())` when the file
/// does not exist.
pub fn cleanup_temp_file(temp_path: &Path) -> Result<(), DestinationError> {
    match fs::remove_file(temp_path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(DestinationError::Io {
            context: "remove temp download file",
            kind: e.kind(),
            message: e.to_string(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(label: &str) -> PathBuf {
        static COUNTER: AtomicUsize = AtomicUsize::new(0);
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "rune-download-destination-gate-{label}-{}-{nanos}-{n}",
            std::process::id()
        ))
    }

    fn make_dir(label: &str) -> PathBuf {
        let dir = unique_temp_dir(label);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn chooses_preferred_name_when_free() {
        let dir = PathBuf::from("C:/downloads");
        let mut exists = |_p: &Path| Ok(false);
        let plan = plan_no_overwrite_destination_with_exists(
            &dir,
            "report.pdf",
            DEFAULT_MAX_COLLISION_ATTEMPTS,
            &mut exists,
        )
        .unwrap();
        assert_eq!(plan.final_name, "report.pdf");
        assert_eq!(plan.final_path, dir.join("report.pdf"));
        assert_eq!(plan.temp_path, dir.join("report.pdf.pulse-download-partial"));
    }

    #[test]
    fn chooses_numbered_candidate_when_colliding() {
        let dir = PathBuf::from("C:/downloads");
        let mut exists = |p: &Path| {
            Ok(p == Path::new("C:/downloads/report.pdf")
                || p == Path::new("C:/downloads/report (1).pdf"))
        };
        let plan = plan_no_overwrite_destination_with_exists(
            &dir,
            "report.pdf",
            DEFAULT_MAX_COLLISION_ATTEMPTS,
            &mut exists,
        )
        .unwrap();
        assert_eq!(plan.final_name, "report (2).pdf");
        assert_eq!(plan.final_path, dir.join("report (2).pdf"));
    }

    #[test]
    fn avoids_temp_path_collision() {
        let dir = PathBuf::from("C:/downloads");
        let mut exists = |p: &Path| {
            // final is free, but first temp candidate is occupied.
            Ok(p == Path::new("C:/downloads/report.pdf.pulse-download-partial"))
        };
        let plan = plan_no_overwrite_destination_with_exists(
            &dir,
            "report.pdf",
            DEFAULT_MAX_COLLISION_ATTEMPTS,
            &mut exists,
        )
        .unwrap();
        assert_eq!(plan.final_name, "report.pdf");
        assert_eq!(
            plan.temp_path,
            dir.join("report.pdf.pulse-download-partial-1")
        );
    }

    #[test]
    fn rejects_empty_and_path_components() {
        let dir = PathBuf::from("C:/downloads");
        let mut exists = |_p: &Path| Ok(false);
        let err = plan_no_overwrite_destination_with_exists(&dir, "", 10, &mut exists).unwrap_err();
        assert_eq!(err, DestinationError::EmptyFilename);
        for bad in [".", "..", "a/b.txt", "a\\b.txt", "../x", "C:foo.txt"] {
            let err = plan_no_overwrite_destination_with_exists(&dir, bad, 10, &mut exists).unwrap_err();
            assert_eq!(err, DestinationError::InvalidFilenameComponent, "{bad}");
        }
        // ':' is a path component concern for this layer; downloads-gate also rejects it.
        // We reject slashes/NUL/dot segments; colon is allowed here? No - better reject to be safe.
    }

    #[test]
    fn bounded_collision_attempts() {
        let dir = PathBuf::from("C:/downloads");
        let mut exists = |_p: &Path| Ok(true);
        let err = plan_no_overwrite_destination_with_exists(&dir, "report.pdf", 3, &mut exists).unwrap_err();
        assert_eq!(err, DestinationError::TooManyCollisions { attempts: 3 });
    }

    #[test]
    fn split_ext_handles_dotfiles() {
        assert_eq!(split_stem_ext(".gitignore"), (".gitignore", ""));
        assert_eq!(split_stem_ext("archive.tar.gz"), ("archive.tar", "gz"));
        assert_eq!(split_stem_ext("report"), ("report", ""));
    }

    #[test]
    fn real_fs_plan_uses_isolated_temp_dir() {
        let dir = make_dir("plan");
        let existing = dir.join("report.pdf");
        fs::write(&existing, b"existing").unwrap();
        let plan = plan_no_overwrite_destination(&dir, "report.pdf").unwrap();
        assert_eq!(plan.final_name, "report (1).pdf");
        assert!(!plan.final_path.exists());
        assert!(!plan.temp_path.exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn finalize_commits_temp_to_final_without_overwrite() {
        let dir = make_dir("commit");
        let temp = dir.join("report.pdf.pulse-download-partial");
        let final_path = dir.join("report.pdf");
        fs::write(&temp, b"downloaded bytes").unwrap();
        finalize_no_overwrite(&temp, &final_path).unwrap();
        assert!(!temp.exists());
        assert_eq!(fs::read(&final_path).unwrap(), b"downloaded bytes");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn finalize_fails_when_final_exists_and_preserves_both() {
        let dir = make_dir("no-overwrite");
        let temp = dir.join("report.pdf.pulse-download-partial");
        let final_path = dir.join("report.pdf");
        fs::write(&temp, b"new bytes").unwrap();
        fs::write(&final_path, b"original bytes").unwrap();
        let err = finalize_no_overwrite(&temp, &final_path).unwrap_err();
        match err {
            DestinationError::Io { kind, .. } => assert_eq!(kind, io::ErrorKind::AlreadyExists),
            other => panic!("expected AlreadyExists IO error, got {other:?}"),
        }
        // No overwrite, temp preserved for caller decision.
        assert_eq!(fs::read(&final_path).unwrap(), b"original bytes");
        assert_eq!(fs::read(&temp).unwrap(), b"new bytes");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn finalize_fails_when_temp_missing() {
        let dir = make_dir("missing-temp");
        let temp = dir.join("missing.partial");
        let final_path = dir.join("report.pdf");
        let err = finalize_no_overwrite(&temp, &final_path).unwrap_err();
        match err {
            DestinationError::Io { kind, .. } => assert_eq!(kind, io::ErrorKind::NotFound),
            other => panic!("expected NotFound IO error, got {other:?}"),
        }
        assert!(!final_path.exists());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn cleanup_temp_file_is_idempotent() {
        let dir = make_dir("cleanup");
        let temp = dir.join("report.pdf.pulse-download-partial");
        fs::write(&temp, b"partial").unwrap();
        cleanup_temp_file(&temp).unwrap();
        assert!(!temp.exists());
        cleanup_temp_file(&temp).unwrap(); // no-op
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn plan_rejects_missing_or_non_directory_target() {
        let dir = unique_temp_dir("missing-dir");
        let err = plan_no_overwrite_destination(&dir, "report.pdf").unwrap_err();
        match err {
            DestinationError::Io { context, kind, .. } => {
                assert_eq!(context, "inspect destination directory");
                assert_eq!(kind, io::ErrorKind::NotFound);
            }
            other => panic!("expected IO NotFound, got {other:?}"),
        }

        let file_dir = make_dir("not-dir");
        let file_path = file_dir.join("not-a-dir");
        fs::write(&file_path, b"x").unwrap();
        let err = plan_no_overwrite_destination(&file_path, "report.pdf").unwrap_err();
        assert_eq!(err, DestinationError::DirectoryNotDirectory);
        fs::remove_dir_all(&file_dir).unwrap();
    }

    #[test]
    fn regression_auto_rename_happens_without_exact_consent() {
        // BLOCKER: planner silently chooses a different final name.
        // A real download flow must get explicit user consent before using a renamed path.
        let dir = PathBuf::from("C:/downloads");
        let mut exists = |p: &Path| Ok(p == Path::new("C:/downloads/report.pdf"));
        let plan = plan_no_overwrite_destination_with_exists(
            &dir,
            "report.pdf",
            DEFAULT_MAX_COLLISION_ATTEMPTS,
            &mut exists,
        )
        .unwrap();
        assert_eq!(plan.final_name, "report (1).pdf");
        assert_ne!(plan.final_name, "report.pdf");
    }

    #[test]
    fn regression_partial_commit_returns_err_but_final_exists_and_temp_remains() {
        // BLOCKER: hard_link can succeed then temp removal fails.
        // Current API returns Err, but the final file is already committed.
        let dir = make_dir("partial-commit");
        let temp = dir.join("report.pdf.pulse-download-partial");
        let final_path = dir.join("report.pdf");
        fs::write(&temp, b"downloaded bytes").unwrap();

        let mut remove_called = false;
        let err = finalize_no_overwrite_with_remove(&temp, &final_path, &mut |_p| {
            remove_called = true;
            Err(io::Error::new(io::ErrorKind::PermissionDenied, "simulated remove failure"))
        })
        .unwrap_err();

        assert!(remove_called);
        match err {
            DestinationError::Io { context, kind, .. } => {
                assert_eq!(context, "remove temp download after commit");
                assert_eq!(kind, io::ErrorKind::PermissionDenied);
            }
            other => panic!("expected remove-temp IO error, got {other:?}"),
        }
        // Exact partial-commit outcome: final exists with committed bytes, temp remains.
        assert!(final_path.exists());
        assert!(temp.exists());
        assert_eq!(fs::read(&final_path).unwrap(), b"downloaded bytes");
        assert_eq!(fs::read(&temp).unwrap(), b"downloaded bytes");

        fs::remove_dir_all(&dir).unwrap();
    }
}
