> 语言:**简体中文** | [Русский](TUI_IMPROVEMENTS.md)

# TUI 改进 — 实现计划

> **与代码核对 — 2026-12-09。** 本文是实现之前写的计划;它描述的是意图,
> 不是当前的树。六项里关闭了三,另两项完成一半。下面每一节都挂着
> 「现实」块,带真实的实体名、行为与测试。
>
> 计划里的名字 **`CompletionEngine`、`App::update_completions()`、
> `test_input_history_*`、`test_complete_*`、`test_search_buffer_*`、
> `test_occupants_*` 在代码里不存在** — 按它们找是白费,真实名字在各节里
> 给出(`/occupants` 对应的是 `test_cmd_occupants_*`)。
>
> **再次核对 — 2026-12-20。** 撤掉三条过时说法:`type="error"` 自
> 2026-12-09 起可解析,花名册自 2026-12-10 起在连接时请求,删除联系人已有
> (`/remove` 自 2026-12-12,入站 roster-push 自 2026-12-20)。下面指向
> `src/tui.rs` 的引用都是**历史的**:代码不再写进这个文件(自
> 2026-12-15,`e42825f` —「Phase 1-4:模块结构、trait、XEP
> 命名」);`App` 和事件处理器住在 `src/app/`(`mod.rs`、`event.rs`、
> `commands.rs`),标签和花名册在 `src/ui/`,缓冲在 `src/buffer.rs`,
> 花名册与 presence 的测试在 `src/app_tests.rs`。
>
> | № | 条目 | 状态 |
> |---|---|---|
> | 1 | 输入历史(Up/Down) | ✅(自 2026-12-20 未发送草稿不再被擦掉) |
> | 2 | Tab 补全 | ✅ |
> | 3 | 独立缓冲里的搜索 UI | 🟡 |
> | 4 | 带 presence 图标的花名册 | 🟡(图标、离线、花名册颜色和连接时的 roster get 都有;独立的 presence 颜色没有) |
> | 5 | MUC 成员列表 | ✅(nick + 参会者的 `affiliation`/`role`/jid,房间缓冲标 `BufferKind::Muc`) |
> | 6 | 缓冲内搜索(Ctrl+F) | ✅(2026-12-14 实现 — 见下面 §6 与 `SEARCH_IMPROVEMENTS.md` §2;这里的「❌」一行比它的实现多活了六天。自 2026-12-20 关闭**打开着**的标签会熄灭搜索,关闭旁边的 — 让搜索活着) |

## 1. 输入历史(Up/Down)

**文件:** `src/tui.rs`

- 在 App 里加 `input_history: Vec<String>` 和
  `history_pos: Option<usize>`
- 发送消息时(`send_chat`):把正文压进 `input_history`(不与最后一条
  相同时),重置 `history_pos`
- 在空/当前输入框按 **Up**:填入 `input_history` 里的上一条消息,设置
  `history_pos`
- 按 **Down**:填入下一条(到底部则清空)
- `input_history` 存最近 50 条(环形缓冲)
- 取消(Escape)时重置 `history_pos`

**测试:**
- `test_input_history_empty` — 空历史里按 Up 不崩
- `test_input_history_recall` — 发送 → Up → 填出
- `test_input_history_cycle` — Up/Down 循环
- `test_input_history_no_duplicates` — 重复发送同一条不产生重复
- `test_input_history_max_capacity` — >50 条时旧的被丢弃

> **现实(2026-12-09:做了,名字不同)。**
>
> | 计划条目 | 事实 |
> |---|---|
> | `App` 里的 `input_history` / `history_pos` | ✅ `App.input_history` / `App.history_pos`(`src/tui.rs`) |
> | 在 `send_chat` 里压入 | ✅,但在更上层:`push_history(&text)` 在 Enter 分支里、于「命令 / 消息」分岔**之前**调用(`run_loop` 内 `Event::Key` 处理器里的 `app.push_history`)— 意味着 **slash 命令也进历史**(按 Up 会给你 `/theme dark`) |
> | Up / Down | ✅ `history_previous` / `history_next`(`src/tui.rs`),`Event::Key` 处理器里的 `KeyCode::Up`/`Down` 绑定。自 2026-12-09 两者都重置 `tab_state`(`test_history_navigation_drops_tab_cycle`):它们整行替换,而 Tab 补全循环属于上一行,会拿下一个 Tab 毁掉刚调出的行 |
> | 「环形缓冲」 | ❌ 形态不同:`Vec` + 长度 > 50 时 `remove(0)`(`push_history`)— 是掐头,不是环。50 个元素上无所谓 |
> | 排重 | ✅,但只相对**最后**一条(`push_history`):`a, b, a` 得到三行 |
> | 编辑调出的内容即结束闲逛 | ✅ 自 2026-12-20:`on_typed` 调 `App::end_history_walk_if_edited`(`src/app/mod.rs`)。在此之前,人用向上箭头调出消息、补了几个字符,而 `history_pos` 还停在历史中间 — 向下箭头以为自己走到了「末尾之外」,于是插入停靠的草稿,抹掉的正是刚敲下的字。判据是字段文本与调出内容的不一致,不是按键本身:用左右箭头移动光标同样到达 `on_typed`,而它必须保留闲逛。测试:`test_editing_a_recalled_message_ends_the_history_walk`、`test_moving_the_caret_inside_a_recalled_message_keeps_the_history_walk`(`src/history.rs`) |
> | Escape 重置 `history_pos` | ✅ 自 2026-12-20:`App::cancel_history_walk`(`src/app/mod.rs`)— `KeyCode::Esc` 分支的第一级,先于焦点切到花名册/参会者。把停靠的草稿还给输入框并熄灭 `history_pos`;返回 `false`(没有闲逛)时 Esc 才去干平常的事,所以一次 Esc 仍然等于一个动作,正如它阶梯上的其余级别(TOFU → 上下文菜单 → Ctrl+F 搜索模式 → 复制模式 → 从花名册/参会者交回焦点 → 补全弹窗 → 输入历史 → 花名册/参会者)。测试 `test_escape_gives_the_parked_draft_back_and_ends_the_walk`(`src/history.rs`)检查方法与 `bool` 契约:`run_loop` 的整个分支测试看不见,循环是私有的。旧措辞「Esc 只关上下文菜单」在当时已经不对 — 菜单在那里早已不是唯一一项 |
> | 测试 | ✅,名字:`test_history_empty`、`test_push_history`、`test_push_history_dedup`、`test_history_previous_empty`、`test_history_previous_recall`、`test_history_cycle`、`test_history_max_capacity`(`src/tui.rs`) |

---

## 2. Tab 补全

**文件:** `src/completion.rs`(新)、`src/tui.rs`

- 非空输入框里按 **Tab**:确定光标下的单词,填入候选
- **模式:**
  - 词以 `/` 开头 — 命令提示(`/help`、`/msg`、`/join`、`/leave`、
    `/search`、`/clear`、`/topic`、`/theme`、`/quit`)
  - 词含 `@` 或 JID 形状 — 从花名册和近期对话者提示 JID
  - 其余 — 从花名册提示 JID(快速输入)
- **multi-Tab** — 候选的循环遍历
- **Shift+Tab** — 反向循环
- **自动补全**插入文本,光标移到补全词末尾

**结构:**
- `CompletionEngine` — 存命令表、JID 候选表
- `App::update_completions()` — 从花名册和 recent targets 刷新 JID 表
- `handle_tab()` — 主逻辑
- `TabState` — 存当前循环状态:candidates[]、current_index、
  word_being_completed

**测试:**
- `test_complete_command` — `/h` → `/help`
- `test_complete_cycle` — Tab → `/h`,Tab → `/help`,Tab →
  `/history`…
- `test_complete_no_match` — `/zzz` → 无变化
- `test_complete_empty` — 空输入框按 Tab → 无事
- `test_jid_from_roster` — `friend` 来自 `friend@example.org`
- `test_complete_shift_tab` — 反向循环

> **现实(2026-12-09:做了,API 沿途被重写)。**
>
> | 计划条目 | 事实 |
> |---|---|
> | `src/completion.rs` | ✅ 有,但那是**一组自由函数**,不是引擎:`word_bounds`、`find_candidates`、`apply_completion`、`cursor_after`、`cycle_tab`、`cycle_shift_tab` |
> | `CompletionEngine` | ❌ 这个类型不存在、从未存在 — 候选作为参数进 `find_candidates` |
> | `App::update_completions()` | ✅ 在另一个名字下:`update_jid_candidates` — 花名册 + 各缓冲里的 JID,除 `Search`/`Status`/`Debug` |
> | `handle_tab()` | ✅ `handle_tab(&mut self, shift: bool)` + `place_cursor_after`;Tab / Shift+Tab 绑定在 `Event::Key` 处理器(`KeyCode::Tab`) |
> | `TabState` | ✅ `candidates / current / prefix / suffix` — 字段叫 `current`,不叫 `current_index` |
> | 命令表 | 常量 `COMMANDS`:`help, h, msg, say, target, search, join, leave, topic, occupants, who, clear, theme, mood, quit, q`。`occupants`/`who` 于 2026-12-09 补上:两条命令都能用,但 Tab 不补它们 |
> | 「带 `@` 的词 → JID,否则也是 JID」 | ✅ 简化成一个分支:没有前导 `/` — 对 JID 表做不分大小写的子串搜索(`contains`)。命令按前缀(`starts_with`) |
> | 「光标移到补全词末尾」 | ✅ 自 2026-12-09:`clear()` + `insert_str()` 之后显式放光标 — `completion::cursor_after` + `CursorMove::Jump`(`place_cursor_after`)。此前它永远跑到行尾,短语中间的 Tab 会把它甩过尾部 |
> | 光标位置 ↔ 字节 | 曾是:**客户端崩溃**。`TextArea::cursor()` 给出的是自己那行内按**字符**的位置,而 `word_bounds` 按该索引**以字节**切行 — 光标前有西里尔字母的行上一按 Tab 就死于 `byte index 14 is not a char boundary`。现在:`word_bounds` 接受字符并返回严格落在字符边界上的界限,`handle_tab` 把索引换算进拼接后的缓冲。同一缺陷的多行那一半没被这个修复治好 — 见下一行 |
> | 多行输入区与词边界 | 曾是:**Tab 补错了词**。`handle_tab` 把整个输入区当一行喂(`lines().join("\n")`),而 `word_bounds` 只把空格和制表符当分隔符 — 第二行的「词」穿过换行符拖到第一行,被补全的是早已离开光标的东西。多行输入经 Enter+修饰键和剪贴板粘贴可达,所以这不是理论情形。现在:常量 `SEPARATORS = [' ', '\t', '\n']`。顺带第一次 Tab 经 `completion::apply_completion` 重组该行 — 这个函数写好了、文档写好了、两个测试盖好了,却一次都没被调用:反向循环手工拼 `prefix + кандидат + suffix`,正向则用自己的切片砍行。测试 `test_word_bounds_stops_at_a_newline`(`src/completion.rs`)和 `test_tab_completes_only_the_line_under_the_cursor`(`src/tui.rs`) |
> | 候选循环 | 曾是:**客户端崩溃**。`handle_tab` 造出 `TabState { current: 1 }`(「第一个已经应用了」),而 `cycle_tab` **在**取模**之前**读 `candidates[state.current]`:唯一候选时这就是 `len == 1` 时的 `candidates[1]` → 在唯一补全后的第二个 Tab 上精确触发 `index out of bounds: the len is 1 but the index is 1`(`/the` → Tab → Tab)。现在:两侧循环里索引都在触碰列表之前被归一化,而 `handle_tab` 放 `current: 1 % n`。测试 `test_cycle_with_out_of_range_index_wraps_instead_of_panicking`(`src/completion.rs`)和 `test_second_tab_on_unique_candidate_does_not_panic`(`src/tui.rs`) |
> | 循环状态与别人的输入修改 | ✅ 自 2026-12-09,`history_previous`/`history_next` 重置 `tab_state`:它们整行替换,而循环的 `prefix`/`suffix` 属于旧行 — 下一个 Tab 会拼出 `prefix + кандидат + suffix` 并糊掉刚从历史调出的行。其他任何行修改此前也会重置循环(按键处理器的 `_ =>` 分支、`Event::Paste`) |
> | 测试 | ✅ `src/completion.rs` 里 24 个(`test_word_bounds_*`、`test_find_candidates_*`、`test_apply_completion*`、`test_cycle_tab`、`test_cycle_shift_tab`、`test_cycle_empty`、`test_cycle_with_out_of_range_index_wraps_instead_of_panicking`、`test_cursor_after_is_char_position`、`test_word_bounds_stops_at_a_newline`)+ `src/tui.rs` 里五个 tab 测试:`test_tab_completion_on_multibyte_line`、`test_tab_completion_mid_phrase_keeps_tail_and_cursor`、`test_tab_completion_uses_cursor_line`、`test_second_tab_on_unique_candidate_does_not_panic`、`test_tab_completes_only_the_line_under_the_cursor`(外加 `test_history_navigation_drops_tab_cycle` — 为循环状态)— plan 里的名字没有,覆盖面相同 |

---

## 3. 搜索 UI(/search 进独立缓冲)

**文件:** `src/tui.rs`

- `/search <query>` 找到结果,打开新的 **Search 缓冲**
- Search 缓冲只含找到的消息(来自历史的行)
- 在 search 缓冲里导航:普通滚动 + 结果上 `Enter` → 跳回原缓冲
- 缓冲标为 `BufferKind::Search`,不跨会话保存
- `XmppEvent::SearchResult` 携带匹配到来;打开 search 缓冲并填入结果

**测试:**
- `test_search_buffer_creation` — `/search foo` → 创建 Search 缓冲
- `test_search_results_populated` — 结果被显示
- `test_search_switch_back` — Enter 返回原缓冲

> **现实(2026-12-09:路由与错误可见性 — 做了;jump — 没做;自 2026-12-28
> 已补齐,见下表补充)。**
>
> | 计划条目 | 事实 |
> |---|---|
> | `/search <query>` | ✅ `handle_command` 里的 `"/search"` 分支:发送 `XmppCommand::Search`,往缓冲写 `🔍 Searching for '…'...`。没有参数 — `Usage: /search <query>`(同一个 `match` 的独立分支),空查询不会发去 XMPP。缓冲按查询文本复用,旧结果由 `search_buffer_for` 丢弃 — 见下面一行 |
> | 「打开新的 Search 缓冲」 | 🟡 类型不是新的:`App::search_buffer_for` 取/建一个伪 JID 为 `search:<query>` 的普通聊天缓冲,把它的 `kind` 改成 `Search`。没有独立的缓冲类型 — 这是重新上色的聊天缓冲,但它的地址如今承载含义:`search:<query>` 就是「请求 ↔ 应答」的纽带,清理也挂在它上面 |
> | `XmppEvent::SearchResult` | ✅ `src/xmpp.rs`:payload `query: Option<String>, results: Vec<String>`。`query` 是查询串,亦即接收缓冲的地址;`None` — 与搜索无关的行(MAM 导出收尾:「MAM: archive replay complete」,或服务器停在页限额时的「MAM: archive replay incomplete (page limit, no RSM paging)」;XEP-0313 §4 的 `<fin/>` 坐在 `<iq type='result'/>` 里,自 2026-12-09 就精确地在那里找 — `mam_fin_status`),它们的位置在状态缓冲 |
> | 结果的投递 | ✅ 投进属于自己查询的缓冲:`handle_xmpp_event`(`src/tui.rs`)调 `search_buffer_for(query)`。从前是按**最后一个** search 缓冲做 `rposition`:一场会话里两次 `/search` → 结果到达建得较晚的缓冲,而不是发起请求的那个。非 TUI 发来的查询(控制套接字)如今也能找到/创建自己的缓冲 — 从前它根本不会有 search 缓冲 |
> | ⚠ 「缓冲里只有最后一次应答」(2026-12-09) | ✅ 已关:清理活在 `/search` 分支里,而同一缓冲的第二扇门是 `XmppEvent::SearchResult` 处理器 — 非 TUI 发来的查询(控制套接字)根本不经过 `handle_command`。同一查询的第二个应答被追加在第一份底下,而按已被丢弃的末尾来量的 `scroll` 在结果刚出现的地方画出空缓冲。现在不变量集中一处:`App::search_buffer_for` 调 `Buffer::clear_lines`,后者把 `scroll` 和 `unread` 连同行一起带走 — 三个字段都由彼此算出。测试:`test_second_search_result_replaces_the_previous_one`、`test_new_search_results_reset_the_scroll`。顺带 `/clear` 也调同一个方法:「必须一起消失的一组字段」不再是写在两个分支里的口头约定 |
> | ⚠ 丢失的消息 | ✅ 已关:`send_to_target`(`src/tui.rs`)遇到解析不了的地址时往日志写 `⚠ Not sent to '…': not a JID (…)` — 在 search 缓冲里按 Enter(`current_target = "search:…"`)对用户是可见的,不只进 `tracing`。带坏 JID 的 `/msg` 不再改 `current_target`(`src/tui.rs`),`/say` 如今逐字就是同一个 `send_chat`(`src/tui.rs`),好让两个分支在错误处理上不再分家 |
> | 「结果上 Enter → 跳回原缓冲」 | ❌ 未实现,且在当前模型下不可实现:`results` 是成品文本行,没有消息 id、没有 JID,没有可跳的东西。`jump`/`scroll_to`/`origin` 扫 `src/` — 0 命中 |
> | ⚠ 上面两行的补充(2026-12-28) | 已关闭:payload 已结构化 — `XmppEvent::SearchResult { query, items: Vec<SearchResultItem>, lines }`(`src/xmpp/mod.rs`),而 jump 由 `App::search_item_at_line` 完成:在结果缓冲区按 Enter 把行解析成 `(jid, timestamp)` 并打开对话。详见 `SEARCH_IMPROVEMENTS.zh-CN.md`(阶段 1,条目 1.1–1.8) |
> | 「不跨会话保存」 | ✅ 形式上如此,但平凡地成立:数据库里**一个**缓冲都不存 — `History::insert` 只有 `xmpp.rs`
在调,`Buffer::push_message`(`src/buffer.rs`)写的是
`Vec<String>`。重启后丢失的是所有开着的对话,不只是搜索 |
> | ✅ 查询文本 → FTS5(2026-12-09) | `messages_fts MATCH` 里如今进的是 `fts5_expression`(`src/history.rs`)生成的表达式,不是 `/search` 的原始串。此前 FTS5 把用户文本按自家语法解析:`/search https://example.org/a?b=1` 得到 `no such column: https`,而悬空的 `NOT`、`example OR`、`-привет` 或单个 `"` — `fts5: syntax error`;聊天里出现的不是结果而是 `⚠ Search error: …`。现在每个词是一个引号里的短语(内部引号加倍),词之间以 AND 连接,而无词的查询返回空表,不是「全库」也不是错误。测试:`test_search_survives_fts5_syntax_characters`、`test_search_empty_query_returns_nothing` |
> | 测试 | ✅ `tui::tests` 里 10 个:`test_send_chat_to_search_pseudo_jid_reports_failure`、`test_cmd_msg_invalid_jid_keeps_previous_target`、`test_cmd_search_creates_buffer_for_query`、`test_cmd_search_no_args_shows_usage`、`test_search_result_goes_to_matching_query`、`test_search_result_creates_buffer_for_unknown_query`、`test_search_result_without_query_goes_to_status`、`test_cmd_search_reuses_buffer_and_clears_results`、`test_second_search_result_replaces_the_previous_one`、`test_new_search_results_reset_the_scroll`。计划名字(`test_search_switch_back`)没有 — jump 没有 |

---

## 4. 带 presence 图标的花名册

**文件:** `src/tui.rs`

- `RosterEntry` 加 `presence: Option<String>` 字段(show:
  online/away/dnd/xa)
- `RosterEntry.display` 含图标:`●` online、`🟡` away、`🔴` dnd、
  `○` offline
- 图标颜色取自主题(`presence_online`、`presence_away`、
  `presence_dnd`、`presence_offline`)
- `handle_xmpp_event(Presence)` → 更新 `roster` 条目的 presence
- tab bar 上 MUC 缓冲显示 occupant 数(>0 时)

**测试:**
- `test_roster_presence_online` — presence 进来、被显示
- `test_roster_presence_away` — 被更新
- `test_roster_presence_offline` — offline/unavailable 时

> **现实(2026-12-09,同日更新):图标、离线和花名册颜色 — 有。**
>
> | 计划条目 | 事实 |
> |---|---|
> | `presence: Option<String>` | 🟡 类型不同且更严格:`RosterPresence { Online, Away, Dnd, Xa, Offline }`(`src/tui.rs`),`RosterEntry`(`src/tui.rs`)里的字段 `presence: RosterPresence` |
> | 图标 `● / 🟡 / 🔴 / ○` | 🟡 是另一套:`● ` online、`○ ` away、`⛔ ` dnd、`◐ ` xa、`– ` offline — `presence_icon`(`src/tui.rs`)。图标整行只有一个,它没有自己的颜色 |
> | `display` 里的图标 | ✅ 图标**被粘进** `display` 串(`src/tui.rs`),而花名册渲染打印的正是 `display`(`ui`,`src/tui.rs`) |
> | 「图标颜色取自主题」 | 🟡 半成立:`Theme` 里 `presence_*` 字段不存在(见 [`THEMES.zh-CN.md`](THEMES.zh-CN.md)),但花名册**变彩色了** — `ListItem::style()` 用 `roster_item`,离线额外被 `Modifier::DIM` 压暗,当前收件人 — `roster_highlight` + `Modifier::BOLD`;块的边框和标题取 `roster_border` / `roster_title`(`ui`)。图标涂的是所在行的颜色,没有独立的 presence 色 |
> | `handle_xmpp_event(Presence)` 更新花名册 | ✅ `src/tui.rs`:按**裸** JID 更新(`from.to_bare()`,按它找重复),否则 `push`。从前条目以完整 `from` 为键,即一个联系人按每台设备繁殖成一行(`alice/laptop`、`alice/phone`);测试 `test_handle_presence_resource_does_not_split_roster`(`src/tui.rs`) |
> | 离线 | ✅ 自 2026-12-09:`type ∈ {unavailable, unsubscribe, unsubscribed}` → `RosterPresence::Offline`,且它**重于** `<show>`(带 `show=away` 的离开 stanza 仍是离线)。测试 `test_handle_presence_offline`(`src/app_tests.rs`)。「`type="error"` 不解析」与「离开时花名册条目不被删除」两条说法**已过时**(2026-12-20 撤销):`error` 从同一天同一个提交起被解析(`f9cccf5`)— 它是对我们 station 的拒绝,不是可达性消息(RFC 6121 §4.7.1),所以它带条件文本打印进 Status(`presence_error_text`),花名册不动;测试 `test_a_presence_error_does_not_make_the_room_a_contact`。`unavailable` 时条目不被删除是**故意的** — 离线 ≠ 删除。删除它的两条路:`/remove <jid>`(自 2026-12-12,`41dc106`;`XmppCommand::RosterRemove` → `<item subscription='remove'/>`,RFC 6121 §2.5.1;`src/history_chain_tests.rs` 里的测试 `t_roster_remove_clears_history_for_that_contact_only`)以及带同一个 `subscription='remove'` 的服务器 roster-push(自 2026-12-20,`XmppEvent::RosterItemRemoved`) |
> | 花名册到底从哪来 | 三个来源,不是一个。(1)**连接时的 Roster get** — 自 2026-12-10(`0d8951b`):认证成功之后立即 `Iq::Get` 带 `<query xmlns='jabber:iq:roster'/>`(RFC 6121 §2.2「Retrieving the Roster on Login」,语法 — §2.1.3),应答由 `parse_roster_query` 解析 → `XmppEvent::Roster`。(2)**Roster push** — 同一 namespace 的 `Iq::Set`(§2.1.6):普通条目 → `Roster`,`subscription='remove'` → `RosterItemRemoved`(自 2026-12-20;此前从别的设备删除会变成一条无名条目,联系人下次启动复活 — 毕竟通信历史还躺在磁盘上)。(3)**入站 presence** — 联系人不在花名册时新增或更新条目。未实现:roster versioning(RFC 6121 §2.6 / XEP-0237;§2.1.1 `ver`)和主题里独立的 presence 颜色。§2.1.6 的两笔债于 2026-12-20 关闭:push 的 `from` 与账号的 bare JID 对账,别人的 push 被拒绝且不应用数据(`roster_push_authorized`;测试 `test_a_roster_push_from_another_account_is_ignored`、`test_a_roster_push_from_my_own_resource_is_trusted`),而接受的 push 用它的 `id` 以空 `<iq type='result'/>` 确认(`roster_push_ack`,测试 `test_a_roster_push_is_answered_with_an_empty_result`)— 此前入站的花名册 `Iq::Set` 被解析后被默默熄灭,而服务器把这读成未投递的 station。未应答 `iq type='set'` 的总分支如今回答 `cancel`/`service-unavailable`(`iq_service_unavailable`,RFC 6120 §8.2.3 第 3 条 — 对每个 `get`/`set` 都要回答,以及 §8.3.3.19 — 类型为 `cancel` 的 `service-unavailable`;测试 `test_an_unhandled_iq_set_is_refused_not_ignored`)— 别人的 push 也落在那里 |
> | tab bar 里的 occupant 数 | 🟡 经**缓冲标题**实现:每个 RoomPresence 都 `title = "{title} [{n}]"`(`handle_xmpp_event`,`XmppEvent::RoomPresence`)。「若 >0」的条件不存在 — `[0]` 也打印。自 2026-12-09 房间还多了**类型**:缓冲被创建/提升为 `BufferKind::Muc`,于是 tab 栏里名字前出现 `#`(`tab_label`)— 从前没有谁构造 `Muc` variant,`#` 从未打印过。自 2026-12-09 标题截断是**按字符**的:`tab_max_title` / `truncate_chars` / `tab_label` 经 `Span::width()` 数列,tab 栏渲染和点击命中测试用同一个 `tab_label` 构造签名。「byte index N is not a char boundary」panic(按字节切 `&buf.title[..k]`,在 49 列三个缓冲下用 `/search привет` 复现)**已消除**,由 `test_truncate_chars_utf8`、`test_tab_label_width_is_columns_not_bytes`、`test_tab_bar_renders_utf8_title` 封住 |
> | ✅ 滚动到活动标签(2026-12-09) | tab 栏变成**带窗口的**:`tab_widths` 算所有标签的宽度,`tab_window` 返回一个连续区段 `[first, last)`,活动标签永远在其中 — 空余列先向右补(新缓冲在右),再向左。被切的边用 `…` 标记(`TAB_EDGE`,` │ …` 块在宽度里预先预留,所以行不会探出终端),标题不再被挤到不可读:`tab_max_title` 从下沿保住 `TAB_MIN_TITLE` 列,再往下切的正是窗口。渲染和命中测试从 `tab_visible_range` 取同一个窗口 — 两个不同的就意味着点到另一个标签。测试:`test_tab_window_all_fit_is_untouched`、`test_tab_window_always_contains_active`、`test_tab_window_degenerate_input`、`test_tab_buffer_at_follows_the_window`、`test_tab_bar_scrolls_to_active_tab`。诚实的代价:40 列十个缓冲时看得见两个标签,被切的六个 — 靠 tab 栏上的滚轮或 `Alt+n`/`Alt+p` |
> | 测试 | ✅ `test_handle_presence_available`、`test_handle_presence_away`、`test_handle_presence_offline`、`test_handle_presence_duplicate_not_added`,外加 `test_roster_width_clamped` / `test_roster_width_reaches_screen` 和上面那些 tab 栏测试。花名册的像素检查只有列宽:`TestBackend` 在这些测试里读 `Cell::symbol()`,颜色不检查 |
> | ✅ 滚动与缓冲的有界性(2026-12-09) | 三个缺陷,与上面的几何问题在性质上同源 — 「同一件事写在两个地方」。(1)**滚轮方向**:聊天的 `scroll` 是从新端的偏移,花名册的 `roster_offset` 是从头的偏移,而符号没有任何地方做翻转,于是向下滚轮既钻进聊天历史又同时把花名册往下推(一个手势 — 屏幕两个面板里两种含义);现在符号由 `chat_scroll_delta` 交出。(2)**限位**:`PageUp`/`PageDown` 分支做 `scroll ± 10` 没有上限 — 窗口跑过第一条消息,`chat_end` 归零,聊天画成空屏幕;现在键盘和滚轮都走带 `[0 .. len - chat_inner.height]` 夹逼的 `scroll_chat`。(3)**未读与长度**:「`scroll > 0` → unread」的规则住在 `Buffer::push` 里,而整个应用都经 `BufferManager::push_message` 写,它绕过那条规则直接 `messages.push` — 「翻页时到了多少」的计数器从来不存在;加上行的 `Vec` 完全没有上限(一周的 MUC 或 MAM 补档 = 长到 swap)。现在 `push_message` 调 `push`,天花板 `MAX_BUFFER_LINES`(2000,掐头,`scroll` 被拉回界限内)也在同一处,`total_unread` 不数活动缓冲(正如 doc 注释一直承诺的),而聊天窗口的切割收进一个函数 `Buffer::visible_window` — `ui()` 和 `message_at_point` 也从它取行。测试:`test_chat_wheel_direction_matches_the_roster`、`test_scroll_chat_is_clamped_at_both_ends`、`test_push_message_marks_unread_while_scrolled_back`、`test_total_unread_excludes_the_active_buffer`、`test_buffer_history_is_capped_and_scroll_stays_valid`、`test_visible_window_agrees_with_lines_and_clamps` |
> | ✅ 屏幕与鼠标的统一几何(2026-12-09) | 鼠标命中测试曾是同一套布局的另一份实现 — 凡有魔法数字处都与渲染分家:消息窗口按「从 tab 栏起 200 行」算,而不是 `[end - chat_inner.height .. end)`;花名册行索引不计块的顶部边框;聊天滚动上限取 `main_height - 2`(约 3 行的偏差,取决于标签是否可见);菜单画成 22 列、命中测试 20 列,它的 `x.min(58)` 夹逼与渲染的夹逼不符,而 `item_idx = row - y - 1` 在 `u16` 上于点击顶边框时上溢(debug 里 panic)。现在 `screen_layout()` 交出 `Screen`(`tab`/`roster`/`roster_inner`/`chat`/`chat_inner`/`input`/`status`),`ui()` 和 `handle_mouse` 都从它讨生活;消息索引 — `message_at_point`,菜单项索引 — 来自 `menu_rect(...).inner(Margin::new(1,1))`,菜单宽度 — `MENU_WIDTH`。日志行里点击的列与**格子里**的词宽比较(`words_in_cells`),不是字节偏移:此前光标前的西里尔字母会破坏 URL/JID 的命中。死字段 `App::last_click`(没有双击,也没人读)已删。测试:`test_screen_layout_geometry`、`test_message_at_point_uses_rendered_window`、`test_message_at_point_below_last_message`、`test_context_menu_click_covers_rendered_width`、`test_context_menu_border_click_is_not_an_item`、`test_menu_rect_clamped_to_screen`、`test_context_menu_target_is_recomputed`、`test_find_url_in_line_multibyte_prefix`、`test_find_url_in_line_wide_chars`、`test_find_jid_in_line_multibyte_prefix` |

---

## 5. MUC 成员列表

**文件:** `src/tui.rs`

- `RosterEntry` 获得 `rooms: Vec<String>` 字段(用户所在的房间)—
  给花名册用
- `/occupants`(或 `/who`)命令在打开的 MUC 房间里显示参会者列表
- 列表在独立缓冲(或 popup)里打开,显示:JID、affiliation
  (owner/admin/member)、role(moderator/participant)、presence
- 进出房间时列表更新
- `RoomPresence` 已含 `jid`、`affiliation`、`role`、`available` —
  需要存进 `room_occupants` 并显示

**测试:**
- `test_occupants_list` — MUC 缓冲的 `/occupants` 显示列表
- `test_occupants_non_muc` — 1-对-1 缓冲报错

> **现实(2026-12-09:成员列表已有 — nick、affiliation、role、JID)。**
>
> | 计划条目 | 事实 |
> |---|---|
> | `/occupants` / `/who` | ✅ 两条分支在同一个 match 里(`src/tui.rs`) |
> | 「独立缓冲或 popup」 | ❌ 依旧:输出进**当前**聊天日志(`active_chat_log_mut`):`👥 N occupants:` + `  • alice (@owner, moderator, dnd, alice@example.org)`,按 nick 不分大小写排序。没有独立窗口 — 列表就是日志里的文本 |
> | JID + affiliation + role + presence | ✅ 四样全有:`Occupant { nick, jid, affiliation, role, show }`(`src/app/mod.rs`)、`room_occupants: HashMap<String, Vec<Occupant>>`(`room_occupants`)。值来自 `muc#user` 的 `<item>` 负载:`extract_muc_item`(`src/xmpp.rs`)**按字符串**读 `jid`/`affiliation`/`role` 属性,而不是走 `MucUser::try_from` — 带类型的解析器在 `item/@jid` 解析不成 full JID 时把整个 `x` 元素丢掉,也就是连 affiliation 带 JID 一起丢(`test_extract_muc_item_survives_unparsable_item_jid`)。按 XEP-0045,`none` 意为「未授予」,打印时跳过。可用性(`show`,XEP-0045 §7.7)自 2026-12-20 到位:`presence_show_name` 给出协议词(`away`/`chat`/`dnd`/`xa`)而不是 `Debug` 枚举,而整个事件的组装由 `test_room_presence_event_carries_availability_and_item`(`src/xmpp/mod.rs`)验证 — 房间 presence 的解析被抽出成 `room_presence_event`,否则「show 到没到」根本无从检查。在 `Occupant.show` 卡上该字段是**无条件**赋值的,与 `<item/>` 的各字段相反:不带 `<show/>` 的 stanza 意为「又可用了」,不是「服务器什么都没发」(`test_room_presence_tracks_occupant_availability`) |
> | 进出时更新 | ✅ `src/tui.rs`:`available` → 按 nick upsert(非空的 `jid`/`affiliation`/`role` 追加进已知记录 — 无负载的 presence 不擦早先到的东西),否则按 nick `retain`。缓冲标题 — `title = "{title} [{n}]"` |
> | `RosterEntry.rooms: Vec<String>` | ❌ 没有这个字段 — 结构里只有三个(`jid`、`display`、`presence`) |
> | 「1-对-1 报错」 | ✅ 自 2026-12-09:闸门是活动缓冲的**类型**(`active.kind == BufferKind::Muc`,`src/tui.rs`),不是有没有 JID。私聊诚实回答 `ℹ Not a MUC room — no occupants.`;还没收到任何 presence 的房间 — `ℹ No occupant info available for this room.`。从前检查是 `active.jid.is_some()`,而任何聊天都有 JID → 私人对话里打印「No occupant info available for **this room**」,也就是说客户端在撒谎。测试 `test_cmd_occupants_in_private_chat_says_not_a_room`、`test_cmd_occupants_lists_roles`、`test_cmd_occupants_of_room_without_presence_is_honest` |
> | ⚠ 「这是 MUC」如何判定 | ✅ 自 2026-12-09:按 `muc#user` **负载**或按已知的房间成员身份 — `presence_is_muc`(`src/xmpp.rs`,presence 分支里的调用),有 resource 仍是必要条件。旧启发式 `from.resource().is_some() && type != error` 会把任何 device-presence 立成房间:`contact@example.org/mobile` 变成「房间 contact@example.org, nick mobile」,而它的 `type="unavailable"` 变成「nick 退场」,于是缓冲标题里的计数被别人的手机晃来晃去。反面情形也已封死:**来自房间裸 JID** 的 presence(例如主题广播)不再算参会者事件。测试 `test_presence_is_muc_by_payload`、`test_presence_is_muc_by_known_room`、`test_device_presence_is_not_muc`、`test_bare_room_jid_is_not_occupant_presence`(`src/xmpp.rs`) |
> | `BufferKind::Muc` 从哪来 | ✅ 从前这个 variant **没人构造**:房间是 `Chat`,而 `BufferKind::Muc => "#"` 分支从未打印。现在房间缓冲经 `BufferManager::get_or_create_muc`(`src/buffer.rs`)从 `/join`(`src/tui.rs`)、`RoomMessage` 和 `RoomPresence` 创建/提升。`Muc → Chat` 的降级是故意不做的(`get_or_create`,`src/buffer.rs`):聊天不产生 groupchat,房间会。测试 `test_get_or_create_muc_upgrades_chat_buffer` / `test_get_or_create_chat_does_not_downgrade_muc`(`src/buffer.rs`)、`test_room_presence_marks_buffer_muc` / `test_room_message_upgrades_chat_buffer_to_muc`(`src/tui.rs`) |
> | `/leave` | ✅ 自 2026-12-09 清空 `room_occupants`(`src/tui.rs`)— 从前成员列表悬在那里不掉,下次 `/join` 同一房间时又浮出来(`test_cmd_leave_clears_occupants`) |
> | 测试 | ✅ 19 个,从零基础:`<item>` 解析与 MUC 检测 — `src/xmpp.rs` 里 8 个;TUI 行为 — `src/tui.rs` 里 9 个;缓冲提升 — `src/buffer.rs` 里 2 个;外加更新过的 `test_xmpp_event_room_presence_debug`(`src/xmpp.rs`)。计划名 `test_occupants_list` / `test_occupants_non_muc` 没有 |

---

## 6. 缓冲内搜索(Ctrl+F)— stretch goal

**文件:** `src/tui.rs`

- `Ctrl+F` 在状态栏打开搜索行
- 输入文本 → 高亮消息里的匹配
- `Enter`/`Shift+Enter` — 在匹配间导航
- `Escape` — 关闭搜索
- 高亮用 `Modifier::REVERSED` 或彩色背景

**测试:** 可选,TestBackend 里难做

> **现实(2026-12-20 重写):✅ 列出的全部都已实现。**
>
> 2026-12-09 的旧块断言「❌ 未开始」,并且活过了它自己的实现:搜索在
> 2026-12-14 做出来(`SEARCH_IMPROVEMENTS.md` §2),状态栏计数器和防抖是
> 后来补的。如今的样子:
>
> - `Ctrl+F`(`KeyCode::Char('f')` 带
>   `KeyModifiers::CONTROL`,`src/app/mod.rs`)开启模式、清空查询并立刻
>   统计匹配;再次 `Ctrl+F` 不动已开始的搜索 — 条件
>   `&& !app.search_active`。
> - 查询行在状态栏(`Find: <query>`,`src/ui/mod.rs`),「位置/总数」
>   计数器也在那里(`search_info`)。
> - 敲字符和 Backspace 把查询标为已改(`search_pending` +
>   `search_last_edit`),而重算推迟 100 毫秒、由循环的一圈执行
>   (`poll` 自己唤醒自己)— 没有人为每次击键重算一遍匹配。
> - `Enter`/`Shift+Enter` — 匹配间前进/后退并滚动
>   (`search_next_match`/`search_prev_match`/`scroll_to_match`),
>   `Escape` — 退出(`exit_search`)。
> - 高亮 — `Theme::chat_search_highlight`(`chat_other` 上的
>   `Modifier::REVERSED`),也就是计划容许的那个方案;URL 和 nick
>   的内部样式不被它覆盖。
> - 搜索期间关闭标签 — 自 2026-12-20 经 `App::close_buffer`
>   漏斗:只有关掉的是**可见的**对话才熄灭搜索(按 `Buffer::id`
>   对账,不按索引)。从前 `/close`、`/remove` 和入站的
>   `RosterRemove` 直接经 `BufferManager::remove`
>   摘标签,后者自己挪 `active`,于是别人的行索引被续画到隔壁对话上方。测试
>   `test_closing_the_searched_buffer_ends_the_search`、
>   `test_closing_another_buffer_keeps_the_search_alive`、
>   `test_closing_a_tab_to_the_left_of_the_open_one_keeps_the_search`、
>   `test_a_roster_push_closing_the_open_contact_ends_the_search`
>   (`src/app_tests.rs`)。
>
> 计划里唯一没补上的,是对高亮渲染本身在 `TestBackend`
> 里的独立测试 — 计划里言明的难度终究没有被克服;`run_loop`
> 的分支(按键、防抖)测试原则上不可能整体看见。

---

## 实现顺序

计划不硬,但是建议:
1. 输入历史 — 最简单,收益立竿见影
2. Tab 补全 — UX 增益最大
3. 搜索 UI — 把 /search 收尾
4. 花名册 presence — 视觉反馈
5. MUC 成员列表 — 补全 MUX 的 UX

> **截至 2026-12-09 的状态总结。** 第 1、2 项完全关闭(附带两条免责:
> Tab 之后的光标,以及 slash 命令混进输入历史)。第 3 项在路由与错误
> 可见性部分关闭(2026-12-09):`SearchResult` 里的 `query`、投递到发起
> 查询的缓冲、search 缓冲里的 Enter 不再无声丢消息。缺的是最有趣的部分 —
> 跳回原缓冲:为此 `results` 里既没有 id 也没有 JID,也就是说改动顶在
> payload 格式上,而不是缺处理器。第 4 项在图标、离线与花名册颜色部分关闭
> (2026-12-09);缺的是主题里独立的 presence 颜色 — 花名册自 2026-12-10
> 起在连接时以完整 roster-get 到来(§2.2),由入站 presence stanza 和服务端
> push 更新补充,自 2026-12-09 以裸 JID 为键,不再按设备繁殖联系人。
> 第 5 项关闭(2026-12-09):`affiliation`/`role`/jid 到达
> `Occupant`,「这是 MUC」按 `muc#user` 负载识别而不是按 resource
> 的有无,房间缓冲终于拿到类型 `BufferKind::Muc`。自 2026-12-20
> 参会者的 `show` 也到了 — 在 `/occupants` 里以词打印,在参会者面板里以
> 可用性图标显示。缺的是把列表输出到独立窗口。第 6 项 — 未开始。
>
> 由此推出的工作顺序:搜索(第 3 项)已撤出队列,MUC(第 5 项)已关闭;
> 往后是 — 搜索结果的 jump(需要一个结构化 payload 取代
> `Vec<String>`)、参会者的 presence 状态、roster versioning(RFC 6121
> §2.6 / XEP-0237 — **不是**
> XEP-0323,那是「Internet of Things – Sensor Data」;对它的链接在这个
> 文档里从 2026-12-09 活到现在,纯粹是个编造的编号),以及对 roster push
> 回答 `<iq type='result'/>`,然后才轮到 Ctrl+F。这一天的廉价修改 —
> `Offline` 分支、花名册上的 `.style()`、花名册按裸 JID
> 为键、按缓冲类型的 `/occupants` — 已经完成;它们不再出现在这里。
>
> **2026-12-28 补充:** jump 走的正是这里要求的那条路:payload 已结构化
> (`items: Vec<SearchResultItem>`,带 highlight 标记),在结果缓冲区按 Enter
> 经 `App::search_item_at_line` 打开对话。搜索已从队列里撤销;搜索的最终状态
> 在 `SEARCH_IMPROVEMENTS.zh-CN.md`(阶段 1 已全部实现)。
>
> 原文里的错字:第 5 项的「MUX UX」本意是 MUC。
>
> **历史去重的 TUI 后果(2026-12-09)。** 三处修改落在这里,尽管委托是
> 协议层的。**1)** 1-对-1 缓冲以裸 JID 为键(`XmppEvent::Message`
> 处理器里的 `from.to_bare()`),正如花名册此前也以裸 JID
> 为键:否则 `.../телефон` 和 `.../десктоп` 各开一个标签,而同一段对话的
> 历史躺在 bare-JID 下面,在 `/clear` 的检查里认不出来。自 2026-12-10
> 这不再是就地 `to_bare()` 而是 `conversation_key`,且规则有了例外:房间
> 参会者的 resource(`room@conf/nick`)不是别人的设备,而是一段独立的
> 对话(XEP-0045 §7.5;缓冲规则在 CLIENT.md §7.5)。
> **2)** 出现事件 `XmppEvent::OwnMessage { peer, body, stamp }` —
> 经 carbon `<sent/>` 或 MAM 导出返回的自家
> stanza;按 `<me>` 绘制,不产生通知(这是自己的话,没有东西值得把用户
> 叫醒)。此前它落进入站分支,被画成别人的。**3)**
> 发送的回声就地出现:`send_to_target` 自己把 `<me> …`
> 行放进收件人的缓冲。此前输入框里的文字消失,而窗口里在 `<sent/>`
> 之前什么都不出现 — 也就是说,服务器关了 carbon 就永远不出现。没有重复:
> 出站 stanza 带着自己的 `@id`(内含 pid —
> `next_message_id`)发出,carbon 原样转发 station、带着同一个
> `@id`,而 `message_ids` 的去重在进库之前就把第二条路熄灭。
