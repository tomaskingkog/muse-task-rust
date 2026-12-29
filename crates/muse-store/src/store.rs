//! SQLite 持久化封装：任务队列、群聊、入驻、资源锁、设置与加密包存储。

use std::path::Path;

use muse_core::{
    Event, Task, TaskQueue, TaskStatus, WorkerCard, floor_concurrency, now_ts, sha256_hex,
};
use rand::RngCore;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::StoreResult;
use crate::schema::init_schema;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnrolledWorker {
    pub worker: String,
    pub token_hash: String,
    pub capabilities: Option<Vec<String>>,
    pub max_concurrency: u32,
    pub enrolled_at: f64,
    pub token_expires_at: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreauthEntry {
    pub worker: String,
    pub capabilities: Option<Vec<String>>,
    pub max_concurrency: u32,
    pub created_at: f64,
    pub expires_at: f64,
    pub claimed_at: Option<f64>,
    pub revoked_at: Option<f64>,
    pub claim_code_hash: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatMessage {
    pub id: String,
    pub thread_id: String,
    pub ts: f64,
    pub sender: String,
    pub to: String,
    pub body: String,
    #[serde(default)]
    pub recipients: Vec<String>,
    #[serde(default)]
    pub file_ids: Vec<String>,
    #[serde(default)]
    pub links: Vec<String>,
    #[serde(default)]
    pub reply_to: String,
    #[serde(default)]
    pub read_by: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResourceLock {
    pub resource: String,
    pub worker: String,
    pub task_id: String,
    pub claimed_at: f64,
    pub expires_at: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientConfig {
    pub version: i64,
    pub hub_url: String,
    pub poll_seconds: i64,
    pub updated_at: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SealedSecret {
    pub id: String,
    pub sender: String,
    pub recipient: String,
    pub expires_at: f64,
    pub data: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HubFile {
    pub id: String,
    pub name: String,
    pub size: usize,
    pub content_type: String,
    pub uploader: String,
    pub recipient: String,
    pub sha256: String,
    pub created_at: f64,
    pub content_b64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScheduleRecord {
    pub id: String,
    pub title: String,
    pub prompt: String,
    pub interval_minutes: u64,
    pub assigned_worker: String,
    pub priority: i32,
    pub required_capabilities: Vec<String>,
    pub created_at: f64,
    pub last_run_at: Option<f64>,
}

fn default_account_currency() -> String {
    "USD".to_string()
}

fn default_account_status() -> String {
    "active".to_string()
}

fn default_account_level() -> String {
    "L1".to_string()
}

/// 根据国家/地区自动生成随机真实感姓名（用于单条与批量开户）。
pub fn generate_random_name(country: &str) -> String {
    let c = country.trim().to_uppercase();
    let mut rng = rand::thread_rng();
    let mut bytes = [0u8; 4];
    rng.fill_bytes(&mut bytes);
    let idx1 = u16::from_le_bytes([bytes[0], bytes[1]]) as usize;
    let idx2 = u16::from_le_bytes([bytes[2], bytes[3]]) as usize;

    match c.as_str() {
        "CN" | "TW" | "HK" | "MO" | "ZH" | "中国" => {
            const SURNAMES: &[&str] = &[
                "林", "陈", "张", "王", "李", "周", "吴", "徐", "孙", "胡", "朱", "高", "何",
                "郭", "马", "罗", "梁", "宋", "郑", "谢", "韩", "唐", "冯", "许", "沈", "苏",
            ];
            const GIVEN: &[&str] = &[
                "致远", "语桐", "明轩", "嘉宁", "子墨", "清欢", "景行", "思源", "若溪", "文博",
                "星辰", "安然", "云舒", "浩然", "知夏", "沐阳", "锦程", "书瑶", "宇航", "诗涵",
                "峻熙", "晨曦", "泽宇", "婉清",
            ];
            format!(
                "{}{}",
                SURNAMES[idx1 % SURNAMES.len()],
                GIVEN[idx2 % GIVEN.len()]
            )
        }
        "JP" | "JAPAN" | "日本" => {
            const FIRST: &[&str] = &[
                "Haruto", "Yuto", "Sota", "Ren", "Kaito", "Yui", "Hina", "Aoi", "Sakura", "Mio",
                "Riku", "Hana", "Takumi", "Yuna", "Kenta", "Mei",
            ];
            const LAST: &[&str] = &[
                "Sato", "Suzuki", "Takahashi", "Tanaka", "Watanabe", "Ito", "Yamamoto",
                "Nakamura", "Kobayashi", "Kato", "Yoshida", "Yamada", "Sasaki", "Morita",
            ];
            format!(
                "{} {}",
                FIRST[idx1 % FIRST.len()],
                LAST[idx2 % LAST.len()]
            )
        }
        "KR" | "KOREA" | "韩国" => {
            const FIRST: &[&str] = &[
                "Minjun", "Seojun", "Jiho", "Doyun", "Seoyeon", "Jiwoo", "Haerin", "Yuna",
                "Jiwon", "Hyunwoo", "Sujin", "Jaehee",
            ];
            const LAST: &[&str] = &[
                "Kim", "Lee", "Park", "Choi", "Jung", "Kang", "Cho", "Yoon", "Jang", "Lim",
            ];
            format!(
                "{} {}",
                FIRST[idx1 % FIRST.len()],
                LAST[idx2 % LAST.len()]
            )
        }
        "DE" | "AT" | "CH" | "德国" => {
            const FIRST: &[&str] = &[
                "Lukas", "Leon", "Felix", "Jonas", "Maximilian", "Hannah", "Mia", "Emma",
                "Sofia", "Clara", "Noah", "Paul",
            ];
            const LAST: &[&str] = &[
                "Mueller", "Schmidt", "Schneider", "Fischer", "Weber", "Meyer", "Wagner",
                "Becker", "Schulz", "Hoffmann",
            ];
            format!(
                "{} {}",
                FIRST[idx1 % FIRST.len()],
                LAST[idx2 % LAST.len()]
            )
        }
        "FR" | "法国" => {
            const FIRST: &[&str] = &[
                "Lucas", "Hugo", "Louis", "Gabriel", "Arthur", "Emma", "Louise", "Chloe",
                "Alice", "Camille", "Jules", "Lea",
            ];
            const LAST: &[&str] = &[
                "Martin", "Bernard", "Dubois", "Thomas", "Robert", "Richard", "Petit",
                "Durand", "Leroy", "Moreau",
            ];
            format!(
                "{} {}",
                FIRST[idx1 % FIRST.len()],
                LAST[idx2 % LAST.len()]
            )
        }
        _ => {
            const FIRST: &[&str] = &[
                "Liam", "Noah", "Oliver", "Ethan", "Lucas", "Mason", "Logan", "James", "Aiden",
                "Henry", "Emma", "Olivia", "Ava", "Sophia", "Mia", "Amelia", "Harper", "Chloe",
                "Grace", "Ella", "Daniel", "Nathan", "Caleb", "Claire",
            ];
            const LAST: &[&str] = &[
                "Carter", "Brooks", "Parker", "Reed", "Morgan", "Bennett", "Hayes", "Foster",
                "Collins", "Mitchell", "Cooper", "Turner", "Phillips", "Campbell", "Evans",
                "Edwards", "Stewart", "Morris", "Rogers", "Ward", "Price", "Ross", "Wood", "Cole",
            ];
            format!(
                "{} {}",
                FIRST[idx1 % FIRST.len()],
                LAST[idx2 % LAST.len()]
            )
        }
    }
}

/// 校验并规范化职位等级（仅允许 L1..L5）。
pub fn normalize_account_level(raw: &str) -> Option<String> {
    let up = raw.trim().to_uppercase();
    if up.is_empty() {
        return Some("L1".into());
    }
    match up.as_str() {
        "L1" | "L2" | "L3" | "L4" | "L5" => Some(up),
        _ => None,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MuseAccount {
    pub id: String,
    pub code_name: String,
    #[serde(default)]
    pub name: String,
    pub email: String,
    #[serde(default)]
    pub country: String,
    #[serde(default)]
    pub registered_at: String,
    #[serde(default = "default_account_level")]
    pub level: String,
    #[serde(default)]
    pub bound_worker: String,
    #[serde(default)]
    pub register_log: String,
    #[serde(default)]
    pub token_capacity: i64,
    #[serde(default)]
    pub token_used: i64,
    #[serde(default)]
    pub token_remaining: i64,
    #[serde(default)]
    pub remaining_percent: Option<f64>,
    #[serde(default)]
    pub weekly_usage_percent: Option<f64>,
    #[serde(default)]
    pub weekly_remaining_percent: Option<f64>,
    #[serde(default)]
    pub weekly_limit_total_tokens: Option<i64>,
    #[serde(default)]
    pub weekly_used_tokens: Option<i64>,
    #[serde(default)]
    pub weekly_remaining_tokens: Option<i64>,
    #[serde(default)]
    pub extra_tokens_remaining: Option<i64>,
    #[serde(default)]
    pub extra_tokens_used_percent: Option<f64>,
    #[serde(default)]
    pub weekly_limit_reset_at: String,
    #[serde(default)]
    pub subscription: String,
    #[serde(default)]
    pub account_owner: String,
    #[serde(default)]
    pub assistant_name: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub reported_at: String,
    #[serde(default)]
    pub balance: f64,
    #[serde(default = "default_account_currency")]
    pub currency: String,
    #[serde(default = "default_account_status")]
    pub status: String,
    #[serde(default)]
    pub last_synced_at: Option<f64>,
    #[serde(default)]
    pub extra: Value,
    #[serde(default)]
    pub api_token: String,
    #[serde(default)]
    pub token_hash: String,
    #[serde(default)]
    pub token_expires_at: Option<f64>,
    #[serde(default)]
    pub token_updated_at: Option<f64>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default = "default_account_concurrency")]
    pub max_concurrency: u32,
    pub created_at: f64,
    pub updated_at: f64,
}

fn default_account_concurrency() -> u32 {
    10
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AccountQuotaUpdate {
    pub token_capacity: Option<i64>,
    pub token_used: Option<i64>,
    pub token_remaining: Option<i64>,
    pub delta_used: Option<i64>,
    pub remaining_percent: Option<f64>,
    pub weekly_usage_percent: Option<f64>,
    pub weekly_remaining_percent: Option<f64>,
    pub weekly_limit_total_tokens: Option<i64>,
    pub weekly_used_tokens: Option<i64>,
    pub weekly_remaining_tokens: Option<i64>,
    pub extra_tokens_remaining: Option<i64>,
    pub extra_tokens_used_percent: Option<f64>,
    pub weekly_limit_reset_at: Option<String>,
    pub subscription: Option<String>,
    pub account_owner: Option<String>,
    pub assistant_name: Option<String>,
    pub source: Option<String>,
    pub reported_at: Option<String>,
    pub balance: Option<f64>,
    pub currency: Option<String>,
    pub status: Option<String>,
    pub register_log: Option<String>,
    pub bound_worker: Option<String>,
    pub extra: Option<Value>,
}

impl MuseAccount {
    /// 统一归一化已用/剩余 Token 与百分比。
    pub fn recompute_quota(&mut self) {
        self.token_capacity = self.token_capacity.max(0);
        self.token_used = self.token_used.max(0);
        if self.token_capacity > 0 {
            if self.token_remaining <= 0 && self.token_used == 0 {
                self.token_remaining = self.token_capacity;
            } else {
                self.token_remaining = self.token_remaining.clamp(0, self.token_capacity);
            }
            if self.weekly_usage_percent.is_none() {
                let pct = (self.token_remaining as f64 / self.token_capacity as f64) * 100.0;
                self.remaining_percent = Some(pct.clamp(0.0, 100.0));
            }
        } else {
            self.token_remaining = self.token_remaining.max(0);
            if let Some(p) = self.remaining_percent {
                self.remaining_percent = Some(p.clamp(0.0, 100.0));
            }
        }
    }

    /// 应用外部 API 回传的额度与余额更新（原生兼容 Muse 回传 JSON 格式）。
    pub fn apply_quota_update(&mut self, upd: AccountQuotaUpdate, now: f64) {
        let cap_changed = upd.token_capacity.is_some() || upd.weekly_limit_total_tokens.is_some();
        if let Some(cap) = upd.weekly_limit_total_tokens.or(upd.token_capacity) {
            self.token_capacity = cap.max(0);
            if upd.weekly_limit_total_tokens.is_some() {
                self.weekly_limit_total_tokens = Some(cap.max(0));
            }
        }
        if let Some(used) = upd.weekly_used_tokens.or(upd.token_used) {
            self.token_used = used.max(0);
            if upd.weekly_used_tokens.is_some() {
                self.weekly_used_tokens = Some(used.max(0));
            }
        }
        if let Some(delta) = upd.delta_used {
            self.token_used = (self.token_used + delta).max(0);
        }
        if let Some(rem) = upd.weekly_remaining_tokens.or(upd.token_remaining) {
            self.token_remaining = rem.max(0);
            if upd.weekly_remaining_tokens.is_some() {
                self.weekly_remaining_tokens = Some(rem.max(0));
            }
            if upd.token_used.is_none()
                && upd.weekly_used_tokens.is_none()
                && upd.delta_used.is_none()
                && self.token_capacity > 0
            {
                self.token_used = (self.token_capacity - self.token_remaining).max(0);
            }
        } else if upd.token_used.is_some()
            || upd.weekly_used_tokens.is_some()
            || upd.delta_used.is_some()
            || cap_changed
        {
            if self.token_capacity > 0 {
                self.token_remaining = (self.token_capacity - self.token_used).max(0);
            }
        }
        if let Some(extra_rem) = upd.extra_tokens_remaining {
            self.extra_tokens_remaining = Some(extra_rem.max(0));
        }
        if let Some(extra_pct) = upd.extra_tokens_used_percent {
            self.extra_tokens_used_percent = Some(extra_pct.clamp(0.0, 100.0));
        }
        // Muse 周额度百分比（支持同时传 weekly_usage_percent 与 weekly_remaining_percent）
        if let Some(rem_pct_raw) = upd.weekly_remaining_percent {
            let rem_pct = rem_pct_raw.clamp(0.0, 100.0);
            self.weekly_remaining_percent = Some(rem_pct);
            self.remaining_percent = Some(rem_pct);
            let usage_pct = upd
                .weekly_usage_percent
                .map(|u| u.clamp(0.0, 100.0))
                .unwrap_or_else(|| (100.0 - rem_pct).clamp(0.0, 100.0));
            self.weekly_usage_percent = Some(usage_pct);
            if self.token_capacity > 0
                && upd.token_used.is_none()
                && upd.weekly_used_tokens.is_none()
                && upd.token_remaining.is_none()
                && upd.weekly_remaining_tokens.is_none()
                && upd.delta_used.is_none()
            {
                self.token_used =
                    ((self.token_capacity as f64) * (usage_pct / 100.0)).round() as i64;
                self.token_remaining = (self.token_capacity - self.token_used).max(0);
            }
        } else if let Some(usage_pct) = upd.weekly_usage_percent {
            let clamped = usage_pct.clamp(0.0, 100.0);
            let rem_pct = (100.0 - clamped).clamp(0.0, 100.0);
            self.weekly_usage_percent = Some(clamped);
            self.weekly_remaining_percent = Some(rem_pct);
            self.remaining_percent = Some(rem_pct);
            if self.token_capacity > 0
                && upd.token_used.is_none()
                && upd.weekly_used_tokens.is_none()
                && upd.token_remaining.is_none()
                && upd.weekly_remaining_tokens.is_none()
                && upd.delta_used.is_none()
            {
                self.token_used = ((self.token_capacity as f64) * (clamped / 100.0)).round() as i64;
                self.token_remaining = (self.token_capacity - self.token_used).max(0);
            }
        } else if let Some(pct) = upd.remaining_percent {
            self.remaining_percent = Some(pct.clamp(0.0, 100.0));
        } else if self.token_capacity > 0 {
            let pct = (self.token_remaining as f64 / self.token_capacity as f64) * 100.0;
            self.remaining_percent = Some(pct.clamp(0.0, 100.0));
        }
        if let Some(reset_at) = upd.weekly_limit_reset_at {
            self.weekly_limit_reset_at = reset_at.trim().to_string();
        }
        if let Some(sub) = upd.subscription {
            self.subscription = sub.trim().to_string();
        }
        if let Some(owner) = upd.account_owner {
            self.account_owner = owner.trim().to_string();
        }
        if let Some(assistant) = upd.assistant_name {
            self.assistant_name = assistant.trim().to_string();
        }
        if let Some(src) = upd.source {
            self.source = src.trim().to_string();
        }
        if let Some(rep) = upd.reported_at {
            self.reported_at = rep.trim().to_string();
        }
        if let Some(bal) = upd.balance {
            self.balance = bal;
        }
        if let Some(cur) = upd.currency {
            let c = cur.trim();
            if !c.is_empty() {
                self.currency = c.to_string();
            }
        }
        if let Some(log) = upd.register_log {
            self.register_log = log;
        }
        if let Some(bw) = upd.bound_worker {
            let w = bw.trim();
            if !w.is_empty() {
                self.bound_worker = w.to_string();
            }
        }
        if let Some(extra) = upd.extra {
            if let (Some(dst), Some(src)) = (self.extra.as_object_mut(), extra.as_object()) {
                for (k, v) in src {
                    dst.insert(k.clone(), v.clone());
                }
            } else {
                self.extra = extra;
            }
        }
        if let Some(st) = upd.status {
            let s = st.trim();
            if !s.is_empty() {
                self.status = s.to_string();
            }
        } else if self.status != "suspended" {
            let has_extra = self.extra_tokens_remaining.is_some_and(|v| v > 0);
            if ((self.token_capacity > 0 && self.token_remaining <= 0)
                || self.remaining_percent.is_some_and(|p| p <= 0.0))
                && !has_extra
            {
                self.status = "exhausted".into();
            } else if self.remaining_percent.is_some_and(|p| p < 20.0) {
                self.status = "low_balance".into();
            } else {
                self.status = "active".into();
            }
        }
        self.last_synced_at = Some(now);
        self.updated_at = now;
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatThread {
    pub id: String,
    pub title: String,
    pub created_by: String,
    pub members: Vec<String>,
    pub created_at: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuthRequest {
    pub request_id: String,
    pub site: String,
    pub worker: String,
    pub task_id: String,
    pub status: String,
    pub created_at: f64,
    pub approved_at: Option<f64>,
}

pub struct SqliteStore {
    conn: Connection,
}

impl SqliteStore {
    pub fn open<P: AsRef<Path>>(path: P) -> StoreResult<Self> {
        let conn = Connection::open(path)?;
        init_schema(&conn)?;
        Ok(Self { conn })
    }

    pub fn open_in_memory() -> StoreResult<Self> {
        let conn = Connection::open_in_memory()?;
        init_schema(&conn)?;
        Ok(Self { conn })
    }

    /// 从 SQLite 加载队列，并执行崩溃恢复（running -> pending）。
    pub fn load_queue(&self) -> StoreResult<TaskQueue> {
        let mut q = TaskQueue::default();

        // 1. tasks
        let mut stmt = self.conn.prepare(
            "SELECT id,title,prompt,status,result,error,retries,created_at,finished_at,
                    depends_on,context,claimed_by,heartbeat_at,priority,idempotency_key,
                    artifacts,required_capabilities,role,expected_output,acceptance,budget,
                    task_ledger,progress_ledger,stall_count,input_request,updated_at,
                    claim_id,notified,created_by,notification_recovery_pending,
                    notification_delivered_channels,quota_yield_since,result_json,error_json,
                    notification_settled_no_channel,assigned_worker,attachments,deadline_at,
                    deadline_action,stale_notified,reap_count,callback_url,external_ref
             FROM tasks",
        )?;

        let rows = stmt.query_map([], |r| {
            let status_str: String = r.get(3)?;
            let result_text: Option<String> = r.get(4)?;
            let error_text: Option<String> = r.get(5)?;
            let result_json: Option<String> = r.get(32)?;
            let error_json: Option<String> = r.get(33)?;
            let dep_str: String = r.get::<_, Option<String>>(9)?.unwrap_or_default();
            let art_str: String = r.get::<_, Option<String>>(15)?.unwrap_or_default();
            let caps_str: String = r.get::<_, Option<String>>(16)?.unwrap_or_default();
            let budget_str: String = r.get::<_, Option<String>>(20)?.unwrap_or_default();
            let tl_str: String = r.get::<_, Option<String>>(21)?.unwrap_or_default();
            let pl_str: String = r.get::<_, Option<String>>(22)?.unwrap_or_default();
            let ir_str: Option<String> = r.get(24)?;
            let ch_str: String = r.get::<_, Option<String>>(30)?.unwrap_or_default();
            let att_str: String = r.get::<_, Option<String>>(36)?.unwrap_or_default();

            let result = parse_optional_value(result_json, result_text);
            let error = parse_optional_value(error_json, error_text);

            Ok(Task {
                id: r.get(0)?,
                title: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                prompt: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                status: TaskStatus::parse(&status_str).unwrap_or(TaskStatus::Pending),
                result,
                error,
                retries: r.get::<_, Option<u32>>(6)?.unwrap_or(0),
                created_at: r.get::<_, Option<f64>>(7)?.unwrap_or(0.0),
                finished_at: r.get(8)?,
                depends_on: serde_json::from_str(&dep_str).unwrap_or_default(),
                context: r.get::<_, Option<String>>(10)?.unwrap_or_default(),
                claimed_by: r.get::<_, Option<String>>(11)?.unwrap_or_default(),
                heartbeat_at: r.get::<_, Option<f64>>(12)?.unwrap_or(0.0),
                priority: r.get::<_, Option<i32>>(13)?.unwrap_or(0),
                idempotency_key: r.get::<_, Option<String>>(14)?.unwrap_or_default(),
                artifacts: serde_json::from_str(&art_str).unwrap_or_default(),
                required_capabilities: serde_json::from_str(&caps_str).unwrap_or_default(),
                role: r
                    .get::<_, Option<String>>(17)?
                    .unwrap_or_else(|| "general".into()),
                expected_output: r.get::<_, Option<String>>(18)?.unwrap_or_default(),
                acceptance: r.get::<_, Option<String>>(19)?.unwrap_or_default(),
                budget: serde_json::from_str(&budget_str).unwrap_or_else(|_| json!({})),
                task_ledger: serde_json::from_str(&tl_str).unwrap_or_else(|_| json!({})),
                progress_ledger: serde_json::from_str(&pl_str).unwrap_or_else(|_| json!({})),
                stall_count: r.get::<_, Option<u32>>(23)?.unwrap_or(0),
                input_request: ir_str.and_then(|s| serde_json::from_str(&s).ok()),
                updated_at: r.get::<_, Option<f64>>(25)?.unwrap_or(0.0),
                claim_id: r.get::<_, Option<String>>(26)?.unwrap_or_default(),
                notified: r.get::<_, Option<i64>>(27)?.unwrap_or(0) != 0,
                created_by: r.get::<_, Option<String>>(28)?.unwrap_or_default(),
                notification_recovery_pending: r.get::<_, Option<i64>>(29)?.unwrap_or(0) != 0,
                notification_delivered_channels: serde_json::from_str(&ch_str).unwrap_or_default(),
                quota_yield_since: r.get(31)?,
                notification_settled_no_channel: r.get::<_, Option<i64>>(34)?.unwrap_or(0) != 0,
                assigned_worker: r.get::<_, Option<String>>(35)?.unwrap_or_default(),
                attachments: serde_json::from_str(&att_str).unwrap_or_default(),
                deadline_at: r.get(37)?,
                deadline_action: r.get::<_, Option<String>>(38)?.unwrap_or_default(),
                stale_notified: r.get::<_, Option<i64>>(39)?.unwrap_or(0) != 0,
                reap_count: r.get::<_, Option<u32>>(40)?.unwrap_or(0),
                callback_url: r.get::<_, Option<String>>(41)?.unwrap_or_default(),
                external_ref: r.get::<_, Option<String>>(42)?.unwrap_or_default(),
            })
        })?;

        for row in rows {
            let t = row?;
            q.tasks.insert(t.id.clone(), t);
        }

        // 2. workers
        let mut wstmt = self.conn.prepare("SELECT name, data FROM workers")?;
        let wrows = wstmt.query_map([], |r| {
            let name: String = r.get(0)?;
            let data: String = r.get(1)?;
            Ok((name, data))
        })?;
        for row in wrows {
            let (name, data) = row?;
            if let Ok(mut card) = serde_json::from_str::<WorkerCard>(&data) {
                card.name = name.clone();
                card.max_concurrency = floor_concurrency(card.max_concurrency);
                q.workers.insert(name, card);
            }
        }

        // 3. events
        let mut estmt = self
            .conn
            .prepare("SELECT seq, ts, type, task_id, worker, detail FROM events ORDER BY seq ASC")?;
        let erows = estmt.query_map([], |r| {
            let detail_s: String = r.get::<_, Option<String>>(5)?.unwrap_or_default();
            Ok(Event {
                seq: r.get::<_, i64>(0)? as u64,
                ts: r.get::<_, Option<f64>>(1)?.unwrap_or(0.0),
                event_type: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                task_id: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                worker: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                detail: serde_json::from_str(&detail_s).unwrap_or_else(|_| json!({})),
            })
        })?;
        for row in erows {
            let ev = row?;
            if ev.seq >= q.next_event_seq {
                q.next_event_seq = ev.seq + 1;
            }
            q.events.push_back(ev);
        }

        // 4. processed_keys
        let mut kstmt = self.conn.prepare("SELECT key FROM processed_keys")?;
        let krows = kstmt.query_map([], |r| r.get::<_, String>(0))?;
        for row in krows {
            let k = row?;
            q.record_processed_key(k);
        }

        q.recover_running_to_pending();
        Ok(q)
    }

    /// 原子事务落盘整个队列状态，同步维护兼容 side tables。
    pub fn save_queue(&mut self, q: &TaskQueue) -> StoreResult<()> {
        let tx = self.conn.transaction()?;

        tx.execute("DELETE FROM tasks", [])?;
        tx.execute("DELETE FROM task_value_meta", [])?;
        tx.execute("DELETE FROM notification_delivered_channel_meta", [])?;

        {
            let mut insert_task = tx.prepare(
                "INSERT INTO tasks(
                    id,title,prompt,status,result,error,retries,created_at,finished_at,
                    depends_on,context,claimed_by,heartbeat_at,priority,idempotency_key,
                    artifacts,required_capabilities,role,expected_output,acceptance,budget,
                    task_ledger,progress_ledger,stall_count,input_request,updated_at,
                    claim_id,notified,created_by,notification_recovery_pending,
                    notification_delivered_channels,quota_yield_since,result_json,error_json,
                    notification_settled_no_channel,assigned_worker,attachments,deadline_at,
                    deadline_action,stale_notified,reap_count,callback_url,external_ref
                ) VALUES (
                    ?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,
                    ?21,?22,?23,?24,?25,?26,?27,?28,?29,?30,?31,?32,?33,?34,?35,?36,?37,?38,
                    ?39,?40,?41,?42,?43
                )",
            )?;
            let mut insert_val_meta = tx.prepare(
                "INSERT OR REPLACE INTO task_value_meta(task_id, result_json, error_json)
                 VALUES (?1, ?2, ?3)",
            )?;
            let mut insert_ch_meta = tx.prepare(
                "INSERT OR REPLACE INTO notification_delivered_channel_meta(task_id, channels)
                 VALUES (?1, ?2)",
            )?;

            for t in q.tasks.values() {
                let (res_text, res_json) = encode_optional_value(&t.result);
                let (err_text, err_json) = encode_optional_value(&t.error);
                let ch_json = serde_json::to_string(&t.notification_delivered_channels)?;

                insert_task.execute(params![
                    t.id,
                    t.title,
                    t.prompt,
                    t.status.as_str(),
                    res_text,
                    err_text,
                    t.retries,
                    t.created_at,
                    t.finished_at,
                    serde_json::to_string(&t.depends_on)?,
                    t.context,
                    t.claimed_by,
                    t.heartbeat_at,
                    t.priority,
                    t.idempotency_key,
                    serde_json::to_string(&t.artifacts)?,
                    serde_json::to_string(&t.required_capabilities)?,
                    t.role,
                    t.expected_output,
                    t.acceptance,
                    serde_json::to_string(&t.budget)?,
                    serde_json::to_string(&t.task_ledger)?,
                    serde_json::to_string(&t.progress_ledger)?,
                    t.stall_count,
                    t.input_request
                        .as_ref()
                        .map(serde_json::to_string)
                        .transpose()?,
                    t.updated_at,
                    t.claim_id,
                    i64::from(t.notified),
                    t.created_by,
                    i64::from(t.notification_recovery_pending),
                    ch_json,
                    t.quota_yield_since,
                    res_json,
                    err_json,
                    i64::from(t.notification_settled_no_channel),
                    t.assigned_worker,
                    serde_json::to_string(&t.attachments)?,
                    t.deadline_at,
                    t.deadline_action,
                    i64::from(t.stale_notified),
                    t.reap_count,
                    t.callback_url,
                    t.external_ref,
                ])?;

                insert_val_meta.execute(params![t.id, res_json, err_json])?;
                insert_ch_meta.execute(params![t.id, ch_json])?;
            }
        }

        tx.execute("DELETE FROM workers", [])?;
        {
            let mut stmt = tx.prepare("INSERT INTO workers(name, data) VALUES (?1, ?2)")?;
            for (name, card) in &q.workers {
                stmt.execute(params![name, serde_json::to_string(card)?])?;
            }
        }

        tx.execute("DELETE FROM events", [])?;
        {
            let mut stmt = tx.prepare(
                "INSERT INTO events(seq, ts, type, task_id, worker, detail)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            )?;
            for ev in &q.events {
                stmt.execute(params![
                    ev.seq as i64,
                    ev.ts,
                    ev.event_type,
                    ev.task_id,
                    ev.worker,
                    serde_json::to_string(&ev.detail)?,
                ])?;
            }
        }

        tx.execute("DELETE FROM processed_keys", [])?;
        {
            let mut stmt = tx.prepare("INSERT OR IGNORE INTO processed_keys(key) VALUES (?1)")?;
            for key in &q.processed_key_order {
                stmt.execute(params![key])?;
            }
        }

        tx.commit()?;
        Ok(())
    }

    // ===== hub_settings =====

    pub fn get_setting(&self, key: &str) -> StoreResult<Option<String>> {
        let val = self
            .conn
            .query_row(
                "SELECT value FROM hub_settings WHERE key = ?1",
                params![key],
                |r| r.get(0),
            )
            .optional()?;
        Ok(val)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> StoreResult<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO hub_settings(key, value) VALUES (?1, ?2)",
            params![key, value],
        )?;
        Ok(())
    }

    // ===== enroll (预授权与独立入驻令牌) =====

    pub fn create_preauth(
        &self,
        worker: &str,
        capabilities: Option<Vec<String>>,
        max_concurrency: u32,
        ttl_seconds: f64,
    ) -> StoreResult<(PreauthEntry, String)> {
        let now = now_ts();
        let mut raw = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut raw);
        let claim_code = hex::encode(raw);
        let code_hash = sha256_hex(&claim_code);
        let mc = floor_concurrency(max_concurrency);
        let caps_json = capabilities
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;

        self.conn.execute(
            "INSERT OR REPLACE INTO enroll_preauth(
                worker, capabilities, max_concurrency, created_at, expires_at,
                claimed_at, revoked_at, claim_code_hash
             ) VALUES (?1, ?2, ?3, ?4, ?5, NULL, NULL, ?6)",
            params![worker, caps_json, mc, now, now + ttl_seconds, code_hash],
        )?;

        Ok((
            PreauthEntry {
                worker: worker.to_string(),
                capabilities,
                max_concurrency: mc,
                created_at: now,
                expires_at: now + ttl_seconds,
                claimed_at: None,
                revoked_at: None,
                claim_code_hash: Some(code_hash),
            },
            claim_code,
        ))
    }

    /// 一次性领取独立 Worker 令牌（只存 SHA-256 哈希，明文只返回一次）。
    pub fn claim_preauth(&self, worker: &str, claim_code: &str) -> StoreResult<Option<String>> {
        let now = now_ts();
        let row: Option<(Option<String>, u32, f64, Option<f64>, Option<f64>, Option<String>)> = self
            .conn
            .query_row(
                "SELECT capabilities, max_concurrency, expires_at, claimed_at, revoked_at, claim_code_hash
                 FROM enroll_preauth WHERE worker = ?1",
                params![worker],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
            )
            .optional()?;

        let Some((caps_json, mc, expires_at, claimed_at, revoked_at, code_hash)) = row else {
            return Ok(None);
        };
        if claimed_at.is_some() || revoked_at.is_some() || now > expires_at {
            return Ok(None);
        }
        if let Some(expected_hash) = code_hash {
            let given_hash = sha256_hex(claim_code.trim());
            if !muse_core::constant_time_eq(&expected_hash, &given_hash) {
                return Ok(None);
            }
        } else {
            return Ok(None);
        }

        let mut raw = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut raw);
        let token = hex::encode(raw);
        let token_hash = sha256_hex(&token);

        self.conn.execute(
            "UPDATE enroll_preauth SET claimed_at = ?1 WHERE worker = ?2",
            params![now, worker],
        )?;
        self.conn.execute(
            "INSERT OR REPLACE INTO enroll_workers(
                worker, token_hash, capabilities, max_concurrency, enrolled_at, token_expires_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, NULL)",
            params![worker, token_hash, caps_json, floor_concurrency(mc), now],
        )?;
        Ok(Some(token))
    }

    pub fn lookup_enrolled_by_token(&self, token: &str) -> StoreResult<Option<EnrolledWorker>> {
        let hash = sha256_hex(token);
        let row = self
            .conn
            .query_row(
                "SELECT worker, token_hash, capabilities, max_concurrency, enrolled_at, token_expires_at
                 FROM enroll_workers WHERE token_hash = ?1",
                params![hash],
                |r| {
                    let caps_s: Option<String> = r.get(2)?;
                    Ok(EnrolledWorker {
                        worker: r.get(0)?,
                        token_hash: r.get(1)?,
                        capabilities: caps_s.and_then(|s| serde_json::from_str(&s).ok()),
                        max_concurrency: floor_concurrency(r.get(3)?),
                        enrolled_at: r.get(4)?,
                        token_expires_at: r.get(5)?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    pub fn revoke_enrolled_worker(&self, worker: &str) -> StoreResult<bool> {
        let n = self
            .conn
            .execute("DELETE FROM enroll_workers WHERE worker = ?1", params![worker])?;
        let now = now_ts();
        self.conn.execute(
            "UPDATE enroll_preauth SET revoked_at = ?1 WHERE worker = ?2 AND revoked_at IS NULL",
            params![now, worker],
        )?;
        Ok(n > 0)
    }

    pub fn revoke_preauth_only(&self, worker: &str) -> StoreResult<usize> {
        let now = now_ts();
        let n = self.conn.execute(
            "UPDATE enroll_preauth SET revoked_at = ?1 WHERE worker = ?2 AND revoked_at IS NULL AND claimed_at IS NULL",
            params![now, worker],
        )?;
        Ok(n)
    }

    pub fn list_enrolled_workers(&self) -> StoreResult<Vec<EnrolledWorker>> {
        let mut stmt = self.conn.prepare(
            "SELECT worker, token_hash, capabilities, max_concurrency, enrolled_at, token_expires_at
             FROM enroll_workers ORDER BY enrolled_at ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            let caps_s: Option<String> = r.get(2)?;
            Ok(EnrolledWorker {
                worker: r.get(0)?,
                token_hash: r.get(1)?,
                capabilities: caps_s.and_then(|s| serde_json::from_str(&s).ok()),
                max_concurrency: floor_concurrency(r.get(3)?),
                enrolled_at: r.get(4)?,
                token_expires_at: r.get(5)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn get_client_config(&self) -> StoreResult<Option<ClientConfig>> {
        let row = self
            .conn
            .query_row(
                "SELECT version, hub_url, poll_seconds, updated_at FROM client_config WHERE id = 1",
                [],
                |r| {
                    Ok(ClientConfig {
                        version: r.get(0)?,
                        hub_url: r.get(1)?,
                        poll_seconds: r.get(2)?,
                        updated_at: r.get(3)?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    pub fn update_client_config(&self, hub_url: &str, poll_seconds: i64) -> StoreResult<ClientConfig> {
        let now = now_ts();
        let next_ver = self
            .get_client_config()?
            .map(|c| c.version + 1)
            .unwrap_or(1);
        self.conn.execute(
            "INSERT OR REPLACE INTO client_config(id, version, hub_url, poll_seconds, updated_at)
             VALUES (1, ?1, ?2, ?3, ?4)",
            params![next_ver, hub_url, poll_seconds.max(5), now],
        )?;
        Ok(ClientConfig {
            version: next_ver,
            hub_url: hub_url.to_string(),
            poll_seconds: poll_seconds.max(5),
            updated_at: now,
        })
    }

    // ===== chat =====

    pub fn post_chat_message(&self, msg: &ChatMessage) -> StoreResult<ChatMessage> {
        self.conn.execute(
            "INSERT INTO chat_messages(id, thread_id, ts, sender, data) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![msg.id, msg.thread_id, msg.ts, msg.sender, serde_json::to_string(msg)?],
        )?;
        Ok(msg.clone())
    }

    pub fn post_chat(&self, sender: &str, to: &str, body: &str, thread_id: &str) -> StoreResult<ChatMessage> {
        let now = now_ts();
        let mut raw = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut raw);
        let id = hex::encode(raw);
        let msg = ChatMessage {
            id,
            thread_id: thread_id.to_string(),
            ts: now,
            sender: sender.to_string(),
            to: if to.is_empty() { "all".into() } else { to.into() },
            body: body.to_string(),
            recipients: Vec::new(),
            file_ids: Vec::new(),
            links: Vec::new(),
            reply_to: String::new(),
            read_by: vec![sender.to_string()],
        };
        self.post_chat_message(&msg)
    }

    pub fn list_chat_messages(&self, limit: usize) -> StoreResult<Vec<ChatMessage>> {
        let mut stmt = self
            .conn
            .prepare("SELECT data FROM chat_messages ORDER BY ts DESC LIMIT ?1")?;
        let rows = stmt.query_map(params![limit as i64], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            if let Ok(m) = serde_json::from_str::<ChatMessage>(&r?) {
                out.push(m);
            }
        }
        out.reverse();
        Ok(out)
    }

    // ===== resource locks =====

    pub fn list_locks(&self) -> StoreResult<Vec<ResourceLock>> {
        let now = now_ts();
        self.conn
            .execute("DELETE FROM resource_locks WHERE expires_at <= ?1", params![now])?;
        let mut stmt = self.conn.prepare(
            "SELECT resource, worker, task_id, claimed_at, expires_at FROM resource_locks",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(ResourceLock {
                resource: r.get(0)?,
                worker: r.get(1)?,
                task_id: r.get(2)?,
                claimed_at: r.get(3)?,
                expires_at: r.get(4)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn claim_lock(
        &self,
        resource: &str,
        worker: &str,
        task_id: &str,
        ttl_sec: f64,
    ) -> StoreResult<Result<ResourceLock, ResourceLock>> {
        let now = now_ts();
        self.conn
            .execute("DELETE FROM resource_locks WHERE expires_at <= ?1", params![now])?;
        let existing: Option<ResourceLock> = self
            .conn
            .query_row(
                "SELECT resource, worker, task_id, claimed_at, expires_at
                 FROM resource_locks WHERE resource = ?1",
                params![resource],
                |r| {
                    Ok(ResourceLock {
                        resource: r.get(0)?,
                        worker: r.get(1)?,
                        task_id: r.get(2)?,
                        claimed_at: r.get(3)?,
                        expires_at: r.get(4)?,
                    })
                },
            )
            .optional()?;

        if let Some(lock) = existing {
            if lock.worker != worker {
                return Ok(Err(lock));
            }
        }

        let lock = ResourceLock {
            resource: resource.to_string(),
            worker: worker.to_string(),
            task_id: task_id.to_string(),
            claimed_at: now,
            expires_at: now + ttl_sec,
        };
        self.conn.execute(
            "INSERT OR REPLACE INTO resource_locks(resource, worker, task_id, claimed_at, expires_at)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![lock.resource, lock.worker, lock.task_id, lock.claimed_at, lock.expires_at],
        )?;
        Ok(Ok(lock))
    }

    pub fn release_lock(&self, resource: &str, worker: &str, force: bool) -> StoreResult<bool> {
        let now = now_ts();
        self.conn
            .execute("DELETE FROM resource_locks WHERE expires_at <= ?1", params![now])?;
        let n = if force {
            self.conn
                .execute("DELETE FROM resource_locks WHERE resource = ?1", params![resource])?
        } else {
            self.conn.execute(
                "DELETE FROM resource_locks WHERE resource = ?1 AND worker = ?2",
                params![resource, worker],
            )?
        };
        Ok(n > 0)
    }

    pub fn release_all_locks(&self, worker: &str) -> StoreResult<usize> {
        let n = self
            .conn
            .execute("DELETE FROM resource_locks WHERE worker = ?1", params![worker])?;
        Ok(n)
    }

    // ===== sealed secrets & pubkeys =====

    pub fn put_pubkey(&self, worker: &str, data: &Value) -> StoreResult<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO hub_pubkeys(worker, data) VALUES (?1, ?2)",
            params![worker, serde_json::to_string(data)?],
        )?;
        Ok(())
    }

    pub fn get_pubkey(&self, worker: &str) -> StoreResult<Option<Value>> {
        let raw: Option<String> = self
            .conn
            .query_row(
                "SELECT data FROM hub_pubkeys WHERE worker = ?1",
                params![worker],
                |r| r.get(0),
            )
            .optional()?;
        Ok(raw.and_then(|s| serde_json::from_str(&s).ok()))
    }

    pub fn list_pubkeys(&self) -> StoreResult<Vec<(String, Value)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT worker, data FROM hub_pubkeys ORDER BY worker ASC")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut out = Vec::new();
        for r in rows {
            let (w, s) = r?;
            if let Ok(v) = serde_json::from_str::<Value>(&s) {
                out.push((w, v));
            }
        }
        Ok(out)
    }

    pub fn peek_secret_raw(&self, id: &str) -> StoreResult<Option<SealedSecret>> {
        let row: Option<(String, String, f64, String)> = self
            .conn
            .query_row(
                "SELECT sender, recipient, expires_at, data FROM hub_secrets WHERE id = ?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        Ok(row.map(|(sender, recipient, expires_at, data_s)| SealedSecret {
            id: id.to_string(),
            sender,
            recipient,
            expires_at,
            data: serde_json::from_str(&data_s).unwrap_or_else(|_| json!({})),
        }))
    }

    pub fn put_secret(
        &self,
        sender: &str,
        recipient: &str,
        expires_at: f64,
        data: &Value,
    ) -> StoreResult<SealedSecret> {
        let mut raw = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut raw);
        let id = hex::encode(raw);
        self.conn.execute(
            "INSERT INTO hub_secrets(id, sender, recipient, expires_at, data)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, sender, recipient, expires_at, serde_json::to_string(data)?],
        )?;
        Ok(SealedSecret {
            id,
            sender: sender.to_string(),
            recipient: recipient.to_string(),
            expires_at,
            data: data.clone(),
        })
    }

    pub fn take_secret(
        &self,
        id: &str,
        recipient: &str,
        burn: bool,
    ) -> StoreResult<Option<SealedSecret>> {
        let now = now_ts();
        self.conn
            .execute("DELETE FROM hub_secrets WHERE expires_at <= ?1", params![now])?;
        let row: Option<(String, String, f64, String)> = self
            .conn
            .query_row(
                "SELECT sender, recipient, expires_at, data FROM hub_secrets WHERE id = ?1",
                params![id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?;
        let Some((sender, rec, expires_at, data_s)) = row else {
            return Ok(None);
        };
        if rec != recipient {
            return Ok(None);
        }
        if burn {
            self.conn
                .execute("DELETE FROM hub_secrets WHERE id = ?1", params![id])?;
        }
        Ok(Some(SealedSecret {
            id: id.to_string(),
            sender,
            recipient: rec,
            expires_at,
            data: serde_json::from_str(&data_s).unwrap_or_else(|_| json!({})),
        }))
    }

    pub fn list_secrets_for(&self, recipient: &str) -> StoreResult<Vec<Value>> {
        let now = now_ts();
        self.conn
            .execute("DELETE FROM hub_secrets WHERE expires_at <= ?1", params![now])?;
        let mut stmt = self.conn.prepare(
            "SELECT id, sender, recipient, expires_at, data FROM hub_secrets
             WHERE recipient = ?1 OR sender = ?1",
        )?;
        let rows = stmt.query_map(params![recipient], |r| {
            let data_s: String = r.get(4)?;
            let data: Value = serde_json::from_str(&data_s).unwrap_or_else(|_| json!({}));
            Ok(json!({
                "id": r.get::<_, String>(0)?,
                "sender": r.get::<_, String>(1)?,
                "recipient": r.get::<_, String>(2)?,
                "expires_at": r.get::<_, f64>(3)?,
                "label": data.get("label").cloned().unwrap_or(Value::String(String::new())),
            }))
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn delete_secret(&self, id: &str, actor: &str, is_owner: bool) -> StoreResult<bool> {
        let n = if is_owner {
            self.conn
                .execute("DELETE FROM hub_secrets WHERE id = ?1", params![id])?
        } else {
            self.conn.execute(
                "DELETE FROM hub_secrets WHERE id = ?1 AND (sender = ?2 OR recipient = ?2)",
                params![id, actor],
            )?
        };
        Ok(n > 0)
    }

    // ===== enroll pairing codes =====

    pub fn create_enroll_code(
        &self,
        worker: &str,
        capabilities: Option<Vec<String>>,
        max_concurrency: u32,
        ttl_seconds: f64,
    ) -> StoreResult<(String, f64)> {
        const ALPHABET: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
        let now = now_ts();
        let mut raw = [0u8; 8];
        rand::thread_rng().fill_bytes(&mut raw);
        let code_raw: String = raw
            .iter()
            .map(|b| ALPHABET[(*b as usize) % ALPHABET.len()] as char)
            .collect();
        let display_code = format!("{}-{}", &code_raw[..4], &code_raw[4..]);
        let code_hash = sha256_hex(&code_raw);
        let expires_at = now + ttl_seconds;
        let mc = floor_concurrency(max_concurrency);
        let caps_json = capabilities
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;

        self.conn.execute(
            "UPDATE enroll_codes SET superseded_at = ?1
             WHERE worker = ?2 AND used_at IS NULL AND superseded_at IS NULL",
            params![now, worker],
        )?;
        self.conn.execute(
            "INSERT INTO enroll_codes(
                code_hash, worker, capabilities, max_concurrency, created_at, expires_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![code_hash, worker, caps_json, mc, now, expires_at],
        )?;
        Ok((display_code, expires_at))
    }

    pub fn redeem_enroll_code(&self, worker: &str, raw_code: &str) -> StoreResult<Option<String>> {
        let now = now_ts();
        let normalized: String = raw_code
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .map(|c| c.to_ascii_uppercase())
            .collect();
        let code_hash = sha256_hex(&normalized);

        let row: Option<(String, Option<String>, u32, f64, Option<f64>, Option<f64>)> = self
            .conn
            .query_row(
                "SELECT worker, capabilities, max_concurrency, expires_at, used_at, superseded_at
                 FROM enroll_codes WHERE code_hash = ?1",
                params![code_hash],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
            )
            .optional()?;
        let Some((w, caps_json, mc, expires_at, used_at, superseded_at)) = row else {
            return Ok(None);
        };
        if w != worker || used_at.is_some() || superseded_at.is_some() || now > expires_at {
            return Ok(None);
        }

        let mut raw = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut raw);
        let token = hex::encode(raw);
        let token_hash = sha256_hex(&token);

        self.conn.execute(
            "UPDATE enroll_codes SET used_at = ?1 WHERE code_hash = ?2",
            params![now, code_hash],
        )?;
        self.conn.execute(
            "INSERT OR REPLACE INTO enroll_workers(
                worker, token_hash, capabilities, max_concurrency, enrolled_at, token_expires_at
             ) VALUES (?1, ?2, ?3, ?4, ?5, NULL)",
            params![worker, token_hash, caps_json, floor_concurrency(mc), now],
        )?;
        Ok(Some(token))
    }

    // ===== chat threads & read receipts =====

    pub fn mark_chat_read(&self, message_ids: &[String], reader: &str) -> StoreResult<usize> {
        let mut updated = 0;
        for mid in message_ids {
            let raw: Option<String> = self
                .conn
                .query_row(
                    "SELECT data FROM chat_messages WHERE id = ?1",
                    params![mid],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(s) = raw {
                if let Ok(mut msg) = serde_json::from_str::<ChatMessage>(&s) {
                    if !msg.read_by.iter().any(|r| r == reader) {
                        msg.read_by.push(reader.to_string());
                        self.conn.execute(
                            "UPDATE chat_messages SET data = ?1 WHERE id = ?2",
                            params![serde_json::to_string(&msg)?, mid],
                        )?;
                        updated += 1;
                    }
                }
            }
        }
        Ok(updated)
    }

    pub fn create_thread(&self, title: &str, created_by: &str, mut members: Vec<String>) -> StoreResult<ChatThread> {
        let now = now_ts();
        let mut raw = [0u8; 12];
        rand::thread_rng().fill_bytes(&mut raw);
        let id = hex::encode(raw);
        if !members.iter().any(|m| m == created_by) {
            members.push(created_by.to_string());
        }
        let thread = ChatThread {
            id: id.clone(),
            title: title.to_string(),
            created_by: created_by.to_string(),
            members,
            created_at: now,
        };
        self.conn.execute(
            "INSERT INTO chat_threads(id, data) VALUES (?1, ?2)",
            params![id, serde_json::to_string(&thread)?],
        )?;
        Ok(thread)
    }

    pub fn list_threads(&self) -> StoreResult<Vec<ChatThread>> {
        let mut stmt = self.conn.prepare("SELECT data FROM chat_threads")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            if let Ok(t) = serde_json::from_str::<ChatThread>(&r?) {
                out.push(t);
            }
        }
        Ok(out)
    }

    pub fn join_thread(&self, thread_id: &str, member: &str) -> StoreResult<Option<ChatThread>> {
        self.join_thread_members(thread_id, &[member.to_string()])
    }

    pub fn join_thread_members(&self, thread_id: &str, members: &[String]) -> StoreResult<Option<ChatThread>> {
        let raw: Option<String> = self
            .conn
            .query_row(
                "SELECT data FROM chat_threads WHERE id = ?1",
                params![thread_id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(s) = raw else {
            return Ok(None);
        };
        let mut thread: ChatThread = serde_json::from_str(&s)?;
        let mut changed = false;
        for member in members {
            if !member.is_empty() && !thread.members.iter().any(|m| m == member) {
                thread.members.push(member.clone());
                changed = true;
            }
        }
        if changed {
            self.conn.execute(
                "UPDATE chat_threads SET data = ?1 WHERE id = ?2",
                params![serde_json::to_string(&thread)?, thread_id],
            )?;
        }
        Ok(Some(thread))
    }

    // ===== hub files =====

    pub fn put_file(&self, file: &HubFile) -> StoreResult<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO hub_files(id, name, size, data) VALUES (?1, ?2, ?3, ?4)",
            params![file.id, file.name, file.size as i64, serde_json::to_string(file)?],
        )?;
        Ok(())
    }

    pub fn get_file(&self, id: &str) -> StoreResult<Option<HubFile>> {
        let raw: Option<String> = self
            .conn
            .query_row("SELECT data FROM hub_files WHERE id = ?1", params![id], |r| r.get(0))
            .optional()?;
        Ok(raw.and_then(|s| serde_json::from_str(&s).ok()))
    }

    pub fn delete_file(&self, id: &str) -> StoreResult<bool> {
        let n = self
            .conn
            .execute("DELETE FROM hub_files WHERE id = ?1", params![id])?;
        Ok(n > 0)
    }

    // ===== schedules =====

    pub fn create_schedule(&self, rec: &ScheduleRecord) -> StoreResult<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO schedules(id, data) VALUES (?1, ?2)",
            params![rec.id, serde_json::to_string(rec)?],
        )?;
        Ok(())
    }

    pub fn list_schedules(&self) -> StoreResult<Vec<ScheduleRecord>> {
        let mut stmt = self.conn.prepare("SELECT data FROM schedules")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            if let Ok(s) = serde_json::from_str::<ScheduleRecord>(&r?) {
                out.push(s);
            }
        }
        Ok(out)
    }

    pub fn delete_schedule(&self, id: &str) -> StoreResult<bool> {
        let n = self
            .conn
            .execute("DELETE FROM schedules WHERE id = ?1", params![id])?;
        Ok(n > 0)
    }

    // ===== auth_requests (site approval workflow, persisted in hub_settings) =====

    pub fn list_auth_requests(&self) -> StoreResult<Vec<AuthRequest>> {
        let raw = self.get_setting("auth_requests_v1")?;
        Ok(raw
            .and_then(|s| serde_json::from_str::<Vec<AuthRequest>>(&s).ok())
            .unwrap_or_default())
    }

    pub fn save_auth_requests(&self, list: &[AuthRequest]) -> StoreResult<()> {
        self.set_setting("auth_requests_v1", &serde_json::to_string(list)?)
    }

    pub fn create_auth_request(
        &self,
        site: &str,
        worker: &str,
        task_id: &str,
    ) -> StoreResult<(AuthRequest, bool)> {
        let mut list = self.list_auth_requests()?;
        if let Some(existing) = list
            .iter()
            .find(|r| r.site == site && r.worker == worker && r.status == "pending")
            .cloned()
        {
            return Ok((existing, true));
        }
        let mut raw = [0u8; 8];
        rand::thread_rng().fill_bytes(&mut raw);
        let rec = AuthRequest {
            request_id: hex::encode(raw),
            site: site.to_string(),
            worker: worker.to_string(),
            task_id: task_id.to_string(),
            status: "pending".into(),
            created_at: now_ts(),
            approved_at: None,
        };
        list.push(rec.clone());
        self.save_auth_requests(&list)?;
        Ok((rec, false))
    }

    pub fn approve_auth_request(&self, request_id: &str) -> StoreResult<Option<AuthRequest>> {
        let mut list = self.list_auth_requests()?;
        let mut found = None;
        for r in &mut list {
            if r.request_id == request_id {
                r.status = "approved".into();
                r.approved_at = Some(now_ts());
                found = Some(r.clone());
                break;
            }
        }
        if found.is_some() {
            self.save_auth_requests(&list)?;
        }
        Ok(found)
    }

    // ===== muse_accounts (CRUD + API quota/balance sync) =====

    pub fn list_accounts(&self) -> StoreResult<Vec<MuseAccount>> {
        let mut stmt = self
            .conn
            .prepare("SELECT data FROM muse_accounts ORDER BY code_name ASC, updated_at DESC")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            if let Ok(acc) = serde_json::from_str::<MuseAccount>(&r?) {
                out.push(acc);
            }
        }
        Ok(out)
    }

    pub fn next_account_code(&self) -> StoreResult<String> {
        let mut stmt = self
            .conn
            .prepare("SELECT code_name FROM muse_accounts WHERE code_name LIKE 'MUS-%'")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        let mut max_num: u64 = 0;
        for r in rows {
            if let Ok(code) = r {
                if let Some(rest) = code.strip_prefix("MUS-") {
                    if let Ok(n) = rest.parse::<u64>() {
                        if n > max_num {
                            max_num = n;
                        }
                    }
                }
            }
        }
        Ok(format!("MUS-{:04}", max_num + 1))
    }

    pub fn get_account(&self, id_or_code: &str) -> StoreResult<Option<MuseAccount>> {
        let row = self
            .conn
            .query_row(
                "SELECT data FROM muse_accounts WHERE id = ?1 OR code_name = ?1 OR LOWER(email) = LOWER(?1) LIMIT 1",
                params![id_or_code],
                |r| r.get::<_, String>(0),
            )
            .optional()?;
        Ok(row.and_then(|s| serde_json::from_str::<MuseAccount>(&s).ok()))
    }

    pub fn create_account(&self, acc: &MuseAccount) -> StoreResult<()> {
        let data = serde_json::to_string(acc)?;
        self.conn.execute(
            "INSERT INTO muse_accounts(id, code_name, email, country, data, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![acc.id, acc.code_name, acc.email, acc.country, data, acc.updated_at],
        )?;
        Ok(())
    }

    pub fn update_account(&self, acc: &MuseAccount) -> StoreResult<bool> {
        let data = serde_json::to_string(acc)?;
        let n = self.conn.execute(
            "UPDATE muse_accounts
             SET code_name = ?2, email = ?3, country = ?4, data = ?5, updated_at = ?6
             WHERE id = ?1",
            params![acc.id, acc.code_name, acc.email, acc.country, data, acc.updated_at],
        )?;
        Ok(n > 0)
    }

    pub fn delete_account(&self, id_or_code: &str) -> StoreResult<bool> {
        let n = self.conn.execute(
            "DELETE FROM muse_accounts WHERE id = ?1 OR code_name = ?1",
            params![id_or_code],
        )?;
        Ok(n > 0)
    }

    /// 按长期令牌哈希查找未过期且未禁用的 Muse 账户。
    pub fn lookup_account_by_token(&self, raw_token: &str) -> StoreResult<Option<MuseAccount>> {
        let hash = sha256_hex(raw_token);
        let now = now_ts();
        for acc in self.list_accounts()? {
            if acc.status == "disabled" || acc.token_hash.is_empty() {
                continue;
            }
            if muse_core::constant_time_eq(&acc.token_hash, &hash) {
                if let Some(exp) = acc.token_expires_at {
                    if now >= exp {
                        return Ok(None);
                    }
                }
                return Ok(Some(acc));
            }
        }
        Ok(None)
    }

    pub fn update_account_quota(
        &self,
        identifier: &str,
        upd: AccountQuotaUpdate,
    ) -> StoreResult<Option<MuseAccount>> {
        let Some(mut acc) = self.get_account(identifier)? else {
            return Ok(None);
        };
        acc.apply_quota_update(upd, now_ts());
        self.update_account(&acc)?;
        Ok(Some(acc))
    }
}

fn parse_optional_value(json_col: Option<String>, text_col: Option<String>) -> Option<Value> {
    if let Some(j) = json_col {
        if !j.is_empty() {
            if let Ok(v) = serde_json::from_str(&j) {
                return Some(v);
            }
        }
    }
    text_col.map(Value::String)
}

fn encode_optional_value(val: &Option<Value>) -> (Option<String>, Option<String>) {
    match val {
        None => (None, None),
        Some(Value::String(s)) => (Some(s.clone()), Some(serde_json::to_string(s).unwrap())),
        Some(other) => {
            let j = serde_json::to_string(other).unwrap_or_default();
            (Some(j.clone()), Some(j))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use muse_core::AddTaskRequest;

    #[test]
    fn roundtrip_save_load_and_crash_recovery() {
        let mut store = SqliteStore::open_in_memory().unwrap();
        let mut q = TaskQueue::default();
        let (t, _) = q
            .add_task(AddTaskRequest {
                title: "persist me".into(),
                prompt: "hello".into(),
                priority: 10,
                ..Default::default()
            })
            .unwrap();
        let _ = q.claim_next("muse-2", Some(vec![])).unwrap().unwrap();
        assert_eq!(q.tasks[&t.id].status, TaskStatus::Running);

        store.save_queue(&q).unwrap();

        // 重新加载后 running 自动回 pending（断点续跑）
        let loaded = store.load_queue().unwrap();
        assert_eq!(loaded.tasks.len(), 1);
        assert_eq!(loaded.tasks[&t.id].status, TaskStatus::Pending);
        assert!(loaded.tasks[&t.id].claimed_by.is_empty());
    }

    #[test]
    fn preauth_claim_is_single_use() {
        let store = SqliteStore::open_in_memory().unwrap();
        let (_, code) = store
            .create_preauth("muse-9", Some(vec!["coding".into()]), 8, 1800.0)
            .unwrap();

        let tok = store.claim_preauth("muse-9", &code).unwrap().expect("first claim succeeds");
        assert!(tok.len() >= 32);
        // 二次领取必须失败
        assert!(store.claim_preauth("muse-9", &code).unwrap().is_none());

        let found = store.lookup_enrolled_by_token(&tok).unwrap().expect("token lookup");
        assert_eq!(found.worker, "muse-9");
    }

    #[test]
    fn muse_account_crud_and_quota_update() {
        let store = SqliteStore::open_in_memory().unwrap();
        assert_eq!(store.next_account_code().unwrap(), "MUS-0001");
        let now = now_ts();
        let mut acc = MuseAccount {
            id: "acc01".into(),
            code_name: store.next_account_code().unwrap(),
            name: generate_random_name("US"),
            email: "alice@example.com".into(),
            country: "US".into(),
            registered_at: "2026-12-29".into(),
            level: "L2".into(),
            bound_worker: "muse-main".into(),
            register_log: "US signup".into(),
            token_capacity: 1_000_000,
            token_used: 0,
            token_remaining: 1_000_000,
            remaining_percent: None,
            weekly_usage_percent: None,
            weekly_remaining_percent: None,
            weekly_limit_total_tokens: None,
            weekly_used_tokens: None,
            weekly_remaining_tokens: None,
            extra_tokens_remaining: None,
            extra_tokens_used_percent: None,
            weekly_limit_reset_at: String::new(),
            subscription: String::new(),
            account_owner: String::new(),
            assistant_name: String::new(),
            source: String::new(),
            reported_at: String::new(),
            balance: 25.0,
            currency: "USD".into(),
            status: "active".into(),
            last_synced_at: None,
            extra: json!({}),
            api_token: String::new(),
            token_hash: String::new(),
            token_expires_at: None,
            token_updated_at: None,
            capabilities: Vec::new(),
            max_concurrency: 10,
            created_at: now,
            updated_at: now,
        };
        acc.recompute_quota();
        store.create_account(&acc).unwrap();
        assert_eq!(store.next_account_code().unwrap(), "MUS-0002");

        let fetched = store.get_account("MUS-0001").unwrap().expect("by code_name");
        assert_eq!(fetched.email, "alice@example.com");
        assert!(!fetched.name.is_empty());

        // 通过邮箱回传完整 Muse 额度 JSON
        let updated = store
            .update_account_quota(
                "ALICE@EXAMPLE.COM",
                AccountQuotaUpdate {
                    weekly_usage_percent: Some(10.0),
                    weekly_remaining_percent: Some(90.0),
                    extra_tokens_remaining: Some(1_000_000_000),
                    extra_tokens_used_percent: Some(0.0),
                    subscription: Some("free".into()),
                    account_owner: Some("老板".into()),
                    assistant_name: Some("Muse".into()),
                    source: Some("muse".into()),
                    reported_at: Some("2026-12-29T14:56:20+08:00".into()),
                    weekly_limit_reset_at: Some("2027-01-04T21:51:00+08:00".into()),
                    ..Default::default()
                },
            )
            .unwrap()
            .expect("quota updated");
        assert_eq!(updated.weekly_usage_percent, Some(10.0));
        assert_eq!(updated.weekly_remaining_percent, Some(90.0));
        assert_eq!(updated.remaining_percent, Some(90.0));
        assert_eq!(updated.extra_tokens_remaining, Some(1_000_000_000));
        assert_eq!(updated.subscription, "free");
        assert_eq!(updated.status, "active");
        assert!(updated.last_synced_at.is_some());

        // 删除后查询为空
        assert!(store.delete_account("acc01").unwrap());
        assert!(store.get_account("MUS-0001").unwrap().is_none());
    }
}
