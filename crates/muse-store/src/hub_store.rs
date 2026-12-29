//! 统一双引擎存储门面：根据 `DATABASE_URL` 自动路由 PostgreSQL 或 SQLite。

use std::path::Path;
use std::sync::Mutex;

use muse_core::TaskQueue;
use serde_json::Value;

use crate::error::{StoreError, StoreResult};
use crate::pg::PgStore;
use crate::store::{
    AccountQuotaUpdate, AuthRequest, ChatMessage, ChatThread, ClientConfig, EnrolledWorker,
    HubFile, MuseAccount, PreauthEntry, ResourceLock, ScheduleRecord, SealedSecret, SqliteStore,
};

pub enum HubStore {
    Sqlite(Mutex<SqliteStore>),
    Postgres(PgStore),
}

impl HubStore {
    pub fn open_sqlite<P: AsRef<Path>>(path: P) -> StoreResult<Self> {
        Ok(Self::Sqlite(Mutex::new(SqliteStore::open(path)?)))
    }

    pub fn open_in_memory() -> StoreResult<Self> {
        Ok(Self::Sqlite(Mutex::new(SqliteStore::open_in_memory()?)))
    }

    pub async fn open_postgres(database_url: &str) -> StoreResult<Self> {
        Ok(Self::Postgres(PgStore::connect(database_url).await?))
    }

    pub fn engine_name(&self) -> &'static str {
        match self {
            Self::Sqlite(_) => "sqlite",
            Self::Postgres(_) => "postgresql",
        }
    }

    fn lock_sqlite(m: &Mutex<SqliteStore>) -> StoreResult<std::sync::MutexGuard<'_, SqliteStore>> {
        m.lock()
            .map_err(|_| StoreError::InvalidData("sqlite mutex poisoned".into()))
    }

    pub async fn load_queue(&self) -> StoreResult<TaskQueue> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.load_queue(),
            Self::Postgres(p) => p.load_queue().await,
        }
    }

    pub async fn save_queue(&mut self, q: &TaskQueue) -> StoreResult<()> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.save_queue(q),
            Self::Postgres(p) => p.save_queue(q).await,
        }
    }

    pub async fn get_setting(&self, key: &str) -> StoreResult<Option<String>> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.get_setting(key),
            Self::Postgres(p) => p.get_setting(key).await,
        }
    }

    pub async fn set_setting(&self, key: &str, value: &str) -> StoreResult<()> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.set_setting(key, value),
            Self::Postgres(p) => p.set_setting(key, value).await,
        }
    }

    pub async fn create_preauth(
        &self,
        worker: &str,
        capabilities: Option<Vec<String>>,
        max_concurrency: u32,
        ttl_seconds: f64,
    ) -> StoreResult<(PreauthEntry, String)> {
        match self {
            Self::Sqlite(s) => {
                Self::lock_sqlite(s)?.create_preauth(worker, capabilities, max_concurrency, ttl_seconds)
            }
            Self::Postgres(p) => {
                p.create_preauth(worker, capabilities, max_concurrency, ttl_seconds)
                    .await
            }
        }
    }

    pub async fn claim_preauth(&self, worker: &str, claim_code: &str) -> StoreResult<Option<String>> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.claim_preauth(worker, claim_code),
            Self::Postgres(p) => p.claim_preauth(worker, claim_code).await,
        }
    }

    pub async fn lookup_enrolled_by_token(&self, token: &str) -> StoreResult<Option<EnrolledWorker>> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.lookup_enrolled_by_token(token),
            Self::Postgres(p) => p.lookup_enrolled_by_token(token).await,
        }
    }

    pub async fn revoke_enrolled_worker(&self, worker: &str) -> StoreResult<bool> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.revoke_enrolled_worker(worker),
            Self::Postgres(p) => p.revoke_enrolled_worker(worker).await,
        }
    }

    pub async fn revoke_preauth_only(&self, worker: &str) -> StoreResult<usize> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.revoke_preauth_only(worker),
            Self::Postgres(p) => p.revoke_preauth_only(worker).await,
        }
    }

    pub async fn list_enrolled_workers(&self) -> StoreResult<Vec<EnrolledWorker>> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.list_enrolled_workers(),
            Self::Postgres(p) => p.list_enrolled_workers().await,
        }
    }

    pub async fn create_enroll_code(
        &self,
        worker: &str,
        capabilities: Option<Vec<String>>,
        max_concurrency: u32,
        ttl_seconds: f64,
    ) -> StoreResult<(String, f64)> {
        match self {
            Self::Sqlite(s) => {
                Self::lock_sqlite(s)?.create_enroll_code(worker, capabilities, max_concurrency, ttl_seconds)
            }
            Self::Postgres(p) => {
                p.create_enroll_code(worker, capabilities, max_concurrency, ttl_seconds)
                    .await
            }
        }
    }

    pub async fn redeem_enroll_code(&self, worker: &str, raw_code: &str) -> StoreResult<Option<String>> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.redeem_enroll_code(worker, raw_code),
            Self::Postgres(p) => p.redeem_enroll_code(worker, raw_code).await,
        }
    }

    pub async fn get_client_config(&self) -> StoreResult<Option<ClientConfig>> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.get_client_config(),
            Self::Postgres(p) => p.get_client_config().await,
        }
    }

    pub async fn update_client_config(&self, hub_url: &str, poll_seconds: i64) -> StoreResult<ClientConfig> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.update_client_config(hub_url, poll_seconds),
            Self::Postgres(p) => p.update_client_config(hub_url, poll_seconds).await,
        }
    }

    pub async fn post_chat_message(&self, msg: &ChatMessage) -> StoreResult<ChatMessage> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.post_chat_message(msg),
            Self::Postgres(p) => p.post_chat_message(msg).await,
        }
    }

    pub async fn post_chat(&self, sender: &str, to: &str, body: &str, thread_id: &str) -> StoreResult<ChatMessage> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.post_chat(sender, to, body, thread_id),
            Self::Postgres(p) => p.post_chat(sender, to, body, thread_id).await,
        }
    }

    pub async fn list_chat_messages(&self, limit: usize) -> StoreResult<Vec<ChatMessage>> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.list_chat_messages(limit),
            Self::Postgres(p) => p.list_chat_messages(limit).await,
        }
    }

    pub async fn mark_chat_read(&self, message_ids: &[String], reader: &str) -> StoreResult<usize> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.mark_chat_read(message_ids, reader),
            Self::Postgres(p) => p.mark_chat_read(message_ids, reader).await,
        }
    }

    pub async fn create_thread(&self, title: &str, created_by: &str, members: Vec<String>) -> StoreResult<ChatThread> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.create_thread(title, created_by, members),
            Self::Postgres(p) => p.create_thread(title, created_by, members).await,
        }
    }

    pub async fn list_threads(&self) -> StoreResult<Vec<ChatThread>> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.list_threads(),
            Self::Postgres(p) => p.list_threads().await,
        }
    }

    pub async fn join_thread(&self, thread_id: &str, member: &str) -> StoreResult<Option<ChatThread>> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.join_thread(thread_id, member),
            Self::Postgres(p) => p.join_thread(thread_id, member).await,
        }
    }

    pub async fn join_thread_members(&self, thread_id: &str, members: &[String]) -> StoreResult<Option<ChatThread>> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.join_thread_members(thread_id, members),
            Self::Postgres(p) => p.join_thread_members(thread_id, members).await,
        }
    }

    pub async fn put_file(&self, file: &HubFile) -> StoreResult<()> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.put_file(file),
            Self::Postgres(p) => p.put_file(file).await,
        }
    }

    pub async fn get_file(&self, id: &str) -> StoreResult<Option<HubFile>> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.get_file(id),
            Self::Postgres(p) => p.get_file(id).await,
        }
    }

    pub async fn delete_file(&self, id: &str) -> StoreResult<bool> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.delete_file(id),
            Self::Postgres(p) => p.delete_file(id).await,
        }
    }

    pub async fn list_locks(&self) -> StoreResult<Vec<ResourceLock>> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.list_locks(),
            Self::Postgres(p) => p.list_locks().await,
        }
    }

    pub async fn claim_lock(
        &self,
        resource: &str,
        worker: &str,
        task_id: &str,
        ttl_sec: f64,
    ) -> StoreResult<Result<ResourceLock, ResourceLock>> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.claim_lock(resource, worker, task_id, ttl_sec),
            Self::Postgres(p) => p.claim_lock(resource, worker, task_id, ttl_sec).await,
        }
    }

    pub async fn release_lock(&self, resource: &str, worker: &str, force: bool) -> StoreResult<bool> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.release_lock(resource, worker, force),
            Self::Postgres(p) => p.release_lock(resource, worker, force).await,
        }
    }

    pub async fn release_all_locks(&self, worker: &str) -> StoreResult<usize> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.release_all_locks(worker),
            Self::Postgres(p) => p.release_all_locks(worker).await,
        }
    }

    pub async fn create_schedule(&self, rec: &ScheduleRecord) -> StoreResult<()> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.create_schedule(rec),
            Self::Postgres(p) => p.create_schedule(rec).await,
        }
    }

    pub async fn list_schedules(&self) -> StoreResult<Vec<ScheduleRecord>> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.list_schedules(),
            Self::Postgres(p) => p.list_schedules().await,
        }
    }

    pub async fn delete_schedule(&self, id: &str) -> StoreResult<bool> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.delete_schedule(id),
            Self::Postgres(p) => p.delete_schedule(id).await,
        }
    }

    pub async fn list_auth_requests(&self) -> StoreResult<Vec<AuthRequest>> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.list_auth_requests(),
            Self::Postgres(p) => p.list_auth_requests().await,
        }
    }

    pub async fn create_auth_request(
        &self,
        site: &str,
        worker: &str,
        task_id: &str,
    ) -> StoreResult<(AuthRequest, bool)> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.create_auth_request(site, worker, task_id),
            Self::Postgres(p) => p.create_auth_request(site, worker, task_id).await,
        }
    }

    pub async fn approve_auth_request(&self, request_id: &str) -> StoreResult<Option<AuthRequest>> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.approve_auth_request(request_id),
            Self::Postgres(p) => p.approve_auth_request(request_id).await,
        }
    }

    pub async fn put_pubkey(&self, worker: &str, data: &Value) -> StoreResult<()> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.put_pubkey(worker, data),
            Self::Postgres(p) => p.put_pubkey(worker, data).await,
        }
    }

    pub async fn get_pubkey(&self, worker: &str) -> StoreResult<Option<Value>> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.get_pubkey(worker),
            Self::Postgres(p) => p.get_pubkey(worker).await,
        }
    }

    pub async fn list_pubkeys(&self) -> StoreResult<Vec<(String, Value)>> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.list_pubkeys(),
            Self::Postgres(p) => p.list_pubkeys().await,
        }
    }

    pub async fn peek_secret_raw(&self, id: &str) -> StoreResult<Option<SealedSecret>> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.peek_secret_raw(id),
            Self::Postgres(p) => p.peek_secret_raw(id).await,
        }
    }

    pub async fn put_secret(
        &self,
        sender: &str,
        recipient: &str,
        expires_at: f64,
        data: &Value,
    ) -> StoreResult<SealedSecret> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.put_secret(sender, recipient, expires_at, data),
            Self::Postgres(p) => p.put_secret(sender, recipient, expires_at, data).await,
        }
    }

    pub async fn take_secret(
        &self,
        id: &str,
        recipient: &str,
        burn: bool,
    ) -> StoreResult<Option<SealedSecret>> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.take_secret(id, recipient, burn),
            Self::Postgres(p) => p.take_secret(id, recipient, burn).await,
        }
    }

    pub async fn list_secrets_for(&self, recipient: &str) -> StoreResult<Vec<Value>> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.list_secrets_for(recipient),
            Self::Postgres(p) => p.list_secrets_for(recipient).await,
        }
    }

    pub async fn delete_secret(&self, id: &str, actor: &str, is_owner: bool) -> StoreResult<bool> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.delete_secret(id, actor, is_owner),
            Self::Postgres(p) => p.delete_secret(id, actor, is_owner).await,
        }
    }

    // ===== muse_accounts =====

    pub async fn list_accounts(&self) -> StoreResult<Vec<MuseAccount>> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.list_accounts(),
            Self::Postgres(p) => p.list_accounts().await,
        }
    }

    pub async fn next_account_code(&self) -> StoreResult<String> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.next_account_code(),
            Self::Postgres(p) => p.next_account_code().await,
        }
    }

    pub async fn get_account(&self, id_or_code: &str) -> StoreResult<Option<MuseAccount>> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.get_account(id_or_code),
            Self::Postgres(p) => p.get_account(id_or_code).await,
        }
    }

    pub async fn create_account(&self, acc: &MuseAccount) -> StoreResult<()> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.create_account(acc),
            Self::Postgres(p) => p.create_account(acc).await,
        }
    }

    pub async fn update_account(&self, acc: &MuseAccount) -> StoreResult<bool> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.update_account(acc),
            Self::Postgres(p) => p.update_account(acc).await,
        }
    }

    pub async fn delete_account(&self, id_or_code: &str) -> StoreResult<bool> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.delete_account(id_or_code),
            Self::Postgres(p) => p.delete_account(id_or_code).await,
        }
    }

    pub async fn lookup_account_by_token(&self, raw_token: &str) -> StoreResult<Option<MuseAccount>> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.lookup_account_by_token(raw_token),
            Self::Postgres(p) => p.lookup_account_by_token(raw_token).await,
        }
    }

    pub async fn update_account_quota(
        &self,
        identifier: &str,
        upd: AccountQuotaUpdate,
    ) -> StoreResult<Option<MuseAccount>> {
        match self {
            Self::Sqlite(s) => Self::lock_sqlite(s)?.update_account_quota(identifier, upd),
            Self::Postgres(p) => p.update_account_quota(identifier, upd).await,
        }
    }
}
