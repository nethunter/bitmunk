# Bitmunk Verification Threat Model & Trusted Computing Base (TCB)

Inspired by Rattle and AnTT, Bitmunk aims for **radical TCB transparency**: state plainly what is mathematically checked, what remains trusted without proof, what is *not* guaranteed, and how to audit every verification result independently.

---

## 1. What Bitmunk's Verification Layer Guarantees

When a function or package passes `bitmunk check`, `bitmunk build`, and `bitmunk report --no-cache --json` with `"trust": { "clean": true }`, the following guarantees hold for every proved obligation:

1. **Pure contracts (`requires`, `ensures`, `where`, `while ... invariant`)**:
   - Contracts and `where` refinements are statically checked for purity (`E_IMPURE_WHERE`, `E_IMPURE_CONTRACT`) and evaluator support (`E_UNSUPPORTED_CONTRACT_EXPR`), eliminating silent `"true"` fallbacks.
   - Recursive `@spec` helpers must form a DAG (`E_CYCLIC_SPEC`).
   - Field-level `where` and `Score<MIN, MAX>` invariants are enforced on struct literals (even without an outer `where`), typed bindings, and field mutations (re-checking enclosing refined structs).
2. **Checked integer arithmetic & division safety**:
   - Signed 64-bit `Int` operations generate explicit proof obligations for both lower and upper overflow bounds (`#arith:<op>:<line>:lo` and `:hi`).
   - Division and modulo generate explicit obligations for both non-zero divisor (`#div:<op>:<line>:nz`) and `INT64_MIN / -1` overflow safety (`#div:<op>:<line>:ovf`).
   - `List` indexing generates explicit lower and upper bounds obligations (`#bounds:<line>:lo` and `:hi`).
3. **Opacity-by-default modular Verification Conditions (VCs)**:
   - Calls to non-`@spec` functions are verified strictly against the callee's **interface** (`DEP <sym> interface <sha256>`): callers prove callee `requires` and assume callee `ensures` + return-type invariants without peeking into the callee body.
   - Pure `@spec` helpers may be unfolded via `SPEC_UNFOLD`, recorded explicitly as a body dependency (`DEP <sym> body <sha256>`) and auditable in `bitmunk-core show`.
4. **Independently checked proof erasure (`bitmunk-core`)**:
   - The compiler's bounded solver (`vc_solve.bm` / `vc_solve_lia.bm`) is **untrusted**: it emits canonical `.bmcert` v1 proof certificates.
   - A runtime check is erased from emitted C11 **only** after the standalone `bitmunk-core` kernel independently validates its certificate—and for split obligations (`#arith`, `#div`, `#bounds`, `#inv`), **all** sub-obligations must be certified (`:lo` **and** `:hi`; `:nz` **and** `:ovf`; entry **and** `:pres`).
   - If `bitmunk-core` rejects a certificate (`E_CERT_INVALID`), the check is never erased. If `bitmunk-core` is missing (`E_VERIFIER_MISSING`), `@verified` functions fail closed and non-`@verified` builds retain all runtime checks.
5. **`World` boundary isolation (`decide<T>`, `answer<T>`, I/O)**:
   - In MIR (`mir_lower.bm`) and VC extraction (`vc_gen.bm`), every capability call (`io`, `fs`, `net`, `http`, `env`, `proc`, `crypto`, `secret.expose`), `Json.decode_validated<T>`, and AI call (`decide<T>`, `answer<T>`) is tagged as an opaque `MWorld` operation.
   - Results from `MWorld` enter the proof context strictly as fresh symbols constrained only by their declared type and `where` / `Score<MIN, MAX>` envelope—never by assumed semantic behavior of the external world or model.

---

## 2. What Is IN the Trusted Computing Base (TCB)

To trust a clean verification result, you must trust these components:

| Component | Location | Role & Risk Surface |
|---|---|---|
| **Compiler frontend & VC extractor** | `core/compiler/` (`lexer`, `parser`, `sema*`, `typecheck`, `mir_lower.bm`, `vc_gen.bm`, `vc_gen_expr.bm`) | Semantic fidelity: lowering `.bm` source into `MirModule` and extracting `VcGoal`s that faithfully capture runtime semantics. A bug here can prove the *wrong* formula. |
| **C11 emitter & erasure gate** | `core/compiler/src/emit_c*.bm`, `core/compiler/src/report.bm` | Emits faithful C11 for unproved checks and erases only check IDs whose full sub-obligation set passed `bitmunk-core`. |
| **Standalone certificate checker (`bitmunk-core`)** | `core/verifier/` (pure Bitmunk, zero external deps, ~97 KB source) | Checks `.bmcert` v1 proof rules using arbitrary-precision signed base-10^9 `BigInt` (`arith.bm`) Farkas certificates, congruence closure (`cong.bm`), and strict wire parsing (`wire.bm`). Dual-compiled by the frozen Rust seed (`core/stage0/`) and self-hosted `bin/bitmunk`, and checked for zero `bm_ai_`/`bm_http_`/`bm_par_run`/`bm_race_run`/`reqwest`/`tokio` symbols. |
| **Bootstrap seed** | `core/stage0/` | Frozen minimal Rust compiler used as the root of trust in `Stage 0 -> Stage 1 -> Stage 2 == Stage 3` reproducibility checks (`scripts/bootstrap.sh`). |
| **C compiler & backend** | `clang` / `musl-gcc` + LLVM | Compiles generated strict C11 to native ELF machine code. Not formally verified by Bitmunk. |
| **Native runtime archives** | `libbitmunk_core.a` (always), `libbitmunk_rt.a` (net/concurrency/AI), `libbitmunk_ai.a` (`uses_ai == true`) | Memory management (ARC), checked arithmetic trap helpers, OS/crypto/net syscalls, M:N scheduler, and AI drivers are trusted FFI axioms listed in `ffi_axioms`. |
| **Driver & bootstrap scripts** | `core/compiler/src/driver*.bm`, `core/compiler/src/vc_cache.bm`, `scripts/bootstrap.sh` | Invokes `bitmunk-core`, validates cache read traces (`kernel_sha256`, `iface_sha256`, `body_sha256`, `DEP` hashes), and assembles the Trust Report. |

---

## 3. What Is NOT Guaranteed (Explicit Caveats)

- **Probabilistic AI behavior**: Inside `decide<T>` and `answer<T>`, Bitmunk verifies only the *boundary envelope*—schema validity, finite `Score<MIN, MAX>` / `enum` / `Bool` domain, and executable `where` invariants. It does **not** prove truthfulness, fairness, safety against novel jailbreaks, or accuracy of model outputs.
- **Total correctness, stack overflow, heap OOM, and abort vacuity**: Bitmunk proofs are **partial correctness** with respect to non-trapping execution. Functions can still exhaust the call stack, run out of heap memory, diverge (unless bounded), or hit an explicit trap/`bm_panic`. You **must** still run inline tests and real workloads for progress and resource behavior.
- **C FFI and runtime axioms**: Every runtime primitive in `libbitmunk_core.a` / `libbitmunk_rt.a` / `libbitmunk_ai.a` (and any external `ffi` binding) is assumed sound; bugs inside Rust/C runtime code are outside `.bmcert` verification.
- **Timing, cache, and constant-time side channels**: Contracts and `.bmcert` v1 express functional value properties only. Bitmunk does not prove constant-time execution or resistance to timing/power side channels.
- **Cached or incomplete runs are not ground truth**:
  - When `.bitmunk/cache/` satisfies any certificate (`cached_certs > 0`), `trust.clean` is **`false`**.
  - When any `?` / `?name` hole remains (`holes > 0`), `trust.clean` is **`false`**.
  - When `bitmunk-core` is missing (`core_kernel_present: false`), `trust.clean` is **`false`**.
  - Treat `bitmunk check --allow-holes` and cached runs as fast inner-loop feedback only—never as a final audit sign-off.
- **Dynamic `where` checks outside pure fragment**: Contracts and `where` expressions using runtime helpers like `Str.contains` or `Decimal` comparisons may remain runtime-enforced (`hybrid_runtime_checked`) rather than statically erased.

---

## 4. Known Limitations of `.bmcert` v1 & the Pure-Bitmunk Solver

1. **Linear Integer Arithmetic (LIA) only**:
   - The proof-producing Fourier-Motzkin solver (`vc_solve_lia.bm`) and Farkas checker (`core/verifier/src/linear.bm`) handle linear integer constraints over 64-bit bounds (using 92-bit `VcDInt` in the solver and arbitrary-precision base-10^9 `BigInt` in `bitmunk-core`).
   - Non-linear multiplication (`x * y` with two non-constant variables), general bitwise arithmetic, and non-linear `Decimal`/`Float` reasoning are not discharged by Farkas certificates; they stay runtime-checked or return unknown/budget exceeded.
2. **Bounded solver limits (exit code `3`)**:
   - `vc_solve_lia.bm` enforces hard resource bounds (max 64 atoms, 128 constraints, 96 active rows, plus `--step-limit <N>`).
   - Default `--step-limit` is **`1000`** for `@verified` functions and **`250`** for non-`@verified` functions (`report.bm`).
   - `core/verifier/src/check.bm` caps `CASE_SPLIT` / `SPEC_UNFOLD` nesting depth at `64` (solver caps `CASE_SPLIT` at `16`).
   - Exceeding a budget fails closed with exit code `3` (`E_VERIFICATION_BUDGET`) rather than claiming success or fabricating a counterexample (e.g., integer-gap cases like `2*x == 1` return `VsBudgetExceeded`/`VsRefuted` soundly).
3. **Explicit `AND` / `OR` / equality splitting**:
   - `.bmcert` v1 intentionally omits `AND_INTRO`, `OR_ELIM`, and `EQ_ANTISYM` proof rules to keep the kernel tiny.
   - `vc_gen.bm` flattens conjunctive hypotheses into separate `K` entries, splits conjunctive goals into separate `VcGoal`s, and splits linear equality goals (`a == b`) into `a <= b` and `a >= b` when congruence closure (`CONG`), `REFL`, `FIELD_PROJ`, or `ASSUME` do not directly apply.

---

## 5. Independent Audit Workflow

For high-assurance changes, CI gates, or release reviews, do not rely on a cached `bitmunk check`:

1. **Clean uncached Trust Report (optionally emitting a `.bmcert` bundle)**:
   ```bash
   bitmunk report <path> --no-cache --emit-cert audit.bmcert --json
   ```
   Confirm:
   - exit code `0`
   - `"ok": true`
   - `"trust": { "clean": true, "cached_certs": 0, "holes": 0, "core_kernel_present": true, ... }`
   - review `"world_boundaries"` and `"ffi_axioms"` to ensure no unexpected capabilities or runtimes were linked
   - verify `"core_kernel_sha256"` matches the independently built `bin/bitmunk-core`.

   > Note: Cache entries under `.bitmunk/cache/<sha256>.bmcache` are **not** `.bmcert` files. Always pass `--emit-cert <file.bmcert>` when you want to retain the proof bundle for standalone inspection.

2. **Inspect certificate dependencies and unfolded axioms**:
   ```bash
   bitmunk-core check audit.bmcert --json
   bitmunk-core show audit.bmcert --symbol <mod::fn> --json
   ```
   Verify that every `dep` uses `interface` (not unexpected `body` unfolds) and that the `axioms` list contains only intended `@spec` unfolds and runtime axioms.

3. **Mutation testing (anti-vacuity check)**:
   - Temporarily break a key postcondition (e.g., strengthen `result >= 0` to `result >= 1`) or introduce an off-by-one bug in a `@verified` function body (e.g., `return max_quota - used - 1;`).
   - Run `bitmunk check <path> --no-cache --json` and confirm exit code `1` with `E_VERIFICATION_FAILED` and a sensible counterexample.
   - Revert the mutation and re-run `bitmunk report <path> --no-cache --json` and `bitmunk test <path> --json`.
