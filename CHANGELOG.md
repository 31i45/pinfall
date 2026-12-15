# Changelog

本文件按里程碑归纳已经落地的变更。当前包版本是 **0.2.0**（`[workspace.package].version`，
**尚未打 tag 发版**）：`Unreleased` 表示「已进入仓库、尚未发布」。历史 tag `v0.1.0`/`v0.1.1`/
`v0.1.2` 的发布物是双 exe 旧布局，与当前单 exe 形态不可混用。
包版本与 `AlgoVersion` 四段串是两件事：算法版本仍是
`heat-0.4.0+geo-0.3.0+kw-0.3.0+src-0.1.0`，不随包版本变化。

## 0.2.0（Unreleased）

### M1 · 契约收紧

- 收紧 `HeatField` 与快照校验：schema、canonical JSON、内容摘要与配置指纹逐层校验，
  版本或配置不符时显式报错，不把过期数据送进 UI。
- 统一 workspace 依赖与类型边界，`pinfall-types` 作为唯一契约层。

### M2 · 数据可信度

- 引入发布者身份、时间质量与保守 URL 规范化（M2.1）。
- `HeatField` 升级到 schema v3，加入证据结构与四段算法版本；store 列断言、
  导出与 CLI 同步适配，重生成金样与离线 cassette（M2.2）。
- 地理锚定加入置信度分级、国家码过滤与中文边界处理，并重生成金样（M2.3）。
- 外部 JSON 浮点在 `f64` 中拒绝超过四位小数后再窄化；`HashMap` 迭代序不参与输出。

### M3 · 渲染内核

- `pinfall-render` 新增纯场景帧、相机控制、抽样与同源拾取（M3.1）。
- PNG 导出复用 render 的 `Theme`/`SceneFrame`，`render` 拆出 `gpu` feature，
  CPU 侧模块可无 GPU 复用（M3.2）。
- 桌面壳切到 `render_to_texture` 单一渲染路径（M3.3）。

### M4 · 常驻感知与桌面收敛

- 桌面端收敛为单一观看窗口，删除回放/对比/历史/导出 UI；这些能力只保留在 CLI（M4.1）。
- 真实新鲜度三态（新鲜/陈旧/过期）基于 `snapshots.stored_at`，不再用 `generated_at` 冒充采集时间；
  新增 `RefreshScheduler`（60 分钟刷新、5/15/30 分钟退避、45 秒预算、可取消），
  刷新失败保留上一张地图；设置升级到 v2（语言/窗口/相机/浮窗/特效/动效/首跑），
  带 v1 迁移、600 ms 防抖写盘与退出前 flush；托盘始终提供退出，关闭≠退出首次提示（M4.2）。
- 新增 Windows 命名互斥量单实例（第二实例激活主窗后退出）、托盘健康检查与「重新显示托盘图标」、
  系统动画偏好读取与「减少动画」策略、原生打开本地库对话框（M4.3）。

### M5 · 单 exe 与发布收口

- 发布包收敛为单个 `pinfall-app.exe`：`main` 在 GUI 初始化前分派 CLI 参数，
  采集子进程用 `current_exe()` + `--internal-cli` 重新执行自身；
  Windows CLI 模式 `AttachConsole` 附着父终端；打包/验证脚本与 release 资产同步改为单 exe（M5.1）。
- 文档统一：README、walkthrough 验收矩阵、backlog、performance 按当前状态重写，
  旧桌面回放/对比/导出证据标记为历史；新增 `ARCHITECTURE.md`、`SECURITY.md`、
  `docs/README.md` 与本文（M5.2）。
- CI 收口：`ci.yml` 增加 `concurrency`、`timeout-minutes`、显式 toolchain `1.99.1` 与
  「包内可执行文件数量 == 1」断言；`release.yml` 在 publish 前检查 tag 与 workspace 版本一致，
  下载资产后重新执行 `verify-package.ps1`（M5.2）。

### M6 · 来源工程与非英语语言层

- 采集从串行改为**有界并发 + 全局截止 + 每源状态**（M6.2）：`app` 预设 20 源 / 5 秒 / 4 路 /
  45 秒截止，`full` 43 源 / 10 秒 / 8 路；Linux 上用 TEST-NET 不可路由地址实测
  20 源 25.92 秒、43 源 31.18 秒（不是真实网络）。
- 父进程预算与采集层截止错开（M6.3）：`refresh::BUDGET` 45 → **60 秒**，采集层 45 秒截止后
  留出 partial 构建与落库窗口；`build --live` 额外写 `<db>.sources.json` 结构化源状态，
  桌面顶栏据此显示「N/M 源可用」，没有记录时显式显示未知，不伪造成全绿。
- 源工程修正（M6.4）：`euobserver.world` 换 canonical `https://euobserver.com/feed/`；
  支持 RSS 1.0/RDF 根元素（`science`、`nature`）；解析只看内容、不看 `Content-Type`
  （`africanews`）；`science` 的 `<dc:date>` 内部 ASCII 空白导致 `published_at` 降级为
  `BatchOnly` 已修（只归一该元素内部空白）；`xinhua.zh` 实测 300 条，决定保留
  `max_items_per_source=200` 并把「这是配置上限」写进文档，不静默丢条目。
- 非英语语言层（M6.5）：`Lang` 增 `Fr/De/Es`；关键词层把拉丁分词器参数化为
  「语种 + Snowball 词干 + 停用词表」，新增 `assets/stopwords/{fr,de,es}.txt`；
  `lang_hint` 参与拉丁文本的语种判定（汉字优先，不猜语种）。启用 Le Monde / tagesschau /
  El País，`full` 43 → **46** 源、`app` 20 → **23** 源（同法实测 30.67 秒）；
  `KEYWORD_VERSION` 0.2.0 → **0.3.0**，重建 heat 金样与离线 cassette；ja/ru/ar/pt 只登记为
  后续项，本轮未实施。
- CI 修复：`pinfall-platform` 两处 Windows 专属测试模块的未使用导入（Windows 目标
  `clippy -D warnings` 的失败点）已修。**该提交尚未推送，CI 仍未转绿，打包链从未执行。**

## 尚未完成（不写入版本承诺）

- 0.2.0 **尚未打 tag、未发版**：`release.yml` 的 tag 校验现在与包版本对齐，下个 tag 应为
  `v0.2.0`；Release 流程本身仍从未在单 exe 布局上跑通。
- 单 exe 版的 Windows CI **已实跑但未全绿**：fmt 与 workspace 测试通过，`Run Clippy` 长期失败，
  打包/mapgen/哈希/`verify-package.ps1` 因此从未执行；2026-12-15 已定位并本地修掉
  `pinfall-platform` 两处 Windows 专属测试模块的未使用导入（提交未推送，见 backlog §18）。
  真机视觉基线、GUI 自动化、代码签名、干净 VM、真实断电、480 分钟浸泡仍未完成。
- M6.5 的非英语能力只做到「机械层可测」：法/德/西三语的分词、词干与停用词有单测，
  但**没有真实法语/德语/西语新闻语料的关键词质量评估**；Le Monde / tagesschau / El País
  的真实响应在本沙箱取不到（TLS 握手中断），三源回放夹具是手工构造的最小 RSS；
  非英语文档的地理锚定表现未评估。
- 详见 [docs/backlog.md](docs/backlog.md)。
