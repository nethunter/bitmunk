# Compiler Architecture & Self-Hosting Bootstrap

Bitmunk is a **self-hosting** compiled language whose default compiler (`bin/bitmunk`) lives at the repository root ([`acorn.bm`](../acorn.bm) and [`src/`](../src/)). It lowers `.bm` source to strict, UB-free C11 (`-std=c11 -O2/-O3`) linked against C-ABI static runtime libraries built from [`runtime/`](../runtime/) (`libbitmunk_rt.a` and, optionally, `libbitmunk_ai.a`).

The initial Rust bootstrap compiler lives separately in [`stage0/`](../stage0/) (`bin/bitmunk-stage0` and `bin/acorn`).

---

## 1. Self-Hosted Bitmunk Compiler (`src/`, Default)

[`src/`](../src/) is the default Bitmunk compiler (`bitmunk`) written in pure Bitmunk, adhering to every Bitmunk rule (zero prose comments, every file `< 500` lines, every function `< 100` lines, `ai_profile: "none"` linking zero AI symbols):

| Module | Lines | Role |
|---|---:|---|
| `src/token.bm` | 240 | `TokKind`, `Token`, keyword lookup |
| `src/lexer.bm` | 341 | Scanner enforcing `E_PROSE_COMMENT_BANNED`, literals & escapes |
| `src/ast.bm` | 314 | Recursive auto-ARC AST (`BmType`, `BmExpr`, `BmStmt`, decls) |
| `src/parser_core.bm` | 309 | Cursor helpers, attribute skipping, type parser |
| `src/parser_expr.bm` | 485 | Precedence-climbing expression, pattern, statement, and block parser |
| `src/parser_items.bm` | 304 | Top-level module, import, struct, enum, alias, fn, and test parser |
| `src/sema.bm` | 221 | Budget, stub, tautological test, and AI capability checks + JSON diagnostics |
| `src/emit_c_types.bm` | 497 | Strict C11 preamble, dependency-ordered structs/enums, ARC boxing, liveness tables |
| `src/emit_c_ctx.bm` | 256 | Emitter scope management, symbol lookup, checked i64 op helpers, `env.get` emission |
| `src/emit_c_expr.bm` | 498 | Expressions, statements, match arms, `where` checks, stdlib lowering |
| `src/emit_c.bm` | 176 | `where` validators (`self.field` & bare field), `TestBinary` & `AppBinary` harnesses |
| `src/driver.bm` | 433 | CLI (`build`, `check`, `test`, `run`, `version`, `help`), portable path lookup, DFS loader, `clang -std=c11 -O2` |
| `src/main.bm` | 35 | Entrypoint wiring all 13 modules |

### Reproducing the Fixed-Point Bootstrap

The recommended entrypoint runs [`scripts/bootstrap.sh`](../scripts/bootstrap.sh) via `make`:

```bash
# Build runtime/, stage0/, bootstrap Stage 0 -> 1 -> 2 == 3, run self-tests, install bin/bitmunk
make

# After initial bootstrap, rebuild using bin/bitmunk alone (zero Rust/Cargo invocation)
make selfhost
```

Or step by step:

```bash
# Build runtime archives and Stage-0 seed compiler
make runtime stage0

# Stage 0 -> Stage 1 (runs inline tests first)
BITMUNK_HOME="$PWD" ./bin/bitmunk-stage0 build . -o target/bootstrap/bitmunk-stage1

# Stage 1 -> Stage 2
BITMUNK_HOME="$PWD" ./target/bootstrap/bitmunk-stage1 build . -o target/bootstrap/bitmunk-stage2 --emit-c target/bootstrap/stage2.c

# Stage 2 -> Stage 3
BITMUNK_HOME="$PWD" ./target/bootstrap/bitmunk-stage2 build . -o target/bootstrap/bitmunk-stage3 --emit-c target/bootstrap/stage3.c

# Byte-identical fixed-point verification (exit 0)
diff -u target/bootstrap/stage2.c target/bootstrap/stage3.c

# Confirm zero AI symbols linked into bitmunk-stage2 (outputs 0)
nm target/bootstrap/bitmunk-stage2 | grep -c bm_ai_
```

---

## 2. C11 ABI Contracts (`include/`) & Native Runtime (`runtime/`)

Both the self-hosted Bitmunk compiler and the Stage-0 bootstrap compiler target the exact same C11 ABI headers:

- **[`include/bitmunk_rt.h`](../include/bitmunk_rt.h)**:
  - Overflow-checked `i64` arithmetic inline helpers (`bm_checked_{add,sub,mul,div,mod,neg}_i64`) guarding `INT64_MIN / -1`, `INT64_MIN % -1`, `-INT64_MIN`, and division by zero.
  - Core value structs (`BmStr`, `BmBytes`, `BmDecimal`, `BmUuid`, `BmDuration`, `BmInstant`, `BmInterp`, `BmTypeInfo`, `BmCovSite`) matching `#[repr(C)]` runtime layouts.
  - Generic ARC heap allocation (`bm_arc_alloc`, `bm_arc_retain`, `bm_arc_release`), CoW collections, `BmJson`, crypto, OS/FS/proc/HTTP, M:N structured concurrency, and liveness telemetry.
- **[`include/bitmunk_ai.h`](../include/bitmunk_ai.h)**:
  - `BmDecisionResult`, `BmAnswerResult`, `BmDecisionQuestion`, `bm_ai_startup_check`, `bm_ai_decide`, `bm_ai_decide_batch`, `bm_ai_answer`, and deterministic test mocks (`bm_ai_mock_*`).
  - Only `#include`d and linked when `uses_ai == true` (`libbitmunk_ai.a` linked before `libbitmunk_rt.a`).

The native runtime workspace lives in [`runtime/`](../runtime/):

| Package | Path | Output & Responsibility |
|---|---|---|
| `bitmunk-runtime` | `runtime/core` | Static library `libbitmunk_rt.a` implementing all `extern "C"` symbols in `include/bitmunk_rt.h`: `types_rt.rs` (ARC, `BmStr`, `BmDecimal`, `BmUuid`, CoW `BmList`/`BmMap`/`BmSet`, `BmJson`, crypto, OS/FS/proc), `scheduler.rs` (multi-threaded Tokio `par`/`par_map`/`race`/`BmChannel`/HTTP), `liveness.rs` (`atexit` + async-signal-safe `SIGUSR1` `.bitmunk/liveness.json` merger). |
| `bitmunk-ai` | `runtime/ai` | Static library `libbitmunk_ai.a` implementing all `extern "C"` symbols in `include/bitmunk_ai.h` + `bm_ai_set_compiled_profile`, with zero duplicate symbols against `libbitmunk_rt.a`. |

---

## 3. Initial Stage-0 Bootstrap Compiler (`stage0/`)

The initial Stage-0 seed compiler (`bin/bitmunk-stage0`) and Acorn package manager (`bin/acorn`) live in [`stage0/`](../stage0/) as a standalone Cargo workspace with no compile-time dependency on `runtime/`:

| Crate | Path | Key Modules & Responsibility |
|---|---|---|
| `bitmunk-ast` | `stage0/crates/bitmunk-ast` | `token.rs`, `lexer.rs` (bans `//` & `/* */`), `parser.rs` (LL(1) recursive-descent), `ast.rs` (serializable AST + α-renaming FNV-1a `structural_hash`). |
| `bitmunk-sema` | `stage0/crates/bitmunk-sema` | `manifest.rs` (`acorn.bm`/`acorn.json` + FIPS 180-4 SHA-256 Merkle), `diagnostics.rs`, `arch_check.rs` (DAG, orphans, budgets, clones, stubs, TDD & dep-cap gates), `typecheck.rs` (7-pillar types, monomorphization, recursive enum cycle detection, taint/secret/purity/decide checks, `CheckedProgram`). |
| `bitmunk-codegen` | `stage0/crates/bitmunk-codegen` | `bir.rs` (monomorphized type registration & topo sort), `schema.rs` (compile-time JSON Schema), `emit_types.rs` (C structs, ARC-boxed tagged unions, `BmTypeInfo`, `where` validators, JSON codecs), `emit_c.rs` (UB-free C11, `#line` directives, LIFO `defer`, `par`/`par_map`/`race`, `decide`/`answer`, atomic liveness counters, `TestBinary` & `AppBinary`). |
| `bitmunk-cli` | `stage0/crates/bitmunk-cli` | `bitmunk-stage0` (`src/main.rs`) and `acorn` (`src/bin/acorn.rs`) CLIs orchestrating `paths.rs`, `pipeline.rs`, and `acorn.rs`. |
