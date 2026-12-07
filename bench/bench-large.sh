#!/usr/bin/env bash
set -euo pipefail

MV=${MV:-mv}
FMV=${FMV:-}
TOOLS=${TOOLS:-mv,fmv}
TEMP_DEV=${TEMP_DEV:-}
SIZE_GB=${SIZE_GB:-10}
SIZE_MB=${SIZE_MB:-$((SIZE_GB * 1024))}
RUNS=${RUNS:-3}
MODE=${MODE:-file}
TREE_FILES=${TREE_FILES:-1024}
SRC_DIR=${SRC_DIR:-$HOME/.cache/fmv-large/src}
DST_DIR=${DST_DIR:-/mnt/data/fmv-large}
PAYLOAD=${PAYLOAD:-payload.bin}
TREE_NAME=${TREE_NAME:-tree}
VERIFY=${VERIFY:-1}
SYNC_BEFORE=${SYNC_BEFORE:-1}
SYNC_AFTER=${SYNC_AFTER:-0}
PAUSE=${PAUSE:-0}
DROP_CACHES=${DROP_CACHES:-0}
KEEP=${KEEP:-0}
RESULTS_FILE=${RESULTS_FILE:-}

if [[ -z "${FMV}" ]] && command -v fmv >/dev/null 2>&1; then
  FMV=$(command -v fmv)
fi
if [[ -z "${FMV}" ]]; then
  echo "error: set FMV to the fmv binary" >&2
  exit 1
fi

for tool in "$MV" "$FMV" dd sort; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    echo "error: '$tool' not found" >&2
    exit 1
  fi
done

case "$MODE" in
  file | tree) ;;
  *)
    echo "error: MODE must be 'file' or 'tree'" >&2
    exit 1
    ;;
esac

if ((SIZE_MB < 1)); then
  echo "error: SIZE_MB must be at least 1" >&2
  exit 1
fi
if ((RUNS < 1)); then
  echo "error: RUNS must be at least 1" >&2
  exit 1
fi
if ((PAUSE < 0)); then
  echo "error: PAUSE must be zero or greater" >&2
  exit 1
fi
if [[ "$MODE" == tree ]] && ((TREE_FILES < 1)); then
  echo "error: TREE_FILES must be at least 1 in tree mode" >&2
  exit 1
fi

if [[ "$MODE" == tree ]]; then
  tree_file_mb=$((SIZE_MB / TREE_FILES))
  if ((tree_file_mb < 1)); then
    tree_file_mb=1
  fi
  total_mb=$((tree_file_mb * TREE_FILES))
else
  total_mb=$SIZE_MB
fi
if [[ "$VERIFY" == 1 ]] && ! command -v xxhsum >/dev/null 2>&1; then
  echo "error: VERIFY=1 requires xxhsum" >&2
  exit 1
fi
if [[ "$DROP_CACHES" == 1 ]] && ! sudo -n true >/dev/null 2>&1; then
  echo "error: DROP_CACHES=1 requires passwordless sudo" >&2
  exit 1
fi
if [[ -n "$TEMP_DEV" ]]; then
  if ! command -v smartctl >/dev/null 2>&1; then
    echo "error: TEMP_DEV requires smartctl" >&2
    exit 1
  fi
  if ! sudo -n true >/dev/null 2>&1; then
    echo "error: TEMP_DEV requires passwordless sudo" >&2
    exit 1
  fi
fi

IFS=',' read -r -a tool_names <<<"$TOOLS"
if ((${#tool_names[@]} == 0)); then
  echo "error: TOOLS must contain at least one of mv,fmv" >&2
  exit 1
fi
for tool_name in "${tool_names[@]}"; do
  case "$tool_name" in
    mv | fmv) ;;
    *)
      echo "error: unknown tool '$tool_name' in TOOLS (use mv,fmv)" >&2
      exit 1
      ;;
  esac
done

mkdir -p "$SRC_DIR" "$DST_DIR" 2>/dev/null || {
  echo "error: cannot create '$SRC_DIR' or '$DST_DIR'" >&2
  echo "hint: for a root-owned mount run:" >&2
  echo "  sudo mkdir -p '$DST_DIR' && sudo chown \"\$USER\" '$DST_DIR'" >&2
  exit 1
}

src_dev=$(stat -c %d "$SRC_DIR")
dst_dev=$(stat -c %d "$DST_DIR")
if [[ "$src_dev" == "$dst_dev" ]]; then
  echo "error: '$SRC_DIR' and '$DST_DIR' are on the same filesystem" >&2
  echo "set SRC_DIR and DST_DIR to directories on different filesystems" >&2
  exit 1
fi

required_kb=$((total_mb * 1024 + 1024 * 1024))
for dir in "$SRC_DIR" "$DST_DIR"; do
  available_kb=$(df -Pk "$dir" | awk 'NR == 2 { print $4 }')
  if ((available_kb < required_kb)); then
    echo "error: '$dir' has ${available_kb} KiB free, need ${required_kb} KiB" >&2
    exit 1
  fi
done

results=$(mktemp "${TMPDIR:-/tmp}/fmv-large-results.XXXXXX")

cleanup() {
  rm -f "$results"
  if [[ "$KEEP" != 1 ]]; then
    rm -f "$SRC_DIR/$PAYLOAD" "$DST_DIR/$PAYLOAD"
    rm -rf "$SRC_DIR/$TREE_NAME" "$DST_DIR/$TREE_NAME"
  fi
}
trap cleanup EXIT

rm -f "$SRC_DIR/$PAYLOAD" "$DST_DIR/$PAYLOAD"
rm -rf "$SRC_DIR/$TREE_NAME" "$DST_DIR/$TREE_NAME"

total_bytes=0

create_file() {
  echo "creating ${total_mb} MiB payload in '$SRC_DIR/$PAYLOAD' ..." >&2
  dd if=/dev/urandom of="$SRC_DIR/$PAYLOAD" bs=1M count="$total_mb" status=none
  total_bytes=$((total_mb * 1024 * 1024))
}

create_tree() {
  total_bytes=$((total_mb * 1024 * 1024))

  echo "creating tree: ${TREE_FILES} files x ${tree_file_mb} MiB (~${total_mb} MiB) ..." >&2
  local template
  template=$(mktemp "${TMPDIR:-/tmp}/fmv-large-template.XXXXXX")
  dd if=/dev/urandom of="$template" bs=1M count="$tree_file_mb" status=none
  mkdir -p "$SRC_DIR/$TREE_NAME"

  local index dir
  for ((index = 0; index < TREE_FILES; index++)); do
    dir=$((index / 64))
    mkdir -p "$SRC_DIR/$TREE_NAME/d$dir"
    cp --reflink=never "$template" "$SRC_DIR/$TREE_NAME/d$dir/f$index.bin"
  done
  rm -f "$template"
}

hash_payload() {
  local path=$1
  if [[ "$MODE" == file ]]; then
    xxhsum "$path" | awk '{ print $1 }'
  else
    (
      cd "$path"
      find . -type f -print0 | sort -z | while IFS= read -r -d '' file; do
        printf '%s ' "${file#./}"
        xxhsum "$file" | awk '{ print $1 }'
      done
    ) | xxhsum | awk '{ print $1 }'
  fi
}

temperature() {
  if [[ -z "$TEMP_DEV" ]]; then
    return
  fi
  sudo -n smartctl -A "$TEMP_DEV" 2>/dev/null | awk '/^Temperature:/ { print $2; exit }' || true
}

if [[ "$MODE" == file ]]; then
  create_file
else
  create_tree
fi

initial_hash=""
if [[ "$VERIFY" == 1 ]]; then
  if [[ "$MODE" == file ]]; then
    initial_hash=$(hash_payload "$SRC_DIR/$PAYLOAD")
  else
    initial_hash=$(hash_payload "$SRC_DIR/$TREE_NAME")
  fi
  echo "initial checksum: $initial_hash" >&2
fi

echo
echo "== large move benchmark =="
echo "mode=${MODE} size=$((total_bytes / 1024 / 1024)) MiB runs=${RUNS} tools=${TOOLS} src='$SRC_DIR' dst='$DST_DIR'"
echo "drop_caches=${DROP_CACHES} sync_before=${SYNC_BEFORE} sync_after=${SYNC_AFTER} pause=${PAUSE}s temp_dev=${TEMP_DEV:-none} verify=${VERIFY}"
echo

current=$SRC_DIR

for ((run = 1; run <= RUNS; run++)); do
  for selected_tool in "${tool_names[@]}"; do
    if [[ "$selected_tool" == mv ]]; then
      tool=$MV
    else
      tool=$FMV
    fi
    for ((leg = 0; leg < 2; leg++)); do
      if [[ "$current" == "$SRC_DIR" ]]; then
        src=$SRC_DIR
        dst=$DST_DIR
        direction="src->dst"
      else
        src=$DST_DIR
        dst=$SRC_DIR
        direction="dst->src"
      fi

      if [[ "$MODE" == file ]]; then
        src_path="$src/$PAYLOAD"
        other_path="$dst/$PAYLOAD"
      else
        src_path="$src/$TREE_NAME"
        other_path="$dst/$TREE_NAME"
      fi

      if [[ ! -e "$src_path" ]]; then
        echo "error: payload is missing at '$src_path'" >&2
        exit 1
      fi
      if [[ -e "$other_path" ]]; then
        echo "error: destination already exists at '$other_path'" >&2
        exit 1
      fi

      if ((PAUSE > 0)); then
        sleep "$PAUSE"
      fi
      if [[ "$SYNC_BEFORE" == 1 ]]; then
        sync
      fi
      if [[ "$DROP_CACHES" == 1 ]]; then
        sync
        echo 3 | sudo tee /proc/sys/vm/drop_caches >/dev/null
      fi

      temp_before=""
      if [[ -n "$TEMP_DEV" ]]; then
        temp_before=$(temperature)
      fi

      start=$(date +%s%N)
      "$tool" "$src_path" "$dst/"
      if [[ "$SYNC_AFTER" == 1 ]]; then
        sync
      fi
      end=$(date +%s%N)
      elapsed=$((end - start))

      temp_after=""
      if [[ -n "$TEMP_DEV" ]]; then
        temp_after=$(temperature)
      fi

      seconds=$(awk -v ns="$elapsed" 'BEGIN { printf "%.3f", ns / 1000000000 }')
      mibps=$(awk -v bytes="$total_bytes" -v ns="$elapsed" \
        'BEGIN { printf "%.1f", (bytes / 1048576) / (ns / 1000000000) }')

      if [[ -n "$TEMP_DEV" ]]; then
        printf 'run %-2d %-5s %-8s %10s s %10s MiB/s  temp %s->%s C\n' \
          "$run" "$selected_tool" "$direction" "$seconds" "$mibps" "$temp_before" "$temp_after"
      else
        printf 'run %-2d %-5s %-8s %10s s %10s MiB/s\n' \
          "$run" "$selected_tool" "$direction" "$seconds" "$mibps"
      fi
      printf '%s,%s,%s,%s\n' "$selected_tool" "$direction" "$seconds" "$mibps" >>"$results"

      current=$dst
    done
  done
done

echo
echo "== summary =="
awk -F, '
  {
    count[$1]++
    sum[$1] += $4
    squares[$1] += $4 * $4
    if (!($1 in low) || $4 < low[$1]) low[$1] = $4
    if (!($1 in high) || $4 > high[$1]) high[$1] = $4
  }
  END {
    for (tool in count) {
      mean = sum[tool] / count[tool]
      variance = (squares[tool] / count[tool]) - (mean * mean)
      if (variance < 0) variance = 0
      printf "%-5s runs=%d min=%.1f mean=%.1f max=%.1f stdev=%.1f MiB/s\n",
        tool, count[tool], low[tool], mean, high[tool], sqrt(variance)
    }
  }
' "$results" | sort

if [[ -n "$RESULTS_FILE" ]]; then
  cp "$results" "$RESULTS_FILE"
  echo "raw results: $RESULTS_FILE"
fi

if [[ "$VERIFY" == 1 ]]; then
  if [[ "$MODE" == file ]]; then
    final_path="$current/$PAYLOAD"
  else
    final_path="$current/$TREE_NAME"
  fi
  final_hash=$(hash_payload "$final_path")
  if [[ "$final_hash" != "$initial_hash" ]]; then
    echo "error: checksum mismatch after moves" >&2
    echo "expected: $initial_hash" >&2
    echo "actual:   $final_hash" >&2
    exit 1
  fi
  echo "checksum: ok"
fi
