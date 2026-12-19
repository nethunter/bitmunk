#!/usr/bin/env bash
set -euo pipefail

# Package a standalone Bitmunk release tarball containing:
#   bin/bitmunk (offline self-hosted compiler), bin/acorn (standalone package manager)
#   optional bin/bmdock, optional bin/bitmunk-stage0
#   lib/libbitmunk_rt.a, lib/libbitmunk_ai.a (+ optional lib/musl/*)
#   include/bitmunk_rt.h, include/bitmunk_ai.h
#   README.md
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

for required in \
  "${BIN_DIR}/bitmunk" \
  "${BIN_DIR}/acorn" \
  "${LIB_DIR}/libbitmunk_rt.a" \
  "${LIB_DIR}/libbitmunk_ai.a" \
  "include/bitmunk_rt.h" \
  "include/bitmunk_ai.h"
do
  if [[ ! -f "$required" ]]; then
    echo "error: missing required build artifact: $required" >&2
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

cp "${LIB_DIR}/libbitmunk_rt.a" "${PKG_DIR}/lib/libbitmunk_rt.a"
cp "${LIB_DIR}/libbitmunk_ai.a" "${PKG_DIR}/lib/libbitmunk_ai.a"
if [[ -f "${LIB_DIR}/musl/libbitmunk_rt.a" ]]; then
  mkdir -p "${PKG_DIR}/lib/musl"
  cp "${LIB_DIR}/musl/libbitmunk_rt.a" "${PKG_DIR}/lib/musl/libbitmunk_rt.a"
  if [[ -f "${LIB_DIR}/musl/libbitmunk_ai.a" ]]; then
    cp "${LIB_DIR}/musl/libbitmunk_ai.a" "${PKG_DIR}/lib/musl/libbitmunk_ai.a"
  fi
fi
cp "include/bitmunk_rt.h" "${PKG_DIR}/include/bitmunk_rt.h"
cp "include/bitmunk_ai.h" "${PKG_DIR}/include/bitmunk_ai.h"
cp "README.md" "${PKG_DIR}/README.md"

mkdir -p "$OUT_DIR"
ARCHIVE_PATH="${OUT_DIR}/${ARCHIVE_BASE}.tar.gz"
tar -C "$STAGE_DIR" -czf "$ARCHIVE_PATH" "$ARCHIVE_BASE"

echo "packaged: ${ARCHIVE_PATH}"
ls -lh "$ARCHIVE_PATH"
