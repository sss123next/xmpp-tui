> 语言:**简体中文** | [Русский](UX_FIXES_PLAN.md)

# 计划:9 个 UX 缺陷(MUC 里的昵称、/search、/ft、花名册、本地化、/help、TAB、时间、重复)

状态(2026-12-28):**9/9 完成**。各步的仿真掩护 —
p35a/p35b(MUC 昵称)、p35-search-scope(/search)、p34-tab-filter(TAB)、
p37-roster、p38-help、p39-i18n — 都是绿的;时间和重复靠单元测试关闭。
下面仍是当初落笔时的计划。

来源:对真实使用的拆解(Prosody 13.0.8,默认区域设置)。每一步的格式:
**测试 → 代码 → 构建 → 跑测试 → 仿真(如适用)→ 提交**。在覆盖该修改的
至少一个场景跑通并提交之前,一步不算完成。

通用命令(NixOS,所有 cargo 调用只能这样):

```bash
cd /home/sss/git/xmpp-tui
CARGO_TARGET_DIR=/tmp/xmpp-tui-target nix develop --command cargo test --lib
CARGO_TARGET_DIR=/tmp/xmpp-tui-target nix develop --command cargo build --release
S=/home/sss/git/.xmpp-srv
SIM_ROOT=$S SIM_SERVER_LOG=$S/prosody/logs-sim/prosody.log \
  bash research/sim/drive.sh $S/sim-prosody.toml $S/run-pXX research/scenarios/... # см. research/sim/README.md
```

执行顺序:**Ш8 → Ш2 → Ш7 → Ш1 → Ш9 → Ш3 → Ш4 → Ш6 → Ш5**。
理由:先做检查瞬时的廉价本地修改(时间、搜索、TAB),然后是网络类
(昵称、重复),再是命令重构(`/ft`、`/roster`),只有在命令集变动之后 —
才轮到 `/help` 的校订(Ш6)与本地化(Ш5,翻译依赖提示的最终文本)。

「完成」的检验框架:`cargo test --lib` 绿色(1958+ 个测试)、`pXX` 场景
绿色、提交后 `git status` 干净。

---

## 侦察中已知的信息(免得找两遍)

| № | 位置 | 假设状态 |
|---|---|---|
| 1 | `resolve_muc_nick`(`src/xmpp/mod.rs:543`),调用点在 `:1650`(join)、`:2146`(autojoin)。优先级已经正确:书签 → `[account] nick` → JID localpart → `xmpp-tui` | 机制存在且有单元测试。也就是说真实环境里链条在**到达** `resolve_muc_nick` **之前**就断了:join 时 `bookmark_engine` 为空(竞态:书签作为 PEP 事件在 join 之后才到),或 `account.nick` 为空**且** localpart 为空(无 localpart 的 JID / 匿名),或 Prosody 书签里的 `nick=` 串到达时为空而 `nick_for()` 返回 `""` —— 这被当作「已设置」。需要仿真,猜没有意义 |
| 2 | `parse_search_query` + `jid_hint`(`src/history.rs:40`、`:90`)— 参数顺序已经不重要;`search_peer`(`src/history.rs:1019`)用**原始**输入的 JID 过滤 `WHERE m.jid_remote = ?1` | 顺序不是 bug(有测试)。真实缺陷:数据库里的 `jid_remote` 以从 stanza 提取的形态存储(常带 resource),而查询走 `bare`(`jid_hint` 里 resource 被丢弃)→ 字符串不匹配 → 「搜不到」。治法是两边归一化(`strx::bare_jid`) |
| 3 | 根级 `/upload`、`/ibb`、`/ft-status`(`src/app/commands.rs:1960+`、`:1481`),而 `/ft upload\|ibb\|status` 早已存在(`FT_SUBCOMMANDS`) | 删掉根级别名,只留 `/ft` 内部的分派。同步 `COMMAND_HELP`、`completion.rs`(那里有单独的 `ft` 列表)、`docs/USAGE.md`、场景 `p3/p13/p27/p28` |
| 4 | `RosterRemove`(`src/xmpp/mod.rs:~1761`)— 唯一的花名册命令,且在根级。花名册画在侧栏,自己没有空间 | 照 `/muc`/`/ox` 的样子新增空间命令 `/roster`:`list`、`add <jid> [nick]`、`rename <jid> <nick>`、`move <jid> <группы>`(别名 `group`)、`add-group`/`remove-group`、`remove`。IQ `jabber:iq:roster`(XEP-0013 + XEP-0368-忽略)— `item jid name group` |
| 5 | `autodetect_locale`(`src/i18n.rs:813`)、`set lang` + `apply_language`。i18n 的仿真场景**完全没有** | 在 sim 里检查自动探测:`drive.sh` 已经支持 `SIM_CLIENT_ENV`(`research/sim/drive.sh:133`)→ `LANG=ru`/`LC_ALL=ru`/空环境。外加运行时改 `lang` |
| 6 | `COMMAND_HELP`(`src/app/commands.rs:340+`)— `/help` 的唯一来源;`src/help.rs` — browse 主题 + 已有守卫测试「COMMAND_HELP 里的 usage == 分发器的解析」 | 在 Ш3/Ш4 之后跑守卫,逐行核对与实参是否相符,补漏(`/roster`)、删冗(`/upload`、`/ibb`、`/ft-status`) |
| 7 | `handle_tab`(`src/app/mod.rs:3119-3156`):非空词 → 带过滤的 `find_candidates`(`src/completion.rs:375` 处理 `/open `),唯一候选直接代入,多个 → `filter: String::new()` 的弹窗(`:3150`) | `/open` 的过滤器存在且有测试(`completion.rs:741`)。也就是说捣乱的一层是选择:要么用户的 `word` 没送到(光标不在 token 末尾 / `word_bounds` 在 `@` 处砍断),要么弹窗把它擦掉。从 `find_candidates("andr", …, "/open andr")` 的失败单元测试开始,然后 — `apply_completion`/弹窗 |
| 8 | ~~`Cargo.toml:80` 没包含 `local-time`~~ — **前提被推翻**:`time` 0.3.55 里已没有这个 feature(函数已稳定),`now_local()` 不需要它也能工作。所有格式化器(`format_ts`、`format_ts_unix`、`format_ts_config`、`now`、`format_stamp`)都走唯一的 `display_offset()`(`src/xmpp/util.rs:131`),生产代码里没有直接的 UTC 处。在当前 HEAD、当前环境(+0300)下,时间线是本地的 — GMT 无法复现 | 用户侧的剩余原因:要么二进制比修复旧,要么他的环境里 `now_local()` 真的失败(没有 TZ 也没有 /etc/localtime)并默默回落 UTC。修改:回落变得**听得见**(`tracing::warn!` 带原因)+ 测试神谕 `date +%z` 把时间线钉在系统时区上 + `TZ=Asia/Tokyo` 跑测试 |
| 9 | 实时入站没有去重:`src/app/event.rs:178+` 里的 `XmppEvent::Message` **只**对 Stamped(MAM,`:311`)去重。双投递 = raw stanza + carbon `<received/>`(服务器发它们时带**不同的** stanza id,所以 `seen`/`store_message` 的按 id 去重不生效);打印的是原始 `from`,于是「带 resource 一份、不带一份」 | 在 UI 层按内容去重治疗:活动缓冲里,不打印与刚显示过的一行在短窗口内相同(sender-bare + body)的行;并且像历史行那样显示归一化(bare)的发送者 |

---

## Ш8. 聊天里的时间 — 本地时区

**症状:** 默认设置下缓冲里的时间戳按 GMT 绘制。

**测试。** `src/xmpp/util.rs::tests`:
- `t_пояс_совпадает_с_системным` — 神谕 `date +%z`(libc,独立于
  `time`)必须等于 `display_offset()`;在非 UTC 机器上能抓住任何默默
  回落 UTC 的行为;
- `t_пояс_берётся_из_tz` — 在 `TZ=Asia/Tokyo cargo test` 下要求
  +09:00 且 `format_ts(0) == "09:00"`;不在这种跑法下则跳过。

**跑批说明了什么(按事实更新)。** 在当前 HEAD、当前环境(+0300)下,
两个测试**修改之前**就是绿的:`time` 0.3.55 已没有 `local-time`
feature(函数已稳定),`now_local()` 工作正常,时间线的所有格式化器都走
唯一的 `display_offset()`,生产代码里没有直接的 UTC 处。用户的罪名
(GMT)无从复现 → 罪魁要么是老二进制,要么是他的环境里时区真的丢了
(没有 `TZ` 也没有 `/etc/localtime`),那里的回落是**无声的**。

**代码(结果)。**
1. `src/xmpp/util.rs::display_offset` — 回落 UTC 变得可闻:`tracing::warn!`
   带原因与提示(TZ / /etc/localtime)。无声的 GMT 从此不可能。
2. 上面两个测试留下当守卫。
3. 已检查:显示用格式里没有其他 `UtcOffset::UTC` / `now_utc` 处
   (`now_utc` 只用于 storage/wire 的 unix 时间戳 — 那里不需要时区)。

**构建/测试。** `cargo test --lib 'util::tests::t_пояс'`(普通跑批和
`TZ=Asia/Tokyo` 下各一次)→ 完整 `cargo test --lib`。

**仿真。** 不需要:时区由测试神谕检查,比任何 tmux 跑批都准
(sim 里客户端和 `date` 坐在同一环境,即使 UTC 回落也会「一致」)。
给用户的报告:从 HEAD 重编二进制;如果时间线仍是 GMT — `xmpp.log`
里会有带原因的 `now_local: …`。

**提交。** `fix(time): фолбэк пояса в UTC больше не молчаливый + тесты на системный пояс` + 尾注。

---

## Ш2. `/search <jid> <keyword>` — 在对话者的历史里按关键词搜索

**症状:** 在目标 JID 的历史里搜不到关键词;`help` 里的参数顺序承诺自由。

**解析已经正确**(`jid_hint` 自己丢弃 resource 并理解 `myself`),
所以改的是查询里 JID 的匹配。

**测试(失败的)。** `src/history_tests.rs`:
- `search_peer_bare_matches_resourced_rows`:以
  `jid_remote = "peer@localhost/res1"` 和 `"peer@localhost"`
  写入消息,分别用 `search_peer("peer@localhost/res1", …)` 和
  `search_peer("peer@localhost", …)`
  搜索 — 两次取样都必须返回**两**行(现在是 — 空/只有一行)。
- `search_command_args_both_orders`:`parse_search_query("keyword
  jid@x")` 与 `("jid@x keyword")` 给出相同的
  `(jid=Some(jid@x), query=keyword)`(固化 `help` 承诺的契约)。

**代码。** 在 `search_peer`(`src/history.rs:1019`)里:归一化参数
(`strx::bare_jid(&jid)`),并把 `WHERE m.jid_remote = ?1` 换成
`WHERE replace(m.jid_remote, ...) ...` — 正确写法:
`WHERE m.jid_remote = ?1 OR substr(m.jid_remote, 1, instr(m.jid_remote || '/', '/') - 1) = ?1`。
如果 `jid_hint` 返回了 `myself`,方向过滤器保持原样。检查
`conversation_partner` 是否已经返回 bare(那样主路径就是简单的
`= bare`)。

**构建/测试。** `cargo test --lib history` → 完整 `cargo test --lib`。

**仿真。** 扩展 `research/sim/scenarios/p30-search.txt`(已存在,
Prosody):加入步骤 `/search <jid> <keyword>`、`/search <keyword>
<jid>`、`/search <jid/ресурс> <keyword>` 以及对找到消息的
`check-pane:ri:` + 对确定不存在的消息的「未找到」。照旧跑
(`sim-prosody.toml`)。

**提交。** `fix(search): поиск по JID игнорировал ресурс в хранённых JID`。

---

## Ш7. TAB:按已输入的实参过滤

**症状:** `/open andr<TAB>` 不按 `andr` 过滤。

**测试(失败的),一层一层。**
1. `src/completion_tests.rs`:`find_candidates("andr", &["andrew@x",
   "anna@y"], &[], &[], "/open andr")` → 只有 `andrew@x`。
   *(如果已经通过 — 缺陷更深,去第 2 点;测试仍留下当契约守卫。)*
2. `word_under_cursor("/open andr", 10)` → `(6, 10)`;单独一条 —
   光标**不**在末尾。
3. `word_bounds("/open andr", 10)` — 检查 `@`/`.` 不切断 token(在
   candidate-mode 里会 `trim_start_matches('@')`,而如果
   `word_bounds` 把 `@` 当分隔符,送到的 `word`
   就是空的 → 过滤器「塌掉」)。
4. `src/app_tests.rs`:关键测试经 `key_event(KeyEvent::Tab)` —
   输入 `/open andr`、`handle_tab`,然后 (а)
   唯一候选时整行被补全,(б) 多候选时弹窗 `Popup::Completion {
   filter }` 含**输入的词**且 `filter_from` =
   词的起点,即列表一出现就是过滤过的。

**代码。**
1. 如果罪魁是 `word_bounds` — 在 candidate 分支(`src/app/mod.rs:3114`)
   加进与 `word_under_cursor` 相同的解析,或把来自 `token_span`
   的 `word` 传给 `find_candidates`。不要全局重写 `word_bounds`:
   文件路径分支(`/theme`、`/upload`)在用它,必须按 `/` 切。
2. 在 `handle_tab`(`src/app/mod.rs:3144-3156`)里对 `Mode::Candidate`
   往弹窗塞 `filter: word.to_string()`(或去掉前导 `@` 的
   `word`)和 `filter_from: bounds.0`,而不是空串 —
   这样手工再过滤也工作,用户也能看见列表为什么短。
3. 跑其余上下文:`/msg `、`/target `、`/remove `、`/ox fetch `、`/mam`
   (`CompletionContext::Argument`)— 统一机制,带过滤的弹窗
   必须处处工作。

**构建/测试。** `cargo test --lib completion` →
`cargo test --lib app_tests` → 完整跑批。

**仿真。** `scenarios/p34-tab-filter.txt`(Prosody):`keys "/open
andr"`、`keys "C-b"` — 不对,tmux 按键:`keys "/open andr"` +
`send-keys \t`(像 `p4-completion.txt` 里那样),然后对代入的完整 JID
(唯一候选)`check-pane:ri:`,第二步 — `/open a<TAB>`
两个候选时:弹窗里不该有没有 `a` 的行(对确定多余的名字
`check-pane-not:ri:`)。

**提交。** `fix(completion): TAB учитывает уже набранный аргумент`。

---

## Ш1. `/join <room>` — 昵称取书签,否则 JID localpart(不是 `xmpp-tui`)

**症状:** 进房间用的是 `xmpp-tui`,书签里的昵称被无视;书签没有昵称时,
期望是 JID 的 login 部分。

优先级链(`resolve_muc_nick`)已经正确,所以先**复现**,再修改。

**复现仿真(第一件事)。** 新建 `scenarios/p35-nick-prosody.txt` —
`p1-nick-from-bookmark.txt` 的副本,但跑在 Prosody
(`sim-prosody.toml`)上,书签从 TUI 创建(`/bookmark add <room>`
不带昵称 — 正是「无昵称书签」),并有第二个变体:**带**昵称的书签。
步骤:(1)建带昵称书签 → `/join` → `check:re:MUC presence accepted:
<room> as <ник>`;(2)无昵称书签 → `as <login>`;(3)两者都没有 →
`as xmpp-tui`。第一趟跑批会显示真实分支(`xmpp.log`
里看得见 `nick_for`、`resolve_muc_nick` 和 PEP 应答内容),之后修改
就是点穴式的。

**测试。** `src/xmpp/mod_tests.rs`:`resolve_muc_nick`
矩阵已有 — 扩一个「书签里昵称为空串」的情形(不该压过 localpart),
以及「无 localpart 的 JID」(`anonymous@host` → `anonymous`,无
localpart 的 `xmpp.example.org` → 确定性输出,而不是 `xmpp-tui`)。
针对 `BookmarkEngine::nick_for` 的单元测试(空 `<nick/>` →
`None`)— 在 `src/xep_0402_tests.rs`。

**代码(按复现结果,典型选项)。**
- 竞态:`join` 发生在书签 `build_request_iq()`
  应答到达**之前**(`src/xmpp/mod.rs:2358`)→ 存 pending-join
  并在书签第一个应答之后执行,或者引擎为空时把 join 推迟一拍(带上限)。
  绝不能「默默 xmpp-tui」。
- `nick_for` 返回 `Some("")` → 空昵称必须按缺失处理。
- 自动 join(`:2146`)— 同一条路,检查它没有别读 `account.nick`。
- 如果查明 Prosody 在我们的配置里不发 PEP 书签 — 在
  `docs/BOOKMARKS.md` 记明,并在 join 前加显式 fetch。

**构建/测试/跑批。** `cargo test --lib xep_0402` + `cargo test --lib
xmpp` → release → `p35-nick-prosody.txt`(Prosody)和
`p1-nick-from-bookmark.txt`(ejabberd,回归)。

**提交。** `fix(muc): ник для входа в комнату — закладка, затем localpart JID`。

---

## Ш9. 活动缓冲里的重复入站(resource + bare)

**症状:** 活动缓冲里消息看得见两遍(`from`
形态不同),关闭/重开缓冲后 — 一遍。

**测试(失败的)。** `src/app_tests.rs`(或
`src/app/event_tests.rs`):向活动聊天缓冲连续投递两个相同 `body`
的 `XmppEvent::Message`,`from = "peer@localhost/res"` 和 `from =
"peer@localhost"`,都不带 stamp →
时间线里必须出现**一行**。第二个测试 — 同一发送者的两条不同消息
(不该塌成一条)。第三个 — 实时 + MAM(`Some(stamp)`)同正文:去重已有,
钉住它。

**代码。**
1. 在活动路径(`src/app/event.rs:~230`)显示归一化的发送者(1-对-1 用
   `strx::bare_jid`,MUC 用昵称),正如历史行的做法:
   「resource + bare」不再是两段不同的文本。
2. 加实时行的内容去重:`ChatBuffer::push` 辅助(或字段
   `last_seen_incoming: Option<(String /*bare*/, String /*body*/)>`
   + 计数/时间)— 不打印与上一条入站在 (bare, body)
   上相同的行。不要全局的按 body「seen」:只去相邻重复,否则会把合法的
   重复短语丢掉。
3. 检查 `src/xmpp/mod.rs` 里第二个事件的来源:carbon `<received/>`
   (`:2590`)已经被按 id 的 `store_message`
   去重按住,但碳片的 stanza id 与 raw 不同 —
   如果第二次显示恰恰来自那里,更正确的熄灭位置是显示层(`show`
   已经算出来了),而不是 UI。按仿真第一步的结果定夺;UI
   去重留作第二道防线。

**构建/测试。** `cargo test --lib app` → 完整跑批。

**仿真。** `scenarios/p36-carbon-dup.txt`(Prosody,配置里 `carbon`
目前是关的 — 要在 `prosody.cfg.lua` 里**打开** `mod_carbons`,并给
`peer` 起第二个 resource / 或在 `peer.py`
里起第二个客户端资源):活动缓冲时发消息 → 对行翻倍
`check-pane-not:`(数行数不行;按 body 里的唯一标记检查第二份副本不存在
+ 若有 `wait:pane-lines-count` 就用它 — 否则经「duplicate
suppressed」这类日志的 `check:re:`)。如果 `peer.py`
不会起两个资源 — 扩展(一个 `Connection` + 第二个 `slixmpp` 资源,或
`receipt` 模式),这是允许的 sim 外围修改。

**提交。** `fix(ui): входящие не дублируются в активном буфере (ресурс + bare)`。

---

## Ш3. 文件传输 — 只在 `/ft` 里面

**症状:** 文件命令在根级支棱着(`/upload`、`/ibb`、`/ft-status`)。

**测试。** `src/app/commands_tests.rs`(或 `help_tests`):
- `/upload x` 不再被当作根级命令接受(给出
  unknown-command,带提示 `/ft upload`);
- `/ft upload x` 照旧工作;
- `COMMAND_HELP` 里没有根级条目 `upload`、`ibb`、`ft-status`;
- 无参数的 `/ft` 打印带子命令列表的 usage。

**代码。**
1. 删除根级分支 `/upload`、`/ibb`、`/ft-status`
   (`src/app/commands.rs:1481`、`:1960`、`:1990`),把实现留在
   `/ft <sub>` 的分派之后(已有 — `/ft upload x`
   重定向到内部分支)。`/ft` 其余子命令用同一套实参解析。
2. 从 `COMMAND_HELP` 删相应行;必要时补 `FT_SUBCOMMANDS`;
   在 `completion.rs` 里把 `upload`/`ft-status`
   从根列表删掉、留在 `/ft` 下面。
3. 明白的错误:`/ft` 的未知子命令必须给出列表。
4. `docs/USAGE.md`、`docs/FILE_TRANSFER.md`、
   `research/sim/scenarios/p3`、`p13-interactive.txt`、`p13-file.txt`、
   `p27`、`p28` — 把调用换成 `/ft …`。

**构建/测试。** `cargo test --lib`(含读 README/docs 的
hygiene 测试)→ release。

**仿真。** 更新过的 `p13-interactive.txt` + `p27`/`p28`(XEP-0066 /
out-band 与 file-tunnel)— 作为文件路径的回归跑一遍,好让分派没有弄坏
真实传输。

**提交。** `refactor(commands): файловые команды переехали в /ft`。

---

## Ш4. 花名册:`/roster` + add/rename/move/分组

**测试。** `src/app/commands_tests.rs` + `src/xmpp/mod_tests.rs`:
- `/roster` 和 `/roster list` — 解析成
  `XmppCommand::Roster(RosterAction::List)`;
- `/roster add <jid> [nick]`、`/roster rename <jid> <nick…>`、
  `/roster move <jid> g1,g2`(别名 `group`)、`/roster remove <jid>`、
  `/roster groups`、`/roster add-group <jid> <g>` /
  `remove-group` — 能解析;
- IQ 构造器:`add` 的订阅请求
  (`<iq type="set"><query xmlns="jabber:iq:roster">
  <item jid="…" name="…"><group>…</group></item></query></iq>`)、
  `rename` 只改 `name` 并保留分组、`move` 替换分组集合、`remove` →
  `subscription="remove"`;
- `/remove <jid>` 保留为 `roster remove`
  可用的别名(向后兼容 — 否则弄坏既有的肌肉记忆和场景)。

**代码。**
1. `src/app/commands.rs`:新空间 `/roster`(`RosterAction` enum 进
   `src/xmpp/mod.rs`、实参解析器),`COMMAND_HELP` 里的 usage 行,
   `ROSTER_SUBCOMMANDS` 里的条目,第 2 个实参的
   completion 上下文(JID 候选)。
2. `src/xmpp/mod.rs`:`XmppCommand::Roster(RosterAction)`
   + 发 IQ `jabber:iq:roster` 的处理器;成功 `result` → 更新
   `roster::Roster`(复用 `upsert_from_query`
   带替换分组的标志)+ 聊天里的状态行;`error` →
   人话错误。
3. `rename` = `item jid name="<новый>"` 配**旧**分组;`move` =
   同样的分组被替换。允许 `rename <jid> <nick> | g1,g2`?—
   **不**,保持分开的命令(更简单更可预测),`move`/`group` 是同义词。
4. `docs/USAGE.md` + `/help`:空间的说明。

**构建/测试。** `cargo test --lib` → release。

**仿真。** `scenarios/p37-roster.txt`(Prosody):`/roster add
peer@host напарник`、`/roster rename peer@host Партнёр`、`/roster move
peer@host friends,work`、`/roster groups`、`/roster remove
peer@host`;检查 — 按 pane(侧栏/缓冲里的昵称更新了)以及服务器日志 /
`peer.py` 应答(Prosody 必须无 error 接受 IQ)。单独一条
`check-pane:ri:` 检查 `iq type='error'` 不存在。

**提交。** `feat(roster): пространство /roster — add/rename/move/группы`。

---

## Ш6. `/help` 的时效化(在 Ш3/Ш4 之后)

**测试。** `src/help.rs` 里已有的守卫(「COMMAND_HELP 里的 usage
与真实解析相符」)+ 新增:每个空间的每个子命令(`ft`、`roster`、`muc`、
`ox`、`mam`、`config`)都在父命令的 usage 里被提及;`COMMAND_HELP`
里每条命令都在 `docs/USAGE.md` 里被提及(hygiene 测试),反之亦然。

**工作。**
1. 对照实际解析逐行走查 `COMMAND_HELP`
   (`src/app/commands.rs:340+`):实参、必选性、别名
   (`COMMAND_ALIASES`)、描述里的空格,`requires_args`
   与解析器矛盾之处(侦察里的例子:`/status` 和 `/mood`
   被宣布「无实参」,但实际接受实参 — 而 `/mood` 明明有
   `MOOD_PRESETS` 却没有 help 条目)。
2. 加 `/roster`,删搬进 `/ft` 的那些(Ш3),核对 `/search`(两种顺序)、
   `/join`(昵称)、`/ox`、`/mam`。
3. 更新 browse 主题 `src/help.rs` 和
   `docs/USAGE.md`/`docs/COMMANDS.md`、README — hygiene
   测试读它们的内容。

**构建/测试/仿真。** `cargo test --lib help` +
`cargo test --lib hygiene` → sim 里 `p38-help.txt`:`/help`、`/help
ft`、`/help roster`、`/help search`,对关键子串(含 `/ft upload`、
`roster move`)`check-pane:ri:`。

**提交。** `docs(help): /help приведён в соответствие с реальными командами`。

---

## Ш5. 本地化:区域设置变化时的自动探测(经仿真验证)

**测试。** `src/i18n_tests.rs`:`autodetect_locale` —
`LANGUAGE`/`LC_ALL`/`LC_MESSAGES`/`LANG` 矩阵(优先级、`C`/`POSIX` →
None、`ru_RU.UTF-8` → `ru`)已覆盖 — 加「未知代码 → 回落英语且不 panic」
以及「`lang=auto` + 改环境变量 → `apply_language`
必须重新探测」(只要 `autodetect_locale`
在调用时刻读环境,纯单元测试就可行 — 确认没有缓存)。

**仿真(主要)。** `scenarios/p39-i18n.txt`,用不同 `SIM_CLIENT_ENV`
跑几遍:
1. `LANG=ru_RU.UTF-8` → `/help` 输出俄语行(对俄语标题
   `check-pane:ri:`),`/status`/命令错误 — 俄语。
2. `LC_ALL=C` → 英语。
3. 完全没有 locale 变量 → 英语(默认),外加 pane 里没有「原始 msgid」。
4. 运行时切换:`/lang ru` → 俄语行;`/lang auto` →
   重新按环境自动探测(`check-pane:ri:`)。
如果 `.po` 没覆盖 Ш3/Ш4/Ш6 的新行 — 更新目录(`po/`),否则
「自动探测能用、翻译没有」会被当成 bug。

**代码。** 按跑批结果:堵具体的洞(locale 缓存、绕过 `tr()`
的字符串、msgfmt 构建步骤)。检查 `nix develop`/release
构建是否真的编译 `.po`(`build.rs`/gettext),否则发布版里俄语区域设置
根本不可用。

**构建/测试。** `cargo test --lib i18n` → `cargo build --release`。

**提交。** `fix(i18n): автодетект локали проверяется симуляцией`(+ 翻译)。

---

## 终局

1. `cargo test --lib` — 全绿(1958+),
   `cargo clippy --all-targets -- -D warnings`(如果项目要求 —
   看 [`DEVELOPMENT.zh-CN.md`](DEVELOPMENT.zh-CN.md))。
2. 一趟跑完受影响的场景:`p30-search`、`p1-nick`、`p13-*`、`p27`、`p28`、
   `p33`…`p39`,外加总的 `p12-matrix`/`p17-e2e` 当冒烟。
3. 发布构建:`cargo build --release`(不破坏静态性 — 检查
   `local-time`)。
4. 用状态更新 `docs/design/UX_FIXES_PLAN.zh-CN.md` 和
   `docs/USAGE.zh-CN.md`;按 9 个条目出最终报告。

## 风险与限制

- **Ш1/Ш9** 只在真实服务器上复现;如果 Prosody
  不复现症状(比如重复是 ejabberd 的特性造出来的),复现测试就写在那个
  有症状的服务器上,而修复做成通用的(UI 去重),并在报告里诚实注明。
- **Ш7**:如果失败单元测试在 `find_candidates`
  层什么都没抓到,罪魁是 tmux 层(截图检查弹窗)—
  那么修复在弹窗的显示,测试经 `app_tests`。
- **Ш8** 因 `OnceLock` 不允许用单元测试检查 `TZ` — 用仿真检查。
- `cargo fmt` 被禁;`git push` 未获授权 — 提交留在本地,
  heredoc 消息带尾注 `Co-authored-by: Qwen-Coder <qwen-coder@alibabacloud.com>`。
