#!/usr/bin/env bash
set -euo pipefail

# Package a standalone Bitmunk release tarball containing:
#   bin/bitmunk (offline self-hosted compiler), bin/acorn (standalone package manager)
#   optional bin/bitmunk-core (pure-Bitmunk proof checker), bin/bmdock, bin/bitmunk-stage0
#   lib/libbitmunk_core.a, lib/libbitmunk_rt.a, lib/libbitmunk_ai.a (+ optional lib/musl/*)
#   include/bitmunk_{core,os,crypto,net,ai}.h
#   README.md, CHANGELOG.md
#
# Usage:
#   scripts/package-release.sh <version-tag> <target-triple> [out-dir] [bin-dir] [lib-dir]

VERSION="${1:?usage: package-release.sh <version-tag> <target-triple> [out-dir] [bin-dir] [lib-dir]}"
TARGET="${2:?usage: package-release.sh <version-tag> <target-triple> [out-dir] [bin-dir] [lib-dir]}"
OUT_DIR="${3:-dist}"
BIN_DIR="${4:-bin}"
LIB_DIR="${5:-lib}"

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

INC_DIR="core/include"
HEADERS=(
  "bitmunk_core.h"
  "bitmunk_os.h"
  "bitmunk_crypto.h"
  "bitmunk_net.h"
  "bitmunk_ai.h"
)

for required in \
  "${BIN_DIR}/bitmunk" \
  "${BIN_DIR}/acorn" \
  "${LIB_DIR}/libbitmunk_core.a" \
  "${LIB_DIR}/libbitmunk_rt.a" \
  "${LIB_DIR}/libbitmunk_ai.a"
do
  if [[ ! -f "$required" ]]; then
    echo "error: missing required build artifact: $required" >&2
    exit 1
  fi
done
for hdr in "${HEADERS[@]}"; do
  if [[ ! -f "${INC_DIR}/${hdr}" ]]; then
    echo "error: missing required header: ${INC_DIR}/${hdr}" >&2
    exit 1
  fi
done

ARCHIVE_BASE="bitmunk-${VERSION}-${TARGET}"
STAGE_DIR="$(mktemp -d)"
trap 'rm -rf "$STAGE_DIR"' EXIT

PKG_DIR="${STAGE_DIR}/${ARCHIVE_BASE}"
mkdir -p "${PKG_DIR}/bin" "${PKG_DIR}/lib" "${PKG_DIR}/include"

cp "${BIN_DIR}/bitmunk" "${PKG_DIR}/bin/bitmunk"
chmod 0755 "${PKG_DIR}/bin/bitmunk"
cp "${BIN_DIR}/acorn" "${PKG_DIR}/bin/acorn"
chmod 0755 "${PKG_DIR}/bin/acorn"

BINS_TO_STRIP=("${PKG_DIR}/bin/bitmunk" "${PKG_DIR}/bin/acorn")
if [[ -f "${BIN_DIR}/bitmunk-core" ]]; then
  cp "${BIN_DIR}/bitmunk-core" "${PKG_DIR}/bin/bitmunk-core"
  chmod 0755 "${PKG_DIR}/bin/bitmunk-core"
  BINS_TO_STRIP+=("${PKG_DIR}/bin/bitmunk-core")
fi
if [[ -f "${BIN_DIR}/bitmunk-stage0" ]]; then
  cp "${BIN_DIR}/bitmunk-stage0" "${PKG_DIR}/bin/bitmunk-stage0"
  chmod 0755 "${PKG_DIR}/bin/bitmunk-stage0"
  BINS_TO_STRIP+=("${PKG_DIR}/bin/bitmunk-stage0")
fi
if [[ -f "${BIN_DIR}/bmdock" ]]; then
  cp "${BIN_DIR}/bmdock" "${PKG_DIR}/bin/bmdock"
  chmod 0755 "${PKG_DIR}/bin/bmdock"
  BINS_TO_STRIP+=("${PKG_DIR}/bin/bmdock")
fi

# Strip debug info from CLI executables when running on a matching host toolchain;
# never strip static archives (libbitmunk_*.a) so linker symbol tables stay intact.
if command -v strip >/dev/null 2>&1; then
  case "$TARGET" in
    *apple-darwin*)
      if [[ "$(uname -s)" == "Darwin" ]]; then
        strip -x "${BINS_TO_STRIP[@]}" || true
      fi
      ;;
    *linux*)
      if [[ "$(uname -s)" == "Linux" ]]; then
        strip --strip-unneeded "${BINS_TO_STRIP[@]}" || true
      fi
      ;;
  esac
fi

cp "${LIB_DIR}/libbitmunk_core.a" "${PKG_DIR}/lib/libbitmunk_core.a"
cp "${LIB_DIR}/libbitmunk_rt.a" "${PKG_DIR}/lib/libbitmunk_rt.a"
cp "${LIB_DIR}/libbitmunk_ai.a" "${PKG_DIR}/lib/libbitmunk_ai.a"
if [[ -d "${LIB_DIR}/musl" ]]; then
  mkdir -p "${PKG_DIR}/lib/musl"
  for mlib in libbitmunk_core.a libbitmunk_rt.a libbitmunk_ai.a; do
    if [[ -f "${LIB_DIR}/musl/${mlib}" ]]; then
      cp "${LIB_DIR}/musl/${mlib}" "${PKG_DIR}/lib/musl/${mlib}"
    fi
  done
fi
for hdr in "${HEADERS[@]}"; do
  cp "${INC_DIR}/${hdr}" "${PKG_DIR}/include/${hdr}"
done
if [[ -d "packages" ]]; then
  mkdir -p "${PKG_DIR}/packages"
  for pkg_dir in packages/*; do
    if [[ -d "$pkg_dir" && -f "${pkg_dir}/acorn.bm" ]]; then
      pkg_name="$(basename "$pkg_dir")"
      mkdir -p "${PKG_DIR}/packages/${pkg_name}"
      cp "${pkg_dir}/acorn.bm" "${PKG_DIR}/packages/${pkg_name}/acorn.bm"
      if [[ -f "${pkg_dir}/acorn.lock.json" ]]; then
        cp "${pkg_dir}/acorn.lock.json" "${PKG_DIR}/packages/${pkg_name}/acorn.lock.json"
      fi
      if [[ -d "${pkg_dir}/src" ]]; then
        cp -R "${pkg_dir}/src" "${PKG_DIR}/packages/${pkg_name}/src"
      fi
    fi
  done
fi
cp "README.md" "${PKG_DIR}/README.md"
if [[ -f "CHANGELOG.md" ]]; then
  cp "CHANGELOG.md" "${PKG_DIR}/CHANGELOG.md"
fi

mkdir -p "$OUT_DIR"
ARCHIVE_PATH="${OUT_DIR}/${ARCHIVE_BASE}.tar.gz"
tar -C "$STAGE_DIR" -czf "$ARCHIVE_PATH" "$ARCHIVE_BASE"

echo "packaged: ${ARCHIVE_PATH}"
ls -lh "$ARCHIVE_PATH"
