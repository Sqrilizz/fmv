# fmv-core

Shared copy, metadata, backup, and worker-pool engine for
[`fmv`](https://github.com/Sqrilizz/fmv) and
[`fcp`](https://github.com/Sqrilizz/fmv/tree/main/crates/fcp).

Modules:

- `copy` — parallel copy engine with `copy_file_range(2)`, `pread`/`pwrite`
  fallback, sparse-file support, atomic overwrites, and metadata application.
- `fsops` — `renameat2` wrappers, directory creation, ownership/mode/timestamp
  helpers, and umask defaults.
- `xattr` — extended attribute, POSIX ACL, and SELinux label copying.
- `backup` — GNU-compatible `simple`, `numbered`, and `existing` backup naming.
- `types` — shared option types (`Overwrite`, `BackupOptions`, `Preserve`) and
  parsers.

Linux only; no async runtime and no external dependencies beyond `libc`.

## License

MIT
