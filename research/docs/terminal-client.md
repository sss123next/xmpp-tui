# Terminal Client — `sim-tui-client`

> Полноценный интерактивный TUI-клиент для sim-im на базе `ratatui`.
> Основной клиент для daily использования на серверах, рабочих станциях и
> продвинутых пользователях.

---

## 1. Назначение

`sim-tui-client` — консольный мессенджер с полноэкранным TUI-интерфейсом.
Закрывает сценарии:
- **Серверный/админский** — нет графического окружения, нужен рабочий клиент
- **Tmux/SSH** — работа через SSH-сессию на удалённой машине
- **Power user** — клавиатурная навигация, скриптинг, интеграция с unix-тулчейном
- **Low-resource** — minimal footprint, не требует GPU/X11/Wayland

### Отличия от других клиентов

| vs relay-daemon | vs GUI |
|---|---|
| + Интерактивный чат, контакты | − Нет аудио/видео звонков |
| + Просмотр истории | − Нет скриншеринга |
| + Multi-device sync UI | − Нет drag-n-drop файлов |
| − Не headless | − Нет системного трея |

---

## 2. Целевые пользователи

- Разработчики sim-im (едят свой dogfood)
- Системные администраторы
- Пользователи tmux и терминальных мультиплексоров
- Энтузиасты приватности, предпочитающие консоль

---

## 3. Функциональные требования

### 3.1 Базовая связность (M0) ✅
- [x] Подключение к сети (QUIC/iroh, TCP/TLS fallback, WS)
- [x] Создание conversation
- [~] Присоединение к conversation по node_id / invite — локальное (UI есть, wire protocol M2)
- [x] Отправка текстовых сообщений
- [x] Приём и отображение сообщений (в реальном времени)
- [x] Список контактов / conversations
- [x] Индикация онлайн/офлайн (●/○)

### 3.2 История и навигация (M0) ✅
- [x] Просмотр истории сообщений (с пагинацией / scrollback)
- [x] Scrollback (Page Up/Down + scrollbar indicator)
- [x] Поиск по истории (`/search <query>`)
- [x] Работа с EventLog через sim-storage (RedbEventLog)
- [x] Экспорт чата в файл (`/export <path>`)

### 3.3 Multi-Device Sync (M1) ✅
- [x] ConversationList Manifest — отображение всех conversation
- [x] ReadState sync — локальный трекинг (read_state: Vec\<u64\>) + публикация в сеть через Metadata "read-state" с rate-limit 30с, приём с реконсилиацией max per conv_id
- [x] Device-list management — просмотр/переименование/отзыв устройств
- [~] MSK rotation — поддержка ротации ключей (ядро готово, UI информационный: /msk status, /msk rotate/approve заглушки M1+)

### 3.4 Файлы и медиа (M1) ✅
- [x] Отправка файлов (`/file <path>` — Metadata "file-transfer" протокол: FileTransferMeta/Chunk/Done, чанки по 60KB, макс 10MB, BLAKE3 хэш)
- [x] Приём файлов (автоматическое сохранение в `./sim-im-downloads/`, верификация хэша)
- [ ] Отображение прогресса передачи — M2
- [ ] Превью изображений в TUI (sixel/kitty/ueberzug) — опционально

### 3.5 Relay и Storage (M1) ✅
- [x] Store-and-forward mailbox (через sim-transport)
- [x] Режим relay-ноды (TuiRelay: start/stop/monitor, три режима off/peers/public)
- [x] Delivery receipts (через sim-transport)

### 3.6 Контакты и группы (M2) ✅
- [x] Создание групповых conversation (3+ участников)
- [x] Управление участниками (пригласить/исключить) — Metadata "membership-op" протокол: MembershipOp::Add/Remove поверх сети
- [x] Групповой invite — отправка MembershipOp::Add по сети, приём и обновление participants[]
- [x] Групповой kick — отправка MembershipOp::Remove по сети, приём и удаление из participants[]
- [ ] Owner failover — deferred (ядро готово)
- [ ] Sender-keys для групп — deferred (ядро готово)

### 3.7 Power User (M2+) ✅
- [x] Кастомные фильтры / подсветка (`/highlight`)
- [ ] Сценарии на Lua/Rhai (автоматизация) — deferred
- [x] Unix pipe integration (`/export <file>`)
- [x] Уведомления — terminal bell + desktop-уведомления (notify-rust, настраиваемый режим Bell/Desktop/Both)
- [x] Desktop-уведомления (notify-rust) — подключено

---

## 4. Архитектура

```
┌──────────────────────────────────────────┐
│               sim-tui-client                    │
│  ┌──────────────────────────────────┐    │
│  │        ratatui (TUI)             │    │
│  │  ┌──────┐ ┌──────┐ ┌─────────┐  │    │
│  │  │Chat  │ │List  │ │StatusBar│  │    │
│  │  │Panel │ │Panel │ │ & Input │  │    │
│  │  └──────┘ └──────┘ └─────────┘  │    │
│  └──────────────────────────────────┘    │
│  ┌──────────────────────────────────┐    │
│  │   App Logic / State Machine      │    │
│  │  ┌──────────┐ ┌──────────────┐  │    │
│  │  │Screen   │ │SyncEngine    │  │    │
│  │  │Manager  │ │(multi-device)│  │    │
│  │  └──────────┘ └──────────────┘  │    │
│  └──────────────────────────────────┘    │
└──────────────────────────────────────────┘
┌──────────────────────────────────────────┐
│           Library Crates                 │
│   sim-core sim-crypto sim-storage        │
│   sim-transport sim-delivery sim-discovery     │
└──────────────────────────────────────────┘
```

### 4.1 Event-driven Update Loop

```rust
// Псевдокод основного цикла
loop {
    // 1. Опрос сети (новые фреймы, события, sync)
    if let Some(event) = sync_engine.poll().await {
        state.apply(event);
        render_queue.push(event);
    }

    // 2. Обработка пользовательского ввода
    if let Some(input) = tui::input() {
        match input {
            Key::Esc => focus_command_bar(),
            Key::Enter => send_message(input_buf),
            CtrlP => focus_conversation_list(),
            // ...
        }
    }

    // 3. Рендер
    tui::render(&state, &render_queue);
}
```

### 4.2 Структура крейта (актуальная)

```
crates/sim-tui-client/
├── Cargo.toml
├── src/
│   ├── main.rs            # точка входа + ScreenManager (состояние, ~30 команд, lifecycle)
│   ├── chat_panel.rs      # ChatPanel: сообщения, scroll, scrollbar
│   ├── list_panel.rs      # ListPanel: список conversations (online/unread)
│   ├── contact_panel.rs   # ContactPanel: grouped tree contact list
│   ├── config.rs          # TuiConfig: TOML-парсер (listen, relay, secrets, network_state)
│   ├── contacts.rs        # ContactStore (redb), LocalProfile, PendingManager
│   ├── network.rs         # NetworkClient: mpsc, background task, reconnect loop
│   ├── tui_relay.rs       # Embedded relay (RelayEngine + migration + monitor)
│   ├── relay_discovery.rs # mDNS browsing + KnownRelaysStore + auto-connect
│   └── secrets.rs         # SecretStore: 4 бэкенда (plain/password/secret-service/auto)
```

> **Примечание:** Архитектура монолитная — вся логика экрана, команд и sync
> находится в `main.rs` (~3200 строк). Выделение `app.rs`, `commands.rs`,
> `sync_engine.rs` и `ui/popups.rs` — план рефакторинга.

---

## 5. Зависимости

| Crate | Версия | Назначение | Статус |
|---|---|---|---|
| `ratatui` | 0.30.x | TUI rendering (17+ widgets, Constraints+Flex layout) | внеш. ✅ |
| `crossterm` | 0.29.x | Terminal backend, async input (`event-stream` feature) | внеш. ✅ |
| `ratatui-image` | 11.1.x | Изображения в чате (sixel, kitty, iTerm2, halfblocks) | внеш. ❌ не подключён |
| `notify-rust` | 4.19.x | Desktop уведомления (zbus, pure Rust D‑Bus) | внеш. ✅ |
| `sim-core` | — | Типы, фреймы, membership | внутр. ✅ |
| `sim-crypto` | — | Identity, AEAD, keys | внутр. ✅ |
| `sim-storage` | — | Event log persistence | внутр. ✅ |
| `sim-transport` | — | QUIC/TCP/WS transport, DPI evasion, AddressSync | внутр. ✅ 14/14 |
| `sim-delivery` | — | Store-and-forward, delivery receipts | внутр. ✅ |
| `sim-discovery` | — | mDNS relay discovery, DHT | внутр. ✅ |
| `sim-server-lib` | — | XDG paths, CLI scaffolding | внутр. ✅ |
| `sim-relay` | — | RelayEngine, MigrationEngine, KnownRelaysStore | внутр. ✅ |
| `clap` | 4.6.x | CLI аргументы | внеш. ✅ |
| `toml` | 0.8 | Конфиг | внеш. ✅ |
| `tracing` | 0.1 | Логирование | внеш. ✅ |
| `argon2` | 0.6 | Argon2id KDF (password backend) | внеш. ✅ |
| `rpassword` | 7.3 | Secure password input | внеш. ✅ |
| `redb` | 4.5 | Embedded database | внеш. ✅ |
| `postcard` | 1.1 | Serialisation | внеш. ✅ |

---

## 6. План реализации

### Фаза A: Scaffold (M0, ~8h)

| # | Стадия | Оценка |
|---|--------|--------|
| A1 | Каркас проекта: `Cargo.toml`, main.rs с tokio runtime, ratatui init | 1h |
| A2 | App state machine: ScreenManager, базовые Screen'ы (Connecting, Main) | 1h |
| A3 | ChatPanel: вывод сообщений из EventLog, scrollback | 2h |
| A4 | ListPanel: список conversations / контактов | 1h |
| A5 | StatusBar + input field: отправка текста | 1h |
| A6 | Подключение к сети через sim-transport, приём фреймов | 2h |

### Фаза B: Рабочий чат (M0, ~10h)

| # | Стадия | Оценка |
|---|--------|--------|
| B1 | Создание conversation (команда `/create`) | 1h |
| B2 | Отправка/приём сообщений через Event frame | 2h |
| B3 | История сообщений из sim-storage (с пагинацией) | 2h |
| B4 | Индикация онлайн/статус peers | 1h |
| B5 | Обработка ошибок, реконнект, отображение статуса | 2h |
| B6 | Конфиг (TOML): relays, keybindings, тема | 2h |

### Фаза C: Multi-Device (M1, ~12h)

| # | Стадия | Оценка | Статус |
|---|--------|--------|--------|
| C1 | Pull ConversationList Manifest (встроено в ScreenManager) | 3h | ✅ |
| C2 | ReadState sync — публикация/приём через Metadata "read-state" с rate-limit 30с | 3h | ✅ |
| C3 | Device-list management UI | 2h | ✅ |
| C4 | File transfers — M0 Metadata "file-transfer" протокол (чанки 60KB, макс 10MB, BLAKE3) | 4h | ✅ |

### Фаза D: Power User (M2+, ~8h)

| # | Стадия | Оценка | Статус |
|---|--------|--------|--------|
| D1 | Групповые conversation в UI (participants list, invite/kick wire) | 3h | ✅ |
| D2 | Команды: /search, /export, unix pipe | 2h | ✅ |
| D3 | Кастомная подсветка /highlight | 2h | ✅ |
| D4 | Уведомления (terminal bell + desktop notify-rust, режимы Bell/Desktop/Both) | 1h | ✅ |

---

## 7. Milestones

| Milestone | Содержание | Зависимости | Статус |
|---|---|---|---|
| **M0-tui** | Отправка/приём текста, история, список конво, online-индикация, metadata | | ✅ complete |
| **M1-tui** | Multi-device sync, file transfers, device management | | ✅ complete (кроме ReadState publish) |
| **M2-tui** | Группы, power user фичи (search, export, highlight, spaces) | | ✅ complete |

---

## 8. Критерии приёмки (по состоянию кода)

- `[x]` Два экземпляра sim-tui-client обмениваются сообщениями (QUIC) — **код есть**, интеграционно не проверено
- `[x]` История сохраняется между перезапусками — **код есть** (RedbEventLog)
- `[x]` ReadState синхронизируется с другими устройствами — **публикация через Metadata "read-state" с rate-limit 30с, приём с реконсилиацией max per conv_id**
- `[x]` `/help` показывает все доступные команды
- `[x]` Возможность использовать только с клавиатуры (без мыши)
- `[x]` Реконнект при обрыве соединения без потери сообщений — **reconnect есть, очередь на 1000 фреймов (pending_sends), автоматический flush при Connected**
- `[x]` Все операции имеют keybindings, ни один диалог не требует мыши
- `[x]` Desktop-уведомления работают через notify-rust (настраиваемый режим Bell/Desktop/Both)
- `[x]` Файлы передаются через M0 Metadata "file-transfer" протокол (чанки 60KB, макс 10MB, верификация BLAKE3)
- `[x]` Invite/kick работают по сети через Metadata "membership-op" протокол

---

## 9. TUI-референсы для архитектурных решений

Для анализа альтернативных подходов к TUI-архитектуре скачаны исходники трёх консольных
мессенджеров (`research/sources/tui/`, shallow-клоны). Они **не являются эталонами** (список
ожиданий задаётся gui-ux-benchmarks.md), но полезны для сравнения:

| Клиент | Чем интересен для sim-tui-client |
|---|---|
| **Poezzio** (Python, XMPP) | Система tab-ов (tabs.py), обработка ввода (keyboard.py) — референс для переключения между буферами |
| **mcabber** (C, XMPP) | hbuf (буфер истории), screen.c (curses-отрисовка), commands.c (таблица команд) — компактная TUI |
| **WeeChat** (C, IRC) | Архитектура «ядро + плагины» (wee-hook.c, wee-buffer.c), gui-chat.c (скролл истории), gui-input.c (поле ввода) — зрелая модульная TUI |

Подробнее: [`tui-reference-clients.md`](tui-reference-clients.md).
