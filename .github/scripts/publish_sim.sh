#!/usr/bin/env bash
# Local simulation of the nightly scan's "Merge and publish" job (.github/workflows/scan.yml, job `publish`).
#
# The job's `run:` blocks are read from the workflow file itself and executed in order with the same
# shell (bash -eo pipefail), the same job and step env vars and the GitHub runner files (GITHUB_ENV,
# GITHUB_OUTPUT, RUNNER_TEMP). Only the `uses:` steps are emulated (binary, plan, shard and stats
# artifacts) and the final push is skipped (it is replaced by a push to a local bare repository).
#
# Usage:
#   publish_sim.sh                 offline: three nights from built-in fixtures, scanned with `leapcheck scan-dir`
#                                  (night 1 full from an empty site, night 2 incremental on top of it, night 3 a drop the guards must stop)
#   publish_sim.sh --prev DIR --shards DIR --stats DIR --plan DIR [--mode incremental|full] [--py-mode ...]
#                                  one night on top of DIR/v1 (e.g. `git archive origin/site v1`) with shard
#                                  artifacts laid out like download-artifact writes them
#
# Env: LEAPCHECK_BIN (default engine/target/release/leapcheck), WORKFLOW (default .github/workflows/scan.yml),
#      KEEP=1 keeps the work directory. Requires bash, git, jq, zip, and python3 with PyYAML or yq; the offline
#      fixtures need the PHP tools (tools/php, composer install) like scan-dir does.
set -euo pipefail

repo="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
bin="$(realpath "${LEAPCHECK_BIN:-$repo/engine/target/release/leapcheck}")"
workflow="$(realpath "${WORKFLOW:-$repo/.github/workflows/scan.yml}")"
[ -x "$bin" ] || { echo "error: $bin not built (cargo build --release --locked)" >&2; exit 1; }
for c in git jq zip; do command -v "$c" > /dev/null || { echo "error: $c is required" >&2; exit 1; }; done

work="$(mktemp -d "${TMPDIR:-/tmp}/publish-sim.XXXXXX")"
[ "${KEEP:-0}" = 1 ] && echo "work dir: $work" || trap 'rm -rf "$work"' EXIT

# The workflow as JSON (PyYAML, else mikefarah yq, which GitHub-hosted Ubuntu runners preinstall), then the
# publish job's env and run steps: {env: {...}, steps: [{name, id, run, env}]}.
wf_json="$work/workflow.json"
python3 -I -c 'import json, sys, yaml; json.dump(yaml.safe_load(open(sys.argv[1])), sys.stdout)' "$workflow" > "$wf_json" 2> /dev/null \
  || yq -o=json '.' "$workflow" > "$wf_json" \
  || { echo "error: cannot parse $workflow (needs python3 with PyYAML, or yq)" >&2; exit 1; }
steps_json="$work/steps.json"
jq '.jobs.publish | {env: (.env // {}),
     steps: [.steps[] | select(has("run")) | {name: (.name // (.run | split("\n")[0])), id, run, env: (.env // {})}]}' "$wf_json" > "$steps_json"

# expr VALUE: resolve the ${{ }} expressions the publish job uses; anything else is an error, so a new
# expression in the workflow must be taught to this simulation instead of silently passing through.
expr() {
  local v=$1
  v=${v//'${{ runner.temp }}'/$RUNNER_TEMP}
  v=${v//'${{ github.token }}'/}
  if [[ "$v" == *'${{'* ]]; then echo "error: unsupported expression in publish env: $v" >&2; return 1; fi
  printf '%s' "$v"
}

# run_publish NAME PREV_V1_DIR|"" SHARDS STATS PLAN: one publish job in a fresh workspace. Values the
# workflow computes with ${{ }} (MODE, TOTAL, TODO, ...) come from SIM_* variables set by the caller.
run_publish() {
  local name=$1 prev=$2 shards=$3 stats=$4 plan=$5
  local ws="$work/ws-$name" origin="$work/ws-$name-origin.git"
  echo "=== publish simulation: $name"
  mkdir -p "$ws/engine/target/release" "$ws/runner-temp"
  # Workspace: what actions/checkout provides and the steps read (plugin/, content/, lists/, engine/rules).
  for d in plugin content lists; do cp -R "$repo/$d" "$ws/$d"; done
  cp -R "$repo/engine/rules" "$ws/engine/rules"
  cp "$bin" "$ws/engine/target/release/leapcheck"
  # origin: a bare repository whose `site` branch holds the previous site's v1/ tree (none: no branch).
  git init -q --bare "$origin"
  git -C "$ws" init -q && git -C "$ws" remote add origin "$origin"
  if [ -n "$prev" ]; then
    local tmp="$work/ws-$name-site"; mkdir -p "$tmp"; cp -R "$prev/v1" "$tmp/v1"
    git -C "$tmp" init -q -b site && git -C "$tmp" add -A \
      && git -C "$tmp" -c user.name=sim -c user.email=sim@localhost commit -q -m "previous site" \
      && git -C "$tmp" push -q "$origin" site 2> /dev/null
  fi
  # download-artifact: scan-plan -> $RUNNER_TEMP/plan, public-shard-* -> shards/<artifact>/, stats -> $RUNNER_TEMP/stats.
  export RUNNER_TEMP="$ws/runner-temp"
  cp -R "$plan" "$RUNNER_TEMP/plan"
  if [ "$SIM_TODO" != 0 ] || [ "$SIM_PY_TODO" != 0 ]; then
    [ -d "$shards" ] && cp -R "$shards" "$ws/shards"
    mkdir -p "$RUNNER_TEMP/stats"; [ -d "$stats" ] && cp -R "$stats"/. "$RUNNER_TEMP/stats/"
  fi
  export GITHUB_ENV="$RUNNER_TEMP/github_env" GITHUB_OUTPUT="$RUNNER_TEMP/github_output"
  : > "$GITHUB_ENV"; : > "$GITHUB_OUTPUT"
  export GITHUB_SHA GITHUB_RUN_ID="$RANDOM$RANDOM" GITHUB_REPOSITORY=sim/sim GITHUB_EVENT_NAME=schedule
  GITHUB_SHA=$(git -C "$repo" rev-parse HEAD 2>/dev/null || printf '0%.0s' {1..40})
  export SITE_URL=https://example.invalid
  # Workflow-level env read by publish (BASE_TARGETS, PY_TARGETS, SITE_URL default ...).
  local k v
  while IFS=$'\t' read -r k v; do
    case "$k" in SITE_URL|SLUG_LISTS) continue;; esac
    export "$k=$(expr "$v")"
  done < <(jq -r '.env // {} | to_entries[] | [.key, (.value | tostring)] | @tsv' "$wf_json")
  # Job env: literal values as written; ${{ }} values from the simulation.
  while IFS=$'\t' read -r k v; do
    if [[ "$v" == *'${{'* ]]; then
      local s="SIM_$k"; [ -n "${!s+x}" ] || { echo "error: no simulated value for job env $k ($v)" >&2; return 1; }
      export "$k=${!s}"
    else export "$k=$v"; fi
  done < <(jq -r '.env | to_entries[] | [.key, (.value | tostring)] | @tsv' "$steps_json")

  local n i sname sid run
  n=$(jq '.steps | length' "$steps_json")
  for ((i = 0; i < n; i++)); do
    sname=$(jq -r ".steps[$i].name" "$steps_json"); sid=$(jq -r ".steps[$i].id // empty" "$steps_json")
    if [ "$sid" = push ]; then
      # Instead of pushing to GitHub: the result must commit cleanly, like the real step does.
      (cd "$ws/public" && git init -q && git checkout -q -b site && git add -A \
        && git -c user.name=sim -c user.email=sim@localhost commit -q -m "Site build sim" && git push -q "$origin" site --force 2> /dev/null)
      echo "--- ok (simulated): $sname"; continue
    fi
    run=$(jq -r ".steps[$i].run" "$steps_json")
    # Step env, then GITHUB_ENV (KEY=VALUE lines written by earlier steps), in a subshell per step.
    if ! (
      cd "$ws"
      while IFS=$'\t' read -r k v; do export "$k=$(expr "$v")"; done < <(jq -r ".steps[$i].env | to_entries[] | [.key, (.value | tostring)] | @tsv" "$steps_json")
      while IFS= read -r line; do [ -n "$line" ] && export "${line%%=*}=${line#*=}"; done < "$GITHUB_ENV"
      bash --noprofile --norc -eo pipefail -c "$run"
    ) > "$RUNNER_TEMP/step.log" 2>&1; then
      cat "$RUNNER_TEMP/step.log"
      echo "--- FAILED: $sname"; return 1
    fi
    grep -E '::(error|warning)::|^guard ok|^site ok|Previous v1/' "$RUNNER_TEMP/step.log" || true
    echo "--- ok: $sname"
  done
  SIM_OUT="$ws/public"
}

# make_plan DIR PREV_META MODE PY_MODE TODO PY_TODO PREV_SHA: a scan-plan artifact as the plan job writes it.
make_plan() {
  local d=$1 prev_meta=$2
  mkdir -p "$d"
  if [ -f "$prev_meta" ]; then cp "$prev_meta" "$d/prev-meta.json"; else echo '{}' > "$d/prev-meta.json"; fi
  cp "$repo/lists/php-versions.json" "$d/php-versions.json"
  : > "$d/closed.tsv"
  jq -n --arg mode "$3" --arg py_mode "$4" --argjson todo "$5" --argjson py_todo "$6" \
        --arg prev "$(jq -r '.engine_sha // empty' "$d/prev-meta.json")" --arg py_prev "$(jq -r '.python_engine_sha // empty' "$d/prev-meta.json")" '
    def nz: if . == "" then null else . end;
    {mode: $mode, reason: "simulation", prev_engine_sha: ($prev | nz), python_mode: $py_mode, python_reason: "simulation",
     prev_python_engine_sha: ($py_prev | nz), lists: ["lists/top-plugins.json"], list_entries: ($todo + $py_todo), invalid: 0,
     unavailable: 0, unresolved_deferred: 0, skipped_unchanged: 0, planned: $todo, planned_release_zip: 0,
     python_list_entries: $py_todo, planned_pypi: $py_todo}' > "$d/summary.json"
}

if [ "${1:-}" = --prev ]; then
  # One night on top of a given previous site and given shard artifacts.
  prev=""; shards=""; stats=""; plan=""
  SIM_MODE=incremental; SIM_PY_MODE=incremental
  while [ $# -gt 0 ]; do
    case "$1" in
      --prev) prev=$2;; --shards) shards=$2;; --stats) stats=$2;; --plan) plan=$2;;
      --mode) SIM_MODE=$2;; --py-mode) SIM_PY_MODE=$2;;
      *) echo "unknown option $1" >&2; exit 2;;
    esac; shift 2
  done
  # TODO / TOTAL from the artifacts: shard folders per ecosystem and the per-version files they hold.
  SIM_TOTAL=$(find "$shards" -mindepth 1 -maxdepth 1 -name 'public-shard-[0-9]*' | wc -l)
  SIM_PY_TOTAL=$(find "$shards" -mindepth 1 -maxdepth 1 -name 'public-shard-py-*' | wc -l)
  SIM_TODO=$(find "$shards"/public-shard-[0-9]* -path '*/v1/wordpress-*' -type f ! -name index.json 2>/dev/null | wc -l)
  SIM_PY_TODO=$(find "$shards"/public-shard-py-* -path '*/v1/pypi/*' -type f 2>/dev/null | wc -l)
  SIM_TARGETS=$(jq -r '.targets // [] | join(",")' "$prev/v1/_meta.json"); SIM_TARGETS=${SIM_TARGETS:-8.3,8.4,8.5}
  SIM_SCAN_OK_ALL=true; SIM_PY_SCAN_OK_ALL=true
  export SIM_MODE SIM_PY_MODE SIM_TOTAL SIM_PY_TOTAL SIM_TODO SIM_PY_TODO SIM_TARGETS SIM_SCAN_OK_ALL SIM_PY_SCAN_OK_ALL
  if [ -z "$plan" ]; then
    plan="$work/plan"; make_plan "$plan" "$prev/v1/_meta.json" "$SIM_MODE" "$SIM_PY_MODE" "$SIM_TODO" "$SIM_PY_TODO"
  fi
  run_publish night "$prev" "$shards" "$stats" "$plan"
  echo "publish simulation passed: $(find "$SIM_OUT" -type f -not -path '*/.git/*' | wc -l) files"
  exit 0
fi

# ---- Offline two-night simulation from fixtures ----
# Fixture packages (tiny, written here): WordPress plugins with 1-3 versions (so night 2 prunes a version
# into `older`), a theme, and PyPI packages (night 2 adds a version to one and rescans another).
fx="$work/fixtures"
wp_pkg() { # SLUG VERSION
  local d="$fx/wp/$1-$2"; mkdir -p "$d"
  printf '<?php\n/*\nPlugin Name: %s\nVersion: %s\n*/\nfunction %s_init() { return each($GLOBALS); }\n' "$1" "$2" "${1//-/_}" > "$d/$1.php"
  echo "$d"
}
py_pkg() { # NAME VERSION
  local d="$fx/py/$1-$2/${1//-/_}"; mkdir -p "$d"
  printf 'import asyncio\n\n\ndef run():\n    return asyncio.get_event_loop()\n' > "$d/__init__.py"
  printf '[project]\nname = "%s"\nversion = "%s"\n' "$1" "$2" > "$fx/py/$1-$2/pyproject.toml"
  echo "$fx/py/$1-$2"
}
# scan_night NIGHT "kind:slug:version ..." EXTRA_OK FAILED: scan into per-shard databases and export like
# scan-shard.yml. Shard 0 of each ecosystem also reports EXTRA_OK more successful and FAILED failed scans
# (counts only): a full night scans thousands of packages, and packages that cannot be scanned leave no
# result file, so every night, full or incremental, retries and fails them again. That tail is what the
# publish guards must tell apart from a real drop.
# A "pynative:NAME:VERSION" entry is a PyPI release with compiled code only: `leapcheck scan-pypi` stores it
# as `unknown` with reason unsupported_no_source (needs the network, so its export is written here as the
# engine writes it) and the shard counts it as `unsupported`, neither ok nor failed.
scan_night() {
  local night=$1 entries=$2 extra_ok=$3 tail_failed=$4 e kind slug ver shard eco db path ok
  local out="$work/$night"; rm -rf "$out"; mkdir -p "$out/shards" "$out/stats" "$out/db"
  local -A oks=() unsup=()
  for e in $entries; do
    IFS=: read -r kind slug ver <<<"$e"
    if [ "$kind" = pynative ]; then
      mkdir -p "$out/shards/public-shard-py-0/v1/pypi/$slug"
      jq -n --arg n "$slug" --arg v "$ver" '{reason: "unsupported_no_source", verdict: "unknown", errors: 0, warnings: 0, findings: []} as $t
        | {schema: 1, ecosystem: "pypi", name: $n, version: $v, scanned_at: "2026-12-01T00:00:00Z", display_name: $n, active_installs: null,
           engine_version: "sim", targets: {"python:3.12": $t, "python:3.13": $t, "python:3.14": $t}, components: [], requirements: [],
           metadata: {rank: 9, artifact: "none"}}' > "$out/shards/public-shard-py-0/v1/pypi/$slug/$ver.json"
      oks[py-0]=${oks[py-0]:-0}; unsup[py-0]=$(( ${unsup[py-0]:-0} + 1 )); continue
    fi
    if [ "$kind" = pypi ]; then shard=py-0; eco=pypi; path=$(py_pkg "$slug" "$ver"); tg=3.12,3.13,3.14
    else shard=$(( ${#slug} % 2 )); eco="wordpress-$kind"; path=$(wp_pkg "$slug" "$ver"); tg=8.3,8.4,8.5; fi
    db="$out/db/shard-$shard.sqlite"
    "$bin" --rules "$repo/engine/rules" --php-tools "$repo/tools/php" scan-dir --db "$db" --path "$path" \
      --name "$slug" --version "$ver" --ecosystem "$eco" --target "$tg" > /dev/null 2>> "$out/scan.log" \
      || { cat "$out/scan.log" >&2; echo "error: fixture scan failed: $e" >&2; exit 1; }
    oks[$shard]=$(( ${oks[$shard]:-0} + 1 ))
  done
  for shard in "${!oks[@]}"; do
    "$bin" export --db "$out/db/shard-$shard.sqlite" --out "$out/shards/public-shard-$shard" > /dev/null 2>> "$out/scan.log"
    if [[ "$shard" == py-* ]]; then eco=pypi; ok=${shard#py-}; else eco=wordpress; ok=$shard; fi
    local add_ok=0 add_failed=0; [ "$ok" = 0 ] && { add_ok=$extra_ok; add_failed=$tail_failed; }
    jq -n --argjson shard "$ok" --arg eco "$eco" --argjson ok "$(( ${oks[$shard]} + add_ok ))" --argjson failed "$add_failed" \
      --argjson unsupported "${unsup[$shard]:-0}" \
      '{shard: $shard, ecosystem: $eco, ok: $ok, failed: $failed, unsupported: $unsupported, deferred: 0, release_zip: 0, retried_attempts: 0}' > "$out/stats/shard-$shard.json"
  done
}
# night_env NIGHT MODE: SIM_* from the night's shard folders.
night_env() {
  local out="$work/$1"
  SIM_MODE=$2; SIM_PY_MODE=$2; SIM_TARGETS=8.3,8.4,8.5; SIM_SCAN_OK_ALL=true; SIM_PY_SCAN_OK_ALL=true
  SIM_TOTAL=$(find "$out/shards" -mindepth 1 -maxdepth 1 -name 'public-shard-[0-9]*' | wc -l)
  SIM_PY_TOTAL=$(find "$out/shards" -mindepth 1 -maxdepth 1 -name 'public-shard-py-*' | wc -l)
  SIM_TODO=$(jq -s '[.[] | select(.ecosystem != "pypi") | .ok + .failed] | add // 0' "$out"/stats/*.json)
  SIM_PY_TODO=$(jq -s '[.[] | select(.ecosystem == "pypi") | .ok + .failed + (.unsupported // 0)] | add // 0' "$out"/stats/*.json)
  export SIM_MODE SIM_PY_MODE SIM_TARGETS SIM_SCAN_OK_ALL SIM_PY_SCAN_OK_ALL SIM_TOTAL SIM_PY_TOTAL SIM_TODO SIM_PY_TODO
}

# Night 1: full scan, no previous site. Two versions of sim-alpha so the WordPress index lists both.
scan_night n1 "plugin:sim-alpha:1.0 plugin:sim-alpha:1.1 plugin:sim-beta:2.0 plugin:sim-gamma:0.9 theme:sim-theme:1.0 pypi:sim-py-one:1.0 pypi:sim-py-two:0.5 pynative:sim-py-native:3.0" 500 30
night_env n1 full
make_plan "$work/n1/plan" none full full "$SIM_TODO" "$SIM_PY_TODO"
run_publish n1 "" "$work/n1/shards" "$work/n1/stats" "$work/n1/plan"
n1="$SIM_OUT"
jq -e '.counts.plugins == 3 and .counts.themes == 1 and .counts.python == 3 and .counts.python_unsupported == 1
       and .counts.python_scanned_ok == 502 and .counts.python_scan_failed == 30' "$n1/v1/_meta.json" > /dev/null \
  || { echo "error: night 1 counts are wrong"; jq .counts "$n1/v1/_meta.json"; exit 1; }

# Night 2: incremental, on top of night 1's site. A new version of sim-alpha (1.1 is kept, 1.0 moves to
# `older`) and of sim-beta, a new PyPI version of sim-py-one and a rescan of sim-py-two.
scan_night n2 "plugin:sim-alpha:1.2 plugin:sim-beta:2.1 pypi:sim-py-one:1.1 pypi:sim-py-two:0.5" 0 30
night_env n2 incremental
make_plan "$work/n2/plan" "$n1/v1/_meta.json" incremental incremental "$SIM_TODO" "$SIM_PY_TODO"
run_publish n2 "$n1" "$work/n2/shards" "$work/n2/stats" "$work/n2/plan"
n2="$SIM_OUT"

# The merged result must keep every package and every scanned version.
fail=0
check() { jq -e "$2" "$n2/$1" > /dev/null || { echo "error: $1 fails: $2"; jq -c . "$n2/$1" | head -c 600; echo; fail=1; }; }
check v1/_meta.json '.counts.plugins == 3 and .counts.themes == 1 and .counts.python == 3 and .counts.versions == 7 and .counts.python_versions == 4 and .counts.python_unsupported == 0 and .mode == "incremental"'
check v1/wordpress-plugin/sim-alpha/index.json '.versions == ["1.1", "1.2"] and .latest == "1.2" and ([.older[].version] == ["1.0"])'
check v1/wordpress-plugin/sim-beta/index.json '.versions == ["2.0", "2.1"] and .latest == "2.1"'
check v1/wordpress-plugin/sim-gamma/index.json '.versions == ["0.9"]'
check v1/pypi/sim-py-one/index.json '.versions == ["1.0", "1.1"] and .latest == "1.1" and (.results | keys) == ["1.0", "1.1"]'
check v1/pypi/sim-py-two/index.json '.versions == ["0.5"] and (.results | keys) == ["0.5"]'
# The compiled-only release stays on record, so the plan (which reads `results` keys) does not plan it again.
check v1/pypi/sim-py-native/index.json '(.results | keys) == ["3.0"] and .results["3.0"].targets["python:3.13"] == {reason: "unsupported_no_source", verdict: "unknown", errors: 0, warnings: 0, findings: []}'
page="$n2/python/sim-py-native/index.html"
if ! grep -q 'noindex' "$page" || ! grep -q "Not checked: this release ships compiled code only, which LeapCheck's static scan can't read." "$page"; then
  echo "error: $page lacks the noindex 'not checked' note"; fail=1
fi
! grep -q '/python/sim-py-native/' "$n2/sitemap.xml" || { echo "error: sitemap lists the compiled-only package"; fail=1; }
[ "$fail" = 0 ] || exit 1

# Night 3: the guards must still stop a real drop. Same scans as night 2, but 20 more failures than the
# previous build out of 52 attempts: publish must fail at the guard step and nothing else.
scan_night n3 "plugin:sim-alpha:1.2 plugin:sim-beta:2.1 pypi:sim-py-one:1.1 pypi:sim-py-two:0.5" 0 50
night_env n3 incremental
make_plan "$work/n3/plan" "$n2/v1/_meta.json" incremental incremental "$SIM_TODO" "$SIM_PY_TODO"
if run_publish n3 "$n2" "$work/n3/shards" "$work/n3/stats" "$work/n3/plan" > "$work/n3.log" 2>&1; then
  cat "$work/n3.log"; echo "error: night 3 published although failed scans rose sharply"; exit 1
fi
grep -q -- '--- FAILED: Guards against a broken or shrinking site' "$work/n3.log" \
  || { cat "$work/n3.log"; echo "error: night 3 failed, but not at the guard step"; exit 1; }
echo "night 3: publish stopped by the guard, as expected"
echo "publish simulation passed: full night, incremental night, guarded drop"
