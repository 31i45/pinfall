# 安全策略

Pinfall 是一个纯本地的桌面应用：没有账号、没有遥测、没有上传，也没有任何大模型调用。
本文说明漏洞报告渠道、本地数据边界与网络边界。

## 报告漏洞

- 请使用 GitHub Security Advisories 私下报告：
  <https://github.com/31i45/pinfall/security/advisories/new>
- 不要为安全漏洞开公开 issue，也不要在报告里附带他人的真实数据。
- 报告请包含：受影响版本（commit 或 release tag）、复现步骤、期望与实际行为、
  以及是否涉及本地数据外泄或任意文件读写。
- 维护者会先确认问题、给出缓解建议，再协调修复与披露时间；当前没有赏金计划。

## 支持范围

- 只有**最新发布的预览版**（pre-release）与 `main` 上最新代码会被评估。
- 发布物目前**没有 Authenticode 代码签名**；`SHA256SUMS.txt` 只能发现内容变化，
  不能证明发布者身份，也不能替代签名与 SmartScreen 信誉。
- 仅 Windows x86_64 有真机验证；其他平台未验证，不承诺安全边界。

## 本地数据边界

- 数据库、快照镜像与日志默认位于 `%LOCALAPPDATA%\Pinfall\`；显式 `--db` 时位于指定路径。
- 桌面语言设置位于 `%APPDATA%\Pinfall\settings.json`，采用同目录临时文件 + 同步 + rename 写入；
  文件损坏时恢复默认值并显示警告，不静默改写原文件。
- 桌面端读取本地库使用只读私有副本（含 WAL），不迁移、不重建、不修改源库；
  正常读取结束即删除副本，强制退出遗留的副本可由 `clear --yes` 清理。
- `clear --yes` 只删除目标库的数据库、sidecar、只读副本、独立镜像目录与两份日志，
  不删除导出文件、设置或无关文件；保留规则见 [docs/privacy.txt](docs/privacy.txt)。
- 日志达到 1 MiB 后在下次启动轮替，只保留 `.1` 一份；不会无限增长。

## 网络边界

- 默认无参数启动会运行一次实时采集：只访问配置中的 HTTPS RSS/Atom 来源，
  使用配置的 User-Agent，5 秒超时、不重试（app 预设 8 个 RSS）。
- GDELT 2.0 GKG 只在显式 `--live --sources-preset full` 或 `--sources` 时访问；
  按日窗口会下载当天全部批次，耗时明显更长。
- `--demo` 与显式 `--db`/`.json` 查看不主动联网。
- 采集只取标题/摘要/链接/时间等元数据，不抓正文；来源站点与网络提供方仍能看到通常的
  请求元数据（IP、UA、时间）。
- 来源清单、限速与许可边界见 [docs/sources.md](docs/sources.md)。

## 代码边界

- 全仓 `unsafe` 只允许出现在 `crates/pinfall-platform/src/` 的五个文件：
  `window.rs`（启动失败对话框、显示器工作区探测）、`dialog.rs`（保存/打开对话框 COM 封装）、
  `instance.rs`（单实例互斥量与主窗激活）、`motion.rs`（系统动画偏好）、
  `console.rs`（CLI 模式附着父终端）。每处都带 SAFETY 注释。
- 渲染、统计与导出层不接受任意网络输入；外部 JSON 在窄化为 `f32` 前先在 `f64` 中
  拒绝超过四位的小数，并校验 schema、算法版本与配置指纹。

## 不在范围内

- 第三方站点（RSS 提供方、GDELT、GeoNames、Natural Earth）自身的安全问题。
- 未签名二进制被杀毒软件误报、SmartScreen 提示未知发布者。
- 需要物理接触或已取得本机管理员权限的攻击场景。
