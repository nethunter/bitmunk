use std::collections::HashMap;
use std::fs;
use std::sync::{OnceLock, RwLock};
use std::time::Duration;

use serde::Deserialize;

pub const DEFAULT_LAYA_URL: &str = "http://127.0.0.1:8000";
pub const DEFAULT_QWEN_URL: &str = "http://127.0.0.1:11434";
pub const DEFAULT_GEMINI_BASE_URL: &str = "https://generativelanguage.googleapis.com";
pub const DEFAULT_DECIDE_MODEL: &str = "gemini-decision-2";
pub const DEFAULT_ANSWER_MODEL: &str = "gemini-3.8-flash";
pub const DEFAULT_FALLBACK_MODEL: &str = "gemini-3.8-flash";
pub const DEFAULT_CASCADE_MIN_CONFIDENCE: f64 = 0.80;
pub const DEFAULT_TIMEOUT_MS: u64 = 30_000;

static COMPILED_PROFILE: OnceLock<RwLock<Option<String>>> = OnceLock::new();

fn compiled_profile_slot() -> &'static RwLock<Option<String>> {
    COMPILED_PROFILE.get_or_init(|| RwLock::new(None))
}

pub fn set_compiled_profile(profile: &str) {
    let trimmed = profile.trim();
    if let Ok(mut guard) = compiled_profile_slot().write() {
        if trimmed.is_empty() {
            *guard = None;
        } else {
            *guard = Some(trimmed.to_ascii_lowercase());
        }
    }
}

pub fn get_compiled_profile() -> Option<String> {
    compiled_profile_slot().read().ok().and_then(|g| g.clone())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecideDriverKind {
    Laya,
    GeminiDecision,
    Cascade,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnswerDriverKind {
    Qwen,
    GeminiAnswer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QwenMode {
    OpenAi,
    Ollama,
}

#[derive(Clone, Debug)]
pub struct AiConfig {
    pub profile_name: String,
    pub decide_driver: DecideDriverKind,
    pub answer_driver: AnswerDriverKind,
    pub laya_url: String,
    pub laya_model: Option<String>,
    pub qwen_url: String,
    pub qwen_model: Option<String>,
    pub qwen_mode: QwenMode,
    pub gemini_base_url: String,
    pub gemini_api_key: Option<String>,
    pub decide_model: String,
    pub answer_model: String,
    pub fallback_model: String,
    pub strict_decisions_endpoint: bool,
    pub cascade_min_confidence: f64,
    pub timeout: Duration,
}

impl Default for AiConfig {
    fn default() -> Self {
        Self {
            profile_name: "cascade".to_string(),
            decide_driver: DecideDriverKind::Cascade,
            answer_driver: AnswerDriverKind::GeminiAnswer,
            laya_url: DEFAULT_LAYA_URL.to_string(),
            laya_model: None,
            qwen_url: DEFAULT_QWEN_URL.to_string(),
            qwen_model: None,
            qwen_mode: QwenMode::OpenAi,
            gemini_base_url: DEFAULT_GEMINI_BASE_URL.to_string(),
            gemini_api_key: None,
            decide_model: DEFAULT_DECIDE_MODEL.to_string(),
            answer_model: DEFAULT_ANSWER_MODEL.to_string(),
            fallback_model: DEFAULT_FALLBACK_MODEL.to_string(),
            strict_decisions_endpoint: false,
            cascade_min_confidence: DEFAULT_CASCADE_MIN_CONFIDENCE,
            timeout: Duration::from_millis(DEFAULT_TIMEOUT_MS),
        }
    }
}

#[derive(Debug, Default, Deserialize)]
struct JsonConfigFile {
    profile: Option<String>,
    laya_url: Option<String>,
    laya_model: Option<String>,
    qwen_url: Option<String>,
    qwen_model: Option<String>,
    qwen_mode: Option<String>,
    gemini_base_url: Option<String>,
    decide_model: Option<String>,
    answer_model: Option<String>,
    fallback_model: Option<String>,
    strict_decisions_endpoint: Option<bool>,
    cascade_min_confidence: Option<f64>,
    timeout_ms: Option<u64>,
}

pub fn parse_profile(raw: &str) -> Result<(String, DecideDriverKind, AnswerDriverKind), String> {
    let norm = raw.trim().to_ascii_lowercase();
    match norm.as_str() {
        "local" => Ok((norm, DecideDriverKind::Laya, AnswerDriverKind::Qwen)),
        "cloud" => Ok((
            norm,
            DecideDriverKind::GeminiDecision,
            AnswerDriverKind::GeminiAnswer,
        )),
        "cascade" => Ok((norm, DecideDriverKind::Cascade, AnswerDriverKind::GeminiAnswer)),
        "laya" => Ok((norm, DecideDriverKind::Laya, AnswerDriverKind::Qwen)),
        "gemini-decision-2" => Ok((
            norm,
            DecideDriverKind::GeminiDecision,
            AnswerDriverKind::GeminiAnswer,
        )),
        "qwen" => Ok((norm, DecideDriverKind::Laya, AnswerDriverKind::Qwen)),
        "gemini" => Ok((
            norm,
            DecideDriverKind::GeminiDecision,
            AnswerDriverKind::GeminiAnswer,
        )),
        other => Err(format!(
            "unknown Bitmunk AI profile '{other}' (expected one of: local, cloud, cascade, laya, gemini-decision-2, qwen, gemini)"
        )),
    }
}

impl AiConfig {
    pub fn from_env() -> Result<Self, String> {
        let mut map = HashMap::new();
        for (k, v) in std::env::vars() {
            map.insert(k, v);
        }
        Self::from_env_map(&map, get_compiled_profile().as_deref())
    }

    pub fn from_env_map(
        env: &HashMap<String, String>,
        compiled_profile: Option<&str>,
    ) -> Result<Self, String> {
        let mut cfg = AiConfig::default();

        // Optional JSON config file (lower precedence than explicit env vars).
        let file_cfg = if let Some(path) = env
            .get("BITMUNK_AI_CONFIG")
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            let content = fs::read_to_string(path)
                .map_err(|e| format!("failed to read BITMUNK_AI_CONFIG '{path}': {e}"))?;
            let parsed: JsonConfigFile = serde_json::from_str(&content)
                .map_err(|e| format!("invalid JSON in BITMUNK_AI_CONFIG '{path}': {e}"))?;
            Some(parsed)
        } else {
            None
        };

        if let Some(fc) = &file_cfg {
            if let Some(v) = &fc.laya_url {
                cfg.laya_url = v.trim_end_matches('/').to_string();
            }
            if let Some(v) = &fc.laya_model {
                cfg.laya_model = non_empty(v);
            }
            if let Some(v) = &fc.qwen_url {
                cfg.qwen_url = v.trim_end_matches('/').to_string();
            }
            if let Some(v) = &fc.qwen_model {
                cfg.qwen_model = non_empty(v);
            }
            if let Some(v) = &fc.qwen_mode {
                cfg.qwen_mode = parse_qwen_mode(v)?;
            }
            if let Some(v) = &fc.gemini_base_url {
                cfg.gemini_base_url = v.trim_end_matches('/').to_string();
            }
            if let Some(v) = &fc.decide_model {
                cfg.decide_model = v.trim().to_string();
            }
            if let Some(v) = &fc.answer_model {
                cfg.answer_model = v.trim().to_string();
            }
            if let Some(v) = &fc.fallback_model {
                cfg.fallback_model = v.trim().to_string();
            }
            if let Some(v) = fc.strict_decisions_endpoint {
                cfg.strict_decisions_endpoint = v;
            }
            if let Some(v) = fc.cascade_min_confidence {
                cfg.cascade_min_confidence = v;
            }
            if let Some(v) = fc.timeout_ms {
                cfg.timeout = Duration::from_millis(v.max(100));
            }
        }

        // Profile precedence: explicit compiled profile (--ai-profile) -> BITMUNK_AI_PROFILE -> config file -> manifest default ("default:<p>") -> "cascade"
        let (explicit_compiled, default_compiled) = match compiled_profile.and_then(non_empty) {
            Some(cp) => match cp.strip_prefix("default:") {
                Some(rest) => (None, non_empty(rest)),
                None => (Some(cp), None),
            },
            None => (None, None),
        };
        let chosen_profile = explicit_compiled
            .or_else(|| env.get("BITMUNK_AI_PROFILE").and_then(|s| non_empty(s)))
            .or_else(|| file_cfg.as_ref().and_then(|f| f.profile.as_deref()).and_then(non_empty))
            .or(default_compiled)
            .unwrap_or_else(|| "cascade".to_string());

        let (pname, decide_driver, answer_driver) = parse_profile(&chosen_profile)?;
        cfg.profile_name = pname;
        cfg.decide_driver = decide_driver;
        cfg.answer_driver = answer_driver;

        if let Some(v) = env_non_empty(env, "BITMUNK_LAYA_URL") {
            cfg.laya_url = v.trim_end_matches('/').to_string();
        }
        if let Some(v) = env_non_empty(env, "BITMUNK_LAYA_MODEL") {
            cfg.laya_model = Some(v);
        }
        if let Some(v) = env_non_empty(env, "BITMUNK_QWEN_URL") {
            cfg.qwen_url = v.trim_end_matches('/').to_string();
        }
        if let Some(v) = env_non_empty(env, "BITMUNK_QWEN_MODEL") {
            cfg.qwen_model = Some(v);
        }
        if let Some(v) = env_non_empty(env, "BITMUNK_QWEN_MODE") {
            cfg.qwen_mode = parse_qwen_mode(&v)?;
        } else if cfg.qwen_url.ends_with("/api/chat") {
            cfg.qwen_mode = QwenMode::Ollama;
        }
        if let Some(v) = env_non_empty(env, "BITMUNK_GEMINI_BASE_URL") {
            cfg.gemini_base_url = v.trim_end_matches('/').to_string();
        }
        if let Some(v) = env_non_empty(env, "BITMUNK_DECIDE_MODEL") {
            cfg.decide_model = v;
        }
        if let Some(v) = env_non_empty(env, "BITMUNK_ANSWER_MODEL") {
            cfg.answer_model = v;
        }
        if let Some(v) = env_non_empty(env, "BITMUNK_FALLBACK_MODEL") {
            cfg.fallback_model = v;
        }
        if let Some(v) = env_non_empty(env, "BITMUNK_STRICT_DECISIONS_ENDPOINT") {
            cfg.strict_decisions_endpoint = matches!(
                v.to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            );
        }
        if let Some(v) = env_non_empty(env, "BITMUNK_CASCADE_MIN_CONFIDENCE") {
            let parsed: f64 = v.parse().map_err(|_| {
                format!("invalid BITMUNK_CASCADE_MIN_CONFIDENCE value '{v}' (expected number in 0.0..=1.0)")
            })?;
            if !(0.0..=1.0).contains(&parsed) {
                return Err(format!(
                    "BITMUNK_CASCADE_MIN_CONFIDENCE must be between 0.0 and 1.0, got {parsed}"
                ));
            }
            cfg.cascade_min_confidence = parsed;
        }
        if let Some(v) = env_non_empty(env, "BITMUNK_AI_TIMEOUT_MS") {
            let ms: u64 = v
                .parse()
                .map_err(|_| format!("invalid BITMUNK_AI_TIMEOUT_MS value '{v}'"))?;
            cfg.timeout = Duration::from_millis(ms.max(100));
        }

        // Load Gemini API key without ever formatting its contents into logs/errors.
        cfg.gemini_api_key = env_non_empty(env, "GEMINI_API_KEY")
            .or_else(|| env_non_empty(env, "BITMUNK_GEMINI_API_KEY"));

        Ok(cfg)
    }

    pub fn requires_gemini_key(&self) -> bool {
        matches!(
            self.decide_driver,
            DecideDriverKind::GeminiDecision | DecideDriverKind::Cascade
        ) || matches!(self.answer_driver, AnswerDriverKind::GeminiAnswer)
    }

    pub fn validate_startup(&self) -> Result<(), String> {
        if !(0.0..=1.0).contains(&self.cascade_min_confidence) {
            return Err(format!(
                "cascade_min_confidence must be in [0.0, 1.0], got {}",
                self.cascade_min_confidence
            ));
        }
        if matches!(
            self.decide_driver,
            DecideDriverKind::Laya | DecideDriverKind::Cascade
        ) && !looks_like_http_url(&self.laya_url)
        {
            return Err(format!(
                "invalid BITMUNK_LAYA_URL '{}' (must start with http:// or https://)",
                self.laya_url
            ));
        }
        if matches!(self.answer_driver, AnswerDriverKind::Qwen)
            && !looks_like_http_url(&self.qwen_url)
        {
            return Err(format!(
                "invalid BITMUNK_QWEN_URL '{}' (must start with http:// or https://)",
                self.qwen_url
            ));
        }
        if self.requires_gemini_key() {
            if !looks_like_http_url(&self.gemini_base_url) {
                return Err(format!(
                    "invalid BITMUNK_GEMINI_BASE_URL '{}' (must start with http:// or https://)",
                    self.gemini_base_url
                ));
            }
            if self
                .gemini_api_key
                .as_deref()
                .map(|k| k.trim().is_empty())
                .unwrap_or(true)
            {
                return Err(format!(
                    "missing API key for Bitmunk AI profile '{}': set GEMINI_API_KEY or BITMUNK_GEMINI_API_KEY (or select a local profile such as BITMUNK_AI_PROFILE=local)",
                    self.profile_name
                ));
            }
        }
        Ok(())
    }

    /// Scrub any configured secret key value from an arbitrary error/diagnostic string.
    pub fn redact(&self, text: &str) -> String {
        if let Some(key) = self.gemini_api_key.as_deref() {
            if !key.is_empty() && text.contains(key) {
                return text.replace(key, "[REDACTED]");
            }
        }
        text.to_string()
    }
}

fn non_empty(s: &str) -> Option<String> {
    let t = s.trim();
    if t.is_empty() {
        None
    } else {
        Some(t.to_string())
    }
}

fn env_non_empty(env: &HashMap<String, String>, key: &str) -> Option<String> {
    env.get(key).and_then(|v| non_empty(v))
}

fn parse_qwen_mode(raw: &str) -> Result<QwenMode, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "openai" | "chat" | "compat" | "vllm" => Ok(QwenMode::OpenAi),
        "ollama" => Ok(QwenMode::Ollama),
        other => Err(format!(
            "unknown BITMUNK_QWEN_MODE '{other}' (expected 'openai' or 'ollama')"
        )),
    }
}

fn looks_like_http_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_prefix_yields_to_env_and_explicit_overrides_env() {
        let mut env = HashMap::new();
        let cfg_def = AiConfig::from_env_map(&env, Some("default:local")).unwrap();
        assert_eq!(cfg_def.profile_name, "local");

        env.insert("BITMUNK_AI_PROFILE".to_string(), "cloud".to_string());
        let cfg_env = AiConfig::from_env_map(&env, Some("default:local")).unwrap();
        assert_eq!(cfg_env.profile_name, "cloud");

        let cfg_exp = AiConfig::from_env_map(&env, Some("laya")).unwrap();
        assert_eq!(cfg_exp.profile_name, "laya");

        let cfg_none = AiConfig::from_env_map(&HashMap::new(), None).unwrap();
        assert_eq!(cfg_none.profile_name, "cascade");
    }
}
