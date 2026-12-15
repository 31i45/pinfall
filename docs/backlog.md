# 待办清单：本机（Linux 沙箱 / Win11 x86_64）不能完成或不适合完成的事项

> 编写日期：2026-12-12；**2026-12-15（M5.2）逐条复核并重排**。本文只记录**执行清单**，
> 不含实现代码，也不改变任何既有验收结论。每个条目都来自某份文档里已经写明的
> 「未验证 / 未达成 / 按决策不做」，不是新提出的需求。
> 文中引用的 `dist/package-verification-*`、`dist/release-candidate-*` 证据目录已在
> 2026-12-12 空间回收中删除，路径只作历史记录。
>
> **2026-12-15 状态摘要**：发布形态已收敛为**单个 `pinfall-app.exe`**（M5.1，CLI 由同一 exe
> 的参数分派提供），桌面端只保留「看」与感知（M4.1 已删除回放/对比/导出 UI）；远端 CI 的
> 历史全绿与 `v0.1.2` Release 都属于**双 exe 旧布局**。单 exe 版工作流**已在 `windows-latest`
> 实跑**（M5.1 起每次 push 都跑），但长期卡在 `Run Clippy`：单 exe 打包链（mapgen/双打包/
> 哈希/`verify-package.ps1`/上传）**至今零 CI 执行**。本文第 5 项因此拆为「历史已完成」与
> 「第 18 项：单 exe 版 CI 与真机视觉基线」。2026-12-15 已定位并本地修掉 clippy 根因
> （提交 `d0dedf0`，**未推送**），状态详见 §18。

## 0. 使用约定

- 每条固定四段：**现状**（可查证的代码或测量事实）、**为什么不在当前本机做**、
  **前置条件**（必须先具备什么才能开工）、**验收标准**（怎样才算做完，必须可复现）。
- 条目存在**不代表**对应能力可用，也不代表已经在做。所有条目默认状态为「未开始」，
  已完成项在汇总表里显式标注（第 5 项：双 exe 历史 CI；第 19 项：源可用数，2026-12-15）。
- 任何一条完成后，必须把结论回写到它引用的原文档（`walkthrough.md`、`performance.md`、
  `sources.md`、`geo-coverage.md`）并在本文标记，不能只更新本文件。
- 本文不允许写入估算、外推或「应该没问题」类结论；没有实测证据的条目只能停在「未验证」。

| # | 条目 | 阻塞性质 | 需要谁 / 什么 |
|---:|---|---|---|
| 1 | Linux / macOS 构建与桌面运行 | 平台缺失 | 非 Windows 主机或 runner |
| 2 | Windows ARM64 构建与真机验证 | 工具链 + 设备缺失 | ARM64 MSVC 工具链 + ARM64 设备 |
| 3 | 干净 Win11 x64 VM 验收 | 环境缺失 | 新装 Windows VM |
| 4 | 代码签名与 SmartScreen | 资质缺失 | OV/EV 证书与签名设施 |
| 5 | 双 exe 版远端 CI 实跑 | 已完成（2026-12-15，历史布局，见 §5） | — |
| 6 | 真实断电 / 强制关机恢复 | 破坏性验证 | 可断电 VM + 快照 |
| 7 | 480 分钟浸泡 | 独占资源 | 独占机器 8 小时 |
| 8 | admin2 / 区县覆盖 | 预算与需求未定 | 产品决策 + 语料 |
| 9 | 61 个首府例外 | 分辨率事实 | 产品决策（档位或接受） |
| 10 | 62 个单格微型国家形状压缩 | 分辨率事实 | 产品决策（档位或接受） |
| 11 | 冷启动 `< 400 ms` 未达成 | 产品取舍 | 产品决策 + 跨机器基线 |
| 12 | 浮窗只有基础模式 | 功能扩展 | 设计与定位决策 |
| 13 | BBC / Guardian / Al Jazeera 不可达 | 网络不可达 | 目标网络可达 |
| 17 | 默认实时模式跨网络启动 | 网络环境缺失 | 多地区网络 / 干净 VM |
| 18 | 单 exe 版 Windows CI 与真机视觉基线 | CI 已实跑但未全绿（clippy）+ 真机缺失 | 推送修复 + Windows 真机（见 §18） |
| 19 | 源可用数（sources 可用计数） | 已完成（2026-12-15，M6.3，见 §19） | — |
| 20 | GUI 自动化（窗口/托盘/对话框） | 工具与稳定性 | Windows GUI 自动化设施（见 §20） |

**已完成（不再作为待办）**

| 项 | 完成标志 | 证据 |
|---|---|---|
| 单 exe 收敛 | 发布包只保留 `pinfall-app.exe`，CLI 由同一 exe 的参数分派提供；采集子进程用 `current_exe()` + `--internal-cli` 自 spawn；打包/验证脚本、`release.yml` 资产与文档同步为单 exe | M5.1 提交 `a9d01cc`；`crates/pinfall-cli/src/lib.rs` 的 `wants_cli`/`main_entry_from_process`；`scripts/package-windows.ps1`、`scripts/verify-package.ps1`；Linux 实跑 `--internal-cli build/export` 与 `pinfall-cli` digest 一致 |

> 注意：单 exe 的**代码与脚本**已完成，但它在 Windows 上的 CI、真机启动与视觉基线仍未验证，
> 因此保留为第 18 项待办，不把「代码合并」写成「已验收」。

---

## 1. Linux / macOS 构建与运行

**现状**

- `crates/pinfall-platform/src/lib.rs` 第 7 行的设计边界写的是「MVP 只实现 Windows；macOS / Linux
  在 `cfg` 门禁下返回明确的『未实现』桩」。
- 非 Windows 的桩只存在于部分模块：`window.rs`、`dialog.rs`、`capability.rs` 有
  `#[cfg(not(target_os = "windows"))]` 分支；`tray.rs` 没有非 Windows 分支，而托盘/窗口/原生对话框
  的行为（`WS_EX_TOPMOST`、点击穿透的 `WS_EX_TRANSPARENT`、`IFileSaveDialog`）
  全部是 Windows 实现。
- `crates/pinfall-platform/Cargo.toml` 里 `windows` 与 `tray-icon` 是**无条件依赖**，因此这条路
  目前不是「缺行为」，而是「编不过」。
- 2026-12-15 补充：Linux 沙箱内可以编译并跑测试（app 需临时打开 eframe `x11` feature），
  `cargo test --workspace --offline` 为 497 通过 / 6 失败（无 wgpu 适配器的
  headless 用例）/ 3 ignored。**这只证明逻辑层可移植，不证明桌面行为可用**。
- [walkthrough.md](walkthrough.md) §7：本机无 macOS 主机、无 Linux 桌面会话，**未验证**。

**为什么不在当前本机做**

WSL 里能编译也不等于能验收：托盘、分层窗口、原生对话框、置顶与点击穿透都需要真实窗口服务器
与会话；WSL 的 `DISPLAY` 是转发到 Windows 的合成环境，得到的「通过」无法写成 Linux 桌面结论。
Linux 侧还要求 GTK3 / libappindicator 之类的系统库，本机没有安装条件，也没有第二台机器验证
X11 与 Wayland 两种会话的差异。

**前置条件**

1. 先做产品决策：是否支持 Linux / macOS。不支持就保持现状，只补齐「明确不可用」的界面与退出路径。
2. 若支持：一台 Linux 桌面（X11 与 Wayland 各一次）与一台 macOS 设备或对应 CI runner；
   在 Linux 上装齐 GTK3 与托盘依赖；把 `windows` / `tray-icon` 改为按目标平台门控依赖。
3. 明确降级契约：没有托盘时如何退出、没有原生存档对话框时导出如何落盘、能力探测如何呈现
   「未实现」而不是灰色假按钮。

**验收标准**

- `cargo build --release --workspace` 与 `cargo test --workspace --locked` 在三个平台各自通过
  （或在文档中明确写出「该平台不支持，命令直接报错并说明原因」）。
- 在真实 Linux（X11、Wayland）与 macOS 桌面会话上：主窗出图、`--demo` 与 `--db` 两条数据路径、
  时间轴回放、日/周/月切换、单一快照导出（无原生对话框时的替代路径必须写在文档里）。
- 坏输入仍显式报错：缺库、空库、不支持的扩展名、快照摘要不一致，与 Windows 行为一致。
- 平台能力探测在非 Windows 返回 `Unavailable` 并给出原因，界面不出现「点了没反应」的控件。
- 把实测平台清单回写到 README §7 与 walkthrough §7；未实测的组合继续写「未验证」。

---

## 2. Windows ARM64 构建与真机验证

**现状**

- README §7 与 [walkthrough.md](walkthrough.md) §7：`rustup target add aarch64-pc-windows-msvc` 后
  `cargo check` 失败于 `zstd-sys` / `libsqlite3-sys` 的 C 代码编译（缺目标平台 MSVC 头文件，
  `stdarg.h` 之类），属**工具链缺口**，不是 Rust 层不兼容。
- 打包脚本 `scripts/package-windows.ps1` 目前只产出 x86_64 包，PE 导入表校验也按 x64 预期。

**为什么不在当前 Win11 x86_64 本机做**

- 本机只装了 x64 的 MSVC 生成工具，没有 `MSVC v143 C++ ARM64 build tools`，C 依赖无法交叉编译。
- 即使交叉编译通过，也没有 ARM64 设备可以运行；而本项目所有关键结论（置顶、点击穿透、
  托盘、冷启动、空闲 CPU）都是「真机 + Win32 状态回读」得出的，交叉编译产物无法替代。

**前置条件**

- 安装 ARM64 MSVC 生成工具与对应 Windows SDK；确认 `zstd-sys` / `libsqlite3-sys` /
  其它 C 依赖的交叉编译方式（含 pregenerated 绑定）。
- 一台 Windows on ARM 设备（Snapdragon X 系列等），能安装便携包并读取 Win32 扩展样式。
- 打包脚本增加目标三元组参数与 ARM64 产物命名，避免覆盖 x64 包。

**验收标准**

- `cargo test --workspace --locked` 与 `cargo clippy --workspace --all-targets --locked -- -D warnings`
  在 `aarch64-pc-windows-msvc` 上通过（不能跑测试时，至少 `cargo build --release` 通过且说明原因）。
- 真机：`--demo` 与 `--db` 八日真实库都能出图；回放、粒度切换、单一 HeatField JSON 导出；
  CLI 侧 `export` 的 heatfield/json/csv/png 四格式各生成一次。
- 真机回读：托盘菜单全部命令（显示/隐藏、置顶、点击穿透、退出）、置顶 `WS_EX_TOPMOST`、
  点击穿透 `WS_EX_TRANSPARENT`，与 x64 走查表逐项对应。
- 冷启动、空闲 CPU、工作集按 `performance.md` 的同一协议重测并单独成表，不与 x64 数字混用。
- PE 导入表校验通过（无动态 MSVC/UCRT 家族），产出的 ARM64 ZIP 与其 `.sha256` 可复验。

---

## 3. 干净 Win11 x64 VM 验收

**现状**

- 只在**本机**解包并隔离 `cwd` / `APPDATA` / `TEMP` 做验证（walkthrough §4.3、§6.2）。
- 便携包已经通过静态 CRT：`scripts/package-windows.ps1` 解析两个 PE 的导入表，硬失败拒绝
  `VCRUNTIME*` / `MSVCP*` / `MSVCR*` / `UCRTBASE` / `api-ms-win-crt-*`；`verify-package.ps1`
  复验许可索引、PE 导入、离线摘要、四种导出与 `clear`。
- 本机是已装 VS、VC++ 运行库、NVIDIA 驱动与既有 D3D 缓存的环境，因此「不要求另装运行库」
  目前是**静态结论**，没有在缺运行库的机器上实测过。

**为什么不在当前 Win11 x86_64 本机做**

本机无法做负向环境：卸载系统运行库、清除 GPU 驱动状态、保证「无任何前一轮残留」在本机既做不到
也不该做（会破坏开发与并行会话环境）。本机也没有第二块可随时回滚的系统盘。

**前置条件**

- 一个新建 Win11 x64 VM（未装 VS、VC++ Redistributable、Rust、任何 Pinfall 历史版本），
  可打快照/回滚；基础显示适配器（无 3D 加速）与虚拟 GPU 两种配置各一份。
- 可脚本化的检查清单：解压、启动、故障注入、清除、残留扫描（用户目录、`%TEMP%`、
  注册表 Run 项、开始菜单、防火墙规则、计划任务、服务）。

**验收标准**

- 全新快照上解压 ZIP 直接双击 `pinfall-app.exe`，**不弹缺 DLL**；CLI 同样可直接运行。
- 用八日真实库 `--db` 出图；托盘全部命令可用；四格式导出各生成一次；`clear --yes` 后
  按清单扫描**零残留**，重复 `clear` 返回 `removed=0`。
- 在无 3D 加速的显示适配器上：要么正常出图，要么给出明确错误与说明，不得黑窗或静默空白。
- 记录该 VM 上的冷启动、空闲 CPU、工作集，与 `performance.md` §0 对照但不混用。
- 结论回写 walkthrough §7 的「干净 Windows VM」行，并注明 VM 镜像版本与是否装过运行库。

---

## 4. 代码签名与 SmartScreen

**现状**

- 当前（M5.1 起）发布包只有一个 `pinfall-app.exe`，与历史双 exe 包一样**均未签名**
  （历史状态见 walkthrough §4.3）。
- README §8 已写明：SHA256 只能发现内容变化，**不能证明发布者身份**；SmartScreen 可能提示
  未知发布者。
- 未签名也意味着「同一输入两次打包字节一致」这条可复现性声明与签名流程存在冲突：
  签名会改写 PE 字节。

**为什么不在当前 Win11 x86_64 本机做**

没有代码签名证书（OV/EV 需要企业主体与实名审核），也没有受控私钥存放（HSM 或云签名服务）
与时间戳服务。用本机自签名证书生成的东西不能产生 SmartScreen 信誉，却极易被读成
「已签名、已通过」，属于制造假证据。

**前置条件**

- 采购 OV 或 EV 代码签名证书并完成主体核验；确定私钥保管方式（HSM / USB token / 云签名）。
- 在 CI 中接入签名步骤并保护密钥（不得进入仓库或日志）；选定时间戳服务器。
- 明确签名与「ZIP 逐字节可复现」的关系：签名后应当改为「签名前的可复现性 + 签名产物哈希」。

**验收标准**

- `Get-AuthenticodeSignature` 对两个 exe 返回 `Valid`，`SignerCertificate` 主体与发布主体一致，
  且带时间戳。
- 干净 VM 上首次下载并运行，SmartScreen 显示可识别的发布者；若为 OV 证书需要信誉积累，
  必须如实写成「首次可能仍提示，需观察」而不是承诺「立刻无提示」。
- 签名后重跑全部发布门禁（双打包比较规则按新口径改写、`verify-package.ps1`、四格式导出、
  `clear`），并把新哈希与签名主体写回 README §8 与 walkthrough §4。

---

## 5. 双 exe 版远端 CI 实跑（历史，已完成）

**现状**（2026-12-15 已完成；**仅对应双 exe 旧布局**，单 exe 版见第 18 项 / §18）

- `.github/workflows/ci.yml` 曾在 GitHub `windows-latest` 实跑并全绿：run
  <https://github.com/31i45/pinfall/actions/runs/49339935566>（提交 `783c77e`），覆盖 fmt、
  工作区测试、Clippy、`pinfall-mapgen --verify`、双打包逐字节比较、独立摘要复验、
  `verify-package.ps1` 与构件上传。
- `.github/workflows/release.yml` 曾由 tag `v0.1.2` 触发并成功发布：run
  <https://github.com/31i45/pinfall/actions/runs/49349924420>，先复用 CI 门禁，再发布 ZIP、
  两个 EXE、`.sha256` 与 `SHA256SUMS.txt`，并在 workflow 内重新下载复核哈希与 PE 子系统。
- Release 页 <https://github.com/31i45/pinfall/releases/tag/v0.1.2>（pre-release、未签名）；
  本机已独立下载全部资产重算，三项哈希与 `SHA256SUMS.txt` 完全一致，`pinfall-app.exe`
  子系统 = 2、`pinfall-cli.exe` = 3（详见 README §8 的历史段）。
- 远端构建哈希（ZIP `b967a4cb…`）与本机历史打包哈希（`6291de49…`）不同，原因是构建环境/
  提交不同，已在 README §8 明确标注，不冒充逐字节相同。
- 当时修复的三个远端失败均有日志证据：headless 帧时间在软件适配器上改为 NOT RUN（硬件仍 4ms
  硬断言）、关键词 debug 门禁由 2ms 显式修订为 4ms、`fc.exe` 改用绝对路径、release 解压目录
  动态定位。

**为什么不在当前本机重做**

远端 CI 的定义就是「在另一台干净 runner 上跑」。本机只能证明脚本可执行，无法证明
`windows-latest` 上的 Rust 版本、磁盘配额、超时与缓存行为。本轮（M5.2）按要求
**没有 push、没有建 tag、没有触发 release**。
2026-12-15 复核：本任务沙箱**没有推送凭据**（`GIT_CONFIG_GLOBAL` 指向的
`/run/shared/git/config` 不存在，无 `gh` 登录、无 SSH key），`git push` 直接报
`could not read Username for 'https://github.com'`；M6.x 提交是由具备凭据的外部环境推上去的。
单 exe 版 CI 因此能在 runner 上实跑，但修复提交 `d0dedf0` 仍在本地。

**前置条件**

- 用户授权推送单 exe 改动并触发 Actions；确认 runner 的磁盘与超时足够（双打包 + 全仓测试）。
- 确认工作流没有依赖本机路径的隐含假设（本轮已把 README 里的 `target\s9` 示例改为 `target`）。

**验收标准**（历史布局已满足；单 exe 版重跑见第 18 项 / §18）

- 远端 run 全绿，保留 run URL 与日志。
- 远端 workflow 自身双打包字节一致；与本机历史哈希的差异必须可解释，不能一笔带过。
- `verify-package.ps1` 在 runner 上通过；上传构件可下载且 SHA256 与 `.sha256` 一致。
- run 链接回写 walkthrough 与 README，且标明对应的是单 exe 还是双 exe 布局。

> 仍未完成的相邻项：生产代码签名（第 4 项）、干净 VM 验收（第 3 项）、真实断电（第 6 项）、
> 480 分钟浸泡（第 7 项）、单 exe 版 CI 与视觉基线（第 18 项）。

---

## 6. 真实断电 / 强制关机恢复

**现状**

- 已有持久 `.mirror-intent`、`BEGIN IMMEDIATE` 串行临界区与按 SQLite canonical 状态重开对账的
  提交协议；红绿证据覆盖旧镜像/首次镜像后的崩溃、并发 Store 交错、补偿 rename 失败、
  提交后意图重放、旧恢复继承、成功终态保护（walkthrough §5.9）。
- 但这些证据是**进程内**的：`after-mirror` 用 `catch_unwind`、丢弃句柄并重开数据库。
- walkthrough §5.8、§5.9、§7 都写明：真实子进程 `abort`、rename 后父目录持久化（fsync）与
  突然断电验证**未完成**。

**为什么不在当前 Win11 x86_64 本机做**

真实断电需要可控电源或虚拟机硬断电开关、一次性快照与可重复恢复脚本，而本机是正在使用的
开发机（并行会话、NVIDIA 驱动、未提交工作树）。更关键的是：即使真拔电，也只能观察到
「这次的结果」；要证明父目录持久化语义，需要能对照 fsync 行为的环境，不能靠单机偶发结果定论。

**前置条件**

- 一台可脚本化硬断电的 VM（`poweroff -f` 或快照回滚），且能重复回到同一初始状态。
- 固定测试矩阵与每点的期望状态表：构建中（写文档）、镜像 rename 后、事务提交前、
  提交后但响应前、`clear` 执行中。
- 一个独立校验器（不复用被测进程的代码路径）：比对 DB/WAL/SHM 与镜像的字节、长度、mtime，
  并判断「可见状态」是否属于可解释的旧状态或新状态。

**验收标准**

- 每个点位断电 → 重启 → 直接打开库：要么得到完整且可解释的旧/新状态，要么给出显式错误与
  恢复提示；**不得出现「看起来合法的空数据」**（对照 walkthrough §5.7 的教训）。
- 同一批点位重复 3 次，结果一致；异常残留可由 `pinfall-cli clear --yes` 清理。
- 文档给出「期望状态 vs 实际状态」对照表，并注明哪些结论仍受限于文件系统语义未验证。

---

## 7. 480 分钟浸泡

**现状**

- 已两次中断，都没有完成摘要：旧候选 2026-12-12 07:42:18 启动，5006.801 秒、84 个样本时提前退出
  （`completed_480_minutes=false`；历史路径 `dist/package-verification-final/soak-480-final/`，已删除）；
  当前候选 10:54:33 通过任务计划重新启动，在 242.398 秒、5 个样本处以 `0xC000013A` 停止
  （历史路径 `dist/release-candidate-20261212/soak-480/`，已删除）。
- `scripts/verify-soak.ps1` 已具备独立复核能力：要求实际墙钟 ≥ 28800 秒、原始样本 ≥ 480 条、
  末样本覆盖最后一个计划分钟、采样间隔 ≤ 75 秒，且 PID 稳定、主窗响应、`TCP=0`、临时副本=0，
  并逐文件比较 DB/WAL/SHM 的长度、mtime 与 SHA256，输出 `analysis.json`（首末小时均值与趋势）。
- 本轮**只做 60 分钟 smoke**，方法、指标与采样口径见同批新增的
  [soak-test.md](soak-test.md)；60 分钟 smoke 不能外推为 8 小时结论。

**为什么不在当前 Win11 x86_64 本机做**

- 需要独占机器 8 小时：不得并行编译、不得启动其他 Pinfall 实例、不得切换置顶/点击穿透等特效
  （旧记录已因此被标注为「受污染上界」）。当前是并行会话环境，做不到。
- 前两次中断已证明「在本机后台起一个长任务」这条路不可靠：一次以退出码 0 提前结束，
  一次被 `0xC000013A` 终止，触发点都无法仅凭现有日志定论。

**前置条件**

- 独占机器 8 小时的窗口，且确认无其他 `pinfall-app`、无 Cargo/Rust 编译进程。
- 稳定启动方式：Windows 任务计划（已验证可脱离父命令生命周期）+ 独立监控进程，
  并把 app/ZIP/数据库的 SHA256 与数据库路径固定下来。
- 先读完 [soak-test.md](soak-test.md)，确认采样间隔、指标与失败判据；不要临时改采样协议。

**验收标准**

- `scripts/verify-soak.ps1` 对真实证据目录返回 0；任何一项（时长、样本数、间隔、PID、响应、
  `TCP=0`、副本=0、DB/WAL/SHM 字节与 mtime）失败都判不通过。
- 输出 `analysis.json`：首末小时的工作集/私有字节/句柄/线程/CPU 均值与线性趋势，并判断是否
  存在单调增长。
- 通过后把结论写回 `performance.md` 与 walkthrough §0.1；**未跑满就继续写「未验证」**，
  不得用 60 分钟 smoke 或「趋势看起来稳定」代替。

---

## 8. admin2 / 区县覆盖

**现状**

- 地名库数据源只有：GeoNames `cities15000`（`prep.rs` 模块头；34,274 行、35,587 条城市记录）、
  Natural Earth populated places、`admin1CodesASCII.txt`（4,163 条 admin1）。
  **没有 admin2 / 区县**（walkthrough §0.2）。
- 资产 `assets/gazetteer.v1.bin` 当前 3.81 MB；`crates/pinfall-geo/tests/load_budget.rs` 断言
  体积 < 12 MiB，且 5 次加载的最小值 < 150 ms；`performance.md` §2 记录 dev 构建最快 97.5 ms。
- 城市级精度已有实测：真实快照 416 个城市格，404 个在 `cities15000` 命中，坐标最大偏差 8 m
  （walkthrough §5.5）。

**为什么不在当前 Win11 x86_64 本机做**

- 加 admin2 会把地名库体量与匹配候选集同时放大，直接撞上 12 MiB / 150 ms 这两条已写死的预算；
  放宽预算属于显式修订，不能顺手改。
- 没有区县级的验收物：现有真实语料是 939 篇 / 416 城市格，没有区县级 Ground Truth；
  在没有「逐条回到原文核对」的样本之前加进来，只会把未经验证的错锚风险引入主链路。
- 同名区县跨省、跨国的消歧规则需要先设计；本机无法凭空产出可信样本。

**前置条件**

- 产品决策：区县级精度是否在范围内（不在则不立项，保持现状并明确写「无 admin2」）。
- 量化目标：每国覆盖要求、允许的资产体积与加载时间新预算（须显式修订，并写清理由与实测）。
- 数据与许可：GeoNames admin2 数据获取方式与 CC BY 4.0 署名补齐（含 `NOTICE` 与随包许可索引）。
- 语料与消歧：区县级人工核对样本；同名区县的优先规则与距离约束。

**验收标准**

- 资产仍 < 12 MiB、加载仍 < 150 ms（或新预算已显式修订并给出实测依据）。
- 区县级样本的准确率有**具体数字**且每条可回到原文与坐标；同名区县不产生跨省误锚。
- 既有城市级回归不回退：416/404 命中与米级偏差保持（`walkthrough.md` §5.5）。
- 地理覆盖断言与例外清单同步更新；若最终不做，README 与 walkthrough 继续写「没有 admin2」。

---

## 9. 61 个首府例外

**现状**

- 首府检查对象 244 条，命中本国 191 国 / 193 条，**例外 61 国**，分 4 组
  （[geo-coverage.md](geo-coverage.md) §4.2）：
  - 9 国属地不在 Natural Earth 1:50m 国家表（CC、CX、GF、GI、GP、MQ、RE、SJ、YT）；
  - 12 国拿不到首府坐标（AN、AQ、BQ、BV、CS、EH、GG、HM、IO、MO、TK、UM）；
  - 21 国为单格国家、首府落在另一格（AD、AW、CV、FO、IM、KI、LC、MF、MT、MU、MV、PF、PM、PN、
    PW、ST、SX、TC、VI、WF、WS）；
  - 19 国首府在海岸/河口/国界或争议区（BS、CD、CF、CY、DJ、DK、FK、GA、IL、JM、LA、LK、LS、
    PE、PY、QA、TT、VU、ZA）。
- 断言口径已经写死：首府必须落在**自己的格**，不使用渲染层 `NEAREST_LAND_RING = 4` 的容差；
  例外清单只允许收窄，例外国家一旦开始命中，测试会以「例外清单必须收窄」失败。

**为什么不在当前 Win11 x86_64 本机做**

- 0.5° 单格约 55 km。要让利马、开普敦、哥本哈根、金沙萨这类海岸/河口首府「落进本国格」，
  只能提高栅格分辨率或换更高精度数据源，两者都会突破地图资产体积门禁与 PFGRID 档位契约。
- 「0.5° 强行补格」看似能一次消灭 19 项例外，实际是把 55 km 的分辨率误差伪装成精确归属，
  属于产品明确禁止的伪造；本机不具备做出这一产品取舍的授权与跨分辨率验证条件。
- 9 项与 12 项属数据源事实（NE 并入宗主国、无人区、已撤销代码），加数据也补不出来。

**前置条件**

- 产品决策：接受 0.5° 下的 61 项例外（当前做法，断言与例外表继续收窄），
  或新增更高档位并接受资产体积/加载预算重定义。
- 若提高分辨率：新档位的 Natural Earth 源、编码格式与 `--verify` 诊断口径；
  渲染侧像素对齐与体积预算的重新测量方案。
- 若换数据源：许可评估（署名边界）与体积评估。

**验收标准**

- 维持现状时：断言持续输出「191 命中 / 61 例外」，缺口全部可追溯到上述 4 组；
  任何新增例外必须带 ISO2 + 中文理由 + 过期检测，禁止模糊兜底。
- 提高分辨率时：新档位首府命中数提升的**具体数字**、资产体积与加载时间实测、
  `pinfall-mapgen --verify` 诊断更新、渲染对齐不退化。
- 任何情况下不得把「附近有本国陆格」算作命中，也不得删掉例外表换取「全绿」。

---

## 10. 62 个单格微型国家形状压缩

**现状**

- 0.5° 档有 **62 个国家只有 1 格**（1° 档 79 个），来源是 `ensure_minimum_visibility`
  用标注点补出的「最小可见性」格（[geo-coverage.md](geo-coverage.md) §2、§3、§5）。
- 国家覆盖断言因此做到 237/237、例外 0；代价是这些国家在该档没有形状与相对大小，
  `pinfall-mapgen --verify` 把该数字作为诊断输出（walkthrough §0.2）。

**为什么不在当前 Win11 x86_64 本机做**

- 恢复形状同样只有两条路：提高分辨率，或为单格国家做「专用形状插画」。后者会引入与真实
  国界不一致的手绘数据，是数据伪造；前者会突破资产体积与加载预算，并改变渲染对齐前提。
- 这不是代码缺陷，而是「点阵地图 = 1°/0.5° 栅格」这一既有产品定位的直接后果；
  在本机继续压这条线只能用一次性补丁掩盖分辨率事实。

**前置条件**

- 产品决策：接受现状（点阵地图不是国界图，README 已如此声明），或新增更高档位。
- 若新增档位：资产体积、编码格式、`--verify` 断言与渲染性能的重新标定方案。
- 若走「专用形状」：先解决数据来源与许可，并在界面明确标注为示意而非国界。

**验收标准**

- 维持现状时：`--verify` 与覆盖测试输出的单格国家数（0.5° 62、1° 79）与文档一致；
  UI 不暗示这些国家有真实形状。
- 提高档位时：单格国家数下降的**目标值与实测值**、资产体积与加载时间实测、
  渲染帧时间不回退（对照 `performance.md` 预算）。
- 任何情况下不得用手绘/估算多边形替代真实国界数据。

---

## 11. 冷启动 `< 400 ms` 未达成

**现状**

- 原计划目标为「冷启动 < 400 ms」。当前工作树 release 复测中位数：内嵌演示 **526 ms**、
  八日真实库 **730–748 ms**（`performance.md` §0.1，两轮各 5 次）。
- 预算已**显式修订**为 `≤ 1500 ms`，原 `< 400 ms` 作为未达成事实保留，没有被改写成已通过
  （`performance.md` §0/§0.1、README §7、walkthrough §0.2）。
- 差距不在统计逻辑：同一候选 CLI 冷进程 `build` 为 71 ms，`bench` 均值 0.358 ms。
  差距主要在 `eframe`/`wgpu` 创建窗口与适配器、窗口出现前的首屏组装，以及真实库路径上
  Defender 对 38 MB 私有副本的扫描。

**为什么不在当前 Win11 x86_64 本机做**

- 只剩两条路：换渲染后端，或「先出空窗再异步填充」。后者拿「空窗先出现」换指标，
  是产品取舍（首屏一致性），不是本机可以单方面决定的技术修复。
- 单机单环境（i9-14900HX + NVIDIA + 150% 缩放 + 实时防护）无法给出跨机器可复现的结论；
  任何「优化到 400 ms」的说法在本机都只是这一台机器的偶发现象。

**前置条件**

- 产品决策：是否接受「空窗先出 + 骨架/加载态」，或更换渲染后端。
- 跨机器基线：至少 3 台不同 CPU/GPU 组合，且明确是否开启实时防护；统一测量协议
  （预热次数、轮询粒度 10 ms、冷/热缓存、间隔）。

**验收标准**

- 在固定协议下给出 3 台机器的中位数与分布，而不是单次最好值。
- 若采纳异步填充：必须证明空窗阶段**不会**显示合法外观的空数据（对照 walkthrough §5.7 的教训），
  且有明确的加载态与失败态。
- 若维持 `≤ 1500 ms`：README 与 `performance.md` 必须同时存在「`< 400 ms` 未达成」与
  「预算已修订」两句，任何一处不得只留其一。

---

## 12. 浮窗只有基础模式（缺词条 / 趋势 / 下钻）

**现状**

- 浮窗是独立无边框、置顶、可拖动、双击吸附主窗、右上角关闭的迷你点阵窗口
  （`crates/pinfall-app/src/app.rs` 的 `draw_float`，`FLOAT_SIZE = 280×168` 逻辑点，
  150% 缩放下约 420×252 物理像素）。
- 绘制内容只有 `scene::thumbnail_points` 产出的点阵圆点；**没有任何文本、悬停命中或点击交互**。
  也就是说：没有地点词条、没有趋势箭头、没有下钻，也无法在浮窗里选中地点。
- 置顶是真实 OS 标志（`WS_EX_TOPMOST` 已回读，walkthrough §2.3）。

**为什么不在当前 Win11 x86_64 本机做**

这是**功能扩展**，不是缺陷修复：加词条需要新的悬停命中与文案密度决策（280×168 内能放几个字、
中英文各占多宽）；加趋势/下钻需要在迷你尺寸内重新设计信息架构，与主窗检查器存在重复风险。
本轮的边界是把已有能力如实记录并收口，而不是新增产品面。

**前置条件**

- 产品定位决策：浮窗是「纯指示器（低干扰）」还是「可交互迷你视图」。
- 设计与文案：中英文条目、趋势符号、密度与截断规则；必要时决定是否改尺寸或加档位。
- 交互契约：浮窗点击与主窗选中如何联动，是否需要把状态写进 `docs/contracts.md`。

**验收标准**

- 在 280×168 逻辑点内可读的中英词条与趋势；点击/悬停不抢主窗焦点；
  关闭、吸附、置顶行为不回退。
- 空闲 CPU、帧时间不超出既有预算（≤ 1% 单核，对照 `performance.md`）。
- 真机走查记录（含截图）写入 walkthrough；在此之前，文档只能写「基础模式」，
  不得暗示浮窗已有词条/趋势/下钻。

---

## 13. BBC / Guardian / Al Jazeera 当前网络不可达

**现状（M6.2 更新：2026-12-15，19/20 条不变，只有「进 app」这一项完成）**

- 2026-12-12 实测：BBC World、Guardian World、Al Jazeera 在当前环境不可达，
  10 秒内连 HTTP 状态码都拿不到，**没有录制夹具**，也未纳入离线自动测试
  （[sources.md](sources.md) §2、§2.1）。
- M6.1 的原则是**源的重要性第一**：这三个源仍在 `sources.example.json`（`full` 预设）里，
  运行期由 `allow_partial_sources=true` 逐源跳过并记录健康状态；当前环境不可达
  **不作为移除依据**。地址、失败事实与复测方法记录在 [sources.md](sources.md) §2.2。
- **M6.2 已完成**：有界并发（app 4 路 / full 8 路）+ 全局截止落地后，这三个源已随
  20 源清单进入 app 预设——不是永久排除，也不是被网络状况左右。
- 逐源复测命令（`#[ignore]`，需可达网络）：

  ```powershell
  cargo test -p pinfall-ingest --test live_sources -- --ignored --nocapture
  ```

**为什么不在当前 Win11 x86_64 本机做**

当前网络（中国大陆、无代理）到不了这三个域名，这是采集环境的既有事实，不是代码问题。
删掉这三个源会把「换个网络就能用」变成永久缺失；录制夹具也做不到——拿不到 200 响应就没有
可回放内容。

**前置条件**

- 目标网络可达（境外网络，或用户明确授权并配置的代理环境；不得绕过任何限制）。
- 若长期不可达：产品决策（保留并标注 / 移入候选表 / 换成可达的同定位源，且要有许可与
  「独立来源」论证）。

**验收标准**

- 上面那条复测命令逐源打印 PASS/FAIL 与 HTTP 状态；三个源变成 PASS 后，
  结果写回 `sources.md` §2 的可达性列与 §2.1，并为其录制夹具纳入离线测试。
- 若仍 FAIL：文档保持「不可达」并保留行，**不得删行、不得用其它源冒充覆盖**。
- 任何新增源都必须走 `sources.md` §2.2 的候选流程（公开、无登录、无付费墙、许可清晰、
  独立来源），实测后回写表格。

---

## 14. 来源结论（M6.2 修订）

**结论（2026-12-15，M6.5 修订）：桌面 23 源、完整清单 46 源（45 RSS + GDELT）；
有界并发 4 路 / 8 路 + 全局截止已落地。源的存在性优先于当前网络可达性。**
审计口径「8 源最小可信 / 15 源需并发」已写进 [sources.md](sources.md) §2；
M6.2 把 app 从 8 源直接到 20 源，M6.5 再加 3 个非英语源到 23 源，
两次都是因为并发 + 截止把最坏耗时压回预算内。

| 项 | 事实 | 证据 |
|---|---|---|
| 完整清单数量 | 46 个：45 个 RSS（3 中文 + 37 英文/国际 + 3 法/德/西）+ 1 个开放数据源（GDELT GKG） | [sources.md](sources.md) §2 |
| 桌面预设数量 | 23 个 RSS（M6.2 的 20 个 + M6.5 的 Le Monde、tagesschau、El País），5 秒超时、4 路并发、不重试、不含 GDELT；**app ⊂ full 有断言** | 同上，§2；`fixtures/ingest/sources.app.json`；`sources_config.rs` |
| 可达（有实测） | 13 个：人民网、中国新闻网、新华网英文、新华网时政、CGTN、NPR、France 24、UN News、GDELT（2026-12-12）；euobserver、science、nature、africanews（2026-12-15 真实采样） | 同上，§2 健康状态列 |
| 未复测 | 25 个（只有来源审计记录） | 同上，标注「未复测」 |
| 当前环境不可达但保留 | 8 个：BBC、Guardian、Al Jazeera、DW、NYT（直连超时）与 Le Monde、tagesschau、El País（TLS 握手中断），partial 跳过并记录状态 | 同上，§2.1/§2.2 |
| 按重要性降级 | 3 个：The Local Germany、Global News、Japan Today（与网络无关） | 同上，§2.2 |
| 非英语源（M6.5 已启用） | 3 个：Le Monde（fr）、tagesschau（de）、El País（es）——`Lang` 已扩到 Fr/De/Es，`lang_hint` 如实标注，`kw` 段升 0.3.0 | 同上，§2.2、§8 第 17 条 |
| 覆盖口径 | **不是主要来源全覆盖，也不是全球覆盖**：Reuters 公开 RSS 已下线、AP 无公开 RSS | 同上，§2.2、§8 第 6 条 |
| 容量口径 | 20 源 / 4 路全部失败的实测 **25.92 秒**、23 源 / 4 路 **30.67 秒**（TEST-NET 地址，2026-12-15）；43 源 / 8 路同一方法 **31.18 秒**。旧串行数据（8 源 40.18 秒、11 源 55.20 秒）作为历史保留 | 同上，§2「覆盖边界」与 §8 第 11、17 条 |
| 桌面可用源数可见性 | **已做（M6.3）**：顶栏 `N/M 源可用`，数据来自 `<db>.sources.json` 结构化旁车文件；部分失败可悬浮查看逐源原因；demo/旧库/无文件时不显示 | 同上，§8 第 10 条 |

**两条「可达但不纳入」的记录**（均在 `sources.md` §2.2，理由不是可达性）：
CGTN 已在 M6.2 按重要性重排进入 app 20，不再属于此表。

| 候选 | 实测 | 不纳入原因 |
|---|---|---|
| 新浪新闻（world focus15） | PASS，200，15 条 | **门户聚合源**，转载与标题党比例高，独立来源信号弱 |
| 联合早报（realtime/world） | PASS，342 KB | **付费边界不清**，未确认正文全部免费，引入会有付费墙链接风险 |

因此：即使它们今天可达，也不写进默认清单，**不因为「数量好看」加源**——
`HeatCell.independent_sources` 是产品指标，重复或聚合源会直接污染它。

**本轮没有联网证据**：M6.2 只改了配置、并发实现、文档与断言，没有在可达网络上复测新增的
22 个 RSS；沙箱是 Linux、无外网，真实可达性仍以 §7.3 的逐源验收为准。`sources.md` §8
第 7 条已写明「可达性有期限」，新增源的「未复测」标签必须在真机验收后回填。
五个不可达源的复测与长期处置见本文第 13 项。

### 14.1 语言层后续（M6.5 明确不做，只登记）

M6.5 只补 fr / de / es；以下语言**本轮不实施**，也不偷偷加 `Lang` 变体占位：

| 语言 | 为什么本轮不做 | 要做需要什么（推断，未验证） |
|---|---|---|
| ja 日语 | `jieba-rs` 只切中文，日语需要独立分词器与词典 | 新依赖 + 日语停用词表 + 假名/汉字混排的脚本判定 |
| ru 俄语 | 西里尔字母不被 `script_counts` 计入（只数汉字与 ASCII 拉丁），俄语会落到 `Unknown` 并双跑中英分词，产出噪声 | 脚本表扩到西里尔 + `rust-stemmers` 的 `Russian` + 俄语停用词表 + 来源 `lang_hint` |
| ar 阿拉伯语 | `rust-stemmers` 有 `Arabic`，但 RTL、连写与元音省略让词频口径与展示词形都需要单独定义 | 阿拉伯语停用词表、变音符号归一化与展示词形排序规则 |
| pt 葡萄牙语 | 与西语同属拉丁脚本，whatlang 容易把葡语判成 `Spa`，误判会直接污染 `KeywordSummary.lang` | 先评测「同脚本多语种」的误判率与判定策略，再决定是否加变体 |

共同前提：每条都要先有**真实语料的关键词质量评估**（当前三语也只有离线单测），
并按契约流程升 `kw` 段；不要在没有语料与停用词表时先加枚举值。

---

## 15. 壁纸 / 屏保层：评估完成，按决策不实现

> 这是**决策记录**，不是待办：本条目的结论是「不做」，任何重启都需要重新走一次评估。

**决策（2026-12-12）**

- 壁纸 / 背景层与屏保 / 锁屏两项**均不实现**，也不保留占位入口。
- 2026-12-12 的产品面收敛已删除能力探测代码：`crates/pinfall-platform/src/capability.rs` 的
  `wallpaper` / `screensaver` / `transparency` 字段与探测实现、`tray.rs` 的「桌面能力」子菜单
  与灰色禁用项、以及对应的 i18n 键。
- 原评估文档 `docs/wallpaper-evaluation.md` 已在同批删除，结论收敛到本节。

**当时评估的关键结论**

- 路径 A（真壁纸：向 `WorkerW`/`Progman` 注入子窗口）当时的结论是「只在确认真需要真壁纸时
  再评估」，不作为第一版；已知风险是多显示器与 DPI 组合、宿主重启与崩溃后的孤儿窗口。
- 路径 B（透明置顶全屏窗口替代）当时被列为第一版候选路径，但它依赖窗口透明与全屏覆盖，
  与本轮「低干扰、可解释、少 `unsafe`」的收口方向冲突；透明本身已在 2026-12-12 从平台层删除，
  这条路径因此失去前提，不再是待办。
- 两项能力都未实现，继续以「平台支持，未实现」的菜单项占位，等于让产品暴露自己的未完成项，
  与「常驻桌面、低干扰背景感知」的定位也不一致，因此连占位入口一并删除。

**重启前置条件**

1. 产品决策：壁纸/屏保是否属于 Pinfall 的产品面（当前结论是不属于）。
2. 技术前提：优先在窗口创建期声明外观，而不是运行期改分层属性；新增的 Win32 调用必须逐处
   封装并附 SAFETY 注释与失败提示。
3. 验收标准：多显示器与混合 DPI、宿主（Explorer）重启、应用崩溃后的残留清理、退出时的桌面恢复，
   每项都要有可复现证据；没有证据不得写「已支持」。

---

## 16. 与其它文档的关系

| 文档 | 关系 |
|---|---|
| [walkthrough.md](walkthrough.md) §0、§7 | 当前验收矩阵与未验证项清单；本文是其可执行版本 |
| [performance.md](performance.md) §0.1、§6 | 冷启动预算修订与未测项；对应本文第 11 项 |
| [sources.md](sources.md) §2、§2.2、§7.3 | 来源可达性与候选表；对应本文第 13 项与第 19 项 |
| [geo-coverage.md](geo-coverage.md) §3–§5 | 首府例外与单格国家统计；对应本文第 8、9、10 项 |
| [soak-test.md](soak-test.md) | 浸泡方法与指标；对应本文第 7 项 |
| [../ARCHITECTURE.md](../ARCHITECTURE.md)、[../SECURITY.md](../SECURITY.md) | 架构不变量与安全/隐私边界；对应本文第 4、17 项 |

---

## 17. 默认实时模式跨网络启动

**现状**

- 默认无参数启动已改为实时模式：GUI 显示加载层，用 `--internal-cli` 重新执行自身
  （`current_exe()`，不再依赖同目录第二个 exe），用
  `--sources-preset app` 采集当前日窗口，再打开 `%LOCALAPPDATA%\Pinfall\pinfall-live.sqlite`。
- `sources.app.json` 只含 8 个 RSS（人民网、中国新闻网、新华网英文、NPR、UN News、
  France 24、韩联社英文、SBS Australia），5 秒超时、不重试、不含 GDELT；
  单个来源失败会记录警告并继续，全部失败才报错。
- 本机 2026-12-12 单次实测可完成，但默认启动耗时受网络影响，尚未形成跨地区、跨运营商的
  固定数字；`performance.md` 的 544 ms 只适用于 `--demo`。

**为什么不在当前 Win11 x86_64 本机做**

本机只有一条网络路径，无法证明其他地区、运营商、代理或防火墙下 8 个 RSS 的可达性与耗时；
也无法证明某个来源失败时，用户看到的是“上次真实数据 + 明确提示”而不是空图。

**前置条件**

1. 至少两条独立网络路径（不同运营商/地区），或一台干净 VM + 可切换网络。
2. 明确可接受的默认启动时间与来源成功率；若不接受，再决定是否减少默认来源或增加超时。
3. 准备一个已有成功库的场景，用于验证单源失败时的 stale 提示。

**验收标准**

- 在每条网络路径上记录：默认启动到地图出现的耗时、成功来源数、失败来源 id、最终库快照数。
- 单源失败、全部失败、上次库可用三种场景都有截图或日志，且不出现演示数据。
- 把结果回写 README §2/§7、quick-start 与 performance，未测网络继续标“未验证”。

---

## 18. 单 exe 版 Windows CI 与真机视觉基线

**现状**

- 发布形态已收敛为单个 `pinfall-app.exe`（M5.1）：`pinfall-app` 以库依赖引入 `pinfall-cli`，
  `main` 在 GUI 初始化前用 `pinfall_cli::wants_cli` 分派，采集子进程用
  `current_exe()` + `--internal-cli` 重新执行自身；`scripts/package-windows.ps1`、
  `scripts/verify-package.ps1` 与 `release.yml` 已同步改为单 exe，CI 在解包复验中断言
  「包内可执行文件数量 == 1」。
- M4.1–M4.3 又给桌面壳加了单实例、托盘健康、减少动画、打开本地库、刷新状态机、真实新鲜度
  与设置 v2。这些只有 Linux 单元测试（app lib 88 个用例），**从未在 Windows 上启动过**。
- **2026-12-15：单 exe 版 CI 已实跑，但卡在 clippy**。`cargo fmt --all -- --check`、
  `cargo test --workspace --locked -- --skip frame_time_budget_for_360x180_and_200_hotspots`
  与 headless 帧时间步骤都**通过**；`Run Clippy` 每次失败，因此 mapgen 校验、双打包逐字节
  比较、独立 SHA256 复验、单 exe 数量断言、`verify-package.ps1` 与构件上传全部 `skipped`。
  证据：run <https://github.com/31i45/pinfall/actions/runs/49487618360>（`fb7f539`）失败；
  M6.4 的 run 49484285370（`da78ee2`）与更早的 M6.2 / M5.1 run 同样是这一个失败点。
- **根因与修复（本地）**：`crates/pinfall-platform/src/console.rs` 与 `motion.rs` 的测试模块
  只有 `cfg(not(target_os = "windows"))` 用例，Windows 目标下 `use super::*;` 是未使用导入，
  被 `-D warnings` 放大成错误；Linux 上整个模块被 cfg 掉，本地 clippy 永远看不到。
  用 `cargo clippy -p pinfall-platform --all-targets --target x86_64-pc-windows-msvc -- -D warnings`
  复现后改为在用例内直接 `super::fn()`，该 crate 的 Windows 目标 clippy 现已通过。提交 `d0dedf0`。
- **覆盖边界**：Windows 目标交叉 lint 只能覆盖 `pinfall-platform`（以及未被 C 依赖阻断的 crate）；
  `pinfall-store` / `pinfall-pipeline` / `pinfall-app` 等因 `zstd-sys`、`libsqlite3-sys`、
  `aws-lc-sys` 需要 MSVC C 工具链，Linux 沙箱无法 `cargo clippy --target`（`apt` 也无网络装
  mingw）。`pinfall-app` 的 5 处 `cfg(windows)` 代码因此仍是**未交叉验证**部分，
  只能等下一轮 Windows CI 定论。沙箱也没有 `pwsh`（`which pwsh` 为空、无 PowerShell 包），
  `scripts/*.ps1` 只做过人工阅读，**未做 PowerShell parser 语法解析检查**。
- 视觉基线（字号、对比度、浮窗微调）本轮按要求没有动；`docs/images/` 里的截图全部来自
  2026-12-12 的双 exe 旧候选，不能当作当前视觉基线。
- 本沙箱是 Linux、无 GPU、无 Windows runner，不能执行这些验证，也没有 push/tag 授权。

**为什么不在当前本机做**

Windows 打包依赖 MSVC 链接器、`+crt-static` 与 PowerShell 7；真机视觉需要真实 DPI、
托盘溢出面板、原生对话框与 wgpu 后端。Linux 沙箱只能证明代码可编译、单元测试可通过，
不能替这些结论。

**前置条件**

1. 在具备推送凭据的环境推送 `d0dedf0`（修 clippy 的提交）并触发 `ci.yml`（单 exe 版）；
   本任务沙箱无凭据，不能自行触发。
2. 一台 Windows x86_64 真机（150% 缩放）用于视觉基线与交互走查，或一套可交互的 Windows VM。
3. 明确视觉基线口径：截图尺寸、DPI、主题、中英文各一张，以及允许的像素差异范围。
4. 首次真正跑到 `verify-package.ps1` 时，确认离线 demo 的 `ExpectedBuildDigest`：
   M6.5 把 `kw` 升到 0.3.0 后已改为 `2783f6721fb7f1f6c50e4da201a584586b814090e7fcff2f3956edb09550bb2e`
   （2026-12-15 在 Linux 上连续两次离线 build 一致：window=2026-12-10、docs=6、cells=3、
   keywords=5），但该值**尚未在 Windows 打包产物上复验**；若 runner 报不一致，
   以 runner 输出为准回填脚本，并检查是否有平台相关的 JSON 差异。
   **复现验证（2026-12-15）**：用 `git worktree` 检出最后写入旧值的提交 `7b49062`（M5.2，
   `KEYWORD_VERSION=0.2.0`，`Cargo.lock` 与当前逐字节相同），在 Linux 上
   `cargo build -p pinfall-cli --offline --locked`（debug）后用同一份内嵌离线夹具连跑两次，
   两次都得到 `73f9bc2acb804ddad49a4ec54558706bced4ff60fde06f376125b41e50865e45`，
   与脚本原值逐字符一致 → digest 是「代码 + 离线夹具」的确定性函数，本轮重算方法可靠。
   **但这个实验不能证明 Windows/Linux 数值一致**：旧值本身没有 Windows 出处——单 exe 打包
   从未在 CI 执行、Linux 沙箱无 `pwsh`，`verify-package.ps1` 在任何环境都没有真正跑过，
   旧值最可能是 M5.2 在 Linux 上直接跑 CLI 得到的。跨平台一致目前只有结构论证：
   canonical JSON 只含 `algo_version`/`schema`/`window`/`generated_at`/`cells`/`keywords`/
   `provenance`，`generated_at` 取窗口结束而非墙钟，不含路径、主机或平台字段；
   `to_canonical_json` 固定键序、`round4` 后交给 serde_json 做最短往返格式化，
   SHA-256 的输入因此与平台无关。真正的 Windows 复验仍只能等第一次打包执行。
5. **workspace 包版本已升到 0.2.0（2026-12-15 已修）**：`release.yml` 的 tag 校验要求
   tag 等于 `v[workspace.package].version`；此前 `Cargo.toml` 是 `0.1.0`、已发布 tag 是
   `v0.1.2`，任何新 `v*` tag 都会在 publish 前失败。用户已定版本 **0.2.0**，
   `Cargo.toml` 与 `Cargo.lock`（13 个 workspace 成员）已同步，下个 tag 应为 `v0.2.0`。
   注意包版本与 `AlgoVersion` 四段串无关，算法版本仍是
   `heat-0.4.0+geo-0.3.0+kw-0.3.0+src-0.1.0`，本次未动。

**验收标准**

- Windows CI 全绿：fmt/test/clippy/mapgen/双打包/哈希/`verify-package.ps1` 全部通过，
  且解包断言包内 `*.exe` 数量恰好为 1。
- 真机：单 exe 双击启动出图；`pinfall-app.exe --internal-cli build` 在终端能看到输出与退出码；
  托盘菜单、关闭≠退出提示、单实例激活、减少动画、打开本地库对话框逐项可用。
- 采集刷新走完至少一个完整周期（启动 → 60 分钟或手动刷新 → 失败退避 → 恢复），
  失败时保留旧图并显示原因。
- 视觉基线截图与口径写入 `docs/images/` 与 walkthrough §0，性能数字（若测）写回
  `performance.md` 并注明绑定哪个包 SHA256。

---

## 19. 源可用数（sources 可用计数）

**已完成（2026-12-15，M6.3）**。原「未做」的理由与现在的做法一并记录，避免以后又回到解析日志：

- 指标口径已定：**最近一次成功写入快照的那次采集**里，成功抓取到数据的来源数 / 本轮来源总数。
  它**不是**持久承诺（下一轮可能失败），也**不是** `HeatCell.independent_sources`
  （快照内每格的独立来源数），两者语义不同，不能互相冒充。
- 数据通路（不解析人类日志、不解析子进程 stdout）：`build --live` 成功后，CLI 把
  `BuildOutput::source_statuses` 写成 `<db>.sources.json`
  （`crates/pinfall-cli/src/source_report.rs`，`schema=1`，含 `stored_at_unix`、计数与逐源
  `id/state/detail`，原子写）。桌面壳用同一模块读取（`crates/pinfall-app/src/source_status.rs`）。
- 展示：顶栏 `N/M 源可用`；全部成功时与新鲜度徽标同一弱化层级；部分失败时加 `⚠` 并用
  热度高色，悬浮列出失败/超时/未启动的源名与原因。
- 不伪造的分支：`--demo`、没有本地库、旁车文件缺失或损坏、`stored_at_unix` 与库里当前
  快照写入时刻不一致 → **不显示数字**（既不写「全部可用」，也不写 `0/M`）。
- 回归：`source_report`（路径/原子写/损坏回落/计数与顺序）、`source_status`
  （demo、无快照、全部成功、部分失败、双语文案）、`top_bar_renders_inside_narrow_width`
  在 760–1440 px 与三种健康度下断言不溢出。
- 仍未验证：Windows 真机视觉基线（本沙箱只有 Linux 离屏布局），以及真实慢网络下
  45 秒截止 → 落库是否稳定落在 60 秒父预算内；这两项留在第 17、18 项。

---

## 20. GUI 自动化（窗口 / 托盘 / 对话框）

**现状**

- 2026-12-11/12 的真机走查靠前台 GUI 代理、`SetCursorPos`/`mouse_event`、`keybd_event`
  与 Win32 状态回读，证据是截图与 `result.json`；**没有可重复执行的自动化套件**。
- 现有自动测试只覆盖纯逻辑（布局宽度、设置迁移、刷新状态机、新鲜度、单实例决策函数等），
  窗口创建、托盘菜单、原生对话框仍需人工。
- CI 只跑 `cargo test`/clippy/fmt/mapgen 与打包，不启动 GUI。

**为什么不在当前本机做**

需要 Windows 交互式桌面会话、稳定的窗口等待策略与截图对比设施；共享 runner 上 GUI 用例
容易受会话锁屏、DPI、托盘溢出与显卡驱动影响，误报会把门禁变成噪声。Linux 沙箱无显示服务器。

**前置条件**

- 一套 Windows GUI 自动化设施（UIA/WinAppDriver 或自建 Win32 探针），固定在真机或专用 VM。
- 明确的等待与重试协议（窗口句柄、进程退出的超时），以及失败时保留截图/日志的约定。
- 与 `ci.yml` 的隔离：GUI 用例作为独立 job 或 nightly，不阻塞纯逻辑门禁。

**验收标准**

- 至少覆盖：启动出图、`--demo`、`--db` 坏输入错误对话框、关闭≠退出提示、单实例第二实例激活、
  托盘菜单四项、设置损坏恢复、刷新取消。
- 每条用例有确定性通过/失败与产物（截图、退出码、日志），失败能区分产品缺陷与环境问题。
- 结果回写 walkthrough §0；在此之前 GUI 走查继续标「人工、一次性证据」。
