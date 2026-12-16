use std::ffi::CString;
use std::fs::{File, Metadata};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::io::AsRawFd;
use std::path::Path;

use crate::types::Preserve;
use crate::xattr;

pub enum RenameOutcome {
    Renamed,
    Skipped,
}

fn c_path(path: &Path) -> io::Result<CString> {
    CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains a null byte"))
}

fn rename_noreplace(source: &Path, destination: &Path) -> io::Result<()> {
    let source = c_path(source)?;
    let destination = c_path(destination)?;
    let result = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            source.as_ptr(),
            libc::AT_FDCWD,
            destination.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if result == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error() {
        Some(libc::EEXIST) => Err(error),
        Some(libc::ENOSYS) | Some(libc::EINVAL) => {
            if destination_exists(destination.as_c_str())? {
                return Err(io::Error::from_raw_os_error(libc::EEXIST));
            }
            rename_plain(&source, &destination)
        }
        _ => Err(error),
    }
}

fn destination_exists(destination: &std::ffi::CStr) -> io::Result<bool> {
    let result = unsafe {
        libc::faccessat(
            libc::AT_FDCWD,
            destination.as_ptr(),
            libc::F_OK,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if result == 0 {
        return Ok(true);
    }
    let error = io::Error::last_os_error();
    match error.raw_os_error() {
        Some(libc::ENOENT) => Ok(false),
        _ => Err(error),
    }
}

fn rename_plain(source: &CString, destination: &CString) -> io::Result<()> {
    let result = unsafe {
        libc::renameat(
            libc::AT_FDCWD,
            source.as_ptr(),
            libc::AT_FDCWD,
            destination.as_ptr(),
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub fn try_rename_noreplace(source: &Path, destination: &Path) -> io::Result<bool> {
    match rename_noreplace(source, destination) {
        Ok(()) => Ok(true),
        Err(error) if error.raw_os_error() == Some(libc::EEXIST) => Ok(false),
        Err(error) => Err(error),
    }
}

pub fn rename_entry(
    source: &Path,
    destination: &Path,
    no_clobber: bool,
) -> io::Result<RenameOutcome> {
    if no_clobber {
        return match try_rename_noreplace(source, destination) {
            Ok(true) => Ok(RenameOutcome::Renamed),
            Ok(false) => Ok(RenameOutcome::Skipped),
            Err(error) => Err(error),
        };
    }

    let source = c_path(source)?;
    let destination = c_path(destination)?;
    rename_plain(&source, &destination)?;
    Ok(RenameOutcome::Renamed)
}

pub fn create_dir(path: &Path, mode: Option<u32>) -> io::Result<bool> {
    let path_c = c_path(path)?;
    let created_mode = match mode {
        Some(mode) => (mode & 0o7777) | 0o700,
        None => 0o777,
    };
    let result = unsafe { libc::mkdir(path_c.as_ptr(), created_mode as libc::mode_t) };
    if result == 0 {
        if mode.is_some()
            && unsafe { libc::chmod(path_c.as_ptr(), created_mode as libc::mode_t) } != 0
        {
            let error = io::Error::last_os_error();
            let _ = std::fs::remove_dir(path);
            return Err(error);
        }
        return Ok(true);
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() != Some(libc::EEXIST) {
        return Err(error);
    }
    if std::fs::symlink_metadata(path)?.is_dir() {
        Ok(false)
    } else {
        Err(error)
    }
}

fn timespec(seconds: i64, nanos: i64) -> libc::timespec {
    libc::timespec {
        tv_sec: seconds as libc::time_t,
        tv_nsec: nanos as libc::c_long,
    }
}

fn meta_times(meta: &Metadata) -> [libc::timespec; 2] {
    [
        timespec(meta.atime(), meta.atime_nsec()),
        timespec(meta.mtime(), meta.mtime_nsec()),
    ]
}

fn is_root() -> bool {
    unsafe { libc::geteuid() == 0 }
}

pub fn current_umask() -> u32 {
    use std::sync::OnceLock;

    static MASK: OnceLock<u32> = OnceLock::new();
    *MASK.get_or_init(|| {
        let mask = unsafe { libc::umask(0o022) };
        unsafe { libc::umask(mask) };
        mask as u32
    })
}

pub fn set_default_fd_mode(file: &File) -> io::Result<()> {
    let mode = 0o666 & !current_umask();
    if unsafe { libc::fchmod(file.as_raw_fd(), mode as libc::mode_t) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn set_owner(path: &CString, meta: &Metadata, symlink: bool) -> io::Result<()> {
    if !is_root() {
        return Ok(());
    }
    let result = if symlink {
        unsafe { libc::lchown(path.as_ptr(), meta.uid(), meta.gid()) }
    } else {
        unsafe { libc::chown(path.as_ptr(), meta.uid(), meta.gid()) }
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub fn apply_fd_meta(
    destination: &File,
    source: &File,
    meta: &Metadata,
    preserve: Preserve,
) -> io::Result<()> {
    let fd = destination.as_raw_fd();
    if preserve.ownership && is_root() && unsafe { libc::fchown(fd, meta.uid(), meta.gid()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if preserve.mode {
        let mode = meta.mode() & 0o7777;
        if unsafe { libc::fchmod(fd, mode as libc::mode_t) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    xattr::copy_fd(source, destination, preserve)?;
    if preserve.timestamps {
        let times = meta_times(meta);
        if unsafe { libc::futimens(fd, times.as_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

pub fn apply_dir_meta(
    source: &Path,
    destination: &Path,
    meta: &Metadata,
    preserve: Preserve,
) -> io::Result<()> {
    let path_c = c_path(destination)?;
    if preserve.ownership {
        set_owner(&path_c, meta, false)?;
    }
    if preserve.mode {
        let mode = meta.mode() & 0o7777;
        if unsafe { libc::chmod(path_c.as_ptr(), mode as libc::mode_t) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    xattr::copy_path(source, destination, preserve)?;
    if preserve.timestamps {
        let times = meta_times(meta);
        if unsafe { libc::utimensat(libc::AT_FDCWD, path_c.as_ptr(), times.as_ptr(), 0) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

pub fn apply_symlink_meta(
    source: &Path,
    destination: &Path,
    meta: &Metadata,
    preserve: Preserve,
) -> io::Result<()> {
    let path_c = c_path(destination)?;
    if preserve.ownership {
        set_owner(&path_c, meta, true)?;
    }
    xattr::copy_symlink(source, destination, preserve)?;
    if preserve.timestamps {
        let times = meta_times(meta);
        let flags = libc::AT_SYMLINK_NOFOLLOW;
        if unsafe { libc::utimensat(libc::AT_FDCWD, path_c.as_ptr(), times.as_ptr(), flags) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_dir(name: &str) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!("fmv_fsops_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn rename_moves_file() {
        let dir = temp_dir("rename");
        let source = dir.join("a");
        let destination = dir.join("b");
        fs::write(&source, b"x").unwrap();

        assert!(matches!(
            rename_entry(&source, &destination, false).unwrap(),
            RenameOutcome::Renamed
        ));
        assert!(!source.exists());
        assert!(destination.exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn no_clobber_skips_existing_destination() {
        let dir = temp_dir("noclobber");
        let source = dir.join("a");
        let destination = dir.join("b");
        fs::write(&source, b"source").unwrap();
        fs::write(&destination, b"destination").unwrap();

        assert!(matches!(
            rename_entry(&source, &destination, true).unwrap(),
            RenameOutcome::Skipped
        ));
        assert_eq!(fs::read(&source).unwrap(), b"source");
        assert_eq!(fs::read(&destination).unwrap(), b"destination");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn creates_and_updates_directory() {
        let dir = temp_dir("mkdir");
        let nested = dir.join("nested");
        let source_meta = fs::metadata(&dir).unwrap();
        assert!(create_dir(&nested, Some(source_meta.mode())).unwrap());
        assert!(!create_dir(&nested, Some(source_meta.mode())).unwrap());
        fs::remove_dir_all(dir).unwrap();
    }
}
