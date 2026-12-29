//! 本地 Spool 队列（JSONL + 唯一租约 token + 零 LLM token 预筛 `--prescreen`）。

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::Result;
use muse_core::{now_ts, sha256_hex};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpoolItem {
    pub id: String,
    pub kind: String, // "owner_wake" | "task" | "chat"
    pub priority: i32,
    pub ts: f64,
    pub payload: Value,
    #[serde(default)]
    pub lease_owner: String,
    #[serde(default)]
    pub lease_token: String,
    #[serde(default)]
    pub lease_until: f64,
    #[serde(default)]
    pub acked: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PrescreenState {
    pub last_fingerprint: String,
    pub reminder_count: u32,
    pub last_alert_ts: f64,
}

pub struct SpoolDir {
    pub dir: PathBuf,
}

impl SpoolDir {
    pub fn new(dir: impl Into<PathBuf>) -> Result<Self> {
        let dir = dir.into();
        fs::create_dir_all(&dir)?;
        Ok(Self { dir })
    }

    fn file_path(&self) -> PathBuf {
        self.dir.join("claimed.jsonl")
    }

    fn prescreen_path(&self) -> PathBuf {
        self.dir.join("prescreen-state.json")
    }

    pub fn load_all(&self) -> Vec<SpoolItem> {
        let Ok(raw) = fs::read_to_string(self.file_path()) else {
            return Vec::new();
        };
        raw.lines()
            .filter_map(|line| serde_json::from_str::<SpoolItem>(line).ok())
            .collect()
    }

    pub fn save_all(&self, items: &[SpoolItem]) -> Result<()> {
        let tmp = self.dir.join("claimed.jsonl.tmp");
        let mut f = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&tmp)?;
        for item in items {
            writeln!(f, "{}", serde_json::to_string(item)?)?;
        }
        f.sync_all()?;
        fs::rename(&tmp, self.file_path())?;
        Ok(())
    }

    /// 幂等追加 spool 记录（按 id 去重）。
    pub fn append_if_new(&self, item: SpoolItem) -> Result<bool> {
        let mut items = self.load_all();
        if items.iter().any(|x| x.id == item.id) {
            return Ok(false);
        }
        items.push(item);
        self.save_all(&items)?;
        Ok(true)
    }

    /// 按 owner_wake > task > chat 优先级认领最多 `limit` 条未 ACK 且未持有效租约的记录，分配唯一 lease_token。
    pub fn drain_lease(&self, owner: &str, lease_secs: f64, limit: usize) -> Result<Vec<SpoolItem>> {
        let now = now_ts();
        let mut items = self.load_all();
        let mut idxs: Vec<usize> = items
            .iter()
            .enumerate()
            .filter(|(_, it)| !it.acked && (it.lease_until <= now || it.lease_owner == owner))
            .map(|(i, _)| i)
            .collect();

        idxs.sort_by(|&a, &b| {
            let ia = &items[a];
            let ib = &items[b];
            kind_rank(&ia.kind)
                .cmp(&kind_rank(&ib.kind))
                .then_with(|| ib.priority.cmp(&ia.priority))
                .then_with(|| ia.ts.total_cmp(&ib.ts))
        });

        let mut leased = Vec::new();
        for idx in idxs.into_iter().take(limit) {
            let mut raw = [0u8; 12];
            rand::thread_rng().fill_bytes(&mut raw);
            let token = hex::encode(raw);
            let it = &mut items[idx];
            it.lease_owner = owner.to_string();
            it.lease_token = token;
            it.lease_until = now + lease_secs;
            leased.push(it.clone());
        }
        if !leased.is_empty() {
            self.save_all(&items)?;
        }
        Ok(leased)
    }

    /// 幂等 ACK（校验 lease_token；若已被新一代接管则静默跳过，防止旧进程误退新租约）。
    pub fn ack(&self, id: &str, lease_token: &str) -> Result<bool> {
        let mut items = self.load_all();
        let mut changed = false;
        for it in &mut items {
            if it.id == id {
                if it.acked {
                    return Ok(true);
                }
                if lease_token.is_empty() || it.lease_token == lease_token {
                    it.acked = true;
                    changed = true;
                }
            }
        }
        if changed {
            self.save_all(&items)?;
        }
        Ok(changed)
    }

    /// 零 LLM token 预筛（对齐 v0.7.97–v0.7.99）：
    /// - 全已 ACK 的条目不算 pending；
    /// - 相同指纹最多提醒 3 次（120/240/480s 指数退避），之后静默直至新内容改变指纹。
    pub fn prescreen(&self) -> Result<Value> {
        let now = now_ts();
        let pending: Vec<SpoolItem> = self.load_all().into_iter().filter(|i| !i.acked).collect();
        if pending.is_empty() {
            let _ = fs::remove_file(self.prescreen_path());
            return Ok(json!({ "action": "silent", "pending": 0 }));
        }

        let mut ids: Vec<String> = pending.iter().map(|i| i.id.clone()).collect();
        ids.sort();
        let fp = sha256_hex(&ids.join(","));

        let mut st: PrescreenState = fs::read_to_string(self.prescreen_path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();

        let owner_first = pending.iter().any(|i| i.kind == "owner_wake");

        let should_wake = if st.last_fingerprint != fp {
            st.last_fingerprint = fp.clone();
            st.reminder_count = 0;
            st.last_alert_ts = now;
            true
        } else if st.reminder_count < 3 {
            let backoff = 120.0 * (1u32 << st.reminder_count) as f64;
            if now - st.last_alert_ts >= backoff {
                st.reminder_count += 1;
                st.last_alert_ts = now;
                true
            } else {
                false
            }
        } else {
            false
        };

        fs::write(self.prescreen_path(), serde_json::to_string(&st)?)?;

        Ok(json!({
            "action": if should_wake { "wake" } else { "silent" },
            "pending": pending.len(),
            "owner_first": owner_first,
            "fingerprint": fp,
            "reminder_count": st.reminder_count,
        }))
    }
}

fn kind_rank(kind: &str) -> u8 {
    match kind {
        "owner_wake" => 0,
        "task" => 1,
        _ => 2,
    }
}

pub fn touch_progress_file(dir: &Path) {
    let p = dir.join("poll-progress.ts");
    let _ = fs::write(p, format!("{:.3}", now_ts()));
}

#[allow(dead_code)]
pub fn dedup_ids(ids: Vec<String>) -> Vec<String> {
    let mut seen = HashSet::new();
    ids.into_iter().filter(|x| seen.insert(x.clone())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spool_lease_ack_and_prescreen_dedup() {
        let td = tempfile::tempdir().unwrap();
        let spool = SpoolDir::new(td.path()).unwrap();

        spool
            .append_if_new(SpoolItem {
                id: "t-1".into(),
                kind: "task".into(),
                priority: 10,
                ts: 1.0,
                payload: json!({"title": "a"}),
                lease_owner: String::new(),
                lease_token: String::new(),
                lease_until: 0.0,
                acked: false,
            })
            .unwrap();

        // 首次 prescreen 触发 wake，紧接第二次同指纹静默（零 token）
        let p1 = spool.prescreen().unwrap();
        assert_eq!(p1["action"], "wake");
        let p2 = spool.prescreen().unwrap();
        assert_eq!(p2["action"], "silent");

        // 租约认领与 ACK
        let leased = spool.drain_lease("agent-1", 60.0, 10).unwrap();
        assert_eq!(leased.len(), 1);
        assert!(spool.ack("t-1", &leased[0].lease_token).unwrap());

        // 全部 ACK 后静默
        let p3 = spool.prescreen().unwrap();
        assert_eq!(p3["action"], "silent");
        assert_eq!(p3["pending"], 0);
    }
}
