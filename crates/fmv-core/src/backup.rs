use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use crate::fsops;
use crate::types::{BackupControl, BackupOptions};

fn backup_parent(destination: &Path) -> &Path {
    match destination.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

fn numbered_backup_name(base: &[u8], number: u64) -> Vec<u8> {
    let mut name = base.to_vec();
    name.extend_from_slice(format!(".~{number}~").as_bytes());
    name
}

fn highest_numbered_backup(parent: &Path, base: &[u8]) -> io::Result<u64> {
    let mut highest = 0;
    for entry in fs::read_dir(parent)? {
        let entry = entry?;
        let name = entry.file_name();
        let bytes = name.as_bytes();
        if !bytes.starts_with(base) || bytes.len() <= base.len() + 3 {
            continue;
        }
        let rest = &bytes[base.len()..];
        if !rest.starts_with(b".~") || !rest.ends_with(b"~") {
            continue;
        }
        let digits = &rest[2..rest.len() - 1];
        if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
            continue;
        }
        if let Ok(text) = std::str::from_utf8(digits)
            && let Ok(number) = text.parse::<u64>()
        {
            highest = highest.max(number);
        }
    }
    Ok(highest)
}

fn simple_backup_path(destination: &Path, backup: &BackupOptions) -> io::Result<PathBuf> {
    let Some(file_name) = destination.file_name() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "destination has no file name",
        ));
    };
    let mut name = file_name.as_bytes().to_vec();
    name.extend_from_slice(backup.suffix.as_bytes());
    let path = backup_parent(destination).join(OsString::from_vec(name));
    if path == destination {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "backup suffix produces the same file name",
        ));
    }
    Ok(path)
}

fn numbered_backup_path(destination: &Path) -> io::Result<PathBuf> {
    let Some(file_name) = destination.file_name() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "destination has no file name",
        ));
    };
    let base = file_name.as_bytes();
    let parent = backup_parent(destination);
    let next = highest_numbered_backup(parent, base)?
        .checked_add(1)
        .ok_or_else(|| io::Error::other("too many numbered backups"))?;
    Ok(parent.join(OsString::from_vec(numbered_backup_name(base, next))))
}

pub fn create_backup(destination: &Path, backup: &BackupOptions) -> io::Result<()> {
    let numbered = match backup.control {
        BackupControl::Simple => false,
        BackupControl::Numbered => true,
        BackupControl::Existing => {
            let file_name = destination.file_name().ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "destination has no file name")
            })?;
            highest_numbered_backup(backup_parent(destination), file_name.as_bytes())? > 0
        }
        BackupControl::None => return Ok(()),
    };

    if !numbered {
        let path = simple_backup_path(destination, backup)?;
        fsops::rename_entry(destination, &path, false)?;
        return Ok(());
    }

    for _ in 0..1024 {
        let path = numbered_backup_path(destination)?;
        if fsops::try_rename_noreplace(destination, &path)? {
            return Ok(());
        }
    }
    Err(io::Error::other("cannot allocate numbered backup name"))
}
