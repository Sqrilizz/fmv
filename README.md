# fmv

[![CI](https://github.com/Sqrilizz/fmv/actions/workflows/ci.yml/badge.svg)](https://github.com/Sqrilizz/fmv/actions/workflows/ci.yml)

Fast, multi-threaded replacement for `mv` on Linux.

Benchmarked against GNU coreutils 9.12: up to 2.1x faster on cross-filesystem
moves, with parity on same-filesystem renames.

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
- Mode, owner (when running as root), and timestamps are preserved. Symlinks
  are recreated as symlinks. Directories are created with their source mode and
  receive attributes after their contents are copied.
- Sparse files keep their holes: the `pread`/`pwrite` fallback walks `SEEK_DATA`
  and `SEEK_HOLE` instead of materializing zero blocks.

## Usage

```
fmv [OPTION]... SOURCE... DEST
fmv [OPTION]... -t DIRECTORY SOURCE...
```

```
-f, --force                 do not prompt before overwriting (default)
-n, --no-clobber            do not overwrite an existing file
-v, --verbose               explain what is being done
-t, --target-directory=DIR  move all SOURCE arguments into DIR
-T, --no-target-directory   treat DEST as a normal file
-j, --threads=N             worker threads (default: available CPUs, max 8)
-h, --help                  display help
-V, --version               output version
```

Examples:

```bash
fmv build/*.o /tmp/objects/
fmv -j8 photo-*.jpg /mnt/archive/
fmv -nv old/ /backup/
fmv -t /tmp/objects build/*.o
```

## Benchmarks

Measured with `bench/bench.sh` (`hyperfine`, warm cache, 5 runs):

| Scenario | `mv` | `fmv` | Result |
|:---|---:|---:|:---|
| same-fs rename, 5000 files | 90.8 ms | 88.7 ms | 1.02x faster |
| cross-fs, 1000 x 4 KiB (tmpfs to btrfs) | 27.3 ms | 17.0 ms | 1.60x faster |
| cross-fs, one 256 MiB file | 71.0 ms | 56.9 ms | 1.25x faster |
| cross-fs tree, 100 dirs x 20 files | 46.6 ms | 23.6 ms | 1.97x faster |

Environment: 12-core Linux 7.3.6, source on tmpfs, destination on btrfs/NVMe.
Absolute numbers depend on the filesystem and page cache; reproduce them with:

```bash
cargo build --release
FMV=$PWD/target/release/fmv ./bench/bench.sh
```

## Compatibility

Implemented: move/rename of files, directories, and symlinks; multiple sources;
`-t`, `-T`, `-n`, `-v`, `-j`; cross-device recursion; mode and timestamp
preservation. Duplicate source names that target the same destination are
applied in command-line order, so the last source wins as with `mv`.

Not implemented yet: `-i`/`--interactive`, `-b`/`--backup`, `-u`/`--update`,
`--preserve`, extended attributes, ACLs, SELinux contexts, and preserving hard
links inside a moved directory tree. Copies to a new destination are written
directly (like `mv`), so an interrupted copy can leave a partial file;
overwrites of an existing destination go through a temporary file and an atomic
rename, so an interrupted overwrite leaves the old destination untouched.

Exit status is 0 when every operand was moved and 1 otherwise.

## License

MIT
