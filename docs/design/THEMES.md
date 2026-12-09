# Theme System

> **Сверка с кодом — 2026-12-09.** Источник истины — `src/theme.rs` (356
> строк), а не этот файл. Три темы (`edge`, `dark`, `light`) и все значения
> цветов в таблицах ниже **совпадают с кодом байт в байт** — палитры не
> разъехались. Разъехались края списка ролей:
>
> - **`presence_online` / `presence_away` / `presence_dnd` / `presence_offline`
>   в `Theme` отсутствуют.** Presence-цветов в клиенте нет как класса: иконки
>   захардкожены в `src/tui.rs:351–355`, а поле `RosterEntry::presence`
>   пишется и **никогда не читается** рендером (его единственные читатели —
>   тесты). Вариант `RosterPresence::Offline` при этом объявлен
>   (`src/tui.rs:37`), но не создаётся ни одним матчем: `show = None` и
>   `type="unavailable"` попадают в ветку `_ => ("● ", Online)`, так что
>   ушедший в офлайн контакт остаётся гореть зелёным «онлайн» до конца
>   сессии. Это баг, а не фича.
> - **Трёх полей в таблицах нет, а в коде они есть:** `chat_url_modifier`,
>   `tab_active_modifier`, `error_modifier` (все три — `Modifier`, во всех
>   темах `UNDERLINED` / `BOLD` / `UNDERLINED` соответственно). Именно
>   поэтому в графах «(bold)» и «(underlined)» — это не подпись к цвету, а
>   отдельный конфигурируемый модификатор.
>
> Итого реальный `Theme`: `name` + 22 `Color` + 3 `Modifier` — и, как ни
> обидно, до экрана доезжает меньше трети этих значений (см.
> «Что реально применяется»).

## Как тема выбирается и меняется

| Механизм | Поведение |
|---|---|
| Конфиг | `ui.theme = "edge"` (строка, по умолчанию `edge`) |
| Регистр | не важен: `ThemeName::from_str` режет `trim().to_lowercase()` — `"EDGE"`, `" Dark "` сработают (`src/theme.rs:42`) |
| Неизвестное имя в конфиге | **не** ошибка старта: `tracing::warn!("Unknown theme '{}', falling back to 'edge'")` и работа на `edge` (`src/main.rs:169–173`) |
| Смена на лету | `/theme <имя>`; на неизвестное имя — в лог буфера `Unknown theme '…'. Available: edge, dark, light` (`src/tui.rs:1356–1370`) |
| Список тем | `ThemeName::all()` → `[Edge, Dark, Light]`. Других тем нет |
| Свои темы | ❌ не поддерживаются: ни `[theme.*]` в конфиге (unknown key уронил бы старт), ни чтения палитр из файлов. Добавить тему = правка `theme.rs` + `ThemeName` + `FromStr` |

Отдельно про API: `Theme::tab_style(_connected: bool)` **игнорирует** свой
аргумент (`src/theme.rs:242`) — док-комментарий обещает зависимость стиля от
соединения, а реализация всегда отдаёт `tab_inactive`. Вызовы, которые ждут
различий, на этом аргументе обломаются.

## Что реально применяется (2026-12-09)

Палитра описана роскошная, а рендер из 25 цветовых полей читает **шесть**.
Единственные места в `src/tui.rs`, где тема вообще спрашивается:

| Где | Что берёт | Строка |
|---|---|---|
| Строка сообщения в чате | `url_style()` → `chat_url` + `chat_url_modifier` | `src/tui.rs:1211` |
| Строка ошибки | `error_style()` → `error` + `error_modifier` | `src/tui.rs:536` |
| Контекстное меню | `menu_highlight` (только highlight) | `src/tui.rs:1188` |
| Tab bar целиком | `tab_inactive` | `src/tui.rs:1483` |
| Лог-строка `/theme` | `name` | `src/tui.rs:1359` |

Не читается **19 из 25** полей: все четыре `roster_*`, все `chat_*` кроме
`chat_url`, все три `input_*`, вся тройка `status_*` (в том числе
`status_connected`/`status_disconnected` — индикатор соединения не меняет цвет),
`tab_active` с `tab_active_modifier` (активный таб помечен символом `▸`, а не
стилем), `menu_border`, `menu_item`. Ни один виджет не вызывает `.style()` или
`.border_style()` — четыре `Block::default()` в `tui.rs` рисуются рамкой цвета
терминала по умолчанию. Хелперы `tab_style()` и `tab_active_style()` не имеют
ни одного вызова вне `theme.rs`.

Практический смысл: `/theme light` на тёмном терминале не делает интерфейс
светлым — он перекрашивает URL, ошибки, highlight меню и цвет таб-бара.
Остальное дорисовывает терминал. Тесты (`src/theme.rs:272–356`) проверяют
заполненность полей, но не то, что кто-то их читает, поэтому расхождение не
зелёное, а полностью маскируемое зелёным же.

## Палитры

Ниже — значения **полей структуры**, а не обещание того, что пользователь
увидит эти цвета: какие из них доезжают до экрана, описано выше.

### edge (по умолчанию)

Вдохновление: Tokyo Night Storm.

| Роль | Цвет | Название |
|------|------|----------|
| **Roster** | | |
| `roster_border` | `#565f89` | Dark gray-blue |
| `roster_title` | `#7aa2f7` | Blue |
| `roster_item` | `#a9b1d6` | Light gray |
| `roster_highlight` | `#7aa2f7` | Blue |
| **Chat** | | |
| `chat_border` | `#565f89` | Dark gray-blue |
| `chat_title` | `#7aa2f7` | Blue |
| `chat_self` | `#a9b1d6` | Light gray |
| `chat_other` | `#c0caf5` | Brighter gray |
| `chat_timestamp` | `#565f89` | Dark gray-blue |
| `chat_url` | `#73daca` | Teal |
| **Input** | | |
| `input_border` | `#565f89` | Dark gray-blue |
| `input_title` | `#7aa2f7` | Blue |
| `input_text` | `#a9b1d6` | Light gray |
| **Status bar** | | |
| `status_fg` | `#a9b1d6` | Light gray |
| `status_connected` | `#9ece6a` | Green |
| `status_disconnected` | `#f7768e` | Red |
| **Tab bar** | | |
| `tab_active` | `#7aa2f7` | Blue (bold) |
| `tab_inactive` | `#565f89` | Dark gray-blue |
| **Context menu** | | |
| `menu_border` | `#565f89` | Dark gray-blue |
| `menu_highlight` | `#7aa2f7` | Blue |
| `menu_item` | `#a9b1d6` | Light gray |
| **Semantic** | | |
| `error` | `#f7768e` | Red (underlined) |
| `chat_url_modifier` | `Modifier::UNDERLINED` | Модификатор URL |
| `tab_active_modifier` | `Modifier::BOLD` | Модификатор активного таба |
| `error_modifier` | `Modifier::UNDERLINED` | Модификатор текста ошибок |
| ~~`presence_online`~~ | — | **поля нет** — зелёный `#9ece6a` для presence не используется |
| ~~`presence_away`~~ | — | **поля нет** |
| ~~`presence_dnd`~~ | — | **поля нет** |
| ~~`presence_offline`~~ | — | **поля нет** — см. шапку: офлайн вообще не детектируется |

### dark

Generic dark theme, 16-colour safe.

| Роль | Цвет |
|------|------|
| `roster_border` | `DarkGray` |
| `roster_title` | `Cyan` |
| `roster_item` | `White` |
| `roster_highlight` | `Cyan` |
| `chat_border` | `DarkGray` |
| `chat_title` | `Cyan` |
| `chat_self` | `White` |
| `chat_other` | `Gray` |
| `chat_timestamp` | `DarkGray` |
| `chat_url` | `Cyan` |
| `input_border` | `DarkGray` |
| `input_title` | `Cyan` |
| `input_text` | `White` |
| `status_fg` | `White` |
| `status_connected` | `Green` |
| `status_disconnected` | `Red` |
| `tab_active` | `Cyan` (bold) |
| `tab_inactive` | `DarkGray` |
| `menu_border` | `DarkGray` |
| `menu_highlight` | `Cyan` |
| `menu_item` | `White` |
| `error` | `Red` (underlined) |
| `chat_url_modifier` | `Modifier::UNDERLINED` |
| `tab_active_modifier` | `Modifier::BOLD` |
| `error_modifier` | `Modifier::UNDERLINED` |
| ~~`presence_online` / `presence_away` / `presence_dnd` / `presence_offline`~~ | **полей нет** (см. шапку) |

### light

Light-background theme.

| Роль | Цвет |
|------|------|
| `roster_border` | `Gray` |
| `roster_title` | `Blue` |
| `roster_item` | `Black` |
| `roster_highlight` | `Blue` |
| `chat_border` | `Gray` |
| `chat_title` | `Blue` |
| `chat_self` | `Black` |
| `chat_other` | `DarkGray` |
| `chat_timestamp` | `Gray` |
| `chat_url` | `Cyan` (underlined) |
| `input_border` | `Gray` |
| `input_title` | `Blue` |
| `input_text` | `Black` |
| `status_fg` | `Black` |
| `status_connected` | `Green` |
| `status_disconnected` | `Red` |
| `tab_active` | `Blue` (bold) |
| `tab_inactive` | `Gray` |
| `menu_border` | `Gray` |
| `menu_highlight` | `Blue` |
| `menu_item` | `Black` |
| `error` | `Red` (underlined) |
| `chat_url_modifier` | `Modifier::UNDERLINED` |
| `tab_active_modifier` | `Modifier::BOLD` |
| `error_modifier` | `Modifier::UNDERLINED` |
| ~~`presence_online` / `presence_away` / `presence_dnd` / `presence_offline`~~ | **полей нет** (см. шапку) |
