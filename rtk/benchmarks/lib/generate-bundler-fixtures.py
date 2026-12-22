#!/usr/bin/env python3
"""Generate offline projects for the bundler benchmark."""

import argparse
import base64
import hashlib
import json
from pathlib import Path


def write_jsonnetfile(path, dependencies):
    contents = {"version": 1, "dependencies": dependencies, "legacyImports": False}
    path.write_text(json.dumps(contents, indent=2) + "\n")


def locked_project(project, packages):
    contents = b"// " + b"x" * 4092 + b"\n"
    files_per_package = 8
    checksum = base64.b64encode(
        hashlib.sha256(contents * files_per_package).digest()
    ).decode("ascii")
    dependencies = []
    locks = []
    for index in range(packages):
        key = f"example.invalid/bench/package-{index:03}"
        package = project / "vendor" / key
        package.mkdir(parents=True)
        for file in range(files_per_package):
            (package / f"{file}.libsonnet").write_bytes(contents)
        source = {"git": {"remote": f"https://{key}.git", "subdir": ""}}
        dependencies.append({"source": source, "version": "main"})
        locks.append({"source": source, "version": "1" * 40, "sum": checksum})
    write_jsonnetfile(project / "jsonnetfile.json", dependencies)
    write_jsonnetfile(project / "jsonnetfile.lock.json", locks)


def rewrite_project(project, files):
    (project / "vendor").mkdir(parents=True)
    (project / "lib").mkdir()
    # Keep the originals outside the project walk so rewrite leaves them intact.
    originals = project.with_name(f"{project.name}-input")
    originals.mkdir()
    for file in range(files):
        (originals / f"{file:03}.libsonnet").write_text(
            "local package = import 'package/main.libsonnet';\npackage\n"
        )
    write_jsonnetfile(project / "jsonnetfile.lock.json", [{
        "source": {"git": {
            "remote": "https://example.invalid/bench/package.git",
            "subdir": "",
        }},
        "version": "1" * 40,
    }])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("destination", type=Path)
    root = parser.parse_args().destination
    for packages in (16, 128):
        locked_project(root / f"locked-{packages}", packages)
    for files in (32, 256):
        rewrite_project(root / f"rewrite-{files}", files)
