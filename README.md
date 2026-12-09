# xmpp-tui

**Терминальный XMPP-клиент на Rust.** Замена mcabber, который не менялся архитектурно 15 лет.

Статус: **работающий клиент** (декабрь 2026). 11 958 строка Rust в `src/`,
328 теста, собирается `nix develop --command cargo build`. Клиент подключается,
держит 1-на-1 и MUC, пишет историю в SQLite с FTS5, тянет архив через MAM,
переживает обрыв через Stream Management, умеет OpenPGP (XEP-0373), переключение
тем (`/theme`; палитра доходит до ростера, чата, поля ввода, контекстного меню,
статус-бара и таб-бара — см.
[`docs/design/THEMES.md`](docs/design/THEMES.md)), мышь
и управляющий сокет. OMEMO (XEP-0384) — **не** подключён: 395 строк ключевой
инфраструктуры лежат в `src/omemo.rs` без единого вызова.

Быстрый старт, реальные клавиши и команды — в разделе
[«Запуск»](#запуск-и-конфигурация) ниже; полный список опций конфига с пометкой
«читается / парсится-но-игнорируется» — в
[`docs/design/OPTIONS.md`](docs/design/OPTIONS.md). Дизайн-документ
[`docs/design/CLIENT.md`](docs/design/CLIENT.md) описывает намерения и местами
отстаёт от кода; в нём каждое расхождение помечено блоком «Реальность».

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
кладет событие в mpsc-канал, а рисует только цикл отрисовки: XMPP-задача шлёт
`XmppEvent` в `mpsc::unbounded_channel`, `tui.rs` единственный, кто трогает
терминал. Никаких «быстро напечатать строчку» из обработчика XMPP.

*Оговорка:* «dirty-области» и «30–60 Гц» — из плана. Сейчас `run_loop` делает
полный `terminal.draw` на каждом витке цикла (`src/tui.rs:805`), коалесинга
событий нет; на тихом канале это ~20 Гц от таймера, в шумном MAM-backfill —
redraw на каждый пакет. Принцип «рендер отделён от I/O» при этом соблюдён
буквально.

### 2. Протокол: полный стек из коробки

`xmpp-parsers` — самая полная XMPP-библиотека среди всех языков: **60+ XEP** включая
MAM, SM, Carbons, OMEMO, PubSub, HTTP Upload, Push, Reactions. Не надо собирать
протокол из костылей.

*Оговорка:* это про библиотеку, а не про клиент. Клиентом используются
`chatstates`, `muc`, `rsm`, `carbons:2`, `delay`, `forward`, `mam:2`,
`openpgp:0:public-keys`, `ping`, `receipts`, `sid:0` (+ SM внутри `tokio-xmpp`
и `mood` из парсеров). PubSub, HTTP Upload, Push, Reactions и OMEMO не
подключены.

### 3. Хранилище: SQLite + FTS5

Одна база на всё, не 2265 файлов как у mcabber. Поиск по 200k сообщений за
миллисекунды. WAL — не блокирует UI на insert.

*Оговорка:* **dedup для Carbons и MAM сделан 2026-12-09** — таблица
`message_ids` хранит до трёх идентификаторов одной станции (`@id`/`origin-id`,
`stanza-id`, `result-id` архива), а `insert_with_ids` не вставляет строку, если
хотя бы один из них уже встречался; уже накопленные дубликаты убирает
`migrate_dedup` при открытии базы. Не хватает обратного: RSM-пагинация
непродолжаемая (одна страница), а комнатный архив выгружается только общим
запросом по bare-JID. Подробности — [`CLIENT.md`](docs/design/CLIENT.md) §3.3 и §5.

### 4. Конфиг: TOML со strict-валидацией

Неизвестный ключ — **ошибка старта** (все 11 структур под
`#[serde(deny_unknown_fields)]`), клиент не стартует с опечаткой в ключе.
Пароль — только через D-Bus Secret Service (`org.freedesktop.secrets`) или
встроенный encrypted store. Никакого `set password =`.

*Оговорка:* Levenshtein-подсказки из раннего дизайна нет — serde перечисляет
допустимые поля как есть. И 2 из 30 ключей парсятся, ни на что не влияя
(`mouse.url_open_cmd`, `spelling.custom_dict`). Раньше их было 9 из 32; самый
противний — `network.tls`, который обещал `disabled` и молча шифровал дальше —
теперь реализован (`account.network` целиком читается, а мёртвые секции `auth` и
`sm` из схемы выгнаны: просить их — ошибка старта). См.
[`OPTIONS.md`](docs/design/OPTIONS.md) §10.

### 5. Секреты: D-Bus + builtin store

D-Bus Keyring (GNOME/KDE/KeePassXC) — приоритет. Builtin AES-256-GCM + Argon2id —
fallback для headless/WSL/tmux. Мастер-пароль только в памяти, zeroize при выходе.

*Оговорка:* из двух известных дефектов этого раздела (§4а
[`CLIENT.md`](docs/design/CLIENT.md)) не осталось ни одного. Первый —
`secrets.enc` с правами 0644 — исправлен раньше: файл пишется через
`write_private` с `0600`, а уже существующий файл с более широкими правами
чинится при первом сохранении. Второй — при первом запуске без D-Bus
генерировался случайный мастер-пароль, который тут же забывался, — закрыт
2026-12-09: без `builtin_master_command` builtin-хранилище теперь просто не
инициализируется, а `secrets.enc` на забытом пароле не создаётся. TUI-prompt
мастер-пароля из замысла так и не реализован — это по-прежнему план.

### 6. TUI: мышь и клавиатура

Колесо скроллит, левый клик по строке, правый клик — контекстное меню
(Copy через OSC 52 / Reply / Quote / Open in Browser), middle-click вставкой
буфера не занимается.

*Оговорка:* «drag JID из ростера в input», double/triple click, Ctrl+Click,
«Edit/Retract» в меню — из плана, в коде их нет; обрабатываются только
`Down`, `ScrollDown`, `ScrollUp` (`handle_mouse`, `src/tui.rs:968–1088`). Таблица реальных
клавиш — ниже в этом файле.

### 7. Rust, не C

Без UAF, без double-free, без GC-джиттера. **11 958** строка Rust против ~27k LOC C
у mcabber — и это честная цифра на 2026-12-09, а не плановые «25k». Memory
safety без потери производительности.

---

## Быстрый план

PM — оценка из проектирования, оставлена для истории; «статус» — что реально в
коде на HEAD ветки `feat/tab-bar` (детали: [`CLIENT.md`](docs/design/CLIENT.md) §9).

| Веха | PM | Что даёт | Статус |
|---|---|---|---|
| **M0** | 2.5 | Соединение, SASL, 1-на-1, ростер, примитивный TUI | ✅ |
| **M1** | 5 | SQLite-история + MAM-backfill + Stream Management + TOML-конфиг | 🟡 ~90 %: дедуп сделан, SM-resume через рестарт невозможен (`previd` не выходит наружу из `tokio-xmpp`) — окно офлайна закрывает MAM-докачка |
| **M2** | 10 | MUC, Carbons, OpenPGP, управляющий сокет, темы, `/search` | 🟡 ~75 %: hotlist нет, MUC без affiliations/invite, сокет односторонний |
| **M3** | 19.5–25.5 | OMEMO, миграция из mcabber/profanity/gajim, обкатка | 🔴 ~5 %: OMEMO не подключён, миграции нет ни в каком виде |

**M1 — точка превосходства над mcabber.** Достигнута почти: MAM, дедуп истории,
FTS5 и strict-конфиг работают. Не хватает resume SM через рестарт — и это упор
не в отсутствие кода, а в `pub(super)` у `tokio-xmpp`: `previd` наружу не
отдаётся, поэтому офлайн-окно закрывается докачкой из архива, а не смещением
счётчиков SM.

---

## Стек

Версии — из `Cargo.lock`.

| Слой | Выбор |
|---|---|
| Язык | **Rust** (edition 2021) |
| TUI | **ratatui 0.30** + **crossterm 0.29** (`osc52`, `bracketed-paste`) + **tui-textarea-2 0.14** (поле ввода) |
| Async | **tokio 1.54**, `#[tokio::main(flavor = "multi_thread")]` — single-thread не выдерживает блокирующий `event::poll` в цикле TUI |
| XMPP | **tokio-xmpp 6.0** + **xmpp-parsers 0.23** |
| TLS | **rustls** через **ring** (не `aws_lc_rs`: `aws-lc-sys` не собирается в этом окружении), провайдер ставится в `main.rs` |
| Хранилище | **rusqlite 0.34** (`bundled`) + FTS5, WAL |
| Secret Service | **zbus 6.6** (D-Bus, async) / **aes-gcm 0.10** + **argon2 0.5** (builtin), **zeroize** |
| OpenPGP | **pgp 0.21** (XEP-0373) + `xmpp_parsers::openpgp` |
| Спелл-чек | **zspell 0.5** (`unstable-suggestions`) |
| CLI / лог | **clap 4** · **tracing** + `tracing-subscriber` (в файл, не в терминал) |
| Ошибки | **color-eyre** |

---

## Запуск и конфигурация

```sh
# Сборка (в этом окружении нет системного cc — всё через nix)
nix develop --command cargo build --release
CARGO_TARGET_DIR=/tmp/xmpp-tui-target nix develop --command cargo test
```

```toml
# $XDG_CONFIG_HOME/xmpp-tui/config.toml  (или --config /path)
[[account]]
jid              = "user@example.org"
password_command = ["secret-tool", "lookup", "xmpp", "user@example.org"]
resource         = "laptop"
nick             = "sss"
```

Этого достаточно для запуска. Флагов два: `--config/-c <PATH>` и
`--log-level <FILTER>` (полный синтаксис env-filter). Уровень берётся из
`--log-level`, иначе из `RUST_LOG`, иначе `info`; невалидное значение не роняет
клиент, а уходит в журнал предупреждением и откатывается к `info`. Журнал —
`$XDG_STATE_HOME/xmpp-tui/xmpp-tui.log`, **дописывается поверх прошлых запусков**
(ротации нет), начало каждой сессии помечено `=== xmpp-tui 0.1.0 pid N ===`.
История — `history.db` в **конфиг-директории** (`$XDG_CONFIG_HOME/xmpp-tui/`).
Полный валидный пример со всеми 29 ключами и пометками «читается /
не читается» — [`OPTIONS.md`](docs/design/OPTIONS.md).

### Клавиши

Реальные bindings — больше в коде ничего:

| Клавиша | Действие |
|---|---|
| `q` | выход (**только если поле ввода пусто**) |
| `Enter` | отправить сообщение / выполнить slash-команду |
| `PageUp` / `PageDown` | скролл лога на 10 строк |
| `Alt+n` / `Alt+p` | следующий / предыдущий буфер (непрочитанные не учитываются) |
| `Up` / `Down` | история ввода |
| `Tab` / `Shift+Tab` | автодополнение по слэшу, нику, JID |
| `Esc` | закрыть контекстное меню |
| правый клик | контекстное меню (Copy / Reply / Quote / Open in Browser), навигация `Up`/`Down`/`Enter` |
| колесо | скролл (`ui.mouse.scroll_lines`, по умолчанию 3) |

Отдельно и важно: **с клавиатуры `Ctrl+C` клиента не завершает**. Терминал в raw
mode, клавиша `SIGINT` не генерирует — `Ctrl+C` уходит в поле ввода как обычный
символ. Штатный выход — `q` на пустой строке или `/quit`.

Внешние сигналы обрабатываются: `SIGTERM`, `SIGHUP` и `SIGINT` ведут себя как `q`
— клиент шлёт `Disconnect`, выходит из цикла и возвращает терминал в исходное
состояние (raw mode, alternate screen, mouse capture, kitty-флаги, bracketed
paste, focus events). Проверено под настоящим pty: в журнале
`INFO SIGTERM received, exiting`, процесс завершился со статусом 0. Раньше под
`SIGTERM` терминал оставался в alternate screen до `reset`; той же правкой закрыта
и дыра на неудачном старте (ошибся `enable_raw_mode` — экран уже был захвачен и
не возвращался).

### Slash-команды

`/quit` (`/q`), `/say`, `/msg`, `/target`, `/join`, `/leave`, `/search`,
`/clear`, `/occupants` (`/who`), `/theme`, `/mood`, `/topic`, `/help` (`/h`).
Из запланированного не реализовано ничего лишнего: `/connect`, `/disconnect`,
`/room`, `/nick`, `/status`, `/prio`, `/roster`, `/block`, `/info`, `/xml`,
`/rawxml`, `/binds`, `/secrets`, `/config`, `/alias`, `/history`, `/save`,
`/last` — нет.

---

## Лицензия

GNU General Public License v3.0. См. [`LICENSE`](LICENSE).

---

## Исследовательские материалы

В [`research/`](research/) лежат:
- `docs/` — документы из предпроектного исследования
- `clients/` — исходники mcabber, weechat, irssi, poezio (скачаны для анализа, **не в VCS**)
