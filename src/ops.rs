use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs::{self, Metadata};
use std::io::{self, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::json;

use crate::cli::{BackupControl, BackupOptions, Options, Overwrite};
use crate::copy::{self, CopyOutcome};
use crate::fsops::{self, RenameOutcome};

struct MoveItem {
    source: PathBuf,
    destination: PathBuf,
}

struct DirJob {
    source: PathBuf,
    destination: PathBuf,
    meta: Metadata,
    created: bool,
    top: usize,
}

struct FileJob {
    source: PathBuf,
    destination: PathBuf,
    symlink: bool,
    hardlink_to: Option<PathBuf>,
    top: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DestKind {
    File,
    Dir,
}

#[derive(Default)]
struct Plan {
    dirs: Vec<DirJob>,
    files: Vec<FileJob>,
    destinations: HashMap<PathBuf, DestKind>,
    hardlinks: HashMap<(u64, u64), PathBuf>,
    failed_tops: HashSet<usize>,
    errors: Vec<String>,
    preserve_mode: bool,
}

#[derive(Default)]
struct Stats {
    moved: usize,
    skipped: usize,
    declined: usize,
}

pub fn run(options: &Options) -> ExitCode {
    let (errors, stats) = execute(options);

    if options.json {
        for error in &errors {
            println!("{}", json!({ "event": "error", "message": error }));
        }
        println!(
            "{}",
            json!({
                "event": "summary",
                "moved": stats.moved,
                "skipped": stats.skipped,
                "declined": stats.declined,
                "failed": errors.len() + stats.declined,
                "dry_run": options.dry_run,
            })
        );
    } else {
        for error in &errors {
            eprintln!("fmv: {error}");
        }
    }

    if errors.is_empty() && stats.declined == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn execute(options: &Options) -> (Vec<String>, Stats) {
    if options.dry_run {
        return execute_dry_run(options);
    }

    let (items, mut errors) = resolve_items(options);
    let mut stats = Stats::default();
    if items.is_empty() {
        return (errors, stats);
    }

    let mut attempts: Vec<(usize, io::Result<RenameOutcome>)> = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        match fsops::try_rename_noreplace(&item.source, &item.destination) {
            Ok(true) => attempts.push((index, Ok(RenameOutcome::Renamed))),
            Ok(false) => {
                if is_same_file(item) {
                    if options.overwrite == Overwrite::NoClobber {
                        report_skipped(options, item, &mut stats, false, "exists");
                    } else {
                        errors.push(format!(
                            "'{}' and '{}' are the same file",
                            item.source.display(),
                            item.destination.display()
                        ));
                    }
                    continue;
                }

                match validate_item(item, options, true) {
                    Ok(true) => {}
                    Ok(false) => {
                        report_skipped(options, item, &mut stats, false, "exists");
                        continue;
                    }
                    Err(error) => {
                        errors.push(error);
                        continue;
                    }
                }

                if options.update && update_says_skip(item) {
                    report_skipped(options, item, &mut stats, false, "not newer");
                    continue;
                }
                if options.overwrite == Overwrite::Interactive
                    && !confirm_overwrite(&item.destination)
                {
                    stats.declined += 1;
                    report_skipped(options, item, &mut stats, false, "declined");
                    continue;
                }

                if let Some(backup) = &options.backup
                    && let Err(error) = create_backup(&item.destination, backup)
                {
                    errors.push(format!(
                        "cannot back up '{}': {}",
                        item.destination.display(),
                        error
                    ));
                    continue;
                }

                attempts.push((
                    index,
                    fsops::rename_entry(&item.source, &item.destination, false),
                ));
            }
            Err(error) => attempts.push((index, Err(error))),
        }
    }

    let mut cross_items = Vec::new();
    for (index, attempt) in attempts {
        let item = &items[index];
        match attempt {
            Ok(RenameOutcome::Renamed) => {
                report_moved(options, item, &mut stats, "rename", false);
            }
            Ok(RenameOutcome::Skipped) => {
                report_skipped(options, item, &mut stats, false, "exists");
            }
            Err(error) if error.raw_os_error() == Some(libc::EXDEV) => {
                cross_items.push(index);
            }
            Err(error) => errors.push(describe_rename_error(item, &error)),
        }
    }

    if !cross_items.is_empty() {
        errors.extend(move_across_filesystems(
            &items,
            &cross_items,
            options,
            &mut stats,
        ));
    }

    (errors, stats)
}

fn execute_dry_run(options: &Options) -> (Vec<String>, Stats) {
    let (items, mut errors) = resolve_items(options);
    let mut stats = Stats::default();

    for item in &items {
        let source_meta = match fs::symlink_metadata(&item.source) {
            Ok(meta) => meta,
            Err(error) => {
                errors.push(format!(
                    "cannot stat '{}': {}",
                    item.source.display(),
                    error
                ));
                continue;
            }
        };

        match validate_item(item, options, true) {
            Ok(true) => {
                if options.update && update_says_skip(item) {
                    report_skipped(options, item, &mut stats, true, "not newer");
                    continue;
                }
                let mode = match destination_device(&item.destination) {
                    Some(device) if device == source_meta.dev() => "rename",
                    _ => "copy",
                };
                report_moved(options, item, &mut stats, mode, true);
            }
            Ok(false) => report_skipped(options, item, &mut stats, true, "exists"),
            Err(error) => errors.push(error),
        }
    }

    (errors, stats)
}

fn destination_device(destination: &Path) -> Option<u64> {
    if let Ok(meta) = fs::symlink_metadata(destination) {
        return Some(meta.dev());
    }
    let parent = destination.parent()?;
    let parent = if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    };
    fs::metadata(parent).ok().map(|meta| meta.dev())
}

fn report_moved(options: &Options, item: &MoveItem, stats: &mut Stats, mode: &str, dry_run: bool) {
    stats.moved += 1;
    let event = if dry_run { "would_move" } else { "moved" };

    if options.json {
        println!(
            "{}",
            json!({
                "event": event,
                "source": item.source.to_string_lossy(),
                "destination": item.destination.to_string_lossy(),
                "mode": mode,
            })
        );
    } else if dry_run {
        println!(
            "would move '{}' -> '{}'",
            item.source.display(),
            item.destination.display()
        );
    } else if options.verbose {
        println!(
            "renamed '{}' -> '{}'",
            item.source.display(),
            item.destination.display()
        );
    }
}

fn report_skipped(
    options: &Options,
    item: &MoveItem,
    stats: &mut Stats,
    dry_run: bool,
    reason: &str,
) {
    stats.skipped += 1;
    let event = if dry_run { "would_skip" } else { "skipped" };

    if options.json {
        println!(
            "{}",
            json!({
                "event": event,
                "source": item.source.to_string_lossy(),
                "destination": item.destination.to_string_lossy(),
                "reason": reason,
            })
        );
    } else if dry_run {
        println!(
            "would skip '{}' -> '{}' ({reason})",
            item.source.display(),
            item.destination.display()
        );
    }
}

fn is_same_file(item: &MoveItem) -> bool {
    let Ok(destination_meta) = fs::symlink_metadata(&item.destination) else {
        return false;
    };
    let Ok(source_meta) = fs::symlink_metadata(&item.source) else {
        return false;
    };
    source_meta.dev() == destination_meta.dev() && source_meta.ino() == destination_meta.ino()
}

fn destination_exists(item: &MoveItem) -> bool {
    fs::symlink_metadata(&item.destination).is_ok()
}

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

fn create_backup(destination: &Path, backup: &BackupOptions) -> io::Result<()> {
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

fn update_says_skip(item: &MoveItem) -> bool {
    let Ok(source_meta) = fs::symlink_metadata(&item.source) else {
        return false;
    };
    if source_meta.is_dir() {
        return false;
    }
    let Ok(destination_meta) = fs::symlink_metadata(&item.destination) else {
        return false;
    };
    if destination_meta.is_dir() {
        return false;
    }

    let source_time = (source_meta.mtime(), source_meta.mtime_nsec());
    let destination_time = (destination_meta.mtime(), destination_meta.mtime_nsec());
    source_time <= destination_time
}

fn confirm_overwrite(destination: &Path) -> bool {
    eprint!("fmv: overwrite '{}'? ", destination.display());
    let _ = io::stderr().flush();

    let mut answer = String::new();
    match io::stdin().read_line(&mut answer) {
        Ok(0) | Err(_) => false,
        Ok(_) => answer.trim_start().starts_with(['y', 'Y']),
    }
}

fn resolve_items(options: &Options) -> (Vec<MoveItem>, Vec<String>) {
    let mut errors = Vec::new();
    let mut items = Vec::new();

    let (root, exact) = if let Some(target) = &options.target_dir {
        match fs::metadata(target) {
            Ok(meta) if meta.is_dir() => (Some(target.clone()), None),
            Ok(_) => {
                return (
                    items,
                    vec![format!("target '{}' is not a directory", target.display())],
                );
            }
            Err(error) => {
                return (
                    items,
                    vec![format!(
                        "cannot access target '{}': {}",
                        target.display(),
                        error
                    )],
                );
            }
        }
    } else {
        let Some(destination) = &options.dest else {
            return (items, vec!["missing destination file operand".to_string()]);
        };
        let destination_is_dir = !options.no_target_dir
            && fs::metadata(destination)
                .map(|meta| meta.is_dir())
                .unwrap_or(false);
        if destination_is_dir {
            (Some(destination.clone()), None)
        } else {
            (None, Some(destination.clone()))
        }
    };

    if let Some(exact) = &exact
        && options.sources.len() > 1
    {
        return (
            items,
            vec![format!("target '{}' is not a directory", exact.display())],
        );
    }

    for source in &options.sources {
        let destination = if let Some(root) = &root {
            let Some(name) = source.file_name() else {
                errors.push(format!(
                    "cannot move '{}': it has no file name",
                    source.display()
                ));
                continue;
            };
            root.join(name)
        } else {
            exact.as_ref().unwrap().clone()
        };

        let item = MoveItem {
            source: source.clone(),
            destination,
        };

        if item.source == item.destination {
            errors.push(format!(
                "'{}' and '{}' are the same file",
                item.source.display(),
                item.destination.display()
            ));
            continue;
        }

        items.push(item);
    }

    (items, errors)
}

fn validate_item(item: &MoveItem, options: &Options, dry_run: bool) -> Result<bool, String> {
    let source_meta = fs::symlink_metadata(&item.source)
        .map_err(|error| format!("cannot stat '{}': {}", item.source.display(), error))?;

    if let Ok(destination_meta) = fs::symlink_metadata(&item.destination) {
        if source_meta.dev() == destination_meta.dev()
            && source_meta.ino() == destination_meta.ino()
        {
            return Err(format!(
                "'{}' and '{}' are the same file",
                item.source.display(),
                item.destination.display()
            ));
        }
        if options.overwrite == Overwrite::NoClobber {
            return Ok(false);
        }
        if destination_meta.is_dir() && !source_meta.is_dir() {
            return Err(format!(
                "cannot overwrite directory '{}' with non-directory '{}'",
                item.destination.display(),
                item.source.display()
            ));
        }
        if !destination_meta.is_dir() && source_meta.is_dir() {
            return Err(format!(
                "cannot overwrite non-directory '{}' with directory '{}'",
                item.destination.display(),
                item.source.display()
            ));
        }
        if destination_meta.is_dir() && source_meta.is_dir() {
            let mut entries = fs::read_dir(&item.destination).map_err(|error| {
                format!(
                    "cannot read directory '{}': {}",
                    item.destination.display(),
                    error
                )
            })?;
            if entries.next().is_some() {
                return Err(format!(
                    "cannot move '{}' to '{}': Directory not empty",
                    item.source.display(),
                    item.destination.display()
                ));
            }
            drop(entries);
            if !dry_run {
                fs::remove_dir(&item.destination).map_err(|error| {
                    format!(
                        "cannot remove target '{}': {}",
                        item.destination.display(),
                        error
                    )
                })?;
            }
        }
    } else if let Some(parent) = item.destination.parent()
        && !parent.as_os_str().is_empty()
        && !parent.is_dir()
    {
        return Err(format!(
            "cannot move '{}' to '{}': destination directory does not exist",
            item.source.display(),
            item.destination.display()
        ));
    }

    if source_meta.is_dir() && destination_inside_source(&source_meta, &item.destination) {
        return Err(format!(
            "cannot move '{}' to a subdirectory of itself, '{}'",
            item.source.display(),
            item.destination.display()
        ));
    }

    Ok(true)
}

fn destination_inside_source(source_meta: &Metadata, destination: &Path) -> bool {
    let Some(parent) = destination.parent() else {
        return false;
    };
    let mut current = if parent.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        parent.to_path_buf()
    };

    loop {
        if let Ok(meta) = fs::symlink_metadata(&current) {
            if meta.dev() == source_meta.dev() && meta.ino() == source_meta.ino() {
                return true;
            }
        } else {
            return false;
        }
        match current.parent() {
            Some(parent) if parent.as_os_str().is_empty() => {
                if let Ok(meta) = fs::symlink_metadata(".") {
                    return meta.dev() == source_meta.dev() && meta.ino() == source_meta.ino();
                }
                return false;
            }
            Some(parent) => current = parent.to_path_buf(),
            None => return false,
        }
    }
}

fn describe_rename_error(item: &MoveItem, error: &io::Error) -> String {
    match error.raw_os_error() {
        Some(libc::EISDIR) => format!(
            "cannot overwrite directory '{}' with non-directory '{}'",
            item.destination.display(),
            item.source.display()
        ),
        Some(libc::ENOTDIR) => format!(
            "cannot overwrite non-directory '{}' with directory '{}'",
            item.destination.display(),
            item.source.display()
        ),
        Some(libc::ENOTEMPTY) | Some(libc::EEXIST) => format!(
            "cannot move '{}' to '{}': Directory not empty",
            item.source.display(),
            item.destination.display()
        ),
        Some(libc::EINVAL)
            if fs::symlink_metadata(&item.source)
                .map(|meta| meta.is_dir())
                .unwrap_or(false) =>
        {
            format!(
                "cannot move '{}' to a subdirectory of itself, '{}'",
                item.source.display(),
                item.destination.display()
            )
        }
        _ => format!(
            "cannot move '{}' to '{}': {}",
            item.source.display(),
            item.destination.display(),
            error
        ),
    }
}

fn move_across_filesystems(
    items: &[MoveItem],
    cross_items: &[usize],
    options: &Options,
    stats: &mut Stats,
) -> Vec<String> {
    let mut errors = Vec::new();
    let mut plan = Plan::default();
    let mut failed = vec![false; cross_items.len()];
    let mut ready = vec![false; cross_items.len()];

    for (top, &index) in cross_items.iter().enumerate() {
        let item = &items[index];
        match validate_item(item, options, true) {
            Ok(true) => {
                if options.update && update_says_skip(item) {
                    report_skipped(options, item, stats, false, "not newer");
                    continue;
                }
                if options.overwrite == Overwrite::Interactive
                    && destination_exists(item)
                    && !confirm_overwrite(&item.destination)
                {
                    stats.declined += 1;
                    report_skipped(options, item, stats, false, "declined");
                    continue;
                }
                if let Some(backup) = &options.backup
                    && destination_exists(item)
                    && let Err(error) = create_backup(&item.destination, backup)
                {
                    failed[top] = true;
                    errors.push(format!(
                        "cannot back up '{}': {}",
                        item.destination.display(),
                        error
                    ));
                    continue;
                }

                match validate_item(item, options, false) {
                    Ok(true) => ready[top] = true,
                    Ok(false) => report_skipped(options, item, stats, false, "exists"),
                    Err(error) => {
                        failed[top] = true;
                        errors.push(error);
                    }
                }
            }
            Ok(false) => report_skipped(options, item, stats, false, "exists"),
            Err(error) => {
                failed[top] = true;
                errors.push(error);
            }
        }
    }

    plan.preserve_mode = options.preserve.mode;
    for (top, &index) in cross_items.iter().enumerate() {
        if !ready[top] {
            continue;
        }
        let item = &items[index];
        if let Err(error) = plan.entry(&item.source, &item.destination, top) {
            failed[top] = true;
            errors.push(error);
        }
    }

    for &top in &plan.failed_tops {
        failed[top] = true;
    }

    let total_files = plan.files.len();
    let chunk_threads = if total_files == 1 { options.threads } else { 1 };

    let mut regular = Vec::new();
    let mut hardlinks = Vec::new();
    for job in plan.files {
        if job.hardlink_to.is_some()
            && options.preserve.links
            && options.overwrite == Overwrite::Force
            && !options.update
        {
            hardlinks.push(job);
        } else {
            regular.push(job);
        }
    }

    let groups = group_by_destination(regular);
    let results = parallel_collect(&groups, options.threads, |group| {
        group
            .iter()
            .map(|job| copy_file_job(job, options, chunk_threads))
            .collect::<Vec<_>>()
    });

    for (_, group_results) in results {
        for result in group_results {
            if let Err((top, error)) = result {
                failed[top] = true;
                errors.push(error);
            }
        }
    }

    for job in &hardlinks {
        if let Err((top, error)) = hardlink_file_job(job) {
            failed[top] = true;
            errors.push(error);
        }
    }

    for job in plan.dirs.iter().rev() {
        if job.created
            && let Err(error) =
                fsops::apply_dir_meta(&job.source, &job.destination, &job.meta, options.preserve)
        {
            failed[job.top] = true;
            errors.push(format!(
                "cannot set attributes on '{}': {}",
                job.destination.display(),
                error
            ));
        }
    }

    for job in plan.dirs.iter().rev() {
        match fs::remove_dir(&job.source) {
            Ok(()) => {}
            Err(error)
                if matches!(
                    error.raw_os_error(),
                    Some(libc::ENOTEMPTY) | Some(libc::EEXIST) | Some(libc::ENOENT)
                ) => {}
            Err(error) => {
                failed[job.top] = true;
                errors.push(format!(
                    "cannot remove '{}': {}",
                    job.source.display(),
                    error
                ));
            }
        }
    }

    errors.extend(plan.errors);

    for (top, &index) in cross_items.iter().enumerate() {
        if !failed[top] {
            report_moved(options, &items[index], stats, "copy", false);
        }
    }

    errors
}

fn group_by_destination(files: Vec<FileJob>) -> Vec<Vec<FileJob>> {
    let mut groups: Vec<Vec<FileJob>> = Vec::new();
    let mut group_index: HashMap<PathBuf, usize> = HashMap::new();

    for job in files {
        match group_index.get(&job.destination) {
            Some(&index) => groups[index].push(job),
            None => {
                group_index.insert(job.destination.clone(), groups.len());
                groups.push(vec![job]);
            }
        }
    }

    groups
}

fn copy_file_job(
    job: &FileJob,
    options: &Options,
    chunk_threads: usize,
) -> Result<usize, (usize, String)> {
    let outcome = if job.symlink {
        copy::copy_symlink(
            &job.source,
            &job.destination,
            options.overwrite == Overwrite::NoClobber,
            options.preserve,
        )
    } else {
        copy::copy_file(
            &job.source,
            &job.destination,
            options.overwrite == Overwrite::NoClobber,
            chunk_threads,
            options.preserve,
        )
    };

    match outcome {
        Ok(CopyOutcome::Copied) => match fs::remove_file(&job.source) {
            Ok(()) => Ok(job.top),
            Err(error) => Err((
                job.top,
                format!("cannot remove '{}': {}", job.source.display(), error),
            )),
        },
        Ok(CopyOutcome::Skipped) => Ok(job.top),
        Err(error) => Err((
            job.top,
            format!(
                "cannot copy '{}' to '{}': {}",
                job.source.display(),
                job.destination.display(),
                error
            ),
        )),
    }
}

fn hardlink_file_job(job: &FileJob) -> Result<usize, (usize, String)> {
    let Some(first) = &job.hardlink_to else {
        return Err((job.top, "missing hard-link target".to_string()));
    };

    match fs::hard_link(first, &job.destination) {
        Ok(()) => match fs::remove_file(&job.source) {
            Ok(()) => Ok(job.top),
            Err(error) => Err((
                job.top,
                format!("cannot remove '{}': {}", job.source.display(), error),
            )),
        },
        Err(error) => Err((
            job.top,
            format!(
                "cannot link '{}' to '{}': {}",
                first.display(),
                job.destination.display(),
                error
            ),
        )),
    }
}

impl Plan {
    fn entry(&mut self, source: &Path, destination: &Path, top: usize) -> Result<(), String> {
        let meta = fs::symlink_metadata(source)
            .map_err(|error| format!("cannot stat '{}': {}", source.display(), error))?;

        if meta.is_symlink() {
            return self.file(source, destination, top, true, None);
        }
        if meta.is_file() {
            return self.file(source, destination, top, false, Some(&meta));
        }
        if !meta.is_dir() {
            return Err(format!(
                "cannot move '{}': unsupported file type",
                source.display()
            ));
        }

        self.directory(source, destination, meta, top)
    }

    fn fail(&mut self, top: usize, error: String) {
        self.failed_tops.insert(top);
        self.errors.push(error);
    }

    fn file(
        &mut self,
        source: &Path,
        destination: &Path,
        top: usize,
        symlink: bool,
        meta: Option<&Metadata>,
    ) -> Result<(), String> {
        if self.destinations.get(destination) == Some(&DestKind::Dir) {
            return Err(format!(
                "cannot overwrite directory '{}' with non-directory '{}'",
                destination.display(),
                source.display()
            ));
        }
        self.destinations
            .insert(destination.to_path_buf(), DestKind::File);

        let hardlink_to = match meta {
            Some(meta) if !symlink && meta.nlink() > 1 => {
                let key = (meta.dev(), meta.ino());
                match self.hardlinks.get(&key) {
                    Some(first) => Some(first.clone()),
                    None => {
                        self.hardlinks.insert(key, destination.to_path_buf());
                        None
                    }
                }
            }
            _ => None,
        };

        self.files.push(FileJob {
            source: source.to_path_buf(),
            destination: destination.to_path_buf(),
            symlink,
            hardlink_to,
            top,
        });
        Ok(())
    }

    fn directory(
        &mut self,
        source: &Path,
        destination: &Path,
        meta: Metadata,
        top: usize,
    ) -> Result<(), String> {
        match self.destinations.get(destination) {
            Some(DestKind::Dir) => {
                return Err(format!(
                    "cannot move '{}' to '{}': Directory not empty",
                    source.display(),
                    destination.display()
                ));
            }
            Some(DestKind::File) => {
                return Err(format!(
                    "cannot overwrite non-directory '{}' with directory '{}'",
                    destination.display(),
                    source.display()
                ));
            }
            None => {}
        }
        self.destinations
            .insert(destination.to_path_buf(), DestKind::Dir);

        let created =
            match fsops::create_dir(destination, self.preserve_mode.then_some(meta.mode())) {
                Ok(created) => created,
                Err(error) => {
                    self.destinations.remove(destination);
                    return Err(format!(
                        "cannot create directory '{}': {}",
                        destination.display(),
                        error
                    ));
                }
            };

        self.dirs.push(DirJob {
            source: source.to_path_buf(),
            destination: destination.to_path_buf(),
            meta,
            created,
            top,
        });

        let entries = fs::read_dir(source)
            .map_err(|error| format!("cannot read directory '{}': {}", source.display(), error))?;

        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    self.fail(
                        top,
                        format!("cannot read directory '{}': {}", source.display(), error),
                    );
                    continue;
                }
            };
            let file_type = match entry.file_type() {
                Ok(file_type) => file_type,
                Err(error) => {
                    self.fail(
                        top,
                        format!("cannot stat '{}': {}", entry.path().display(), error),
                    );
                    continue;
                }
            };
            let child_source = entry.path();
            let child_destination = destination.join(entry.file_name());

            if file_type.is_dir() {
                let child_meta = match entry.metadata() {
                    Ok(meta) => meta,
                    Err(error) => {
                        self.fail(
                            top,
                            format!("cannot stat '{}': {}", child_source.display(), error),
                        );
                        continue;
                    }
                };
                if let Err(error) =
                    self.directory(&child_source, &child_destination, child_meta, top)
                {
                    self.fail(top, error);
                }
            } else if file_type.is_file() {
                let child_meta = match entry.metadata() {
                    Ok(meta) => meta,
                    Err(error) => {
                        self.fail(
                            top,
                            format!("cannot stat '{}': {}", child_source.display(), error),
                        );
                        continue;
                    }
                };
                if let Err(error) = self.file(
                    &child_source,
                    &child_destination,
                    top,
                    false,
                    Some(&child_meta),
                ) {
                    self.fail(top, error);
                }
            } else if file_type.is_symlink() {
                if let Err(error) = self.file(&child_source, &child_destination, top, true, None) {
                    self.fail(top, error);
                }
            } else {
                self.fail(
                    top,
                    format!(
                        "cannot move '{}': unsupported file type",
                        child_source.display()
                    ),
                );
            }
        }

        Ok(())
    }
}

fn parallel_collect<T, R, F>(items: &[T], threads: usize, handler: F) -> Vec<(usize, R)>
where
    T: Sync,
    R: Send,
    F: Fn(&T) -> R + Sync,
{
    if items.is_empty() {
        return Vec::new();
    }
    let workers = threads.min(items.len()).max(1);
    let next = AtomicUsize::new(0);
    let collected = Mutex::new(Vec::with_capacity(items.len()));

    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    if index >= items.len() {
                        break;
                    }
                    let result = handler(&items[index]);
                    collected.lock().unwrap().push((index, result));
                }
            });
        }
    });

    let mut results = collected.into_inner().unwrap();
    results.sort_by_key(|(index, _)| *index);
    results
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(sources: Vec<PathBuf>, dest: Option<PathBuf>) -> Options {
        Options {
            overwrite: Overwrite::Force,
            update: false,
            backup: None,
            preserve: crate::cli::Preserve::all(),
            verbose: false,
            json: false,
            dry_run: false,
            no_target_dir: false,
            target_dir: None,
            threads: 4,
            sources,
            dest,
        }
    }

    fn temp_dir(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("fmv_ops_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn rejects_multiple_sources_with_file_target() {
        let dir = temp_dir("multi_file_target");
        let first = dir.join("a");
        let second = dir.join("b");
        let destination = dir.join("c");
        fs::write(&first, b"1").unwrap();
        fs::write(&second, b"2").unwrap();
        fs::write(&destination, b"3").unwrap();

        let options = options(vec![first, second], Some(destination));
        let (items, errors) = resolve_items(&options);
        assert!(items.is_empty());
        assert!(errors[0].contains("not a directory"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rejects_moving_directory_into_itself() {
        let dir = temp_dir("self");
        let source = dir.join("tree");
        fs::create_dir_all(source.join("nested")).unwrap();

        let options = options(vec![source.clone()], Some(source.join("nested")));
        let item = MoveItem {
            source: source.clone(),
            destination: source.join("nested"),
        };
        let error = validate_item(&item, &options, false).unwrap_err();
        assert!(error.contains("subdirectory of itself"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rejects_identical_source_and_destination() {
        let dir = temp_dir("same_path");
        let source = dir.join("a");
        fs::write(&source, b"x").unwrap();

        let options = options(vec![source.clone()], Some(source));
        let (items, errors) = resolve_items(&options);
        assert!(items.is_empty());
        assert!(errors[0].contains("same file"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn no_clobber_drops_existing_destination() {
        let dir = temp_dir("noclobber");
        let source = dir.join("a");
        let destination = dir.join("b");
        fs::write(&source, b"source").unwrap();
        fs::write(&destination, b"dest").unwrap();

        let mut options = options(vec![source.clone()], Some(destination.clone()));
        options.overwrite = Overwrite::NoClobber;
        assert!(execute(&options).0.is_empty());
        assert_eq!(fs::read(&source).unwrap(), b"source");
        assert_eq!(fs::read(&destination).unwrap(), b"dest");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rejects_hardlink_alias() {
        let dir = temp_dir("hardlink_alias");
        let source = dir.join("a");
        let destination = dir.join("b");
        fs::write(&source, b"x").unwrap();
        fs::hard_link(&source, &destination).unwrap();

        let options = options(vec![source.clone()], Some(destination.clone()));
        let (errors, _) = execute(&options);
        assert!(
            errors.iter().any(|error| error.contains("same file")),
            "expected same-file error, got {errors:?}"
        );
        assert!(source.exists());
        assert!(destination.exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn no_clobber_skips_hardlink_alias() {
        let dir = temp_dir("hardlink_alias_noclobber");
        let source = dir.join("a");
        let destination = dir.join("b");
        fs::write(&source, b"x").unwrap();
        fs::hard_link(&source, &destination).unwrap();

        let mut options = options(vec![source.clone()], Some(destination.clone()));
        options.overwrite = Overwrite::NoClobber;
        assert!(execute(&options).0.is_empty());
        assert!(source.exists());
        assert!(destination.exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn moves_multiple_sources_into_directory() {
        let dir = temp_dir("multi");
        let destination = dir.join("dest");
        fs::create_dir(&destination).unwrap();
        let first = dir.join("a");
        let second = dir.join("b");
        fs::write(&first, b"1").unwrap();
        fs::write(&second, b"2").unwrap();

        let options = options(
            vec![first.clone(), second.clone()],
            Some(destination.clone()),
        );
        assert!(execute(&options).0.is_empty());
        assert!(destination.join("a").is_file());
        assert!(destination.join("b").is_file());
        assert!(!first.exists());
        assert!(!second.exists());
        fs::remove_dir_all(dir).unwrap();
    }
}
