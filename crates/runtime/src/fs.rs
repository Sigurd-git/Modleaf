use std::ffi::{CStr, CString, OsStr, OsString, c_int};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};

pub(super) struct Dir {
    file: File,
    pub(super) path: PathBuf,
}

fn cs(name: &OsStr) -> Result<CString> {
    Ok(CString::new(name.as_bytes())?)
}

fn wrap(fd: c_int) -> io::Result<File> {
    if fd < 0 {
        Err(io::Error::last_os_error())
    } else {
        // SAFETY: a successful open/openat gives this caller ownership of fd.
        Ok(unsafe { File::from_raw_fd(fd) })
    }
}

impl Dir {
    pub(super) fn open(path: &Path) -> Result<Self> {
        let absolute = if path.is_absolute() {
            path.to_owned()
        } else {
            std::env::current_dir()?.join(path)
        };
        // SAFETY: this is the literal root and uses no mode argument.
        let file = wrap(unsafe {
            libc::open(
                c"/".as_ptr(),
                libc::O_DIRECTORY | libc::O_RDONLY | libc::O_CLOEXEC,
            )
        })?;
        let mut dir = Self {
            file,
            path: PathBuf::from("/"),
        };
        for part in absolute.components() {
            match part {
                Component::RootDir | Component::CurDir => (),
                Component::Normal(part) => {
                    dir = dir.dir(part)?;
                }
                _ => bail!("plug-in paths cannot contain parent-directory traversal"),
            }
        }
        Ok(dir)
    }

    fn open_at(&self, name: &OsStr, flags: c_int, mode: libc::mode_t) -> Result<File> {
        let name = cs(name)?;
        // SAFETY: the directory is open, the name is NUL-terminated, and
        // openat receives a mode argument for flags that create a file.
        let fd = unsafe {
            libc::openat(
                self.file.as_raw_fd(),
                name.as_ptr(),
                libc::O_CLOEXEC | libc::O_NOFOLLOW | flags,
                mode as c_int,
            )
        };
        Ok(wrap(fd)?)
    }

    pub(super) fn dir(&self, name: &OsStr) -> Result<Self> {
        let file = self.open_at(name, libc::O_DIRECTORY | libc::O_RDONLY, 0)?;
        Ok(Self {
            file,
            path: self.path.join(name),
        })
    }

    pub(super) fn ensure_private_dir(&self, name: &OsStr) -> Result<Self> {
        let c_name = cs(name)?;
        // SAFETY: self is a live directory descriptor and c_name is a C string.
        if unsafe { libc::mkdirat(self.file.as_raw_fd(), c_name.as_ptr(), 0o700) } != 0 {
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::AlreadyExists {
                return Err(error.into());
            }
        }
        let directory = self.dir(name)?;
        directory.private()?;
        Ok(directory)
    }

    pub(super) fn private(&self) -> Result<()> {
        let m = self.file.metadata()?;
        // SAFETY: geteuid takes no parameters and always returns a uid.
        let uid = unsafe { libc::geteuid() };
        ensure!(
            m.is_dir() && m.uid() == uid && m.mode() & 0o777 == 0o700,
            "plug-in directory must be owned by this user with mode 0700"
        );
        Ok(())
    }

    pub(super) fn regular(&self, name: &OsStr, managed: bool) -> Result<File> {
        let file = self.open_at(name, libc::O_RDONLY | libc::O_NONBLOCK, 0)?;
        check_regular(&file, managed)?;
        Ok(file)
    }

    pub(super) fn create(&self, name: &OsStr, mode: libc::mode_t) -> Result<File> {
        self.open_at(
            name,
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NONBLOCK,
            mode,
        )
    }

    pub(super) fn lock(&self) -> Result<File> {
        let file = self.open_at(
            OsStr::new(".lock"),
            libc::O_RDWR | libc::O_CREAT | libc::O_NONBLOCK,
            0o600,
        )?;
        check_regular(&file, true)?;
        // SAFETY: the opened lock file lives until the returned File is dropped.
        let status = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        ensure!(status == 0, "another plug-in operation is in progress");
        Ok(file)
    }

    pub(super) fn names(&self) -> Result<Vec<OsString>> {
        let scan = Self::dir(self, OsStr::new("."))?;
        // SAFETY: duplicate the independent openat result. fdopendir owns this
        // descriptor on success and leaves it with us on failure.
        let fd = unsafe { libc::fcntl(scan.file.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 0) };
        if fd < 0 {
            return Err(io::Error::last_os_error().into());
        }
        // SAFETY: fd is an owned open directory descriptor.
        let raw = unsafe { libc::fdopendir(fd) };
        if raw.is_null() {
            let error = io::Error::last_os_error();
            // SAFETY: ownership of fd remained with this scope on failure.
            unsafe { libc::close(fd) };
            return Err(error.into());
        }
        struct Close(*mut libc::DIR);
        impl Drop for Close {
            fn drop(&mut self) {
                // SAFETY: self.0 is the live DIR owned by this scope.
                unsafe { libc::closedir(self.0) };
            }
        }
        let guard = Close(raw);
        let mut names = Vec::new();
        loop {
            // SAFETY: this errno slot is thread-local. guard owns the live DIR.
            let entry = unsafe {
                *errno_ptr() = 0;
                libc::readdir(guard.0)
            };
            if entry.is_null() {
                // SAFETY: errno_ptr points to this thread's errno slot.
                let errno = unsafe { *errno_ptr() };
                if errno != 0 {
                    return Err(io::Error::from_raw_os_error(errno).into());
                }
                return Ok(names);
            }
            // SAFETY: readdir returned a live entry with NUL-terminated d_name
            // valid until the next readdir call on this stream.
            let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) }.to_bytes();
            if !matches!(name, b"." | b"..") {
                ensure!(names.len() < 2048, "too many plug-in directory entries");
                names.push(OsString::from_vec(name.to_vec()));
            }
        }
    }

    pub(super) fn remove(&self, name: &OsStr, directory: bool) -> Result<()> {
        let name = cs(name)?;
        // SAFETY: this is unlinkat on a specific entry in an open directory.
        let status = unsafe {
            libc::unlinkat(
                self.file.as_raw_fd(),
                name.as_ptr(),
                if directory { libc::AT_REMOVEDIR } else { 0 },
            )
        };
        (status == 0)
            .then_some(())
            .ok_or_else(|| io::Error::last_os_error().into())
    }

    pub(super) fn rename(&self, from: &OsStr, to: &OsStr, exclusive: bool) -> Result<()> {
        let from = cs(from)?;
        let to = cs(to)?;
        let fd = self.file.as_raw_fd();
        // SAFETY: the directory descriptor and both entry names are valid.
        let status = unsafe {
            if exclusive {
                rename_exclusive(fd, &from, &to)
            } else {
                libc::renameat(fd, from.as_ptr(), fd, to.as_ptr())
            }
        };
        (status == 0)
            .then_some(())
            .ok_or_else(|| io::Error::last_os_error().into())
    }

    pub(super) fn write(&self, name: &OsStr, bytes: &[u8], mode: libc::mode_t) -> Result<()> {
        let mut file = self.create(name, mode)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    }
}

#[cfg(target_os = "macos")]
unsafe fn errno_ptr() -> *mut c_int {
    // SAFETY: __error returns this thread's errno address.
    unsafe { libc::__error() }
}

#[cfg(target_os = "linux")]
unsafe fn errno_ptr() -> *mut c_int {
    // SAFETY: __errno_location returns this thread's errno address.
    unsafe { libc::__errno_location() }
}

#[cfg(target_os = "macos")]
unsafe fn rename_exclusive(dir: c_int, from: &CStr, to: &CStr) -> c_int {
    // SAFETY: the caller supplies a valid fd and two names.
    unsafe { libc::renameatx_np(dir, from.as_ptr(), dir, to.as_ptr(), libc::RENAME_EXCL) }
}

#[cfg(target_os = "linux")]
unsafe fn rename_exclusive(dir: c_int, from: &CStr, to: &CStr) -> c_int {
    // SAFETY: the caller supplies a valid fd and two names.
    unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            dir,
            from.as_ptr(),
            dir,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        ) as c_int
    }
}

fn check_regular(file: &File, managed: bool) -> Result<()> {
    let m = file.metadata()?;
    ensure!(m.is_file(), "plug-in paths must identify regular files");
    if managed {
        // SAFETY: geteuid takes no parameters and always returns a uid.
        let uid = unsafe { libc::geteuid() };
        ensure!(
            m.uid() == uid && m.mode() & 0o7077 == 0 && m.nlink() == 1,
            "installed plug-in file must be private, unlinked, and owned by this user"
        );
    }
    Ok(())
}

pub(super) fn input_file(path: &Path) -> Result<File> {
    let file = path.file_name().context("expected a plug-in file path")?;
    let parent = path
        .parent()
        .context("expected the parent of the plug-in file")?;
    Dir::open(parent)?.regular(file, false)
}

pub(super) fn read_limit(file: &File, limit: usize) -> Result<Vec<u8>> {
    let mut output = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut output)?;
    ensure!(output.len() <= limit, "plug-in file exceeds its size limit");
    Ok(output)
}
