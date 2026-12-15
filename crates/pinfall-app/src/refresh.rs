//! 刷新调度：纯状态机，不接触 UI、线程与子进程。
//!
//! 规则（与 `docs/walkthrough.md` 的 M4.2 验收口径一致）：
//! - 启动后立即尝试一次后台刷新，之后每 60 分钟一次；
//! - 手动刷新最短间隔 30 分钟；
//! - 距上次成功超过 75 分钟视为休眠/唤醒后的补偿，下一次触发标成补偿刷新；
//! - 失败按 5 / 15 / 30 分钟退避，成功后回到 60 分钟。

use chrono::{DateTime, Duration, Utc};

/// 正常刷新周期。
pub const PERIOD: Duration = Duration::minutes(60);
/// 手动刷新的最短间隔。
pub const MANUAL_MIN_INTERVAL: Duration = Duration::minutes(30);
/// 超过该时长未成功即视为休眠/唤醒后的补偿。
pub const COMPENSATE_AFTER: Duration = Duration::minutes(75);
/// 连续失败时的退避序列（秒级不足一分钟的部分忽略）。
pub const BACKOFF: [Duration; 3] = [
    Duration::minutes(5),
    Duration::minutes(15),
    Duration::minutes(30),
];
/// 单次采集的总预算（与 `Instant::elapsed` 同单位，交给子进程轮询使用）。
///
/// 父进程预算必须**大于**采集层的 `deadline_secs`（app 预设 45 秒）：父进程 kill 是
/// 最后一道兜底，采集层截止才是正常路径。两者取同一个值时，「截止 → 构建 partial →
/// 落库」与 kill 同刻竞争，partial 快照基本落不了盘；留 15 秒窗口就是为了让
/// 45 秒截止之后仍有一次完整的构建与写库机会。
pub const BUDGET: std::time::Duration = std::time::Duration::from_secs(60);

/// 本次刷新的触发原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    /// 启动后第一次刷新（还没有成功记录）。
    Startup,
    /// 常规周期刷新。
    Periodic,
    /// 休眠/唤醒后补齐。
    Compensated,
    /// 失败后的退避重试。
    Retry,
    /// 用户手动刷新。
    Manual,
}

/// 刷新调度状态机。
#[derive(Debug, Clone)]
pub struct RefreshScheduler {
    last_success: Option<DateTime<Utc>>,
    next_due: Option<DateTime<Utc>>,
    failure_count: u32,
    last_error: Option<String>,
}

impl RefreshScheduler {
    /// 启动即有数据：首次 tick 立刻返回 [`Trigger::Startup`]。
    pub fn new(now: DateTime<Utc>) -> Self {
        Self {
            last_success: None,
            next_due: Some(now),
            failure_count: 0,
            last_error: None,
        }
    }

    /// 最近一次失败原因；成功后清空。
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// 下一次计划触发的时刻；界面据此安排唤醒，避免静默等到用户操作才刷新。
    pub fn next_due(&self) -> Option<DateTime<Utc>> {
        self.next_due
    }

    /// 到点则返回触发原因，并把下一次时间推到一个周期之后（占位，防止在途时重复触发）。
    pub fn tick(&mut self, now: DateTime<Utc>) -> Option<Trigger> {
        let due = self.next_due?;
        if now < due {
            return None;
        }
        self.next_due = Some(now + PERIOD);
        let trigger = if self.failure_count > 0 {
            Trigger::Retry
        } else {
            match self.last_success {
                None => Trigger::Startup,
                Some(last) if now - last > COMPENSATE_AFTER => Trigger::Compensated,
                Some(_) => Trigger::Periodic,
            }
        };
        Some(trigger)
    }

    /// 刷新成功：回到 60 分钟周期并清空失败状态。
    pub fn on_success(&mut self, now: DateTime<Utc>) {
        self.last_success = Some(now);
        self.next_due = Some(now + PERIOD);
        self.failure_count = 0;
        self.last_error = None;
    }

    /// 刷新失败：按 5 / 15 / 30 分钟退避并记录原因。
    pub fn on_failure(&mut self, now: DateTime<Utc>, error: impl Into<String>) {
        let index = (self.failure_count as usize).min(BACKOFF.len() - 1);
        self.next_due = Some(now + BACKOFF[index]);
        self.failure_count = self.failure_count.saturating_add(1);
        self.last_error = Some(error.into());
    }

    /// 用户取消：不改成功/失败状态，只把下一次推到正常周期。
    pub fn on_cancelled(&mut self, now: DateTime<Utc>) {
        self.next_due = Some(now + PERIOD);
    }

    /// 手动刷新；距上次成功不足 30 分钟时返回剩余等待时间。
    pub fn manual(&mut self, now: DateTime<Utc>) -> Result<Trigger, Duration> {
        if let Some(last) = self.last_success {
            let elapsed = now - last;
            if elapsed < MANUAL_MIN_INTERVAL {
                return Err(MANUAL_MIN_INTERVAL - elapsed);
            }
        }
        self.next_due = Some(now + PERIOD);
        Ok(Trigger::Manual)
    }

    /// 失败提示条上的「重试」：忽略手动间隔立即重试；没有失败记录时按手动刷新处理。
    pub fn retry(&mut self, now: DateTime<Utc>) -> Option<Trigger> {
        if self.failure_count == 0 {
            return self.manual(now).ok();
        }
        self.next_due = Some(now + PERIOD);
        Some(Trigger::Retry)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(minutes: i64) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 12, 11, 0, 0, 0)
            .single()
            .expect("时刻合法")
            + Duration::minutes(minutes)
    }

    #[test]
    fn first_tick_is_startup_then_periodic_after_success() {
        let mut scheduler = RefreshScheduler::new(at(0));
        assert_eq!(scheduler.tick(at(0)), Some(Trigger::Startup));
        // 在途期间即使继续 tick 也不能重复触发。
        assert_eq!(scheduler.tick(at(1)), None);
        scheduler.on_success(at(1));
        assert_eq!(scheduler.tick(at(59)), None);
        assert_eq!(scheduler.tick(at(61)), Some(Trigger::Periodic));
    }

    #[test]
    fn long_gap_is_classified_as_compensation() {
        let mut scheduler = RefreshScheduler::new(at(0));
        assert_eq!(scheduler.tick(at(0)), Some(Trigger::Startup));
        scheduler.on_success(at(0));
        // 机器睡了 200 分钟：下一次触发必须是补偿刷新。
        assert_eq!(scheduler.tick(at(200)), Some(Trigger::Compensated));
    }

    #[test]
    fn failures_back_off_five_then_fifteen_then_thirty_minutes() {
        let mut scheduler = RefreshScheduler::new(at(0));
        assert_eq!(scheduler.tick(at(0)), Some(Trigger::Startup));

        scheduler.on_failure(at(0), "网络不可达");
        assert_eq!(scheduler.failure_count, 1);
        assert_eq!(scheduler.last_error(), Some("网络不可达"));
        assert_eq!(scheduler.next_due, Some(at(5)));
        assert_eq!(scheduler.tick(at(4)), None);
        assert_eq!(scheduler.tick(at(5)), Some(Trigger::Retry));

        scheduler.on_failure(at(5), "仍然不可达");
        assert_eq!(scheduler.next_due, Some(at(20)), "第二次退避 15 分钟");
        assert_eq!(scheduler.tick(at(20)), Some(Trigger::Retry));

        scheduler.on_failure(at(20), "第三次失败");
        assert_eq!(scheduler.next_due, Some(at(50)), "第三次退避 30 分钟");
        assert_eq!(scheduler.tick(at(50)), Some(Trigger::Retry));

        // 继续失败仍按 30 分钟退避，不无限增长。
        scheduler.on_failure(at(50), "第四次失败");
        assert_eq!(scheduler.next_due, Some(at(80)));
    }

    #[test]
    fn success_resets_backoff_and_error() {
        let mut scheduler = RefreshScheduler::new(at(0));
        let _ = scheduler.tick(at(0));
        scheduler.on_failure(at(0), "失败");
        let _ = scheduler.tick(at(5));
        scheduler.on_success(at(6));
        assert_eq!(scheduler.failure_count, 0);
        assert_eq!(scheduler.last_error(), None);
        assert_eq!(scheduler.last_success, Some(at(6)));
        assert_eq!(scheduler.next_due, Some(at(66)));
        assert_eq!(scheduler.tick(at(66)), Some(Trigger::Periodic));
    }

    #[test]
    fn manual_refresh_respects_the_thirty_minute_floor() {
        let mut scheduler = RefreshScheduler::new(at(0));
        let _ = scheduler.tick(at(0));
        scheduler.on_success(at(0));

        let remaining = scheduler.manual(at(10)).expect_err("10 分钟内必须拒绝");
        assert_eq!(remaining, Duration::minutes(20));

        assert_eq!(scheduler.manual(at(30)), Ok(Trigger::Manual));
        // 手动刷新后下一次周期同样推到 60 分钟后。
        assert_eq!(scheduler.next_due, Some(at(90)));
    }

    #[test]
    fn manual_before_any_success_is_allowed() {
        let mut scheduler = RefreshScheduler::new(at(0));
        assert_eq!(scheduler.manual(at(0)), Ok(Trigger::Manual));
    }

    #[test]
    fn retry_ignores_the_manual_floor_only_after_a_failure() {
        let mut scheduler = RefreshScheduler::new(at(0));
        let _ = scheduler.tick(at(0));
        scheduler.on_success(at(0));
        // 没有失败记录时按手动刷新处理，30 分钟内拒绝。
        assert_eq!(scheduler.retry(at(5)), None);

        scheduler.on_failure(at(5), "失败");
        assert_eq!(scheduler.retry(at(6)), Some(Trigger::Retry));
    }

    #[test]
    fn cancel_keeps_history_and_rearms_the_period() {
        let mut scheduler = RefreshScheduler::new(at(0));
        let _ = scheduler.tick(at(0));
        scheduler.on_success(at(0));
        let _ = scheduler.tick(at(60));
        scheduler.on_cancelled(at(61));
        assert_eq!(scheduler.last_success, Some(at(0)), "取消不算成功");
        assert_eq!(scheduler.failure_count, 0, "取消不算失败");
        assert_eq!(scheduler.next_due, Some(at(121)));
    }

    #[test]
    fn budget_leaves_a_window_after_the_collect_deadline() {
        // 采集层 app 预设的 `deadline_secs` 是 45 秒；父进程必须更晚一档，
        // 否则「截止 → partial 构建 → 落库」和 kill 同刻竞争。
        const COLLECT_DEADLINE_SECS: u64 = 45;
        assert_eq!(BUDGET, std::time::Duration::from_secs(60));
        assert_eq!(
            BUDGET.as_secs() - COLLECT_DEADLINE_SECS,
            15,
            "截止后必须留出 ≥10 秒的构建与落库窗口"
        );
    }

    #[test]
    fn period_and_floor_are_unchanged() {
        assert_eq!(PERIOD, Duration::minutes(60));
        assert_eq!(MANUAL_MIN_INTERVAL, Duration::minutes(30));
        assert_eq!(COMPENSATE_AFTER, Duration::minutes(75));
    }
}
