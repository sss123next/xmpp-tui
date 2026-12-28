> 语言:**简体中文** | [Русский](CLIENT.md)

# 客户端:架构笔记(v2 — 依据研究数据的修正)

日期:2026-12-02。状态:**计划书**,代码未写。工作文档。

> **与代码同步 — 2026-12-28**(上一次 — 2026-12-10)。代码已写成并在运行:
> 61 个 `.rs` 文件 100 912 行,
> 1997 个测试(lib 里 1974 + 二进制里 23)。计数器是该日快照,方法见
> [`../testing.zh-CN.md`](../testing.zh-CN.md)。下面的文档仍是设计稿 — 它讲的是*意图*,并与实现时有出入。
> 偏差都收进 **«现实(Реальность)»** 块;权威的配置 API 全图在
> [`OPTIONS.zh-CN.md`](OPTIONS.zh-CN.md)。若某个「现实」块与上文矛盾,
> 请相信块与代码,不要相信上文。
>
> 诚实地说清没有什么:OMEMO(XEP-0384)— 密钥基础设施在
> `src/xep_0384.rs` 里有,客户端的调用没有;主密码 TUI 提示、
> `/secrets change-master-pass`、`/config`、vi 模式、
> `[history]`/`[keys]`/`[events]` — 都未实现。这份清单里的 `/rawxml` 已于
> 2026-12-20 离场:入站 stanza 日志有了,`⚙` 标签页。`Ctrl+F` 同一天离场 —
> 对打开缓冲区的搜索自 2026-12-14 活着(`TUI_IMPROVEMENTS.zh-CN.md` §6),
> 只是「没有什么」的清单没来得及重读。配置死键一个不剩:最后两个
> (`ui.mouse.url_open_cmd`、`ui.spelling.custom_dict`)于 2026-12-09 学会被读;
> 死的 `auth`/`sm` 段已从 schema 划掉 — 现在索要它们是启动错误
> (完整地图在 [`OPTIONS.zh-CN.md`](OPTIONS.zh-CN.md))。

版本 2 — 在加载以下内容后重写:
- mcabber 知识库(18 个实体:架构、构建、命令、加密、roster、XEP…)
- IM 架构研究(IRC/XMPP/Matrix/Tox/Bitmessage)
- 社区对 mcabber 的负面反馈(8 类,sim-im KB)
- 对 Poezio 的负面反馈(12+ 类)
- WeeChat 架构(hook 系统、缓冲区、GUI)
- 参考 TUI 客户端代码:mcabber、weechat、irssi、poezio

---

## 1. 框架

### 目标

1. **配置** — 声明式、TOML、带 schema 与严格校验。没有二进制插件,
   也没有 mcabberrc 那种 exec 格式。
2. **历史** — SQLite 加 FTS5。MAM-backfill 是常规模式,不是添头。
3. **TUI** — 好用且简单,mcabber 风格(roster 在左、日志在右、`/say`),
   但没有它的架构病(从 I/O 回调里打印、stderr 盖在 alternate screen 上、
   自造输入编辑器)。
4. **迁移** — 独立子系统,第一个适配器是 mcabber。
5. **Stream Management(XEP-0198)** — 不是选项,是交付的基本保证。
6. **MAM(XEP-0313)** — 加载历史的必选协议,没有它客户端不算能用
   (见 §5)。
7. **SASL** — 所有常见机制(见 §3.2)。
8. **Secret Storage** — 两级体系:D-Bus Secret Service
   (org.freedesktop.secrets)优先,带主密码的内置加密存储作 fallback。
   配置里绝不出现明文密码(见 §4а)。

### 有意丢弃

| 放弃 | 省下 | 替代 |
|---|---|---|
| 二进制模块(C ABI `modules.c`,445 行) | ~1 PM | 控制套接字 + 内置事件钩子 |
| `mcabberrc` 逐字符兼容 | ~3–4 PM | 用表格迁移配置 + 严格 schema |
| `histo/` 格式作存储 | ~1 PM | SQLite + 导出 |
| `mcabber.state` 格式 | ~0.5 PM | 状态放同一个 SQLite 库 |
| OTR(FFI) | ~0.5 PM | OMEMO → OpenPGP — OTR 优先级不高过它们 |
| Python(如 poezio) | — | Rust。渲染里的 GC 抖动不可接受 |
| 自造输入编辑器(mcabber/irssi) | — | `tui-textarea` + vi-mode |

### 不变的约束

- 终端客户端,一个进程,一个事件线程,RSS 15–25 MB。
- XMPP 是唯一 transport。
- roster、MUC、carbons、chat states、receipts — 没有这些客户端不算能用。

---

## 1а. 技术栈

经生态研究确认(2026 年 12 月):Rust × Go × Python × C。

| 层 | 选择 | 为什么 |
|---|---|---|
| **UI** | `ratatui` v0.30 + `crossterm` v0.29 | 缓冲式 diff 渲染,`TestBackend` 用于黄金测试。16k★、2100+ dependents(Netflix bpftop、OpenAI、Vercel)。比 BubbleTea(Go)少 30–40% 内存、少 15% CPU。**Cursive**(4.7k★,retained-mode)被否 — 它的 Elm 方式更难与异步 XMPP 循环撮合。crossterm 0.29:NO_COLOR、pixel window_size、bracketed paste、synchronized updates、kitty keyboard protocol |
| **Runtime** | `tokio` multi-thread | 异步而渲染里没有 GC 抖动。Go 的 GC 停顿会在绘制瞬间制造 jitter。**现实是 multi-thread,不是 current-thread:** TUI 循环在 async 循环里转阻塞的 `crossterm::event::poll/read`,单线程会把整个 XMPP I/O 连同 SM/ping 定时器一起停下(`src/main.rs`,flavor multi_thread) |
| **XMPP** | `tokio-xmpp` v6.0.0 + `xmpp-parsers` v0.23.0 | **任何语言里最完整的 XMPP 库。** 开箱 60+ XEP 解析器(MAM、SM、Carbons、OMEMO、PubSub、RSM…)。维护活跃:6.0.0 — 2026 年 6 月,最后一次提交 1 周前(jid 0.12.4)。真实客户端:**crabber**(v0.9.7,tokio-xmpp 6.0.0)— 参考实现。**libxmpp**(v0.3.1)已考察并否决:没有 MAM,没有 DIGEST-MD5/EXTERNAL/ANONYMOUS,单人维护者 |
| **SASL** | `sasl`(经 tokio-xmpp 传递依赖)v0.5.2 | SCRAM-SHA-1、SCRAM-SHA-256、PLAIN、DIGEST-MD5、EXTERNAL、ANONYMOUS。机制选择按 intersection 自动(服务器能力 ∩ 客户端能力)。**现实:** 机制由 tokio-xmpp 选,客户端与此无关 — `client/login.rs` 里的列表是焊死的(SCRAM-SHA-256 → SCRAM-SHA-1 → PLAIN → ANONYMOUS),而「允许集合」是**从服务器**传给它的(`features.sasl_mechanisms`),所以没有东西可过滤。配置 schema 里已无 `auth.sasl_mechanisms` 键(§4,[`OPTIONS.zh-CN.md`](OPTIONS.zh-CN.md) §7) |
| **XML** | `minidom` v0.19.0(来自 xmpp-rs) | xmpp-parsers 使用的 DOM 模型。换成 `xso`(derive 宏 FromXml/IntoXml)— 属远景 |
| **TLS** | `rustls`(**ring**) | 不 FFI 到 OpenSSL,构建可预期。**现实是 `ring`,不是 `aws_lc_rs`:** `aws-lc-sys` 在我们的环境里编不过(GCC 16.2 + `-O0` 下的 `_FORTIFY_SOURCE`),`Cargo.toml` 里开了 `ring` 特性,provider 在 `main.rs` 里设置。同一处的传输特性还有 `starttls`、`direct-tls`、`insecure-tcp` — 最后一个恰好为 `account.network.tls = "disabled"`(`Client::new_plaintext`)而开,见 §4。ktls 不用 |
| **存储** | `rusqlite`(bundled)v0.34 + FTS5 | 见 §5 |
| **日期/时间** | `time` v0.3(`formatting`、`macros`、`parsing`) | 写与读共用一个 profile:MAM 补档边界由 `Rfc3339` 写出、XEP-0082 时间戳也由它读进(`mam_start` → `parse_xep0082_stamp`)。`parsing` 特性于 2026-12-09 加上 — 此前解析是自造的、只认「Z」一种时区,而合法的 `+03:00` 会被丢掉(§5)。库里躺着裸的 unix `i64`,依赖里没有时区概念(`chrono` 不需要) |
| **加密** | `pgp` v0.21 + `xmpp-parsers::openpgp`(XEP-0373) | **现实:** OpenPGP 干活的是 `pgp` crate,而客户端做的是 `src/xep_0373.rs`(`OxManager`:密钥生成、`sign`/`verify` 与 `encrypt`/`decrypt` — signcrypt:对 body 裸字节签名并加密给收件人的 encryption subkey **以及自己的**)加上 `src/xmpp/ox.rs`(`KeyStore` — 别人的密钥存进 `openpgp/keys` 和 `contacts.json`,带 TOFU 与等待名单;`OxState` — 模式、密钥缓存、请求)。入站容器按第一个 OpenPGP 包的标签区分(`ox_payload_kind`:签名对密文 —「先试试解密」会在纯签名上给出虚假的 `⚠ INVALID`),出站的决断在 `ox_encrypt_plan`:`off` — 只签名,`auto` — 有密钥处才加密,`always` — 没密钥就拒绝,房间 — 永远只签名,变了脸的指纹 — 拒绝直到 `/ox trust`。别人的密钥既从 PEP 通知拿,也按请求拿(`FetchOxKeys` → 对节点 `urn:xmpp:openpgp:0:public-keys:<fpr>` 的 `disco#items`),也从文件拿(`/ox import`)。`xmpp-parsers::openpgp` 只占一处 — 发布密钥(`publish_ox_key`,PEP 节点 `openpgp:0:public-keys:{fpr}`);入站密钥与签名由 `minidom` 解析(`extract_pep_public_key`、`extract_ox_payload`)。容器 profile 是对 §3 有意识的偏离:base64 躺在 `<payload>` 子元素里而非 `<openpgp/>` 的文本,content element(`<signcrypt/>`)不用,`from`/`to` 的地址绑定换成「签名者指纹对 stanza `from` 地址那把密钥」的校验,而 `<body/>` 带着占位符。**加密守护的是信道不是磁盘:** 解密后的文本明文写进 `history.db`,私钥不设口令(`Password::empty()`,`src/xep_0373.rs`;详见「邻近事实(OX 密钥)」一节)。OMEMO(XEP-0384)未接入:`src/omemo.rs` 已移出树,密钥基础设施躺在 `src/xep_0384.rs`(402 行:Ed25519 identity 密钥、signed prekey、prekey 池、`build_bundle`),读的正是那些 `ed25519-dalek`/`curve25519-dalek`,但它的任何函数都没被客户端调用 — OMEMO 的 stanza 既不发也不收,PEP 节点 `eu.siacs.conversations.axolotl.*` 在代码里一次都没出现 |
| **输入** | `tui-textarea-2` v0.14 + crossterm | **现实:** 导入是 `tui_textarea::TextArea`(fork 的 lib-name),vi 模式**未启用** — 一个 `set_vi_mode` 调用都没有 |
| **拼写检查** | `zspell` v0.5(纯 Rust,Hunspell 词典) | 备选:`spellbook`(也是纯 Rust)、`spellkit`(平台级)。选 `zspell` — 维护活跃、无 C 依赖、兼容 hunspell-en-us |
| **日志** | `tracing` → 文件 | 禁止写进终端(§7)。**现实:** `tracing_subscriber::fmt` + `Mutex<File>`;`tracing-appender` 已于 2026-12-09 从依赖中删除 — 任何模块都没用它。轮转依然没有 |
| **Secret Service** | `zbus` v6(D-Bus)+ `aes-gcm` v0.10 + `argon2` v0.5 | 见 §4а |

实际版本固定在 `Cargo.lock`:ratatui 0.30.2, crossterm 0.29.0,
tokio 1.54.1, tokio-xmpp 6.0.0, xmpp-parsers 0.23.0, tui-textarea-2 0.14.0,
zbus 6.6.0, rusqlite 0.34.0, zspell 0.5.5, pgp 0.21.1, clap 4.6.10。

**为什么不用 Go + BubbleTea:**
- Go 的 XMPP 库(`mellium.im/xmpp`)在 XEP 覆盖上逊于 xmpp-rs(50+ 对 60+)。mellium 有 CVE-2024-46957。
- BubbleTea 是 Elm 架构(总共 3 个点:Model/Update/View)。对事件类型有几十种的 XMPP 客户端这是硬约束。
- Go 的 GC 停顿(堆 ~50 MB 时 1–5 毫秒)会在 60 FPS 的一帧里制造 jitter。Rust 稳住 16 毫秒。

**为什么不用 Python:** Poezio 证明了:slixmpp 有 bug、Python 在弱机上开销大、OMEMO 是带 bug 的 alpha 插件、没有像样的异步 TUI。

**为什么不用 C:** mcabber(26k LOC)展示了:UAF、自造 ncurses、没有测试。Rust 给出无 GC 的内存安全。

---

## 2. 来自社区的教训:什么不该重复

### mcabber — 8 类负面反馈

| 问题 | 原因(按代码) | 解决 |
|---|---|---|
| **没有历史搜索** | `histo/` 是文件目录,没有 SQLite | `store.sqlite` 里的 FTS5 — §5 |
| **损坏日志上 segfault** | `histolog.c` 不校验格式、不恢复 | WAL + `busy_timeout` + 唯一写者 |
| **复杂的文本配置** | `commands.c` 把 rc 当命令执行;静默错误 | TOML + strict schema — §4。`config check` 子命令**没有**:`Cli` 只认识 `--config` 和 `--log-level`,校验的角色由启动拒绝本身担当 |
| **Unicode bug** | `utf8.c`(98 行),光标在 emoji/CJK 上 | `unicode-segmentation` + `unicode-width` — `Cargo.lock` 里有,但**只作传递依赖**(ratatui/tui-textarea);`src/` 不直接使用,光标正确性由 `tui-textarea-2` 负责 |
| **没有 MAM / Stream Management** | 未实现 | 必选 — §3.1 |
| **没有文件传输 / push / PEP** | 缺失 | 部分在 roadmap,给 OMEMO 的 PEP — 必须 |
| **单人维护者** | 没有测试、没有 CI | 黄金帧测试 + property 测试 |
| **CVE-2017-5589 等** | loudmouth 里的 UAF、TLS bug、IPv6 | rustls + tokio + 可测试的技术栈 |

### Poezio — 关键教训

| 问题 | 给我们的解法 |
|---|---|
| Python 开销 + slixmpp event-loop bug | Rust + tokio current-thread |
| OMEMO 是单独的带 bug alpha 插件 | OMEMO 在内核里、从零写、不做单独插件 |
| MUC:掉线、silent fail | Stream Management + 显式重连 + 日志 |
| 重连:历史出现空洞 | 每次连接都做 MAM-backfill |
| UX:不问就自动连接 | 默认 — 自动,但可关 |

### WeeChat — 拿什么

| 组件 | 拿吗? | 改造 |
|---|---|---|
| Hook 系统(19 种事件) | 拿,但更轻(5–8 种:msg、iq、presence、timer、signal) | 经 tokio 通道,不用链表 |
| 缓冲区(t_gui_buffer) | 概念上拿,但不要 57 个字段 | conversations + unread + scroll |
| Hotlist(每缓冲区 unread) | 拿 | 模型里直接支持 |
| .so 插件 | 不 | 控制套接字 |
| Relay 协议 | 以后 | 若有人要 |

---

## 3. 协议内核

### 3.1 必选 XEP 与 RFC

| 协议 | 干什么 | mcabber 里的状态 |
|---|---|---|
| **RFC 6120**(XMPP Core) | SASL、TLS、stanza、stream | 有 |
| **RFC 6121**(XMPP IM) | roster、presence、1-对-1 | 有 |
| **XEP-0198**(Stream Management) | 交付保证、ack、resume | **没有 — 必须有** |
| **XEP-0313**(MAM) | 服务器历史、backfill | **没有 — 必须有** |
| **XEP-0280**(Carbons) | 所有 resource 的消息 | 有(基础) |
| **XEP-0085**(Chat States) | 正在输入 / 暂停 | 有 |
| **XEP-0184**(Message Receipts) | 送达 | 有(1-对-1) |
| **XEP-0359**(Stanza IDs) | 给 MAM 的标识 | 没有 |
| **XEP-0384**(OMEMO) | E2EE | 没有 |
| **XEP-0027**(OpenPGP) | Legacy E2EE | 有 |

**实现顺序:** Stream Management + MAM 进 M1(见 §9),不往后推。
没有它们,§5 的 `dedup` schema 约束就白转,而 carbons 会重复消息。

> **MUC 引用的编号(2026-12-20)。** 引用指向现行版本的章节:出站房间
> stanza 的类型与必须发给作者的回声 — §7.4(Sending a Message to All
> Occupants);给成员发私聊(personal message / private message)— §7.5
> (Sending a Private Message);presence 里带 `role`/`affiliation` 的
> `muc#user` 负载 — §7.2.2(Presence Broadcast);nick 冲突 — §7.2.8
> (Nickname Conflict);改主题 — §8.1(Modifying the Room Subject,出自
> Moderator Use Cases);服务有权丢弃 chat 状态 — §17.2(Business Rules →
> Message,它下面没有子条目)。仓库此前引用的编号都指错了地方:按第一个
> 编号,现行版本里躺着的是管理员改主题;按第三个 — 授予发言权;按第五
> 个 — 逐出成员。校验编号的是
> `test_the_muc_citations_point_at_real_sections`(`src/hygiene_tests.rs`):
> 编号必须出现在白名单里 — 白名单旁躺着章节标题;而过期编号列表会提示
> 被引用的那句话其实印在哪里。同一测试的第二级要求引用周围至少站着一个
> 该章节主题的词 — 一个存在但站错地方的编号,用肉眼看是完全正确的。
> 盲区是裸编号:`§8.3` 不带规范名,检查看不见(一个文件里混着好几份
> 规范,而 §8.3.2 在这里是 RFC 6120),所以引用必须写全 XEP 名。

> **现实(2026-12-09,`src/xmpp.rs`)。** 送达确认(XEP-0184)会自动应答,
> 但 `<received/>` stanza 是用 `format!` 拼的,里面塞着入站 stanza 的
> `@id`,然后又被自己 `.expect()` 解析。`@id` 是对方的数据,不是我们的:
> 标识符里的 `&`(导线上是 `&amp;`,而我们这儿已是解转义的 `&`)让 XML
> 变成碎的,`expect` 就把 XMPP 任务掀翻 — 连同确认,整个会话一起死掉,
> 包括 SM 与 ping 的定时器。一个引号会截断属性:id 的值悄悄烂掉,而引号
> 后面的文本有机会变成从我们名义发出的 stanza 里的标记。现在元素由
> `receipt_element` 经 `minidom::Element::builder` 构造:转义交给 minidom,
> 解析根本不存在(`test_receipt_element_survives_an_ampersand_id`、
> `test_receipt_element_survives_a_hostile_id`)。整个文件的规则:掺进了
> 别人字节的出站 stanza 用构造器拼装,不用字符串插值。

> **现实(2026-12-09,`src/xmpp.rs`)。** 在房间里,送达确认在跟自己打架。
> 出站 stanza 连在 `type='groupchat'` 里都要请求 `<request/>`,而
> XEP-0184 §5.3 不建议这么做:ack 是每个参与者各来一份,房间里的一句话
> 对 N 个人就值 N 颗多余的 stanza。自动应答更糟 — 它不看 stanza 类型,
> 就把 `<received/>` 发给作者,也就是 `room@conf/nick`,而发给成员完整
> JID 的 stanza 就是给这个成员发的私聊(personal message / private
> message,XEP-0045 §7.5)。读房间记录会与每一个请求确认的人另起私聊,
> 还单独跟我自己来一份:房间把我的 stanza 连我自己的 `<request/>` 一起
> 退回。「正确」回应房间请求的样子其实也不同 — XEP-0184 §7 要求把它发给
> 房间的裸 JID,而不是某个成员。现在请求只活在 1-对-1 里
> (`body_message`),而自动应答的决断收进 `should_answer_receipt`:旧的
> 检查 `has_receipt_request` 活在测试够不着的 `async` 分支里
> (`test_a_room_stanza_does_not_ask_for_a_receipt`、
> `test_a_personal_stanza_still_asks_for_a_receipt`、
> `test_a_receipt_request_from_the_room_goes_unanswered`)。

> **现实(2026-12-09,`src/tui.rs`)。** 联系人的 presence 是按其存活
> resource 聚合出来的,不是最后一颗 stanza 的回声。Presence 带着 resource
> 到来(`contact@example.org/телефон`),而 roster 行按裸 JID 只有一行,
> 从前它按来的那颗 stanza 的状态重画。手机一说 `unavailable`,联系人就
> 灭到 `Offline`,尽管台式机还在线,而且要到下一颗入站 stanza 才闪回来。
> 镜像的缺陷看着舒服、本质更恶心:死掉 resource 的 `show` 会永远留在行
> 上 — 度假去了的手机留下的「勿扰」,挂在一个正在打字的人身上。现在
> 联系人存活的 resource 活在 `App::contact_resources`,`App::presence_of`
> 摘掉已走的(裸 `unavailable` 摘掉全部 — RFC 6121 §4.4 说「整个联系人
> 不可达」),而行画的是剩余状态里最固执的那个。`RosterPresence` 各
> variant 的次序 — `Offline < Online < Xa < Away < Dnd`:这是「该有多
> 打扰」,不是「状态有多弱」— 活着的 `Dnd` 必须压过另一台设备的
> `Online`。Status 缓冲区里的行此时仍是完整 JID:那里的 resource 恰是有
> 意思的。测试 `test_a_resource_going_offline_keeps_the_contact_online`、
> `test_the_busy_resource_owns_the_line_until_it_leaves`、
> `test_bare_unavailable_clears_every_resource`。

> **现实(2026-12-09,`src/tui.rs`)。** 并非任何 `presence` 都是
> presence。「在线」分支按 `show` 解析 stanza、不看 `@type`,于是对
> `available` 和拒绝一样来者不拒。`<presence from='room@conf'
> type='error'>` — nick 冲突的拒绝(XEP-0045 §7.2.8)— 会往 roster 里
> 加一个活生生的房间 `● meeting`,它哪儿都没连上、而且再也不消失;
> `subscribe` 会把一个一小时前离开的人从死人堆里捞回来;而日志向两位
> 保证「is available」。现在只有 `available`、`unavailable` 和按订阅
> 退订才改变可用性:RFC 6121 对 `error` 只有一句定义(§4.7.1:「an
> error has occurred regarding processing of a previously sent presence
> stanza」)— 它是对我们那颗 stanza 的答复,不是给联系人的可达性消息,
> 照它没东西可改。在这里活了 2026-12-09 一天的 §4.4.2 引用是错的:
> §4.4.2 是「Server Processing of Subsequent **Outbound** Presence」,
> 讲错误的规则属于 RFC 3921,且在 6121 里被明确删掉了(同一 §4.4.2 的
> Interop Note)。拒绝按条件名打进 Status(`conflict: Nickname not
> allowed`):`presence_error_text` 从 `payloads` 里取它,`Presence` 没有
> 错误字段,而 `StanzaError::try_from` 会在服务器加了点不对劲东西的
> stanza 上掉落 — 为它把事件接收掀翻是不行的。`probe`、`subscribe` 和
> `subscribed` 在同一行里被点名(`presence_type_name`)— 自 2026-12-24
> 起出站应答的日志里也是:`format!("{:?}", …)` 在 socket 上发出
> `subscribed` 的地方打印 `Subscribed`,而日志有义务展示发出去的东西,
> 不是 enum 在 `Debug` 里的长相。函数本身搬进了 `xmpp::util`,与
> `condition_name` 作邻居 — 同一个理由、同一套不带 `_` 的 match。客户端
> 自 2026-12-24(`f2b119d`)起会发 `subscribe` 的回应,而不是「不发」:
> 对入站 `subscribe` 回 `subscribed` 加一个反向 `subscribe`
> (`subscription_replies`),而对第一条别人的消息发 `subscribe`
> (`implicit_subscribe`);没有订阅确认,服务器就不会把该联系人后来的
> 任何 stanza 送给我们,所以状态与心情在 UI 里永远出不来。自 2026-12-21
> 起一部分拒绝到不了 Status:**来自成员**(带 resource)的、我们正站在
> 里面的那个房间的 `type='error'` stanza,会被 worker 更早截住
> (`refused_nick_event`、`presence_is_muc`)并发出
> `XmppEvent::RoomNickRefused` — 拒绝接受 nick 只关乎那一个房间,没有
> 人在 status 缓冲区里找它;自动重试的那行也在那里。其余 presence
> 错误 — 包括打在房间裸地址上的拒绝 — 照旧打进 Status
> (`test_a_refused_nick_lands_in_the_room_buffer_and_names_the_retry`、
> `test_a_presence_error_from_a_contact_is_not_a_nick_refusal`)。测试
> `test_a_presence_error_does_not_make_the_room_a_contact`、
> `test_a_subscribe_request_does_not_claim_the_contact_is_online`。

### 3.5 tokio-xmpp 6.0.0 API 细节(基于逆向 echo_bot.rs 与 docs.rs)

**Client::new — 不是 Result,构造不带 await:**
```rust
let mut client = Client::new(bare_jid, password);
// НЕТ `?`, НЕТ `.await`
```

**Event enum(关键字段):**
```rust
pub enum Event {
    Online {
        bound_jid: Jid,       // !!! поле называется bound_jid, не jid
        features: StreamFeatures,
        resumed: bool,
    },
    Disconnected(Error),
    Stanza(Stanza),           // Stanza — из xmpp-parsers, пока не deprecated
}
// Вспомогательные методы:
// event.is_online() → bool
// event.get_jid() → Option<&Jid>
// event.into_stanza() → Option<Stanza>  // потребляет event!
// event.as_stanza() → Option<&Stanza>   // по ссылке
```

**Stanza — 没有 Clone,会被消耗:**
```rust
// Правильно (потребляет Stanza):
if let Ok(msg) = Message::try_from(event.into_stanza().unwrap()) { ... }
// Или по ссылке:
if let Some(stanza) = event.as_stanza() {
    if let Ok(msg) = Message::try_from(stanza.clone()) { ... }  // clone есть!
}
```

**Message::bodies — HashMap<Lang, String>:**
```rust
// Ключ — Lang::default() или пустая строка
msg.bodies.get("")
msg.bodies.get(&Lang::default())
```

**ClientSender/ClientReceiver(Client 的两个半边):**
```rust
// Client реализует Stream через StreamExt::next()
// send_stanza — единственный способ отправки (через Client)
// Отделить send от recv можно через Client.into_split()
let (sender, mut receiver) = client.into_split();
// sender: ClientSender — Clone, Send
// receiver: ClientReceiver — реализует Stream + recv()
```

**ServerConnector (для кастомного host:port):**
```rust
pub trait ServerConnector {
    type Conn: AsyncRead + AsyncWrite + Unpin + Send;
    type Error: Into<Box<dyn Error + Send + Sync>>;
    async fn connect(&self, jid: &BareJid, hostname: &str) -> Result<Self::Conn, Self::Error>;
}
// В M0 не используется — Client::new сам делает DNS/happy eyeballs/TLS
```

### 3.2 SASL — 所有常见机制

> **现实(2026-12-09)。** 既不是「经 `tokio-sasl` 实现」,也没有自造层:
> 认证由 `tokio_xmpp::client::login::auth` 在传递依赖 `sasl` 0.5.2 之上
> 全权完成。客户端**不选择也不传递**机制列表:配置 schema 里已无
> `auth.sasl_mechanisms` 键 — 它物理上没有东西可过滤,而装样子已随整个
>  整个段一起废掉(启动时 `unknown field \`auth\``,§4 与
> [`OPTIONS.zh-CN.md`](OPTIONS.zh-CN.md) §7)。次序焊在 `tokio-xmpp` 6.0.0
> (`login.rs:35–41`),长这样:`SCRAM-SHA-256` → `SCRAM-SHA-1` → `PLAIN` →
> `ANONYMOUS`,取第一个名字被服务器宣布过的。由此:
>
> | 表里的机制 | 事实 |
> |---|---|
> | `PLAIN`、`SCRAM-SHA-1`、`SCRAM-SHA-256` | ✅ 可用,优先级更高 |
> | `ANONYMOUS` | ✅ 可用 — 而且这不是「给匿名服务器的低优先级」,是**内置的最后 fallback**:只宣布了 `ANONYMOUS` 的服务器会被成功地匿名登录,代替明确的拒绝错误。配置关不掉 |
> | `DIGEST-MD5` | ❌ `sasl` 0.5.2 里没有(creatie 里只住 PLAIN/ANONYMOUS/SCRAM),`tokio-xmpp` 里也没有 |
> | `EXTERNAL`(client-cert SASL EXTERNAL) | ❌ 没有:`ChannelBinding` 在 `tokio-xmpp` 里被提及,但不注册这样的机制。不支持 TLS client 证书 |
> | Channel binding(`SCRAM-*-PLUS`) | ❌ 不使用 |
>
> 「Negotiation flow」的第 2–4 点(选最优、fallback、诊断)是
> `tokio-xmpp` 行为的描述,不是客户端代码。诊断以
> `Error::Auth(AuthError::Fail(condition))` 到来,经 `XmppEvent::Error`
> 浮到外面(`src/xmpp.rs`),并在状态缓冲区打印成一行
> `⚠ XMPP task failed: …`(文本由 `src/xmpp.rs` 组装,放进缓冲区由
> `App::handle_xmpp_event`):原因不再解析,`not-authorized` 与
> `mechanisms-mismatch` 用户只能靠读文本区分,换机制重试不存在。

经 `tokio-sasl` 或基于 `quick-xml` 的自造层实现:

| 机制 | 优先级 | 状态 |
|---|---|---|
| `PLAIN` | 高 | 必选,最常见 |
| `SCRAM-SHA-1` | 高 | 必选,比 PLAIN 安全 |
| `SCRAM-SHA-256` | 中 | 服务器支持处优先 |
| `DIGEST-MD5` | 低 | legacy,但某些服务器只有它 |
| `EXTERNAL` | 中 | 给 TLS 证书(client-cert) |
| `ANONYMOUS` | 低 | 给匿名服务器 |

**Negotiation flow:**
1. 从服务器拿列表(`<stream:features>` 里的 `<mechanisms>`)
2. 从交集里选最优(能力+安全)
3. 尝试;失败 — 降级到下一个
4. 一个都不合适 — 带诊断的错误

mcabber 只用 PLAIN 和 DIGEST-MD5(经 loudmouth:`lm-sasl-api.c`,无
SCRAM)。我们的客户端必须支持 SCRAM — 这是现代表准。

### 3.3 MAM(XEP-0313)— 实现细节

**何时请求:** 每次连接,在 Stream Resume 之后(若没成功)或首次
授权时。请求 `mam:query`,带 `start` = 库里最后已知消息的 timestamp。

```rust
// Структура MAM-запроса
struct MamQuery {
    node: Option<String>,        // для MUC
    start: Option<OffsetDateTime>, // с этой точки
    end: Option<OffsetDateTime>,
    limit: Option<u32>,
    after_id: Option<String>,    // XEP-0359 stanza-id для пагинации
}
```

**服务器上档案至少 2 周。** 这由服务器配置,客户端必须正确处理不完整的
档案。要求 `mam:prefs` 带 `default="always"` 或 `"roster"`。

**MUC MAM(XEP-0313 §3.3):** 在 MUC 房间里,档案用同一个
`urn:xmpp:mam:2` 请求询问,发给房间的 bare-JID,进房时带 `start`。旧措辞
(«经 `muc#user`»,§3.1.3)错了两次:XEP-0313 没有 §3.1.3 这一节,而
`muc#user` 是成员 presence 的 namespace(状态码、带角色的 `<item/>`),
档案摊开发放在里面这种事不存在。配置里单独的 `log_muc` 旗标。

**请求的定向(2026-12-23):** 档案命令只有一个目标 — 打开标签页
的那个对话。服务性标签页(Status、Hotlist、生人)取不出目标,那里命令就
对所有联系人和房间走,但**每个目标一个请求**,不是一个「全包」请求。
私人对话永远带 `with` 询问(XEP-0313 §4.1),房间永远不带:房间档案躺在
房间地址下面,而按成员节点加 `with` 会把其他人的话切掉。引擎里的规则旗
标是 `no_with_filter`,它也就是 `groupchat`:`FillGaps` 到 2026-12-23 前
总是构造不带 `with` 的表单,于是单个私聊里的 `/mam fillgaps` 会搬来整个
账号档案 — 生人的 9 句话抵达了没人要它们的聊天时间线
(`t_fillgaps_of_a_personal_chat_filters_by_the_peer`)。引擎的会话按目标
bare-JID 作键,`oldest_stamp` 取自目标的缓冲区,而并非来自所请求对话的
`<result/>` 不会写进别人的时间线和别人的库:包装元素带着 `@queryid` —
服务器作答的那个 `<iq/>` 的标识符(XEP-0313 §6.3)— 并照它核对,配日志
里一句 warning,而不是静默偷换。

> **现实(2026-12-09,`src/xmpp.rs`):** 请求在 `Event::Online` 发出,且
> 仅当 resume **没**发生(`!resumed`)时 — resume 之后未确认的部分服务器
> 自己会补完,而重复的 `get` 会把发放翻倍。`start` 由 `mam_start`
> (`src/xmpp.rs`)计算:不是库里裸的 `MAX(timestamp)`,而是带交付窗口余量
> — `MAX(timestamp) − mam.overlap_minutes`(默认 30 分钟)。从前边界是
> 「最近 24 小时」:比这更长的 offline 里来的一切都静默丢失,而断线前一秒
> 存下的 stanza 恰好死在边界上。空库 → 窗口
> `MAM_FIRST_RUN_WINDOW_SECS`(一天):首次启动没必要把整个账号档案倒出来。
> 边界夹进 `[2010-01-01, now]` — 未来的 `start` 服务器读作「什么都不要」,
> 而 2010 年之前的取样根本不存在。地板与天花板此时无权互换位置:`min >
> max` 时 `clamp` 不把窗口算成空,它会 panic,而 `now` 是机器的钟,它们
> 完全可能望着 2010 年之前(RTC 错乱、没有钟的容器、从快照恢复的 VM;
> 纪元前的 `now_unix` 返回 0)。panic 砸的不是输入,而是连接任务 — 恰好
> 在 `Event::Online` 上,边界正是在那里算出来的。现在地板是
> `min(2010-01-01, now)`:死钟上窗口从「现在」起算(没别的可起算),取样
> 由 `mam.max_stanzas` 限量,而重复由 `insert_with_ids` 的去重兜住
> (`test_a_clock_behind_the_floor_still_gets_a_boundary`、
> `test_a_clock_stepped_backwards_still_bounds_the_window_by_now`)。
> `mam.since` 压过计算(解析不了的日期 — warning 与重新计算,不是关掉
> MAM);值原样上导线,而解析用的还是和计算边界同一个 `Rfc3339`:时区
> 必填,但「Z」与 `+03:00` 都行(XEP-0082 §3.2)。导线上的分页两种游标都
> 会(`XEP-0059`):`request_mam_for_jid` 既拼 `<before>` 也拼 `<after>`,
> 而 `MamEngine` 逐页行走 — 向后沿 `<first>`(`SyncAll`),在 time-range
> 段内向前沿 `<after>`(`Expand`/`FillGaps`,
> `test_mam_full_rsm_cycle_backward`)。只差恰好一件事:续页只有引擎会
> 要,而它不驱动的那次倒出里,不带 `complete='true'` 的 `<fin/>` 会给出
> 空的 `MamResult`。`Event::Online` 时房间的初始倒出绕开引擎 — 断在第一
> 页的就是它,而且是静默的,短档案与「就这么多了」无法区分。自 2026-12-20
> 起断口会在 Status 里点名
> (`test_a_truncated_archive_without_a_session_says_so`),而引擎活着的
> 会话不会把它重复一遍
> (`test_a_paginating_session_reports_the_truncation_itself`)。没做的:
> 初始页本身的续拉 — 在 connect 时这有把整个房间档案拖出来的风险,人必须
> 明说(`/mam history --all`)。自 2026-12-09,`<fin/>` 本身(XEP-0313
> §4.2)起码能找到了:它坐在 `<iq type='result'/>` 里面到来,不是消息 —
> 从前在入站消息 payloads 里追它永远追不到。关于 `complete` 的记载在这里
> 改过两次、两次都不对:先是「没有属性 = 没完成」,后是「没有属性含义不
> 明确,有意读成『完整』」。§4.2 给两者都留不下余地:完整的一页服务器有
> 义务宣布 `complete='true'`,而「If it is not the last page of the result
> set, the server MUST either omit the 'complete' attribute, or give it a
> value of 'false'」— 属性缺失正是说「这页不是最后一页」的常规方式。自
> 2026-12-21 起严格读:完整 — 仅 `complete='true'`(`fin_is_complete`、
> `test_mam_fin_reports_a_completed_replay`、
> `test_mam_fin_reads_complete_and_stable_in_opposite_directions`)。代价
> 是 — 完全不写该属性的服务器(某些 mod_mam 发行)现在被叫作截断,而不是
> 「replay complete」。宽容并没有治好死循环:引擎本来就会在耗尽或卡住的
> 游标上停下(`Ending::NoCursor`、`Ending::CursorStuck`)— 它只是在 Status
> 里撒谎,把被限额剪掉的倒出宣布为已完成。`stable` 按相反的读法读,正像
> §4.2 要求的:不稳定的发放 MUST 标 `stable='false'`,属性缺失意味着稳定
> (`fin_is_stable`、`t_fin_page_reports_an_unstable_result_set`)。MUC
> MAM:房间在 `Event::Online` 时按裸 JID 用一个总请求拿到档案
> (`request_mam_for_jid` 带 `groupchat = true`),而 `mam.log_muc` 不影响
> 请求本身 — 它决定的是要不要把应答写进历史(`stores_in_history`,
> `src/xep_0313.rs`);旧的「以及 `mam.log_muc = true` 才写」把这个旗标
> 说成了别的东西。进房时单独的档案请求本来也不需要:§3.3 把房间档案交给
> 房间自己的裸 JID — 总请求正是去那里。服务器档案策略
> (`<prefs default="always"/>`)自 2026-12-21 起在 connect 时询问,见下面
> XEP-0441。
>
> **XEP-0313 剩下没做的(2026-12-21 对照)。** 没做的事不写测试 — 对着
> 缺失功能的红测试只是冒充 bug,所以这份清单用文字收口,而对 `src/` 的
> grep 完整印证它:
>
> - **取消请求** — 原来并不是规范条目,它是同一次对照编造出来的。
>   `research/xeps/xep-0313.xml` 里没有关于终止已启动请求的章节:`abort`
>   压根不出现,而 `cancel` 恰好出现一次、还是作为 `<error/>` 的 `type`
>   (例子 `item-not-found`)。而 `<query
>   xmlns='urn:xmpp:mam:2' queryid='f28'/>` 是对 pubsub 档案的普通无过滤
>   请求(§4,「Filtering results」之前的例子),不是取消。XEP-0136
>   (前身)里同样没有;在 Prosody 源码 `mod_mam.lua`/`mod_mam_muc.lua`
>   里,`cancel` 只是错误类型(`st.error_reply(stanza, "cancel", …)`)。
>   没有东西可补:服务器会相信的取消 stanza 并不存在。问题的残余是诚实
>   的、原样留着 — 会话的撤销是本地的,服务器仍会续送客户端已不再等的
>   那一页;治法就是续送的东西反正进了去重而不是进时间线的重复。
> - §4、§4.2 的 **`queryid`** 写进 `<query/>`(也就是那个 IQ 自己的
>   `id`,`mam-N`)并从 `fin@queryid` 读出;不匹配 — warning,但 fin 照
>   信:答复的对象是 IQ 的 `id`(RFC 6120 §8.2.3),而 §4.2 不要求
>   `<fin/>` 里出现 queryid(MUST 只在 `<result/>` 身上)。
> - `<stable id='…'/>` — 又一个是被对照编造出来的条目:XEP-0313 里没有
>   `<stable/>` 元素(对 `xep-0313.xml` 的 grep 找不到),只有属性
>   `fin@stable`,而它在被读:不稳定的发放不算走完全程(`fin_is_stable`、
>   `t_fin_page_reports_an_unstable_result_set`、
>   `t_unstable_replay_is_not_reported_as_a_walked_archive`)。幂等性则由
>   记录的 UID 扛住 — `result@id`(§4.2,义务性)+ `<stanza-id/>`
>   (XEP-0359,选择性)。
> - §4.1 的 **扩展字段表单**(`before-id`、`after-id`、`ids`)不构造:
>   分页只走 RSM 游标,而 §7 要求依赖它们的客户端先检查
>   `urn:xmpp:mam:2#extended` 的宣布。我们从扩展里什么都不要 — 没东西可
>   查、也没东西可违反。这个放弃的代价是 single-item retrieval(`ids`)
>   和「已知 UID 之后的一切」不带时间窗口:替代是 RSM 游标与 time-range。
> - **XEP-0313 §4.3 `flip-page`** 不使用 — 它是 XEP-0313 的元素,不是
>   XEP-0059 的(`xep-0059.xml` 里根本没有 `flip` 这个词)。方向由手工给出
>   (backward 带 `before`,forward 带 `after`),而 §4.3 明说翻页翻转不改
>   变结果集合 — 只改它们的传送顺序;而且它同样要求那个 `#extended`。
> - **XEP-0334 hints**:`<no-store xmlns='urn:xmpp:hints'/>` 在进房时现在
>   会被读(`crate::xep_0334`)并在全部四条路上免除对本地历史的写入 —
>   活的私信、活的房间话、carbon 副本、档案摊开(提示在 `<forwarded/>`
>   里面抵达,所以 `Archived` 带着 `no_store`,而不是指望外层的
>   `<result/>`)。在活的路上 stanza 照旧展示 — 那个请求说的是存储不是
>   展示;在档案的路上 — 不展示:没有写入就不剩去重键,而摊开每次进房都
>   重来。四种提示不混为一谈:`<no-permanent-store/>` 是「可以,但别永
>   久」。出站不加 `<no-store/>`:客户端没有「这条消息别存」的命令,而
>   默默给一切打上它就等于自断历史。
>
> 已覆盖的部分 — 可验证:请求的字节(§4 与 §4.1 — 按 XEP-0004 隐藏的
> `FORM_TYPE`、按 XEP-0059 §2.2–2.3 的 `<max/>` 次序与空 `<before/>`、按
> §3.3 的档案地址),`<fin/>` 的解析(§4.2 — `complete`、`stable`、
> `queryid` 与 RSM 游标;`t_fin_page_status_and_complete_flag_never_disagree`),
> 服务器的拒绝(在 XEP-0313 的条件里只点名 `item-not-found` — §4.1 与
> §4.3;种类与类型归 RFC 6120 §8.3.3,22 个条件全部跑过 — 连 `Iq::Error.payload`
> 按 RFC 6120 §8.3.1 是所附请求而非 `<error/>` 这条也算),引擎对每一页
> 的回应(`src/mam_protocol_tests.rs`),摊开如何解析(`src/xmpp/mod.rs` 里的
> `t_archived_*`)以及应用拿着拒绝做什么(`src/mam_tests.rs` 里的
> `t_mam_error_*`)。自 2026-12-21,XEP-0441 也搬到这里:档案策略在
> connect 时读取(`crate::xep_0441` → `prefs_get_xml`/`parse_prefs`,缓存
> `App::mam_prefs`)并解释空的倒出(`src/app/event.rs` 的
> `explain_unarchived`;测试 `t_an_unarchived_conversation_names_the_policy`、
> `t_a_contact_in_the_roster_is_not_declared_unarchived`、
> `t_the_prefs_event_caches_the_policy`)。它唯一没闭合的是策略的写入:
> 带 `<default/>` 的 `iq type='set'` 从不发送(`src/xep_0441.rs` 里只有
> 一个 stanza 构造器 — get),客户端里改不了 `default`。

### 3.4 Stream Management(XEP-0198)

**Unacknowledged queue:** 未发/未确认 stanza 的缓冲(IQ、Message、
Presence)。断线时 — 重连 + SM resume;resume 成功 — 冲刷队列;失败 —
MAM-backfill。

**SM 状态(落盘):** 序列化的 `<sm:a/>` 带 `h`(last handled)与
`previd`,在关闭/断线时存进 SQLite。restart 后 — 若 `previd` 有效则尝试
resume。

> **现实(2026-12-09):** SM 由 `tokio-xmpp` 扛着 — `<enable/>` 握手与
> `h` 计数器活在会话框架里,客户端能看见的只有结果:
> `Event::Online { resumed: bool }`。**经重启的 resume 不可达**:
> `SmState` 与 `resume_info()` 在
> `tokio-xmpp-6.0.0/src/stanzastream/stream_management.rs` 里声明为
> `pub(super)`,`previd` 物理上不外传。因此「`previd` 存进 SQLite」这一条
> 没实现,且在可见的未来用常规手段也不可实现:`stream_state` 为空,
> `save_sm_state`/`load_sm_state`/`delete_sm_state` 不被调用(API 与表作为
> 预留保留,有测试覆盖,在 `history::SmState` 旁有 doc 注释标明)。**离线
> 窗口由 MAM 补档关闭** — 从最后保存的消息起(§3.3)—— 这是有意识的替
> 代,不是被忘的债。可能把 resume 带回来的:对 `tokio-xmpp` 的
> fork/PR(把 `ResumeInfo` 交出来),或基于 `xmpp-sasl` + `xmpp-core` 的自
> 有 SM 层。**未发 stanza 缓冲区没有**:出站走 `send_stanza` 然后被忘记,
> 应答里的 `StanzaToken` 被忽略,`<failed/>` 和 `resend` 客户端根本看不见
> (那是 `tokio-xmpp` 的内脏),所以断线瞬间未被确认的一切都会丢 — 恰恰是
> 本节承诺队列所要救的东西。

---

## 4. 配置

v1 的原则有效并已实现:声明式 TOML、所有段挂
`deny_unknown_fields`、密码只走引用。schema 的实际长相不同 — 下面是真
的、经二进制运行验证过的。每个键的完整地图、默认值与「被读/被忽略」标记
— [`OPTIONS.zh-CN.md`](OPTIONS.zh-CN.md)。

**现实对照本节:** schema 里没有 `id`、`priority`、`priority_away`、
`password`、`pgp_passphrase` 字段;账号的嵌套段不按账号名加前缀
(`[account.auth]`,不是 `[account.priv.auth]`);`[history]`、`[keys]`、
`[events]` 段不存在 — 它们作为 unknown field 砸掉启动;
`network.ping_interval` 不存在(ping 是 XEP-0199,间隔写死);
`ping_interval`/`roster_on_right`/`timestamps`/`status_in_buffer`/
`smart_scrolling`/`vi_mode`/`history_search`/`drag_roster`/`url_cmd`/`right_click`
— 不是配置选项。没有 Levenshtein 提示:serde 照原样列出合法字段。

```toml
# Рабочий минимум (проверен бинарём):
[[account]]
jid              = "user@example.org"
password_command = ["secret-tool", "lookup", "xmpp", "user@example.org"]
```

```toml
[[account]]
jid              = "user@example.org"
password_command = ["secret-tool", "lookup", "xmpp", "user@example.org"]
nick             = "sss"
resource         = "laptop"        # уходит в <bind/> вместе с JID соединения

[account.network]
server = null                      # null → SRV `_xmpp-client._tcp` домена JID; строка → DnsConfig::NoSrv
port   = null                      # с server — порт соединения; без — fallback при неудачном SRV; по умолчанию 5222
tls    = "required"                # required|opportunistic → new_starttls; disabled → new_plaintext (фича insecure-tcp)

[account.mam]
enabled = true                     # по умолчанию true
max_stanzas = 1000                 # RSM <set><max>: размер страницы, по которой ходит и
                                   # MamEngine (Latest/SyncAll/Expand), и разовый backfill;
                                   # 0 = без <set/> вовсе, то есть одна страница всем
since = "2020-01-01T00:00:00Z"     # переопределить расчётную границу; XEP-0082 date-time
                                   # с обязательным поясом — "Z" или "+03:00". Голая дата
                                   # "2020-01-01" не разбирается: warning и расчёт
overlap_minutes = 30               # докачать с (последнее сохранённое − 30 мин)
log_muc = false                    # писать ли комнатные сообщения в историю (показ не трогает)

[account.openpgp]                  # XEP-0373; в v1 этого раздела не было
enabled = false
auto_publish = false               # публиковать ключ через PEP при коннекте

[secrets]
store = "auto"                     # auto|dbus|builtin — см. §4а
builtin_master_command = ["secret-tool", "lookup", "xmpp-tui", "master"]

[control]
enabled = false                    # управляющий сокет, §8
socket_path = null                 # null → $XDG_DATA_HOME/xmpp-tui/<jid>/socket
```

```toml
[ui]
theme        = "edge"              # edge|dark|light
roster_width = 26                  # применяется, зажимается в 10..=60
send_mood    = false               # XEP-0107 в исходящих

[ui.tab_bar]
enabled = true                     # показывается только при >1 буфера

[ui.mouse]
enabled          = true            # master switch
scroll_lines     = 3               # строк за одно событие колеса
right_click_menu = true            # контекстное меню
url_open_cmd     = []            # пусто → xdg-open/open; {url} — куда вставить адрес

[ui.spelling]
enabled        = false
lang           = "en_US"
custom_dict    = true              # false → словарь только в памяти (§7.7)
check_commands = false
```

在 mcabber 兼容的东西里,这里有意没有 `priority`/`priority_away`:客户端
不设置 presence 优先级(实现的是 tokio-xmpp 的默认值)。

每个键带状态的完整地图 — [`OPTIONS.zh-CN.md`](OPTIONS.zh-CN.md)。
2026-12-09 普查的数字:**30** 张选项叶(与 schema 对账:
`src/config.rs` 里 11 个结构的 40 个字段减去 10 个段字段)— 且 **30 张全部
被读取**。被忽略的一个不剩:`ui.spelling.custom_dict` 与
`ui.mouse.url_open_cmd` 是最后两个,于 2026-12-09 修好。旧的数字「29 张」
其实还比 schema 本身少一张。
schema 里已无 `[account.auth]` 与 `[account.sm]` 段:它们无法用
`tokio-xmpp` 的手段遵守,而对它们撒谎已经戒掉 — 索要这样的段会作为
unknown field 砸掉启动。从前普查读到 **32** 个键,其中 9–10 个是装饰品,
而其中一个 — `account.network.tls` — 承诺过安全。

---

## 4а. 密钥存储(Secret Storage)

### 两个层级

mcabber 把密码存成明文(`set password = ...`)或经 shell eval
(`password_eval`)。这里两样都不会有。

| 层级 | 何时使用 | 实现 |
|---|---|---|
| **D-Bus Secret Service** | 有可用 D-Bus 的会话(GNOME Keyring、KDE Wallet、桌面上的 KeePassXC) | 经 `zbus` — 对 org.freedesktop.secrets 的异步调用 |
| **内置加密存储** | headless 服务器、WSL、没有 D-Bus 的 tmux,或用户有意不要 D-Bus | AES-256-GCM + Argon2id(master password) |

默认选择是 `auto`:先试 D-Bus,失败则 fallback 到 builtin。强制则为
`store = "dbus"` 或 `store = "builtin"`。

### API

v1 的构想:

```rust
#[derive(Deserialize)]
enum SecretRef {
    /// `@dbus:<label>[:<account_id>]` — метка в D-Bus Secret Service
    Dbus { label: String, account: Option<String> },
    /// `@builtin:<key>` — ключ во встроенном encrypted store
    Builtin { key: String },
    /// Внешняя команда (argv) — legacy-путь для совместимости со скриптами
    Command(Vec<String>),
}

struct Secrets {
    dbus: Option<DbusSession>,          // пул к D-Bus (инициализируется при старте)
    builtin: Option<BuiltinStore>,      // расшифрован в памяти на сессию
}

impl Secrets {
    /// Достать секрет по ссылке
    async fn resolve(&self, secret_ref: &SecretRef) -> Result<Zeroizing<String>>;

    /// Сохранить секрет в builtin-хранилище (D-Bus управляется keychain'ом)
    async fn builtin_set(&mut self, key: &str, value: &str) -> Result<()>;

    /// Сменить мастер-пароль builtin-хранилища
    async fn change_master_pass(&mut self, old_pass: &str, new_pass: &str) -> Result<()>;
}
```

**现实(`src/secret.rs`,807 行)。** `SecretRef` 不是 `Deserialize`,而是
手写的 `SecretRef::parse(&str)`(`@dbus:label[:account]`、`@builtin:key`,
否则 argv)。未知的 `@` 前缀 — 错误;不提示「像是 `@dbus`」之类的猜测。
门面名字相同,但类型不同:

```rust
/// Исход открытия builtin-хранилища (с 2026-12-09).
pub enum BuiltinOpen { Ready(BuiltinStore), Uninitialized }

pub struct Secrets { dbus: Option<DbusStore>, builtin: Option<BuiltinStore> }

impl Secrets {
    pub async fn open(store_kind: &str, master_cmd: &[String]) -> Result<Self, Box<dyn Error>>;
    pub async fn open_at(store_kind: &str, master_cmd: &[String],
                         base_dir: Option<&Path>) -> Result<Self, Box<dyn Error>>;  // для тестов
    pub async fn resolve(&self, r: &SecretRef) -> Result<Option<SecretString>, Box<dyn Error>>;
    pub fn builtin_set(&mut self, key: &str, value: &str) -> Result<(), Box<dyn Error>>;
    pub fn is_any_available(&self) -> bool;
}
```

与构想的差异,每一条都是事实不是风格:

| 构想 | 代码 |
|---|---|
| `Zeroizing<String>` | `SecretString` — 自己的 `struct SecretString(String)`,带 `Drop` → `zeroize()` 与 `Display = "***"`(`zeroize` crate 用作机制,不是用作类型) |
| `resolve() -> Result<Zeroizing<String>>` | `Result<Option<SecretString>, _>`:`None` = 密钥没找到,不是错误 |
| `async fn builtin_set` | 同步的 `builtin_set`(文件存储,没有阻塞调用) |
| `async fn change_master_pass` | **未实现**:既无方法,也无 `/secrets change-master-pass` 命令,也无 TUI 提示 |
| `DbusSession`(连接池) | `DbusStore { connection: zbus::Connection }` — 一条会话连接,每次 `retrieve` 都来一发 `OpenSession` |

`open`/`resolve` 有意变成 `async`:从前 sync→async 的桥靠
`tokio::task::block_in_place` 撑着,而它在 current-thread runtime 上会
panic(启动时的真实崩溃,`Location: src/secret.rs:208`)。`block_in_place`
已从代码整体删除;不变量由回归测试
`#[tokio::test(flavor = "current_thread")] test_dbus_store_works_on_current_thread_runtime`
钉住。

### TOML 中的配置

v1 构想预设了两个账号密钥选项(`password`、`pgp_passphrase`)和账号
`id`。**实际实现的必填项只有 `password_command`。** `@` 引用的占位符
能用,但字段名不同,且没有 `pgp_passphrase`:

```toml
[secrets]
store = "auto"                     # auto | dbus | builtin
# Для builtin: команда, возвращающая мастер-пароль (argv, не shell).
# В ЗАМЫСЛЕ: если не задана — мастер-пароль запрашивается через TUI при старте.
# В КОДЕ: TUI-prompt не реализован, см. таблицу «Мастер-пароль» ниже. Без
# команды builtin-хранилище просто не создаётся (с 2026-12-09), а не шифруется
# забытым случайным паролем.
builtin_master_command = ["secret-tool", "lookup", "xmpp-tui", "master"]

[[account]]
jid = "user@example.org"
nick = "sss"

# Секреты — никогда plaintext. Синтаксис (одно поле, argv ИЛИ одна @-ссылка):
#   "@dbus:<label>[:<account>]" — D-Bus Secret Service
#   "@builtin:<key>"            — встроенное хранилище
#   ["secret-tool", ...]        — внешняя команда (argv)
password_command = ["@dbus:xmpp/priv@example.org"]
# pgp_passphrase = "@builtin:priv/pgp"   # ТАКОЙ ОПЦИИ НЕТ: OX-ключ в коде берётся
                                         # без пароля (src/openpgp.rs), passphrase
                                         # негде взять
```

**启动校验(实际):**
- `password_command` 在 serde 层必填(`Vec<String>`,无 default)— 没有它
  配置解析不过
- 以 `@` 开头的单元素 → `SecretRef::parse`;未知的 `@` 前缀 →
  `Unknown secret reference prefix: @dubs`。**没有 Levenshtein 提示**
- 其余一切 → 外部命令;空数组 → 在解析时(不是配置校验时)就给出
  `Password resolved to empty value`
- 配置里的明文密码在结构上不可能:schema 里没有 `password` 字段

### D-Bus Secret Service

使用 `zbus` v6(纯 Rust、async、不依赖 libdbus)。org.freedesktop.secrets
的 API — **实际序列**(`DbusStore::retrieve`):

1. **SearchItems** — 按属性
   `{"application": "xmpp-tui", "label": "<label>"}`,若引用里给了
   `"account": "<account>"` 也加上。返回 `(unlocked[], locked[])` — 两个
   列表都取,空结果 → `Ok(None)`
2. **OpenSession** — **只有 `algorithm = "plain"`**,入参 `Variant("")`。
   不请求也不预留 `dh-ietf`:密钥在会话里以明文走,这对本地 D-Bus 可以接
   受,但与构想里的「加密信道」不是一回事
3. **GetSecret**(确实是复数 — `GetSecrets`,打到会话对象上)— 取出值;
   字节用 `String::from_utf8` 解码
4. **CreateItem** — **从不被调用**(`src/secret.rs` 里零次提及)。客户端只
   读:密钥必须事先用 `secret-tool` 或 GUI keychain 放进去。代码里没有
   「首次启动时保存」的承诺

「先搜索后会话」的顺序不是讲究:SearchItems 不需要会话,因此(理论上)
对 `plain` 支持的不存在并不妨碍区分「没有密钥」与「密钥在但打不开」。

**优点:**
- 密钥可经 `secret-tool` 与 GUI keychain 访问
- 用户用常规手段管理它们(GNOME Control Center、KDE Wallet Manager)
- 备份随用户的 keychain 一起

**D-Bus 不存在的处理(实际):**
- `$DBUS_SESSION_BUS_ADDRESS` 未设 / socket 不响应 →
  `zbus::Connection::session()` 报错
- `store = "auto"` 时 — `tracing::warn!("D-Bus unavailable, fallback to builtin: {e}")`
  并转 builtin
- `store = "dbus"` 时 — `Error: D-Bus store required but unavailable: {e}`。
  错误文本里没有诊断 — 代码不打印用户向的「请设 secrets.store =
  "builtin"」,下面那句话曾是构想:
  ~~«D-Bus недоступен. Установите `secrets.store = "builtin"` или настройте
  D-Bus-сессию»~~

### 内置加密存储(builtin)

**文件:** `$XDG_DATA_HOME/xmpp-tui/secrets.enc`,否则
`$HOME/.local/share/xmpp-tui/secrets.enc`(`secret::data_dir`)。文件
**只在首次写入时**出现(`builtin_set` → `flush`);单个 `open` 不创建文件。

`builtin_set` 在测试之外的唯一调用 — 子命令 `xmpp-tui secret set
<ключ>`(`main.rs`,值取自 stdin,存储取自 `[secrets]`)。2026-12-10 前
它不存在:`secrets.enc` 没法被创建,整个 `store = "builtin"` +
`@builtin:…` 组合读得到、填不进。

**空输出不是密钥**(2026-12-10 起)。`resolve_password_command` 在空
argv 上和零返回码加空 stdout 上都返回 `Ok(None)`:「没有值」是一个状态,
不是两个。在此之前,空记录上的 `secret-tool lookup` 会把「凭空而来的密码」
交给客户端(启动过了,SASL 看见空串),而返回码为零、没有输出的
`builtin_master_command` 会拿空串密钥加密 `secrets.enc` — 文件看着被保护
了,而 `secret set` 干的正是同一件事。现在两个消费者 —
`Secrets::resolve` 与 `BuiltinStore::open_at` — 拿到同一个「没有值」,并
各自用自己的文本拒绝:«Password resolved to empty value» 与 «master_command
returned empty password»。

格式不是 `#[repr(C)]`,而是字节序列(`secret::open_at`/`flush`):

```
[8 bytes]  magic  b"XMPPTUI1"
[32 bytes] salt   (Argon2id)
[12 bytes] nonce  (AES-256-GCM)
[N bytes]  ciphertext = AES-256-GCM(serde_json(HashMap<String, String>))
```

**加密密钥 — 实际参数**(`derive_key`,`Argon2::default()` 的调用不带显式
`Params`):

```
Argon2id(
    password = master_password,
    salt = store.salt,
    mem = 19 MiB,        # Params::DEFAULT_M_COST = 19 * 1024 KiB
    time = 2,            # Params::DEFAULT_T_COST
    parallelism = 1,     # Params::DEFAULT_P_COST
) → 32 bytes AES-256
```

v1 构想要求 `mem = 64 MiB, time = 3, parallelism = 4`(RFC 9106 /
OWASP)。**代码里没有设它们** — 代入的是 `argon2` 0.5.3 的默认值:内存便
宜约 3.4 倍、迭代便宜 1.5 倍。算法此时确是 Argon2id(argon2 0.5.3 里
`Algorithm` 的 `#[default]` 标在 `Argon2id` variant 上),版本 0x13。提高
参数是三行改动,拒绝它的唯一理由:已加密的文件会留在旧参数上(`flush` 时
salt/nonce 会重新生成,而 `Params` 不存)。

**流程(实际):** `serde_json` 序列化 `HashMap<String, String>` →
AES-256-GCM 加密 → 写入。**不是 TOML**,尽管本节曾如此断言:密文里面是
JSON,`key=value\n` 也没有。

**主密码 — 真实行为**(`BuiltinStore::open_at`):

| 场景 | v1 构想 | 代码做什么 |
|---|---|---|
| 给了 `builtin_master_command` | argv,stdout = 密码 | ✅ 就是这样:命令被启动,stdout 去空白 |
| 首次启动,文件不在,命令没有 | TUI 提示 + 确认 | **TUI 提示未实现**,但文件也不再被创建:`BuiltinStore::open_at` 返回 `BuiltinOpen::Uninitialized`,磁盘上没有 `secrets.enc`(2026-12-09 起) |
| 再次启动,文件在,命令没有 | TUI 提示 | 带提示的启动错误:`no master password for existing <путь>: set [secrets].builtin_master_command (argv, prints the password to stdout) or delete the file to start over` |
| 主密码错误 | Retry / Reset 对话框 | 没有对话框:来自 AEAD tag 的 `Decryption failed (wrong master password?)` |

**首次启动的数据丢失 — 已于 2026-12-09 关闭。** 旧代码在「文件不在、命令
没有」的分支上生成 32 个随机字节,用它们加密空存储,随即在 `Drop` 里把
`SecretString` 掀翻:从第二次启动起 `secrets.enc` 永远打不开,而在配好
`builtin_master_command` 之前落进 `@builtin:` 的一切都无可挽回。本段曾提
出的两个方案里选了第一个 — **随机密码生成被删掉**:`open_at` 返回
`BuiltinOpen::{Ready, Uninitialized}`,空位上不生成文件,而首次启动诚实
地要求 `builtin_master_command`(或 D-Bus)。构想里的 prompt 没实现 — 它
仍是计划,而「没有命令就没有 builtin 存储」这个事实的归属权,现在是用户唯
一的保护。由测试封口
`test_builtin_first_run_without_password_is_uninitialized`(含「文件不在」
的断言)、
`test_builtin_existing_file_without_password_is_actionable`(错误文本不许承诺
不存在的 prompt)、`test_secrets_explicit_builtin_without_store_fails` 与
`test_secrets_auto_never_leaves_orphan_store`。

**显式 `store = "builtin"` 不再被任何东西偷换**(同一天):在明确要
`builtin` 时拒绝打开 builtin 存储 — 是致命的启动错误,正像对
`store = "dbus"` 早已做的那样。从前两个分支(`Uninitialized` 与真错误)都
缩进 `tracing::warn!`,客户端带着「password_command only」继续干活,也就
是「必须 builtin」的配置被静静地不执行。`auto` 下行为不变:日志里一条消
息,外加外部命令。

**缓存:** 主密码活在 `BuiltinStore` 内的 `SecretString` 里,在 `Drop` 中
抹除。**`/disconnect` 时没有显式 zeroize — 客户端里也没有 `/disconnect`
命令**(`/quit` 结束进程,`Drop` 尽自己的本分)。

**内容(密文内的明文)** — JSON,键任意:

```json
{"xmpp/password": "hunter2", "priv/pgp": "correct horse battery staple"}
```

代码里的测试示例是 `xmpp/password`(`src/main.rs`
`test_resolve_password_builtin_ref`),构想里的 `<account>/...` 模式没有任何
东西固定:`@builtin:<key>` 是任意字符串。

**主密码轮换:** `/secrets change-master-pass` — **未实现**(既无命令也无
`Secrets::change_master_pass`)。这一条仍是计划。

**安全性(实际状态):**
- `zeroize` 覆盖内存里所有密码副本 — 有,机制是 `SecretString` 内部的
  `zeroize`(`master_password`、`SecretString` 的值)
- `Drop` 保证连 panic 时也抹除 — 是
- **文件 `secrets.enc` 以 `0600` 权限受保护(2026-12-09 起):** 写入走
  `write_private`(`src/secret.rs`)— 创建时 `OpenOptions::mode(0o600)`
  **加上**随后的 `set_permissions`(对已打开的文件描述符 fchmod)。第二下
  不多余:`mode()` 只在创建时起作用,而由更早构建经 `std::fs::write` 创建
  的文件(`0666 & ~umask` = 典型 `umask 0022` 下的 `0644`)否则将永远
  world-readable。行为由测试钉住
  `test_builtin_store_file_is_private` 与
  `test_builtin_store_fixes_loose_permissions`。在这处修改之前,「权限
  `600`」的说法与 `src/` 里的任何一个 `set_permissions` 都对不上(对整个
  目录树 grep 得 0 处),文件确实人人可读。保留意见仍在:盘上只有带
  Argon2id 盐的密文,但 `builtin_master_command` 里的裸主密码通常就住在
  旁边的 keychain 里 — 单薄的文件仍值得私有
- **没有** RAM-forensic 抗性(这不是 HSM;对 xmpp 客户端足够)

**邻近事实(OX 密钥,§4а 按意义相邻):** OpenPGP 私钥躺在
`$XDG_CONFIG_HOME/xmpp-tui/<jid>/openpgp/secret.key`,**不带口令** —
签名用 `Password::empty()`(`OxManager::sign`),生成也不带 passphrase。
构想里的 `pgp_passphrase` 无处施展,而文档里写「密钥带口令」会是撒谎。

- **这里也是 `0600` 权限(2026-12-09 起)。** 正因密钥不加密,它就无权
  world-readable:`generate_key` 从前用普通 `std::fs::write` 写它 —
  `0666 & ~umask`,即典型 `umask 0022` 下的 `0644` — 任何本地用户都能读
  走主人的身份:以其名义签名、解密寄给他的内容。现在写入走同一个
  `secret::write_private`,而 `load_keys` 在打开时调
  `secret::tighten_private` — 由旧构建创建的密钥在第一次启动就被修好,因
  为不会再有重写(`generate_key` 恰好只被调用一次)。测试
  `test_the_secret_key_is_owner_only`、
  `test_an_old_loose_secret_key_is_tightened_on_open`。`public.key` 有意没
  碰:它按定义就是公开的。

### 从 mcabber 迁移密钥

`mcabberrc` 里的密码:
- 若是 `set password = "..."` — 警告,迁移进
  `@builtin:mcabber/<jid>/password`
- 若是 `password_eval` — 执行一次(若安全),存进 builtin,否则把命令原封
  不动复制进 `password_command`

这是迁移子系统(§6)的一部分。

---

## 5. 历史存储

v1 的 schema **原样保留** — 它在 mcabber 语料(34 MB、398k 行)上校验
过,并考虑了 carbons/MAM。唯一的澄清:

> 对本段的澄清(2026-12-09):「在语料上校验过」讲的又是计划不是事实。
> 语料躺在 `research/docs/`,但它的没有一个字节经过历史 schema:没有迁移
> (§6),对真实 `histo/` 的测试也没有。下面是设计 schema;其中哪些活在
> `history.rs` 里,在本节末尾的「现实」块里描述。

```sql
-- Поле для SM state
CREATE TABLE stream_state(
  account    TEXT PRIMARY KEY,
  previd     TEXT NOT NULL,
  h          INTEGER NOT NULL,
  acked_to   INTEGER NOT NULL DEFAULT 0,
  resumed    INTEGER NOT NULL DEFAULT 0,  -- bool
  updated_at INTEGER NOT NULL
);
```

`dedup` 现在不是白转了 — MAM-backfill 与 carbons 合成一条记录。FTS5 —
`/search` 搜全部历史。

**现实(`src/history.rs`,1041 行):**

```sql
-- реально создаётся в History::open_at (везде IF NOT EXISTS, схема идемпотентна)
PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;

CREATE TABLE messages(
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  jid_local TEXT NOT NULL, jid_remote TEXT NOT NULL,
  body TEXT NOT NULL,
  direction TEXT NOT NULL CHECK(direction IN ('in','out')),
  timestamp INTEGER NOT NULL,
  stanza_id TEXT, mam_id TEXT,           -- заполняются; дедуп не по ним (см. ниже)
  sender_jid TEXT, sender_nick TEXT      -- автор станции: полный `from` и ник в комнате
);
CREATE INDEX idx_messages_jid_remote ON messages(jid_remote, timestamp);

-- Ключ дедупликации: один message -> несколько идентификаторов.
CREATE TABLE message_ids(
  sid TEXT PRIMARY KEY,
  kind TEXT NOT NULL CHECK(kind IN ('origin','stanza','result')),
  message_id INTEGER NOT NULL);
CREATE INDEX idx_message_ids_message ON message_ids(message_id);

CREATE VIRTUAL TABLE messages_fts USING fts5(body, content=messages, content_rowid=id);
-- + триггеры messages_ai / messages_ad / messages_au

CREATE TABLE stream_state(               -- DDL совпадает с текстом выше
  account TEXT PRIMARY KEY, previd TEXT NOT NULL, h INTEGER NOT NULL,
  acked_to INTEGER NOT NULL DEFAULT 0, resumed INTEGER NOT NULL DEFAULT 0,
  updated_at INTEGER NOT NULL);          -- и по-прежнему пуста, §3.4
```

首次打开去重之前写下的库时,会跑一遍
`migrate_dedup`:把已经攒下的精确重复压扁(`jid_local` + `jid_remote` +
`direction` + `body` + `timestamp`,留下 `MIN(id)`),并把旧的
`stanza_id`/`mam_id` 从列搬进 `message_ids`。这笔修正是**一次性**的 —
靠 `PRAGMA user_version` 里的 schema 版本戳。没有门槛时,同一笔修正每次
启动都会跑,连去重之后写下的库也不放过,而在那里重复摊开早在
`insert_with_ids` 入口就被挡掉;这种奔跑唯一可达的结果,是一秒内同一句话
的合法重复被悄悄删掉(没有标识符的行没有去重键,而连着发两遍「ок」是正
常对话)。由测试封口
`test_identical_repeats_survive_a_restart` 与
`test_legacy_migration_runs_once_and_never_again`。

副本的署名者躺在两个独立的列里。对话的键是 `jid_remote`,而房间是裸地址
(`room@conf`):占用者的 nick 不进去,而在 `sender_jid`/`sender_nick` 出现
之前,从档案里捞出的行会署上房间的地址 — `<room@conf>` 而不是 `<bob>`,
尽管同一条副本在活时间线里署的是 nick。没有作者,档案行在补档去重时还会
与活的行对不上。写这两列的是全部五个 `store_message` 调用(出站 stanza、
MAM 摊开、carbon 副本、房间、私人通信):完整 `from` 在私人 carbon 副本里
也需要 — 看得见是从哪个 resource 发出的 — 而 nick 只有房间才有。读它们的
是所有六个取样器(`recent_with_offset`、`recent_since`、`tail_after`、
`before_cursor`、`get_by_id` 与 FTS 取样器 `search_with_context`),经共同
的 `history_message_from_row`;往时间线里填作者由
`HistoryMessage::sender_label` 完成。旧 schema 有意不做迁移:还没有公开版
本,列只加进了 `CREATE TABLE`。由测试封口
`test_история_хранит_ник_и_полный_адрес_автора` 与
`t_room_archive_line_is_signed_with_the_nick`。

进入 `messages_fts MATCH` 的不是 `/search` 的裸文本,而是
`fts5_expression` 组装的表达式:每个词是引号里的独立短语(引号在内部翻倍),
短语之间用 AND 连接。没有这个,FTS5 会把用户的查询按自己的语法解析:
`/search https://example.org/a?b=1` 以 `no such column: https` 坠落,而悬
空的 `NOT`、挂着的 `AND`、`example OR`、`-привет` 或单个 `"` — 以
`fts5: syntax error` 坠落;用户在聊天里看到的是 `⚠ Search error: …`。没有
词的查询(空行、只有空格)— 空结果,不是错误也不是「整个库」。由测试封口
`test_search_survives_fts5_syntax_characters` 与
`test_search_empty_query_returns_nothing`。

锁的失效只拒绝查询,不拒绝客户端。历史住在共享的
`Arc<Mutex<History>>` 里:同一个锁写入选入消息,也用它读 MAM 补档前的
`last_timestamp`。mutex 中毒不可逆、本地无法预防,而 `Search` 分支是这四
处触碰该锁的地方里唯一喊 `unwrap()` 的:任何在锁被占住时发生的 panic 都会
让之后每一个 `/search` 成为 XMPP 任务自身的 panic,而任务一死,事件通道的
唯一持有者也死了 — TUI 从 `recv()` 拿到 `None`,把断口当成正常断线退出
(`xmpp_task_gone`)。会话在一轮搜索中途被掐断,缓冲区里一行都没留下。现在
`/search` 的答复全部在 `search_history_lines` 里组装,而中毒的锁上它向同
一个 search 缓冲区回一行
`⚠ Search error: history is unavailable (poisoned lock)` — 与查询失手时同一
形态,而客户端保持在线;其余三处对锁的触碰(`last_timestamp`、
`room_message_is_new`、`store_message`)从前也早已安静地垮掉。由测试封口
`test_a_poisoned_history_lock_answers_instead_of_killing_the_client`。

行的日期来自 stanza,不是客户端的钟。`parse_xep0082_stamp` 把 XEP-0082
§3.2(«DateTime»)按 RFC 3339 解析:时区**必填**,标准的两种形态都
收 —「Z」和数字偏移(`+03:00`),小数秒任意长度。同一个 profile 也用来
**写**补档边界(`mam_start`),所以读写格式如今是同一个。旧的自造解析只
认「Z」,对 `2020-01-01T03:00:00+03:00` 回 `None` — 那是带本地时区的传输
层 `<delay/>`(XEP-0203)的合法日期。而 `timestamp = None` 的意思是「这条
消息发生在当下」(`store_message`),于是这样的 stanza 带着客户端的钟坐进
时间线和 `messages.timestamp`;同样的事也波及 `<forwarded>` 里档案记录的
日期(由 `extract_mam_forwarded` 取),而带 `+03:00` 的 `mam.since` 没有压
过计算边界,而是进了 warning。RFC 3339 §5.6 允许日期与时间之间用任意单个
分隔符,所以 `2020-01-01 00:00:00Z` 被收下 — 用测试固定,免得这份宽容静默
滑走。不带时区的时刻(`2020-01-01T00:00:00`)和不存在的时区(`+99:00`)
解析照旧看不见。由测试封口
`test_a_stamp_with_a_numeric_zone_offset_is_a_stamp_too`、
`test_a_stamp_without_a_usable_zone_is_refused`、
`test_a_delayed_stanza_stamped_with_an_offset_keeps_its_time`。

上面那段话里哪些真、哪些不真:

| 断言 | 事实 |
|---|---|
| FTS5 搜历史 | ✅ `messages_fts`(external content)+ 触发器,`History::search` |
| WAL,写者不阻塞读者 | ✅ WAL + `synchronous=NORMAL` |
| schema「相对 v1 无改动」 | ⚠️ 没有 `account`/`room`/`nick` 列:MUC 与私信在同一张表里无法区分;「多账号」自 2026-12-22 决定不用列解决 — 每个账号有自己的库(见下面「数据库路径」),所以 `account` 根本不需要,而 `jid_local` 在每个库里退化成单值(列没被扔掉:为零收益做 schema 迁移)。v1 之外新增 — `message_ids` 表(见上面的 schema)。`mam.log_muc` 会被读取并在插入前切掉房间消息(`stores_in_history`),但它按 stanza 类型过滤、不按列过滤:历史仍然不会「本房间的消息」 |
| 「dedup 把 MAM-backfill 和 carbons 合成一条记录」 | ✅ **自 2026-12-09。** 键不是列,而是表 `message_ids(sid, kind, message_id)`:一颗 stanza 带来最多三个 id(`@id`/`origin-id` = `origin`,活交付的 `stanza-id` = `stanza`,`<result>` 包装的 `result-id` = `result`),`insert_with_ids` 在一个事务里找其中任何一个,命中就什么都不插(`Ok(None)`)。`store_message` 是 `xmpp.rs` 唯一的写入点,它同时决定这行要不要在 TUI 里展示(`StoreOutcome::Duplicate` → 不展示)。已经攒下的重复由 `migrate_dedup` 清理 — 仅一次,在首次打开去重之前写下的库时(schema 版本戳在 `PRAGMA user_version`)。对话按裸 JID 作键(`bare_key`),所以 `/search` 和 `recent` 不再按 resource 摊薄。自己的 `@id` 由 `next_message_id` 以 `xtui-<pid>-<n>` 形式发出:计数器每个进程从零起,没有 pid 的话同一账号上的两个客户端会发出同一个 id、抢占同一个键 — 从第二台设备发出的消息的 carbon 副本会从时间线和库里一起当作重复熄灭;pid 正是 XEP-0359 §5 要求的那个「单一 id 创建者」 |
| 历史的全部存储 API 都被客户端使用 | ⚠️ 几乎:`knows_id` 自 2026-12-09 被活的房间分支需要 — `room_message_is_new` 靠它认出服务退回的自己副本(XEP-0045 §7.4)。`get_by_id`、`set_stanza_id`、`set_mam_id` 从 `xmpp.rs`/`tui.rs` 一次都没被调用 — 它们作为存储被本模块测试覆盖,但客户端在插入的那一刻写标识符(`store_message` → `insert_with_ids`),之后不再问起:给已保存的行补 id 物理上没有手段,同一颗 stanza 的新 id 第二份不存在(`insert_with_ids` 会把它当重复驳回)。`count` — 只有测试和调试。作为存储 API 保留,提前砍掉没必要 |
| SM-state 进库 | ⚠️ 表与 API(`save_sm_state`/`load_sm_state`/`delete_sm_state`/`stream_state`)存在且有测试覆盖,**从 `xmpp.rs` 的调用仍然是零** — 也不可能存在:`tokio-xmpp 6` 把 `SmState` 与 `resume_info()` 藏成 `pub(super)`,对外只交出 `Event::Online { resumed }`,即 `previd` 对客户端物理不可达。离线窗口关住它的不是 resume,是从最后保存消息起的 MAM 补档(`mam_start`,§3.3)。未来的替代 — 对 `tokio-xmpp` 的 fork/PR,或基于 `xmpp-sasl` 的自有 SM 层 — 未选定;API 作为预留保留,在 `SmState` 旁有 doc 注释 |
| 数据库路径 | `$XDG_CONFIG_HOME/xmpp-tui/<jid>/history.db` — 在**配置**目录里(`paths::history_dir`),不是 XDG 理应推出的 data/state。账号名子目录自 2026-12-22,没有迁移:旧的共享库留在盘上、不再被打开([`OPTIONS.zh-CN.md`](OPTIONS.zh-CN.md) §1.2) |

---

## 6. 迁移 — 独立子系统

相对 v1 无改动。mcabber 适配器在 34 MB 语料上校验过。加了保留意见:导入
`mcabberrc` 的 `password` 时 — 警告并从结果里删除(副本不保存)。

> **现实(2026-12-09):** 迁移子系统**以任何形式都不存在**。`src/` 里有 14
> 个模块,没有一个讲迁移:`migrate`/`migration`/`mcabber`/`profanity` — 0
> 处出现。既无 CLI 子命令(`xmpp-tui migrate` 不存在,`Cli` 只认识
> `--config` 和 `--log-level`),也无库 API。「适配器在 34 MB 语料上校验
> 过」这句描述的是跑批计划,不是事实:没有东西可校验。34 MB 语料作为研究
> 品确实存在(`research/docs/`),但没进测试 — §10 的「34 MB 语料的下场」
> 这一条同样没闭合。

---

## 7. TUI:实践与架构

### 7.1 模型:mcabber + weechat + irssi 的合成

**主屏** — 像 mcabber(也像 irssi 和 wee):

```
┌─────────────┬──────────────────────────────────┐
│  roster     │  chat log / conversation          │
│  ────────   │  ─────────────────────             │
│  ~ buddy1   │  [10:30] <friend> привет!         │
│  ○ buddy2   │  [10:31] <you> как дела?          │
│  ▣ room@    │  [10:32] *** friend вышел         │
│  ○ buddy3   │  → /                              │
│             │  ─────────────────────             │
│  [status]   │  input line                        │
└─────────────┴──────────────────────────────────┘
```

**但**相对 mcabber 有以下改进:

| 方面 | mcabber | 我们 |
|---|---|---|
| **输入** | 自造、单行 | `tui-textarea` + vi-mode + 多行 |
| **补全** | `compl.c`(Tab,受限) | fish-style + fuzzy(经 `skim`) |
| **Unicode** | `utf8.c` — 光标撞上 emoji 就碎 | `unicode-segmentation` + `unicode-width` |
| **滚动** | 整页 PgUp/PgDn | 平滑 + 鼠标 + smart-scroll |
| **搜索** | 无 | `/search` + 增量(像 weechat `/history`) |
| **通知** | `beep_on_message`、hotlist | roster 上的 Hotlist + OSC 777 + notify-rust |
| **鼠标** | `set use_mouse = 1` — 只有滚动,没有 click 链接、roster、上下文菜单 | **完整支持:** 滚动、点 JID/URL、点 roster 聚焦、右键 / 上下文菜单、拖动调宽、缓冲区滚轮(见 §7.6) |
| **热重载** | 无 | config watch + UI 内错误面板 |
| **log/status 窗** | 底部单独小窗 | 嵌进日志:`***` 行 |
| **Tab 栏** | 无 | 顶行:带 unread 的缓冲区列表(像 weechat) |

### 7.2 缓冲区系统(conversations)

受 weechat 启发,但结构里没有 57 个字段:

```rust
struct Buffer {
    id: BufferId,
    kind: BufferKind,        // Chat, Muc, Groupchat, Roster, Status, Debug
    account: AccountId,
    jid: Jid,
    title: String,
    // Состояние
    unread: usize,
    hotlist_level: Hotlist,  // None, Highlight, Message, Low
    scroll_pos: ScrollPos,
    input: InputState,
    // История (LRU cache, 500 сообщений в памяти)
    messages: RingBuffer<Message>,
}
```

**缓冲区类型:**
- **Chat** — 与联系人的 1-对-1
- **Muc** — 房间
- **Special**:Roster(联系人列表 / Root)、Debug(`/rawxml`)、Status(事件日志)

**导航:** `Alt+N / Alt+P` — 下一个/上一个带 unread 的(像 mcabber
`ctrl-n/ctrl-p`,但跨所有缓冲区,不只当前的)。

**现实(`src/buffer.rs`,553 行):**

```rust
pub struct Buffer {
    pub id: usize,                 // не BufferId
    pub kind: BufferKind,          // Chat | Muc | Hotlist | Status | Debug | Search | Bookmarks
    pub jid: Option<String>,       // не Jid; account'а нет
    pub title: String,
    pub messages: Vec<String>,     // не RingBuffer<Message>: предотформатированные строки, но с потолком `MAX_BUFFER_LINES`
    pub unread: usize,
    pub scroll: usize,             // not ScrollPos; 0 = низ
}
```

- 没有 `account` 与 `hotlist_level` 字段;hotlist 的位置上是
  `unread: usize`(只在用户滚离底端时增长,聚焦时清零)。自 2026-12-20,
  hotlist 本身也扛在这个计数器上 — `BufferKind::Hotlist` 标签页;它没有单
  独的重要级别:它把所有未读按数量排序后一律展示。缓冲区里没有 `input` —
  输入框整个应用共用一个(`App::input`)。
- `messages` 自 2026-12-09 起有限:`Buffer::push` 最多持有
  `MAX_BUFFER_LINES`(2000)行,并把 `scroll` 拉回边界内。在此之前 `Vec`
  在整个进程生命周期里一直涨:活跃的房间或一周的 MAM 补档会把客户端拖进
  swap、再拖进 OOM。溢出从哪头切,自 2026-12-21 由
  `Buffer::trim_far_edge_to_max` 裁决:时间线贴着新端 — 走最旧的行,和以前
  一样;读者走进了过去 — 走尾巴,而 `scroll` 同步减小同样的行数,也就是读
  者的画面原地不动。从前无条件的掐头会把缓冲区顶死在限额上:`len` 僵住,
  随之 `end = len - scroll`,于是档案加载不再让窗口向上走 — 只剩让到达的页
  面从屏幕顶行一片片数过去。
- 「远端」本身治不好:只靠 `max_lines`,读者会被两面夹击。上面有档案加载器
  加行,下面有活消息加行;`keep_view_in_place` 对每一条都加 `scroll`(窗口
  可是从新端起算的),而掐头随即减一行,`scroll` 顶到 `len - 1` 被 clamp。
  结果 — 十行的面板缩成一行,而向上滚动恰好在最需要它的地方卡死。所以限额
  现在取决于读者的位置:`Buffer::reader_cap` = `max_lines`,向后 —
  `max_lines × BACKREAD_GROWTH`(4)。膨胀在那里也有界:越过限额
  `insert_archive_rows` 就不收这一页(游标不碰 — 等窗口走下去了这一页会被
  读到),而从下面来的进不了缓冲区。但到限额前尾巴是完整的,而 `End` 诚实
  地把人带到对话最新的一行,不是档案中段。越过尾巴限额的在时间线里物理上
  不存在 — 连 `scroll_to_bottom` 都不去要:`End` 喊
  `App::go_to_the_newest`,它先把窗口放下(否则远端裁剪恰好会吃掉刚收进的
  那行),再从 SQLite 补上时间线没收下的一切(`History::tail_after`)。「窗口
  → 补档」的次序不是讲究:它决定切哪一头。测试
  `test_buffer_history_is_capped_and_scroll_stays_valid`、
  `test_a_full_buffer_backfilled_from_the_archive_slides_the_window`、
  `t_reading_past_the_buffer_limit_keeps_walking_back`、
  `t_the_archive_head_a_reader_sits_on_survives_a_chatty_room`、
  `t_end_past_the_hard_ceiling_fetches_the_tail_from_the_database`。
- 被切掉的没有丢 — 行躺在 SQLite 历史里,由 `/search` 取出(结果进独立的
  search 缓冲区)。送回各自缓冲区的是 `/history` — 自 2026-12-10 已实现
  (对当前缓冲区发 MAM 请求)。`History::recent` 照旧没人喊 — 见下面未实现
  命令清单。
- unread 计数器**按窗口**计算,不按「缓冲区不活跃」的标记:`Buffer::push`
  在 `scroll > 0` 时加 unread(从下面来的在窗口里看不见)。从前这条规则住
  在 `Buffer::push` 里,而整个应用经 `BufferManager::push_message` 写入,
  后者绕过它就 `messages.push` — 也就是「翻历史时来的新消息」客户端从不展
  示。现在 `push_message` 喊 `push`,而 `total_unread` 不计活跃缓冲区
  (眼前的东西不进总计数器 — 在标签本身上看得见)。测试
  `test_push_message_marks_unread_while_scrolled_back`、
  `test_total_unread_excludes_the_active_buffer`。
- 回到新端的窗口熄灭 unread。计数器由窗口位置定义,而规则的第二半 —
  `scroll == 0` 无权携带未读 — 只住在一个地方:`focus`(激活熄灭计数器,
  因为人切过去看了)。没人记得滚动这半,结果就反过来:人向下滚到翻阅历史
  期间到达的话,而标签还在喊「(5)」、用 `Alt+N` 召唤他去他正站着读着的缓冲
  区。现在窗口本身之外的置位只有 `Buffer::set_scroll` — 它在零偏移时把计数
  器清零;中间位置什么都不熄灭,下面还有看不见的行。测试
  `test_scrolling_back_to_the_new_end_clears_the_unread_count`、
  `test_reaching_the_new_end_consumes_the_unread_lines`。
- unread 的单位属于**行**,不属于计数器的某个主人。计数器曾有两个主人,而
  对一个被滚开又没滚回来的房间,两个都会触发:`Buffer::push` 按「在窗口下
  面到达」计一行,`push_message` 又按「进不活跃缓冲区」加一 — 标签对一条
  话显示「2 条新」,而状态行的 `total_unread` 把这类流量整体翻倍。现在
  `push_message` 只在 `push` 没加时才加一
  (`test_a_background_line_bumps_unread_exactly_once`)。
- `/clear` 自 2026-12-09 起也清零 `unread`。计数器按缓冲区行计算,却只在
  聚焦时重置 — 而活跃缓冲区不会失去聚焦。滚过历史又等到下面来话的人会有未
  读;`/clear` 把那些行清掉了,计数器却留着:标签召唤人去读已经不存在的话,
  而数字还在涨(`test_slash_clear_resets_the_unread_counter_too`)。
- 三个字段 — `messages`、`scroll`、`unread` — 一起经方法
  `Buffer::clear_lines` 离场,且只经它。当每扇门各自打扫时,`/clear` 清空
  一切,`/search` 清行和窗口,而套接字什么都不清;何况 `scroll` 是从一个转
  眼就不存在的末端量起的,窗口会开进虚空。测试
  `test_second_search_result_replaces_the_previous_one`、
  `test_new_search_results_reset_the_scroll`。
- 可见行窗口由一个函数 `Buffer::visible_window` 计算 — 渲染 `ui()` 和鼠标
  命中测试 `message_at_point` 都用它。`len - scroll` 算术的两份拷贝就意味着
  点到错误的消息(`test_visible_window_agrees_with_lines_and_clamps`)。
- `BufferKind::Debug` 自 2026-12-20 是 **stanza 日志**标签页(`⚙`)。它与
  `BufferManager::new` 一起创建,并且像 Status 与 Hotlist 一样不交给
  `/close`:「按命令创建」会造出一个关不掉的标签,而 `/close` 反正也不交给
  它。`/rawxml [on|off]` 打开拦截:连接 worker 把每颗**入站** stanza 重新
  序列化成 XML(`xso::PrintRawXml` — `tokio-xmpp` 交出的是已解析的
  `Stanza`,逐字节等于 socket 在这里不可能:传输在解析器之前就摘掉 `xmlns`)
  并发 `XmppEvent::StanzaLogged`;TUI 把它带 `←` 一行放进 `push_notice` 而
  不是 `push_message` — 否则 stanza 流会打爆未读计数器和 hotlist
  (`test_a_stanza_line_neither_counts_as_unread_nor_reaches_the_hotlist`)。
  出站 stanza 不拦截:它们从十二个发送点离开,套子会落到每个人头上。在这天
  之前这个类型是死的:`⚙` 图标挂在图标表和 skip 过滤器里,而缓冲区没人创
  建。`BufferKind::Muc` 自 2026-12-09 起会被创建:`/join` 与房间事件
  (`RoomMessage`、`RoomPresence`、`RoomTopic`,自 2026-12-21 还有
  `RoomNickRefused` 和 `RoomOccupantRenamed`)走
  `BufferManager::get_or_create_muc`(`src/buffer.rs`),它顺带把已存在的
  聊天缓冲区升格为 `Muc`,并有意识地不再降回(`get_or_create`)。
  tab bar 里的 `#` 图标终于可达(`tab_label`)。
  一个例外,自 2026-12-22:来自我们自己离开的房间(`/close` 或 `/leave`)的
  `RoomPresence` 进 `Status`、不创建标签页。服务器用对我们自己的
  `unavailable` stanza 的回声作答(§7.14),而字面听从它会掀起一秒前刚关掉
  的标签,并为它从 MAM 拉历史 — 恰恰是人刚刚要求别做的事。有意离开的标记住
  在 `App::self_left_rooms`,活到来自该房间的第一个 `unavailable`;新的进入
  (非空 `RoomNick`)把它摘掉;凭空的 `room_nicks` 认不出自己的离开 —
  `LeaveRoom` 在发送那一刻摘 nick,而回声更晚。自己的退场即使在标签页还开
  着时也进 `Status`:`/leave` 自己不关标签。别人的房间事件照旧创建标签页 —
  `BufferKind::Muc` 和成员面板都靠这个机制立足
  (`test_our_own_leave_is_written_to_status_and_not_to_the_room`、
  `test_a_room_presence_never_reopens_a_closed_room_tab`、
  `test_leaving_a_room_by_command_reports_in_status_too`)。
- `BufferKind::Hotlist`(2026-12-20 前是 `Roster`)— **未读清单**标签页。
  它的行不属于缓冲区:`BufferManager::refresh_hotlist` 从其余缓冲区的
  `unread` 整体重建它们 — `unread > 0`,按计数降序,相等时按 tab bar 次序,
  让列表不无端重排。它自己从来没有未读:一个数自己的清单会召唤人去读它自己
  (的行)。行躺在同一个缓冲区里、不是画在上面 — 否则 `wrap`、`scroll` 和
  鼠标命中测试就得为它单独一套(`tab_label`、`message_at_point`)。同时保持
  `hotlist_targets` — 同样的行,但以 `Buffer::id` 形式:标签页索引只活到最
  近一个会左移所有右侧索引的 `/close`
  (`test_hotlist_targets_survive_removing_a_tab_to_the_left`)。Enter 和左键
  点行打开点名的对话(`App::hotlist_target_at`);点「没有未读」的占位行 —
  哪儿也不去。清单在每次渲染前也重建(保险:`set_scroll` 和 `clear_lines`
  绕过管理器改 `unread`),所以 `refresh_hotlist` 必须幂等 — 表头相同时它
  既不碰清单的 `scroll`,也不碰叠在上面的命令输出行
  (`test_hotlist_refresh_keeps_the_scroll_of_an_unchanged_list`)。侧边联系
  人面板与这个标签页无关:它由 `App::roster` 画。
- Ctrl+F 的搜索状态绑定在对话上,但住在 `App`(四个字段:
  `search_active`/`search_query`/`search_matches`/`search_match_pos`)— 因此
  关闭标签页要经漏斗 `App::close_buffer`(`src/app/mod.rs`),而不是直接
  `BufferManager::remove`。`remove` 自己会挪 `active`:关掉可见的对话 — 索
  引指向邻居;关掉最后一个 — 从末尾收缩到它。没有漏斗时,`/close`、`/remove`
  和入站 `RosterRemove`(联系人从 roster 消失)会把邻居的屏幕留下、配着别
  人的行索引:高亮在别人的消息上,「N/M」计数器来自不存在的匹配,`Enter` 把
  人带到这个对话里并不存在的一行。漏斗**只**当可见对话真的换掉时才熄灭搜索,
  比对前后 `Buffer::id` — 索引用来对账不行:删左边的标签会平移索引而不碰对
  话本身(与上面 `hotlist_targets` 同一个动机)。邻居标签页不能熄灭 — 人在
  打开的对话里搜索,而别人的标签页可能是被 roster 推送关掉的。切换标签页从前
  就熄灭搜索(`activate_buffer` 喊 `exit_search`);漏斗恰好堵上删除路径上的
  洞。测试
  `test_closing_the_searched_buffer_ends_the_search`、
  `test_closing_another_buffer_keeps_the_search_alive`、
  `test_closing_a_tab_to_the_left_of_the_open_one_keeps_the_search`、
  `test_a_roster_push_closing_the_open_contact_ends_the_search`
  (`src/app_tests.rs`):第二和第三是对照测试,它们必须保持绿色,否则修复就
  是拿坏掉的 UX 换症状。
- `Search` 类型在被使用:`/search` 经 `App::search_buffer_for`
  创建/复用 search 缓冲区。缓冲区地址是伪 JID `search:<query>`,它同时也是
  投递键:`XmppEvent::SearchResult` 带着 `query`,落进自己那个请求的缓冲
  区。「缓冲区里只留最后一次答复」的规则也住在那里:`search_buffer_for` 喊
  `Buffer::clear_lines`,一次调用带走行、`scroll` 和 `unread` — 只留
  `scroll` 和 `unread` 没有行毫无意义,而把它们清在 `/search` 分支里意味着
  对控制套接字来的请求丢掉这条规则。
- `Alt+N`/`Alt+P` 调 `buffers.next(false)` / `prev(false)`,也就是在**所有**
  缓冲区里循环。「只跳 unread」模式在 API 里有(`skip_read: bool`),按键不
  使用。
- Tab 栏是**窗口式的**(2026-12-09 起):如果所有标签页的一行放不进终端,
  `tab_window` 展示一个连续片段 `[first, last)`,活跃标签页永远在里面,空余
  列先向右补、再向左补,而被剪掉的边缘用 `…` 标记。从前标签页就在右边缘被简
  单剪掉,窄终端上看不见活跃缓冲区(也没法点进它)。顺带 `tab_max_title` 不
  再把标题压成零:下方它保住 `TAB_MIN_TITLE` 列,其余由窗口裁掉。

### 7.3 Render pipeline

```
Event → state update → mark dirty → tick (30-60 Гц) → render dirty only
```

I/O 回调把事件放进 mpsc 通道。Renderer 是状态的唯一读者。没有处理器里
「赶紧打印一行」这回事。这是 mcabber 违反的首要规则(`hooks.c` →
`scr_WriteInWindow` 从任何地方)。

> **现实(2026-12-09,`src/tui.rs`)。** 进缓冲区的不是任何来的 stanza:对
> 入站 `<message/>` 会问它有没有 `<body/>`。旧的
> `msg.bodies.get("").unwrap_or("")` 把**缺少** body 读成**空** body,于是没
> 有文本的 stanza 画出一条话 — `[21:03] <alice@example.org> ` — 时间、作
> 者、一个文本字符都没有 — 而 `get_or_create_chat` 顺带开出一个对话标签
> 页,里面对方什么都没说过。最常见的正是对已发消息的拒绝:
> `type='error'` 意为「此前发出的 stanza 处理出错」(RFC 6121 §5.2.2),而
> 拒绝是同类的 stanza、里面带 `<error/>`,其中原始子元素不强制回传(RFC
> 6120 §8.3.2:«OPTIONAL to include sender XML here»),所以 `<body/>` 在
> 里面不会出现。在这里住了 2026-12-09(`fbd9ad5`)的「RFC 6120 §8.6」引用
> 是编造的:RFC 6120 的第 8 章止于 §8.4 «Extended Content»,而 RFC 6121 的
> §8 是 «Server Rules for Processing XML Stanzas»,比 §8.5.3.2.2 更深没有东
> 西。(客户端到 2026-12-20 都不解析原因:`Message` 没有错误字段,`<error/>`
> 躺在 `payloads` 里,而只有 presence 的会被读 — `presence_error_text`。自
> 2026-12-20 消息的也会被读:`message_error_text` 与 presence 版同出自
> `stanza_error_text`(错误 `<error/>` 的形态对所有 stanza 种类是同一份,
> RFC 6120 §8.3.2),拒绝打进 Status —
> `⚠ alice@example.com refused our message — service-unavailable: User has
> left` — 并且不开对话标签页(测试
> `test_a_message_error_is_named_and_starts_no_chat`)。类型必须在 body 之前
> 检查:服务器有权回传原始的 `<body/>`,我们自己那句话就会作为别人的发言到
> 达聊天)。边界按标准划,不按口味:`<body></body>` 按 XML 是合法的空消息,
> 但自 2026-12-10 它被与「没有 `<body/>` 的 stanza」同一个提前退出吞掉:三
> 个分支(入站、carbon、roommessage)都检查 body 长度。`store_message` 与
> 此事无关 — 它在修改之前对空 body 也返回 `Unknown`。测试
> `test_a_stanza_without_a_body_says_nothing` 与 `test_handle_message_empty_body`
> (后者现在检查缓冲区不被创建)。测试
> `test_an_empty_body_is_still_a_message` 已删除。
>
> ⚠ 这个检查恰好只在这个位置可用:`XmppEvent::RoomMessage` 和 MAM 包装带着
> 已抽取的字符串,不区分「没有 body」与「body 为空」。对 groupchat 这几乎不
> 影响什么 — 没有 body 的 `chatstate` 在群体分支之前就在 `src/xmpp.rs` 被
> 灭掉;但没有 `<body/>` 的档案 stanza(比如房间改主题 — `<forwarded>` 里面
> 的 `<subject/>` 哪儿都不解析)与 groupchat 拒绝,仍然会往房间缓冲区带空
> 行。这修在 stanza 解析层面,不在展示层面。

> **现实(2026-12-24,`src/app/mod.rs`、`src/ui/mod.rs`)。** 聊天边框的标题
> 不只展示静态 — 里面还住着按打开联系人的动态:可达性、`<status/>` 文本、
> 心情(XEP-0107)、存活设备的数量,而房间是成员构成与主题。从前这只活在时
> 间线里(`***` 讲主题,presence 行),也就是恰在人需要看一眼对方时滚进
> scrollback。
>
> 组装器只有一个 — `App::context_of`(`ChatContext`),而喂给它的是标题
> (`chat_context_line` + `fit_chat_title`)和 `/whois`:两条路在一切上不分
> 叉,包括「我们没看见的东西」。设备 — 只在多于一台时,否则标题对每个寻常
> 分钟大喊。而可达性自 2026-12-24 起永远展示,`available` 也算:成员列表里
> 图标沉默(`occupant_show_icon`)— 那里有几十个,而这里一行、一个人。从前
> 的沉默把意义翻了个:活着且可达的人在标题里什么都不显示,而空的摘要读起来
> 像「offline」,尽管 roster 至少知道点这个从未被见过的联系人什么(`–`)。
> 心情签名的 `<text/>` 同一天起活到摘要与 `/whois`(`ContactMood`),roster
> 行上留短名。可达性图标同一天起也携带单词:`⛔ do not disturb`、
> `◐ extended away` — 与 `/whois` 打印的一致(`presence_word`)。`◐` 与
> `○` 的区别只有画过这些字形的人分得清,而日志里枚举的 `Debug` 在导线上是
> `xa` 的地方交出 `Xa`。
>
> Presence 日志用同样的词开口了:
> `[12:34] alice@example.org/Conversations~d4IM is do not disturb — обед`。
> 从前类型按 variant 的 `Debug` 名打印(`is Dnd`、`is Xa`),而 `<status/>`
> 文本从来没进过这一行 — 日志断在类型上,而人写的消息只能去 `/whois` 里找,
> 那里到搜索的时点它可能已经换掉了。标题里消息活在其有效期间(不带
> `<status/>` 的 stanza 按 RFC 6121 §4.7.2 整体替换 resource 的状态),日志
> 是唯一看得见**改了什么**以及**何时**的地方
> (`test_the_presence_journal_words_the_show_and_keeps_the_message`)。
>
> 窄边框里的位置比摘要文本更贵:`context_room` 把列让给计数器 `↑N ↓M` 和搜
> 索 `🔍 k/n`,而摘要按剩余量组装 — 一块接一块,整体加入或干脆不加
> (`chat_context_line(ctx, cols)`)。落选的一块不会在 `do not dis..` 这种中
> 间被切;`fit_chat_title` 里的 `..` 留作保险,不是主机制。同一个真实跑批提
> 示了一个例外:人写的消息。「整体或全不」的政策在 80 列终端上把它整个吃掉
> — 那里的摘要预算约五十列,而人会写「не трогать: идёт рефакторинг ядра,
> срочное — в личное」— 而标题又读作「客户端不显示状态」,尽管 stanza 到了
> (`test_a_long_status_reaches_the_frame_of_a_normal_terminal`)。现在消息有
> 自己的退让位:放不下整体 — 就在引号内带着裁剪到达,而只有当它连四列
> (`MIN_STATUS_COLS`)都没剩下时 — 才消失。可达性的单词照旧第一个让步:从带
> 单词的组装与带图标的组装里,留下**整体**装下更多块的那个(相等时 — 装下
> 总量),所以 `«вернусь к 15:00»` 拿到完整的二十二列,而单词缩成 `⛔` —
> 裁剪是最后手段,不是优先权。`do not disturb` 值十四列,`«обед»` 值人写的
> 那么多。从前从右边缘的盲裁恰在人最先写了消息时丢掉它:类型占了位置,消息
> 没了,而这读作「客户端不显示状态」。摘要连三列都没剩下时 — 它整个消失,
> 吊在标题中间的短横看着像坏了。
> 宽度按屏幕列计量(`unicode_width`),不是 char:可达性的 emoji 占两槽,比
> `chars().count()` 看着宽,而按字符的算术会切坏边框。
>
> 表的键收进一个不变量:`contact_resources`/`contact_moods` 与 roster — 在
> `roster_key(bare)` 之下,房间的 `room_occupants`/`room_nicks`/
> `room_topics` — 在服务器给出的那个房间地址之下。contact 地址里的大小写混
> 合不再把 presence 丢进一个标题不读的表。房间主题 — 是房间的名片:
> `/leave` 和 `/close` 连同成员构成一起擦掉它,否则 `/whois` 会把我们已离开
> 的房间配上它的上一个主题。
>
> 测试:`test_the_context_line_is_silent_about_the_ordinary`、
> `test_the_context_line_shows_online_and_the_mood_note`、
> `test_mood_annotation_reaches_the_dossier_not_only_the_journal`、
> `test_the_context_line_of_a_room_leads_with_occupants_and_topic`、
> `test_the_title_gives_its_columns_to_the_counters_not_the_summary`、
> `test_the_title_is_measured_in_screen_columns`、
> `test_the_header_words_the_show_and_shows_the_status_text`(从 stanza 到边框
> 的整条路,不只是组装器)、
> `test_a_narrow_header_keeps_the_message_and_gives_up_the_word`、
> `test_a_long_status_is_cut_rather_than_thrown_away`、
> `test_a_long_status_reaches_the_frame_of_a_normal_terminal`(与真实终端同宽的
> 一帧 — 正是在它上面消息消失过)、
> `test_what_is_known_about_a_contact_reaches_the_frame`(画出边框 — 标题住在
> 里面,不在组装器的单元测试里)、
> `test_the_status_text_of_a_presence_reaches_the_dossier`、
> `test_presence_under_a_mixed_case_address_is_found_by_the_chat`、
> `test_the_room_topic_outlives_its_line_in_the_tape`、
> `test_leaving_a_room_forgets_its_topic`。

### 7.4 命令 — 保住 mcabber 风格

mcabber 的 38 条命令 → 精简但兼容的集合。**留下的:**

| 类别 | 命令 | 备注 |
|---|---|---|
| 输入消息 | `/say`、`/msay`、`/say_to` | 像 mcabber — 这点招人爱 |
| roster/书签操作 | `/add`、`/del`、`/move`、`/rename`、`/group` | 写进库,不写进 rc |
| MUC | `/room`、`/join`、`/part`、`/topic`、`/invite` | 全部分量 |
| 配置 | `/config set`、`/config get`、`/config explain`、`/config check` | 经 `toml_edit` 往返 |
| 调试 | `/rawxml`、`/version`、`/info` | `/rawxml` — 自 2026-12-20 且只入站;`/version`、`/info` — 没有 |
| 其余 | `/quit`、`/disconnect`、`/connect`、`/clear`、`/help`、`/source` | `/source` → include 文件 |

**删除的:** `/module`、`/bind`(→ keys.toml 文件)、旧意义上的 `/source`、
`/set`(→ `/config set`)、`/fifo`(→ 控制套接字)。

**新增的:** `/search`(FTS5)、`/history`(MAM-backfill)、`/theme`(切换)、
`/toggle`(快捷:`/toggle muc_log`)。

**现实:13 条命令和 3 个别名,不是 38**(`src/tui.rs`,dispatch 在
`handle_command`;别名 `/q`、`/who`、`/h` 由同样的分支解析,但不带进
帮助;`/help` 文本从 `COMMAND_HELP` 打印 — 与提示无参调用的是同一张列表,
而其中没有 `/help`:人已经在读它的输出;Tab 补全活在
`src/completion.rs` 自己的 `COMMANDS` 列表里,把两者对齐的是测试
`test_every_documented_command_is_completable`):

| 命令 | 状态 |
|---|---|
| `/say <text>` | ✅ 进当前 target;不带斜杠的空输入 — 同样是它。自 2026-12-09 在房间标签页里 body 以 `type='groupchat'` 发出(XEP-0045 §7.4,`conversation_is_a_room`)— 在此之前房间看不见它:stanza 是 `type='chat'`,而 `groupchat` 的唯一写者只剩 `/topic` |
| `/msg <jid> <text>` | ✅ stanza 按原样发给地址(连 resource 一起),而 `current_target` 存成规范裸 JID:看目标的既有 roster 高亮(`RosterEntry::jid`),也有 `activate_buffer`(目标 = 缓冲区键)— 在敲进去的字符串下两样都对不上(`test_msg_targets_the_contact_and_sends_to_the_device`) |
| `/target <jid>` | ✅ 缓冲区与目标 — 规范裸 JID(`canonical_bare_jid`):`/target Alice@Example.org` 会开出一个什么到都不来的标签页 — 入站(`from.to_bare()`)和自家回声(`send_to_target`)都不 — 打开的聊天显得死着,而通信在第二个标签页里进行(`test_target_buffers_the_contact_under_its_canonical_jid`) |
| `/join <room> [nick]` | ✅ 进入 MUC,缓冲区是 `Muc`(`get_or_create_muc`)。nick 按 `resolve_muc_nick` 链解析:这里点名的 → 该房间书签的 `nick`(XEP-0402,`BookmarkEngine::nick_for`)→ `[account] nick`(空 = 未设)→ 账号 login(`jid` 的 local 部分)→ `xmpp-tui`。不带 nick 实参时 TUI 把 `None` 送进解析 — 之后书签说话,然后是配置(`test_join_without_a_nick_defers_to_the_account`、`test_the_join_nick_prefers_the_command_then_the_config`、`test_ник_закладки_важнее_ника_аккаунта_но_не_важнее_команды`)。汇报行诚实地区分 nick:无 nick 是「→ Joining room」,有它是「→ Joining room as bob」。房间按解析器命名,不按人的字符串:`Jid` 把地址转小写,而 `xmpp.rs` 发出的房间事件已规范化(`from.to_bare()`)— `/join Room@Conf.Test` 会在别人的键下画标签页,而第一个房间事件又会为同一个开出第二页(`canonical_bare_jid`、`test_join_buffers_the_room_under_its_canonical_jid`) |
| `/leave <room>` | ✅;自 2026-12-09 也清 `room_occupants`(`handle_command`)— 从前成员列表活过离开、并在下次进房时浮回;自 2026-12-09 列表键规范成 JID(`canonical_bare_jid`):`/leave ROOM@conf.test` 清的是 `/join Room@Conf.Test` 攒下的同一个列表 — 按敲入的字符串找不到记录,于是上一会话的列表又被当作当前的端出来(`test_leave_clears_the_room_typed_in_another_case`)。自 2026-12-22 自己离开的行写进 `Status` 而不是房间:`/leave` 不关标签页,但对话 transcript 没义务存放我们自己的退场 — 服务器的回声按有意离开的标记识别(`App::self_left_rooms`),不按此刻已被摘掉的空 nick(`test_leaving_a_room_by_command_reports_in_status_too`)。同一天 `/close` 关标签页且不复活它:我们 `unavailable` 的回声不再重开房间、也不为它拉历史,「← Buffer closed.」汇报进 `Status` 而不是变成活跃的邻居,成员列表也在此处摘除 — `/leave` 会扔掉列表而 `/close` 不会,于是列表活过离开、再进房时旧账爬回来(`test_closing_a_tab_reports_in_status_not_in_the_next_tab`、`test_the_occupant_list_is_forgotten_with_the_room_tab`) |
| `/nick <nick>` | ✅ 自 2026-12-21:修改我们在当前房间的 nick(XEP-0045 §7.6)— `XmppCommand::ChangeNick` → `nick_change_presence`:发给 `room@conf/新nick` 的是不带 `<x xmlns='muc'/>` 的普通 availability(带 muc#user 负载的话服务会把 stanza 读成进房而不是改名 — `test_nick_change_presence_carries_no_muc_payload`)。此前没有这条命令:nick 在 `/join` 时给一次。同一天也关掉了 nick 的乐观发布:`XmppEvent::RoomNick` 在进房 stanza 发出后立刻发出,也就是客户端把自己**请求过**的名字当自己名 — 在服务的沉默修正(`110` + `210`)和 `conflict` 拒绝下,`muc = "mentions"` 的点名高亮会喊一个不存在的 nick。现在 nick 由服务器宣布:事件随它带 code 110 的 self-presence 发出(XEP-0045 §7.2.2,`own_nick_event`),而 `unavailable`+`303`+`110` 有意不通过 — 那颗 resource 是我们已不在的名字,发布它等于在服务器正在改名的瞬间把 nick 倒回去。被占的名字(`conflict`)不再是死路:阶梯 `nick2`、`nick3`,…(`next_nick_attempt`,上限 `NICK_RETRY_LIMIT`,状态 — 每房间一个 `NickState`);后缀接在阶梯的根部而不是最后一个被拒的名字上 — 否则 `sss2` 会生出 `sss22` — 而若被拒的名字与阶梯无关(它由 `/nick` 或成功的进房带来),根部就换成它(`test_a_stale_ladder_restarts_from_the_nick_the_server_refused`);`not-acceptable`(nick 被 affiliation 锁死)得不到重试,而在进房发生之前重试仍是进房(§7.2.1),不是改 nick;`⚠ Nick '…' refused — …, retrying as '…'` 这行写进房间缓冲区而不是 Status。获批的名字也存进 XEP-0402 书签(`BookmarkEngine::set_nick`)— 否则 `autojoin` 在重连时会回到旧名字。房间外 —「ℹ Not a MUC room — no nick to change.」,名字里带 `/` — 拒绝,无参数 — usage(测试 `test_cmd_nick_reaches_the_connection`、`test_cmd_nick_outside_a_room_refuses`、`test_cmd_nick_refuses_a_slash`、`test_the_self_presence_with_110_publishes_our_nick`、`test_a_nick_modified_by_the_service_is_the_one_we_adopt`、`test_the_retry_ladder_appends_to_the_original_nick`、`test_a_locked_roomnick_gets_no_retry`、`test_a_stale_ladder_restarts_from_the_nick_the_server_refused`、`test_the_accepted_nick_rewrites_the_bookmark_whole`) |
| `/topic <text>` | ✅ 自 2026-12-09:发出 XEP-0045 §8.1 的 stanza — `<message to='room' type='groupchat'><subject/></message>`(`room_topic_message`、`send_room_topic`)。此前这条命令什么都不发:主题带 ` 📋` 前缀写进 `Buffer::title`,房间无从得知,而别人改主题连反向也丢 — `<subject/>` 哪儿都不解析。现在房间的 `<subject/>` → `XmppEvent::RoomTopic` → 房间缓冲区里一行 `*** nick changed the topic to: …`;标题不进主题,裁它的是 `tab_max_title`。房间外 —「Not a MUC room」,无参数 — usage(`test_cmd_topic_reaches_the_connection`、`test_cmd_topic_outside_a_room_refuses`、`test_cmd_topic_without_args_shows_usage`、`test_room_topic_event_lands_in_the_room_buffer`) |

| `/muc <join\|leave\|nick\|topic\|occupants\|bookmark\|bookmarks>` | ✅ 自 2026-12-21:房间命令仿照 `/mam` 归进一个前缀 —— `COMMAND_HELP` 里一行,用 `split_once(' ')` 拆成 `sub_cmd`/`sub_args` 并做空白归一化(被委托的分支按第一个空格切参数:`/muc  join  room@conf` 若不 trim 就会交出一个空房间)。前缀没有、也不该有自己的实现 —— 分支带着裸写法调用 `handle_command`,而哨兵核对的不是「该走的 stanza 走了没有」,而是整个快照:发出的所有 stanza 和所有缓冲区的所有行(`test_muc_prefix_does_exactly_what_the_bare_verb_does`)。裸写法仍是主要形式 —— 在房间里,不带参数的 `/nick`、`/topic`、`/occupants` 和 `/leave` 作用于当前活动标签的房间;它没有写进 `COMMAND_ALIASES`,因为这里的别名意味着「短名代替」,而裸写法不是短名(何况该表只收不带参数的单个词)。裸的 `/muc` 打印手册里的 usage(`command_without_args`),未知子命令按名字拒绝,不会滑进兜底的 `Unknown`(`test_muc_without_a_subcommand_lists_them`、`test_an_unknown_muc_subcommand_is_refused_by_name`)。接受的子命令只有一个列表 `MUC_SUBCOMMANDS`,拒绝时打印的也是它(在分支之外另立第二份清单会与其无声地分道扬镳);usage 里的清单单独成行,而哨兵 `test_every_subcommand_named_in_the_muc_usage_is_dispatched` 正是为此挂着:`/help` 承诺的每个位子都必须被分派器接受。Tab 补全拿到了与 `/mam` 和 `/join` 相同的两个上下文(空词与部分词),也没有得到第二份子命令清单:`MUC_SUBCOMMANDS` 为此改成 `pub`,而 `src/completion.rs` 里自家的 `MAM_SUBCOMMANDS`/`OX_SUBCOMMANDS` 正是那种无声分叉的副本。房间上下文由 `/muc join ` 这个单独形式补上:`ends_with("/join ")` 对前缀 `"/muc join "` 不适用 —— 动词前面是空格而不是斜杠(`test_find_candidates_muc_prefix_offers_subcommands`、`test_find_candidates_muc_subcommand_offers_rooms`) |
| `/occupants`, `/who` | ✅ 房间成员列表,带 `@affiliation`、`role`、availability(`show`,XEP-0045 §7.7 —— 自 2026-12-20 起按协议原词打印)与参与者的 JID(`Occupant`,`src/app/mod.rs`);1-1 聊天里是「Not a MUC room」,没有任何 presence 的房间里是「No occupant info available」(两个分支都在 `handle_command`;第一个由 `test_cmd_occupants_in_private_chat_says_not_a_room` 和 `test_cmd_who_is_alias_of_occupants` 封住)。自 2026-12-21,房间参数是被读取而不是被忽略:此前 `/occupants other@conf` 画的是**当前活动**标签的成员列表,两者无从区分。现在房间既写在标题里(`👥 N occupants of <room>:`),也写在拒绝里(「No occupant info available for <room>」),解析不出的地址得到「not a JID」,个人聊天得到「Not a MUC room」,而不是别人的列表(`test_occupants_of_a_named_room_reads_that_room`、`test_occupants_refuses_a_room_argument_that_is_not_a_jid`、`test_occupants_of_a_personal_jid_says_it_is_not_a_room`) |
| `/whois [jid]` | ✅ 自 2026-12-24:用客户端已经见过的东西为打开的对话对象(或参数地址)拼出档案 —— **一 stanza 都不发给服务器**。打印 availability、`<status/>` 文本、心情(XEP-0107)、活着的设备及其各自的 `<show/>` 与状态、最近一次签名块和 OpenPGP 公钥的指纹;对房间 —— 成员列表、主题和我们的 nick 及其角色。地址栏里的地址是裸的:参数经 `canonical_bare_jid` 裁剪,而带 resource 的地址单列在设备清单里(`test_cmd_whois_prints_only_what_the_client_actually_saw`)。凡客户端没见过的都打印成 `—`/「no presence seen」而不是编造(`test_cmd_whois_invents_nothing_about_a_contact_it_never_saw`);解析不出的参数得到「not a JID」而不是空档案(`test_cmd_whois_refuses_an_argument_that_is_not_a_jid`)。房间的主题保留到 `/leave`/`/close` 为止 —— 房间卡片随其成员列表一起擦除(`test_leaving_a_room_forgets_its_topic`) |
| `/search <query>` | ✅ FTS5 → 本次查询自己的 search 缓冲区(`search:<query>`);不带参数 —— 用法提示;查询文本里的引号、`NOT`、`OR`、连字符和 URL 都不会弄坏搜索(`fts5_expression`)。应答整体在 `search_history_lines` 里拼好,失败(查询被中断、history 锁被毒化)是同一个缓冲区里带 `⚠` 的同一类行,而不是 XMPP 任务的 panic(`test_a_poisoned_history_lock_answers_instead_of_killing_the_client`) |
| `/history [jid]` | ✅ 自 2026-12-10:向对方发 MAM 档案请求(未指定 JID 时用当前缓冲区)。对房间(MUC MAM,IQ 发给房间)、1-1 和参与者私聊(IQ 发给服务器带 `<field var='with'>`,`with` 过滤器 —— XEP-0313 §4.1)都可用。RSM 上限 50 条 stanza;不带 JID 重复请求时用缓冲区的 `end` = `oldest_stamp`(「再往前」翻页)。会话启动时请求也会发给每个已加入的房间。`end` 按 RFC 3339 格式化而非 Unix 秒;翻页时省略 `start` —— 否则 `now-24h` 的边界会挡住旧消息 |
| `/theme <name>` | ✅ edge/dark/light,热切换 |
| `/mood [name] [text]` | ✅ XEP-0107(发送仅在 `ui.send_mood = true` 时)。接收:联系人 roster 行里的 `🎭{mood}`,外加心情变化时 Status 缓冲区的一行。自 2026-12-09,`App::contact_moods` 按裸 JID 作键 —— 与 roster 本身一致:`mood` 带着 resource 到来,而按完整 JID roster 永远找不到标记,于是无论对方什么心情界面上都不见 `🎭`(Status 缓冲区那行倒是照写在写,所以缺陷不可见)。测试 `test_contacts_mood_is_keyed_the_way_the_roster_looks_it_up`、`test_mood_shows_up_next_to_the_contact`。同一天的 2026-12-09,心情也开始被松开:`mood` 是随 presence 进来的,而 `unavailable` 关闭 availability —— 也就意味着关掉挂在其中的一切。`contact_moods` 只增不减,于是 `🎭happy` 会守在已下线联系人发灰的图标旁边,苦等一场也许永不会出现的新心情。现在按 availability 聚合熄灭:只要还有一个活设备,心情就保留,哪怕发来它的那部手机已经掉线。测试 `test_a_contact_going_offline_takes_its_mood_with_it`、`test_a_mood_outlives_the_device_that_announced_it`。自 2026-12-24,表的值类型成了 `ContactMood { name, note }`:`<text/>` 注解此前被拼成一条本地日志行,表里只剩裸的 `happy`,于是 `/whois` 和聊天标题都看不见注解 —— 展示的是一份当事人自己没读过的档案。roster 行分到的仍然是 `name`。测试 `test_mood_annotation_reaches_the_dossier_not_only_the_journal`、`test_the_context_line_shows_online_and_the_mood_note` |
| `—` | **Roster:分组(RFC 6121)。**自 2026-12-10:连接时发出 IQ-get `jabber:iq:roster`,应答与 push 更新被解析并以 `XmppEvent::Roster { items }` 送出。TUI 补全联系人的 `RosterEntry::groups`;分组不是行内的标签,而是分区标题(`≡ Friends`),无分组的联系人住在 `General` 分区。由 presence 构造的条目保留,分组随 IQ 应答到达时追加上去(通常更晚)。Roster push 自 2026-12-20 起被完整解析:普通条目走同一个 `XmppEvent::Roster`,而 `subscription='remove'`(§2.1.6、§2.5.2)走单独的 `XmppEvent::RosterItemRemoved`,它把联系人从 roster 里去掉,不动缓冲区也不动 SQLite 历史;此前在另一台设备上的删除会变成一个无名条目,而联系人会在下次启动时复活(测试 `test_a_roster_push_reports_subscription_remove_as_a_removal`、`test_a_remote_roster_removal_forgets_the_contact_but_keeps_the_chat`)。同一天的 2026-12-20 也还上了 §2.1.6 的两笔欠账:push 的 `from` 与账号 bare JID 比对,别人的 push 被拒绝且数据不被应用(`roster_push_authorized`),被接受的 push 用带其 `id` 的空 `<iq type='result'/>` 确认(`roster_push_ack`,测试 `test_a_roster_push_is_answered_with_an_empty_result`)—— 此前来自 roster 的入站 `Iq::Set` 被无声吞掉,而服务器把这读成未送达的 stanza。同日还堵上了同类别的通用漏洞:我们解析不了的入站 `iq type='set'`(IBB 发起、SI,什么都可能)会得到 `cancel`/`service-unavailable`(`iq_service_unavailable`,测试 `test_an_unhandled_iq_set_is_refused_not_ignored`),而不是被发送方读成断线的沉默;RFC 6120 §8.2.3 第 3 条要求对每个 `get`/`set` 作答,§8.3.1 第 1 条把这件事对 IQ 定为 MUST,§8.3.3.19 给出条件与类型 `cancel`。同一个拒绝也回给别人的 roster push —— §2.1.6 允许沉默,但对「没接受」摆出两种行为只会添乱。Roster 视图自 2026-12-21:切分分区只有一处 —— `src/ui/mod.rs` 的 `roster_sections`;行从它画(`build_grouped_roster`),按键也从它长(`roster_rows`),于是「画的是一套、切的是另一套」从此不可能。标题带计数:`≡ Friends (2/3)` —— 三人中两人在线;分子是「非 offline」(away 和 xa 都是坐在键盘前的人),分母是全体成员含被隐藏的,所以离线者被藏起时 `(2/3)` 读作「有一人此刻不可见」而不是「小组死绝了」。折叠的分区是 `▸ Friends (2/3)`:联系人隐藏,标题保留 —— 否则折叠就等于把联系人从列表里删掉。`F5` 隐藏没有活 presence 的联系人(无人的分区连标题一起消失 —— 一片空虚上的零会让光标掉坑),`F6` 一键折叠/展开全部,标题上的 `Left`/`Right`/`Enter` 只作用于该组;列表重建后光标跟着联系人走,而不是留在原来的行号上。视图熬得过重启:`roster_hide_offline`(「1」/「0」)与 `roster_collapsed`(分区名的 JSON 数组)躺在 `app_state` —— 就是收状态和心情的那张表;没有迁移,写在按键当下而不是退出时(崩溃和 Ctrl-C 不会调 `save_state`),解析不出的值被忽略而不是被猜。测试 `test_roster_group_header_counts_online_and_total`、`test_collapsing_a_group_hides_its_contacts_but_keeps_the_header`、`test_collapsing_parks_the_cursor_on_the_group_header`、`test_hiding_offline_drops_the_contacts_and_the_headers_around_them`、`test_hiding_offline_moves_the_cursor_to_the_next_visible_contact`、`test_f5_hides_offline_and_f6_collapses_every_group`、`test_left_and_right_collapse_and_expand_the_header_under_the_cursor`、`test_the_roster_view_survives_a_restart`、`test_the_roster_view_is_written_in_the_documented_format`、`test_a_corrupted_roster_state_is_ignored_not_guessed`。导航走**所有**行,标题与联系人一样是一行:从前跳过标题的做法在分组全部折叠时不留任何可落脚处,光标原地僵死,而混排列表里也够不着被折叠的分组去展开。`Home`/`End` 是「到人」的手势(第一个/最后一个联系人),当没有任何联系人可见时 —— 第一行/最后一行;2026-12-21 之前这种情况下的 `End` 会跳到第 0 行,也就是跑到顶上。左键点标题即折叠/展开该组 —— 鼠标走的是与渲染和按键同一份 `roster_rows`,否则标题就只有键盘能碰。测试 `test_arrows_walk_the_headers_when_every_group_is_collapsed`、`test_down_stops_on_the_header_of_a_collapsed_group`、`test_home_and_end_reach_a_header_when_no_contacts_are_visible`、`test_home_and_end_still_land_on_a_person_when_contacts_are_visible`、`test_the_roster_window_follows_the_cursor`、`test_mouse_click_on_a_group_header_toggles_the_group`。未做:roster versioning(§2.6 / XEP-0237) |
| `/clear`, `/help` (`/h`), `/quit` (`/q`) | ✅ |

> **现实(2026-12-09,`src/tui.rs`、`src/xmpp.rs`)。**地址在客户端**承诺**动作的
> 地方校验,而不是在它发送的地方。有三条命令曾先承诺后校验:
>
> - `/target https://example.org/docs` 会创建缓冲区、默默把链接当收件人并打印
>   `→ Target set to …`。校验只住在 `send_to_target` 里,也就是说被拒的是下一条
>   消息 —— 而且已经带着垃圾 `current_target`。这与鼠标菜单(§6)已堵上的属
>   同一类,但键盘路径仍然敞着。
> - `/join @conf.example`(丢失的 nodepart)会打印 `→ Joining …` 并开出一个
>   从未被连上的房间标签页:`xmpp.rs` 拼出 `room/nick`,解析不了它,然后
>   **一声不响**什么都不做。
> - `/leave room@conf@other` —— 同上:退出根本没做,却报 `→ Leaving`。
>
> 现在 `jid_rejection`(与 `is_addressable` 同一套校验,但带解析器给出的原因)
> 站在 `handle_command` 里任何承诺之前,拒绝会连原因文本一起打印,而 `xmpp.rs`
> 不再吞 `JoinRoom`/`LeaveRoom` —— 它发 `XmppEvent::Error`,后者进入状态缓冲区
> (对控制 socket 同样重要:`control.rs` 根本不校验地址)。顺带,房间成员资格只在
> presence 成功发出之后才写进 `joined_rooms`:此前在发送前就登记,失败的进房它也
> 照活不误,于是路由器守着一个我们根本没进去的房间等 groupchat 流量。测试
> `test_cmd_target_refuses_a_non_jid`、`test_cmd_join_refuses_a_room_that_is_not_a_jid`、
> `test_cmd_leave_refuses_a_non_jid_room`。
>
> 自 2026-12-09,校验与键 — 同一个函数:`canonical_bare_jid` 既交出让谁出拒绝的
> 原因,也交出标签页必须用来命名的地址。`Jid` 把 node 和 domain 转小写,而
> `xmpp.rs` 吐出的事件已是 `from.to_bare()` —— `/target Alice@Example.org` 画出的
> 标签页看着就是死的:入站和自家回声都不往这儿来,通信在第二个标签页里进行。
> 边界留在鼠标一侧:点击和「Reply」从光标底下取地址,而那是 stanza 的 `from` ——
> 连 resource 一起;`send_to_target`、`on_typed` 和 `check_composing_timer` 自己
> 解析目标,所以这不影响投递,缓冲区也不切换 —— 点 roster 除外:那里联系人本身
> 就是打开对话的意图,所以它走 `/target` 的路(`get_or_create_chat` +
> `activate_buffer`,§7.6)。
>
> JID 解析器(`jid` 0.12)真正拒绝什么、放行什么,值得知道:`resourceprep` 放行
> resource 内部的空格和 `/`(`nick with spaces` 解析得过),倒是在空的 nodepart
> (`@conf.example`)、第二个 `@`、带空格的域名以及整个 URL(`https://…` 过不了
> idna)上翻车。凭眼睛判断「像不像 JID」是不行的 —— 只有 `Jid::from_str`。
>
> 命令此前活在三个互不核对的列表里:`handle_command` 的分支、`/help` 里的字面量、
> 给 Tab 用的 `COMMANDS`。后果在终端里看得见:`/say`、`/target`、`/join`、`/leave`
> 和 `/theme` 都带 `!args.is_empty()` 的 guard,不带参数的调用会掉进 `_` 分支,
> 对一条调度器明明认识的命令打印「Unknown: /theme. Try /help」。「Usage:」提示也
> 存在 —— 但只有 `/search` 和 `/topic` 有,也就是恰好是分支作者想起了它的那两处。
> 现在手册与提示都读 `COMMAND_HELP`:`/help` 打印它的行,而 `_` 能区分已知命令的
> 残缺调用与真正的未知命令。测试 `test_bare_command_shows_usage_not_unknown`、
> `test_documented_commands_are_dispatched`(被描述的命令不得回答「Unknown」)和
> `test_every_documented_command_is_completable`(手册与 Tab 补全不再像当初因
> `/occupants` 那样分家)。
>
> 空 body 不是消息。Enter、`/say` 和 `/msg` 汇聚于 `send_to_target`,那里曾没有
> guard:几个空格会作为真 `<body>` 进入网络,缓冲区里画出一条空的 `<me>` ——
> 客户端确认了一次对方根本没看到的发送 —— 而 `/msg alice@example.org   ` 空 body
> 还会切换 `current_target`:下一行就发给另一个联系人了。空输入也能进历史,而
> `push_history` 溢出时从 50 元素的窗口头上摘条目 —— 连按几个 Enter 就能把真正的
> 记录顶出去。现在拒绝与承诺印在同一处(`⚠ Not sent to '…': empty message`),而
> `submit_input` 不把空输入放进历史也不放进调度器:输入区全空时按 Enter 只是清空
> 它 —— 为每次误按 Enter 都警告一声只会是噪音。测试
> `test_a_body_of_only_spaces_never_leaves_the_client`、
> `test_a_blank_body_does_not_move_the_target`、`test_blank_input_is_not_a_history_entry`。

> **现实(2026-12-09,`src/tui.rs`、`src/xmpp.rs`)。**对房间里说的话没有到达房间。
> `send_message` 用 `Message::new` 拼 stanza,而那是 `type='chat'` —— 而 XEP-0045
> §7.4 要求 `<message to='room@conf' type='groupchat'>`。带 `type='chat'` 的 body
> 发到房间裸 JID,就是发给房间本身的一条私信:那里不存在空 resource 的参与者,
> 于是服务回 `service-unavailable` 或者默默把 stanza 丢掉。而人自己看得见这句话:
> `send_to_target` 的本地回声在发送前就往缓冲区写行,于是日志里的记录看起来像已
> 送达。在这次修正之前,crate 里 `groupchat` 的写者只剩 `/topic`
> (`room_topic_message`)。
>
> stanza 类型跟着对话走:`conversation_is_a_room` 要求收件缓冲区是
> `BufferKind::Muc` **且**地址是裸的;`room@conf/nick` 的类型保持 `chat`,因为那是
> 说给某个参与者的私房话(XEP-0045 §7.5),不是抛进房间的话。决定住在 TUI,因为这
> 是关于人的标签页的事实:`joined_rooms` 连接只知道我们被放进去了哪些房间,而控制
> socket 完全看不见缓冲区,所以只发私信(`parse_command` —— `groupchat: false`)。
> stanza 拼装抽成了纯函数 `body_message` —— 仿照 `room_topic_message`,好让类型、
> 地址与 `<body/>` 无需连接即可检验。测试
> `test_a_body_typed_in_a_room_tab_leaves_as_groupchat`、
> `test_a_private_word_to_an_occupant_stays_a_chat_stanza`、
> `test_a_body_stanza_for_a_room_is_a_groupchat_stanza`、
> `test_a_body_stanza_for_a_contact_is_a_chat_stanza`。
>
> 这次修正的代价是自家回声:groupchat 被服务带着作者 nick 退回来,`RoomMessage`
> 带 nick 却不带 stanza 的 `@id`,而本地副本标着 `<me>` —— 自己的话会被看见两遍。
> 修正前第二份消息是唯一的一份 —— 而且是没送达的那份。**紧随的下一个提交就修掉了
> —— 立身之本是 `@id` 里的 pid(`next_message_id`):**活跃的房间分支在写入历史
> **之前**先问去重裁决(`room_message_is_new` → `history.knows_id`),而带发送时
> 颁发 id 的 stanza 就是我自己的话,本地回声早已把它画出来(XEP-0045 §7.4 要求
> 服务把 groupchat 退回给发送者)。「先裁决、后写入」的次序是有原则的:写入本身
> 就会登记 stanza 的 id。`log_muc = false` 时也照常工作 —— 出站消息永远写,该
> flag 只切别人的房间行。别人的话与此无关:它的 id 不可能在我们库里,而不带 id 的
> stanza 无从与任何东西对上。测试 `test_the_rooms_own_replica_is_not_shown_twice`、
> `test_a_foreign_room_message_is_still_shown`、
> `test_the_show_verdict_precedes_the_history_write`。
>
> **重复挺过了显示、还赖在库里(2026-12-22,`src/history.rs`)。**
> `room_message_is_new` 的裁决修好了时间线,却没有修历史:房间消息照样走进
> `insert_with_ids` 并作为**第二**行落库 —— 因为按 `origin`-id 的重复谓词除了比对
> 会话和文本,还比对 `direction`。对自己发的 stanza,它确实有区别:发送时它作为
> `out` 入库,房间又把同一份作为入站退回来(§7.4),而房间档案里的作者是房间。
> 这个分歧被读成「`origin`-id 发给了第二条 stanza」—— 日志里每条自家消息上挂的
> 正是那条 `WARN` —— 而第二行会在加载历史时浮出:没有 nick、署着房间的地址,也就是
> 「`<me> 文本`」旁边站着「`<bots@conference.localhost> 文本`」。方向从 stanza 的
> 判定特征清单里删掉了:它取决于 stanza 走哪条路到我们手里,而不取决于 stanza
> 本身。不同的 `sid`、不同的会话、不同的文本仍给出独立的行,而 MAM 铺底的
> `result-id` 会挂到已躺着的那条上。方案的猜想指向 MAM 铺底 —— 未获证实:完全不跑
> `/mam fillgaps` 的演练(`research/sim/scenarios/p4-muc-live.txt`)也给出同一句话
> 的两行,也就是说重复是活回声生出来的。测试
> `комнатная_реплика_своего_сообщения_не_плодит_вторую_строку`、
> `тот_же_текст_другой_станции_не_сливается_с_моим`。
> 在目标 ejabberd 26.09 上(`research/sim/scenarios/p4-muc-ejabberd.txt`)——
> 同样:只有一行 `direction=out`,房间的服务器 `stanza-id` 挂在它上面,时间线里
> 那句话只以 `<me>` 出现一次,日志没有 `WARN`。两套现场的房间 MAM 档案都是空的
> (在 `message_ids` 里没有一个 `result`-id,而铺底分支在重复上也会登记 id ——
> 意味着无处可应答),所以档案路径没有被模拟覆盖,只靠测试
> `test_archive_copy_of_our_own_message_attaches_the_server_ids` 和
> `комнатная_реплика_своего_сообщения_не_плодит_вторую_строку` 撑着。
>
> **对参与者说的私房话 — 自己的标签页(2026-12-10,`src/tui.rs`,依用户决定)。**
> 上文从发送侧剖析了 XEP-0045 §7.5;接收侧它一直是瞎的:从 `room@conf/nick` 到来的
> `chat` stanza 按裸地址作键,落进房间的公共 transcript —— 任何打开这个标签页的人
> 都看得见它,尽管在网络上它只发给一个人。回程更糟:标签页仍是房间标签,
> `conversation_is_a_room` 回答 `groupchat`,于是对私信的回复被广播给了全房间。
>
> 会话键拼在 `conversation_key` 里:只有当裸地址已知是 `Muc` 缓冲区时 resource 才
> 被保留。普通联系人的 resource 是别人的设备,`alice/телефон` 与 `alice/ноутбук`
> 必须始终是同一个标签页,否则同一场对话的历史会躺在第二个键下。一个函数服务三条
> 路 —— 接收(`XmppEvent::Message`)、自有副本(`XmppEvent::OwnMessage`:carbon 的
> `<sent/>` 与 MAM 卸货,私聊时其中 `peer` 是 `to`,也就是带 nick 的地址)与本地
> 回声 `send_to_target`;否则回复的回声会画在房间里、而回复本身在私聊里。历史没有
> 因分裂而散架:`store_message` 自己就用 `bare_key` 规范化键,所以 `/search` 能在
> 房间记录之间找到私聊。标签页标题是完整 JID,而这是唯一 JID 带 resource 的标签页
> 键:`/target` 依旧把地址规范化,所以 nick 没法手动点名,而 `/msg room@conf/nick`
> 也不切换标签页:`current_target` 仍是裸房间 —— 但 stanza 类型是对的(`chat`),
> 因为 `conversation_is_a_room` 看得见 resource。测试
> `test_a_private_message_from_an_occupant_gets_its_own_buffer`、
> `test_the_echo_of_a_private_reply_stays_out_of_the_room`、
> `test_a_carbon_of_a_private_reply_lands_in_the_private_buffer`,最后一个防的是
> 反向事故:联系人的 resource 不得滥开标签页。

设计表里剩下的**一个都没实现**:`/msay`、`/say_to`、`/add`、`/del`、`/move`、
`/rename`、`/group`、`/room`、`/part`、`/invite`、`/connect`、`/source`、`/toggle`。
配置只能编辑 TOML + 重启来改。`/gibberish` 在源码里能碰到 —— 那是测试字符串,
不是命令。

#### 7.4.1 帮助:40 个主题而不是一行 usage(2026-12-22)

`/help` 从前打印 `COMMAND_HELP` —— 每条命令一行。对一个不知道 MAM 或 MUC 为何物
的人来说,这是一本关于键盘而不是关于协议的手册:从「Выгрузка архива с сервера
(XEP-0313)」这一行里推不出为什么要铺档案、`more` 与 `fillgaps` 差在哪。第二个
入口 —— Tab 补全 —— 更不保证解释任何事:它补全,不教学。

来源是一张表 `HELP_TOPICS`(`src/help.rs`):`key`(也就是 `/help <key>` 的参数)、
`title`、`summary`(列表里的一行)与 `body` —— 一长页,以 `Usage:` 开头、以
`See also:` 收尾。40 个主题:31 条命令与 9 个概念(`jid`、`stanza`、`presence`、
`roster`、`archive`、`file-transfer`、`search-syntax`、`encryption`、`pep`)。
`mam` 和 `muc` 两页名义上是命令页,却按概念来写 —— 先讲「这在协议里是什么」,
再讲「怎么敲」。页面文本是英文的:它引用规范和服务器术语,翻译 XEP 术语只会造出
第二本词典,而按它到原文里什么都查不到。

三个入口,一个来源:

| 入口 | 做什么 |
|---|---|
| `/help` | 命令表,外加一行指向 `/help <тема>` 的提示 |
| `/help <тема>` | 把页面打印进当前缓冲区的消息流 |
| `Tab` 后接 `/help ` / `/help <тема> ` | Browse 窗口:左侧主题、右侧预览。主题名后带空格时,列表把主题换成参数值(`ARG_HELP`,11 条命令),而 `Enter` 补全的是已经拼好的命令 —— `/mam history` |

每条都曾真实付出过错误代价的决定:
- **页面进缓冲区,而不是单独的屏幕。**自带的阅读模式意味着自己一套按键分支、
  `Esc` 的第四种含义、第二套换行/滚动 —— 也就是聊天面板已经在做的那些事:按词
  换行、`PageUp`/`PageDown`/`Home`/`End`/滚轮、`/copy`、`/search`。两个各自实现的
  滚动会无声分叉,而 `/help` 的页面就是普通缓冲区里的普通文本,过着它的滚动。
- **Browse 模式住在窗口自己身上,不从输入行重算。**
  `CompletionPopup::help: Option<BrowseSource>` 在打开的一刻一次性决定「这是手册
  还是补全」;`completion_popup_rect` 读这个字段,而不是回头再问输入行。否则滚轮
  翻的就不是画出来的那个矩形 —— 与 roster 的导航与绘制共用一个函数的理由相同。
  Browse 窗口更大(最多 116×26 而不是 60×12):页面按约 78 列排版,60 列的预览
  只会露出单词的开头。
- **矩形由 `help_browse_rects` 计算,不由绘制者目测。**内部区域按
  `CompletionPopup::visible_rows` 扣掉的同样三行高度来扣 —— 否则列表和它的滚动
  会对不上。内部宽度低于 60 列时预览整个消失(`Rect::ZERO`),而不是去蚕食列表:
  宽度的三分之一归列表(18–40 列),而剩下 30 列里页面的任何一行都读不成句。
- **截断标记用绘制所用的同一种换行来数。**`browse_preview` 用
  `crate::wrap::wrapped_height` 量页面 —— 也就是稍后把页面切成行的那个
  `wrap_lines` —— 只有装不下时才在 `rows - 1` 处截断并补上
  `… page continues — Enter prints it`。另起炉灶的第二套计数(「大约按换行数」)
  要么给装得下的页面标上记号,要么把本来装得下的页面悄悄切掉。属性测试一次盯住
  两条边界:被标记的页面必须连同标记本身装进 `rows`(并且不露出原文的尾巴),
  没被标记占位的则必须走到原文的最后一行。
- **Browse 的过滤器就是补全那套 fzf `contains`。**所以同义词活在 `summary` 里
  (「archive」「xep-0313」「groupchat」),不需要第二个索引就能当过滤词用:
  `/help arch` 同时找到 `archive` 和 `mam`。
- **表由哨兵看着。**`see_also` 里指向不存在主题的链接,与一条不存在的命令是同一种
  谎言;页面里提到的 `/命令` 按真正的分派器核对(`command_arms()`)。文档必须讲清
  入口本身怎么用 —— 为此挂着
  `test_the_docs_tell_how_to_open_and_read_the_help`。

### 7.6 完整的鼠标支持

mcabber 里鼠标靠 `set use_mouse = 1` 打开,而它只给日志滚动。这不够:终端
(Kitty、iTerm2、WezTerm、GNOME Terminal、tmux)十年来早就能通过 SGR 转义序列做
多得多的事,而 crossterm 把这一切都转成 `MouseEvent` 递上来。

**鼠标捕获模式(crossterm):**

| 模式 | 事件 | 何时开启 |
|---|---|---|
| `MouseMoved` | drag + move | 按住按键时(用于选文字) |
| `MouseButtonLeft` | 点击 | 总是 |
| `MouseButtonRight` | 点击 | 总是 |
| `MouseButtonMiddle` | 滚轮 / 点击 | 总是 |
| `MouseWheelUp` | 向上滚动 | 总是 |
| `MouseWheelDown` | 向下滚动 | 总是 |
| `MouseWheelLeft` / `Right` | 水平滚动 | 终端支持的话(Kitty、WezTerm) |

**按屏幕区域的行为:**

```
┌─ roster ────────┬─ chat log / buffer ─────────────────
│                  │
│  Left click:     │  Left click:
│   • на JID       │   • на JID/URL → открыть в браузере
│     → фокус      │   • на `@ник` → /say ник:
│   • на группу    │   • на `#канал` → /join #канал
│     → свернуть   │   • на сообщении → выделить
│   • на unread    │     (для copy-paste / reply)
│     → перейти    │  Right click (на сообщении):
│  Right click:    │    → context menu:
│   → context menu:│      Copy, Reply, Quote, Edit,
│     Chat, MUC    │      Delete (if own), Retract
│     Info, Remove │  Wheel up/down:
│  Wheel up/down:  │    → scroll 3 строки
│    → switch      │  Shift+Wheel: горизонтальный скролл
│      buffer      │  Ctrl+Click: открыть JID в новом буфере
│                  │
├─ tab bar ────────┤
│  Left click на буфере → фокус
│  Middle click → закрыть (MUC)
│  Wheel на tab-line → switch buffer
│
├─ input line ─────┤
│  Left click → установить курсор (если мультилайн / vi-mode)
│  Right click → paste (OSC 52 или выделение)
│  Drag → выделить текст
│
└──────────────────┘
```

**双击 / 三连击:**

| 动作 | 在日志里 | 在 roster 里 | 在输入行 |
|---|---|---|---|
| **双击** | 选中光标下的词 | 打开联系人 | 选中单词 |
| **三连击** | 选中整行 | — | 选中整行 |
| **Ctrl+Click** | 打开 JID/URL,不松开选区 | 在新标签页打开 | — |

**上下文菜单(右键 / `Menu` / `F10`):**

实现:盖在 ratatui 之上的自定义 popup 控件(阴影、边框、动作列表)。它出现在点击
坐标处,而 `Menu`/`F10` 出现在 roster 或成员列表的选中行上方,焦点在输入框时 ——
在最靠近的可见消息上方。条目取决于光标底下的对象:每个条目后面都跟着一次拒绝的
菜单比没有菜单更糟,所以条目列表为空时根本不打开菜单(悬在消息流的空白处、输入框
上或边框上时没有菜单)。

```
строка ленты комнаты (чужая):
┌────────────────────┐
│ Copy text          │
│ Copy raw           │
│ Copy link          │
│ Open example.org   │
│ Reply to @bob      │
│ Mention @bob       │
│ Search in room     │
│ Copy nick          │
│ Quote              │
└────────────────────┘

контакт ростера:               участник комнаты:
┌────────────────────┐         ┌────────────────────┐
│ Open chat          │         │ Open chat          │
│ Copy name          │         │ Mention @nick      │
│ Copy JID           │         │ Search in room     │
│ Close tab          │         │ Copy nick          │
│ Remove from roster…│         │ Copy JID           │
└────────────────────┘         └────────────────────┘

заголовок группы:
┌────────────────────┐
│ Collapse group     │
└────────────────────┘
```
`Copy link` 和 `Open <hostname>` 只在链接上出现(条目里写主机名,而不是抽象的
「浏览器」),`Copy JID` 在地址上,`Mention` / `Search in room` / `Copy nick` 只在
别人的房间行上,参与者列表里的 `Copy JID` 只在服务器公开了 JID 时,`Close tab` 只
在对话开着时。在词典不认识的词上,列表底部会添上 `Suggest fixes`(有候选时)和
`Add to dictionary`。旧草图里的 `Edit` / `Retract` 条目没有:修改已发送的消息是
XEP-0334 / XEP-0424,客户端里两者都没有;草图里的「Chat with JID」变成了 roster
联系人和房间参与者上的 `Open chat` 条目。

菜单导航 — 方向键或鼠标;Esc / 点外面 — 关闭。

**Roster drag & drop:**

- **拖 JID** 从 roster 到输入框 → 插入 `/say jid `
- **拖 JID** 从 roster 到消息流 → 切换缓冲区
- **拖分组** 从 roster 到另一个分组 → 移动联系人(`/move` 的类比)
- **拖标签**(缓冲区)重排序(有争议;由选项开启)

**配置:**

```toml
[ui.mouse]
enable   = true           # master switch
scroll_lines = 3          # строк за одно событие колеса
right_click_menu = true   # контекстное меню
drag_drop_roster = true   # drag JID/group в ростере
url_open_cmd = ["xdg-open", "{url}"]  # чем открывать ссылки
```

**按住鼠标时禁用输入:**用户一开始 drag/选择 — 键盘输入失效直到松开按键。这
解决了文本选择与按键触发命令之间的冲突。

**测试:**点击直接用 `crossterm::event::MouseEvent` 模拟 — 自 2026-12-09
`handle_mouse` 把屏幕尺寸作为参数接收(`area: Rect`),不需要活的 `Terminal`,
因此点击的解析在普通 `App` 上的测试里就能验
(`test_mouse_wheel_pans_the_roster_and_stops_at_the_last_page`,
`test_clicking_a_roster_contact_opens_its_conversation`)。此前该函数为了一个
`terminal.size()` 攥着 `&Terminal<CrosstermBackend<Stdout>>`,于是它的任何分支都
不可测 — roster 点击分支一直就在利用这一点。上下文菜单的状态用 golden 测试。

**现实(`handle_mouse` 里的处理,`src/tui.rs`):**

| 承诺 | 事实 |
|---|---|
| 日志与 roster 滚动 | ✅ 聊天和 roster 里的滚轮,`mouse.scroll_lines` 取 `max(1)`。聊天方向以 roster 为准校直:`chat_scroll_delta` 翻符号,因为聊天的 `scroll` 是**离最新端**的偏移,而 `roster_offset` 从头算起。此前向下滚轮会钻进历史、同时把 roster 往上抬:一个手势在一块屏幕的两个面板里把内容朝相反方向推(`test_chat_wheel_direction_matches_the_roster`) |
| 补全窗口上方的滚轮 | ✅ 自 2026-12-22 — 分支站在其他一切**之前**(上下文菜单亦然),并按绘制 overlay 时同一个 `completion_popup_rect` 做命中;手势移动候选光标(`App::completion_wheel`,窗口跟着光标走),而窗口底下的聊天不抖。此前滚轮不知道有 overlay:约 100 条候选的列表(`/mood `)既不能用鼠标也不能用键盘滚动 — `scroll_offset` 不被绘制者读取,而 `PageUp`/`PageDown`/`Home`/`End` 落进聊天分支,把窗口连同已输入的过滤器一起关掉(`test_the_wheel_over_the_completion_popup_scrolls_the_list`) |
| `PageUp`/`PageDown` | ✅ 自 2026-12-09 — 与滚轮同一个 `scroll_chat`,两端有界:比最新端更新、比首条消息更旧都无路可走。此前键盘分支做 `scroll += 10` 不设顶:按几下就把窗口推出起点,`chat_end` 归零,聊天画成一屏空白 — 客户端看着像挂了(`test_scroll_chat_is_clamped_at_both_ends`) |
| 向上手势加载档案 | ✅ 自 2026-12-21 在**所有**手势上:`PageUp` 和滚轮自己调 `try_auto_load_more`,跳到顶部则经 `scroll_chat_top`。此前 `Home` 不在此列:人落在已驻内存内容的开头,历史再也不动。整条向上之路都已验证:`t_the_jump_to_the_top_loads_history_too`、`t_reading_past_the_buffer_limit_keeps_walking_back` |
| `End` 从库里补尾巴 | ✅ 自 2026-12-21 — 分支调 `App::go_to_the_newest`,而不是 `Buffer::scroll_to_bottom`。在硬顶(`Buffer::reader_cap`)上,消息流里根本没有最新的行:它们被远端的裁剪切掉了,而 `scroll_to_bottom` 把你带回档案中段 — 最新一条消息用什么手势都看不到。现在窗口先往下放(随之天花板变成普通的,裁剪改从头部一侧进行),然后尾巴从 SQLite 补进来。测试 `t_end_past_the_hard_ceiling_fetches_the_tail_from_the_database` |
| 右键 → 上下文菜单 | ✅ `ContextMenu`(边框、阴影、方向键/Enter/Esc)。几何 — 渲染与命中测试共用一个:`menu_rect` 按标签算宽(`menu_width` = 最长标签 + 4 格边距,夹在 `MENU_WIDTH=22` 与 `MENU_MAX_WIDTH=30` 之间,标签用 `truncate_chars` 截短),并把矩形贴到**屏幕**的右/下边缘(`x.min(screen.width - width)`,`y.min(screen.height - 高度)`)。此前渲染画宽 22 的菜单,命中测试却接受 20,而 `x.min(58)` 的 clamp 与渲染不一致:点菜单项的最后两列会把菜单关掉而什么都不选。到 2026-12-22,常量宽 22 还被证明太窄:`Reply to alice@example.org` 只有截碎才塞得下,人只能瞎猜收件人(`test_context_menu_click_covers_rendered_width`、`test_menu_rect_clamped_to_screen`) |
| 空输入时 `q` 退出(README) | ✅ 自 2026-12-09。此前分支是**死**的:guard `app.input.lines().is_empty()` 永远不成立 — `tui-textarea-2` 的 `TextArea` 里,空输入是**一条空行**而不是空列表(`TextArea::new` 自己补上它,且每个 `input()` 之后挂着 `debug_assert!(!self.lines.is_empty())`)。也就是说 `q` 打印了字母本身,退出只剩 `/quit` 或信号。检查被抽成 `is_quit_key`(在 `run_loop` 里没处下钳)并且看行的内容:带 `Alt`/`Shift` 的 `q` 不是退出(带 `Alt` 收到的恰恰是 `Char('q')`),而空白输入 — 再次算空:同一个 `send_to_target` 也把它当非输入。测试 `test_q_on_an_empty_input_zone_quits_the_client`、`test_q_over_a_whitespace_only_input_quits_too`、`test_q_is_a_quit_only_over_blank_input_and_without_modifiers` |
| 点落在菜单边框上的条目 | ✅ 自 2026-12-09 — 点击必须落在 `rect.inner(Margin::new(1,1))` 之内。此前条目索引按 `u16` 用 `row - y - 1` 计算:点在上边框会得到算术溢出(debug 构建 panic,release 得到垃圾条目) |
| Copy/Reply/Quote/Edit/Delete/Retract 条目 | ✅ **自 2026-12-22 — 按光标下的对象**,而不是任何点击都给五个无条件条目(上面的草图):`menu_subject` 按点击点判定底下是什么(`MenuSubject` — 消息流行、roster 联系人、分组标题、房间参与者、空白),`menu_items` 只返回对它适用的条目,而空列表根本不打开菜单。跟在一次拒绝之后的条目比没有更糟:它教人不相信任何条目。适用但没成的东西,其拒绝会打印进消息流(`ℹ …` / `⚠ …`)— 无声的「什么都没发生」不会马上被人察觉。Copy 一分为二:`Copy text` — 消息 body,不带时间标签、发送者标记和 markdown;`Copy raw` — 原样打印的那一行。剪贴板 — 不止一个 OSC 52:**自 2026-12-22** `copy_to_clipboard` 先调会话工具(Wayland 上 `wl-copy`,X11 下 `xsel` 然后 `xclip`,`pbcopy`、`termux-clipboard-set`;`xsel` 在前,因为 `xclip` 在调用它的进程一死就丢掉 CLIPBOARD 所有权,而 `xsel` 活得比客户端久 — 在活的 X 会话里验证过,`setsid` 救不了 `xclip`),文本从 stdin 交给它,等待限时 500 ms,任何一次失败后下一个候选获得机会;OSC 52(`crossterm::clipboard::CopyToClipboard`)退居为没有这些程序的会话的兜底。结果会说出来:`✓ … через xsel` — 剪贴板已更新;`⚠ … OSC 52` — 我们只是把 escape 交给了终端。原因很具体:在 kitty + tmux 且 `set-clipboard external` 的链条里 escape 到不了剪贴板(用加入会话的新窗口里的 `xclip` 探针验证过),而旧的 `let _ =` 让这种失败保持沉默。自 2026-12-20 起列表外加两个**条件**词典条目:`Suggest fixes` 和 `Add to dictionary`(见下面两行)。Edit/Delete/Retract 没有 — XEP-0424 retract 客户端里不存在 |
| roster 联系人、分组标题、房间参与者上方的菜单 | ✅ **自 2026-12-22**:左面板里的右键区分联系人(`Open chat` / `Copy name` / `Copy JID` / `Close tab` / `Remove from roster…`)、分组标题(只有 `Collapse group` / `Expand group` — 分组不是收件人),以及当前是房间时的 `Participants` 面板行(`Open chat` / `Mention @nick` / `Search in room` / `Copy nick`,并且只在服务器公开 JID 时才有 `Copy JID`)。行索引由 `roster_row_at` / `occupant_index_at` 给出,它们复刻绘制者的窗口(`offset.min(total-1) .. +height`)— 此前在已滚动的列表上点击会选到往上错几行的行。在此之前 roster 与参与者上方的右键根本不开菜单:联系人上的菜单作为一类根本不存在 |
| `Menu` / `F10` → 选中行上方的菜单 | ✅ **自 2026-12-22**:`open_context_menu_here` 按焦点取锚点 — `Roster` → roster 的选中行,`Occupants` → 选中的参与者,`Input` → 最靠近的**可见**消息(`last_message_row`;消息数可能少于面板行数 — 锚点必须退到最后一条消息,否则菜单会开在空白上)。此前这个键锚在聊天第一条可见消息上,并且完全不碰 roster:联系人上的菜单只有鼠标能叫出来。条目与右键点该对象时完全相同:两个入口共用同一个 `menu_subject` |
| 「Quote」把引用插成单独一行 | ✅ **自 2026-12-22**:`quote_into_input` 把光标放到输入末尾,草稿已非空时先补一个换行,然后写引用、再补一个换行 — 可以立刻在引用下面作答,光标停在空行上,敲出来的字不会粘到别人的文本上(`test_quoting_a_message_keeps_the_draft_and_breaks_the_line`)。此前引用会插进草稿中间 |
| 点 roster 里的 JID → 打开对话 | ✅ `roster_inner` 内的 `Down(Left)`(边框之内的内部区域)。行按 `row - roster_inner.top()` 取,并考虑 `roster_offset`;此前没算块边框,点标题下面一行会选到往上错一格的缓冲区。自 2026-12-09,点击还会**切换**对话 — `get_or_create_chat` + `activate_buffer`,与 `/target` 同一条路。此前「缓冲区聚焦」那行是空头支票:分支只重定向 `current_target` 并打印与 `/target` 相同的那句「→ Target set to X」— 收件人是新的,打开的对话是旧的。最糟的是回声:`send_to_target` 把 `<me>` 写进收件人的缓冲区,于是 Enter 会在发送后立刻把自己的消息藏起来 |
| 点日志行里的 JID/URL | ✅ 自 2026-12-09 点击列与**单元格宽度**比较(`words_in_cells` 经 `Span::width()`),而不是字节偏移。此前链接前任何西里尔(或其他多字节)词都会把字节索引向前顶 1/字节:点链接本身会扑空,而「命中」落在它的前缀上。测试 `test_find_url_in_line_multibyte_prefix`、`test_find_url_in_line_wide_chars`、`test_find_jid_in_line_multibyte_prefix` |
| 点聊天行 → 消息索引 | ✅ `message_at_point` 取与 `ui()` 绘制时同一个窗口 — 两边都调 `Buffer::visible_window`(`[end - chat_inner.height .. end)`,`end = len - scroll`)。此前窗口按「从 tab 栏起 200 行」重算,还偏移了一行边框 — 点击打开的不是那条消息,而在上边框处 `row - 1` 造成 u16 溢出 |
| 公共屏幕几何 | ✅ 自 2026-12-09 `screen_layout()`(`Screen` 结构:`tab`/`roster`/`roster_inner`/`chat`/`chat_inner`/`input`/`status`)算一次,`ui()` 与 `handle_mouse` 共用。聊天滚动上限取自 `chat_inner.height`,roster — 取自 `roster_inner.height`;此前取自 `main_height - 2`,与渲染差约 3 行,还取决于 tab 栏可见性。死字段 `App::last_click`(为双击申报,没有任何地方读)已删除 |
| 点 tab 栏的标签 → 缓冲区聚焦 | ✅ 第 0 行上的 `Down(Left)` → `tab_buffer_at`。自 2026-12-09 坐标按**被绘制的那个标签窗口**算(`tab_visible_range`),而不是按总从第 0 列开始的行:此前滚动过的 tab 栏会点到错的东西(而跑到右边缘之外的活动标签根本点不到) |
| 双击/三连击、Ctrl+Click、中键、横向滚轮 | ❌ **没有**:恰好处理三个 `MouseEventKind` — `Down`、`ScrollDown`、`ScrollUp`。`MouseMoved`、`Drag`、`DoubleClick`、`TripleClick` 完全不读 |
| Drag & drop(JID 进输入框、缓冲区/分组重排) | ❌ 没有 |
| 点输入框 → 放光标 | ❌ 没有 — 而且原因不是写在死分支 `Down(Left)` 下面的那个(「tui-textarea 不支持按点击定位」;分支已于 2026-12-09 删除)。控件放得了位置:`CursorMove::Jump`,`place_cursor_after` 就在用。缺的是反变换 — 「屏幕单元格 → 字符」:对外只给 `rendered_cursor_position`(字符 → 单元格),而从折行与横向滚动的测量里只得到 `measure` 的行数。按点击列瞎放光标就是放到人没看的地方;这条边界由 `test_a_left_click_in_the_input_zone_moves_the_caret_nowhere` 钉住 |
| 点日志里的 URL → 打开浏览器 | ✅ **自 2026-12-09 就能用**:左键点聊天里的链接立刻打开(`handle_chat_click`),外加上下文菜单条目 — 但那里仍然只认 `http://`/`https://`。自 2026-12-22 条目叫 **`Open <hostname>`**(`link_host`),且**只在链接上**出现,而不是任何行上:没有链接的文本上「Open in Browser」会无声拒绝,人搞不清到底开没开。程序取自 `ui.mouse.url_open_cmd`(解析在 `url_open_args`),为空 → `xdg-open`(Linux/其他)/ `open`(macOS);启动错误不被吞 — 活动聊天里出现 `⚠ Cannot open …`(`test_the_link_items_appear_only_over_the_link`) |
| 两次打开之间的菜单目标 | ✅ 自 2026-12-09 `show_context_menu` 在每个新位置下重算 `target`(此前第一次打开时找到的 URL 会一路跟到下一个开在空行上的菜单:「Open」条目指向上一条链接)。自 2026-12-22 会重置**全部**旧菜单状态 — `subject`、`items`、`line`、`spell_word`、`target` — 然后才写新的:开在联系人上的菜单无权保留消息流行留下的收件人或单词,反之亦然(`target` = 光标下的链接,否则为光标下的 JID) |
| 普通消息(非 JID/URL)上方的菜单条目 | ✅ **自 2026-12-09**:菜单记住被点的行 — `ContextMenu::line` 由 `show_context_menu` 填写,文本取自 `line_text`(剥掉 `[hh:mm] ` 标签)。此前四个条目都只读 `target` — 光标下的 JID 或链接,而在这两者都没有的文本上它是 `None`:「Quote」什么也不往输入框插,「Copy」什么也不复制。自 2026-12-22 body 与发送者住在菜单对象里(`MenuSubject::Message { sender, body }`),`Copy text`、`Quote`、`Mention`、`Search in room` 和 `Copy nick` 从那里读;而链接与地址 — 在按点击列做的行解析里(`line_hit`):「Copy link」/`Open <hostname>`/`Copy JID` 只在光标下确实有可复制的东西时出现,「没有链接」的拒绝只作为保险留下(`test_menu_quote_quotes_the_clicked_line`、`test_menu_open_url_without_a_link_refuses`) |
| 「Reply」把被点行的作者设为收件人 | ✅ **自 2026-12-22**:收件人取自那一行,而不是「光标底下的东西」— 在房间里那是写这行的人的 `room/nick`(XEP-0045 §7.5;自己的那行 → 房间,而不是「回复自己」),1-1 里优先用被点击的 JID,其次是该行的发送者,再次是缓冲区的对话对象。条目标签在选择前就念出收件人 — `Reply to @bob`、`Reply to the room`、`Reply to alice@example.org`(`reply_label`);无处可回复的地方,菜单根本不显示「Reply」条目。旧代码把任何 `target` 写进 `current_target`:点链接会把收件人变成 `https://example.org/…`,下一条消息就倒在 JID 解析上。现在只剩畸形地址会被拒 — `ℹ {target} is not a JID — recipient unchanged`。两处暗礁:行前缀里的地址打在尖括号里,`find_jid_in_line` 会剥掉 `<…>` 和相邻标点,否则收件人就成了非法的 `<friend@host>`;以及**不带 `@` 的 nick 不算地址** — `xmpp_parsers` 把 `alice` 读成域名,`is_addressable("alice")` 为真,stanza 就会发往名叫 `alice` 的域名(`test_the_menu_replies_to_the_room_sender`、`test_the_menu_over_our_own_room_line_offers_no_reply_to_ourselves`、`test_menu_reply_does_not_make_a_url_the_recipient`、`test_menu_reply_targets_the_jid_under_the_cursor`、`test_find_jid_in_line_strips_the_angle_brackets`) |
| 光标下的词 → 加入词典 | ✅ **自 2026-12-20**:条目 `Add to dictionary` 只在词典不认识的那个词上出现,而 `execute_menu_action` 调 `SpellChecker::add_word` — 此前它在界面里被调用过整整 0 次,拼写规则只能手改 `dictionary.aff`。单词用 `misspelled_word_in_line` 在 `words_in_cells` 上找 — **显示列**而不是 `check_line` 的字节偏移:在一行汉字或西里尔文字上,按字节算术会点到别人的词。引框标点会被剥掉(`<>,.:;!?()[]{}"'`),否则点「helo,」会往词典里加「helo,」而单词仍带下划线;一个字母都没有的词(`[hh:mm]` 标签、光秃的数字)不提供服务 — 词典把它叫错误,而给不出建议。没有词典时(`ui.spelling.enabled = false`、词典没找到)条目根本不出现 — 客户端没权利许诺自己不会的事。拒绝出声:光标下没有词时(「ℹ No misspelled word under the cursor — dictionary untouched」),写盘失败 — `⚠ …`,成功 — `→ Added "helo" to the dictionary`。测试:`test_the_context_menu_offers_an_unknown_word_to_the_dictionary`、`test_the_context_menu_keeps_quiet_about_a_word_the_dictionary_knows`、`test_the_dictionary_offers_the_word_without_its_punctuation`、`test_the_dictionary_word_is_located_by_display_columns`、`test_the_dictionary_item_needs_a_dictionary`、`test_the_dictionary_item_follows_the_cursor_not_the_line`、`test_the_dictionary_refuses_when_no_word_was_captured` |
| 光标下的词 → 修正建议 | ✅ **自 2026-12-20**:条目 `Suggest fixes` — 同一个光标、同一个词,但它**只在词典确实知道点什么时**出现:不认识的词常常躺在离任何候选都够不着的编辑距离上,无条件的条目会许诺一个并不存在的列表(`show_context_menu` 里的 `fixes.is_empty()`)。选中条目时调 `SpellChecker::suggestions` — 此前词典最贵的一着(按编辑距离搜索,而不是查存在性)在界面里**一次都没**被调过,尽管它从诞生起就公开且带测试。候选在选择一刻重算,而不是从菜单打开时记着:把它们揣在 `ContextMenu` 里等于在菜单挂着的整段时间里揣双份状态;记住的只有单词(`spell_word`)— 按列重新提取不行,两次点击之间日志可能已经挪动。回答是日志里的一行:`→ "helo" could be: hello`;如果词典改了主意(词已被加上、词典被关掉)— `ℹ "q7zx" — the dictionary has no corrections to offer`,而没有词 — `ℹ No misspelled word under the cursor — nothing to correct`。客户端**不**自己替换拼写:修改已发送的消息是 XEP-0334/XEP-0424,客户端里没有,所以条目只报候选,决定归人。词典条目(`Add to dictionary`)不会从菜单里消失 — 服务不同:一个把写法收为规范,另一个给出选择。测试:`test_the_context_menu_offers_corrections_for_an_unknown_word`、`test_corrections_and_the_dictionary_offer_coexist`、`test_the_context_menu_keeps_quiet_about_corrections_it_does_not_have`、`test_the_context_menu_offers_no_corrections_for_a_known_word`、`test_the_corrections_item_follows_the_cursor_not_the_line`、`test_the_corrections_refuse_when_no_word_was_captured`、`test_the_corrections_say_so_when_the_dictionary_changed_its_mind`(最后一个盯的是 `ℹ` 而不是 `→`) |
| Shift+Wheel — 横向滚动 | ❌ 没有 |
| `enable` / `drag_drop_roster` / `url_open_cmd`(此处)vs `right_click` / `drag_roster` / `url_cmd`(上面 §4) | 真实名字:`mouse.enabled`、`mouse.scroll_lines`、`mouse.right_click_menu`、`mouse.url_open_cmd`。`drag_drop_roster`/`drag_roster` — 从未存在过;同一文档里两套名字 — 两套都不对 |
| 仅当 `mouse.enabled = true` 才开鼠标捕获 | ✅ 自 2026-12-09:`run_tui` 把 `ui.mouse.enabled` 搬进 `TerminalCapabilities::mouse_capture`,`enable_all`/`disable_all` 只带着它才发 `?1000h…?1006h`(`test_mouse_capture_follows_the_config`)。此前捕获无条件开启:`mouse.enabled = false` 时终端丢了滚轮滚动和文本选择,而 `handle_mouse` 忽略每一个事件 |
| 目录路径 — `$XDG_*`,回退 `~/.…` | ✅ 自 2026-12-09:所有路径由 `xdg_dir` 构造(`src/lib.rs`)。空变量 = 缺失(XDG Base Directory),而当 `$HOME` 也没了时路径根本不构造:启动体面地拒绝,控制 socket 不起来,词典活在内存里。此前 `env::var(..).is_ok()` 把 `XDG_CONFIG_HOME=` 当已设,`PathBuf::from("")` 给出相对路径 — 于是 `history.db`、`secrets.enc`、`openpgp/`、socket、`dictionary.aff` 和日志都建在启动目录里(历史和密钥在从别的目录启动时「消失」,OX 密钥重新生成)。例外是 `omemo_dir`:自 2026-12-22 它已不存在,OMEMO 路径由同一个 `paths` 构造,没有底座时同样拒绝 |
| 所有账号共用一个 `xmpp-tui/` 目录 | ❌→✅ 自 2026-12-22:历史库、OpenPGP/OMEMO 密钥与控制 socket 按账号名分散到子目录(`paths::account_dir_name`)— 用不同账号的两个客户端不再读别人的历史、不再抢 socket、不再用同一份档案签名。日志、`secrets.enc` 和词典仍是共享的。没有迁移:旧的 `history.db` 原封躺着、不再被打开,日志里落一条带两个路径的 `WARN`(`design/OPTIONS.md` 的 §1.2) |
### 7.7 拼写检查器

**库:**`zspell`(pure Rust,Hunspell 兼容词典 .aff/.dic)。

**何时检查:**输入文本时实时检查(约 300 ms 停顿后,防抖)。不检查:命令(以
`/` 开头)、JID、URL、专有名词。

**可视化:**在 `tui-textarea` 里给错误单词红色下划线(通过带
`Style::fg(Color::Red).add_modifier(Modifier::UNDERLINED)` 的 `Spans`)。修正列表
经上下文菜单(右键点在下划线单词上)或单词上的 `Ctrl-S`。

**词典:**
- 系统词典(`/usr/share/hunspell/*`、`/usr/share/myspell/*`)
- 用户词典 `~/.local/share/xmpp-tui/dictionary.{aff,dic}`(个人添加与排除)
- 支持用 `SPELLLANG` 环境变量强制指定语言

**配置:**
```toml
[ui.spelling]
enabled = true
lang = "en_US"               # или "ru_RU", "de_DE"…
custom_dict = true           # вести пользовательский словарь
check_commands = false       # не проверять /команды
```

> **现实(2026-12-09)。**高亮是能用的,其余 — 一半是设计,一半是愿望。
>
> | 设计 | 代码 |
> |---|---|
> | 约 300 ms 停顿 | 没有:`App::update_spell_highlights` 从事件循环的每一圈被调用(`src/tui.rs` 的 `run_loop`),没有去抖;自 2026-12-09 起,词典的重算只在输入行或主题变化时发生(`App::spell_highlights_for`),多余的一圈循环不再碰词典 |
> | 红色下划线 | ✅ `check_line` → 输入文本里的 `custom_highlight`,用 `theme.error_style()`(没有任何 `Spans`);此前它被 `TextArea` 的默认样式盖掉 — 见下面的块 |
> | 不检查 `/命令` | ✅ 由 `ui.spelling.check_commands` 管理 |
> | 右键点单词出修正列表 | ✅ **自 2026-12-20**:在词典不认识的那个词上右键给出两个条目 — `Suggest fixes`(`SpellChecker::suggestions`,仅在候选非空时)和 `Add to dictionary`(`SpellChecker::add_word`)。`suggestions` 在选中条目那一刻被调用,而不是在悬停或输入高亮时 — 那是词典昂贵的一着。客户端替换拼写仍然**不是**自动的:把候选塞进已发送的消息需要 XEP-0334/XEP-0424,而客户端里没有,所以条目只报候选,修改由人来敲 |
> | `Ctrl-S` | ❌ 未绑定:修正来自上下文菜单,没有单独的键。`SpellChecker::suggestions`(`zspell` 的 `unstable-suggestions` feature)只在显式请求时被调用 — 由菜单条目,而不是对每个单词:在有输入高亮的那一行上,以「到每个单词的编辑距离」为代价去调它是不能做的 |
> | 系统词典 | ✅ `/usr/share/hunspell`、`/usr/share/myspell`、`/usr/share/myspell/dicts` + `HUNSPELL_DICTIONARIES` 里的路径(Nix) |
> | `SPELLLANG` | ❌ `src/` 里没有这个变量(0 处)。语言只取自 `ui.spelling.lang` |
> | 用户词典 | 不是 `.aff`/`.dic` 一对,而是单个文件 `$XDG_DATA_HOME/xmpp-tui/dictionary.aff`,格式「一行一个单词」,`#` 是注释。自 2026-12-09 起它的命运取决于 `ui.spelling.custom_dict`:`true` → 这个文件(`CustomDict::Default`),`false` → `CustomDict::Off`,也就是既不读也不写;`CustomDict::Path` — 显式路径,测试需要它 |
> | 「个人添加」 | ✅ **自 2026-12-20**:在词典不认识的词上的上下文菜单条目 `Add to dictionary` 调 `SpellChecker::add_word`(此前 — 来自界面的调用为 0 次,写法只靠手改 `dictionary.aff`)。`ui.spelling.custom_dict = false` 时单词活到进程结束 — 正如该 flag 所承诺的;现在往盘上写的既有菜单条目也有测试。添加单词的命令(`/word add` 之类)仍然没有 |
> | 没有词典 | `tracing::warn!` 并且检查静默关闭(`SpellChecker::disabled()`),启动不崩 |
>
> 另外:`ui.spelling.lang` 在启动前不核对词典是否存在 — 语言码里的笔误
> (`"en-Us"`、`"ru"`)得到的正是与词典包缺失一模一样的「静默关闭」。
>
> **现实(2026-12-09,`src/spell.rs`、`src/tui.rs`)。**拼写高亮一口气骑在三份
> 冗余工作上 — 而三者都压在每个按键的通路上。
>
> 1. **词典在循环的每一圈被遍历。**`update_spell_highlights` 是 `run_loop` 里
>    `loop` 的第一条语句,也就是说每个 XMPP 事件、每个计时 tick、每个信号都会
>    触发它,而它的回答恰恰只取决于两样东西:输入框的文本与主题。现在
>    `(输入行的文本, `error_style`)这一对在 `spell_highlights_for` 里被记住,
>    相符时不重算(`test_spell_highlights_are_not_recomputed_for_unchanged_text`)。
>    键里放的是样式而不是「主题编号」:`/theme` 会改高亮颜色,只按文本失效会让
>    旧颜色一直挂到下一次按键(`test_spell_highlights_follow_the_theme_too`)。
> 2. **拼写候选被挑出来又扔掉。**`check` 对每个不认识的词都调
>    `entry(word).suggest()` — 词典最贵的一着 — 而结果的唯一读者只在看「这是不是
>    错误」,列表落进垃圾堆。`SpellCheckResult::Misspelled` 成了最小单位,建议被
>    抽出到 `SpellChecker::suggestions`,由准备展示它们的人去请求
>    (`test_suggestions_are_opt_in`)。
> 3. **错误下划线根本看不见。**`TextArea::default()` 会带上带
>    `Modifier::UNDERLINED` 的 `cursor_line_style`,而客户端从来没调用过
>    `set_cursor_line_style`:整个输入行被下划线浇满,`error_style` 在其背景下
>    (三个主题里它也是下划线)丢进了背景。`App::new` 里光标行样式被显式清零
>    (`test_spell_underlines_only_the_typo`)。
>
> 检验这件事只能用渲染(`TestBackend` + 给 `&TextArea` 的 `Widget`):前两处修改
> 对外不可见,看得见的只有单元格上色。测试不数字典调用次数 — 它们用手擦掉高亮
> (`clear_custom_highlight`),然后等待文本未变时缓存不再把它放回来。

> **现实(2026-12-09,`src/spell.rs`)。**「不检查:命令…,JID、URL」这一行恰恰
> 在它唯一有手的部位失灵 — 在输入高亮里。`check` 靠 `@` 跳过 JID、靠 `://` 跳过
> 链接,但 `check_line` 按逐字符的分隔符列表切行,而 `@` 和 `:` 与逗号站成一排:
> 到 `check` 手里时已经是 `user` / `example` / `org`,保护从未生效。
> `https://example.org/xmpp-tui/notes` 碎成 `https`、`//example`(它被命令特征偶然
> 救下一命 — 以 `/` 开头)和 `org/xmpp-tui/notes`;最后这个「错误单词」被
> `update_spell_highlights` 在用户打对了的链接正中标成红色。现在 `check_line` 先把
> 行按空格切成块 — 地址内部唯一不会出现的分隔符 — 含 `@` 或 `://` 的块整体作为
> `Skipped` 交出,判据抽进 `is_address_like` 并由 `check` 与 `check_line` 共用。
> `@` 从分隔符列表里删掉了:那之后它只在自己的测试里可达,而留在原地等于邀请这里
> 恰好发生了的那类错误(`test_check_line_keeps_a_jid_whole`、
> `test_check_line_keeps_a_url_whole`、
> `test_check_line_still_splits_ordinary_words_around_an_address`)。
>
> 仍在船外:没有 scheme 的链接(`example.com/path`)不算地址 — 既没有 `@` 也没有
> `://` — 照旧按点切。区分域名与缩写只能靠启发式,而错误的启发式会静默停止检查
> 普通单词。尾部标点(`user@host.`)跟着地址走:`check_line` 唯一的消费者是高亮,
> 而剪掉尾巴等于重新去切地址。

### 7.8 Terminal Integration

现代终端(Kitty、WezTerm、Alacritty、Foot、iTerm2、Windows Terminal、Ghostty)
支持远超基础 VT100/XTerm 的扩展协议。crossterm 把其中大多数透传上来。任务是把它
们打开,并在弱终端上正确降级。

**原则:**opt-in 的渐进增强。TUI 启动时通过 DA(Device Attributes)和 XTDA
(extensions)询问终端能力;只开终端确认过的东西。不靠 `$TERM` 猜。

#### 7.8.1 Kitty Keyboard Protocol

解决一个根本问题:应用无法把 Esc 的单次按下与 escape 序列的开头区分开。
crossterm 提供 `PushKeyboardEnhancementFlags`(自 0.25.0 起):

```rust
use crossterm::event::{
    KeyboardEnhancementFlags,
    PushKeyboardEnhancementFlags,
    PopKeyboardEnhancementFlags,
};

// При входе в alternate screen:
execute!(stdout, PushKeyboardEnhancementFlags(
    KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
    | KeyboardEnhancementFlags::REPORT_ALL_KEYS_AS_ESCAPE_CODES
))?;

// При выходе из alternate screen:
execute!(stdout, PopKeyboardEnhancementFlags)?;
```

**能给什么:**
- Escape 与带修饰键 — 无歧义的 CSI-u 序列
- 所有键(不只文本键)的 repeat/release 事件
- SUPER、HYPER、META 修饰键
- 媒体键
- 区分 Left/Right 的 Shift、Control、Alt

**支持:**kitty、alacritty、foot、ghostty、iTerm2、WezTerm、Windows Terminal、
Rio、Warp、xterm.js。crossterm 用 `supports_keyboard_enhancement()` 检查可用性。

**回退:**协议不可用时 — 用带 Esc 超时的传统解析(legacy 模式)。
#### 7.8.2 Synchronized Updates(DEC-SU/DEC-RST 2026)

消除高频重绘时的撕裂:终端在 `BeginSynchronizedUpdate` 与
`EndSynchronizedUpdate` 之间不刷新屏幕。

```rust
use crossterm::terminal::{BeginSynchronizedUpdate, EndSynchronizedUpdate};

// Оборачиваем каждый render frame:
execute!(stdout, BeginSynchronizedUpdate)?;
terminal.draw(|f| ui(f, app))?;
execute!(stdout, EndSynchronizedUpdate)?;
```

crossterm 还提供 `SynchronizedUpdate::sync_update()` trait,原子地完成同样的事。

**支持:**kitty、WezTerm、iTerm2、foot、Windows Terminal 1.22+、Alacritty
(自 0.13)。tmux 3.4+ 透传。

**回退:**终端不支持时 — 序列被忽略,渲染在无同步下进行(如同现在)。

#### 7.8.3 Bracketed Paste

没有 bracketed paste 时,多行文本的粘贴被解释成一串 Enter 按压 — 每一行都成了
单独的命令。开启该模式后,终端把粘贴包成 `\e[200~...\e[201~`。

```rust
use crossterm::event::{EnableBracketedPaste, DisableBracketedPaste};

execute!(stdout, EnableBracketedPaste)?;
// ... main loop ...
execute!(stdout, DisableBracketedPaste)?;
```

crossterm 把这变成 `Event::Paste(String)` — 应用自己决定是把文本插进输入框还是
解释为命令。

**回退:**不支持的终端忽略该模式;粘贴逐字符进行(多行性丢失)。

#### 7.8.4 Focus Events

`Event::FocusGained` / `Event::FocusLost` — 用处:
- 终端失去焦点时暂停日志滚动
- 焦点回来之后重发 presence(XEP-0198 resume)
- 用户活跃时关掉通知

```rust
crossterm::event::EnableFocusChange;
crossterm::event::DisableFocusChange;
```

#### 7.8.5 Pixel Dimensions

`crossterm::terminal::window_size()` 返回以像素计的窗口尺寸(crossterm 0.27 起
可用)。用于:
- 计算与 DPI 无关的边距
- 判断终端是否支持 smooth scrolling
- 选择 emoji 尺寸(图形式 vs 文本式)

#### 7.8.6 颜色降级阶梯

```rust
fn resolve_color_capability() -> ColorCapability {
    // 1. NO_COLOR env var (no-color.org)
    // 2. COLORTERM=truecolor → 24-bit
    // 3. TERM содержит "256" или "direct" → 256-color
    // 4. TERM содержит "color" → 16-color / ANSI
    // 5. Иначе → 8-color / NO_COLOR fallback
}
```

ratatui `Style` 里的每个颜色都解析到最近的可用值。调色板 — 出自
`docs/design/THEMES.zh-CN.md`(稍后会创建)。

#### 7.8.7 OSC Sequences

| OSC | 用途 | 库 |
|-----|-----------|------------|
| **OSC 8** | 超链接(终端里可点的 URL) | crossterm 没有直接 API;手写 `\e]8;uri\e\\` 或经 ratatui `Hyperlink`(v0.30+) |
| **OSC 52** | 剪贴板(`clipboard` feature) | crossterm 的 `osc52` feature — `SetClipboard` |
| **OSC 777** | 通知(notify-osd) | 自写 `\e]777;notify;title;text\e\\`,参数经过过滤(`osc_arg`) |

**OSC 8 超链接** — 对聊天是关键:链接、JID、XMPP-URI 不借外部工具就可点击。

**OSC 52** — 当会话里没有剪贴板工具(纯 ssh、裸终端)时复制的兜底。它不保证任何
事:需要终端的 `set-clipboard`,而在此之上还要 tmux 的同一个 `set-clipboard` —
在 kitty + tmux 3.8 且 `set-clipboard external` 的链条里,文本没到剪贴板。主路是
会话工具(`wl-copy`/`xsel`/`xclip`/`pbcopy`/`termux-clipboard-set`),见上面讲菜单
条目那行。同一试法的第二次测量:`xclip` 只在父进程活着期间持有 CLIPBOARD,我们一
退出就丢了所有权,因此在列表里排在 `xsel` 之后。

**OSC 777** — 终端失焦时新消息的桌面通知(`notify-rust` 的替代)。

#### 7.8.8 复用器(tmux、screen)

tmux 3.4+ 与 screen 5.0+ 透传大多数现代 escape 序列,包括:
- SGR mouse mode(经 crossterm 开启)
- Synchronized updates(DEC-2026)
- Bracketed paste
- Kitty keyboard protocol(tmux 3.5+ 且 `set -g allow-kitty-keyboard-protocol on`)
- OSC 8 hyperlinks(tmux 3.3+)
- OSC 52 clipboard(tmux 3.3+ 且 `set -g set-clipboard on`)

**复用器检测:**`$TERM` 含 `screen` 或 `tmux`,外加对 tmux 检查 `$TMUX`。发现时:
- Mouse mode:`DECSET 1006`(SGR)始终可用
- Alternate screen:照常开关
- Pixel dimensions:不可用 — 用字符尺寸(`terminal::size`)
- TrueColor:按 `$COLORTERM` 判定(tmux 2.2+)

**限制:**tmux 不转 focus events,不支持像素 `window_size()`,还可能「吃掉」某些
CSI 序列。

#### 7.8.9 Capability Detection Flow
```
TUI startup
  │
  ├─ Enable raw mode + alternate screen
  ├─ DA1 → CSI c        (запрос Device Attributes)
  ├─ DA2 → CSI > c      (запрос Secondary DA)
  ├─ XTDA → CSI = c     (запрос расширенных атрибутов)
  │
  ├─ Kitty keyboard: probe через supports_keyboard_enhancement()
  ├─ TrueColor: $COLORTERM == truecolor || DA2 содержит "RGB"
  ├─ Synchronized update: probe через пробу ESC [ ? 2026 h
  ├─ Pixel size: window_size() — если не ошибка
  │
  ├─ PushKeyboardEnhancementFlags (если kitty доступен)
  ├─ EnableBracketedPaste
  ├─ EnableFocusChange
  ├─ EnableMouseCapture (SGR 1006)
  │
  └─ Результаты сохраняются в Capabilities для деградации
```

所有 probe 请求都在启动时做一次。结果缓存在 `TerminalCapabilities` 结构里,供渲染
循环与事件处理器使用。

#### 7.8.10 Capabilities Structure

```rust
#[derive(Debug, Clone)]
pub struct TerminalCapabilities {
    /// Протоколы ввода
    pub kitty_keyboard: bool,
    pub bracketed_paste: bool,
    pub focus_events: bool,
    /// Графика
    pub true_color: bool,
    pub color_depth: ColorDepth,  // TrueColor |256 | 16 | 8
    pub pixel_dimensions: Option<(u16, u16)>,
    /// Синхронизация
    pub synchronized_updates: bool,
    /// Мультиплексор
    pub multiplexer: Option<Multiplexer>,  // Tmux, Screen, None
}
```

用于:
- 选颜色(truecolor 回退链)
- 开/关 kitty keyboard protocol
- 选滚动策略(pixel 行 vs 字符行)
- 决定要不要发 OSC 777 通知

> **现实(2026-12-09,`src/terminal.rs`)。**结构活着,但不是所有字段都走到了
> 屏幕:`color_depth`、`multiplexer` 与 `pixel_dimensions` 被检测出来且**没有任何人
> 读** — 没有调色板降级,主题永远交 RGB,「pixel 行 vs 字符行」没有实现。Kitty 标志
> 按 `supports_keyboard_enhancement()` 开启,bracketed paste 和 focus events — 总是。
>
> 两处与计划的分歧于 2026-12-09 关闭:
>
> - **Synchronized update 不再用写入来探测。**计划里的「probe через пробу
>   `ESC [ ? 2026 h`」永远返回成功(往终端写永远不失败),并在屏幕上留下没有配对
>   `l` 的 `?2026h`:检测与首帧之间的 panic 会把终端留在同步更新模式里,客户端退出
>   后它就一声不响。现在该模式按 `TERM_PROGRAM` 白名单开启
>   (`detect_synchronized_updates`),而 `disable_all` 永远把它摘掉 — 哪怕画面断在
>   一半(`test_synchronized_updates_are_opt_in_and_always_closed`)。
> - **鼠标捕获跟随 `ui.mouse.enabled`。**计划里它写作「EnableMouseCapture
>   (SGR 1006)」没有条件,而代码无条件开启它:`mouse.enabled = false` 时终端被夺走
>   滚轮和文本选择,而 `handle_mouse` 忽略每个事件。标志从 `run_tui` 到达
>   `TerminalCapabilities::mouse_capture`,而 `enable_all` / `disable_all` 写进传入的
>   接收者(实战是 `io::stdout()`,测试里是缓冲区)— 否则「到底开了什么」这个决定
>   就无从检验(`test_mouse_capture_follows_the_config`)。

#### 7.8.11 最终矩阵

| 终端 | Kitty kbd | Sync update | Brack paste | TrueColor | Focus | Pixel size | OSC 8 |
|----------|-----------|-------------|-------------|-----------|-------|------------|-------|
| **Kitty** | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| **Alacritty** | ✅ | ✅ (≥0.13) | ✅ | ✅ | ✅ | ✅ | ✅ |
| **WezTerm** | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| **Foot** | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| **iTerm2** | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| **Ghostty** | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| **Win Terminal** | ✅ | ✅ (≥1.22) | ✅ | ✅ | ✅ | ✅ | ✅ |
| **GNOME Terminal** | ❌ | ❌ | ✅ | ❌ (vte) | ✅ | ❌ | ✅ |
| **Konsole** | ❌ | ❌ | ✅ | ✅ | ❌ | ❌ | ✅ |
| **tmux 3.5+** | ✅ (cfg) | ✅ | ✅ | ✅ | ❌ | ❌ | ✅ |
| **screen** | ❌ | ❌ | ❌ | ❌ | ❌ | ❌ | ❌ |

> **现实(2026-12-09)。**§7.8 所有小节里没实现的恰恰是三件事:DA 探测、OSC 8 和
> 能力的「进阶」使用。
>
> | 小节 | 代码 |
> |---|---|
> | 7.8.1 Kitty keyboard | ✅ `src/terminal.rs` 经 `supports_keyboard_enhancement()` 探过,标志与草图一字不差(`DISAMBIGUATE_ESCAPE_CODES \| REPORT_ALL_KEYS_AS_ESCAPE_CODES`),push/pop 在 `enable_all`/`disable_all`(`src/terminal.rs`) |
> | 7.8.2 Synchronized updates | ✅ `render_with_sync` 包住**每一**帧(循环里的调用 — `src/tui.rs`,helper 本身 — 在 `src/terminal.rs`);手工 `Begin`/`End`,trait `SynchronizedUpdate::sync_update()` 未用 |
> | 7.8.3 Bracketed paste | ✅ 已开启,`Event::Paste` → `input.insert_str` 一次插入(`src/tui.rs`),多行粘贴不会炸成命令 |
> | 7.8.4 Focus events | ✅ 已开启。FocusLost → chatState `paused`;`app.focused` 给 OSC 777 上闸门(`App::handle_xmpp_event`,两处 — `DM` 和 `RoomMessage`);自 2026-12-21 关于 toast 的决定抽到 `src/app/notify.rs`(`App::personal_notification` 与 `App::room_notification`),那里除焦点还读 `/notify` 开关与 `notifications.muc` 模式 — 见下面 OSC 777 那行。FocusGained 时的 presence 重发**没有** — 那里至今躺着注释「Возможно переотправить presence」(`run_loop` 里的 `Event::FocusGained` 分支)。日志轮转在客户端根本不存在(日志只追加、从不翻滚 — 见 §7.5) |
> | 聊天状态(XEP-0085) | ✅ `composing` — 在 `on_typed`,`paused` — 按定时器(`check_composing_timer`,2 秒)和 FocusLost。三条路都看 `current_target` — 与 `send_chat` 将把 stanza body 发往的同一个地址。自 2026-12-09:此前 `composing` 从 `active_jid()` 取地址,于是 `/msg` 之后(或点 JID 之后 — 它同样只改 `current_target`)「正在输入」发给了打开缓冲区的对话对象,而 `paused` 发给真正的收件人;前者的「正在输入…」指示灯永远挂着,后者干脆从未出现过。修完后 `active_jid()` helper 无处再用,已删除。测试 `test_composing_follows_current_target`。接收 — 自 2026-12-09:网络来的 `composing` 不再是缓冲区里的一行。记号由 `App::set_typing` 按对话对象的地址持有 — 1-1 里是裸 JID,房间里是 nick `room@conf/nick`(记号属于对话,不属于发来它的设备),`App::is_typing` 读取,而画出来的是打开聊天的标题上的 `✎`(`chat_title`)— 人眼睛正看着的地方。此前接收把 `✎ … is typing...` 写进 Status 缓冲区,那里没有任何人等着看指示灯:对方恰恰是在已打开的那个聊天里打字。任何其他状态(`paused`、`active`、`inactive`、`gone`)都能熄灭它,过期也熄(`TYPING_TIMEOUT`)— 对方的进程被杀时 `paused` 可能永远不来,而从前 `active`/`inactive`/`gone` 干脆径直穿过,「正在输入…」永远留在回滚区里。测试 `test_incoming_composing_lights_the_sender_chat`、`test_any_other_chat_state_extinguishes_the_indicator`、`test_typing_indicator_expires`、`test_chat_title_marks_a_typing_contact`、`test_typing_mark_reaches_the_frame` — 最后一个画出一帧并在其中看到 `✎`,因为前四个把 `chat_title` 与 `ui` 分开验。发送 — 自 2026-12-10:stanza 在 1-1 带 `type='chat'` 出发、在房间带 `type='groupchat'`,正如 XEP-0085 §5.4 第 3 条所要求。这个属性此前根本没有 — 也就是 `type='normal'`,而 §5.4 第 2 条不建议以任何其他类型走这个协议。对房间这是要命的:XEP-0045 §17.2 允许服务「ignore messages that are improperly typed, or reject them with a bad-request error」,也就是说来自房间的 `composing` 和 `paused` 要么飞进虚空、要么变成冲我自己来的错误。类型由 `chat_state_message` 落,而关于会话类型的决定以 `groupchat` 标志从 `conversation_is_a_room` 到达 — 与 `SendMessage` 同一条路。测试 `test_a_one_to_one_chat_state_leaves_as_a_chat_stanza`、`test_a_room_chat_state_leaves_as_a_groupchat_stanza`、`test_a_room_chat_state_is_queued_as_groupchat`、`test_a_personal_chat_state_is_queued_without_the_room_flag`。房间里的接收 — 自 2026-12-10:记号的键按会话类型由同一个 `conversation_is_a_room` 选,与出发 stanza 的 `type` 同源。此前地址不分会话类型一律裁成裸 JID:1-1 里 resource 是别人的设备,裁得对;而房间里 resource 里坐着参与者的 nick,于是全体成员挤成一张脸。后果有二:一个参与者的 `paused` 会熄灭另一个挣来的指示灯,且 XEP-0085 §5.5 第 3 条被违反 — 客户本就应忽略从另一个房间参与者来的 `<gone/>`,而它居然还顺手熄灭别人的打字记号(房间里 `gone` 意为「离开了房间」,不是「关掉了与我的聊天」,这样的 stanza 数量恰好等于离开次数)。现在 1-1 里记号照旧抓着联系人的裸 JID — 设备不是人 — 房间里则抓着 nick `room@conf/nick`;`App::is_typing` 经 `same_conversation`(`canonical_bare_jid` 上的裸 JID 比较)把它与打开的缓冲区对上,因此只要任何参与者的打字还新鲜房间就亮着,并随最后一条新鲜记号一起熄灭,而不是随第一个外来 `paused`。测试 `test_one_occupant_paused_keeps_another_typing`、`test_a_room_occupant_gone_is_ignored`、`test_a_personal_gone_still_extinguishes_the_indicator`(房间规则无权渗进 1-1)、`test_room_typing_mark_reaches_the_frame` |
> | 7.8.5 Pixel dimensions | 一半:`window_size()` 会被调(`src/terminal.rs`),但 `caps.pixel_dimensions` **除 `terminal.rs` 外没有任何模块读** |
> | 7.8.6 颜色阶梯 | ✅ `resolve_color_depth`(`src/terminal.rs`):`NO_COLOR` → `COLORTERM` → `TERM`。函数名不是 `resolve_color_capability`,类型是 `ColorDepth`。**`caps.color_depth`/`true_color` 哪里都没落地**:颜色是 ratatui/termion 层自己解析的,不是客户端。阶梯有测试(`src/terminal.rs` 的 `test_env_var_dependent`)且什么也不影响 |
> | 7.8.7 OSC 8 | ❌ `src/` 里 0 处 — 没有可点的链接;URL 只是被高亮(`chat_url_modifier`),按左键或经菜单条目 `Open <hostname>` 打开 |
> | 7.8.7 OSC 52 | ✅ `copy_via_osc52`(`src/ui/mod.rs`,`Cargo.toml` 里的 `osc52` feature)— 且只作兜底:先会话工具,见上文菜单条目。API 的名字不是 `SetClipboard` 而是 `crossterm::clipboard::CopyToClipboard` |
> | 7.8.7 OSC 777 | ✅ `notify_osc777` + `osc777_sequence`(`src/terminal.rs`)。参数经 `osc_arg` 过滤:控制字符 → 空格,长度 ≤80/≤400 字符。2026-12-09 之前 `title` 和 `body` 原样插入 — 而那是网络来的 nick 和文本,别人消息里的 `BEL`/`ESC \` 会提前合上 OSC,之后终端把剩下的部分当成自己的命令读(改窗口标题、经 OSC 52 写剪贴板、擦屏)。测试 `test_osc777_cannot_be_hijacked_by_remote_text`、`test_osc777_bounds_the_write`。自 2026-12-21,「要不要 toast」与「怎么打印」分家,住在 `src/app/notify.rs`(`App::personal_notification`、`App::room_notification`):此前 `[ui.notifications]` 的键没人读 — 沉默的只有焦点条件,而房间对每句话都 toast(推送时刻)。现在 `notifications.enabled`(也就是随时可切的 `/notify`)同时静音私聊与房间,而默认的 `notifications.muc = "mentions"` 只在被称呼时留 toast:nick 作为完整单词(大小写无关,下划线算 nick 的一部分)或约定俗成的 `@all`/`@here`。我们在房间里站着的 nick 只有 worker 知道 — 自 2026-12-21 它经由 `XmppEvent::RoomNick` 发布这个 nick,时点不是进房 stanza 发出(手动、按书签或按 PEP 通知),而是服务带 code 110 的 self-presence(XEP-0045 §7.2.2,`own_nick_event`),于是无声改 nick(`110` + `210`)和 `/nick` 会把名字与被称呼 toast 一起改掉;退出时以空值撤下;没有记录的房间照旧 toast,以免沉默吞掉一次称呼。测试 `test_a_room_tosts_only_on_an_address`、`test_the_switch_silences_both_chats_and_rooms`、`test_the_room_nick_arrives_and_leaves_as_an_event` |
> | 7.8.8 复用器 | ✅ `detect_multiplexer`(`src/terminal.rs`):`$TMUX`、`$TERM ~ screen`。字段 `caps.multiplexer` **不被读** — tmux 下没有任何专门的降级 |
> | 7.8.9 DA1/DA2/XTDA | ❌ 代码里没有一个 `CSI c` / `CSI > c` / `CSI = c` 请求。全部能力判定 = env 变量 + 两次 crossterm 调用 |
>
> 单独说、且说到点子上:「**绝无**经 `$TERM` 的猜测式判定」这个承诺(§7.8,
> opt-in enhancement 原则)恰恰在被实现的同一份代码里被违反 — `detect_multiplexer`
> 在 `$TERM` 里匹配子串,`resolve_color_depth` 从 `$TERM` 推出 256/16/8。不算灾难,
> 但宣言与实现各行其是;更诚实的说法是把原则改写成「不做 DA 探测,按环境降级」。

### 7.5 架构实践 — 对 v1 的补充

| 实践 | 细节 |
|---|---|
| **渲染 30–60 Hz** | 节流 + 事件合并;不要每个包都拽一次终端 |
| **RAII + panic hook** | 终端永远被归还:`SIGTERM`、`SIGHUP`、`SIGTSTP`、panic |
| **Terminal capabilities** | 启动时探测一次(§7.8.9),缓存贯穿整个会话 |
| **truecolor → 256 → 16 → NO_COLOR** | 降级阶梯 |
| **OSC 8 / OSC 52 / OSC 777** | 链接、剪贴板、通知 |
| **tracing → 文件,stderr → 文件** | 永远不进终端 |
| **SIGWINCH → Resize** | 交给标准 crossterm |
| **TestBackend + golden frames** | 第一天就可测 |
| **输入状态机的属性测试** | vi-mode 无 bug |

> | 实践 | 代码 |
> |---|---|
> | 渲染 30–60 Гц,节流 + 合并 | ❌ 恰恰相反:`run_loop` **每圈无条件**重绘(`src/tui.rs`),而这一圈发生在每个 XMPP 事件、每次 tick(50 毫秒)和每次按键(`event::poll(5 мс)`,`src/tui.rs`)上。结果是:空载客户端约 20 Гц,以及 MAM-backfill 刷屏噪声里**每个入站包一次全量重绘**。没有合并 |
> | RAII | ✅ `TerminalGuard`(`restore()` 与 `Drop` — `src/tui.rs`)归还 raw mode 与 alternate screen;unwind 时也起作用。自 2026-12-09,guard 在 `EnterAlternateScreen` 之后**立刻**创建,终端能力稍后经 `arm()` 补齐:此前 `enable_raw_mode`/`caps.detect` 是在进入 alternate screen 之后才失败的,终端就这样被扣着不放。`restore()` 是幂等的 — 结尾的显式调用与 panic 时的 `Drop` 不冲突。同一天堵上了 `/quit` 的洞:该命令不再 `process::exit(0)`,而是设置 `App::quit_requested`,于是循环经 `guard.restore()` 退出(`test_slash_quit_disconnects_and_asks_to_exit`)。旧的 `exit` 既绕过 `restore` 也绕过 `Drop` — 客户端退出后的 shell 仍卡在 raw mode 和 alternate screen 里,没有回显;在这类代码上测试会默默被截断成 `running 1 test` 且退出码 0 |
> | panic hook | 一半:`color_eyre::install()`(`src/main.rs`)给出像样的报告,专门的「先还终端」hook 没有 — 真正救命的正是 Drop |
> | `SIGTERM`/`SIGHUP`/`SIGTSTP` | 🟡 自 2026-12-09:`SIGTERM`、`SIGHUP` 和 `SIGINT` 都已处理 — `tokio::select!` 里的第三个 arm(`src/tui.rs`,`tokio::signal::unix::SignalKind` 上的 `Signals` 包装)行为等同于 `q`:发出 `XmppCommand::Disconnect`,退出循环并经 `guard.restore()` 放下终端。在真 pty 下验证过:`INFO SIGTERM received, exiting`,退出码 0。**`SIGTSTP`/`SIGCONT` — 仍然是 ❌**:suspend 不保存光标状态,`kill -STOP` 会把终端留在 alternate screen 里。键盘上的 `Ctrl+C` — 从前和现在都是一个普通按键:raw mode 下终端不生成 `SIGINT`,所以在输入框里它是字符而不是信号(外部 `kill -INT` — 那才是信号,它会被处理) |
> | Terminal capabilities | ✅ 启动时探测一次,活在 `TerminalCapabilities` 里 |
> | 颜色阶梯 | ✅ 已算好,❌ 未应用(见 §7.8.6) |
> | OSC 8 / 52 / 777 | 52 ✅,777 ✅,8 ❌(见 §7.8.7) |
> | tracing → 文件 | ✅ `with_writer(Mutex<File>)`(`src/main.rs`),终端里一个字都不写。自 2026-12-09,文件以 **append** 打开(`OpenOptions::append(true)`),日志熬得过重启;此前是 `File::create` — 昨天的日志第一次启动就会被抹掉。每个会话由一行 `=== xmpp-tui <版本> pid <pid> ===` 隔开。没有轮转:`tracing-appender` 于 2026-12-09 作为未使用项从 `Cargo.toml` 删除(它往依赖树里拖了一个多余的 crate,自始至终却没被调用过),体积只增不减,日志得手工清理 |
> | 日志过滤器 | 自 2026-12-09 优先级如下:`--log-level` → `RUST_LOG` → `info`(`src/main.rs` 的 `log_filter`)。也就是说,忘了从 shell 配置里删掉的 `export RUST_LOG=trace` 不再盖过 `--log-level error`,而没有 flag 时 `RUST_LOG` 也终于生效了:`RUST_LOG=error` 给出日志 1 行,`RUST_LOG=debug` — 51 行(其中 22 行 `DEBUG`),空环境 — 9 行。非法值(`RUST_LOG='xmpp=[bad'`)不会弄崩客户端:日志里写 `WARN invalid RUST_LOG="xmpp=[bad": error parsing level filter…` 并退回 `info`。此前是 `EnvFilter::new(&cli.log_level)` 配 `default_value = "info"` — 变量 `RUST_LOG` 被无视 |
> | SIGWINCH → Resize | ✅ 经 crossterm 常规路径(`src/tui.rs`),draw 时 ratatui resize |
> | TestBackend + golden frames | TestBackend ✅ — `src/tui.rs` 测试代码里 26 处 `TestBackend::new`(计数器取自 2026-12-09 的 HEAD;此前表里写的是 17,而且这已经不是第一次对不上:数字是手工数的,每加一个测试就过期一次)。这 26 处里有两个不是测试,而是辅助函数 `error_cells` 和 `underlined_cells`,所以盯的不是计数,而是绘制的测试确实看着真正的屏幕:`test_chat_body_reaches_the_screen_colored`、`test_tab_bar_renders_utf8_title`、`test_typing_mark_reaches_the_frame`。Golden frames/snapshots — ❌,既没有 `insta`,也没有 `.snap` 文件 |
> | 输入状态机的属性测试 | ❌ `Cargo.toml` 里既无 `proptest` 也无 `quickcheck`。而且测试对象本身也不存在:vi-mode 没实现(`tui-textarea-2` 接入时没带 `set_vi_mode`) |

---

## 8. 控制 socket(取代 FIFO)

POSIX socket `~/.local/share/<app>/socket`:

- 接收与 TUI 相同的命令(`/say`、`/rawxml` 等)
- 对 `events_command` 脚本很方便:发命令不需要 fork/exec
- 不需要 FIFO 的 poll 循环(mcabber 里的 `fifo_internal.c`)
- 格式:JSON-lines 或纯文本(与 FIFO 相同)

```sh
echo '/say buddy Привет из скрипта!' | socat - ~/.local/share/xmpp-tui/sss@example.org/socket
```

> **现实(2026-12-09)。** socket 在工作,但它是**单向的**。
>
> - 路径:`$XDG_DATA_HOME/xmpp-tui/<jid>/socket`(默认
>   `~/.local/share/xmpp-tui/<jid>/socket`,子目录是账号名,自
>   2026-12-22,`bind` 时创建),由 `[control] enabled = true` 启用,
>   可用 `socket_path` 覆盖。上次运行遗留的 socket 在 `bind` 前删除
>   (`ControlServer::listen`),退出时文件则留在盘上 — 没人负责删它,
>   下次启动会删掉。
> - **文件只在试探之后才被删**(`socket_is_live`,2026-12-09)。此前
>   `if path.exists() { remove_file }` 分不清两种截然不同的情况:被杀进程
>   留下的垃圾,和**正在运行的**客户端的 socket — 在磁盘上它们长得一样。
>   第二次启动(worktree 里的第二份实例、不杀掉第一份就重启)会默默抢走
>   控制通道:脚本流向第二个进程,第一个进程继续工作却已经没有 socket —
>   而任何一方都不报告这次丢失。现在先 `connect`:被拒
>   (`ECONNREFUSED`)= 文件是遗留的,删掉我们自己上(普通重启照常工作);
>   连接被接受 = socket 已被占用,`listen` 报错拒绝并写明「已占用」,
>   日志里由 `main.rs` 以 `ERROR` 级别打印它。试探带 250 毫秒超时,而超时
>   按「已占用」处理:backlog 塞满的活监听者不会接受试探,而输掉对别人
>   文件的竞争代价更高。测试:
>   `test_a_live_socket_is_not_stolen_from_a_running_client`(被拒之后文件
>   留在原地,且试探抵达了第一个监听者的 backlog)、
>   `test_a_stale_socket_of_a_dead_client_is_replaced`。
> - 格式:**只有纯文本**,每行一条 slash 命令;`#` 与
>   空行跳过。JSON-lines 未实现。
> - 命令:`/say` 与 `/msg`(同义词)、`/join <room> [nick]`、
>   `/leave <room>`、`/search <query>`、`/quit`(`/q`、`/exit`)→
>   `XmppCommand::Disconnect`。`/rawxml` 自 2026-12-20 起在 TUI 里有,socket
>   却不接受它:日志写进缓冲区,而 socket 没有缓冲区。从这里发出的
>   正文永远是私聊(`type='chat'`):socket 没有缓冲区 — 只有一行 —
>   所以「收件人是不是房间」这个问题在这里也没有答案;要往房间说话请从
>   TUI(`parse_command` 里的 `groupchat: false`)。
> - socket 里的 `/quit` 终结的是**整个客户端**,不只是连接。
>   `Disconnect` 之后 XMPP 任务永远返回 `Ok(())`,它的事件通道关闭,
>   TUI 循环经关闭的通道退出,与经信号退出是同一条路(`xmpp_task_gone`,
>   `test_a_closed_event_channel_ends_the_tui`)。
>   2026-12-09 之前 TUI 对此一无所知:`Some(event) = recv()` 分支在通道
>   关闭后只是停摆,留下一具活着却死着的空壳,光标还在跑,而所有输入默默
>   涌进已关闭的命令通道。
>   不按 `XmppEvent::Disconnected` 退出循环 — 普通断流在重连之前也发它
>   (`test_a_transient_disconnect_does_not_end_the_tui`)。
> - **不回话**:`src/control.rs` 里对用户流没有任何一处 `write`
>   (仅有的 `write_all` 在测试里)。解析错误只能在日志里看到,不在
>   socket 里,也就是说它不「双向」。没有单独的鉴权,但文件权限收窄到
>   属主:`bind` 之后立刻把模式设为 `0600`
>   (`test_socket_is_owner_only`)。2026-12-09 之前文件以
>   `0777 & ~umask` 创建,在 umask `002` 下这就够进程所属组的所有人
>   以用户的名义发消息了。
> - 上面代码块里的 `socat` 示例,正确的恰好在「发出去然后一片沉默」
>   这部分。
---

## 9. 估算与里程碑(修订)

MAM 与 Stream Management 从「开放决策」移入必做项。SASL 机制已扩充。

| 工作 | PM | 变化 |
|---|---|---|
| XMPP 核心:SASL(全部 6 种机制)、TLS、stanza、SM、重连、降级 | 4–5 | +0.5(SASL:SCRAM、EXTERNAL、ANONYMOUS + SM) |
| roster/presence/MUC/caps/carbons/receipts/chat states | 2–2.5 | — |
| **MAM(XEP-0313)** | **1–1.5** | **新增:必做** |
| **Secret Storage:D-Bus + builtin** | **0.5–0.8** | **新增** |
| 配置:schema、strict 校验、round-trip、theme/keymap | 1.5–2 | — |
| 历史:schema、FTS、导出、retention | 1.5–2 | — |
| 迁移:框架 + mcabber 适配器(含密钥) | 1–1.5 | — |
| TUI 核心:渲染调度器、vi 输入、鼠标、主题、hotlist | 3.5–4.5 | +0.5(hotlist、tab-bar、search UI) |
| 加密:OpenPGP XEP-0027 + OMEMO | 2–3 | —(OTR 已剔除) |
| Interop 矩阵、单元测试、磨合 | 3–3.5 | +0.5(SM + MAM + SASL + secret store 测试) |
| **合计** | **20–26.3** | **+3–4.3 PM** |

### 里程碑

| 里程碑 | PM | 交付什么 |
|---|---|---|
| **M0** | 2.5 | 连接、TLS、SASL(PLAIN+SCRAM-SHA-1)、1-1、roster、原始 TUI(日志 + 输入) |
| **M1** | 5 | SQLite 历史 + MAM-backfill + Stream Management + 带 schema 的配置。项目**强于 mcabber** |
| **M2** | 10 | MUC、carbons、receipts、OpenPGP、控制 socket、主题、hotlist、tab-bar、`/search` |
| **M3** | 19.5–25.5 | OMEMO、迁移适配器(Profanity、Gajim…)、跨房间链接、磨合 |

**M1 — 对 mcabber 的架构制高点。**包含:
- 能用的 MAM-backfill(mcabber 没有)
- 带 resume 的 Stream Management(mcabber 没有)
- 历史 FTS5 搜索(mcabber 没有)
- 带校验的 TOML 配置(mcabber 是 silent errors)
- 迁移过来的 11 年聊天记录

> **里程碑的实际状态(2026-12-09,`feat/tab-bar` 分支 HEAD)。**PM 估算
> 作为规划的历史遗迹保留;下面列出所声称的内容里哪些真的在代码里
> (细节与证据见各自的章节)。
>
> | 里程碑 | 状态 | 什么没到位 |
> |---|---|---|
> | **M0** | ✅ | —(连接、`ring` 上的 TLS、经 tokio-xmpp 的 SASL、1-1、roster、TUI) |
> | **M1** | 🟡 ~90 % | 历史去重 ✅ 自 2026-12-09(`message_ids` + `insert_with_ids`,§5,含对已积累重复记录的迁移),跨重启的 SM resume ❌ 且正常手段根本到不了(`stream_state` 是空的,`previd` 不往外给,§3.4)— 离线窗口由从最后一条已保存记录起算的 MAM 补拉关闭(§3.3),「迁移 11 年」❌(§6)。`mam.log_muc` 于 2026-12-09 到位 — 房间消息只在它允许时写入历史(`stores_in_history`) |
> | **M2** | 🟡 ~75 % | hotlist ✅ 自 2026-12-20(`BufferKind::Hotlist` — 未读列表的标签页,一行一个缓冲区,`Enter`/点击打开对话;没有重要度级别 — 只有计数器),MUC 里的 XEP-0249 invite/OGTags ❌(0 处);`affiliation`/`role` 自 2026-12-09 起抵达 `Occupant`(`src/tui.rs`)并打印在 `/occupants`,但那是入站 `<item>` 的属性,不是房间的磁盘映射表,也不是管理命令,OpenPGP 做成了 XEP-0373 而非 XEP-0027(§4а),而且入站签名的**校验**到 2026-12-09 才开始:`ox_key_cache` 没人填,`OxManager::verify` 一次都没被调用过,状态缓冲区里 «🔑 … signed» / «⚠ … INVALID» 那些行根本不可达(密钥现在取自 PEP 通知 — `extract_pep_public_key`、`cache_pep_key`),socket 是单向的(§8) |
> | **M3** | 🔴 ~5 % | OMEMO — `src/omemo.rs` 395 行,零次调用;迁移适配器 ❌,跨房间链接 ❌(没有 OSC 8) |
>
> 也就是说,「对 mcabber 的架构制高点」几乎已经完整拿下:MAM-backfill、
> 历史去重、FTS5 和 strict 配置 — 都有了。M1 四个承诺里缺的只有一个 —
> 跨重启的 SM resume,而它卡住的原因不是懒惰,是 `tokio-xmpp` 的
> `pub(super)`(§3.4)。§10 的原始论证(「没有 MAM/SM,`dedup` 毫无意义」)
> 如今在依赖客户端的那一环已经闭环:MAM 有了,dedup 有了,而且正是
> dedup 让重复的 MAM 补拉变得安全。
>
> **2026-12-28 补充:** 自那以后 OMEMO 基础设施搬了家 —
> `src/omemo.rs` 已移出树,内容活在 `src/xep_0384.rs`(402 行);
> 客户端的调用依然一个没有。里程碑的鲜活状态在
> [`../ARCHITECTURE.zh-CN.md`](../ARCHITECTURE.zh-CN.md) 的里程碑表里。

---

## 10. 开放决策(已关闭)

v1 里曾开放的决策,现依据研究关闭:

| 问题 | 决定 | 理由 |
|---|---|---|
| **MAM(XEP-0313)** + **SM(XEP-0198)** | **必做,进入 M1** | 没有它们 `dedup` 毫无意义,carbons 制造重复,reconnect 丢失历史。用户明确要求 MAM |
| **OTR vs OMEMO** | OMEMO 优先;OTR — 仅当 FFI 成本合理 | OTR 在道义上已死,没有 rust 实现,FFI。OMEMO 是现代 E2EE |
| **控制 socket** | **要,POSIX socket** | mcabber 的 FIFO 能用,但 socket 更顺手:双向、鉴权、不需要 poll |
| **MUC** | **完整力度**(occupants、affiliations、XEP-0249 invite、OGTags) | 没有这些就成不了「正常客户端」 |
| **34 MB 语料的命运** | 匿名化后纳入测试 | 否则迁移就无法在真实数据上测试 |

> **「已关闭」里有什么真的被代码关闭了(2026-12-09)。**这些决定作为决定
> 确实不再开放 — 它们要么已实现,要么被明确撤销,只有三行除外:
> **MUC「完整力度」** — 做完了不到一半:自 2026-12-09 起有带
> `affiliation`/`role`/jid 的成员列表和 `Muc` 缓冲区类型,但既没有
> invites(XEP-0249),也没有 OGTags,没有管理动作(`/ban`、`/voice`),
> 也没有参与者的 presence 状态;**34 MB 语料** — 没有进测试,因为没有
> 可测的东西(§6);**OMEMO 作为优先项** — 优先级留在纸上,runtime 里
> 没有 OMEMO(§1а、M3)。关于 MAM/SM 与 «`dedup` 毫无意义» 的那一行
> 描述的是动机,不是当前状态:dedup 已于 2026-12-09 做完(§5),
> 而 SM resume 没有(§3.4)。
---

## 附录 A. 选项映射表(修订)

基础是 mcabber 的 112 个选项,重新分组进配置各节。关键变化:

- **删除:** `modules_dir`、`otr` 系列选项、`password`(明文)、`fifo_*`、
  `ssl`/`tls`(换成 `tls = "required|opportunistic|disabled"`)、
  `password_eval`(→ `password_command`)。
- **新增:** `sasl_mechanisms`、`sm.*`、`mam.*`、`search.*`、
  `socket_path`、`history_search`、`tab_bar.enabled`。
- **新增 `[secrets]`:** `store`(auto/dbus/builtin)、`builtin_master_command`。
  配置里的密码只能是 `@dbus:...`、`@builtin:...` 或 `password_command`。
- **新增 `[ui.mouse]`:** `enable`、`scroll_lines`、`right_click`、`drag_roster`、
  `url_cmd`。
- **改名:** `beep_on_message` → `events.sound`、
  `clear_unread_on_carbon` → `history.deduplicate_carbons`。

完整映射在单独的文件 `docs/design/OPTIONS.md`(随 §4 的实现一同创建)。

> **现实(2026-12-09)。** `docs/design/OPTIONS.md` **已创建** —
> 且最终的真理现在在它那里;这个清单作为计划保留,下面列的是它与
> schema 分道扬镳的地方。
>
> | 计划条目 | 在 schema 里 |
> |---|---|
> | 删除 `password`(明文) | ✅ 没有 `password` 字段,密码只经 `password_command`(`@dbus:` / `@builtin:` / argv) |
> | 删除 `fifo_*` | ✅ 取而代之的是 `[control] enabled` + `socket_path` |
> | `ssl`/`tls` → `tls = "required\|opportunistic\|disabled"` | ✅ 一字不差,躺在 `[account.network]` 里 — 且自 2026-12-09 起真的被读:`required`/`opportunistic` → `Client::new_starttls`,`disabled` → `Client::new_plaintext` |
> | 新增 `sasl_mechanisms`、`sm.*`、`mam.*`、`socket_path`、`tab_bar.enabled` | 🟡 `mam.*`(含 `log_muc`)、`socket_path`、`tab_bar.enabled` — 存在且被读。`sasl_mechanisms` 和 `sm.*` 于 2026-12-09 从 schema **删除**:从 `tokio-xmpp` 那里求不来遵守,继续骗下去比沉默更糟;`[account.auth]`/`[account.sm]` 现在是启动即 `unknown field` |
> | 新增 `search.*`、`history_search` | ❌ 没有这些节/键;`/search` 作为命令存在,搜索设置 — 没有 |
> | `[ui.mouse]: enable`、`right_click`、`drag_roster`、`url_cmd` | 实际名字是 `enabled`、`right_click_menu`、`url_open_cmd`。`drag_roster` 在 schema 和代码里都**没有**;`url_open_cmd` 被无视(§7.6) |
> | `beep_on_message` → `events.sound` | ❌ `[events]` 节根本不存在,`[history]` 也是。客户端里完全没有声音:`beep`/BEL — 0 处;通知只有 OSC 777(§7.8.7) |
> | `clear_unread_on_carbon` → `history.deduplicate_carbons` | 🟡 没有这个键,也不会有;carbons 本身的 dedup 于 2026-12-09 做完,但不是靠这个键,而是靠 `message_ids` 去重(§5):携带同一个 `@id` 的 carbon 副本进不了库。在 carbon 到来时清零 `unread`(纯意义上的 `clear_unread_on_carbon`)仍然无从下手 — 见 `src/buffer.rs`(`push_message` 只在 `activate` 时熄灭计数器) |
>
> 合计:mcabber 的 112 个选项中,活到今天的 schema 的有 **32** 个键(完整
> 清单 — OPTIONS.md §4–§7)。到 2026-12-09 其中三个已被划掉,因为做不到
> (`auth.sasl_mechanisms`、`sm.enabled`、`sm.max_resume_time`)— 剩下
> **29** 个,而空转解析的只有 **2** 个。上一轮修订的「苦涩一项」— `tls`,
> 它「读得跟 `sasl_mechanisms` 一样,也就是一点没读」— 如今被读了:
> 传输策略在 `build_client` 里生效,而 `opportunistic` 还会在状态缓冲区里
> 自我声明,因为它物理上并不是 opportunistic。

---

## 附录 B. v2 的事实来源

| 事实 | 如何获得 |
|---|---|
| mcabber 的负面反馈(8 类) | sim-im KB `research/mcabber-negative-feedback` — issues/reddit/HN 分析 |
| Poezio 的负面反馈(12 类) | sim-im KB `research/poezio-negative-feedback` — issues + community |
| WeeChat 架构:hook 系统、缓冲区 | sim-im KB `research/weechat-architecture` — 代码 + take/don't take |
| SASL 机制(6 种) | RFC 6120 §6 + 服务器综述(ejabberd、prosody、openfire) |
| MAM + SM 的必做性 | XEP-0313、XEP-0198;用户要求 |
| mcabber 的 LOC、38 条命令、112 个选项 | Git HEAD 58c5d13,见 v1 附录 B |
| histo/ 格式、34 MB 语料 | `histolog.c:152` + 对 2 265 个文件的 awk 扫描 |
| Secret Service D-Bus API | freedesktop.org Secret Storage spec + `zbus` 文档 |
| Argon2id 参数 | RFC 9106 + OWASP 建议(mem=64MB、time=3、par=4) |
| Mouse support design | crossterm `MouseEvent` 文档 + ratatui event handling patterns + 终端行为(Kitty、WezTerm、iTerm2) |

> 关于 Argon2id 那行的更正:那是**规范的来源**,不是对代码的描述。
> 实际应用的是 crate 的默认值(19 MiB / 2 / 1)— 见 §4а。

### 「现实」块(2026-12-09)的事实来源

上面所有断言都经四种方式之一得出;没有一条是「目测」来的。

| 方式 | 由它确立的内容 |
|---|---|
| `grep` 扫 `src/`(符号/字段出现次数计数器) | 普查里那些键「被解析但被无视」;`SPELLLANG`、OSC 8(`Hyperlink`/`osc8`)= **0** 处;`set_permissions` = **6**(三处工作调用:`control.rs` 里的 socket、`src/secret.rs` 里的 `write_private` 和 `tighten_private`;`secret.rs` 与 `openpgp.rs` 的测试里各一处,还有一处在 doc 注释里)— 从前是 0;信号:`SignalKind` = **4**(`src/tui.rs`,SIGHUP/SIGINT/SIGTERM)— 从前同样是 0;`affiliation` = **21** 行,在 `src/xmpp.rs` + `src/tui.rs`(2026-12-09 之前 — 0:参与者的角色现在抵达 `/occupants`);`hotlist` = **98** 处在 `src/`(57 — `buffer.rs`,10 — `app/mod.rs`,`app/commands.rs` 与 `ui/mod.rs` 各 3 处,其余 25 — 测试):自 2026-12-20 起这是 `BufferKind::Hotlist` 标签页的实现,而不只是 doc 注释;`add_word` 自 2026-12-20 起被 TUI 调用 — 通过上下文菜单条目 `Add to dictionary`(`src/ui/mod.rs` 里的 `execute_menu_action`),测试之外如此;`suggestions` 同一天起被 TUI 经同一个菜单调用 — 条目 `Suggest fixes`(在此之前 — 界面里 0 次调用,尽管测试一直活着);`store_incoming`/`store_outgoing` = **2** 处,而那是两个测试的名字,函数本身自 2026-12-09 起已不存在 — 所有写入都走唯一的 `store_message`(`src/xmpp.rs` 里 **19** 处);`xmpp.rs` 里仍然没人调 `set_stanza_id`/`set_mam_id`(自 2026-12-09 起它们的角色由 `insert_with_ids` → `register_id` 承担),`src/` 里还剩 3 处:两个定义和一个历史测试;`Cargo.toml` 里既无 `proptest` 也无 `insta`(`src/` 里三处 `insta` 是单词 `install` 的子串) |
| 读代码(`src/*.rs`) | D-Bus 调用顺序、`secrets.enc` 的逐字节 layout、SQLite schema、slash 命令集合、鼠标处理器(`handle_mouse`,`src/tui.rs`)、`TerminalCapabilities` |
| crate 的来源(registry-sources crates.io) | `argon2` 0.5.3 的默认值(`Params::DEFAULT_M_COST = 19456` KiB、`T_COST = 2`、`P_COST = 1`、按 `#[default]` 为 `Algorithm::Argon2id`)、`zspell` 的词典搜索路径 + 环境变量 `HUNSPELL_DICTIONARIES`、`tokio` 1.54.1 里 `Signal::poll_recv` 的可见性(`signal/unix.rs:482`)— `Signals::recv` 就靠它撑着,不用去钻私有的 `unix_future` |
| 二进制实跑 | §4 与 `OPTIONS.md` §8 示例配置的有效性(`--config`、沙箱里的 `HOME`/`XDG_STATE_HOME`)、未知键上 serde 错误的文本、首次写入前不存在 `secrets.enc` 文件;append 日志(三次启动 → 21 行、三个会话分隔符)、`RUST_LOG=error/debug/空` 的「日志行数」表、垃圾过滤器上的 `WARN invalid RUST_LOG=…`,以及**真 pty 下的 `SIGTERM`**(`socat pty` → `kill -TERM`):`INFO SIGTERM received, exiting`,退出码 0,`ESC[?1049h`/`ESC[?1049l` 序列配平。测量对象是 `cargo build` 之后的 `target/debug/xmpp-tui` — `cargo test` 不更新二进制,第一次量到的是过期文件 |

依赖版本取自 `Cargo.lock`(`ratatui 0.30.2`、`crossterm
0.29.0`、`tokio 1.54.1`、`tokio-xmpp 6.0.0`、`zbus 6.6.0`、`rusqlite 0.34.0`、
`zspell 0.5.5`、`pgp 0.21.1`、`argon2 0.5.3`);代码量 — 当前
`feat/tab-bar` 分支 HEAD 上的 `wc -l src/*.rs`
(18 067 行、516 个测试:lib 里 504 + `main.rs` 里 12)。引文里的行号随
每一批改动漂移 — 对不上时请按函数名定位,而不是行号。
