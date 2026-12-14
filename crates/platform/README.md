# Modleaf macOS platform operations

This isolated crate builds on Rust 1.95. AppKit is used to check an application's
running state and open a single file through its default macOS handler.
The file opener is an explicit action for a verified recovery copy. The caller
checks the archive digest and keeps the file in a private recovery directory.

Quarantine is applied through a file descriptor with Darwin's `XATTR_CREATE`
flag. An existing quarantine marker survives byte-for-byte. A new one receives
the macOS download marker with the current timestamp. The crate rejects
symbolic links in all path components, non-regular files, and files with
multiple hard links. Callers using an OS-provided alias such as `/var` should
canonicalize their trusted destination directory before creating the recovery
copy and then pass the complete saved path.

The optional `keychain` feature is disabled by default. The archive interface
must call it only after the user opts in. It addresses only the fixed generic
password service `com.sigurdgit.Modleaf` and an exact account consisting of the
64 lowercase hexadecimal characters of an archive target. It never enumerates
Keychain records. Retrieved strings are zeroized on drop, and the Rust functions
use sanitized error classes and do not log credentials. Off macOS, these
operations report that the platform is unsupported without attempting access.

Run `cargo test --offline` and `cargo test --offline --all-features` to exercise
parameter validation and disposable file fixtures. No tests open files through
LaunchServices, inspect real applications, or query the Keychain.
