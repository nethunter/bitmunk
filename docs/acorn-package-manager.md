# Acorn Package Manager (`acorn`)

**Acorn** is Bitmunk's package manager (analogous to Rust's `cargo`), engineered to eliminate two major LLM supply-chain hazards:
1. **Slopsquatting & silent tampering** — Every dependency's entire `.bm` source tree is hashed into a deterministic SHA-256 Merkle digest pinned in `acorn.lock.json`.
2. **Unbounded dependency privileges** — Every dependency declares an explicit `allow_uses: [...]` capability ceiling enforced statically by Bitmunk's semantic checker (`E_DEP_CAPABILITY_VIOLATION`).

---

## 1. Native Manifest (`acorn.bm`)

Acorn uses a **canonical Bitmunk struct literal** (`acorn.bm`) rather than indentation-sensitive YAML or section-bleed-prone TOML. Both the self-hosted Bitmunk compiler and the Stage-0 bootstrap compiler parse `acorn.bm` with Bitmunk's own parser (`acorn.json` is also accepted as a fallback).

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

## 2. Deterministic Merkle Lockfile (`acorn.lock.json`)

Running `acorn lock` computes a sorted SHA-256 Merkle hash over every `.bm` file in each dependency and writes canonical JSON:

```json
{
  "dependencies": {
    "bm_web_kit": {
      "path": "../bm_web_kit",
      "sha256_merkle": "1a03808e0042d9debbd47b84c60cf7eeff315d470530c0ab4847fef502c75eb4",
      "allowed_uses": [
        "crypto"
      ]
    }
  }
}
```

Whenever a dependency is present, `acorn check`, `acorn test`, `acorn build`, and `acorn run` automatically execute `acorn verify` first—failing immediately with `E_LOCKFILE_MISMATCH` if any dependency file changed without re-locking.

---

## 3. CLI Reference

| Command | Description |
|---|---|
| `acorn new <dir> [--lib] [--json]` | Scaffold a new Bitmunk application or library package (`acorn.bm`, `acorn.lock.json`, `src/main.bm` or `src/lib.bm`). |
| `acorn init [dir] [--lib] [--json]` | Initialize an Acorn package in an existing directory. |
| `acorn add <name> --path <dir> [--allow-uses <cap>...] [--project <dir>] [--json]` | Add or update a dependency in `acorn.bm` and pin its SHA-256 Merkle hash in `acorn.lock.json`. |
| `acorn lock [path] [--json]` | Recompute and write deterministic `acorn.lock.json`. |
| `acorn verify [path] [--json]` | Verify all dependency Merkle hashes (`E_LOCKFILE_MISMATCH`) and capability ceilings (`E_DEP_CAPABILITY_VIOLATION`). |
| `acorn tree [path] [--json]` | Display the package dependency graph with Merkle digests and `allow_uses` permissions. |
| `acorn check [path] [--json] [--allow-untested]` | Verify dependencies and run all static compiler gates. |
| `acorn test [path] [--live-ai] [--json] [--allow-untested]` | Verify dependencies and execute inline TDD tests. |
| `acorn build [path] [-o <out>] [--release] [--ai-profile <p>] [--no-liveness] [--skip-tests] [--emit-c/--emit-llvm/--emit-asm <file>] [--json]` | Verify dependencies, run TDD tests, emit C11, and compile a native binary. |
| `acorn run [path] [--release] [--ai-profile <p>] [-- <args>...]` | Verify, build, and execute the native binary forwarding trailing arguments. |
| `acorn deadcode [path] [--json] [--reset]` | Inspect `.bitmunk/liveness.json` for uncalled runtime functions and branches. |
| `acorn map [path] [--json]` | Emit the Merkle-hashed symbol and reverse-caller impact graph. |
