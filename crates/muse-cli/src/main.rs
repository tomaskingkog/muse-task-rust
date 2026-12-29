//! 统一协作者单二进制客户端 `muse-cli`：
//! 收拢 switch / whoami / poll(spool+prescreen) / wake(SSE) / worker / keygen。

mod procutil;
mod secret;
mod spool;
mod wake;

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, bail};
use clap::{Parser, Subcommand};
use muse_core::{VERSION, is_newer_version, now_ts};
use muse_notify::{build_safe_client, check_url};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::spool::{SpoolDir, SpoolItem, touch_progress_file};

#[derive(Parser)]
#[command(name = "muse-cli", version, about = "Muse Task Rust CLI")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// 一键入驻或切换中枢（支持账户长期令牌 --token 或临时领取码 --claim-code）
    Switch {
        #[arg(long)]
        hub: String,
        #[arg(long)]
        worker: String,
        #[arg(long, default_value = "")]
        claim_code: String,
        /// 直接传入 Muse 账户绑定的长期令牌（写入 ~/.muse-hub/token 600 权限）
        #[arg(long, default_value = "")]
        token: String,
        #[arg(long, default_value_t = false)]
        allow_http: bool,
    },
    /// 身份与连通性自检
    Whoami {
        #[arg(long, default_value = "")]
        hub: String,
        #[arg(long, env = "COORDINATOR_TOKEN", default_value = "")]
        token: String,
        #[arg(long, default_value_t = false)]
        allow_http: bool,
    },
    /// 轮询/Spool/零 token 预筛
    Poll {
        #[arg(long, default_value = "")]
        hub: String,
        #[arg(long, default_value = "")]
        worker: String,
        #[arg(long, env = "COORDINATOR_TOKEN", default_value = "")]
        token: String,
        #[arg(long, default_value = "")]
        caps: String,
        #[arg(long, default_value = "")]
        spool_dir: String,
        #[arg(long, default_value_t = false)]
        once: bool,
        #[arg(long, default_value_t = 5)]
        interval: u64,
        /// 零 LLM token 预筛本地 spool 水位
        #[arg(long, default_value_t = false)]
        prescreen: bool,
        /// 认领本地 spool 条目（带唯一 lease_token）
        #[arg(long, default_value = "")]
        drain_owner: String,
        /// 幂等 ACK 指定 spool 条目
        #[arg(long, default_value = "")]
        ack_id: String,
        #[arg(long, default_value = "")]
        ack_lease_token: String,
        /// 禁用轮询期自动检查并升级新版本
        #[arg(long, default_value_t = false)]
        no_auto_update: bool,
        #[arg(long, default_value_t = false)]
        allow_http: bool,
    },
    /// mbark / ntfy SSE 长连门铃订阅（空闲零 token）
    Wake {
        #[arg(long)]
        sse_url: String,
        #[arg(long, default_value = "")]
        sub_token: String,
        #[arg(long, default_value = "")]
        hmac_key: String,
        #[arg(long, default_value = "")]
        hub: String,
        #[arg(long, default_value = "")]
        worker: String,
        #[arg(long, env = "COORDINATOR_TOKEN", default_value = "")]
        token: String,
        #[arg(long, default_value = "")]
        spool_dir: String,
        #[arg(long, default_value_t = false)]
        allow_http: bool,
    },
    /// 常驻领取并执行本地命令
    Worker {
        #[arg(long, default_value = "")]
        hub: String,
        #[arg(long, default_value = "")]
        worker: String,
        #[arg(long, env = "COORDINATOR_TOKEN", default_value = "")]
        token: String,
        #[arg(long, default_value = "")]
        caps: String,
        #[arg(long)]
        command: String,
        #[arg(long, default_value_t = false)]
        once: bool,
        #[arg(long, default_value_t = 5)]
        interval: u64,
        #[arg(long, default_value_t = false)]
        allow_http: bool,
    },
    /// 本地生成 X25519 密钥对（替代 secret-hub.py keygen）
    Keygen,
    /// 使用收件人公钥加密密文包（输出 JSON）
    Seal {
        #[arg(long)]
        pubkey_b64: String,
        #[arg(long)]
        label: String,
        #[arg(long)]
        plaintext: String,
    },
    /// 使用本地私钥解密密文包 JSON
    Unseal {
        #[arg(long)]
        package_json: String,
        #[arg(long, default_value = "")]
        key_file: String,
    },
    /// 检查中枢目标版本并原子自更新 muse-cli 二进制
    Update {
        #[arg(long, default_value = "")]
        hub: String,
        /// 仅检查版本差异，不下载覆盖
        #[arg(long, default_value_t = false)]
        check: bool,
        /// 手动指定目标版本号（留空则遵循中枢 /api/version 的 target_version）
        #[arg(long, default_value = "")]
        target: String,
        /// 强制重新下载并覆盖当前二进制
        #[arg(long, default_value_t = false)]
        force: bool,
        #[arg(long, default_value_t = false)]
        allow_http: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct LocalConfig {
    hub_url: String,
    worker: String,
    poll_seconds: u64,
}

fn muse_home() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    PathBuf::from(home).join(".muse-hub")
}

fn load_local_config() -> Option<LocalConfig> {
    let raw = fs::read_to_string(muse_home().join("config.json")).ok()?;
    serde_json::from_str(&raw).ok()
}

fn load_local_token() -> Option<String> {
    fs::read_to_string(muse_home().join("token"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn resolve_conn(hub: String, worker: String, token: String) -> anyhow::Result<(String, String, String)> {
    let cfg = load_local_config();
    let hub = if !hub.is_empty() {
        hub
    } else {
        cfg.as_ref().map(|c| c.hub_url.clone()).unwrap_or_default()
    }
    .trim_end_matches('/')
    .to_string();
    let worker = if !worker.is_empty() {
        worker
    } else {
        cfg.as_ref().map(|c| c.worker.clone()).unwrap_or_default()
    };
    let token = if !token.is_empty() {
        token
    } else {
        load_local_token().context("missing token (run `muse-cli switch` first)")?
    };
    if hub.is_empty() {
        bail!("missing --hub (and ~/.muse-hub/config.json not found; run `muse-cli switch` first)");
    }
    if worker.is_empty() {
        bail!("missing --worker (and ~/.muse-hub/config.json not found; run `muse-cli switch` first)");
    }
    Ok((hub, worker, token))
}

fn save_private_file(path: &PathBuf, content: &str) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, content)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

fn urlencoding_simple(input: &str) -> String {
    input
        .bytes()
        .flat_map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                vec![b as char]
            }
            _ => format!("%{:02X}", b).chars().collect(),
        })
        .collect()
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let client = build_safe_client(15)?;

    match cli.command {
        Commands::Switch {
            hub,
            worker,
            claim_code,
            token: direct_token,
            allow_http,
        } => {
            let hub = hub.trim_end_matches('/').to_string();
            check_url(&hub, allow_http)?;

            let health = client.get(format!("{hub}/health")).send().await?;
            if !health.status().is_success() {
                bail!("hub /health failed with {}", health.status());
            }

            let token = if !direct_token.trim().is_empty() {
                let tok = direct_token.trim().to_string();
                save_private_file(&muse_home().join("token"), &tok)?;
                tok
            } else if !claim_code.is_empty() {
                let res = client
                    .post(format!("{hub}/api/enroll/claim"))
                    .json(&json!({"worker": worker, "claim_code": claim_code}))
                    .send()
                    .await?;
                if !res.status().is_success() {
                    bail!("enroll claim failed: {}", res.text().await.unwrap_or_default());
                }
                let body: Value = res.json().await?;
                let tok = body["token"]
                    .as_str()
                    .context("missing token in enroll response")?
                    .to_string();
                save_private_file(&muse_home().join("token"), &tok)?;
                tok
            } else {
                load_local_token().context("no local token found; pass --token or --claim-code to enroll")?
            };

            let cfg = LocalConfig {
                hub_url: hub.clone(),
                worker: worker.clone(),
                poll_seconds: 5,
            };
            save_private_file(
                &muse_home().join("config.json"),
                &serde_json::to_string_pretty(&cfg)?,
            )?;

            let who = client
                .get(format!("{hub}/api/whoami"))
                .header("Authorization", format!("Bearer {token}"))
                .send()
                .await?;
            if !who.status().is_success() {
                bail!("whoami verification failed: {}", who.status());
            }
            if let Ok(path) = sync_protocol_doc(&client, &hub).await {
                println!("protocol doc synced: {}", path.display());
            }
            println!("switched successfully: worker={worker} hub={hub}");
        }

        Commands::Whoami {
            hub,
            token,
            allow_http,
        } => {
            let cfg = load_local_config();
            let hub = if !hub.is_empty() {
                hub
            } else {
                cfg.as_ref().map(|c| c.hub_url.clone()).unwrap_or_default()
            }
            .trim_end_matches('/')
            .to_string();
            if hub.is_empty() {
                bail!("missing --hub (and ~/.muse-hub/config.json not found)");
            }
            let token = if !token.is_empty() {
                token
            } else {
                load_local_token().context("missing token (pass --token or run `muse-cli switch`)")?
            };
            check_url(&hub, allow_http)?;

            let res = client
                .get(format!("{hub}/api/whoami"))
                .header("Authorization", format!("Bearer {token}"))
                .send()
                .await?;
            println!("{}", res.text().await?);
        }

        Commands::Poll {
            hub,
            worker,
            token,
            caps,
            spool_dir,
            once,
            interval,
            prescreen,
            drain_owner,
            ack_id,
            ack_lease_token,
            no_auto_update,
            allow_http,
        } => {
            let sdir = if spool_dir.is_empty() {
                muse_home()
            } else {
                PathBuf::from(spool_dir)
            };
            let spool = SpoolDir::new(&sdir)?;

            if prescreen {
                println!("{}", spool.prescreen()?);
                return Ok(());
            }
            if !ack_id.is_empty() {
                let ok = spool.ack(&ack_id, &ack_lease_token)?;
                println!("{}", json!({"ok": ok, "id": ack_id}));
                return Ok(());
            }
            if !drain_owner.is_empty() {
                let items = spool.drain_lease(&drain_owner, 300.0, 20)?;
                println!("{}", json!({"items": items}));
                return Ok(());
            }

            let (hub, worker, token) = resolve_conn(hub, worker, token)?;
            check_url(&hub, allow_http)?;
            let cap_list: Vec<String> = caps
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();

            let mut last_ver_check = 0.0f64;

            loop {
                touch_progress_file(&sdir);
                // 0. 周期性版本检查（每 600 秒）：中枢有新目标版本且允许自动升级时原地原子替换并重启
                let now = now_ts();
                if !no_auto_update && !once && (now - last_ver_check >= 600.0) {
                    last_ver_check = now;
                    match check_and_self_update(&client, &hub, "", false, false).await {
                        Ok(res) if res["updated"].as_bool() == Some(true) => {
                            eprintln!(
                                "[muse-cli] auto-updated {} -> {}, restarting...",
                                res["old_version"].as_str().unwrap_or(VERSION),
                                res["new_version"].as_str().unwrap_or("?")
                            );
                            reexec_self();
                        }
                        Err(e) => {
                            eprintln!("[muse-cli] auto-update check skipped: {e}");
                        }
                        _ => {}
                    }
                }

                // 1. 心跳注册刷新 last_seen 与当前版本号（未指定 --caps 时不覆盖服务端已有能力标签）
                let mut hb_body = json!({
                    "worker": worker,
                    "version": VERSION,
                });
                if !cap_list.is_empty() {
                    hb_body["capabilities"] = json!(cap_list);
                }
                let _ = client
                    .post(format!("{hub}/api/workers"))
                    .header("Authorization", format!("Bearer {token}"))
                    .json(&hb_body)
                    .send()
                    .await;

                // 2. 增量轮询群聊收件箱（首轮仅记录基线游标，避免重放历史）
                let inbox_cursor_file = sdir.join("inbox-cursor.txt");
                let cur_inbox = fs::read_to_string(&inbox_cursor_file)
                    .ok()
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                let inbox_url = if cur_inbox.is_empty() {
                    format!("{hub}/api/chat/inbox?limit=20&summary=1")
                } else {
                    format!(
                        "{hub}/api/chat/inbox?limit=20&after={}",
                        urlencoding_simple(&cur_inbox)
                    )
                };
                if let Ok(resp) = client
                    .get(&inbox_url)
                    .header("Authorization", format!("Bearer {token}"))
                    .send()
                    .await
                {
                    if resp.status().is_success() {
                        if let Ok(data) = resp.json::<Value>().await {
                            if !cur_inbox.is_empty() {
                                if let Some(msgs) = data["messages"].as_array() {
                                    for m in msgs {
                                        let from = m["from"]
                                            .as_str()
                                            .or_else(|| m["sender"].as_str())
                                            .unwrap_or("");
                                        if from == worker {
                                            continue;
                                        }
                                        let mid = m["id"].as_str().unwrap_or("chat").to_string();
                                        let kind = if from == "owner" { "owner_wake" } else { "chat" };
                                        let _ = spool.append_if_new(SpoolItem {
                                            id: format!("chat:{mid}"),
                                            kind: kind.into(),
                                            priority: if from == "owner" { 950 } else { 100 },
                                            ts: now_ts(),
                                            payload: m.clone(),
                                            lease_owner: String::new(),
                                            lease_token: String::new(),
                                            lease_until: 0.0,
                                            acked: false,
                                        });
                                    }
                                }
                            }
                            if let Some(nxt) = data["scanned_after"]
                                .as_str()
                                .or_else(|| data["next_after"].as_str())
                            {
                                if !nxt.is_empty() {
                                    let _ = fs::write(&inbox_cursor_file, nxt);
                                }
                            }
                        }
                    }
                }

                // 3. 循环领完待领取任务写入 spool（永不阻塞执行；网络抖动/中枢重启容错重试不退出）
                let mut claim_body = json!({"worker": worker});
                if !cap_list.is_empty() {
                    claim_body["capabilities"] = json!(cap_list);
                }
                for _ in 0..32 {
                    let res = match client
                        .post(format!("{hub}/api/claim"))
                        .header("Authorization", format!("Bearer {token}"))
                        .json(&claim_body)
                        .send()
                        .await
                    {
                        Ok(r) => r,
                        Err(e) => {
                            eprintln!("[muse-cli] claim request failed (will retry): {e}");
                            break;
                        }
                    };
                    if res.status().as_u16() != 200 {
                        break;
                    }
                    let env: Value = match res.json().await {
                        Ok(v) => v,
                        Err(e) => {
                            eprintln!("[muse-cli] claim json parse failed (will retry): {e}");
                            break;
                        }
                    };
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
                    let is_member_wake = ctx.starts_with("member_chat_wake");
                    let kind = if is_owner_wake {
                        "owner_wake"
                    } else if is_member_wake {
                        "chat"
                    } else if prio >= 950 {
                        "owner_wake"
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
                touch_progress_file(&sdir);
                if once {
                    break;
                }
                tokio::time::sleep(Duration::from_secs(interval.max(1))).await;
            }
        }

        Commands::Wake {
            sse_url,
            sub_token,
            hmac_key,
            hub,
            worker,
            token,
            spool_dir,
            allow_http,
        } => {
            let (hub, worker, token) = resolve_conn(hub, worker, token)?;
            let sdir = if spool_dir.is_empty() {
                muse_home()
            } else {
                PathBuf::from(spool_dir)
            };
            wake::run_sse_wake(
                &sse_url,
                &sub_token,
                &hmac_key,
                &hub,
                &worker,
                &token,
                sdir,
                allow_http,
            )
            .await?;
        }

        Commands::Worker {
            hub,
            worker,
            token,
            caps,
            command,
            once,
            interval,
            allow_http,
        } => {
            let (hub, worker, token) = resolve_conn(hub, worker, token)?;
            check_url(&hub, allow_http)?;

            let cap_list: Vec<String> = caps
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();

            let mut claim_body = json!({"worker": worker});
            if !cap_list.is_empty() {
                claim_body["capabilities"] = json!(cap_list);
            }
            loop {
                let res = match client
                    .post(format!("{hub}/api/claim"))
                    .header("Authorization", format!("Bearer {token}"))
                    .json(&claim_body)
                    .send()
                    .await
                {
                    Ok(r) => r,
                    Err(e) => {
                        eprintln!("[muse-cli] worker claim failed (will retry): {e}");
                        if once {
                            break;
                        }
                        tokio::time::sleep(Duration::from_secs(interval.max(1))).await;
                        continue;
                    }
                };

                if res.status().as_u16() == 200 {
                    let env: Value = match res.json().await {
                        Ok(v) => v,
                        Err(e) => {
                            eprintln!("[muse-cli] worker claim json parse failed: {e}");
                            if once {
                                break;
                            }
                            tokio::time::sleep(Duration::from_secs(interval.max(1))).await;
                            continue;
                        }
                    };
                    let task_id = env["task_id"].as_str().unwrap_or("").to_string();
                    let claim_id = env["claim_id"].as_str().unwrap_or("").to_string();

                    let mut cmd = Command::new("sh");
                    cmd.arg("-c").arg(&command);
                    procutil::strip_sensitive_env(&mut cmd);
                    cmd.env("MUSE_TASK_ID", &task_id);
                    cmd.env("MUSE_TASK_JSON", env.to_string());

                    let output = cmd.output();
                    let (ok, result, error) = match output {
                        Ok(o) if o.status.success() => (
                            true,
                            Some(Value::String(String::from_utf8_lossy(&o.stdout).to_string())),
                            None,
                        ),
                        Ok(o) => (
                            false,
                            None,
                            Some(Value::String(String::from_utf8_lossy(&o.stderr).to_string())),
                        ),
                        Err(e) => (false, None, Some(Value::String(e.to_string()))),
                    };

                    let _ = client
                        .post(format!("{hub}/api/message"))
                        .header("Authorization", format!("Bearer {token}"))
                        .json(&json!({
                            "type": "result",
                            "task_id": task_id,
                            "worker": worker,
                            "claim_id": claim_id,
                            "ok": ok,
                            "result": result,
                            "error": error,
                        }))
                        .send()
                        .await;
                }

                if once {
                    break;
                }
                tokio::time::sleep(Duration::from_secs(interval.max(1))).await;
            }
        }

        Commands::Keygen => {
            let (priv_b64, pub_b64) = secret::keygen();
            let key_path = muse_home().join("secret.key");
            save_private_file(&key_path, &priv_b64)?;
            println!("private key saved to {} (0600)", key_path.display());
            println!("public_key_b64={pub_b64}");
        }

        Commands::Seal {
            pubkey_b64,
            label,
            plaintext,
        } => {
            let pkg = secret::seal(&pubkey_b64, &label, plaintext.as_bytes())?;
            println!("{}", serde_json::to_string(&pkg)?);
        }

        Commands::Unseal {
            package_json,
            key_file,
        } => {
            let kpath = if key_file.is_empty() {
                muse_home().join("secret.key")
            } else {
                PathBuf::from(key_file)
            };
            let priv_b64 = fs::read_to_string(&kpath)
                .with_context(|| format!("read private key {}", kpath.display()))?;
            let pkg: secret::SealedPackage = serde_json::from_str(&package_json)?;
            let plain = secret::unseal(&priv_b64, &pkg)?;
            println!("{}", String::from_utf8_lossy(&plain));
        }

        Commands::Update {
            hub,
            check,
            target,
            force,
            allow_http,
        } => {
            let cfg = load_local_config();
            let hub_url = if !hub.is_empty() {
                hub
            } else if let Some(c) = cfg {
                c.hub_url
            } else {
                bail!("missing --hub (and ~/.muse-hub/config.json not found)");
            };
            let hub_url = hub_url.trim_end_matches('/').to_string();
            check_url(&hub_url, allow_http)?;
            let res = check_and_self_update(&client, &hub_url, &target, check, force).await?;
            println!("{}", serde_json::to_string_pretty(&res)?);
        }
    }

    Ok(())
}

fn platform_binary_name() -> String {
    let os = match std::env::consts::OS {
        "macos" => "darwin",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x86_64",
        "aarch64" => "aarch64",
        other => other,
    };
    format!("muse-cli-{os}-{arch}")
}

async fn check_and_self_update(
    client: &reqwest::Client,
    hub: &str,
    explicit_target: &str,
    check_only: bool,
    force: bool,
) -> anyhow::Result<Value> {
    let hub = hub.trim_end_matches('/');
    let resp = client.get(format!("{hub}/api/version")).send().await?;
    if !resp.status().is_success() {
        bail!("GET /api/version failed with HTTP {}", resp.status());
    }
    let info: Value = resp.json().await?;
    let hub_version = info["hub_version"].as_str().unwrap_or("").to_string();
    let policy_target = info["target_version"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(&hub_version)
        .to_string();
    let auto_update = info["auto_update"].as_bool().unwrap_or(true);

    let target = if !explicit_target.trim().is_empty() {
        explicit_target.trim().to_string()
    } else {
        policy_target
    };
    let needs_update = force || is_newer_version(&target, VERSION);

    if check_only || !needs_update || (explicit_target.is_empty() && !force && !auto_update) {
        if !check_only && !muse_home().join("PROTOCOL.md").exists() {
            let _ = sync_protocol_doc(client, hub).await;
        }
        return Ok(json!({
            "ok": true,
            "updated": false,
            "current_version": VERSION,
            "target_version": target,
            "hub_version": hub_version,
            "auto_update": auto_update,
            "needs_update": needs_update,
        }));
    }

    let named = platform_binary_name();
    let mut dl_resp = client.get(format!("{hub}/downloads/{named}")).send().await?;
    let mut used_name = named.clone();
    if !dl_resp.status().is_success() {
        used_name = "muse-cli".to_string();
        dl_resp = client.get(format!("{hub}/downloads/muse-cli")).send().await?;
    }
    if !dl_resp.status().is_success() {
        bail!(
            "download {named} / muse-cli failed with HTTP {}",
            dl_resp.status()
        );
    }
    let expected_sha = dl_resp
        .headers()
        .get("x-sha256")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim().to_lowercase());
    let new_ver_hdr = dl_resp
        .headers()
        .get("x-muse-version")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .unwrap_or_else(|| target.clone());
    let bytes = dl_resp.bytes().await?;
    if bytes.is_empty() {
        bail!("downloaded binary is empty");
    }

    // 校验 SHA-256（若中枢返回了 x-sha256）
    if let Some(exp) = expected_sha {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        h.update(&bytes);
        let actual = hex::encode(h.finalize());
        if actual != exp {
            bail!("sha256 mismatch: expected {exp}, got {actual}");
        }
    }

    let cur_exe = std::env::current_exe().context("resolve current_exe")?;
    let parent = cur_exe
        .parent()
        .context("resolve executable parent dir")?;
    let tmp_path = parent.join(format!(".muse-cli.new.{}", std::process::id()));
    fs::write(&tmp_path, &bytes).with_context(|| format!("write {}", tmp_path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o755))?;
    }

    // 试跑 --version 验证新二进制可执行且未损坏
    let probe = Command::new(&tmp_path).arg("--version").output();
    match probe {
        Ok(out) if out.status.success() => {}
        Ok(out) => {
            let _ = fs::remove_file(&tmp_path);
            bail!(
                "new binary --version exited with {}: {}",
                out.status,
                String::from_utf8_lossy(&out.stderr)
            );
        }
        Err(e) => {
            let _ = fs::remove_file(&tmp_path);
            bail!("failed to verify new binary: {e}");
        }
    }

    fs::rename(&tmp_path, &cur_exe).with_context(|| {
        let _ = fs::remove_file(&tmp_path);
        format!("replace {}", cur_exe.display())
    })?;

    let protocol_synced = sync_protocol_doc(client, hub).await.is_ok();

    Ok(json!({
        "ok": true,
        "updated": true,
        "binary": used_name,
        "old_version": VERSION,
        "new_version": new_ver_hdr,
        "target_version": target,
        "protocol_synced": protocol_synced,
        "path": cur_exe.display().to_string(),
    }))
}

async fn sync_protocol_doc(client: &reqwest::Client, hub: &str) -> anyhow::Result<PathBuf> {
    let url = format!("{}/api/protocol.md", hub.trim_end_matches('/'));
    let resp = client.get(&url).send().await?;
    if !resp.status().is_success() {
        bail!("GET /api/protocol.md failed with HTTP {}", resp.status());
    }
    let text = resp.text().await?;
    let home = muse_home();
    fs::create_dir_all(&home)?;
    let dest = home.join("PROTOCOL.md");
    fs::write(&dest, text)?;
    Ok(dest)
}

fn reexec_self() {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        if let Ok(exe) = std::env::current_exe() {
            let args: Vec<String> = std::env::args().skip(1).collect();
            let err = Command::new(exe).args(args).exec();
            eprintln!("[muse-cli] re-exec failed: {err}");
        }
    }
}
