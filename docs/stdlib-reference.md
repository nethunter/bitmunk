# Bitmunk Standard Library & Runtime Reference

This reference documents every callable global builtin, namespace function, instance method, and built-in wrapper exposed by the self-hosted Bitmunk compiler (`bin/bitmunk`, v0.2.0) and its native runtime archives (`libbitmunk_core.a`, `libbitmunk_rt.a`, `libbitmunk_ai.a`).

> **Archive boundary:** `io`, `env`, `fs`, `proc`, `crypto`, `Json`, `Str`, `StrBuf`, `Bytes`, `ByteBuf`, `List`, `Map`, `Set`, `Decimal`, `Uuid`, `Duration`, `Instant`, `Option`, `Result`, `Untrusted`, `Secret`, and `Interp` live in slim **`libbitmunk_core.a`** (linked by default). Only `http` and structured concurrency (`par`, `par_map`, `race`) require **`libbitmunk_rt.a`**. AI operators (`decide<T>`, `answer<T>`) require **`libbitmunk_ai.a`**.

---

## 1. Global Builtins & Constructors

Available in every module without imports (printing requires `uses { io }`):

| Callable | Signature | Capability | Notes |
| --- | --- | --- | --- |
| `println` | `println(x: Str) -> Unit` | `io` | Prints `x` followed by `\n` to stdout. Use `f"..."` to format non-`Str` values. |
| `eprintln` | `eprintln(x: Str) -> Unit` | `io` | Prints `x` followed by `\n` to stderr. |
| `assert` | `assert(cond: Bool)` or `assert(cond: Bool, msg: Str) -> Unit` | none | Aborts test or process with `msg` (when provided) if `cond` is `false`. |
| `assert_eq` | `assert_eq(a: T, b: T) -> Unit` | none | Asserts equality in tests/runtime. Self-comparisons (`assert_eq(x, x)`) fail `E_TAUTOLOGICAL_TEST`. |
| `Some` / `.Some` | `Some(v: T) -> Option<T>` | none | Constructs a present `Option<T>`. |
| `None` / `.None` | `None` / `.None -> Option<T>` | none | Constructs an empty `Option<T>`. |
| `Ok` / `.Ok` | `Ok(v: T) -> Result<T, E>` (or `Ok()` / `.Ok()` / `.Ok` for `Result<Unit, E>`) | none | Constructs a success `Result<T, E>`. Zero-arg `.Ok()` on non-`Unit` `T` fails `E_TYPE_MISMATCH`. |
| `Err` / `.Err` | `Err(e: E) -> Result<T, E>` | none | Constructs an error `Result<T, E>`. |

---

## 2. `io` — Standard Output & Error (`uses { io }`)

| Function | Signature | Notes |
| --- | --- | --- |
| `io.println` | `io.println(x: Str) -> Unit` | Namespaced alias of `println(x)`. |
| `io.eprintln` | `io.eprintln(x: Str) -> Unit` | Namespaced alias of `eprintln(x)`. |

`print` and `io.print` are **not** implemented (see §16).

---

## 3. `env` — CLI Arguments & Environment (`uses { env }`)

| Function | Signature | Notes |
| --- | --- | --- |
| `env.args` | `env.args() -> List<Str>` | Returns process argv as a **0-indexed** `List<Str>`. `args[0]` is the executable path; user arguments start at `args[1]`. |
| `env.cwd` | `env.cwd() -> Str` | Returns current working directory path (or `"."` if unavailable). |
| `env.get` | `env.get(key: Str) -> Option<Str>` | Returns `.Some(val)` if env var `key` is set, otherwise `.None`. |

---

## 4. `fs` — Filesystem (`uses { fs }`)

All 11 implemented functions (`Untrusted<Str>` paths are rejected with `E_TAINT_VIOLATION`):

| Function | Signature | Notes |
| --- | --- | --- |
| `fs.exists` | `fs.exists(path: Str) -> Bool` | Returns `true` if path exists (file or directory). |
| `fs.is_dir` | `fs.is_dir(path: Str) -> Bool` | Returns `true` if path exists and is a directory. |
| `fs.mtime_ms` | `fs.mtime_ms(path: Str) -> Int` | Modification timestamp in Unix milliseconds (`0` on error). |
| `fs.read_to_str` | `fs.read_to_str(path: Str) -> Result<Str, Str>` | Reads entire UTF-8 file into `Str`. |
| `fs.write_str` | `fs.write_str(path: Str, content: Str) -> Result<Unit, Str>` | Writes/overwrites file with UTF-8 `content`. |
| `fs.read_bytes` | `fs.read_bytes(path: Str) -> Result<Bytes, Str>` | Reads entire file as raw `Bytes`. |
| `fs.write_bytes` | `fs.write_bytes(path: Str, data: Bytes) -> Result<Unit, Str>` | Writes/overwrites file with raw `Bytes`. |
| `fs.mkdir_all` | `fs.mkdir_all(path: Str) -> Result<Unit, Str>` | Creates directory and missing parent directories. |
| `fs.remove_file` | `fs.remove_file(path: Str) -> Result<Unit, Str>` | Removes a single file. |
| `fs.read_dir` | `fs.read_dir(path: Str) -> Result<List<Str>, Str>` | Lists directory entry names/paths. |
| `fs.canonicalize` | `fs.canonicalize(path: Str) -> Result<Str, Str>` | Resolves canonical absolute path (follows symlinks). |

---

## 5. `proc` — Subprocesses (`uses { proc }`)

All subprocess calls require `uses { proc }` and reject `Untrusted<Str>` inputs (`E_TAINT_VIOLATION`).

| Function | Signature | Notes |
| --- | --- | --- |
| `proc.run` | `proc.run(cmd: Str, args: List<Str>) -> Result<Str, Str>` | Executes `cmd` with `args`; returns `.Ok(stdout)` on exit `0`, or `.Err(stderr_or_msg)` on failure. |
| `proc.run_checked` | `proc.run_checked(cmd: Str, args: List<Str>) -> Result<Str, Str>` | Same runtime behavior as `proc.run` (fails with `.Err(...)` on non-zero exit). |
| `proc.exec_inherit` | `proc.exec_inherit(cmd: Str, args: List<Str>) -> Result<Int, Str>` | Runs `cmd` inheriting stdin/stdout/stderr; returns `.Ok(exit_code)`. |

> **Container packaging guard:** `bitmunk build --docker` and `bmdock build` refuse packages that declare `uses { proc }` with `E_SCRATCH_PROC_FORBIDDEN` because `FROM scratch` images have no shell or external binaries. Pass `--allow-proc` only if you intentionally override this check.

---

## 6. `http` — HTTP Client & Server (`uses { net }`, alias `uses { http }`)

Linking any `http.*` function automatically selects `libbitmunk_rt.a` (with embedded `rustls` + `webpki-roots`; no `/etc/ssl/certs` required in `FROM scratch`).

### 6.1 Client Functions

| Function | Signature | Notes |
| --- | --- | --- |
| `http.get` | `http.get(url: Str) -> Result<Str, Str>` | Performs GET; returns `.Ok(body)` (HTTP status code is not returned separately). |
| `http.post_json` | `http.post_json(url: Str, body: Str) -> Result<Str, Str>`<br>`http.post_json(url: Str, body: Str, headers: Map<Str, Str>) -> Result<Str, Str>` | Performs POST with `Content-Type: application/json` and optional extra headers map; returns `.Ok(body)`. |
| `http.request` | `http.request(method: Str, url: Str, headers: List<Str>, body: Bytes) -> Result<Str, Str>` | Full HTTP request (`headers` as `"Key: Value"` entries). Returns `.Ok(envelope_json)` matching the schema below. |

`http.request` returns a JSON string containing these 6 fields:

```json
{
  "status": 200,
  "location": "",
  "www_authenticate": "",
  "docker_content_digest": "",
  "content_type": "application/json",
  "body": "..."
}
```

Parse with `Json.parse(resp)?` or `Json.decode_validated<HttpResp>(resp)?`.

### 6.2 Server Function: `http.serve`

```bm
http.serve(host: Str, port: Int, handler_fn) -> Result<Unit, Str>
```

**Strict contract:**
- `handler_fn` **must be a named top-level function** (`fn handle(method: Str, raw_path: Str, body: Str) -> Str`) referenced by identifier (`handle` or `mod.handle`). **Closures are NOT accepted.**
- **Arguments passed to `handler_fn`:**
  1. `method: Str` — uppercase HTTP method (`"GET"`, `"POST"`, `"HEAD"`, etc.).
  2. `raw_path: Str` — request target **including `?query` string** (e.g., `"/tickets?status=open"`).
  3. `body: Str` — raw request body bytes as `Str`.
  - **Request headers are NOT passed** to the handler in v0.2.0.
- **Return value formats:**
  1. **Raw `HTTP/1.1` response**: If the returned string starts with `"HTTP/1.1 "` and contains `\r\n\r\n`, it is sent directly as the HTTP head and body. If `Content-Length:` is omitted, the runtime automatically appends `Content-Length: <len>` (and `Connection: close` if no `Connection:` header is present). Use this for non-200 status codes (`404`, `400`, `201`, `302`), redirects, or custom headers.
  2. **Plain body shorthand**: Any other string is sent as `HTTP/1.1 200 OK` with `Connection: close` and an auto-detected `Content-Type`:
     - First non-whitespace byte `{` or `[` → `application/json; charset=utf-8`
     - Starts with `<!DOCTYPE`, `<!doctype`, or `<html` → `text/html; charset=utf-8`
     - Otherwise → `text/plain; charset=utf-8`
- For `HEAD` requests, headers (including `Content-Length`) are computed from the body, and the body bytes are omitted on the wire.
- Runtime liveness counters flush cleanly on `SIGUSR1` while `http.serve` is running.

### Runnable HTTP Server Example

```bm
module main uses { io, net }

@intent("Format a raw HTTP/1.1 response with status, content type, and body")
fn http_resp(status: Str, content_type: Str, body: Str) -> Str {
    return f"HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\n\r\n{body}";
}

@intent("Handle incoming HTTP requests")
pub fn handle_request(method: Str, raw_path: Str, body: Str) -> Str {
    if method == "GET" && raw_path == "/health" {
        return "{\"ok\":true}";
    }
    if method == "POST" && raw_path == "/echo" {
        return http_resp("200 OK", "text/plain; charset=utf-8", body);
    }
    return http_resp("404 Not Found", "application/json; charset=utf-8", "{\"error\":\"not_found\"}");
}

@intent("Start HTTP server on localhost:8080")
pub fn main() -> Int {
    println("listening on http://127.0.0.1:8080");
    match http.serve("127.0.0.1", 8080, handle_request) {
        .Ok(_) => { return 0; },
        .Err(e) => {
            eprintln(f"server error: {e}");
            return 1;
        },
    }
}

test "handle_request routes health and 404" {
    assert(handle_request("GET", "/health", "").contains("\"ok\":true"));
    assert(handle_request("GET", "/missing", "").starts_with("HTTP/1.1 404"));
}
```

---

## 7. `crypto` — Hashing, HMAC & Argon2id (`uses { crypto }`)

Lives inside slim `libbitmunk_core.a` (no Tokio/OpenSSL dependency).

| Function | Signature | Notes |
| --- | --- | --- |
| `crypto.sha256_hex` | `crypto.sha256_hex(data: Str \| Bytes) -> Str` | Accepts **either** `Str` or `Bytes`; returns 64-char lowercase hex digest. |
| `crypto.hmac_sha256_hex` | `crypto.hmac_sha256_hex(key: Bytes, msg: Bytes) -> Str` | **Requires `Bytes` for both arguments** (convert strings via `Bytes.from_str(s)`). Returns lowercase hex digest. |
| `crypto.argon2_hash` | `crypto.argon2_hash(password: Str) -> Result<Str, Str>` | Generates salted Argon2id PHC string (`$argon2id$...`). |
| `crypto.argon2_verify` | `crypto.argon2_verify(password: Str, phc_hash: Str) -> Bool` | **Returns `Bool` directly** (NOT `Result<Bool, Str>`). |

---

## 8. `Json` — Reflection Decoding & Dynamic Values

No capability required.

### Static Functions

| Function | Signature | Notes |
| --- | --- | --- |
| `Json.decode_validated<T>` | `Json.decode_validated<T>(raw: Str \| Untrusted<Str>) -> Result<T, Str>` | Parses JSON, decodes `T` using compile-time `BmTypeInfo`, and runs compiled `where` invariants. |
| `Json.parse` | `Json.parse(raw: Str) -> Result<Json, Str>` | Parses arbitrary JSON into a dynamic `Json` tree. |
| `Json.stringify` | `Json.stringify(j: Json) -> Str` | Serializes dynamic `Json` to compact JSON text. |
| `Json.obj_keys` | `Json.obj_keys(j: Json) -> List<Str>` | Returns object keys (empty list if not an object). |

### Instance Methods on `Json` (10)

| Method | Signature | Notes |
| --- | --- | --- |
| `.stringify()` | `j.stringify() -> Str` | Serializes to JSON string. |
| `.obj_keys()` | `j.obj_keys() -> List<Str>` | Returns object keys. |
| `.len()` | `j.len() -> Int` | Array/object length (`0` for primitives/null). |
| `.kind()` | `j.kind() -> Int` | `0`=Null, `1`=Bool, `2`=Int, `3`=Float, `4`=String, `5`=Array, `6`=Object. |
| `.get_field(k)` | `j.get_field(k: Str) -> Json` | Looks up object field `k`. |
| `.at(i)` | `j.at(i: Int) -> Json` | Indexes JSON array element `i`. |
| `.as_str()` | `j.as_str() -> Option<Str>` | Extracts string value if `kind == 4`. |
| `.as_int()` | `j.as_int() -> Option<Int>` | Extracts integer value if `kind == 2`. |
| `.as_float()` | `j.as_float() -> Option<Float>` | Extracts float value if `kind == 3`. |
| `.as_bool()` | `j.as_bool() -> Option<Bool>` | Extracts bool value if `kind == 1`. |

### Serializing DTOs (`struct` / `enum`) to JSON

There is **no** `Json.encode(x)` function. Instead, interpolating any `struct` or `enum` inside `f"{dto}"` invokes the generated `__bm_to_json_<Type>` serializer and produces a compact JSON string:

```bm
let json_str: Str = f"{my_dto}";
```

---

## 9. `Str` & `StrBuf`

### `Str` Static Conversions

- `Str.from_int(n: Int) -> Str`
- `Str.from_bool(b: Bool) -> Str`
- `Str.from_float(x: Float) -> Str`
- `Str.from_decimal(d: Decimal) -> Str`
- `Str.from_uuid(u: Uuid) -> Str`

### `Str` Instance Methods

| Method | Signature | Notes |
| --- | --- | --- |
| `.len()` | `s.len() -> Int` | Byte length (UTF-8). |
| `.is_empty()` | `s.is_empty() -> Bool` | `true` if `len == 0`. |
| `.trim()` | `s.trim() -> Str` | Strips leading/trailing ASCII whitespace. |
| `.contains(sub)` | `s.contains(sub: Str) -> Bool` | Substring test. |
| `.starts_with(pfx)` | `s.starts_with(pfx: Str) -> Bool` | Prefix test. |
| `.ends_with(sfx)` | `s.ends_with(sfx: Str) -> Bool` | Suffix test. |
| `.slice(start, end)` | `s.slice(start: Int, end: Int) -> Str` | Half-open byte slice `[start, end)`. |
| `.char_at(idx)` | `s.char_at(idx: Int) -> Char` | Character at index `idx`. |
| `.parse_int()` | `s.parse_int() -> Option<Int>` | Parses signed 64-bit decimal integer. |
| `.parse_float()` | `s.parse_float() -> Option<Float>` | Parses IEEE-754 float. |

> **Not implemented on `Str`:** `.split()`, `.to_lower()`, `.to_upper()`, `.replace()`, and `.find()`. Implement small pure helpers using `.len()`, `.slice()`, and `.char_at()` when needed.

### `StrBuf` (Mutable String Builder)

Appendable even when bound with `let`:

| Call | Signature | Notes |
| --- | --- | --- |
| `StrBuf.new()` | `StrBuf.new() -> StrBuf` | Allocates empty builder. |
| `.push(s)` / `.push_str(s)` | `sb.push(s: Str) -> Unit` | Appends `s` (both names work identically). |
| `.finish()` | `sb.finish() -> Str` | Returns built `Str`. |

> `StrBuf` does **not** have a `.len()` method.

---

## 10. `Bytes` & `ByteBuf`

### `Bytes` Static Functions & Instance Methods

| Call | Signature | Notes |
| --- | --- | --- |
| `Bytes.from_str(s)` | `Bytes.from_str(s: Str) -> Bytes` | UTF-8 bytes view/copy of `s`. |
| `Bytes.gzip(b)` | `Bytes.gzip(b: Bytes) -> Bytes` | Gzip-compresses `b`. |
| `Bytes.concat(a, b)` | `Bytes.concat(a: Bytes, b: Bytes) -> Bytes` | Concatenates two byte buffers. |
| `.len()` | `b.len() -> Int` | Byte length. |
| `.byte_at(i)` | `b.byte_at(i: Int) -> Int` | Byte value (`0..=255`) at index `i`. |
| `.slice(start, end)` | `b.slice(start: Int, end: Int) -> Bytes` | Half-open slice `[start, end)`. |
| `.to_str()` | `b.to_str() -> Str` | Decodes bytes as `Str`. |
| `.gzip()` | `b.gzip() -> Bytes` | Gzip-compresses `b`. |

### `ByteBuf` (Mutable Byte Builder)

Appendable via `let`:

| Call | Signature | Notes |
| --- | --- | --- |
| `ByteBuf.new()` | `ByteBuf.new() -> ByteBuf` | Allocates empty byte builder. |
| `.len()` | `bb.len() -> Int` | Current byte count. |
| `.push_byte(b)` | `bb.push_byte(b: Byte \| Int) -> Unit` | Appends one byte. |
| `.push_bytes(bs)` | `bb.push_bytes(bs: Bytes) -> Unit` | Appends `bs`. |
| `.push_str(s)` | `bb.push_str(s: Str) -> Unit` | Appends UTF-8 bytes of `s`. |
| `.push_zeros(n)` | `bb.push_zeros(n: Int) -> Unit` | Appends `n` zero bytes. |
| `.finish()` | `bb.finish() -> Bytes` | Returns built `Bytes`. |

---

## 11. Collections: `List<T>`, `Map<Str, V>`, `Set<Str>`

All collections use Copy-on-Write (CoW) semantics; `Map` and `Set` preserve insertion order.

### `List<T>` (0-indexed)

| Call | Signature | Notes |
| --- | --- | --- |
| `List.new<T>()` | `List.new<T>() -> List<T>` | Creates empty list (literals `[a, b]` also supported). |
| `.len()` | `xs.len() -> Int` | Element count. |
| `.is_empty()` | `xs.is_empty() -> Bool` | `true` if `len == 0`. |
| `.push(x)` | `xs.push(x: T) -> Unit` | Appends `x` (requires `var xs`). |
| `.get(i)` | `xs.get(i: Int) -> Option<T>` | Bounds-checked lookup returning `.Some(x)` or `.None`. |
| `xs[i]` | `xs[i] -> T` | Bounds-checked indexing (traps out of bounds; proved statically under `@verified`). |
| `for x in xs { ... }` | iteration | Read-only element loop. |

> Not implemented on `List<T>`: `.pop()`, `.remove()`, `.contains()`, `.set()`, `.slice()`, `.clear()`.

### `Map<Str, V>` (`Str` Keys Only)

| Call | Signature | Notes |
| --- | --- | --- |
| `Map.new<Str, V>()` | `Map.new<Str, V>() -> Map<Str, V>` | Keys are hardcoded to `Str` in the runtime. |
| `.len()` | `m.len() -> Int` | Entry count. |
| `.contains(k)` | `m.contains(k: Str) -> Bool` | Key membership check. |
| `.insert(k, v)` | `m.insert(k: Str, v: V) -> Unit` | Inserts or overwrites `k` (requires `var m`). |
| `.get(k)` | `m.get(k: Str) -> Option<V>` | Returns `.Some(v)` or `.None`. |

> Not implemented on `Map`: `.is_empty()`, `.remove()`, `.keys()`, iteration.

### `Set<Str>` (`Str` Items Only)

| Call | Signature | Notes |
| --- | --- | --- |
| `Set.new<Str>()` | `Set.new<Str>() -> Set<Str>` | Items are hardcoded to `Str` in the runtime. |
| `.len()` | `s.len() -> Int` | Member count. |
| `.contains(x)` | `s.contains(x: Str) -> Bool` | Membership test. |
| `.insert(x)` | `s.insert(x: Str) -> Unit` | Inserts `x` (requires `var s`). |

> Not implemented on `Set`: `.is_empty()`, `.remove()`, iteration.

---

## 12. `Decimal`, `Uuid`, `Duration`, `Instant`

| Type | Literals / Constructors | Methods & Operators |
| --- | --- | --- |
| `Decimal` | `19.99d`, `Decimal.parse(s: Str) -> Result<Decimal, Str>` | `+`, `-`, `*`, `/`, unary `-`, `==`, `!=`, `<`, `<=`, `>`, `>=`, `.to_str() -> Str`, `Str.from_decimal(d)` |
| `Uuid` | `Uuid.v4() -> Uuid`, `Uuid.parse(s: Str) -> Result<Uuid, Str>` | `==`, `!=`, `.to_str() -> Str`, `Str.from_uuid(u)` |
| `Duration` | `10ns`, `50us`, `100ms`, `5s`, `2m`, `1h` | `+`, `-`, `==`, `!=`, `<`, `<=`, `>`, `>=` |
| `Instant` | `Instant.now() -> Instant` | `.elapsed_ms() -> Int` (milliseconds since instant) |

---

## 13. `Option<T>` & `Result<T, E>`

| Method / Syntax | Signature | Notes |
| --- | --- | --- |
| `match x { ... }` | Exhaustive pattern match | Preferred for inspecting `.Some`/`.None` and `.Ok`/`.Err`. |
| `expr?` | Early error/none propagation | Runs LIFO `defer` blocks before returning. |
| `.is_some()` / `.is_none()` | `Option<T> -> Bool` | Pure (allowed in contracts/`where`). |
| `.is_ok()` / `.is_err()` | `Result<T, E> -> Bool` | Pure (allowed in contracts/`where`). |
| `.unwrap_or(def)` | `Option<T> -> T` / `Result<T, E> -> T` | Returns inner value or `def`. |

> **No `==` or `!=` on `Option<T>` / `Result<T, E>`:** Equality comparisons on `Option` or `Result` are rejected at compile time. Use `match`, `.is_some()`, `.is_none()`, `.is_ok()`, or `.is_err()`.

---

## 14. Security Wrappers: `Untrusted<T>` & `Secret<T>`

| Wrapper | Constructors | Unwrap / Validation | Capability |
| --- | --- | --- | --- |
| `Untrusted<T>` | `Untrusted.new(x)` / `Untrusted.wrap(x)` | `u.validate() -> Result<T, Str>`, `Untrusted.validate(u[, pred]) -> Result<T, Str>`, `Json.decode_validated<T>(u) -> Result<T, Str>` | none |
| `Secret<T>` | `Secret.new(x)` | `Secret.expose(s, fn(raw: T) -> R { ... }) -> R` (or `s.expose(...)`) | `secret.expose` |

`Untrusted<T>` is blocked from `f"..."`, `fs.*`, `proc.*`, and the prompt/question slot of `decide<T>`/`answer<T>` (`E_TAINT_VIOLATION`). `Secret<T>` is blocked from printing, stringifying, concatenation, JSON encoding, `f"..."`, and tagged strings outside `Secret.expose` (`E_SECRET_LEAK`).

---

## 15. `Interp` — Tagged Interpolated Strings (`sql"..."`, `html"..."`)

Any tagged string literal other than `f"..."` (e.g., `sql"SELECT * FROM t WHERE id = {id}"` or `html"<p>{user_name}</p>"`) produces an `Interp` value keeping literal template fragments, runtime arguments, and taint flags separated.

### Methods on `Interp`

| Method / Field | Signature | Notes |
| --- | --- | --- |
| `.render()` | `q.render() -> Str` | Renders the interpolated string. For `html"..."`, runtime argument values are **HTML-escaped** (`&`, `<`, `>`, `"`, `'`) automatically; `f"{html_interp}"` also applies HTML escaping. |
| `.tag_name()` / `.tag` | `q.tag_name() -> Str` | Returns the tag name (e.g., `"sql"`, `"html"`). |
| `.parts()` | `q.parts() -> List<Str>` | Returns the static literal template fragments (length `args.len() + 1`). |
| `.args()` | `q.args() -> List<Str>` | Returns the formatted runtime argument strings. |
| `.is_arg_tainted(i)` | `q.is_arg_tainted(i: Int) -> Bool` | Returns `true` if argument `i` originated from an `Untrusted<T>` value. |

> **No built-in SQL/database driver:** `sql"..."` produces a passive `Interp` value (`parts()`, `args()`, `is_arg_tainted(i)`). You must pass those separated parts and bound parameters to your own DB adapter or `http` API client (e.g., Firestore REST or an external driver). Never concatenate `args()` directly into raw SQL strings.

---

## 16. Not Exposed / Compile-Time Rejected

Attempting to call any of these fails compilation cleanly (`E_UNKNOWN_FUNCTION`, `E_UNKNOWN_NAMESPACE`, `E_UNKNOWN_METHOD`, `E_TYPE_MISMATCH`, or `E_RUST_SYNTAX`):

| Name / Construct | Status | Alternative |
| --- | --- | --- |
| `print(...)`, `io.print(...)` | Not implemented | Use `println(...)` / `io.println(...)` |
| `Json.encode(x)` | Not implemented | Use `f"{dto}"` (auto-serializes `struct`/`enum` to JSON) |
| `http.serve_once(...)` | Not implemented in `.bm` | Use `http.serve(host, port, handler_fn)` |
| `BmChannel` | Internal runtime struct only | Use `par`, `par_map`, and `race` |
| `ffi` / `extern` | Reserved / rejected (`E_RUST_SYNTAX`) | Use pure Bitmunk or `proc.run` |
| `Str.split`, `.to_lower`, `.to_upper`, `.replace`, `.find` | Not implemented | Write small helper functions using `.len()`, `.slice()`, `.char_at()` |
| `StrBuf.len()` | Not implemented | Track length separately or call `.finish().len()` |
| `List.pop`, `.remove`, `.contains`, `.set`, `.slice`, `.clear` | Not implemented | Build filtered lists or use `Map<Str, V>` / `Set<Str>` |
| `Map.is_empty`, `.remove`, `.keys`, iteration; non-`Str` keys | Not implemented | Use `m.len() == 0` and `Str` keys |
| `Set.is_empty`, `.remove`, iteration; non-`Str` items | Not implemented | Use `s.len() == 0` and `Str` items |
| `Option`/`Result` `==` or `!=` | Rejected at compile time | Use `match`, `.is_some()`, `.is_none()`, `.is_ok()`, `.is_err()` |
| Closures passed to `http.serve` | Rejected | Pass a named top-level `fn(Str, Str, Str) -> Str` |
