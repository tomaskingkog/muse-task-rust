//! 身份鉴权（Bearer / Cookie / 独立 Worker / 入驻 Worker）与 Origin 校验。

use axum::http::{HeaderMap, StatusCode};
use muse_core::{constant_time_eq, now_ts, sha256_hex};

use crate::state::{AuthConfig, InnerState};

#[derive(Debug, Clone, PartialEq)]
pub enum Principal {
    Owner,
    SharedCollaborator,
    Worker {
        name: String,
        capabilities: Option<Vec<String>>,
        max_concurrency: u32,
        token_expires: Option<f64>,
    },
    AnonDev,
}

impl Principal {
    pub fn is_owner(&self) -> bool {
        matches!(self, Principal::Owner | Principal::AnonDev)
    }

    pub fn worker_name(&self) -> Option<&str> {
        match self {
            Principal::Worker { name, .. } => Some(name.as_str()),
            _ => None,
        }
    }

    pub fn token_expires(&self) -> Option<f64> {
        match self {
            Principal::Worker { token_expires, .. } => *token_expires,
            _ => None,
        }
    }

    pub fn role_str(&self) -> &'static str {
        match self {
            Principal::Owner => "owner",
            Principal::SharedCollaborator => "collaborator",
            Principal::Worker { .. } => "worker",
            Principal::AnonDev => "owner",
        }
    }
}

pub fn extract_bearer(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get("authorization")?.to_str().ok()?;
    raw.strip_prefix("Bearer ")
        .or_else(|| raw.strip_prefix("bearer "))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub fn extract_session_cookie(headers: &HeaderMap) -> Option<String> {
    let raw = headers.get("cookie")?.to_str().ok()?;
    for part in raw.split(';') {
        let kv = part.trim();
        if let Some(val) = kv.strip_prefix("muse_session=") {
            if !val.is_empty() {
                return Some(val.to_string());
            }
        }
    }
    None
}

/// 严格对齐 v0.8.6 同源 Origin 校验（POST/DELETE 携带 Origin 时必须与 Host 同源）。
pub fn check_origin(headers: &HeaderMap) -> Result<(), (StatusCode, &'static str)> {
    let Some(origin) = headers.get("origin").and_then(|v| v.to_str().ok()) else {
        return Ok(());
    };
    let Some(host) = headers.get("host").and_then(|v| v.to_str().ok()) else {
        return Err((StatusCode::FORBIDDEN, "missing Host header"));
    };
    let Ok(parsed) = url::Url::parse(origin) else {
        return Err((StatusCode::FORBIDDEN, "invalid Origin header"));
    };
    let origin_host = match parsed.port() {
        Some(p) => format!("{}:{p}", parsed.host_str().unwrap_or("")),
        None => parsed.host_str().unwrap_or("").to_string(),
    };
    let host_only = host.split(':').next().unwrap_or(host);
    if origin_host == host || parsed.host_str() == Some(host_only) {
        Ok(())
    } else {
        Err((StatusCode::FORBIDDEN, "cross-origin request refused"))
    }
}

pub async fn authenticate(
    headers: &HeaderMap,
    cfg: &AuthConfig,
    inner: &InnerState,
) -> Option<Principal> {
    // 1. 检查会话 Cookie（仅主人登录看板产生）
    if let Some(sid) = extract_session_cookie(headers) {
        if let Some(&exp) = inner.sessions.get(&sid) {
            if now_ts() < exp {
                return Some(Principal::Owner);
            }
        }
    }

    // 2. 检查 Bearer Token
    if let Some(tok) = extract_bearer(headers) {
        // 优先检查数据库存储的 owner_token_hash
        if let Ok(Some(stored_hash)) = inner.store.get_setting("owner_token_hash").await {
            if constant_time_eq(&stored_hash, &sha256_hex(&tok)) {
                return Some(Principal::Owner);
            }
        }
        // 环境变量 owner_token
        if !cfg.owner_token.is_empty() && constant_time_eq(&cfg.owner_token, &tok) {
            return Some(Principal::Owner);
        }
        // 环境变量 COORDINATOR_WORKER_TOKENS
        if let Some(map) = &cfg.worker_tokens {
            for (name, spec) in map {
                if constant_time_eq(&spec.token, &tok) {
                    return Some(Principal::Worker {
                        name: name.clone(),
                        capabilities: spec.capabilities.clone(),
                        max_concurrency: spec.max_concurrency,
                        token_expires: None,
                    });
                }
            }
        }
        // 数据库动态入驻的 enroll_workers
        if let Ok(Some(ew)) = inner.store.lookup_enrolled_by_token(&tok).await {
            return Some(Principal::Worker {
                name: ew.worker,
                capabilities: ew.capabilities,
                max_concurrency: ew.max_concurrency,
                token_expires: None,
            });
        }
        // Muse 账户绑定的长期令牌（支持永久有效或定时失效）
        if let Ok(Some(acc)) = inner.store.lookup_account_by_token(&tok).await {
            let wname = if !acc.bound_worker.trim().is_empty() {
                acc.bound_worker.trim().to_string()
            } else {
                acc.code_name.to_lowercase()
            };
            let caps = if acc.capabilities.is_empty() {
                None
            } else {
                Some(acc.capabilities)
            };
            return Some(Principal::Worker {
                name: wname,
                capabilities: caps,
                max_concurrency: acc.max_concurrency.max(1),
                token_expires: acc.token_expires_at,
            });
        }
        // 旧共享令牌（仅在未配置独立身份 map 时有效）
        if cfg.worker_tokens.is_none()
            && !cfg.shared_token.is_empty()
            && constant_time_eq(&cfg.shared_token, &tok)
        {
            if cfg.owner_token.is_empty() {
                return Some(Principal::Owner);
            }
            return Some(Principal::SharedCollaborator);
        }
        return None;
    }

    // 3. 本地开发免鉴权模式
    if cfg.allow_no_auth
        && cfg.worker_tokens.is_none()
        && cfg.shared_token.is_empty()
        && cfg.owner_token.is_empty()
    {
        return Some(Principal::AnonDev);
    }

    None
}
