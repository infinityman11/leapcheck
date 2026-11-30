# Python (PyPI) nightly scan: workflow changes to apply

Status: **wired on 2026-11-30** (`scan.yml`, `scan-shard.yml`, `ci.yml`, `accuracy.yml`; operations in `docs/ops/runbook.md` section 2). Differences from the spec below: Python runs in its own shard matrix (`todo-pypi.json`, `PY_SHARDS`), `engine/src/detect.rs` is **not** excluded from `PY_ENGINE_PATHS` (Python uses `detect::attribute` and `detect::ver_cmp`), `engine/src/site.rs` is excluded from both path lists, the plan records `python_engine_sha` / `python_targets` separately, and `PY_MAX_RANK` caps the list. Previous status: not wired. The engine side is done (`leapcheck scan-pypi`, export to
`/v1/pypi/{name}/{version}.json`, `/python/` pages). This page lists the exact changes to
`.github/workflows/scan.yml` and `.github/workflows/scan-shard.yml` that make the nightly scan cover
`lists/top-pypi.json`. Apply them in one pull request, after the current workflow work is merged.

## What the engine needs

```sh
leapcheck scan-pypi --db "$DB" --name <normalised-name> [--version <v>] --target 3.12,3.13,3.14 [--rank <n>]
```

- No PHP tools, no Python and no network access beyond `pypi.org` (JSON API) and
  `files.pythonhosted.org` (the release file). The download must match the SHA-256 that PyPI publishes.
- Measured locally on 2026-11-29: 20 top packages in about 20 s in total, all steps included
  (about 0.45 s to resolve, 0.45 s to fetch, under 0.2 s to analyze three targets). 2,000 packages fit
  in one shard well within `SCAN_BUDGET_MIN`. Two shards are plenty.
- Output goes into the same export tree as the WordPress scans: `public/v1/pypi/{name}/`.

## 1. `scan.yml`: env

```yaml
env:
  SLUG_LISTS: ${{ inputs.list || 'lists/top-plugins.json lists/top-themes.json lists/top-pypi.json' }}
  PY_TARGETS: "3.12,3.13,3.14"   # fixed; add 3.15 together with PY_TARGETS in engine/src/site.rs
  # PHP rescans: ignore Python-only engine files, so a Python rule change does not rescan 5,500 plugins.
  ENGINE_PATHS: "engine/ tools/php/composer.lock :(exclude)engine/tests :(exclude,glob)engine/**/*.md :(exclude)engine/src/python.rs :(exclude)engine/src/pypi.rs :(exclude,glob)engine/rules/python-*.json"
  # Python rescans: ignore PHP-only rule data and tools.
  PY_ENGINE_PATHS: "engine/ :(exclude)engine/tests :(exclude,glob)engine/**/*.md :(exclude,glob)engine/rules/php-*.json :(exclude)engine/rules/retire-jsrepository.json :(exclude)engine/rules/suppressions.json :(exclude)engine/rules/not-reached.json :(exclude)engine/rules/confirmed-breaks.json :(exclude)engine/rules/wp-polyfills.json :(exclude)engine/src/php.rs :(exclude)engine/src/detect.rs"
```

Also add `lists/top-pypi.json` to the `workflow_dispatch` input `list` default.

Note: today any change under `engine/` (this Python work included) triggers a **full PHP rescan** on the
next night (about 23 runner-hours, measured for 5,500 entries). The two path lists above stop that for
Python-only changes in future. The first night after this PR is still a full rescan for both ecosystems.

## 2. `scan.yml`: plan job

**Decide full or incremental.** Compute a second mode, `py_mode`, the same way as `mode`, but using
`PY_ENGINE_PATHS` and no PHP-target comparison. Output it next to `mode` and write it to `mode.json`
as `python_mode`.

**Read and normalise the lists.** `lists/top-pypi.json` entries are `{"name", "rank"}` objects. Extend
the `jq` that builds `entries.jsonl`:

```jq
.[] | if type == "string" then {slug: .}
      elif has("name") then {kind: "pypi", slug: .name, rank: .rank}
      else . end
    | {kind: (.kind // "plugin"), slug, version, rank}
```

and the validation `select(...)`:

```jq
select((.kind | test("^(plugin|theme|pypi)$"))
       and (.slug | test("^[a-z0-9][a-z0-9-]{0,199}$"))
       and (.version == null or (.version | test(if .kind == "pypi" then "^[A-Za-z0-9._+!-]{1,64}$" else "^[A-Za-z0-9._-]{1,50}$" end)))
       and (.rank == null or (.rank | type == "number" and . >= 1 and . <= 1000000)))
```

**Latest versions.** After `lookup plugin` / `lookup theme`, add a PyPI lookup that writes
`$P/found-pypi.tsv` (`name<TAB>version`), with the same circuit breaker (5 failures in a row: stop, leave the
rest unresolved) and a pause between requests (PyPI's Acceptable Use Policy forbids excessive automated
bulk activity; 2,000 requests a night at about 3 per second is modest):

```bash
lookup_pypi() {
  local need="$P/need-pypi.txt" out="$P/found-pypi.tsv" errs=0 name code v
  jq -r 'select(.kind == "pypi" and .version == null) | .slug' "$P/valid.jsonl" | sort -u > "$need"
  : > "$out"
  while IFS= read -r name; do
    [ "$errs" -ge 5 ] && { echo "::warning::PyPI API failing; remaining packages left unresolved"; break; }
    code=$(curl -gsS --proto '=https' --max-redirs 0 --max-filesize 67108864 --retry 2 --retry-delay 5 -m 60 \
           -o "$P/one.json" -w '%{http_code}' "https://pypi.org/pypi/${name}/json" || true)
    if [ "$code" = 200 ] && v=$(jq -er '.info.version | select(test("^[A-Za-z0-9._+!-]{1,64}$"))' "$P/one.json" 2>/dev/null); then
      printf '%s\t%s\n' "$name" "$v" >> "$out"; errs=0
    elif [ "$code" = 404 ]; then
      printf '%s\t!unavailable\n' "$name" >> "$out"; errs=0
    else
      echo "::warning::could not resolve the latest version of pypi $name (HTTP $code)"; errs=$((errs + 1))
    fi
    sleep 0.3
  done < "$need"
}
lookup_pypi
```

**Plan rows.** In the big `jq -n` that builds `plan-raw.json`:

- add `--rawfile fy "$P/found-pypi.tsv"` and merge `($fy | tsv("pypi"; 1))` into `$found`;
- set the directory per kind: `.dir = (if .kind == "pypi" then "v1/pypi/\(.slug)/" else "v1/wordpress-\(.kind)/\(.slug)/" end)`;
- use `$py_mode` instead of `$mode` for `pypi` rows (`--arg py_mode "$PY_MODE"`);
- keep `rank` in the `todo` objects: `{kind, slug} + (if .version then {version} else {} end) + (if .rank then {rank} else {} end) + ...`.

**Summary.** Add `planned_pypi: map(select(.action == "scan" and .kind == "pypi")) | length` to the summary.

## 3. `scan-shard.yml`: the scan loop

- Pass `PY_TARGETS` as an input/env next to `TARGETS`.
- In the per-entry validation, accept `kind` `pypi` with the PyPI version pattern above, and
  `rank` matching `^[0-9]{1,7}$` (empty allowed).
- Dispatch on kind. `pypi` entries never use the release-zip path:

```bash
if [ "$kind" = pypi ]; then
  args=(--db "$DB" scan-pypi --name "$slug" --target "$PY_TARGETS")
  [ -n "$version" ] && args+=(--version "$version")
  [ -n "$rank" ] && args+=(--rank "$rank")
  timeout 10m engine/target/release/leapcheck "${args[@]}"
fi
```

  Keep the existing retry wrapper around it.
- Optional saving: skip `setup-php` and `composer install` when the shard has no `plugin`/`theme`
  entries (`jq -e 'select(.kind != "pypi")' entries.jsonl`). Scans of PyPI packages do not use them.
- Sharding by unique slug stays correct. A plugin and a PyPI package with the same slug only collide in the
  shard choice, not in the export path, because the ecosystems sit in different `v1/` folders.

## 4. `scan.yml`: publish job

- **Metadata.** In `v1/_meta.json`, add
  `python: $(find public/v1/pypi -mindepth 1 -maxdepth 1 -type d 2>/dev/null | wc -l)` to `counts`, plus
  `python_targets` (`PY_TARGETS` split on commas) and `python_mode`.
- **Shrink guard.** Check Python separately from the WordPress packages (`.counts.python // 0`), with the
  same `MAX_DROP_PCT`. Adding Python must not hide a drop in plugins.
- **Required pages.** In "Validate the generated site", require `python/index.html` when
  `public/v1/pypi` exists.
- **File limit.** Unchanged at 30,000 (`MAX_SITE_FILES`). Python adds about 3 files per package (version
  JSON, `index.json`, HTML page), so about 6,000 for 2,000 packages, plus one JSON per new release
  afterwards. The current site's file count is UNVERIFIED here: read it from the last publish log
  before wiring. If the total would pass about 27,000, start with the top 1,000 PyPI packages
  (`jq '.[:1000]' lists/top-pypi.json`) until results move to one JSON file per package.
- **Indexing gate.** `leapcheck site` reads `LEAPCHECK_INDEX_PYTHON` for `/python/` pages only (same
  values as `LEAPCHECK_INDEX_PLUGINS`; unset = same gate as plugins). Recommended for the first publishes:

  ```yaml
  - name: Generate website (HTML pages, sitemap) from the merged results
    env:
      LEAPCHECK_INDEX_PYTHON: none   # until a hand-checked sample of Python verdicts passes
    run: engine/target/release/leapcheck --db "$RUNNER_TEMP/site.sqlite" site --out public --base-url "$SITE_URL"
  ```

  Without it, every "compatible" Python page that ranks in the list is indexable on the first night.

## 5. Other workflows

- `ci.yml`: validate the list's shape:
  `jq -e 'type == "array" and all(.[]; (.name | test("^[a-z0-9][a-z0-9-]{0,199}$")) and (.rank | type == "number"))' lists/top-pypi.json`.
- `accuracy.yml`: when `engine/src/python.rs`, `engine/src/pypi.rs` or `engine/rules/python-*.json`
  change, run the Python golden set (network):
  `cargo test --manifest-path engine/Cargo.toml --release golden_verdicts -- --ignored`
  (9 real packages, hand-checked verdicts in `engine/tests/golden/python/golden.json`).

## 6. Refreshing the list

`lists/top-pypi.json` holds only package names and their rank (facts), with no download counts.
Source, licence status and the refresh command are in `lists/README.md`. Refresh it by hand
at most monthly. A new name is scanned on the next night; a dropped name keeps its published pages.

## 7. Local check (what was run before wiring)

```sh
cargo build --release --manifest-path engine/Cargo.toml
jq -r '.[:20][] | "\(.name) \(.rank)"' lists/top-pypi.json | while read -r n r; do
  engine/target/release/leapcheck --db /tmp/py.sqlite scan-pypi --name "$n" --rank "$r"
done
engine/target/release/leapcheck --db /tmp/py.sqlite health
engine/target/release/leapcheck --db /tmp/py.sqlite export --out /tmp/site
engine/target/release/leapcheck --db /tmp/py.sqlite site --out /tmp/site
```
