//! 子进程环境变量剥离（对齐 v0.8.6 procutil 安全补丁）。

use std::process::Command;

const STRIP_EXACT: &[&str] = &[
    "COORDINATOR_TOKEN",
    "COORDINATOR_OWNER_TOKEN",
    "COORDINATOR_WORKER_TOKENS",
    "OWNER_TOKEN",
    "HUB_OWNER_TOKEN",
    "MUSE_HUB_TOKEN",
    "MAIL_WAKE_SECRET",
    "BARK_KEY",
    "BARK_ENC_KEY",
    "TELEGRAM_BOT_TOKEN",
    "NOTIFY_WEBHOOK_URL",
];

const STRIP_PREFIXES: &[&str] = &["NTFY_", "MBARK_", "COORDINATOR_"];

pub fn strip_sensitive_env(cmd: &mut Command) {
    for (k, _) in std::env::vars() {
        if STRIP_EXACT.contains(&k.as_str())
            || STRIP_PREFIXES.iter().any(|p| k.starts_with(p))
        {
            cmd.env_remove(k);
        }
    }
}
