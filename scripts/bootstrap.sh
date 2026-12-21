#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BOOTSTRAP_DIR="$REPO_ROOT/target/bootstrap"
COMPILER_DIR="$REPO_ROOT/core/compiler"
ACORN_DIR="$REPO_ROOT/core/acorn"
VERIFIER_DIR="$REPO_ROOT/core/verifier"

mkdir -p "$REPO_ROOT/lib" "$REPO_ROOT/bin" "$BOOTSTRAP_DIR"

echo "==> [1/5] Building modular native Bitmunk runtime (core/runtime/)"
cargo build --release --manifest-path "$REPO_ROOT/core/runtime/Cargo.toml"
cp "$REPO_ROOT/core/runtime/target/release/libbitmunk_core.a" "$REPO_ROOT/lib/libbitmunk_core.a"
cp "$REPO_ROOT/core/runtime/target/release/libbitmunk_rt.a" "$REPO_ROOT/lib/libbitmunk_rt.a"
cp "$REPO_ROOT/core/runtime/target/release/libbitmunk_ai.a" "$REPO_ROOT/lib/libbitmunk_ai.a"

echo "==> [2/5] Building frozen minimal Stage-0 bootstrap seed (core/stage0/)"
cargo build --release --manifest-path "$REPO_ROOT/core/stage0/Cargo.toml"
cp "$REPO_ROOT/core/stage0/target/release/bitmunk-stage0" "$REPO_ROOT/bin/bitmunk-stage0"

echo "==> [3/5] Bootstrapping self-hosted Bitmunk compiler (core/compiler/: Stage 0 -> 1 -> 2 == 3)"
BITMUNK_HOME="$REPO_ROOT" "$REPO_ROOT/bin/bitmunk-stage0" build "$COMPILER_DIR" \
    -o "$BOOTSTRAP_DIR/bitmunk-stage1"

BITMUNK_HOME="$REPO_ROOT" "$BOOTSTRAP_DIR/bitmunk-stage1" build "$COMPILER_DIR" \
    -o "$BOOTSTRAP_DIR/bitmunk-stage2" \
    --emit-c "$BOOTSTRAP_DIR/stage2.c"

BITMUNK_HOME="$REPO_ROOT" "$BOOTSTRAP_DIR/bitmunk-stage2" build "$COMPILER_DIR" \
    -o "$BOOTSTRAP_DIR/bitmunk-stage3" \
    --emit-c "$BOOTSTRAP_DIR/stage3.c"

diff -u "$BOOTSTRAP_DIR/stage2.c" "$BOOTSTRAP_DIR/stage3.c"
echo "    fixed-point verified: stage2.c == stage3.c"

BAD_SYMS="$(nm "$BOOTSTRAP_DIR/bitmunk-stage2" | grep -Ec 'bm_ai_|bm_http_|bm_par_run|bm_race_run|reqwest|tokio' || true)"
if [ "$BAD_SYMS" != "0" ]; then
    echo "error: expected 0 AI/http/par/reqwest/tokio symbols in bitmunk-stage2, found $BAD_SYMS" >&2
    exit 1
fi
echo "    zero AI/http/par/reqwest/tokio symbols verified in bin/bitmunk"

echo "==> Running self-hosted inline tests (Stage 2)"
BITMUNK_HOME="$REPO_ROOT" "$BOOTSTRAP_DIR/bitmunk-stage2" test "$COMPILER_DIR"

cp "$BOOTSTRAP_DIR/bitmunk-stage2" "$REPO_ROOT/bin/bitmunk"
rm -f "$REPO_ROOT/bin/acorn"

echo "==> [4/5] Building standalone Acorn package manager (core/acorn/)"
BITMUNK_HOME="$REPO_ROOT" "$REPO_ROOT/bin/bitmunk" build "$ACORN_DIR" \
    --release \
    -o "$REPO_ROOT/bin/acorn" \
    --emit-c "$BOOTSTRAP_DIR/acorn.c"

ACORN_BAD_SYMS="$(nm "$REPO_ROOT/bin/acorn" | grep -Ec 'bm_ai_|bm_http_|bm_par_run|bm_race_run|reqwest|tokio' || true)"
if [ "$ACORN_BAD_SYMS" != "0" ]; then
    echo "error: expected 0 AI/http/par/reqwest/tokio symbols in bin/acorn, found $ACORN_BAD_SYMS" >&2
    exit 1
fi
echo "    zero AI/http/par/reqwest/tokio symbols verified in bin/acorn"

echo "==> [5/5] Building standalone pure-Bitmunk certificate verifier (core/verifier/: dual-built by Stage-0 & self-hosted Bitmunk)"
BITMUNK_HOME="$REPO_ROOT" "$REPO_ROOT/bin/bitmunk-stage0" build "$VERIFIER_DIR" \
    -o "$BOOTSTRAP_DIR/bitmunk-core-s0"

BITMUNK_HOME="$REPO_ROOT" "$REPO_ROOT/bin/bitmunk" build "$VERIFIER_DIR" \
    --release \
    -o "$REPO_ROOT/bin/bitmunk-core" \
    --emit-c "$BOOTSTRAP_DIR/bitmunk-core.c"

VERIF_BAD_SYMS="$(nm "$REPO_ROOT/bin/bitmunk-core" | grep -Ec 'bm_ai_|bm_http_|bm_par_run|bm_race_run|reqwest|tokio' || true)"
if [ "$VERIF_BAD_SYMS" != "0" ]; then
    echo "error: expected 0 AI/http/par/reqwest/tokio symbols in bin/bitmunk-core, found $VERIF_BAD_SYMS" >&2
    exit 1
fi
echo "    zero AI/http/par/reqwest/tokio symbols verified in bin/bitmunk-core"

BITMUNK_HOME="$REPO_ROOT" "$REPO_ROOT/bin/bitmunk" check "$VERIFIER_DIR" --json
BITMUNK_HOME="$REPO_ROOT" "$REPO_ROOT/bin/bitmunk" test "$VERIFIER_DIR" --json

echo ""
echo "Bootstrap complete:"
echo "  bin/bitmunk           (offline self-hosted Bitmunk compiler)"
echo "  bin/acorn             (standalone Acorn package manager & plugin host)"
echo "  bin/bitmunk-core      (standalone pure-Bitmunk .bmcert v1 verifier)"
echo "  bin/bitmunk-stage0    (frozen minimal Stage-0 bootstrap seed)"
echo "  lib/libbitmunk_core.a (slim core + OS + crypto runtime; zero net/tokio/AI)"
echo "  lib/libbitmunk_rt.a   (full native runtime: core + os + crypto + net)"
echo "  lib/libbitmunk_ai.a   (optional AI operator runtime)"
