//! 后台 Watchdog 协程：每 60 秒执行租约回收、僵死任务挂起、主人唤醒超时重派、
//! 离线定向任务自动改派、input_required 超时告警、终态清理以及定时派活模板触发。

use std::time::Duration;

use muse_core::{AddTaskRequest, now_ts};
use tracing::info;

use crate::state::AppState;

pub fn spawn_watchdog(state: AppState) {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(60));
        loop {
            interval.tick().await;
            let now = now_ts();
            let mut inner = state.inner.lock().await;
            let reap = inner.queue.reap_expired_leases(now);
            let stale_parked = inner.queue.park_stale_running(now);
            let (wake_requeued, wake_failed) = inner.queue.requeue_owner_wake(now);
            let redisp = inner.queue.redispatch_offline_designated(now);
            let overdue_inputs = inner.queue.alert_old_input_required(now);
            let cleaned_terminal = inner.queue.cleanup_old_terminal(500);
            let threshold: f64 = std::env::var("QUOTA_ALERT_THRESHOLD_PERCENT")
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(20.0);
            let quota_alerts = inner.queue.collect_low_quota_alerts(now, threshold);

            // 触发到点的定时派活模板
            let mut scheduled_dispatched = 0usize;
            let mut scheduled_wake_workers: Vec<String> = Vec::new();
            if let Ok(schedules) = inner.store.list_schedules().await {
                for mut rec in schedules {
                    let due = match rec.last_run_at {
                        None => true,
                        Some(last) => (now - last) >= (rec.interval_minutes as f64) * 60.0,
                    };
                    if due {
                        let slot = (now as u64) / ((rec.interval_minutes.max(1)) * 60);
                        let req = AddTaskRequest {
                            title: rec.title.clone(),
                            prompt: rec.prompt.clone(),
                            assigned_worker: rec.assigned_worker.clone(),
                            priority: rec.priority,
                            required_capabilities: rec.required_capabilities.clone(),
                            idempotency_key: format!("schedule:{}:{slot}", rec.id),
                            created_by: "schedule".into(),
                            ..Default::default()
                        };
                        if let Ok((_t, dedup)) = inner.queue.add_task(req) {
                            rec.last_run_at = Some(now);
                            let _ = inner.store.create_schedule(&rec).await;
                            if !dedup {
                                scheduled_dispatched += 1;
                                if !rec.assigned_worker.is_empty() {
                                    scheduled_wake_workers.push(rec.assigned_worker.clone());
                                }
                            }
                        }
                    }
                }
            }

            // 关键异常写入群聊系统提醒
            let mut sys_notices: Vec<String> = Vec::new();
            if !reap.parked.is_empty() {
                sys_notices.push(format!(
                    "[Watchdog] {} 个任务因心跳超时回收满 3 次已挂起待人工确认：{}",
                    reap.parked.len(),
                    reap.parked.join(", ")
                ));
            }
            if !stale_parked.is_empty() {
                sys_notices.push(format!(
                    "[Watchdog] {} 个运行超 30 分钟无心跳的任务已自动挂起：{}",
                    stale_parked.len(),
                    stale_parked.join(", ")
                ));
            }
            if !redisp.redispatched.is_empty() {
                let desc: Vec<String> = redisp
                    .redispatched
                    .iter()
                    .map(|(tid, w)| format!("{tid}(原指派 {w})"))
                    .collect();
                sys_notices.push(format!(
                    "[Watchdog] 定向成员离线超 5 分钟，已回公共池重派：{}",
                    desc.join("、")
                ));
            }
            if !wake_failed.is_empty() {
                let desc: Vec<String> = wake_failed
                    .iter()
                    .map(|(tid, w)| format!("{w}({tid})"))
                    .collect();
                sys_notices.push(format!(
                    "[Watchdog] 主人群聊唤醒重派 3 次仍未被领取，已标记失败：{}",
                    desc.join("、")
                ));
            }
            if !overdue_inputs.is_empty() {
                let desc: Vec<String> = overdue_inputs
                    .iter()
                    .map(|(tid, title)| format!("{title}({tid})"))
                    .collect();
                sys_notices.push(format!(
                    "[Watchdog] 以下任务停留在待审批(input_required)超 30 分钟，请关注：{}",
                    desc.join("、")
                ));
            }
            for notice in sys_notices {
                let _ = inner.store.post_chat("system", "all", &notice, "all").await;
            }

            let dirty = !reap.requeued.is_empty()
                || !reap.parked.is_empty()
                || !stale_parked.is_empty()
                || !wake_requeued.is_empty()
                || !wake_failed.is_empty()
                || !redisp.redispatched.is_empty()
                || !overdue_inputs.is_empty()
                || cleaned_terminal > 0
                || scheduled_dispatched > 0
                || !quota_alerts.is_empty();
            if dirty {
                let _ = inner.persist().await;
                info!(
                    requeued = reap.requeued.len(),
                    parked = reap.parked.len(),
                    stale_parked = stale_parked.len(),
                    wake_requeued = wake_requeued.len(),
                    wake_failed = wake_failed.len(),
                    redispatched = redisp.redispatched.len(),
                    overdue_inputs = overdue_inputs.len(),
                    cleaned_terminal,
                    scheduled_dispatched,
                    quota_alerts = quota_alerts.len(),
                    "watchdog sweep updated queue"
                );
            }
            drop(inner);

            // 对重派的主人唤醒与定时定向任务补发门铃
            for (_tid, worker) in wake_requeued {
                state
                    .notifier
                    .wake_worker(&worker, "owner_chat_wake_retry")
                    .await;
            }
            for worker in scheduled_wake_workers {
                state
                    .notifier
                    .wake_worker(&worker, "schedule_dispatched")
                    .await;
            }
            for alert in quota_alerts {
                let title = if alert.exhausted {
                    format!("⚠️ Muse 额度已耗尽: {}", alert.display_name)
                } else {
                    format!(
                        "⚠️ Muse 额度偏低: {} (剩余 {:.1}%)",
                        alert.display_name, alert.remaining_percent
                    )
                };
                let body = format!(
                    "worker={} remaining={:.1}% (已自动触发低额度让行策略)",
                    alert.worker, alert.remaining_percent
                );
                state.notifier.notify_event(&title, &body).await;
            }
        }
    });
}
