//! Muse Task Rust 全局常量配置。

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// 解析语义化版本号（支持可选 `v` 前缀及附加后缀，如 `v0.8.7-rc1` -> `(0, 8, 7)`）。
pub fn parse_semver(raw: &str) -> Option<(u64, u64, u64)> {
    let cleaned = raw.trim().trim_start_matches(['v', 'V']);
    let core = cleaned.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major: u64 = parts.next()?.parse().ok()?;
    let minor: u64 = parts.next().unwrap_or("0").parse().ok()?;
    let patch: u64 = parts.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

/// 判断 `target` 是否严格高于 `current`（按主.次.修订数字段比较）。
pub fn is_newer_version(target: &str, current: &str) -> bool {
    match (parse_semver(target), parse_semver(current)) {
        (Some(t), Some(c)) => t > c,
        _ => false,
    }
}

pub const MAX_RETRIES: u32 = 2;
pub const HEARTBEAT_TIMEOUT_SEC: f64 = 300.0;
pub const STALL_TIMEOUT_SEC: f64 = 900.0;
pub const WORKER_ONLINE_SEC: f64 = 120.0;
pub const OFFLINE_ALERT_SEC: f64 = 600.0;
pub const REAP_LIMIT: u32 = 3;
pub const REDISPATCH_OFFLINE_SEC: f64 = 300.0;
pub const PARKED_ALERT_SEC: f64 = 1800.0;

pub const EVENT_LIMIT: usize = 10_000;
pub const EVENT_DETAIL_MAX_BYTES: usize = 4096;
pub const MAX_TASKS: usize = 10_000;
pub const MAX_CONTEXT_CHARS: usize = 500_000;
pub const MAX_WORKERS: usize = 256;
pub const MAX_PROCESSED_KEYS: usize = 50_000;
pub const RESULT_MAX_BYTES: usize = 50_000;
pub const MAX_UPSTREAM_ENVELOPE_BYTES: usize = 4 * 1024 * 1024;

pub const PRIORITY_MIN: i32 = -1000;
pub const PRIORITY_MAX: i32 = 1000;

pub const QUOTA_HIGH_PERCENT: f64 = 50.0;
pub const QUOTA_YIELD_FRESH_SEC: f64 = 900.0;
pub const QUOTA_YIELD_WINDOW_SEC: f64 = 60.0;
pub const QUOTA_REPORT_MAX_AGE_SEC: f64 = 7.0 * 86_400.0;
pub const QUOTA_URGENT_PRIORITY: i32 = 900;

pub const DEFAULT_MAX_CONCURRENCY: u32 = 10;
pub const MIN_MAX_CONCURRENCY: u32 = 5;
pub const MAX_MAX_CONCURRENCY: u32 = 32;

pub const MIN_TOKEN_LEN: usize = 32;

pub const RATE_LIMIT_PER_MIN: u32 = 1200;
pub const RATE_LIMIT_CREATE_PER_MIN: u32 = 600;

pub const LOCK_TTL_MIN: u64 = 10;
pub const LOCK_TTL_MAX: u64 = 86_400;
pub const LOCK_TTL_DEFAULT: u64 = 300;
