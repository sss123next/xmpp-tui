# TUI Improvements — план реализации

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

---

## 6. Поиск внутри буфера (Ctrl+F) — stretch goal

**Файлы:** `src/tui.rs`

- `Ctrl+F` открывает строку поиска в статус-баре
- Ввод текста → выделение совпадений в сообщениях
- `Enter`/`Shift+Enter` — навигация между совпадениями
- `Escape` — закрыть поиск
- Выделение через `Modifier::REVERSED` или цветной bg

**Тесты:** опционально, сложно в TestBackend

---

## Порядок реализации

План не жёсткий, но рекомендованный:
1. Input history — простейший, немедленный профит
2. Tab-completion — самый большой UX-буст
3. Search UI — доводит /search до ума
4. Ростер presence — визуальный фидбек
5. MUC occupant list — завершённость MUX UX
