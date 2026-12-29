//! mbark / ntfy SSE 长连门铃订阅（对齐 scripts/mbark-wake-subscribe.py v0.8.1）：
//! - 空闲零轮询、零 LLM token；
//! - 持久化 Last-Event-ID 游标；
//! - 收到门铃后自动校验 HMAC 并调用 `GET /api/wake-cursor` 补领积压任务写入 spool。

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use anyhow::Result;
use muse_core::{constant_time_eq, now_ts};
use muse_notify::{check_url, hmac_sha256_hex};
use serde_json::Value;

use crate::spool::{SpoolDir, SpoolItem};

/// 严格校验 SSE 门铃事件签名（Fail-Closed：配置了 hmac_key 时绝不放行未签名/签名错误的事件）。
/// 同时支持 canonical JSON (`muse-wake-v1`) 与 `payload`/`sig` 格式，并校验 `ts` 时间窗 (±300s)。
fn verify_wake_event(raw: &str, hmac_key: &str, seen: &mut HashMap<String, f64>) -> bool {
    let now = now_ts();
    seen.retain(|_, exp| *exp > now);

    let Ok(v) = serde_json::from_str::<Value>(raw) else {
        return hmac_key.is_empty();
    };

    // event_id 600s 去重
    if let Some(eid) = v.get("event_id").and_then(|x| x.as_str()).filter(|s| !s.is_empty()) {
        if seen.contains_key(eid) {
            return false;
        }
        seen.insert(eid.to_string(), now + 600.0);
    }

    // 时间戳防重放窗口 (±300s)
    if let Some(ts) = v.get("ts").and_then(|x| x.as_f64()) {
        if (now - ts).abs() > 300.0 {
            return false;
        }
    }

    if hmac_key.is_empty() {
        return true;
    }

    let Some(sig) = v
        .get("sig")
        .or_else(|| v.get("hmac"))
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty())
    else {
        return false;
    };

    // 方式 1：payload + sig 格式
    if let Some(msg) = v.get("payload").and_then(|x| x.as_str()) {
        if constant_time_eq(sig, &hmac_sha256_hex(hmac_key, msg)) {
            return true;
        }
    }

    // 方式 2：canonical JSON ["muse-wake-v1", topic, event_id, ts, worker, event, task_id, hint]
    let canon = serde_json::json!([
        "muse-wake-v1",
        v.get("topic").and_then(|x| x.as_str()).unwrap_or(""),
        v.get("event_id").and_then(|x| x.as_str()).unwrap_or(""),
        v.get("ts").cloned().unwrap_or(Value::Null),
        v.get("worker").and_then(|x| x.as_str()).unwrap_or(""),
        v.get("event").and_then(|x| x.as_str()).unwrap_or(""),
        v.get("task_id").and_then(|x| x.as_str()).unwrap_or(""),
        v.get("hint").and_then(|x| x.as_str()).unwrap_or(""),
    ]);
    let canon_str = serde_json::to_string(&canon).unwrap_or_default();
    constant_time_eq(sig, &hmac_sha256_hex(hmac_key, &canon_str))
}

pub async fn run_sse_wake(
    sse_url: &str,
    sub_token: &str,
    hmac_key: &str,
    hub: &str,
    worker: &str,
    hub_token: &str,
    spool_dir: PathBuf,
    allow_http: bool,
) -> Result<()> {
    check_url(sse_url, allow_http)?;
    check_url(hub, allow_http)?;

    let spool = SpoolDir::new(&spool_dir)?;
    let cursor_file = spool_dir.join("wake-cursor.txt");
    let sse_id_file = spool_dir.join("sse-last-id.txt");

    // SSE 长连专用客户端（无总超时，禁用重定向）
    let sse_client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    let api_client = muse_notify::build_safe_client(15)?;

    let mut backoff_sec = 2u64;
    let mut seen_events: HashMap<String, f64> = HashMap::new();

    loop {
        let last_sse_id = fs::read_to_string(&sse_id_file)
            .ok()
            .map(|s| s.trim().to_string())
            .unwrap_or_default();

        let mut req = sse_client
            .get(sse_url)
            .header("Accept", "text/event-stream");
        if !sub_token.is_empty() {
            req = req.header("Authorization", format!("Bearer {sub_token}"));
        }
        if !last_sse_id.is_empty() {
            req = req.header("Last-Event-ID", &last_sse_id);
        }

        match req.send().await {
            Ok(mut resp) => {
                if resp.status().as_u16() == 410 {
                    // 游标过期，自动 resync
                    let _ = fs::remove_file(&sse_id_file);
                    let _ = catchup_hub_cursor(
                        &api_client,
                        hub,
                        worker,
                        hub_token,
                        &cursor_file,
                        &spool,
                    )
                    .await;
                    continue;
                }
                if !resp.status().is_success() {
                    eprintln!("[wake] SSE status {}, retrying in {}s", resp.status(), backoff_sec);
                    tokio::time::sleep(Duration::from_secs(backoff_sec)).await;
                    backoff_sec = (backoff_sec * 2).min(60);
                    continue;
                }

                backoff_sec = 2;
                let mut buf = String::new();
                let mut cur_id = String::new();
                let mut cur_data = String::new();

                while let Ok(Some(chunk)) = resp.chunk().await {
                    buf.push_str(&String::from_utf8_lossy(&chunk));
                    while let Some(pos) = buf.find('\n') {
                        let line = buf[..pos].trim_end_matches('\r').to_string();
                        buf.drain(..=pos);

                        if line.is_empty() {
                            if !cur_data.is_empty() {
                                if verify_wake_event(&cur_data, hmac_key, &mut seen_events) {
                                    let catchup_ok = catchup_hub_cursor(
                                        &api_client,
                                        hub,
                                        worker,
                                        hub_token,
                                        &cursor_file,
                                        &spool,
                                    )
                                    .await
                                    .is_ok();
                                    let cmd_ok = run_optional_wake_cmd();
                                    if catchup_ok && cmd_ok && !cur_id.is_empty() {
                                        let _ = fs::write(&sse_id_file, &cur_id);
                                    }
                                }
                                cur_data.clear();
                            }
                            cur_id.clear();
                        } else if let Some(v) = line.strip_prefix("id:") {
                            cur_id = v.trim().to_string();
                        } else if let Some(v) = line.strip_prefix("data:") {
                            if !cur_data.is_empty() {
                                cur_data.push('\n');
                            }
                            cur_data.push_str(v.trim());
                        }
                    }
                }
            }
            Err(e) => {
                eprintln!("[wake] SSE error: {e}, retrying in {backoff_sec}s");
            }
        }

        tokio::time::sleep(Duration::from_secs(backoff_sec)).await;
        backoff_sec = (backoff_sec * 2).min(60);
    }
}

fn run_optional_wake_cmd() -> bool {
    let Ok(cmd) = std::env::var("WAKE_CMD") else {
        return true;
    };
    let cmd = cmd.trim();
    if cmd.is_empty() {
        return true;
    }
    match Command::new("sh").arg("-c").arg(cmd).status() {
        Ok(st) => st.success(),
        Err(e) => {
            eprintln!("[wake] WAKE_CMD failed: {e}");
            false
        }
    }
}

async fn catchup_hub_cursor(
    client: &reqwest::Client,
    hub: &str,
    worker: &str,
    token: &str,
    cursor_file: &PathBuf,
    spool: &SpoolDir,
) -> Result<()> {
    let since: u64 = fs::read_to_string(cursor_file)
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0);
    let url = format!(
        "{}/api/wake-cursor?worker={worker}&since={since}",
        hub.trim_end_matches('/')
    );
    let resp = client
        .get(&url)
        .header("Authorization", format!("Bearer {token}"))
        .send()
        .await?;
    if !resp.status().is_success() {
        return Ok(());
    }
    let body: Value = resp.json().await?;
    if let Some(next) = body.get("next_cursor").and_then(|v| v.as_u64()) {
        let _ = fs::write(cursor_file, next.to_string());
    }
    if body.get("pending_backlog").and_then(|v| v.as_u64()).unwrap_or(0) > 0 {
        for _ in 0..32 {
            let claim = client
                .post(format!("{}/api/claim", hub.trim_end_matches('/')))
                .header("Authorization", format!("Bearer {token}"))
                .json(&serde_json::json!({"worker": worker}))
                .send()
                .await?;
            if claim.status().as_u16() != 200 {
                break;
            }
            let env: Value = claim.json().await?;
            let tid = env["task_id"]
                .as_str()
                .or_else(|| env["task"]["id"].as_str())
                .unwrap_or("unknown")
                .to_string();
            let prio = env["priority"]
                .as_i64()
                .or_else(|| env["task"]["priority"].as_i64())
                .unwrap_or(0) as i32;
            let ctx = env["context"]
                .as_str()
                .or_else(|| env["task"]["context"].as_str())
                .unwrap_or("");
            let is_owner_wake = ctx.starts_with("owner_chat_wake");
            let kind = if is_owner_wake {
                "owner_wake"
            } else if ctx.starts_with("member_chat_wake") {
                "chat"
            } else {
                "task"
            };
            let _ = spool.append_if_new(SpoolItem {
                id: tid,
                kind: kind.into(),
                priority: prio,
                ts: now_ts(),
                payload: env,
                lease_owner: String::new(),
                lease_token: String::new(),
                lease_until: 0.0,
                acked: false,
            });
            if is_owner_wake {
                break;
            }
        }
    }
    Ok(())
}
