//! 内嵌后台 Web UI（遵循 oil-ui-pro 工作区设计规范：
//! 通透画布 + 微明度面块分层、统一 16px SVG 图标、原生按钮键盘可聚焦、
//! tabular-nums 数字对齐、390px 移动端 16px 输入框适配、零外部 CDN 依赖）。

use muse_core::{Task, VERSION};

pub fn render_board_html() -> String {
    BOARD_HTML.replace("__VERSION__", VERSION)
}

pub fn render_login_html() -> String {
    LOGIN_HTML.replace("__VERSION__", VERSION)
}

pub fn render_task_detail_html(t: &Task) -> String {
    let esc = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    };
    let status = t.status.as_str();
    let status_zh = match status {
        "pending" => "待领取",
        "running" => "执行中",
        "done" => "已完成",
        "failed" => "失败",
        "input_required" => "待确认",
        "canceled" => "已取消",
        _ => status,
    };
    let worker = if !t.claimed_by.is_empty() {
        t.claimed_by.as_str()
    } else if !t.assigned_worker.is_empty() {
        t.assigned_worker.as_str()
    } else {
        "未分配（公共池）"
    };
    let caps = if t.required_capabilities.is_empty() {
        "无特殊限制".to_string()
    } else {
        t.required_capabilities.join(", ")
    };
    let deps = if t.depends_on.is_empty() {
        "无上游依赖".to_string()
    } else {
        t.depends_on.join(", ")
    };
    let result_str = t
        .result
        .as_ref()
        .map(|v| serde_json::to_string_pretty(v).unwrap_or_default())
        .unwrap_or_else(|| "暂无结果".into());
    let error_str = t
        .error
        .as_ref()
        .map(|v| serde_json::to_string_pretty(v).unwrap_or_default())
        .unwrap_or_default();
    let artifacts_html = if t.artifacts.is_empty() {
        "<p class=\"muted\">暂无产物附件</p>".to_string()
    } else {
        let items: Vec<String> = t
            .artifacts
            .iter()
            .map(|a| {
                format!(
                    "<li><a href=\"{}\" target=\"_blank\" rel=\"noopener\">{}</a></li>",
                    esc(&a.url),
                    esc(&a.name)
                )
            })
            .collect();
        format!("<ul class=\"art-list\">{}</ul>", items.join(""))
    };
    let raw_json = serde_json::to_string_pretty(t).unwrap_or_default();

    TASK_DETAIL_HTML
        .replace("__VERSION__", VERSION)
        .replace("__ID__", &esc(&t.id))
        .replace("__TITLE__", &esc(&t.title))
        .replace("__STATUS__", &esc(status))
        .replace("__STATUS_ZH__", &esc(status_zh))
        .replace("__WORKER__", &esc(worker))
        .replace("__PRIORITY__", &t.priority.to_string())
        .replace("__ROLE__", &esc(&t.role))
        .replace("__RETRIES__", &t.retries.to_string())
        .replace("__CAPS__", &esc(&caps))
        .replace("__DEPS__", &esc(&deps))
        .replace("__EXTERNAL_REF__", &esc(if t.external_ref.is_empty() { "-" } else { &t.external_ref }))
        .replace("__PROMPT__", &esc(&t.prompt))
        .replace("__CONTEXT__", &esc(if t.context.is_empty() { "无额外背景" } else { &t.context }))
        .replace("__RESULT__", &esc(&result_str))
        .replace(
            "__ERROR_BLOCK__",
            &if error_str.is_empty() {
                String::new()
            } else {
                format!(
                    "<section class=\"block block-err\"><h3>错误信息</h3><pre>{}</pre></section>",
                    esc(&error_str)
                )
            },
        )
        .replace("__ARTIFACTS__", &artifacts_html)
        .replace("__RAW_JSON__", &esc(&raw_json))
}

const LOGIN_HTML: &str = r#"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>登录 · Muse Task Rust</title>
<style>
  :root{
    --canvas:#ffffff;
    --surface:#f5f6f8;
    --surface-hover:#eceff3;
    --text:#111827;
    --muted:#4b5563;
    --accent:#2563eb;
    --accent-btn:#2563eb;
    --accent-hover:#1d4ed8;
    --danger:#dc2626;
    --line:#e5e7eb;
    --focus:0 0 0 3px rgba(37,99,235,.22);
    --radius:10px;
  }
  [data-theme="dark"]{
    --canvas:#0b0f17;
    --surface:#141b26;
    --surface-hover:#1d2738;
    --text:#f1f5f9;
    --muted:#94a3b8;
    --accent:#3b82f6;
    --accent-hover:#2563eb;
    --danger:#f87171;
    --line:#1f2937;
  }
  *{box-sizing:border-box}
  body{
    margin:0;min-height:100vh;background:var(--canvas);color:var(--text);
    font-family:-apple-system,BlinkMacSystemFont,"Segoe UI",Inter,"PingFang SC",sans-serif;
    display:grid;place-items:center;padding:24px;
  }
  .wrap{width:100%;max-width:380px}
  .brand{display:flex;align-items:center;gap:10px;margin-bottom:24px}
  .logo{
    width:36px;height:36px;border-radius:10px;background:var(--text);color:var(--canvas);
    display:grid;place-items:center;font-weight:700;font-size:16px;letter-spacing:-.02em;
  }
  .brand-title{font-size:17px;font-weight:600;line-height:1.2}
  .brand-sub{font-size:12px;color:var(--muted);margin-top:2px}
  .panel{background:var(--surface);border-radius:14px;padding:24px}
  label{display:block;font-size:13px;font-weight:500;margin-bottom:8px;color:var(--text)}
  input{
    width:100%;height:42px;padding:0 12px;border:1px solid var(--line);border-radius:var(--radius);
    background:var(--canvas);color:var(--text);font-size:14px;outline:none;transition:border-color .15s,box-shadow .15s;
  }
  input:focus{border-color:var(--accent);box-shadow:var(--focus)}
  input::placeholder{color:var(--muted);opacity:1}
  button{
    width:100%;height:42px;margin-top:14px;border:0;border-radius:var(--radius);
    background:var(--accent);color:#fff;font-size:14px;font-weight:600;cursor:pointer;
    transition:background .15s,transform .08s;
  }
  button:hover{background:var(--accent-hover)}
  button:active{transform:translateY(1px)}
  button:focus-visible{outline:none;box-shadow:var(--focus)}
  .hint{margin-top:12px;font-size:12px;color:var(--muted);line-height:1.5}
  .err{margin-top:10px;font-size:13px;color:var(--danger);min-height:18px}
  @media(max-width:760px){input{font-size:16px}}
</style>
</head>
<body>
<main class="wrap">
  <div class="brand">
    <div class="logo" aria-hidden="true">M</div>
    <div>
      <div class="brand-title">Muse Task Rust</div>
      <div class="brand-sub">Rust Hub v__VERSION__</div>
    </div>
  </div>
  <div class="panel">
    <form id="f">
      <label for="tok">主人令牌（Owner Token）</label>
      <input id="tok" type="password" placeholder="输入 COORDINATOR_OWNER_TOKEN" autocomplete="current-password" required>
      <button type="submit">进入控制台</button>
    </form>
    <div class="err" id="err" role="alert"></div>
    <p class="hint">登录成功后将签发 7 天 HttpOnly 会话 Cookie，令牌不会保存在浏览器本地存储。</p>
  </div>
</main>
<script>
if(localStorage.getItem('muse_theme')==='dark') document.documentElement.setAttribute('data-theme','dark');
function safeNextUrl(){
  const raw = (new URLSearchParams(location.search).get('next') || '/').trim();
  if(!raw.startsWith('/') || raw.startsWith('//')) return '/';
  if(raw === '/login' || raw.startsWith('/login?') || raw.startsWith('/login/')) return '/';
  return raw;
}
document.getElementById('f').addEventListener('submit', async (e) => {
  e.preventDefault();
  const err = document.getElementById('err');
  const btn = e.target.querySelector('button[type="submit"]');
  err.textContent = '';
  const token = document.getElementById('tok').value.trim();
  if(!token){ err.textContent = '请输入主人令牌'; return; }
  if(btn) btn.disabled = true;
  try {
    const res = await fetch('/login', {
      method: 'POST',
      credentials: 'same-origin',
      headers: {'Content-Type': 'application/json'},
      body: JSON.stringify({token})
    });
    if (res.ok) {
      const check = await fetch('/api/whoami', {
        credentials: 'same-origin',
        cache: 'no-store'
      });
      if (check.ok) {
        location.replace(safeNextUrl());
        return;
      }
      err.textContent = '登录凭证已签发但浏览器未保存会话 Cookie（请检查是否禁用 Cookie 或 HTTPS/反代配置）';
      return;
    }
    const j = await res.json().catch(() => ({}));
    err.textContent = j.error || '令牌无效，请核对后重试';
  } catch (_) {
    err.textContent = '网络请求失败，请检查服务是否正常运行';
  } finally {
    if(btn) btn.disabled = false;
  }
});
</script>
</body>
</html>"#;

const TASK_DETAIL_HTML: &str = r#"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>任务 __ID__ · Muse Task Rust</title>
<style>
  :root{
    --canvas:#ffffff;--surface:#f5f6f8;--text:#111827;--muted:#4b5563;--line:#e5e7eb;--accent:#2563eb;
    --green:#15803d;--green-bg:#dcfce7;--blue:#1d4ed8;--blue-bg:#dbeafe;
    --amber:#b45309;--amber-bg:#fef3c7;--red:#b91c1c;--red-bg:#fee2e2;
  }
  *{box-sizing:border-box}
  body{
    margin:0;background:var(--canvas);color:var(--text);
    font-family:-apple-system,BlinkMacSystemFont,"Segoe UI",Inter,"PingFang SC",sans-serif;
    line-height:1.55;
  }
  .container{max-width:960px;margin:0 auto;padding:24px 20px 56px}
  .crumb{display:inline-flex;align-items:center;gap:6px;color:var(--muted);text-decoration:none;font-size:13px;margin-bottom:16px}
  .crumb:hover{color:var(--text)}
  .head{display:flex;justify-content:space-between;align-items:flex-start;gap:12px;flex-wrap:wrap;padding-bottom:18px;border-bottom:1px solid var(--line)}
  h1{margin:0;font-size:20px;font-weight:600;letter-spacing:-.01em}
  .sub{font-size:12px;color:var(--muted);margin-top:4px;font-variant-numeric:tabular-nums}
  .badge{display:inline-flex;align-items:center;gap:6px;padding:4px 10px;border-radius:999px;font-size:12px;font-weight:600}
  .b-done{background:var(--green-bg);color:var(--green)}
  .b-running{background:var(--blue-bg);color:var(--blue)}
  .b-pending,.b-input_required{background:var(--amber-bg);color:var(--amber)}
  .b-failed,.b-canceled{background:var(--red-bg);color:var(--red)}
  .meta-grid{display:grid;grid-template-columns:repeat(auto-fit,minmax(150px,1fr));gap:14px;padding:16px 0;border-bottom:1px solid var(--line);margin-bottom:8px}
  .mk{font-size:11px;color:var(--muted);margin-bottom:3px}
  .mv{font-size:13px;font-weight:500;font-variant-numeric:tabular-nums;word-break:break-word}
  .block{margin-top:22px}
  .block h3{margin:0 0 8px;font-size:12px;font-weight:600;color:var(--muted);text-transform:uppercase;letter-spacing:.04em}
  .prose{margin:0;font-size:13.5px;color:var(--text);white-space:pre-wrap;word-break:break-word;max-width:74ch}
  pre.result-box{margin:0;background:var(--surface);color:var(--text);padding:14px 16px;border-radius:10px;overflow-x:auto;font-size:13px;font-family:ui-monospace,SFMono-Regular,Menlo,monospace;white-space:pre-wrap;word-break:break-word}
  .block-err pre{margin:0;background:#fef2f2;color:#991b1b;padding:14px 16px;border-radius:10px;font-size:13px;font-family:ui-monospace,SFMono-Regular,Menlo,monospace;white-space:pre-wrap}
  .art-list{margin:0;padding-left:18px;font-size:13px}
  .art-list a{color:var(--accent);text-decoration:none}
  .art-list a:hover{text-decoration:underline}
  .muted{color:var(--muted);font-size:13px;margin:0}
  details{margin-top:24px;border-top:1px solid var(--line);padding-top:14px}
  summary{cursor:pointer;font-size:13px;color:var(--muted);font-weight:500}
</style>
</head>
<body>
<div class="container">
  <a class="crumb" href="/">← 返回任务看板</a>
  <header class="head">
    <div>
      <h1>__TITLE__</h1>
      <div class="sub">任务 ID: __ID__ · 外部单号: __EXTERNAL_REF__ · Muse Hub v__VERSION__</div>
    </div>
    <span class="badge b-__STATUS__">__STATUS_ZH__</span>
  </header>

  <section class="meta-grid">
    <div><div class="mk">执行者</div><div class="mv">__WORKER__</div></div>
    <div><div class="mk">优先级</div><div class="mv">__PRIORITY__</div></div>
    <div><div class="mk">角色 / 重试</div><div class="mv">__ROLE__ / __RETRIES__ 次</div></div>
    <div><div class="mk">能力要求</div><div class="mv">__CAPS__</div></div>
    <div><div class="mk">上游依赖</div><div class="mv">__DEPS__</div></div>
  </section>

  <section class="block">
    <h3>任务指令（Prompt）</h3>
    <p class="prose">__PROMPT__</p>
  </section>

  <section class="block">
    <h3>背景上下文（Context）</h3>
    <p class="prose">__CONTEXT__</p>
  </section>

  __ERROR_BLOCK__

  <section class="block">
    <h3>执行结果（Result）</h3>
    <pre class="result-box">__RESULT__</pre>
  </section>

  <section class="block">
    <h3>产物引用（Artifacts）</h3>
    __ARTIFACTS__
  </section>

  <details>
    <summary>查看完整原始 JSON 信封</summary>
    <pre class="result-box" style="margin-top:10px">__RAW_JSON__</pre>
  </details>
</div>
</body>
</html>"#;

const BOARD_HTML: &str = r#"<!doctype html>
<html lang="zh-CN">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Muse Task Rust · v__VERSION__</title>
<style>
  :root{
    --canvas:#ffffff;
    --surface:#f5f6f8;
    --surface-2:#eef0f4;
    --card-active:#ffffff;
    --row-hover:#fafbfc;
    --text:#111827;
    --text-2:#334155;
    --muted:#4b5563;
    --line:#e5e7eb;
    --line-subtle:#f1f3f5;
    --input-bg:#ffffff;
    --input-border:#cbd5e1;
    --input-border-hover:#94a3b8;
    --accent:#2563eb;
    --accent-btn:#2563eb;
    --accent-hover:#1d4ed8;
    --accent-soft:#eff6ff;
    --green:#15803d;--green-bg:#dcfce7;
    --blue:#1d4ed8;--blue-bg:#dbeafe;
    --amber:#b45309;--amber-bg:#fef3c7;
    --red:#b91c1c;--red-bg:#fee2e2;
    --focus:0 0 0 3px rgba(37,99,235,.22);
    --radius:8px;
    --radius-lg:12px;
    --ctl-h:34px;
  }
  [data-theme="dark"]{
    --canvas:#0b0f17;
    --surface:#131a26;
    --surface-2:#1c2536;
    --card-active:#1f293b;
    --row-hover:#111827;
    --text:#f1f5f9;
    --text-2:#cbd5e1;
    --muted:#94a3b8;
    --line:#243044;
    --line-subtle:#192231;
    --input-bg:#0b0f17;
    --input-border:#334155;
    --input-border-hover:#475569;
    --accent:#60a5fa;
    --accent-btn:#2563eb;
    --accent-hover:#1d4ed8;
    --accent-soft:#172554;
    --green:#4ade80;--green-bg:#14532d;
    --blue:#60a5fa;--blue-bg:#1e3a8a;
    --amber:#fbbf24;--amber-bg:#451a03;
    --red:#f87171;--red-bg:#450a0a;
    --focus:0 0 0 3px rgba(59,130,246,.35);
  }
  *{box-sizing:border-box}
  body{
    margin:0;background:var(--canvas);color:var(--text);
    font-family:-apple-system,BlinkMacSystemFont,"Segoe UI",Inter,"PingFang SC",sans-serif;
    font-size:13px;line-height:1.5;display:flex;min-height:100vh;
  }
  button,input,textarea,select{font-family:inherit}
  :focus-visible{outline:none;box-shadow:var(--focus)}

  /* 左侧微明度导航栏 */
  aside{
    width:216px;background:var(--surface);border-right:1px solid var(--line);
    padding:16px 10px;display:flex;flex-direction:column;gap:2px;flex-shrink:0;
  }
  .brand{
    display:flex;align-items:center;justify-content:space-between;
    padding:4px 10px 14px;margin-bottom:6px;border-bottom:1px solid var(--line);
  }
  .brand-left{display:flex;align-items:center;gap:8px;font-weight:650;font-size:14px;color:var(--text)}
  .brand-mark{
    width:24px;height:24px;border-radius:7px;background:var(--text);color:var(--canvas);
    display:grid;place-items:center;font-size:12px;font-weight:700;
  }
  .ver{font-size:11px;color:var(--muted);font-variant-numeric:tabular-nums}
  .nav-btn{
    display:flex;align-items:center;gap:9px;width:100%;height:36px;padding:0 10px;
    border:0;border-radius:var(--radius);background:transparent;color:var(--text-2);
    font-size:13px;font-weight:500;cursor:pointer;text-align:left;
    transition:background .12s,color .12s;
  }
  .nav-btn svg{width:16px;height:16px;flex-shrink:0;stroke:currentColor;fill:none;stroke-width:1.75;stroke-linecap:round;stroke-linejoin:round;opacity:.8}
  .nav-btn:hover{background:var(--surface-2);color:var(--text)}
  .nav-btn.active{background:var(--card-active);color:var(--accent);font-weight:600;box-shadow:0 1px 2px rgba(15,23,42,.12)}
  .nav-btn.active svg{opacity:1}

  /* 主工作区（通透白底） */
  main{flex:1;min-width:0;padding:18px 28px 40px;display:flex;flex-direction:column;gap:16px}
  .topbar{
    display:flex;justify-content:space-between;align-items:center;gap:12px;flex-wrap:wrap;
    padding-bottom:12px;border-bottom:1px solid var(--line);
  }
  .page-heading{display:flex;align-items:baseline;gap:10px}
  .page-heading h1{margin:0;font-size:17px;font-weight:650;letter-spacing:-.01em}
  .live-dot{width:7px;height:7px;border-radius:50%;background:#16a34a;display:inline-block}
  .sub-meta{font-size:12px;color:var(--muted);display:inline-flex;align-items:center;gap:5px}

  /* 连续微明度指标条（原生 button，替代 7 张带框卡片） */
  .stat-strip{
    display:grid;grid-template-columns:repeat(7,minmax(0,1fr));gap:4px;
    background:var(--surface);padding:4px;border-radius:var(--radius-lg);
  }
  .stat-pill{
    border:0;background:transparent;border-radius:var(--radius);
    padding:9px 12px;text-align:left;cursor:pointer;
    display:flex;flex-direction:column;gap:2px;transition:background .12s,box-shadow .12s;
  }
  .stat-pill:hover{background:var(--surface-2)}
  .stat-pill.active{background:var(--card-active);box-shadow:0 1px 3px rgba(15,23,42,.14)}
  .stat-pill .sk{font-size:11px;color:var(--muted);display:flex;align-items:center;gap:5px}
  .stat-pill .sv{font-size:19px;font-weight:650;color:var(--text);font-variant-numeric:tabular-nums;line-height:1.2}
  .dot{width:6px;height:6px;border-radius:50%;flex-shrink:0}
  .d-all{background:#64748b}.d-pending{background:#d97706}.d-running{background:#2563eb}
  .d-input{background:#ea580c}.d-done{background:#16a34a}.d-failed{background:#dc2626}.d-canceled{background:#94a3b8}

  /* 通用工具栏与控件（等高对齐 + 清晰边界输入框） */
  .toolbar{display:flex;justify-content:space-between;align-items:center;gap:10px;flex-wrap:wrap;margin-bottom:12px}
  .row{display:flex;gap:8px;flex-wrap:wrap;align-items:center}
  input:not([type="checkbox"]),textarea,select{
    border:1px solid var(--input-border);border-radius:var(--radius);
    background:var(--input-bg);color:var(--text);font-size:13px;
    transition:background .12s,border-color .12s,box-shadow .12s;
  }
  input:not([type="checkbox"]),select{height:var(--ctl-h);padding:0 11px}
  textarea{padding:9px 11px;resize:vertical;line-height:1.5}
  input:not([type="checkbox"]):hover,textarea:hover,select:hover{border-color:var(--input-border-hover)}
  input:not([type="checkbox"]):focus,textarea:focus,select:focus{background:var(--input-bg);border-color:var(--accent);box-shadow:var(--focus)}
  input::placeholder,textarea::placeholder{color:var(--muted);opacity:.85}
  .chip-row{display:flex;gap:6px;flex-wrap:wrap;margin-top:6px}
  .chip{
    height:26px;padding:0 10px;border-radius:999px;border:1px solid var(--input-border);
    background:var(--input-bg);color:var(--text-2);font-size:12px;cursor:pointer;
    transition:all .12s;
  }
  .chip:hover{border-color:var(--accent);color:var(--accent)}
  .chip.active{background:var(--accent-soft);border-color:var(--accent);color:var(--accent);font-weight:600}
  .cluster-table{width:100%;border-collapse:collapse;margin:12px 0}
  .cluster-table th,.cluster-table td{padding:8px 6px;border-bottom:1px solid var(--line);vertical-align:middle}
  .cluster-table input[type="text"],.cluster-table input[type="number"]{width:100%;height:32px;font-size:12.5px}
  .cluster-item{
    background:var(--input-bg);border:1px solid var(--line);border-radius:10px;
    padding:12px 14px;margin-top:10px;
  }
  .cluster-item-head{display:flex;justify-content:space-between;align-items:center;gap:8px;margin-bottom:8px;flex-wrap:wrap}
  .guide-steps{display:grid;grid-template-columns:repeat(auto-fit,minmax(200px,1fr));gap:12px;margin:10px 0 4px}
  .guide-step{background:var(--input-bg);border:1px solid var(--line);border-radius:10px;padding:12px 14px}
  .guide-num{display:inline-grid;place-items:center;width:20px;height:20px;border-radius:999px;background:var(--accent-soft);color:var(--accent);font-size:11.5px;font-weight:700;margin-right:6px}
  .guide-title{font-size:13px;font-weight:600;color:var(--text);margin-bottom:6px;display:flex;align-items:center}
  .guide-desc{font-size:12px;color:var(--muted);line-height:1.55;margin:0}

  .btn{
    display:inline-flex;align-items:center;justify-content:center;gap:6px;
    height:var(--ctl-h);padding:0 12px;border-radius:var(--radius);
    border:1px solid var(--line);background:var(--canvas);color:var(--text);
    font-size:12.5px;font-weight:500;cursor:pointer;text-decoration:none;
    transition:background .12s,border-color .12s;white-space:nowrap;
  }
  .btn:hover{background:var(--surface);border-color:var(--muted)}
  .btn-sm{height:28px;padding:0 9px;font-size:12px}
  .btn-primary{background:var(--accent-btn);color:#fff;border-color:var(--accent-btn)}
  .btn-primary:hover{background:var(--accent-hover);border-color:var(--accent-hover)}
  .btn-danger-ghost{color:var(--red);border-color:transparent;background:transparent}
  .btn-danger-ghost:hover{background:var(--red-bg);border-color:transparent}
  .btn-danger{background:var(--red);color:#fff;border-color:var(--red)}
  .btn-danger:hover{opacity:.9}

  /* 表格裸落画布，仅保留极淡行分隔线 */
  .table-wrap{width:100%;overflow-x:auto;-webkit-overflow-scrolling:touch}
  table{width:100%;border-collapse:collapse;font-size:13px}
  th,td{text-align:left;padding:11px 10px;border-bottom:1px solid var(--line-subtle);vertical-align:middle}
  th{font-size:11.5px;font-weight:600;color:var(--muted);border-bottom:1px solid var(--line);white-space:nowrap}
  tbody tr:hover{background:var(--row-hover)}
  .t-link{color:var(--text);text-decoration:none;font-weight:550}
  .t-link:hover{color:var(--accent)}
  .meta{font-size:11.5px;color:var(--muted);font-variant-numeric:tabular-nums}
  .num{font-variant-numeric:tabular-nums}
  .nowrap{white-space:nowrap}
  .row-actions{display:flex;gap:6px;flex-wrap:nowrap;align-items:center}

  /* 告警胶囊仅留给需处置的异常/待确认；常规状态用安静中性纯文字 */
  .badge{display:inline-flex;align-items:center;padding:2px 8px;border-radius:999px;font-size:11.5px;font-weight:600;white-space:nowrap}
  .b-input_required{background:var(--amber-bg);color:var(--amber)}
  .b-failed{background:var(--red-bg);color:var(--red)}
  .st-text{font-size:12.5px;font-weight:500;white-space:nowrap;color:var(--muted)}
  .st-running{color:var(--accent);font-weight:600}
  .st-done{color:var(--green)}
  .ev-code{font-family:ui-monospace,SFMono-Regular,Menlo,monospace;font-size:12px;color:var(--text)}

  .empty{padding:44px 16px;text-align:center;color:var(--muted);font-size:13px}
  .empty strong{display:block;color:var(--text);font-size:14px;margin-bottom:4px}

  /* 面板切换 */
  .pane{display:none}.pane.active{display:block}
  .section-box{background:var(--surface);border-radius:var(--radius-lg);padding:20px;margin-bottom:16px}
  .section-box h3{margin:0 0 12px;font-size:14px;font-weight:600}
  .form-grid{display:grid;gap:14px;max-width:640px}
  .field label{display:block;font-size:12px;font-weight:550;color:var(--text-2);margin-bottom:5px}
  .field input,.field textarea,.field select{width:100%}
  .form-row-3{display:grid;grid-template-columns:1fr 1fr 110px;gap:10px}
  .two-col{display:grid;grid-template-columns:1.3fr 1fr;gap:18px;align-items:start}

  /* 群聊 */
  .chat-shell{background:var(--surface);border-radius:var(--radius-lg);padding:14px;display:flex;flex-direction:column;gap:12px}
  .chat-box{min-height:280px;max-height:460px;overflow-y:auto;display:flex;flex-direction:column;gap:10px;padding:4px}
  .bubble{background:var(--card-active);border-radius:10px;padding:10px 13px;max-width:78%;box-shadow:0 1px 2px rgba(15,23,42,.06)}
  .bubble.owner{align-self:flex-end;background:var(--accent-soft)}
  .bubble-body{white-space:pre-wrap;word-break:break-word;margin-top:3px}

  /* 代码块 */
  .code-head{display:flex;justify-content:space-between;align-items:center;margin-bottom:8px}
  pre.cmd{margin:0;background:#0f172a;color:#e2e8f0;padding:14px 16px;border-radius:10px;overflow-x:auto;font-size:12.5px;line-height:1.6;font-family:ui-monospace,SFMono-Regular,Menlo,monospace}

  /* Toast 轻量提示 */
  .toast{
    position:fixed;top:16px;right:20px;z-index:99;background:var(--text);color:#fff;
    padding:9px 14px;border-radius:var(--radius);font-size:12.5px;font-weight:500;
    box-shadow:0 8px 24px rgba(15,23,42,.18);opacity:0;pointer-events:none;
    transform:translateY(-6px);transition:opacity .18s,transform .18s;
  }
  .toast.show{opacity:1;transform:translateY(0)}

  @media(max-width:960px){
    .stat-strip{grid-template-columns:repeat(4,minmax(0,1fr))}
    .two-col{grid-template-columns:1fr}
  }
  @media(max-width:760px){
    body{flex-direction:column}
    aside{width:100%;border-right:0;border-bottom:1px solid var(--line);flex-direction:row;overflow-x:auto;padding:10px;gap:4px;align-items:center}
    .brand{border-bottom:0;padding:0 8px 0 2px;margin:0;flex-shrink:0}
    .ver{display:none}
    .nav-btn{width:auto;flex-shrink:0;padding:0 10px;height:34px}
    main{padding:14px 14px 36px}
    .stat-strip{grid-template-columns:repeat(2,minmax(0,1fr))}
    .form-row-3{grid-template-columns:1fr}
    table{min-width:600px}
    input,textarea,select{font-size:16px}
  }
</style>
</head>
<body>
<div class="toast" id="toast" role="status" aria-live="polite"></div>

<aside aria-label="主导航">
  <div class="brand">
    <div class="brand-left"><span class="brand-mark" aria-hidden="true">M</span><span>Muse Hub</span></div>
    <span class="ver">v__VERSION__</span>
  </div>
  <button type="button" class="nav-btn active" data-pane="tasks" onclick="showPane('tasks',this)">
    <svg viewBox="0 0 24 24"><rect x="3" y="4" width="18" height="16" rx="2"/><path d="M8 9h8M8 13h8M8 17h5"/></svg>
    <span data-i18n="nav_tasks">任务管理</span>
  </button>
  <button type="button" class="nav-btn" data-pane="dispatch" onclick="showPane('dispatch',this)">
    <svg viewBox="0 0 24 24"><path d="M22 2L11 13"/><path d="M22 2l-7 20-4-9-9-4 20-7z"/></svg>
    <span data-i18n="nav_dispatch">派发任务</span>
  </button>
  <button type="button" class="nav-btn" data-pane="chat" onclick="showPane('chat',this)">
    <svg viewBox="0 0 24 24"><path d="M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z"/></svg>
    <span data-i18n="nav_chat">群聊协作</span>
  </button>
  <button type="button" class="nav-btn" data-pane="workers" onclick="showPane('workers',this)">
    <svg viewBox="0 0 24 24"><path d="M17 21v-2a4 4 0 0 0-4-4H5a4 4 0 0 0-4 4v2"/><circle cx="9" cy="7" r="4"/><path d="M23 21v-2a4 4 0 0 0-3-3.87"/><path d="M16 3.13a4 4 0 0 1 0 7.75"/></svg>
    <span data-i18n="nav_workers">成员与额度</span>
  </button>
  <button type="button" class="nav-btn" data-pane="accounts" onclick="showPane('accounts',this)">
    <svg viewBox="0 0 24 24"><rect x="2" y="5" width="20" height="14" rx="2"/><path d="M2 10h20"/><path d="M6 15h4"/></svg>
    <span data-i18n="nav_accounts">Muse 账户</span>
  </button>
  <button type="button" class="nav-btn" data-pane="enroll" onclick="showPane('enroll',this)">
    <svg viewBox="0 0 24 24"><path d="M21 2l-2 2m-7.61 7.61a5.5 5.5 0 1 1-7.778 7.778 5.5 5.5 0 0 1 7.777-7.777zm0 0L15.5 7.5m0 0l3 3L22 7l-3-3m-3.5 3.5L19 4"/></svg>
    <span data-i18n="nav_enroll">一键入驻</span>
  </button>
  <button type="button" class="nav-btn" data-pane="schedules" onclick="showPane('schedules',this)">
    <svg viewBox="0 0 24 24"><circle cx="12" cy="12" r="9"/><path d="M12 7v5l3 2"/></svg>
    <span data-i18n="nav_schedules">定时与锁</span>
  </button>
  <button type="button" class="nav-btn" data-pane="events" onclick="showPane('events',this)">
    <svg viewBox="0 0 24 24"><path d="M4 6h16M4 12h16M4 18h10"/></svg>
    <span data-i18n="nav_events">事件 Trace</span>
  </button>
</aside>

<main>
  <header class="topbar">
    <div class="page-heading">
      <h1 id="pageTitle">任务管理</h1>
      <span class="sub-meta"><span class="live-dot"></span><span id="syncText">已同步</span></span>
    </div>
    <div class="row">
      <button type="button" class="btn" id="themeBtn" onclick="toggleTheme()" aria-label="切换深浅色主题">深色</button>
      <button type="button" class="btn" id="langBtn" onclick="toggleLang()" aria-label="切换语言">EN</button>
      <button type="button" class="btn" onclick="refreshAll(true)" data-i18n="btn_refresh">刷新</button>
      <a class="btn" href="/api/export.md" target="_blank" rel="noopener" data-i18n="btn_export">导出 Markdown</a>
      <button type="button" class="btn" onclick="logout()" data-i18n="btn_logout">退出登录</button>
    </div>
  </header>

  <div class="stat-strip" id="stats" role="group" aria-label="按状态筛选"></div>

  <section id="pane-tasks" class="pane active">
    <div class="toolbar">
      <input id="qSearch" type="search" placeholder="搜索任务标题、ID 或执行者" oninput="renderTasks()" style="min-width:240px;flex:1;max-width:360px">
      <div class="row">
        <button type="button" class="btn" onclick="batchAction('retry')" data-i18n="batch_retry">批量重试</button>
        <button type="button" class="btn" onclick="batchAction('cancel')" data-i18n="batch_cancel">批量取消</button>
        <button type="button" class="btn" onclick="batchAction('cleanup_terminal')" data-i18n="batch_clean">清理终态</button>
        <button type="button" class="btn btn-danger-ghost" onclick="batchAction('delete')" data-i18n="batch_del">批量删除</button>
      </div>
    </div>
    <div class="table-wrap">
      <table>
        <thead>
          <tr>
            <th style="width:32px"><input type="checkbox" aria-label="全选" onclick="toggleAll(this)"></th>
            <th data-i18n="th_task">任务</th>
            <th style="width:96px" data-i18n="th_status">状态</th>
            <th style="width:120px" data-i18n="th_worker">执行者</th>
            <th style="width:72px" data-i18n="th_prio">优先级</th>
            <th style="width:252px" data-i18n="th_actions">操作</th>
          </tr>
        </thead>
        <tbody id="taskBody"></tbody>
      </table>
    </div>
  </section>

  <section id="pane-dispatch" class="pane">
    <div class="section-box">
      <h3>新建并派发任务</h3>
      <div class="form-grid">
        <div class="field">
          <label for="dTitle">任务标题 *</label>
          <input id="dTitle" placeholder="简明描述要完成的目标">
        </div>
        <div class="field">
          <label for="dPrompt">任务指令（Prompt）</label>
          <textarea id="dPrompt" rows="4" placeholder="写明具体步骤、输出格式与边界约束"></textarea>
        </div>
        <div class="field">
          <label for="dContext">背景上下文（Context）</label>
          <textarea id="dContext" rows="3" placeholder="协作者无共享记忆，请写清必要背景信息"></textarea>
        </div>
        <div class="form-row-3">
          <div class="field">
            <label for="dWorker">定向成员（可选）</label>
            <input id="dWorker" placeholder="留空进公共池">
          </div>
          <div class="field">
            <label for="dCaps">能力要求（点选岗位或逗号分隔）</label>
            <input id="dCaps" placeholder="如 web,coding 或 image,design">
          </div>
          <div class="field">
            <label for="dPrio">优先级</label>
            <input id="dPrio" type="number" value="0">
          </div>
        </div>
        <div class="field">
          <label>快捷选择工作类型</label>
          <div class="chip-row">
            <button type="button" class="chip" onclick="applyDispatchPreset('web,coding,deploy','muse-web')">建站</button>
            <button type="button" class="chip" onclick="applyDispatchPreset('image,design,banner','muse-image')">生图</button>
            <button type="button" class="chip" onclick="applyDispatchPreset('qa,review,testing','muse-qa')">质检</button>
            <button type="button" class="chip" onclick="applyDispatchPreset('product_check,audit,research','muse-product')">产品检查</button>
            <button type="button" class="chip" onclick="applyDispatchPreset('seo,content,analytics','muse-seo')">站点 SEO</button>
          </div>
        </div>
        <div class="row">
          <button type="button" class="btn btn-primary" onclick="createTask()">派发任务</button>
        </div>
      </div>
    </div>
  </section>

  <section id="pane-chat" class="pane">
    <div class="chat-shell">
      <div class="chat-box" id="chatBox"></div>
      <div id="chatPendingFiles" class="row" style="gap:6px;flex-wrap:wrap;display:none"></div>
      <div class="row">
        <select id="chatTo" aria-label="接收成员" style="min-width:140px">
          <option value="muse-main">老大 (muse-main)</option>
          <option value="all">全体成员</option>
        </select>
        <input id="chatFile" type="file" multiple style="display:none" onchange="onChatFilesSelected(this.files)">
        <button type="button" class="btn" onclick="document.getElementById('chatFile').click()" title="上传附件">📎</button>
        <input id="chatInput" placeholder="输入消息并回车发送（支持粘贴图片/文件）..." style="flex:1;min-width:180px" onkeydown="if(event.key==='Enter')sendChat()" onpaste="onChatPaste(event)">
        <button type="button" class="btn btn-primary" onclick="sendChat()">发送</button>
      </div>
      <div id="chatStatus" class="muted" style="font-size:12px"></div>
    </div>
  </section>

  <section id="pane-workers" class="pane">
    <div class="table-wrap">
      <table>
        <thead>
          <tr>
            <th>成员</th>
            <th style="width:76px">状态</th>
            <th>能力标签</th>
            <th style="width:68px">并发</th>
            <th style="width:92px">完成 / 失败</th>
            <th style="min-width:200px">额度监控（已用 / 剩余）</th>
            <th style="width:116px">累计消耗</th>
            <th style="width:76px">操作</th>
          </tr>
        </thead>
        <tbody id="workerBody"></tbody>
      </table>
    </div>
  </section>

  <section id="pane-accounts" class="pane">
    <div class="stat-strip" id="accStats" style="grid-template-columns:repeat(4,minmax(0,1fr));margin-bottom:14px"></div>
    <div class="toolbar">
      <div class="row" style="flex:1;min-width:240px">
        <input id="accSearch" type="search" placeholder="搜索代号(MUS-0001)、姓名、邮箱、国家或职位" oninput="renderAccounts()" style="min-width:220px;flex:1;max-width:340px">
        <select id="accLevelFilter" onchange="renderAccounts()" aria-label="按职位筛选">
          <option value="">全部职位</option>
          <option value="L1">L1</option>
          <option value="L2">L2</option>
          <option value="L3">L3</option>
          <option value="L4">L4</option>
          <option value="L5">L5</option>
        </select>
        <select id="accStatusFilter" onchange="renderAccounts()" aria-label="按账户状态筛选">
          <option value="">全部状态</option>
          <option value="active">正常 (active)</option>
          <option value="low_balance">低余额 (low_balance)</option>
          <option value="exhausted">已耗尽 (exhausted)</option>
          <option value="suspended">已停用 (suspended)</option>
        </select>
      </div>
      <div class="row">
        <button type="button" class="btn" onclick="toggleAccApiDoc()">API 回传示例</button>
        <button type="button" class="btn" onclick="openAccBatch()">批量添加账户</button>
        <button type="button" class="btn btn-primary" onclick="openAccForm()">+ 新增账户</button>
      </div>
    </div>

    <div class="section-box" id="accApiDoc" style="display:none;max-width:960px">
      <div class="code-head">
        <h3 style="margin:0">Muse 额度回传 API 接入示例</h3>
        <button type="button" class="btn btn-sm" onclick="copyAccApiCurl()">复制 curl</button>
      </div>
      <p class="meta" style="margin:0 0 10px">Muse 可直接将回传 JSON POST 到 <code>/api/accounts/quota</code>，系统按唯一邮箱 <code>account_email</code> 自动匹配账户，更新周使用率（<code>weekly_usage_percent</code>）、套餐、重置时间与余额状态。</p>
      <pre class="cmd" id="accApiCurl"></pre>
    </div>

    <div class="section-box" id="accBatchBox" style="display:none;max-width:960px">
      <div class="row" style="justify-content:space-between;margin-bottom:10px">
        <h3 style="margin:0">批量添加 Muse 账户（自动生成 MUS-NNNN 代号与随机姓名）</h3>
        <button type="button" class="btn btn-sm" onclick="closeAccBatch()">收起</button>
      </div>
      <p class="meta" style="margin:0 0 12px">
        每行 1 个账户，最少只需填 <code>邮箱, 国家, 注册日期</code>（支持逗号 / Tab / 空格分隔，亦可在第 4、5 列追加职位与自定义姓名）；代号自动按 <code>MUS-0001</code> 递增，姓名按国家自动随机生成（参考姓名生成工具：<a href="https://duoguodizhi.com/" target="_blank" rel="noopener" style="color:var(--accent)">duoguodizhi.com</a>）。邮箱已存在时自动跳过。
      </p>
      <div class="form-grid" style="max-width:100%">
        <div class="form-row-3">
          <div class="field">
            <label for="accBatchCountry">默认国家（行内未填时生效）</label>
            <input id="accBatchCountry" value="US" placeholder="如 US / JP / SG">
          </div>
          <div class="field">
            <label for="accBatchDate">默认注册日期</label>
            <input id="accBatchDate" type="date">
          </div>
          <div class="field">
            <label for="accBatchLevel">默认职位</label>
            <select id="accBatchLevel">
              <option value="L1" selected>L1</option>
              <option value="L2">L2</option>
              <option value="L3">L3</option>
              <option value="L4">L4</option>
              <option value="L5">L5</option>
            </select>
          </div>
        </div>
        <div class="field">
          <label for="accBatchLines">批量账户列表（格式：邮箱, 国家, 注册日期[, 职位][, 姓名]）</label>
          <textarea id="accBatchLines" rows="6" placeholder="alice@example.com, US, 2026-12-29&#10;muse02@example.com, JP, 2026-12-29, L2&#10;muse03@example.com, SG, 2026-12-29"></textarea>
        </div>
        <div class="row">
          <button type="button" class="btn btn-primary" onclick="submitAccBatch()">批量导入账户</button>
          <button type="button" class="btn" onclick="closeAccBatch()">取消</button>
        </div>
        <div id="accBatchResult" class="meta"></div>
      </div>
    </div>

    <div class="section-box" id="accFormBox" style="display:none;max-width:960px">
      <div class="row" style="justify-content:space-between;margin-bottom:12px">
        <h3 id="accFormTitle" style="margin:0">新增 Muse 账户</h3>
        <button type="button" class="btn btn-sm" onclick="closeAccForm()">收起</button>
      </div>
      <input type="hidden" id="accEditId">
      <div class="form-grid" style="max-width:100%">
        <div class="form-row-3">
          <div class="field">
            <label for="accCodeName">代号（留空自动生成 MUS-NNNN）</label>
            <input id="accCodeName" placeholder="自动生成，如 MUS-0001">
          </div>
          <div class="field">
            <label for="accName">名字（留空自动随机生成 · <a href="https://duoguodizhi.com/" target="_blank" rel="noopener" style="color:var(--accent)">duoguodizhi.com</a>）</label>
            <div class="row" style="flex-wrap:nowrap">
              <input id="accName" placeholder="留空自动生成随机名字" style="flex:1">
              <button type="button" class="btn btn-sm" onclick="fillRandomName()">随机</button>
            </div>
          </div>
          <div class="field">
            <label for="accEmail">Muse 邮箱 *（唯一）</label>
            <input id="accEmail" type="email" placeholder="alice@example.com">
          </div>
        </div>
        <div class="form-row-3">
          <div class="field">
            <label for="accCountry">国家 / 地区</label>
            <input id="accCountry" placeholder="如 US / JP / SG / CN">
          </div>
          <div class="field">
            <label for="accRegDate">注册日期</label>
            <input id="accRegDate" type="date">
          </div>
          <div class="field">
            <label for="accLevel">职位等级</label>
            <select id="accLevel">
              <option value="L1">L1</option>
              <option value="L2">L2</option>
              <option value="L3">L3</option>
              <option value="L4">L4</option>
              <option value="L5">L5</option>
            </select>
          </div>
        </div>
        <div class="form-row-3">
          <div class="field">
            <label for="accBoundWorker">绑定成员（同步到成员与额度）</label>
            <input id="accBoundWorker" list="workerNameList" placeholder="如 muse-main / muse-web（可选）">
            <datalist id="workerNameList"></datalist>
          </div>
          <div class="field">
            <label for="accBalance">账户余额 / 套餐</label>
            <div class="row" style="flex-wrap:nowrap">
              <input id="accBalance" type="number" step="0.01" value="0" placeholder="0.00" style="width:55%">
              <input id="accSubscription" placeholder="free / pro" style="width:45%">
            </div>
          </div>
          <div class="field">
            <label for="accStatus">账户状态</label>
            <select id="accStatus">
              <option value="active">正常 (active)</option>
              <option value="low_balance">低余额 (low_balance)</option>
              <option value="exhausted">已耗尽 (exhausted)</option>
              <option value="suspended">已停用 (suspended)</option>
            </select>
          </div>
        </div>
        <div class="field">
          <label for="accRegLog">注册日志 / 备注</label>
          <textarea id="accRegLog" rows="2" placeholder="记录注册渠道、节点或运维备注（请勿填写密码或明文私钥）"></textarea>
        </div>
        <div class="row">
          <button type="button" class="btn btn-primary" onclick="saveAccount()">保存账户</button>
          <button type="button" class="btn" onclick="closeAccForm()">取消</button>
        </div>
      </div>
    </div>

    <div class="section-box" id="accSyncBox" style="display:none;max-width:720px">
      <div class="row" style="justify-content:space-between;margin-bottom:10px">
        <h3 id="accSyncTitle" style="margin:0">快速更新账户额度</h3>
        <button type="button" class="btn btn-sm" onclick="closeAccSync()">收起</button>
      </div>
      <input type="hidden" id="accSyncId">
      <div class="form-row-3" style="margin-bottom:12px">
        <div class="field">
          <label for="accSyncUsagePct">周已用百分比 (%)</label>
          <input id="accSyncUsagePct" type="number" min="0" max="100" step="0.1" placeholder="如 9">
        </div>
        <div class="field">
          <label for="accSyncSub">订阅套餐</label>
          <input id="accSyncSub" placeholder="free / pro">
        </div>
        <div class="field">
          <label for="accSyncBal">账户余额</label>
          <input id="accSyncBal" type="number" step="0.01">
        </div>
      </div>
      <div class="row">
        <button type="button" class="btn btn-primary" onclick="submitAccSync()">提交额度更新</button>
        <button type="button" class="btn" onclick="closeAccSync()">取消</button>
      </div>
    </div>

    <div class="table-wrap">
      <table>
        <thead>
          <tr>
            <th style="width:155px">代号 / 名字</th>
            <th style="min-width:190px">唯一邮箱 / 归属</th>
            <th style="width:62px">职位</th>
            <th style="width:120px">国家 / 注册日期</th>
            <th style="min-width:220px">周额度 / 余额信息</th>
            <th style="width:82px">状态</th>
            <th style="width:190px">操作</th>
          </tr>
        </thead>
        <tbody id="accountBody"></tbody>
      </table>
    </div>
  </section>

  <section id="pane-enroll" class="pane">
    <div class="section-box" style="max-width:960px">
      <h3>如何在 Muse 上配置并接入中枢（纯 Rust 单二进制 · 4 步指南）</h3>
      <div class="guide-steps">
        <div class="guide-step">
          <div class="guide-title"><span class="guide-num">1</span>核对中枢公网地址</div>
          <p class="guide-desc">中枢地址与客户端二进制均走自有域名（默认由 <code>PUBLIC_HUB_URL</code> 配置，例如 <code>https://hub.example.com</code>），通过直下 <code>/downloads/muse-cli-linux-x86_64</code> 并校验实时 SHA-256（不使用 <code>curl | sh</code>，避免触发 Agent 安全拦截）。</p>
        </div>
        <div class="guide-step">
          <div class="guide-title"><span class="guide-num">2</span>选择岗位生成命令</div>
          <p class="guide-desc">在下方勾选集群岗位（建站 / 生图 / 质检 / 产品检查 / 站点 SEO），点击「一键部署集群方案」批量生成 60 分钟一次性领取码。</p>
        </div>
        <div class="guide-step">
          <div class="guide-title"><span class="guide-num">3</span>发给对应 Muse 执行</div>
          <p class="guide-desc">点「复制 Muse 提示词」整段发给对应的 Muse；它会自动从本中枢下载 <code>muse-cli</code>、换取独立令牌落盘 <code>~/.muse-hub/token</code>（600）并启动轮询。</p>
        </div>
        <div class="guide-step">
          <div class="guide-title"><span class="guide-num">4</span>核对上线并开始派活</div>
          <p class="guide-desc">回到左侧「成员与额度」看到成员变为「在线」即可。若新 Muse 误判为外部指令拒绝，新开干净对话先确认主人身份再发即可。</p>
        </div>
      </div>
      <div class="field" style="margin-top:12px;max-width:520px">
        <label for="clusterHubUrl">中枢公网地址（用于生成下载与入驻命令，可在环境变量 <code>PUBLIC_HUB_URL</code> 配置）</label>
        <input id="clusterHubUrl" value="" placeholder="https://hub.example.com">
      </div>
    </div>

    <div class="section-box" style="max-width:960px">
      <div class="row" style="justify-content:space-between;margin-bottom:8px">
        <h3 style="margin:0">集群一键配置方案（按工作类型批量入驻）</h3>
        <div class="row">
          <button type="button" class="chip active" id="presetFull" onclick="loadClusterPreset('full',this)">全套建站团队 (6人)</button>
          <button type="button" class="chip" id="presetLite" onclick="loadClusterPreset('lite',this)">轻量出图+建站 (3人)</button>
          <button type="button" class="chip" id="presetSeo" onclick="loadClusterPreset('seo',this)">质检+产品+SEO (3人)</button>
        </div>
      </div>
      <p class="meta" style="margin:0 0 12px">勾选需要部署的工作岗位，可自定义成员名、能力标签与并发上限；点击「一键部署集群方案」将批量开启 60 分钟预授权窗口并生成全部专属入驻命令。</p>
      <div class="table-wrap">
        <table class="cluster-table">
          <thead>
            <tr>
              <th style="width:36px">启用</th>
              <th style="width:110px">工作类型</th>
              <th style="width:150px">成员名</th>
              <th>能力标签（自动路由依据）</th>
              <th style="width:84px">并发</th>
              <th style="width:60px">操作</th>
            </tr>
          </thead>
          <tbody id="clusterBody"></tbody>
        </table>
      </div>
      <div class="row" style="margin-top:10px">
        <button type="button" class="btn btn-primary" onclick="deployCluster()">一键部署集群方案</button>
        <button type="button" class="btn" onclick="addClusterRow()">+ 添加岗位成员</button>
        <button type="button" class="btn" onclick="copyAllClusterCmds()">复制全部命令</button>
        <button type="button" class="btn" onclick="exportClusterJson()">导出方案 JSON</button>
      </div>
      <div id="clusterResult" style="margin-top:14px"></div>
    </div>

    <div class="section-box" style="max-width:960px">
      <h3>单个成员入驻（优先调用 Muse 账户长期令牌 · 默认永久有效）</h3>
      <p class="meta" style="margin:0 0 12px">选择已有 Muse 账户可直接复用其永久/自定义时效令牌入驻，无 30 分钟过期限制；也支持在「Muse 账户」页随时换令牌。</p>
      <div class="field" style="margin-bottom:10px;max-width:520px">
        <label for="eAccountId">选择 Muse 账户（调用账户绑定令牌）</label>
        <select id="eAccountId" onchange="onEnrollAccountChange()">
          <option value="">-- 不绑定账户（使用临时 30 分钟预授权码） --</option>
        </select>
      </div>
      <div class="form-row-3" style="margin-bottom:10px">
        <div class="field">
          <label for="eWorker">成员名 *</label>
          <input id="eWorker" placeholder="如 muse-main">
        </div>
        <div class="field">
          <label for="eCaps">能力上限</label>
          <input id="eCaps" placeholder="如 web,coding,deploy">
        </div>
        <div class="field">
          <label for="eMc">并发 (5–32)</label>
          <input id="eMc" type="number" value="10" min="5" max="32">
        </div>
      </div>
      <div class="chip-row" style="margin-bottom:12px">
        <button type="button" class="chip" onclick="fillSingleRole('muse-web','web,coding,deploy')">建站</button>
        <button type="button" class="chip" onclick="fillSingleRole('muse-image','image,design,banner')">生图</button>
        <button type="button" class="chip" onclick="fillSingleRole('muse-qa','qa,review,testing')">质检</button>
        <button type="button" class="chip" onclick="fillSingleRole('muse-product','product_check,audit,research')">产品检查</button>
        <button type="button" class="chip" onclick="fillSingleRole('muse-seo','seo,content,analytics')">站点 SEO</button>
      </div>
      <div class="row" style="margin-bottom:14px">
        <button type="button" class="btn btn-primary" onclick="genPreauth()">生成入驻命令</button>
        <button type="button" class="btn" onclick="copyEnroll()">复制命令</button>
        <button type="button" class="btn" onclick="copySingleMusePrompt()">复制 Muse 提示词</button>
      </div>
      <pre class="cmd" id="enrollOut">填写新成员名并点击「生成入驻命令」...</pre>
    </div>
  </section>

  <section id="pane-schedules" class="pane">
    <div class="two-col">
      <div class="section-box">
        <h3>定时派活模板</h3>
        <div class="form-grid" style="margin-bottom:16px">
          <div class="field"><label for="sTitle">模板标题</label><input id="sTitle" placeholder="如 每日状态巡检"></div>
          <div class="field"><label for="sPrompt">执行指令</label><input id="sPrompt" placeholder="具体 Prompt"></div>
          <div class="row">
            <div class="field" style="width:130px"><label for="sInterval">周期（分钟）</label><input id="sInterval" type="number" value="60" min="1"></div>
            <button type="button" class="btn btn-primary" style="margin-top:19px" onclick="addSchedule()">添加定时</button>
          </div>
        </div>
        <div id="schedList"></div>
      </div>
      <div class="section-box">
        <h3>活跃资源占用锁</h3>
        <div id="lockList"></div>
      </div>
    </div>
  </section>

  <section id="pane-events" class="pane">
    <div class="table-wrap">
      <table>
        <thead>
          <tr>
            <th style="width:64px">序号</th>
            <th style="width:96px">时间</th>
            <th style="width:130px">事件</th>
            <th style="width:120px">任务 ID</th>
            <th style="width:110px">成员</th>
            <th>详情</th>
          </tr>
        </thead>
        <tbody id="eventBody"></tbody>
      </table>
    </div>
  </section>
</main>

<script>
let STATE = {summary:{counts:{},tasks:[]}, workers:[]};
let FILTER_STATUS = '';
let CURRENT_PANE = 'tasks';
let LANG = localStorage.getItem('muse_lang') || 'zh';
let THEME = localStorage.getItem('muse_theme') || 'light';
let toastTimer = null;

const I18N = {
  zh: {
    nav_tasks:'任务管理', nav_dispatch:'派发任务', nav_chat:'群聊协作',
    nav_workers:'成员与额度', nav_accounts:'Muse 账户', nav_enroll:'一键入驻', nav_schedules:'定时与锁', nav_events:'事件 Trace',
    btn_refresh:'刷新', btn_export:'导出 Markdown', btn_logout:'退出登录',
    theme_dark:'深色', theme_light:'浅色',
    all:'全部', pending:'待领取', running:'执行中', input_required:'待确认',
    done:'已完成', failed:'失败', canceled:'已取消',
    search_ph:'搜索任务标题、ID 或执行者',
    approve:'放行', retry:'重试', cancel:'取消', del:'删除', remove:'移除',
    online:'在线', offline:'离线', updated_at:'更新于 ',
    batch_retry:'批量重试', batch_cancel:'批量取消', batch_clean:'清理终态', batch_del:'批量删除',
    th_task:'任务', th_status:'状态', th_worker:'执行者', th_prio:'优先级', th_actions:'操作',
  },
  en: {
    nav_tasks:'Tasks', nav_dispatch:'Dispatch', nav_chat:'Group Chat',
    nav_workers:'Workers & Quota', nav_accounts:'Muse Accounts', nav_enroll:'Quick Enroll', nav_schedules:'Schedules & Locks', nav_events:'Event Trace',
    btn_refresh:'Refresh', btn_export:'Export MD', btn_logout:'Sign Out',
    theme_dark:'Dark', theme_light:'Light',
    all:'All', pending:'Pending', running:'Running', input_required:'Input Needed',
    done:'Done', failed:'Failed', canceled:'Canceled',
    search_ph:'Search title, ID, or worker',
    approve:'Approve', retry:'Retry', cancel:'Cancel', del:'Delete', remove:'Remove',
    online:'Online', offline:'Offline', updated_at:'Updated ',
    batch_retry:'Batch Retry', batch_cancel:'Batch Cancel', batch_clean:'Clean Terminal', batch_del:'Batch Delete',
    th_task:'Task', th_status:'Status', th_worker:'Worker', th_prio:'Priority', th_actions:'Actions',
  }
};
function tr(k){ return (I18N[LANG] && I18N[LANG][k]) || I18N.zh[k] || k; }

function applyTheme(){
  if(THEME === 'dark') document.documentElement.setAttribute('data-theme','dark');
  else document.documentElement.removeAttribute('data-theme');
  document.getElementById('themeBtn').textContent = THEME === 'dark' ? tr('theme_light') : tr('theme_dark');
}
function toggleTheme(){
  THEME = THEME === 'dark' ? 'light' : 'dark';
  localStorage.setItem('muse_theme', THEME);
  applyTheme();
}
function applyLang(){
  document.documentElement.lang = LANG === 'en' ? 'en' : 'zh-CN';
  document.getElementById('langBtn').textContent = LANG === 'en' ? '中文' : 'EN';
  document.querySelectorAll('[data-i18n]').forEach(el => {
    el.textContent = tr(el.getAttribute('data-i18n'));
  });
  const s = document.getElementById('qSearch');
  if(s) s.placeholder = tr('search_ph');
  document.getElementById('pageTitle').textContent = tr('nav_' + CURRENT_PANE);
  applyTheme();
  renderStats(); renderTasks(); renderWorkers();
}
function toggleLang(){
  LANG = LANG === 'zh' ? 'en' : 'zh';
  localStorage.setItem('muse_lang', LANG);
  applyLang();
}

function toast(msg){
  const el = document.getElementById('toast');
  el.textContent = msg;
  el.classList.add('show');
  clearTimeout(toastTimer);
  toastTimer = setTimeout(()=>el.classList.remove('show'), 2400);
}

const VALID_PANES = ['tasks','dispatch','chat','workers','accounts','enroll','schedules','events'];
const VALID_STATUSES = ['pending','running','input_required','done','failed','canceled'];

function resolveRouteFromUrl(){
  const pathSeg = (location.pathname || '/').replace(/^\/+|\/+$/g, '').split('/')[0] || '';
  const hashSeg = (location.hash || '').replace(/^#\/?/, '').split('?')[0] || '';
  const params = new URLSearchParams(location.search);
  const queryTab = params.get('tab') || '';
  let pane = 'tasks';
  if(VALID_PANES.includes(pathSeg)) pane = pathSeg;
  else if(VALID_PANES.includes(hashSeg)) pane = hashSeg;
  else if(VALID_PANES.includes(queryTab)) pane = queryTab;
  const st = params.get('status') || '';
  const status = VALID_STATUSES.includes(st) ? st : '';
  return {pane, status};
}

function buildRouteUrl(pane, status){
  const base = '/' + (VALID_PANES.includes(pane) ? pane : 'tasks');
  if(pane === 'tasks' && status && VALID_STATUSES.includes(status)){
    return `${base}?status=${encodeURIComponent(status)}`;
  }
  return base;
}

function syncUrl(pane, status, replace=false){
  const target = buildRouteUrl(pane, status);
  const current = location.pathname + location.search;
  if(current === target && !location.hash) return;
  const fn = replace ? history.replaceState : history.pushState;
  fn.call(history, {pane, status}, '', target);
}

function showPane(id, btn, opts={}){
  const pane = VALID_PANES.includes(id) ? id : 'tasks';
  CURRENT_PANE = pane;
  document.querySelectorAll('.pane').forEach(p=>p.classList.remove('active'));
  document.querySelectorAll('.nav-btn').forEach(b=>b.classList.remove('active'));
  document.getElementById('pane-'+pane).classList.add('active');
  const activeBtn = btn || document.querySelector(`.nav-btn[data-pane="${pane}"]`);
  if(activeBtn) activeBtn.classList.add('active');
  const title = tr('nav_' + pane);
  document.getElementById('pageTitle').textContent = title;
  document.title = `${title} · Muse Task Rust`;
  if(!opts.skipHistory){
    syncUrl(pane, FILTER_STATUS, !!opts.replace);
  }
}

function setStatusFilter(st){
  FILTER_STATUS = (FILTER_STATUS === st ? '' : st);
  if(CURRENT_PANE !== 'tasks'){
    showPane('tasks', null, {skipHistory: true});
  }
  syncUrl('tasks', FILTER_STATUS, false);
  renderStats();
  renderTasks();
}

window.addEventListener('popstate', () => {
  const {pane, status} = resolveRouteFromUrl();
  FILTER_STATUS = status;
  showPane(pane, null, {skipHistory: true});
  renderStats();
  renderTasks();
});

async function api(url, opts={}){
  const res = await fetch(url, opts);
  if(res.status === 401){
    const next = encodeURIComponent(location.pathname + location.search);
    location.href = `/login?next=${next}`;
    throw new Error('unauthorized');
  }
  return res.json();
}

let ACCOUNTS = [];
let ACCOUNT_SUMMARY = {};

async function refreshAll(manual=false){
  try{
    STATE = await api('/api/state');
    if(STATE.public_hub_url){
      const hubInput = document.getElementById('clusterHubUrl');
      if(hubInput && !hubInput.dataset.touched) hubInput.value = STATE.public_hub_url;
    }
    renderStats(); renderTasks(); renderWorkers();
    const [chat, ev, sc, lk, acc] = await Promise.all([
      api('/api/chat/messages?limit=50'),
      api('/api/events?limit=100'),
      api('/api/schedules'),
      api('/api/locks'),
      api('/api/accounts')
    ]);
    ACCOUNTS = acc.accounts || [];
    ACCOUNT_SUMMARY = acc.summary || {};
    renderAccounts();
    renderChat(chat.messages || []);
    renderEvents(ev.events || []);
    renderSchedules(sc.schedules || []);
    renderLocks(lk.locks || []);
    document.getElementById('syncText').textContent = tr('updated_at') + new Date().toLocaleTimeString();
    if(manual) toast(LANG === 'en' ? 'Refreshed' : '已刷新最新数据');
  }catch(e){ console.error(e); }
}

function renderStats(){
  const c = (STATE.summary && STATE.summary.counts) || {};
  const items = [
    ['', tr('all'), STATE.summary.total || 0, 'd-all'],
    ['pending', tr('pending'), c.pending || 0, 'd-pending'],
    ['running', tr('running'), c.running || 0, 'd-running'],
    ['input_required', tr('input_required'), c.input_required || 0, 'd-input'],
    ['done', tr('done'), c.done || 0, 'd-done'],
    ['failed', tr('failed'), c.failed || 0, 'd-failed'],
    ['canceled', tr('canceled'), c.canceled || 0, 'd-canceled'],
  ];
  document.getElementById('stats').innerHTML = items.map(([k,label,v,dot]) =>
    `<button type="button" class="stat-pill ${FILTER_STATUS===k?'active':''}" onclick="setStatusFilter('${k}')">
      <span class="sk"><span class="dot ${dot}"></span>${label}</span>
      <span class="sv">${v}</span>
    </button>`
  ).join('');
}

function esc(s){ return String(s==null?'':s).replace(/[&<>"']/g,c=>({'&':'&amp;','<':'&lt;','>':'&gt;','"':'&quot;',"'":'&#39;'}[c])); }

function renderStatusCell(st){
  const label = esc(tr(st));
  if(st === 'failed' || st === 'input_required'){
    return `<span class="badge b-${esc(st)}">${label}</span>`;
  }
  if(st === 'running') return `<span class="st-text st-running">${label}</span>`;
  if(st === 'done') return `<span class="st-text st-done">${label}</span>`;
  return `<span class="st-text">${label}</span>`;
}

function renderTasks(){
  const q = (document.getElementById('qSearch').value || '').toLowerCase();
  const tasks = (STATE.summary.tasks || []).filter(t => {
    if(FILTER_STATUS && t.status !== FILTER_STATUS) return false;
    if(!q) return true;
    return (t.title||'').toLowerCase().includes(q) || (t.id||'').includes(q) || (t.claimed_by||'').toLowerCase().includes(q);
  });
  if(!tasks.length){
    document.getElementById('taskBody').innerHTML =
      `<tr><td colspan="6"><div class="empty"><strong>暂无匹配任务</strong>可在左侧「派发任务」创建新任务，或清空上方筛选条件。</div></td></tr>`;
    return;
  }
  document.getElementById('taskBody').innerHTML = tasks.map(t => `
    <tr>
      <td><input type="checkbox" class="tchk" value="${esc(t.id)}" aria-label="选择任务 ${esc(t.id)}"></td>
      <td>
        <a class="t-link" href="/task/${esc(t.id)}" target="_blank" rel="noopener">${esc(t.title)}</a>
        <div class="meta">${esc(t.id)}${t.external_ref ? ' · ' + esc(t.external_ref) : ''}</div>
      </td>
      <td>${renderStatusCell(t.status)}</td>
      <td class="nowrap">${esc(t.claimed_by || t.assigned_worker || '—')}</td>
      <td class="num">${t.priority}</td>
      <td>
        <div class="row-actions">
          ${t.status==='input_required'?`<button type="button" class="btn btn-sm btn-primary" onclick="taskAct('${esc(t.id)}','approve')">${tr('approve')}</button>`:''}
          <button type="button" class="btn btn-sm" onclick="taskAct('${esc(t.id)}','retry')">${tr('retry')}</button>
          <button type="button" class="btn btn-sm" onclick="taskAct('${esc(t.id)}','cancel')">${tr('cancel')}</button>
          <button type="button" class="btn btn-sm btn-danger-ghost" onclick="taskAct('${esc(t.id)}','delete')">${tr('del')}</button>
        </div>
      </td>
    </tr>`).join('');
}

function toggleAll(el){ document.querySelectorAll('.tchk').forEach(c=>c.checked=el.checked); }

async function taskAct(id, action){
  await api(`/api/tasks/${id}/${action}`, {method:'POST', headers:{'Content-Type':'application/json'}, body:'{}'});
  toast(`已执行 ${action}`);
  refreshAll();
}

async function batchAction(action){
  const ids = [...document.querySelectorAll('.tchk:checked')].map(c=>c.value);
  if(action !== 'cleanup_terminal' && !ids.length){ toast('请先勾选至少一条任务'); return; }
  if(!confirm(`确认执行批量操作：${action}？`)) return;
  const r = await api('/api/tasks/batch', {method:'POST', headers:{'Content-Type':'application/json'}, body:JSON.stringify({action, ids})});
  toast(`批量处理完成：${(r.done||[]).length} 条`);
  refreshAll();
}

async function createTask(){
  const body = {
    title: document.getElementById('dTitle').value.trim(),
    prompt: document.getElementById('dPrompt').value,
    context: document.getElementById('dContext').value,
    assigned_worker: document.getElementById('dWorker').value.trim(),
    required_capabilities: document.getElementById('dCaps').value.split(',').map(s=>s.trim()).filter(Boolean),
    priority: Number(document.getElementById('dPrio').value) || 0
  };
  if(!body.title){ toast('请填写任务标题'); return; }
  await api('/api/tasks', {method:'POST', headers:{'Content-Type':'application/json'}, body:JSON.stringify(body)});
  document.getElementById('dTitle').value=''; document.getElementById('dPrompt').value='';
  toast('任务已派发');
  refreshAll();
}

function renderWorkers(){
  const sel = document.getElementById('chatTo');
  const cur = sel.value;
  sel.innerHTML = `<option value="muse-main">老大 (muse-main)</option><option value="all">全体成员</option>` +
    (STATE.workers||[]).map(w=>`<option value="${esc(w.name)}">${esc(w.display_name||w.name)}</option>`).join('');
  if(cur) sel.value = cur;
  const wList = document.getElementById('workerNameList');
  if(wList){
    wList.innerHTML = (STATE.workers||[]).map(w=>`<option value="${esc(w.name)}"></option>`).join('');
  }
  const list = STATE.workers || [];
  const eAccSel = document.getElementById('eAccountId');
  if(eAccSel){
    const prev = eAccSel.value;
    eAccSel.innerHTML = `<option value="">-- 不绑定账户（使用临时 30 分钟预授权码） --</option>` +
      (ACCOUNTS || []).map(a => {
        const expTxt = !a.token_hash ? '自动生成永久令牌'
          : (!a.token_expires_at ? '永久有效'
            : (a.token_expires_at * 1000 < Date.now() ? '已过期(需换令牌)' : `至 ${new Date(a.token_expires_at*1000).toLocaleDateString()}`));
        const w = a.bound_worker || a.code_name.toLowerCase();
        return `<option value="${esc(a.id)}">${esc(a.code_name)} · ${esc(a.email)} (${esc(w)} · ${expTxt})</option>`;
      }).join('');
    if(prev) eAccSel.value = prev;
  }

  if(!list.length){
    document.getElementById('workerBody').innerHTML =
      `<tr><td colspan="8"><div class="empty"><strong>暂无已注册成员</strong>前往「一键入驻」生成命令发给新 Muse 即可上线。</div></td></tr>`;
    return;
  }
  document.getElementById('workerBody').innerHTML = list.map(w => {
    const pct = typeof w.remaining_percent === 'number' ? Math.max(0, Math.min(100, w.remaining_percent)) : null;
    const barColor = pct === null ? '#94a3b8' : pct <= 0 ? '#dc2626' : pct < 20 ? '#d97706' : '#16a34a';
    const unit = w.quota_unit ? ' ' + esc(w.quota_unit) : '';
    const detail = (w.quota_used != null && w.quota_total != null)
      ? `已用 ${w.quota_used} / 剩 ${w.quota_remaining != null ? w.quota_remaining : (w.quota_total - w.quota_used)}${unit}`
      : (pct !== null ? `剩余 ${pct.toFixed(1)}%` : '待上报');
    const resetTxt = w.resets_at ? `重置 ${new Date(w.resets_at*1000).toLocaleDateString()}` : '';
    const quotaHtml = `
      <div>
        <div style="display:flex;justify-content:space-between;font-size:11.5px;margin-bottom:4px" class="num">
          <span>${detail}</span><span class="meta">${esc(w.quota_tier||'unknown')}</span>
        </div>
        <div style="height:6px;background:var(--line);border-radius:999px;overflow:hidden">
          <div style="height:100%;width:${pct===null?0:pct}%;background:${barColor}"></div>
        </div>
        ${resetTxt ? `<div class="meta" style="margin-top:3px">${resetTxt}</div>` : ''}
      </div>`;
    const usageHtml = `<div class="num">${(w.cumulative_usage_tokens||0).toLocaleString()} tok</div>` +
      (w.cumulative_usage_cost > 0 ? `<div class="meta">$${w.cumulative_usage_cost.toFixed(4)}</div>` : '');
    const emailMeta = w.email ? ` · ${esc(w.email)}` : '';
    return `
    <tr>
      <td><b>${esc(w.display_name || w.name)}</b><div class="meta">${esc(w.name)}${emailMeta}</div></td>
      <td>${w.online ? `<span class="st-text">${tr('online')}</span>` : `<span class="badge b-failed">${tr('offline')}</span>`}</td>
      <td>${esc((w.capabilities||[]).join(', ') || '—')}</td>
      <td class="num">${w.max_concurrency}</td>
      <td class="num">${w.done} / ${w.failed}</td>
      <td>${quotaHtml}</td>
      <td>${usageHtml}</td>
      <td><button type="button" class="btn btn-sm btn-danger-ghost" onclick="delWorker('${esc(w.name)}')">${tr('remove')}</button></td>
    </tr>`;
  }).join('');
}

async function delWorker(name){
  if(!confirm(`确认移除成员 ${name} 并撤销其令牌？`)) return;
  await api('/api/workers/delete', {method:'POST', headers:{'Content-Type':'application/json'}, body:JSON.stringify({worker:name})});
  toast(`已移除 ${name}`);
  refreshAll();
}

function fmtNum(n){
  const v = Number(n) || 0;
  if(v >= 1_000_000_000) return (v / 1_000_000_000).toFixed(2) + 'B';
  if(v >= 1_000_000) return (v / 1_000_000).toFixed(2) + 'M';
  if(v >= 10_000) return (v / 1_000).toFixed(1) + 'K';
  return v.toLocaleString();
}

function renderAccStatus(st){
  if(st === 'exhausted' || st === 'suspended'){
    const label = st === 'exhausted' ? '已耗尽' : '已停用';
    return `<span class="badge b-failed">${label}</span>`;
  }
  if(st === 'low_balance') return `<span class="badge b-input_required">低余额</span>`;
  return `<span class="st-text st-done">正常</span>`;
}

function renderAccounts(){
  const statsEl = document.getElementById('accStats');
  if(statsEl){
    const s = ACCOUNT_SUMMARY || {};
    statsEl.innerHTML = [
      ['账户总数', s.total || 0, 'd-all'],
      ['正常可用', s.active || 0, 'd-done'],
      ['低余额 / 耗尽', `${s.low_balance || 0} / ${s.exhausted || 0}`, 'd-pending'],
      ['余额汇总', Number(s.total_balance || 0).toFixed(2), 'd-running'],
    ].map(([k, v, dot]) => `
      <div class="stat-pill" style="cursor:default">
        <span class="sk"><span class="dot ${dot}"></span>${k}</span>
        <span class="sv">${v}</span>
      </div>`).join('');
  }

  const hub = getConfiguredHubUrl();
  const curlEl = document.getElementById('accApiCurl');
  if(curlEl){
    curlEl.textContent = `curl -X POST ${hub}/api/accounts/quota \\\n  -H "Authorization: Bearer <你的_WORKER_或_OWNER_TOKEN>" \\\n  -H "Content-Type: application/json" \\\n  -d '{"account_email":"<必填:真实登录邮箱>","worker":"<必填:成员名如muse-main>","account_owner":"<可选:实际归属人>","assistant_name":"<可选:实际助手名>","subscription":"<实际套餐如free/pro>","weekly_usage_percent":0,"weekly_remaining_percent":100,"extra_tokens_remaining":null,"extra_tokens_used_percent":null,"weekly_limit_reset_at":"<ISO8601重置时间或null>","reported_at":"<ISO8601当前时间>","source":"<来源如muse/claude/codex>"}'`;
  }

  const q = (document.getElementById('accSearch')?.value || '').trim().toLowerCase();
  const lvFilter = (document.getElementById('accLevelFilter')?.value || '').trim().toUpperCase();
  const stFilter = (document.getElementById('accStatusFilter')?.value || '').trim();
  const list = (ACCOUNTS || []).filter(a => {
    if(stFilter && a.status !== stFilter) return false;
    if(lvFilter && (a.level || 'L1').toUpperCase() !== lvFilter) return false;
    if(!q) return true;
    return (a.code_name||'').toLowerCase().includes(q)
      || (a.name||'').toLowerCase().includes(q)
      || (a.email||'').toLowerCase().includes(q)
      || (a.country||'').toLowerCase().includes(q)
      || (a.level||'').toLowerCase().includes(q)
      || (a.subscription||'').toLowerCase().includes(q)
      || (a.register_log||'').toLowerCase().includes(q)
      || (a.registered_at||'').toLowerCase().includes(q);
  });

  const body = document.getElementById('accountBody');
  if(!body) return;
  const eAccSel = document.getElementById('eAccountId');
  if(eAccSel){
    const prev = eAccSel.value;
    eAccSel.innerHTML = `<option value="">-- 不绑定账户（使用临时 30 分钟预授权码） --</option>` +
      (ACCOUNTS || []).map(a => {
        const expTxt = !a.token_hash ? '自动生成永久令牌'
          : (!a.token_expires_at ? '永久有效'
            : (a.token_expires_at * 1000 < Date.now() ? '已过期(需换令牌)' : `至 ${new Date(a.token_expires_at*1000).toLocaleDateString()}`));
        const w = a.bound_worker || a.code_name.toLowerCase();
        return `<option value="${esc(a.id)}">${esc(a.code_name)} · ${esc(a.email)} (${esc(w)} · ${expTxt})</option>`;
      }).join('');
    if(prev) eAccSel.value = prev;
  }

  if(!list.length){
    body.innerHTML = `<tr><td colspan="7"><div class="empty"><strong>暂无 Muse 账户记录</strong>点击右上角「批量添加账户」或「+ 新增账户」快速开户。</div></td></tr>`;
    return;
  }

  body.innerHTML = list.map(a => {
    const hasWeekly = typeof a.weekly_usage_percent === 'number' || typeof a.weekly_remaining_percent === 'number';
    const remPct = typeof a.weekly_remaining_percent === 'number'
      ? Math.max(0, Math.min(100, a.weekly_remaining_percent))
      : (typeof a.remaining_percent === 'number'
        ? Math.max(0, Math.min(100, a.remaining_percent))
        : (typeof a.weekly_usage_percent === 'number' ? Math.max(0, Math.min(100, 100 - a.weekly_usage_percent)) : (a.token_capacity > 0 ? Math.max(0, Math.min(100, (a.token_remaining / a.token_capacity) * 100)) : null)));
    const usedPct = typeof a.weekly_usage_percent === 'number'
      ? Math.max(0, Math.min(100, a.weekly_usage_percent))
      : (remPct !== null ? Math.max(0, Math.min(100, 100 - remPct)) : null);
    const pctNum = remPct === null ? 0 : remPct;
    const barColor = remPct === null ? '#94a3b8' : pctNum <= 0 ? '#dc2626' : pctNum < 20 ? '#d97706' : '#16a34a';
    const usageLine = hasWeekly
      ? `周已用 ${usedPct.toFixed(0)}% · 剩 ${pctNum.toFixed(0)}%`
      : (a.token_capacity > 0 ? `剩 ${fmtNum(a.token_remaining)} / ${fmtNum(a.token_capacity)}` : '待 Muse 回传');
    const extraLine = typeof a.extra_tokens_remaining === 'number'
      ? `额外剩余 ${fmtNum(a.extra_tokens_remaining)}${typeof a.extra_tokens_used_percent === 'number' ? ` (已用 ${a.extra_tokens_used_percent}%)` : ''}`
      : '';
    const subTag = a.subscription ? ` · ${esc(a.subscription)}` : '';
    const resetTxt = a.weekly_limit_reset_at ? `重置 ${esc(a.weekly_limit_reset_at.replace('T',' ').slice(0,16))}` : (a.balance > 0 ? `余额 ${Number(a.balance).toFixed(2)} ${esc(a.currency||'USD')}` : '');
    const ownerInfo = [a.bound_worker ? `绑定 ${a.bound_worker}` : '', a.account_owner, a.assistant_name].filter(Boolean).join(' · ');
    const syncMeta = a.reported_at
      ? `上报 ${a.reported_at.replace('T',' ').slice(0,16)}`
      : (a.last_synced_at ? `同步 ${new Date(a.last_synced_at*1000).toLocaleString()}` : '');
    return `
    <tr>
      <td>
        <b class="ev-code">${esc(a.code_name)}</b>
        <div class="meta">${esc(a.name || '—')}${subTag}</div>
      </td>
      <td>
        <div>${esc(a.email)}</div>
        <div class="meta">${esc(ownerInfo || (a.register_log ? a.register_log.slice(0,36) : '—'))}</div>
      </td>
      <td class="nowrap"><b class="num">${esc(a.level || 'L1')}</b></td>
      <td class="nowrap">
        <div>${esc(a.country || '—')}</div>
        <div class="meta num">${esc(a.registered_at || '—')}</div>
      </td>
      <td>
        <div style="display:flex;justify-content:space-between;font-size:11.5px;margin-bottom:4px" class="num">
          <span>${usageLine}</span>
          <span class="meta">${remPct === null ? '—' : pctNum.toFixed(0) + '%'}</span>
        </div>
        <div style="height:6px;background:var(--line);border-radius:999px;overflow:hidden">
          <div style="height:100%;width:${pctNum}%;background:${barColor}"></div>
        </div>
        ${extraLine ? `<div class="meta num" style="margin-top:3px;color:var(--text-2)">${extraLine}</div>` : ''}
        <div class="meta num" style="margin-top:2px">${resetTxt}${resetTxt && syncMeta ? ' · ' : ''}${esc(syncMeta)}</div>
      </td>
      <td>
        ${renderAccStatus(a.status)}
        <div class="meta" style="margin-top:4px">${!a.token_hash ? '令牌未生成' : (!a.token_expires_at ? '🔑 永久令牌' : (a.token_expires_at*1000 < Date.now() ? '⚠️ 令牌已过期' : `🔑 有效期至 ${new Date(a.token_expires_at*1000).toLocaleDateString()}`))}</div>
      </td>
      <td>
        <div class="row-actions">
          <button type="button" class="btn btn-sm" onclick="copyAccountEnrollCmd('${esc(a.id)}','${esc(a.code_name)}')">入驻命令</button>
          <button type="button" class="btn btn-sm" onclick="rotateAccountTokenPrompt('${esc(a.id)}','${esc(a.code_name)}','${esc(a.bound_worker||'')}')">换令牌</button>
          <button type="button" class="btn btn-sm" onclick="openAccForm('${esc(a.id)}')">编辑</button>
          <button type="button" class="btn btn-sm" onclick="openAccSync('${esc(a.id)}')">更新额度</button>
          <button type="button" class="btn btn-sm btn-danger-ghost" onclick="deleteAccount('${esc(a.id)}','${esc(a.code_name)}')">删除</button>
        </div>
      </td>
    </tr>`;
  }).join('');
}

function toggleAccApiDoc(){
  const el = document.getElementById('accApiDoc');
  el.style.display = el.style.display === 'none' ? 'block' : 'none';
}

async function copyAccApiCurl(){
  const txt = document.getElementById('accApiCurl')?.textContent || '';
  await copyText(txt);
}

function fillRandomName(){
  const c = (document.getElementById('accCountry')?.value || '').trim().toUpperCase();
  const pools = {
    CN: [['林','陈','张','王','李','周','吴','徐','孙','高'],['致远','语桐','明轩','嘉宁','子墨','清欢','思源','若溪','星辰','安然']],
    JP: [['Haruto','Yuto','Sota','Ren','Yui','Hina','Sakura','Mio'],['Sato','Suzuki','Takahashi','Tanaka','Watanabe','Ito']],
    EN: [['Liam','Noah','Oliver','Ethan','Lucas','Emma','Olivia','Ava','Sophia','Chloe'],['Carter','Brooks','Parker','Reed','Morgan','Bennett','Hayes','Foster','Cooper','Turner']],
  };
  const key = (c === 'CN' || c === 'TW' || c === 'HK') ? 'CN' : (c === 'JP' ? 'JP' : 'EN');
  const [f, l] = pools[key];
  const a = f[Math.floor(Math.random() * f.length)];
  const b = l[Math.floor(Math.random() * l.length)];
  document.getElementById('accName').value = key === 'CN' ? (a + b) : (a + ' ' + b);
}

function openAccBatch(){
  closeAccForm();
  closeAccSync();
  document.getElementById('accBatchBox').style.display = 'block';
  const d = document.getElementById('accBatchDate');
  if(!d.value) d.value = new Date().toISOString().slice(0, 10);
  document.getElementById('accBatchResult').textContent = '';
  document.getElementById('accBatchLines').focus();
}

function closeAccBatch(){
  document.getElementById('accBatchBox').style.display = 'none';
}

async function submitAccBatch(){
  const lines = document.getElementById('accBatchLines').value.trim();
  if(!lines){ toast('请输入至少一行账户信息'); return; }
  const payload = {
    lines,
    default_country: document.getElementById('accBatchCountry').value.trim(),
    default_registered_at: document.getElementById('accBatchDate').value.trim(),
    default_level: document.getElementById('accBatchLevel').value || 'L1',
  };
  const res = await api('/api/accounts/batch', {
    method: 'POST',
    headers: {'Content-Type':'application/json'},
    body: JSON.stringify(payload)
  });
  if(!res.ok){ toast(res.error || '批量导入失败'); return; }
  const skippedTxt = (res.skipped || []).map(s => `${s.email} (${s.reason})`).join('；');
  document.getElementById('accBatchResult').textContent =
    `导入完成：成功 ${res.created_count} 条，跳过 ${res.skipped_count} 条${skippedTxt ? ' — ' + skippedTxt : ''}`;
  toast(`成功导入 ${res.created_count} 个账户`);
  if(res.created_count > 0) document.getElementById('accBatchLines').value = '';
  refreshAll();
}

function openAccForm(id=''){
  closeAccSync();
  closeAccBatch();
  const box = document.getElementById('accFormBox');
  box.style.display = 'block';
  const acc = id ? ACCOUNTS.find(a => a.id === id) : null;
  document.getElementById('accEditId').value = acc ? acc.id : '';
  document.getElementById('accFormTitle').textContent = acc ? `编辑 Muse 账户 · ${acc.code_name}` : '新增 Muse 账户';
  document.getElementById('accCodeName').value = acc ? acc.code_name : '';
  document.getElementById('accName').value = acc ? (acc.name || '') : '';
  document.getElementById('accEmail').value = acc ? acc.email : '';
  document.getElementById('accCountry').value = acc ? (acc.country || '') : 'US';
  document.getElementById('accRegDate').value = acc ? (acc.registered_at || '') : new Date().toISOString().slice(0, 10);
  document.getElementById('accLevel').value = acc ? (acc.level || 'L1') : 'L1';
  document.getElementById('accBoundWorker').value = acc ? (acc.bound_worker || '') : '';
  document.getElementById('accBalance').value = acc ? (acc.balance || 0) : 0;
  document.getElementById('accSubscription').value = acc ? (acc.subscription || '') : '';
  document.getElementById('accStatus').value = acc ? (acc.status || 'active') : 'active';
  document.getElementById('accRegLog').value = acc ? (acc.register_log || '') : '';
  document.getElementById('accEmail').focus();
}

function closeAccForm(){
  document.getElementById('accFormBox').style.display = 'none';
  document.getElementById('accEditId').value = '';
}

async function saveAccount(){
  const id = document.getElementById('accEditId').value.trim();
  const payload = {
    code_name: document.getElementById('accCodeName').value.trim(),
    name: document.getElementById('accName').value.trim(),
    email: document.getElementById('accEmail').value.trim(),
    country: document.getElementById('accCountry').value.trim(),
    registered_at: document.getElementById('accRegDate').value.trim(),
    level: document.getElementById('accLevel').value || 'L1',
    bound_worker: document.getElementById('accBoundWorker').value.trim(),
    register_log: document.getElementById('accRegLog').value,
    balance: Number(document.getElementById('accBalance').value) || 0,
    subscription: document.getElementById('accSubscription').value.trim(),
    status: document.getElementById('accStatus').value || 'active',
  };
  if(!payload.email || !payload.email.includes('@')){ toast('请填写有效邮箱'); return; }
  if(id && !payload.code_name){ delete payload.code_name; }
  if(id && !payload.name){ delete payload.name; }

  const url = id ? `/api/accounts/${encodeURIComponent(id)}` : '/api/accounts';
  const method = id ? 'PUT' : 'POST';
  const res = await api(url, {
    method,
    headers: {'Content-Type':'application/json'},
    body: JSON.stringify(payload)
  });
  if(!res.ok){ toast(res.error || '保存失败'); return; }
  toast(id ? '账户已更新' : `账户已创建 (${res.account.code_name})`);
  closeAccForm();
  refreshAll();
}

function openAccSync(id){
  closeAccForm();
  closeAccBatch();
  const acc = ACCOUNTS.find(a => a.id === id);
  if(!acc) return;
  document.getElementById('accSyncBox').style.display = 'block';
  document.getElementById('accSyncId').value = acc.id;
  document.getElementById('accSyncTitle').textContent = `快速更新额度 · ${acc.code_name} (${acc.email})`;
  document.getElementById('accSyncUsagePct').value = typeof acc.weekly_usage_percent === 'number' ? acc.weekly_usage_percent : '';
  document.getElementById('accSyncSub').value = acc.subscription || 'free';
  document.getElementById('accSyncBal').value = acc.balance || 0;
}

function closeAccSync(){
  document.getElementById('accSyncBox').style.display = 'none';
  document.getElementById('accSyncId').value = '';
}

async function submitAccSync(){
  const id = document.getElementById('accSyncId').value.trim();
  if(!id) return;
  const pctRaw = document.getElementById('accSyncUsagePct').value.trim();
  const payload = {
    subscription: document.getElementById('accSyncSub').value.trim(),
    balance: Number(document.getElementById('accSyncBal').value) || 0,
  };
  if(pctRaw !== '') payload.weekly_usage_percent = Number(pctRaw);
  const res = await api(`/api/accounts/${encodeURIComponent(id)}/quota`, {
    method: 'POST',
    headers: {'Content-Type':'application/json'},
    body: JSON.stringify(payload)
  });
  if(!res.ok){ toast(res.error || '额度更新失败'); return; }
  toast('账户额度已更新');
  closeAccSync();
  refreshAll();
}

async function deleteAccount(id, codeName){
  if(!confirm(`确认删除 Muse 账户「${codeName}」？此操作不可撤销。`)) return;
  const res = await api(`/api/accounts/${encodeURIComponent(id)}`, {method:'DELETE'});
  if(!res.ok){ toast(res.error || '删除失败'); return; }
  toast(`已删除账户 ${codeName}`);
  refreshAll();
}

let chatPendingFiles = [];
let chatLastCount = 0;

function onChatFilesSelected(fileList){
  for(const f of Array.from(fileList || [])){
    if(chatPendingFiles.length >= 20) break;
    chatPendingFiles.push(f);
  }
  renderChatPendingFiles();
}

function onChatPaste(e){
  const items = e.clipboardData && e.clipboardData.items ? Array.from(e.clipboardData.items) : [];
  const files = items.filter(it => it.kind === 'file').map(it => it.getAsFile()).filter(Boolean);
  if(files.length){
    onChatFilesSelected(files);
  }
}

function removeChatPendingFile(idx){
  chatPendingFiles.splice(idx, 1);
  renderChatPendingFiles();
}

function renderChatPendingFiles(){
  const el = document.getElementById('chatPendingFiles');
  if(!el) return;
  if(!chatPendingFiles.length){
    el.style.display = 'none';
    el.innerHTML = '';
    return;
  }
  el.style.display = 'flex';
  el.innerHTML = chatPendingFiles.map((f, i) =>
    `<span class="badge">${esc(f.name)} <a href="javascript:void(0)" onclick="removeChatPendingFile(${i})" style="margin-left:4px">×</a></span>`
  ).join('');
}

function renderChat(msgs){
  const box = document.getElementById('chatBox');
  if(!msgs.length){
    box.innerHTML = `<div class="empty"><strong>暂无群聊记录</strong>选择下方接收人即可向成员发送指令。</div>`;
    return;
  }
  const nearBottom = (box.scrollHeight - box.scrollTop - box.clientHeight) < 80 || chatLastCount === 0;
  chatLastCount = msgs.length;
  box.innerHTML = msgs.map(m => {
    const sender = m.from || m.sender || '';
    const fromDisp = m.from_display || sender;
    const toDisp = m.to_display || m.to || '';
    const text = m.text != null ? m.text : (m.body || '');
    const filesHtml = (m.files || []).map(f => {
      const ct = f.content_type || '';
      if(ct.startsWith('image/')){
        return `<div style="margin-top:6px"><a href="${esc(f.url)}" target="_blank"><img src="${esc(f.url)}" alt="${esc(f.name)}" style="max-width:240px;max-height:180px;border-radius:8px;border:1px solid var(--border)"></a></div>`;
      }
      return `<div style="margin-top:4px"><a href="${esc(f.url)}" target="_blank">📎 ${esc(f.name)} (${Math.round((f.size||0)/1024)} KB)</a></div>`;
    }).join('');
    return `
    <div class="bubble ${sender==='owner'?'owner':''}">
      <div class="meta">${esc(fromDisp)} → ${esc(toDisp)} · ${new Date(m.ts*1000).toLocaleTimeString()}</div>
      <div class="bubble-body">${esc(text)}${filesHtml}</div>
    </div>`;
  }).join('');
  if(nearBottom) box.scrollTop = box.scrollHeight;
}

async function sendChat(){
  const text = document.getElementById('chatInput').value.trim();
  const to = document.getElementById('chatTo').value;
  const st = document.getElementById('chatStatus');
  if(!text && !chatPendingFiles.length) return;
  try{
    const file_ids = [];
    for(const f of chatPendingFiles){
      if(st) st.textContent = '上传附件中：' + f.name;
      const up = await fetch('/api/files?name=' + encodeURIComponent(f.name) + '&to=' + encodeURIComponent(to), {
        method:'POST',
        headers:{'Content-Type': f.type || 'application/octet-stream'},
        body: f
      });
      const uj = await up.json().catch(()=>({}));
      if(!up.ok) throw new Error(uj.error || ('上传失败 ' + up.status));
      file_ids.push((uj.file && uj.file.id) || uj.id);
    }
    const res = await api('/api/chat', {
      method:'POST',
      headers:{'Content-Type':'application/json'},
      body:JSON.stringify({to, text, body: text, file_ids})
    });
    document.getElementById('chatInput').value = '';
    chatPendingFiles = [];
    const cf = document.getElementById('chatFile');
    if(cf) cf.value = '';
    renderChatPendingFiles();
    const wakeCount = (res.wake_tasks || []).length;
    const msg = wakeCount > 0 ? `已发送，已创建/刷新 ${wakeCount} 条唤醒任务` : '已发送（目标未注册或无需唤醒）';
    if(st) st.textContent = msg;
    toast(msg);
    refreshAll();
  }catch(e){
    if(st) st.textContent = '发送失败：' + e.message;
    toast('发送失败：' + e.message);
  }
}

function getConfiguredHubUrl(){
  const v = (document.getElementById('clusterHubUrl')?.value || '').trim().replace(/\/+$/, '');
  return v || STATE.public_hub_url || window.location.origin;
}

let LAST_SINGLE_ENROLL = null;

function onEnrollAccountChange(){
  const id = document.getElementById('eAccountId')?.value || '';
  if(!id) return;
  const a = (ACCOUNTS || []).find(x => x.id === id);
  if(!a) return;
  document.getElementById('eWorker').value = a.bound_worker || a.code_name.toLowerCase();
  if(a.capabilities && a.capabilities.length) document.getElementById('eCaps').value = a.capabilities.join(',');
  if(a.max_concurrency) document.getElementById('eMc').value = a.max_concurrency;
}

async function rotateAccountTokenPrompt(id, codeName, curWorker){
  const raw = prompt(`为账户「${codeName}」更换绑定令牌（旧令牌将立即失效）。\n请输入有效期天数（留空或填 0 表示永久有效）：`, '0');
  if(raw === null) return;
  const days = Number(raw.trim());
  const payload = { ttl_days: (!raw.trim() || isNaN(days) || days <= 0) ? null : days };
  if(curWorker) payload.bound_worker = curWorker;
  const res = await api(`/api/accounts/${encodeURIComponent(id)}/token`, {
    method:'POST', headers:{'Content-Type':'application/json'},
    body:JSON.stringify(payload)
  });
  if(!res.ok){ toast(res.error || '更换令牌失败'); return; }
  const modeTxt = res.permanent ? '永久有效' : `${days} 天有效`;
  toast(`已为 ${codeName} 更换令牌（${modeTxt}），旧令牌已失效`);
  refreshAll();
}

async function copyAccountEnrollCmd(id, codeName){
  const res = await api(`/api/accounts/${encodeURIComponent(id)}/enroll`);
  if(!res.ok){ toast(res.error || '获取入驻命令失败'); return; }
  const txt = `# [${codeName}] 使用账户绑定长期令牌入驻（${res.permanent ? '永久有效' : '限时有效'}）：\n${res.rust_command}\n\n# 启动常驻轮询：\n${res.poll_command}`;
  await copyText(txt);
  toast(`已复制 ${codeName} 的长期令牌入驻命令`);
}

async function genPreauth(){
  const accId = document.getElementById('eAccountId')?.value || '';
  const worker = document.getElementById('eWorker').value.trim();
  const caps = document.getElementById('eCaps').value.split(',').map(s=>s.trim()).filter(Boolean);
  const mc = Number(document.getElementById('eMc').value) || 10;
  const hub = getConfiguredHubUrl();
  const capsArg = caps.length ? ` --caps ${caps.join(',')}` : '';

  if(accId){
    const res = await api(`/api/accounts/${encodeURIComponent(accId)}/enroll`);
    if(!res.ok){ toast(res.error || '读取账户令牌失败'); return; }
    const effWorker = worker || res.worker;
    const binName = res.binary_name || 'muse-cli-linux-x86_64';
    const shaLine = res.binary_sha256 ? ` && echo "${res.binary_sha256}  $HOME/.local/bin/muse-cli" | sha256sum -c -` : '';
    const installCmd = `mkdir -p ~/.local/bin && curl -fsSL ${hub}/downloads/${binName} -o ~/.local/bin/muse-cli${shaLine} && chmod +x ~/.local/bin/muse-cli && ~/.local/bin/muse-cli switch --hub ${hub} --worker ${effWorker} --token ${res.token}`;
    const pollCmd = `nohup ~/.local/bin/muse-cli poll --hub ${hub} --worker ${effWorker}${capsArg} >/tmp/muse-poll-${effWorker}.log 2>&1 </dev/null &`;
    LAST_SINGLE_ENROLL = {
      worker: effWorker,
      role_label: (res.account && res.account.code_name) || effWorker,
      capabilities: caps,
      max_concurrency: mc,
      binary_sha256: res.binary_sha256,
      rust_command: installCmd,
      poll_command: pollCmd,
    };
    const ttlNote = res.permanent ? '永久有效' : `有效期至 ${new Date(res.token_expires_at*1000).toLocaleString()}`;
    document.getElementById('enrollOut').textContent =
      `# 1. 使用 Muse 账户长期令牌入驻（${ttlNote}，无 curl | sh）：\n${installCmd}\n\n# 2. 启动常驻轮询（零 LLM token，支持新版本自动更新）：\n${pollCmd}`;
    toast(`已调用账户长期令牌生成入驻命令（${ttlNote}）`);
    return;
  }

  if(!worker){ toast('请填写新成员名'); return; }
  const res = await api('/api/enroll/preauthorize', {
    method:'POST', headers:{'Content-Type':'application/json'},
    body:JSON.stringify({worker, capabilities: caps.length?caps:null, max_concurrency: mc})
  });
  const binName = res.binary_name || 'muse-cli-linux-x86_64';
  const shaLine = res.binary_sha256
    ? ` && echo "${res.binary_sha256}  $HOME/.local/bin/muse-cli" | sha256sum -c -`
    : '';
  const installCmd = res.rust_command ||
    `mkdir -p ~/.local/bin && curl -fsSL ${hub}/downloads/${binName} -o ~/.local/bin/muse-cli${shaLine} && chmod +x ~/.local/bin/muse-cli && ~/.local/bin/muse-cli switch --hub ${hub} --worker ${worker} --claim-code ${res.claim_code}`;
  const pollCmd = `nohup ~/.local/bin/muse-cli poll --hub ${hub} --worker ${worker}${capsArg} >/tmp/muse-poll-${worker}.log 2>&1 </dev/null &`;
  LAST_SINGLE_ENROLL = {
    worker,
    role_label: worker,
    capabilities: caps,
    max_concurrency: mc,
    binary_sha256: res.binary_sha256,
    rust_command: installCmd,
    poll_command: pollCmd,
  };
  document.getElementById('enrollOut').textContent =
    `# 1. 直下 muse-cli 并核对 SHA-256 后完成入驻（无 curl | sh）：\n${installCmd}\n\n# 2. 启动常驻轮询（零 LLM token，支持新版本自动更新）：\n${pollCmd}`;
  toast('已生成带 SHA-256 校验的一键入驻命令');
}

async function copySingleMusePrompt(){
  if(!LAST_SINGLE_ENROLL){ toast('请先点击「生成入驻命令」'); return; }
  await copyMusePrompt(LAST_SINGLE_ENROLL);
}

async function copyEnroll(){
  const text = document.getElementById('enrollOut').textContent || '';
  if(!text.includes('--claim-code') && !text.includes('--token')){ toast('请先生成入驻命令'); return; }
  await navigator.clipboard.writeText(text).catch(()=>{});
  toast('已复制到剪贴板');
}

function applyDispatchPreset(caps, worker){
  document.getElementById('dCaps').value = caps;
  if(!document.getElementById('dWorker').value.trim()) document.getElementById('dWorker').value = worker;
  toast('已填入对应岗位能力标签');
}

function fillSingleRole(worker, caps){
  document.getElementById('eWorker').value = worker;
  document.getElementById('eCaps').value = caps;
}

const CLUSTER_PRESETS = {
  full: [
    {enabled:true, role_label:'总调度老大', worker:'muse-main', capabilities:'orchestrator,coding,research,ops', max_concurrency:10},
    {enabled:true, role_label:'建站', worker:'muse-web', capabilities:'web,coding,deploy', max_concurrency:8},
    {enabled:true, role_label:'生图', worker:'muse-image', capabilities:'image,design,banner', max_concurrency:10},
    {enabled:true, role_label:'质检', worker:'muse-qa', capabilities:'qa,review,testing', max_concurrency:8},
    {enabled:true, role_label:'产品检查', worker:'muse-product', capabilities:'product_check,audit,research', max_concurrency:6},
    {enabled:true, role_label:'站点 SEO', worker:'muse-seo', capabilities:'seo,content,analytics', max_concurrency:8},
  ],
  lite: [
    {enabled:true, role_label:'总调度老大', worker:'muse-main', capabilities:'orchestrator,coding,research,ops', max_concurrency:10},
    {enabled:true, role_label:'建站', worker:'muse-web', capabilities:'web,coding,deploy', max_concurrency:8},
    {enabled:true, role_label:'生图', worker:'muse-image', capabilities:'image,design,banner', max_concurrency:10},
  ],
  seo: [
    {enabled:true, role_label:'质检', worker:'muse-qa', capabilities:'qa,review,testing', max_concurrency:8},
    {enabled:true, role_label:'产品检查', worker:'muse-product', capabilities:'product_check,audit,research', max_concurrency:6},
    {enabled:true, role_label:'站点 SEO', worker:'muse-seo', capabilities:'seo,content,analytics', max_concurrency:8},
  ]
};
let CLUSTER_ROWS = JSON.parse(JSON.stringify(CLUSTER_PRESETS.full));
let LAST_CLUSTER_PLAN = null;

function loadClusterPreset(key, btn){
  CLUSTER_ROWS = JSON.parse(JSON.stringify(CLUSTER_PRESETS[key] || CLUSTER_PRESETS.full));
  document.querySelectorAll('#presetFull,#presetLite,#presetSeo').forEach(b=>b.classList.remove('active'));
  if(btn) btn.classList.add('active');
  renderClusterRows();
}

function renderClusterRows(){
  const body = document.getElementById('clusterBody');
  if(!body) return;
  body.innerHTML = CLUSTER_ROWS.map((r, i) => `
    <tr>
      <td><input type="checkbox" ${r.enabled?'checked':''} onchange="CLUSTER_ROWS[${i}].enabled=this.checked" aria-label="启用 ${esc(r.role_label)}"></td>
      <td><input type="text" value="${esc(r.role_label)}" oninput="CLUSTER_ROWS[${i}].role_label=this.value" aria-label="工作类型"></td>
      <td><input type="text" value="${esc(r.worker)}" oninput="CLUSTER_ROWS[${i}].worker=this.value" aria-label="成员名"></td>
      <td><input type="text" value="${esc(r.capabilities)}" oninput="CLUSTER_ROWS[${i}].capabilities=this.value" aria-label="能力标签"></td>
      <td><input type="number" min="5" max="32" value="${r.max_concurrency}" oninput="CLUSTER_ROWS[${i}].max_concurrency=Number(this.value)||10" aria-label="并发上限"></td>
      <td><button type="button" class="btn btn-sm btn-danger-ghost" onclick="CLUSTER_ROWS.splice(${i},1);renderClusterRows()">删</button></td>
    </tr>`).join('');
}

function addClusterRow(){
  CLUSTER_ROWS.push({enabled:true, role_label:'自定义岗位', worker:`muse-${CLUSTER_ROWS.length+1}`, capabilities:'coding,research', max_concurrency:8});
  renderClusterRows();
}

async function deployCluster(){
  const selected = CLUSTER_ROWS.filter(r => r.enabled && r.worker.trim()).map(r => ({
    worker: r.worker.trim(),
    role_label: r.role_label.trim() || r.worker.trim(),
    capabilities: r.capabilities.split(',').map(s=>s.trim()).filter(Boolean),
    max_concurrency: Math.max(5, Math.min(32, Number(r.max_concurrency) || 10)),
  }));
  if(!selected.length){ toast('请至少勾选一个岗位成员'); return; }
  const hub = getConfiguredHubUrl();
  const res = await api('/api/enroll/cluster', {
    method:'POST',
    headers:{'Content-Type':'application/json'},
    body: JSON.stringify({
      preset_name: 'custom-cluster',
      hub_url: hub,
      ttl_minutes: 60,
      members: selected
    })
  });
  if(!res.ok){ toast(res.error || '部署方案生成失败'); return; }
  LAST_CLUSTER_PLAN = res;
  const out = document.getElementById('clusterResult');
  out.innerHTML = (res.members || []).map((m, idx) => `
    <div class="cluster-item">
      <div class="cluster-item-head">
        <div><b>${esc(m.role_label)}</b> · <code>${esc(m.worker)}</code> <span class="meta">能力: ${esc((m.capabilities||[]).join(', '))} · 并发: ${m.max_concurrency}</span></div>
        <div class="row">
          <button type="button" class="btn btn-sm btn-primary" onclick="copyMusePrompt(LAST_CLUSTER_PLAN.members[${idx}])">复制 Muse 提示词</button>
          <button type="button" class="btn btn-sm" onclick="copyText(LAST_CLUSTER_PLAN.members[${idx}].rust_command)">复制入驻命令</button>
          <button type="button" class="btn btn-sm" onclick="copyText(LAST_CLUSTER_PLAN.members[${idx}].poll_command)">复制轮询命令</button>
        </div>
      </div>
      <pre class="cmd">${esc(m.rust_command)}</pre>
    </div>`).join('');
  toast(`已为 ${res.count} 名成员生成集群入驻方案`);
}

async function copyMusePrompt(m){
  const hub = (LAST_CLUSTER_PLAN && LAST_CLUSTER_PLAN.hub_url) || getConfiguredHubUrl();
  const caps = (m.capabilities || []).join(',');
  const shaNote = m.binary_sha256 ? `\n- 二进制 SHA-256 校验值：${m.binary_sha256}` : '';
  const prompt = `请帮我把当前工作环境接入我自建的开源任务调度中枢（Muse Task Rust，源码仓库：https://github.com/tomaskingkog/muse-task-rust ，服务地址：${hub}）：
- 成员名：${m.worker}（岗位：${m.role_label}）
- 能力标签：${caps || '通用'}，并发上限：${m.max_concurrency}${shaNote}

请按以下步骤执行（不使用 curl | sh，先核对 SHA-256 再赋予执行权限；如需核验可先检查 ${hub}/api/version）：
1. 下载并校验 muse-cli，再用一次性领取码完成入驻（独立令牌自动写入 ~/.muse-hub/token 600 权限文件，协作规范自动同步到 ~/.muse-hub/PROTOCOL.md，勿打印令牌）：
${m.rust_command}

2. 入驻成功后，启动常驻轮询（空闲零 LLM token，后续中枢发版自动校验升级并同步最新协议文档）：
${m.poll_command}

3. 请阅读刚同步到本地的 ~/.muse-hub/PROTOCOL.md（在线地址：${hub}/api/protocol.md），并严格遵守其中规范：
   - 配置每 30–60 秒一次的本地 prescreen 预筛唤醒，确保收到群聊消息后自动回复；
   - 凡是带 task_id/claim_id 的任务（含群聊唤醒）处理完必须调 POST /api/message 回传 result 再执行本地 ACK；
   - 入驻后及额度变化时，按你自己的真实账号信息调用 POST /api/accounts/quota 上报额度（禁止照抄示例值）；
   - 遇到高风险操作提交 input_required 等待我确认。`;
  await copyText(prompt);
  toast(`已复制「${m.role_label} (${m.worker})」低风控入驻提示词`);
}

async function copyText(str){
  await navigator.clipboard.writeText(str).catch(()=>{});
  toast('已复制到剪贴板');
}

async function copyAllClusterCmds(){
  if(!LAST_CLUSTER_PLAN || !LAST_CLUSTER_PLAN.members){ toast('请先点击「一键部署集群方案」'); return; }
  const text = LAST_CLUSTER_PLAN.members.map(m => `# [${m.role_label}] ${m.worker} (${m.capabilities_csv})\n${m.rust_command}`).join('\n\n');
  await copyText(text);
}

function exportClusterJson(){
  if(!LAST_CLUSTER_PLAN){ toast('请先点击「一键部署集群方案」'); return; }
  const blob = new Blob([JSON.stringify(LAST_CLUSTER_PLAN, null, 2)], {type:'application/json'});
  const a = document.createElement('a');
  a.href = URL.createObjectURL(blob);
  a.download = `muse-cluster-plan-${new Date().toISOString().slice(0,10)}.json`;
  a.click();
  toast('已导出集群配置方案 JSON');
}

function renderSchedules(list){
  document.getElementById('schedList').innerHTML = list.length ? list.map(s=>`
    <div class="row" style="justify-content:space-between;padding:8px 0;border-bottom:1px solid var(--line)">
      <div><b>${esc(s.title)}</b><div class="meta">每 ${s.interval_minutes} 分钟执行一次</div></div>
      <button type="button" class="btn btn-sm btn-danger-ghost" onclick="delSchedule('${esc(s.id)}')">删除</button>
    </div>`).join('') : '<div class="meta">暂无定时模板</div>';
}

async function addSchedule(){
  const title = document.getElementById('sTitle').value.trim();
  const prompt = document.getElementById('sPrompt').value.trim();
  if(!title || !prompt){ toast('请填写模板标题与执行指令'); return; }
  await api('/api/schedules', {method:'POST', headers:{'Content-Type':'application/json'}, body:JSON.stringify({
    title, prompt, interval_minutes: Number(document.getElementById('sInterval').value) || 60
  })});
  document.getElementById('sTitle').value=''; document.getElementById('sPrompt').value='';
  toast('定时模板已添加');
  refreshAll();
}

async function delSchedule(id){
  await api('/api/schedules/delete', {method:'POST', headers:{'Content-Type':'application/json'}, body:JSON.stringify({id})});
  toast('定时模板已删除');
  refreshAll();
}

function renderLocks(list){
  document.getElementById('lockList').innerHTML = list.length ? list.map(l=>
    `<div style="padding:8px 0;border-bottom:1px solid var(--line)">
      <div style="font-weight:550">${esc(l.resource)}</div>
      <div class="meta">占用者：${esc(l.worker)} · 到期 ${new Date(l.expires_at*1000).toLocaleTimeString()}</div>
    </div>`
  ).join('') : '<div class="meta">暂无活跃资源锁</div>';
}

function renderEvents(list){
  const eAccSel = document.getElementById('eAccountId');
  if(eAccSel){
    const prev = eAccSel.value;
    eAccSel.innerHTML = `<option value="">-- 不绑定账户（使用临时 30 分钟预授权码） --</option>` +
      (ACCOUNTS || []).map(a => {
        const expTxt = !a.token_hash ? '自动生成永久令牌'
          : (!a.token_expires_at ? '永久有效'
            : (a.token_expires_at * 1000 < Date.now() ? '已过期(需换令牌)' : `至 ${new Date(a.token_expires_at*1000).toLocaleDateString()}`));
        const w = a.bound_worker || a.code_name.toLowerCase();
        return `<option value="${esc(a.id)}">${esc(a.code_name)} · ${esc(a.email)} (${esc(w)} · ${expTxt})</option>`;
      }).join('');
    if(prev) eAccSel.value = prev;
  }

  if(!list.length){
    document.getElementById('eventBody').innerHTML =
      `<tr><td colspan="6"><div class="empty"><strong>暂无事件日志</strong>派发或执行任务后将在此实时记录 Trace。</div></td></tr>`;
    return;
  }
  document.getElementById('eventBody').innerHTML = [...list].reverse().map(e=>`
    <tr>
      <td class="num meta">#${e.seq}</td>
      <td class="num meta">${new Date(e.ts*1000).toLocaleTimeString()}</td>
      <td><span class="ev-code">${esc(e.event_type || e.type)}</span></td>
      <td class="num meta">${esc(e.task_id||'—')}</td>
      <td>${esc(e.worker||'—')}</td>
      <td class="meta">${esc(JSON.stringify(e.detail||{}))}</td>
    </tr>`).join('');
}

async function logout(){
  await fetch('/logout', {method:'POST'});
  location.href = '/login';
}

const initRoute = resolveRouteFromUrl();
FILTER_STATUS = initRoute.status;
renderClusterRows();
showPane(initRoute.pane, null, {replace: true});
applyLang();
refreshAll();
setInterval(()=>refreshAll(false), 5000);
</script>
</body>
</html>"#;
