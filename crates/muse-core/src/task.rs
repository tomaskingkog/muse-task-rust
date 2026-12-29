//! 核心领域模型：Task、WorkerCard、Event、双账本、产物引用。

use std::collections::HashMap;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::constants::{
    DEFAULT_MAX_CONCURRENCY, QUOTA_HIGH_PERCENT, QUOTA_REPORT_MAX_AGE_SEC, WORKER_ONLINE_SEC,
};
use crate::identity::effective_display;

pub fn now_ts() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Pending,
    Running,
    Done,
    Failed,
    InputRequired,
    Canceled,
}

impl TaskStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            TaskStatus::Pending => "pending",
            TaskStatus::Running => "running",
            TaskStatus::Done => "done",
            TaskStatus::Failed => "failed",
            TaskStatus::InputRequired => "input_required",
            TaskStatus::Canceled => "canceled",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "pending" => Some(Self::Pending),
            "running" => Some(Self::Running),
            "done" => Some(Self::Done),
            "failed" => Some(Self::Failed),
            "input_required" => Some(Self::InputRequired),
            "canceled" => Some(Self::Canceled),
            _ => None,
        }
    }

    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Canceled)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Artifact {
    pub name: String,
    pub url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct TaskLedger {
    #[serde(default)]
    pub known_facts: Vec<Value>,
    #[serde(default)]
    pub unknowns: Vec<Value>,
    #[serde(default)]
    pub assumptions: Vec<Value>,
    #[serde(default)]
    pub plan: Vec<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ProgressLedger {
    #[serde(default)]
    pub completion: f64,
    #[serde(default)]
    pub stalled: bool,
    #[serde(default)]
    pub next_action: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub title: String,
    pub prompt: String,
    pub status: TaskStatus,
    pub result: Option<Value>,
    pub error: Option<Value>,
    pub retries: u32,
    pub created_at: f64,
    pub finished_at: Option<f64>,
    pub depends_on: Vec<String>,
    pub context: String,
    pub claimed_by: String,
    pub heartbeat_at: f64,
    pub priority: i32,
    pub idempotency_key: String,
    pub artifacts: Vec<Artifact>,
    pub required_capabilities: Vec<String>,
    pub role: String,
    pub expected_output: String,
    pub acceptance: String,
    pub budget: Value,
    pub task_ledger: Value,
    pub progress_ledger: Value,
    pub stall_count: u32,
    pub input_request: Option<Value>,
    pub updated_at: f64,
    pub claim_id: String,
    pub notified: bool,
    pub created_by: String,
    pub notification_recovery_pending: bool,
    pub notification_delivered_channels: Vec<String>,
    pub quota_yield_since: Option<f64>,
    pub notification_settled_no_channel: bool,
    pub assigned_worker: String,
    pub attachments: Vec<Value>,
    pub deadline_at: Option<f64>,
    pub deadline_action: String,
    pub stale_notified: bool,
    pub reap_count: u32,
    #[serde(default)]
    pub callback_url: String,
    #[serde(default)]
    pub external_ref: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaTier {
    High = 0,
    Low = 1,
    Unknown = 2,
    Exhausted = 3,
}

impl QuotaTier {
    pub fn as_str(&self) -> &'static str {
        match self {
            QuotaTier::High => "high",
            QuotaTier::Low => "low",
            QuotaTier::Unknown => "unknown",
            QuotaTier::Exhausted => "exhausted",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerCard {
    pub name: String,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default = "default_unknown")]
    pub model_tier: String,
    #[serde(default = "default_unknown")]
    pub cost_level: String,
    #[serde(default = "default_concurrency")]
    pub max_concurrency: u32,
    #[serde(default)]
    pub last_seen: f64,
    #[serde(default)]
    pub done: u64,
    #[serde(default)]
    pub failed: u64,
    #[serde(default)]
    pub dispatch_priority: i32,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub seq: Option<u64>,
    #[serde(default)]
    pub weekly_free_quota_percent: Option<f64>,
    #[serde(default)]
    pub weekly_free_quota_resets_at: Option<f64>,
    #[serde(default)]
    pub weekly_free_quota_updated_at: Option<f64>,
    #[serde(default)]
    pub quota_used: Option<f64>,
    #[serde(default)]
    pub quota_remaining: Option<f64>,
    #[serde(default)]
    pub quota_total: Option<f64>,
    #[serde(default)]
    pub quota_unit: String,
    #[serde(default)]
    pub cumulative_usage_tokens: u64,
    #[serde(default)]
    pub cumulative_usage_cost: f64,
    #[serde(default)]
    pub quota_alert_sent_reset_at: Option<f64>,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub meta: HashMap<String, Value>,
}

fn default_unknown() -> String {
    "unknown".to_string()
}

fn default_concurrency() -> u32 {
    DEFAULT_MAX_CONCURRENCY
}

impl WorkerCard {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            capabilities: Vec::new(),
            tools: Vec::new(),
            model_tier: "unknown".into(),
            cost_level: "unknown".into(),
            max_concurrency: DEFAULT_MAX_CONCURRENCY,
            last_seen: 0.0,
            done: 0,
            failed: 0,
            dispatch_priority: 0,
            display_name: String::new(),
            seq: None,
            weekly_free_quota_percent: None,
            weekly_free_quota_resets_at: None,
            weekly_free_quota_updated_at: None,
            quota_used: None,
            quota_remaining: None,
            quota_total: None,
            quota_unit: String::new(),
            cumulative_usage_tokens: 0,
            cumulative_usage_cost: 0.0,
            quota_alert_sent_reset_at: None,
            email: String::new(),
            version: String::new(),
            meta: HashMap::new(),
        }
    }

    pub fn is_online(&self, now: f64) -> bool {
        self.last_seen > 0.0 && (now - self.last_seen) <= WORKER_ONLINE_SEC
    }

    pub fn display(&self) -> String {
        effective_display(&self.name, Some(&self.display_name), self.seq)
    }

    pub fn effective_remaining_percent(&self, now: f64) -> Option<f64> {
        if let Some(resets) = self.weekly_free_quota_resets_at {
            if resets > 0.0 && now >= resets {
                return None;
            }
        }
        if let Some(updated) = self.weekly_free_quota_updated_at {
            if now - updated > QUOTA_REPORT_MAX_AGE_SEC {
                return None;
            }
        }
        if let Some(pct) = self.weekly_free_quota_percent {
            return Some(pct.clamp(0.0, 100.0));
        }
        match (self.quota_remaining, self.quota_total) {
            (Some(rem), Some(tot)) if tot > 0.0 => Some(((rem / tot) * 100.0).clamp(0.0, 100.0)),
            _ => match (self.quota_used, self.quota_total) {
                (Some(used), Some(tot)) if tot > 0.0 => {
                    Some((((tot - used) / tot) * 100.0).clamp(0.0, 100.0))
                }
                _ => None,
            },
        }
    }

    pub fn quota_tier(&self, now: f64) -> QuotaTier {
        let Some(pct) = self.effective_remaining_percent(now) else {
            return QuotaTier::Unknown;
        };
        if pct <= 0.0 {
            QuotaTier::Exhausted
        } else if pct >= QUOTA_HIGH_PERCENT {
            QuotaTier::High
        } else {
            QuotaTier::Low
        }
    }

    /// 精确对齐 v0.7.78 executing_this_task：必须 fresh 心跳 + (busy 或 executing) + id 匹配。
    pub fn is_executing_task(&self, task_id: &str, now: f64) -> bool {
        if !self.is_online(now) {
            return false;
        }
        let in_list = |key: &str| -> bool {
            self.meta
                .get(key)
                .and_then(|v| v.as_array())
                .map(|arr| arr.iter().any(|x| x.as_str() == Some(task_id)))
                .unwrap_or(false)
        };
        let id_match = self
            .meta
            .get("executing_task")
            .and_then(|v| v.as_str())
            .map(|s| s == task_id)
            .unwrap_or(false)
            || in_list("executing")
            || in_list("executing_tasks");

        let active = self.meta.get("busy").and_then(|v| v.as_bool()) == Some(true)
            || self.meta.get("executing").and_then(|v| v.as_bool()) == Some(true)
            || in_list("executing");

        id_match && active
    }

    /// v0.8.3 租约保护：在线且 busy/executing 信号为真。
    pub fn is_presence_busy(&self, now: f64) -> bool {
        if !self.is_online(now) {
            return false;
        }
        self.meta.get("busy").and_then(|v| v.as_bool()) == Some(true)
            || self.meta.get("executing").and_then(|v| v.as_bool()) == Some(true)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Event {
    pub seq: u64,
    pub ts: f64,
    #[serde(rename = "type")]
    pub event_type: String,
    pub task_id: String,
    pub worker: String,
    pub detail: Value,
}
