# Bitmunk (`.bm`) 🐿️🌰

**Bitmunk** is a statically typed, **self-hosting**, native-compiled programming language engineered specifically for **LLMs to write and maintain reliably**, paired with **Acorn (`acorn`)**, its SHA-256 hash-locked, capability-sandboxed package manager.

Bitmunk's default compiler (`bin/bitmunk`) is written **in Bitmunk itself** (`acorn.bm` + `src/*.bm`) and compiles `.bm` source to strict, UB-free C11 lowered through `clang -O2/-O3` (LLVM) into standalone native machine-code ELF/Mach-O binaries—eliminating common LLM coding failure modes at compile time while making **System-1 decision models (`decide<T>`)** and **System-2 generative models (`answer<T>`)** first-party typed citizens.

---

## Why Bitmunk?

Empirical studies of LLM-generated repositories reveal recurring structural defects: silent error swallowing, orphaned modules, God-files, copy-paste drift, unsanitized inputs, prompt injection, hallucinated comments, untested code, and Rust borrow-checker retry loops.

Bitmunk addresses these by construction:

- **Self-Hosted by Default** — The root repository package (`acorn.bm`, `src/`) *is* the complete Bitmunk compiler and Acorn package manager written in Bitmunk, bootstrapped to a byte-identical fixed point (`Stage 0 → 1 → 2 == 3`) and installed as `bin/bitmunk` + multi-call symlink `bin/acorn`. A frozen minimal Rust bootstrap seed lives separately under `stage0/`, and the C-ABI native runtime lives under `runtime/`.
- **Native Machine Code, Zero `'a` Lifetimes, Zero Rustisms** — Deterministic ARC + Copy-on-Write value semantics with checked 64-bit `Int` arithmetic and LLVM `-O2/-O3` optimization; strict read-only `let` vs `var`, `.Variant`/`Enum.Variant`, dot-only module/import paths, first-class `f"..."` strings, and `E_RUST_SYNTAX`/`E_NONCANONICAL_TYPE` diagnostics with `fix_hint`s.
- **10 Anti-Pitfall Compiler Gates** — Prose comments (`//`, `/* */`) are banned by grammar (`@intent` / `@desc` attributes and `requires`/`ensures` contracts replace them); hard file/function size budgets; acyclic DAG imports with orphan-file rejection; α-renaming AST clone detection; zero stubs; `must_use` return values; mandatory explicit `return` and multi-statement block `yield`; no silent `.Err(_)` swallowing.
- **Built-In Mandatory TDD** — Inline `test "..." with mock { ... }` blocks live alongside code, run automatically during builds, and are stripped from production binaries.
- **Three-Layer Dead-Code Monitoring** — Static dead code fails compilation, tests track `test_calls`, and compiled binaries emit 1-instruction `_Atomic uint64_t` call/branch counters into `.bitmunk/liveness.json` (flushed on exit and `SIGUSR1`) so `acorn deadcode` flags code that passed mocked tests but was never called at runtime.
- **First-Party `decide<T>` & `answer<T>` Operators** — Typed System-1 decisions (**Laya** `/v1/systemone`, **Gemini Decision 2** `/v1beta/decisions`, or confidence-threshold **Cascade**) and System-2 structured generation (**Qwen** local, **Gemini** cloud) with compile-time JSON Schema + `where`-clause validation. Programs that don't use AI link **zero** AI runtime code.
- **Colorless M:N Structured Concurrency** — No `async`/`await` coloring and no `Mutex` deadlocks; `par`, `par_map`, and `race` enforce mandatory `timeout(...)` and `limit:` bounds over a multi-threaded work-stealing runtime.
- **Acorn Package Manager** — Native Bitmunk manifests (`acorn.bm`), deterministic SHA-256 Merkle lockfiles (`acorn.lock.json`) preventing dependency tampering/slopsquatting, and per-dependency capability ceilings (`allow_uses`).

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
    SRC["Bitmunk Source (.bm + acorn.bm)"] --> LEX["src/lexer.bm: Lexer (No Prose Comments)"]
    LEX --> PARSE["src/parser_*.bm: LL(1) Parser & Recursive AST"]
    PARSE --> SEMA["src/sema.bm: Budgets, Stubs, Tests & AI Capability Checks"]
    SEMA --> EMIT["src/emit_c*.bm: Strict UB-Free C11 + Atomic Liveness Counters"]
    EMIT --> CLANG["clang -O2/-O3 + libbitmunk_rt.a (+ libbitmunk_ai.a iff uses_ai)"]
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
BITMUNK_VERSION=v0.1.0 BITMUNK_INSTALL_DIR="$HOME/.local/bitmunk" \
  curl -fsSL https://github.com/nethunter/bitmunk/releases/latest/download/install.sh | sh
```

### Manual Download

Download the tarball for your platform from [Releases](https://github.com/nethunter/bitmunk/releases), verify against `SHA256SUMS.txt`, extract, and add its `bin/` directory to `PATH`:

```bash
tar -xzf bitmunk-v0.1.0-x86_64-unknown-linux-gnu.tar.gz
export PATH="$PWD/bitmunk-v0.1.0-x86_64-unknown-linux-gnu/bin:$PATH"
```

Each release archive is self-contained:
- `bin/bitmunk` — Unified self-hosted Bitmunk compiler
- `bin/acorn` — Self-hosted multi-call Acorn package manager (`-> bitmunk`)
- `lib/libbitmunk_rt.a` — Core native runtime (ARC, collections, M:N scheduler, HTTP, crypto, liveness)
- `lib/libbitmunk_ai.a` — Optional AI operator runtime (linked only when `decide` or `answer` is used)
- `include/bitmunk_rt.h`, `include/bitmunk_ai.h` — C11 runtime ABI headers

---

## Self-Hosted Compiler & Acorn CLI (`src/`) & Fixed-Point Bootstrap

The complete Bitmunk compiler and Acorn package manager live directly at the repository root in [`acorn.bm`](acorn.bm) and [`src/`](src/) (modular `.bm` files, zero prose comments, every file `< 500` lines, every function `< 100` lines, `ai_profile: "none"` linking zero AI symbols).

```bash
# Full bootstrap: builds runtime/ + minimal stage0/, proves Stage 0 -> 1 -> 2 == 3,
# runs Stage-2 inline tests, and installs bin/bitmunk + bin/acorn (-> bitmunk)
make

# After the initial bootstrap, rebuild both bin/bitmunk and bin/acorn using Bitmunk itself (zero Rust/Cargo!)
make selfhost
```

`make` runs [`scripts/bootstrap.sh`](scripts/bootstrap.sh), which verifies:
1. `stage2.c` and `stage3.c` are **byte-identical** (`diff -u` exits `0`).
2. `bitmunk-stage2` contains **zero** `bm_ai_*` symbols (`nm | grep -c bm_ai_` is `0`).
3. All inline self-hosted tests pass (`bin/bitmunk test .`).

---

## Prerequisites & Building

- **Required**: **Clang / LLVM** (`clang`), `make`.
- **One-time bootstrap & runtime build only**: **Rust** (`rustc`/`cargo`) to compile `runtime/` (`libbitmunk_rt.a`, `libbitmunk_ai.a`) and the frozen minimal bootstrap seed in `stage0/`.

Once bootstrapped, artifacts live in `bin/` and `lib/`:
- `bin/bitmunk` — **Offline self-hosted Bitmunk compiler** (built from `src/`, zero `net` capability)
- `bin/acorn` — **Standalone Acorn package manager** (built from `acorn/` by `bin/bitmunk`)
- `bin/bitmunk-stage0` — Frozen minimal Stage-0 bootstrap seed (from `stage0/`, used only to compile `src/` into Stage 1)
- `lib/libbitmunk_rt.a` — Core native runtime (ARC, collections, M:N scheduler, HTTP, crypto, liveness)
- `lib/libbitmunk_ai.a` — Optional AI operator runtime (linked only when `decide` or `answer` is used)

### Cutting a New GitHub Release

Push a version tag matching `v*` (or run the **Release** workflow manually via GitHub Actions):

```bash
git tag v0.1.0
git push origin v0.1.0
```

---

## Quickstart

```bash
export PATH="$PWD/bin:$PATH"

# Use the offline self-hosted Bitmunk compiler
bitmunk --version
bitmunk check . --json
bitmunk test .
bitmunk run path/to/hello.bm
bitmunk build path/to/app -o /tmp/app --emit-c /tmp/app.c

# Use standalone Acorn for templates, content-addressable store, and package workflows
acorn templates
acorn new hello_bm --template cli
acorn new my_mac_app --template macos-ui
acorn new my_android_app --template android-app
acorn check hello_bm --json
acorn test hello_bm --json
acorn build hello_bm
./hello_bm/target/hello_bm
acorn deadcode hello_bm --json
acorn map hello_bm --json
acorn store status
acorn search macos
# Compile directly to a single-binary FROM scratch Docker/OCI image (powered by bmdock)
make runtime-musl
bitmunk build examples/web_primitives_poc --docker -t bitmunk/web_primitives_poc:v1 --load
docker run --rm --read-only bitmunk/web_primitives_poc:v1

# Daemonless push directly to an OCI registry (no Docker daemon required)
BMDOCK_TOKEN=... acorn build ./my_app --docker -t ghcr.io/myorg/my_app:v1 --push
```

> **Note**: `bin/bitmunk` (`src/`) is the offline self-hosted compiler (automatically enforcing `acorn.lock.json` Merkle hashes unless `--unlocked` is passed), and `bin/acorn` (`acorn/`) is a standalone Bitmunk package manager with a `pnpm`-style content-addressable store (`~/.acorn/store/v1/<sha256_merkle>`) and quick-start/platform binding templates. `stage0/` is a frozen minimal bootstrap-only seed that never needs new language or CLI features.

---

## Running the Included Examples

| Example | Description | Try It |
|---|---|---|
| [`examples/ai_triage_engine`](examples/ai_triage_engine) | Multi-module support triage using `Untrusted<Str>`, `where`-validated `Decimal`/`Uuid` structs, parallel `par` `decide<Queue>` + `decide<Score<1, 5>>` + `decide<Bool>`, `answer<DraftReply>`, mocked TDD, live AI test, and runtime dead-code demo. | `acorn test examples/ai_triage_engine --json`<br>`acorn test examples/ai_triage_engine --live-ai --json` *(requires `GEMINI_API_KEY`)* |
| [`examples/bm_web_kit`](examples/bm_web_kit) | Reusable Acorn library (`allow_uses: ["crypto"]`) providing `sql"..."` parameterized queries, `html"..."` XSS escaping, `Secret<Str>` redaction, and SHA-256/HMAC helpers. | `acorn test examples/bm_web_kit --json` |
| [`examples/web_primitives_poc`](examples/web_primitives_poc) | Multi-package Acorn app consuming `bm_web_kit` via hash-locked `acorn.lock.json`, demonstrating all 8 generic Laravel-enabling primitives (`TypeInfo`, `sql"..."`, `html"..."`, `Secret<T>`, `uses` DI, `defer`, `Decimal`, `par_map`). | `acorn verify examples/web_primitives_poc --json`<br>`acorn run examples/web_primitives_poc` |

---

## Repository Layout

```text
bitmunk/
├── acorn.bm                    # Root Bitmunk compiler package manifest
├── acorn.lock.json             # Deterministic lockfile for the root package
├── src/                        # Offline self-hosted Bitmunk compiler (.bm modules)
├── acorn/                      # Standalone Acorn package manager, store & templates (.bm package)
├── bmdock/                     # Native scratch Docker/OCI container compiler written in Bitmunk (.bm)
├── examples/                   # ai_triage_engine, bm_web_kit, web_primitives_poc
├── website/                    # Native Bitmunk HTTP server powering bitmunk.ai
├── include/
│   ├── bitmunk_rt.h            # Canonical C11 core runtime ABI
│   └── bitmunk_ai.h            # Optional C11 AI operator ABI
├── runtime/                    # Native C-ABI static runtime workspace (separate from compiler)
│   ├── Cargo.toml
│   ├── core/                   # libbitmunk_rt.a (ARC, Decimal, M:N scheduler, HTTP, gzip, crypto, liveness)
│   └── ai/                     # libbitmunk_ai.a (Laya, Gemini Decision 2, Cascade, Qwen, Gemini)
├── stage0/                     # Frozen minimal Stage-0 bootstrap-only seed compiler (Rust)
├── scripts/
│   └── bootstrap.sh            # Builds runtime/, minimal stage0/, Stage 0 -> 1 -> 2 == 3, and acorn/
├── Makefile                    # Entrypoints: make, make selfhost, make acorn, make bmdock, make test
├── skill/SKILL.md              # Agent skill for writing and maintaining Bitmunk code
└── docs/                       # Full language, AI, Acorn, diagnostic, and compiler documentation
```

---

## Documentation

- [**Language Reference**](docs/language-reference.md) — Grammar, 7-pillar data types, `let`/`var`, `where` refinements, `defer`, generics, dot-syntax enums, M:N concurrency, and web primitives.
- [**AI Operators (`decide` & `answer`)**](docs/ai-operators.md) — Laya, Gemini Decision 2, Cascade, Qwen, Gemini drivers, mocking, compile-time profiles, and runtime configuration.
- [**Anti-Pitfall Gates, TDD & Dead-Code Telemetry**](docs/anti-pitfall-gates.md) — All compiler diagnostic codes, JSON diagnostics, `.bitmunk/liveness.json`, and `acorn map`.
- [**Acorn Package Manager**](docs/acorn-package-manager.md) — `acorn.bm` manifest specification, `acorn.lock.json` Merkle verification, capability sandboxing, and CLI reference.
- [**Compiler Architecture & Self-Hosting**](docs/architecture-and-selfhosting.md) — Self-hosted `src/` compiler, C11 ABI & `runtime/`, Stage-0 `stage0/` seed compiler, and the Stage 0 → 1 → 2 == 3 bootstrap.
- [**LLM Agent Skill (`skill/SKILL.md`)**](skill/SKILL.md) — Compact prompt/skill reference designed for coding agents.
