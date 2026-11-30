//! Keeps the published JSON tree small, so the site's file count stays bounded as packages release
//! new versions. Runs at the start of `leapcheck site`, i.e. after the previous build's v1/ tree and
//! the new scan results have been merged into the output directory.
//!
//! - WordPress plugins and themes: a per-version file is kept only for the newest [`KEEP_VERSIONS`]
//!   versions. Older versions are listed in the package's index.json under `older` with their verdict
//!   summary; `versions` lists exactly the versions that have a file, so a client picking a version
//!   from `versions` never requests a pruned file. The summaries are also kept in [`OLDER_FILE`],
//!   because the nightly merge replaces a package's index.json with the one from the new scan.
//! - PyPI: one file per package. Per-version documents written by `leapcheck export` are folded into
//!   index.json (`results` keyed by version) and removed.
//!
//! After the site is written, [`file_count`] records the size of the output in v1/_meta.json.

use anyhow::{Context, Result};
use serde_json::{json, Map, Value};
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Per-version result files kept per WordPress package (newest first).
pub const KEEP_VERSIONS: usize = 2;
/// Verdict summaries of pruned WordPress versions, per ecosystem and package.
pub const OLDER_FILE: &str = "v1/_older-versions.json";
/// Files per deployment the host accepts (guard used by the nightly publish; override: MAX_SITE_FILES).
pub const DEFAULT_MAX_SITE_FILES: u64 = 30_000;
const WP_ECOS: [&str; 2] = ["wordpress-plugin", "wordpress-theme"];

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// WordPress per-version files removed (summarised in index.json).
    pub pruned: usize,
    /// PyPI per-version files folded into index.json.
    pub folded: usize,
}

fn ver_cmp(a: &str, b: &str) -> Ordering {
    crate::detect::ver_cmp(a, b).then_with(|| a.cmp(b))
}

fn warn(msg: &str, dir: &Path) {
    eprintln!("{}", json!({"level": "warn", "step": "compact", "msg": msg, "attrs": {"dir": dir.display().to_string()}}));
}

/// Package directories of one ecosystem, sorted (deterministic output).
fn package_dirs(out: &Path, eco: &str) -> Vec<(String, PathBuf)> {
    let Ok(rd) = std::fs::read_dir(out.join("v1").join(eco)) else { return vec![] };
    let mut v: Vec<(String, PathBuf)> = rd
        .flatten()
        .filter(|e| e.file_type().map(|t| t.is_dir()).unwrap_or(false))
        .filter_map(|e| Some((e.file_name().to_str()?.to_string(), e.path())))
        .filter(|(n, _)| crate::site::valid_slug(n))
        .collect();
    v.sort();
    v
}

/// `{version}.json` files of a package directory (index.json excluded), by version.
fn version_files(dir: &Path) -> BTreeMap<String, PathBuf> {
    let Ok(rd) = std::fs::read_dir(dir) else { return BTreeMap::new() };
    rd.flatten()
        .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            let v = name.strip_suffix(".json")?.to_string();
            (v != "index" && crate::pypi::valid_version(&v)).then(|| (v, e.path()))
        })
        .collect()
}

fn read_json(p: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(p).ok()?).ok()
}

fn write_json(p: &Path, v: &Value) -> Result<()> {
    std::fs::write(p, serde_json::to_vec(v)?).with_context(|| format!("writing {}", p.display()))
}

/// Verdict summary of one version document: what a client needs to show a verdict per target.
pub fn summary(doc: &Value) -> Value {
    let mut targets = Map::new();
    if let Some(ts) = doc["targets"].as_object() {
        for (t, r) in ts {
            targets.insert(t.clone(), json!({"verdict": r["verdict"], "errors": r["errors"], "warnings": r["warnings"]}));
        }
    }
    json!({"version": doc["version"], "scanned_at": doc["scanned_at"], "engine_version": doc["engine_version"], "targets": targets})
}

/// Prune and fold the merged v1/ tree in `out`. Idempotent.
pub fn compact(out: &Path) -> Result<Stats> {
    compact_with(out, KEEP_VERSIONS)
}

pub fn compact_with(out: &Path, keep: usize) -> Result<Stats> {
    let keep = keep.max(1);
    let mut stats = Stats::default();
    let archive_path = out.join(OLDER_FILE);
    let mut archive = read_json(&archive_path).filter(Value::is_object).unwrap_or_else(|| json!({}));
    let mut to_delete: Vec<PathBuf> = vec![];
    let mut wp_present = false;
    for eco in WP_ECOS {
        let dirs = package_dirs(out, eco);
        wp_present |= !dirs.is_empty();
        let mut eco_archive = archive[eco].as_object().cloned().unwrap_or_default();
        // Packages no longer on the site lose their archived summaries.
        eco_archive.retain(|slug, _| dirs.iter().any(|(n, _)| n == slug));
        for (slug, dir) in dirs {
            let Some(mut idx) = read_json(&dir.join("index.json")).filter(Value::is_object) else { continue };
            let files = version_files(&dir);
            let mut older: BTreeMap<String, Value> = BTreeMap::new();
            for src in [idx.get("older").cloned().unwrap_or(Value::Null), eco_archive.get(&slug).cloned().unwrap_or(Value::Null)] {
                let entries: Vec<Value> = match src {
                    Value::Array(a) => a,
                    Value::Object(m) => m.into_iter().map(|(v, mut s)| { s["version"] = json!(v); s }).collect(),
                    _ => vec![],
                };
                for s in entries {
                    if let Some(v) = s["version"].as_str().filter(|v| crate::pypi::valid_version(v)) {
                        older.insert(v.to_string(), s.clone());
                    }
                }
            }
            let mut have: Vec<&String> = files.keys().collect();
            have.sort_by(|a, b| ver_cmp(b, a)); // newest first
            let mut kept: Vec<String> = vec![];
            for v in have {
                if kept.len() < keep {
                    kept.push(v.clone());
                    continue;
                }
                match read_json(&files[v]) {
                    Some(doc) => {
                        older.insert(v.clone(), summary(&doc));
                        to_delete.push(files[v].clone());
                        stats.pruned += 1;
                    }
                    // Never drop what cannot be summarised: keep the file listed.
                    None => {
                        warn("unreadable version file kept", &files[v]);
                        kept.push(v.clone());
                    }
                }
            }
            for v in &kept {
                older.remove(v);
            }
            kept.sort_by(|a, b| ver_cmp(a, b));
            let mut older_list: Vec<Value> = older.into_values().collect();
            older_list.sort_by(|a, b| ver_cmp(a["version"].as_str().unwrap_or(""), b["version"].as_str().unwrap_or("")));
            idx["latest"] = kept.last().map_or(Value::Null, |v| json!(v));
            idx["versions"] = json!(kept);
            if older_list.is_empty() {
                idx.as_object_mut().map(|m| m.remove("older"));
                eco_archive.remove(&slug);
            } else {
                let by_version: Map<String, Value> = older_list
                    .iter()
                    .map(|s| {
                        let mut s = s.clone();
                        let v = s.as_object_mut().and_then(|m| m.remove("version")).and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
                        (v, s)
                    })
                    .collect();
                eco_archive.insert(slug.clone(), Value::Object(by_version));
                idx["older"] = json!(older_list);
            }
            write_json(&dir.join("index.json"), &idx)?;
        }
        archive[eco] = Value::Object(eco_archive);
    }
    // The archive is written before any file is removed: an interrupted run loses nothing.
    if wp_present || archive_path.exists() {
        archive["schema"] = json!(1);
        archive["keep_versions"] = json!(keep);
        std::fs::create_dir_all(out.join("v1"))?;
        write_json(&archive_path, &archive)?;
    }
    for p in to_delete {
        std::fs::remove_file(&p).with_context(|| format!("removing {}", p.display()))?;
    }
    stats.folded = fold_pypi(out)?;
    Ok(stats)
}

/// One index.json per PyPI package holding every scanned version's full document.
fn fold_pypi(out: &Path) -> Result<usize> {
    let mut folded = 0;
    for (name, dir) in package_dirs(out, "pypi") {
        let idx = read_json(&dir.join("index.json")).filter(Value::is_object).unwrap_or_else(|| json!({}));
        let mut results: BTreeMap<String, Value> = idx["results"]
            .as_object()
            .map(|m| m.iter().filter(|(v, d)| crate::pypi::valid_version(v) && d.is_object()).map(|(v, d)| (v.clone(), d.clone())).collect())
            .unwrap_or_default();
        let mut done = vec![];
        for (v, p) in version_files(&dir) {
            match read_json(&p).filter(Value::is_object) {
                Some(doc) => {
                    results.insert(v, doc); // a newer scan of the same version replaces the stored one
                    done.push(p);
                }
                None => warn("unreadable version file kept", &p),
            }
        }
        if results.is_empty() {
            continue;
        }
        let mut versions: Vec<&String> = results.keys().collect();
        versions.sort_by(|a, b| ver_cmp(a, b));
        let latest = versions.last().map(|v| v.to_string());
        let doc = json!({"schema": 1, "ecosystem": "pypi", "name": name, "versions": versions, "latest": latest, "results": results});
        write_json(&dir.join("index.json"), &doc)?;
        for p in done {
            std::fs::remove_file(&p).with_context(|| format!("removing {}", p.display()))?;
            folded += 1;
        }
    }
    Ok(folded)
}

fn count_files(dir: &Path) -> (u64, u64, u64) {
    // (all, under v1/, .html)
    let (mut all, mut v1, mut html) = (0, 0, 0);
    for e in walkdir::WalkDir::new(dir).into_iter().filter_entry(|e| e.file_name() != ".git").flatten() {
        if !e.file_type().is_file() {
            continue;
        }
        all += 1;
        if e.path().strip_prefix(dir).map(|r| r.starts_with("v1")).unwrap_or(false) {
            v1 += 1;
        }
        if e.path().extension().is_some_and(|x| x == "html") {
            html += 1;
        }
    }
    (all, v1, html)
}

/// Count the files in `out` and describe their growth. `prev_total` is the previous build's
/// `file_count.total` (same counting), when known.
pub fn file_count(out: &Path, prev_total: Option<u64>, guard: u64, keep: usize) -> Value {
    let (total, v1, html) = count_files(out);
    // Headroom of today's packages: files still to come before every WordPress package reaches `keep`
    // version files. Python packages never grow past one index.json.
    let mut headroom = 0u64;
    for eco in WP_ECOS {
        for (_, dir) in package_dirs(out, eco) {
            if dir.join("index.json").is_file() {
                headroom += keep.saturating_sub(version_files(&dir).len()) as u64;
            }
        }
    }
    let growth = prev_total.map(|p| total as i64 - p as i64);
    let builds_to_guard = growth.filter(|g| *g > 0).map(|g| (guard.saturating_sub(total) as i64 + g - 1) / g);
    json!({
        "total": total, "v1": v1, "html": html, "other": total - v1 - html,
        "keep_versions": keep,
        "ceiling": total + headroom,
        "previous": prev_total, "growth": growth,
        "guard": guard, "builds_to_guard": builds_to_guard,
    })
}

/// Write `file_count` into v1/_meta.json (created if missing). The previous total comes from the
/// previous build's _meta.json at `LEAPCHECK_PREV_META`, else from the `file_count` already there.
pub fn record_file_count(out: &Path) -> Result<Value> {
    let meta_path = out.join("v1/_meta.json");
    let mut meta = read_json(&meta_path).filter(Value::is_object).unwrap_or_else(|| json!({"schema": 1}));
    let prev_meta = std::env::var_os("LEAPCHECK_PREV_META").and_then(|p| read_json(Path::new(&p)));
    let prev_total = prev_meta.as_ref().unwrap_or(&meta)["file_count"]["total"].as_u64();
    let guard = std::env::var("MAX_SITE_FILES").ok().and_then(|v| v.parse().ok()).unwrap_or(DEFAULT_MAX_SITE_FILES);
    std::fs::create_dir_all(out.join("v1"))?;
    if !meta_path.exists() {
        write_json(&meta_path, &meta)?; // so the count includes it
    }
    let fc = file_count(out, prev_total, guard, KEEP_VERSIONS);
    meta["file_count"] = fc.clone();
    write_json(&meta_path, &meta)?;
    Ok(fc)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("leapcheck-compact-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn doc(eco: &str, name: &str, v: &str, verdict: &str) -> Value {
        json!({"schema": 1, "ecosystem": eco, "name": name, "version": v, "scanned_at": "2026-11-30T00:00:00Z", "engine_version": "0.1.0",
               "targets": {"php:8.4": {"verdict": verdict, "errors": 1, "warnings": 2, "findings": [{"rule_id": "x"}]}}, "components": [], "requirements": []})
    }

    /// A package as the nightly merge leaves it: index.json (union of versions) + one file per version.
    fn wp_pkg(out: &Path, eco: &str, slug: &str, versions: &[&str]) {
        let d = out.join("v1").join(eco).join(slug);
        std::fs::create_dir_all(&d).unwrap();
        for v in versions {
            write_json(&d.join(format!("{v}.json")), &doc(eco, slug, v, if *v == "1.0" { "breaks" } else { "compatible" })).unwrap();
        }
        write_json(&d.join("index.json"), &json!({"schema": 1, "ecosystem": eco, "name": slug, "versions": versions, "latest": versions.last()})).unwrap();
    }

    fn files(d: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(d).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }

    #[test]
    fn keeps_newest_versions_and_summarises_the_rest() {
        let out = tmp("prune");
        wp_pkg(&out, "wordpress-plugin", "p", &["1.0", "1.10", "1.2", "1.9", "2.0"]);
        wp_pkg(&out, "wordpress-theme", "t", &["1.0"]);
        let s = compact_with(&out, 3).unwrap();
        assert_eq!(s, Stats { pruned: 2, folded: 0 });
        let d = out.join("v1/wordpress-plugin/p");
        assert_eq!(files(&d), ["1.10.json", "1.9.json", "2.0.json", "index.json"]);
        let idx = read_json(&d.join("index.json")).unwrap();
        assert_eq!(idx["versions"], json!(["1.9", "1.10", "2.0"]), "only versions with a file");
        assert_eq!(idx["latest"], "2.0");
        assert_eq!(idx["older"][0]["version"], "1.0");
        assert_eq!(idx["older"][0]["targets"]["php:8.4"], json!({"verdict": "breaks", "errors": 1, "warnings": 2}));
        assert_eq!(idx["older"][1]["version"], "1.2");
        assert!(idx["older"][0]["targets"]["php:8.4"].get("findings").is_none());
        let arch = read_json(&out.join(OLDER_FILE)).unwrap();
        assert_eq!(arch["wordpress-plugin"]["p"]["1.0"]["targets"]["php:8.4"]["verdict"], "breaks");
        assert!(arch["wordpress-theme"].as_object().unwrap().is_empty());
        let t = read_json(&out.join("v1/wordpress-theme/t/index.json")).unwrap();
        assert!(t.get("older").is_none() && t["versions"] == json!(["1.0"]));
        // Idempotent.
        assert_eq!(compact_with(&out, 3).unwrap(), Stats::default());
        assert_eq!(read_json(&d.join("index.json")).unwrap(), idx);
        let _ = std::fs::remove_dir_all(&out);
    }

    #[test]
    fn summaries_survive_the_nightly_index_merge() {
        let out = tmp("merge");
        wp_pkg(&out, "wordpress-plugin", "p", &["1.0", "1.1", "1.2", "1.3"]);
        compact_with(&out, 3).unwrap();
        // Next night: a new version; the merge replaces index.json (older summaries gone from it).
        let d = out.join("v1/wordpress-plugin/p");
        write_json(&d.join("1.4.json"), &doc("wordpress-plugin", "p", "1.4", "issues")).unwrap();
        write_json(&d.join("index.json"), &json!({"schema": 1, "ecosystem": "wordpress-plugin", "name": "p", "versions": ["1.1", "1.2", "1.3", "1.4"], "latest": "1.4"})).unwrap();
        assert_eq!(compact_with(&out, 3).unwrap().pruned, 1);
        let idx = read_json(&d.join("index.json")).unwrap();
        assert_eq!(idx["versions"], json!(["1.2", "1.3", "1.4"]));
        let older: Vec<&str> = idx["older"].as_array().unwrap().iter().map(|s| s["version"].as_str().unwrap()).collect();
        assert_eq!(older, ["1.0", "1.1"]);
        assert_eq!(idx["older"][0]["targets"]["php:8.4"]["verdict"], "breaks");
        // Every version a client can pick from `versions` has its file.
        for v in idx["versions"].as_array().unwrap() {
            assert!(d.join(format!("{}.json", v.as_str().unwrap())).is_file());
        }
        // A package that left the site drops out of the archive.
        std::fs::remove_dir_all(&d).unwrap();
        compact_with(&out, 3).unwrap();
        assert!(read_json(&out.join(OLDER_FILE)).unwrap()["wordpress-plugin"].as_object().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&out);
    }

    #[test]
    fn pypi_is_folded_into_one_file_per_package() {
        let out = tmp("pypi");
        let d = out.join("v1/pypi/req");
        std::fs::create_dir_all(&d).unwrap();
        for v in ["2.0", "2.10", "2.9"] {
            write_json(&d.join(format!("{v}.json")), &doc("pypi", "req", v, "compatible")).unwrap();
        }
        // Old-format index (version list only) from an earlier build.
        write_json(&d.join("index.json"), &json!({"schema": 1, "versions": ["2.0"], "latest": "2.0"})).unwrap();
        assert_eq!(compact_with(&out, 3).unwrap(), Stats { pruned: 0, folded: 3 });
        assert_eq!(files(&d), ["index.json"]);
        let idx = read_json(&d.join("index.json")).unwrap();
        assert_eq!(idx["versions"], json!(["2.0", "2.9", "2.10"]));
        assert_eq!(idx["latest"], "2.10");
        assert_eq!(idx["name"], "req");
        assert_eq!(idx["results"]["2.9"]["targets"]["php:8.4"]["findings"][0]["rule_id"], "x", "full results");
        // Next night: a new version arrives as a file (export never writes a PyPI index.json); earlier
        // results are kept, a rescan of a stored version replaces it.
        write_json(&d.join("3.0.json"), &doc("pypi", "req", "3.0", "breaks")).unwrap();
        write_json(&d.join("2.0.json"), &doc("pypi", "req", "2.0", "issues")).unwrap();
        compact_with(&out, 3).unwrap();
        let idx = read_json(&d.join("index.json")).unwrap();
        assert_eq!(idx["versions"], json!(["2.0", "2.9", "2.10", "3.0"]));
        assert_eq!(idx["latest"], "3.0");
        assert_eq!(idx["results"]["2.0"]["targets"]["php:8.4"]["verdict"], "issues");
        assert_eq!(files(&d), ["index.json"]);
        assert!(!out.join(OLDER_FILE).exists(), "no WordPress data, no archive");
        let _ = std::fs::remove_dir_all(&out);
    }

    #[test]
    fn file_count_and_growth() {
        let out = tmp("count");
        wp_pkg(&out, "wordpress-plugin", "a", &["1.0"]); // 2 files, room for 2 more versions
        wp_pkg(&out, "wordpress-plugin", "b", &["1.0", "1.1", "1.2"]); // full: 4 files
        std::fs::write(out.join("index.html"), "x").unwrap();
        std::fs::create_dir_all(out.join(".git")).unwrap();
        std::fs::write(out.join(".git/HEAD"), "x").unwrap();
        let fc = file_count(&out, Some(5), 30_000, 3);
        assert_eq!(fc["total"], 7);
        assert_eq!(fc["v1"], 6);
        assert_eq!(fc["html"], 1);
        assert_eq!(fc["other"], 0);
        assert_eq!(fc["ceiling"], 9);
        assert_eq!(fc["growth"], 2);
        assert_eq!(fc["builds_to_guard"], (30_000 - 7 + 1) / 2);
        assert!(file_count(&out, None, 30_000, 3)["growth"].is_null());
        assert!(file_count(&out, Some(9), 30_000, 3)["builds_to_guard"].is_null(), "shrinking: no guard date");
        // Recorded in v1/_meta.json, next to what is already there; the count includes _meta.json.
        write_json(&out.join("v1/_meta.json"), &json!({"schema": 1, "run_id": "1"})).unwrap();
        let fc = record_file_count(&out).unwrap();
        let meta = read_json(&out.join("v1/_meta.json")).unwrap();
        assert_eq!(meta["run_id"], "1");
        assert_eq!(meta["file_count"], fc);
        assert_eq!(fc["total"], 8);
        assert!(fc["growth"].is_null(), "no previous count recorded");
        // A local rebuild compares with the count already recorded there.
        std::fs::write(out.join("extra.html"), "x").unwrap();
        let fc = record_file_count(&out).unwrap();
        assert_eq!((fc["previous"].as_u64(), fc["growth"].as_i64(), fc["total"].as_u64()), (Some(8), Some(1), Some(9)));
        let _ = std::fs::remove_dir_all(&out);
    }
}
