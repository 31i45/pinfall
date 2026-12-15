# 浸泡测试（soak test）规范

> 本文给出可复现的单机长时驻留方法：60 分钟 smoke 与 480 分钟完整浸泡。
> 采集脚本是 `scripts/soak.ps1`，独立复核脚本是 `scripts/verify-soak.ps1`。
> 本文方法已用 2 分钟 preflight 自检（PASS）；60 分钟 smoke 于 2026-12-12 14:49:14 启动，
> 在 3,350.061 秒提前退出，结果为 **FAIL / 未完成**，详见 §11；任何“通过”结论都必须来自
> 实际生成的 `summary.json`，不能用期望值代替证据。

## 1. 范围与不覆盖项

覆盖：Windows x86_64、单机、单 GPU、单个 release `pinfall-app.exe` 进程，在真实八日库上以
`--db` 打开后空闲驻留；观测进程存活、主窗句柄、内存、CPU、句柄、线程、TCP、只读临时副本与
源库是否被改动。

不覆盖（不要用浸泡结论代替）：

| 项 | 原因 |
|---|---|
| 多 GPU / 集显独显切换 / 不同驱动 | 只有本机单环境 |
| 电源策略、休眠唤醒、锁屏 | 采样可能中断，见第 8 节 |
| 真实断电、蓝屏、强杀后的文件系统持久性 | 浸泡只做进程级观察，需可控断电夹具单独验收 |
| Linux / macOS / Windows ARM64 | 未取得运行证据（`docs/walkthrough.md` §7） |
| 多实例并发、联网采集 | 浸泡固定单实例、无网络行为 |
| 垂直同步/真实 present 间隔的帧时间 | 见 `docs/performance.md` §6 |
| 功能正确性、UI 视觉、导出内容 | 由走查与测试覆盖，不属浸泡判据 |

## 2. 前置条件

### 2.1 固定二进制

1. 选定**一个**二进制并记录 SHA256；浸泡期间不得替换文件、不得重新编译或打包。
2. 发布验收应使用发布包解包后的 exe，而不是 `target\release` 的临时产物。上一候选
   （2026-12-12，GUI 子系统修复前）为 `pinfall-app.exe` SHA256
   `4c8be8c628daa80493d33d6c06bfa3d3323487942499115476edcec3f25c36d9`、ZIP SHA256
   `7639570b7a37f66c00daa65654ac9604c310c076438071f1247a4ac19c29e132`。
   脚本会用 `Get-FileHash` 记录实际值，**不要照抄这里的哈希**。
3. 同一份报告里二进制哈希、`run.json` 的 `app_sha256` 与摘要必须一致。

### 2.2 环境隔离

`scripts/soak.ps1` 为子进程单独设置 `APPDATA`、`LOCALAPPDATA`、`TEMP`、`TMP`，指向
`<OutDir>\appdata`、`<OutDir>\localappdata`、`<OutDir>\temp`，并在启动后立即恢复父进程环境。
这样做的代码依据：

- 设置写入 `%APPDATA%\Pinfall\settings.json`（`crates/pinfall-app/src/settings.rs`）；
- 只读库副本建在 `std::env::temp_dir()`，Windows 上即 `%TEMP%`。

不要手工把 `TEMP` 指向仓库目录：副本体积等于源库（约 38 MB 量级），会污染工作树。

### 2.3 源库

默认 `-DbPath` 为八日真实库 `%TEMP%\pinfall-multiday\run3-heat03\real.sqlite`
（`docs/performance.md` §0 记录其 SHA256 为
`c5687bd6a3b654348b4ca31e0839168c1363213ed4e3850789f664bd4176ee07`，以实测值为准）。
脚本在启动前记录主库及 `-wal`/`-shm`/`-journal` 的长度、mtime、SHA256，结束再比一次。

### 2.4 浸泡期间禁止

- 任何 `cargo build`、`cargo test`、打包、`pinfall-cli` 重活；
- 第二个 `pinfall-app` 实例（同名托盘图标会干扰）；
- 对同一源库执行 `pinfall-cli ... build` / `clear`；
- 系统更新、Defender 全盘扫描、大型拷贝；
- 手动点击主窗口、托盘菜单、改变窗口尺寸或置顶。

## 3. 运行方法

脚本参数（默认值即 smoke 口径）：

| 参数 | 默认 | 说明 |
|---|---|---|
| `-Minutes` | `60` | 计划驻留分钟数；480 为完整口径 |
| `-IntervalSeconds` | `30` | 采样间隔；480 分钟口径必须为 `60` |
| `-AppPath` | `target\release\pinfall-app.exe` | 相对路径按仓库根解析 |
| `-DbPath` | `%TEMP%\pinfall-multiday\run3-heat03\real.sqlite` | 必须已存在 |
| `-OutDir` | `%TEMP%\pinfall-soak-<yyyyMMdd-HHmmss>` | 必须不存在或为空 |
| `-ZipSha256` | 空 | 仅用于让 `verify-soak.ps1` 复核 480 分钟证据 |
| `-StartupTimeoutSeconds` | `90` | 等主窗句柄上限 |
| `-StopTimeoutSeconds` | `15` | 关闭请求后等待退出的上限 |

固定启动命令行只有一种形态：`pinfall-app.exe --db "<源库>"`。应用现在也接受 `--live`
并把不带数据路径的启动默认为实时模式，但实时模式会由同一个 `pinfall-app.exe`
分派 CLI（`--internal-cli`）联网采集，
**不作为浸泡对象**；`--demo` 只用于短时性能测量，也不作为浸泡对象。浸泡只测“打开已有
真实库后的空闲驻留”，避免把网络与采集进程混进 CPU/内存/TCP 指标。

### 3.1 60 分钟 smoke（默认，AI 执行）

```powershell
pwsh -NoProfile -File scripts\soak.ps1 `
  -Minutes 60 -IntervalSeconds 30 `
  -AppPath "target\release\pinfall-app.exe" `
  -DbPath "$env:TEMP\pinfall-multiday\run3-heat03\real.sqlite" `
  -OutDir "$env:TEMP\pinfall-soak-smoke-60-20261212"
```

只想验证脚本链路时，可用 `-Minutes 2 -IntervalSeconds 30` 做 2 分钟 preflight（warmup 约 61 s、
约 5 条样本）；它只是脚本自检，不构成任何驻留结论。

### 3.2 480 分钟完整浸泡（用户夜间执行）

```powershell
pwsh -NoProfile -File scripts\soak.ps1 `
  -Minutes 480 -IntervalSeconds 60 `
  -AppPath "target\release\pinfall-app.exe" `
  -DbPath "$env:TEMP\pinfall-multiday\run3-heat03\real.sqlite" `
  -OutDir "$env:TEMP\pinfall-soak-full-480-20261212"
```

发布验收时把 `-AppPath` 换成发布包解包后的 exe，并加 `-ZipSha256 <zip 哈希>`；
本轮没有重新打包，`target\release` 产物的 SHA256 为
`E3B06AF2374BC7F03DED7AFA044EA6705DBBF23A760B98DCB2C63F179C3CE20E`，没有 ZIP 哈希，
`verify-soak.ps1` 不适用于本轮 60 分钟 smoke 证据。

脚本不会把控制台输出写进 `-OutDir`，需要留档时用重定向，但目标文件要放在 `OutDir` 之外：

```powershell
pwsh -NoProfile -File scripts\soak.ps1 ... *> "$env:TEMP\pinfall-soak-full-480-console.log"
```

### 3.3 启动、停止与异常退出

- 启动：脚本 `Start-Process` 后轮询 `MainWindowHandle`（100 ms 粒度）直到非零，记录冷启动秒数；
  超时或进程先退出则写 FAIL 摘要并退出非零。
- 停止：先 `CloseMainWindow()`。**主窗关闭在托盘可用时会被 `handle_close` 取消并隐藏**
  （`crates/pinfall-app/src/app.rs`：`should_hide_on_close`），进程不会退出，因此脚本在
  `-StopTimeoutSeconds` 内未退出时会 `Stop-Process -Force`，并在 `summary.json` 的
  `stop_method` 里写明实际路径。
- 异常退出：进程提前消失时记录退出码、把最后一条样本标为 `alive=False`、写 FAIL 摘要后退出 1；
  已写入的 `samples.csv` 保留，便于定位。
- 硬终止与只读副本：副本是"每次加载库时短暂持有、`Drop` 时删除"，空闲态强杀通常不遗留；
  若采样恰好落在一次加载上会看到瞬时副本，见第 8 节。

## 4. 指标与阈值

| 指标 | 阈值 | 采集/计算方式 |
|---|---|---|
| 进程存活 | 100% 样本存活，无提前退出 | `Process.HasExited` |
| 主窗句柄与响应 | 100% 样本句柄 ≠ 0 且 `Responding = True` | `MainWindowHandle`、`Process.Responding` |
| 工作集 / 私有字节 | 两者都 ≤ 600 MB | `WorkingSet64`、`PrivateMemorySize64` 的最大值 |
| warmup 后增长 | ≤ 32 MB **或** ≤ 10%（工作集、私有字节各判一次） | warmup 窗口内均值为基线，之后取最大值减基线 |
| CPU 中位数 | ≤ 1% 单核 | 相邻样本 `TotalProcessorTime` 差分 ÷ 墙钟时间 |
| CPU p95 | ≤ 5% 单核 | 同上，取 95 分位 |
| 句柄漂移 | 相对 warmup 基线的差 ≤ ±5 | warmup 结束后第一条存活样本 vs 最后一条存活样本 |
| 线程漂移 | 相对 warmup 基线的差 ≤ ±2 | 同上 |
| TCP 连接 | 最大值为 0，且采样无错误 | `Get-NetTCPConnection -OwningProcess <pid>` |
| 退出后只读副本 | 隔离 `TEMP` 与源库目录均为 0 | 目录名前缀 `pinfall-read-only-v1-` |
| 源库未改动 | 主库/`-wal`/`-shm`/`-journal` 的集合、长度、mtime、SHA256 全同 | 启动前后各一次 |
| panic / 重复 ERROR | panic 行 0 条；相同 ERROR 文本不重复出现 | 扫描 `app-stderr.log`、`app-stdout.log` |
| 时长完整 | 实际墙钟 ≥ 计划 − 1.5 × 采样间隔 | 脚本计时 |

warmup 窗口取 `min(600 s, max(60 s, 实际时长/2))`：480 分钟与 60 分钟都是前 10 分钟（600 s）；
2 分钟 smoke 的实际墙钟略超 120 s，半值因此略大于 60 s，preflight 记录的 warmup 为 61 s；
`-Minutes 1` 落到下限 60 s。

**句柄与线程的 ± 是相对 warmup 基线，不是相对进程第一帧。** 基线取 warmup 结束后的第一条存活
样本，比较最后一条存活样本。原因是启动阶段 wgpu/winit 会先建线程池再撤掉：preflight 实测线程数
从 44 降到 40，这是初始化完成后线程池收敛的正常瞬态，用第一帧当基线会把它误判成泄漏。
`handles_first` / `threads_first` 仍然保留在 `metrics` 里，用于衡量启动瞬态幅度，但不参与判定。

若整段运行都没有 warmup 之后的样本（例如中途崩溃、时长过短），基线回退到全量第一条样本，
并把 `metrics.warmup_baseline_is_fallback` 置为 `true`、在 `notes` 与 `checks.*.detail` 里写明
"fallback to the first sample"，不隐藏这次降级。

历史 20 分钟采样（`docs/performance.md` §4.1）在第 10 分钟出现过一次 +36 句柄的台阶，且当时有
并发负载；按现口径，落在 warmup 窗口内的台阶不进基线，但**台阶如果发生在基线之后仍会如实判
FAIL**，不做"取均值掩盖"处理，需要在报告里说明台阶时间点与当时的机器负载。

## 5. 证据与判定

### 5.1 证据文件

`-OutDir` 下：

| 文件 | 内容 |
|---|---|
| `samples.csv` | 每次采样的原始行（见下） |
| `summary.json` | 汇总指标、逐项 `checks`、`result`、`failure_reasons`、`database_after` |
| `run.json` | 启动参数、PID、二进制与源库路径、`database_before`、隔离目录 |
| `app-stdout.log` / `app-stderr.log` | 子进程标准输出/错误（panic 与 ERROR 扫描来源） |
| `appdata/`、`localappdata/`、`temp/` | 子进程隔离环境，用于复查隐藏写入与副本 |

`samples.csv` 的列依次为：

```
timestamp_utc, elapsed_seconds, pid, alive, responding, main_window_handle,
working_set_bytes, private_bytes, cpu_total_seconds, cpu_percent, handles, threads,
tcp_count, tcp_error, read_only_copy_count, note
```

其中 `pid, elapsed_seconds, responding, main_window_handle, working_set_bytes, private_bytes,
cpu_total_seconds, handles, threads, tcp_count, tcp_error, read_only_copy_count` 沿用
`verify-soak.ps1` 的列名，便于独立复核；`alive, cpu_percent, note` 是新增的可读列。

`summary.json` 关键字段：`result`、`failure_reasons`、`sample_count`、`elapsed_seconds`、
`completed_full_duration`、`completed_480_minutes`、`terminal_error`、
`process_was_alive_before_test_stop`、`stop_method`、`metrics.*`、`checks.*`、`database_after`、
`database_unchanged`。

其中 `metrics.handles_first` / `threads_first` 保留启动第一帧的原始值，
`metrics.handles_warmup_baseline` / `threads_warmup_baseline` 是句柄/线程漂移的判定基线
（`warmup_baseline_elapsed_seconds` 给出基线采样时刻），`metrics.warmup_baseline_is_fallback`
标记"没有 warmup 后样本、已回退到全量首条"这一降级。

证据放 `dist\soak\<口径>-<时间>`；`/dist/` 已在 `.gitignore` 中，不要提交原始采样。

### 5.2 通过/失败规则

- 退出码 `0` 当且仅当 `checks` 全部通过且 `failure_reasons` 为空 → `result = PASS`。
- 任一 `check` 失败 → `FAIL`，退出码 `1`；`failure_reasons` 逐项列出指标名与实测值。
- 前置校验失败（exe 或源库不存在、`OutDir` 非空）直接抛错、非零退出、**不写摘要**；
  这种情况不能算"跑过"。
- 480 分钟口径还要求实际时长 ≥ 28800 s 且 `terminal_error = ''`；`verify-soak.ps1` 另加
  `sample_count ≥ 480` 与逐样本检查。

### 5.3 与 `verify-soak.ps1` 的关系

`verify-soak.ps1` 是给 480 分钟口径准备的**独立复核器**，会重新读 `run.json`、`summary.json`、
`samples.csv`，并自己再算一遍趋势与源库哈希。它对输入的要求比 smoke 严格：

- `run.json`：`requested_duration_minutes = 480`、`interval_seconds = 60`、`app_sha256`、
  `zip_sha256`、`database_path`、`database_before[]`、`pid`；
- `summary.json`：`completed_480_minutes = true`、`elapsed_seconds ≥ 28800`、`terminal_error = ''`、
  `process_was_alive_before_test_stop = true`、`database_unchanged = true`、`sample_count`、
  `database_after[]`；
- `samples.csv` 至少 480 行、间隔 ≤ 75 s、首样本 ≤ 15 s、末样本 ≥ 28740 s。

`soak.ps1` 的字段名与上述契约保持一致，因此 480 分钟证据可以直接复核：

```powershell
pwsh scripts/verify-soak.ps1 `
  -Work dist\soak\full-480-20261212 `
  -ExpectedAppSha256 <实测 exe SHA256> `
  -ExpectedZipSha256 <发布 ZIP SHA256> `
  -ExpectedDatabasePath "$env:TEMP\pinfall-multiday\run3-heat03\real.sqlite" `
  -ExpectedDatabaseSha256 <实测源库 SHA256>
```

以下两种情形 `verify-soak.ps1` 一定失败，属预期而非缺陷：60 分钟 smoke（时长与间隔不符合）、
以及没有给 `-ZipSha256` 的本地构建浸泡（缺少发布 ZIP 哈希）。此时只能引用 `summary.json`，
并明确标注"未经独立复核器复核"。

## 6. 停止条件

脚本在采样循环中持续判停，一旦触发就结束采样、保留已有证据、写 FAIL 摘要：

| 条件 | 判据 | 目的 |
|---|---|---|
| 进程退出 | 任一采样 `HasExited = true` | 崩溃/自退出 |
| 窗口句柄或响应丢失 | 连续 2 个采样句柄为 0 或 `Responding = false` | 卡死、被隐藏 |
| 内存超限 | 连续 2 个采样工作集或私有字节 > 600 MB | 失控增长 |
| CPU 持续偏高 | 单核 CPU > 10% 且持续 ≥ 300 s | 忙循环、被外部负载污染 |
| 句柄持续增长 | 连续 12 个采样单调递增且累计 ≥ 48 | 泄漏嫌疑 |
| 计划时长到达 | 墙钟 ≥ `-Minutes × 60` | 正常结束 |

触发停止不等于自动判负全部指标：`checks` 依然按实测值逐项计算，失败原因会同时写入
`failure_reasons`，便于区分"超阈值"和"提前终止"。

## 7. 分工与结论口径

| 角色 | 做什么 | 不做什么 |
|---|---|---|
| AI（默认） | 跑 60 分钟 smoke；只审阅 `summary.json` 与 `samples.csv` 关键列；如失败，给出定位建议 | 不擅自重跑 480 分钟、不改阈值、不把 smoke 当长时结论 |
| 用户（夜间） | 按第 3.2 节命令跑 480 分钟；确保不睡眠、不操作窗口、不构建 | 不在浸泡中替换二进制或编辑源库 |
| AI（次日） | 只读 `summary.json` / `samples.csv` / 两份日志；必要时对 480 证据跑 `verify-soak.ps1` | 不重跑、不"补测"、不改写既有证据 |

结论口径：

- 只有 60 分钟 smoke：只能声明"60 分钟 smoke 通过/失败"。
- **没有 480 分钟 `summary.json`（`result = PASS`）就不得宣称长时驻留通过**；
  即使 `docs/performance.md` 里有短时数字也不行。
- 480 分钟未跑满（提前退出、样本不足、时长不够）一律按"未完成"记录，并保留失败证据路径。
- 历史失败范例：旧候选 480 分钟采样在 5006.801 s 提前退出、只有 84 个样本；
  当前候选一次计划任务启动在 242.398 s 以 `0xC000013A` 结束。两者都属"未完成"。

## 8. 常见失败排查

| 现象 | 常见原因 | 处理 |
|---|---|---|
| 启动即 FAIL，`main window handle` 从未出现 | exe 路径错、源库被占用或版本不匹配、wgpu 适配器初始化失败 | 先手工 `pinfall-app.exe --db <库>` 跑一次；原生错误对话框内容记入报告 |
| 中途句柄变 0、随后进程仍在 | 点了关闭按钮或托盘"隐藏"（关闭被取消并隐藏）、锁屏 | 重跑，期间不要碰窗口；锁屏后恢复会如实判失败 |
| CPU 中位数/ p95 超标 | 同时编译、打包、Defender 扫描、另一个 Pinfall 实例 | 清场后重跑；不要用"污染值"当结论 |
| 工作集或私有字节 > 600 MB | 打开了巨大 JSON fixture、换了二进制、系统压缩内存异常 | 核对 `run.json.app_sha256` 与证据一致性 |
| warmup 后增长超 10% 且超 32 MB | 真实泄漏或加载态堆积 | 保留 `samples.csv`，取增长起点时间与 `handles/threads` 对照；不要改阈值 |
| 句柄相对 warmup 基线漂移超 ±5 | 未隔离的并发负载、托盘图标重建、加载态堆积 | 记录台阶出现的时间点与当时操作，再决定是否重跑；启动瞬态只出现在 `handles_first`，不影响判定 |
| `tcp_count` 非 0 | 有隐式网络行为或 PID 复用 | 在 `tcp_error`/`note` 之外记录 `Get-NetTCPConnection` 明细，单独提 issue |
| `tcp_error` 非空 | 主机缺 `Get-NetTCPConnection`（NetTCPIP 模块） | 该项按失败处理；补齐模块后重跑 |
| 退出后隔离 `TEMP` 仍有 `pinfall-read-only-v1-*` | 强杀恰好发生在一次库加载中；或加载失败未清理 | 记录目录名里的 PID/时间戳，确认对应源库后删除；下次重跑观察是否复现 |
| 源库 hash/mtime 变化 | 同时有 CLI 或另一个实例在写同一库 | 立即中止，先查清写入者；不可用改过的库继续当基线 |
| 采样间隔出现大缺口 | 机器睡眠/休眠、任务计划被挂起 | 关闭睡眠与快速启动，重跑；缺口会如实进入 `samples.csv` |
| `samples.csv` 只有 1 行 | 首采样后进程即退出 | 看 `app-stderr.log` 与退出码 |
| `OutDir` 报"非空" | 复用了旧目录 | 换新目录；旧目录先归档 |

## 9. 清理临时目录

先确认没有 `pinfall-app` 在运行，再删除隔离目录与残留副本：

```powershell
Get-Process pinfall-app -ErrorAction SilentlyContinue | Select-Object Id, Path
Remove-Item -LiteralPath "$env:TEMP\pinfall-soak-smoke-60-20261212" -Recurse -Force
Get-ChildItem -LiteralPath $env:TEMP -Directory -Filter 'pinfall-read-only-v1-*' |
  Remove-Item -Recurse -Force
```

注意事项：

- 隔离目录里的 `temp\` 是**证据的一部分**（副本残留=0 就是在这里判的），先看 `summary.json`
  再删；归档时保留 `samples.csv`、`summary.json`、`run.json`、两份日志即可。
- 不要对真实八日库执行 `pinfall-cli --db <库> clear --yes`：该命令会连同源库和快照一起删除，
  只适合一次性夹具；清理残留副本请按上一条手工删除。
- 副本目录名的形式是 `pinfall-read-only-v1-<源库规范路径的 SHA256>-<pid>-<纳秒时间戳>-<序号>`，
  据此可以判断某个残留属于哪一次运行（`crates/pinfall-store/src/store.rs`）。

## 10. 与现有实现相关的事实

- `pinfall-app` 接受 `--live`、`--demo`、`--db PATH`、单个 fixture 路径；数据源分别是
  实时采集（默认，无参数时）、内嵌演示、SQLite 本地库（`.sqlite`/`.sqlite3`/`.db`）与 JSON 快照。
- 默认实时模式会由同一个 `pinfall-app.exe` 分派 CLI（`--internal-cli`）采集，把库写到
  `%LOCALAPPDATA%\Pinfall\pinfall-live.sqlite`；浸泡必须用 `--db` 指向固定真实库，
  不要让实时采集进程参与采样。
- 本地库以 `Store::open_read_only` 打开：先流式复制主库与 `-wal`/`-journal` 到私有临时目录，
  SHM 在副本目录内重建，连接带 `PRAGMA query_only = ON`；因此源库及其 sidecar 的字节与
  mtime 不应变化。每次窗口加载都会新建/释放一份副本，所以空闲采样应为 0。
- 设置写 `%APPDATA%\Pinfall\settings.json`，这是必须隔离 `APPDATA` 的原因。
- 主窗关闭在托盘可用时被取消并隐藏，脚本据此把 `Stop-Process` 作为最终停止手段，并在摘要
  里记录 `stop_method`。
- 阈值（第 4 节）与 `scripts/soak.ps1` 顶部常量一一对应；改阈值必须同时改本文并在报告中
  说明改动理由，不得在跑完后回填。

## 11. 本轮执行记录

| 项 | 对象 | 结果 | 证据 |
|---|---|---|---|
| 2 分钟 preflight | `target\release\pinfall-app.exe` SHA256 `E3B06AF2…3CE20E`，真实八日库 | **PASS**：11 样本 / 122.561 s；CPU 中位 0.77%、p95 1.44%；工作集 271 MB、私有 461 MB；TCP 0；副本 0；源库未变 | `%TEMP%\pinfall-soak-preflight2-143953\summary.json` |
| 60 分钟 smoke | 同一二进制与源库 | **FAIL / 未完成**：105 样本 / 3,350.061 s（55 分 50 秒）后进程提前退出，退出码 `-1`；CPU 中位 1.024% > 1%，p95 3.269% 通过；句柄自 warmup 基线 782 增至 811（+29，限 ±5）；工作集峰值 263.3 MB、私有字节峰值 471.2 MB、私有增长 8.8 MB（1.90%）均通过；TCP 0、副本 0、源库未变、panic/ERROR 0 | `%TEMP%\pinfall-soak-smoke-60-20261212-1505\summary.json` |
| 480 分钟完整浸泡 | 未运行 | **未验证**；由用户按 §3.2 夜间执行，AI 只审阅摘要 | backlog 第 7 项 |

preflight 第一次曾因“线程 44→40”判 FAIL；原因是 wgpu/winit 启动线程池在初始化后退出，
而旧脚本拿进程第一帧做基线。脚本已改为以 warmup 结束后第一条存活样本做句柄/线程基线，
原始首帧值仍保留在 `handles_first`/`threads_first`；这不是放宽阈值，也不改变内存/CPU/副本判据。
