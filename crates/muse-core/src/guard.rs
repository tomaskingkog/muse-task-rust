//! 结果护栏：载荷大小限制（50KB）、敏感凭据模式拦截与验收门控。

use std::sync::OnceLock;

use regex::Regex;
use serde_json::Value;

use crate::constants::RESULT_MAX_BYTES;
use crate::error::{CoreError, CoreResult};

fn secret_patterns() -> &'static [(&'static str, Regex)] {
    static PATS: OnceLock<Vec<(&'static str, Regex)>> = OnceLock::new();
    PATS.get_or_init(|| {
        vec![
            (
                "private key block",
                Regex::new(r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----").unwrap(),
            ),
            (
                "OpenAI/sk key",
                Regex::new(r"\bsk-[A-Za-z0-9_-]{20,}\b").unwrap(),
            ),
            (
                "GitHub token",
                Regex::new(r"\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}\b").unwrap(),
            ),
            (
                "AWS access key",
                Regex::new(r"\bAKIA[0-9A-Z]{16}\b").unwrap(),
            ),
            (
                "Slack token",
                Regex::new(r"\bxox[baprs]-[A-Za-z0-9-]{10,}\b").unwrap(),
            ),
        ]
    })
}

pub fn secret_rejection(value: &Value, field_name: &str) -> Option<String> {
    let serialized = serde_json::to_string(value).unwrap_or_default();
    for (label, re) in secret_patterns() {
        if re.is_match(&serialized) {
            return Some(format!(
                "{field_name} appears to contain a secret ({label}); redact credentials before submitting"
            ));
        }
    }
    None
}

pub fn check_result_guardrails(
    result: &Value,
    acceptance: &str,
    acceptance_passed: Option<bool>,
) -> CoreResult<()> {
    let bytes = serde_json::to_string(result)
        .map(|s| s.len())
        .unwrap_or(usize::MAX);
    if bytes > RESULT_MAX_BYTES {
        return Err(CoreError::ResultRejected(format!(
            "result exceeds {RESULT_MAX_BYTES} bytes ({bytes}); upload large outputs as artifacts"
        )));
    }
    if let Some(reason) = secret_rejection(result, "result") {
        return Err(CoreError::ResultRejected(reason));
    }
    if !acceptance.trim().is_empty() && acceptance_passed != Some(true) {
        return Err(CoreError::ResultRejected(
            "task specifies acceptance criteria; confirm acceptance_passed=true after verification"
                .into(),
        ));
    }
    Ok(())
}
