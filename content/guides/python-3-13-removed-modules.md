---
title: Python 3.13 removed modules (PEP 594) and what to use instead
description: The 19 standard library modules removed in Python 3.13 under PEP 594, plus 2to3 and other removals, with the replacement for each from python.org.
h1: Python 3.13 removed modules (PEP 594) and what to use instead
updated: 2026-11-29
---

**Short answer:** Python 3.13 removed 19 old standard library modules, the "dead batteries" listed in [PEP 594](https://peps.python.org/pep-0594/): `aifc`, `audioop`, `cgi`, `cgitb`, `chunk`, `crypt`, `imghdr`, `mailcap`, `msilib`, `nis`, `nntplib`, `ossaudiodev`, `pipes`, `sndhdr`, `spwd`, `sunau`, `telnetlib`, `uu` and `xdrlib`. Importing any of them on Python 3.13 fails with *ModuleNotFoundError: No module named '...'*. They had been deprecated since Python 3.11. Python 3.13 also removed `2to3` and `lib2to3`, `tkinter.tix` and a handful of functions. Each section below gives the replacement that the Python documentation recommends.

Sources: [What's New in Python 3.13](https://docs.python.org/3/whatsnew/3.13.html) (Python 3.13 was released on 7 October 2024), the [Removed modules](https://docs.python.org/3.13/library/removed.html) page of the Python documentation, and [PEP 594](https://peps.python.org/pep-0594/).

## Upgrading from 3.11 or older? Python 3.12 removed some too

PEP 594 removed modules in two steps. If you jump from Python 3.11 straight to 3.13, you hit both. Python 3.12 ([What's New in Python 3.12](https://docs.python.org/3/whatsnew/3.12.html)) removed:

- `asynchat` and `asyncore`: use `asyncio`.
- `smtpd`: use the `aiosmtpd` package from PyPI, or another `asyncio`-based server.
- `imp`: use `importlib`. For example, `imp.find_module()` becomes `importlib.util.find_spec()`, and `imp.load_module()` becomes `importlib.import_module()`. The 3.12 notes have a full table.
- `distutils`: see our separate guide, [distutils removed in Python 3.12: how to fix it](/guides/distutils-removed-python-3-12/).

## The 19 modules removed in Python 3.13, and their replacements

### Web and network: `cgi`, `cgitb`, `nntplib`, `telnetlib`

The replacement for **`cgi`** depends on the function you used:

- `cgi.FieldStorage`: for GET and HEAD requests, `urllib.parse.parse_qsl()`; for POST and PUT, the `email.message` module or the `multipart` package on PyPI.
- `cgi.parse()`: `urllib.parse.parse_qs()` on the query string (not for `multipart/form-data` input).
- `cgi.parse_header()`: the `email` package, for example via `email.message.EmailMessage`.
- `cgi.parse_multipart()`: the `email` package or the `multipart` package.

If you maintain a CGI script, consider moving it to a WSGI or ASGI framework; most of them parse forms for you. The other three:

- **`cgitb`** (tracebacks in the browser): no direct replacement; use your framework's error pages or the `logging` and `traceback` modules.
- **`nntplib`** (Usenet news): the `pynntp` package on PyPI.
- **`telnetlib`**: the `telnetlib3` or `Exscript` packages on PyPI. The Python documentation notes they are not maintained by the Python core team. For network devices, many people use SSH instead of Telnet anyway.

### Files and media: `aifc`, `audioop`, `chunk`, `imghdr`, `sndhdr`, `sunau`, `ossaudiodev`, `uu`, `xdrlib`

- **`imghdr`** and **`sndhdr`** (guess the type of an image or sound file): the `filetype`, `puremagic` or `python-magic` packages. If you already use Pillow, `PIL.Image.open(path).format` tells you the image format.
- **`audioop`**: the `audioop-lts` package on PyPI.
- **`aifc`**, **`chunk`**, **`sunau`**: PyPI redistributions of the old modules (see below), or a maintained audio library.
- **`ossaudiodev`** (Linux OSS sound): the What's New notes suggest `pygame` for audio playback.
- **`uu`** (uuencoding): the `base64` module.
- **`xdrlib`**: a PyPI redistribution, or another serialisation format.

### System and security: `crypt`, `spwd`, `nis`, `pipes`, `mailcap`, `msilib`

- **`crypt`** (Unix password hashing): `hashlib` for plain hashing. For password storage, use a dedicated password hashing library such as `bcrypt` or `argon2-cffi`.
- **`spwd`** (shadow password database): the `python-pam` package.
- **`nis`**: no replacement listed.
- **`pipes`**: the `subprocess` module. If you used the undocumented `pipes.quote()`, use `shlex.quote()`, which is the same function.
- **`mailcap`**: the `mimetypes` module.
- **`msilib`** (Windows installer files): no replacement listed.

### The "standard-*" packages on PyPI

For many of these modules there are PyPI packages named `standard-<module>`, for example `standard-imghdr`, `standard-telnetlib`, `standard-cgi` or `standard-pipes`, which redistribute the removed code. They are listed in the 3.13 notes as redistributions. They can unblock an upgrade quickly, but they are copies of code the Python core team stopped maintaining. Treat them as a bridge, check who maintains the package, and plan the real replacement.

## Other removals in Python 3.13

- **`2to3` and `lib2to3`**: the Python 2 to 3 conversion tool and its library are gone (deprecated since 3.11). Tools that parsed code with `lib2to3`, such as some old formatters and refactoring tools, need newer versions.
- **`tkinter.tix`**: removed; the Tix library it wrapped is unmaintained.
- **`locale.resetlocale()`**: use `locale.setlocale(locale.LC_ALL, "")`.
- **`typing.io` and `typing.re`**: import the same names directly from `typing`.
- **Chained `classmethod` descriptors** (stacking `@classmethod` on `@property`): no longer supported.
- Smaller removals include `re.template()`, the `cafile`, `capath` and `cadefault` parameters of `urllib.request.urlopen()`, and `unittest.makeSuite()`, `findTestCases()` and `getTestCaseNames()`. The full list is in [What's New in Python 3.13](https://docs.python.org/3/whatsnew/3.13.html).

## How to find out whether your code or dependencies use them

1. **Search your own code** for the module names, for example `import imghdr`, `from cgi import` and `import telnetlib`. A plain text search over your repository finds most cases.
2. **Run your tests on Python 3.11 or 3.12 with deprecation warnings visible.** These modules print a `DeprecationWarning` when imported on 3.11 and 3.12. Python hides most `DeprecationWarning`s by default, so run with `python -W default` or in [development mode](https://docs.python.org/3/library/devmode.html) (`python -X dev`). Test runners such as pytest list warnings in their summary.
3. **Run your tests on Python 3.13.** A *ModuleNotFoundError* shows the import chain in the traceback. If the failing import is inside `site-packages`, the problem is in a dependency, not your code.
4. **For a dependency, upgrade it first.** These modules were deprecated from Python 3.11, so maintained packages have often dropped the imports in a newer release. If the newest release still imports a removed module, check the project's issue tracker; there is often a fix on the main branch or a known workaround. See [how to check whether a package supports Python 3.13](/guides/python-3-13-package-compatibility/).

## Frequently asked questions

### Why does `import cgi` work on my machine but fail in production?

Your machine probably runs Python 3.12 or older, and production runs 3.13 (or the other way round). Check with `python --version` in each environment, and pin the Python version in your deployment configuration, for example in your Dockerfile's base image or your platform's runtime setting.

### Can I copy the old module file into my project?

The Python standard library is under the PSF licence, which allows that, but you then maintain the copy, including any security problems. A `standard-*` redistribution is the same code with someone else maintaining it. Either way, it is a bridge, not a fix.

### Were any modules on the PEP 594 list kept?

Yes. PEP 594 lists withdrawn deprecations: `colorsys`, `fileinput`, `getopt`, `optparse` and `wave` stay in the standard library. The [Removed modules](https://docs.python.org/3.13/library/removed.html) page lists what is actually gone; if a module is not there, it is still in the standard library.

### Is Python 3.12 still supported?

Yes. Each Python version gets about five years of support; the current dates for every version are on the [Status of Python versions](https://devguide.python.org/versions/) page. You don't have to rush to 3.13, but you will need to deal with these removals before you move.
