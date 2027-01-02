#!/usr/bin/env python3
"""Normalize packaging versions for verification workflows."""

from __future__ import annotations

import sys

from release_versioning import VersionValidationError, fail, parse_packaging_version


def main() -> int:
    args = sys.argv[1:]
    if len(args) != 1:
        fail("usage: normalize_packaging_tag.py <tag-or-version>")

    try:
        version, _ = parse_packaging_version(args[0])
    except VersionValidationError as exc:
        fail(str(exc))

    print(f"v{version}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
