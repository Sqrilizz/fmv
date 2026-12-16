# fmv

[![CI](https://github.com/Sqrilizz/fmv/actions/workflows/ci.yml/badge.svg)](https://github.com/Sqrilizz/fmv/actions/workflows/ci.yml)

Fast, multi-threaded replacement for `mv` on Linux.

Benchmarked against GNU coreutils 9.12: about 2x faster on cross-filesystem
tree moves, with parity on same-filesystem renames.

## Workspace

This repository is a Cargo workspace with a shared engine:

- `fmv-rs` (`fmv`) — this fast multi-threaded mover.
- [`fcp-rs` (`fcp`)](crates/fcp/README.md) — fast multi-threaded recursive
  copier with the same JSON, backup, and attribute-preservation behavior.
- [`fmv-core`](crates/fmv-core/README.md) — shared copy, metadata, backup, and
  worker-pool engine.

Install `fcp` with `cargo install fcp-rs`, or build both locally with
`cargo build --workspace --release`.

## How it works

- Same-filesystem renames go straight to `renameat2(2)` with
  `RENAME_NOREPLACE`. An empty destination is never stat'ed, so bulk renames
  stay at the kernel's speed. If the destination exists, it is checked for a
  hard-link alias before being replaced. Directory renames are serialized
  because the kernel already serializes them per directory inode.
- Cross-filesystem moves are planned once and executed by a worker pool. Files
  are copied with `copy_file_range(2)`, falling back to `pread`/`pwrite` when
  the kernel or the filesystem refuses the range copy.
- A fresh destination is created directly. When overwriting an existing
  destination, the data is written to a temporary file in the same directory
  and renamed into place. Symlinks and hard links at the destination are
  replaced instead of being followed or truncated, and a failed overwrite
  leaves the previous file intact.
- A single large file is split into 1 MiB-aligned chunks and copied by several
  threads, which keeps the NVMe queue busy.
- The copy buffer is sized to the remaining bytes instead of allocating 1 MiB
  for every 4 KiB file.
- Mode, owner (when running as root), timestamps, extended attributes, POSIX
  ACLs, and SELinux labels (where the kernel permits setting them) are
  preserved. Symlinks are recreated as symlinks. Directories are created with
  their source mode and receive attributes after their contents are copied.
- Hard links inside a moved tree are recreated with `link(2)` after the first
  file is copied, instead of duplicating the data. Under `-n`, `-i`, or `-u`,
  hard-linked siblings are copied independently because the first destination
  may already exist or be skipped.
- `--backup` moves an existing destination aside before replacing it, using
  simple (`file~`), numbered (`file.~1~`), or GNU-compatible `existing` names.
- Sparse files keep their holes: the `pread`/`pwrite` fallback walks `SEEK_DATA`
  and `SEEK_HOLE` instead of materializing zero blocks.

## Installation

From crates.io:

```bash
cargo install fmv-rs
```

From source:

```bash
cargo install --path .
```

Prebuilt static and dynamically linked x86_64 Linux binaries are attached to
GitHub Releases:

```bash
curl -LO https://github.com/Sqrilizz/fmv/releases/latest/download/fmv-v0.4.1-x86_64-linux-musl.tar.gz
tar -xzf fmv-v0.4.1-x86_64-linux-musl.tar.gz
install -m 755 fmv-v0.4.1-x86_64-linux-musl/fmv ~/.local/bin/
```

Arch Linux:

```bash
paru -S fmv-rs
```

The packaging source lives in [`packaging/aur`](packaging/aur).

Shell completions:

```bash
fmv --generate-completions bash > ~/.local/share/bash-completion/completions/fmv
fmv --generate-completions zsh  > ~/.zfunc/_fmv
fmv --generate-completions fish > ~/.config/fish/completions/fmv.fish
```

A man page is installed by the AUR package and shipped in release tarballs as
`fmv.1`.

## Usage

```
fmv [OPTION]... SOURCE... DEST
fmv [OPTION]... -t DIRECTORY SOURCE...
```

```
-f, --force                 do not prompt before overwriting (default)
-i, --interactive           prompt before overwriting
-n, --no-clobber            do not overwrite an existing file
-u, --update                move only when SOURCE is newer than DEST
-b, --backup[=CONTROL]      back up each destination that would be overwritten
-S, --suffix=SUFFIX         override the usual backup suffix
    --preserve[=ATTR_LIST]  preserve attributes on cross-filesystem copies
-v, --verbose               explain what is being done
    --json                  emit machine-readable JSON events
    --dry-run               show what would happen without changing anything
-t, --target-directory=DIR  move all SOURCE arguments into DIR
-T, --no-target-directory   treat DEST as a normal file
-j, --threads=N             worker threads (default: available CPUs, max 8)
    --generate-completions=SHELL
                            print shell completions (bash, zsh, fish)
-h, --help                  display help
-V, --version               output version
```

Examples:

```bash
fmv build/*.o /tmp/objects/
fmv -j8 photo-*.jpg /mnt/archive/
fmv -nv old/ /backup/
fmv -t /tmp/objects build/*.o
fmv -b config.toml /etc/config.toml
```

### Backups

`-b` keeps the previous destination instead of discarding it. `-S` overrides
the suffix (default `~`), and `--backup=CONTROL` selects the naming scheme:

- `simple` / `never` — always append the suffix (`file~`).
- `numbered` / `t` — append the next free `.~N~` number (`file.~1~`).
- `existing` / `nil` — numbered if a numbered backup already exists, otherwise
  simple (the default).
- `none` / `off` — do not make backups.

`VERSION_CONTROL` supplies the control when `--backup` has no argument, and
`SIMPLE_BACKUP_SUFFIX` supplies the default suffix, matching GNU `mv`. As with
GNU `mv`, `--backup` cannot be combined with `-n`.

### Preserving attributes

Cross-filesystem copies preserve mode, ownership (when running as root),
timestamps, hard links, extended attributes, POSIX ACLs, and SELinux labels by
default. `--preserve=ATTR_LIST` narrows that list; valid attributes are `mode`,
`ownership`, `timestamps`, `links`, `xattr`, `context`, and `all`. Same-filesystem
renames always keep the original inode and its metadata. `--preserve` is an
`fmv` extension; GNU `mv` has no equivalent switch.

### JSON events and dry runs

`--json` writes one JSON object per line to stdout and never mixes in human
text. `--dry-run` validates the operands and reports the planned action without
touching the filesystem:

```bash
fmv --dry-run --json -n old/ /backup/
{"event":"would_skip","source":"old","destination":"/backup/old","reason":"exists"}
{"event":"summary","moved":0,"skipped":1,"failed":0,"dry_run":true}
```

Event types are `moved` / `would_move`, `skipped` / `would_skip`, `error`, and
`summary`. Move events include `source`, `destination`, and `mode` (`rename` or
`copy`). Skip reasons are `exists`, `not newer`, and `declined`. Dry-run reports
one event per operand; it does not recurse into directories.

## Benchmarks

Measured with `bench/bench.sh` (`hyperfine`, warm cache, 5 runs):

| Scenario | `mv` | `fmv` | Result |
|:---|---:|---:|:---|
| same-fs rename, 5000 files | 106.6 ms | 99.7 ms | 1.07x faster |
| cross-fs, 1000 x 4 KiB (tmpfs to btrfs) | 29.0 ms | 19.5 ms | 1.49x faster |
| cross-fs, one 256 MiB file | 91.1 ms | 83.0 ms | 1.10x faster |
| cross-fs tree, 100 dirs x 20 files | 48.3 ms | 26.4 ms | 1.83x faster |

Environment: 12-core Linux 7.3.6, source on tmpfs, destination on btrfs/NVMe.
Absolute numbers depend on the filesystem and page cache; reproduce them with:

```bash
cargo build --release
FMV=$PWD/target/release/fmv ./bench/bench.sh
```

### Stability checks

`scripts/stress.sh` moves a generated tree back and forth between two
filesystems under a low file-descriptor and virtual-memory limit, and checks for
leftover temporary files:

```bash
cargo build --release
FMV=$PWD/target/release/fmv FILES=2000 CYCLES=3 ./scripts/stress.sh
```

CI also runs a GNU `mv` differential suite and a nightly
AddressSanitizer/LeakSanitizer pass over a real cross-device tree move.

### Large-file stability

`bench/bench.sh` tops out at 256 MiB. For sustained throughput use
`bench/bench-large.sh`, which needs two real filesystems. For example, with
`/home` on btrfs/NVMe0 and `/mnt/data` on ext4/NVMe1:

```bash
sudo mkdir -p /mnt/data/fmv-large
sudo chown "$USER" /mnt/data/fmv-large

cargo build --release
FMV=$PWD/target/release/fmv SIZE_GB=10 RUNS=3 ./bench/bench-large.sh
```

The script alternates `mv` and `fmv` in both directions, so each tool performs
the same number of moves. It prints MiB/s for every run and min/mean/max/stdev
per tool, and verifies the payload checksum at the end. Useful switches:

- `MODE=tree TREE_FILES=1024` — move a ~10 GiB tree instead of one file.
- `TOOLS=mv` or `TOOLS=fmv` — run only one tool, useful for isolating a slowdown.
- `DROP_CACHES=1` — drop the page cache before each run (needs sudo).
- `SYNC_AFTER=1` — include writeback in the measured time (durable throughput).
- `PAUSE=60` — sleep between moves, for example to let an SSD cool down.
- `TEMP_DEV=/dev/nvme1` — log the drive temperature before and after each move.
- `RESULTS_FILE=/tmp/fmv-large-results.csv` — save the raw per-run numbers.
- `KEEP=1` — keep the generated payload instead of deleting it.

Use dedicated empty directories: the script deletes `payload.bin` and `tree`
inside `SRC_DIR`/`DST_DIR`. Note that `/home` here is btrfs with
`compress=zstd:1`, so source reads may be compressed; the destination is ext4.

On laptops and consumer NVMe drives, a 10 GiB sustained test can hit the
drive's thermal limit. Check `sudo smartctl -A /dev/nvmeX | grep -i temperature`
before blaming the mover; when `Critical Warning` is `0x02`, both `mv` and
`fmv` will slow down.

## Compatibility

Implemented: move/rename of files, directories, and symlinks; multiple sources;
`-t`, `-T`, `-i`, `-n`, `-u`, `-v`, `-j`; `-b`/`--backup`, `-S`/`--suffix`;
`--preserve`, `--json`, `--dry-run`; cross-device recursion; mode, timestamp,
extended attribute, and ACL preservation; hard links inside a moved tree.
Duplicate source names that target the same destination are applied in
command-line order, so the last source wins as with `mv`.

`-u` uses a strict timestamp comparison for non-directory sources: an equal
mtime is not enough to overwrite. Directories keep their normal `mv` semantics.
`-i` reads answers from stdin and a declined overwrite exits with status 1,
matching GNU `mv`.

Not implemented yet: `--exchange`, `--debug`, `--no-copy`,
`--strip-trailing-slashes`, `-Z`/`--context`, and `--update=UPDATE` modes other
than the default older check. Copies to a new destination are written directly
(like `mv`), so an interrupted copy can leave a partial file; overwrites of an
existing destination go through a temporary file and an atomic rename, so an
interrupted overwrite leaves the old destination untouched.

Exit status is 0 when every operand was moved and 1 otherwise.

## License

MIT
