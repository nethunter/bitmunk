# Anti-Pitfall Compiler Gates, TDD & Dead-Code Telemetry

Bitmunk treats common LLM failure modes as **hard compile-time or build-time errors**, emitting machine-actionable JSON diagnostics (`--json`) containing the exact invariant violated, a fix hint, and a patch template.

---

## 1. JSON Diagnostic Format

Running `bitmunk check <path> --json` emits a JSON array of diagnostics:

```json
[
  {
    "severity": "error",
    "code": "E_PROSE_COMMENT_BANNED",
    "message": "prose comments are forbidden in Bitmunk source; use @intent(\"...\") or @desc(\"...\")",
    "file": "src/main.bm",
    "line": 4,
    "col": 1,
    "invariant": "prose comments drift from executable code and waste agent context tokens",
    "fix_hint": "Remove the // or /* */ comment and annotate declarations with @intent(\"...\") or requires/ensures."
  }
]
```

---

## 2. Complete Anti-Pitfall Diagnostic Catalog

| Code | What It Prevents | Compiler Enforcement |
|---|---|---|
| `E_PROSE_COMMENT_BANNED` | Stale, verbose AI comments polluting context | Lexer rejects `//` and `/* */` in `.bm` and `acorn.bm`. |
| `E_BUDGET_EXCEEDED` | 2,500-line LLM "God-files" & mega-functions | Enforces `max_file_lines` (default 500), `max_file_ast_nodes` (3500), and `max_fn_lines` (100). |
| `E_IMPORT_CYCLE` | Tangled circular module dependencies | Module imports must form a strict DAG. |
| `E_ORPHAN_MODULE` | Abandoned `.bm` files left behind after refactors | Every `.bm` file in `src/` must be reachable from the package root. |
| `E_STUB_FORBIDDEN` | Reward-hacking empty bodies or `todo()` stubs | Rejects empty function bodies and `todo` / `unimplemented` calls. |
| `E_DUPLICATE_AST_CLONE` | Copy-paste architecture that drifts on bug fixes | α-renaming `structural_hash` flags near-duplicate functions (`>= max_clone_stmts`, default 8). |
| `E_STATIC_DEAD_CODE` | Unreferenced functions and unused enum variants | Static call/reference graph rejects dead code in binary builds. |
| `E_UNTESTED_FUNCTION` | Untested logic shipped with zero test coverage | Every non-`main` function must be transitively exercised by `>= 1` `test` block (unless `--allow-untested` or `@allow_untested`). |
| `E_TAUTOLOGICAL_TEST` | Fake tests like `assert(true)` or empty bodies | Rejects empty tests, `assert(true)`, and `assert_eq(x, x)`. |
| `E_UNUSED_MUST_USE` | Dropped `Result`/`Option`/`Decision` or ignored return values | Every non-`Unit` expression—including `Result<T, E>` and `Decision<T>` calls—must be bound, propagated with `?`, or explicitly discarded with `let _ = ...`. |
| `E_SILENT_ERROR_SWALLOW` | Fail-open `.Err(_) => {}` error hiding | Bans empty/no-op error match arms. |
| `E_MISSING_CAPABILITY` | Hidden I/O, network, FFI, or AI side effects | Modules must declare `uses { ... }` matching all side-effectful calls. |
| `E_DEP_CAPABILITY_VIOLATION` | Supply-chain privilege escalation in dependencies | External Acorn packages cannot use capabilities outside `allow_uses`. |
| `E_LOCKFILE_MISMATCH` | Tampered or hallucinated dependencies | `acorn verify` compares live dependency SHA-256 Merkle hashes against `acorn.lock.json`. |
| `E_TAINT_VIOLATION` | SQLi, command injection, and prompt injection | Blocks `Untrusted<T>` from sinks, `f"..."`, and `decide`/`answer` instruction slots until sanitized. |
| `E_SECRET_LEAK` | Accidental API key / password leaks in logs/JSON | Blocks `Secret<T>` from printing, stringification, JSON encoding, `f"..."`, or tagged strings outside `Secret.expose`. |
| `E_IMPURE_WHERE` | Side effects hiding inside data validators | Restricts `where` clauses to pure expressions (no I/O, AI, concurrency, mutation, or non-`@spec` calls) with zero silent `true` fallbacks; enforced on literals, bindings, and field mutations. |
| `E_IMPURE_CONTRACT` | Side effects or loops inside `requires`/`ensures`/`invariant`/`@spec` | Forbids capability/module calls, `decide`/`answer`, `par`/`par_map`/`race`, mutating methods, assignments, loops, `defer`, `break`, `continue`, and non-`@spec` calls in contracts. |
| `E_UNSUPPORTED_CONTRACT_EXPR` | Silent weakening of unsupported contract/validator expressions | Rejects unsupported methods, generic calls, `?` try, tagged strings, closures, probes, `if` without `else`, and complex expressions inside `where` (fail-closed, never `"true"`). |
| `E_CYCLIC_SPEC` | Non-terminating recursion in `@spec` helpers | 3-color DFS across `@spec` bodies, `requires`, and `ensures` requires `@spec` call edges to form a DAG. |
| `E_UNSOLVED_HOLE` | Shipping placeholder `?` / `?name` holes | Rejects holes in bodies, mocks, and contracts unless `--allow-holes` is passed during iteration (never allowed in contracts or clean reports). |
| `E_NON_EXHAUSTIVE_MATCH` | Unhandled enum, `Bool`, `Option`, or `Result` cases | Requires every variant/value of a known `Bool`, `Option<T>`, `Result<T, E>`, or user `enum` scrutinee to be covered (or `_`). |
| `E_VERIFICATION_FAILED` | Refuted `@verified` contract or safety obligation | Solver produced a counterexample for a `@verified` `requires`/`ensures`/`invariant`/`where`/overflow/division/bounds obligation (`exit 1`). |
| `E_VERIFICATION_BUDGET` | Solver exceeded atom/row/constraint/step limits | Bounded solver did not discharge a `@verified` obligation within `--step-limit` or internal limits (`exit 3`); fails closed rather than assuming success. |
| `E_CERT_INVALID` | Corrupted, tampered, or unsound `.bmcert` v1 proof | Standalone `bitmunk-core` rejected a proof certificate (`exit 1`); uncertified checks are never erased. |
| `E_VERIFIER_MISSING` | Missing standalone `bitmunk-core` verifier binary | `@verified` functions fail closed when `bitmunk-core` is absent (`exit 1`); non-`@verified` builds retain all runtime checks and report `trust.clean: false`. |
| `E_INVALID_DECIDE_TYPE` | Passing open-ended structs/strings into `decide<T>` | Restricts `decide<T>` to `Bool`, finite payload-less `enum`s (2..=255 variants), or `Score<MIN, MAX>`. |
| `E_RUST_SYNTAX` | Ambiguous Rust syntax hallucinated by LLMs | Rejects `::`, `let mut`/`var mut`/`mut` params, `()`, `(A, B)` tuples, `name!(...)`/`vec![...]` macros, `&`, `'a` lifetimes, `\|x\|` closures, `.unwrap()`/`.expect()`, and unimplemented `trait`/`impl`/`extern`/`use`/`mod`/`const`. |
| `E_NONCANONICAL_TYPE` | Cross-language type alias drift | Rejects Rust type names (`i64`, `i32`, `u8`, `usize`, `f64`, `str`, `String`, `bool`, `char`, `Vec`, `HashMap`, `BTreeMap`, `HashSet`, `BTreeSet`, `Box`, `Arc`, `Rc`). |
| `E_IMMUTABLE_BINDING` | Accidental mutation of read-only bindings | Rejects reassigning, field-writing, or mutating methods on `let` bindings, params, `for` vars, and `match` bindings (builder handles `StrBuf`/`ByteBuf` remain appendable via `let`). |
| `E_MISSING_RETURN` | Silent implicit fallthrough in value functions | Non-`Unit` functions and `-> R` typed closures must `return <expr>;` on all paths. |
| `E_MISSING_YIELD` | Implicit Rust tail expressions in multi-statement blocks | Multi-statement (`>= 2` stmts) value blocks (`if`/`match`/`{ ... }`) must produce a value with `yield <expr>;` (single-expression `{ expr }` blocks stay concise). |
| `E_YIELD_OUTSIDE_BLOCK` | Confusing `yield` with function `return` | Rejects `yield` outside value-producing `if`, `match`, or `{ ... }` blocks. |
| `E_UNREACHABLE_CODE` | Dead code or `return` inside every branch of a value RHS | Rejects statements after unconditional `return`/`yield`/`break`/`continue`, or `let`/`var`/assign RHS where all branches `return`. |
| `E_INVALID_VARIANT_NAME` | Lowercase enum variants ambiguous with fields/methods | Requires every declared enum variant to start with ASCII `A-Z` (`PascalCase`). |
| `E_BARE_VARIANT_PATTERN` | Ambiguous bare uppercase variant names in `match` | Requires `.Variant` or `Enum.Variant` for non-builtin enum variants in `match` patterns. |
| `E_UNKNOWN_VARIANT` | Non-existent `.Variant` or `Enum.Variant` reference | Validates variant names against the expected or qualified enum declaration. |
| `E_AMBIGUOUS_VARIANT` | Leading-dot `.Variant` matching multiple enums | Requires `Enum.Variant` when expected type context cannot disambiguate `.Variant`. |

### 4-Way CLI Exit Codes

Both `bitmunk` and `bitmunk-core` use a stable 4-way exit code contract for CI and agent loops:

| Exit Code | Meaning | Typical Triggers |
|---|---|---|
| `0` | **OK** | All checks, tests, builds, or certificate checks succeeded. |
| `1` | **Refused / Error** | Compile/sema diagnostic, test failure, `E_VERIFICATION_FAILED`, `E_CERT_INVALID`, `E_VERIFIER_MISSING`, or missing cert file. |
| `2` | **CLI Error** | Unknown subcommand/flag, missing required argument, or invalid `--step-limit` / flag value. |
| `3` | **Solver Budget Exceeded** | `E_VERIFICATION_BUDGET` — bounded solver hit atom/constraint/row/depth/`--step-limit` without proving or refuting. |

---

## 3. Three-Layer TDD & Runtime Dead-Code Monitoring

1. **Layer 1 — Static Gate (`bitmunk check`)**: Rejects orphaned modules, dead functions, unused variants, and functions with zero test coverage.
2. **Layer 2 — Mandatory Compile-Time TDD (`bitmunk build` / `bitmunk test`)**: `bitmunk build` compiles and runs the inline test binary *before* emitting the production binary (stripping all `test` blocks from production output). Test executions increment `test_calls` in `.bitmunk/liveness.json`.
3. **Layer 3 — Runtime Execution Telemetry (`.bitmunk/liveness.json`)**:
   - Production binaries (unless built with `--no-liveness`) embed 1-instruction relaxed atomic counters (`_Atomic uint64_t`) on every function entry (`fn:<mod>::<name>`) and branch (`branch:<mod>::<name>#<idx>`).
   - Counters atomically delta-merge via `flock` + `rename` into `.bitmunk/liveness.json` on process exit (`atexit`) **and** on `SIGUSR1` (handled via an async-signal-safe self-pipe watcher thread for long-running web servers).

Query live vs. dead code anytime with:

```bash
bitmunk deadcode <path> --json
# or reset accumulated counters:
bitmunk deadcode <path> --reset
```

Every coverage site is classified into one of three buckets:
- **`active_at_runtime`** — `runtime_calls > 0`
- **`never_called_at_runtime`** — `test_calls > 0 && runtime_calls == 0` *(exercised only by mocked unit tests, never hit in real runs!)*
- **`never_called_anywhere`** — `test_calls == 0 && runtime_calls == 0`

---

## 4. `bitmunk map --json` (Merkle Context Graph for LLMs)

Instead of forcing an LLM to read an entire repository to determine the ripple impact of an edit, `bitmunk map <path> --json` outputs a compact symbol index containing:
- `root_merkle_sha256` and per-module `merkle_sha256`
- Declared `uses_caps` and `imports`
- Per-symbol `structural_hash`, `calls`, reverse `callers` (exact impact boundary), and `is_tested` status.
