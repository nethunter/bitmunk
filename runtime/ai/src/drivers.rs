use indexmap::IndexMap;
use reqwest::blocking::Client;
use reqwest::StatusCode;
use serde_json::{json, Map, Value};

use crate::config::{AiConfig, QwenMode};
use crate::types::{AnswerOutput, DecideKind, DecisionOutput, TypeSpec};

fn build_client(cfg: &AiConfig) -> Result<Client, String> {
    Client::builder()
        .timeout(cfg.timeout)
        .build()
        .map_err(|e| cfg.redact(&format!("failed to build HTTP client: {e}")))
}

fn parse_context_value(context: &str) -> Value {
    let trimmed = context.trim();
    if (trimmed.starts_with('{') && trimmed.ends_with('}'))
        || (trimmed.starts_with('[') && trimmed.ends_with(']'))
    {
        if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
            return v;
        }
    }
    Value::String(context.to_string())
}

fn format_score_level(val: f64) -> String {
    let cleaned = if val.abs() < 1e-9 { 0.0 } else { val };
    if (cleaned - cleaned.round()).abs() < 1e-9 {
        format!("{}", cleaned.round() as i64)
    } else {
        let s = format!("{cleaned:.4}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

fn build_score_criteria(target: &TypeSpec) -> Vec<String> {
    let (min, max) = target.effective_score_range();
    if !min.is_finite() || !max.is_finite() || max <= min {
        return vec!["0".to_string(), "1".to_string()];
    }
    let is_int_range = (min - min.round()).abs() < 1e-9 && (max - max.round()).abs() < 1e-9;
    if is_int_range {
        let min_i = min.round() as i64;
        let max_i = max.round() as i64;
        if let Some(span) = max_i.checked_sub(min_i) {
            if (2..=50).contains(&span) {
                return (min_i..=max_i).map(|i| i.to_string()).collect();
            }
        }
    }
    // Larger integer spans or continuous float ranges: 11 evenly spaced ordered levels (within 2..=255).
    const BUCKETS: usize = 10;
    (0..=BUCKETS)
        .map(|i| {
            let t = i as f64 / BUCKETS as f64;
            format_score_level(min + (max - min) * t)
        })
        .collect()
}

/// Build a question spec compatible with both Gemini `/v1beta/decisions` and Laya `/v1/systemone`:
/// - `noul`: `{"type":"noul","instructions":"..."}` (no `criteria`)
/// - `choice`: `{"type":"choice","instructions":"...","criteria":{"Variant":"desc",...}}`
/// - `score`: `{"type":"score","instructions":"...","criteria":["L1","L2",...]}` (2..=255 ordered levels)
fn build_question_spec(target: &TypeSpec, question: &str) -> Value {
    let mut q = Map::new();
    q.insert("instructions".to_string(), Value::String(question.to_string()));
    match target.decide_kind() {
        DecideKind::Noul => {
            q.insert("type".to_string(), Value::String("noul".to_string()));
        }
        DecideKind::Choice => {
            q.insert("type".to_string(), Value::String("choice".to_string()));
            let mut criteria = Map::new();
            for v in &target.variants {
                let desc = if v.doc.trim().is_empty() {
                    v.name.clone()
                } else {
                    v.doc.clone()
                };
                criteria.insert(v.name.clone(), Value::String(desc));
            }
            q.insert("criteria".to_string(), Value::Object(criteria));
        }
        DecideKind::Score => {
            q.insert("type".to_string(), Value::String("score".to_string()));
            let levels: Vec<Value> = build_score_criteria(target)
                .into_iter()
                .map(Value::String)
                .collect();
            q.insert("criteria".to_string(), Value::Array(levels));
        }
    }
    Value::Object(q)
}

fn parse_probs_map(val: Option<&Value>) -> IndexMap<String, f64> {
    let mut probs = IndexMap::new();
    if let Some(Value::Object(obj)) = val {
        for (k, v) in obj {
            if let Some(f) = v.as_f64() {
                probs.insert(k.clone(), f);
            }
        }
    }
    probs
}

fn top_prob_entry(probs: &IndexMap<String, f64>) -> Option<(&str, f64)> {
    probs
        .iter()
        .max_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal))
        .map(|(k, v)| (k.as_str(), *v))
}

fn parse_single_answer(
    target: &TypeSpec,
    ans: &Value,
    model_used: &str,
) -> Result<DecisionOutput, String> {
    if let Some(num) = ans.as_f64() {
        // Direct scalar shorthand for noul/score.
        return match target.decide_kind() {
            DecideKind::Noul => {
                let p = num.clamp(0.0, 1.0);
                let mut probs = IndexMap::new();
                probs.insert("true".to_string(), p);
                probs.insert("false".to_string(), (1.0 - p).clamp(0.0, 1.0));
                Ok(DecisionOutput {
                    ok: true,
                    choice_idx: if p >= 0.5 { 1 } else { 0 },
                    confidence: p.max(1.0 - p),
                    expected: p,
                    probs,
                    route_review: false,
                    model_used: model_used.to_string(),
                    err_msg: String::new(),
                })
            }
            DecideKind::Score => Ok(DecisionOutput {
                ok: true,
                choice_idx: 0,
                confidence: 1.0,
                expected: num,
                probs: IndexMap::new(),
                route_review: false,
                model_used: model_used.to_string(),
                err_msg: String::new(),
            }),
            DecideKind::Choice => Err("expected object answer for choice decision".to_string()),
        };
    }

    let obj = ans
        .as_object()
        .ok_or_else(|| "decision answer must be a JSON object".to_string())?;

    let route_review = obj
        .get("route")
        .and_then(|v| v.as_str())
        .map(|s| s.eq_ignore_ascii_case("review"))
        .unwrap_or(false)
        || obj
            .get("abstain")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
        || obj
            .get("route_review")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);

    let explicit_confidence = obj.get("confidence").and_then(|v| v.as_f64());
    let mut probs = parse_probs_map(obj.get("probabilities").or_else(|| obj.get("probs")));

    match target.decide_kind() {
        DecideKind::Noul => {
            let p = obj
                .get("probability")
                .or_else(|| obj.get("p"))
                .or_else(|| obj.get("noul"))
                .or_else(|| obj.get("expected"))
                .or_else(|| obj.get("value"))
                .or_else(|| obj.get("yes"))
                .and_then(|v| {
                    v.as_f64()
                        .or_else(|| v.as_bool().map(|b| if b { 1.0 } else { 0.0 }))
                })
                .or_else(|| probs.get("true").copied())
                .or_else(|| probs.get("yes").copied())
                .ok_or_else(|| "missing probability in noul decision answer".to_string())?;
            let p_clamped = p.clamp(0.0, 1.0);
            if probs.is_empty() {
                probs.insert("true".to_string(), p_clamped);
                probs.insert("false".to_string(), (1.0 - p_clamped).clamp(0.0, 1.0));
            }
            let confidence = explicit_confidence
                .unwrap_or_else(|| p_clamped.max(1.0 - p_clamped))
                .clamp(0.0, 1.0);
            Ok(DecisionOutput {
                ok: true,
                choice_idx: if p_clamped >= 0.5 { 1 } else { 0 },
                confidence,
                expected: p_clamped,
                probs,
                route_review,
                model_used: model_used.to_string(),
                err_msg: String::new(),
            })
        }
        DecideKind::Choice => {
            let explicit_choice = obj
                .get("choice")
                .or_else(|| obj.get("answer"))
                .or_else(|| obj.get("value"))
                .or_else(|| obj.get("top"))
                .or_else(|| obj.get("label"))
                .and_then(|v| v.as_str());
            let top = top_prob_entry(&probs);
            let chosen_key = explicit_choice
                .or_else(|| top.map(|(k, _)| k))
                .ok_or_else(|| "missing choice or probabilities in choice decision answer".to_string())?;
            let choice_idx = target
                .find_variant_index(chosen_key)
                .ok_or_else(|| {
                    format!(
                        "returned choice '{chosen_key}' does not match any variant of enum '{}'",
                        target.name
                    )
                })?;
            let confidence = explicit_confidence
                .or_else(|| probs.get(chosen_key).copied())
                .or_else(|| top.map(|(_, v)| v))
                .unwrap_or(1.0)
                .clamp(0.0, 1.0);
            Ok(DecisionOutput {
                ok: true,
                choice_idx,
                confidence,
                expected: choice_idx as f64,
                probs,
                route_review,
                model_used: model_used.to_string(),
                err_msg: String::new(),
            })
        }
        DecideKind::Score => {
            let legend = obj.get("legend").and_then(|v| v.as_object());
            let raw_score = obj
                .get("expected")
                .or_else(|| obj.get("score"))
                .or_else(|| obj.get("value"))
                .and_then(|v| v.as_f64());

            if let Some(leg) = legend {
                let mut remapped = IndexMap::new();
                for (k, p) in &probs {
                    let label = leg
                        .get(k)
                        .and_then(|v| v.as_str())
                        .unwrap_or(k.as_str());
                    remapped.insert(label.to_string(), *p);
                }
                probs = remapped;
            }

            let expected = if let Some(leg) = legend {
                // Weighted expectation using legend label values (e.g. {"0":"1","1":"2",...}).
                let mut sum_w = 0.0;
                let mut sum_p = 0.0;
                for (label, p) in &probs {
                    if let Ok(x) = label.parse::<f64>() {
                        sum_w += x * p;
                        sum_p += p;
                    }
                }
                if sum_p > 0.0 {
                    Some(sum_w / sum_p)
                } else {
                    raw_score.map(|s| {
                        let (min, max) = target.effective_score_range();
                        if leg.len() >= 2 && min.is_finite() && max.is_finite() && max > min {
                            min + (s / (leg.len() as f64 - 1.0)) * (max - min)
                        } else {
                            s
                        }
                    })
                }
            } else {
                raw_score.or_else(|| {
                    // Weighted expectation from numeric probability keys if present.
                    let mut sum_w = 0.0;
                    let mut sum_p = 0.0;
                    for (k, p) in &probs {
                        if let Ok(x) = k.parse::<f64>() {
                            sum_w += x * p;
                            sum_p += p;
                        }
                    }
                    if sum_p > 0.0 {
                        Some(sum_w / sum_p)
                    } else {
                        None
                    }
                })
            }
            .ok_or_else(|| "missing expected score in score decision answer".to_string())?;
            let confidence = explicit_confidence
                .or_else(|| top_prob_entry(&probs).map(|(_, v)| v))
                .unwrap_or(1.0)
                .clamp(0.0, 1.0);
            Ok(DecisionOutput {
                ok: true,
                choice_idx: expected.round() as i32,
                confidence,
                expected,
                probs,
                route_review,
                model_used: model_used.to_string(),
                err_msg: String::new(),
            })
        }
    }
}

fn parse_batch_answers(
    targets: &[&TypeSpec],
    body: &Value,
    default_model: &str,
) -> Vec<DecisionOutput> {
    let model_used = body
        .get("model")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(default_model);

    let answers_container = body
        .get("answers")
        .or_else(|| body.get("decisions"))
        .or_else(|| body.get("results"));

    let mut outputs = Vec::with_capacity(targets.len());
    for (i, target) in targets.iter().enumerate() {
        let qkey = format!("q{i}");
        let ans_opt = match answers_container {
            Some(Value::Object(map)) => map.get(&qkey),
            Some(Value::Array(arr)) => arr.get(i),
            _ => None,
        };
        match ans_opt {
            Some(ans) => match parse_single_answer(target, ans, model_used) {
                Ok(out) => outputs.push(out),
                Err(e) => outputs.push(DecisionOutput::err(model_used, e)),
            },
            None => outputs.push(DecisionOutput::err(
                model_used,
                format!("missing answer for question '{qkey}' in model response"),
            )),
        }
    }
    outputs
}

fn build_fallback_schema(targets: &[&TypeSpec]) -> Value {
    let mut answers_props = Map::new();
    let mut required_keys = Vec::new();

    for (i, target) in targets.iter().enumerate() {
        let qkey = format!("q{i}");
        required_keys.push(Value::String(qkey.clone()));
        let q_schema = match target.decide_kind() {
            DecideKind::Noul => json!({
                "type": "object",
                "properties": {
                    "probability": { "type": "number", "minimum": 0.0, "maximum": 1.0 },
                    "confidence": { "type": "number", "minimum": 0.0, "maximum": 1.0 },
                    "probabilities": {
                        "type": "object",
                        "properties": {
                            "true": { "type": "number" },
                            "false": { "type": "number" }
                        },
                        "required": ["true", "false"]
                    },
                    "route": { "type": "string", "enum": ["auto", "review"] }
                },
                "required": ["probability", "confidence", "probabilities"]
            }),
            DecideKind::Choice => {
                let variant_names: Vec<Value> = target
                    .variants
                    .iter()
                    .map(|v| Value::String(v.name.clone()))
                    .collect();
                let mut prob_props = Map::new();
                let mut prob_req = Vec::new();
                for v in &target.variants {
                    prob_props.insert(v.name.clone(), json!({ "type": "number" }));
                    prob_req.push(Value::String(v.name.clone()));
                }
                json!({
                    "type": "object",
                    "properties": {
                        "choice": { "type": "string", "enum": variant_names },
                        "confidence": { "type": "number", "minimum": 0.0, "maximum": 1.0 },
                        "probabilities": {
                            "type": "object",
                            "properties": prob_props,
                            "required": prob_req
                        },
                        "route": { "type": "string", "enum": ["auto", "review"] }
                    },
                    "required": ["choice", "confidence", "probabilities"]
                })
            }
            DecideKind::Score => {
                let (min, max) = target.effective_score_range();
                json!({
                    "type": "object",
                    "properties": {
                        "expected": { "type": "number", "minimum": min, "maximum": max },
                        "confidence": { "type": "number", "minimum": 0.0, "maximum": 1.0 },
                        "probabilities": { "type": "object" },
                        "route": { "type": "string", "enum": ["auto", "review"] }
                    },
                    "required": ["expected", "confidence"]
                })
            }
        };
        answers_props.insert(qkey, q_schema);
    }

    json!({
        "type": "object",
        "properties": {
            "answers": {
                "type": "object",
                "properties": answers_props,
                "required": required_keys
            }
        },
        "required": ["answers"]
    })
}

fn should_fallback_decisions_endpoint(status: StatusCode, body_text: &str) -> bool {
    if status == StatusCode::NOT_FOUND || status == StatusCode::FORBIDDEN {
        return true;
    }
    if status == StatusCode::BAD_REQUEST {
        let lower = body_text.to_ascii_lowercase();
        return lower.contains("not found")
            || lower.contains("unsupported")
            || lower.contains("unknown")
            || lower.contains("not enabled")
            || lower.contains("does not exist")
            || lower.contains("invalid model")
            || lower.contains("decisions")
            || lower.contains("method");
    }
    false
}

fn extract_gemini_text(body: &Value) -> Result<String, String> {
    let candidates = body
        .get("candidates")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "Gemini response missing 'candidates' array".to_string())?;
    let first = candidates
        .first()
        .ok_or_else(|| "Gemini response returned empty 'candidates' array".to_string())?;
    let parts = first
        .get("content")
        .and_then(|c| c.get("parts"))
        .and_then(|p| p.as_array())
        .ok_or_else(|| "Gemini response missing candidate content parts".to_string())?;
    let mut out = String::new();
    for p in parts {
        if let Some(t) = p.get("text").and_then(|v| v.as_str()) {
            out.push_str(t);
        }
    }
    if out.is_empty() {
        Err("Gemini response contained no text parts".to_string())
    } else {
        Ok(out)
    }
}

fn format_answer_user_text(context: &str, prompt: &str) -> String {
    if context.trim().is_empty() {
        prompt.to_string()
    } else {
        format!("Context:\n{context}\n\nPrompt:\n{prompt}")
    }
}

pub struct LayaDriver;

impl LayaDriver {
    pub fn decide_batch(
        cfg: &AiConfig,
        context: &str,
        items: &[(&TypeSpec, &str)],
    ) -> Vec<DecisionOutput> {
        if items.is_empty() {
            return Vec::new();
        }
        let default_model = cfg.laya_model.as_deref().unwrap_or("laya");
        let client = match build_client(cfg) {
            Ok(c) => c,
            Err(e) => return items.iter().map(|_| DecisionOutput::err(default_model, e.clone())).collect(),
        };

        let mut questions_map = Map::new();
        let mut targets = Vec::with_capacity(items.len());
        for (i, (target, q)) in items.iter().enumerate() {
            questions_map.insert(format!("q{i}"), build_question_spec(target, q));
            targets.push(*target);
        }

        let mut payload = Map::new();
        payload.insert("state".to_string(), parse_context_value(context));
        payload.insert("questions".to_string(), Value::Object(questions_map));
        if let Some(m) = &cfg.laya_model {
            payload.insert("model".to_string(), Value::String(m.clone()));
        }

        let url = format!("{}/v1/systemone", cfg.laya_url.trim_end_matches('/'));
        let resp = match client.post(&url).json(&Value::Object(payload)).send() {
            Ok(r) => r,
            Err(e) => {
                let msg = cfg.redact(&format!("Laya request failed ({url}): {e}"));
                return items
                    .iter()
                    .map(|_| DecisionOutput::err(default_model, msg.clone()))
                    .collect();
            }
        };

        let status = resp.status();
        let body_text = match resp.text() {
            Ok(t) => t,
            Err(e) => {
                let msg = cfg.redact(&format!("failed to read Laya response body: {e}"));
                return items
                    .iter()
                    .map(|_| DecisionOutput::err(default_model, msg.clone()))
                    .collect();
            }
        };

        if !status.is_success() {
            let msg = cfg.redact(&format!("Laya returned HTTP {status}: {body_text}"));
            return items
                .iter()
                .map(|_| DecisionOutput::err(default_model, msg.clone()))
                .collect();
        }

        let body_json: Value = match serde_json::from_str(&body_text) {
            Ok(v) => v,
            Err(e) => {
                let msg = cfg.redact(&format!("invalid JSON from Laya: {e}"));
                return items
                    .iter()
                    .map(|_| DecisionOutput::err(default_model, msg.clone()))
                    .collect();
            }
        };

        parse_batch_answers(&targets, &body_json, default_model)
    }
}

pub struct GeminiDecisionDriver;

impl GeminiDecisionDriver {
    pub fn decide_batch(
        cfg: &AiConfig,
        context: &str,
        items: &[(&TypeSpec, &str)],
    ) -> Vec<DecisionOutput> {
        if items.is_empty() {
            return Vec::new();
        }
        let api_key = match cfg
            .gemini_api_key
            .as_deref()
            .filter(|k| !k.trim().is_empty())
        {
            Some(k) => k,
            None => {
                let msg = "missing Gemini API key: set GEMINI_API_KEY or BITMUNK_GEMINI_API_KEY";
                return items
                    .iter()
                    .map(|_| DecisionOutput::err(&cfg.decide_model, msg))
                    .collect();
            }
        };

        let client = match build_client(cfg) {
            Ok(c) => c,
            Err(e) => {
                return items
                    .iter()
                    .map(|_| DecisionOutput::err(&cfg.decide_model, e.clone()))
                    .collect()
            }
        };

        let mut questions_map = Map::new();
        let mut targets = Vec::with_capacity(items.len());
        for (i, (target, q)) in items.iter().enumerate() {
            questions_map.insert(format!("q{i}"), build_question_spec(target, q));
            targets.push(*target);
        }

        let payload = json!({
            "model": cfg.decide_model,
            "input": context,
            "questions": Value::Object(questions_map),
        });

        let url = format!(
            "{}/v1beta/decisions",
            cfg.gemini_base_url.trim_end_matches('/')
        );
        let resp = match client
            .post(&url)
            .header("x-goog-api-key", api_key)
            .json(&payload)
            .send()
        {
            Ok(r) => r,
            Err(e) => {
                let msg = cfg.redact(&format!("Gemini Decisions request failed: {e}"));
                return items
                    .iter()
                    .map(|_| DecisionOutput::err(&cfg.decide_model, msg.clone()))
                    .collect();
            }
        };

        let status = resp.status();
        let body_text = match resp.text() {
            Ok(t) => t,
            Err(e) => {
                let msg = cfg.redact(&format!("failed to read Gemini Decisions response: {e}"));
                return items
                    .iter()
                    .map(|_| DecisionOutput::err(&cfg.decide_model, msg.clone()))
                    .collect();
            }
        };

        if status.is_success() {
            let body_json: Value = match serde_json::from_str(&body_text) {
                Ok(v) => v,
                Err(e) => {
                    let msg = cfg.redact(&format!("invalid JSON from Gemini Decisions: {e}"));
                    return items
                        .iter()
                        .map(|_| DecisionOutput::err(&cfg.decide_model, msg.clone()))
                        .collect();
                }
            };
            return parse_batch_answers(&targets, &body_json, &cfg.decide_model);
        }

        if !cfg.strict_decisions_endpoint && should_fallback_decisions_endpoint(status, &body_text)
        {
            return Self::fallback_generate_content(&client, cfg, api_key, context, items, &targets);
        }

        let msg = cfg.redact(&format!(
            "Gemini Decisions returned HTTP {status}: {body_text}"
        ));
        items
            .iter()
            .map(|_| DecisionOutput::err(&cfg.decide_model, msg.clone()))
            .collect()
    }

    fn fallback_generate_content(
        client: &Client,
        cfg: &AiConfig,
        api_key: &str,
        context: &str,
        items: &[(&TypeSpec, &str)],
        targets: &[&TypeSpec],
    ) -> Vec<DecisionOutput> {
        let model_tag = format!("gemini-decision-fallback:{}", cfg.fallback_model);
        let schema = build_fallback_schema(targets);

        let mut prompt_lines = Vec::new();
        prompt_lines.push("Answer each decision question strictly according to the JSON schema. Return calibrated probabilities summing to 1.0.".to_string());
        if !context.trim().is_empty() {
            prompt_lines.push(format!("\nContext:\n{context}"));
        }
        prompt_lines.push("\nQuestions:".to_string());
        for (i, (target, q)) in items.iter().enumerate() {
            let kind_str = match target.decide_kind() {
                DecideKind::Noul => "noul (boolean probability)".to_string(),
                DecideKind::Choice => {
                    let opts: Vec<String> = target
                        .variants
                        .iter()
                        .map(|v| {
                            if v.doc.trim().is_empty() {
                                v.name.clone()
                            } else {
                                format!("{} ({})", v.name, v.doc)
                            }
                        })
                        .collect();
                    format!("choice [{}]", opts.join(", "))
                }
                DecideKind::Score => {
                    let (min, max) = target.effective_score_range();
                    format!("score [{min}..{max}]")
                }
            };
            prompt_lines.push(format!("- q{i} [{kind_str}]: {q}"));
        }

        let payload = json!({
            "contents": [{
                "role": "user",
                "parts": [{ "text": prompt_lines.join("\n") }]
            }],
            "generationConfig": {
                "responseMimeType": "application/json",
                "responseJsonSchema": schema
            }
        });

        let url = format!(
            "{}/v1beta/models/{}:generateContent",
            cfg.gemini_base_url.trim_end_matches('/'),
            cfg.fallback_model
        );
        let resp = match client
            .post(&url)
            .header("x-goog-api-key", api_key)
            .json(&payload)
            .send()
        {
            Ok(r) => r,
            Err(e) => {
                let msg = cfg.redact(&format!("Gemini fallback request failed: {e}"));
                return items
                    .iter()
                    .map(|_| DecisionOutput::err(&model_tag, msg.clone()))
                    .collect();
            }
        };

        let status = resp.status();
        let body_text = match resp.text() {
            Ok(t) => t,
            Err(e) => {
                let msg = cfg.redact(&format!("failed to read Gemini fallback body: {e}"));
                return items
                    .iter()
                    .map(|_| DecisionOutput::err(&model_tag, msg.clone()))
                    .collect();
            }
        };

        if !status.is_success() {
            let msg = cfg.redact(&format!(
                "Gemini fallback returned HTTP {status}: {body_text}"
            ));
            return items
                .iter()
                .map(|_| DecisionOutput::err(&model_tag, msg.clone()))
                .collect();
        }

        let outer_json: Value = match serde_json::from_str(&body_text) {
            Ok(v) => v,
            Err(e) => {
                let msg = cfg.redact(&format!("invalid JSON from Gemini fallback envelope: {e}"));
                return items
                    .iter()
                    .map(|_| DecisionOutput::err(&model_tag, msg.clone()))
                    .collect();
            }
        };

        let inner_text = match extract_gemini_text(&outer_json) {
            Ok(t) => t,
            Err(e) => {
                return items
                    .iter()
                    .map(|_| DecisionOutput::err(&model_tag, e.clone()))
                    .collect()
            }
        };

        let inner_json: Value = match serde_json::from_str(&inner_text) {
            Ok(v) => v,
            Err(e) => {
                let msg = cfg.redact(&format!(
                    "invalid structured JSON in Gemini fallback text: {e}"
                ));
                return items
                    .iter()
                    .map(|_| DecisionOutput::err(&model_tag, msg.clone()))
                    .collect();
            }
        };

        let mut parsed = parse_batch_answers(targets, &inner_json, &model_tag);
        for out in &mut parsed {
            out.model_used = model_tag.clone();
        }
        parsed
    }
}

pub struct CascadeDriver;

impl CascadeDriver {
    pub fn decide_batch(
        cfg: &AiConfig,
        context: &str,
        items: &[(&TypeSpec, &str)],
    ) -> Vec<DecisionOutput> {
        let mut results = LayaDriver::decide_batch(cfg, context, items);
        let mut escalate_indices = Vec::new();
        let mut escalate_items = Vec::new();

        for (i, res) in results.iter().enumerate() {
            let should_escalate = !res.ok
                || res.route_review
                || res.confidence < cfg.cascade_min_confidence;
            if should_escalate {
                escalate_indices.push(i);
                escalate_items.push(items[i]);
            }
        }

        if !escalate_items.is_empty() {
            let cloud_results = GeminiDecisionDriver::decide_batch(cfg, context, &escalate_items);
            for (idx, cloud_res) in escalate_indices.into_iter().zip(cloud_results.into_iter()) {
                results[idx] = cloud_res;
            }
        }

        results
    }
}

pub struct QwenDriver;

impl QwenDriver {
    pub fn answer(cfg: &AiConfig, target: &TypeSpec, context: &str, prompt: &str) -> AnswerOutput {
        let model = cfg.qwen_model.as_deref().unwrap_or("qwen2.5");
        let client = match build_client(cfg) {
            Ok(c) => c,
            Err(e) => return AnswerOutput::err(model, e),
        };
        let user_text = format_answer_user_text(context, prompt);
        let schema_opt = if target.wants_structured_json() {
            target.parsed_json_schema()
        } else {
            None
        };

        if cfg.qwen_mode == QwenMode::Ollama || cfg.qwen_url.ends_with("/api/chat") {
            return Self::call_ollama(&client, cfg, model, &user_text, schema_opt.as_ref());
        }

        match Self::call_openai(&client, cfg, model, &target.name, &user_text, schema_opt.as_ref()) {
            Ok(out) => out,
            Err((Some(StatusCode::NOT_FOUND), _)) => {
                // Automatic fallback to Ollama /api/chat when OpenAI endpoint isn't served.
                Self::call_ollama(&client, cfg, model, &user_text, schema_opt.as_ref())
            }
            Err((_, msg)) => AnswerOutput::err(model, msg),
        }
    }

    fn call_openai(
        client: &Client,
        cfg: &AiConfig,
        model: &str,
        type_name: &str,
        user_text: &str,
        schema: Option<&Value>,
    ) -> Result<AnswerOutput, (Option<StatusCode>, String)> {
        let url = if cfg.qwen_url.ends_with("/v1/chat/completions") {
            cfg.qwen_url.clone()
        } else {
            format!("{}/v1/chat/completions", cfg.qwen_url.trim_end_matches('/'))
        };

        let mut payload = json!({
            "model": model,
            "messages": [{ "role": "user", "content": user_text }],
            "stream": false
        });
        if let Some(s) = schema {
            payload["response_format"] = json!({
                "type": "json_schema",
                "json_schema": {
                    "name": if type_name.is_empty() { "Answer" } else { type_name },
                    "strict": true,
                    "schema": s
                }
            });
        }

        let resp = client
            .post(&url)
            .json(&payload)
            .send()
            .map_err(|e| (None, cfg.redact(&format!("Qwen OpenAI request failed: {e}"))))?;

        let status = resp.status();
        let body_text = resp
            .text()
            .map_err(|e| (Some(status), cfg.redact(&format!("failed to read Qwen body: {e}"))))?;

        if !status.is_success() {
            return Err((
                Some(status),
                cfg.redact(&format!("Qwen OpenAI returned HTTP {status}: {body_text}")),
            ));
        }

        let body_json: Value = serde_json::from_str(&body_text)
            .map_err(|e| (Some(status), cfg.redact(&format!("invalid JSON from Qwen: {e}"))))?;
        let content = body_json
            .get("choices")
            .and_then(|c| c.as_array())
            .and_then(|a| a.first())
            .and_then(|c| c.get("message"))
            .and_then(|m| m.get("content"))
            .and_then(|t| t.as_str())
            .ok_or_else(|| {
                (
                    Some(status),
                    "Qwen OpenAI response missing choices[0].message.content".to_string(),
                )
            })?;
        let model_used = body_json
            .get("model")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(model)
            .to_string();

        Ok(AnswerOutput {
            ok: true,
            raw_text: content.to_string(),
            model_used,
            err_msg: String::new(),
        })
    }

    fn call_ollama(
        client: &Client,
        cfg: &AiConfig,
        model: &str,
        user_text: &str,
        schema: Option<&Value>,
    ) -> AnswerOutput {
        let url = if cfg.qwen_url.ends_with("/api/chat") {
            cfg.qwen_url.clone()
        } else {
            format!("{}/api/chat", cfg.qwen_url.trim_end_matches('/'))
        };

        let mut payload = json!({
            "model": model,
            "messages": [{ "role": "user", "content": user_text }],
            "stream": false
        });
        if let Some(s) = schema {
            payload["format"] = s.clone();
        }

        let resp = match client.post(&url).json(&payload).send() {
            Ok(r) => r,
            Err(e) => {
                return AnswerOutput::err(
                    model,
                    cfg.redact(&format!("Qwen Ollama request failed: {e}")),
                )
            }
        };

        let status = resp.status();
        let body_text = match resp.text() {
            Ok(t) => t,
            Err(e) => {
                return AnswerOutput::err(
                    model,
                    cfg.redact(&format!("failed to read Ollama body: {e}")),
                )
            }
        };

        if !status.is_success() {
            return AnswerOutput::err(
                model,
                cfg.redact(&format!("Qwen Ollama returned HTTP {status}: {body_text}")),
            );
        }

        let body_json: Value = match serde_json::from_str(&body_text) {
            Ok(v) => v,
            Err(e) => {
                return AnswerOutput::err(
                    model,
                    cfg.redact(&format!("invalid JSON from Ollama: {e}")),
                )
            }
        };

        let content = match body_json
            .get("message")
            .and_then(|m| m.get("content"))
            .and_then(|c| c.as_str())
        {
            Some(c) => c,
            None => {
                return AnswerOutput::err(
                    model,
                    "Qwen Ollama response missing message.content",
                )
            }
        };
        let model_used = body_json
            .get("model")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(model)
            .to_string();

        AnswerOutput {
            ok: true,
            raw_text: content.to_string(),
            model_used,
            err_msg: String::new(),
        }
    }
}

pub struct GeminiAnswerDriver;

impl GeminiAnswerDriver {
    pub fn answer(cfg: &AiConfig, target: &TypeSpec, context: &str, prompt: &str) -> AnswerOutput {
        let api_key = match cfg
            .gemini_api_key
            .as_deref()
            .filter(|k| !k.trim().is_empty())
        {
            Some(k) => k,
            None => {
                return AnswerOutput::err(
                    &cfg.answer_model,
                    "missing Gemini API key: set GEMINI_API_KEY or BITMUNK_GEMINI_API_KEY",
                )
            }
        };

        let client = match build_client(cfg) {
            Ok(c) => c,
            Err(e) => return AnswerOutput::err(&cfg.answer_model, e),
        };

        let user_text = format_answer_user_text(context, prompt);
        let mut payload = json!({
            "contents": [{
                "role": "user",
                "parts": [{ "text": user_text }]
            }]
        });

        if target.wants_structured_json() {
            if let Some(schema) = target.parsed_json_schema() {
                payload["generationConfig"] = json!({
                    "responseMimeType": "application/json",
                    "responseJsonSchema": schema
                });
            }
        }

        let url = format!(
            "{}/v1beta/models/{}:generateContent",
            cfg.gemini_base_url.trim_end_matches('/'),
            cfg.answer_model
        );
        let resp = match client
            .post(&url)
            .header("x-goog-api-key", api_key)
            .json(&payload)
            .send()
        {
            Ok(r) => r,
            Err(e) => {
                return AnswerOutput::err(
                    &cfg.answer_model,
                    cfg.redact(&format!("Gemini answer request failed: {e}")),
                )
            }
        };

        let status = resp.status();
        let body_text = match resp.text() {
            Ok(t) => t,
            Err(e) => {
                return AnswerOutput::err(
                    &cfg.answer_model,
                    cfg.redact(&format!("failed to read Gemini answer body: {e}")),
                )
            }
        };

        if !status.is_success() {
            return AnswerOutput::err(
                &cfg.answer_model,
                cfg.redact(&format!("Gemini answer returned HTTP {status}: {body_text}")),
            );
        }

        let body_json: Value = match serde_json::from_str(&body_text) {
            Ok(v) => v,
            Err(e) => {
                return AnswerOutput::err(
                    &cfg.answer_model,
                    cfg.redact(&format!("invalid JSON from Gemini answer: {e}")),
                )
            }
        };

        match extract_gemini_text(&body_json) {
            Ok(raw_text) => AnswerOutput {
                ok: true,
                raw_text,
                model_used: cfg.answer_model.clone(),
                err_msg: String::new(),
            },
            Err(e) => AnswerOutput::err(&cfg.answer_model, e),
        }
    }
}
