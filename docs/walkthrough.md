# 验收矩阵与真机走查记录

> 本文混有两类内容，必须分开读：
>
> 1. **§0 当前验收矩阵（2026-12-15，M5.2 重写）**：按当前代码状态（单 exe、桌面端只保留
>    「看」与感知、回放/对比/导出交给 CLI）逐项给出状态与证据。
> 2. **§1–§8 Windows 真机走查（2026-12-11/12，历史证据）**：全部绑定当时的双 exe 旧候选。
>    其中桌面回放、地图对比、桌面导出、三档窗口尺寸、窗口透明、「桌面能力」灰色项等界面/能力
>    已在后续里程碑移除，记录只作演进历史，不能转写成当前版本的验收结论。
>
> 2026-12-12 空间回收已删除 `dist/package-verification-*`、`dist/release-candidate-*`、
> `dist/release-gates-*` 目录；文中这些路径只作历史记录，哈希、退出码与结论保留，
> 但不能再按路径查找原始文件。早期截图存放在 `docs/images/`。文档与证据的等级划分见
> [README.md](README.md)（docs 索引）。**未通过自动手段验证的项在状态列如实标注**，
> 不把“代码存在”写成“已验收”。

## 0. 当前验收矩阵（2026-12-15）

### 0.1 当前状态矩阵

| 层次 / 能力 | 状态 | 证据 | 已知边界 |
|---|---|---|---|
| 契约层 `pinfall-types`：领域类型、HeatField schema、错误、4 位小数与字典序规则 | 自动测试通过 | `cargo test -p pinfall-types`（Linux 2026-12-15：59 单元 + 13 契约） | 契约文本见 [contracts.md](contracts.md)；无平台相关行为 |
| 数据管线 S1–S4（ingest / geo / keywords / heat） | 自动测试通过 | Linux：ingest 69 单元 + 8 replay + 5 sources_config；geo 28 + 2 coverage + 5 golden + 1 load_budget；keywords 25 + 2 combinations + 2 golden + 2 performance + 1 real_corpus + 4 stats；heat 23 + 14 golden + 1 performance | 3 个联网用例 ignored；来源可达性与 3 个不可达源见 [sources.md](sources.md) |
| 地图资产 `mapgen`（PFGRID v1） | 自动测试通过 | `cargo run -p pinfall-mapgen -- --verify`；Linux：mapgen 34 单元 + 3 bin + 1 coverage + 4 lakes + 4 world_asset | 1°/0.5° 栅格，61 个首府例外与 62 个单格国家是分辨率事实，见 §0.2 与 [backlog.md](backlog.md) 第 9、10 项 |
| 存储 / 编排 / 导出（store / pipeline / export） | 自动测试通过 | Linux：store 2 单元 + 26 集成；pipeline 4 + 1 golden + 17；export 15 | 真实断电与父目录 fsync 未验证（[backlog.md](backlog.md) 第 6 项） |
| CLI 与单 exe 分派（collect/build/export/replay/diff/bench/clear） | 自动测试通过；Linux 实跑 | Linux：cli lib 16 + diff 4 + end_to_end 9；app bin 9（含 `wants_cli` 分派）；M5.1 已实跑 `pinfall-app --internal-cli --help/build/export`，与 `pinfall-cli` 的 digest 一致 | 只在 Linux 沙箱验证命令行；Windows 终端里的 `AttachConsole` 行为未验证 |
| 桌面壳：主窗、悬停、检查器、浮窗、托盘、刷新调度、真实新鲜度、设置 v2、单实例、减少动画、打开本地库 | 代码与单测完成，**Windows 真机未验证** | Linux：`cargo test -p pinfall-app --lib`（88 个库测试）+ app bin 9 | 单 exe 版从未在 Windows 上启动过；视觉基线、托盘/单实例/对话框/减动均为**待 Windows CI/真机** |
| 单 exe 便携包：ZIP、许可、PE 导入、`verify-package.ps1` | 脚本与 CI 定义已完成，**未在 Windows 跑过** | `scripts/package-windows.ps1`、`scripts/verify-package.ps1`、`.github/workflows/{ci,release}.yml`；CI 断言包内可执行文件数 == 1 | 单 exe 版 CI 的打包步骤被 clippy 失败挡住未执行；字节数、ZIP/EXE SHA256 **仍无 CI 产出**，本文不预填 |
| 阶段四 · 壁纸 / 屏保 / 锁屏 | 评估完成（按决策不实现） | [backlog.md](backlog.md) 第 15 项的决策记录；2026-12-12 已删除 `capability.rs` 的探测与托盘禁用项 | 无任何实现产物，也不保留占位入口 |
| 验收 · 480 分钟长时浸泡 | 可选、**未验证** | `scripts/verify-soak.ps1`；历史两次中断（5006.801 秒 / 84 样本、242.398 秒 / 5 样本 `0xC000013A`） | 不是功能完成门禁；方法与指标见 [soak-test.md](soak-test.md)，待办见 [backlog.md](backlog.md) 第 7 项 |
| 跨平台 | Linux 仅「能编译 + 跑测试」；macOS / ARM64 未验证 | Linux 2026-12-15：`cargo test --workspace --offline` = 497 通过 / 6 失败 / 3 ignored | 6 个失败全在 `pinfall-render --test headless`（沙箱无 wgpu 适配器）；Linux 无窗口/托盘/对话框验证，不构成支持声明 |

说明：

- **测试计数口径**：上表数字来自 2026-12-15 Linux 沙箱 `cargo test --workspace --offline`：
  **497 passed / 6 failed / 3 ignored**（`pinfall-app` 需临时打开 eframe 的 `x11` feature，
  未提交，跑完已还原）。6 个失败全部是 headless GPU 用例在无适配器环境下的预期失败，
  **不是代码回归**，也不能当作 Windows 门禁结果。Windows 侧已有 CI 证据：
  `cargo test --workspace --locked -- --skip frame_time_budget_for_360x180_and_200_hotspots`
  与 headless 帧时间步骤在该 runner 上**通过**；同一 job 的 clippy 失败使后续打包链未执行
  （见 [backlog.md](backlog.md) §18）。
- **Windows 数字一律待 Windows CI**：本文 §0.2 及 §1–§8 的冷启动、CPU、内存、帧时间、哈希、
  窗口句柄、PE 子系统等全部来自 2026-12-12 双 exe 旧候选，只作历史对照。单 exe 版没有实测数字，
  不拿旧数据冒充。
- **功能完成门禁**（不是长时浸泡）：`cargo test --workspace --locked`、`cargo clippy --workspace
  --all-targets --locked -- -D warnings`、`cargo fmt --all -- --check`、
  `cargo run -p pinfall-mapgen -- --verify`，以及地理覆盖断言与来源配置校验。
- 480 分钟长时浸泡**不是功能完成门禁**，只是发布后的可选观察项，且仍未验证；浸泡跑满也不改变
  覆盖断言的结论。

### 0.2 覆盖事实

| 项目 | 已核实事实 | 证据 |
|---|---|---|
| 地图 | Natural Earth 1:50m 国家多边形栅格化为 1°（360×180）与 0.5°（720×360）两档，并按 1:50m `lakes` 扣除水体（扣湖后陆地 1° 22,595 格、0.5° 88,762 格）；小于 1/4 格的岛礁不按面积生成；Somaliland、N. Cyprus、Siachen 记为「陆地无国家」（索引 1）；LABEL_X/LABEL_Y 最小可见性保证每国至少 1 格（单格国家 1° 79 个、0.5° 62 个）；`--verify` 仍只校验 6 个城市与 3 个岛屿；单格国家的形状压缩与 61 个首府例外是分辨率事实，见 [backlog.md](backlog.md) 第 9、10 项 | [map-asset.md](map-asset.md) §5、§6、§7、§10 |
| 国家 | 资产国家表含 237 个 ISO2，1°/0.5° 两档均 237/237 至少一格 | `assets/world.grid.v1.meta.json`、[geo-coverage.md](geo-coverage.md)、[map-asset.md](map-asset.md) §5 |
| 城市 | 源为 GeoNames `cities15000` 共 34,274 行（人口 ≥ 1.5 万或首都），另有 Natural Earth populated places 与 admin1；**没有 admin2/区县**（是否补区县见 [backlog.md](backlog.md) 第 8 项） | [prep.rs](../crates/pinfall-geo/src/prep.rs) |
| 来源 | M6.5 起：内置完整清单 **46 个源**（45 RSS + GDELT GKG），桌面 `app` 预设 **23 个 RSS**（由 5 秒超时、4 路并发、`deadline_secs=45` 采集）。app 的 23 个 id 与 full 的前 23 个完全一致：BBC、Guardian、NPR、Al Jazeera、France 24、DW、RFI、CBC、SBS、UN News、CNA、韩联社、The Hindu、人民网、中国新闻网、新华网英文、CGTN、The National、Africanews、Ars Technica、Le Monde（fr）、tagesschau（de）、El País（es）；full 另含 22 个 RSS（新华网时政、环球时报、Euronews、Politico EU、EUobserver、Japan Times、Focus Taiwan、海峡时报、SCMP、NYT、WSJ、FT、Economist、MEE、The Verge、WIRED、MIT Tech Review、IEEE Spectrum、Science、Nature、STAT、WHO）与 GDELT。2026-12-15 实测：9 个可达（2026-12-12）、4 个真实采样可达（euobserver/science/nature/africanews）、8 个不可达但保留（BBC/Guardian/Al Jazeera/DW/NYT/Le Monde/tagesschau/El País），其余未复测。**不是全球覆盖**：这是「结构性覆盖 + 明确的不可得源」，可持续性见 [sources.md](sources.md) §2 | [sources.md](sources.md) §2 |
| 窗口完整性 | 构建合并库内同窗口文档与本次抓取文档（按 `DocId` 去重，本次优先）；桌面端右下显示完整/部分/未知三态覆盖摘要，旧数据与文件源显示「未知」 | [pipeline.rs](../crates/pinfall-pipeline/src/pipeline.rs)、[store.rs](../crates/pinfall-store/src/store.rs)、[app.rs](../crates/pinfall-app/src/app.rs) |
| 冷启动 | **历史候选（2026-12-12 双 exe 旧候选）**：release 两轮复测中位数 526 ms（内嵌演示）/ 730–748 ms（八日真实库）；原计划目标 `< 400 ms` 未达成，预算已在 [performance.md](performance.md) §0.1 显式修订为 `≤ 1500 ms`。**单 exe 版没有实测数字，待 Windows CI/真机复测** | [performance.md](performance.md) §0.1（历史） |

### 0.3 产品面收敛（2026-12-12，历史决策）

> **后续变化（2026-12-15 注）**：本节描述的「桌面端单一快照导出与地图对比模式」也已在
> M4.1（`2464fb0`）从桌面端删除，桌面壳收敛为单一观看窗口，回放/对比/导出只保留在 CLI；
> M5.1（`a9d01cc`）再把发布包收敛为**单个 `pinfall-app.exe`**，CLI 由同一 exe 的参数分派提供。
> 本节保留当时的产品决策记录，现状以 §0 当前矩阵为准。

本轮只做减法与收敛，把产品身份收回到「常驻桌面、低干扰的热度感知器」。以下改动是**界面与代码
现状**，旧走查记录仍按日期保留在本节之后的各小节。

删除：

- 平台层：壁纸/屏保能力探测（`DesktopCapabilities` 的 `wallpaper`/`screensaver`/`transparency`
  字段与托盘子菜单）、窗口透明特效（`WindowEffects::transparent`、`EffectKind::Transparent`
  与运行期 `SetLayeredWindowAttributes` 写入）、托盘三档尺寸预设（`WindowSize`）。
- 应用层：右下「已点亮国家数」、检查器「相关地点」与 7/28 天切换（固定为单条 28 天曲线）、
  顶栏 `∆` 窗口对比面板与四格式导出面板。
- 计算层：关键词共现簇（`KeywordCluster`、`KeywordSet.clusters` 与夹具字段），因为 `HeatField`
  不携带、UI 不展示、导出不输出。

新增与修改：

- 顶栏收敛为「应用名 + 日/周/月 + 当前窗口 + 上一/播放/下一 + 一个溢出菜单」；语言切换、浮窗、
  对比与导出都移入溢出菜单。
- 对比改为**地图叠加模式**：在当前窗口点阵上叠加新增/消失/升温/降温标记，并在顶栏下一行显示
  一行摘要；切换窗口时自动重算，无本地库或无上一窗口时菜单项禁用并说明原因。
- 导出收敛为**单一「导出当前快照」**：原生保存对话框，固定 canonical HeatField JSON，
  默认名 `pinfall-<granularity>-<YYYYMMDD>-heatfield.json`；取消时不落盘。
- 检查器关键词只展示 Top 5，其余以数量提示收口；托盘只剩显示/隐藏、置顶、点击穿透、退出。

由此产生的文档与验证状态：`docs/wallpaper-evaluation.md` 已删除，决策记录转入
[backlog.md](backlog.md) 第 15 项；`docs/contracts.md` 的 `KeywordSet` 改为
`{ window, keywords, place_tf }`；`cargo test --workspace --locked` 为 477 通过 / 0 失败 /
3 ignored（**历史计数**，仅对应当时的双 exe 旧候选；当前 Linux 计数为 497 通过 / 6 失败 / 3 ignored，
6 个失败是无 GPU 适配器的 headless 用例，见 §0）。本轮已用两个真实日窗口的
测试库重做对比模式真机走查，见 §0.4；§8 中涉及已移除界面的条目在所在小节开头标注为历史证据。

### 0.4 对比模式真机证据（2026-12-12，历史）

> **历史证据：地图对比模式已在 M4.1（`2464fb0`）从桌面端删除**，CLI 的 `diff` 仍在。
> 本节只记录当时的实现与走查，不代表当前界面。

使用 `pinfall-cli-diff-json` 生成的两日窗口库（`2026-12-10` 与 `2026-12-11`，均为 `day`），
以 release 构建启动 `pinfall-app --db <库>`，真实鼠标操作：

- 开启「对比上一窗口」后，摘要显示
  `对比 12-10 00:00 → 12-11 00:00 · 新增 2 · 消失 1 · 升温 1 · 降温 1`；
  地图上出现新增空心圆、升温上三角、降温下三角。证据：
  [compare-mode-20261212.png](images/compare-mode-20261212.png)。
- 切到最早窗口后，对比模式自动关闭，摘要与标记全部消失，并显示
  `当前已是最早窗口，没有上一窗口可对比`。证据：
  [compare-earliest-20261212.png](images/compare-earliest-20261212.png)。
- 真机走查抓到一个方向缺陷：`default_diff_pair` 在当前已是最早窗口时会退到后一个窗口，
  导致摘要出现 `12-11 → 12-10` 的反向对比。已改为返回 `None`，由界面关闭对比并提示
  `diff.no_previous`；`diff_default_pair_uses_previous_window` 同步覆盖最早、中间与不足两窗
  三种情况。

### 0.5 浮窗位置记忆真机证据（2026-12-12，双 exe 旧候选）

- 首次打开：浮窗吸附主窗右下角，窗口矩形 `1806,1088,2226,1340`。
- 拖到主窗左侧后松手：600 ms 防抖把位置写入
  `%APPDATA%\Pinfall\settings.json` 的 `float_position: [370.66666, 273.33334]`
  （150% 缩放下对应物理左上角 `556,410`）。
- 关闭浮窗再打开：回到 `556,410,976,662`，不再吸附右下角。
- 退出应用、重启并再次打开：仍在 `556,410,976,662`。
- 把 `float_position` 手工改成 `[-5000,-5000]` 后重启：浮窗被夹到
  `0,0,420,252`，完整落在最近显示器工作区内。
- 走查结束后已把用户 `settings.json` 恢复为只含 `language` 的原始内容，不残留测试状态。

### 0.6 发布包启动黑窗修复（2026-12-12，历史双 exe 布局）

> 本节的双 exe 子系统断言已随单 exe 收敛失效；当前唯一 exe 仍要求 GUI 子系统（2），
> 见 §4.4。

- 根因：`pinfall-app` 的 Rust 入口没有声明 Windows 子系统，release 二进制落为控制台子系统；
  双击或从资源管理器启动会先出现一个 PowerShell/控制台黑窗。
- 修复：`crates/pinfall-app/src/main.rs` 增加
  `#![cfg_attr(all(not(debug_assertions), target_os = "windows"), windows_subsystem = "windows")]`；
  debug 构建保留控制台，release 构建为 GUI 子系统。
- 防回归：`scripts/pe-imports.ps1` 增加 `Get-PeSubsystem`；`package-windows.ps1` 与
  `verify-package.ps1` 都硬失败要求 `pinfall-app.exe` 子系统为 2（GUI）、
  `pinfall-cli.exe` 为 3（控制台）。
- 打包实测（默认实时改动后重新打包）：`dist/pinfall-windows-x86_64.zip`，19,345,193 字节，
  SHA256 `6291de49cab2bb7cb869023931b769eeacf3950b2d053056d6671f540326d438`；
  `pinfall-app.exe` 17,827,840 字节，SHA256
  `78a1aae57409d6977a1bbf56e17baaeaa5b385c4bbd3384670e0fb681fa615ab`；
  `pinfall-cli.exe` 20,325,376 字节，SHA256
  `36682b6594ee51145b149600efb37ed5b66b7907dd557547a4d867e1fe6edc58`；
  `verify-package.ps1` 退出 0，312 个第三方包、580 份许可、4 种离线导出全部通过。
- 真机启动打包后的 `pinfall-app.exe --demo`，枚举到的可见窗口只有
  `Window Class|Pinfall` 与 `Winit Thread Event Target`，**没有 `ConsoleWindowClass`**；
  即不再出现命令行黑窗。

### 0.7 默认实时体验（2026-12-12，历史记录）

> 默认实时模式仍然保留，但采集已改为「用 `current_exe()` + `--internal-cli` 重新执行自身」，
> 不再调用同目录 `pinfall-cli.exe`；刷新调度、新鲜度与失败退避见 §0 当前矩阵。

- 默认无参数启动改为实时模式：GUI 先显示不透明加载层，后台调用同目录
  `pinfall-cli.exe build --window day --live --sources-preset app`，成功后主线程打开
  `%LOCALAPPDATA%\Pinfall\pinfall-live.sqlite` 并替换占位状态；`--demo` 保留为完全离线入口。
- app 预设 `fixtures/ingest/sources.app.json` 在 M6.1 是 8 个 RSS，M6.2 起扩到 **20 个 RSS**，
  M6.5 起 **23 个 RSS**（加 Le Monde / tagesschau / El País），
  5 秒超时、**4 路并发**、不重试、不含 GDELT；完整清单仍是 `--sources-preset full`
  （46 源、10 秒、8 路、`deadline_secs=600`）或 `--sources`。默认不用 GDELT 的原因是按日
  窗口会下载当天全部 15 分钟批次，启动时间不可接受。
  **M6.2（2026-12-15）更新**：本轮把采集从串行改成有界并发 + 全局截止，预算重算见
  [sources.md](sources.md) §2；20 源全失败的实测 25.92 秒（4 路、TEST-NET 地址）。
  **M6.5（2026-12-15）复测**：23 源同法 30.67 秒，仍压在 45 秒截止内，因此三个非英语源
  同时进入 app；三语分词/停用词/词干与 `kw 0.3.0` 见 [sources.md](sources.md) §8 第 17 条。
- 容错（**M6.1 更新 / M6.2 扩展**）：`app` 与 `full` 预设都打开
  `Pipeline::with_partial_sources(true)`，单个来源失败记录警告并继续；全部来源失败才报错。
  此前 `full` 保持严格，会让一个不可达来源整批中止。**源的重要性第一**：BBC / Guardian /
  Al Jazeera 保留在清单里，当前环境不可达只体现为运行期健康状态，不作为移除依据。
  M6.2 起每个来源都有结构化结局（`source_statuses`：成功/失败/超时/取消），
  `build` 会打印 `sources=N ok=… failed=… timeout=… cancelled=…`；
  **M6.3（2026-12-15）更新**：父进程预算从 45 秒抬到 **60 秒**，采集层 `deadline_secs`
  保持 **45 秒**，两者不再同刻，截止后留 ≥15 秒完成 partial 构建与落库。
  `build --live` 成功后额外写出 `<db>.sources.json`（结构化旁车文件），桌面壳读它而不是
  解析 stdout：顶栏显示 **`N/M 源可用`**，全部成功时弱化显示、部分失败时加 `⚠` 与热度高色、
  悬浮列出每个非成功来源的名字与原因；`--demo`、无本地库、文件缺失/损坏或与当前快照
  对不上时不显示任何数字。**Linux 离屏断言只覆盖布局与文案，Windows 视觉基线仍未做**
  （backlog 第 18 项）；N/M 的语义是「最近一次成功写入的刷新」，不是来源可达性的承诺。
- 真机实测捕获并修复 GDELT 非 UTF-8 字节导致整批被拒的问题：`parse_csv` 先做 lossy
  UTF-8 转换，坏字节替换为 U+FFFD，再由字段规则决定是否跳过；新增
  `invalid_utf8_does_not_drop_the_whole_batch` 回归。
- 隔离 `LOCALAPPDATA` 后无参数启动：生成 `pinfall-live.sqlite` 与快照镜像；枚举窗口为
  `Window Class|Pinfall`，另有一个 **0×0** 的 `PseudoConsoleWindow`，没有可见控制台；
  该 0×0 窗口不是黑窗。
- 默认启动耗时受网络影响，未固定成可比较数字；`performance.md` 的 544 ms 只适用于 `--demo`。
  跨网络、跨运营商的验收仍为未完成项，见 backlog 第 17 项。

## 1. 结论总览（2026-12-11/12 Windows 真机，历史证据）

> 下表 16 项全部来自双 exe 旧候选。第 11、13、14、16 项对应的回放、地图对比与位置记忆控件中，
> 回放与对比已在 M4.1 从桌面端删除（CLI 的 `replay`/`diff` 仍在）；浮窗位置记忆保留。
> 现状请回到 §0 当前矩阵，不要把本表当作当前版本的功能清单。

| # | 走查项 | 状态 | 证据 |
|---|---|---|---|
| 1 | 主窗：点阵世界地图 + 顶部时间轴 + 左下角图例 + 右下统计 | 通过 | `images/main.png` |
| 2 | 悬停浮现：地点名 / 中英名 / 趋势 / 热度 / Top 关键词 | 通过 | `images/hover.png` |
| 3 | 点击下钻：检查器（热度、来源数、报道数、固定 28 天曲线、Top 5 关键词） | 通过 | `images/inspector.png`；旧记录中的 7/28 切换与相关地点已于 2026-12-12 移除，见 §2.2 |
| 4 | 桌面浮窗：独立无边框窗口，迷你点阵 | 通过 | `images/float.png` |
| 5 | 中英切换：整窗文案、托盘菜单、窗口标题同步 | 通过 | 文字证据见第 2.4 节（当时切换后标题为 `World heat watch`）；副标题键已于 2026-12-12 删除，标题现固定为 `Pinfall` |
| 6 | 语言持久化：写入 `%APPDATA%\Pinfall\settings.json`，重启后生效 | 通过 | 文件内容 `{"language":"zh"}`，重启后为中文 |
| 7 | 离线只读快照：用 CLI 导出的 HeatField JSON 启动 | 通过 | 见下方第 3 节实测记录 |
| 8 | 真实数据联调：RSS + GDELT → 锚定 → 关键词 → 热度 → 地图 | 通过 | `images/live-main.png`、`images/live-map-preview.png` |
| 9 | 托盘：图标创建、右键菜单与全部命令 | 通过 | 真实鼠标右键打开菜单并逐项点击，见第 8 节 |
| 10 | 置顶 / 点击穿透 | 通过 | Win32 扩展样式实测，见第 8 节；同节的「窗口透明」已于 2026-12-12 移除 |
| 11 | 时间轴回放（播放/步进）与 ←/→/空格快捷键 | 通过 | 真实键盘输入驱动播放、←/→ 步进与空格暂停，见第 8.4 节 |
| 12 | 周/月窗口切换 | 通过 | 真实库三粒度快照切换，见第 5.3 节 |
| 13 | 地图对比模式：摘要方向、叠加标记、换窗重算、关闭无残留 | 通过 | 两日真实窗口库真机走查，见 §0.4；`images/compare-mode-20261212.png` |
| 14 | 最早窗口无上一窗口时关闭对比并提示 | 通过 | 同上；`images/compare-earliest-20261212.png` |
| 15 | 浮窗位置记忆：拖动→关闭重开→退出重启 | 通过 | 见 §0.5；settings.json 写入 `[370.66666, 273.33334]`，重启后窗口仍在 `556,410,976,662` |
| 16 | 浮窗位置越界夹取 | 通过 | 见 §0.5；`[-5000,-5000]` 被夹到 `0,0,420,252` |

## 2. 实测记录

### 2.1 主窗与视觉

- 当前最终解包包冷启动到主窗句柄：演示模式 805 ms、八日真实 SQLite 822 ms；早期 984 ms 仅作历史基线。
  这三个数属**更早一轮的解包走查**（该轮未在本文固定应用 SHA256），与
  [performance.md](performance.md) §0 当前 ZIP 解包二进制（应用 `4c8be8c6…`）的 536/707 ms、
  §0.1 当前工作树 `cargo build --release` 产物（`5bbd8b8a…`）的 526 / 730–748 ms 是三个不同测量对象，
  协议与轮次也不同，**不能直接比较、也不能取其中最小值当作优化收益**。
  窗口在 150% 缩放下自适应收进屏幕（逻辑尺寸 1280×800 被 `fit_to_screen` 收窄到屏幕可用区域，无溢出）。
- 150% 缩放下点阵清晰、无锯齿跳变；悬停命中半径内可直接点中相邻城市点。
- **本轮修复**：图例与右下统计原先直接压在南极洲点阵上，文字与点位互相干扰；
  已改为先排整行再垫一层取 `palette.canvas` 的半透明底（见 `crates/pinfall-app/src/app.rs`
  的 `paint_legend`/`paint_stats`），修复后见 `images/main.png`。

### 2.2 悬停与检查器

- 悬停 `乌克兰` 显示：升温 ↑上升 / 当前热度 74% / 关键词 `ceasefire`、`停火`。
- 点击同一热点打开右侧检查器：独立来源 22 · 报道 96、热度曲线 7 天/28 天切换、
  “历史数据不足”占位、相关地点为空列表时不伪造内容。
  **历史证据**：7/28 切换与「相关地点」已在 2026-12-12 产品面收敛中移除；当前检查器固定
  单条 28 天热度曲线，关键词只展示 Top 5，其余以数量提示收口（本段其余观测未受影响）。
- 检查器关闭按钮与地图点击选中互不干扰。

### 2.3 浮窗

- 顶部工具条的浮窗按钮可独立打开无边框迷你地图窗口（420×252 物理像素），
  与主窗并存；双击浮窗可吸附回主窗位置（代码路径 `snap_to_main`）。
- P2.4 真机复验（发布包，`--db` 双窗口库）：点「浮窗」后出现独立窗口
  「Pinfall 浮窗」（约 320×200、无边框圆角、右上角 ✕、内含简化点阵地图），
  主窗不隐藏、按钮转为高亮；再次点击后浮窗从窗口列表消失、主窗完好、进程不退出。
  Win32 侧读扩展样式：浮窗句柄 `3408558` 的 `ExStyle=0x40118`，**`WS_EX_TOPMOST` 置位**，
  主窗 `0x40110` 未置位——即“浮窗置顶”是操作系统层面的真实标志，不是自述。
  浮窗位置记忆于 2026-12-12 重测，见 §0.5；视觉截图仍取自修复前的旧构建。

### 2.4 语言与设置

- 中文 → 英文切换后，顶栏、时间轴、图例、检查器、托盘菜单文案全部切换。
  当轮实测时窗口标题同步为 `World heat watch`；**历史证据**：`app.subtitle` 键已于 2026-12-12
  删除，两种语言下窗口标题现在都是 `Pinfall`。
- 设置写入 `%APPDATA%\Pinfall\settings.json`，重启后按 `"zh"` 恢复中文。
- 在 agent 沙箱内启动时会被拒绝写入 `%APPDATA%`，界面显示
  “设置保存失败：settings io error: 拒绝访问。(os error 5)”。**这是测量环境的
  沙箱限制，不是应用缺陷**：同一 exe 在非沙箱进程里启动后写入成功。
- 当前代码新增损坏/不可读设置恢复默认值并显示警告，以及同目录临时文件、`sync_all`、
  `rename` 的原子保存；单元测试已覆盖恢复和失败清理。最终解包包也已用 16 字节畸形
  `settings.json` 实测：进程保持响应并显示“设置读取失败，已恢复默认值：settings json error…”，
  原损坏文件 SHA256 前后不变。截图与哈希见
  `dist/package-verification-final/gui-corrupt-settings/`（`window.png`、`result.json`；历史路径，已删除）。

### 2.5 离线只读快照

- `pinfall-cli export --format heatfield` 产出的 `pinfall-day-20261210-heatfield.json`
  可直接用 `pinfall-app <path>` 打开，界面不显示 demo 提示，渲染 3 个热点/5 个关键词。

## 3. 真实数据回归（schema v2，2026-12-11）

本轮使用人民网 RSS 与固定的 GDELT `20261211120000.gkg.csv.zip` 真实批次，窗口为
`2026-12-10T13:00:00Z..2026-12-11T13:00:00Z`。固定地址按设计只读取单批样本，因此这里校准的是
该样本在所选窗口内的记录，**不是完整 24 小时 GDELT 清单覆盖量**。固定批次用于排除 GDELT
清单发布延迟对算法验收的干扰；动态 `lastupdate.txt` 的单批两小时 404 回退与完整窗口聚合、
缺批硬失败分别由离线传输测试覆盖，不宣称本次动态联网路径已验收。

结果：`docs=939 cells=536 keywords=200`，`schema=2`，
`algo_version=heat-0.2.0+geo-0.2.0+kw-0.2.0`。本轮关键词展示与停用词修复后，同一批次
重新构建的摘要为
`57b740fade9190eebb8843be4eb8403b422aff7a4897ffff84b8c3cb079cea2b`
（修复前为 `004dba3c…`；文档数、地点格与关键词条数完全一致，差异只来自关键词词项文本）。

| 回归观察点 | 结果 |
|---|---|
| `place_id=AI` 或 `TV` 的国家噪声 | 0 条 |
| Top 关键词中的 `new/news/us` | 0 条 |
| Top 30 关键词是否仍是词干 | 0 条（`business`、`announcement`、`company`，不再是 `busi/announc/compani`） |
| Top 30 中的日历/数词噪声（`year/day/two/dec/december`） | 0 条 |
| 无历史基线地点的状态 | 全部为 `unknown`，不再出现 `erupting` |
| 热度前列国家 | 美国 283 篇、英国 122 篇、日本 67 篇、印度 98 篇 |
| 旧 schema v1 快照 | 明确返回 `UnsupportedSchema`，不静默混读 |

修复后的真实 Top 20 关键词（`df` 为文档数，按快照顺序）：business 41、announcement 35、
company 31、ai 27、dies 31、india 29、company announcement 30、global 30、rate 21、
christmas 29、points 11、monkey 24、punch 23、times 23、uk 23、markets 22、open 19、
take 20、prices 18、state 18。`year`、`day`、`two`、`dec`、`december` 已从榜上消失。

仍需继续处理的残余噪声（如实记录，不宣称已解决）：`dies`、`times`、`open`、`take`、
`face`、`points`、`local`、`listings`、`people`。这些是新闻文体高频动词与泛称，
需要语料级词表或权重方案，而不是继续在停用词表里逐个追加。

### 3.1 修正旧结论与剩余问题

1. **旧“华盛顿重复”判断撤回**：4140963 是华盛顿哥伦比亚特区，5549222 是犹他州
   Washington，不是同一都市区；没有同文双出证据时不应合并。
2. **小城市排名不自动等于错锚**：道格拉斯、Barrow in Furness 等必须逐条对照原文、
   GeoHint 类型与坐标判断。当前已修复 country/state hint 产生城市及同名城市无距离
   约束的确定性缺陷，但尚未完成城市级全量精度审计。
3. **英文展示质量（已修复，2026-12-11）**：关键词输出改为「统计按词干、展示用表层词形」。
   窗口内每个词干记录表层词形计数，展示取出现次数最多者，并列取字典序最小，
   短语按逐词表层词形拼接；词干仍是去重与排序的连接键。
   回归证据：`cargo test -p pinfall-keywords` 覆盖最频繁词形、并列取小、短语拼接三条断言；
   离线快照摘要为 `af91e8c0…`，两次构建字节一致。残留限制：词干合并本身会把
   `busy` 与 `business` 归为同一词项，展示只能选其中一个词形，这属于词干统计的口径而非展示缺陷。
4. **GDELT 最终一致性**：真实清单曾连续多个新批次 404。采集器现在只对 404 回退
   最近两小时内的 8 个前序批次，每次记录警告；全部不可用仍硬失败。真实回归使用
   固定可下载批次，动态路径仍需在网络稳定时复验。

### 3.2 连续八日真实窗口与关键词基线校准（2026-12-12）

此前完整构建虽然保存了历史文档，但 `build_and_store` 只把当前窗口文档交给关键词阶段，
因此 `burst` 的历史基线实际恒为空。修复后从本地库读取
`window.start - keyword.burst_baseline_days .. window.start` 内已锚定文档，与当前窗口文档
按 `DocId` 去重后交给关键词阶段；历史文档不进入当前窗口报道计数或地点热度历史基线。
离线回归 `build_and_store_supplies_keyword_baseline_documents` 在修复前明确失败于
“关键词阶段没有收到窗口前已入库的基线文档”，修复后通过。

当前 `heat-0.3.0+geo-0.2.0+kw-0.2.0` release CLI 对同一组固定 GDELT 批次
`20261204120000..20261211120000` 重新构建了连续、不重叠的八个日窗口（每天 `13:00Z` 右边界）。
本次结果同时包含同源同标题去重、关键词历史基线和地点局部 TF 集中度，不能与旧 `run1` 或
`run2-fixed` 的摘要直接做“只改一个算法”的归因：

| 窗口结束（UTC） | docs | cells | 非零 `velocity_z` | 非零 burst | 当前 digest |
|---|---:|---:|---:|---:|---|
| 12-04 13:00 | 714 | 539 | 0 | 0 | `65bab3855bff…` |
| 12-05 13:00 | 448 | 414 | 354 | 176 | `e9313cb9463f…` |
| 12-06 13:00 | 395 | 351 | 318 | 190 | `95924edeae04…` |
| 12-07 13:00 | 779 | 619 | 600 | 160 | `689ef834ae34…` |
| 12-08 13:00 | 787 | 567 | 553 | 182 | `de168fa42d18…` |
| 12-09 13:00 | 1056 | 665 | 645 | 171 | `6fa06e4f5cc4…` |
| 12-10 13:00 | 1104 | 640 | 625 | 173 | `c1b334ae316b…` |
| 12-11 13:00 | 775 | 536 | 516 | 187 | `00c7a4772386…` |

首日没有已入库历史，非零 burst 为 0 是合法冷启动；第二日起出现真实非零结果。当前高突增样本
包括 12-06 的 `schumer`（34.1839）和 12-11 的 `monkey`（141.8378）；这里只把它们作为可回到
原始文档继续抽查的线索，不把高数值本身当作关键词准确率证明。

旧 `run2-fixed` 的八日 docs 总数为 7362，当前为 6058。逐窗口只读 SQL 对比表明：当前文档 ID
全部是旧集合的子集，没有新增 ID；减少的 1304 条在各自窗口内全部能与保留文档匹配同源同标题，
符合当前去重契约，不是 heat 0.3.0 自己丢文档。由于这一输入变化，旧记录中“地点集合、state、
trend、来源数与 velocity_z 全部不变”的比较断言在本次校准上明确失败，不能继续作为当前证据。
当前结果应视为新的八日基线；局部 TF 的数学口径另由金样证明，真实运行只证明该实现能在这些
固定批次上完整构建并产出可追溯快照。

证据边界：结果库与采集/比对脚本位于 `%TEMP%\pinfall-multiday\run3-heat03`，是本轮实测证据
而非随包数据；离线自动回归由仓库测试承担。八日序列足以证明“前一窗口历史已进入计算”，但
**不足以证明完整 28 日基线已预热，也不证明跨月、缺失窗口、全部议题排序或地点精度均已验收**。

## 4. 发布包复验（P1–P2.7，2026-12-11/12，历史双 exe 布局）

> **布局已变更**：本节及 §4.1–§4.3 的所有打包、哈希、PE 子系统与解包证据都属于
> `pinfall-app.exe` + `pinfall-cli.exe` 的双 exe 旧包。M5.1 起发布包只有 `pinfall-app.exe`，
> 这些哈希与子系统断言不能用于当前包；当前单 exe 打包状态见 §4.4。

- `scripts/package-windows.ps1` 从锁定的 Windows 应用/CLI 依赖图生成许可清单：312 个外部包、
  577 份许可或通知文件；逐行检查 `THIRD_PARTY_INDEX.csv`，无空许可字段、无失效文件路径，
  `epaint_default_fonts` 的 Hack/OFL/UFL/图标字体许可均在包内。
- ZIP 改为按条目名排序的流式写入，并显式固定每个条目时间。P1 构建两次重打包为
  `9225a6b4…`；P2 本地库接入后为 `e9914ff5…`；P2.1（感知压缩与来源标注）两次重打包均为
  `c039ec8056d24d3f4fb5270cf46dcc5171eb0036b98d61ecbbe263cd41d9ec54`；P2.5（顶栏响应式 + GDELT UA 修复 + 真机回放 + 关键词泛词治理）两次重打包均为
  `4a3c24e08f054b3b44d7c2d787ff71ad568d1f3aa22a2eba2e646d8b0ed9a386`；P2.7（托盘透明修复）两次重打包均为
  `acfce4403c3d7de40d4eec8455c7820601a39bf5bc9acbe388bf9597ed1b8851`，可复现性保持。
- 将 ZIP 解压到 `%TEMP%\pinfall-pkg-p2-*` 后：①默认启动（当时是内嵌演示数据）主窗句柄 `722500`；
  ②`--db <真实库>` 启动主窗句柄 `394770`。P2.1 包解压到 `%TEMP%\pinfall-pkg-p21-*` 后以
  `--db` 启动主窗句柄 `460754`；P2.5 包解压到 `%TEMP%\pinfall-pkg-p25` 后以 `--db` 启动主窗句柄
  `1902174`；P2.7 包解压到 `%TEMP%\pinfall-pkg-p27` 后以 `--db` 启动主窗句柄 `0x3A0646`，
  并在该包上真实点击托盘菜单验证透明与退出（见第 8 节），进程路径属于临时目录、无提前退出。
  均在验证后主动停止测试进程，不记为崩溃。
- release 地名库故障注入：资产缺失时构建脚本退出 101 并给出生成指引；显式
  `PINFALL_GAZETTEER_BOOTSTRAP=1` 的 `geo-prep` 引导路径与正常非空资产构建分别通过。
- 全仓 `cargo test --workspace --locked`、Clippy `-D warnings`、fmt、`git diff --check`
  与 `pinfall-mapgen --verify` 全部通过。GitHub Actions 工作流已经加入；本段写于 2026-12-12，
  当时尚未在远端触发，不记为“远端 CI 已通过”——远端实跑结果见本节 2026-12-15 补记。
- **数据源真实缺陷（本轮修复）**：GDELT 对含 `example.invalid` 的 User-Agent 直接返回 404，
  同一地址不带 UA 是 200。示例配置用的正是这个占位域名，线上采集会把“被拦”误读成“批次未发布”。
  现在 `user_agent` 含占位域名会在配置校验阶段硬失败并说明原因，示例与测试夹具改用真实联系方式占位；
  详见 `docs/sources.md` §7.4。
- **双真实窗口 + 交互回放（已验收）**：修正 UA 后，向同一个库先后构建
  `2026-12-10T13:00Z..2026-12-11T13:00Z`（digest `57b740fa…`）与
  `2026-12-10T14:45Z..2026-12-11T14:45Z`（digest `2df1360a…`），两次都是真实 GDELT 批次、
  939 docs / 536 cells / 200 keywords。真机点按 ▶ 后：顶栏时间轴在
  「14:45 → 14:45」与「13:00 → 13:00」之间每 4 秒切换并循环，副标题随之更新
  （当轮顶栏还显示副标题；该 i18n 键已于 2026-12-12 删除）；
  同一会话的 `PLAYBACK_STEP` 日志连续记录 11 次窗口切换，起始/结束时刻与库内两个快照完全一致。
  这项此前只由单测覆盖，现在是 GUI 实机 + 日志双证据。
- **尚未完成 Authenticode 签名**；SHA256 是完整性证据，不是发布者身份或 SmartScreen 信誉证据。

### 4.1 旧候选：双打包、PE、许可与隔离 CLI（2026-12-12，历史）

> 本节记录 `CARGO_TARGET_DIR=target\s9` 生成的旧候选，哈希与运行证据均绑定该旧二进制。
> 当前按 CI 默认 `target` 生成的候选及重新执行的证据见第 4.3 节，不能混用。

- 全仓门禁实际执行并通过：`cargo fmt --all`、`cargo test --workspace --locked`、
  `cargo clippy --workspace --all-targets --locked -- -D warnings`、
  `cargo run --locked -p pinfall-mapgen -- --verify`（最终 `VERIFY OK`）与 `git diff --check`。
- 同一输入连续两次打包的 ZIP 均为 **19,153,937 字节**，SHA256 均为
  `ccd630228a22e1888479bf455ee7f7cc004b5d2625df19b0d014f41925fe5e66`；另以 `fc /b`
  逐字节比较返回 0。应用与 CLI SHA256 分别为
  `ff62b82f37e6360cb6c472af8857b78b8b0811ac8777319f924c6e3d010d558e`、
  `fa9ba8191bf493b30f13d8be9dbd6aa6b5cb44d974140c69f7624d57338c3fe2`。
  历史记录：`dist/package-reproducibility-final.json`（已删除）。
- 最终包含 312 个第三方包、580 份许可/通知；独立 OS 复验的索引行、不同引用和实际文件均为 580，
  缺失为 0，包含 `regex-syntax`、`rust-stemmers`、`tracing-core` 的嵌套许可。
  `dumpbin` 未找到动态 MSVC CRT 导入；两个 exe 的 Authenticode 状态均为 **NotSigned**。
  历史记录：`dist/package-verification-final/independent-os-check.json`（已删除）。
- 解包后在隔离 cwd、APPDATA、TEMP 中离线运行 CLI：`build` 摘要
  `98e62041d4cb946cfdd01d46679f70349aaf554ad60059d8c08dc937847bc861`，四种导出全部生成，
  CSV 为 6 行，PNG 签名有效，`clear` 通过；随包许可、隐私与快速开始文档哈希也已核对。
  历史记录：`dist/package-verification-final/verification.json`（已删除）。
- 当前短时性能复测见 `docs/performance.md` 第 0 节。以上是本机最终包证据，不冒充远端 CI、
  Authenticode、干净 VM 或其他平台验收。

### 4.2 CI 发布门禁独立复核与修复（2026-12-12，本机已执行；远端已于 2026-12-15 实跑，见本节补记）

独立发布工程审查发现四项 P1：打包只扫描 `VCRUNTIME140.dll` 字符串、CI 的导出/clear 断言弱且未隔离
APPDATA/TEMP、CI 只做单包自校验、解包后缺少独立许可索引复验。本轮已修复：

- `scripts/pe-imports.ps1` 直接解析 PE 导入表，打包脚本对两个 exe 拒绝 MSVC/UCRT 动态运行库家族；
  解析结果与最终包 dumpbin 的 17/6 项导入一致，把 `opengl32.dll` 等长改成 `ucrtbase.dll` 的负向夹具
  能被明确拒绝。该变异文件只用于测试解析器，从未执行。
- `scripts/verify-package.ps1` 统一验证随包文档、许可引用唯一性与实际文件一一对应、PE、固定离线摘要、
  四种导出、6 行/21 列 CSV、720×360 PNG，以及完整 clear 删除/保留规则和第二次 `removed=0`。
- CI 现在连续打包两次并做 SHA256 与 `fc /b` 双重比较，再调用同一个解包校验器，不再维护一套较弱内联冒烟。
- 原审查者复验时抓到相对 `Work` 在 `Push-Location` 后失效的真实路径缺陷；修正为创建后立即转绝对路径，
  随后确认四项 P1 全部静态关闭。所有 PowerShell 均通过 Parser，CI YAML 可解析，`git diff --check` 通过。

旧候选浸泡于 09:05 提前终止后，已利用无竞争进程窗口实际执行全仓门禁和完整发布校验，不再只是
静态关闭。`dist/release-gates-pre-soak-20261212/results.json` 记录 fmt、workspace 测试、全目标
Clippy、mapgen-verify 与 `git diff --check` 均为退出码 0；同一目录保存完整日志。

当前包的双打包与共享校验器也已实跑通过：

```powershell
pwsh scripts/verify-package.ps1 `
  -Zip dist/pinfall-windows-x86_64.zip `
  -Work dist/package-verification-pre-soak-20261212
```

远端 GitHub Actions 实跑与首发 Release 结果见下节补记。

#### 4.2.1 远端 CI 实跑与首发 Release（2026-12-15 补记）

远端 CI 与 Release 已实跑，证据如下（均来自 GitHub API / 本机独立下载复核，非口头宣称）：

- 分支 CI 全绿（**双 exe 布局**）：run <https://github.com/31i45/pinfall/actions/runs/49339935566>（提交 `783c77e`），
  fmt、工作区测试、headless 帧时间测量、Clippy、mapgen `--verify`、双打包逐字节比较、独立摘要复验、
  `verify-package.ps1` 与构件上传全部成功。
- 首发 Release：tag `v0.1.2`，pre-release、未签名、非 draft，
  <https://github.com/31i45/pinfall/releases/tag/v0.1.2>，发布 run
  <https://github.com/31i45/pinfall/actions/runs/49349924420>（`ci/windows` 与 `publish` 均绿）。
- 资产：`pinfall-windows-x86_64.zip`、`pinfall-app.exe`、`pinfall-cli.exe`、
  `pinfall-windows-x86_64.zip.sha256`、`SHA256SUMS.txt`。
- 本机独立复核：从 Release 页重新下载全部资产后重算 SHA256，三项与 `SHA256SUMS.txt` 完全一致；
  `pinfall-app.exe` PE 子系统 = 2（GUI），`pinfall-cli.exe` = 3（控制台）。远端哈希以
  `SHA256SUMS.txt` 为准，与本机历史打包哈希不同（构建环境/提交不同），已在 README §8 标注。

本轮远端失败到全绿的修复（均有 run 日志为证）：

1. headless 帧时间在软件适配器（runner 无硬件 GPU）上 1157 ms，原 4 ms 硬断言误杀；改为打印
   适配器信息，`DeviceType::Cpu` 时硬件预算记 NOT RUN，硬件 GPU 仍保持 `< 4 ms` 断言。本机
   RTX 4060 / Vulkan 实测 1.239 ms。
2. 关键词单文档 debug 门禁：runner 实测 2.23–2.28 ms，本机 1.19–1.41 ms / release 144 µs，属环境差异；
   显式修订为 4 ms（仍拒绝约 2 倍退化），用例串行并打印实测值，证据见 [performance.md](performance.md) §4.3。
3. `fc.exe` 不接受正斜杠路径，runner 报 `cannot open DIST/...FIRST.ZIP`；CI 改用 `Resolve-Path` 绝对路径。
4. Release 解压后顶层多一层 `pinfall-windows-x86_64/` 目录，publish 硬编码扁平路径找不到 EXE；
   改为动态定位解压后的包目录（本机用现有 ZIP 已验证）。

`v0.1.0` / `v0.1.1` 均未生成 Release（前者 CI 失败、后者 publish 路径失败），`v0.1.1` 空 tag 已删除；
`v0.1.0` tag 保留指向最初公开源码快照，但无对应 Release。

### 4.3 当前候选刷新与浸泡中断重跑（2026-12-12）

> 本节引用的 `dist/package-verification-*`、`dist/release-candidate-*`、
> `dist/release-gates-*` 证据目录已在 2026-12-12 空间回收中删除；以下路径只作历史记录，
> 哈希、退出码与结论仍保留，但不能再按路径查找原始文件。

- 历史证据：该记录对应 **GUI 子系统修复前**的候选；当前候选（19,311,569 字节，SHA256
  `8c7e19e49bd7f41034239c06080533d110f8c06e5332190da9b21a8bdd4c3cbb`）见 §0.6。
- 按 CI 默认 `target` 连续两次打包均为 **19,153,932 字节**，SHA256 均为
  `7639570b7a37f66c00daa65654ac9604c310c076438071f1247a4ac19c29e132`，`fc /b` 返回 0。
  应用与 CLI SHA256 分别为 `4c8be8c628daa80493d33d6c06bfa3d3323487942499115476edcec3f25c36d9`、
  `764a7483e61ed1a600ae7f2c0d3e326d3939e9fc3647a21b004d4085effcd3bb`。
  证据：`dist/release-gates-pre-soak-20261212/reproducibility.json`。
- 旧复现脚本显式使用 `target\s9`，本次使用 CI 默认 `target`；新旧 exe 大小相同，只有 94/24 个字节
  不同，涉及 PE 时间戳、调试标识与构建路径，旧候选构建后没有 Rust 源文件变更。尽管如此，证据绑定
  SHA256，所以当前候选的 GUI、WAL、故障和性能均已重测，未直接沿用旧记录。
- 第二次打包复用编译缓存，因此双打包只证明**同一构建输出重复压缩、许可收集和索引生成一致**，
  不声称两次独立干净编译字节一致。两次 ZIP 的其余 898 个文件相同。
- `verify-package.ps1` 实测通过：312 个第三方包、580 个许可索引引用和 580 个实际文件一一对应，
  PE 无动态 MSVC/UCRT 导入，离线摘要仍为 `98e62041…`，四种导出、CSV/PNG 结构及 clear 保护、删除和
  幂等重试全部通过。证据：`dist/package-verification-pre-soak-20261212/verification.json`。
  两个新 exe 的 Authenticode 状态仍为 **NotSigned**。
- 旧候选 07:42 启动的浸泡在 5006.801 秒时以代码 0 提前退出，只有 84 个样本，
  `completed_480_minutes=false`；源 DB/WAL/SHM 未变。Windows Application/System 日志在退出前后
  未发现应用崩溃或显示驱动事件，后台命令同时报告沙箱限制 NVIDIA/D3D 缓存访问，但具体退出触发点
  不能仅凭这些证据定论。失败原始记录曾位于 `dist/package-verification-final/soak-480-final/`（已删除）。
- 10:45 尝试由启动命令派生独立监控器，但父命令返回后监控与应用被终止，只留下 START、没有样本；
  该失败保留在 `soak-480-detached-launch-failed/`。先用 5 秒任务计划探针证明进程能脱离代理
  生命周期后，当前候选于 **2026-12-12 10:54:33 +08:00** 通过 Windows 任务
  `PinfallReleaseSoak-20261212` 重新启动 480 分钟浸泡，应用 PID 25144、监控 PID 5620，
  历史证据目录曾位于 `dist/release-candidate-20261212/soak-480/`（已删除）。该任务随后在 242.398 秒、5 个样本处停止，
  `LastTaskResult=0xC000013A`，没有生成完成摘要；停止发生在本次 `target` 清理开始之前。
  已出现的样本 `responding=True`、主窗非零、TCP=0、副本=0，但不能外推长时结论，仍需另行重跑。

### 4.4 单 exe 打包与验证（M5.1/M5.2，2026-12-15）

发布形态现在是**一个 `pinfall-app.exe`**：

- `pinfall-app` 以库依赖方式引入 `pinfall-cli`，`main` 在任何 GUI 初始化之前用
  `pinfall_cli::wants_cli` 分派：参数含 `--internal-cli`，或首个参数就是已知子命令
  （`collect/build/export/replay/diff/bench/clear`）时走 CLI，不建窗、不取单实例锁。
  默认实时模式的采集子进程用 `current_exe()` + `--internal-cli` 重新执行自身，
  不再要求同目录存在第二个 exe。
- Windows GUI 子系统的进程默认没有控制台，CLI 模式先 `AttachConsole(ATTACH_PARENT_PROCESS)`；
  失败时忽略，仍可通过管道写 stdout/stderr。
- `scripts/package-windows.ps1` 只构建、复制 `pinfall-app.exe`，许可树按 `-p pinfall-app` 收集；
  仍硬失败拒绝动态 MSVC/UCRT 导入，并要求该 exe 为 GUI 子系统（2）。
- `scripts/verify-package.ps1` 删除 CLI 子系统/二进制检查，CLI 冒烟统一改为
  `pinfall-app.exe --internal-cli ...`，并用 `Start-Process -Wait -PassThru
  -RedirectStandardOutput/-RedirectStandardError` 捕获退出码与输出（GUI 子系统下 `&` 不可靠）。
- `.github/workflows/ci.yml` 在解包复验中新增断言「包内可执行文件数量 == 1」；
  `release.yml` 只上传 ZIP、`pinfall-app.exe`、`.sha256` 与 `SHA256SUMS.txt`，
  并在 publish 前检查 tag 与 workspace 版本一致、下载后重新执行 `verify-package.ps1`。
- **状态：Linux 侧已验证 CLI 分派与离线 build/export；M6.5 升 `kw 0.3.0` 后离线 digest 变为
  `2783f672…`（2026-12-15 连续两次 build 一致，已写入 `verify-package.ps1`）。
  Windows 打包、PE 子系统、单 exe 启动与终端输出均未执行**：单 exe 版 CI 已在 runner 实跑，
  但打包步骤因 `Run Clippy` 失败被 `skipped`（[backlog.md](backlog.md) §18）。
  当前包 ZIP/EXE 的字节数与 SHA256 由未来的 CI 产出，本文与 README 不预填。

## 5. 桌面端本地库数据路径（P2，2026-12-11，历史）

> 本节记录双 exe 旧候选的 `--db` 接入与走查。当前桌面端仍读本地库（只读、显式报错），
> 但已没有时间轴回放与粒度切换控件，见 §0 当前矩阵。

- 新增 `StoreSource`：`pinfall-app --db <path>`（或传 `.sqlite`/`.db`/`.json` 位置参数）直接读取
  `pinfall-cli` 写出的本地库；窗口列表来自库内快照，按设置粒度取对应窗口。
- 失败语义是显式的：空库返回 `EmptyStore`、缺失窗口与摘要不一致返回错误并退出，不静默回退演示数据；
  未知扩展名返回 `UnsupportedDataPath`。演示数据现在只在显式 `--demo` 时出现，并带界面标注；
  无数据路径的默认启动已改为实时模式（见 §0.7）。
- 单测：`crates/pinfall-app/src/source.rs` 覆盖“保存快照→库源列出窗口→加载并校验→缺失窗口报错”
  与“空库显式失败”两条路径；`--db` 参数解析也有覆盖。
- 真机证据：用本轮真实 GDELT 构建的 `live.sqlite`（939 篇、单窗口）以 `--db` 启动 release 应用，
  进程未提前退出，主窗句柄 `329260`，验证后主动停止。双窗口交互回放见下方「双真实窗口」条目。
- 依赖方向新增一条只读边 `store ← app`（`pinfall-store` 只依赖 `types`，不会把 pipeline 拖进 UI），
  已同步到 `docs/contracts.md` 与 README。

### 5.1 真实数据首屏视觉（P2.1）

- **发现**：真实单窗口 536 格的热度长尾极重——只有 1 格 `heat ≥ 0.5`，9 格 `≥ 0.2`，
  230 格落在 0.1–0.2。线性映射下整张地图只剩一个亮点，与“全球热度地图”的产品承诺不符。
- **修复**：只在**显示强度**上做 `heat^0.45` 感知压缩（`pinfall-app/src/scene.rs`
  的 `visual_heat`）。统计值、排序、悬停百分比仍是原始 `heat`；图例与地图共用同一曲线，
  避免“图上更亮、图例更暗”的自相矛盾。修复后多洲热点可见，见
  `docs/images/live-store-p2.png`。
- **来源标注**：真实数据在左上角显示 `数据截至 2026-12-11 13:00 UTC · live.sqlite`；
  演示数据继续显示样例覆盖提示。单测 `as_of_note_states_source_and_time` 断言时间与来源
  均被替换、模板占位不残留。
- **同轮修复（顶栏溢出）**：日期标签原本和「浮窗 / 播放 / 步进 / 中英切换」一起塞在右侧簇里，
  内容约 460 px，宽度不足时会把语言切换挤出窗口。现在右簇只保留按钮（分配 240–320 px），
  日期移入中间区并在中间区 < 420 px 时隐藏；宽度计算抽成纯函数，单测
  `top_bar_widths_never_overflow` 断言 760–1700 px 各档都不溢出。
  **验收方式**：截图法在这个项目里不可靠（wgpu 窗口被外部改尺寸后不重绘、`CopyFromScreen` 会混入被遮挡窗口），
  改成离屏 egui 渲染：`top_bar_renders_inside_narrow_width` 用真实 `Panel::top` + 真实主题/文案
  在 760/900/1084/1440 px 下渲染顶栏，断言实际占用矩形不超出窗口，中英文各跑一遍
  （中文用例依赖系统中文字体，缺字体时跳过）。
  该测试有效性已用反证验证：把宽度改成 300 px（低于窗口最小宽度）时它立刻报「画到 619.7 px」失败。

### 5.2 关键词泛词治理（真实批次实测，P2.5）

同一批次（`20261211120000.gkg.csv.zip`，939 篇 / 536 格）只改停用词表后重算：

| 项 | 治理前 | 治理后 |
| --- | --- | --- |
| digest | `57b740fa…` | `a777f566…` |
| docs / cells | 939 / 536 | 939 / 536 |
| 前 25 中的泛词 | `dies`、`announcement`、`company announcement`、`times`、`open`、`take`、`face`、`points` | 仅剩 `points` |

做法：`assets/stopwords/en.txt` 追加泛用动词与版式词（`dies/times/open/take/face/announcement/
says/said/set/held/latest/live/breaking` 等）。**`points` 被刻意保留**：金样里
「raises interest rates by 50 basis points」需要它，删掉会丢真实语义——这条冲突由
`golden_headlines_extract_expected_terms` 直接抓出来，说明黑名单式过滤必须逐项对照语义。

仍未解决：`listings`、`people`、`local`、`city` 这类“高频但低信息量”的词仍会进前 25。
根治要靠排序（全局 tf-idf 已在使用，但 `(tf/max_tf) * idf` 仍偏向高频词），
需要改成更强的区分度权重并重做金样，属下一轮工作，不在此宣称已收口。

### 5.3 真实日/周/月三粒度快照与切换（P2.5）

同一真实批次按三种粒度各建一次快照，写进同一个库：

| 粒度 | 窗口 | digest |
| --- | --- | --- |
| 日 | `2026-12-10T13:00Z..2026-12-11T13:00Z` | `a777f566…` |
| 周 | `2026-12-04T13:00Z..2026-12-11T13:00Z` | `fe2e1734…` |
| 月 | `2026-11-13T13:00Z..2026-12-11T13:00Z` | `57d434ce…` |

三者都是 939 篇 / 536 格——因为手头只有一天的批次，周/月窗口的文档集合与日窗口相同，
差别只在窗口边界。这一点必须说清楚：**它证明的是“三粒度都能用真实库正确建快照并切换”，
不是“跨多天的趋势变化被验证”**。后者仍需要连续采集多日数据。

真机点按（发布包 P2.5）：日 → 周 → 月 → 日，顶栏分别显示
`12-10 13:00 → 12-11 13:00`、`12-04 13:00 → 12-11 13:00`、`11-13 13:00 → 12-11 13:00`、
回到 `12-10 13:00 → 12-11 13:00`，对应 pill 高亮正确，无崩溃。

### 5.4 显式错误验收（发布包实测，P2.6）

产品约束是“出错就明确报错，不静默回退、不伪造数据”。用发布包逐个喂坏输入：

| 输入 | 退出码 | stderr |
| --- | --- | --- |
| 200 字节随机内容存成 `junk.sqlite` | 1 | `file is not a database` |
| 合法但无快照的空库 | 1 | `local store has no snapshot` |
| `--db data.txt` | 1 | `unsupported data path`（列出可用扩展名） |
| `--db nope.sqlite`（路径打错） | 1 | `local store not found` |

最后一条是本轮**新修的真实缺陷**：SQLite 打开会顺手建库，所以拼错的路径以前会先在用户目录
留下一个空文件，再报“没有快照”——既污染目录又掩盖真正原因。现在 [StoreSource::open](file:///d:/VSCode/Pinfall/crates/pinfall-app/src/source.rs)
先判存在性，报 `MissingStore`，并加了 `missing_store_does_not_create_a_file`
断言“报错且不留文件”。

### 5.5 城市级精度审计（真实快照 416 个城市格）

用同一份真实快照（digest `57b740fa…`）导出 canonical `HeatField`，把每个 `place.kind=city`
的格坐标与 GeoNames `cities15000` 逐条比对（按经纬度缩放近似球面距离）：

| 项 | 结果 |
| --- | --- |
| 城市格总数 | 416 |
| 在 `cities15000` 中命中 | 404 |
| 坐标最大偏差 | **0.008 km（8 m）** |
| 坐标中位偏差 | 0.004 km |

未命中的 12 个是人口不足 15000 的小地方（Katherine、Cody、Price、Lamar、Progress、
Tel Aviv、Douglas、Wellington、Prague、Roscommon、Monaghan、Grand Canyon Village）。其中 9 个
用 Natural Earth `ne_10m_populated_places` 按同名匹配，偏差 ≤ 2.9 km；Roscommon、Monaghan、
Grand Canyon Village 在 Natural Earth 中无同名条目，仍未交叉确认。

结论与边界：**数据层是城市级坐标，没有被网格量化**——渲染用的 `scene::project` 是等距圆柱投影，
只做亚像素对齐，所以“点阵外观”不会降低定位精度。未做的是“新闻是否真发生在该城”的语义审计，
本节只证明坐标没被错配或篡改。

### 5.6 关键词排序：实测过两种改法，都不该现在改（P2.7）

§5.2 说过「根治要靠更强的区分度权重」。本轮先建可复现语料
（`fixtures/keywords/news-corpus-20261211.json`，939 篇真实批次，见 `docs/sources.md` §7.5），
再拿两种改法在同一语料上量：

| 方案 | 前 10 关键词 | 结论 |
| --- | --- | --- |
| 现行 `(tf/max_tf) * idf`（归一化 idf） | business, company, ai, india, global, rate, christmas, points, monkey, punch | 高频泛词靠前，但真实议题（christmas、monkey、points…）都在 |
| 改成 `(1+ln tf)/(1+ln max_tf) * ln(N/df)` | points, ports, group, rate, game, **saskatchewan**, **vs**, president, **manitoba**, ai | 稀有词（`ports` 6 篇、`saskatchewan` 5 篇、`vs`、`opens`、`family`）被抬进前十——把噪声换了一种，并没有变好 |
| 单元格关键词按「提及地点数」做特异性加权 | 美国格 business/company/ai → company/lakeland/monkey | 全 463 个有词的格，关键词平均提及地点数中位数只从 **25.5 降到 24.7**，等于没动 |

原因很直接：这份语料只有一个窗口、没有背景语料，而 939 篇里 `business` 确实出现在 41 篇、
`christmas` 29 篇——单窗口语料内统计分不出“常见但真实”和“常见但无信息”。跨窗口 `burst`
现已按 §3.2 接通并做过八日校准，但完整 28 日基线尚未预热；不能据此声称排序质量已全面解决。

因此本轮**不调权重**，改为把现状固化成回归测试（`cargo test -p pinfall-keywords --test real_corpus`），
以后任何权重/停用词改动都必须让这份真实语料的前 30 仍然满足：无日历词与功能词、
真实议题不被误删、排序与 `tf ≥ df` 等契约不破。逐地点关键词的进一步区分受契约限制
（`KeywordSummary` 只有全局 tf），要改就得走契约变更流程，不能悄悄加字段。

### 5.7 窗口读取失败必须保留旧图与旧选择（2026-12-12）

此前时间轴切窗读取失败时，应用会生成一个 `generated_at=Utc::now()` 的空 `HeatField`，
同时保留已经改变的窗口选择。这把“读取失败”伪装成“合法空数据”，还破坏原窗口与图表的一致性。
现在加载采用事务式提交：先读取候选窗口，成功后才同时更新 `WindowSet` 与 `HeatField`；
失败则恢复原选择、保留旧图，并以通知显示真实错误，不再构造空场。

离线回归：

```powershell
cargo test -p pinfall-app window_load --locked -- --nocapture
```

覆盖 `failed_window_load_rolls_back_selection`（读取失败恢复原窗口、旧字段与选择）和
`successful_window_load_commits_selection`（只有成功才提交新窗口与字段）两条路径，本轮均通过。
这是状态机级证据；修复后发布包的解压故障注入与真机走查仍需单独完成，不能由此段单测代替。

### 5.8 本地库必须真实只读并拒绝过期快照（2026-12-12）

桌面 `StoreSource` 原先每次用可写、可创建且会迁移的 `Store::open` 重连，并直接调用
`snapshot()` 绕过版本/配置校验。红绿回归先证实：旧算法版本与旧配置指纹均能进入 UI，
来源打开后删除数据库再由 `load()` 读取会重新建出空库。

现在桌面启动和切窗都使用 `Store::open_read_only`，不再把源路径直接交给 SQLite。实现先规范化
源路径，再把主库、WAL 与可能的回滚日志流式复制到系统临时目录的私有副本；SHM 只在副本内
重建，副本以 `PRAGMA query_only=ON` 拒绝逻辑写入。源库不建父目录、不建库、不运行迁移，
schema 必须正好等于当前版本；读取走 `HeatFieldSource::load`，同时执行 canonical JSON、
内容摘要、算法版本与配置指纹校验。复制期间不支持并发写库，正常读取结束删除副本。

此前 `immutable=1` 尝试被红测否定：第二日快照已提交但仍只存在于非空 WAL 时，读取明确报
`快照不存在`，不能用忽略 WAL 换取文件不变。修正后的
`read_only_open_preserves_persistent_wal_sidecars_and_special_path` 使用含空格、`#`、`%` 和中文的
路径，在保留非空 WAL/SHM 的写入连接仍存在时读取第二日窗口，并逐项比较源目录文件集合、
全部 DB/WAL/SHM 字节与修改时间。DELETE 日志测试还设置 OS 只读权限并拒绝写入尝试；
缺失路径不会创建源库，正常 `Drop` 的副本目录删除也有独立回归。

临时副本的所有权以版本化目录名和规范完整源路径 SHA256 绑定，不使用 basename 猜测。
`clear` 与 Store 共用清理协议：真实子进程以退出码 42 强制结束、不运行析构后，测试确认遗留
副本被目标库 clear 删除；不同目录下同 basename 的另一数据库及其副本、旧格式和相似命名目录
均保留。还覆盖主库已缺失时的重试，以及 Windows 上副本句柄占用导致非零退出、关闭后重试成功。
以下命令用于复现当前自动证据：

```powershell
cargo test -p pinfall-app store_source_ --locked
cargo test -p pinfall-store --locked
cargo test -p pinfall-cli --test end_to_end clear_ --locked
```

当前候选的解压桌面实测见第 6 节。只读 ACL/只读媒体、父目录持久化与突然断电验证仍未完成，
不能用上述单测或本次普通 Windows 解包走查代替这些独立验收项。

### 5.9 文档、快照、镜像与运行的可恢复提交（2026-12-12）

旧实现先 rename 新镜像再开启数据库事务：进程在两者之间中断会留下新镜像、旧数据库和
`running` 运行；两个 `Store` 也可能交错成「数据库 A、镜像 B」。本轮先以测试专用
after-mirror 故障点复现，五项新测试在旧实现上均失败，再实现持久 `.mirror-intent`、
`BEGIN IMMEDIATE` 串行临界区和按 SQLite canonical 状态重开对账。

独立审查又发现并回归了三个边界：后续构建回滚不能丢掉旧运行恢复、旧恢复与新提交之间不能
释放写锁形成崩溃间隙、`fail_run` 不能覆盖成功终态。最终协议在同一个立即事务内恢复旧意图，
新意图以 `recovery_run_ids` 继承本事务尚未提交的恢复；新构建回滚后重开仍可完成旧恢复。
独立终审在当前代码上未再发现 P0/P1 数据一致性问题。
随后隐私审查发现共享 `snapshots/` 会让 `clear` 误删另一数据库的镜像；默认镜像目录因此改为
`snapshots/<完整数据库文件名>/`，Store 与 clear 共用同一路径函数。双库同窗口、`a.db/a.sqlite`、
相似命名与非法日期文件均有回归，旧共享根目录不做归属猜测，也不自动删除。

红绿证据覆盖旧镜像/首次镜像后的崩溃、并发 Store 交错、补偿 rename 失败、提交后意图重放、
旧恢复继承、成功终态保护，以及 `save_build` 与 `fail_run` 双重故障的原始错误保真：

```powershell
cargo test -p pinfall-store -p pinfall-pipeline --locked
cargo clippy -p pinfall-store -p pinfall-pipeline --all-targets --locked -- -D warnings
```

当前结果为 Store 2 个单元测试 + 16 个集成测试、Pipeline 1 个基线单测 + 1 个金样 +
12 个集成测试通过，严格 Clippy 通过。证据边界：after-mirror 使用 `catch_unwind`、丢弃句柄并
重开数据库，证明进程内崩溃等效状态可恢复；尚未做真实子进程 `abort`、rename 后父目录
持久化或突然断电验证，也不代替最终发布包故障注入。

### 5.10 当前候选的新增红绿回归与独立终审（2026-12-12）

- RSS/Atom 缺标题、空标题或坏链接不再静默丢条目：回归
  `malformed_entry_is_an_explicit_error_not_an_empty_success` 要求带条目索引的显式错误。
- 地点集中度改用当前窗口 `place_tf` 的局部 Top1 词频占比，缺少局部统计才退回来源集中度；
  `concentration_uses_place_local_keyword_frequencies` 与
  `missing_local_counts_fall_back_to_sources_not_global_tf` 分别固定两种口径。
- 外部 JSON 浮点先在 `f64` 中检查四位小数，再窄化为 `f32`。独立数据审查复核了
  `0.423456` 和 `0.420000001` 两条回归、合法四位值与非有限数路径，并实际运行
  `pinfall-types` 全部 34 个单元测试和 9 个契约测试，结论为该 scoped 修复无剩余 P0/P1；
  这不是整产品发布验收。
- 小数秒自定义窗口与文档边界也有先红后绿证据：旧实现把同秒两个窗口覆盖为一个整秒窗口，
  并把起点前文档误收进结果；新增 store 回归后，窗口、镜像和文档边界均保留精度。
  整秒窗口的既有键和镜像名保持不变，小数秒镜像使用九位小数，`clear` 只扩展识别这一明确
  生成格式，不放宽相似命名用户文件的删除边界。快照回归还以逆序混合写入整秒/小数秒窗口，
  固定时间排序与三个独立镜像。
- 独立存储审查继续发现 schema v1 旧整秒索引与新九位小数索引不能直接做精确 TEXT 边界比较；
  红测实际复现旧起点行误收和旧终点秒内行漏收。修复先以起止所在秒做 SQL 索引粗筛，再按
  `normalized_json` 的原始发布时间过滤，保持 `[start,end)` 且不打乱 `DocId` 稳定序。追加红测还模拟
  “索引已截断为整秒、JSON 仍是实际小数秒”的旧版行，证明实际 00.8 秒文档不会漏出 00.5 起点窗口，
  实际 01.7 秒文档也不会误入 01.5 终点窗口。原审查者对混合格式粗筛另做 7 种窗口 × 21 条记录
  探针并确认索引仍被使用；最终 JSON 精过滤改动仍以本轮全仓回归和最终复核为准。
- 桌面损坏设置恢复、原子保存与历史 `load_many` 单批单副本已有单元测试；静态 CRT 和三项
  嵌套许可有打包脚本硬门禁。原独立存储审查者另以 8 种窗口 × 38 条记录探针及索引计划复核
  关闭时间戳路径的 scoped P1，未发现剩余 scoped P0/P1。最终候选的双打包、PE/许可、解包 GUI、
  损坏设置与故障注入见第 4.3、6.2 节；这些结果仍不替代 480 分钟浸泡和第 7 节外部验收。

## 6. 隐私与本地性（可复现验收）

产品承诺是“本地优先、不联网也能用”。本轮用 OS 采样代替自述：

| 检查 | 方法 | 结果 |
| --- | --- | --- |
| 运行时是否外连 | 每 60 s 对应用 PID 执行 `Get-NetTCPConnection -OwningProcess` | **0 条连接**（24 s / 87 s 及后续采样均为 0） |
| 是否偷偷写用户目录 | 把 `APPDATA` 指向隔离目录后启动，检查整棵目录树 | 空闲期**没有新建任何文件** |
| 数据来自哪里 | 命令行只给 `--db <路径>` | 只读该 SQLite；**当时**无路径才用演示。**现在**默认无路径是实时模式，`--demo` 才是演示 |
| 何时联网 | 仅 `pinfall-cli --live` 的采集/构建 | **当时**应用侧无网络代码路径。**现在**默认 app 会调用 CLI 联网；`--demo`/`--db` 仍不联网 |

边界：这只证明“桌面应用在 `--db`/`--demo` 给定数据下不联网、不写隐藏文件”。不覆盖：默认实时
模式通过 `pinfall-cli.exe` 对上游站点的访问（那是默认产品行为，已在 `docs/sources.md` 记录 UA、
限速与来源清单），也不覆盖系统代理/DNS 预取。

2026-12-12 增加可执行的数据保留/删除通路：数据库、长期快照、导出与语言设置不按时间自动删除；
只读临时副本在正常读取结束即删除，异常遗留由 `clear` 管理。CLI 当前日志在下次启动达到 1 MiB
时轮替，只保留 `.1` 一份。`clear --yes` 删除当前数据库、sidecar、该库只读临时副本、独立镜像
与两份日志，不初始化自身日志，保留导出、设置和无关文件。旧实现先以
`unrecognized subcommand 'clear'` 证明红测试有效；实现后由真实二进制覆盖确认保护、幂等、
占用主库或只读副本时提前停止、日志真实轮替与清除后不重建日志。

独立审查实测发现首版通配删除会清掉同目录第二数据库的镜像和 `snapshot-manual.json`。该 P1 以
双库红测试复现，修复为每库独立目录和严格生成文件名/真实日历日期校验后由原审查者复核关闭；
另一轮非法日期误删也先红后绿。WAL 修复引入临时副本后，独立隐私审查又指出强制退出会留下无法
归属的完整数据库副本；版本化规范路径摘要、严格后缀和 clear 共享清理协议已补回这一生命周期。
真实子进程退出码 42、同 basename 双库隔离、主库缺失重试和 Windows 占用重试均通过后，原审查者
确认该 P1 关闭，当前只读/清理切片没有剩余 P0/P1。当前证据命令：

```powershell
cargo test -p pinfall-store -p pinfall-pipeline -p pinfall-cli -p pinfall-app --locked
cargo clippy -p pinfall-store -p pinfall-pipeline -p pinfall-cli -p pinfall-app --all-targets --locked -- -D warnings
```

结果为 CLI 7 单元 + 4 diff + 11 端到端、Store 2 单元 + 16 集成、Pipeline 1 基线 + 1 金样 +
12 集成、桌面 54 库单测 + 3 入口单测全部通过，四 crate 严格 Clippy 通过。

历史只读切片候选 ZIP SHA256 为 `45cf5c46df452e19c2aa27042bbf445dfc6bfc3d00e0919f609f57ce12bdf42e`，
独立文件哈希复验通过；同一输入连续第二次运行打包脚本后 SHA256 完全不变。该哈希早于
`heat-0.3.0` 和本轮最终修复，不能用于当前发布物。`dist/package-verification-readonly-v2`
保存的是当时解包候选在隔离 cwd、APPDATA 和 TEMP 中的本机实测：先由两个真实 CLI 构建产生两个日窗口，独立主库副本（不带 WAL）只能看到
`2026-12-11T00:00:00Z`，证明最新 `2026-12-11..2026-12-12` 快照依赖非空 WAL；随包桌面成功打开
该最新窗口且未出现 `快照不存在`。桌面读取前后 12 个源目录文件的 SHA256、修改时间和文件集合完全
不变，进程 TCP 连接为 0，未写隔离 APPDATA，正常加载后的临时副本为 0。随包 clear 还删除了按目标
库规范路径生成的崩溃遗留副本，保留不同目录下同 basename 数据库及其副本、相似命名目录、HeatField/
PNG 导出与语言设置；重复 clear 返回成功且 `removed=0`。随包隐私/快速开始与源文件哈希一致。

随包 `PRIVACY.txt`/`QUICK_START.txt` 与 CI 解包离线 build→export→clear 门禁已加入；上述是本机
真实解包结果，不代表 GitHub Actions 已远端执行。只读 ACL/只读媒体、真实断电和父目录 fsync 仍是
独立未验证边界。

### 6.1 旧候选桌面、故障注入与活动 WAL（2026-12-12，历史）

> 本节证据绑定旧应用 `ff62b82f…`，当前应用 `4c8be8c6…` 的对应复测见第 6.2 节。

本节为历史记录；相对路径曾位于 `dist/package-verification-final/`，目录已删除。

- `gui-startup-event-audit/summary.json` 使用目录 Created/Deleted 事件订阅捕获到**恰好三对**
  只读副本生命周期：窗口列表打开、首屏字段加载、八窗口历史单批加载，共 6 个事件；源 DB/WAL/SHM
  的字节与修改时间不变，12 次 PID TCP 采样均为 0，结束后副本为 0。早期轮询漏事件的结果不作此计数证据。
- `gui-real-eight-window/summary.json` 对八日真实库运行 154.429 s，源文件不变，31 次 TCP 采样均为 0，
  副本无遗留。该次观察器只捕获历史单批副本的一对事件，因此只用于历史批处理与只读性证据，
  不与上面的完整启动事件计数混用。
- 畸形设置恢复由 `gui-corrupt-settings/result.json` 与 `window.png` 证明：最终包可见警告、进程保持响应、
  损坏设置未被静默改写。
- 非空 WAL 夹具为 **24,752 字节**；只复制主库时仅有第一日窗口，保留 WAL 的实时库有两天。
  最终包在活动外部 SQLite 持有者下显示 WAL-only 的第二窗口 `12-11 00:00 → 12-12 00:00 UTC`；
  `gui-active-wal/summary.json` 记录两对副本创建/删除、9 次 TCP=0、源 DB/WAL/SHM 哈希与修改时间不变。
  此 WAL 是合成故障夹具，不冒充真实新闻校准数据。

| 最终包故障输入 | 退出码 | 实测行为 | 文件结果 |
| --- | ---: | --- | --- |
| 缺失 SQLite 路径 | 1 | `local store not found` | 未创建数据库 |
| 畸形 HeatField JSON | 1 | 明确 JSON 行列错误 | 输入 SHA256/长度/mtime 不变 |
| 快照 canonical JSON 无法复现的 SQLite | 1 | 明确“快照内容损坏”及窗口 | 输入 SHA256/长度/mtime 不变 |

三项原始结果分别在 `fault-missing-db/result.json`、`fault-bad-json/result.json`、
`fault-corrupt-db/result.json`，
均无只读临时副本遗留。测试进程均在确认后由观察脚本主动停止，不把测试停止记为崩溃。

### 6.2 当前候选桌面、故障注入与活动 WAL（2026-12-12）

本节为历史记录；相对路径曾位于 `dist/release-candidate-20261212/`，目录已删除；
应用 SHA256 为 `4c8be8c6…`。

- `gui-real-data/run.json`、`observation.json` 与 `window-print.png` 记录当前包真机可见警告：
  `设置读取失败，已恢复默认值： settings json error: key must be a string at line 1 column 3`。
  同一窗口显示 `real.sqlite` 的 `12-10 13:00 → 12-11 13:00 UTC` 真实热度图，不是演示回退；
  `inventory/windows.json` 从私有副本独立列出 8 个真实日窗口。
- `gui-real-data/summary.json` 记录 338.331 s 内 68 次 PID TCP 采样全为 0、两对副本创建/删除、
  结束后副本为 0，源 DB/WAL/SHM 的字节与 mtime 不变，损坏设置 SHA256 也未改变。
- `gui-wal/summary.json` 使用含 **24,752 字节 WAL** 和 SHM 的源库：源三文件哈希、mtime 不变，
  4 次 TCP 采样均为 0，两对副本创建/删除且无残留。该 WAL 仍是合成只读性夹具，不冒充新闻校准。
- 真机故障输入会先显示原生错误对话框，点击“确定”后退出；仅等待进程而不处理对话框会看起来像
  挂起，因此本轮由 Computer Use 实际核对并确认对话框。缺失库、畸形 JSON、canonical JSON 损坏
  三项均以退出码 1 结束，输入未创建或哈希/长度/mtime 不变，且无副本遗留；结果分别在
  `fault-missing-db/result.json`、`fault-bad-json/result.json`、`fault-corrupt-db/result.json`。
  后两项的原生对话框还保存为 `dialog.png`。
- 当前短时性能、首轮与热缓存复测及旧二进制同环境对照见 `docs/performance.md` 第 0 节。
  这些结果仍不替代正在进行的 480 分钟浸泡和第 7 节外部验收。

## 7. 未验证项与原因

> 本节保留 2026-12-12 的判定框架，已按 2026-12-15 的当前状态改写平台行与 CI 行。

| 平台 | 结果 |
| --- | --- |
| Windows x86_64 | 2026-12-12 的双 exe 旧候选完成过全部真机走查、发布包冒烟、回放与粒度切换。**单 exe 版（M5.1 起）尚未在 Windows 启动过**，打包、PE 子系统、终端输出与视觉基线待 Windows CI/真机 |
| Windows ARM64 | `rustup target add aarch64-pc-windows-msvc` 后 `cargo check` 失败于 `zstd-sys` 与 `libsqlite3-sys` 的 C 编译（`stdarg.h` 缺失），**未验证**；待办见 [backlog.md](backlog.md) 第 2 项 |
| Linux | 2026-12-15 在 Linux 沙箱内 `cargo test --workspace` 为 497 通过 / 6 失败（无 wgpu 适配器的 headless 用例）/ 3 ignored；app 需临时打开 eframe `x11` feature。**没有窗口、托盘、原生对话框、单实例、动效偏好等桌面行为验证**，不构成 Linux 支持声明；待办见 [backlog.md](backlog.md) 第 1 项 |
| macOS | 本机无 macOS 主机，**未验证**（`windows`/`tray-icon` 为无条件依赖，且无对应桌面会话）；待办见 [backlog.md](backlog.md) 第 1 项 |

结论：历史上可声明的发布范围是「Windows x86_64、双 exe 旧候选」。**单 exe 版的 Windows 发布
证据仍为空**：CI 已实跑但停在 `Run Clippy`，打包与 `verify-package.ps1` 从未执行；
跨平台能力尚未取得任何证据。

| 项 | 原因 | 建议 |
|---|---|---|
| 长时浸泡（发布后可选） | 不再作为功能完成门禁；480 分钟采样两次中断（5006.801 秒 / 84 样本、242.398 秒 / 5 样本 `0xC000013A`），**480 分钟仍未验证**。本轮 60 分钟 smoke 也 **FAIL / 未完成**：105 样本 / 3,350.061 秒后进程提前退出（退出码 `-1`），CPU 中位 1.024% > 1%，句柄较 warmup 基线 +29（限 ±5）；内存、TCP、临时副本、源库不变与日志检查通过，证据为 `%TEMP%\pinfall-soak-smoke-60-20261212-1505\summary.json`（方法与指标见 [soak-test.md](soak-test.md)） | 需要时单独执行并用 `scripts/verify-soak.ps1` 独立复核，不影响阶段验收；提前退出的触发原因尚未定位，不把退出码直接解释为应用崩溃；见 [backlog.md](backlog.md) 第 7 项 |
| 导出/对比面板按钮的可读性 | 2026-12-12 曾用前台 GUI 代理打开两个面板并截图（截图见 [export-panel-20261212.png](images/export-panel-20261212.png) 与 [diff-panel-20261212.png](images/diff-panel-20261212.png)）；**这两个面板与 `panel_buttons_have_readable_contrast` 断言已先后删除，桌面端导出/对比也不再存在** | 只能作历史证据阅读，不再是现状 |
| 关键词噪声排序 | 已用停用词把 8 个泛词从真实批次前 25 里清掉（见 §5.2），但 `listings/people/local/city` 仍在 | 换更强的区分度权重并重做金样 |
| Authenticode 签名 | 历史双 exe 包均 `NotSigned`；当前单 exe 包同样未签名，无代码签名证书 | 采购证书后接入 CI 签名；见 [backlog.md](backlog.md) 第 4 项 |
| GitHub Actions 远端实跑 | 历史双 exe 版已完成（2026-12-15）：CI 全绿 + 首发 Release `v0.1.2`，见 §4.2.1 与 [backlog.md](backlog.md) 第 5 项。**单 exe 版工作流已在 `windows-latest` 实跑，但未全绿**：fmt 与 workspace 测试通过，`Run Clippy` 每次失败（`pinfall-platform` 两处 Windows 专属测试模块的 `use super::*` 未使用），mapgen、双打包、哈希、`verify-package.ps1`、上传全部 `skipped`；根因已修（本地 `d0dedf0`，未推送），见 [backlog.md](backlog.md) §18 | 推送 `d0dedf0` 触发单 exe 版 CI：确认 `EXE 数 == 1`、`verify-package.ps1`（含更新后的离线 digest）与 release 版本检查 |
| 命名与商标发布核查 | 2026-12-12 已复查 crates.io/GitHub/npm/PyPI/DNS（`docs/naming.md` §7）；账号/域名未注册占位，专业商标检索未完成 | 实际注册名称与域名；商业发布前完成第 9、42 类专业检索 |
| 干净 Windows VM | 当前只在本机解包并隔离 cwd/APPDATA/TEMP，未重建干净 VM | 在无人值守干净 VM 重跑安装前冒烟与离线 CLI；见 [backlog.md](backlog.md) 第 3 项 |
| 多 GPU、集显/独显与电源策略 | 只有本机单环境；未测功耗，也未证明不同驱动一致 | 在目标 GPU/电源组合走查并采样 |
| 只读 ACL 与只读介质 | 自动测试覆盖部分权限路径，但最终包未在真实只读媒体验收 | 用非管理员令牌和真实只读介质复验 |
| 真实断电、崩溃与父目录 fsync | 有进程内故障点和恢复测试，未做真实断电或目录持久化证明 | 使用可控断电/崩溃夹具与文件系统证据验收；见 [backlog.md](backlog.md) 第 6 项 |
| 顶栏响应式布局 | 离屏 egui 渲染在 760–1440 px、中英文下占用矩形均不超窗 | — |
| 日/周/月粒度切换 | 真实库三粒度快照，真机点按后时间轴分别为 12-10→12-11、12-04→12-11、11-13→12-11（**该控件已在 M4.1 从桌面端删除，记录属历史**） | — |

## 8. 托盘菜单真机走查（P2.7，2026-12-11，历史双 exe 布局）

### 8.1 方法

之前几轮卡在「合成鼠标事件打不开托盘菜单」。本轮换成**真实前台输入**：

1. 用 UIA 找到任务栏的「显示隐藏的图标」按钮并真实左键点开溢出面板；
2. 在面板里按名称 `Pinfall · 世界热度观测` 取到图标的屏幕矩形，再用
   `SetCursorPos` + `mouse_event` 发真实的右键按下/抬起（进程先
   `SetProcessDpiAwarenessContext(PER_MONITOR_AWARE_V2)`，坐标与 UIA 同为物理像素）；
3. 菜单是标准的 `#32768` 弹出窗口，用 `GetGUIThreadInfo`/截图确认，再用真实
   方向键 + 回车逐项激活；
4. 每一步都用 Win32 状态回读验证，不靠“菜单弹出来就算过”。

同机有两份 `pinfall-app`（8 小时驻留采样用的旧包 + 本轮新构建），溢出面板里会出现
两个同名图标。**图标顺序不稳定**，所以每次都先用「右键后 `#32768` 窗口的 pid」确认
命中的是哪一个，再动手；驻留采样那个实例只用来做只读对照，不点它的菜单。

### 8.2 结果

> **历史证据：对应界面已在 2026-12-12 产品面收敛中移除。** 下表中的「窗口」尺寸三档、
> 「窗口」→「窗口透明」与「桌面能力」子菜单都不再存在；托盘现在只有显示/隐藏、置顶、
> 点击穿透、退出。本表按当轮实测原样保留。

| 菜单项 | 真实输入 | OS 级证据 |
|---|---|---|
| 隐藏主窗 / 左键图标恢复 | 右键 → ↓ → ↵ | 主窗 `IsWindowVisible=false`、样式从 `0x16CF0000` 变为 `0x6CF0000`（清掉 `WS_VISIBLE`）；再左键图标后恢复为 `true` |
| 「窗口」→ 紧凑 | 右键 → ↓↓ → → → ↵ | 外框从 `1626×958` 变为 `1462×956`（内尺寸 960×600 逻辑点，150% 缩放） |
| 「窗口」→ 窗口置顶 | 同上，子菜单第 4 项 | `ExStyle` `0x40110 → 0x40118`，`WS_EX_TOPMOST` 置位 |
| 「窗口」→ 点击穿透 | 同上，子菜单第 6 项 | `ExStyle` `0x40118 → 0xC0138`，`WS_EX_TRANSPARENT (0x20)` + `WS_EX_LAYERED (0x80000)`；再点一次全部清除 |
| 「窗口」→ 窗口透明 | 同上，子菜单第 5 项 | 见 8.3：本轮修复后 `ExStyle` 加 `WS_EX_LAYERED`，`GetLayeredWindowAttributes` 读回 `alpha=216` |
| 「桌面能力」子菜单 | 右键 → ↓↓↓ → → | 两项为灰色禁用；后续已把文案改为「壁纸模式：平台支持，未实现」「屏保模式：平台支持，未实现」，避免把能力探测读成功能可用 |
| 退出 | 右键 → ↓↓↓↓ → ↵ | 进程退出（`Get-Process` 查不到 PID） |

菜单文案与勾选状态另有截图：主菜单「隐藏主窗 / 窗口 / 桌面能力 / 退出」，
窗口子菜单「紧凑 ✓标准 宽阔 ／ 窗口置顶 窗口透明 点击穿透」。

### 8.3 本轮抓到的真实缺陷：透明项是空操作

> **历史证据：对应界面已在 2026-12-12 产品面收敛中移除。** 窗口透明开关、
> `apply_opacity`、`TRANSPARENT_ALPHA` 与运行期 `WS_EX_LAYERED` 写入均已删除；
> 本节只记录当时的缺陷、根因与复验方式，不代表当前存在透明能力。

走查发现「窗口透明」被勾上、菜单显示 ✓，但窗口 `ExStyle` 一直是 `0x40110`，
画面也完全不透明——**UI 宣称了一个没发生的状态**，正是产品规则禁止的静默无效。

根因在依赖栈：`ViewportCommand::Transparent(true)` 最终调到
`winit 0.30.13` 的 `Window::set_transparent`，而 Windows 后端的
`WindowFlags::TRANSPARENT` 只参与 `to_window_styles` 之外的判断，运行期
`apply_diff` 不会把 `WS_EX_LAYERED`/`LWA_ALPHA` 写进去；只有
`IGNORE_CURSOR_EVENT`（点击穿透）才会顺带置 `WS_EX_LAYERED`。

修复：`pinfall-platform` 新增 `apply_opacity(hwnd, alpha)`，由 app 从
`eframe::Frame::window_handle()` 取到主窗 HWND，在特效变化后的两帧内补写
`WS_EX_LAYERED` + `SetLayeredWindowAttributes`；`TRANSPARENT_ALPHA = 216`（约 85%）。
这是当时全仓唯一一处 `unsafe`（函数级 `#[allow(unsafe_code)]` + 安全说明），
因为该 Win32 调用没有安全封装，而其余三项特效都能走 eframe 视口命令。
该函数已随窗口透明开关一起删除；当前的 `unsafe` 清单见 README「桌面体验」一节。
写入失败会显示「窗口特效应用失败：{detail}」，不会静默保持不透明。

复验（release 新构建，`--db` 真实三窗口库）：点「窗口透明」后
`ExStyle 0x40110 → 0xC0110`、`alpha=216`，截图可见背后窗口的文字透出而点阵仍可读；
再点一次回到 `0x40110`、`layeredAttr=False`。

边界：这只在 Windows 11 + 本机驱动上验证过；`WS_EX_LAYERED` 与 wgpu 交换链的组合
在个别显卡驱动上可能表现为黑窗，未做多机回归，不声明“所有机器一致”。

### 8.4 时间轴快捷键（真实键盘输入）

同机有两个 `pinfall-app` 窗口完全重叠时，截图会拍到上面那个。本轮先把被测窗口
用 `SetWindowPos` 移到未遮挡区域（只改位置，不改尺寸/样式），再用真实左键点标题栏
拿到前台（`GetForegroundWindow` 回读 pid 确认），然后用 `keybd_event` 发真实按键：

| 操作 | 结果（发布包 + 双日窗口库） |
|---|---|
| ← | 由 `12-11 00:00 → 12-12 00:00` 切到 `12-10 00:00 → 12-11 00:00` |
| → | 切回 `12-11 00:00 → 12-12 00:00` |
| 空格（播放） | 播放键变为暂停态，约 4 s 后窗口自动切到另一端并循环 |
| 空格（暂停） | 恢复播放键，时间窗口停在当前值 |

即「播放 / 步进 / 空格切换」三条都由真实输入验证过；此前只有播放按钮的鼠标点按 +
`PLAYBACK_STEP` 日志证据。

### 8.5 窗口对比与导出真机走查（2026-12-12）

> **历史证据：对应界面已在 2026-12-12 产品面收敛中移除。** 顶栏 `∆` 对比面板、四格式导出面板与
> 右下「已点亮 120 个国家」都已删除，对应的两条面板断言也一并移除；现状是溢出菜单里的
> 「对比上一窗口」（地图叠加 + 一行摘要）与「导出当前快照」（固定 canonical HeatField JSON），
> 右下只保留数据覆盖一行。本节记录的是收敛前那一轮的观测。

对象：当前工作树 release `pinfall-app.exe` + 八日真实库 `real.sqlite`，通过 Computer Use
以真实前台输入执行。主窗口、对比面板与导出面板均在真实进程中打开：

| 操作 | 结果 |
|---|---|
| 主窗口 | 播放键为绘制三角形（无缺字方块）；右下显示「部分覆盖 · GDELT 批次 1/96」「已点亮 120 个国家」；左下底图说明有底衬且可读 |
| 点击 `∆` | 打开对比面板，含前窗口/后窗口两个选择器与新增/消失/升温/降温分组；点「计算」后出现结果，滚动可见新增、升温、降温分组，该窗口对没有消失项 |
| 点击「导出」 | 面板列出四种格式；点「地图 PNG」弹出原生保存对话框，标题「地图 PNG」、默认名 `pinfall-day-20261210-map.png`、类型 `地图 PNG (*.png)` |
| Esc 取消 | 无错误弹窗，主窗口恢复可用，没有写出文件 |

本轮抓到的真实缺陷：导出面板四个格式按钮与对比「计算」按钮在默认态是白底白字，只有悬停
才可见。修复为显式 `canvas` 底色 + `text_primary` 文案，并新增
`panel_buttons_have_readable_contrast`（WCAG 对比度 ≥ 4.5:1）。修复后已于 2026-12-12 用
前台 GUI 代理重新打开两个面板并截图，确认四格式与「计算」均为浅色文字 + 深色底，肉眼可读：
[export-panel-20261212.png](images/export-panel-20261212.png)、
[diff-panel-20261212.png](images/diff-panel-20261212.png)。点击对比结果定位由单元测试
`diff_result_click_switches_window_then_selects_place` 覆盖，本轮未逐项点击。
**历史证据：**上面两个断言（`panel_buttons_have_readable_contrast` 与
`diff_result_click_switches_window_then_selects_place`）随面板删除而移除，不再存在于代码中。
