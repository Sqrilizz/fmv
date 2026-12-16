# fcp

Fast, multi-threaded file copier for Linux.

`fcp` shares its copy, metadata, backup, and worker-pool engine with
[`fmv`](https://github.com/Sqrilizz/fmv) through the `fmv-core` crate. It
parallelizes independent files and splits large files into chunks across
cores.

## Installation

From crates.io:

```bash
cargo install fcp-rs
```

From source:

```bash
cargo install --path crates/fcp
```

Arch Linux:

```bash
paru -S fcp-rs
```

## Usage

```
fcp [OPTION]... SOURCE... DEST
fcp [OPTION]... -t DIRECTORY SOURCE...
```

```
-r, -R, --recursive         copy directories recursively
-a, --archive               same as -r --preserve=all
-f, --force                 do not prompt before overwriting (default)
-i, --interactive           prompt before overwriting
-n, --no-clobber            do not overwrite an existing file
-u, --update                copy only when SOURCE is newer than DEST
-p, --preserve[=ATTR_LIST]  preserve attributes (default: all)
-b, --backup[=CONTROL]      back up each destination that would be overwritten
-S, --suffix=SUFFIX         override the usual backup suffix
-v, --verbose               explain what is being done
    --json                  emit machine-readable JSON events
    --dry-run               show what would happen without changing anything
-t, --target-directory=DIR  copy all SOURCE arguments into DIR
-T, --no-target-directory   treat DEST as a normal file
-j, --threads=N             worker threads (default: available CPUs, max 8)
    --generate-completions=SHELL
                            print shell completions (bash, zsh, fish)
-h, --help                  display help
-V, --version               output version
```

Examples:

```bash
fcp -j8 photo-*.jpg /mnt/archive/
fcp -a project/ /mnt/backup/
fcp -rn build/ /tmp/latest/
fcp -b config.toml /etc/config.toml
fcp --json -t /tmp/objects build/*.o
```

## How it works

- Independent files are copied by a worker pool. A single large file is split
  into 1 MiB-aligned chunks so several threads keep the NVMe queue busy.
- Data is copied with `copy_file_range(2)`, falling back to `pread`/`pwrite`
  when the kernel or filesystem refuses the range copy. Sparse files keep
  their holes via `SEEK_DATA`/`SEEK_HOLE`.
- A fresh destination is written directly. Overwriting an existing destination
  goes through a temporary file in the destination directory and an atomic
  rename, so a failed overwrite leaves the previous file intact. A destination
  symlink or hard link is replaced rather than written through.
- Metadata is preserved by default: mode, owner (when running as root),
  timestamps, extended attributes, POSIX ACLs, and SELinux labels where
  permitted. `--preserve=ATTR_LIST` narrows the list; valid attributes are
  `mode`, `ownership`, `timestamps`, `links`, `xattr`, `context`, and `all`.
  `-p` and `-a` select all attributes.
- Hard links inside a copied tree are recreated with `link(2)` when links are
  preserved and no skip/interactive/update mode is active.
- Symlinks are recreated as symlinks.
- `--backup` moves an existing destination aside before replacing it, with
  GNU-compatible `simple`, `numbered`, `existing`, and `none` controls.
  `VERSION_CONTROL` and `SIMPLE_BACKUP_SUFFIX` are honored; `--backup` cannot be
  combined with `-n`.

## JSON events and dry runs

`--json` writes one JSON object per line to stdout and never mixes in human
text. Events are emitted per top-level operand:

```json
{"event":"copied","source":"a.txt","destination":"b.txt"}
{"event":"summary","copied":1,"skipped":0,"declined":0,"failed":0,"dry_run":false}
```

Event types are `copied` / `would_copy`, `skipped` / `would_skip`, `error`, and
`summary`. Skip reasons are `exists`, `not newer`, and `declined`. `--dry-run`
validates operands and reports the planned action for each operand without
recursing into directories or modifying the filesystem.

## Benchmarks

Measured with `bench/bench-copy.sh` (`hyperfine`, warm cache, 5 runs, release
build) against GNU coreutils `cp` 9.12:

| Scenario | `cp` | `fcp` | Result |
|:---|---:|---:|:---|
| cross-fs, 1000 x 4 KiB (tmpfs to btrfs) | 20.8 ms | 17.5 ms | 1.19x faster |
| cross-fs, one 256 MiB file | 52.7 ms | 45.7 ms | 1.15x faster |
| cross-fs tree, 100 dirs x 20 files (`-a`) | 39.0 ms | 25.9 ms | 1.51x faster |
| same-fs tree, 100 dirs x 20 files (`-a`) | 14.0 ms | 10.8 ms | 1.30x faster |

Environment: 12-core Linux 7.3.6, source on tmpfs, destination on btrfs/NVMe.
Absolute numbers depend on the filesystem and page cache; reproduce them with:

```bash
cargo build --workspace --release
FCP=$PWD/target/release/fcp ./bench/bench-copy.sh
```

### Stability checks

`scripts/stress-copy.sh` repeatedly copies a generated tree across filesystems
under low file-descriptor and virtual-memory limits, checking file counts,
preserved hard links and symlinks, and leftover temporary files:

```bash
cargo build --workspace --release
FCP=$PWD/target/release/fcp FILES=2000 CYCLES=3 ./scripts/stress-copy.sh
```

CI runs the copy and move stress loops, GNU differential suites, and a nightly
AddressSanitizer/LeakSanitizer pass over real cross-device operations.

## Compatibility

Implemented: copy of files, directories (`-r`/`-R`), and symlinks; multiple
sources; recursive copy with merge into existing destination directories;
`-t`, `-T`, `-i`, `-n`, `-u`, `-v`, `-j`; `-p`, `-a`, `--preserve`;
`-b`/`--backup`, `-S`/`--suffix`; `--json`, `--dry-run`; mode, ownership,
timestamp, extended attribute, ACL, and hard-link preservation.

Differences from GNU `cp` by design:

- Metadata is preserved by default; GNU `cp` requires `-p`/`-a`.
- Overwrites replace the destination atomically instead of truncating it in
  place, so hard links to the previous destination keep the old contents.
- Symbolic links are always copied as symlinks.

Not implemented yet: `-L`/`-H` symlink dereferencing, `--reflink`, `--sparse`,
`--remove-destination`, `--parents`, `--link`, `--symbolic-link`,
`--strip-trailing-slashes`, and special-file (FIFO/device) copying.

## License

MIT
