//! 多通道通知与门铃唤醒：Bark、Telegram、Webhook、mbark HMAC、ntfy。

use hmac::{Hmac, Mac};
use serde_json::json;
use sha2::Sha256;
use tracing::warn;

use crate::netguard::{build_safe_client, check_url};

type HmacSha256 = Hmac<Sha256>;

#[derive(Debug, Clone, Default)]
pub struct NotifierConfig {
    pub bark_key: String,
    pub bark_url: String,
    pub telegram_token: String,
    pub telegram_chat: String,
    pub webhook_url: String,
    pub ntfy_server: String,
    pub ntfy_token: String,
    pub ntfy_topic_prefix: String,
    pub ntfy_hmac_key: String,
    pub mbark_server: String,
    pub mbark_topic_secret: String,
    pub mbark_topic_prefix: String,
    pub mbark_hmac_key: String,
    pub callback_hmac_secret: String,
    pub allow_http_callback: bool,
}

#[derive(Clone)]
pub struct Notifier {
    cfg: NotifierConfig,
    client: reqwest::Client,
}

impl Notifier {
    pub fn new(cfg: NotifierConfig) -> Self {
        let client = build_safe_client(5).expect("reqwest client build");
        Self { cfg, client }
    }

    pub fn from_env() -> Self {
        let env_or = |k: &str, d: &str| std::env::var(k).unwrap_or_else(|_| d.to_string());
        Self::new(NotifierConfig {
            bark_key: env_or("BARK_KEY", ""),
            bark_url: env_or("BARK_URL", "https://api.day.app"),
            telegram_token: env_or("TELEGRAM_BOT_TOKEN", ""),
            telegram_chat: env_or("TELEGRAM_CHAT_ID", ""),
            webhook_url: env_or("NOTIFY_WEBHOOK_URL", ""),
            ntfy_server: env_or("NTFY_SERVER", ""),
            ntfy_token: env_or("NTFY_TOKEN", ""),
            ntfy_topic_prefix: env_or("NTFY_TOPIC_PREFIX", "muse-wake-"),
            ntfy_hmac_key: env_or("NTFY_WAKE_HMAC_KEY", ""),
            mbark_server: env_or("MBARK_SERVER", ""),
            mbark_topic_secret: env_or("MBARK_TOPIC_SECRET", ""),
            mbark_topic_prefix: env_or("MBARK_TOPIC_PREFIX", "muse-wake-"),
            mbark_hmac_key: env_or("MBARK_WAKE_HMAC_KEY", ""),
            callback_hmac_secret: env_or("CALLBACK_HMAC_SECRET", ""),
            allow_http_callback: env_or("ALLOW_HTTP_CALLBACK", "") == "1",
        })
    }

    pub fn has_any_channel(&self) -> bool {
        !self.cfg.bark_key.is_empty()
            || (!self.cfg.telegram_token.is_empty() && !self.cfg.telegram_chat.is_empty())
            || !self.cfg.webhook_url.is_empty()
    }

    /// Best-effort 任务终态通知，失败仅记录告警，不阻塞/回滚任务状态。
    pub async fn notify_event(&self, title: &str, body: &str) {
        if !self.cfg.bark_key.is_empty() {
            let base = self.cfg.bark_url.trim_end_matches('/');
            let url = format!("{base}/push");
            if check_url(&url, false).is_ok() {
                let payload = json!({
                    "device_key": self.cfg.bark_key,
                    "title": title,
                    "body": body.chars().take(500).collect::<String>(),
                    "group": "muse-coordinator",
                });
                if let Err(e) = self.client.post(&url).json(&payload).send().await {
                    warn!("bark notify failed: {e}");
                }
            }
        }

        if !self.cfg.telegram_token.is_empty() && !self.cfg.telegram_chat.is_empty() {
            let url = format!(
                "https://api.telegram.org/bot{}/sendMessage",
                self.cfg.telegram_token
            );
            let payload = json!({
                "chat_id": self.cfg.telegram_chat,
                "text": format!("{title}\n{}", body.chars().take(500).collect::<String>()),
            });
            if let Err(e) = self.client.post(&url).json(&payload).send().await {
                warn!("telegram notify failed: {e}");
            }
        }

        if !self.cfg.webhook_url.is_empty() && check_url(&self.cfg.webhook_url, false).is_ok() {
            let payload = json!({
                "title": title,
                "body": body.chars().take(500).collect::<String>(),
            });
            if let Err(e) = self
                .client
                .post(&self.cfg.webhook_url)
                .json(&payload)
                .send()
                .await
            {
                warn!("webhook notify failed: {e}");
            }
        }
    }

    /// mbark / ntfy 长连门铃唤醒（v0.8.1）：按 per-worker topic 发布 HMAC 签名门铃。
    pub async fn wake_worker(&self, worker: &str, reason: &str) {
        if !self.cfg.mbark_server.is_empty() && !self.cfg.mbark_topic_secret.is_empty() {
            let topic = format!("{}{}", self.cfg.mbark_topic_prefix, worker);
            let pub_token = hmac_sha256_hex(&self.cfg.mbark_topic_secret, &format!("pub:{topic}"));
            let url = format!(
                "{}/topic/{}",
                self.cfg.mbark_server.trim_end_matches('/'),
                topic
            );
            if check_url(&url, false).is_ok() {
                let payload_str = json!({"worker": worker, "reason": reason}).to_string();
                let sig = if self.cfg.mbark_hmac_key.is_empty() {
                    String::new()
                } else {
                    hmac_sha256_hex(&self.cfg.mbark_hmac_key, &payload_str)
                };
                let mut req = self
                    .client
                    .post(&url)
                    .header("Authorization", format!("Bearer {pub_token}"))
                    .header("Content-Type", "application/json")
                    .body(payload_str);
                if !sig.is_empty() {
                    req = req.header("X-Muse-Wake-Sig", sig);
                }
                if let Err(e) = req.send().await {
                    warn!("mbark wake {worker} failed: {e}");
                }
                return;
            }
        }

        if !self.cfg.ntfy_server.is_empty() {
            let topic = format!("{}{}", self.cfg.ntfy_topic_prefix, worker);
            let url = format!("{}/{}", self.cfg.ntfy_server.trim_end_matches('/'), topic);
            if check_url(&url, false).is_ok() {
                let mut req = self.client.post(&url).body(reason.to_string());
                if !self.cfg.ntfy_token.is_empty() {
                    req = req.header("Authorization", format!("Bearer {}", self.cfg.ntfy_token));
                }
                if let Err(e) = req.send().await {
                    warn!("ntfy wake {worker} failed: {e}");
                }
            }
        }
    }

    /// 任务级 Webhook 异步回调（供外部业务系统接收最终 JSON 结果）：
    /// - netguard 校验 URL（防 SSRF / 禁止重定向）；
    /// - 可选 `CALLBACK_HMAC_SECRET` 生成 `X-Muse-Signature: sha256=<hex>`（签名串 `{ts}.{body}`）；
    /// - 非 2xx 或网络错误时指数退避重试 3 次（1s / 3s / 10s）。
    pub async fn deliver_callback(
        &self,
        callback_url: &str,
        event: &str,
        delivery_id: &str,
        payload: &serde_json::Value,
    ) -> bool {
        if callback_url.is_empty() {
            return false;
        }
        if let Err(e) = check_url(callback_url, self.cfg.allow_http_callback) {
            warn!("callback url blocked by netguard: {e}");
            return false;
        }
        let body = match serde_json::to_string(payload) {
            Ok(s) => s,
            Err(e) => {
                warn!("callback payload serialize failed: {e}");
                return false;
            }
        };

        let backoffs = [1u64, 3, 10];
        for attempt in 0..=backoffs.len() {
            let ts = muse_core::now_ts() as u64;
            let mut req = self
                .client
                .post(callback_url)
                .header("Content-Type", "application/json")
                .header("X-Muse-Event", event)
                .header("X-Muse-Delivery", delivery_id)
                .header("X-Muse-Timestamp", ts.to_string())
                .body(body.clone());

            if !self.cfg.callback_hmac_secret.is_empty() {
                let sig = hmac_sha256_hex(&self.cfg.callback_hmac_secret, &format!("{ts}.{body}"));
                req = req.header("X-Muse-Signature", format!("sha256={sig}"));
            }

            match req.send().await {
                Ok(resp) if resp.status().is_success() => return true,
                Ok(resp) => {
                    warn!(
                        attempt,
                        status = %resp.status(),
                        delivery_id,
                        "callback delivery returned non-2xx"
                    );
                }
                Err(e) => {
                    warn!(attempt, delivery_id, "callback delivery error: {e}");
                }
            }

            if let Some(&delay) = backoffs.get(attempt) {
                tokio::time::sleep(std::time::Duration::from_secs(delay)).await;
            }
        }
        false
    }
}

pub fn hmac_sha256_hex(key: &str, msg: &str) -> String {
    let mut mac = HmacSha256::new_from_slice(key.as_bytes()).expect("HMAC accepts any key size");
    mac.update(msg.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}
