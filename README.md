# LeapCheck

**Check before you leap.** Know exactly what will break before you upgrade PHP (Node.js and Python coming later), including old libraries hidden inside plugins and dependencies.

## Repository layout
- `engine/`: Rust engine: scanning, hidden-library detection, run tracing, static result export
- `engine/rules/`: data-driven detection rules
- `tools/php/`: PHP analyzer dependencies (PHP_CodeSniffer + PHPCompatibility)
- `plugin/`: the free WordPress plugin
- `docs/`: architecture and interfaces

## Status
Early development. First release targets WordPress sites ahead of PHP 8.2 end of support (31 Dec 2026).

## Licensing
- `engine/` and everything else not listed below: [MIT](engine/LICENSE)
- `plugin/` (the WordPress plugin): [GPL-2.0-or-later](plugin/LICENSE)
- `engine/rules/retire-jsrepository.json`: Apache-2.0, unmodified data from [RetireJS](https://github.com/RetireJS/retire.js) ([notice](engine/rules/NOTICE))
- PHP_CodeSniffer (BSD-3-Clause) and PHPCompatibility / PHPCSUtils (LGPL-3.0-or-later) are installed by Composer into `tools/php/vendor/` and run as a separate program; they are not part of this repository.

Every file's licence is machine-readable in [`REUSE.toml`](REUSE.toml); licence texts are in [`LICENSES/`](LICENSES/).
Attributions for all bundled crates and data: [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md). Crate licences are checked with `cargo deny` against [`deny.toml`](deny.toml).

WordPress is a trademark of the WordPress Foundation, PHP of The PHP Group, Python of the Python Software Foundation. LeapCheck is independent and not affiliated with or endorsed by any of them.
