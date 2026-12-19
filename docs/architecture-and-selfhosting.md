# Compiler Architecture & Self-Hosting Bootstrap

Bitmunk is implemented as a cleanly layered compiler pipeline lowering `.bm` source to strict, UB-free C11 (`-std=c11 -O2/-O3`) linked against static Rust runtime archives (`libbitmunk_rt.a` and, optionally, `libbitmunk_ai.a`).

---

## 1. Stage-0 Rust Workspace Crates

| Crate | Path | Key Modules & Responsibility |
|---|---|---|
| `bitmunk-ast` | `crates/bitmunk-ast` | `token.rs`, `lexer.rs` (bans `//` & `/* */`), `parser.rs` (LL(1) recursive-descent), `ast.rs` (serializable AST + α-renaming FNV-1a `structural_hash`). |
| `bitmunk-sema` | `crates/bitmunk-sema` | `manifest.rs` (`acorn.bm`/`acorn.json` + FIPS 180-4 SHA-256 Merkle), `diagnostics.rs`, `arch_check.rs` (DAG, orphans, budgets, clones, stubs, TDD & dep-cap gates), `typecheck.rs` (7-pillar types, monomorphization, recursive enum cycle detection, taint/secret/purity/decide checks, `CheckedProgram`). |
| `bitmunk-codegen` | `crates/bitmunk-codegen` | `bir.rs` (monomorphized type registration & topo sort), `schema.rs` (compile-time JSON Schema), `emit_types.rs` (C structs, ARC-boxed tagged unions, `BmTypeInfo`, `where` validators, JSON codecs), `emit_c.rs` (UB-free C11, `#line` directives, LIFO `defer`, `par`/`par_map`/`race`, `decide`/`answer`, atomic liveness counters, `TestBinary` & `AppBinary`). |
| `bitmunk-runtime` | `crates/bitmunk-runtime` | Static library `libbitmunk_rt.a` implementing all 119 `extern "C"` symbols declared in `include/bitmunk_rt.h`: `types_rt.rs` (ARC, `BmStr`, `BmDecimal`, `BmUuid`, CoW `BmList`/`BmMap`/`BmSet`, `BmJson`, crypto, OS/FS/proc), `scheduler.rs` (multi-threaded Tokio `par`/`par_map`/`race`/`BmChannel`/HTTP), `liveness.rs` (`atexit` + async-signal-safe `SIGUSR1` `.bitmunk/liveness.json` merger). |
| `bitmunk-ai` | `crates/bitmunk-ai` | Static library `libbitmunk_ai.a` implementing all 11 `extern "C"` symbols declared in `include/bitmunk_ai.h` + `bm_ai_set_compiled_profile`, with zero duplicate symbols against `libbitmunk_rt.a`. |
| `bitmunk-cli` | `crates/bitmunk-cli` | `bitmunk` (`src/main.rs`) and `acorn` (`src/bin/acorn.rs`) CLIs orchestrating `paths.rs`, `pipeline.rs`, and `acorn.rs`. |

---

## 2. C11 ABI Contracts (`include/`)

Both the Stage-0 Rust compiler and the Stage-1+ self-hosted Bitmunk compiler target the exact same C11 ABI headers:

- **[`include/bitmunk_rt.h`](../include/bitmunk_rt.h)**:
  - Overflow-checked `i64` arithmetic inline helpers (`bm_checked_{add,sub,mul,div,mod,neg}_i64`) guarding `INT64_MIN / -1`, `INT64_MIN % -1`, `-INT64_MIN`, and division by zero.
  - Core value structs (`BmStr`, `BmBytes`, `BmDecimal`, `BmUuid`, `BmDuration`, `BmInstant`, `BmInterp`, `BmTypeInfo`, `BmCovSite`) matching `#[repr(C)]` Rust layouts.
  - Generic ARC heap allocation (`bm_arc_alloc`, `bm_arc_retain`, `bm_arc_release`), CoW collections, `BmJson`, crypto, OS/FS/proc/HTTP, M:N structured concurrency, and liveness telemetry.
- **[`include/bitmunk_ai.h`](../include/bitmunk_ai.h)**:
  - `BmDecisionResult`, `BmAnswerResult`, `BmDecisionQuestion`, `bm_ai_startup_check`, `bm_ai_decide`, `bm_ai_decide_batch`, `bm_ai_answer`, and deterministic test mocks (`bm_ai_mock_*`).
  - Only `#include`d and linked when `checked.uses_ai == true` (`libbitmunk_ai.a` linked before `libbitmunk_rt.a`).

---

## 3. Self-Hosted Compiler (`selfhost/`)

[`selfhost/`](../selfhost/) is a complete Bitmunk compiler (`bitmunkc`) written in pure Bitmunk, adhering to every Bitmunk rule (zero prose comments, every file `< 500` lines, every function `< 100` lines, 14 inline tests, `ai_profile: "none"`):

| Module | Lines | Role |
|---|---:|---|
| `selfhost/src/token.bm` | 240 | `TokKind`, `Token`, keyword lookup |
| `selfhost/src/lexer.bm` | 341 | Scanner enforcing `E_PROSE_COMMENT_BANNED`, literals & escapes |
| `selfhost/src/ast.bm` | 314 | Recursive auto-ARC AST (`BmType`, `BmExpr`, `BmStmt`, decls) |
| `selfhost/src/parser_core.bm` | 309 | Cursor helpers, attribute skipping, type parser |
| `selfhost/src/parser_expr.bm` | 485 | Precedence-climbing expression, pattern, statement, and block parser |
| `selfhost/src/parser_items.bm` | 304 | Top-level module, import, struct, enum, alias, fn, and test parser |
| `selfhost/src/sema.bm` | 221 | Budget, stub, tautological test, and AI capability checks + JSON diagnostics |
| `selfhost/src/emit_c_types.bm` | 497 | Strict C11 preamble, dependency-ordered structs/enums, ARC boxing, liveness tables |
| `selfhost/src/emit_c_ctx.bm` | 240 | Emitter scope management, symbol lookup, checked i64 op helpers |
| `selfhost/src/emit_c_expr.bm` | 497 | Expressions, statements, match arms, `where` checks, stdlib lowering |
| `selfhost/src/emit_c.bm` | 176 | `where` validators (`self.field` & bare field), `TestBinary` & `AppBinary` harnesses |
| `selfhost/src/driver.bm` | 265 | CLI (`build`, `-o`, `--emit-c`, `--test`), DFS loader, `clang -std=c11 -O2` invocation |
| `selfhost/src/main.bm` | 36 | Entrypoint wiring all 13 modules |

### Reproducing the Fixed-Point Proof

```bash
# Build Stage 0 release compiler & runtime
cargo build --release -p bitmunk-runtime -p bitmunk-cli

# Stage 0 -> Stage 1 (runs 14/14 inline tests first)
./target/release/bitmunk build selfhost -o target/bitmunkc-stage1

# Stage 1 -> Stage 2
./target/bitmunkc-stage1 build selfhost -o target/bitmunkc-stage2 --emit-c target/stage2.c

# Stage 2 -> Stage 3
./target/bitmunkc-stage2 build selfhost -o target/bitmunkc-stage3 --emit-c target/stage3.c

# Byte-identical fixed-point verification (exit 0)
diff -u target/stage2.c target/stage3.c

# Confirm zero AI symbols linked into bitmunkc-stage2 (outputs 0)
nm target/bitmunkc-stage2 | grep -c bm_ai_
```
