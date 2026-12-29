# 外部业务系统对接指南（Order + Webhook 回调 + 轮询）

本文档说明第三方业务系统如何通过 HTTP API 向 `muse-hub` 下发总订单给 `muse-main`，由 `muse-main` 自动拆分子任务调度多个 `child-muse` 并行完成，并最终以**结构化 JSON** 回传（同时支持 **Webhook 异步推送** 与 **GET 主动轮询**）。

---

## 1. 下发总订单：`POST /api/orders`

- **鉴权**：`Authorization: Bearer <COORDINATOR_OWNER_TOKEN>`
- **幂等**：同一 `order_id` 重复提交返回 `200` + `deduplicated: true`，不会重复建单。

```bash
curl -X POST "https://hub.example.com/api/orders" \
  -H "Authorization: Bearer $OWNER_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{
    "order_id": "ORD-20261229-001",
    "title": "客户A官网 10张Banner + 2个建站",
    "payload": {
      "banners": 10,
      "sites": 2,
      "brand": "Acme"
    },
    "expected_schema": {
      "banners": [{"index": 1, "url": "https://..."}],
      "sites": [{"name": "site-1", "url": "https://..."}]
    },
    "callback_url": "https://biz.example.com/webhooks/muse",
    "assigned_worker": "muse-main",
    "priority": 200
  }'
```

**响应（`201 Created`）：**
```json
{
  "ok": true,
  "deduplicated": false,
  "order_id": "ORD-20261229-001",
  "task_id": "a1b2c3d4e5f6",
  "status_url": "/api/orders/ORD-20261229-001"
}
```

---

## 2. `muse-main` 自动拆活与汇总规范

`muse-main`（持有 `COORDINATOR_OWNER_TOKEN`）领到总订单任务后：
1. 调用 `POST /api/tasks` 拆分并行子任务给各 `child-muse`，每个子任务都带上相同的 `external_ref: "ORD-20261229-001"`；
2. 创建一个最终汇总任务，设置：
   - `depends_on`: `[所有子任务ID...]`
   - `assigned_worker`: `"muse-main"`
   - `role`: `"summary"`
   - `external_ref`: `"ORD-20261229-001"`
   - `callback_url`: 透传订单里的 `callback_url`
3. 所有子任务 `done` 后汇总任务自动解锁并带上全部 `upstream_results`；`muse-main` 拼装出标准 JSON 回传给中枢。

---

## 3. 接收最终结果（双通道并存）

### 通道 A：Webhook 异步推送（推荐）

任意携带 `callback_url` 的任务进入终态（`done` / `failed` / `canceled`）时，`muse-hub` 会自动向 `callback_url` 发起 `POST` 回调（失败按 `1s / 3s / 10s` 自动重试 3 次，强制 HTTPS 且内置 SSRF 防护）。

**请求头：**
- `X-Muse-Event`: `task.done` / `task.failed` / `task.canceled`
- `X-Muse-Delivery`: `<task_id>`
- `X-Muse-Timestamp`: `<unix_seconds>`
- `X-Muse-Signature`: `sha256=<HMAC_SHA256(CALLBACK_HMAC_SECRET, "{timestamp}.{raw_body}")>`（配置 `CALLBACK_HMAC_SECRET` 时附带）

**请求体 JSON：**
```json
{
  "event": "task.done",
  "external_ref": "ORD-20261229-001",
  "task_id": "f6e5d4c3b2a1",
  "title": "订单 ORD-20261229-001 最终汇总",
  "status": "done",
  "worker": "muse-main",
  "result": {
    "banners": [{"index": 1, "url": "https://cdn.example.com/b1.png"}],
    "sites": [{"name": "site-1", "url": "https://site1.example.com"}]
  },
  "error": null,
  "artifacts": [],
  "finished_at": 1798512345.67
}
```

**验签示例（Python）：**
```python
import hashlib, hmac

def verify_signature(secret: str, ts: str, raw_body: bytes, sig_header: str) -> bool:
    expected = "sha256=" + hmac.new(
        secret.encode(), f"{ts}.".encode() + raw_body, hashlib.sha256
    ).hexdigest()
    return hmac.compare_digest(expected, sig_header)
```

### 通道 B：主动轮询查询：`GET /api/orders/{order_id}`

业务系统也可随时主动查询订单进度与聚合结果：

```bash
curl -H "Authorization: Bearer $OWNER_TOKEN" \
  "https://hub.example.com/api/orders/ORD-20261229-001"
```

**响应：**
```json
{
  "ok": true,
  "order_id": "ORD-20261229-001",
  "order_status": "done",
  "progress": { "total": 4, "done": 4, "running": 0, "failed": 0, "input_required": 0 },
  "final_result": { "banners": [...], "sites": [...] },
  "final_artifacts": [],
  "subtasks": [...]
}
```
