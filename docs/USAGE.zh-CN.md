> 语言:**简体中文** | [Русский](USAGE.md)

# xmpp-tui:用户手册

## 快速上手

```sh
# 启动(先构建 — 见 README.zh-CN.md)
nix develop --command cargo run --release
```

### 首次运行

1. 创建 `~/.config/xmpp-tui/config.toml` — 至少一个带 JID 和
   `password_command` 的 `[[account]]`。最小示例:

   ```toml
   [[account]]
   jid = "user@example.org"
   password_command = ["secret-tool", "lookup", "xmpp-tui password"]

   [ui]
   roster_width = 26
   theme = "edge"
   ```

2. 带全部选项的完整示例:
   - 客户端内:`/config example`
   - 客户端外:[`xmpp-tui.example.toml`](../xmpp-tui.example.toml)(俄文原文)

3. 如果 `secret-tool` 路线的密码没有配置 — 用内置存储:

   ```sh
   xmpp-tui secret set password
   # 在 stdin 里输入密码
   ```

   配置里写:`password_command = ["@builtin:password"]`。

### 你看到什么

```
╭─────────────────────┬──────────────────────────────╮
│ ○ Roster            │  Chat ● ↑0 ↓0  │ ⛔ «обед»   │
│                     │                              │
│  contact@host       │  [10:30] me: привет!         │
│  room@conf          │  [10:31] friend: здорово      │
│   ├─ participant1   │                              │
│   └─ participant2   │                              │
│                     │                              │
│ [status]            │ > _                          │
╰─────────────────────┴──────────────────────────────╯
```

- **左栏** — 花名册:联系人和房间。花名册分组以
  `≡ Friends (2/3)` 式标题标示:分子是在线者,分母是分组全部成员,含被
  隐藏的。标题旁的 `▸` 表示该组已折叠。
- **右栏** — 活动聊天。其边框标题由两半构成:
  `Chat ● ↑N ↓M`(连接状态、屏幕边缘上/下各多少条消息),以及 `│`
  之后 — 当前打开对象的摘要:对方可用性(图标加文字:`● available`、
  `○ away`、`◐ extended away`、`⛔ do not disturb`、`– offline`)、
  引号里的状态文本、`🎭心情`、设备数(超过一台时)。房间则是
  `👥 N` 名成员加引号里的主题。在线也照其他可用性一样显示:空摘要会被
  读成「离线」。摘要在窄终端可以整体消失 — 它只能裁剪自己,`↑N ↓M` 和
  `🔍 k/n` 计数器永不被切。详见「关于对方我们知道什么」。
- **底行** — 输入框。
- **顶行** — 标签栏(打开多个缓冲区时)。
- **底部状态行** — `● dnd «обед»  |  ваш@jid  →адресат  📡 🔑
  📋COPY [3]`。圆圈是连接(绿 `●`,红 `○`)。紧跟其后是自己的
  presence(`chat` / `away` / `dnd`;XMPP 里空的 `<show>` 即
  `online`)和自己的状态文本:对话者所看到的内容位于长地址的左侧,在窄终端
  上不被切(被切的永远是右边缘)。上面一行住着客户端日志 — `ℹ …` / `⚠ …`
  式系统消息和复制操作的汇总。

---

## 主要场景

### 发消息

1. **选收件人** — 左键点花名册里的联系人,
   或 `/target friend@host`。
2. **输入文本** — 直接在输入框打字。
3. **发送** — `Enter`。

### 加入房间

```
/join room@conference.example.org
/join room@conference.example.org mynick
```

客户端在房间里用的昵称按以下顺序取:命令里点名的 → 该房间书签的
`nick`(`/bookmark <room> --nick N`,XEP-0402)→ 配置里账号的
`nick` → `jid` 的 localpart(本地部分:
`sss@host` → `sss`)。字面量 `xmpp-tui` 留作最后救济 — 只有当配置里写的是
裸域名而非 JID 时才会轮到它。书签排在账号昵称之上:它描述的是某一个房间 —
服务器在房间里为我们确认的昵称也写回它,`/bookmarks` 以 `nick=`
显示它。房间昵称不是地址:`/nick` 在房间内部改它,而注册(如果房间要求)
永远是服务的另一摊事。

### 读未读

`☰ Hotlist` 标签页显示哪里在等回复:每个有未读的缓冲区一行 —
`#комната (3) · последняя реплика` 形式(#房间 (3) ·
最后一条消息)。最前是最吵的,计数相同时顺序与标签栏一致。`Enter`
或左键点击该行打开点名的对话;已读的缓冲区立即离开列表。无可读时,标签页
老实说「没有未读」。

### 陌生地址来信

来自花名册之外地址的信不会替自己开聊天标签页:它们在专门的
`? Strangers` 标签页候着 — 每个对话者一行,形如
`[11:20] <bot> — купите слонов (3)`,括号里的数字是该地址攒下的条数
(同一个机器人的十封信不会摊成十行)。新的在上。`Enter` 或左键点击该行为
这个地址开普通聊天:对话者离开列表,攒下的消息从历史补进聊天 —
`/open <jid>` 和 `/target <jid>` 做同样的事,不用翻看列表。没有可停靠的人
时看不到该标签的入口,列表重新清空后它也随之消失;入口上的计数数的是
对话者,不是行数。

规则放过:自己的副本(carbon 的 `<sent/>`)、归档摊开的消息(带
`<delay/>` 的 stanza — 那是人自己点名要的)以及聊天已经开着的地址;服务器
还没回答花名册请求之前规则整体沉默 — 连接后第一秒的空联系人列表并不意味
「没有联系人」。服务器的空应答则算作回答:没有联系人的账号恰恰是最需要
这条规则的账号。toast 照旧保留:信并没有因此不再是信。彻底关掉规则用
`[ui] strangers_tab = false` — 那时回到从前:每来一个地址就开一个聊天。

### 关于对方我们知道什么

打开的聊天边框标题显示自动送上门的东西:

```
 Chat ● ↑0 ↓3  │ ⛔ do not disturb · «обед» · 🎭happy · 2 devices   ← 私聊
 Chat ● ↑0 ↓0  │ ● available                                        ← 在线,但不自我评价
 Chat ● ↑0 ↓0  │ 👥 12 · «пятничные посиделки»                      ← 房间
```

对方的可用性 — 图标加文字,而且永远显示,包括 `● available`:那个词与
`/whois` 打印的是同一个(`do not disturb`、`extended away`)—
`◐` 和 `○` 区分得开的只有画这些字形的人。左边 `Chat ●` 里的点是
**我们的**连接,摘要里的点是**对方**。此前对在线的沉默把意思拧成了反面:
活生生的在线者标题里什么都不显示,而空行被读成「离线」。随后是
`<status/>` 里的状态文本(带引号)、XEP-0107 心情(带 `🎭`)— 对方写了
`<text/>` 附注时连同它一起(`🎭happy (кофе привёз)` — 心情 happy,
附注「带咖啡来了」)— 以及设备数(多于一台时)。房间则是不知名的成员数
(`👥 N`)和主题。没有的主题和状态不会出现在标题里:与其用破折号冒充
「这人什么也没写」,不如没有。花名册行(不同于标题)只分到心情的名字 —
列宽容不下更多。

同一个可用性也进 Status 标签页的日志 — 以文字形式,并且随携带它的
stanza 一起落进消息日志:

```
[12:34] alice@example.org/Conversations~d4IM is do not disturb — обед
```

标题里消息只在它有效期间活着,而日志是唯一能看清**到底**变了什么、
何时变的地方:不带 `<status/>` 的 stanza 依 RFC 6121 §4.7.2
整体替换该资源的状态,所以一小时前人发来的文本可能早已离开标题。

窄终端里摘要按道理收缩,而不是从右边切。列宽装不下的部分整体退场 —
`do not dis..` 半个词没法读;可用性词让位在最前,给人家的消息腾地方
(`⛔ · «обед»`)。消息本身是唯一例外:连词都让光还装不下,它就带引号
内部截断送到(`«не трогать: идёт рефакторинг я..»` —
「别碰:正在重构…」),而不是消失 — 半句话还能读,什么都没有不能。

```
 Chat ● ↑0 ↓0  │ ⛔ do not disturb · «не трогать: идёт рефакторинг я..»  ← 80 列
```

完整档案 — `/whois`(按打开的对话)或 `/whois <jid>`:

```
/whois friend@host
🔎 Friend <friend@host> — do not disturb
   status: обед
   mood: happy
   devices: 2
     • laptop — available — рабочий стол
     • phone — do not disturb
   last signature: verified
   openpgp key: ABCD0123EF567890

/whois room@conference.example.org
🔎 room@conference.example.org — room, 12 occupant(s) known
   topic: пятничные посиделки
   you are: sss (participant)
ℹ /occupants lists the participants one by one
```

这条命令不发任何 stanza 给服务器:既不查 vCard(XEP-0054),也不发
disco 请求。它根据已躺在客户端内存里的东西回答 — 带可用性和
`<status/>` 的 presence(按资源)、PEP 心情、房间成员与主题、OpenPGP
密钥。实际后果:回答即时、断线可用、不制造没人要的流量;但客户端还没见过
的,就印成 `—` 或 `no presence seen`,而不是印成「这人沉默」。`/close`
会连同成员和主题一起忘掉房间 — 对那样的房间 `/whois` 会诚实说
`no occupants seen yet`。

### 搜索历史

```
/search ключевое слово                   — 在打开的对话里(若打开着),
                                           否则搜本地全库
/search друг@example.org слово           — 与某联系人(或房间)的往来,
                                           从任何标签页发起
/search друг@example.org                 — 与该联系人的全部往来
/search myself слово                     — 只搜我写过的
/search from:бот@сервер after:2026-12-01 — 过滤器:作者、日期、方向
```

搜索走 SQLite FTS5 — 本地库里的全部消息,瞬时完成。作用域是你坐在其中的
缓冲区:在聊天或房间里敲的词**只在这一个对话里**搜,而 Status、Hotlist
和结果窗口则在这台机器上有的任何地方搜(再次 `/search` 是新查询,结果窗口
不记得上一个目标)。显式给出的作用域 — 地址、`from:`、`myself` —
压倒缓冲区:想一边开着聊天一边搜所有对话,就得从一个不是聊天的地方发起。
联系人地址与 `from:<jid>` 是同一个过滤器:带地址时,搜索词在这段往来内部
查找;只有地址没有词则什么都不搜,直接把往来列出来。方向由 `myself`(我的)
或 `dir:in` / `dir:out` 指定;日期用 `after:YYYY-MM-DD` 和
`before:YYYY-MM-DD`。完整语法 — 客户端内 `/help search-syntax`。
没有按昵称过滤,也没有标签:房间消息只保留作者署名,库里根本不存在标签。

### 从服务器下载归档(MAM)

```
/mam history                 — 当前打开对话的归档
/mam history friend@host     — 指定联系人的归档
/mam more                    — 继续下载归档下一页
/mam fillgaps                — 填补已知日期之间的空洞
```

这条命令永远只关于一个对话:标签页正打开着的那个。不是对话的标签页
(Status、Hotlist、陌生人)说不出地址 — 在那里命令会跑遍所有联系人和房间,
但**每个目标一个查询**,而不是「一锤子全要」。参数从任何地方都能压倒
标签页:`/mam fillgaps peer@host` 只问 peer。地址不必记全 — Tab 把联系人和
房间混在一起补全,敲进去的词(`/mam history dev`)对地址做模糊匹配:`dev`
既找到 `dev@host` 也找到 `dev@conf.example`。找不到时命令用文字回应,
不会沉默。

私聊永远带 `with` 过滤器发请求:没有它服务器按整个账号回答,没人要的别人的
消息就会涌进当前打开的缓冲区。房间**故意**不加过滤器 — 房间归档挂在房间
地址下,`with` 会把成员的话切掉。来自非所求目标的回答不落进别人的时间线:
日志里会出现警告。

归档里的房间消息以成员 nick 署名(`<bob>`),而不是房间地址:nick 和
stanza 的完整 `from` 在库里是独立列,所以摊下来的消息看起来与活消息无异,
不会在已可见的那条旁边再立一行。私人往来里署名仍是对方地址 — 那里无从取
nick,而 `from` 里的 resource 是设备,不是名字。

配置里可以打开连接时的 MAM 自动加载:

```toml
[account.mam]
enabled = true
max_stanzas = 1000
overlap_minutes = 30
```

### 换主题

```
/theme edge
/theme dark
/theme light
```

### 切换界面语言

```
/lang                语言列表及各自已翻译的短语数
/lang en
/lang zh
/lang auto           从 locale 取语言(LANGUAGE、LC_ALL、LC_MESSAGES、LANG)
```

切换立刻生效,但只到重启:启动后仍是配置里的 `[ui] language`
说了算。未翻译的短语按源语言打印,所以部分翻译的界面是常态,不是故障。

### 设置房间主题(仅 MUC)

```
/topic Обсуждаем планы на неделю
```

### 改自己在房间里的昵称

```
/nick sss2
```

昵称由服务器确认,不是客户端:它的确认(代码 `110`)到达之前,我们的名字
仍是旧的 — 提及高亮不会谎报一个还没发下来(或根本不会发下来)的昵称。
被占用的名字(`conflict`)客户端自己遍历:`nick2`、`nick3`,… —
至多五次尝试,每次都在房间时间线里署名。affiliation 规定的昵称
(`not-acceptable`)不吃枚举:那里重试没有意义。确认后的名字若该房间在
书签里,也会写进书签 — 所以下次连接时 `autojoin` 把你带回新名字而不是
旧名。

### 不换收件人地发消息

```
/msg friend@host Привет, как дела?
```

`/say` 与 `Enter` 相同:

```
/say 发给当前收件人的文本
```

### 离开房间

```
/leave room@conference.example.org
```

### 别为房间的每句话响

toast(OSC 777)只在终端**失焦**时来:在读着的界面上方它不是通知,
是干扰。房间默认只在被点名时弹 — 我们进房用的昵称(大小写无关,昵称必须
是完整单词),或约定俗成的 `@all`/`@here`。「大家好」不配一个 toast。

```
/notify off      # 私书和房间都闭嘴
/notify          # 切换
/notify on       # 重新打开
```

初始状态和房间模式由配置决定:

```toml
[ui.notifications]
enabled = true
muc = "mentions"     # "all" — 房间每条都弹
```

`muc = "all"` 是 2026-12-21 之前的行为:活跃房间里那就是推送轰炸时刻。
关掉 `enabled` 会连私信一起静音,所以默认是 `true`,做安静的只是房间的
噪音。进房尚未获确认(昵称未知)的房间照旧弹 — 错过一次点名的损失大于
多挨一个 toast。

### 1-对-1 加密(XEP-0373)

自己的密钥。客户端每个账号持有一对 OpenPGP 密钥,存于
`~/.config/xmpp-tui/<jid>/openpgp/`,并把公钥作为 PEP 节点发布到服务器
(XEP-0373 §4):

```
/ox status        # 有没有密钥、我的指纹、模式、记得多少联系人
/ox publish       # 发布公钥(也在 /pub「我的数据」里)
/ox fingerprint   # 指纹一行输出 — 走带外渠道核对
```

对话者的密钥在他寄来带加密标记的信(响应我们的 presence)或带签名的信时
自动下载,也可以手动:

```
/ox fetch alice@example.org              # 请求他的密钥(PEP 节点)
/ox keys                                 # 联系人列表:勾 + 指纹 + 模式
/ox key alice@example.org                # 打印密钥 — 当面核对指纹
/ox import /tmp/alice.asc alice@example.org   # 从文件导入密钥
/ox export alice@example.org /tmp/alice.asc   # 把密钥存进文件(权限 600)
/ox trust alice@example.org              # 核对后确认密钥
/ox forget alice@example.org             # 整个忘掉该联系人的密钥
/ox republish alice@example.org          # 把她的密钥发布到她自己的 PEP
                                         # (诊断:密钥在服务器上丢了)
```

密钥就是普通 OpenPGP,gpg 说的是同一种语言;自己的可以原样搬出去再搬回来:

```
/ox export --self /tmp/me.asc            # 公钥:与 gpg --export --armor 同款装甲
/ox export --secret /tmp/me.asc          # 私钥(无口令),权限 0600
/ox import --secret /tmp/other.asc       # 把 gpg --export-secret-keys 的私钥装进账号
/ox import --secret --force /tmp/k.asc   # 覆盖自己的私钥 — 只许显式带旗标
```

`/ox import <файл> [jid]` 接受 `gpg --export` 的输出,装甲状和裸二进制都
行(无需 `--armor`)。账号上已有私钥时,不带 `--force` 的导入会拒绝并展示
旧指纹,磁盘上的 `secret.key` 纹丝不动;在自己的密钥上导入是 no-op(空操
作)。导出的私钥没有口令 — 这种文件留在手里,不走渠道群发。

加密模式 — 全局的和针对具体对话者的:

```
/ox encrypt                  # 显示模式与例外
/ox encrypt auto             # 有对方密钥就加密
/ox encrypt always           # 绝不以明文发送
/ox encrypt off              # 只签名
/ox encrypt always alice@example.org   # 对某联系人的例外
/ox encrypt reset alice@example.org    # 撤销例外,回到全局模式
```

首次遇到的密钥无条件接受(TOFU)— 指纹值得走带外渠道核对。指纹一变,
该联系人进观察名单:对它既**不**加密**也**不发明文,直到 `/ox trust`
确认(降到明文恰恰是 TOFU 要防的事)。房间原则上不加密 — `room@conf`
不会有密钥;那里只剩签名。磁盘上的历史以明文保存:加密保护的是信道,
不是本地数据库。

---

## 全部命令(客户端内:`/help`)

| 命令 | 用途 |
|---|---|
| `/msg <jid> <text>` | 给某 JID 发消息 |
| `/target <jid>` | 更换当前收件人 |
| `/say <text>` | 发给当前收件人 |
| `/search <words> [jid] [myself] [from:<jid>] [after:<date>] [before:<date>]` | 历史搜索;联系人地址是过滤器,细节见「搜索历史」 |
| `/join <room> [nick]` | 进房 |
| `/leave <room>` | 退房 |
| `/nick <nick>` | 改我们在当前房间的昵称(nick,XEP-0045 §7.6);名字由服务器确认 — `conflict` 时自动重试 `nick2`、`nick3`,… |
| `/topic <text>` | 设置房间主题(subject) |
| `/muc <join\|leave\|nick\|topic\|occupants\|bookmark\|bookmarks>` | 房间命令收进一个分支(按 `/mam` 样板);房间内部裸写法不带前缀即可用 |
| `/mood [name] [text]` | 显示/设置心情(XEP-0107) |
| `/status [chat\|away\|dnd\|xa] [文本]` | 显示/更换 presence |
| `/bookmark <room> [--name N] [--nick N] [--autojoin yes/no]` | 添加或修正房间书签 |
| `/bookmarks` | 书签列表 |
| `/ox [status\|publish\|fingerprint\|fetch <jid>\|keys\|key <jid>\|import <file> [jid]\|import --secret [--force] <file>\|export [jid] <file>\|export --self\|--secret <file>\|trust <jid>\|forget <jid>\|encrypt <off\|auto\|always> [jid]\|republish <jid>\|help]` | OpenPGP 密钥与加密模式(XEP-0373);密钥格式与 gpg 兼容 |
| `/clear` | 清空缓冲区 |
| `/copy` | 时间线复制模式:`j`/`k`、`a`、`c`、`p`、`Esc` |
| `/open <jid>` | 打开(或创建)与某 JID 的聊天 |
| `/roster <list\|add\|rename\|move\|remove\|groups>` | 花名册一个前缀:`list` — 带名字与分组的条目,`add` — 添加联系人并订阅(`[名字] [--group G]`),`rename` — 显示名(保留分组),`move` — 只保留点名的分组,`remove` — 彻底移除:花名册条目 + 全部本地历史,首次只警告(无参数 — 当前缓冲区),`groups` — 分组及各组联系人数 |
| `/close` | 关闭当前标签页;房间则连同退出,成员名单被遗忘,关闭报告与自己离场在 `Status` 可见 |
| `/mam <history\|more\|fillgaps> [jid]` | 从服务器导出归档(XEP-0313):目标是打开标签页的对话,参数可压倒,不带地址则跑遍所有联系人与房间、每目标一个查询 |
| `/occupants [room]` | 显示房间成员:无参数 — 当前房间,带地址 — 点名的房间(你得在里面) |
| `/whois [jid]` | 根据已到达的数据出联系人档案:可用性、`<status/>`、心情、设备(房间 — 成员与主题)。不向服务器发任何 stanza |
| `/ft <upload\|ibb\|s5b\|s5b-proxy\|status>` | 文件传输一个分节:`upload` — HTTP Upload(XEP-0363),`s5b` — 经 SOCKS5 代理的字节通道(XEP-0065,无公开链接;`s5b-proxy <jid>\|auto` 缝上或松开代理),`ibb` — 直接走流内(XEP-0047),不需要上传服务器,`status` — 传输列表及状态;收件人默认是当前对话 |
| `/theme <name>` | 更换外观主题 |
| `/lang [ru\|en\|zh\|auto]` | 界面语言:无参数 — 带翻译覆盖率的列表,带代码 — 立即切换,`auto` — 从 locale 取 |
| `/notify [on\|off]` | 终端失焦时的 toast(无参数 — 切换) |
| `/rawxml [on\|off]` | `⚙` 标签页里的入站 stanza 日志(无参数 — 切换) |
| `/config [example]` | 配置操作(不带参数 — 显示当前配置) |
| `/memory` | 进程内存报告 |
| `/help [主题]` | 命令与按键列表;带主题 — 针对一条命令或一个概念的长帮助页 |
| `/quit` | 退出 |

别名:`/h`、`/q`、`/o`(=`/open`)、`/who`(=`/occupants`)。

### 帮助:`/help`、`Tab`、`/help <主题>`

共 43 个主题:34 条命令加 9 个概念 — 后者留给不熟悉 XMPP 本身的人
(`jid`、`stanza`、`presence`、`roster`、`archive`、`file-transfer`、
`search-syntax`、`encryption`、`pep`)。`mam` 和 `muc` 两页形式上是命令页,
但按概念页写:服务器归档(XEP-0313)和群聊房间(XEP-0045)是什么,
先于这命令该怎么敲。

| 调用 | 发生什么 |
|---|---|
| `/help` | 命令与热键表 |
| `/help <主题>` | 单主题长页 — 带示例,打印进聊天时间线 |
| `/help ` 之后的 `Tab` | 浏览窗口:左侧主题列表,右侧页面预览;过滤器实时生效,`Enter` 把选中的主题续进输入 — 输入行留下 `/help <主题>` |
| `/help <主题> `(带尾随空格)之后的 `Tab` | 对 12 个有参数取值的命令(`mam`、`muc`、`roster`、`status`、`theme`、`lang`、`ox`、`bookmark`、`mood`、`notify`、`rawxml`、`config`)列表把主题换成参数取值,`Enter` 直接补出成品命令:`/mam history` |

帮助页故意打印进缓冲区而不是单独开屏:聊天时间线已经有按词折行、
`PageUp` / `PageDown` / `Home` / `End` / 滚轮、复制用 `/copy`、搜它用
`/search`。浏览窗口的预览里能看到页首;`… page continues — Enter prints it`
(… 页面未完 — Enter 打印全文)一行意味着页面比窗口长,只有 `Enter`
之后(也就是执行 `/help <主题>` 之后)才完整出现。省略号不是帮助被裁:
页面在它的文本结束处结束。

过滤器与其余补全一致 — 不区分大小写的子序列匹配,也就是 `fzf` 式:字母
之间可以有任意空隙,但字母顺序没得商量。所以 `/help arch` 之后的 `Tab`
既找到 `archive` 也找到 `mam`(主题描述里有 `archive` 一词),`xep-0313`
找到同一页归档导出主题,`hlp` 找到 `help` 主题。与请求开头、或分隔符后
字母开头吻合的匹配得分最好 — 列表就按这个排序。

`/muc` 前缀与裸写法是同一命令:房间内部用不着它(`/nick`、`/topic`、
`/occupants`、不带参数的 `/leave` 就作用于活动标签页的房间),它的用武之地
是把命令指派给另一个房间:`/muc leave room@conf.test`、`/muc occupants
other@conf.test`。裸 `/muc` 打印子命令列表,未知子命令点名拒绝。前缀后的
Tab 与裸写法后提示一致:`/muc ` 之后是子命令列表,`/muc join `
之后是房间。

### 选文件:路径上的 Tab

`/ft upload` 和 `/ft ibb` 取文件用同一个补全命令与地址的窗口 —
只是列表换成目录:

```
/ft upload <Tab>                 当前目录内容
/ft upload ~/sn<Tab>             家目录里以 `sn` 开头的
/ft upload ~/shots/s26<Tab>      `screenshot_2026.png`
```

目录排前并带斜杠标记,文件其后按字母序(直到敲下的过滤器按匹配得分重排)。
文件上 `Enter` 补出路径并关窗;目录上 `Enter` 展开它 — 也就是说下到
`~/Загрузки/2026` 需要多少层就按多少次 `Enter`。唯一候选直接补全、不开窗 —
目录此时会补上斜杠,下一个 `Tab` 展示里面的内容。

过滤器是子序列,与其余补全一致:字母之间可以有空隙,顺序不行。匹配的是
文件名而非路径:`/ft upload /tmp/2026/sho<Tab>` 会显示 `shop.png`,
但不显示躺在旁边、路径里恰好含「sho」的 `notes.txt`。隐藏文件沉默,直到
过滤器以点开头发头 — 也就是明确点了它们 — 那时平等展示。`~`
原样留在输入行里 — 展开由我们做,中间没有 shell。

选择器只认文件那一个槽位:`--jid` 和 `--mime` 之后 Tab 回到地址与类型
列表而不是文件;在消息文本里(「upload the file」)它也沉默 —
正文里的斜杠不是请你浏览目录。

---

## 热键

| 按键 | 动作 |
|---|---|
| `Enter` | 发送 / 执行命令 |
| `Tab` / `Shift+Tab` | 补全 JID/命令:唯一候选直接补全,选择窗只在候选多于一个时出现。候选多于可见行时(补全窗最大高度 9)— 列表可翻:`Up` / `Down` 步,`PageUp` / `PageDown` 页,`Home` / `End` 首 / 尾;光标始终留在可见区,标题补出窗口信息(`Complete (100/100 · 0-9)`)。窗口上方的滚轮翻的就是这个列表,不是窗口底下的聊天。`/help ` 之后同一窗口变成帮助浏览器:尺寸翻倍(最大 116×26),主题在左、其页面在右;`/help <主题> `(带尾随空格)之后列表把主题换成参数取值(见「帮助:`/help`、`Tab`、`/help <主题>`)。`/ft upload` 和 `/ft ibb` 的路径参数上方,同一窗口显示目录内容 — `Files (7/7)`,最大 100×18(见「选文件:路径上的 Tab」)。`/mam history`、`/mam more` 或 `/mam fillgaps `(带尾随空格)之后同一列表把联系人与房间混在一起给 — 那是归档命令的地址参数,房间与联系人平等(见「从服务器下载归档(MAM)」) |
| `Esc` | 切换焦点:输入 ↔ 花名册 |
| `Up` / `Down`(输入) | 输入历史;未发送的草稿被箭头藏起并归还,而不是擦掉。箭头到底是什么由 `ui.keys.up` / `ui.keys.down` 决定:`history`(默认)— 同一种闲逛,`chat` — 时间线逐行滚动,`caret` — 光标在草稿行间走,`buffer` — 标签页,`none` — 什么都不干。在关了 `mouse` 的 tmux 下,滚轮到客户端手里已变成箭头,所以把时间线指派给它比把手指教回来容易 |
| `Up` / `Down`(花名册) | 逐行移动 — 跨所有行,分组标题也是一行:可以站上去,以便折叠或展开(`Left` / `Right` / `Enter`,或点击) |
| `Enter`(花名册) | 打开与该联系人的聊天 |
| `Enter` / 点击(`☰ Hotlist` 标签页) | 打开该行点名的对话 |
| `Enter` / 点击(`? Strangers` 标签页) | 打开该行地址的聊天;对话者离开列表,攒下的消息从历史补进聊天 |
| `Home` / `End`(花名册) | 第一个 / 最后一个**联系人**;没有任何联系人可见时(全折叠或按 `F5` 隐藏了离线)— 第一 / 最后一行 |
| `F5` | 花名册:只显示在线者(再按 `F5` 全部显示)。任意焦点下可用。标题计数不撒谎:`(2/3)` — 「组里三人,一人暂时隐藏」 |
| `F6` | 花名册:一键折叠所有分组(再按 `F6` 全部展开) |
| `Left` / `Right` / `Enter`(光标在分组标题上) | 折叠 / 展开 / 切换分组 — 左键点击标题做的是同一件事。在联系人身上 `Enter` 照旧开聊天,从折叠标题出发的导航不受损 |
| `PageUp` / `PageDown` | 聊天按页滚动 — 按聊天面板高度;`PageUp` 顶到上边界时顺带加载归档下一页。补全窗口打开期间,这些键(连同 `Home` / `End`)翻它的列表且关闭窗口之外什么都不碰。手势是什么由 `ui.keys.page` 决定 — 与箭头同一批动作(`Ctrl+PageUp` / `Ctrl+PageDown` 始终是标签页,不受设置重指派) |
| `Ctrl+PageUp` / `Ctrl+PageDown` | 上一个 / 下一个缓冲区 |
| `Home` / `End` | 缓冲区开头 / 结尾;`Home` 顺带加载归档下一页,`End` — 时间线顶到天花板而库里还有没进屏的行时,从库里取最新行 |
| `Ctrl+F` | 缓冲区搜索(Esc 退出,Enter 下一命中) |
| `Alt+N` / `Alt+P` | 下一个 / 上一个缓冲区 |
| `Menu` / `F10` | 光标所在处的上下文菜单:选中的花名册联系人、选中的群成员(`Participants` 面板),焦点在输入框时 — 最新可见消息上方。条目与右键点击该对象完全相同(见「上下文菜单」) |
| `q`(输入为空) | 退出 |
| `Esc` | 关闭上下文菜单 |
| 滚轮 | 滚动花名册 / 聊天;补全窗口悬在屏幕上且光标在其内时 — 翻候选列表,窗口底下的聊天不动。**聊天上方滚轮永远滚时间线** — 无论焦点在哪:要看归档不必用 `Esc` 把焦点引走,草稿也不会被已发送内容顶掉。输入历史闲逛住在 `Ctrl+滚轮` 和箭头上。手势指派 — `ui.keys.wheel` 和 `ui.keys.ctrl_wheel`(动作与箭头同一批):`wheel = "history"` 把滚轮还给输入历史 — 那是给 tmux 的活口,没开 `mouse` 时滚轮本来就变成箭头 |
| 左键点击(联系人) | 打开聊天 |
| 左键点击(分组标题) | 折叠 / 展开分组 — 与光标在标题上按 `Left` / `Right` / `Enter` 相同。收件人此时不变:标题不是联系人 |
| 左键点击(群成员) | 与该成员开私聊:地址用服务器摊开的 `<item/jid>`(取裸的一半,好让投递离线也到、且对话续上已开着的往来);JID 被隐藏时 — `room/nick`,由服务向 nick 转发的消息(XEP-0045 §7.5)。点自己不打开对话 — 时间线里留 `→ <昵称> is yourself` |
| 右键 | 光标下的上下文菜单:花名册联系人、分组标题、群成员、时间线行。在时间线空白处、输入框或边框上菜单根本不开 — 那里没有条目(见「上下文菜单」) |

### 上下文菜单

菜单由一次命中测试生成 — 右键时落进光标的、`Menu` / `F10`
时光标站着的,所以键盘和鼠标给出相同条目。菜单里没有不可用条目:跟着拒绝
的条目比缺席更糟 — 它教人不相信任何条目。但适用而没成的条目当众拒绝:
时间线里落一行 `ℹ …`(或 `⚠ …`),沉默的「什么都没发生」不会让人少猜。

| 对象 | 条目 |
|---|---|
| 1-对-1 时间线行 | `Copy text`(正文,不带时间戳、发件人标签和 markdown)、`Copy raw`(原样打印的那行)、`Reply to <地址>`、`Quote`。链接上方追加 `Copy link` 和 `Open <主机>`,地址上方 `Copy JID` |
| 房间时间线行 | 同上,外加 `Mention @昵称`、`Search in room` 和 `Copy nick` — 但只在**别人的**行上方:在自己行上提及自己、搜索自己毫无意义,回复自己也无从回复(`Reply` 在自己话上指向房间,而不是你) |
| 花名册联系人 | `Open chat`、`Copy name`(名字与地址不同时)、`Copy JID`、`Close tab`(对话已打开时)、`Remove from roster…` |
| 分组标题 | `Collapse group` / `Expand group` — 唯一适用条目,分组不是收件人 |
| 群成员 | `Open chat`、`Mention @昵称`、`Search in room`、`Copy nick`,以及 `Copy JID` — 仅当服务器摊开了 JID:被隐藏的 nick 无从复制 |
| 词典不认识的词 | 列表底部追加 `Suggest fixes`(有候选时)和 `Add to dictionary` |

四个条目值得单说:

- **`Reply to …`** 把被点击行的作者设为收件人:房间里 —
  `room/nick`(XEP-0045 §7.5),1-对-1 — 若点在地址上则是被点的 JID,
  否则该行发送者,再往后才是缓冲区对话者。条目标签名不先知会收件人 —
  `Reply to @bob`、`Reply to the room`、`Reply to
  alice@example.org`。链接当不了收件人:2026-12-22 之前点 URL
  会让收件人变成 `https://…`,下一条消息死在 JID 解析上。
- **`Quote`** 把引文插成独立一行 — 前后各带换行,而输入框里已躺着的草稿
  原位保留、不被擦掉。
- **`Open <主机>`** 只在链接上方出现,签名里放的是主机而不是抽象的
  「浏览器」:人在选定之前就看到事情将去向何方。程序取
  `ui.mouse.url_open_cmd`,默认 `xdg-open`(macOS 上 `open`);启动失败
  不吞 — 时间线里 `⚠ Cannot open …`。
- **`Remove from roster…`** 不随点击删任何东西:这一删带走历史且不可逆。
  条目把 `/roster remove <jid>` 放进**空的**输入行,确认动作是人按下
  `Enter`(`→ Press Enter to remove …`)。点击已经武装了确认框(见
  `/roster`),所以这里的 Enter 是第二个动作而不是第三个:手敲同一命令要
  按两次。输入框里躺着草稿时,菜单回答 `ℹ Draft in the input — remove
  not staged` 且不碰文本 — 人写下的东西比一个菜单项贵。

菜单用 `Esc` 关(以及点击菜单外),选择用 `Up` / `Down` 和 `Enter`;
宽度跟最长的签名走(22 到 30 列),点击命中测试用的正是画边框的那个
矩形 — 条目最后几列不再「扑空」。

---

## 配置:需要知道的

所有分节的完整示例 — 客户端内 `/config example`,或文件
[`xmpp-tui.example.toml`](../xmpp-tui.example.toml)。主要分节:

### `[[account]]` — 账号

```toml
[[account]]
jid = "user@example.org"
password_command = ["secret-tool", "lookup", "xmpp-tui", "user@example.org"]
# nick = "mynick"              # 房间昵称(默认 — jid 的登录名)
# resource = "laptop"          # resource(省略时服务器自己指派)

  [account.network]
  # server = "xmpp.example.org"   # 强制服务器(跳过 SRV)
  # port = 5222
  # tls = "required"              # required | opportunistic | disabled

  [account.mam]
  enabled = true
  max_stanzas = 1000
  overlap_minutes = 30

  [account.openpgp]
  enabled = false
  auto_publish = false
```

### TLS:pin、TOFU 与信任锚

四件容易烫手的事:

- **信任以 JID 域名为键,不是连接地址。** 密钥 — `jid` 里的域名:
  `tls_pins` 表里的记录以它为键,rustls 也用同一域名核对证书里的名字
  (日志说实话:`TOFU: fingerprint stored under trust key <域名>`)。
  `network.server` 和 SRV 记录只改变 TCP 地址。实际后果:走代理 —
  证书必须签给账号的域名而不是代理名;同一个域名后面的两台不同后端、证书
  不同,客户端会当成证书更换(`mismatch`)。
- **`tls = "disabled"` 让 `tls_pins` 作废。** pin 分支(以及 TOFU)只在
  `required`/`opportunistic` 下接通:`disabled` 时证书根本不验证,非空的
  `tls_pins` 意味着零次校验,而不是严格模式。对这种组合客户端会用文字
  警告 — 「tls_pins configured but tls = "disabled"」。
- **HTTP Upload(XEP-0363)对同一批 pin 的理解更严:那里的 pin 是信任
  的根,不是系统根之上的附加层。** 对 upload 组件的 https 链接发 PUT
  能通过,只当指纹与 pin 吻合 — leaf 证书或所出示链条的任意证书皆可;
  名字、有效期、签名则按同一批出示的证书校验,系统存储完全不参与。因此
  upload 组件的私有 CA 不需要装到任何地方:一个 pin 就够。没有 pin 时
  PUT 像任何 HTTPS 客户端一样信任系统根。由此与 c2s 有不对称:那边链条
  必须从系统根长出,pin 只与 leaf 核对 — 对 CA 根的 pin 在 c2s 不生效,
  在 PUT 生效。
- **`tls_tofu = true` 且没有自己的 pin 时会问人。** 首次连接前客户端
  取指纹(单独一次试探连接)并等回答:`y` 接受,`n` 和 `Esc`
  拒绝,沉默 60 秒 — 也是拒绝。若同时给了 `tls_pins`,起作用的是
  pinning,TOFU 询问不出现:没的可问,清单已经是你的。

### SASL:哪些机制,以及为什么没有配置

机制选择顺序由客户端定,不是服务器:`SCRAM-SHA-256` →
`SCRAM-SHA-1` → `PLAIN` → `ANONYMOUS`(tokio-xmpp 6.0.0,
`client/login.rs:37-40`);服务器只能说一句「客户端有没有这个」。由此
两个有意识的限制,xmpp-tui 没有 `sasl.mechanisms` 配置:

- 降到 `PLAIN` 可能全凭服务器任性(TLS 之内密码反正加密传输,但防服务器
  冒充没了,也没有 channel binding);所以 `tls = "required"`
  不是风格装饰,而是 `PLAIN` 无害的前提;
- 服务器不advertise 别的时 `ANONYMOUS` 会被接受 — 对带密码的账号,
  这意味着「服务器不会放我们进来」,而不是「蒙一把」。

### `[ui]` — 外观

```toml
[ui]
roster_width = 26
theme = "edge"      # edge | dark | light
language = "auto"   # auto | ru | en | zh

  [ui.tab_bar]
  enabled = true

  [ui.mouse]
  enabled = true
  scroll_lines = 3
  right_click_menu = true
  # url_open_cmd = ["firefox", "--private-window"]

  [ui.keys]
  wheel = "chat"          # 时间线上方的滚轮:chat | history | buffer | caret | none
  ctrl_wheel = "history"  # 带 Ctrl 的滚轮
  page = "chat"           # PageUp / PageDown
  up = "history"          # ↑ (`caret` — 光标在草稿行间走)
  down = "history"        # ↓

  [ui.notifications]
  enabled = true         # false — 私书和房间都静音(运行中用 `/notify`)
  muc = "mentions"       # 房间里只应点名;"all" — 每一条
```

### `[secrets]` — 密码存储

```toml
[secrets]
store = "auto"       # auto | dbus | builtin | none
# builtin_master_command = ["secret-tool", "lookup", "xmpp-tui master"]
```

---

## 诊断

日志写到 `~/.local/state/xmpp-tui/xmpp-tui.log`。
级别:`--log-level debug` 或 `RUST_LOG=debug`。

```sh
# 实时盯日志
tail -f ~/.local/state/xmpp-tui/xmpp-tui.log

# 只看 MAM 流量
tail -f ~/.local/state/xmpp-tui/xmpp-tui.log | grep -E 'mam-|MAM |extract_mam|RequestMam'
```

如果嫌疑不在日志而在协议,`/rawxml on` 把每颗**入站** stanza
一行一条写进 `⚙` 标签页(`/rawxml off` 关闭,不带参数的 `/rawxml`
切换)。stanza 是在解析之后被重新序列化回 XML 的,所以那是 stanza 的内容,
不是与 socket 字节对字节的转储:transport 在解析器之前摘掉 `xmlns`,
它不会回来。出站 stanza 不过这个日志 — 它们的发送出口有好几个,装饰活
就得干好几遍。

最常见的问题:

| 症状 | 查什么 |
|---|---|
| 连不上 | 检查 `password_command` 和网络可达 |
| 历史不加载 | `account.mam.enabled = true`;日志里 `mam-*` — 若是 `type='form'`,需要 `Iq::Set`(已修复) |
| UI 卡 | tokio::select! 的旧 bug — 请构建 release,不要 debug |
| 看不到联系人 | `F5` 开着 — 不在线者被隐藏;分组标题的分母会提示这一点(`2/3`)。再按 `F5` 显示全部 |
| 补全窗只见长列表开头 | 有意如此:窗口 9 行,其余用 `Up` / `Down`、`PageUp` / `PageDown`、`Home` / `End` 和窗口上方滚轮翻页。标题不虚报窗口大小:`Complete (100/100 · 0-9)` — 一百个候选,开着第 0–9 行 |
| 花名册缩成一团 | 分组折叠了:`F6` 展开全部,标题上 `Right` / `Enter` 展开一个,左键点击标题也行。标题不会消失:折叠的组标 `▸`,展开的标 `≡`。若光标在折叠的花名册里「不走」— 那是 2026-12-21 之前的错误(箭头跳过标题),现在标题也在走 |
| 消息发不出去 | 检查 `/target` — 收件人必须是合法 JID |
| `Ctrl+C` 退不出客户端 | 用空行上的 `q` 或 `/quit` |

---

## 文件

| 文件 | 用途 |
|---|---|
| `~/.config/xmpp-tui/config.toml` | 配置(所有账号共用一份) |
| `~/.config/xmpp-tui/<jid>/history.db` | **账号的** SQLite 历史(FTS5,WAL)。`<jid>` 是 bare JID,例如 `sss@example.org`;每个账号自己的库 |
| `~/.config/xmpp-tui/<jid>/openpgp/` | 账号的 OpenPGP 密钥:`secret.key`、`public.key` |
| `~/.local/share/xmpp-tui/<jid>/socket` | 账号的控制套接字(若启用) |
| `~/.local/share/xmpp-tui/secrets.enc` | 内置密钥存储 — 共享,存放各主机密码 |
| `~/.local/share/xmpp-tui/dictionary.aff` | 拼写检查器的个人词典 — 共享 |
| `~/.local/state/xmpp-tui/xmpp-tui.log` | 日志文件(追加)— 共享 |
| `~/.config/xmpp-tui/history.db`(无 `<jid>`) | 旧的共享库:自 2026-12-22 客户端既不打开也不删除它。某个账号自己的库尚不存在时的首次运行,会往日志里留一条 `WARN` 提醒;可以手工迁移(`sqlite3` + `ATTACH`) |

---

## 另见

- [README.zh-CN.md](../README.zh-CN.md) — 概览与快速上手
- [docs/ARCHITECTURE.zh-CN.md](ARCHITECTURE.zh-CN.md) — 内部构造、真实按键与命令沿革
- [xmpp-tui.example.toml](../xmpp-tui.example.toml) — 全选项配置(俄文原文)
- [docs/design/OPTIONS.zh-CN.md](design/OPTIONS.zh-CN.md) — 每个键的详细解读
- [docs/design/CLIENT.zh-CN.md](design/CLIENT.zh-CN.md) — 架构札记
