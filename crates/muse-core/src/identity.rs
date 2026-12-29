//! 独立 Worker 身份校验、令牌强度校验、显示名规则与常量时间比较。

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::constants::{
    DEFAULT_MAX_CONCURRENCY, MAX_MAX_CONCURRENCY, MIN_MAX_CONCURRENCY, MIN_TOKEN_LEN,
};
use crate::error::{CoreError, CoreResult};

const PLACEHOLDERS: &[&str] = &[
    "change-me",
    "changeme",
    "replace-me",
    "your-token",
    "your_token",
    "example-token",
    "placeholder",
];

const RESERVED_WORKERS: &[&str] = &["owner", "all", "system"];

const LEGACY_DISPLAY: &[(&str, &str)] = &[
    ("muse-main", "老大"),
    ("muse-2", "老二"),
    ("muse-3", "老三"),
    ("muse-4", "老四"),
    ("muse-5", "老五"),
];

const RESERVED_DISPLAY: &[&str] = &[
    "owner", "all", "system", "主人", "系统", "老大", "老二", "老三", "老四", "老五",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerTokenSpec {
    pub token: String,
    pub capabilities: Option<Vec<String>>,
    pub max_concurrency: u32,
}

pub fn floor_concurrency(value: u32) -> u32 {
    value.clamp(MIN_MAX_CONCURRENCY, MAX_MAX_CONCURRENCY)
}

pub fn valid_worker_name(name: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$").unwrap());
    re.is_match(name)
}

pub fn is_reserved_worker(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    RESERVED_WORKERS.iter().any(|r| *r == lower)
}

pub fn check_token_strength(name: &str, value: &str) -> CoreResult<()> {
    if value.is_empty() {
        return Ok(());
    }
    if PLACEHOLDERS.contains(&value)
        || value.starts_with("change-me-")
        || value.starts_with("replace-me-")
    {
        return Err(CoreError::Validation(format!(
            "{name} is still the example placeholder; set a long random token (openssl rand -hex 32)"
        )));
    }
    if value.len() < MIN_TOKEN_LEN {
        return Err(CoreError::Validation(format!(
            "{name} is too short ({} chars); use at least {MIN_TOKEN_LEN} random characters",
            value.len()
        )));
    }
    Ok(())
}

pub fn sha256_hex(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    hex::encode(hasher.finalize())
}

pub fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    ab.ct_eq(bb).into()
}

pub fn seq_name(seq: u64) -> String {
    format!("muse{:02}", seq)
}

pub fn effective_display(name: &str, display_name: Option<&str>, seq: Option<u64>) -> String {
    if let Some(d) = display_name {
        if !d.is_empty() {
            return d.to_string();
        }
    }
    if let Some((_, label)) = LEGACY_DISPLAY.iter().find(|(k, _)| *k == name) {
        return (*label).to_string();
    }
    if let Some(s) = seq {
        if s > 0 {
            return seq_name(s);
        }
    }
    if name.is_empty() {
        "?".to_string()
    } else {
        name.to_string()
    }
}

pub fn validate_display_name(value: &str) -> CoreResult<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.chars().count() > 32 {
        return Err(CoreError::Validation(
            "display_name must be 1-32 chars".into(),
        ));
    }
    let lower = trimmed.to_lowercase();
    if RESERVED_DISPLAY.iter().any(|r| *r == lower) {
        return Err(CoreError::Validation("display_name is reserved".into()));
    }
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"^[^\W_][\w ._-]{0,31}$").unwrap());
    if !re.is_match(trimmed) {
        return Err(CoreError::Validation(
            "display_name must be 1-32 letters/digits/space/._- and not reserved".into(),
        ));
    }
    Ok(trimmed.to_string())
}

/// 解析 `COORDINATOR_WORKER_TOKENS` JSON，严格 fail-closed。
pub fn parse_worker_tokens(raw: &str) -> CoreResult<HashMap<String, WorkerTokenSpec>> {
    if raw.trim().is_empty() {
        return Ok(HashMap::new());
    }
    let parsed: serde_json::Value = serde_json::from_str(raw).map_err(|_| {
        CoreError::Validation(
            "COORDINATOR_WORKER_TOKENS must be a JSON object mapping worker name to token".into(),
        )
    })?;
    let obj = parsed.as_object().ok_or_else(|| {
        CoreError::Validation(
            "COORDINATOR_WORKER_TOKENS must be a JSON object mapping worker name to token".into(),
        )
    })?;

    let mut out = HashMap::new();
    let mut seen_tokens: HashMap<String, String> = HashMap::new();

    for (name, spec) in obj {
        if !valid_worker_name(name) {
            return Err(CoreError::Validation(format!(
                "invalid worker name in COORDINATOR_WORKER_TOKENS: {name:?}"
            )));
        }
        if is_reserved_worker(name) {
            return Err(CoreError::Validation(format!(
                "worker name {name:?} in COORDINATOR_WORKER_TOKENS is reserved"
            )));
        }

        let (token, caps_val, mc_val) = match spec {
            serde_json::Value::String(s) => (s.clone(), None, None),
            serde_json::Value::Object(m) => {
                let tok = m
                    .get("token")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let caps = m.get("capabilities").or_else(|| m.get("caps")).cloned();
                let mc = m.get("max_concurrency").cloned();
                (tok, caps, mc)
            }
            _ => {
                return Err(CoreError::Validation(format!(
                    "worker {name}: entry must be a token string or object"
                )));
            }
        };

        if token.is_empty() {
            return Err(CoreError::Validation(format!(
                "worker {name}: missing token"
            )));
        }
        check_token_strength(&format!("COORDINATOR_WORKER_TOKENS[{name}]"), &token)?;
        if let Some(prev) = seen_tokens.insert(token.clone(), name.clone()) {
            return Err(CoreError::Validation(format!(
                "workers {prev} and {name} share a token; each worker needs its own"
            )));
        }

        let capabilities = match caps_val {
            None | Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::String(s)) => {
                let mut set = HashSet::new();
                let mut list = Vec::new();
                for part in s.split(',') {
                    let t = part.trim();
                    if !t.is_empty() && set.insert(t.to_string()) {
                        list.push(t.to_string());
                    }
                }
                Some(list)
            }
            Some(serde_json::Value::Array(arr)) => {
                let mut set = HashSet::new();
                let mut list = Vec::new();
                for item in arr {
                    let s = match item {
                        serde_json::Value::String(v) => v,
                        other => other.to_string(),
                    };
                    let t = s.trim();
                    if !t.is_empty() && set.insert(t.to_string()) {
                        list.push(t.to_string());
                    }
                }
                Some(list)
            }
            _ => {
                return Err(CoreError::Validation(format!(
                    "worker {name}: capabilities must be a list"
                )));
            }
        };

        let max_concurrency = match mc_val {
            None | Some(serde_json::Value::Null) => DEFAULT_MAX_CONCURRENCY,
            Some(serde_json::Value::Number(n)) => {
                let Some(v) = n.as_u64() else {
                    return Err(CoreError::Validation(format!(
                        "worker {name}: max_concurrency must be 1-32"
                    )));
                };
                if !(1..=32).contains(&v) {
                    return Err(CoreError::Validation(format!(
                        "worker {name}: max_concurrency must be 1-32"
                    )));
                }
                floor_concurrency(v as u32)
            }
            _ => {
                return Err(CoreError::Validation(format!(
                    "worker {name}: max_concurrency must be 1-32"
                )));
            }
        };

        out.insert(
            name.clone(),
            WorkerTokenSpec {
                token,
                capabilities,
                max_concurrency,
            },
        );
    }

    Ok(out)
}
