> 语言:**简体中文** | [Русский](README.md)

# xmpp-tui

**用 Rust 编写的终端 XMPP 客户端。** 取代 mcabber——它在架构上已有 15 年原地踏步。

状态:**可用的客户端**(2026 年 12 月)。`src/` 中共 100 912 行 Rust,
其中 55 755 行是测试;1997 个测试(lib 1974 个 + 二进制 23 个),
`nix develop --command cargo build` 可以构建。能连接、维持单聊和 MUC、
把历史写入带 FTS5 的 SQLite、通过 MAM 拉取归档,并在断线后补齐离线窗口。

不藏私:单聊用 OpenPGP(XEP-0373)加密——自带密钥对、持有对方公钥、
TOFU,并有 `off`/`auto`/`always` 三种模式。**没有**接入群聊加密和
OMEMO(XEP-0384),私钥不设口令,没有信任网,磁盘上的历史仍是明文。
凡是代码不做的事,要么写在这里,要么在设计文档
([docs/design/CLIENT.zh-CN.md](docs/design/CLIENT.zh-CN.md))里标了
「现实(Реальность)」块。

## 为什么

### mcabber 不是没人修,是架构修不了

mcabber 是它那个时代最好的 XMPP TUI(2005–2015)。但是:

| 痛点 | 细节 |
|---|---|
| **没有 MAM** | 重连即丢历史。都 2026 年了,客户端还不会从服务器拉归档 |
| **没有 Stream Management** | 断线丢 stanza |
| **没有历史搜索** | 11 年的聊天记录——34 MB 文本——`/search` 搜不了 |
| **损坏日志直接 segfault** | 用文件式 `histo/` 而不是 SQLite |
| **在 I/O 回调里做渲染** | `hooks.c` 从任何地方调 `scr_WriteInWindow`。于是有 UAF、竞态、各种 bug |
| **Unicode 毛病** | 光标撞上 emoji 就错位,utf8.c 一共才 98 行 |
| **配置里明文密码** | `set password = "hunter2"`——这可是 2026 年 |
| **单一维护者** | 一年一两个提交,loudmouth 的 UAF 自 2019 年起无人打补丁 |

** fork 一份、换掉 loudmouth + xmpp.c,上面一条都解决不了。** 需要的是一款
架构不同的客户端——为什么非此不可,见
[docs/ARCHITECTURE.zh-CN.md](docs/ARCHITECTURE.zh-CN.md)。

### Poezio 和 Profanity 同样不是答案

Poezio 基于 Python:slixmpp 有 bug,渲染时 GC 卡顿,OMEMO 是个带 heartbeat
bug 的 alpha 插件,历史一大加载就慢。Profanity 是基于 libstrophe 的 C:
有 MAM 和 SM,但 C 技术栈没有内存安全,配置复杂,Unicode 也有问题。

## 功能

**连接。** TLS(rustls),支持证书锁定和 TOFU,SRV 查找,自动重连;
离线窗口用归档补拉关闭。SM-resume 被 `tokio-xmpp` 卡住而无法通过重启实现——
细节见 [ARCHITECTURE.zh-CN.md](docs/ARCHITECTURE.zh-CN.md)。

**历史与归档。** SQLite(WAL)+ FTS5:`/search` 在几十万条消息里
只要几毫秒;重复副本去重(Carbons、MAM、XEP-0359)。MAM
(XEP-0313):`/mam history`、`/mam more`、`/mam fillgaps [--force]`;向上滚动
自动加载归档分页,而已加载窗口内部的空洞会被缓冲区激活逻辑发现并向服务器
重问。群组房间会同时问两份归档——房间自己那份(XEP-0410)和自己服务器上
的私人副本:s2s 房间里若 `mod_mam_muc` 装聋作哑,历史只存在于后一份里。
服务器确认过为空的区间不再重问——时间线上留着
`· · · 12:03 → 14:57 · 无数据` 的标记,`--force` 会撤掉标记重新去取。

**单聊与群组房间。** MUC:成员列表(`/occupants`)、主题、经服务器仲裁的
改昵称(nick,XEP-0045 §7.6)、书签(XEP-0402)。给成员的私聊话住在自己的
标签页里,不混进公共 transcript。对方一旦在线,客户端自己提醒:可用性、
对方的 `<status/>`、心情(XEP-0107)和活跃设备数都挂在聊天边框标题上,
房间则挂成员数与主题;`/whois` 打印同样的全部内容,且不发一颗 stanza
给服务器。

**单聊加密(XEP-0373)。** 出站消息一律签名,`encrypt` 模式决定正文是否
连内容一起加密:`off` 只签名,`auto` 在有对方密钥的地方加密,`always`
则绝不发明文。模式既可配在账号上,也可配在单个联系人上
(`/ox encrypt always alice@example.org`,撤销用 `reset`)。入站消息自动
解密、验签,第三方公钥存于 `openpgp/keys` 并执行 TOFU:第一次遇到直接
接受——正因为如此才有 `/ox key`,好让你带外核对指纹;指纹一变就停止对该
联系人的加密直到 `/ox trust`,而不是闷头换钥匙。账号公钥发布在 PEP 节点,
也从那里取回(`/ox fetch`)。密钥体系说的是 gpg 的语言:`/ox export --self`
和 `/ox export --secret` 导出 gpg 读得懂的 armor 格式的公钥/私钥,
`/ox import` 既接受 `gpg --export` 的输出(包括不带 `--armor` 的二进制),
也接受 `--export-secret-keys` 的私钥;替换自己的密钥只在 `--force` 时执行。
容器是 `<body>` 占位符加 `<openpgp><payload>base64</payload></openpgp>`,
内装二进制 signcrypt:XEP-0373 §3 要求 base64 就放在 `<openpgp/>` 自身的
文本里并带 content element,地址绑定则靠 `from`/`to` 属性;我们对正文原始
字节签名,而地址绑定用签名者指纹对照 stanza `from` 地址上的公钥。
签名与加密共用一份 profile——否则客户端会发出两种互不兼容的容器。

**这里面没有什么。** 群聊不加密:`room@conf` 不会有密钥,MUC 只发签名。
OMEMO(XEP-0384)未接入,XEP-0027 不读。私钥在磁盘上无口令保护,
没有交叉签名、没有信任网——信任是平的,「人核对过指纹」而已。磁盘上的
历史与加密无关:解密后的明文照旧写进 `history.db`,磁盘不加密,
所谓「数据库内加密」只会是虚假的防护。

**文件。** HTTP Upload(XEP-0363)自带服务发现,SOCKS5 Bytestreams
(XEP-0065)——经服务器代理的字节通道,不产生公开链接,以及 IBB
(XEP-0047)——直接在流内传输,不需要上传服务器:`/ft upload`、`/ft s5b`、
`/ft ibb`、`/ft s5b-proxy`、`/ft status`,用 Tab 选文件。入站 S5B 请求默认
拒绝;接收需打开变量 `FT_S5B_ACCEPT`。`/ft s5b`/`/ft ibb` 里的裸收件人 JID
会被细化到最新的活跃资源:offer 是对特定资源发的(XEP-0065 §2.3),
而例如 ejabberd 根本不把 bare-IQ 路由给会话。

**界面。** 标签页、hotlist、配色主题(`/theme`)、可折叠的花名册分组
(视图布局跨重启保留)、缓冲区搜索(`Ctrl+F`)、带草稿保留的输入历史、
右键或 `Menu`/`F10` 呼出的上下文菜单(菜单项取决于光标下是什么)、
滚轮、「对方正在输入」指示、toast 通知(群里只在被点名时弹)、拼写检查
并在菜单里给出更正建议。

**TUI 之外。** 密码走 D-Bus Secret Service 或内置存储(AES-256-GCM +
Argon2id),配置里绝不会出现明文密码:`xmpp-tui secret set`。入站 stanza
日志(`/rawxml`)、控制套接字、带 43 个主题的 `/help`(一页即
`/help <主题>`)——还包括 XMPP 概念(`jid`、`stanza`、`archive`),
照顾尚未熟悉协议的人。界面语言可随时切换:`/lang ru|en|zh`(或
`auto`),或在配置里写 `[ui] language`;gettext 目录(`po/`)编在二进制里。

## 启动

```sh
# 构建(该环境没有系统 cc——一切经由 nix)
nix develop --command cargo build --release
```

最小配置——`$XDG_CONFIG_HOME/xmpp-tui/config.toml`:

```toml
[[account]]
jid              = "user@example.org"
password_command = ["secret-tool", "lookup", "xmpp", "user@example.org"]
resource         = "laptop"
nick             = "sss"
```

这就够启动了。完整的带注释配置(全部 67 个键)见
[`xmpp-tui.example.toml`](xmpp-tui.example.toml)(俄文原文),它在客户端内
是 `/config example`,在客户端外是 `xmpp-tui config-example`。不用
secret-tool 的话:`xmpp-tui secret set password`(值从 stdin 读),
然后 `password_command = ["@builtin:password"]`。

## 操作

| 按键 | 动作 |
|---|---|
| `Enter` | 发送消息 / 执行命令 |
| `Esc` | 焦点:输入框 ↔ 花名册 |
| `Up` / `Down` | 输入历史(可用 `ui.keys.up` / `ui.keys.down` 配置——同一处还可决定归时间线还是归光标);在花名册里是逐条移动 |
| `PageUp` / `PageDown`、`Home` / `End` | 按聊天面板高度滚动时间线;到边界时加载归档分页(分页大小由 `ui.keys.page` 配置) |
| 聊天区上 `Ctrl+滚轮` | 输入历史——与 `Up` / `Down` 相同(`ui.keys.ctrl_wheel`) |
| `Ctrl+PageUp` / `Ctrl+PageDown` | 上一个 / 下一个缓冲区 |
| `Tab` / `Shift+Tab` | 补全命令、昵称、JID 和文件路径;`/help ` 之后同一窗口变成帮助浏览器 |
| `Ctrl+F` | 缓冲区搜索 |
| `F5` / `F6` | 花名册:仅在线 / 折叠分组 |
| `Menu` / `F10` | 上下文菜单:在选中的联系人或群成员上,否则在最新消息上 |
| 鼠标 | 单击——打开聊天,右键——上下文菜单(菜单项取决于光标下是什么),滚轮——滚动光标下的时间线(聊天区上方永远是时间线,无论焦点在哪:`ui.keys.wheel`) |
| `q`(输入框为空时)或 `/quit` | 退出 |

**`Ctrl+C` 不会终止客户端**:终端处于 raw mode,该键进入输入框。
常规退出是 `q` 或 `/quit`,两者都会把终端恢复到原始状态。

完整的按键与命令表见 [docs/USAGE.zh-CN.md](docs/USAGE.zh-CN.md);
客户端内用 `/help`。

## 配置

配置是严格的 TOML:未知键是**启动错误**,而不是默默忽略。
每个选项的完整解读——哪些能读、意味着什么——见
[docs/design/OPTIONS.zh-CN.md](docs/design/OPTIONS.zh-CN.md)。

## 文档

| 文档 | 内容 |
|----------|-------|
| [docs/USAGE.zh-CN.md](docs/USAGE.zh-CN.md) | 用户手册:场景、全部命令、按键、诊断 |
| [xmpp-tui.example.toml](xmpp-tui.example.toml) | 完整带注释配置(俄文原文) |
| [docs/design/OPTIONS.zh-CN.md](docs/design/OPTIONS.zh-CN.md) | 全部配置键的地图 |
| [docs/ARCHITECTURE.zh-CN.md](docs/ARCHITECTURE.zh-CN.md) | 内部构造:原则及其例外、技术栈、里程碑、真实按键与命令沿革 |
| [docs/design/CLIENT.zh-CN.md](docs/design/CLIENT.zh-CN.md) | 设计文档:协议内核、存储、密钥;与代码的每一处不一致都标了「现实」块 |
| [docs/design/THEMES.zh-CN.md](docs/design/THEMES.zh-CN.md) | 颜色角色与主题机制 |
| [docs/design/FILE_TRANSFER.zh-CN.md](docs/design/FILE_TRANSFER.zh-CN.md) | 文件传输设计(XEP-0363 / XEP-0047);XEP-0065 见 [S5B_BYTESTREAMS.zh-CN.md](docs/design/S5B_BYTESTREAMS.zh-CN.md) |
| [docs/testing.zh-CN.md](docs/testing.zh-CN.md) | 如何运行与统计测试;仿真台(真服务器 + 脚本对端) |
| [DEVELOPMENT.zh-CN.md](DEVELOPMENT.zh-CN.md) | TDD 循环、测试规则、lint、提交信息 |

## 测试

```sh
CARGO_TARGET_DIR=/tmp/xmpp-tui-target nix develop --command cargo test
```

**1997 个测试,无需服务器、无需网络全绿**(lib 1974 个 + 二进制 23 个;
4 个标了 `#[ignore]`——那是耗时测量,不是检查)——从 stanza 解析、去重,
到按 time-range 填补归档空洞。单元测试看不见的事——活的协议——由仿真台
补齐:真实的 ejabberd/Prosody、自建 CA 上的 TLS 和脚本化的对端
([docs/testing.zh-CN.md](docs/testing.zh-CN.md))。

## 许可

GNU General Public License v3.0。见 [`LICENSE`](LICENSE)。

## 研究资料

[`research/`](research/) 下有:
- `docs/` — 立项前研究的文档
- `sim/` — 仿真台:生产服务器、tmux 驱动、67 个场景(见 [docs/testing.zh-CN.md](docs/testing.zh-CN.md))
- `clients/` — mcabber、weechat、irssi、poezio 的源码(为分析而下载,**未入 VCS**)

## 致谢

- **смаке** 与 **трастпонт** —— 感谢提供算力
