#!/usr/bin/env bash
# Accuracy gate: scan every package in golden.json and compare the verdict with the hand-verified one.
#
#   engine/tests/golden/check.sh [golden.json] [work-dir]
#
# Run from the repository root after `cargo build --release` and the PHP tools install (see
# docs/ops/runbook.md). Environment: LEAPCHECK (binary, default engine/target/release/leapcheck),
# JOBS (parallel scans, default 4).
#
# Each entry: {slug, kind, version, target, expected, why} and optionally `current`: a verdict the
# engine is known to give today although `expected` is the correct one (a documented gap). An entry
# passes when the verdict equals `expected`, or equals `current` (reported as a known gap).
# Anything else fails the gate. A package that cannot be downloaded after 3 attempts also fails, with
# a separate message, because its verdict could not be checked.
#
# Exit codes: 0 pass, 1 verdict changed, 2 could not scan (download or engine error), 3 usage error.
set -euo pipefail

GOLDEN=${1:-engine/tests/golden/golden.json}
WORK=${2:-${RUNNER_TEMP:-/tmp}/golden}
BIN=${LEAPCHECK:-engine/target/release/leapcheck}
JOBS=${JOBS:-4}

[ -x "$BIN" ] || { echo "leapcheck binary not found at $BIN" >&2; exit 3; }
jq -e 'type == "array" and length > 0 and all(.[];
        (.slug | type == "string" and test("^[a-z0-9][a-z0-9-]{0,199}$"))
        and (.kind | IN("plugin", "theme"))
        and (.version | type == "string" and test("^[A-Za-z0-9._-]{1,50}$"))
        and (.target | type == "string" and test("^php:[0-9]+\\.[0-9]+$"))
        and (.expected | IN("compatible", "issues", "breaks", "unknown"))
        and ((.current // "compatible") | IN("compatible", "issues", "breaks", "unknown"))
        and (.why | type == "string"))' "$GOLDEN" > /dev/null \
  || { echo "$GOLDEN: invalid golden corpus (see the format in this script)" >&2; exit 3; }
dups=$(jq -r '.[] | "\(.kind)/\(.slug)@\(.version) \(.target)"' "$GOLDEN" | sort | uniq -d)
[ -z "$dups" ] || { echo "duplicate golden entries: $dups" >&2; exit 3; }

rm -rf "$WORK"; mkdir -p "$WORK/db" "$WORK/logs" "$WORK/out"

# One scan per entry, each with its own SQLite file so scans can run in parallel.
# Up to 3 attempts with backoff (20 s, 60 s) for network errors; a 404 or timeout is not retried.
scan_one() {
  local i=$1 slug kind version target t attempt rc log
  slug=$(jq -r ".[$i].slug" "$GOLDEN"); kind=$(jq -r ".[$i].kind" "$GOLDEN")
  version=$(jq -r ".[$i].version" "$GOLDEN"); target=$(jq -r ".[$i].target" "$GOLDEN"); t=${target#php:}
  log="$WORK/logs/$i.jsonl"
  for attempt in 1 2 3; do
    rc=0
    timeout 20m "$BIN" scan-wp --db "$WORK/db/$i.sqlite" --slug "$slug" --kind "$kind" --version "$version" \
      --target "$t" 2>>"$log" || rc=$?
    [ "$rc" -eq 0 ] && return 0
    [ "$rc" -eq 124 ] && break
    grep -q 'status code 404\|is not published on WordPress.org' "$log" && break
    [ "$attempt" -lt 3 ] && sleep $(( attempt == 1 ? 20 : 60 ))
  done
  echo "$rc" > "$WORK/logs/$i.failed"
  return 0
}
export -f scan_one
export GOLDEN WORK BIN

n=$(jq length "$GOLDEN")
echo "Scanning $n golden packages ($JOBS in parallel)"
seq 0 $((n - 1)) | xargs -P "$JOBS" -I{} bash -c 'scan_one {}'

for db in "$WORK"/db/*.sqlite; do
  [ -f "$db" ] && "$BIN" export --db "$db" --out "$WORK/out" > /dev/null 2>>"$WORK/logs/export.jsonl"
done

# Compare. results.tsv: status, kind/slug@version, target, expected, got.
: > "$WORK/results.tsv"
fail=0; infra=0; gaps=0
for i in $(seq 0 $((n - 1))); do
  read -r slug kind version target expected current < <(jq -r ".[$i] | [.slug, .kind, .version, .target, .expected, (.current // \"-\")] | @tsv" "$GOLDEN")
  f="$WORK/out/v1/wordpress-$kind/$slug/$version.json"
  if [ -f "$WORK/logs/$i.failed" ] || [ ! -f "$f" ]; then
    got="(not scanned)"; status=ERROR; infra=$((infra + 1))
    echo "::error::golden: could not scan $kind $slug $version: $(jq -r 'select(.level == "error") | .msg' "$WORK/logs/$i.jsonl" 2>/dev/null | tail -n 1 | head -c 300)"
  else
    got=$(jq -r --arg t "$target" '.targets[$t].verdict // "(missing)"' "$f")
    if [ "$got" = "$expected" ]; then
      status=PASS
      [ "$current" != "-" ] && echo "::notice::golden: $slug $version now gives the expected '$expected'; remove its \"current\" field"
    elif [ "$got" = "$current" ]; then
      status=KNOWN-GAP; gaps=$((gaps + 1))
    else
      status=FAIL; fail=$((fail + 1))
      echo "::error::golden: $kind $slug $version on $target: expected '$expected', got '$got'"
    fi
  fi
  printf '%s\t%s/%s@%s\t%s\t%s\t%s\n' "$status" "$kind" "$slug" "$version" "$target" "$expected" "$got" >> "$WORK/results.tsv"
done

summary() {
  echo "### Golden corpus: $((n - fail - infra)) of $n as expected ($gaps known gaps, $fail changed, $infra not scanned)"
  echo
  echo "| Result | Package | Target | Expected | Got |"
  echo "|---|---|---|---|---|"
  sort "$WORK/results.tsv" | awk -F'\t' '{ printf "| %s | %s | %s | %s | %s |\n", $1, $2, $3, $4, $5 }'
}
summary
[ -n "${GITHUB_STEP_SUMMARY:-}" ] && summary >> "$GITHUB_STEP_SUMMARY"

[ "$fail" -eq 0 ] || exit 1
[ "$infra" -eq 0 ] || exit 2
exit 0
