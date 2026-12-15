use anyhow::{Context, Result, ensure};
use objc2::MainThreadMarker;
use objc2::rc::{Retained, autoreleasepool};
use objc2_app_kit::{NSRunningApplication, NSWorkspace};
use objc2_foundation::{NSArray, NSString, NSURL};
use rustix::fs::{CWD, Mode, OFlags, openat};
use std::ffi::{CStr, CString};
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};
use std::path::{Component, Path, PathBuf};
use std::ptr::NonNull;
use std::time::{SystemTime, UNIX_EPOCH};

const QUARANTINE: &CStr = c"com.apple.quarantine";

mod thumbnail;
#[cfg(feature = "app-icons")]
pub(crate) use thumbnail::app_icon_png;
pub(super) use thumbnail::thumbnail_png;

pub(super) fn is_running(bundle: &str) -> bool {
    autoreleasepool(|_| {
        let bundle = NSString::from_str(bundle);
        let applications = NSRunningApplication::runningApplicationsWithBundleIdentifier(&bundle);
        (0..applications.count()).any(|i| !applications.objectAtIndex(i).isTerminated())
    })
}

fn absolute(path: &Path) -> Result<PathBuf> {
    ensure!(!path.as_os_str().is_empty(), "a file path is required");
    ensure!(
        !path
            .components()
            .any(|component| component == Component::ParentDir),
        "parent directory traversal is not supported"
    );
    if path.is_absolute() {
        Ok(path.to_owned())
    } else {
        Ok(std::env::current_dir()?.join(path))
    }
}

/// Walk path components relative to already opened directories. The descriptor
/// used for the attribute operation can never name a followed symlink.
fn single_file(path: &Path) -> Result<File> {
    ensure!(path.is_absolute(), "an absolute file path is required");
    let mut components = path.components().peekable();
    assert_eq!(components.next(), Some(Component::RootDir));
    let directory_flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut parent =
        openat(CWD, "/", directory_flags, Mode::empty()).context("open recovery path root")?;
    while let Some(component) = components.next() {
        let Component::Normal(component) = component else {
            anyhow::bail!("invalid recovery path component");
        };
        if components.peek().is_some() {
            parent = openat(&parent, component, directory_flags, Mode::empty())
                .context("inspect recovery path directory without following links")?;
        } else {
            let file = File::from(
                openat(
                    &parent,
                    component,
                    OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                    Mode::empty(),
                )
                .context("open recovery file without following links")?,
            );
            let meta = file.metadata().context("inspect recovery file")?;
            ensure!(
                meta.is_file() && meta.nlink() == 1,
                "a single-link regular recovery file is required"
            );
            return Ok(file);
        }
    }
    anyhow::bail!("a file path is required")
}

fn create_xattr(file: &File, name: &CStr, value: &[u8]) -> io::Result<()> {
    // SAFETY: The file is open for the duration of the call. Both pointer
    // arguments designate live buffers of the length expected by Darwin.
    let result = unsafe {
        libc::fsetxattr(
            file.as_raw_fd(),
            name.as_ptr(),
            value.as_ptr().cast(),
            value.len(),
            0,
            libc::XATTR_CREATE,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub(super) fn quarantine(path: &Path) -> Result<()> {
    let file = single_file(&absolute(path)?)?;
    let epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .context("read quarantine timestamp")?;
    let value = format!("0081;{:x};Modleaf;", epoch.as_secs());
    match create_xattr(&file, QUARANTINE, value.as_bytes()) {
        Ok(()) => Ok(()),
        // Only XATTR_CREATE decides whether a value existed. A separate
        // read-then-write could replace a quarantine record added concurrently.
        Err(error) if error.raw_os_error() == Some(libc::EEXIST) => Ok(()),
        Err(error) => Err(error).context("mark recovery file as quarantined"),
    }
}

fn file_url(path: &Path) -> Result<Retained<NSURL>> {
    let name = CString::new(path.as_os_str().as_bytes()).context("encode recovery filename")?;
    let name_ptr = NonNull::new(name.as_ptr().cast_mut()).context("encode recovery filename")?;
    // SAFETY: name_ptr points to a live, NUL-terminated filesystem path.
    Ok(unsafe {
        NSURL::fileURLWithFileSystemRepresentation_isDirectory_relativeToURL(name_ptr, false, None)
    })
}

fn recheck_file(path: &Path, verified: &File) -> Result<()> {
    // NSWorkspace accepts URLs, so it necessarily resolves the final path.
    // Recheck immediately before dispatch, and keep the inspected file open.
    let first = verified.metadata().context("inspect recovery file")?;
    let fresh = single_file(path)?
        .metadata()
        .context("recheck recovery file")?;
    ensure!(
        (
            first.dev(),
            first.ino(),
            first.len(),
            first.mtime(),
            first.mtime_nsec()
        ) == (
            fresh.dev(),
            fresh.ino(),
            fresh.len(),
            fresh.mtime(),
            fresh.mtime_nsec()
        ),
        "recovery file changed before dispatch"
    );
    Ok(())
}

pub(super) fn open_file(path: &Path) -> Result<()> {
    let path = absolute(path)?;
    let verified = single_file(&path)?;
    recheck_file(&path, &verified)?;
    let accepted = autoreleasepool(|_| -> Result<bool> {
        let url = file_url(&path)?;
        Ok(NSWorkspace::sharedWorkspace().openURL(&url))
    })?;
    ensure!(
        accepted,
        "macOS did not accept the request to open the recovery file"
    );
    Ok(())
}

pub(super) fn reveal_file(path: &Path) -> Result<()> {
    ensure!(
        MainThreadMarker::new().is_some(),
        "revealing a file requires the main thread"
    );
    let path = absolute(path)?;
    let verified = single_file(&path)?;
    recheck_file(&path, &verified)?;
    autoreleasepool(|_| {
        let urls = NSArray::from_retained_slice(&[file_url(&path)?]);
        NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&urls);
        Ok(())
    })
}

#[cfg(feature = "keychain")]
pub(super) mod credentials {
    use crate::{CredentialError, SECRET_LIMIT};
    use anyhow::Result;
    use security_framework::passwords::{
        delete_generic_password, get_generic_password, set_generic_password,
    };
    use zeroize::Zeroizing;

    // This fixed service is the only Keychain namespace used by the module.
    // The account is the previously validated archive target digest.
    const SERVICE: &str = "com.sigurdgit.Modleaf";
    const ITEM_NOT_FOUND: i32 = -25300;

    fn sanitized(error: security_framework::base::Error) -> CredentialError {
        if error.code() == ITEM_NOT_FOUND {
            CredentialError::Missing
        } else {
            CredentialError::OperationFailed
        }
    }

    pub(crate) fn remember(target: &str, secret: &str) -> Result<()> {
        set_generic_password(SERVICE, target, secret.as_bytes()).map_err(sanitized)?;
        Ok(())
    }

    pub(crate) fn credential(target: &str) -> Result<Zeroizing<String>> {
        let bytes = get_generic_password(SERVICE, target).map_err(sanitized)?;
        if bytes.len() > SECRET_LIMIT {
            let _discard = Zeroizing::new(bytes);
            return Err(CredentialError::InvalidValue.into());
        }
        match String::from_utf8(bytes) {
            Ok(value) => Ok(Zeroizing::new(value)),
            Err(error) => {
                let _discard = Zeroizing::new(error.into_bytes());
                Err(CredentialError::InvalidValue.into())
            }
        }
    }

    pub(crate) fn forget(target: &str) -> Result<()> {
        match delete_generic_password(SERVICE, target).map_err(sanitized) {
            Ok(()) | Err(CredentialError::Missing) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}

/// Run a small callback on the main run loop independently of display refresh.
/// Dropping the handle stops the timer on its owning thread.
pub struct MainTimer {
    inner: Retained<objc2_foundation::NSTimer>,
    _main: MainThreadMarker,
}

impl MainTimer {
    pub fn new(period: std::time::Duration, fire: impl Fn() + 'static) -> Result<Self> {
        use objc2_foundation::NSTimer;
        let main = MainThreadMarker::new().context("timer requires the main thread")?;
        ensure!(
            period >= std::time::Duration::from_millis(50),
            "timer interval too short"
        );
        let callback = dispatch2::MainThreadBound::new(fire, main);
        let block = block2::RcBlock::new(move |timer: NonNull<NSTimer>| {
            let Some(mtm) = MainThreadMarker::new() else {
                return;
            };
            let done =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (callback.get(mtm))()));
            if done.is_err() {
                // SAFETY: Foundation supplies its live timer during the call.
                unsafe { timer.as_ref() }.invalidate();
            }
        });
        // SAFETY: The block is retained by the timer and captures only a
        // Send + Sync MainThreadBound. It never unwinds across the FFI boundary.
        let inner = unsafe {
            NSTimer::scheduledTimerWithTimeInterval_repeats_block(
                period.as_secs_f64(),
                true,
                &block,
            )
        };
        inner.setTolerance(period.as_secs_f64() * 0.05);
        Ok(Self { inner, _main: main })
    }
}
impl Drop for MainTimer {
    fn drop(&mut self) {
        self.inner.invalidate();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    fn marker(path: &Path) -> Vec<u8> {
        let file = single_file(path).unwrap();
        let mut buffer = vec![0u8; 1024];
        // SAFETY: all arguments are live for the duration of the call and
        // buffer is writable for its reported capacity.
        let read = unsafe {
            libc::fgetxattr(
                file.as_raw_fd(),
                QUARANTINE.as_ptr(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                0,
                0,
            )
        };
        assert!(read >= 0, "{}", io::Error::last_os_error());
        buffer.truncate(read as usize);
        buffer
    }

    #[test]
    fn quarantine_creates_a_marker_and_preserves_any_prior_record() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let new_file = root.join("new.txt");
        let existing = root.join("existing.txt");
        fs::write(&new_file, b"synthetic recovery copy").unwrap();
        fs::write(&existing, b"synthetic recovery copy with older quarantine").unwrap();
        quarantine(&new_file).unwrap();
        let created = marker(&new_file);
        assert!(created.starts_with(b"0081;"));
        assert!(created.ends_with(b";Modleaf;"));
        quarantine(&new_file).unwrap();
        assert_eq!(marker(&new_file), created);

        let prior = b"00c3;6621ae50;FixtureAgent;12345678-1234-1234-1234-000000000000";
        create_xattr(&single_file(&existing).unwrap(), QUARANTINE, prior).unwrap();
        quarantine(&existing).unwrap();
        assert_eq!(marker(&existing), prior);
    }

    #[test]
    fn rejects_file_links_and_linked_parent_directories() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let directory = root.join("original");
        let original = directory.join("original.txt");
        let soft = root.join("soft.txt");
        let hard = root.join("hard.txt");
        let linked_parent = root.join("soft parent");
        fs::create_dir(&directory).unwrap();
        fs::write(&original, b"synthetic target").unwrap();
        symlink(&original, &soft).unwrap();
        symlink(&directory, &linked_parent).unwrap();
        assert!(quarantine(&soft).is_err());
        assert!(quarantine(&linked_parent.join("original.txt")).is_err());
        assert!(quarantine(&directory).is_err());

        fs::hard_link(&original, &hard).unwrap();
        assert!(quarantine(&hard).is_err());
        assert!(quarantine(&original).is_err());
    }
}
