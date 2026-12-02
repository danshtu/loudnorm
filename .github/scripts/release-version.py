#!/usr/bin/env python3
"""The release version check (release.yml).

Prints the app version and fails unless every place that carries it agrees:
the workspace version (Cargo.toml), the app crate, its Cargo.lock entry and
the three cargo-packager configs. With a tag, the tag must be "v" + version.

    release-version.py [--tag v0.1.0] [--github-output FILE]

With --github-output, appends `version=`, `tag=` and `prerelease=` lines
(prerelease: the version is 0.x or has a pre-release part such as -rc.1).
Standard library only (tomllib, Python 3.11+).
"""

import argparse
import re
import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
PACKAGING = ("linux", "macos", "windows")
# SemVer 2.0 (the subset Cargo accepts): major.minor.patch[-pre][+build].
SEMVER = re.compile(r"^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(-[0-9A-Za-z.-]+)?(\+[0-9A-Za-z.-]+)?$")


def load(rel: str) -> dict:
    with open(ROOT / rel, "rb") as f:
        return tomllib.load(f)


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--tag", default="")
    ap.add_argument("--github-output", default="")
    args = ap.parse_args()

    errors = []
    version = load("Cargo.toml")["workspace"]["package"]["version"]
    if not SEMVER.match(version):
        errors.append(f"workspace version {version!r} is not SemVer")
    if "+" in version:
        # The NSIS installer turns build metadata into a fourth number, and
        # tags with "+" are awkward in URLs. Not used.
        errors.append(f"workspace version {version!r} has build metadata (+...); not supported")

    app = load("app/Cargo.toml")["package"]
    app_version = version if app.get("version") == {"workspace": True} else app.get("version")
    if app_version != version:
        errors.append(f"app/Cargo.toml version {app_version!r} != workspace {version!r}")

    locked = [p["version"] for p in load("Cargo.lock").get("package", []) if p["name"] == "loudnorm-app"]
    if locked != [version]:
        errors.append(f"Cargo.lock loudnorm-app {locked} != [{version!r}] (run cargo update -w)")

    for os_name in PACKAGING:
        v = load(f"app/packaging/{os_name}.toml").get("version")
        if v != version:
            errors.append(f"app/packaging/{os_name}.toml version {v!r} != {version!r}")

    if args.tag and args.tag != f"v{version}":
        errors.append(f"tag {args.tag!r} != 'v{version}' (the app crate's version)")

    for e in errors:
        print(f"::error::{e}")
    if errors:
        return 1

    m = SEMVER.match(version)
    prerelease = m.group(1) == "0" or m.group(4) is not None
    print(f"version={version} tag={args.tag or '(none)'} prerelease={str(prerelease).lower()}")
    if args.github_output:
        with open(args.github_output, "a", encoding="utf-8") as f:
            f.write(f"version={version}\ntag={args.tag}\nprerelease={str(prerelease).lower()}\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
