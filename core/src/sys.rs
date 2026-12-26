//! What the standard library cannot do, once for Windows and once for macOS and Linux.

use std::io;
use std::path::Path;

pub use system::*;

#[cfg(windows)]
#[allow(unsafe_code)]
mod system {
    use super::*;
    use std::fs::{File, Metadata};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem as win;

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain([0]).collect()
    }

    /// Drive and number of a file or folder on that drive.
    pub fn identity(path: &Path) -> io::Result<(u64, u64)> {
        // No access at all is needed for this, so it also works for locked files.
        let file = File::options().access_mode(0).custom_flags(win::FILE_FLAG_BACKUP_SEMANTICS).open(path)?;
        let mut info = win::BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the handle is open, info lives until the call returns.
        if unsafe { win::GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let number = u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow);
        Ok((u64::from(info.dwVolumeSerialNumber), number))
    }

    /// Fails if there is already something with the new name.
    pub fn rename(a: &Path, b: &Path) -> io::Result<()> {
        let (a, b) = (wide(a), wide(b));
        // SAFETY: both texts end with 0. Without flags Windows neither overwrites nor copies to another drive.
        if unsafe { win::MoveFileExW(a.as_ptr(), b.as_ptr(), 0) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Free bytes for this user.
    pub fn free(folder: &Path) -> io::Result<u64> {
        let (folder, mut free) = (wide(folder), 0);
        // SAFETY: the text ends with 0, the other two results are not wanted.
        if unsafe { win::GetDiskFreeSpaceExW(folder.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(free)
    }

    pub fn marked_hidden(m: &Metadata) -> bool {
        m.file_attributes() & (win::FILE_ATTRIBUTE_HIDDEN | win::FILE_ATTRIBUTE_SYSTEM) != 0
    }

    /// The content is not on this computer, reading would download it.
    pub fn in_cloud(m: &Metadata) -> bool {
        let cloud = win::FILE_ATTRIBUTE_OFFLINE | win::FILE_ATTRIBUTE_RECALL_ON_OPEN | win::FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;
        m.file_attributes() & cloud != 0
    }

    pub fn copy_attributes(_: &Path, _: &Path) {}
}

#[cfg(unix)]
mod system {
    use super::*;
    use rustix::fs::{CWD, RenameFlags, renameat_with, statvfs};
    use rustix::io::Errno;
    use std::fs::Metadata;
    use std::os::unix::fs::MetadataExt;

    /// Drive and number of a file or folder on that drive.
    pub fn identity(path: &Path) -> io::Result<(u64, u64)> {
        let m = std::fs::metadata(path)?;
        Ok((m.dev(), m.ino()))
    }

    /// Fails if there is already something with the new name.
    pub fn rename(a: &Path, b: &Path) -> io::Result<()> {
        match renameat_with(CWD, a, CWD, b, RenameFlags::NOREPLACE) {
            // Not every drive can do this in one step, for example USB sticks and network drives.
            Err(e) if [Errno::INVAL, Errno::NOSYS, Errno::NOTSUP, Errno::OPNOTSUPP].contains(&e) => {
                if std::fs::symlink_metadata(b).is_ok() {
                    return Err(io::ErrorKind::AlreadyExists.into());
                }
                std::fs::rename(a, b)
            }
            result => Ok(result?),
        }
    }

    /// Free bytes for this user.
    pub fn free(folder: &Path) -> io::Result<u64> {
        let s = statvfs(folder)?;
        Ok(s.f_bavail.saturating_mul(s.f_frsize))
    }

    #[cfg(target_os = "macos")]
    pub fn marked_hidden(m: &Metadata) -> bool {
        std::os::macos::fs::MetadataExt::st_flags(m) & 0x8000 != 0
    }

    /// The content is not on this computer, reading would download it.
    #[cfg(target_os = "macos")]
    pub fn in_cloud(m: &Metadata) -> bool {
        std::os::macos::fs::MetadataExt::st_flags(m) & 0x4000_0000 != 0
    }

    #[cfg(not(target_os = "macos"))]
    pub fn marked_hidden(_: &Metadata) -> bool {
        false
    }

    #[cfg(not(target_os = "macos"))]
    pub fn in_cloud(_: &Metadata) -> bool {
        false
    }

    /// Tags and ratings of the file manager. Not every drive can store them.
    #[cfg(target_os = "linux")]
    pub fn copy_attributes(a: &Path, b: &Path) {
        use rustix::fs::{XattrFlags, getxattr, listxattr, setxattr};
        const LIMIT: usize = 1 << 16;
        let mut names = vec![0; LIMIT];
        let Ok(n) = listxattr(a, &mut names[..]) else { return };
        for name in names[..n].split(|&c| c == 0).filter(|name| name.starts_with(b"user.")) {
            let mut value = vec![0; LIMIT];
            if let Ok(n) = getxattr(a, name, &mut value[..]) {
                let _ = setxattr(b, name, &value[..n], XattrFlags::empty());
            }
        }
    }

    #[cfg(not(target_os = "linux"))]
    pub fn copy_attributes(_: &Path, _: &Path) {}
}
