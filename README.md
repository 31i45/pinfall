# Pinfall

**全球新闻热度关键词地图 / News Keyword Heatmap**

把公开新闻信号转换成可复现的「地点 × 时间窗口 × 关键词 × 热度」空间统计视图，
再用 index-0 风格的点阵世界地图呈现热点的出现、聚集、迁移与消退。

![Pinfall 主窗口](docs/images/live-main.png)

它**不是**新闻客户端、AI 阅读器、聚合工具或 OSINT 工坊，而是一层常驻桌面的、
低干扰的背景感知：无大模型、无账号、本地优先。默认启动会先采集一次实时 RSS 再打开地图；
`--demo` 保留为完全离线的演示入口。

## 1. 能做什么

- **采集**：RSS/Atom 与 GDELT 2.0 GKG，限速、URL 规范化、按 `DocId` 去重。
- **锚定**：GeoNames + Natural Earth 预处理的地名库，中英别名、规则打分与消歧，
  置信度不足时上卷到国家。
- **统计**：中英关键词（jieba 分词 + 英文词干统计、表层词形展示）、TF-IDF、突增率。
- **热度**：coverage / sources / velocity / recency / concentration 五项加权，
  保留每个分项用于解释；`concentration` 使用当前窗口逐关键词、逐地点 TF 的 Top1 占比，
  没有局部关键词统计时才退回来源集中度，不以全局 TF 冒充；状态与趋势按阈值判定。
- **呈现**：点阵世界地图、悬停浮现、检查器（独立来源/报道数、当前窗口、Top 5 关键词）、
  无边框浮窗（数据截至与新鲜度、最高热点、热度条、Top 关键词，可点击穿透）、
  托盘（隐藏/置顶/点击穿透/退出）、中英双语、动效 `Auto/On/Off`、单实例。
- **常驻感知**：默认实时模式启动即采集，之后每 60 分钟自动刷新（失败按 5/15/30 分钟退避），
  溢出菜单可「立即刷新」，在途采集可取消；顶栏常显「更新于 X 分钟前」并按
  `1.5×/3×` 粒度分新鲜、陈旧、过期三态，失败保留上一张地图与失败原因。
- **可复现**：canonical JSON（4 位小数、键字典序、确定性排序）+ SHA256 摘要，
  同一输入重跑字节一致；离线夹具让无网络环境也能验收。
- **CLI**：`export`（heatfield/json/csv/png 四格式）、`diff`（两窗口差值）、`replay`、
  `bench`、`clear` 由同一个 `pinfall-app.exe` 的 CLI 形态提供，桌面端不再有导出/对比/回放面板。

## 2. 快速开始

Windows x86_64 便携包解压后无需 Rust 或源码，可直接运行；完整命令、SHA256 校验、
真实来源和清除步骤见包内 `QUICK_START.txt` 与 `PRIVACY.txt`：

```powershell
# 默认：联网采集当前日窗口，写入 %LOCALAPPDATA%\Pinfall\pinfall-live.sqlite，然后打开地图
.\pinfall-app.exe

# 完全离线的演示数据
.\pinfall-app.exe --demo

# 离线构建与导出（显式库路径；CLI 由同一个 exe 提供，子命令写在最前）
.\pinfall-app.exe build --window day --db data\pinfall.sqlite --log-dir data\logs
New-Item -ItemType Directory -Force data\out | Out-Null
.\pinfall-app.exe export --format png --out data\out --db data\pinfall.sqlite --log-dir data\logs
.\pinfall-app.exe --db data\pinfall.sqlite
```

开发期从源码运行：

```powershell
# 1. 默认实时模式（单 exe：采集子进程用 --internal-cli 重新执行自身）
cargo build -p pinfall-app --release
cargo run -p pinfall-app --release

# 1b. 演示数据直接看界面（完全离线）
cargo run -p pinfall-app --release -- --demo

# 2. 离线跑通一整条流水线（内嵌夹具，不需要网络；同一 exe 的 CLI 分派）
cargo run -p pinfall-app --release -- build --window day --db data/pinfall.sqlite
New-Item -ItemType Directory -Force data/out | Out-Null
cargo run -p pinfall-app --release -- export --format png --out data/out `
  --db data/pinfall.sqlite

# 3. 用真实来源构建（需要可访问 RSS/GDELT 的网络）
#    app 预设取 23 个 RSS（含英/法/德/西），5 秒超时、4 路并发、不重试，适合桌面启动
cargo run -p pinfall-app --release -- build --window day --db data/live.sqlite `
  --live --sources-preset app

#    完整清单含 GDELT，按日窗口会下载当天全部批次，耗时明显更长
cargo run -p pinfall-app --release -- build --window day --db data/live-full.sqlite `
  --live --sources fixtures/ingest/sources.example.json

# 4. 用本地库启动桌面应用（读取库内已保存快照）
cargo run -p pinfall-app --release -- --db data/live.sqlite

# 5. 用导出的单个快照启动（离线只读）
cargo run -p pinfall-app --release -- data/out/pinfall-day-20261210-heatfield.json
```

> `pinfall-cli` crate 仍然提供 CLI 实现（lib 与独立二进制），上面的 dev 命令走的是发布形态的
> 单 exe 分派；需要直接跑 CLI crate 时用 `cargo run -p pinfall-cli -- ...` 也一样。

桌面端数据源按扩展名选择：`--db`/`.sqlite`/`.db` 读取本地库（同一个 exe 的 CLI 写出的真实快照，
按设置里的粒度取库内对应窗口，不回算统计）；`.json` 读取单个快照。
库为空、窗口缺失或快照摘要不一致都会显式报错并退出，不会静默退回演示数据。
桌面端当前没有时间轴回放与粒度切换控件（回放/对比交给 CLI 的 `replay`/`diff`）。

不带数据路径时默认是实时模式：`pinfall-app` 用 `--internal-cli` 重新执行自身，用 app 预设
（23 个 RSS、5 秒超时、4 路并发、不重试）采集当前日窗口，写入
`%LOCALAPPDATA%\Pinfall\pinfall-live.sqlite`，成功后再打开地图；首次启动需要联网。
单个 RSS 失败会记录警告并继续使用其余来源；全部失败且没有上次成功数据时显示错误层，
不会退回演示。`--demo` 才是完全离线的演示入口。

`--live` 需要一份采集配置（JSON）：来源清单、限速、User-Agent。格式与合规说明见
[docs/sources.md](docs/sources.md)。省略 `--sources` 时依次读取 `PINFALL_SOURCES`
指定的文件、`--sources-preset` 选中的内嵌清单（`app` 或 `full`），不依赖源码树。

## 3. 仓库结构

```text
crates/
├─ pinfall-types/     契约：领域类型、HeatField schema v3、错误、确定性规则（冻结）
├─ pinfall-ingest/    S1 采集：RSS/Atom + GDELT GKG、限速、规范化、去重
├─ pinfall-geo/       S2 地理：GeoNames/Natural Earth 预处理 + 别名匹配与上卷
├─ pinfall-keywords/  S3 关键词：中英分词、TF-IDF、突增
├─ pinfall-heat/      S4 热度：五项融合、基线 z-score、状态机
├─ pinfall-mapgen/    S5 地图资产：Natural Earth → PFGRID v1 点阵
├─ pinfall-render/    S6 渲染：wgpu 实例化点阵、动效、拾取、离屏快照；纯模块可无 GPU 复用
├─ pinfall-platform/  S7 平台：置顶/点击穿透/托盘/原生对话框/单实例/动效偏好/CLI 控制台附着
├─ pinfall-app/       S7 外壳：eframe 主窗、检查器、浮窗、刷新调度、设置 v2、i18n；发布包唯一 exe
├─ pinfall-store/     S8 存储：SQLite、快照、查询、导出
├─ pinfall-pipeline/  S8 编排：采集→锚定→关键词→热度→快照
└─ pinfall-cli/       S8 命令行实现：collect/build/export/replay/diff/bench/clear（由 app 以库方式分派）
```

依赖方向严格单向：`pinfall-types` ← 全部；`ingest/geo/keywords → heat → pipeline → store → export`
（`cli` 依赖数据管线、`store` 与 `export`）；`mapgen → 资产 → render ← app`；`export → render`（纯模块，
不带 `gpu` feature）；`platform ← app`；`store/export ← app`（桌面端以只读方式读取本地快照，不经
pipeline）；`app → cli`（仅库依赖，用于单 exe 参数分派）。`app` 是唯一组合根，允许依赖 `store`/`export`
并构造具体后端；`render` 只接受 `HeatField`
与渲染输入，不依赖 `app`、`store`、`pipeline` 或任何具体后端类型。`render` 的 `gpu` feature（默认开启）
只覆盖 wgpu 相关模块，关闭后 `camera`/`scene`/`sample`/`picking`/`theme`/`anim`/`asset` 仍可用，
因此 PNG 导出复用同一份 `Theme` 与 `SceneFrame` 却不依赖 GPU。

## 4. 确定性与隐私

- 全链路 UTC，本地时区只在 UI 层出现；浮点统一量化到 4 位小数，`HashMap` 迭代序
  不参与输出，canonical JSON 的键为字典序。外部 JSON 会先在 `f64` 中拒绝超过 4 位的小数，
  再窄化为 `f32`，包括 `0.420000001` 这类窄化后看似合法的输入。RFC3339 小数秒在自定义
  窗口、文档索引和镜像文件名中保留，不会把同秒窗口合并或错收半开边界外文档。
- 快照记录 `algo_version`（四段）、`config_hash`、`digest`，读取时逐层校验；版本或配置不符
  会明确报错，拒绝把过期数据静默送进 UI。
- 没有账号、遥测或上传；`--demo` 与显式本地查看不主动联网。默认启动会运行一次
  `--live --sources-preset app`，访问配置的 HTTPS RSS 来源并发送配置的 User-Agent；
  完整 GDELT 只由显式 `--live --sources-preset full` 或 `--sources` 触发。来源站点和网络
  提供方仍能看到通常的请求元数据。
- 新闻元数据、快照与运行记录保存在本地 SQLite 和快照镜像目录；实时模式的库与日志在
  `%LOCALAPPDATA%\Pinfall\`，显式 `--db` 的库仍在指定路径。运行响应不自动写入采集缓存；
  CLI 日志达到 1 MiB 后在下次启动轮替，只留一份上一轮。数据不按时间自动删除，
  可用 `pinfall-app.exe clear --yes --db <库>` 删除当前数据库、生成镜像和日志。桌面语言设置损坏或不可读时
  恢复默认值并显示警告；保存走同目录临时文件、同步与 rename。准确路径、保留规则与删除边界见
  [docs/privacy.txt](docs/privacy.txt)。
- 主流程不含 LLM 调用，也不需要任何 API Key。

## 5. 数据来源与许可

| 来源 | 性质 | 用途 |
|---|---|---|
| RSS/Atom（人民网、中国新闻网等） | 公开订阅，正文版权归原媒体 | 只取标题/摘要/链接/时间 |
| GDELT 2.0 GKG | 开放数据，需署名 GDELT Project | 事件与地理信号 |
| GeoNames | CC BY 4.0 | 城市、行政区、别名 |
| Natural Earth | Public Domain | 国界、国家中心、地图轮廓 |

Pinfall 代码采用 `MIT OR Apache-2.0` 双许可，见 [LICENSE-MIT](LICENSE-MIT) 与
[LICENSE-APACHE](LICENSE-APACHE)。GeoNames、Natural Earth、GDELT 与 RSS 元数据的署名边界见
[NOTICE](NOTICE)；便携发布包还会携带锁定依赖图生成的 `THIRD_PARTY_INDEX.csv` 和对应许可证全文。

逐条许可、限速与合规要点见 [docs/sources.md](docs/sources.md)；地图资产来源见
[docs/map-asset.md](docs/map-asset.md)。

## 6. 文档

| 文档 | 内容 |
|---|---|
| [ARCHITECTURE.md](ARCHITECTURE.md) | 一页架构：crate 图、数据流、关键不变量（面向外部读者） |
| [docs/README.md](docs/README.md) | 文档索引与证据等级（冻结契约 / 一次性证据 / 历史证据） |
| [CHANGELOG.md](CHANGELOG.md) | 按里程碑归纳的变更记录（Unreleased，不编版本号） |
| [SECURITY.md](SECURITY.md) | 漏洞报告渠道（GitHub Security Advisories）与本地数据/网络边界 |
| [docs/contracts.md](docs/contracts.md) | 冻结契约：HeatField schema、排序/浮点/ID 规则、PFGRID v1、trait 语义 |
| [docs/design-tokens.md](docs/design-tokens.md) | 视觉令牌与配色来源 |
| [docs/sources.md](docs/sources.md) | 采集来源清单、许可、JSON 配置、GDELT 取舍 |
| [docs/map-asset.md](docs/map-asset.md) | 点阵地图资产生成与校验 |
| [docs/geo-coverage.md](docs/geo-coverage.md) | 地理覆盖硬断言的判定口径、实测统计与例外清单（61 个首府例外、62 个单格国家） |
| [docs/cli.md](docs/cli.md) | 命令行全部子命令、窗口表达式、退出码、线上模式 |
| [docs/privacy.txt](docs/privacy.txt) | 网络边界、落盘清单、保留规则、清除命令与删除边界（随包） |
| [docs/portable-quick-start.txt](docs/portable-quick-start.txt) | 无源码便携包快速开始（随包 `QUICK_START.txt`） |
| [docs/performance.md](docs/performance.md) | 性能基线：当前数字多绑定旧候选，复测状态逐条标注 |
| [docs/walkthrough.md](docs/walkthrough.md) | 阶段验收矩阵（当前）+ Windows 真机走查记录（历史证据） |
| [docs/backlog.md](docs/backlog.md) | 本机不能完成或不适合完成的事项：现状、原因、前置条件与验收标准 |
| [docs/soak-test.md](docs/soak-test.md) | 长时驻留浸泡的方法、指标与独立复核口径 |
| [docs/naming.md](docs/naming.md) | Pinfall 命名占用核查与发布前动作 |

## 7. 当前状态与已知限制

- 当前产品面（2026-12-15）：桌面端只保留「看」——点阵地图、悬停、检查器（来源/报道数、
  窗口、Top 5 关键词）、浮窗、托盘、刷新与设置；**没有** 28 天曲线、地图对比面板、桌面回放、
  GUI 导出。回放（`replay`）、两窗口差值（`diff`）与四格式导出（`export`）只在同一个 exe 的
  CLI 形态提供；发布包只有一个 `pinfall-app.exe`。阶段四**评估完成、按决策不实现**，
  壁纸/屏保/锁屏不做，决策记录见 [docs/backlog.md](docs/backlog.md) 第 15 项。
  「已完成」只表示对应能力有可复现证据，**不代表覆盖全量**：本机不可能完成或不适合完成的事项
  （Linux/macOS 构建与桌面验证、Windows ARM64、干净 VM、代码签名、真实断电、480 分钟浸泡、
  admin2/区县、61 个首府例外、62 个单格国家、`< 400 ms` 冷启动、浮窗扩展、三个不可达源、
  默认实时模式跨网络启动、单 exe 版 Windows CI 与真机视觉基线、源可用数、GUI 自动化，
  共 17 项）逐条写在 [docs/backlog.md](docs/backlog.md)，含现状、原因、前置条件与验收标准。
- 功能完成门禁（不是长时浸泡）：`cargo test --workspace --locked`、`cargo clippy --workspace
  --all-targets --locked -- -D warnings`、`cargo fmt --all -- --check`、
  `cargo run -p pinfall-mapgen -- --verify`，以及地理覆盖断言与来源配置校验。
  `.github/workflows/ci.yml` 已加 `concurrency`（同 ref 取消进行中）、`timeout-minutes`、
  显式 toolchain `1.99.1`、解包断言「包内可执行文件数量 == 1」，并保留 fmt/test/clippy/mapgen/
  双打包/哈希/verify 的既有顺序；**单 exe 版工作流已在 `windows-latest` 实跑**，
  fmt 与 workspace 测试已绿，但长期卡在 `Run Clippy`（`pinfall-platform` 两处 Windows 专属
  测试模块的未使用导入），打包与 verify 步骤因此**从未执行**；根因已修（本地提交 `d0dedf0`，
  未推送，详见 [docs/backlog.md](docs/backlog.md) §18）。
  长时浸泡只作发布后的可选观察项。
- 已打通：采集 → 规范化 → 锚定 → 关键词 → 热度 → 快照 → 导出 → 桌面渲染，
  离线与线上（`--live`）两条路径都可运行。构建会合并库内同窗口文档与本次抓取文档（按 `DocId`
  去重），桌面端右下显示完整/部分/未知三态覆盖摘要。**Linux 实跑（2026-12-15，无 cargo 运行
  Windows 能力）**：`cargo test --workspace --offline` 为 **497 个测试通过、6 个失败、
  3 个 ignored**（`pinfall-app` 用临时 `x11` feature 编译，跑完已还原）；6 个失败全部是
  `pinfall-render --test headless` 的 GPU 用例（本沙箱无 wgpu 适配器），3 个 ignored 是需要
  联网的来源/回放用例。这是 Linux 测试结论，**不是 Windows 门禁结果**；Windows 侧已有 CI
  证据：`cargo test --workspace --locked`（跳过帧时间用例）在该 runner 上通过，
  但同一 job 的 clippy 失败使打包链未执行。
- 默认体验已是实时新闻：不带数据路径启动时，GUI 先显示加载层，并用 `--internal-cli`
  重新执行自身、以 `--sources-preset app` 采集当前日窗口，成功后再打开地图；单个 RSS
  失败会跳过并记录警告，全部失败且没有上次成功数据时显示错误层，不退回演示。
  app 预设是 **23 个 RSS**（含英/法/德/西，5 秒超时、**4 路并发**、不重试、不含 GDELT），
  完整清单是 **46 个源**（45 RSS + GDELT，10 秒超时、**8 路并发**、`deadline_secs=600`）。
  M6.2 的并发采集 + 全局截止把 app 的最坏耗时压回预算内：2026-12-15 用 TEST-NET
  不可路由地址模拟全部来源失败，20 源 / 4 路实测 **25.92 秒**（旧的 8 源串行实测 40.18 秒，
  11 源串行 55.20 秒已超 45 秒）；M6.5 加到 23 源后同法实测 **30.67 秒**，仍在 45 秒内。
  M6.3 把两道时限错开：采集层 **45 秒截止**（正常路径），
  父进程 **60 秒 kill**（兜底），截止后留 ≥15 秒完成「停止未完成源 → partial 构建 → 落库」，
  不再让 kill 与截止同刻。**当前覆盖边界**：这是
  「结构性覆盖 + 明确的不可得源」，不是全球覆盖——Reuters 公开 RSS 已下线、AP 无公开 RSS；
  BBC / Guardian / Al Jazeera / DW / NYT / Le Monde / tagesschau / El País 在当前环境不可达
  但保留在清单里（重要性优先），
  运行期由 partial 逐源跳过并记录 `failed`/`timeout`/`cancelled`，
  `build` 会输出 `sources=... ok=...` 汇总；app 全部 23 个源都是 full 的子集
  （见 [docs/sources.md](docs/sources.md) §2）。
  桌面顶栏显示 **`N/M 源可用`**：数据来自 CLI 在 `--live build` 成功后写出的
  `<db>.sources.json`（结构化旁车文件，不解析子进程 stdout）。全部成功时它与新鲜度徽标
  同一弱化层级，有失败/超时/未启动时加 `⚠`、用热度高色，悬浮可看每个非成功来源的名字与
  原因；`--demo`、没有本地库、文件缺失或与当前快照对不上时**不显示数字**（视为未知），
  不会显示成「全部可用」，也不会显示 `0/M`。这个数字只描述最近一次成功写入的刷新，
  **不是来源可达性的承诺**，也不等于快照里每格的 `independent_sources`。
  默认实时库在 `%LOCALAPPDATA%\Pinfall\pinfall-live.sqlite`，首次启动需要联网。
  `--demo` 保留为完全离线的演示入口。
- 已修复并回归：国家/州 GeoHint 误锚城市、同名城市无距离约束、AI/TV 国家码噪声、
  `new/news/us` 停用词缺口、无基线误报 `erupting`、无托盘关窗无法退出、正式地图未内嵌。
  运行期窗口样式只经 eframe 视口命令写入（置顶与点击穿透），`set_transparent` 已不用；
  全仓剩余的 `unsafe` 集中在五个平台文件——`window.rs`（启动失败的错误对话框、显示器工作区探测）、
  `dialog.rs`（保存/打开对话框的 COM 封装）、`instance.rs`（单实例互斥量、主窗激活）、
  `motion.rs`（系统动画偏好）与 `console.rs`（CLI 模式附着父终端），且逐处带 SAFETY 注释。
- 数据可信度新增回归：切窗读取失败保留旧窗口与旧图并显示错误，不再用当前时刻生成
  合法外观的空数据；完整构建会把库内历史文档交给关键词基线，不再让所有 `burst` 恒为 0。
  RSS/Atom 坏条目会带索引显式报错，不再静默丢弃；地点集中度使用真实局部词频；
  超过 4 位的外部 JSON 浮点在窄化前拒绝。
  八个固定 GDELT 日窗口在旧候选 `heat-0.3.0+geo-0.2.0+kw-0.2.0`（2026-12-12，schema v2 时代）
  上的非零 burst 为 `0/176/190/160/182/171/173/187`，首日冷启动为 0。**这些数字只属于该旧候选**，
  当前算法/schema 重建后必须重新测量，不能沿用。当前候选还启用了同源同标题去重，
  因此文档数、部分地点、历史 z-score 与状态不能和旧候选直接等同；逐窗口数据与对比边界见
  [docs/walkthrough.md](docs/walkthrough.md) §3.2（历史证据）。这证明历史通路已产生真实结果，
  **不等于完整 28 日基线或全部关键词精度已验收**。
- 已知待打磨项：小城市排名必须逐条回到原文判断，不能仅凭人口排名剔除；英文关键词
  已改为「词干统计、表层词形展示」，但词干合并本身仍会把 `busy` 与 `business`
  归为同一条。关键词排序已用 939 篇真实语料量过两种改法（子线性 TF 会抬高稀有词、
  按地点特异性加权对 463 个格几乎无差别），因此本轮不调权重，改为用
  `cargo test -p pinfall-keywords --test real_corpus` 固化现状；详见
  [docs/walkthrough.md](docs/walkthrough.md) §5.6。
- 桌面历史预读通过 `load_many` 让一批窗口共享一个私有 SQLite 副本，不再每窗复制一次；
  主动单窗读取仍逐次刷新。损坏或不可读的语言设置不再阻止启动，设置保存采用原子替换。
- 真机走查已实测以下项目（**历史证据，全部绑定 2026-12-12 的双 exe 旧候选**，记录见
  [docs/walkthrough.md](docs/walkthrough.md) §1–§8）：单库多窗口回放、日/周/月三粒度切换、
  浮窗独立窗口及其 `WS_EX_TOPMOST` 置顶标志与位置记忆、非管理员干净启动、
  `--db` 显式错误（坏库/空库/不支持的扩展名/不存在的路径）、托盘右键菜单全部命令
  （隐藏/显示、置顶、点击穿透、退出）及对应 Win32 样式回读。但这些控件并不都在当前版本里：
  回放与粒度切换、地图对比、桌面导出已在后续里程碑从桌面端移除（改为 CLI），
  三档尺寸、窗口透明与「桌面能力」灰色禁用项也已在 2026-12-12 产品面收敛中删除；
  旧记录只作历史证据保留（[docs/walkthrough.md](docs/walkthrough.md) §8）。
  **单实例、托盘健康、减少动画、打开本地库、刷新调度与设置 v2 的 Windows 行为尚未真机验证**，
  只有单元测试覆盖。该列表以外未验证：多显示器与混合 DPI、其他 GPU/驱动组合、
  只读 ACL 与只读介质、真实断电与父目录持久化，见 [docs/walkthrough.md](docs/walkthrough.md) §7。
- 平台范围：**唯一有真机 GUI 证据的平台是 Windows x86_64**（截止 2026-12-12 的旧候选，
  见 [docs/walkthrough.md](docs/walkthrough.md) §1–§8 的历史记录；单 exe 版的 Windows 真机与
  视觉基线待 Windows CI/真机补）。Linux 只在开发沙箱内验证到「能编译并跑测试」：app 需要临时
  打开 eframe 的 `x11` feature，`cargo test --workspace` 有 497 通过 / 6 失败（无 wgpu 适配器）/
  3 ignored，**没有窗口、托盘、对话框等桌面行为验证**，不构成 Linux 支持声明。
  macOS 与 Windows ARM64 未验证——`cargo check --target aarch64-pc-windows-msvc` 会卡在
  `zstd-sys` / `libsqlite3-sys` 的 C 代码编译（缺目标平台 MSVC 头文件），
  这是工具链缺口，不是 Rust 层不兼容。三者的前置条件与验收标准见
  [docs/backlog.md](docs/backlog.md) 第 1、2、3 项。
- 未验证项：8 小时（480 分钟）连续驻留**未验证**；单 exe 版既没有 Windows 真机证据，
  也没有对应的远端 CI run 与干净 VM 证据（以下浸泡/走查数字都绑定 2026-12-12 的双 exe 旧候选，
  只作历史记录，不能转写成当前包结论）。旧候选在 2026-12-12 07:42:18 +08:00
  启动的浸泡于 5006.801 秒时提前退出，只有 84 个样本，不计为通过；历史记录中原始证据曾位于
  `dist/package-verification-final/soak-480-final/`。当前候选已于 2026-12-12 10:54:33 +08:00
  通过 Windows 任务计划程序重新启动采样，但该任务在 242.398 秒、5 个样本处以
  `0xC000013A` 停止，没有完成摘要。历史记录中原始目录曾位于
  `dist/release-candidate-20261212/soak-480/`；
  当前没有跑满的 480 分钟证据，仍需重跑，不能声明“已验证”。本轮 60 分钟 smoke 已执行但
  **FAIL / 未完成**：固定二进制在 3,350.061 秒（55 分 50 秒）提前退出，且 CPU 中位数 1.024%
  与句柄漂移 +29 超阈值；证据为 `%TEMP%\pinfall-soak-smoke-60-20261212-1505\summary.json`。
  方法与指标见 [docs/soak-test.md](docs/soak-test.md)，60 分钟不能外推为 8 小时结论；
  该长时浸泡**不是功能完成门禁**，只是发布后的可选观察项，待办见
  [docs/backlog.md](docs/backlog.md) 第 7 项。
  上面提到的 `dist/package-verification-final/soak-480-final/` 与
  `dist/release-candidate-20261212/soak-480/` 已在 2026-12-12 空间回收中删除，
  路径只作历史记录，不能再按路径查找原始证据。
- 明确暂不做：AI 摘要与问答、全文抓取、账号与云同步、3D 地球、壁纸/屏保层
  （理由与重启前置条件见 [docs/backlog.md](docs/backlog.md) 第 15 项）、
  强制锁屏、付费内容访问。

## 8. 便携发布包

```powershell
pwsh scripts/package-windows.ps1
```

脚本使用 `--locked` 和 `+crt-static` 构建 release 的唯一可执行文件 `pinfall-app.exe`
（CLI 以库依赖链进同一 exe），并直接解析它的 PE 导入表，
硬失败拒绝动态 MSVC/UCRT 运行库家族（含 `VCRUNTIME*`、`MSVCP*`、`MSVCR*`、`UCRTBASE` 与
`api-ms-win-crt-*`），因此便携包不要求另装 Visual C++ Redistributable。脚本校验复制前后
二进制摘要，按 `-p pinfall-app` 收集实际进入该二进制的依赖许可与字体通知，并显式复验 regex-syntax 的
Unicode、rust-stemmers 的 Snowball、tracing-core 的 spin 嵌套许可及索引路径；同时复制、复验
`PRIVACY.txt` 和 `QUICK_START.txt`。脚本同时校验 PE 子系统：唯一的 `pinfall-app.exe` 必须为
Windows GUI（2），防止发布包重新带回启动黑窗。
许可文本或补充映射缺失会硬失败。ZIP 按固定顺序和固定条目时间流式生成，同一输入重复
打包应得到相同字节，并生成、复验 `dist/pinfall-windows-x86_64.zip.sha256`。CI 定义见
[.github/workflows/ci.yml](.github/workflows/ci.yml)，包含干净检出后的测试、静态检查、
地图资产验证、双打包逐字节比较、独立摘要复验，以及解包后的许可索引、PE 导入、隔离离线构建、
四种导出和完整 clear/幂等复验，并断言解包后包内可执行文件数量恰好为 1；通过这些检查后才上传构件。
工作流带 `concurrency`（同 ref 取消进行中）与 `timeout-minutes`，toolchain 显式固定 `1.99.1`。
历史双 exe 版曾在 `windows-latest` 全绿（run
<https://github.com/31i45/pinfall/actions/runs/49339935566>，提交 `783c77e`），但那份 run
验证的是两个 exe 的旧布局，**不能当作单 exe 包的 CI 结论**。单 exe 版工作流已在
`windows-latest` 实跑：fmt 与 workspace 测试通过，`Run Clippy` 长期失败（两处 Windows 专属
测试模块的未使用导入），因此打包与 `verify-package.ps1` 从未执行；根因已修（本地 `d0dedf0`，
未推送），见 [docs/backlog.md](docs/backlog.md) §18。

`pinfall-app.exe` 使用 Windows GUI 子系统，双击或从资源管理器启动不会出现 PowerShell/
控制台黑窗；**同一个 exe 也是 CLI**：把子命令写在参数里（例如
`pinfall-app.exe build --window day --db data\pinfall.sqlite`）就以 CLI 方式运行，
在终端里会 `AttachConsole` 到父控制台，退出码与输出与独立 CLI 一致。默认实时模式
用 `--internal-cli` 重新执行自身采集，**不再要求**同目录存在第二个 exe。

本机对双 exe 版本连续两次打包的历史记录（19,345,193 字节、ZIP SHA256
`6291de49cab2bb7cb869023931b769eeacf3950b2d053056d6671f540326d438`）只适用于旧布局；
单 exe 版本的字节数、ZIP 与实际资产的 SHA256 尚未在本轮生成，留给 CI 打包后回填，
这里不预填猜测值。

公开仓库为 <https://github.com/31i45/pinfall>。首个已落地的公开发布为 tag `v0.1.2`，标记为
pre-release（未签名）：Release 地址 <https://github.com/31i45/pinfall/releases/tag/v0.1.2>，
发布 run <https://github.com/31i45/pinfall/actions/runs/49349924420>。
`.github/workflows/release.yml` 复用 CI 的测试、Clippy、地图资产校验、双打包与独立包复验，
然后发布便携 ZIP、唯一的 `pinfall-app.exe`、`.sha256` 与 `SHA256SUMS.txt`；上传后 workflow 会重新下载
逐项复核哈希与 PE 子系统。远端资产哈希以 Release 的 `SHA256SUMS.txt` 为准；单 exe 布局的
新值由 CI 打包后生成，本文件不预填：

**包版本**：`[workspace.package].version` 当前是 **0.2.0**（2026-12-15 从 0.1.0 升上来），
`release.yml` 的 tag 校验要求 tag 等于 `v{version}`，所以下一个 tag 应为 `v0.2.0`。
包版本与 `AlgoVersion` 四段串是两件事，算法版本仍是
`heat-0.4.0+geo-0.3.0+kw-0.3.0+src-0.1.0`。

| 资产 | SHA256 |
|---|---|
| `pinfall-windows-x86_64.zip` | 以 Release 的 `SHA256SUMS.txt` 为准 |
| `pinfall-app.exe` | 以 Release 的 `SHA256SUMS.txt` 为准 |

历史 tag `v0.1.2` 的发布物仍是双 exe 布局（`pinfall-app.exe` + `pinfall-cli.exe`），
其哈希属于旧布局，不能与单 exe 包混用。PE 子系统检查现在只针对唯一的 `pinfall-app.exe`
（必须为 2/GUI）；CLI 能力由参数分派提供，不再有控制台 exe 的子系统断言。远端构建环境与本机不同，
因此远端哈希不同于本机历史打包哈希，属预期，不冒充逐字节相同。第二次打包会复用编译缓存，
因此这里证明的是同一构建输出的重复打包一致性，不冒充两次独立干净编译字节一致。解包后的许可、
PE 导入、隔离离线 CLI、GUI/故障/WAL 与短时性能证据见 [docs/walkthrough.md](docs/walkthrough.md)
§4.3、§6.2 和 [docs/performance.md](docs/performance.md) 第 0 节；这些本机证据不冒充干净 VM
或远端 CI 验收。

**当前包尚未进行 Authenticode 代码签名。** SHA256 只能发现下载或复制后的内容变化，
不能证明发布者身份；Windows SmartScreen 可能提示未知发布者。公开正式发布仍需使用受控
证书签名并验证签名链，不能把本轮哈希校验当成签名已完成。证书、时间戳与签名后重新验收的
前置条件见 [docs/backlog.md](docs/backlog.md) 第 4 项。

## 9. 开发门禁

```powershell
$env:CARGO_TARGET_DIR = "target"   # 并行会话各用独立目录
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
```

在无显示服务器的 Linux 沙箱里编译 `pinfall-app` 需要临时给 `eframe` 打开 `x11` feature
（不提交该改动）；无 wgpu 适配器时 `pinfall-render` 的 headless 帧时间用例会失败，
这是环境限制而不是代码回归。

`assets/` 下的地名库与地图资产是预处理的二进制产物，生成方式见
[docs/map-asset.md](docs/map-asset.md) 与 `cargo run -p pinfall-geo --bin geo-prep -- --help`。
release 构建会拒绝缺失或为空的地名库，不再静默嵌入空数据。只有从零引导 `geo-prep`
自身的 release 构建才需要临时设置 `PINFALL_GAZETTEER_BOOTSTRAP=1`；生成正式资产后必须
移除该变量，再构建发布包。
