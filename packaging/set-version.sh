#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 1 ] || [ -z "$1" ]; then
  echo "Usage: $0 <version-or-tag>" >&2
  exit 1
fi

VERSION="${1#v}"

# Update workspace package version.
sed -i.bak "s/^version = \".*\"/version = \"${VERSION}\"/" Cargo.toml
rm -f Cargo.toml.bak

# Update workspace member dependency versions (only lines with path =).
sed -i.bak "/path = /s/\(version = \)\"[^\"]*\"/\1\"${VERSION}\"/" Cargo.toml
rm -f Cargo.toml.bak

# Update version in rtk Cargo.toml.
sed -i.bak "s/^version = \".*\"/version = \"${VERSION}\"/" cmds/rtk/Cargo.toml
rm -f cmds/rtk/Cargo.toml.bak

echo "Set versions to ${VERSION}"
grep -E "^version|path = .*version" Cargo.toml cmds/rtk/Cargo.toml
