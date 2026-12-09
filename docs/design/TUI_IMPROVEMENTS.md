# TUI Improvements — план реализации

> **Сверка с кодом — 2026-12-09.** Документ — план, написанный до
> реализации; он описывает намерение, а не текущее дерево. Из шести пунктов
> закрыто три с половиной. У каждого раздела ниже стоит блок «Реальность» с
> фактическими именами сущностей, поведением и тестами.
>
> Имена из плана **`CompletionEngine`, `App::update_completions()`,
> `test_input_history_*`, `test_complete_*`, `test_search_buffer_*`,
> `test_occupants_*` в коде отсутствуют** — искать по ним бесполезно, реальные
> имена приведены в разделах.
>
> | № | Пункт | Статус |
> |---|---|---|
> | 1 | Input history (Up/Down) | ✅ |
> | 2 | Tab-completion | ✅ |
> | 3 | Search UI в отдельном буфере | 🟡 |
> | 4 | Ростер с presence-иконками | 🟡 (иконки, офлайн и цвета ростера есть; отдельных цветов presence и roster get — нет) |
> | 5 | MUC occupant list | 🟡 (ники есть, аффилиаций — нет) |
> | 6 | Поиск внутри буфера (Ctrl+F) | ❌ |

## 1. Input History (Up/Down)

**Файлы:** `src/tui.rs`

- Добавить `input_history: Vec<String>` и `history_pos: Option<usize>` в App
- При отправке сообщения (`send_chat`): пушить тело в `input_history` (если не совпадает с последней), сбрасывать `history_pos`
- При нажатии **Up** в пустом/текущем поле: подставить предыдущее сообщение из `input_history`, установить `history_pos`
- При нажатии **Down**: подставить следующее (или очистить, если мы в конце)
- `input_history` хранит до 50 последних сообщений (кольцевой буфер)
- При отмене (Escape) сбрасывать `history_pos`

**Тесты:**
- `test_input_history_empty` — Up в пустой истории не падает
- `test_input_history_recall` — отправили → Up → подставилось
- `test_input_history_cycle` — Up/Down циклит
- `test_input_history_no_duplicates` — повторная отправка того же не дублирует
- `test_input_history_max_capacity` — >50 сообщений, old отбрасываются

> **Реальность (2026-12-09): сделано, имена другие.**
>
> | Пункт плана | Факт |
> |---|---|
> | `input_history` / `history_pos` в `App` | ✅ `src/tui.rs:123`, `:125` |
> | пушить в `send_chat` | ✅, но выше по стеку: `push_history(&text)` вызывается в ветке Enter **до** развилки «команда / сообщение» (`src/tui.rs:834`) — значит **slash-команды тоже попадают в историю** (`/theme dark` будет предложен по Up) |
> | Up / Down | ✅ `history_previous` (`:217`) / `history_next` (`:233`), биндинг `KeyCode::Up`/`Down` — `:873–878` |
> | «кольцевой буфер» | ❌ форма другая: `Vec` + `remove(0)` при длине > 50 (`:259–261`) — сдвиг головы, не кольцо. На 50 элементах безразлично |
> | дедуп | ✅, но только относительно **последней** записи (`:255`): `a, b, a` дадут три строки |
> | Escape сбрасывает `history_pos` | ❌ `Esc` в `tui.rs:813` закрывает только контекстное меню; к истории не прикасается. После Up по стрелке вниз надо идти до конца истории либо отправить сообщение |
> | Тесты | ✅, имена: `test_history_empty`, `test_push_history`, `test_push_history_dedup`, `test_history_previous_empty`, `test_history_previous_recall`, `test_history_cycle`, `test_history_max_capacity` (`src/tui.rs:1868–1941`) |

---

## 2. Tab-completion

**Файлы:** `src/completion.rs` (новый), `src/tui.rs`

- При нажатии **Tab** в непустом поле: определить слово под курсором, подставить кандидата
- **Режимы:**
  - Если слово начинается с `/` — подсказка команд (`/help`, `/msg`, `/join`, `/leave`, `/search`, `/clear`, `/topic`, `/theme`, `/quit`)
  - Если слово содержит `@` или JID-like — подсказка JID из ростера и недавних собеседников
  - Иначе — подсказка JID из ростера (быстрый ввод)
- **multi-Tab** — циклический перебор кандидатов
- **Shift+Tab** — обратный цикл
- **Автодополнение** вставляется в текст, курсор перемещается в конец дополненного слова

**Структура:**
- `CompletionEngine` — хранит списки команд, JID-кандидатов
- `App::update_completions()` — обновляет список JID из ростера и recent targets
- `handle_tab()` — основная логика
- `TabState` — хранит текущее состояние цикла: candidates[], current_index, word_being_completed

**Тесты:**
- `test_complete_command` — `/h` → `/help`
- `test_complete_cycle` — Tab → `/h`, Tab → `/help`, Tab → `/history`…
- `test_complete_no_match` — `/zzz` → нет изменений
- `test_complete_empty` — Tab в пустом поле → ничего
- `test_jid_from_roster` — `friend` из `friend@example.org`
- `test_complete_shift_tab` — обратный цикл

> **Реальность (2026-12-09): сделано, API переписан по ходу.**
>
> | Пункт плана | Факт |
> |---|---|
> | `src/completion.rs` | ✅ есть, но это **набор свободных функций**, а не движок: `word_bounds`, `find_candidates`, `apply_completion`, `cycle_tab`, `cycle_shift_tab` (`src/completion.rs:39, 61, 87, 95, 105`) |
> | `CompletionEngine` | ❌ такого типа нет и не было — кандидаты приходят аргументом в `find_candidates` |
> | `App::update_completions()` | ✅ под другим именем: `update_jid_candidates` (`src/tui.rs:266`) — ростер + JID из буферов, кроме `Search`/`Status`/`Debug` |
> | `handle_tab()` | ✅ `handle_tab(&mut self, shift: bool)` (`src/tui.rs:289`); биндинг Tab / Shift+Tab — `:880–884` |
> | `TabState` | ✅ `candidates / current / prefix / suffix` (`src/completion.rs:25`) — поля называются `current`, а не `current_index` |
> | Список команд | Константа `COMMANDS` (`src/completion.rs:8–21`): `help, h, msg, say, target, search, join, leave, topic, clear, theme, mood, quit, q`. **`/occupants` и `/who` в списке нет**, хотя команды реализованы — по Tab они не дополняются |
> | «слово с `@` → JID, иначе тоже JID» | ✅ упрощено до одной ветки: без leading `/` — подстроковый поиск по списку JID без учёта регистра (`contains`, `src/completion.rs:76–80`). Команды — по префиксу (`starts_with`, `:70`) |
> | «курсор перемещается в конец дополненного слова» | ❌ `input.clear()` + `insert_str(вся строка)` (`src/tui.rs:335–336`, `:310–311`) — курсор всегда уезжает в **конец строки**. Если Tab нажат в середине фразы, следующие символы впишутся в конец |
> | Тесты | ✅ 17 тестов в `src/completion.rs`: `test_word_bounds_*`, `test_find_candidates_*`, `test_apply_completion*`, `test_cycle_tab`, `test_cycle_shift_tab`, `test_cycle_empty` — plan-имён нет, покрытие то же |

---

## 3. Search UI (/search в отдельном буфере)

**Файлы:** `src/tui.rs`

- Команда `/search <query>` находит результаты, открывает новый **Search-буфер**
- Search-буфер содержит только найденные сообщения (строка из истории)
- Навигация по search-буферу: обычный скролл + `Enter` на результате → jump к оригинальному буферу
- Буфер помечается как `BufferKind::Search` и не сохраняется между сессиями
- `XmppEvent::SearchResult` приходит с матчами; открывается search buffer и заполняется результатами

**Тесты:**
- `test_search_buffer_creation` — `/search foo` → создан Search-буфер
- `test_search_results_populated` — результаты отображаются
- `test_search_switch_back` — Enter возвращает в исходный буфер

> **Реальность (2026-12-09): маршрутизация и видимость ошибок — сделаны; jump — нет.**
>
> | Пункт плана | Факт |
> |---|---|
> | `/search <query>` | ✅ `src/tui.rs:1511–1524`; посылает `XmppCommand::Search`, пишет в буфер `🔍 Searching for '…'...`. Без аргумента — `Usage: /search <query>` (`src/tui.rs:1523`), пустой запрос в XMPP не уходит. Повторный запрос по тому же тексту переиспользует буфер и очищает старые результаты и `scroll` |
> | «открывает новый Search-буфер» | 🟡 тип не новый: `App::search_buffer_for` (`src/tui.rs:208`) берёт/заводит обычный чат-буфер с псевдо-JID `search:<query>` и меняет ему `kind` на `Search`. Отдельного типа буфера нет — это перекрашенный чат-буфер, но его адрес теперь несёт смысл: `search:<query>` и есть связь «запрос ↔ ответ» |
> | `XmppEvent::SearchResult` | ✅ `src/xmpp.rs:51`: payload `query: Option<String>, results: Vec<String>`. `query` — строка запроса, то есть адрес буфера-получателя; `None` — строка, к поиску не относящаяся (финиш MAM: «MAM: archive replay complete»), ей место в статус-буфере |
> | доставка результатов | ✅ в буфер своего запроса: `handle_xmpp_event` (`src/tui.rs:528–541`) зовёт `search_buffer_for(query)`. Раньше было `rposition` по **последнему** search-буферу: два `/search` в сессии → результаты доезжали до буфера, созданного позже, а не до того, что запросил. Запрос не из TUI (управляющий сокет) теперь тоже находит/создаёт свой буфер — раньше для него search-буфера не появлялось вовсе |
> | ⚠ потерянные сообщения | ✅ закрыто: `send_to_target` (`src/tui.rs:1428`) при неразбираемом адресе пишет в лог `⚠ Not sent to '…': not a JID (…)` — Enter в search-буфере (`current_target = "search:…"`) виден пользователю, а не только в `tracing`. `/msg` с битым JID больше не меняет `current_target` (`src/tui.rs:1472–1485`), `/say` теперь буквально тот же `send_chat` (`src/tui.rs:1471`), чтобы ветки не разъезжались в обработке ошибок |
> | «Enter на результате → jump к оригинальному буферу» | ❌ не реализовано и на текущей модели нереализуемо: `results` — готовые текстовые строки, без id сообщения и без JID, джамить нечем. `jump`/`scroll_to`/`origin` по `src/` — 0 совпадений |
> | «не сохраняется между сессиями» | ✅ формально так, но тривиально: в БД не сохраняется **ни один** буфер — `History::insert` зовёт только `xmpp.rs`, `Buffer::push_message` (`src/buffer.rs:189`) пишет в `Vec<String>`. После рестарта теряются все открытые разговоры, не только поиск |
> | Тесты | ✅ 8 штук (`src/tui.rs:2381–2545`): `test_send_chat_to_search_pseudo_jid_reports_failure`, `test_cmd_msg_invalid_jid_keeps_previous_target`, `test_cmd_search_creates_buffer_for_query`, `test_cmd_search_no_args_shows_usage`, `test_search_result_goes_to_matching_query`, `test_search_result_creates_buffer_for_unknown_query`, `test_search_result_without_query_goes_to_status`, `test_cmd_search_reuses_buffer_and_clears_results`. Плановых имён (`test_search_switch_back`) нет — джампа нет |

---

## 4. Ростер с presence-иконками

**Файлы:** `src/tui.rs`

- Добавить `presence: Option<String>` в `RosterEntry` (show: online/away/dnd/xa)
- `RosterEntry.display` включает иконку: `●` online, `🟡` away, `🔴` dnd, `○` offline
- Цвет иконки берётся из темы (`presence_online`, `presence_away`, `presence_dnd`, `presence_offline`)
- `handle_xmpp_event(Presence)` → обновляет `roster` entry presence
- В tab bar MUC-буфера показывать occupant count, если >0

**Тесты:**
- `test_roster_presence_online` — presence входит, отображается
- `test_roster_presence_away` — обновляется
- `test_roster_presence_offline` — при offline/unavailable

> **Реальность (2026-12-09, обновлено в том же дне): иконки, офлайн и цвета ростера — есть.**
>
> | Пункт плана | Факт |
> |---|---|
> | `presence: Option<String>` | 🟡 тип другой и он строже: `RosterPresence { Online, Away, Dnd, Xa, Offline }` (`src/tui.rs:30–37`), поле `presence: RosterPresence` в `RosterEntry` (`:51–56`) |
> | иконки `● / 🟡 / 🔴 / ○` | 🟡 другие: `● ` online, `○ ` away, `⛔ ` dnd, `◐ ` xa, `– ` offline — `presence_icon` (`src/tui.rs:40–48`). Иконка одна на всю строку, цвета у неё нет |
> | иконка в `display` | ✅ иконка **вклеивается в строку** `display` (`src/tui.rs:405–410`), а рендер ростера печатает именно `display` (`:1692–1706`) |
> | «цвет иконки из темы» | 🟡 половинчато: полей `presence_*` в `Theme` не существует (см. [`THEMES.md`](THEMES.md)), зато ростер **стал цветным** — `ListItem::style()` с `roster_item`, офлайн дополнительно гасится `Modifier::DIM`, текущий адресат — `roster_highlight` + `Modifier::BOLD`; рамка и заголовок блока берут `roster_border` / `roster_title` (`:1698–1719`). Иконка красится цветом своей строки, отдельного цвета presence нет |
> | `handle_xmpp_event(Presence)` обновляет ростер | ✅ `src/tui.rs:374–419`: апдейт по `jid`, иначе `push`; дубликат не плодится |
> | офлайн | ✅ с 2026-12-09: `type ∈ {unavailable, unsubscribe, unsubscribed}` → `RosterPresence::Offline`, и это **важнее** `<show>` (станза ухода со `show=away` — всё равно офлайн). Тест `test_handle_presence_offline` (`src/tui.rs:2059`). ❌ осталось: `type="error"` не разбирается, запись из ростера при уходе не удаляется |
> | откуда вообще ростер | Только из входящих presence-станз. Roster get (XEP-0323) не запрашивается: `roster_get`/`RequestRoster` по `src/` — 0 совпадений. На старте ростер пуст и заполняется по мере входящего presence |
> | occupant count в tab bar | 🟡 сделано через **заголовок буфера**: `title = "{title} [{n}]"` при каждом RoomPresence (`src/tui.rs:456–460`). Условие «если >0» отсутствует — `[0]` тоже печатается. Обрезка заголовка с 2026-12-09 **символьная**: `tab_max_title` / `truncate_chars` / `tab_label` (`src/tui.rs:1061–1097`) считают колонки через `Span::width()`, рендер таб-бара и хит-тест клика строят подпись одной `tab_label`. Panic «byte index N is not a char boundary» (срез `&buf.title[..k]` по байтам, воспроизводился на `/search привет` в 49 колонках при трёх буферах) **устранён**, закрыт тестами `test_truncate_chars_utf8`, `test_tab_label_width_is_columns_not_bytes`, `test_tab_bar_renders_utf8_title` (`src/tui.rs:2861, 2877, 2929`) |
> | ⚠ чего не хватает в таб-баре | Таб-бар **не прокручивается к активной вкладке**: на узком терминале третья и далее вкладки не попадают в отрисованные колонки, и активный буфер на экране не видно (в `test_tab_bar_renders_utf8_title` — причина, почему он проверяется на 40 колонках, а не на 24) |
> | Тесты | ✅ `test_handle_presence_available`, `test_handle_presence_away`, `test_handle_presence_offline`, `test_handle_presence_duplicate_not_added`, плюс `test_roster_width_clamped` / `test_roster_width_reaches_screen` (`src/tui.rs:2897, 2908`) и тесты таб-бара выше. Пиксельные проверки ростера есть только на ширину колонок: `TestBackend` в этих тестах читает `Cell::symbol()`, цвета не проверяются |

---

## 5. MUC occupant list

**Файлы:** `src/tui.rs`

- `RosterEntry` получает поле `rooms: Vec<String>` (комнаты, где виден пользователь) — для roster
- Команда `/occupants` (или `/who`) показывает список участников в открытой MUC-комнате
- Список открывается в отдельном буфере (или popup), показывая: JID, affiliation (owner/admin/member), role (moderator/participant), presence
- При входе/выходе из комнаты список обновляется
- `RoomPresence` уже содержит `jid`, `affiliation`, `role`, `available` — нужно сохранять в `room_occupants` и показывать

**Тесты:**
- `test_occupants_list` — `/occupants` для MUC-буфера показывает список
- `test_occupants_non_muc` — для 1-на-1 буфера пишет ошибку

> **Реальность (2026-12-09): список ников есть, «списка участников» нет.**
>
> | Пункт плана | Факт |
> |---|---|
> | `/occupants` / `/who` | ✅ обе ветки в одном матче (`src/tui.rs:1529–1543`) |
> | «отдельный буфер или popup» | ❌ вывод едет в **текущий** чат-лог (`active_chat_log_mut`): `👥 N occupants:` + `  • nick` |
> | JID + affiliation + role + presence | ❌ хранится только ник: `room_occupants: HashMap<String, Vec<String>>` (`src/tui.rs:117`). `XmppEvent::RoomPresence { room, nick, available }` (`src/xmpp.rs:43`) — в самом событии нет ни `jid`, ни `affiliation`, ни `role`. Плановая фраза «RoomPresence уже содержит jid, affiliation, role» **неверна**: `affiliation` по `src/` не встречается вовсе, а разбор в `xmpp.rs:666–672` из stanza берёт только `from.resource()` и `type_` |
> | обновление при входе/выходе | ✅ `src/tui.rs:448–455`: `available` → push (с дедупом), иначе `retain` |
> | `RosterEntry.rooms: Vec<String>` | ❌ поля нет — в структуре три (`jid`, `display`, `presence`) |
> | «для 1-на-1 пишет ошибку» | 🟡 не так: проверка — `active.jid.is_some()`, а у приватного буфера jid есть → печатается «ℹ No occupant info available for this room.» (`src/tui.rs:1534`). «Not a MUC room — no occupants.» (`:1542`) достижимо только в буфере без JID (Status/Roster) |
> | ⚠ как определяется «это MUC» | Эвристикой `from.resource().is_some() && type != error` (`src/xmpp.rs:666–672`) — по наличию ресурса, а не по домену `conference`/payload `muc#user`. Любой presence с ресурсом (`contact@example.org/mobile`) заводится как «комната contact@example.org, ник mobile», а `type="unavailable"` с ресурсом — как «занимает/покидает» её. Счётчик в заголовке буфера (`tui.rs:456–460`) растёт от чужих девайсов |
> | Тесты | ❌ `test_occupants_list` / `test_occupants_non_muc` не написаны; `/occupants` не покрыт |

---

## 6. Поиск внутри буфера (Ctrl+F) — stretch goal

**Файлы:** `src/tui.rs`

- `Ctrl+F` открывает строку поиска в статус-баре
- Ввод текста → выделение совпадений в сообщениях
- `Enter`/`Shift+Enter` — навигация между совпадениями
- `Escape` — закрыть поиск
- Выделение через `Modifier::REVERSED` или цветной bg

**Тесты:** опционально, сложно в TestBackend

> **Реальность (2026-12-09): ❌ не начиналось.**
>
> `Ctrl` как модификатор в обработке клавиш не биндится ни под одну клавишу
> (`src/tui.rs` — 0 совпадений), состояния вида `search_query`/`search_bar` в
> `App` нет, `Modifier::REVERSED` в `tui.rs` не встречается (модификаторы
> существуют только внутри `theme.rs`). Единственный поиск — `/search` из
> пункта 3, то есть MAM/FTS5, а не по открытому буферу. Заодно и `Ctrl+C`
> ничем не занят — он проходит сквозь `crossterm` как обычная клавиша, поэтому
> из клиента выходят через `q` на пустой строке или `/quit` (см. README).

---

## Порядок реализации

План не жёсткий, но рекомендованный:
1. Input history — простейший, немедленный профит
2. Tab-completion — самый большой UX-буст
3. Search UI — доводит /search до ума
4. Ростер presence — визуальный фидбек
5. MUC occupant list — завершённость MUX UX

> **Итог по состоянию на 2026-12-09.** Пункты 1 и 2 закрыты полностью (с
> оговорками про курсор после Tab и про попадание slash-команд в историю
> ввода). Пункт 3 закрыт в части маршрутизации и видимости ошибок (2026-12-09):
> `query` в `SearchResult`, доставка в запрашивающий буфер, Enter в
> search-буфере больше не теряет сообщение молча. Не хватает самой интересной
> части — jump к оригинальному буферу: для неё в `results` нет ни id, ни JID,
> то есть правка упирается в формат payload, а не в отсутствие обработчика.
> Пункт 4 закрыт в части иконок, офлайна и цвета ростера (2026-12-09);
> не хватает цветов presence в теме и roster get — ростер по-прежнему наполняется
> только входящими presence-станзами. Пункт 5 — список ников, без аффилиаций,
> ролей и JID, плюс эвристика «MUC = есть ресурс». Пункт 6 — не начат.
>
> Что отсюда следует по порядку работ: поиск (пункт 3) из очереди снят, дальше —
> `affiliation`/`role` в `RoomPresence` и детект MUC по payload (`muc#user`),
> затем jump для результатов поиска (нужен структурированный payload вместо
> `Vec<String>`), и лишь потом Ctrl+F. Дешёвые правки этого дня — ветка `Offline`
> и `.style()` на ростере — уже сделаны; их здесь больше нет.
>
> Опечатка в исходном тексте: «MUX UX» в пункте 5 — имелась в виду MUC.

