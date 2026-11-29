---
title: Does a package support Python 3.13? How to check
description: How to check whether a Python package works on Python 3.13 before you upgrade: wheels, Requires-Python, classifiers, removed modules and a safe test run.
h1: Does my package work on Python 3.13? How to check before you upgrade
updated: 2026-11-29
---

**Short answer:** a package is ready for Python 3.13 when (1) its newest release installs on 3.13 without building from source, or builds cleanly, (2) it doesn't import any module that Python 3.13 removed, and (3) its tests pass on 3.13. You can check the first two in a few minutes from the package's PyPI page and with one `pip` command. Only a test run proves the third. This guide walks through each check, in order of effort.

The same checks work for Python 3.12 and 3.14; change the version number.

## Check 1: does the newest release have a wheel for 3.13?

A wheel is a ready-built package file. Open the package on [pypi.org](https://pypi.org/), go to **Download files**, and look at the file names. The parts at the end are compatibility tags, defined in the [platform compatibility tags specification](https://packaging.python.org/en/latest/specifications/platform-compatibility-tags/):

- **`py3-none-any`**: pure Python. It installs on any Python 3 version. Compatibility then depends only on the code (checks 3 and 4).
- **`cp313-cp313-...`**: built for CPython 3.13 on the platform in the rest of the name (for example `manylinux...x86_64`, `macosx...arm64` or `win_amd64`). This is the clearest sign the maintainers support 3.13.
- **`cp39-abi3-...`** (or another version before `abi3`): built against Python's stable ABI. It works on that version **and later ones**, including 3.13.
- **`cp313-cp313t-...`**: for the free-threaded build of Python 3.13 (the experimental build without the global interpreter lock, [PEP 703](https://peps.python.org/pep-0703/)). You only need these if you run the `python3.13t` executable.
- **Only `cp311` or `cp312` wheels, and no `abi3` or `py3` wheel:** there is no ready-built file for 3.13. pip falls back to the source distribution (`.tar.gz`) and tries to compile it.

Compiling on install is where most "it doesn't work on 3.13" reports come from: missing compilers, missing system libraries, or C code that doesn't build against 3.13. Messages such as *Failed building wheel for ...* or *Microsoft Visual C++ 14.0 or greater is required* mean exactly this.

**One-command check, without installing anything:** `python -m pip download <package> --only-binary=:all: --python-version 3.13 --no-deps -d wheels-check`. If pip finds a wheel that fits Python 3.13 on your platform, it downloads it into the `wheels-check` folder; if not, it says it can't find a matching distribution.

## Check 2: what does the package itself say?

On the PyPI page, look at two things in the sidebar ("Meta" and "Classifiers"):

- **Requires: Python** (the `Requires-Python` field): the range of Python versions the package says it is compatible with ([core metadata specification](https://packaging.python.org/en/latest/specifications/core-metadata/)). pip uses it to skip releases that exclude your Python version. If no release fits, pip reports that no matching distribution was found, and recent pip versions also list the versions it ignored because they require a different Python.
- **Classifiers** such as `Programming Language :: Python :: 3.13`: the maintainers' statement that they support 3.13. Classifiers are optional and set by hand, so a missing classifier doesn't prove a package fails. A present one is a good sign.

Also look at the **release date** of the newest version and the project's changelog or release notes. A release made after October 2024 (when Python 3.13 came out) that mentions 3.13 is the strongest evidence you will find without testing.

## Check 3: does it import a module Python 3.13 removed?

Python 3.13 removed 19 old standard library modules, including `cgi`, `imghdr`, `telnetlib`, `crypt` and `pipes`, plus `lib2to3`. Python 3.12 had already removed `distutils`, `imp`, `asyncore`, `asynchat` and `smtpd`. A pure-Python package with a perfect `py3-none-any` wheel still fails on import if it uses one of them.

- **Quick look:** search the package's source (on its repository, or in your environment's `site-packages/<package>/` folder) for those module names.
- **Full list and replacements:** [Python 3.13 removed modules (PEP 594) and what to use instead](/guides/python-3-13-removed-modules/) and [distutils removed in Python 3.12](/guides/distutils-removed-python-3-12/).

## Check 4: run it on Python 3.13

Reading metadata only gets you so far. The reliable check is to install and run your project on 3.13 in an environment you can throw away:

1. Install Python 3.13 next to your current version (from [python.org](https://www.python.org/downloads/), your operating system's packages, or a Docker image tag such as `python:3.13`).
2. Create a fresh virtual environment: `python3.13 -m venv .venv313`, then activate it.
3. Install your dependencies from your lock file or requirements file. Note every package that had to build from source or failed.
4. Run `python -m pip check` to confirm installed packages have compatible dependencies.
5. Run your test suite with warnings visible: `python -X dev -m pytest` (or your test command after `python -X dev`). [Development mode](https://docs.python.org/3/library/devmode.html) shows `DeprecationWarning`s that are normally hidden, which tells you what will break in the *next* Python version too.
6. Start the application and use the features that matter, especially any that load optional dependencies only on demand.

In CI, add 3.13 to your test matrix so every change is tested on it from now on.

## When a dependency isn't ready

In order of preference:

1. **Upgrade it.** Check whether a newer release already supports 3.13. Your lock file may pin an old version.
2. **Check the issue tracker.** Search the project's issues for "3.13". There is often a fix on the main branch, a pre-release, or a documented workaround.
3. **Stay on your current Python for that service** for now. Python 3.12 still gets security fixes; the dates for each version are on the [Status of Python versions](https://devguide.python.org/versions/) page. Pin the version explicitly so nobody upgrades by accident.
4. **Replace the dependency** if it is no longer maintained.
5. **Contribute the fix.** For a removed-module import, the change is often small; the replacements are listed in our guides above.

## Frequently asked questions

### pip says "No matching distribution found" on Python 3.13. Does that mean the package doesn't exist?

No. It usually means no release of that package declares support for your Python version (through `Requires-Python`), or none has a file that fits your platform and Python version. Check the package's PyPI page for the newest release and its "Requires: Python" value.

### The package installs on 3.13. Is it compatible?

Installing proves the files fit; it doesn't prove the code runs. A pure-Python package installs on any Python 3 version and can still import a removed module or rely on changed behaviour. Run your tests (check 4).

### Do I need the free-threaded (`3.13t`) wheels?

Only if you deliberately run the free-threaded build of Python 3.13, which is experimental and not the default ([What's New in Python 3.13](https://docs.python.org/3/whatsnew/3.13.html)). The normal `python3.13` uses the regular `cp313` wheels.

### Should I skip 3.13 and go straight to 3.14?

You can, if your dependencies support it; the same checks apply with the version number changed. Moving further means more removed and changed features at once, so test thoroughly, and read the "What's New" page for every version you skip.
