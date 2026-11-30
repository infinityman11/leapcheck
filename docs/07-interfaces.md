# Interfaces: the contracts every team builds against

## Engine CLI (Rust binary `leapcheck`)
```
leapcheck scan-wp   --slug <plugin-slug> [--version <v>] [--kind plugin|theme] --target <php-version> [--db data/leapcheck.sqlite]
leapcheck scan-dir  --path <dir> --name <name> --version <v> --ecosystem <eco> --target <php-version>   # --ecosystem pypi takes Python targets (3.13)
leapcheck scan-pypi --name <pypi-name> [--version <v>] [--target 3.12,3.13,3.14] [--rank <n>]            # pure-Python wheel, else sdist, from files.pythonhosted.org
leapcheck export    --out <dir>               # writes static JSON (below) for every stored result (PyPI: per-version documents only, folded by `site`)
leapcheck runs      [--id <run-id>] [--failed] # trace viewer: list runs or show one run's steps
leapcheck health                               # daily health report (JSON): runs, failure rate, top errors, slowest steps
leapcheck site      --out <dir> [--base-url URL] # compacts the JSON in <dir> (below), then builds the static website (HTML pages, sitemap) from it
```
Logs: one JSON object per line on stderr: `{"ts","level","run_id","step","msg","attrs"}`.

## Static result files (the "API"), served from Vercel
Path: `/v1/{ecosystem}/{name}/{version}.json`, e.g. `/v1/wordpress-plugin/contact-form-7/5.1.json`
(WordPress plugins and themes; PyPI has one file per package, see below).
Index: `/v1/{ecosystem}/{name}/index.json` lists the scanned versions and the latest one.

**Kept versions (WordPress).** A `{version}.json` file exists only for the newest 2 scanned versions of a
package (`KEEP_VERSIONS` in `engine/src/compact.rs`). `versions` lists exactly those versions, oldest first, so a
client choosing from `versions` never requests a missing file. Older scanned versions are listed under `older`
(oldest first) with their verdict summary, no findings:

```json
{"schema": 1, "ecosystem": "wordpress-plugin", "name": "contact-form-7",
 "versions": ["5.9", "6.0", "6.1"], "latest": "6.1",
 "older": [{"version": "5.1", "scanned_at": "2026-11-16T03:00:00Z", "engine_version": "0.1.0",
            "targets": {"php:8.4": {"verdict": "breaks", "errors": 2, "warnings": 1}}}]}
```
`older` is optional (absent when nothing was pruned). The same summaries, for every package, are in
`/v1/_older-versions.json` (`{"schema": 1, "keep_versions": 3, "wordpress-plugin": {"<slug>": {"<version>": summary}}, "wordpress-theme": {...}}`).

```json
{
  "schema": 1,
  "ecosystem": "wordpress-plugin",
  "name": "contact-form-7",
  "version": "5.1",
  "scanned_at": "2026-11-02T12:00:00Z",
  "engine_version": "0.1.0",
  "display_name": "Contact Form 7",
  "active_installs": 10000000,
  "targets": {
    "php:8.4": {
      "verdict": "compatible | issues | breaks | unknown",
      "errors": 0,
      "warnings": 2,
      "findings": [
        {"rule_id": "...", "severity": "error|warning", "confidence": "high|medium|low",
         "message": "...", "file": "includes/mail.php", "line": 161, "component": null,
         "analyzer": "php:phpcompatibility"}
      ]
    }
  },
  "components": [
    {"name": "phpmailer", "version": "5.2.7", "kind": "php", "path": "lib/PHPMailer",
     "detection": "signature", "known_vulnerabilities": 0}
  ],
  "requirements": [
    {"name": "gd", "evidence_file": "inc/image.php", "evidence_line": 40}
  ]
}
```
Severities: `error` (breaks on target), `warning` (deprecated, still runs), `info` (guarded legacy code: only runs when the old feature exists, e.g. inside `function_exists()`/`extension_loaded()`/a PHP version check, so it is skipped on newer PHP; not counted in the verdict).

Verdict rules: `breaks` = ≥1 error · `issues` = only warnings (deprecations; still runs) · `compatible` = none · `unknown` = could not scan (e.g. encoded files).
Targets in phase 1: `php:8.3`, `php:8.4`, `php:8.5`; newer PHP branches are added by the nightly scan from `lists/php-versions.json` (the site labels targets newer than `engine/rules/php-rule-coverage.json` as "early results"). Python: `python:3.12`, `python:3.13`, `python:3.14`.

### PyPI results: `/v1/pypi/{name}/index.json`
One file per package holding every scanned version with its full result document:

```json
{"schema": 1, "ecosystem": "pypi", "name": "typing-extensions",
 "versions": ["4.15.0", "4.16.0"], "latest": "4.16.0",
 "results": {"4.15.0": {...}, "4.16.0": {...}}}
```
Each `results` entry is the same document as above. There are no `/v1/pypi/{name}/{version}.json` files.
`name` is the PEP 503 normalised project name (lower case, runs of `-_.` become `-`), for example
`/v1/pypi/typing-extensions/index.json`. `active_installs` is `null`. An extra, optional `metadata` object holds
ecosystem facts (it may appear for any ecosystem later; readers must ignore unknown keys):

```json
"metadata": {"rank": 8, "requires_python": ">=3.10", "python_classifiers": ["3.12", "3.13"],
             "summary": "Python HTTP for Humans.", "artifact": "wheel", "artifact_file": "requests-2.34.2-py3-none-any.whl"}
```

Python findings use `analyzer: "python:stdlib-rules"` and rule IDs from `engine/rules/python-stdlib.json`
(`python.removed.<path>`, `python.removed.method.<name>`, `python.deprecated.<path>`), plus
`python.metadata.requires-python` (error: the declared Requires-Python caps the version below the target, so pip
will not install this release there). `info` covers: guarded code (`try/except ImportError`, `sys.version_info`
checks, `hasattr()`, `if TYPE_CHECKING:`, `if __name__ == "__main__":`) and removed modules put back by a declared
dependency (for example `legacy-cgi`). `components[]` lists vendored copies (`kind: "python"`,
`detection: "vendored-dir"`, e.g. `pip/_vendor/rich`); errors only inside them give the verdict `issues`, as for PHP.

### Build metadata: `/v1/_meta.json`
Written by the nightly publish (engine commit, targets, scan counts). `leapcheck site` adds `file_count`:

```json
"file_count": {"total": 17830, "v1": 12290, "html": 5537, "other": 3, "keep_versions": 3,
               "ceiling": 27539, "previous": 17923, "growth": -93, "guard": 30000, "builds_to_guard": null}
```
`total` counts every file in the output when `site` finishes (the nightly publish adds the plugin download, 2 files,
afterwards). `ceiling` is the total once every current WordPress package has `keep_versions` version files: the
most today's packages can reach. `previous` is the prior build's `total` (from the JSON file named by
`LEAPCHECK_PREV_META`, else the `file_count` already in `_meta.json`); `growth` = `total - previous`;
`builds_to_guard` = builds left before `guard` (env `MAX_SITE_FILES`, default 30000) at that growth, `null` when
not growing or unknown.

## Hidden-library rule files (data, not code): `engine/rules/`
- `php-signatures.json`: `[{"name","match_file_regex","version_regex","notes"}]`. `version_regex` has one capture group for the version.
- `php-extensions.json`: `[{"extension","patterns":[regex…]}]`, e.g. gd → `\bimagecreate\w*\s*\(`.
- `python-stdlib.json`: removed and deprecated Python standard-library modules and APIs: `[{"id","path"|"method","severity","since","deprecated_since"?,"provided_by"?,...}]`. Format: `engine/rules/README.md`.
- `php-rule-coverage.json`: `{"full_coverage_through": "8.5"}`; site-only, marks newer PHP targets as early results.
- `retire-jsrepository.json`: open data from RetireJS (Apache-2.0) for minified JS library detection and known vulnerabilities.

## WordPress plugin → result files
1. The plugin reads installed plugins and themes (slug + version) and the current PHP version.
2. **Only after the site owner opts in**, it fetches each `/v1/.../{version}.json` (plain GET, no site data sent).
   If that file is missing it reads `index.json` and uses the closest version from `versions` (never from `older`).
3. Missing file → the plugin shows "not in database yet" (custom/premium code) and offers a local scan later.
4. It shows the verdict per target PHP version, using the UX copy in `docs/product/`.
