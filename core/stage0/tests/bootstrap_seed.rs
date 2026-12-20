use std::fs;
use std::path::Path;

use bitmunk_stage0::emit_c::emit_c;
use bitmunk_stage0::load::{load_program, load_source};

#[test]
fn bans_prose_comments() {
    assert!(load_source("module m uses {}\n// nope\npub fn main() -> Int { 0 }", "a.bm").is_err());
    assert!(load_source("module m uses {}\n/* nope */\npub fn main() -> Int { 0 }", "b.bm").is_err());
}

#[test]
fn emits_recursive_enum_arc_and_skips_tests() {
    let src = r#"
module demo uses { io, fs, env, proc, crypto }

@desc("Recursive expression tree")
pub enum Expr {
    Num(Int),
    Add(Expr, Expr),
}

@intent("Evaluate expression tree")
fn eval(e: Expr) -> Int {
    return match e {
        .Num(n) => n,
        .Add(l, r) => eval(l) + eval(r),
    };
}

@intent("Side-effecting Unit helper")
fn log_val(n: Int) {
    println(Str.from_int(n));
}

@intent("Entry")
pub fn main() -> Int {
    var xs: List<Str> = [];
    xs.push(crypto.sha256_hex("abc"));
    let t = Expr.Add(.Num(20), .Num(22));
    log_val(eval(t));
    return 0;
}

test "skipped by stage0" {
    assert_eq(eval(Expr.Num(1)), 1);
}
"#;
    let prog = load_source(src, "demo.bm").expect("load_source");
    let c = emit_c(&prog).expect("emit_c");
    assert!(c.contains("bm_arc_alloc(sizeof(Expr), __bm_drop_Expr)"));
    assert!(c.contains("bm_list_new(sizeof(BmStr))"));
    assert!(c.contains("bm_crypto_sha256_hex((BmBytes)"));
    assert!(c.contains("__bm_fn_log_val("));
    assert!(!c.contains("bm_ai_"));
    assert!(!c.contains("skipped by stage0"));
}

#[test]
fn loads_and_emits_self_hosted_compiler_src() {
    let compiler_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("core dir")
        .join("compiler");
    let prog = load_program(&compiler_dir).expect("load core/compiler/src/main.bm DAG");
    assert!(prog.fns.len() > 150, "expected full self-hosted compiler functions");
    let c = emit_c(&prog).expect("emit C11 for all core/compiler/src/*.bm");
    assert!(c.contains("int main(void)"));
    assert!(c.contains("__bm_drop_BmExpr"));
    assert!(c.contains("__bm_drop_BmType"));
    assert!(!c.lines().any(|l| l.starts_with("#include \"bitmunk_ai.h\"")));
}

#[test]
fn loads_multi_module_temp_project() {
    let dir = std::env::temp_dir().join(format!("bm_stage0_seed_test_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("src/helper.bm"),
        "module helper uses {}\npub fn twice(x: Int) -> Int { return x * 2; }\n",
    )
    .unwrap();
    fs::write(
        dir.join("src/main.bm"),
        "module main uses {}\nimport helper\npub fn main() -> Int { return twice(21); }\n",
    )
    .unwrap();
    let prog = load_program(&dir).expect("load temp project");
    let c = emit_c(&prog).expect("emit C11");
    assert!(c.contains("__bm_fn_twice"));
    assert!(c.contains("__bm_fn_main"));
    let _ = fs::remove_dir_all(&dir);
}
