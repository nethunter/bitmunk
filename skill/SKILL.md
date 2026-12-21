---
name: bitmunk-lang
description: Write, check, build, package, deploy, and maintain Bitmunk (.bm) programs with its LL(1) grammar, 10 anti-pitfall compiler rules, 7-pillar data types and where refinements, first-party AI primitives (decide<T>, answer<T>), colorless M:N structured concurrency (par, par_map, race), Acorn package manager, bmdock FROM scratch OCI container packaging, LLM JSON maintenance commands, and generic web primitives.
---

# Bitmunk (`.bm`) Language & Tooling

Bitmunk is a statically typed, compiled, native-ELF language designed to be written and maintained safely by both humans and LLMs. It compiles `.bm` source to strict C11 (linked against slim `libbitmunk_core.a` by default, `libbitmunk_rt.a` when `net`/concurrency/AI are used, and `libbitmunk_ai.a` only when `uses_ai == true`).

## 0. Installing Bitmunk (Agent Self-Setup)

Install Bitmunk yourself — do **not** ask the user to run installation commands:

1. Check if already installed:
   ```sh
   command -v bitmunk && bitmunk --version
   ```
2. If missing, install the prebuilt `bitmunk`, `acorn`, and `bitmunk-core` binaries:
   ```sh
   curl -fsSL https://raw.githubusercontent.com/nethunter/bitmunk/main/scripts/install.sh | sh
   export PATH="$HOME/.bitmunk/bin:$PATH"
   ```
3. Fallback (if prebuilt binaries are unavailable for the current platform or you need to build from source):
   ```sh
   git clone https://github.com/nethunter/bitmunk && cd bitmunk && make bootstrap
   ```
   (Produces `bin/bitmunk`, `bin/acorn`, and `bin/bitmunk-core`.)

## 1. Canonical LL(1) Syntax & 10 Anti-Pitfall Compiler Rules

1. **Zero prose comments (`E_PROSE_COMMENT_BANNED`)**: `//` and `/* ... */` are lex errors in `.bm` and `acorn.bm`. Document intent and AI semantics with structured attributes instead:
   - `@intent("short summary")` on functions, structs, enums
   - `@desc("semantic description")` on enum variants, struct fields, types
   - `@live_ai` on tests that call live AI endpoints
   - `@allow_untested` on rare functions exempt from `E_UNTESTED_FUNCTION`
2. **Hard size budgets (`E_BUDGET_EXCEEDED`)**: Default limits (overridable in `acorn.bm` `arch`): 500 lines/file, 3500 AST nodes/file, 100 lines/function, 8 clone statements.
3. **Strict DAG imports & zero orphans (`E_IMPORT_CYCLE`, `E_ORPHAN_MODULE`)**: Every `.bm` file in `src/` must be reachable from `src/main.bm` (or `src/lib.bm`) with no circular imports. Use `.` exclusively: `import types;` (`src/types.bm`) or `import pkg_name.mod_name;` (`<dep.path>/src/mod_name.bm`).
4. **AST clone rejection (`E_DUPLICATE_AST_CLONE`)**: Functions are hashed with alpha-renamed local identifiers; near-duplicate copy-paste blocks (>= `max_clone_stmts` statements) fail compilation.
5. **Zero stubs (`E_STUB_FORBIDDEN`)**: Empty bodies (`{}`), `todo(...)`, and `unimplemented(...)` are rejected.
6. **Taint & secret tracking (`E_TAINT_VIOLATION`, `E_SECRET_LEAK`)**:
   - `Untrusted<T>` cannot enter SQL/shell string concat, `f"..."`, `fs.*`, `proc.*`, or the question/prompt slot of `decide<T>`/`answer<T>`. Sanitize with `Untrusted.validate(x)?` or `Json.decode_validated<T>(raw)?`.
   - `Secret<T>` cannot be printed, stringified, concatenated, JSON-encoded, or interpolated into `f"..."` or tagged strings. Unwrap only with `Secret.expose(tok, fn(raw: Str) -> R { ... })` under `uses { secret.expose }`.
7. **`must_use`, explicit `return`/`yield`, & no silent error swallows (`E_UNUSED_MUST_USE`, `E_MISSING_RETURN`, `E_MISSING_YIELD`, `E_YIELD_OUTSIDE_BLOCK`, `E_UNREACHABLE_CODE`, `E_SILENT_ERROR_SWALLOW`)**: Non-`Unit` return values must be bound or used. Non-`Unit` functions and `-> R` typed closures require explicit `return <expr>;` on all paths. Single-expression `match` arms and `{ expr }` branches omit `yield`, while multi-statement (`>= 2` stmts) value blocks require explicit `yield <expr>;` (`return` exits the enclosing `fn`). Unreachable statements or `let`/`var`/assign RHS expressions that `return` on all branches fail with `E_UNREACHABLE_CODE`. `.Err(_) => {}` arms are rejected.
8. **Capability declarations (`E_MISSING_CAPABILITY`, `E_DEP_CAPABILITY_VIOLATION`)**: Modules declare side effects in their header:
   `module app.triage uses { io, fs, env, net, crypto, proc, ai.decide, ai.answer, secret.expose }`
   Dependencies cannot use capabilities outside the consumer's `allow_uses: [...]` list.
9. **Mandatory TDD (`E_UNTESTED_FUNCTION`, `E_TAUTOLOGICAL_TEST`, `E_STATIC_DEAD_CODE`)**: Every non-`main` function must be called by at least one non-tautological `test "..." { ... }` block (empty tests, `assert(true)`, and `assert_eq(x, x)` are rejected). Pure `where` clauses cannot call I/O or AI (`E_IMPURE_WHERE`).
10. **Zero implicit coercions & zero Rustisms (`E_TYPE_MISMATCH`, `E_RUST_SYNTAX`, `E_NONCANONICAL_TYPE`, `E_IMMUTABLE_BINDING`)**: `Int`, `Float`, and `Decimal` never coerce implicitly. Use strictly read-only `let` vs mutable `var` (never `let mut`). Use `PascalCase` `.Variant`/`Enum.Variant` (`E_INVALID_VARIANT_NAME`) and `.` module paths (never `::`). Unparenthesized `if c { a } else { b }.method()` and `match x { ... }.method()` work for lowercase fields/methods. Avoid Rust macros (`println!`, `vec!`), `&`, `'a`, `|x|`, `.unwrap()`/`.expect()`, positional tuples `()`/`(A, B)`, unimplemented `trait`/`impl`/`extern`/`use`/`mod`/`const`, and Rust type aliases (`i64`, `f64`, `u8`, `String`, `Vec`, `HashMap`, etc.).

### Minimal Valid Module Skeleton

```bm
module main uses { io }
import helper;

@intent("Run demo")
pub fn main() -> Int {
    let out = double_val(21);
    println(f"result={out}");
    return 0;
}

test "double_val computes twice input" {
    assert_eq(double_val(21), 42);
}
```

## 2. 7-Pillar Data Types & Executable `where` Refinements

- **Primitives**: `Int` (checked 64-bit signed), `Float`, `Bool`, `Str`, `Bytes`, `Char`, `Byte`, `Unit`, `Decimal` (exact 128-bit, literal `19.99d`), `Uuid`, `Duration` (`100ms`, `5s`, `2m`), `Instant`.
- **Bindings**: `let` is strictly read-only (`E_IMMUTABLE_BINDING`); declare mutable bindings with `var`. Function/closure params, `for` vars, and `match` bindings are always read-only. Builder handles (`StrBuf`, `ByteBuf`) remain appendable via `let`.
- **Refinement aliases**: `pub type Email = Str where self.contains("@")`
- **Structs with invariants**:
  ```bm
  pub struct Ticket {
      @desc("Unique ticket identifier")
      pub id: Uuid,
      pub amount: Decimal,
      pub subject: Str,
  } where self.amount >= 0.00d && self.subject != ""
  ```
- **Enums & recursive ADTs** (automatically ARC-boxed when recursive; variants must be `PascalCase` [`E_INVALID_VARIANT_NAME`]; use `.Variant` / `.Variant(args)` or `Enum.Variant` / `Enum.Variant(args)` — `E_BARE_VARIANT_PATTERN`/`E_UNKNOWN_VARIANT`/`E_AMBIGUOUS_VARIANT` enforce clarity):
  ```bm
  pub enum Queue {
      @desc("Billing, invoices, and refunds")
      Billing,
      @desc("Technical troubleshooting")
      Technical,
      @desc("General inquiries")
      Other,
  }
  ```
- **Strings & interpolation**: `f"hello {x}"` returns `Str` (auto-formatting `Int`, `Float`, `Decimal`, `Bool`, `Char`, `Uuid`, `Str`). `sql"..."` and `html"..."` return `Interp`.
- **Collections & wrappers**: `List<T>`, `Map<K, V>`, `Set<T>`, `StrBuf`, `ByteBuf`, `Option<T>`, `Result<T, E>` (bare or `.Ok`/`.Err`/`.Some`/`.None`; use `.Ok()` / `Ok()` / `.Ok(Unit)` for `Result<Unit, E>`), `Decision<T>`, `Untrusted<T>`, `Secret<T>`, `Score<MIN, MAX>`, `Json`, `Interp`. No positional tuples — use named `struct` types.
- **Contracts & cleanup**: `requires <pure_expr>`, `ensures <pure_expr>` (using `result`), and LIFO `defer { ... }` blocks executed on `return`, `yield`, `?`, `break`, `continue`, and scope exit.
- **Generics**: Static monomorphization via `struct Pair<A, B>` and `fn id<T>(x: T) -> T` (no `trait`/`impl`/`extern`).

## 3. First-Party AI Primitives: `decide<T>` vs `answer<T>`

Both return `Result<..., Str>` and require the matching capability (`ai.decide`, `ai.answer`). When a program has `uses_ai == false`, `bitmunk_ai.h` and `libbitmunk_ai.a` are omitted completely.

- **`decide<T>(context, question) -> Result<Decision<T>, Str>`**: Constrained classification/scoring (`E_INVALID_DECIDE_TYPE` rejects invalid types).
  - Allowed `T`: `Bool`, payload-less `enum` with >= 2 variants (annotated with `@desc`), or `Score<MIN, MAX>` (`MIN < MAX`, range <= 255).
  - `Decision<T>` fields: `.value`, `.confidence` (`Float`), `.expected` (`Float`), `.probs` (`Map<Str, Float>`), `.route_review` (`Bool`), `.model_used` (`Str`).
  - Local driver: **Laya** (`POST /v1/systemone`). Cloud driver: **Gemini Decision 2** (`/v1beta/decisions` with fallback).
- **`answer<T>(context, prompt) -> Result<T, Str>`**: Structured generation with compile-time JSON Schema derived from `T` and runtime `where`-clause validation (`Json.decode_validated<T>`).
  - Local driver: **Qwen** (`POST /v1/chat/completions` OpenAI-compat or `/api/chat` Ollama). Cloud driver: **Gemini** `generateContent` JSON Schema.
- **Offline deterministic mocking**:
  ```bm
  test "mocked triage" with mock {
      decide<Queue> => .Billing,
      decide<Score<1, 5>> => 4,
      decide<Bool> => false,
      answer<DraftReply> => "{\"subject\":\"Re: Invoice\",\"body\":\"Refund queued.\"}",
  } {
      let res = triage_ticket(Untrusted.new(sample));
      match res {
          .Ok(o) => assert(o.queue == .Billing),
          .Err(e) => assert(false),
      }
  }
  ```
- **Live AI tests**: Tag with `@live_ai`; skipped in default `test`, executed with `bitmunk test --live-ai`.

### Runtime AI Environment Variables

| Variable | Purpose |
| --- | --- |
| `BITMUNK_AI_PROFILE` | `cascade` (default), `local`, `cloud`, `laya`, `gemini-decision-2`, `qwen`, `gemini` |
| `BITMUNK_AI_CONFIG` | Optional JSON config file path (lower precedence than env vars) |
| `BITMUNK_LAYA_URL` / `BITMUNK_LAYA_MODEL` | Laya server URL (default `http://127.0.0.1:8000`) & model |
| `BITMUNK_QWEN_URL` / `BITMUNK_QWEN_MODEL` / `BITMUNK_QWEN_MODE` | Qwen URL (default `http://127.0.0.1:11434`), model, `openai` or `ollama` |
| `GEMINI_API_KEY` (or `BITMUNK_GEMINI_API_KEY`) | Gemini API key (required for `cloud`/`cascade`) — never log or print |
| `BITMUNK_GEMINI_BASE_URL` | Override Gemini endpoint base URL |
| `BITMUNK_DECIDE_MODEL` / `BITMUNK_ANSWER_MODEL` / `BITMUNK_FALLBACK_MODEL` | Override Gemini model names |
| `BITMUNK_CASCADE_MIN_CONFIDENCE` | Cascade escalation threshold in `0.0..=1.0` (default `0.80`) |
| `BITMUNK_STRICT_DECISIONS_ENDPOINT` | `1`/`true` to fail instead of falling back if `/v1beta/decisions` is unavailable |
| `BITMUNK_AI_TIMEOUT_MS` | Per-request timeout in ms |

Profile precedence: compiled `--ai-profile` -> `BITMUNK_AI_PROFILE` -> `BITMUNK_AI_CONFIG` -> `cascade`.

## 4. Colorless M:N Structured Concurrency

No `async`/`await` function coloring; all constructs require explicit bounds:

```bm
let both = par {
    route_dec: decide<Queue>(ctx, "Which queue owns this ticket?"),
    urg_dec: decide<Score<1, 5>>(ctx, "Urgency 1 to 5?"),
} timeout(10s);

let mapped = par_map(items, limit: 4, timeout: 5s, fn(x: Int) -> Int {
    return x * 2;
});

let fastest = race {
    compute_a(x),
    compute_b(x),
} timeout(500ms);
```

## 5. Acorn Package Manager (`acorn.bm` & `acorn.lock.json`)

Native manifest syntax (no prose comments allowed):

```bm
Package {
    name: "web_primitives_poc",
    version: "0.1.0",
    ai_profile: "none",
    arch: Arch {
        max_file_lines: 500,
        max_file_ast_nodes: 3500,
        max_fn_lines: 100,
        max_clone_stmts: 8,
    },
    deps: [
        Dep { name: "bm_web_kit", path: "../../packages/bm_web_kit", allow_uses: ["crypto"] },
    ],
}
```

Commands (standalone `acorn` binary built from `core/acorn/`):
- `acorn templates [--json]` — list quick-start & binding templates (`cli`, `lib`, `web`, `ai-agent`, `macos-ui`, `android-app`, `ffi-binding`)
- `acorn new <name> [-t/--template <id>] [--lib]` — scaffold a package with `acorn.bm`, `acorn.lock.json`, and starter sources
- `acorn add <name> --path <dir> [--store] [--version <v>] --allow-uses <caps>` — add a dependency (optionally imported into `~/.acorn/store/v1/<sha256>`)
- `acorn install [dir]` — verify local store and lockfile entries
- `acorn lock [dir]` — compute deterministic SHA-256 Merkle hashes into `acorn.lock.json`
- `acorn verify [dir] [--json]` — verify lockfile integrity (`E_LOCKFILE_MISMATCH` on tamper) and capability ceilings
- `acorn tree [dir] [--json]` — print dependency DAG and allowed capabilities
- `acorn search [query] [--json]` — search local store and built-in binding catalog
- `acorn store [status|path] [--json]` — inspect the local content-addressable store
- `acorn build [dir] [--ai-profile=...]` — delegate to `bitmunk build` (verifies lockfile by default)
- `acorn test [dir] [--live-ai] [--json]` — delegate to `bitmunk test`
- `acorn deadcode [dir] [--json]` — delegate to `bitmunk deadcode`
- `acorn map [dir] [--json]` — delegate to `bitmunk map`

## 6. LLM Maintenance Workflow

1. **Orient**: Run `bitmunk map <path> --json` to inspect module Merkle hashes, exported symbols, test status, and reverse callers before editing.
2. **Edit & check**: Make minimal, comment-free edits within file/function budgets; run `bitmunk check <path> --json` and fix every diagnostic using its `code`, `invariant`, `fix_hint`, and `patch_template`.
3. **Verify**: Run `bitmunk test <path> --json` (and `--live-ai` when touching AI prompts/types), plus `acorn verify --json` when dependencies change.
4. **Build & audit liveness**: Run `bitmunk build <path>` (optional `--emit-llvm` / `--emit-asm`), execute the binary so `.bitmunk/liveness.json` records runtime hits, then run `bitmunk deadcode <path> --json` to prune `never_called_at_runtime` code.

### Verified-Coding Agent Inner Loop (`@verified` & `@spec`)

When authoring or modifying `@verified` pure logic (see `docs/THREAT_MODEL.md` and `examples/verified_triage_core/`):

1. **Specs first & strict `World` split**: Write `requires`/`ensures`/`where` contracts and pure `@spec` helpers *before* implementing function bodies. Keep `@verified` pure business logic separate from `decide<T>`, `answer<T>`, and capability I/O `World` edges.
2. **Fast targeted inner loop**: Iterate with:
   ```bash
   bitmunk check <path> --only <fn> --allow-holes --json
   ```
   Use `?name` holes for unfinished sub-expressions, `{! expr !}` probes to inspect runtime intermediates (never inside contracts), and solver counterexamples (`E_VERIFICATION_FAILED`) to fix missing preconditions, loop invariants (`while cond invariant <expr>`), or implementation bugs. Exit code `3` (`E_VERIFICATION_BUDGET`) means the bounded solver hit its limit—simplify the obligation or split helpers (or tune `--step-limit <N>`).
3. **Anti-reward-hacking rule**: **NEVER** weaken `ensures`, strengthen `requires`, delete `where`, replace contracts with tautologies, or remove `@verified` just to make a check pass. Fix the code, supply a missing valid loop invariant, or stop and ask the user if the spec itself is genuinely wrong.
4. **Clean sign-off & mutation testing**:
   - Finish with `bitmunk report <path> --no-cache --json` and verify `"ok": true` and `"trust": { "clean": true }` (`cached_certs: 0`, `holes: 0`, `core_kernel_present: true`).
   - Run **mutation testing**: temporarily break a `@verified` body or tighten a postcondition, confirm `bitmunk check <path> --no-cache --json` refuses with exit `1` (`E_VERIFICATION_FAILED`), then revert and re-verify `bitmunk test <path> --json`.

## 7. Generic Laravel-Enabling Web Primitives

- **Zero-macro DTO reflection**: Compile-time `BmTypeInfo` metadata enables `Json.decode_validated<T>(raw)` and JSON Schema emission with `where` enforcement.
- **Tagged safe interpolation**: `sql"SELECT * FROM orders WHERE id = {id}"` and `html"<h1>Hello {name}</h1>"` produce `Interp` (`BmInterp`) keeping static literal `parts`, runtime `args`, and per-arg `arg_tainted` flags separate for parameterized SQL and XSS auto-escaping.
- **Taint & secret wrappers**: `Untrusted<T>` enforces explicit sanitization; `Secret<T>` prevents accidental logging/serialization outside `Secret.expose` (`uses { secret.expose }`).
- **Capability DI**: `uses { ... }` modules are auditable and swappable in unit tests via `with mock { ... }` and helper injection.
- **Scoped cleanup**: `defer { ... }` guarantees LIFO transaction rollback or resource cleanup on every exit path.
- **Exact money & stdlib**: `Decimal` (`19.99d`), `Uuid.v4()` / `Uuid.parse()`, `crypto.sha256_hex` / `hmac_sha256_hex` / `argon2_hash` / `argon2_verify`, `http.get` / `http.post_json`, and `par_map` M:N request handling.

## 8. Mandatory Container Packaging & Deployment (`bmdock`)

Every Bitmunk service or binary container build and deployment (Cloud Run `BYOP`, Docker, OCI registries) MUST use **`bmdock`** to build a minimal, daemonless **`FROM scratch`** static musl OCI container image instead of `--no-build --base-image=osonly24` or hand-written Dockerfiles:

- Build & package via `bitmunk build <path> --release --static --docker -t <registry>/<repo>/<image>:<tag>` (or `bin/bmdock build <path> --tag <image:tag> [--push] [--load] [--port 8080/tcp]`), pushing directly to Artifact Registry / your OCI registry and deploying to Cloud Run via `gcloud run deploy <service> --image=<registry>/<repo>/<image>:<tag> ...`.
- Only fall back to `--no-build --base-image=osonly24 --run-upload` when deploying to a **Starter Tier** GCP project that blocks custom images / Artifact Registry.
- Bitmunk's musl runtime embeds `rustls` and `webpki-roots` directly into the static ELF binary, so `FROM scratch` images require zero OS base layer and no `/etc/ssl/certs`.

