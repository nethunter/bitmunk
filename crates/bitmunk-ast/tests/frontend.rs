use bitmunk_ast::*;

#[test]
fn rejects_line_prose_comment() {
    let err = parse("fn main() { // hello\n return 0; }", 0).unwrap_err();
    assert!(
        matches!(err, ParseError::Lex(LexError::ProseCommentBanned { .. })),
        "expected ProseCommentBanned, got {err:?}"
    );
    let rendered = err.to_string();
    assert!(rendered.contains("banned"), "message was: {rendered}");
}

#[test]
fn rejects_block_prose_comment() {
    let err = parse("/* prose comment */ fn main() {}", 0).unwrap_err();
    assert!(
        matches!(err, ParseError::Lex(LexError::ProseCommentBanned { .. })),
        "expected ProseCommentBanned, got {err:?}"
    );
}

#[test]
fn allows_double_slash_inside_string_literal() {
    let module = parse(
        r#"fn url() -> Str { return "https://example.com/*not-comment*/"; }"#,
        0,
    )
    .expect("comment markers inside string literals must be allowed");
    assert_eq!(module.items.len(), 1);
}

#[test]
fn lexes_decimals_and_durations_and_tagged_strings() {
    let src = r#"
        let price = 12.34d;
        let wait_ms = 100ms;
        let wait_s = 5s;
        let wait_m = 2m;
        let q = sql"SELECT * FROM users WHERE id = {user.id} AND name = {format("hi {x}")}";
    "#;
    let tokens = lex(src, 0).expect("should lex cleanly");
    assert!(tokens
        .iter()
        .any(|t| matches!(&t.kind, TokenKind::DecimalLit(d) if d == "12.34")));
    assert!(tokens
        .iter()
        .any(|t| matches!(&t.kind, TokenKind::DurationLit(100_000_000))));
    assert!(tokens
        .iter()
        .any(|t| matches!(&t.kind, TokenKind::DurationLit(5_000_000_000))));
    assert!(tokens
        .iter()
        .any(|t| matches!(&t.kind, TokenKind::DurationLit(120_000_000_000))));
    assert!(tokens.iter().any(|t| matches!(
        &t.kind,
        TokenKind::TaggedStr { tag, segments } if tag == "sql" && segments.len() == 4
    )));
}

#[test]
fn parses_module_header_imports_types_structs_enums_traits_impls_extern() {
    let src = r#"
module app.billing uses { net, fs, ai, clock }

import std.json
import std.io.{println, eprintln}
import core.auth as auth_mod

@desc("Positive percentage between 0 and 100")
pub type Pct = Int where self >= 0 && self <= 100

pub struct DateRange {
    pub start: Int,
    pub end: Int,
} where self.end >= self.start

pub struct Pair<A, B> {
    first: A,
    second: B,
}

@intent("Represents an arithmetic AST node")
pub enum Expr {
    @desc("Integer constant")
    Lit(Int),
    @desc("Binary addition")
    Add(Expr, Expr),
    Named { label: Str, value: Decimal },
}

pub enum Queue {
    @desc("Billing and invoice inquiries")
    Billing,
    @desc("Technical support requests")
    Support,
}

pub trait Summarizable {
    fn summarize(self) -> Str;
}

impl Summarizable for Expr {
    fn summarize(self) -> Str {
        return match self {
            Expr::Lit(n) => "lit",
            Expr::Add(l, r) => "add",
            Expr::Named { label, value } => label,
        };
    }
}

extern "C" {
    fn bm_sleep_ms(ms: Int);
    fn bm_custom(x: Int) -> Int;
}
"#;

    let module = parse(src, 1).expect("should parse full module declarations");
    let header = module.header.as_ref().expect("module header missing");
    assert_eq!(header.path, vec!["app", "billing"]);
    assert_eq!(header.uses.len(), 4);
    assert_eq!(module.items.len(), 11);

    // Ensure JSON serialization round-trips cleanly.
    let json = serde_json::to_string(&module).expect("serialize AST");
    let decoded: Module = serde_json::from_str(&json).expect("deserialize AST");
    assert_eq!(decoded, module);
}

#[test]
fn parses_contracts_ai_primitives_concurrency_and_statements() {
    let src = r#"
@intent("Triage a support ticket using AI and structured concurrency")
pub fn triage<T>(ticket: Ticket, items: List<Int>) -> Result<Str, Str>
    requires ticket.id > 0
    ensures true
{
    let decoded = Json.decode_validated<Ticket>(ticket.raw)?;
    let q = decide<Queue>(decoded, "Which queue owns this ticket?")?;
    let draft = answer<Str>(decoded, "Draft a brief response.")?;

    let both = par {
        route: decide<Queue>(decoded, "Route?"),
        summary: answer<Str>(decoded, "Summarize?"),
    } timeout(5s);

    let mapped = par_map(items, limit: 4, timeout: 100ms, fn(x: Int) -> Int {
        return x * 2;
    });

    let fastest = race {
        fast_path(ticket),
        slow_path(ticket),
    } timeout(2m);

    defer {
        cleanup(ticket);
    }

    let safe_sql = sql"SELECT * FROM tickets WHERE id = {ticket.id} AND q = {draft}";
    let mut acc = 0;
    for item in mapped {
        if item < 10 && item > 0 {
            acc = acc + item;
        } else if item == 0 {
            continue;
        } else {
            break;
        }
    }

    let mut i = 0;
    while i < 3 {
        i = i + 1;
    }

    let obj = Ticket { id: 1, raw: safe_sql };
    let generic_obj = Box<Int> { value: acc };
    let tup = (obj, generic_obj, fastest, both);
    let _check = foo<Int>(acc);
    return Ok(draft);
}
"#;
    let module = parse(src, 2).expect("should parse triage function");
    assert_eq!(module.items.len(), 1);
    let Item::Fn(f) = &module.items[0] else {
        panic!("expected fn item");
    };
    assert_eq!(f.sig.name, "triage");
    assert_eq!(f.sig.requires.len(), 1);
    assert_eq!(f.sig.ensures.len(), 1);
    assert_eq!(f.sig.type_params.len(), 1);
}

#[test]
fn parses_tests_with_mocks_and_attributes_before_or_after_name() {
    let src = r#"
@live_ai
test "live routing works" {
    let r = decide<Queue>("double charge", "Which queue?")?;
    assert(r == Queue::Billing);
}

test "mocked routing works" @allow_untested with mock {
    decide<Queue> => Queue::Billing,
    answer<Str> => "Refund initiated.",
} {
    let q = decide<Queue>("double charge", "Which queue?")?;
    let a = answer<Str>("double charge", "Draft reply")?;
    let price = 19.99d;
    assert(q == Queue::Billing && a != "" && price > 0d);
}
"#;
    let module = parse(src, 3).expect("should parse tests with mocks");
    assert_eq!(module.items.len(), 2);
    let Item::Test(t1) = &module.items[0] else {
        panic!("expected test 1");
    };
    assert_eq!(t1.attrs[0].name, "live_ai");
    assert!(t1.mocks.is_empty());

    let Item::Test(t2) = &module.items[1] else {
        panic!("expected test 2");
    };
    assert_eq!(t2.attrs[0].name, "allow_untested");
    assert_eq!(t2.mocks.len(), 2);
    assert_eq!(t2.mocks[0].kind, MockKind::Decide);
    assert_eq!(t2.mocks[1].kind, MockKind::Answer);
}

#[test]
fn distinguishes_less_than_from_generic_turbofish() {
    let cmp_expr = parse_expr_str("a < b && c > d", 0).expect("comparison");
    assert!(matches!(cmp_expr, Expr::Binary { op: BinOp::And, .. }));

    let call_expr = parse_expr_str("parse<Ticket>(raw)", 0).expect("generic call");
    match call_expr {
        Expr::Call { type_args, args, .. } => {
            assert_eq!(type_args.len(), 1);
            assert_eq!(args.len(), 1);
        }
        other => panic!("expected generic Call, got {other:?}"),
    }

    let method_expr =
        parse_expr_str("Json.decode_validated<Ticket>(raw)?", 0).expect("generic method call");
    match method_expr {
        Expr::Try { expr, .. } => match *expr {
            Expr::MethodCall {
                method,
                type_args,
                args,
                ..
            } => {
                assert_eq!(method, "decode_validated");
                assert_eq!(type_args.len(), 1);
                assert_eq!(args.len(), 1);
            }
            other => panic!("expected MethodCall, got {other:?}"),
        },
        other => panic!("expected Try, got {other:?}"),
    }

    let range_expr = parse_expr_str("0..10", 0).expect("range");
    assert!(matches!(range_expr, Expr::Range { .. }));
}

#[test]
fn tagged_string_interpolation_offset_in_fn() {
    let src = r#"fn f(foo: Int) -> Str { return sql"x = {foo + 1}"; }"#;
    let module = parse(src, 42).expect("parse");
    let Item::Fn(f) = &module.items[0] else {
        panic!("expected fn");
    };
    let Stmt::Return {
        value: Some(Expr::TaggedStr { parts, .. }),
        ..
    } = &f.body.stmts[0]
    else {
        panic!("expected tagged str return");
    };
    let TaggedInterpPart::Expr(Expr::Binary { lhs, .. }) = &parts[1] else {
        panic!("expected binary expr in interpolation");
    };
    let span = lhs.span();
    assert_eq!(&src[span.start..span.end], "foo");
    assert_eq!(span.file_id, 42);
}

#[test]
fn structural_hash_is_alpha_invariant_and_sensitive_to_operators() {
    let src_a = r#"
        fn calc_tax(price: Int, rate: Int) -> Int {
            let subtotal = price * rate;
            let adjusted = subtotal + 10;
            return adjusted;
        }
    "#;
    let src_b = r#"
        @intent("Copy-pasted tax helper with renamed locals and different literal")
        fn compute_levy(amount: Int, pct: Int) -> Int {
            let tmp = amount * pct;
            let final_val = tmp + 99;
            return final_val;
        }
    "#;
    let src_c = r#"
        fn calc_discount(price: Int, rate: Int) -> Int {
            let subtotal = price * rate;
            let adjusted = subtotal - 10;
            return adjusted;
        }
    "#;

    let ma = parse(src_a, 0).unwrap();
    let mb = parse(src_b, 0).unwrap();
    let mc = parse(src_c, 0).unwrap();

    let (Item::Fn(fa), Item::Fn(fb), Item::Fn(fc)) = (&ma.items[0], &mb.items[0], &mc.items[0])
    else {
        panic!("expected fn items");
    };

    assert_eq!(
        structural_hash(fa),
        structural_hash(fb),
        "alpha-renamed copy-paste functions must produce identical hashes"
    );
    assert_ne!(
        structural_hash(fa),
        structural_hash(fc),
        "functions differing in operator (+ vs -) must produce different hashes"
    );
}

#[test]
fn structural_hash_respects_shadowing() {
    let src_a = r#"
        fn shadow_a(x: Int) -> Int {
            let x = x + 1;
            return x;
        }
    "#;
    let src_b = r#"
        fn shadow_b(a: Int) -> Int {
            let b = a + 1;
            return b;
        }
    "#;
    let ma = parse(src_a, 0).unwrap();
    let mb = parse(src_b, 0).unwrap();
    let (Item::Fn(fa), Item::Fn(fb)) = (&ma.items[0], &mb.items[0]) else {
        panic!("expected fn items");
    };
    assert_eq!(structural_hash(fa), structural_hash(fb));
}
