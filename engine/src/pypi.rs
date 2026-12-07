//! PyPI fetch and scan: resolve a release through the PyPI JSON API, download its pure-Python
//! wheel (or, failing that, its sdist) from files.pythonhosted.org, verify the published SHA-256,
//! unpack it safely and run the Python analyzer. Package code is never executed: no setup.py,
//! no build backend, no import.

use crate::model::{Analyzer, Finding};
use crate::{python, trace, Cli};
use anyhow::{bail, Context, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// Most entries an sdist may hold (same order as the zip guard).
const MAX_TAR_ENTRIES: usize = 50_000;
/// Largest PyPI JSON API response we read.
const MAX_API_BYTES: u64 = 64 * 1024 * 1024;

/// One release file chosen for scanning.
#[derive(Debug, Clone, PartialEq)]
pub struct Artifact {
    pub filename: String,
    pub url: String,
    pub sha256: String,
    /// "wheel" | "sdist"
    pub kind: &'static str,
}

pub struct PypiInfo {
    pub name: String,
    pub version: String,
    pub summary: Option<String>,
    pub meta: python::PyMeta,
    /// None: the release has no pure-Python wheel and no usable sdist (typically compiled-only).
    pub artifact: Option<Artifact>,
}

/// Result reason for a release with nothing our static scan can read: no pure-Python wheel and no
/// usable sdist (.tar.gz/.zip), typically platform wheels with compiled code only.
pub const UNSUPPORTED_NO_SOURCE: &str = "unsupported_no_source";

/// A project name as given on the command line or in a list.
pub fn valid_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 200 && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.') && n.as_bytes()[0].is_ascii_alphanumeric()
}

/// A version that is safe as a file name: PEP 440 characters only.
pub fn valid_version(v: &str) -> bool {
    !v.is_empty() && v.len() <= 64 && !v.starts_with('.') && v.bytes().all(|b| b.is_ascii_alphanumeric() || b"._+!-".contains(&b))
}

/// Pick the file to scan from a release's `urls`: a pure-Python wheel (`*-none-any.whl`) first,
/// otherwise the sdist (.tar.gz or .zip). Yanked files are skipped. Only files.pythonhosted.org.
/// None when the release has neither (typically compiled-only platform wheels).
pub fn select_artifact(urls: &[serde_json::Value]) -> Option<Artifact> {
    let mut wheel = None;
    let mut sdist = None;
    for u in urls {
        if u.get("yanked").and_then(|y| y.as_bool()) == Some(true) {
            continue;
        }
        let (Some(filename), Some(url), Some(sha)) = (
            u.get("filename").and_then(|x| x.as_str()),
            u.get("url").and_then(|x| x.as_str()),
            u.get("digests").and_then(|d| d.get("sha256")).and_then(|x| x.as_str()),
        ) else {
            continue;
        };
        if !url.starts_with("https://files.pythonhosted.org/") || url.contains("..") || sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        let a = |kind| Artifact { filename: filename.into(), url: url.into(), sha256: sha.to_ascii_lowercase(), kind };
        let ptype = u.get("packagetype").and_then(|x| x.as_str()).unwrap_or("");
        let f = filename.to_ascii_lowercase();
        if ptype == "bdist_wheel" && f.ends_with("-none-any.whl") && (f.contains("-py3") || f.contains(".py3")) && wheel.is_none() {
            wheel = Some(a("wheel"));
        } else if ptype == "sdist" && (f.ends_with(".tar.gz") || f.ends_with(".zip")) && sdist.is_none() {
            sdist = Some(a("sdist"));
        }
    }
    wheel.or(sdist)
}

/// Parse a PyPI JSON API response (`/pypi/{name}/json` or `/pypi/{name}/{version}/json`).
pub fn parse_info(v: &serde_json::Value) -> Result<PypiInfo> {
    let info = v.get("info").context("no info in PyPI response")?;
    let s = |k: &str| info.get(k).and_then(|x| x.as_str()).map(String::from);
    let name = s("name").context("no name in PyPI response")?;
    let version = s("version").context("no version in PyPI response")?;
    if !valid_version(&version) {
        bail!("unsupported version string: {version}");
    }
    let mut meta = python::PyMeta { requires_python: s("requires_python").filter(|x| !x.trim().is_empty()), ..Default::default() };
    if meta.requires_python.is_some() {
        meta.requires_python_at = Some(("PyPI metadata (Requires-Python)".into(), 0));
    }
    for c in info.get("classifiers").and_then(|x| x.as_array()).into_iter().flatten().filter_map(|x| x.as_str()) {
        meta.classifier_versions.extend(python::classifier_version(c));
    }
    for r in info.get("requires_dist").and_then(|x| x.as_array()).into_iter().flatten().filter_map(|x| x.as_str()) {
        meta.requires_dist.extend(python::dist_name(r));
    }
    let urls = v.get("urls").and_then(|x| x.as_array()).cloned().unwrap_or_default();
    Ok(PypiInfo { name, version, summary: s("summary").filter(|x| !x.is_empty()), meta, artifact: select_artifact(&urls) })
}

fn pypi_info(name: &str, version: Option<&str>) -> Result<PypiInfo> {
    let url = match version {
        Some(v) => format!("https://pypi.org/pypi/{name}/{v}/json"),
        None => format!("https://pypi.org/pypi/{name}/json"),
    };
    // The project document lists every file of every release; large projects exceed ureq's
    // 10 MB into_string limit, so read it with our own cap.
    let mut body = vec![];
    std::io::Read::read_to_end(&mut std::io::Read::take(crate::http().get(&url).call().with_context(|| format!("GET {url}"))?.into_reader(), MAX_API_BYTES + 1), &mut body)?;
    if body.len() as u64 > MAX_API_BYTES {
        bail!("PyPI response larger than {} MB", MAX_API_BYTES / 1024 / 1024);
    }
    parse_info(&serde_json::from_slice(&body)?)
}

/// Safe .tar.gz unpack: regular files and directories only (links and devices are skipped),
/// every path component must be a plain name, total size and entry count are capped.
pub fn untar_gz(bytes: &[u8], dest: &Path) -> Result<u64> {
    use std::io::Read;
    let gz = flate2::read::GzDecoder::new(bytes);
    let mut ar = tar::Archive::new(gz);
    let mut total = 0u64;
    for (n, entry) in ar.entries()?.enumerate() {
        if n >= MAX_TAR_ENTRIES {
            bail!("too many entries in sdist");
        }
        let mut e = entry?;
        let kind = e.header().entry_type();
        if !(kind.is_file() || kind.is_dir()) {
            continue;
        }
        let path = e.path()?.into_owned();
        if path.components().any(|c| !matches!(c, std::path::Component::Normal(_))) {
            bail!("unsafe path in sdist: {}", path.display());
        }
        let out = dest.join(&path);
        if kind.is_dir() {
            std::fs::create_dir_all(&out)?;
            continue;
        }
        let size = e.header().size()?;
        total += size;
        if total > crate::MAX_UNPACKED_BYTES {
            bail!("unpacked size over limit");
        }
        if let Some(p) = out.parent() {
            std::fs::create_dir_all(p)?;
        }
        let mut w = std::fs::File::create(&out)?;
        std::io::copy(&mut (&mut e).take(size), &mut w)?;
    }
    Ok(total)
}

/// The folder to scan: an sdist unpacks into one top-level `{name}-{version}/` folder.
fn scan_root_of(work: &Path) -> PathBuf {
    let entries: Vec<PathBuf> = std::fs::read_dir(work).map(|rd| rd.flatten().map(|e| e.path()).collect()).unwrap_or_default();
    if entries.len() == 1 && entries[0].is_dir() {
        entries[0].clone()
    } else {
        work.to_path_buf()
    }
}

/// Merge keys into package_meta.extra (a JSON object), keeping keys not given.
fn store_extra(conn: &Connection, name: &str, display: Option<&str>, add: serde_json::Value) -> Result<()> {
    let old: Option<Option<String>> = conn.query_row("SELECT extra FROM package_meta WHERE ecosystem='pypi' AND name=?1", params![name], |r| r.get(0)).optional()?;
    let mut extra = old.flatten().and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok()).filter(|v| v.is_object()).unwrap_or_else(|| json!({}));
    if let (Some(o), Some(a)) = (extra.as_object_mut(), add.as_object()) {
        for (k, v) in a {
            if !v.is_null() {
                o.insert(k.clone(), v.clone());
            }
        }
    }
    conn.execute(
        "INSERT INTO package_meta (ecosystem, name, display_name, active_installs, tags, updated_at, extra) VALUES ('pypi',?1,?2,NULL,'[]',?3,?4)
         ON CONFLICT(ecosystem, name) DO UPDATE SET display_name=COALESCE(excluded.display_name, package_meta.display_name), updated_at=excluded.updated_at, extra=excluded.extra",
        params![name, display, chrono::Utc::now().to_rfc3339(), extra.to_string()],
    )?;
    Ok(())
}

pub fn scan_pypi(cli: &Cli, conn: &Connection, run: &trace::Run, name: &str, version: Option<String>, targets: &[String], rank: Option<i64>) -> Result<()> {
    if !valid_name(name) {
        bail!("invalid PyPI project name");
    }
    if version.as_deref().map_or(false, |v| !valid_version(v)) {
        bail!("invalid version");
    }
    let norm = python::normalize_name(name);
    let info = run.step("resolve_version", || pypi_info(&norm, version.as_deref()))?;
    let Some(a) = info.artifact.clone() else {
        // Nothing to read (compiled-only release): record it as not checked for this version, so the
        // nightly plan treats the version as done until a new one appears. Not a failed run.
        for t in targets {
            if python::parse_pyver(t).is_none() {
                bail!("Python targets look like 3.13 (got {t}); pass --target 3.12,3.13,3.14");
            }
        }
        run.note("resolve_version", &format!("{norm}@{} {UNSUPPORTED_NO_SOURCE}: no pure-Python wheel or sdist (.tar.gz/.zip) in this release", info.version))?;
        store_extra(conn, &norm, Some(&info.name), json!({"rank": rank, "summary": info.summary, "artifact": "none"}))?;
        store_extra(conn, &norm, None, info.meta.to_json())?;
        run.step("store", || store_unsupported(conn, &run.id, &norm, &info.version, targets, UNSUPPORTED_NO_SOURCE))?;
        trace::log(&run.id, "info", "store", UNSUPPORTED_NO_SOURCE, json!({"name": norm, "version": info.version}));
        return Ok(());
    };
    run.note("resolve_version", &format!("{norm}@{} {} {}", info.version, a.kind, a.url))?;
    store_extra(conn, &norm, Some(&info.name), json!({"rank": rank, "summary": info.summary, "artifact": a.kind, "artifact_file": a.filename}))?;
    let work = std::env::temp_dir().join(format!("leapcheck-{}", run.id));
    let bytes = run.step("fetch", || crate::download(&a.url, &work))?;
    let hash = format!("{:x}", Sha256::digest(&bytes));
    if hash != a.sha256 {
        let _ = std::fs::remove_dir_all(&work);
        bail!("SHA-256 mismatch for {}: PyPI says {}, got {hash}", a.filename, a.sha256);
    }
    run.set_meta(Some(&hash), None)?;
    let res = (|| {
        let lower = a.filename.to_ascii_lowercase();
        run.step("unpack", || if lower.ends_with(".tar.gz") { untar_gz(&bytes, &work) } else { crate::unzip(&bytes, &work) })?;
        let root = scan_root_of(&work);
        let mut meta = python::read_meta(&root);
        meta.merge(info.meta.clone());
        scan_python_root(cli, conn, run, &norm, &info.version, &root, targets, meta)
    })();
    let _ = std::fs::remove_dir_all(&work);
    res
}

/// Store an `unknown` result with `reason` for every target of a release we could not read, replacing
/// any earlier result, findings, components and requirements of that version.
pub fn store_unsupported(conn: &Connection, run_id: &str, name: &str, version: &str, targets: &[String], reason: &str) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute("INSERT OR IGNORE INTO package_version (ecosystem, name, version) VALUES ('pypi', ?1, ?2)", params![name, version])?;
    let pv: i64 = tx.query_row("SELECT id FROM package_version WHERE ecosystem='pypi' AND name=?1 AND version=?2", params![name, version], |r| r.get(0))?;
    tx.execute("DELETE FROM component WHERE package_version_id=?1", params![pv])?;
    tx.execute("DELETE FROM requirement WHERE package_version_id=?1", params![pv])?;
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    for t in targets {
        let target = format!("python:{t}");
        tx.execute("DELETE FROM result WHERE package_version_id=?1 AND target=?2", params![pv, target])?;
        tx.execute(
            "INSERT INTO result (package_version_id, target, run_id, verdict, errors, warnings, scanned_at, reason) VALUES (?1,?2,?3,'unknown',0,0,?4,?5)",
            params![pv, target, run_id, now, reason],
        )?;
    }
    tx.commit()?;
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub fn scan_python_root(cli: &Cli, conn: &Connection, run: &trace::Run, name: &str, version: &str, root: &Path, targets: &[String], meta: python::PyMeta) -> Result<()> {
    for t in targets {
        if python::parse_pyver(t).is_none() {
            bail!("Python targets look like 3.13 (got {t}); pass --target 3.12,3.13,3.14");
        }
    }
    store_extra(conn, name, None, meta.to_json())?;
    let analyzer = run.step("load_rules", || python::PythonStdlib::new(&cli.rules, meta, name))?;
    run.note("load_rules", &format!("python rules={} requires_python={:?} declared_deps={}", analyzer.rules.len(), analyzer.meta.requires_python, analyzer.meta.requires_dist.len()))?;
    run.set_meta(None, Some(&format!("{} | {}", analyzer.id(), analyzer.version())))?;
    let components = run.step("detect_components", || Ok(python::vendored_components(root)))?;
    let mut per_target: Vec<(String, Vec<Finding>)> = vec![];
    for t in targets {
        let mut findings = run.step(&format!("analyze:python:{t}"), || analyzer.analyze(root, t))?;
        for f in findings.iter_mut() {
            f.component = crate::detect::attribute(&f.file, &components);
        }
        per_target.push((t.clone(), findings));
    }
    run.step("store", || crate::store(conn, &run.id, "pypi", "python", name, version, &components, &[], &per_target, 0, &|_| false))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(name: &str, ptype: &str, url: &str) -> serde_json::Value {
        json!({"filename": name, "packagetype": ptype, "url": url, "digests": {"sha256": "a".repeat(64)}, "yanked": false})
    }

    #[test]
    fn prefers_pure_wheel_then_sdist() {
        let base = "https://files.pythonhosted.org/packages/x/";
        let urls = vec![
            file("pkg-1.0-cp313-cp313-manylinux_x86_64.whl", "bdist_wheel", &format!("{base}a.whl")),
            file("pkg-1.0.tar.gz", "sdist", &format!("{base}pkg-1.0.tar.gz")),
            file("pkg-1.0-py3-none-any.whl", "bdist_wheel", &format!("{base}pkg-1.0-py3-none-any.whl")),
        ];
        assert_eq!(select_artifact(&urls).unwrap().kind, "wheel");
        assert_eq!(select_artifact(&urls[..2]).unwrap().filename, "pkg-1.0.tar.gz", "platform wheels are not used");
        assert!(select_artifact(&urls[..1]).is_none());
        // Other hosts and malformed digests are refused.
        let evil = vec![file("pkg-1.0-py3-none-any.whl", "bdist_wheel", "https://evil.example/pkg.whl"), json!({"filename": "pkg-1.0.tar.gz", "packagetype": "sdist", "url": format!("{base}p.tar.gz"), "digests": {"sha256": "zz"}})];
        assert!(select_artifact(&evil).is_none());
        let mut y = file("pkg-1.0-py2.py3-none-any.whl", "bdist_wheel", &format!("{base}w.whl"));
        y["yanked"] = json!(true);
        assert!(select_artifact(&[y]).is_none());
    }

    #[test]
    fn names_and_versions() {
        assert!(valid_name("typing_extensions") && valid_name("zope.interface") && valid_name("A1"));
        for bad in ["", "-x", "../x", "a/b", "a b", ".x"] {
            assert!(!valid_name(bad), "{bad}");
        }
        assert!(valid_version("2.32.3") && valid_version("1!2.0+local") && valid_version("0.1rc1"));
        assert!(!valid_version("../1") && !valid_version("1/2") && !valid_version(".1"));
    }

    fn tar_gz(entries: &[(&str, &[u8], tar::EntryType)]) -> Vec<u8> {
        let mut b = tar::Builder::new(flate2::write::GzEncoder::new(vec![], flate2::Compression::fast()));
        for (path, data, kind) in entries {
            let mut h = tar::Header::new_gnu();
            h.set_entry_type(*kind);
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            // Write the raw name so traversal paths reach the reader unmodified.
            let name = h.as_gnu_mut().unwrap();
            name.name[..path.len()].copy_from_slice(path.as_bytes());
            if *kind == tar::EntryType::Symlink {
                h.set_link_name("/etc/passwd").unwrap();
            }
            h.set_cksum();
            b.append(&h, *data).unwrap();
        }
        b.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn untar_is_safe() {
        let d = std::env::temp_dir().join(format!("leapcheck-untar-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        let ok = tar_gz(&[("pkg-1.0/pkg/__init__.py", b"import cgi\n", tar::EntryType::Regular), ("pkg-1.0/link", b"", tar::EntryType::Symlink)]);
        untar_gz(&ok, &d).unwrap();
        assert!(d.join("pkg-1.0/pkg/__init__.py").is_file());
        assert!(!d.join("pkg-1.0/link").exists(), "symlinks are skipped");
        assert_eq!(scan_root_of(&d), d.join("pkg-1.0"));
        let evil = tar_gz(&[("../escape.py", b"x", tar::EntryType::Regular)]);
        assert!(untar_gz(&evil, &d).is_err());
        assert!(!d.parent().unwrap().join("escape.py").exists());
        let abs = tar_gz(&[("/tmp/abs.py", b"x", tar::EntryType::Regular)]);
        assert!(untar_gz(&abs, &d).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn parses_pypi_json() {
        let v = json!({"info": {"name": "Legacy-Thing", "version": "1.2", "requires_python": ">=3.7,<3.12", "summary": "s",
            "classifiers": ["Programming Language :: Python :: 3.11", "License :: OSI Approved"], "requires_dist": ["legacy-cgi; python_version>='3.13'"]},
            "urls": [file("legacy_thing-1.2-py3-none-any.whl", "bdist_wheel", "https://files.pythonhosted.org/p/l.whl")]});
        let i = parse_info(&v).unwrap();
        assert_eq!((i.name.as_str(), i.version.as_str()), ("Legacy-Thing", "1.2"));
        assert_eq!(i.meta.classifier_versions, ["3.11"]);
        assert!(i.meta.requires_dist.contains("legacy-cgi"));
        assert!(python::excludes_as_upper_bound(i.meta.requires_python.as_deref().unwrap(), (3, 12)));
    }

    #[test]
    fn compiled_only_release_parses_without_an_artifact() {
        let v = json!({"info": {"name": "Native", "version": "2.0", "requires_python": ">=3.10"},
            "urls": [file("native-2.0-cp313-cp313-manylinux_2_17_x86_64.whl", "bdist_wheel", "https://files.pythonhosted.org/p/n.whl"),
                     file("native-2.0-cp313-cp313-win_amd64.whl", "bdist_wheel", "https://files.pythonhosted.org/p/w.whl")]});
        let i = parse_info(&v).unwrap();
        assert_eq!(i.version, "2.0", "the version is known even with nothing to scan");
        assert!(i.artifact.is_none());
        // A broken response is still an error, not "unsupported".
        assert!(parse_info(&json!({"urls": []})).is_err());
        assert!(parse_info(&json!({"info": {"name": "x", "version": "../1"}, "urls": []})).is_err());
    }

    #[test]
    fn unsupported_release_is_stored_and_exported_as_unknown_with_a_reason() {
        let d = std::env::temp_dir().join(format!("leapcheck-unsup-{}", uuid::Uuid::new_v4()));
        let conn = crate::db::open(d.join("db.sqlite").to_str().unwrap()).unwrap();
        let targets: Vec<String> = ["3.12", "3.13", "3.14"].iter().map(|s| s.to_string()).collect();
        // An earlier scan of the same version is replaced, findings and components included.
        let run = trace::Run::start(&conn, "scan_package", json!({})).unwrap();
        let f = Finding { rule_id: "python.removed.cgi".into(), severity: "error".into(), confidence: "high".into(), message: "m".into(), file: "a.py".into(), line: 1, component: None, analyzer: "python".into() };
        crate::store(&conn, &run.id, "pypi", "python", "native", "2.0", &[], &[], &[("3.13".into(), vec![f])], 0, &|_| false).unwrap();
        store_unsupported(&conn, &run.id, "native", "2.0", &targets, UNSUPPORTED_NO_SOURCE).unwrap();
        store_extra(&conn, "native", Some("Native"), json!({"rank": 7, "artifact": "none"})).unwrap();
        let out = d.join("out");
        crate::export(&conn, &out).unwrap();
        let doc: serde_json::Value = serde_json::from_slice(&std::fs::read(out.join("v1/pypi/native/2.0.json")).unwrap()).unwrap();
        for t in ["python:3.12", "python:3.13", "python:3.14"] {
            assert_eq!(doc["targets"][t]["verdict"], "unknown", "{doc}");
            assert_eq!(doc["targets"][t]["reason"], UNSUPPORTED_NO_SOURCE);
            assert_eq!(doc["targets"][t]["findings"], json!([]));
        }
        assert_eq!(doc["metadata"]["artifact"], "none");
        // A real scan later (e.g. a new release with a wheel) carries no reason.
        crate::store(&conn, &run.id, "pypi", "python", "native", "2.0", &[], &[], &[("3.13".into(), vec![])], 0, &|_| false).unwrap();
        crate::export(&conn, &out).unwrap();
        let doc: serde_json::Value = serde_json::from_slice(&std::fs::read(out.join("v1/pypi/native/2.0.json")).unwrap()).unwrap();
        assert_eq!(doc["targets"]["python:3.13"]["verdict"], "compatible");
        assert!(doc["targets"]["python:3.13"].get("reason").is_none());
        let _ = std::fs::remove_dir_all(&d);
    }
}

/// Golden set of real packages with hand-checked verdicts (engine/tests/golden/python/golden.json).
#[cfg(test)]
mod golden {
    use super::*;
    use clap::Parser;

    fn golden() -> Vec<serde_json::Value> {
        let p = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/golden/python/golden.json");
        serde_json::from_str(&std::fs::read_to_string(p).unwrap()).unwrap()
    }

    #[test]
    fn golden_file_is_well_formed() {
        let g = golden();
        assert!(g.len() >= 8);
        for e in &g {
            assert!(valid_name(e["name"].as_str().unwrap()) && valid_version(e["version"].as_str().unwrap()));
            assert!(e["why"].as_str().map_or(false, |w| w.contains("Hand-checked")));
            for t in ["python:3.12", "python:3.13", "python:3.14"] {
                assert!(matches!(e["expected"][t].as_str(), Some("compatible" | "issues" | "breaks" | "unknown")), "{e}");
            }
        }
    }

    /// Network test: downloads every golden package from PyPI and compares verdicts.
    /// Run with `cargo test golden_verdicts -- --ignored`.
    #[test]
    #[ignore]
    fn golden_verdicts() {
        let rules = Path::new(env!("CARGO_MANIFEST_DIR")).join("rules");
        let db = std::env::temp_dir().join(format!("leapcheck-golden-{}.sqlite", uuid::Uuid::new_v4()));
        let cli = Cli::parse_from(["leapcheck", "--db", db.to_str().unwrap(), "--rules", rules.to_str().unwrap(), "health"]);
        let conn = crate::db::open(db.to_str().unwrap()).unwrap();
        let targets: Vec<String> = ["3.12", "3.13", "3.14"].iter().map(|s| s.to_string()).collect();
        let mut wrong = vec![];
        for e in golden() {
            let (name, version) = (e["name"].as_str().unwrap(), e["version"].as_str().unwrap());
            let run = trace::Run::start(&conn, "scan_package", json!({"golden": name})).unwrap();
            let res = scan_pypi(&cli, &conn, &run, name, Some(version.to_string()), &targets, None);
            run.finish(&res).unwrap();
            res.unwrap_or_else(|err| panic!("{name} {version}: {err:#}"));
            for t in ["python:3.12", "python:3.13", "python:3.14"] {
                let got: String = conn.query_row(
                    "SELECT r.verdict FROM result r JOIN package_version p ON p.id = r.package_version_id WHERE p.ecosystem='pypi' AND p.name=?1 AND p.version=?2 AND r.target=?3",
                    params![python::normalize_name(name), version, t], |r| r.get(0)).unwrap();
                if got != e["expected"][t].as_str().unwrap() {
                    wrong.push(format!("{name} {version} {t}: expected {}, got {got}", e["expected"][t]));
                }
            }
        }
        let _ = std::fs::remove_file(&db);
        assert!(wrong.is_empty(), "{wrong:#?}");
    }
}
