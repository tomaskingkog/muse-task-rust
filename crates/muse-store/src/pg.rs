//! PostgreSQL 高并发持久化后端（sqlx PgPool + 连接池 + 完整 18 表 Schema）。

use muse_core::{
    Event, Task, TaskQueue, TaskStatus, WorkerCard, constant_time_eq, floor_concurrency, now_ts,
    sha256_hex,
};
use rand::RngCore;
use serde_json::{Value, json};
use sqlx::postgres::PgPoolOptions;
use sqlx::{PgPool, Row};

use crate::error::StoreResult;
use crate::store::{
    AccountQuotaUpdate, AuthRequest, ChatMessage, ChatThread, ClientConfig, EnrolledWorker,
    HubFile, MuseAccount, PreauthEntry, ResourceLock, ScheduleRecord, SealedSecret,
};

const PG_SCHEMA_STATEMENTS: &[&str] = &[
    r#"CREATE TABLE IF NOT EXISTS tasks(
        id TEXT PRIMARY KEY,
        title TEXT DEFAULT '',
        prompt TEXT DEFAULT '',
        status TEXT DEFAULT 'pending',
        result TEXT,
        error TEXT,
        retries INTEGER DEFAULT 0,
        created_at DOUBLE PRECISION DEFAULT 0,
        finished_at DOUBLE PRECISION,
        depends_on TEXT DEFAULT '[]',
        context TEXT DEFAULT '',
        claimed_by TEXT DEFAULT '',
        heartbeat_at DOUBLE PRECISION DEFAULT 0,
        priority INTEGER DEFAULT 0,
        idempotency_key TEXT DEFAULT '',
        artifacts TEXT DEFAULT '[]',
        required_capabilities TEXT DEFAULT '[]',
        role TEXT DEFAULT 'general',
        expected_output TEXT DEFAULT '',
        acceptance TEXT DEFAULT '',
        budget TEXT DEFAULT '{}',
        task_ledger TEXT DEFAULT '{}',
        progress_ledger TEXT DEFAULT '{}',
        stall_count INTEGER DEFAULT 0,
        input_request TEXT,
        updated_at DOUBLE PRECISION DEFAULT 0,
        claim_id TEXT DEFAULT '',
        notified INTEGER DEFAULT 0,
        created_by TEXT DEFAULT '',
        notification_recovery_pending INTEGER DEFAULT 0,
        notification_delivered_channels TEXT DEFAULT '[]',
        quota_yield_since DOUBLE PRECISION,
        result_json TEXT,
        error_json TEXT,
        notification_settled_no_channel INTEGER DEFAULT 0,
        assigned_worker TEXT DEFAULT '',
        attachments TEXT DEFAULT '[]',
        deadline_at DOUBLE PRECISION,
        deadline_action TEXT DEFAULT '',
        stale_notified INTEGER DEFAULT 0,
        reap_count INTEGER DEFAULT 0,
        callback_url TEXT DEFAULT '',
        external_ref TEXT DEFAULT ''
    )"#,
    "CREATE INDEX IF NOT EXISTS idx_tasks_status_priority ON tasks(status, priority DESC, created_at ASC)",
    "CREATE INDEX IF NOT EXISTS idx_tasks_external_ref ON tasks(external_ref)",
    "CREATE TABLE IF NOT EXISTS workers(name TEXT PRIMARY KEY, data TEXT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS events(seq BIGINT PRIMARY KEY, ts DOUBLE PRECISION, type TEXT, task_id TEXT, worker TEXT, detail TEXT)",
    "CREATE TABLE IF NOT EXISTS processed_keys(key TEXT PRIMARY KEY)",
    "CREATE TABLE IF NOT EXISTS chat_threads(id TEXT PRIMARY KEY, data TEXT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS chat_messages(id TEXT PRIMARY KEY, thread_id TEXT DEFAULT '', ts DOUBLE PRECISION DEFAULT 0, sender TEXT DEFAULT '', data TEXT NOT NULL)",
    "CREATE INDEX IF NOT EXISTS idx_chat_messages_ts ON chat_messages(ts DESC)",
    "CREATE TABLE IF NOT EXISTS hub_files(id TEXT PRIMARY KEY, name TEXT DEFAULT '', size BIGINT DEFAULT 0, data TEXT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS hub_pubkeys(worker TEXT PRIMARY KEY, data TEXT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS hub_secrets(id TEXT PRIMARY KEY, sender TEXT DEFAULT '', recipient TEXT DEFAULT '', expires_at DOUBLE PRECISION DEFAULT 0, data TEXT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS enroll_codes(code_hash TEXT PRIMARY KEY, worker TEXT NOT NULL, capabilities TEXT, max_concurrency INTEGER NOT NULL, created_at DOUBLE PRECISION NOT NULL, expires_at DOUBLE PRECISION NOT NULL, used_at DOUBLE PRECISION, superseded_at DOUBLE PRECISION)",
    "CREATE TABLE IF NOT EXISTS client_config(id INTEGER PRIMARY KEY CHECK(id=1), version BIGINT NOT NULL, hub_url TEXT NOT NULL, poll_seconds BIGINT NOT NULL, updated_at DOUBLE PRECISION NOT NULL)",
    "CREATE TABLE IF NOT EXISTS enroll_workers(worker TEXT PRIMARY KEY, token_hash TEXT NOT NULL UNIQUE, capabilities TEXT, max_concurrency INTEGER NOT NULL, enrolled_at DOUBLE PRECISION NOT NULL, token_expires_at DOUBLE PRECISION)",
    "CREATE TABLE IF NOT EXISTS enroll_preauth(worker TEXT PRIMARY KEY, capabilities TEXT, max_concurrency INTEGER NOT NULL, created_at DOUBLE PRECISION NOT NULL, expires_at DOUBLE PRECISION NOT NULL, claimed_at DOUBLE PRECISION, revoked_at DOUBLE PRECISION, claim_code_hash TEXT)",
    "CREATE TABLE IF NOT EXISTS resource_locks(resource TEXT PRIMARY KEY, worker TEXT NOT NULL, task_id TEXT DEFAULT '', claimed_at DOUBLE PRECISION NOT NULL, expires_at DOUBLE PRECISION NOT NULL)",
    "CREATE TABLE IF NOT EXISTS schedules(id TEXT PRIMARY KEY, data TEXT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS hub_settings(key TEXT PRIMARY KEY, value TEXT NOT NULL)",
    "CREATE TABLE IF NOT EXISTS claim_idempotency(key TEXT PRIMARY KEY, worker TEXT NOT NULL, task_id TEXT DEFAULT '', created_at DOUBLE PRECISION NOT NULL)",
    "CREATE TABLE IF NOT EXISTS muse_accounts(id TEXT PRIMARY KEY, code_name TEXT NOT NULL UNIQUE, email TEXT NOT NULL DEFAULT '', country TEXT NOT NULL DEFAULT '', data TEXT NOT NULL, updated_at DOUBLE PRECISION NOT NULL DEFAULT 0)",
    "CREATE UNIQUE INDEX IF NOT EXISTS idx_muse_accounts_email_unique ON muse_accounts(LOWER(email)) WHERE email <> ''",
];

pub struct PgStore {
    pool: PgPool,
}

impl PgStore {
    pub async fn connect(database_url: &str) -> StoreResult<Self> {
        let pool = PgPoolOptions::new()
            .max_connections(20)
            .connect(database_url)
            .await?;
        for stmt in PG_SCHEMA_STATEMENTS {
            sqlx::query(stmt).execute(&pool).await?;
        }
        Ok(Self { pool })
    }

    pub async fn load_queue(&self) -> StoreResult<TaskQueue> {
        let mut q = TaskQueue::default();

        let rows = sqlx::query(
            "SELECT id,title,prompt,status,result,error,retries,created_at,finished_at,
                    depends_on,context,claimed_by,heartbeat_at,priority,idempotency_key,
                    artifacts,required_capabilities,role,expected_output,acceptance,budget,
                    task_ledger,progress_ledger,stall_count,input_request,updated_at,
                    claim_id,notified,created_by,notification_recovery_pending,
                    notification_delivered_channels,quota_yield_since,result_json,error_json,
                    notification_settled_no_channel,assigned_worker,attachments,deadline_at,
                    deadline_action,stale_notified,reap_count,callback_url,external_ref
             FROM tasks",
        )
        .fetch_all(&self.pool)
        .await?;

        for r in rows {
            let status_str: String = r.try_get(3)?;
            let result_text: Option<String> = r.try_get(4)?;
            let error_text: Option<String> = r.try_get(5)?;
            let result_json: Option<String> = r.try_get(32)?;
            let error_json: Option<String> = r.try_get(33)?;
            let dep_str: String = r.try_get::<Option<String>, _>(9)?.unwrap_or_default();
            let art_str: String = r.try_get::<Option<String>, _>(15)?.unwrap_or_default();
            let caps_str: String = r.try_get::<Option<String>, _>(16)?.unwrap_or_default();
            let budget_str: String = r.try_get::<Option<String>, _>(20)?.unwrap_or_default();
            let tl_str: String = r.try_get::<Option<String>, _>(21)?.unwrap_or_default();
            let pl_str: String = r.try_get::<Option<String>, _>(22)?.unwrap_or_default();
            let ir_str: Option<String> = r.try_get(24)?;
            let ch_str: String = r.try_get::<Option<String>, _>(30)?.unwrap_or_default();
            let att_str: String = r.try_get::<Option<String>, _>(36)?.unwrap_or_default();

            let task = Task {
                id: r.try_get(0)?,
                title: r.try_get::<Option<String>, _>(1)?.unwrap_or_default(),
                prompt: r.try_get::<Option<String>, _>(2)?.unwrap_or_default(),
                status: TaskStatus::parse(&status_str).unwrap_or(TaskStatus::Pending),
                result: parse_opt_val(result_json, result_text),
                error: parse_opt_val(error_json, error_text),
                retries: r.try_get::<Option<i32>, _>(6)?.unwrap_or(0).max(0) as u32,
                created_at: r.try_get::<Option<f64>, _>(7)?.unwrap_or(0.0),
                finished_at: r.try_get(8)?,
                depends_on: serde_json::from_str(&dep_str).unwrap_or_default(),
                context: r.try_get::<Option<String>, _>(10)?.unwrap_or_default(),
                claimed_by: r.try_get::<Option<String>, _>(11)?.unwrap_or_default(),
                heartbeat_at: r.try_get::<Option<f64>, _>(12)?.unwrap_or(0.0),
                priority: r.try_get::<Option<i32>, _>(13)?.unwrap_or(0),
                idempotency_key: r.try_get::<Option<String>, _>(14)?.unwrap_or_default(),
                artifacts: serde_json::from_str(&art_str).unwrap_or_default(),
                required_capabilities: serde_json::from_str(&caps_str).unwrap_or_default(),
                role: r
                    .try_get::<Option<String>, _>(17)?
                    .unwrap_or_else(|| "general".into()),
                expected_output: r.try_get::<Option<String>, _>(18)?.unwrap_or_default(),
                acceptance: r.try_get::<Option<String>, _>(19)?.unwrap_or_default(),
                budget: serde_json::from_str(&budget_str).unwrap_or_else(|_| json!({})),
                task_ledger: serde_json::from_str(&tl_str).unwrap_or_else(|_| json!({})),
                progress_ledger: serde_json::from_str(&pl_str).unwrap_or_else(|_| json!({})),
                stall_count: r.try_get::<Option<i32>, _>(23)?.unwrap_or(0).max(0) as u32,
                input_request: ir_str.and_then(|s| serde_json::from_str(&s).ok()),
                updated_at: r.try_get::<Option<f64>, _>(25)?.unwrap_or(0.0),
                claim_id: r.try_get::<Option<String>, _>(26)?.unwrap_or_default(),
                notified: r.try_get::<Option<i32>, _>(27)?.unwrap_or(0) != 0,
                created_by: r.try_get::<Option<String>, _>(28)?.unwrap_or_default(),
                notification_recovery_pending: r.try_get::<Option<i32>, _>(29)?.unwrap_or(0) != 0,
                notification_delivered_channels: serde_json::from_str(&ch_str).unwrap_or_default(),
                quota_yield_since: r.try_get(31)?,
                notification_settled_no_channel: r.try_get::<Option<i32>, _>(34)?.unwrap_or(0) != 0,
                assigned_worker: r.try_get::<Option<String>, _>(35)?.unwrap_or_default(),
                attachments: serde_json::from_str(&att_str).unwrap_or_default(),
                deadline_at: r.try_get(37)?,
                deadline_action: r.try_get::<Option<String>, _>(38)?.unwrap_or_default(),
                stale_notified: r.try_get::<Option<i32>, _>(39)?.unwrap_or(0) != 0,
                reap_count: r.try_get::<Option<i32>, _>(40)?.unwrap_or(0).max(0) as u32,
                callback_url: r.try_get::<Option<String>, _>(41)?.unwrap_or_default(),
                external_ref: r.try_get::<Option<String>, _>(42)?.unwrap_or_default(),
            };
            q.tasks.insert(task.id.clone(), task);
        }

        let wrows = sqlx::query("SELECT name, data FROM workers")
            .fetch_all(&self.pool)
            .await?;
        for r in wrows {
            let name: String = r.try_get(0)?;
            let data: String = r.try_get(1)?;
            if let Ok(mut card) = serde_json::from_str::<WorkerCard>(&data) {
                card.name = name.clone();
                card.max_concurrency = floor_concurrency(card.max_concurrency);
                q.workers.insert(name, card);
            }
        }

        let erows = sqlx::query(
            "SELECT seq, ts, type, task_id, worker, detail FROM events ORDER BY seq ASC",
        )
        .fetch_all(&self.pool)
        .await?;
        for r in erows {
            let detail_s: String = r.try_get::<Option<String>, _>(5)?.unwrap_or_default();
            let ev = Event {
                seq: r.try_get::<i64, _>(0)?.max(0) as u64,
                ts: r.try_get::<Option<f64>, _>(1)?.unwrap_or(0.0),
                event_type: r.try_get::<Option<String>, _>(2)?.unwrap_or_default(),
                task_id: r.try_get::<Option<String>, _>(3)?.unwrap_or_default(),
                worker: r.try_get::<Option<String>, _>(4)?.unwrap_or_default(),
                detail: serde_json::from_str(&detail_s).unwrap_or_else(|_| json!({})),
            };
            if ev.seq >= q.next_event_seq {
                q.next_event_seq = ev.seq + 1;
            }
            q.events.push_back(ev);
        }

        let krows = sqlx::query("SELECT key FROM processed_keys")
            .fetch_all(&self.pool)
            .await?;
        for r in krows {
            q.record_processed_key(r.try_get::<String, _>(0)?);
        }

        q.recover_running_to_pending();
        Ok(q)
    }

    /// 事务同步队列状态到 PostgreSQL（行级 upsert + 清理已删除行）。
    pub async fn save_queue(&self, q: &TaskQueue) -> StoreResult<()> {
        let mut tx = self.pool.begin().await?;

        let active_ids: Vec<String> = q.tasks.keys().cloned().collect();
        if active_ids.is_empty() {
            sqlx::query("DELETE FROM tasks").execute(&mut *tx).await?;
        } else {
            sqlx::query("DELETE FROM tasks WHERE id <> ALL($1)")
                .bind(&active_ids)
                .execute(&mut *tx)
                .await?;
        }

        for t in q.tasks.values() {
            let (res_text, res_json) = encode_opt_val(&t.result);
            let (err_text, err_json) = encode_opt_val(&t.error);
            sqlx::query(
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
                    $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,
                    $21,$22,$23,$24,$25,$26,$27,$28,$29,$30,$31,$32,$33,$34,$35,$36,$37,$38,
                    $39,$40,$41,$42,$43
                )
                ON CONFLICT (id) DO UPDATE SET
                    title=EXCLUDED.title, prompt=EXCLUDED.prompt, status=EXCLUDED.status,
                    result=EXCLUDED.result, error=EXCLUDED.error, retries=EXCLUDED.retries,
                    finished_at=EXCLUDED.finished_at, depends_on=EXCLUDED.depends_on,
                    context=EXCLUDED.context, claimed_by=EXCLUDED.claimed_by,
                    heartbeat_at=EXCLUDED.heartbeat_at, priority=EXCLUDED.priority,
                    artifacts=EXCLUDED.artifacts, required_capabilities=EXCLUDED.required_capabilities,
                    role=EXCLUDED.role, expected_output=EXCLUDED.expected_output,
                    acceptance=EXCLUDED.acceptance, budget=EXCLUDED.budget,
                    task_ledger=EXCLUDED.task_ledger, progress_ledger=EXCLUDED.progress_ledger,
                    stall_count=EXCLUDED.stall_count, input_request=EXCLUDED.input_request,
                    updated_at=EXCLUDED.updated_at, claim_id=EXCLUDED.claim_id,
                    notified=EXCLUDED.notified,
                    notification_recovery_pending=EXCLUDED.notification_recovery_pending,
                    notification_delivered_channels=EXCLUDED.notification_delivered_channels,
                    quota_yield_since=EXCLUDED.quota_yield_since,
                    result_json=EXCLUDED.result_json, error_json=EXCLUDED.error_json,
                    notification_settled_no_channel=EXCLUDED.notification_settled_no_channel,
                    assigned_worker=EXCLUDED.assigned_worker, attachments=EXCLUDED.attachments,
                    deadline_at=EXCLUDED.deadline_at, deadline_action=EXCLUDED.deadline_action,
                    stale_notified=EXCLUDED.stale_notified, reap_count=EXCLUDED.reap_count,
                    callback_url=EXCLUDED.callback_url, external_ref=EXCLUDED.external_ref",
            )
            .bind(&t.id)
            .bind(&t.title)
            .bind(&t.prompt)
            .bind(t.status.as_str())
            .bind(res_text)
            .bind(err_text)
            .bind(t.retries as i32)
            .bind(t.created_at)
            .bind(t.finished_at)
            .bind(serde_json::to_string(&t.depends_on)?)
            .bind(&t.context)
            .bind(&t.claimed_by)
            .bind(t.heartbeat_at)
            .bind(t.priority)
            .bind(&t.idempotency_key)
            .bind(serde_json::to_string(&t.artifacts)?)
            .bind(serde_json::to_string(&t.required_capabilities)?)
            .bind(&t.role)
            .bind(&t.expected_output)
            .bind(&t.acceptance)
            .bind(serde_json::to_string(&t.budget)?)
            .bind(serde_json::to_string(&t.task_ledger)?)
            .bind(serde_json::to_string(&t.progress_ledger)?)
            .bind(t.stall_count as i32)
            .bind(t.input_request.as_ref().map(serde_json::to_string).transpose()?)
            .bind(t.updated_at)
            .bind(&t.claim_id)
            .bind(i32::from(t.notified))
            .bind(&t.created_by)
            .bind(i32::from(t.notification_recovery_pending))
            .bind(serde_json::to_string(&t.notification_delivered_channels)?)
            .bind(t.quota_yield_since)
            .bind(res_json)
            .bind(err_json)
            .bind(i32::from(t.notification_settled_no_channel))
            .bind(&t.assigned_worker)
            .bind(serde_json::to_string(&t.attachments)?)
            .bind(t.deadline_at)
            .bind(&t.deadline_action)
            .bind(i32::from(t.stale_notified))
            .bind(t.reap_count as i32)
            .bind(&t.callback_url)
            .bind(&t.external_ref)
            .execute(&mut *tx)
            .await?;
        }

        let worker_names: Vec<String> = q.workers.keys().cloned().collect();
        if worker_names.is_empty() {
            sqlx::query("DELETE FROM workers").execute(&mut *tx).await?;
        } else {
            sqlx::query("DELETE FROM workers WHERE name <> ALL($1)")
                .bind(&worker_names)
                .execute(&mut *tx)
                .await?;
        }
        for (name, card) in &q.workers {
            sqlx::query(
                "INSERT INTO workers(name, data) VALUES ($1, $2)
                 ON CONFLICT (name) DO UPDATE SET data = EXCLUDED.data",
            )
            .bind(name)
            .bind(serde_json::to_string(card)?)
            .execute(&mut *tx)
            .await?;
        }

        for ev in &q.events {
            sqlx::query(
                "INSERT INTO events(seq, ts, type, task_id, worker, detail)
                 VALUES ($1, $2, $3, $4, $5, $6)
                 ON CONFLICT (seq) DO NOTHING",
            )
            .bind(ev.seq as i64)
            .bind(ev.ts)
            .bind(&ev.event_type)
            .bind(&ev.task_id)
            .bind(&ev.worker)
            .bind(serde_json::to_string(&ev.detail)?)
            .execute(&mut *tx)
            .await?;
        }

        for key in &q.processed_key_order {
            sqlx::query("INSERT INTO processed_keys(key) VALUES ($1) ON CONFLICT DO NOTHING")
                .bind(key)
                .execute(&mut *tx)
                .await?;
        }

        tx.commit().await?;
        Ok(())
    }

    pub async fn get_setting(&self, key: &str) -> StoreResult<Option<String>> {
        let row = sqlx::query("SELECT value FROM hub_settings WHERE key = $1")
            .bind(key)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.and_then(|r| r.try_get::<String, _>(0).ok()))
    }

    pub async fn set_setting(&self, key: &str, value: &str) -> StoreResult<()> {
        sqlx::query(
            "INSERT INTO hub_settings(key, value) VALUES ($1, $2)
             ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value",
        )
        .bind(key)
        .bind(value)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn create_preauth(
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
        let caps_json = capabilities.as_ref().map(serde_json::to_string).transpose()?;

        sqlx::query(
            "INSERT INTO enroll_preauth(
                worker, capabilities, max_concurrency, created_at, expires_at,
                claimed_at, revoked_at, claim_code_hash
             ) VALUES ($1, $2, $3, $4, $5, NULL, NULL, $6)
             ON CONFLICT (worker) DO UPDATE SET
                capabilities=EXCLUDED.capabilities,
                max_concurrency=EXCLUDED.max_concurrency,
                created_at=EXCLUDED.created_at,
                expires_at=EXCLUDED.expires_at,
                claimed_at=NULL, revoked_at=NULL,
                claim_code_hash=EXCLUDED.claim_code_hash",
        )
        .bind(worker)
        .bind(caps_json)
        .bind(mc as i32)
        .bind(now)
        .bind(now + ttl_seconds)
        .bind(&code_hash)
        .execute(&self.pool)
        .await?;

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

    pub async fn claim_preauth(&self, worker: &str, claim_code: &str) -> StoreResult<Option<String>> {
        let now = now_ts();
        let row = sqlx::query(
            "SELECT capabilities, max_concurrency, expires_at, claimed_at, revoked_at, claim_code_hash
             FROM enroll_preauth WHERE worker = $1",
        )
        .bind(worker)
        .fetch_optional(&self.pool)
        .await?;

        let Some(r) = row else { return Ok(None) };
        let caps_json: Option<String> = r.try_get(0)?;
        let mc: i32 = r.try_get(1)?;
        let expires_at: f64 = r.try_get(2)?;
        let claimed_at: Option<f64> = r.try_get(3)?;
        let revoked_at: Option<f64> = r.try_get(4)?;
        let code_hash: Option<String> = r.try_get(5)?;

        if claimed_at.is_some() || revoked_at.is_some() || now > expires_at {
            return Ok(None);
        }
        let Some(expected_hash) = code_hash else {
            return Ok(None);
        };
        if !constant_time_eq(&expected_hash, &sha256_hex(claim_code.trim())) {
            return Ok(None);
        }

        let mut raw = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut raw);
        let token = hex::encode(raw);
        let token_hash = sha256_hex(&token);

        sqlx::query("UPDATE enroll_preauth SET claimed_at = $1 WHERE worker = $2")
            .bind(now)
            .bind(worker)
            .execute(&self.pool)
            .await?;
        sqlx::query(
            "INSERT INTO enroll_workers(worker, token_hash, capabilities, max_concurrency, enrolled_at, token_expires_at)
             VALUES ($1, $2, $3, $4, $5, NULL)
             ON CONFLICT (worker) DO UPDATE SET
                token_hash=EXCLUDED.token_hash, capabilities=EXCLUDED.capabilities,
                max_concurrency=EXCLUDED.max_concurrency, enrolled_at=EXCLUDED.enrolled_at",
        )
        .bind(worker)
        .bind(&token_hash)
        .bind(caps_json)
        .bind(floor_concurrency(mc.max(1) as u32) as i32)
        .bind(now)
        .execute(&self.pool)
        .await?;

        Ok(Some(token))
    }

    pub async fn lookup_enrolled_by_token(&self, token: &str) -> StoreResult<Option<EnrolledWorker>> {
        let hash = sha256_hex(token);
        let row = sqlx::query(
            "SELECT worker, token_hash, capabilities, max_concurrency, enrolled_at, token_expires_at
             FROM enroll_workers WHERE token_hash = $1",
        )
        .bind(&hash)
        .fetch_optional(&self.pool)
        .await?;
        let Some(r) = row else { return Ok(None) };
        let caps_s: Option<String> = r.try_get(2)?;
        let mc: i32 = r.try_get(3)?;
        Ok(Some(EnrolledWorker {
            worker: r.try_get(0)?,
            token_hash: r.try_get(1)?,
            capabilities: caps_s.and_then(|s| serde_json::from_str(&s).ok()),
            max_concurrency: floor_concurrency(mc.max(1) as u32),
            enrolled_at: r.try_get(4)?,
            token_expires_at: r.try_get(5)?,
        }))
    }

    pub async fn revoke_enrolled_worker(&self, worker: &str) -> StoreResult<bool> {
        let res = sqlx::query("DELETE FROM enroll_workers WHERE worker = $1")
            .bind(worker)
            .execute(&self.pool)
            .await?;
        sqlx::query("UPDATE enroll_preauth SET revoked_at = $1 WHERE worker = $2 AND revoked_at IS NULL")
            .bind(now_ts())
            .bind(worker)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    pub async fn revoke_preauth_only(&self, worker: &str) -> StoreResult<usize> {
        let res = sqlx::query(
            "UPDATE enroll_preauth SET revoked_at = $1 WHERE worker = $2 AND revoked_at IS NULL AND claimed_at IS NULL",
        )
        .bind(now_ts())
        .bind(worker)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() as usize)
    }

    pub async fn list_enrolled_workers(&self) -> StoreResult<Vec<EnrolledWorker>> {
        let rows = sqlx::query(
            "SELECT worker, token_hash, capabilities, max_concurrency, enrolled_at, token_expires_at
             FROM enroll_workers ORDER BY enrolled_at ASC",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut out = Vec::new();
        for r in rows {
            let caps_s: Option<String> = r.try_get(2)?;
            let mc: i32 = r.try_get(3)?;
            out.push(EnrolledWorker {
                worker: r.try_get(0)?,
                token_hash: r.try_get(1)?,
                capabilities: caps_s.and_then(|s| serde_json::from_str(&s).ok()),
                max_concurrency: floor_concurrency(mc.max(1) as u32),
                enrolled_at: r.try_get(4)?,
                token_expires_at: r.try_get(5)?,
            });
        }
        Ok(out)
    }

    pub async fn create_enroll_code(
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
        let caps_json = capabilities.as_ref().map(serde_json::to_string).transpose()?;

        sqlx::query(
            "UPDATE enroll_codes SET superseded_at = $1
             WHERE worker = $2 AND used_at IS NULL AND superseded_at IS NULL",
        )
        .bind(now)
        .bind(worker)
        .execute(&self.pool)
        .await?;
        sqlx::query(
            "INSERT INTO enroll_codes(code_hash, worker, capabilities, max_concurrency, created_at, expires_at)
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(&code_hash)
        .bind(worker)
        .bind(caps_json)
        .bind(mc as i32)
        .bind(now)
        .bind(expires_at)
        .execute(&self.pool)
        .await?;
        Ok((display_code, expires_at))
    }

    pub async fn redeem_enroll_code(&self, worker: &str, raw_code: &str) -> StoreResult<Option<String>> {
        let now = now_ts();
        let normalized: String = raw_code
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .map(|c| c.to_ascii_uppercase())
            .collect();
        let code_hash = sha256_hex(&normalized);

        let row = sqlx::query(
            "SELECT worker, capabilities, max_concurrency, expires_at, used_at, superseded_at
             FROM enroll_codes WHERE code_hash = $1",
        )
        .bind(&code_hash)
        .fetch_optional(&self.pool)
        .await?;
        let Some(r) = row else { return Ok(None) };
        let w: String = r.try_get(0)?;
        let caps_json: Option<String> = r.try_get(1)?;
        let mc: i32 = r.try_get(2)?;
        let expires_at: f64 = r.try_get(3)?;
        let used_at: Option<f64> = r.try_get(4)?;
        let superseded_at: Option<f64> = r.try_get(5)?;
        if w != worker || used_at.is_some() || superseded_at.is_some() || now > expires_at {
            return Ok(None);
        }

        let mut raw = [0u8; 32];
        rand::thread_rng().fill_bytes(&mut raw);
        let token = hex::encode(raw);
        let token_hash = sha256_hex(&token);

        sqlx::query("UPDATE enroll_codes SET used_at = $1 WHERE code_hash = $2")
            .bind(now)
            .bind(&code_hash)
            .execute(&self.pool)
            .await?;
        sqlx::query(
            "INSERT INTO enroll_workers(worker, token_hash, capabilities, max_concurrency, enrolled_at, token_expires_at)
             VALUES ($1, $2, $3, $4, $5, NULL)
             ON CONFLICT (worker) DO UPDATE SET
                token_hash=EXCLUDED.token_hash, capabilities=EXCLUDED.capabilities,
                max_concurrency=EXCLUDED.max_concurrency, enrolled_at=EXCLUDED.enrolled_at",
        )
        .bind(worker)
        .bind(&token_hash)
        .bind(caps_json)
        .bind(floor_concurrency(mc.max(1) as u32) as i32)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(Some(token))
    }

    pub async fn get_client_config(&self) -> StoreResult<Option<ClientConfig>> {
        let row = sqlx::query(
            "SELECT version, hub_url, poll_seconds, updated_at FROM client_config WHERE id = 1",
        )
        .fetch_optional(&self.pool)
        .await?;
        let Some(r) = row else { return Ok(None) };
        Ok(Some(ClientConfig {
            version: r.try_get(0)?,
            hub_url: r.try_get(1)?,
            poll_seconds: r.try_get(2)?,
            updated_at: r.try_get(3)?,
        }))
    }

    pub async fn update_client_config(&self, hub_url: &str, poll_seconds: i64) -> StoreResult<ClientConfig> {
        let now = now_ts();
        let next_ver = self.get_client_config().await?.map(|c| c.version + 1).unwrap_or(1);
        let ps = poll_seconds.max(5);
        sqlx::query(
            "INSERT INTO client_config(id, version, hub_url, poll_seconds, updated_at)
             VALUES (1, $1, $2, $3, $4)
             ON CONFLICT (id) DO UPDATE SET
                version=EXCLUDED.version, hub_url=EXCLUDED.hub_url,
                poll_seconds=EXCLUDED.poll_seconds, updated_at=EXCLUDED.updated_at",
        )
        .bind(next_ver)
        .bind(hub_url)
        .bind(ps)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(ClientConfig {
            version: next_ver,
            hub_url: hub_url.to_string(),
            poll_seconds: ps,
            updated_at: now,
        })
    }

    pub async fn post_chat_message(&self, msg: &ChatMessage) -> StoreResult<ChatMessage> {
        sqlx::query(
            "INSERT INTO chat_messages(id, thread_id, ts, sender, data) VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(&msg.id)
        .bind(&msg.thread_id)
        .bind(msg.ts)
        .bind(&msg.sender)
        .bind(serde_json::to_string(msg)?)
        .execute(&self.pool)
        .await?;
        Ok(msg.clone())
    }

    pub async fn post_chat(&self, sender: &str, to: &str, body: &str, thread_id: &str) -> StoreResult<ChatMessage> {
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
        self.post_chat_message(&msg).await
    }

    pub async fn list_chat_messages(&self, limit: usize) -> StoreResult<Vec<ChatMessage>> {
        let rows = sqlx::query("SELECT data FROM chat_messages ORDER BY ts DESC LIMIT $1")
            .bind(limit as i64)
            .fetch_all(&self.pool)
            .await?;
        let mut out = Vec::new();
        for r in rows {
            if let Ok(m) = serde_json::from_str::<ChatMessage>(&r.try_get::<String, _>(0)?) {
                out.push(m);
            }
        }
        out.reverse();
        Ok(out)
    }

    pub async fn mark_chat_read(&self, message_ids: &[String], reader: &str) -> StoreResult<usize> {
        let mut updated = 0;
        for mid in message_ids {
            let row = sqlx::query("SELECT data FROM chat_messages WHERE id = $1")
                .bind(mid)
                .fetch_optional(&self.pool)
                .await?;
            if let Some(r) = row {
                if let Ok(mut msg) = serde_json::from_str::<ChatMessage>(&r.try_get::<String, _>(0)?) {
                    if !msg.read_by.iter().any(|x| x == reader) {
                        msg.read_by.push(reader.to_string());
                        sqlx::query("UPDATE chat_messages SET data = $1 WHERE id = $2")
                            .bind(serde_json::to_string(&msg)?)
                            .bind(mid)
                            .execute(&self.pool)
                            .await?;
                        updated += 1;
                    }
                }
            }
        }
        Ok(updated)
    }

    pub async fn create_thread(&self, title: &str, created_by: &str, mut members: Vec<String>) -> StoreResult<ChatThread> {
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
        sqlx::query("INSERT INTO chat_threads(id, data) VALUES ($1, $2)")
            .bind(&id)
            .bind(serde_json::to_string(&thread)?)
            .execute(&self.pool)
            .await?;
        Ok(thread)
    }

    pub async fn list_threads(&self) -> StoreResult<Vec<ChatThread>> {
        let rows = sqlx::query("SELECT data FROM chat_threads")
            .fetch_all(&self.pool)
            .await?;
        let mut out = Vec::new();
        for r in rows {
            if let Ok(t) = serde_json::from_str::<ChatThread>(&r.try_get::<String, _>(0)?) {
                out.push(t);
            }
        }
        Ok(out)
    }

    pub async fn join_thread(&self, thread_id: &str, member: &str) -> StoreResult<Option<ChatThread>> {
        self.join_thread_members(thread_id, &[member.to_string()]).await
    }

    pub async fn join_thread_members(&self, thread_id: &str, members: &[String]) -> StoreResult<Option<ChatThread>> {
        let row = sqlx::query("SELECT data FROM chat_threads WHERE id = $1")
            .bind(thread_id)
            .fetch_optional(&self.pool)
            .await?;
        let Some(r) = row else { return Ok(None) };
        let mut thread: ChatThread = serde_json::from_str(&r.try_get::<String, _>(0)?)?;
        let mut changed = false;
        for member in members {
            if !member.is_empty() && !thread.members.iter().any(|m| m == member) {
                thread.members.push(member.clone());
                changed = true;
            }
        }
        if changed {
            sqlx::query("UPDATE chat_threads SET data = $1 WHERE id = $2")
                .bind(serde_json::to_string(&thread)?)
                .bind(thread_id)
                .execute(&self.pool)
                .await?;
        }
        Ok(Some(thread))
    }

    pub async fn put_file(&self, file: &HubFile) -> StoreResult<()> {
        sqlx::query(
            "INSERT INTO hub_files(id, name, size, data) VALUES ($1, $2, $3, $4)
             ON CONFLICT (id) DO UPDATE SET name=EXCLUDED.name, size=EXCLUDED.size, data=EXCLUDED.data",
        )
        .bind(&file.id)
        .bind(&file.name)
        .bind(file.size as i64)
        .bind(serde_json::to_string(file)?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn get_file(&self, id: &str) -> StoreResult<Option<HubFile>> {
        let row = sqlx::query("SELECT data FROM hub_files WHERE id = $1")
            .bind(id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.and_then(|r| serde_json::from_str(&r.try_get::<String, _>(0).ok()?).ok()))
    }

    pub async fn delete_file(&self, id: &str) -> StoreResult<bool> {
        let res = sqlx::query("DELETE FROM hub_files WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    pub async fn list_locks(&self) -> StoreResult<Vec<ResourceLock>> {
        let now = now_ts();
        sqlx::query("DELETE FROM resource_locks WHERE expires_at <= $1")
            .bind(now)
            .execute(&self.pool)
            .await?;
        let rows = sqlx::query(
            "SELECT resource, worker, task_id, claimed_at, expires_at FROM resource_locks",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut out = Vec::new();
        for r in rows {
            out.push(ResourceLock {
                resource: r.try_get(0)?,
                worker: r.try_get(1)?,
                task_id: r.try_get(2)?,
                claimed_at: r.try_get(3)?,
                expires_at: r.try_get(4)?,
            });
        }
        Ok(out)
    }

    pub async fn claim_lock(
        &self,
        resource: &str,
        worker: &str,
        task_id: &str,
        ttl_sec: f64,
    ) -> StoreResult<Result<ResourceLock, ResourceLock>> {
        let now = now_ts();
        sqlx::query("DELETE FROM resource_locks WHERE expires_at <= $1")
            .bind(now)
            .execute(&self.pool)
            .await?;
        let existing = sqlx::query(
            "SELECT resource, worker, task_id, claimed_at, expires_at
             FROM resource_locks WHERE resource = $1",
        )
        .bind(resource)
        .fetch_optional(&self.pool)
        .await?;
        if let Some(r) = existing {
            let lock = ResourceLock {
                resource: r.try_get(0)?,
                worker: r.try_get(1)?,
                task_id: r.try_get(2)?,
                claimed_at: r.try_get(3)?,
                expires_at: r.try_get(4)?,
            };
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
        sqlx::query(
            "INSERT INTO resource_locks(resource, worker, task_id, claimed_at, expires_at)
             VALUES ($1, $2, $3, $4, $5)
             ON CONFLICT (resource) DO UPDATE SET
                worker=EXCLUDED.worker, task_id=EXCLUDED.task_id,
                claimed_at=EXCLUDED.claimed_at, expires_at=EXCLUDED.expires_at",
        )
        .bind(&lock.resource)
        .bind(&lock.worker)
        .bind(&lock.task_id)
        .bind(lock.claimed_at)
        .bind(lock.expires_at)
        .execute(&self.pool)
        .await?;
        Ok(Ok(lock))
    }

    pub async fn release_lock(&self, resource: &str, worker: &str, force: bool) -> StoreResult<bool> {
        let now = now_ts();
        sqlx::query("DELETE FROM resource_locks WHERE expires_at <= $1")
            .bind(now)
            .execute(&self.pool)
            .await?;
        let res = if force {
            sqlx::query("DELETE FROM resource_locks WHERE resource = $1")
                .bind(resource)
                .execute(&self.pool)
                .await?
        } else {
            sqlx::query("DELETE FROM resource_locks WHERE resource = $1 AND worker = $2")
                .bind(resource)
                .bind(worker)
                .execute(&self.pool)
                .await?
        };
        Ok(res.rows_affected() > 0)
    }

    pub async fn release_all_locks(&self, worker: &str) -> StoreResult<usize> {
        let res = sqlx::query("DELETE FROM resource_locks WHERE worker = $1")
            .bind(worker)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() as usize)
    }

    pub async fn create_schedule(&self, rec: &ScheduleRecord) -> StoreResult<()> {
        sqlx::query(
            "INSERT INTO schedules(id, data) VALUES ($1, $2)
             ON CONFLICT (id) DO UPDATE SET data = EXCLUDED.data",
        )
        .bind(&rec.id)
        .bind(serde_json::to_string(rec)?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn list_schedules(&self) -> StoreResult<Vec<ScheduleRecord>> {
        let rows = sqlx::query("SELECT data FROM schedules")
            .fetch_all(&self.pool)
            .await?;
        let mut out = Vec::new();
        for r in rows {
            if let Ok(s) = serde_json::from_str::<ScheduleRecord>(&r.try_get::<String, _>(0)?) {
                out.push(s);
            }
        }
        Ok(out)
    }

    pub async fn delete_schedule(&self, id: &str) -> StoreResult<bool> {
        let res = sqlx::query("DELETE FROM schedules WHERE id = $1")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    pub async fn list_auth_requests(&self) -> StoreResult<Vec<AuthRequest>> {
        let raw = self.get_setting("auth_requests_v1").await?;
        Ok(raw
            .and_then(|s| serde_json::from_str::<Vec<AuthRequest>>(&s).ok())
            .unwrap_or_default())
    }

    pub async fn create_auth_request(
        &self,
        site: &str,
        worker: &str,
        task_id: &str,
    ) -> StoreResult<(AuthRequest, bool)> {
        let mut list = self.list_auth_requests().await?;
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
        self.set_setting("auth_requests_v1", &serde_json::to_string(&list)?)
            .await?;
        Ok((rec, false))
    }

    pub async fn approve_auth_request(&self, request_id: &str) -> StoreResult<Option<AuthRequest>> {
        let mut list = self.list_auth_requests().await?;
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
            self.set_setting("auth_requests_v1", &serde_json::to_string(&list)?)
                .await?;
        }
        Ok(found)
    }

    pub async fn put_pubkey(&self, worker: &str, data: &Value) -> StoreResult<()> {
        sqlx::query(
            "INSERT INTO hub_pubkeys(worker, data) VALUES ($1, $2)
             ON CONFLICT (worker) DO UPDATE SET data = EXCLUDED.data",
        )
        .bind(worker)
        .bind(serde_json::to_string(data)?)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn get_pubkey(&self, worker: &str) -> StoreResult<Option<Value>> {
        let row = sqlx::query("SELECT data FROM hub_pubkeys WHERE worker = $1")
            .bind(worker)
            .fetch_optional(&self.pool)
            .await?;
        Ok(row.and_then(|r| serde_json::from_str(&r.try_get::<String, _>(0).ok()?).ok()))
    }

    pub async fn list_pubkeys(&self) -> StoreResult<Vec<(String, Value)>> {
        let rows = sqlx::query("SELECT worker, data FROM hub_pubkeys ORDER BY worker ASC")
            .fetch_all(&self.pool)
            .await?;
        let mut out = Vec::new();
        for r in rows {
            let w: String = r.try_get(0)?;
            let s: String = r.try_get(1)?;
            if let Ok(v) = serde_json::from_str::<Value>(&s) {
                out.push((w, v));
            }
        }
        Ok(out)
    }

    pub async fn peek_secret_raw(&self, id: &str) -> StoreResult<Option<SealedSecret>> {
        let row = sqlx::query(
            "SELECT sender, recipient, expires_at, data FROM hub_secrets WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(r) = row else { return Ok(None) };
        let sender: String = r.try_get(0)?;
        let recipient: String = r.try_get(1)?;
        let expires_at: f64 = r.try_get(2)?;
        let data_s: String = r.try_get(3)?;
        Ok(Some(SealedSecret {
            id: id.to_string(),
            sender,
            recipient,
            expires_at,
            data: serde_json::from_str(&data_s).unwrap_or_else(|_| json!({})),
        }))
    }

    pub async fn put_secret(
        &self,
        sender: &str,
        recipient: &str,
        expires_at: f64,
        data: &Value,
    ) -> StoreResult<SealedSecret> {
        let mut raw = [0u8; 16];
        rand::thread_rng().fill_bytes(&mut raw);
        let id = hex::encode(raw);
        sqlx::query(
            "INSERT INTO hub_secrets(id, sender, recipient, expires_at, data)
             VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(&id)
        .bind(sender)
        .bind(recipient)
        .bind(expires_at)
        .bind(serde_json::to_string(data)?)
        .execute(&self.pool)
        .await?;
        Ok(SealedSecret {
            id,
            sender: sender.to_string(),
            recipient: recipient.to_string(),
            expires_at,
            data: data.clone(),
        })
    }

    pub async fn take_secret(
        &self,
        id: &str,
        recipient: &str,
        burn: bool,
    ) -> StoreResult<Option<SealedSecret>> {
        sqlx::query("DELETE FROM hub_secrets WHERE expires_at <= $1")
            .bind(now_ts())
            .execute(&self.pool)
            .await?;
        let row = sqlx::query(
            "SELECT sender, recipient, expires_at, data FROM hub_secrets WHERE id = $1",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(r) = row else { return Ok(None) };
        let sender: String = r.try_get(0)?;
        let rec: String = r.try_get(1)?;
        let expires_at: f64 = r.try_get(2)?;
        let data_s: String = r.try_get(3)?;
        if rec != recipient {
            return Ok(None);
        }
        if burn {
            sqlx::query("DELETE FROM hub_secrets WHERE id = $1")
                .bind(id)
                .execute(&self.pool)
                .await?;
        }
        Ok(Some(SealedSecret {
            id: id.to_string(),
            sender,
            recipient: rec,
            expires_at,
            data: serde_json::from_str(&data_s).unwrap_or_else(|_| json!({})),
        }))
    }

    pub async fn list_secrets_for(&self, recipient: &str) -> StoreResult<Vec<Value>> {
        sqlx::query("DELETE FROM hub_secrets WHERE expires_at <= $1")
            .bind(now_ts())
            .execute(&self.pool)
            .await?;
        let rows = sqlx::query(
            "SELECT id, sender, recipient, expires_at, data FROM hub_secrets
             WHERE recipient = $1 OR sender = $1",
        )
        .bind(recipient)
        .fetch_all(&self.pool)
        .await?;
        let mut out = Vec::new();
        for r in rows {
            let data_s: String = r.try_get(4)?;
            let data: Value = serde_json::from_str(&data_s).unwrap_or_else(|_| json!({}));
            out.push(json!({
                "id": r.try_get::<String, _>(0)?,
                "sender": r.try_get::<String, _>(1)?,
                "recipient": r.try_get::<String, _>(2)?,
                "expires_at": r.try_get::<f64, _>(3)?,
                "label": data.get("label").cloned().unwrap_or(Value::String(String::new())),
            }));
        }
        Ok(out)
    }

    pub async fn delete_secret(&self, id: &str, actor: &str, is_owner: bool) -> StoreResult<bool> {
        let res = if is_owner {
            sqlx::query("DELETE FROM hub_secrets WHERE id = $1")
                .bind(id)
                .execute(&self.pool)
                .await?
        } else {
            sqlx::query("DELETE FROM hub_secrets WHERE id = $1 AND (sender = $2 OR recipient = $2)")
                .bind(id)
                .bind(actor)
                .execute(&self.pool)
                .await?
        };
        Ok(res.rows_affected() > 0)
    }

    // ===== muse_accounts (CRUD + API quota/balance sync) =====

    pub async fn list_accounts(&self) -> StoreResult<Vec<MuseAccount>> {
        let rows = sqlx::query(
            "SELECT data FROM muse_accounts ORDER BY code_name ASC, updated_at DESC",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut out = Vec::new();
        for r in rows {
            let s: String = r.try_get(0)?;
            if let Ok(acc) = serde_json::from_str::<MuseAccount>(&s) {
                out.push(acc);
            }
        }
        Ok(out)
    }

    pub async fn next_account_code(&self) -> StoreResult<String> {
        let rows = sqlx::query("SELECT code_name FROM muse_accounts WHERE code_name LIKE 'MUS-%'")
            .fetch_all(&self.pool)
            .await?;
        let mut max_num: u64 = 0;
        for r in rows {
            if let Ok(code) = r.try_get::<String, _>(0) {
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

    pub async fn get_account(&self, id_or_code: &str) -> StoreResult<Option<MuseAccount>> {
        let row = sqlx::query(
            "SELECT data FROM muse_accounts
             WHERE id = $1 OR code_name = $1 OR LOWER(email) = LOWER($1)
             LIMIT 1",
        )
        .bind(id_or_code)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.and_then(|r| {
            let s: String = r.try_get(0).ok()?;
            serde_json::from_str::<MuseAccount>(&s).ok()
        }))
    }

    pub async fn create_account(&self, acc: &MuseAccount) -> StoreResult<()> {
        let data = serde_json::to_string(acc)?;
        sqlx::query(
            "INSERT INTO muse_accounts(id, code_name, email, country, data, updated_at)
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(&acc.id)
        .bind(&acc.code_name)
        .bind(&acc.email)
        .bind(&acc.country)
        .bind(&data)
        .bind(acc.updated_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    pub async fn update_account(&self, acc: &MuseAccount) -> StoreResult<bool> {
        let data = serde_json::to_string(acc)?;
        let res = sqlx::query(
            "UPDATE muse_accounts
             SET code_name = $2, email = $3, country = $4, data = $5, updated_at = $6
             WHERE id = $1",
        )
        .bind(&acc.id)
        .bind(&acc.code_name)
        .bind(&acc.email)
        .bind(&acc.country)
        .bind(&data)
        .bind(acc.updated_at)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    pub async fn delete_account(&self, id_or_code: &str) -> StoreResult<bool> {
        let res = sqlx::query("DELETE FROM muse_accounts WHERE id = $1 OR code_name = $1")
            .bind(id_or_code)
            .execute(&self.pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    /// 按长期令牌哈希查找未过期且未禁用的 Muse 账户。
    pub async fn lookup_account_by_token(&self, raw_token: &str) -> StoreResult<Option<MuseAccount>> {
        let hash = sha256_hex(raw_token);
        let now = now_ts();
        for acc in self.list_accounts().await? {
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

    pub async fn update_account_quota(
        &self,
        identifier: &str,
        upd: AccountQuotaUpdate,
    ) -> StoreResult<Option<MuseAccount>> {
        let Some(mut acc) = self.get_account(identifier).await? else {
            return Ok(None);
        };
        acc.apply_quota_update(upd, now_ts());
        self.update_account(&acc).await?;
        Ok(Some(acc))
    }
}

fn parse_opt_val(json_col: Option<String>, text_col: Option<String>) -> Option<Value> {
    if let Some(j) = json_col {
        if !j.is_empty() {
            if let Ok(v) = serde_json::from_str(&j) {
                return Some(v);
            }
        }
    }
    text_col.map(Value::String)
}

fn encode_opt_val(val: &Option<Value>) -> (Option<String>, Option<String>) {
    match val {
        None => (None, None),
        Some(Value::String(s)) => (Some(s.clone()), Some(serde_json::to_string(s).unwrap())),
        Some(other) => {
            let j = serde_json::to_string(other).unwrap_or_default();
            (Some(j.clone()), Some(j))
        }
    }
}
