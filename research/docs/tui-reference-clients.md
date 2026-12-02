# TUI-референсные клиенты: Poezzio / mcabber / WeeChat

> **Не являются UX-эталонами.** В отличие от Telegram/Element/FluffyChat (gui-ux-benchmarks.md),
> эти клиенты не задают ожиданий пользователя для sim-gui-client. Они скачаны исключительно как
> референс реализации TUI-мессенджеров: организация кода, модель ввода-вывода, экраны, работа
> с историей.
>
> Связанные разделы: [`architecture.md`](../architecture.md) §1.3 · [`terminal-client.md`](terminal-client.md)
> · [`gui-ux-benchmarks.md`](../gui-ux-benchmarks.md) (эталоны, не эти)

---

## Poezzio (XMPP TUI, Python)

| Атрибут | Значение |
|---|---|
| Репозиторий | [`github.com/poezio/poezio`](https://github.com/poezio/poezio) |
| Язык | Python |
| Локализация | `research/sources/tui/poezio/` (sparse: `poezio/`) |

**Интересные модули для sim-im:**

| Файл/каталог | Что даёт |
|---|---|
| `poezio/` | Пакет с модулями: contacts, muc, tabs, input handling |
| `poezio/contacts.py` | Модель списка контактов |
| `poezio/muc.py` | MUC-комнаты (групповые конвы) |
| `poezio/tabs.py` | Система вкладок/экранов |
| `poezio/keyboard.py` | Обработка клавиатурного ввода |
| `poezio/xmlconsole.py` | Диагностическая консоль XMPP (полезно для отладки) |

Архитектура: событийно-ориентированная (asyncio), разделение на tab-ы (conversation, roster,
MUC, debug). Каждый tab — отдельный «экран» с собственной моделью.

---

## mcabber (XMPP TUI, C)

| Атрибут | Значение |
|---|---|
| Репозиторий | [`github.com/McKael/mcabber`](https://github.com/McKael/mcabber) |
| Язык | C |
| Локализация | `research/sources/tui/mcabber/` (sparse: `mcabber/`) |

**Интересные модули для sim-im:**

| Файл/каталог | Что даёт |
|---|---|
| `mcabber/mcabber.h` | Основные структуры данных |
| `mcabber/screen.c` | curses-отрисовка экрана |
| `mcabber/hbuf.c` | Буферизация истории сообщений (Hesiod buffer) |
| `mcabber/hist.c` | Постоянное хранение истории |
| `mcabber/commands.c` | Команды (роутинг `/command`) |
| `mcabber/roster.c` | Управление ростером (списком контактов) |
| `mcabber/chat.c` | Логика чата (send, receive, display) |
| `mcabber/hooks.c` | Hook-система для событий |

Архитектура: однопоточная event loop на glib, curses для TUI, hbuf для прокручиваемой истории,
файл истории на диске (не БД; mcabber не держит полную историю в памяти).

---

## WeeChat (IRC TUI, C)

| Атрибут | Значение |
|---|---|
| Репозиторий | [`github.com/weechat/weechat`](https://github.com/weechat/weechat) |
| Язык | C |
| Локализация | `research/sources/tui/weechat/` (sparse: `src/`) |

**Интересные модули для sim-im:**

| Файл/каталог | Что даёт |
|---|---|
| `src/core/` | Ядро: wee-*.c — буферы, конфиг, хуки, сеть |
| `src/core/wee-hook.c` | Hook-система (события → callback'и) |
| `src/core/wee-buffer.c` | Буферы (аналог conversations/tabs) |
| `src/core/wee-config.c` | Конфигурация (TOML → options) |
| `src/gui/` | curses GUI: отрисовка, окна, строки |
| `src/gui/curses/` | Непосредственно ncurses-код |
| `src/gui/gui-chat.c` | Вывод сообщений в буфер |
| `src/gui/gui-input.c` | Поле ввода (input bar) |
| `src/plugins/irc/` | IRC-протокол |
| `src/plugins/relay/` | Relay-протокол (weechat → remote clients) |

Архитектура: модульное ядро + загружаемые плагины. Каждый буфер — независимая область с
собственной историей, input bar'ом, hotlist'ом. GC-сборка не нужна, всё на явных list/array.

---

## Что искать в этих кодовых базах для sim-im TUI

1. **Система вкладок/буферов/табов** — как TUI организует переключение между чатами
   (mcabber: screen.c + roster; weechat: wee-buffer + gui-buffer; poezio: tabs.py).
2. **История сообщений и обратная прокрутка** — как TUI хранит и отображает историю
   (mcabber: hbuf.c; weechat: gui-chat.c scroll; poezio: tabs.py history).
3. **Поле ввода** — мультилайн, completion, команды (/slash).
4. **Модель команд** — как /commands добавляются и роутятся
   (mcabber: commands.c cmdtbl; weechat: wee-hook.c hook_command; poezio: на tab'ах).
5. **Уведомления/hotlist** — как TUI показывает непрочитанное.
6. **Интернационализация** — gettext или аналог.
