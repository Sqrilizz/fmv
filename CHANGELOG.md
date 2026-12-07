# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and versions use
[Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.1.0] - 2026-12-07

### Added

- `fmv` with cross-filesystem moves, parallel copy workers, and a stat-free
  same-filesystem rename fast path.
- `-f`, `-n`, `-v`, `-t`, `-T`, and `-j/--threads` options.
- Recursive cross-device directory moves with mode and timestamp preservation.
- Symlink moves that preserve the link itself.
- `copy_file_range(2)` with `pread`/`pwrite` fallback and chunked parallel copy
  for large single files.
- `bench/bench.sh` to reproduce the numbers in the README.
