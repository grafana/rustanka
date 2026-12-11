#!/usr/bin/env bash
# Builds portable (musl) and distribution-specific (glibc) .deb and .rpm
# packages for Rustanka (rtk) using nfpm, matching the naming and versioning
# rules expected by sync-linux-packages / package-publish in deployment_tools.
set -euo pipefail

SCRIPT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
REPO_ROOT=$(cd -- "${SCRIPT_DIR}/.." && pwd)

VERSION=""
BINARIES_DIR=""
OUTPUT_DIR=""
ARCHES="amd64,arm64"
NFPM_BIN="${NFPM_BIN:-nfpm}"

usage() {
  cat <<'EOF' >&2
Usage: build-packages.sh --version <version> --binaries-dir <dir> --output-dir <dir> [--arches amd64,arm64] [--nfpm <path>]
EOF
  exit 1
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --version) VERSION="${2:-}"; shift 2 ;;
    --binaries-dir) BINARIES_DIR="${2:-}"; shift 2 ;;
    --output-dir) OUTPUT_DIR="${2:-}"; shift 2 ;;
    --arches) ARCHES="${2:-}"; shift 2 ;;
    --nfpm) NFPM_BIN="${2:-}"; shift 2 ;;
    *) usage ;;
  esac
done

[ -n "${VERSION}" ] && [ -n "${BINARIES_DIR}" ] && [ -n "${OUTPUT_DIR}" ] || usage

VERSION="${VERSION#v}"
LICENSE_FILE="${REPO_ROOT}/LICENSE"
if [ ! -f "${LICENSE_FILE}" ]; then
  echo "LICENSE file not found at ${LICENSE_FILE}" >&2
  exit 1
fi

mkdir -p "${OUTPUT_DIR}"
WORK_DIR=$(mktemp -d)
trap 'rm -rf "${WORK_DIR}"' EXIT

# Distro-specific packages must sort newer than the portable musl package so
# clients that configure a distribution release repository prefer the glibc
# build:
#   - deb: <version>+<metadata> (e.g. 0.3.2+deb13 > 0.3.2)
#   - rpm: release 1.<dist> (e.g. 0.3.2-1.fc44 > 0.3.2-1)
#
# Asset filenames for distribution-specific packages must end in
# -<distribution>-<release>.(deb|rpm) so package-publish routes them to the
# distribution release's repository.
build_pkg() {
  local pkg_type="$1"
  local arch="$2"
  local libc_label="$3"
  local version_metadata="$4"
  local release="$5"
  local output_file="$6"
  shift 6
  local deps=("$@")

  local rtk_bin="${BINARIES_DIR}/rustanka-linux-${libc_label}-${arch}"
  local jrsonnet_bin="${BINARIES_DIR}/jrsonnet-linux-${libc_label}-${arch}"
  if [ ! -f "${rtk_bin}" ]; then
    echo "Missing binary: ${rtk_bin}" >&2
    exit 1
  fi
  if [ ! -f "${jrsonnet_bin}" ]; then
    echo "Missing binary: ${jrsonnet_bin}" >&2
    exit 1
  fi

  local cfg="${WORK_DIR}/nfpm-${pkg_type}-${arch}-${libc_label}.yaml"
  {
    cat <<EOF
name: rustanka
arch: ${arch}
platform: linux
version: ${VERSION}
section: utils
priority: optional
maintainer: Grafana Labs <engineering@grafana.com>
vendor: Grafana Labs
homepage: https://github.com/grafana/rustanka
license: MIT
description: |
  Rust implementation of Tanka (rtk)
  Rustanka (rtk) is a fast, drop-in replacement for Grafana Tanka (tk),
  providing Jsonnet-based Kubernetes configuration management.
contents:
  - src: ${rtk_bin}
    dst: /usr/bin/rtk
    file_info:
      mode: 0755
  - src: ${jrsonnet_bin}
    dst: /usr/bin/rtk-jrsonnet
    file_info:
      mode: 0755
  - src: ${LICENSE_FILE}
    dst: /usr/share/doc/rustanka/LICENSE
    file_info:
      mode: 0644
recommends:
  - ca-certificates
EOF
    if [ -n "${version_metadata}" ]; then
      printf 'version_metadata: "%s"\n' "${version_metadata}"
    fi
    if [ -n "${release}" ]; then
      printf 'release: "%s"\n' "${release}"
    fi
    if [ "${#deps[@]}" -gt 0 ]; then
      echo "depends:"
      for dep in "${deps[@]}"; do
        printf '  - "%s"\n' "${dep}"
      done
    fi
  } > "${cfg}"

  echo "Packaging ${output_file} (from ${rtk_bin}, ${jrsonnet_bin})"
  "${NFPM_BIN}" package -f "${cfg}" -p "${pkg_type}" -t "${OUTPUT_DIR}/${output_file}"
}

IFS=',' read -r -a ARCH_LIST <<< "${ARCHES}"

for arch in "${ARCH_LIST[@]}"; do
  case "${arch}" in
    amd64) rpm_arch="x86_64" ;;
    arm64) rpm_arch="aarch64" ;;
    *)
      echo "Unsupported arch: ${arch}" >&2
      exit 1
      ;;
  esac

  # Portable musl packages (main repositories: stable / rpm).
  build_pkg deb "${arch}" musl "" "" \
    "rustanka-${VERSION}-${arch}.deb"
  build_pkg rpm "${arch}" musl "" "1" \
    "rustanka-${VERSION}-1.${rpm_arch}.rpm"

  # Distribution-specific glibc DEB packages.
  build_pkg deb "${arch}" glibc2.36 "deb12" "" \
    "rustanka-${VERSION}-${arch}-debian-12.deb" \
    "libc6 (>= 2.36)" "libgcc-s1"
  build_pkg deb "${arch}" glibc2.41 "deb13" "" \
    "rustanka-${VERSION}-${arch}-debian-13.deb" \
    "libc6 (>= 2.41)" "libgcc-s1"
  build_pkg deb "${arch}" glibc2.39 "ubuntu24.04" "" \
    "rustanka-${VERSION}-${arch}-ubuntu-24.04.deb" \
    "libc6 (>= 2.39)" "libgcc-s1"
  build_pkg deb "${arch}" glibc2.43 "ubuntu26.04" "" \
    "rustanka-${VERSION}-${arch}-ubuntu-26.04.deb" \
    "libc6 (>= 2.43)" "libgcc-s1"

  # Distribution-specific glibc RPM packages.
  build_pkg rpm "${arch}" glibc2.43 "" "1.fc44" \
    "rustanka-${VERSION}-1.${rpm_arch}-fedora-44.rpm" \
    "glibc >= 2.43" "libgcc"
  build_pkg rpm "${arch}" glibc2.44 "" "1.fc45" \
    "rustanka-${VERSION}-1.${rpm_arch}-fedora-45.rpm" \
    "glibc >= 2.44" "libgcc"
done

ls -lh "${OUTPUT_DIR}"
