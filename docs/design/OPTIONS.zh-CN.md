> 语言:**简体中文** | [Русский](OPTIONS.md)

# 配置选项地图

按代码现状的真实配置 API。事实来源是 `src/config.rs`;所有「键被读取 /
不被读取」的论断都经过对 `src/` 的 grep 与在同一份示例上运行二进制验证
(见「示例的检验」)。

另见:[`CLIENT.zh-CN.md`](CLIENT.zh-CN.md) §4(设计原则)、
[`THEMES.zh-CN.md`](THEMES.zh-CN.md)(颜色角色)、
[`../../README.zh-CN.md`](../../README.zh-CN.md)(快速开始)。

---

## 1. 配置在哪、怎么启动

| 什么 | 值 |
|---|---|
| 配置路径 | `$XDG_CONFIG_HOME/xmpp-tui/config.toml`,否则 `$HOME/.config/xmpp-tui/config.toml`(`config::config_path`) |
| 配置键 | `--config <PATH>`, `-c <PATH>` |
| 日志级别 | `--log-level <FILTER>`,否则 `RUST_LOG`,否则 `info`。语法是完整的 env-filter(`"warn,tokio=trace"`);旗标优先,好让 `--log-level error` 压过留在 profile 里的 `export RUST_LOG=trace`。非法值不弄崩客户端:日志里写 `WARN invalid …, falling back to "info"` 并应用 `info`(`main.rs` 的 `log_filter`) |
| 日志文件 | `$XDG_STATE_HOME/xmpp-tui/xmpp-tui.log`,否则 `$HOME/.local/state/xmpp-tui/xmpp-tui.log`。以 **append** 打开:日志熬过重启,每个会话以一行 `=== xmpp-tui <версия> pid <pid> ===` 开始。没有轮转 — `tracing-appender` 曾在依赖里,但没有任何模块调用它,2026-12-09 已从 `Cargo.toml` 删除;日志体积只朝上长,得手工清 |
| 历史数据库 | `$XDG_CONFIG_HOME/xmpp-tui/<jid>/history.db`(`history::History::open_for`)— **注意:在 config 目录里,不在 data/state**。子目录以账号的 bare JID 命名:见 §1.2 |
| Builtin 密钥 | `$XDG_DATA_HOME/xmpp-tui/secrets.enc`,否则 `$HOME/.local/share/xmpp-tui/secrets.enc`。文件以权限 `0600` 写(`secret.rs` 的 `write_private`),已存在的更宽权限文件在第一次保存时被修好。所有账号共用:存的是**主机**的密码 |
| OpenPGP 密钥 | `$XDG_CONFIG_HOME/xmpp-tui/<jid>/openpgp/`(`paths::openpgp_dir`):`secret.key` + `public.key`。私钥**无口令**存放,因此用同一个 `write_private` 写 `0600`,而从前一版构建留下的文件(`0644`)在存储第一次打开时被收窄(`tighten_private`,从 `OxManager::load_keys` 调用) |
| OMEMO 密钥 | `$XDG_CONFIG_HOME/xmpp-tui/<jid>/omemo/`(`paths::omemo_dir`)— XEP-0384 模块尚未接入连接,但路径已经是账号级的 |
| 控制套接字 | `$XDG_DATA_HOME/xmpp-tui/<jid>/socket`(`control::default_socket_path_for`) |
| 用户词典 | `$XDG_DATA_HOME/xmpp-tui/dictionary.aff`(`spell::SpellChecker::new`)。共用:语言词典不区分账号 |

如果配置没找到 — 客户端打印提示并以代码 1 退出,不 panic。

### 1.1. 所有路径的 XDG 规则(2026-12-09)

上面八条路径全部由同一个辅助函数构造 — `xdg_dir`(`src/lib.rs`),
日志经由它的纯净孪生 `xdg_dir_from`;两者都遵守规范:变量只有**非空**时
才决定路径(«if it is either not set or empty, a default equal to
`$HOME/…` should be used»)。

在此之前每条路径都做 `env::var(..).is_ok()`,即把空变量当作已设置,而
`PathBuf::from("")` 与相对路径拼接。实践中 `XDG_CONFIG_HOME=`(shell
profile、systemd user-unit 的 `Environment=`、镜像里的 `ENV
XDG_DATA_HOME=`)意味着客户端在**启动目录里**建
`xmpp-tui/history.db`、`xmpp-tui/secrets.enc`、`xmpp-tui/openpgp/`、
`xmpp-tui/socket`、`xmpp-tui/dictionary.aff` 和 `xmpp-tui/xmpp-tui.log`:
历史与密钥在下次从别的目录启动时「消失」,而 OpenPGP 密钥重新生成 —
身份从零开始。

如果 `$XDG_*` 和 `$HOME` 都没设置,路径根本不作构造:`config_path`、
`History::open_for` / `OxManager::open_for` / `BuiltinStore::open`
以清楚的错误拒绝,控制套接字不启动(`WARN` 进日志),用户词典只活在内存
里。任何条件下辅助函数都不返回相对路径。由
`test_xdg_dir_from_rules` 与
`test_xdg_dir_treats_an_empty_variable_as_unset`(`src/lib.rs`)加上每条
路径各一个测试(`config`、`history`、`secret`、`openpgp`、`spell`、
`control`、`main.rs` 里的 `log_dir`)以及
`test_пустой_xdg_config_home_не_делает_папку_аккаунта_относительной`
(`src/paths.rs`,顺带检查 OMEMO 路径)验证。

从前 `omemo_dir`(`src/omemo.rs`)是例外:它按旧方式读变量,且没有
`$HOME` 时返回相对路径。2026-12-22 起它没了 — OMEMO 路径由
`paths::omemo_dir` 构造,没有基准就拒绝构造,而 `OmemoManager::open_for`
在这种情况下报错,而不是在启动目录里建目录。

### 1.2. 按账号分目录(2026-12-22)

只要一切都挤在 `xmpp-tui/` 一个袋子里,两个用不同账号启动的客户端就以
三种方式互相妨碍。

1. **一个数据库大家用。** 历史取样按 `jid_remote` 过滤,而两个账号可能有
   共同的联系人或房间:第二个客户端显示第一个的通信,连同它的发出消息。
   `app_state`(最后的状态、roster 视图)根本不区分账号 — 最后写入者赢。
2. **一个控制套接字。** 第二个客户端诚实地拒绝夺取活的套接字
   (`control::socket_is_live`),落得没有控制通道:
   `echo '/say …' | socat - …` 在两个进程里只有一边能用。
3. **一个 OpenPGP 档案。** 两个配置都开了 OX 时,以第二个账号名义发出的
   消息用第一个的密钥签名。

2026-12-22 起,历史数据库、OpenPGP/OMEMO 密钥和套接字住在以账号命名的
子目录里,三桩祸事一并消失。目录名是裸 bare JID,经
`paths::account_dir_name`:`/`、`\`、`%`、NUL 与前导点被
percent-编码(`/../x@h` → `%2E%2E%2Fx@h` 之类),因此配置里的畸形 JID
不会把数据库带出 `xmpp-tui/`。编码是单射的(`a/b@h` 和 `a%2Fb@h` 是不同
目录),而超过 200 字节的名字折叠成前缀加它的 64 位 FNV-1a,好让两个有
共同前缀的 JID 不落进同一个目录。空 JID 根本不获得目录 — 客户端拒绝,
而不是编一个 `default` 名字。

故意没有迁移。旧的 `$XDG_CONFIG_HOME/xmpp-tui/history.db` 原封不动留在
盘上,任何模式下都不再被打开;第一次启动一个还没有自己数据库、而公共
数据库存在的账号时,日志里落一条带两个路径的 `WARN` — 默默「弄丢」历史
比请人自己搬更糟。搬迁是一条 `sqlite3` 指令(
`ATTACH` 新数据库 + 按所需 `jid_local` 的 `INSERT … SELECT`),它被有意
留在手工范畴。

值得知道的副作用:`tls_pins` 和 `stream_state` 住在同一个数据库里,因此
随它一起搬家了。为一个主机钉的针,第二个账号看不见(同一主机两个账号时
针要钉两次);Stream Management 状态本来就以账号为键,那里实质没变。

共用的有日志(`xmpp-tui.log`)、`secrets.enc` 和
`dictionary.aff`:密钥存**主机**的密码而非账号的,词典不区分账号语言,
而一个进程的日志比六份好读。

---

## 2. Strict 校验

全部 11 个配置结构都标了 `#[serde(deny_unknown_fields)]`。未知键是
**启动致命错误**,不是警告:

```
0: Config parse error in "/tmp/doc4.toml": TOML parse error at line 2, column 1
     |
   2 | id               = "priv"
     | ^^
     unknown field `id`, expected one of `jid`, `password_command`, `resource`,
     `nick`, `network`, `mam`, `openpgp`
```

**没有** Levenshtein 提示 — serde 原样列出合法字段。早期设计里关于
「Levenshtein 提示」的说法从未实现。

---

## 3. 根

```toml
[ui]       # необязателен
[control]  # необязателен
[secrets]  # необязателен
[[account]] # массив; минимум один, иначе ошибка «No accounts in config»
```

没有更多字段了:模式里**不存在** `[history]`、`[keys]`、`[events]`
段 — 它们内部的任何键都让启动崩掉。

---

## 4. `[ui]`

| 键 | 类型 | 默认 | 状态 |
|---|---|---|---|
| `roster_width` | `u16` | `26` | 2026-12-09 起被读取(`App::roster_width()`);值被夹进 `10..=60` — 否则 `0` 或 `500` 要么吞掉花名册,要么不给聊天留列。由像素测试 `test_roster_width_reaches_screen` 验证 |
| `theme` | `String` | `"edge"` | 被读取;未知名字 → warn + 回落 `edge`。从选定调色板活到屏幕的是 22 色中的 19 个和全部 3 个修饰符 — [`THEMES.zh-CN.md`](THEMES.zh-CN.md) |
| `language` | `String` | `"auto"` | 2026-12-24 起被读取(`src/i18n.rs`、`main.rs`)。`auto` — 取自环境的语言:`LANGUAGE`、`LC_ALL`、`LC_MESSAGES`、`LANG` 按 GNU gettext 顺序,值按代码前缀识别(`ru_RU.UTF-8` → `ru`),`C`/`POSIX` 保留源语言。否则是编进二进制的语言代码:`ru`(源语言)、`en`、`zh`;目录 — `include_str!` 内嵌的 gettext `.po`,带自家标题里的复数公式。未知代码 → warn + 源语言。未翻译的短语以源语言打印,因此翻译可以是有意识地不完整。运行时用 `/lang` 改,但熬不过重启 — 启动后这个值再次说了算 |
| `send_mood` | `bool` | `false` | 被读取(出站里的 `XEP-0107`) |
| `strangers_tab` | `bool` | `true` | 2026-12-23 起被读取:来自花名册之外地址的实时私聊不建聊天标签,而是攒进 `? Strangers` 标签(`src/strangers.rs`、`App::park_stranger`)。规则管不到的:自己的副本(carbons)、档案铺底(带 `<delay/>` 的 station)、聊天已打开的地址(`/open`、`/target`、点列表行);服务器还没答花名册请求时规则沉默 — 空联系人列表还不等于「没有联系人」;而空的 roster result 算作应答,没有联系人的账号因此获得该规则。标签随第一个陌生人出现、列表清空时消失;未读计数数的是对话者而非台词。`false` — 旧秩序:每个来件地址一个聊天标签 |
| `tab_bar.enabled` | `bool` | `true` | 被读取;tab bar 只在 >1 个缓冲时显示 |
| `mouse.enabled` | `bool` | `true` | 被读取:`run_tui` 把它搬进 `TerminalCapabilities::mouse_capture`;`false` 时 `?1000h…?1006h` 根本不发送 |
| `mouse.scroll_lines` | `u16` | `3` | 被读取;应用时 `max(1)`。滚轮和 `PageUp`/`PageDown` 的步长由同一个限幅器管 — `scroll_chat`,高度取自块的内高(聊天用 `chat_inner`、花名册用 `roster_inner`),不是「主区减 2」:2026-12-09 起鼠标与渲染的几何活在同一个 `screen_layout`(`Screen`)。对聊天方向由 `ScrollDir` 翻转(那边的 `scroll` 是从新端的偏移),所以向下滚轮在聊天和花名册里把两边往同一边推;从前聊天里方向是反的,而 `PageUp` 完全不限幅,把窗口拖进空屏幕 |
| `keys.wheel` | `ScrollAction` | `"chat"` | **2026-12-24 起实现** — 鼠标滚轮在聊天带上做什么。`chat`(默认)— 时间线,无论焦点在哪;`history` — 输入历史闲逛(tmux 下的活门:没有 `mouse` 时滚轮以方向键形式到达客户端);`buffer` — 切换标签;`caret` 对滚轮无事可做 → 等同 `none`;`none` — 手势什么都不动。在这个设置之前,焦点在输入框时手势被输入历史截走,翻档案的人默默丢了草稿(2026-12-23 的抱怨)。鼠标与键盘共用一个裁决者 — `run_scroll_action`(`src/app/scroll.rs`) |
| `keys.ctrl_wheel` | `ScrollAction` | `"history"` | 按住 Ctrl 的滚轮:输入历史闲逛搬到了这里,此前由滚轮自己执行。crossterm 在鼠标事件里带来修饰键,所以手势在 tmux 和裸 xterm 里都能区分 |
| `keys.page` | `ScrollAction` | `"chat"` | 无修饰的 `PageUp`/`PageDown`;一页 = 聊天面板高度。`Ctrl+PageUp`/`Ctrl+PageDown` — 永远是标签,不受设置覆盖(否则 `Alt+n`/`Alt+p` 就成了换缓冲唯一的一双手) |
| `keys.up` | `ScrollAction` | `"history"` | 焦点在输入框时的 ↑:`history` — 先前发送的,`chat` — 时间线一行,`caret` — 光标在草稿行间移动(没有这个选项的旧 `history` 从多行输入手里夺走了垂直导航),`buffer`、`none`。在花名册和参会者列表上,方向键由按键分发交还给各自面板,而不是这个设置 |
| `keys.down` | `ScrollAction` | `"history"` | ↓,同一套动作列表 |
| `mouse.right_click_menu` | `bool` | `true` | 被读取;右键上下文菜单 |
| `mouse.url_open_cmd` | `Vec<String>` | `[]` | 2026-12-09 起被读取 — 打开链接的 argv:第一个元素是程序,参数里的 `{url}` 被地址替换,没有占位符时地址作为最后一参送达。空(默认)→ `xdg-open`(Linux/其他)或 `open`(macOS)。对聊天里 URL 上的左键和菜单项 `Open <хост>` 都生效;启动失败不吞掉 — `⚠ Cannot open …` 进活动聊天。`url_open_args` + 5 个测试 |
| `spelling.enabled` | `bool` | `false` | 被读取:`true` 时 `main.rs` 创建 `SpellChecker`,`false` 时 — `None`,输入行里根本没有下划线 |
| `spelling.lang` | `String` | `"en_US"` | 被读取;词典缺失时 warn 并且检查默默关闭 |
| `spelling.check_commands` | `bool` | `false` | 被读取:`SpellChecker::check`;`false` 时以 `/` 开头的词标 `Skipped` — 与 JID(含 `@`)和 URL(含 `://`)同样处理 |
| `spelling.custom_dict` | `bool` | `true` | 2026-12-09 起被读取:`true` → 用户词典 `$XDG_DATA_HOME/xmpp-tui/dictionary.aff`(启动时读,`add_word` 时写),`false` → `CustomDict::Off`:文件不读不写,添加的词活到进程结束。2026-12-20 起「`add_word` 时写」— 也指用户路径:词由上下文菜单项 «Add to dictionary» 放进去(`src/ui/mod.rs`),所以 `false` 时添加的词退出后消失 — 这是旗标的承诺,不是缺陷 |
| `notifications.enabled` | `bool` | `true` | 2026-12-21 起被读取:终端不活跃时的 OSC 777-toast(`src/app/event.rs`、`App::personal_notification` / `App::room_notification`)。`false` — 私聊和房间的都沉默,包括点名。运行时用 `/notify` 改 `on\|off` |
| `notifications.muc` | `"mentions"` \| `"all"` | `"mentions"` | 2026-12-21 起被读取:`mentions` — 在房间里只 toast 点名(我们进房用的昵称,或 `@all`/`@here`),`all` — 每一句。键出现之前是 `all`:活跃的房间里那是推送地狱,而默认沉默意味着丢信 — 因此关掉的是 `all` 而不是 `mentions` |
| `input_expand_pct` | `u16` | `30` | 输入框最大高度,占终端高度 %(1–99);输入多行文本时框扩到这个上限 |

> **现实(2026-12-09,`src/spell.rs`;2026-12-20 增补)。**
> `SpellChecker` 的整个表面里,活到应用只有四个方法:`new`
> (`main.rs`)、`is_available` 和 `check_line`(`src/tui.rs` 的
> `update_spell_highlights`)以及 `add_word` — 2026-12-20 起它被上下文菜单项
> «Add to dictionary» 调用(`src/ui/mod.rs`),该菜单项先在光标下找到标为
> `SpellCheckResult::Misspelled` 的词,没有这样的词就出声拒绝。此前
> `add_word` 在 TUI 里**没有人**调用 — 只有测试加词,所以上面那句「写进
> `add_word`」描述的是机制而非用户路径;现在它是用户路径了。
> 「您是不是想说」自动提示依然没有 — 也依然不被白白计算:
> `SpellCheckResult::Misspelled` 是单位,候选要通过
> `SpellChecker::suggestions` 单独索取。2026-12-20 起有人可以显示它们:
> 词典不认识的词上方的菜单项 «Suggest fixes»(且仅当候选非空时),在选择瞬间
> 调 `suggestions` 并把候选打进日志 — 依然是人明确请求才做,不是对行里每个词。
> 从前 `check` 对每个未知词都做 `entry(word).suggest()` — 词典最贵的操作 —
> 而结果的唯一读者 `update_spell_highlights` 只检查「这是错误吗」然后把列表
> 扔掉。高亮重算如今也不为循环的每一个多余回合而做:只在输入行或主题变化时。
> `persists_custom_dict`、`lang`、`disabled` — 测试用 getter。什么都没删:
> `add_word` 和 `suggestions` 自 2026-12-20 已是界面可执行代码(«Add to
> dictionary» 与 «Suggest fixes» 菜单项),仍只是储备的只有 getter,其余由测试
> 托着,而删除 — 是单独的决定。
>
> 行分词(`check_line`)自 2026-12-09 先按空格切,含 `@` 或 `://`
> 的整块作为地址交出去。从前 `@` 和 `:` 坐在逐字符分隔符列表里,所以到达
> `check` 的已经是 `user` / `example` / `org`:上面表格那行「与 JID(含
> `@`)和 URL(含 `://`)同样处理」只对直接调用 `check` 成立,对 TUI
> 路径从不成立 — 它在根上就被切碎了。地址判据现在唯一(`is_address_like`)
> 且为 `check` 与 `check_line` 共用。无协议链接(`example.com/x`)不算地址,
> 照旧按点切 — 区分域名和缩写只有启发式一条路。

段 `[ui.tab_bar]`、`[ui.mouse]`、`[ui.keys]`、`[ui.spelling]`、
`[ui.notifications]` — 是嵌套表,不是 `mouse = true` 这种前缀键。

## 5. `[control]`

| 键 | 类型 | 默认 | 状态 |
|---|---|---|---|
| `enabled` | `bool` | `false` | 被读取 |
| `socket_path` | `String?` | `null` → `$XDG_DATA_HOME/xmpp-tui/<jid>/socket` | 被读取:`control::ControlServer::listen`;套接字以权限 0600 创建,退出不删除。`null` 时路径由 `control::default_socket_path_for` 计算,若它构造不出(既无 `XDG_DATA_HOME` 也无 `HOME`)— 套接字不启动,`WARN` 进日志。按账号名分子目录 — 2026-12-22 起:共用路径时第二个客户端(另一个账号)找到第一个的活套接字并拒绝启动自己的,于是通道在两个进程里只有一边有。该路径上的文件只有在 `control::socket_is_live` 试探连不上时才随 `bind` 清除:活客户端的套接字不被夺取,`listen` 以「占用」拒绝(`ERROR` 进日志)— 否则客户端的第二份会噎死第一份的控制通道(对**同一个**账号仍是如此:一个账号的两个客户端分一个套接字) |

套接字协议是文本 slash 命令:`/say`、`/msg`、`/join`、`/leave`、`/search`、
`/quit`(`/q`、`/exit`)。见 `src/control.rs`。`/quit` 终结整个客户端而不只
连接:XMPP 任务在 `Disconnect` 后不再重启,TUI 循环看到事件通道已关并退出
(2026-12-09 起,`xmpp_task_gone`)。

## 6. `[secrets]`

| 键 | 类型 | 默认 | 状态 |
|---|---|---|---|
| `store` | `String` | `"auto"` | 被读取:`auto` \| `dbus` \| `builtin` \| 其他 =「一个后端都不要」。显式 `builtin` 时打不开存储 — 是启动错误,不是悄悄改走外部命令(2026-12-09 起,与 `dbus` 对称) |
| `builtin_master_command` | `Vec<String>` | `[]` | 被读取,仅对 `builtin`/无 D-Bus 的 `auto`。为空且文件不存在 → builtin 存储**不创建**(`BuiltinOpen::Uninitialized`),2026-12-09 前它被一个遗忘的随机口令加密 |

`store = "auto"` 无 D-Bus 以及 `builtin_master_command = []`
时的行为写在 [`CLIENT.zh-CN.md`](CLIENT.zh-CN.md) §4а — 那里也有
2026-12-09 关闭的首启陷阱的拆解。

### 密钥怎么进 builtin 存储

```sh
printf 'секрет\n' | xmpp-tui secret set xmpp/password
```

值**从 stdin** 读,不从 argv:argv 对任何 `ps` 都可见。键用 `password_command =
["@builtin:<ключ>"]` 期待的同一种语法书写。剥掉恰好一个结尾换行(以及它前面的
`\r`),其余空白都是密码的一部分;空 stdin 是错误,不是空密码。存储由同一节、
同一个 `Secrets::open` 选定,与客户端启动时一致:`store = "dbus"` 时没有
builtin 槽位,子命令直接拒绝,而不是去写一个这种配置下没人会读的
`secrets.enc`。子命令的 `--config` 与客户端同权 —
否则会往一个容器里写、从另一个里读。

2026-12-10 前没有子命令:`Secrets::builtin_set`
在客户端里没有任何地方被调用,而 `store = "builtin"` 连同
`@builtin:…` 是有得读、没得造 — 容器格式(`XMPPTUI1` + Argon2id +
AES-256-GCM)对外部工具不可用。

## 7. `[[account]]`

必填字段:`jid`、`password_command`。**模式里没有 `id`、`priority`、
`priority_away`、`password`、`pgp_passphrase` 这些字段。**

| 键 | 类型 | 默认 | 状态 |
|---|---|---|---|
| `jid` | `String` | —(必填) | 被读取 |
| `password_command` | `Vec<String>` | —(必填) | 被读取;含 `@` 的单元素 → `SecretRef`,否则是 argv 命令。返回码为零而 stdout 为空 =「没有这个密钥」,不是空密码(2026-12-10 起):启动以「Password resolved to empty value」坠落,而不是拿着空串去走 SASL |
| `resource` | `String?` | `null` | 被读取:填进连接 JID(`connection_jid`),而 `tokio-xmpp` 从它取 resource 用于 `<bind/>`(`stanzastream/negotiation.rs`)。没有它则服务器选 resource。非法 resource — 是启动错误,不是「服务器替你选」;启动日志打印完整 JID,所以 resource 看得见 |
| `nick` | `String?` | `null` | 被读取:进房间的默认昵称。解析顺序 — `resolve_muc_nick`:在 `/join <room> <nick>` 里点名 → 该房间书签的 `nick`(XEP-0402,`BookmarkEngine::nick_for`:空或纯空格 = 未设置)→ `account.nick`(空或纯空格 = 未设置)→ 账号的 login,即 `jid` 的 local 部分(`jid_localpart`:`sss@host/laptop` → `sss`;裸域名和 `@host` 给不出 local 部分)→ `DEFAULT_MUC_NICK` = `xmpp-tui`。把 login 提为昵称,是因为房间里的 `xmpp-tui` 读起来像机器人,而 login 是联系人认识的那个人的名字。书签刻意排在 `account.nick` 之上:它只管一个房间、由用户本人填(`/bookmark <room> --nick N`),而这个键一次管所有房间。按书签自动进房(XEP-0402)从前不无脑填字面量,现在 `handle_bookmark_iq_result` 和 `handle_bookmark_pep_event` 把 `bm.nick` 交给 `resolve_muc_nick(None, …)`(作为第二个实参,绕开书签引擎:昵称已从 `handle_items` 到达,那里经 `&mut self` 够不到引擎),即自动进房仍带书签昵称,但书签昵称为空时取 `account.nick`/login,而不是 `xmpp-tui`。2026-12-09 前这个键没人读:TUI 和控制套接字都填字面量 `xmpp-tui`,于是无论 `nick` 为何客户端都以它进房(`test_the_join_nick_prefers_the_command_then_the_config`、`test_ник_комнаты_берётся_из_локал_части_когда_ник_не_задан`、`test_ник_закладки_важнее_ника_аккаунта_но_не_важнее_команды`、`test_доменный_jid_без_локал_части_не_рождает_пустой_ник`、`test_локал_часть_срезается_и_не_несёт_ни_ресурса_ни_хоста`、`test_join_without_a_nick_defers_to_the_account`) |
| `network.server` | `String?` | `null` | 被读取:代替 SRV 查询的主机(`DnsConfig::NoSrv`);没有它 — JID 域名的 `_xmpp-client._tcp` |
| `network.port` | `u16?` | `null` | 被读取:与 `server` 一起 — 连接端口,没有 `server` — SRV 失败时的 fallback 端口;默认 5222 |
| `network.tls` | `"required"`\|`"opportunistic"`\|`"disabled"` | `"required"` | 被读取:`required`/`opportunistic` → `Client::new_starttls`,`disabled` → `Client::new_plaintext`(为此 `Cargo.toml` 开了 `insecure-tcp` 特性)。关于 `opportunistic` 的保留意见见下 |
| `network.tls_pins` | `[String]` | `[]` | 被读取:服务器证书的 SHA-256 指纹,格式 `sha256:<base64>`。若非空,客户端用 `PinnedStartTlsConnector` 代替标准 `StartTlsServerConnector` — 在常规信任链之后,TLS 握手再校验 end-entity 证书的指纹。与任一指纹不符即断连 |
| `network.tls_tofu` | `bool` | `false` | 被读取:Trust On First Use — 首次连接自动记住服务器证书指纹,后续连接校验。仅当 `tls_pins` 为空且 `tls != "disabled"` 时生效 |
| `mam.enabled` | `bool` | `true` | 被读取 |
| `mam.max_stanzas` | `u32` | `1000` | 被读取;进 RSM `<set><max>`,`0` = 干脆没有 `<set/>`。这是**一页**的尺寸,不是铺底的封顶:`MamEngine` 正是按它行走 — 沿 `<first>` 向后,沿 `<after>` 向前。2026-12-21 起值也抵达引擎(`MamEngine::apply_user_config`,从 `run_tui` 调用);此前引擎带着硬编码的 `page_size: 50` 构造,而「引擎按它行走」整句话描述的是意图不是代码 — 值只在一个地方被读,`request_mam_for_jid`。房间的初始铺底如今引擎也不驱动:它到第一页为止,而 2026-12-20 起这个断口会在 Status 里点名([`CLIENT.zh-CN.md`](CLIENT.zh-CN.md) §3.3) |
| `mam.since` | `String?` | `null` | 被读取:XEP-0082 日期,**覆盖**计算出的 backfill 边界。空/解析不出 — warning 与重新计算,而不是关掉 MAM。格式 — 完整的 RFC 3339 date-time(`parse_xep0082_stamp`,它同样读 `<delay stamp/>` 和 MAM 档案日期,也用它书写边界):时区**必填**,标准两种形态都收 —「Z」和数字偏移(`+03:00`),小数秒任意长度。裸日期(`2020-01-01`)和无时区的时间 — `None`,即 warning 与重新计算 |
| `mam.overlap_minutes` | `u32` | `30` | 被读取:从历史里 `MAX(timestamp)` **提前**多少分钟开始补档(`mam_start`)。防的是在窗口边界那一刻才送达服务器的 stanza;SM-resume 不可用,所以这是不丢它们的唯一办法。边界上夹到「现在」,下夹到 2010-01-01,且地板永不晚于天花板:时钟早于 2010 年时窗口从「现在」起算,而不是 panic(CLIENT.md §3.3) |
| `mam.log_muc` | `bool` | `false` | 被读取:房间消息是否写进历史(`stores_in_history`)。不影响显示 — 只管写库 |
| `mam.min_messages` | `u32` | `0` | 被读取:滚动触发 MAM 补档时要凑够的最少消息数(`try_auto_load_more`)。`0` = 一捆,不做窗口扩展 |
| `openpgp.enabled` | `bool` | `false` | 被读取(`XEP-0373`) |
| `openpgp.auto_publish` | `bool` | `false` | 被读取 — 连接时经 PEP 发布密钥 |
| `openpgp.encrypt` | `String` | `"off"` | 1-对-1 出站加密(XEP-0373):`"off"` — 只签名;`"auto"` — 知道对话者密钥时加密,否则明文(每联系人提示一次);`"always"` — 没有密钥消息根本发不出去。房间里的任何话在任何模式下都不加密 — 只有签名 |

模式里**已无 `[account.auth]` 和 `[account.sm]` 段**(曾有
`auth.sasl_mechanisms`、`sm.enabled`、`sm.max_resume_time`)。它们无从
遵守:SASL 机制顺序焊在 `tokio-xmpp` 里(`client/login.rs`:SCRAM-SHA-256 →
SCRAM-SHA-1 → PLAIN → ANONYMOUS,而「允许列表」是*服务器*送来的,没有东西
可过滤),SM 在 `stanzastream/stream_management.rs` 里自动协商,而
`max_resume_time` 是服务器 `<enabled/>` 的属性,不是客户端的意愿。在
`deny_unknown_fields` 之下,索要它们的配置在启动时以
`unknown field \`auth\`` 坠落,而不是装模作样。

`network.tls = "opportunistic"` 在物理上与 `"required"` 无法区分:
`StartTlsServerConnector::connect` 在服务器没提出 STARTTLS 时返回
`ProtocolError::NoTls` — 协议栈没有明文下滑的退路。客户端不为此保密,往
状态缓冲写一行 `tls="opportunistic" is served as "required": no plaintext
fallback`。`"disabled"` 对称地警告登录与通信以明文进行。

账号的嵌套段名**不带账号名**:`[account.network]`、`[account.mam]`、
`[account.openpgp]`;`[account.auth]` 和 `[account.sm]` — 是模式错误。
早期设计里的 `[account.priv.auth]` variant 更是错误(`id` 也早已没有)。
配置里多个账号能解析,但客户端只与**第一个**工作。

---

## 8. 完整的合法示例

```toml
[ui]
theme = "edge"
language = "auto"                       # auto = язык из окружения (LANGUAGE, LC_ALL, LC_MESSAGES, LANG); иначе код собранного каталога — ru / en / zh
send_mood = false
strangers_tab = true                    # живые сообщения от адресов вне ростера копить во вкладке `? Strangers`, а не заводить под каждого чат (false = прежний порядок)
roster_width = 26                      # ширина ростера в символах, зажимается в 10..=60
show_dates = true
date_format = "time"
history_auto_load_minutes = 0
history_gap_fill_days = 7              # порог пустоты в загруженной ленте (дни; 0 = отключено): активация буфера спрашивает сервер о пустом промежутке между соседними загруженными строками
history_gap_fill_step_days = 1         # размер куска обхода (дни); обход длиннее 30 шагов расширяет их сам, RSM-пагинация внутри куска сохраняет всё его содержимое
render_idle_ms = 200                   # минимальный интервал рендера в простое (мс)
max_buffer_lines = 2000                # макс. строк в буфере чата; снизу режем старые, назад лента растёт до 4× лимита, чтобы не есть ни читаемое, ни свежее; за потолком End догружает хвост из базы (0 = 2000)
max_message_size = 50000               # макс. байт тела сообщения (0 = без лимита, разбивается на части)
input_expand_pct = 30                  # макс. высота поля ввода в % высоты терминала
newline_modifier = "shift"             # модификатор Enter для новой строки: shift, alt, ctrl

[ui.tab_bar]
enabled = true

[ui.mouse]
enabled = true
scroll_lines = 3
right_click_menu = true
url_open_cmd = []                      # пусто → xdg-open/open; ["firefox","--new-window","{url}"] — свой браузер

[ui.keys]                              # куда уходит жест прокрутки: chat | history | buffer | caret | none
wheel = "chat"                         # колесо над лентой; "history" — прежняя прогулка по истории ввода (tmux-люк)
ctrl_wheel = "history"                 # колесо с Ctrl
page = "chat"                          # PageUp / PageDown (Ctrl+PgUp/PgDn — вкладки всегда)
up = "history"                         # ↑ при фокусе на вводе ("caret" — каретка по строкам черновика)
down = "history"                       # ↓

[ui.spelling]
enabled = false
lang = "en_US"
custom_dict = true                     # false → словарь только в памяти
check_commands = false

[ui.notifications]
enabled = true                         # false → никаких OSC 777-тостов (`/notify` переключает на ходу)
muc = "mentions"                       # "mentions" — только обращение, "all" — каждая реплика комнаты

[ui.status]
save_on_exit = true                    # сохранять статус при выходе, восстанавливать при запуске
default_show = "chat"                  # chat, away, dnd, xa
default_status = ""                    # текстовое сообщение статуса

[ui.mood]
save_on_exit = true                    # сохранять настроение при выходе, восстанавливать при запуске
default_mood = ""                      # имя настроения (happy, sad, …)
default_mood_text = ""                 # текст настроения (необязательно)

[control]
enabled = false
socket_path = "/home/user/.local/share/xmpp-tui/user@example.org/socket"   # нет ключа → $XDG_DATA_HOME/xmpp-tui/<jid>/socket

[secrets]
store = "auto"
builtin_master_command = ["secret-tool", "lookup", "xmpp-tui", "master"]

[[account]]
jid = "user@example.org"
password_command = ["secret-tool", "lookup", "xmpp", "user@example.org"]
resource = "laptop"
nick = "sss"

[account.network]
server = "im.example.org"            # без него — SRV по домену JID
port = 5222                          # с server — порт соединения; без него — fallback при неудачном SRV
tls = "required"                     # "opportunistic" == "required", "disabled" = plaintext
tls_pins = []                        # SHA-256 отпечатки для certificate pinning
tls_tofu = false                     # Trust On First Use (автоматический пининг)

[account.mam]
enabled = true
max_stanzas = 1000
since = "2020-01-01"
overlap_minutes = 30                 # запас к границе докачки
log_muc = false                      # комнатные сообщения в историю
min_messages = 0                     # минимум сообщений при дозагрузке (0 = одна пачка)

[account.openpgp]
enabled = false
auto_publish = false
encrypt = "off"                     # off | auto | always — шифрование 1-на-1

[account.bookmarks]
autojoin = true                     # автоматически входить в комнаты с autojoin=true

[account.upload]
enabled = true                      # HTTP File Upload (XEP-0363)
service = "upload.example.org"      # JID upload-компонента
ibb_enabled = true                  # In-Band Bytestreams (XEP-0047), по умолчанию включены
ibb_block_size = 4096               # блок IBB (1-65535; 0 вернёт рекомендованные 4096)
ibb_max_size = 10485760             # макс. размер файла для IBB (10 MiB; 0 — без лимита)
s5b_enabled = true                  # SOCKS5 Bytestreams (XEP-0065), по умолчанию включены; приём входящих — за FT_S5B_ACCEPT/FT_S5B_INBOX
max_size = 52428800                 # кап `/upload` (50 MiB): файл больше — отказ до чтения; 0 — без локального капа
```

启动所需的最小配置:

```toml
[[account]]
jid = "user@example.org"
password_command = ["secret-tool", "lookup", "xmpp", "user"]
```

---

## 9. 示例的检验

2026-12-09 起,示例的完整性由
`test_the_documented_example_config_is_complete` 检查:字段名它直接从
serde 里挖(所有段都在 `deny_unknown_fields` 之下,因此 `unknown field`
会把模式整个列出来)并与上面块的键比对。没进示例的模式新键会让构建坠落 —
正如 README 里报出的键数也是如此。在此之前,这份示例「完整」了两天,而
默默地缺着 `ui.roster_width` 和 `control.socket_path`。

上面的示例由真实二进制跑过(`--config`)。跑批时刻唯一
的修正是 `password_command = ["printf", "hunter2"]` 取代 `secret-tool`:
没有它 `resolve_password` 在连接前就坠落,而 `network` 和 `resource`
是想要验证的。

```
$ timeout 8 env -u DBUS_SESSION_BUS_ADDRESS HOME=/tmp/xtui-dochk \
    XDG_STATE_HOME=/tmp/xtui-dochk/state \
    /tmp/xmpp-tui-target/debug/xmpp-tui --config /tmp/xtui-dochk/full2.toml
# $XDG_STATE_HOME/xmpp-tui/xmpp-tui.log:
2026-12-09T08:59:19.882484Z  INFO Loaded 1 account(s)
2026-12-09T08:59:19.883374Z  INFO History store opened
2026-12-09T08:59:19.884120Z  WARN D-Bus unavailable, fallback to builtin: D-Bus handshake failed: …
2026-12-09T08:59:19.896944Z  WARN Builtin store unavailable: password_command exited with exit status: 1
2026-12-09T08:59:19.896978Z  WARN No secret store available — passwords from password_command only
2026-12-09T08:59:19.896997Z  INFO Secret store opened (available=false)
2026-12-09T08:59:19.898440Z  INFO Connecting as user@example.org/laptop
2026-12-09T08:59:19.952142Z ERROR Failed to connect: Dns(NoRecordsFound(… query: Query {
     name: Name("im.example.org."), query_type: A …})). Retrying in 1s.
```

最后两行就是新键活着的证据:

* `Connecting as user@example.org/laptop` — `account.resource`
  抵达了连接 JID(2026-12-09 前日志打印 `account.jid`,resource
  会丢);
* `im.example.org` 的 `query_type: A` — 查询直接发往
  `network.server`,没有 SRV 记录 `_xmpp-client._tcp.example.org`。JID
  的域名此时仍是 `example.org`:主机与域名不再是一回事。

死段在启动时被逮住,正如 §7 承诺的:

```
$ xmpp-tui --config oldauth.toml     # [account.auth] sasl_mechanisms = ["plain"]
   0: Config parse error in "…/oldauth.toml": TOML parse error at line 5, column 10
        |
      5 | [account.auth]
        |          ^^^^
      unknown field `auth`, expected one of `jid`, `password_command`, `resource`,
     `nick`, `network`, `mam`, `openpgp`
```

### 9.1. 日志与日志级别是怎么验证的(2026-12-09)

Append。同一个配置、同一个 `$XDG_STATE_HOME` 跑三次;修改前第二第三次
会覆掉前一次:

```
$ RUST_LOG=xmpp=debug xmpp-tui --config full2.toml   # сессия 1
$ xmpp-tui --config full2.toml                        # сессия 2
$ RUST_LOG='xmpp=nosuchlevel' xmpp-tui --config full2.toml --log-level warn   # сессия 3
# xmpp-tui.log — в файле 21 строка, все сессии на месте:
2026-12-09T09:11:43.938161Z  INFO === xmpp-tui 0.1.0 pid 143829 ===
2026-12-09T09:11:43.939331Z  INFO Loaded 1 account(s)
…
2026-12-09T09:11:44.169200Z  INFO === xmpp-tui 0.1.0 pid 143869 ===
```

第三个会话只给了 `WARN`/`ERROR`:传入的 `--log-level warn` 压过了
`RUST_LOG` — 正是 §1 声明的那个优先级。

来自环境的级别:

| 跑法 | 日志行数 |
|---|---|
| `RUST_LOG=error` | 1(只有 `ERROR Failed to connect`) |
| `RUST_LOG=debug` | 51,其中 22 条 `DEBUG` |
| 什么都没有 | 9(`INFO` + `WARN`) |

非法值既不弄崩客户端也不沉默:

```
$ RUST_LOG='xmpp=[bad' xmpp-tui --config full2.toml
2026-12-09T09:12:01.741230Z  WARN invalid RUST_LOG="xmpp=[bad": error parsing level filter…
2026-12-09T09:12:01.741280Z  INFO === xmpp-tui 0.1.0 pid 144088 ===
```

---

## 10. 修还是忍

2026-12-09 清点结果:模式里 **30** 个叶子选项(`AccountConfig`+`UiConfig`+ …
不含根部的 4 个段字段)— 且**全部 30 个都被读取**。被忽略的键一个不剩:
最后两个(`ui.mouse.url_open_cmd`、`ui.spelling.custom_dict`)当天就修了。
叶子比从前多一个,多的是 `account.mam.overlap_minutes` — 它由历史去重加入
(CLIENT.md §3.3),从第一天起就被读取。

忽略清单为空不是关掉本节的理由:昨天它还有五倍长 — 32 个键里的 9
个。每个键的下场:

| 键 | 做了什么 |
|---|---|
| `account.network.server`、`account.network.port` | ✅ **已实现** — `dns_config()`:给出主机时 `DnsConfig::NoSrv`,只给端口时带自家 `fallback_port` 的 `UseSrv`,否则 `srv_default_client()` |
| `account.network.tls` | ✅ **已实现** — `build_client()`:`Client::new_starttls` / `Client::new_plaintext`(于是有了 `Cargo.toml` 里的 `insecure-tcp` 特性)。`disabled` 和 `opportunistic` 用状态缓冲里的一行自我声明 |
| `account.network.tls_pins` | ✅ **已实现** — `PinnedStartTlsConnector` / `PinnedCertVerifier`(`tls_pin.rs`)。若 `tls_pins` 非空且 `tls != disabled`,客户端用自定义 `ServerConnector`,在常规信任链之后校验指纹 |
| `account.network.tls_tofu` | ✅ **已实现** — `TofuStartTlsConnector` / `TofuCertVerifier`(`tls_pin.rs`)。若 `tls_tofu = true` 且 `tls_pins` 为空,客户端首次连接把指纹记进 SQLite(历史库的 `tls_pins` 表),后续连接校验 |
| `account.mam.log_muc` | ✅ **已实现** — 在房间流量会经过的两个点位都走 `stores_in_history()`(实时 MUC 与 MAM 铺底);其余一直都写,所以这个旗标恰好决定它承诺的那件事。不影响显示(2026-12-09 起显示由去重决定,`StoreOutcome`) |
| `account.auth.sasl_mechanisms` | ❌ **从模式删除** — 不 fork `tokio-xmpp` 就做不到客户端侧机制过滤(§7) |
| `account.sm.enabled`、`account.sm.max_resume_time` | ❌ **从模式删除** — SM 在 `tokio-xmpp` 内部协商,`max_resume_time` 来自服务器 |
| `ui.mouse.url_open_cmd` | ✅ **已实现** — 借口「得把 `App.ui` 拖进自由函数」经检验不成立:`open_url` 的两处调用本来就握着 `app`。函数如今接受 argv(`url_open_args` — 纯解析,有测试覆盖)并返回 `Result`:启动失败在聊天里看得见,而不是消失在 `let _ =` 里。空值保持原行为(`xdg-open`/`open`),默认没变 |
| `ui.spelling.custom_dict` | ✅ **已实现** — `SpellChecker::new` 接受三 variant 的 `CustomDict`:`Default`(XDG 文件)、`Path`(显式路径,供测试)、`Off` — 取代含糊的 `Option<PathBuf>`(那里的 `None` 意为「默认路径」而非「关闭」),而配置里的 `false` 终于意味着「文件不读不写」,如它一直承诺的 |

删除的段不是「写文档的人怂了」。`deny_unknown_fields` 的意义就在于让配置
尽早说谎:现在索要 `sasl_mechanisms = ["plain"]` 是不行的,用户得到的不是
沉默而是启动时的 `unknown field \`auth\``。

这张表里「不被读取」的状态再也不见于任何键 — 但它被发明不是为了好看:暴躁
的用户本可以设上 `tls = "disabled"`、拿到加密、然后去开 issue。两条出路,
都诚实:

1. **实现** — 九个键里的六个就是这么做的。
2. **从模式删除** — 于是 unknown key 在启动时被逮住,而不是沉默。
   在「做不到」时用它,而不是在「懒得做」时。

最糟的选项是原样留着并闭嘴。而它恰恰曾是最糟的:`network.tls`
在名单里唯一承诺的是**安全**,而带 `tls = "disabled"` 的配置通过了
strict 校验,默默地照旧加密着流量。
