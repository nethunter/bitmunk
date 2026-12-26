# Bitmunk (`.bm`) 🐿️🌰

**Bitmunk** is a statically typed, **self-hosting**, native-compiled programming language engineered specifically for **LLMs to write and maintain reliably**, paired with **Acorn (`acorn`)**, its SHA-256 hash-locked, capability-sandboxed package manager.

Bitmunk's default compiler (`bin/bitmunk`) is written **in Bitmunk itself** (`core/compiler/`) and compiles `.bm` source to strict, UB-free C11 lowered through `clang -O2/-O3` (LLVM) into standalone native machine-code ELF/Mach-O binaries—eliminating common LLM coding failure modes at compile time while making **System-1 decision models (`decide<T>`)** and **System-2 generative models (`answer<T>`)** first-party typed citizens.

---

## Why Bitmunk?

Empirical studies of LLM-generated repositories reveal recurring structural defects: silent error swallowing, orphaned modules, God-files, copy-paste drift, unsanitized inputs, prompt injection, hallucinated comments, untested code, and Rust borrow-checker retry loops.

Bitmunk addresses these by construction:

- **Self-Hosted by Default** — The core compiler package (`core/compiler/`) *is* the complete offline Bitmunk compiler written in Bitmunk, bootstrapped to a byte-identical fixed point (`Stage 0 → 1 → 2 == 3`) and installed as `bin/bitmunk` linking only slim `libbitmunk_core.a`. The standalone Acorn package manager lives in `core/acorn/`, a frozen minimal Rust bootstrap seed lives in `core/stage0/`, and the modular C-ABI native runtime lives under `core/runtime/`.
- **Native Machine Code, Zero `'a` Lifetimes, Zero Rustisms** — Deterministic ARC + Copy-on-Write value semantics with checked 64-bit `Int` arithmetic and LLVM `-O2/-O3` optimization; strict read-only `let` vs `var`, `.Variant`/`Enum.Variant`, dot-only module/import paths, first-class `f"..."` strings, and `E_RUST_SYNTAX`/`E_NONCANONICAL_TYPE` diagnostics with `fix_hint`s.
- **10 Anti-Pitfall Compiler Gates** — Prose comments (`//`, `/* */`) are banned by grammar (`@intent` / `@desc` attributes and `requires`/`ensures` contracts replace them); hard file/function size budgets; acyclic DAG imports with orphan-file rejection; α-renaming AST clone detection; zero stubs; `must_use` return values; mandatory explicit `return` and multi-statement block `yield`; no silent `.Err(_)` swallowing.
- **Built-In Mandatory TDD** — Inline `test "..." with mock { ... }` blocks live alongside code, run automatically during builds, and are stripped from production binaries.
- **Three-Layer Dead-Code Monitoring** — Static dead code fails compilation, tests track `test_calls`, and compiled binaries emit 1-instruction `_Atomic uint64_t` call/branch counters into `.bitmunk/liveness.json` (flushed on exit and `SIGUSR1`) so `acorn deadcode` flags code that passed mocked tests but was never called at runtime.
- **First-Party `decide<T>` & `answer<T>` Operators** — Typed System-1 decisions (**Laya** `/v1/systemone`, **Gemini Decision 2** `/v1beta/decisions`, or confidence-threshold **Cascade**) and System-2 structured generation (**Qwen** local, **Gemini** cloud) with compile-time JSON Schema + `where`-clause validation. Programs that don't use AI link **zero** AI runtime code.
- **Colorless M:N Structured Concurrency** — No `async`/`await` coloring and no `Mutex` deadlocks; `par`, `par_map`, and `race` enforce mandatory `timeout(...)` and `limit:` bounds over a multi-threaded work-stealing runtime.
- **Acorn Package Manager** — Native Bitmunk manifests (`acorn.bm`), deterministic SHA-256 Merkle lockfiles (`acorn.lock.json`) preventing dependency tampering/slopsquatting, per-dependency capability ceilings (`allow_uses`), and external `acorn-<cmd>` plugin dispatch.

---

## Quick Example

```bm
module triage uses { ai.decide, ai.answer }
import types;

@intent("Classify ticket concurrently via decide<T> and draft reply via answer<T>")
pub fn triage_ticket(raw: Untrusted<Str>) -> Result<TriageOutcome, Str> {
    let ticket = Json.decode_validated<Ticket>(raw)?;
    let ctx = build_context(ticket);

    let batch = par {
        route_dec: decide<Queue>(ctx, "Which support queue owns this ticket?"),
        urg_dec: decide<Score<1, 5>>(ctx, "Rate ticket urgency from 1 (low) to 5 (critical)."),
        urgent_flag: decide<Bool>(ctx, "Does this ticket require immediate human escalation?"),
    } timeout(10s);

    let route = batch.route_dec?;
    let urg = batch.urg_dec?;
    let flag = batch.urgent_flag?;

    let min_conf = min_float(min_float(route.confidence, urg.confidence), flag.confidence);
    if route.route_review || min_conf < 0.70 || flag.value || ticket.amount >= 5000.00d {
        let audit = format_escalation_audit(ticket, route.value, urg.value, "escalated");
        return .Ok(TriageOutcome {
            ticket_id: ticket.id,
            queue: route.value,
            urgency: urg.value,
            is_urgent: flag.value,
            confidence: min_conf,
            escalated: true,
            review_reason: audit,
            reply_subject: "",
            reply_body: "",
        });
    }

    let draft = answer<DraftReply>(ctx, "Write a concise, polite support reply JSON.")?;
    return .Ok(TriageOutcome {
        ticket_id: ticket.id,
        queue: route.value,
        urgency: urg.value,
        is_urgent: flag.value,
        confidence: min_conf,
        escalated: false,
        review_reason: "",
        reply_subject: draft.subject,
        reply_body: draft.body,
    });
}
```

---

## Architecture (Self-Hosted Bitmunk Compiler)

```mermaid
flowchart TD
    SRC["Bitmunk Source (.bm + acorn.bm)"] --> LEX["core/compiler/src/lexer.bm: Lexer (No Prose Comments)"]
    LEX --> PARSE["core/compiler/src/parser_*.bm: LL(1) Parser & Recursive AST"]
    PARSE --> SEMA["core/compiler/src/sema*.bm: Budgets, Stubs, Tests & Capability Checks"]
    SEMA --> EMIT["core/compiler/src/emit_c*.bm: Strict UB-Free C11 + Atomic Liveness Counters"]
    EMIT --> CLANG["clang -O2/-O3 + libbitmunk_core.a (or libbitmunk_rt.a + optional libbitmunk_ai.a)"]
    CLANG --> BIN["Standalone Native Machine-Code Binary"]
    BIN --> LIVE[".bitmunk/liveness.json (atexit + SIGUSR1)"]
    LIVE --> DEAD["acorn deadcode --json"]
```

---

## Install (Prebuilt Binaries — No Rust Required)

Install the latest prebuilt `bitmunk` (self-hosted) and `acorn` binaries on macOS or Linux (requires `clang` to link compiled programs):

```bash
curl -fsSL https://github.com/nethunter/bitmunk/releases/latest/download/install.sh | sh
export PATH="$HOME/.bitmunk/bin:$PATH"
```

To pin a specific release or custom directory:

```bash
curl -fsSL https://github.com/nethunter/bitmunk/releases/latest/download/install.sh | \
  BITMUNK_VERSION=v0.2.1 BITMUNK_INSTALL_DIR="$HOME/.local/bitmunk" sh
```

### Manual Download

Download the tarball for your platform from [Releases](https://github.com/nethunter/bitmunk/releases), verify against `SHA256SUMS.txt`, extract, and add its `bin/` directory to `PATH`:

```bash
tar -xzf bitmunk-v0.2.1-x86_64-unknown-linux-gnu.tar.gz
export PATH="$PWD/bitmunk-v0.2.1-x86_64-unknown-linux-gnu/bin:$PATH"
```

Each release archive is self-contained:
- `bin/bitmunk` — Offline self-hosted Bitmunk compiler
- `bin/acorn` — Standalone Acorn package manager & plugin host (`acorn <cmd>` dispatches to `acorn-<cmd>`)
- `bin/bitmunk-core` — Standalone pure-Bitmunk proof certificate checker (`core/verifier/`)
- `bin/bitmunk-stage0` — Frozen minimal Stage-0 bootstrap seed (when packaged)
- `bin/bmdock` — Standalone `FROM scratch` OCI container builder
- `lib/libbitmunk_core.a` — Slim core + OS + crypto runtime (ARC, collections, JSON, Decimal, Uuid, gzip, fs/env/proc, liveness, SHA-256/HMAC/Argon2 — zero tokio/reqwest/HTTP/AI)
- `lib/libbitmunk_rt.a` — Full native runtime (adds M:N scheduler + HTTP client/server)
- `lib/libbitmunk_ai.a` — Optional AI operator runtime (linked only when `decide` or `answer` is used)
- `lib/musl/libbitmunk_*.a` — Static musl archives on Linux release tarballs (required for `--static`, `--docker`, and `bmdock build <dir>`)
- `include/bitmunk_{core,os,crypto,net,ai}.h` — Modular C11 runtime ABI headers

---

## Self-Hosted Compiler (`core/compiler/`), Standalone Acorn (`core/acorn/`) & Fixed-Point Bootstrap

The offline Bitmunk compiler lives in [`core/compiler/`](core/compiler/) and the standalone Acorn package manager lives in [`core/acorn/`](core/acorn/) (modular `.bm` files, zero prose comments, every file `< 500` lines, every function `< 100` lines, `ai_profile: "none"` linking zero AI symbols).

```bash
# Full bootstrap (default target): builds core/runtime/ + minimal core/stage0/, proves Stage 0 -> 1 -> 2 == 3,
# verifies zero AI/http/par/reqwest/tokio symbols in bin/bitmunk, bin/acorn, and bin/bitmunk-core,
# runs Stage-2 inline tests, and builds standalone bin/acorn and bin/bitmunk-core
make bootstrap

# Build bmdock and other standalone tools (plus musl static archives on Linux)
make runtime-musl tools

# After the initial bootstrap, rebuild bin/bitmunk, bin/acorn, and bin/bitmunk-core using Bitmunk itself (zero Rust/Cargo!)
make selfhost
```

`make bootstrap` (alias: `make`) runs [`scripts/bootstrap.sh`](scripts/bootstrap.sh), which verifies:
1. `stage2.c` and `stage3.c` are **byte-identical** (`diff -u` exits `0`).
2. `bitmunk-stage2`, `bin/acorn`, and `bin/bitmunk-core` contain **zero** `bm_ai_`, `bm_http_`, `bm_par_run`, `bm_race_run`, `reqwest`, or `tokio` symbols (linked against slim `libbitmunk_core.a`).
3. All inline self-hosted tests pass (`bin/bitmunk test core/compiler` and `bin/bitmunk test core/verifier`).

---

## Prerequisites & Building

- **Required**: **Clang / LLVM** (`clang`), `make`.
- **One-time bootstrap & runtime build only**: **Rust** (`rustc`/`cargo`) to compile `core/runtime/` (`libbitmunk_core.a`, `libbitmunk_rt.a`, `libbitmunk_ai.a`) and the frozen minimal bootstrap seed in `core/stage0/`.

Once bootstrapped, artifacts live in `bin/` and `lib/`:
- `bin/bitmunk` — **Offline self-hosted Bitmunk compiler** (built from `core/compiler/`, zero `net` capability)
- `bin/acorn` — **Standalone Acorn package manager & plugin host** (built from `core/acorn/` by `bin/bitmunk`)
- `bin/bitmunk-core` — **Standalone pure-Bitmunk proof certificate checker** (built from `core/verifier/`, dual-built by `stage0` and `bin/bitmunk`)
- `bin/bitmunk-stage0` — Frozen minimal Stage-0 bootstrap seed (from `core/stage0/`, used only to compile `core/compiler/` into Stage 1)
- `bin/bmdock` — Standalone `FROM scratch` OCI container builder (built with `make tools`; validates static ELF linkage so dynamic glibc binaries are rejected)
- `lib/libbitmunk_core.a` — Slim core + OS + crypto native runtime (zero tokio/reqwest/HTTP/AI)
- `lib/libbitmunk_rt.a` — Full native runtime (adds `bm-net`: M:N scheduler + HTTP client/server)
- `lib/libbitmunk_ai.a` — Optional AI operator runtime (linked only when `decide` or `answer` is used)
- `lib/musl/libbitmunk_*.a` — Static musl runtime archives (built via `make runtime-musl` on Linux; bundled in Linux release tarballs)

### Cutting a New GitHub Release

Push a version tag matching `v*` (or run the **Release** workflow manually via GitHub Actions):

```bash
git tag v0.2.1
git push origin v0.2.1
```

---

## Quickstart

```bash
export PATH="$PWD/bin:$PATH"

# Use the offline self-hosted Bitmunk compiler
bitmunk --version
bitmunk check core/compiler --json
bitmunk test core/compiler
bitmunk run path/to/hello.bm
bitmunk build path/to/app -o /tmp/app --emit-c /tmp/app.c

# Use standalone Acorn for templates, content-addressable store, and package workflows
acorn templates
acorn new hello_bm --template cli
acorn new my_tracker --template tracker
acorn new my_crm --template crm
acorn new my_saas --template saas
acorn new my_game --template game
acorn check hello_bm --json
acorn test hello_bm --json
acorn build hello_bm
./hello_bm/target/hello_bm
acorn deadcode hello_bm --json
acorn map hello_bm --json
acorn store status
acorn search macos
# Compile directly to a single-binary FROM scratch Docker/OCI image (powered by bmdock)
make runtime-musl tools
bitmunk build examples/web_primitives_poc --docker -t bitmunk/web_primitives_poc:v1 --load
docker run --rm --read-only bitmunk/web_primitives_poc:v1

# Daemonless push directly to an OCI registry (no Docker daemon required)
BMDOCK_TOKEN=... acorn build ./my_app --docker -t ghcr.io/myorg/my_app:v1 --push
```

> **Note**: `bin/bitmunk` (`core/compiler/`) is the offline self-hosted compiler (automatically enforcing `acorn.lock.json` Merkle hashes unless `--unlocked` is passed), and `bin/acorn` (`core/acorn/`) is a standalone Bitmunk package manager with a `pnpm`-style content-addressable store (`~/.acorn/store/v1/<sha256_merkle>`), bundled package auto-resolution (`acorn add bm_web_kit`), 11 quick-start/platform templates (including `tracker`, `crm`, `saas`, and `game`), and `acorn-<cmd>` plugin dispatch. `core/stage0/` is a frozen minimal bootstrap-only seed that never needs new language or CLI features.

---

## Running the Included Examples & Packages

| Project | Description | Try It |
|---|---|---|
| [`examples/ai_triage_engine`](examples/ai_triage_engine) | Multi-module support triage using `Untrusted<Str>`, `where`-validated `Decimal`/`Uuid` structs, parallel `par` `decide<Queue>` + `decide<Score<1, 5>>` + `decide<Bool>`, `answer<DraftReply>`, mocked TDD, live AI test, and runtime dead-code demo. | `acorn test examples/ai_triage_engine --json`<br>`acorn test examples/ai_triage_engine --live-ai --json` *(requires `GEMINI_API_KEY`)* |
| [`packages/bm_web_kit`](packages/bm_web_kit) | Reusable Acorn library v0.3.0 (`allow_uses: ["crypto", "fs", "secret.expose"]`) providing Bitmunk Typed RPC (`rpc`, paired with compile-time `Json.schema<T>()`), `Secret<Str>` credential auth (`auth`), durable WAL storage (`store`), dual-mode UI components (`components`), arcade game helpers (`game`), `sql"..."`/`html"..."` escaping, and SHA-256/HMAC helpers. | `acorn test packages/bm_web_kit --json` |
| [`packages/bm_base64`](packages/bm_base64) | Zero-capability pure-Bitmunk RFC 4648 standard/URL-safe Base64 and RFC 2397 data-URI codec (`codec`, `data_uri`) with `@verified` sextet range bounds. | `acorn test packages/bm_base64 --json` |
| [`packages/bm_nb3`](packages/bm_nb3) | Domain-agnostic first-party Gemini API Nano Banana 3 client (`types`, `svg`, `client`; `allow_uses: ["net", "env", "secret.expose"]`) supporting cutouts/renders, `SVG_LAYERING` + XSS sanitizer, multi-layer RGBA decomposition, and `UPSCALE`. | `acorn test packages/bm_nb3 --json` |
| [`examples/web_primitives_poc`](examples/web_primitives_poc) | Multi-package Acorn app consuming `packages/bm_web_kit` via hash-locked `acorn.lock.json`, demonstrating all 8 generic Laravel-enabling primitives (`TypeInfo`, `sql"..."`, `html"..."`, `Secret<T>`, `uses` DI, `defer`, `Decimal`, `par_map`). | `acorn verify examples/web_primitives_poc --json`<br>`acorn run examples/web_primitives_poc` |
| [`examples/verified_triage_core`](examples/verified_triage_core) | Formally `@verified` pure decision core with `@spec` helpers, `requires`/`ensures`, loop invariants, `.bmcert` v1 certificate generation, and `bitmunk-core` independent verification. | `bitmunk report examples/verified_triage_core --no-cache --json`<br>`bitmunk test examples/verified_triage_core --json` |

---

## Repository Layout (4-Layer Monorepo)

```text
bitmunk/
├── core/                       # Language Core & Toolchain
│   ├── compiler/               # Offline self-hosted Bitmunk compiler (acorn.bm + src/*.bm)
│   ├── acorn/                  # Standalone Acorn package manager, store, templates & plugin host
│   ├── verifier/               # Standalone pure-Bitmunk .bmcert v1 proof checker (bin/bitmunk-core)
│   ├── include/                # Modular C11 ABI headers (bitmunk_{core,os,crypto,net,ai}.h)
│   ├── runtime/                # Modular static runtime workspace
│   │   ├── bm-core/            # ARC, strings, bytes, gzip, Decimal, Uuid, CoW collections, JSON
│   │   ├── bm-os/              # io, fs, env, cli args, proc, liveness telemetry
│   │   ├── bm-crypto/          # SHA-256, HMAC-SHA256, Argon2id
│   │   ├── bm-net/             # Tokio M:N scheduler, BmChannel, HTTP client/server
│   │   ├── core-static/        # Slim libbitmunk_core.a (bm-core + bm-os + bm-crypto; zero net/tokio/AI)
│   │   ├── rt-static/          # Full libbitmunk_rt.a (bm-core + bm-os + bm-crypto + bm-net)
│   │   └── ai/                 # Optional libbitmunk_ai.a (Laya, Gemini Decision 2, Cascade, Qwen, Gemini)
│   └── stage0/                 # Frozen minimal Stage-0 bootstrap-only seed compiler (Rust)
├── packages/                   # Reusable ecosystem .bm libraries
│   ├── bm_json/                # Pure Bitmunk JSON encoding, escaping, and decoding helpers
│   ├── bm_web_kit/             # v0.3.0: Typed RPC, Secret<Str> auth, WAL store, UI components, game, SQL/HTML escaping
│   ├── bm_base64/              # Pure Bitmunk RFC 4648 Base64 & RFC 2397 data-URI codec (@verified sextet bounds)
│   └── bm_nb3/                 # First-party Gemini API Nano Banana 3 client (cutouts, SVG_LAYERING, decomp, UPSCALE)
├── tools/                      # Standalone Bitmunk tools
│   └── bmdock/                 # Standalone FROM scratch Docker/OCI container builder (bin/bmdock)
├── apps/                       # First-party applications built with Bitmunk
│   ├── website/                # Native Bitmunk HTTP server powering bitmunk.ai
│   └── registry/               # Native Bitmunk Acorn package registry (Firestore + Firebase CDN)
├── examples/                   # ai_triage_engine, web_primitives_poc, verified_triage_core
├── scripts/                    # bootstrap.sh, package-release.sh, install.sh
├── Makefile                    # Entrypoints: bootstrap (default), selfhost, runtime-musl, tools, test
├── skill/SKILL.md              # Agent skill for writing and maintaining Bitmunk code
└── docs/                       # Full language, stdlib, AI, Acorn, verification, and compiler documentation
```

---

## Documentation

- [**The Bitmunk Manifesto**](MANIFESTO.md) — The philosophy, core values, and decision compass behind Bitmunk for humans and AI agents.
- [**Standard Library Reference**](docs/stdlib-reference.md) — Complete callable signatures, return/error types, `http.serve`/`http.request` contracts, `Interp` auto-escaping, and unexposed API table.
- [**Language Reference**](docs/language-reference.md) — Grammar, escapes, keywords, 7-pillar data types, `let`/`var`, `where` refinements, `defer`, generics, dot-syntax enums, `@verified`/`@spec`, M:N concurrency, and web primitives.
- [**AI Operators (`decide` & `answer`)**](docs/ai-operators.md) — Laya, Gemini Decision 2, Cascade, Qwen, Gemini drivers, mocking, profile precedence, and runtime configuration.
- [**Anti-Pitfall Gates, TDD & Dead-Code Telemetry**](docs/anti-pitfall-gates.md) — Complete compiler diagnostic catalog, exact JSON schemas, `.bitmunk/liveness.json`, and `bitmunk map`.
- [**Acorn Package Manager**](docs/acorn-package-manager.md) — `acorn.bm` manifest specification, `acorn.lock.json` Merkle verification, capability sandboxing, and CLI reference.
- [**Verification Threat Model & TCB**](docs/THREAT_MODEL.md) — What `@verified` and `bitmunk-core` guarantee, LIA solver limits, `--emit-cert` audit workflow, and mutation testing.
- [**Compiler Architecture & Self-Hosting**](docs/architecture-and-selfhosting.md) — Self-hosted `core/compiler/` (incl. MIR/VC modules), standalone `core/acorn/`, `core/verifier/`, modular C11 ABI & `core/runtime/`, frozen `core/stage0/` seed, and the Stage 0 → 1 → 2 == 3 bootstrap.
- [**LLM Agent Skill (`skill/SKILL.md`)**](skill/SKILL.md) — Compact prompt/skill reference designed for coding agents.
