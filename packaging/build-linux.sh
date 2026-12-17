#!/bin/sh
# Builds rtk and jrsonnet inside a target Linux container (Alpine for musl,
# Debian/Ubuntu/Fedora for glibc) and verifies the resulting binaries match
# the expected libc and symbolication profile.
set -eu

: "${LIBC_LABEL:?LIBC_LABEL must be set (e.g. musl or glibc2.41)}"
: "${ARCH:?ARCH must be set (amd64 or arm64)}"
: "${OUT_DIR:?OUT_DIR must be set}"

PROFILES="${PROFILES:-release symbolicated}"

case "${ARCH}" in
  amd64) RUST_ARCH="x86_64" ;;
  arm64) RUST_ARCH="aarch64" ;;
  *)
    echo "Unsupported ARCH: ${ARCH}" >&2
    exit 1
    ;;
esac

case "${LIBC_LABEL}" in
  musl)
    RUST_TARGET="${RUST_ARCH}-unknown-linux-musl"
    ;;
  glibc*)
    RUST_TARGET="${RUST_ARCH}-unknown-linux-gnu"
    ;;
  *)
    echo "Unsupported LIBC_LABEL: ${LIBC_LABEL}" >&2
    exit 1
    ;;
esac

install_build_deps() {
  if command -v apk >/dev/null 2>&1; then
    apk add --no-cache build-base musl-dev curl ca-certificates binutils
  elif command -v apt-get >/dev/null 2>&1; then
    export DEBIAN_FRONTEND=noninteractive
    apt-get update
    apt-get install -y --no-install-recommends build-essential curl ca-certificates binutils
  elif command -v dnf >/dev/null 2>&1; then
    dnf install -y gcc gcc-c++ glibc-devel binutils curl ca-certificates
  else
    echo "Unsupported container package manager" >&2
    exit 1
  fi
}

verify_container_libc() {
  case "${LIBC_LABEL}" in
    musl)
      if ! ldd --version 2>&1 | grep -qi musl; then
        echo "Expected a musl container for LIBC_LABEL=musl" >&2
        ldd --version 2>&1 || true
        exit 1
      fi
      ;;
    glibc*)
      detected_glibc=$(ldd --version | head -n 1 | grep -oE '[0-9]+\.[0-9]+$' || true)
      if [ -z "${detected_glibc}" ]; then
        echo "Could not detect glibc version from ldd --version" >&2
        ldd --version >&2 || true
        exit 1
      fi
      if [ "glibc${detected_glibc}" != "${LIBC_LABEL}" ]; then
        echo "Container ships glibc ${detected_glibc}, expected ${LIBC_LABEL}" >&2
        exit 1
      fi
      ;;
  esac
}

install_rust() {
  rust_channel=$(sed -nE 's/^[[:space:]]*channel[[:space:]]*=[[:space:]]*"([^"]+)".*/\1/p' rust-toolchain.toml)
  rust_channel="${rust_channel:-stable}"

  export PATH="${HOME}/.cargo/bin:${PATH}"

  if ! command -v rustup >/dev/null 2>&1; then
    # A fresh install already provides the native host target.
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs \
      | sh -s -- -y --profile minimal --default-toolchain "${rust_channel}" --no-modify-path
  else
    rustup toolchain install "${rust_channel}" --profile minimal --no-self-update
    rustup target add "${RUST_TARGET}"
  fi

  export RUSTUP_TOOLCHAIN="${rust_channel}"
  rustc --version
  cargo --version
}

verify_binary() {
  bin_path="$1"
  profile="$2"

  if [ "${LIBC_LABEL}" = "musl" ]; then
    if readelf -d "${bin_path}" | grep -q '(NEEDED)'; then
      echo "Expected statically linked musl binary, but ${bin_path} has dynamic dependencies:" >&2
      readelf -d "${bin_path}" | grep '(NEEDED)' >&2
      exit 1
    fi
  fi

  case "${profile}" in
    symbolicated)
      readelf --sections --wide "${bin_path}" | grep -Fq '.debug_info'
      readelf --sections --wide "${bin_path}" | grep -Fq '.symtab'
      ;;
    *)
      if readelf --sections --wide "${bin_path}" | grep -Eq '\.(debug_info|symtab)'; then
        echo "Expected stripped binary for profile ${profile}, found debug/symbol sections in ${bin_path}" >&2
        exit 1
      fi
      ;;
  esac

  "${bin_path}" --version
}

install_build_deps
verify_container_libc
install_rust

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-/tmp/cargo-target}"
if [ "${LIBC_LABEL}" = "musl" ]; then
  export RUSTFLAGS="${RUSTFLAGS:-} -C target-feature=+crt-static"
fi

# Hand build outputs back to the host user even if the build fails, so a
# failed run doesn't leave a root-owned Cargo.lock or OUT_DIR behind.
cleanup() {
  if [ -n "${HOST_UID:-}" ] && [ -n "${HOST_GID:-}" ]; then
    if [ -d "${OUT_DIR}" ]; then
      chown -R "${HOST_UID}:${HOST_GID}" "${OUT_DIR}"
    fi
    if [ -f Cargo.lock ]; then
      chown "${HOST_UID}:${HOST_GID}" Cargo.lock
    fi
  fi
}
trap cleanup EXIT

mkdir -p "${OUT_DIR}"

for profile in ${PROFILES}; do
  echo "Building rtk and jrsonnet (${profile}, ${RUST_TARGET}, ${LIBC_LABEL})..."
  cargo build --profile "${profile}" --package rtk --package jrsonnet --target "${RUST_TARGET}"

  case "${profile}" in
    symbolicated) suffix="-symbolicated" ;;
    *) suffix="" ;;
  esac

  rtk_out="${OUT_DIR}/rustanka${suffix}-linux-${LIBC_LABEL}-${ARCH}"
  jrsonnet_out="${OUT_DIR}/jrsonnet${suffix}-linux-${LIBC_LABEL}-${ARCH}"

  cp "${CARGO_TARGET_DIR}/${RUST_TARGET}/${profile}/rtk" "${rtk_out}"
  cp "${CARGO_TARGET_DIR}/${RUST_TARGET}/${profile}/jrsonnet" "${jrsonnet_out}"
  chmod 0755 "${rtk_out}" "${jrsonnet_out}"

  verify_binary "${rtk_out}" "${profile}"
  verify_binary "${jrsonnet_out}" "${profile}"

  # Free the fat-LTO build tree before the next profile links.
  rm -rf "${CARGO_TARGET_DIR:?}/${RUST_TARGET}/${profile}"
done

ls -lh "${OUT_DIR}"
