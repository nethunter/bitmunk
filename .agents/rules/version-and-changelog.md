# Mandatory Version Bump & Changelog Update on Major Changes

Every time a major change is made in the project—such as adding a new language, compiler, or runtime feature; adding or substantially expanding a bundled Acorn package (`packages/bm_*`); introducing a breaking change; completing a major performance or architectural overhaul; or shipping a major tooling or app capability—you **MUST** bump the version number (following [Semantic Versioning](https://semver.org/spec/v2.0.0.html)) and update [`CHANGELOG.md`](../../CHANGELOG.md) (following [Keep a Changelog](https://keepachangelog.com/en/1.1.0/)) **in the same change before finalizing commits**.

## 1. Bumping the Bitmunk Toolchain / Monorepo Version (`X.Y.Z`)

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

## 2. Major Changes to an Individual Bundled Package (`packages/bm_*`)

- Bump `version` in `packages/<pkg>/acorn.bm` (and bump the root toolchain version as well if compiler, runtime, or monorepo-wide capabilities changed).
- Re-lock downstream consumers (`BITMUNK_HOME="$PWD" bin/acorn lock <consumer_dir>`) and verify with `BITMUNK_HOME="$PWD" bin/acorn verify <consumer_dir> --json`.
- Update version mentions in `README.md` and `skill/SKILL.md`.

## 3. Updating `CHANGELOG.md`

- Add or update the top dated release heading `## [X.Y.Z] - YYYY-MM-DD` (using the current date) right below the header preamble.
- Group notable entries under `### Added`, `### Changed`, `### Fixed`, `### Removed`, or `### Security`.
- `.github/workflows/release.yml` extracts the `## [X.Y.Z]` section directly from `CHANGELOG.md` into GitHub Release notes, so the heading version MUST match `core/compiler/acorn.bm` (`X.Y.Z` without a leading `v`).
