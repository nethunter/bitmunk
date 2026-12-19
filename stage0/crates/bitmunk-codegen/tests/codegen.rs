use std::process::Command;

use bitmunk_codegen::{emit_c, CodegenOptions, EmitMode};
use bitmunk_sema::{check_source, CheckOptions, CheckedProgram};

fn include_dir() -> std::path::PathBuf {
    for anc in std::path::Path::new(env!("CARGO_MANIFEST_DIR")).ancestors() {
        if anc.join("include").join("bitmunk_rt.h").is_file() {
            return anc.join("include");
        }
    }
    panic!("cannot locate include/bitmunk_rt.h from CARGO_MANIFEST_DIR");
}

fn check_c11_syntax(c_src: &str, label: &str) {
    let tmp_path = std::env::temp_dir().join(format!(
        "bm_codegen_test_{label}_{}.c",
        std::process::id()
    ));
    std::fs::write(&tmp_path, c_src).expect("write temp C file");
    let inc_dir = include_dir();
    let output = Command::new("clang")
        .args([
            "-std=c11",
            "-O2",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-Wno-unused-function",
            "-Wno-unused-parameter",
            "-Wno-unused-variable",
            "-Wno-unused-label",
            "-fsyntax-only",
            "-I",
        ])
        .arg(&inc_dir)
        .arg(&tmp_path)
        .output()
        .expect("invoke clang");

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let numbered: String = c_src
            .lines()
            .enumerate()
            .map(|(i, l)| format!("{:4}: {l}", i + 1))
            .collect::<Vec<_>>()
            .join("\n");
        panic!("clang failed for {label}:\n{stderr}\n--- GENERATED C ---\n{numbered}");
    }
    let _ = std::fs::remove_file(&tmp_path);
}

fn permissive_opts() -> CheckOptions {
    CheckOptions {
        allow_untested: true,
        check_dead_code: false,
        check_clones: false,
        ..CheckOptions::default()
    }
}

fn parse_and_check(src: &str) -> CheckedProgram {
    let prog = check_source(src, "test.bm", &permissive_opts());
    if prog.has_errors() {
        panic!("semantic errors:\n{}", prog.diagnostics_json());
    }
    prog
}

#[test]
fn pure_program_excludes_ai_header_and_compiles_strict_c11() {
    let src = r#"
module demo.pure uses { io }

pub fn add(a: Int, b: Int) -> Int
    requires a >= 0
    ensures result >= b
{
    let total = a + b;
    return total;
}

pub fn main() -> Int {
    let x = add(20, 22);
    let msg = "hello";
    println(msg);
    let price = 19.99d;
    let tax = 0.01d;
    let total = price + tax;
    assert(total == 20.00d);
    assert_eq(x, 42);
    return 0;
}
"#;
    let checked = parse_and_check(src);
    assert!(!checked.uses_ai, "pure program must have uses_ai == false");

    let c = emit_c(
        &checked,
        &CodegenOptions {
            mode: EmitMode::AppBinary {
                ai_profile: None,
                emit_liveness: true,
                liveness_path: ".bitmunk/liveness.json".to_string(),
            },
            emit_line_directives: true,
        },
    )
    .expect("emit_c pure program");

    assert!(
        !c.contains("bitmunk_ai.h"),
        "pure program must NOT include bitmunk_ai.h"
    );
    assert!(
        !c.contains("bm_ai_"),
        "pure program must NOT reference any bm_ai_ symbol"
    );
    assert!(c.contains("bm_checked_add_i64"), "should emit checked i64 add");
    assert!(c.contains("bm_dec_add"), "should emit decimal arithmetic");
    assert!(c.contains("bm_liveness_init"), "should emit liveness init");
    assert!(c.contains("bm_liveness_flush"), "should emit liveness flush");
    assert!(c.contains("#line "), "should emit #line directives");

    check_c11_syntax(&c, "pure_program");
}

#[test]
fn ai_program_emits_profile_startup_decide_answer_and_json_schema() {
    let src = r#"
module demo.ai uses { ai.decide, ai.answer, io }

pub enum Queue {
    @desc("Billing and refund tickets")
    Billing,
    @desc("Technical troubleshooting")
    Support,
}

pub struct TicketReply {
    @desc("Concise customer reply")
    pub body: Str,
    pub urgent: Bool,
} where self.body != ""

pub fn triage(ctx: Str) -> Result<Str, Str> {
    let route = decide<Queue>(ctx, "Which queue owns this ticket?")?;
    let flag = decide<Bool>(ctx, "Needs escalation?")?;
    let rating = decide<Score<1, 5>>(ctx, "Urgency level?")?;
    let reply = answer<TicketReply>(ctx, "Produce structured reply JSON")?;
    let text = answer<Str>(ctx, "Summarize in one sentence")?;
    if flag.value && rating.expected >= 3.0 {
        let _q = route.value;
        return Ok(reply.body);
    }
    return Ok(text);
}

pub fn main() -> Int {
    let r = triage("charged twice on invoice");
    match r {
        Ok(msg) => println(msg),
        Err(e) => eprintln(e),
    }
    return 0;
}
"#;
    let checked = parse_and_check(src);
    assert!(checked.uses_ai, "AI program must have uses_ai == true");

    let c = emit_c(
        &checked,
        &CodegenOptions {
            mode: EmitMode::AppBinary {
                ai_profile: Some("cascade".to_string()),
                emit_liveness: true,
                liveness_path: ".bitmunk/liveness.json".to_string(),
            },
            emit_line_directives: false,
        },
    )
    .expect("emit_c AI program");

    assert!(c.contains("#include \"bitmunk_ai.h\""));
    assert!(c.contains("extern void bm_ai_set_compiled_profile(BmStr profile);"));
    let profile_pos = c
        .find("bm_ai_set_compiled_profile(")
        .expect("profile call missing");
    let startup_pos = c
        .find("bm_ai_startup_check(&__bm_ai_err)")
        .expect("startup check missing");
    assert!(
        profile_pos < startup_pos,
        "bm_ai_set_compiled_profile must be called BEFORE bm_ai_startup_check"
    );
    assert!(c.contains("bm_ai_decide("));
    assert!(c.contains("bm_ai_answer("));
    assert!(c.contains("__bm_decode_validated_TicketReply("));
    assert!(c.contains("__bm_validate_TicketReply("));
    assert!(c.contains("Billing"));
    assert!(c.contains("json_schema") || c.contains("\\\"enum\\\""));

    check_c11_syntax(&c, "ai_program");
}

#[test]
fn recursive_enum_uses_arc_boxing_and_compiles_strict_c11() {
    let src = r#"
module demo.rec uses { io }

pub enum Expr {
    Num(Int),
    Add(Expr, Expr),
}

pub fn eval(e: Expr) -> Int {
    return match e {
        Expr::Num(n) => n,
        Expr::Add(l, r) => eval(l) + eval(r),
    };
}

pub fn main() -> Int {
    let e = Expr::Add(Expr::Num(10), Expr::Num(32));
    assert_eq(eval(e), 42);
    return 0;
}
"#;
    let checked = parse_and_check(src);
    let c = emit_c(
        &checked,
        &CodegenOptions {
            mode: EmitMode::AppBinary {
                ai_profile: None,
                emit_liveness: false,
                liveness_path: ".bitmunk/liveness.json".to_string(),
            },
            emit_line_directives: false,
        },
    )
    .expect("emit_c recursive enum");

    assert!(c.contains("bm_arc_alloc"), "recursive enum must use bm_arc_alloc");
    assert!(c.contains("bm_arc_release"), "recursive enum must use bm_arc_release");
    assert!(c.contains("__bm_drop_Expr"), "recursive enum must emit drop callback");
    assert!(
        c.contains("int64_t __bm_mres_"),
        "match returning Int must store result in int64_t temp, not BM_UNIT"
    );

    check_c11_syntax(&c, "recursive_enum");
}

#[test]
fn where_clauses_defer_lifo_and_try_unwind_compile_strict_c11() {
    let src = r#"
module demo.contracts uses { io }

pub type Pct = Int where self >= 0 && self <= 100

pub struct Range {
    pub lo: Int,
    pub hi: Int,
} where self.hi >= self.lo

pub fn maybe_fail(flag: Bool) -> Result<Int, Str> {
    if flag {
        return Err("boom");
    }
    return Ok(7);
}

pub fn run(flag: Bool, raw: Str) -> Result<Int, Str> {
    defer {
        println("first_registered_runs_last");
    }
    defer {
        println("second_registered_runs_first");
    }
    let decoded = Json.decode_validated<Range>(raw)?;
    let n = maybe_fail(flag)?;
    return Ok(decoded.hi - decoded.lo + n);
}

pub fn main() -> Int {
    let r = run(false, "{\"lo\":1,\"hi\":5}");
    match r {
        Ok(v) => assert_eq(v, 11),
        Err(e) => eprintln(e),
    }
    return 0;
}
"#;
    let checked = parse_and_check(src);
    let c = emit_c(
        &checked,
        &CodegenOptions {
            mode: EmitMode::AppBinary {
                ai_profile: None,
                emit_liveness: true,
                liveness_path: ".bitmunk/liveness.json".to_string(),
            },
            emit_line_directives: true,
        },
    )
    .expect("emit_c where+defer+try");

    let first_pos = c
        .find("first_registered_runs_last")
        .expect("defer 1 missing");
    let second_pos = c
        .find("second_registered_runs_first")
        .expect("defer 2 missing");
    assert!(
        second_pos < first_pos,
        "defers must unwind in strict LIFO order"
    );
    assert!(c.contains("__bm_validate_Range("));
    assert!(c.contains("__bm_validate_Pct("));
    assert!(c.contains("__bm_decode_validated_Range("));

    check_c11_syntax(&c, "where_defer_try");
}

#[test]
fn par_par_map_race_and_tagged_interp_compile_strict_c11() {
    let src = r#"
module demo.conc uses { io }

pub fn double_val(x: Int) -> Int {
    return x * 2;
}

pub fn main() -> Int {
    let base = 5;
    let both = par {
        a: double_val(base),
        b: base + 10,
    } timeout(2s);

    let items = [1, 2, 3, 4];
    let mapped = par_map(items, limit: 2, timeout: 1s, fn(x: Int) -> Int {
        return x * 3;
    });

    let fastest = race {
        double_val(1),
        double_val(2),
    } timeout(500ms);

    let q = sql"SELECT * FROM t WHERE a = {both.a} AND f = {fastest}";
    assert_eq(mapped.len(), 4);
    println(q);
    return 0;
}
"#;
    let checked = parse_and_check(src);
    let c = emit_c(
        &checked,
        &CodegenOptions {
            mode: EmitMode::AppBinary {
                ai_profile: None,
                emit_liveness: true,
                liveness_path: ".bitmunk/liveness.json".to_string(),
            },
            emit_line_directives: false,
        },
    )
    .expect("emit_c concurrency");

    assert!(c.contains("bm_par_run("));
    assert!(c.contains("bm_par_map_run("));
    assert!(c.contains("bm_race_run("));
    assert!(c.contains("BmInterp"));
    assert!(c.contains("arg_tainted") || c.contains("_taint"));

    check_c11_syntax(&c, "concurrency");
}

#[test]
fn test_binary_mode_emits_mocks_live_ai_skip_and_json_report() {
    let src = r#"
module demo.tests uses { ai.decide, ai.answer, io }

pub enum Queue {
    Billing,
    Support,
}

pub fn classify(msg: Str) -> Result<Queue, Str> {
    let d = decide<Queue>(msg, "Which queue?")?;
    return Ok(d.value);
}

test "mocked classify" with mock {
    decide<Queue> => Queue::Billing,
    answer<Str> => "ok",
} {
    let q = classify("double billed");
    match q {
        Ok(v) => assert(v == Queue::Billing),
        Err(e) => assert(false),
    }
    let a = answer<Str>("ctx", "prompt");
    match a {
        Ok(s) => assert_eq(s, "ok"),
        Err(e) => assert(false),
    }
}

@live_ai
test "live classify" {
    let q = classify("password reset");
    match q {
        Ok(v) => assert(v == Queue::Support || v == Queue::Billing),
        Err(e) => assert(false),
    }
}
"#;
    let checked = parse_and_check(src);
    let c_offline = emit_c(
        &checked,
        &CodegenOptions {
            mode: EmitMode::TestBinary { live_ai: false },
            emit_line_directives: false,
        },
    )
    .expect("emit_c test binary offline");

    assert!(c_offline.contains("bm_ai_mock_begin();"));
    assert!(c_offline.contains("bm_ai_mock_register_decide("));
    assert!(c_offline.contains("bm_ai_mock_register_answer("));
    assert!(c_offline.contains("bm_ai_mock_end();"));
    assert!(c_offline.contains("\\\"status\\\":\\\"skipped\\\""));
    assert!(c_offline.contains(", 1);"), "is_test_run must be 1");

    check_c11_syntax(&c_offline, "test_binary_offline");

    let c_live = emit_c(
        &checked,
        &CodegenOptions {
            mode: EmitMode::TestBinary { live_ai: true },
            emit_line_directives: false,
        },
    )
    .expect("emit_c test binary live");
    assert!(!c_live.contains("\\\"status\\\":\\\"skipped\\\""));
    check_c11_syntax(&c_live, "test_binary_live");
}

#[test]
fn app_binary_strips_tests_and_maps_stdlib_builtins() {
    let src = r#"
module demo.std uses { io, fs, env, net, crypto }

pub fn helper() -> Int {
    let args = env.args();
    let _n = args.len();
    let _exists = fs.exists("/tmp/no_such_file");
    let _h = crypto.argon2_hash("pw");
    let _ok = match _h {
        Ok(hash) => crypto.argon2_verify("pw", hash),
        Err(_e) => false,
    };
    let _u = Uuid.v4();
    let _l = List.new();
    let _m = Map.new();
    let _s = Set.new();
    let sb = StrBuf.new();
    sb.push("hi");
    let _out = sb.finish();
    let _g = http.get("http://127.0.0.1:1/");
    let _p = http.post_json("http://127.0.0.1:1/", "{}");
    return 1;
}

test "must be stripped in app binary" {
    assert_eq(helper(), 1);
}

pub fn main() -> Int {
    return helper() - 1;
}
"#;
    let checked = parse_and_check(src);
    let c = emit_c(
        &checked,
        &CodegenOptions {
            mode: EmitMode::AppBinary {
                ai_profile: None,
                emit_liveness: true,
                liveness_path: ".bitmunk/liveness.json".to_string(),
            },
            emit_line_directives: false,
        },
    )
    .expect("emit_c app binary");

    assert!(
        !c.contains("must be stripped in app binary"),
        "AppBinary must strip all test blocks"
    );
    assert!(c.contains("bm_cli_args()"));
    assert!(c.contains("bm_fs_exists("));
    assert!(c.contains("bm_crypto_argon2_hash("));
    assert!(c.contains("bm_http_post_json("));
    assert!(c.contains(", 0);"), "AppBinary is_test_run must be 0");

    check_c11_syntax(&c, "app_binary_std");
}

#[test]
fn http_serve_and_str_conversions_emit_valid_c11() {
    let src = r#"
module demo.srv uses { net }

pub fn handle_req(method: Str, path: Str, body: Str) -> Str {
    return method + " " + path + " " + body;
}

pub fn format_meta(amount: Decimal, id: Uuid) -> Str {
    return Str.from_decimal(amount) + ":" + Str.from_uuid(id);
}

pub fn main() -> Int {
    let _meta = format_meta(19.99d, Uuid.v4());
    let res = http.serve("0.0.0.0", 8080, handle_req);
    return match res {
        Ok(_) => 0,
        Err(_e) => 1,
    };
}
"#;
    let checked = parse_and_check(src);
    let c = emit_c(
        &checked,
        &CodegenOptions {
            mode: EmitMode::AppBinary {
                ai_profile: None,
                emit_liveness: false,
                liveness_path: ".bitmunk/liveness.json".to_string(),
            },
            emit_line_directives: false,
        },
    )
    .expect("emit_c http.serve");

    assert!(c.contains("bm_http_serve("));
    assert!(c.contains("__bm_http_srv_"));
    assert!(c.contains("bm_dec_to_str("));
    assert!(c.contains("bm_uuid_to_str("));
    check_c11_syntax(&c, "http_serve_and_conv");
}

#[test]
fn liveness_cov_sites_follow_exact_label_convention() {
    let src = r#"
module cov.mod uses { io }

pub fn branchy(x: Int) -> Int {
    if x > 0 {
        return 1;
    }
    return 0;
}

pub fn main() -> Int {
    println("hi");
    return branchy(1);
}
"#;
    let checked = parse_and_check(src);
    let c = emit_c(
        &checked,
        &CodegenOptions {
            mode: EmitMode::AppBinary {
                ai_profile: None,
                emit_liveness: true,
                liveness_path: ".bitmunk/liveness.json".to_string(),
            },
            emit_line_directives: false,
        },
    )
    .expect("emit_c liveness");

    assert!(c.contains("static _Atomic uint64_t __bm_cov_counters["));
    assert!(c.contains("static const BmCovSite __bm_cov_sites["));
    assert!(c.contains("atomic_fetch_add_explicit(&counters[id], 1ULL, memory_order_relaxed)"));
    assert!(c.contains("\"fn:") || c.contains("cov.mod::branchy"));
    check_c11_syntax(&c, "liveness");
}

#[test]
fn untrusted_secret_and_argon2_hash_match_sema_and_compile_strict_c11() {
    let src = r#"
module sec.builtins uses { io, crypto, secret.expose }

pub struct Payload {
    pub name: Str,
    pub count: Int,
} where self.count > 0

pub fn check_untrusted_new_wrap_and_validate(raw: Str) -> Result<Str, Str> {
    let u1: Untrusted<Str> = Untrusted.new(raw);
    let u2 = Untrusted.wrap(raw);
    let _c1 = Untrusted.validate(u1)?;
    let prefix = "ok";
    let c2 = Untrusted.validate(u2, fn(v: Str) -> Bool {
        return v != "" && prefix == "ok";
    })?;
    return Ok(c2);
}

pub fn check_untrusted_json_decode(raw: Untrusted<Str>) -> Result<Payload, Str> {
    let p = Json.decode_validated<Payload>(raw)?;
    return Ok(p);
}

pub fn check_secret_new_and_expose(raw: Str, extra: Int) -> Int {
    let s: Secret<Str> = Secret.new(raw);
    let n = Secret.expose(s, fn(plain: Str) -> Int {
        return plain.len() + extra;
    });
    let plain_one = Secret.expose(s);
    return n + plain_one.len();
}

pub fn check_argon2_hash(pwd: Str) -> Result<Str, Str> {
    let h = crypto.argon2_hash(pwd)?;
    return Ok(h);
}

pub fn check_secret_expose_untyped_closure(raw: Str) -> Int {
    let s = Secret.new("token");
    return Secret.expose(s, fn(plain: Str) {
        plain.len() + raw.len()
    });
}

pub fn main() -> Int {
    let _a = check_untrusted_new_wrap_and_validate("hi");
    let _b = check_untrusted_json_decode(Untrusted.new("{\"name\":\"x\",\"count\":1}"));
    let _c = check_secret_new_and_expose("pw", 1);
    let _d = check_argon2_hash("pw");
    let _e = check_secret_expose_untyped_closure("x");
    return 0;
}
"#;
    let checked = parse_and_check(src);
    let c = emit_c(
        &checked,
        &CodegenOptions {
            mode: EmitMode::AppBinary {
                ai_profile: None,
                emit_liveness: false,
                liveness_path: ".bitmunk/liveness.json".to_string(),
            },
            emit_line_directives: false,
        },
    )
    .expect("emit_c security builtins");

    assert!(c.contains("BmUntrusted_"), "expected BmUntrusted_ struct");
    assert!(c.contains("BmSecret_"), "expected BmSecret_ struct");
    assert!(c.contains("__bm_expose_fn_"), "expected hoisted Secret.expose closure");
    assert!(c.contains("__bm_uval_pred_fn_"), "expected hoisted Untrusted.validate predicate");
    assert!(c.contains("bm_crypto_argon2_hash("), "expected bm_crypto_argon2_hash call");
    assert!(c.contains("__bm_decode_validated_"), "expected decode_validated call");
    check_c11_syntax(&c, "untrusted_secret_argon2");
}

#[test]
fn if_branch_type_match_divergence_and_defer_before_ensures_compile_strict_c11() {
    let src = r#"
module flow.fixes uses { io }

pub struct Order {
    pub price: Decimal,
    pub qty: Int,
}

pub fn compute_if_decimal_in_result(o: Order) -> Result<Decimal, Str> {
    let sub = if o.qty == 1 {
        o.price
    } else if o.qty == 2 {
        o.price + o.price
    } else {
        o.price + o.price + o.price
    };
    if o.qty <= 0 {
        return Err("bad qty");
    }
    return Ok(sub);
}

pub fn select_str_in_int_fn(items: List<Str>) -> Int {
    let chosen = if items.len() > 0 {
        items[0]
    } else {
        "fallback"
    };
    return chosen.len();
}

pub fn match_diverging_arms(r: Result<Int, Str>) -> Result<Int, Str> {
    let v = match r {
        Ok(x) => x,
        Err(e) => {
            return Err(e);
        },
    };
    let r2: Result<Int, Str> = Ok(v);
    let w = match r2 {
        Ok(y) => y + 1,
        Err(e) => {
            return Err(e);
        },
    };
    return Ok(w);
}

pub fn defer_before_ensures_on_return(x: Int) -> Int
    ensures result >= 0
{
    defer {
        println("cleanup");
    }
    if x < 0 {
        return 0;
    }
    return x;
}

pub fn main() -> Int {
    let _a = compute_if_decimal_in_result(Order { price: 10.00d, qty: 2 });
    let _b = select_str_in_int_fn(["hi"]);
    let _c = match_diverging_arms(Ok(5));
    return defer_before_ensures_on_return(1);
}
"#;
    let checked = parse_and_check(src);
    let c = emit_c(
        &checked,
        &CodegenOptions {
            mode: EmitMode::AppBinary {
                ai_profile: None,
                emit_liveness: false,
                liveness_path: ".bitmunk/liveness.json".to_string(),
            },
            emit_line_directives: false,
        },
    )
    .expect("emit_c flow fixes");

    let fn_start = c
        .find("defer_before_ensures_on_return")
        .expect("find defer_before_ensures_on_return");
    let fn_slice = &c[fn_start..];
    let cleanup_pos = fn_slice.find("cleanup").expect("find defer cleanup");
    let ensures_pos = fn_slice
        .find("postcondition (ensures) failed")
        .expect("find ensures check");
    assert!(
        cleanup_pos < ensures_pos,
        "defer must run before ensures on explicit return"
    );

    assert!(
        !c.contains(" = BM_UNIT;"),
        "diverging match/if arms must not assign BM_UNIT to non-unit result temp"
    );
    check_c11_syntax(&c, "flow_fixes");
}

