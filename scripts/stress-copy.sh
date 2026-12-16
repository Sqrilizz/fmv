#!/usr/bin/env bash
set -euo pipefail

FCP=${FCP:-}
FILES=${FILES:-2000}
CYCLES=${CYCLES:-3}
SRC=${SRC:-$HOME/.cache/fcp-stress/src}
DST=${DST:-${TMPDIR:-/tmp}/fcp-stress/dst}

if [[ -z "$FCP" ]] && command -v fcp >/dev/null 2>&1; then
  FCP=$(command -v fcp)
fi
if [[ -z "$FCP" ]]; then
  echo "error: set FCP to the fcp binary" >&2
  exit 1
fi
if ((FILES < 1 || CYCLES < 1)); then
  echo "error: FILES and CYCLES must be positive" >&2
  exit 1
fi

mkdir -p "$SRC" "$DST"
src_dev=$(stat -c %d "$SRC")
dst_dev=$(stat -c %d "$DST")
if [[ "$src_dev" == "$dst_dev" ]]; then
  echo "error: '$SRC' and '$DST' must be on different filesystems" >&2
  echo "set SRC and DST to a cross-device pair" >&2
  exit 1
fi

cleanup() {
  rm -rf "$SRC/tree" "$DST/tree"
}
trap cleanup EXIT
cleanup

echo "creating $FILES files in $SRC/tree ..." >&2
mkdir -p "$SRC/tree"
for ((i = 0; i < FILES; i++)); do
  dir=$((i / 64))
  mkdir -p "$SRC/tree/d$dir"
  printf 'file-%s\n' "$i" >"$SRC/tree/d$dir/f$i"
done
ln "$SRC/tree/d0/f0" "$SRC/tree/d0/hard"
ln -s d0/f0 "$SRC/tree/link"

expected_files=$((FILES + 1))

ulimit -n 256
if ! ulimit -v 262144 2>/dev/null; then
  echo "warning: could not lower the virtual memory limit" >&2
fi

for ((cycle = 1; cycle <= CYCLES; cycle++)); do
  rm -rf "$DST/tree"
  "$FCP" -r "$SRC/tree" "$DST/tree"
  current=$DST

  actual_files=$(find "$current/tree" -type f | wc -l)
  if ((actual_files != expected_files)); then
    echo "error: expected $expected_files files, found $actual_files" >&2
    exit 1
  fi

  if [[ ! -L "$current/tree/link" ]]; then
    echo "error: symlink was not preserved" >&2
    exit 1
  fi

  first_inode=$(stat -c %i "$current/tree/d0/f0")
  hard_inode=$(stat -c %i "$current/tree/d0/hard")
  if [[ "$first_inode" != "$hard_inode" ]]; then
    echo "error: hard link was not preserved" >&2
    exit 1
  fi

  if find "$SRC" "$DST" -name '.fmv-tmp-*' -print -quit | grep -q .; then
    echo "error: temporary files left behind" >&2
    exit 1
  fi

  echo "cycle $cycle/$CYCLES ok" >&2
done

echo "stress test passed: $CYCLES cycles, $FILES files, cross-device" >&2
