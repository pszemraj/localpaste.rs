#!/usr/bin/env python3
"""Common inputs for GUI packaging and release scripts."""

from __future__ import annotations

import argparse
import re
import sys
from typing import NoReturn

# SemVer 2.0 / Cargo package version pattern, including optional prerelease
# and build metadata segments.
SEMVER_VERSION_RE = re.compile(
    r"^(?P<core>(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*))"
    r"(?:-(?P<prerelease>"
    r"(?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*)"
    r"(?:\.(?:0|[1-9]\d*|\d*[A-Za-z-][0-9A-Za-z-]*))*"
    r"))?"
    r"(?:\+(?P<build>[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?$",
    re.ASCII
)


class VersionValidationError(ValueError):
    """Raised when a tag/version string fails normalization."""


def packaging_parser(description: str | None) -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=description)
    parser.add_argument("--tag", required=True)
    parser.add_argument("--asset-suffix", required=True)
    parser.add_argument("--runner-os", required=True)
    return parser


def fail(message: str) -> NoReturn:
    print(message, file=sys.stderr)
    raise SystemExit(1)


def parse_packaging_version(raw_tag: str) -> tuple[str, str]:
    """Return the validated SemVer without its v prefix, and the numeric core."""
    version = raw_tag.strip()
    if not version:
        raise VersionValidationError("packaging tag/version cannot be empty")
    if version[:1] in {"v", "V"}:
        version = version[1:]

    match = SEMVER_VERSION_RE.fullmatch(version)
    if match is None:
        raise VersionValidationError(
            "packaging tag/version must match Cargo semver "
            "vX.Y.Z[-PRERELEASE][+BUILD] or X.Y.Z[-PRERELEASE][+BUILD] format "
            f"(got: {raw_tag})"
        )
    return version, match["core"]
