use std::collections::BTreeMap;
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
        let path = std::env::temp_dir().join(format!("fcp_diff_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self { path }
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

#[derive(Debug, PartialEq, Eq)]
struct Entry {
    path: String,
    kind: String,
    mode: u32,
    target: Option<String>,
    content: Option<Vec<u8>>,
}

#[derive(Debug, PartialEq, Eq)]
struct Snapshot {
    entries: Vec<Entry>,
    hardlink_groups: Vec<Vec<String>>,
}

fn snapshot(root: &Path) -> Snapshot {
    let mut entries = Vec::new();
    let mut links: BTreeMap<(u64, u64), Vec<String>> = BTreeMap::new();
    walk(root, root, &mut entries, &mut links);

    let mut hardlink_groups: Vec<Vec<String>> = links
        .into_values()
        .filter(|group| group.len() > 1)
        .collect();
    for group in &mut hardlink_groups {
        group.sort();
    }
    hardlink_groups.sort();

    Snapshot {
        entries,
        hardlink_groups,
    }
}

fn walk(
    root: &Path,
    dir: &Path,
    entries: &mut Vec<Entry>,
    links: &mut BTreeMap<(u64, u64), Vec<String>>,
) {
    let mut children: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap())
        .collect();
    children.sort_by_key(|entry| entry.file_name());

    for child in children {
        let path = child.path();
        let relative = path
            .strip_prefix(root)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        let meta = fs::symlink_metadata(&path).unwrap();
        let file_type = meta.file_type();
        let mode = meta.mode() & 0o7777;

        if file_type.is_dir() {
            entries.push(Entry {
                path: relative.clone(),
                kind: "dir".to_string(),
                mode,
                target: None,
                content: None,
            });
            walk(root, &path, entries, links);
        } else if file_type.is_symlink() {
            entries.push(Entry {
                path: relative,
                kind: "symlink".to_string(),
                mode,
                target: Some(fs::read_link(&path).unwrap().to_string_lossy().into_owned()),
                content: None,
            });
        } else if file_type.is_file() {
            if meta.nlink() > 1 {
                links
                    .entry((meta.dev(), meta.ino()))
                    .or_default()
                    .push(relative.clone());
            }
            entries.push(Entry {
                path: relative,
                kind: "file".to_string(),
                mode,
                target: None,
                content: Some(fs::read(&path).unwrap()),
            });
        } else {
            entries.push(Entry {
                path: relative,
                kind: "other".to_string(),
                mode,
                target: None,
                content: None,
            });
        }
    }
}

fn write_file(root: &Path, relative: &str, content: &[u8]) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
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

fn run_tool(tool: &str, args: &[String], cwd: &Path, input: Option<&[u8]>) -> Output {
    let mut command = Command::new(tool);
    command.args(args).current_dir(cwd);

    match input {
        Some(input) => {
            let mut child = command
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child.stdin.take().unwrap().write_all(input).unwrap();
            child.wait_with_output().unwrap()
        }
        None => command.output().unwrap(),
    }
}

fn fcp_binary() -> &'static str {
    env!("CARGO_BIN_EXE_fcp")
}

fn compare_same_fs(name: &str, prepare: impl Fn(&Path), args: &[&str], input: Option<&[u8]>) {
    let base = TestDir::new(name);
    let cp_root = base.dir("cp");
    let fcp_root = base.dir("fcp");
    prepare(&cp_root);
    prepare(&fcp_root);

    let args: Vec<String> = args.iter().map(|arg| (*arg).to_string()).collect();
    let cp_output = run_tool("cp", &args, &cp_root, input);
    let fcp_output = run_tool(fcp_binary(), &args, &fcp_root, input);

    assert_eq!(
        cp_output.status.code(),
        fcp_output.status.code(),
        "status mismatch for {name}: cp={cp_output:?} fcp={fcp_output:?}"
    );
    assert_eq!(
        snapshot(&cp_root),
        snapshot(&fcp_root),
        "tree mismatch for {name}"
    );
}

fn cross_device_target() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/fmv-cross-test")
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

fn compare_cross_device(
    name: &str,
    prepare: impl Fn(&Path),
    args: impl Fn(&Path, &Path) -> Vec<String>,
    input: Option<&[u8]>,
) {
    let base = TestDir::new(name);
    let target_root = cross_device_target();
    fs::create_dir_all(&target_root).unwrap();
    if !cross_device_available(&base.path, &target_root) {
        return;
    }

    let mut results = Vec::new();
    for tool in ["cp", fcp_binary()] {
        let tool_name = if tool == "cp" { "cp" } else { "fcp" };
        let source = base.dir(tool_name);
        prepare(&source);

        let destination =
            target_root.join(format!("diff_{name}_{tool_name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&destination);
        fs::create_dir_all(&destination).unwrap();

        let output = run_tool(tool, &args(&source, &destination), &source, input);
        results.push((
            output.status.code(),
            snapshot(&source),
            snapshot(&destination),
            output,
        ));
    }

    let (cp_status, cp_source, cp_destination, cp_output) = &results[0];
    let (fcp_status, fcp_source, fcp_destination, fcp_output) = &results[1];

    assert_eq!(
        cp_status, fcp_status,
        "status mismatch for {name}: cp={cp_output:?} fcp={fcp_output:?}"
    );
    assert_eq!(cp_source, fcp_source, "source mismatch for {name}");
    assert_eq!(
        cp_destination, fcp_destination,
        "destination mismatch for {name}"
    );

    for suffix in ["cp", "fcp"] {
        let _ = fs::remove_dir_all(
            target_root.join(format!("diff_{name}_{suffix}_{}", std::process::id())),
        );
    }
}

fn arg(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[test]
fn copy_file() {
    compare_same_fs(
        "copy_file",
        |root| write_file(root, "a", b"payload"),
        &["a", "b"],
        None,
    );
}

#[test]
fn overwrite_file() {
    compare_same_fs(
        "overwrite_file",
        |root| {
            write_file(root, "a", b"source");
            write_file(root, "b", b"destination");
        },
        &["a", "b"],
        None,
    );
}

#[test]
fn no_clobber() {
    compare_same_fs(
        "no_clobber",
        |root| {
            write_file(root, "a", b"source");
            write_file(root, "b", b"destination");
        },
        &["-n", "a", "b"],
        None,
    );
}

#[test]
fn update_older_source() {
    compare_same_fs(
        "update_older",
        |root| {
            write_file(root, "a", b"source");
            write_file(root, "b", b"destination");
            set_mtime(&root.join("a"), 1_600_000_000);
            set_mtime(&root.join("b"), 1_700_000_000);
        },
        &["-u", "a", "b"],
        None,
    );
}

#[test]
fn update_newer_source() {
    compare_same_fs(
        "update_newer",
        |root| {
            write_file(root, "a", b"source");
            write_file(root, "b", b"destination");
            set_mtime(&root.join("a"), 1_800_000_000);
            set_mtime(&root.join("b"), 1_700_000_000);
        },
        &["-u", "a", "b"],
        None,
    );
}

#[test]
fn interactive_decline() {
    compare_same_fs(
        "interactive_decline",
        |root| {
            write_file(root, "a", b"source");
            write_file(root, "b", b"destination");
        },
        &["-i", "a", "b"],
        Some(b"n\n"),
    );
}

#[test]
fn interactive_accept() {
    compare_same_fs(
        "interactive_accept",
        |root| {
            write_file(root, "a", b"source");
            write_file(root, "b", b"destination");
        },
        &["-i", "a", "b"],
        Some(b"y\n"),
    );
}

#[test]
fn multiple_sources_into_directory() {
    compare_same_fs(
        "multiple_into_dir",
        |root| {
            write_file(root, "a", b"a");
            write_file(root, "b", b"b");
            fs::create_dir(root.join("dest")).unwrap();
        },
        &["a", "b", "dest"],
        None,
    );
}

#[test]
fn target_directory_option() {
    compare_same_fs(
        "target_directory",
        |root| {
            write_file(root, "a", b"a");
            write_file(root, "b", b"b");
            fs::create_dir(root.join("dest")).unwrap();
        },
        &["-t", "dest", "a", "b"],
        None,
    );
}

#[test]
fn no_target_directory_option() {
    compare_same_fs(
        "no_target_directory",
        |root| {
            write_file(root, "src", b"source");
            write_file(root, "dest", b"destination");
        },
        &["-T", "src", "dest"],
        None,
    );
}

#[test]
fn copy_symlink_with_archive() {
    compare_same_fs(
        "copy_symlink",
        |root| {
            write_file(root, "target", b"payload");
            symlink("target", root.join("link")).unwrap();
        },
        &["-a", "link", "copied"],
        None,
    );
}

#[test]
fn directory_without_recursive() {
    compare_same_fs(
        "dir_without_recursive",
        |root| {
            write_file(root, "tree/file", b"payload");
        },
        &["tree", "dest"],
        None,
    );
}

#[test]
fn recursive_tree_archive() {
    compare_same_fs(
        "recursive_tree",
        |root| {
            write_file(root, "tree/a/one", b"1");
            write_file(root, "tree/b/two", b"22");
            fs::hard_link(root.join("tree/a/one"), root.join("tree/a/one_link")).unwrap();
            set_mtime(&root.join("tree/a/one"), 1_600_000_000);
            fs::set_permissions(root.join("tree/b/two"), fs::Permissions::from_mode(0o640))
                .unwrap();
            symlink("../a/one", root.join("tree/link")).unwrap();
        },
        &["-a", "tree", "dest"],
        None,
    );
}

#[test]
fn recursive_into_existing_directory() {
    compare_same_fs(
        "recursive_into_dir",
        |root| {
            write_file(root, "src/f", b"payload");
            fs::create_dir(root.join("dest")).unwrap();
            write_file(root, "dest/keep", b"keep");
        },
        &["-a", "src", "dest"],
        None,
    );
}

#[test]
fn recursive_merge_with_no_target_directory() {
    compare_same_fs(
        "recursive_merge",
        |root| {
            write_file(root, "src/f", b"new");
            write_file(root, "src/sub/g", b"nested");
            fs::create_dir(root.join("dest")).unwrap();
            write_file(root, "dest/keep", b"keep");
            write_file(root, "dest/f", b"old");
        },
        &["-a", "-T", "src", "dest"],
        None,
    );
}

#[test]
fn recursive_no_clobber_existing_destination() {
    compare_same_fs(
        "recursive_noclobber",
        |root| {
            write_file(root, "src/f", b"new");
            fs::create_dir(root.join("dest")).unwrap();
            write_file(root, "dest/src/f", b"old");
        },
        &["-an", "src", "dest"],
        None,
    );
}

#[test]
fn backup_simple_overwrite() {
    compare_same_fs(
        "backup_simple",
        |root| {
            write_file(root, "a", b"source");
            write_file(root, "b", b"destination");
            write_file(root, "b~", b"older backup");
        },
        &["-b", "a", "b"],
        None,
    );
}

#[test]
fn backup_numbered_overwrite() {
    compare_same_fs(
        "backup_numbered",
        |root| {
            write_file(root, "a", b"source");
            write_file(root, "b", b"destination");
            write_file(root, "b.~1~", b"first");
            write_file(root, "b.~3~", b"third");
        },
        &["--backup=numbered", "a", "b"],
        None,
    );
}

#[test]
fn backup_existing_mode_uses_numbered_when_present() {
    compare_same_fs(
        "backup_existing_numbered",
        |root| {
            write_file(root, "a", b"source");
            write_file(root, "b", b"destination");
            write_file(root, "b~", b"simple");
            write_file(root, "b.~2~", b"numbered");
        },
        &["-b", "a", "b"],
        None,
    );
}

#[test]
fn backup_custom_suffix() {
    compare_same_fs(
        "backup_suffix",
        |root| {
            write_file(root, "a", b"source");
            write_file(root, "b", b"destination");
        },
        &["-b", "-S", ".bak", "a", "b"],
        None,
    );
}

#[test]
fn backup_interactive_decline() {
    compare_same_fs(
        "backup_interactive_decline",
        |root| {
            write_file(root, "a", b"source");
            write_file(root, "b", b"destination");
        },
        &["-bi", "a", "b"],
        Some(b"n\n"),
    );
}

#[test]
fn backup_update_skip() {
    compare_same_fs(
        "backup_update_skip",
        |root| {
            write_file(root, "a", b"source");
            write_file(root, "b", b"destination");
            set_mtime(&root.join("a"), 1_600_000_000);
            set_mtime(&root.join("b"), 1_700_000_000);
        },
        &["-bu", "a", "b"],
        None,
    );
}

#[test]
fn backup_into_directory() {
    compare_same_fs(
        "backup_into_dir",
        |root| {
            write_file(root, "a", b"source");
            write_file(root, "dest/a", b"destination");
        },
        &["-b", "a", "dest"],
        None,
    );
}

#[test]
fn preserves_modes_with_archive() {
    compare_same_fs(
        "preserves_modes",
        |root| {
            write_file(root, "a", b"payload");
            fs::set_permissions(root.join("a"), fs::Permissions::from_mode(0o640)).unwrap();
        },
        &["-a", "a", "b"],
        None,
    );
}

#[test]
fn cross_device_file_copy() {
    compare_cross_device(
        "cross_file",
        |root| write_file(root, "a", b"payload"),
        |source, destination| vec![arg(&source.join("a")), arg(&destination.join("b"))],
        None,
    );
}

#[test]
fn cross_device_tree_with_links() {
    compare_cross_device(
        "cross_tree_links",
        |root| {
            write_file(root, "tree/a", b"payload");
            fs::hard_link(root.join("tree/a"), root.join("tree/b")).unwrap();
            symlink("a", root.join("tree/link")).unwrap();
        },
        |source, destination| {
            vec![
                "-a".to_string(),
                arg(&source.join("tree")),
                arg(&destination.join("tree")),
            ]
        },
        None,
    );
}

#[test]
fn cross_device_overwrite() {
    compare_cross_device(
        "cross_overwrite",
        |root| write_file(root, "a", b"source"),
        |source, destination| {
            let target = destination.join("b");
            fs::write(&target, b"destination").unwrap();
            vec![arg(&source.join("a")), arg(&target)]
        },
        None,
    );
}

#[test]
fn cross_device_no_clobber() {
    compare_cross_device(
        "cross_no_clobber",
        |root| write_file(root, "a", b"source"),
        |source, destination| {
            let target = destination.join("b");
            fs::write(&target, b"destination").unwrap();
            vec!["-n".to_string(), arg(&source.join("a")), arg(&target)]
        },
        None,
    );
}

#[test]
fn cross_device_update_older() {
    compare_cross_device(
        "cross_update",
        |root| {
            write_file(root, "a", b"source");
            set_mtime(&root.join("a"), 1_600_000_000);
        },
        |source, destination| {
            let target = destination.join("b");
            fs::write(&target, b"destination").unwrap();
            set_mtime(&target, 1_700_000_000);
            vec!["-u".to_string(), arg(&source.join("a")), arg(&target)]
        },
        None,
    );
}

#[test]
fn cross_device_interactive_decline() {
    compare_cross_device(
        "cross_interactive",
        |root| write_file(root, "a", b"source"),
        |source, destination| {
            let target = destination.join("b");
            fs::write(&target, b"destination").unwrap();
            vec!["-i".to_string(), arg(&source.join("a")), arg(&target)]
        },
        Some(b"n\n"),
    );
}

#[test]
fn recursive_backup_over_existing_tree() {
    compare_same_fs(
        "recursive_backup",
        |root| {
            write_file(root, "src/a", b"new");
            write_file(root, "src/sub/b", b"new nested");
            write_file(root, "dest/a", b"old");
            write_file(root, "dest/sub/b", b"old nested");
            write_file(root, "dest/keep", b"keep");
        },
        &["-a", "-T", "-b", "src", "dest"],
        None,
    );
}

#[test]
fn cross_device_backup() {
    compare_cross_device(
        "cross_backup",
        |root| write_file(root, "a", b"source"),
        |source, destination| {
            let target = destination.join("b");
            fs::write(&target, b"destination").unwrap();
            vec!["-b".to_string(), arg(&source.join("a")), arg(&target)]
        },
        None,
    );
}

#[test]
fn cross_device_numbered_backup() {
    compare_cross_device(
        "cross_backup_numbered",
        |root| write_file(root, "a", b"source"),
        |source, destination| {
            let target = destination.join("b");
            fs::write(&target, b"destination").unwrap();
            fs::write(destination.join("b.~1~"), b"first").unwrap();
            vec![
                "--backup=numbered".to_string(),
                arg(&source.join("a")),
                arg(&target),
            ]
        },
        None,
    );
}
