//! 传输抽象：真实网络与离线回放共用同一接口，测试默认全部走回放。

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::error::{IngestError, Result};
use crate::rate_limit::RateLimiter;

/// 单次响应体上限，超出直接报错（GDELT 15 分钟 GKG 压缩包通常在 20MB 以内）。
pub const MAX_BODY_BYTES: u64 = 64 * 1024 * 1024;

/// 一次 GET 的字节流获取能力。
pub trait Transport: Send + Sync {
    /// 取回完整响应体；失败必须返回错误。
    fn get(&self, url: &str) -> Result<Vec<u8>>;
}

/// 基于 `ureq` 的同步 HTTP 传输。
pub struct UreqTransport {
    agent: ureq::Agent,
    retry_once: bool,
}

impl UreqTransport {
    /// 构造传输：`timeout` 为整体超时，`retry_once` 决定是否对瞬时失败重试一次。
    pub fn new(user_agent: &str, timeout: Duration, retry_once: bool) -> Result<Self> {
        if user_agent.trim().is_empty() {
            return Err(IngestError::Config("user_agent 不能为空".to_owned()));
        }
        if timeout.is_zero() {
            return Err(IngestError::Config("timeout 必须大于 0".to_owned()));
        }
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(timeout))
            .user_agent(user_agent)
            .max_redirects(4)
            .https_only(true)
            .build();
        Ok(Self {
            agent: config.into(),
            retry_once,
        })
    }

    fn fetch_once(&self, url: &str) -> Result<Vec<u8>> {
        let mut response = self.agent.get(url).call().map_err(|source| match source {
            ureq::Error::StatusCode(status) => IngestError::HttpStatus {
                url: url.to_owned(),
                status,
            },
            other => IngestError::Http {
                url: url.to_owned(),
                source: Box::new(other),
            },
        })?;
        let mut body = response.body_mut().with_config();
        body = body.limit(MAX_BODY_BYTES);
        body.read_to_vec().map_err(|source| IngestError::Http {
            url: url.to_owned(),
            source: Box::new(source),
        })
    }
}

impl Transport for UreqTransport {
    fn get(&self, url: &str) -> Result<Vec<u8>> {
        let attempts = if self.retry_once { 2 } else { 1 };
        let mut attempt = 0;
        loop {
            attempt += 1;
            match self.fetch_once(url) {
                Ok(bytes) => return Ok(bytes),
                Err(err) if attempt < attempts && err.is_retryable() => {
                    std::thread::sleep(IngestError::RETRY_BACKOFF);
                }
                Err(err) => return Err(err),
            }
        }
    }
}

/// 离线回放：URL → 已录制响应体。缺失路由即为硬错误，不回落到网络。
#[derive(Debug, Default)]
pub struct StaticTransport {
    routes: BTreeMap<String, Vec<u8>>,
}

impl StaticTransport {
    /// 空回放表。
    pub fn new() -> Self {
        Self::default()
    }

    /// 登记一条 URL → 响应体映射。
    pub fn insert(mut self, url: impl Into<String>, body: impl Into<Vec<u8>>) -> Self {
        self.routes.insert(url.into(), body.into());
        self
    }

    /// 从本地夹具文件登记一条映射。
    pub fn insert_file(self, url: impl Into<String>, path: impl AsRef<Path>) -> Result<Self> {
        let body = std::fs::read(path)?;
        Ok(self.insert(url, body))
    }

    /// 已登记的 URL 数量。
    pub fn len(&self) -> usize {
        self.routes.len()
    }

    /// 是否没有任何登记。
    pub fn is_empty(&self) -> bool {
        self.routes.is_empty()
    }
}

impl Transport for StaticTransport {
    fn get(&self, url: &str) -> Result<Vec<u8>> {
        self.routes
            .get(url)
            .cloned()
            .ok_or_else(|| IngestError::MissingReplay(url.to_owned()))
    }
}

/// 限速装饰器：按主机与全局限速，真实网络与回放都适用（回放几乎不触发等待）。
///
/// 采集可以有界并发，所以这里**只在锁内取号，绝不在持锁时 sleep**：否则一个线程
/// 等待时其他线程连自己的号都拿不到，并发会被重新压回串行。
pub struct ThrottledTransport {
    inner: Arc<dyn Transport>,
    limiter: Mutex<RateLimiter>,
}

impl ThrottledTransport {
    /// 包装一个传输并施加令牌桶限速。
    pub fn new(inner: Arc<dyn Transport>, limiter: RateLimiter) -> Self {
        Self {
            inner,
            limiter: Mutex::new(limiter),
        }
    }

    /// 取一个发送号：锁内只推进计划时间，立刻释放。
    fn reserve(&self, host: &str) -> Instant {
        let mut limiter = self
            .limiter
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        limiter.reserve(host, Instant::now())
    }

    /// 等到自己的号：等待期间不持锁，醒来后重新看时钟复核剩余时间。
    ///
    /// 号是单调递增的固定时刻，睡过头只会更晚发出，不会与并发的其他线程撞号；
    /// 因此这里不需要重新排队，只需要在 `sleep` 提前返回时补足剩余等待。
    fn wait_for(&self, slot: Instant) {
        loop {
            let now = Instant::now();
            let remaining = slot.saturating_duration_since(now);
            if remaining.is_zero() {
                return;
            }
            std::thread::sleep(remaining);
        }
    }

    fn host_of(url: &str) -> Result<String> {
        let parsed = url::Url::parse(url).map_err(|_| IngestError::InvalidUrl {
            raw: url.to_owned(),
            reason: "无法解析为主机 URL",
        })?;
        parsed
            .host_str()
            .map(|host| host.to_owned())
            .ok_or_else(|| IngestError::InvalidUrl {
                raw: url.to_owned(),
                reason: "缺少主机名",
            })
    }
}

impl Transport for ThrottledTransport {
    fn get(&self, url: &str) -> Result<Vec<u8>> {
        let host = Self::host_of(url)?;
        let slot = self.reserve(&host);
        self.wait_for(slot);
        self.inner.get(url)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_transport_is_strict_about_missing_routes() {
        let transport = StaticTransport::new().insert("https://a.example/rss", "<rss/>");
        assert_eq!(
            transport.get("https://a.example/rss").expect("已登记"),
            b"<rss/>".to_vec()
        );
        let err = transport
            .get("https://b.example/rss")
            .expect_err("未登记必须报错");
        assert!(matches!(err, IngestError::MissingReplay(_)), "{err}");
    }

    #[test]
    fn ureq_transport_rejects_empty_user_agent() {
        assert!(UreqTransport::new("  ", Duration::from_secs(1), false).is_err());
        assert!(UreqTransport::new("Pinfall/0.1", Duration::ZERO, false).is_err());
        assert!(UreqTransport::new("Pinfall/0.1", Duration::from_secs(5), true).is_ok());
    }

    #[test]
    fn ureq_transport_enables_https_only_for_requests_and_redirects() {
        let transport =
            UreqTransport::new("Pinfall/0.1", Duration::from_secs(5), false).expect("合法传输");
        assert!(transport.agent.config().https_only());
    }

    #[test]
    fn throttled_transport_requires_absolute_url() {
        let inner: Arc<dyn Transport> = Arc::new(StaticTransport::new());
        let throttled = ThrottledTransport::new(
            inner,
            RateLimiter::new(1000.0, 1000.0, Instant::now()).expect("合法速率"),
        );
        assert!(throttled.get("not a url").is_err());
    }

    /// 限速器不能在 sleep 时持锁：一个线程等自己的号时，别的线程必须能继续取号。
    #[test]
    fn throttled_transport_does_not_hold_the_lock_while_waiting() {
        let inner: Arc<dyn Transport> = Arc::new(
            StaticTransport::new()
                .insert("https://slow.example/a", "<rss/>")
                .insert("https://slow.example/b", "<rss/>")
                .insert("https://fast.example/a", "<rss/>"),
        );
        // 每域名 1 QPS：同域名第二次请求要等满约 1 秒；全局 100 QPS，跨域名几乎不排队。
        let throttled = Arc::new(ThrottledTransport::new(
            inner,
            RateLimiter::new(1.0, 100.0, Instant::now()).expect("合法速率"),
        ));
        let slow = Arc::clone(&throttled);
        let handle = std::thread::spawn(move || {
            slow.get("https://slow.example/a")
                .expect("首次请求立即放行");
            slow.get("https://slow.example/b")
                .expect("第二次请求等到号");
        });
        std::thread::sleep(Duration::from_millis(200));

        let started = Instant::now();
        throttled
            .get("https://fast.example/a")
            .expect("换域名只受全局桶约束");
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(400),
            "限速器在 sleep 时持锁会把并发压回串行，实际等待 {elapsed:?}"
        );
        handle.join().expect("等待线程结束");
    }
}
