> Язык:**русский** | [简体中文](THEMES.zh-CN.md)

# Theme System

> **Сверка с кодом — 2026-12-28** (предыдущая — 2026-12-09). Источник истины —
> `src/theme.rs` (436
> строк), а не этот файл. Три темы (`edge`, `dark`, `light`) и все значения
> цветов в таблицах ниже **совпадают с кодом байт в байт** — палитры не
> разъехались. Разъехались края списка ролей:
>
> - **`presence_online` / `presence_away` / `presence_dnd` / `presence_offline`
>   в `Theme` отсутствуют.** Presence-цветов в клиенте нет как класса: глифы
>   захардкожены в `presence_icon()` (`src/app/mod.rs`), и тема на них не влияет —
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
> - **После той сверки добавилось одно поле:** `roster_group_header` (`Color`,
>   edge `#737c9f` / dark `DarkGray` / light `Gray`) — цвет заголовка группы в
>   ростере, красит `ui()` при сборке списка (`roster_header_line`).
>
> Итого реальный `Theme`: `name` + 23 `Color` + 3 `Modifier`. До экрана
> доезжают все три модификатора и все 23 цвета — нечитаемых полей не осталось
> (см. «Что реально применяется»).

## Как тема выбирается и меняется

| Механизм | Поведение |
|---|---|
| Конфиг | `ui.theme = "edge"` (строка, по умолчанию `edge`) |
| Регистр | не важен: `ThemeName::from_str` режет `trim().to_lowercase()` — `"EDGE"`, `" Dark "` сработают (`src/theme.rs`) |
| Неизвестное имя в конфиге | **не** ошибка старта: `tracing::warn!("Unknown theme '{}', falling back to 'edge'")` и работа на `edge` (`src/main.rs`) |
| Смена на лету | `/theme <имя>`; на неизвестное имя — в лог буфера `Unknown theme '…'. Available: edge, dark, light` (`src/app/commands.rs`). Там же перекрашивается поле ввода: `input.set_style(input_text)`, иначе текст набранного остаётся старого цвета |
| Список тем | `ThemeName::all()` → `[Edge, Dark, Light]`. Других тем нет |
| Свои темы | ❌ не поддерживаются: ни `[theme.*]` в конфиге (unknown key уронил бы старт), ни чтения палитр из файлов. Добавить тему = правка `theme.rs` + `ThemeName` + `FromStr` |

Отдельно про API: `Theme::tab_style()` больше не принимает аргументов.
Мёртвый параметр `_connected: bool`, который по док-комментарию обещал
зависимость стиля от состояния соединения, при сверке убран (`src/theme.rs`)
— реализация всегда отдавала `tab_inactive`, а различий на нём всё равно никто
не строил: соединение красится только в строке состояния
(`status_connected` / `status_disconnected`).

## Что реально применяется (2026-12-09)

Рендер спрашивает тему в каждом виджете. Места указаны функциями, а не
номерами строк: `ui()` за один батч уезжает на сотню строк, и ссылки на строки
протухают быстрее, чем успевают соврать.

| Где | Что берёт | Место |
|---|---|---|
| Метка времени строки чата `[hh:mm]` | `chat_timestamp` | `make_message_line` / `split_timestamp` |
| Своё сообщение (`<me> …`) | `chat_self` | `make_message_line` / `is_own_chat_line` |
| Чужое сообщение | `chat_other` | `make_message_line` |
| URL-подстрока в сообщении | `url_style()` → `chat_url` + `chat_url_modifier` | `make_message_line` |
| Подчёркивание орфоошибки в поле ввода | `error_style()` → `error` + `error_modifier` | `App::update_spell_highlights` |
| Ростер: обычная строка | `roster_item` (+ `DIM`, если контакт офлайн) | `ui()` |
| Ростер: текущая цель | `roster_highlight` + `BOLD` | `ui()` |
| Ростер: заголовок группы | `roster_group_header` | `ui()` (`roster_header_line`) |
| Рамка и заголовок ростера | `roster_border` / `roster_title` | `ui()` |
| Рамка и заголовок чата | `chat_border` / `chat_title` | `ui()` |
| Рамка и заголовок ввода | `input_border` / `input_title` | `ui()` |
| Текст в поле ввода | `input_text` | `App::new` и `/theme` через `TextArea::set_style` |
| Строка состояния | `status_fg`, плюс `status_connected` / `status_disconnected` на индикаторе | `ui()` |
| Tab bar: активный таб | `tab_active_style()` → `tab_active` + `tab_active_modifier` | `ui()` |
| Tab bar: неактивные таб и разделители `│` | `tab_style()` → `tab_inactive` | `ui()` |
| Контекстное меню | `menu_highlight` (выбранный пункт), `menu_item`, `menu_border` | `render_context_menu` |
| Лог-строка `/theme` | `name` | `handle_command` |

**Реальность (2026-12-09, `src/ui/mod.rs`): не читается ноль полей.** Раньше
`make_message_line` красила только URL-подстроки, остальное шло `Span::raw`, и
три поля палились пустыми: `chat_self`, `chat_other`, `chat_timestamp`. Теперь
строка собирается из трёх цветов:

- `split_timestamp` отсекает префикс `[hh:mm]` **до** разбора тела — иначе
  время красилось цветом текста;
- `is_own_chat_line` решает, своё это сообщение или чужое, по префиксу `<me>`
  (с учётом отметки догрузки истории `🕰️ ` перед ним) — и тело красится в
  `chat_self` / `chat_other`;
- URL внутри уже окрашенной строки получает `url_style()` вторым слоем, как и
  раньше.

**Ограничение:** «своё» определяется по префиксу `<me>`, а не по реальному
JID. Строку из комнаты, где участник зарегистрировал себе ник `me`, это не
обманет (там префикс вида `<conf@room.example> `), но собственный ник с
префиксом `<me>` в MUC будет раскрашен как личное сообщение. Отдельного цвета
presence, как сказано в шапке, по-прежнему нет.

Второе недовольство, которое здесь честно: `error` + `error_modifier`
раскрашивают **только подчёркивание орфоошибки в поле ввода**, а строки вида
`⚠ …` и `✗ …`, которые кладёт в буфер `handle_xmpp_event`, цвета ошибки не
получают — красятся общим `chat_other`. Строка буфера это `String`, рода у
строки нет, и чтобы покрасить ошибку отдельно, нужен уровень строки в `Buffer`
— это не баг этой правки, а незакрытый дизайн. До этой сверки таблица выше
приписывала `error_style()` функцию `handle_xmpp_event` — в коде `error_style`
читается ровно один раз, в `update_spell_highlights`.

Практический смысл: `/theme light` на тёмном терминале теперь действительно
делает интерфейс светлым целиком — рамки, заголовки, ростер, ввод, строка
состояния **и текст переписки**. Раньше именно в тексте переписки светлая тема
давала белое по белому: у `Span::raw` цвета нет по определению.

Тесты (`src/theme.rs`) проверяют заполненность полей, а TestBackend-проверки
раньше смотрели только на `Cell::symbol()` (`test_roster_width_reaches_screen`,
`test_tab_bar_renders_utf8_title`) — до `Cell::style()` очередь не доходила, и
раскрашивание держалось на ревью. Теперь цвет поднят до теста:
`test_message_line_paints_time_and_own_text`,
`test_message_line_colors_come_from_the_sender`,
`test_message_line_keeps_url_style_and_paints_bare_lines` проверяют цвета
`Span`ов, а `test_chat_body_reaches_the_screen_colored` — что цвет тела
сообщения доехал до `Cell::fg` на экране.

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
| `roster_group_header` | `#737c9f` | Muted blue-gray |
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
| `roster_group_header` | `DarkGray` |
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
| `roster_group_header` | `Gray` |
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
