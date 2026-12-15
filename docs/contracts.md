# Pinfall 契约 v2（S0 冻结）

> 本文件是 8 个并行会话的唯一公共前提。任何修改都必须走文末「契约变更流程」，由 S0 会话执行。

## 1. 冻结规则

1. `crates/pinfall-types/`、根 `Cargo.toml`、`Cargo.lock`、`assets/theme.v1.json`、`assets/heat.config.v1.json`、`fixtures/heatfield.sample.json`、`fixtures/world.grid.sample.bin` 为**只读共享契约**。
2. 并行会话只能在归属 crate 内新增文件；所需依赖已全部写入 `[workspace.dependencies]`，直接 `dep.workspace = true` 引用，**不得指定版本、不得新增依赖**。
3. 依赖方向严格单向：`pinfall-types` ← 其他全部；`ingest/geo/keywords → heat → pipeline → store → export`（`cli` 依赖数据管线、`store` 与 `export`）；`mapgen → 资产文件 → render ← app`；`platform ← app`；`store/export ← app`（桌面端只读快照，不引入 pipeline）。禁止反向或环状引用。
4. `app` 是唯一组合根：允许依赖 `store`、`export`、`render`、`platform`，并负责构造具体后端；`render` 不得依赖 `app`、`store` 或 `pipeline`；`pipeline` 不得依赖 `app` 或 `render`。UI 取数与渲染之间只传 `HeatField`/渲染输入。
5. 采集层禁止引入 async 运行时（`tokio` 等），统一 `ureq` 同步 HTTP。
6. 失败必须显式返回错误：网络、解析、数据缺失、版本不符都不得静默降级、不得伪造数据。

## 2. 模块索引（`pinfall-types`）

| 模块 | 内容 |
|---|---|
| `ids` | `DocId`、`SourceId`、`CountryCode`、`CityId`、`PlaceId` |
| `lang` | `Lang`（Zh/En/Unknown）与脚本判定 |
| `time` | `Granularity`、`Window`（UTC、左闭右开） |
| `text` | `nfc`、`collapse_whitespace`、`normalize_title` |
| `item` | `RawItem`、`NormalizedDocument`、`PlaceMention`、`AnchoredDocument`、`AnchorMethod`、`GeoHint` |
| `keyword` | `KeywordSummary`、`KeywordSet` |
| `heat` | `HeatField`、`HeatCell`、`Breakdown`、`Baseline`、`HeatInput`、`HotState`、`Trend`、排序函数 |
| `grid` | `GridAsset`、`GridLevel`、`GridMeta`、`CellKind`、PFGRID v1 编解码 |
| `config` | `HeatConfig`、`HeatWeights`、`StateThresholds`、`KeywordConfig` |
| `algo` | `AlgoVersion` 与三层版本常量 |
| `canonical` | `round4`、`is_quantized`、`to_canonical_json(_pretty)`、`canonical_digest`、`assert_canonical`、`serde_f32_4dp` |
| `traits` | `Source`、`PlaceAnchorer`、`KeywordExtractor`、`HeatEngine`、`HeatFieldSource` |

## 3. HeatField schema v2

```rust
pub struct HeatField {
    pub schema: u16,                 // 恒为 2
    pub algo_version: String,        // "heat-<v>+geo-<v>+kw-<v>"
    pub window: Window,              // start_utc < end_utc，全 UTC
    pub generated_at: DateTime<Utc>,
    pub cells: Vec<HeatCell>,        // 按 cmp_cells 升序（即热度降序）
    pub keywords: Vec<KeywordSummary>,
}

pub struct HeatCell {
    pub place: PlaceId,              // Country(ISO2) | City(GeonameId)
    pub name_en: String, pub name_zh: String,
    pub lat: f32, pub lon: f32,      // 4 位小数
    pub heat: f32,                   // 0..=1，窗口内归一化
    pub breakdown: Breakdown,
    pub top_keywords: Vec<u32>,      // 下标指向 HeatField::keywords
    pub state: HotState, pub trend: Trend,
    pub doc_count: u32, pub independent_sources: u16,
}
```

### 3.1 校验规则（`HeatField::validate`，全部为硬失败）

- `schema == 2`，否则 `Error::UnsupportedSchema`。schema v2 新增 `HotState::Unknown`（JSON 为
  `unknown`），旧 v1 读取器无法识别该枚举，因此**任何 v1 快照都必须由 v2 读取侧明确返回
  `Error::UnsupportedSchema { found: 1, supported: 2 }`**，不得按 v2 接收或静默迁移。
- 窗口合法（`start < end`），`algo_version` 必须能由 `AlgoVersion::parse` 解析为
  `heat-<v>+geo-<v>+kw-<v>`（三层版本齐全、顺序固定、无多余段）。
- `heat` 与 `breakdown.{coverage,sources,velocity,recency,concentration}` ∈ `[0,1]`。
- `lat` ∈ `[-90,90]`、`lon` ∈ `[-180,180]`、`breakdown.concentration_raw ≥ 0`、`velocity_z` 有限且已量化。
- 所有浮点必须已量化到 4 位小数，否则 `Error::NotQuantized`。外部 JSON 反序列化先在
  `f64` 中验证精度，再窄化为 `f32`；即使多余精度小于该数量级的 `f32` 分辨率（例如
  `0.420000001`）也必须拒绝，不得先舍入成合法值后通过校验。
- `name_en` 非空，`doc_count ≥ 1`。
- `top_keywords` 下标必须落在 `keywords` 范围内且不得重复。
- `independent_sources` 是窗口内该地点的独立 `PublisherId` 数；仅 legacy 文档缺少发布者时才回退
  规范化 URL 的 host，统计期不得重新解析 URL；`doc_count` 仍按文档数。
- `cells` 满足 `cmp_cells` 非降序且不得出现重复 `PlaceId`，`keywords` 满足 `cmp_keywords` 非降序，否则 `Error::NotCanonical`。
- 关键词：`term` 非空、`df ≥ 1`、`tf ≥ df`、`tf_idf ≥ 0`、`burst ≥ 0`，`places` 按 `PlaceId` 升序且去重。
  `term` 是**展示词项**：中文为原词，英文为窗口内出现次数最多的表层词形（并列取字典序最小），
  短语按逐词表层词形拼接；去重与排序的词干口径由 S3 内部保证，不出现在契约字段中。
- 空输入返回**合法空场**（`cells: []`），不是错误。

### 3.2 确定性规则

1. 浮点一律 `f32`，写入前用 `quantize`/`round4` 量化到 4 位小数；序列化用 `serde_f32_4dp`（先升 f64 再量化，文本形如 `35.6895`）。
2. 排序：`cells` 按 `cmp_cells`（热度降序 → `PlaceId` 稳定序）；`keywords` 按 `cmp_keywords`（TF-IDF 降序 → 突增降序 → 词项目字典序）。
3. 任何 `HashMap` 迭代序都不得参与输出；需要键值容器时用 `BTreeMap` 或已排序 `Vec`（`Baseline::per_place` 即 `Vec<(PlaceId, PlaceBaseline)>`）。
4. `DocId = SHA256(canonical_url)` 前 16 字节，小写 hex 表示；URL 规范化由 S1 负责。规范化只接受
   `http`/`https` 并统一写为 `https`，主机名小写、去掉 `www.`/末尾点/默认端口，去掉 fragment；
   只剥离跨站通用跟踪参数（`utm_*`、`fbclid`、`gclid` 等），`cid`/`source`/`from` 等可能承载语义的
   参数保留。规范化规则一旦变化就会改变 `DocId`，**旧库必须重建，禁止新旧 ID 静默混用**。
5. 发布者身份 `PublisherId` 是稳定域名：小写、IDN 转 punycode、去掉 `www.`、文本长度 ≤ 253。
   `SourceId` 保持采集通道语义（`bbc.rss`、`gdelt.gkg`），不得改成域名。`Deduper` 的标题键为
   `(PublisherId, title fingerprint)`：跨发布者保留同题报道，同一发布者跨通道同题合并；`DocId`
   仍全局唯一。缺失发布者时回退规范化 URL 的 host，不在统计期二次解析。
6. 入库与计算全 UTC；RFC3339 输入的小数秒必须保留。新文档索引使用固定九位小数；读取 schema v1
   旧整秒索引时，SQL 只按起止所在秒做索引粗筛，最终以 `normalized_json` 保留的原始发布时间执行
   精确半开窗口比较，因此旧索引曾被截断的小数秒也不会改变窗口归属。本地时区只在 UI 层出现。
7. `published_at` 首见即冻结：`documents` 行首次写入后不再覆盖，窗口归属只看它。`time_quality`
   表示时间来源：GDELT 优先 `V2ExtrasXML` 的 `<PAGE_PRECISEPUBTIMESTAMP>`（`PreciselyPublished`），
   缺失回退批次 `DATE`（`BatchOnly`）；RSS 有时刻为 `PreciselyPublished`，只给出日期
   （解析为 `00:00:00`）为 `DayOnly`，完全缺失为 `BatchOnly`。`--live` 只构建已闭合窗口，进行中窗口不写快照、不进基线。
8. canonical JSON：`serde_json` 默认 `Map`（BTreeMap）→ 对象键字典序。**禁止启用 `serde_json/preserve_order`**，否则字节级可复现失效。
9. 快照与导出的字节由 `to_canonical_json(_pretty)` 产生；`canonical_digest` 作为配置/快照指纹。

### 3.3 状态、文案与单位

- `HotState::Unknown` 表示基线不足，中文 UI 为“基线不足”，英文为“No baseline”；不得把它当作
  `Sustained`，渲染采用无爆发的静态样态。
- `samples == 0` 一律判为 `Unknown`，与 top-k 成员关系及 z-score 无关。
- 已有基线但 `samples < sustained_windows` 且 `|z| < heat_z` 时判为 `Unknown`，该检查先于
  `Migrated`；达到 `fade_z`/`erupt_z` 的强证据仍分别判为 `Fading`/`Erupting`，其余有足够统计
  证据的 `Heating`/`Cooling`/`Migrated` 规则不变。
- 热度 `heat` 是窗口内 min-max 归一化结果，只用于视觉表达，不跨窗口比较；跨窗口比较用 `breakdown.velocity_z`。
- `HeatCell.name_zh` 缺失时不得留空占位符，由地理层提供回退译名；`name_en` 必须存在。

## 4. 关键词与中间结构

```rust
pub struct KeywordSummary { term, lang, tf, df, tf_idf, burst, places }
pub struct KeywordSet { window, keywords, place_tf }
```

- `KeywordSet.keywords` 由 S3 按 `cmp_keywords` 排好序；S4 直接把 `KeywordSet.keywords` 放进 `HeatField.keywords`，不得重排成其他规则。
- `places` 用于检查器展示「该词出现在哪些地点」，按 `PlaceId` 升序去重。
- `place_tf` 是流水线与离线夹具使用的中间统计：外层下标与 `keywords` 对齐，内层是当前窗口内
  逐地点 TF，按 `PlaceId` 升序；历史基线文档不得计入。它不进入 `HeatField` JSON。
  S4 的 `concentration_raw` 使用这些局部词频的 Top1 占比；缺少局部统计时才退回来源集中度，
  禁止用关键词全局 TF 冒充地点局部 TF。

文档流：

```text
RawItem            (S1 采集：原始 URL/标题/时间/语言提示/publisher?/time_quality/geo_hints)
  → NormalizedDocument (S1 规范化：canonical_url、DocId、发布者、NFC 标题、UTC 时间、time_quality、Lang)
  → AnchoredDocument   (S2 锚定：places: Vec<PlaceMention>，按置信度降序、PlaceId 稳定序)
  → KeywordSet         (S3 统计)
  → HeatField          (S4 计算)
  → 快照               (S8 持久化)
```

`AnchorMethod::base_confidence`：`GeoHint 0.95 / ExactAlias 0.90 / OfficialTranslation 0.85 / PartialMatch 0.60 / CountryRollup 0.40`。最终置信度 `< 0.5` 必须上卷到国家层级并置 `rolled_up = true`，禁止伪造精确城市。

## 5. Trait 语义

| Trait | 实现方 | 约定 |
|---|---|---|
| `Source::fetch(since, limit)` | S1 | 返回自 `since` 起的条目；失败返回错误，不返回半成品；同一时刻同一输入应返回同序结果 |
| `Source::fetch_window(window, limit)` | S1 | 先按 `[start, end)` 过滤，再限量；无时间条目交给构建阶段显式排除；可覆盖实现以聚合并校验完整底层窗口 |
| `PlaceAnchorer::anchor(doc)` | S2 | 纯函数式，无网络；同一文档重复调用结果一致 |
| `KeywordExtractor::extract(docs, window)` | S3 | 输出已按规范排序的 `KeywordSet` |
| `HeatEngine::compute(input, config)` | S4 | 纯计算，无 IO；同一输入必须字节级一致 |
| `HeatFieldSource::load(window)` | S8 | UI 单窗口取数入口；版本或指纹不符必须报错 |
| `HeatFieldSource::load_many(windows)` | S8 | 按输入顺序返回一一对应的结果；默认逐窗调用 `load`，后端可覆盖为共享一次只读快照的批读，不得省略错误或改变顺序 |

`app` 是唯一组合根，可以依赖 `store`/`export` 并构造具体后端；`render` **只能**依赖 `HeatField` 与渲染输入，
不得依赖 `app`、`pipeline`、`store` 或任何具体后端类型。UI 单窗口取数统一走 `HeatFieldSource`。

> 现状说明：`pipeline → store` 仍是既有编排方向（`baseline_from_store`、`build_and_store` 的持久化）。
> 若要进一步收敛为「`pipeline` 不依赖 `store`」，需要把快照持久化拆到独立编排层，属 M2 架构决策，本版本未实施。

### 5.1 快照持久化与恢复

- `documents` 在 schema v2 增 `publisher_id`、`time_quality` 与 `documents_by_publisher` 索引；
  迁移幂等。`publisher_id` 为空的旧行按 legacy 处理：可按 `DocId` 读取，但不得参与构建、基线或
  窗口统计，旧库需要按新规范化规则重建。

- SQLite `snapshots.canonical_json` 是镜像恢复的唯一 canonical 来源；镜像文件必须是该文本加一个换行。
  默认镜像目录为数据库父目录下 `snapshots/<完整数据库文件名>/`，同目录不同数据库不得共享恢复意图；
  `StoreSettings.snapshot_dir` 的显式自定义路径属于调用方责任。
- 一次构建的 `documents`、`snapshots`、`keywords`、`snapshot_sources`、`places` 与成功 `runs`
  在同一 SQLite 事务提交。镜像读取、持久意图写入、rename 和该事务由 `BEGIN IMMEDIATE`
  跨连接串行；不允许先替换镜像再在事务外读取旧镜像。
- 每库独立镜像目录的 `.mirror-intent` 在镜像 rename 前原子持久化，成功后保留并可幂等重放。
  可写打开和后续提交都必须先对账：库内有快照则恢复其 canonical 字节，无快照则删除孤儿镜像。
- 新构建若回滚，必须继承旧意图中本事务曾尝试恢复的运行 ID；重开后继续恢复，
  不得因覆盖意图或后续回滚让运行永久停在 `running`。只有意图内且仍为 `running` 的记录可转失败，
  已成功/已失败记录不得被 `fail_run` 覆盖。
- 普通写库错误必须显式回滚并恢复旧镜像；原始错误、SQLite 回滚错误、镜像补偿错误及
  `fail_run` 二次错误均不得相互覆盖。恢复失败时保留意图，禁止静默删除或伪造成功。
- 上述保证不包括突然断电后的目录项持久化；父目录 `fsync` 与掉电故障注入仍需独立证据。

## 6. PFGRID v1 点阵资产

### 6.1 布局（全部小端）

```text
header(12B)  : magic(8B) = "PFGRID\0\0" | u16 version = 1 | u8 level_count | u8 reserved = 0
level table  : level_count × entry(16B)
entry(16B)   : u16 width | u16 height | u16 cell_deg_milli | u16 reserved = 0
               | u32 offset | u32 len
payload      : land_bitset(ceil(width*height/8)) ++ country_idx(width*height, u8)
```

- 投影：等距圆柱（`lon ∈ [-180,180]`，`lat ∈ [-90,90]`），方格等宽，`cell_deg_milli = 1000` 表示 1°。
- `country_idx`：`0` = 海洋，`1` = 陆地无国家，`2..=251` = 国家表下标 + 2（`COUNTRY_BASE = 2`）。
- 位图末端多余位必须为 0；`country_idx` 与陆地位必须一致，否则 `Error::GridCorrupt`。
- 同一文件内不得出现重复 `cell_deg_milli`；档位顺序即文件顺序，`encode(decode(x)) == x`。
- 坐标映射：`x = floor((lon+180)/cell_deg)`，`y = floor((90-lat)/cell_deg)`；`cell_center` 取格中心。
- 读取方按显示像素宽度用 `GridAsset::level_for_width(pixel_width)` 选档：横向格数不超过像素宽度的最细档。

### 6.2 sidecar

`assets/world.grid.v1.meta.json`（S5 产出）：`{version, projection, source, license, levels[{cell_deg_milli,width,height}], countries[ISO2...]}`。

## 7. 设计令牌与热度配置

- `assets/theme.v1.json`：颜色、点径、间距、圆角、字号、动效时长与缓动。`render` 与 `app` 只读该文件，**禁止硬编码色值**。字段说明见 `docs/design-tokens.md`。
- `assets/heat.config.v1.json`：权重、基线天数、半衰期比例、状态阈值、关键词参数。通过 `HeatConfig::load_embedded()` 读取并校验；权重和必须为 1（容差 0.001），阈值必须满足 `fade_z < heat_z < erupt_z`。

## 8. 各会话最小验证

```powershell
$env:CARGO_TARGET_DIR = "d:\VSCode\Pinfall\target\s1"   # 每会话独立，避免等锁
cargo test -p pinfall-ingest
cargo clippy -p pinfall-ingest --all-targets -- -D warnings
cargo fmt -p pinfall-ingest -- --check
```

全部 crate：

```powershell
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
```

## 9. 契约变更流程

1. 在并行会话中发现契约不足（字段、trait、资产格式、配置项）。
2. 不要直接改 `pinfall-types`；写出「问题 + 建议改动 + 影响面 + 需要同步的金样」。
3. 由 S0 会话执行：改类型 → 升 `algo`/`schema` 相关版本常量 → 重跑 `cargo run -p pinfall-types --example gen_fixtures` → `cargo test --workspace` → 提交。
4. 变更提交后其他会话 `git pull` 本地即可（同一工作区，无需远端）。
