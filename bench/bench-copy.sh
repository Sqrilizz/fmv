#!/usr/bin/env bash
set -euo pipefail

CP=${CP:-cp}
FCP=${FCP:-}
RUNS=${RUNS:-5}
WARMUP=${WARMUP:-1}
SMALL_FILES=${SMALL_FILES:-1000}
SMALL_SIZE=${SMALL_SIZE:-4096}
LARGE_MB=${LARGE_MB:-256}
TREE_DIRS=${TREE_DIRS:-100}
TREE_FILES=${TREE_FILES:-20}

HOST_ROOT=${HOST_ROOT:-$HOME/.cache/fcpbench}
TMP_ROOT=${TMP_ROOT:-${TMPDIR:-/tmp}/fcpbench}

if [[ -z "${FCP}" ]] && command -v fcp >/dev/null 2>&1; then
  FCP=$(command -v fcp)
fi

for tool in hyperfine "$CP"; do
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
      -n "cp" "$baseline" -n "fcp" "$candidate"
  else
    hyperfine --shell=bash --warmup "$WARMUP" --runs "$RUNS" --prepare "$prepare" \
      -n "cp" "$baseline"
  fi
}

X_SRC="$TMP_ROOT/x-src"
X_DST="$HOST_ROOT/x-dst"
X_PREP="rm -rf $X_SRC $X_DST; mkdir -p $X_SRC $X_DST; head -c $SMALL_SIZE /dev/urandom > $TMP_ROOT/one.bin; for ((i=0;i<$SMALL_FILES;i++)); do cp $TMP_ROOT/one.bin $X_SRC/f\$i.bin; done"
X_CP="$CP $X_SRC/*.bin $X_DST/"
X_FCP=""
if [[ -n "$FCP" ]]; then X_FCP="$FCP $X_SRC/*.bin $X_DST/"; fi
run_compare "cross-fs, $SMALL_FILES x $((SMALL_SIZE / 1024)) KiB (tmpfs -> $HOST_ROOT)" "$X_PREP" "$X_CP" "$X_FCP"

BIG_SRC="$TMP_ROOT/big.bin"
BIG_DST="$HOST_ROOT/big.bin"
BIG_PREP="rm -f $BIG_SRC $BIG_DST; dd if=/dev/zero of=$BIG_SRC bs=1M count=$LARGE_MB status=none"
BIG_CP="$CP $BIG_SRC $BIG_DST"
BIG_FCP=""
if [[ -n "$FCP" ]]; then BIG_FCP="$FCP $BIG_SRC $BIG_DST"; fi
run_compare "cross-fs, one ${LARGE_MB} MiB file (tmpfs -> $HOST_ROOT)" "$BIG_PREP" "$BIG_CP" "$BIG_FCP"

TREE_SRC="$TMP_ROOT/tree"
TREE_DST="$HOST_ROOT/tree"
TREE_PREP="rm -rf $TREE_SRC $TREE_DST; mkdir -p $TREE_SRC; head -c $SMALL_SIZE /dev/urandom > $TMP_ROOT/tree-one.bin; for ((d=0;d<$TREE_DIRS;d++)); do mkdir -p $TREE_SRC/d\$d; for ((f=0;f<$TREE_FILES;f++)); do cp $TMP_ROOT/tree-one.bin $TREE_SRC/d\$d/f\$f.bin; done; done"
TREE_CP="$CP -a $TREE_SRC $TREE_DST"
TREE_FCP=""
if [[ -n "$FCP" ]]; then TREE_FCP="$FCP -a $TREE_SRC $TREE_DST"; fi
run_compare "cross-fs tree, $TREE_DIRS dirs x $TREE_FILES files (archive mode)" "$TREE_PREP" "$TREE_CP" "$TREE_FCP"

SAME_SRC="$TMP_ROOT/same-src"
SAME_DST="$TMP_ROOT/same-dst"
SAME_PREP="rm -rf $SAME_SRC $SAME_DST; mkdir -p $SAME_SRC; head -c $SMALL_SIZE /dev/urandom > $TMP_ROOT/same-one.bin; for ((d=0;d<$TREE_DIRS;d++)); do mkdir -p $SAME_SRC/d\$d; for ((f=0;f<$TREE_FILES;f++)); do cp $TMP_ROOT/same-one.bin $SAME_SRC/d\$d/f\$f.bin; done; done"
SAME_CP="$CP -a $SAME_SRC $SAME_DST"
SAME_FCP=""
if [[ -n "$FCP" ]]; then SAME_FCP="$FCP -a $SAME_SRC $SAME_DST"; fi
run_compare "same-fs tree, $TREE_DIRS dirs x $TREE_FILES files (archive mode)" "$SAME_PREP" "$SAME_CP" "$SAME_FCP"
