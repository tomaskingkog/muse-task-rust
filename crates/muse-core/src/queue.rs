//! 核心任务队列引擎：状态机、DAG 依赖、优先级、能力匹配、额度让行、租约回收、幂等去重与汇总。

use std::collections::{HashMap, HashSet, VecDeque};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::constants::{
    EVENT_LIMIT, HEARTBEAT_TIMEOUT_SEC, MAX_CONTEXT_CHARS, MAX_PROCESSED_KEYS, MAX_RETRIES,
    MAX_TASKS, MAX_UPSTREAM_ENVELOPE_BYTES, MAX_WORKERS, PARKED_ALERT_SEC, PRIORITY_MAX,
    PRIORITY_MIN, QUOTA_URGENT_PRIORITY, QUOTA_YIELD_FRESH_SEC, QUOTA_YIELD_WINDOW_SEC,
    REAP_LIMIT, REDISPATCH_OFFLINE_SEC, STALL_TIMEOUT_SEC,
};
use crate::error::{CoreError, CoreResult};
use crate::guard::{check_result_guardrails, secret_rejection};
use crate::identity::{floor_concurrency, is_reserved_worker, sha256_hex, valid_worker_name};
use crate::task::{Artifact, Event, QuotaTier, Task, TaskStatus, WorkerCard, now_ts};

#[derive(Debug, Clone, Default, Deserialize)]
pub struct AddTaskRequest {
    pub title: String,
    pub prompt: String,
    #[serde(default)]
    pub context: String,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub priority: i32,
    #[serde(default)]
    pub idempotency_key: String,
    #[serde(default)]
    pub artifacts: Vec<Artifact>,
    #[serde(default)]
    pub required_capabilities: Vec<String>,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub expected_output: String,
    #[serde(default)]
    pub acceptance: String,
    #[serde(default)]
    pub budget: Value,
    #[serde(default)]
    pub task_ledger: Value,
    #[serde(default)]
    pub progress_ledger: Value,
    #[serde(default)]
    pub created_by: String,
    #[serde(default)]
    pub assigned_worker: String,
    #[serde(default)]
    pub attachments: Vec<Value>,
    #[serde(default)]
    pub deadline_at: Option<f64>,
    #[serde(default)]
    pub deadline_action: String,
    #[serde(default)]
    pub callback_url: String,
    #[serde(default)]
    pub external_ref: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ClaimEnvelope {
    pub protocol: u32,
    #[serde(rename = "type")]
    pub msg_type: String,
    pub task_id: String,
    pub claim_id: String,
    pub worker: String,
    pub title: String,
    pub prompt: String,
    pub context: String,
    pub priority: i32,
    pub role: String,
    pub expected_output: String,
    pub acceptance: String,
    pub budget: Value,
    pub task_ledger: Value,
    pub progress_ledger: Value,
    pub required_capabilities: Vec<String>,
    pub assigned_worker: String,
    pub attachments: Vec<Value>,
    pub upstream_trusted: bool,
    pub upstream_results: HashMap<String, Value>,
    pub authorized: bool,
    pub approved_at_ms: u64,
    pub authorization: Value,
    pub task: Value,
    pub callback_url: String,
    pub external_ref: String,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ReapReport {
    pub requeued: Vec<String>,
    pub parked: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct RedispatchReport {
    pub redispatched: Vec<(String, String)>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct QuotaReport {
    pub percent: Option<f64>,
    pub resets_at: Option<f64>,
    pub used: Option<f64>,
    pub remaining: Option<f64>,
    pub total: Option<f64>,
    pub unit: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TaskUsage {
    #[serde(default)]
    pub tokens: u64,
    #[serde(default)]
    pub cost: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct QuotaAlert {
    pub worker: String,
    pub display_name: String,
    pub remaining_percent: f64,
    pub exhausted: bool,
}

#[derive(Debug, Clone)]
pub struct TaskQueue {
    pub tasks: HashMap<String, Task>,
    pub workers: HashMap<String, WorkerCard>,
    pub events: VecDeque<Event>,
    pub next_event_seq: u64,
    pub processed_keys: HashSet<String>,
    pub processed_key_order: VecDeque<String>,
    pub max_retries: u32,
}

impl Default for TaskQueue {
    fn default() -> Self {
        Self::new(MAX_RETRIES)
    }
}

impl TaskQueue {
    pub fn new(max_retries: u32) -> Self {
        Self {
            tasks: HashMap::new(),
            workers: HashMap::new(),
            events: VecDeque::new(),
            next_event_seq: 1,
            processed_keys: HashSet::new(),
            processed_key_order: VecDeque::new(),
            max_retries,
        }
    }

    pub fn record_event(
        &mut self,
        event_type: impl Into<String>,
        task_id: impl Into<String>,
        worker: impl Into<String>,
        detail: Value,
    ) {
        let seq = self.next_event_seq;
        self.next_event_seq += 1;
        let ev = Event {
            seq,
            ts: now_ts(),
            event_type: event_type.into(),
            task_id: task_id.into(),
            worker: worker.into(),
            detail,
        };
        self.events.push_back(ev);
        while self.events.len() > EVENT_LIMIT {
            self.events.pop_front();
        }
    }

    pub fn record_processed_key(&mut self, key: String) -> bool {
        if key.is_empty() {
            return true;
        }
        if !self.processed_keys.insert(key.clone()) {
            return false;
        }
        self.processed_key_order.push_back(key);
        while self.processed_key_order.len() > MAX_PROCESSED_KEYS {
            if let Some(old) = self.processed_key_order.pop_front() {
                self.processed_keys.remove(&old);
            }
        }
        true
    }

    /// 崩溃恢复：重启加载后将未完成的 `running` 回退为 `pending`。
    pub fn recover_running_to_pending(&mut self) -> usize {
        let now = now_ts();
        let mut count = 0;
        let ids: Vec<String> = self
            .tasks
            .values()
            .filter(|t| t.status == TaskStatus::Running)
            .map(|t| t.id.clone())
            .collect();
        for id in ids {
            if let Some(t) = self.tasks.get_mut(&id) {
                t.status = TaskStatus::Pending;
                t.claimed_by.clear();
                t.claim_id.clear();
                t.heartbeat_at = 0.0;
                t.updated_at = now;
                count += 1;
            }
        }
        count
    }

    pub fn add_task(&mut self, req: AddTaskRequest) -> CoreResult<(Task, bool)> {
        let title = req.title.trim();
        if title.is_empty() || title.chars().count() > 500 {
            return Err(CoreError::Validation(
                "title must be a string of 1-500 chars".into(),
            ));
        }
        if req.context.chars().count() > MAX_CONTEXT_CHARS {
            return Err(CoreError::Validation(format!(
                "context exceeds {MAX_CONTEXT_CHARS} chars"
            )));
        }
        if req.idempotency_key.len() > 256 {
            return Err(CoreError::Validation("idempotency_key too long".into()));
        }

        if !req.idempotency_key.is_empty() {
            if let Some(existing) = self
                .tasks
                .values()
                .find(|t| t.idempotency_key == req.idempotency_key)
                .cloned()
            {
                self.record_event(
                    "dedup",
                    existing.id.clone(),
                    "",
                    json!({"idempotency_key": req.idempotency_key}),
                );
                return Ok((existing, true));
            }
        }

        if self.tasks.len() >= MAX_TASKS {
            return Err(CoreError::QuotaExceeded(format!(
                "active task quota ({MAX_TASKS}) exceeded"
            )));
        }

        let priority = req.priority.clamp(PRIORITY_MIN, PRIORITY_MAX);
        let assigned = req.assigned_worker.trim().to_string();
        if !assigned.is_empty() && !valid_worker_name(&assigned) {
            return Err(CoreError::Validation(format!(
                "invalid assigned_worker: {assigned:?}"
            )));
        }

        let mut req_caps = normalize_string_list(req.required_capabilities);
        if !assigned.is_empty() {
            let tag = format!("worker:{assigned}");
            if !req_caps.contains(&tag) {
                req_caps.push(tag);
            }
        }

        let now = now_ts();
        let id = Uuid::new_v4().simple().to_string()[..12].to_string();
        let task = Task {
            id: id.clone(),
            title: title.to_string(),
            prompt: req.prompt,
            status: TaskStatus::Pending,
            result: None,
            error: None,
            retries: 0,
            created_at: now,
            finished_at: None,
            depends_on: normalize_string_list(req.depends_on),
            context: req.context,
            claimed_by: String::new(),
            heartbeat_at: 0.0,
            priority,
            idempotency_key: req.idempotency_key,
            artifacts: req.artifacts,
            required_capabilities: req_caps,
            role: if req.role.trim().is_empty() {
                "general".into()
            } else {
                req.role.trim().into()
            },
            expected_output: req.expected_output,
            acceptance: req.acceptance,
            budget: if req.budget.is_object() {
                req.budget
            } else {
                json!({})
            },
            task_ledger: if req.task_ledger.is_object() {
                req.task_ledger
            } else {
                json!({"known_facts":[],"unknowns":[],"assumptions":[],"plan":[]})
            },
            progress_ledger: if req.progress_ledger.is_object() {
                req.progress_ledger
            } else {
                json!({"completion":0,"stalled":false,"next_action":""})
            },
            stall_count: 0,
            input_request: None,
            updated_at: now,
            claim_id: String::new(),
            notified: false,
            created_by: req.created_by,
            notification_recovery_pending: false,
            notification_delivered_channels: Vec::new(),
            quota_yield_since: None,
            notification_settled_no_channel: false,
            assigned_worker: assigned,
            attachments: req.attachments,
            deadline_at: req.deadline_at,
            deadline_action: req.deadline_action,
            stale_notified: false,
            reap_count: 0,
            callback_url: req.callback_url.trim().to_string(),
            external_ref: req.external_ref.trim().to_string(),
        };

        self.tasks.insert(id.clone(), task.clone());
        self.record_event(
            "created",
            id,
            task.created_by.clone(),
            json!({"title": task.title, "priority": task.priority}),
        );
        Ok((task, false))
    }

    pub fn register_worker(
        &mut self,
        name: &str,
        capabilities: Option<Vec<String>>,
        tools: Option<Vec<String>>,
        model_tier: Option<String>,
        cost_level: Option<String>,
        max_concurrency: Option<u32>,
        quota_percent: Option<f64>,
        quota_resets_at: Option<f64>,
        version: Option<String>,
        meta: Option<HashMap<String, Value>>,
    ) -> CoreResult<WorkerCard> {
        if !valid_worker_name(name) || is_reserved_worker(name) {
            return Err(CoreError::Validation(format!(
                "invalid or reserved worker name: {name:?}"
            )));
        }
        let is_new = !self.workers.contains_key(name);
        if is_new && self.workers.len() >= MAX_WORKERS {
            return Err(CoreError::QuotaExceeded(format!(
                "registered worker quota ({MAX_WORKERS}) exceeded"
            )));
        }

        let now = now_ts();
        let next_seq = self
            .workers
            .values()
            .filter_map(|w| w.seq)
            .max()
            .unwrap_or(0)
            + 1;

        let card = self
            .workers
            .entry(name.to_string())
            .or_insert_with(|| {
                let mut w = WorkerCard::new(name);
                w.seq = Some(next_seq);
                w
            });

        card.last_seen = now;
        if let Some(caps) = capabilities {
            let norm = normalize_string_list(caps);
            if !norm.is_empty() || card.capabilities.is_empty() {
                card.capabilities = norm;
            }
        }
        if let Some(t) = tools {
            card.tools = normalize_string_list(t);
        }
        if let Some(mt) = model_tier {
            if !mt.is_empty() {
                card.model_tier = mt;
            }
        }
        if let Some(cl) = cost_level {
            if !cl.is_empty() {
                card.cost_level = cl;
            }
        }
        if let Some(mc) = max_concurrency {
            card.max_concurrency = floor_concurrency(mc);
        }
        if let Some(pct) = quota_percent {
            card.weekly_free_quota_percent = Some(pct.clamp(0.0, 100.0));
            card.weekly_free_quota_updated_at = Some(now);
        }
        if let Some(resets) = quota_resets_at {
            card.weekly_free_quota_resets_at = Some(resets);
        }
        if let Some(ver) = version {
            if !ver.is_empty() {
                card.version = ver;
            }
        }
        if let Some(m) = meta {
            for (k, v) in m {
                card.meta.insert(k, v);
            }
        }

        let out = card.clone();
        if is_new {
            self.record_event("worker_registered", "", name, json!({"caps": out.capabilities}));
        }
        Ok(out)
    }

    /// 更新 Worker 详细额度（已用/剩余/总额/单位/百分比/重置时间），自动补全缺省值。
    pub fn update_worker_quota(&mut self, name: &str, report: QuotaReport) -> CoreResult<WorkerCard> {
        let now = now_ts();
        let card = self
            .workers
            .get_mut(name)
            .ok_or_else(|| CoreError::NotFound(format!("worker {name} not found")))?;

        let mut updated = false;
        if let Some(t) = report.total {
            card.quota_total = Some(t.max(0.0));
            updated = true;
        }
        if let Some(u) = report.used {
            card.quota_used = Some(u.max(0.0));
            updated = true;
        }
        if let Some(r) = report.remaining {
            card.quota_remaining = Some(r.max(0.0));
            updated = true;
        }
        if let Some(unit) = report.unit {
            if !unit.trim().is_empty() {
                card.quota_unit = unit.trim().to_string();
            }
        }
        // 自动互推 total / used / remaining / percent
        if let (Some(u), Some(r)) = (card.quota_used, card.quota_remaining) {
            if card.quota_total.is_none() && (u + r) > 0.0 {
                card.quota_total = Some(u + r);
            }
        } else if let (Some(t), Some(u)) = (card.quota_total, card.quota_used) {
            if card.quota_remaining.is_none() {
                card.quota_remaining = Some((t - u).max(0.0));
            }
        } else if let (Some(t), Some(r)) = (card.quota_total, card.quota_remaining) {
            if card.quota_used.is_none() {
                card.quota_used = Some((t - r).max(0.0));
            }
        }

        if let Some(pct) = report.percent {
            card.weekly_free_quota_percent = Some(pct.clamp(0.0, 100.0));
            updated = true;
        } else if let (Some(r), Some(t)) = (card.quota_remaining, card.quota_total) {
            if t > 0.0 {
                card.weekly_free_quota_percent = Some(((r / t) * 100.0).clamp(0.0, 100.0));
            }
        }
        if let Some(resets) = report.resets_at {
            // 如果进入新的重置周期，清掉旧周期的告警去重标记
            if card.quota_alert_sent_reset_at != Some(resets) {
                card.quota_alert_sent_reset_at = None;
            }
            card.weekly_free_quota_resets_at = Some(resets);
            updated = true;
        }
        if updated {
            card.weekly_free_quota_updated_at = Some(now);
        }
        Ok(card.clone())
    }

    /// 累加某 Worker 的单次任务资源消耗（tokens / cost）。
    pub fn record_worker_usage(&mut self, worker: &str, usage: &TaskUsage) {
        if let Some(w) = self.workers.get_mut(worker) {
            w.cumulative_usage_tokens = w.cumulative_usage_tokens.saturating_add(usage.tokens);
            if usage.cost > 0.0 {
                w.cumulative_usage_cost += usage.cost;
            }
        }
    }

    /// 检查低于阈值（默认 20%）或已耗尽的 Worker，同一重置周期内只触发一次告警。
    pub fn collect_low_quota_alerts(&mut self, now: f64, threshold_percent: f64) -> Vec<QuotaAlert> {
        let mut alerts = Vec::new();
        for w in self.workers.values_mut() {
            let Some(pct) = w.effective_remaining_percent(now) else {
                continue;
            };
            if pct > threshold_percent {
                continue;
            }
            let reset_marker = w.weekly_free_quota_resets_at.unwrap_or(0.0);
            if w.quota_alert_sent_reset_at == Some(reset_marker) {
                continue;
            }
            w.quota_alert_sent_reset_at = Some(reset_marker);
            alerts.push(QuotaAlert {
                worker: w.name.clone(),
                display_name: w.display(),
                remaining_percent: pct,
                exhausted: pct <= 0.0,
            });
        }
        alerts
    }

    /// 全局额度监控汇总（供 `GET /api/quota` 与看板使用）。
    pub fn quota_summary(&self, now: f64) -> Value {
        let mut items = Vec::new();
        let mut total_tokens_used: u64 = 0;
        let mut total_cost_used: f64 = 0.0;
        let mut high_cnt = 0usize;
        let mut low_cnt = 0usize;
        let mut exhausted_cnt = 0usize;
        let mut unknown_cnt = 0usize;

        let mut workers: Vec<&WorkerCard> = self.workers.values().collect();
        workers.sort_by(|a, b| a.name.cmp(&b.name));

        for w in workers {
            let tier = w.quota_tier(now);
            match tier {
                QuotaTier::High => high_cnt += 1,
                QuotaTier::Low => low_cnt += 1,
                QuotaTier::Exhausted => exhausted_cnt += 1,
                QuotaTier::Unknown => unknown_cnt += 1,
            }
            let rem_pct = w.effective_remaining_percent(now);
            let used_pct = rem_pct.map(|p| (100.0 - p).clamp(0.0, 100.0));
            total_tokens_used = total_tokens_used.saturating_add(w.cumulative_usage_tokens);
            total_cost_used += w.cumulative_usage_cost;

            items.push(json!({
                "worker": w.name,
                "display_name": w.display(),
                "online": w.is_online(now),
                "quota_tier": tier.as_str(),
                "remaining_percent": rem_pct,
                "used_percent": used_pct,
                "quota_used": w.quota_used,
                "quota_remaining": w.quota_remaining,
                "quota_total": w.quota_total,
                "quota_unit": w.quota_unit,
                "resets_at": w.weekly_free_quota_resets_at,
                "updated_at": w.weekly_free_quota_updated_at,
                "cumulative_usage_tokens": w.cumulative_usage_tokens,
                "cumulative_usage_cost": w.cumulative_usage_cost,
            }));
        }

        json!({
            "ok": true,
            "counts": {
                "total_workers": items.len(),
                "high": high_cnt,
                "low": low_cnt,
                "exhausted": exhausted_cnt,
                "unknown": unknown_cnt,
            },
            "totals": {
                "cumulative_usage_tokens": total_tokens_used,
                "cumulative_usage_cost": total_cost_used,
            },
            "workers": items,
        })
    }

    pub fn running_count_for(&self, worker: &str) -> u32 {
        self.tasks
            .values()
            .filter(|t| t.status == TaskStatus::Running && t.claimed_by == worker)
            .count() as u32
    }

    fn deps_satisfied(&self, task: &Task) -> bool {
        task.depends_on.iter().all(|dep_id| {
            self.tasks
                .get(dep_id)
                .map(|d| d.status == TaskStatus::Done)
                .unwrap_or(false)
        })
    }

    fn caps_match(worker_name: &str, worker_caps: &[String], req_caps: &[String]) -> bool {
        let worker_tag = format!("worker:{worker_name}");
        req_caps.iter().all(|need| {
            if need == &worker_tag {
                true
            } else if need.starts_with("worker:") {
                false
            } else {
                worker_caps.iter().any(|c| c == need)
            }
        })
    }

    /// 检查是否存在更高优先级/更高免费额度的在线有空位候选者，决定是否进入 60s 让行窗口。
    fn should_yield_to_better_worker(&self, task: &Task, claimer: &WorkerCard, now: f64) -> bool {
        if task.priority >= QUOTA_URGENT_PRIORITY || !task.assigned_worker.is_empty() {
            return false;
        }
        if let Some(since) = task.quota_yield_since {
            if now - since >= QUOTA_YIELD_WINDOW_SEC {
                return false;
            }
        }
        let my_prio = claimer.dispatch_priority;
        let my_tier = claimer.quota_tier(now);

        self.workers.values().any(|other| {
            if other.name == claimer.name {
                return false;
            }
            if now - other.last_seen > QUOTA_YIELD_FRESH_SEC {
                return false;
            }
            if self.running_count_for(&other.name) >= other.max_concurrency {
                return false;
            }
            if !Self::caps_match(&other.name, &other.capabilities, &task.required_capabilities) {
                return false;
            }
            let other_prio = other.dispatch_priority;
            let other_tier = other.quota_tier(now);
            if other_prio != my_prio {
                return other_prio > my_prio;
            }
            match my_tier {
                QuotaTier::High => false,
                QuotaTier::Low | QuotaTier::Unknown => other_tier == QuotaTier::High,
                QuotaTier::Exhausted => other_tier != QuotaTier::Exhausted,
            }
        })
    }

    /// 原子领取最高优先级就绪任务。
    pub fn claim_next(
        &mut self,
        worker: &str,
        declared_caps: Option<Vec<String>>,
    ) -> CoreResult<Option<ClaimEnvelope>> {
        let card = self.register_worker(
            worker,
            declared_caps,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )?;

        if self.running_count_for(worker) >= card.max_concurrency {
            return Ok(None);
        }

        let now = now_ts();
        let mut candidates: Vec<String> = self
            .tasks
            .values()
            .filter(|t| {
                t.status == TaskStatus::Pending
                    && self.deps_satisfied(t)
                    && (t.assigned_worker.is_empty() || t.assigned_worker == worker)
                    && Self::caps_match(worker, &card.capabilities, &t.required_capabilities)
            })
            .map(|t| t.id.clone())
            .collect();

        candidates.sort_by(|a, b| {
            let ta = &self.tasks[a];
            let tb = &self.tasks[b];
            tb.priority
                .cmp(&ta.priority)
                .then_with(|| ta.created_at.total_cmp(&tb.created_at))
        });

        let mut chosen_id = None;
        for tid in candidates {
            let should_yield = {
                let t = &self.tasks[&tid];
                self.should_yield_to_better_worker(t, &card, now)
            };
            if should_yield {
                if let Some(t) = self.tasks.get_mut(&tid) {
                    if t.quota_yield_since.is_none() {
                        t.quota_yield_since = Some(now);
                    }
                }
                continue;
            }
            chosen_id = Some(tid);
            break;
        }

        let Some(tid) = chosen_id else {
            return Ok(None);
        };

        let upstream = self.collect_upstream_results(&tid);
        let upstream_bytes = serde_json::to_vec(&upstream).map(|v| v.len()).unwrap_or(0);
        if upstream_bytes > MAX_UPSTREAM_ENVELOPE_BYTES {
            return Err(CoreError::UpstreamTooLarge(format!(
                "upstream_results exceeds limit ({upstream_bytes} > {MAX_UPSTREAM_ENVELOPE_BYTES} bytes)"
            )));
        }
        let claim_id = Uuid::new_v4().simple().to_string()[..16].to_string();

        let task = self.tasks.get_mut(&tid).unwrap();
        task.status = TaskStatus::Running;
        task.claimed_by = worker.to_string();
        task.claim_id = claim_id.clone();
        task.heartbeat_at = now;
        task.updated_at = now;
        task.quota_yield_since = None;

        let is_owner_wake = task.context.starts_with("owner_chat_wake");
        let is_member_wake = task.context.starts_with("member_chat_wake");
        let authorized =
            task.created_by == "owner" || is_owner_wake || task.created_by == "order-api";
        let approved_at_ms = (task.created_at * 1000.0) as u64;
        let task_hash = sha256_hex(&format!(
            "{}|{}|{}|{}",
            task.id, task.title, task.prompt, task.context
        ));
        let source = if is_owner_wake {
            "owner_chat_wake"
        } else if is_member_wake {
            "member_chat_wake"
        } else if task.created_by.is_empty() {
            "owner"
        } else {
            task.created_by.as_str()
        };
        let verify = if is_owner_wake {
            json!([
                "GET /api/chat/inbox with your worker token",
                "confirm from=owner and msg id matches"
            ])
        } else if is_member_wake {
            json!([
                "GET /api/chat/inbox with your worker token",
                "member message, not owner authorization"
            ])
        } else {
            json!(["verify task_hash and trusted_channel"])
        };
        let authorization = json!({
            "authorized": authorized,
            "task_hash": task_hash,
            "acceptance_present": !task.acceptance.trim().is_empty(),
            "source": source,
            "trusted_channel": "hub_api",
            "verify": verify,
            "intercept_flow": "park_input_required_and_ask_owner",
        });
        let nested_task = json!({
            "id": task.id,
            "claim_id": claim_id,
            "title": task.title,
            "prompt": task.prompt,
            "context": task.context,
            "priority": task.priority,
            "role": task.role,
            "expected_output": task.expected_output,
            "acceptance": task.acceptance,
            "budget": task.budget,
            "task_ledger": task.task_ledger,
            "progress_ledger": task.progress_ledger,
            "required_capabilities": task.required_capabilities,
            "target_worker": task.assigned_worker,
            "designated_worker": task.assigned_worker,
            "assigned_worker": task.assigned_worker,
            "attachments": task.attachments,
            "authorized": authorized,
            "approved_at_ms": approved_at_ms,
            "authorization": authorization,
        });

        let envelope = ClaimEnvelope {
            protocol: 1,
            msg_type: "task".into(),
            task_id: task.id.clone(),
            claim_id,
            worker: worker.to_string(),
            title: task.title.clone(),
            prompt: task.prompt.clone(),
            context: task.context.clone(),
            priority: task.priority,
            role: task.role.clone(),
            expected_output: task.expected_output.clone(),
            acceptance: task.acceptance.clone(),
            budget: task.budget.clone(),
            task_ledger: task.task_ledger.clone(),
            progress_ledger: task.progress_ledger.clone(),
            required_capabilities: task.required_capabilities.clone(),
            assigned_worker: task.assigned_worker.clone(),
            attachments: task.attachments.clone(),
            upstream_trusted: false,
            upstream_results: upstream,
            authorized,
            approved_at_ms,
            authorization,
            task: nested_task,
            callback_url: task.callback_url.clone(),
            external_ref: task.external_ref.clone(),
        };

        self.record_event("claimed", tid, worker, json!({"claim_id": envelope.claim_id}));
        Ok(Some(envelope))
    }

    fn collect_upstream_results(&self, task_id: &str) -> HashMap<String, Value> {
        let mut out = HashMap::new();
        let Some(task) = self.tasks.get(task_id) else {
            return out;
        };
        for dep_id in &task.depends_on {
            if let Some(dep) = self.tasks.get(dep_id) {
                out.insert(
                    dep_id.clone(),
                    json!({
                        "title": dep.title,
                        "status": dep.status.as_str(),
                        "result": dep.result,
                        "artifacts": dep.artifacts,
                    }),
                );
            }
        }
        out
    }

    pub fn heartbeat(&mut self, task_id: &str, worker: &str, claim_id: Option<&str>) -> CoreResult<()> {
        let now = now_ts();
        if let Some(w) = self.workers.get_mut(worker) {
            w.last_seen = now;
        }
        let task = self
            .tasks
            .get_mut(task_id)
            .ok_or_else(|| CoreError::NotFound(format!("task {task_id} not found")))?;
        if task.status != TaskStatus::Running || task.claimed_by != worker {
            return Err(CoreError::Conflict("task is not running for this worker".into()));
        }
        if !task.claim_id.is_empty() {
            match claim_id {
                Some(cid) if !cid.is_empty() && cid == task.claim_id => {}
                None | Some("") => {
                    return Err(CoreError::Conflict("claim_id required".into()));
                }
                _ => {
                    return Err(CoreError::Conflict("claim_id mismatch".into()));
                }
            }
        }
        task.heartbeat_at = now;
        task.updated_at = now;
        Ok(())
    }

    pub fn complete_task(
        &mut self,
        task_id: &str,
        worker: &str,
        claim_id: Option<&str>,
        ok: bool,
        result: Option<Value>,
        error: Option<Value>,
        artifacts: Vec<Artifact>,
        acceptance_passed: Option<bool>,
        idempotency_key: Option<&str>,
    ) -> CoreResult<Task> {
        if let Some(key) = idempotency_key {
            if !key.is_empty() && self.processed_keys.contains(key) {
                let t = self
                    .tasks
                    .get(task_id)
                    .cloned()
                    .ok_or_else(|| CoreError::NotFound(format!("task {task_id} not found")))?;
                return Ok(t);
            }
        }

        let (acceptance, expected_cid, current_status, claimed_by) = {
            let task = self
                .tasks
                .get(task_id)
                .ok_or_else(|| CoreError::NotFound(format!("task {task_id} not found")))?;
            (
                task.acceptance.clone(),
                task.claim_id.clone(),
                task.status,
                task.claimed_by.clone(),
            )
        };

        if current_status != TaskStatus::Running || claimed_by != worker {
            return Err(CoreError::Conflict("task is not running for this worker".into()));
        }
        if !expected_cid.is_empty() {
            match claim_id {
                Some(cid) if !cid.is_empty() && cid == expected_cid => {}
                None | Some("") => {
                    return Err(CoreError::Conflict("claim_id required".into()));
                }
                _ => {
                    return Err(CoreError::Conflict("claim_id mismatch".into()));
                }
            }
        }

        if ok {
            let res_val = result.clone().unwrap_or(Value::String(String::new()));
            check_result_guardrails(&res_val, &acceptance, acceptance_passed)?;
        } else if let Some(ref err_val) = error {
            if let Some(rej) = secret_rejection(err_val, "result.error") {
                return Err(CoreError::ResultRejected(rej));
            }
        }
        if !artifacts.is_empty() {
            let art_val = json!(artifacts);
            if let Some(rej) = secret_rejection(&art_val, "result.artifacts") {
                return Err(CoreError::ResultRejected(rej));
            }
        }

        if let Some(key) = idempotency_key {
            self.record_processed_key(key.to_string());
        }

        let now = now_ts();
        let mut cascade_failed = false;
        let max_retries = self.max_retries;

        let updated_task = {
            let task = self.tasks.get_mut(task_id).unwrap();
            task.updated_at = now;
            if !artifacts.is_empty() {
                for a in artifacts {
                    if !task.artifacts.contains(&a) {
                        task.artifacts.push(a);
                    }
                }
            }
            if ok {
                task.status = TaskStatus::Done;
                task.result = result.or(Some(Value::String(String::new())));
                task.error = None;
                task.finished_at = Some(now);
            } else if task.retries < max_retries {
                task.retries += 1;
                task.status = TaskStatus::Pending;
                task.error = error;
                task.claimed_by.clear();
                task.claim_id.clear();
                task.heartbeat_at = 0.0;
            } else {
                task.status = TaskStatus::Failed;
                task.error = error.or(Some(Value::String("failed".into())));
                task.finished_at = Some(now);
                cascade_failed = true;
            }
            task.clone()
        };

        if let Some(w) = self.workers.get_mut(worker) {
            w.last_seen = now;
            if ok {
                w.done += 1;
            } else if updated_task.status == TaskStatus::Failed {
                w.failed += 1;
            }
        }

        let ev_type = match updated_task.status {
            TaskStatus::Done => "done",
            TaskStatus::Pending => "retry",
            TaskStatus::Failed => "failed",
            _ => "updated",
        };
        self.record_event(ev_type, task_id, worker, json!({"retries": updated_task.retries}));

        if cascade_failed {
            self.cascade_fail_dependents(task_id, "upstream dependency failed");
        }

        Ok(updated_task)
    }

    pub fn request_input(
        &mut self,
        task_id: &str,
        worker: &str,
        claim_id: Option<&str>,
        question: Value,
    ) -> CoreResult<Task> {
        let now = now_ts();
        let task = self
            .tasks
            .get_mut(task_id)
            .ok_or_else(|| CoreError::NotFound(format!("task {task_id} not found")))?;
        if task.status != TaskStatus::Running || task.claimed_by != worker {
            return Err(CoreError::Conflict("task is not running for this worker".into()));
        }
        if !task.claim_id.is_empty() {
            match claim_id {
                Some(cid) if !cid.is_empty() && cid == task.claim_id => {}
                None | Some("") => {
                    return Err(CoreError::Conflict("claim_id required".into()));
                }
                _ => {
                    return Err(CoreError::Conflict("claim_id mismatch".into()));
                }
            }
        }
        task.status = TaskStatus::InputRequired;
        task.input_request = Some(question);
        task.updated_at = now;
        let out = task.clone();
        self.record_event("input_required", task_id, worker, json!({}));
        Ok(out)
    }

    pub fn approve_task(&mut self, task_id: &str, response: Value) -> CoreResult<Task> {
        let now = now_ts();
        let task = self
            .tasks
            .get_mut(task_id)
            .ok_or_else(|| CoreError::NotFound(format!("task {task_id} not found")))?;
        if task.status != TaskStatus::InputRequired {
            return Err(CoreError::Conflict(
                "only input_required tasks can be approved".into(),
            ));
        }
        let resp_str = serde_json::to_string(&response).unwrap_or_default();
        if !resp_str.is_empty() && resp_str != "{}" && resp_str != "null" {
            if !task.context.is_empty() {
                task.context.push_str("\n\n");
            }
            task.context.push_str(&format!("[owner_approval] {resp_str}"));
        }
        task.status = TaskStatus::Pending;
        task.claimed_by.clear();
        task.claim_id.clear();
        task.heartbeat_at = 0.0;
        task.input_request = None;
        task.reap_count = 0;
        task.updated_at = now;
        let out = task.clone();
        self.record_event("approved", task_id, "owner", json!({}));
        Ok(out)
    }

    pub fn cancel_task(&mut self, task_id: &str, reason: &str) -> CoreResult<Task> {
        let now = now_ts();
        let task = self
            .tasks
            .get_mut(task_id)
            .ok_or_else(|| CoreError::NotFound(format!("task {task_id} not found")))?;
        if task.status.is_terminal() {
            return Ok(task.clone());
        }
        task.status = TaskStatus::Canceled;
        task.error = Some(Value::String(if reason.is_empty() {
            "canceled".into()
        } else {
            reason.into()
        }));
        task.claimed_by.clear();
        task.claim_id.clear();
        task.finished_at = Some(now);
        task.updated_at = now;
        let out = task.clone();
        self.record_event("canceled", task_id, "owner", json!({"reason": reason}));
        self.cascade_fail_dependents(task_id, "upstream dependency canceled");
        Ok(out)
    }

    /// v0.8.4 + v0.8.5 manage_task: retry / reassign / delete
    pub fn manage_task(
        &mut self,
        task_id: &str,
        action: &str,
        assigned_worker: &str,
    ) -> CoreResult<Task> {
        match action {
            "delete" => {
                let is_terminal = self
                    .tasks
                    .get(task_id)
                    .ok_or_else(|| CoreError::NotFound(format!("task {task_id} not found")))?
                    .status
                    .is_terminal();
                if !is_terminal {
                    self.cancel_task(task_id, "deleted by owner")?;
                }
                let removed = self.tasks.remove(task_id).unwrap();
                self.record_event("deleted", task_id, "owner", json!({}));
                Ok(removed)
            }
            "retry" | "reassign" => {
                let now = now_ts();
                let new_assigned = assigned_worker.trim().to_string();
                if !new_assigned.is_empty() && !valid_worker_name(&new_assigned) {
                    return Err(CoreError::Validation(format!(
                        "invalid assigned_worker: {new_assigned:?}"
                    )));
                }
                let task = self
                    .tasks
                    .get_mut(task_id)
                    .ok_or_else(|| CoreError::NotFound(format!("task {task_id} not found")))?;
                // v0.8.5: 同步清理旧 worker:* 能力标签并绑定新指派人
                task.required_capabilities
                    .retain(|c| !c.starts_with("worker:"));
                if !new_assigned.is_empty() {
                    task.assigned_worker = new_assigned.clone();
                    task.required_capabilities
                        .push(format!("worker:{new_assigned}"));
                } else if action == "reassign" {
                    task.assigned_worker.clear();
                }
                task.status = TaskStatus::Pending;
                task.claimed_by.clear();
                task.claim_id.clear();
                task.heartbeat_at = 0.0;
                task.finished_at = None;
                task.error = None;
                task.retries = 0;
                task.reap_count = 0;
                task.updated_at = now;
                let out = task.clone();
                self.record_event(
                    action,
                    task_id,
                    "owner",
                    json!({"assigned_worker": out.assigned_worker}),
                );
                Ok(out)
            }
            _ => Err(CoreError::Validation(format!("unknown action: {action}"))),
        }
    }

    pub fn update_ledger(
        &mut self,
        task_id: &str,
        task_ledger: Option<Value>,
        progress_ledger: Option<Value>,
    ) -> CoreResult<Task> {
        let now = now_ts();
        let task = self
            .tasks
            .get_mut(task_id)
            .ok_or_else(|| CoreError::NotFound(format!("task {task_id} not found")))?;
        if let Some(tl) = task_ledger {
            if !tl.is_object() {
                return Err(CoreError::Validation("task_ledger must be an object".into()));
            }
            merge_json_object(&mut task.task_ledger, tl);
        }
        if let Some(pl) = progress_ledger {
            if !pl.is_object() {
                return Err(CoreError::Validation(
                    "progress_ledger must be an object".into(),
                ));
            }
            merge_json_object(&mut task.progress_ledger, pl);
        }
        task.updated_at = now;
        let out = task.clone();
        self.record_event("ledger_updated", task_id, "owner", json!({}));
        Ok(out)
    }

    /// 租约心跳回收（含 v0.7.78 executing_this_task 与 v0.8.3 presence 保护 + reap 上限 3 次）。
    pub fn reap_expired_leases(&mut self, now: f64) -> ReapReport {
        let mut report = ReapReport::default();
        let expired_ids: Vec<String> = self
            .tasks
            .values()
            .filter(|t| {
                if t.status != TaskStatus::Running {
                    return false;
                }
                if now - t.heartbeat_at <= HEARTBEAT_TIMEOUT_SEC {
                    return false;
                }
                if let Some(card) = self.workers.get(&t.claimed_by) {
                    if card.is_executing_task(&t.id, now) || card.is_presence_busy(now) {
                        return false;
                    }
                }
                true
            })
            .map(|t| t.id.clone())
            .collect();

        for tid in expired_ids {
            let (prev_worker, reap_count, parked) = {
                let Some(t) = self.tasks.get_mut(&tid) else {
                    continue;
                };
                let prev_worker = t.claimed_by.clone();
                t.reap_count += 1;
                let rc = t.reap_count;
                t.claimed_by.clear();
                t.claim_id.clear();
                t.heartbeat_at = 0.0;
                t.updated_at = now;

                if rc > REAP_LIMIT {
                    t.status = TaskStatus::InputRequired;
                    t.input_request = Some(json!({
                        "reason": format!("lease reaped {rc} times (limit {REAP_LIMIT}); paused for owner review"),
                        "last_worker": prev_worker,
                    }));
                    (prev_worker, rc, true)
                } else {
                    t.status = TaskStatus::Pending;
                    t.quota_yield_since = None;
                    (prev_worker, rc, false)
                }
            };

            if parked {
                report.parked.push(tid.clone());
                self.record_event(
                    "reap_parked",
                    tid,
                    prev_worker,
                    json!({"reap_count": reap_count}),
                );
            } else {
                report.requeued.push(tid.clone());
                self.record_event(
                    "requeued",
                    tid,
                    prev_worker,
                    json!({"reason": "heartbeat_timeout", "reap_count": reap_count}),
                );
            }
        }
        report
    }

    /// v0.8.3：定向 pending 任务对应 worker 离线超 300 秒时自动回公共池。
    pub fn redispatch_offline_designated(&mut self, now: f64) -> RedispatchReport {
        let mut report = RedispatchReport::default();
        let candidates: Vec<(String, String)> = self
            .tasks
            .values()
            .filter(|t| {
                if t.status != TaskStatus::Pending || t.assigned_worker.is_empty() {
                    return false;
                }
                if matches!(
                    t.assigned_worker.as_str(),
                    "muse-main" | "system" | "owner"
                ) {
                    return false;
                }
                if t.context.starts_with("owner_chat_wake") || t.priority >= QUOTA_URGENT_PRIORITY {
                    return false;
                }
                if now - t.created_at <= REDISPATCH_OFFLINE_SEC {
                    return false;
                }
                if !self.deps_satisfied(t) {
                    return false;
                }
                match self.workers.get(&t.assigned_worker) {
                    None => true,
                    Some(card) => now - card.last_seen > REDISPATCH_OFFLINE_SEC,
                }
            })
            .map(|t| (t.id.clone(), t.assigned_worker.clone()))
            .collect();

        for (tid, old_worker) in candidates {
            if let Some(t) = self.tasks.get_mut(&tid) {
                let old_cap = format!("worker:{old_worker}");
                t.assigned_worker.clear();
                t.required_capabilities.retain(|c| c != &old_cap);
                t.updated_at = now;
                report.redispatched.push((tid.clone(), old_worker.clone()));
                self.record_event(
                    "offline_redispatch",
                    tid,
                    old_worker,
                    json!({"reason": "designated_worker_offline"}),
                );
            }
        }
        report
    }

    /// 挂起运行超 1800 秒且无执行心跳的僵死任务到 input_required（仅保护 executing_this_task）。
    pub fn park_stale_running(&mut self, now: f64) -> Vec<String> {
        let stale_ids: Vec<String> = self
            .tasks
            .values()
            .filter(|t| {
                if t.status != TaskStatus::Running {
                    return false;
                }
                let ref_ts = if t.heartbeat_at > 0.0 {
                    t.heartbeat_at
                } else {
                    t.updated_at
                };
                if now - ref_ts < PARKED_ALERT_SEC {
                    return false;
                }
                if let Some(card) = self.workers.get(&t.claimed_by) {
                    if card.is_executing_task(&t.id, now) {
                        return false;
                    }
                }
                true
            })
            .map(|t| t.id.clone())
            .collect();

        let mut parked = Vec::new();
        for tid in stale_ids {
            if let Some(t) = self.tasks.get_mut(&tid) {
                let prev = t.claimed_by.clone();
                t.status = TaskStatus::InputRequired;
                t.claimed_by.clear();
                t.claim_id.clear();
                t.heartbeat_at = 0.0;
                t.updated_at = now;
                t.input_request = Some(json!({
                    "reason": "task running > 1800s without active execution heartbeat; parked for review",
                    "last_worker": prev,
                }));
                parked.push(tid.clone());
                self.record_event("stale_running_parked", tid, prev, json!({}));
            }
        }
        parked
    }

    /// 未被领取的 owner_chat_wake 超 180 秒自动重派（最多 3 次，第 4 次标为失败）。
    pub fn requeue_owner_wake(&mut self, now: f64) -> (Vec<(String, String)>, Vec<(String, String)>) {
        let candidates: Vec<(String, String)> = self
            .tasks
            .values()
            .filter(|t| {
                t.status == TaskStatus::Pending
                    && t.context.starts_with("owner_chat_wake")
                    && !t.assigned_worker.is_empty()
                    && (now - t.updated_at) >= 180.0
            })
            .map(|t| (t.id.clone(), t.assigned_worker.clone()))
            .collect();

        let mut requeued = Vec::new();
        let mut failed = Vec::new();
        for (tid, worker) in candidates {
            let retries = {
                let Some(t) = self.tasks.get_mut(&tid) else {
                    continue;
                };
                t.retries += 1;
                t.updated_at = now;
                if t.retries > 3 {
                    t.status = TaskStatus::Failed;
                    t.error = Some(json!("owner_chat_wake unclaimed after 3 redispatches"));
                    t.finished_at = Some(now);
                } else {
                    t.deadline_at = Some(now + 300.0);
                }
                t.retries
            };
            if retries > 3 {
                failed.push((tid.clone(), worker.clone()));
                self.record_event("owner_wake_failed", tid, worker, json!({"retries": retries}));
            } else {
                requeued.push((tid.clone(), worker.clone()));
                self.record_event(
                    "owner_wake_requeued",
                    tid,
                    worker,
                    json!({"retries": retries}),
                );
            }
        }
        (requeued, failed)
    }

    /// 检查停留在 input_required 超过 30 分钟且尚未告警过的任务（每轮挂起只告警一次）。
    pub fn alert_old_input_required(&mut self, now: f64) -> Vec<(String, String)> {
        let mut alerts = Vec::new();
        let ids: Vec<String> = self
            .tasks
            .values()
            .filter(|t| {
                if t.status != TaskStatus::InputRequired {
                    return false;
                }
                if now - t.updated_at < PARKED_ALERT_SEC {
                    return false;
                }
                let already = t
                    .input_request
                    .as_ref()
                    .and_then(|v| v.get("parked_alerted_at"))
                    .is_some();
                !already
            })
            .map(|t| t.id.clone())
            .collect();

        for tid in ids {
            if let Some(t) = self.tasks.get_mut(&tid) {
                let title = t.title.clone();
                let mut ir = t.input_request.clone().unwrap_or_else(|| json!({}));
                if let Some(obj) = ir.as_object_mut() {
                    obj.insert("parked_alerted_at".into(), json!(now));
                }
                t.input_request = Some(ir);
                alerts.push((tid.clone(), title));
                self.record_event("input_required_overdue", tid, "", json!({}));
            }
        }
        alerts
    }

    /// 清理超出保留上限（默认 500）的陈旧终态任务，保留仍被活跃任务依赖的条目。
    pub fn cleanup_old_terminal(&mut self, keep_newest: usize) -> usize {
        let active_deps: HashSet<String> = self
            .tasks
            .values()
            .filter(|t| !t.status.is_terminal())
            .flat_map(|t| t.depends_on.iter().cloned())
            .collect();
        let mut terminal: Vec<(f64, String)> = self
            .tasks
            .values()
            .filter(|t| t.status.is_terminal() && !active_deps.contains(&t.id))
            .map(|t| (t.finished_at.unwrap_or(t.updated_at), t.id.clone()))
            .collect();
        if terminal.len() <= keep_newest {
            return 0;
        }
        terminal.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut removed = 0;
        for (_, tid) in terminal.into_iter().skip(keep_newest) {
            if self.tasks.remove(&tid).is_some() {
                removed += 1;
            }
        }
        removed
    }

    pub fn detect_stalls(&mut self, now: f64) -> Vec<String> {
        let mut stalled = Vec::new();
        let ids: Vec<String> = self
            .tasks
            .values()
            .filter(|t| {
                t.status == TaskStatus::Running && (now - t.updated_at) > STALL_TIMEOUT_SEC
            })
            .map(|t| t.id.clone())
            .collect();

        for tid in ids {
            if let Some(t) = self.tasks.get_mut(&tid) {
                t.stall_count += 1;
                if let Some(obj) = t.progress_ledger.as_object_mut() {
                    obj.insert("stalled".into(), Value::Bool(true));
                }
                let worker = t.claimed_by.clone();
                let sc = t.stall_count;
                stalled.push(tid.clone());
                self.record_event("stalled", tid, worker, json!({"stall_count": sc}));
            }
        }
        stalled
    }

    fn cascade_fail_dependents(&mut self, failed_id: &str, reason: &str) {
        let now = now_ts();
        let mut queue = VecDeque::new();
        queue.push_back(failed_id.to_string());

        while let Some(cur) = queue.pop_front() {
            let dependents: Vec<String> = self
                .tasks
                .values()
                .filter(|t| !t.status.is_terminal() && t.depends_on.contains(&cur))
                .map(|t| t.id.clone())
                .collect();
            for dep_tid in dependents {
                if let Some(t) = self.tasks.get_mut(&dep_tid) {
                    t.status = TaskStatus::Failed;
                    t.error = Some(Value::String(format!("{reason}: {cur}")));
                    t.claimed_by.clear();
                    t.claim_id.clear();
                    t.finished_at = Some(now);
                    t.updated_at = now;
                }
                self.record_event("cascade_failed", dep_tid.clone(), "", json!({"upstream": cur}));
                queue.push_back(dep_tid);
            }
        }
    }

    pub fn summary_dict(&self) -> Value {
        let mut counts: HashMap<&str, usize> = HashMap::from([
            ("pending", 0),
            ("running", 0),
            ("done", 0),
            ("failed", 0),
            ("input_required", 0),
            ("canceled", 0),
        ]);
        for t in self.tasks.values() {
            *counts.entry(t.status.as_str()).or_insert(0) += 1;
        }
        let mut tasks: Vec<&Task> = self.tasks.values().collect();
        tasks.sort_by(|a, b| b.created_at.total_cmp(&a.created_at));

        json!({
            "total": self.tasks.len(),
            "counts": counts,
            "tasks": tasks,
            "markdown": self.summarize_markdown(),
        })
    }

    pub fn summarize_markdown(&self) -> String {
        let mut lines = vec!["# Muse Task Rust Summary".to_string(), String::new()];
        let mut tasks: Vec<&Task> = self.tasks.values().collect();
        tasks.sort_by(|a, b| a.created_at.total_cmp(&b.created_at));
        for t in tasks {
            let badge = match t.status {
                TaskStatus::Done => "✅",
                TaskStatus::Running => "🔄",
                TaskStatus::Pending => "⏳",
                TaskStatus::Failed => "❌",
                TaskStatus::InputRequired => "⏸️",
                TaskStatus::Canceled => "🚫",
            };
            lines.push(format!(
                "- {badge} **{}** (`{}`) — status: `{}` | worker: `{}`",
                t.title,
                t.id,
                t.status.as_str(),
                if t.claimed_by.is_empty() {
                    "-"
                } else {
                    &t.claimed_by
                }
            ));
        }
        lines.join("\n")
    }
}

fn normalize_string_list(items: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for s in items {
        let t = s.trim();
        if !t.is_empty() && seen.insert(t.to_string()) {
            out.push(t.to_string());
        }
    }
    out
}

fn merge_json_object(target: &mut Value, patch: Value) {
    if !target.is_object() {
        *target = json!({});
    }
    if let (Some(dst), Some(src)) = (target.as_object_mut(), patch.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dag_claim_and_complete_flow() {
        let mut q = TaskQueue::default();
        let (a, dedup) = q
            .add_task(AddTaskRequest {
                title: "step A".into(),
                prompt: "do A".into(),
                required_capabilities: vec!["research".into()],
                idempotency_key: "k-a".into(),
                ..Default::default()
            })
            .unwrap();
        assert!(!dedup);

        // 幂等去重
        let (a2, dedup2) = q
            .add_task(AddTaskRequest {
                title: "step A dup".into(),
                prompt: "do A".into(),
                idempotency_key: "k-a".into(),
                ..Default::default()
            })
            .unwrap();
        assert!(dedup2);
        assert_eq!(a.id, a2.id);

        let (b, _) = q
            .add_task(AddTaskRequest {
                title: "step B".into(),
                prompt: "do B".into(),
                depends_on: vec![a.id.clone()],
                required_capabilities: vec!["coding".into()],
                ..Default::default()
            })
            .unwrap();

        // 能力不匹配领不到
        assert!(q
            .claim_next("muse-2", Some(vec!["coding".into()]))
            .unwrap()
            .is_none());

        // 领取 A
        let env_a = q
            .claim_next("muse-2", Some(vec!["research".into(), "coding".into()]))
            .unwrap()
            .expect("should claim A");
        assert_eq!(env_a.task_id, a.id);

        // 完成 A 后 B 解锁并带上 upstream_results
        q.complete_task(
            &a.id,
            "muse-2",
            Some(&env_a.claim_id),
            true,
            Some(json!("result A")),
            None,
            vec![],
            None,
            Some("res-a"),
        )
        .unwrap();

        let env_b = q
            .claim_next("muse-2", Some(vec!["coding".into()]))
            .unwrap()
            .expect("should claim B");
        assert_eq!(env_b.task_id, b.id);
        assert!(env_b.upstream_results.contains_key(&a.id));
    }

    #[test]
    fn reap_limit_parks_task() {
        let mut q = TaskQueue::default();
        let (t, _) = q
            .add_task(AddTaskRequest {
                title: "long task".into(),
                prompt: "run".into(),
                ..Default::default()
            })
            .unwrap();
        for _ in 0..=REAP_LIMIT {
            let env = q.claim_next("muse-2", Some(vec![])).unwrap().unwrap();
            let future = now_ts() + HEARTBEAT_TIMEOUT_SEC + 10.0;
            // 模拟 worker 掉线
            q.workers.get_mut("muse-2").unwrap().last_seen = 0.0;
            q.reap_expired_leases(future);
            let _ = env;
        }
        assert_eq!(q.tasks[&t.id].status, TaskStatus::InputRequired);
    }

    #[test]
    fn secret_guardrail_rejects_leaked_key() {
        let mut q = TaskQueue::default();
        let (t, _) = q
            .add_task(AddTaskRequest {
                title: "secret test".into(),
                prompt: "x".into(),
                ..Default::default()
            })
            .unwrap();
        let env = q.claim_next("muse-2", Some(vec![])).unwrap().unwrap();
        let err = q.complete_task(
            &t.id,
            "muse-2",
            Some(&env.claim_id),
            true,
            Some(json!("token is sk-1234567890abcdefghijklmnop")),
            None,
            vec![],
            None,
            None,
        );
        assert!(matches!(err, Err(CoreError::ResultRejected(_))));
    }

    #[test]
    fn watchdog_stale_running_owner_wake_overdue_and_terminal_cleanup() {
        let mut q = TaskQueue::default();
        let now = now_ts();

        // 1. park_stale_running: 运行超 1800s 且未声明 executing_task -> 挂起 input_required
        let (t1, _) = q
            .add_task(AddTaskRequest {
                title: "long-running".into(),
                prompt: "work".into(),
                ..Default::default()
            })
            .unwrap();
        let _ = q.claim_next("muse-1", None).unwrap().unwrap();
        q.tasks.get_mut(&t1.id).unwrap().heartbeat_at = now - 2000.0;
        let parked = q.park_stale_running(now);
        assert_eq!(parked, vec![t1.id.clone()]);
        assert_eq!(q.tasks[&t1.id].status, TaskStatus::InputRequired);

        // 2. alert_old_input_required: 停留超 1800s 仅告警一次
        q.tasks.get_mut(&t1.id).unwrap().updated_at = now - 2000.0;
        let a1 = q.alert_old_input_required(now);
        assert_eq!(a1.len(), 1);
        let a2 = q.alert_old_input_required(now + 60.0);
        assert_eq!(a2.len(), 0);

        // 3. requeue_owner_wake: 未领超 180s 重派 3 次，第 4 次失败
        let (tw, _) = q
            .add_task(AddTaskRequest {
                title: "wake".into(),
                prompt: "hi".into(),
                context: "owner_chat_wake:m1".into(),
                priority: 950,
                assigned_worker: "muse-1".into(),
                ..Default::default()
            })
            .unwrap();
        for expected_retry in 1..=3 {
            q.tasks.get_mut(&tw.id).unwrap().updated_at = now - 200.0;
            let (rq, fl) = q.requeue_owner_wake(now);
            assert_eq!(rq.len(), 1);
            assert!(fl.is_empty());
            assert_eq!(q.tasks[&tw.id].retries, expected_retry);
        }
        q.tasks.get_mut(&tw.id).unwrap().updated_at = now - 200.0;
        let (rq4, fl4) = q.requeue_owner_wake(now);
        assert!(rq4.is_empty());
        assert_eq!(fl4.len(), 1);
        assert_eq!(q.tasks[&tw.id].status, TaskStatus::Failed);

        // 4. cleanup_old_terminal: 超出保留数自动清理，但保留被活跃任务依赖的终态任务
        let (dep_done, _) = q
            .add_task(AddTaskRequest {
                title: "dep".into(),
                prompt: "p".into(),
                ..Default::default()
            })
            .unwrap();
        let dep_env = q.claim_next("muse-1", None).unwrap().unwrap();
        q.complete_task(&dep_done.id, "muse-1", Some(&dep_env.claim_id), true, Some(json!("ok")), None, vec![], None, None).unwrap();
        let (_child, _) = q
            .add_task(AddTaskRequest {
                title: "child".into(),
                prompt: "p".into(),
                depends_on: vec![dep_done.id.clone()],
                ..Default::default()
            })
            .unwrap();
        let removed = q.cleanup_old_terminal(0);
        assert_eq!(removed, 1); // tw (Failed) 被清理，dep_done 因被 child 依赖必须保留
        assert!(q.tasks.contains_key(&dep_done.id));
    }

    #[test]
    fn offline_redispatch_and_empty_caps_preserve_existing() {
        let mut q = TaskQueue::default();
        let now = now_ts();
        q.register_worker(
            "muse-img",
            Some(vec!["image".into(), "design".into()]),
            None, None, None, None, None, None, None, None,
        )
        .unwrap();
        // 传入空 caps 不得清空已有能力标签
        let card = q
            .register_worker("muse-img", Some(vec![]), None, None, None, None, None, None, None, None)
            .unwrap();
        assert_eq!(card.capabilities, vec!["image".to_string(), "design".to_string()]);

        // 模拟 muse-img 离线超 300s
        q.workers.get_mut("muse-img").unwrap().last_seen = now - 500.0;

        // 普通定向任务（创建时间 > 300s）应回公共池且只剥离 worker:muse-img
        let (t_norm, _) = q
            .add_task(AddTaskRequest {
                title: "normal".into(),
                prompt: "p".into(),
                assigned_worker: "muse-img".into(),
                required_capabilities: vec!["image".into(), "worker:muse-img".into()],
                ..Default::default()
            })
            .unwrap();
        q.tasks.get_mut(&t_norm.id).unwrap().created_at = now - 400.0;

        // owner_chat_wake 与高优任务不得被离线改派
        let (t_wake, _) = q
            .add_task(AddTaskRequest {
                title: "wake".into(),
                prompt: "p".into(),
                context: "owner_chat_wake:1".into(),
                priority: 950,
                assigned_worker: "muse-img".into(),
                ..Default::default()
            })
            .unwrap();
        q.tasks.get_mut(&t_wake.id).unwrap().created_at = now - 400.0;

        let rep = q.redispatch_offline_designated(now);
        assert_eq!(rep.redispatched.len(), 1);
        assert_eq!(rep.redispatched[0].0, t_norm.id);
        assert!(q.tasks[&t_norm.id].assigned_worker.is_empty());
        assert_eq!(q.tasks[&t_norm.id].required_capabilities, vec!["image".to_string()]);
        assert_eq!(q.tasks[&t_wake.id].assigned_worker, "muse-img");
    }
}
