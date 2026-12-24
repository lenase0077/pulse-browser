//! Pure download safety decisions for rune-shell.
//!
//! This crate is intentionally isolated and side-effect free:
//! - no file writes
//! - no COM / WebView2 calls
//! - no network / IPC
//! - no UI
//!
//! It models the FIRST work unit for safe downloads:
//! 1. strict validation/normalization of an untrusted download filename for Windows
//! 2. a small consent/deferral state machine that denies by default
//!
//! It does NOT enable downloads. Existing Wry handlers in rune-shell must remain
//! deny-by-default until a future unit wires this policy explicitly.

#![forbid(unsafe_code)]

use std::fmt;

/// Maximum filename length accepted by this gate, measured in UTF-16 code units.
/// Windows filename components are limited to 255 UTF-16 code units; this gate uses
/// the same ceiling and rejects longer names. Empty names are rejected.
pub const MAX_FILENAME_UTF16_CODE_UNITS: usize = 255;

/// Maximum accepted source URL length (bytes). Conservative policy bound.
pub const MAX_SOURCE_URL_BYTES: usize = 2048;

/// Fallback filename used only when a caller explicitly asks for a safe display/save
/// placeholder. This module never writes files; callers must still enforce policy.
pub const FALLBACK_FILENAME: &str = "download";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FilenameError {
    Empty,
    ControlChar,
    BidiOrFormatControl,
    PathSeparator,
    AlternateDataStreamOrDrive,
    InvalidWindowsChar,
    TraversalSegment,
    TrailingDotOrSpace,
    ReservedDeviceName,
    TooLong,
    /// The input was not an exact validated filename (e.g. surrounding whitespace
    /// would be trimmed). Used by exact-name binding checks.
    NotExact,
}

impl fmt::Display for FilenameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let msg = match self {
            FilenameError::Empty => "filename is empty",
            FilenameError::ControlChar => "filename contains control characters",
            FilenameError::BidiOrFormatControl => {
                "filename contains bidi/format control characters"
            }
            FilenameError::PathSeparator => "filename contains a path separator",
            FilenameError::AlternateDataStreamOrDrive => {
                "filename contains ':' (alternate data stream / drive separator)"
            }
            FilenameError::InvalidWindowsChar => "filename contains a Windows-invalid character",
            FilenameError::TraversalSegment => "filename is a traversal segment",
            FilenameError::TrailingDotOrSpace => "filename ends with a dot or space",
            FilenameError::ReservedDeviceName => "filename uses a reserved Windows device name",
            FilenameError::TooLong => "filename exceeds the maximum length",
            FilenameError::NotExact => {
                "filename is not exact (contains leading/trailing whitespace that would be normalized)"
            }
        };
        f.write_str(msg)
    }
}

impl std::error::Error for FilenameError {}

/// Strictly validates an untrusted filename candidate for Windows-safe use as a
/// single filename component (not a path).
///
/// Exact decisions:
/// - Trims surrounding Unicode whitespace (Rust `str::trim()`) before validation; empty/whitespace-only is rejected.
/// - Rejects any Unicode control char (`char::is_control()`, includes ASCII C0 controls and DEL).
/// - Rejects risky Unicode bidi/format controls used for spoofing/confusion:
///   U+00AD, U+034F, U+061C, U+200B-U+200F, U+202A-U+202E, U+2060-U+2069, U+FEFF.
/// - Rejects path separators '/' and '\\'.
/// - Rejects ':' (NTFS alternate data stream / drive separator; also blocks drive-like prefixes).
/// - Rejects Windows-invalid filename characters: '<', '>', '"', '|', '?', '*'.
/// - Rejects traversal/dot segments: "." and ".." (exact match after trim).
/// - Rejects names ending with '.' after trim (Windows strips trailing dots; rejecting avoids ambiguity/collisions). Surrounding Unicode whitespace is removed by trim before this check.
/// - Rejects reserved DOS device names, case-insensitively, including extension forms:
///   CON, PRN, AUX, NUL, CONIN$, CONOUT$, COM0-COM9, LPT0-LPT9 (e.g. "con.txt", "LPT1.png").
/// - Rejects names longer than 255 UTF-16 code units.
/// - Does not perform lossy character replacement; invalid names are errors.
/// - Does not touch the filesystem and does not interpret paths.
pub fn validate_windows_filename(raw: &str) -> Result<(), FilenameError> {
    let name = raw.trim();
    if name.is_empty() {
        return Err(FilenameError::Empty);
    }
    if name.chars().any(|c| c.is_control() || c == '\u{007f}') {
        return Err(FilenameError::ControlChar);
    }
    if name.chars().any(is_bidi_or_format_control) {
        return Err(FilenameError::BidiOrFormatControl);
    }
    if name.chars().any(|c| c == '/' || c == '\\') {
        return Err(FilenameError::PathSeparator);
    }
    if name.contains(':') {
        return Err(FilenameError::AlternateDataStreamOrDrive);
    }
    if name.chars().any(is_windows_invalid_char) {
        return Err(FilenameError::InvalidWindowsChar);
    }
    if name == "." || name == ".." {
        return Err(FilenameError::TraversalSegment);
    }
    if name.ends_with(' ') || name.ends_with('.') {
        return Err(FilenameError::TrailingDotOrSpace);
    }
    if is_reserved_device_name(name) {
        return Err(FilenameError::ReservedDeviceName);
    }
    let utf16_len = name.encode_utf16().count();
    if utf16_len > MAX_FILENAME_UTF16_CODE_UNITS {
        return Err(FilenameError::TooLong);
    }
    Ok(())
}

/// Normalizes an untrusted filename candidate by trimming Unicode whitespace, then
/// applies strict Windows filename validation. Returns the normalized name on success.
///
/// This is intentionally conservative: no silent character replacement, no path
/// extraction, no filesystem access.
pub fn sanitize_windows_filename(raw: &str) -> Result<String, FilenameError> {
    let name = raw.trim();
    validate_windows_filename(name)?;
    Ok(name.to_string())
}

/// Returns a safe fallback filename when the input is invalid.
/// The returned bool indicates whether the fallback was used (true = input invalid).
/// This helper never writes files.
pub fn sanitize_or_fallback(raw: &str) -> (String, bool) {
    match sanitize_windows_filename(raw) {
        Ok(name) => (name, false),
        Err(_) => (FALLBACK_FILENAME.to_string(), true),
    }
}

fn is_windows_invalid_char(c: char) -> bool {
    matches!(c, '<' | '>' | '"' | '|' | '?' | '*')
}

fn is_bidi_or_format_control(c: char) -> bool {
    // Conservative rejection of bidi/format controls that can spoof or hide filename meaning.
    matches!(
        c,
        '\u{00AD}' // soft hyphen
            | '\u{034F}' // combining grapheme joiner
            | '\u{061C}' // Arabic letter mark
            | '\u{200B}'..='\u{200F}' // zero-width space/joiners + LRM/RLM
            | '\u{202A}'..='\u{202E}' // bidi embedding/override controls
            | '\u{2060}'..='\u{2069}' // word joiner/invisible operators/bidi isolates
            | '\u{FEFF}' // BOM/zero-width no-break space
    )
}

fn is_reserved_device_name(name: &str) -> bool {
    // Windows device names are reserved regardless of extension and are case-insensitively.
    // Check the base before the first '.'; also trim trailing spaces/dots from that base
    // to catch aliases like "CON .txt" / "COM1 .txt" that Windows normalizes.
    let base = name.split('.').next().unwrap_or(name);
    let base_trimmed = base.trim_end_matches(|c: char| c == ' ' || c == '.');
    is_reserved_device_base(base) || is_reserved_device_base(base_trimmed)
}

fn is_reserved_device_base(base: &str) -> bool {
    let upper: String = base.chars().flat_map(|c| c.to_uppercase()).collect();
    if matches!(
        upper.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$"
    ) {
        return true;
    }
    is_com_or_lpt_reserved(&upper)
}

fn is_com_or_lpt_reserved(upper_base: &str) -> bool {
    // COM0-COM9 and LPT0-LPT9 are reserved DOS device names on Windows.
    // Reject any Unicode numeric digit in the final slot (including superscripts/fullwidth)
    // to avoid lookalike device aliases.
    let mut chars = upper_base.chars();
    let c0 = chars.next();
    let c1 = chars.next();
    let c2 = chars.next();
    let c3 = chars.next();
    let c4 = chars.next();
    let prefix_ok = matches!(
        (c0, c1, c2),
        (Some('C'), Some('O'), Some('M')) | (Some('L'), Some('P'), Some('T'))
    );
    prefix_ok && c3.is_some_and(|c| c.is_numeric()) && c4.is_none()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceUrlError {
    Empty,
    TooLong,
    ControlChar,
    InvalidUrl,
    UnsupportedScheme,
    MissingHost,
    CredentialsNotAllowed,
}

impl fmt::Display for SourceUrlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let msg = match self {
            SourceUrlError::Empty => "source URL is empty",
            SourceUrlError::TooLong => "source URL exceeds maximum length",
            SourceUrlError::ControlChar => "source URL contains control characters",
            SourceUrlError::InvalidUrl => "source URL is invalid",
            SourceUrlError::UnsupportedScheme => "source URL scheme is not allowed",
            SourceUrlError::MissingHost => "source URL is missing a host",
            SourceUrlError::CredentialsNotAllowed => "source URL contains credentials",
        };
        f.write_str(msg)
    }
}

impl std::error::Error for SourceUrlError {}

/// Validates an untrusted download source URL for this gate.
///
/// Conservative policy:
/// - trim Unicode whitespace; empty rejected
/// - max 2048 bytes (checked on trimmed raw input and canonicalized output)
/// - reject ASCII/control chars
/// - robust parse via `url::Url`
/// - allow only http/https
/// - require host
/// - reject embedded credentials
///
/// This is a local policy check; it does NOT replace navigation/origin policy.
/// The returned value is the canonicalized URL string; callers that compare
/// values must use the same canonical form.
pub fn validate_source_url(raw: &str) -> Result<String, SourceUrlError> {
    let value = raw.trim();
    if value.is_empty() {
        return Err(SourceUrlError::Empty);
    }
    if value.len() > MAX_SOURCE_URL_BYTES {
        return Err(SourceUrlError::TooLong);
    }
    if value.chars().any(|c| c.is_control()) {
        return Err(SourceUrlError::ControlChar);
    }
    let parsed = url::Url::parse(value).map_err(|_| SourceUrlError::InvalidUrl)?;
    match parsed.scheme() {
        "http" | "https" => {}
        _ => return Err(SourceUrlError::UnsupportedScheme),
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(SourceUrlError::CredentialsNotAllowed);
    }
    // Reject explicit userinfo marker in authority even if parser normalized it away.
    if let Some(authority) = value.split("://").nth(1).map(|rest| {
        let end = rest.find(&['/', '?', '#'][..]).unwrap_or(rest.len());
        &rest[..end]
    }) {
        if authority.contains('@') {
            return Err(SourceUrlError::CredentialsNotAllowed);
        }
    }
    if parsed.host_str().is_none() || parsed.host_str() == Some("") {
        return Err(SourceUrlError::MissingHost);
    }
    let canonical = parsed.to_string();
    if canonical.len() > MAX_SOURCE_URL_BYTES {
        return Err(SourceUrlError::TooLong);
    }
    Ok(canonical)
}

#[derive(Debug, PartialEq, Eq)]
pub struct DownloadRequest {
    /// Untrusted source URL string as observed by the download start event.
    pub source_url: String,
    /// Untrusted suggested filename (path tail, Content-Disposition-derived name, etc.).
    pub suggested_filename: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ValidatedDownloadRequest {
    pub source_url: String,
    /// A Windows-safe filename component. Not a path.
    pub filename: String,
}

#[derive(Debug, PartialEq, Eq)]
pub struct DownloadPlan {
    pub source_url: String,
    /// A Windows-safe filename component. Not a path. No file is written by this crate.
    pub filename: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DenyReason {
    InvalidSourceUrl(SourceUrlError),
    InvalidFilename(FilenameError),
    ConsentDenied,
    ConsentCancelled,
    ConsentError(String),
    DeferralRequired,
    DeferralAlreadyUsed,
}

impl fmt::Display for DenyReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DenyReason::InvalidSourceUrl(e) => write!(f, "invalid download source URL: {e}"),
            DenyReason::InvalidFilename(e) => write!(f, "invalid download filename: {e}"),
            DenyReason::ConsentDenied => f.write_str("user denied download consent"),
            DenyReason::ConsentCancelled => f.write_str("download consent was cancelled"),
            DenyReason::ConsentError(msg) => write!(f, "download consent failed: {msg}"),
            DenyReason::DeferralRequired => {
                f.write_str("download deferral is required before consent resolution")
            }
            DenyReason::DeferralAlreadyUsed => f.write_str("download deferral was already used"),
        }
    }
}

impl std::error::Error for DenyReason {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConsentDecision {
    Allow,
    Deny,
    Cancel,
    Error(String),
}

/// Pure state machine for a single download consent flow.
///
/// States:
/// - AwaitingConsent { deferral_used: false } -> initial validated state; deferral required
/// - AwaitingConsent { deferral_used: true }  -> deferred exactly once; ready for resolution
/// - Approved -> consent granted (NO file write performed here)
/// - Denied   -> terminal deny
///
/// Rules:
/// - Request/filename/URL are validated before entering AwaitingConsent.
/// - Deferral is allowed exactly once while awaiting consent.
/// - A second deferral denies.
/// - Consent resolution requires prior deferral; resolving before deferral denies.
/// - Consent deny/cancel/error denies.
/// - Terminal states are preserved (no reason overwrite); terminal transitions return self.
/// - No Clone: authority cannot be duplicated in-process.
/// - No callbacks, no COM, no file writes, no global OS-level exactly-once claim.
#[derive(Debug, PartialEq, Eq)]
pub enum DownloadConsentState {
    AwaitingConsent {
        request: ValidatedDownloadRequest,
        deferral_used: bool,
    },
    Approved {
        plan: DownloadPlan,
    },
    Denied {
        reason: DenyReason,
    },
}

impl DownloadConsentState {
    /// Starts a new download consent flow. Validates source URL and suggested filename first.
    /// Invalid input is denied immediately. No file IO.
    pub fn begin(request: DownloadRequest) -> Self {
        let source_url = match validate_source_url(&request.source_url) {
            Ok(url) => url,
            Err(err) => {
                return Self::Denied {
                    reason: DenyReason::InvalidSourceUrl(err),
                };
            }
        };
        let filename = match sanitize_windows_filename(&request.suggested_filename) {
            Ok(name) => name,
            Err(err) => {
                return Self::Denied {
                    reason: DenyReason::InvalidFilename(err),
                };
            }
        };
        Self::AwaitingConsent {
            request: ValidatedDownloadRequest {
                source_url,
                filename,
            },
            deferral_used: false,
        }
    }

    /// Defers the native download decision exactly once. A second deferral denies.
    /// Terminal states are preserved.
    pub fn defer(self) -> Self {
        match self {
            Self::AwaitingConsent {
                request,
                deferral_used: false,
            } => Self::AwaitingConsent {
                request,
                deferral_used: true,
            },
            Self::AwaitingConsent {
                deferral_used: true,
                ..
            } => Self::Denied {
                reason: DenyReason::DeferralAlreadyUsed,
            },
            terminal @ (Self::Approved { .. } | Self::Denied { .. }) => terminal,
        }
    }

    /// Resolves the consent request after deferral. Cancel/error/deny all deny.
    /// Resolving before deferral denies. Terminal states are preserved.
    /// Allow produces an approved plan only; this crate does not write any file.
    pub fn resolve_consent(self, decision: ConsentDecision) -> Self {
        match self {
            Self::AwaitingConsent {
                deferral_used: false,
                ..
            } => Self::Denied {
                reason: DenyReason::DeferralRequired,
            },
            Self::AwaitingConsent {
                request,
                deferral_used: true,
            } => match decision {
                ConsentDecision::Allow => Self::Approved {
                    plan: DownloadPlan {
                        source_url: request.source_url,
                        filename: request.filename,
                    },
                },
                ConsentDecision::Deny => Self::Denied {
                    reason: DenyReason::ConsentDenied,
                },
                ConsentDecision::Cancel => Self::Denied {
                    reason: DenyReason::ConsentCancelled,
                },
                ConsentDecision::Error(msg) => Self::Denied {
                    reason: DenyReason::ConsentError(msg),
                },
            },
            terminal @ (Self::Approved { .. } | Self::Denied { .. }) => terminal,
        }
    }

    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Approved { .. } | Self::Denied { .. })
    }

    pub fn is_approved(&self) -> bool {
        matches!(self, Self::Approved { .. })
    }

    pub fn is_denied(&self) -> bool {
        matches!(self, Self::Denied { .. })
    }
}

/// Opaque identity supplied by the native layer.
///
/// This crate treats the value as an exact opaque token. It does NOT verify
/// OS/path/handle/filesystem identity, does NOT canonicalize, and does NOT
/// perform any IO. The native layer is responsible for supplying the identity;
/// this model only binds consent to the exact supplied value.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct OpaqueNativeIdentity(String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdentityError {
    Empty,
}

impl fmt::Display for IdentityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IdentityError::Empty => f.write_str("identity is empty"),
        }
    }
}

impl std::error::Error for IdentityError {}

impl OpaqueNativeIdentity {
    /// Creates an opaque identity from a native-layer-supplied value.
    ///
    /// The value is trimmed of surrounding Unicode whitespace. Empty values are
    /// rejected. No other normalization or verification is performed.
    pub fn new(raw: &str) -> Result<Self, IdentityError> {
        let value = raw.trim();
        if value.is_empty() {
            return Err(IdentityError::Empty);
        }
        Ok(Self(value.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for OpaqueNativeIdentity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConsentBindingError {
    InvalidSourceUrl(SourceUrlError),
    InvalidOutputName(FilenameError),
    InvalidDestinationIdentity(IdentityError),
    InvalidRequestIdentity(IdentityError),
}

impl fmt::Display for ConsentBindingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConsentBindingError::InvalidSourceUrl(e) => write!(f, "invalid source URL: {e}"),
            ConsentBindingError::InvalidOutputName(e) => {
                write!(f, "invalid exact output name: {e}")
            }
            ConsentBindingError::InvalidDestinationIdentity(e) => {
                write!(f, "invalid destination identity: {e}")
            }
            ConsentBindingError::InvalidRequestIdentity(e) => {
                write!(f, "invalid request identity: {e}")
            }
        }
    }
}

impl std::error::Error for ConsentBindingError {}

/// Exact input describing the native-layer target a consent decision is bound to.
///
/// All fields are compared as exact stored strings. The source URL is stored as
/// the canonicalized validated form; the exact output name must not require
/// normalization changes (otherwise construction is rejected); identities are
/// trimmed opaque tokens. No auto-rename is performed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsentBindingInput {
    source_url: String,
    exact_output_name: String,
    destination_identity: OpaqueNativeIdentity,
    request_identity: OpaqueNativeIdentity,
}

impl ConsentBindingInput {
    /// Validates and captures an exact consent-binding target.
    ///
    /// - `source_url` is validated with the same conservative URL policy as the
    ///   download gate. The stored value is the canonicalized URL string.
    /// - `exact_output_name` must already be an exact Windows-safe filename
    ///   component. It is validated and then rejected if normalization would
    ///   change it (for example surrounding whitespace). It is NOT auto-renamed
    ///   and NOT replaced with a fallback.
    /// - `destination_identity` and `request_identity` are opaque native-layer
    ///   tokens. They must be non-empty after trimming; this crate does not
    ///   verify OS/path/handle identity.
    pub fn new(
        source_url: &str,
        exact_output_name: &str,
        destination_identity: &str,
        request_identity: &str,
    ) -> Result<Self, ConsentBindingError> {
        let source_url =
            validate_source_url(source_url).map_err(ConsentBindingError::InvalidSourceUrl)?;
        let sanitized_output_name = sanitize_windows_filename(exact_output_name)
            .map_err(ConsentBindingError::InvalidOutputName)?;
        if sanitized_output_name != exact_output_name {
            return Err(ConsentBindingError::InvalidOutputName(FilenameError::NotExact));
        }
        let destination_identity = OpaqueNativeIdentity::new(destination_identity)
            .map_err(ConsentBindingError::InvalidDestinationIdentity)?;
        let request_identity = OpaqueNativeIdentity::new(request_identity)
            .map_err(ConsentBindingError::InvalidRequestIdentity)?;
        Ok(Self {
            source_url,
            exact_output_name: sanitized_output_name,
            destination_identity,
            request_identity,
        })
    }

    pub fn source_url(&self) -> &str {
        &self.source_url
    }

    pub fn exact_output_name(&self) -> &str {
        &self.exact_output_name
    }

    pub fn destination_identity(&self) -> &OpaqueNativeIdentity {
        &self.destination_identity
    }

    pub fn request_identity(&self) -> &OpaqueNativeIdentity {
        &self.request_identity
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConsentBindingMismatch {
    SourceUrl,
    ExactOutputName,
    DestinationIdentity,
    RequestIdentity,
}

impl fmt::Display for ConsentBindingMismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let msg = match self {
            ConsentBindingMismatch::SourceUrl => "source URL changed",
            ConsentBindingMismatch::ExactOutputName => "exact output name changed",
            ConsentBindingMismatch::DestinationIdentity => "destination identity changed",
            ConsentBindingMismatch::RequestIdentity => "request identity changed",
        };
        f.write_str(msg)
    }
}

/// Pure advisory equality binding for an exact, already-validated download target.
///
/// This type captures the source URL, exact output name, and opaque
/// destination/request identities supplied by the native layer so callers can
/// compare a later target against the same stored values. It is advisory only:
/// a match is equality over these stored strings, NOT actual user consent, NOT
/// authority to write, NOT OS/handle/path identity verification, and NOT a
/// revocation mechanism. A mismatch means the compared values differ; it does
/// not itself revoke or invalidate any external consent state.
///
/// The binding is reusable/`Clone` for comparison only. Callers must not treat
/// clone/reuse as proof of a fresh consent decision or verified identity.
///
/// This model is intentionally limited:
/// - no IO, no COM, no filesystem/path canonicalization
/// - no OS/handle identity verification
/// - no auto-rename or fallback name selection
/// - no download enabling
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsentBinding {
    input: ConsentBindingInput,
}

impl ConsentBinding {
    /// Binds consent to an exact validated target supplied by the native layer.
    pub fn bind(
        source_url: &str,
        exact_output_name: &str,
        destination_identity: &str,
        request_identity: &str,
    ) -> Result<Self, ConsentBindingError> {
        Ok(Self {
            input: ConsentBindingInput::new(
                source_url,
                exact_output_name,
                destination_identity,
                request_identity,
            )?,
        })
    }

    /// Binds consent from an already-validated input.
    pub fn from_input(input: ConsentBindingInput) -> Self {
        Self { input }
    }

    pub fn input(&self) -> &ConsentBindingInput {
        &self.input
    }

    pub fn source_url(&self) -> &str {
        self.input.source_url()
    }

    pub fn exact_output_name(&self) -> &str {
        self.input.exact_output_name()
    }

    pub fn destination_identity(&self) -> &OpaqueNativeIdentity {
        self.input.destination_identity()
    }

    pub fn request_identity(&self) -> &OpaqueNativeIdentity {
        self.input.request_identity()
    }

    /// Returns `true` only when all compared fields are exactly equal to the
    /// stored binding values.
    ///
    /// This is advisory equality only: it does not grant consent, revoke
    /// authority, or verify OS identity. The source URL comparison is against
    /// the stored canonicalized URL string (raw-vs-canonical strings will not
    /// match unless they are identical).
    pub fn matches(
        &self,
        source_url: &str,
        exact_output_name: &str,
        destination_identity: &str,
        request_identity: &str,
    ) -> bool {
        self.first_mismatch(
            source_url,
            exact_output_name,
            destination_identity,
            request_identity,
        )
        .is_none()
    }

    /// Returns the first mismatch reason, or `None` when all compared fields
    /// are exactly equal to the stored binding values.
    ///
    /// Advisory equality only: a mismatch means the supplied values differ from
    /// the stored binding; it does not itself revoke external consent/authority.
    /// Source URL comparison is against the stored canonicalized URL string.
    pub fn first_mismatch(
        &self,
        source_url: &str,
        exact_output_name: &str,
        destination_identity: &str,
        request_identity: &str,
    ) -> Option<ConsentBindingMismatch> {
        if self.input.source_url != source_url {
            return Some(ConsentBindingMismatch::SourceUrl);
        }
        if self.input.exact_output_name != exact_output_name {
            return Some(ConsentBindingMismatch::ExactOutputName);
        }
        if self.input.destination_identity.as_str() != destination_identity {
            return Some(ConsentBindingMismatch::DestinationIdentity);
        }
        if self.input.request_identity.as_str() != request_identity {
            return Some(ConsentBindingMismatch::RequestIdentity);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_normal_filename() {
        assert_eq!(
            sanitize_windows_filename("report.pdf").unwrap(),
            "report.pdf"
        );
    }

    #[test]
    fn trims_unicode_whitespace() {
        assert_eq!(
            sanitize_windows_filename("  report.pdf  ").unwrap(),
            "report.pdf"
        );
    }

    #[test]
    fn rejects_empty_and_whitespace() {
        assert_eq!(validate_windows_filename(""), Err(FilenameError::Empty));
        assert_eq!(validate_windows_filename("   "), Err(FilenameError::Empty));
    }

    #[test]
    fn rejects_traversal_segments() {
        assert_eq!(
            validate_windows_filename("."),
            Err(FilenameError::TraversalSegment)
        );
        assert_eq!(
            validate_windows_filename(".."),
            Err(FilenameError::TraversalSegment)
        );
        assert_eq!(
            validate_windows_filename(" ../evil.txt "),
            Err(FilenameError::PathSeparator)
        );
    }

    #[test]
    fn rejects_path_separators_and_ads() {
        assert_eq!(
            validate_windows_filename("a/b.txt"),
            Err(FilenameError::PathSeparator)
        );
        assert_eq!(
            validate_windows_filename("a\\b.txt"),
            Err(FilenameError::PathSeparator)
        );
        assert_eq!(
            validate_windows_filename("file.txt:Zone.Identifier"),
            Err(FilenameError::AlternateDataStreamOrDrive)
        );
        assert_eq!(
            validate_windows_filename("C:evil.txt"),
            Err(FilenameError::AlternateDataStreamOrDrive)
        );
    }

    #[test]
    fn rejects_windows_reserved_device_names_case_insensitive() {
        for name in [
            "CON",
            "con",
            "Con.txt",
            "PRN.log",
            "AUX",
            "NUL",
            "com1",
            "COM9.png",
            "lpt1",
            "LPT0.txt",
            "COM0",
            "CONIN$",
            "conin$.txt",
            "CONOUT$",
            "conout$",
            "CLOCK$",
            "clock$.txt",
        ] {
            assert_eq!(
                validate_windows_filename(name),
                Err(FilenameError::ReservedDeviceName),
                "{name}"
            );
        }
    }

    #[test]
    fn rejects_reserved_device_name_space_dot_aliases() {
        // Windows normalizes trailing spaces/dots in device namespace; reject conservatively.
        for name in [
            "CON .txt",
            "CON   .txt",
            "AUX .png",
            "COM1 .bin",
            "LPT1 .txt",
            "NUL .x",
        ] {
            assert_eq!(
                validate_windows_filename(name),
                Err(FilenameError::ReservedDeviceName),
                "{name}"
            );
        }
    }

    #[test]
    fn rejects_reserved_com_lpt_unicode_digit_lookalikes() {
        // Superscript digits and other Unicode numeric digits must not bypass COM/LPT reserved checks.
        for name in [
            "COM\u{00B9}",
            "COM\u{00B2}",
            "COM\u{00B3}",
            "LPT\u{00B9}.txt",
            "COM\u{FF11}.txt",
        ] {
            assert_eq!(
                validate_windows_filename(name),
                Err(FilenameError::ReservedDeviceName),
                "{name}"
            );
        }
    }

    #[test]
    fn rejects_windows_invalid_chars() {
        for name in [
            "a<b.txt", "a>b.txt", "a\"b.txt", "a|b.txt", "a?b.txt", "a*b.txt",
        ] {
            assert_eq!(
                validate_windows_filename(name),
                Err(FilenameError::InvalidWindowsChar),
                "{name}"
            );
        }
    }

    #[test]
    fn rejects_control_and_bidi_unicode() {
        assert_eq!(
            validate_windows_filename("bad\u{0000}name.txt"),
            Err(FilenameError::ControlChar)
        );
        assert_eq!(
            validate_windows_filename("bad\u{001f}name.txt"),
            Err(FilenameError::ControlChar)
        );
        assert_eq!(
            validate_windows_filename("bad\u{007f}name.txt"),
            Err(FilenameError::ControlChar)
        );
        assert_eq!(
            validate_windows_filename("safe\u{202e}cod.exe"),
            Err(FilenameError::BidiOrFormatControl)
        );
        assert_eq!(
            validate_windows_filename("safe\u{200f}name.txt"),
            Err(FilenameError::BidiOrFormatControl)
        );
        assert_eq!(
            validate_windows_filename("\u{feff}name.txt"),
            Err(FilenameError::BidiOrFormatControl)
        );
        // Additional risky format controls.
        assert_eq!(
            validate_windows_filename("a\u{200b}b.txt"),
            Err(FilenameError::BidiOrFormatControl)
        );
        assert_eq!(
            validate_windows_filename("a\u{00ad}b.txt"),
            Err(FilenameError::BidiOrFormatControl)
        );
    }

    #[test]
    fn rejects_trailing_dot_or_space() {
        assert_eq!(
            validate_windows_filename("name."),
            Err(FilenameError::TrailingDotOrSpace)
        );
        assert_eq!(
            validate_windows_filename("name. "),
            Err(FilenameError::TrailingDotOrSpace)
        );
        // Trailing space is normalized away by trim(); the remaining name is validated.
        assert_eq!(sanitize_windows_filename("name ").unwrap(), "name");
    }

    #[test]
    fn enforces_utf16_length_limit() {
        let ok = "a".repeat(255);
        assert!(validate_windows_filename(&ok).is_ok());
        let too_long = "a".repeat(256);
        assert_eq!(
            validate_windows_filename(&too_long),
            Err(FilenameError::TooLong)
        );
        let emoji = "🙂";
        assert_eq!(emoji.encode_utf16().count(), 2);
        let mut name = "a".repeat(254);
        name.push_str(emoji);
        assert_eq!(
            validate_windows_filename(&name),
            Err(FilenameError::TooLong)
        );
    }

    #[test]
    fn sanitize_or_fallback_is_safe() {
        let (name, used_fallback) = sanitize_or_fallback("../evil.txt");
        assert_eq!(name, FALLBACK_FILENAME);
        assert!(used_fallback);
        let (name, used_fallback) = sanitize_or_fallback("ok.txt");
        assert_eq!(name, "ok.txt");
        assert!(!used_fallback);
    }

    #[test]
    fn validates_source_url_policy() {
        assert_eq!(
            validate_source_url("https://example.com/file.bin").unwrap(),
            "https://example.com/file.bin"
        );
        assert_eq!(
            validate_source_url("   ").unwrap_err(),
            SourceUrlError::Empty
        );
        assert_eq!(
            validate_source_url("file:///C:/x.txt").unwrap_err(),
            SourceUrlError::UnsupportedScheme
        );
        assert_eq!(
            validate_source_url("javascript:alert(1)").unwrap_err(),
            SourceUrlError::UnsupportedScheme
        );
        assert_eq!(
            validate_source_url("https://user:pass@example.com/x").unwrap_err(),
            SourceUrlError::CredentialsNotAllowed
        );
        assert_eq!(
            validate_source_url("https://@example.com/x").unwrap_err(),
            SourceUrlError::CredentialsNotAllowed
        );
        assert!(matches!(
            validate_source_url("http://exa mple.com").unwrap_err(),
            SourceUrlError::InvalidUrl | SourceUrlError::ControlChar
        ));
    }

    #[test]
    fn source_url_rejects_overlong_raw_and_canonical_forms() {
        let overlong_raw = format!("https://example.com/{}", "a".repeat(MAX_SOURCE_URL_BYTES));
        assert_eq!(
            validate_source_url(&overlong_raw).unwrap_err(),
            SourceUrlError::TooLong
        );

        // Raw is within the byte limit, but URL canonicalization percent-encodes
        // non-ASCII path bytes and expands the output beyond the policy bound.
        let prefix = "http://a.com/";
        let suffix = "é"; // UTF-8 2 bytes, percent-encoded as %C3%A9 (6 bytes)
        let pad_len = MAX_SOURCE_URL_BYTES - prefix.len() - suffix.len();
        let raw = format!("{prefix}{}{suffix}", "a".repeat(pad_len));
        assert_eq!(raw.len(), MAX_SOURCE_URL_BYTES);
        let canonical = url::Url::parse(&raw).unwrap().to_string();
        assert!(canonical.len() > MAX_SOURCE_URL_BYTES);
        assert_eq!(
            validate_source_url(&raw).unwrap_err(),
            SourceUrlError::TooLong
        );
    }

    fn req(name: &str) -> DownloadRequest {
        DownloadRequest {
            source_url: "https://example.com/file.bin".to_string(),
            suggested_filename: name.to_string(),
        }
    }

    #[test]
    fn consent_happy_path_defers_once_then_allows() {
        let s = DownloadConsentState::begin(req("file.bin"));
        assert!(matches!(
            s,
            DownloadConsentState::AwaitingConsent {
                deferral_used: false,
                ..
            }
        ));
        let s = s.defer();
        assert!(matches!(
            s,
            DownloadConsentState::AwaitingConsent {
                deferral_used: true,
                ..
            }
        ));
        let s = s.resolve_consent(ConsentDecision::Allow);
        match s {
            DownloadConsentState::Approved { plan } => {
                assert_eq!(plan.filename, "file.bin");
                assert_eq!(plan.source_url, "https://example.com/file.bin");
            }
            other => panic!("expected approved, got {other:?}"),
        }
    }

    #[test]
    fn resolve_before_deferral_denies() {
        let s = DownloadConsentState::begin(req("file.bin"));
        let s = s.resolve_consent(ConsentDecision::Allow);
        assert_eq!(
            s,
            DownloadConsentState::Denied {
                reason: DenyReason::DeferralRequired
            }
        );
    }

    #[test]
    fn consent_cancel_denies() {
        let s = DownloadConsentState::begin(req("file.bin")).defer();
        let s = s.resolve_consent(ConsentDecision::Cancel);
        assert_eq!(
            s,
            DownloadConsentState::Denied {
                reason: DenyReason::ConsentCancelled
            }
        );
    }

    #[test]
    fn consent_error_denies() {
        let s = DownloadConsentState::begin(req("file.bin")).defer();
        let s = s.resolve_consent(ConsentDecision::Error("dialog failed".to_string()));
        assert_eq!(
            s,
            DownloadConsentState::Denied {
                reason: DenyReason::ConsentError("dialog failed".to_string())
            }
        );
    }

    #[test]
    fn consent_deny_denies() {
        let s = DownloadConsentState::begin(req("file.bin")).defer();
        let s = s.resolve_consent(ConsentDecision::Deny);
        assert_eq!(
            s,
            DownloadConsentState::Denied {
                reason: DenyReason::ConsentDenied
            }
        );
    }

    #[test]
    fn double_deferral_denies() {
        let s = DownloadConsentState::begin(req("file.bin")).defer();
        let s = s.defer();
        assert_eq!(
            s,
            DownloadConsentState::Denied {
                reason: DenyReason::DeferralAlreadyUsed
            }
        );
    }

    #[test]
    fn invalid_filename_denies_at_begin() {
        let s = DownloadConsentState::begin(req("../evil.txt"));
        assert_eq!(
            s,
            DownloadConsentState::Denied {
                reason: DenyReason::InvalidFilename(FilenameError::PathSeparator)
            }
        );
    }

    #[test]
    fn invalid_source_url_denies_at_begin() {
        let s = DownloadConsentState::begin(DownloadRequest {
            source_url: "javascript:alert(1)".to_string(),
            suggested_filename: "ok.txt".to_string(),
        });
        assert_eq!(
            s,
            DownloadConsentState::Denied {
                reason: DenyReason::InvalidSourceUrl(SourceUrlError::UnsupportedScheme)
            }
        );
    }

    #[test]
    fn empty_source_url_denies() {
        let s = DownloadConsentState::begin(DownloadRequest {
            source_url: "   ".to_string(),
            suggested_filename: "ok.txt".to_string(),
        });
        assert_eq!(
            s,
            DownloadConsentState::Denied {
                reason: DenyReason::InvalidSourceUrl(SourceUrlError::Empty)
            }
        );
    }

    #[test]
    fn terminal_state_is_preserved() {
        let denied = DownloadConsentState::begin(req("file.bin"))
            .defer()
            .resolve_consent(ConsentDecision::Deny);
        assert_eq!(
            denied,
            DownloadConsentState::Denied {
                reason: DenyReason::ConsentDenied
            }
        );
        // Further transitions preserve the original terminal state.
        let still_denied = denied.defer();
        assert_eq!(
            still_denied,
            DownloadConsentState::Denied {
                reason: DenyReason::ConsentDenied
            }
        );
        let still_denied = still_denied.resolve_consent(ConsentDecision::Allow);
        assert_eq!(
            still_denied,
            DownloadConsentState::Denied {
                reason: DenyReason::ConsentDenied
            }
        );

        let approved = DownloadConsentState::begin(req("file.bin"))
            .defer()
            .resolve_consent(ConsentDecision::Allow);
        assert!(approved.is_approved());
        let still_approved = approved.resolve_consent(ConsentDecision::Deny);
        assert!(still_approved.is_approved());
    }

    #[test]
    fn double_completion_allow_then_allow_preserves_approved() {
        let s = DownloadConsentState::begin(req("file.bin"))
            .defer()
            .resolve_consent(ConsentDecision::Allow);
        assert!(s.is_approved());
        let s2 = s.resolve_consent(ConsentDecision::Allow);
        assert!(s2.is_approved());
    }

    #[test]
    fn consent_cancelled_after_deferral_denies() {
        let s = DownloadConsentState::begin(req("file.bin")).defer();
        let s = s.resolve_consent(ConsentDecision::Cancel);
        assert_eq!(
            s,
            DownloadConsentState::Denied {
                reason: DenyReason::ConsentCancelled
            }
        );
        assert!(s.is_terminal());
    }

    // --- consent binding model (exact target, no auto-rename, no IO/identity verification) ---

    #[test]
    fn consent_binding_binds_exact_validated_target() {
        let b = ConsentBinding::bind(
            "https://example.com/file.bin",
            "report.pdf",
            "dest-handle-1",
            "req-1",
        )
        .unwrap();
        assert_eq!(b.source_url(), "https://example.com/file.bin");
        assert_eq!(b.exact_output_name(), "report.pdf");
        assert_eq!(b.destination_identity().as_str(), "dest-handle-1");
        assert_eq!(b.request_identity().as_str(), "req-1");
        assert!(b.matches(
            "https://example.com/file.bin",
            "report.pdf",
            "dest-handle-1",
            "req-1",
        ));
        assert_eq!(
            b.first_mismatch(
                "https://example.com/file.bin",
                "report.pdf",
                "dest-handle-1",
                "req-1",
            ),
            None
        );
    }

    #[test]
    fn consent_binding_rejects_changed_exact_output_name() {
        // Exact-name binding must not silently trim/normalize a contrary name.
        let err = ConsentBinding::bind(
            "https://example.com/file.bin",
            "  report.pdf  ",
            "dest-handle-1",
            "req-1",
        )
        .unwrap_err();
        assert_eq!(
            err,
            ConsentBindingError::InvalidOutputName(FilenameError::NotExact)
        );
    }

    #[test]
    fn consent_binding_stores_canonical_url_and_trimmed_opaque_identities() {
        let b = ConsentBinding::bind(
            "  https://example.com/file.bin  ",
            "report.pdf",
            "  dest-handle-1  ",
            "  req-1  ",
        )
        .unwrap();
        // URL is stored as the canonicalized validated form; identities are trimmed opaque tokens.
        assert_eq!(b.source_url(), "https://example.com/file.bin");
        assert_eq!(b.exact_output_name(), "report.pdf");
        assert_eq!(b.destination_identity().as_str(), "dest-handle-1");
        assert_eq!(b.request_identity().as_str(), "req-1");
        // Advisory equality compares against stored values (raw-vs-canonical string must be identical).
        assert!(b.matches(
            "https://example.com/file.bin",
            "report.pdf",
            "dest-handle-1",
            "req-1",
        ));
        assert!(!b.matches(
            "  https://example.com/file.bin  ",
            "report.pdf",
            "dest-handle-1",
            "req-1",
        ));
    }

    #[test]
    fn consent_binding_rejects_invalid_source_url() {
        let err = ConsentBinding::bind(
            "javascript:alert(1)",
            "report.pdf",
            "dest-handle-1",
            "req-1",
        )
        .unwrap_err();
        assert_eq!(
            err,
            ConsentBindingError::InvalidSourceUrl(SourceUrlError::UnsupportedScheme)
        );
    }

    #[test]
    fn consent_binding_rejects_invalid_output_name_without_rename_or_fallback() {
        for bad in [
            "",
            "   ",
            "../evil.txt",
            "a/b.txt",
            "a\\b.txt",
            "CON.txt",
            "name.",
            "bad\u{0000}.txt",
        ] {
            let err = ConsentBinding::bind(
                "https://example.com/file.bin",
                bad,
                "dest-handle-1",
                "req-1",
            )
            .unwrap_err();
            assert!(
                matches!(err, ConsentBindingError::InvalidOutputName(_)),
                "expected invalid output name for {bad:?}, got {err:?}"
            );
        }
    }

    #[test]
    fn consent_binding_rejects_empty_destination_or_request_identity() {
        let err =
            ConsentBinding::bind("https://example.com/file.bin", "report.pdf", "   ", "req-1")
                .unwrap_err();
        assert_eq!(
            err,
            ConsentBindingError::InvalidDestinationIdentity(IdentityError::Empty)
        );

        let err = ConsentBinding::bind(
            "https://example.com/file.bin",
            "report.pdf",
            "dest-handle-1",
            "",
        )
        .unwrap_err();
        assert_eq!(
            err,
            ConsentBindingError::InvalidRequestIdentity(IdentityError::Empty)
        );
    }

    #[test]
    fn consent_binding_invalidates_on_source_change() {
        let b = ConsentBinding::bind(
            "https://example.com/file.bin",
            "report.pdf",
            "dest-handle-1",
            "req-1",
        )
        .unwrap();
        assert!(!b.matches(
            "https://other.example.com/file.bin",
            "report.pdf",
            "dest-handle-1",
            "req-1",
        ));
        assert_eq!(
            b.first_mismatch(
                "https://other.example.com/file.bin",
                "report.pdf",
                "dest-handle-1",
                "req-1",
            ),
            Some(ConsentBindingMismatch::SourceUrl)
        );
    }

    #[test]
    fn consent_binding_invalidates_on_exact_output_name_change() {
        let b = ConsentBinding::bind(
            "https://example.com/file.bin",
            "report.pdf",
            "dest-handle-1",
            "req-1",
        )
        .unwrap();
        // No auto-rename: a different name is a different binding target.
        assert!(!b.matches(
            "https://example.com/file.bin",
            "report (1).pdf",
            "dest-handle-1",
            "req-1",
        ));
        assert_eq!(
            b.first_mismatch(
                "https://example.com/file.bin",
                "report (1).pdf",
                "dest-handle-1",
                "req-1",
            ),
            Some(ConsentBindingMismatch::ExactOutputName)
        );
    }

    #[test]
    fn consent_binding_invalidates_on_destination_identity_change() {
        let b = ConsentBinding::bind(
            "https://example.com/file.bin",
            "report.pdf",
            "dest-handle-1",
            "req-1",
        )
        .unwrap();
        assert!(!b.matches(
            "https://example.com/file.bin",
            "report.pdf",
            "dest-handle-2",
            "req-1",
        ));
        assert_eq!(
            b.first_mismatch(
                "https://example.com/file.bin",
                "report.pdf",
                "dest-handle-2",
                "req-1",
            ),
            Some(ConsentBindingMismatch::DestinationIdentity)
        );
    }

    #[test]
    fn consent_binding_invalidates_on_request_identity_change() {
        let b = ConsentBinding::bind(
            "https://example.com/file.bin",
            "report.pdf",
            "dest-handle-1",
            "req-1",
        )
        .unwrap();
        assert!(!b.matches(
            "https://example.com/file.bin",
            "report.pdf",
            "dest-handle-1",
            "req-2",
        ));
        assert_eq!(
            b.first_mismatch(
                "https://example.com/file.bin",
                "report.pdf",
                "dest-handle-1",
                "req-2",
            ),
            Some(ConsentBindingMismatch::RequestIdentity)
        );
    }

    #[test]
    fn consent_binding_is_separately_testable_without_state_machine() {
        // This model does not require IO/COM/state-machine wiring.
        let input = ConsentBindingInput::new(
            "https://example.com/file.bin",
            "exact-name.bin",
            "native-destination-token",
            "native-request-token",
        )
        .unwrap();
        let b = ConsentBinding::from_input(input.clone());
        assert_eq!(b.input(), &input);
        assert!(b.matches(
            "https://example.com/file.bin",
            "exact-name.bin",
            "native-destination-token",
            "native-request-token",
        ));
    }
}
