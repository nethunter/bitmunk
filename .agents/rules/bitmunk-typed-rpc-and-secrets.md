# Mandatory `Secret<Str>` Hygiene & Bitmunk Typed RPC

Every Bitmunk web app, API service, and scaffolded template MUST enforce `Secret<Str>` credential hygiene at all boundaries and use **Bitmunk Typed RPC** (`Json.schema<T>()` + `bm_web_kit.rpc`) as the canonical browser ↔ server protocol.

## 1. Mandatory `Secret<Str>` Credential Hygiene

All API keys, `Authorization: Bearer` tokens, session cookies, webhook secrets, and HMAC signing keys MUST be typed as **`Secret<Str>`** at ingress and minting boundaries using `bm_web_kit.auth` (`allow_uses: ["crypto", "fs", "secret.expose"]`):

- **Ingress & loading**: `req_bearer_token() -> Option<Secret<Str>>`, `req_cookie_secret(cookie_name) -> Option<Secret<Str>>`, `load_signing_secret(env_opt, dev_fallback) -> Secret<Str>`.
- **Sessions & API keys**: `sign_session(signing_key, subject, exp_unix_sec) -> Secret<Str>`, `verify_session(signing_key, token, now_unix_sec) -> Option<Str>`, `issue_signed_api_key(prefix, signing_key, key_id) -> Secret<Str>`, `verify_signed_api_key(prefix, signing_key, token) -> Option<Str>`.
- **Safe display & egress**: `secret_masked_preview(token) -> Str` (prefix + last 4 only), `reveal_once_json_field(field_name, secret_val) -> Str` (one-time API-key creation response), `http_response_set_secret_cookie(status_line, content_type, cookie_name, token, max_age_sec, body) -> Str` (`HttpOnly; SameSite=Lax; Cache-Control: no-store`).
- **Forbidden sinks (`E_SECRET_LEAK`)**: Never pass `Secret<T>` (or raw credential strings extracted outside scoped callbacks) to `println`/`eprintln`, `f"..."`, tagged strings, `cache.*`, `fs.write_str`, `fs.append_str`, `.to_str()`, `.to_json()`, or `Json.stringify`. Unwrap strictly inside `Secret.expose(tok, fn(raw: Str) -> R { ... })` under `uses { secret.expose }`.

## 2. Canonical Client/Server Protocol — Bitmunk Typed RPC

Prefer **Bitmunk Typed RPC** (tRPC/Connect-style) over ad-hoc REST routes or GraphQL for all browser ↔ server queries and mutations:

- **Single source of truth**: Define `.bm` `struct`/`enum` DTOs with `where` refinements and emit compile-time JSON Schema via **`Json.schema<T>() -> Str`**.
- **One route shape**: Mount procedures at **`POST /rpc/<proc>`**, matched with `rpc_match_proc(raw_path)` and decoded via **`Json.decode_validated<Req>(Untrusted.new(body))`**.
- **One JSON envelope**:
  - Success: `{"ok":true,"proc":"<name>","data":<payload>}` (`rpc_ok`)
  - Error: `{"ok":false,"proc":"<name>","error":{"code":"...","message":"..."}}` (`rpc_err`, `rpc_validation_err`, `rpc_unauthorized`, `rpc_rate_limited`)
- **Introspection & SDK**: Serve **`GET /rpc/schema.json`** (`rpc_schema_manifest_json(service_name, procs)`, linked from `/llms.txt`) and the auto-generated validating browser client at **`GET /rpc/client.js`** (`rpc_client_js(procs)` exposing `window.rpc.call(proc, input)`, `window.rpc.procs[proc](input)`, `window.rpc.setBearerToken(tok)`, and client-side schema validation).

## 3. Map Type-Argument Gotcha

Always write explicit type arguments **`Map.new<Str, Str>()`** (never bare `Map.new()`) when constructing maps for `http.set_test_headers(hdrs)` or any `Map<Str, V>`. Bare `Map.new()` defaults element size to `sizeof(int64_t)` in C11 codegen and truncates `BmStr` values.
