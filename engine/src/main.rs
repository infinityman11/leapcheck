//! LeapCheck engine CLI. See docs/07-interfaces.md for the contract.

mod compact;
mod db;
mod detect;
mod model;
mod php;
mod pypi;
mod python;
mod site;
mod trace;
#[cfg(test)] mod tests_verdicts;

use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};
use model::{Analyzer, Component, Finding, Requirement};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};

const MAX_ZIP_BYTES: u64 = 80 * 1024 * 1024;
pub const MAX_UNPACKED_BYTES: u64 = 400 * 1024 * 1024;

#[derive(Parser)]
#[command(name = "leapcheck", version, about = "Check before you leap: upgrade-readiness scanner")]
pub struct Cli {
    /// SQLite database path
    #[arg(long, global = true, default_value = "data/leapcheck.sqlite")]
    db: String,
    /// Directory holding detection rules
    #[arg(long, global = true, default_value = "engine/rules")]
    pub rules: PathBuf,
    /// Directory holding the PHP tools (composer install)
    #[arg(long, global = true, default_value = "tools/php")]
    php_tools: PathBuf,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Download a WordPress.org plugin/theme and scan it. The zip URL always comes from the
    /// WordPress.org API (`download_link`, or `versions` for an older version), so releases not
    /// published as {slug}.{version}.zip (stable tag "trunk", tags like "v2.28.1") work too.
    ScanWp {
        #[arg(long)]
        slug: String,
        /// Version to scan (default: latest)
        #[arg(long)]
        version: Option<String>,
        #[arg(long, default_value = "plugin")]
        kind: String,
        /// Target PHP version(s), repeatable or comma separated, e.g. 8.3,8.4,8.5
        #[arg(long, value_delimiter = ',', default_value = "8.4")]
        target: Vec<String>,
    },
    /// Download a PyPI package (pure-Python wheel, else sdist) and scan it for Python versions.
    /// Files come only from files.pythonhosted.org via the PyPI JSON API and are checked against
    /// the published SHA-256. Package code is never executed.
    ScanPypi {
        #[arg(long)]
        name: String,
        /// Version to scan (default: latest)
        #[arg(long)]
        version: Option<String>,
        /// Target Python version(s), e.g. 3.12,3.13,3.14
        #[arg(long, value_delimiter = ',', default_value = "3.12,3.13,3.14")]
        target: Vec<String>,
        /// Popularity rank from lists/top-pypi.json, stored with the results
        #[arg(long)]
        rank: Option<i64>,
    },
    /// Scan a local directory. --display-name and --installs store the package metadata that
    /// scan-wp reads from the WordPress.org API.
    ScanDir {
        #[arg(long)]
        path: PathBuf,
        #[arg(long)]
        name: String,
        #[arg(long)]
        version: String,
        #[arg(long, default_value = "local")]
        ecosystem: String,
        #[arg(long, value_delimiter = ',', default_value = "8.4")]
        target: Vec<String>,
        /// Display name stored with the results (e.g. the WordPress.org plugin name)
        #[arg(long)]
        display_name: Option<String>,
        /// Active installs stored with the results (e.g. from the WordPress.org API)
        #[arg(long)]
        installs: Option<i64>,
    },
    /// Export static JSON result files
    Export {
        #[arg(long, default_value = "public")]
        out: PathBuf,
    },
    /// Generate the static website (HTML pages + sitemap) from stored results
    Site {
        #[arg(long, default_value = "public")]
        out: PathBuf,
        /// Public base URL used in canonical links and the sitemap
        #[arg(long, default_value = "https://leapcheck.vercel.app")]
        base_url: String,
    },
    /// List runs, or show one run's full trace
    Runs {
        #[arg(long)]
        id: Option<String>,
        #[arg(long)]
        failed: bool,
        #[arg(long, default_value_t = 20)]
        limit: u32,
    },
    /// Health report over the last N hours (JSON)
    Health {
        #[arg(long, default_value_t = 24)]
        hours: u32,
    },
}

fn main() {
    let cli = Cli::parse();
    if let Err(e) = run(cli) {
        eprintln!("{}", json!({"level": "error", "msg": format!("{e:#}")}));
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> Result<()> {
    let conn = db::open(&cli.db)?;
    match &cli.cmd {
        Cmd::ScanWp { slug, version, kind, target } => {
            let eco = match kind.as_str() {
                "plugin" => "wordpress-plugin",
                "theme" => "wordpress-theme",
                _ => bail!("--kind must be plugin or theme"),
            };
            if !slug.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
                bail!("invalid slug");
            }
            let run = trace::Run::start(&conn, "scan_package", json!({"ecosystem": eco, "slug": slug, "version": version, "targets": target}))?;
            let res = scan_wp(&cli, &conn, &run, eco, slug, version.clone(), target);
            run.finish(&res)?;
            res
        }
        Cmd::ScanPypi { name, version, target, rank } => {
            let run = trace::Run::start(&conn, "scan_package", json!({"ecosystem": "pypi", "name": name, "version": version, "targets": target, "rank": rank}))?;
            let res = pypi::scan_pypi(&cli, &conn, &run, name, version.clone(), target, *rank);
            run.finish(&res)?;
            res
        }
        Cmd::ScanDir { path, name, version, ecosystem, target, display_name, installs } => {
            let run = trace::Run::start(
                &conn,
                "scan_dir",
                json!({"ecosystem": ecosystem, "name": name, "version": version, "path": path, "targets": target, "display_name": display_name, "installs": installs}),
            )?;
            let res = store_dir_meta(&conn, ecosystem, name, display_name.as_deref(), *installs).and_then(|_| scan_root(&cli, &conn, &run, ecosystem, name, version, path, target));
            run.finish(&res)?;
            res
        }
        Cmd::Export { out } => {
            let run = trace::Run::start(&conn, "export", json!({"out": out}))?;
            let res = run.step("export", || export(&conn, out));
            run.finish(&res.as_ref().map(|_| ()).map_err(|e| anyhow::anyhow!("{e:#}")))?;
            let n = res?;
            println!("{}", json!({"exported_files": n, "out": out}));
            Ok(())
        }
        Cmd::Site { out, base_url } => {
            let run = trace::Run::start(&conn, "site", json!({"out": out}))?;
            let res = run.step("site", || site::generate(&cli.rules, out, base_url));
            run.finish(&res.as_ref().map(|_| ()).map_err(|e| anyhow::anyhow!("{e:#}")))?;
            println!("{}", json!({"pages": res?, "out": out}));
            Ok(())
        }
        Cmd::Runs { id, failed, limit } => show_runs(&conn, id.clone(), *failed, *limit),
        Cmd::Health { hours } => health(&conn, *hours),
    }
}

// ---------- WordPress.org fetch ----------

/// HTTP client: honours HTTPS_PROXY/HTTP_PROXY and the system certificate store.
fn http() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .try_proxy_from_env(true)
        .timeout(std::time::Duration::from_secs(120))
        .user_agent(concat!("leapcheck/", env!("CARGO_PKG_VERSION"), " (+https://github.com/infinityman11/leapcheck)"))
        .build()
}

/// Store the display name and install count given to scan-dir (a package unpacked by the
/// caller). Values not given keep what is already stored.
fn store_dir_meta(conn: &Connection, eco: &str, name: &str, display_name: Option<&str>, installs: Option<i64>) -> Result<()> {
    if display_name.is_none() && installs.is_none() {
        return Ok(());
    }
    if installs.map_or(false, |n| n < 0) {
        bail!("--installs must not be negative");
    }
    conn.execute(
        "INSERT INTO package_meta (ecosystem, name, display_name, active_installs, tags, updated_at) VALUES (?1,?2,?3,?4,'[]',?5)
         ON CONFLICT(ecosystem, name) DO UPDATE SET display_name=COALESCE(excluded.display_name, package_meta.display_name),
           active_installs=COALESCE(excluded.active_installs, package_meta.active_installs), updated_at=excluded.updated_at",
        params![eco, name, display_name.map(site::decode_entities), installs, chrono::Utc::now().to_rfc3339()],
    )?;
    Ok(())
}

/// Package metadata from the official WordPress.org API.
pub struct WpInfo {
    pub version: String,
    pub display_name: Option<String>,
    pub active_installs: Option<i64>,
    pub tags: Vec<String>,
    /// Official zip of the current version (`download_link`).
    pub download_link: Option<String>,
    /// Official zip per published version (`versions`), e.g. "2.28.1" -> "...wp-health.v2.28.1.zip".
    pub versions: std::collections::BTreeMap<String, String>,
}

impl WpInfo {
    /// The official download URL for `version` (the current one when None). WordPress.org does
    /// not always publish a release as `{slug}.{version}.zip` (stable tag "trunk" gives
    /// `{slug}.zip`, a tag named "v2.28.1" gives `{slug}.v2.28.1.zip`), so the link always comes
    /// from the API, never from a URL pattern.
    fn zip_url(&self, version: Option<&str>) -> Result<String> {
        let url = match version {
            None => self.download_link.clone(),
            Some(v) if v == self.version => self.download_link.clone().or_else(|| self.versions.get(v).cloned()),
            Some(v) => self.versions.get(v).cloned(),
        };
        let Some(url) = url else {
            bail!("version {} is not published on WordPress.org", version.unwrap_or(&self.version));
        };
        if !url.starts_with("https://downloads.wordpress.org/") || url.contains("..") {
            bail!("unexpected download link: {url}");
        }
        Ok(url)
    }
}

fn wp_info(eco: &str, slug: &str) -> Result<WpInfo> {
    let url = if eco == "wordpress-plugin" {
        format!("https://api.wordpress.org/plugins/info/1.2/?action=plugin_information&request[slug]={slug}&request[fields][sections]=0&request[fields][active_installs]=1&request[fields][versions]=1")
    } else {
        format!("https://api.wordpress.org/themes/info/1.2/?action=theme_information&request[slug]={slug}&request[fields][sections]=0&request[fields][active_installs]=1&request[fields][versions]=1")
    };
    let v: serde_json::Value = serde_json::from_str(&http().get(&url).call()?.into_string()?)?;
    parse_wp_info(&v)
}

/// Parse a WordPress.org plugin_information / theme_information response.
fn parse_wp_info(v: &serde_json::Value) -> Result<WpInfo> {
    if let Some(e) = v.get("error") {
        bail!("WordPress.org: {e}");
    }
    let tags = match v.get("tags") {
        Some(serde_json::Value::Object(m)) => m.values().filter_map(|x| x.as_str().map(String::from)).collect(),
        Some(serde_json::Value::Array(a)) => a.iter().filter_map(|x| x.as_str().map(String::from)).collect(),
        _ => vec![],
    };
    Ok(WpInfo {
        version: v.get("version").and_then(|x| x.as_str()).map(String::from).context("no version in API response")?,
        display_name: v.get("name").and_then(|x| x.as_str()).map(|s| site::decode_entities(s)),
        active_installs: v.get("active_installs").and_then(|x| x.as_i64()),
        tags,
        download_link: v.get("download_link").and_then(|x| x.as_str()).map(String::from),
        versions: match v.get("versions") {
            Some(serde_json::Value::Object(m)) => m.iter().filter_map(|(k, x)| x.as_str().map(|u| (k.clone(), u.to_string()))).collect(),
            _ => Default::default(),
        },
    })
}

fn download(url: &str, dest: &Path) -> Result<Vec<u8>> {
    let resp = http().get(url).call().with_context(|| format!("GET {url}"))?;
    let mut buf = vec![];
    resp.into_reader().take(MAX_ZIP_BYTES + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > MAX_ZIP_BYTES {
        bail!("zip larger than {} MB", MAX_ZIP_BYTES / 1024 / 1024);
    }
    std::fs::create_dir_all(dest)?;
    Ok(buf)
}

/// Safe unzip: rejects path traversal (zip-slip) and caps total size. Code is never executed.
fn unzip(bytes: &[u8], dest: &Path) -> Result<u64> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes))?;
    let mut total = 0u64;
    for i in 0..zip.len() {
        let mut f = zip.by_index(i)?;
        let Some(rel) = f.enclosed_name() else { bail!("unsafe path in zip: {}", f.name()) };
        let out = dest.join(rel);
        if f.is_dir() {
            std::fs::create_dir_all(&out)?;
            continue;
        }
        total += f.size();
        if total > MAX_UNPACKED_BYTES {
            bail!("unpacked size over limit");
        }
        if let Some(p) = out.parent() {
            std::fs::create_dir_all(p)?;
        }
        let mut w = std::fs::File::create(&out)?;
        std::io::copy(&mut f, &mut w)?;
    }
    Ok(total)
}

fn scan_wp(cli: &Cli, conn: &Connection, run: &trace::Run, eco: &str, slug: &str, version: Option<String>, targets: &[String]) -> Result<()> {
    let info = run.step("resolve_version", || wp_info(eco, slug))?;
    conn.execute(
        "INSERT INTO package_meta (ecosystem, name, display_name, active_installs, tags, updated_at) VALUES (?1,?2,?3,?4,?5,?6)
         ON CONFLICT(ecosystem, name) DO UPDATE SET display_name=excluded.display_name, active_installs=excluded.active_installs, tags=excluded.tags, updated_at=excluded.updated_at",
        params![eco, slug, info.display_name, info.active_installs, serde_json::to_string(&info.tags)?, chrono::Utc::now().to_rfc3339()],
    )?;
    let url = info.zip_url(version.as_deref())?;
    let version = version.unwrap_or_else(|| info.version.clone());
    run.note("resolve_version", &format!("{slug}@{version} from {url}"))?;
    let work = std::env::temp_dir().join(format!("leapcheck-{}", run.id));
    let bytes = run.step("fetch", || download(&url, &work))?;
    let hash = format!("{:x}", Sha256::digest(&bytes));
    run.set_meta(Some(&hash), None)?;
    let res = (|| {
        run.step("unpack", || unzip(&bytes, &work))?;
        // Zips contain a top-level folder named after the slug.
        let root = if work.join(slug).is_dir() { work.join(slug) } else { work.clone() };
        scan_root(cli, conn, run, eco, slug, &version, &root, targets)
    })();
    let _ = std::fs::remove_dir_all(&work);
    res
}

/// True when the start of a PHP file is an encoder's loader stub: ionCube
/// (`extension_loaded('ionCube Loader')`, `ioncube_loader_<os>_<ver>`) or SourceGuardian
/// (`sg_load('...')`). Mentions in comments, namespaces or class names (e.g. ionCube's open-source
/// `ioncube\phpOpensslCryptor`) do not count.
pub fn is_encoded_php(head: &str) -> bool {
    let ioncube = regex::Regex::new(r#"(?i)extension_loaded\s*\(\s*['"]ioncube loader['"]|ioncube_loader_\w*\.(so|dll)|ioncube_loader_['"]?\s*\.|\b_il_exec\s*\("#).unwrap();
    let sourceguardian = regex::Regex::new(r#"\bsg_load\s*\(\s*['"]"#).unwrap();
    ioncube.is_match(head) || sourceguardian.is_match(head)
}

fn count_encoded(root: &Path) -> u32 {
    let mut n = 0;
    for e in walkdir::WalkDir::new(root).into_iter().filter_map(|e| e.ok()).filter(|e| e.file_type().is_file()) {
        if e.path().extension().map_or(false, |x| x == "php") {
            if let Ok(b) = std::fs::read(e.path()) {
                if is_encoded_php(&String::from_utf8_lossy(&b[..b.len().min(4096)])) {
                    n += 1;
                }
            }
        }
    }
    n
}

#[allow(clippy::too_many_arguments)]
fn scan_root(cli: &Cli, conn: &Connection, run: &trace::Run, eco: &str, name: &str, version: &str, root: &Path, targets: &[String]) -> Result<()> {
    if !root.is_dir() {
        bail!("not a directory: {}", root.display());
    }
    if eco == "pypi" {
        let meta = python::read_meta(root);
        return pypi::scan_python_root(cli, conn, run, name, version, root, targets, meta);
    }
    let rules = run.step("load_rules", || detect::Rules::load(&cli.rules))?;
    run.note("load_rules", &rules.summary())?;
    let analyzer = run.step("locate_analyzer", || php::PhpCompatibility::locate(&cli.php_tools))?;
    run.set_meta(None, Some(&format!("{} | {}", analyzer.id(), analyzer.version())))?;

    // Findings are attributed with every library copy found (e.g. phpseclib 1's Math/ and Crypt/
    // folders, or three copies of one parser); the stored list is then deduplicated.
    let all_components = run.step("detect_components", || Ok(detect::components(root, &rules)))?;
    let components = detect::dedupe_components(all_components.clone());
    let requirements = run.step("detect_requirements", || Ok(detect::requirements(root, &rules)))?;
    let encoded = count_encoded(root);
    if encoded > 0 {
        run.note("detect_encoded", &format!("{encoded} encoded files cannot be scanned"))?;
    }

    let mut per_target = vec![];
    for t in targets {
        let mut findings = run.step(&format!("analyze:php:{t}"), || analyzer.analyze(root, t))?;
        for f in findings.iter_mut() {
            f.component = detect::attribute(&f.file, &components).or_else(|| detect::attribute(&f.file, &all_components));
        }
        detect::post_process(root, &cli.rules, &mut findings);
        rules.apply_not_reached(name, version, &mut findings);
        per_target.push((t.clone(), findings));
    }
    let confirmed = |f: &Finding| rules.is_confirmed_break(name, f);
    run.step("store", || store(conn, &run.id, eco, "php", name, version, &components, &requirements, &per_target, encoded, &confirmed))?;
    Ok(())
}

/// Message prefix for errors when every error of a target lies in bundled library code.
pub const BUNDLED_PREFIX: &str = "In bundled library code (may only break if this code runs): ";

#[allow(clippy::too_many_arguments)]
/// `confirmed` marks bundled-library errors checked by hand as reachable (rules/confirmed-breaks.json).
fn store(
    conn: &Connection,
    run_id: &str,
    eco: &str,
    runtime: &str,
    name: &str,
    version: &str,
    comps: &[Component],
    reqs: &[Requirement],
    per_target: &[(String, Vec<Finding>)],
    encoded: u32,
    confirmed: &dyn Fn(&Finding) -> bool,
) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    tx.execute("INSERT OR IGNORE INTO package_version (ecosystem, name, version) VALUES (?1, ?2, ?3)", params![eco, name, version])?;
    let pv: i64 = tx.query_row("SELECT id FROM package_version WHERE ecosystem=?1 AND name=?2 AND version=?3", params![eco, name, version], |r| r.get(0))?;
    tx.execute("DELETE FROM component WHERE package_version_id=?1", params![pv])?;
    tx.execute("DELETE FROM requirement WHERE package_version_id=?1", params![pv])?;
    for c in comps {
        tx.execute(
            "INSERT INTO component (package_version_id, name, version, kind, path, detection, known_vulnerabilities) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![pv, c.name, c.version, c.kind, c.path, c.detection, c.known_vulnerabilities],
        )?;
    }
    for r in reqs {
        tx.execute("INSERT INTO requirement (package_version_id, name, evidence_file, evidence_line) VALUES (?1,?2,?3,?4)", params![pv, r.name, r.evidence_file, r.evidence_line])?;
    }
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    for (t, findings) in per_target {
        let target = format!("{runtime}:{t}");
        let errors = findings.iter().filter(|f| f.severity == "error").count() as i64;
        let warnings = findings.iter().filter(|f| f.severity == "warning").count() as i64;
        // Errors only inside bundled third-party libraries may sit in code the plugin never
        // calls, so they do not prove the plugin breaks: the verdict is "issues" (never
        // "compatible"). Any error in the plugin's own code, or a bundled-library error checked
        // by hand as reachable, keeps "breaks".
        let bundled_only = errors > 0 && findings.iter().filter(|f| f.severity == "error").all(|f| f.component.is_some() && !confirmed(f));
        let verdict = if errors > 0 && !bundled_only {
            "breaks"
        } else if encoded > 0 {
            "unknown"
        } else if warnings > 0 || bundled_only {
            "issues"
        } else {
            "compatible"
        };
        tx.execute("DELETE FROM result WHERE package_version_id=?1 AND target=?2", params![pv, target])?;
        tx.execute(
            "INSERT INTO result (package_version_id, target, run_id, verdict, errors, warnings, scanned_at) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![pv, target, run_id, verdict, errors, warnings, now],
        )?;
        let rid = tx.last_insert_rowid();
        for f in findings {
            let message = if bundled_only && f.severity == "error" { format!("{BUNDLED_PREFIX}{}", f.message) } else { f.message.clone() };
            tx.execute(
                "INSERT INTO finding (result_id, rule_id, severity, confidence, message, file, line, component, analyzer) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
                params![rid, f.rule_id, f.severity, f.confidence, message, f.file, f.line, f.component, f.analyzer],
            )?;
        }
        trace::log(run_id, "info", "store", "result stored", json!({"target": target, "verdict": verdict, "errors": errors, "warnings": warnings, "bundled_only": bundled_only}));
    }
    tx.commit()?;
    Ok(())
}

// ---------- Export ----------

fn export(conn: &Connection, out: &Path) -> Result<usize> {
    let mut n = 0;
    let mut stmt = conn.prepare("SELECT id, ecosystem, name, version FROM package_version ORDER BY ecosystem, name")?;
    let pvs: Vec<(i64, String, String, String)> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?.collect::<Result<_, _>>()?;
    let mut index: std::collections::BTreeMap<(String, String), Vec<String>> = Default::default();
    for (pv, eco, name, version) in pvs {
        let mut targets = serde_json::Map::new();
        let mut scanned_at = String::new();
        let mut rs = conn.prepare("SELECT id, target, verdict, errors, warnings, scanned_at, reason FROM result WHERE package_version_id=?1 ORDER BY target")?;
        let results: Vec<(i64, String, String, i64, i64, String, Option<String>)> =
            rs.query_map(params![pv], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)))?.collect::<Result<_, _>>()?;
        if results.is_empty() {
            continue;
        }
        for (rid, target, verdict, errors, warnings, at, reason) in results {
            scanned_at = scanned_at.max(at);
            let mut fs = conn.prepare("SELECT rule_id, severity, confidence, message, file, line, component, analyzer FROM finding WHERE result_id=?1 ORDER BY severity, file, line")?;
            let findings: Vec<serde_json::Value> = fs
                .query_map(params![rid], |r| {
                    Ok(json!({"rule_id": r.get::<_, String>(0)?, "severity": r.get::<_, String>(1)?, "confidence": r.get::<_, String>(2)?,
                        "message": r.get::<_, String>(3)?, "file": r.get::<_, String>(4)?, "line": r.get::<_, i64>(5)?,
                        "component": r.get::<_, Option<String>>(6)?, "analyzer": r.get::<_, String>(7)?}))
                })?
                .collect::<Result<_, _>>()?;
            let mut t = json!({"verdict": verdict, "errors": errors, "warnings": warnings, "findings": findings});
            // Only results with no scan behind them carry a reason (e.g. `unsupported_no_source`).
            if let Some(reason) = reason {
                t["reason"] = json!(reason);
            }
            targets.insert(target, t);
        }
        let comps: Vec<serde_json::Value> = conn
            .prepare("SELECT name, version, kind, path, detection, known_vulnerabilities FROM component WHERE package_version_id=?1 ORDER BY name")?
            .query_map(params![pv], |r| {
                Ok(json!({"name": r.get::<_, String>(0)?, "version": r.get::<_, Option<String>>(1)?, "kind": r.get::<_, String>(2)?,
                    "path": r.get::<_, String>(3)?, "detection": r.get::<_, String>(4)?, "known_vulnerabilities": r.get::<_, i64>(5)?}))
            })?
            .collect::<Result<_, _>>()?;
        let reqs: Vec<serde_json::Value> = conn
            .prepare("SELECT name, evidence_file, evidence_line FROM requirement WHERE package_version_id=?1 ORDER BY name")?
            .query_map(params![pv], |r| Ok(json!({"name": r.get::<_, String>(0)?, "evidence_file": r.get::<_, String>(1)?, "evidence_line": r.get::<_, i64>(2)?})))?
            .collect::<Result<_, _>>()?;
        let meta: Option<(Option<String>, Option<i64>, Option<String>)> = conn
            .query_row("SELECT display_name, active_installs, extra FROM package_meta WHERE ecosystem=?1 AND name=?2", params![eco, name], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()?;
        let (display_name, active_installs, extra) = meta.unwrap_or((None, None, None));
        let mut doc = json!({
            "schema": 1, "ecosystem": eco, "name": name, "version": version, "scanned_at": scanned_at,
            "display_name": display_name, "active_installs": active_installs,
            "engine_version": trace::ENGINE_VERSION, "targets": targets, "components": comps, "requirements": reqs
        });
        // Ecosystem-specific package metadata (PyPI: Requires-Python, classifiers, rank), additive.
        if let Some(x) = extra.and_then(|x| serde_json::from_str::<serde_json::Value>(&x).ok()).filter(|x| x.is_object()) {
            doc["metadata"] = x;
        }
        let dir = out.join("v1").join(&eco).join(&name);
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join(format!("{version}.json")), serde_json::to_vec(&doc)?)?;
        index.entry((eco, name)).or_default().push(version);
        n += 1;
    }
    for ((eco, name), mut versions) in index {
        // PyPI: no index.json here; `leapcheck site` folds the per-version documents into one
        // index.json per package (merged with the published one), see compact.rs.
        if eco == "pypi" {
            continue;
        }
        versions.sort_by(|a, b| detect::ver_cmp(a, b));
        let latest = versions.last().cloned();
        let dir = out.join("v1").join(&eco).join(&name);
        std::fs::write(dir.join("index.json"), serde_json::to_vec(&json!({"schema": 1, "ecosystem": eco, "name": name, "versions": versions, "latest": latest}))?)?;
        n += 1;
    }
    Ok(n)
}

// ---------- Trace viewer & health ----------

fn show_runs(conn: &Connection, id: Option<String>, failed: bool, limit: u32) -> Result<()> {
    if let Some(id) = id {
        let run: Option<serde_json::Value> = conn
            .query_row("SELECT id, kind, input, status, error, started_at, duration_ms, analyzer_version, input_hash, engine_version FROM run WHERE id=?1", params![id], |r| {
                Ok(json!({"id": r.get::<_, String>(0)?, "kind": r.get::<_, String>(1)?, "input": r.get::<_, String>(2)?, "status": r.get::<_, String>(3)?,
                    "error": r.get::<_, Option<String>>(4)?, "started_at": r.get::<_, String>(5)?, "duration_ms": r.get::<_, Option<i64>>(6)?,
                    "analyzer_version": r.get::<_, Option<String>>(7)?, "input_hash": r.get::<_, Option<String>>(8)?, "engine_version": r.get::<_, String>(9)?}))
            })
            .optional()?;
        let Some(run) = run else { bail!("run not found") };
        println!("{}", serde_json::to_string_pretty(&run)?);
        let mut st = conn.prepare("SELECT step, status, duration_ms, message FROM run_event WHERE run_id=?1 ORDER BY id")?;
        for row in st.query_map(params![id], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, Option<String>>(3)?)))? {
            let (step, status, ms, msg) = row?;
            println!("  {status:<6} {ms:>7} ms  {step:<24} {}", msg.unwrap_or_default());
        }
        return Ok(());
    }
    let sql = format!(
        "SELECT id, kind, status, started_at, duration_ms, substr(input,1,90), substr(COALESCE(error,''),1,80) FROM run {} ORDER BY started_at DESC LIMIT {limit}",
        if failed { "WHERE status='failed'" } else { "" }
    );
    let mut st = conn.prepare(&sql)?;
    for row in st.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, Option<i64>>(4)?, r.get::<_, String>(5)?, r.get::<_, String>(6)?))
    })? {
        let (id, kind, status, at, ms, input, err) = row?;
        println!("{id}  {status:<7} {kind:<13} {at}  {:>7} ms  {input} {err}", ms.unwrap_or(0));
    }
    Ok(())
}

fn health(conn: &Connection, hours: u32) -> Result<()> {
    let since = (chrono::Utc::now() - chrono::Duration::hours(hours as i64)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let (total, failed): (i64, i64) = conn.query_row(
        "SELECT COUNT(*), COALESCE(SUM(status='failed'),0) FROM run WHERE started_at >= ?1",
        params![since],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let top_errors: Vec<serde_json::Value> = conn
        .prepare("SELECT substr(error,1,120) e, COUNT(*) c FROM run WHERE status='failed' AND started_at >= ?1 GROUP BY e ORDER BY c DESC LIMIT 10")?
        .query_map(params![since], |r| Ok(json!({"error": r.get::<_, String>(0)?, "count": r.get::<_, i64>(1)?})))?
        .collect::<Result<_, _>>()?;
    let slow_steps: Vec<serde_json::Value> = conn
        .prepare("SELECT CASE WHEN step LIKE 'analyze:%' THEN 'analyze' ELSE step END s, COUNT(*), CAST(AVG(duration_ms) AS INT), MAX(duration_ms) FROM run_event WHERE started_at >= ?1 AND duration_ms > 0 GROUP BY s ORDER BY 3 DESC LIMIT 10")?
        .query_map(params![since], |r| Ok(json!({"step": r.get::<_, String>(0)?, "count": r.get::<_, i64>(1)?, "avg_ms": r.get::<_, i64>(2)?, "max_ms": r.get::<_, i64>(3)?})))?
        .collect::<Result<_, _>>()?;
    let verdicts: Vec<serde_json::Value> = conn
        .prepare("SELECT target, verdict, COUNT(*) FROM result GROUP BY target, verdict ORDER BY target, verdict")?
        .query_map([], |r| Ok(json!({"target": r.get::<_, String>(0)?, "verdict": r.get::<_, String>(1)?, "count": r.get::<_, i64>(2)?})))?
        .collect::<Result<_, _>>()?;
    let rate = if total > 0 { failed as f64 / total as f64 } else { 0.0 };
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "window_hours": hours, "runs": total, "failed": failed, "failure_rate": (rate * 1000.0).round() / 1000.0,
            "top_errors": top_errors, "slowest_steps": slow_steps, "verdicts_all_time": verdicts
        }))?
    );
    Ok(())
}
