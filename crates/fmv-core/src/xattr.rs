use std::ffi::CString;
use std::fs::File;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::io::AsRawFd;
use std::path::Path;

use crate::types::Preserve;

const SECURITY_SELINUX: &[u8] = b"security.selinux";

fn selected(name: &[u8], preserve: Preserve) -> bool {
    if preserve.xattrs {
        return true;
    }
    preserve.context && name == SECURITY_SELINUX
}

fn ignorable(name: &[u8], error: &io::Error) -> bool {
    match error.raw_os_error() {
        Some(libc::ENOTSUP) | Some(libc::ENOSYS) | Some(libc::ENODATA) => true,
        Some(libc::EPERM) | Some(libc::EACCES) => {
            name.starts_with(b"security.") || name.starts_with(b"trusted.")
        }
        _ => false,
    }
}

fn ignorable_symlink(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(libc::ENOTSUP)
            | Some(libc::ENOSYS)
            | Some(libc::ENODATA)
            | Some(libc::EPERM)
            | Some(libc::EACCES)
    )
}

fn parse_names(buffer: &[u8]) -> Vec<Vec<u8>> {
    buffer
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
        .map(<[u8]>::to_vec)
        .collect()
}

fn list_fd(fd: libc::c_int) -> io::Result<Vec<Vec<u8>>> {
    loop {
        let length = unsafe { libc::flistxattr(fd, std::ptr::null_mut(), 0) };
        if length < 0 {
            let error = io::Error::last_os_error();
            return match error.raw_os_error() {
                Some(libc::ENOTSUP) | Some(libc::ENOSYS) => Ok(Vec::new()),
                _ => Err(error),
            };
        }
        if length == 0 {
            return Ok(Vec::new());
        }
        let mut buffer = vec![0u8; length as usize];
        let got = unsafe { libc::flistxattr(fd, buffer.as_mut_ptr().cast(), buffer.len()) };
        if got < 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ERANGE) {
                continue;
            }
            return match error.raw_os_error() {
                Some(libc::ENOTSUP) | Some(libc::ENOSYS) => Ok(Vec::new()),
                _ => Err(error),
            };
        }
        buffer.truncate(got as usize);
        return Ok(parse_names(&buffer));
    }
}

fn get_fd(fd: libc::c_int, name: &CString) -> io::Result<Vec<u8>> {
    loop {
        let length = unsafe { libc::fgetxattr(fd, name.as_ptr(), std::ptr::null_mut(), 0) };
        if length < 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ERANGE) {
                continue;
            }
            return Err(error);
        }
        let mut buffer = vec![0u8; length as usize];
        if length == 0 {
            return Ok(buffer);
        }
        let got =
            unsafe { libc::fgetxattr(fd, name.as_ptr(), buffer.as_mut_ptr().cast(), buffer.len()) };
        if got < 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ERANGE) {
                continue;
            }
            return Err(error);
        }
        buffer.truncate(got as usize);
        return Ok(buffer);
    }
}

fn set_fd(fd: libc::c_int, name: &CString, value: &[u8]) -> io::Result<()> {
    let result =
        unsafe { libc::fsetxattr(fd, name.as_ptr(), value.as_ptr().cast(), value.len(), 0) };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub fn copy_fd(source: &File, destination: &File, preserve: Preserve) -> io::Result<()> {
    if !preserve.xattrs && !preserve.context {
        return Ok(());
    }
    let source_fd = source.as_raw_fd();
    let destination_fd = destination.as_raw_fd();
    for raw_name in list_fd(source_fd)? {
        if !selected(&raw_name, preserve) {
            continue;
        }
        let Ok(name) = CString::new(raw_name.clone()) else {
            continue;
        };
        let value = match get_fd(source_fd, &name) {
            Ok(value) => value,
            Err(error) if ignorable(&raw_name, &error) => continue,
            Err(error) => return Err(error),
        };
        if let Err(error) = set_fd(destination_fd, &name, &value)
            && !ignorable(&raw_name, &error)
        {
            return Err(error);
        }
    }
    Ok(())
}

fn c_path(path: &Path) -> io::Result<CString> {
    CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains a null byte"))
}

fn list_path(path: &CString) -> io::Result<Vec<Vec<u8>>> {
    loop {
        let length = unsafe { libc::listxattr(path.as_ptr(), std::ptr::null_mut(), 0) };
        if length < 0 {
            let error = io::Error::last_os_error();
            return match error.raw_os_error() {
                Some(libc::ENOTSUP) | Some(libc::ENOSYS) => Ok(Vec::new()),
                _ => Err(error),
            };
        }
        if length == 0 {
            return Ok(Vec::new());
        }
        let mut buffer = vec![0u8; length as usize];
        let got =
            unsafe { libc::listxattr(path.as_ptr(), buffer.as_mut_ptr().cast(), buffer.len()) };
        if got < 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ERANGE) {
                continue;
            }
            return match error.raw_os_error() {
                Some(libc::ENOTSUP) | Some(libc::ENOSYS) => Ok(Vec::new()),
                _ => Err(error),
            };
        }
        buffer.truncate(got as usize);
        return Ok(parse_names(&buffer));
    }
}

fn get_path(path: &CString, name: &CString) -> io::Result<Vec<u8>> {
    loop {
        let length =
            unsafe { libc::getxattr(path.as_ptr(), name.as_ptr(), std::ptr::null_mut(), 0) };
        if length < 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ERANGE) {
                continue;
            }
            return Err(error);
        }
        let mut buffer = vec![0u8; length as usize];
        if length == 0 {
            return Ok(buffer);
        }
        let got = unsafe {
            libc::getxattr(
                path.as_ptr(),
                name.as_ptr(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
            )
        };
        if got < 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ERANGE) {
                continue;
            }
            return Err(error);
        }
        buffer.truncate(got as usize);
        return Ok(buffer);
    }
}

fn set_path(path: &CString, name: &CString, value: &[u8]) -> io::Result<()> {
    let result = unsafe {
        libc::setxattr(
            path.as_ptr(),
            name.as_ptr(),
            value.as_ptr().cast(),
            value.len(),
            0,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub fn copy_path(source: &Path, destination: &Path, preserve: Preserve) -> io::Result<()> {
    if !preserve.xattrs && !preserve.context {
        return Ok(());
    }
    let source_path = c_path(source)?;
    let destination_path = c_path(destination)?;
    for raw_name in list_path(&source_path)? {
        if !selected(&raw_name, preserve) {
            continue;
        }
        let Ok(name) = CString::new(raw_name.clone()) else {
            continue;
        };
        let value = match get_path(&source_path, &name) {
            Ok(value) => value,
            Err(error) if ignorable(&raw_name, &error) => continue,
            Err(error) => return Err(error),
        };
        if let Err(error) = set_path(&destination_path, &name, &value)
            && !ignorable(&raw_name, &error)
        {
            return Err(error);
        }
    }
    Ok(())
}

fn list_symlink(path: &CString) -> io::Result<Vec<Vec<u8>>> {
    loop {
        let length = unsafe { libc::llistxattr(path.as_ptr(), std::ptr::null_mut(), 0) };
        if length < 0 {
            let error = io::Error::last_os_error();
            if ignorable_symlink(&error) {
                return Ok(Vec::new());
            }
            return Err(error);
        }
        if length == 0 {
            return Ok(Vec::new());
        }
        let mut buffer = vec![0u8; length as usize];
        let got =
            unsafe { libc::llistxattr(path.as_ptr(), buffer.as_mut_ptr().cast(), buffer.len()) };
        if got < 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ERANGE) {
                continue;
            }
            if ignorable_symlink(&error) {
                return Ok(Vec::new());
            }
            return Err(error);
        }
        buffer.truncate(got as usize);
        return Ok(parse_names(&buffer));
    }
}

fn get_symlink(path: &CString, name: &CString) -> io::Result<Vec<u8>> {
    loop {
        let length =
            unsafe { libc::lgetxattr(path.as_ptr(), name.as_ptr(), std::ptr::null_mut(), 0) };
        if length < 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ERANGE) {
                continue;
            }
            return Err(error);
        }
        let mut buffer = vec![0u8; length as usize];
        if length == 0 {
            return Ok(buffer);
        }
        let got = unsafe {
            libc::lgetxattr(
                path.as_ptr(),
                name.as_ptr(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
            )
        };
        if got < 0 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ERANGE) {
                continue;
            }
            return Err(error);
        }
        buffer.truncate(got as usize);
        return Ok(buffer);
    }
}

fn set_symlink(path: &CString, name: &CString, value: &[u8]) -> io::Result<()> {
    let result = unsafe {
        libc::lsetxattr(
            path.as_ptr(),
            name.as_ptr(),
            value.as_ptr().cast(),
            value.len(),
            0,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub fn copy_symlink(source: &Path, destination: &Path, preserve: Preserve) -> io::Result<()> {
    if !preserve.xattrs && !preserve.context {
        return Ok(());
    }
    let source_path = c_path(source)?;
    let destination_path = c_path(destination)?;
    for raw_name in list_symlink(&source_path)? {
        if !selected(&raw_name, preserve) {
            continue;
        }
        let Ok(name) = CString::new(raw_name.clone()) else {
            continue;
        };
        let value = match get_symlink(&source_path, &name) {
            Ok(value) => value,
            Err(error) if ignorable_symlink(&error) => continue,
            Err(error) => return Err(error),
        };
        if let Err(error) = set_symlink(&destination_path, &name, &value)
            && !ignorable_symlink(&error)
        {
            return Err(error);
        }
    }
    Ok(())
}
