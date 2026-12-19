# Compiler Architecture & Self-Hosting Bootstrap

Bitmunk is a **self-hosting** compiled language whose offline compiler (`bin/bitmunk`) lives directly at the repository root ([`acorn.bm`](../acorn.bm) and [`src/`](../src/)). It lowers `.bm` source to strict, UB-free C11 (`-std=c11 -O2/-O3`) linked against C-ABI static runtime libraries built from [`runtime/`](../runtime/) (`libbitmunk_rt.a` and, optionally, `libbitmunk_ai.a`).

The **standalone Acorn package manager** (`bin/acorn`) lives in its own Bitmunk package ([`acorn/`](../acorn/)) compiled by `bin/bitmunk` after Stage 2—keeping `bin/bitmunk` 100% offline (zero `net` capability) while allowing `acorn/` to grow full `pnpm`-style remote registry support, content-addressable storage (`~/.acorn/store/v1/`), and platform binding templates using the full Bitmunk language.

A **frozen minimal bootstrap-only seed** (`bin/bitmunk-stage0`) lives separately in [`stage0/`](../stage0/) solely to compile `src/` into `bitmunk-stage1` on a fresh checkout; all language, semantic, codegen, and Acorn features live exclusively in `src/`, `acorn/`, and `runtime/`.

---

## 1. Offline Self-Hosted Bitmunk Compiler (`src/`) & Standalone Acorn (`acorn/`)

[`src/`](../src/) is the complete self-hosted Bitmunk compiler written in pure Bitmunk, adhering to every Bitmunk rule (zero prose comments, every file `< 500` lines, every function `< 100` lines, `ai_profile: "none"` linking zero AI symbols):

| Layer | Modules in `src/` | Role |
|---|---|---|
| **Frontend** | `token.bm`, `lexer.bm`, `ast.bm`, `parser_core.bm`, `parser_pat.bm`, `parser_expr.bm`, `parser_items.bm` | Comment-banning scanner (tagged & `f"..."` strings, durations, decimals, escapes, rejecting `::`/lifetimes/ghost Rust keywords), recursive auto-ARC AST (no positional tuples), LL(1) parser (`.Variant`/`Enum.Variant`, `let` vs `var`, semicolon-insensitive value blocks, `decide`/`answer`, `par`/`par_map`/`race`, closures, `where`, `with mock`, `@live_ai`, `@desc`). |
| **Manifest & Lock** | `manifest_scan.bm`, `manifest.bm` | Native `acorn.bm` + `acorn.json` loader, FIPS 180-4 SHA-256 directory Merkle hashing, and `acorn.lock.json` verification (including `~/.acorn/store/v1/<sha256>` entries). |
| **Semantics & Gates** | `sema_types.bm`, `sema_flow.bm`, `sema_clone.bm`, `sema_arch.bm`, `sema.bm` | All 9 capabilities, `Untrusted<T>` taint & `Secret<T>` leak guards, `let`/`var` immutability (`E_IMMUTABLE_BINDING`), explicit `return` flow (`E_MISSING_RETURN`), `.Variant`/`Enum.Variant` validation, `E_RUST_SYNTAX`/`E_NONCANONICAL_TYPE`, `E_SILENT_ERROR_SWALLOW`, `E_INVALID_DECIDE_TYPE`, `E_TAUTOLOGICAL_TEST`, alpha-invariant clone detection, import cycles, orphan files, `E_DEP_CAPABILITY_VIOLATION`, dead/untested reachability, `fix_hint` JSON diagnostics, `bitmunk map --json`, and liveness cov sites. |
| **C11 Codegen** | `emit_c_types.bm`, `emit_c_wrappers.bm`, `emit_c_schema.bm`, `emit_c_json_val.bm`, `emit_c_json.bm`, `emit_c_ctx.bm`, `emit_c_ops.bm`, `emit_c_stdlib_ext.bm`, `emit_c_stdlib.bm`, `emit_c_hoist.bm`, `emit_c_expr.bm`, `emit_c.bm` | Strict C11 preamble, dependency-ordered structs & ARC-boxed recursive enums, topological wrappers (`Option`/`Result`/`Decision`/`Untrusted`/`Secret`), `BmTypeInfo` + compile-time JSON Schema, `where` validators & zero-macro JSON codecs, LIFO `defer`, `f"..."` lowering, expected-type `.Variant` resolution, hoisted closures/`par`/`par_map`/`race`, AI mock harness, and atomic liveness counters. |
| **Offline Driver** | `driver_opts.bm`, `driver_build.bm`, `driver.bm`, `main.bm` | Offline `bin/bitmunk` CLI, multi-package DFS loader with store resolution, default lockfile/capability verification (opt out with `--unlocked`), `clang -O2/-O3` & `musl-gcc -static`, `--emit-c`/`--emit-llvm`/`--emit-asm`, mandatory inline TDD gate, `bmdock` `--docker` integration, `run`, `deadcode`, `map`, and `verify`. |

### Reproducing the Fixed-Point Bootstrap

The recommended entrypoint runs [`scripts/bootstrap.sh`](../scripts/bootstrap.sh) via `make`:

```bash
# Build runtime/, minimal stage0/, bootstrap Stage 0 -> 1 -> 2 == 3,
# run Stage-2 self-tests, install bin/bitmunk, and build standalone bin/acorn
make

# After initial bootstrap, rebuild both bin/bitmunk and standalone bin/acorn using bin/bitmunk alone
make selfhost
```

Or step by step:

```bash
# Build runtime archives and frozen Stage-0 seed compiler
make runtime stage0

# Stage 0 -> Stage 1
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

The self-hosted Bitmunk compiler targets the C11 ABI headers under `include/`:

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

## 3. Frozen Minimal Stage-0 Bootstrap Seed (`stage0/`)

[`stage0/`](../stage0/) is a **frozen, minimal bootstrap-only seed compiler** producing only `bin/bitmunk-stage0` (`bitmunk-stage0 build <dir> [-o <out>] [--emit-c <path>]` and `--version`). It implements only the strict bootstrap language subset required to compile `src/` into `bitmunk-stage1` (and contains zero Acorn CLI, AI, concurrency, JSON codec, or full-language compiler logic).

**Development rule**: Never add new Bitmunk language or CLI features to `stage0/`. Implement every new feature once in `src/` (staying inside the bootstrap subset for `src/`'s own implementation) and `runtime/`. See [`stage0/README.md`](../stage0/README.md) for details.
