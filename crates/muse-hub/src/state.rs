//! Hub 全局应用状态与单写协调器。

use std::collections::HashMap;
use std::sync::Arc;

use muse_core::{TaskQueue, WorkerTokenSpec};
use muse_notify::Notifier;
use muse_store::HubStore;
use tokio::sync::Mutex;

#[derive(Clone)]
pub struct AuthConfig {
    pub shared_token: String,
    pub owner_token: String,
    pub worker_tokens: Option<HashMap<String, WorkerTokenSpec>>,
    pub allow_no_auth: bool,
    pub force_hsts: bool,
    pub public_hub_url: String,
    pub cli_download_dir: String,
}

pub struct InnerState {
    pub queue: TaskQueue,
    pub store: HubStore,
    pub sessions: HashMap<String, f64>, // session_id -> expires_at
    pub claim_replays: HashMap<String, (f64, serde_json::Value)>, // key -> (expires_at, response)
}

impl InnerState {
    pub async fn persist(&mut self) -> Result<(), String> {
        self.store
            .save_queue(&self.queue)
            .await
            .map_err(|e| e.to_string())
    }
}

#[derive(Clone)]
pub struct AppState {
    pub inner: Arc<Mutex<InnerState>>,
    pub auth: Arc<AuthConfig>,
    pub notifier: Notifier,
}
