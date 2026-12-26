#!/bin/sh
set -eu

# Install prebuilt Bitmunk compiler (`bitmunk`) and Acorn package manager (`acorn`)
# from GitHub Releases without requiring a Rust toolchain.
#
# Usage:
#   curl -fsSL https://github.com/bitmunk-ai/bitmunk/releases/latest/download/install.sh | sh
#
# Options (via environment variables or flags):
#   BITMUNK_VERSION     Release tag to install (default: latest, e.g. v0.2.1)
#   BITMUNK_INSTALL_DIR Installation root (default: $HOME/.bitmunk)
#   BITMUNK_REPO        GitHub repository (default: bitmunk-ai/bitmunk)

REPO="${BITMUNK_REPO:-bitmunk-ai/bitmunk}"
VERSION="${BITMUNK_VERSION:-latest}"
INSTALL_DIR="${BITMUNK_INSTALL_DIR:-$HOME/.bitmunk}"

while [ "$#" -gt 0 ]; do
    case "$1" in
        --version)
            VERSION="${2:?missing value for --version}"
            shift 2
            ;;
        --dir|--prefix)
            INSTALL_DIR="${2:?missing value for $1}"
            shift 2
            ;;
        --repo)
            REPO="${2:?missing value for --repo}"
            shift 2
            ;;
        -h|--help)
            cat <<'EOF'
Install prebuilt Bitmunk compiler (`bitmunk`) and Acorn package manager (`acorn`)
from GitHub Releases without requiring a Rust toolchain.

Usage:
  curl -fsSL https://github.com/bitmunk-ai/bitmunk/releases/latest/download/install.sh | sh

Options (via environment variables or flags):
  BITMUNK_VERSION / --version <tag>   Release tag to install (default: latest, e.g. v0.2.1)
  BITMUNK_INSTALL_DIR / --dir <path>  Installation root (default: $HOME/.bitmunk)
  BITMUNK_REPO / --repo <owner/repo>  GitHub repository (default: bitmunk-ai/bitmunk)
EOF
            exit 0
            ;;
        *)
            echo "error: unknown option: $1" >&2
            exit 1
            ;;
    esac
done

need_cmd() {
    if ! command -v "$1" >/dev/null 2>&1; then
        echo "error: required command '$1' was not found" >&2
        exit 1
    fi
}

need_cmd curl
need_cmd tar
need_cmd uname

OS="$(uname -s)"
ARCH="$(uname -m)"

case "$OS" in
    Linux)
        case "$ARCH" in
            x86_64|amd64) TARGET="x86_64-unknown-linux-gnu" ;;
            aarch64|arm64) TARGET="aarch64-unknown-linux-gnu" ;;
            *)
                echo "error: unsupported Linux architecture: $ARCH" >&2
                exit 1
                ;;
        esac
        ;;
    Darwin)
        case "$ARCH" in
            arm64|aarch64) TARGET="aarch64-apple-darwin" ;;
            x86_64) TARGET="x86_64-apple-darwin" ;;
            *)
                echo "error: unsupported macOS architecture: $ARCH" >&2
                exit 1
                ;;
        esac
        ;;
    *)
        echo "error: unsupported operating system: $OS" >&2
        exit 1
        ;;
esac

if [ "$VERSION" = "latest" ]; then
    LATEST_URL="$(curl -fsSLI -o /dev/null -w '%{url_effective}' "https://github.com/${REPO}/releases/latest")"
    VERSION="${LATEST_URL##*/}"
    if [ -z "$VERSION" ] || [ "$VERSION" = "releases" ] || [ "$VERSION" = "latest" ]; then
        echo "error: could not resolve latest release tag for ${REPO}; specify BITMUNK_VERSION (e.g. v0.2.1)" >&2
        exit 1
    fi
fi

ARCHIVE="bitmunk-${VERSION}-${TARGET}.tar.gz"
BASE_URL="https://github.com/${REPO}/releases/download/${VERSION}"
ARCHIVE_URL="${BASE_URL}/${ARCHIVE}"
CHECKSUMS_URL="${BASE_URL}/SHA256SUMS.txt"

TMP_DIR="$(mktemp -d)"
cleanup() {
    rm -rf "$TMP_DIR"
}
trap cleanup EXIT INT TERM

echo "Downloading Bitmunk ${VERSION} (${TARGET})..."
curl -fsSL "$ARCHIVE_URL" -o "${TMP_DIR}/${ARCHIVE}"

if curl -fsSL "$CHECKSUMS_URL" -o "${TMP_DIR}/SHA256SUMS.txt" 2>/dev/null; then
    EXPECTED="$(awk -v file="$ARCHIVE" '$2 == file { print $1; exit }' "${TMP_DIR}/SHA256SUMS.txt")"
    if [ -n "$EXPECTED" ]; then
        if command -v sha256sum >/dev/null 2>&1; then
            ACTUAL="$(sha256sum "${TMP_DIR}/${ARCHIVE}" | awk '{ print $1 }')"
        elif command -v shasum >/dev/null 2>&1; then
            ACTUAL="$(shasum -a 256 "${TMP_DIR}/${ARCHIVE}" | awk '{ print $1 }')"
        else
            ACTUAL=""
        fi
        if [ -n "$ACTUAL" ] && [ "$ACTUAL" != "$EXPECTED" ]; then
            echo "error: SHA-256 mismatch for ${ARCHIVE}" >&2
            echo "  expected: ${EXPECTED}" >&2
            echo "  actual:   ${ACTUAL}" >&2
            exit 1
        fi
        if [ -n "$ACTUAL" ]; then
            echo "Verified SHA-256 checksum."
        fi
    fi
fi

tar -xzf "${TMP_DIR}/${ARCHIVE}" -C "$TMP_DIR"
EXTRACTED="${TMP_DIR}/bitmunk-${VERSION}-${TARGET}"

mkdir -p "${INSTALL_DIR}"
rm -rf "${INSTALL_DIR}/bin" "${INSTALL_DIR}/lib" "${INSTALL_DIR}/include"
cp -PR "${EXTRACTED}/bin" "${INSTALL_DIR}/bin"
cp -R "${EXTRACTED}/lib" "${INSTALL_DIR}/lib"
cp -R "${EXTRACTED}/include" "${INSTALL_DIR}/include"
if [ -d "${EXTRACTED}/packages" ]; then
    rm -rf "${INSTALL_DIR}/packages"
    cp -R "${EXTRACTED}/packages" "${INSTALL_DIR}/packages"
fi
if [ -f "${EXTRACTED}/README.md" ]; then
    cp "${EXTRACTED}/README.md" "${INSTALL_DIR}/README.md"
fi
chmod 0755 "${INSTALL_DIR}/bin/bitmunk"
if [ -f "${INSTALL_DIR}/bin/acorn" ] && [ ! -L "${INSTALL_DIR}/bin/acorn" ]; then
    chmod 0755 "${INSTALL_DIR}/bin/acorn"
fi
if [ -f "${INSTALL_DIR}/bin/bitmunk-core" ]; then
    chmod 0755 "${INSTALL_DIR}/bin/bitmunk-core"
fi
if [ -f "${INSTALL_DIR}/bin/bitmunk-stage0" ]; then
    chmod 0755 "${INSTALL_DIR}/bin/bitmunk-stage0"
fi
if [ -f "${INSTALL_DIR}/bin/bmdock" ]; then
    chmod 0755 "${INSTALL_DIR}/bin/bmdock"
fi

echo ""
echo "Installed Bitmunk ${VERSION} to ${INSTALL_DIR}"
echo "  bitmunk:  ${INSTALL_DIR}/bin/bitmunk (offline self-hosted)"
echo "  acorn:    ${INSTALL_DIR}/bin/acorn (standalone package manager)"
if [ -f "${INSTALL_DIR}/bin/bitmunk-core" ]; then
    echo "  verifier: ${INSTALL_DIR}/bin/bitmunk-core (pure-Bitmunk proof checker)"
fi
if [ -f "${INSTALL_DIR}/bin/bmdock" ]; then
    echo "  bmdock:   ${INSTALL_DIR}/bin/bmdock"
fi
if [ -f "${INSTALL_DIR}/bin/bitmunk-stage0" ]; then
    echo "  stage0:   ${INSTALL_DIR}/bin/bitmunk-stage0"
fi

case ":${PATH}:" in
    *":${INSTALL_DIR}/bin:"*) ;;
    *)
        echo ""
        echo "Add Bitmunk to your PATH:"
        echo "  export PATH=\"${INSTALL_DIR}/bin:\$PATH\""
        ;;
esac

if ! command -v clang >/dev/null 2>&1; then
    echo ""
    echo "Note: 'clang' was not found in PATH. Bitmunk requires clang to link native binaries:"
    if [ "$OS" = "Darwin" ]; then
        echo "  xcode-select --install"
    else
        echo "  sudo apt-get install clang   # Debian / Ubuntu"
    fi
fi
