use std::fs::{self, File};
use std::io::Write;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, SystemTime};

struct TestDir {
    path: PathBuf,
}

impl TestDir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("fmv_test_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self { path }
    }

    fn file(&self, relative: &str, content: &[u8]) -> PathBuf {
        let path = self.path.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let mut file = File::create(&path).unwrap();
        file.write_all(content).unwrap();
        path
    }

    fn dir(&self, relative: &str) -> PathBuf {
        let path = self.path.join(relative);
        fs::create_dir_all(&path).unwrap();
        path
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn run(args: &[&str], cwd: &Path) -> Output {
    let binary = env!("CARGO_BIN_EXE_fmv");
    Command::new(binary)
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("failed to execute fmv")
}

fn run_with_input(args: &[&str], cwd: &Path, input: &[u8]) -> Output {
    let binary = env!("CARGO_BIN_EXE_fmv");
    let mut child = Command::new(binary)
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("failed to spawn fmv");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input)
        .or_else(|error| {
            if error.kind() == std::io::ErrorKind::BrokenPipe {
                Ok(())
            } else {
                Err(error)
            }
        })
        .expect("failed to write stdin");
    child.wait_with_output().expect("failed to wait for fmv")
}

fn set_mtime(path: &Path, seconds: u64) {
    let time = SystemTime::UNIX_EPOCH + Duration::from_secs(seconds);
    File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(time)
        .unwrap();
}

fn json_events(output: &Output) -> Vec<serde_json::Value> {
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| serde_json::from_str(line).expect("stdout line is not JSON"))
        .collect()
}

fn cross_device_target() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("target")
        .join("fmv-cross-test")
}

fn cross_device_available(source: &Path, target: &Path) -> bool {
    let required = std::env::var_os("FMV_REQUIRE_CROSS_DEVICE").is_some();
    let source_dev = fs::metadata(source).unwrap().dev();
    let target_dev = match fs::metadata(target) {
        Ok(meta) => meta.dev(),
        Err(error) => {
            assert!(
                !required,
                "cross-device target '{}' is unavailable: {error}",
                target.display()
            );
            return false;
        }
    };
    if source_dev == target_dev {
        assert!(
            !required,
            "cross-device tests need '{}' and '{}' on different filesystems",
            source.display(),
            target.display()
        );
        return false;
    }
    true
}

#[test]
fn moves_sources_into_directory() {
    let dir = TestDir::new("into_dir");
    let destination = dir.dir("dest");
    dir.file("a.txt", b"a");
    dir.file("b.txt", b"b");

    let output = run(&["a.txt", "b.txt", "dest"], &dir.path);
    assert!(output.status.success());
    assert_eq!(fs::read(destination.join("a.txt")).unwrap(), b"a");
    assert_eq!(fs::read(destination.join("b.txt")).unwrap(), b"b");
}

#[test]
fn json_reports_move_and_summary() {
    let dir = TestDir::new("json_move");
    dir.file("a.txt", b"a");

    let output = run(&["--json", "a.txt", "b.txt"], &dir.path);
    assert!(output.status.success(), "{output:?}");
    let events = json_events(&output);

    assert_eq!(events[0]["event"], "moved");
    assert_eq!(events[0]["source"], "a.txt");
    assert_eq!(events[0]["destination"], "b.txt");
    assert_eq!(events[0]["mode"], "rename");
    assert_eq!(events.last().unwrap()["event"], "summary");
    assert_eq!(events.last().unwrap()["moved"], 1);
    assert_eq!(events.last().unwrap()["failed"], 0);
}

#[test]
fn json_reports_skipped_destination() {
    let dir = TestDir::new("json_skip");
    dir.file("a.txt", b"source");
    dir.file("b.txt", b"destination");

    let output = run(&["--json", "-n", "a.txt", "b.txt"], &dir.path);
    assert!(output.status.success(), "{output:?}");
    let events = json_events(&output);

    assert_eq!(events[0]["event"], "skipped");
    assert_eq!(events.last().unwrap()["skipped"], 1);
    assert_eq!(fs::read(dir.path.join("a.txt")).unwrap(), b"source");
}

#[test]
fn dry_run_reports_without_changing_files() {
    let dir = TestDir::new("dry_run");
    dir.file("a.txt", b"a");

    let output = run(&["--json", "--dry-run", "a.txt", "b.txt"], &dir.path);
    assert!(output.status.success(), "{output:?}");
    let events = json_events(&output);

    assert_eq!(events[0]["event"], "would_move");
    assert_eq!(events[0]["mode"], "rename");
    assert_eq!(events.last().unwrap()["dry_run"], true);
    assert!(dir.path.join("a.txt").exists());
    assert!(!dir.path.join("b.txt").exists());
}

#[test]
fn dry_run_respects_no_clobber() {
    let dir = TestDir::new("dry_run_noclobber");
    dir.file("a.txt", b"source");
    dir.file("b.txt", b"destination");

    let output = run(&["--json", "--dry-run", "-n", "a.txt", "b.txt"], &dir.path);
    assert!(output.status.success(), "{output:?}");
    let events = json_events(&output);

    assert_eq!(events[0]["event"], "would_skip");
    assert_eq!(events.last().unwrap()["skipped"], 1);
    assert_eq!(fs::read(dir.path.join("a.txt")).unwrap(), b"source");
    assert_eq!(fs::read(dir.path.join("b.txt")).unwrap(), b"destination");
}

#[test]
fn dry_run_interactive_does_not_prompt() {
    let dir = TestDir::new("dry_run_interactive");
    dir.file("a.txt", b"a");

    let output = run(&["--dry-run", "-i", "a.txt", "b.txt"], &dir.path);
    assert!(output.status.success(), "{output:?}");
    assert!(String::from_utf8_lossy(&output.stdout).contains("would move"));
    assert!(output.stderr.is_empty());
    assert!(dir.path.join("a.txt").exists());
    assert!(!dir.path.join("b.txt").exists());
}

#[test]
fn no_clobber_keeps_existing_destination() {
    let dir = TestDir::new("no_clobber");
    dir.file("a.txt", b"source");
    dir.file("b.txt", b"destination");

    let output = run(&["-n", "a.txt", "b.txt"], &dir.path);
    assert!(output.status.success());
    assert_eq!(fs::read(dir.path.join("a.txt")).unwrap(), b"source");
    assert_eq!(fs::read(dir.path.join("b.txt")).unwrap(), b"destination");
}

#[test]
fn update_moves_only_newer_sources() {
    let dir = TestDir::new("update");
    let source = dir.file("a.txt", b"new");
    let destination = dir.file("b.txt", b"old");
    set_mtime(&source, 1_600_000_000);
    set_mtime(&destination, 1_700_000_000);

    let output = run(&["-u", "a.txt", "b.txt"], &dir.path);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(fs::read(&source).unwrap(), b"new");
    assert_eq!(fs::read(&destination).unwrap(), b"old");

    set_mtime(&source, 1_800_000_000);
    let output = run(&["-u", "a.txt", "b.txt"], &dir.path);
    assert!(output.status.success(), "{output:?}");
    assert!(!source.exists());
    assert_eq!(fs::read(&destination).unwrap(), b"new");

    let source = dir.file("c.txt", b"same");
    let destination = dir.file("d.txt", b"keep");
    set_mtime(&source, 1_700_000_000);
    set_mtime(&destination, 1_700_000_000);
    let output = run(&["-u", "c.txt", "d.txt"], &dir.path);
    assert!(output.status.success(), "{output:?}");
    assert_eq!(fs::read(&source).unwrap(), b"same");
    assert_eq!(fs::read(&destination).unwrap(), b"keep");
}

#[test]
fn interactive_declines_overwrite() {
    let dir = TestDir::new("interactive_no");
    dir.file("a.txt", b"source");
    dir.file("b.txt", b"destination");

    let output = run_with_input(&["--json", "-i", "a.txt", "b.txt"], &dir.path, b"n\n");
    assert!(!output.status.success(), "{output:?}");
    let events = json_events(&output);
    assert_eq!(events[0]["event"], "skipped");
    assert_eq!(events[0]["reason"], "declined");
    assert_eq!(events.last().unwrap()["declined"], 1);
    assert_eq!(fs::read(dir.path.join("a.txt")).unwrap(), b"source");
    assert_eq!(fs::read(dir.path.join("b.txt")).unwrap(), b"destination");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("overwrite 'b.txt'"), "{stderr}");
}

#[test]
fn interactive_accepts_overwrite() {
    let dir = TestDir::new("interactive_yes");
    dir.file("a.txt", b"source");
    dir.file("b.txt", b"destination");

    let output = run_with_input(&["-i", "a.txt", "b.txt"], &dir.path, b"y\n");
    assert!(output.status.success(), "{output:?}");
    assert!(!dir.path.join("a.txt").exists());
    assert_eq!(fs::read(dir.path.join("b.txt")).unwrap(), b"source");
}

#[test]
fn update_skips_without_prompting_interactive() {
    let dir = TestDir::new("update_interactive");
    let source = dir.file("a.txt", b"source");
    let destination = dir.file("b.txt", b"destination");
    set_mtime(&source, 1_600_000_000);
    set_mtime(&destination, 1_700_000_000);

    let output = run_with_input(&["-u", "-i", "a.txt", "b.txt"], &dir.path, b"y\n");
    assert!(output.status.success(), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    assert_eq!(fs::read(&source).unwrap(), b"source");
    assert_eq!(fs::read(&destination).unwrap(), b"destination");
}

#[test]
fn verbose_reports_renames() {
    let dir = TestDir::new("verbose");
    dir.file("a.txt", b"a");

    let output = run(&["-v", "a.txt", "b.txt"], &dir.path);
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("renamed 'a.txt' -> 'b.txt'"));
}

#[test]
fn rejects_identical_paths() {
    let dir = TestDir::new("same_path");
    dir.file("a.txt", b"a");

    let output = run(&["-T", "a.txt", "a.txt"], &dir.path);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("same file"));
    assert!(dir.path.join("a.txt").exists());
}

#[test]
fn rejects_moving_directory_into_itself() {
    let dir = TestDir::new("self_move");
    dir.dir("tree/nested");

    let output = run(&["tree", "tree/nested"], &dir.path);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("subdirectory of itself"));
}

#[test]
fn update_skips_newer_destination_across_devices() {
    let dir = TestDir::new("cross_update");
    let target_root = cross_device_target();
    fs::create_dir_all(&target_root).unwrap();
    if !cross_device_available(&dir.path, &target_root) {
        return;
    }

    let target = target_root.join(format!("update_{}", std::process::id()));
    let _ = fs::remove_file(&target);
    let source = dir.file("source.bin", b"source");
    fs::write(&target, b"destination").unwrap();
    set_mtime(&source, 1_600_000_000);
    set_mtime(&target, 1_700_000_000);

    let output = run(
        &["-u", source.to_str().unwrap(), target.to_str().unwrap()],
        &dir.path,
    );
    assert!(output.status.success(), "{output:?}");
    assert!(source.exists());
    assert_eq!(fs::read(&target).unwrap(), b"destination");

    fs::remove_file(target).unwrap();
}

#[test]
fn interactive_declines_cross_device_overwrite() {
    let dir = TestDir::new("cross_interactive");
    let target_root = cross_device_target();
    fs::create_dir_all(&target_root).unwrap();
    if !cross_device_available(&dir.path, &target_root) {
        return;
    }

    let target = target_root.join(format!("interactive_{}", std::process::id()));
    let _ = fs::remove_file(&target);
    let source = dir.file("source.bin", b"source");
    fs::write(&target, b"destination").unwrap();

    let output = run_with_input(
        &[
            "--json",
            "-i",
            source.to_str().unwrap(),
            target.to_str().unwrap(),
        ],
        &dir.path,
        b"n\n",
    );
    assert!(!output.status.success(), "{output:?}");
    let events = json_events(&output);
    assert_eq!(events[0]["event"], "skipped");
    assert_eq!(events[0]["reason"], "declined");
    assert_eq!(events.last().unwrap()["declined"], 1);
    assert!(source.exists());
    assert_eq!(fs::read(&target).unwrap(), b"destination");

    fs::remove_file(target).unwrap();
}

#[test]
fn dry_run_reports_copy_across_devices() {
    let dir = TestDir::new("cross_dry_run");
    let target_root = cross_device_target();
    fs::create_dir_all(&target_root).unwrap();
    if !cross_device_available(&dir.path, &target_root) {
        return;
    }

    let target = target_root.join(format!("dry_{}", std::process::id()));
    let _ = fs::remove_file(&target);
    let source = dir.file("source.bin", b"payload");

    let output = run(
        &[
            "--json",
            "--dry-run",
            source.to_str().unwrap(),
            target.to_str().unwrap(),
        ],
        &dir.path,
    );
    assert!(output.status.success(), "{output:?}");
    let events = json_events(&output);
    assert_eq!(events[0]["event"], "would_move");
    assert_eq!(events[0]["mode"], "copy");
    assert!(source.exists());
    assert!(!target.exists());
}

#[test]
fn json_reports_copy_across_devices() {
    let dir = TestDir::new("cross_json");
    let target_root = cross_device_target();
    fs::create_dir_all(&target_root).unwrap();
    if !cross_device_available(&dir.path, &target_root) {
        return;
    }

    let target = target_root.join(format!("json_{}", std::process::id()));
    let _ = fs::remove_file(&target);
    let source = dir.file("source.bin", b"payload");

    let output = run(
        &["--json", source.to_str().unwrap(), target.to_str().unwrap()],
        &dir.path,
    );
    assert!(output.status.success(), "{output:?}");
    let events = json_events(&output);
    assert_eq!(events[0]["event"], "moved");
    assert_eq!(events[0]["mode"], "copy");
    assert_eq!(events.last().unwrap()["moved"], 1);
    assert_eq!(fs::read(&target).unwrap(), b"payload");
    assert!(!source.exists());

    fs::remove_file(target).unwrap();
}

#[test]
fn preserves_mode_and_mtime_across_devices() {
    let dir = TestDir::new("cross_meta");
    let target_root = cross_device_target();
    fs::create_dir_all(&target_root).unwrap();
    if !cross_device_available(&dir.path, &target_root) {
        return;
    }
    let target = target_root.join(format!("meta_{}", std::process::id()));
    let _ = fs::remove_file(&target);

    let source = dir.file("source.bin", b"payload");
    fs::set_permissions(&source, fs::Permissions::from_mode(0o640)).unwrap();
    let old_time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    File::options()
        .write(true)
        .open(&source)
        .unwrap()
        .set_modified(old_time)
        .unwrap();

    let output = run(
        &[source.to_str().unwrap(), target.to_str().unwrap()],
        &dir.path,
    );
    assert!(output.status.success(), "{output:?}");
    let meta = fs::metadata(&target).unwrap();
    assert_eq!(meta.permissions().mode() & 0o7777, 0o640);
    assert_eq!(meta.mtime(), 1_600_000_000);
    assert!(!source.exists());
    fs::remove_file(target).unwrap();
}

#[test]
fn moves_directory_tree_across_devices() {
    let dir = TestDir::new("cross_tree");
    let target_root = cross_device_target();
    fs::create_dir_all(&target_root).unwrap();
    if !cross_device_available(&dir.path, &target_root) {
        return;
    }
    let target = target_root.join(format!("tree_{}", std::process::id()));
    let _ = fs::remove_dir_all(&target);

    dir.file("tree/a/one.bin", b"1");
    dir.file("tree/b/two.bin", b"22");
    symlink("../a/one.bin", dir.path.join("tree/link")).unwrap();

    let output = run(
        &[
            dir.path.join("tree").to_str().unwrap(),
            target.to_str().unwrap(),
        ],
        &dir.path,
    );
    assert!(output.status.success(), "{output:?}");
    assert_eq!(fs::read(target.join("a/one.bin")).unwrap(), b"1");
    assert_eq!(fs::read(target.join("b/two.bin")).unwrap(), b"22");
    assert_eq!(
        fs::read_link(target.join("link")).unwrap(),
        Path::new("../a/one.bin")
    );
    assert!(!dir.path.join("tree").exists());
    fs::remove_dir_all(target).unwrap();
}

#[test]
fn replaces_symlink_destination_across_devices() {
    let dir = TestDir::new("cross_symlink_dest");
    let target_root = cross_device_target();
    fs::create_dir_all(&target_root).unwrap();
    if !cross_device_available(&dir.path, &target_root) {
        return;
    }

    let id = std::process::id();
    let destination = target_root.join(format!("link_{id}.bin"));
    let victim = target_root.join(format!("link_{id}_victim.bin"));
    let _ = fs::remove_file(&destination);
    let _ = fs::remove_file(&victim);
    fs::write(&victim, b"victim").unwrap();
    symlink(victim.file_name().unwrap(), &destination).unwrap();

    let source = dir.file("source.bin", b"payload");
    let output = run(
        &[source.to_str().unwrap(), destination.to_str().unwrap()],
        &dir.path,
    );
    assert!(output.status.success(), "{output:?}");
    assert!(!fs::symlink_metadata(&destination).unwrap().is_symlink());
    assert_eq!(fs::read(&destination).unwrap(), b"payload");
    assert_eq!(fs::read(&victim).unwrap(), b"victim");

    fs::remove_file(destination).unwrap();
    fs::remove_file(victim).unwrap();
}

#[test]
fn replaces_hardlink_destination_across_devices() {
    let dir = TestDir::new("cross_hardlink_dest");
    let target_root = cross_device_target();
    fs::create_dir_all(&target_root).unwrap();
    if !cross_device_available(&dir.path, &target_root) {
        return;
    }

    let id = std::process::id();
    let destination = target_root.join(format!("hard_{id}.bin"));
    let other = target_root.join(format!("hard_{id}_other.bin"));
    let _ = fs::remove_file(&destination);
    let _ = fs::remove_file(&other);
    fs::write(&other, b"old").unwrap();
    fs::hard_link(&other, &destination).unwrap();

    let source = dir.file("source.bin", b"payload");
    let output = run(
        &[source.to_str().unwrap(), destination.to_str().unwrap()],
        &dir.path,
    );
    assert!(output.status.success(), "{output:?}");
    assert_eq!(fs::read(&destination).unwrap(), b"payload");
    assert_eq!(fs::read(&other).unwrap(), b"old");
    assert_ne!(
        fs::metadata(&destination).unwrap().ino(),
        fs::metadata(&other).unwrap().ino()
    );

    fs::remove_file(destination).unwrap();
    fs::remove_file(other).unwrap();
}

#[test]
fn last_source_wins_for_duplicate_basenames_across_devices() {
    let dir = TestDir::new("cross_duplicate");
    let target_root = cross_device_target();
    fs::create_dir_all(&target_root).unwrap();
    if !cross_device_available(&dir.path, &target_root) {
        return;
    }

    let destination = target_root.join(format!("dup_{}", std::process::id()));
    let _ = fs::remove_dir_all(&destination);
    fs::create_dir_all(&destination).unwrap();

    let first = dir.file("first/same.bin", b"first");
    let second = dir.file("second/same.bin", b"second");
    let output = run(
        &[
            first.to_str().unwrap(),
            second.to_str().unwrap(),
            destination.to_str().unwrap(),
        ],
        &dir.path,
    );
    assert!(output.status.success(), "{output:?}");
    assert_eq!(fs::read(destination.join("same.bin")).unwrap(), b"second");
    assert!(!first.exists());
    assert!(!second.exists());

    fs::remove_dir_all(destination).unwrap();
}

#[test]
fn refuses_duplicate_directory_destinations_across_devices() {
    let dir = TestDir::new("cross_duplicate_dirs");
    let target_root = cross_device_target();
    fs::create_dir_all(&target_root).unwrap();
    if !cross_device_available(&dir.path, &target_root) {
        return;
    }

    let destination = target_root.join(format!("dupdirs_{}", std::process::id()));
    let _ = fs::remove_dir_all(&destination);
    fs::create_dir_all(&destination).unwrap();

    let first = dir.dir("first/same");
    let second = dir.dir("second/same");
    dir.file("first/same/one.bin", b"1");
    dir.file("second/same/two.bin", b"2");

    let output = run(
        &[
            first.to_str().unwrap(),
            second.to_str().unwrap(),
            destination.to_str().unwrap(),
        ],
        &dir.path,
    );
    assert!(!output.status.success());
    assert_eq!(fs::read(destination.join("same/one.bin")).unwrap(), b"1");
    assert!(!first.exists());
    assert!(second.join("two.bin").exists());

    fs::remove_dir_all(destination).unwrap();
}

#[test]
fn file_then_directory_destination_conflict_across_devices() {
    let dir = TestDir::new("cross_file_then_dir");
    let target_root = cross_device_target();
    fs::create_dir_all(&target_root).unwrap();
    if !cross_device_available(&dir.path, &target_root) {
        return;
    }

    let destination = target_root.join(format!("type_file_{}", std::process::id()));
    let _ = fs::remove_dir_all(&destination);
    fs::create_dir_all(&destination).unwrap();

    let first = dir.file("first/same", b"file");
    let second = dir.dir("second/same");
    dir.file("second/same/child", b"child");

    let output = run(
        &[
            first.to_str().unwrap(),
            second.to_str().unwrap(),
            destination.to_str().unwrap(),
        ],
        &dir.path,
    );
    assert!(!output.status.success());
    assert_eq!(fs::read(destination.join("same")).unwrap(), b"file");
    assert!(!first.exists());
    assert!(second.join("child").exists());

    fs::remove_dir_all(destination).unwrap();
}

#[test]
fn directory_then_file_destination_conflict_across_devices() {
    let dir = TestDir::new("cross_dir_then_file");
    let target_root = cross_device_target();
    fs::create_dir_all(&target_root).unwrap();
    if !cross_device_available(&dir.path, &target_root) {
        return;
    }

    let destination = target_root.join(format!("type_dir_{}", std::process::id()));
    let _ = fs::remove_dir_all(&destination);
    fs::create_dir_all(&destination).unwrap();

    let first = dir.dir("first/same");
    dir.file("first/same/child", b"child");
    let second = dir.file("second/same", b"file");

    let output = run(
        &[
            first.to_str().unwrap(),
            second.to_str().unwrap(),
            destination.to_str().unwrap(),
        ],
        &dir.path,
    );
    assert!(!output.status.success());
    assert_eq!(fs::read(destination.join("same/child")).unwrap(), b"child");
    assert!(!first.exists());
    assert!(second.exists());

    fs::remove_dir_all(destination).unwrap();
}

#[test]
fn json_reports_single_skip_event_for_cross_device_no_clobber_and_update() {
    let dir = TestDir::new("cross_json_skip");
    let target_root = cross_device_target();
    fs::create_dir_all(&target_root).unwrap();
    if !cross_device_available(&dir.path, &target_root) {
        return;
    }
    let id = std::process::id();
    let target = target_root.join(format!("json_skip_{id}"));
    let _ = fs::remove_file(&target);
    fs::write(&target, b"destination").unwrap();
    let source = dir.file("source.bin", b"source");
    set_mtime(&source, 1_600_000_000);
    set_mtime(&target, 1_700_000_000);

    let output = run(
        &[
            "--json",
            "-n",
            source.to_str().unwrap(),
            target.to_str().unwrap(),
        ],
        &dir.path,
    );
    assert!(output.status.success(), "{output:?}");
    let events = json_events(&output);
    assert_eq!(events.len(), 2, "{events:?}");
    assert_eq!(events[0]["event"], "skipped");
    assert_eq!(events[1]["event"], "summary");
    assert_eq!(events[1]["moved"], 0);
    assert_eq!(events[1]["skipped"], 1);

    let output = run(
        &[
            "--json",
            "-u",
            source.to_str().unwrap(),
            target.to_str().unwrap(),
        ],
        &dir.path,
    );
    assert!(output.status.success(), "{output:?}");
    let events = json_events(&output);
    assert_eq!(events.len(), 2, "{events:?}");
    assert_eq!(events[0]["event"], "skipped");
    assert_eq!(events[0]["reason"], "not newer");
    assert_eq!(events[1]["moved"], 0);
    assert_eq!(events[1]["skipped"], 1);
    assert!(source.exists());
    assert_eq!(fs::read(&target).unwrap(), b"destination");
    fs::remove_file(target).unwrap();
}

#[test]
fn json_reports_single_declined_event_for_cross_device_interactive() {
    let dir = TestDir::new("cross_json_declined");
    let target_root = cross_device_target();
    fs::create_dir_all(&target_root).unwrap();
    if !cross_device_available(&dir.path, &target_root) {
        return;
    }
    let target = target_root.join(format!("json_declined_{}", std::process::id()));
    let _ = fs::remove_file(&target);
    fs::write(&target, b"destination").unwrap();
    let source = dir.file("source.bin", b"source");

    let output = run_with_input(
        &[
            "--json",
            "-i",
            source.to_str().unwrap(),
            target.to_str().unwrap(),
        ],
        &dir.path,
        b"n\n",
    );
    assert!(!output.status.success(), "{output:?}");
    let events = json_events(&output);
    assert_eq!(events.len(), 2, "{events:?}");
    assert_eq!(events[0]["event"], "skipped");
    assert_eq!(events[0]["reason"], "declined");
    assert_eq!(events[1]["moved"], 0);
    assert_eq!(events[1]["declined"], 1);
    assert_eq!(fs::read(&target).unwrap(), b"destination");
    fs::remove_file(target).unwrap();
}

#[test]
fn copies_into_read_only_directory_across_devices() {
    let dir = TestDir::new("cross_read_only");
    let target_root = cross_device_target();
    fs::create_dir_all(&target_root).unwrap();
    if !cross_device_available(&dir.path, &target_root) {
        return;
    }

    let source_tree = dir.dir("tree");
    dir.file("tree/sub/file.bin", b"hi");
    let source_sub = source_tree.join("sub");
    fs::set_permissions(&source_sub, fs::Permissions::from_mode(0o555)).unwrap();

    let target = target_root.join(format!("readonly_{}", std::process::id()));
    let _ = fs::remove_dir_all(&target);

    let _output = run(
        &[source_tree.to_str().unwrap(), target.to_str().unwrap()],
        &dir.path,
    );
    assert_eq!(fs::read(target.join("sub/file.bin")).unwrap(), b"hi");
    assert_eq!(
        fs::metadata(target.join("sub"))
            .unwrap()
            .permissions()
            .mode()
            & 0o7777,
        0o555
    );

    fs::set_permissions(&source_sub, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(target.join("sub"), fs::Permissions::from_mode(0o755)).unwrap();
    fs::remove_dir_all(target).unwrap();
    fs::remove_dir_all(source_tree).unwrap();
}

#[test]
fn preserves_hardlinks_inside_tree_across_devices() {
    let dir = TestDir::new("cross_hardlinks");
    let target_root = cross_device_target();
    fs::create_dir_all(&target_root).unwrap();
    if !cross_device_available(&dir.path, &target_root) {
        return;
    }

    let target = target_root.join(format!("links_{}", std::process::id()));
    let _ = fs::remove_dir_all(&target);
    let tree = dir.dir("tree");
    let first = dir.file("tree/a.bin", b"payload");
    fs::hard_link(&first, tree.join("b.bin")).unwrap();

    let output = run(
        &[tree.to_str().unwrap(), target.to_str().unwrap()],
        &dir.path,
    );
    assert!(output.status.success(), "{output:?}");

    let first_meta = fs::metadata(target.join("a.bin")).unwrap();
    let second_meta = fs::metadata(target.join("b.bin")).unwrap();
    assert_eq!(first_meta.ino(), second_meta.ino());
    assert_eq!(first_meta.nlink(), 2);
    assert_eq!(fs::read(target.join("a.bin")).unwrap(), b"payload");
    assert!(!tree.exists());

    fs::remove_dir_all(target).unwrap();
}

#[test]
fn preserve_option_can_disable_hardlink_preservation() {
    let dir = TestDir::new("cross_preserve_links");
    let target_root = cross_device_target();
    fs::create_dir_all(&target_root).unwrap();
    if !cross_device_available(&dir.path, &target_root) {
        return;
    }

    let target = target_root.join(format!("nolinks_{}", std::process::id()));
    let _ = fs::remove_dir_all(&target);
    let tree = dir.dir("tree");
    let first = dir.file("tree/a.bin", b"payload");
    fs::hard_link(&first, tree.join("b.bin")).unwrap();

    let output = run(
        &[
            "--preserve=mode,timestamps",
            tree.to_str().unwrap(),
            target.to_str().unwrap(),
        ],
        &dir.path,
    );
    assert!(output.status.success(), "{output:?}");
    let first_meta = fs::metadata(target.join("a.bin")).unwrap();
    let second_meta = fs::metadata(target.join("b.bin")).unwrap();
    assert_ne!(first_meta.ino(), second_meta.ino());
    assert_eq!(first_meta.nlink(), 1);
    assert_eq!(second_meta.nlink(), 1);
    assert_eq!(fs::read(target.join("a.bin")).unwrap(), b"payload");
    assert_eq!(fs::read(target.join("b.bin")).unwrap(), b"payload");
    assert!(!tree.exists());

    fs::remove_dir_all(target).unwrap();
}

#[test]
fn refuses_to_merge_non_empty_directories_across_devices() {
    let dir = TestDir::new("cross_merge");
    let target_root = cross_device_target();
    fs::create_dir_all(&target_root).unwrap();
    if !cross_device_available(&dir.path, &target_root) {
        return;
    }
    let target = target_root.join(format!("merge_{}", std::process::id()));
    let _ = fs::remove_dir_all(&target);
    fs::create_dir_all(&target).unwrap();
    fs::write(target.join("existing"), b"x").unwrap();

    dir.file("tree/new", b"y");

    let output = run(
        &[
            "-T",
            dir.path.join("tree").to_str().unwrap(),
            target.to_str().unwrap(),
        ],
        &dir.path,
    );
    assert!(!output.status.success());
    assert!(target.join("existing").exists());
    assert!(dir.path.join("tree/new").exists());
    fs::remove_dir_all(target).unwrap();
}

fn set_xattr(path: &Path, name: &str, value: &[u8]) {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let path = CString::new(path.as_os_str().as_bytes()).unwrap();
    let name = CString::new(name).unwrap();
    let result = unsafe {
        libc::setxattr(
            path.as_ptr(),
            name.as_ptr(),
            value.as_ptr().cast(),
            value.len(),
            0,
        )
    };
    assert_eq!(result, 0, "{}", std::io::Error::last_os_error());
}

fn get_xattr(path: &Path, name: &str) -> Option<Vec<u8>> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let path = CString::new(path.as_os_str().as_bytes()).unwrap();
    let name = CString::new(name).unwrap();
    let length = unsafe { libc::getxattr(path.as_ptr(), name.as_ptr(), std::ptr::null_mut(), 0) };
    if length < 0 {
        return None;
    }
    let mut value = vec![0u8; length as usize];
    if length > 0 {
        let got = unsafe {
            libc::getxattr(
                path.as_ptr(),
                name.as_ptr(),
                value.as_mut_ptr().cast(),
                value.len(),
            )
        };
        assert_eq!(got, length);
    }
    Some(value)
}

fn acl_blob() -> Vec<u8> {
    let mut blob = Vec::new();
    blob.extend_from_slice(&2u32.to_le_bytes());
    for (tag, perm, id) in [
        (0x01u16, 6u16, u32::MAX),
        (0x02, 4, 65534),
        (0x04, 4, u32::MAX),
        (0x10, 4, u32::MAX),
        (0x20, 4, u32::MAX),
    ] {
        blob.extend_from_slice(&tag.to_le_bytes());
        blob.extend_from_slice(&perm.to_le_bytes());
        blob.extend_from_slice(&id.to_le_bytes());
    }
    blob
}

#[test]
fn preserves_xattrs_and_acls_across_devices() {
    let dir = TestDir::new("cross_xattr");
    let target_root = cross_device_target();
    fs::create_dir_all(&target_root).unwrap();
    if !cross_device_available(&dir.path, &target_root) {
        return;
    }
    let id = std::process::id();
    let target = target_root.join(format!("xattr_{id}"));
    let _ = fs::remove_dir_all(&target);

    let source_tree = dir.dir("tree");
    let source_file = dir.file("tree/file.bin", b"payload");
    let acl = acl_blob();
    set_xattr(&source_file, "user.fmv_test", b"hello");
    set_xattr(&source_file, "system.posix_acl_access", &acl);
    set_xattr(&source_tree, "user.fmv_dir", b"directory");

    let output = run(
        &[source_tree.to_str().unwrap(), target.to_str().unwrap()],
        &dir.path,
    );
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        get_xattr(&target.join("file.bin"), "user.fmv_test"),
        Some(b"hello".to_vec())
    );
    assert_eq!(
        get_xattr(&target.join("file.bin"), "system.posix_acl_access"),
        Some(acl)
    );
    assert_eq!(
        get_xattr(&target, "user.fmv_dir"),
        Some(b"directory".to_vec())
    );
    assert_eq!(
        fs::metadata(target.join("file.bin")).unwrap().mode() & 0o7777,
        0o644
    );
    fs::remove_dir_all(target).unwrap();
}

#[test]
fn backup_honors_environment_and_dry_run_leaves_tree_alone() {
    let dir = TestDir::new("backup_env");
    dir.file("a.txt", b"source");
    dir.file("b.txt", b"destination");

    let output = Command::new(env!("CARGO_BIN_EXE_fmv"))
        .args(["--dry-run", "-b", "a.txt", "b.txt"])
        .current_dir(&dir.path)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert!(!dir.path.join("b.txt~").exists());
    assert_eq!(fs::read(dir.path.join("a.txt")).unwrap(), b"source");
    assert_eq!(fs::read(dir.path.join("b.txt")).unwrap(), b"destination");

    let output = Command::new(env!("CARGO_BIN_EXE_fmv"))
        .args(["-b", "a.txt", "b.txt"])
        .env("VERSION_CONTROL", "numbered")
        .current_dir(&dir.path)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(fs::read(dir.path.join("b.txt")).unwrap(), b"source");
    assert_eq!(
        fs::read(dir.path.join("b.txt.~1~")).unwrap(),
        b"destination"
    );

    dir.file("c.txt", b"new");
    dir.file("b.txt", b"older");
    let output = Command::new(env!("CARGO_BIN_EXE_fmv"))
        .args(["--backup=simple", "c.txt", "b.txt"])
        .env("SIMPLE_BACKUP_SUFFIX", ".old")
        .current_dir(&dir.path)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(fs::read(dir.path.join("b.txt.old")).unwrap(), b"older");
    assert_eq!(fs::read(dir.path.join("b.txt")).unwrap(), b"new");
}

#[test]
fn backup_rejects_no_clobber_combination() {
    let dir = TestDir::new("backup_noclobber");
    dir.file("a.txt", b"source");
    dir.file("b.txt", b"destination");

    let output = run(&["-b", "-n", "a.txt", "b.txt"], &dir.path);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("cannot combine"), "{stderr}");
    assert_eq!(fs::read(dir.path.join("a.txt")).unwrap(), b"source");
    assert_eq!(fs::read(dir.path.join("b.txt")).unwrap(), b"destination");
}

#[test]
fn preserve_option_can_select_attributes() {
    let dir = TestDir::new("cross_preserve");
    let target_root = cross_device_target();
    fs::create_dir_all(&target_root).unwrap();
    if !cross_device_available(&dir.path, &target_root) {
        return;
    }
    let id = std::process::id();
    let target = target_root.join(format!("preserve_{id}"));
    let _ = fs::remove_file(&target);

    let source = dir.file("source.bin", b"payload");
    fs::set_permissions(&source, fs::Permissions::from_mode(0o640)).unwrap();
    set_mtime(&source, 1_600_000_000);
    set_xattr(&source, "user.fmv_test", b"hello");

    let output = run(
        &[
            "--preserve=timestamps",
            source.to_str().unwrap(),
            target.to_str().unwrap(),
        ],
        &dir.path,
    );
    assert!(output.status.success(), "{output:?}");
    let meta = fs::metadata(&target).unwrap();
    assert_eq!(meta.mtime(), 1_600_000_000);
    assert_ne!(meta.permissions().mode() & 0o7777, 0o640);
    assert_eq!(get_xattr(&target, "user.fmv_test"), None);
    fs::remove_file(&target).unwrap();

    let source = dir.file("source2.bin", b"payload");
    fs::set_permissions(&source, fs::Permissions::from_mode(0o640)).unwrap();
    set_mtime(&source, 1_600_000_000);
    set_xattr(&source, "user.fmv_test", b"hello");
    let output = run(
        &[
            "--preserve=mode,xattr",
            source.to_str().unwrap(),
            target.to_str().unwrap(),
        ],
        &dir.path,
    );
    assert!(output.status.success(), "{output:?}");
    let meta = fs::metadata(&target).unwrap();
    assert_eq!(meta.permissions().mode() & 0o7777, 0o640);
    assert_ne!(meta.mtime(), 1_600_000_000);
    assert_eq!(get_xattr(&target, "user.fmv_test"), Some(b"hello".to_vec()));
    fs::remove_file(&target).unwrap();
}
