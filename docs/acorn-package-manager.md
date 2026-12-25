# Acorn Package Manager (`acorn`)

**Acorn** is Bitmunk's package manager (analogous to Rust's `cargo`), engineered to eliminate two major LLM supply-chain hazards:
1. **Slopsquatting & silent tampering** — Every dependency's entire `.bm` source tree is hashed into a deterministic SHA-256 Merkle digest pinned in `acorn.lock.json`.
2. **Unbounded dependency privileges** — Every dependency declares an explicit `allow_uses: [...]` capability ceiling enforced statically by Bitmunk's semantic checker (`E_DEP_CAPABILITY_VIOLATION`).

---

## 1. Native Manifest (`acorn.bm`)

Acorn uses a **canonical Bitmunk struct literal** (`acorn.bm`) rather than indentation-sensitive YAML or section-bleed-prone TOML. Both the self-hosted Bitmunk compiler and the Stage-0 bootstrap compiler parse `acorn.bm` with Bitmunk's own parser.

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
        Dep {
            name: "bm_web_kit",
            path: "../bm_web_kit",
            allow_uses: ["crypto", "fs", "secret.expose"],
        },
    ],
}
```

### Manifest Fields
- `name` — Package identifier.
- `version` — Semantic version string.
- `ai_profile` — Default compile-time AI driver profile (`"none"`, `"local"`, `"cloud"`, `"cascade"`, `"laya"`, `"gemini-decision-2"`, `"qwen"`, `"gemini"`).
- `arch` — Project architectural limits enforced by Bitmunk's semantic checker:
  - `max_file_lines` (default `500`)
  - `max_file_ast_nodes` (default `3500`)
  - `max_fn_lines` (default `100`)
  - `max_clone_stmts` (default `8`)
- `deps` — List of `Dep { name, path, allow_uses }`. Any capability used inside a dependency's `uses { ... }` header that is missing from `allow_uses` fails compilation and `acorn verify`.

---

## 2. Deterministic Merkle Lockfile & Content-Addressable Store

Running `acorn lock` computes a sorted SHA-256 Merkle hash over every file in each dependency and writes canonical JSON:

```json
{
  "bm_web_kit": {
    "version": "0.3.0",
    "path": "../bm_web_kit",
    "sha256_merkle": "25ecde4ef534453d51ad17643d966042da5d07115ea3efa1350f78a97aba878a",
    "allowed_uses": [
      "crypto",
      "fs",
      "secret.expose"
    ]
  }
}
```

> **Field name difference:** `acorn.bm` manifests declare **`allow_uses: [...]`**, while generated `acorn.lock.json` lockfiles record **`allowed_uses: [...]`**.

When you add a dependency with `acorn add <name> --path <dir> --store`, Acorn imports the package tree into the `pnpm`-style content-addressable store at `~/.acorn/store/v1/<sha256_merkle>/` (override with `ACORN_STORE_DIR`) and records `"path": "store:<sha256_merkle>"` in `acorn.lock.json`.

### Bundled Package Auto-Resolution & Built-In Catalog

When `--path` is omitted, `acorn add <bundled_pkg>` automatically resolves bundled packages from `$BITMUNK_HOME/packages/<name>` or `<cwd>/packages/<name>` (requiring `acorn.bm` and rejecting path traversal), imports them into the local content-addressable store (`store:<sha256_merkle>`), and pins them in `acorn.lock.json`. Non-bundled unknown names continue to return `E_REGISTRY_NOT_CONFIGURED`.

Built-in catalog entries (`acorn search`):

| Package | Version | Category | Capabilities (`allow_uses`) | Status | Summary |
|---|---|---|---|---|---|
| `bm_json` | `0.1.0` | `data` | `[]` | `bundled` | Pure Bitmunk JSON encoding, escaping, and decoding helpers. |
| `bm_web_kit` | `0.3.0` | `web` | `["crypto", "fs", "secret.expose"]` | `bundled` | Typed RPC (`rpc`), `Secret<Str>` auth (`auth`), durable WAL storage (`store`), UI components (`components`), arcade game helpers (`game`), SQL/HTML escaping, and crypto helpers. |
| `bmdock` | `0.1.0` | `container` | `["io", "fs", "env", "proc", "crypto", "net", "secret.expose"]` | `bundled` | Scratch OCI/Docker image compiler and registry pusher written in Bitmunk. |
| `bm_odm` | `0.1.0` | `database` | `["crypto", "env", "fs", "net", "secret.expose"]` | `bundled` | Typed document ODM with GCP Firestore REST v1, named DBs, Metadata ADC, exact `Decimal` sort keys, `defer` transactions, offline Memory TDD engine, and multi-DB-ready core. |
| `macos_ui` | `0.1.0` | `macos` | `["io"]` | `planned-binding` | Native macOS AppKit/SwiftUI bindings. |
| `android_sdk` | `0.1.0` | `android` | `["io", "fs", "net"]` | `planned-binding` | Android NDK/Jetpack activity, intent, and UI bindings. |
| `metal_gpu` | `0.1.0` | `gpu` | `["io"]` | `planned-binding` | Apple Metal compute and render pipeline bindings. |
| `sqlite_kit` | `0.1.0` | `database` | `["fs"]` | `planned-binding` | Embedded SQLite driver with `sql"..."` bindings. |

Both `bin/acorn` and the offline compiler `bin/bitmunk` resolve `path:` and `store:` dependencies automatically and enforce lockfile Merkle hashes + `allow_uses` capability ceilings before `check`, `test`, `build`, and `run` (pass `--unlocked` to `bitmunk` only if you explicitly want to bypass verification).

---

## 3. Quick-Start & Platform Binding Templates (11 Built-In)

Run `acorn templates` to list built-in starters, and `acorn new <dir> --template <id>` to scaffold one. The 4 **vibe-coding quick-start** templates (`tracker`, `crm`, `saas`, `game`) automatically import bundled `bm_web_kit` (`["crypto", "fs", "secret.expose"]`) and `bm_json` (`[]`) into the local store with real SHA-256 Merkle lockfiles, wire Bitmunk Typed RPC (`Json.schema<T>()` + `/rpc/schema.json` + `/rpc/client.js`), support `BM_DRY_RUN=1`, and ship with non-tautological inline tests.

| Template | Platform | AI Profile | Notes |
|---|---|---|---|
| `cli` | cross-platform | `none` | Default binary starter (`uses { io }`) with inline tests. |
| `lib` | cross-platform | `none` | Pure library package (`--lib`, zero capabilities). |
| `web` | server | `none` | HTTP server starter calling `http.serve("0.0.0.0", 8080, handle_request)` with raw `HTTP/1.1` responses. |
| `ai-agent` | ai | `cascade` | Typed `decide<Queue>(context, question)` triage agent with deterministic `with mock` tests. |
| `macos-ui` | macOS | `none` | Declarative AppKit/SwiftUI window & action reducer ready for the `macos_ui` binding package. |
| `android-app` | Android | `none` | Activity lifecycle, deep-link intent router & state starter ready for the `android_sdk` binding package. |
| `ffi-binding` | native | `none` | C / Objective-C / JNI platform binding library contract starter (`include/binding.h` + `src/lib.bm`). |
| **`tracker`** | web-app | `none` | **Vibe quick-start:** Habit & focus tracker with Typed RPC, WAL store, and `@verified` streak math (`bm_web_kit`, `bm_json`). |
| **`crm`** | web-app | `cascade` | **Vibe quick-start:** Kanban deal CRM with `Decimal` ARR, `Secret<Str>` sessions, Typed RPC, and AI triage (`bm_web_kit`, `bm_json`). |
| **`saas`** | web-app | `cascade` | **Vibe quick-start:** Dual-mode micro-SaaS MVP with `Email` waitlist, `Secret<Str>` API keys, and Typed RPC (`bm_web_kit`, `bm_json`). |
| **`game`** | game | `none` | **Vibe quick-start:** HTML5 Canvas arcade game with daily seed, `@verified` anti-cheat, and Typed RPC (`bm_web_kit`, `bm_json`). |

---

## 4. CLI Reference

`acorn` is compiled as a standalone Bitmunk package (`core/acorn/` -> `bin/acorn`) separate from the offline `bin/bitmunk` compiler (`core/compiler/src/`). Compiler subcommands delegate directly to `bin/bitmunk`, and external tools dispatch via `acorn-<cmd>`.

| Command | Description |
|---|---|
| `acorn templates [--json]` | List all 11 quick-start, vibe web-app, and platform binding templates. |
| `acorn new <dir> [-t/--template <id>] [--lib] [--json]` | Scaffold a new Bitmunk application, library, vibe app, or platform binding package. |
| `acorn init [dir] [-t/--template <id>] [--lib] [--json]` | Initialize an Acorn package in an existing directory without clobbering files. |
| `acorn add <name> [--path <dir>] [--store] [--version <v>] [--allow-uses <cap>...] [--project <dir>] [--json]` | Add or update a dependency in `acorn.bm`. When `--path` is omitted, bundled packages (`bm_json`, `bm_web_kit`, `bm_odm`, etc.) auto-resolve into `~/.acorn/store/v1/`; unknown non-bundled names return `E_REGISTRY_NOT_CONFIGURED`. `--allow-uses` accepts repeatable flags or comma-separated values. |
| `acorn install [path] [--json]` | Verify local store and lockfile entries for all declared dependencies. |
| `acorn lock [path] [--json]` | Recompute and write deterministic `acorn.lock.json`. |
| `acorn verify [path] [--json]` | Verify all dependency Merkle hashes (`E_LOCKFILE_MISMATCH`) and capability ceilings (`E_DEP_CAPABILITY_VIOLATION`). `--json` returns an object on success and a diagnostics array on error. |
| `acorn tree [path] [--json]` | Display the package dependency graph with Merkle digests and `allow_uses` permissions. |
| `acorn search [query] [--json]` | Search local store packages and built-in ecosystem catalog entries. |
| `acorn store [status\|path] [--json]` | Inspect the local content-addressable store location and Merkle integrity. |
| `acorn check [path] [--json] [--allow-untested] [--only <prefix>] [--allow-holes] [--no-cache] [--step-limit <N>] [--unlocked]` | Delegate to `bitmunk check` (verifies dependencies and runs all static compiler gates). |
| `acorn test [path] [--live-ai] [--json] [--allow-untested] [--unlocked]` | Delegate to `bitmunk test` (verifies dependencies and executes inline TDD tests). |
| `acorn build [path] [-o <out>] [--release] [--static] [--docker] [-t/--tag <ref>] [--oci-layout <dir>] [--load] [--push] [--insecure] [--port <p/tcp>] [--user <uid:gid>] [--allow-proc] [--ai-profile <p>] [--no-liveness] [--skip-tests] [--allow-untested] [--only <prefix>] [--allow-holes] [--no-cache] [--step-limit <N>] [--unlocked] [--emit-c/--emit-llvm/--emit-asm <file>] [--json]` | Delegate to `bitmunk build`. |
| `acorn run [path] [--release] [--ai-profile <p>] [--unlocked] [-- <args>...]` | Delegate to `bitmunk run`. |
| `acorn deadcode [path] [--json] [--reset]` | Delegate to `bitmunk deadcode`. |
| `acorn map [path] [--json]` | Delegate to `bitmunk map`. |

---

## 5. Bundled Typed Document ODM (`bm_odm` v0.1.0)

Add `bm_odm` to any Bitmunk service with:

```sh
acorn add bm_odm --allow-uses crypto,env,fs,net,secret.expose
```

Key capabilities and ergonomic primitives (see `examples/firestore_odm_service/`):
- **Zero-`proc` `FROM scratch` Cloud Run safety**: Uses pooled HTTP/2 (`h2` + `rustls` + `webpki-roots`) and native SWAR streaming Firestore JSON transcoding (`Json.fs_*`) with singleflight GCE/Cloud Run Metadata Server OAuth2 token caching — never invokes `gcloud` subprocesses.
- **Zero-network offline TDD (`odm_memory`) & zero-code GCP promotion (`odm_from_env`)**: Run mandatory inline `test` blocks against `odm_memory("my-db", "test_ns")` in `<5ms`, promote to `FIRESTORE_EMULATOR_HOST` in CI, and run against named GCP Firestore Enterprise/Starter-Tier databases (`FIRESTORE_DATABASE_ID` / `firebase-applet-config.json`) in production.
- **Monomorphized generic collections & envelopes**: `odm_col_typed<T>(name, ts_fields_csv, dec_fields_csv, indexes) -> OdmCol<T>`, `OdmDoc<T>`, `OdmPage<T>`, `odm_get_many_map<T>` (`:batchGet`), `odm_patch<T>` (`where`-validated field transforms), `odm_on_index` (composite-index-checked cursor pagination), and `defer { odm_tx_cleanup(tx); }` serializable transactions.
- **4 Multi-DB Portability Seams**: `OdmBackend` (`Memory` / `Emulator` / `GcpRest`), `OdmDialect` (`FirestoreStrict` / `MongoFlexible`), `"v1:..."` engine-neutral cursors, and `odm_portable_flat_collection_name`.
