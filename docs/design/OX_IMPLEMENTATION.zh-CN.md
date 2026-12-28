> 语言:**简体中文** | [Русский](OX_IMPLEMENTATION.md)

# OX(XMPP 的 OpenPGP,XEP-0373)— 实现计划

> 这里的第 1–5 条已拆解完毕;文件名自那以后搬了家
> (`src/openpgp.rs` → `src/xep_0373.rs`、`src/tui.rs` → `src/ui/`、
> `src/xmpp.rs` → `src/xmpp/`)。正文加密与别人密钥的存储在
> [`OX_ENCRYPTION_PLAN.zh-CN.md`](OX_ENCRYPTION_PLAN.zh-CN.md) 里另有展开。
>
> **状态(2026-12-28):本文件是历史计划书,`/ox` 已完整实现。**
> 现在的子命令(`parse_ox_sub`,`src/app/commands.rs`):`status`、
> `publish`、`fingerprint`、`keys`、`help`、`fetch <jid>`、`key <jid>`、
> `import <文件> [jid]` 与 `import --secret [--force] <文件>`、
> `export [jid] <文件>` 与 `export --self|--secret <文件>`、`trust <jid>`、
> `forget <jid>`、`republish <jid>`、`encrypt off|auto|always [jid]` /
> `encrypt reset <jid>`。以 gpg 格式导出/导入密钥 — 自己的和别人的,
> 连私钥也不客气 — 随提交 `82f05f4` 落地,掩护场景 `p36-ox-keyring`。
> 双向 signcrypt 与 TOFU 见 `OX_ENCRYPTION_PLAN.zh-CN.md`。下面「现在没有
> /ox 命令」之类的话写的都是计划落笔那天。

## 当前状态

已实现:
- `src/openpgp.rs` — Ed25519+X25519 密钥生成、detached 签名/验签、
  公钥 PEP 通知的解析、`<openpgp>` payload 的构建
- `src/xmpp.rs` — 连接时的 OX 初始化(若 `enabled=true`)、经 PEP
  自动发布密钥、出站签名(`send_message` → `body_message`)、入站验签
  (检查 OX payload)、`HashMap<BareJid, String>` 密钥缓存
- `src/tui.rs` — `OxSignature` 和 `OxStatus` 事件的处理、状态栏的 🔑
  显示、状态行「🔑 nick signed」/「⚠ OX signature INVALID」

需要继续做的:

### 1. TUI 命令 `/ox`

现在没有任何从 TUI 管理 OX 的命令。用户不能:
- 看到自己的指纹(fingerprint)
- 强制发布密钥
- 查看哪些联系人已有缓存的密钥
- 了解 OX 状态(是否开启、密钥是否已生成)

**方案:**
```
/ox                        → 简短状态(on/off、fpr、缓存里 N 个密钥)
/ox status                 → 完整状态
/ox publish                → 经 PEP 发布密钥(XmppCommand::PublishOxKey)
/ox fingerprint            → 显示自己的指纹
/ox key [jid]              → 显示联系人的缓存密钥(或全部密钥)
```

实现:
- 在 `handle_command`(tui.rs)里加 `"/ox"` 分支
- 使用 `app.ox_active` 和新的 `app.ox_fingerprint: Option<String>`
- `publish` — 发送 `XmppCommand::PublishOxKey`
- `key` — 密钥数量存进 `App`,经事件从 TUI 获取
  (新的 `XmppEvent::OxKeyCacheSize(usize)`)
- 加进 `COMMAND_HELP`

### 2. 消息上的签名可视指示

现在消息的 OX 状态以单独一行输出进状态缓冲:
「🔑 alice signed (OX v4: A1B2…)」。聊天里的消息本身毫无标记。
状态行和消息会在滚动时分手。

**方案:**
- 在缓冲的 `Line` 或 `Message` 层存 `signed: Option<bool>`
- `push_message` 接受可选的签名标志
- 绘制时在已签名消息正文前显示 `🔑 `,在签名无效的消息前显示
  `⚠ `

**改动:**
- `Buffer::push_message` 和 `push_line` — 扩展签名
- `XmppEvent::OwnMessage` 和 `XmppEvent::Message` — 携带 OX 标志
- 在 tui.rs 的 `handle_event` — 把 OX 状态转记进消息

### 3. 从 TUI 查看密钥缓存

`ox_key_cache` 现在是个黑盒。用户不知道哪些联系人已经有密钥。

**方案:**
- 每次缓存扩充时发新事件
  `XmppEvent::OxKeyCached { jid: String, fingerprint: String }`
- `App.ox_cached_keys: Vec<(String, String)>` 用于存储
- `/ox keys` 或不带 JID 的 `/ox key` — 显示全部
- `/ox key <jid>` — 显示指定的那个

### 4. 测试

**openpgp.rs 层**(已有约 12 个测试):
- ✅ 密钥生成
- ✅ 持久性
- ✅ sign + verify
- ✅ 用错误数据 verify
- ✅ build_ox_element + extract_ox_payload
- ✅ fingerprint
- ✅ PEP 通知解析
- ✅ fpr 不吻合的 PEP 通知

**xmpp.rs 层**(需补充):
- ❌ 带 `ox_sig` 的 `body_message` — 验证 OX payload 已嵌入
- ❌ groupchat 里带 `ox_sig` 的 `body_message` — OX payload 保持
   在(签名不依赖类型)
- ❌ `send_message`(无网络)— 验证签名被创建并被嵌入
  (经 mock/隔离)
- ❌ 完整循环:`sign → build_ox_element → extract_ox_payload →
   verify`
- ❌ PEP 通知 → 缓存 → 验签(带真签名)

**tui.rs 层**(需补充):
- ❌ `/ox status` — 检查输出
- ❌ `/ox publish` — 检查 `PublishOxKey` 的发送
- ❌ `/ox fingerprint` — 检查输出

### 5. 架构重构

- 抽出统一的 `OxState` 结构:`ox_manager`、`ox_key_cache`、
  `ox_enabled`。现在它们作为参数散着传给 `handle_event`。
- 消除重复:`ox_key_cache` 的大小在两个地方检查
- 给 TUI 的 `OxKeyCacheSize` 事件 — 在缓存每次变化时加入事件流

## 实现顺序

1. **TUI `/ox` 命令** — 最显眼的 UX 空洞
2. **逐消息的 OX 指示** — 把签名整合进消息流
3. **从 TUI 看密钥缓存** — 查看与事件
4. **测试** — 覆盖所有层
5. **架构重构** — OxState,清理参数

每一步都是带测试的独立提交。
