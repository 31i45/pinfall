# 文档索引与证据等级

本目录混有不同性质的文档。阅读或引用前先确认它属于哪一级——**冻结契约不能随手改，
一次性证据不能当长期承诺，历史证据不能当当前版本结论**。

## 1. 索引

| 文档 | 性质 | 能回答什么 |
|---|---|---|
| [contracts.md](contracts.md) | 冻结契约 | HeatField schema、排序/浮点/ID 规则、PFGRID v1、trait 语义 |
| [walkthrough.md](walkthrough.md) | 当前矩阵 + 历史走查 | §0 是按当前代码重写的验收矩阵；§1–§8 是 2026-12-11/12 的 Windows 真机记录（历史） |
| [backlog.md](backlog.md) | 待办 / 决策记录 | 本机不能完成或不适合完成的事项，含前置条件与验收标准 |
| [performance.md](performance.md) | 历史性能基线 | 2026-12-11/12 双 exe 旧候选的数字；当前包待复测 |
| [cli.md](cli.md) | 使用说明 | 单 exe 的 CLI 形态、子命令、窗口表达式、退出码 |
| [sources.md](sources.md) | 来源与合规 | 内置来源、可达性实测、候选流程、GDELT 取舍 |
| [map-asset.md](map-asset.md) | 资产说明 | PFGRID 资产生成、校验与已知分辨率事实 |
| [geo-coverage.md](geo-coverage.md) | 覆盖实测 | 地理覆盖断言口径、首府例外与单格国家统计 |
| [design-tokens.md](design-tokens.md) | 视觉说明 | 主题令牌与配色来源 |
| [privacy.txt](privacy.txt) | 随包用户文档 | 网络边界、落盘清单、保留规则与删除命令 |
| [portable-quick-start.txt](portable-quick-start.txt) | 随包用户文档 | 无源码便携包的快速开始（包内名为 `QUICK_START.txt`） |
| [soak-test.md](soak-test.md) | 方法与口径 | 长时驻留浸泡的采样协议与独立复核 |
| [naming.md](naming.md) | 发布前核查 | 名称占用与商标检索状态 |
| [../ARCHITECTURE.md](../ARCHITECTURE.md) | 架构导览 | 一页 crate 图、数据流与关键不变量 |
| [../SECURITY.md](../SECURITY.md) | 安全策略 | 漏洞报告渠道、本地数据与网络边界 |
| [../CHANGELOG.md](../CHANGELOG.md) | 变更记录 | 按里程碑归纳的 Unreleased 变更 |

## 2. 证据等级

### A. 冻结契约（改动必须显式走契约变更）

[contracts.md](contracts.md) 定义的 schema、排序、浮点量化、ID 与 trait 语义。
任何会改变字节输出的修改都必须同时更新契约与金样，不能只改实现。
`assets/` 下的二进制资产（地图网格、地名库、停用词、i18n、主题与热度配置）是预处理产物，
只读、不手工编辑、不重新生成。

### B. 当前验收矩阵与可复现命令（随代码演进）

[walkthrough.md](walkthrough.md) §0 的表格、[cli.md](cli.md) 的命令语义、
以及 `cargo test`/`clippy`/`fmt`/`mapgen --verify` 这些每次提交都应成立的门禁。
引用时必须写清测试环境（Linux 沙箱 / Windows 真机 / CI runner），不能混用。

### C. 一次性实测证据（带日期与对象，不能外推）

- [walkthrough.md](walkthrough.md) §2–§8 的 Windows 真机走查、§0.4/§0.5 的截图与日志。
- [geo-coverage.md](geo-coverage.md) 的首府命中与单格国家统计。
- [sources.md](sources.md) §2 的来源可达性单次实测。
- [performance.md](performance.md) 的冷启动、CPU、内存、帧时间与体积。

这些证据的价值是「在某台机器、某个包、某一天成立」。包 SHA256 变了、算法版本变了、
网络变了，就必须重测；不能用旧数字支持新结论。

### D. 历史证据（绑定旧候选或旧布局，只能作演进记录）

- 2026-12-12 双 exe 候选的 ZIP/EXE 哈希、PE 子系统、解包走查与浸泡记录。
- 已删除界面的走查（桌面回放、地图对比面板、导出面板、三档窗口尺寸、窗口透明、
  「桌面能力」灰色项）以及对应断言。
- `docs/images/` 中早于当前版本的截图。

历史证据在文中必须带「历史」标注，不能与当前包结论并列陈述。

### E. 待办与决策记录

[backlog.md](backlog.md) 中每条待办都不是承诺；第 15 节是「按决策不做」的记录，
重启需要重新评估。第 14 节是来源结论，不是待办。

### F. 随包用户文档

[privacy.txt](privacy.txt) 与 [portable-quick-start.txt](portable-quick-start.txt) 由打包脚本
复制为 `PRIVACY.txt` / `QUICK_START.txt` 并校验内容；修改时两者必须一致。

## 3. 写作规则

- 每条结论尽量带文件路径、函数名、测试名或命令；无法确认的写「未验证」，不写推断当事实。
- 没有实测就不写数字；历史数字必须写明绑定哪个候选与日期。
- Windows 与 Linux 结论分开陈述：Linux 沙箱能跑测试不等于桌面行为可用。
- 不把「代码存在」写成「已验收」；不把「计划做」写成「已完成」。
