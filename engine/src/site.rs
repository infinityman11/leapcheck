//! Static website generator: one honest, data-rich page per scanned plugin, plus home,
//! methodology, sitemap and robots. Pages only say what the scan data says.

use anyhow::Result;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;

const DEADLINE: &str = "2026-12-31T23:59:59Z";
const MAIN_TARGET: &str = "php:8.4";
const TARGETS: [&str; 3] = ["php:8.3", "php:8.4", "php:8.5"];
/// Python packages: the headline target and the chips shown on every package page.
const PY_MAIN_TARGET: &str = "python:3.13";
const PY_TARGETS: [&str; 3] = ["python:3.12", "python:3.13", "python:3.14"];
const MAX_ROWS: usize = 50;
/// The public source repository, linked from every page.
const REPO_URL: &str = "https://github.com/infinityman11/leapcheck";
/// Date of the privacy page's "Last updated" line, for its sitemap lastmod. Change both together.
const PRIVACY_UPDATED: &str = "2026-11-16";
/// Editorial guides (front matter + Markdown), relative to the working directory.
const GUIDES_DIR: &str = "content/guides";
/// The library index stays noindex until the dataset is big enough to be useful on its own.
const LIBRARY_INDEX_MIN_PLUGINS: usize = 100;

pub fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;")
}

/// Longest short name, in characters, before it is cut on a word boundary.
const SHORT_NAME_MAX: usize = 35;
/// Titles longer than this drop the " | LeapCheck" suffix.
const TITLE_MAX: usize = 60;

/// A short form of a WordPress.org display name for titles: the part before the first tagline
/// separator (" – ", " — ", " - ", " | ", ": "), capped at about SHORT_NAME_MAX characters on a
/// word boundary. Falls back to the full name when the cut would leave nothing.
fn short_name(display: &str) -> String {
    let display = display.trim();
    let cut = [" – ", " — ", " - ", " | ", ": "].iter().filter_map(|sep| display.find(sep)).min().unwrap_or(display.len());
    let mut s = display[..cut].trim();
    if s.is_empty() {
        s = display;
    }
    if s.chars().count() <= SHORT_NAME_MAX {
        return s.to_string();
    }
    let mut out = String::new();
    for w in s.split_whitespace() {
        let next = if out.is_empty() { w.chars().count() } else { out.chars().count() + 1 + w.chars().count() };
        if next > SHORT_NAME_MAX {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(w);
    }
    if out.is_empty() {
        out = s.chars().take(SHORT_NAME_MAX).collect();
    }
    let out = out.trim_end_matches(|c: char| c.is_whitespace() || ",;&+(/".contains(c)).to_string();
    format!("{out}…")
}

/// "{title} | LeapCheck" when that fits in TITLE_MAX characters, otherwise the bare title.
/// Package titles drop the brand first, then the short answer, to stay within TITLE_MAX.
fn branded(title: &str) -> String {
    let t = format!("{title} | LeapCheck");
    if t.chars().count() <= TITLE_MAX { t } else { title.to_string() }
}

/// Today's date (UTC) as YYYY-MM-DD, for sitemap lastmod of pages rebuilt on every run.
fn build_date() -> String {
    chrono::Utc::now().format("%Y-%m-%d").to_string()
}

/// Decode the few HTML entities WordPress.org uses in plugin names.
pub fn decode_entities(s: &str) -> String {
    s.replace("&#8211;", "–").replace("&#8212;", "—").replace("&#8217;", "’").replace("&#039;", "'")
        .replace("&quot;", "\"").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

#[derive(Deserialize, Clone)]
struct Fix {
    rule_prefix: String,
    title: String,
    plain_explanation: String,
    what_to_do: String,
}

fn fix_for<'a>(fixes: &'a [Fix], rule: &str) -> Option<&'a Fix> {
    fixes.iter().filter(|f| rule.starts_with(&f.rule_prefix)).max_by_key(|f| f.rule_prefix.len())
}

struct Target {
    verdict: String,
    errors: i64,
    warnings: i64,
    findings: Vec<(String, String, String, String, String, i64, Option<String>)>, // rule, severity, confidence, message, file, line, component
}

/// Which directory a package comes from: WordPress.org plugins and themes (separate URL
/// namespaces because a plugin and a theme may share a slug) or PyPI.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Kind {
    Plugin,
    Theme,
    Python,
}

impl Kind {
    const ALL: [Kind; 3] = [Kind::Plugin, Kind::Theme, Kind::Python];
    /// The WordPress kinds (library index, plugin-specific copy).
    const WP: [Kind; 2] = [Kind::Plugin, Kind::Theme];
    /// Folder under v1/ holding the exported JSON.
    fn eco(self) -> &'static str {
        match self { Kind::Plugin => "wordpress-plugin", Kind::Theme => "wordpress-theme", Kind::Python => "pypi" }
    }
    /// Site folder ("plugins" / "themes" are also the WordPress.org directory paths).
    fn dir(self) -> &'static str {
        match self { Kind::Plugin => "plugins", Kind::Theme => "themes", Kind::Python => "python" }
    }
    /// Singular noun, also the WordPress.org support-forum path ("plugin" / "theme").
    fn noun(self) -> &'static str {
        match self { Kind::Plugin => "plugin", Kind::Theme => "theme", Kind::Python => "package" }
    }
    fn title(self) -> &'static str {
        match self { Kind::Plugin => "Plugin", Kind::Theme => "Theme", Kind::Python => "Package" }
    }
    fn plural_title(self) -> &'static str {
        match self { Kind::Plugin => "Plugins", Kind::Theme => "Themes", Kind::Python => "Python packages" }
    }
    /// The target the page headline answers for.
    fn main_target(self) -> &'static str {
        if self == Kind::Python { PY_MAIN_TARGET } else { MAIN_TARGET }
    }
    /// Runtime name shown with versions: "PHP" / "Python".
    fn runtime(self) -> &'static str {
        if self == Kind::Python { "Python" } else { "PHP" }
    }
}

/// End of security support for the oldest PHP branch still supported (the home countdown).
#[derive(Clone, Debug, PartialEq)]
struct Eol {
    branch: String,
    /// YYYY-MM-DD
    date: String,
}

/// Build-time facts read from data, not code: which PHP targets the results contain, how far
/// the PHP rules are complete, and the PHP end-of-life date.
#[derive(Clone, Debug)]
struct Site {
    /// PHP targets present in the exported results ("php:8.3", ...), oldest first.
    php_targets: Vec<String>,
    /// Newest PHP version the rules cover in full (rules/php-rule-coverage.json); results for
    /// newer targets are "early results".
    full_through: String,
    eol: Eol,
}

impl Default for Site {
    fn default() -> Self {
        Site { php_targets: TARGETS.iter().map(|s| s.to_string()).collect(), full_through: "8.5".into(), eol: Eol { branch: "8.2".into(), date: DEADLINE[..10].into() } }
    }
}

impl Site {
    /// `rules` holds php-rule-coverage.json; `versions` is the PHP branch list
    /// (v1/php-versions.json in the site output, else lists/php-versions.json).
    fn load(rules: &Path, versions: &[&Path], pkgs: &[Pkg], today: &str) -> Site {
        let mut site = Site::default();
        let mut found: Vec<String> = pkgs.iter().filter(|p| Kind::WP.contains(&p.kind)).flat_map(|p| p.targets.keys()).filter(|t| t.starts_with("php:")).cloned().collect::<BTreeSet<_>>().into_iter().collect();
        found.sort_by(|a, b| crate::detect::ver_cmp(&a[4..], &b[4..]));
        if !found.is_empty() {
            site.php_targets = found;
        }
        if let Some(v) = std::fs::read_to_string(rules.join("php-rule-coverage.json")).ok().and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok()) {
            if let Some(t) = v["full_coverage_through"].as_str().filter(|t| t.split('.').count() == 2) {
                site.full_through = t.to_string();
            }
        }
        if let Some(e) = versions.iter().find_map(|p| std::fs::read_to_string(p).ok()).and_then(|s| eol_from_versions(&s, today)) {
            site.eol = e;
        }
        site
    }

    /// True for a PHP target newer than the rules cover in full.
    fn is_early(&self, target: &str) -> bool {
        target.strip_prefix("php:").map_or(false, |v| crate::detect::ver_cmp(v, &self.full_through) == std::cmp::Ordering::Greater)
    }

    fn targets(&self, kind: Kind) -> Vec<String> {
        if kind == Kind::Python { PY_TARGETS.iter().map(|s| s.to_string()).collect() } else { self.php_targets.clone() }
    }

    /// "PHP 8.3, 8.4 and 8.5" (+ " (8.6: early results)") for copy about the scan results.
    fn versions_text(&self, kind: Kind) -> String {
        let ts = self.targets(kind);
        let vs: Vec<&str> = ts.iter().map(|t| t.split_once(':').map(|x| x.1).unwrap_or(t)).collect();
        let list = match vs.len() {
            0 => String::new(),
            1 => vs[0].to_string(),
            n => format!("{} and {}", vs[..n - 1].join(", "), vs[n - 1]),
        };
        let early: Vec<&str> = ts.iter().filter(|t| self.is_early(t)).map(|t| &t[4..]).collect();
        let note = if early.is_empty() { String::new() } else { format!(" ({}: early results)", early.join(", ")) };
        format!("{} {list}{note}", kind.runtime())
    }

    /// "31 December 2026"
    fn eol_long(&self) -> String {
        chrono::NaiveDate::parse_from_str(&self.eol.date, "%Y-%m-%d").map(|d| d.format("%-d %B %Y").to_string()).unwrap_or_else(|_| self.eol.date.clone())
    }
    fn eol_short(&self) -> String {
        chrono::NaiveDate::parse_from_str(&self.eol.date, "%Y-%m-%d").map(|d| d.format("%-d %b %Y").to_string()).unwrap_or_else(|_| self.eol.date.clone())
    }
}

/// The oldest PHP 8.x branch whose security support has not ended on `today` (YYYY-MM-DD),
/// from a php-versions.json document.
fn eol_from_versions(json: &str, today: &str) -> Option<Eol> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let mut best: Option<Eol> = None;
    for b in v["branches"].as_array()? {
        let (Some(branch), Some(until)) = (b["branch"].as_str(), b["security_support_until"].as_str()) else { continue };
        if !branch.starts_with("8.") || iso_date(until).is_empty() || until < today {
            continue;
        }
        if best.as_ref().map_or(true, |e| crate::detect::ver_cmp(branch, &e.branch) == std::cmp::Ordering::Less) {
            best = Some(Eol { branch: branch.to_string(), date: until[..10].to_string() });
        }
    }
    best
}

/// A verdict chip for one target; `early` softens a clean result, `None` = not checked yet.
fn chip_for(v: Option<&str>, early: bool) -> String {
    match v {
        None => "<span class=\"chip unk\">Not checked yet</span>".to_string(),
        Some("compatible") if early => "<span class=\"chip ok\">✅ No known problems yet</span>".to_string(),
        Some(v) => chip(v),
    }
}

/// "php:8.4" -> "PHP 8.4", "python:3.13" -> "Python 3.13".
fn target_label(t: &str) -> String {
    match t.split_once(':') {
        Some(("python", v)) => format!("Python {v}"),
        Some((_, v)) => format!("PHP {v}"),
        None => t.to_string(),
    }
}

/// Which package pages search engines may index (LEAPCHECK_INDEX_PLUGINS at build time; the same
/// switch covers plugin and theme pages):
///   "1"/"all" (default since the accuracy gate passed on 2026-12-04): every page with a verdict;
///   "compatible": only compatible pages; "0"/"none"/other: none.
/// Closed packages and Python pages have their own noindex rules.
/// Directory pages (/plugins/, /themes/ and their pagination) are indexable only in "all".
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum IndexMode {
    Compatible,
    All,
    None,
}

impl IndexMode {
    fn parse(v: Option<&str>) -> IndexMode {
        match v {
            Some("compatible") => IndexMode::Compatible,
            None | Some("1") | Some("all") => IndexMode::All,
            _ => IndexMode::None,
        }
    }
    fn from_env() -> IndexMode {
        IndexMode::parse(std::env::var("LEAPCHECK_INDEX_PLUGINS").ok().as_deref())
    }
    fn allows(self, verdict: &str) -> bool {
        match self {
            IndexMode::All => verdict != "unknown",
            IndexMode::Compatible => verdict == "compatible",
            IndexMode::None => false,
        }
    }
    fn directories(self) -> bool {
        self == IndexMode::All
    }
}

/// Rows per directory page (/plugins/, /plugins/page/2/, ...), so no page grows huge.
const DIR_PAGE_SIZE: usize = 500;
/// Library index pages hold about this many package links each (the whole index was over 1 MB).
const LIB_PAGE_LINKS: usize = 1500;

/// A slug that is safe to use as a single path segment.
pub(crate) fn valid_slug(s: &str) -> bool {
    // Same rule for PyPI names, which are PEP 503 normalised (lower case, `-`) on export.
    !s.is_empty() && s.len() <= 200 && !s.starts_with('.') && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
}

struct Pkg {
    kind: Kind,
    slug: String,
    display: String,
    installs: Option<i64>,
    version: String,
    scanned_at: String,
    targets: BTreeMap<String, Target>,
    components: Vec<(String, Option<String>, String, String, i64)>, // name, version, path, detection, vulns
    requirements: Vec<(String, String, i64)>,
    history: Vec<(String, String)>, // version, verdict on main target
    /// Popularity rank in the package list (PyPI), lower is more popular.
    rank: Option<i64>,
    /// Ecosystem metadata from the export (PyPI: requires_python, python_classifiers, summary).
    meta: serde_json::Value,
    /// The latest version was not checked: the release ships compiled code only (PyPI result reason
    /// `unsupported_no_source`). Its page has no verdict and is noindex; it is left out of verdict counts.
    unsupported: bool,
}

impl Pkg {
    fn main(&self) -> Option<&Target> {
        self.targets.get(self.kind.main_target())
    }
    fn main_verdict(&self) -> &str {
        self.main().map(|t| t.verdict.as_str()).unwrap_or("unknown")
    }
}

/// While true, every "breaks" verdict is shown as possible errors that are still being verified
/// (page title, badge, lead, meta description, JSON-LD), not as confirmed errors. The verdict
/// value in the JSON API stays `breaks`. Set to false to show "Errors found" again.
pub const BREAKS_PROVISIONAL: bool = true;

/// Badge label of a "breaks" verdict.
pub const fn breaks_label() -> &'static str {
    if BREAKS_PROVISIONAL { "Possible errors found (being verified)" } else { "Errors found" }
}

/// "3 errors" / "3 possible errors" for the error count of a "breaks" page.
fn breaks_count(e: i64) -> String {
    let word = if BREAKS_PROVISIONAL { "possible error" } else { "error" };
    if e == 1 { format!("1 {word}") } else { format!("{e} {word}s") }
}

fn verdict_word(v: &str) -> &'static str {
    match v {
        "compatible" => "Compatible",
        "issues" => "Runs, with warnings",
        "breaks" => breaks_label(),
        _ => "Not scannable",
    }
}

fn chip(v: &str) -> String {
    let (cls, icon) = match v {
        "compatible" => ("ok", "✅"),
        "issues" => ("warn", "⚠️"),
        "breaks" => ("bad", "❌"),
        _ => ("unk", "❓"),
    };
    format!("<span class=\"chip {cls}\">{icon} {}</span>", verdict_word(v))
}

const CSS: &str = r#"
:root{--bg:#fbfaf7;--fg:#1d1f24;--mut:#5d6370;--card:#fff;--line:#e4e1da;--acc:#2f5bd3;--ok:#1f7a45;--warn:#9a6400;--bad:#b3261e;--unk:#5d6370}
@media (prefers-color-scheme:dark){:root{--bg:#14161a;--fg:#e8e6e1;--mut:#a3a8b3;--card:#1c1f24;--line:#2d3138;--acc:#8aa8ff;--ok:#5fcf8c;--warn:#f0b450;--bad:#ff8a80;--unk:#a3a8b3}}
*{box-sizing:border-box}body{margin:0;background:var(--bg);color:var(--fg);font:16px/1.6 system-ui,-apple-system,Segoe UI,Roboto,sans-serif}
.wrap{max-width:920px;margin:0 auto;padding:24px 16px 64px}a{color:var(--acc)}
header.top{display:flex;justify-content:space-between;align-items:center;gap:12px;flex-wrap:wrap;margin-bottom:24px}
.brand{font-weight:800;font-size:20px;text-decoration:none;color:var(--fg)}.brand span{color:var(--acc)}
h1{font-size:clamp(26px,4vw,36px);line-height:1.2;margin:8px 0}h2{font-size:21px;margin:36px 0 10px}
.lead{font-size:18px;color:var(--mut)}.card{background:var(--card);border:1px solid var(--line);border-radius:12px;padding:18px;margin:14px 0}
.chips{display:flex;gap:10px;flex-wrap:wrap}.chipbox{display:flex;flex-direction:column;gap:4px}.chipbox b{font-size:13px;color:var(--mut)}
.chip{display:inline-block;padding:6px 10px;border-radius:999px;border:1px solid var(--line);font-weight:600;font-size:14px}
.chip.ok{color:var(--ok)}.chip.warn{color:var(--warn)}.chip.bad{color:var(--bad)}.chip.unk{color:var(--unk)}
table{width:100%;border-collapse:collapse;font-size:14px}th,td{text-align:left;padding:8px 6px;border-bottom:1px solid var(--line);vertical-align:top}
th{color:var(--mut);font-weight:600}.scroll{overflow-x:auto}code{font-size:13px;word-break:break-all}
.small{font-size:13px;color:var(--mut)}.cta{display:inline-block;background:var(--acc);color:#fff;padding:10px 16px;border-radius:8px;text-decoration:none;font-weight:600}
@media (prefers-color-scheme:dark){.cta{color:#14161a}}
.count{font-size:clamp(28px,6vw,44px);font-weight:800;letter-spacing:-.5px}
input[type=search]{width:100%;padding:12px;border-radius:8px;border:1px solid var(--line);background:var(--card);color:var(--fg);font-size:16px}
footer{margin-top:48px;border-top:1px solid var(--line);padding-top:16px;font-size:13px;color:var(--mut)}
details summary{cursor:pointer;font-weight:600}
.guide code{word-break:normal;overflow-wrap:anywhere}.lib{border-bottom:1px solid var(--line);padding:4px 0 8px}.lib h3{margin:12px 0 0;overflow-wrap:anywhere}.lib ul{margin:6px 0;padding-left:20px}
"#;

fn page(title: &str, desc: &str, canonical: &str, noindex: bool, jsonld: &str, body: &str) -> String {
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<title>{t}</title><meta name=\"description\" content=\"{d}\"><link rel=\"canonical\" href=\"{c}\">{robots}\
<meta property=\"og:title\" content=\"{t}\"><meta property=\"og:description\" content=\"{d}\"><meta property=\"og:type\" content=\"website\">\
<style>{css}</style>{jsonld}</head><body><div class=\"wrap\">\
<header class=\"top\"><a class=\"brand\" href=\"/\">Leap<span>Check</span></a><nav class=\"small\"><a href=\"/plugins/\">Plugins</a> · <a href=\"/themes/\">Themes</a> · <a href=\"/python/\">Python</a> · <a href=\"/libraries/\">Libraries</a> · <a href=\"/guides/\">Guides</a> · <a href=\"/about/how-we-scan/\">How we scan</a> · <a href=\"https://github.com/infinityman11/leapcheck\">Open source</a></nav></header>\
{body}\
<footer>LeapCheck checks public plugin, theme and Python package code for PHP and Python version compatibility with open-source static analysis. Results are automated and are not a guarantee. \
LeapCheck is not affiliated with WordPress, the WordPress Foundation, the Python Software Foundation or any plugin, theme or package author; names are trademarks of their owners. \
PHP is a trademark of The PHP Group. Python is a trademark of the Python Software Foundation. \
<a href=\"/about/how-we-scan/\">Methodology and limits</a> · <a href=\"/privacy/\">Privacy</a> · <a href=\"https://github.com/infinityman11/leapcheck/issues/new?title=Wrong%20result\">Report a wrong result</a></footer>\
</div></body></html>",
        t = esc(title), d = esc(desc), c = esc(canonical), css = CSS,
        robots = if noindex { "<meta name=\"robots\" content=\"noindex,follow\">" } else { "" },
    )
}

/// Build the page model from the exported result files (public/v1/...), so the site can be
/// regenerated from public data alone, e.g. after merging parallel scan shards.
fn load(out: &Path) -> Result<Vec<Pkg>> {
    let mut pkgs = vec![];
    for kind in Kind::ALL {
        load_kind(out, kind, &mut pkgs)?;
    }
    Ok(pkgs)
}

fn load_kind(out: &Path, kind: Kind, pkgs: &mut Vec<Pkg>) -> Result<()> {
    let dir = out.join("v1").join(kind.eco());
    let Ok(rd) = std::fs::read_dir(&dir) else { return Ok(()) };
    for e in rd.flatten() {
        let pdir = e.path();
        let Ok(idx) = std::fs::read_to_string(pdir.join("index.json")) else { continue };
        let idx: serde_json::Value = serde_json::from_str(&idx)?;
        let slug = idx["name"].as_str().unwrap_or_default().to_string();
        if !valid_slug(&slug) {
            eprintln!("{}", serde_json::json!({"level": "warn", "step": "site", "msg": "skipping package with invalid slug", "attrs": {"kind": kind.noun(), "dir": pdir.display().to_string()}}));
            continue;
        }
        let mut versions: Vec<String> = idx["versions"].as_array().map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect()).unwrap_or_default();
        versions.sort_by(|a, b| crate::detect::ver_cmp(a, b));
        let mut docs = vec![];
        for v in &versions {
            // PyPI: every version's document is in index.json (`results`); WordPress: one file per kept version.
            if let Some(d) = idx["results"].get(v.as_str()).filter(|d| d.is_object()) {
                docs.push(d.clone());
            } else if let Ok(t) = std::fs::read_to_string(pdir.join(format!("{v}.json"))) {
                docs.push(serde_json::from_str::<serde_json::Value>(&t)?);
            }
        }
        let Some(doc) = docs.last().cloned() else { continue };
        // Versions whose files were pruned (index.json `older`) keep their place in the history.
        let older = idx["older"].as_array().cloned().unwrap_or_default();
        let history = older.iter().chain(docs.iter()).map(|d| (d["version"].as_str().unwrap_or("").to_string(), d["targets"][kind.main_target()]["verdict"].as_str().unwrap_or("unknown").to_string())).collect();
        let mut targets = BTreeMap::new();
        if let Some(ts) = doc["targets"].as_object() {
            for (t, v) in ts {
                let findings = v["findings"].as_array().map(|a| a.iter().map(|f| (
                    f["rule_id"].as_str().unwrap_or("").to_string(), f["severity"].as_str().unwrap_or("").to_string(),
                    f["confidence"].as_str().unwrap_or("").to_string(), f["message"].as_str().unwrap_or("").to_string(),
                    f["file"].as_str().unwrap_or("").to_string(), f["line"].as_i64().unwrap_or(0), f["component"].as_str().map(String::from),
                )).collect()).unwrap_or_default();
                targets.insert(t.clone(), Target {
                    verdict: v["verdict"].as_str().unwrap_or("unknown").to_string(),
                    errors: v["errors"].as_i64().unwrap_or(0), warnings: v["warnings"].as_i64().unwrap_or(0), findings,
                });
            }
        }
        let components = doc["components"].as_array().map(|a| a.iter().map(|c| (
            c["name"].as_str().unwrap_or("").to_string(), c["version"].as_str().map(String::from),
            c["path"].as_str().unwrap_or("").to_string(), c["detection"].as_str().unwrap_or("").to_string(), c["known_vulnerabilities"].as_i64().unwrap_or(0),
        )).collect()).unwrap_or_default();
        let requirements = doc["requirements"].as_array().map(|a| a.iter().map(|r| (
            r["name"].as_str().unwrap_or("").to_string(), r["evidence_file"].as_str().unwrap_or("").to_string(), r["evidence_line"].as_i64().unwrap_or(0),
        )).collect()).unwrap_or_default();
        pkgs.push(Pkg {
            display: doc["display_name"].as_str().map(String::from).unwrap_or_else(|| slug.clone()),
            installs: doc["active_installs"].as_i64(),
            version: doc["version"].as_str().unwrap_or("").to_string(),
            scanned_at: doc["scanned_at"].as_str().unwrap_or("").to_string(),
            rank: doc["metadata"]["rank"].as_i64(),
            meta: doc["metadata"].clone(),
            unsupported: doc["targets"][kind.main_target()]["reason"].as_str() == Some(crate::pypi::UNSUPPORTED_NO_SOURCE),
            kind, slug, targets, components, requirements, history,
        });
    }
    Ok(())
}

/// Whether a package page may be indexed: the gate must allow its verdict, and the page must carry
/// something of its own (findings, libraries, requirements, history) or be for a popular package.
/// A package in the PyPI list (it carries a popularity rank) counts as popular.
fn pkg_indexable(p: &Pkg, mode: IndexMode) -> bool {
    let main = p.main();
    let verdict = p.main_verdict();
    let has_unique = main.map_or(false, |t| !t.findings.is_empty()) || !p.components.is_empty() || !p.requirements.is_empty() || p.history.len() >= 2;
    !p.unsupported && mode.allows(verdict) && (has_unique || p.installs.unwrap_or(0) >= 10_000 || p.rank.is_some())
}

/// `lib_urls` maps a library name to its entry on the paginated library index.
#[cfg(test)]
fn pkg_page(p: &Pkg, fixes: &[Fix], base: &str, mode: IndexMode, lib_urls: &BTreeMap<String, String>) -> (String, bool) {
    pkg_page_with(p, fixes, base, mode, lib_urls, &BTreeSet::new(), &[], &Site::default())
}

/// Guide links for a result page (docs/marketing/seo-site-spec.md §4): at most 3, most relevant
/// first, only guides that exist. Returns (slug, anchor text).
fn learn_more(p: &Pkg, guides: &BTreeSet<String>) -> Vec<(&'static str, &'static str)> {
    let mut want: Vec<(&'static str, &'static str)> = vec![];
    let verdict = p.main_verdict();
    let findings: Vec<&(String, String, String, String, String, i64, Option<String>)> = p.main().map(|t| t.findings.iter().filter(|f| f.1 != "info").collect()).unwrap_or_default();
    if p.kind == Kind::Python {
        let rules: Vec<&str> = findings.iter().map(|f| f.0.as_str()).collect();
        if rules.iter().any(|r| r.starts_with("python.removed.distutils")) {
            want.push(("distutils-removed-python-3-12", "distutils was removed in Python 3.12: what to use"));
        }
        if rules.iter().any(|r| r.starts_with("python.removed.") && !r.starts_with("python.removed.distutils")) {
            want.push(("python-3-13-removed-modules", "Modules removed in Python 3.13 and their replacements"));
        }
        if verdict != "compatible" || want.is_empty() {
            want.push(("python-3-13-package-compatibility", "How to check your packages before upgrading to Python 3.13"));
        }
    } else {
        let has = |prefixes: &[&str]| findings.iter().any(|f| prefixes.iter().any(|x| f.0.starts_with(x)));
        if has(&["PHPCompatibility.FunctionDeclarations.RemovedImplicitlyNullableParam"]) {
            want.push(("wordpress-php-8-4-errors", "PHP 8.4 \"implicitly nullable\" messages explained"));
        }
        if has(&["PHPCompatibility.Constants.RemovedConstants", "PHPCompatibility.ParameterValues.RemovedTriggerErrorLevel"]) {
            want.push(("wordpress-php-8-4-errors", "What PHP 8.4 error messages mean"));
        }
        if has(&["PHPCompatibility.Extensions.RemovedExtensions"]) || p.requirements.iter().any(|r| matches!(r.0.as_str(), "imap" | "pspell" | "oci8")) {
            want.push(("php-8-4-changes-wordpress", "Extensions PHP 8.4 moved out of the standard build"));
        }
        if has(&["PHPCompatibility.FunctionUse.RemovedFunctions", "PHPCompatibility.Syntax.RemovedCurlyBraceArrayAccess", "PHPCompatibility.LanguageConstructs.", "PHPCompatibility.TypeCasts.RemovedTypeCasts", "PHPCompatibility.ControlStructures.RemovedTerminatingCaseWithSemicolon"]) {
            want.push(("php-8-4-changes-wordpress", "What changed in PHP 8.3, 8.4 and 8.5"));
        }
        if findings.iter().any(|f| f.6.is_some()) || !p.components.is_empty() {
            want.push(("hidden-libraries-php-upgrades", "Why bundled libraries block PHP upgrades"));
        }
        if verdict == "breaks" {
            want.push(("php-8-4-wordpress-plugins-not-compatible", "What to do when a plugin isn't ready"));
        }
        if verdict == "issues" && want.is_empty() {
            want.push(("wordpress-php-8-4-errors", "Deprecated vs fatal: what the warnings mean"));
        }
    }
    let mut seen = BTreeSet::new();
    want.into_iter().filter(|(g, _)| guides.contains(*g) && seen.insert(*g)).take(3).collect()
}

/// `guides` holds the slugs of existing guides; `related` the "Also bundles" block (§5).
#[allow(clippy::too_many_arguments)]
fn pkg_page_with(p: &Pkg, fixes: &[Fix], base: &str, mode: IndexMode, lib_urls: &BTreeMap<String, String>, guides: &BTreeSet<String>, related: &[(String, Vec<&Pkg>)], site: &Site) -> (String, bool) {
    if p.unsupported {
        return (unsupported_page(p, base), false);
    }
    let kind = p.kind;
    let py = kind == Kind::Python;
    let noun = kind.noun();
    let main = p.main();
    let (verdict, e, w) = main.map(|t| (t.verdict.as_str(), t.errors, t.warnings)).unwrap_or(("unknown", 0, 0));
    let rt = target_label(kind.main_target()); // "PHP 8.4" / "Python 3.13"
    let main_early = site.is_early(kind.main_target());
    let date = p.scanned_at.get(..10).unwrap_or("");
    let name = &p.display;
    let short = short_name(name);
    // Short subject for <title>, og:title, JSON-LD names and the meta description.
    let short_subject = match kind {
        Kind::Theme => format!("{short} theme"),
        _ => short.clone(),
    };
    // Full name in the H1 and body: "{name}" for plugins and packages, "the {name} theme" for themes.
    let the_subject = match kind {
        Kind::Theme => format!("the {name} theme"),
        _ => name.clone(),
    };
    let es = if verdict == "breaks" { breaks_count(e) } else if e == 1 { "1 error".to_string() } else { format!("{e} errors") };
    let ws = if w == 1 { "1 warning".to_string() } else { format!("{w} warnings") };
    // The question, then a short answer when it still fits in TITLE_MAX characters.
    let (question, answer) = match verdict {
        "compatible" if main_early => (format!("Is {short_subject} compatible with {rt}?"), " No known problems yet".to_string()),
        "compatible" => (format!("Is {short_subject} compatible with {rt}?"), format!(" Yes, v{}", p.version)),
        "issues" => (format!("Is {short_subject} compatible with {rt}?"), format!(" Runs, {ws}")),
        "breaks" if BREAKS_PROVISIONAL => (format!("Is {short_subject} compatible with {rt}?"), format!(" {es} (being verified)")),
        "breaks" => (format!("Is {short_subject} compatible with {rt}?"), format!(" {es} found")),
        _ => (format!("{short_subject} {rt} compatibility"), ": not scannable".to_string()),
    };
    let full = format!("{question}{answer}");
    let title = if full.chars().count() <= TITLE_MAX { branded(&full) } else { question };
    let plain = match verdict {
        "compatible" if main_early => "no known problems yet (early results)",
        "compatible" => "no problems found",
        "issues" => "runs, with deprecation warnings",
        "breaks" if BREAKS_PROVISIONAL => "possible errors found that could stop it working (being verified)",
        "breaks" => "errors found that can stop it working",
        _ => "could not be fully scanned",
    };
    let others = site.targets(kind).iter().filter(|t| t.as_str() != kind.main_target()).map(|t| t.split_once(':').map(|x| x.1).unwrap_or(t).to_string()).collect::<Vec<_>>().join(" and ");
    let desc = format!("{short_subject} {} on {rt}: {plain}. {es}, {ws} from a static scan on {date}. See files, lines and fixes, plus {} {others}.", p.version, kind.runtime());
    let index = pkg_indexable(p, mode);
    let canonical = format!("{base}/{}/{}/", kind.dir(), p.slug);

    let mut b = String::new();
    let _ = write!(b, "<p class=\"small\"><a href=\"/\">Home</a> › <a href=\"/{}/\">{}</a> › {}</p>", kind.dir(), kind.plural_title(), esc(name));
    let _ = write!(b, "<h1>Is {} compatible with {rt}?</h1>", esc(&the_subject));
    let answer = match verdict {
        "compatible" => format!("Version {} of {} showed no {rt} compatibility problems in our static scan of {date}.", esc(&p.version), esc(&the_subject)),
        "unknown" => format!("Version {} of {} contains code we could not scan (for example encoded files), so we can't give a verdict.", esc(&p.version), esc(&the_subject)),
        "breaks" if BREAKS_PROVISIONAL => format!("Version {} of {} has {es} and {ws} on {rt} in our static scan of {date}. We are still verifying these results.", esc(&p.version), esc(&the_subject)),
        _ => format!("Version {} of {} has {es} and {ws} on {rt} in our static scan of {date}.", esc(&p.version), esc(&the_subject)),
    };
    let _ = write!(b, "<p class=\"lead\">{answer}</p><div class=\"card\"><div class=\"chips\">");
    let mut early_shown = false;
    for t in site.targets(kind) {
        let early = site.is_early(&t);
        early_shown |= early && p.targets.contains_key(&t);
        let label = if early { format!("{} (early results)", target_label(&t)) } else { target_label(&t) };
        let _ = write!(b, "<div class=\"chipbox\"><b>{label}</b>{}</div>", chip_for(p.targets.get(&t).map(|x| x.verdict.as_str()), early));
    }
    let _ = write!(b, "</div><p class=\"small\">Version scanned: {} · Scanned: {date} · <a href=\"/v1/{}/{}/{}.json\">Raw data (JSON)</a> · This is an automated static scan, not a guarantee. <a href=\"/about/how-we-scan/\">How we scan</a></p>{}</div>",
        esc(&p.version), kind.eco(), esc(&p.slug), if kind == Kind::Python { "index".to_string() } else { esc(&p.version) },
        if early_shown { format!("<p class=\"small\"><b>Early results</b> for PHP versions newer than {}: the open-source rules for these versions may still be incomplete, so “no known problems yet” is not a clean bill of health.</p>", esc(&site.full_through)) } else { String::new() });

    // What this means
    let meaning = match (verdict, py) {
        ("compatible", false) => "We found no code in this version that is known to break or be deprecated on PHP 8.4. Still test your whole site on a staging copy before upgrading.".to_string(),
        ("issues", false) => format!("The {noun} should keep running on PHP 8.4, but it uses features PHP has deprecated. Deprecations don't stop your site today; they can become errors in a later PHP version, and they may fill your error log."),
        ("breaks", false) if BREAKS_PROVISIONAL => "Our scan found code in this version that newer PHP versions removed or changed. We are still verifying these results: some may sit in code that never runs. Where such code does run, a page or the whole site can stop with an error after upgrading. Check the findings below, especially any inside bundled libraries.".to_string(),
        ("breaks", false) => "This version uses code that newer PHP versions removed or changed. Depending on which feature is used, a page or the whole site can stop with an error after upgrading. Check the findings below, especially any inside bundled libraries.".to_string(),
        (_, false) => format!("Part of this {noun}'s code is encoded or otherwise unreadable to our scanner, so we can't tell. Ask the {noun}'s author whether it supports PHP 8.4."),
        ("compatible", true) => format!("We found no use of standard-library modules or functions that {rt} removed or deprecated in this version. Still run your own tests on {rt} before upgrading."),
        ("issues", true) => format!("The package should keep working on {rt}, but it uses standard-library features that are deprecated. They print DeprecationWarning today and can be removed in a later Python version."),
        ("breaks", true) => format!("This version imports or calls standard-library code that {rt} removed, or its metadata excludes {rt}. Code that uses it fails with ImportError or AttributeError. Check the findings below for the file and line."),
        (_, true) => "We could not read this package's code, so we can't tell.".to_string(),
    };
    let _ = write!(b, "<h2>What this means for you</h2><p>{meaning}</p>");
    if py {
        let rp = p.meta["requires_python"].as_str().filter(|s| !s.is_empty());
        let cls: Vec<&str> = p.meta["python_classifiers"].as_array().map(|a| a.iter().filter_map(|x| x.as_str()).collect()).unwrap_or_default();
        if rp.is_some() || !cls.is_empty() {
            let _ = write!(b, "<h2>What the package declares</h2><ul>");
            if let Some(rp) = rp {
                let _ = write!(b, "<li>Requires-Python: <code>{}</code></li>", esc(rp));
            }
            if !cls.is_empty() {
                let _ = write!(b, "<li>Python versions in its classifiers: {}</li>", esc(&cls.join(", ")));
            }
            let _ = write!(b, "</ul><p class=\"small\">Declared by the authors in the package metadata. A missing classifier does not mean the package fails; it may just not be listed yet.</p>");
        }
    }

    // Findings grouped by rule
    if let Some(t) = main {
        if !t.findings.is_empty() {
            let mut groups: BTreeMap<&str, Vec<&(String, String, String, String, String, i64, Option<String>)>> = BTreeMap::new();
            for f in &t.findings {
                groups.entry(f.0.as_str()).or_default().push(f);
            }
            let mut gs: Vec<_> = groups.into_iter().collect();
            gs.sort_by_key(|(_, v)| (match v[0].1.as_str() { "error" => 0, "warning" => 1, _ => 2 }, std::cmp::Reverse(v.len())));
            let _ = write!(b, "<h2>What we found ({rt})</h2><div class=\"scroll\"><table><tr><th>Severity</th><th>Problem</th><th>Where</th></tr>");
            for (rule, items) in gs.iter().take(MAX_ROWS) {
                let f = items[0];
                let fx = fix_for(fixes, rule);
                let title = fx.map(|x| x.title.clone()).unwrap_or_else(|| f.3.clone());
                let comp = f.6.as_ref().map(|c| format!(" <span class=\"small\">(inside bundled library <b>{}</b>)</span>", esc(c))).unwrap_or_default();
                let more = if items.len() > 1 { format!(" <span class=\"small\">and {} more places</span>", items.len() - 1) } else { String::new() };
                let _ = write!(b, "<tr><td>{}</td><td><b>{}</b><details><summary class=\"small\">Details and fix</summary><p class=\"small\">{}</p>{}<p class=\"small\"><code>{}</code></p></details></td><td><code>{}:{}</code>{}{}</td></tr>",
                    match f.1.as_str() { "error" => "❌ Error", "warning" => "⚠️ Warning", _ => "ℹ️ Guarded" }, esc(&title),
                    esc(&f.3),
                    fx.map(|x| format!("<p class=\"small\">{} <b>What to do:</b> {}</p>", esc(&x.plain_explanation), esc(&x.what_to_do))).unwrap_or_default(),
                    esc(rule), esc(&f.4), f.5, comp, more);
            }
            let _ = write!(b, "</table></div>");
            if gs.len() > MAX_ROWS {
                let _ = write!(b, "<p class=\"small\">Showing {MAX_ROWS} of {} problem types. The full list is in the raw data.</p>", gs.len());
            }
        }
    }
    let learn = learn_more(p, guides);
    if !learn.is_empty() {
        let _ = write!(b, "<h2>Learn more</h2><ul>");
        for (g, text) in learn {
            let _ = write!(b, "<li><a href=\"/guides/{g}/\">{}</a></li>", esc(text));
        }
        let _ = write!(b, "</ul>");
    }
    if !p.components.is_empty() {
        let intro = if py { "Some packages ship their own copies of other projects (vendoring). Old copies can carry code that newer Python removed.".to_string() } else { format!("{} often ship their own copies of other libraries. Old copies are a common reason sites break during PHP upgrades.", kind.plural_title()) };
        let _ = write!(b, "<h2>Hidden libraries bundled inside</h2><p>{intro}</p><div class=\"scroll\"><table><tr><th>Library</th><th>Version</th><th>Location</th><th>Known vulnerabilities</th></tr>");
        for (n, v, path, det, vul) in &p.components {
            let lib = if py { esc(n) } else {
                let href = lib_urls.get(n).cloned().unwrap_or_else(|| format!("/libraries/#{}", lib_anchor(n)));
                format!("<a href=\"{}\">{}</a>", esc(&href), esc(n))
            };
            let _ = write!(b, "<tr><td>{lib}</td><td>{}</td><td><code>{}</code></td><td>{}</td></tr>", esc(v.as_deref().unwrap_or("unknown")), esc(path),
                if *vul > 0 { format!("{vul} (per <a href=\"https://github.com/RetireJS/retire.js\">RetireJS</a> data)") } else if det == "retirejs" { "None known".into() } else { "—".into() });
        }
        let _ = write!(b, "</table></div>");
    }
    if !p.requirements.is_empty() {
        let _ = write!(b, "<h2>Server requirements detected</h2><ul>");
        for (n, f, l) in &p.requirements {
            let _ = write!(b, "<li>Uses the <b>{}</b> PHP extension (<code>{}:{}</code>)</li>", esc(n), esc(f), l);
        }
        let _ = write!(b, "</ul><p class=\"small\">Make sure your host has these enabled on the new PHP version.</p>");
    }
    if p.history.len() >= 2 {
        let _ = write!(b, "<h2>Version history ({rt})</h2><ul>");
        for (v, verdict) in p.history.iter().rev() {
            let _ = write!(b, "<li>Version {} {}</li>", esc(v), chip(verdict));
        }
        let _ = write!(b, "</ul>");
    }
    if !related.is_empty() {
        let _ = write!(b, "<h2>Related</h2>");
        for (lib, items) in related {
            let _ = write!(b, "<h3>Also bundles {}</h3><ul>", esc(lib));
            for r in items {
                let _ = write!(b, "<li><a href=\"/{}/{}/\">{}</a> {}</li>", r.kind.dir(), esc(&r.slug), esc(&r.display), chip(r.main_verdict()));
            }
            let _ = write!(b, "</ul>");
        }
    }
    if py {
        let _ = write!(b, "<h2>What to do next</h2><ol><li>Update {} to its newest version (<code>pip install -U {}</code>), then check again.</li><li>Run your test suite on {rt} before switching production.</li><li>If problems remain, check the project's changelog and issue tracker, linked from its <a href=\"https://pypi.org/project/{}/\">PyPI page</a>.</li></ol>",
            esc(name), esc(&p.slug), esc(&p.slug));
    } else {
        let update = match kind {
            Kind::Theme => format!("Update the {} theme to its newest version, then check again.", esc(name)),
            _ => format!("Update {} to its newest version, then check again.", esc(name)),
        };
        let _ = write!(b, "<h2>What to do next</h2><ol><li>{update}</li><li>Test the upgrade on a staging copy of your site first.</li><li>If problems remain, ask the author in the {noun}'s <a href=\"https://wordpress.org/support/{noun}/{}/\">support forum</a>.</li></ol>\
<div class=\"card\"><b>Check your whole site in seconds.</b> The free LeapCheck plugin checks every plugin and theme you have installed against PHP 8.3, 8.4 and 8.5. <p><a class=\"cta\" href=\"/get/\">Get the free plugin</a></p></div>",
            esc(&p.slug));
    }
    let _ = write!(b, "<p class=\"small\">Not affiliated with the author of {}. Results are generated automatically from the public code of version {}. Last updated {date}.</p>", esc(&the_subject), esc(&p.version));

    let home_url = if py { format!("https://pypi.org/project/{}/", p.slug) } else { format!("https://wordpress.org/{}/{}/", kind.dir(), p.slug) };
    let mut app = serde_json::json!({"@type": "SoftwareApplication", "name": short, "softwareVersion": p.version,
        "applicationCategory": if py { "DeveloperApplication" } else { "WebApplication" }, "url": home_url});
    if short != *name {
        app["alternateName"] = serde_json::json!(name);
    }
    let jsonld = format!(
        "<script type=\"application/ld+json\">{}</script>",
        serde_json::json!({
            "@context": "https://schema.org",
            "@graph": [
                {"@type": "WebPage", "name": title, "url": canonical, "dateModified": p.scanned_at, "about": app},
                {"@type": "BreadcrumbList", "itemListElement": [
                    {"@type": "ListItem", "position": 1, "name": "Home", "item": format!("{base}/")},
                    {"@type": "ListItem", "position": 2, "name": kind.plural_title(), "item": format!("{base}/{}/", kind.dir())},
                    {"@type": "ListItem", "position": 3, "name": short, "item": canonical}]}
            ]
        }).to_string().replace('<', "\\u003c")
    );
    (page(&title, &desc, &canonical, !index, &jsonld, &b), index)
}

/// The note shown instead of a verdict for a release with nothing our static scan can read.
pub const UNSUPPORTED_NOTE: &str = "Not checked: this release ships compiled code only, which LeapCheck's static scan can't read.";

/// Page for a package whose latest release ships compiled code only: a neutral note, no verdict,
/// no chips, noindex.
fn unsupported_page(p: &Pkg, base: &str) -> String {
    let kind = p.kind;
    let home = format!("https://pypi.org/project/{}/", esc(&p.slug));
    let body = format!(
        "<p class=\"small\"><a href=\"/\">Home</a> › <a href=\"/{dir}/\">{plural}</a> › {name}</p><h1>{name}</h1>\
<div class=\"card\"><p>{note}</p><p class=\"small\">Release: {ver} · <a href=\"/v1/{eco}/{slug}/index.json\">Raw data (JSON)</a> · <a href=\"/about/how-we-scan/\">How we scan</a></p></div>\
<p>We read the published Python source of each release and never run or install it. This release has no pure-Python wheel or source archive on PyPI, so there is nothing for us to read. Check the project's changelog and issue tracker, linked from its <a href=\"{home}\">PyPI page</a>, and run your own tests on the new Python version.</p>",
        dir = kind.dir(), plural = kind.plural_title(), name = esc(&p.display), note = UNSUPPORTED_NOTE, ver = esc(&p.version), eco = kind.eco(), slug = esc(&p.slug),
    );
    page(
        &branded(&format!("{}: not checked", short_name(&p.display))),
        &format!("{} {} ships compiled code only, so LeapCheck's static scan has not checked it.", p.display, p.version),
        &format!("{base}/{}/{}/", kind.dir(), p.slug),
        true,
        "",
        &body,
    )
}

/// Previous / numbered / next links for page `n` of `pages`; empty when there is only one page.
fn pager(n: usize, pages: usize, url: &dyn Fn(usize) -> String) -> String {
    if pages <= 1 {
        return String::new();
    }
    let mut b = String::from("<nav class=\"small\" aria-label=\"Pages\"><p>");
    if n > 1 {
        let _ = write!(b, "<a href=\"{}\" rel=\"prev\">‹ Previous</a> · ", url(n - 1));
    }
    let links: Vec<String> = (1..=pages).map(|k| if k == n { format!("<b>{k}</b>") } else { format!("<a href=\"{}\">{k}</a>", url(k)) }).collect();
    b.push_str(&links.join(" "));
    if n < pages {
        let _ = write!(b, " · <a href=\"{}\" rel=\"next\">Next ›</a>", url(n + 1));
    }
    b.push_str("</p></nav>");
    b
}

/// Directory pages for one kind: `{dir}/index.html` lists the top DIR_PAGE_SIZE packages by
/// active installs (`pkgs` must already be sorted), `{dir}/page/{n}/index.html` the rest.
/// Returns (file path, site path, html) per page.
#[cfg(test)]
fn directory_pages(pkgs: &[&Pkg], kind: Kind, base: &str, mode: IndexMode) -> Vec<(String, String, String)> {
    directory_pages_with(pkgs, kind, base, mode, &Site::default())
}

fn directory_pages_with(pkgs: &[&Pkg], kind: Kind, base: &str, mode: IndexMode, site: &Site) -> Vec<(String, String, String)> {
    let total = pkgs.len();
    // Packages not checked (compiled code only) are listed but not counted as checked.
    let checked = pkgs.iter().filter(|p| !p.unsupported).count();
    let pages = total.div_ceil(DIR_PAGE_SIZE).max(1);
    let url = |n: usize| if n == 1 { format!("/{}/", kind.dir()) } else { format!("/{}/page/{n}/", kind.dir()) };
    let against = site.versions_text(kind);
    let (title, desc) = match kind {
        Kind::Plugin => ("WordPress plugin PHP 8.4 compatibility results", format!("Which WordPress plugins work on {against}? Automated static scans of public plugin code, with files, lines and fixes.")),
        Kind::Theme => ("WordPress theme PHP 8.4 compatibility results", format!("Which WordPress themes work on {against}? Automated static scans of public theme code, with files, lines and fixes.")),
        Kind::Python => ("Python package compatibility: Python 3.13 results", format!("Which popular PyPI packages work on {against}? Automated static scans for removed and deprecated standard-library code, with files and lines.")),
    };
    let desc = desc.as_str();
    let mut out = vec![];
    for n in 1..=pages {
        let chunk = &pkgs[((n - 1) * DIR_PAGE_SIZE).min(total)..(n * DIR_PAGE_SIZE).min(total)];
        let mut rows = String::new();
        for p in chunk {
            let v = if p.unsupported { "<span class=\"small\">Not checked (compiled code only)</span>".to_string() } else { chip(p.main_verdict()) };
            let _ = write!(rows, "<tr><td><a href=\"/{}/{}/\">{}</a></td><td>{}</td><td>{}</td></tr>", kind.dir(), esc(&p.slug), esc(&p.display), esc(&p.version), v);
        }
        let mut b = String::new();
        if n > 1 {
            let _ = write!(b, "<p class=\"small\"><a href=\"/\">Home</a> › <a href=\"/{}/\">{}</a> › Page {n}</p>", kind.dir(), kind.plural_title());
        }
        let _ = write!(b, "<h1>{} {} compatibility results{}</h1><p class=\"lead\">{checked} {}s checked against {against}. More are added every night.</p>",
            if kind == Kind::Python { "Python package" } else { kind.title() }, kind.runtime(), if n > 1 { format!(", page {n}") } else { String::new() }, kind.noun());
        if total == 0 {
            let _ = write!(b, "<p>No {}s scanned yet.</p>", kind.noun());
        } else {
            if pages > 1 {
                let _ = write!(b, "<p class=\"small\">Sorted by {}. Showing {}–{} of {total}.</p>", if kind == Kind::Python { "PyPI downloads rank" } else { "active installs" }, (n - 1) * DIR_PAGE_SIZE + 1, (n - 1) * DIR_PAGE_SIZE + chunk.len());
            }
            let _ = write!(b, "<div class=\"scroll\"><table><tr><th>{}</th><th>Version</th><th>{}</th></tr>{rows}</table></div>", kind.title(), target_label(kind.main_target()));
        }
        b.push_str(&pager(n, pages, &url));
        let t = if n > 1 { branded(&format!("{title}, page {n}")) } else { branded(title) };
        let file = if n == 1 { format!("{}/index.html", kind.dir()) } else { format!("{}/page/{n}/index.html", kind.dir()) };
        out.push((file, url(n), page(&t, desc, &format!("{base}{}", url(n)), !mode.directories(), "", &b)));
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Markdown: a deliberately small, safe subset. Everything not recognised is escaped as text;
// raw HTML is never passed through, and links are limited to http(s), site-relative and anchors.
// ---------------------------------------------------------------------------------------------

/// Return the URL if it is safe to link to: http(s), site-relative, relative path or anchor.
fn safe_url(u: &str) -> Option<&str> {
    let u = u.trim();
    if u.is_empty() || u.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return None;
    }
    let lower = u.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Some(u);
    }
    if u.starts_with("//") || u.starts_with('\\') {
        return None; // protocol-relative or odd: refuse
    }
    // Relative: there must be no scheme, i.e. no ':' before the first '/', '?' or '#'.
    let head = u.split(['/', '?', '#']).next().unwrap_or("");
    if head.contains(':') { None } else { Some(u) }
}

/// Find `pat` in `s` starting at byte `from`, returning its byte index.
fn find_from(s: &str, from: usize, pat: &str) -> Option<usize> {
    s.get(from..)?.find(pat).map(|i| i + from)
}

/// Index of the ')' closing a link destination that starts at `from`, allowing balanced parentheses.
fn paren_end(s: &str, from: usize) -> Option<usize> {
    let mut depth = 0usize;
    for (i, b) in s.bytes().enumerate().skip(from) {
        match b {
            b'(' => depth += 1,
            b')' if depth == 0 => return Some(i),
            b')' => depth -= 1,
            _ => {}
        }
    }
    None
}

/// Inline Markdown:`code`, **bold**, *italic* / _italic_, [text](url). Everything else is escaped.
fn md_inline(s: &str, allow_links: bool) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < s.len() {
        let rest = &s[i..];
        let c = rest.chars().next().unwrap_or(' ');
        if c == '\\' {
            if let Some(n) = rest[1..].chars().next() {
                if "\\`*_[]()#-.!".contains(n) {
                    out.push_str(&esc(&n.to_string()));
                    i += 1 + n.len_utf8();
                    continue;
                }
            }
        }
        if c == '`' {
            if let Some(end) = find_from(s, i + 1, "`") {
                let _ = write!(out, "<code>{}</code>", esc(&s[i + 1..end]));
                i = end + 1;
                continue;
            }
        }
        if rest.starts_with("**") {
            if let Some(end) = find_from(s, i + 2, "**") {
                if end > i + 2 {
                    let _ = write!(out, "<strong>{}</strong>", md_inline(&s[i + 2..end], allow_links));
                    i = end + 2;
                    continue;
                }
            }
        }
        if c == '*' || c == '_' {
            let delim = if c == '*' { "*" } else { "_" };
            // Opening delimiter must be followed by non-space; '_' only at a word start.
            let prev_alnum = s[..i].chars().last().map_or(false, |p| p.is_alphanumeric());
            let next_ok = rest[1..].chars().next().map_or(false, |n| !n.is_whitespace());
            if next_ok && !(c == '_' && prev_alnum) {
                if let Some(end) = find_from(s, i + 1, delim) {
                    let before_ok = s[..end].chars().last().map_or(false, |p| !p.is_whitespace());
                    if end > i + 1 && before_ok {
                        let _ = write!(out, "<em>{}</em>", md_inline(&s[i + 1..end], allow_links));
                        i = end + 1;
                        continue;
                    }
                }
            }
        }
        if c == '[' && allow_links {
            if let Some(close) = find_from(s, i + 1, "](") {
                if let Some(end) = paren_end(s, close + 2) {
                    let text = &s[i + 1..close];
                    let url = &s[close + 2..end];
                    if !text.is_empty() && !text.contains('[') {
                        let inner = md_inline(text, false);
                        match safe_url(url) {
                            Some(u) => {
                                let ext = u.to_ascii_lowercase().starts_with("http");
                                let _ = write!(out, "<a href=\"{}\"{}>{}</a>", esc(u), if ext { " rel=\"noopener\"" } else { "" }, inner);
                            }
                            None => out.push_str(&inner), // unsafe scheme: keep the text, drop the link
                        }
                        i = end + 1;
                        continue;
                    }
                }
            }
        }
        out.push_str(&esc(&c.to_string()));
        i += c.len_utf8();
    }
    out
}

fn ordered_item(l: &str) -> Option<&str> {
    let digits = l.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 || digits > 9 {
        return None;
    }
    l[digits..].strip_prefix(". ").or_else(|| l[digits..].strip_prefix(") "))
}

/// Block-level Markdown: ##/### headings, paragraphs, "-"/"*" and "1." lists.
/// A single "#" heading is demoted to h2 because the page already has the front-matter h1.
pub fn markdown(src: &str) -> String {
    #[derive(PartialEq)]
    enum Open { None, Para, Ul, Ol }
    let mut out = String::new();
    let mut open = Open::None;
    let mut buf: Vec<String> = vec![]; // paragraph lines or the current list item
    let mut item_open = false;
    let flush = |out: &mut String, open: &mut Open, buf: &mut Vec<String>, item_open: &mut bool| {
        let text = buf.join(" ");
        match open {
            Open::Para => { let _ = write!(out, "<p>{}</p>\n", md_inline(&text, true)); }
            Open::Ul | Open::Ol => {
                if *item_open { let _ = write!(out, "<li>{}</li>", md_inline(&text, true)); }
                out.push_str(if *open == Open::Ul { "</ul>\n" } else { "</ol>\n" });
            }
            Open::None => {}
        }
        buf.clear();
        *item_open = false;
        *open = Open::None;
    };
    for raw in src.lines() {
        let line = raw.trim_end();
        let t = line.trim_start();
        if t.is_empty() {
            flush(&mut out, &mut open, &mut buf, &mut item_open);
            continue;
        }
        let heading = [("### ", "h3"), ("## ", "h2"), ("# ", "h2")].into_iter().find(|(p, _)| t.starts_with(p));
        if let Some((p, tag)) = heading {
            flush(&mut out, &mut open, &mut buf, &mut item_open);
            let _ = write!(out, "<{tag}>{}</{tag}>\n", md_inline(t[p.len()..].trim().trim_end_matches('#').trim_end(), true));
            continue;
        }
        if t.starts_with("####") {
            flush(&mut out, &mut open, &mut buf, &mut item_open);
            let _ = write!(out, "<h3>{}</h3>\n", md_inline(t.trim_start_matches('#').trim(), true));
            continue;
        }
        let ul = t.strip_prefix("- ").or_else(|| t.strip_prefix("* "));
        let ol = ordered_item(t);
        let kind = if ul.is_some() { Open::Ul } else if ol.is_some() { Open::Ol } else { Open::None };
        if kind != Open::None {
            let content = ul.or(ol).unwrap_or("").trim();
            if open != kind {
                flush(&mut out, &mut open, &mut buf, &mut item_open);
                out.push_str(if kind == Open::Ul { "<ul>" } else { "<ol>" });
                open = kind;
            } else if item_open {
                let _ = write!(out, "<li>{}</li>", md_inline(&buf.join(" "), true));
                buf.clear();
            }
            buf.push(content.to_string());
            item_open = true;
            continue;
        }
        // Plain text: continues the current paragraph or list item (lazy continuation).
        if open == Open::None {
            open = Open::Para;
        }
        buf.push(t.to_string());
    }
    flush(&mut out, &mut open, &mut buf, &mut item_open);
    out
}

struct Guide {
    slug: String,
    title: String,
    description: String,
    h1: String,
    updated: String,
    body: String,
    /// "php" (default) or "python": picks the call-to-action and the guides-index group.
    topic: String,
}

/// Topic from front matter `topic:`, else inferred from the slug (python-*, *distutils*).
fn guide_topic(slug: &str, front: Option<&str>) -> String {
    match front.map(|t| t.trim().to_ascii_lowercase()) {
        Some(t) if t == "python" || t == "php" => t,
        _ if slug.starts_with("python-") || slug.contains("distutils") => "python".into(),
        _ => "php".into(),
    }
}

/// Parse "---\nkey: value\n---\nmarkdown". Values may be wrapped in single or double quotes.
fn parse_guide(slug: &str, src: &str) -> Option<Guide> {
    let src = src.strip_prefix('\u{feff}').unwrap_or(src);
    let mut lines = src.lines();
    if lines.next()?.trim() != "---" {
        return None;
    }
    let mut meta: BTreeMap<String, String> = BTreeMap::new();
    let mut closed = false;
    for l in lines.by_ref() {
        if l.trim() == "---" {
            closed = true;
            break;
        }
        if let Some((k, v)) = l.split_once(':') {
            let v = v.trim();
            let v = v.strip_prefix('"').and_then(|x| x.strip_suffix('"'))
                .or_else(|| v.strip_prefix('\'').and_then(|x| x.strip_suffix('\''))).unwrap_or(v);
            meta.insert(k.trim().to_ascii_lowercase(), v.to_string());
        }
    }
    if !closed {
        return None;
    }
    let body: Vec<&str> = lines.collect();
    let title = meta.get("title").cloned().unwrap_or_default();
    if title.is_empty() {
        return None;
    }
    Some(Guide {
        slug: slug.to_string(),
        h1: meta.get("h1").cloned().filter(|s| !s.is_empty()).unwrap_or_else(|| title.clone()),
        description: meta.get("description").cloned().unwrap_or_default(),
        updated: meta.get("updated").cloned().unwrap_or_default(),
        topic: guide_topic(slug, meta.get("topic").map(|s| s.as_str())),
        title,
        body: body.join("\n"),
    })
}

fn load_guides(dir: &Path) -> Vec<Guide> {
    let Ok(rd) = std::fs::read_dir(dir) else { return vec![] };
    let mut gs = vec![];
    for e in rd.flatten() {
        let p = e.path();
        if p.extension().and_then(|x| x.to_str()) != Some("md") {
            continue;
        }
        let Some(slug) = p.file_stem().and_then(|x| x.to_str()).map(|s| s.to_ascii_lowercase()) else { continue };
        let valid = !slug.is_empty() && slug.len() <= 100 && slug.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            && !slug.starts_with('-');
        if !valid {
            eprintln!("{}", serde_json::json!({"level": "warn", "step": "site", "msg": "skipping guide with invalid file name", "attrs": {"file": p.display().to_string()}}));
            continue;
        }
        match std::fs::read_to_string(&p).ok().and_then(|s| parse_guide(&slug, &s)) {
            Some(g) => gs.push(g),
            None => eprintln!("{}", serde_json::json!({"level": "warn", "step": "site", "msg": "skipping guide without valid front matter (needs --- title ---)", "attrs": {"file": p.display().to_string()}})),
        }
    }
    gs.sort_by(|a, b| a.slug.cmp(&b.slug));
    gs
}

/// A valid ISO date (YYYY-MM-DD) prefix of `s`, for sitemap lastmod; otherwise empty.
fn iso_date(s: &str) -> String {
    let d = s.get(..10).unwrap_or("");
    let ok = d.len() == 10 && d.bytes().enumerate().all(|(i, b)| if i == 4 || i == 7 { b == b'-' } else { b.is_ascii_digit() });
    if ok { d.to_string() } else { String::new() }
}

/// `python_live`: the /python/ directory has packages, so Python guides can link to it.
fn guide_page(g: &Guide, base: &str, python_live: bool) -> String {
    let canonical = format!("{base}/guides/{}/", g.slug);
    let mut b = String::new();
    let _ = write!(b, "<p class=\"small\"><a href=\"/\">Home</a> › <a href=\"/guides/\">Guides</a> › {}</p><article class=\"guide\"><h1>{}</h1>", esc(&g.h1), esc(&g.h1));
    if !g.updated.is_empty() {
        let _ = write!(b, "<p class=\"small\">Last updated {}</p>", esc(&g.updated));
    }
    b.push_str(&markdown(&g.body));
    b.push_str("</article>");
    if g.topic == "python" {
        // Never point Python readers at the WordPress plugin; no card until the directory exists.
        if python_live {
            b.push_str("<div class=\"card\"><b>Look up a package's Python 3.13 results.</b> Popular PyPI packages checked against Python 3.12, 3.13 and 3.14, with the file and line of every removed module or function. <p><a class=\"cta\" href=\"/python/\">Browse Python packages</a></p></div>");
        }
    } else {
        b.push_str("<div class=\"card\"><b>Check your whole site at once.</b> The free LeapCheck plugin checks every plugin and theme you have installed against PHP 8.3, 8.4 and 8.5. <p><a class=\"cta\" href=\"/get/\">Get the free plugin</a></p></div>");
    }
    let mut article = serde_json::json!({"@type": "Article", "headline": g.h1, "description": g.description, "url": canonical,
        "publisher": {"@type": "Organization", "name": "LeapCheck"}});
    let d = iso_date(&g.updated);
    if !d.is_empty() {
        article["dateModified"] = serde_json::json!(d);
    }
    let jsonld = format!("<script type=\"application/ld+json\">{}</script>", serde_json::json!({
        "@context": "https://schema.org",
        "@graph": [article, {"@type": "BreadcrumbList", "itemListElement": [
            {"@type": "ListItem", "position": 1, "name": "Home", "item": format!("{base}/")},
            {"@type": "ListItem", "position": 2, "name": "Guides", "item": format!("{base}/guides/")},
            {"@type": "ListItem", "position": 3, "name": g.h1, "item": canonical}]}]
    }).to_string().replace("</", "<\\/"));
    page(&g.title, &g.description, &canonical, false, &jsonld, &b)
}

/// The guide about `branch` (e.g. "8.2") reaching end of life, if the editors have written one.
fn eol_guide<'a>(gs: &'a [Guide], branch: &str) -> Option<&'a Guide> {
    let dashed = branch.replace('.', "-");
    let joined = branch.replace('.', "");
    gs.iter().find(|g| (g.slug.contains(&dashed) || g.slug.contains(&joined)) && (g.slug.contains("end-of-life") || g.slug.contains("eol")))
}

// ---------------------------------------------------------------------------------------------
// Library index: every bundled library across the latest scanned version of every plugin.
// ---------------------------------------------------------------------------------------------

fn lib_anchor(name: &str) -> String {
    let mut a = String::from("lib-");
    for c in name.chars() {
        a.push(if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' });
    }
    a
}

#[derive(Default)]
struct LibVersion {
    plugins: BTreeMap<(Kind, String), String>, // (kind, slug) -> display name
    vulns: i64,
    vuln_checked: bool, // true when the version was matched against RetireJS data
}

/// Split items into consecutive pages: a page closes before the item that would take its total
/// weight over `budget` or its item count over `max_items`. Every page holds at least one item.
fn paginate_by_weight(weights: &[usize], budget: usize, max_items: usize) -> Vec<std::ops::Range<usize>> {
    let mut pages = vec![];
    let (mut start, mut sum) = (0, 0);
    for (i, w) in weights.iter().enumerate() {
        if i > start && (sum + w > budget || i - start >= max_items) {
            pages.push(start..i);
            start = i;
            sum = 0;
        }
        sum += w;
    }
    if start < weights.len() {
        pages.push(start..weights.len());
    }
    pages
}

/// The library index, paginated by size: `libraries/index.html` holds the most widely bundled
/// libraries, `libraries/page/{n}/index.html` the rest. Returns the pages as (file path, site path,
/// html), whether they are indexable, and each library's URL (page + anchor) for package pages.
fn library_pages(pkgs: &[&Pkg], base: &str) -> (Vec<(String, String, String)>, bool, BTreeMap<String, String>) {
    let mut libs: BTreeMap<String, BTreeMap<String, LibVersion>> = BTreeMap::new();
    for p in pkgs {
        for (n, v, _path, det, vul) in &p.components {
            let lv = libs.entry(n.clone()).or_default().entry(v.clone().unwrap_or_else(|| "unknown".into())).or_default();
            lv.plugins.insert((p.kind, p.slug.clone()), p.display.clone());
            lv.vulns = lv.vulns.max(*vul);
            lv.vuln_checked |= det == "retirejs";
        }
    }
    let plugin_count = |vs: &BTreeMap<String, LibVersion>| vs.values().flat_map(|lv| lv.plugins.keys()).collect::<std::collections::BTreeSet<_>>().len();
    let kind_count = |vs: &BTreeMap<String, LibVersion>, k: Kind| vs.values().flat_map(|lv| lv.plugins.keys()).filter(|(pk, _)| *pk == k).collect::<std::collections::BTreeSet<_>>().len();
    let n_plugins = pkgs.iter().filter(|p| p.kind == Kind::Plugin).count();
    let n_themes = pkgs.len() - n_plugins;
    let scanned = if n_themes == 0 { format!("{n_plugins} plugins") } else { format!("{n_plugins} plugins and {n_themes} themes") };
    let mut order: Vec<(&String, &BTreeMap<String, LibVersion>)> = libs.iter().collect();
    order.sort_by(|a, b| plugin_count(b.1).cmp(&plugin_count(a.1)).then(a.0.to_lowercase().cmp(&b.0.to_lowercase())));
    let with_vulns = libs.values().filter(|vs| vs.values().any(|lv| lv.vulns > 0)).count();
    let index = n_plugins >= LIBRARY_INDEX_MIN_PLUGINS;

    // Page weight: one per library plus one per package link it lists.
    let weights: Vec<usize> = order.iter().map(|(_, vs)| 1 + vs.values().map(|lv| lv.plugins.len()).sum::<usize>()).collect();
    let ranges = if order.is_empty() { vec![0..0] } else { paginate_by_weight(&weights, LIB_PAGE_LINKS, DIR_PAGE_SIZE) };
    let pages = ranges.len();
    let url = |n: usize| if n == 1 { "/libraries/".to_string() } else { format!("/libraries/page/{n}/") };
    let mut lib_urls = BTreeMap::new();
    let mut out = vec![];
    for (i, range) in ranges.iter().enumerate() {
        let n = i + 1;
        let mut b = String::new();
        if n == 1 {
            b.push_str("<p class=\"small\"><a href=\"/\">Home</a> › Libraries</p>");
        } else {
            let _ = write!(b, "<p class=\"small\"><a href=\"/\">Home</a> › <a href=\"/libraries/\">Libraries</a> › Page {n}</p>");
        }
        let _ = write!(b, "<h1>Hidden libraries inside WordPress plugins and themes{}</h1>\
<p class=\"lead\">Plugins and themes often ship their own copies of other libraries. Old copies are a common reason sites break during PHP upgrades, and some carry known vulnerabilities. \
We found <b>{}</b> different libraries bundled in the latest scanned version of {scanned}; <b>{with_vulns}</b> of them have at least one copy with known vulnerabilities.</p>\
<p class=\"small\">Found by package manifests, file signatures and <a href=\"https://github.com/RetireJS/retire.js\">RetireJS</a> open data. Vulnerability counts come from RetireJS data and are only available for JavaScript libraries; no count shown means not checked, not “safe”. <a href=\"/about/how-we-scan/\">How we scan</a></p>",
            if n > 1 { format!(", page {n}") } else { String::new() }, libs.len());
        if libs.is_empty() {
            b.push_str("<p>No bundled libraries found yet.</p>");
        } else {
            if pages > 1 {
                let _ = write!(b, "<p class=\"small\">Sorted by how many plugins and themes bundle them. Showing libraries {}–{} of {}.</p>", range.start + 1, range.end, libs.len());
            }
            // One block per library (readable on phones), one line per version seen.
            for (name, versions) in &order[range.clone()] {
                lib_urls.insert((*name).clone(), format!("{}#{}", url(n), lib_anchor(name)));
                let mut vs: Vec<(&String, &LibVersion)> = versions.iter().collect();
                vs.sort_by(|a, b| crate::detect::ver_cmp(b.0, a.0));
                let (pc, tc) = (kind_count(versions, Kind::Plugin), kind_count(versions, Kind::Theme));
                let by = match (pc, tc) {
                    (p, 0) => format!("{p} plugin{}", if p == 1 { "" } else { "s" }),
                    (0, t) => format!("{t} theme{}", if t == 1 { "" } else { "s" }),
                    (p, t) => format!("{p} plugin{} and {t} theme{}", if p == 1 { "" } else { "s" }, if t == 1 { "" } else { "s" }),
                };
                let _ = write!(b, "<section class=\"lib\" id=\"{}\"><h3>{}</h3><p class=\"small\">Bundled by {by}, {} version{} seen</p><ul>",
                    lib_anchor(name), esc(name), vs.len(), if vs.len() == 1 { "" } else { "s" });
                for (v, lv) in &vs {
                    let plugins: Vec<String> = lv.plugins.iter().map(|((k, s), d)| format!("<a href=\"/{}/{}/\">{}</a>{}", k.dir(), esc(s), esc(d),
                        if *k == Kind::Theme { " <span class=\"small\">(theme)</span>" } else { "" })).collect();
                    let vul = if lv.vulns > 0 {
                        format!(" <span class=\"chip bad\">{} known vulnerabilit{}</span>", lv.vulns, if lv.vulns == 1 { "y" } else { "ies" })
                    } else if lv.vuln_checked { " <span class=\"small\">(no known vulnerabilities)</span>".into() } else { String::new() };
                    let _ = write!(b, "<li><b>Version {}</b>: {}{vul}</li>", esc(v), plugins.join(", "));
                }
                b.push_str("</ul></section>");
            }
        }
        b.push_str(&pager(n, pages, &url));
        let _ = write!(b, "<p class=\"small\">Library names are as detected and may be trademarks of their owners. A library listed here is not necessarily used in a vulnerable way by the plugin or theme.</p>");
        let title = if n == 1 { "Hidden libraries in WordPress plugins and themes | LeapCheck".to_string() } else { format!("Hidden libraries in WordPress plugins, page {n} | LeapCheck") };
        let desc = format!("{} libraries found bundled inside {scanned} scanned on WordPress.org, with versions, which packages ship them and known vulnerabilities.", libs.len());
        let file = if n == 1 { "libraries/index.html".to_string() } else { format!("libraries/page/{n}/index.html") };
        out.push((file, url(n), page(&title, &desc, &format!("{base}{}", url(n)), !index, "", &b)));
    }
    (out, index, lib_urls)
}

fn write(out: &Path, rel: &str, content: &str) -> Result<()> {
    let p = out.join(rel);
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(p, content)?;
    Ok(())
}

/// File listing WordPress.org packages that are closed or removed, relative to the output folder:
/// `{"schema": 1, "wordpress-plugin": {"<slug>": {"reason": "closed"|"removed", "closed_date": "YYYY-MM-DD"|null}}, "wordpress-theme": {...}}`.
pub const CLOSED_FILE: &str = "v1/_closed.json";

/// Why a package is no longer on WordPress.org.
#[derive(Debug, Clone, PartialEq)]
struct Closed {
    /// "closed" (the directory closed it, API `"error": "closed"`) or "removed" (not found).
    reason: String,
    /// YYYY-MM-DD, when the API gives it.
    date: Option<String>,
}

/// Read CLOSED_FILE. A missing or malformed file means nothing is closed.
fn load_closed(out: &Path) -> BTreeMap<(Kind, String), Closed> {
    let mut map = BTreeMap::new();
    let Ok(t) = std::fs::read_to_string(out.join(CLOSED_FILE)) else { return map };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&t) else { return map };
    let date = regex::Regex::new(r"^[0-9]{4}-[0-9]{2}-[0-9]{2}$").unwrap();
    for kind in Kind::WP {
        let Some(o) = v[kind.eco()].as_object() else { continue };
        for (slug, e) in o {
            if !valid_slug(slug) {
                continue;
            }
            let reason = if e["reason"].as_str() == Some("removed") { "removed" } else { "closed" };
            let d = e["closed_date"].as_str().filter(|d| date.is_match(d)).map(String::from);
            map.insert((kind, slug.clone()), Closed { reason: reason.into(), date: d });
        }
    }
    map
}

/// Page for a package WordPress.org no longer offers: noindex, no verdict, no findings.
fn closed_page(p: &Pkg, c: &Closed, base: &str) -> String {
    let noun = p.kind.noun();
    let label = if c.reason == "removed" { "No longer on WordPress.org: no longer available" } else { "Closed on WordPress.org: no longer available" };
    let when = c.date.as_deref().map(|d| format!(" on {}", esc(d))).unwrap_or_default();
    let what = if c.reason == "removed" {
        format!("This {noun} is no longer listed in the WordPress.org directory, so it can no longer be downloaded or installed from there.")
    } else {
        format!("WordPress.org closed this {noun}{when}, so it can no longer be downloaded or installed from there. A closure can be temporary.")
    };
    let wporg = format!("https://wordpress.org/{}/{}/", p.kind.dir(), esc(&p.slug));
    let body = format!(
        "<p class=\"small\"><a href=\"/{dir}/\">{plural}</a></p><h1>{name}</h1>\
<div class=\"card\"><div class=\"chips\"><span class=\"chip unk\">❓ {label}</span></div>\
<p>{what}</p><p>We no longer scan it and show no PHP compatibility result for it. If your site still runs it, test it on a staging copy before you upgrade PHP, and check its <a href=\"{wporg}\">WordPress.org page</a> for news.</p>\
<p class=\"small\">Last version we scanned: {ver}.</p></div>",
        dir = p.kind.dir(), plural = p.kind.plural_title(), name = esc(&p.display), ver = esc(&p.version),
    );
    page(
        &branded(&format!("{}: {}", short_name(&p.display), if c.reason == "removed" { "no longer on WordPress.org" } else { "closed on WordPress.org" })),
        &format!("{} is {} on WordPress.org and can no longer be installed from there.", p.display, if c.reason == "removed" { "no longer listed" } else { "closed" }),
        &format!("{base}/{}/{}/", p.kind.dir(), p.slug),
        true,
        "",
        &body,
    )
}

/// LEAPCHECK_INDEX_PYTHON overrides the gate for /python/ pages only (same values as
/// LEAPCHECK_INDEX_PLUGINS); unset = the same gate as plugins and themes.
pub fn generate(rules: &Path, out: &Path, base: &str) -> Result<usize> {
    let mode = IndexMode::from_env();
    let py = std::env::var("LEAPCHECK_INDEX_PYTHON").ok().map(|v| IndexMode::parse(Some(&v))).unwrap_or(mode);
    generate_modes(rules, out, base, mode, py)
}

fn generate_with(rules: &Path, out: &Path, base: &str, mode: IndexMode) -> Result<usize> {
    generate_modes(rules, out, base, mode, mode)
}

fn generate_modes(rules: &Path, out: &Path, base: &str, wp_mode: IndexMode, py_mode: IndexMode) -> Result<usize> {
    let mode = wp_mode;
    let base = base.trim_end_matches('/');
    let fixes: Vec<Fix> = std::fs::read_to_string(rules.join("fix-dictionary.json")).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
    // Prune old WordPress version files and fold PyPI versions, on the merged tree, before reading it.
    let st = crate::compact::compact(out)?;
    eprintln!("{}", serde_json::json!({"level": "info", "step": "site", "msg": "compacted result files", "attrs": {"pruned": st.pruned, "folded": st.folded, "keep_versions": crate::compact::KEEP_VERSIONS}}));
    let pkgs = load(out)?;
    // Packages WordPress.org reports as closed or removed (v1/_closed.json, written by the nightly
    // publish from the API lookups): they get a short noindex "no longer available" page with no
    // verdict, and are left out of every list, count, related block and the sitemap.
    let closed = load_closed(out);
    let (closed_pkgs, mut pkgs): (Vec<Pkg>, Vec<Pkg>) = pkgs.into_iter().partition(|p| closed.contains_key(&(p.kind, p.slug.clone())));
    let mut n = 0;
    for p in &closed_pkgs {
        let c = &closed[&(p.kind, p.slug.clone())];
        write(out, &format!("{}/{}/index.html", p.kind.dir(), p.slug), &closed_page(p, c, base))?;
        n += 1;
    }
    pkgs.sort_by(|a, b| b.installs.unwrap_or(0).cmp(&a.installs.unwrap_or(0)).then(a.slug.cmp(&b.slug)).then(a.kind.cmp(&b.kind)));
    let today = build_date();
    let mut sitemap = vec![(format!("{base}/"), today.clone()), (format!("{base}/about/how-we-scan/"), today.clone())];
    // Library index first: package pages link to each library's page.
    let site = Site::load(rules, &[&out.join("v1/php-versions.json"), Path::new("lists/php-versions.json")], &pkgs, &today);
    let wp: Vec<&Pkg> = pkgs.iter().filter(|p| Kind::WP.contains(&p.kind)).collect();
    let (lib_pages, lib_index, lib_urls) = library_pages(&wp, base);
    let guides = load_guides(Path::new(GUIDES_DIR));
    let guide_slugs: BTreeSet<String> = guides.iter().map(|g| g.slug.clone()).collect();
    // Related block (spec §5): other indexable packages of the same kind bundling the same
    // library, most installs first, slug order on ties (pkgs is already in that order).
    let mut by_lib: BTreeMap<(Kind, String), Vec<&Pkg>> = BTreeMap::new();
    for p in pkgs.iter().filter(|p| Kind::WP.contains(&p.kind) && pkg_indexable(p, mode)) {
        let names: BTreeSet<&String> = p.components.iter().map(|c| &c.0).collect();
        for n in names {
            by_lib.entry((p.kind, n.clone())).or_default().push(p);
        }
    }
    for kind in Kind::ALL {
        let mode = if kind == Kind::Python { py_mode } else { wp_mode };
        let of_kind: Vec<&Pkg> = pkgs.iter().filter(|p| p.kind == kind).collect();
        // Directory pages (paginated), indexable only when every verdict class is.
        for (file, url, html) in directory_pages_with(&of_kind, kind, base, mode, &site) {
            write(out, &file, &html)?;
            n += 1;
            if mode.directories() {
                sitemap.push((format!("{base}{url}"), today.clone()));
            }
        }
        for p in &of_kind {
            let mut related: Vec<(String, Vec<&Pkg>)> = vec![];
            let mut seen_libs = BTreeSet::new();
            for c in &p.components {
                if related.len() >= 2 || !seen_libs.insert(&c.0) {
                    continue;
                }
                let others: Vec<&Pkg> = by_lib.get(&(kind, c.0.clone())).map(|v| v.iter().filter(|o| o.slug != p.slug).take(5).copied().collect()).unwrap_or_default();
                if !others.is_empty() {
                    related.push((c.0.clone(), others));
                }
            }
            let (html, index) = pkg_page_with(p, &fixes, base, mode, &lib_urls, &guide_slugs, &related, &site);
            write(out, &format!("{}/{}/index.html", kind.dir(), p.slug), &html)?;
            n += 1;
            if index {
                sitemap.push((format!("{base}/{}/{}/", kind.dir(), p.slug), p.scanned_at.get(..10).unwrap_or("").to_string()));
            }
        }
    }

    // Guides (editorial Markdown); a missing folder simply means no guides yet.
    let python_live = pkgs.iter().any(|p| p.kind == Kind::Python);
    let (mut glist, mut gpy) = (String::new(), String::new());
    for g in &guides {
        write(out, &format!("guides/{}/index.html", g.slug), &guide_page(g, base, python_live))?;
        n += 1;
        let d = iso_date(&g.updated);
        sitemap.push((format!("{base}/guides/{}/", g.slug), if d.is_empty() { today.clone() } else { d }));
        let list = if g.topic == "python" { &mut gpy } else { &mut glist };
        let _ = write!(list, "<li><a href=\"/guides/{}/\"><b>{}</b></a>{}</li>", esc(&g.slug), esc(&g.h1),
            if g.description.is_empty() { String::new() } else { format!("<br><span class=\"small\">{}</span>", esc(&g.description)) });
    }
    let gbody = if guides.is_empty() {
        "<h1>Guides</h1><p class=\"lead\">Plain-language guides to upgrading PHP and Python are coming soon.</p>".to_string()
    } else {
        let mut g = "<h1>Guides</h1><p class=\"lead\">Plain-language guides to upgrading PHP and Python safely.</p>".to_string();
        if !glist.is_empty() {
            let _ = write!(g, "<h2>PHP and WordPress</h2><ul>{glist}</ul>");
        }
        if !gpy.is_empty() {
            let _ = write!(g, "<h2>Python</h2><ul>{gpy}</ul>");
        }
        g
    };
    write(out, "guides/index.html", &page("PHP and Python upgrade guides | LeapCheck", "Plain-language guides to PHP 8.2 end of life, PHP 8.4 errors and Python 3.12/3.13 removals: what breaks, and how to upgrade safely.", &format!("{base}/guides/"), guides.is_empty(), "", &gbody))?;
    n += 1;
    if !guides.is_empty() {
        // The guide list changes when a guide does: its newest guide date, else the build date.
        let newest = guides.iter().map(|g| iso_date(&g.updated)).max().filter(|d| !d.is_empty()).unwrap_or_else(|| today.clone());
        sitemap.push((format!("{base}/guides/"), newest));
    }

    // Library index (paginated)
    for (file, url, html) in &lib_pages {
        write(out, file, html)?;
        n += 1;
        if lib_index {
            sitemap.push((format!("{base}{url}"), today.clone()));
        }
    }

    // Home
    // Packages not checked (compiled code only) have no verdict and are left out of every count.
    let counts = |kind: Kind| pkgs.iter().filter(|p| p.kind == kind && !p.unsupported).fold([0usize; 5], |mut c, p| {
        match p.main_verdict() {
            "compatible" => c[0] += 1,
            "issues" => c[1] += 1,
            "breaks" => c[2] += 1,
            _ => c[3] += 1,
        }
        c[4] += 1;
        c
    });
    let summary = |kind: Kind| {
        let c = counts(kind);
        format!("<li>{}: <b>{}</b> compatible, <b>{}</b> run with warnings, <b>{}</b> {}, <b>{}</b> couldn't be scanned. <a href=\"/{}/\">See all {} results</a></li>",
            kind.plural_title(), c[0], c[1], c[2], if BREAKS_PROVISIONAL { "have possible errors (being verified)" } else { "have errors" }, c[3], kind.dir(), kind.noun())
    };
    let (tp, tt) = (counts(Kind::Plugin)[4], counts(Kind::Theme)[4]);
    let home = format!(r#"<h1>Check before you leap.</h1>
<p class="lead">PHP {eb} stops getting security fixes on {el}, and hosts are moving sites to newer PHP. LeapCheck tells you which of your plugins will break on {vt}, before you upgrade, including old libraries hidden inside them.</p>
<div class="card"><div class="small">PHP {eb} security support ends in</div><div class="count" id="cd">…</div>{eol}</div>
<div class="card"><label for="q"><b>Is your plugin ready?</b> Type its WordPress.org slug (the folder name, e.g. <code>contact-form-7</code>)</label><p><input type="search" id="q" placeholder="plugin-slug" autocomplete="off"></p><div id="res" class="small"></div></div>
<h2>What we've checked so far</h2><p>{tp} plugins and {tt} themes scanned for PHP 8.4:</p><ul>{sp}{st}</ul>{python}
<div class="card"><b>Check your whole site at once.</b> The free LeapCheck plugin checks every plugin and theme you have installed. It only looks up public plugin names and versions, only after you agree, and sends nothing about your site.<p><a class="cta" href="/get/">Get the free plugin</a></p></div>
<script>
(function(){{var d=new Date("{deadline}"),el=document.getElementById("cd");function t(){{var s=Math.max(0,(d-new Date())/1000|0);el.textContent=s?Math.floor(s/86400)+" days "+Math.floor(s%86400/3600)+" hours":"Support has ended";}}t();setInterval(t,60000);
var q=document.getElementById("q"),r=document.getElementById("res"),tm;q.addEventListener("input",function(){{clearTimeout(tm);tm=setTimeout(go,300);}});
function go(){{var s=q.value.trim().toLowerCase();if(!/^[a-z0-9][a-z0-9-]{{0,199}}$/.test(s)){{r.textContent="";return;}}
fetch("/v1/wordpress-plugin/"+s+"/index.json").then(function(x){{if(!x.ok)throw 0;return x.json();}}).then(function(i){{var a=document.createElement("a");a.setAttribute("href","/plugins/"+s+"/");a.textContent=s+" (version "+i.latest+")";r.textContent="Found: ";r.appendChild(a);}}).catch(function(){{r.textContent="Not in our database yet. Popular plugins are added first; check back soon.";}});}}}})();
</script>"#,
        eol = eol_guide(&guides, &site.eol.branch).map(|g| format!("<p class=\"small\"><a href=\"/guides/{}/\">What PHP {} end of life means for your site</a></p>", esc(&g.slug), esc(&site.eol.branch))).unwrap_or_default(),
        eb = esc(&site.eol.branch), el = esc(&site.eol_long()), vt = esc(&site.versions_text(Kind::Plugin)),
        deadline = format!("{}T23:59:59Z", site.eol.date),
        sp = summary(Kind::Plugin), st = summary(Kind::Theme),
        python = {
            let c = counts(Kind::Python);
            if c[4] == 0 { String::new() } else {
                format!("<p>Python too: <b>{}</b> popular PyPI packages scanned for Python 3.13: <b>{}</b> compatible, <b>{}</b> run with warnings, <b>{}</b> have errors. <a href=\"/python/\">See all Python package results</a></p>", c[4], c[0], c[1], c[2])
            }
        });
    let site_ld = format!("<script type=\"application/ld+json\">{}</script>", serde_json::json!({
        "@context": "https://schema.org",
        "@graph": [
            {"@type": "WebSite", "@id": format!("{base}/#website"), "name": "LeapCheck", "url": format!("{base}/"),
             "publisher": {"@id": format!("{base}/#organization")}},
            {"@type": "Organization", "@id": format!("{base}/#organization"), "name": "LeapCheck", "url": format!("{base}/"),
             "sameAs": [REPO_URL]}
        ]
    }).to_string().replace('<', "\\u003c"));
    let home_desc = format!("Check which plugins break on {} before PHP {} support ends on {}. Free, automated, open source.", site.versions_text(Kind::Plugin), site.eol.branch, site.eol_short());
    write(out, "index.html", &page("Will your WordPress site break on PHP 8.4? | LeapCheck", &home_desc, &format!("{base}/"), false, &site_ld, &home))?;
    n += 1;

    let about_versions = site.versions_text(Kind::Plugin);
    let about = r#"<h1>How we scan</h1>
<p class="lead">LeapCheck reads the public code of each plugin version and checks it against the known changes in every PHP version. It never runs plugin code.</p>
<h2>What we check</h2><ul>
<li><b>PHP compatibility</b> with <a href="https://github.com/PHPCompatibility/PHPCompatibility">PHPCompatibility</a>, an open-source rule set built from PHP's official change notes, for {about_versions}. Versions newer than the rules fully cover are marked “early results”: a clean result there means no known problems yet, not a guarantee.</li>
<li><b>Hidden libraries</b>: copies of other libraries bundled inside a plugin, found by package manifests, file signatures and <a href="https://github.com/RetireJS/retire.js">RetireJS</a> open data (Apache-2.0) for JavaScript.</li>
<li><b>Server requirements</b>: PHP extensions the code appears to use.</li>
<li><b>Python packages</b>, for Python 3.12, 3.13 and 3.14: our own open rules (<code>engine/rules/python-stdlib.json</code>), taken from the official “What's New in Python” pages, for standard-library modules and functions that were removed (errors) or deprecated (warnings). We read the published wheel or source archive from PyPI and never run or install it. Code that only runs on older Python (inside <code>try/except ImportError</code>, a <code>sys.version_info</code> check, <code>hasattr()</code> or <code>if TYPE_CHECKING:</code>) is shown as guarded and not counted. A <code>Requires-Python</code> limit that excludes a version counts as an error; a backport the package depends on (for example <code>legacy-cgi</code>) clears the matching removal. Tests, docs and build scripts such as <code>setup.py</code> are not scanned.</li></ul>
<h2>Verdicts</h2><ul><li>✅ <b>Compatible</b>: nothing known to break or be deprecated.</li><li>⚠️ <b>Runs, with warnings</b>: deprecated features only.</li><li>❌ <b>{breaks_label}</b>: removed or changed features that can stop code working.{breaks_note}</li><li>❓ <b>Not scannable</b>: encoded or unreadable code.</li></ul>
<h2>Limits</h2><p>Static analysis can't see code that is generated while running, <code>eval</code>, or encoded files, and it can't find a plugin's own logic bugs. A clean result is not a guarantee: always test upgrades on a staging copy first.</p>
<h2>Freshness and corrections</h2><p>New plugin versions are re-scanned automatically. Every result records the engine and rule versions that produced it. If a result looks wrong, <a href="https://github.com/infinityman11/leapcheck/issues/new?title=Wrong%20result">report it</a>; plugin authors can request a re-scan the same way.</p>
<h2>Open source</h2><p>The scanner is open source: <a href="https://github.com/infinityman11/leapcheck">github.com/infinityman11/leapcheck</a>.</p>"#;
    write(out, "about/how-we-scan/index.html", &page("How LeapCheck scans plugins for PHP compatibility", "Methodology, verdicts and limits of LeapCheck's automated PHP compatibility scans.", &format!("{base}/about/how-we-scan/"), false, "", &about.replace("{about_versions}", &esc(&about_versions)).replace("{breaks_label}", breaks_label()).replace("{breaks_note}", if BREAKS_PROVISIONAL { " We are still verifying these results, so treat them as possible errors." } else { "" })))?;
    n += 1;

    let get = r#"<h1>Get the free LeapCheck plugin</h1>
<p class="lead">Check every plugin and theme on your WordPress site against PHP 8.3, 8.4 and 8.5 in seconds. Free, and it sends no site data.</p>
<div class="card"><b>Download</b><p><a class="cta" href="/download/leapcheck-latest.zip">Download LeapCheck (.zip)</a></p>
<p class="small">The plugin is currently in review for the WordPress.org plugin directory. Until it's listed there, install it from this download. It's the same code, open source on <a href="https://github.com/infinityman11/leapcheck">GitHub</a>.</p></div>
<h2>How to install</h2><ol>
<li>In your WordPress admin, go to <b>Plugins → Add New → Upload Plugin</b>.</li>
<li>Choose the downloaded <code>.zip</code> file and click <b>Install Now</b>, then <b>Activate</b>.</li>
<li>Open <b>Tools → LeapCheck</b> and click the button to check your plugins.</li></ol>
<h2>What it does, and what it doesn't</h2><ul>
<li>Shows, for each installed plugin and theme, whether it is compatible with PHP 8.3, 8.4 and 8.5, with the problems found and what to do.</li>
<li>Warns about old libraries bundled inside plugins, and about plugins that bundle different versions of the same library.</li>
<li>Nothing is fetched until you agree. It only looks up public plugin names and versions; no site address, users or content are sent. See <a href="/privacy/">Privacy</a>.</li>
<li>Results come from automated static analysis: a strong guide, not a guarantee. Always test an upgrade on a staging copy first.</li></ul>"#;
    write(out, "get/index.html", &page("Get the free LeapCheck plugin | LeapCheck", "Download the free LeapCheck WordPress plugin: check every plugin and theme on your site against PHP 8.3, 8.4 and 8.5.", &format!("{base}/get/"), false, "", get))?;
    n += 1;
    sitemap.push((format!("{base}/get/"), today.clone()));

    let privacy = r#"<h1>Privacy</h1><p class="small">Last updated: 16 November 2026</p>
<h2>The short version</h2><ul>
<li><b>We don't collect your site's content, your users' data, or your name.</b></li>
<li>The LeapCheck plugin does nothing online until you click its consent button.</li>
<li>After that, it downloads public result files from this website, one per plugin version. Like any website visit, our hosting provider briefly sees your server's IP address. We don't keep a database of who asked for what.</li>
<li>This website uses <b>no cookies, no analytics and no advertising trackers</b>.</li></ul>
<h2>Who we are</h2><p>LeapCheck is an open-source project maintained on GitHub at <a href="https://github.com/infinityman11/leapcheck">github.com/infinityman11/leapcheck</a>. For privacy questions, contact the maintainer privately through GitHub.</p>
<h2>The WordPress plugin</h2><p>To build your report, the plugin reads, on your own server, only the names (slugs) and version numbers of your installed plugins and themes, and your PHP version. Nothing else: no posts, pages, users, orders, emails or settings.</p>
<p>After you opt in, it requests public files such as <code>/v1/wordpress-plugin/contact-form-7/5.1.json</code>. Each request contains only the slug and version in the address, your server's IP address (which every internet request carries) and a generic label <code>LeapCheck/version</code>. The plugin deliberately replaces WordPress's default request label, which would contain your site's address. We do not receive or store the list of plugins you have.</p>
<p>You can turn checking off at any time on the plugin's page (Tools → LeapCheck), which also deletes cached results. Deleting the plugin removes all its settings. If a plugin is not in our database, the plugin says so; it never uploads that plugin's code.</p>
<h2>This website</h2><p>No cookies, no analytics, no advertising or social-media trackers, no third-party fonts or scripts. Our hosting provider (Vercel Inc.) receives standard technical data with each request (IP address, browser type, page and time) to deliver pages and protect against attacks, and keeps short-lived request logs. We don't export or combine them.</p>
<h2>Legal basis and your rights</h2><p>We process IP addresses and request details under our legitimate interest in delivering the files and pages you ask for and keeping the service secure (Article 6(1)(f) GDPR). You can ask for access, correction, deletion, restriction or objection; because we keep no database of plugin requests, we usually hold nothing that can be linked to you. You can also complain to your data-protection authority.</p>
<h2>Changes</h2><p>We will update this page before we change what data we process, including before any accounts or paid plans launch. The plugin will ask you again before any new data leaves your site.</p>"#;
    write(out, "privacy/index.html", &page("Privacy | LeapCheck", "LeapCheck collects no site data: no cookies, no analytics, and the plugin only fetches public files after you opt in.", &format!("{base}/privacy/"), false, "", privacy))?;
    n += 1;
    sitemap.push((format!("{base}/privacy/"), PRIVACY_UPDATED.to_string()));

    let mut sm = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n");
    for (u, lm) in &sitemap {
        if lm.is_empty() {
            let _ = writeln!(sm, "<url><loc>{}</loc></url>", esc(u));
        } else {
            let _ = writeln!(sm, "<url><loc>{}</loc><lastmod>{lm}</lastmod></url>", esc(u));
        }
    }
    sm.push_str("</urlset>\n");
    write(out, "sitemap.xml", &sm)?;
    // Google Search Console ownership verification (must stay published).
    write(out, "google87fb7301723ae984.html", "google-site-verification: google87fb7301723ae984.html")?;
    write(out, "robots.txt", &format!("User-agent: *\nAllow: /\nSitemap: {base}/sitemap.xml\n"))?;
    write(out, "vercel.json", r#"{
  "framework": null,
  "installCommand": "",
  "buildCommand": "",
  "trailingSlash": true,
  "headers": [
    {"source": "/v1/(.*)", "headers": [
      {"key": "Cache-Control", "value": "public, max-age=3600"},
      {"key": "Access-Control-Allow-Origin", "value": "*"},
      {"key": "X-Content-Type-Options", "value": "nosniff"}]},
    {"source": "/(.*)", "headers": [
      {"key": "X-Content-Type-Options", "value": "nosniff"},
      {"key": "Referrer-Policy", "value": "strict-origin-when-cross-origin"}]}
  ]
}
"#)?;
    n += 4;
    // Last: count everything written (the nightly publish adds the plugin download afterwards).
    let fc = crate::compact::record_file_count(out)?;
    eprintln!("{}", serde_json::json!({"level": "info", "step": "site", "msg": "file count", "attrs": fc}));
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_blocks_and_inline() {
        let h = markdown("Intro **b** *i* `c<>` [x](/plugins/).\n\n## Head\n- one\n- two\n\n1. a\n2. b\n### Sub");
        assert!(h.contains("<p>Intro <strong>b</strong> <em>i</em> <code>c&lt;&gt;</code> <a href=\"/plugins/\">x</a>.</p>"));
        assert!(h.contains("<h2>Head</h2>"));
        assert!(h.contains("<ul><li>one</li><li>two</li></ul>"));
        assert!(h.contains("<ol><li>a</li><li>b</li></ol>"));
        assert!(h.contains("<h3>Sub</h3>"));
    }

    #[test]
    fn markdown_is_safe() {
        let h = markdown("<script>alert(1)</script> [a](javascript:alert(1)) [b](JaVaScRiPt:x) [c](data:text/html,x) [d](//evil.example) [e](https://ok.example/?q=\"><x>)");
        assert!(!h.contains("<script"));
        assert!(!h.to_lowercase().contains("javascript:"));
        assert!(!h.contains("data:"));
        assert!(!h.contains("//evil"));
        assert!(h.contains("href=\"https://ok.example/?q=&quot;&gt;&lt;x&gt;\""));
    }

    #[test]
    fn front_matter() {
        let g = parse_guide("x", "---\ntitle: \"T: x\"\ndescription: D\nh1: H\nupdated: 2026-11-16\n---\nBody").unwrap();
        assert_eq!((g.title.as_str(), g.h1.as_str(), g.updated.as_str(), g.body.as_str()), ("T: x", "H", "2026-11-16", "Body"));
        assert!(parse_guide("x", "no front matter").is_none());
        assert_eq!(iso_date("2026-11-16"), "2026-11-16");
        assert_eq!(iso_date("soon"), "");
    }

    // ---- theme pages, indexing gate, pagination ------------------------------------------------

    fn tmp_out(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("leapcheck-site-{tag}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Write one exported package (index.json + one version document) as `leapcheck export` does.
    fn fixture(out: &Path, kind: Kind, slug: &str, display: &str, version: &str, verdict: &str, installs: i64) {
        let d = out.join("v1").join(kind.eco()).join(slug);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("index.json"), serde_json::json!({"name": slug, "versions": [version], "latest": version}).to_string()).unwrap();
        let (errors, findings) = if verdict == "breaks" {
            (1, serde_json::json!([{"rule_id": "PHPCompatibility.X.Removed", "severity": "error", "confidence": "high", "message": "m", "file": "a.php", "line": 3}]))
        } else {
            (0, serde_json::json!([]))
        };
        let t = serde_json::json!({"verdict": verdict, "errors": errors, "warnings": 0, "findings": findings});
        std::fs::write(d.join(format!("{version}.json")), serde_json::json!({
            "name": slug, "version": version, "display_name": display, "active_installs": installs,
            "scanned_at": "2026-11-20T10:00:00Z", "targets": {"php:8.3": t, "php:8.4": t, "php:8.5": t},
            "components": [{"name": "jQuery", "version": "1.12.4", "path": "js/jquery.js", "detection": "retirejs", "known_vulnerabilities": 2}],
            "requirements": [],
        }).to_string()).unwrap();
    }

    fn read(out: &Path, rel: &str) -> String {
        std::fs::read_to_string(out.join(rel)).unwrap_or_else(|_| panic!("missing {rel}"))
    }

    fn synthetic(kind: Kind, slug: &str, verdict: &str, installs: i64, unique: bool) -> Pkg {
        let mut targets = BTreeMap::new();
        targets.insert(kind.main_target().to_string(), Target { verdict: verdict.into(), errors: 0, warnings: 0, findings: vec![] });
        Pkg {
            kind, slug: slug.into(), display: slug.into(), installs: Some(installs), version: "1.0".into(), scanned_at: "2026-11-20".into(), targets,
            components: if unique { vec![("x".into(), None, "p".into(), "signature".into(), 0)] } else { vec![] },
            requirements: vec![], history: vec![], rank: None, meta: serde_json::Value::Null, unsupported: false,
        }
    }

    #[test]
    fn index_mode_parsing() {
        assert_eq!(IndexMode::parse(None), IndexMode::All);
        assert_eq!(IndexMode::parse(Some("compatible")), IndexMode::Compatible);
        assert_eq!(IndexMode::parse(Some("all")), IndexMode::All);
        assert_eq!(IndexMode::parse(Some("1")), IndexMode::All);
        assert_eq!(IndexMode::parse(Some("none")), IndexMode::None);
        assert_eq!(IndexMode::parse(Some("0")), IndexMode::None);
        assert_eq!(IndexMode::parse(Some("yes please")), IndexMode::None);
    }

    #[test]
    fn gate_is_the_same_for_plugins_and_themes() {
        for kind in Kind::ALL {
            let ok = synthetic(kind, "a", "compatible", 0, true);
            let bad = synthetic(kind, "b", "breaks", 0, true);
            let unk = synthetic(kind, "c", "unknown", 1_000_000, true);
            let thin = synthetic(kind, "d", "compatible", 10, false); // nothing of its own, few installs
            let popular = synthetic(kind, "e", "compatible", 10_000, false);
            let idx = |p: &Pkg, m| pkg_indexable(p, m);
            assert!(idx(&ok, IndexMode::Compatible) && !idx(&bad, IndexMode::Compatible));
            assert!(idx(&ok, IndexMode::All) && idx(&bad, IndexMode::All));
            assert!(!idx(&ok, IndexMode::None) && !idx(&bad, IndexMode::None));
            for m in [IndexMode::Compatible, IndexMode::All, IndexMode::None] {
                assert!(!idx(&unk, m), "unknown verdicts are never indexable");
                assert!(!idx(&thin, m));
                // The robots tag agrees with the decision.
                let (html, i) = pkg_page(&bad, &[], "https://x.test", m, &BTreeMap::new());
                assert_eq!(html.contains("noindex"), !i);
            }
            assert!(idx(&popular, IndexMode::Compatible));
        }
    }

    #[test]
    fn breaks_verdict_is_worded_as_possible_errors_being_verified() {
        assert!(BREAKS_PROVISIONAL);
        let out = tmp_out("breaks-wording");
        fixture(&out, Kind::Plugin, "fb", "FB", "5.2.2", "breaks", 400000);
        generate_with(Path::new("/nonexistent"), &out, "https://x.test/", IndexMode::Compatible).unwrap();
        let html = read(&out, "plugins/fb/index.html");
        // Title and JSON-LD name: the provisional answer does not fit in 60 characters, so both are
        // the question only, with no verdict claim.
        assert!(html.contains("<title>Is FB compatible with PHP 8.4?</title>"), "{html}");
        assert!(html.contains("\"name\":\"Is FB compatible with PHP 8.4?\""));
        // Badge, lead, meta description.
        assert!(html.contains("❌ Possible errors found (being verified)</span>"));
        assert!(html.contains("has 1 possible error and 0 warnings on PHP 8.4") && html.contains("We are still verifying these results."));
        assert!(html.contains("<meta name=\"description\" content=\"FB 5.2.2 on PHP 8.4: possible errors found that could stop it working (being verified). 1 possible error,"));
        // The H1 is the question only, with no verdict claim.
        assert!(html.contains("<h1>Is FB compatible with PHP 8.4?</h1>"));
        for claim in ["Errors found", "error found", "errors found that can stop it working", "This version uses code that newer PHP"] {
            assert!(!html.contains(claim), "unverified claim {claim:?} on a breaks page");
        }
        // Home summary and the verdict legend.
        assert!(read(&out, "index.html").contains("have possible errors (being verified)"));
        assert!(read(&out, "about/how-we-scan/index.html").contains("<b>Possible errors found (being verified)</b>"));
        // The JSON API keeps the verdict value: it is the contract.
        let json = read(&out, "v1/wordpress-plugin/fb/5.2.2.json");
        assert!(json.contains("\"verdict\":\"breaks\"") || json.contains("\"verdict\": \"breaks\""));
    }

    #[test]
    fn plugin_and_theme_with_same_slug_get_separate_pages() {
        let out = tmp_out("same-slug");
        fixture(&out, Kind::Plugin, "shared", "Shared Plugin", "2.0", "compatible", 5000);
        fixture(&out, Kind::Theme, "shared", "Shared Theme", "1.1", "breaks", 9000);
        generate_with(Path::new("/nonexistent"), &out, "https://x.test/", IndexMode::Compatible).unwrap();

        let plugin = read(&out, "plugins/shared/index.html");
        let theme = read(&out, "themes/shared/index.html");
        assert!(plugin.contains("Is Shared Plugin compatible with PHP 8.4?"));
        assert!(!plugin.contains("wordpress-theme") && !plugin.contains("wordpress.org/themes/") && !plugin.contains("Shared Theme"));

        // With the provisional "breaks" wording the short answer no longer fits: the title is the question.
        assert!(theme.contains("<title>Is Shared Theme theme compatible with PHP 8.4?</title>"));
        assert!(plugin.contains("<title>Is Shared Plugin compatible with PHP 8.4? Yes, v2.0</title>"));
        // Package pages link to the library's entry on the library index.
        assert!(plugin.contains("<a href=\"/libraries/#lib-jquery\">jQuery</a>"));
        assert!(theme.contains("<h1>Is the Shared Theme theme compatible with PHP 8.4?</h1>"));
        assert!(theme.contains("<a href=\"/\">Home</a> › <a href=\"/themes/\">Themes</a> › Shared Theme"));
        assert!(theme.contains("href=\"/v1/wordpress-theme/shared/1.1.json\""));
        assert!(theme.contains("\"url\":\"https://wordpress.org/themes/shared/\""));
        assert!(theme.contains("\"item\":\"https://x.test/themes/\",\"name\":\"Themes\",\"position\":2"));
        assert!(theme.contains("https://wordpress.org/support/theme/shared/"));
        assert!(theme.contains("Update the Shared Theme theme to its newest version"));
        assert!(theme.contains("Not affiliated with the author of the Shared Theme theme."));
        assert!(theme.contains("<link rel=\"canonical\" href=\"https://x.test/themes/shared/\">"));
        assert!(!theme.contains("/plugins/shared/") && !theme.contains("wordpress-plugin/"));
        assert!(theme.contains("noindex"), "breaks verdict is noindex under the default gate");

        // Nothing theme-related under plugins/.
        for e in walkdir::WalkDir::new(out.join("plugins")).into_iter().flatten().filter(|e| e.file_type().is_file()) {
            let s = std::fs::read_to_string(e.path()).unwrap();
            assert!(!s.contains("Shared Theme") && !s.contains("/themes/shared/"), "{}", e.path().display());
        }
        // Directories, nav, home, libraries.
        let tdir = read(&out, "themes/index.html");
        assert!(tdir.contains("<th>Theme</th>") && tdir.contains("<a href=\"/themes/shared/\">Shared Theme</a>") && tdir.contains("noindex"));
        assert!(read(&out, "plugins/index.html").contains("<a href=\"/plugins/shared/\">Shared Plugin</a>"));
        let home = read(&out, "index.html");
        assert!(home.contains("1 plugins and 1 themes scanned for PHP 8.4"));
        assert!(home.contains("<a href=\"/themes/\">Themes</a>") && home.contains("See all theme results"));
        assert!(!home.contains("href=\"/plugins/'"), "no fake crawlable href in the search script");
        let ld = home.split("<script type=\"application/ld+json\">").nth(1).and_then(|r| r.split("</script>").next()).unwrap();
        let v: serde_json::Value = serde_json::from_str(ld).unwrap();
        assert_eq!(v["@graph"][0]["@type"], "WebSite");
        assert_eq!(v["@graph"][0]["url"], "https://x.test/");
        assert_eq!(v["@graph"][1]["@type"], "Organization");
        assert_eq!(v["@graph"][1]["sameAs"][0], REPO_URL);
        let libs = read(&out, "libraries/index.html");
        assert!(!out.join("libraries/page/2").exists(), "one small library page");
        assert!(!libs.contains("aria-label=\"Pages\""));
        assert!(libs.contains("<a href=\"/themes/shared/\">Shared Theme</a>") && libs.contains("<a href=\"/plugins/shared/\">Shared Plugin</a>"));
        assert!(libs.contains("Bundled by 1 plugin and 1 theme"));
        // Existing static files are still written.
        for f in ["google87fb7301723ae984.html", "robots.txt", "vercel.json", "get/index.html", "privacy/index.html", "guides/index.html", "about/how-we-scan/index.html"] {
            assert!(out.join(f).is_file(), "{f}");
        }
        let _ = std::fs::remove_dir_all(&out);
    }

    #[test]
    fn sitemap_follows_the_gate() {
        for (mode, want_dirs, want_ok, want_bad) in [
            (IndexMode::Compatible, false, true, false),
            (IndexMode::All, true, true, true),
            (IndexMode::None, false, false, false),
        ] {
            let out = tmp_out("sitemap");
            fixture(&out, Kind::Theme, "good-theme", "Good", "1.0", "compatible", 100);
            fixture(&out, Kind::Theme, "bad-theme", "Bad", "1.0", "breaks", 100);
            fixture(&out, Kind::Plugin, "good-plugin", "GoodP", "1.0", "compatible", 100);
            generate_with(Path::new("/nonexistent"), &out, "https://x.test", mode).unwrap();
            let sm = read(&out, "sitemap.xml");
            assert_eq!(sm.contains("<loc>https://x.test/themes/</loc>"), want_dirs, "{mode:?}");
            assert_eq!(sm.contains("<loc>https://x.test/plugins/</loc>"), want_dirs, "{mode:?}");
            assert_eq!(sm.contains("https://x.test/themes/good-theme/"), want_ok, "{mode:?}");
            assert_eq!(sm.contains("https://x.test/plugins/good-plugin/"), want_ok, "{mode:?}");
            assert_eq!(sm.contains("https://x.test/themes/bad-theme/"), want_bad, "{mode:?}");
            assert_eq!(read(&out, "themes/index.html").contains("noindex"), !want_dirs);
            assert_eq!(read(&out, "themes/good-theme/index.html").contains("noindex"), !want_ok);
            assert_eq!(read(&out, "themes/bad-theme/index.html").contains("noindex"), !want_bad);
            let _ = std::fs::remove_dir_all(&out);
        }
    }

    #[test]
    fn theme_text_is_escaped() {
        let evil = "Evil</script><script>alert(1)</script>\"' & <b>";
        let mut p = synthetic(Kind::Theme, "evil", "compatible", 50_000, true);
        p.display = evil.into();
        p.version = "1.0\"><img src=x onerror=alert(1)>".into();
        let (html, _) = pkg_page(&p, &[], "https://x.test", IndexMode::All, &BTreeMap::new());
        assert!(!html.contains("<script>alert"));
        assert!(!html.contains("<img src=x"));
        assert!(!html.contains("<b>\"") && !html.contains(" & <b>"));
        assert_eq!(html.matches("</script>").count(), 1, "only the JSON-LD block closes a script");
        let ld = html.split("<script type=\"application/ld+json\">").nth(1).and_then(|r| r.split("</script>").next()).unwrap();
        let v: serde_json::Value = serde_json::from_str(ld).expect("JSON-LD stays valid JSON");
        assert_eq!(v["@graph"][0]["about"]["alternateName"], evil);
        assert!(evil.starts_with(v["@graph"][0]["about"]["name"].as_str().unwrap().trim_end_matches('…')));
        assert!(html.contains("Is the Evil&lt;/script&gt;&lt;script&gt;alert(1)&lt;/script&gt;&quot;&#39; &amp; &lt;b&gt; theme compatible"));
        let dir = directory_pages(&[&p], Kind::Theme, "https://x.test", IndexMode::All);
        assert!(!dir[0].2.contains("<script>alert"));
    }

    #[test]
    fn invalid_slugs_are_skipped() {
        assert!(valid_slug("contact-form-7") && valid_slug("a_b.c"));
        for bad in ["", "..", "../x", "a/b", ".hidden", "a\\b", "a b", "<x>"] {
            assert!(!valid_slug(bad), "{bad}");
        }
        let out = tmp_out("slug");
        fixture(&out, Kind::Theme, "ok", "Ok", "1.0", "compatible", 1);
        let d = out.join("v1/wordpress-theme/weird");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("index.json"), r#"{"name":"../../escape","versions":["1.0"]}"#).unwrap();
        let pkgs = load(&out).unwrap();
        assert_eq!(pkgs.len(), 1);
        assert_eq!((pkgs[0].kind, pkgs[0].slug.as_str()), (Kind::Theme, "ok"));
        let _ = std::fs::remove_dir_all(&out);
    }

    #[test]
    fn directories_are_paginated() {
        let pkgs: Vec<Pkg> = (0..1203).map(|i| synthetic(Kind::Plugin, &format!("p{i:04}"), "compatible", 10_000 - i as i64, false)).collect();
        let refs: Vec<&Pkg> = pkgs.iter().collect();
        let pages = directory_pages(&refs, Kind::Plugin, "https://x.test", IndexMode::Compatible);
        let files: Vec<&str> = pages.iter().map(|(f, _, _)| f.as_str()).collect();
        assert_eq!(files, ["plugins/index.html", "plugins/page/2/index.html", "plugins/page/3/index.html"]);
        let rows = |h: &str| h.matches("<tr><td>").count();
        assert_eq!((rows(&pages[0].2), rows(&pages[1].2), rows(&pages[2].2)), (500, 500, 203));
        // Page 1 holds the most-installed packages, in order; later pages continue the order.
        assert!(pages[0].2.contains("/plugins/p0000/") && pages[0].2.contains("/plugins/p0499/") && !pages[0].2.contains("/plugins/p0500/"));
        assert!(pages[1].2.contains("/plugins/p0500/") && pages[2].2.contains("/plugins/p1202/"));
        assert!(pages[0].2.contains("Showing 1–500 of 1203") && pages[2].2.contains("Showing 1001–1203 of 1203"));
        assert!(pages[0].2.contains("<a href=\"/plugins/page/2/\" rel=\"next\">") && !pages[0].2.contains("rel=\"prev\""));
        assert!(pages[2].2.contains("<a href=\"/plugins/page/2/\" rel=\"prev\">") && !pages[2].2.contains("rel=\"next\""));
        assert!(pages[1].2.contains("<link rel=\"canonical\" href=\"https://x.test/plugins/page/2/\">"));
        assert!(pages.iter().all(|(_, _, h)| h.contains("noindex")));
        assert!(directory_pages(&refs, Kind::Plugin, "https://x.test", IndexMode::All).iter().all(|(_, _, h)| !h.contains("noindex")));
        // Small and empty directories: one page, no pager.
        let one = directory_pages(&refs[..500], Kind::Plugin, "https://x.test", IndexMode::All);
        assert_eq!(one.len(), 1);
        assert!(!one[0].2.contains("aria-label=\"Pages\""));
        let none = directory_pages(&[], Kind::Theme, "https://x.test", IndexMode::All);
        assert_eq!(none.len(), 1);
        assert_eq!(none[0].0, "themes/index.html");
        assert!(none[0].2.contains("No themes scanned yet."));
    }

    #[test]
    fn short_names() {
        assert_eq!(short_name("FastPixel Cache – Optimize Page Speed: Compress Images, Minify, Clean Database & CDN"), "FastPixel Cache");
        assert_eq!(short_name("Yoast SEO"), "Yoast SEO");
        assert_eq!(short_name("WPForms — Easy Form Builder"), "WPForms");
        assert_eq!(short_name("Akismet Anti-spam: Spam Protection"), "Akismet Anti-spam");
        assert_eq!(short_name("Site Kit by Google - Analytics"), "Site Kit by Google");
        assert_eq!(short_name("Foo | Bar"), "Foo");
        assert_eq!(short_name("Contact Form 7"), "Contact Form 7");
        assert_eq!(short_name("Anti-Malware Security"), "Anti-Malware Security", "hyphen without spaces is not a separator");
        // Earliest separator wins; leading separators fall back to the full name.
        assert_eq!(short_name("A: B – C"), "A");
        assert_eq!(short_name(" – Odd"), "– Odd");
        // No separator but long: cut on a word boundary, marked as shortened.
        let long = short_name("Ultimate Addons for Elementor Page Builder and More Widgets");
        assert_eq!(long, "Ultimate Addons for Elementor Page…");
        assert!(long.chars().count() <= SHORT_NAME_MAX + 1);
        assert_eq!(short_name(&"x".repeat(50)).chars().count(), SHORT_NAME_MAX + 1);
        assert_eq!(short_name("Ünïcödé Plugin Name With Many Long Words Inside"), "Ünïcödé Plugin Name With Many Long…");
        // Titles keep the brand only when it fits.
        assert_eq!(branded("Short"), "Short | LeapCheck");
        assert_eq!(branded(&"y".repeat(50)), "y".repeat(50));
        let mut p = synthetic(Kind::Plugin, "fastpixel", "compatible", 50_000, true);
        p.display = "FastPixel Cache – Optimize Page Speed: Compress Images, Minify, Clean Database & CDN".into();
        p.version = "2.2.0".into();
        let (html, _) = pkg_page(&p, &[], "https://x.test", IndexMode::All, &BTreeMap::new());
        assert!(html.contains("<title>Is FastPixel Cache compatible with PHP 8.4? Yes, v2.2.0</title>"));
        assert!(html.contains("<meta property=\"og:title\" content=\"Is FastPixel Cache compatible with PHP 8.4? Yes, v2.2.0\">"));
        p.display = "Booking for Appointments and Events Calendar – Amelia".into();
        let (long, _) = pkg_page(&p, &[], "https://x.test", IndexMode::All, &BTreeMap::new());
        assert!(long.contains("<title>Is Booking for Appointments and Events… compatible with PHP 8.4?</title>"), "answer dropped when too long");
        assert!(long.contains("<h1>Is Booking for Appointments and Events Calendar – Amelia compatible with PHP 8.4?</h1>"));
        assert!(html.contains("<h1>Is FastPixel Cache – Optimize Page Speed: Compress Images, Minify, Clean Database &amp; CDN compatible with PHP 8.4?</h1>"));
    }

    #[test]
    fn weight_pagination() {
        assert_eq!(paginate_by_weight(&[], 10, 5), Vec::<std::ops::Range<usize>>::new());
        assert_eq!(paginate_by_weight(&[3, 3, 3, 3], 6, 100), [0..2, 2..4]);
        assert_eq!(paginate_by_weight(&[50, 1, 1], 10, 100), [0..1, 1..3], "an oversized item gets its own page");
        assert_eq!(paginate_by_weight(&[1; 7], 100, 3), [0..3, 3..6, 6..7]);
    }

    #[test]
    fn libraries_are_paginated() {
        // 30 libraries; library i is bundled by 100 packages (weight 101 per library), so a page
        // holds 14 libraries (14 * 101 <= LIB_PAGE_LINKS < 15 * 101).
        let mut pkgs: Vec<Pkg> = (0..100).map(|i| synthetic(Kind::Plugin, &format!("p{i:03}"), "compatible", 1000, false)).collect();
        for p in &mut pkgs {
            p.components = (0..30).map(|l| (format!("lib{l:02}"), Some("1.0".into()), "x".into(), "signature".into(), 0)).collect();
        }
        let refs: Vec<&Pkg> = pkgs.iter().collect();
        let (pages, index, urls) = library_pages(&refs, "https://x.test");
        assert!(index);
        let files: Vec<&str> = pages.iter().map(|(f, _, _)| f.as_str()).collect();
        assert_eq!(files, ["libraries/index.html", "libraries/page/2/index.html", "libraries/page/3/index.html"]);
        let sections = |h: &str| h.matches("<section class=\"lib\"").count();
        assert_eq!(pages.iter().map(|(_, _, h)| sections(h)).collect::<Vec<_>>(), [14, 14, 2]);
        assert!(pages[1].2.contains("<link rel=\"canonical\" href=\"https://x.test/libraries/page/2/\">"));
        assert!(pages[0].2.contains("<link rel=\"canonical\" href=\"https://x.test/libraries/\">"));
        assert!(pages[0].2.contains("rel=\"next\"") && pages[2].2.contains("rel=\"prev\""));
        assert!(pages[1].2.contains("Showing libraries 15–28 of 30"));
        assert_eq!(urls["lib00"], "/libraries/#lib-lib00");
        assert_eq!(urls["lib14"], "/libraries/page/2/#lib-lib14");
        assert_eq!(urls["lib29"], "/libraries/page/3/#lib-lib29");
        assert!(pages[2].2.contains("id=\"lib-lib29\""));
        // Generated site: every library page is written and listed in the sitemap, and package
        // pages link to the right page.
        let out = tmp_out("libs");
        for i in 0..100 {
            fixture(&out, Kind::Plugin, &format!("p{i:03}"), &format!("P{i}"), "1.0", "compatible", 1000);
        }
        generate_with(Path::new("/nonexistent"), &out, "https://x.test", IndexMode::Compatible).unwrap();
        let sm = read(&out, "sitemap.xml");
        assert!(sm.contains("<loc>https://x.test/libraries/</loc>"));
        assert!(!out.join("libraries/page/2").exists());
        let _ = std::fs::remove_dir_all(&out);
        // Empty dataset: one page.
        let (pages, index, _) = library_pages(&[], "https://x.test");
        assert_eq!(pages.len(), 1);
        assert!(!index && pages[0].2.contains("No bundled libraries found yet.") && pages[0].2.contains("noindex"));
    }

    #[test]
    fn generated_pagination_files_and_sitemap() {
        let out = tmp_out("pages");
        for i in 0..501 {
            fixture(&out, Kind::Theme, &format!("t{i:03}"), &format!("T{i}"), "1.0", "compatible", 1000 - i);
        }
        generate_with(Path::new("/nonexistent"), &out, "https://x.test", IndexMode::All).unwrap();
        assert!(out.join("themes/page/2/index.html").is_file());
        assert!(!out.join("themes/page/3/index.html").exists());
        assert!(read(&out, "themes/page/2/index.html").contains("/themes/t500/"));
        let sm = read(&out, "sitemap.xml");
        assert!(sm.contains("<loc>https://x.test/themes/page/2/</loc>"));
        // Every sitemap entry carries a lastmod.
        assert!(sm.lines().filter(|l| l.starts_with("<url>")).all(|l| l.contains("<lastmod>")), "{sm}");
        assert!(sm.contains("<url><loc>https://x.test/privacy/</loc><lastmod>2026-11-16</lastmod></url>"));
        let _ = std::fs::remove_dir_all(&out);
    }

    #[test]
    fn closed_packages_get_a_noindex_page_without_a_verdict() {
        let out = tmp_out("closed");
        fixture(&out, Kind::Plugin, "gone-plugin", "Gone Plugin", "4.4.9", "breaks", 20_000);
        fixture(&out, Kind::Plugin, "live-plugin", "Live Plugin", "1.0", "compatible", 20_000);
        fixture(&out, Kind::Theme, "gone-theme", "Gone Theme", "2.0", "compatible", 9_000);
        std::fs::write(out.join(CLOSED_FILE), serde_json::json!({
            "schema": 1,
            "wordpress-plugin": {"gone-plugin": {"reason": "closed", "closed_date": "2026-11-28"}, "../evil": {"reason": "closed"}},
            "wordpress-theme": {"gone-theme": {"reason": "removed", "closed_date": null}},
        }).to_string()).unwrap();
        generate_with(Path::new("/nonexistent"), &out, "https://x.test", IndexMode::All).unwrap();
        let gone = read(&out, "plugins/gone-plugin/index.html");
        assert!(gone.contains("Closed on WordPress.org: no longer available") && gone.contains("closed this plugin on 2026-11-28"), "{gone}");
        assert!(gone.contains("noindex"));
        assert!(!gone.contains(breaks_label()) && !gone.contains("possible error") && !gone.contains("Compatible") && !gone.contains("PHP 8.4"), "no verdict: {gone}");
        assert!(gone.contains("https://wordpress.org/plugins/gone-plugin/") && gone.contains("Last version we scanned: 4.4.9."));
        let theme = read(&out, "themes/gone-theme/index.html");
        assert!(theme.contains("No longer on WordPress.org: no longer available") && theme.contains("noindex") && theme.contains("https://wordpress.org/themes/gone-theme/"));
        // Left out of the sitemap, the directories and the home counts; other pages are unchanged.
        let sm = read(&out, "sitemap.xml");
        assert!(!sm.contains("gone-plugin") && !sm.contains("gone-theme") && sm.contains("/plugins/live-plugin/"), "{sm}");
        assert!(!read(&out, "plugins/index.html").contains("gone-plugin") && read(&out, "plugins/index.html").contains("live-plugin"));
        assert!(!read(&out, "themes/index.html").contains("gone-theme"));
        assert!(read(&out, "index.html").contains("1 plugins and 0 themes"), "home counts");
        assert!(!read(&out, "plugins/live-plugin/index.html").contains("no longer available"));
        assert!(!out.join("plugins/../evil").join("index.html").exists());
        // The JSON results stay for sites that still run the package.
        assert!(out.join("v1/wordpress-plugin/gone-plugin/4.4.9.json").is_file());
        let _ = std::fs::remove_dir_all(&out);

        // A missing or malformed file closes nothing.
        let out = tmp_out("closed2");
        fixture(&out, Kind::Plugin, "gone-plugin", "Gone Plugin", "4.4.9", "breaks", 20_000);
        std::fs::write(out.join(CLOSED_FILE), "not json").unwrap();
        generate_with(Path::new("/nonexistent"), &out, "https://x.test", IndexMode::All).unwrap();
        assert!(read(&out, "plugins/gone-plugin/index.html").contains(breaks_label()));
        let _ = std::fs::remove_dir_all(&out);
    }

    /// One exported PyPI package as `leapcheck export` writes it.
    fn py_fixture(out: &Path, name: &str, verdict: &str, rank: i64) {
        let d = out.join("v1/pypi").join(name);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("index.json"), serde_json::json!({"name": name, "versions": ["1.0"], "latest": "1.0"}).to_string()).unwrap();
        let (errors, findings) = if verdict == "breaks" {
            (1, serde_json::json!([{"rule_id": "python.removed.cgi", "severity": "error", "confidence": "high", "message": "The cgi module was removed in Python 3.13.", "file": "pkg/web.py", "line": 3}]))
        } else {
            (0, serde_json::json!([]))
        };
        let t = serde_json::json!({"verdict": verdict, "errors": errors, "warnings": 0, "findings": findings});
        std::fs::write(d.join("1.0.json"), serde_json::json!({
            "name": name, "version": "1.0", "display_name": name, "active_installs": null, "scanned_at": "2026-11-29T10:00:00Z",
            "targets": {"python:3.12": t, "python:3.13": t, "python:3.14": t},
            "components": [{"name": "six", "version": "1.16.0", "path": "pkg/_vendor/six.py", "detection": "vendored-dir", "known_vulnerabilities": 0}],
            "requirements": [], "metadata": {"rank": rank, "requires_python": ">=3.9", "python_classifiers": ["3.12", "3.13"]},
        }).to_string()).unwrap();
    }

    #[test]
    fn python_packages_share_the_generator() {
        let out = tmp_out("python");
        py_fixture(&out, "goodpkg", "compatible", 1);
        py_fixture(&out, "oldpkg", "breaks", 2);
        fixture(&out, Kind::Plugin, "plug", "Plug", "1.0", "compatible", 5000);
        generate_with(Path::new("/nonexistent"), &out, "https://x.test", IndexMode::Compatible).unwrap();
        let good = read(&out, "python/goodpkg/index.html");
        assert!(good.contains("<title>Is goodpkg compatible with Python 3.13? Yes, v1.0</title>"), "{good}");
        assert!(good.contains("<h1>Is goodpkg compatible with Python 3.13?</h1>"));
        assert!(good.contains("<b>Python 3.12</b>") && good.contains("<b>Python 3.14</b>") && !good.contains("PHP 8.4"));
        assert!(good.contains("href=\"/v1/pypi/goodpkg/index.json\"") && good.contains("\"url\":\"https://pypi.org/project/goodpkg/\""));
        assert!(good.contains("Requires-Python: <code>&gt;=3.9</code>"));
        assert!(good.contains("\"item\":\"https://x.test/python/\",\"name\":\"Python packages\""));
        assert!(!good.contains("noindex"), "compatible and ranked: indexable");
        assert!(!good.contains("Get the free plugin") && !good.contains("wordpress.org/support"));
        let old = read(&out, "python/oldpkg/index.html");
        assert!(old.contains("noindex") && old.contains("1 possible error"));
        assert!(old.contains("<code>pkg/web.py:3</code>"));
        // Directory, sitemap, home, nav, footer.
        let dir = read(&out, "python/index.html");
        assert!(dir.contains("<th>Package</th>") && dir.contains("<th>Python 3.13</th>") && dir.contains("<a href=\"/python/goodpkg/\">goodpkg</a>"));
        assert!(dir.find("/python/goodpkg/").unwrap() < dir.find("/python/oldpkg/").unwrap(), "sorted by rank");
        let sm = read(&out, "sitemap.xml");
        assert!(sm.contains("https://x.test/python/goodpkg/") && !sm.contains("https://x.test/python/oldpkg/") && !sm.contains("<loc>https://x.test/python/</loc>"));
        let home = read(&out, "index.html");
        assert!(home.contains("<a href=\"/python/\">See all Python package results</a>") && home.contains("<a href=\"/python/\">Python</a>"));
        assert!(home.contains("PHP is a trademark of The PHP Group. Python is a trademark of the Python Software Foundation."));
        // Vendored Python copies stay out of the WordPress library index.
        assert!(!read(&out, "libraries/index.html").contains("goodpkg"));
        let _ = std::fs::remove_dir_all(&out);
    }

    #[test]
    fn compiled_only_python_package_is_not_checked_noindex_and_not_counted() {
        let out = tmp_out("pyunsup");
        py_fixture(&out, "goodpkg", "compatible", 1);
        py_fixture(&out, "oldpkg", "breaks", 2);
        // As `leapcheck export` writes a compiled-only release (reason unsupported_no_source).
        let d = out.join("v1/pypi/nativepkg");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("index.json"), serde_json::json!({"name": "nativepkg", "versions": ["2.0"], "latest": "2.0"}).to_string()).unwrap();
        let t = serde_json::json!({"verdict": "unknown", "reason": "unsupported_no_source", "errors": 0, "warnings": 0, "findings": []});
        std::fs::write(d.join("2.0.json"), serde_json::json!({
            "name": "nativepkg", "version": "2.0", "display_name": "NativePkg", "active_installs": null, "scanned_at": "2026-11-29T10:00:00Z",
            "targets": {"python:3.12": t, "python:3.13": t, "python:3.14": t}, "components": [], "requirements": [],
            "metadata": {"rank": 3, "artifact": "none"},
        }).to_string()).unwrap();
        fixture(&out, Kind::Plugin, "plug", "Plug", "1.0", "compatible", 5000);
        generate_with(Path::new("/nonexistent"), &out, "https://x.test", IndexMode::All).unwrap();
        let html = read(&out, "python/nativepkg/index.html");
        assert!(html.contains(UNSUPPORTED_NOTE), "{html}");
        assert!(html.contains("noindex"), "never indexed, even under the most open gate");
        for verdict in ["class=\"chip", "Not scannable", "Compatible", "Is NativePkg compatible", breaks_label()] {
            assert!(!html.contains(verdict), "no verdict on the page: {verdict}");
        }
        assert!(!read(&out, "sitemap.xml").contains("/python/nativepkg/"));
        // Listed in the directory without a verdict, but not counted as checked.
        let dir = read(&out, "python/index.html");
        assert!(dir.contains("<a href=\"/python/nativepkg/\">NativePkg</a>") && dir.contains("Not checked (compiled code only)"));
        assert!(dir.contains("2 packages checked against"), "{dir}");
        let home = read(&out, "index.html");
        assert!(home.contains("<b>2</b> popular PyPI packages scanned for Python 3.13: <b>1</b> compatible, <b>0</b> run with warnings, <b>1</b> have errors"), "{home}");
        // The JSON stays: the plan reads the version from index.json and skips it until a new release.
        let idx: serde_json::Value = serde_json::from_str(&read(&out, "v1/pypi/nativepkg/index.json")).unwrap();
        assert_eq!(idx["results"]["2.0"]["targets"]["python:3.13"]["reason"], "unsupported_no_source");
        let _ = std::fs::remove_dir_all(&out);
    }

    #[test]
    fn python_gate_can_be_held_back() {
        let out = tmp_out("pygate");
        py_fixture(&out, "goodpkg", "compatible", 1);
        fixture(&out, Kind::Plugin, "plug", "Plug", "1.0", "compatible", 5000);
        generate_modes(Path::new("/nonexistent"), &out, "https://x.test", IndexMode::Compatible, IndexMode::None).unwrap();
        assert!(read(&out, "python/goodpkg/index.html").contains("noindex"));
        let sm = read(&out, "sitemap.xml");
        assert!(!sm.contains("/python/goodpkg/") && sm.contains("/plugins/plug/"));
        let _ = std::fs::remove_dir_all(&out);
    }

    #[test]
    fn guide_cta_follows_topic() {
        assert_eq!(guide_topic("python-3-13-removed-modules", None), "python");
        assert_eq!(guide_topic("distutils-removed-python-3-12", None), "python");
        assert_eq!(guide_topic("php-8-4-changes-wordpress", None), "php");
        assert_eq!(guide_topic("anything", Some("Python")), "python");
        assert_eq!(guide_topic("python-x", Some("php")), "php");
        let py = parse_guide("python-3-13-removed-modules", "---\ntitle: T\n---\nBody").unwrap();
        let php = parse_guide("php-8-2-end-of-life", "---\ntitle: T\n---\nBody").unwrap();
        let tagged = parse_guide("upgrade-notes", "---\ntitle: T\ntopic: python\n---\nBody").unwrap();
        assert_eq!(tagged.topic, "python");
        let live = guide_page(&py, "https://x.test", true);
        assert!(live.contains("href=\"/python/\"") && !live.contains("/get/"));
        let not_live = guide_page(&py, "https://x.test", false);
        assert!(!not_live.contains("class=\"cta\""), "no card until the Python directory exists");
        assert!(guide_page(&php, "https://x.test", true).contains("href=\"/get/\""));
    }

    #[test]
    fn learn_more_and_related_blocks() {
        let mut p = synthetic(Kind::Python, "x", "breaks", 0, false);
        p.targets.get_mut(PY_MAIN_TARGET).unwrap().findings = vec![("python.removed.distutils".into(), "error".into(), "high".into(), "m".into(), "a.py".into(), 1, None)];
        let all: BTreeSet<String> = ["distutils-removed-python-3-12", "python-3-13-package-compatibility", "python-3-13-removed-modules"].iter().map(|s| s.to_string()).collect();
        let links = learn_more(&p, &all);
        assert_eq!(links.iter().map(|l| l.0).collect::<Vec<_>>(), ["distutils-removed-python-3-12", "python-3-13-package-compatibility"]);
        assert!(learn_more(&p, &BTreeSet::new()).is_empty(), "missing guides are never linked");
        let mut wp = synthetic(Kind::Plugin, "y", "breaks", 0, true);
        wp.targets.get_mut(MAIN_TARGET).unwrap().findings = vec![("PHPCompatibility.FunctionUse.RemovedFunctions.eachRemoved".into(), "error".into(), "high".into(), "m".into(), "a.php".into(), 1, None)];
        let g: BTreeSet<String> = ["php-8-4-changes-wordpress", "hidden-libraries-php-upgrades", "php-8-4-wordpress-plugins-not-compatible", "wordpress-php-8-4-errors"].iter().map(|s| s.to_string()).collect();
        assert_eq!(learn_more(&wp, &g).iter().map(|l| l.0).collect::<Vec<_>>(), ["php-8-4-changes-wordpress", "hidden-libraries-php-upgrades", "php-8-4-wordpress-plugins-not-compatible"]);
        // Related: generated pages link other indexable plugins bundling the same library.
        let out = tmp_out("related");
        fixture(&out, Kind::Plugin, "a", "A", "1.0", "compatible", 300);
        fixture(&out, Kind::Plugin, "b", "B", "1.0", "compatible", 200);
        fixture(&out, Kind::Plugin, "c", "C", "1.0", "breaks", 100);
        generate_with(Path::new("/nonexistent"), &out, "https://x.test", IndexMode::Compatible).unwrap();
        let a = read(&out, "plugins/a/index.html");
        assert!(a.contains("<h3>Also bundles jQuery</h3>") && a.contains("<a href=\"/plugins/b/\">B</a>"));
        assert!(!a.contains("<a href=\"/plugins/c/\">") && !a.contains("<a href=\"/plugins/a/\">"), "only indexable others");
        let _ = std::fs::remove_dir_all(&out);
    }

    #[test]
    fn old_versions_are_pruned_but_stay_in_the_history_and_file_count_is_recorded() {
        let out = tmp_out("prune");
        let vs = ["1.0", "1.1", "1.2", "1.3", "2.0"];
        for v in vs {
            fixture(&out, Kind::Plugin, "many", "Many", v, if v == "1.0" { "breaks" } else { "compatible" }, 50_000);
        }
        let d = out.join("v1/wordpress-plugin/many");
        std::fs::write(d.join("index.json"), serde_json::json!({"schema": 1, "name": "many", "versions": vs, "latest": "2.0"}).to_string()).unwrap();
        py_fixture(&out, "pyp", "compatible", 1);
        std::fs::create_dir_all(out.join("v1")).unwrap();
        std::fs::write(out.join("v1/_meta.json"), r#"{"schema":1,"run_id":"7"}"#).unwrap();
        generate_with(Path::new("/nonexistent"), &out, "https://x.test", IndexMode::Compatible).unwrap();
        let keep = crate::compact::KEEP_VERSIONS;
        let left: Vec<&str> = vs.iter().copied().filter(|v| d.join(format!("{v}.json")).is_file()).collect();
        assert_eq!(left, vs[vs.len() - keep..], "newest versions keep their file");
        let idx: serde_json::Value = serde_json::from_str(&read(&out, "v1/wordpress-plugin/many/index.json")).unwrap();
        assert_eq!(idx["versions"].as_array().unwrap().len(), keep);
        assert_eq!(idx["older"][0]["targets"]["php:8.4"]["verdict"], "breaks");
        // The page still shows every scanned version, pruned ones included.
        let page = read(&out, "plugins/many/index.html");
        for v in vs {
            assert!(page.contains(&format!("<li>Version {v} ")), "history lists {v}");
        }
        assert!(page.contains("href=\"/v1/wordpress-plugin/many/2.0.json\""));
        // PyPI: one file per package.
        assert!(!out.join("v1/pypi/pyp/1.0.json").exists());
        let py: serde_json::Value = serde_json::from_str(&read(&out, "v1/pypi/pyp/index.json")).unwrap();
        assert_eq!(py["latest"], "1.0");
        assert_eq!(py["results"]["1.0"]["targets"]["python:3.13"]["verdict"], "compatible");
        // file_count in _meta.json matches the files on disk; other meta fields are kept.
        let meta: serde_json::Value = serde_json::from_str(&read(&out, "v1/_meta.json")).unwrap();
        assert_eq!(meta["run_id"], "7");
        let on_disk = walkdir::WalkDir::new(&out).into_iter().flatten().filter(|e| e.file_type().is_file()).count() as u64;
        assert_eq!(meta["file_count"]["total"].as_u64(), Some(on_disk));
        assert_eq!(meta["file_count"]["keep_versions"].as_u64(), Some(keep as u64));
        let _ = std::fs::remove_dir_all(&out);
    }

    #[test]
    fn php_targets_come_from_the_data() {
        let out = tmp_out("php86");
        fixture(&out, Kind::Plugin, "old", "Old", "1.0", "compatible", 9000);
        fixture(&out, Kind::Plugin, "new", "New", "2.0", "compatible", 8000);
        // `new` was scanned after PHP 8.6 became a target.
        let f = out.join("v1/wordpress-plugin/new/2.0.json");
        let mut doc: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
        doc["targets"]["php:8.6"] = doc["targets"]["php:8.4"].clone();
        std::fs::write(&f, doc.to_string()).unwrap();
        std::fs::create_dir_all(out.join("rules")).unwrap();
        std::fs::write(out.join("rules/php-rule-coverage.json"), r#"{"full_coverage_through": "8.5"}"#).unwrap();
        std::fs::write(out.join("v1/php-versions.json"), serde_json::json!({"schema": 1, "branches": [
            {"branch": "8.1", "security_support_until": "2025-12-31"},
            {"branch": "8.2", "security_support_until": "2026-12-31"},
            {"branch": "8.3", "security_support_until": "2027-12-31"},
            {"branch": "8.6", "security_support_until": "2030-12-31"}]}).to_string()).unwrap();
        generate_with(&out.join("rules"), &out, "https://x.test", IndexMode::Compatible).unwrap();
        let new = read(&out, "plugins/new/index.html");
        assert!(new.contains("<b>PHP 8.6 (early results)</b><span class=\"chip ok\">✅ No known problems yet</span>"), "{new}");
        assert!(new.contains("<b>PHP 8.5</b><span class=\"chip ok\">✅ Compatible</span>"));
        assert!(new.contains("<b>Early results</b> for PHP versions newer than 8.5"));
        assert!(new.contains("plus PHP 8.3 and 8.5 and 8.6"));
        let old = read(&out, "plugins/old/index.html");
        assert!(old.contains("<b>PHP 8.6 (early results)</b><span class=\"chip unk\">Not checked yet</span>"));
        assert!(!old.contains("<b>Early results</b>"), "no early note without an early result");
        let dir = read(&out, "plugins/index.html");
        assert!(dir.contains("checked against PHP 8.3, 8.4, 8.5 and 8.6 (8.6: early results)"));
        let home = read(&out, "index.html");
        let today = build_date();
        if today.as_str() <= "2026-12-31" {
            assert!(home.contains("PHP 8.2 stops getting security fixes on 31 December 2026") && home.contains("new Date(\"2026-12-31T23:59:59Z\")"));
        }
        assert!(read(&out, "about/how-we-scan/index.html").contains("for PHP 8.3, 8.4, 8.5 and 8.6 (8.6: early results)"));
        let _ = std::fs::remove_dir_all(&out);
    }

    #[test]
    fn eol_and_early_rules() {
        let v = r#"{"branches": [{"branch": "8.2", "security_support_until": "2026-12-31"}, {"branch": "8.3", "security_support_until": "2027-12-31"}, {"branch": "7.4", "security_support_until": "2099-01-01"}]}"#;
        assert_eq!(eol_from_versions(v, "2026-11-29"), Some(Eol { branch: "8.2".into(), date: "2026-12-31".into() }));
        assert_eq!(eol_from_versions(v, "2027-01-01"), Some(Eol { branch: "8.3".into(), date: "2027-12-31".into() }), "moves on after the date");
        assert_eq!(eol_from_versions("not json", "2026-11-29"), None);
        let s = Site::default();
        assert_eq!((s.eol_long(), s.eol_short()), ("31 December 2026".to_string(), "31 Dec 2026".to_string()));
        assert!(!s.is_early("php:8.5") && s.is_early("php:8.6") && s.is_early("php:8.10") && !s.is_early("python:3.14"));
        assert_eq!(s.versions_text(Kind::Plugin), "PHP 8.3, 8.4 and 8.5");
        // A main target that is early never gets a plain "Yes".
        let site = Site { full_through: "8.3".into(), ..Site::default() };
        let p = synthetic(Kind::Plugin, "x", "compatible", 50_000, true);
        let (html, _) = pkg_page_with(&p, &[], "https://x.test", IndexMode::All, &BTreeMap::new(), &BTreeSet::new(), &[], &site);
        assert!(html.contains("<title>Is x compatible with PHP 8.4? No known problems yet</title>"), "{html}");
        assert!(!html.contains("Yes, v") && html.contains("no known problems yet (early results)"));
    }
}
