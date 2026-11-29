# Third-party notices

LeapCheck includes, links to, runs or reads the third-party works listed below. This file gives the
attributions their licences require and records where every piece of third-party data comes from.
Licence texts are in [`LICENSES/`](LICENSES/). Per-file licences are in [`REUSE.toml`](REUSE.toml).

Last reviewed: 2026-11-29.

## 1. Data redistributed in this repository

### RetireJS vulnerability repository (`engine/rules/retire-jsrepository.json`)

- Source: https://github.com/RetireJS/retire.js, file `repository/jsrepository.json`
- Licence: Apache License 2.0 (`LICENSES/Apache-2.0.txt`)
- Copyright 2018 Erlend Oftedal and the RetireJS contributors.
- Redistributed **unmodified**. Download date, size and SHA-256 are recorded in `engine/rules/README.md`.
- The upstream NOTICE file says, in substance: Copyright 2018 Erlend Oftedal; licensed under the Apache
  License, Version 2.0; distributed on an "AS IS" basis, without warranties or conditions of any kind.
  See https://github.com/RetireJS/retire.js/blob/master/NOTICE.md and `engine/rules/NOTICE`.

### WordPress core function list (`engine/rules/wp-polyfills.json`)

Function names and the WordPress version that added them, taken from `wp-includes/compat.php` in
WordPress core (GPL-2.0-or-later, https://wordpress.org/about/license/). Only facts (names and version
numbers) are recorded; no WordPress code is copied.

### Slug lists (`lists/*.json`)

Public plugin and theme slugs and install-count bands, read from the WordPress.org API
(`https://api.wordpress.org/plugins/info/1.2/`, `https://api.wordpress.org/themes/info/1.2/`).
These are factual identifiers. No personal data.

### PyPI package list (`lists/top-pypi.json`)

- Contents: the 2,000 most-downloaded PyPI project names and their order (rank). Names are public,
  factual identifiers; **download counts are deliberately not stored**.
- Order taken from the monthly dump `https://hugovk.github.io/top-pypi-packages/top-pypi-packages.min.json`
  (project `hugovk/top-pypi-packages`, built from the public ClickHouse PyPI downloads dataset), file dated
  2026-11-01.
- Licence: **none stated.** Checked 2026-11-29: the repository page shows no licence file and no licence in
  its metadata, and the README names none. Because of that we keep only names and order (facts), not the
  dataset's figures. Fallback if this route is ever questioned: derive the order from PyPI's own public
  download dataset (Google BigQuery `bigquery-public-data.pypi`, documented at
  https://docs.pypi.org/api/bigquery/) or from the ClickHouse public dataset directly.

### Python standard-library rule data (`engine/rules/python-stdlib.json`)

Our own data: module and function names and the Python versions that deprecated or removed them, taken from
the official "What's New in Python" pages (https://docs.python.org/3/whatsnew/) and PEP 594 / PEP 632. Only
facts and our own wording; no Python documentation text is copied.

## 2. Tools run as separate programs (not linked, not redistributed here)

`tools/php/composer.json` and `composer.lock` declare these. They are installed with Composer at build
time into `tools/php/vendor/`, which is not committed, and the engine runs them as a separate process.
They keep their own licences; LeapCheck does not relicense them.

| Package | Version (lock) | Licence | Copyright / authors |
|---|---|---|---|
| squizlabs/php_codesniffer | 4.0.4 | BSD-3-Clause | Squiz Pty Ltd (ABN 77 084 670 600) and PHPCSStandards contributors |
| phpcompatibility/php-compatibility | dev-develop (aliased 10.0.0) | LGPL-3.0-or-later | Wim Godden, Juliette Reinders Folmer and contributors |
| phpcsstandards/phpcsutils | 1.2.3 | LGPL-3.0-or-later | Juliette Reinders Folmer and contributors |
| dealerdirect/phpcodesniffer-composer-installer | v1.2.1 | MIT | Franck Nijhof and contributors (dependency only; its plugin is disabled in `composer.json`) |
| composer/composer autoloader (generated `vendor/composer/`) | n/a | MIT | Nils Adermann, Jordi Boggiano |

If these tools are ever shipped in a release archive or container image, that archive must also carry
their licence texts (BSD-3-Clause, LGPL-3.0 and the GPL-3.0 it builds on, MIT) and, for the LGPL parts,
their source or a written offer.

Finding messages in published results are produced by PHPCompatibility rules (for example
"Function each() is removed since PHP 8.0"). They are output of the tool, credited on the methodology page.

## 3. Rust crates compiled into the engine binary

Resolved from `engine/Cargo.lock`. The policy that keeps this list MIT-compatible is in `deny.toml`
(checked with `cargo deny check licenses`). Where a crate offers a choice ("A OR B"), LeapCheck uses it
under MIT or Apache-2.0. Generate the full licence texts for a binary release with
`cargo about generate` (see "Releasing binaries" below).

| Licence (SPDX) | Crates |
|---|---|
| MIT OR Apache-2.0 (and similar dual or triple choices) | anyhow, ahash, anstream, anstyle, anstyle-parse, anstyle-query, anstyle-wincon, arbitrary, autocfg, base64, bitflags, block-buffer, bumpalo, cc, cfg-if, chrono, clap, clap_builder, clap_derive, clap_lex, colorchoice, core-foundation, core-foundation-sys, cpufeatures, crc32fast, crossbeam-utils, crypto-common, derive_arbitrary, digest, displaydoc, equivalent, fallible-iterator, fallible-streaming-iterator, find-msvc-tools, flate2, form_urlencoded, futures-core, futures-task, futures-util, getrandom, hashbrown, hashlink, heck, iana-time-zone, iana-time-zone-haiku, idna, idna_adapter, indexmap, is_terminal_polyfill, itoa, js-sys, libc, log, num-traits, once_cell, once_cell_polyfill, openssl-probe, percent-encoding, pin-project-lite, pkg-config, proc-macro2, quote, regex, regex-automata, regex-syntax, rustls-pki-types, rustversion, security-framework, security-framework-sys, serde, serde_core, serde_derive, serde_json, sha2, shlex, slab, smallvec, stable_deref_trait, syn, synstructure, typenum, url, utf8_iter, utf8parse, utf_types, uuid, vcpkg, version_check, wasi, wasm-bindgen (and -macro, -macro-support, -shared), windows-core, windows-implement, windows-interface, windows-link, windows-result, windows-strings, windows-sys, windows-targets, windows_* target crates, zeroize |
| MIT OR Apache-2.0 OR LGPL-2.1-or-later | r-efi (used under MIT) |
| MIT OR Zlib OR Apache-2.0 | miniz_oxide |
| 0BSD OR MIT OR Apache-2.0 | adler2 |
| BSD-2-Clause OR Apache-2.0 OR MIT | zerocopy, zerocopy-derive |
| MIT OR Apache-2.0 (added for PyPI sdists) | tar, filetime |
| Unlicense OR MIT | aho-corasick, memchr, same-file, walkdir, winapi-util |
| Apache-2.0 OR ISC OR MIT | rustls, rustls-native-certs, rustls-pemfile |
| MIT | generic-array, libsqlite3-sys, schannel, simd-adler32, strsim, zip, zmij |
| Apache-2.0 | zopfli |
| Apache-2.0 AND ISC | ring |
| ISC | rustls-webpki, untrusted |
| BSD-3-Clause | subtle |
| Zlib | zlib-rs |
| (MIT OR Apache-2.0) AND Unicode-3.0 | unicode-ident |
| Unicode-3.0 | icu_collections, icu_locale_core, icu_normalizer, icu_normalizer_data, icu_properties, icu_properties_data, icu_provider, litemap, potential_utf, tinystr, writeable, yoke, yoke-derive, zerofrom, zerofrom-derive, zerotrie, zerovec, zerovec-derive |
| CDLA-Permissive-2.0 | webpki-roots (Mozilla CA certificate data) |

The engine also compiles the **SQLite** amalgamation through `libsqlite3-sys` (feature `bundled`).
SQLite is in the public domain (https://sqlite.org/copyright.html); no notice is required, it is listed
here for completeness.

Licence fields were read from crates.io for ring, rustls-webpki, untrusted, webpki-roots, zlib-rs,
zopfli, subtle, unicode-ident, icu_properties_data, libsqlite3-sys, zip, simd-adler32, generic-array,
zmij and utf_types. The rest come from each crate's well-known `license` field; `cargo deny check
licenses` is the authoritative check and fails the build if anything here is wrong.

### Releasing binaries

The engine binary is built in CI and is not currently published. Before attaching a binary to a
release, generate the full notice file (copyright lines and licence texts for every crate above) and ship
it next to the binary:

```sh
cargo about generate --manifest-path engine/Cargo.toml about.hbs > THIRD_PARTY_LICENSES.html
```

## 4. Services and data sources used to build results

| Source | What we use | Terms |
|---|---|---|
| WordPress.org plugin and theme directories | Public package zips (`downloads.wordpress.org`) and the public info API (`api.wordpress.org/*/info/1.2/`): slug, version list, download link, install-count band | Code in the directory is GPL-2.0-or-later or GPL-compatible (directory guideline 1). The API has no published terms of use; we request at low volume, cache results and skip packages already scanned. |
| PyPI | Public package metadata (JSON API, `pypi.org/pypi/{name}/json`) and published distribution files (`files.pythonhosted.org`), downloaded and read, never installed or run | PyPI Terms of Use and Acceptable Use Policy (https://policies.python.org/pypi.org/Terms-of-Use/, https://policies.python.org/pypi.org/Acceptable-Use-Policy/). **UNVERIFIED:** the policy site could not be reached from the build environment on 2026-11-29, so the current wording has not been re-read; the summary "no excessive automated bulk activity" is from an earlier reading. Our use: about 2 requests per package, paused between requests, only new versions downloaded. Each package keeps its own licence; we publish our analysis (rule IDs, file paths, line numbers), not package code. |
| Vercel | Hosting for the static results and website | https://vercel.com/legal/terms |
| GitHub Actions | Batch scans | https://docs.github.com/en/site-policy/github-terms/github-terms-of-service |

Published results are LeapCheck's own analysis: verdicts, rule IDs, file paths, line numbers, library
names and versions. They do not reproduce package source code.

## 5. Trademarks

WordPress is a trademark of the WordPress Foundation. PHP is a trademark of The PHP Group. Python is a
registered trademark of the Python Software Foundation. Plugin, theme, package and library names are
trademarks of their respective owners. LeapCheck is an independent project and is not affiliated with,
endorsed or sponsored by any of them. These names are used only to describe what LeapCheck checks.
