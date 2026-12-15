# Changelog

本文件按里程碑归纳已经落地的变更。当前没有任何正式版本号：
`Unreleased` 表示「已进入仓库、尚未发版」。历史 tag `v0.1.2` 的发布物是双 exe 旧布局，
与当前单 exe 形态不可混用。

## Unreleased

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

## 尚未完成（不写入版本承诺）

- 单 exe 版的 Windows CI **已实跑但未全绿**：fmt 与 workspace 测试通过，`Run Clippy` 长期失败，
  打包/mapgen/哈希/`verify-package.ps1` 因此从未执行；2026-12-15 已定位并本地修掉
  `pinfall-platform` 两处 Windows 专属测试模块的未使用导入（提交未推送，见 backlog §18）。
  真机视觉基线、GUI 自动化、代码签名、干净 VM、真实断电、480 分钟浸泡仍未完成。
- 详见 [docs/backlog.md](docs/backlog.md)。
