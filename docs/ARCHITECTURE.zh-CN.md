> 语言:**简体中文** | [Русский](ARCHITECTURE.md)

# xmpp-tui:架构,以及它实际长什么样

从 README 于 2026-12-22 移出的技术细节:概览文档不该驮着全部
「现实(Реальность)」块。这里是带保留意见的原则、技术栈、里程碑、CLI、
真实按键表和命令剖析;全部逐字迁移而来。权威的用户表格在
[USAGE.zh-CN.md](USAGE.zh-CN.md),意图与差异在
[design/CLIENT.zh-CN.md](design/CLIENT.zh-CN.md)。

## 我们不一样在哪

### 1. 架构:Render 是状态的唯一消费者

在 mcabber 里,`hooks.c` 从任何地方调 `scr_WriteInWindow`。在我们这里,
I/O 回调把事件塞进 mpsc 通道,只有渲染循环负责画:XMPP 任务把
`XmppEvent` 发进 `mpsc::unbounded_channel`,`tui.rs` 是唯一碰终端的人。
不存在「从 XMPP 处理器里赶紧打印一行」。

*保留意见:*「dirty 区域」和「30–60 Hz」出自计划书。目前 `run_loop`
每圈循环都做完整的 `terminal.draw`(`src/tui.rs`),没有事件合并;
静默通道上它约 20 Hz 由定时器驱动,嘈杂的 MAM-backfill 则是每个包一次
redraw。话虽如此,「渲染与 I/O 分离」这条原则是被字面遵守的。

### 2. 协议:开箱即用的完整栈

`xmpp-parsers` 是所有语言里最完整的 XMPP 库:**60+ XEP**,包括
MAM、SM、Carbons、OMEMO、PubSub、HTTP Upload、Push、Reactions。
不必用脚手架凑协议。

*保留意见:* 说的是库,不是客户端。客户端实际用到的是
`chatstates`、`muc`、`rsm`、`carbons:2`、`delay`、`forward`、`mam:2`、
`openpgp:0:public-keys`、`ping`、`receipts`、`sid:0`(外加 `tokio-xmpp`
内部的 SM 和来自解析器的 `mood`)。部分 XEP 是绕过解析器、在原始
`send_stanza` 之上手工实现的:HTTP Upload(XEP-0363)、IBB(XEP-0047)、
SOCKS5 Bytestreams(XEP-0065)、书签(XEP-0402)、归档策略
(XEP-0441,`src/xep_0441.rs`)、`no-store` hints(XEP-0334,
`src/xep_0334.rs`)以及 PEP 操作(OpenPGP 密钥、心情)。未接入:PEP 之外的
通用 PubSub、Push、
Reactions、OMEMO。

### 3. 存储:SQLite + FTS5

一个数据库装下一切,而不是 mcabber 那样 2265 个文件。20 万条消息搜索
只需几毫秒。WAL —— insert 不阻塞 UI。

*保留意见:* **Carbons 与 MAM 的去重于 2026-12-09 完成** —
`message_ids` 表存一颗 stanza 最多三个标识(`@id`/`origin-id`、
`stanza-id`、归档的 `result-id`),`insert_with_ids` 只要其中任何一个见过
就不插入;历史积攒的重复由 `migrate_dedup` 清理 — 仅一次,在首次打开
去重之前写下的数据库时。自己的 `@id` 由 `next_message_id` 以
`xtui-<pid>-<n>` 形式发出:计数器每个进程从零起,没有 pid 的话同一账号上
的两个客户端会抢占同一个键 — 从第二台设备发出的消息的 carbon 副本会被
当成重复熄灭(XEP-0359 §5 要求 id 由单一创建者生成)。反向翻页走 RSM
游标:请求带上 `after`/`index`(`src/xep_0313.rs` 里的
`rsm_after`/`rsm_first`),`/mam more` 正是靠游标前进。房间归档分两个
请求:单独向房间本身要(XEP-0410,如果它提供),以及向自己的服务器要带
`with=<房间>` 的私人副本。细节见
[`CLIENT.zh-CN.md`](design/CLIENT.zh-CN.md) §3.3 与 §5。

### 4. 配置:严格校验的 TOML

未知键是**启动错误**(11 个结构全部挂
`#[serde(deny_unknown_fields)]`),配置里有拼写错误客户端就不启动。
密码只走 D-Bus Secret Service(`org.freedesktop.secrets`)或内置加密存储。
绝不存在 `set password =`。

*保留意见:* 早期设计里的 Levenshtein 纠错提示没有 — serde 照原样列出
合法字段。死键已清零:30 个全部可读,曾是 32 个里死 9 个。最阴险的是
`network.tls`,它承诺过 `disabled` 却继续悄悄加密 — 现已实现
(`account.network` 整体可读,而死的 `auth` 和 `sm` 段被逐出 schema:
请求它们是启动错误)。最后两个 — `mouse.url_open_cmd`(打开链接的浏览器)
和 `spelling.custom_dict`(个人词典的持久化)— 于 2026-12-09 补齐。见
[`OPTIONS.zh-CN.md`](design/OPTIONS.zh-CN.md) §10。

### 5. 密钥:D-Bus + 内置存储

D-Bus Keyring(GNOME/KDE/KeePassXC)优先。内置 AES-256-GCM + Argon2id
是 headless/WSL/tmux 的 fallback。主密码只存在于内存,退出时 zeroize。
密钥用 `xmpp-tui secret set <键>` 存放 — 值取自 stdin。

*保留意见:* 本节著名的两个缺陷([`CLIENT.zh-CN.md`](design/CLIENT.zh-CN.md)
§4а)已一个不剩。第一个 — `secrets.enc` 权限 0644 — 更早修好:文件经
`write_private` 以 `0600` 写入,而已存在的宽权限文件在首次保存时被修正。
同一个 `write_private` 自 2026-12-09 起也守护 OpenPGP 私钥
(`openpgp/secret.key`):它无口令存放,而旧的写入方式以 `0644` 创建它 —
现在创建时 `0600`,打开存储时收窄权限(`tighten_private`)。第二个 —
无 D-Bus 的首启会生成一个随即被遗忘的随机主密码 — 于 2026-12-09 关闭:
没有 `builtin_master_command` 时内置存储干脆不初始化,被遗忘的口令上
不再创建 `secrets.enc`。设计中的主密码 TUI 提示仍未实现 — 那仍是计划。

### 6. TUI:鼠标与键盘

滚轮滚动,左键点击一行打开对话(花名册联系人、群成员、hotlist 标签页)
或折叠分组,右键 — 上下文菜单(Copy / Reply / Quote / `Open <主机>` /
Mention / Remove),中键不做剪贴板粘贴。

复制按环境挑选剪贴板主人(`clipboard_tools`):Wayland 上 `wl-copy`,
X11 下先 `xsel` 再 `xclip`,macOS 上 `pbcopy`,Termux 里
`termux-clipboard-set`;文本从 stdin 喂给工具,等待上限半秒。`xsel`
排第一不是口味问题:在真实 X 会话里实测,`xclip` 只在召唤它的进程存活
期间持有 CLIPBOARD(进程退出后 — 「target STRING not available」,
`setsid` 也救不了),而 `xsel` 能熬过我们、继续当主人。OSC 52 是没有
这些程序时的退路:转义序列能不能到位,取决于终端及其上层(tmux、
screen)的心情,所以这种结局标 `⚠` 而不是 `✓`(`copy_to_clipboard` →
`clipboard_report`)。没有终端时(`cargo test`)工具和转义都不启动 —
否则测试会覆写真人真正的剪贴板。

菜单由鼠标和键盘共用一点:`menu_subject(app, screen, x, y, ..)` 依坐标
判定光标下是什么(`MenuSubject` — 时间线行、联系人、分组标题、群成员、
空白),`menu_items` 只给该对象的条目,空列表意味着「根本没有菜单」—
一窗拒绝只会教人扑空。`Menu`/`F10`(`open_context_menu_here`)是同一
调用配焦点锚点,所以按键和鼠标不可能给出两套条目。适用但没成的条目,其
拒绝会打进时间线(`ℹ …` / `⚠ …`):人对沉默反应很慢。

*保留意见:*「从花名册把 JID 拖进输入框」、double/triple click、
Ctrl+Click、左键在输入框里定位光标、菜单里的「Edit/Retract」— 出自计划,
代码里没有;`handle_mouse` 只处理 `Down`、`ScrollDown`、`ScrollUp`。
真实按键表在本文件更下方。

左键点输入框不移动光标,不是因为控件「不支持」(`CursorMove::Jump`
会设位置),而是因为它对外只有「字符 → 格」的换算
(`rendered_cursor_position`),没有反函数:长行折行和横向滚动时,没有任何
办法判定鼠标下是哪个字符,瞎放光标比不放更糟。

> **现实(2026-12-09,`src/tui.rs`)。**「对方正在输入」指示
> (XEP-0085)是打开的聊天标题里的 `✎` 符号,不是缓冲区里的文字。
> 此前入站 `composing` 会把 `✎ … is typing...` 写进 Status 缓冲区:人盯着
> 的正是那个正在打字的人的聊天窗口,却什么也看不见;`paused` 会再追加一行,
> 而 `active`/`inactive`/`gone` 无人解析,于是「正在输入…」永远留在历史里。
> 现在任何其他状态都会熄掉指示,对方再不吭声则一分钟后自行熄灭
> (`TYPING_TIMEOUT`)。
>
> **现实(2026-12-10,`src/tui.rs`)。** 在房间里,同一个指示的主人不属于
> 成员而属于房间:对方地址不分会话类型地一律截成裸 JID,尽管房间 stanza 的
> resource 位上坐着成员的 nick。甲的 `paused` 会熄灭乙挣来的输入指示,而飘来的
> `<gone/>` 还违反 XEP-0085 §5.5 第 3 条 — 它要求无视这类 stanza。标记的键
> 现在按会话类型选:1-对-1 用联系人裸 JID — 设备不是人;房间用
> `room@conf/nick` 里的 nick,打开的缓冲区再按裸 JID 与它对齐。任何成员输入
> 新鲜,房间就亮着;别人的 gone 谁也熄不掉。

> **现实(2026-12-09,`src/tui.rs`)。** 早先四个菜单项全部只对光标下找到的
> 东西生效(JID 或链接),而在普通消息上 — 也就是几乎总是 — 「Quote」什么都不
> 往输入框插,「Copy」什么都不复制。最坏的是「Reply」:它把任意 target 写进
> 收件人,于是点一下链接就让 `https://example.org/…` 成了收件人,下一条消息
> 无处可去。现在菜单记得被点击的行(`ContextMenu::line` + `line_text`),
> Quote 引用它,Copy 在光标下没有 JID/URL 时复制的也是它,Reply 的收件人只认
> 真正的 JID(`is_addressable`),并且剥掉 `<friend@host>` 的尖括号 — 带尖括号的
> 地址根本拼不出 stanza。每个项的拒绝都打进日志而不是凭空消失
> (`test_menu_quote_quotes_the_clicked_line`,
> `test_menu_reply_does_not_make_a_url_the_recipient`)。

> **现实(2026-12-22,`src/ui/mod.rs`)。** 那四个无条件菜单项没有了:菜单
> 由光标下的对象生成(`menu_subject` → `MenuSubject` → `menu_items`),在花名册、
> 分组标题和成员列表上方,现在是别的条目,不再是「Copy/Reply/Quote」。Reply 的
> 收件人也不再是「光标下的东西」:而是被点击行的作者,在房间里是
> `room/nick`。「Open」项只在链接上方出现,且用主机名作标签,而「Quote」的拒绝
> 随其场景一起消失 — 时间线行上总有可引用的东西。

> **现实(2026-12-23,`src/strangers.rs`、`src/app/event.rs`)。** 花名册之外的
> 地址发来的活体私信不会开出聊天标签页 — 它们积攒在
> `? Strangers`。决定必须在 `get_or_create_chat` **之前**做出:它会作为副作用
> 创建缓冲区,而「事后把标签页收起来」要么等于关掉它(带着人已经看过的时间线
> 行),要么在不同缓冲区之间搬消息。因此路径由纯函数
> `incoming_route(in_roster, has_open_buffer, is_self, archived, enabled)` 选定,
> `event.rs` 只负责执行;规则放过 carbon 副本(否则「已发送」和「已接收」会分家
> 到两个标签页)、归档摊开的消息(那是人自己点名要的)以及聊天已经开着的地址。
> 单独一个坑是启动:`XmppEvent::Roster` 之前花名册为空并不是因为没有联系人,
> 于是第二道闸是 `App::roster_ready`,首个花名册结果之前谁都不许进站。应答里的
> 空 `<query/>` 同样是花名册结果:没有联系人的账号恰恰就是生人会出现的账号,
> 所以 `src/xmpp/mod.rs` 把空列表也交给 TUI(旧分支因 `!items.is_empty()`
> 把它吞了,在那种账号上这条规则永远活不过来)。
>
> 标签页(`BufferKind::Strangers`,图标 `?`)是一个视图,不是存储:列表按
> hotlist 的样板从 `App::strangers` 整体重建,消息全文住在 `history.db`,
> 不在标签页的时间线里。由此推出三点与普通缓冲区的不同:标签在第一个生人出现
> 时才挂上,列表清空即摘下(没人要求为一个空屏幕留按钮);`unread` 数的是
> 对话者而非行数,否则一个话痨垃圾机器人会伪装成五条未读;生人的行不进
> hotlist — 它们还没有可供 hotlist 引用的缓冲区。`Enter`/点击该行调用
> `App::open_stranger_chat` — 与 `/open` 相同:从名单上摘除地址、开聊、跳转;
> 积攒的消息会从历史补进来,因为聊天是空的。它内部的顺序不是随意的:列表在
> `get_or_create_chat` **之前**重建。标签页空了后经 `BufferManager::remove`
> 摘下,而后者把右侧索引整体左移一格;摘取前拿到的索引在列表已空时会落在
> 末尾之外,那里的 `activate` 一言不发。第一轮仿真就栽在这上面:生人的聊天
> 建好了,输入也切过去了,人却还在盯着 `Status` 看。

### 7. 是 Rust,不是 C

没有 UAF,没有 double-free,没有 GC 抖动。**100 912** 行 Rust
(2026-12-28 快照),对比
mcabber 约 27k 行 C — 而且这是诚实的数字,不是计划里的「25k」。
内存安全,性能不付代价。
---

## 速览计划

PM — 设计阶段的估算,留给历史;「状态」— `master` HEAD 代码里真实存在的
东西(细节:[`CLIENT.zh-CN.md`](design/CLIENT.zh-CN.md) §9)。

| 里程碑 | PM | 交付 | 状态 |
|---|---|---|---|
| **M0** | 2.5 | 连接、SASL、1-对-1、花名册、原始 TUI | ✅ |
| **M1** | 5 | SQLite 历史 + MAM-backfill + Stream Management + TOML 配置 | 🟡 约 90 %:去重已完成;SM-resume 经重启不可行(`previd` 出不了 `tokio-xmpp` 的 `pub(super)`)— 离线窗口靠 MAM 补档关闭 |
| **M2** | 10 | MUC、Carbons、OpenPGP、控制套接字、主题、`/search` | 🟡 约 75 %:hotlist 自 2026-12-20(`☰ Hotlist` 标签页),MUC 缺 affiliations/invite,套接字单向;OpenPGP 已打磨到双向 signcrypt:`off`/`auto`/`always` 三模式(全局与按联系人)、指纹变更即停的 TOFU、主动 `/ox fetch`、gpg 格式的密钥导入/导出(2026 年 12 月) |
| **M3** | 19.5–25.5 | OMEMO、从 mcabber/profanity/gajim 迁移、磨合 | 🔴 约 5 %:OMEMO 未接入,迁移任何形式的都没有 |

**M1 是对 mcabber 的制空权。** 基本达成:MAM、历史去重、
FTS5 和严格配置都在工作。差的是经重启的 SM resume — 而这不是「没写代码」,
是卡在 `tokio-xmpp` 的 `pub(super)`:`previd` 不对外交底,所以离线窗口是用
归档补档关掉的,不是靠拨 SM 计数器。
---

## 技术栈

版本取自 `Cargo.lock`。

| 层 | 选择 |
|---|---|
| 语言 | **Rust**(edition 2021) |
| TUI | **ratatui 0.30** + **crossterm 0.29**(`osc52`、`bracketed-paste`)+ **tui-textarea-2 0.14**(输入框) |
| Async | **tokio 1.54**,`#[tokio::main(flavor = "multi_thread")]` — 单线程扛不住 TUI 循环里阻塞的 `event::poll` |
| XMPP | **tokio-xmpp 6.0** + **xmpp-parsers 0.23** |
| TLS | **rustls** 走 **ring**(不用 `aws_lc_rs`:`aws-lc-sys` 在本环境编不过),provider 在 `main.rs` 里设置 |
| 存储 | **rusqlite 0.34**(`bundled`)+ FTS5,WAL |
| Secret Service | **zbus 6.6**(D-Bus,async)/ **aes-gcm 0.10** + **argon2 0.5**(内置),**zeroize** |
| OpenPGP | **pgp 0.21**(XEP-0373)+ `xmpp_parsers::openpgp` |
| 拼写检查 | **zspell 0.5**(`unstable-suggestions`) |
| CLI / 日志 | **clap 4** · **tracing** + `tracing-subscriber`(写文件,不进终端) |
| 错误 | **color-eyre** |
---

## CLI、日志与文件

不启动 TUI 也能拿到完整配置示例:

```sh
xmpp-tui config-example > ~/.config/xmpp-tui/config.toml
```

开关只有两个:`--config/-c <PATH>` 和
`--log-level <FILTER>`(完整 env-filter 语法);两者对子命令同样生效。
子命令也只有一个 — `xmpp-tui secret set <键>`:从 stdin 读值并存进
`[secrets]` 描述的存储(键就是 `password_command = ["@builtin:…"]`
等的那个);值绝不接受 argv 参数 — 那会在 `ps` 里露出来。级别取
`--log-level`,其次 `RUST_LOG`,否则 `info`;非法值不砸客户端,而是带警告
进日志并退回 `info`。日志在
`$XDG_STATE_HOME/xmpp-tui/xmpp-tui.log`,**在既往运行之上追加**
(没有轮转),每次会话开头标 `=== xmpp-tui 0.1.0 pid N ===`。
历史 — 配置**目录**里的 `history.db`,放在账号名的子目录下:
`$XDG_CONFIG_HOME/xmpp-tui/<jid>/history.db`(自 2026-12-22;共享的日志、
`secrets.enc` 和账号词典不区分)。

---

## 按键与命令

### 按键

真实 bindings — 代码里没有别的:

| 按键 | 动作 |
|---|---|
| `q` | 退出(**仅当输入区为空或只有空格**)。2026-12-09 之前这键沉默:退出分支的 guard 永远不成立,`q` 就打印了字母 q |
| `Enter` | 发送消息 / 执行 slash 命令 |
| `Esc` | 切换焦点:输入框 ↔ 花名册 |
| `Up` / `Down`(输入模式) | 输入历史;未发送的草稿在闲逛期间被藏起并原样归还,而不是被抹掉 |
| `Up` / `Down`(花名册模式) | 逐行移动 — 跨**所有**行,分组标题也是一行:可以站上去,以便折叠或展开。此前箭头会跳过标题,而花名册全部折叠时没东西可跳 — 光标僵死,分组既选不中也无法用键盘展开 |
| `Enter`(花名册模式) | 打开与选中联系人的聊天 |
| `Home` / `End`(花名册模式) | 第一个 / 最后一个**联系人**(「到人」的手势,不是「到列表边缘」);没有任何联系人可见时 — 全折叠或按 `F5` 隐藏了离线 — 取第一 / 最后一行。此前该情形下 `End` 会跑到第 0 行,也就是顶部 |
| `F5` | 花名册:只显示在线者;再按 `F5` 显示全部。任意焦点下都可用 — 该键在输入与搜索分支之前检查,否则它偏偏死在人最想按它的地方。分组标题此时不撒谎:分母按全部成员计算,`(2/3)` 读作「组里三人,一人暂时隐藏」 |
| `F6` | 花名册:一键折叠全部分组;再按 `F6` 全部展开 |
| `Left` / `Right` / `Enter`(光标在分组标题上) | `Left` 折叠该组,`Right` 展开,`Enter` 切换;光标留在标题上(折叠 — 就留在上面,展开 — 跳到组内第一个联系人)。在联系人身上这些键不是分组键:`Enter` 照旧开聊,`Left`/`Right` 过自己的日子。从标题出发的导航(`Down` / `Up` / `Home`)也过自己的日子 — 否则从折叠的段落就没法往下走了 |
| `PageUp` / `PageDown` | 聊天翻页 — 按聊天面板高度(`chat_inner.height`),不是固定行数:带折行的历史上「10 行」时而是半屏时而两屏,而且没有上限还会把窗口推进空屏幕。`PageUp` 顶到上边界时顺带加载归档下一页。这个手势到底是什么,由 `ui.keys.page` 决定:翻页、输入历史、切标签页、光标或什么都不干 — 四种变体都由同一个 `run_scroll_action`(`src/app/scroll.rs`)执行,也就是服务滚轮的那个 |
| `Ctrl+PageUp` / `Ctrl+PageDown` | 上一个 / 下一个缓冲区 — 与 `Alt+p` / `Alt+n` 相同 |
| `Home` / `End` | 跳到缓冲区开头 / 结尾;`Home` 顺带加载归档下一页 |
| `Ctrl+F` | 缓冲区搜索;Esc 退出,Enter 下一个命中 |
| `Alt+n` / `Alt+p` | 下一个 / 上一个缓冲区(不考虑未读) |
| `Tab` / `Shift+Tab` | 按斜杠、nick、JID 补全 — 多行粘贴时只补光标所在行;唯一候选直接补全,fzf 窗口只在多候选时出现。候选多于可见行时(补全窗最大高度 9)— 列表可翻页:`Up`/`Down` 步,`PageUp`/`PageDown` 页,`Home`/`End` 首/尾,光标始终留在可见区,标题补出窗口信息:`Complete (100/100 · 0-9)`。2026-12-22 之前窗口偏移是结构体字段且无人读取:`/mood ` 显示约 100 种心情的前 9 个,光标爬到下边缘之外,而 `PageUp`/`PageDown`/`Home`/`End`(窗口里空着的键)漏进聊天分支 — 连窗口带已输入的过滤器一起关掉并去滚聊天记录。`/upload` 和 `/ibb` 的文件参数上方,同一个窗口显示目录内容:目录在前带斜杠,`Enter` 走进去,过滤器仍是同一套子序列匹配,只是读文件名而非路径:`/upload /tmp/2026/sho` 会找到 `shop.png`,但不找路径里蹭上「sho」几个字母的 `notes.txt`(`src/filepick.rs`,偏移由 `CompletionPopup::filter_from` 决定) |
| `Menu` / `F10` | 选中行上方的上下文菜单:花名册联系人、群成员(`FocusTarget::Occupants`),焦点在输入框时 — 最新一条**可见**消息上方(`open_context_menu_here` → `last_message_row`;此前锚点是第一条可见消息,菜单在时间线的另一头打开)。锚点按渲染所用同一花名册窗口计算(`roster_offset.min(total-1)`、`list_row_index`)— 否则菜单就不在选中行上方,而差出一两行 |
| `Esc` | 关闭上下文菜单 |
| 左键点花名册联系人 | 与该联系人开聊 — 与 `/target` 同路(`get_or_create_chat` + `activate_buffer`)。2026-12-09 之前点击只改收件人:打开的对话还是旧的,而发出去的消息的回声活在另一个标签页 |
| 左键点花名册分组标题 | 折叠/展开分组 — 与光标在标题上按 `Left`/`Right`/`Enter` 同一手势。鼠标走在渲染与导航所用的同一批行上(`roster_rows`),否则标题就只有键盘能碰:想点开折叠的段落把它展开是不可能的。此时收件人不变 — 标题不是人的地址 |
| 右键 | **按光标下对象**开上下文菜单:统一命中测试 `menu_subject` 判定点下是什么 — 时间线行、花名册联系人、分组标题、群成员或空白 — `menu_items` 只返回该对象的条目(`Copy text` / `Copy raw` / `Reply to …` / `Quote`,链接上方加 `Copy link` + `Open <主机>`,地址上方 `Copy JID`,房间别人的行上方 `Mention @nick` / `Search in room` / `Copy nick`,联系人上方 `Open chat` / `Copy name` / `Copy JID` / `Close tab` / `Remove from roster…`,标题上方 `Collapse/Expand group`,词典不认识的词上方 `Suggest fixes` / `Add to dictionary`)。空列表 = 菜单不开:2026-12-22 之前菜单对任何点击都是**五个无条件**条目,而房间行上方的「Reply」回答「No recipient under the cursor — recipient unchanged」— 拒绝是常态不是例外。`Up`/`Down`/`Enter` 导航。Quote 把引文插成独立一行(前后各换行,草稿保留),Reply 把**被点击行的作者**设为收件人 — 房间里 `room/nick`(XEP-0045 §7.5),1-对-1 则光标下 JID → 该行发送者 → 缓冲区对话者(不带 `@` 的 nick 不算地址:`xmpp_parsers` 把 `alice` 读成域名,stanza 会发去名叫 `alice` 的域)。菜单宽度跟着标签走(`menu_width`,22–30 列),点击命中测试用的就是画边框的那个 `menu_rect` |
| 滚轮 | 滚动(`ui.mouse.scroll_lines`,默认 3)。在补全 fzf 窗上方 — 翻候选(光标跟着轮走,窗口下的聊天原地不动),在花名册/成员列表上方 — 各自的列表,在聊天上方 — **任何焦点下都是时间线**(`ui.keys.wheel`)。自 2026-12-24 该手势不再被输入历史劫持:前一次倒手(2026-12-23,回应 tmux 抱怨 — 没开 `mouse` 的 tmux 里滚轮变成方向键)把人从归档里抢走 — 轮在滚,草稿却被已发送的内容顶掉。输入历史闲逛搬去了 `Ctrl+滚轮`(`ui.keys.ctrl_wheel`,crossterm 在鼠标事件里带修饰键),↑/↓ 也仍然保留;tmux 的活口是 `ui.keys.up = "chat"`,而不是默认行为。Tab 窗口依旧优先于时间线,而 `Home`/`End` 永远不归输入框管 |

花名册视图 — 折叠的段落和 `F5` 模式 — 熬得过重启:值躺在 `app_state`
表里,与状态和心情同一张表,因此没有迁移一说。写入发生在按下那一刻,
不是退出时:`save_state` 无论崩溃还是信号都不被调用,而花名册视图丢得
最心疼 — 折叠的段落可从命令历史里找不回来。

单独且重要:**键盘的 `Ctrl+C` 不会终止客户端**。终端在 raw
mode,该键不产生 `SIGINT` — `Ctrl+C` 作为普通字符进入输入框。常规退出是
空行上的 `q` 或 `/quit`;两者都把终端恢复到原始状态。`/quit` 是**请求**
循环收尾(`App::quit_requested`),不是 `process::exit` 硬死:2026-12-09
之前它绕过 `TerminalGuard`,把 shell 留在 raw mode 和 alternate screen。

外部信号有人管:`SIGTERM`、`SIGHUP` 和 `SIGINT` 表现得像 `q`
— 客户端发 `Disconnect`、退出循环、把终端恢复原状(raw mode、alternate
screen、mouse capture、kitty 标志、bracketed paste、focus
events)。在真 pty 下验证过:日志有 `INFO SIGTERM received, exiting`,
进程以状态 0 退出。此前 `SIGTERM` 会把终端留在 alternate screen 直到
`reset`;同一补丁还堵上启动失败的窟窿(`enable_raw_mode` 出错时 —
屏幕已被夺走且不归还)。
---

### Slash 命令

`/bookmark`、`/bookmarks`、`/clear`、`/close`、`/config`、`/copy`、`/ft`、
`/help`、`/join`、`/lang`、`/leave`、`/mam`、`/memory`、`/mood`、`/msg`、`/muc`、
`/nick`、`/notify`、`/open`、`/ox`、`/occupants`、`/quit`、`/rawxml`、`/roster`、
`/say`、`/search`、`/status`、`/target`、`/theme`、`/topic`、`/whois` —
31 条命令;别名 `/h`、`/q`、`/o`、`/who`。
完整清单 — 客户端内的 `/help` 和 `docs/USAGE.zh-CN.md` 里的表格。
需要参数的命令缺参时打印自己的 usage 行(`/say <text>`),而不是「Unknown」:
`/help` 与 Tab 补全出自同一列表(`COMMAND_HELP`,别名在
`COMMAND_ALIASES`),且有守卫把它与 dispatcher 分支对账。
计划内该没的不多不少:`/connect`、`/disconnect`、
`/room`、`/prio`、`/block`、`/info`、`/xml`、
`/binds`、`/secrets`、`/alias`、`/history`、`/save`、
`/last` — 没有。

> **`/rawxml` — 自 2026-12-20**(`⚙`):`on`/`off`/无参数(切换)。
> 打开后每颗**入站** stanza 一行进 `⚙` 标签页 — stanza 在解析之后被重新
> 序列化回 XML,所以那是 stanza 的内容,不是 socket 转储。出站不写。

> **`/notify` — 自 2026-12-21**:`on`/`off`/无参数(切换),
> 初始状态由 `[ui.notifications].enabled` 给出。OSC 777 toast 只在终端
> 失焦时出现。房间默认只对被点名才弹 toast — 被该房间服务器确认过的 nick
> (worker 经 code 110 的回声发布它,`XmppEvent::RoomNick`;自 2026-12-21
> `/nick` 也会改变它),或 `@all`/`@here`;`muc = "all"` 恢复每条都弹的
> 旧模式 — 在活跃房间里那意味着推送轰炸。

> **现实(2026-12-21,`src/app/commands.rs`)。** 房间命令收进一个分节:
> `/muc <join|leave|nick|topic|occupants|bookmark|bookmarks>` — 按 `/mam`
> 的样板,目录里占一行。前缀自己没有实现:它调用与裸写法相同的分支,而守卫
> 比对的不是「该走的 stanza 走了没」,而是整个快照 — 已发送的 stanza 和所有
> 缓冲区的所有行。房间内部裸写法仍是主路:`/nick`、`/topic`、`/occupants`
> 和无参数的 `/leave` 不带前缀就能用;前缀用于按名字把命令指派给房间时
> (`/muc leave room@conf.test`)。裸 `/muc` 打印目录里的 usage,未知子命令
> 点名拒绝,不溜进公共 dispatcher。顺带 `/occupants <room>` 不再撒谎:参数
> 此前被无声忽略、画的是活动标签页的成员 — 现在读的是点名的房间,标题和
> 拒绝里报的也是它,而解析不了的地址和私聊得到拒绝,不是别人的列表。测试
> `test_muc_prefix_does_exactly_what_the_bare_verb_does`,
> `test_muc_without_a_subcommand_lists_them`,
> `test_an_unknown_muc_subcommand_is_refused_by_name`,
> `test_every_subcommand_named_in_the_muc_usage_is_dispatched`,
> `test_occupants_of_a_named_room_reads_that_room`,
> `test_occupants_refuses_a_room_argument_that_is_not_a_jid`,
> `test_occupants_of_a_personal_jid_says_it_is_not_a_room`。前缀后的 Tab
> 补全与裸写法后完全一致:`/muc ` 列出子命令(列表只有一个 —
> `MUC_SUBCOMMANDS`,分支和拒绝消息共用),`/muc join ` 补全房间
> (`test_find_candidates_muc_prefix_offers_subcommands`,
> `test_find_candidates_muc_subcommand_offers_rooms`)。

> **现实(2026-12-21,`src/app/commands.rs`、`src/xmpp/mod.rs`、
> `src/xep_0402.rs`)。** `/nick <nick>` 真正修改我们在房间里的 nick
> (XEP-0045 §7.6):向 `room@conf/新nick` 发普通 availability presence,
> 不带 `<x xmlns='muc'/>` — `nick_change_presence`(带 payload 时服务会把它
> 读成进房而不是改名)。此前压根没有这条命令:nick 在 `/join` 时发一次,
> 并在服务器回应之前就按「已发出 stanza」宣布归我们。
> 我们在房间里叫什么,由服务回声说了算 — code `110`(XEP-0045 §7.2.2),
> 所以 `XmppEvent::RoomNick` 从飘来的 `presence` 发布,而不是从发出的命令:
> 服务沉默的修正(`110` + `210`)现在既是我们的 nick,也是我们被点名 toast
> 的依据。`conflict` 拒绝不再是死路:worker 自己尝试 `nick2`、`nick3` …
> (不超过 `NICK_RETRY_LIMIT` 次),后缀接在阶梯的根部而不是最后一个被拒的
> 名字上,而 `⚠ Nick '…' refused — conflict, retrying as '…'`
> 写进房间缓冲区而不是 status。`not-acceptable` 原因(nick 被 affiliation
> 锁死)得不到重试 — 服务会用同样姿态拒绝任何别的名字。我们还不在房间里时,
> 重试就是重新进房(§7.2.1),不是改 nick。被确认的 nick 也整体写回
> XEP-0402 书签,不丢 `name`/`password`/`autojoin` — 否则 `autojoin` 在
> 重连时会退回旧名;没有书签的房间不会为改 nick 而被硬塞 — 那里新名字活到
> 退出为止。靠 `303` 改名的邻居,成员列表现在原地改名,而不是删掉再放回
> 末尾。测试 `test_cmd_nick_reaches_the_connection`,
> `test_nick_change_presence_carries_no_muc_payload`,
> `test_the_self_presence_with_110_publishes_our_nick`,
> `test_a_nick_modified_by_the_service_is_the_one_we_adopt`,
> `test_the_retry_ladder_appends_to_the_original_nick`,
> `test_a_locked_roomnick_gets_no_retry`,
> `test_the_accepted_nick_rewrites_the_bookmark_whole`,
> `test_a_renamed_occupant_keeps_his_place_in_the_list`。

> **现实(2026-12-09,`src/tui.rs`)。** `/topic <文本>` 终于做了它字面上
> 做的事:XEP-0045 §8.1 的 stanza — `<message to='room@conf'
> type='groupchat'><subject/></message>`(`room_topic_message` →
> `send_room_topic`)。此前这条命令什么都不发:主题写进本地缓冲区标题并带
> ` 📋` 前缀,房间看不见,而别人发来的 `<subject/>` 无人解析 — 换主题谁都
> 看不见。现在入站主题在房间缓冲区打印为
> `*** nick changed the topic to: …` 行,私聊里命令诚实地拒绝(「Not a MUC
> room」),缺参数则打印 usage(`test_cmd_topic_reaches_the_connection`,
> `test_extract_room_topic_reads_the_subject`)。

> **现实(2026-12-09,`src/tui.rs`、`src/xmpp.rs`)。** 在房间里敲下的
> 话到不了房间:`send_message` 用 `Message::new` 拼 stanza,那是
> `type='chat'` — 而 XEP-0045 §7.4 要求 `type='groupchat'`,因为落到房间裸
> JID 的 `chat` 就是发给房间本身的私信。自己的那行此刻立在日志里(本地回声
> 在发送前写),话看起来送到了。现在 stanza 类型跟着会话走:
> `conversation_is_a_room`(缓冲区是 `Muc` + 裸地址)→ `groupchat`,
> 其余一切 → `chat`;`room@conf/nick` 保持 `chat` — 那是给成员的悄悄话
> (XEP-0045 §7.5)。stanza 拼装抽成了纯函数
> `body_message`。测试 `test_a_body_typed_in_a_room_tab_leaves_as_groupchat`,
> `test_a_body_stanza_for_a_room_is_a_groupchat_stanza`。服务反射回来的
> 自己的话(XEP-0045 §7.4 会把 stanza 退回作者,且带着作者的 nick)由房间
> 分支跳过:`room_message_is_new` 在入库前拿 stanza id 与历史核对,认出发送时
> 发放的 id — `test_the_rooms_own_replica_is_not_shown_twice`。
>
> 给房间成员的悄悄话(XEP-0045 §7.5)自 2026-12-10 起住在自己的
> 标签页:从 `room@conf/nick` 飘来的 `chat` 按完整 JID 作键
> (`conversation_key`),而不是房间的裸地址 — 此前那句话躺在公共
> transcript 里,而从房间标签页回的一句话以 `groupchat` 发出、广播给了所有人。
> 普通联系人的 resource 照旧折进裸 JID
> (`test_a_contacts_resource_still_shares_one_conversation`)。

> **现实(2026-12-09,`src/tui.rs`、`src/xmpp.rs`)。** 能当收件人的只有
> 能解析成 JID 的东西 — 而且这发生在答复人**之前**。`/target`、`/join`、
> `/leave` 先解析地址、打印拒绝原因。此前校验只在发送那一刻活着:`/target
> https://example.org/docs` 悄悄把链接变成收件人(下一条消息无处可去),而
> `/join @conf.example` 打印「→ Joining」并开出一个从未连上的房间标签页 —
> XMPP 任务解不了 `room/nick`,什么都没做且一声不吭
> (`test_cmd_target_refuses_a_non_jid`,
> `test_cmd_join_refuses_a_room_that_is_not_a_jid`)。
