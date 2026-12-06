#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-only
"""Check the pinned Artix SDK's elogind inputs, not system or Rust dependencies."""

import re
import subprocess
import sys
from pathlib import Path


# Preserve these upstream terms. New or changed inputs require a license review.
EXCEPTIONS = {
    "src/basic/linux/btrfs.h": "GPL-2.0 WITH Linux-syscall-note",
    "src/basic/linux/btrfs_tree.h": "GPL-2.0 WITH Linux-syscall-note",
    "src/basic/linux/if.h": "GPL-2.0+ WITH Linux-syscall-note",
    "src/basic/linux/libc-compat.h": "GPL-2.0 WITH Linux-syscall-note",
    "src/basic/linux/magic.h": "GPL-2.0 WITH Linux-syscall-note",
    "src/basic/linux/stddef.h": "GPL-2.0 WITH Linux-syscall-note",
    "src/basic/sparse-endian.h": "MIT",
    "src/basic/siphash24.c": "CC0-1.0",
    "src/basic/siphash24.h": "CC0-1.0",
    "src/basic/MurmurHash2.c": "LicenseRef-murmurhash2-public-domain",
    "src/basic/MurmurHash2.h": "LicenseRef-murmurhash2-public-domain",
    "src/fundamental/sha1-fundamental.c": "LicenseRef-alg-sha1-public-domain",
    "src/fundamental/sha1-fundamental.h": "LicenseRef-alg-sha1-public-domain",
}
GPL = "GPL-3.0-only"
SPDX = re.compile(r"SPDX-License-Identifier: ([^\n]+)")
LGPL = re.compile(r"\bLGPL\b|Lesser\s+General\s+Public", re.IGNORECASE)


def license_ok(path, expected):
    text = path.read_text()
    tags = {tag.removesuffix("*/").strip() for tag in SPDX.findall(text)}
    if LGPL.search(text):
        return False
    if tags:
        return tags == {expected}
    # A few upstream inputs have a prose-only notice, converted by patch 0004.
    return expected == GPL and bool(re.search(
        r"under the terms of the GNU General Public\s+License as published by\s+"
        r"the Free Software Foundation; version 3 of the License\.", text
    ))


def main(source, build, stage):
    def ninja(*args):
        return subprocess.check_output(["ninja", "-t", *args], cwd=build, text=True)

    # Ninja's dependency log covers headers and sources of the object files
    # feeding the two DSOs, including members of their static archives.
    targets = ("libelogind.so.0.40.0", "libnss_elogind.so.2")
    objects = [name for name in ninja("inputs", *targets).splitlines() if name.endswith(".o")]
    if not objects:
        sys.exit("missing C objects in the Ninja inputs for the SDK")
    deps = ninja("deps", *objects)
    logged = set(re.findall(r"(?m)^(.+): #deps \d+, deps mtime \d+ \(VALID\)$", deps))
    if set(objects) != logged:
        sys.exit("missing or stale C dependency records for the SDK")
    required = ("src/libelogind/sd-bus/bus-creds.c", "src/nss-elogind/nss-elogind.c")
    paths = {(build / line.strip()).resolve() for line in deps.splitlines() if line.startswith("    ")}
    inputs = {path.relative_to(source).as_posix() for path in paths if path.is_relative_to(source)}
    if not set(required) <= inputs:
        sys.exit("missing libelogind/NSS input traces in the Ninja dependency log")
    # License-bearing inputs outside the C depfiles.
    inputs.update(("src/basic/filesystems-gperf.gperf", "src/libelogind/libelogind.sym",
                   "src/nss-elogind/nss-elogind.sym"))
    errors = []
    for name in sorted(inputs):
        path = source / name
        if name == "src/basic/musl_missing.h":
            ok = "Public Domain; no warranties whatsoever." in path.read_text()
        else:
            ok = license_ok(path, EXCEPTIONS.get(name, GPL))
        if not ok:
            errors.append(f"unreviewed license in elogind build input: {name}")

    headers = sorted((stage / "usr/include/elogind/systemd").glob("*.h"))
    if not {"sd-bus.h", "sd-login.h", "sd-gpt.h"} <= {path.name for path in headers}:
        errors.append("missing public elogind headers in the SDK stage")
    for path in headers:
        if not license_ok(path, GPL):
            errors.append(f"SDK header does not carry only the GPLv3 notice: {path.name}")
    if errors:
        sys.exit("\n".join(errors))
    print(f"Verified licenses of {len(inputs)} elogind build inputs and {len(headers)} staged headers")


if __name__ == "__main__":
    main(*(Path(arg).resolve() for arg in sys.argv[1:]))
