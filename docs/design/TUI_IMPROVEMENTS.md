> Язык:**русский** | [简体中文](TUI_IMPROVEMENTS.zh-CN.md)

# TUI Improvements — план реализации

> **Сверка с кодом — 2026-12-09.** Документ — план, написанный до
> реализации; он описывает намерение, а не текущее дерево. Из шести пунктов
> закрыто три, ещё два — наполовину. У каждого раздела ниже стоит блок
> «Реальность» с фактическими именами сущностей, поведением и тестами.
>
> Имена из плана **`CompletionEngine`, `App::update_completions()`,
> `test_input_history_*`, `test_complete_*`, `test_search_buffer_*`,
> `test_occupants_*` в коде отсутствуют** — искать по ним бесполезно, реальные
> имена приведены в разделах (для `/occupants` это `test_cmd_occupants_*`).
>
> **Повторная сверка — 2026-12-20.** Сняты три устаревших утверждения:
> `type="error"` разбирается с 2026-12-09, ростер запрашивается на коннекте с
> 2026-12-10, удаление контакта есть (`/remove` с 2026-12-12, входящий
> roster-пуш — с 2026-12-20). Ссылки на `src/tui.rs` ниже — **исторические**:
> в этот файл код больше не пишется (с 2026-12-15, `e42825f` — «Phase 1-4:
> модульная структура, трейты, XEP-нейминг»); `App` и обработчик событий живут в `src/app/` (`mod.rs`,
> `event.rs`, `commands.rs`), вкладки и ростер — в `src/ui/`, буферы — в
> `src/buffer.rs`, тесты ростера и presence — в `src/app_tests.rs`.
>
> | № | Пункт | Статус |
> |---|---|---|
> | 1 | Input history (Up/Down) | ✅ (с 2026-12-20 неотправленный черновик больше не стирается) |
> | 2 | Tab-completion | ✅ |
> | 3 | Search UI в отдельном буфере | 🟡 |
> | 4 | Ростер с presence-иконками | 🟡 (иконки, офлайн, цвета ростера и roster get на коннекте есть; отдельных цветов presence — нет) |
> | 5 | MUC occupant list | ✅ (ник + `affiliation`/`role`/jid участника, буфер комнаты помечается `BufferKind::Muc`) |
> | 6 | Поиск внутри буфера (Ctrl+F) | ✅ (реализован 2026-12-14 — см. §6 ниже и `SEARCH_IMPROVEMENTS.md` §2; строка «❌» здесь пережила реализацию на шесть дней. С 2026-12-20 закрытие **открытой** вкладки гасит поиск, закрытие соседней — оставляет его живым) |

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
> | `input_history` / `history_pos` в `App` | ✅ `App.input_history` / `App.history_pos` (`src/tui.rs`) |
> | пушить в `send_chat` | ✅, но выше по стеку: `push_history(&text)` вызывается в ветке Enter **до** развилки «команда / сообщение» (вызов `app.push_history` в обработчике `Event::Key` внутри `run_loop`) — значит **slash-команды тоже попадают в историю** (`/theme dark` будет предложен по Up) |
> | Up / Down | ✅ `history_previous` / `history_next` (`src/tui.rs`), биндинг `KeyCode::Up`/`Down` в обработчике `Event::Key`. С 2026-12-09 оба сбрасывают `tab_state` (`test_history_navigation_drops_tab_cycle`): они меняют строку целиком, а цикл Tab-дополнения относился к прежней и портил вызванную строку следующим Tab |
> | «кольцевой буфер» | ❌ форма другая: `Vec` + `remove(0)` при длине > 50 (`push_history`) — сдвиг головы, не кольцо. На 50 элементах безразлично |
> | дедуп | ✅, но только относительно **последней** записи (`push_history`): `a, b, a` дадут три строки |
> | правка подставленного закрывает прогулку | ✅ с 2026-12-20: `on_typed` зовёт `App::end_history_walk_if_edited` (`src/app/mod.rs`). До этого текст подставлялся стрелкой вверх, человек дописывал пару символов, а `history_pos` оставался в середине истории — стрелка вниз считала, что ушла «за конец», и вставляла припаркованный черновик, стирая ровно напечатанное. Критерий — рассогласование текста поля с подставленным, а не сам факт нажатия: движение каретки стрелками влево/вправо тоже доходит до `on_typed` и прогулку обязано оставлять. Тесты: `test_editing_a_recalled_message_ends_the_history_walk`, `test_moving_the_caret_inside_a_recalled_message_keeps_the_history_walk` (`src/history.rs`) |
> | Escape сбрасывает `history_pos` | ✅ с 2026-12-20: `App::cancel_history_walk` (`src/app/mod.rs`) — первая ступенька ветки `KeyCode::Esc`, раньше переключения фокуса на ростер/участников. Возвращает припаркованный черновик в поле и гасит `history_pos`; `false` (прогулки нет) — и Esc занимается обычным делом, так что один Esc по-прежнему равен одному действию, как в остальных ступеньках его лестницы (TOFU → контекстное меню → режим поиска Ctrl+F → режим копирования → возврат фокуса из ростера/участников → попап дополнения → история ввода → ростер/участники). Тест `test_escape_gives_the_parked_draft_back_and_ends_the_walk` (`src/history.rs`) проверяет метод и контракт `bool`: ветку `run_loop` целиком тест увидеть не может, цикл приватен. Прежняя формулировка «Esc закрывает только контекстное меню» к этому моменту уже была неверна — меню там давно не единственный пункт |
> | Тесты | ✅, имена: `test_history_empty`, `test_push_history`, `test_push_history_dedup`, `test_history_previous_empty`, `test_history_previous_recall`, `test_history_cycle`, `test_history_max_capacity` (`src/tui.rs`) |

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
> | `src/completion.rs` | ✅ есть, но это **набор свободных функций**, а не движок: `word_bounds`, `find_candidates`, `apply_completion`, `cursor_after`, `cycle_tab`, `cycle_shift_tab` |
> | `CompletionEngine` | ❌ такого типа нет и не было — кандидаты приходят аргументом в `find_candidates` |
> | `App::update_completions()` | ✅ под другим именем: `update_jid_candidates` — ростер + JID из буферов, кроме `Search`/`Status`/`Debug` |
> | `handle_tab()` | ✅ `handle_tab(&mut self, shift: bool)` + `place_cursor_after`; биндинг Tab / Shift+Tab — в обработчике `Event::Key` (`KeyCode::Tab`) |
> | `TabState` | ✅ `candidates / current / prefix / suffix` — поля называются `current`, а не `current_index` |
> | Список команд | Константа `COMMANDS`: `help, h, msg, say, target, search, join, leave, topic, occupants, who, clear, theme, mood, quit, q`. `occupants`/`who` доехали 2026-12-09: обе команды работали, но Tab их не дополнял |
> | «слово с `@` → JID, иначе тоже JID» | ✅ упрощено до одной ветки: без leading `/` — подстроковый поиск по списку JID без учёта регистра (`contains`). Команды — по префиксу (`starts_with`) |
> | «курсор перемещается в конец дополненного слова» | ✅ с 2026-12-09: после `clear()` + `insert_str()` каретка ставится явно — `completion::cursor_after` + `CursorMove::Jump` (`place_cursor_after`). До этого она всегда уезжала в конец строки, и Tab в середине фразы перекидывал её через хвост |
> | Позиция курсора ↔ байты | Было: **падение клиента**. `TextArea::cursor()` отдаёт позицию в **символах** внутри своей строки, а `word_bounds` резал строку **по байтам** под этим индексом — Tab на строке с кириллицей до курсора валил с `byte index 14 is not a char boundary`. Стало: `word_bounds` принимает символы и возвращает границы строго на границе символа, `handle_tab` пересчитывает индекс в склеенный буфер. Многострочная половина того же дефекта этим фиксом не вылечилась — см. строку ниже |
> | Многострочная вводная зона и границы слова | Было: **Tab дополнял не то слово**. `handle_tab` подаёт всю вводную зону одной строкой (`lines().join("\n")`), а `word_bounds` считал разделителями только пробел и таб — на второй строке «слово» тянулось через перевод строки до первой, и дополнялось то, что давно уехало из-под каретки. Многострочный ввод достижим Enter'ом с модификатором и вставкой из буфера, так что это не теоретический случай. Стало: константа `SEPARATORS = [' ', '\t', '\n']`. Заодно первый Tab пересобирает строку через `completion::apply_completion` — функция была написана, документирована, покрыта двумя тестами и ни разу не вызывалась: обратный цикл собирал `prefix + кандидат + suffix` руками, а прямой резал строку своими срезами. Тесты `test_word_bounds_stops_at_a_newline` (`src/completion.rs`) и `test_tab_completes_only_the_line_under_the_cursor` (`src/tui.rs`) |
> | Цикл по кандидатам | Было: **падение клиента**. `handle_tab` заводил `TabState { current: 1 }` («первый уже применили»), а `cycle_tab` читал `candidates[state.current]` **до** взятия по модулю: при единственном кандидате это `candidates[1]` при `len == 1` → `index out of bounds: the len is 1 but the index is 1` ровно на втором Tab после уникального дополнения (`/the` → Tab → Tab). Стало: индекс нормализуется до обращения к списку в обеих сторонах цикла, а `handle_tab` ставит `current: 1 % n`. Тесты `test_cycle_with_out_of_range_index_wraps_instead_of_panicking` (`src/completion.rs`) и `test_second_tab_on_unique_candidate_does_not_panic` (`src/tui.rs`) |
> | Состояние цикла и чужие правки ввода | ✅ с 2026-12-09 `history_previous`/`history_next` сбрасывают `tab_state`: они заменяют строку целиком, а `prefix`/`suffix` из цикла относятся к прежней — следующий Tab собирал `prefix + кандидат + suffix` и затирал только что вызванную из истории строку. Любая другая правка строки сбрасывала цикл и раньше (ветка `_ =>` в обработчике клавиш, `Event::Paste`) |
> | Тесты | ✅ 24 теста в `src/completion.rs` (`test_word_bounds_*`, `test_find_candidates_*`, `test_apply_completion*`, `test_cycle_tab`, `test_cycle_shift_tab`, `test_cycle_empty`, `test_cycle_with_out_of_range_index_wraps_instead_of_panicking`, `test_cursor_after_is_char_position`, `test_word_bounds_stops_at_a_newline`) + пять таб-тестов в `src/tui.rs`: `test_tab_completion_on_multibyte_line`, `test_tab_completion_mid_phrase_keeps_tail_and_cursor`, `test_tab_completion_uses_cursor_line`, `test_second_tab_on_unique_candidate_does_not_panic`, `test_tab_completes_only_the_line_under_the_cursor` (и ещё `test_history_navigation_drops_tab_cycle` — за состояние цикла) — plan-имён нет, покрытие то же |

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

> **Реальность (2026-12-09): маршрутизация и видимость ошибок — сделаны; jump —
> нет (не актуально с 2026-12-28, см. пополнение в таблице).**
>
> | Пункт плана | Факт |
> |---|---|
> | `/search <query>` | ✅ ветка `"/search"` в `handle_command`: посылает `XmppCommand::Search`, пишет в буфер `🔍 Searching for '…'...`. Без аргумента — `Usage: /search <query>` (отдельная ветка того же `match`), пустой запрос в XMPP не уходит. Буфер переиспользуется по тексту запроса, а старые результаты выбрасывает `search_buffer_for` — см. строку ниже |
> | «открывает новый Search-буфер» | 🟡 тип не новый: `App::search_buffer_for` берёт/заводит обычный чат-буфер с псевдо-JID `search:<query>` и меняет ему `kind` на `Search`. Отдельного типа буфера нет — это перекрашенный чат-буфер, но его адрес теперь несёт смысл: `search:<query>` и есть связь «запрос ↔ ответ», и на нём же держится очистка |
> | `XmppEvent::SearchResult` | ✅ `src/xmpp.rs`: payload `query: Option<String>, results: Vec<String>`. `query` — строка запроса, то есть адрес буфера-получателя; `None` — строка, к поиску не относящаяся (финиш выгрузки MAM: «MAM: archive replay complete», либо «MAM: archive replay incomplete (page limit, no RSM paging)», когда сервер остановился на лимите страницы; `<fin/>` XEP-0313 §4 приезжает в `<iq type='result'/>` и с 2026-12-09 ищется именно там — `mam_fin_status`), ей место в статус-буфере |
> | доставка результатов | ✅ в буфер своего запроса: `handle_xmpp_event` (`src/tui.rs`) зовёт `search_buffer_for(query)`. Раньше было `rposition` по **последнему** search-буферу: два `/search` в сессии → результаты доезжали до буфера, созданного позже, а не до того, что запросил. Запрос не из TUI (управляющий сокет) теперь тоже находит/создаёт свой буфер — раньше для него search-буфера не появлялось вовсе |
> | ⚠ «в буфере только последний ответ» (2026-12-09) | ✅ закрыто: очистка жила в ветке `/search`, а вторую дверь в тот же буфер открыл обработчик `XmppEvent::SearchResult` — запрос, пришедший не из TUI (управляющий сокет), вообще не проходит через `handle_command`. Второй ответ на тот же запрос дописывался под первый, а `scroll`, отмеренный от уже выброшенного конца, рисовал пустой буфер там, где только что появились результаты. Теперь инвариант в одном месте: `App::search_buffer_for` зовёт `Buffer::clear_lines`, и тот уносит `scroll` с `unread` вместе со строками — все три поля вычислены друг по другу. Тесты: `test_second_search_result_replaces_the_previous_one`, `test_new_search_results_reset_the_scroll`. Побочно `/clear` зовёт тот же метод: набор полей, обязанных уходить вместе, перестал быть договорённостью, расписанной по двум веткам |
> | ⚠ потерянные сообщения | ✅ закрыто: `send_to_target` (`src/tui.rs`) при неразбираемом адресе пишет в лог `⚠ Not sent to '…': not a JID (…)` — Enter в search-буфере (`current_target = "search:…"`) виден пользователю, а не только в `tracing`. `/msg` с битым JID больше не меняет `current_target` (`src/tui.rs`), `/say` теперь буквально тот же `send_chat` (`src/tui.rs`), чтобы ветки не разъезжались в обработке ошибок |
> | «Enter на результате → jump к оригинальному буферу» | ❌ не реализовано и на текущей модели нереализуемо: `results` — готовые текстовые строки, без id сообщения и без JID, джамить нечем. `jump`/`scroll_to`/`origin` по `src/` — 0 совпадений |
> | ⚠ пополнение к двум строкам выше (2026-12-28) | закрыто: payload стал структурированным — `XmppEvent::SearchResult { query, items: Vec<SearchResultItem>, lines }` (`src/xmpp/mod.rs`), а jump делает `App::search_item_at_line`: Enter в буфере выдачи раскрывает строку в `(jid, timestamp)` и открывает разговор. Подробности — `SEARCH_IMPROVEMENTS.md` (фаза 1, пункты 1.1–1.8) |
> | «не сохраняется между сессиями» | ✅ формально так, но тривиально: в БД не сохраняется **ни один** буфер — `History::insert` зовёт только `xmpp.rs`, `Buffer::push_message` (`src/buffer.rs`) пишет в `Vec<String>`. После рестарта теряются все открытые разговоры, не только поиск |
> | ✅ текст запроса → FTS5 (2026-12-09) | В `messages_fts MATCH` теперь идёт выражение из `fts5_expression` (`src/history.rs`), а не строка из `/search`. До этого FTS5 разбирал пользовательский текст как собственный синтаксис: `/search https://example.org/a?b=1` давало `no such column: https`, а `NOT`, висячее `AND`, `example OR`, `-привет` или одиночная `"` — `fts5: syntax error`; в чате появлялось `⚠ Search error: …` вместо результатов. Теперь каждое слово — фраза в кавычках (кавычка внутри удваивается), слова объединяются И, а запрос без слов возвращает пустой список, а не «всю базу» и не ошибку. Тесты: `test_search_survives_fts5_syntax_characters`, `test_search_empty_query_returns_nothing` |
> | Тесты | ✅ 10 штук в `tui::tests`: `test_send_chat_to_search_pseudo_jid_reports_failure`, `test_cmd_msg_invalid_jid_keeps_previous_target`, `test_cmd_search_creates_buffer_for_query`, `test_cmd_search_no_args_shows_usage`, `test_search_result_goes_to_matching_query`, `test_search_result_creates_buffer_for_unknown_query`, `test_search_result_without_query_goes_to_status`, `test_cmd_search_reuses_buffer_and_clears_results`, `test_second_search_result_replaces_the_previous_one`, `test_new_search_results_reset_the_scroll`. Плановых имён (`test_search_switch_back`) нет — джампа нет |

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
> | `presence: Option<String>` | 🟡 тип другой и он строже: `RosterPresence { Online, Away, Dnd, Xa, Offline }` (`src/tui.rs`), поле `presence: RosterPresence` в `RosterEntry` (`src/tui.rs`) |
> | иконки `● / 🟡 / 🔴 / ○` | 🟡 другие: `● ` online, `○ ` away, `⛔ ` dnd, `◐ ` xa, `– ` offline — `presence_icon` (`src/tui.rs`). Иконка одна на всю строку, цвета у неё нет |
> | иконка в `display` | ✅ иконка **вклеивается в строку** `display` (`src/tui.rs`), а рендер ростера печатает именно `display` (`ui`, `src/tui.rs`) |
> | «цвет иконки из темы» | 🟡 половинчато: полей `presence_*` в `Theme` не существует (см. [`THEMES.md`](THEMES.md)), зато ростер **стал цветным** — `ListItem::style()` с `roster_item`, офлайн дополнительно гасится `Modifier::DIM`, текущий адресат — `roster_highlight` + `Modifier::BOLD`; рамка и заголовок блока берут `roster_border` / `roster_title` (`ui`). Иконка красится цветом своей строки, отдельного цвета presence нет |
> | `handle_xmpp_event(Presence)` обновляет ростер | ✅ `src/tui.rs`: апдейт по **голому** JID (`from.to_bare()`, поиск дубля по нему), иначе `push`. Раньше запись ключевалась полным `from`, то есть один контакт размножался в строку на каждый девайс (`alice/laptop`, `alice/phone`); тест `test_handle_presence_resource_does_not_split_roster` (`src/tui.rs`) |
> | офлайн | ✅ с 2026-12-09: `type ∈ {unavailable, unsubscribe, unsubscribed}` → `RosterPresence::Offline`, и это **важнее** `<show>` (станза ухода со `show=away` — всё равно офлайн). Тест `test_handle_presence_offline` (`src/app_tests.rs`). Утверждения «`type="error"` не разбирается» и «запись из ростера при уходе не удаляется» **устарели** (сняты 2026-12-20): `error` разобран с того же дня и того же коммита (`f9cccf5`) — это отказ на нашу станцию, а не весть о доступности (RFC 6121 §4.7.1), поэтому он печатается в Status с текстом условия (`presence_error_text`), ростер не трогается; тест `test_a_presence_error_does_not_make_the_room_a_contact`. Запись при `unavailable` не удаляется **намеренно** — офлайн ≠ удаление. Удаляют её два пути: `/remove <jid>` (с 2026-12-12, `41dc106`; `XmppCommand::RosterRemove` → `<item subscription='remove'/>`, RFC 6121 §2.5.1; тест `t_roster_remove_clears_history_for_that_contact_only` в `src/history_chain_tests.rs`) и серверный roster-пуш с тем же `subscription='remove'` (с 2026-12-20, `XmppEvent::RosterItemRemoved`) |
> | откуда вообще ростер | Три источника, а не один. (1) **Roster get на коннекте** — с 2026-12-10 (`0d8951b`): `Iq::Get` с `<query xmlns='jabber:iq:roster'/>` сразу после авторизации (RFC 6121 §2.2 «Retrieving the Roster on Login», синтаксис — §2.1.3), ответ разбирает `parse_roster_query` → `XmppEvent::Roster`. (2) **Roster push** — `Iq::Set` с тем же namespace (§2.1.6): обычные записи → `Roster`, `subscription='remove'` → `RosterItemRemoved` (с 2026-12-20; до этого удаление с другого устройства превращалось в безымянную запись и контакт воскресал при следующем запуске — история переписки-то на диске оставалась). (3) **Входящий presence** — добавляет или обновляет запись, если контакта в ростере нет. Не реализовано: roster versioning (RFC 6121 §2.6 / XEP-0237; §2.1.1 `ver`) и отдельный цвет presence в теме. Два долга §2.1.6 закрыты 2026-12-20: `from` пуша сверяется с bare JID аккаунта, а чужой пуш отклоняется без применения данных (`roster_push_authorized`; тесты `test_a_roster_push_from_another_account_is_ignored`, `test_a_roster_push_from_my_own_resource_is_trusted`), а принятый пуш подтверждается пустым `<iq type='result'/>` с его `id` (`roster_push_ack`, тест `test_a_roster_push_is_answered_with_an_empty_result`) — до этого входящий `Iq::Set` из ростера разбирался и гасился молча, что сервер читает как недоставленную станцию. Общая ветка неотвеченных `iq type='set'` теперь отвечает `cancel`/`service-unavailable` (`iq_service_unavailable`, RFC 6120 §8.2.3 п. 3 — ответ на каждый `get`/`set`, и §8.3.3.19 — `service-unavailable` с типом `cancel`; тест `test_an_unhandled_iq_set_is_refused_not_ignored`) — туда же попадает и чужой пуш |
> | occupant count в tab bar | 🟡 сделано через **заголовок буфера**: `title = "{title} [{n}]"` при каждом RoomPresence (`handle_xmpp_event`, `XmppEvent::RoomPresence`). Условие «если >0» отсутствует — `[0]` тоже печатается. С 2026-12-09 у комнаты есть и **тип**: буфер заводится/повышается до `BufferKind::Muc`, поэтому перед именем в таб-баре появляется `#` (`tab_label`) — раньше вариант `Muc` не создавался никто, и `#` не печатался никогда. Обрезка заголовка с 2026-12-09 **символьная**: `tab_max_title` / `truncate_chars` / `tab_label` считают колонки через `Span::width()`, рендер таб-бара и хит-тест клика строят подпись одной `tab_label`. Panic «byte index N is not a char boundary» (срез `&buf.title[..k]` по байтам, воспроизводился на `/search привет` в 49 колонках при трёх буферах) **устранён**, закрыт тестами `test_truncate_chars_utf8`, `test_tab_label_width_is_columns_not_bytes`, `test_tab_bar_renders_utf8_title` |
> | ✅ прокрутка к активной (2026-12-09) | Таб-бар стал **оконным**: `tab_widths` считает ширины всех вкладок, `tab_window` возвращает непрерывный отрезок `[first, last)`, в который активная вкладка входит всегда, — свободные колонки сначала добираются вправо (новые буферы правее), затем влево. Обрезанные края помечаются `…` (`TAB_EDGE`, блок ` │ …` резервируется в ширине заранее, поэтому строка за терминал не вылезает), а заголовок больше не сжимается до нечитаемого: `tab_max_title` снизу держит `TAB_MIN_TITLE` колонок, дальше режет именно окно. Рендер и хит-тест берут одно окно из `tab_visible_range` — два разных означали бы клик не в ту вкладку. Тесты: `test_tab_window_all_fit_is_untouched`, `test_tab_window_always_contains_active`, `test_tab_window_degenerate_input`, `test_tab_buffer_at_follows_the_window`, `test_tab_bar_scrolls_to_active_tab`. Честная цена: на 40 колонках и десяти буферах видно две вкладки, а шесть обрезанных — колесом по таб-бару или `Alt+n`/`Alt+p` |
> | Тесты | ✅ `test_handle_presence_available`, `test_handle_presence_away`, `test_handle_presence_offline`, `test_handle_presence_duplicate_not_added`, плюс `test_roster_width_clamped` / `test_roster_width_reaches_screen` и тесты таб-бара выше. Пиксельные проверки ростера есть только на ширину колонок: `TestBackend` в этих тестах читает `Cell::symbol()`, цвета не проверяются |
> | ✅ прокрутка и конечность буфера (2026-12-09) | Три дефекта, общих с геометрией выше по природе — «одной вещью в двух местах». (1) **Направление колеса**: `scroll` чата — смещение от нового конца, `roster_offset` ростера — от начала, а знак нигде не разворачивался, поэтому колесо вниз уходило в историю чата и одновременно вниз по ростеру (один жест — два разных смысла в двух панелях экрана); теперь знак отдаёт `chat_scroll_delta`. (2) **Ограничители**: ветка `PageUp`/`PageDown` делала `scroll ± 10` без потолка — окно уезжал за первое сообщение, `chat_end` обнулялся и чат рисовался пустым экраном; теперь клавиатура и колесо идут через `scroll_chat` с клампом `[0 .. len - chat_inner.height]`. (3) **Непрочитанные и длина**: правило «`scroll > 0` → unread» жило в `Buffer::push`, а всё приложение писало через `BufferManager::push_message`, который миную него делал `messages.push` — счётчика «пришло, пока листаешь» не было никогда; плюс `Vec` строк не был ограничен вовсе (MUC или MAM-докачка за неделю = рост до свопа). Теперь `push_message` зовёт `push`, там же потолок `MAX_BUFFER_LINES` (2000, режется голова, `scroll` подтягивается в границы), `total_unread` не считает активный буфер (как и обещал doc-комментарий), а окно чата режет одна функция `Buffer::visible_window` — из неё же берут строки `ui()` и `message_at_point`. Тесты: `test_chat_wheel_direction_matches_the_roster`, `test_scroll_chat_is_clamped_at_both_ends`, `test_push_message_marks_unread_while_scrolled_back`, `test_total_unread_excludes_the_active_buffer`, `test_buffer_history_is_capped_and_scroll_stays_valid`, `test_visible_window_agrees_with_lines_and_clamps`
> | ✅ единая геометрия экрана и мыши (2026-12-09) | Мышиный хит-тест был отдельной реализацией той же раскладки — и расходился с рендером во всём, где есть магическое число: окно сообщений считалось как «200 строк от таб-бара» вместо `[end - chat_inner.height .. end)`, индекс строки ростера не учитывал верхнюю рамку блока, лимит прокрутки чата брался из `main_height - 2` (≈3 строки расхождения, зависящие от видимости таба), меню рисовалось в 22 колонки, а хит-тестилось в 20, его кламп `x.min(58)` не совпадал с клампом рендера, а `item_idx = row - y - 1` на `u16` давало переполнение при клике по верхней рамке (panic в debug). Теперь `screen_layout()` отдаёт `Screen` (`tab`/`roster`/`roster_inner`/`chat`/`chat_inner`/`input`/`status`), из которого живут и `ui()`, и `handle_mouse`; индекс сообщения — `message_at_point`, индекс пункта меню — из `menu_rect(...).inner(Margin::new(1,1))`, ширина меню — `MENU_WIDTH`. Колонка клика в строке лога сравнивается с шириной слова **в ячейках** (`words_in_cells`), а не с байтовым смещением: раньше кириллица перед ссылкой ломала попадание в URL/JID. Мёртвое поле `App::last_click` (двойного клика нет, не читалось) удалено. Тесты: `test_screen_layout_geometry`, `test_message_at_point_uses_rendered_window`, `test_message_at_point_below_last_message`, `test_context_menu_click_covers_rendered_width`, `test_context_menu_border_click_is_not_an_item`, `test_menu_rect_clamped_to_screen`, `test_context_menu_target_is_recomputed`, `test_find_url_in_line_multibyte_prefix`, `test_find_url_in_line_wide_chars`, `test_find_jid_in_line_multibyte_prefix`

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

> **Реальность (2026-12-09): список участников есть — ник, affiliation, role, JID.**
>
> | Пункт плана | Факт |
> |---|---|
> | `/occupants` / `/who` | ✅ обе ветки в одном матче (`src/tui.rs`) |
> | «отдельный буфер или popup» | ❌ как и было: вывод едет в **текущий** чат-лог (`active_chat_log_mut`): `👥 N occupants:` + `  • alice (@owner, moderator, dnd, alice@example.org)`, отсортировано по нику без учёта регистра. Отдельного окна нет — список остаётся текстом в логе |
> | JID + affiliation + role + presence | ✅ все четыре: `Occupant { nick, jid, affiliation, role, show }` (`src/app/mod.rs`), `room_occupants: HashMap<String, Vec<Occupant>>` (`room_occupants`). Значения приходят из `<item>` нагрузки `muc#user`: `extract_muc_item` (`src/xmpp.rs`) читает атрибуты `jid`/`affiliation`/`role` **как строки**, а не через `MucUser::try_from` — типизированный парсер отбрасывает весь `x`-элемент, если `item/@jid` не разбирается как full JID, то есть теряет и аффилиацию вместе с JID (`test_extract_muc_item_survives_unparsable_item_jid`). `none` по XEP-0045 означает «не выдано», поэтому при печати пропускается. Доступность (`show`, XEP-0045 §7.7) доезжает с 2026-12-20: `presence_show_name` отдаёт слово протокола (`away`/`chat`/`dnd`/`xa`) вместо `Debug` перечисления, а сборку события целиком проверяет `test_room_presence_event_carries_availability_and_item` (`src/xmpp/mod.rs`) — разбор комнатного presence'а вынесен в `room_presence_event`, иначе «доехал ли show» было нечем проверить. В карточке `Occupant.show` поле присваивается **безусловно**, в отличие от полей `<item/>`: станция без `<show/>` означает «снова доступен», а не «сервер ничего не прислал» (`test_room_presence_tracks_occupant_availability`) |
> | обновление при входе/выходе | ✅ `src/tui.rs`: `available` → upsert по нику (непустые `jid`/`affiliation`/`role` дописываются в уже известную запись — presence без нагрузки не затирает то, что пришло раньше), иначе `retain` по нику. Заголовок буфера — `title = "{title} [{n}]"` |
> | `RosterEntry.rooms: Vec<String>` | ❌ поля нет — в структуре три (`jid`, `display`, `presence`) |
> | «для 1-на-1 пишет ошибку» | ✅ с 2026-12-09: гейт — **тип** активного буфера (`active.kind == BufferKind::Muc`, `src/tui.rs`), а не наличие JID. Личный чат честно отвечает `ℹ Not a MUC room — no occupants.`; комната, от которой ещё не было ни одного presence, — `ℹ No occupant info available for this room.`. Раньше проверка была `active.jid.is_some()`, а JID есть у любого чата → в приватном разговоре печаталось «No occupant info available for **this room**», то есть клиент врал. Тесты `test_cmd_occupants_in_private_chat_says_not_a_room`, `test_cmd_occupants_lists_roles`, `test_cmd_occupants_of_room_without_presence_is_honest` |
> | ⚠ как определяется «это MUC» | ✅ с 2026-12-09: по нагрузке `muc#user` **или** по членству в комнате — `presence_is_muc` (`src/xmpp.rs`, вызов в ветке presence), наличие ресурса по-прежнему обязательно. Старая эвристика `from.resource().is_some() && type != error` заводила комнату из любого device-presence: `contact@example.org/mobile` превращалось в «комнату contact@example.org, ник mobile», а его `type="unavailable"` — в «ник вышел», из-за чего счётчик в заголовке буфера качался от чужих телефонов. Обратный случай тоже закрыт: presence **от голого JID комнаты** (например, рассылка темы) больше не считается событием участника. Тесты `test_presence_is_muc_by_payload`, `test_presence_is_muc_by_known_room`, `test_device_presence_is_not_muc`, `test_bare_room_jid_is_not_occupant_presence` (`src/xmpp.rs`) |
> | откуда берётся `BufferKind::Muc` | ✅ раньше этот вариант **никто не создавал**: комната была `Chat`, и ветка `BufferKind::Muc => "#"` не печаталась никогда. Теперь буфер комнаты заводится/повышается через `BufferManager::get_or_create_muc` (`src/buffer.rs`) из `/join` (`src/tui.rs`), `RoomMessage` и `RoomPresence`. Понижения `Muc → Chat` намеренно нет (`get_or_create`, `src/buffer.rs`): чат не порождает groupchat, а комната — порождает. Тесты `test_get_or_create_muc_upgrades_chat_buffer` / `test_get_or_create_chat_does_not_downgrade_muc` (`src/buffer.rs`), `test_room_presence_marks_buffer_muc` / `test_room_message_upgrades_chat_buffer_to_muc` (`src/tui.rs`) |
> | `/leave` | ✅ с 2026-12-09 чистит `room_occupants` (`src/tui.rs`) — раньше список участников оставался висеть и всплывал при следующем `/join` в ту же комнату (`test_cmd_leave_clears_occupants`) |
> | Тесты | ✅ 19 штук вместо нуля: разбор `<item>` и детект MUC — 8 в `src/xmpp.rs`; поведение TUI — 9 в `src/tui.rs`; повышение буфера — 2 в `src/buffer.rs`; плюс обновлённый `test_xmpp_event_room_presence_debug` (`src/xmpp.rs`). Плановых имён `test_occupants_list` / `test_occupants_non_muc` нет |

---

## 6. Поиск внутри буфера (Ctrl+F) — stretch goal

**Файлы:** `src/tui.rs`

- `Ctrl+F` открывает строку поиска в статус-баре
- Ввод текста → выделение совпадений в сообщениях
- `Enter`/`Shift+Enter` — навигация между совпадениями
- `Escape` — закрыть поиск
- Выделение через `Modifier::REVERSED` или цветной bg

**Тесты:** опционально, сложно в TestBackend

> **Реальность (переписана 2026-12-20): ✅ реализовано всё перечисленное.**
>
> Прежний блок от 2026-12-09 утверждал «❌ не начиналось» и пережил собственную
> реализацию: поиск сделали 2026-12-14 (`SEARCH_IMPROVEMENTS.md` §2), а счётчик
> в статус-баре и дебаунс дописали позже. Как есть сейчас:
>
> - `Ctrl+F` (`KeyCode::Char('f')` с `KeyModifiers::CONTROL`, `src/app/mod.rs`)
>   включает режим, чистит запрос и сразу считает совпадения; повторный `Ctrl+F`
>   не трогает уже начатый поиск — условие `&& !app.search_active`.
> - Строка запроса — в статус-баре (`Find: <query>`, `src/ui/mod.rs`), там же
>   счётчик «позиция/всего» (`search_info`).
> - Ввод символа и Backspace помечают запрос изменённым (`search_pending` +
>   `search_last_edit`), а пересчёт откладывается на 100 мс и выполняется
>   витком цикла (`poll` будит сам) — по клавише на каждое нажатие совпадения не
>   ищут.
> - `Enter`/`Shift+Enter` — вперёд/назад по совпадениям со скроллом
>   (`search_next_match`/`search_prev_match`/`scroll_to_match`), `Escape` —
>   выход (`exit_search`).
> - Выделение — `Theme::chat_search_highlight` (`Modifier::REVERSED` на
>   `chat_other`), то есть ровно тот вариант, который план допускал; внутренними
>   стилями URL и ников он не затирается.
> - Закрытие вкладки во время поиска — с 2026-12-20 через воронку
>   `App::close_buffer`: гасит поиск, только если закрывался **видимый**
>   разговор (сверка по `Buffer::id`, не по индексу). Раньше `/close`, `/remove`
>   и входящий `RosterRemove` снимали вкладку напрямую через
>   `BufferManager::remove`, тот двигал `active` сам, и чужие индексы строк
>   дорисовывались над соседним разговором. Тесты
>   `test_closing_the_searched_buffer_ends_the_search`,
>   `test_closing_another_buffer_keeps_the_search_alive`,
>   `test_closing_a_tab_to_the_left_of_the_open_one_keeps_the_search`,
>   `test_a_roster_push_closing_the_open_contact_ends_the_search`
>   (`src/app_tests.rs`).
>
> Из плана не хватает только отдельного теста на сам рендер подсветки в
> `TestBackend` — оговоренная в плане сложность так и не превозмогана; ветку
> `run_loop` (клавиши, дебаунс) тест целиком увидеть не может в принципе.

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
> не хватает отдельного цвета presence в теме — ростер с 2026-12-10 приходит
> полным ростер-гетом на коннекте (§2.2), дополняется входящими presence-станзами
> и серверными push-обновлениями, с 2026-12-09 ключуется голому JID и
> не размножает контакт на каждый девайс. Пункт 5 закрыт (2026-12-09):
> `affiliation`/`role`/jid доезжают до `Occupant`, «это MUC» опознаётся по
> нагрузке `muc#user`, а не по наличию ресурса, и буфер комнаты наконец
> получает тип `BufferKind::Muc`. С 2026-12-20 доезжает и `show` участника —
> печатается словом в `/occupants` и значком доступности в панели участников.
> Не хватает вывода списка в отдельное окно. Пункт 6 — не начат.
>
> Что отсюда следует по порядку работ: поиск (пункт 3) из очереди снят, MUC
> (пункт 5) закрыт; дальше — jump для результатов поиска (нужен структурированный
> payload вместо `Vec<String>`), presence-статус участника, roster versioning
> (RFC 6121 §2.6 / XEP-0237 — **не** XEP-0323, это «Internet of Things – Sensor
> Data»; ссылка на него жила в этом документе с 2026-12-09 и была просто
> выдуманным номером) и ответ `<iq type='result'/>` на roster push, и лишь
> потом Ctrl+F. Дешёвые правки этого дня — ветка `Offline`,
> `.style()` на ростере, ключ ростера по голому JID и `/occupants` по типу
> буфера — уже сделаны; их здесь больше нет.
>
> **Пополнение 2026-12-28:** jump пришёл именно тем путём, который здесь
> требовался: payload структурирован (`items: Vec<SearchResultItem>` с
> highlight-маркерами), Enter в буфере выдачи открывает разговор через
> `App::search_item_at_line`. Поиск снят с очереди; итоговое состояние поиска —
> в `SEARCH_IMPROVEMENTS.md` (фаза 1 реализована целиком).
>
> Опечатка в исходном тексте: «MUX UX» в пункте 5 — имелась в виду MUC.
>
> **TUI-следствие дедупа истории (2026-12-09).** Три правки легли сюда, хотя
> заказ был протокольным. **1)** Буфер 1-на-1 ключуется голому JID
> (`from.to_bare()` в обработчике `XmppEvent::Message`), как раньше стал
> ключеваться ростер: иначе `.../телефон` и `.../десктоп` заводили по вкладке,
> а история того же разговора лежала под bare-JID и в `/clear`-проверках не
> узнавалась. С 2026-12-10 это не `to_bare()` на месте, а `conversation_key`, и
> у правила появилось исключение: ресурс участника комнаты (`room@conf/nick`) —
> не чужое устройство, а отдельный разговор (XEP-0045 §7.5; правило буферов —
> в CLIENT.md §7.5).
> **2)** Появилось событие `XmppEvent::OwnMessage { peer, body,
> stamp }` — собственная станза, вернувшаяся carbon-ом `<sent/>` или из
> MAM-выгрузки; рисуется как `<me>`, нотификации не генерирует (это своя
> реплика, будить пользователя нечем). Раньше она попадала в ветку входящих и
> отображалась как чужая. **3)** Отправленное эхо на месте: `send_to_target`
> сам кладёт строку `<me> …` в буфер адресата. До этого надпись в поле ввода
> исчезала, а в окне ничего не появлялось до `<sent/>` — то есть навсегда, если
> карбоны на сервере выключены. Дубля нет: исходящая станза уходит со своим
> `@id` (с pid внутри — `next_message_id`), carbon пересылает станцию как есть,
> с тем же `@id`, и дедуп по `message_ids` гасит вторую дорогу ещё на входе в
> базу.

