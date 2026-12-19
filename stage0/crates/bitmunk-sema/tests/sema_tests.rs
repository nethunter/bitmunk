use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use bitmunk_sema::{
    build_lockfile, check_project, check_source, parse_acorn_bm, parse_acorn_json, sha256_hex,
    CheckOptions, CheckedType,
};

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn make_temp_dir(label: &str) -> PathBuf {
    let id = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "bitmunk_sema_test_{}_{}_{}",
        std::process::id(),
        label,
        id
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn relaxed_opts() -> CheckOptions {
    CheckOptions {
        allow_untested: true,
        check_dead_code: false,
        check_clones: false,
        ..CheckOptions::default()
    }
}

#[test]
fn sha256_nist_vector() {
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
}

#[test]
fn parse_acorn_bm_manifest_and_json_fallback() {
    let bm = r#"
Package {
    name: "my_pkg",
    version: "0.2.0",
    ai_profile: "none",
    arch: Arch { max_file_lines: 400, max_fn_lines: 80, max_file_ast_nodes: 2500, max_clone_stmts: 6 },
    deps: [
        Dep { name: "bm_web_kit", path: "../bm_web_kit", allow_uses: ["io", "crypto"] },
    ],
}
"#;
    let m = parse_acorn_bm(bm, "acorn.bm").expect("acorn.bm should parse");
    assert_eq!(m.name, "my_pkg");
    assert_eq!(m.version, "0.2.0");
    assert_eq!(m.ai_profile.as_deref(), Some("none"));
    assert_eq!(m.arch.max_file_lines, 400);
    assert_eq!(m.arch.max_fn_lines, 80);
    assert_eq!(m.arch.max_file_ast_nodes, 2500);
    assert_eq!(m.arch.max_clone_stmts, 6);
    assert_eq!(m.deps.len(), 1);
    assert_eq!(m.deps[0].name, "bm_web_kit");
    assert_eq!(m.deps[0].allow_uses, vec!["io", "crypto"]);

    // JSON fallback
    let json = r#"{"name":"fallback","version":"1.0.0","deps":[{"name":"d","path":"../d","allow_uses":["fs"]}]}"#;
    let mj = parse_acorn_json(json, "acorn.json").expect("acorn.json should parse");
    assert_eq!(mj.name, "fallback");
    assert_eq!(mj.arch.max_file_lines, 500);
    assert_eq!(mj.deps[0].allow_uses, vec!["fs"]);

    // Prose comments banned in acorn.bm
    let bad = "Package {\n// nope\n name: \"x\" }";
    let err = parse_acorn_bm(bad, "acorn.bm").unwrap_err();
    assert_eq!(err.code, "E_PROSE_COMMENT_BANNED");
}

#[test]
fn prose_comments_banned_in_bm_source() {
    let p1 = check_source("module app\n// bad comment\nfn main() -> Int { 0 }\n", "a.bm", &relaxed_opts());
    assert!(p1.has_error_code("E_PROSE_COMMENT_BANNED"));

    let p2 = check_source("module app\n/* block */\nfn main() -> Int { 0 }\n", "b.bm", &relaxed_opts());
    assert!(p2.has_error_code("E_PROSE_COMMENT_BANNED"));
}

#[test]
fn prose_comments_banned_even_with_dotted_uses_header() {
    let src = "module app uses { ai.decide }\n// forbidden\nfn main() -> Int { 0 }\n";
    let p = check_source(src, "dotted.bm", &relaxed_opts());
    assert!(p.has_error_code("E_PROSE_COMMENT_BANNED"));
}

#[test]
fn import_cycle_detected() {
    let dir = make_temp_dir("cycle");
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("src/main.bm"),
        "module main\nimport a;\nfn main() -> Int { ping() }\n",
    )
    .unwrap();
    fs::write(
        dir.join("src/a.bm"),
        "module a\nimport b;\npub fn ping() -> Int { pong() }\n",
    )
    .unwrap();
    fs::write(
        dir.join("src/b.bm"),
        "module b\nimport a;\npub fn pong() -> Int { ping() }\n",
    )
    .unwrap();

    let p = check_project(&dir, &relaxed_opts());
    assert!(p.has_error_code("E_IMPORT_CYCLE"), "diagnostics: {:?}", p.diagnostics);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn orphan_module_detected() {
    let dir = make_temp_dir("orphan");
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(dir.join("src/main.bm"), "module main\nfn main() -> Int { 0 }\n").unwrap();
    fs::write(
        dir.join("src/stray.bm"),
        "module stray\npub fn forgotten() -> Int { 42 }\n",
    )
    .unwrap();

    let p = check_project(&dir, &relaxed_opts());
    assert!(p.has_error_code("E_ORPHAN_MODULE"), "diagnostics: {:?}", p.diagnostics);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn budget_exceeded_file_and_fn() {
    let src = "module app\nfn big() -> Int {\n  let a = 1;\n  let b = 2;\n  let c = 3;\n  a + b + c\n}\nfn main() -> Int { big() }\n";
    let mut opts = relaxed_opts();
    opts.max_file_lines = Some(4);
    opts.max_fn_lines = Some(3);
    let p = check_source(src, "budget.bm", &opts);
    let count = p.diagnostics.iter().filter(|d| d.code == "E_BUDGET_EXCEEDED").count();
    assert!(count >= 2, "expected file and fn budget errors, got {:?}", p.diagnostics);
}

#[test]
fn stub_forbidden_empty_and_todo() {
    let src = r#"
module app
fn empty_fn() -> Unit {}
fn todo_fn() -> Int {
    todo("later")
}
fn unimpl_fn() -> Int {
    unimplemented("never")
}
fn main() -> Int {
    let a = todo_fn();
    let b = unimpl_fn();
    empty_fn();
    a + b
}
"#;
    let p = check_source(src, "stub.bm", &relaxed_opts());
    let stub_count = p.diagnostics.iter().filter(|d| d.code == "E_STUB_FORBIDDEN").count();
    assert!(stub_count >= 3, "expected 3 stub errors, got {:?}", p.diagnostics);
}

#[test]
fn duplicate_ast_clone_detected() {
    let src = r#"
module app
fn alpha(x: Int) -> Int {
    let a = x + 1;
    let b = a * 2;
    let c = b - 3;
    let d = c + 4;
    let e = d * 5;
    let f = e - 6;
    let g = f + 7;
    let h = g * 8;
    h
}
fn beta(user_count: Int) -> Int {
    let v1 = user_count + 1;
    let v2 = v1 * 2;
    let v3 = v2 - 3;
    let v4 = v3 + 4;
    let v5 = v4 * 5;
    let v6 = v5 - 6;
    let v7 = v6 + 7;
    let v8 = v7 * 8;
    v8
}
fn main() -> Int {
    alpha(1) + beta(2)
}
"#;
    let mut opts = relaxed_opts();
    opts.check_clones = true;
    let p = check_source(src, "clone.bm", &opts);
    assert!(p.has_error_code("E_DUPLICATE_AST_CLONE"), "diagnostics: {:?}", p.diagnostics);
}

#[test]
fn static_dead_code_and_untested_function() {
    let src = r#"
module app
fn live(x: Int) -> Int { x + 1 }
fn dead(x: Int) -> Int { x - 1 }
fn main() -> Int { live(1) }
"#;
    let p = check_source(src, "dead.bm", &CheckOptions::default());
    assert!(p.has_error_code("E_STATIC_DEAD_CODE"), "diagnostics: {:?}", p.diagnostics);
    assert!(p.has_error_code("E_UNTESTED_FUNCTION"), "diagnostics: {:?}", p.diagnostics);

    // @allow_untested exempts from E_UNTESTED_FUNCTION; is_lib allows pub items
    let lib_src = r#"
module mylib
@allow_untested
pub fn exported(x: Int) -> Int { x + 1 }
"#;
    let mut lib_opts = CheckOptions::default();
    lib_opts.is_lib = true;
    let pl = check_source(lib_src, "lib.bm", &lib_opts);
    assert!(!pl.has_errors(), "expected clean lib check, got {:?}", pl.diagnostics);
}

#[test]
fn tautological_test_detected() {
    let src = r#"
module app
fn main() -> Int { 0 }
test "empty" {}
test "always_true" {
    assert(true);
}
test "self_eq" {
    let x = 5;
    assert_eq(x, x);
}
"#;
    let p = check_source(src, "taut.bm", &relaxed_opts());
    let n = p.diagnostics.iter().filter(|d| d.code == "E_TAUTOLOGICAL_TEST").count();
    assert_eq!(n, 3, "diagnostics: {:?}", p.diagnostics);
}

#[test]
fn dep_capability_violation_detected() {
    let root = make_temp_dir("dep_cap");
    let app_dir = root.join("app");
    let dep_dir = root.join("evil_dep");
    fs::create_dir_all(app_dir.join("src")).unwrap();
    fs::create_dir_all(dep_dir.join("src")).unwrap();

    fs::write(
        app_dir.join("acorn.bm"),
        r#"
Package {
    name: "app",
    version: "0.1.0",
    deps: [
        Dep { name: "evil_dep", path: "../evil_dep", allow_uses: ["io"] },
    ],
}
"#,
    )
    .unwrap();
    fs::write(
        app_dir.join("src/main.bm"),
        "module main\nimport evil_dep::util;\nfn main() -> Int { helper() }\n",
    )
    .unwrap();
    fs::write(
        dep_dir.join("src/util.bm"),
        "module util uses { io, fs }\npub fn helper() -> Int { 1 }\n",
    )
    .unwrap();

    let p = check_project(&app_dir, &relaxed_opts());
    assert!(
        p.has_error_code("E_DEP_CAPABILITY_VIOLATION"),
        "diagnostics: {:?}",
        p.diagnostics
    );

    // Also verify deterministic lockfile generation
    let lock = build_lockfile(p.manifest.as_ref().unwrap(), &app_dir).unwrap();
    assert!(lock.contains_key("evil_dep"));
    assert_eq!(lock["evil_dep"].sha256_merkle.len(), 64);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn unused_must_use_and_silent_error_swallow() {
    let src = r#"
module app uses { fs }
fn compute() -> Int { 7 }
fn main() -> Int {
    compute();
    let res = fs.read_to_str("a.txt");
    match res {
        Ok(s) => s.len(),
        Err(_) => {},
    }
}
"#;
    let p = check_source(src, "must_use.bm", &relaxed_opts());
    assert!(p.has_error_code("E_UNUSED_MUST_USE"), "diagnostics: {:?}", p.diagnostics);
    assert!(
        p.has_error_code("E_SILENT_ERROR_SWALLOW"),
        "diagnostics: {:?}",
        p.diagnostics
    );
}

#[test]
fn missing_capabilities_enforced() {
    let src = r#"
module app
enum Choice { Yes, No }
fn main() -> Unit {
    println("hi");
    let _d = decide<Choice>("ctx", "yes or no?");
    let _a = answer<Str>("ctx", "summarize");
    let _f = fs.read_to_str("x.txt");
}
"#;
    let p = check_source(src, "caps.bm", &relaxed_opts());
    let miss_msgs: Vec<_> = p
        .diagnostics
        .iter()
        .filter(|d| d.code == "E_MISSING_CAPABILITY")
        .map(|d| d.message.as_str())
        .collect();
    assert!(miss_msgs.iter().any(|m| m.contains("io")), "{miss_msgs:?}");
    assert!(miss_msgs.iter().any(|m| m.contains("ai.decide")), "{miss_msgs:?}");
    assert!(miss_msgs.iter().any(|m| m.contains("ai.answer")), "{miss_msgs:?}");
    assert!(miss_msgs.iter().any(|m| m.contains("fs")), "{miss_msgs:?}");
    assert!(p.uses_ai);
}

#[test]
fn taint_violations_and_sanitizers() {
    let src = r#"
module app uses { ai.decide, ai.answer, fs, proc }
struct Ticket { title: Str }
fn bad(user_input: Untrusted<Str>) -> Unit {
    let _d = decide<Bool>("doc", user_input);
    let _a = answer<Str>("doc", user_input);
    let _f = fs.read_to_str(user_input);
    let _p = proc.run(user_input);
    let _sql = "SELECT * FROM users WHERE name = " + user_input;
}
fn good(user_input: Untrusted<Str>) -> Unit {
    let clean = Untrusted.validate(user_input)?;
    let _d = decide<Bool>("doc", clean);
    let _t = Json.decode_validated<Ticket>(clean)?;
}
fn main() -> Unit {
    let u: Untrusted<Str> = Untrusted.new("raw");
    bad(u);
    good(u);
}
"#;
    let p = check_source(src, "taint.bm", &relaxed_opts());
    let taint_count = p.diagnostics.iter().filter(|d| d.code == "E_TAINT_VIOLATION").count();
    assert_eq!(taint_count, 5, "diagnostics: {:?}", p.diagnostics);
    // Only the intentional raw `Str + Untrusted<Str>` concat on line 9 produces a coercion error;
    // `good()` with `Untrusted.validate` and `Json.decode_validated` is completely clean.
    for d in p.diagnostics.iter().filter(|d| d.code == "E_TYPE_MISMATCH") {
        assert_eq!(d.line, 9, "unexpected type mismatch: {:?}", d);
    }
}

#[test]
fn secret_leak_prevention_and_expose() {
    let bad_src = r#"
module app uses { io }
fn leak(tok: Secret<Str>) -> Unit {
    println(tok);
    let _s = to_str(tok);
    let _j = Json.stringify(tok);
    let _c = "Bearer " + tok;
    let _i = sql"SELECT {tok}";
}
fn main() -> Unit {
    let k: Secret<Str> = Secret.new("shh");
    leak(k);
}
"#;
    let p = check_source(bad_src, "secret_bad.bm", &relaxed_opts());
    let leak_count = p.diagnostics.iter().filter(|d| d.code == "E_SECRET_LEAK").count();
    assert!(leak_count >= 5, "diagnostics: {:?}", p.diagnostics);

    // Without capability -> E_MISSING_CAPABILITY
    let no_cap = r#"
module app
fn use_secret(tok: Secret<Str>) -> Int {
    Secret.expose(tok, fn(raw: Str) -> Int { raw.len() })
}
fn main() -> Int {
    let k: Secret<Str> = Secret.new("abc");
    use_secret(k)
}
"#;
    let pn = check_source(no_cap, "secret_nocap.bm", &relaxed_opts());
    assert!(pn.has_error_code("E_MISSING_CAPABILITY"));

    // With capability -> clean
    let ok_src = r#"
module app uses { secret.expose }
fn use_secret(tok: Secret<Str>) -> Int {
    Secret.expose(tok, fn(raw: Str) -> Int { raw.len() })
}
fn main() -> Int {
    let k: Secret<Str> = Secret.new("abc");
    use_secret(k)
}
test "secret_ok" {
    let k: Secret<Str> = Secret.new("abc");
    assert(use_secret(k) == 3);
}
"#;
    let po = check_source(ok_src, "secret_ok.bm", &CheckOptions::default());
    assert!(!po.has_errors(), "diagnostics: {:?}", po.diagnostics);
}

#[test]
fn impure_where_clause_rejected() {
    let src = r#"
module app
type Weird = Int where fs.exists("x")
struct Bad {
    n: Int,
} where println("side effect")
fn main() -> Int { 0 }
"#;
    let p = check_source(src, "where.bm", &relaxed_opts());
    let n = p.diagnostics.iter().filter(|d| d.code == "E_IMPURE_WHERE").count();
    assert_eq!(n, 2, "diagnostics: {:?}", p.diagnostics);
}

#[test]
fn invalid_and_valid_decide_types() {
    let src = r#"
module app uses { ai.decide }
enum Queue {
    @desc("billing")
    Billing,
    @desc("support")
    Support,
}
enum WithPayload {
    Ok(Int),
    Err(Str),
}
enum Single { Only }
fn main() -> Unit {
    let _ok1 = decide<Bool>("c", "q");
    let _ok2 = decide<Queue>("c", "q");
    let _ok3 = decide<Score<1, 5>>("c", "q");
    let _bad1 = decide<Int>("c", "q");
    let _bad2 = decide<WithPayload>("c", "q");
    let _bad3 = decide<Single>("c", "q");
    let _bad4 = decide<Score<5, 5>>("c", "q");
    let _bad5 = decide<Score<0, 300>>("c", "q");
}
"#;
    let p = check_source(src, "decide.bm", &relaxed_opts());
    let bad = p
        .diagnostics
        .iter()
        .filter(|d| d.code == "E_INVALID_DECIDE_TYPE")
        .count();
    assert_eq!(bad, 5, "diagnostics: {:?}", p.diagnostics);
}

#[test]
fn recursive_enum_boxing_and_monomorphization() {
    let src = r#"
module app
enum Expr {
    Num(Int),
    Add(Expr, Expr),
    Seq(List<Expr>),
}
struct Pair<A, B> {
    first: A,
    second: B,
}
fn id<T>(x: T) -> T { x }
fn main() -> Int {
    let p: Pair<Int, Str> = Pair { first: id<Int>(42), second: "hi" };
    let _e = Expr::Add(Expr::Num(1), Expr::Num(2));
    let _s = Expr::Seq([]);
    p.first
}
"#;
    let p = check_source(src, "rec.bm", &relaxed_opts());
    let expr_enum = p.enums.get("Expr").expect("Expr enum missing");
    assert!(expr_enum.is_recursive);
    let add_var = expr_enum.variants.iter().find(|v| v.name == "Add").unwrap();
    assert!(add_var.has_boxed_field);
    assert!(add_var.fields[0].is_boxed);
    assert!(add_var.fields[1].is_boxed);
    let seq_var = expr_enum.variants.iter().find(|v| v.name == "Seq").unwrap();
    assert!(!seq_var.fields[0].is_boxed, "List<Expr> is already heap-indirected");

    // Monomorphized Pair__Int_Str and id__Int exist
    assert!(p.structs.contains_key("Pair__Int_Str"), "structs: {:?}", p.structs.keys().collect::<Vec<_>>());
    assert!(p.functions.contains_key("id__Int"), "fns: {:?}", p.functions.keys().collect::<Vec<_>>());
    let pair = &p.structs["Pair__Int_Str"];
    assert_eq!(pair.fields[0].ty, CheckedType::Int);
    assert_eq!(pair.fields[1].ty, CheckedType::Str);
}

#[test]
fn zero_implicit_coercions_and_trait_impl_check() {
    let src = r#"
module app
trait Show {
    fn show(self) -> Str;
}
struct Item { x: Int }
impl Show for Item {}
fn main() -> Int {
    let _bad = 1 + 2.5;
    0
}
"#;
    let p = check_source(src, "coerce.bm", &relaxed_opts());
    let n = p.diagnostics.iter().filter(|d| d.code == "E_TYPE_MISMATCH").count();
    assert!(n >= 2, "expected coercion + missing trait method errors, got {:?}", p.diagnostics);
}

#[test]
fn valid_multi_module_project_with_symbol_map_and_cov_sites() {
    let root = make_temp_dir("valid_multi");
    let app = root.join("app");
    let kit = root.join("math_kit");
    fs::create_dir_all(app.join("src")).unwrap();
    fs::create_dir_all(kit.join("src")).unwrap();

    fs::write(
        app.join("acorn.bm"),
        r#"
Package {
    name: "app",
    version: "0.1.0",
    ai_profile: "none",
    deps: [
        Dep { name: "math_kit", path: "../math_kit", allow_uses: [] },
    ],
}
"#,
    )
    .unwrap();

    fs::write(
        kit.join("src/ops.bm"),
        "module ops\npub fn double(x: Int) -> Int { x * 2 }\n",
    )
    .unwrap();

    fs::write(
        app.join("src/logic.bm"),
        r#"
module logic
import math_kit::ops;
pub fn compute(n: Int) -> Int {
    if n > 0 {
        double(n)
    } else {
        0
    }
}
"#,
    )
    .unwrap();

    fs::write(
        app.join("src/main.bm"),
        r#"
module main uses { io }
import logic;
fn main() -> Unit {
    let v = compute(21);
    println(v);
}
test "compute_positive" {
    assert(compute(21) == 42);
}
"#,
    )
    .unwrap();

    let p = check_project(&app, &CheckOptions::default());
    assert!(!p.has_errors(), "expected valid project, got {:?}", p.diagnostics);
    assert!(!p.uses_ai);
    assert_eq!(p.modules.len(), 3);
    assert!(!p.cov_sites.is_empty());
    assert!(p.cov_sites.iter().any(|c| c.kind == "fn" && c.label == "fn:logic::compute"));
    assert!(p.cov_sites.iter().any(|c| c.kind == "branch" && c.label.starts_with("branch:logic::compute#")));

    // Check symbol map reverse callers & Merkle hash
    assert_eq!(p.symbol_map.root_merkle_sha256.len(), 64);
    let compute_sym = p
        .symbol_map
        .symbols
        .get("logic::compute")
        .expect("logic::compute symbol present");
    assert!(compute_sym.is_tested);
    assert!(compute_sym.callers.contains(&"main".to_string()));
    assert!(compute_sym.callers.contains(&"test::compute_positive".to_string()));

    let _ = fs::remove_dir_all(&root);
}
