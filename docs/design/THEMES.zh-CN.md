> 语言:**简体中文** | [Русский](THEMES.md)

# 主题系统

> **与代码核对 — 2026-12-28**(上一次 — 2026-12-09)。 真理之源是 `src/theme.rs`(436 行),
> 不是本文件。三个主题(`edge`、`dark`、`light`)以及下面表格里的全部颜色值
> **与代码逐字节吻合** — 调色板没有跑偏。跑偏的是角色清单的两端:
>
> - **`Theme` 里没有 `presence_online` / `presence_away` /
>   `presence_dnd` / `presence_offline`。** presence 颜色这个类别在客户端
>   根本不存在:字形硬编码在 `presence_icon()`(`src/app/mod.rs`),主题管不着
>   —— 花名册行整体涂成 `roster_item`,离线额外被 `DIM` 修饰符压暗。渲染
>   确实读 `RosterEntry::presence` 字段(离线 → `DIM`);但没有每种状态一个
>   颜色。`RosterPresence::Offline` 会被构造:
>   `type = unavailable / unsubscribe / unsubscribed` 的
>   无论 `<show/>` 为何都进离线 —— regression 测试
>   `test_handle_presence_offline`。在这次核对之前,这类
>   落进 `_ => ("● ", Online)` 分支,离开的联系人顶着「在线」燃烧整场
>   会话;那是 bug,已经修好。
> - **表格里没有、代码里却有的三个字段:** `chat_url_modifier`、
>   `tab_active_modifier`、`error_modifier`(三个全是 `Modifier`,在所有
>   主题里依次是 `UNDERLINED` / `BOLD` /
>   `UNDERLINED`)。正因如此,表格里的「(bold)」和「(underlined)」不是颜色的
>   注脚,而是独立可配置的修饰符。
> - **那次核对之后又加了一个字段:** `roster_group_header`(`Color`,
>   edge `#737c9f` / dark `DarkGray` / light `Gray`)—— 花名册里分组标题的
>   颜色,由 `ui()` 在装配列表时上色(`roster_header_line`)。
>
> 综上,真实的 `Theme`:`name` + 23 个 `Color` + 3 个 `Modifier`。三个修饰符
> 和全部 23 个颜色都能走到屏幕 —— 读不到的字段一个不剩(见「实际生效的」)。

## 主题如何选择与更换

| 机制 | 行为 |
|---|---|
| 配置 | `ui.theme = "edge"`(字符串,默认 `edge`) |
| 大小写 | 无所谓:`ThemeName::from_str` 先做 `trim().to_lowercase()` — `"EDGE"`、`" Dark "` 都有效(`src/theme.rs`) |
| 配置里的未知名字 | **不是**启动错误:`tracing::warn!("Unknown theme '{}', falling back to 'edge'")`,然后在 `edge` 上继续工作(`src/main.rs`) |
| 运行中更换 | `/theme <имя>`;未知名字 — 落进缓冲区日志 `Unknown theme '…'. Available: edge, dark, light`(`src/app/commands.rs`)。同一处还给输入框重新上色:`input.set_style(input_text)`,否则已敲下的文字保持旧颜色 |
| 主题列表 | `ThemeName::all()` → `[Edge, Dark, Light]`。没有别的主题 |
| 自定义主题 | ❌ 不支持:配置里既没有 `[theme.*]`(未知键会砸掉启动),也不从文件读调色板。加一个主题 = 改 `theme.rs` + `ThemeName` + `FromStr` |

单说 API:`Theme::tab_style()` 不再接受参数。那个按文档注释承诺「标签样式
取决于连接状态」的死参数 `_connected: bool`,在核对时被删掉了
(`src/theme.rs`)—— 实现从来只返回 `tab_inactive`,而标签上也没人建立过
这种差异:连接只在状态行上色(`status_connected` / `status_disconnected`)。

## 实际生效的(2026-12-09)

渲染在每个部件处询问主题。位置用函数标注,不用行号:`ui()`
一批就搬走一百行,行号引用比它撒谎的速度烂得还快。

| 哪里 | 取什么 | 位置 |
|---|---|---|
| 聊天行的时间戳 `[hh:mm]` | `chat_timestamp` | `make_message_line` / `split_timestamp` |
| 自己的消息(`<me> …`) | `chat_self` | `make_message_line` / `is_own_chat_line` |
| 别人的消息 | `chat_other` | `make_message_line` |
| 消息里的 URL 子串 | `url_style()` → `chat_url` + `chat_url_modifier` | `make_message_line` |
| 输入框里的拼写错误下划线 | `error_style()` → `error` + `error_modifier` | `App::update_spell_highlights` |
| 花名册:普通行 | `roster_item`(联系人离线时 + `DIM`) | `ui()` |
| 花名册:当前收件人 | `roster_highlight` + `BOLD` | `ui()` |
| 花名册:分组标题 | `roster_group_header` | `ui()`(`roster_header_line`) |
| 花名册的边框与标题 | `roster_border` / `roster_title` | `ui()` |
| 聊天的边框与标题 | `chat_border` / `chat_title` | `ui()` |
| 输入的边框与标题 | `input_border` / `input_title` | `ui()` |
| 输入框里的文本 | `input_text` | `App::new` 和 `/theme` 经 `TextArea::set_style` |
| 状态行 | `status_fg`,另有指示灯上的 `status_connected` / `status_disconnected` | `ui()` |
| 标签栏:活动标签 | `tab_active_style()` → `tab_active` + `tab_active_modifier` | `ui()` |
| 标签栏:非活动标签与分隔符 `│` | `tab_style()` → `tab_inactive` | `ui()` |
| 上下文菜单 | `menu_highlight`(选中项)、`menu_item`、`menu_border` | `render_context_menu` |
| `/theme` 的日志行 | `name` | `handle_command` |

**现实(2026-12-09,`src/ui/mod.rs`):零字段读不到。** 从前
`make_message_line` 只给 URL 子串上色,其余走 `Span::raw`,于是三个字段
白白烧掉:`chat_self`、`chat_other`、`chat_timestamp`。现在一行由三种颜色
拼成:

- `split_timestamp` 在解析正文**之前**切掉 `[hh:mm]` 前缀 ——
  否则时间顶着文本的颜色;
- `is_own_chat_line` 按 `<me>` 前缀判定消息是自己的还是别人的
  (考虑其前面的历史加载标记 `🕰️ `)— 正文据此涂进 `chat_self` /
  `chat_other`;
- 已着色行内部的 URL 得到 `url_style()` 作为第二层,和以前一样。

**限制:**「自己的」按 `<me>` 前缀判定,不是按真实 JID。房间里某个参会者
给自己注册了昵称 `me`,这骗不过它(那里的前缀形如
`<conf@room.example> `),但在 MUC 里前缀为 `<me>`
的本机昵称会被按私聊上色。至于独立的 presence 颜色,如开头所述,依然没有。

这里诚实交代的第二点不满:`error` + `error_modifier`
只给**输入框里的拼写错误下划线**上色,而 `handle_xmpp_event`
放进缓冲区的 `⚠ …` 和 `✗ …` 行拿不到错误色 —— 它们涂的是通用的
`chat_other`。缓冲区的行是 `String`,行没有语义,要单独给错误上色需要
`Buffer` 里的行级层次 —— 这不是这次改动的 bug,是没做完的设计。在这次核对
之前,上面的表格把 `error_style()` 记在 `handle_xmpp_event`
名下 —— 代码里 `error_style` 恰好只读一次,在
`update_spell_highlights`。

实际意义:在深色终端上 `/theme light` 现在真的把整个界面变亮 ——
边框、标题、花名册、输入、状态行**以及对话文本**。从前恰恰是对话文本上,
浅色主题给出白底白字:`Span::raw` 按定义没有颜色。

测试(`src/theme.rs`)检查字段的填充,而 TestBackend 检查从前只看
`Cell::symbol()`(`test_roster_width_reaches_screen`、
`test_tab_bar_renders_utf8_title`)—— 排不到 `Cell::style()`,上色全靠
review 撑着。现在颜色升格成了测试:
`test_message_line_paints_time_and_own_text`、
`test_message_line_colors_come_from_the_sender`、
`test_message_line_keeps_url_style_and_paints_bare_lines` 检查各
`Span` 的颜色,`test_chat_body_reaches_the_screen_colored`
检查消息正文的颜色确实到了屏幕上的 `Cell::fg`。

## 调色板

下面是**结构体字段**的值,不是「用户将看到这些颜色」的承诺:哪些能走到
屏幕,上面已经写了。

### edge(默认)

灵感:Tokyo Night Storm。

| 角色 | 颜色 | 名称 |
|------|------|----------|
| **花名册** | | |
| `roster_border` | `#565f89` | Dark gray-blue |
| `roster_title` | `#7aa2f7` | Blue |
| `roster_item` | `#a9b1d6` | Light gray |
| `roster_highlight` | `#7aa2f7` | Blue |
| `roster_group_header` | `#737c9f` | Muted blue-gray |
| **聊天** | | |
| `chat_border` | `#565f89` | Dark gray-blue |
| `chat_title` | `#7aa2f7` | Blue |
| `chat_self` | `#a9b1d6` | Light gray |
| `chat_other` | `#c0caf5` | Brighter gray |
| `chat_timestamp` | `#565f89` | Dark gray-blue |
| `chat_url` | `#73daca` | Teal |
| **输入** | | |
| `input_border` | `#565f89` | Dark gray-blue |
| `input_title` | `#7aa2f7` | Blue |
| `input_text` | `#a9b1d6` | Light gray |
| **状态栏** | | |
| `status_fg` | `#a9b1d6` | Light gray |
| `status_connected` | `#9ece6a` | Green |
| `status_disconnected` | `#f7768e` | Red |
| **标签栏** | | |
| `tab_active` | `#7aa2f7` | Blue (bold) |
| `tab_inactive` | `#565f89` | Dark gray-blue |
| **上下文菜单** | | |
| `menu_border` | `#565f89` | Dark gray-blue |
| `menu_highlight` | `#7aa2f7` | Blue |
| `menu_item` | `#a9b1d6` | Light gray |
| **语义** | | |
| `error` | `#f7768e` | Red (underlined) |
| `chat_url_modifier` | `Modifier::UNDERLINED` | URL 修饰符 |
| `tab_active_modifier` | `Modifier::BOLD` | 活动标签修饰符 |
| `error_modifier` | `Modifier::UNDERLINED` | 错误文本修饰符 |
| ~~`presence_online`~~ | — | **字段不存在** — `#9ece6a` 的绿色不用于 presence |
| ~~`presence_away`~~ | — | **字段不存在** |
| ~~`presence_dnd`~~ | — | **字段不存在** |
| ~~`presence_offline`~~ | — | **字段不存在** — 按 `type=unavailable` 的离线如今能检测了,但没有颜色:靠 `DIM` 压暗 |

### dark

Generic dark theme, 16-colour safe。

| 角色 | 颜色 |
|------|------|
| `roster_border` | `DarkGray` |
| `roster_title` | `Cyan` |
| `roster_item` | `White` |
| `roster_highlight` | `Cyan` |
| `roster_group_header` | `DarkGray` |
| `chat_border` | `DarkGray` |
| `chat_title` | `Cyan` |
| `chat_self` | `White` |
| `chat_other` | `Gray` |
| `chat_timestamp` | `DarkGray` |
| `chat_url` | `Cyan` |
| `input_border` | `DarkGray` |
| `input_title` | `Cyan` |
| `input_text` | `White` |
| `status_fg` | `White` |
| `status_connected` | `Green` |
| `status_disconnected` | `Red` |
| `tab_active` | `Cyan` (bold) |
| `tab_inactive` | `DarkGray` |
| `menu_border` | `DarkGray` |
| `menu_highlight` | `Cyan` |
| `menu_item` | `White` |
| `error` | `Red` (underlined) |
| `chat_url_modifier` | `Modifier::UNDERLINED` |
| `tab_active_modifier` | `Modifier::BOLD` |
| `error_modifier` | `Modifier::UNDERLINED` |
| ~~`presence_online` / `presence_away` / `presence_dnd` / `presence_offline`~~ | **字段不存在**(见开头) |

### light

Light-background theme。

| 角色 | 颜色 |
|------|------|
| `roster_border` | `Gray` |
| `roster_title` | `Blue` |
| `roster_item` | `Black` |
| `roster_highlight` | `Blue` |
| `roster_group_header` | `Gray` |
| `chat_border` | `Gray` |
| `chat_title` | `Blue` |
| `chat_self` | `Black` |
| `chat_other` | `DarkGray` |
| `chat_timestamp` | `Gray` |
| `chat_url` | `Cyan` (underlined) |
| `input_border` | `Gray` |
| `input_title` | `Blue` |
| `input_text` | `Black` |
| `status_fg` | `Black` |
| `status_connected` | `Green` |
| `status_disconnected` | `Red` |
| `tab_active` | `Blue` (bold) |
| `tab_inactive` | `Gray` |
| `menu_border` | `Gray` |
| `menu_highlight` | `Blue` |
| `menu_item` | `Black` |
| `error` | `Red` (underlined) |
| `chat_url_modifier` | `Modifier::UNDERLINED` |
| `tab_active_modifier` | `Modifier::BOLD` |
| `error_modifier` | `Modifier::UNDERLINED` |
| ~~`presence_online` / `presence_away` / `presence_dnd` / `presence_offline`~~ | **字段不存在**(见开头) |
