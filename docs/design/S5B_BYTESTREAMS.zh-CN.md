> 语言:**简体中文** | [Русский](S5B_BYTESTREAMS.md)

# SOCKS5 Bytestreams(XEP-0065)进 `/ft` — 集成计划

状态:已实现并经实时验证 — П.33 在 Prosody(`p33-s5b-full`)和
ejabberd(`p33-s5b-ejabberd`)上都是 ВЕРДИКТ OK;结果与教训见下文 §6–7。参考:`research/xeps/xep-0065.xml`
(1.8.2,Stable)、`research/xeps/xep-0260.xml`(1.0.3,Stable — 用于下面的
对照)、slixmpp 1.17 `plugins/xep_0065/proxy.py`(interop 标杆,读过源码)。

## 1. 「服务器上的代理」是什么

`mod_proxy65`(Prosody)/ `mod_s5b_proxy`(ejabberd)— 服务器内置的
SOCKS5 组件(`proxy.<domain>`,Prosody:TCP 5000、UDP 5010)。XEP-0260
是 Jingle 的传输层(XEP-0166+0234+0260),我们不需要:没有 Jingle
协议栈。取纯 XEP-0065,架在已经做好的收文件能力(`/ft ibb`)之上。

## 2. 协议(严格按 XEP + 经活的配置验证)

### 2.1 发现代理(链条,与 slixmpp 相同)

1. 对域名发 `disco#items` → 服务列表(Prosody 的 items **不带**
   `features` 属性 — 没法按 feature 过滤)。
2. 对每个候选发 `disco#info`(上限 10)→ 找 identity
   `category='proxy', type='bytestreams'`(+ feature
   `.../bytestreams`)。
3. 对代理 JID 发 IQ-get
   `<query xmlns='http://jabber.org/protocol/bytestreams'/>` → 应答
   `<streamhost jid host port/>` — **网络地址只在这里出现**,不在 disco
   里(slixmpp `get_network_address`)。

### 2.2 DST.ADDR

`SHA1hex(SID + RequesterJID + TargetJID)` — 带 resource 的完整 JID,以服务器
看到的模样(XMP 串;我们所有仿真里都是小写;Prosody 自己会归一化)。测试
向量:
- sha1("abc") = a9993e364706816aba3e25717850c26c9cd0d89d
- sha1("sid1requester@example.com/foo" + "target@example.org/bar") =
  416781edf1ae50bad01cb8509ba35b43952bc345(§7 MUC 示例,同一个函数)。

### 2.3 发送(我们是 Requester)

1. `/ft s5b <file> [@jid]`:文件由连接侧读取(read_capped,限额与 IBB
   相同),代理取自缓存(或 `/ft s5b-proxy` 覆盖)。
2. 向对端发 IQ-set:`<query xmlns sid='s5b-N-...'><streamhost
   jid='proxy.localhost' host='127.0.0.1'
   port='5000'/></query>`(不带 `mode` — tcp 是默认;slixmpp 也不发
   mode)。
3. IQ-result **只在对手建立好 SOCKS 连接之后才到**(slixmpp 先等连接再
   应答)。应答里带 `<streamhost-used jid/>`。
4. 对 host:port 发起 SOCKS5:问候 `05 01 00` → 期待 `05 00`;CONNECT
   `05 01 00 03 28 <40 个 ASCII hex 字符的 SHA1> 00 00`(0x28=40:FQDN =
   哈希的 hex 表示,**不是** 20 个裸字节;slixmpp:
   `digest.hexdigest().encode()`)→ 期待 `05 00 ...`(ATYP=BND.PORT:
   05 00 00 03 <FQDN 长度> <端口>;代理**必须**回客户的
   DST.ADDR/DST.PORT — §6.7)。DST.PORT=0。
5. 同一条 socket 上 — IQ-set
   `<query sid><activate>peer-full-jid</activate></query>`
   (不走 XMPP 流!)。IQ-result/错误的应答按 socket **内部**的 id
   匹配(minidom)。这之后才有文件字节流;关闭 socket = 对端 EOF。

### 2.4 接收(我们是 Target)

1. 入站 IQ-set/query/bytestreams(在 handle_ft_iq 里先于其他分支路由)。
2. 过滤器:**接收默认关闭**(同 IBB):
   `FT_S5B_ACCEPT=1|to|jids` — 否则拒绝
   `<error type='modify'><not-acceptable/></error>`。
3. 哈希 `sha1(sid + iq.from + iq.to)`,对每个 streamhost
   连接+CONNECT(第一个成功的)**在应答之前**;然后 IQ-result
   `<query sid><streamhost-used jid/></query>`。
4. 激活由 Requester 经 socket 做 — 与我们无关。activate 之后代理开闸放
   字节:读到 EOF,写进 `$FT_S5B_INBOX`(默认 `~/Downloads/s5b/`,继承
   IBB;仿真里走 env),限额 max_file_size。任一侧关闭时代理撕断两侧 —
   EOF = 接收结束。

### 2.5 错误(矩阵)

| 位置 | 情况 | 动作 |
|---|---|---|
| 没有代理 | disco 什么都没给 | `S5bProxyNotFound`,提示 `/ft s5b-proxy` |
| 代理地址不可达 | TCP/CONNREFUSED | `S5bFailed{step:socks}`(断线假设 — 同 upload:不复用) |
| SOCKS 握手 | 不是 `05 00` | `S5bFailed{step:socks-handshake}` |
| activate | IQ-error(`not-authorized`=哈希不符,`not-allowed`=只有一端,`item-not-found`=from 不对) | `S5bFailed{step:activate, error}` — 条件文本取自 stanza |
| 超时 | 连接 10 秒、activate 15 秒、空闲 60 秒(proxy65 `stream_timeout`=30 — 服务器比我们快,没问题) | `S5bFailed{step:timeout}` |

## 3. 代码位置(按 IBB/upload 的样板)

- `src/xep_0065.rs`(新,纯函数):`dest_hash`、`socks_greeting`、
  `socks_connect_frame`、`parse_socks_reply`、`build_offer_xml`、
  `build_activate_xml`、`build_result_xml(streamhost_used)`、`error_xml`
  复用;`is_s5b_service(identity)`、`parse_streamhost_query`、
  `parse_streamhost_used`、`s5b_route`(纯状态机:offer 过滤器、pending、
  计数器)、`new_s5b_sid`(`s5b-<n>-<hex8>`)。
- `FtState` += `s5b_proxies: HashMap<jid,(host,port)>`、`s5b_proxy:
  Option<(host,port,jid)>`(+ override)、`s5b_probe_*`、`s5b_pending`、
  `s5b_active: usize`、`s5b_recv_in_flight: usize`。
- Socket:`S5B_SESSIONS: Lazy<Registry<SidKey, SocketHolder>>`(样板
  UPLOAD_CONNECTIONS/PEP_REQUESTS)。任务持有者攥着 socket;取消 —
  drop/shutdown(防连接泄漏,§8.4.1 — 必须关闭)。
- `FtEvent` += S5bProxyDiscovered/NotFound/DiscoveryFailed、S5bOfferSent、
  S5bPairing、S5bActivated、S5bSent、S5bFailed{step,error}、S5bRecvStarted、
  S5bRecvComplete。
- 命令:`/ft s5b <file> [@jid]`、`/ft s5b-proxy [<jid>|auto]`、
  `/ft status` += 代理 + 活动会话。
- Disco:`probe_s5b_service(iq)`(info-identity)+ `probe_s5b_host(iq)`
  (query 应答)进 handle_ft_iq 的 ft 分支;items 候选不做 feature 过滤。
- rAF 层:在 `poll()` 里按 ft 步骤的样板插入 S5B 路由步骤
  (已完成的任务/状态机信号 → 事件)。

## 4. 仿真

台子:Prosody **开着 proxy65**(已启用:`proxy65_interfaces={{
address='127.0.0.1'}}`,ACL open — 仅限本地台;端口 5000 LISTEN)。
peer.py:`s5b` 模式(slixmpp xep_0065:accept+接收进文件 /
发起+发送带 sha1 哈希)。drive.sh:`raw:<file>`(把帧/文件的字节转储进
文件)和 `cap:<file> <игла>`(把 pane 抓进文件)— grep 层面验证 SHA1、
阈值、尾部、「05 00」。场景 `p33-ft-s5b.txt`:
1. 代理发现 → 帧里出现 streamhost 127.0.0.1:5000;
2. TUI→peer:offer(capture:query/sid/streamhost 模板),proxy65 处的
   SOCKS 帧(grep SID+发送者+接收者的 SHA1 哈希 — 期望哈希在场景里算好),
   经 socket 的 activate(grep id='s5bact-N'),对端磁盘上的文件 +
   sha256 吻合;
3. peer→TUI:peer 发起,TUI 接收(FT_S5B_ACCEPT=to),inbox 文件 +
   sha256,限额阈值(`FT_MAX_FILE_SIZE` — 超限 → СБРОШЕН,
   哈希文件不得创建);
4. 坏代理:`/ft s5b-proxy dead:1` → SocksConnectFailed,然后 `auto`
   → 恢复;接收过滤器拒绝(accept=off)→ 对端拿到 not-acceptable;
   `/ft status` 的 S5B 行;
5. 邻居:同一趟里的 ibb/upload/OX 流量 — 零个 ERROR 帧、
   零个未关闭的 S5B socket(`ss -tn` 前后对比)。

## 5. 步骤(每一步的仪式:测试 → 代码 → 构建 → 适用的仿真 → 提交)

| 步骤 | 内容 | 证据 |
|---|---|---|
| Ш0 | 本计划 + FILE_TRANSFER.md 里「0260 = 外部代理」的错误说法修正 | docs 提交 |
| Ш1 | xep_0065.rs:哈希(2 个向量)、帧(部分缓冲、垃圾)、XML 构建/解析、s5b_route(offer/pairing/activate/fail/计数器) | 单元测试 + `cargo test --lib` 绿 |
| Ш2 | socket 注册表、initiator/responder 任务、activate 读取器、FtEvent+dispatch+poll 插入、disco 链条、命令+status | 单元测试(route/过滤器)+ 构建 |
| Ш3 | peer.py s5b + drive.sh raw/cap + 活 proxy65 上的 p33-ft-s5b | 跑批 ВЕРДИКТ OK |
| Ш4 | 全量仿真所有用例(第 4 节全部案例,p30/p31/p32 回归)+ README/FILE_TRANSFER/DEVELOPMENT | 终轮跑批 OK + 文档 |

信任边界:接收默认关闭;大小限额与 IBB 共享;文件进单独的 inbox 目录;
socket 对手不参与 TLS pinning(本地代理,其内部流量不加密 — XEP §8
坦承没有 E2E;README 里的免责说明是义务);代理 override 按地址校验
(无斜杠/空格),JID 走 JidRef。

## 6. 实现结果(Ш0–Ш4)

已实现并经活跑批验证(Prosody 13.0.8,`mod_proxy65 :5100`,
`s5b-smoke` + `p33-s5b-full` ВЕРДИКТ OK;单元测试 1958):`/ft s5b`、
`/ft s5b-proxy [<jid>|auto]`、disco 找代理、带 `FT_S5B_ACCEPT`
策略的 responder(默认 — 拒绝)与 inbox `FT_S5B_INBOX`
(`s5b-<sid>.bin`)、`/ft status`、与 IBB 共享的限额、`s5b_enabled`。

计划没料到的 — 活跑批的三课,记下来好让下一个不用再找一遍:

1. **`<activate/>` 走 XMPP 流,不走 SOCKS socket。** XEP §6.7.5
   关于 socket 的说法没人实现:Prosody 13 在 CONNECT 之后挂起 socket,
   从上面什么都不读;slixmpp 经 `iq.send()` 发 activate。我们也这么干,
   id `s5bact-<sid>`。
2. **Prosody 靠同一个 DST.ADDR 上的**两个** CONNECT 帧配对两条
   socket**(它把第一个叫 `.target`,第二个叫 `.initiator`),而
   `activate` 只在第二个 CONNECT 已到手时才通过。被追上
   的 initiator 竞态给出诚实的 `not-allowed`「sender was not connected to
   the proxy」— 这不是拒绝,是握手竞态:activate 每 3 秒重发一次,在 15 秒
   之内(id 不变 — 路由读前缀,代理不排重应答)。target 对 offer 的应答
   (result)在其 SOCKS 握手**之后**才发。
3. **对别人 offer 的应答必须带 `to`**:不带地址的客户端 result,Prosody
   哪也不投递 — 它找一个能配上的出站请求,找不到,然后把 station
   默默丢掉。

台子的长尾:`mod_proxy65` 是组件,offer 却发往用户的 bare-JID,而用户没有
bytestreams ns 的处理器 — 台上由 `research/sim/mod_s5b_relay.lua`
牵线(实战客户端寻址到 resource,所以生产环境不需要这种模块)。

信任边界(重申,它写进 README):S5B 流量**没有端到端加密** —
代理组件中继字节、读得到它们;TLS 守的是到服务器的跳,不是穿过服务器。
机密文件 — 靠文件自身加密(gpg/age),不是靠传输层。

## 7. 第二台服务器 — ejabberd 26.09(`p33-s5b-ejabberd`,ВЕРДИКТ OK)

针对 ejabberd 重跑完整的第 4 节,揭开了 prosody 跑批会永远藏起来的服务器
差异:

1. **ejabberd 不把 bare-IQ 路由到用户的会话。** `ejabberd_sm`
   把裸 JID 的 `type=set|get` station 交给 `gen_iq_handler`;后者在 ETS
   里按 namespace 找处理器,找不到(`bytestreams`、`jabber:x:ibb` —
   不归它)并回答 `service-unavailable`「No module is handling this
   query」。offer 和 `<open/>` **根本**到不了对端。Prosody 把 bare
   广播给所有 resource — 所以原版第 4 节用裸地址能通过。在客户端治,
   而且治得对:`App::transfer_target` 把裸 JID 从 presence 缓存细化为
   最新的活 resource(完整收件人不动,没有已知 resource 时保留裸地址)。
   XEP-0065 §2.3 本就是这么设想的 — 活的收件人永远是完整地址。
2. **DST.ADDR 只在一种 JID 写法下对得上。** 服务器用会话的完整 JID 给
   出站 station 署名;§6.7 的哈希三方都按服务器署名计算 —
   `from=tester@localhost/sim`、`to=.../s5b`,而跑批的哈希
   针正拿真 SOCKS 帧验证这一点。
3. **台子事务:**`mod_proxy65` 26.09 — 模块的内联选项(`host/name/ip/
   port/access`),没有单独的 request_handlers 块;`proxy.localhost`
   域不列进 `disco#items` — 台上的裸对端回落到规范的
   `proxy.<domain>`(客户端自己的 disco 路径本来就通)。客户端的 resource
   钉死在 `sim-ejabberd.toml`(`resource = "sim"`):对端必须预先知道
   offer 的目标,而没有 pin 的话 resource 得由服务器给。

同一趟跑批顺带确认了邻居的服务器无关性:IBB 走完整收件人、HTTP
Upload(第 3 节在 ejabberd:裸文件名于 `create_slot`,PUT 201 上台子的
CA)和 OX/PEP(第 34 节)都活在 ejabberd 上而无需客户端改动 —
除了第 1 点的解析器,它在 Prosody 上同样有用。
