#![deny(unsafe_op_in_unsafe_fn)]

//! macOS operations for Modleaf. The host controls when user-facing actions run.

use anyhow::{Result, ensure};
use std::fmt;
use std::path::Path;
use zeroize::Zeroizing;

#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "macos")]
pub use macos::MainTimer;

/// Resolve an installed app's icon through Launch Services, without launching it.
#[cfg(all(target_os = "macos", feature = "app-icons"))]
pub fn application_icon(bundle: &str) -> Option<Vec<u8>> {
    validate_bundle(bundle).ok()?;
    macos::app_icon_png(bundle)
}

/// Check for a non-terminated application with this bundle identifier.
/// This API never opens the application.
pub fn is_running(bundle: &str) -> Result<bool> {
    validate_bundle(bundle)?;
    #[cfg(target_os = "macos")]
    {
        Ok(macos::is_running(bundle))
    }
    #[cfg(not(target_os = "macos"))]
    {
        anyhow::bail!("application status requires macOS")
    }
}

/// Attach the macOS download quarantine marker to a verified recovery copy.
/// Keeps an existing marker byte-for-byte, even if its value is malformed.
pub fn quarantine(path: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        macos::quarantine(path)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        anyhow::bail!("file quarantine requires macOS")
    }
}

/// Ask the default macOS handler to open a single verified recovery copy.
///
/// The caller must verify the downloaded bytes, own the containing directory,
/// and call this only in response to an explicit user action.
pub fn open_file(path: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        macos::open_file(path)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        anyhow::bail!("opening a file requires macOS")
    }
}

/// Distinguish a restored WeChat original from a short-lived library preview.
#[derive(Clone, Copy)]
pub enum PreviewSource {
    Restored,
    Cached,
}

/// Show a verified user-requested file in a native Quick Look panel. No file
/// handler, extraction program or disk-image launcher is invoked.
pub fn preview_file(path: &Path, source: PreviewSource) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        macos::preview_file(path, source)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (path, source);
        anyhow::bail!("system preview requires macOS")
    }
}

/// Create a PNG thumbnail of an already verified local cache file.
///
/// Run the synchronous wait on a background thread. `edge` must be at most
/// 1024 pixels. Unsupported media, busy workers and timeouts return errors.
pub fn thumbnail_png(path: &Path, edge: u32) -> Result<Vec<u8>> {
    ensure!(
        (1..=1024).contains(&edge),
        "thumbnail edge must be 1–1024 pixels"
    );
    #[cfg(target_os = "macos")]
    {
        macos::thumbnail_png(path, edge)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        anyhow::bail!("system thumbnails require macOS")
    }
}

/// Ask Finder to reveal a trusted single-link file after a user's click.
/// Call on the main thread. This returns once the request has been sent.
pub fn reveal_file(path: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        macos::reveal_file(path)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        anyhow::bail!("revealing a file in Finder requires macOS")
    }
}

/// The sanitized result classes returned by Modleaf's credential functions.
#[derive(Debug, Clone, Copy, Eq, PartialEq)]
#[non_exhaustive]
pub enum CredentialError {
    UnsupportedPlatform,
    FeatureDisabled,
    InvalidTarget,
    SecretTooLarge,
    Missing,
    InvalidValue,
    OperationFailed,
}

impl fmt::Display for CredentialError {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        output.write_str(match self {
            Self::UnsupportedPlatform => "archive credentials require macOS",
            Self::FeatureDisabled => "archive Keychain integration is unavailable",
            Self::InvalidTarget => "invalid archive credential target",
            Self::SecretTooLarge => "archive credential exceeds its size limit",
            Self::Missing => "no saved archive credential",
            Self::InvalidValue => "saved archive credential is invalid",
            Self::OperationFailed => "archive Keychain operation failed",
        })
    }
}

impl std::error::Error for CredentialError {}

/// Save or replace one Modleaf archive-server credential. Invoke only when
/// the user explicitly enables saving credentials. Inactive without `keychain`.
pub fn remember(target: &str, secret: &str) -> Result<()> {
    validate_target(target)?;
    if secret.len() > SECRET_LIMIT {
        return Err(CredentialError::SecretTooLarge.into());
    }
    #[cfg(all(target_os = "macos", feature = "keychain"))]
    {
        macos::credentials::remember(target, secret)
    }
    #[cfg(not(all(target_os = "macos", feature = "keychain")))]
    {
        Err(unavailable().into())
    }
}

/// Retrieve exactly one Modleaf archive-server credential by archive identity.
/// The returned allocation is zeroized on drop.
pub fn credential(target: &str) -> Result<Zeroizing<String>> {
    validate_target(target)?;
    #[cfg(all(target_os = "macos", feature = "keychain"))]
    {
        macos::credentials::credential(target)
    }
    #[cfg(not(all(target_os = "macos", feature = "keychain")))]
    {
        Err(unavailable().into())
    }
}

/// Forget exactly one Modleaf archive-server credential. A missing entry is
/// already forgotten. Inactive without `keychain`.
pub fn forget(target: &str) -> Result<()> {
    validate_target(target)?;
    #[cfg(all(target_os = "macos", feature = "keychain"))]
    {
        macos::credentials::forget(target)
    }
    #[cfg(not(all(target_os = "macos", feature = "keychain")))]
    {
        Err(unavailable().into())
    }
}

const SECRET_LIMIT: usize = 64 * 1024;

fn validate_bundle(bundle: &str) -> Result<()> {
    ensure!(
        bundle.len() <= 255
            && bundle.contains('.')
            && bundle.split('.').all(|component| {
                !component.is_empty()
                    && component
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || c == b'-')
                    && component.bytes().any(|c| c.is_ascii_alphanumeric())
            }),
        "invalid application bundle identifier"
    );
    Ok(())
}

fn validate_target(target: &str) -> Result<()> {
    if target.len() != 64
        || !target
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    {
        return Err(CredentialError::InvalidTarget.into());
    }
    Ok(())
}

#[cfg(not(all(target_os = "macos", feature = "keychain")))]
fn unavailable() -> CredentialError {
    if cfg!(target_os = "macos") {
        CredentialError::FeatureDisabled
    } else {
        CredentialError::UnsupportedPlatform
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn application_identifiers_are_narrowly_validated() {
        for id in ["com.sigurdgit.Modleaf", "com.example.two-apps"] {
            assert!(validate_bundle(id).is_ok());
        }
        for id in [
            "",
            "notbundled",
            ".com.example",
            "com..example",
            "com.---",
            "com.example/",
            "com.☀",
            "com.b\0example",
        ] {
            assert!(validate_bundle(id).is_err());
        }
    }

    #[test]
    fn malformed_targets_return_before_platform_lookup() {
        for input in [
            "",
            &"f".repeat(63),
            &"F".repeat(64),
            &"g".repeat(64),
            &"f".repeat(65),
            "com.example.other-service",
        ] {
            assert_eq!(
                remember(input, "synthetic")
                    .unwrap_err()
                    .downcast_ref::<CredentialError>(),
                Some(&CredentialError::InvalidTarget)
            );
            // Inspect the error without ever formatting a possible secret.
            assert_eq!(
                credential(input)
                    .err()
                    .and_then(|error| error.downcast::<CredentialError>().ok()),
                Some(CredentialError::InvalidTarget)
            );
            assert_eq!(
                forget(input).unwrap_err().downcast_ref::<CredentialError>(),
                Some(&CredentialError::InvalidTarget)
            );
        }
        assert!(validate_target(&"09af".repeat(16)).is_ok());
    }

    #[test]
    #[cfg(not(all(target_os = "macos", feature = "keychain")))]
    fn well_formed_targets_do_not_access_keychain_without_feature() {
        let target = "abcd".repeat(16);
        let expected = unavailable();
        assert_eq!(
            remember(&target, "synthetic").unwrap_err().downcast_ref(),
            Some(&expected)
        );
        assert_eq!(
            credential(&target)
                .err()
                .and_then(|error| error.downcast::<CredentialError>().ok()),
            Some(expected)
        );
        assert_eq!(forget(&target).unwrap_err().downcast_ref(), Some(&expected));
    }
}
