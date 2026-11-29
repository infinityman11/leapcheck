//! Python analyzer: data-driven rules (engine/rules/python-stdlib.json) for standard-library
//! modules and APIs that newer Python versions removed or deprecated. Static only: package code is
//! read, tokenised and matched, never imported or executed.
//!
//! Pipeline per file: blank out comments and string contents (so text in docstrings never
//! matches), join physical lines into logical lines, read the import statements, then match
//! every rule against the imports and the names they bind. Code that only runs on older Python
//! (inside `try/except ImportError`, a `sys.version_info` check, `hasattr()` or
//! `if TYPE_CHECKING:`) is reported as severity "info" (guarded), as in the PHP engine.

use crate::model::{Analyzer, Component, Finding};
use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub const RULES_FILE: &str = "python-stdlib.json";
/// Python files larger than this are generated data, not code we can read usefully.
const MAX_PY_FILE_BYTES: u64 = 2 * 1024 * 1024;

/// One rule from python-stdlib.json. Exactly one of `path` and `method` is set.
#[derive(Deserialize, Clone, Debug)]
pub struct Rule {
    pub id: String,
    /// Dotted path of a module or attribute, e.g. "cgi" or "configparser.SafeConfigParser".
    #[serde(default)]
    pub path: Option<String>,
    /// Method name matched as `<receiver>.name(`, e.g. "assertEquals".
    #[serde(default)]
    pub method: Option<String>,
    /// Receiver for `method`: "self" (default) or "" for any receiver.
    #[serde(default)]
    pub receiver: Option<String>,
    /// `method` rules only apply in files that import this module.
    #[serde(default)]
    pub requires_import: Option<String>,
    /// "error" (removed) or "warning" (deprecated, still runs).
    pub severity: String,
    /// First Python version where `severity` applies.
    pub since: String,
    /// Earlier version where a removed feature was already deprecated (warning before `since`).
    #[serde(default)]
    pub deprecated_since: Option<String>,
    #[serde(default = "default_confidence")]
    pub confidence: String,
    pub message: String,
    #[serde(default)]
    pub replacement: Option<String>,
    /// Distributions that put the removed module back (backports, setuptools for distutils).
    #[serde(default)]
    pub provided_by: Vec<String>,
}

fn default_confidence() -> String {
    "high".into()
}

pub fn load_rules(dir: &Path) -> Result<Vec<Rule>> {
    let p = dir.join(RULES_FILE);
    let s = std::fs::read_to_string(&p).with_context(|| format!("reading {}", p.display()))?;
    let rules: Vec<Rule> = serde_json::from_str(&s).with_context(|| format!("parsing {}", p.display()))?;
    for r in &rules {
        if r.path.is_some() == r.method.is_some() {
            bail!("rule {}: set exactly one of path and method", r.id);
        }
        if !matches!(r.severity.as_str(), "error" | "warning") {
            bail!("rule {}: severity must be error or warning", r.id);
        }
        if parse_pyver(&r.since).is_none() || r.deprecated_since.as_deref().map_or(false, |d| parse_pyver(d).is_none()) {
            bail!("rule {}: versions must look like 3.12", r.id);
        }
    }
    Ok(rules)
}

/// "3.12" -> (3, 12)
pub fn parse_pyver(s: &str) -> Option<(u32, u32)> {
    let (a, b) = s.trim().split_once('.')?;
    let b = b.split('.').next()?;
    Some((a.parse().ok()?, b.parse().ok()?))
}

/// PEP 503 normalised project name: lower case, runs of `-_.` become one `-`.
pub fn normalize_name(name: &str) -> String {
    let mut out = String::new();
    let mut sep = false;
    for c in name.trim().chars() {
        if c == '-' || c == '_' || c == '.' {
            sep = true;
            continue;
        }
        if sep && !out.is_empty() {
            out.push('-');
        }
        sep = false;
        out.push(c.to_ascii_lowercase());
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Package metadata: Requires-Python, classifiers, Requires-Dist
// ---------------------------------------------------------------------------------------------

#[derive(Default, Clone, Debug)]
pub struct PyMeta {
    pub requires_python: Option<String>,
    /// Where Requires-Python was read (file relative to the root, line), for the finding.
    pub requires_python_at: Option<(String, u32)>,
    /// "Programming Language :: Python :: 3.x" classifiers, as "3.x".
    pub classifier_versions: Vec<String>,
    /// Normalised names of declared dependencies.
    pub requires_dist: BTreeSet<String>,
}

impl PyMeta {
    /// Fill missing fields from another source (e.g. the PyPI JSON API).
    pub fn merge(&mut self, other: PyMeta) {
        if self.requires_python.is_none() {
            self.requires_python = other.requires_python;
            self.requires_python_at = other.requires_python_at;
        }
        if self.classifier_versions.is_empty() {
            self.classifier_versions = other.classifier_versions;
        }
        self.requires_dist.extend(other.requires_dist);
    }

    pub fn to_json(&self) -> serde_json::Value {
        serde_json::json!({"requires_python": self.requires_python, "python_classifiers": self.classifier_versions})
    }
}

/// Name of a Requires-Dist entry: "legacy-cgi ; python_version >= '3.13'" -> "legacy-cgi".
pub fn dist_name(req: &str) -> Option<String> {
    let end = req.find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')).unwrap_or(req.len());
    let n = normalize_name(&req[..end]);
    if n.is_empty() { None } else { Some(n) }
}

pub fn classifier_version(c: &str) -> Option<String> {
    let v = c.trim().strip_prefix("Programming Language :: Python :: ")?;
    let (a, b) = v.split_once('.')?;
    if a == "3" && !b.is_empty() && b.bytes().all(|x| x.is_ascii_digit()) { Some(v.to_string()) } else { None }
}

/// Parse core metadata (wheel METADATA or sdist PKG-INFO): headers up to the first blank line.
pub fn parse_core_metadata(text: &str, file: &str) -> PyMeta {
    let mut m = PyMeta::default();
    for (i, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            break;
        }
        let Some((k, v)) = line.split_once(':') else { continue };
        let v = v.trim();
        match k.trim().to_ascii_lowercase().as_str() {
            "requires-python" if !v.is_empty() => {
                m.requires_python = Some(v.to_string());
                m.requires_python_at = Some((file.to_string(), i as u32 + 1));
            }
            "classifier" => m.classifier_versions.extend(classifier_version(v)),
            "requires-dist" => m.requires_dist.extend(dist_name(v)),
            _ => {}
        }
    }
    m
}

/// Metadata found inside an unpacked wheel or sdist: `*.dist-info/METADATA`, `PKG-INFO`, then
/// `pyproject.toml` (requires-python and dependencies only).
pub fn read_meta(root: &Path) -> PyMeta {
    let mut m = PyMeta::default();
    let mut candidates: Vec<PathBuf> = vec![];
    if let Ok(rd) = std::fs::read_dir(root) {
        let mut names: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
        names.sort();
        for p in names {
            if p.is_dir() && p.extension().map_or(false, |x| x == "dist-info") {
                candidates.push(p.join("METADATA"));
            }
        }
    }
    candidates.push(root.join("PKG-INFO"));
    for c in candidates {
        if let Ok(t) = std::fs::read_to_string(&c) {
            let rel = c.strip_prefix(root).unwrap_or(&c).to_string_lossy().replace('\\', "/");
            m.merge(parse_core_metadata(&t, &rel));
        }
    }
    if let Ok(t) = std::fs::read_to_string(root.join("pyproject.toml")) {
        let mut p = PyMeta::default();
        let mut in_deps = false;
        for (i, line) in t.lines().enumerate() {
            let l = line.trim();
            if let Some(v) = l.strip_prefix("requires-python") {
                let v = v.trim_start().trim_start_matches('=').trim().trim_matches(|c| c == '"' || c == '\'');
                if !v.is_empty() && p.requires_python.is_none() {
                    p.requires_python = Some(v.to_string());
                    p.requires_python_at = Some(("pyproject.toml".into(), i as u32 + 1));
                }
            }
            if l.starts_with("dependencies") && l.contains('[') {
                in_deps = true;
            }
            if in_deps {
                for part in l.split(['"', '\'']).skip(1).step_by(2) {
                    p.requires_dist.extend(dist_name(part));
                }
                if l.contains(']') {
                    in_deps = false;
                }
            }
        }
        m.merge(p);
    }
    m
}

/// Release part of a PEP 440 version ("3.12.0rc1" -> [3, 12, 0]).
fn release(v: &str) -> Vec<u64> {
    v.split('.').map(|p| p.chars().take_while(|c| c.is_ascii_digit()).collect::<String>()).take_while(|p| !p.is_empty()).map(|p| p.parse().unwrap_or(0)).collect()
}

fn cmp_release(a: &[u64], b: &[u64]) -> std::cmp::Ordering {
    for i in 0..a.len().max(b.len()) {
        let o = a.get(i).unwrap_or(&0).cmp(b.get(i).unwrap_or(&0));
        if o != std::cmp::Ordering::Equal {
            return o;
        }
    }
    std::cmp::Ordering::Equal
}

/// Whether Python `v` (e.g. [3, 13, 0]) satisfies a PEP 440 specifier set such as
/// ">=3.8,!=3.9.*,<3.13". None when a clause cannot be read.
pub fn spec_allows(spec: &str, v: &[u64]) -> Option<bool> {
    use std::cmp::Ordering::*;
    let mut ok = true;
    for clause in spec.split(',').map(str::trim).filter(|c| !c.is_empty()) {
        let op_len = clause.find(|c: char| c.is_ascii_digit()).unwrap_or(clause.len());
        let (op, ver) = clause.split_at(op_len);
        let op = op.trim();
        let ver = ver.trim();
        let wild = ver.ends_with(".*");
        let r = release(ver.trim_end_matches(".*"));
        if r.is_empty() {
            return None;
        }
        let pass = match op {
            ">=" => cmp_release(v, &r) != Less,
            ">" => cmp_release(v, &r) == Greater,
            "<=" => cmp_release(v, &r) != Greater,
            "<" => cmp_release(v, &r) == Less,
            "==" | "===" if wild => v.len() >= r.len() && v[..r.len()] == r[..],
            "==" | "===" => cmp_release(v, &r) == Equal,
            "!=" if wild => !(v.len() >= r.len() && v[..r.len()] == r[..]),
            "!=" => cmp_release(v, &r) != Equal,
            "~=" => {
                if r.len() < 2 {
                    return None;
                }
                let prefix = &r[..r.len() - 1];
                cmp_release(v, &r) != Less && v.len() >= prefix.len() && v[..prefix.len()] == prefix[..]
            }
            _ => return None,
        };
        ok &= pass;
    }
    Some(ok)
}

/// True when the specifier excludes `target` because it caps the version (an older 3.x
/// is allowed but `target` is not), i.e. the package refuses to install on the newer Python.
pub fn excludes_as_upper_bound(spec: &str, target: (u32, u32)) -> bool {
    let t = [target.0 as u64, target.1 as u64, 0];
    if spec_allows(spec, &t) != Some(false) {
        return false;
    }
    (0..target.1).any(|minor| spec_allows(spec, &[3, minor as u64, 0]) == Some(true))
}

// ---------------------------------------------------------------------------------------------
// Lexer: comments removed, string contents blanked, continuation lines marked
// ---------------------------------------------------------------------------------------------

/// One physical line after cleaning. `cont` = the line continues the previous logical line
/// (open bracket, open triple-quoted string or a trailing backslash).
pub struct CleanLine {
    pub text: String,
    pub cont: bool,
}

pub fn clean_source(src: &str) -> Vec<CleanLine> {
    let mut out = vec![];
    let mut depth: i32 = 0;
    // Open string: (quote char, triple)
    let mut string: Option<(char, bool)> = None;
    let mut backslash = false;
    for raw in src.split('\n') {
        let raw = raw.strip_suffix('\r').unwrap_or(raw);
        let cont = depth > 0 || string.is_some() || backslash;
        backslash = false;
        let mut text = String::with_capacity(raw.len());
        let chars: Vec<char> = raw.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            if let Some((q, triple)) = string {
                if c == '\\' {
                    text.push_str("  ");
                    i += 2;
                    continue;
                }
                if c == q && (!triple || (chars.get(i + 1) == Some(&q) && chars.get(i + 2) == Some(&q))) {
                    let n = if triple { 3 } else { 1 };
                    for _ in 0..n {
                        text.push(q);
                    }
                    i += n;
                    string = None;
                    continue;
                }
                text.push(' ');
                i += 1;
                continue;
            }
            match c {
                '#' => break,
                '"' | '\'' => {
                    let triple = chars.get(i + 1) == Some(&c) && chars.get(i + 2) == Some(&c);
                    let n = if triple { 3 } else { 1 };
                    for _ in 0..n {
                        text.push(c);
                    }
                    i += n;
                    string = Some((c, triple));
                    continue;
                }
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' => depth = (depth - 1).max(0),
                _ => {}
            }
            text.push(c);
            i += 1;
        }
        // A single-quoted string never spans lines (unless escaped); recover from bad input.
        if let Some((_, false)) = string {
            if !raw.ends_with('\\') {
                string = None;
            }
        }
        if string.is_none() && text.trim_end().ends_with('\\') {
            backslash = true;
            let t = text.trim_end().trim_end_matches('\\').to_string();
            text = t;
        }
        out.push(CleanLine { text, cont });
    }
    out
}

/// A logical line: its physical lines joined with '\n'.
pub struct LLine {
    /// 0-based index of the first physical line.
    pub first: usize,
    pub indent: usize,
    pub text: String,
}

impl LLine {
    /// 1-based physical line number of byte offset `pos` in `text`.
    fn line_at(&self, pos: usize) -> u32 {
        (self.first + self.text[..pos].matches('\n').count() + 1) as u32
    }
    fn head(&self) -> &str {
        self.text.trim_start()
    }
}

pub fn logical_lines(lines: &[CleanLine]) -> Vec<LLine> {
    let mut out: Vec<LLine> = vec![];
    for (i, l) in lines.iter().enumerate() {
        if l.cont {
            if let Some(last) = out.last_mut() {
                last.text.push('\n');
                last.text.push_str(&l.text);
                continue;
            }
        }
        if l.text.trim().is_empty() {
            continue;
        }
        let indent = l.text.chars().take_while(|c| *c == ' ' || *c == '\t').map(|c| if c == '\t' { 8 } else { 1 }).sum();
        out.push(LLine { first: i, indent, text: l.text.clone() });
    }
    out
}

fn starts_kw(s: &str, kw: &str) -> bool {
    s.strip_prefix(kw).map_or(false, |r| r.is_empty() || !r.starts_with(|c: char| c.is_alphanumeric() || c == '_'))
}

const COMPOUND: &[&str] = &["if", "elif", "else", "try", "except", "finally", "for", "while", "with", "def", "class", "async", "match", "case"];

/// Index of the ':' that ends a compound statement header, outside brackets; None if `s` is not one.
fn header_colon(s: &str) -> Option<usize> {
    let h = s.trim_start();
    if !COMPOUND.iter().any(|k| starts_kw(h, k)) {
        return None;
    }
    let off = s.len() - h.len();
    let mut depth = 0i32;
    let b = h.as_bytes();
    for (i, &c) in b.iter().enumerate() {
        match c {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            // `lambda x: ...` inside a condition is rare enough; `:=` is not a header colon.
            b':' if depth == 0 && b.get(i + 1) != Some(&b'=') => return Some(off + i),
            _ => {}
        }
    }
    None
}

/// The statements of a logical line: code after a compound header's colon, split on ';'.
fn statements(l: &LLine) -> Vec<(usize, &str)> {
    let t = l.text.as_str();
    let start = header_colon(t).map(|c| c + 1).unwrap_or(0);
    let mut out = vec![];
    let mut s = start;
    let mut depth = 0i32;
    for (i, c) in t.bytes().enumerate().skip(start) {
        match c {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            b';' if depth == 0 => {
                out.push((s, &t[s..i]));
                s = i + 1;
            }
            _ => {}
        }
    }
    out.push((s, &t[s..]));
    out
}

// ---------------------------------------------------------------------------------------------
// Imports
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Import {
    /// Index of the logical line.
    pub ll: usize,
    /// Byte offset of the statement in the logical line.
    pub pos: usize,
    /// Fully qualified paths this statement imports ("a.b.c", "a.*").
    pub paths: Vec<String>,
    /// Names bound: (alias, path it refers to).
    pub bindings: Vec<(String, String)>,
}

fn dotted(s: &str) -> Option<String> {
    let s: String = s.split_whitespace().collect::<Vec<_>>().join("");
    if !s.is_empty() && s.split('.').all(|p| !p.is_empty() && p.chars().all(|c| c.is_alphanumeric() || c == '_') && !p.starts_with(|c: char| c.is_ascii_digit())) {
        Some(s)
    } else {
        None
    }
}

/// Parse one statement as `import ...` / `from ... import ...`.
pub fn parse_import(stmt: &str) -> Option<(Vec<String>, Vec<(String, String)>)> {
    let s = stmt.trim();
    if let Some(rest) = s.strip_prefix("import").filter(|r| r.starts_with(char::is_whitespace)) {
        let (mut paths, mut binds) = (vec![], vec![]);
        for part in rest.split(',') {
            let part = part.trim();
            let (name, alias) = match part.split_once(" as ") {
                Some((n, a)) => (n.trim(), Some(a.trim())),
                None => (part, None),
            };
            let Some(name) = dotted(name) else { continue };
            match alias {
                Some(a) => binds.push((a.to_string(), name.clone())),
                None => {
                    let top = name.split('.').next().unwrap_or("").to_string();
                    binds.push((top.clone(), top));
                    // `import a.b` also makes `a.b` reachable as written.
                    if name.contains('.') {
                        binds.push((name.clone(), name.clone()));
                    }
                }
            }
            paths.push(name);
        }
        return Some((paths, binds));
    }
    let rest = s.strip_prefix("from").filter(|r| r.starts_with(char::is_whitespace))?;
    let (module, names) = rest.split_once(" import")?;
    let module = module.trim();
    if module.starts_with('.') || module == "__future__" {
        return Some((vec![], vec![]));
    }
    let module = dotted(module)?;
    let names = names.trim().trim_start_matches('(').trim_end_matches(')');
    let (mut paths, mut binds) = (vec![], vec![]);
    for part in names.split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if part == "*" {
            paths.push(format!("{module}.*"));
            continue;
        }
        let (name, alias) = match part.split_once(" as ") {
            Some((n, a)) => (n.trim(), a.trim()),
            None => (part, part),
        };
        let Some(name) = dotted(name) else { continue };
        let full = format!("{module}.{name}");
        binds.push((alias.split_whitespace().next().unwrap_or(alias).to_string(), full.clone()));
        paths.push(full);
    }
    if paths.is_empty() {
        paths.push(module);
    }
    Some((paths, binds))
}

pub fn imports(lls: &[LLine]) -> Vec<Import> {
    let mut out = vec![];
    for (i, l) in lls.iter().enumerate() {
        for (pos, st) in statements(l) {
            if let Some((paths, bindings)) = parse_import(st) {
                if !paths.is_empty() {
                    let lead = st.len() - st.trim_start().len();
                    out.push(Import { ll: i, pos: pos + lead, paths, bindings });
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Guards
// ---------------------------------------------------------------------------------------------

/// What a guard needs to catch for the finding to be a fallback.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Use {
    Import,
    Attribute,
}

/// For every logical line, the indices of its enclosing compound-statement headers (outermost first).
fn ancestors(lls: &[LLine]) -> Vec<Vec<usize>> {
    let mut stack: Vec<usize> = vec![];
    let mut out = Vec::with_capacity(lls.len());
    for (i, l) in lls.iter().enumerate() {
        while let Some(&top) = stack.last() {
            if lls[top].indent >= l.indent {
                stack.pop();
            } else {
                break;
            }
        }
        out.push(stack.clone());
        if let Some(c) = header_colon(&l.text) {
            if l.text[c + 1..].trim().is_empty() {
                stack.push(i);
            }
        }
    }
    out
}

/// The header's keyword and its condition / clause text (between the keyword and the colon).
fn header_parts(l: &LLine) -> Option<(&'static str, &str)> {
    let c = header_colon(&l.text)?;
    let h = l.text[..c].trim_start();
    let kw = COMPOUND.iter().find(|k| starts_kw(h, k))?;
    Some((kw, h[kw.len()..].trim()))
}

/// Split `s` on a top-level keyword operator (" or " / " and ").
fn split_top<'a>(s: &'a str, op: &str) -> Vec<&'a str> {
    let mut out = vec![];
    let (mut depth, mut start) = (0i32, 0);
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth -= 1,
            _ if depth == 0 && s[i..].starts_with(op) => {
                out.push(&s[start..i]);
                i += op.len();
                start = i;
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    out.push(&s[start..]);
    out
}

fn cmp_op(op: &str, o: std::cmp::Ordering) -> Option<bool> {
    use std::cmp::Ordering::*;
    Some(match op {
        "<" => o == Less,
        "<=" => o != Greater,
        ">" => o == Greater,
        ">=" => o != Less,
        "==" => o == Equal,
        "!=" => o != Equal,
        _ => return None,
    })
}

fn flip(op: &str) -> &str {
    match op {
        "<" => ">",
        "<=" => ">=",
        ">" => "<",
        ">=" => "<=",
        o => o,
    }
}

/// Python tuple comparison: equal prefix, then the longer tuple is greater.
fn tuple_cmp(a: &[u64], b: &[u64]) -> std::cmp::Ordering {
    for (x, y) in a.iter().zip(b) {
        if x != y {
            return x.cmp(y);
        }
    }
    a.len().cmp(&b.len())
}

/// Three-valued condition result: Some(true/false) when it depends only on the Python version
/// and is decided for `target`; None when unknown. `special` is set when the condition involves
/// the Python version, a feature check (`hasattr`) or TYPE_CHECKING.
struct Cond {
    value: Option<bool>,
    special: bool,
}

fn atom(a: &str, target: (u32, u32)) -> Cond {
    let a = a.trim();
    let mut s = a;
    let mut neg = false;
    while let Some(r) = s.strip_prefix("not ").or_else(|| s.strip_prefix("not(")) {
        neg = !neg;
        s = r.trim();
        if a.contains("not(") {
            s = s.trim_end_matches(')');
        }
    }
    while s.starts_with('(') && s.ends_with(')') && split_top(&s[1..s.len() - 1], " or ").len() == 1 && split_top(&s[1..s.len() - 1], " and ").len() == 1 {
        s = s[1..s.len() - 1].trim();
    }
    if split_top(s, " or ").len() > 1 || split_top(s, " and ").len() > 1 {
        let c = cond(s, target);
        return Cond { value: c.value.map(|v| v != neg), special: c.special };
    }
    let v = version_atom(s, target);
    if let Some(v) = v {
        return Cond { value: v.map(|x| x != neg), special: true };
    }
    // `if __name__ == "__main__":` runs only when the file is executed as a script, never on import
    // (string contents are blanked, so the comparison reads `__name__ == '        '`).
    if s.starts_with("__name__") && s.contains("==") {
        return Cond { value: Some(neg), special: true };
    }
    let special = s.contains("hasattr(") || s.contains("TYPE_CHECKING");
    let value = if s.ends_with("TYPE_CHECKING") && !s.contains("hasattr(") { Some(neg) } else { None };
    Cond { value, special }
}

/// Some(Some(bool)) for a decided version check, Some(None) for an undecided one, None when the
/// atom is not about the Python version.
fn version_atom(s: &str, target: (u32, u32)) -> Option<Option<bool>> {
    use std::sync::OnceLock;
    static TUPLE: OnceLock<regex::Regex> = OnceLock::new();
    static TUPLE_REV: OnceLock<regex::Regex> = OnceLock::new();
    static PART: OnceLock<regex::Regex> = OnceLock::new();
    static FLAG: OnceLock<regex::Regex> = OnceLock::new();
    static FLAG_MINOR: OnceLock<regex::Regex> = OnceLock::new();
    let tuple = TUPLE.get_or_init(|| regex::Regex::new(r"^(?:sys\.)?version_info(\[\s*:\s*(\d)\s*\])?\s*(<=|>=|==|!=|<|>)\s*\(\s*(\d+)\s*(?:,\s*(\d+)\s*)?(?:,[^)]*)?\)$").unwrap());
    let tuple_rev = TUPLE_REV.get_or_init(|| regex::Regex::new(r"^\(\s*(\d+)\s*(?:,\s*(\d+)\s*)?(?:,[^)]*)?\)\s*(<=|>=|==|!=|<|>)\s*(?:sys\.)?version_info(\[\s*:\s*(\d)\s*\])?$").unwrap());
    let part = PART.get_or_init(|| regex::Regex::new(r"^(?:sys\.)?version_info(?:\.(major|minor)|\[\s*([01])\s*\])\s*(<=|>=|==|!=|<|>)\s*(\d+)$").unwrap());
    let flag = FLAG.get_or_init(|| regex::Regex::new(r"^(?:[A-Za-z_][\w]*\.)?_?(?:IS_)?PY(?:THON)?_?([23])K?$").unwrap());
    let flag_minor = FLAG_MINOR.get_or_init(|| regex::Regex::new(r"^(?:[A-Za-z_][\w]*\.)?_?(?:IS_)?PY(?:THON)?_?3_?(\d{1,2})(?:_?PLUS|_?OR_(?:LATER|NEWER|ABOVE))?$").unwrap());
    let full = [target.0 as u64, target.1 as u64, 0, 0, 0]; // (major, minor, micro, releaselevel, serial)
    let s = s.trim();
    if let Some(c) = tuple.captures(s) {
        // `version_info[:2]` compares only (major, minor); the full tuple has 5 parts.
        let take = c.get(2).map(|m| m.as_str().parse::<usize>().unwrap_or(5)).unwrap_or(5);
        let lhs: Vec<u64> = full[..take.min(5)].to_vec();
        let mut rhs = vec![c[4].parse().unwrap_or(0)];
        if let Some(m) = c.get(5) {
            rhs.push(m.as_str().parse().unwrap_or(0));
        }
        // version_info has a release-level string at index 3; final releases compare greater
        // than any (3, x, 0) prefix, which the longer tuple already models.
        return Some(cmp_op(&c[3], tuple_cmp(&lhs, &rhs)));
    }
    if let Some(c) = tuple_rev.captures(s) {
        let take = c.get(5).map(|m| m.as_str().parse::<usize>().unwrap_or(5)).unwrap_or(5);
        let lhs: Vec<u64> = full[..take.min(5)].to_vec();
        let mut rhs = vec![c[1].parse().unwrap_or(0)];
        if let Some(m) = c.get(2) {
            rhs.push(m.as_str().parse().unwrap_or(0));
        }
        return Some(cmp_op(flip(&c[3]), tuple_cmp(&lhs, &rhs)));
    }
    if let Some(c) = part.captures(s) {
        let is_major = c.get(1).map_or(false, |m| m.as_str() == "major") || c.get(2).map_or(false, |m| m.as_str() == "0");
        let have = if is_major { target.0 } else { target.1 } as u64;
        return Some(cmp_op(&c[3], have.cmp(&c[4].parse().unwrap_or(0))));
    }
    if let Some(c) = flag.captures(s) {
        return Some(Some(c[1].parse::<u32>().unwrap_or(0) == target.0));
    }
    if let Some(c) = flag_minor.captures(s) {
        return Some(Some(target.1 >= c[1].parse::<u32>().unwrap_or(99)));
    }
    if s.contains("version_info") || s.contains("sys.version") || s.contains("hexversion") || s.contains("python_version") {
        return Some(None);
    }
    None
}

fn cond(s: &str, target: (u32, u32)) -> Cond {
    let ors = split_top(s, " or ");
    if ors.len() > 1 {
        let parts: Vec<Cond> = ors.iter().map(|p| cond(p, target)).collect();
        let special = parts.iter().any(|p| p.special);
        let value = if parts.iter().any(|p| p.value == Some(true)) {
            Some(true)
        } else if parts.iter().all(|p| p.value == Some(false)) {
            Some(false)
        } else {
            None
        };
        return Cond { value, special };
    }
    let ands = split_top(s, " and ");
    if ands.len() > 1 {
        let parts: Vec<Cond> = ands.iter().map(|p| atom(p, target)).collect();
        let special = parts.iter().any(|p| p.special);
        let value = if parts.iter().any(|p| p.value == Some(false)) {
            Some(false)
        } else if parts.iter().all(|p| p.value == Some(true)) {
            Some(true)
        } else {
            None
        };
        return Cond { value, special };
    }
    atom(s, target)
}

const IMPORT_CATCH: &[&str] = &["ImportError", "ModuleNotFoundError", "Exception", "BaseException"];
const ATTR_CATCH: &[&str] = &["AttributeError", "ImportError", "NameError", "Exception", "BaseException"];

fn catches(clause: &str, u: Use) -> bool {
    let clause = clause.trim().trim_start_matches('*').trim();
    if clause.is_empty() {
        return true; // bare except
    }
    let names = clause.split(" as ").next().unwrap_or("");
    let list = if u == Use::Import { IMPORT_CATCH } else { ATTR_CATCH };
    names.split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.')).any(|n| list.contains(&n.rsplit('.').next().unwrap_or(n)))
}

/// Why a finding at logical line `i` (byte `pos`) only runs on older Python, or None.
pub struct Guards<'a> {
    lls: &'a [LLine],
    anc: Vec<Vec<usize>>,
}

impl<'a> Guards<'a> {
    pub fn new(lls: &'a [LLine]) -> Self {
        Guards { lls, anc: ancestors(lls) }
    }

    /// Clauses (except / else / finally) of the `try:` header at `t`: (index, keyword, text).
    fn clauses_of_try(&self, t: usize) -> Vec<(usize, &'static str, &'a str)> {
        let ind = self.lls[t].indent;
        let mut out = vec![];
        for j in t + 1..self.lls.len() {
            let l = &self.lls[j];
            if l.indent < ind {
                break;
            }
            if l.indent > ind {
                continue;
            }
            match header_parts(l) {
                Some((k @ ("except" | "else" | "finally"), rest)) => out.push((j, k, rest)),
                _ => break,
            }
        }
        out
    }

    /// The `try:` a clause at `c` belongs to.
    fn try_of_clause(&self, c: usize) -> Option<usize> {
        let ind = self.lls[c].indent;
        for j in (0..c).rev() {
            let l = &self.lls[j];
            if l.indent < ind {
                return None;
            }
            if l.indent == ind {
                match header_parts(l) {
                    Some(("try", _)) => return Some(j),
                    Some(("except" | "else" | "finally", _)) => continue,
                    _ => return None,
                }
            }
        }
        None
    }

    /// The first statement of the body under header `h` re-raises: not a fallback.
    fn body_raises(&self, h: usize) -> bool {
        let rest = header_colon(&self.lls[h].text).map(|c| self.lls[h].text[c + 1..].trim().to_string()).unwrap_or_default();
        if !rest.is_empty() {
            return starts_kw(&rest, "raise");
        }
        self.lls.get(h + 1).map_or(false, |n| n.indent > self.lls[h].indent && starts_kw(n.head(), "raise"))
    }

    /// The if/elif/else chain ending at header `h`: indices of the earlier branches.
    fn chain_before(&self, h: usize) -> Vec<usize> {
        let ind = self.lls[h].indent;
        let mut prev = vec![];
        let mut j = h;
        loop {
            match header_parts(&self.lls[j]) {
                Some(("if", _)) => break,
                Some(("elif" | "else", _)) => {}
                _ => return vec![],
            }
            let mut k = j;
            let found = loop {
                if k == 0 {
                    break None;
                }
                k -= 1;
                let l = &self.lls[k];
                if l.indent < ind {
                    break None;
                }
                if l.indent == ind {
                    break Some(k);
                }
            };
            let Some(k) = found else { return vec![] };
            match header_parts(&self.lls[k]) {
                Some(("if" | "elif", _)) => {
                    prev.push(k);
                    j = k;
                }
                _ => return vec![],
            }
        }
        prev
    }

    /// Whether the branch under header `h` runs on `target`, as a condition result.
    fn branch(&self, h: usize, target: (u32, u32)) -> Cond {
        let Some((kw, text)) = header_parts(&self.lls[h]) else { return Cond { value: None, special: false } };
        let own = match kw {
            "if" | "elif" => cond(text, target),
            _ => Cond { value: Some(true), special: false },
        };
        let mut value = own.value;
        let mut special = own.special;
        for p in self.chain_before(h) {
            let (_, t) = header_parts(&self.lls[p]).unwrap_or(("", ""));
            let c = cond(t, target);
            special |= c.special;
            let not_c = c.value.map(|v| !v);
            value = match (value, not_c) {
                (Some(false), _) | (_, Some(false)) => Some(false),
                (Some(true), Some(true)) => Some(true),
                _ => None,
            };
        }
        Cond { value, special }
    }

    /// A guard description when the code at logical line `i`, byte `pos`, is skipped on `target`.
    pub fn guard(&self, i: usize, pos: usize, u: Use, target: (u32, u32)) -> Option<&'static str> {
        let l = &self.lls[i];
        // Same line: a conditional expression or a one-line compound statement.
        let before = &l.text[..pos.min(l.text.len())];
        let after = &l.text[pos.min(l.text.len())..];
        if header_colon(&l.text).map_or(false, |c| c < pos) {
            if let Some((kw @ ("if" | "elif" | "else"), _)) = header_parts(l) {
                let _ = kw;
                if let Some(g) = self.branch_guard(i, target) {
                    return Some(g);
                }
            }
        }
        if (after.contains(" if ") && after.contains(" else ")) || (before.contains(" if ") && before.contains(" else ")) {
            if version_atom_in(&l.text) {
                return Some(GUARD_VERSION);
            }
        }
        for &h in self.anc[i].iter().rev() {
            match header_parts(&self.lls[h]) {
                Some(("try", _)) => {
                    let cl = self.clauses_of_try(h);
                    if cl.iter().any(|(j, k, t)| *k == "except" && catches(t, u) && !self.body_raises(*j)) {
                        return Some(GUARD_TRY);
                    }
                }
                Some(("except", t)) => {
                    if self.try_of_clause(h).is_some() && catches(t, Use::Import) {
                        return Some(GUARD_FALLBACK);
                    }
                }
                Some(("if" | "elif" | "else", _)) => {
                    if let Some(g) = self.branch_guard(h, target) {
                        return Some(g);
                    }
                }
                _ => {}
            }
        }
        None
    }

    fn branch_guard(&self, h: usize, target: (u32, u32)) -> Option<&'static str> {
        let b = self.branch(h, target);
        let text = header_parts(&self.lls[h]).map(|x| x.1).unwrap_or("");
        let chain_text: String = self.chain_before(h).iter().filter_map(|&p| header_parts(&self.lls[p]).map(|x| x.1.to_string())).collect::<Vec<_>>().join(" ");
        let all = format!("{text} {chain_text}");
        match b.value {
            Some(false) if all.contains("__name__") && !version_atom_in(&all) => Some(GUARD_MAIN),
            Some(false) if all.contains("TYPE_CHECKING") && !version_atom_in(&all) => Some(GUARD_TYPING),
            Some(false) => Some(if all.contains("hasattr(") && !version_atom_in(&all) { GUARD_FEATURE } else { GUARD_VERSION }),
            None if b.special => Some(if all.contains("hasattr(") && !version_atom_in(&all) { GUARD_FEATURE } else { GUARD_VERSION }),
            _ => None,
        }
    }
}

fn version_atom_in(s: &str) -> bool {
    s.contains("version_info") || s.contains("sys.version") || s.contains("hexversion") || regex_flag_in(s)
}

fn regex_flag_in(s: &str) -> bool {
    use std::sync::OnceLock;
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"\b_?(?:IS_)?PY(?:THON)?_?[23](?:K|_?\d{1,2})?\b").unwrap()).is_match(s)
}

pub const GUARD_TRY: &str = "Guarded (inside try/except that handles the failure, so newer Python takes the other path)";
pub const GUARD_FALLBACK: &str = "Guarded (fallback in an except block, only runs when the first import fails, e.g. on older Python)";
pub const GUARD_VERSION: &str = "Guarded (only runs on older Python, selected by a Python version check)";
pub const GUARD_FEATURE: &str = "Guarded (only runs when the old feature is available, checked with hasattr)";
pub const GUARD_MAIN: &str = "Not run on import (inside `if __name__ == \"__main__\":`, only when the file is run as a script)";
pub const GUARD_TYPING: &str = "Not run (inside `if TYPE_CHECKING:`, read only by type checkers)";

// ---------------------------------------------------------------------------------------------
// Files: which ones can run when the package is used
// ---------------------------------------------------------------------------------------------

/// Why a Python file (path relative to the package root) never runs when the package is
/// imported, or None if it may run.
pub fn non_runtime_reason(rel: &str) -> Option<&'static str> {
    let segs: Vec<&str> = rel.split('/').collect();
    let (dirs, fname) = segs.split_at(segs.len().saturating_sub(1));
    let fname = fname.first().copied().unwrap_or("");
    if dirs.iter().any(|d| matches!(*d, "test" | "tests" | "Test" | "Tests" | "unittests" | "unit_tests")) || fname.starts_with("test_") || fname.ends_with("_test.py") || fname == "tests.py" || fname == "conftest.py" {
        return Some("test suite");
    }
    // A top-level `testing/` folder is a test suite (pytest layout); `pkg/testing/` is runtime code.
    if dirs.first() == Some(&"testing") {
        return Some("test suite");
    }
    if dirs.iter().any(|d| matches!(*d, "docs" | "doc" | "examples" | "example" | "demo" | "demos" | "benchmarks" | "benchmark" | "bench" | ".github" | "ci")) {
        return Some("docs, examples or benchmarks");
    }
    // Build-time files: they run under pip's isolated build environment, never on import.
    if dirs.is_empty() && matches!(fname, "setup.py" | "noxfile.py" | "fabfile.py" | "tasks.py" | "dodo.py" | "pavement.py" | "ez_setup.py" | "bootstrap.py" | "build.py" | "hatch_build.py" | "build_backend.py") {
        return Some("build-time script");
    }
    if dirs.is_empty() && fname.starts_with("setup") && fname.ends_with(".py") {
        return Some("build-time script"); // setup_base.py, setup_build.py
    }
    if dirs.iter().any(|d| matches!(*d, "py2" | "_py2" | "python2")) || fname.ends_with("_py2.py") || fname == "py2.py" {
        return Some("Python 2 only file");
    }
    None
}

/// Python files under `root` that can run when the package is used, sorted.
pub fn runtime_files(root: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    for e in walkdir::WalkDir::new(root).sort_by_file_name().into_iter().filter_map(|e| e.ok()).filter(|e| e.file_type().is_file()) {
        let p = e.path();
        if p.extension().map_or(true, |x| x != "py") {
            continue;
        }
        if e.metadata().map_or(true, |m| m.len() > MAX_PY_FILE_BYTES) {
            continue;
        }
        let rel = rel(root, p);
        if non_runtime_reason(&rel).is_none() {
            out.push(p.to_path_buf());
        }
    }
    out
}

fn rel(root: &Path, p: &Path) -> String {
    p.strip_prefix(root).unwrap_or(p).to_string_lossy().replace('\\', "/")
}

/// Directory names that hold copies of other projects inside a package.
const VENDOR_DIRS: &[&str] = &["_vendor", "vendor", "_vendored", "vendored", "extern", "_extern", "third_party", "_third_party", "thirdparty"];

/// Libraries copied into the package (`pip/_vendor/rich/`, `setuptools/_vendor/packaging/`),
/// with the version from `__version__` when present.
pub fn vendored_components(root: &Path) -> Vec<Component> {
    let ver_re = regex::Regex::new(r#"(?m)^__version__\s*(?::\s*\w+\s*)?=\s*['"]([0-9][0-9A-Za-z.+\-]*)['"]"#).unwrap();
    let mut out: BTreeMap<String, Component> = BTreeMap::new();
    for e in walkdir::WalkDir::new(root).sort_by_file_name().into_iter().filter_map(|e| e.ok()) {
        let r = rel(root, e.path());
        let segs: Vec<&str> = r.split('/').collect();
        let Some(v) = segs.iter().position(|s| VENDOR_DIRS.contains(s)) else { continue };
        let Some(name) = segs.get(v + 1) else { continue };
        if name.starts_with('_') || name.starts_with('.') || name.ends_with(".txt") || name.ends_with(".pyi") || name.ends_with(".typed") {
            continue;
        }
        let is_mod = e.file_type().is_file() && name.ends_with(".py") && segs.len() == v + 2;
        let is_pkg = e.file_type().is_dir() && segs.len() == v + 2 && e.path().join("__init__.py").is_file();
        if !(is_mod || is_pkg) || name.ends_with(".dist-info") {
            continue;
        }
        let path = segs[..v + 2].join("/");
        let init = if is_pkg { e.path().join("__init__.py") } else { e.path().to_path_buf() };
        let version = std::fs::read(&init).ok().and_then(|b| {
            let t = String::from_utf8_lossy(&b[..b.len().min(64 * 1024)]).to_string();
            ver_re.captures(&t).map(|c| c[1].to_string())
        });
        let cname = name.trim_end_matches(".py").to_string();
        out.entry(path.clone()).or_insert(Component { name: cname, version, kind: "python".into(), path, detection: "vendored-dir".into(), known_vulnerabilities: 0 });
    }
    out.into_values().collect()
}

/// Top-level module names the package itself provides (so `import cgi` inside the legacy-cgi
/// package is its own module, not the removed one).
fn own_top_modules(root: &Path) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for base in [root.to_path_buf(), root.join("src")] {
        let Ok(rd) = std::fs::read_dir(&base) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_string();
            if p.is_file() && name.ends_with(".py") {
                out.insert(name.trim_end_matches(".py").to_string());
            } else if p.is_dir() && p.join("__init__.py").is_file() {
                out.insert(name);
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// Matching
// ---------------------------------------------------------------------------------------------

/// A rule hit before target-specific severity: logical line, byte offset, use kind.
#[derive(Debug, Clone)]
pub struct Hit {
    pub rule: usize,
    pub ll: usize,
    pub pos: usize,
    pub line: u32,
    pub kind: Use,
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Every occurrence of `needle` in `hay` that is a whole dotted name (not part of a longer one).
fn find_names(hay: &str, needle: &str) -> Vec<usize> {
    let mut out = vec![];
    let hb = hay.as_bytes();
    let mut from = 0;
    while let Some(i) = hay[from..].find(needle) {
        let at = from + i;
        let end = at + needle.len();
        let before_ok = at == 0 || !(is_ident_byte(hb[at - 1]) || hb[at - 1] == b'.');
        let after_ok = end >= hb.len() || !is_ident_byte(hb[end]);
        if before_ok && after_ok {
            out.push(at);
        }
        from = at + 1;
    }
    out
}

/// Text-only matching of every rule against one file's logical lines.
pub fn match_rules(rules: &[Rule], lls: &[LLine], own: &BTreeSet<String>) -> Vec<Hit> {
    let imps = imports(lls);
    let mut hits = vec![];
    let import_lines: BTreeSet<usize> = imps.iter().map(|i| i.ll).collect();
    let has_import = |m: &str| imps.iter().any(|i| i.paths.iter().any(|p| p == m || p.starts_with(&format!("{m}."))));
    for (ri, r) in rules.iter().enumerate() {
        if let Some(path) = &r.path {
            if own.contains(path.split('.').next().unwrap_or("")) {
                continue;
            }
            let prefix = format!("{path}.");
            // 1. The import statement itself names the removed module or attribute.
            for im in &imps {
                if im.paths.iter().any(|p| p == path || p.starts_with(&prefix)) {
                    hits.push(Hit { rule: ri, ll: im.ll, pos: im.pos, line: lls[im.ll].line_at(im.pos), kind: Use::Import });
                }
            }
            // 2. Use through a bound name: `import configparser` + `configparser.SafeConfigParser`.
            let mut needles = BTreeSet::new();
            for im in &imps {
                for (alias, bound) in &im.bindings {
                    if path.starts_with(&format!("{bound}.")) {
                        needles.insert(format!("{alias}{}", &path[bound.len()..]));
                    }
                }
            }
            for n in &needles {
                for (li, l) in lls.iter().enumerate() {
                    if import_lines.contains(&li) && l.head().starts_with("from ") {
                        continue;
                    }
                    for at in find_names(&l.text, n) {
                        hits.push(Hit { rule: ri, ll: li, pos: at, line: l.line_at(at), kind: Use::Attribute });
                    }
                }
            }
        } else if let Some(m) = &r.method {
            if r.requires_import.as_deref().map_or(false, |req| !has_import(req)) {
                continue;
            }
            let recv = r.receiver.clone().unwrap_or_else(|| "self".into());
            for (li, l) in lls.iter().enumerate() {
                let hb = l.text.as_bytes();
                let ats: Vec<usize> = l.text.match_indices(m.as_str()).map(|(i, _)| i).filter(|&i| {
                    let e = i + m.len();
                    i > 0 && !is_ident_byte(hb[i - 1]) && (e >= hb.len() || !is_ident_byte(hb[e]))
                }).collect();
                for at in ats {
                    let t = &l.text;
                    let before = t[..at].trim_end();
                    if !before.ends_with('.') {
                        continue;
                    }
                    let recv_ok = recv.is_empty() || {
                        let b = before[..before.len() - 1].trim_end();
                        b.ends_with(&recv) && b[..b.len() - recv.len()].bytes().last().map_or(true, |c| !(is_ident_byte(c) || c == b'.'))
                    };
                    let call = t[at + m.len()..].trim_start().starts_with('(');
                    // A definition `def assertEquals(` is not a use.
                    if recv_ok && call {
                        hits.push(Hit { rule: ri, ll: li, pos: at, line: l.line_at(at), kind: Use::Attribute });
                    }
                }
            }
        }
    }
    // One hit per rule and physical line.
    let mut seen = BTreeSet::new();
    hits.retain(|h| seen.insert((h.rule, h.line)));
    hits
}

/// The finding for one hit on `target`, or None when the rule does not apply yet.
pub fn finding_for(r: &Rule, target: (u32, u32), file: &str, line: u32, analyzer: &str) -> Option<Finding> {
    let since = parse_pyver(&r.since)?;
    let repl = r.replacement.as_deref().map(|x| format!(" Use {x} instead.")).unwrap_or_default();
    let (severity, message, confidence) = if target >= since {
        (r.severity.clone(), format!("{}{repl}", r.message), r.confidence.clone())
    } else if let Some(d) = r.deprecated_since.as_deref().and_then(parse_pyver).filter(|d| target >= *d) {
        let what = r.path.clone().unwrap_or_else(|| format!("{}()", r.method.clone().unwrap_or_default()));
        (
            "warning".into(),
            format!("{what} is deprecated since Python {}.{} and removed in Python {}.{repl}", d.0, d.1, r.since),
            r.confidence.clone(),
        )
    } else {
        return None;
    };
    Some(Finding { rule_id: r.id.clone(), severity, confidence, message, file: file.into(), line, component: None, analyzer: analyzer.into() })
}

// ---------------------------------------------------------------------------------------------
// The analyzer
// ---------------------------------------------------------------------------------------------

pub struct PythonStdlib {
    pub rules: Vec<Rule>,
    pub meta: PyMeta,
    /// Normalised name of the scanned project: a project listed in a rule's `provided_by`
    /// (setuptools for distutils, legacy-cgi for cgi) is the replacement itself.
    pub package: String,
}

pub const ANALYZER_ID: &str = "python:stdlib-rules";

impl PythonStdlib {
    pub fn new(rules_dir: &Path, meta: PyMeta, package: &str) -> Result<Self> {
        Ok(Self { rules: load_rules(rules_dir)?, meta, package: normalize_name(package) })
    }

    /// Analyze source text of one file (path relative to the root) for `target`.
    pub fn analyze_text(&self, rel: &str, src: &str, target: (u32, u32), own: &BTreeSet<String>) -> Vec<Finding> {
        let lines = clean_source(src);
        let lls = logical_lines(&lines);
        let hits = match_rules(&self.rules, &lls, own);
        if hits.is_empty() {
            return vec![];
        }
        let guards = Guards::new(&lls);
        let mut out = vec![];
        for h in hits {
            let r = &self.rules[h.rule];
            if r.provided_by.iter().any(|d| normalize_name(d) == self.package) {
                continue;
            }
            let Some(mut f) = finding_for(r, target, rel, h.line, ANALYZER_ID) else { continue };
            if let Some(dep) = r.provided_by.iter().find(|d| self.meta.requires_dist.contains(&normalize_name(d))) {
                f.severity = "info".into();
                f.confidence = "medium".into();
                f.message = format!("Provided by the declared dependency {dep}, so it still imports on newer Python: {}", f.message);
            } else if let Some(g) = guards.guard(h.ll, h.pos, h.kind, target) {
                f.severity = "info".into();
                f.confidence = "low".into();
                f.message = format!("{g}: {}", f.message);
            }
            out.push(f);
        }
        out
    }
}

impl Analyzer for PythonStdlib {
    fn id(&self) -> &'static str {
        ANALYZER_ID
    }

    fn version(&self) -> String {
        format!("{} rules={}", env!("CARGO_PKG_VERSION"), self.rules.len())
    }

    fn analyze(&self, root: &Path, target: &str) -> Result<Vec<Finding>> {
        let Some(t) = parse_pyver(target) else { bail!("Python target must look like 3.13, got {target}") };
        let own = own_top_modules(root);
        let mut out = vec![];
        for p in runtime_files(root) {
            let Ok(bytes) = std::fs::read(&p) else { continue };
            let src = String::from_utf8_lossy(&bytes);
            out.extend(self.analyze_text(&rel(root, &p), &src, t, &own));
        }
        // Declared metadata: an upper bound that excludes the target means pip will not install
        // this version there (it falls back to an older release or fails).
        if let Some(spec) = &self.meta.requires_python {
            if excludes_as_upper_bound(spec, t) {
                let (file, line) = self.meta.requires_python_at.clone().unwrap_or(("METADATA".into(), 0));
                out.push(Finding {
                    rule_id: "python.metadata.requires-python".into(),
                    severity: "error".into(),
                    confidence: "high".into(),
                    message: format!("Requires-Python is \"{spec}\", which excludes Python {target}: pip will not install this version there."),
                    file,
                    line,
                    component: None,
                    analyzer: ANALYZER_ID.into(),
                });
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn analyzer() -> PythonStdlib {
        PythonStdlib::new(&Path::new(env!("CARGO_MANIFEST_DIR")).join("rules"), PyMeta::default(), "fixture").unwrap()
    }

    fn scan(src: &str, target: &str) -> Vec<Finding> {
        analyzer().analyze_text("pkg/mod.py", src, parse_pyver(target).unwrap(), &BTreeSet::new())
    }

    fn sev(fs: &[Finding], rule: &str) -> Vec<(String, u32)> {
        fs.iter().filter(|f| f.rule_id == rule).map(|f| (f.severity.clone(), f.line)).collect()
    }

    #[test]
    fn rules_file_loads_and_is_consistent() {
        let a = analyzer();
        assert!(a.rules.len() >= 100);
        let ids: BTreeSet<_> = a.rules.iter().map(|r| r.id.clone()).collect();
        assert_eq!(ids.len(), a.rules.len(), "rule ids are unique");
        for m in ["cgi", "cgitb", "imghdr", "telnetlib", "crypt", "nntplib", "pipes", "sndhdr", "spwd", "sunau", "uu", "xdrlib", "aifc", "audioop", "chunk", "mailcap", "msilib", "nis", "ossaudiodev", "lib2to3"] {
            let r = a.rules.iter().find(|r| r.path.as_deref() == Some(m)).unwrap_or_else(|| panic!("{m}"));
            assert_eq!((r.severity.as_str(), r.since.as_str()), ("error", "3.13"), "{m}");
        }
        for m in ["distutils", "asynchat", "asyncore", "imp"] {
            let r = a.rules.iter().find(|r| r.path.as_deref() == Some(m)).unwrap();
            assert_eq!(r.since, "3.12", "{m}");
        }
        for r in &a.rules {
            if let Some(d) = &r.deprecated_since {
                assert!(parse_pyver(d) < parse_pyver(&r.since), "{}", r.id);
            }
        }
    }

    #[test]
    fn removed_modules_by_target() {
        let src = "import os\nimport cgi\nfrom telnetlib import Telnet\nimport imp\nfrom distutils.version import LooseVersion\n";
        let fs = scan(src, "3.12");
        assert_eq!(sev(&fs, "python.removed.cgi"), [("warning".into(), 2)], "deprecated before removal");
        assert_eq!(sev(&fs, "python.removed.imp"), [("error".into(), 4)]);
        assert_eq!(sev(&fs, "python.removed.distutils"), [("error".into(), 5)]);
        let fs = scan(src, "3.13");
        assert_eq!(sev(&fs, "python.removed.cgi"), [("error".into(), 2)]);
        assert_eq!(sev(&fs, "python.removed.telnetlib"), [("error".into(), 3)]);
        assert!(scan("import cgi\n", "3.10").is_empty(), "nothing before deprecation");
        // Look-alikes are not matches.
        assert!(scan("import cgix\nimport mycgi\nfrom .cgi import x\nfrom . import imp\nimport impala\n", "3.14").is_empty());
    }

    #[test]
    fn comments_and_strings_never_match() {
        let src = "# import cgi\nx = 'import imp'\n\"\"\"\nimport telnetlib\n\"\"\"\ny = f\"{1}\" # from distutils import core\n";
        assert!(scan(src, "3.14").is_empty());
    }

    #[test]
    fn removed_apis_through_aliases() {
        let src = "import configparser as cp\nimport inspect\nfrom collections import Mapping, OrderedDict\nimport collections\n\nP = cp.SafeConfigParser()\nspec = inspect.getargspec(f)\nok = collections.abc.Mapping\nbad = collections.MutableMapping\n";
        let fs = scan(src, "3.12");
        assert_eq!(sev(&fs, "python.removed.configparser.SafeConfigParser"), [("error".into(), 6)]);
        assert_eq!(sev(&fs, "python.removed.inspect.getargspec"), [("error".into(), 7)]);
        assert_eq!(sev(&fs, "python.removed.collections.Mapping"), [("error".into(), 3)]);
        assert_eq!(sev(&fs, "python.removed.collections.MutableMapping"), [("error".into(), 9)]);
        assert_eq!(fs.len(), 4, "{fs:?}");
        // An unrelated object with the same attribute name is not matched.
        assert!(scan("parser.SafeConfigParser()\nx.getargspec(f)\n", "3.13").is_empty());
    }

    #[test]
    fn deprecations_are_warnings() {
        let src = "from datetime import datetime\nimport datetime as dt\nnow = datetime.utcnow()\nthen = dt.datetime.utcfromtimestamp(0)\n";
        let fs = scan(src, "3.13");
        assert_eq!(sev(&fs, "python.deprecated.datetime.datetime.utcnow"), [("warning".into(), 3)]);
        assert_eq!(sev(&fs, "python.deprecated.datetime.datetime.utcfromtimestamp"), [("warning".into(), 4)]);
        assert!(scan(src, "3.11").is_empty());
        // ast.Str: warning on 3.12/3.13, error on 3.14.
        let a = "import ast\nif isinstance(n, ast.Str):\n    pass\n";
        assert_eq!(sev(&scan(a, "3.13"), "python.removed.ast.Str"), [("warning".into(), 2)]);
        assert_eq!(sev(&scan(a, "3.14"), "python.removed.ast.Str"), [("error".into(), 2)]);
    }

    #[test]
    fn unittest_aliases_on_self_only() {
        let src = "import unittest\nclass T(unittest.TestCase):\n    def test(self):\n        self.assertEquals(1, 1)\n        self.assertEqual(1, 1)\n        np.testing.assert_(True)\n        other.assertEquals(1, 1)\n    def assertEquals(self, a, b):\n        pass\n";
        let fs = scan(src, "3.12");
        assert_eq!(sev(&fs, "python.removed.method.assertEquals"), [("error".into(), 4)]);
        assert!(sev(&fs, "python.removed.method.assert_").is_empty());
        let cp = "import configparser\nc = configparser.ConfigParser()\nc.readfp(f)\n";
        assert_eq!(sev(&scan(cp, "3.12"), "python.removed.method.readfp"), [("error".into(), 3)]);
        assert!(scan("c.readfp(f)\n", "3.12").is_empty(), "readfp needs configparser imported");
    }

    #[test]
    fn try_except_import_error_is_guarded() {
        let src = "try:\n    from collections.abc import Mapping\nexcept ImportError:\n    from collections import Mapping\n\ntry:\n    import imp\nexcept ImportError:\n    imp = None\n\ntry:\n    import asyncore\nexcept ImportError:\n    raise RuntimeError('needs asyncore')\n\ntry:\n    import distutils\nexcept KeyError:\n    pass\n";
        let fs = scan(src, "3.12");
        assert_eq!(sev(&fs, "python.removed.collections.Mapping"), [("info".into(), 4)]);
        assert_eq!(sev(&fs, "python.removed.imp"), [("info".into(), 7)]);
        assert_eq!(sev(&fs, "python.removed.asyncore"), [("error".into(), 12)], "re-raising handler is not a fallback");
        assert_eq!(sev(&fs, "python.removed.distutils"), [("error".into(), 17)], "wrong exception type is not a guard");
        assert!(fs.iter().find(|f| f.line == 4).unwrap().message.starts_with("Guarded"));
    }

    #[test]
    fn version_checks_are_guards() {
        let src = "import sys\nif sys.version_info < (3, 12):\n    import imp\nelse:\n    import importlib\n\nif sys.version_info >= (3, 8):\n    pass\nelse:\n    import imp\n\nif sys.version_info >= (3, 10):\n    import imp\n\nif PY2:\n    import imp\n\nif not PY2:\n    import imp\n\nif sys.version_info[0] == 2: import imp\nx = imp if sys.version_info < (3, 4) else None\n";
        let fs = scan(src, "3.12");
        let imp = sev(&fs, "python.removed.imp");
        assert_eq!(imp, [("info".into(), 3), ("info".into(), 10), ("error".into(), 13), ("info".into(), 16), ("error".into(), 19), ("info".into(), 21)], "{fs:?}");
        // The same check is not a guard on a target it selects: `< (3, 13)` runs on 3.12.
        let t = "import sys\nif sys.version_info < (3, 13):\n    import cgi\n";
        assert_eq!(sev(&scan(t, "3.12"), "python.removed.cgi"), [("warning".into(), 3)]);
        assert_eq!(sev(&scan(t, "3.13"), "python.removed.cgi"), [("info".into(), 3)]);
        // Undecidable version checks still count as guards (low confidence), plain conditions do not.
        let u = "import sys\nif sys.version.startswith(V):\n    import imp\nif DEBUG:\n    import imp\n";
        assert_eq!(sev(&scan(u, "3.12"), "python.removed.imp"), [("info".into(), 3), ("error".into(), 5)]);
    }

    #[test]
    fn hasattr_and_type_checking_are_guards() {
        let src = "import inspect\nfrom typing import TYPE_CHECKING\nif hasattr(inspect, 'getargspec'):\n    s = inspect.getargspec(f)\nif TYPE_CHECKING:\n    import imp\ntry:\n    s = inspect.getargspec(f)\nexcept AttributeError:\n    s = None\n";
        let fs = scan(src, "3.12");
        assert_eq!(sev(&fs, "python.removed.inspect.getargspec"), [("info".into(), 4), ("info".into(), 8)]);
        assert_eq!(sev(&fs, "python.removed.imp"), [("info".into(), 6)]);
        assert!(fs.iter().any(|f| f.message.starts_with("Not run (inside `if TYPE_CHECKING:`")));
    }

    #[test]
    fn main_block_is_not_run_on_import() {
        let src = "import re\nif __name__ == '__main__':\n    from urllib.request import FancyURLopener\nif __name__ != '__main__':\n    import imp\n";
        let fs = scan(src, "3.14");
        assert_eq!(sev(&fs, "python.removed.urllib.request.FancyURLopener"), [("info".into(), 3)]);
        assert!(fs.iter().find(|f| f.line == 3).unwrap().message.starts_with("Not run on import"));
        assert_eq!(sev(&fs, "python.removed.imp"), [("error".into(), 5)]);
    }

    #[test]
    fn nested_blocks_and_multiline_imports() {
        let src = "def f():\n    if x:\n        try:\n            from distutils.util import (\n                strtobool,\n            )\n        except ImportError:\n            pass\n    import pipes\n";
        let fs = scan(src, "3.13");
        assert_eq!(sev(&fs, "python.removed.distutils"), [("info".into(), 4)]);
        assert_eq!(sev(&fs, "python.removed.pipes"), [("error".into(), 9)]);
    }

    #[test]
    fn provided_by_dependency_and_own_module() {
        let mut meta = PyMeta::default();
        meta.requires_dist.insert("legacy-cgi".into());
        let a = PythonStdlib { rules: analyzer().rules, meta, package: "fixture".into() };
        let fs = a.analyze_text("m.py", "import cgi\nimport telnetlib\n", (3, 13), &BTreeSet::new());
        assert_eq!(sev(&fs, "python.removed.cgi"), [("info".into(), 1)]);
        assert_eq!(sev(&fs, "python.removed.telnetlib"), [("error".into(), 2)]);
        let st = PythonStdlib { package: "setuptools".into(), ..analyzer() };
        assert!(st.analyze_text("setuptools/extension.py", "import distutils.core\n", (3, 12), &BTreeSet::new()).is_empty(), "the provider itself");
        let own: BTreeSet<String> = ["imghdr".to_string()].into();
        assert!(analyzer().analyze_text("imghdr.py", "import imghdr\n", (3, 13), &own).is_empty());
    }

    #[test]
    fn requires_python_specifiers() {
        assert_eq!(spec_allows(">=3.8", &[3, 13, 0]), Some(true));
        assert_eq!(spec_allows(">=3.8,<3.13", &[3, 13, 0]), Some(false));
        assert_eq!(spec_allows("!=3.12.*,>=3.7", &[3, 12, 0]), Some(false));
        assert_eq!(spec_allows("~=3.8", &[3, 14, 0]), Some(true));
        assert_eq!(spec_allows("~=3.8.1", &[3, 14, 0]), Some(false));
        assert_eq!(spec_allows("==3.*", &[3, 14, 0]), Some(true));
        assert_eq!(spec_allows("<4", &[3, 14, 0]), Some(true));
        assert_eq!(spec_allows(">=banana", &[3, 14, 0]), None);
        assert!(excludes_as_upper_bound(">=3.7,<3.12", (3, 12)));
        assert!(!excludes_as_upper_bound(">=3.13", (3, 12)), "a newer minimum is not a break on upgrade");
        assert!(!excludes_as_upper_bound(">=3.8", (3, 14)));
        let m = parse_core_metadata("Metadata-Version: 2.1\nName: x\nRequires-Python: >=3.8, <3.12\nClassifier: Programming Language :: Python :: 3.11\nClassifier: Programming Language :: Python :: 3 :: Only\nRequires-Dist: legacy-cgi>=2.6; python_version >= \"3.13\"\nRequires-Dist: Foo_Bar[extra]\n\nRequires-Dist: body text\n", "x.dist-info/METADATA");
        assert_eq!(m.requires_python.as_deref(), Some(">=3.8, <3.12"));
        assert_eq!(m.requires_python_at, Some(("x.dist-info/METADATA".into(), 3)));
        assert_eq!(m.classifier_versions, ["3.11"]);
        assert_eq!(m.requires_dist.iter().cloned().collect::<Vec<_>>(), ["foo-bar", "legacy-cgi"]);
    }

    #[test]
    fn non_runtime_files() {
        for f in ["tests/test_x.py", "pkg/tests/util.py", "setup.py", "conftest.py", "docs/conf.py", "pkg/test_mod.py", "examples/a.py", "pkg/_py2.py"] {
            assert!(non_runtime_reason(f).is_some(), "{f}");
        }
        for f in ["testing/cffi0/snippets/x/setup.py", "demo/setup_manual.py", "setup_base.py"] {
            assert!(non_runtime_reason(f).is_some(), "{f}");
        }
        for f in ["pkg/__init__.py", "pkg/testing.py", "pkg/sub/setup.py", "numpy/testing/utils.py"] {
            assert!(non_runtime_reason(f).is_none(), "{f}");
        }
    }

    #[test]
    fn names_are_normalised() {
        assert_eq!(normalize_name("Typing_Extensions"), "typing-extensions");
        assert_eq!(normalize_name("zope.interface"), "zope-interface");
        assert_eq!(normalize_name("a--_b"), "a-b");
    }
}
