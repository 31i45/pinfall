# Pinfall 契约 v3（S0 冻结）

> 本文件是 8 个并行会话的唯一公共前提。任何修改都必须走文末「契约变更流程」，由 S0 会话执行。
>
> **v3 迁移（M2.2）**：`HeatField` 升 `SCHEMA_VERSION=3`，`AlgoVersion` 增第四段 `src`，热度配置升
> `schema=2`。v2 及更早的快照、三段算法版本、v1 配置都必须被显式拒绝；旧库必须重建。

## 1. 冻结规则

1. `crates/pinfall-types/`、根 `Cargo.toml`、`Cargo.lock`、`assets/theme.v1.json`、`assets/heat.config.v2.json`、
   `fixtures/heatfield.v3.sample.json`、`fixtures/world.grid.sample.bin` 为**只读共享契约**。
   `assets/heat.config.v1.json` 与 `fixtures/heatfield.sample.json` 保留为**显式拒绝用例**，不得修改、不得手工编辑。
2. 并行会话只能在归属 crate 内新增文件；所需依赖已全部写入 `[workspace.dependencies]`，直接 `dep.workspace = true` 引用，**不得指定版本、不得新增依赖**。
3. 依赖方向严格单向：`pinfall-types` ← 其他全部；`ingest/geo/keywords → heat → pipeline → store → export`（`cli` 依赖数据管线、`store` 与 `export`）；`mapgen → 资产文件 → render ← app`；`export → render（pure，不带 gpu）`；`platform ← app`；`store ← app`（桌面端只读快照，不引入 pipeline）；`app → cli`（**仅库依赖**，用于单 exe 参数分派；app 不直接调用导出）。禁止反向或环状引用。
4. `app` 是唯一组合根：允许依赖 `store`、`render`、`platform` 与 `cli`（单 exe 分派），并负责构造具体后端；`render` 不得依赖 `app`、`store` 或 `pipeline`；`pipeline` 不得依赖 `app` 或 `render`。UI 取数与渲染之间只传 `HeatField`/渲染输入。桌面端不提供导出入口（`pinfall-export` 只随 `cli` 链接；`app` 依赖 `cli` 只是为了让同一个 exe 也能作为 CLI 运行）。
5. 采集层禁止引入 async 运行时（`tokio` 等），统一 `ureq` 同步 HTTP。
6. 失败必须显式返回错误：网络、解析、数据缺失、版本不符都不得静默降级、不得伪造数据。
7. 不新增第三方依赖；四段算法版本、schema v3 与配置 schema 2 的迁移不得引入新的序列化或统计依赖。

## 2. 模块索引（`pinfall-types`）

| 模块 | 内容 |
|---|---|
| `ids` | `DocId`、`SourceId`、`PublisherId`、`CountryCode`、`CityId`、`PlaceId` |
| `lang` | `Lang`（Zh/En/Fr/De/Es/Unknown）与脚本判定（只分汉字/拉丁，不猜语种） |
| `time` | `Granularity`、`Window`（UTC、左闭右开） |
| `text` | `nfc`、`collapse_whitespace`、`normalize_title` |
| `item` | `RawItem`、`NormalizedDocument`、`TimeQuality`、`PlaceMention`（含 `country_conflict`）、`AnchoredDocument`、`AnchorMethod`、`GeoHint`（含 `country`） |
| `keyword` | `KeywordSummary`、`KeywordSet` |
| `heat` | `HeatField`、`HeatCell`、`Breakdown`、`CellBaseline`、`StateBasis`、`Normalization`、`ComponentKey`、`Provenance`、`Baseline`、`HeatInput`、`HotState`、`Trend`、排序函数 |
| `grid` | `GridAsset`、`GridLevel`、`GridMeta`、`CellKind`、PFGRID v1 编解码 |
| `config` | `HeatConfig`、`HeatWeights`、`StateThresholds`、`KeywordConfig`、`GranularityWindows`、`NormalizationConfig` |
| `algo` | `AlgoVersion` 与四层版本常量 |
| `canonical` | `round4`、`is_quantized`、`to_canonical_json(_pretty)`、`canonical_digest`、`assert_canonical`、`serde_f32_4dp` |
| `traits` | `Source`、`PlaceAnchorer`、`KeywordExtractor`、`HeatEngine`、`HeatFieldSource` |

## 3. HeatField schema v3

```rust
pub struct HeatField {
    pub schema: u16,                 // 恒为 3
    pub algo_version: String,        // "heat-<v>+geo-<v>+kw-<v>+src-<v>"
    pub window: Window,              // start_utc < end_utc，全 UTC
    pub generated_at: DateTime<Utc>,
    pub provenance: Provenance,      // 输入证据
    pub cells: Vec<HeatCell>,        // 按 cmp_cells 升序（即热度降序）
    pub keywords: Vec<KeywordSummary>,
}

pub struct Provenance {
    pub input_documents: u32,        // 进入热度计算的窗口内文档数（合并、去重后）
    pub publishers: u32,             // 这些文档的独立发布者数
    pub unanchored_documents: u32,   // 未锚定到任何地点的文档数
    pub deduplicated_documents: u32, // 规范化阶段丢弃的重复文档数
    pub gdelt_batches_observed: u32,
    pub gdelt_batches_expected: Option<u32>, // None = 不可判定
    pub normalization: Normalization,        // minmax | rank | log
    pub time_quality: TimeQualityDistribution,
    pub baseline_windows: u32,               // 实际参与基线的历史窗口数
    pub min_history_windows: u32,            // 统计显著所需最小历史窗口数
    pub sustained_windows_reachable: bool,   // false = Sustained 不可达
}

pub struct HeatCell {
    pub place: PlaceId,              // Country(ISO2) | City(GeonameId)
    pub name_en: String, pub name_zh: String,
    pub lat: f32, pub lon: f32,      // 4 位小数
    pub heat: f32,                   // 0..=1，窗口内归一化，仅用于展示
    pub raw_score: f32,              // 按 doc_count 落地的绝对强度，跨窗口可比
    pub breakdown: Breakdown,
    pub baseline: CellBaseline,      // 逐地点基线证据
    pub degenerate_components: Vec<ComponentKey>, // 窗口内全同的分项
    pub top_keywords: Vec<u32>,      // 下标指向 HeatField::keywords
    pub state: HotState, pub trend: Trend,
    pub doc_count: u32, pub independent_sources: u16,
}

pub struct CellBaseline {
    pub windows: u32, pub zero_windows: u32,
    pub mean_coverage: f32, pub std_coverage: f32,
    pub state_basis: StateBasis,     // NoBaseline|NoHistory|ThinHistory|Statistical|EventOnly
    pub z_saturated: bool,           // velocity_z 由零方差饱和规则给出
}
```

### 3.1 校验规则（`HeatField::validate`，全部为硬失败）

- `schema == 3`，否则 `Error::UnsupportedSchema`。**任何 v2 及更早的快照都必须被 v3 读取侧显式拒绝**
  （`Error::UnsupportedSchema { found: 2, supported: 3 }`），不得按 v3 接收或静默迁移。
- 窗口合法（`start < end`），`algo_version` 必须能由 `AlgoVersion::parse` 解析为
  `heat-<v>+geo-<v>+kw-<v>+src-<v>`（**四段**版本齐全、顺序固定、无多余段）；三段版本
  （`heat-0.3.0+geo-0.2.0+kw-0.2.0`）属于旧算法，必须被拒绝。
- `provenance` 自洽：`unanchored_documents ≤ input_documents`、`publishers ≤ input_documents`、
  `gdelt_batches_observed ≤ gdelt_batches_expected`（当后者为 `Some`）、`time_quality` 三类之和
  必须等于 `input_documents`；非空热度场还要求 `input_documents ≥ 1`、`publishers ≥ 1`、
  `min_history_windows ≥ 1`。缺省 `provenance` 因此无法冒充真实证据。
- `heat` 与 `breakdown.{coverage,sources,velocity,recency,concentration}` ∈ `[0,1]`。
- `raw_score` 有限、已量化、`> 0`；它按 `doc_count` 落地，不参与窗口内归一化，禁止用窗口 min-max 生成。
- `lat` ∈ `[-90,90]`、`lon` ∈ `[-180,180]`、`breakdown.concentration_raw ≥ 0`、`velocity_z` 有限且已量化。
- `baseline` 自洽：`mean_coverage/std_coverage ≥ 0` 且已量化；`zero_windows ≤ windows`；
  `state_basis` 与 `windows/zero_windows/std_coverage` 必须一致（`NoBaseline` → `windows == 0`；
  `NoHistory` → `zero_windows == windows > 0`；`ThinHistory` → `0 < history_windows` 且
  `windows < provenance.min_history_windows`；`Statistical` → `std_coverage > 0` 且
  `windows >= provenance.min_history_windows`；`EventOnly` → `std_coverage == 0` 且
  `windows >= provenance.min_history_windows`）。伪造 `state_basis` 必须被 `validate` 拒绝。
  `z_saturated` 只允许出现在零方差历史，且必须与 `velocity_z != 0` 一致。
- `state == Erupting` 时 `state_basis` 必须是 `Statistical` 或 `EventOnly`；`state == New` 时
  `history_windows == 0`。二者矛盾都是硬失败。
- `degenerate_components` 按 `ComponentKey` 严格升序且不重复。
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
   `raw_score` **不参与排序**。
3. 任何 `HashMap` 迭代序都不得参与输出；需要键值容器时用 `BTreeMap` 或已排序 `Vec`（`Baseline::per_place` 即 `Vec<(PlaceId, PlaceBaseline)>`）。
4. 窗口内归一化由 `provenance.normalization` 记录，允许 `minmax`（默认）、`rank`（并列取平均秩）、
   `log`（`ln(1+v)` 后 min-max）。三种模式共用同一退化约定：所有值相等（含单元素）时取 `1.0`，
   并在 `degenerate_components` 中标注对应分项（批次时间导致的恒定 `recency` 尤其必须标注）。
5. `DocId = SHA256(canonical_url)` 前 16 字节，小写 hex 表示；URL 规范化由 S1 负责。规范化只接受
   `http`/`https` 并统一写为 `https`，主机名小写、去掉 `www.`/末尾点/默认端口，去掉 fragment；
   只剥离跨站通用跟踪参数（`utm_*`、`fbclid`、`gclid` 等），`cid`/`source`/`from` 等可能承载语义的
   参数保留。规范化规则一旦变化就会改变 `DocId`，**旧库必须重建，禁止新旧 ID 静默混用**。
6. 发布者身份 `PublisherId` 是稳定域名：小写、IDN 转 punycode、去掉 `www.`、文本长度 ≤ 253。
   `SourceId` 保持采集通道语义（`bbc.rss`、`gdelt.gkg`），不得改成域名。`Deduper` 的标题键为
   `(PublisherId, title fingerprint)`：跨发布者保留同题报道，同一发布者跨通道同题合并；`DocId`
   仍全局唯一。缺失发布者时回退规范化 URL 的 host，不在统计期二次解析。
7. 入库与计算全 UTC；RFC3339 输入的小数秒必须保留。新文档索引使用固定九位小数；读取 schema v1
   旧整秒索引时，SQL 只按起止所在秒做索引粗筛，最终以 `normalized_json` 保留的原始发布时间执行
   精确半开窗口比较，因此旧索引曾被截断的小数秒也不会改变窗口归属。本地时区只在 UI 层出现。
8. `published_at` 首见即冻结：`documents` 行首次写入后不再覆盖，窗口归属只看它。`time_quality`
   表示时间来源：GDELT 优先 `V2ExtrasXML` 的 `<PAGE_PRECISEPUBTIMESTAMP>`（`PreciselyPublished`），
   缺失回退批次 `DATE`（`BatchOnly`）；RSS 有时刻为 `PreciselyPublished`，只给出日期
   （解析为 `00:00:00`）为 `DayOnly`，完全缺失为 `BatchOnly`。`--live` 只构建已闭合窗口，进行中窗口不写快照、不进基线。
9. canonical JSON：`serde_json` 默认 `Map`（BTreeMap）→ 对象键字典序。**禁止启用 `serde_json/preserve_order`**，否则字节级可复现失效。
10. 快照与导出的字节由 `to_canonical_json(_pretty)` 产生；`canonical_digest` 作为配置/快照指纹。

### 3.3 状态、文案与单位

- 证据等级（`StateBasis`）回答「这个状态有多少历史证据」，不得用 ±3 冒充统计显著：
  - `NoBaseline`：没有任何可用历史窗口 → 一律 `Unknown`；
  - `NoHistory`：有历史窗口但该地点在全部窗口缺席；进入当窗 top-k → `New`，否则 `Unknown`；
  - `ThinHistory`：历史窗口数 < `min_history_windows`；不得判 `Erupting`/`Sustained`，强信号最多
    降级为 `Heating`/`Cooling`；月窗口少于 6 个样本时尤其如此；
  - `Statistical`：历史窗口数达标且覆盖量方差非零，z-score 可作比较依据；
  - `EventOnly`：历史窗口数达标但方差为零，z 由饱和规则给出（`z_saturated = true`）。
- `HotState::New` 表示首次出现：`history_windows == 0` 且进入当窗 top-k。**首次出现不得直接判
  `Erupting`**；旧实现由零方差饱和把新地点误判为爆发的路径已被关闭。
- `HotState::Unknown` 表示基线不足，中文 UI 为“基线不足”，英文为“No baseline”；不得把它当作
  `Sustained`，渲染采用无爆发的静态样态。`New` 的中文文案为“首次出现”，英文为“New”。
- `samples == 0` 一律判为 `Unknown`，与 top-k 成员关系及 z-score 无关。
- 已有基线但 `history_windows < sustained_windows` 且 `|z| < heat_z` 时判为 `Unknown`，该检查先于
  `Migrated`；达到 `fade_z`/`erupt_z` 的强证据仅在 `Statistical`/`EventOnly` 下分别判为
  `Fading`/`Erupting`。
- 热度 `heat` 是窗口内归一化结果，只用于视觉表达，不跨窗口比较；跨窗口比较用
  `breakdown.velocity_z`（状态依据）与 `raw_score`（绝对强度）。
- `HeatCell.name_zh` 缺失时不得留空占位符，由地理层提供回退译名；`name_en` 必须存在。

### 3.4 迁移与旧库重建

- `SCHEMA_VERSION` 由 2 升到 3 且 `AlgoVersion` 由三段升到四段（`heat 0.4.0`、新增 `src 0.1.0`），
  两处都是硬校验。任何 v2 快照在 `Store::snapshot`（`ensure_current`）阶段就会以
  `AlgoVersionMismatch` 或 `Error::UnsupportedSchema` 失败，不能进入基线、导出或窗口对比。
- 旧库（含 v2 `snapshots` 行与 `publisher_id IS NULL` 的 legacy `documents`）**必须重建**：
  `pinfall clear --yes` 后重新 `collect`/`build`。不存在自动迁移 v2 快照到 v3 的路径。
- 热度配置从 `assets/heat.config.v1.json`（`schema=1`）换成 `assets/heat.config.v2.json`（`schema=2`）；
  代码只加载 v2，`config_hash` 随之变化，旧快照会以 `ConfigHashMismatch` 被拒绝。v1 文件保留为
  显式拒绝用例，不手工修改。
- **M2.3**：`geo` 段由 `0.2.0` 升到 `0.3.0`（地理置信度分级、国家码、上卷与中文边界），
  `hint_radius_km` 由死字段变成锚定器实际使用的半径（默认 50 km）。旧快照同样被四段版本校验
  显式拒绝，旧库仍需重建。
- **M6.5**：`kw` 段由 `0.2.0` 升到 `0.3.0`。原因：`Lang` 增 `Fr/De/Es`，关键词层按语种选
  Snowball 词干与独立停用词表，whatlang allowlist 由中英扩到中英法德西，**既有英文/中文输入的
  分词边界也可能变化**（短文本判定与 allowlist 边界），所以必须升关键词段。
  `fixtures/heatfield.v3.sample.json`、`fixtures/heat/*.json` 与离线 cassette 由生成器重建；
  `geo` 段不升：拉丁脚本此前一律判 `En`，法/德/西文档不存在，新增分支只在新的 `Lang` 值上生效，
  既有输入的地理输出不变。旧库仍需 `pinfall clear --yes` 后重建。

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
- 关键词的语言路由（M6.5）：`Lang::Zh/En/Fr/De/Es` 各有一个分词器；`Mixed` 与 `Unknown` 只跑
  中英两路（**不让多套拉丁词干同时切碎同一段文本**）。拉丁语种先由 whatlang（allowlist
  中英法德西）判定，短于 24 字符或不可靠时回退 `NormalizedDocument.lang`（即来源 `lang_hint`），
  仍无法判定才按英文。`Lang::from_dominant_script` 只分「汉字/拉丁」，**不得**用它猜
  法/德/西——语种必须显式给出。词项的 `lang` 由产生它的分词器决定。

文档流：

```text
RawItem            (S1 采集：原始 URL/标题/时间/语言提示/publisher?/time_quality/geo_hints)
  → NormalizedDocument (S1 规范化：canonical_url、DocId、发布者、NFC 标题、UTC 时间、time_quality、Lang)
  → AnchoredDocument   (S2 锚定：places: Vec<PlaceMention>，按置信度降序、PlaceId 稳定序)
  → KeywordSet         (S3 统计)
  → HeatField          (S4 计算)
  → 快照               (S8 持久化)
```

`AnchorMethod::base_confidence`：`GeoHintExact 0.95 / GeoHintNear 0.90 / GeoHintCountry 0.90 / OfficialTranslation 0.85 / GeoHintApprox 0.75 / PartialMatch 0.60 / GeoHintConflict 0.55 / CountryRollup 0.40`。
来源地理线索的置信度分级（`GeoHint` 增 `country: Option<CountryCode>`，GDELT 的 FIPS 10-4 在采集层映射为 ISO，未知码保留 `None` 不猜）：
名称精确命中且国家码一致 → 城市 0.95 `geo_hint_exact`；国家码冲突 → 只产国家 0.90 `geo_hint_country` 并抑制城市，
仅当正文同时出现该城市所属国家/省份上下文时才以 0.55 `geo_hint_conflict` 保留城市并置 `country_conflict = true`；
坐标最近城市（必须按国家过滤）≤ 15 km → 0.90 `geo_hint_near`，15 km 到 `hint_radius_km`（默认 50）→ 0.75
`geo_hint_approx`，超过半径不产城市；只有国家码 → 只产国家 0.90，禁止再造城市。
人口回退/歧义消解产生的城市以 0.40 进入上卷通道；最终置信度 `< 0.5` 必须上卷到国家层级并置 `rolled_up = true`，
禁止伪造精确城市。通用 ccTLD（`.ai/.io/.tv/.fm/.me/.co/.cc`）只作弱信号，不提供媒体国上下文分与置信度加成。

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

单 exe 分派：`app → cli` 是**库依赖**（`pinfall-cli` 同时提供 lib），发布包只有 `pinfall-app.exe`。
`app` 的 `main` 在单实例、`Prepared::load` 与 eframe 之前判定参数是否属于 CLI，是则调用
`pinfall_cli::main_entry_from_process` 并原样返回退出码；采集子进程用 `current_exe()` +
`--internal-cli` 重新执行自身。因此 `app` **不再要求**同目录存在 `pinfall-cli.exe`，
也不再需要两份 PE 子系统约定。

`pinfall-render` 的 `gpu` feature（默认开启）只覆盖 `renderer`/`snapshot` 及其依赖
（`wgpu`、`pollster`、`bytemuck`、`png`）；`camera`/`scene`/`sample`/`picking`/`theme`/`anim`/`asset`
保持纯模块，`default-features = false` 仍可编译。`pinfall-export` 以 `default-features = false`
依赖 `pinfall-render`，PNG 导出复用同一份 `Theme` + `Camera` + `SceneFrame` 做 CPU 光栅化：
`cargo tree -p pinfall-export` 不得出现 `wgpu`/`pollster`，导出进程不得要求任何 GPU 上下文。

> 现状说明：`pipeline → store` 仍是既有编排方向（`baseline_from_store`、`build_and_store` 的持久化）。
> 若要进一步收敛为「`pipeline` 不依赖 `store`」，需要把快照持久化拆到独立编排层，属 M2 架构决策，本版本未实施。

### 5.1 快照持久化与恢复

- `documents` 在 schema v2 增 `publisher_id`、`time_quality` 与 `documents_by_publisher` 索引；
  迁移幂等。`publisher_id` 为空的旧行按 legacy 处理：可按 `DocId` 读取，但不得参与构建、基线或
  窗口统计，旧库需要按新规范化规则重建。
- `snapshots.heatfield_schema` 与 `generated_at` 不再是「只写」列：读取时与 `canonical_json`
  反序列化结果逐一断言，不一致返回 `StoreError::SnapshotColumnMismatch`（列名、库内值与 JSON 值
  都在错误里）。`algo_version` 与 `config_hash` 的过期校验仍由 `ensure_current` 统一执行。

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
- `assets/heat.config.v2.json`：权重、按粒度的 `baseline_windows`（日 28、周 8、月 8）与
  `min_history_windows`（日 14、周 4、月 6）、`normalization.kind`（默认 `minmax`）、
  `hint_radius_km`、半衰期比例、状态阈值、关键词参数。通过 `HeatConfig::load_embedded()` 读取并校验；
  权重和必须为 1（容差 0.001），阈值必须满足 `fade_z < heat_z < erupt_z`，月粒度的
  `baseline_windows`/`min_history_windows` 至少为 6，且 `min_history_windows` 不得超过对应粒度的
  `baseline_windows`。**代码只加载 v2**；`assets/heat.config.v1.json` 仅作为显式拒绝用例保留。
- 基线装配只读 `Store::snapshot`（已含 `ensure_current`）。历史窗口不足时 `Baseline.window_samples`
  如实记录，引擎把 `state_basis` 写成 `NoBaseline`/`NoHistory`/`ThinHistory`，并在
  `provenance.sustained_windows_reachable` 写明 `Sustained` 是否可达；不得插值或伪造样本。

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
3. 由 S0 会话执行：改类型 → 升 `algo`/`schema` 相关版本常量 → 重跑
   `cargo run -p pinfall-types --example gen_fixtures`（v3 金样）、
   `cargo run -p pinfall-heat --example gen_heat_fixtures`（`fixtures/heat/*.json` 与离线 cassette）
   → `cargo test --workspace` → 提交。`fixtures/heatfield.sample.json` 是冻结的 v2 拒绝用例，
   任何示例都不得再写入它。
4. 变更提交后其他会话 `git pull` 本地即可（同一工作区，无需远端）。
