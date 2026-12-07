use std::fs::{self, File};
use std::io::Write;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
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
