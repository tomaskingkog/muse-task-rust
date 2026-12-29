#!/usr/bin/env python3
"""Black-box integration test suite for Muse Task Rust (muse-hub + muse-cli)."""

import hashlib
import hmac
import http.server
import json
import os
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.request


def free_port() -> int:
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


NO_PROXY_OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def req(url: str, method="GET", data=None, headers=None):
    hdrs = dict(headers or {})
    body = None
    if data is not None:
        if isinstance(data, (dict, list)):
            body = json.dumps(data).encode()
            hdrs.setdefault("Content-Type", "application/json")
        elif isinstance(data, bytes):
            body = data
        else:
            body = str(data).encode()
    r = urllib.request.Request(url, data=body, headers=hdrs, method=method)
    try:
        with NO_PROXY_OPENER.open(r, timeout=10) as resp:
            return resp.status, dict(resp.headers), resp.read()
    except urllib.error.HTTPError as e:
        return e.code, dict(e.headers), e.read()


def wait_health(base: str):
    for _ in range(50):
        try:
            st, _, _ = req(f"{base}/health")
            if st == 200:
                return
        except Exception:
            pass
        time.sleep(0.1)
    raise RuntimeError("muse-hub did not become healthy")


def run_suite():
    repo = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    hub_bin = os.path.join(repo, "target", "debug", "muse-hub")
    cli_bin = os.path.join(repo, "target", "debug", "muse-cli")
    assert os.path.exists(hub_bin), f"missing {hub_bin}"
    assert os.path.exists(cli_bin), f"missing {cli_bin}"

    with tempfile.TemporaryDirectory() as td:
        db_path = os.path.join(td, "coordinator.db")

        port = free_port()
        base = f"http://127.0.0.1:{port}"
        owner_tok = "o" * 64
        mail_secret = "m" * 40
        cb_secret = "c" * 40
        env = os.environ.copy()
        env.update({
            "HOST": "127.0.0.1",
            "PORT": str(port),
            "DB_PATH": db_path,
            "COORDINATOR_OWNER_TOKEN": owner_tok,
            "MAIL_WAKE_SECRET": mail_secret,
            "CALLBACK_HMAC_SECRET": cb_secret,
            "ALLOW_HTTP_CALLBACK": "1",
        })
        proc = subprocess.Popen([hub_bin], env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        try:
            wait_health(base)
            oh = {"Authorization": f"Bearer {owner_tok}"}

            # 1. 验证初始任务列表接口可用
            st, _, raw = req(f"{base}/api/tasks", headers=oh)
            assert st == 200, st
            tasks = json.loads(raw)["tasks"]
            assert isinstance(tasks, list), tasks

            # 2. 登录 Cookie 安全属性 + 看板 HTML
            st, hdrs, _ = req(f"{base}/login", method="POST", data={"token": owner_tok})
            assert st == 200, st
            cookie = hdrs.get("set-cookie", "")
            assert "HttpOnly" in cookie and "SameSite=Strict" in cookie, cookie
            sid = cookie.split(";")[0]
            st, _, html = req(f"{base}/", headers={"Cookie": sid, "Accept": "text/html"})
            assert st == 200 and b"Muse Hub" in html
            print("[OK] /login Cookie flags + full Web board HTML")

            # 3. 跨源 Origin 防护
            st, _, _ = req(
                f"{base}/api/tasks",
                method="POST",
                data={"title": "csrf", "prompt": "x"},
                headers={**oh, "Origin": "https://evil.example.com"},
            )
            assert st == 403, st
            print("[OK] cross-origin POST refused with 403")

            # 4. 预授权入驻 + 身份绑定防冒名
            st, _, raw = req(
                f"{base}/api/enroll/preauthorize",
                method="POST",
                data={"worker": "muse-2", "capabilities": ["coding", "research"]},
                headers=oh,
            )
            assert st == 200, st
            claim_code = json.loads(raw)["claim_code"]

            st, _, raw = req(
                f"{base}/api/enroll/claim",
                method="POST",
                data={"worker": "muse-2", "claim_code": claim_code},
            )
            assert st == 200, st
            w2_tok = json.loads(raw)["token"]
            w2h = {"Authorization": f"Bearer {w2_tok}"}

            # 冒名 muse-3 必须 403
            st, _, _ = req(
                f"{base}/api/claim",
                method="POST",
                data={"worker": "muse-3"},
                headers=w2h,
            )
            assert st == 403, st
            print("[OK] preauth enroll + worker impersonation blocked")

            # 5. 任务建/领/护栏/完成/批量删除
            st, _, raw = req(
                f"{base}/api/tasks",
                method="POST",
                data={
                    "title": "t1",
                    "prompt": "do t1",
                    "priority": 100,
                    "required_capabilities": ["coding"],
                    "idempotency_key": "idem-1",
                },
                headers=oh,
            )
            assert st == 201, st
            tid = json.loads(raw)["task"]["id"]

            # 幂等去重返回 200
            st, _, raw = req(
                f"{base}/api/tasks",
                method="POST",
                data={"title": "t1", "prompt": "do t1", "idempotency_key": "idem-1"},
                headers=oh,
            )
            assert st == 200 and json.loads(raw)["deduplicated"] is True

            st, _, raw = req(
                f"{base}/api/claim",
                method="POST",
                data={"worker": "muse-2", "capabilities": ["coding"]},
                headers=w2h,
            )
            assert st == 200, st
            env_task = json.loads(raw)
            assert env_task["task_id"] == tid
            cid = env_task["claim_id"]

            # 凭据泄露护栏 422
            st, _, _ = req(
                f"{base}/api/message",
                method="POST",
                data={
                    "type": "result",
                    "task_id": tid,
                    "worker": "muse-2",
                    "claim_id": cid,
                    "ok": True,
                    "result": "leaked sk-1234567890abcdefghijklmnop",
                },
                headers=w2h,
            )
            assert st == 422, st

            # 正常回传
            st, _, _ = req(
                f"{base}/api/message",
                method="POST",
                data={
                    "type": "result",
                    "task_id": tid,
                    "worker": "muse-2",
                    "claim_id": cid,
                    "ok": True,
                    "result": "all good",
                },
                headers=w2h,
            )
            assert st == 200, st

            # 批量清理终态
            st, _, raw = req(
                f"{base}/api/tasks/batch",
                method="POST",
                data={"action": "cleanup_terminal"},
                headers=oh,
            )
            assert st == 200 and tid in json.loads(raw)["done"]
            print("[OK] task lifecycle, idempotency, guardrail, batch cleanup")

            # 6. 文件上传下载 + 群聊 + 定时 + 资源锁 + 加密包
            st, _, raw = req(
                f"{base}/api/files?name=spec.txt&to=muse-2",
                method="POST",
                data=b"hello-artifact",
                headers={**oh, "Content-Type": "text/plain"},
            )
            assert st == 201, st
            fid = json.loads(raw)["id"]
            st, _, content = req(f"{base}/api/files/{fid}", headers=w2h)
            assert st == 200 and content == b"hello-artifact"

            st, _, _ = req(f"{base}/api/chat", method="POST", data={"to": "muse-2", "body": "ping"}, headers=oh)
            assert st == 200
            st, _, raw = req(f"{base}/api/chat/messages?limit=5", headers=w2h)
            assert st == 200 and len(json.loads(raw)["messages"]) >= 1

            st, _, raw = req(
                f"{base}/api/schedules",
                method="POST",
                data={"title": "hourly", "prompt": "check", "interval_minutes": 60},
                headers=oh,
            )
            assert st == 201
            sid_sched = json.loads(raw)["schedule"]["id"]
            st, _, _ = req(f"{base}/api/schedules/delete", method="POST", data={"id": sid_sched}, headers=oh)
            assert st == 200

            st, _, _ = req(f"{base}/api/locks/claim", method="POST", data={"resource": "repo/a.rs"}, headers=w2h)
            assert st == 200

            # 7. mail-wake HMAC + untrusted metadata 防护
            mw_body = json.dumps({"subject": "alert", "link": "javascript:evil()", "message_id": "m-1"}).encode()
            sig = hmac.new(mail_secret.encode(), mw_body, hashlib.sha256).hexdigest()
            st, _, raw = req(
                f"{base}/api/mail-wake",
                method="POST",
                data=mw_body,
                headers={"X-Mail-Wake-Signature": sig, "Content-Type": "application/json"},
            )
            assert st == 200, st
            mw_tid = json.loads(raw)["task_id"]
            st, _, raw = req(f"{base}/api/tasks/{mw_tid}", headers=oh)
            prompt = json.loads(raw)["task"]["prompt"]
            assert "<untrusted_email_metadata>" in prompt and "javascript:" not in prompt
            print("[OK] files, chat, schedules, locks, mail-wake hardening")

            # 8. muse-cli whoami + poll --once + --prescreen
            spool_dir = os.path.join(td, "spool")
            out = subprocess.check_output(
                [cli_bin, "poll", "--hub", base, "--worker", "muse-2", "--token", w2_tok,
                 "--spool-dir", spool_dir, "--once", "--allow-http"],
                text=True,
            )
            pre = subprocess.check_output(
                [cli_bin, "poll", "--spool-dir", spool_dir, "--prescreen"],
                text=True,
            )
            assert "action" in json.loads(pre)
            print("[OK] muse-cli poll + prescreen verified")

            # 9. 外部业务系统订单接入 + muse-main 拆活汇总 + Webhook HMAC 回调 + GET /api/orders 轮询
            received_callbacks = []
            cb_event_flag = threading.Event()

            class WebhookHandler(http.server.BaseHTTPRequestHandler):
                def do_POST(self):
                    ln = int(self.headers.get("Content-Length", "0"))
                    raw_b = self.rfile.read(ln)
                    received_callbacks.append(({k.lower(): v for k, v in self.headers.items()}, raw_b))
                    self.send_response(200)
                    self.end_headers()
                    self.wfile.write(b"ok")
                    cb_event_flag.set()

                def log_message(self, *args):
                    pass

            cb_server = http.server.HTTPServer(("127.0.0.1", 0), WebhookHandler)
            cb_port = cb_server.server_address[1]
            cb_thread = threading.Thread(target=cb_server.serve_forever, daemon=True)
            cb_thread.start()

            try:
                order_id = "ORD-20261229-001"
                cb_url = f"http://127.0.0.1:{cb_port}/webhook"
                st, _, raw = req(
                    f"{base}/api/orders",
                    method="POST",
                    data={
                        "order_id": order_id,
                        "title": "10张Banner+2个建站",
                        "payload": {"banners": 10, "sites": 2},
                        "expected_schema": {"banners": [], "sites": []},
                        "callback_url": cb_url,
                        "assigned_worker": "muse-main",
                        "priority": 600,
                    },
                    headers=oh,
                )
                assert st == 201, (st, raw)
                root_tid = json.loads(raw)["task_id"]

                # muse-main 领取总订单任务并拆分 1 个子任务 + 1 个最终 summary 汇总任务
                st, _, raw = req(
                    f"{base}/api/claim",
                    method="POST",
                    data={"worker": "muse-main", "capabilities": ["coding", "research"]},
                    headers=oh,
                )
                assert st == 200 and json.loads(raw)["task_id"] == root_tid
                root_cid = json.loads(raw)["claim_id"]

                st, _, raw = req(
                    f"{base}/api/tasks",
                    method="POST",
                    data={
                        "title": "制作10张Banner",
                        "prompt": "gen 10 banners",
                        "required_capabilities": ["coding"],
                        "external_ref": order_id,
                    },
                    headers=oh,
                )
                assert st == 201
                sub_tid = json.loads(raw)["task"]["id"]

                st, _, raw = req(
                    f"{base}/api/tasks",
                    method="POST",
                    data={
                        "title": "订单最终汇总",
                        "prompt": "aggregate",
                        "depends_on": [sub_tid],
                        "assigned_worker": "muse-main",
                        "role": "summary",
                        "priority": 600,
                        "external_ref": order_id,
                        "callback_url": cb_url,
                    },
                    headers=oh,
                )
                assert st == 201
                sum_tid = json.loads(raw)["task"]["id"]

                # 完成编排总任务
                st, _, _ = req(
                    f"{base}/api/message",
                    method="POST",
                    data={
                        "type": "result",
                        "task_id": root_tid,
                        "worker": "muse-main",
                        "claim_id": root_cid,
                        "ok": True,
                        "result": {"dispatched": [sub_tid, sum_tid]},
                    },
                    headers=oh,
                )
                assert st == 200

                # child-muse (muse-2) 领取并完成子任务
                st, _, raw = req(
                    f"{base}/api/claim",
                    method="POST",
                    data={"worker": "muse-2", "capabilities": ["coding"]},
                    headers=w2h,
                )
                assert st == 200 and json.loads(raw)["task_id"] == sub_tid
                sub_cid = json.loads(raw)["claim_id"]
                st, _, _ = req(
                    f"{base}/api/message",
                    method="POST",
                    data={
                        "type": "result",
                        "task_id": sub_tid,
                        "worker": "muse-2",
                        "claim_id": sub_cid,
                        "ok": True,
                        "result": {"banners": [{"index": 1, "url": "https://cdn.example.com/1.png"}]},
                    },
                    headers=w2h,
                )
                assert st == 200

                # 汇总任务自动解锁，muse-main 领取并回传最终 JSON
                cb_event_flag.clear()
                received_callbacks.clear()
                st, _, raw = req(
                    f"{base}/api/claim",
                    method="POST",
                    data={"worker": "muse-main", "capabilities": ["coding"]},
                    headers=oh,
                )
                assert st == 200 and json.loads(raw)["task_id"] == sum_tid
                sum_env = json.loads(raw)
                assert sub_tid in sum_env["upstream_results"]
                final_json = {
                    "banners": [{"index": 1, "url": "https://cdn.example.com/1.png"}],
                    "sites": [{"name": "site-1", "url": "https://site1.example.com"}],
                }
                st, _, _ = req(
                    f"{base}/api/message",
                    method="POST",
                    data={
                        "type": "result",
                        "task_id": sum_tid,
                        "worker": "muse-main",
                        "claim_id": sum_env["claim_id"],
                        "ok": True,
                        "result": final_json,
                    },
                    headers=oh,
                )
                assert st == 200

                # 1) 验证 Webhook 收到回调 + HMAC-SHA256 签名正确
                assert cb_event_flag.wait(timeout=5), "webhook callback not received"
                cb_hdrs, cb_raw = received_callbacks[-1]
                ts_hdr = cb_hdrs.get("x-muse-timestamp", "")
                sig_hdr = cb_hdrs.get("x-muse-signature", "")
                expected_sig = "sha256=" + hmac.new(
                    cb_secret.encode(),
                    f"{ts_hdr}.".encode() + cb_raw,
                    hashlib.sha256,
                ).hexdigest()
                assert hmac.compare_digest(sig_hdr, expected_sig), (sig_hdr, expected_sig)
                cb_data = json.loads(cb_raw)
                assert cb_data["external_ref"] == order_id and cb_data["result"] == final_json

                # 2) 验证 GET /api/orders/{order_id} 轮询返回完整聚合结果
                st, _, raw = req(f"{base}/api/orders/{order_id}", headers=oh)
                assert st == 200
                ord_data = json.loads(raw)
                assert ord_data["order_status"] == "done"
                assert ord_data["final_result"] == final_json
                assert ord_data["progress"]["done"] == ord_data["progress"]["total"] == 3
                print("[OK] external order API + HMAC webhook callback + order polling verified")

                # 10. 额度监控上报（used/total/unit）+ 任务 usage 累计 + GET /api/quota 汇总
                st, _, _ = req(
                    f"{base}/api/workers",
                    method="POST",
                    data={
                        "worker": "muse-2",
                        "capabilities": ["coding", "research"],
                        "quota_used": 820,
                        "quota_total": 1000,
                        "quota_unit": "credits",
                    },
                    headers=w2h,
                )
                assert st == 200, st
                st, _, raw = req(f"{base}/api/quota", headers=oh)
                assert st == 200, st
                q_summary = json.loads(raw)
                w2_q = next(w for w in q_summary["workers"] if w["worker"] == "muse-2")
                assert w2_q["quota_used"] == 820 and w2_q["quota_remaining"] == 180
                assert abs(w2_q["remaining_percent"] - 18.0) < 0.01
                assert w2_q["quota_tier"] == "low"
                assert w2_q["quota_unit"] == "credits"
                print("[OK] quota monitoring & /api/quota summary verified")
            finally:
                cb_server.shutdown()

            print("\nALL BLACK-BOX COMPATIBILITY CHECKS PASSED!")
        finally:
            proc.terminate()
            proc.wait(timeout=5)


if __name__ == "__main__":
    run_suite()
