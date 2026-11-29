---
title: distutils removed in Python 3.12: how to fix it
description: Fix "ModuleNotFoundError: No module named 'distutils'" on Python 3.12+: the quick fix, the real fix, and a replacement for each distutils function.
h1: distutils removed in Python 3.12: how to fix "No module named 'distutils'"
updated: 2026-11-29
---

**Short answer:** Python 3.12 removed the `distutils` package from the standard library ([What's New in Python 3.12](https://docs.python.org/3/whatsnew/3.12.html)). It had been deprecated since Python 3.10 by [PEP 632](https://peps.python.org/pep-0632/). Code that runs `import distutils` or `from distutils... import ...` now fails with *ModuleNotFoundError: No module named 'distutils'*.

- **Quick fix:** install `setuptools` in the same environment (`python -m pip install setuptools`). Setuptools still provides a `distutils` module, which Python's own release notes point to for projects that still need it.
- **Real fix:** replace each `distutils` import with its modern equivalent (table below), or upgrade the package that still imports it.

## Why it suddenly broke

Two changes in Python 3.12 often arrive together:

1. **`distutils` is gone** from the standard library.
2. **New virtual environments no longer include `setuptools`.** Before 3.12, `python -m venv` pre-installed setuptools, which quietly provided `distutils` too. From 3.12, a fresh venv contains only pip ([What's New in Python 3.12](https://docs.python.org/3/whatsnew/3.12.html)).

So code that "always worked" can fail in a new 3.12 environment even if nothing in your project changed.

## Step 1: find out who imports distutils

Read the traceback from the bottom up. The last lines show the file that ran the import.

- **A file in your own project:** you fix it, using the table below.
- **A file inside `site-packages/<package>/`:** a dependency imports it. Upgrade that package first (`python -m pip install --upgrade <package>`). Python 3.12 was released on 2 October 2023 and `distutils` had been deprecated since 3.10, so a maintained package has usually removed the import in a newer release; check its changelog.
- **During `pip install`, in a `setup.py`:** the package you are installing builds from source with an old build script. Upgrade to a newer version of that package; a release that ships a wheel for your Python version avoids the build entirely. See [how to check whether a package supports Python 3.13](/guides/python-3-13-package-compatibility/), which also applies to 3.12.

## Step 2: the quick fix, if you need it today

Install setuptools in the environment that runs the code:

- In a virtual environment: activate it, then `python -m pip install setuptools`.
- In a Dockerfile or CI job: add `setuptools` to the install step or your requirements file.
- With your operating system's Python: install your distribution's setuptools package, or better, use a virtual environment so the system Python stays untouched.

Setuptools ships its own copy of `distutils` and makes `import distutils` find it. Python's 3.12 release notes say projects that still need `distutils` can install setuptools, which "continues to provide it".

This is a bridge. The `distutils` copy inside setuptools exists for compatibility with old code; new code should use the replacements below.

## Step 3: replace each distutils function

These replacements come from the migration advice in [PEP 632](https://peps.python.org/pep-0632/), plus the obvious standard library equivalents for common helpers.

### Building and packaging

- `distutils.core.setup`, `distutils.core.Extension`, `distutils.command.*`, `distutils.cmd.Command`, `distutils.ccompiler`, `distutils.errors`: use **setuptools** (`from setuptools import setup, Extension, Command`). Better still, describe your project in `pyproject.toml` with a `[build-system]` table, as described in the [Python Packaging User Guide](https://packaging.python.org/en/latest/guides/writing-pyproject-toml/).
- `numpy.distutils` (projects with Fortran or C extensions): NumPy deprecated it and does not provide it for Python 3.12 and later. NumPy's [migration advice](https://numpy.org/doc/stable/reference/distutils_status_migration.html) recommends Meson with `meson-python`, or CMake with `scikit-build-core`.

### Version comparison

- `distutils.version.LooseVersion` and `StrictVersion`: use the **packaging** library: `from packaging.version import Version`, then compare `Version("3.12.1") >= Version("3.12")`.
- Be aware that `Version` follows the Python version standard and rejects strings `LooseVersion` accepted, such as `"1.0-custom-build"`, with an `InvalidVersion` error. If you compare versions of non-Python software, decide how to handle those strings explicitly.

### Paths, files and processes

- `distutils.spawn.find_executable`: `shutil.which`.
- `distutils.spawn.spawn`: `subprocess.run`.
- `distutils.sysconfig`: the standard library **`sysconfig`** module. For example, `distutils.sysconfig.get_python_lib()` becomes `sysconfig.get_path("purelib")`, and `get_python_inc()` becomes `sysconfig.get_path("include")`.
- `distutils.util.get_platform`: `sysconfig.get_platform()` or the `platform` module.
- `distutils.dir_util.copy_tree`: `shutil.copytree(src, dst, dirs_exist_ok=True)`.
- `distutils.dir_util.mkpath`: `os.makedirs(path, exist_ok=True)`.
- `distutils.file_util.copy_file`: `shutil.copy2`.
- `distutils.dir_util.remove_tree`: `shutil.rmtree`.

### Small helpers without a direct replacement

- `distutils.util.strtobool`: PEP 632 says to reimplement it. It is a few lines: return a true value for `"y"`, `"yes"`, `"t"`, `"true"`, `"on"` and `"1"`, a false value for `"n"`, `"no"`, `"f"`, `"false"`, `"off"` and `"0"` (case-insensitive), and raise `ValueError` otherwise.
- `distutils.fancy_getopt`: use `argparse`.
- `distutils.log`: use `logging`.
- `distutils.dir_util.create_tree` and `distutils.util.change_root`: reimplement with `os` and `pathlib`; PEP 632 lists no replacement.

## Step 4: stop it coming back

- **Test on every Python version you support**, including the newest, in CI.
- **Run tests with warnings visible** on the version before an upgrade. On Python 3.10 and 3.11, importing `distutils` already printed a `DeprecationWarning`. Python hides most of these by default; run with `python -W default` or `python -X dev` to see them.
- **Pin a build backend** in `pyproject.toml` instead of relying on whatever happens to be installed.

Python 3.13 removed another 19 standard library modules; if you are moving that far, read [Python 3.13 removed modules and what to use instead](/guides/python-3-13-removed-modules/) too.

## Frequently asked questions

### I installed setuptools and it still fails. Why?

Usually the code runs in a different environment from the one you installed into. Run `python -m pip install setuptools` with the same `python` that runs your program, and check with `python -c "import setuptools, sys; print(sys.executable)"`. In Docker, install it in the image, not on your host.

### Is `python3-distutils` the right package on Debian or Ubuntu?

For releases whose Python is 3.12 or newer, `distutils` no longer exists as part of Python, so a separate system package for it isn't the answer. Install your distribution's setuptools package, or use a virtual environment and install `setuptools` there.

### Can I keep using `distutils` through setuptools forever?

You can for now, but it is a compatibility layer, not where new features go. Each replacement above is small, and moving to them removes the dependency on a module the standard library has dropped.

### Does this affect Python 3.11 or older?

No. `distutils` is still present there, with a deprecation warning on 3.10 and 3.11. It only fails on Python 3.12 and newer.
