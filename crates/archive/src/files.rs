//! No-follow traversal. Pin the directory before linking or removing a name.
//! Sensitive writes are created in the same directory with private permissions.
use crate::{Stamp, sha};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    ffi::CString,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::fd::{AsRawFd, FromRawFd},
    os::unix::{
        ffi::OsStrExt,
        fs::{DirBuilderExt, OpenOptionsExt},
    },
    path::{Component, Path, PathBuf},
};
use tempfile::NamedTempFile;

pub const BUFFER: usize = 256 * 1024;
pub fn absolute(path: &Path) -> Result<PathBuf> {
    ensure!(
        path.is_absolute()
            && !path
                .components()
                .any(|c| matches!(c, Component::ParentDir | Component::CurDir)),
        "请选择绝对路径，且不要包含上级目录"
    );
    #[cfg(target_os = "macos")]
    for prefix in ["/tmp", "/var", "/etc"] {
        if let Ok(rest) = path.strip_prefix(prefix) {
            return Ok(Path::new("/private").join(&prefix[1..]).join(rest));
        }
    }
    Ok(path.to_owned())
}
fn cstr(name: &std::ffi::OsStr) -> Result<CString> {
    Ok(CString::new(name.as_bytes())?)
}
fn cvt(value: i32) -> io::Result<i32> {
    if value < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(value)
    }
}
fn open_at(parent: &File, name: &CString, flags: i32) -> io::Result<File> {
    // SAFETY: the directory and nul-terminated name remain live for openat.
    let fd = cvt(unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            0o600 as libc::c_uint,
        )
    })?;
    // SAFETY: the new fd has a single owner.
    Ok(unsafe { File::from_raw_fd(fd) })
}
fn walk(path: &Path, create: bool) -> Result<File> {
    let path = absolute(path)?;
    let mut dir = File::open("/")?;
    for component in path.components() {
        let Component::Normal(name) = component else {
            continue;
        };
        let name = cstr(name)?;
        let flags = libc::O_RDONLY | libc::O_DIRECTORY;
        dir = match open_at(&dir, &name, flags) {
            Ok(f) => f,
            Err(e) if create && e.kind() == io::ErrorKind::NotFound => {
                // SAFETY: descriptor and CString are owned for the call.
                if let Err(e) = cvt(unsafe { libc::mkdirat(dir.as_raw_fd(), name.as_ptr(), 0o700) })
                    && e.kind() != io::ErrorKind::AlreadyExists
                {
                    return Err(e.into());
                }
                open_at(&dir, &name, flags)?
            }
            Err(e) => return Err(e.into()),
        }
    }
    Ok(dir)
}
pub fn directory(path: &Path, create: bool) -> Result<()> {
    walk(path, create)?;
    Ok(())
}
pub struct Location {
    parent: File,
    name: CString,
}
impl Location {
    pub fn at(path: &Path, create: bool) -> Result<Self> {
        Ok(Self {
            parent: walk(path.parent().context("空的目录")?, create)?,
            name: cstr(path.file_name().context("空的文件名")?)?,
        })
    }
    pub fn open(&self) -> Result<File> {
        let file = open_at(&self.parent, &self.name, libc::O_RDONLY | libc::O_NONBLOCK)?;
        ensure!(file.metadata()?.is_file(), "文件类型不符合要求");
        Ok(file)
    }
    pub fn stamp(&self) -> Result<Stamp> {
        Ok(Stamp::of(&self.open()?.metadata()?))
    }
    pub fn maybe(&self) -> Result<Option<Stamp>> {
        absent(self.stamp())
    }
    pub fn link(&self, to: &Self) -> Result<()> {
        // SAFETY: names are single components. Neither source nor destination is followed.
        cvt(unsafe {
            libc::linkat(
                self.parent.as_raw_fd(),
                self.name.as_ptr(),
                to.parent.as_raw_fd(),
                to.name.as_ptr(),
                0,
            )
        })?;
        Ok(())
    }
    pub fn rename_exclusive(&self, to: &Self) -> Result<()> {
        #[cfg(target_os = "macos")]
        // SAFETY: pinned parent descriptors and single-component names.
        cvt(unsafe {
            libc::renameatx_np(
                self.parent.as_raw_fd(),
                self.name.as_ptr(),
                to.parent.as_raw_fd(),
                to.name.as_ptr(),
                libc::RENAME_EXCL,
            )
        })?;
        #[cfg(target_os = "linux")]
        // SAFETY: this is the Linux no-clobber rename.
        cvt(unsafe {
            libc::renameat2(
                self.parent.as_raw_fd(),
                self.name.as_ptr(),
                to.parent.as_raw_fd(),
                to.name.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        })?;
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        anyhow::bail!("此系统不支持安全移动");
        Ok(())
    }
    pub fn remove_checked(&self, expected: &Stamp) -> Result<()> {
        ensure!(self.stamp()? == *expected, "文件已发生变化，未删除");
        // SAFETY: the verified regular file name is relative to our open directory.
        cvt(unsafe { libc::unlinkat(self.parent.as_raw_fd(), self.name.as_ptr(), 0) })?;
        Ok(())
    }
    pub fn sync(&self) -> Result<()> {
        self.parent.sync_all()?;
        Ok(())
    }
}
pub fn absent<T>(res: Result<T>) -> Result<Option<T>> {
    match res {
        Ok(t) => Ok(Some(t)),
        Err(e)
            if e.downcast_ref::<io::Error>()
                .is_some_and(|e| e.kind() == io::ErrorKind::NotFound) =>
        {
            Ok(None)
        }
        Err(e) => Err(e),
    }
}
pub fn open(path: &Path) -> Result<File> {
    Location::at(path, false)?.open()
}
pub fn stamp(path: &Path) -> Result<Stamp> {
    Ok(Stamp::of(&open(path)?.metadata()?))
}
pub fn maybe(path: &Path) -> Result<Option<Stamp>> {
    absent(stamp(path))
}
/// A read-only snapshot of one directory. Each catalog file is still opened
/// afresh without following links. Pinning the directory avoids traversing the
/// same ancestors thousands of times on the critical path of a WeChat click.
pub(crate) struct CatalogDirectory<'a> {
    path: &'a Path,
    dir: File,
    initial: Stamp,
}
impl<'a> CatalogDirectory<'a> {
    pub(crate) fn open(path: &'a Path) -> Result<Self> {
        let dir = walk(path, false)?;
        let initial = Stamp::of(&dir.metadata()?);
        Ok(Self { path, dir, initial })
    }
    pub(crate) fn small(&self, path: &Path, limit: u64) -> Result<Vec<u8>> {
        ensure!(path.parent() == Some(self.path), "清单位置不符");
        let name = cstr(path.file_name().context("清单名为空")?)?;
        let f = open_at(&self.dir, &name, libc::O_RDONLY | libc::O_NONBLOCK)?;
        read_bounded(f, limit)
    }
    pub(crate) fn finish(self) -> Result<()> {
        let current = walk(self.path, false)?;
        ensure!(
            self.initial == Stamp::of(&current.metadata()?)
                && self.initial == Stamp::of(&self.dir.metadata()?),
            "读取时清单目录发生变化，请刷新后重试"
        );
        Ok(())
    }
}
pub fn small(path: &Path, limit: u64) -> Result<Vec<u8>> {
    read_bounded(open(path)?, limit)
}
fn read_bounded(f: File, limit: u64) -> Result<Vec<u8>> {
    let info = f.metadata()?;
    ensure!(info.is_file(), "文件类型不符合要求");
    let meta = Stamp::of(&info);
    ensure!(meta.size <= limit, "文件过大");
    let mut buf = Vec::with_capacity(meta.size as usize);
    (&f).take(limit + 1).read_to_end(&mut buf)?;
    ensure!(
        buf.len() as u64 == meta.size && meta == Stamp::of(&f.metadata()?),
        "文件在读取中发生变化"
    );
    Ok(buf)
}
pub fn write(path: &Path, bytes: &[u8], replace: bool) -> Result<()> {
    let parent = path.parent().context("缺少上层目录")?;
    directory(parent, true)?;
    if replace {
        maybe(path)?;
    }
    let mut temp = NamedTempFile::new_in(parent)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    if replace {
        temp.persist(path)?;
    } else {
        temp.persist_noclobber(path)?;
    }
    walk(parent, false)?.sync_all()?;
    Ok(())
}
pub fn json<T: serde::Serialize>(path: &Path, t: &T, replace: bool) -> Result<()> {
    write(path, &serde_json::to_vec_pretty(t)?, replace)
}
pub fn lock(path: &Path) -> Result<File> {
    let dir = path.parent().context("缺少锁目录")?;
    directory(dir, true)?;
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    ensure!(f.metadata()?.is_file(), "无效的锁文件");
    f.try_lock().context("已有归档任务正在运行，请稍后重试")?;
    Ok(f)
}
pub fn digest(path: &Path, expect: &Stamp) -> Result<String> {
    copy_hash(path, expect, &mut io::sink(), |_| Ok(()))
}
pub fn copy_hash(
    path: &Path,
    expect: &Stamp,
    to: &mut dyn Write,
    mut progress: impl FnMut(u64) -> Result<()>,
) -> Result<String> {
    let mut f = open(path)?;
    ensure!(
        *expect == Stamp::of(&f.metadata()?),
        "源文件已变化，请重新扫描"
    );
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; BUFFER];
    let mut count = 0;
    loop {
        progress(count)?;
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        count += n as u64;
        ensure!(count <= expect.size, "读取期间源文件变大");
        hash.update(&buf[..n]);
        to.write_all(&buf[..n])?;
    }
    ensure!(
        *expect == Stamp::of(&f.metadata()?) && stamp(path)? == *expect && count == expect.size,
        "文件在读取中发生变化"
    );
    Ok(format!("{:x}", hash.finalize()))
}
pub fn list(path: &Path) -> Result<Vec<PathBuf>> {
    directory(path, false)?;
    let mut all = fs::read_dir(path)?
        .map(|v| v.map(|item| item.path()))
        .collect::<io::Result<Vec<_>>>()?;
    all.sort_unstable();
    Ok(all)
}
pub fn filename(path: &Path) -> Result<&str> {
    path.file_name()
        .and_then(|n| n.to_str())
        .context("文件名无法识别")
}
pub fn checksum_matches(data: &[u8], expected: &str) -> bool {
    sha(data) == expected
}
pub fn make_dir(path: &Path) -> Result<()> {
    fs::DirBuilder::new().mode(0o700).create(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_rejects_swapped_directories_and_nested_entries() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let base = tmp.path().canonicalize()?;
        let path = base.join("records");
        fs::create_dir(&path)?;
        let file = path.join("manifest.json");
        fs::write(&file, b"first")?;
        let pin = CatalogDirectory::open(&path)?;
        assert_eq!(pin.small(&file, 32)?, b"first");
        assert!(pin.small(&path.join("nested/item.json"), 32).is_err());
        assert!(pin.small(&file, 4).is_err());
        fs::rename(&path, base.join("moved"))?;
        fs::create_dir(&path)?;
        fs::write(&file, b"second")?;
        assert_eq!(pin.small(&file, 32)?, b"first");
        assert!(pin.finish().is_err());

        let pin = CatalogDirectory::open(&path)?;
        assert_eq!(pin.small(&file, 32)?, b"second");
        fs::write(path.join("more.json"), b"changed")?;
        assert!(pin.finish().is_err());
        CatalogDirectory::open(&path)?.finish()
    }
}
