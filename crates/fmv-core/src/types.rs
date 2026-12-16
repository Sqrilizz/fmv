use std::ffi::OsString;
use std::os::unix::ffi::OsStrExt;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Overwrite {
    Force,
    NoClobber,
    Interactive,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BackupControl {
    None,
    Simple,
    Existing,
    Numbered,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct BackupOptions {
    pub control: BackupControl,
    pub suffix: OsString,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Preserve {
    pub mode: bool,
    pub ownership: bool,
    pub timestamps: bool,
    pub links: bool,
    pub xattrs: bool,
    pub context: bool,
}

impl Preserve {
    pub const fn all() -> Self {
        Self {
            mode: true,
            ownership: true,
            timestamps: true,
            links: true,
            xattrs: true,
            context: true,
        }
    }

    pub const fn none() -> Self {
        Self {
            mode: false,
            ownership: false,
            timestamps: false,
            links: false,
            xattrs: false,
            context: false,
        }
    }

    fn add(&mut self, attribute: &str) -> bool {
        match attribute {
            "mode" => self.mode = true,
            "ownership" => self.ownership = true,
            "timestamps" => self.timestamps = true,
            "links" => self.links = true,
            "xattr" => self.xattrs = true,
            "context" => self.context = true,
            "all" => *self = Self::all(),
            _ => return false,
        }
        true
    }
}

pub fn parse_backup_control(value: &str) -> Result<BackupControl, String> {
    match value {
        "none" | "off" => Ok(BackupControl::None),
        "simple" | "never" => Ok(BackupControl::Simple),
        "existing" | "nil" => Ok(BackupControl::Existing),
        "numbered" | "t" => Ok(BackupControl::Numbered),
        other => Err(format!("invalid argument '{other}' for 'backup type'")),
    }
}

pub fn parse_preserve(value: &str) -> Result<Preserve, String> {
    if value.is_empty() {
        return Err("--preserve requires a non-empty attribute list".to_string());
    }
    let mut preserve = Preserve::none();
    for attribute in value.split(',') {
        if !preserve.add(attribute) {
            return Err(format!("invalid attribute '{attribute}'"));
        }
    }
    Ok(preserve)
}

pub fn resolve_backup(
    requested: bool,
    control: Option<BackupControl>,
    suffix: Option<OsString>,
) -> Result<Option<BackupOptions>, String> {
    if !requested {
        return Ok(None);
    }
    let control = match control {
        Some(control) => control,
        None => match std::env::var_os("VERSION_CONTROL") {
            Some(value) => {
                let value = value
                    .to_str()
                    .ok_or_else(|| "invalid VERSION_CONTROL value".to_string())?;
                parse_backup_control(value)?
            }
            None => BackupControl::Existing,
        },
    };
    if control == BackupControl::None {
        return Ok(None);
    }
    let mut suffix = suffix
        .or_else(|| std::env::var_os("SIMPLE_BACKUP_SUFFIX"))
        .unwrap_or_else(|| std::ffi::OsStr::from_bytes(b"~").to_os_string());
    if suffix.is_empty() {
        suffix = std::ffi::OsStr::from_bytes(b"~").to_os_string();
    }
    Ok(Some(BackupOptions { control, suffix }))
}
