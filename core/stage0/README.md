# `stage0/` — Frozen Minimal Bootstrap Seed Compiler

`bitmunk-stage0` is a **frozen, zero-dependency, bootstrap-only seed compiler** written in plain Rust (`std` only).

Its **sole purpose** is to compile the self-hosted Bitmunk compiler (`src/*.bm`) into `bitmunk-stage1` during initial bootstrapping (`scripts/bootstrap.sh`: `Stage 0 -> Stage 1 -> Stage 2 == Stage 3`).

## Freeze Policy

- **Do NOT add new Bitmunk language features, semantic lints, AI primitives, concurrency, JSON codecs, container tooling, or Acorn package-manager commands here.**
- Implement all language, compiler, CLI, and Acorn features once in `src/` (and C-ABI primitives in `runtime/`).
- `src/*.bm` itself MUST stay within the minimal bootstrap subset supported by `bitmunk-stage0` (even as `src/` compiles the full Bitmunk language for user programs).

## Supported CLI

```text
bitmunk-stage0 build <dir-or-file> [-o <output>] [--emit-c <path>]
bitmunk-stage0 --version | -V | version
```

`bitmunk-stage0` never links `libbitmunk_ai.a`, skips `test "..." { ... }` blocks (verified by Stage 2 `bin/bitmunk test`), and links only `lib/libbitmunk_rt.a` via `clang -std=c11 -O2`.

## Bootstrap Subset Supported for `src/*.bm`

- **Declarations**: `module ... uses { ... }`, single-segment `import <mod>`, non-generic `struct`, non-generic `enum` (unit + tuple variants with auto-ARC boxing for recursive enums), non-generic `fn`, `@...` attributes (skipped), `test "..." { ... }` blocks (skipped).
- **Types**: `Int`, `Bool`, `Str`, `StrBuf`, `Unit` (implicit), `List<T>`, `Option<T>`, `Result<T, E>`, user structs & enums.
- **Statements & Expressions**: `let x [: T] = expr;`, `var x [: T] = expr;`, `let _ = expr;`, `x = expr;`, `x.f = expr;`, `return [expr];`, `while`, `break`, `continue`, `if`/`else if`/`else`, `match` (`_`, literals, `.V`, `E.V`, `.V(...)`, `E.V(...)`, `Ok`/`Err`/`Some`/`None`), blocks, literals (`Int`, `Bool`, `Str`), binary ops (`+ - * / % == != < <= > >= && ||`), unary `!` / `-`, struct/list literals (including typed empty `[]`), field access, list indexing, calls & methods.
- **Runtime / Stdlib**: `println`, `eprintln`, `assert`, `assert_eq`, `Str.{from_int,from_bool,len,contains,starts_with,ends_with,trim,slice}`, `StrBuf.{new,push,push_str,finish}`, `List.{len,push}`, `env.{args,get,cwd}`, `fs.{exists,is_dir,read_dir,read_to_str,write_str,mkdir_all,remove_file,mtime_ms,canonicalize}`, `proc.{run,exec_inherit}`, `crypto.sha256_hex(Str)`.
