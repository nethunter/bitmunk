# Changelog

All notable changes to Bitmunk are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.2.1] - 2026-12-21

### Added
- **Stdlib & Toolchain Documentation Overhaul**:
  - New [`docs/stdlib-reference.md`](docs/stdlib-reference.md) covering all implemented global builtins, `io`, `env`, `fs`, `proc`, `http` (`http.serve`, `http.get`, `http.post_json`, `http.request`), `crypto`, `Json`, `Str`/`StrBuf`, `Bytes`/`ByteBuf`, `List`/`Map`/`Set`, `Decimal`, `Uuid`, `Duration`, `Instant`, `Option`/`Result`, `Untrusted`/`Secret`, `Interp`, and compile-time-rejected APIs.
  - Updated [`skill/SKILL.md`](skill/SKILL.md), [`README.md`](README.md), and `docs/*.md` with complete stdlib quick reference, `http.serve` contract, `\{`/`\}` escaping, reserved keyword list, AI profile precedence, QF-LIA `@verified` subset rules, and accurate JSON schemas/CLI flags.
- **Compiler & Runtime Additions**:
  - Exposed `io.println` / `io.eprintln`, `Instant.elapsed_ms()`, and safe `Interp` accessors (`.render()`, `.tag_name()`, `.parts()`, `.args()`, `.is_arg_tainted(i)`).
  - Added `--emit-cert <file>` to `bitmunk report` to persist `.bmcert` v1 bundles for standalone `bitmunk-core check`/`show`.
  - Added `bmdock --version` and ELF `PT_INTERP` static-linkage validation in `tools/bmdock/` to fail closed when non-static binaries are passed to `FROM scratch`.
  - Added `lib/musl/*.a` and `bin/bmdock` packaging for Linux targets in `.github/workflows/release.yml`, plus `aarch64-unknown-linux-musl` libunwind fallback in `driver_build.bm`.

### Changed
- `acorn.bm` `ai_profile` now compiles as a `"default:"` manifest fallback below `BITMUNK_AI_PROFILE` and `BITMUNK_AI_CONFIG` (explicit `--ai-profile` still takes highest precedence).
- `bitmunk map --json` now emits full parameter types in each symbol's `signature`.
- `bitmunk` CLI now rejects unknown flags and unknown bare subcommands with exit code `2` (`E_CLI_ERROR`).
- Improved `fix_hint` guidance for nonlinear `E_VERIFICATION_BUDGET` goals and new call-checking diagnostics.
- Fixed `README.md` pinned install example so `BITMUNK_VERSION`/`BITMUNK_INSTALL_DIR` are scoped to `sh` instead of `curl`, and unified `skill/SKILL.md` on `releases/latest/download/install.sh`.

### Fixed
- **Strict Call & Method Typechecking (`core/compiler/src/typecheck_calls.bm`)**: Rejected unknown functions (`print`), unknown namespaces (`bogus_ns.foo`, `pkg.mod.fn`), unknown methods (`fs.read_file`, `http.serve_once`, `Json.encode`), `Option`/`Result` `==`/`!=`, and mismatched `if`/`else` branches instead of silently emitting `= 0;`.
- **`Interp` HTML Auto-Escaping & Memory Safety**: `html"..."` now escapes `& < > " '` in interpolated arguments on `.render()` and `f"{html_interp}"`; heap-allocated `BmInterp` `args`/`arg_tainted` arrays prevent dangling stack pointers when returning `Interp` values.
- Forwarded the second message argument in `assert(cond, msg)` instead of ignoring it.
- Eagerly registered `BmOption_*` monomorphizations for `List<T>`, `Map<K, V>`, `Int`, `Float`, and `Bool`.
- Rejected `uses_ai` programs configured with `ai_profile: "none"` at compile time (`E_AI_PROFILE_CONFLICT`) while preserving offline mocked tests.
- Fixed `acorn new -t ai-agent` (`decide<Queue>(context, question)` argument order + `@desc` annotations) and `acorn new -t web` (real `http.serve` handler).
- Updated `packages/bm_web_kit/src/html.bm` and re-locked `examples/web_primitives_poc`, `apps/website`, and `apps/registry`.

## [0.2.0] - 2026-12-20

### Added
- **Pure-Bitmunk Formal Verification Layer & `bitmunk-core` Kernel**:
  - `@verified`, `@spec`, labeled `requires(...)` / `ensures(...)` contracts, contextual `while cond invariant <expr>` loop invariants, and `?`/`?name` holes + `{! expr !}` probes in `core/compiler/`.
  - Standalone, zero-dependency pure-Bitmunk proof certificate checker package `core/verifier/` (`bin/bitmunk-core`) using overflow-safe base-`10^9` signed `BigInt` arithmetic over canonical `.bmcert` v1 bundles (`ASSUME`, `TRIVIAL_TRUE`, `REFL`, `TAG_DISJOINT`, `FIELD_PROJ`, `FARKAS`, `CASE_SPLIT`, `CONG`, `SPEC_UNFOLD`), dual-built by both frozen `core/stage0/` and self-hosted `bin/bitmunk`.
  - Compact typed SSA/ANF MIR (`mir.bm`, `mir_lower.bm`) with deterministic `CheckId`s and explicit `MWorld` boundary isolation around `decide<T>`, `answer<T>`, `Json.decode_validated<T>`, and capability I/O.
  - Opacity-by-default VC extraction (`vc_gen_expr.bm`, `vc_gen.bm`) using body-independent interface SHA-256 hashes for non-`@spec` callees, `@spec` unfolding with declared body dependencies, and `INT64_MIN / -1` (`:ovf`) safety alongside division-by-zero (`:nz`).
  - Untrusted pure-Bitmunk proof-producing solver (`vc_cert.bm`, `vc_solve_lia.bm`, `vc_solve.bm`) combining 92-bit Fourier-Motzkin linear integer arithmetic, congruence closure, bounded case splitting, and concrete counterexample extraction with actionable `fix_hint`s.
  - Verified zero-cost C11 check erasure (`emit_c_contracts.bm`, `emit_program_c_full_proved`) erasing `bm_checked_*_i64`, contract asserts, and `__bm_body_<fn>` wrappers only when `bitmunk-core` certifies every sub-obligation.
  - Verifying-trace declaration cache (`.bitmunk/cache/<sha>.bmcache`, `vc_cache.bm`) stamped with `bitmunk-core`'s SHA-256 and atomic `mv -f` writes, enabling early cutoff on non-`@spec` body edits.
  - `bitmunk report <path> [--no-cache] [--json]`, `--only <prefix>`, `--allow-holes`, `--step-limit <N>`, and 4-way exit codes (`0` ok, `1` refused/error, `2` CLI error, `3` solver budget exceeded).
  - Living threat model [`docs/THREAT_MODEL.md`](docs/THREAT_MODEL.md) and verified example [`examples/verified_triage_core/`](examples/verified_triage_core/src/main.bm).
- **Standalone Toolchain (`acorn` & `bmdock`)**:
  - Standalone pure-Bitmunk `acorn` package manager (`core/acorn/`) with 7 quick-start templates, content-addressable store, and Merkle lockfile verification.
  - Daemonless `FROM scratch` static musl OCI/Docker container compiler `bmdock` (`tools/bmdock/`) with Artifact Registry OCI push support (`Content-Length: 0` on blob upload POST).
  - Concurrent `http.serve`, `Str.from_decimal`, and `Str.from_uuid` in the runtime and self-hosted compiler.
- **Native Websites & Package Registry**:
  - Native Bitmunk website [`apps/website/`](apps/website/) (`bitmunk.ai`) with 3-layer **Zero-Review Shipping** trust section, live gate/AI/proof demos, Acorn catalog explorer, and skill-driven Getting Started.
  - Native Acorn package registry [`apps/registry/`](apps/registry/) (`acorns.bitmunk.ai`) backed by Firestore and Firebase Hosting CDN.
  - Verified pure business-logic cores (`@verified` / `@spec`) added to `examples/ai_triage_engine/`, `examples/web_primitives_poc/`, `apps/website/`, and `apps/registry/`.

### Changed
- **4-Layer Monorepo & Modular Runtime**:
  - Reorganized repository into `core/` (`compiler`, `acorn`, `verifier`, `stage0`, `runtime`, `include`), `packages/`, `tools/`, `apps/`, and `examples/`.
  - Split runtime archives into slim `libbitmunk_core.a` (zero `net`/`tokio`/AI), `libbitmunk_rt.a`, and optional `libbitmunk_ai.a`.
- **Canonical Syntax & Anti-Pitfall Enforcement**:
  - Removed ambiguous Rustisms; added explicit `yield` for multi-statement value blocks, `.Ok()` for `Unit` results, PascalCase enum variants, and `.Variant` inference.
  - Implemented `E_IMPURE_WHERE`, `E_IMPURE_CONTRACT`, `E_UNSUPPORTED_CONTRACT_EXPR`, `E_CYCLIC_SPEC`, `E_UNSOLVED_HOLE`, `E_UNUSED_MUST_USE`, `E_NON_EXHAUSTIVE_MATCH`, `E_VERIFICATION_FAILED`, `E_VERIFICATION_BUDGET`, `E_CERT_INVALID`, and `E_VERIFIER_MISSING`.
  - Replaced `O(F^2 * AST)` call-graph re-scanning with a single-pass `CallGraph` in `sema_arch.bm`, cutting `core/compiler` check time from `> 60s` to `~4.3s`.
- **Agent-First Onboarding (`skill/SKILL.md`)**:
  - Added `## 0. Installing Bitmunk (Agent Self-Setup)` and the verified-coding inner loop to `skill/SKILL.md` so AI agents handle installation and language rules automatically.
- **Release Pipeline**:
  - Added `bin/bitmunk-core` (and `CHANGELOG.md`) to release tarballs, installer summaries, CI verification, and `make selfhost`.

### Fixed
- Removed silent `"true"` fallbacks in `where` validation (`emit_c_json_val.bm`) and enforced field-level `Score`/alias/`where` validation on struct literals, bindings, and field mutations.
- Fixed `BmList*` shallow-copy aliasing bugs in `vc_gen_expr.bm`, `vc_gen.bm`, and `vc_solve.bm:cong_try_pair`, plus callee `ensures`-before-`requires` ordering.
- Fixed `@spec` reachability so private `@spec` helpers called from contracts/`where` are not falsely flagged as dead or untested.
- Fixed `\uXXXX` Unicode escape decoding in the registry JSON string reader.
- Fixed missing `return 0;` in `.github/workflows/release.yml` release-bundle smoke test (`self_smoke.bm`).

## [0.1.0] - 2026-12-18

### Added
- Initial self-hosted Bitmunk compiler (`Stage 0 -> 1 -> 2 == 3` byte-identical fixed-point bootstrap) with frozen minimal Rust Stage-0 seed.
- 7-pillar type system, `where` refinements, capability declarations (`uses { ... }`), taint/secret wrappers (`Untrusted<T>`, `Secret<T>`), mandatory inline TDD with `with mock { ... }`, and `--json` diagnostics.
- First-party AI operators (`decide<T>`, `answer<T>`) and colorless M:N structured concurrency (`par`, `par_map`, `race`).
- Acorn package manifests (`acorn.bm`), SHA-256 Merkle lockfiles (`acorn.lock.json`), and multi-platform GitHub Releases CI (`install.sh`, `SHA256SUMS.txt`).
