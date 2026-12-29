# AGENTS.md · Muse Task Rust

本文件为 AI Agent 与开发者在 `muse-task-rust` 仓库中的工程开发规范、安全红线、部署约束与 Git 操作规范。

---

## 0. 核心规范文档索引

动手前请按任务类型先查阅对应文档，避免偏离既有标准：

- **UI 与视觉规范**：[DESIGN.md](DESIGN.md)（浅/深双主题 Token、输入框边界、WCAG AA 对比度、移动端底线）
- **生产部署规范**：[docs/DEPLOY-STANDARD.md](docs/DEPLOY-STANDARD.md)（标准部署架构、Caddy 反代、备份回滚与上线验收清单）
- **外部业务对接规范**：[docs/BIZ-INTEGRATION.md](docs/BIZ-INTEGRATION.md)（`POST /api/orders`、`GET /api/orders/{order_id}`、HMAC Webhook 回调）

---

## 1. 项目定位与 Crate 边界

本项目是纯 Rust 实现的多 Agent 任务调度中枢与单二进制客户端（**Muse Task Rust**），**严禁引入外部脚本运行时依赖或第三方脚本下载链接**。

| Crate | 职责边界 | 禁止事项 |
| --- | --- | --- |
| `crates/muse-core` | 任务状态机、DAG、调度与额度让行、身份校验、结果护栏、汇总 | 禁止引入网络/磁盘 IO 或 HTTP 框架依赖 |
| `crates/muse-store` | SQLite WAL 持久化（18 张表 + 自动迁移 + 崩溃恢复） | 禁止破坏旧库兼容或修改 `processed_keys` 单列结构 |
| `crates/muse-notify` | `netguard` 出站防护、Bark/TG/Webhook/mbark/ntfy 与任务级 HMAC 回调 | 禁止跳过 `check_url` 或开启自动 HTTP 重定向 |
| `crates/muse-hub` | `axum` HTTP/API、鉴权、内嵌看板、自托管 `/install.sh` 与 `/downloads/*`、Watchdog | 禁止在路由层堆砌核心调度逻辑（应下沉到 `muse-core`） |
| `crates/muse-cli` | 单二进制客户端（`switch` / `whoami` / `poll` / `wake` / `worker` / `keygen` / `seal` / `unseal`） | 禁止把令牌打印到日志或暴露给子进程环境变量 |

---

## 2. 开发规范

1. **代码风格与错误处理**：
   - 库层（`muse-core` / `muse-store` / `muse-notify`）统一使用 `thiserror` 强类型错误；应用入口（`muse-hub` / `muse-cli`）使用 `anyhow`。
   - 生产路径禁止裸 `.unwrap()` 处理外部输入或 IO 错误（仅允许编译期已保证的静态正则/常量或单元测试中使用）。
   - 单函数保持单一职责，避免把新功能直接堆成巨型函数；修改共享逻辑优先从源头改，不靠局部打补丁掩盖。
2. **数据兼容与护栏**：
   - `tasks` 表新增列必须在 `crates/muse-store/src/schema.rs` 的 `ensure_task_columns` 中补齐 `ALTER TABLE`，确保无损接管历史 `coordinator.db`。
   - 单条任务 `result` 载荷上限 `50KB`，且自动拦截常见私钥/API Key 泄露模式；大产物统一走 `/api/files` 或外部 CDN 引用。
3. **测试与构建门禁**：
   - 任何代码改动提交前必须保持 **零编译警告** 并通过全量单测；涉及 API、鉴权、存储、回调或额度改动，必须同步通过黑盒回归脚本。

```bash
# 1. 全量 Rust 单元测试与集成测试
cargo test --workspace

# 2. 开发构建 + 黑盒兼容回归（旧库兼容 / 订单与 HMAC 回调 / 额度监控）
cargo build --workspace
python3 tests/blackbox_compat.py

# 3. Release 静态优化构建
cargo build --release --workspace
```

---

## 3. 安全与可靠性红线（不可破坏）

1. **Fail-Closed 启动**：令牌长度 `< 32`、命中占位符、主人/共享/Worker 令牌重复、或非回环地址开启 `ALLOW_NO_AUTH=1` 时必须拒绝启动；所有令牌/哈希/HMAC 校验统一使用 `muse_core::constant_time_eq`。
2. **Web 与接口防护**：登录 Cookie 强制 `HttpOnly; SameSite=Strict`（HTTPS 或 `COORDINATOR_HSTS=1` 时附 `Secure`）；`POST`/`DELETE` 校验同源 `Origin`；`/downloads/{name}` 严格限制 `muse-cli*` 前缀并拦截路径穿越。
3. **出站与子进程隔离**：所有外发通知与 `callback_url` 必须经 `muse_notify::check_url` 校验（防明文与 SSRF）并禁用重定向；`muse-cli worker` 拉起外部命令前必须经 `procutil::strip_sensitive_env` 剥离全部密钥环境变量。
4. **自托管分发**：通过 `PUBLIC_HUB_URL` 配置对外域名（如 `https://hub.example.com`）；所有 Muse 入驻安装与二进制下载统一走 `{PUBLIC_HUB_URL}/install.sh` 与 `{PUBLIC_HUB_URL}/downloads/muse-cli`。

---

## 4. 前端 UI 规范

- 后台界面（`crates/muse-hub/src/board.rs`）严格遵循 [DESIGN.md](DESIGN.md)：
  - 零外部 CDN 依赖，全部样式与 16px 线性 SVG 图标内嵌；
  - 浅/深双主题与中英文文案同步维护，输入框保持清晰边界（`--input-bg` + `--input-border`），文字对比度满足 WCAG AA（≥4.5:1）；
  - 告警胶囊仅留给需人工介入的异常（`failed` / `input_required` / `离线`），常规状态用中性纯文字；
  - `390×844` 移动端输入框保持 `16px` 防缩放，表格支持平滑横向滚动；
  - UI 改动完成后须实机/截图验证并确认无控制台错误。

---

## 5. 生产部署规范

所有线上环境部署与更新必须严格遵循 [docs/DEPLOY-STANDARD.md](docs/DEPLOY-STANDARD.md)：

1. **端口与凭据**：容器仅绑定 `127.0.0.1:9529:9529`，严禁暴露 `0.0.0.0:9529`；`deploy/.env` 权限必须 `600`，严禁生产开启 `ALLOW_NO_AUTH=1` 或 `ALLOW_HTTP_CALLBACK=1`。
2. **先备份再发布**：发版前必须备份 Docker 卷 `deploy_muse_data` 至 `/var/backups/muse-hub/`；同步代码时必须排除 `target/`、`dev.db*`、`.git/`、`deploy/.env`。
3. **反代变更纪律**：修改 `/etc/caddy/Caddyfile` 前先备份，执行 `caddy validate` 通过后再 `systemctl reload caddy`，严禁破坏同机既有服务。
4. **验收与留痕**：逐项通过 [docs/DEPLOY-STANDARD.md](docs/DEPLOY-STANDARD.md) 第 5 节上线验收清单，并在内部运维日志中记录变更与验收结果（严禁写入明文密钥）。

---

## 6. Git 操作规范

1. **分支与合并策略**：
   - `main` 为受保护主分支，保持随时可编译、可部署状态；
   - 较大需求或高风险重构应切独立分支开发：`feat/<主题>`、`fix/<问题>`、`refactor/<模块>`、`docs/<主题>`、`chore/<事项>`，验证通过后再合并回 `main`。
   - **严禁**对 `main` 执行 `git push --force`、`git reset --hard` 覆盖远程历史或跳过测试提交。
2. **提交信息格式**（简体中文）：
   - 格式：`类型: 简短描述`（不超过 60 字，直述改动目的）
   - 允许类型：`feat`（新功能）、`fix`（缺陷修复）、`refactor`（重构）、`style`（样式/UI 调整）、`docs`（文档）、`test`（测试）、`chore`（构建/部署/杂项）
3. **提交前必检清单**：
   - `git status` 确认无未预期的临时文件、调试数据库（`*.db*`）、截图或 `.env`；
   - `git diff` 自查无明文令牌、密码、私钥或硬编码内网测试地址；
   - `cargo test --workspace` 全绿且零警告。
4. **版本发布（Tag）**：
   - 确认 `Cargo.toml` 版本号与验收无误后，打规范语义化标签 `git tag vX.Y.Z && git push origin vX.Y.Z`，由 `.github/workflows/ci-release.yml` 自动构建发布多平台二进制包。
