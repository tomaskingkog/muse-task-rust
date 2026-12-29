//! VPS Hub 入口：fail-closed 鉴权校验 + SQLite 断点续跑 + axum 服务 + Watchdog。

mod auth;
mod board;
mod routes;
mod state;
mod watchdog;

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::{Context, bail};
use muse_core::{VERSION, check_token_strength, parse_worker_tokens};
use muse_notify::Notifier;
use muse_store::HubStore;
use tokio::sync::Mutex;
use tracing::info;

use crate::routes::build_router;
use crate::state::{AppState, AuthConfig, InnerState};
use crate::watchdog::spawn_watchdog;

const LOOPBACK: &[&str] = &["127.0.0.1", "localhost", "::1"];

fn load_auth_config(host: &str) -> anyhow::Result<AuthConfig> {
    let shared_token = std::env::var("COORDINATOR_TOKEN").unwrap_or_default();
    let owner_token = std::env::var("COORDINATOR_OWNER_TOKEN").unwrap_or_default();
    let raw_workers = std::env::var("COORDINATOR_WORKER_TOKENS").ok();
    let identities_configured = raw_workers.as_deref().map(|s| !s.is_empty()).unwrap_or(false);
    let worker_tokens = if identities_configured {
        Some(parse_worker_tokens(raw_workers.as_deref().unwrap_or(""))?)
    } else {
        None
    };
    let allow_no_auth = std::env::var("ALLOW_NO_AUTH").as_deref() == Ok("1");
    let force_hsts = std::env::var("COORDINATOR_HSTS").as_deref() == Ok("1");
    let public_hub_url = std::env::var("PUBLIC_HUB_URL")
        .unwrap_or_else(|_| "https://hub.example.com".into())
        .trim_end_matches('/')
        .to_string();
    let cli_download_dir = std::env::var("CLI_DOWNLOAD_DIR")
        .unwrap_or_else(|_| "./downloads".into());

    check_token_strength("COORDINATOR_TOKEN", &shared_token)?;
    check_token_strength("COORDINATOR_OWNER_TOKEN", &owner_token)?;

    let mut all_tokens = Vec::new();
    if !shared_token.is_empty() {
        all_tokens.push(shared_token.clone());
    }
    if !owner_token.is_empty() {
        all_tokens.push(owner_token.clone());
    }
    if let Some(map) = &worker_tokens {
        for spec in map.values() {
            all_tokens.push(spec.token.clone());
        }
    }
    let unique: HashSet<&String> = all_tokens.iter().collect();
    if unique.len() != all_tokens.len() {
        bail!("owner/shared/worker tokens must all differ; one secret must mean one identity");
    }

    if allow_no_auth && !LOOPBACK.contains(&host) {
        bail!("ALLOW_NO_AUTH=1 refused on non-loopback HOST; set COORDINATOR_TOKEN instead");
    }

    Ok(AuthConfig {
        shared_token,
        owner_token,
        worker_tokens,
        allow_no_auth,
        force_hsts,
        public_hub_url,
        cli_download_dir,
    })
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "muse_hub=info,tower_http=info".into()),
        )
        .init();

    let host = std::env::var("HOST").unwrap_or_else(|_| "127.0.0.1".into());
    let port: u16 = std::env::var("PORT")
        .unwrap_or_else(|_| "9529".into())
        .parse()
        .context("invalid PORT")?;
    let db_path = std::env::var("DB_PATH").unwrap_or_else(|_| "coordinator.db".into());
    let database_url = std::env::var("DATABASE_URL").unwrap_or_default();

    let auth = load_auth_config(&host)?;
    let store = if database_url.starts_with("postgres://")
        || database_url.starts_with("postgresql://")
    {
        HubStore::open_postgres(&database_url)
            .await
            .context("connect PostgreSQL DATABASE_URL")?
    } else {
        HubStore::open_sqlite(&db_path).with_context(|| format!("open SQLite {db_path}"))?
    };
    let db_engine = store.engine_name();
    let queue = store.load_queue().await.context("load queue from store")?;

    let state = AppState {
        inner: Arc::new(Mutex::new(InnerState {
            queue,
            store,
            sessions: HashMap::new(),
            claim_replays: HashMap::new(),
        })),
        auth: Arc::new(auth),
        notifier: Notifier::from_env(),
    };

    spawn_watchdog(state.clone());

    let app = build_router(state);
    let addr: SocketAddr = format!("{host}:{port}").parse()?;
    info!(version = VERSION, %addr, db_engine, "muse-hub listening");

    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use tower::ServiceExt;

    async fn test_state() -> AppState {
        let store = HubStore::open_in_memory().unwrap();
        let queue = store.load_queue().await.unwrap();
        AppState {
            inner: Arc::new(Mutex::new(InnerState {
                queue,
                store,
                sessions: HashMap::new(),
                claim_replays: HashMap::new(),
            })),
            auth: Arc::new(AuthConfig {
                shared_token: String::new(),
                owner_token: "a".repeat(64),
                worker_tokens: None,
                allow_no_auth: false,
                force_hsts: false,
                public_hub_url: "https://hub.example.com".into(),
                cli_download_dir: "./downloads".into(),
            }),
            notifier: Notifier::new(Default::default()),
        }
    }

    #[tokio::test]
    async fn health_and_full_enroll_claim_complete_flow() {
        let app = build_router(test_state().await);

        // 1. /health 免鉴权
        let res = app
            .clone()
            .oneshot(Request::builder().uri("/health").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);

        // 2. /api/state 无令牌 401
        let res = app
            .clone()
            .oneshot(Request::builder().uri("/api/state").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);

        let owner_auth = format!("Bearer {}", "a".repeat(64));

        // 3. 主人开预授权窗口
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/enroll/preauthorize")
                    .header("authorization", &owner_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"worker":"muse-2","capabilities":["coding"]}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(res.into_body(), 1024 * 64).await.unwrap();
        let pre: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let claim_code = pre["claim_code"].as_str().unwrap().to_string();

        // 4. 新 Muse 领取独立令牌
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/enroll/claim")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({"worker":"muse-2","claim_code":claim_code}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(res.into_body(), 1024 * 64).await.unwrap();
        let enrolled: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let worker_auth = format!("Bearer {}", enrolled["token"].as_str().unwrap());

        // 5. 主人建任务
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/tasks")
                    .header("authorization", &owner_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"title":"rust test","prompt":"say hi","required_capabilities":["coding"]}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::CREATED);

        // 6. Worker 领取任务并回传结果
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/claim")
                    .header("authorization", &worker_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"worker":"muse-2","capabilities":["coding"]}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(res.into_body(), 1024 * 64).await.unwrap();
        let env: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let task_id = env["task_id"].as_str().unwrap();
        let claim_id = env["claim_id"].as_str().unwrap();

        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/message")
                    .header("authorization", &worker_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "type": "result",
                            "task_id": task_id,
                            "worker": "muse-2",
                            "claim_id": claim_id,
                            "ok": true,
                            "result": "hi from rust"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn muse_accounts_crud_and_quota_callback_flow() {
        let app = build_router(test_state().await);
        let owner_auth = format!("Bearer {}", "a".repeat(64));

        // 1. 单条创建账户（留空代号与名字，自动生成 MUS-0001 与随机名字）
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/accounts")
                    .header("authorization", &owner_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "email": "alice@example.com",
                            "country": "US",
                            "registered_at": "2026-12-29",
                            "level": "L2"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::CREATED);
        let bytes = axum::body::to_bytes(res.into_body(), 1024 * 64).await.unwrap();
        let created: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let acc_id = created["account"]["id"].as_str().unwrap().to_string();
        assert_eq!(created["account"]["code_name"], "MUS-0001");
        assert!(!created["account"]["name"].as_str().unwrap().is_empty());
        assert_eq!(created["account"]["level"], "L2");

        // 2. 重复邮箱应返回 409 Conflict
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/accounts")
                    .header("authorization", &owner_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "email": "ALICE@example.com",
                            "country": "US"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::CONFLICT);

        // 3. 批量添加账户（邮箱、国家、注册日期即可开户，自动跳重并递增 MUS-0002 / MUS-0003）
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/accounts/batch")
                    .header("authorization", &owner_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "lines": "alice@example.com, US, 2026-12-29\nmuse02@example.com, JP, 2026-12-29\nmuse03@example.com, CN, 2026-12-29, L4",
                            "default_level": "L1"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::CREATED);
        let bytes = axum::body::to_bytes(res.into_body(), 1024 * 64).await.unwrap();
        let batch: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(batch["created_count"], 2);
        assert_eq!(batch["skipped_count"], 1);
        assert_eq!(batch["created"][0]["code_name"], "MUS-0002");
        assert_eq!(batch["created"][1]["code_name"], "MUS-0003");
        assert_eq!(batch["created"][1]["level"], "L4");

        // 4. 列表按职位筛选
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/accounts?level=L4")
                    .header("authorization", &owner_auth)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(res.into_body(), 1024 * 64).await.unwrap();
        let listed: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(listed["accounts"].as_array().unwrap().len(), 1);

        // 4.5 先注册在线成员 muse-main，验证账户额度回传自动同步至成员与额度
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/workers")
                    .header("authorization", &owner_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "worker": "muse-main",
                            "capabilities": ["orchestrator"]
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);

        // 5. 接收 Muse 完整额度回传 JSON（带 worker=muse-main，触发双写同步）
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/accounts/quota")
                    .header("authorization", &owner_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "account_email": "alice@example.com",
                            "worker": "muse-main",
                            "account_owner": "老板",
                            "assistant_name": "Muse",
                            "extra_tokens_remaining": 1000000000,
                            "extra_tokens_used_percent": 0,
                            "reported_at": "2026-12-29T14:56:20+08:00",
                            "source": "muse",
                            "subscription": "free",
                            "weekly_limit_reset_at": "2027-01-04T21:51:00+08:00",
                            "weekly_limit_total_tokens": null,
                            "weekly_remaining_percent": 90,
                            "weekly_remaining_tokens": null,
                            "weekly_usage_percent": 10,
                            "weekly_used_tokens": null
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(res.into_body(), 1024 * 64).await.unwrap();
        let synced: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(synced["account"]["weekly_usage_percent"], 10.0);
        assert_eq!(synced["account"]["weekly_remaining_percent"], 90.0);
        assert_eq!(synced["account"]["remaining_percent"], 90.0);
        assert_eq!(synced["account"]["extra_tokens_remaining"], 1000000000);
        assert_eq!(synced["account"]["extra_tokens_used_percent"], 0.0);
        assert_eq!(synced["account"]["subscription"], "free");
        assert_eq!(synced["account"]["account_owner"], "老板");
        assert_eq!(synced["account"]["assistant_name"], "Muse");
        assert_eq!(synced["account"]["bound_worker"], "muse-main");
        assert_eq!(synced["synced_worker"], "muse-main");
        assert_eq!(synced["account"]["status"], "active");

        // 5.5 核验成员与额度接口已同步收到邮箱与 90% 剩余额度
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/workers")
                    .header("authorization", &owner_auth)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(res.into_body(), 1024 * 64).await.unwrap();
        let wlist: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        let main_w = wlist["workers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["name"] == "muse-main")
            .unwrap();
        assert_eq!(main_w["email"], "alice@example.com");
        assert_eq!(main_w["remaining_percent"], 90.0);

        // 6. 删除账户
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(format!("/api/accounts/{acc_id}"))
                    .header("authorization", &owner_auth)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);

        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/accounts/{acc_id}"))
                    .header("authorization", &owner_auth)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn board_url_routes_and_login_next_redirect() {
        let app = build_router(test_state().await);
        let owner_auth = format!("Bearer {}", "a".repeat(64));

        // 1. 未登录访问 /accounts?tab=accounts 应 303 重定向至 /login?next=...
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/accounts")
                    .header("accept", "text/html")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
        assert_eq!(
            res.headers().get("location").and_then(|v| v.to_str().ok()),
            Some("/login?next=/accounts")
        );

        // 2. 已鉴权访问各看板路径均返回 200 HTML
        for path in [
            "/tasks",
            "/dispatch",
            "/chat",
            "/workers",
            "/accounts",
            "/enroll",
            "/schedules",
            "/events",
        ] {
            let res = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(path)
                        .header("authorization", &owner_auth)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::OK, "path={path}");
        }
    }

    #[tokio::test]
    async fn login_cookie_secure_and_authenticated_redirect() {
        let mut st = test_state().await;
        let mut auth = (*st.auth).clone();
        auth.force_hsts = true;
        st.auth = Arc::new(auth);
        let app = build_router(st);
        let owner_tok = "a".repeat(64);

        // 1. 即使开启 force_hsts，纯 HTTP 浏览器登录也不应下发 Secure Cookie，避免浏览器丢弃
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/login")
                    .header("host", "127.0.0.1:9529")
                    .header("origin", "http://127.0.0.1:9529")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({"token": owner_tok}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let cookie = res
            .headers()
            .get("set-cookie")
            .and_then(|v| v.to_str().ok())
            .unwrap()
            .to_string();
        assert!(cookie.contains("HttpOnly"), "cookie={cookie}");
        assert!(cookie.contains("SameSite=Strict"), "cookie={cookie}");
        assert!(!cookie.contains("Secure"), "HTTP login must not set Secure: {cookie}");
        let sid = cookie.split(';').next().unwrap().to_string();

        // 2. 携带会话 Cookie 访问 / 应返回 200 看板主页
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/")
                    .header("cookie", &sid)
                    .header("accept", "text/html")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);

        // 3. 已登录访问 /login、/login?next=/accounts、/login?next=/login 应直接重定向到主页或合法 next
        for (uri, expected) in [
            ("/login", "/"),
            ("/login?next=/accounts", "/accounts"),
            ("/login?next=/login", "/"),
            ("/login?next=//evil.example.com", "/"),
        ] {
            let res = app
                .clone()
                .oneshot(
                    Request::builder()
                        .uri(uri)
                        .header("cookie", &sid)
                        .header("accept", "text/html")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::SEE_OTHER, "uri={uri}");
            assert_eq!(
                res.headers().get("location").and_then(|v| v.to_str().ok()),
                Some(expected),
                "uri={uri}"
            );
        }

        // 4. HTTPS Origin 或 X-Forwarded-Proto: https 时正常附带 Secure
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/login")
                    .header("host", "hub.example.com")
                    .header("origin", "https://hub.example.com")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({"token": owner_tok}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let https_cookie = res
            .headers()
            .get("set-cookie")
            .and_then(|v| v.to_str().ok())
            .unwrap();
        assert!(https_cookie.contains("Secure"), "cookie={https_cookie}");
    }

    #[tokio::test]
    async fn group_chat_wake_inbox_isolation_merge_and_dissolve() {
        let app = build_router(test_state().await);
        let owner_auth = format!("Bearer {}", "a".repeat(64));

        // 预授权并入驻两个 worker：muse-alpha 与 muse-beta
        let mut tokens = std::collections::HashMap::new();
        for w in ["muse-alpha", "muse-beta"] {
            let pre = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/api/enroll/preauthorize")
                        .header("authorization", &owner_auth)
                        .header("content-type", "application/json")
                        .body(Body::from(serde_json::json!({"worker": w}).to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(pre.status(), StatusCode::OK);
            let pre_j: serde_json::Value =
                serde_json::from_slice(&axum::body::to_bytes(pre.into_body(), 1024 * 64).await.unwrap())
                    .unwrap();
            let code = pre_j["claim_code"].as_str().unwrap().to_string();

            let cl = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/api/enroll/claim")
                        .header("content-type", "application/json")
                        .body(Body::from(
                            serde_json::json!({"worker": w, "claim_code": code}).to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(cl.status(), StatusCode::OK);
            let cl_j: serde_json::Value =
                serde_json::from_slice(&axum::body::to_bytes(cl.into_body(), 1024 * 64).await.unwrap())
                    .unwrap();
            tokens.insert(w, format!("Bearer {}", cl_j["token"].as_str().unwrap()));
        }

        // 1. 主人给 muse-alpha 发群聊定向消息（支持 text 字段）
        let send = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/chat")
                    .header("authorization", &owner_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({"to": "muse-alpha", "text": "请检查线上状态"}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(send.status(), StatusCode::CREATED);
        let send_j: serde_json::Value =
            serde_json::from_slice(&axum::body::to_bytes(send.into_body(), 1024 * 64).await.unwrap())
                .unwrap();
        assert_eq!(send_j["wake_tasks"].as_array().unwrap().len(), 1);
        assert_eq!(send_j["message"]["from"], "owner");
        assert_eq!(send_j["message"]["text"], "请检查线上状态");

        // 2. muse-alpha 通过 /api/claim 领到 owner_chat_wake 任务且带 authorization 信封
        let claim = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/claim")
                    .header("authorization", &tokens["muse-alpha"])
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::json!({"worker": "muse-alpha"}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(claim.status(), StatusCode::OK);
        let env: serde_json::Value =
            serde_json::from_slice(&axum::body::to_bytes(claim.into_body(), 1024 * 64).await.unwrap())
                .unwrap();
        assert_eq!(env["protocol"], 1);
        assert_eq!(env["authorized"], true);
        assert_eq!(env["authorization"]["source"], "owner_chat_wake");
        assert_eq!(env["upstream_trusted"], false);
        assert_eq!(env["task"]["id"], env["task_id"]);

        // 3. 收件箱可见性隔离：muse-alpha 能看到且带游标，muse-beta 看不到该私聊
        let alpha_in = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/chat/inbox?limit=20")
                    .header("authorization", &tokens["muse-alpha"])
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(alpha_in.status(), StatusCode::OK);
        let alpha_j: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(alpha_in.into_body(), 1024 * 64).await.unwrap(),
        )
        .unwrap();
        assert_eq!(alpha_j["messages"].as_array().unwrap().len(), 1);
        assert!(alpha_j["scanned_after"].as_str().is_some());

        let beta_in = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/chat/inbox?limit=20")
                    .header("authorization", &tokens["muse-beta"])
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(beta_in.status(), StatusCode::OK);
        let beta_j: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(beta_in.into_body(), 1024 * 64).await.unwrap(),
        )
        .unwrap();
        assert_eq!(beta_j["messages"].as_array().unwrap().len(), 0);

        // 4. 连续发两条给 muse-beta 触发 Wake Merge（合并为同 1 条 wake 任务）
        let w1 = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/chat")
                    .header("authorization", &owner_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({"to": "muse-beta", "text": "第一条指令"}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let w1_j: serde_json::Value =
            serde_json::from_slice(&axum::body::to_bytes(w1.into_body(), 1024 * 64).await.unwrap())
                .unwrap();
        let w2 = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/chat")
                    .header("authorization", &owner_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({"to": "muse-beta", "text": "第二条补充"}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let w2_j: serde_json::Value =
            serde_json::from_slice(&axum::body::to_bytes(w2.into_body(), 1024 * 64).await.unwrap())
                .unwrap();
        assert_eq!(w1_j["wake_tasks"][0], w2_j["wake_tasks"][0]);

        // 5. muse-beta 回复「收到」：Intent Gate 零唤醒 + Wake Dissolve 消解其 pending 唤醒
        let ack = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/chat")
                    .header("authorization", &tokens["muse-beta"])
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::json!({"to": "all", "text": "收到"}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ack.status(), StatusCode::CREATED);
        let ack_j: serde_json::Value =
            serde_json::from_slice(&axum::body::to_bytes(ack.into_body(), 1024 * 64).await.unwrap())
                .unwrap();
        assert_eq!(ack_j["wake_tasks"].as_array().unwrap().len(), 0);

        // 消解后 muse-beta 再 claim 应为 204（无残留 pending wake）
        let beta_claim = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/claim")
                    .header("authorization", &tokens["muse-beta"])
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::json!({"worker": "muse-beta"}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(beta_claim.status(), StatusCode::NO_CONTENT);
    }

    #[tokio::test]
    async fn p1_security_locks_preauth_revoke_and_claim_id_guard() {
        let app = build_router(test_state().await);
        let owner_auth = format!("Bearer {}", "a".repeat(64));

        // 入驻 muse-sec
        let pre = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/enroll/preauthorize")
                    .header("authorization", &owner_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::json!({"worker": "muse-sec"}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let pre_j: serde_json::Value =
            serde_json::from_slice(&axum::body::to_bytes(pre.into_body(), 1024 * 64).await.unwrap())
                .unwrap();
        let cl = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/enroll/claim")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({"worker": "muse-sec", "claim_code": pre_j["claim_code"]})
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let cl_j: serde_json::Value =
            serde_json::from_slice(&axum::body::to_bytes(cl.into_body(), 1024 * 64).await.unwrap())
                .unwrap();
        let w_auth = format!("Bearer {}", cl_j["token"].as_str().unwrap());

        // 1. /api/enroll/preauthorize/revoke 不得吊销已入驻 worker 的线上令牌
        let rev = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/enroll/preauthorize/revoke")
                    .header("authorization", &owner_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::json!({"worker": "muse-sec"}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(rev.status(), StatusCode::OK);
        let who = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/whoami")
                    .header("authorization", &w_auth)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(who.status(), StatusCode::OK);

        // 2. 资源锁 claim + release 完整闭环
        let lock_res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/locks/claim")
                    .header("authorization", &w_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({"path": "repo/main.rs", "ttl": 60}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(lock_res.status(), StatusCode::OK);
        let rel_res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/locks/release")
                    .header("authorization", &w_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::json!({"path": "repo/main.rs"}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(rel_res.status(), StatusCode::OK);
        let rel_j: serde_json::Value =
            serde_json::from_slice(&axum::body::to_bytes(rel_res.into_body(), 1024 * 64).await.unwrap())
                .unwrap();
        assert_eq!(rel_j["released"], true);

        // 3. 缺省 claim_id 提交心跳必须被 409 拒绝
        let create = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/tasks")
                    .header("authorization", &owner_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({"title": "t1", "prompt": "p1", "assigned_worker": "muse-sec"})
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(create.status(), StatusCode::CREATED);
        let claim = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/claim")
                    .header("authorization", &w_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::json!({"worker": "muse-sec"}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let env: serde_json::Value =
            serde_json::from_slice(&axum::body::to_bytes(claim.into_body(), 1024 * 64).await.unwrap())
                .unwrap();
        let hb_bad = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/message")
                    .header("authorization", &w_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "type": "heartbeat",
                            "task_id": env["task_id"],
                            "worker": "muse-sec"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(hb_bad.status(), StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn version_policy_target_control_and_outdated_detection() {
        assert!(muse_core::is_newer_version("0.8.10", "0.8.7"));
        assert!(muse_core::is_newer_version("v0.9.0", "0.8.7"));
        assert!(!muse_core::is_newer_version("0.8.7", "0.8.7"));
        assert!(!muse_core::is_newer_version("0.8.6", "0.8.7"));

        let app = build_router(test_state().await);
        let owner_auth = format!("Bearer {}", "a".repeat(64));

        // 1. 默认 GET /api/version 返回当前 hub_version 且 auto_update=true
        let v0 = app
            .clone()
            .oneshot(Request::builder().uri("/api/version").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(v0.status(), StatusCode::OK);
        let v0_j: serde_json::Value =
            serde_json::from_slice(&axum::body::to_bytes(v0.into_body(), 1024 * 64).await.unwrap())
                .unwrap();
        assert_eq!(v0_j["hub_version"], muse_core::VERSION);
        assert_eq!(v0_j["target_version"], muse_core::VERSION);
        assert_eq!(v0_j["auto_update"], true);

        // 2. 通过 POST /api/client-config 动态指定目标版本为 0.9.0
        let set = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/client-config")
                    .header("authorization", &owner_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({"target_version": "0.9.0", "auto_update": true})
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(set.status(), StatusCode::OK);
        let set_j: serde_json::Value =
            serde_json::from_slice(&axum::body::to_bytes(set.into_body(), 1024 * 64).await.unwrap())
                .unwrap();
        assert_eq!(set_j["target_version"], "0.9.0");

        // 3. 注册一个旧版本 worker (0.8.6)，GET /api/workers 应标出 outdated=true
        let reg = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/workers")
                    .header("authorization", &owner_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({"worker": "muse-old", "version": "0.8.6"}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(reg.status(), StatusCode::OK);

        let ws = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/workers")
                    .header("authorization", &owner_auth)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ws.status(), StatusCode::OK);
        let ws_j: serde_json::Value =
            serde_json::from_slice(&axum::body::to_bytes(ws.into_body(), 1024 * 64).await.unwrap())
                .unwrap();
        assert_eq!(ws_j["target_version"], "0.9.0");
        let w = ws_j["workers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["name"] == "muse-old")
            .unwrap();
        assert_eq!(w["outdated"], true);
        assert_eq!(w["latest_version"], "0.9.0");

        // 4. GET /api/protocol.md 返回带当前版本号与中枢地址的协议规范文档
        let doc = app
            .clone()
            .oneshot(Request::builder().uri("/api/protocol.md").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(doc.status(), StatusCode::OK);
        assert_eq!(
            doc.headers().get("x-muse-version").and_then(|v| v.to_str().ok()),
            Some(muse_core::VERSION)
        );
        let doc_text = String::from_utf8(
            axum::body::to_bytes(doc.into_body(), 1024 * 128).await.unwrap().to_vec(),
        )
        .unwrap();
        assert!(doc_text.contains("/api/message"));
        assert!(doc_text.contains("/api/accounts/quota"));
        assert!(doc_text.contains(muse_core::VERSION));
    }

    #[tokio::test]
    async fn secrets_maintenance_and_claim_replay_parity() {
        let app = build_router(test_state().await);
        let owner_auth = format!("Bearer {}", "a".repeat(64));

        // 入驻 muse-k1
        let pre = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/enroll/preauthorize")
                    .header("authorization", &owner_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::json!({"worker": "muse-k1"}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        let pre_j: serde_json::Value =
            serde_json::from_slice(&axum::body::to_bytes(pre.into_body(), 1024 * 64).await.unwrap())
                .unwrap();
        let cl = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/enroll/claim")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({"worker": "muse-k1", "claim_code": pre_j["claim_code"]})
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let cl_j: serde_json::Value =
            serde_json::from_slice(&axum::body::to_bytes(cl.into_body(), 1024 * 64).await.unwrap())
                .unwrap();
        let k1_auth = format!("Bearer {}", cl_j["token"].as_str().unwrap());

        // 1. 注册 32 字节 X25519 公钥并列出全部公钥
        use base64::Engine as _;
        let pub_b64 = base64::engine::general_purpose::STANDARD.encode([7u8; 32]);
        let reg_pk = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/secrets/pubkey")
                    .header("authorization", &k1_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::json!({"public_key": pub_b64}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(reg_pk.status(), StatusCode::CREATED);
        let pk_j: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(reg_pk.into_body(), 1024 * 64).await.unwrap(),
        )
        .unwrap();
        let fp = pk_j["fingerprint"].as_str().unwrap().to_string();
        assert_eq!(fp.len(), 64);

        let list_pk = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/secrets/pubkey")
                    .header("authorization", &owner_auth)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(list_pk.status(), StatusCode::OK);
        let list_pk_j: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(list_pk.into_body(), 1024 * 64).await.unwrap(),
        )
        .unwrap();
        assert_eq!(list_pk_j["pubkeys"].as_array().unwrap().len(), 1);

        // 2. 发送加密包，校验 recipient_fp + 阅后即焚
        let put_s = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/secrets")
                    .header("authorization", &owner_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "to": "muse-k1",
                            "label": "DEPLOY_KEY",
                            "epk": "AAAA",
                            "nonce": "BBBB",
                            "ciphertext": "CCCC",
                            "recipient_fp": fp,
                            "burn_after_fetch": true
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(put_s.status(), StatusCode::CREATED);
        let put_s_j: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(put_s.into_body(), 1024 * 64).await.unwrap(),
        )
        .unwrap();
        let sid = put_s_j["id"].as_str().unwrap().to_string();

        // 非收件人（owner）读取应返回 403
        let wrong = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/secrets/{sid}"))
                    .header("authorization", &owner_auth)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(wrong.status(), StatusCode::FORBIDDEN);

        // 收件人 muse-k1 取回后即焚
        let ok_take = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/secrets/{sid}"))
                    .header("authorization", &k1_auth)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok_take.status(), StatusCode::OK);
        let burned = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/secrets/{sid}"))
                    .header("authorization", &k1_auth)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(burned.status(), StatusCode::NOT_FOUND);

        // 3. /api/claim 幂等键回放 + 终态归档与恢复
        let c_task = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/tasks")
                    .header("authorization", &owner_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "title": "arch-task",
                            "prompt": "do it",
                            "assigned_worker": "muse-k1",
                            "idempotency_key": "idem-arch-1"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(c_task.status(), StatusCode::CREATED);

        let cl1 = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/claim")
                    .header("authorization", &k1_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({"worker": "muse-k1", "claim_idempotency_key": "ck-1"})
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let cl1_j: serde_json::Value =
            serde_json::from_slice(&axum::body::to_bytes(cl1.into_body(), 1024 * 64).await.unwrap())
                .unwrap();
        let cl2 = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/claim")
                    .header("authorization", &k1_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({"worker": "muse-k1", "claim_idempotency_key": "ck-1"})
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let cl2_j: serde_json::Value =
            serde_json::from_slice(&axum::body::to_bytes(cl2.into_body(), 1024 * 64).await.unwrap())
                .unwrap();
        assert_eq!(cl1_j["claim_id"], cl2_j["claim_id"]);

        // 完成任务 -> 归档 -> 回滚预检 -> 恢复
        let tid = cl1_j["task_id"].as_str().unwrap().to_string();
        let cid = cl1_j["claim_id"].as_str().unwrap().to_string();
        let done = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/message")
                    .header("authorization", &k1_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "type": "result",
                            "task_id": tid,
                            "worker": "muse-k1",
                            "claim_id": cid,
                            "ok": true,
                            "result": "all good"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(done.status(), StatusCode::OK);

        let arch = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/maintenance/archive")
                    .header("authorization", &owner_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::json!({"ids": [tid]}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(arch.status(), StatusCode::OK);
        let arch_j: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(arch.into_body(), 1024 * 64).await.unwrap(),
        )
        .unwrap();
        assert_eq!(arch_j["count"], 1);

        let rb = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/maintenance/rollback-payloads")
                    .header("authorization", &owner_auth)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(rb.status(), StatusCode::OK);
        let rb_j: serde_json::Value =
            serde_json::from_slice(&axum::body::to_bytes(rb.into_body(), 1024 * 64).await.unwrap())
                .unwrap();
        assert_eq!(rb_j["count"], 1);

        let unarch = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/maintenance/unarchive")
                    .header("authorization", &owner_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::json!({"ids": [tid]}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unarch.status(), StatusCode::OK);
        let unarch_j: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(unarch.into_body(), 1024 * 64).await.unwrap(),
        )
        .unwrap();
        assert_eq!(unarch_j["count"], 1);
    }

    #[tokio::test]
    async fn account_long_lived_token_rotation_and_enroll_flow() {
        let app = build_router(test_state().await);
        let owner_auth = format!("Bearer {}", "a".repeat(64));

        // 1. 创建 Muse 账户，默认自动生成永久有效长期令牌
        let create = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/accounts")
                    .header("authorization", &owner_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "email": "perm@example.com",
                            "bound_worker": "muse-perm"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(create.status(), StatusCode::CREATED);
        let c_j: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(create.into_body(), 1024 * 64).await.unwrap(),
        )
        .unwrap();
        let acc_id = c_j["account"]["id"].as_str().unwrap().to_string();
        let tok1 = c_j["account"]["api_token"].as_str().unwrap().to_string();
        assert_eq!(tok1.len(), 64);
        assert!(c_j["account"]["token_expires_at"].is_null());

        // 2. 直接使用该账户永久令牌调用 /api/whoami 鉴权成功
        let who1 = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/whoami")
                    .header("authorization", format!("Bearer {tok1}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(who1.status(), StatusCode::OK);
        let who1_j: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(who1.into_body(), 1024 * 64).await.unwrap(),
        )
        .unwrap();
        assert_eq!(who1_j["worker"], "muse-perm");
        assert!(who1_j["token_expires"].is_null());

        // 3. GET /api/accounts/{id}/enroll 返回使用 --token 的免过期入驻命令
        let enr = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/accounts/{acc_id}/enroll"))
                    .header("authorization", &owner_auth)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(enr.status(), StatusCode::OK);
        let enr_j: serde_json::Value =
            serde_json::from_slice(&axum::body::to_bytes(enr.into_body(), 1024 * 64).await.unwrap())
                .unwrap();
        assert_eq!(enr_j["permanent"], true);
        assert!(enr_j["rust_command"].as_str().unwrap().contains(&format!("--token {tok1}")));

        // 4. 后台换令牌并设置 30 天有效期 -> 旧令牌立刻 401，新令牌 200 且返回到期时间
        let rot = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/accounts/{acc_id}/token"))
                    .header("authorization", &owner_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::json!({"ttl_days": 30}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(rot.status(), StatusCode::OK);
        let rot_j: serde_json::Value =
            serde_json::from_slice(&axum::body::to_bytes(rot.into_body(), 1024 * 64).await.unwrap())
                .unwrap();
        let tok2 = rot_j["token"].as_str().unwrap().to_string();
        assert_ne!(tok1, tok2);
        assert_eq!(rot_j["permanent"], false);

        let old_who = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/whoami")
                    .header("authorization", format!("Bearer {tok1}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(old_who.status(), StatusCode::UNAUTHORIZED);

        let new_who = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/whoami")
                    .header("authorization", format!("Bearer {tok2}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(new_who.status(), StatusCode::OK);
        let new_who_j: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(new_who.into_body(), 1024 * 64).await.unwrap(),
        )
        .unwrap();
        assert!(new_who_j["token_expires"].as_f64().is_some());

        // 5. 集群入驻自动复用匹配 bound_worker 的账户令牌
        let clu = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/enroll/cluster")
                    .header("authorization", &owner_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "members": [{"worker": "muse-perm", "role_label": "老大", "capabilities": ["ops"]}]
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(clu.status(), StatusCode::OK);
        let clu_j: serde_json::Value =
            serde_json::from_slice(&axum::body::to_bytes(clu.into_body(), 1024 * 64).await.unwrap())
                .unwrap();
        assert_eq!(clu_j["members"][0]["auth_mode"], "account_token");
        assert!(clu_j["members"][0]["rust_command"]
            .as_str()
            .unwrap()
            .contains(&format!("--token {tok2}")));

        // 6. 新成员首次心跳注册自动派发一次性「首次报到与额度上报」任务，且第二次心跳不重复派发
        let reg1 = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/workers")
                    .header("authorization", format!("Bearer {tok2}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({"worker": "muse-perm", "capabilities": ["image"]})
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(reg1.status(), StatusCode::OK);
        let reg1_j: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(reg1.into_body(), 1024 * 64).await.unwrap(),
        )
        .unwrap();
        assert!(reg1_j["onboarding_task_id"].as_str().is_some());

        let reg2 = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/workers")
                    .header("authorization", format!("Bearer {tok2}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({"worker": "muse-perm", "capabilities": ["image"]})
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let reg2_j: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(reg2.into_body(), 1024 * 64).await.unwrap(),
        )
        .unwrap();
        assert!(reg2_j["onboarding_task_id"].is_null());

        // muse-perm 调 /api/claim 立刻领到该 onboarding_checkin 任务
        let cl_onb = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/claim")
                    .header("authorization", format!("Bearer {tok2}"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({"worker": "muse-perm", "capabilities": ["image"]})
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(cl_onb.status(), StatusCode::OK);
        let onb_env: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(cl_onb.into_body(), 1024 * 64).await.unwrap(),
        )
        .unwrap();
        assert_eq!(onb_env["context"], "onboarding_checkin");
        assert_eq!(onb_env["priority"], 850);
    }

    #[tokio::test]
    async fn e2e_chat_cursor_no_replay_caps_preserve_and_security_boundaries() {
        let app = build_router(test_state().await);
        let owner_auth = format!("Bearer {}", "a".repeat(64));

        // 1. 创建带能力标签的账户 muse-img（image, design）与 muse-other
        let c1 = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/accounts")
                    .header("authorization", &owner_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({"email": "img@example.com", "bound_worker": "muse-img"})
                            .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let c1_j: serde_json::Value =
            serde_json::from_slice(&axum::body::to_bytes(c1.into_body(), 1024 * 64).await.unwrap())
                .unwrap();
        let acc1_id = c1_j["account"]["id"].as_str().unwrap().to_string();

        // 给 muse-img 赋予能力上限 ["image", "design"]
        let rot1 = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/api/accounts/{acc1_id}/token"))
                    .header("authorization", &owner_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({"capabilities": ["image", "design"]}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let rot1_j: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(rot1.into_body(), 1024 * 64).await.unwrap(),
        )
        .unwrap();
        let img_auth = format!("Bearer {}", rot1_j["token"].as_str().unwrap());

        // 2. muse-img 省略 capabilities 发心跳（先领走自动 onboarding 任务）并领取需 ["image"] 的任务
        let _ = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/workers")
                    .header("authorization", &img_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::json!({"worker": "muse-img"}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        // 消费掉自动派发的 onboarding_checkin 任务
        let _ = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/claim")
                    .header("authorization", &img_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::json!({"worker": "muse-img"}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();

        // 派发一个需要 ["image"] 能力的任务，muse-img 省略 capabilities 仍能成功认领（验证 Bug #2/#3/#4 修复）
        let t_img = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/tasks")
                    .header("authorization", &owner_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "title": "draw banner",
                            "prompt": "make banner",
                            "required_capabilities": ["image"]
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(t_img.status(), StatusCode::CREATED);

        let cl_img = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/claim")
                    .header("authorization", &img_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::json!({"worker": "muse-img"}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(cl_img.status(), StatusCode::OK);
        let cl_img_j: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(cl_img.into_body(), 1024 * 64).await.unwrap(),
        )
        .unwrap();
        assert_eq!(cl_img_j["title"], "draw banner");

        // 3. 收件箱游标 after 不得重复回放游标消息本身（验证 Bug #1 修复）
        let _ = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/chat")
                    .header("authorization", &owner_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({"to": "muse-img", "text": "第一条消息"}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let in1 = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/chat/inbox?limit=20")
                    .header("authorization", &img_auth)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let in1_j: serde_json::Value =
            serde_json::from_slice(&axum::body::to_bytes(in1.into_body(), 1024 * 64).await.unwrap())
                .unwrap();
        assert_eq!(in1_j["messages"].as_array().unwrap().len(), 1);
        let cur = in1_j["scanned_after"].as_str().unwrap().to_string();

        let in2 = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/chat/inbox?limit=20&after={cur}"))
                    .header("authorization", &img_auth)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let in2_j: serde_json::Value =
            serde_json::from_slice(&axum::body::to_bytes(in2.into_body(), 1024 * 64).await.unwrap())
                .unwrap();
        assert_eq!(in2_j["messages"].as_array().unwrap().len(), 0);

        // 4. 文件上传 XSS 净化（text/html -> application/octet-stream + nosniff）
        let up = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/files?name=evil.html&to=muse-img")
                    .header("authorization", &owner_auth)
                    .header("content-type", "text/html")
                    .body(Body::from("<script>alert(1)</script>"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(up.status(), StatusCode::CREATED);
        let up_j: serde_json::Value =
            serde_json::from_slice(&axum::body::to_bytes(up.into_body(), 1024 * 64).await.unwrap())
                .unwrap();
        let fid = up_j["id"].as_str().unwrap();
        let dl = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/files/{fid}"))
                    .header("authorization", &img_auth)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(dl.status(), StatusCode::OK);
        assert_eq!(
            dl.headers().get("content-type").and_then(|v| v.to_str().ok()),
            Some("application/octet-stream")
        );
        assert_eq!(
            dl.headers().get("x-content-type-options").and_then(|v| v.to_str().ok()),
            Some("nosniff")
        );

        // 5. 站点授权审批自动恢复 input_required 任务
        let tid = cl_img_j["task_id"].as_str().unwrap();
        let cid = cl_img_j["claim_id"].as_str().unwrap();
        let _ = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/message")
                    .header("authorization", &img_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "type": "input_required",
                            "task_id": tid,
                            "worker": "muse-img",
                            "claim_id": cid,
                            "input_request": {"site": "api.partner.example", "reason": "need allow"}
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let _ = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/auth-requests")
                    .header("authorization", &img_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({"site": "api.partner.example", "task_id": tid}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let appr = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/auth-requests/approve")
                    .header("authorization", &owner_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({"site": "api.partner.example"}).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(appr.status(), StatusCode::OK);
        let appr_j: serde_json::Value = serde_json::from_slice(
            &axum::body::to_bytes(appr.into_body(), 1024 * 64).await.unwrap(),
        )
        .unwrap();
        assert!(appr_j["resumed_task_ids"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x.as_str() == Some(tid)));

        // 6. 修改 owner token 必须校验 current_token
        let bad_rot = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/settings/owner-token")
                    .header("authorization", &owner_auth)
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "current_token": "wrong_token",
                            "new_token": "NewStrongOwnerToken_1234567890abcdef"
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(bad_rot.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn e2e_real_tcp_server_and_muse_cli_binary_full_chain() {
        // 查找已编译的 muse-cli 二进制（target/debug/muse-cli）
        let cli_bin = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent()?.parent().map(|d| d.join("muse-cli")))
            .expect("resolve target/debug/muse-cli");
        if !cli_bin.exists() {
            // 若未预编译 muse-cli，直接跳过避免单独 cargo test -p muse-hub 误报
            return;
        }

        let state = test_state().await;
        let owner_auth = format!("Bearer {}", "a".repeat(64));
        let app = build_router(state);

        // 启动真实 TCP 监听服务器
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hub_url = format!("http://127.0.0.1:{}", addr.port());
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let http = reqwest::Client::new();
        // 1. 创建账户获取永久令牌
        let acc_res: serde_json::Value = http
            .post(format!("{hub_url}/api/accounts"))
            .header("Authorization", &owner_auth)
            .json(&serde_json::json!({"email": "e2e@example.com", "bound_worker": "muse-e2e"}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let tok = acc_res["account"]["api_token"].as_str().unwrap().to_string();

        let fake_home = tempfile::tempdir().unwrap();
        let run_cli = |args: &[&str]| {
            let cli_bin = cli_bin.clone();
            let home = fake_home.path().to_path_buf();
            let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
            async move {
                tokio::process::Command::new(&cli_bin)
                    .env("HOME", home)
                    .args(&args)
                    .output()
                    .await
                    .expect("spawn muse-cli")
            }
        };

        // 2. muse-cli switch --token 入驻 + 校验 whoami + 同步 PROTOCOL.md
        let sw = run_cli(&[
            "switch",
            "--hub",
            &hub_url,
            "--worker",
            "muse-e2e",
            "--token",
            &tok,
            "--allow-http",
        ])
        .await;
        assert!(sw.status.success(), "switch stderr: {}", String::from_utf8_lossy(&sw.stderr));
        assert!(fake_home.path().join(".muse-hub/token").exists());
        assert!(fake_home.path().join(".muse-hub/config.json").exists());
        assert!(fake_home.path().join(".muse-hub/PROTOCOL.md").exists());

        // 3. muse-cli whoami（不传任何 hub/token 参数，纯读本地配置）
        let who = run_cli(&["whoami", "--allow-http"]).await;
        assert!(who.status.success(), "whoami stderr: {}", String::from_utf8_lossy(&who.stderr));
        let who_j: serde_json::Value = serde_json::from_slice(&who.stdout).unwrap();
        assert_eq!(who_j["worker"], "muse-e2e");

        // 4. muse-cli poll --once（无参心跳 + 自动领到 onboarding_checkin 任务写入 spool）
        let pl = run_cli(&["poll", "--once", "--allow-http"]).await;
        assert!(pl.status.success(), "poll stderr: {}", String::from_utf8_lossy(&pl.stderr));

        // 5. prescreen -> wake -> drain-owner -> ack-id -> prescreen -> silent
        let pre1 = run_cli(&["poll", "--prescreen"]).await;
        assert!(pre1.status.success());
        let pre1_j: serde_json::Value = serde_json::from_slice(&pre1.stdout).unwrap();
        assert_eq!(pre1_j["action"], "wake");

        let dr = run_cli(&["poll", "--drain-owner", "muse-e2e"]).await;
        assert!(dr.status.success());
        let dr_j: serde_json::Value = serde_json::from_slice(&dr.stdout).unwrap();
        let items = dr_j["items"].as_array().unwrap();
        assert_eq!(items.len(), 1);
        let item_id = items[0]["id"].as_str().unwrap().to_string();
        let lease_tok = items[0]["lease_token"].as_str().unwrap().to_string();

        let ack = run_cli(&["poll", "--ack-id", &item_id, "--ack-lease-token", &lease_tok]).await;
        assert!(ack.status.success());
        let ack_j: serde_json::Value = serde_json::from_slice(&ack.stdout).unwrap();
        assert_eq!(ack_j["ok"], true);

        let pre2 = run_cli(&["poll", "--prescreen"]).await;
        let pre2_j: serde_json::Value = serde_json::from_slice(&pre2.stdout).unwrap();
        assert_eq!(pre2_j["action"], "silent");

        // 6. muse-cli update --check
        let upd = run_cli(&["update", "--check", "--allow-http"]).await;
        assert!(upd.status.success(), "update stderr: {}", String::from_utf8_lossy(&upd.stderr));
        let upd_j: serde_json::Value = serde_json::from_slice(&upd.stdout).unwrap();
        assert_eq!(upd_j["ok"], true);
        assert_eq!(upd_j["needs_update"], false);

        // 7. 模拟 Docker healthcheck：干净 HOME 下仅传 --hub + --token 调用 whoami（无需 --worker）
        let empty_home = tempfile::tempdir().unwrap();
        let hc = tokio::process::Command::new(&cli_bin)
            .env("HOME", empty_home.path())
            .args(["whoami", "--hub", &hub_url, "--token", &"a".repeat(64), "--allow-http"])
            .output()
            .await
            .expect("spawn healthcheck whoami");
        assert!(hc.status.success(), "healthcheck whoami stderr: {}", String::from_utf8_lossy(&hc.stderr));

        srv.abort();
    }
}
