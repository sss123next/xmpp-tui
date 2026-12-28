> 语言:**简体中文** | [Русский](OX_ENCRYPTION_PLAN.md)

# OX:加密(XEP-0373)与密钥管理 — 计划

> 状态(2026-12-27):步骤 1–9 已完成,sim 场景 П.31/П.32
> 绿色(`research/sim/artifacts/p31`、`.../p32`),结果见
> [`../../research/cve-xmpp/fix-plan.md`](../../research/cve-xmpp/fix-plan.md)
> 的 Ш31。与计划的偏差:重启检查从步骤 8 挪进独立的 П.32 场景(一趟跑批一次
> 检查而不是两次);仿真跑的是 debug 二进制 — 恰恰在它上面 rPGP 磨掉了
> 栈(aa22955),release 编译干净,但台子没在它上面复现过;计划之外还加了
> `/ox republish` 及其西里尔别名 `/ox перетри`。

旧计划 [`OX_IMPLEMENTATION.zh-CN.md`](OX_IMPLEMENTATION.zh-CN.md) 讲的是签名、
`/ox` 与指示 — 它已关闭,与加密无关。这里是下半篇的计划:消息正文的
end-to-end 加密,以及离了它这一切都无用的东西 — 别人密钥的存储。

## 当前状态(按代码核对,不按 README)

已有(`src/xep_0373.rs`、`src/xmpp/ox.rs`、`src/xmpp/mod.rs`):

- `OxManager`:Ed25519 + X25519 子密钥生成,`secret.key`/`public.key`
  位于 `<XDG_CONFIG_HOME>/xmpp-tui/<jid>/openpgp/`(经
  `secret::private_dir`/`tighten_private` 得
  0700/0600),正文的 detached 签名、`verify`、`fingerprint`、
  `fingerprint_of_armored`;
- `OxState`:`enabled` + 管理器 +
  `key_cache: HashMap<BareJid, String>`;
- PEP:自己密钥的发布(`publish_ox_key`,节点
  `urn:xmpp:openpgp:0:public-keys:<fpr>`)以及别人**通知**的接收
  (`cache_pep_key`、`XmppEvent::OxKeyCached`);
- 出站签名(`send_message` → `body_message` →
  `build_ox_element`)、入站验签(`check_ox_signature`)、
  `OxSignature`/`OxStatus` 事件;
- `/ox status|publish|fingerprint|key [jid]`。

没有:

1. **加密。** README 对此直说(:11-13、:67-68)— 我们不撒谎,
   但也不假装这是设计如此。
2. **别人密钥的持久化。** `key_cache` 活在连接的内存里:重启后对话者
   「没有密钥」,已签名的入站默默不经验证(debug 里的 `"key not
   cached"`),加密无从谈起。
3. **TOFU。** `cache_pep_key` 执行
   `key_cache.insert(bare, armored)`:PEP 里的密钥重发**默默覆盖**
   旧的 — 现成的 MITM 剧本,只是换上了「密钥更新了」的马甲。
4. **请求别人的密钥。** 我们只会抓 PEP 的 push 通知,而它只发给订阅者;
   手动取对话者的密钥(`disco#items` + `items`)做不到 —
   而没有这个,第一次接触就没东西可加密。
5. **导入/导出、吊销、遗忘密钥。**

## 格式:在写代码之前钉死的免责

规范(`research/xeps/xep-0373.txt`,§3):
`<openpgp xmlns='urn:xmpp:openpgp:0'>` 承载 **base64 的二进制
OpenPGP 消息**(禁止 ASCII Armor),其内部躺着 OpenPGP content
element — `<signcrypt/>` / `<crypt/>` / `<sign/>` 带
`<payload/>`;`signcrypt` 必须既签名又加密,且 **SHOULD
也加密给自己**。

我们的代码在签名上已经偏离了规范:`build_ox_element` 把 base64 放进
`<payload>` 子节点(规范要求的是 `<openpgp/>` 的文本内容),而签名的数据是
正文的裸字节,不是 XML content element。加密做在**同一个
画像**里,好让同一个客户端不出两种互不兼容的容器:

```
<message to='...' type='chat'>
  <body>This message is OpenPGP-encrypted.</body>          <!-- 占位符,不是正文 -->
  <openpgp xmlns='urn:xmpp:openpgp:0'><payload>BASE64</payload></openpgp>
</message>
```

其中 `BASE64` = base64(二进制 OpenPGP 消息
`signcrypt(原始 UTF-8 文本)`),加密到收件人的 encryption subkey
**以及自己的**(规范 SHOULD),用我们的 primary 签名。

- **地址绑定。** 规范用 content element 的 `from`/`to` 属性做这件事。
  我们这里扮演同一角色的是:把签名者指纹与按 stanza `from`
  地址缓存的密钥对账(TOFU,步骤 4):与对话者密钥不符的签名标 ⚠。
- **`<body/>` 里的占位符** — 如同 XEP-0384 的
  `<body>This message is OMEMO encrypted</body>`:文本不外泄,MAM
  和不懂 OX 的客户端显示一句明白话而不是空气泡,仿真里的 `wait-line:`
  也有针可扎。
- **靠第一个 OpenPGP 包的标签区分签名与密文**(RFC 4880 §4.2:2 =
  Signature;1/3/17/18 =
  PKESK/SKESK/SEIPD/AEAD),而不是「试试解密、看报什么错」:否则来自
  密钥已在缓存中的对话者的已加密正文,会从 `check_ox_signature`
  拿到虚假的 `⚠ OX signature INVALID`。
- **历史。** `history.db` 里存解密后的文本 — 如今整个本地日志本来就是
  明文。这是决定,不是疏忽:磁盘不加密,「数据库里的加密」会是虚假的保护;
  写进 README(步骤 7)。
- **仅 1-对-1。** MUC 的 OX(XEP-0373 §5.3,房间共享密钥)是
  另一摊工作;进房间的还是签名,照旧。

## 步骤 1.`OxManager` 里的 `encrypt` / `decrypt`

**测试**(`src/xep_0373.rs`,mod tests):
`test_encrypt_decrypt_round_trip`(tempdir 里两个管理器:Alice 用
Bob 的密钥加密 → Bob 解密,文本吻合,`signer_fingerprint` == Alice
的指纹,签名 OK)、`test_encrypt_to_self_is_readable`(Alice
读得懂自己的)、`test_decrypt_with_wrong_key_fails`、
`test_tampered_ciphertext_fails`、`test_utf8_emoji_and_empty_body`、
`test_signature_from_unknown_key_is_flagged`。

**代码**:`pgp::composed::MessageBuilder`(已验证的 API
0.21:`from_bytes` → `.sign(&**secret, Password::empty(),
HashAlgorithm::Sha256)` → `.seipd_v1(&mut rng,
SymmetricKeyAlgorithm::AES128)` → `.encrypt_to_key(&mut rng,
&pub.public_subkeys[0])` → `.to_vec(&mut rng)`)以及
`Message::from_bytes(&blob)?.decrypt(&Password::empty(),
secret)?` → `as_data_string()` → `.verify(&pub_key)?`。

```rust
pub struct OxDecrypted { pub text: String, pub signer: Option<String>, pub signature_ok: bool }
pub fn encrypt(&self, recipient_armor: &str, text: &str) -> Result<Vec<u8>, ...>
pub fn decrypt(&self, blob: &[u8], sender_armor: Option<&str>) -> Result<OxDecrypted, ...>
```

**构建**:`CARGO_TARGET_DIR=/tmp/xmpp-tui-target nix develop --command
cargo test --lib xep_0373`。
**提交**:`feat(ox): signcrypt — шифрование тела и дешифровка с
проверкой подписанта`。

## 步骤 2. 容器分类器与入站回路

**测试**:对步骤 1 的真块跑 `ox_payload_kind`(签名 vs 密文 vs 垃圾 vs
空);对 `ox_incoming(...)` 的单元测试 — 纯辅助函数 `(<openpgp>-块,
正文, 密钥缓存, 管理器) → (显示, 状态, 标记)`,
战斗路径和测试都调它;单独的测试 — 密文**不**制造
`OxSignature { valid: false }`。

**代码**:`fn ox_payload_kind(bytes: &[u8]) -> OxPayloadKind`(Signature
/ Encrypted / Unknown — 按 RFC 4880 §4.2 解包头);解密 —
**在**发布 UI 事件**之前**,就在提取 `body` 的地方(`src/xmpp/mod.rs`,
约 :2500-2570 一带),而不是在 `check_ox_signature`
里:信息流不该来得及显示 base64。成功时 `body` = 明文 + 🔑/🔒
标记;失败时 — 占位符留在原地,状态缓冲进 `⚠ OpenPGP: не расшифровано
(нет нужного ключа)`。`check_ox_signature` 对 `Encrypted`
不再检查任何东西(签名已在 `decrypt` 内部验过)。carbon 的
`<forwarded/>`(XEP-0280)— 同一条路,只要内层
走过同一个提取器。

**检查**:整个 `cargo test --lib`。
**提交**:`feat(ox): входящие <openpgp> разбираются на подпись и
шифротекст`。

## 步骤 3. 出站回路与开关

**测试**:带加密容器的 `body_message`(base64 解得动,`<body/>` =
占位符而非文本);`Always` 模式而收件人没有密钥时**不发**
(对决策辅助函数 `ox_encrypt_plan(...)` 的单元测试),`Auto` — 明文发送
并且每个联系人只警告一次。

**代码**:`[account.openpgp] encrypt = "off" | "auto" |
"always"`(`OxConfig` 在 `deny_unknown_fields` 之下 —
字段显式添加,默认 `off`,好让客户端更新不会自行打开加密);
`send_message` 在开启模式的 1-对-1 里加密正文并放占位符;`groupchat` —
只有签名。`Always` 的拒绝 — `OxEncryptRefused { jid }`
事件进状态缓冲,不是悄悄明文。

**提交**:`feat(ox): шифрование исходящих 1-на-1 + encrypt =
off/auto/always`。

## 步骤 4. 别人密钥的存储与 TOFU

**测试**(tempdir):armor + `contacts.json` 的保存/加载;重启
(同一目录上新建 `KeyStore`)看得见密钥;密钥被换 —
`KeyStore::record` 返回 `Changed`,旧密钥**被保住**,
新的没能替换它;`trust` 接受新的;`forget` 两个都删;权限 —
0700/0600(经 `metadata().permissions()` 的测试,
`src/secret.rs` 里有样板)。

**代码**:`src/xmpp/ox.rs` → 挨着 `OxState` 的 `KeyStore`:
`<config>/<jid>/openpgp/keys/<FPR>.asc` +
`.../openpgp/contacts.json`
(`{jid, fingerprint, first_seen, last_seen, trust, mode}`);启动时加载,
PEP 通知和导入时写入;`key_cache` 保留为
`BareJid → fingerprint` 索引。TOFU:对话者的新指纹不覆盖旧的,而是抬起
`XmppEvent::OxKeyChanged { jid, old, new }`
并在 `/ox trust <jid>` 之前禁止加密。

**提交**:`feat(ox): ключи собеседников на диске + TOFU вместо
молчаливой подмены`。

## 步骤 5. PEP:按需取出对话者的密钥

**测试**:从预制 stanza 解析 `disco#items`(节点
`urn:xmpp:openpgp:0:public-keys:<fpr>`)和 `pubsub#items`(item id =
fpr,`<openpgp><public-key>` armor);
`extract_pep_public_key` 已经检查节点名里的指纹 — 测试不吻合
在这里同样被拒;出站 IQ 的构建。

**代码**:`XmppCommand::FetchOxKeys(Jid)` — 对 bare JID 的
`disco#items` → 按节点 `items` → `KeyStore::record`;由
`/ox fetch <jid>` 调用,并在没有密钥时(`Auto`/`Always`)首次加密前
自动调用。拒绝原因(没有 disco、items 为空、错误)— 进状态缓冲,
不进 `debug!`。

**提交**:`feat(ox): PEP-запрос чужих ключей (disco#items + items)`。

## 步骤 6. 命令、状态、帮助

`/ox`(`src/app/commands.rs`、`COMMAND_HELP`、
`src/help.rs` 的不变量):

```
/ox                          状态:模式、自己的指纹、N 个密钥、🔒/🔑 计数
/ox status                   同样的东西展开版
/ox fingerprint              自己的指纹全量
/ox publish                  把密钥发布进 PEP
/ox fetch <jid>              经 PEP 取对话者的密钥
/ox keys                     列表:jid、…fpr、首次所见、信任
/ox key <jid>                对话者的 armor 密钥(用于带外核对)
/ox import <файл> [jid]      导入公钥(0600,fpr 校验)
/ox export [jid] <файл>      把 armor 存进磁盘
/ox trust <jid>              用新指纹替换旧的
/ox forget <jid>             从存储里删掉对话者的密钥
/ox encrypt <режим> [jid]    加密模式:账号的或单个联系人的
```

外加:信息流里已加密消息旁的 🔒,签名的 🔑/⚠(照旧),`/status`
里的模式行。修改 `docs/USAGE.md`(命令表 + OX 一节)和
`xmpp-tui.example.toml`(`encrypt = "off"` 带注释)。

**测试**:子命令解析与错误消息(纯辅助函数的单元测试),帮助的不变量
(`/help ox` 打印的 `Usage:` 与 `COMMAND_HELP` 逐字一致 —
`src/help.rs` 的测试有此要求)。
**提交**:`feat(ox): управление ключами из TUI (/ox
fetch|import|export|trust|forget|encrypt)`。

## 步骤 7. README 与诚实的免责

撤掉「没有加密」(:11-13、:67-68),描述容器格式与对 XEP-0373
的偏离(容器、占位符、经 TOFU 的地址绑定),说清仍然没有的东西(MUC
加密、OMEMO、私钥口令、交叉签名/信任网),以及磁盘上的历史以明文保存。
**提交**:`docs: README — шифрование XEP-0373 подключено, оговорки
профиля`。

## 步骤 8. Prosody 上的 E2E 仿真(与独立实现的 interop)

台子 `$S = /home/sss/git/.xmpp-srv`(Prosody 13,PEP
开箱即用),第二个账号 `peer@localhost`,系统里有 `gpg`。对端 —
`research/sim/peer.py`(slixmpp,`send_raw`)的新模式
`--mode openpgp`:

1. 在独立 `GNUPGHOME` 里生成 `peer@localhost` 的密钥(`gpg --batch
   --quick-generatekey`,无口令),把 armor 发布进自己的 PEP
   (`pubsub` `create` + `publish` 到
   `urn:xmpp:openpgp:0:public-keys:<fpr>`);
2. 等客户端带 `<openpgp>` 的消息,base64 解码,**用 `gpg`
   解密**并把明文打进产物 — 这就是我们的密文能被独立实现读懂的证据;
3. 从我们的 PEP 取出我们的公钥(`disco#items` + `items`),
   `gpg --encrypt --sign` 并发给我们密文 — 客户端必须显示明文和正确的签名。

场景 `research/sim/scenarios/p31-ox-encrypt.txt`:`/ox publish` →
`/ox fetch peer@localhost` → `/ox key peer@localhost` → `/encrypt
always`(或 `/ox encrypt always`)→ 标记消息 → 对面板里对端的解密文本
`wait-line:` → `check:` 检查:(а)
对端产物里有明文,(б) **我们 stanza 的明文部分没有明文**(对对端产物
grep:base64 之外不得有标记),(в) 日志里没有 `⚠ OX signature
INVALID`,(г) 客户端重启后对话者的密钥还在(面板产物里的 `/ox
keys`)— 这同时是步骤 4 的检查。产物 —
`research/sim/artifacts/p31/`(+ `README.md`、`verdict.txt`),
`git add` 前做秘密扫描。
**提交**:`test(sim): p31 — E2E-шифрование OpenPGP против gpg-пира
на Prosody`。

## 步骤 9. 最终检查

`CARGO_TARGET_DIR=/tmp/xmpp-tui-target nix develop --command cargo test
--lib`(全绿,含帮助不变量)、按项目规则的 `cargo clippy`、为台子重编
release、逐行重读仿真的 `check:` 行裁决。
`research/cve-xmpp/fix-plan.md` 里的 Ш31 一节。
**提交**:`docs(plan): Ш31 — итог по шифрованию и управлению
ключами`。

## 顺序

步骤 1→9 严格串行;每一步都是测试、代码、构建、(步骤 8 还有仿真)、
提交。步骤 2 和 3 不可换位:没有解密,加密的自家消息连我自己都看不见,
而「改造前」的台子会以错误的理由显得坏掉。
