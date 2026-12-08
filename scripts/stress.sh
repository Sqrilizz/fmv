#!/usr/bin/env bash
set -euo pipefail

FMV=${FMV:-}
FILES=${FILES:-2000}
CYCLES=${CYCLES:-3}
SRC=${SRC:-$HOME/.cache/fmv-stress/src}
DST=${DST:-${TMPDIR:-/tmp}/fmv-stress/dst}

if [[ -z "$FMV" ]] && command -v fmv >/dev/null 2>&1; then
  FMV=$(command -v fmv)
fi
if [[ -z "$FMV" ]]; then
  echo "error: set FMV to the fmv binary" >&2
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

# Keep the process honest: no unbounded memory or descriptor growth.
ulimit -n 256
if ! ulimit -v 262144 2>/dev/null; then
  echo "warning: could not lower the virtual memory limit" >&2
fi

current=$SRC
for ((cycle = 1; cycle <= CYCLES; cycle++)); do
  if [[ "$current" == "$SRC" ]]; then
    source=$SRC
    target=$DST
  else
    source=$DST
    target=$SRC
  fi

  "$FMV" "$source/tree" "$target/"
  current=$target

  actual_files=$(find "$current/tree" -type f | wc -l)
  if ((actual_files != expected_files)); then
    echo "error: expected $expected_files files, found $actual_files" >&2
    exit 1
  fi

  if find "$source" "$target" -name '.fmv-tmp-*' -print -quit | grep -q .; then
    echo "error: temporary files left behind" >&2
    exit 1
  fi

  echo "cycle $cycle/$CYCLES ok" >&2
done

echo "stress test passed: $CYCLES cycles, $FILES files, cross-device" >&2
