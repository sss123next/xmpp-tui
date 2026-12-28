> Язык:**русский** | [简体中文](SEARCH_IMPROVEMENTS.zh-CN.md)

# Поиск по истории — улучшения

> Дата: 2026-12-14. Статус: **Фаза 1 реализована** (срез 2026-12-28), фаза 2
> частично, фаза 3 — roadmap. Реальность по пунктам фазы 1:
> `highlight()` — `History::search_with_highlight` (`src/history.rs`); контекст —
> `SearchResultWithContext`; фильтры — `SearchFilter` / `parse_search_query`
> (`from:`, `after:`, `before:`, `dir:in|out`, голый JID трактуется как
> `from:`); сверху `/search` скоупится на открытый разговор (П.35, сценарий
> `p35-search-scope` зелёный); jump — Enter в поисковом буфере открывает
> разговор через `search_item_at_line`; группировка — заголовки разговоров в
> буфере выдачи; debounce Ctrl+F — 100 мс тишины (`search_pending`);
> ASCII fast path — побайтовый `eq_ignore_ascii_case` без аллокаций; кеш —
> `SEARCH_CACHE`, FIFO на 20 запросов. Из фазы 3 ничего не начиналось: regex
> ❌ (крейта `regex` в дереве нет). Минусы в «Текущей архитектуре» ниже —
> состояние на день написания плана.
> Исследование: два раунда — анализ референсных клиентов (Telegram Desktop,
> Signal, Element, Fluux Messenger, WeeChat, mcabber, Poezzio), FTS5-документация
> и бенчмарки, статьи по оптимизации, исходники tdesktop/weechat/poezzio.
> Полный отчёт — в состоянии сессии (два исследовательских раунда).

---

## Текущая архитектура

### Два независимых поиска

#### 1. `/search <query>` — SQLite FTS5 (глобальный)

```
/history.db → messages_fts (FTS5 external content)
           → History::search(query, limit=50)
           → search_history_lines() → Vec<String>
           → XmppCommand::Search → XmppEvent::SearchResult
           → search_buffer_for("query") → BufferKind::Search
```

**Плюсы:** FTS5 с BM25-ранжированием, external content без дубляжа данных,
           экранирование синтаксиса FTS5 через `fts5_expression()`.

**Минусы:**
- Показывает только строку сообщения — **нет контекста** вокруг матча
- **Нет `highlight()`/`snippet()`** — не видно, где именно в сообщении совпадение
- **Нет фильтрации** — нельзя искать по `from:`, `after:`, `before:`, `dir:`
- **Лимит 50 результатов** — жёстко, без пагинации
- **Нет group-by-contact** — результаты плоским списком, неясно из какой переписки
- **Нет jump-to-conversation** — Enter в search-буфере пишет в статус, а не ведёт в чат
- Результаты — `Vec<String>` (теряем jid, timestamp, stanza_id)

#### 2. `Ctrl+F` — in-memory по активному буферу (реализован 2026-12-14)

```
App.search_matches → rebuild_search_matches()
                  → for msg in messages: msg.to_lowercase().contains(&q)
                  → scroll_to_match()
```

**Плюсы:** Мгновенно, подсветка REVERSED, счётчик `🔍  pos/N` в заголовке,
           интеграция с буфером (скролл).

**Минусы:**
- `to_lowercase()` на каждое сообщение — O(n) с полным копированием строк
- **Нет debounce** — пересчёт на каждую клавишу (может дёргаться на больших буферах)
- **Нет regex**
- **Только по открытому буферу** — не ищет в других чатах

---

## Что подсмотрели у других

| Клиент | Фича | Берём? | Обоснование |
|---|---|---|---|
| **Telegram Desktop** | Server-side search, кеш результатов по токену | ✅ | Кеш на 10-20 запросов — дешёво и полезно |
| **Telegram Desktop** | Фильтры `from:`, `tags:`, pinned | ✅ | from: — через JOIN (не FTS5!), after/before — через timestamp |
| **Telegram Desktop** | Results grouped by chat | ✅ | Группировка `jid → hits` |
| **Fluux Messenger** | FTS5 + MAM fallback, «Go to Message» | ✅ | Enter → jump; MAM fallback — в Фазе 3 |
| **Broll** (ratatui TUI) | Debounce 150ms, три панели | ✅ | 100ms debounce, одна панель (не три — TUI не резиновый) |
| **fesTerm** | Coalesced refresh (100ms quiet, 250ms max), ASCII in-place | ✅ | ASCII fast path без аллокаций |
| **WeeChat** | `/history` + `Ctrl+R`, search signal, highlight | ✅ | Сигнал поиска — у нас уже есть |
| **Poezzio** | `/server-search` (MAM), Ctrl+F | 🟡 | MAM search — Фаза 3 |
| **Element** | E2EE search через IndexedDB | ❌ | Наш случай проще (нет E2EE-индексации) |
| **mcabber** | `strstr()` по hbuf | ❌ | Примитивно, мы уже опережаем FTS5 |

---

## Ключевые технические ограничения (из исследований)

### FTS5 не умеет equality-фильтры

Подтверждено кодом SQLite (`fts5_main.c`) и статьёй «4.9s to 3ms» (anovikau.com, 2026-11):

```
-- МЕДЛЕННО: полный проход по FTS-индексу для каждого equality:
SELECT * FROM messages_fts WHERE messages_fts MATCH ? AND jid_remote = ?

-- БЫСТРО: JOIN с обычной таблицей (есть индекс по jid_remote):
SELECT m.* FROM messages m
JOIN messages_fts f ON f.rowid = m.id
WHERE messages_fts MATCH ? AND m.jid_remote = ?
```

**Вывод:** `from:` фильтр — только через JOIN с `messages.jid_remote`,
            индекс `idx_messages_jid_remote` уже существует.

### highlight() — парсинг маркеров

```sql
SELECT highlight(messages_fts, 0, '\x01', '\x02') FROM messages_fts WHERE ...
```

- `\x01`/`\x02` — управляющие символы, гарантированно отсутствуют в тексте сообщений
- В Rust: `text.split('\x01')` → чётные индексы = простой текст, нечётные = матч
- Альтернативы: `<mark>` (может быть в сообщении), `⥽`/`⥾` (wide chars, сложнее парсить)

### external content — уже используем правильно

Наша схема:
```sql
CREATE VIRTUAL TABLE messages_fts USING fts5(
    body, content='messages', content_rowid='id'
);
```
— это **правильная** external content схема. Storage не дублируется.

### ASCII fast path

Для ASCII-only запросов (а это ~90% поисков в технической переписке):
- `to_ascii_lowercase()` вместо `to_lowercase()` — zero alloc, in-place byte ops
- `haystack.as_bytes().windows(needle.len()).any(|w| w.eq_ignore_ascii_case(...))`
- Избегает UTF-8 processing и аллокаций `String`

---

## Фаза 1 — «Единый поиск» (оценка ~18h)

### 1.1. FTS5: `highlight()` — подсветка матчей в результатах

**Файлы:** `src/history.rs`, `src/xmpp.rs`, `src/tui.rs`

**`src/history.rs`:**
- `History::search_with_highlight(query, limit)`:
  ```sql
  SELECT m.id, m.jid_local, m.jid_remote,
         highlight(messages_fts, 0, '\x01', '\x02') AS body_hl,
         m.direction, m.timestamp, m.stanza_id, m.mam_id
  FROM messages_fts f
  JOIN messages m ON f.rowid = m.id
  WHERE messages_fts MATCH ?
  ORDER BY m.timestamp DESC
  LIMIT ?
  ```
- Возвращать `Vec<HistoryMessage>` с полем `highlighted: Option<Vec<(usize, usize)>>`
  (байтовые диапазоны матчей внутри body)

**`src/xmpp.rs`:**
- `SearchResultItem` вместо `Vec<String>`:
  ```rust
  pub struct SearchResultItem {
      pub body: String,
      pub highlight_ranges: Vec<(usize, usize)>, // байтовые позиции матчей
      pub jid_remote: String,
      pub jid_local: String,
      pub timestamp: i64,
      pub direction: Direction,
      pub stanza_id: Option<String>,
      pub mam_id: Option<String>,
  }
  ```
- `XmppEvent::SearchResult { query, items: Vec<SearchResultItem> }`

**`src/tui.rs`:**
- `make_message_line` для search-буфера: парсить `highlight_ranges` → стилизованные `Span`'ы
- Совпадающие фрагменты — `chat_search_highlight()` (REVERSED), остальное — обычный body_style

**Тесты:**
- `test_search_highlight_marks_matches` — body_hl содержит `\x01` вокруг матча
- `test_search_highlight_parses_to_spans` — `\x01`...`\x02` превращаются в `Span` с highlight

### 1.2. Контекст вокруг результата

**Файлы:** `src/history.rs`, `src/tui.rs`

**`src/history.rs`:**
- `search_with_context(query, limit, context_lines=3)`:
  - Основной FTS5-запрос (как в 1.1)
  - Для каждого найденного `id`:
    ```sql
    SELECT body, timestamp, direction FROM messages
    WHERE jid_remote = ? AND jid_local = ?
      AND timestamp BETWEEN ? AND ?
    ORDER BY timestamp
    LIMIT ?  -- context_lines * 2 + 1
    ```
  - Возвращать `Vec<SearchResultWithContext>`:
    ```rust
    struct SearchResultWithContext {
        item: SearchResultItem,
        context_before: Vec<(String, i64, Direction)>,
        context_after: Vec<(String, i64, Direction)>,
    }
    ```

**`src/tui.rs`:**
- В search-буфере: результат = заголовок `── jid (timestamp) ──` + context_before + матч (highlight) + context_after
- Контекст — стилем `Modifier::DIM`, матч — обычным + highlight
- Отступ контекста `┊ ` для визуального отличия

**Тесты:**
- `test_search_context_returns_surrounding_lines`
- `test_search_context_at_buffer_edges`

### 1.3. Фильтры: `from:`, `after:`, `before:`, `dir:`

**Файлы:** `src/history.rs`, `src/tui.rs`

**`src/history.rs`:**
```rust
pub struct SearchFilter {
    pub from_jid: Option<String>,   // from:alice@example.org
    pub after: Option<i64>,         // after:2026-12-01
    pub before: Option<i64>,        // before:2026-12-14
    pub direction: Option<String>,  // dir:in / dir:out
}

fn parse_search_query(input: &str) -> (String, SearchFilter) {
    // Вырезаем from:, after:, before:, dir: из строки
    // Всё остальное — text для MATCH
    // Пример: "from:alice привет after:2026-12-01"
    // → text: "привет", filter: { from: "alice@example.org", after: 1704067200 }
}
```

**SQL:**
```sql
SELECT m.*, highlight(messages_fts, 0, '\x01', '\x02') AS body_hl
FROM messages_fts f
JOIN messages m ON f.rowid = m.id
WHERE messages_fts MATCH ?1
  AND (?2 IS NULL OR m.jid_remote = ?2)       -- from:
  AND (?3 IS NULL OR m.timestamp >= ?3)       -- after:
  AND (?4 IS NULL OR m.timestamp <= ?4)       -- before:
  AND (?5 IS NULL OR m.direction = ?5)        -- dir:
ORDER BY m.timestamp DESC
LIMIT ?6
```

**`src/tui.rs`:**
- Парсинг фильтров в `search_buffer_for` / `/search` handler
- Отображение активных фильтров в заголовке search-буфера (`Search: привет [from:alice]`)

**Тесты:**
- `test_search_filter_from` — ищет только по указанному JID
- `test_search_filter_after` — только после даты
- `test_search_filter_combined` — комбинация фильтров
- `test_search_filter_parse` — `from:alice@example.org привет` → правильный `SearchFilter`

### 1.4. Jump-to-conversation

**Файлы:** `src/tui.rs`

- Enter на результате в search-буфере (когда `focus == FocusTarget::Search`):
  ```rust
  fn jump_to_search_result(app: &mut App, result: &SearchResultItem) {
      // 1. Найти или создать буфер для контакта
      let buf_idx = app.buffers.get_or_create_chat(&result.jid_remote);
      app.activate_buffer(buf_idx);

      // 2. Найти сообщение по timestamp в буфере
      let buf = &app.buffers.buffers[buf_idx];
      if let Some(pos) = buf.messages.iter().rposition(|m| {
          extract_timestamp(m).map_or(false, |ts| ts == result.timestamp)
      }) {
          app.buffers.buffers[buf_idx].set_scroll(pos + 1);
      }

      // 3. Сменить фокус на Input
      app.focus = FocusTarget::Input;
  }
  ```

- Выбор результата: `Up`/`Down` навигация по items в search-буфере
- Enter → jump

### 1.5. Группировка по контактам

**Файлы:** `src/tui.rs`

- В `search_buffer_for()`:
  - Группировать `SearchResultItem` по `jid_remote`
  - Строить заголовки групп: `── alice@example.org (8) ──`
  - Внутри группы — хронологический порядок (от новых к старым)

**Отображение:**
```
🔍 Search results for 'привет' (17 in 4 conversations)

── alice@example.org (8) ──
  ┊ [14:28] <me> да где же моя
  ┊ [14:29] <alice> привет! давно не виделись
  → [14:30] <alice> привет, как дела?
  → [14:31] <me> привет!! норм

── bob@example.org (5) ──
  ...
```

- Контекст — серым/тусклым (DIM), матчи — REVERSED
- Строки контекста с отступом `┊ `

### 1.6. Debounce для Ctrl+F

**Файлы:** `src/tui.rs`

- Поля в `App`:
  ```rust
  search_pending: bool,
  search_last_edit: Option<Instant>,
  ```
- Вместо `rebuild_search_matches()` на каждый `KeyCode::Char`:
  - `search_last_edit = Some(now); search_pending = true;`
- В конце цикла событий (перед `event::poll`):
  ```rust
  if app.search_pending {
      if let Some(last) = app.search_last_edit {
          if last.elapsed() >= Duration::from_millis(100) {
              app.rebuild_search_matches();
              app.search_pending = false;
          }
      }
  }
  ```
- На Esc/выход из поиска — сброс `search_pending`

### 1.7. ASCII fast path

**Файлы:** `src/tui.rs`

```rust
/// ASCII-only case-insensitive contains. Не аллоцирует, не трогает UTF-8.
fn contains_ascii_ignore_case(haystack: &str, needle: &str) -> bool {
    if !needle.is_ascii() || !haystack.is_ascii() {
        return haystack.to_lowercase().contains(&needle.to_lowercase());
    }
    let needle_lower = needle.to_ascii_lowercase();
    let n = needle_lower.as_bytes();
    haystack.as_bytes().windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}
```

- Использовать в `rebuild_search_matches()`:
  ```rust
  if contains_ascii_ignore_case(msg, &q) || contains_ascii_ignore_case(&line_text(msg), &q) {
      self.search_matches.push(i);
  }
  ```
- Для не-ASCII запросов — старый путь с `to_lowercase()`

### 1.8. Кеш последних N запросов

**Файлы:** `src/history.rs`

- `HashMap<String, Vec<SearchResultItem>>` — кеш на 20 запросов (FIFO)
- Ключ: `"{query}|{from}|{after}|{before}|{dir}"`
- При повторном запросе — отдать из кеша (ноль I/O)
- Инвалидация: при записи нового сообщения в БД (но это редкость для поиска — кеш на минуты)

---

## Фаза 2 — «Контекст и навигация» (~12h)

### 2.1. Превью контекста для выбранного результата

- При выделении результата (Tab/стрелка) — показывать 5 строк контекста
- Inline (как в Фазе 1.2) — без отдельной панели
- Или overlay снизу (если высота позволяет)

### 2.2. История поисковых запросов

- Сохранять последние 50 запросов в `~/.local/state/xmpp-tui/search_history.json`
- `/recent` — показать последние запросы
- `Alt+↑` в search-буфере — подставить предыдущий запрос

### 2.3. Счётчик `jid_remote` в результатах

- Показывать количество совпадений на контакт в заголовке секции
- `── alice@example.org (8) ──`

### 2.4. Улучшенная навигация Ctrl+F

- `Ctrl+N` / `Ctrl+P` — следующий / предыдущий матч (как альтернатива Enter/Shift+Enter)
- `Alt+W` — поиск только целых слов (word boundary)

---

## Фаза 3 — «Продвинутый» (~8h, roadmap)

### 3.1. Regex-поиск (Ctrl+F) 
- `Ctrl+R` в режиме поиска — toggle regex
- `regex` crate (уже транзитивно через `tui-textarea-2`)

### 3.2. Case-sensitive toggle
- `Alt+C` — переключить учёт регистра

### 3.3. FTS5 `optimize` и обслуживание
- Периодический `INSERT INTO messages_fts(messages_fts) VALUES('optimize')`
- Автоматически при старте, если индекс не оптимизировался > 7 дней
- `automerge=1` в CREATE TABLE

### 3.4. Prefix-индексы
- `prefix='2,3'` в опциях FTS5 — ускорение префиксных запросов (`мат*`)

### 3.5. MAM fallback
- `/search --server <query>` — поиск через MAM (XEP-0313) с RSM
- Результаты докачиваются и индексируются локально
- Вдохновлено Poezzio `/server-search`

### 3.6. Экспорт результатов
- `/search --export file.txt <query>`

---

## Оценка по файлам (Фаза 1)

| Файл | Что меняется | Строк |
|---|---|---|
| `src/history.rs` | `search()` → `search_with_highlight()`, `search_with_context()`, `parse_search_query()`, `SearchFilter`, кеш | ~150 |
| `src/xmpp.rs` | `SearchResultItem`, `XmppEvent::SearchResult { items }`, `search_history_lines()` → `search_result_items()` | ~80 |
| `src/tui.rs` | jump-to-conversation, группировка, debounce, ASCII fast path, рендер highlight | ~200 |
| `src/theme.rs` | (опционально) `chat_search_highlight()` уже есть — ничего не нужно | 0 |
| `docs/design/OPTIONS.md` | (опционально) если добавляем конфиг для debounce | ~10 |
| **Итого** | | **~430** |

---

## Риски и открытые вопросы

1. **Производительность `search_with_context()`**:
   - N результатов × 1 доп. запрос = 2N запросов к БД
   - Для N=50 это 50 доп. запросов — приемлемо (SQLite на локальном fs)
   - При N=200 может стать заметно (200ms+)
   - **Митигация:** делать context запросы батчем (один `WHERE jid IN (...) AND timestamp BETWEEN ...`)

2. **Парсинг highlight() маркеров**:
   - `\x01`/`\x02` — не встречаются в XMPP-сообщениях (XML не допускает управляющие символы)
   - Но вдруг JSON/бinary в теле? Маловероятно, но мониторить

3. **Jump-to-conversation точность**:
   - Поиск по `timestamp` может найти не то сообщение (два сообщения в ту же секунду)
   - **Митигация:** использовать `stanza_id` для точного матча

4. **Кеш и свежесть**:
   - Новые сообщения приходят каждые несколько секунд
   - Кеш на 10-20 запросов живёт минуты — ок
   - При ручной инвалидации (новое сообщение) можно очистить кеш

---

## Связанные документы

- `docs/design/TUI_IMPROVEMENTS.md` — §3 (Search UI), §6 (Ctrl+F) — исходные требования
- `docs/design/CLIENT.md` — §5 (MAM/история), §17.8 (search architecture) — контекст
- `research/docs/tui-reference-clients.md` — WeeChat/Poezzio/mcabber — референсные TUI
- `research/analysis/search-architecture-analysis.md` — глубокий анализ поиска в эталонах
