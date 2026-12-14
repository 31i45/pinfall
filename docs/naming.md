# Pinfall 命名落地核查（S9）

> 核查日期：2026-12-11。核查范围：包注册表、代码托管、域名解析、商标快速检索。
> 结论只代表当日可见状态；正式发布前必须按第 5、6 节重新核查。2026-12-12 复查见第 7 节。

## 1. 结论

- **保留 `Pinfall` 作为暂用主名可用**：crates.io 无同名 crate，GitHub 无同名知名项目，
  未发现同名的新闻/地图类软件。
- 需要接受两个既有短板：
  1. 同名项目集中在**保龄球/体育游戏**语境（`Pinfall-Bowling`、Godot 版 pinfall 等），
     搜索时容易被这类项目挤占；
  2. 一级域名 `.com` / `.app` / `.net` 均已被占用，无法用裸名直接拿到最短域名。
- 因此对外发布时采用 **`pinfall-desk`** 作为技术标识（crate 名、仓库名、安装包名），
  `Pinfall` 继续承担画面与气质，定位交给副标题「全球新闻热度关键词地图 / News Keyword Heatmap」。

## 2. 包注册表

| 平台 | 查询 | 结果 |
|---|---|---|
| crates.io | `GET /api/v1/crates?q=pinfall` | `total = 0`，无同名 crate |
| npm | 未检索 | 本项目不发布 JS 包，暂不占用；若要占位需另行核查 |

## 3. 代码托管

`GET https://api.github.com/search/repositories?q=pinfall` 返回 `total_count = 27`，
排名靠前的仓库均为个人小项目、星数为 0，且主题与本项目无关：

| 仓库 | 主题 |
|---|---|
| `drewhust/Pinfall-Bowling` | 保龄球 |
| `brandontate/pinfall` | 无描述 |
| `aelsik/pinfall` | Godot 网页构建 |

没有出现与「新闻 / 地图 / 数据可视化 / 桌面应用」同名的项目，重名风险可接受；
但 GitHub 上已有 `pinfall` 仓库名被占，**本项目仓库应使用 `pinfall-desk`**。

## 4. 域名

DNS 解析结果（`Resolve-DnsName`，2026-12-11）：

| 域名 | 状态 |
|---|---|
| `pinfall.com` | 已解析（34.111.179.208），已被占用 |
| `pinfall.app` | 已解析（IPv6），已被占用 |
| `pinfall.net` | 已解析（76.223.67.189），已被占用 |
| `pinfall.io` | 当前无解析（**不等于可注册**） |
| `pinfall.dev` | 当前无解析（**不等于可注册**） |

无解析只说明当前没有 DNS 记录，域名可能仍被注册但未配置。若要落地官网，优先核查
`pinfall-desk.com` / `pinfall.dev` 这类带后缀组合，而不是去抢裸名。

## 5. 商标

- 快速网络检索未命中「Pinfall」在软件/地图/新闻类的商标；同页出现的是 `PINBURGH`
  等无关标记。
- **这不是商标检索结论**：正式商用前必须由专业检索覆盖 USPTO、EUIPO、CNIPA 与
  马德里体系，重点类别为第 9 类（软件）与第 42 类（SaaS/技术服务）。

## 6. 发布前动作清单

1. 注册组织/账号时统一使用 `pinfall-desk`，不修改显示名 `Pinfall`。
2. `pinfall-desk` 的 crates.io、GitHub、PyPI、npm 已于 2026-12-12 复查（第 7 节）；仍需实际注册占位，查询结果不等于占位。
3. 域名：`pinfall-desk.com` 与 `pinfall.dev` 当前无 DNS 回答，但注册状态未知；`getpinfall.com`
   已有 A 记录，不再作为“优先待查可用”候选。正式选择前必须查注册商状态。
4. 专业商标检索（第 9、42 类）仍未完成，通过后再对外使用主名做商业宣传。
5. 若最终改名：只改 `Cargo.toml` 的包名与安装包名，`crates/` 目录结构与代码标识可保留。

## 7. 发布前复查（2026-12-12）

以下来自各命名空间的官方接口或本机 DNS 解析，属于 **[SINGLE-SOURCE] 时间点证据**；
它们只回答当前查询结果，不证明未来可用、可注册或已完成账号/域名占位。

| 检查 | 官方查询 | 当前结果 |
| --- | --- | --- |
| crates.io | `GET https://crates.io/api/v1/crates?q=pinfall-desk` | `total=0`，`crates=[]` |
| GitHub | `GET https://api.github.com/search/repositories?q=pinfall-desk` | `total_count=0`，`incomplete_results=false` |
| npm 精确包名 | `GET https://registry.npmjs.org/pinfall-desk` | HTTP 404（响应体 21 字节） |
| PyPI 精确包名 | `GET https://pypi.org/pypi/pinfall-desk/json` | HTTP 404（响应体 24 字节） |
| `pinfall-desk.com` | `Resolve-DnsName` | `DNS 名称不存在`；**不等于未注册** |
| `pinfall.dev` | `Resolve-DnsName` | `DNS 名称不存在`；**不等于未注册** |
| `getpinfall.com` | `Resolve-DnsName` | A 记录 `87.106.198.148`，已有解析 |

公开网页精确检索 `"pinfall-desk"` 没有返回结果；这不是注册表或商标清零证明。
以 `"Pinfall" software trademark news map` 做对抗性检索时，结果包括
[Pinfall 保龄球记分应用](https://pinfall.benbasha.com/)、
[Pinfall 物理平台游戏](https://medal.tv/games/pinfall--2) 与
[Pinfall Games](https://www.pinfallgames.com/)，未在本页结果中出现新闻/地图类同名产品。
这扩展了旧记录中的体育/游戏同名语境，但不改变保留暂用显示名的理由。

**[INSUFFICIENT DATA] 商标边界**：上述公开搜索没有查询 USPTO、EUIPO、CNIPA 与马德里体系的
完整法律状态，也未由专业人士判断近似标记、商品/服务类别或在先权利；不能写成“商标无冲突”。
正式商业发布仍须完成第 9、42 类专业检索，名称注册与域名注册也需要所有者实际操作。

**首发仓库事实（2026-12-13）**：实际创建并推送的是 <https://github.com/31i45/pinfall>，
这是 owner 下的仓库名，不受全局其他 `pinfall` 仓库占用影响。`pinfall-desk` 仍是本文推荐的
技术标识；CI/Release 进行中时未擅自改名。首个已发布的预览 tag 为 `v0.1.2`（2026-12-15，
pre-release、未签名），Release 地址 <https://github.com/31i45/pinfall/releases/tag/v0.1.2>。
若未来迁移到 `31i45/pinfall-desk`，应使用 GitHub rename 并同步 README、Release 链接与本地 remote。
