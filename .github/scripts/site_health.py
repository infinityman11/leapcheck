#!/usr/bin/env python3
"""Live-site health check: home page, sitemap, 5 random sitemap URLs, /v1/_meta.json and one API JSON.

  python3 -I .github/scripts/site_health.py --base https://leapcheck.vercel.app [--max-age-hours 48]

Exit 0 when every check passes, 1 otherwise. Standard library only. Only URLs on the --base host are
fetched (sitemap entries pointing elsewhere count as a failure).
"""
import argparse
import datetime as dt
import json
import random
import re
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
import xml.etree.ElementTree as ET

NS = "{http://www.sitemaps.org/schemas/sitemap/0.9}"
failures = []


def fetch(url, attempts=3):
    """GET url; returns (status, body). Retries network errors and 5xx with backoff."""
    status, body = 0, b""
    for i in range(attempts):
        try:
            req = urllib.request.Request(url, headers={"User-Agent": "leapcheck-health"})
            with urllib.request.urlopen(req, timeout=30) as r:
                return r.status, r.read(20_000_000)
        except urllib.error.HTTPError as e:
            status, body = e.code, b""
            if e.code < 500:
                return status, body
        except Exception as e:
            status, body = 0, str(e).encode()
        time.sleep(5 * (i + 1))
    return status, body


def check(name, ok, detail=""):
    print(f"{'ok  ' if ok else 'FAIL'} {name}{': ' + detail if detail else ''}")
    if not ok:
        failures.append(f"{name}: {detail}")
    return ok


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--base", required=True)
    p.add_argument("--max-age-hours", type=float, default=48)
    p.add_argument("--samples", type=int, default=5)
    a = p.parse_args()
    base = a.base.rstrip("/")
    host = urllib.parse.urlsplit(base).netloc
    bust = f"lc_health={int(time.time())}"

    st, body = fetch(base + "/")
    check("home page", st == 200 and b"LeapCheck" in body, f"HTTP {st}")

    st, body = fetch(base + "/sitemap.xml")
    urls = []
    if check("sitemap.xml", st == 200, f"HTTP {st}"):
        try:
            root = ET.fromstring(body)
            ok = root.tag == NS + "urlset"
            urls = [e.text.strip() for e in root.iter(NS + "loc") if e.text]
            check("sitemap is a valid urlset", ok and len(urls) > 0, f"{len(urls)} URLs")
        except ET.ParseError as e:
            check("sitemap is valid XML", False, str(e))
    foreign = [u for u in urls if urllib.parse.urlsplit(u).netloc != host or not u.startswith("https://")]
    check("sitemap URLs are on the site host", not foreign, ", ".join(foreign[:3]))
    urls = [u for u in urls if u not in foreign]
    for u in random.sample(urls, min(a.samples, len(urls))):
        st, _ = fetch(u)
        check(f"sitemap URL {urllib.parse.urlsplit(u).path}", st == 200, f"HTTP {st}")

    st, body = fetch(f"{base}/v1/_meta.json?{bust}")
    if check("/v1/_meta.json", st == 200, f"HTTP {st}"):
        try:
            meta = json.loads(body)
            gen = dt.datetime.strptime(meta["generated_at"], "%Y-%m-%dT%H:%M:%SZ").replace(tzinfo=dt.timezone.utc)
            age = (dt.datetime.now(dt.timezone.utc) - gen).total_seconds() / 3600
            check("_meta generated_at age", age < a.max_age_hours, f"{age:.1f} h (limit {a.max_age_hours:g} h), run {meta.get('run_id')}")
        except Exception as e:
            check("_meta.json content", False, f"{type(e).__name__}: {e}")

    # One API JSON: a random plugin page from the sitemap (fallback akismet), its index.json and latest result.
    slugs = [m.group(1) for u in urls if (m := re.search(r"/plugins/([a-z0-9][a-z0-9-]{0,199})/$", u))]
    slug = random.choice(slugs) if slugs else "akismet"
    st, body = fetch(f"{base}/v1/wordpress-plugin/{slug}/index.json")
    if check(f"API index.json ({slug})", st == 200, f"HTTP {st}"):
        try:
            latest = json.loads(body)["latest"]
            if not re.match(r"^[A-Za-z0-9._-]{1,50}$", latest):
                raise ValueError(f"bad latest {latest!r}")
            st, body = fetch(f"{base}/v1/wordpress-plugin/{slug}/{latest}.json")
            doc = json.loads(body) if st == 200 else {}
            check(f"API result ({slug} {latest})", st == 200 and isinstance(doc.get("targets"), dict) and doc["targets"],
                  f"HTTP {st}")
        except Exception as e:
            check("API JSON content", False, f"{type(e).__name__}: {e}")

    print(f"\n{len(failures)} failure(s)")
    for f in failures:
        print(f"::error::site health: {f}")
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
