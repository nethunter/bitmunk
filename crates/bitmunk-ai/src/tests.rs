use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use indexmap::IndexMap;
use serde_json::{json, Value};

use crate::abi::{
    bm_str_to_string, string_to_bm_str, BmAnswerResult, BmDecisionQuestion, BmDecisionResult,
    BmFieldInfo, BmStr, BmTypeInfo, BmTypeKind, BmVariantInfo,
};
use crate::config::{AiConfig, AnswerDriverKind, DecideDriverKind, QwenMode};
use crate::router;
use crate::types::{DecisionQuestion, TypeSpec, VariantSpec};
use crate::{
    bm_ai_answer, bm_ai_answer_result_free, bm_ai_decide, bm_ai_decide_batch,
    bm_ai_decision_result_free, bm_ai_mock_begin, bm_ai_mock_end, bm_ai_mock_register_answer,
    bm_ai_mock_register_decide,
};

/// Serializes unit tests that mutate the process-global mock stack.
static MOCK_TEST_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug)]
struct RecordedRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: String,
}

struct MockServer {
    base_url: String,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
}

impl MockServer {
    fn spawn<F>(expected_requests: usize, handler: F) -> Self
    where
        F: Fn(&RecordedRequest) -> (u16, String) + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
        let addr = listener.local_addr().expect("local_addr");
        let base_url = format!("http://{addr}");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let reqs_clone = Arc::clone(&requests);
        let handler = Arc::new(handler);

        thread::spawn(move || {
            for _ in 0..expected_requests {
                let (mut stream, _) = match listener.accept() {
                    Ok(pair) => pair,
                    Err(_) => break,
                };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let req = read_http_request(&mut stream);
                let (status, resp_body) = handler(&req);
                reqs_clone.lock().unwrap().push(req);
                let reason = match status {
                    200 => "OK",
                    400 => "Bad Request",
                    403 => "Forbidden",
                    404 => "Not Found",
                    500 => "Internal Server Error",
                    _ => "Status",
                };
                let response = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp_body.len(),
                    resp_body
                );
                let _ = stream.write_all(response.as_bytes());
                let _ = stream.flush();
            }
        });

        Self { base_url, requests }
    }

    fn captured(&self) -> Vec<RecordedRequest> {
        self.requests.lock().unwrap().clone()
    }
}

fn read_http_request(stream: &mut impl Read) -> RecordedRequest {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end;
    loop {
        let n = stream.read(&mut chunk).expect("read request");
        if n == 0 {
            header_end = buf.len();
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
    }

    let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
    let mut lines = head.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let path = parts.next().unwrap_or("").to_string();

    let mut headers = HashMap::new();
    let mut content_length: usize = 0;
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            let vl = v.trim().to_string();
            if kl == "content-length" {
                content_length = vl.parse().unwrap_or(0);
            }
            headers.insert(kl, vl);
        }
    }

    while buf.len() - header_end < content_length {
        let n = stream.read(&mut chunk).expect("read request body");
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }

    let body_end = (header_end + content_length).min(buf.len());
    let body = String::from_utf8_lossy(&buf[header_end..body_end]).to_string();
    RecordedRequest {
        method,
        path,
        headers,
        body,
    }
}

fn queue_spec() -> TypeSpec {
    TypeSpec::choice(
        "Queue",
        vec![
            VariantSpec {
                name: "Billing".to_string(),
                doc: "Payment, refund, and invoice issues".to_string(),
                tag: 0,
                arity: 0,
            },
            VariantSpec {
                name: "Technical".to_string(),
                doc: "Outages, bugs, and API errors".to_string(),
                tag: 1,
                arity: 0,
            },
            VariantSpec {
                name: "Sales".to_string(),
                doc: "Pricing and enterprise upgrades".to_string(),
                tag: 2,
                arity: 0,
            },
        ],
    )
}

#[test]
fn laya_noul_choice_score_and_batch_coalescing() {
    let srv = MockServer::spawn(2, |req| {
        assert_eq!(req.method, "POST");
        assert_eq!(req.path, "/v1/systemone");
        let body: Value = serde_json::from_str(&req.body).expect("valid json");
        let qcount = body["questions"].as_object().unwrap().len();
        if qcount == 3 {
            // Coalesced batch for shared context!
            assert!(body["state"].is_object());
            assert!(body["questions"]["q0"].get("criteria").is_none());
            assert!(body["questions"]["q1"]["criteria"].is_object());
            let score_criteria = body["questions"]["q2"]["criteria"]
                .as_array()
                .expect("score criteria must be string array");
            assert_eq!(score_criteria.len(), 11);
            assert_eq!(score_criteria[0], "0");
            assert_eq!(score_criteria[10], "10");
            (
                200,
                json!({
                    "model": "laya-1.2",
                    "answers": {
                        "q0": {
                            "probability": 0.91,
                            "route": "auto"
                        },
                        "q1": {
                            "choice": "Technical",
                            "probabilities": {
                                "Billing": 0.05,
                                "Technical": 0.89,
                                "Sales": 0.06
                            },
                            "confidence": 0.89
                        },
                        "q2": {
                            "expected": 7.5,
                            "probabilities": {
                                "5": 0.2,
                                "8": 0.8
                            },
                            "confidence": 0.86
                        }
                    }
                })
                .to_string(),
            )
        } else {
            (
                200,
                json!({
                    "model": "laya-1.2",
                    "answers": {
                        "q0": {
                            "probability": 0.12,
                            "route": "review"
                        }
                    }
                })
                .to_string(),
            )
        }
    });

    let cfg = AiConfig {
        profile_name: "local".to_string(),
        decide_driver: DecideDriverKind::Laya,
        answer_driver: AnswerDriverKind::Qwen,
        laya_url: srv.base_url.clone(),
        laya_model: Some("laya-1.2".to_string()),
        ..AiConfig::default()
    };

    let ctx_a = r#"{"msg":"API returning 500 on checkout"}"#.to_string();
    let ctx_b = r#"{"msg":"Just saying hi"}"#.to_string();

    // Intentionally interleave ctx_a, ctx_b, ctx_a, ctx_a to verify coalescing AND ordering!
    let batch = vec![
        DecisionQuestion {
            target: TypeSpec::noul("bool"),
            context: ctx_a.clone(),
            question: "Is this urgent?".to_string(),
        },
        DecisionQuestion {
            target: TypeSpec::noul("bool"),
            context: ctx_b,
            question: "Is this urgent?".to_string(),
        },
        DecisionQuestion {
            target: queue_spec(),
            context: ctx_a.clone(),
            question: "Which queue?".to_string(),
        },
        DecisionQuestion {
            target: TypeSpec::score("Severity", 0.0, 10.0),
            context: ctx_a,
            question: "Severity score?".to_string(),
        },
    ];

    let out = router::decide_batch(&cfg, &batch);
    assert_eq!(out.len(), 4);
    assert_eq!(srv.captured().len(), 2, "must coalesce shared context into 1 batch call");

    assert!(out[0].ok);
    assert!((out[0].expected - 0.91).abs() < 1e-6);
    assert_eq!(out[0].choice_idx, 1);
    assert!(!out[0].route_review);
    assert_eq!(out[0].model_used, "laya-1.2");

    assert!(out[1].ok);
    assert!((out[1].expected - 0.12).abs() < 1e-6);
    assert_eq!(out[1].choice_idx, 0);
    assert!(out[1].route_review);

    assert!(out[2].ok);
    assert_eq!(out[2].choice_idx, 1); // Technical
    assert!((out[2].confidence - 0.89).abs() < 1e-6);
    assert!((out[2].probs["Technical"] - 0.89).abs() < 1e-6);

    assert!(out[3].ok);
    assert!((out[3].expected - 7.5).abs() < 1e-6);
    assert!((out[3].confidence - 0.86).abs() < 1e-6);
}

#[test]
fn gemini_decision_primary_endpoint() {
    let srv = MockServer::spawn(1, |req| {
        assert_eq!(req.path, "/v1beta/decisions");
        assert_eq!(
            req.headers.get("x-goog-api-key").map(|s| s.as_str()),
            Some("test-fake-key-123")
        );
        let body: Value = serde_json::from_str(&req.body).expect("valid json");
        assert_eq!(body["model"], "gemini-decision-2");
        assert_eq!(body["input"], "Please refund invoice #42");
        (
            200,
            json!({
                "model": "gemini-decision-2",
                "answers": {
                    "q0": {
                        "choice": "Billing",
                        "confidence": 0.96,
                        "probabilities": {
                            "Billing": 0.96,
                            "Technical": 0.02,
                            "Sales": 0.02
                        }
                    }
                }
            })
            .to_string(),
        )
    });

    let cfg = AiConfig {
        profile_name: "cloud".to_string(),
        decide_driver: DecideDriverKind::GeminiDecision,
        answer_driver: AnswerDriverKind::GeminiAnswer,
        gemini_base_url: srv.base_url.clone(),
        gemini_api_key: Some("test-fake-key-123".to_string()),
        ..AiConfig::default()
    };

    let res = router::decide(&cfg, &queue_spec(), "Please refund invoice #42", "Route ticket");
    assert!(res.ok, "err={}", res.err_msg);
    assert_eq!(res.choice_idx, 0);
    assert!((res.confidence - 0.96).abs() < 1e-6);
    assert_eq!(res.model_used, "gemini-decision-2");
}

#[test]
fn gemini_decision_fallback_on_404_and_403() {
    for status_code in [404u16, 403u16] {
        let srv = MockServer::spawn(2, move |req| {
            assert_eq!(
                req.headers.get("x-goog-api-key").map(|s| s.as_str()),
                Some("test-fake-key-fb")
            );
            if req.path == "/v1beta/decisions" {
                (status_code, json!({ "error": "endpoint unavailable" }).to_string())
            } else {
                assert_eq!(req.path, "/v1beta/models/gemini-3.8-flash:generateContent");
                let body: Value = serde_json::from_str(&req.body).expect("valid json");
                assert_eq!(
                    body["generationConfig"]["responseMimeType"],
                    "application/json"
                );
                assert!(body["generationConfig"]["responseJsonSchema"].is_object());
                let inner = json!({
                    "answers": {
                        "q0": {
                            "choice": "Sales",
                            "confidence": 0.92,
                            "probabilities": {
                                "Billing": 0.04,
                                "Technical": 0.04,
                                "Sales": 0.92
                            }
                        }
                    }
                });
                (
                    200,
                    json!({
                        "candidates": [{
                            "content": {
                                "parts": [{ "text": inner.to_string() }]
                            }
                        }]
                    })
                    .to_string(),
                )
            }
        });

        let cfg = AiConfig {
            profile_name: "cloud".to_string(),
            decide_driver: DecideDriverKind::GeminiDecision,
            answer_driver: AnswerDriverKind::GeminiAnswer,
            gemini_base_url: srv.base_url.clone(),
            gemini_api_key: Some("test-fake-key-fb".to_string()),
            strict_decisions_endpoint: false,
            ..AiConfig::default()
        };

        let res = router::decide(&cfg, &queue_spec(), "Need enterprise pricing", "Route ticket");
        assert!(res.ok, "status {status_code} err={}", res.err_msg);
        assert_eq!(res.choice_idx, 2); // Sales
        assert_eq!(res.model_used, "gemini-decision-fallback:gemini-3.8-flash");
        assert_eq!(srv.captured().len(), 2);
    }
}

#[test]
fn cascade_high_confidence_stays_local() {
    let laya = MockServer::spawn(1, |_req| {
        (
            200,
            json!({
                "model": "laya-local",
                "answers": {
                    "q0": {
                        "choice": "Billing",
                        "confidence": 0.93,
                        "probabilities": {
                            "Billing": 0.93,
                            "Technical": 0.05,
                            "Sales": 0.02
                        },
                        "route": "auto"
                    }
                }
            })
            .to_string(),
        )
    });
    let cloud = MockServer::spawn(0, |_req| (500, "should not be called".to_string()));

    let cfg = AiConfig {
        profile_name: "cascade".to_string(),
        decide_driver: DecideDriverKind::Cascade,
        answer_driver: AnswerDriverKind::GeminiAnswer,
        laya_url: laya.base_url.clone(),
        gemini_base_url: cloud.base_url.clone(),
        gemini_api_key: Some("test-cascade-key".to_string()),
        cascade_min_confidence: 0.80,
        ..AiConfig::default()
    };

    let res = router::decide(&cfg, &queue_spec(), "Invoice typo", "Route");
    assert!(res.ok);
    assert_eq!(res.choice_idx, 0);
    assert_eq!(res.model_used, "laya-local");
    assert_eq!(laya.captured().len(), 1);
    assert_eq!(cloud.captured().len(), 0);
}

#[test]
fn cascade_escalates_on_low_confidence_and_offline_laya() {
    // Case 1: low confidence on Laya escalates to Gemini.
    let laya_low = MockServer::spawn(1, |_req| {
        (
            200,
            json!({
                "model": "laya-local",
                "answers": {
                    "q0": {
                        "choice": "Billing",
                        "confidence": 0.55,
                        "probabilities": {
                            "Billing": 0.55,
                            "Technical": 0.45,
                            "Sales": 0.0
                        }
                    }
                }
            })
            .to_string(),
        )
    });
    let cloud_1 = MockServer::spawn(1, |_req| {
        (
            200,
            json!({
                "model": "gemini-decision-2",
                "answers": {
                    "q0": {
                        "choice": "Technical",
                        "confidence": 0.94,
                        "probabilities": {
                            "Billing": 0.04,
                            "Technical": 0.94,
                            "Sales": 0.02
                        }
                    }
                }
            })
            .to_string(),
        )
    });

    let cfg_low = AiConfig {
        profile_name: "cascade".to_string(),
        decide_driver: DecideDriverKind::Cascade,
        answer_driver: AnswerDriverKind::GeminiAnswer,
        laya_url: laya_low.base_url.clone(),
        gemini_base_url: cloud_1.base_url.clone(),
        gemini_api_key: Some("test-cascade-key".to_string()),
        cascade_min_confidence: 0.80,
        ..AiConfig::default()
    };

    let res = router::decide(&cfg_low, &queue_spec(), "Ambiguous ticket", "Route");
    assert!(res.ok);
    assert_eq!(res.choice_idx, 1);
    assert_eq!(res.model_used, "gemini-decision-2");
    assert_eq!(cloud_1.captured().len(), 1);

    // Case 2: offline Laya escalates to Gemini.
    let dead_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let dead_addr = dead_listener.local_addr().unwrap();
    drop(dead_listener);

    let cloud_2 = MockServer::spawn(1, |_req| {
        (
            200,
            json!({
                "model": "gemini-decision-2",
                "answers": {
                    "q0": {
                        "probability": 0.88,
                        "confidence": 0.88
                    }
                }
            })
            .to_string(),
        )
    });

    let cfg_off = AiConfig {
        profile_name: "cascade".to_string(),
        decide_driver: DecideDriverKind::Cascade,
        answer_driver: AnswerDriverKind::GeminiAnswer,
        laya_url: format!("http://{dead_addr}"),
        gemini_base_url: cloud_2.base_url.clone(),
        gemini_api_key: Some("test-cascade-key".to_string()),
        cascade_min_confidence: 0.80,
        timeout: Duration::from_millis(2000),
        ..AiConfig::default()
    };

    let res2 = router::decide(&cfg_off, &TypeSpec::noul("bool"), "Down!", "Is urgent?");
    assert!(res2.ok, "err={}", res2.err_msg);
    assert_eq!(res2.choice_idx, 1);
    assert_eq!(res2.model_used, "gemini-decision-2");
    assert_eq!(cloud_2.captured().len(), 1);
}

#[test]
fn qwen_openai_and_ollama_modes() {
    let schema = r#"{"type":"object","properties":{"summary":{"type":"string"}},"required":["summary"]}"#;
    let target = TypeSpec::structured("Ticket", false, schema);

    // OpenAI-compatible mode
    let openai_srv = MockServer::spawn(1, |req| {
        assert_eq!(req.path, "/v1/chat/completions");
        let body: Value = serde_json::from_str(&req.body).expect("valid json");
        assert_eq!(body["response_format"]["type"], "json_schema");
        assert_eq!(body["response_format"]["json_schema"]["strict"], true);
        assert_eq!(body["response_format"]["json_schema"]["name"], "Ticket");
        (
            200,
            json!({
                "model": "qwen2.5-coder",
                "choices": [{
                    "message": { "content": r#"{"summary":"billing refund"}"# }
                }]
            })
            .to_string(),
        )
    });

    let cfg_openai = AiConfig {
        profile_name: "local".to_string(),
        decide_driver: DecideDriverKind::Laya,
        answer_driver: AnswerDriverKind::Qwen,
        qwen_url: openai_srv.base_url.clone(),
        qwen_model: Some("qwen2.5-coder".to_string()),
        qwen_mode: QwenMode::OpenAi,
        ..AiConfig::default()
    };

    let ans1 = router::answer(&cfg_openai, &target, "ctx", "Summarize");
    assert!(ans1.ok, "err={}", ans1.err_msg);
    assert_eq!(ans1.raw_text, r#"{"summary":"billing refund"}"#);
    assert_eq!(ans1.model_used, "qwen2.5-coder");

    // Ollama /api/chat mode
    let ollama_srv = MockServer::spawn(1, |req| {
        assert_eq!(req.path, "/api/chat");
        let body: Value = serde_json::from_str(&req.body).expect("valid json");
        assert_eq!(body["stream"], false);
        assert!(body["format"].is_object());
        (
            200,
            json!({
                "model": "qwen2.5:7b",
                "message": { "content": r#"{"summary":"ollama ok"}"# }
            })
            .to_string(),
        )
    });

    let cfg_ollama = AiConfig {
        profile_name: "local".to_string(),
        decide_driver: DecideDriverKind::Laya,
        answer_driver: AnswerDriverKind::Qwen,
        qwen_url: ollama_srv.base_url.clone(),
        qwen_model: Some("qwen2.5:7b".to_string()),
        qwen_mode: QwenMode::Ollama,
        ..AiConfig::default()
    };

    let ans2 = router::answer(&cfg_ollama, &target, "ctx", "Summarize");
    assert!(ans2.ok, "err={}", ans2.err_msg);
    assert_eq!(ans2.raw_text, r#"{"summary":"ollama ok"}"#);
    assert_eq!(ans2.model_used, "qwen2.5:7b");
}

#[test]
fn gemini_answer_structured_json_schema() {
    let schema = r#"{"type":"object","properties":{"title":{"type":"string"},"priority":{"type":"integer"}},"required":["title","priority"]}"#;
    let target = TypeSpec::structured("Issue", false, schema);

    let srv = MockServer::spawn(1, |req| {
        assert_eq!(req.path, "/v1beta/models/gemini-3.8-flash:generateContent");
        assert_eq!(
            req.headers.get("x-goog-api-key").map(|s| s.as_str()),
            Some("test-answer-secret")
        );
        let body: Value = serde_json::from_str(&req.body).expect("valid json");
        assert_eq!(
            body["generationConfig"]["responseMimeType"],
            "application/json"
        );
        assert_eq!(
            body["generationConfig"]["responseJsonSchema"]["properties"]["priority"]["type"],
            "integer"
        );
        (
            200,
            json!({
                "candidates": [{
                    "content": {
                        "parts": [{ "text": r#"{"title":"Crash","priority":1}"# }]
                    }
                }]
            })
            .to_string(),
        )
    });

    let cfg = AiConfig {
        profile_name: "cloud".to_string(),
        decide_driver: DecideDriverKind::GeminiDecision,
        answer_driver: AnswerDriverKind::GeminiAnswer,
        gemini_base_url: srv.base_url.clone(),
        gemini_api_key: Some("test-answer-secret".to_string()),
        ..AiConfig::default()
    };

    let ans = router::answer(&cfg, &target, "App crashes on launch", "Extract issue");
    assert!(ans.ok, "err={}", ans.err_msg);
    assert_eq!(ans.raw_text, r#"{"title":"Crash","priority":1}"#);
    assert_eq!(ans.model_used, "gemini-3.8-flash");
}

#[test]
fn startup_validation_and_secret_redaction() {
    // Missing key fails loudly on cloud and cascade.
    let mut env = HashMap::new();
    env.insert("BITMUNK_AI_PROFILE".to_string(), "cloud".to_string());
    let cfg_cloud = AiConfig::from_env_map(&env, None).unwrap();
    let err = cfg_cloud.validate_startup().unwrap_err();
    assert!(err.contains("GEMINI_API_KEY"));

    // Local profile succeeds without Gemini key.
    env.insert("BITMUNK_AI_PROFILE".to_string(), "local".to_string());
    let cfg_local = AiConfig::from_env_map(&env, None).unwrap();
    assert!(cfg_local.validate_startup().is_ok());
    assert_eq!(cfg_local.laya_url, "http://127.0.0.1:8000");
    assert_eq!(cfg_local.qwen_url, "http://127.0.0.1:11434");

    // Redaction strips configured secret value completely.
    let secret = "SUPER_SECRET_DO_NOT_LEAK_XYZ";
    env.insert("BITMUNK_AI_PROFILE".to_string(), "cascade".to_string());
    env.insert("GEMINI_API_KEY".to_string(), secret.to_string());
    let cfg_sec = AiConfig::from_env_map(&env, None).unwrap();
    assert!(cfg_sec.validate_startup().is_ok());
    let leaked = format!("upstream rejected key={secret} invalid");
    let safe = cfg_sec.redact(&leaked);
    assert!(!safe.contains(secret));
    assert!(safe.contains("[REDACTED]"));

    // Compiled profile takes precedence over env override.
    env.insert("BITMUNK_AI_PROFILE".to_string(), "cloud".to_string());
    let cfg_compiled = AiConfig::from_env_map(&env, Some("local")).unwrap();
    assert_eq!(cfg_compiled.profile_name, "local");
}

#[test]
fn c_abi_mock_stack_fifo_and_nesting() {
    let _guard = MOCK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        bm_ai_mock_begin();

        let type_name = string_to_bm_str("Queue");
        let variants = [
            BmVariantInfo {
                name: string_to_bm_str("Billing"),
                doc: BmStr::empty(),
                tag: 0,
                arity: 0,
                payload_types: std::ptr::null(),
            },
            BmVariantInfo {
                name: string_to_bm_str("Tech"),
                doc: BmStr::empty(),
                tag: 1,
                arity: 0,
                payload_types: std::ptr::null(),
            },
        ];
        let ti = BmTypeInfo {
            name: type_name,
            kind: BmTypeKind::Enum,
            fields: std::ptr::null::<BmFieldInfo>(),
            fields_len: 0,
            variants: variants.as_ptr(),
            variants_len: 2,
            has_score_range: 0,
            score_min: 0.0,
            score_max: 0.0,
            json_schema: BmStr::empty(),
        };

        let mut probs1 = IndexMap::new();
        probs1.insert("Billing".to_string(), 0.9);
        let r1 = BmDecisionResult {
            ok: true,
            choice_idx: 0,
            confidence: 0.9,
            expected: 0.0,
            probs: crate::abi::probs_to_bm_map(&probs1),
            route_review: false,
            model_used: string_to_bm_str("mock-1"),
            err_msg: BmStr::empty(),
        };
        let r2 = BmDecisionResult {
            ok: true,
            choice_idx: 1,
            confidence: 0.85,
            expected: 1.0,
            probs: std::ptr::null_mut(),
            route_review: false,
            model_used: string_to_bm_str("mock-2"),
            err_msg: BmStr::empty(),
        };
        bm_ai_mock_register_decide(type_name, r1);
        bm_ai_mock_register_decide(type_name, r2);

        let a1 = BmAnswerResult {
            ok: true,
            raw_text: string_to_bm_str(r#"{"ok":true}"#),
            model_used: string_to_bm_str("mock-ans"),
            err_msg: BmStr::empty(),
        };
        bm_ai_mock_register_answer(type_name, a1);

        // Batch call pulls FIFO r1 then r2!
        let qs = [
            BmDecisionQuestion {
                target_type: &ti,
                question: string_to_bm_str("q1"),
                context: string_to_bm_str("c1"),
            },
            BmDecisionQuestion {
                target_type: &ti,
                question: string_to_bm_str("q2"),
                context: string_to_bm_str("c2"),
            },
        ];
        let mut outs = [
            BmDecisionResult {
                ok: false,
                choice_idx: -1,
                confidence: 0.0,
                expected: 0.0,
                probs: std::ptr::null_mut(),
                route_review: false,
                model_used: BmStr::empty(),
                err_msg: BmStr::empty(),
            };
            2
        ];
        bm_ai_decide_batch(qs.as_ptr(), 2, outs.as_mut_ptr());
        assert!(outs[0].ok);
        assert_eq!(outs[0].choice_idx, 0);
        assert_eq!(bm_str_to_string(outs[0].model_used), "mock-1");
        assert!(outs[1].ok);
        assert_eq!(outs[1].choice_idx, 1);
        assert_eq!(bm_str_to_string(outs[1].model_used), "mock-2");

        // Repeating single remaining mock returns r2 again cleanly.
        let mut third = bm_ai_decide(&ti, string_to_bm_str("c3"), string_to_bm_str("q3"));
        assert_eq!(third.choice_idx, 1);

        let mut ans = bm_ai_answer(&ti, string_to_bm_str("c"), string_to_bm_str("p"));
        assert!(ans.ok);
        assert_eq!(bm_str_to_string(ans.raw_text), r#"{"ok":true}"#);

        bm_ai_decision_result_free(&mut outs[0]);
        bm_ai_decision_result_free(&mut outs[1]);
        bm_ai_decision_result_free(&mut third);
        bm_ai_answer_result_free(&mut ans);

        bm_ai_mock_end();
    }
}

#[test]
fn gemini_decision_fallback_on_400_and_strict_mode() {
    // 400 indicating endpoint unavailable triggers fallback when strict is false.
    let srv_fb = MockServer::spawn(2, |req| {
        if req.path == "/v1beta/decisions" {
            (
                400,
                json!({ "error": "unsupported method decisions" }).to_string(),
            )
        } else {
            let inner = json!({
                "answers": {
                    "q0": {
                        "probability": 0.77,
                        "confidence": 0.77,
                        "probabilities": { "true": 0.77, "false": 0.23 }
                    }
                }
            });
            (
                200,
                json!({
                    "candidates": [{
                        "content": { "parts": [{ "text": inner.to_string() }] }
                    }]
                })
                .to_string(),
            )
        }
    });
    let cfg_fb = AiConfig {
        profile_name: "cloud".to_string(),
        decide_driver: DecideDriverKind::GeminiDecision,
        answer_driver: AnswerDriverKind::GeminiAnswer,
        gemini_base_url: srv_fb.base_url.clone(),
        gemini_api_key: Some("test-fake-key-400".to_string()),
        strict_decisions_endpoint: false,
        ..AiConfig::default()
    };
    let r = router::decide(&cfg_fb, &TypeSpec::noul("bool"), "ctx", "yes?");
    assert!(r.ok);
    assert_eq!(r.model_used, "gemini-decision-fallback:gemini-3.8-flash");
    assert_eq!(srv_fb.captured().len(), 2);

    // strict_decisions_endpoint=true disables fallback on 404.
    let srv_strict = MockServer::spawn(1, |_req| {
        (404, json!({ "error": "not found" }).to_string())
    });
    let cfg_strict = AiConfig {
        profile_name: "cloud".to_string(),
        decide_driver: DecideDriverKind::GeminiDecision,
        answer_driver: AnswerDriverKind::GeminiAnswer,
        gemini_base_url: srv_strict.base_url.clone(),
        gemini_api_key: Some("test-fake-key-strict".to_string()),
        strict_decisions_endpoint: true,
        ..AiConfig::default()
    };
    let r2 = router::decide(&cfg_strict, &TypeSpec::noul("bool"), "ctx", "yes?");
    assert!(!r2.ok);
    assert!(r2.err_msg.contains("404"));
    assert_eq!(srv_strict.captured().len(), 1);
}

#[test]
fn cascade_escalates_on_route_review_even_with_high_confidence() {
    let laya = MockServer::spawn(1, |_req| {
        (
            200,
            json!({
                "model": "laya-local",
                "answers": {
                    "q0": {
                        "probability": 0.95,
                        "confidence": 0.95,
                        "route": "review"
                    }
                }
            })
            .to_string(),
        )
    });
    let cloud = MockServer::spawn(1, |_req| {
        (
            200,
            json!({
                "model": "gemini-decision-2",
                "answers": {
                    "q0": {
                        "probability": 0.2,
                        "confidence": 0.85
                    }
                }
            })
            .to_string(),
        )
    });
    let cfg = AiConfig {
        profile_name: "cascade".to_string(),
        decide_driver: DecideDriverKind::Cascade,
        answer_driver: AnswerDriverKind::GeminiAnswer,
        laya_url: laya.base_url.clone(),
        gemini_base_url: cloud.base_url.clone(),
        gemini_api_key: Some("test-cascade-review".to_string()),
        cascade_min_confidence: 0.80,
        ..AiConfig::default()
    };
    let res = router::decide(&cfg, &TypeSpec::noul("bool"), "tricky case", "approve?");
    assert!(res.ok);
    assert_eq!(res.model_used, "gemini-decision-2");
    assert_eq!(res.choice_idx, 0);
    assert_eq!(cloud.captured().len(), 1);
}

#[test]
fn qwen_falls_back_to_ollama_on_404() {
    let srv = MockServer::spawn(2, |req| {
        if req.path == "/v1/chat/completions" {
            (404, json!({ "error": "not found" }).to_string())
        } else {
            assert_eq!(req.path, "/api/chat");
            (
                200,
                json!({
                    "model": "qwen2.5:ollama",
                    "message": { "content": "hello from ollama fallback" }
                })
                .to_string(),
            )
        }
    });
    let cfg = AiConfig {
        profile_name: "local".to_string(),
        decide_driver: DecideDriverKind::Laya,
        answer_driver: AnswerDriverKind::Qwen,
        qwen_url: srv.base_url.clone(),
        qwen_mode: QwenMode::OpenAi,
        ..AiConfig::default()
    };
    let out = router::answer(&cfg, &TypeSpec::text("Str"), "", "Say hi");
    assert!(out.ok, "err={}", out.err_msg);
    assert_eq!(out.raw_text, "hello from ollama fallback");
    assert_eq!(out.model_used, "qwen2.5:ollama");
    assert_eq!(srv.captured().len(), 2);
}

#[test]
fn gemini_decision_score_array_criteria_and_legend_rescaling() {
    // 1) Integer range 1..=5 sends ["1","2","3","4","5"] and rescales 0-based score via legend.
    let srv = MockServer::spawn(2, |req| {
        assert_eq!(req.path, "/v1beta/decisions");
        let body: Value = serde_json::from_str(&req.body).expect("valid json");
        let criteria = body["questions"]["q0"]["criteria"]
            .as_array()
            .expect("score criteria must be array");
        if criteria.len() == 5 {
            assert_eq!(
                criteria,
                &vec![json!("1"), json!("2"), json!("3"), json!("4"), json!("5")]
            );
            (
                200,
                json!({
                    "answers": {
                        "q0": {
                            "type": "score",
                            "confidence": 0.8138,
                            "score": 3.763482869261416,
                            "probabilities": {
                                "0": 0.002418450293296041,
                                "1": 0.0028084977777803684,
                                "2": 0.010755748387547259,
                                "3": 0.1969063394569648,
                                "4": 0.7871109640844116
                            },
                            "legend": {
                                "0": "1",
                                "1": "2",
                                "2": "3",
                                "3": "4",
                                "4": "5"
                            }
                        }
                    }
                })
                .to_string(),
            )
        } else {
            // Float range 0.0..=1.0 -> 11 evenly spaced string levels.
            assert_eq!(criteria.len(), 11);
            assert_eq!(criteria[0], "0");
            assert_eq!(criteria[5], "0.5");
            assert_eq!(criteria[10], "1");
            (
                200,
                json!({
                    "answers": {
                        "q0": {
                            "type": "score",
                            "confidence": 0.9,
                            "score": 7.0,
                            "probabilities": { "7": 1.0 },
                            "legend": {
                                "0": "0", "1": "0.1", "2": "0.2", "3": "0.3",
                                "4": "0.4", "5": "0.5", "6": "0.6", "7": "0.7",
                                "8": "0.8", "9": "0.9", "10": "1"
                            }
                        }
                    }
                })
                .to_string(),
            )
        }
    });

    let cfg = AiConfig {
        profile_name: "cloud".to_string(),
        decide_driver: DecideDriverKind::GeminiDecision,
        answer_driver: AnswerDriverKind::GeminiAnswer,
        gemini_base_url: srv.base_url.clone(),
        gemini_api_key: Some("test-score-key".to_string()),
        ..AiConfig::default()
    };

    let res = router::decide(
        &cfg,
        &TypeSpec::score("Urgency", 1.0, 5.0),
        "Checkout API down",
        "Rate severity 1..5",
    );
    assert!(res.ok, "err={}", res.err_msg);
    assert!((res.expected - 4.763483).abs() < 1e-4, "expected={}", res.expected);
    assert_eq!(res.choice_idx, 5);
    assert!((res.confidence - 0.8138).abs() < 1e-6);
    assert!((res.probs["5"] - 0.787111).abs() < 1e-5);
    assert!((res.probs["1"] - 0.002418).abs() < 1e-5);
    assert!(!res.probs.contains_key("0"));

    let res_float = router::decide(
        &cfg,
        &TypeSpec::score("Risk", 0.0, 1.0),
        "Suspicious transfer",
        "Rate risk 0..1",
    );
    assert!(res_float.ok, "err={}", res_float.err_msg);
    assert!((res_float.expected - 0.7).abs() < 1e-6);
    assert!((res_float.probs["0.7"] - 1.0).abs() < 1e-6);
}

#[test]
fn c_abi_mock_visible_across_worker_threads() {
    let _guard = MOCK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        bm_ai_mock_begin();

        let bool_name = string_to_bm_str("bool");
        let r_decide = BmDecisionResult {
            ok: true,
            choice_idx: 1,
            confidence: 0.93,
            expected: 0.93,
            probs: std::ptr::null_mut(),
            route_review: false,
            model_used: string_to_bm_str("mock-worker"),
            err_msg: BmStr::empty(),
        };
        bm_ai_mock_register_decide(bool_name, r_decide);

        let str_name = string_to_bm_str("Str");
        let r_answer = BmAnswerResult {
            ok: true,
            raw_text: string_to_bm_str("mocked across thread"),
            model_used: string_to_bm_str("mock-worker-ans"),
            err_msg: BmStr::empty(),
        };
        bm_ai_mock_register_answer(str_name, r_answer);

        let handles: Vec<_> = (0..4)
            .map(|_| {
                thread::spawn(|| {
                    let ti_bool = BmTypeInfo {
                        name: string_to_bm_str("bool"),
                        kind: BmTypeKind::Primitive,
                        fields: std::ptr::null::<BmFieldInfo>(),
                        fields_len: 0,
                        variants: std::ptr::null::<BmVariantInfo>(),
                        variants_len: 0,
                        has_score_range: 0,
                        score_min: 0.0,
                        score_max: 0.0,
                        json_schema: BmStr::empty(),
                    };
                    let mut d = bm_ai_decide(
                        &ti_bool,
                        string_to_bm_str("ctx"),
                        string_to_bm_str("urgent?"),
                    );
                    let d_ok = d.ok;
                    let d_idx = d.choice_idx;
                    let d_model = bm_str_to_string(d.model_used);
                    bm_ai_decision_result_free(&mut d);

                    let ti_str = BmTypeInfo {
                        name: string_to_bm_str("Str"),
                        kind: BmTypeKind::Primitive,
                        fields: std::ptr::null::<BmFieldInfo>(),
                        fields_len: 0,
                        variants: std::ptr::null::<BmVariantInfo>(),
                        variants_len: 0,
                        has_score_range: 0,
                        score_min: 0.0,
                        score_max: 0.0,
                        json_schema: BmStr::empty(),
                    };
                    let mut a = bm_ai_answer(
                        &ti_str,
                        string_to_bm_str("ctx"),
                        string_to_bm_str("summarize"),
                    );
                    let a_ok = a.ok;
                    let a_text = bm_str_to_string(a.raw_text);
                    bm_ai_answer_result_free(&mut a);

                    (d_ok, d_idx, d_model, a_ok, a_text)
                })
            })
            .collect();

        for h in handles {
            let (d_ok, d_idx, d_model, a_ok, a_text) = h.join().expect("worker joined");
            assert!(d_ok);
            assert_eq!(d_idx, 1);
            assert_eq!(d_model, "mock-worker");
            assert!(a_ok);
            assert_eq!(a_text, "mocked across thread");
        }

        bm_ai_mock_end();
        assert!(!crate::mock::is_mock_active());
    }
}
