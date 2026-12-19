//! AI runtime static library (`libbitmunk_ai.a`) for Bitmunk (.bm).
//!
//! Exports all `include/bitmunk_ai.h` symbols plus `bm_ai_set_compiled_profile`.
//! Defines ABI mirror types internally and links `bm_str_*` / `bm_map_*` as `extern "C"`
//! so linking `libbitmunk_ai.a` together with `libbitmunk_rt.a` has zero duplicate symbols.

pub mod abi;
pub mod config;
pub mod drivers;
pub mod mock;
pub mod router;
pub mod types;

#[cfg(test)]
mod tests;

use std::slice;

use abi::{
    answer_c_to_output, answer_output_to_c, bm_str_to_string, decision_c_to_output,
    decision_output_to_c, free_answer_result, free_decision_result, string_to_bm_str,
    type_info_to_spec, BmAnswerResult, BmDecisionQuestion, BmDecisionResult, BmStr, BmTypeInfo,
};
use config::AiConfig;
use types::{AnswerOutput, DecisionOutput, DecisionQuestion};

#[no_mangle]
pub unsafe extern "C" fn bm_ai_set_compiled_profile(profile: BmStr) {
    let p = bm_str_to_string(profile);
    config::set_compiled_profile(&p);
}

#[no_mangle]
pub unsafe extern "C" fn bm_ai_startup_check(out_err: *mut BmStr) -> bool {
    let result = AiConfig::from_env().and_then(|cfg| cfg.validate_startup());
    match result {
        Ok(()) => {
            if !out_err.is_null() {
                *out_err = BmStr::empty();
            }
            true
        }
        Err(msg) => {
            if !out_err.is_null() {
                *out_err = string_to_bm_str(&msg);
            }
            false
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_ai_decide(
    target_type: *const BmTypeInfo,
    context: BmStr,
    question: BmStr,
) -> BmDecisionResult {
    let spec = type_info_to_spec(target_type);
    if let Some(mocked) = mock::mock_try_decide(&spec.name) {
        return decision_output_to_c(mocked);
    }
    let ctx = bm_str_to_string(context);
    let q = bm_str_to_string(question);
    let out = match AiConfig::from_env() {
        Ok(cfg) => router::decide(&cfg, &spec, &ctx, &q),
        Err(e) => DecisionOutput::err("config", e),
    };
    decision_output_to_c(out)
}

#[no_mangle]
pub unsafe extern "C" fn bm_ai_decide_batch(
    questions: *const BmDecisionQuestion,
    count: u64,
    out_results: *mut BmDecisionResult,
) {
    if questions.is_null() || out_results.is_null() || count == 0 {
        return;
    }
    let q_slice = slice::from_raw_parts(questions, count as usize);
    let out_slice = slice::from_raw_parts_mut(out_results, count as usize);

    let mut pending_indices = Vec::new();
    let mut pending_questions = Vec::new();

    for (i, q) in q_slice.iter().enumerate() {
        let spec = type_info_to_spec(q.target_type);
        if let Some(mocked) = mock::mock_try_decide(&spec.name) {
            out_slice[i] = decision_output_to_c(mocked);
        } else {
            pending_indices.push(i);
            pending_questions.push(DecisionQuestion {
                target: spec,
                context: bm_str_to_string(q.context),
                question: bm_str_to_string(q.question),
            });
        }
    }

    if !pending_questions.is_empty() {
        let batch_out = match AiConfig::from_env() {
            Ok(cfg) => router::decide_batch(&cfg, &pending_questions),
            Err(e) => pending_questions
                .iter()
                .map(|_| DecisionOutput::err("config", e.clone()))
                .collect(),
        };
        for (idx, res) in pending_indices.into_iter().zip(batch_out.into_iter()) {
            out_slice[idx] = decision_output_to_c(res);
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn bm_ai_answer(
    target_type: *const BmTypeInfo,
    context: BmStr,
    prompt: BmStr,
) -> BmAnswerResult {
    let spec = type_info_to_spec(target_type);
    if let Some(mocked) = mock::mock_try_answer(&spec.name) {
        return answer_output_to_c(mocked);
    }
    let ctx = bm_str_to_string(context);
    let p = bm_str_to_string(prompt);
    let out = match AiConfig::from_env() {
        Ok(cfg) => router::answer(&cfg, &spec, &ctx, &p),
        Err(e) => AnswerOutput::err("config", e),
    };
    answer_output_to_c(out)
}

#[no_mangle]
pub extern "C" fn bm_ai_mock_begin() {
    mock::mock_begin();
}

#[no_mangle]
pub unsafe extern "C" fn bm_ai_mock_register_decide(type_name: BmStr, result: BmDecisionResult) {
    let name = bm_str_to_string(type_name);
    let owned = decision_c_to_output(result);
    mock::mock_register_decide(&name, owned);
}

#[no_mangle]
pub unsafe extern "C" fn bm_ai_mock_register_answer(type_name: BmStr, result: BmAnswerResult) {
    let name = bm_str_to_string(type_name);
    let owned = answer_c_to_output(result);
    mock::mock_register_answer(&name, owned);
}

#[no_mangle]
pub extern "C" fn bm_ai_mock_end() {
    mock::mock_end();
}

#[no_mangle]
pub unsafe extern "C" fn bm_ai_decision_result_free(res: *mut BmDecisionResult) {
    free_decision_result(res);
}

#[no_mangle]
pub unsafe extern "C" fn bm_ai_answer_result_free(res: *mut BmAnswerResult) {
    free_answer_result(res);
}
