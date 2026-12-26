# AGENTS.md — Bitmunk Monorepo Instructions

This file defines mandatory conventions, workflows, and release rules for coding agents working in `bitmunk-ai/bitmunk`.

## 1. Repository Overview (4-Layer Monorepo)

- **`core/`** — Language core and toolchain:
  - `core/compiler/` — Offline self-hosted Bitmunk compiler (`bin/bitmunk`, zero `net` capability).
  - `core/acorn/` — Standalone Acorn package manager, content-addressable store, templates, and plugin host (`bin/acorn`).
  - `core/verifier/` — Standalone pure-Bitmunk `.bmcert` v1 proof certificate checker (`bin/bitmunk-core`).
  - `core/runtime/` — Modular static Rust runtime archives (`libbitmunk_core.a`, `libbitmunk_rt.a`, `libbitmunk_ai.a`).
  - `core/include/` — Modular C11 ABI headers (`bitmunk_{core,os,crypto,net,ai}.h`).
  - `core/stage0/` — Frozen minimal bootstrap-only Rust seed compiler (`bin/bitmunk-stage0`). **Never add new language or CLI features to `core/stage0/`.**
- **`packages/`** — Bundled Acorn packages: `bm_json`, `bm_web_kit`, `bm_base64`, `bm_nb3`, `bm_odm`.
- **`tools/`** — Standalone tools: `bmdock` (daemonless `FROM scratch` static musl OCI container compiler).
- **`apps/`** — Production Bitmunk web apps: `apps/website/` (`bitmunk.ai`) and `apps/registry/` (`acorns.bitmunk.ai`).
- **`examples/`** — Runnable reference apps and verification examples.
- **`skill/SKILL.md`** — Canonical Bitmunk language reference, anti-pitfall rules, stdlib summary, and agent onboarding guide.

## 2. Mandatory Rule: Version Bump & Changelog Update on Every Major Change

Every time you make a major change in the project—such as adding a new language, compiler, or runtime feature; adding or substantially expanding a bundled Acorn package (`packages/bm_*`); introducing a breaking change; completing a major performance or architectural overhaul; or shipping a major tooling or app capability—you **MUST** bump the version number (following [Semantic Versioning](https://semver.org/spec/v2.0.0.html)) and update [`CHANGELOG.md`](CHANGELOG.md) (following [Keep a Changelog](https://keepachangelog.com/en/1.1.0/)) **in the same change before finalizing commits**.

### Bumping the Bitmunk Toolchain / Monorepo Version (`X.Y.Z`)

Update all synchronized toolchain version surfaces together:

- **Package manifests (`acorn.bm`)**:
  - `core/compiler/acorn.bm` *(authoritative version read by `.github/workflows/release.yml` when resolving `v<version>`)*
  - `core/acorn/acorn.bm`
  - `core/verifier/acorn.bm`
  - `tools/bmdock/acorn.bm`
  - `apps/website/acorn.bm` and `apps/registry/acorn.bm` (plus affected `examples/*/acorn.bm` when re-locking)
- **CLI `--version` / usage banners & HTTP runtime headers**:
  - `core/compiler/src/driver.bm` (`bitmunk <X.Y.Z> (self-hosted)` in `drv_usage` and `drv_main`)
  - `core/acorn/src/main.bm` (`acorn <X.Y.Z> (standalone Bitmunk package manager)` in `acorn_usage` and `acorn_main`)
  - `core/verifier/src/main.bm` (`bitmunk-core <X.Y.Z>` in usage and `version` command)
  - `tools/bmdock/src/main.bm` (`bmdock <X.Y.Z>`)
  - `packages/bm_web_kit/src/http.bm` (`X-Powered-By: Bitmunk/<X.Y.Z>` and its unit test assertion)
  - `apps/website/src/router.bm` and `apps/registry/src/router.bm` (`"engine": "Bitmunk <X.Y.Z>"`)
- **Docs & installer examples**:
  - Update pinned version examples in `README.md`, `skill/SKILL.md`, `docs/stdlib-reference.md`, `docs/language-reference.md`, `scripts/install.sh`, `.github/workflows/release.yml`, and `apps/website/src/page_sections.bm`.

Leave `core/stage0/Cargo.toml` and `core/runtime/Cargo.toml` at their internal `0.1.0` crate version unless explicitly versioning the Rust crates.

### Major Changes to an Individual Bundled Package (`packages/bm_*`)

- Bump `version` in `packages/<pkg>/acorn.bm` (and bump the root toolchain version as well if compiler, runtime, or monorepo-wide capabilities changed).
- Re-lock downstream consumers (`BITMUNK_HOME="$PWD" bin/acorn lock <consumer_dir>`) and verify with `BITMUNK_HOME="$PWD" bin/acorn verify <consumer_dir> --json`.
- Update version mentions in `README.md` and `skill/SKILL.md`.

### Updating `CHANGELOG.md`

- Add or update the top dated release heading `## [X.Y.Z] - YYYY-MM-DD` (using the current date) right below the header preamble.
- Group notable entries under `### Added`, `### Changed`, `### Fixed`, `### Removed`, or `### Security`.
- `.github/workflows/release.yml` extracts the `## [X.Y.Z]` section directly from `CHANGELOG.md` into GitHub Release notes, so the heading version MUST match `core/compiler/acorn.bm` (`X.Y.Z` without a leading `v`).

## 3. Build, Self-Host & Verification Workflow

- `make bootstrap` — Full Stage `0 -> 1 -> 2 == 3` byte-identical fixed-point bootstrap, zero-AI/HTTP/tokio symbol hygiene checks, inline tests, and standalone `bin/acorn` + `bin/bitmunk-core` builds.
- `make selfhost` — Zero-Rust rebuild of `bin/bitmunk`, `bin/acorn`, and `bin/bitmunk-core` using Bitmunk itself.
- `make runtime-musl tools` — Build Linux static musl runtime archives (`lib/musl/*.a`) and standalone `bin/bmdock`.
- `make test` — Run all core, package, tool, app, and example test/verify suites.

Fast inner-loop commands:

```bash
BITMUNK_HOME="$PWD" bin/bitmunk check <path> --json
BITMUNK_HOME="$PWD" bin/bitmunk test <path> --json
BITMUNK_HOME="$PWD" bin/bitmunk report <path> --no-cache --json
BITMUNK_HOME="$PWD" bin/acorn verify <path> --json
```

## 4. Mandatory Language, Security & Deployment Standards

- **Language & Anti-Pitfall Gates** (`skill/SKILL.md`):
  - Zero prose comments: `//` and `/* ... */` are lex errors (`E_PROSE_COMMENT_BANNED`) in `.bm` and `acorn.bm`. Use `@intent("...")` and `@desc("...")` attributes instead.
  - Strict `let` (read-only) vs `var` (mutable); explicit `return` on all non-`Unit` paths and explicit `yield` in multi-statement value blocks.
  - Mandatory non-tautological inline `test "..." { ... }` blocks for every non-`main` function.
  - Always pass explicit type arguments `Map.new<Str, V>()` (never bare `Map.new()`).
  - Never weaken `ensures`, strengthen `requires`, delete `where`, or drop `@verified` just to make a check pass.
- **`Secret<Str>` Hygiene & Bitmunk Typed RPC** ([`.agents/rules/bitmunk-typed-rpc-and-secrets.md`](.agents/rules/bitmunk-typed-rpc-and-secrets.md)):
  - Type all API keys, bearer tokens, session cookies, webhook secrets, and signing keys as `Secret<Str>` via `bm_web_kit.auth`; unwrap strictly inside `Secret.expose` under `uses { secret.expose }`.
  - Prefer Bitmunk Typed RPC (`POST /rpc/<proc>`, `Json.schema<T>()`, `GET /rpc/schema.json`, `GET /rpc/client.js`) over ad-hoc REST or GraphQL.
- **Container Packaging (`bmdock`)** ([`.agents/rules/bmdock-deploy.md`](.agents/rules/bmdock-deploy.md)):
  - Package and deploy Bitmunk services as minimal daemonless `FROM scratch` static musl OCI images via `bmdock` / `bitmunk build <path> --release --static --docker -t <ref>`.
  - Use `--no-build --base-image=osonly24 --run-upload` **only** when deploying to a GCP Starter Tier project that blocks custom images / Artifact Registry.
