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
            allow_uses: ["crypto"],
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
    "version": "0.1.0",
    "path": "../bm_web_kit",
    "sha256_merkle": "1a03808e0042d9debbd47b84c60cf7eeff315d470530c0ab4847fef502c75eb4",
    "allowed_uses": [
      "crypto"
    ]
  }
}
```

> **Field name difference:** `acorn.bm` manifests declare **`allow_uses: [...]`**, while generated `acorn.lock.json` lockfiles record **`allowed_uses: [...]`**.

When you add a dependency with `acorn add <name> --path <dir> --store`, Acorn imports the package tree into the `pnpm`-style content-addressable store at `~/.acorn/store/v1/<sha256_merkle>/` (override with `ACORN_STORE_DIR`) and records `"path": "store:<sha256_merkle>"` in `acorn.lock.json`.

Both `bin/acorn` and the offline compiler `bin/bitmunk` resolve `path:` and `store:` dependencies automatically and enforce lockfile Merkle hashes + `allow_uses` capability ceilings before `check`, `test`, `build`, and `run` (pass `--unlocked` to `bitmunk` only if you explicitly want to bypass verification).

---

## 3. Quick-Start & Platform Binding Templates

Run `acorn templates` to list built-in starters, and `acorn new <dir> --template <id>` to scaffold one:

| Template | Platform | Notes |
|---|---|---|
| `cli` | cross-platform | Default binary starter (`uses { io }`) with inline tests. |
| `lib` | cross-platform | Pure library package (`--lib`, zero capabilities). |
| `web` | server | HTTP server starter calling `http.serve("0.0.0.0", 8080, handle_request)` with raw `HTTP/1.1` responses. |
| `ai-agent` | ai | Typed `decide<Queue>(context, question)` triage agent with deterministic `with mock` tests (`ai_profile: "cascade"`). |
| `macos-ui` | macOS | Declarative AppKit/SwiftUI window & action reducer ready for the `macos_ui` binding package. |
| `android-app` | Android | Activity lifecycle, deep-link intent router & state starter ready for the `android_sdk` binding package. |
| `ffi-binding` | native | C / Objective-C / JNI platform binding library contract starter (`include/binding.h` + `src/lib.bm`). |

---

## 4. CLI Reference

`acorn` is compiled as a standalone Bitmunk package (`core/acorn/` -> `bin/acorn`) separate from the offline `bin/bitmunk` compiler (`core/compiler/src/`). Compiler subcommands delegate directly to `bin/bitmunk`, and external tools dispatch via `acorn-<cmd>`.

| Command | Description |
|---|---|
| `acorn templates [--json]` | List available quick-start and platform binding templates. |
| `acorn new <dir> [-t/--template <id>] [--lib] [--json]` | Scaffold a new Bitmunk application, library, or platform binding package. |
| `acorn init [dir] [-t/--template <id>] [--lib] [--json]` | Initialize an Acorn package in an existing directory without clobbering files. |
| `acorn add <name> --path <dir> [--store] [--version <v>] [--allow-uses <cap>...] [--project <dir>] [--json]` | Add or update a dependency in `acorn.bm` (remote registry returns `E_REGISTRY_NOT_CONFIGURED`), optionally import it into `~/.acorn/store/v1/`, and pin its SHA-256 Merkle hash. `--allow-uses` accepts repeatable flags or comma-separated values. |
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
