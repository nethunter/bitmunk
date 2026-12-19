#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BOOTSTRAP_DIR="$REPO_ROOT/target/bootstrap"

mkdir -p "$REPO_ROOT/lib" "$REPO_ROOT/bin" "$BOOTSTRAP_DIR"

echo "==> [1/3] Building native Bitmunk runtime (runtime/)"
cargo build --release --manifest-path "$REPO_ROOT/runtime/Cargo.toml"
cp "$REPO_ROOT/runtime/target/release/libbitmunk_rt.a" "$REPO_ROOT/lib/libbitmunk_rt.a"
cp "$REPO_ROOT/runtime/target/release/libbitmunk_ai.a" "$REPO_ROOT/lib/libbitmunk_ai.a"

echo "==> [2/3] Building frozen minimal Stage-0 bootstrap seed (stage0/)"
cargo build --release --manifest-path "$REPO_ROOT/stage0/Cargo.toml"
cp "$REPO_ROOT/stage0/target/release/bitmunk-stage0" "$REPO_ROOT/bin/bitmunk-stage0"

echo "==> [3/4] Bootstrapping self-hosted Bitmunk compiler (Stage 0 -> 1 -> 2 == 3)"
BITMUNK_HOME="$REPO_ROOT" "$REPO_ROOT/bin/bitmunk-stage0" build "$REPO_ROOT" \
    -o "$BOOTSTRAP_DIR/bitmunk-stage1"

BITMUNK_HOME="$REPO_ROOT" "$BOOTSTRAP_DIR/bitmunk-stage1" build "$REPO_ROOT" \
    -o "$BOOTSTRAP_DIR/bitmunk-stage2" \
    --emit-c "$BOOTSTRAP_DIR/stage2.c"

BITMUNK_HOME="$REPO_ROOT" "$BOOTSTRAP_DIR/bitmunk-stage2" build "$REPO_ROOT" \
    -o "$BOOTSTRAP_DIR/bitmunk-stage3" \
    --emit-c "$BOOTSTRAP_DIR/stage3.c"

diff -u "$BOOTSTRAP_DIR/stage2.c" "$BOOTSTRAP_DIR/stage3.c"
echo "    fixed-point verified: stage2.c == stage3.c"

AI_SYMS="$(nm "$BOOTSTRAP_DIR/bitmunk-stage2" | grep -c 'bm_ai_' || true)"
if [ "$AI_SYMS" != "0" ]; then
    echo "error: expected 0 bm_ai_ symbols in bitmunk-stage2, found $AI_SYMS" >&2
    exit 1
fi
echo "    zero AI symbols verified in bin/bitmunk"

echo "==> Running self-hosted inline tests (Stage 2)"
BITMUNK_HOME="$REPO_ROOT" "$BOOTSTRAP_DIR/bitmunk-stage2" test "$REPO_ROOT"

cp "$BOOTSTRAP_DIR/bitmunk-stage2" "$REPO_ROOT/bin/bitmunk"
rm -f "$REPO_ROOT/bin/acorn"

echo "==> [4/4] Building standalone Acorn package manager (acorn/)"
BITMUNK_HOME="$REPO_ROOT" "$REPO_ROOT/bin/bitmunk" build "$REPO_ROOT/acorn" \
    --release \
    -o "$REPO_ROOT/bin/acorn" \
    --emit-c "$BOOTSTRAP_DIR/acorn.c"

ACORN_AI_SYMS="$(nm "$REPO_ROOT/bin/acorn" | grep -c 'bm_ai_' || true)"
if [ "$ACORN_AI_SYMS" != "0" ]; then
    echo "error: expected 0 bm_ai_ symbols in bin/acorn, found $ACORN_AI_SYMS" >&2
    exit 1
fi
echo "    zero AI symbols verified in bin/acorn"

echo ""
echo "Bootstrap complete:"
echo "  bin/bitmunk         (offline self-hosted Bitmunk compiler)"
echo "  bin/acorn           (standalone Acorn package manager)"
echo "  bin/bitmunk-stage0  (frozen minimal Stage-0 bootstrap seed)"
echo "  lib/libbitmunk_rt.a (core native runtime)"
echo "  lib/libbitmunk_ai.a (optional AI operator runtime)"
