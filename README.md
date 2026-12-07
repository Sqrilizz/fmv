# fmv

Fast, multi-threaded replacement for `mv` on Linux.

Benchmarked against GNU coreutils 9.12: up to 2.1x faster on cross-filesystem
moves, with parity on same-filesystem renames.

## How it works

- Same-filesystem renames go straight to `rename(2)`. Nothing is stat'ed on the
  fast path, so bulk renames stay at the kernel's speed. Directory renames are
  serialized because the kernel already serializes them per directory inode.
- Cross-filesystem moves are planned once and executed by a worker pool. Files
  are copied with `copy_file_range(2)`, falling back to `pread`/`pwrite` when
  the kernel or the filesystem refuses the range copy.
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

Measured with `bench/bench.sh` (`hyperfine`, warm cache, 7 runs):

| Scenario | `mv` | `fmv` | Result |
|:---|---:|---:|:---|
| same-fs rename, 5000 files | 93.3 ms | 90.0 ms | 1.04x faster |
| cross-fs, 1000 x 4 KiB (tmpfs to btrfs) | 26.9 ms | 16.5 ms | 1.63x faster |
| cross-fs, one 256 MiB file | 74.2 ms | 57.8 ms | 1.28x faster |
| cross-fs tree, 100 dirs x 20 files | 44.5 ms | 21.1 ms | 2.11x faster |

Environment: 12-core Linux 7.3.6, source on tmpfs, destination on btrfs/NVMe.
Absolute numbers depend on the filesystem and page cache; reproduce them with:

```bash
cargo build --release
FMV=$PWD/target/release/fmv ./bench/bench.sh
```

## Compatibility

Implemented: move/rename of files, directories, and symlinks; multiple sources;
`-t`, `-T`, `-n`, `-v`, `-j`; cross-device recursion; mode and timestamp
preservation.

Not implemented yet: `-i`/`--interactive`, `-b`/`--backup`, `-u`/`--update`,
`--preserve`, extended attributes, ACLs, SELinux contexts, and preserving hard
links inside a moved directory tree. Cross-device copies write directly to the
destination name (like `mv`), so an interrupted copy can leave a partial file.

Exit status is 0 when every operand was moved and 1 otherwise.

## License

MIT
