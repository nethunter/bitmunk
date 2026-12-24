# Compiler Architecture & Self-Hosting Bootstrap

Bitmunk is a **self-hosting** compiled language whose offline compiler (`bin/bitmunk`) lives in [`core/compiler/`](../core/compiler/) ([`acorn.bm`](../core/compiler/acorn.bm) and [`src/`](../core/compiler/src/)). It lowers `.bm` source to strict, UB-free C11 (`-std=c11 -O2/-O3`) linked against modular C-ABI static runtime libraries built from [`core/runtime/`](../core/runtime/) (slim `libbitmunk_core.a` — containing `bm-core` + `bm-os` + `bm-crypto` — by default, `libbitmunk_rt.a` when `net`/concurrency/AI are used, and `libbitmunk_ai.a` only when `decide` or `answer` is used).

The **standalone Acorn package manager** (`bin/acorn`) lives in [`core/acorn/`](../core/acorn/), compiled by `bin/bitmunk` after Stage 2—keeping `bin/bitmunk` 100% offline (zero `net` capability) while allowing `core/acorn/` to provide content-addressable storage (`~/.acorn/store/v1/`), platform binding templates, and external `acorn-<cmd>` plugin dispatch.

The **standalone proof certificate checker** (`bin/bitmunk-core`) lives in [`core/verifier/`](../core/verifier/), written in pure Bitmunk with zero external dependencies and dual-compiled by `core/stage0/` and `bin/bitmunk`.

A **frozen minimal bootstrap-only seed** (`bin/bitmunk-stage0`) lives separately in [`core/stage0/`](../core/stage0/) solely to compile `core/compiler/` into `bitmunk-stage1` on a fresh checkout; all language, semantic, codegen, and Acorn features live exclusively in `core/compiler/`, `core/acorn/`, `core/verifier/`, and `core/runtime/`.

---

## 1. Offline Self-Hosted Bitmunk Compiler (`core/compiler/`), Verifier (`core/verifier/`) & Standalone Acorn (`core/acorn/`)

[`core/compiler/src/`](../core/compiler/src/) is the complete self-hosted Bitmunk compiler written in pure Bitmunk, adhering to every Bitmunk rule (zero prose comments, every file `< 500` lines, every function `< 100` lines, `ai_profile: "none"` linking only `libbitmunk_core.a` — which includes `bm-crypto` — with zero AI/http/par/reqwest/tokio symbols):

| Layer | Modules | Role |
|---|---|---|
| **Frontend** | `token.bm`, `lexer.bm`, `ast.bm`, `parser_core.bm`, `parser_pat.bm`, `parser_expr.bm`, `parser_items.bm` | Comment-banning scanner (tagged & `f"..."` strings, durations, decimals, `\{`/`\}` escapes, rejecting `::`/lifetimes/ghost Rust keywords), recursive auto-ARC AST (no positional tuples), LL(1) parser (`.Variant`/`Enum.Variant`, `let` vs `var`, value blocks, `decide`/`answer`, `par`/`par_map`/`race`, closures, `where`, `requires`/`ensures`/`invariant`, `with mock`, `@verified`, `@spec`, `@live_ai`, `@desc`). |
| **Manifest & Lock** | `manifest_scan.bm`, `manifest.bm` | Native `acorn.bm` loader, FIPS 180-4 SHA-256 directory Merkle hashing, and `acorn.lock.json` verification (including `~/.acorn/store/v1/<sha256>` entries). |
| **Semantics & Typecheck** | `sema_types.bm`, `sema_flow.bm`, `sema_clone.bm`, `sema_arch.bm`, `sema_contracts.bm`, `sema_export.bm`, `sema.bm`, `typecheck.bm`, `typecheck_expr.bm` | 9 active capabilities (`http` alias for `net`), `Untrusted<T>` taint & `Secret<T>` leak guards, `@export` ABI/secret/symbol validation, `let`/`var` immutability, explicit `return`/`yield`, strict call/method/namespace validation, `if`/`else` branch checking, `Option`/`Result` `==`/`!=` rejection, contract purity, `E_AI_PROFILE_CONFLICT`, α-invariant clone detection, import cycles, orphan files, `E_DEP_CAPABILITY_VIOLATION`, dead/untested reachability, JSON diagnostics, `bitmunk map --json`, and liveness cov sites. |
| **MIR & Verification** | `mir.bm`, `mir_lower.bm`, `vc_gen.bm`, `vc_gen_expr.bm`, `vc_solve.bm`, `vc_solve_lia.bm`, `vc_cert.bm`, `vc_cache.bm`, `report.bm` | MIR lowering with `MWorld` isolation, modular VC extraction, proof-producing Fourier-Motzkin QF-LIA solver, `.bmcert` v1 bundle emission (`--emit-cert`), `.bmcache` caching, and Trust Report JSON assembly. |
| **C11 & Swift Codegen** | `emit_c_types.bm`, `emit_c_wrappers.bm`, `emit_c_schema.bm`, `emit_c_json_val.bm`, `emit_c_json.bm`, `emit_c_ctx.bm`, `emit_c_ops.bm`, `emit_c_stdlib_ext.bm`, `emit_c_stdlib.bm`, `emit_c_hoist.bm`, `emit_c_contracts.bm`, `emit_c_expr.bm`, `emit_c_export.bm`, `emit_swift.bm`, `emit_c.bm` | Strict C11 preamble, dependency-ordered structs & ARC-boxed recursive enums, topological wrappers (`Option`/`Result`/`Decision`/`Untrusted`/`Secret`), `BmTypeInfo` + compile-time JSON Schema, `where` validators & zero-macro JSON codecs, `@export` C ABI trampolines + standalone `.h`/`module.modulemap`, Swift `Codable`/`Sendable` bridge generation (`--emit-swift`), proof-erasure gate, LIFO `defer`, `f"..."` & `html"..."` auto-escaping, hoisted closures/`par`/`par_map`/`race`, AI mock harness, and atomic liveness counters. |
| **Offline Driver** | `driver_opts.bm`, `driver_lib.bm`, `driver_build.bm`, `driver.bm`, `main.bm` | Offline `bin/bitmunk` CLI (strict exit code `2` on unknown commands/flags), monorepo `core/` discovery, selective `libbitmunk_core.a` vs `libbitmunk_rt.a` linking (`db_needs_full_rt`), self-contained static `.a` + `.h` + `module.modulemap` + Swift bridge builds (`--lib`, `--emit-header`, `--emit-swift`), multi-package DFS loader with store resolution, default lockfile/capability verification (`--unlocked`), `clang -O2/-O3` & `musl-gcc -static`, `--emit-c`/`--emit-llvm`/`--emit-asm`/`--emit-cert`, mandatory inline TDD gate, `tools/bmdock` `--docker` integration (`--allow-proc`), `run`, `deadcode`, `map`, `report`, and `verify`. |
| **Standalone Verifier** | `core/verifier/src/{main,wire,expr,expr_ops,arith,linear,cong,check}.bm` | Pure-Bitmunk `.bmcert` v1 certificate checker (`bin/bitmunk-core`) with base-10^9 `BigInt` Farkas arithmetic verification and congruence closure. |

### Reproducing the Fixed-Point Bootstrap

The recommended entrypoint runs [`scripts/bootstrap.sh`](../scripts/bootstrap.sh) via `make bootstrap`:

```bash
# Build core/runtime/, minimal core/stage0/, bootstrap Stage 0 -> 1 -> 2 == 3,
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
BITMUNK_HOME="$PWD" ./bin/bitmunk-stage0 build core/compiler -o target/bootstrap/bitmunk-stage1

# Stage 1 -> Stage 2
BITMUNK_HOME="$PWD" ./target/bootstrap/bitmunk-stage1 build core/compiler -o target/bootstrap/bitmunk-stage2 --emit-c target/bootstrap/stage2.c

# Stage 2 -> Stage 3
BITMUNK_HOME="$PWD" ./target/bootstrap/bitmunk-stage2 build core/compiler -o target/bootstrap/bitmunk-stage3 --emit-c target/bootstrap/stage3.c

# Byte-identical fixed-point verification (exit 0)
diff -u target/bootstrap/stage2.c target/bootstrap/stage3.c

# Confirm zero AI/http/par/reqwest/tokio symbols linked into bitmunk-stage2 (outputs 0)
nm target/bootstrap/bitmunk-stage2 | grep -Ec 'bm_ai_|bm_http_|bm_par_run|bm_race_run|reqwest|tokio'
```

---

## 2. Modular C11 ABI Contracts (`core/include/`) & Native Runtime (`core/runtime/`)

The self-hosted Bitmunk compiler targets modular C11 ABI headers under [`core/include/`](../core/include/):

- [`bitmunk_core.h`](../core/include/bitmunk_core.h) — Overflow-checked `i64` arithmetic, core value structs (`BmStr`, `BmBytes`, `BmDecimal`, `BmUuid`, `BmDuration`, `BmInstant`, `BmInterp`, `BmTypeInfo`), ARC, CoW collections, gzip, and `BmJson`.
- [`bitmunk_os.h`](../core/include/bitmunk_os.h) — IO, filesystem, directory metadata, env, CLI args, subprocess execution, and liveness telemetry.
- [`bitmunk_crypto.h`](../core/include/bitmunk_crypto.h) — SHA-256, HMAC-SHA256, and Argon2id.
- [`bitmunk_net.h`](../core/include/bitmunk_net.h) — Multi-threaded Tokio M:N scheduler (`par`/`par_map`/`race`), channels, and HTTP client/server.
- [`bitmunk_ai.h`](../core/include/bitmunk_ai.h) — Optional AI operator ABI (`decide<T>`, `answer<T>`, deterministic test mocks), `#include`d and linked only when `uses_ai == true`.

The native runtime workspace lives in [`core/runtime/`](../core/runtime/):

| Package | Path | Output & Responsibility |
|---|---|---|
| `bm-core` | `core/runtime/bm-core` | Zero Tokio/Reqwest/Crypto: ARC, strings, bytes, gzip, `BmDecimal`, `BmUuid`, CoW collections, `BmJson`. |
| `bm-os` | `core/runtime/bm-os` | IO, fs, env, CLI args, subprocess, and `.bitmunk/liveness.json` telemetry. |
| `bm-crypto` | `core/runtime/bm-crypto` | SHA-256, HMAC-SHA256, Argon2id. |
| `bm-net` | `core/runtime/bm-net` | Tokio M:N scheduler, `BmChannel`, HTTP client/server. |
| `bitmunk-core-static` | `core/runtime/core-static` | Slim static library `libbitmunk_core.a` (`bm-core` + `bm-os` + `bm-crypto`; zero Tokio/Reqwest/HTTP/M:N scheduler/AI). |
| `bitmunk-runtime` | `core/runtime/rt-static` | Full static library `libbitmunk_rt.a` (`bm-core` + `bm-os` + `bm-crypto` + `bm-net`). |
| `bitmunk-ai` | `core/runtime/ai` | Optional static library `libbitmunk_ai.a` (Laya, Gemini Decision 2, Cascade, Qwen, Gemini). |

---

## 3. Frozen Minimal Stage-0 Bootstrap Seed (`core/stage0/`)

[`core/stage0/`](../core/stage0/) is a **frozen, minimal bootstrap-only seed compiler** producing only `bin/bitmunk-stage0` (`bitmunk-stage0 build <dir> [-o <out>] [--emit-c <path>]` and `--version`). It implements only the strict bootstrap language subset required to compile `core/compiler/` into `bitmunk-stage1`, preferring slim `libbitmunk_core.a` automatically.

**Development rule**: Never add new Bitmunk language or CLI features to `core/stage0/`. Implement every new feature once in `core/compiler/` (staying inside the bootstrap subset for its own implementation), `core/acorn/`, and `core/runtime/`. See [`core/stage0/README.md`](../core/stage0/README.md) for details.
