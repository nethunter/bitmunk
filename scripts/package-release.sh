#!/usr/bin/env bash
set -euo pipefail

# Package a standalone Bitmunk release tarball containing:
#   bin/bitmunk, bin/acorn
#   lib/libbitmunk_rt.a, lib/libbitmunk_ai.a
#   include/bitmunk_rt.h, include/bitmunk_ai.h
#   README.md
#
# Usage:
#   scripts/package-release.sh <version-tag> <target-triple> [out-dir] [target-dir]

VERSION="${1:?usage: package-release.sh <version-tag> <target-triple> [out-dir] [target-dir]}"
TARGET="${2:?usage: package-release.sh <version-tag> <target-triple> [out-dir] [target-dir]}"
OUT_DIR="${3:-dist}"
BUILD_DIR="${4:-target/${TARGET}/release}"

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

for required in \
  "${BUILD_DIR}/bitmunk" \
  "${BUILD_DIR}/acorn" \
  "${BUILD_DIR}/libbitmunk_rt.a" \
  "${BUILD_DIR}/libbitmunk_ai.a" \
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

cp "${BUILD_DIR}/bitmunk" "${PKG_DIR}/bin/bitmunk"
cp "${BUILD_DIR}/acorn" "${PKG_DIR}/bin/acorn"
chmod 0755 "${PKG_DIR}/bin/bitmunk" "${PKG_DIR}/bin/acorn"

# Strip debug info from CLI executables when running on a matching host toolchain;
# never strip static archives (libbitmunk_*.a) so linker symbol tables stay intact.
if command -v strip >/dev/null 2>&1; then
  case "$TARGET" in
    *apple-darwin*)
      if [[ "$(uname -s)" == "Darwin" ]]; then
        strip -x "${PKG_DIR}/bin/bitmunk" "${PKG_DIR}/bin/acorn" || true
      fi
      ;;
    *linux*)
      if [[ "$(uname -s)" == "Linux" ]]; then
        strip --strip-unneeded "${PKG_DIR}/bin/bitmunk" "${PKG_DIR}/bin/acorn" || true
      fi
      ;;
  esac
fi

cp "${BUILD_DIR}/libbitmunk_rt.a" "${PKG_DIR}/lib/libbitmunk_rt.a"
cp "${BUILD_DIR}/libbitmunk_ai.a" "${PKG_DIR}/lib/libbitmunk_ai.a"
cp "include/bitmunk_rt.h" "${PKG_DIR}/include/bitmunk_rt.h"
cp "include/bitmunk_ai.h" "${PKG_DIR}/include/bitmunk_ai.h"
cp "README.md" "${PKG_DIR}/README.md"

mkdir -p "$OUT_DIR"
ARCHIVE_PATH="${OUT_DIR}/${ARCHIVE_BASE}.tar.gz"
tar -C "$STAGE_DIR" -czf "$ARCHIVE_PATH" "$ARCHIVE_BASE"

echo "packaged: ${ARCHIVE_PATH}"
ls -lh "$ARCHIVE_PATH"
