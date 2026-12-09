# Theme System

> **Сверка с кодом — 2026-12-09.** Источник истины — `src/theme.rs` (356
> строк), а не этот файл. Три темы (`edge`, `dark`, `light`) и все значения
> цветов в таблицах ниже **совпадают с кодом байт в байт** — палитры не
> разъехались. Разъехались края списка ролей:
>
> - **`presence_online` / `presence_away` / `presence_dnd` / `presence_offline`
>   в `Theme` отсутствуют.** Presence-цветов в клиенте нет как класса: глифы
>   захардкожены в `presence_icon()` (`src/tui.rs`), и тема на них не влияет —
>   строка ростера красится целиком в `roster_item`, а офлайн дополнительно
>   гасится модификатором `DIM`. Поле `RosterEntry::presence` рендер читает
>   (офлайн → `DIM`); отдельного цвета на каждый статус нет. Вариант
>   `RosterPresence::Offline` создаётся: стензы `type = unavailable /
>   unsubscribe / unsubscribed` попадают в офлайн независимо от `<show/>` —
>   regression-тест `test_handle_presence_offline`. До этой сверки такие
>   стензы попадали в ветку `_ => ("● ", Online)`, и ушедший контакт горел
>   «онлайн» до конца сессии; это был баг, он исправлен.
> - **Трёх полей в таблицах нет, а в коде они есть:** `chat_url_modifier`,
>   `tab_active_modifier`, `error_modifier` (все три — `Modifier`, во всех
>   темах `UNDERLINED` / `BOLD` / `UNDERLINED` соответственно). Именно
>   поэтому в графах «(bold)» и «(underlined)» — это не подпись к цвету, а
>   отдельный конфигурируемый модификатор.
>
> Итого реальный `Theme`: `name` + 22 `Color` + 3 `Modifier`. До экрана
> доезжают все три модификатора и 19 цветов из 22 — нечитаемых осталось три
> (см. «Что реально применяется»).

## Как тема выбирается и меняется

| Механизм | Поведение |
|---|---|
| Конфиг | `ui.theme = "edge"` (строка, по умолчанию `edge`) |
| Регистр | не важен: `ThemeName::from_str` режет `trim().to_lowercase()` — `"EDGE"`, `" Dark "` сработают (`src/theme.rs:42`) |
| Неизвестное имя в конфиге | **не** ошибка старта: `tracing::warn!("Unknown theme '{}', falling back to 'edge'")` и работа на `edge` (`src/main.rs:169–173`) |
| Смена на лету | `/theme <имя>`; на неизвестное имя — в лог буфера `Unknown theme '…'. Available: edge, dark, light` (`src/tui.rs:1447–1462`). Там же перекрашивается поле ввода: `input.set_style(input_text)`, иначе текст набранного остаётся старого цвета |
| Список тем | `ThemeName::all()` → `[Edge, Dark, Light]`. Других тем нет |
| Свои темы | ❌ не поддерживаются: ни `[theme.*]` в конфиге (unknown key уронил бы старт), ни чтения палитр из файлов. Добавить тему = правка `theme.rs` + `ThemeName` + `FromStr` |

Отдельно про API: `Theme::tab_style()` больше не принимает аргументов.
Мёртвый параметр `_connected: bool`, который по док-комментарию обещал
зависимость стиля от состояния соединения, при сверке убран (`src/theme.rs:242`)
— реализация всегда отдавала `tab_inactive`, а различий на нём всё равно никто
не строил: соединение красится только в строке состояния
(`status_connected` / `status_disconnected`).

## Что реально применяется (2026-12-09)

Рендер спрашивает тему в каждом виджете. Места указаны функциями, а не
номерами строк: `ui()` за один батч уезжает на сотню строк, и ссылки на строки
протухают быстрее, чем успевают соврать.

| Где | Что берёт | Место |
|---|---|---|
| Строка сообщения в чате | `url_style()` → `chat_url` + `chat_url_modifier` | `make_message_line` |
| Строка ошибки в буфере | `error_style()` → `error` + `error_modifier` | `App::handle_xmpp_event` |
| Ростер: обычная строка | `roster_item` (+ `DIM`, если контакт офлайн) | `ui()` |
| Ростер: текущая цель | `roster_highlight` + `BOLD` | `ui()` |
| Рамка и заголовок ростера | `roster_border` / `roster_title` | `ui()` |
| Рамка и заголовок чата | `chat_border` / `chat_title` | `ui()` |
| Рамка и заголовок ввода | `input_border` / `input_title` | `ui()` |
| Текст в поле ввода | `input_text` | `App::new` и `/theme` через `TextArea::set_style` |
| Строка состояния | `status_fg`, плюс `status_connected` / `status_disconnected` на индикаторе | `ui()` |
| Tab bar: активный таб | `tab_active_style()` → `tab_active` + `tab_active_modifier` | `ui()` |
| Tab bar: неактивные таб и разделители `│` | `tab_style()` → `tab_inactive` | `ui()` |
| Контекстное меню | `menu_highlight` (выбранный пункт), `menu_item`, `menu_border` | `render_context_menu` |
| Лог-строка `/theme` | `name` | `handle_command` |

Не читаются **три поля из 22** — все про раскраску текста сообщения:
`chat_self`, `chat_other`, `chat_timestamp`. `make_message_line` красит только
URL-подстроки, остальное идёт `Span::raw`, поэтому свой и чужой текст
различаются префиксом, а не цветом. Отдельного цвета presence, как сказано в
шапке, тоже нет.

Практический смысл: `/theme light` на тёмном терминале действительно делает
интерфейс светлым — рамки, заголовки, ростер, ввод и строка состояния
перекрашиваются. Дефолтным цветом терминала остаются сами строки чата (кроме
URL): у `Span::raw` цвета нет по определению, так что светлая тема на тёмном
терминале даст белое по белому именно в тексте переписки.

Тесты (`src/theme.rs:272–356`) проверяют заполненность полей, но не то, что их
кто-то читает: TestBackend-проверки (`test_roster_width_reaches_screen`,
`test_tab_bar_renders_utf8_title`) смотрят на `Cell::symbol()`, до
`Cell::style()` очередь не дошла. Раскрашивание держится на ревью.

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
| ~~`presence_offline`~~ | — | **поля нет** — офлайн по `type=unavailable` теперь детектируется, но цвета не имеет: гасится `DIM` |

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
