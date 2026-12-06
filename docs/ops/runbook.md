# LeapCheck operations runbook

Status: v6 (2026-11-30)
Related: `docs/07-interfaces.md` (CLI and JSON contract), `.github/workflows/ci.yml`, `.github/workflows/scan.yml`, `.github/workflows/scan-shard.yml`, `.github/workflows/accuracy.yml`, `.github/workflows/site-health.yml`, `.github/workflows/ops-alert.yml`, `.github/workflows/dependabot-automerge.yml`, `.github/workflows/plugin-release.yml`, `lists/README.md` (slug lists), `docs/ops/python-scan.md` (Python scan spec), `docs/qa/test-plan.md`.

## 1. Run a scan locally

Prerequisites: Rust (stable), PHP 8.x CLI with Composer 2, `jq`.

```bash
# 1. Build the engine
cd engine && cargo build --release && cd ..

# 2. Install the PHP analysis tools (PHP_CodeSniffer + PHPCompatibility)
cd tools/php
composer install --no-plugins          # --no-plugins: never run dependency plugins/scripts
vendor/bin/phpcs --config-set installed_paths ../../phpcompatibility/php-compatibility,../../phpcsstandards/phpcsutils
vendor/bin/phpcs -i                    # must list PHPCompatibility and PHPCSUtils
cd ../..

# 3. Scan one plugin version for all phase-1 targets (run from the repo root:
#    the defaults --db data/leapcheck.sqlite, --rules engine/rules, --php-tools tools/php are relative to it)
engine/target/release/leapcheck scan-wp --slug contact-form-7 --version 5.1 --target 8.3,8.4,8.5

# 4. Export the static JSON "API"
engine/target/release/leapcheck export --out public
jq . public/v1/wordpress-plugin/contact-form-7/5.1.json
```

Scan the whole test corpus the way one CI shard does:

```bash
jq -c '.[]' engine/tests/corpus.json | while read -r e; do
  s=$(jq -r .slug <<<"$e"); v=$(jq -r .version <<<"$e")
  engine/target/release/leapcheck scan-wp --db data/local.sqlite --slug "$s" --version "$v" \
    --target 8.3,8.4,8.5 2>>logs.jsonl
done
engine/target/release/leapcheck export --db data/local.sqlite --out public
```

Every subcommand accepts `--db <file>` (default `data/leapcheck.sqlite`), `--rules <dir>` (default `engine/rules`) and `--php-tools <dir>` (default `tools/php`). `--target` is repeatable or comma separated (default `8.4`). `--version` defaults to the latest release; `--kind` defaults to `plugin`. Delete the DB file to start from scratch. `export` prints `{"exported_files":N,"out":...}` and writes nothing when N is 0.

Run a nightly-style scan in GitHub: Actions → "Nightly scan" → "Run workflow" (inputs: shard count 1–20, default 10 like the nightly; space-separated slug lists; `force_full` yes/no; deploy yes/no). See section 2 for how a run decides what to scan.

## 2. Nightly scan: incremental and full

The nightly workflow (`.github/workflows/scan.yml`) runs **plan → build → scan (N shards, `scan-shard.yml`) → retry of failed shards → publish → deploy check**. The published site lives on the `site` branch (one generated commit, force-pushed each run); the host deploys that branch. No job uses any secret.

### How incremental works
1. **plan** reads the lists (`lists/top-plugins.json` and, if present, `lists/top-themes.json`; format in `lists/README.md`), fetches the `site` branch read-only and lists the files under `v1/`.
2. For every entry without a pinned version it asks the official WordPress.org API for the latest version: batches of 250 from `query_plugins` / `query_themes` (browse = popular, fields trimmed to what we need), then one trimmed `plugin_information` / `theme_information` call per slug not found in the batches. A 404 (closed or removed) means the entry is not scanned (counted as `unavailable`).
   - **Release zips.** The plan also keeps the API's `download_link`. About 12% of popular plugins (583 of the 5,000 on 2026-11-19) are not published as `{slug}.{version}.zip`: their stable tag is `trunk` (link `{slug}.zip`) or the tag is named differently from the version (`wp-health.v2.28.1.zip`, `top-level-cats.release-1.0.1.zip`). `scan-wp` builds `{slug}.{version}.zip` itself and gets a 404 for those. Such entries get a `zip` field in `todo.json`; the scan job downloads that link (HTTPS, `downloads.wordpress.org/{kind}/{slug}…zip` only, 80 MB cap), unpacks it with the same rules as the engine (no absolute paths, no `..`, nothing outside the folder, symlinks skipped, at most 50,000 entries and 400 MB) and runs `leapcheck scan-dir --ecosystem wordpress-{kind}` with the same name and version, so the output path is identical. Counted as `planned_release_zip` in `_meta.json` and `release_zip` in the shard stats. Known gap: these results have no `display_name` / `active_installs` (scan-dir does not call the API), so their pages show the slug as the name. The proper fix is in the engine (Next, item 3); then this fallback can be removed.
3. An entry is **skipped** when its version is already scanned on the `site` branch: a `v1/wordpress-{plugin|theme}/{slug}/{version}.json` file, or the version listed in that package's `index.json` (`versions`, or `older` for versions whose file `leapcheck site` pruned; the plan reads every `index.json` into `prev-scanned.txt`). Example on 2026-11-30: `wp-letsencrypt-ssl` 7.8.8.2 is WordPress.org's latest but older than the two kept versions, so only `older` shows it as scanned. Everything else goes into `todo.json` (artifact `scan-plan`) and is split across the shards (never more shards than entries; no shards and no publish when nothing is new).
4. If the API cannot be reached, an entry that already has published results is left for the next run (`unresolved_deferred`); a never-scanned entry is scanned and `scan-wp` resolves the version itself. After 5 failed lookups in a row the plan stops calling the API.
5. **scan** shards stop starting new scans after `SCAN_BUDGET_MIN` (290 min), so export and upload always finish before the 330-minute job limit. Entries not started are counted as `deferred` and are picked up by the next run automatically (they are still missing from the site).
6. **publish** starts from the previous site's `v1/` tree (only `v1/`, never its HTML), overlays the new shard JSON, and merges each package's `index.json` (union of the published and new versions, `latest` = highest version), so earlier results and version history are kept. It writes `v1/_meta.json`, validates that `public/` holds only regular `.json` files under `v1/` (no HTML, scripts or symlinks), and only then runs `leapcheck site` to generate the HTML. Only our engine writes HTML.
7. Publish runs even if some shards failed after their retry: a failed shard only means its entries keep their previous results and are retried next run. The workflow run still shows red. If no shard produced any output, nothing is published.
8. When there is nothing new to scan, build and publish still run (scan is skipped): the site, `v1/_meta.json` and `v1/php-versions.json` are regenerated every night, so `generated_at` stays fresh and content changes go live.

### Python (PyPI) packages
`lists/top-pypi.json` (`{name, rank}`, top 2,000) is scanned in the same nightly run, in its **own shard matrix** (`Scan Python / Python shard N`, `PY_SHARDS` = 2; ~2,000 packages need about 1 runner-hour). Only entries with `rank <= PY_MAX_RANK` (2000) are planned.
- **Plan:** latest version per package from `https://pypi.org/pypi/{name}/json` (`info.version`), 0.3 s pause, same circuit breaker (5 failures in a row) and 404 = `unavailable`. Python entries go to `todo-pypi.json`; WordPress entries to `todo.json`.
- **Incremental by version:** skipped when the version is in `v1/pypi/{name}/index.json` (`results`) on the `site` branch (one file per package since BE-9; there are no per-version PyPI files). Shards export per-version documents only; `leapcheck site` folds them into the published `index.json`.
- **Separate full/incremental decision** (`python_mode`): full when `force_full`, no previous site, `PY_TARGETS` (3.12, 3.13, 3.14) differ from `python_targets` in `_meta.json`, no `python_engine_sha`, or `PY_ENGINE_PATHS` changed since `python_engine_sha`. **Path split:** `ENGINE_PATHS` (PHP) excludes `engine/src/python.rs`, `engine/src/pypi.rs`, `engine/rules/python-*.json`; `PY_ENGINE_PATHS` excludes PHP-only rule data (`php-*.json`, `retire-jsrepository.json`, `suppressions.json`, `not-reached.json`, `confirmed-breaks.json`, `wp-polyfills.json`) and `engine/src/php.rs`. Both exclude `engine/src/site.rs` and `engine/src/compact.rs` (HTML and JSON compaction at publish time; redone every night anyway). `engine/src/detect.rs` stays in both: Python uses `detect::attribute` and export's `detect::ver_cmp` (the spec had excluded it; corrected). Shared files (`main.rs`, `db.rs`, `Cargo.lock`) still rescan both.
- **Scan:** `leapcheck scan-pypi --name --version --rank --target 3.12,3.13,3.14` under `timeout 10m` with the same 3-attempt retry; not retried: 404, no usable wheel/sdist, invalid name/version, unsafe or oversized archive. No PHP tools are installed in Python shards. Artifacts carry `py-`: `public-shard-py-N`, `stats-shard-py-N`, `traces-shard-py-N`. Failed Python shards are rerun once (`Retry Python / Retry Python shard N`).
- **Publish:** merges `v1/pypi/` like the WordPress trees; `python/index.html` is required when `v1/pypi/` exists; shrink and failed-scan guards run **per ecosystem** (Python cannot hide a plugin drop). `ops-alert.yml` covers it unchanged (same workflow).
- **Index gate:** the publish job sets `LEAPCHECK_INDEX_PYTHON=none`: every `/python/` page is `noindex` and absent from the sitemap, and publish fails if the sitemap lists a `/python/` URL while the gate is closed. Owner decision 2026-11-30: keep it until a hand-checked sample of Python verdicts passes; then delete that line in `scan.yml` (unset = same gate as plugins).

### Self-healing (automatic, no person needed)
- **Per package:** each download or scan is tried up to 3 times (backoff 30 s, then 90 s). Not retried: a 20-minute timeout, a 404, a version not published on WordPress.org, or a WordPress.org API error for a closed package. After the last attempt the entry is recorded as a failed run and the shard goes on. `retried_attempts` is counted in the shard stats and `_meta.json`.
- **Per shard:** a shard job that fails (mostly-failed scans, crash, timeout) is rerun once in the same run (`Find failed shards` → `Retry / Retry shard N`, which overwrites that shard's artifacts). A full pass counts as complete when every failed shard succeeded on retry.
- **Publish never ships a broken or partial site.** It aborts, leaving the `site` branch untouched, when any of these fails: JSON validation; required generated files (`index.html`, `sitemap.xml`, `robots.txt`, `vercel.json`, `plugins/index.html`, `guides/index.html`, `v1/_meta.json`, `v1/php-versions.json`, the plugin zip); a parseable sitemap with URLs; no symlinks; **file count ≤ `MAX_SITE_FILES`** (30,000); **packages on the site (plugins + themes) not down more than 10%** versus the previous `_meta.json`; **failed scans (`scan_failed`, per ecosystem) not up by more than 10% of this run's attempted scans** versus the previous `_meta.json` (checked when both runs attempted at least 20 scans; a success rate is not comparable between a full and an incremental night, because packages that cannot be scanned have no result file and are retried every night, a constant tail of failures that dominates a small incremental night). The push uses `--force-with-lease` against the commit read at the start of publish, so a branch that moved meanwhile is never overwritten; network errors are retried 3 times.
- **Deploy check:** after the push, the run waits up to 30 minutes for the live `/v1/_meta.json` to show this run's `run_id`.

### Scan targets from PHP release data
The PHP versions scanned are data-driven. The plan job fetches `https://www.php.net/releases/active` (which branches have a stable release) and `https://endoflife.date/api/php.json` (release, active-support and security-support dates) with `.github/scripts/php_versions.py`. Fallbacks, in order: the live site's `v1/php-versions.json`, then the checked-in `lists/php-versions.json`. Targets = `BASE_TARGETS` (8.3, 8.4, 8.5) + the targets of the previous build + every newer branch whose X.Y.0 release exists (no RCs). Targets are never removed automatically (at most 6). A change of targets triggers a full rescan; `_meta.json` records `targets` once a full pass with them completes. The merged data is published as `v1/php-versions.json`. Refresh the checked-in fallback occasionally: `python3 -I .github/scripts/php_versions.py fetch --fallback lists/php-versions.json --out lists/php-versions.json`.

### Full rescan
Per ecosystem (WordPress below; Python: section 2, "Python (PyPI) packages"). Everything in the lists is rescanned (published versions are overwritten; older versions stay) when:
- the run is started manually with **`force_full` = true** (Actions → "Nightly scan" → "Run workflow" → tick `force_full`), e.g. after a rules or analyzer change you want reflected right away;
- there is no `site` branch yet, or its `v1/_meta.json` has no `engine_sha`;
- the scan targets changed (a new PHP release, see above);
- anything in `ENGINE_PATHS` (`engine/` except `engine/tests/`, `*.md`, `engine/src/site.rs` and the Python-only files; plus `tools/php/composer.lock`) changed since the commit in `engine_sha` (git diff in the plan job; the run annotations show the mode and reason, the plan log lists the changed files).

`v1/_meta.json` (public, part of the site):

| Field | Meaning |
|---|---|
| `engine_sha` | Commit whose engine produced the published latest results. A full rescan that did not finish (a shard failed or entries were deferred) keeps the previous value, so the next run is full again. |
| `build_sha`, `run_id`, `generated_at` | The commit and workflow run that built this site, and when (UTC). |
| `mode`, `mode_reason`, `complete` | `full` or `incremental`, why, and whether every shard succeeded (first pass or retry) with nothing deferred. |
| `targets` | PHP versions every latest result was scanned for (e.g. `["8.3","8.4","8.5","8.6"]`). |
| `python_engine_sha`, `python_mode`, `python_mode_reason`, `python_complete`, `python_targets` | The same for PyPI packages (section 2). `complete` is true only when both ecosystems completed. |
| `lists`, `counts` | Lists used; WordPress:  `list_entries`, `invalid`, `unavailable`, `unresolved_deferred`, `skipped_unchanged`, `planned`, `planned_release_zip` (planned entries scanned from their release zip, section 2), `scanned_ok`, `scan_failed`, `deferred`, `retried_attempts` (both), and the totals on the site (`plugins`, `themes`, `versions` = scanned WordPress versions: kept files + pruned versions in `v1/_older-versions.json`). Python: `python_list_entries`, `planned_pypi`, `python_scanned_ok`, `python_scan_failed`, `python_deferred`, `python` (packages), `python_versions` (versions in the folded `index.json` files). `file_count` (total, growth against the previous build via `LEAPCHECK_PREV_META`, ceiling, builds to the guard) is added by `leapcheck site`; see `docs/07-interfaces.md`. |

Check what the live site was built from: `git fetch origin site && git show FETCH_HEAD:v1/_meta.json | jq .`

Notes:
- A forced full rescan that does not finish is not repeated automatically when the engine did not change; start it again.
- Results of versions that are no longer the latest keep the engine version they were scanned with (`engine_version` in each JSON). They are not rescanned.
- Entries removed from a list keep their published results.
- An entry that fails every night is retried every night (it is never published, so never skipped).

## 3. Read traces

Every scan is a **run** with a `run_id`; each step (`fetch`, `unpack`, `detect_components`, `analyze`, `aggregate`, `publish`) is a `run_event` in SQLite.

```bash
leapcheck runs                     # list the 20 most recent runs (--limit N for more)
leapcheck runs --failed            # only failed runs, with the error
leapcheck runs --id <run-id>       # one run's steps: timings, status, error details
leapcheck health                   # JSON report for the last 24 h: runs, failed, failure_rate, top errors, slowest_steps
leapcheck health --hours 168       # same, for the last week
# all of them take --db <file>
```

Logs are JSON lines on stderr: `{"ts","level","run_id","step","msg","attrs"}`. Find everything about one run:

```bash
jq -c 'select(.run_id == "<run-id>")' logs.jsonl
jq -r 'select(.level == "error") | .msg' logs.jsonl | sort | uniq -c | sort -rn | head   # top errors
```

### Traces from a CI scan
All artifacts are on the workflow run page (Actions → "Nightly scan" → the run → Artifacts):

| Artifact | Kept | Contents |
|---|---|---|
| `scan-plan` | 14 days | `summary.json` (modes, reasons, counts), `todo.json` / `todo-pypi.json` (what was scanned), `mode.json`, the resolved versions (`found-plugin.tsv`, `found-theme.tsv`, `found-pypi.tsv`), the previous site's file list and `_meta.json` |
| `stats-shard-N`, `stats-shard-py-N` | 14 days | `{ecosystem, ok, failed, deferred}` for shard N |
| `traces-shard-N` | 14 days | SQLite + logs (below) |
| `public-shard-N` | 3 days | the JSON that shard N exported |
| `leapcheck-bin` | 1 day | the binary used by the run |

Each `traces-shard-N` contains:
- `data/shard-N.sqlite`: that shard's own database (inspect it with `leapcheck runs --db data/shard-N.sqlite`),
- `logs/shard-N.jsonl`: stderr logs,
- `logs/health-shard-N.json`: `leapcheck health` output,
- `logs/failed-runs-shard-N.txt`: `leapcheck runs --failed` output.

```bash
gh run download <run-id> -p 'traces-shard-*' -D traces/
leapcheck runs --db traces/traces-shard-0/data/shard-0.sqlite --failed
leapcheck health --db traces/traces-shard-0/data/shard-0.sqlite
gh run download <run-id> -n scan-plan -D plan/ && jq . plan/summary.json
```

There is no manual morning check any more: failures are retried automatically and repeated failures open an `ops-alert` issue (section 2a). Read the traces only when an alert asks for it.

### When the nightly fails
| Symptom | Likely cause | Action |
|---|---|---|
| `plan` failed at "Read the previous site build" | GitHub git unreachable | Re-run. Plan refuses to continue, because without the previous site it could not skip anything. |
| `plan` warns "could not resolve the latest version" | WordPress.org API slow or down | Nothing to do: those entries are retried next run (`unresolved_deferred` in `summary.json`). |
| `build` failed | engine does not compile | Fix on main; CI should have caught it. |
| A shard failed at "Fail shard if most scans failed" | network/WordPress.org outage or an engine bug | Retried once automatically (`Retry shard N`). If the retry fails too, read `logs/shard-N.jsonl`. The other shards are still published; this shard's entries keep their previous results and are retried next run. |
| `publish` failed at "Guards against a broken or shrinking site" | packages on the site fell more than 10%, or failed scans rose by more than 10% of the run's scans | Nothing was published. Compare `v1/_meta.json` of the run (log) with the live one; usually a WordPress.org or PyPI outage (failures) or a lost previous tree (packages). It clears by itself if the cause was transient; otherwise fix the cause. |
| `publish` failed at "Validate the generated site" | a required page or the sitemap is missing, or too many files | Nothing was published. Missing files: `leapcheck site` bug. Too many files: see section 6. |
| `Deploy check` failed | the host did not deploy the push within 30 min | Check the latest deployment on the host (Vercel → project → Deployments) and its error. |
| `plan` warns "could not resolve the latest version of pypi …" or "PyPI API failing" | pypi.org slow or down | Nothing to do: never-scanned packages are scanned (the engine resolves), published ones wait for the next run. |
| A `Python shard` failed | pypi.org / files.pythonhosted.org outage or an engine bug | Retried once (`Retry Python shard N`); read `logs/shard-py-N.jsonl` in `traces-shard-py-N`. WordPress results still publish. |
| `publish` failed: "sitemap lists /python/ pages although LEAPCHECK_INDEX_PYTHON=none" | `leapcheck site` ignored the Python index gate | Nothing published. Engine bug in `site.rs`; fix before the next run. |
| Shard warns "time budget reached" | shard too large | Fine once in a while (the rest is deferred to the next run). If it happens every night, raise the shard count (max 20). |
| A shard timed out (5.5 h) | one scan hung past the budget | Should not happen (budget 290 min + 20 min per scan); check `logs/shard-N.jsonl` for the last slug. |
| `publish` failed at "Start from the previous site's v1/ tree" | `site` branch unreachable | Re-run publish. It refuses to publish without the previous results (that would drop history). |
| `publish` failed at "Overlay" with duplicate files | two shards wrote the same path | Engine export wrote a file outside `/v1/{ecosystem}/{name}/`; fix export or the merge rule. |
| `publish` failed at "Overlay": "no new results from any shard" | every shard failed | See the shard logs; the current site stays live. |
| `publish` failed at "Validate output" | invalid JSON, HTML, symlinks or other files in `public/` before site generation | Engine export bug, or the `site` branch was edited by hand; nothing was published. |
| Plan says `0 of N entries to scan` | nothing new on WordPress.org | Normal; scan is skipped, the site is rebuilt and republished from the previous results. |
| Many `scan_failed` with `GET https://downloads.wordpress.org/...{slug}.{version}.zip: status code 404` | the release has no versioned zip (stable tag `trunk` or a differently named tag) and the plan did not get a `download_link` for it (API outage, pinned version) | Fixed for resolved entries by the release-zip path (section 2). A pinned version that 404s does not exist as a zip: remove or correct the pin. |
| `publish` red at "Validate the generated site": "over the host limit" | the site has more files than `MAX_SITE_FILES` (30,000) | Nothing is pushed (the live site stays as it is; new results are rescanned every night until this is fixed). Fix: bundle JSON per package (Next, item 2), or raise the limit after a measured deployment. |

Rollback: the `site` branch is force-pushed, so roll back on the host: in the Vercel dashboard open the project → Deployments → pick the previous production deployment → "Instant Rollback" / "Promote to Production". The scan never deletes previous deployments. Then fix the cause; the next run publishes again.

## 2a. Alerts, health check, accuracy gate, dependencies, plugin release (automatic)

| What | Workflow | When | On failure |
|---|---|---|---|
| Alert issue | `ops-alert.yml` | after every "Nightly scan" and "Site health" run | When a workflow fails **twice in a row** (this run and the previous scheduled/manual run on main), it opens ONE issue labelled `ops-alert`, or comments on the open one, with the run link, the failed jobs and steps, and the error annotations. GitHub emails the repository owner. The issue closes itself when the latest run of both workflows succeeds. Cancelled and skipped runs are ignored. |
| Live-site health | `site-health.yml` | daily 21:41 UTC, and manually | Home page 200 with content; `sitemap.xml` 200, valid `urlset` with URLs on the site host; 5 random sitemap URLs 200; `/v1/_meta.json` 200 with `generated_at` under 48 h; one plugin's `index.json` and latest result JSON. Second job: the security-support dates stated in `content/guides/*.md` and the site deadline in `engine/src/site.rs` must match the PHP release data (fails on drift, so an outdated date raises the alert). |
| Accuracy gate | `accuracy.yml` | every push / pull request touching `engine/**` or `tools/php/**` | Job "Golden corpus, Python (accuracy gate)": `cargo test --release golden_verdicts -- --ignored`, the 9 hand-checked PyPI releases in `engine/tests/golden/python/golden.json` (3.12/3.13/3.14 verdicts; network, about 1 min). Job "Golden corpus (accuracy gate)": scans the 45 hand-verified packages in `engine/tests/golden/golden.json` (PHP 8.4 verdicts; 4 in parallel, about 5-10 min) and fails on any verdict change. Exit 2 means a package could not be downloaded (rerun). Run locally: `engine/tests/golden/check.sh`. A deliberate verdict change (a verified fix) updates `golden.json` in the same commit. A known wrong verdict may be recorded as `"current"` next to the correct `"expected"`; it passes as a known gap until fixed. |
| Publish simulation | `publish-sim.yml` | every push / pull request touching `scan.yml`, `scan-shard.yml`, `engine/**`, `tools/php/**`, `plugin/**`, `content/**` or `lists/**` | `.github/scripts/publish_sim.sh` runs the publish job's own `run:` blocks (read from `scan.yml`, same env vars, artifacts emulated, push skipped) over three fixture nights: full from an empty site, incremental on top of it (checks index.json unions, pruned `older` versions, folded PyPI versions, counts), and a failure rise the guards must stop. Run locally after `cargo build --release` and the PHP tools install; `--prev DIR --shards DIR --stats DIR` replays one night on top of a real `site` tree (`git archive FETCH_HEAD v1`). |
| Licences | `ci.yml` job "Licences (cargo-deny)" | every push / pull request | `cargo-deny check licenses` with `deny.toml` (pinned release binary, SHA-256 verified). |
| Workflow lint | `ci.yml` job "Workflows (actionlint)" | every push / pull request | actionlint (pinned, SHA-256 verified), `bash -n` and `py_compile` of the helper scripts. |
| Dependencies | `.github/dependabot.yml` + `dependabot-automerge.yml` | weekly grouped updates (Monday) for cargo (`engine/`), composer (`tools/php/`) and GitHub Actions; merge check every 6 h | A Dependabot pull request is squash-merged only if every commit is Dependabot's, every update is `semver-patch` or `semver-minor`, every check run passed, the CI engine, licence and PHP-tool checks are present, the golden corpus passed when `engine/` or `tools/php/` changed, and GitHub reports it mergeable (`--match-head-commit`). Majors stay open for a person. A merged cargo or composer update triggers a full rescan the next night (the engine changed). |
| Plugin release | `plugin-release.yml` | tag `plugin-v<version>` | Checks the tag matches the plugin header version, lints, tests and builds the zip (artifact), then deploys `plugin/leapcheck/` to WordPress.org SVN with `10up/action-wordpress-plugin-deploy` (pinned SHA). **Inactive until the secrets exist:** without `SVN_USERNAME` and `SVN_PASSWORD` the deploy job is skipped with a notice. |

All third-party actions are pinned to full commit SHAs (comment = version); Dependabot keeps them current.

## 2b. What still needs a person

1. **An `ops-alert` issue arrives** (email): open the run link, use the failure table in section 3, fix the cause. The issue closes itself after the next green runs.
2. **Golden corpus fails on an engine change**: decide whether the new verdict is a regression (fix the engine) or a verified improvement (update `golden.json` in the same commit, with the reason in `why`).
3. **Major dependency updates** (Dependabot pull requests labelled as major groups): review and merge by hand.
4. **Plugin release**: after WordPress.org approves the plugin, add the repository secrets `SVN_USERNAME` and `SVN_PASSWORD` (Settings → Secrets and variables → Actions; optionally as secrets of the `wordpress-org` environment with a required reviewer), then release with `git tag plugin-v<version> && git push origin plugin-v<version>`.
5. **Host or limits change**: moving host (section 7), raising `MAX_SITE_FILES`, or the 60-day inactivity rule (GitHub disables schedules in a repository without activity for 60 days: re-enable them in the Actions tab; the weekly Dependabot merges normally keep the repository active).
6. **Dropping an old PHP target** (never automatic): edit `BASE_TARGETS` in `scan.yml`; the targets recorded in `_meta.json` are kept until then, so also run a manual full scan after the change.
7. **Wording in guides and the site** when a new PHP version appears: the dates are checked automatically, but sentences such as "the newest version" are not.

## 4. Secrets

The workflows use the built-in `GITHUB_TOKEN` with the smallest permissions per workflow or job: `contents: read` by default; `contents: write` only in the nightly `publish` job (pushes the `site` branch) and in `dependabot-automerge.yml` (merges Dependabot pull requests); `actions: read` in the job that finds failed shards; `issues: write` (plus `actions: read`, `checks: read`) in `ops-alert.yml`. The only stored secrets will be `SVN_USERNAME` and `SVN_PASSWORD`, used solely by the deploy step of `plugin-release.yml` (passed to the pinned deploy action as environment variables, never echoed; the build job only learns whether they exist). The host deploys that branch through its Git integration (Vercel: production branch `site`, framework preset "Other", no build or install command), so no host token is stored in GitHub.

If a secret is ever added: never print it, never pass it to steps that touch plugin code (plan and scan jobs), never add `pull_request_target` triggers to these workflows.

## 5. Security notes: plugin code is untrusted

Every plugin and theme we scan is third-party code we have not reviewed. Rules:

1. **Never executed, only parsed.** The engine reads files as bytes/text: regex signatures, tree-sitter parsing, and PHP_CodeSniffer/PHPCompatibility, which tokenises PHP without running it. No `php` on plugin files except `phpcs`; never `include`, `require`, `eval`, `composer install` or `npm install` inside a plugin folder; never run a plugin's own scripts, tests or build tools.
2. **Zip-slip protection.** When unpacking, reject any entry whose normalised path is absolute, contains `..`, or resolves outside the extraction folder; never follow or create symlinks from archive entries (skip them). Use the `zip` crate's `enclosed_name()` (or equivalent) and check the result against the target directory.
3. **Size and count limits** (zip-bomb protection). Proposed defaults, to be implemented in the engine and tuned from real data (UNVERIFIED values): max download 100 MB, max total uncompressed size 500 MB, max single file 50 MB, max 50,000 entries, max compression ratio 100:1 per entry. Stop and record the run as `unknown` with the reason when a limit is hit.
4. **Downloads only from the official registries over HTTPS** (`downloads.wordpress.org`, `api.wordpress.org`; for Python `pypi.org` JSON API and `files.pythonhosted.org`, where the engine checks the SHA-256 PyPI publishes). Python packages are parsed, never imported, built or installed; Python shards install no PHP tools and run no `pip`. Slugs and versions are validated (`^[a-z0-9][a-z0-9-]*$`, `^[A-Za-z0-9._-]+$`) before they reach a URL or a shell command; the scan workflow already does this for the slug list.
5. **Timeouts.** Each `scan-wp` call is wrapped in `timeout 20m` in CI; the engine should also time out the phpcs subprocess per plugin.
6. **Isolated, unprivileged runners.** Scans run on throwaway GitHub-hosted runners with a read-only `GITHUB_TOKEN` and no secrets. Workflow scripts never interpolate `${{ }}` expressions; inputs reach the shell only as environment variables, and list paths, slugs and versions are validated before use. Extract into a temp folder and delete it after the run.
7. **Output is data only.** Strings from plugin code (file names, messages, version strings) end up in JSON; the site and WordPress plugin must escape them when rendering. Before generating HTML, the publish job accepts only regular `.json` files under `v1/` (the previous site's `v1/` plus new shard output); anything else, including HTML and symlinks, stops the publish. HTML, the sitemap and host config are then written only by `leapcheck site`, which HTML-escapes plugin-derived text.
8. **Supply chain.** Workflows use only official or widely trusted actions, each pinned to a full commit SHA (`actions/checkout`, `actions/cache`, `actions/upload-artifact`, `actions/download-artifact`, `shivammathur/setup-php`, `dtolnay/rust-toolchain`, `10up/action-wordpress-plugin-deploy`); release binaries (cargo-deny, actionlint) are checked against a pinned SHA-256. Checkouts do not persist credentials. `cargo build --locked` and `composer.lock` pin dependencies. Composer runs with `--no-plugins`.
9. **We store results, not plugin code.** Plugin source is GPL and freely redistributable, but we keep only findings to stay small and clear.

## 6. Free-tier limits

Target cost: €0. Figures below are from public documentation as we understand it; re-check before relying on them (**UNVERIFIED** as of 2026-11-02).

### GitHub Actions (public repository, Free plan)
- Standard GitHub-hosted runners: free, no minute quota for public repos.
- Max job run time 6 h (shards stop at 5.5 h via `timeout-minutes: 330`); max workflow run time 35 days.
- Concurrent jobs on the Free plan: 20, so the scan caps shards at 20.
- Matrix: max 256 jobs per workflow run.
- Artifacts: retention set to 1 day (binary), 3 days (JSON), 14 days (traces) to stay tidy.
- Scheduled workflows in public repos are disabled automatically after 60 days without repository activity; re-enable in the Actions tab.
- The repository must stay **public** for free minutes. A private repo would consume the included minutes quickly.

### Measured scan time and sizing (2026-11-19)
Evidence (real GitHub-hosted runners, from the `traces-shard-*` SQLite of the full rescan run 44266514978 on 2026-11-18, 999 entries of the top 1,000 in 20 shards): 959 successful scans, mean **13.6 s** per plugin for all three targets (median 4.5 s, p90 33.5 s, p99 143 s, max 432 s for `surecart`), 3.6 runner-hours of scanning in total. Shards of ~50 entries took 8–17 min wall time including ~1 min of setup. Adding the 1 s pause and per-entry overhead gives **~15 s per entry** as the sizing figure. A local cross-check of 15 corpus plugins (same binary, 4 vCPU machine) gave the same picture: small plugins 2–5 s, large ones 30–150 s (table in the change log entry for v3). Themes were not measured in CI; two local theme scans took 3.6 s and 8.3 s (UNVERIFIED as a theme average). The top 1,000 are on average larger than plugins ranked 1,001–5,000, so 15 s is conservative for the new entries.

Sizing for top 5,000 plugins + top 500 themes (5,500 entries):

| Run | Entries | Runner-hours (×15 s) | Per shard at 10 shards | Fits one night? |
|---|---|---|---|---|
| First run after adding the lists (incremental: the ~950 already published are skipped) | ~4,550 | ~19 h | ~1.9 h | yes, budget is 290 min per shard |
| Full rescan (engine change or `force_full`) | 5,500 | ~23 h | ~2.3 h | yes |
| Typical incremental night (new releases, ~5% per night seen on the top 1,000) | ~275 | ~1.2 h | ~7 min | yes |

So the first full coverage of 5,000 + 500 takes **one nightly run** at the default 10 shards (capacity 10 × 290 min ≈ 48 runner-hours per run, about twice what is needed). If a run is slower than measured, the time budget defers the rest and the next night finishes it (at most 2 runs unless scans are 2× slower than measured). 20 shards would halve wall time but leave no Free-plan job slots for CI during the run; not needed at this size. Shards are assigned by slug index modulo N, so they are balanced by count (455–456 entries each in the planned first run); one shard can still draw several of the slowest plugins (max 7 min each), which is far inside the budget.

60k goal (UNVERIFIED extrapolation): 60,000 × 15 s ≈ 250 runner-hours for a full pass, i.e. ~5 nights at 10 shards or ~2.6 nights at 20; incremental nights after that stay small. The host file limit (below) is the binding constraint long before runner time.

The version lookup costs about one API request per 250 entries plus one per entry not in the popular pages (the local dry run for 5,500 entries made 22 page requests, 0 per-slug lookups, in 31 s).

### Vercel (Hobby plan)
- **Hobby is for personal, non-commercial use only.** LeapCheck plans paid tiers, so this needs an owner decision: stay on Hobby only while the project is non-commercial, move to a Pro plan (paid), or use a free alternative (section 7). Because the output is plain static files on a git branch, switching hosts needs no workflow change.
- Bandwidth: 100 GB/month on Hobby (UNVERIFIED, recheck).
- Deployments: 100 per day; the nightly uses 1 (one push to `site`) (UNVERIFIED, recheck).
- **Files per deployment: UNVERIFIED.** The official docs could not be opened from our environment on 2026-11-19 (vercel.com not reachable from the build sandbox). What search results show: a Vercel limits page states "the maximum number of files that can be uploaded when creating a CLI Deployment is 15,000 for source files"; an older copy listed 10,000 source files and 16,000 build output files; a Vercel changelog entry "CLI deployment limits removed" (dated June 2026 by a mirror) may have lifted CLI-specific limits, but it is not clear whether that covers file counts or Git deployments. Our deployment is a Git deployment with no build step, so every file on the `site` branch is a source file. **Measured on 2026-11-21:** Git deployments of this static site with 18,788 and 32,114 files both succeeded (temporary test branch). We now guard at **30,000** (`MAX_SITE_FILES` in `scan.yml`; the publish step warns above 80% and, above it, does not push). At about 275 new files per night that leaves several months before per-package bundles (Next, item 2) are needed.

File count (measured on the `site` branch of run 44504861180: 3,065 files for 960 plugins / 1,100 versions = 972 HTML + 2,061 JSON + a few static files):

| Coverage | HTML | JSON (index + one per version) | Total | Under 15,000? |
|---|---|---|---|---|
| Today (960 plugins) | 972 | 2,061 | 3,065 | yes |
| 5,000 plugins + 500 themes, first run (1.15 versions per package as today; theme pages not rendered yet) | ~5,010 | ~11,800 | **~16,800** | **no** |
| Same, with theme pages (Next, item 1) | ~5,510 | ~11,800 | ~17,300 | no |
| One month later (~5% new versions per night ≈ +275 JSON per night) | ~5,510 | ~20,000 | ~25,500 | no (also over Cloudflare Pages' 20,000) |

So 5,500 packages with one JSON file per version do **not** fit, and per-version files grow every night. Plan (Next, item 2): bundle JSON per package, which makes the count 1 HTML + 1 JSON per package (~11,000 files for 5,500, independent of version history). Until that lands, expect the first runs after the list expansion to exceed the limit; the `site` branch keeps the full results either way, and the live site stays on the last accepted deployment.

### File count with Python (measured 2026-11-30)
- **Now:** live `site` branch after run 46410744290 (full scan, targets 8.3-8.6): **17,925 files** (5,000 plugins, 499 themes, 6,882 version JSON). The current engine regenerates the same tree (checked locally: 17,804 from the 2026-11-29 tree + 2 plugin zips).
- **Per Python package (before BE-9):** exactly 3 files (`v1/pypi/{name}/{version}.json`, `index.json`, `/python/{name}/index.html`; measured on six, requests, packaging), plus `/python/page/{2..4}/`.
- **Projected first night with 2,000 packages:** 17,925 + 6,000 + 3 = **~23,930** (80% of the 30,000 guard, under the 27,000 trigger in `docs/ops/python-scan.md`). **Decision: wire all 2,000 now, no file reduction**; Python does not push us over, and no existing public URL changes.
- **Growth (the real constraint):** WordPress +118 version JSON on the night of 2026-11-30 (Nov 21-29 history: ~130/night); PyPI: 92 releases in 30 days on a 100-package sample (every 20th of the list), i.e. at most ~60/night for 2,000 (includes pre-releases, which are not scanned). So ~190 files/night: the 80% warning fires almost at once, **27,000 is reached around mid-December and 30,000 around 1 January**, after which publish stops (live site stays on the last build).
- **Levers, in order:** (1) one JSON per Python package (`/v1/pypi/{name}/index.json` holding all versions): the Python API is not public yet, so this changes no live URL if it lands **before the first publish that includes Python, or at least before old per-version Python files are relied on**; it saves ~2,000 files now and all Python growth (engine export + site link + `docs/07-interfaces.md`; not an ops change); (2) the same bundling for WordPress (section 8, item 2), needed by early January regardless of Python; (3) stopgap: set `PY_MAX_RANK: "1000"` in `scan.yml` (removes nothing already published; new results stop for ranks 1,001-2,000).

### File count after compaction (BE-9, measured 2026-11-30)
- `leapcheck site` now keeps a `{version}.json` only for the newest 2 versions of each WordPress package (`KEEP_VERSIONS` in `engine/src/compact.rs`; older ones are summarised in `index.json` `older` and `v1/_older-versions.json`) and folds PyPI into one `index.json` per package. Each build records `file_count` (total, growth, ceiling, builds to the guard) in `v1/_meta.json`.
- On the live tree of run 46410744290: **17,925 → 17,832 files** (94 version files pruned, 1 archive file added; HTML unchanged). Python adds 2 files per package (~4,004 for 2,000), and PyPI releases add no files.
- **90-day projection with Python** (Monte Carlo per package, release rates from the Nov 16-30 version history, ~130 WordPress versions/night): **~27,800** (range 26,500-29,000 across rate assumptions). Ceiling with today's lists: 31,545 at N=3 (guard reached around day 170), 26,287 at N=2 (never reached). `KEEP_VERSIONS` is 2 (decided 2026-11-30), so the ceiling stays under the guard.

## 7. Fallback host: Cloudflare Pages (steps only, not set up)

Use this if the Vercel Hobby non-commercial rule (or a limit) forces a move. Needs the owner's decision and a Cloudflare account (free plan); nothing is set up today. Limits **UNVERIFIED** (from public docs as of 2026-11; recheck): free plan 500 builds per month (one per push, nightly uses ~31), 20,000 files per site, 25 MiB per file. The 20,000-file limit is the binding one: check `find public -type f | wc -l` (or `counts` in `v1/_meta.json`) before moving.

1. Engine (one-time change in `leapcheck site`): also write a Cloudflare `_headers` file next to `vercel.json` with the same headers (`/v1/*`: `Cache-Control: public, max-age=3600`, `Access-Control-Allow-Origin: *`, `X-Content-Type-Options: nosniff`; `/*`: `X-Content-Type-Options: nosniff`, `Referrer-Policy: strict-origin-when-cross-origin`). Pages serves `/plugins/x/index.html` at `/plugins/x/` without extra config, which matches the trailing-slash URLs. No workflow change is needed for it: the publish validation runs before `leapcheck site`, so files written by the engine are not rejected.
2. Cloudflare dashboard → Workers & Pages → Create → Pages → Connect to Git → authorise the GitHub app for this repository only (read access).
3. Project settings: production branch `site`; framework preset None; build command empty (or `exit 0` if a command is required); build output directory `/`. Disable preview deployments for other branches (Settings → Builds → Branch control: production branch only), so source branches are never deployed.
4. Run "Nightly scan" manually (deploy = yes) or wait for the next run; the push to `site` triggers the Cloudflare build. Check `https://<project>.pages.dev/v1/_meta.json` and a plugin page.
5. Pass `--base-url https://<new-domain>` to `leapcheck site` in `scan.yml` (canonical links and sitemap), and update the URL the WordPress plugin fetches from.
6. Point the custom domain (if any) to Pages, then remove the Vercel project. Exit plan: the same `site` branch works on GitHub Pages too (Settings → Pages → Deploy from branch `site`, root), with no custom headers.

## 8. Next

### 1. Theme pages in `leapcheck site` (spec for the engine; `engine/src/site.rs` is not changed by ops)
Today `site::load()` reads only `v1/wordpress-plugin/`, so the 500 themes get JSON under `v1/wordpress-theme/` but no HTML page, no directory entry and no sitemap entry (checked 2026-11-19: a site build from plugin + theme JSON wrote pages only under `plugins/`). Required behaviour:

1. **Load both ecosystems.** `load()` iterates `v1/wordpress-plugin/` and `v1/wordpress-theme/`; `Pkg` gets a `kind` (`plugin` | `theme`). Same parsing, same "latest = last version in sorted `index.json`", same history.
2. **URLs, separate namespace** (a plugin and a theme may share a slug): theme page `themes/{slug}/index.html` → `/themes/{slug}/`; directory `themes/index.html` → `/themes/`. Plugin URLs do not change. Never write a theme page under `plugins/`.
3. **Page content** = the plugin page template with the kind-specific strings:
   - title: `Is {name} theme compatible with PHP 8.4? …` (same four verdict variants), H1 `Is the {name} theme compatible with PHP 8.4?`; description says "theme";
   - breadcrumb `Home › Themes › {name}` (and the JSON-LD `BreadcrumbList` item 2 = `Themes`, `{base}/themes/`);
   - raw data link `/v1/wordpress-theme/{slug}/{version}.json`;
   - JSON-LD `about.url` = `https://wordpress.org/themes/{slug}/`;
   - "What to do next": "Update the {name} theme…", support forum `https://wordpress.org/support/theme/{slug}/`; the "unknown" text says "theme";
   - not-affiliated line: "Not affiliated with the author of the {name} theme."
   - all theme-derived text HTML-escaped exactly like plugin text (`esc()`), JSON-LD `</` escaped.
4. **Indexing gate:** same rule and same `LEAPCHECK_INDEX_PLUGINS` switch as plugin pages. Since 2026-12-04 (accuracy gate passed) the default is `all`: every plugin and theme page with a verdict is indexable, closed packages and `/python/` stay noindex; set `compatible` or `none` to close it again.
5. **Directory page** `/themes/`: same table as `/plugins/` (Theme, Version, PHP 8.4), sorted by active installs. Header nav gets a "Themes" link after "Plugins".
6. **Libraries page:** a bundling theme links to `/themes/{slug}/`, not `/plugins/{slug}/`.
7. **Home page:** counts read "{p} plugins and {t} themes scanned for PHP 8.4"; the search box may stay plugin-only for now.
8. **Size:** `/plugins/index.html` is 172 KB for 964 rows, so ~0.9 MB at 5,000. Either paginate (500 rows per page, `plugins/page/2/`, … each counts as one file) or list the top 500 and link the rest from `/libraries/` and search. Either way add the page count to the file-count budget (section 6).
9. **Tests:** a fixture with one plugin and one theme of the same slug produces two pages at different URLs; a theme page contains `/v1/wordpress-theme/` and `wordpress.org/themes/`; nothing theme-related is written under `plugins/`; escaping test with a malicious theme name.
No workflow change is needed: publish already merges `v1/wordpress-theme/` and runs `leapcheck site` last.

### 2. Fit the host file limit: one JSON file per package (engine + WordPress plugin + interfaces doc)
Needed before (or right after) the first 5,000 + 500 run, see the file-count table in section 6.
- `leapcheck export` writes `v1/wordpress-{kind}/{slug}.json` = today's `index.json` fields plus `results: {version: <today's per-version document>}` for every version, and stops writing `{slug}/index.json` and `{slug}/{version}.json`. Count: 1 JSON + 1 HTML per package = ~11,000 files for 5,500, growing with packages only, not with versions. Measured per-version JSON today: mean 15.6 KB, median 1.5 KB, max 437 KB, so bundles stay small; if a bundle passes ~1 MB, keep full findings only for the latest 3 versions and verdict + counts for older ones.
- Publish merge (`scan.yml`, ops): replace the `index.json` union with a per-package merge of `results` (new shard wins per version), then the same validation.
- WordPress plugin: fetch `/v1/wordpress-{kind}/{slug}.json` and pick the installed version locally (also one request per package instead of two). Keep serving the old paths during a transition only if the file budget allows; otherwise switch in one release.
- Site generator: read the bundles.
- Contract change: update `docs/07-interfaces.md` first.
- Beyond ~7,000 packages even this passes 15,000 files (2 per package); for the 60k goal the options are a prefix-bundled JSON API (`v1/wordpress-plugin/_by-prefix/{aa}.json`) plus HTML pages only for packages above an install threshold, or a host without a per-deployment file cap (owner decision; GitHub Pages' limits are UNVERIFIED).

### 3. Engine: download from the API's `download_link`
`scan-wp` builds `https://downloads.wordpress.org/{kind}/{slug}.{version}.zip`, which 404s for ~12% of popular plugins (section 2). Fix in `engine/src/main.rs`: read `download_link` in `wp_info()` and use it when the requested version equals the API's version (validate host `downloads.wordpress.org` and path `/{kind}/{slug}…zip`); keep the constructed URL for pinned older versions. Then remove the release-zip path from `scan.yml` (the scan-dir results also lack the display name and install count). An engine change triggers a full rescan (~23 runner-hours, one night).

### 5. Site generator: read the PHP release data (engine change)
The nightly publishes `v1/php-versions.json` (section 2) before `leapcheck site` runs, but the generator still has the PHP 8.2 deadline and the three displayed targets as constants (`DEADLINE`, `TARGETS` in `engine/src/site.rs`), and the guides state dates in prose. Until the generator reads `v1/php-versions.json` (deadline = `security_support_until` of the branch going out of support; displayed targets = `_meta.json` `targets`), the daily facts check in `site-health.yml` catches any date that disagrees with php.net / endoflife.date and raises the alert.

### 4. Observations to follow up
- Scheduled runs start hours late: cron is 02:17 UTC, but the last runs started at 10:10–10:43 UTC (GitHub delays scheduled workflows under load; cause UNVERIFIED). Harmless for a nightly, but do not schedule anything that assumes the scan finished by a fixed time.
- `actionlint` now runs in CI (job "Workflows (actionlint)").

## 9. Change log
- 2026-11-30: v6: Python (PyPI) wired into the nightly: own shard matrix and retry, PyPI version lookup, incremental by version, separate `python_mode` / `python_engine_sha` / `python_targets`, path split between PHP and Python engine files (`site.rs` excluded from both), per-ecosystem guards and stats, `/python/` kept out of search (`LEAPCHECK_INDEX_PYTHON=none`, enforced by a sitemap check), Python golden set in the accuracy gate, list shape check in CI. File count measured and projected (section 6).
- 2026-11-29: v5: self-healing nightly (per-package retries, failed shards rerun once, publish guards and lease push, nightly rebuild with nothing new, deploy check), `ops-alert` issue after two failures in a row, daily live-site health and PHP-facts check, golden-corpus accuracy gate (45 packages), PHP scan targets and dates from php.net / endoflife.date with a checked-in fallback, Dependabot with gated auto-merge of patch/minor updates, cargo-deny licence check and actionlint in CI, WordPress.org plugin release workflow (inactive until secrets are added), all actions pinned to commit SHAs.
- 2026-11-02: v1: CI, nightly sharded scan, Vercel deploy, security notes.
- 2026-11-04: aligned with the real CLI (`--db` on every subcommand, comma-separated `--target`); one shard simulated locally end to end (akismet 5.7.2 compatible, tablepress 1.9.2 breaks: 5 errors, 8 warnings).
- 2026-11-16: v2: incremental nightly scans (skip versions already on the `site` branch; publish overlays the previous `v1/`), `force_full` input and automatic full rescan after engine changes (`v1/_meta.json`), optional theme list, per-shard time budget with deferral, publish survives failed shards, no host secrets (Git deploy of `site`), Cloudflare Pages fallback steps.
- 2026-11-21: v4: file-count limit measured (32,114 files deployed); guard raised to 30,000; 5,000-plugin and 500-theme lists enabled.
- 2026-11-19: v3: lists grown to the top 5,000 plugins and top 500 themes (WordPress.org API, browse popular). Last run's 40 `scan_failed` were all download 404s of `{slug}.{version}.zip` for releases without a versioned zip (none were closed plugins, timeouts, oversized zips or phpcs errors); the plan now keeps `download_link` and the scan uses it (release-zip path). Measured scan time from CI traces (mean 13.6 s per plugin, 3 targets) and sized the run: one night at 10 shards. Manual-run shard default 4 → 10. File-count guard before deploy (`MAX_SITE_FILES`). Local timings (s, 3 targets): akismet 5.7.2 3.0, classic-editor 1.7.0 1.7, duplicate-post 4.7 2.5, redirection 4.0 2.2, contact-form-7 5.1 2.5, limit-login-attempts-reloaded 3.4.0 4.9, wordpress-seo 28.8 33.7, elementor 4.3.6 148.9, woocommerce 3.5.0 49.4, jetpack 6.5.2 47.9, updraftplus 1.16.0 30.4, mailpoet 5.44.0 54.4, wordfence 7.1.17 12.8, tablepress 1.9.2 7.5, gmail-smtp 1.1.9 11.3 (mean 27.5 s, median 11.3 s; the corpus is weighted towards large plugins). Theme pages, per-package JSON bundles and the engine download fix are specified under Next.
