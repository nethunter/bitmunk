# Bitmunk (`.bm`) 🐿️🌰

**Bitmunk** is a statically typed, self-hosting, native-compiled programming language engineered specifically for **LLMs to write and maintain reliably**, paired with **Acorn (`acorn`)**, its SHA-256 hash-locked, capability-sandboxed package manager.

Bitmunk compiles `.bm` source to strict, UB-free C11 lowered through `clang -O2/-O3` (LLVM) into standalone native machine-code ELF/Mach-O binaries—eliminating common LLM coding failure modes at compile time while making **System-1 decision models (`decide<T>`)** and **System-2 generative models (`answer<T>`)** first-party typed citizens.

---

## Why Bitmunk?

Empirical studies of LLM-generated repositories reveal recurring structural defects: silent error swallowing, orphaned modules, God-files, copy-paste drift, unsanitized inputs, prompt injection, hallucinated comments, untested code, and Rust borrow-checker retry loops.

Bitmunk addresses these by construction:

- **Native Machine Code, Zero `'a` Lifetimes** — Deterministic ARC + Copy-on-Write value semantics with checked `Int` (`i64`) arithmetic and LLVM `-O2/-O3` optimization.
- **10 Anti-Pitfall Compiler Gates** — Prose comments (`//`, `/* */`) are banned by grammar (`@intent` / `@desc` attributes and `requires`/`ensures` contracts replace them); hard file/function size budgets; acyclic DAG imports with orphan-file rejection; α-renaming AST clone detection; zero stubs; `must_use` return values; no silent `Err(_)` swallowing.
- **Built-In Mandatory TDD** — Inline `test "..." with mock { ... }` blocks live alongside code, run automatically during `bitmunk build`, and are stripped from production binaries.
- **Three-Layer Dead-Code Monitoring** — Static dead code fails compilation, tests track `test_calls`, and compiled binaries emit 1-instruction `_Atomic uint64_t` call/branch counters into `.bitmunk/liveness.json` (flushed on exit and `SIGUSR1`) so `bitmunk deadcode` flags code that passed mocked tests but was never called at runtime.
- **First-Party `decide<T>` & `answer<T>` Operators** — Typed System-1 decisions (**Laya** `/v1/systemone`, **Gemini Decision 2** `/v1beta/decisions`, or confidence-threshold **Cascade**) and System-2 structured generation (**Qwen** local, **Gemini** cloud) with compile-time JSON Schema + `where`-clause validation. Programs that don't use AI link **zero** AI runtime code.
- **Colorless M:N Structured Concurrency** — No `async`/`await` coloring and no `Mutex` deadlocks; `par`, `par_map`, and `race` enforce mandatory `timeout(...)` and `limit:` bounds over a multi-threaded Tokio work-stealing runtime.
- **Self-Hosting** — A modular 13-file Bitmunk compiler written *in Bitmunk* (`selfhost/`) compiles itself to a byte-identical fixed point (`Stage 1 → Stage 2 == Stage 3`).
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
        route_dec: decide<Queue>(ctx, "Which support queue owns this customer ticket?"),
        urg_dec: decide<Score<1, 5>>(ctx, "Rate ticket urgency from 1 (low) to 5 (critical)."),
        urgent_flag: decide<Bool>(ctx, "Does this ticket require immediate human escalation?"),
    } timeout(10s);

    let route = batch.route_dec?;
    let urg = batch.urg_dec?;
    let flag = batch.urgent_flag?;

    let min_conf = min_float(min_float(route.confidence, urg.confidence), flag.confidence);
    if route.route_review || min_conf < 0.70 || flag.value || ticket.amount >= 5000.00d {
        let audit = format_escalation_audit(ticket, route.value, urg.value, "escalated");
        return Ok(TriageOutcome {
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
    return Ok(TriageOutcome {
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

## Architecture

```mermaid
flowchart TD
    SRC["Bitmunk Source (.bm + acorn.bm)"] --> AST["bitmunk-ast: Lexer (No Prose Comments) + LL(1) Parser + Structural Hasher"]
    AST --> SEMA["bitmunk-sema: DAG/Orphan/Budget/Clone/TDD Gates + 7-Pillar Type & Taint Checker"]
    SEMA --> CODEGEN["bitmunk-codegen: BIR Lowering + UB-Free C11 + TypeInfo + Atomic Liveness Counters"]
    CODEGEN --> TDD["Inline Test Binary (Deterministic Mocks -> test_calls)"]
    CODEGEN --> CLANG["clang -O2/-O3 + libbitmunk_rt.a (+ libbitmunk_ai.a iff uses_ai)"]
    TDD --> CLANG
    CLANG --> BIN["Standalone Native Machine-Code Binary"]
    BIN --> LIVE[".bitmunk/liveness.json (atexit + SIGUSR1)"]
    LIVE --> DEAD["bitmunk / acorn deadcode --json"]
```

---

## Installation (Prebuilt Binaries — No Rust Required)

Prebuilt archives are published on [GitHub Releases](https://github.com/nethunter/bitmunk/releases) for Linux (`x86_64`, `aarch64`) and macOS (`aarch64` Apple Silicon, `x86_64` Intel).

Only **Clang / LLVM** (`clang`) is required to link compiled Bitmunk programs—no Rust toolchain needed.

### Quick Install (macOS & Linux)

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
- `bin/bitmunk` — Bitmunk compiler & LLM maintenance CLI
- `bin/acorn` — Acorn package manager CLI
- `lib/libbitmunk_rt.a` — Core native runtime (ARC, collections, M:N Tokio scheduler, HTTP, crypto, liveness)
- `lib/libbitmunk_ai.a` — Optional AI operator runtime (linked only when `decide` or `answer` is used)
- `include/bitmunk_rt.h`, `include/bitmunk_ai.h` — C11 runtime ABI headers

---

## Building From Source

Requires **Rust** (`rustc`/`cargo`) and **Clang / LLVM** (`clang`).

```bash
# 1. Run the full Rust workspace test suite (70+ tests across 6 crates)
cargo test --workspace

# 2. Build release CLIs (bitmunk, acorn) and static runtimes (libbitmunk_rt.a, libbitmunk_ai.a)
cargo build --release -p bitmunk-runtime -p bitmunk-ai -p bitmunk-cli
```

Release artifacts are produced in `target/release/`:
- `target/release/bitmunk` — Bitmunk compiler & LLM maintenance CLI
- `target/release/acorn` — Acorn package manager CLI
- `target/release/libbitmunk_rt.a` — Core native runtime (ARC, collections, M:N Tokio scheduler, HTTP, crypto, liveness)
- `target/release/libbitmunk_ai.a` — Optional AI operator runtime (linked only when `decide` or `answer` is used)

### Cutting a New GitHub Release

Push a version tag matching `v*` (or run the **Release** workflow manually via GitHub Actions):

```bash
git tag v0.1.0
git push origin v0.1.0
```

---

## Quickstart

```bash
# If built from source instead of installed from a release:
# export PATH="$PWD/target/release:$PATH"

# Scaffold a new package with acorn.bm, acorn.lock.json, and src/main.bm
acorn new hello_bm

# Run static architecture, type, taint, and TDD gates (JSON output for agents)
bitmunk check hello_bm --json

# Run inline TDD tests
bitmunk test hello_bm --json

# Build (runs inline TDD first, then compiles native machine code) and execute
acorn build hello_bm
./hello_bm/target/hello_bm

# Inspect runtime liveness & detect uncalled functions/branches
acorn deadcode hello_bm --json

# Emit compact Merkle-hashed symbol and reverse-caller impact graph
bitmunk map hello_bm --json

# Emit LLVM IR and native assembly alongside the binary
bitmunk build hello_bm --emit-llvm hello_bm/out.ll --emit-asm hello_bm/out.s
```

---

## Running the Included Examples

| Example | Description | Try It |
|---|---|---|
| [`examples/ai_triage_engine`](examples/ai_triage_engine) | Multi-module support triage using `Untrusted<Str>`, `where`-validated `Decimal`/`Uuid` structs, parallel `par` `decide<Queue>` + `decide<Score<1, 5>>` + `decide<Bool>`, `answer<DraftReply>`, mocked TDD, live AI test, and runtime dead-code demo. | `bitmunk test examples/ai_triage_engine --json`<br>`bitmunk test examples/ai_triage_engine --live-ai --json` *(requires `GEMINI_API_KEY`)* |
| [`examples/bm_web_kit`](examples/bm_web_kit) | Reusable Acorn library (`allow_uses: ["crypto"]`) providing `sql"..."` parameterized queries, `html"..."` XSS escaping, `Secret<Str>` redaction, and SHA-256/HMAC helpers. | `bitmunk test examples/bm_web_kit --json` |
| [`examples/web_primitives_poc`](examples/web_primitives_poc) | Multi-package Acorn app consuming `bm_web_kit` via hash-locked `acorn.lock.json`, demonstrating all 8 generic Laravel-enabling primitives (`TypeInfo`, `sql"..."`, `html"..."`, `Secret<T>`, `uses` DI, `defer`, `Decimal`, `par_map`). | `acorn verify examples/web_primitives_poc --json`<br>`acorn run examples/web_primitives_poc` |

---

## Self-Hosting Fixed-Point Bootstrap (`Bitmunk in Bitmunk`)

The self-hosted Bitmunk compiler lives in [`selfhost/`](selfhost/) (13 modular `.bm` files, zero prose comments, 14 inline tests, `ai_profile: "none"` linking zero AI symbols):

```bash
# Stage 0 (Rust) compiles selfhost -> Stage 1 native compiler
./target/release/bitmunk build selfhost -o target/bitmunkc-stage1

# Stage 1 compiles selfhost -> Stage 2 native compiler
./target/bitmunkc-stage1 build selfhost -o target/bitmunkc-stage2 --emit-c target/stage2.c

# Stage 2 compiles selfhost -> Stage 3 native compiler
./target/bitmunkc-stage2 build selfhost -o target/bitmunkc-stage3 --emit-c target/stage3.c

# Prove deterministic byte-identical fixed point (exit 0)
diff -u target/stage2.c target/stage3.c
```

---

## Repository Layout

```text
bitmunk/
├── Cargo.toml                  # Rust workspace manifest
├── include/
│   ├── bitmunk_rt.h            # Canonical C11 core runtime ABI
│   └── bitmunk_ai.h            # Optional C11 AI operator ABI
├── crates/
│   ├── bitmunk-ast/            # Lexer (prose-comment ban), LL(1) parser, structural hasher
│   ├── bitmunk-sema/           # acorn.bm loader, anti-pitfall gates, 7-pillar type & taint checker
│   ├── bitmunk-codegen/        # BIR lowering & strict UB-free C11 / reflection / liveness emitter
│   ├── bitmunk-runtime/        # libbitmunk_rt.a (ARC, Decimal, M:N Tokio, HTTP, crypto, liveness)
│   ├── bitmunk-ai/             # libbitmunk_ai.a (Laya, Gemini Decision 2, Cascade, Qwen, Gemini)
│   └── bitmunk-cli/            # bitmunk and acorn CLI binaries
├── selfhost/                   # Stage-1+ self-hosted Bitmunk compiler written in Bitmunk (.bm)
├── examples/                   # ai_triage_engine, bm_web_kit, web_primitives_poc
├── skill/SKILL.md              # Agent skill for writing and maintaining Bitmunk code
└── docs/                       # Full language, AI, Acorn, diagnostic, and compiler documentation
```

---

## Documentation

- [**Language Reference**](docs/language-reference.md) — Grammar, 7-pillar data types, `where` refinements, `defer`, traits/generics, M:N concurrency, and web primitives.
- [**AI Operators (`decide` & `answer`)**](docs/ai-operators.md) — Laya, Gemini Decision 2, Cascade, Qwen, Gemini drivers, mocking, compile-time profiles, and runtime configuration.
- [**Anti-Pitfall Gates, TDD & Dead-Code Telemetry**](docs/anti-pitfall-gates.md) — All compiler diagnostic codes, JSON diagnostics, `.bitmunk/liveness.json`, and `bitmunk map`.
- [**Acorn Package Manager**](docs/acorn-package-manager.md) — `acorn.bm` manifest specification, `acorn.lock.json` Merkle verification, capability sandboxing, and CLI reference.
- [**Compiler Architecture & Self-Hosting**](docs/architecture-and-selfhosting.md) — C11 ABI contracts, BIR lowering, static runtime internals, and the Stage 0 → 1 → 2 == 3 bootstrap.
- [**LLM Agent Skill (`skill/SKILL.md`)**](skill/SKILL.md) — Compact prompt/skill reference designed for coding agents.
