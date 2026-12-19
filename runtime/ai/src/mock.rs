use std::collections::{HashMap, VecDeque};
use std::sync::{OnceLock, RwLock};

use crate::types::{AnswerOutput, DecisionOutput};

#[derive(Default)]
struct MockFrame {
    decides: HashMap<String, VecDeque<DecisionOutput>>,
    answers: HashMap<String, VecDeque<AnswerOutput>>,
}

static MOCK_STACK: OnceLock<RwLock<Vec<MockFrame>>> = OnceLock::new();

fn mock_stack() -> &'static RwLock<Vec<MockFrame>> {
    MOCK_STACK.get_or_init(|| RwLock::new(Vec::new()))
}

pub fn mock_begin() {
    let mut s = mock_stack().write().unwrap_or_else(|e| e.into_inner());
    s.push(MockFrame::default());
}

pub fn mock_end() {
    let mut s = mock_stack().write().unwrap_or_else(|e| e.into_inner());
    s.pop();
}

pub fn is_mock_active() -> bool {
    let s = mock_stack().read().unwrap_or_else(|e| e.into_inner());
    !s.is_empty()
}

pub fn mock_register_decide(type_name: &str, result: DecisionOutput) {
    let mut s = mock_stack().write().unwrap_or_else(|e| e.into_inner());
    if s.is_empty() {
        s.push(MockFrame::default());
    }
    if let Some(frame) = s.last_mut() {
        frame
            .decides
            .entry(type_name.to_string())
            .or_default()
            .push_back(result);
    }
}

pub fn mock_register_answer(type_name: &str, result: AnswerOutput) {
    let mut s = mock_stack().write().unwrap_or_else(|e| e.into_inner());
    if s.is_empty() {
        s.push(MockFrame::default());
    }
    if let Some(frame) = s.last_mut() {
        frame
            .answers
            .entry(type_name.to_string())
            .or_default()
            .push_back(result);
    }
}

/// If a mock frame is active, resolve `decide<type_name>`.
/// Returns `None` only when no mock frame is active.
/// Inside an active mock frame:
/// - Searches from innermost frame outward.
/// - Consumes FIFO when more than one entry is queued; repeats the final entry if only one remains
///   so both multi-step sequences and repeated single-mock tests work cleanly.
pub fn mock_try_decide(type_name: &str) -> Option<DecisionOutput> {
    let mut s = mock_stack().write().unwrap_or_else(|e| e.into_inner());
    if s.is_empty() {
        return None;
    }
    for frame in s.iter_mut().rev() {
        if let Some(q) = frame.decides.get_mut(type_name) {
            if q.len() > 1 {
                return q.pop_front();
            } else if let Some(entry) = q.front() {
                return Some(entry.clone());
            }
        }
    }
    Some(DecisionOutput::err(
        "mock",
        format!("no decide mock registered for type '{type_name}'"),
    ))
}

/// If a mock frame is active, resolve `answer<type_name>`.
/// Returns `None` only when no mock frame is active.
pub fn mock_try_answer(type_name: &str) -> Option<AnswerOutput> {
    let mut s = mock_stack().write().unwrap_or_else(|e| e.into_inner());
    if s.is_empty() {
        return None;
    }
    for frame in s.iter_mut().rev() {
        if let Some(q) = frame.answers.get_mut(type_name) {
            if q.len() > 1 {
                return q.pop_front();
            } else if let Some(entry) = q.front() {
                return Some(entry.clone());
            }
        }
    }
    Some(AnswerOutput::err(
        "mock",
        format!("no answer mock registered for type '{type_name}'"),
    ))
}
