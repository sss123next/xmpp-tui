> Язык:**русский** | [简体中文](REFACTORING.zh-CN.md)

# Рефакторинг: модульная структура

## Цель

Разбить монолитные файлы (`tui.rs` ~15k строк, `xmpp.rs` ~5.6k строк) на
тематические модули ≤2k строк, внедрить трейты для тестируемости,
переименовать XEP-файлы по номерам протоколов.

---

## Итоговая структура

```
src/
├── main.rs                 (~200) — только CLI entry
├── lib.rs                  (~200) — xdg_dir, EnvGuard, pub mod
│
├── app/                    (~1800) — состояние приложения
│   ├── mod.rs              App struct, constructor, event loop
│   ├── commands.rs         /slash dispatch
│   └── scroll.rs           scroll_chat, try_auto_load_more, load_history_*
│
├── ui/                     (~2500) — рендеринг
│   ├── mod.rs              screen_layout, render()
│   ├── chat.rs             chat area, message formatting
│   ├── roster.rs           roster panel
│   ├── tab_bar.rs          tab bar
│   ├── input.rs            input + status line
│   ├── context_menu.rs     menu rendering + actions
│   └── mouse.rs            mouse handler
│
├── event/                  (~1800) — обработка XMPP-событий
│   ├── mod.rs              handle_xmpp_event dispatch
│   ├── message.rs          Message / OwnMessage / RoomMessage
│   ├── presence.rs         Presence / OxSignature / ChatState
│   └── mam.rs              MamFinished / SessionDone / Bookmarks
│
├── xmpp/                   (~3000) — XMPP-протокол
│   ├── mod.rs              XmppEvent, XmppCommand, spawn, connection loop
│   ├── message.rs          Stanza::Message → store, carbons, MUC
│   ├── xep_0313.rs         MAM: mam_start, request_mam, extract_mam_forwarded
│   ├── ox.rs               OxState, cache_pep_key, OX helpers
│   └── util.rs             bare_key, extract_delay, parse_xep0082_stamp
│
├── xep_0363.rs             HTTP File Upload + IBB (было ft.rs)
├── xep_0373.rs             OpenPGP for XMPP (было openpgp.rs)
├── xep_0384.rs             OMEMO (было omemo.rs)
├── xep_0402.rs             PEP Bookmarks (было bookmarks.rs)
│
├── buffer.rs               Buffer, BufferManager
├── history.rs              HistoryStore trait, History (SQLite), MockHistory
├── mam.rs                  MamEngine (чистая стейт-машина, без XMPP-запросов)
├── config.rs               UiConfig, MamConfig, NetworkConfig …
├── theme.rs
├── terminal.rs
├── spell.rs
├── completion.rs
├── control.rs              Unix-сокет
├── secret.rs               Credential store (GPG/builtin)
└── tofu.rs                 TLS pinning (было tls_pin.rs)
```

> **Фактическое состояние на 2026-12-28** — рефакторинг случился, но не
> один-в-один с деревом выше. Как сейчас: `app/` = {mod, commands, event,
> notify, scroll} — события живут в `app/event.rs`, отдельного модуля `event/`
> нет; `ui/` не разбит — там один `mod.rs` (чат, ростер, таб-бар, ввод,
> контекстное меню и мышь живут в нём); `src/tui.rs` оставлен реэкспорт-шимом
> для тестов (`pub use crate::app::*`); `xmpp/` = {mod, util, ox} — MAM
> остался в `src/xep_0313.rs`, `xmpp/message.rs` нет. Переименование XEP
> выполнено (0363/0373/0384/0402, `tls_pin.rs` → `tofu.rs`), и с тех пор
> список вырос ещё четырьмя: `xep_0065`, `xep_0184`, `xep_0334`, `xep_0441`.
> Добавилось поверх плана: `help.rs`, `i18n.rs`, `filepick.rs`, `strangers.rs`,
> `scrub.rs`, `fuzzy.rs`, `cmdline.rs`, `corpus.rs`, `wrap.rs`,
> `screen_check.rs`, `paths.rs`, каталог `bin/` (четыре отладочных утилиты) и
> вынесенные `*_tests.rs`. Трейты из «Ключевых интерфейсов» ниже — в дереве
> есть: `HistoryStore` в `history.rs`, `CommandBus` в `xmpp/mod.rs`.

## Ключевые интерфейсы

```rust
// history.rs — хранилище истории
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
// command.rs — шина команд в XMPP-задачу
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

## Порядок работ

### Phase 0: Git worktree
- `git worktree add ../xmpp-tui-refactor refactor`
- Работа ведётся в worktree, master не трогаем

### Phase 1: Трейты (HistoryStore + CommandBus)
1. Определить `HistoryStore` trait в `history.rs`
2. `impl HistoryStore for History`
3. `MockHistory` (in-memory, HashMap)
4. Определить `CommandBus` trait
5. `impl CommandBus for mpsc::UnboundedSender`
6. `TestCommandBus`
7. `App` переходит на `Box<dyn HistoryStore>` и `Box<dyn CommandBus>`
8. Тесты переходят на `MockHistory` / `TestCommandBus`
9. Все тесты зелёные

### Phase 2: xmpp.rs → xmpp/
1. Создать `src/xmpp/` с `mod.rs`
2. Выделить `util.rs`: bare_key, extract_delay, parse_xep0082_stamp, now_unix,
   split_muc_from, presence_is_muc, default_jid, format_ts, …
3. Выделить `xep_0313.rs`: mam_start, request_mam_for_jid, 
   extract_mam_forwarded, mam_fin_status, MamConfig (копия)
4. Выделить `ox.rs`: OxState, cache_pep_key
5. Сжать `xmpp/mod.rs`: XmppEvent, XmppCommand, XmppClient::spawn,
   handle_event (connection loop)
6. Перенести тесты за кодом
7. Все тесты зелёные

### Phase 3: tui.rs → app/ + event/ + ui/
1. Создать `src/app/`, `src/event/`, `src/ui/`
2. Выделить `app/mod.rs`: App struct, constructor, event loop
3. Выделить `app/commands.rs`: dispatch_command (/slash)
4. Выделить `app/scroll.rs`: scroll_chat, try_auto_load_more, load_*
5. Выделить `event/mod.rs`: handle_xmpp_event маршрутизация
6. Выделить `event/message.rs`: Message, OwnMessage, RoomMessage
7. Выделить `event/presence.rs`: Presence, OxSignature, ChatState
8. Выделить `event/mam.rs`: MamFinished, BookmarkUpdated
9. Выделить `ui/mod.rs`: screen_layout, render dispatch
10. Выделить `ui/chat.rs`: chat area rendering
11. Выделить `ui/roster.rs`: roster panel
12. Выделить `ui/tab_bar.rs`: tab bar
13. Выделить `ui/input.rs`: input area + status line
14. Выделить `ui/context_menu.rs`: menu
15. Выделить `ui/mouse.rs`: mouse handler
16. Перенести тесты за кодом
17. Все тесты зелёные

### Phase 4: Переименование XEP-файлов
1. `ft.rs` → `xep_0363.rs` (HTTP Upload, IBB)
2. `openpgp.rs` → `xep_0373.rs` (OpenPGP for XMPP)
3. `omemo.rs` → `xep_0384.rs`
4. `bookmarks.rs` → `xep_0402.rs`
5. `tls_pin.rs` → `tofu.rs`
6. Обновить `lib.rs` и все `use`
7. Все тесты зелёные

### Phase 5: Досыпка тестов
- `MockHistory`: тесты изоляции
- `TestCommandBus`: проверка отправки команд
- `Buffer` / `BufferManager`: добить покрытие
- `event/` модули: по 3–5 тестов на каждый
- `ui/` модули: рендеринг (snapshot-style)

### Phase 6: Финализация
- `cargo test --lib` — зелёный
- `cargo clippy` — чистый
- `cargo fmt`
- Смержить `refactor` в `master`
