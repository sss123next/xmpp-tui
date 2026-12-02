# xmpp-tui

**Терминальный XMPP-клиент на Rust.** Замена mcabber, который не менялся архитектурно 15 лет.

Статус: **проектирование** (декабрь 2026). Код не написан — см. [`docs/design/CLIENT.md`](docs/design/CLIENT.md).

---

## Зачем ещё один XMPP-клиент?

### IRC-сегмент мёртв, XMPP — жив

Terminal-клиенты для IRC умирают вместе с IRC. XMPP — другой зверь: федеративный,
шифрованный (OMEMO), с историей на сервере (MAM), с пробуждением (Push). Серверы
(Prosody, ejabberd) активно развиваются. Клиентов, которые умели бы всё это —
единицы.

### mcabber не чинят, его архитектура нечинима

mcabber — лучший XMPP TUI своего времени (2005–2015). Но:

| Боль | Деталь |
|---|---|
| **Нет MAM** | При переподключении история потеряна. 2026 год, а клиент не умеет загружать архив с сервера |
| **Нет Stream Management** | Станзы теряются при обрыве |
| **Нет поиска по истории** | 11 лет переписки — 34 МБ текста — нельзя найти `/search` |
| **Segfault на повреждённом логе** | Файловый `histo/` вместо SQLite |
| **Рендер из I/O-колбэков** | `hooks.c` вызывает `scr_WriteInWindow` из любого места. Отсюда UAF, гонки, баги |
| **Unicode-глюки** | Курсор ломается об эмодзи, utf8.c на 98 строк |
| **Plaintext-пароль в конфиге** | `set password = "hunter2"` — это 2026 |
| **Одиночный мейнтейнер** | Коммиты раз в год, loudmouth с UAF не патчат с 2019 |

**Форк с заменой loudmouth + xmpp.c не решит ни одну из этих проблем.** Нужен
клиент с другой архитектурой.

### Poezio не лучше

Poezio на Python: slixmpp баги, GC-паузы в рендере, OMEMO — альфа-плагин с
heartbeat-багами, медленная загрузка с большой историей. И зависимость от Python
стэка, который не везде есть.

### Profanity — шаг вперёд, но не решение

Profanity на C с libstrophe: есть MAM, есть SM. Но: C-стек без memory safety,
сложная конфигурация, самописный TUI, проблемы с Unicode, плагины через C ABI.

---

## Чем мы отличаемся

### 1. Архитектура: Render — единственный потребитель состояния

В mcabber `hooks.c` зовёт `scr_WriteInWindow` из любого места. У нас — I/O-колбэк
кладет событие в mpsc-канал, `tick` 30–60 Гц отрисовывает только dirty-области.
Никаких «быстро напечатать строчку» из обработчика XMPP.

### 2. Протокол: полный стек из коробки

`xmpp-parsers` — самая полная XMPP-библиотека среди всех языков: **60+ XEP** включая
MAM, SM, Carbons, OMEMO, PubSub, HTTP Upload, Push, Reactions. Не надо собирать
протокол из костылей.

### 3. Хранилище: SQLite + FTS5

Одна база на всё, не 2265 файлов как у mcabber. Поиск по 200k сообщений за
миллисекунды. Dedup для Carbons и MAM. WAL — не блокирует UI на insert.

### 4. Конфиг: TOML со strict-валидацией

Неизвестный ключ — ошибка с Levenshtein-подсказкой. Пароль — только через
D-Bus Secret Service (`org.freedesktop.secrets`) или встроенный encrypted store
с мастер-паролем. Никакого `set password =`.

### 5. Секреты: D-Bus + builtin store

D-Bus Keyring (GNOME/KDE/KeePassXC) — приоритет. Builtin AES-256-GCM + Argon2id —
fallback для headless/WSL/tmux. Мастер-пароль только в памяти, zeroize при выходе.

### 6. TUI: полная мышь

Не только скролл, как у mcabber. Левый клик по JID → открыть, правый → context menu
(Copy/Reply/Quote/Edit/Retract), drag JID из ростера в input, double/triple click,
колесо на tab-bar, Ctrl+Click в новом буфере.

### 7. Rust, не C

Без UAF, без double-free, без GC-джиттера. 25k LOC Rust против 27k LOC C — при
большей функциональности. Memory safety без sacrifice производительности.

---

## Быстрый план

| Веха | PM | Что даёт |
|---|---|---|
| **M0** | 2.5 | Соединение, SASL, 1-на-1, ростер, примитивный TUI |
| **M1** | 5 | SQLite-история + MAM-backfill + Stream Management + TOML-конфиг |
| **M2** | 10 | MUC, Carbons, OpenPGP, управляющий сокет, темы, `/search` |
| **M3** | 19.5–25.5 | OMEMO, миграция из mcabber/profanity/gajim, обкатка |

**M1 — точка превосходства над mcabber.** После неё проект лучше оригинала.

---

## Стек

| Слой | Выбор |
|---|---|
| Язык | **Rust** |
| TUI | **ratatui** + **crossterm** |
| Async | **tokio** (current-thread) |
| XMPP | **tokio-xmpp** v6 + **xmpp-parsers** v0.23 |
| TLS | **rustls** (aws_lc_rs) |
| Хранилище | **rusqlite** + FTS5 |
| Secret Service | **zbus** (D-Bus) / **aes-gcm** + **argon2** (builtin) |

---

## Лицензия

GNU General Public License v3.0. См. [`LICENSE`](LICENSE).

---

## Исследовательские материалы

В [`research/`](research/) лежат:
- `docs/` — документы из предпроектного исследования
- `clients/` — исходники mcabber, weechat, irssi, poezio (скачаны для анализа, **не в VCS**)
