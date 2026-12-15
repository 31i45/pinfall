//! 令牌桶限速：每域名 QPS + 全局 QPS。
//!
//! 采集层可以有界并发（见 `IngestConfig::concurrency`），因此这里不再做「单线程
//! 顺序拉取」的假设：桶只保存**下一次可以发出请求的时刻**，取号就是把该时刻向后
//! 推一个间隔，并返回到点时刻。调用方拿到号后必须在**锁外**等待，否则并发线程会
//! 被彼此的 sleep 串行化，等于没有并发。
//!
//! 状态更新不依赖真实时钟，`now` 由调用方注入，因此单元测试可以用伪造时刻精确
//! 验证桶的数学行为；号是单调递增的，睡晚了只会更晚发出，不会与别的线程撞号。

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use crate::error::{IngestError, Result};

/// 单个桶：容量固定为 1，即允许一次突发，之后按速率匀速放行。
#[derive(Debug)]
struct Bucket {
    /// 下一次可用时刻。
    next: Instant,
    /// 两次放行之间的间隔。
    interval: Duration,
}

impl Bucket {
    fn new(rate: f64, now: Instant) -> Self {
        Self {
            next: now,
            // 极端小速率会让间隔超出 `Duration` 上限；饱和到最大值而不是 panic。
            interval: Duration::try_from_secs_f64(1.0 / rate).unwrap_or(Duration::MAX),
        }
    }

    /// 取号：返回到点时刻，并把该桶的下一次可用时刻后移一个间隔。
    fn reserve(&mut self, now: Instant) -> Instant {
        let slot = self.next.max(now);
        self.next = slot + self.interval;
        slot
    }
}

/// 每域名与全局双层令牌桶。
#[derive(Debug)]
pub struct RateLimiter {
    per_domain_qps: f64,
    global_qps: f64,
    domains: BTreeMap<String, Bucket>,
    global: Bucket,
}

impl RateLimiter {
    /// 构造限速器；两种速率都必须是有限正数。
    pub fn new(per_domain_qps: f64, global_qps: f64, now: Instant) -> Result<Self> {
        for (name, value) in [
            ("per_domain_qps", per_domain_qps),
            ("global_qps", global_qps),
        ] {
            if !value.is_finite() || value <= 0.0 {
                return Err(IngestError::Config(format!(
                    "{name} 必须是有限正数，实际为 {value}"
                )));
            }
        }
        Ok(Self {
            per_domain_qps,
            global_qps,
            domains: BTreeMap::new(),
            global: Bucket::new(global_qps, now),
        })
    }

    /// 取号：返回本次请求最早可发出的时刻（可能早于 `now` 之后的任意时长）。
    ///
    /// 只做纯计算，不做任何等待；调用方必须在释放锁之后再 `sleep` 到该时刻。
    pub fn reserve(&mut self, host: &str, now: Instant) -> Instant {
        let rate = self.per_domain_qps;
        let domain = self
            .domains
            .entry(host.to_owned())
            .or_insert_with(|| Bucket::new(rate, now))
            .reserve(now);
        let global = self.global.reserve(now);
        // 两个桶都要满足：取两者中较晚的时刻，另一个桶的号作废（等于多等一点）。
        domain.max(global)
    }

    /// 每域名速率。
    pub fn per_domain_qps(&self) -> f64 {
        self.per_domain_qps
    }

    /// 全局速率。
    pub fn global_qps(&self) -> f64 {
        self.global_qps
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Instant {
        Instant::now()
    }

    /// 把「号」折算成相对 `now` 的等待时长，便于断言。
    fn wait_of(slot: Instant, now: Instant) -> Duration {
        slot.saturating_duration_since(now)
    }

    #[test]
    fn first_request_is_immediate_then_throttled() {
        let now = base();
        let mut limiter = RateLimiter::new(1.0, 100.0, now).expect("合法速率");
        assert_eq!(
            wait_of(limiter.reserve("a.example", now), now),
            Duration::ZERO
        );
        let wait = wait_of(limiter.reserve("a.example", now), now);
        assert!((wait.as_secs_f64() - 1.0).abs() < 1e-6, "{wait:?}");
    }

    #[test]
    fn domain_budget_is_independent_of_other_domains() {
        let now = base();
        let mut limiter = RateLimiter::new(1.0, 100.0, now).expect("合法速率");
        assert_eq!(
            wait_of(limiter.reserve("a.example", now), now),
            Duration::ZERO
        );
        // 同域名要等满 1 秒，换域名只受全局桶约束（10ms）。
        assert!(wait_of(limiter.reserve("a.example", now), now) >= Duration::from_millis(900));
        let other = wait_of(limiter.reserve("b.example", now), now);
        assert!(other <= Duration::from_millis(20), "{other:?}");
    }

    #[test]
    fn global_budget_caps_total_rate() {
        let now = base();
        let mut limiter = RateLimiter::new(100.0, 1.0, now).expect("合法速率");
        assert_eq!(
            wait_of(limiter.reserve("a.example", now), now),
            Duration::ZERO
        );
        let wait = wait_of(limiter.reserve("b.example", now), now);
        assert!((wait.as_secs_f64() - 1.0).abs() < 1e-6, "{wait:?}");
    }

    #[test]
    fn tokens_refill_over_time() {
        let now = base();
        let mut limiter = RateLimiter::new(2.0, 2.0, now).expect("合法速率");
        assert_eq!(
            wait_of(limiter.reserve("a.example", now), now),
            Duration::ZERO
        );
        assert!(wait_of(limiter.reserve("a.example", now), now) > Duration::ZERO);
        let later = now + Duration::from_secs(1);
        assert_eq!(
            wait_of(limiter.reserve("a.example", later), later),
            Duration::ZERO
        );
    }

    /// 并发取号不能撞号：同一时刻的多次请求必须拿到互不重叠的时刻。
    ///
    /// 旧实现（按剩余令牌推算等待，并把 `last` 回写成 `now + wait`）在并发下会让
    /// 多个线程拿到同一个时刻，等于放大速率；取号式计划时间不可能出现这种情况。
    #[test]
    fn concurrent_reservations_never_collide() {
        let now = base();
        let mut limiter = RateLimiter::new(4.0, 1000.0, now).expect("合法速率");
        let slots: Vec<Instant> = (0..4).map(|_| limiter.reserve("a.example", now)).collect();
        for pair in slots.windows(2) {
            let gap = pair[1].saturating_duration_since(pair[0]);
            assert!(
                (gap.as_secs_f64() - 0.25).abs() < 1e-6,
                "同域名相邻请求必须间隔 250ms，实际 {gap:?}"
            );
        }
    }

    #[test]
    fn rejects_invalid_rates() {
        let now = base();
        assert!(RateLimiter::new(0.0, 1.0, now).is_err());
        assert!(RateLimiter::new(1.0, -1.0, now).is_err());
        assert!(RateLimiter::new(f64::NAN, 1.0, now).is_err());
    }
}
