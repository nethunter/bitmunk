# Bitmunk Language Reference

Bitmunk (`.bm`) is designed around **one canonical syntax form** (LL(1), zero syntactic sugar aliases, zero implicit coercions) so LLMs can generate, diff, and maintain fast native code without cross-language drift or borrow-checker retry loops.

---

## 1. Module Headers & Capabilities

Every `.bm` file starts with a `module` declaration listing the capabilities it is allowed to exercise:

```bm
module orders uses { io, crypto, ai.decide }
import types;
import bm_web_kit::sql;
```

- **Intra-package imports**: `import foo;` resolves to `src/foo.bm`.
- **Cross-package imports**: `import pkg::mod_name;` resolves to `<dep.path>/src/mod_name.bm` declared in `acorn.bm`.
- **Supported capabilities**: `io`, `fs`, `env`, `net`, `crypto`, `proc`, `ffi`, `ai.decide`, `ai.answer`, `secret.expose`.
- **No prose comments**: `//` and `/* ... */` are lex errors (`E_PROSE_COMMENT_BANNED`). Use structured attributes instead:
  - `@intent("...")` on functions, structs, and enums
  - `@desc("...")` on enum variants and struct fields (also exported to `decide<T>` criteria and JSON Schema)
  - `@live_ai` on tests that hit live AI endpoints
  - `@allow_untested` on rare functions exempt from mandatory TDD coverage

---

## 2. The 7-Pillar Data Type System

Bitmunk enforces strict static typing with **zero implicit coercions** (`Int`, `Float`, and `Decimal` never mix implicitly).

| Pillar | Types | Semantics & Representation |
|---|---|---|
| **1. Fixed-Width Scalars** | `Int`, `Float`, `Decimal`, `Bool`, `Byte`, `Char`, `Unit`, `Duration`, `Instant`, `Uuid` | `Int` is checked 64-bit signed (`i64` trapping on overflow/div-zero); `Decimal` (`19.99d`) is 128-bit exact fixed-point; `Duration` literals (`100ms`, `5s`, `2m`). |
| **2. Unified Text & Binary** | `Str`, `Bytes`, `StrBuf`, `Interp` | Immutable ARC-managed UTF-8 `Str` and `Bytes` (zero-alloc for static literals, zero `'a` lifetimes); mutable `StrBuf` for lexing/codegen; `Interp` for tagged safe interpolation (`sql"..."`, `html"..."`). |
| **3. Deterministic CoW Collections** | `List<T>`, `Map<K, V>`, `Set<T>`, `(A, B)` | Copy-on-Write dynamic arrays and **insertion-ordered** hash maps/sets (`IndexMap`/`IndexSet`), guaranteeing deterministic iteration across tests and self-hosting builds. |
| **4. Algebraic Data Types** | `struct`, `enum` | Zero-macro compile-time `BmTypeInfo` reflection + JSON Schema; recursive `enum` variants automatically ARC-box cyclic fields without manual `Box<T>`. |
| **5. Explicit Absence & Errors** | `Option<T>`, `Result<T, E>` | No `null`, no exceptions. All `Option`/`Result` and non-`Unit` values are `must_use`. Propagate cleanly with `?`. |
| **6. Trust & Security Wrappers** | `Untrusted<T>`, `Secret<T>` | Compiler-enforced taint tracking and secret redaction across external I/O, sinks, logs, JSON, and AI prompt slots. |
| **7. AI & Dynamic Data** | `Score<MIN, MAX>`, `Decision<T>`, `Json` | Compile-time bounded rubric scores (`2..=255` levels), calibrated decision results, and lossless dynamic `Json`. |

---

## 3. Executable `where` Refinement Clauses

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
- `Json.decode_validated<OrderRequest>(raw_untrusted)` parses JSON, decodes every field, and runs the compiled `where` validator before returning `Ok(OrderRequest)`.
- `answer<DraftReply>(ctx, prompt)` automatically validates model output against `DraftReply`'s `where` clause before returning `Ok(DraftReply)`.

---

## 4. Functions, Contracts & `defer`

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
        return Err("discount exceeds subtotal");
    }
    return Ok(subtotal - discount);
}
```

- Explicit parameter types, explicit return types, and explicit `return` statements are required.
- `requires` executes at function entry; `ensures` checks the return value (`result`).
- `defer { ... }` blocks execute deterministically in **LIFO** order before every `return`, `?` early exit, `break`, `continue`, and normal scope exit.

---

## 5. Generics, Traits & Recursive Enums

Bitmunk supports statically monomorphized generic structs, enums, functions, and `trait`/`impl` blocks:

```bm
pub trait Summarizable {
    fn summarize(self) -> Str;
}

pub enum Expr {
    Lit(Int),
    Add(Expr, Expr),
}
```

Cyclic fields inside `Expr::Add(Expr, Expr)` are automatically detected by Bitmunk's semantic checker and lowered to ARC heap pointers (`bm_arc_alloc` / `bm_arc_retain` / `bm_arc_release`), so recursive ASTs require zero manual boxing.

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

Bounded typed message passing is also available via `BmChannel` in the runtime.

---

## 7. Security Types: `Untrusted<T>` & `Secret<T>`

### Taint Tracking (`Untrusted<T>`)

- External inputs (and untrusted strings wrapped with `Untrusted.new(s)` / `Untrusted.wrap(s)`) cannot flow into `fs.*` paths, `proc.*` commands, raw SQL/shell concatenation, or the instruction/question slot of `decide<T>` / `answer<T>` (`E_TAINT_VIOLATION`).
- Sanitize explicitly via:
  - `Json.decode_validated<T>(untrusted_str)?`
  - `Untrusted.validate(x)?` or `Untrusted.validate(x, fn(v: Str) -> Bool { ... })?`

### Secret Redaction (`Secret<T>`)

- `Secret.new(api_key)` cannot be printed, stringified, concatenated, JSON-encoded, or interpolated into tagged strings (`E_SECRET_LEAK`).
- Unwrap strictly inside a scoped callback under `uses { secret.expose }`:

```bm
let sig = Secret.expose(signing_key, fn(raw: Str) -> Str {
    return crypto.hmac_sha256_hex(Bytes.from_str(raw), Bytes.from_str(payload));
});
```

---

## 8. Generic Web-Framework Primitives

Bitmunk intentionally keeps full web frameworks out of the core compiler while providing the **8 generic primitives** needed to build a Laravel-class framework cleanly in userland (demonstrated in [`examples/bm_web_kit`](../examples/bm_web_kit) and [`examples/web_primitives_poc`](../examples/web_primitives_poc)):

1. **Zero-macro compile-time struct reflection (`BmTypeInfo`)** for JSON DTO validation and OpenAPI schema generation.
2. **Monomorphized generics & traits** for zero-cost `Handler`, `Middleware`, `Model`, and `Policy` abstractions.
3. **Tagged safe interpolation (`sql"..."`, `html"..."`)** lowering into `BmInterp` with separated static literal `parts`, runtime `args`, and per-argument `arg_tainted` flags—preventing SQLi and XSS by construction.
4. **`Untrusted<T>` & `Secret<T>` wrappers** at I/O and config boundaries.
5. **`uses { ... }` capability headers** for auditable dependency injection and test mocking.
6. **LIFO `defer`** for deterministic DB transaction rollback and connection pool release.
7. **Backend-ready stdlib types** (`Decimal`, `Uuid`, `Duration`/`Instant`, `Json`, SHA-256, HMAC, Argon2id).
8. **Event-loop networking (`http.get`, `http.post_json`, `bm_http_serve_once`) + capability-gated `extern "C"` FFI** (`uses { ffi }`) for wrapping `libpq`, `libsqlite3`, or Redis natively.
