//! 令牌桶限速：每域名 QPS + 全局 QPS。
//!
//! 采集层全程同步、单线程拉取，所以这里不引入线程池或信号量，只做「下一次请求
//! 最早何时可以发出」的纯计算：状态更新不依赖真实时钟，`now` 由调用方注入，
//! 因此单元测试可以用伪造时刻精确验证桶的数学行为。

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use crate::error::{IngestError, Result};

/// 单个桶：容量固定为 1，即允许一次突发，之后按速率匀速放行。
#[derive(Debug)]
struct Bucket {
    tokens: f64,
    rate: f64,
    last: Instant,
}

impl Bucket {
    fn new(rate: f64, now: Instant) -> Self {
        Self {
            tokens: 1.0,
            rate,
            last: now,
        }
    }

    fn acquire(&mut self, now: Instant) -> Duration {
        let elapsed = now.saturating_duration_since(self.last).as_secs_f64();
        self.tokens = (self.tokens + elapsed * self.rate).min(1.0);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            self.last = now;
            return Duration::ZERO;
        }
        let wait = Duration::from_secs_f64((1.0 - self.tokens) / self.rate);
        self.tokens = 0.0;
        self.last = now + wait;
        wait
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

    /// 登记一次请求：返回调用方必须等待的时长（可能为 0）。
    pub fn acquire(&mut self, host: &str, now: Instant) -> Duration {
        let rate = self.per_domain_qps;
        let domain_wait = self
            .domains
            .entry(host.to_owned())
            .or_insert_with(|| Bucket::new(rate, now))
            .acquire(now);
        let global_wait = self.global.acquire(now);
        domain_wait.max(global_wait)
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

    #[test]
    fn first_request_is_immediate_then_throttled() {
        let now = base();
        let mut limiter = RateLimiter::new(1.0, 100.0, now).expect("合法速率");
        assert_eq!(limiter.acquire("a.example", now), Duration::ZERO);
        let wait = limiter.acquire("a.example", now);
        assert!((wait.as_secs_f64() - 1.0).abs() < 1e-6, "{wait:?}");
    }

    #[test]
    fn domain_budget_is_independent_of_other_domains() {
        let now = base();
        let mut limiter = RateLimiter::new(1.0, 100.0, now).expect("合法速率");
        assert_eq!(limiter.acquire("a.example", now), Duration::ZERO);
        // 同域名要等满 1 秒，换域名只受全局桶约束（10ms）。
        assert!(limiter.acquire("a.example", now) >= Duration::from_millis(900));
        let other = limiter.acquire("b.example", now);
        assert!(other <= Duration::from_millis(20), "{other:?}");
    }

    #[test]
    fn global_budget_caps_total_rate() {
        let now = base();
        let mut limiter = RateLimiter::new(100.0, 1.0, now).expect("合法速率");
        assert_eq!(limiter.acquire("a.example", now), Duration::ZERO);
        let wait = limiter.acquire("b.example", now);
        assert!((wait.as_secs_f64() - 1.0).abs() < 1e-6, "{wait:?}");
    }

    #[test]
    fn tokens_refill_over_time() {
        let now = base();
        let mut limiter = RateLimiter::new(2.0, 2.0, now).expect("合法速率");
        assert_eq!(limiter.acquire("a.example", now), Duration::ZERO);
        assert!(limiter.acquire("a.example", now) > Duration::ZERO);
        let later = now + Duration::from_secs(1);
        assert_eq!(limiter.acquire("a.example", later), Duration::ZERO);
    }

    #[test]
    fn rejects_invalid_rates() {
        let now = base();
        assert!(RateLimiter::new(0.0, 1.0, now).is_err());
        assert!(RateLimiter::new(1.0, -1.0, now).is_err());
        assert!(RateLimiter::new(f64::NAN, 1.0, now).is_err());
    }
}
