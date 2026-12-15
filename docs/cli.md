# Pinfall CLI

`pinfall` 是 Pinfall 流水线与存储层的命令行入口。它把采集、规范化、地点锚定、
关键词、热度与快照串成一条可复现的链路，并提供查询、回放与导出。

**发布形态只有一个 exe**：CLI 由 `pinfall-app.exe` 提供。参数里出现已知子命令
（`collect`/`build`/`export`/`replay`/`diff`/`bench`/`clear`）时，同一个进程在创建
窗口之前转入 CLI 分派；采集子进程由 GUI 用 `--internal-cli` 重新执行自身。
`pinfall-cli` crate 仍是这套 CLI 的实现（lib + 仅在开发/测试使用的独立二进制，
不随发布包提供）。

本文档对应当前实现（Session S8 + M5.1 单 exe）。契约细节见 [contracts.md](contracts.md)。

## 1. 边界与设计约束

- **pipeline 只握 trait**：`pinfall-pipeline` 不复制 S1–S4 的任何算法，只负责阶段顺序、
  数据传递、版本校验与落库。
- **store 不做统计**：`pinfall-store` 只做持久化与查询，热度/关键词结果由流水线写入。
- **不静默降级**：网络、解析、数据缺失、版本不符、摘要不一致都会返回明确错误并给出非零退出码。
- **离线可复现**：`build`/`bench`/`replay` 默认使用编译期嵌入的离线夹具，不需要网络；
  夹具只回放 S1 采集样例与 S2/S3/S4 已录制的确定性输出，不伪造算法结果。
- **线上可跑**：`collect`/`build` 支持 `--live`，把 S1–S4 的真实实现注入流水线；
  `bench`/`replay` 仍只做离线回放，因为线上重抓不可复现。

## 2. 构建与运行

```powershell
# 开发期直接运行（单 exe 的 CLI 分派）
cargo run -p pinfall-app -- build --window day --db data/pinfall.sqlite

# 或者构建发布 exe
cargo build -p pinfall-app --release
./target/release/pinfall-app.exe build --window day --db data/pinfall.sqlite
```

子命令必须写在最前：`pinfall-app.exe <子命令> ...`。全局参数（`--db`/`--log-dir`/`--verbose`）
可以放在子命令之后；如果把全局参数放在最前，进程会按 GUI 启动（GUI 的 `--db` 语义是
「打开这个库」，两者不要混用）。

全局参数：

| 参数 | 默认值 | 说明 |
|---|---|---|
| `--db <path>` | `data/pinfall.sqlite` | SQLite 数据库路径；父目录会自动创建 |
| `--log-dir <path>` | `data/logs` | 文件日志目录；当前文件为 `pinfall.log`，上一轮为 `pinfall.log.1` |
| `--verbose` | 关闭 | 同时把 INFO 日志输出到 stderr；默认 stderr 只显示 WARN/ERROR |
| `-h, --help` | — | 帮助 |
| `-V, --version` | — | 版本 |

日志始终写入文件，不刷屏；可用环境变量 `PINFALL_LOG` 覆盖文件日志过滤级别
（例如 `PINFALL_LOG=debug`）。每次启动时若当前日志已达到 1 MiB，会先轮替为 `.1` 并只保留
一代；单次进程运行中不按大小切分。目录创建或轮替失败会使命令显式失败，不会静默放弃文件日志。

## 3. 命令总览

下文的 `pinfall` 指单 exe 的 CLI 形态：终端里写成 `pinfall-app.exe <子命令> ...`。

```text
pinfall collect  [--since <RFC3339>] [--limit N] [--offline | --cassette <file> | --live [--sources-preset app|full]]
pinfall build    --window day|week|month [--end <RFC3339>] [--limit N] [--offline | --cassette <file> | --live [--sources-preset app|full]]
pinfall export   [--window <spec>] --format heatfield|json|csv|png [--out <path>] [--grid <PFGRID>]
pinfall replay   --from <spec> --to <spec> [--limit N] [--offline | --cassette <file> | --live [--sources-preset app|full]]
pinfall diff     <w1> <w2> [--top N] [--json]
pinfall bench    [--iterations N] [--offline | --cassette <file> | --live [--sources-preset app|full]]
pinfall clear    --yes
```

### 3.1 `collect`

只执行采集与规范化/锚定，把文档写入 `documents` 表，不计算热度、不写快照。

| 参数 | 说明 |
|---|---|
| `--since <RFC3339>` | 起始时刻；离线默认取夹具窗口起点，线上默认取 24 小时前 |
| `--limit N` | 单次最多采集条数，默认 500 |
| `--offline` | 使用编译期嵌入的离线夹具 |
| `--cassette <file>` | 从指定 JSON 夹具加载 |
| `--live` | 使用真实来源（S1 采集 → S2 锚定），写入 `documents` 表 |
| `--sources <file>` | 采集配置；仅 `--live` 使用，优先级最高 |
| `--sources-preset app\|full` | `--live` 的内嵌清单预设；`app` 为 20 个 RSS（5 秒超时、4 路并发、不重试、不含 GDELT）；`full` 为 42 个 RSS + GDELT（共 43 个、10 秒超时、8 路并发、`deadline_secs=600`）。两个预设都允许单个来源失败（全部失败才报错），并输出 `sources=… ok=… failed=… timeout=… cancelled=…` 汇总。省略时取 `full`；`PINFALL_SOURCES` 仍覆盖预设 |

RSS/Atom 条目缺标题、标题为空白或链接无法解析时，采集会返回带来源与条目索引的显式错误；
不会丢弃坏条目后把剩余条目当作完整成功结果。

全量执行 `collect → normalize → anchor → keyword → heat → snapshot`，并写入：

- `documents`：原始/规范化/锚定三阶段；
- `snapshots`：HeatField canonical JSON、算法版本、配置指纹、摘要；
- `keywords`、`places`、`snapshot_sources`：供查询与导出的辅助表；
- `runs`：开始/结束时刻、计数与错误。

| 参数 | 说明 |
|---|---|
| `--window day\|week\|month` | 窗口粒度 |
| `--end <RFC3339>` | 窗口右边界；离线省略时用夹具窗口，线上省略时取当前 UTC 时刻 |
| `--limit N` | 单次最多采集条数 |
| `--offline` | 使用内嵌离线夹具（默认行为） |
| `--cassette <file>` | 使用外部夹具 |
| `--live` | 真实采集并计算，写入快照 |
| `--sources <file>` | 采集配置；仅 `--live` 使用，优先级最高 |
| `--sources-preset app\|full` | `app` 为桌面的 20 个 RSS 预设（5 秒超时、4 路并发、不重试）；`full` 为 42 个 RSS + GDELT（共 43 个）的完整清单（10 秒、8 路、`deadline_secs=600`）。两者都允许单个来源失败，全部失败才报错 |

离线夹具只包含一个日窗口（`2026-12-10T00:00:00Z..2026-12-11T00:00:00Z`）。
若 `--window week` 或 `--end` 与夹具窗口不一致，命令会报错并打印夹具窗口，
不会把日数据冒充成周数据。

**关键词历史输入**：`build` 会从当前库读取
`window.start - keyword.burst_baseline_days .. window.start` 内已保存的锚定文档，
供关键词阶段计算历史背景；与当前窗口重复的 `DocId` 会被排除。历史文档不会计入本次
`docs`、当前窗口热度文档或地点 `Baseline`。首次对空库构建时没有历史，关键词 `burst=0`
是合法冷启动结果，不应伪造背景。要获得完整 28 日背景，需按时间先后在同一库中积累文档；
补建更早窗口后，必须重建目标窗口才会把新增历史纳入计算。历史读取失败会使命令显式失败，
不会静默退回空基线。

成功时 stdout 只输出一行：

```text
window=2026-12-10T00:00:00+00:00..2026-12-11T00:00:00+00:00 docs=6 cells=3 keywords=5 digest=<sha256>
```

### 3.3 `export`

从已保存快照导出。省略 `--window` 时选择最新窗口。

| 参数 | 说明 |
|---|---|
| `--window <spec>` | 窗口表达式，见第 4 节 |
| `--format heatfield` | 纯 HeatField v3 canonical JSON（缩进、键字典序、4 位小数），含 `provenance` 与逐单元 `raw_score`/`baseline`，文件末尾一个换行 |
| `--format json` | JSON 包：HeatField + 算法版本/配置指纹/摘要 + 来源贡献 |
| `--format csv` | 地点×关键词长表（UTF-8、逗号分隔、首行表头） |
| `--format png` | 720×360 地图预览 |
| `--out <path>` | 若为已存在目录则写入默认文件名；否则视为完整文件路径；省略时写当前目录 |
| `--grid <PFGRID>` | PNG 使用的地图资产；省略时使用编译期内嵌的正式默认资产 |

默认文件名：

```text
pinfall-<granularity>-<YYYYMMDD>-heatfield.json
pinfall-<granularity>-<YYYYMMDD>-bundle.json
pinfall-<granularity>-<YYYYMMDD>-places-keywords.csv
pinfall-<granularity>-<YYYYMMDD>-map.png
```

CSV 采用长表（tidy data）：每一行是“地点 × 一个 Top 关键词”。
没有关键词的地点仍保留一行，关键词列留空。列定义：

```text
place_kind, place_id, name_en, name_zh, lat, lon, heat, state, trend,
doc_count, independent_sources, coverage_raw, sources_raw, velocity_z,
concentration_raw, keyword, keyword_lang, tf, df, tf_idf, burst
```

`keyword` 列是展示词项：中文为原词，英文为窗口内出现次数最多的表层词形；
`tf`/`df` 仍按词干口径统计，因此单复数会合并到同一行。

PNG 说明：选择**简易等距圆柱栅格化**，不复用 S6 的 wgpu 离屏渲染。理由：

- CLI 不应要求 GPU 适配器与 wgpu 上下文，才能在任意机器、CI 与离线环境稳定产出；
- 预览图只需要确定性：同一 HeatField 与同一主题令牌必须得到字节一致的 PNG；
- 颜色、点径全部读取 `assets/theme.v1.json`，不硬编码主题色。

默认地图在编译期内嵌并通过 PFGRID 校验，不依赖源码树资产；显式传入 `--grid`
且文件缺失或损坏时直接报错。

### 3.4 `replay`

用离线夹具重建指定范围内的窗口，并校验重建摘要与库内旧摘要一致。

| 参数 | 说明 |
|---|---|
| `--from <spec>` | 范围起点窗口 |
| `--to <spec>` | 范围终点窗口 |
| `--limit N` | 单次最多采集条数 |

夹具窗口必须完全落在 `--from` 与 `--to` 之间，否则报错。摘要不一致时退出码为 `3`。

### 3.5 `diff`

比较两个窗口：

```powershell
pinfall diff day:2026-12-10 day:2026-12-11 --top 10
pinfall diff 2026-12-09T00:00:00Z..2026-12-10T00:00:00Z 2026-12-10T00:00:00Z..2026-12-11T00:00:00Z --json
```

输出四个列表：新增、消失、升温、降温，各自取 top-k。

契约规定 `heat` 是窗口内 min-max 归一化、不可跨窗口比较，因此：

- 新增/消失按后/前窗口的 `heat` 降序；
- **升温/降温按 `breakdown.velocity_z` 的差值排序**，这是跨窗口比较的确定性依据；
- `heat_delta` 仅随结构返回，供展示参考，不用于排序。

`--json` 输出 canonical JSON，便于脚本消费。

### 3.6 `bench`

在内存数据库中重复执行离线构建，报告耗时并校验所有运行的快照摘要一致：

```text
iterations=10 min_ms=... mean_ms=... max_ms=... digest=<sha256>
```

若出现多个摘要，说明确定性被破坏，退出码为 `3`。

### 3.7 `clear`

```powershell
pinfall clear --yes --db data/pinfall.sqlite --log-dir data/logs
```

关闭正在使用该数据库的桌面应用与其他 CLI 后，此命令永久删除：

- `--db` 指定的 SQLite 主库及其 `-wal`、`-shm`、`-journal` sidecar；
- 系统临时目录中当前版本、严格匹配该库规范源路径摘要与生成后缀的只读副本目录；
- 该库独立目录 `snapshots/<完整数据库文件名>/` 中严格匹配生成规则的快照、`.mirror-intent` 和对应隐藏临时文件；
- `--log-dir` 中的 `pinfall.log` 与 `pinfall.log.1`。

`--yes` 是必需确认；省略时不改任何文件。只读副本或主库删除失败会立即停止，其他失败聚合成非零退出，
不能当作清除成功；主库已删除后仍可按规范父目录识别副本并重试，重试幂等且不会重建数据库或日志。
`clear` 自身不初始化文件日志。

导出、来源配置、桌面语言设置和快照目录中的无关或相似命名文件均保留，不递归清空用户目录。
不同数据库使用完整规范路径隔离只读副本，并使用完整文件名隔离镜像，即使 `a.db` 与 `a.sqlite`
位于同一目录也互不影响；不同目录中的同 basename 数据库同样互不影响。旧版本直接写在共享
`snapshots/` 根目录的镜像，以及无法证明归属的旧格式或相似命名临时目录，`clear` 不会猜测删除；
如需清理，必须先核对所有相关数据库再手工处理。完整隐私与操作系统删除边界见
[privacy.txt](privacy.txt)。

## 4. 窗口表达式

支持两种形式；RFC3339 起止时刻可带小数秒，存储会保留该精度，不会把同秒内的不同窗口合并：

1. 具名窗口：`day:YYYY-MM-DD`、`week:YYYY-MM-DD`、`month:YYYY-MM-DD`
   - 表示以该日期 `00:00:00Z` 为右边界，按粒度向前回推；
   - 例如 `day:2026-12-11` = `[2026-12-10T00:00:00Z, 2026-12-11T00:00:00Z)`。
2. 显式区间：`START..END`，两端均为 RFC3339，粒度为 `custom`
   - 例如 `2026-12-10T00:00:00Z..2026-12-11T00:00:00Z`。

所有时间均为 UTC，窗口左闭右开。

## 5. 退出码

| 退出码 | 含义 |
|---|---|
| `0` | 成功 |
| `1` | 运行错误（IO、SQLite、流水线阶段、导出、版本校验等） |
| `2` | 参数错误（clap 解析失败） |
| `3` | 验证失败（`replay` 摘要不一致、`bench` 摘要不唯一） |

## 6. 离线模式

内嵌夹具位于：

```text
crates/pinfall-pipeline/fixtures/offline/cassette.json
```

夹具包含：

- `items`：S1 离线采集的 `RawItem`；
- `normalizations`：S1 规范化输出（`DocId = SHA256(canonical_url)[..16]`）；
- `anchored`：S2 锚定输出；
- `keywords`：S3 关键词输出，含当前窗口逐关键词、逐地点 TF 的 `place_tf` 中间统计；
  历史基线文档不计入这些局部计数，`HeatField` 本身不序列化该字段；
- `heatfield`：S4 热度输出。

加载时会做完整一致性校验，任一项不满足都会拒绝运行：

- 来源、URL、DocId 自洽；
- 每个原始条目都有规范化与锚定结果；
- 文档发布时间落在夹具窗口内；
- 关键词窗口、热度窗口与夹具窗口一致；
- 热度场通过 `HeatField::validate`，关键词与关键词阶段输出逐项一致；
- 每个热度地点都出现在至少一个锚定文档中。

外部夹具可用 `--cassette <file>` 指定；格式与内嵌夹具相同。

线上模式（`--live`）会把 S1–S4 的真实实现注入流水线：

```text
pinfall-ingest.Collector（按 JSON 配置与限速装配来源）
  → normalize_item                      （S1 规范化）
  → pinfall-geo.GazetteerAnchorer       （S2 锚定，内嵌地名库）
  → pinfall-keywords.Extractor          （S3 关键词，内嵌停用词与配置）
  → pinfall-heat.LinearHeatEngine       （S4 热度）
  → pinfall-store 快照
```

线上窗口省略 `--end` 时取当前 UTC 时刻。`build` 通过 `Source::fetch_window` 先按窗口
`[start, end)` 过滤，再应用 `--limit`；动态 GDELT 清单会聚合窗口所需的全部 15 分钟批次，
缺批或清单尚未覆盖窗口末尾都会使命令失败，不会用回退批次拼出部分快照。显式配置固定
`.gkg.csv(.zip)` 时只读取该单批样本，不宣称它覆盖完整日/周/月窗口。`replay`/`bench` 的
`--live` 会明确报错，因为它们依赖可复现的离线回放。

`fixtures/ingest/sources.reachable-cn.json` 是一份只含人民网 RSS 与 GDELT GKG 的
最小配置，用于在中国大陆网络环境下做端到端联调（BBC/Guardian/Al Jazeera 直连超时）。

## 7. 快照与版本追溯

### 7.1 SQLite 表

schema 版本只来自 `schema_migrations` 表，迁移按版本号逐条追加，禁止隐式 ALTER。
CLI 写入命令会创建/迁移数据库；桌面 `StoreSource` 使用 `Store::open_read_only`，只在 schema
与当前版本完全一致时读取，不创建或修改源库、不迁移，并同时校验快照算法版本和配置指纹。
为读取仍只存在于 WAL 的已提交快照且不改变源 DB/WAL/SHM，桌面会流式复制主库、WAL 与回滚
日志到系统临时目录的私有副本，只在副本上恢复并重建 SHM，再以 `query_only` 禁止逻辑写入。
复制期间不得并发写库；正常读取结束删除副本，强制退出遗留由 `clear` 按源库选择性清除。
历史时间轴通过 `HeatFieldSource::load_many` 对整批有效窗口只打开一个私有副本，按请求顺序返回
每个窗口的独立结果；主动单窗 `load` 仍逐次刷新副本，批读不会把外部新构建的可见性语义改成
长期持有连接。

| 表 | 内容 |
|---|---|
| `schema_migrations` | 已应用的迁移版本 |
| `documents` | `raw_json` / `normalized_json` / `anchored_json` 三阶段与索引字段 |
| `places` | 出现过的地点（国家/城市、中英名、经纬度） |
| `keywords` | 每个窗口的关键词统计与地点列表 |
| `snapshots` | HeatField canonical JSON、`algo_version`、`config_hash`、`digest`、`stored_at` |
| `snapshot_sources` | 每个窗口各来源贡献的文档数 |
| `runs` | 运行类型/状态/起止时刻/计数/错误 |

同一窗口重复构建会原地覆盖 `snapshots` 行，并重写该窗口的 `keywords` 与
`snapshot_sources`；`documents` 按 `DocId` 覆盖。

### 7.2 快照文件

除 SQLite 外，快照默认原子写入数据库父目录下的 `snapshots/<完整数据库文件名>/` 独立目录
（可通过 `StoreSettings.snapshot_dir` 显式覆盖）：

```text
snapshot-<granularity>-<YYYYMMDDTHHMMSS[.nnnnnnnnn]Z>-<YYYYMMDDTHHMMSS[.nnnnnnnnn]Z>.json
```

写入流程以 SQLite 为 canonical 数据源：

1. 独立镜像目录中的 `.mirror-intent` 先持久化目标文件、窗口与运行 ID；旧意图在同一
   `BEGIN IMMEDIATE` 事务内先对账，整个「旧恢复 → 读旧镜像 → 写新意图 → rename →
   documents/snapshots/runs 提交」临界区因此跨 `Store` 实例和进程串行。
2. 镜像仍按「同目录临时文件 → `sync_all` → `rename` 覆盖」写入，内容为
   `to_canonical_json(&HeatField)` 加一个换行；同一输入两次运行字节一致。
3. 普通数据库错误显式 `ROLLBACK` 并恢复旧镜像。回滚或补偿失败会同时报告原始错误和
   二次错误，持久意图保留供下次可写打开恢复；`fail_run` 只影响 `running` 运行，
   且它自身失败不会覆盖原始构建错误。
4. 意图在成功后也保留并可幂等重放：数据库有对应快照就重写为库内 canonical 字节，
   没有就删除孤儿镜像；只有意图记录且仍为 `running` 的运行会标为失败。若新构建回滚，
   新意图通过 `recovery_run_ids` 继承尚未提交的旧运行恢复，避免恢复链丢失。

该协议覆盖进程中断后的重开恢复，不等同于突然断电后的目录项持久化保证；当前没有
对 rename 后父目录执行跨平台 `fsync`，不能据此宣称已完成掉电一致性验收。

### 7.3 版本字段

每个快照记录：

- `algo_version`：当前为 `heat-0.4.0+geo-0.3.0+kw-0.2.0+src-0.1.0`（四段），由 `AlgoVersion::current()` 生成；
- `config_hash`：`canonical_digest(&HeatConfig)`；
- `digest`：canonical JSON 的 SHA256。

读取路径有两层校验：

1. `Store::snapshot` 重新序列化 HeatField，要求与库内 canonical JSON 字节一致，
   并重新计算摘要；
2. `HeatFieldSource::load` 再校验 `algo_version` 与 `config_hash` 是否等于当前期望值，
   不符则明确报错，防止过期数据静默进入 UI。

基线回溯（`build` 前按粒度装配 `baseline_windows`）同样校验历史快照的版本与配置指纹；
混用不同算法版本或不同配置的历史会直接报错，而不是把不可比的数据悄悄平均。

追溯方法：

- `pinfall export --format json --window <spec>` 的 JSON 包直接包含三个版本字段；
- 或直接查询数据库：

```sql
SELECT window_start, window_end, algo_version, config_hash, digest, stored_at
FROM snapshots ORDER BY window_start;
```

- `pinfall replay --from ... --to ...` 会重建并比对摘要，可作为“该快照确实由此算法产生”的回归证据。

## 8. 数据目录

```text
data/
├─ pinfall.sqlite              # 默认数据库
├─ snapshots/
│  └─ pinfall.sqlite/          # 每库独立镜像目录，使用完整数据库文件名
│     ├─ snapshot-*.json       # canonical JSON 镜像
│     └─ .mirror-intent        # 崩溃恢复意图
└─ logs/
   ├─ pinfall.log          # 当前文件日志
   └─ pinfall.log.1        # 达到 1 MiB 后启动轮替的一份历史日志
```

这些均为本地运行产物，不应提交到仓库。新闻数据与快照不按时间自动删除；删除范围与确认
保护见 §3.7 和 [privacy.txt](privacy.txt)。

## 9. 推荐工作流

```powershell
# 1. 离线构建一日窗口
pinfall build --window day --db data/pinfall.sqlite

# 2. 导出全部产物（先建目录；非目录路径会被视为完整文件名）
New-Item -ItemType Directory -Force data/out | Out-Null
pinfall export --format heatfield --out data/out --db data/pinfall.sqlite
pinfall export --format json      --out data/out --db data/pinfall.sqlite
pinfall export --format csv       --out data/out --db data/pinfall.sqlite
pinfall export --format png       --out data/out --db data/pinfall.sqlite

# 3. 回放并校验字节级确定性
pinfall replay --from day:2026-12-10 --to day:2026-12-11 --db data/pinfall.sqlite

# 4. 基准
pinfall bench --iterations 20 --db data/pinfall.sqlite
```
