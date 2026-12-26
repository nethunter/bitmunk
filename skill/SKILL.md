---
name: bitmunk-lang
description: Write, check, build, package, deploy, and maintain Bitmunk (.bm) programs with its LL(1) grammar, 10 anti-pitfall compiler rules, 7-pillar data types and where refinements, stdlib and http.serve quick reference, Json.schema<T>() and Bitmunk Typed RPC (bm_web_kit v0.3.0), Secret<T> credential hygiene, first-party AI primitives (decide<T>, answer<T>), colorless M:N structured concurrency (par, par_map, race), Acorn package manager, bmdock FROM scratch OCI container packaging, @verified proofs, and LLM JSON maintenance commands.
---

# Bitmunk (`.bm`) Language & Tooling

Bitmunk is a statically typed, compiled, native-ELF language designed to be written and maintained safely by both humans and LLMs. It compiles `.bm` source to strict C11 (linked via `clang` against slim `libbitmunk_core.a` by default — containing `bm-core`, `bm-os`, and `bm-crypto` — `libbitmunk_rt.a` when `net`/concurrency/AI are used, and `libbitmunk_ai.a` only when `uses_ai == true`).

## 0. Installing Bitmunk (Agent Self-Setup)

Install Bitmunk yourself — do **not** ask the user to run installation commands (requires **`clang`** on `PATH` to link compiled binaries):

1. Check if already installed:
   ```sh
   command -v bitmunk && bitmunk --version
   ```
2. If missing, install the prebuilt **`bitmunk`**, **`acorn`**, **`bitmunk-core`**, and **`bmdock`** binaries (plus `lib/musl/*.a` on Linux):
   ```sh
   curl -fsSL https://github.com/bitmunk-ai/bitmunk/releases/latest/download/install.sh | sh
   export PATH="$HOME/.bitmunk/bin:$PATH"
   ```
   (Pin version or directory via `curl -fsSL ... | BITMUNK_VERSION=v0.2.1 BITMUNK_INSTALL_DIR="$HOME/.local/bitmunk" sh`.)
3. Fallback (if prebuilt binaries are unavailable for the current platform or you need to build from source):
   ```sh
   git clone https://github.com/bitmunk-ai/bitmunk && cd bitmunk && make bootstrap && make runtime-musl tools
   ```
   (Produces `bin/bitmunk`, `bin/acorn`, `bin/bitmunk-core`, and `bin/bmdock`.)

## 1. Canonical LL(1) Syntax & 10 Anti-Pitfall Compiler Rules

1. **Zero prose comments (`E_PROSE_COMMENT_BANNED`)**: `//` and `/* ... */` are lex errors in `.bm` and `acorn.bm`. Document intent and AI semantics with structured attributes instead:
   - `@intent("short summary")` on functions, structs, enums
   - `@desc("semantic description")` on enum variants, struct fields, types
   - `@verified` / `@spec` on formally verified functions and pure spec helpers
   - `@live_ai` on tests that call live AI endpoints
   - `@allow_untested` on rare functions exempt from `E_UNTESTED_FUNCTION`
2. **Hard size budgets (`E_BUDGET_EXCEEDED`)**: Default limits (overridable in `acorn.bm` `arch`): 500 lines/file, 3500 AST nodes/file, 100 lines/function, 8 clone statements.
3. **Strict DAG imports & zero orphans (`E_IMPORT_CYCLE`, `E_ORPHAN_MODULE`)**: Every `.bm` file in `src/` must be reachable from `src/main.bm` (or `src/lib.bm`) with no circular imports. Use `.` exclusively: `import types;` (`src/types.bm`) or `import pkg_name.mod_name;` (`<dep.path>/src/mod_name.bm`).
4. **AST clone rejection (`E_DUPLICATE_AST_CLONE`)**: Functions are hashed with alpha-renamed local identifiers; near-duplicate copy-paste blocks (>= `max_clone_stmts` statements) fail compilation.
5. **Zero stubs (`E_STUB_FORBIDDEN`)**: Empty bodies (`{}`), `todo(...)`, and `unimplemented(...)` are rejected.
6. **Taint & secret tracking (`E_TAINT_VIOLATION`, `E_SECRET_LEAK`)**:
   - `Untrusted<T>` cannot enter SQL/shell string concat, `f"..."`, `fs.*`, `proc.*`, or the question/prompt slot of `decide<T>`/`answer<T>`. Sanitize with `Untrusted.validate(x)?` or `Json.decode_validated<T>(raw)?`.
   - `Secret<T>` cannot be printed, stringified, concatenated, JSON-encoded, stored in `cache.*`, written via `fs.{write_str,append_str}`, or interpolated into `f"..."` or tagged strings. Unwrap only with `Secret.expose(tok, fn(raw: Str) -> R { ... })` under `uses { secret.expose }`.
7. **`must_use`, explicit `return`/`yield`, & no silent error swallows (`E_UNUSED_MUST_USE`, `E_MISSING_RETURN`, `E_MISSING_YIELD`, `E_YIELD_OUTSIDE_BLOCK`, `E_UNREACHABLE_CODE`, `E_SILENT_ERROR_SWALLOW`)**: Non-`Unit` return values must be bound or used. Non-`Unit` functions and `-> R` typed closures require explicit `return <expr>;` on all paths. Single-expression `match` arms and `{ expr }` branches omit `yield`, while multi-statement (`>= 2` stmts) value blocks require explicit `yield <expr>;` (`return` exits the enclosing `fn`). Unreachable statements or `let`/`var`/assign RHS expressions that `return` on all branches fail with `E_UNREACHABLE_CODE`. `.Err(_) => {}` arms are rejected.
8. **Capability declarations (`E_MISSING_CAPABILITY`, `E_DEP_CAPABILITY_VIOLATION`)**: Modules declare side effects in their header (9 active capabilities; `http` aliases `net`; `ffi` is reserved/unimplemented):
   `module app.triage uses { io, fs, env, net, crypto, proc, ai.decide, ai.answer, secret.expose }`
   Dependencies cannot use capabilities outside the consumer's `allow_uses: [...]` list.
9. **Mandatory TDD (`E_UNTESTED_FUNCTION`, `E_TAUTOLOGICAL_TEST`, `E_STATIC_DEAD_CODE`)**: Every non-`main` function must be called by at least one non-tautological `test "..." { ... }` block (empty tests, `assert(true)`, and `assert_eq(x, x)` are rejected). Pure `where` clauses cannot call I/O or AI (`E_IMPURE_WHERE`).
10. **Strict types & zero Rustisms (`E_TYPE_MISMATCH`, `E_RUST_SYNTAX`, `E_NONCANONICAL_TYPE`, `E_IMMUTABLE_BINDING`, `E_UNKNOWN_FUNCTION`, `E_UNKNOWN_NAMESPACE`, `E_UNKNOWN_METHOD`)**: `Decimal` never coerces implicitly with `Int`/`Float`. Use strictly read-only `let` vs mutable `var` (never `let mut`). Use `PascalCase` `.Variant`/`Enum.Variant` (`E_INVALID_VARIANT_NAME`) and `.` module paths (never `::`). Unparenthesized `if c { a } else { b }.method()` and `match x { ... }.method()` work for lowercase fields/methods. Avoid Rust macros (`println!`, `vec!`), `&`, `'a`, `|x|`, `.unwrap()`/`.expect()`, positional tuples `()`/`(A, B)`, unimplemented `trait`/`impl`/`extern`/`use`/`mod`/`const`, and Rust type aliases (`i64`, `f64`, `u8`, `String`, `Vec`, `HashMap`, etc.).

### Reserved Keywords & String Escapes

- **Reserved keywords** (do not use as variable/parameter names — note **`limit`**):
  `module`, `import`, `uses`, `pub`, `type`, `where`, `struct`, `enum`, `fn`, `requires`, `ensures`, `let`, `var`, `mut`, `return`, `yield`, `if`, `else`, `match`, `while`, `for`, `in`, `break`, `continue`, `defer`, `par`, `par_map`, `race`, `timeout`, `limit`, `decide`, `answer`, `test`, `with`, `mock`, `true`, `false`, `self`.
- **Tagged & `f"..."` string escapes**: Use **`\{` and `\}`** for literal braces (NOT `{{`/`}}`). Standard escapes: `\n`, `\r`, `\t`, `\0`, `\\`, `\"`, `\'`. `\u{HEX}` only preserves ASCII/control `<= 0x7e` (`> 0x7e` currently becomes `"?"`) — put literal UTF-8 directly in source strings instead.

### Minimal Valid Module Skeleton

```bm
module main uses { io }

@intent("Double an integer value")
fn double_val(x: Int) -> Int {
    return x * 2;
}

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

- **Primitives**: `Int` (checked 64-bit signed), `Float`, `Bool`, `Str`, `Bytes`, `Char`, `Byte`, `Unit`, `Decimal` (exact 128-bit, literal `19.99d`), `Uuid`, `Duration` (`10ns`, `50us`, `100ms`, `5s`, `2m`, `1h`), `Instant` (`Instant.now().elapsed_ms()`, `Instant.unix_ms()`, `Instant.unix_sec()`).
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
- **Strings & interpolation**: `f"hello {x}"` returns `Str` (auto-formatting scalars and JSON-serializing `struct`/`enum`). `sql"..."` and `html"..."` return `Interp` (`.render()`, `.tag_name()`/`.tag`, `.parts()`, `.args()`, `.is_arg_tainted(i)`). `html"..."` auto-escapes HTML entities on `.render()` and `f"{html_interp}"`.
- **Collections & wrappers**: `List<T>` (0-indexed), `Map<Str, V>` (`Str` keys only — **always write explicit `Map.new<Str, V>()`**, never bare `Map.new()`!), `Set<Str>` (`Str` items only), `StrBuf`, `ByteBuf`, `Option<T>`, `Result<T, E>` (bare or `.Ok`/`.Err`/`.Some`/`.None`; use `.Ok()` / `Ok()` / `.Ok` for `Result<Unit, E>`; **no `==`/`!=` on `Option`/`Result`** — use `match`, `.is_some()`, `.is_none()`, `.is_ok()`, `.is_err()`, `.unwrap_or(def)`), `Decision<T>`, `Untrusted<T>`, `Secret<T>`, `Score<MIN, MAX>`, `Json`, `Interp`. No positional tuples — use named `struct` types.
- **Contracts & cleanup**: `requires <pure_expr>`, `ensures <pure_expr>` (using `result`), and LIFO `defer { ... }` blocks executed on `return`, `yield`, `?`, `break`, `continue`, and scope exit.
- **Generics**: Static monomorphization via `struct Pair<A, B>` and `fn id<T>(x: T) -> T` (no `trait`/`impl`/`extern`).

### Stdlib & `http.serve` Quick Reference

Full signatures, return/error types, and unexposed API table live in **[`docs/stdlib-reference.md`](../docs/stdlib-reference.md)**:

- **I/O & builtins**: `println(s)`, `eprintln(s)`, `io.println(s)`, `io.eprintln(s)`, `assert(cond[, msg])`, `assert_eq(a, b)` *(no `print`/`io.print`)*.
- **`env`**: `env.args() -> List<Str>` (`args[0]` is executable), `env.cwd() -> Str`, `env.get(k) -> Option<Str>`.
- **`fs`**: `fs.exists(p)`, `fs.is_dir(p)`, `fs.mtime_ms(p)`, `fs.read_to_str(p)`, `fs.write_str(p, s)`, `fs.append_str(p, s)` *(creates parent dirs; `E_SECRET_LEAK` on `Secret<T>`)*, `fs.read_bytes(p)`, `fs.write_bytes(p, b)`, `fs.mkdir_all(p)`, `fs.remove_file(p)`, `fs.rename(src, dst)`, `fs.link(src, dst)`, `fs.read_dir(p)`, `fs.canonicalize(p)`.
- **`proc`**: `proc.run(cmd, args)`, `proc.run_checked(cmd, args)`, `proc.exec_inherit(cmd, args)` *(`--docker`/`bmdock` require `--allow-proc` or fail `E_SCRATCH_PROC_FORBIDDEN`)*.
- **`crypto`**: `crypto.sha256_hex(Str|Bytes) -> Str`, `crypto.hmac_sha256_hex(Bytes, Bytes) -> Str` *(both `Bytes`!)*, `crypto.argon2_hash(s) -> Result<Str, Str>`, `crypto.argon2_verify(pwd, hash) -> Bool` *(returns `Bool`, not `Result`)*.
- **`cache` (no capability; `E_SECRET_LEAK` on `Secret<T>`)**: `cache.get(tbl, k)`, `cache.contains(tbl, k)`, `cache.len(tbl)`, `cache.version(tbl)`, `cache.put(tbl, k, v)`, `cache.put_scored(tbl, k, score, v)`, `cache.put_if_absent(tbl, k, v)`, `cache.put_scored_if_absent(tbl, k, score, v)`, `cache.remove(tbl, k)`, `cache.clear(tbl)`, `cache.values(tbl)`, `cache.keys(tbl)`, `cache.lock_key(tbl, k) -> Int`, `cache.unlock_key(tok)`.
- **`Instant`**: `Instant.now()`, `.elapsed_ms()`, `Instant.unix_ms() -> Int`, `Instant.unix_sec() -> Int`.
- **`Json`**: `Json.schema<T>() -> Str`, `Json.decode_validated<T>(raw)`, `Json.parse(s)`, `Json.stringify(j)`, `Json.obj_keys(j)`; methods `.get_field(k)`, `.at(i)`, `.as_str()`, `.as_int()`, `.as_float()`, `.as_bool()`, `.len()`, `.kind()`, `.stringify()`, `.obj_keys()`. Serialize structs via `f"{dto}"` *(no `Json.encode`)*.
- **`Str` / `StrBuf`**: `Str.from_{int,bool,float,decimal,uuid}`, `.len()`, `.is_empty()`, `.trim()`, `.to_lower()`, `.to_upper()`, `.replace(needle, repl)`, `.split(sep)`, `.find(sub) -> Option<Int>`, `.contains()`, `.starts_with()`, `.ends_with()`, `.slice(s, e)`, `.char_at(i)`, `.byte_at(i)`, `.find_byte(byte, start)`, `.hash()`, `.html_escape()`, `.json_escape()`, `.json_quote()`, `.parse_int()`, `.parse_float()`. `StrBuf.new()`, `.push`/`.push_str`, `.push_html(s)`, `.push_json(s)`, `.finish()` *(no `.len()`)*.
- **`List` / `Map` / `Set`**: `List.new<T>()`, `.len()`, `.is_empty()`, `.push(x)`, `.set(i, v)`, `.sort()`, `.extend(other)`, `.get(i)`. **`Map.new<Str, V>()`** *(explicit type args required!)*, `.len()`, `.contains(k)`, `.insert(k, v)`, `.get(k)`, `.keys() -> List<Str>`, `.remove(k) -> Bool`. `Set.new<Str>()`, `.len()`, `.contains(x)`, `.insert(x)`.
- **`http` client (`uses { net }`)**: `http.get(url)`, `http.post_json(url, body[, headers_map])`, `http.request(method, url, headers_list, body_bytes) -> Result<Str, Str>` (JSON envelope: `status`, `location`, `www_authenticate`, `docker_content_digest`, `content_type`, `body`).
- **`http` request headers (no `uses { net }` required!)**: `http.req_header(name) -> Option<Str>`, `http.req_headers() -> Map<Str, Str>`, `http.set_test_headers(hdrs)`, `http.clear_test_headers()`.
- **`http.serve(host, port, handler_fn) -> Result<Unit, Str>` (`uses { net }`)**: `handler_fn` MUST be a **named top-level fn** `fn(method: Str, raw_path: Str, body: Str) -> Str` (no closures; `raw_path` includes `?query`; read headers via `http.req_header`). Return raw `"HTTP/1.1 <status>\r\nContent-Type: ...\r\n\r\n<body>"` (auto-adds `Content-Length`/`Connection: close`) or a plain body (`200 OK`, auto-detects `{`/`[` JSON, `<!DOCTYPE`/`<html` HTML, else `text/plain`).

## 3. First-Party AI Primitives: `decide<T>` vs `answer<T>`

Both return `Result<..., Str>` and require the matching capability (`ai.decide`, `ai.answer`). When a program has `uses_ai == false`, `bitmunk_ai.h` and `libbitmunk_ai.a` are omitted completely. Setting `ai_profile: "none"` with `uses_ai == true` fails compilation with **`E_AI_PROFILE_CONFLICT`**.

- **`decide<T>(context, question) -> Result<Decision<T>, Str>`**: Constrained classification/scoring (`E_INVALID_DECIDE_TYPE` rejects invalid types).
  - Allowed `T`: `Bool`, payload-less `enum` with >= 2 variants (annotated with `@desc`), or `Score<MIN, MAX>` (`MIN < MAX`, range <= 255).
  - `Decision<T>` fields: `.value`, `.confidence` (`Float`), `.expected` (`Float`), `.probs` (`Map<Str, Float>`), `.route_review` (`Bool`), `.model_used` (`Str`).
  - Local driver: **Laya** (`POST /v1/systemone`). Cloud driver: **Gemini Decision 2** (`/v1beta/decisions` with fallback).
- **`answer<T>(context, prompt) -> Result<T, Str>`**: Structured generation with compile-time JSON Schema derived from `T` and runtime `where`-clause validation (`Json.decode_validated<T>`).
  - Local driver: **Qwen** (`POST /v1/chat/completions` OpenAI-compat or `/api/chat` Ollama). Cloud driver: **Gemini** `generateContent` JSON Schema.
  - Note: **`cascade` routes `answer<T>` directly to Gemini cloud** (not local Qwen).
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
| `BITMUNK_QWEN_URL` / `BITMUNK_QWEN_MODEL` / `BITMUNK_QWEN_MODE` | Qwen URL (default `http://127.0.0.1:11434`), model (default **`qwen2.5`**), `openai` or `ollama` |
| `GEMINI_API_KEY` (or `BITMUNK_GEMINI_API_KEY`) | Gemini API key (required for `cloud`/`cascade`) — never log or print |
| `BITMUNK_GEMINI_BASE_URL` | Override Gemini endpoint base URL |
| `BITMUNK_DECIDE_MODEL` / `BITMUNK_ANSWER_MODEL` / `BITMUNK_FALLBACK_MODEL` | Override Gemini model names |
| `BITMUNK_CASCADE_MIN_CONFIDENCE` | Cascade escalation threshold in `0.0..=1.0` (default `0.80`) |
| `BITMUNK_STRICT_DECISIONS_ENDPOINT` | `1`/`true` to fail instead of falling back if `/v1beta/decisions` is unavailable |
| `BITMUNK_AI_TIMEOUT_MS` | Per-request timeout in ms |

**Profile precedence**: `--ai-profile` > `BITMUNK_AI_PROFILE` > `BITMUNK_AI_CONFIG` > `acorn.bm` `ai_profile` > `cascade`.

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

Native manifest syntax (no prose comments allowed). Note: `acorn.bm` uses **`allow_uses`**, while `acorn.lock.json` stores **`allowed_uses`**.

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
        Dep { name: "bm_web_kit", path: "../../packages/bm_web_kit", allow_uses: ["crypto", "fs", "secret.expose"] },
    ],
}
```

Commands (standalone `acorn` binary built from `core/acorn/`):
- `acorn templates [--json]` — list all 11 templates (`cli`, `lib`, `web`, `ai-agent`, `macos-ui`, `android-app`, `ffi-binding`, plus vibe quick-starts `tracker`, `crm`, `saas`, `game`)
- `acorn new <dir> [-t/--template <id>] [--lib]` — scaffold a package (`tracker`/`crm`/`saas`/`game` auto-import bundled `bm_web_kit` v0.3.0 + `bm_json` with real Merkle lockfiles, Typed RPC, `BM_DRY_RUN=1`, and inline tests)
- `acorn init [dir] [-t/--template <id>] [--lib]` — initialize Acorn in an existing directory without clobbering files
- `acorn add <name> [--path <dir>] [--store] [--version <v>] --allow-uses <caps>` — add a dependency (`acorn add <bundled_pkg>` auto-resolves bundled packages like `bm_web_kit`/`bm_json`/`bm_base64`/`bm_nb3` into `~/.acorn/store/v1/<sha256>` without `--path`)
- `acorn install [dir]` — verify local store and lockfile entries
- `acorn lock [dir]` — compute deterministic SHA-256 Merkle hashes into `acorn.lock.json`
- `acorn verify [dir] [--json]` — verify lockfile integrity (`E_LOCKFILE_MISMATCH`) and capability ceilings
- `acorn tree [dir] [--json]` — print dependency DAG and allowed capabilities
- `acorn search [query] [--json]` — search local store and built-in catalog
- `acorn store [status|path] [--json]` — inspect the local content-addressable store
- `acorn check [dir] [--json] [--only <pfx>] [--allow-holes] [--no-cache] [--step-limit <N>] [--unlocked]` — delegate to `bitmunk check`
- `acorn test [dir] [--live-ai] [--json] [--unlocked]` — delegate to `bitmunk test`
- `acorn build [dir] [--release] [--static] [--docker] [-t <ref>] [--allow-proc] [--unlocked] [--ai-profile=<p>] ...` — delegate to `bitmunk build`
- `acorn run [dir] [--release] [--ai-profile <p>] [--unlocked] [-- <args>...]` — delegate to `bitmunk run`
- `acorn deadcode [dir] [--json] [--reset]` — delegate to `bitmunk deadcode`
- `acorn map [dir] [--json]` — delegate to `bitmunk map`

Direct `bitmunk` commands: `build`, `check`, `test`, `run`, `verify`, `report`, `deadcode`, `map`, `version`, `help` (unknown commands/flags exit `2`). Key flags: `--emit-cert <file.bmcert>`, `--allow-proc`, `--unlocked`, `--no-cache`, `--only <prefix>`, `--step-limit <N>`, `--allow-holes`.

## 6. LLM Maintenance Workflow

1. **Orient**: Run `bitmunk map <path> --json` to inspect module Merkle hashes, symbols (including parameter types in `signature`), calls/callers, and test status before editing.
2. **Edit & check**: Make minimal, comment-free edits within file/function budgets; run `bitmunk check <path> --json`. Exact diagnostic JSON schema:
   `{"severity": "error"|"info", "code": "E_...", "message": "...", "fix_hint": "...", "file": "...", "line": N, "col": N}`.
3. **Verify**: Run `bitmunk test <path> --json` (and `--live-ai` when touching AI prompts/types), plus `acorn verify --json` (or `bitmunk verify`) when dependencies change.
4. **Build & audit liveness**: Run `bitmunk build <path>` (optional `--emit-llvm` / `--emit-asm`), execute the binary so `.bitmunk/liveness.json` records runtime hits (`SIGUSR1` flushes long-running servers), then run `bitmunk deadcode <path> --json`.

### Verified-Coding Agent Inner Loop (`@verified` & `@spec`)

When authoring or modifying `@verified` pure logic (see `docs/THREAT_MODEL.md` and `examples/verified_triage_core/`):

1. **Specs first & strict `World` split**: Write `requires`/`ensures`/`where` contracts and pure `@spec` helpers *before* implementing function bodies. Keep `@verified` pure business logic separate from `decide<T>`, `answer<T>`, and capability I/O `World` edges.
2. **QF-LIA linear subset rules**:
   - The solver handles **linear integer arithmetic (LIA)** only — no non-constant `x * y`, no integer division inside obligations, no non-linear `Decimal`/`Float`.
   - Add explicit upper bounds in `requires` so checked 64-bit `Int` overflow checks (`:hi`) can prove.
   - Split equality goals (`a == b`) into `>=` and `<=` when not directly closed.
   - Default `--step-limit` is **`1000`** for `@verified` functions and **`250`** for non-`@verified` functions.
3. **Fast targeted inner loop**:
   ```bash
   bitmunk check <path> --only <fn> --allow-holes --json
   ```
   Use `?name` holes for unfinished sub-expressions (`I_HOLE`), `{! expr !}` probes for runtime intermediates (never inside contracts), and counterexamples (`E_VERIFICATION_FAILED`, exit `1`) to fix missing preconditions, loop invariants (`while cond invariant <expr>`), or bugs. Exit `3` (`E_VERIFICATION_BUDGET`) means the bounded solver hit its limit.
4. **Anti-reward-hacking rule**: **NEVER** weaken `ensures`, strengthen `requires`, delete `where`, replace contracts with tautologies, or remove `@verified` just to make a check pass.
5. **Clean sign-off, `.bmcert` export & mutation testing**:
   - Run `bitmunk report <path> --no-cache --emit-cert audit.bmcert --json` and verify `"ok": true` and `"trust": { "clean": true }` (`cached_certs: 0`, `holes: 0`, `core_kernel_present: true`).
   - Optionally inspect independently: `bitmunk-core check audit.bmcert --json` / `bitmunk-core show audit.bmcert --symbol <mod::fn> --json`.
   - Run **mutation testing**: temporarily break a `@verified` body or tighten a postcondition, confirm `bitmunk check <path> --no-cache --json` fails with exit `1` (`E_VERIFICATION_FAILED`), then revert and re-verify `bitmunk test <path> --json`.

## 7. Generic Web Primitives & `bm_web_kit` v0.3.0

`bm_web_kit` v0.3.0 (`allow_uses: ["crypto", "fs", "secret.expose"]`) provides 12 modules: `sql`, `html`, `security`, `url`, `http`, `ui`, `client`, `store`, `auth`, `rpc`, `components`, `game`.

- **Zero-macro DTO reflection**: Compile-time `BmTypeInfo` metadata enables `Json.decode_validated<T>(raw)`, `f"{dto}"` JSON serialization, and `Json.schema<T>() -> Str` emission with `where` enforcement.
- **Tagged safe interpolation**: `sql"SELECT * FROM orders WHERE id = {id}"` and `html"<h1>Hello {name}</h1>"` produce `Interp` (`.render()`, `.tag_name()`, `.parts()`, `.args()`, `.is_arg_tainted(i)`). `html"..."` auto-escapes HTML entities on `.render()` and `f"{html_interp}"`. Bitmunk has no built-in SQL driver; pass `sql"..."` parts and bound args to your own DB adapter.
- **Taint & secret wrappers**: `Untrusted<T>` enforces explicit sanitization; `Secret<T>` prevents accidental logging/persistence/serialization outside `Secret.expose` (`uses { secret.expose }`).
- **Capability DI, `defer`, money & HTTP**: `uses { ... }` modules, LIFO `defer`, `Decimal` (`19.99d`), `Uuid.v4()` / `Uuid.parse()`, `crypto.{sha256_hex,hmac_sha256_hex,argon2_hash,argon2_verify}`, `cache.*`, `http.{get,post_json,request,serve,req_header,req_headers}`, and `par_map`.

### 7.1 Mandatory Credential Hygiene (`Secret<T>`)

All API keys, `Authorization: Bearer` tokens, session cookies, webhook secrets, and signing keys MUST be typed **`Secret<Str>`** at ingress/minting boundaries via `bm_web_kit.auth`:
- **Ingress & minting**: `req_bearer_token() -> Option<Secret<Str>>`, `req_cookie_secret(cookie_name) -> Option<Secret<Str>>`, `load_signing_secret(env_opt, dev_fallback) -> Secret<Str>`, `sign_session(key, sub, exp_sec) -> Secret<Str>`, `verify_session(key, tok, now_sec) -> Option<Str>`, `issue_signed_api_key(pfx, key, key_id) -> Secret<Str>`, `verify_signed_api_key(pfx, key, tok) -> Option<Str>`.
- **Safe egress**: `secret_masked_preview(tok) -> Str` (prefix + last 4 only), `reveal_once_json_field(field, val) -> Str`, `http_response_set_secret_cookie(status, ctype, name, tok, max_age_sec, body) -> Str` (`HttpOnly; SameSite=Lax; Cache-Control: no-store`).
- **Static enforcement (`E_SECRET_LEAK`)**: Never pass `Secret<T>` to `println`/`eprintln`, `f"..."`, tagged strings, `cache.*`, `fs.{write_str,append_str}`, `.to_str()`, `.to_json()`, or `Json.stringify`. Unwrap only inside `Secret.expose(tok, fn(raw: Str) -> R { ... })`.

### 7.2 Canonical Client/Server Protocol — Bitmunk Typed RPC (`Json.schema<T>()` + `bm_web_kit.rpc`)

Prefer **Bitmunk Typed RPC** (tRPC/Connect-style) over ad-hoc REST or GraphQL for all browser ↔ server queries and mutations:
- **Single source of truth**: `.bm` `struct`/`enum` DTOs + `where` refinements → compile-time **`Json.schema<T>() -> Str`**.
- **One route shape**: `POST /rpc/<proc>` matched via `rpc_match_proc(raw_path)` and decoded via `Json.decode_validated<Req>(Untrusted.new(body))`.
- **One envelope**: `{"ok":true,"proc":"<name>","data":...}` (`rpc_ok`) / `{"ok":false,"proc":"<name>","error":{"code":"...","message":"..."}}` (`rpc_err`, `rpc_validation_err`, `rpc_unauthorized`, `rpc_rate_limited`).
- **Introspection & validating SDK**: Serve `GET /rpc/schema.json` (`rpc_schema_manifest_json`, linked from `/llms.txt`) and `GET /rpc/client.js` (`rpc_client_js`, exposing `window.rpc.call(proc, input)`, `window.rpc.procs[proc](input)`, and `window.rpc.setBearerToken(tok)`).
- **Test header map gotcha**: Always write **`Map.new<Str, Str>()`** (never bare `Map.new()`) before `http.set_test_headers(hdrs)`.

### 7.3 Typed Document ODM & GCP Firestore (`bm_odm` v0.1.0)

`bm_odm` v0.1.0 (`acorn add bm_odm --allow-uses crypto,env,fs,net,secret.expose`, zero `proc` capability — 100% `bmdock` `FROM scratch` safe) provides a Convex/Drizzle-inspired typed document ODM over **GCP Firestore REST v1** (pooled HTTP/2 `h2` + native SWAR streaming wire transcoder) and an offline zero-network **Memory TDD engine** (`cache.*`):

- **Imports**: `import bm_odm.types; import bm_odm.query_lint; import bm_odm.memory_engine; import bm_odm.env_auth; import bm_odm.odm;`
- **Environment & Named Databases**:
  - `odm_memory(database_id, test_namespace) -> OdmDb` — deterministic zero-capability offline backend for mandatory `test "..."` blocks (`odm_reset_memory(db)`, `odm_test_set_clock_ms(db, ts)`, `odm_test_inject_conflict_once(db)`).
  - `odm_from_env(fallback_database_id) -> Result<OdmDb, Str>` — resolves `BM_ODM_BACKEND=memory` → `FIRESTORE_EMULATOR_HOST` (plain `http://`, `Bearer owner`) → live GCP Cloud Run/GCE Metadata Server singleflight ADC (`FIRESTORE_DATABASE_ID` / `firebase-applet-config.json` `.firestoreDatabaseId` for named Enterprise/Starter-Tier DBs, `GOOGLE_OAUTH_ACCESS_TOKEN` wrapped in `Secret<Str>`). Also `odm_gcp_named(proj, db)`, `odm_gcp_with_token(proj, db, secret_tok)`, `odm_emulator(host_port, proj, db)`.
- **Collections, Envelopes & Exact Types**:
  - `DocId` (`Str where is_valid_doc_id(self)` — blocks `/`, `.`, `..`, `__.*__`; mint via `odm_new_id()`), `TimestampMs` (`Int where self >= 0`; `odm_now_ms()`).
  - `odm_col_typed<T>(name, ts_fields_csv, dec_fields_csv, indexes) -> OdmCol<T>` (also `odm_col<T>(name)`, `odm_col_indexed<T>(name, indexes)`, `odm_subcol<P, C>(parent, parent_id, child_name)`): captures `Json.schema<T>()`, maps `ts_fields_csv` to native Firestore RFC3339 `timestampValue`, and maps `dec_fields_csv` (`Decimal`, e.g. `19.99d`) to lossless `{"raw","sort"}` 59-byte order-preserving sort keys!
  - `OdmDoc<T> { id, path, data: T, create_time_ms, update_time_ms, update_token }` and `OdmPage<T> { items: List<OdmDoc<T>>, next_cursor: Option<Str>, has_more: Bool }`.
- **CRUD, Batching (Zero N+1), Index Queries & `defer` Transactions**:
  - CRUD: `odm_get<T>(db, col, id)`, `odm_get_required<T>(db, col, id)`, `odm_get_many<T>(db, col, ids)`, **`odm_get_many_map<T>(db, col, ids) -> Result<Map<Str, OdmDoc<T>>, Str>`** (`:batchGet`), `odm_create<T>`, `odm_add<T>`, `odm_put<T>`, `odm_put_cas<T>(db, col, id, prev_token, next)`, `odm_delete<T>`.
  - Partial transforms (`where`-validated): **`odm_patch<T>(db, col, id, [odm_inc_dec("balance", -19.99d), odm_server_time("updated_at_ms"), odm_array_union_str("tags", ["paid"])])`**.
  - Index-bound queries (never use reserved keyword `limit` — field is `page_size`):
    `let q = odm_with_cursor(odm_on_index("by_org_created", [odm_eq_str("org_id", org)], .Desc, 25), cursor);`
    `let page = odm_query<Order>(db, col, q)?;` and `odm_count<Order>(db, col, filters)?` (`odm_export_indexes_json(col_id, indexes)` exports `firestore.indexes.json`).
  - Transactions & atomic batches:
    ```bm
    let tx = odm_tx_begin(db)?;
    defer { odm_tx_cleanup(tx); }
    let w = odm_tx_get<Wallet>(tx, wallets, wid)?;
    odm_tx_commit(tx, [odm_write_put<Wallet>(wallets, wid, next_w), odm_write_put<Order>(orders, oid, next_o)])?;
    ```
  - Error classification & RPC bridge: `odm_classify_err(err) -> OdmErrKind` (`.NotFound`, `.AlreadyExists`, `.Conflict`, `.Validation`, `.InvalidQuery`, `.IndexRequired`, `.PermissionDenied`, `.QuotaExhausted`, `.Transport`) and `odm_rpc_err(proc_name, err) -> Str`.
- **4 Multi-DB Portability Seams**: (1) `OdmBackend` (`Memory`, `Emulator`, `GcpRest`), (2) `OdmDialect` (`FirestoreStrict` vs `MongoFlexible` query linter), (3) `"v1:..."` engine-neutral opaque pagination cursors (`odm_cursor_encode`/`decode`), and (4) `odm_portable_flat_collection_name("users/u1/orders") -> "users__orders"`.

## 8. Mandatory Container Packaging & Deployment (`bmdock`)

Every Bitmunk service or binary container build and deployment (Cloud Run `BYOP`, Docker, OCI registries) MUST use **`bmdock`** to build a minimal, daemonless **`FROM scratch`** static musl OCI container image instead of `--no-build --base-image=osonly24` or hand-written Dockerfiles:

- Build & package via `bitmunk build <path> --release --static --docker -t <registry>/<repo>/<image>:<tag>` (or `bmdock build <path> --tag <image:tag> [--binary <elf>] [-o <archive.tar>] [--oci-layout <dir>] [--load] [--push] [--insecure] [--port 8080/tcp] [--user <uid:gid>] [--allow-proc] [--json]`; check version via `bmdock --version`).
- Linux release tarballs bundle `lib/musl/libbitmunk_{core,rt,ai}.a` (for source builds, run `make runtime-musl tools`).
- `bmdock` inspects ELF headers (`PT_INTERP`) and **refuses dynamic glibc binaries** in `FROM scratch` images.
- Only fall back to `--no-build --base-image=osonly24 --run-upload` when deploying to a **Starter Tier** GCP project that blocks custom images / Artifact Registry.
- Bitmunk's musl runtime embeds `rustls` and `webpki-roots` directly into the static ELF binary, so `FROM scratch` images require zero OS base layer and no `/etc/ssl/certs`.
