> **语言：简体中文** | [Русский](README.md)

# xmpp-tui

**用 Rust 编写的终端 XMPP 客户端。** mcabber 的替代品，架构面向现代 XMPP。

状态：**可用的客户端**（2026 年 12 月）。
Rust 共 100 912 行（其中 55 755 行为测试），1997 个测试，FTS5 搜索、MAM、OpenPGP（XEP-0373）。

## 安装

```sh
# 推荐：从仓库安装
nix profile install github:sss123next/xmpp-tui

# 克隆后本地安装
cd xmpp-tui && nix profile install .

# 不安装的构建方式（开发模式）
nix develop --command cargo build --release
```

## 快速开始

配置文件位于 `$XDG_CONFIG_HOME/xmpp-tui/config.toml`：

```toml
[[account]]
jid              = "user@example.org"
password_command = ["secret-tool", "lookup", "xmpp", "user@example.org"]
resource         = "laptop"
nick             = "sss"
```

启动：`xmpp-tui`。完整的带注释配置（67 个键）见 [`xmpp-tui.example.toml`](xmpp-tui.example.toml)，
它在客户端内是 `/config example`，在客户端外是 `xmpp-tui config-example`。

不用 secret-tool：`xmpp-tui secret set password`（值从 stdin 读取），
`password_command = ["@builtin:password"]`。

## 功能

**连接与可靠性**
- TLS（rustls）、TOFU、证书固定，SRV 查找，自动重连
- 断线后通过 MAM 补齐离线窗口
- Stream Management：SM-resume 被 `tokio-xmpp` 阻塞——细节见 [ARCHITECTURE.zh-CN.md](docs/ARCHITECTURE.zh-CN.md)

**历史与搜索**
- SQLite（WAL）+ FTS5：几十万条消息中 `/search` 只需几毫秒
- 重复副本去重（Carbons、MAM、XEP-0359）
- MAM（XEP-0313）：`/mam history`、`/mam fillgaps [--force]`，滚动时自动加载

**单聊加密** — OpenPGP（XEP-0373）
- 所有外发消息均签名；模式 `off` / `auto` / `always`
- 对方密钥 TOFU，用 `/ox key` 核对指纹
- `/ox export --self|--secret`（与 `gpg` 兼容），`/ox import`
- 通过 PEP 发布和获取自己的公钥（`/ox fetch`）
- 群聊不加密；OMEMO 未接入

**群组房间（MUC）**
- 成员列表（`/occupants`）、主题、经服务器仲裁改昵称（XEP-0045）、书签（XEP-0402）
- 给成员的私聊住在独立标签页里
- `/whois` 不向服务器发任何 stanza；成员数与主题显示在缓冲标题上

**文件传输**
- HTTP Upload（XEP-0363）、SOCKS5 Bytestreams（XEP-0065）、IBB（XEP-0047）
- `/ft upload`、`/ft s5b`、`/ft ibb`、`/ft s5b-proxy`、`/ft status`
- 入站 S5B 默认拒绝（环境变量 `FT_S5B_ACCEPT`）

**界面**
- 标签页、hotlist、主题（`/theme`）、可折叠的花名册分组
- 上下文菜单（右键 / `Menu`）、鼠标支持、`Ctrl+F` 缓冲搜索
- 「对方正在输入」指示，toast 通知（群里只在被点名时弹）
- Spell-check 及菜单中的更正建议
- 密码：D-Bus Secret Service 或内置存储（AES-256-GCM + Argon2id）
- `/help` 含 43 个主题，包括 XMPP 概念讲解
- 界面语言可切换：`/lang ru|en|zh`（或 `auto`）；gettext 目录编进二进制

## 操作

基础按键。完整表格见 [`docs/USAGE.zh-CN.md`](docs/USAGE.zh-CN.md) 或 `/help`。

| 按键 | 动作 |
|---|---|
| `Enter` | 发送 / 执行命令 |
| `Esc` | 输入框 ↔ 花名册焦点切换 |
| `Up` / `Down` | 输入历史；在花名册里逐条移动 |
| `PageUp` / `PageDown` | 滚动时间线（到边界时加载归档分页） |
| `Ctrl+PageUp` / `Ctrl+PageDown` | 上一个 / 下一个缓冲 |
| `Tab` / `Shift+Tab` | 补全命令、昵称、JID、文件路径 |
| `Ctrl+F` | 缓冲搜索 |
| `Menu` / `F10` | 上下文菜单 |
| `q`（输入框为空时）或 `/quit` | 退出 |

> `Ctrl+C` 不会终止客户端（raw mode）。常规退出是 `q` 或 `/quit`。

## 配置

严格的 TOML：未知键是启动错误。全部选项的完整解读见
[docs/design/OPTIONS.zh-CN.md](docs/design/OPTIONS.zh-CN.md)。

## 文档

| 章节 | 内容 |
|---|---|
| [docs/USAGE.zh-CN.md](docs/USAGE.zh-CN.md) | 用户手册：场景、命令、按键 |
| [docs/SCREENSHOTS.zh-CN.md](docs/SCREENSHOTS.zh-CN.md) | 界面截图（仿真台录制，图片与俄文版共用） |
| [xmpp-tui.example.toml](xmpp-tui.example.toml) | 完整带注释配置（俄文原文） |
| [docs/ARCHITECTURE.zh-CN.md](docs/ARCHITECTURE.zh-CN.md) | 内部构造与里程碑 |
| [docs/design/CLIENT.zh-CN.md](docs/design/CLIENT.zh-CN.md) | 设计文档：协议内核、存储、密钥 |
| [docs/design/THEMES.zh-CN.md](docs/design/THEMES.zh-CN.md) | 颜色角色与主题机制 |
| [docs/design/FILE_TRANSFER.zh-CN.md](docs/design/FILE_TRANSFER.zh-CN.md) | 文件传输架构 |
| [docs/design/OPTIONS.zh-CN.md](docs/design/OPTIONS.zh-CN.md) | 全部配置键的地图 |
| [docs/testing.zh-CN.md](docs/testing.zh-CN.md) | 测试与仿真台 |
| [DEVELOPMENT.zh-CN.md](DEVELOPMENT.zh-CN.md) | TDD 循环、lint、提交规范 |

## 测试

```sh
CARGO_TARGET_DIR=/tmp/xmpp-tui-target nix develop --command cargo test
```

1997 个测试无需服务器和网络即可全绿（lib 1974 + binary 23；4 个 `#[ignore]`——耗时测量）。
活协议由仿真台覆盖：真实 ejabberd/Prosody、自建 CA 的 TLS、脚本化对端
([docs/testing.zh-CN.md](docs/testing.zh-CN.md))。

## 研究资料

[`research/`](research/) — 立项前研究文档、仿真台（67 个场景）、mcabber/weechat/irssi/poezio
源码（供分析用，**未入 VCS**）。

## 致谢

**смаке** 与 **трастпонт** —— 感谢提供算力。

## 许可

GNU General Public License v3.0 — [`LICENSE`](LICENSE)。
