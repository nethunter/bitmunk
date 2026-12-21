# First-Party AI Operators (`decide<T>` & `answer<T>`)

Bitmunk splits AI execution into two distinct typed language operators corresponding to **System-1 decision models** and **System-2 generative models**:

| Operator | Role | Output Tokens | Target Type `T` | Capability Required |
|---|---|---|---|---|
| `decide<T>(ctx, question)` | Classify, route, gate, policy-check, score on a rubric | **0** (single prefill pass) | `Bool`, finite `enum` (2..=255 variants), or `Score<MIN, MAX>` | `uses { ai.decide }` |
| `answer<T>(ctx, prompt)` | Draft text, summarize, extract structured data | Autoregressive (JSON Schema constrained for structs/enums) | `Str` or any `struct`/`enum` (validated via `where`) | `uses { ai.answer }` |

### Zero-Overhead Stripping When Unused

If a Bitmunk program does not use `decide` or `answer` (`uses_ai == false`), the compiler omits `#include "bitmunk_ai.h"`, skips startup AI configuration checks, and does **not** link `libbitmunk_ai.a`. Pure systems binaries (such as the compiler in `core/compiler/src/` and `web_primitives_poc`) contain **zero** `bm_ai_*` symbols.

---

## 1. `decide<T>(context, question) -> Result<Decision<T>, Str>`

The compiler derives the exact wire schema for `decide<T>` at compile time from `T`'s `BmTypeInfo`:

- **`decide<Bool>(ctx, "...")`** → `noul` (yes/no probability in `[0, 1]`).
- **`decide<MyEnum>(ctx, "...")`** → `choice` (maps each variant name and `@desc("...")` annotation into the criteria map; rejects enums with payloads or `< 2` / `> 255` variants via `E_INVALID_DECIDE_TYPE`).
- **`decide<Score<1, 5>>(ctx, "...")`** → `score` (ordered rubric string levels from `MIN` to `MAX`; rescaled from model legend back into `[MIN, MAX]`).

Every `Decision<T>` exposes:
- `.value: T` — winning decision value
- `.confidence: Float` — calibrated confidence score (`0.0..=1.0`)
- `.expected: Float` — expected numeric value (e.g., probability-weighted score or yes probability)
- `.probs: Map<Str, Float>` — full per-option / per-level probability map
- `.route_review: Bool` — `true` when the decision model abstains or recommends human review
- `.model_used: Str` — exact model/driver that produced the decision

### Prompt-Injection Separation

Bitmunk's semantic checker enforces at compile time (`E_TAINT_VIOLATION`) that the `question` / `prompt` argument of `decide` and `answer` can **never** be `Untrusted<Str>`. External data belongs strictly in the `context` argument.

---

## 2. `answer<T>(context, prompt) -> Result<T, Str>`

When `T` is a Bitmunk `struct` or `enum`:
1. The compiler's code generator emits a compile-time **JSON Schema** string from `T`'s fields, types, and `@desc` annotations.
2. `libbitmunk_ai.a` passes that schema as structured output (`responseJsonSchema` on Gemini, `response_format` / `format` on Qwen).
3. Generated C11 decodes the JSON response and executes `T`'s native compiled **`where` refinement validator** before returning `.Ok(T)`.

---

## 3. Supported Drivers & Wire Protocols

| Driver | Operator | Endpoint & Wire Format |
|---|---|---|
| **Laya** (`local`, `laya`, `cascade`) | `decide<T>` | `POST ${BITMUNK_LAYA_URL}/v1/systemone` (`state`, `questions.<id>.{type, instructions, criteria}`). Supports single-pass batching via `bm_ai_decide_batch`. |
| **Gemini Decision 2** (`cloud`, `gemini-decision-2`, `cascade`) | `decide<T>` | `POST ${BITMUNK_GEMINI_BASE_URL}/v1beta/decisions` (`x-goog-api-key`, `model: "gemini-decision-2"`, `input`, `questions`). Automatically falls back to calibrated JSON Schema on `:generateContent` (`gemini-decision-fallback:<model>`) if `/v1beta/decisions` returns 404/403, unless `BITMUNK_STRICT_DECISIONS_ENDPOINT=1`. |
| **Cascade** (`cascade`) | `decide<T>` / `answer<T>` | For `decide<T>`, queries local **Laya** first; if unreachable, returns `route_review == true`, or `confidence < BITMUNK_CASCADE_MIN_CONFIDENCE` (default `0.80`), escalates to **Gemini Decision 2**. For `answer<T>`, routes directly to **Gemini** cloud (not local Qwen). |
| **Qwen** (`local`, `qwen`) | `answer<T>` | OpenAI-compatible `POST ${BITMUNK_QWEN_URL}/v1/chat/completions` (`response_format: json_schema`) and Ollama `POST ${BITMUNK_QWEN_URL}/api/chat` (`format`). |
| **Gemini** (`cloud`, `gemini`, `cascade`) | `answer<T>` | `POST ${BITMUNK_GEMINI_BASE_URL}/v1beta/models/${MODEL}:generateContent` with `generationConfig.responseMimeType = "application/json"` and `responseJsonSchema`. |

---

## 4. Compile-Time Profile vs. Runtime Configuration

Bitmunk separates **which drivers are selected** from **runtime credentials and URLs**:

- **Profile precedence**:
  `--ai-profile` (CLI flag) → `BITMUNK_AI_PROFILE` (env var) → `BITMUNK_AI_CONFIG` (JSON config file) → `acorn.bm` `ai_profile` → `cascade` (default).
- **Conflict guard (`E_AI_PROFILE_CONFLICT`)**: Setting `ai_profile: "none"` (in `acorn.bm` or via `--ai-profile none`) in a package that calls `decide<T>` or `answer<T>` (`uses_ai == true`) is a hard compile-time error.
- **Runtime startup validation**: At startup, AI-enabled binaries execute `bm_ai_startup_check` to fail fast if required keys/endpoints for the active profile are missing (never logging secret values).

| Environment Variable | Default | Purpose |
|---|---|---|
| `BITMUNK_AI_PROFILE` | `cascade` | Runtime AI profile override (takes precedence over `acorn.bm` `ai_profile` and `BITMUNK_AI_CONFIG`, overridden by `--ai-profile`) |
| `BITMUNK_AI_CONFIG` | *(unset)* | Optional JSON config file path (lower precedence than env vars) |
| `BITMUNK_LAYA_URL` | `http://127.0.0.1:8000` | Local Laya `/v1/systemone` base URL |
| `BITMUNK_LAYA_MODEL` | *(auto-route)* | Optional Laya checkpoint (`english`, `multilingual`, `typed-decisions`) |
| `BITMUNK_QWEN_URL` | `http://127.0.0.1:11434` | Local Qwen OpenAI-compatible or Ollama server URL |
| `BITMUNK_QWEN_MODEL` | `qwen2.5` | Local Qwen model identifier |
| `BITMUNK_QWEN_MODE` | `openai` | `openai` (`/v1/chat/completions`) or `ollama` (`/api/chat`) |
| `GEMINI_API_KEY` / `BITMUNK_GEMINI_API_KEY` | *(required for cloud/cascade)* | Google AI Studio / Gemini API key |
| `BITMUNK_GEMINI_BASE_URL` | `https://generativelanguage.googleapis.com` | Override Gemini API base URL |
| `BITMUNK_DECIDE_MODEL` | `gemini-decision-2` | Cloud decision model ID |
| `BITMUNK_ANSWER_MODEL` | `gemini-3.8-flash` | Cloud generative model ID |
| `BITMUNK_FALLBACK_MODEL` | `gemini-3.8-flash` | Fallback model if `/v1beta/decisions` is unavailable |
| `BITMUNK_CASCADE_MIN_CONFIDENCE` | `0.80` | Confidence threshold below which Cascade escalates from Laya to cloud |
| `BITMUNK_STRICT_DECISIONS_ENDPOINT` | `0` | Set to `1` to disable fallback when `/v1beta/decisions` returns 404/403 |
| `BITMUNK_AI_TIMEOUT_MS` | `30000` | HTTP request timeout in milliseconds |

---

## 5. Offline TDD Mocking & `@live_ai` Tests

Inline tests mock `decide<T>` and `answer<T>` deterministically in memory—including across `par { ... }` worker threads—with zero network access:

```bm
test "routes confident billing ticket with mocks" with mock {
    decide<Queue> => .Billing,
    decide<Score<1, 5>> => 3,
    decide<Bool> => false,
    answer<DraftReply> => "{\"subject\":\"Re: Invoice\",\"body\":\"Refund processed.\"}",
} {
    let out = triage_ticket(Untrusted.new(sample_json));
    match out {
        .Ok(o) => {
            assert_eq(o.escalated, false);
            assert(o.queue == .Billing);
        },
        .Err(e) => assert(false),
    }
}
```

Tag live integration tests with `@live_ai`; default `bitmunk test` skips them, while `bitmunk test --live-ai` executes them against configured local or cloud models.
