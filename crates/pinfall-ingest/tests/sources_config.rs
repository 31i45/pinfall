//! 默认离线配置校验：来源清单的语言覆盖、公开性、身份与文档一致性。
//!
//! 全部为纯本地断言，**不发起任何外部请求**；真实网络只出现在
//! `tests/live_sources.rs`（`#[ignore]`）。
//!
//! 背景：内置源清单必须「至少 2 个中文源 + 2 个非中文源、全部是公开且无付费墙/登录的
//! HTTPS 地址、id 唯一且非占位」，并且每个源都要在 `docs/sources.md` 的来源矩阵里有一条
//! 记录（含最近可达性）。这里把这些约束变成可执行断言，避免文档与配置各说各话。

use std::collections::BTreeSet;
use std::path::PathBuf;

use pinfall_ingest::{IngestConfig, SourceConfig};
use pinfall_types::Lang;

/// 占位/不可达主机名：示例配置里出现即视为「用占位源充数」。
const PLACEHOLDER_HOSTS: [&str; 5] = [
    "example.com",
    "example.org",
    "example.net",
    "example.invalid",
    "localhost",
];

/// 付费墙/登录入口的路径或参数标记；`subscribe` 不在列表里——联合国新闻的
/// 公开 RSS 路径本身就叫 `/feed/subscribe/`，它不需要账号也不需要付费。
const PAYWALL_MARKERS: [&str; 6] = [
    "/login", "signin", "sign-in", "paywall", "premium", "register",
];

fn fixture(relative: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/ingest")
        .join(relative)
}

fn example_config() -> IngestConfig {
    let path = fixture("sources.example.json");
    IngestConfig::load(&path)
        .unwrap_or_else(|err| panic!("示例配置 {} 必须合法：{err}", path.display()))
}

#[test]
fn example_sources_cover_chinese_and_non_chinese_feeds() {
    let config = example_config();

    let mut zh = 0;
    let mut non_zh = 0;
    for source in config.enabled_sources() {
        // GDELT GKG 没有语言提示，不参与语言覆盖计数。
        let lang_hint = match source {
            SourceConfig::Rss { lang_hint, .. } => *lang_hint,
            SourceConfig::GdeltGkg { .. } => continue,
        };
        match lang_hint {
            Some(Lang::Zh) => zh += 1,
            Some(Lang::En) | Some(Lang::Fr) | Some(Lang::De) | Some(Lang::Es)
            | Some(Lang::Unknown) => {
                non_zh += 1;
            }
            None => {}
        }
    }
    assert!(
        zh >= 2,
        "内置源至少要有 2 个 lang_hint=zh 的来源，实际 {zh}"
    );
    assert!(non_zh >= 2, "内置源至少要有 2 个非中文来源，实际 {non_zh}");
}

#[test]
fn example_sources_are_public_https_with_unique_ids() {
    let config = example_config();

    assert!(
        config.user_agent.starts_with("Pinfall/"),
        "user_agent 必须能表明身份：{}",
        config.user_agent
    );
    assert!(
        config.user_agent.contains("contact:"),
        "user_agent 必须给出联系方式：{}",
        config.user_agent
    );

    let mut ids: BTreeSet<&str> = BTreeSet::new();
    for source in &config.sources {
        let id = source.id();
        let url = source.endpoint();

        assert!(ids.insert(id), "来源标识重复：{id}");
        assert!(
            !id.contains("example") && !id.contains("placeholder"),
            "来源标识不能是占位：{id}"
        );
        assert!(
            id.chars()
                .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || "._-".contains(ch)),
            "来源标识必须是小写 slug：{id}"
        );

        let parsed = url::Url::parse(url)
            .unwrap_or_else(|err| panic!("来源 {id} 的地址无法解析：{url}：{err}"));
        assert_eq!(parsed.scheme(), "https", "来源 {id} 必须是 HTTPS：{url}");
        let host = parsed
            .host_str()
            .unwrap_or_else(|| panic!("来源 {id} 缺少主机名：{url}"))
            .to_ascii_lowercase();
        assert!(
            !PLACEHOLDER_HOSTS
                .iter()
                .any(|placeholder| host == *placeholder
                    || host.ends_with(&format!(".{placeholder}"))),
            "来源 {id} 指向占位主机：{host}"
        );
        let lowered = url.to_ascii_lowercase();
        assert!(
            !PAYWALL_MARKERS
                .iter()
                .any(|marker| lowered.contains(marker)),
            "来源 {id} 像是付费墙/登录入口：{url}"
        );
    }
}

#[test]
fn example_sources_are_documented_in_source_matrix() {
    let docs_path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/sources.md");
    let docs = std::fs::read_to_string(&docs_path)
        .unwrap_or_else(|err| panic!("读取 {} 失败：{err}", docs_path.display()));

    for source in &example_config().sources {
        assert!(
            docs.contains(source.id()),
            "docs/sources.md 的来源矩阵缺少 {}",
            source.id()
        );
        assert!(
            docs.contains(source.endpoint()),
            "docs/sources.md 的来源矩阵缺少 {} 的地址 {}",
            source.id(),
            source.endpoint()
        );
    }
}

#[test]
fn app_config_is_a_fast_rss_only_subset() {
    let path = fixture("sources.app.json");
    let config = IngestConfig::load(&path)
        .unwrap_or_else(|err| panic!("{} 必须合法：{err}", path.display()));
    let example = example_config();
    let known: BTreeSet<&str> = example.sources.iter().map(|source| source.id()).collect();

    assert!(!config.sources.is_empty(), "桌面配置不能是空清单");
    assert!(!config.retry_once, "桌面默认不应重试不可达来源");
    assert_eq!(
        config.timeout_secs, 5,
        "23 个源 × 5 秒、4 路并发必须压在 45 秒采集截止内（桌面父进程另有 60 秒 kill 兜底）"
    );
    assert_eq!(config.concurrency, 4, "桌面预设 4 路并发");
    assert_eq!(config.deadline_secs, 45, "桌面预设 45 秒全局截止");
    assert_eq!(config.enabled_sources().count(), 23, "桌面默认覆盖 23 个源");
    for source in &config.sources {
        assert!(
            matches!(source, SourceConfig::Rss { .. }),
            "桌面默认只允许 RSS，避免 GDELT 全天批次拖慢启动"
        );
        assert!(
            known.contains(source.id()),
            "{} 不在内置源清单里，两份配置已经漂移",
            source.id()
        );
    }
}

/// 完整清单：23 个桌面 RSS + 22 个完整清单专用 RSS + GDELT GKG，共 46 个。
///
/// 这个集合是显式决策，不是「配置里碰巧有什么」：删源、加源都必须同时改这里与
/// `docs/sources.md` §2。三条硬约束：
/// 1. app 预设必须是 full 的子集（桌面能抓到的，完整清单一定能抓到）；
/// 2. 可达性不是存在性依据：当前环境不可达的来源留在清单里，运行期按 partial 跳过
///    并记录健康状态；
/// 3. 法语/德语/西语来源必须带正确的 `lang_hint`（M6.5 起启用），不许写 `lang_hint=en` 糊过去。
#[test]
fn source_inventory_matches_the_m6_2_decision() {
    let config = example_config();
    let ids = config
        .sources
        .iter()
        .map(|source| source.id())
        .collect::<BTreeSet<_>>();

    let expected: BTreeSet<&str> = [
        // 桌面 app 预设的 23 个 RSS（也是 full 的前 23 个）
        "bbc.world",
        "guardian.world",
        "npr.world",
        "aljazeera.all",
        "france24.world",
        "dw.world",
        "rfi.en",
        "cbc.world",
        "sbs.news",
        "unnews.all",
        "cna.asia",
        "yonhap.en",
        "thehindu.world",
        "people.world",
        "chinanews.scroll",
        "xinhua.world",
        "cgtn.world",
        "thenational.ae",
        "africanews",
        "arstechnica",
        // M6.5：Lang 扩展后启用的三个非英语源（同时进入桌面预设）
        "lemonde.world",
        "tagesschau.de",
        "elpais.world",
        // 只在完整清单里使用的 22 个 RSS
        "xinhua.zh",
        "globaltimes.world",
        "euronews.world",
        "politico.eu",
        "euobserver.world",
        "japantimes",
        "focustaiwan",
        "straitstimes",
        "scmp.world",
        "nyt.world",
        "wsj.world",
        "ft.world",
        "economist.intl",
        "mee.world",
        "theverge",
        "wired",
        "technologyreview",
        "ieee.spectrum",
        "science",
        "nature",
        "stat",
        "who.news",
        // 开放数据
        "gdelt.gkg",
    ]
    .into_iter()
    .collect();
    assert_eq!(ids, expected, "完整清单与 M6.5 冻结的 46 个源不一致");

    // 桌面预设必须是完整清单的子集。
    let app = IngestConfig::load(fixture("sources.app.json")).expect("桌面配置合法");
    for source in &app.sources {
        assert!(
            ids.contains(source.id()),
            "桌面源 {} 不在完整清单里：app 必须是 full 的子集",
            source.id()
        );
    }

    // M6.5：三个非英语源已启用，语言提示必须与来源语种一致。
    for (id, lang) in [
        ("lemonde.world", Lang::Fr),
        ("tagesschau.de", Lang::De),
        ("elpais.world", Lang::Es),
    ] {
        let source = config
            .sources
            .iter()
            .find(|source| source.id() == id)
            .unwrap_or_else(|| panic!("{id} 必须进入完整清单"));
        match source {
            SourceConfig::Rss { lang_hint, .. } => assert_eq!(
                *lang_hint,
                Some(lang),
                "{id} 的 lang_hint 必须是 {lang:?}，不许写成 en 冒充"
            ),
            other => panic!("{id} 应是 RSS 源：{other:?}"),
        }
    }
    // M6.1 的三条来源按重要性重排降级，不是网络原因。
    for demoted in ["thelocal.de", "globalnews.world", "japantoday.all"] {
        assert!(
            !ids.contains(demoted),
            "{demoted} 已在 M6.2 按重要性降级，不再进入 full"
        );
    }

    assert_eq!(config.timeout_secs, 10);
    assert!(!config.retry_once);
    assert_eq!(config.concurrency, 8);
    assert_eq!(config.deadline_secs, 600);
    assert_eq!(
        config
            .enabled_sources()
            .filter(|source| matches!(source, SourceConfig::GdeltGkg { .. }))
            .count(),
        1,
        "完整清单只保留一个 GDELT 源"
    );
}

#[test]
fn reachable_cn_config_is_a_subset_of_example_sources() {
    let path = fixture("sources.reachable-cn.json");
    let config = IngestConfig::load(&path)
        .unwrap_or_else(|err| panic!("{} 必须合法：{err}", path.display()));
    let example = example_config();
    let known: BTreeSet<&str> = example.sources.iter().map(|source| source.id()).collect();

    assert!(!config.sources.is_empty(), "可达配置不能是空清单");
    for source in &config.sources {
        assert!(source.endpoint().starts_with("https://"), "{}", source.id());
        assert!(
            known.contains(source.id()),
            "{} 不在内置源清单里，两份配置已经漂移",
            source.id()
        );
    }
}
