# Pinfall 采集层（S1）：来源、配置与合规说明

本文件描述 `crates/pinfall-ingest` 的实现边界、可用来源、配置格式与全部已知偏差。
采集层只做「取回 → 规范化 → 去重」，不做地理锚定（S2）、关键词（S3）与热度（S4）。

---

## 1. 边界与数据流

```text
Source（RssSource / GdeltGkgSource）
  → RawItem             原始 URL、原始标题/摘要、发布时间、语言提示、geo_hints
  → NormalizedDocument  canonical_url、DocId、NFC 标题、纯文本摘要、UTC 时间、Lang
```

- 全同步：`ureq` + `feed-rs` + `csv` + `zip`，不引入 async 运行时。
- 失败一律返回 `IngestError`；网络失败、解析失败、缺字段都不会退化成空结果或假数据。
- 测试默认离线回放；真实网络只出现在 `#[ignore]` 的手工验收测试里。

---

## 2. 来源矩阵

`fixtures/ingest/sources.example.json` 是内置的完整公开源清单（不含付费墙、不需要账号）：
**45 个 RSS + 1 个 GDELT GKG（共 46 个）**，`timeout_secs=10`、`retry_once=false`、
`concurrency=8`、`deadline_secs=600`、`per_domain_qps=0.5` / `global_qps=2.0`。
`fixtures/ingest/sources.app.json` 是桌面默认的快速子集：**23 个 RSS**，`timeout_secs=5`、
`concurrency=4`、`deadline_secs=45`、不重试、不含 GDELT。**app 必须始终是 full 的子集**
（可执行断言见 §7.2）。两个预设都开启「单源失败不中止」
（`Pipeline::with_partial_sources(true)`）：单个来源失败/超时/取消只记录状态并继续使用其余来源，
**一个都没完成**时才报错，不会产出空快照。完整 GDELT 仍通过 `--sources-preset full`
或显式 `--sources` 使用；GDELT 不进 app 启动路径。

M6.2 的排序原则（与 M6.1 一致，写进断言避免漂移）：

1. **重要性第一，可达性只描述当前环境健康状态**。BBC / Guardian / Al Jazeera 即使在当前
   环境 0/3 可达，仍然在 app 20 里；运行期由 partial 逐源跳过并记录，**不作为移除理由**。
2. **app 与 full 的顺序是「桌面优先」**：full 的前 23 个 id 与 app 完全一致，另 22 个
   RSS + GDELT 只在 `full` 中启用。
3. **M6.5 启用 3 个非英语源**：`lemonde.world`（fr）、`tagesschau.de`（de）、
   `elpais.world`（es）。`Lang` 已扩到 `Zh/En/Fr/De/Es/Unknown`，关键词层按语种选
   Snowball 词干与停用词表，来源侧 `lang_hint` 如实标注，**没有**写 `lang_hint=en` 糊过去。
   三者同时进入 app 预设（23 源），预算实测见下方的「M6.5 预算复测」。
4. **M6.1 的 3 个源按重要性降级**（不是网络原因）：`thelocal.de`、`globalnews.world`、
   `japantoday.all` 不再进入 full。
5. **这是「结构性覆盖 + 明确的不可得源」，不是「全球覆盖」**：Reuters 公开 RSS 已下线、
   AP 无公开 RSS，部分媒体在当前环境不可达；覆盖证据逐条在 §2.1/§2.2，缺口不隐藏。

下表逐源记录名称、类型、地址、语言、地区、免费/许可、feed 状态、预设归属与
**当前环境健康状态**。`PASS`/`FAIL` 的实测条件固定为：2026-12-12、中国大陆网络、
**未使用任何代理或翻墙手段**、单源超时 10 秒、UA = `Pinfall/0.2 (contact: maintainer@pinfall.tools)`；
"FAIL" 一律是直连失败，不是没测。标「未复测」的源只有 2026-12-15 的来源审计判定，
本轮 Linux 沙箱不替它们背书。

| id | 名称 | 类型 | 地址 | 语言 | 地区 | 免费/许可 | feed 状态 | 预设 | 当前环境健康状态 |
|---|---|---|---|---|---|---|---|---|---|
| `bbc.world` | BBC World | RSS 2.0 | `https://feeds.bbci.co.uk/news/world/rss.xml` | en | 英国 | BBC 公开发布的 RSS，仅个人阅读；正文版权归 BBC | 公开 RSS；2026-12-12 直连超时 | app + full | **FAIL**（2026-12-12）：10 秒内无 HTTP 状态；partial 跳过并记录 |
| `guardian.world` | The Guardian World | RSS 2.0 | `https://www.theguardian.com/world/rss` | en | 英国 | Guardian 公开 RSS；按开放条款使用 | 公开 RSS；2026-12-12 直连超时 | app + full | **FAIL**（2026-12-12）：直连超时；partial 跳过并记录 |
| `npr.world` | NPR World | RSS 2.0 | `https://feeds.npr.org/1004/rss.xml` | en | 美国 | 公开 RSS，仅取元数据 | HTTP 200，10 条 `<item>`（2026-12-12） | app + full | **PASS** |
| `aljazeera.all` | Al Jazeera 全站 | RSS 2.0 | `https://www.aljazeera.com/xml/rss/all.xml` | en | 卡塔尔 | Al Jazeera 公开 RSS；正文版权归其所有 | 公开 RSS；2026-12-12 直连超时 | app + full | **FAIL**（2026-12-12）：直连超时；partial 跳过并记录 |
| `france24.world` | France 24 English | RSS 2.0 | `https://www.france24.com/en/rss` | en | 法国 | 公开 RSS，仅取元数据 | HTTP 200，24 条 `<item>`（2026-12-12） | app + full | **PASS** |
| `dw.world` | DW World（英文） | RDF（RSS 1.0） | `https://rss.dw.com/rdf/rss-en-world` | en | 德国 | 公开 RSS，仅取元数据 | 公开 feed；2026-12-12 直连超时 | app + full | **FAIL**（2026-12-12）：直连超时；partial 跳过并记录 |
| `rfi.en` | RFI English | RSS 2.0 | `https://www.rfi.fr/en/rss` | en | 法国 | 公开 RSS，仅取元数据 | 公开 RSS；未复测 | app + full | **未复测**（审计判定可达，2026-12-15） |
| `cbc.world` | CBC World | RSS 2.0 | `https://www.cbc.ca/webfeed/rss/rss-world` | en | 加拿大 | 公开 RSS，仅取元数据 | 公开 RSS；未复测 | app + full | **未复测**（审计判定可达，2026-12-15） |
| `sbs.news` | SBS News | RSS 2.0 | `https://www.sbs.com.au/news/feed` | en | 澳大利亚 | 公开 RSS，仅取元数据 | 公开 RSS；未复测 | app + full | **未复测**（审计判定可达，2026-12-15） |
| `unnews.all` | UN News 全部 | RSS 2.0 | `https://news.un.org/feed/subscribe/en/news/all/rss.xml` | en | 国际（联合国） | 公开 RSS；路径含 `subscribe` 只是路由名，无需注册或付费 | HTTP 200，30 条 `<item>`（2026-12-12） | app + full | **PASS** |
| `cna.asia` | CNA（亚洲新闻台） | RSS 2.0 | `https://www.channelnewsasia.com/api/v1/rss-outbound-feed?_format=xml` | en | 新加坡 | 公开 RSS，仅取元数据 | 公开 feed；未复测 | app + full | **未复测**（审计判定可达，2026-12-15） |
| `yonhap.en` | 韩联社英文 | RSS 2.0 | `https://en.yna.co.kr/RSS/news.xml` | en | 韩国 | 公开 RSS，仅取元数据 | 公开 RSS；未复测 | app + full | **未复测**（审计判定可达，2026-12-15） |
| `thehindu.world` | The Hindu International | RSS 2.0 | `https://www.thehindu.com/news/international/feeder/default.rss` | en | 印度 | 公开 RSS，仅取元数据 | 公开 RSS；未复测 | app + full | **未复测**（审计判定可达，2026-12-15） |
| `people.world` | 人民网国际 | RSS 2.0 | `https://www.people.com.cn/rss/world.xml` | zh | 中国 | 公开 RSS，仅取元数据 | HTTP 200，100 条 `<item>`（`pubDate` 只到日期） | app + full | **PASS**（2026-12-12） |
| `chinanews.scroll` | 中国新闻网滚动 | RSS 2.0 | `https://www.chinanews.com.cn/rss/scroll-news.xml` | zh | 中国 | 公开 RSS，仅取元数据 | HTTP 200，30 条 `<item>`（2026-12-12） | app + full | **PASS**（2026-12-12） |
| `xinhua.world` | 新华网英文国际 | RSS 2.0 | `https://www.xinhuanet.com/english/rss/worldrss.xml` | en | 中国 | 公开 RSS，仅取元数据 | HTTP 200，20 条 `<item>`（2026-12-12） | app + full | **PASS**（2026-12-12） |
| `cgtn.world` | CGTN World | RSS 2.0 | `https://www.cgtn.com/subscribe/rss/section/world.xml` | en | 中国 | 公开 RSS，仅取元数据 | HTTP 200，50 条 `<item>`（2026-12-12） | app + full | **PASS**（2026-12-12） |
| `thenational.ae` | The National（阿联酋） | RSS 2.0 | `https://www.thenationalnews.com/arc/outboundfeeds/rss/?outputType=xml` | en | 阿联酋 | 公开 RSS，仅取元数据 | 公开 RSS；未复测 | app + full | **未复测**（审计判定可达，2026-12-15） |
| `africanews` | Africanews | RSS 2.0 | `https://www.africanews.com/feed/rss` | en | 泛非 | 公开 RSS，仅取元数据 | HTTP 200，`application/xhtml+xml` 但正文是 RSS，50 条 `<item>`（2026-12-15） | app + full | **PASS**（2026-12-15） |
| `arstechnica` | Ars Technica | RSS 2.0 | `https://feeds.arstechnica.com/arstechnica/index` | en | 美国 | 公开 RSS，仅取元数据 | 公开 RSS；未复测 | app + full | **未复测**（审计判定可达，2026-12-15） |
| `lemonde.world` | Le Monde（首页） | RSS 2.0 | `https://www.lemonde.fr/rss/une.xml` | fr | 法国 | 公开 RSS（正文付费） | **TLS 握手被对端中断**（2026-12-15，`curl: (35) unexpected eof`，无 HTTP 状态）；无真实响应，回放夹具为手工构造 | app + full | **FAIL**（2026-12-15）：TLS 握手中断，partial 跳过并记录 |
| `tagesschau.de` | tagesschau | RSS 2.0 | `https://www.tagesschau.de/index~rss2.xml` | de | 德国 | 公开 RSS，仅取元数据 | **TLS 握手被对端中断**（2026-12-15，同上）；无真实响应，回放夹具为手工构造 | app + full | **FAIL**（2026-12-15）：TLS 握手中断，partial 跳过并记录 |
| `elpais.world` | El País（portada） | RSS 2.0 | `https://feeds.elpais.com/mrss-s/pages/ep/site/elpais.com/portada` | es | 西班牙 | 公开 RSS（正文付费） | **TLS 握手被对端中断**（2026-12-15，同上）；无真实响应，回放夹具为手工构造 | app + full | **FAIL**（2026-12-15）：TLS 握手中断，partial 跳过并记录 |
| `xinhua.zh` | 新华网时政 | RSS 2.0 | `https://www.xinhuanet.com/politics/news_politics.xml` | zh | 中国 | 公开 RSS，仅取元数据 | HTTP 200，300 条 `<item>`（2026-12-12） | full | **PASS**（2026-12-12） |
| `globaltimes.world` | 环球时报英文 | RSS 2.0 | `https://www.globaltimes.cn/rss/outbrain.xml` | en | 中国 | 公开 RSS，仅取元数据 | 公开 RSS；未复测 | full | **未复测**（审计判定可达，2026-12-15） |
| `euronews.world` | Euronews World | RSS 2.0 | `https://www.euronews.com/rss?level=theme&name=news` | en | 欧洲（法国） | 公开 RSS，仅取元数据 | 公开 RSS；未复测 | full | **未复测**（审计判定可达，2026-12-15） |
| `politico.eu` | Politico Europe | RSS 2.0 | `https://www.politico.eu/feed/` | en | 欧盟 | 公开 RSS，仅取元数据 | 公开 RSS；未复测 | full | **未复测**（审计判定可达，2026-12-15） |
| `euobserver.world` | EUobserver | RSS 2.0 | `https://euobserver.com/feed/` | en | 欧盟（比利时） | 公开 RSS，仅取元数据 | HTTP 200，`application/rss+xml`，20 条 `<item>`（2026-12-15） | full | **PASS**（2026-12-15） |
| `japantimes` | The Japan Times | RSS 2.0 | `https://www.japantimes.co.jp/feed/` | en | 日本 | 公开 RSS（部分正文付费） | 公开 RSS；未复测 | full | **未复测**（审计判定可达，2026-12-15） |
| `focustaiwan` | Focus Taiwan | RSS 2.0 | `https://focustaiwan.tw/rss/` | en | 中国台湾 | 公开 RSS，仅取元数据 | 公开 RSS；未复测 | full | **未复测**（审计判定可达，2026-12-15） |
| `straitstimes` | The Straits Times World | RSS 2.0 | `https://www.straitstimes.com/news/world/rss.xml` | en | 新加坡 | 公开 RSS（部分正文付费） | 公开 RSS；未复测 | full | **未复测**（审计判定可达，2026-12-15） |
| `scmp.world` | SCMP World | RSS 2.0 | `https://www.scmp.com/rss/91/feed` | en | 中国香港 | 公开 RSS（部分正文付费） | 公开 RSS；未复测 | full | **未复测**（审计判定可达，2026-12-15） |
| `nyt.world` | NYT World | RSS 2.0 | `https://rss.nytimes.com/services/xml/rss/nyt/World.xml` | en | 美国 | 公开 RSS（正文付费） | 公开 RSS；2026-12-12 直连超时 | full | **FAIL**（2026-12-12）：直连超时；partial 跳过并记录 |
| `wsj.world` | WSJ World News | RSS 2.0 | `https://feeds.a.dj.com/rss/RSSWorldNews.xml` | en | 美国 | 公开 RSS（正文付费） | 公开 RSS；未复测 | full | **未复测**（审计判定可达，2026-12-15） |
| `ft.world` | Financial Times Home | RSS 2.0 | `https://www.ft.com/rss/home` | en | 英国 | 公开 RSS（正文付费） | 公开 RSS；未复测 | full | **未复测**（审计判定可达，2026-12-15） |
| `economist.intl` | The Economist International | RSS 2.0 | `https://www.economist.com/international/rss.xml` | en | 英国 | 公开 RSS（正文付费） | 公开 RSS；未复测 | full | **未复测**（审计判定可达，2026-12-15） |
| `mee.world` | Middle East Eye | RSS 2.0 | `https://www.middleeasteye.net/rss` | en | 中东 / 英国 | 公开 RSS，仅取元数据 | 公开 RSS；未复测 | full | **未复测**（审计判定可达，2026-12-15） |
| `theverge` | The Verge | Atom | `https://www.theverge.com/rss/index.xml` | en | 美国 | 公开 Atom，仅取元数据 | 公开 Atom；未复测 | full | **未复测**（审计判定可达，2026-12-15） |
| `wired` | WIRED | RSS 2.0 | `https://www.wired.com/feed/rss` | en | 美国 | 公开 RSS（部分正文付费） | 公开 RSS；未复测 | full | **未复测**（审计判定可达，2026-12-15） |
| `technologyreview` | MIT Technology Review | RSS 2.0 | `https://www.technologyreview.com/feed/` | en | 美国 | 公开 RSS（部分正文付费） | 公开 RSS；未复测 | full | **未复测**（审计判定可达，2026-12-15） |
| `ieee.spectrum` | IEEE Spectrum | RSS 2.0 | `https://spectrum.ieee.org/feeds/feed.rss` | en | 美国 | 公开 RSS，仅取元数据 | 公开 RSS；未复测 | full | **未复测**（审计判定可达，2026-12-15） |
| `science` | Science News | RSS 1.0（RDF） | `https://www.science.org/rss/news_current.xml` | en | 美国 | 公开 RSS（正文付费） | HTTP 200，`application/xml`，RDF 根，10 条 `<item>`（2026-12-15） | full | **PASS**（2026-12-15） |
| `nature` | Nature | RSS 1.0（RDF） | `https://www.nature.com/nature.rss` | en | 英国 | 公开 RSS（正文付费） | HTTP 200，`application/rss+xml`，RDF 根，75 条 `<item>`（2026-12-15） | full | **PASS**（2026-12-15） |
| `stat` | STAT News | RSS 2.0 | `https://www.statnews.com/feed/` | en | 美国 | 公开 RSS（部分正文付费） | 公开 RSS；未复测 | full | **未复测**（审计判定可达，2026-12-15） |
| `who.news` | WHO News | RSS 2.0 | `https://www.who.int/rss-feeds/news-english.xml` | en | 国际（WHO） | 公开 RSS，仅取元数据 | 公开 RSS；未复测 | full | **未复测**（审计判定可达，2026-12-15） |
| `gdelt.gkg` | GDELT GKG | GDELT 15 分钟批次 | `https://data.gdeltproject.org/gdeltv2/lastupdate.txt` | — | 国际 | GDELT 开放数据（可自由使用，需署名 GDELT Project） | HTTP 200（319 字节清单，2026-12-12） | full | **PASS**（2026-12-12） |

覆盖口径：内置 46 个源 = 45 个 RSS（3 个中文 + 37 个英文/国际 + 3 个法/德/西）+ 1 个开放数据源；
其中 **13 个有实测 PASS**（2026-12-12：人民网、中国新闻网、新华网英文、新华网时政、CGTN、
NPR、France 24、UN News、GDELT；2026-12-15：euobserver、science、nature、africanews），
**8 个 FAIL 但保留**（BBC、Guardian、Al Jazeera、DW、NYT 按重要性留在清单内；
Le Monde、tagesschau、El País 是本沙箱 TLS 不可达，同样按重要性保留，运行期 partial 跳过并记录），
**其余 25 个未复测**（只有来源审计记录，不代表已经联网验收）。

**源的存在性与网络可达性分开判断**：当前环境拿不到的来源照常留在清单里，运行期由
partial 逐源跳过并记录状态，**不作为移除源的理由**；反过来，可达也不是保留的理由——
`thelocal.de` / `globalnews.world` / `japantoday.all` 是按重要性降级，与网络无关（§2.2）。

**覆盖边界（来源审计结论，2026-12-15；口径：8 源最小可信 / 15 源需并发）**：

- **8 源最小可信**：8 × 5 秒超时 + 全局 4 QPS 排队，2026-12-15 在 Linux 上用 8 个
  不可路由的 TEST-NET 地址模拟「全部超时」，实测 **40.18 秒**，当时压在桌面 45 秒预算内；
- **15 源需并发**：20 个源串行最坏 100 秒，远超 45 秒；同样的方法实测 11 源全超时
  **55.20 秒**。M6.2 落地 4 路并发 + 45 秒全局截止后，app 才从 8 源扩到 20 源；
- **M6.2 的预算重算**（4 路并发、5 秒超时、20 源、全局 4 QPS）：
  20 / 4 = 5 批 × 5 秒 = 25 秒网络上限，叠加全局 4 QPS 的 4.75 秒排队，**约 30 秒**，
  留约 15 秒给锚定/关键词/热度/落库；full 是 46 源、8 路、10 秒超时、2 QPS，
  RSS 部分约 60–80 秒，GDELT 单源 4–6 分钟，由 `deadline_secs=600` 兜底；
- **M6.5 预算复测（23 源进 app 的依据）**：同样的 TEST-NET 全超时法，2026-12-15 在 Linux 上
  app 版 20 源 / 4 路 **25.93 秒**、23 源（加 Le Monde / tagesschau / El País）/ 4 路
  **30.67 秒**，增量 4.74 秒。23 源仍压在采集层 **45 秒**截止内（余 ≥14 秒给 partial 构建与落库），
  父进程 60 秒 kill 兜底不变，因此三个非英语源**同时进入 app 预设**，而不是只进 full。
- **M6.3 把父进程与采集层的两道时限错开**：父进程 `refresh::BUDGET` = **60 秒**
  （kill 兜底），采集层 `sources.app.json` 的 `deadline_secs` = **45 秒**（正常路径）。
  45 秒截止到点后仍有 ≥15 秒完成「停止未完成源 → partial 构建 → 落库」；
  两者取同一个值时 partial 快照几乎落不了盘，见 §8 第 9 条。
  这段窗口是**时间预算上的余量**，不是「45 秒一定够」的承诺：网络更慢时结果是
  父进程 60 秒 kill，本轮不写盘，界面保留上一张图并给出失败提示。
- **这不是「全球覆盖」**：内置清单只保证「列出的都能合规访问」，不保证「覆盖了主流媒体
  或每个地区」。要扩展覆盖，请按 §2.2 的候选表逐条实测后再加，并把结果回写本表。

所有条目都满足：**公开可访问、无需登录、无付费墙、不绕过任何限制**。
Pinfall 只保存元数据（标题、摘要、链接、时间），不抓正文、不再分发全文。

### 2.1 不可达源的事实与原因（如实记录）

录制夹具与历史复测的机器都位于中国大陆网络环境，**未使用任何代理或翻墙手段**：

- `feeds.bbci.co.uk`、`theguardian.com`、`aljazeera.com`、`api.gdeltproject.org`
  （GDELT DOC API）、`rss.nytimes.com`、`rss.dw.com` 均直连超时；
  BBC / Guardian / Al Jazeera 在 10 秒内**连 HTTP 状态码都拿不到**，
  因此**没有为它们录制夹具**，也没有把它们的抓取纳入离线自动测试；
- 2026-12-15 的真实采样另发现 3 个域名在 **TLS 握手阶段**被对端中断：
  `www.lemonde.fr`、`www.tagesschau.de`、`feeds.elpais.com`，`curl` 均返回
  `(35) SSL routines::unexpected eof while reading`、`http_code=000`；同日同环境
  `euobserver.com` / `www.nature.com` 可正常 200，说明不是沙箱整体断网。
  这三源因此**没有真实响应可裁剪**，回放夹具是手工构造的最小 RSS（文件头已注明）；
- 可直连的域名：`people.com.cn`、`chinanews.com.cn`、`xinhuanet.com`、
  `news.un.org`、`france24.com`、`feeds.npr.org`、`data.gdeltproject.org`；
  夹具取自其中的人民网 RSS、阮一峰 Atom 与 GDELT 官方导出。

结论与做法：

- **当前环境不可达的来源全部保留在清单里**（原则：源的重要性第一，可达性只描述当前
  环境健康状态，不构成增删依据）：BBC / Guardian / Al Jazeera 在 app + full，DW / NYT 在 full。
  运行期由 partial 逐源跳过，并把 `failed` / `timeout` / `cancelled` 记进
  `BuildOutput::source_statuses`、CLI 的 `sources=` 汇总行，以及桌面壳读取的
  `<db>.sources.json` 旁车文件（§8 第 10 条）；
- 它们没有夹具，也不参与离线回放测试；换到可达网络后按 §7.3 复测并回填 §2 的健康状态即可；
- **被夹具覆盖并纳入离线自动测试**的是人民网 RSS、阮一峰 Atom、GDELT GKG、
  science RDF、africanews RSS，以及法/德/西三份**手工构造**的最小 RSS；
  其余来源只有联网验收证据或来源审计记录，没有夹具，不参与回放测试；
- 2026-12-15 的沙箱**有出网能力但不覆盖全部域名**：euobserver / science / nature /
  africanews / xinhua.zh 可直连并已真实采样；lemonde / tagesschau / elpais 与 BBC 等
  一样不可达（前者卡在 TLS 握手）。可直连不等于真机可达，Windows 真机仍需按 §7.3 复测。

### 2.2 候选源、降级源与暂缓源

**M6.1 → M6.2 按重要性降级（与网络可达性无关，2026-12-15）**：

| 来源 | 地址 | 降级原因 |
|---|---|---|
| The Local Germany | `https://www.thelocal.de/feeds/rss.php` | 英文版面向在德外籍读者，国际议题的独立信源价值低于本轮入选的 22 个 full 专用源 |
| Global News (Canada) | `https://globalnews.ca/world/feed/` | 加拿大区域新闻为主，国际覆盖可由 CBC World（已在 app 20）承担 |
| Japan Today | `https://japantoday.com/feed/atom` | 聚合/转载比例高，日本视角由 The Japan Times 覆盖 |

**M6.5 已启用（原「等 `Lang` 扩展」的三个非英语源）**：

| 来源 | 地址 | 语言 | 启用依据 |
|---|---|---|---|
| Le Monde | `https://www.lemonde.fr/rss/une.xml` | fr | `Lang` 已加 `Fr/De/Es`，关键词层按 `lang_hint` 选法语 Snowball 词干与法语停用词表；预算实测见 §2「M6.5 预算复测」 |
| tagesschau | `https://www.tagesschau.de/index~rss2.xml` | de | 同上（德语；变音字母不做 ASCII 折叠，停用词表按原文写 ö/ü/ä/ß） |
| El País | `https://feeds.elpais.com/mrss-s/pages/ep/site/elpais.com/portada` | es | 同上（西语；重音字母按原文写 á/é/í/ó/ú/ñ） |

三个源在本沙箱**当前不可达**（TLS 握手中断，见 §2.1），但按「重要性第一」原则**保留在
app + full 里**，运行期 partial 逐源跳过并记录；联网复测后应把真实响应替换掉手工夹具。

**当前环境不可达但保留在清单内（2026-12-12 实测）**：

| 来源 | 地址 | 健康状态 | 处置 |
|---|---|---|---|
| BBC World | `https://feeds.bbci.co.uk/news/world/rss.xml` | **FAIL**：直连超时，10 秒内无 HTTP 状态 | 保留在 app + full；运行期 partial 跳过并记录 |
| Guardian World | `https://www.theguardian.com/world/rss` | **FAIL**：直连超时 | 同上 |
| Al Jazeera | `https://www.aljazeera.com/xml/rss/all.xml` | **FAIL**：直连超时 | 同上 |
| DW World | `https://rss.dw.com/rdf/rss-en-world` | **FAIL**：直连超时 | 保留在 app + full；运行期 partial 跳过并记录 |
| NYT World | `https://rss.nytimes.com/services/xml/rss/nyt/World.xml` | **FAIL**：直连超时 | 保留在 full；运行期 partial 跳过并记录 |

**其他已实测但未纳入的候选**（同一测量条件，**不在** `sources.example.json` 里）：

| 候选 | 地址 | 结果 | 未纳入原因 |
|---|---|---|---|
| CNN World | `https://rss.cnn.com/rss/edition_world.rss` | **FAIL**：TLS 握手失败（`SSL connection could not be established`） | 当前环境不可达；若后续要纳入，按重要性判断而不是可达性 |
| AP News | `https://apnews.com/hub/ap-top-news` | **FAIL**：HTTP 403 | 不是 RSS，且拒绝脚本 UA |
| Reuters | `https://www.reutersagency.com/feed/?best-topics=world&post_type=best` | **FAIL**：HTTP 404 | Reuters 公开 RSS 已下线 |
| 中国日报 | `https://www.chinadaily.com.cn/rss/world_rss.xml` | **FAIL**：HTTP 404 | 地址已失效 |
| 环球网 | `https://world.huanqiu.com/rss` | **FAIL**：HTTP 404 | 地址已失效 |
| 新华网 RSS 首页 | `https://www.news.cn/rss/` | **FAIL**：HTTP 403 | 目录页，非订阅源 |
| 新浪新闻 | `https://rss.sina.com.cn/news/world/focus15.xml` | **PASS**：HTTP 200，15 条 | 门户聚合源，转载与标题党比例高，独立来源信号弱 |
| 联合早报 | `https://www.zaobao.com.sg/rss/realtime/world` | **PASS**：HTTP 200，342 KB | 未确认其全部正文免费，暂不纳入以免引入付费墙链接 |

### 2.3 合规要点

1. 全部来源均为**公开、未登录、无付费墙**的订阅地址或开放数据导出；不绕过任何反爬、
   登录、付费或版权限制。部分来源（FT / WSJ / Economist / Nature / Science 等）的
   **正文**付费，但 RSS 本身公开；Pinfall 只取元数据（标题、链接、时间），不抓正文。
2. 每个请求携带明确身份 `User-Agent`（配置项 `user_agent`），不伪装浏览器。
3. 限速与并发：完整清单 `per_domain_qps=0.5` / `global_qps=2.0`、8 路并发、10 秒超时；
   桌面 `app` 预设为 `1.0` / `4.0`、4 路并发、5 秒超时（23 个源，必须压在 45 秒采集截止内）。
   两者都远低于人工浏览的压力。
4. 只保存**元数据**（标题、摘要、链接、时间），不抓取正文，不做转载与再分发。
5. GDELT 数据按其公开说明使用。运行时完整响应只在内存中解析，不自动写入 `data/cache/`；
   该目录只用于开发期地图/地名预处理及人工录制夹具，不是便携包的采集缓存。

---

## 3. 配置格式（JSON）

计划原稿写的是 `sources.toml`，但工作区契约只预声明了 `serde_json`、没有 `toml`，
且并行会话禁止新增依赖，因此**配置格式改为 JSON**，字段语义与计划保持一致。

示例见 `fixtures/ingest/sources.example.json`，读取入口 `IngestConfig::load(path)`。

| 字段 | 类型 | 默认 | 说明 |
|---|---|---|---|
| `version` | u16 | 必填 | 必须为 `1`，否则 `Config` 错误 |
| `user_agent` | string | 必填 | 非空；写入每个请求的 `User-Agent` |
| `timeout_secs` | u64 | `30` | 单次请求整体超时 |
| `retry_once` | bool | `true` | 瞬时失败（超时、连接中断、429、5xx）是否重试一次 |
| `concurrency` | usize | `1` | 采集并发路数；`1` = 严格串行，`0` 直接拒绝。app 4、full 8 |
| `deadline_secs` | u64 | `0` | 采集全局截止（秒），`0` = 不设截止；不能小于 `timeout_secs`。app 45、full 600 |
| `rate_limit.per_domain_qps` | f64 | `0.5` | 每域名令牌桶速率 |
| `rate_limit.global_qps` | f64 | `2.0` | 全局令牌桶速率 |
| `limits.max_items_per_source` | usize | `200` | 每个来源最多保留条数（硬上限，超出时按订阅源顺序截断并打 WARN，见 §8 第 14 条） |
| `sources[]` | array | 必填 | 非空；`id` 唯一且为小写 slug，地址必须是带主机名的绝对 HTTPS URL |

`concurrency` 与 `deadline_secs` 放在配置里而不是写死在界面或代码中：桌面预设 4 路 / 45 秒、
完整预设 8 路 / 600 秒，两者的差别完全由配置文件表达，CLI 只按值装配
（`live::pipeline` → `Pipeline::with_concurrency` / `with_collect_deadline`）。

真实传输设置 `ureq.https_only(true)`，因此请求和重定向都不能降级到明文 HTTP。GDELT
官方 `lastupdate.txt` 仍可能列出同主机 `http://` ZIP；解析器只对同主机条目显式升级为
`https://`，其他主机或其他非 HTTPS 地址直接报错，不会回退到明文。人民网 RSS 已于
2026-12-12 实测 HTTPS 返回 `200 OK`，内置源与离线回放路由均使用 HTTPS。

来源条目按 `kind` 区分：

```json
{"kind": "rss", "id": "people.world", "url": "https://www.people.com.cn/rss/world.xml", "lang_hint": "zh", "enabled": true}
{"kind": "gdelt_gkg", "id": "gdelt.gkg", "url": "https://data.gdeltproject.org/gdeltv2/lastupdate.txt", "enabled": true}
```

- `lang_hint` 是**拉丁文本的语种依据**（M6.5 起）：汉字优先（标题/摘要含汉字即判 `zh`），
  拉丁标题按提示取 `en`/`fr`/`de`/`es`，提示不是拉丁语种或缺失时按 `en`；
  纯数字/符号才退到 `Lang::Unknown`。字符构成无法区分英法德西，因此不允许用「看字符猜语种」。
- `enabled` 缺省为 `true`。

---

## 4. GDELT 适配器的取舍

### 4.1 为什么用 GKG 而不是 DOC 2.0 API

计划指定 GDELT 2.0 GKG 导出，落地时逐项核对后仍按计划实现，理由与差异如下：

| 项 | GKG 2.1 导出 | DOC 2.0 artlist API |
|---|---|---|
| 标题 | 主表**没有**标题列，部分记录在 `V2ExtrasXML` 里带 `<PAGE_TITLE>` | 有 `title` |
| 地理线索 | `V2Locations`（含经纬度、要素类型） | 无 |
| 时间 | `DATE`（UTC，`YYYYMMDDHHMMSS`，批次时间）；页面级精确时间在 `V2ExtrasXML` 的 `<PAGE_PRECISEPUBTIMESTAMP>` | `seendate` |
| 发布者 | 第 3 列 `SourceCommonName`（域名） | 无 |
| 摘要 | 无 | 无 |
| 获取方式 | 15 分钟批次文件（zip/CSV），可离线回放 | 查询接口，按关键词/时间检索 |

结论与做法：

- **只用 GKG**，因为它能给出 `geo_hints`（S2 锚定的重要输入），且是稳定可回放的文件；
- 标题一律取 `V2ExtrasXML` 的 `<PAGE_TITLE>`；**缺失即丢弃该记录**并计入
  `GkgSkips::no_title`，绝不拿 `THEMES`、`V2Persons` 拼一个假标题；
- 地理线索取 `V2Locations`：`类型#全名#国家码#ADM1#ADM2#纬度#经度#FeatureID#偏移`。**第 3 段是 FIPS 10-4
  国家码**（夹具中实际出现 `JA`/`KS`/`CH`/`IR`/`TW`/`US`），采集层用一张显式最小映射表转成 ISO 3166-1
  （`JA→JP`、`KS→KR`、`CH→CN`、`UK→GB`、`GM→DE`、`SF→ZA` 等）；表外码保留 `None`，不猜测。
  该国家码写入 `GeoHint.country`，交给 S2 做「名称/坐标/国家码」一致性判定；
- 发布者取**第 3 列 `SourceCommonName`** 并规范化为 `PublisherId`（小写域名、去 `www.`）；
  该列为空或不是合法域名时保留 `None`，由 S1 规范化阶段回退到文章 URL 的 host；
- 时间优先取 `V2ExtrasXML` 的 `<PAGE_PRECISEPUBTIMESTAMP>`（标记 `PreciselyPublished`），
  缺失时回退批次 `DATE`（标记 `BatchOnly`）；批次 `DATE` 不是文章发布时间，不得据此宣称精确；
- 实测抽样（`20261211090000.gkg.csv`，前 837 条）：`<PAGE_TITLE>` 命中 837/837，
  `V2Locations` 命中 657/837。夹具只保留前 6 条记录（其中 3 条带地理线索），
  因此自动测试断言的是「≥3 条带地理线索」而不是全命中；
- 摘要固定为 `None`：GKG 没有摘要字段，不用其他列臆造；
- `V2Persons` / `THEMES` / `V2Tone` **不解析**：契约层 `RawItem` 没有对应字段，
  本层不做映射，等契约扩展再谈；
- 支持两种地址：直接给某个 `.gkg.csv` / `.gkg.csv.zip`，或给 `lastupdate.txt`。
  固定地址始终只读取该单批样本；动态清单在完整窗口构建时会聚合窗口覆盖的所有 15 分钟批次，
  具体边界见 §4.2。

### 4.2 单批回退与完整窗口语义

`Source::fetch` / `fetch_batch` 保留单批拉取语义，供 `collect --since` 等非窗口接口使用。
`lastupdate.txt` 可能先于对应 ZIP 发布：仅当清单中的最新 GKG ZIP 返回 HTTP 404 时，
按文件名中的 UTC 时间在最近两小时内依次尝试前 8 个 15 分钟批次（最新批次加回退候选共 9 个），
并保持原 URL 目录不变；每次回退都会通过 `tracing::warn!` 记录不可用 URL 和下一候选 URL。
其他 HTTP 状态、网络错误、清单或内容解析错误仍立即失败；全部 9 个候选都不可用则返回最后一次错误。
直接配置 ZIP 地址时不做批次回退。

`Pipeline::build` 改走 `Source::fetch_window`，不再把单批结果冒充完整日/周/月：

- 动态清单模式先读取最新 GKG 条目，以窗口起点向下对齐的 15 分钟批次为首批，
  以 `end` 之前最后一个 15 分钟批次为末批，按时间顺序抓取两者之间每个批次；
  清单最新时间早于末批时立即报错。清单晚于历史窗口不影响重建，也不会多抓窗口后的批次。
- 每条记录先按 `[start, end)` 过滤，再计入 `limit`；右边界及未来记录不会占用限额。
  即使已经达到限额，仍会检查所有必需批次，避免后面的缺批被截断结果掩盖。
- 任一必需批次出现 404、其他网络/HTTP 错误或解析错误，整个窗口构建失败；
  **不在完整窗口路径上使用单批 404 回退，也不返回部分快照**。
- 显式固定 `.gkg.csv` / `.gkg.csv.zip` 地址仍只读取该批次，并在单批内做同样的窗口过滤后限量；
  它适合可复现抽样校准，只有调用方另行确认覆盖范围时才能把它当作完整窗口来源。

### 4.3 记录级丢弃

一条 GKG 记录缺少以下任一项即被丢弃，并计入 `GkgBatch::skips`（可被调用方读取）：

| 原因 | 字段 |
|---|---|
| 列数不足 27 | `short_record` |
| `DATE` 无法按 `%Y%m%d%H%M%S` 解析 | `bad_date` |
| 时间早于 `since` | `too_old` |
| 无 `<PAGE_TITLE>` | `no_title` |
| `DocumentIdentifier` 为空 | `no_url` |

这是「丢弃并计数」，不是静默降级：调用方随时可以看到丢了多少、为什么丢。

---

## 5. 规范化规则

### 5.1 URL → `DocId`

`DocId = SHA256(canonical_url)[..16]`，`canonical_url` 由 `url_norm::canonicalize` 产出：

1. 只接受 `http` / `https`；相对链接按来源地址解析（Atom 常见）；
2. 主机名小写、去掉默认端口、去掉片段 `#...`（由 `url` crate 保证）；
3. 剥离跟踪参数：`utm_*` 前缀，以及 `fbclid`、`gclid`、`dclid`、`msclkid`、`yclid`、
   `igshid`、`mc_cid`、`mc_eid`、`_ga`、`_gl`、`ref`、`ref_src`、`ref_url`、`referrer`、
   `spm`、`scm`、`share_source`、`share_token`、`source`、`from`、`campaign`、`cmp`、
   `cmpid`、`trk`、`ocid`、`sr_share`、`srsltid`、`gbraid`、`wbraid`、`mkt_tok`；
4. 其余参数**保持原顺序**，路径末尾斜杠保留——不做会合并不同页面的「优化」。

### 5.2 标题与摘要

- 先剥 HTML 标签（`<p>`、`<br>` 等块级标签换成空格，`<script>` / `<style>` 的内容整体丢弃），
  再解 HTML 实体（命名 + 十进制/十六进制数字实体，未知实体原样保留），
  最后交给 `pinfall_types::normalize_title` 做 NFC + 空白折叠；
- 标题规范化后为空 → `IngestError::MissingField { field: "title" }`，条目被拒并记录；
- 摘要规范化后为空 → `None`，不产出空字符串。

### 5.3 时间与语言

- 时间统一 UTC；`feed-rs` 把只有日期的 `pubDate`（如 `2025-06-05`）归一到当日
  `00:00:00Z`——这是来源给出的日期，不是采集时间，不做进一步「精度伪造」；
- 来源完全没给时间 → `published_at = None`，绝不用 `fetched_at` 冒充；
- 语言：汉字优先（标题、摘要任一含汉字即 `zh`）；拉丁文本按 `lang_hint` 取 en/fr/de/es，
  没有拉丁语种提示才按 `en`；三者都无则 `Lang::Unknown`。详见 §8 第 17 条。

---

## 6. 去重与限速

### 6.1 去重

- **URL**：`DocId` 全局唯一，重复即丢弃；
- **标题指纹**：`SHA256(小写标题)[..16]`，只在**同一来源内部**去重。

为什么标题指纹不跨来源：同一条通稿被多家媒体转载，本身就说明事件在扩散，
而契约层 `HeatCell.independent_sources` 需要的正是「独立来源数」。跨来源合并会抹掉这个信号。

### 6.2 限速与并发

- 令牌桶容量为 1（允许一次突发），按 `per_domain_qps` 与 `global_qps` 匀速放行，
  取两者中较晚的时刻；
- **取号式计划时间**：桶只保存「下一次可用时刻」，取号把该时刻后移一个间隔并返回。
  同一时刻的并发取号必然落在互不重叠的时刻，不会因为按剩余令牌回写而撞号；
- **锁内只取号，锁外等待**：`ThrottledTransport` 在锁内推进计划时间后立即释放锁，
  再 `sleep` 到自己的号。若持锁 sleep，其他线程连号都拿不到，并发会被重新压回串行
  （可执行断言见 `throttled_transport_does_not_hold_the_lock_while_waiting`）；
- 采集并发由 `concurrency` 控制：工作线程共享一个来源游标，结果按来源下标回传，
  聚合顺序始终等于配置顺序；`deadline_secs` 到点后停止收集，未回传的来源记
  `TimedOut`、未启动的记 `Cancelled`，已完成的来源照常参与构建；
- 重试：`retry_once = true` 时，仅对超时、连接中断、`429`、`5xx` 重试**一次**，
  退避 500ms，之后仍失败则返回原始错误（`Http` / `HttpStatus`）。

---

## 7. 离线回放与手工验收

### 7.1 夹具清单（`fixtures/ingest/`）

| 文件 | 来源 | 处理 |
|---|---|---|
| `rss/people-world.xml` | `https://www.people.com.cn/rss/world.xml` | 保留 `<channel>` 头与前 4 条 `<item>`，仍是合法 RSS |
| `atom/ruanyifeng-atom.xml` | `https://www.ruanyifeng.com/blog/atom.xml` | 保留全部 3 条 `<entry>` |
| `gdelt/20261211090000.gkg.csv` | GDELT `20261211090000.gkg.csv.zip` | 解压后取前 6 条记录，制表符与 27 列原样 |
| `rss1/science.rdf` | `https://www.science.org/rss/news_current.xml` | **2026-12-15 真实响应**，裁到前 3 条 `<item>`；RDF 根与 `dc:date` 原样（含元素内换行） |
| `rss/africanews.xml` | `https://www.africanews.com/feed/rss` | **2026-12-15 真实响应**，裁到前 3 条 `<item>`；响应头是 `application/xhtml+xml`，正文是 RSS 2.0 |
| `rss/lemonde-une.xml` | `https://www.lemonde.fr/rss/une.xml` | **手工构造**（本沙箱 TLS 不可达，无真实响应）：2 条法语 item，文件头注明非真实抓取 |
| `rss/tagesschau-index.xml` | `https://www.tagesschau.de/index~rss2.xml` | **手工构造**：2 条德语 item，文件头注明非真实抓取 |
| `rss/elpais-portada.xml` | `https://feeds.elpais.com/mrss-s/pages/ep/site/elpais.com/portada` | **手工构造**：2 条西语 item，文件头注明非真实抓取 |
| `sources.example.json` | — | 默认可用的公开源清单（46 源） |
| `sources.app.json` | — | 桌面快速子集（23 源，app ⊂ full） |

裁剪只为控制仓库体积，字段与编码未做任何改写（UTF-8、无 BOM、LF 换行）。
人工录制时的原始完整响应只落在 `data/cache/`（已 `.gitignore`），不提交；正常 `--live`
运行不会自动写入这个目录。

### 7.2 自动测试（默认离线，不联网）

```powershell
$env:CARGO_TARGET_DIR = "d:\VSCode\Pinfall\target\s1"
cargo test -p pinfall-ingest --locked
```

全部默认用例都不发起任何外部请求：

| 测试 | 覆盖 |
|---|---|
| `cargo test -p pinfall-ingest --test replay` | `StaticTransport` 回放人民网 RSS、阮一峰 Atom、GDELT GKG、science RDF、africanews RSS 与法/德/西三份手工样本 |
| `cargo test -p pinfall-ingest --test sources_config` | 内置源清单的离线配置校验（见下） |

`tests/sources_config.rs` 把来源清单的硬约束变成可执行断言：

- `example_sources_cover_chinese_and_non_chinese_feeds`：至少 2 个 `lang_hint=zh` 源与 2 个非中文源；
- `example_sources_are_public_https_with_unique_ids`：全部 HTTPS、id 唯一且为小写 slug 非占位、
  主机不是 `example.com` 之类占位、URL 不含 `/login`、`paywall` 等付费墙/登录标记，
  `user_agent` 以 `Pinfall/` 开头并带 `contact:`；
- `example_sources_are_documented_in_source_matrix`：每个源的 id 与地址都出现在本文 §2 的来源矩阵里，
  防止配置与文档漂移；
- `reachable_cn_config_is_a_subset_of_example_sources`：`sources.reachable-cn.json` 是内置清单的子集；
- `app_config_is_a_fast_rss_only_subset`：`sources.app.json` 只含 23 个 RSS，
  `timeout_secs = 5`、`concurrency = 4`、`deadline_secs = 45` 且 `retry_once = false`，
  并且每个 id 都在完整清单里（app ⊂ full）；
- `source_inventory_matches_the_m6_2_decision`：完整清单恰好是本轮冻结的 46 个 id
  （23 个桌面源 + 22 个 full 专用源 + GDELT），并断言：
  app 是 full 子集、`thelocal.de` / `globalnews.world` / `japantoday.all` 已降级、
  `lemonde.world` / `tagesschau.de` / `elpais.world` **已启用且 `lang_hint` 分别为 fr/de/es**、
  `timeout_secs = 10` / `concurrency = 8` / `deadline_secs = 600`。

并发与截止的行为断言在 `crates/pinfall-pipeline/tests/pipeline.rs`：
`concurrency_keeps_source_order_and_counts`、`global_deadline_keeps_completed_sources_and_marks_the_rest`、
`deadline_without_any_completed_source_is_an_error`、`partial_all_failures_still_error`，
以及 `pinfall-ingest` 的 `concurrent_reservations_never_collide` /
`throttled_transport_does_not_hold_the_lock_while_waiting`。

「N/M 源可用」的显示规则在 `crates/pinfall-app/src/source_status.rs`：
`demo_never_shows_a_source_count`（演示数据不显示）、
`missing_report_or_missing_snapshot_is_hidden`（无文件/对不上快照时隐藏）、
`all_sources_ok_stays_quiet`（全部成功不抢注意力）、
`partial_failure_lists_every_problem_source`（逐源列出失败/超时/未启动）；
旁车文件的路径、原子写、损坏回落与计数在 `crates/pinfall-cli/src/source_report.rs`；
60 秒父预算与 45 秒采集截止的差值在 `crates/pinfall-app/src/refresh.rs` 的
`budget_leaves_a_window_after_the_collect_deadline`。

格式覆盖在 `crates/pinfall-ingest/src/rss.rs` 的单元测试里：
`rdf_root_feed_is_parsed_with_entries`（RSS 1.0/RDF，用真实样本 `rss1/science.rdf`，
断言 `FeedType::RSS1`、条目数与 `dc:date` 的精确时间）、
`dc_date_whitespace_is_normalized_only_inside_that_element`（归一的作用域）、
`rdf_item_without_link_is_dropped_by_feed_rs`（feed-rs 的已知限制）、
`content_type_is_not_part_of_the_parse_path`（africanews 的真实
`application/xhtml+xml` 响应照常按 RSS 解析）。

回放缺路由是硬错误（`IngestError::MissingReplay`），不会自动回落到真实网络。

### 7.3 联网验收

**逐源可达性**（`tests/live_sources.rs`，`#[ignore]`）：读取 `sources.example.json`，对每个
RSS/GDELT 源发一次真实请求，逐条打印 `id`、URL、`PASS/FAIL` 与 HTTP 状态，最后打印汇总。

```powershell
cargo test -p pinfall-ingest --test live_sources -- --ignored --nocapture
```

- 单源超时 10 秒、不重试、不使用代理，UA 取自配置；
- 报告型：单个源失败不判错（大陆网络到部分国际源本来就不通），
  **全部失败**才判定为测试失败并列出明细；
- 结果要与本文 §2 的「最近可达性」列一致；不一致时先更新文档再改结论。

**真实解析链路**（`replay.rs` 里的两个 `#[ignore]` 用例）：

```powershell
$env:PINFELL_LIVE = "1"
cargo test -p pinfall-ingest -- --ignored
```

只覆盖人民网 RSS 与 GDELT `lastupdate.txt` 两条真实链路；未设置 `PINFELL_LIVE=1` 时直接跳过。

### 7.4 User-Agent 不能写占位域名（实测 404）

2026-12-11 用同一地址 `20261211144500.gkg.csv.zip` 实测：

| 请求头 | HTTP 状态 |
| --- | --- |
| 不带 UA（curl 默认） | 200 |
| `Pinfall/0.2 (+https://example.invalid/pinfall; verification)` | **404** |
| 同 UA，强制 HTTP/1.1 | **404** |

即 GDELT 侧会把含 `example.invalid` 的 UA 直接判成不存在，而报错文本长得像“批次还没发布”，
极易被误判成数据源抖动。因此 `user_agent` 现在是硬校验项：含 `example.invalid` 的配置在
`IngestConfig::validate` 阶段就报 `user_agent 不能使用 example.invalid 占位域名…`，
`fixtures/ingest/*.json` 的示例也改成了真实联系方式占位。

### 7.5 真实批次关键词回归语料（`fixtures/keywords/news-corpus-20261211.json`）

关键词层此前只有 22 条标题的金样，真实批次的效果靠手工记录在 `docs/walkthrough.md`，
无法在 CI 里复现。现在把真实批次本身固化成语料：

- 来源：GDELT 批次 `20261211120000.gkg.csv.zip`，窗口 `2026-12-10T13:00Z..2026-12-11T13:00Z`，
  共 **939 篇**锚定文档（与 §3 的 `docs=939 cells=536 keywords=200` 同一次采集）。
- 内容：只保留关键词统计用得到的字段（`id`/`source`/`canonical_url`/`title`/`summary`/
  `published_at`/`fetched_at`/`lang` 与去重后的 `places[].place`），
  裁掉了 `geo_hints`、地点名称与坐标；`places[].name_*`/`lat`/`lon` 用占位值，
  因为关键词层只读地点标识。759 KB。
- 复现：`cargo test -p pinfall-keywords --test real_corpus -- --nocapture`，
  断言窗口内关键词条数（200）、契约排序、`tf ≥ df`、日历词/功能词不进入前 30，
  以及 christmas / monkey / rate / japan / markets 这些真实议题仍在榜上。
- 边界：它验证的是**关键词层在这批真实文本上的行为**，不覆盖采集、锚定与热度；
  更新语料必须同步更新测试里的期望值，属于显式改动而不是静默漂移。

### 7.6 连续窗口的关键词历史基线（八日真实校准）

完整构建曾在保存历史文档的同时，只把当前窗口文档传给关键词阶段，导致所有窗口的
`burst` 都按空历史计算。现在 `Pipeline::build_and_store` 会从 `Store` 读取当前窗口起点前
`keyword.burst_baseline_days` 天内已入库的锚定文档，当前文档按 `DocId` 排除重复；这些历史
只作为关键词阶段输入，不进入当前窗口报道数或地点 `Baseline`。

离线回归命令：

```powershell
cargo test -p pinfall-pipeline build_and_store_supplies_keyword_baseline_documents --locked -- --nocapture
```

该测试在修复前会因关键词阶段收不到窗口前文档而失败，修复后通过。另用八个固定 GDELT
批次连续构建过两轮，**当前有效结论以 `docs/walkthrough.md` §3.2 的八窗口表为准**
（`heat-0.3.0` 候选，含同源同标题去重）：非零 burst 为 `0/176/190/160/182/171/173/187`，
首日无历史仍为 0。更早一轮（去重引入前的 `run2-fixed`）曾记录 `0/190/194/188/185/180/179/190`
以及「逐地点状态、趋势、报道数与 velocity_z 不变」，那组数字与断言**已作废、不作当前结论**：
当前八日文档集为 6058 篇、比旧集少 1304 条同源同标题重复，输入变化使旧的「各分项不变」
比较断言在校准中明确失败。逐窗口 docs/cells/digest、差异归因与标题样本见 `docs/walkthrough.md` §3.2。

边界：八日实测库与比对脚本保存在临时目录，不是离线仓库夹具；八日也不等于配置中的完整
28 日基线已预热。要获得完整背景，需在同一库中按时间先后积累并保存足够的历史文档；
补录入库更早窗口后，目标窗口必须重建才能采用新增历史。

---

## 8. 已知偏差与契约缺口

1. **配置格式**：计划写 `sources.toml`，实现为 JSON（理由见第 3 节）。
2. **契约错误类型无网络/解析变体**：`Source::fetch` 的返回类型是
   `pinfall_types::Result<_>`，而 `pinfall_types::Error` 只有 `InvalidConfig` / `Io` /
   `Json` 等变体。当前用 `IngestError::to_contract_error()` 把完整错误文本装进
   `Error::Io` 承载；需要结构化错误的调用方请直接用 `fetch_raw` / `fetch_batch`
   （返回 `IngestError`）。
   建议 S0 增加 `Error::Ingest { source: String, message: String }`，S1 可在一个提交内切换过去。
3. **GDELT 标题依赖 `V2ExtrasXML`**：没有 `PAGE_TITLE` 的记录被丢弃（会计数），
   因此 GKG 的可用条数天然小于文件记录数。
4. **GDELT 无摘要**：`NormalizedDocument.summary` 恒为 `None`，下游必须容忍。
5. **只有日期的 `pubDate`**：归一为当日 `00:00:00Z`（来源日期，非采集时间）。
6. **不是主要来源全覆盖**：内置 46 个源（45 RSS + GDELT）里，BBC / Guardian / Al Jazeera /
   DW / NYT / Le Monde / tagesschau / El País 在当前环境不可达但**保留在清单内**（partial 跳过并记录状态，见 §2.1/§2.2）；
   Reuters 公开 RSS 已下线，AP 无公开 RSS；25 个源在本轮沙箱**未复测**，只有来源审计记录。
   覆盖证据逐条记在 §2，缺口记在 §2.2，不要用「内置多个源」推导成「主流媒体齐全」。
7. **可达性有期限**：§2 的可达性列是单次实测（2026-12-12 一批；2026-12-15 除来源审计外，
   还真实采样了 euobserver / science / nature / africanews / xinhua.zh 这 5 个源，
   见 §8 第 12–15 条），其余仍是来源审计判定并标注「未复测」。媒体会改地址、会封 UA。
   维护方式：跑 §7.3 的逐源联网验收，把新的 id/URL/PASS-FAIL/HTTP 状态回写到 §2。
8. **超时是按预设而非按源分档**：`timeout_secs` 是整份配置的单一值。M6.2 把 full 从 5 秒
   抬到 10 秒（GDELT 的 15 分钟 zip 比 RSS 大得多），app 仍是 5 秒。按源分档超时需要 schema
   扩展，未做；当前用 `deadline_secs` 兜底整轮时间。
9. **父进程预算与采集层截止已错开（M6.3）**：`pinfall-app` 的 `refresh::BUDGET` 是
   **60 秒**（父进程 kill 兜底），采集层 `sources.app.json` 的 `deadline_secs` 是
   **45 秒**（正常路径）。M6.2 之前两者都是 45 秒，完全重合意味着「采集层截止 →
   构建 partial → 落库」只剩毫秒级窗口，父进程的 kill 通常先到、partial 快照落不了盘。
   现在 45 秒截止后仍有 ≥15 秒完成停止未完成源 + partial 构建 + 落库；
   `crates/pinfall-app/src/refresh.rs` 的 `budget_leaves_a_window_after_the_collect_deadline`
   与 `assets/i18n/*.json` 的超时文案（「采集超过 60 秒」）一起锁住这个差值。
   仍未验证：真实慢网络下 15 秒是否足够完成构建与写库（本沙箱只有 TEST-NET 的
   全失败场景，构建输入为空，不能代表真实语料的最坏构建耗时）。
10. **桌面端的「N/M 源可用」已接上结构化旁车文件（M6.3）**：`build --live` 成功后，
    CLI 把 `BuildOutput::source_statuses` 写成 `<db>.sources.json`
    （`crates/pinfall-cli/src/source_report.rs`：`schema`、`written_at`、`window`、
    `stored_at_unix`、`total/ok/failed/timeout/cancelled` 与逐源 `id/state/detail`）。
    **桌面壳不解析子进程 stdout，也不解析人类日志**。
    显示规则（`crates/pinfall-app/src/source_status.rs`）：顶栏显示 `N/M 源可用`；
    全部成功时与新鲜度徽标同一弱化层级（不喧宾夺主），有失败/超时/未启动时加 `⚠`
    并用热度高色，悬浮列出每个非成功来源的名字与原因；`--demo`、没有本地库、
    旁车文件缺失/损坏、或文件的 `stored_at_unix` 与库里当前快照的写入时刻不一致时
    **不显示任何数字**（既不显示「全部可用」，也不显示 `0/M`）。
    `N/M` 描述的是**最近一次成功写入的刷新**，不是对未来的承诺，也不等于
    `HeatCell.independent_sources`（后者是快照内每格的独立来源数）。
    未验证：Windows 真机上的顶栏视觉（本沙箱只有 Linux 离屏布局断言，视觉基线仍属
    backlog 第 18 项）。
11. **并发与截止的实测只有 mock/不可路由地址**：2026-12-15 在 Linux（Rust 1.99.1，
    `pinfall-cli build --window day --live --sources <TEST-NET 版配置>`）上把全部来源换成
    `192.0.2.0/24` 不可路由地址（每次请求约 5 秒后 EOF，不是完整的 10 秒超时）：
    app 版 20 源 / 4 路 **25.92 秒**、full 版 43 源 / 8 路 **31.18 秒**，两次都因全部来源
    失败而以退出码 1 结束（符合「一个都没完成必须报错」）。M6.5 后 app 为 23 源 / 4 路
    **30.67 秒**（同法复测，见第 17 条），full 为 46 源。真实网络下的 DNS、TLS、媒体站
    慢响应与 20MB 级 GDELT zip 不在此测量范围内，仍需真机压测。
12. **`science` / `nature` 是 RSS 1.0（RDF），真实样本已实测可解析（M6.4）**：2026-12-15 用
    curl 采样（UA 同配置），`feed-rs` 3.1.0 按 XML 根元素 `RDF` 分发到 RSS 1.0 解析器
    （`parser/mod.rs` 的 `("RDF", _)` 分支）。实测数据：

    | 源 | HTTP | Content-Type | 根元素 | 条目数 | 我们的解析器取到 |
    |---|---|---|---|---|---|
    | `science` | 200 | `application/xml` | `rdf:RDF` | 10 | 10 |
    | `nature` | 200 | `application/rss+xml` | `rdf:RDF` | 75 | 75 |

    两个源的**每个 item 都有 `<link>`**，没有出现「只有 `rdf:about`」的形态，因此**没有**
    为它加兜底解析（按任务约定：只有真实样本确证才改解析器）。
    `rdf_root_feed_is_parsed_with_entries` 用 `fixtures/ingest/rss1/science.rdf`
    （真实响应裁到前 3 条）断言 `FeedType::RSS1`、3 个 item、两个源地址走同一路径、
    上限按条数截断不报错；`rdf_item_without_link_is_dropped_by_feed_rs` 仍把
    `feed-rs` 丢弃「无 `<link>` 的 RSS 1.0 条目」写成已知限制（该形态真实源未命中，
    若命中会以 0 条参与 partial；最小修复是自带一层 RDF 预扫描，用 `rdf:about` 兜底）。
    两个源都**保留在 full 清单里**。
13. **解析不按 `Content-Type` 分支（M6.4，真实样本确认）**：`Transport::get` 只返回字节、
    不返回响应头，`feed_rs::parser::parse(bytes)` 只按根元素判定。2026-12-15 实测 africanews：
    HTTP 200、`Content-Type: application/xhtml+xml`、根元素却是 `rss`、**50 条 `<item>`**，
    我们的解析器取到 50 条。`content_type_is_not_part_of_the_parse_path` 用
    `fixtures/ingest/rss/africanews.xml`（真实响应裁到前 3 条）锁住这条路径。
14. **`xinhua.zh` 实测 300 条，`max_items_per_source=200` 会截断（M6.4 决定：保留 200）**：
    2026-12-15 真实采样：HTTP 200、`text/xml`、**300 条 `<item>`**；配置上限 200 时我们的
    解析器保留 200 条。这是**配置上限**，不是解析失败。保留 200 的理由：该值是整份配置的
    单一全局值，抬到 300 会同时放大全部 46 个源的单源上限（内存、构建时间、SQLite 体积与
    单源对热度的支配力），只为多留一个 full-only 源的约 100 条最旧条目；`xinhua.zh` 不在
    app 预设里，桌面启动路径完全不受影响。为了让截断**不再静默**，`RssSource::parse_bytes`
    在命中上限时打一条 WARN（来源 id、URL、条目总数、上限、实际保留数），日志写到
    `%LOCALAPPDATA%\Pinfall\logs`；命令行 `--live` 运行时 WARN 也会进 stderr（INFO 才需要
    `--verbose`）。需要全量时改配置里的 `limits.max_items_per_source`（例如 300），无需改代码。
15. **`euobserver.world` 的地址改为 canonical，并已实测可用（M6.4）**：`https://euobserver.com/rss`
    → `https://euobserver.com/feed/`。2026-12-15 实测新地址：HTTP 200、无重定向、
    `Content-Type: application/rss+xml`、20 条 `<item>`、11.7 万字节；解析器取到 20 条且首条
    时间精确到分钟。旧地址本轮未复测，改的是规范化后的公开 feed 路径，不是新增/删除来源。
16. **已修复：`science` 的 `dc:date` 元素内部带换行，时间曾被降级为 BatchOnly**：
    真实响应里是 `<dc:date>2026-12-14⏎T03:10:00⏎Z</dc:date>`，`feed-rs` 的时间解析器对这种
    空白直接失败 → 修复前 `published_at = None`、`TimeQuality::BatchOnly`，10/10 条都受影响
    （`nature` 的 `dc:date` 干净，日期可解析，只是只到日精度）。
    **修复**：`RssSource::parse_bytes` 在交给 `feed-rs` 之前调用
    `normalize_dc_date_whitespace`，只把 `<dc:date>` 元素内部的 ASCII 空白（`\r\n\t空格`）压掉；
    其他元素、属性、CDATA 标记与其余字节原样保留（无 `dc:date` 时直接借用原字节，不拷贝）。
    不改 `feed-rs`、不改 schema、不新增依赖。
    **回归**：`rdf_root_feed_is_parsed_with_entries` 用真实夹具 `rss1/science.rdf` 断言
    `published_at = 2026-12-14T03:10:00Z` 且 `TimeQuality::PreciselyPublished`；
    干净日期仍为精确时间、完全缺日期的条目仍降级为 `BatchOnly`（两条对照用例）；
    `dc_date_whitespace_is_normalized_only_inside_that_element` 断言归一的作用域。
    **仍未验证**：修复只按 2026-12-15 抓到的这一份真实响应验证，没有重新联网复采样；
    science 的其余日期形态（例如带时区偏移）未见过样本。
17. **非英语语言层落地（M6.5）：`Lang` 扩到 `Zh/En/Fr/De/Es/Unknown`，`kw` 段升 0.3.0**：
    - `pinfall_types::Lang` 增 `Fr/De/Es`；`Lang::from_dominant_script` 仍是「汉字 vs 拉丁」
      两档，**不猜语种**——拉丁文本的语种只能来自来源 `lang_hint` 或关键词层的 whatlang。
    - 采集层 `detect_lang`：汉字优先；拉丁标题改用拉丁语种提示（`fr/de/es`），
      没有提示才按英文（与扩展前完全一致，不改变既有英文/中文源的行为）。
    - 关键词层：`DocLang` 增 `Fr/De/Es`；whatlang allowlist 从 `[Cmn,Eng]` 扩到
      `[Cmn,Eng,Fra,Deu,Spa]`；短于 24 字符的拉丁文本回退 `lang_hint`；混排/未知仍只跑中英两路，
      **不让四套词干算法同时切碎同一段文本**。词干用 `rust-stemmers` 的
      `French/German/Spanish`（已在依赖里，未新增依赖），停用词拆成
      `assets/stopwords/{fr,de,es}.txt` 三张独立词表（不跨语种共享，否则德语冠词 `die`
      会被英语表误伤）。法语把撇号当归一化分隔符（`l'Europe` → `l` + `Europe`），
      德语/西语保留原文变音与重音（停用词表按 `ö/ü/ä/ß`、`á/é/í/ó/ú/ñ` 写）。
    - 版本：关键词行为对**既有英文/中文输入**也可能改变（allowlist 扩大后 whatlang 的判定
      边界变化），因此 `KEYWORD_VERSION` 由 `0.2.0` 升到 `0.3.0`，
      `fixtures/heatfield.v3.sample.json`、`fixtures/heat/*.json` 与离线 cassette 全部重新生成；
      `geo` 段不升：法/德/西文档此前不存在（拉丁脚本一律判 En），`country_matches_lang` 新增的
      fr/de/es 分支只在新的 `Lang` 值上生效，`method_for` 对拉丁语种仍走同一分支，
      既有输入的地理输出不变。
    - 预算：23 源 / 4 路 / 5 秒全超时实测 **30.67 秒**（20 源 25.93 秒），压在 45 秒截止内，
      三个源因此同时进入 app 预设。
    - **仍未验证**：三源真实响应拿不到（TLS 握手中断），回放夹具是手工构造；三语分词只在
      离线文本上验证，没有用真实法语/德语/西语新闻语料做关键词质量评估；Windows 真机未复测。
    - **本轮明确不实施**：ja / ru / ar / pt 等其它语言不扩 `Lang`，逐条理由与前置条件
      记在 [backlog.md](backlog.md) §14.1。


