use std::collections::{HashMap, HashSet};
use std::fs::{self, Metadata};
use std::io::{self, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::json;

use fmv_core::backup::create_backup;
use fmv_core::copy::{self, CopyOutcome};
use fmv_core::fsops;

use crate::cli::{Options, Overwrite};

struct CopyItem {
    source: PathBuf,
    destination: PathBuf,
}

struct DirJob {
    source: PathBuf,
    destination: PathBuf,
    meta: Metadata,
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
    copied_tops: HashSet<usize>,
    skipped_tops: HashSet<usize>,
    declined_tops: HashSet<usize>,
    skip_reasons: HashMap<usize, &'static str>,
    declined_counts: HashMap<usize, usize>,
    errors: Vec<String>,
    preserve_mode: bool,
}

#[derive(Default)]
struct Stats {
    copied: usize,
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
                "copied": stats.copied,
                "skipped": stats.skipped,
                "declined": stats.declined,
                "failed": errors.len() + stats.declined,
                "dry_run": options.dry_run,
            })
        );
    } else {
        for error in &errors {
            eprintln!("fcp: {error}");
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
    if items.is_empty() {
        return (errors, Stats::default());
    }

    let mut plan = Plan {
        preserve_mode: options.preserve.mode,
        ..Plan::default()
    };
    for (top, item) in items.iter().enumerate() {
        match validate_item(item, options) {
            Ok(()) => {
                if let Err(error) = plan.entry(&item.source, &item.destination, top, options) {
                    plan.fail(top, error);
                }
            }
            Err(error) => plan.fail(top, error),
        }
    }

    let total_files = plan.files.len();
    let chunk_threads = if total_files == 1 { options.threads } else { 1 };
    let hardlinks_allowed =
        options.preserve.links && options.overwrite == Overwrite::Force && !options.update;

    let mut regular = Vec::new();
    let mut hardlinks = Vec::new();
    for job in plan.files.drain(..) {
        if job.hardlink_to.is_some() && hardlinks_allowed {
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
            match result {
                Ok((top, true)) => {
                    plan.copied_tops.insert(top);
                }
                Ok((top, false)) => {
                    plan.mark_skip(top, "exists");
                }
                Err((top, error)) => {
                    plan.failed_tops.insert(top);
                    plan.errors.push(error);
                }
            }
        }
    }

    for job in &hardlinks {
        match hardlink_file_job(job, options) {
            Ok(top) => {
                plan.copied_tops.insert(top);
            }
            Err((top, error)) => {
                plan.failed_tops.insert(top);
                plan.errors.push(error);
            }
        }
    }

    for job in plan.dirs.iter().rev() {
        if let Err(error) =
            fsops::apply_dir_meta(&job.source, &job.destination, &job.meta, options.preserve)
        {
            plan.failed_tops.insert(job.top);
            plan.errors.push(format!(
                "cannot set attributes on '{}': {}",
                job.destination.display(),
                error
            ));
        }
    }

    errors.append(&mut plan.errors);

    let mut stats = Stats::default();
    for (top, item) in items.iter().enumerate() {
        if plan.failed_tops.contains(&top) {
            continue;
        }
        if let Some(&declined) = plan.declined_counts.get(&top) {
            stats.declined += declined;
            report_skipped(options, item, &mut stats, false, "declined");
            continue;
        }
        if plan.skipped_tops.contains(&top) && !plan.copied_tops.contains(&top) {
            let reason = plan.skip_reasons.get(&top).copied().unwrap_or("exists");
            report_skipped(options, item, &mut stats, false, reason);
            continue;
        }
        report_copied(options, item, &mut stats, false);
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

        if source_meta.is_dir() && !options.recursive {
            errors.push(format!(
                "-r not specified; omitting directory '{}'",
                item.source.display()
            ));
            continue;
        }

        if let Ok(destination_meta) = fs::symlink_metadata(&item.destination) {
            if source_meta.dev() == destination_meta.dev()
                && source_meta.ino() == destination_meta.ino()
            {
                errors.push(format!(
                    "'{}' and '{}' are the same file",
                    item.source.display(),
                    item.destination.display()
                ));
                continue;
            }
            if destination_meta.is_dir() && !source_meta.is_dir() {
                errors.push(format!(
                    "cannot overwrite directory '{}' with non-directory '{}'",
                    item.destination.display(),
                    item.source.display()
                ));
                continue;
            }
            if !destination_meta.is_dir() && source_meta.is_dir() {
                errors.push(format!(
                    "cannot overwrite non-directory '{}' with directory '{}'",
                    item.destination.display(),
                    item.source.display()
                ));
                continue;
            }
            if source_meta.is_dir() && destination_inside_source(&source_meta, &item.destination) {
                errors.push(format!(
                    "cannot copy a directory, '{}', into itself, '{}'",
                    item.source.display(),
                    item.destination.display()
                ));
                continue;
            }
            if options.overwrite == Overwrite::NoClobber {
                report_skipped(options, item, &mut stats, true, "exists");
                continue;
            }
            if options.update && update_says_skip(&source_meta, &destination_meta) {
                report_skipped(options, item, &mut stats, true, "not newer");
                continue;
            }
        } else {
            if source_meta.is_dir() && destination_inside_source(&source_meta, &item.destination) {
                errors.push(format!(
                    "cannot copy a directory, '{}', into itself, '{}'",
                    item.source.display(),
                    item.destination.display()
                ));
                continue;
            }
            if let Some(parent) = item.destination.parent()
                && !parent.as_os_str().is_empty()
                && !parent.is_dir()
            {
                errors.push(format!(
                    "cannot copy '{}' to '{}': destination directory does not exist",
                    item.source.display(),
                    item.destination.display()
                ));
                continue;
            }
        }

        report_copied(options, item, &mut stats, true);
    }

    (errors, stats)
}

fn report_copied(options: &Options, item: &CopyItem, stats: &mut Stats, dry_run: bool) {
    stats.copied += 1;
    let event = if dry_run { "would_copy" } else { "copied" };

    if options.json {
        println!(
            "{}",
            json!({
                "event": event,
                "source": item.source.to_string_lossy(),
                "destination": item.destination.to_string_lossy(),
            })
        );
    } else if dry_run {
        println!(
            "would copy '{}' -> '{}'",
            item.source.display(),
            item.destination.display()
        );
    } else if options.verbose {
        println!(
            "copied '{}' -> '{}'",
            item.source.display(),
            item.destination.display()
        );
    }
}

fn report_skipped(
    options: &Options,
    item: &CopyItem,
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

fn update_says_skip(source_meta: &Metadata, destination_meta: &Metadata) -> bool {
    if source_meta.is_dir() || destination_meta.is_dir() {
        return false;
    }
    let source_time = (source_meta.mtime(), source_meta.mtime_nsec());
    let destination_time = (destination_meta.mtime(), destination_meta.mtime_nsec());
    source_time <= destination_time
}

fn confirm_overwrite(destination: &Path) -> bool {
    eprint!("fcp: overwrite '{}'? ", destination.display());
    let _ = io::stderr().flush();

    let mut answer = String::new();
    match io::stdin().read_line(&mut answer) {
        Ok(0) | Err(_) => false,
        Ok(_) => answer.trim_start().starts_with(['y', 'Y']),
    }
}

fn resolve_items(options: &Options) -> (Vec<CopyItem>, Vec<String>) {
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
                    "cannot copy '{}': it has no file name",
                    source.display()
                ));
                continue;
            };
            root.join(name)
        } else {
            exact.as_ref().unwrap().clone()
        };

        let item = CopyItem {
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

fn validate_item(item: &CopyItem, options: &Options) -> Result<(), String> {
    let source_meta = fs::symlink_metadata(&item.source)
        .map_err(|error| format!("cannot stat '{}': {}", item.source.display(), error))?;
    let destination_meta = fs::symlink_metadata(&item.destination).ok();

    if let Some(destination_meta) = &destination_meta
        && source_meta.dev() == destination_meta.dev()
        && source_meta.ino() == destination_meta.ino()
    {
        return Err(format!(
            "'{}' and '{}' are the same file",
            item.source.display(),
            item.destination.display()
        ));
    }

    if source_meta.is_dir() {
        if !options.recursive {
            return Err(format!(
                "-r not specified; omitting directory '{}'",
                item.source.display()
            ));
        }
        if let Some(destination_meta) = &destination_meta {
            if !destination_meta.is_dir() {
                return Err(format!(
                    "cannot overwrite non-directory '{}' with directory '{}'",
                    item.destination.display(),
                    item.source.display()
                ));
            }
        } else if let Some(parent) = item.destination.parent()
            && !parent.as_os_str().is_empty()
            && !parent.is_dir()
        {
            return Err(format!(
                "cannot copy '{}' to '{}': destination directory does not exist",
                item.source.display(),
                item.destination.display()
            ));
        }
        if destination_inside_source(&source_meta, &item.destination) {
            return Err(format!(
                "cannot copy a directory, '{}', into itself, '{}'",
                item.source.display(),
                item.destination.display()
            ));
        }
    } else if let Some(destination_meta) = &destination_meta {
        if destination_meta.is_dir() {
            return Err(format!(
                "cannot overwrite directory '{}' with non-directory '{}'",
                item.destination.display(),
                item.source.display()
            ));
        }
    } else if let Some(parent) = item.destination.parent()
        && !parent.as_os_str().is_empty()
        && !parent.is_dir()
    {
        return Err(format!(
            "cannot copy '{}' to '{}': destination directory does not exist",
            item.source.display(),
            item.destination.display()
        ));
    }

    Ok(())
}

fn canonical_existing_ancestor(path: &Path) -> Option<PathBuf> {
    let mut current = if path.as_os_str().is_empty() {
        PathBuf::from(".")
    } else {
        path.to_path_buf()
    };
    loop {
        if let Ok(canonical) = fs::canonicalize(&current) {
            return Some(canonical);
        }
        match current.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => current = parent.to_path_buf(),
            Some(_) if current != Path::new(".") => current = PathBuf::from("."),
            _ => return None,
        }
    }
}

fn destination_inside_source(source_meta: &Metadata, destination: &Path) -> bool {
    let Some(parent) = destination.parent() else {
        return false;
    };
    let Some(mut current) = canonical_existing_ancestor(parent) else {
        return false;
    };

    loop {
        if let Ok(meta) = fs::metadata(&current) {
            if meta.dev() == source_meta.dev() && meta.ino() == source_meta.ino() {
                return true;
            }
        } else {
            return false;
        }
        match current.parent() {
            Some(parent) => current = parent.to_path_buf(),
            None => return false,
        }
    }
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
) -> Result<(usize, bool), (usize, String)> {
    if let Some(backup) = &options.backup
        && fs::symlink_metadata(&job.destination).is_ok()
        && let Err(error) = create_backup(&job.destination, backup)
    {
        return Err((
            job.top,
            format!("cannot back up '{}': {}", job.destination.display(), error),
        ));
    }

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
        Ok(CopyOutcome::Copied) => Ok((job.top, true)),
        Ok(CopyOutcome::Skipped) => Ok((job.top, false)),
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

fn hardlink_file_job(job: &FileJob, options: &Options) -> Result<usize, (usize, String)> {
    let Some(first) = &job.hardlink_to else {
        return Err((job.top, "missing hard-link target".to_string()));
    };

    if let Ok(meta) = fs::symlink_metadata(&job.destination) {
        if let Some(backup) = &options.backup {
            if let Err(error) = create_backup(&job.destination, backup) {
                return Err((
                    job.top,
                    format!("cannot back up '{}': {}", job.destination.display(), error),
                ));
            }
        } else if meta.is_dir() {
            return Err((
                job.top,
                format!(
                    "cannot overwrite directory '{}' with non-directory '{}'",
                    job.destination.display(),
                    job.source.display()
                ),
            ));
        } else if let Err(error) = fs::remove_file(&job.destination) {
            return Err((
                job.top,
                format!("cannot remove '{}': {}", job.destination.display(), error),
            ));
        }
    }

    match fs::hard_link(first, &job.destination) {
        Ok(()) => Ok(job.top),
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
    fn fail(&mut self, top: usize, error: String) {
        self.failed_tops.insert(top);
        self.errors.push(error);
    }

    fn mark_skip(&mut self, top: usize, reason: &'static str) {
        self.skipped_tops.insert(top);
        self.skip_reasons.entry(top).or_insert(reason);
    }

    fn mark_declined(&mut self, top: usize) {
        self.declined_tops.insert(top);
        *self.declined_counts.entry(top).or_insert(0) += 1;
    }

    fn entry(
        &mut self,
        source: &Path,
        destination: &Path,
        top: usize,
        options: &Options,
    ) -> Result<(), String> {
        let meta = fs::symlink_metadata(source)
            .map_err(|error| format!("cannot stat '{}': {}", source.display(), error))?;

        if meta.is_symlink() {
            return self.file(source, destination, top, true, None, options);
        }
        if meta.is_file() {
            return self.file(source, destination, top, false, Some(&meta), options);
        }
        if !meta.is_dir() {
            return Err(format!(
                "cannot copy '{}': unsupported file type",
                source.display()
            ));
        }

        self.directory(source, destination, meta, top, options)
    }

    fn file(
        &mut self,
        source: &Path,
        destination: &Path,
        top: usize,
        symlink: bool,
        meta: Option<&Metadata>,
        options: &Options,
    ) -> Result<(), String> {
        if self.destinations.get(destination) == Some(&DestKind::Dir) {
            return Err(format!(
                "cannot overwrite directory '{}' with non-directory '{}'",
                destination.display(),
                source.display()
            ));
        }

        let destination_meta = fs::symlink_metadata(destination).ok();
        if let Some(destination_meta) = &destination_meta {
            if destination_meta.is_dir() {
                return Err(format!(
                    "cannot overwrite directory '{}' with non-directory '{}'",
                    destination.display(),
                    source.display()
                ));
            }
            let source_meta = fs::symlink_metadata(source)
                .map_err(|error| format!("cannot stat '{}': {}", source.display(), error))?;
            if source_meta.dev() == destination_meta.dev()
                && source_meta.ino() == destination_meta.ino()
            {
                return Err(format!(
                    "'{}' and '{}' are the same file",
                    source.display(),
                    destination.display()
                ));
            }
            if options.overwrite == Overwrite::NoClobber {
                self.mark_skip(top, "exists");
                return Ok(());
            }
            if options.update && update_says_skip(&source_meta, destination_meta) {
                self.mark_skip(top, "not newer");
                return Ok(());
            }
            if options.overwrite == Overwrite::Interactive && !confirm_overwrite(destination) {
                self.mark_declined(top);
                return Ok(());
            }
        } else {
            if self.destinations.get(destination) == Some(&DestKind::File)
                && options.overwrite == Overwrite::NoClobber
            {
                self.mark_skip(top, "exists");
                return Ok(());
            }
            if let Some(parent) = destination.parent()
                && !parent.as_os_str().is_empty()
                && !parent.is_dir()
            {
                return Err(format!(
                    "cannot copy '{}' to '{}': destination directory does not exist",
                    source.display(),
                    destination.display()
                ));
            }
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
        self.copied_tops.insert(top);
        Ok(())
    }

    fn directory(
        &mut self,
        source: &Path,
        destination: &Path,
        meta: Metadata,
        top: usize,
        options: &Options,
    ) -> Result<(), String> {
        match self.destinations.get(destination) {
            Some(DestKind::File) => {
                return Err(format!(
                    "cannot overwrite non-directory '{}' with directory '{}'",
                    destination.display(),
                    source.display()
                ));
            }
            Some(DestKind::Dir) | None => {}
        }

        let created = match fs::symlink_metadata(destination) {
            Ok(existing) => {
                if !existing.is_dir() {
                    return Err(format!(
                        "cannot overwrite non-directory '{}' with directory '{}'",
                        destination.display(),
                        source.display()
                    ));
                }
                if existing.dev() == meta.dev() && existing.ino() == meta.ino() {
                    return Err(format!(
                        "'{}' and '{}' are the same file",
                        source.display(),
                        destination.display()
                    ));
                }
                self.destinations
                    .insert(destination.to_path_buf(), DestKind::Dir);
                false
            }
            Err(_) => {
                if let Some(parent) = destination.parent()
                    && !parent.as_os_str().is_empty()
                    && !parent.is_dir()
                {
                    return Err(format!(
                        "cannot copy '{}' to '{}': destination directory does not exist",
                        source.display(),
                        destination.display()
                    ));
                }
                let mode = self.preserve_mode.then_some(meta.mode());
                let created = fsops::create_dir(destination, mode).map_err(|error| {
                    format!(
                        "cannot create directory '{}': {}",
                        destination.display(),
                        error
                    )
                })?;
                self.destinations
                    .insert(destination.to_path_buf(), DestKind::Dir);
                created
            }
        };

        if created {
            self.dirs.push(DirJob {
                source: source.to_path_buf(),
                destination: destination.to_path_buf(),
                meta,
                top,
            });
            self.copied_tops.insert(top);
        }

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
                    self.directory(&child_source, &child_destination, child_meta, top, options)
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
                    options,
                ) {
                    self.fail(top, error);
                }
            } else if file_type.is_symlink() {
                if let Err(error) =
                    self.file(&child_source, &child_destination, top, true, None, options)
                {
                    self.fail(top, error);
                }
            } else {
                self.fail(
                    top,
                    format!(
                        "cannot copy '{}': unsupported file type",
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
            recursive: false,
            backup: None,
            preserve: fmv_core::types::Preserve::all(),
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
        let path = std::env::temp_dir().join(format!("fcp_ops_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn copies_multiple_sources_into_directory() {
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
        assert_eq!(fs::read(destination.join("a")).unwrap(), b"1");
        assert_eq!(fs::read(destination.join("b")).unwrap(), b"2");
        assert!(first.exists());
        assert!(second.exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rejects_directory_without_recursive() {
        let dir = temp_dir("no_recursive");
        let source = dir.join("tree");
        fs::create_dir(&source).unwrap();
        fs::write(source.join("f"), b"x").unwrap();
        let destination = dir.join("dest");

        let options = options(vec![source.clone()], Some(destination.clone()));
        let (errors, stats) = execute(&options);
        assert!(
            errors
                .iter()
                .any(|error| error.contains("-r not specified"))
        );
        assert_eq!(stats.copied, 0);
        assert!(!destination.exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rejects_copying_directory_into_itself() {
        let dir = temp_dir("self");
        let source = dir.join("tree");
        fs::create_dir_all(source.join("nested")).unwrap();
        let item = CopyItem {
            source: source.clone(),
            destination: source.join("nested"),
        };
        let mut options = options(vec![source], None);
        options.recursive = true;
        let error = validate_item(&item, &options).unwrap_err();
        assert!(error.contains("into itself"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn dry_run_reports_without_changing_files() {
        let dir = temp_dir("dry");
        let source = dir.join("a");
        let destination = dir.join("b");
        fs::write(&source, b"payload").unwrap();
        let mut options = options(vec![source.clone()], Some(destination.clone()));
        options.dry_run = true;
        let (errors, stats) = execute(&options);
        assert!(errors.is_empty());
        assert_eq!(stats.copied, 1);
        assert!(!destination.exists());
        assert_eq!(fs::read(&source).unwrap(), b"payload");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn recursive_copy_merges_existing_destination_directory() {
        let dir = temp_dir("merge");
        let source = dir.join("tree");
        fs::create_dir_all(source.join("sub")).unwrap();
        fs::write(source.join("a"), b"a").unwrap();
        fs::write(source.join("sub/b"), b"b").unwrap();
        let destination = dir.join("dest");
        fs::create_dir(&destination).unwrap();
        fs::write(destination.join("keep"), b"keep").unwrap();

        let mut options = options(vec![source], Some(destination.clone()));
        options.recursive = true;
        options.no_target_dir = true;
        let (errors, _) = execute(&options);
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(fs::read(destination.join("a")).unwrap(), b"a");
        assert_eq!(fs::read(destination.join("sub/b")).unwrap(), b"b");
        assert_eq!(fs::read(destination.join("keep")).unwrap(), b"keep");
        fs::remove_dir_all(dir).unwrap();
    }
}
