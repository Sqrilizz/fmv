#!/usr/bin/env bash
set -euo pipefail

MV=${MV:-mv}
FMV=${FMV:-}
RUNS=${RUNS:-5}
WARMUP=${WARMUP:-1}
SAME_FS_FILES=${SAME_FS_FILES:-5000}
SMALL_FILES=${SMALL_FILES:-1000}
SMALL_SIZE=${SMALL_SIZE:-4096}
LARGE_MB=${LARGE_MB:-256}
TREE_DIRS=${TREE_DIRS:-100}
TREE_FILES=${TREE_FILES:-20}

HOST_ROOT=${HOST_ROOT:-$HOME/.cache/fmvbench}
TMP_ROOT=${TMP_ROOT:-${TMPDIR:-/tmp}/fmvbench}

if [[ -z "${FMV}" ]] && command -v fmv >/dev/null 2>&1; then
  FMV=$(command -v fmv)
fi

for tool in hyperfine "$MV"; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    echo "error: '$tool' not found" >&2
    exit 1
  fi
done

rm -rf "$HOST_ROOT" "$TMP_ROOT"
mkdir -p "$HOST_ROOT" "$TMP_ROOT"
trap 'rm -rf "$HOST_ROOT" "$TMP_ROOT"' EXIT

run_compare() {
  local title=$1 prepare=$2 baseline=$3 candidate=$4
  echo
  echo "== $title =="
  if [[ -n "$candidate" ]]; then
    hyperfine --shell=bash --warmup "$WARMUP" --runs "$RUNS" --prepare "$prepare" \
      -n "mv" "$baseline" -n "fmv" "$candidate"
  else
    hyperfine --shell=bash --warmup "$WARMUP" --runs "$RUNS" --prepare "$prepare" \
      -n "mv" "$baseline"
  fi
}

SAME_SRC="$HOST_ROOT/same-src"
SAME_DST="$HOST_ROOT/same-dst"
SAME_PREP="rm -rf $SAME_SRC $SAME_DST; mkdir -p $SAME_SRC $SAME_DST; for ((i=0;i<$SAME_FS_FILES;i++)); do : > $SAME_SRC/f\$i.bin; done"
SAME_MV="$MV $SAME_SRC/*.bin $SAME_DST/"
SAME_FMV=""
if [[ -n "$FMV" ]]; then SAME_FMV="$FMV $SAME_SRC/*.bin $SAME_DST/"; fi
run_compare "same-fs rename, $SAME_FS_FILES empty files" "$SAME_PREP" "$SAME_MV" "$SAME_FMV"

X_SRC="$TMP_ROOT/x-src"
X_DST="$HOST_ROOT/x-dst"
X_PREP="rm -rf $X_SRC $X_DST; mkdir -p $X_SRC $X_DST; head -c $SMALL_SIZE /dev/urandom > $TMP_ROOT/one.bin; for ((i=0;i<$SMALL_FILES;i++)); do cp $TMP_ROOT/one.bin $X_SRC/f\$i.bin; done"
X_MV="$MV $X_SRC/*.bin $X_DST/"
X_FMV=""
if [[ -n "$FMV" ]]; then X_FMV="$FMV $X_SRC/*.bin $X_DST/"; fi
run_compare "cross-fs, $SMALL_FILES x $((SMALL_SIZE / 1024)) KiB (tmpfs -> $HOST_ROOT)" "$X_PREP" "$X_MV" "$X_FMV"

BIG_SRC="$TMP_ROOT/big.bin"
BIG_DST="$HOST_ROOT/big.bin"
BIG_PREP="rm -f $BIG_SRC $BIG_DST; dd if=/dev/zero of=$BIG_SRC bs=1M count=$LARGE_MB status=none"
BIG_MV="$MV $BIG_SRC $BIG_DST"
BIG_FMV=""
if [[ -n "$FMV" ]]; then BIG_FMV="$FMV $BIG_SRC $BIG_DST"; fi
run_compare "cross-fs, one ${LARGE_MB} MiB file (tmpfs -> $HOST_ROOT)" "$BIG_PREP" "$BIG_MV" "$BIG_FMV"

TREE_SRC="$TMP_ROOT/tree"
TREE_DST="$HOST_ROOT/tree"
TREE_PREP="rm -rf $TREE_SRC $TREE_DST; mkdir -p $TREE_SRC; head -c $SMALL_SIZE /dev/urandom > $TMP_ROOT/tree-one.bin; for ((d=0;d<$TREE_DIRS;d++)); do mkdir -p $TREE_SRC/d\$d; for ((f=0;f<$TREE_FILES;f++)); do cp $TMP_ROOT/tree-one.bin $TREE_SRC/d\$d/f\$f.bin; done; done"
TREE_MV="$MV $TREE_SRC $TREE_DST"
TREE_FMV=""
if [[ -n "$FMV" ]]; then TREE_FMV="$FMV $TREE_SRC $TREE_DST"; fi
run_compare "cross-fs tree, $TREE_DIRS dirs x $TREE_FILES files" "$TREE_PREP" "$TREE_MV" "$TREE_FMV"
