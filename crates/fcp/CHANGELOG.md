# Changelog

All notable changes to `fcp` are documented here.

## [0.1.0] - 2026-12-16

### Added

- Initial release of `fcp`, a fast multi-threaded recursive copier for Linux
  built on the shared `fmv-core` engine.
- Recursive copies (`-r`/`-R`), archive mode (`-a`), and selective metadata
  preservation (`-p`/`--preserve[=ATTR_LIST]`).
- GNU-compatible backup naming (`-b`/`--backup`, `-S`/`--suffix`,
  `VERSION_CONTROL`, `SIMPLE_BACKUP_SUFFIX`).
- `-f`, `-i`, `-n`, `-u`, `-v`, `-t`, `-T`, `-j/--threads`, `--json`,
  `--dry-run`, shell completions, and a man page.
- Differential tests against GNU `cp` on same-filesystem and cross-filesystem
  copies, plus integration tests for JSON, backups, xattrs, ACLs, and
  hard-link control.
