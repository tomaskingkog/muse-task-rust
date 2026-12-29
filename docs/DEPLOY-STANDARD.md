# Muse Task Rust 生产部署规范

本文档定义 `muse-task-rust`（`muse-hub` + `muse-cli`）在生产服务器上的标准部署架构、安全红线、发布流程、备份回滚与验收清单。

---

## 1. 部署架构与目录规范

```text
Internet (HTTPS)
   │
   ▼
Cloudflare Proxy (hub.example.com)
   │  HTTP 80 / HTTPS 443 (回源)
   ▼
Caddy (/etc/caddy/Caddyfile)
   │  reverse_proxy 127.0.0.1:9529 (flush_interval -1)
   ▼
Docker Container: muse-hub-rust (deploy-muse-hub)
   │  sqlx PgPool (max 20)
   ▼
Docker Container: muse-hub-postgres (postgres:16-alpine)
   │  bind mount（宿主机容器外目录）
   ▼
Host Directory: /opt/muse-task-center/deploy/pgdata
```

| 规范项 | 标准值 | 说明 |
| :--- | :--- | :--- |
| 生产服务器 | `prod-server`（Linux x86_64） | 通过 SSH 别名管理 |
| 代码与部署根目录 | `/opt/muse-task-center` | 仅部署 `muse-task-rust`，禁止混放本地开发库 `dev.db*` |
| Compose 工作目录 | `/opt/muse-task-center/deploy` | 包含 `Dockerfile`、`docker-compose.yml`、`.env` |
| 容器与端口 | `muse-hub-rust`（`127.0.0.1:9529:9529`）+ `muse-hub-postgres` | **禁止**将 9529 或 5432 暴露到公网 |
| 数据持久化（容器外） | `/opt/muse-task-center/deploy/pgdata`（PostgreSQL 16） | 数据文件直接落宿主机目录，支持高并发与 `pg_dump` 在线备份 |
| 反向代理配置 | `/etc/caddy/Caddyfile` | 显式声明域名块，不得破坏既有 `:80` / `:443` 兜底站点 |
| 生产域名 | `https://hub.example.com` | 强制走 HTTPS，透传 `Host` 与 `X-Forwarded-Proto: https` |

---

## 2. 安全红线

1. **凭据权限**：`deploy/.env` 权限必须为 `600`（仅 `root` 可读写），严禁提交至 Git 仓库，严禁在群聊或日志中打印明文令牌。
2. **令牌强度**：`COORDINATOR_OWNER_TOKEN` 与 `CALLBACK_HMAC_SECRET` 必须使用 `openssl rand -hex 32` 生成 64 位随机串，严禁使用占位符或弱口令；所有 Worker 令牌与主人令牌必须互不相同。
3. **禁止开发模式上生产**：严禁在生产环境设置 `ALLOW_NO_AUTH=1` 或 `ALLOW_HTTP_CALLBACK=1`。
4. **同源与反代头**：Caddy 必须保留 `header_up Host {http.request.host}`，确保 `muse-hub` 的 POST `Origin` 同源校验正常工作；保留 `flush_interval -1` 以支持 SSE 推送与 `/api/export.md` 流式导出。

---

## 3. 首次部署标准流程

### 3.1 同步代码（严格排除开发产物）

```bash
ssh prod-server 'mkdir -p /opt/muse-task-center'
rsync -az --exclude 'target/' --exclude 'dev.db*' --exclude '.git/' \
  ./muse-task-rust/ prod-server:/opt/muse-task-center/
ssh prod-server 'chown -R root:root /opt/muse-task-center'
```

### 3.2 生成环境变量文件

```bash
ssh prod-server '
cd /opt/muse-task-center/deploy
cp muse-hub.env.example .env
chmod 600 .env
sed -i "s|^COORDINATOR_OWNER_TOKEN=.*|COORDINATOR_OWNER_TOKEN=$(openssl rand -hex 32)|" .env
sed -i "s|^CALLBACK_HMAC_SECRET=.*|CALLBACK_HMAC_SECRET=$(openssl rand -hex 32)|" .env
'
```

### 3.3 构建并启动容器

> **注意**：首次拉取 `rust:1-slim-bookworm` 与编译 release 二进制耗时约 3–6 分钟，SSH 必须带保活参数防止中途断连。

```bash
ssh -o ServerAliveInterval=15 -o ServerAliveCountMax=60 prod-server \
  'cd /opt/muse-task-center/deploy && docker compose up -d --build'
```

### 3.4 配置 Caddy 反向代理（先备份、再校验、最后无感 reload）

1. 备份现有配置：
   ```bash
   cp /etc/caddy/Caddyfile "/etc/caddy/Caddyfile.bak-$(date +%Y%m%d%H%M%S)"
   ```
2. 在 `/etc/caddy/Caddyfile` 中添加 `http://hub.example.com` 与 `https://hub.example.com`（`tls internal`）两个反代块，指向 `127.0.0.1:9529`，同时兼容 Cloudflare Flexible（80 回源）与 Full（443 回源）。
3. 校验并热重载（严禁跳过校验直接 restart）：
   ```bash
   caddy validate --config /etc/caddy/Caddyfile && systemctl reload caddy
   ```

---

## 4. 日常更新与发布流程

1. **发版前备份数据库（PostgreSQL 在线逻辑备份）**：
   ```bash
   ssh prod-server 'mkdir -p /var/backups/muse-hub && docker exec muse-hub-postgres \
     pg_dump -U muse -d muse_hub | gzip > "/var/backups/muse-hub/muse-pg-$(date +%Y%m%d%H%M%S).sql.gz"'
   ```
2. **增量同步源码**（不覆盖远端 `deploy/.env`、`pgdata/` 与 `data/`）：
   ```bash
   rsync -az --exclude 'target/' --exclude 'dev.db*' --exclude '.git/' \
     --exclude 'deploy/.env' --exclude 'pgdata/' --exclude 'data/' \
     ./muse-task-rust/ prod-server:/opt/muse-task-center/
   ```
3. **重建并滚动启动**：
   ```bash
   ssh -o ServerAliveInterval=15 -o ServerAliveCountMax=60 prod-server \
     'cd /opt/muse-task-center/deploy && docker compose up -d --build'
   ```
4. **执行第 5 节上线验收清单**，并在内部运维日志中记录本次变更与验收结果。

---

## 5. 上线验收清单（必查）

每次首次部署或版本更新后，必须逐项通过以下检查：

- [ ] **容器健康**：`docker ps --filter name=muse-hub-rust` 显示 `Up ... (healthy)`。
- [ ] **本机存活**：`curl -sS http://127.0.0.1:9529/health` 返回 `{"engine":"muse-hub-rust","ok":true,...}`。
- [ ] **未授权拦截**：`curl -s -o /dev/null -w "%{http_code}" http://127.0.0.1:9529/api/state` 返回 `401`。
- [ ] **主人鉴权**：携带 `COORDINATOR_OWNER_TOKEN` 调用 `/api/whoami` 返回 `{"ok":true,"role":"owner",...}`。
- [ ] **公网 HTTPS**：`curl -sS https://hub.example.com/health` 返回 `ok:true`；直接访问 `/` 返回 `401`。
- [ ] **无副作用**：同机原有服务运行正常，Caddy `is-active` 为 `active`。

---

## 6. 回滚与常见排障

### 6.1 回滚方式

- **Caddy 回滚**：`cp /etc/caddy/Caddyfile.bak-<时间戳> /etc/caddy/Caddyfile && caddy validate --config /etc/caddy/Caddyfile && systemctl reload caddy`
- **数据恢复**：先 `docker compose stop`，再从 `/var/backups/muse-hub/*.tar.gz` 解压回 `deploy_muse_data` 卷，最后 `docker compose up -d`。

### 6.2 常见问题与处理

| 现象 | 根因 | 标准处理 |
| :--- | :--- | :--- |
| `cargo build` 报 `rustc 1.xx is not supported` | `Dockerfile` 基础镜像版本低于 `Cargo.lock` 依赖最低要求 | 使用 `FROM rust:1-slim-bookworm AS builder` 保持最新稳定版工具链 |
| 容器长期处于 `unhealthy` | `docker-compose.yml` 的 `healthcheck` 未传令牌，`muse-cli whoami` 鉴权失败 | 使用 `CMD-SHELL` 传入 `--token "$COORDINATOR_OWNER_TOKEN"` |
| 构建中途 `exit code 255` | 首次拉取 Rust 镜像或编译时间长，SSH 无数据回传被断开 | SSH 增加 `-o ServerAliveInterval=15 -o ServerAliveCountMax=60` |
| 公网访问报 525 / 526 | Cloudflare 回源协议与 Caddy 监听块不匹配 | 同时配置 `http://<域名>` 与 `https://<域名> { tls internal }` |
