> 语言:**简体中文** | [Русский](FILE_TRANSFER.md)

# File Transfer — 实现计划

> **状态 2026-12-28。** 下面的计划描述了两种机制,并且已被两者完整执行。
> 第三种传输 — SOCKS5 Bytestreams(XEP-0065)出现得更晚,没有写进本文档:
> 它的计划与集成过程在
> [`S5B_BYTESTREAMS.zh-CN.md`](S5B_BYTESTREAMS.zh-CN.md)。传输方式的选择 —
> `/ft upload` / `/ft s5b` / `/ft ibb`
> ([`../USAGE.zh-CN.md`](../USAGE.zh-CN.md))。

## 总览

两种机制:

1. **HTTP Upload(XEP-0363,v1.2.0,2025-06-17,Stable)** — 主要的、
   现代的,经外部 HTTP 服务器。把文件传进组件 → 拿到 GET 链接 → 发进
   聊天或发在外面。

2. **In-Band Bytestreams(XEP-0047,v2.0.0,Draft)** — 当没有 upload
   组件时的 P2P 后备。在 IQ stanza 内部按 Base64 分块传输,每块带确认。

另外有考虑、但第一版实现**不纳入**:
- Jingle File Transfer(XEP-0234)— 复杂,需要 S5B/ICE。
- Jingle IBB Transport(XEP-0261)— 作为 jingle 传输的 IBB(没有
  jingle 就不需要)。

已更新(XEP-0065 已接入):**SOCKS5 Bytestreams(XEP-0065)** 作为
`/ft s5b` 实现 — 代理是服务器端组件(`mod_proxy65`/`mod_s5b_proxy`),
不是「外部的」(关于 XEP-0260 的旧措辞不准确:0260 是 Jingle 的 S5B
传输,它仍然不做)。细节:`S5B_BYTESTREAMS.md`。

---

## 1. HTTP Upload(XEP-0363)

### 1.1. 协议

```
[Client]                    [Upload Service]           [HTTP Server]
    │                              │                        │
    │── IQ-get (slot request) ────→│                        │
    │   <request filename size    │                        │
    │          content-type/>      │                        │
    │                              │── (аллоцирует URL) ──→│
    │← IQ-result (slot) ──────────│                        │
    │   <slot>                                              │
    │     <put url='…'/>                                    │
    │     <get url='…'/>                                    │
    │   </slot>                                             │
    │                              │                        │
    │── HTTP PUT (file body) ──────────────────────────────→│
    │   Content-Type: <mime>                                │
    │   (плюс <header>-ы из slot)                           │
    │← HTTP 200/201 ───────────────────────────────────────│
    │                              │                        │
    │── <message> body=get URL ──→│ (собеседнику)
```

### 1.2. Service Discovery

连接时(或第一次 `/upload` 时)寻找 HTTP Upload 服务。规范 —
XEP-0363 §3:服务**只**在 `disco#info` 里声明
`urn:xmpp:http:upload:0` 特性;`disco#items` 里可能根本没有它(服务器
「SHOULD include any known entities」,不是 MUST)。

发现(`upload_route` 状态机):
1. 如果 `[account.upload].service` 显式给出 — 探测它的 `disco#info`
   (用户的手不保证指定 JID 上住着 upload)。
2. 否则对**服务器的域名**(不是账号的 bare JID — 那里服务器返回的是
   用户自己的 items)做 `disco#items`,并给候选排序:声明了
   `store`/`file` → 名字含 `upload` → 典型的 `upload.<server>` 和
   `file.upload.<server>` → 其余。
3. 逐个探测 `disco#info`(不超过 `MAX_UPLOAD_PROBES` — XEP-0030 §6.2
   反对请求风暴)。应答了特性 `urn:xmpp:http:upload:0` 的即服务;也从那里
   取 extended data(XEP-0128)里的 `max-file-size` — 用于请求槽位之前的
   客户端侧校验。
4. 单个候选拒绝不终结搜索;失败在「再没别人可问」时才宣布,并说出最后的
   原因。
5. 任何完结的失败都解除 `discovery_in_flight` — 否则下一个 `/upload`
   会认为搜索仍在进行而默默什么都不做。

应答与拒绝带着同一个 id 到来(RFC 6120 §8.3.1),所以路由数的是
`iq_route`,不是 `iq_id` 前缀:后者只在 `Iq::Result` 上读得到,而
`<iq type='error' id='disco-items-3'>` 就进不了任何分支 — 搜索会永远
「在飞行中」。

### 1.3. Slot Request — IQ stanza

请求槽位之前先给文件称重 — 按 `metadata()`,不按内容
(`upload_size_verdict`)。两个限额里取更紧的那个生效:组件声明的
`max_file_size`(客户端从 discovery 记住,§1.2)和我们本地的
`[account.upload] max_size`(默认 50 MiB,0 = 无本地边界)。文件更大 —
拒绝,并且一个字节都没读、槽位没请求。从前顺序相反:整份读完,然后事后
才提醒 50 MiB — 提醒撞上的总是已被占住的内存、已经发出的槽位请求,而它
拦住的恰好什么都不是。拒绝必须说出两个数字并指明是谁的限额撞上了:组件
的边界从配置里抬不起来,在别人限额撞上时建议「把 max_size 调大」——
纯属骗人。

按 XML 串构造(MAM、roster 已在用的模式):

```rust
let slot_xml = format!(
    r#"<request xmlns='urn:xmpp:http:upload:0'
        filename='{}' size='{}' content-type='{}'/>"#,
    percent_encode(&filename), file_size, mime_type,
);
let slot_iq = Iq::assemble(
    IqHeader { from: None, to: Some(upload_service.clone()), id: format!("upload-{n}") },
    IqPayload::Get(slot_xml.parse::<minidom::Element>()?),
);
client.send_stanza(slot_iq.into()).await?;
```

### 1.4. Slot Response — 解析

在 `handle_event`(`Iq::Result` 分支):

```rust
if el.is("slot", ns::HTTP_UPLOAD) {
    let put_url = el.children()
        .find(|c| c.is("put", ns::HTTP_UPLOAD))
        .and_then(|p| p.attr("url"));
    let get_url = el.children()
        .find(|c| c.is("get", ns::HTTP_UPLOAD))
        .and_then(|g| g.attr("url"));
    let headers: Vec<(String, String)> = el.children()
        .find(|c| c.is("put", ns::HTTP_UPLOAD))
        .map(|p| p.children()
            .filter(|h| h.is("header", ns::HTTP_UPLOAD))
            .filter_map(|h| Some((h.attr("name")?.to_string(), h.text())))
            .collect())
        .unwrap_or_default();
    // → XmppEvent::UploadSlot { put_url, get_url, headers }
}
```

### 1.5. HTTP PUT — 上传文件

`reqwest` — 但不是「对应答里任意地址 PUT」:

```rust
let target = xep_0363::slot_target(&slot.put_url)?;  // адрес проверен до отправки
let client = reqwest::Client::builder()
    .redirect(reqwest::redirect::Policy::none())     // 307 сохраняет метод и тело
    .build()?;
let mut req = client.put(target).body(data).header(CONTENT_TYPE, mime_type);
for (name, value) in put_headers(&slot.headers) {    // только Authorization/Cookie/Expires
    req = req.header(name, value);
}
```

**槽位地址是信任边界**(`slot_target`)。我们取槽位的组件,不等于我们
愿意把文件交给的对象:`put` URL 来自服务器,可以指向任何地方,而 PUT
与链接不同,还驮着请求体。规则:`https` — 任意主机;`http` — 仅
loopback(实验台、本地组件、不出机器的 `.localhost` 名字);其他协议
(`file:`、`ftp:` …)— 拒绝;保留地址 — `169.254.0.0/16`(云元数据
代理)、`0.0.0.0/8`、`fe80::/10` — 即使 `https` 也拒绝,因为把带文件
体的 PUT 发到 `169.254.169.254` 不是上传,而是钓角色 token 的手法。

没有重定向(`Policy::none()`)是同一个理由:307 和 308 保留方法与请求体,
所以一个用重定向作答的槽位会把文件 — 连槽位头(`Authorization`、
`Cookie`)一起— 转发到我们没检查没选择的地址。对 3xx 的拒绝要向用户
用一个词解释而不是空串:重定向没有 body,「HTTP 307: 」会是全部诊断。

单独的陷阱 — 空 authority:`Url::parse("https:///put/a.png")` 不拒绝,
而把地址展开成 `https://put/a.png`,路径的第一段成了主机。也就是说
`<put url="https:///…"/>` 不是「PUT 到虚空」,而是「PUT 到一个随机选中的
域」,因此检查必须做在原始字符串上、解析之前。第二个小坑:IPv6
解析器给出带方括号的形式(`[::1]`),而 `IpAddr::from_str`
不接受它们 — 不摘方括号的话,link-local 地址会以「不是地址」身份通过,
只按协议名检查。

**DNS rebinding** 仍未关闭:`https://upload.example.org/…`
通过协议与地址检查,而解析发生在那之后,第二次 DNS 应答可能指向
`169.254.169.254`。治法是绑定解析(仿 `tls_pins`
的针,用在 TLS),它保持为一个**已知的洞**,而不是「已关闭」。

### 1.6. 把链接发进聊天

上传成功后 — 发带 GET URL 的 `<message>`(在 body 里),或使用
Out-of-Band Data(XEP-0066)—
`<x xmlns='jabber:x:oob'><url>…</url></x>`。
也可以干脆把 URL 插进消息正文。

### 1.7. 错误处理

原因取自解析后的 `StanzaError`(`slot_error_from_stanza`):
来自导线的 `Iq::Error.payload` 要么是我们请求的回声要么什么都没有(RFC
6120 §8.3.1:服务器「MAY include」,接收方「MUST NOT rely on
this」),所以传输手里没有原始的 `<error/>`,而按元素解析是一段
**永远不会触发**的代码。

- `file-too-large`(XEP-0363 §6):`<not-acceptable/>` 带
  `<file-too-large xmlns='urn:xmpp:http:upload:0'/>` +
  `<max-file-size>` — 应用层条件由解析器放进
  `StanzaError::other`。向用户显示最大尺寸。
- `retry`(配额):`<resource-constraint/>` 带
  `<retry stamp='…'/>`。显示「请在 <时间> 之后重试」。
- `not-allowed` / `forbidden`:「没有上传权限」。
- disco#items 被拒(没有 XEP-0363 的服务器答
  `service-unavailable`)或所有候选都被拒 →
  `UploadServiceDiscoveryFailed` 带最后原因。
- 槽位请求被拒 → `UploadSlotFailed`;等待中的槽位**总是**被解除,
  否则它将永远留在 `pending_slots`。
- HTTP PUT:原因取自整条 `source()`
  链(reqwest 的 Display 是「error sending request」,罪魁在更深处),
  截到 200 字符并冠上文件名:`id=upload-0` 对人什么也不说。
- TLS:upload 客户端信任与 XMPP 连接相同的根证书
  (`rustls-tls-native-roots`)— 否则用自建 CA 的服务器会以一句不可理喻的
  发送失败拒绝我们。

---

## 2. In-Band Bytestreams(XEP-0047)

### 2.1. 协议

```
[Initiator]                    [Responder]
    │                              │
    │── IQ-set <open sid='…'      │
    │         block-size='4096'    │
    │         stanza='iq'/> ─────→│
    │← IQ-result ─────────────────│
    │                              │
    │── IQ-set <data seq=0 ──────→│
    │         sid='…'>base64</>    │
    │← IQ-result ─────────────────│
    │   ... (seq 1..N)             │
    │                              │
    │── IQ-set <close sid='…'/> ─→│
    │← IQ-result ─────────────────│
```

### 2.2. IBB 会话状态

```rust
struct IbbSession {
    sid: String,
    peer: Jid,
    block_size: u16,
    seq: u16,            // следующий номер для отправки
    expected_seq: u16,   // следующий номер для приёма
    buffer: Vec<u8>,     // накопленные данные (на принимающей стороне)
    state: IbbState,
}

enum IbbState {
    Open,
    Data,
    Closed,
}
```

### 2.3. IQ stanza 的解析

`xmpp-parsers` 已含类型:
- `xmpp_parsers::ibb::Open` (block_size, sid, stanza)
- `xmpp_parsers::ibb::Data` (seq, sid, data: Vec<u8>)
- `xmpp_parsers::ibb::Close` (sid)
- `xmpp_parsers::ibb::StreamId` (newtype String)
- `xmpp_parsers::ibb::Stanza` (Iq=default, Message)

它们都实现 `IqSetPayload`。在 `handle_event` 里解析:

```rust
use xmpp_parsers::ibb::{Open, Data, Close};

// В Stanza::Iq → Iq::Set:
if let Ok(open) = Open::try_from(payload.clone()) {
    // Новый IBB-запрос от собеседника
    // Отвечаем IQ-result, создаём IbbSession
}
if let Ok(data) = Data::try_from(payload.clone()) {
    // Данные: проверяем sid и seq, накапливаем
    // Отвечаем IQ-result
}
if let Ok(close) = Close::try_from(payload.clone()) {
    // Закрытие сессии
    // Отвечаем IQ-result, собираем file_data
}
```

### 2.4. xmpp.rs 里的控制流

对入站会话存一个 `HashMap<String, IbbSession>`(sid →
会话)。对出站 — 单独的追踪器(对端的 HashMap
或同一个表带 `direction: Direction` 字段)。

收齐所有块后(IBB 会话已关闭)— 组装 `Vec<u8>`,如果是入站文件,
保存它或显示链接。

**重要**:seq 是 u16,经 65535 → 0 的回绕不意味着会话结束。
关闭只由 `<close/>` 判定。

### 2.5. 块大小

取自 `[account.upload].ibb_block_size` — 由 `xep_0363::ibb_start`
裁决,它决定是否放行传输(`ibb_enabled`)并把文件与 `ibb_max_size`
核对。命令层不问尺寸的事:`FtCommand::IbbSend` 不携带尺寸,UI
不可能与配置分家。

默认 Base64 之前 4096 字节(XEP-0047 §5)。Base64 之后:每块约 5461
字符(4096 * 4/3 ≈ 5461)。每块最多 65535 字节原始数据(XEP-0047
§2.1);配置里它是 `u16`,所以上沿由类型兜住。零不算块大小 —
Rust 里 `chunks(0)` 会 panic,因此 0 表示推荐的 4096。

---

## 3. 架构 — 新模块 `src/ft.rs`

创建 `src/ft.rs`,含:

```rust
//! File Transfer — HTTP Upload (XEP-0363) & In-Band Bytestreams (XEP-0047).

mod http_upload;   // пулы: slot request, HTTP PUT, disco
mod ibb;           // пулы: open/data/close, seq, буферы
mod types;         // общие типы (UploadSlot, IbbSession, FileTransferEvent)

pub use types::*;
```

或更简单 — 头几版实现就一个 `src/ft.rs`,以后再拆。

### 3.1. 公开类型

```rust
/// Результат слота HTTP Upload.
#[derive(Debug, Clone)]
pub struct UploadSlot {
    pub put_url: String,
    pub get_url: String,
    pub headers: Vec<(String, String)>,
}

/// События файлообмена для XmppEvent.
#[derive(Debug)]
pub enum FtEvent {
    UploadSlotReady { id: String, slot: UploadSlot },
    UploadFailed { id: String, error: String },
    IbbSessionOpened { sid: String, from: Jid },
    IbbData { sid: String, seq: u16, data: Vec<u8> },
    IbbSessionClosed { sid: String, data: Vec<u8> },
    IbbSessionFailed { sid: String, error: String },
}

/// Команды файлообмена для XmppCommand.
#[derive(Debug)]
pub enum FtCommand {
    RequestSlot { filename: String, file_size: u64, mime_type: String },
    UploadFile { slot_id: String, data: Vec<u8>, get_url: String, peer: Jid },
    IbbSend { peer: Jid, data: Vec<u8>, filename: String },
}
```

### 3.2. 与 xmpp.rs 的集成

XmppCommand 里的新 enum:
```rust
pub enum XmppCommand {
    // ... существующие
    FileTransfer(FtCommand),
}
```

XmppEvent 里的新 enum:
```rust
pub enum XmppEvent {
    // ... существующие
    FileTransfer(FtEvent),
}
```

在 `handle_event` 里加分支:
```rust
// После обработки MAM/ростера/букмарков — перед пробросом в TUI:
if let Some(ft_event) = handle_ft_iq(&other, &mut ft_state).await {
    let _ = event_tx.send(XmppEvent::FileTransfer(ft_event));
    return true; // не пробрасываем как Iq-событие
}
```

在命令循环里:
```rust
Some(XmppCommand::FileTransfer(cmd)) => {
    handle_ft_command(cmd, &mut client, &mut ft_state, event_tx).await;
}
```

### 3.3. FT 状态

```rust
pub struct FtState {
    /// HTTP Upload: pending slot requests (id → FileTransferCommand)
    pending_slots: HashMap<String, PendingUpload>,
    /// IBB: активные сессии (sid → IbbSession)
    ibb_sessions: HashMap<String, IbbSession>,
    /// IBB: запросы, ожидающие ответа
    pending_ibb_opens: HashMap<String, PendingIbbOpen>,
}

pub struct PendingUpload {
    pub filename: String,
    pub file_size: u64,
    pub mime_type: String,
    pub data: Vec<u8>,
    pub peer: Option<Jid>, // None = просто получить ссылку
}

pub struct PendingIbbOpen {
    pub peer: Jid,
    pub data: Vec<u8>,
    pub filename: String,
}
```

---

## 4. 配置

添加 `[account.upload]` 段:

```toml
[account.upload]
# HTTP Upload service JID. Если не задан — ищем через disco#items.
# service = "upload.montague.tld"
# In-Band Bytestreams (XEP-0047) — включены по умолчанию: /ibb работает без
# всякого конфига, поэтому и ключ по умолчанию true.
ibb_enabled = true
# Block-size для IBB (1-65535, по умолчанию 4096; 0 вернёт 4096).
# ibb_block_size = 4096
# Максимальный размер файла для IBB (байт, по умолчанию 10 MiB; 0 — без лимита).
# ibb_max_size = 10485760  # 10 MiB
# Кап /upload (байт, по умолчанию 50 MiB; 0 — локальной границы нет). Проверяется
# по metadata() до чтения файла; если компонент объявил max_file_size меньше,
# действует он (§1.3).
# max_size = 52428800  # 50 MiB
```

在 `AccountConfig` 里:
```rust
#[serde(default)]
pub upload: UploadConfig,
```

---

## 5. UI — 命令与集成

### 5.1. 命令

| 命令 | 实参 | 动作 |
|---------|-----------|----------|
| `/upload` | `<file> [-m MIME] [-t JID]` | 经 HTTP Upload 上传文件。把拿到的 GET 链接发进当前 / 指定聊天。 |
| `/ibb` | `<file> [--jid JID]` | 经 IBB(P2P)发送文件。收件人 — 打开的对话,除非另有指定。 |
| `/ft-status` | — | 显示活动传输的状态。 |

### 5.2. 命令处理器(tui.rs)

在 `handle_command` 里加分支:

```rust
"/upload" if !args.is_empty() => {
    // Парсим аргументы: путь + опции
    // Читаем файл, определяем MIME
    // Шлём FtCommand::RequestSlot
    // Показываем "→ Requesting upload slot..."
}
"/ibb" if !args.is_empty() => {
    // Парсим: <jid> <file>
    // Читаем файл, шлём FtCommand::IbbSend
    // Показываем "→ Starting IBB transfer..."
}
```

### 5.3. Tab-completion

在 `COMMANDS`(completion.rs)里加 `"upload"`、`"ibb"`、
`"ft-status"`。

实际结果:独立的 `COMMANDS` 已不存在 — Tab
补全来自 `COMMAND_HELP` 的列表连别名,所以没有帮助页的命令在 Tab
里根本不会出现。文件名不必手敲:在路径实参上方,同一个补全窗口显示目录内容
(`src/filepick.rs`,见 [`../USAGE.zh-CN.md`](../USAGE.zh-CN.md)
的「选择文件:路径上方的 Tab」)。

### 5.4. 进度显示

`XmppEvent::FileTransfer` 事件在 `run_loop`(tui.rs
里的主事件循环)处理,或经状态缓冲:

- `FileTransfer(FtEvent::UploadSlotReady { id, slot })` → 读文件,
  做 HTTP PUT,显示状态。
- `FileTransfer(FtEvent::UploadFailed { error })` → "⚠ Upload failed:
  {error}"。
- `FileTransfer(FtEvent::IbbSessionOpened { sid, from, block_size })`
  → "📁 IBB: сессия {sid} с {from} открыта"。该事件属于出站侧,只在
  我们的 `<open/>` 收到 IQ-result 时发出(XEP-0047 §5):发出去的
  `<open/>` 还不是打开的会话,对话者有权答 `<error/>`,那时到来的是带
  拒绝文本的 `IbbSessionFailed`。
- `FileTransfer(FtEvent::IbbSessionClosed { sid, data })` → "📁 IBB:
  сессия {sid} завершена, {len(data)} байт получено"。
- `FileTransfer(FtEvent::IbbData { sid, seq, .. })` → 只进 debug 日志。

进度用状态缓冲里的简单消息:"📤 Uploading {filename}… (42%)" —
每块更新一次。

进度条可选,第一版实现 — 就是消息。

### 5.5. 接收 IBB 文件

通报接收的不是 `IbbSessionOpened`(它属于出站侧):入站的
`<open/>` 由第一个 `IbbData` 显形,而完成的传输由带累积数据的
`IbbSessionClosed` 显形。向用户在状态缓冲里提示:"📁 Входящий файл от
{from} (sid={sid})"。`IbbSessionClosed` 之后 — 提议保存。保存到
`$XDG_DOWNLOADS/xmpp-tui/{filename}`,没有对话框(第一版)。

---

## 6. 依赖(Cargo.toml)

```toml
# HTTP клиент для HTTP Upload (XEP-0363)
reqwest = { version = "0.12", default-features = false, features = ["rustls-tls"] }

# Определение MIME-типа по расширению
mime_guess = "2"

# Или через мультипарт, если reqwest не справится напрямую с PUT body
# tokio-util = "0.7"  # для streaming, если файлы большие
```

注:`xmpp-parsers` 已含 IBB 类型,不需要额外的解析器。

---

## 7. 实现计划 — 阶段

### Phase 1:HTTP Upload — 基础(discovery + slot + PUT + 发链接)

1. **Cargo.toml**:加 `reqwest`、`mime_guess`。
2. **src/ft.rs**:带 `FtState`、`UploadSlot`、类型与集成的模块。
3. **config.rs**:`UploadConfig`(service jid、enabled)。
4. **xmpp.rs**:
   - `Event::Online` 时 → 对服务器 disco#info
     找上传组件(若没显式指定)。
   - 新的 `XmppCommand::FileTransfer(FtCommand::RequestSlot)`。
   - 处理带 `<slot>` 的 IQ-result。
   - 新的 `XmppEvent::FileTransfer(FtEvent::UploadSlotReady)`。
5. **tui.rs**:
   - `/upload` 命令。
   - `UploadSlotReady` 的处理:`reqwest::Client::put().body().send()`。
   - PUT 成功后把 GET URL 发进聊天。
6. **completion.rs**:在 COMMANDS 里加 `"upload"`。

### Phase 2:In-Band Bytestreams(XEP-0047)— 出站

1. **ft.rs**:IbbSession、seq 管理、分块。
2. **xmpp.rs**:
   - `XmppCommand::FileTransfer(FtCommand::IbbSend)`。
   - 构造 `IBB Open` → 解析应答 → Data 块 → Close。
   - 处理 `Iq::Get` 以支持入站 IBB(并行)。
3. **tui.rs**:`/ibb` 命令。
4. **completion.rs**:`"ibb"`。

### Phase 3:IBB — 入站 + 保存

1. **xmpp.rs**:处理入站 `Ibb::Open`、`Ibb::Data`、`Ibb::Close`。
2. **ft.rs**:从块里累积数据、校验 seq。
3. **tui.rs**:入站通知、自动保存。
4. out-of-order seq 时发送错误。

### Phase 4:改进

- 进度条 / 活动传输状态(`/ft-status`、指示器)。
- 取消传输。
- 经 `Out-of-Band Data`(XEP-0066)传文件,作为 body
  里裸 URL 的替代。
- 按文件大小与服务可用性自动选 HTTP Upload / IBB。
- 重连时恢复 IBB 会话(经 Stream Management)。
- 重连之间缓存 upload 组件。
- 大文件以流式累积接收(代替内存里的 `Vec<u8>`)。

---

## 8. 重要技术细节

### 8.1. 槽位请求的 ID

用与 xmpp.rs 相同的 PING_COUNTER 计数器(AtomicU64):
```rust
let id = format!("upload-{}", PING_COUNTER.fetch_add(1, Ordering::Relaxed));
```
按 `id` 把回调挂在 `FtState.pending_slots` 上。

### 8.2. PUT 头的值

服务器应答里 `<header>` 的头 — 对 PUT 请求是必带的。
`reqwest::RequestBuilder::header()` 接受 `HeaderValue`,它校验
ASCII 兼容性。空值或坏值通不过 — 返回错误,不做 PUT。

### 8.3. Content-Type 与 PUT

HTTP Upload 服务器要求 PUT 带 Content-Type,它可能与槽位请求里传的不同。
服务器在 GET URL 处返回 `Content-Type`,通常与请求里相同。

### 8.4. 大文件

> 10 MiB 的文件最好不要整份读进内存。用
> `reqwest::Body::wrap(reader)` 做 streaming。第一版实现 — 朴素的
> `Vec<u8>`。

**现实。** 没有流式:文件整份读进
`Vec<u8>`。但截断线画在读之前 — 见 §1.3:尺寸取自
`metadata()`,超出两个限额中更紧者(我们的上限和组件的
`max_file_size`)的文件根本不读。「读了、但提醒一下」的警告已从代码里删
掉:它什么也没拦住。

### 8.5. IBB seq 回绕

seq 是 u16,经 65535 → 0 回绕。这不是会话结束。关闭的唯一方式是
`<close/>`。检查 `seq != expected_seq` → 带错误关闭。

### 8.6. IBB 会话标识

造 UUID v4,或用 `PING_COUNTER`:
```rust
let sid = format!("ibb-{}", PING_COUNTER.fetch_add(1, Ordering::Relaxed));
```

### 8.7. IBB 超时

如果打开会话后 > 30 秒没有数据到来 — 按超时关闭会话。

---

## 9. 需要改动的文件

| 文件 | 做什么 |
|------|-----------|
| `Cargo.toml` | 加 `reqwest`、`mime_guess` |
| `src/lib.rs` | `pub mod ft;` |
| `src/ft.rs` | 新模块(整个 FT 逻辑) |
| `src/config.rs` | `UploadConfig` + `AccountConfig` 里的字段 |
| `src/xmpp.rs` | `XmppCommand::FileTransfer`、`XmppEvent::FileTransfer`、循环里的 `FtState`、IQ 处理 |
| `src/tui.rs` | `/upload`、`/ibb`、`/ft-status` 命令,FtEvent 处理 |
| `src/completion.rs` | COMMANDS 里的 `"upload"`、`"ibb"`、`"ft-status"` |
| `xmpp-tui.example.toml` | `[account.upload]` 段 |
| `README.md` | 提及文件传输(可选) |

---

## 10. 测试

- **单元测试**在 `ft.rs`:按 block-size
  分块、seq 回绕、slot 应答的解析。
- **集成测试**:检查 HTTP Upload slot IQ
  构造正确(xmpp.rs 里的 XML 构造测试)。
- **服务器 mock**:用 `wiremock` 检查 PUT 请求与 disco。
- **IBB sequence**:对 seq 回绕的正确处理、对 out-of-order 的测试。

实地测试:在带 `mod_http_upload` 模块的 ejabberd/Prosody 上。
