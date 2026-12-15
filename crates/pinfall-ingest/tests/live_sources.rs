//! 逐源联网验收（默认忽略）：对内置源清单里的每个 RSS/GDELT 源发一次真实请求，
//! 打印 id、URL、PASS/FAIL 与 HTTP 状态，供维护者把结果同步到 `docs/sources.md`。
//!
//! ```powershell
//! cargo test -p pinfall-ingest --test live_sources -- --ignored --nocapture
//! ```
//!
//! 约定：
//! - 只请求 `fixtures/ingest/sources.example.json` 里配置的公开地址，不使用代理；
//! - `User-Agent` 取自配置（必须能表明身份），单源超时 10 秒、不重试
//!   （验收比运行期配置的 5 秒更宽松，避免把「慢但可达」误判成 FAIL）；
//! - 报告型：单个源失败不算错误（大陆网络到部分国际源本来就不通），
//!   但**全部失败**说明网络或清单整体失效，测试直接失败并列出明细。

use std::path::PathBuf;
use std::time::{Duration, Instant};

use pinfall_ingest::{IngestConfig, IngestError, Transport, UreqTransport};

/// 单源超时：与 `docs/sources.md` §7.3 的验收口径一致。
const LIVE_TIMEOUT: Duration = Duration::from_secs(10);

fn example_config() -> IngestConfig {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/ingest/sources.example.json");
    IngestConfig::load(&path).unwrap_or_else(|err| panic!("读取 {} 失败：{err}", path.display()))
}

/// 把传输错误压成一行可读结论：状态码优先，其次错误类别。
fn describe(err: &IngestError) -> String {
    match err {
        IngestError::HttpStatus { status, .. } => format!("HTTP {status}"),
        IngestError::Http { source, .. } => match &**source {
            ureq::Error::Timeout(_) => "超时（10s 内无响应）".to_owned(),
            ureq::Error::HostNotFound => "DNS 解析失败".to_owned(),
            ureq::Error::ConnectionFailed => "TCP/TLS 连接失败".to_owned(),
            ureq::Error::Io(err) => format!("IO/连接错误：{err}"),
            other => format!("HTTP 客户端错误：{other}"),
        },
        other => other.to_string(),
    }
}

#[test]
#[ignore = "联网验收：cargo test -p pinfall-ingest --test live_sources -- --ignored --nocapture"]
fn live_sources_reachability_report() {
    let config = example_config();
    let transport = UreqTransport::new(&config.user_agent, LIVE_TIMEOUT, false)
        .expect("配置里的 user_agent 必须可构造传输");

    let mut failures: Vec<String> = Vec::new();
    let mut checked = 0usize;

    eprintln!(
        "== 逐源可达性验收（UA={}，超时 {LIVE_TIMEOUT:?}，无代理）==",
        config.user_agent
    );
    for source in config.enabled_sources() {
        let id = source.id();
        let url = source.endpoint();
        let started = Instant::now();
        let (verdict, detail) = match transport.get(url) {
            Ok(body) => ("PASS", format!("HTTP 200（{} 字节）", body.len())),
            Err(err) => ("FAIL", describe(&err)),
        };
        let elapsed = started.elapsed().as_millis();
        checked += 1;
        eprintln!("{id:<18} {verdict:<4} {elapsed:>6} ms  {detail}\n  {url}");
        if verdict == "FAIL" {
            failures.push(format!("{id}（{url}）：{detail}"));
        }
    }

    eprintln!(
        "== 汇总：{checked} 个源，{} PASS，{} FAIL ==",
        checked - failures.len(),
        failures.len()
    );
    for failure in &failures {
        eprintln!("  FAIL {failure}");
    }

    assert!(checked > 0, "内置源清单没有启用的来源");
    assert!(
        failures.len() < checked,
        "全部 {checked} 个来源都不可达，先确认本机网络，再核对 docs/sources.md 的来源矩阵：{}",
        failures.join("；")
    );
}
