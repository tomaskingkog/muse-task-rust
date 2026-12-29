//! SQLite Schema 定义与迁移（共 18 张表 + 辅助表）。

use rusqlite::Connection;

use crate::error::StoreResult;

pub const CORE_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS tasks(
    id TEXT PRIMARY KEY,
    title TEXT,
    prompt TEXT,
    status TEXT,
    result TEXT,
    error TEXT,
    retries INTEGER,
    created_at REAL,
    finished_at REAL,
    depends_on TEXT,
    context TEXT,
    claimed_by TEXT,
    heartbeat_at REAL,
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
    updated_at REAL DEFAULT 0,
    claim_id TEXT DEFAULT '',
    notified INTEGER DEFAULT 0,
    created_by TEXT DEFAULT '',
    notification_recovery_pending INTEGER DEFAULT 0,
    notification_delivered_channels TEXT DEFAULT '[]',
    quota_yield_since REAL,
    result_json TEXT,
    error_json TEXT,
    notification_settled_no_channel INTEGER DEFAULT 0,
    assigned_worker TEXT DEFAULT '',
    attachments TEXT DEFAULT '[]',
    deadline_at REAL,
    deadline_action TEXT DEFAULT '',
    stale_notified INTEGER DEFAULT 0,
    reap_count INTEGER DEFAULT 0,
    callback_url TEXT DEFAULT '',
    external_ref TEXT DEFAULT ''
);

CREATE TABLE IF NOT EXISTS workers(
    name TEXT PRIMARY KEY,
    data TEXT
);

CREATE TABLE IF NOT EXISTS events(
    seq INTEGER PRIMARY KEY,
    ts REAL,
    type TEXT,
    task_id TEXT,
    worker TEXT,
    detail TEXT
);

CREATE TABLE IF NOT EXISTS processed_keys(
    key TEXT PRIMARY KEY
);

CREATE TABLE IF NOT EXISTS processed_key_meta(
    key TEXT PRIMARY KEY,
    seq INTEGER,
    task_id TEXT DEFAULT '',
    worker TEXT DEFAULT ''
);

CREATE TABLE IF NOT EXISTS notification_delivered_channel_meta(
    task_id TEXT PRIMARY KEY,
    channels TEXT DEFAULT '[]'
);

CREATE TABLE IF NOT EXISTS task_value_meta(
    task_id TEXT PRIMARY KEY,
    result_json TEXT,
    error_json TEXT,
    result_version TEXT,
    error_version TEXT
);

CREATE TABLE IF NOT EXISTS chat_threads(
    id TEXT PRIMARY KEY,
    data TEXT
);

CREATE TABLE IF NOT EXISTS chat_messages(
    id TEXT PRIMARY KEY,
    thread_id TEXT DEFAULT '',
    ts REAL DEFAULT 0,
    sender TEXT DEFAULT '',
    data TEXT
);

CREATE TABLE IF NOT EXISTS hub_files(
    id TEXT PRIMARY KEY,
    name TEXT DEFAULT '',
    size INTEGER DEFAULT 0,
    data TEXT
);

CREATE TABLE IF NOT EXISTS hub_pubkeys(
    worker TEXT PRIMARY KEY,
    data TEXT
);

CREATE TABLE IF NOT EXISTS hub_secrets(
    id TEXT PRIMARY KEY,
    sender TEXT DEFAULT '',
    recipient TEXT DEFAULT '',
    expires_at REAL DEFAULT 0,
    data TEXT
);

CREATE TABLE IF NOT EXISTS enroll_codes(
    code_hash TEXT PRIMARY KEY,
    worker TEXT NOT NULL,
    capabilities TEXT,
    max_concurrency INTEGER NOT NULL,
    created_at REAL NOT NULL,
    expires_at REAL NOT NULL,
    used_at REAL,
    superseded_at REAL
);

CREATE TABLE IF NOT EXISTS client_config(
    id INTEGER PRIMARY KEY CHECK(id=1),
    version INTEGER NOT NULL,
    hub_url TEXT NOT NULL,
    poll_seconds INTEGER NOT NULL,
    updated_at REAL NOT NULL
);

CREATE TABLE IF NOT EXISTS enroll_workers(
    worker TEXT PRIMARY KEY,
    token_hash TEXT NOT NULL UNIQUE,
    capabilities TEXT,
    max_concurrency INTEGER NOT NULL,
    enrolled_at REAL NOT NULL,
    token_expires_at REAL
);

CREATE TABLE IF NOT EXISTS enroll_preauth(
    worker TEXT PRIMARY KEY,
    capabilities TEXT,
    max_concurrency INTEGER NOT NULL,
    created_at REAL NOT NULL,
    expires_at REAL NOT NULL,
    claimed_at REAL,
    revoked_at REAL,
    claim_code_hash TEXT
);

CREATE TABLE IF NOT EXISTS resource_locks(
    resource TEXT PRIMARY KEY,
    worker TEXT,
    task_id TEXT DEFAULT '',
    claimed_at REAL,
    expires_at REAL
);

CREATE TABLE IF NOT EXISTS schedules(
    id TEXT PRIMARY KEY,
    data TEXT
);

CREATE TABLE IF NOT EXISTS hub_settings(
    key TEXT PRIMARY KEY,
    value TEXT
);

CREATE TABLE IF NOT EXISTS claim_idempotency(
    key TEXT PRIMARY KEY,
    worker TEXT NOT NULL,
    task_id TEXT DEFAULT '',
    created_at REAL NOT NULL
);

CREATE TABLE IF NOT EXISTS muse_accounts(
    id TEXT PRIMARY KEY,
    code_name TEXT NOT NULL UNIQUE,
    email TEXT NOT NULL DEFAULT '',
    country TEXT NOT NULL DEFAULT '',
    data TEXT NOT NULL,
    updated_at REAL NOT NULL DEFAULT 0
);

CREATE UNIQUE INDEX IF NOT EXISTS idx_muse_accounts_email_unique
    ON muse_accounts(LOWER(email)) WHERE email <> '';
"#;

pub fn init_schema(conn: &Connection) -> StoreResult<()> {
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;
         PRAGMA synchronous=NORMAL;
         PRAGMA busy_timeout=5000;",
    )?;
    conn.execute_batch(CORE_SCHEMA)?;
    ensure_task_columns(conn)?;
    Ok(())
}

/// 兼容历史数据库结构，按需补齐缺失列。
fn ensure_task_columns(conn: &Connection) -> StoreResult<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(tasks)")?;
    let existing: std::collections::HashSet<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .filter_map(Result::ok)
        .collect();

    let needed: &[(&str, &str)] = &[
        ("assigned_worker", "TEXT DEFAULT ''"),
        ("attachments", "TEXT DEFAULT '[]'"),
        ("deadline_at", "REAL"),
        ("deadline_action", "TEXT DEFAULT ''"),
        ("stale_notified", "INTEGER DEFAULT 0"),
        ("reap_count", "INTEGER DEFAULT 0"),
        ("result_json", "TEXT"),
        ("error_json", "TEXT"),
        ("quota_yield_since", "REAL"),
        ("notification_delivered_channels", "TEXT DEFAULT '[]'"),
        ("notification_recovery_pending", "INTEGER DEFAULT 0"),
        ("notification_settled_no_channel", "INTEGER DEFAULT 0"),
        ("callback_url", "TEXT DEFAULT ''"),
        ("external_ref", "TEXT DEFAULT ''"),
    ];

    for (col, ddl) in needed {
        if !existing.contains(*col) {
            let sql = format!("ALTER TABLE tasks ADD COLUMN {col} {ddl}");
            conn.execute(&sql, [])?;
        }
    }
    Ok(())
}
