> 语言:**简体中文** | [Русский](REFACTORING.md)

# 重构:模块结构

## 目标

把巨石文件(`tui.rs` 约 15k 行、`xmpp.rs` 约 5.6k 行)拆成 ≤2k
行的主题模块,为可测试性引入 trait,按协议编号重命名 XEP 文件。

---

## 最终结构

```
src/
├── main.rs                 (~200) — 只有 CLI 入口
├── lib.rs                  (~200) — xdg_dir, EnvGuard, pub mod
│
├── app/                    (~1800) — 应用状态
│   ├── mod.rs              App struct, constructor, event loop
│   ├── commands.rs         /slash dispatch
│   └── scroll.rs           scroll_chat, try_auto_load_more, load_history_*
│
├── ui/                     (~2500) — 渲染
│   ├── mod.rs              screen_layout, render()
│   ├── chat.rs             chat area, message formatting
│   ├── roster.rs           roster panel
│   ├── tab_bar.rs          tab bar
│   ├── input.rs            input + status line
│   ├── context_menu.rs     menu rendering + actions
│   └── mouse.rs            mouse handler
│
├── event/                  (~1800) — XMPP 事件处理
│   ├── mod.rs              handle_xmpp_event dispatch
│   ├── message.rs          Message / OwnMessage / RoomMessage
│   ├── presence.rs         Presence / OxSignature / ChatState
│   └── mam.rs              MamFinished / SessionDone / Bookmarks
│
├── xmpp/                   (~3000) — XMPP 协议
│   ├── mod.rs              XmppEvent, XmppCommand, spawn, connection loop
│   ├── message.rs          Stanza::Message → store, carbons, MUC
│   ├── xep_0313.rs         MAM: mam_start, request_mam, extract_mam_forwarded
│   ├── ox.rs               OxState, cache_pep_key, OX helpers
│   └── util.rs             bare_key, extract_delay, parse_xep0082_stamp
│
├── xep_0363.rs             HTTP File Upload + IBB(原 ft.rs)
├── xep_0373.rs             OpenPGP for XMPP(原 openpgp.rs)
├── xep_0384.rs             OMEMO(原 omemo.rs)
├── xep_0402.rs             PEP Bookmarks(原 bookmarks.rs)
│
├── buffer.rs               Buffer, BufferManager
├── history.rs              HistoryStore trait, History (SQLite), MockHistory
├── mam.rs                  MamEngine(纯状态机,无 XMPP 请求)
├── config.rs               UiConfig, MamConfig, NetworkConfig …
├── theme.rs
├── terminal.rs
├── spell.rs
├── completion.rs
├── control.rs              Unix socket
├── secret.rs               Credential store (GPG/builtin)
└── tofu.rs                 TLS pinning(原 tls_pin.rs)
```

> **2026-12-28 的实际情况** — 与上面的树不完全一致:重构发生了,但不是逐格
> 照搬。现状:`app/` = {mod, commands, event, notify, scroll} — 事件活在
> `app/event.rs`,独立模块 `event/` 没有;`ui/` 没拆 — 里面只有一个 `mod.rs`
> (聊天、花名册、tab 栏、输入、上下文菜单和鼠标都住在那儿);`src/tui.rs`
> 留作给测试用的 re-export 垫片(`pub use crate::app::*`);`xmpp/` =
> {mod, util, ox} — MAM 留在 `src/xep_0313.rs`,`xmpp/message.rs` 没有。XEP
> 改名已兑现(0363/0373/0384/0402,`tls_pin.rs` → `tofu.rs`),此后名单又长了
> 四个:`xep_0065`、`xep_0184`、`xep_0334`、`xep_0441`。计划之外新增:
> `help.rs`、`i18n.rs`、`filepick.rs`、`strangers.rs`、`scrub.rs`、`fuzzy.rs`、
> `cmdline.rs`、`corpus.rs`、`wrap.rs`、`screen_check.rs`、`paths.rs`、
> 目录 `bin/`(四个调试工具)以及拆出去的 `*_tests.rs`。下面「关键接口」里的
> 两个 trait 都在树里:`HistoryStore` 在 `history.rs`,`CommandBus` 在
> `xmpp/mod.rs`。

## 关键接口

```rust
// history.rs — 历史存储
pub trait HistoryStore: Send + Sync + Debug {
    fn insert_with_ids(..);
    fn recent_with_offset(..);
    fn last_timestamp(..);
    fn count(..);
    fn search(..);
    // …
}

impl HistoryStore for History { .. }  // SQLite

#[cfg(test)]
pub mod mock {
    pub struct MockHistory { .. }
    impl HistoryStore for MockHistory { .. }  // in-memory
}
```

```rust
// command.rs — 通往 XMPP 任务的命令总线
pub trait CommandBus: Send {
    fn send(&self, cmd: XmppCommand);
}

impl CommandBus for mpsc::UnboundedSender<XmppCommand> { .. }

#[cfg(test)]
pub mod mock {
    pub struct TestCommandBus { pub sent: Vec<XmppCommand> }
    impl TestCommandBus { pub fn new() -> Self { .. } }
    impl CommandBus for TestCommandBus { .. }
}
```

## 工作顺序

### Phase 0:Git worktree
- `git worktree add ../xmpp-tui-refactor refactor`
- 工作在 worktree 里进行,master 不动

### Phase 1:trait(HistoryStore + CommandBus)
1. 在 `history.rs` 定义 `HistoryStore` trait
2. `impl HistoryStore for History`
3. `MockHistory`(in-memory,HashMap)
4. 定义 `CommandBus` trait
5. `impl CommandBus for mpsc::UnboundedSender`
6. `TestCommandBus`
7. `App` 迁到 `Box<dyn HistoryStore>` 和 `Box<dyn CommandBus>`
8. 测试迁到 `MockHistory` / `TestCommandBus`
9. 全部测试绿色

### Phase 2:xmpp.rs → xmpp/
1. 建 `src/xmpp/` 带 `mod.rs`
2. 抽出 `util.rs`:bare_key、extract_delay、parse_xep0082_stamp、
   now_unix、split_muc_from、presence_is_muc、default_jid、format_ts、…
3. 抽出 `xep_0313.rs`:mam_start、request_mam_for_jid、
   extract_mam_forwarded、mam_fin_status、MamConfig(副本)
4. 抽出 `ox.rs`:OxState、cache_pep_key
5. 压缩 `xmpp/mod.rs`:XmppEvent、XmppCommand、XmppClient::spawn、
   handle_event(connection loop)
6. 测试跟着代码搬家
7. 全部测试绿色

### Phase 3:tui.rs → app/ + event/ + ui/
1. 建 `src/app/`、`src/event/`、`src/ui/`
2. 抽出 `app/mod.rs`:App struct、constructor、event loop
3. 抽出 `app/commands.rs`:dispatch_command(/slash)
4. 抽出 `app/scroll.rs`:scroll_chat、try_auto_load_more、load_*
5. 抽出 `event/mod.rs`:handle_xmpp_event 路由
6. 抽出 `event/message.rs`:Message、OwnMessage、RoomMessage
7. 抽出 `event/presence.rs`:Presence、OxSignature、ChatState
8. 抽出 `event/mam.rs`:MamFinished、BookmarkUpdated
9. 抽出 `ui/mod.rs`:screen_layout、render dispatch
10. 抽出 `ui/chat.rs`:聊天区渲染
11. 抽出 `ui/roster.rs`:花名册面板
12. 抽出 `ui/tab_bar.rs`:标签栏
13. 抽出 `ui/input.rs`:输入区 + 状态行
14. 抽出 `ui/context_menu.rs`:菜单
15. 抽出 `ui/mouse.rs`:鼠标处理器
16. 测试跟着代码搬家
17. 全部测试绿色

### Phase 4:XEP 文件重命名
1. `ft.rs` → `xep_0363.rs`(HTTP Upload,IBB)
2. `openpgp.rs` → `xep_0373.rs`(OpenPGP for XMPP)
3. `omemo.rs` → `xep_0384.rs`
4. `bookmarks.rs` → `xep_0402.rs`
5. `tls_pin.rs` → `tofu.rs`
6. 更新 `lib.rs` 和所有 `use`
7. 全部测试绿色

### Phase 5:测试补种
- `MockHistory`:隔离测试
- `TestCommandBus`:检查命令的发送
- `Buffer` / `BufferManager`:补满覆盖率
- `event/` 各模块:每个 3–5 个测试
- `ui/` 各模块:渲染(snapshot-style)

### Phase 6:定稿
- `cargo test --lib` — 绿色
- `cargo clippy` — 干净
- `cargo fmt`
- 把 `refactor` 合进 `master`
