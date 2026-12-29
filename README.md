# Muse Task Rust

高性能、零外部运行时依赖的纯 Rust 多 Agent 任务调度中枢与单二进制客户端（`muse-hub` + `muse-cli`）。

## 核心特性

- **轻量单二进制架构**：服务端 `muse-hub` 与客户端 `muse-cli` 均为原生编译的 Rust 单二进制，内嵌 Web 控制台（浅/深双主题、中英文切换、零外部 CDN 依赖），支持离线与内网部署。
- **DAG 调度与并发治理**：支持任务依赖图（`depends_on`）、优先级、指定/按能力路由、租约超时回收、额度让行与 Watchdog 后台守护。
- **SQLite / PostgreSQL 双存储引擎**：默认开箱即用的 SQLite WAL 模式，生产环境可通过 `DATABASE_URL` 一键切换至 PostgreSQL 16 高并发存储，自动建表与无损迁移。
- **群聊协作与零 Token 唤醒**：内置任务群聊、附件隔离、主机/成员定向唤醒与 mbark / ntfy / Bark / Telegram / Webhook 通知通道，支持 SSE 门铃与本地 Spool 预筛。
- **默认安全（Fail-Closed）**：强制强令牌校验、常量时间比对、`HttpOnly; SameSite=Strict` 登录 Cookie、同源 `Origin` 校验、出站 SSRF 与重定向拦截、X25519 + ChaCha20-Poly1305 阅后即焚加密信封、子进程环境变量隔离以及结果防泄露护栏。
- **外部订单与双向回调**：提供幂等订单下发（`POST /api/orders`）、状态聚合查询（`GET /api/orders/{order_id}`）与带 HMAC-SHA256 签名的 Webhook 异步回调。
- **自托管客户端分发与自动更新**：内置 `/downloads/muse-cli*` 二进制分发与 SHA-256 校验，支持客户端版本策略控制与自动升级。

## Workspace 结构

| Crate | 职责 |
| :--- | :--- |
| `crates/muse-core` | 核心任务状态机、DAG 调度、额度让行、身份与令牌校验、结果护栏、汇总导出 |
| `crates/muse-store` | SQLite WAL 与 PostgreSQL 双引擎持久化（自动迁移与崩溃恢复） |
| `crates/muse-notify` | 出站 SSRF / 无重定向防护（`netguard`）、多通道通知与任务级 HMAC Webhook 回调 |
| `crates/muse-hub` | `axum` HTTP/API 服务端、鉴权、内嵌 Web 控制台、二进制自托管分发与 Watchdog |
| `crates/muse-cli` | 单二进制客户端（`switch` / `whoami` / `poll` / `wake` / `worker` / `update` / `keygen` / `seal` / `unseal`） |

## 快速开始

### 1. 编译与测试

```bash
# 运行全量单元测试与集成测试
cargo test --workspace

# 编译 Release 二进制
cargo build --release --workspace
```

### 2. 本地开发启动

```bash
# 仅限本地回环地址（127.0.0.1）免鉴权开发调试
ALLOW_NO_AUTH=1 HOST=127.0.0.1 PORT=9529 DB_PATH=coordinator.db cargo run -p muse-hub
```

### 3. 生产启动（单二进制）

```bash
COORDINATOR_OWNER_TOKEN="$(openssl rand -hex 32)" \
PUBLIC_HUB_URL="https://hub.example.com" \
HOST=127.0.0.1 PORT=9529 \
cargo run --release -p muse-hub
```

### 4. Docker Compose 部署（含 PostgreSQL 16）

```bash
cd deploy
cp muse-hub.env.example .env
chmod 600 .env
# 在 .env 中填入 POSTGRES_PASSWORD、COORDINATOR_OWNER_TOKEN、PUBLIC_HUB_URL 等配置
docker compose up -d --build
```

## 客户端常用命令（`muse-cli`）

```bash
# 校验当前身份与连通性
muse-cli whoami --hub https://hub.example.com --token "$TOKEN"

# 使用一次性领取码入驻中枢
muse-cli switch --hub https://hub.example.com --worker worker-01 --claim-code "$CLAIM_CODE"

# 轮询任务并写入本地 Spool
muse-cli poll --hub https://hub.example.com --worker worker-01 --interval 5

# 生成 X25519 密钥对用于端到端加密信封
muse-cli keygen
```

## 文档索引

- [生产部署规范](docs/DEPLOY-STANDARD.md)：Docker Compose + PostgreSQL 16 + Caddy 反向代理、备份回滚与验收清单
- [外部业务系统对接指南](docs/BIZ-INTEGRATION.md)：订单 API、HMAC-SHA256 Webhook 回调与轮询查询
- [界面设计规范](DESIGN.md)：后台控制台双主题 Token、排版与移动端适配规范

## License

MIT
