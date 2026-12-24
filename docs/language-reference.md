# Bitmunk Language Reference

Bitmunk (`.bm`) is designed around **one canonical syntax form** (LL(1), zero syntactic sugar aliases, zero implicit coercions) so LLMs can generate, diff, and maintain fast native code without cross-language drift or borrow-checker retry loops.

---

## 1. Module Headers & Capabilities

Every `.bm` file starts with a `module` declaration listing the capabilities it is allowed to exercise:

```bm
module orders uses { io, crypto, ai.decide }
import types;
import bm_web_kit.sql;
```

- **Intra-package imports**: `import foo;` resolves to `src/foo.bm`.
- **Cross-package imports**: `import pkg.mod_name;` resolves to `<dep.path>/src/mod_name.bm` declared in `acorn.bm`.
- **Dot-only paths**: `::` is banned everywhere (`E_RUST_SYNTAX`); modules, imports, and enum variants use `.` exclusively.
- **Supported capabilities (9 active)**: `io`, `fs`, `env`, `net` (alias: `http`), `crypto`, `proc`, `ai.decide`, `ai.answer`, `secret.expose`. (`ffi` is reserved/unimplemented — `extern` is rejected with `E_RUST_SYNTAX`.)
- **No prose comments**: `//` and `/* ... */` are lex errors (`E_PROSE_COMMENT_BANNED`). Use structured attributes instead:
  - `@intent("...")` on functions, structs, and enums
  - `@desc("...")` on enum variants and struct fields (also exported to `decide<T>` criteria and JSON Schema)
  - `@live_ai` on tests that hit live AI endpoints
  - `@allow_untested` on rare functions exempt from mandatory TDD coverage
  - `@verified` and `@spec` on formally verified functions and pure spec helpers (see §9)
  - `@export` / `@export("c_symbol")` on `pub fn` items exported to C11 static libraries (`bitmunk build --lib`) and generated Swift bridges (`--emit-swift`)

### Reserved Keywords

`module`, `import`, `uses`, `pub`, `type`, `where`, `struct`, `enum`, `fn`, `requires`, `ensures`, `let`, `var`, `mut`, `return`, `yield`, `if`, `else`, `match`, `while`, `for`, `in`, `break`, `continue`, `defer`, `par`, `par_map`, `race`, `timeout`, `limit`, `decide`, `answer`, `test`, `with`, `mock`, `true`, `false`, `self`.

> Note: **`limit`** is reserved (for `par_map(..., limit: N, ...)`), so do not use it as a parameter or variable name.

### String Literals & Escape Sequences

| Escape | Meaning | Notes |
| --- | --- | --- |
| `\n`, `\r`, `\t`, `\0` | Newline, carriage return, tab, empty | Standard control escapes |
| `\\`, `\"`, `\'` | Backslash, double quote, single quote | Literal delimiters |
| `\{`, `\}` | Literal `{` and `}` | **Use `\{`/`\}` in `f"..."` and tagged strings** (NOT `{{`/`}}`) |
| `\u{HEX}` | Unicode scalar value | Exact for ASCII/control `<= 0x7e`; **codepoints `> 0x7e` currently map to `"?"`** — embed literal UTF-8 directly in source strings instead |

---

## 2. The 7-Pillar Data Type System

Bitmunk enforces strict static typing with **one canonical name per type** (`i64`, `i32`, `u8`, `usize`, `f64`, `str`, `String`, `bool`, `char`, `Vec`, `HashMap`, `BTreeMap`, `HashSet`, `BTreeSet`, `Box`, `Arc`, `Rc` are rejected with `E_NONCANONICAL_TYPE`). `Decimal` never mixes implicitly with `Int` or `Float`; numeric arithmetic currently permits `Int`/`Float`/`Byte`/`Score`/`Duration` via C11 rules, so convert explicitly when clarity matters. For complete callable signatures across every built-in type and namespace, see [`docs/stdlib-reference.md`](./stdlib-reference.md).

| Pillar | Types | Semantics & Representation |
|---|---|---|
| **1. Fixed-Width Scalars** | `Int`, `Float`, `Decimal`, `Bool`, `Byte`, `Char`, `Unit`, `Duration`, `Instant`, `Uuid` | `Int` is checked 64-bit signed (trapping on overflow/div-zero); `Decimal` (`19.99d`) is 128-bit exact fixed-point; `Duration` literals (`10ns`, `50us`, `100ms`, `5s`, `2m`, `1h`); `Instant.now().elapsed_ms()`. |
| **2. Unified Text & Binary** | `Str`, `Bytes`, `StrBuf`, `ByteBuf`, `Interp` | Immutable ARC-managed UTF-8 `Str` and `Bytes` (zero-alloc for static literals, zero `'a` lifetimes); `f"hello {x}"` returns `Str` (auto-formatting scalars and JSON-serializing `struct`/`enum`); mutable `StrBuf`/`ByteBuf` builders; `Interp` for tagged safe interpolation (`sql"..."`, `html"..."`). |
| **3. Deterministic CoW Collections** | `List<T>`, `Map<Str, V>`, `Set<Str>` | Copy-on-Write dynamic arrays and **insertion-ordered** hash maps/sets (`IndexMap`/`IndexSet`), guaranteeing deterministic iteration. `Map` keys and `Set` items are `Str` only in the v0.2.1 runtime. Positional tuples `()` and `(A, B)` are removed (`E_RUST_SYNTAX`) — use named `struct` types. |
| **4. Algebraic Data Types** | `struct`, `enum` | Zero-macro compile-time `BmTypeInfo` reflection + JSON Schema; recursive `enum` variants automatically ARC-box cyclic fields without manual `Box<T>`. |
| **5. Explicit Absence & Errors** | `Option<T>`, `Result<T, E>` | No `null`, no exceptions. All `Option`/`Result` and non-`Unit` values are `must_use`. Propagate cleanly with `?`. **No `==`/`!=` on `Option`/`Result`** — use `match`, `.is_some()`, `.is_none()`, `.is_ok()`, or `.is_err()`. |
| **6. Trust & Security Wrappers** | `Untrusted<T>`, `Secret<T>` | Compiler-enforced taint tracking and secret redaction across external I/O, sinks, logs, JSON, `f"..."`, tagged strings, and AI prompt slots. |
| **7. AI & Dynamic Data** | `Score<MIN, MAX>`, `Decision<T>`, `Json` | Compile-time bounded rubric scores (`2..=255` levels), calibrated decision results, and lossless dynamic `Json`. |

---

## 3. Bindings, Mutability & Executable `where` Clauses

- **Strict read-only `let` vs explicit `var`**: `let` bindings are strictly read-only (`E_IMMUTABLE_BINDING` rejects reassignment, field writes, and mutating methods). Declare mutable bindings with `var`. `let mut`, `var mut`, and `mut` parameters are rejected with `E_RUST_SYNTAX`.
- Function/closure parameters, `for` variables, and `match` pattern bindings are always read-only. Builder handles (`StrBuf`, `ByteBuf`) remain appendable via `let`; reassigning the variable itself requires `var`.

Both `type` aliases and `struct` declarations accept pure, side-effect-free `where` invariants compiled directly into native C11 validators (`__bm_validate_<Type>`):

```bm
pub type Email = Str where self.contains("@") && self.len() <= 254

pub struct OrderRequest {
    @desc("External order identifier")
    pub order_id: Str,
    pub customer_name: Str,
    pub unit_price: Decimal,
    pub quantity: Int,
} where self.order_id != "" && self.unit_price >= 0.00d && self.quantity > 0
```

- `where` clauses are checked for purity (`E_IMPURE_WHERE` rejects I/O, mutation, or AI calls).
- `Json.decode_validated<OrderRequest>(raw_untrusted)` parses JSON, decodes every field, and runs the compiled `where` validator before returning `.Ok(OrderRequest)`.
- `answer<DraftReply>(ctx, prompt)` automatically validates model output against `DraftReply`'s `where` clause before returning `.Ok(DraftReply)`.

---

## 4. Functions, Explicit `return`, Contracts & `defer`

```bm
@intent("Compute discounted order total safely")
pub fn apply_discount(subtotal: Decimal, discount: Decimal) -> Result<Decimal, Str>
    requires subtotal >= 0.00d
    ensures result.is_ok() || result.is_err()
{
    defer {
        println("tx_guard: commit_or_rollback_complete");
    }
    if discount > subtotal {
        return .Err(f"discount {discount} exceeds subtotal {subtotal}");
    }
    return .Ok(subtotal - discount);
}
```

- Explicit parameter types, explicit return types, and explicit `return <expr>;` on all paths are required for non-`Unit` functions and `-> R` typed closures (`E_MISSING_RETURN`).
- Single-expression `match` arms (`.Pat => expr,`) and single-expression `{ expr }` branches (`if c { a } else { b }`) omit `yield`.
- Multi-statement (`>= 2` statements) value blocks (`if`/`else` value branches, `match` value arms, `{ ... }` value blocks) require explicit `yield <expr>;` (`E_MISSING_YIELD`). `yield` outside a value block is rejected (`E_YIELD_OUTSIDE_BLOCK`), and `return` always exits the enclosing function.
- Unreachable statements after unconditional `return`/`yield`/`break`/`continue`, or bindings whose RHS returns on all branches, are rejected (`E_UNREACHABLE_CODE`).
- Unparenthesized `if c { a } else { b }.method()` and `match x { ... }.method()` work for lowercase (`snake_case`) field/method chains while stopping before `.PascalCase` enum variants.
- `requires` executes at function entry; `ensures` checks the return value (`result`).
- `defer { ... }` blocks execute deterministically in **LIFO** order before every `return`, `yield`, `?` early exit, `break`, `continue`, and normal scope exit.

---

## 5. Generics, Enum Variants & Recursive Enums

Bitmunk supports statically monomorphized generic structs, enums, and functions. Unimplemented Rust keywords (`trait`, `impl`, `extern`, `use`, `mod`, `const`) and syntax (`name!(...)`, `vec![...]`, `&`, `'a`, `|x|`, `.unwrap()`, `.expect()`) are rejected with `E_RUST_SYNTAX`. Unknown namespaces, functions, and methods are rejected at compile time (`E_UNKNOWN_NAMESPACE`, `E_UNKNOWN_FUNCTION`, `E_UNKNOWN_METHOD`).

Enum variants must use **PascalCase** (`E_INVALID_VARIANT_NAME`) and **Swift/Zig dot syntax** in both expressions and `match` patterns:

```bm
pub enum Expr {
    Lit(Int),
    Add(Expr, Expr),
}

pub fn eval_expr(e: Expr) -> Int {
    return match e {
        .Lit(n) => n,
        .Add(l, r) => eval_expr(l) + eval_expr(r),
    };
}
```

- Use `.Variant` / `.Variant(args)` when expected type context names the enum (returns, typed `let`/`var`, struct fields, call args, `list[i]`, `list.push(.Variant)`, `for x in list`, `expr?`, `match` payload bindings, `.Variant(args)` / `Enum.Variant(args)`, `Ok`/`Err`/`Some`, `==`/`!=`, `match` arms, `with mock`).
- Use `Enum.Variant` / `Enum.Variant(args)` when disambiguating across enums (`E_AMBIGUOUS_VARIANT`).
- Built-in `Ok`/`Err`/`Some`/`None` work bare or with leading `.` (e.g., `.Ok(v)` or `Ok(v)`). For `Result<Unit, E>`, use `.Ok()` / `Ok()` / `.Ok` (or `.Ok(Unit)`). Passing zero arguments to `.Ok()` on non-`Unit` `Result<T, E>` raises `E_TYPE_MISMATCH`.
- Cyclic fields inside `Expr.Add(Expr, Expr)` are automatically detected and lowered to ARC heap pointers (`bm_arc_alloc` / `bm_arc_retain` / `bm_arc_release`).

---

## 6. Colorless M:N Structured Concurrency

Bitmunk has **no `async`/`await` function coloring** and **no shared mutable locks (`Mutex`)**. All concurrent primitives execute over the Bitmunk runtime's (`libbitmunk_rt.a`) multi-threaded work-stealing scheduler and require explicit bounds:

### Parallel Heterogeneous Tasks (`par`)

```bm
let batch = par {
    route_dec: decide<Queue>(ctx, "Which support queue?"),
    urg_dec: decide<Score<1, 5>>(ctx, "Rate urgency 1..5"),
} timeout(10s);
```

### Bounded Parallel Map (`par_map`)

```bm
let totals = par_map(orders, limit: 4, timeout: 2s, fn(item: OrderRequest) -> Decimal {
    return item.unit_price;
});
```

### First-Wins Race (`race`)

```bm
let fastest = race {
    fetch_primary(id),
    fetch_mirror(id),
} timeout(500ms);
```

*(Note: `BmChannel` exists internally in `libbitmunk_rt.a` and is not exposed to `.bm` source.)*

---

## 7. Security Types: `Untrusted<T>` & `Secret<T>`

### Taint Tracking (`Untrusted<T>`)

- External inputs (and untrusted strings wrapped with `Untrusted.new(s)` / `Untrusted.wrap(s)`) cannot flow into `fs.*` paths, `proc.*` commands, raw SQL/shell concatenation, `f"..."` interpolation, or the instruction/question slot of `decide<T>` / `answer<T>` (`E_TAINT_VIOLATION`).
- Sanitize explicitly via:
  - `Json.decode_validated<T>(untrusted_str)?`
  - `Untrusted.validate(x)?` or `Untrusted.validate(x, fn(v: Str) -> Bool { ... })?`

### Secret Redaction & Mandatory Credential Hygiene (`Secret<T>`)

- `Secret.new(api_key)` cannot be printed, stringified, concatenated, JSON-encoded, persisted (`fs.write_str`, `fs.append_str`, `cache.*`), or interpolated into `f"..."` or tagged strings (`E_SECRET_LEAK`).
- Unwrap strictly inside a scoped callback under `uses { secret.expose }`:

```bm
let sig = Secret.expose(signing_key, fn(raw: Str) -> Str {
    return crypto.hmac_sha256_hex(Bytes.from_str(raw), Bytes.from_str(payload));
});
```

- **End-to-end credential pattern (`bm_web_kit.auth`)**: Keep all API keys, `Authorization: Bearer` tokens, session cookies, webhook secrets, and signing keys wrapped in `Secret<Str>` from ingress (`req_bearer_token() -> Option<Secret<Str>>`, `req_cookie_secret(name) -> Option<Secret<Str>>`, `load_signing_secret(env_opt, dev_fallback) -> Secret<Str>`) through minting/verification (`sign_session`, `verify_session`, `issue_signed_api_key`, `verify_signed_api_key`) to safe egress (`secret_masked_preview`, `reveal_once_json_field`, `http_response_set_secret_cookie`).

---

## 8. Generic Web-Framework Primitives & Bitmunk Typed RPC

Bitmunk intentionally keeps full web frameworks out of the core compiler while providing the **8 generic primitives** needed to build a Laravel-class framework cleanly in userland (demonstrated in [`packages/bm_web_kit`](../packages/bm_web_kit) v0.3.0 and [`examples/web_primitives_poc`](../examples/web_primitives_poc)):

1. **Zero-macro compile-time struct reflection (`BmTypeInfo`)** for JSON DTO validation (`Json.decode_validated<T>`), `f"{dto}"` JSON serialization, and compile-time JSON Schema generation (`Json.schema<T>() -> Str`).
2. **Monomorphized generics** for zero-cost `Handler`, `Middleware`, `Model`, and `Policy` abstractions. (Always pass explicit type args **`Map.new<Str, V>()`** — bare `Map.new()` defaults element size to `sizeof(int64_t)`.)
3. **Tagged safe interpolation (`sql"..."`, `html"..."`)** lowering into `Interp` (`BmInterp`) with separated static literal `.parts()`, runtime `.args()`, `.tag_name()`, `.is_arg_tainted(i)`, and `.render()`. Rendering or interpolating `html"..."` **auto-escapes** HTML entities (`&`, `<`, `>`, `"`, `'`). Bitmunk has **no built-in SQL/database driver** — pass `sql"..."` parts and bound args to your own DB adapter. (General `f"..."` strings return `Str`.)
4. **`Untrusted<T>` & `Secret<T>` wrappers** at I/O and config boundaries.
5. **`uses { ... }` capability headers** for auditable dependency injection and test mocking.
6. **LIFO `defer`** for deterministic DB transaction rollback, cache unlock (`cache.unlock_key`), and connection pool release.
7. **Backend-ready stdlib types** (`Decimal`, `Uuid`, `Duration`/`Instant` with `unix_ms`/`unix_sec`, `Json`, concurrent `cache.*`, SHA-256, HMAC, Argon2id).
8. **Event-loop networking (`http.get`, `http.post_json`, `http.request`, `http.serve`)** and capability-free per-request header access (`http.req_header`, `http.req_headers`, `http.set_test_headers`, `http.clear_test_headers`) built into `libbitmunk_rt.a` / `libbitmunk_core.a` (full signatures in [`docs/stdlib-reference.md`](./stdlib-reference.md)).

### Canonical Client/Server Protocol: Bitmunk Typed RPC (`bm_web_kit.rpc`)

Instead of ad-hoc REST or GraphQL, browser ↔ server apps use **Bitmunk Typed RPC**:

- **Single source of truth**: `.bm` `struct`/`enum` DTOs with `where` refinements → compile-time **`Json.schema<T>() -> Str`**.
- **One route shape**: `POST /rpc/<proc>` matched via `rpc_match_proc(raw_path)` and validated with `Json.decode_validated<Req>(Untrusted.new(body))`.
- **One JSON envelope**: `{"ok":true,"proc":"<name>","data":<payload>}` (`rpc_ok`) or `{"ok":false,"proc":"<name>","error":{"code":"...","message":"..."}}` (`rpc_err`, `rpc_validation_err`, `rpc_unauthorized`, `rpc_rate_limited`).
- **Introspection & validating browser SDK**: `GET /rpc/schema.json` (`rpc_schema_manifest_json`, linked from `/llms.txt`) and `GET /rpc/client.js` (`rpc_client_js`, exposing `window.rpc.call(proc, input)`, `window.rpc.procs[proc](input)`, and `window.rpc.setBearerToken(tok)`).

---

## 9. Verification Contracts (`@verified`, `@spec`), Holes & Probes

Bitmunk layers optional, modular formal verification directly on top of pure functions and `where` refinements. All contracts are checked by the compiler's bounded solver, emitted as `.bmcert` v1 certificates (retainable via `--emit-cert <file.bmcert>`), and independently verified by `bitmunk-core` before any runtime check is erased (see [`docs/THREAT_MODEL.md`](./THREAT_MODEL.md)).

### `@verified` and `@spec` Attributes

- **`@verified`**: Marks a function whose safety obligations (`requires`, `ensures`, `while` invariants, checked `Int` overflow, `INT64_MIN / -1` division safety, `List` bounds, and `where` checks) must be statically discharged with zero unverified failures (`E_VERIFICATION_FAILED` / exit `1`, or `E_VERIFICATION_BUDGET` / exit `3`).
- **`@spec`**: Marks a pure, acyclic (`E_CYCLIC_SPEC`) helper function callable inside `requires`, `ensures`, `invariant`, and `where` clauses. Unlike normal functions (which are **opaque** to callers and expose only their `requires`/`ensures` interface), `@spec` functions may be unfolded by the solver with a recorded `SPEC_UNFOLD` body hash dependency.

```bm
@spec
fn in_sla_window(mins: Int) -> Bool {
    return mins >= 0 && mins <= 1440;
}

@verified
pub fn clamp_budget(requested: Int, ceiling: Int) -> Int
    requires(bounds) requested >= 0 && requested <= 1000000 && ceiling >= 0 && ceiling <= 1000000
    ensures(non_neg) result >= 0
    ensures(bounded) result <= ceiling
{
    if requested > ceiling {
        return ceiling;
    }
    return requested;
}
```

### Labeled & Unlabeled `requires` and `ensures`

- Both `requires` and `ensures` accept optional labels in parentheses: `requires(label) <expr>` / `ensures(label) <expr>`, or unlabeled `requires <expr>` / `ensures <expr>`.
- Labels produce stable deterministic check IDs (`mod::fn#req:<label>`, `mod::fn#ens:<label>`).
- Multiple `requires` and `ensures` clauses are allowed on a single function; `result` refers to the return value inside `ensures`.

### Contextual `while ... invariant <expr>`

Loop invariants appear directly between the `while` condition and body (multiple invariants may be chained):

```bm
@verified
pub fn count_up(n: Int) -> Int
    requires(n_range) n >= 0 && n <= 1000
    ensures(exact) result >= n
{
    var i = 0;
    while i < n invariant i >= 0 && i <= n {
        i = i + 1;
    }
    return i;
}
```

Each invariant generates both an entry obligation (`mod::fn#inv:<line>:<idx>`) and a preservation obligation (`mod::fn#inv:<line>:<idx>:pres`). Both must pass `bitmunk-core` before the runtime invariant check is erased.

### Bounded QF-LIA Solver Rules & Defaults

- **Linear Integer Arithmetic (LIA) only**: Non-constant multiplication (`x * y`), integer division inside obligations, and non-linear `Decimal`/`Float` formulas cannot be discharged by Farkas certificates.
- **Explicit upper bounds**: Provide upper bounds in `requires` (e.g., `x <= 1000000`) so checked 64-bit `Int` overflow checks (`#arith:<op>:<line>:hi`) can be proved.
- **Equality splitting**: Linear equality goals (`a == b`) are split into `a <= b` and `a >= b` when not directly closed by congruence/assumption.
- **Default `--step-limit`**: `1000` for `@verified` functions and `250` for non-`@verified` functions.

### Strict Pure `where` Restrictions

- **Zero silent `true` fallbacks**: Unsupported operators, methods, or expressions in `where` or contract clauses are hard compile errors (`E_UNSUPPORTED_CONTRACT_EXPR`), and runtime emission fails closed rather than silently returning `true`.
- **Allowed pure subset**: Scalars, arithmetic/comparison/boolean ops, field access, enum paths, `@spec` calls (DAG-only), and pure built-in methods (`.len`, `.is_empty`, `.is_some`, `.is_none`, `.contains`, `.starts_with`, `.ends_with`, `.trim`, `.slice`). `requires`/`ensures`/`invariant`/`@spec` also allow pure `if`/`else`, `match`, indexing, struct/list literals, and constructors; `where` restricts those further to keep generated validators predictable.
- **Forbidden (`E_IMPURE_WHERE` / `E_IMPURE_CONTRACT`)**: Capability/module calls (`io`, `fs`, `net`, `http`, `env`, `proc`, `crypto`, `secret`, `Secret`), `println`/`eprintln`/`print`/`todo`/`unimplemented`, `decide`/`answer`, `par`/`par_map`/`race`, mutating methods (`push`, `insert`, `set`, `pop`, `remove`, `clear`, `append`), assignments, loops, `defer`, `break`, `continue`, and non-`@spec` calls.
- **Field-level enforcement**: Struct literals (even without an outer struct `where` clause), typed `let`/`var` bindings, and field mutations validate every `Score<MIN, MAX>`, refined alias, and nested `where` field—and re-validate enclosing refined structs on mutation.

### Holes (`?`, `?name`) & Probes (`{! expr !}`)

- **Holes (`?`, `?name`)**: Typed placeholders for incremental verified authoring. Rejected in final builds and normal checks (`E_UNSOLVED_HOLE`). Pass `--allow-holes` with `--only <fn>` during iteration (`bitmunk check <path> --only <fn> --allow-holes --json`) to inspect remaining holes (`I_HOLE`) without blocking solver feedback. Unsolved holes always set `trust.clean: false`.
- **Probes (`{! expr !}`)**: Inline evaluation probes that evaluate `expr` transparently at runtime (never allowed inside pure contract clauses, `E_UNSUPPORTED_CONTRACT_EXPR`) to inspect intermediate values while iterating on verified functions.

