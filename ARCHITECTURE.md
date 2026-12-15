# 架构（一页）

Pinfall 把公开新闻信号转换成可复现的「地点 × 时间窗口 × 关键词 × 热度」快照，
再用点阵世界地图呈现。纯本地运行：无账号、无遥测、无上传、无大模型调用。

## 1. crate 分层

```text
                         pinfall-types（契约：类型 / schema / 确定性规则 / 错误）
                                   ▲
        ┌──────────────┬───────────┼──────────────┬───────────────┐
        │              │           │              │               │
  pinfall-ingest  pinfall-geo  pinfall-keywords  pinfall-heat  pinfall-store
        │              │           │              │               ▲
        └──────────────┴─────┬─────┴──────────────┘               │
                             ▼                                    │
                     pinfall-pipeline ───────────────────────────┘
                             │
                             ▼
                      pinfall-export ──► pinfall-render（纯模块，gpu feature 可选）

  pinfall-mapgen ──► assets/world.grid.v1.bin ──► pinfall-render / pinfall-app

  pinfall-platform（Windows：托盘 / 窗口 / 对话框 / 单实例 / 动效 / 控制台附着）
                             ▲
                      pinfall-app（唯一组合根与发布包唯一 exe）
                             │ 库依赖，仅用于单 exe 参数分派
                             ▼
                       pinfall-cli（collect/build/export/replay/diff/bench/clear）
```

- `pinfall-types` 被所有 crate 依赖，自身不依赖任何 workspace crate。
- 数据管线严格单向：`ingest/geo/keywords → heat → pipeline → store/export`；
  `render` 只接受 `HeatField` 与渲染输入，不依赖 `app`、`store`、`pipeline` 或具体后端。
- `app` 是唯一组合根，允许依赖 `store`/`export` 并以只读方式读取本地库；
  `app → cli` 是**库依赖**，只为让一个 exe 同时提供 GUI 与 CLI。
- 具体后端（RSS/GDELT 抓取、SQLite、wgpu）只在 `cli`、`pipeline`、`store`、`render` 的
  实现层出现，算法层只握 trait。

## 2. 数据流

```text
RSS/Atom + GDELT GKG
        │  ingest：限速、URL 规范化、按 DocId 去重、坏条目显式报错
        ▼
     geo：GeoNames + Natural Earth 地名库，别名匹配、置信度分级、不足时上卷到国家
        ▼
  keywords：中英法德西分词（jieba + Snowball 词干，按语种选停用词表），TF-IDF、突增、窗口内历史基线
        ▼
    heat：coverage / sources / velocity / recency / concentration 五项加权
        ▼
 pipeline：按窗口组装 HeatField（schema v3），写 store（SQLite + 快照镜像）
        ▼
  export：canonical JSON（4 位小数、键字典序、确定性排序）+ SHA256 摘要
        ▼
 render / app：wgpu 点阵地图、悬停、检查器、浮窗；桌面端只读本地快照
```

桌面启动路径：`pinfall-app` 先取单实例锁，再 `Prepared::load`（主题、i18n、设置、数据源、
地图网格），然后进入 eframe。默认实时模式下，采集子进程用 `current_exe()` +
`--internal-cli` 重新执行自身，stdout/stderr 走管道，主进程按预算与取消信号等待。

## 3. 关键不变量

1. **确定性**：浮点统一量化到 4 位小数；`HashMap` 迭代序不参与输出；
   canonical JSON 键为字典序；同一输入重跑字节一致。外部 JSON 先在 `f64` 中拒绝
   超过四位的小数，再窄化为 `f32`。
2. **三层版本校验**：`schema`、`algo_version`（四段）与 `config_hash` 逐层校验；
   不符时显式报错，不把过期数据静默送进 UI。快照摘要（`digest`）用于内容一致性。
3. **不静默降级**：缺库、空库、坏库、缺窗口、摘要不一致、来源全失败都返回明确错误
   与非零退出码；演示数据只在显式 `--demo` 时出现，并带界面标注。
4. **本地优先**：只有 `--live` 或默认实时启动会联网；`--demo`、`--db`、`.json`
   查看不联网。桌面端读取本地库使用只读私有副本，不迁移、不重建、不改源库。
5. **一个 exe**：发布包只有 `pinfall-app.exe`。`main` 在任何 GUI 初始化之前判断
   `--internal-cli` 或已知子命令并转入 CLI 分派，不建窗、不取单实例锁。
6. **unsafe 收敛**：全部 `unsafe` 集中在 `pinfall-platform` 的五个文件
   （`window.rs`、`dialog.rs`、`instance.rs`、`motion.rs`、`console.rs`），逐处 SAFETY 注释。
7. **契约优先**：改动会改变字节输出时，先更新 [docs/contracts.md](docs/contracts.md)
   与金样，再改实现；不悄悄加字段或改排序。

## 4. 目录

| 路径 | 内容 |
|---|---|
| `crates/` | 13 个 crate，按上面的单向分层组织 |
| `assets/` | 预处理二进制资产与 i18n/主题配置（只读） |
| `fixtures/` | 离线夹具：RSS/Atom/GDELT 样本、金标题、真实语料、示例开关 |
| `scripts/` | Windows 打包、解包验证、PE 导入解析、浸泡复核 |
| `docs/` | 契约、验收、性能、来源、隐私与待办（等级见 [docs/README.md](docs/README.md)） |
| `.github/workflows/` | `ci.yml` 门禁与 `release.yml` 发布 |

更细的契约与规则见 [docs/contracts.md](docs/contracts.md)，
当前验收状态见 [docs/walkthrough.md](docs/walkthrough.md) §0。
