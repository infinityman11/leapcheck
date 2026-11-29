#!/usr/bin/env python3
"""PHP release facts (versions, support and end-of-life dates) for the scan and the site.

Sources, fetched at build time:
  - https://www.php.net/releases/active  (which branches have a stable release, and the latest one)
  - https://endoflife.date/api/php.json  (release, active-support and security-support dates)
Fallback order when the network fails: --previous (the copy on the live site), then --fallback (the
checked-in lists/php-versions.json). Standard library only; run with `python3 -I`.

Commands:
  fetch   --fallback F [--previous P] --out O      write merged facts to O
  targets --data O --base 8.3,8.4,8.5 [--prev 8.3,8.4]
          print the comma-separated scan targets: base + previous targets + every newer branch whose
          X.Y.0 release exists. Targets are never removed automatically.
  check-facts --data O [--guides DIR] [--site-src FILE]
          compare the dates stated in the guides and the site generator with the data; exit 1 on drift.
"""
import argparse
import datetime as dt
import json
import os
import re
import sys
import time
import urllib.request

PHP_NET = "https://www.php.net/releases/active"
EOL_DATE = "https://endoflife.date/api/php.json"
BRANCH = re.compile(r"^[0-9]+\.[0-9]+$")
STABLE = re.compile(r"^([0-9]+\.[0-9]+)\.[0-9]+$")  # no RC/alpha/beta suffix
DATE = re.compile(r"^[0-9]{4}-[0-9]{2}-[0-9]{2}$")
MAX_TARGETS = 6


def get_json(url, attempts=3):
    last = None
    for i in range(attempts):
        try:
            req = urllib.request.Request(url, headers={"User-Agent": "leapcheck-build", "Accept": "application/json"})
            with urllib.request.urlopen(req, timeout=30) as r:
                return json.loads(r.read(2_000_000).decode("utf-8"))
        except Exception as e:  # network or parse error: retry with backoff
            last = e
            time.sleep(5 * (i + 1))
    raise RuntimeError(f"{url}: {last}")


def vkey(b):
    return tuple(int(x) for x in b.split("."))


def merge(active, eol, today):
    """Merge the two sources into {branch: {...}}; only branches 7.0 and later."""
    out = {}
    for _major, branches in (active or {}).items():
        if not isinstance(branches, dict):
            continue
        for b, info in branches.items():
            v = str(info.get("version", "")) if isinstance(info, dict) else ""
            m = STABLE.match(v)
            if BRANCH.match(b) and m and m.group(1) == b:
                out.setdefault(b, {})["latest"] = v
                out[b]["stable_release"] = True
    for c in eol or []:
        b = str(c.get("cycle", ""))
        if not BRANCH.match(b):
            continue
        e = out.setdefault(b, {})
        for src, dst in (("releaseDate", "released"), ("support", "active_support_until"), ("eol", "security_support_until")):
            val = c.get(src)
            if isinstance(val, str) and DATE.match(val):
                e[dst] = val
        lat = str(c.get("latest", ""))
        m = STABLE.match(lat)
        if m and m.group(1) == b and e.get("released", "9999") <= today:
            e.setdefault("latest", lat)
            e["stable_release"] = True
    return {b: v for b, v in out.items() if vkey(b) >= (7, 0)}


def validate(doc):
    br = doc.get("branches")
    if not isinstance(br, list) or not br:
        raise ValueError("no branches")
    for b in br:
        if not BRANCH.match(b.get("branch", "")):
            raise ValueError(f"bad branch {b!r}")
        for k in ("released", "active_support_until", "security_support_until"):
            if k in b and not DATE.match(b[k]):
                raise ValueError(f"bad date in {b!r}")
    # Sanity: the data must know 8.2 to 8.4 with their security end dates.
    known = {b["branch"]: b for b in br}
    for need in ("8.2", "8.3", "8.4"):
        if "security_support_until" not in known.get(need, {}):
            raise ValueError(f"missing dates for PHP {need}")
    return doc


def load(path):
    with open(path, encoding="utf-8") as f:
        return validate(json.load(f))


def cmd_fetch(a):
    now = dt.datetime.now(dt.timezone.utc)
    today = now.date().isoformat()
    try:
        active = get_json(PHP_NET)
        eol = get_json(EOL_DATE)
        merged = merge(active, eol, today)
        doc = validate({
            "schema": 1,
            "source": "live",
            "sources": [PHP_NET, EOL_DATE],
            "fetched_at": now.strftime("%Y-%m-%dT%H:%M:%SZ"),
            "branches": [dict(branch=b, **merged[b]) for b in sorted(merged, key=vkey)],
        })
    except Exception as e:
        print(f"::warning::PHP release data could not be fetched ({e}); using a fallback copy", file=sys.stderr)
        doc = None
        for path, label in ((a.previous, "previous-site"), (a.fallback, "checked-in")):
            if path and os.path.isfile(path):
                try:
                    doc = load(path)
                    doc["source"] = f"fallback:{label}"
                    break
                except Exception as e2:
                    print(f"::warning::{path} is not usable: {e2}", file=sys.stderr)
        if doc is None:
            print("::error::no usable PHP release data", file=sys.stderr)
            return 1
    with open(a.out, "w", encoding="utf-8") as f:
        json.dump(doc, f, indent=1)
        f.write("\n")
    print(f"PHP release data: {doc['source']}, branches {', '.join(b['branch'] for b in doc['branches'])}")
    return 0


def parse_list(s):
    vals = [x.strip() for x in (s or "").split(",") if x.strip()]
    for v in vals:
        if not BRANCH.match(v):
            raise SystemExit(f"bad version {v!r}")
    return vals


def cmd_targets(a):
    doc = load(a.data)
    base = parse_list(a.base)
    targets = set(base) | set(parse_list(a.prev))
    if not targets:
        raise SystemExit("no base targets")
    newest = max(targets, key=vkey)
    for b in doc["branches"]:
        # A new branch becomes a target only once its X.Y.0 (a stable release) exists.
        if b.get("stable_release") and vkey(b["branch"]) > vkey(newest):
            targets.add(b["branch"])
    out = sorted(targets, key=vkey)
    if len(out) > MAX_TARGETS:
        raise SystemExit(f"refusing more than {MAX_TARGETS} targets: {out}")
    added = [t for t in out if t not in set(base) | set(parse_list(a.prev))]
    if added:
        print(f"::notice::new PHP scan target(s) from the release data: {', '.join(added)}", file=sys.stderr)
    print(",".join(out))
    return 0


MONTHS = {m: i for i, m in enumerate(["january", "february", "march", "april", "may", "june", "july", "august",
                                       "september", "october", "november", "december"], 1)}
MONTHS.update({k[:3]: v for k, v in list(MONTHS.items())})
# "PHP 8.4 ... security support until 31 December 2028" (also "ends on", "ended on"), within one line;
# the version is the last "PHP X.Y" before the phrase.
CLAIM = re.compile(r"PHP (\d+\.\d+)\b(?:(?!PHP \d)[^\n]){0,80}?security support (?:until|ends on|ended on|ends|ended)\s+(?:on\s+)?"
                   r"\**(\d{1,2}) (\w+) (\d{4})", re.I)


def cmd_check_facts(a):
    doc = load(a.data)
    eol = {b["branch"]: b.get("security_support_until") for b in doc["branches"]}
    drift = []
    if a.guides and os.path.isdir(a.guides):
        for name in sorted(os.listdir(a.guides)):
            if not name.endswith(".md"):
                continue
            path = os.path.join(a.guides, name)
            with open(path, encoding="utf-8") as f:
                for n, line in enumerate(f, 1):
                    for m in CLAIM.finditer(line.replace("**", "")):
                        b, d, mon, y = m.group(1), int(m.group(2)), MONTHS.get(m.group(3).lower()), int(m.group(4))
                        if mon is None or b not in eol or not eol[b]:
                            continue
                        stated = f"{y:04d}-{mon:02d}-{d:02d}"
                        if stated != eol[b]:
                            drift.append(f"{path}:{n}: PHP {b} security support stated {stated}, data says {eol[b]}")
    if a.site_src and os.path.isfile(a.site_src):
        with open(a.site_src, encoding="utf-8") as f:
            src = f.read()
        m = re.search(r'const DEADLINE: &str = "(\d{4}-\d{2}-\d{2})T', src)
        if m and eol.get("8.2") and m.group(1) != eol["8.2"]:
            drift.append(f"{a.site_src}: DEADLINE {m.group(1)} differs from the PHP 8.2 security end {eol['8.2']}")
    for d in drift:
        print(f"::error::fact drift: {d}")
    print(f"fact check: {len(drift)} drift(s) against {doc.get('source')} data")
    return 1 if drift else 0


def main():
    p = argparse.ArgumentParser()
    sub = p.add_subparsers(dest="cmd", required=True)
    f = sub.add_parser("fetch"); f.add_argument("--fallback", required=True); f.add_argument("--previous"); f.add_argument("--out", required=True)
    t = sub.add_parser("targets"); t.add_argument("--data", required=True); t.add_argument("--base", required=True); t.add_argument("--prev", default="")
    c = sub.add_parser("check-facts"); c.add_argument("--data", required=True); c.add_argument("--guides"); c.add_argument("--site-src")
    a = p.parse_args()
    return {"fetch": cmd_fetch, "targets": cmd_targets, "check-facts": cmd_check_facts}[a.cmd](a)


if __name__ == "__main__":
    sys.exit(main())
