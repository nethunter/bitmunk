use indexmap::IndexMap;

use crate::config::{AiConfig, AnswerDriverKind, DecideDriverKind};
use crate::drivers::{
    CascadeDriver, GeminiAnswerDriver, GeminiDecisionDriver, LayaDriver, QwenDriver,
};
use crate::types::{AnswerOutput, DecisionOutput, DecisionQuestion, TypeSpec};

pub fn decide(cfg: &AiConfig, target: &TypeSpec, context: &str, question: &str) -> DecisionOutput {
    let items = [(target, question)];
    let mut results = decide_same_context(cfg, context, &items);
    results
        .pop()
        .unwrap_or_else(|| DecisionOutput::err("router", "internal error: empty decision output"))
}

pub fn decide_same_context(
    cfg: &AiConfig,
    context: &str,
    items: &[(&TypeSpec, &str)],
) -> Vec<DecisionOutput> {
    match cfg.decide_driver {
        DecideDriverKind::Laya => LayaDriver::decide_batch(cfg, context, items),
        DecideDriverKind::GeminiDecision => GeminiDecisionDriver::decide_batch(cfg, context, items),
        DecideDriverKind::Cascade => CascadeDriver::decide_batch(cfg, context, items),
    }
}

/// Coalesces questions sharing the exact same `context` into batched requests while preserving
/// original output order.
pub fn decide_batch(cfg: &AiConfig, questions: &[DecisionQuestion]) -> Vec<DecisionOutput> {
    if questions.is_empty() {
        return Vec::new();
    }

    let mut groups: IndexMap<&str, Vec<usize>> = IndexMap::new();
    for (idx, q) in questions.iter().enumerate() {
        groups.entry(q.context.as_str()).or_default().push(idx);
    }

    let mut out: Vec<Option<DecisionOutput>> = vec![None; questions.len()];
    for (ctx, indices) in groups {
        let items: Vec<(&TypeSpec, &str)> = indices
            .iter()
            .map(|&i| (&questions[i].target, questions[i].question.as_str()))
            .collect();
        let batch_results = decide_same_context(cfg, ctx, &items);
        for (i, res) in indices.into_iter().zip(batch_results.into_iter()) {
            out[i] = Some(res);
        }
    }

    out.into_iter()
        .map(|slot| {
            slot.unwrap_or_else(|| DecisionOutput::err("router", "internal error: missing batch slot"))
        })
        .collect()
}

pub fn answer(cfg: &AiConfig, target: &TypeSpec, context: &str, prompt: &str) -> AnswerOutput {
    match cfg.answer_driver {
        AnswerDriverKind::Qwen => QwenDriver::answer(cfg, target, context, prompt),
        AnswerDriverKind::GeminiAnswer => GeminiAnswerDriver::answer(cfg, target, context, prompt),
    }
}
