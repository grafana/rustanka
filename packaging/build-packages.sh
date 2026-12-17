#!/usr/bin/env bash
# Builds portable (musl) and distribution-specific (glibc) .deb and .rpm
# packages for Rustanka (rtk) using nfpm, matching the naming and versioning
# rules expected by sync-linux-packages / package-publish. Targets are listed
# in distros.json.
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
  local arch="$1" pkg_type="$2" libc_label="$3" version_metadata="$4" release="$5" deps_list="$6" output_file="$7"
  local deps
  IFS=';' read -r -a deps <<< "${deps_list}"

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

  # One '|'-separated row per target: type, libc, version_metadata, release,
  # ';'-separated depends, output filename.
  targets=$(jq -r --arg version "${VERSION}" --arg arch "${arch}" --arg rpm_arch "${rpm_arch}" '
    .[] | (if .distro then "-\(.distro)" else "" end) as $suffix
    | [.type, .libc, .version_metadata // "", .release // "", (.depends // [] | join(";")),
       if .type == "deb" then "rustanka-\($version)-\($arch)\($suffix).deb"
       else "rustanka-\($version)-1.\($rpm_arch)\($suffix).rpm" end]
    | join("|")' "${SCRIPT_DIR}/distros.json")
  while IFS='|' read -r -u 3 pkg_type libc_label version_metadata release deps_list output_file; do
    build_pkg "${arch}" "${pkg_type}" "${libc_label}" "${version_metadata}" "${release}" "${deps_list}" "${output_file}"
  done 3<<< "${targets}"
done

ls -lh "${OUTPUT_DIR}"
