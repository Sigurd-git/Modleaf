//! Identify an independent external volume before removing the original.
use anyhow::Result;
use std::path::Path;

#[cfg(target_os = "macos")]
use macos::Media;

pub(super) struct ExternalDisk {
    pub(super) device: i64,
    #[cfg(target_os = "macos")]
    source: Media,
    #[cfg(target_os = "macos")]
    target: Media,
}

impl ExternalDisk {
    pub(super) fn open(outside: &Path, source_dir: &Path, source_device: i64) -> Result<Self> {
        #[cfg(target_os = "macos")]
        {
            use anyhow::ensure;

            ensure!(
                outside
                    .strip_prefix("/Volumes")
                    .is_ok_and(|p| !p.as_os_str().is_empty()),
                "请选择已连接的另一块外接盘"
            );
            let source = Media::read(source_dir)?;
            let target = Media::read(outside)?;
            ensure!(
                source.device == source_device
                    && is_independent(
                        source.internal,
                        target.internal,
                        target.local,
                        source.device == target.device,
                        source.id.matches(&target.id),
                    ),
                "第二份备份需要另一块本机外接盘，原件须位于内置磁盘"
            );
            Ok(Self {
                device: target.device,
                source,
                target,
            })
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (outside, source_dir, source_device);
            anyhow::bail!("此系统暂不能验证独立外接盘，已保留本机原件")
        }
    }

    pub(super) fn recheck(
        &self,
        outside: &Path,
        source_dir: &Path,
        source_device: i64,
    ) -> Result<()> {
        let current = Self::open(outside, source_dir, source_device)?;
        anyhow::ensure!(current.device == self.device, "外接盘已移除或更换");
        #[cfg(target_os = "macos")]
        anyhow::ensure!(
            self.source.id.matches(&current.source.id)
                && self.target.id.matches(&current.target.id),
            "外接盘或原件所在磁盘已更换"
        );
        Ok(())
    }
}

#[cfg(any(target_os = "macos", test))]
fn is_independent(
    source_internal: bool,
    target_internal: bool,
    target_local: bool,
    same_device: bool,
    same_id: bool,
) -> bool {
    source_internal && !target_internal && target_local && !same_device && !same_id
}

#[cfg(target_os = "macos")]
mod macos {
    use crate::files as fs;
    use anyhow::{Context, Result, ensure};
    use std::{
        ffi::c_void,
        fs::OpenOptions,
        mem::MaybeUninit,
        os::{
            fd::AsRawFd,
            unix::{
                ffi::OsStrExt,
                fs::{MetadataExt, OpenOptionsExt},
            },
        },
        path::Path,
        ptr::{self, NonNull},
    };

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFURLVolumeIsInternalKey: *const c_void;
        static kCFURLVolumeIdentifierKey: *const c_void;
        fn CFURLCreateFromFileSystemRepresentation(
            allocator: *const c_void,
            bytes: *const u8,
            length: isize,
            is_dir: u8,
        ) -> *mut c_void;
        fn CFURLCopyResourcePropertyForKey(
            url: *const c_void,
            key: *const c_void,
            dest: *mut c_void,
            error: *mut *const c_void,
        ) -> u8;
        fn CFGetTypeID(value: *const c_void) -> usize;
        fn CFBooleanGetTypeID() -> usize;
        fn CFBooleanGetValue(value: *const c_void) -> u8;
        fn CFEqual(first: *const c_void, second: *const c_void) -> u8;
        fn CFRelease(value: *const c_void);
    }

    /// A retained Core Foundation reference returned by a Create or Copy call.
    pub(super) struct Cf(NonNull<c_void>);
    impl Cf {
        pub(super) fn matches(&self, other: &Self) -> bool {
            // SAFETY: Both pointers are retained CF objects for the entire call.
            unsafe { CFEqual(self.0.as_ptr(), other.0.as_ptr()) != 0 }
        }

        fn property(&self, key: *const c_void) -> Result<Self> {
            let mut value = ptr::null_mut::<c_void>();
            // SAFETY: self holds a CFURL, key is a constant CFString, and value is storage for a CFTypeRef.
            let ok = unsafe {
                CFURLCopyResourcePropertyForKey(
                    self.0.as_ptr(),
                    key,
                    (&mut value as *mut *mut c_void).cast(),
                    ptr::null_mut(),
                )
            };
            let value = NonNull::new(value).map(Self);
            ensure!(ok != 0, "无法读取磁盘信息");
            value.context("无法确认这是独立外接盘。请连接实体硬盘并选择盘内文件夹，暂不释放原件。")
        }
    }
    impl Drop for Cf {
        fn drop(&mut self) {
            // SAFETY: This owns the reference returned by Create or Copy.
            unsafe { CFRelease(self.0.as_ptr()) }
        }
    }

    pub(super) struct Media {
        pub(super) id: Cf,
        pub(super) device: i64,
        pub(super) internal: bool,
        pub(super) local: bool,
    }
    impl Media {
        pub(super) fn read(path: &Path) -> Result<Self> {
            fs::directory(path, false)?;
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
                .open(path)?;
            let before = file.metadata()?;
            let mut stats = MaybeUninit::<libc::statfs>::uninit();
            // SAFETY: file is open, and fstatfs initializes stats on success.
            ensure!(
                unsafe { libc::fstatfs(file.as_raw_fd(), stats.as_mut_ptr()) } == 0,
                "无法验证磁盘挂载状态"
            );
            // SAFETY: the preceding fstatfs succeeded.
            let local = unsafe { stats.assume_init() }.f_flags & libc::MNT_LOCAL as u32 != 0;
            let bytes = path.as_os_str().as_bytes();
            let length = isize::try_from(bytes.len())?;
            // SAFETY: bytes remains valid for the call; all inputs are a file-system byte path.
            let url = Cf(NonNull::new(unsafe {
                CFURLCreateFromFileSystemRepresentation(ptr::null(), bytes.as_ptr(), length, 1)
            })
            .context("无法读取磁盘路径")?);
            // SAFETY: These symbols are Core Foundation's constant CFString resource keys.
            let internal = url.property(unsafe { kCFURLVolumeIsInternalKey })?;
            let id = url.property(unsafe { kCFURLVolumeIdentifierKey })?;
            // SAFETY: internal is a retained CFType; we check the runtime type before using the boolean API.
            ensure!(
                unsafe { CFGetTypeID(internal.0.as_ptr()) == CFBooleanGetTypeID() },
                "磁盘连接类型未知"
            );
            // SAFETY: The runtime type was just validated.
            let internal = unsafe { CFBooleanGetValue(internal.0.as_ptr()) != 0 };
            fs::directory(path, false)?;
            let after = std::fs::symlink_metadata(path)?;
            ensure!(
                after.is_dir() && before.dev() == after.dev() && before.ino() == after.ino(),
                "磁盘路径发生变化"
            );
            Ok(Self {
                id,
                device: before.dev() as i32 as i64,
                internal,
                local,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requires_external_local_media_on_a_distinct_volume() {
        assert!(is_independent(true, false, true, false, false));
        assert!(!is_independent(true, true, true, false, false));
        assert!(!is_independent(false, false, true, false, false));
        assert!(!is_independent(true, false, false, false, false));
        assert!(!is_independent(true, false, true, true, false));
        assert!(!is_independent(true, false, true, false, true));
    }
}
