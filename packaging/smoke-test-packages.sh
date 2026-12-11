#!/usr/bin/env bash
# Installs and smoke-tests each built .deb and .rpm package inside its target
# distribution container, and checks that distribution-specific package versions
# sort strictly newer than the portable musl package.
set -euo pipefail

VERSION=""
PACKAGES_DIR=""
ARCH=""
CONTAINER_RUNTIME="${CONTAINER_RUNTIME:-}"

usage() {
  cat <<'EOF' >&2
Usage: smoke-test-packages.sh --version <version> --packages-dir <dir> --arch <amd64|arm64>
EOF
  exit 1
}

while [ "$#" -gt 0 ]; do
  case "$1" in
    --version) VERSION="${2:-}"; shift 2 ;;
    --packages-dir) PACKAGES_DIR="${2:-}"; shift 2 ;;
    --arch) ARCH="${2:-}"; shift 2 ;;
    *) usage ;;
  esac
done

[ -n "${VERSION}" ] && [ -n "${PACKAGES_DIR}" ] && [ -n "${ARCH}" ] || usage

VERSION="${VERSION#v}"
PACKAGES_DIR=$(cd -- "${PACKAGES_DIR}" && pwd)

case "${ARCH}" in
  amd64) RPM_ARCH="x86_64" ;;
  arm64) RPM_ARCH="aarch64" ;;
  *)
    echo "Unsupported arch: ${ARCH}" >&2
    exit 1
    ;;
esac

if [ -z "${CONTAINER_RUNTIME}" ]; then
  if command -v docker >/dev/null 2>&1; then
    CONTAINER_RUNTIME="docker"
  elif command -v podman >/dev/null 2>&1; then
    CONTAINER_RUNTIME="podman"
  else
    echo "Neither docker nor podman found in PATH" >&2
    exit 1
  fi
fi

MOUNT_OPTS="ro"
if [ "${CONTAINER_RUNTIME}" = "podman" ]; then
  MOUNT_OPTS="ro,Z"
fi

PORTABLE_DEB="rustanka-${VERSION}-${ARCH}.deb"
PORTABLE_RPM="rustanka-${VERSION}-1.${RPM_ARCH}.rpm"

test_deb() {
  local image="$1"
  local pkg_file="$2"
  local compare_portable="$3"

  echo "=== Smoke-testing ${pkg_file} in ${image} ==="
  "${CONTAINER_RUNTIME}" run --rm -i \
    -v "${PACKAGES_DIR}:/pkgs:${MOUNT_OPTS}" \
    -e "PKG_FILE=${pkg_file}" \
    -e "PORTABLE_PKG=${PORTABLE_DEB}" \
    -e "COMPARE_PORTABLE=${compare_portable}" \
    "${image}" \
    bash -euo pipefail -s <<'EOF'
dpkg -i "/pkgs/${PKG_FILE}"
rtk --version
rtk-jrsonnet --version
tmp=$(mktemp -d)
echo '{}' > "${tmp}/jsonnetfile.json"
echo '{ ok: 1 + 1 }' > "${tmp}/main.jsonnet"
out=$(rtk eval "${tmp}/main.jsonnet")
grep -Fq '"ok": 2' <<< "${out}"
jr_out=$(rtk-jrsonnet -e '1 + 1')
test "${jr_out}" = "2"
contents=$(dpkg -c "/pkgs/${PKG_FILE}")
grep -Fq 'usr/share/doc/rustanka/LICENSE' <<< "${contents}"

if [ "${COMPARE_PORTABLE}" = "true" ]; then
  portable_ver=$(dpkg-deb -f "/pkgs/${PORTABLE_PKG}" Version)
  distro_ver=$(dpkg-deb -f "/pkgs/${PKG_FILE}" Version)
  echo "Checking DEB version precedence: ${distro_ver} > ${portable_ver}"
  dpkg --compare-versions "${distro_ver}" gt "${portable_ver}"
fi
EOF
}

test_rpm() {
  local image="$1"
  local pkg_file="$2"
  local compare_portable="$3"

  echo "=== Smoke-testing ${pkg_file} in ${image} ==="
  "${CONTAINER_RUNTIME}" run --rm -i \
    -v "${PACKAGES_DIR}:/pkgs:${MOUNT_OPTS}" \
    -e "PKG_FILE=${pkg_file}" \
    -e "PORTABLE_PKG=${PORTABLE_RPM}" \
    -e "COMPARE_PORTABLE=${compare_portable}" \
    "${image}" \
    bash -euo pipefail -s <<'EOF'
# Packages are GPG-signed later by sync-linux-packages / package-publish;
# RPM 6 (Fedora 45+) rejects unsigned packages without --nosignature.
rpm -i --nosignature "/pkgs/${PKG_FILE}"
rtk --version
rtk-jrsonnet --version
tmp=$(mktemp -d)
echo '{}' > "${tmp}/jsonnetfile.json"
echo '{ ok: 1 + 1 }' > "${tmp}/main.jsonnet"
out=$(rtk eval "${tmp}/main.jsonnet")
grep -Fq '"ok": 2' <<< "${out}"
jr_out=$(rtk-jrsonnet -e '1 + 1')
test "${jr_out}" = "2"
contents=$(rpm -qlp --nosignature "/pkgs/${PKG_FILE}")
grep -Fq '/usr/share/doc/rustanka/LICENSE' <<< "${contents}"

if [ "${COMPARE_PORTABLE}" = "true" ]; then
  portable_evr=$(rpm -qp --nosignature --qf '%{VERSION}-%{RELEASE}' "/pkgs/${PORTABLE_PKG}")
  distro_evr=$(rpm -qp --nosignature --qf '%{VERSION}-%{RELEASE}' "/pkgs/${PKG_FILE}")
  echo "Checking RPM version precedence: ${distro_evr} > ${portable_evr}"
  cmp=$(rpm --eval "%{lua:print(rpm.vercmp(\"${distro_evr}\", \"${portable_evr}\"))}")
  test "${cmp}" -gt 0
fi
EOF
}

# Portable musl packages tested on baseline Debian and Fedora containers.
test_deb "docker.io/library/debian:12" "${PORTABLE_DEB}" "false"
test_rpm "registry.fedoraproject.org/fedora:44" "${PORTABLE_RPM}" "false"

# Distribution-specific glibc DEB packages.
test_deb "docker.io/library/debian:12" "rustanka-${VERSION}-${ARCH}-debian-12.deb" "true"
test_deb "docker.io/library/debian:13" "rustanka-${VERSION}-${ARCH}-debian-13.deb" "true"
test_deb "docker.io/library/ubuntu:24.04" "rustanka-${VERSION}-${ARCH}-ubuntu-24.04.deb" "true"
test_deb "docker.io/library/ubuntu:26.04" "rustanka-${VERSION}-${ARCH}-ubuntu-26.04.deb" "true"

# Distribution-specific glibc RPM packages.
test_rpm "registry.fedoraproject.org/fedora:44" "rustanka-${VERSION}-1.${RPM_ARCH}-fedora-44.rpm" "true"
test_rpm "registry.fedoraproject.org/fedora:45" "rustanka-${VERSION}-1.${RPM_ARCH}-fedora-45.rpm" "true"

echo "All ${ARCH} package smoke tests passed!"
