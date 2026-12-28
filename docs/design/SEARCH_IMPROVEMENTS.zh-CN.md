> 语言:**简体中文** | [Русский](SEARCH_IMPROVEMENTS.md)

# 历史搜索 — 改进

> 日期:2026-12-14。状态:**阶段 1 已实现**(快照 2026-12-28),阶段 2 部分完成,
> 阶段 3 仍是 roadmap。阶段 1 逐条现实:`highlight()` —
> `History::search_with_highlight`(`src/history.rs`);上下文 —
> `SearchResultWithContext`;过滤器 — `SearchFilter` / `parse_search_query`
> (`from:`、`after:`、`before:`、`dir:in|out`,光秃 JID 按 `from:` 处理);
> 此外 `/search` 会限定在当前打开的对话上(П.35,场景 `p35-search-scope`
> 是绿的);jump — 在搜索缓冲区按 Enter 经 `search_item_at_line` 打开对话;
> 分组 — 结果缓冲区里有对话标题行;Ctrl+F 去抖 — 100 毫秒静默
> (`search_pending`);ASCII 快路径 — 无分配的逐字节 `eq_ignore_ascii_case`;
> 缓存 — `SEARCH_CACHE`,20 个请求的 FIFO。阶段 3 什么都没开工:regex ❌
> (树里没有 `regex` crate)。下面「当前架构」里的缺点写的是计划落笔当天的状态。
> 研究:两轮 — 参考客户端分析(Telegram Desktop、Signal、Element、
> Fluux Messenger、WeeChat、mcabber、Poezzio)、FTS5 文档与基准、
> 优化文章、tdesktop/weechat/poezzio 源码。
> 完整报告 — 在会话状态里(两个研究轮次)。

---

## 当前架构

### 两个互相独立的搜索

#### 1. `/search <query>` — SQLite FTS5(全局)

```
/history.db → messages_fts (FTS5 external content)
           → History::search(query, limit=50)
           → search_history_lines() → Vec<String>
           → XmppCommand::Search → XmppEvent::SearchResult
           → search_buffer_for("query") → BufferKind::Search
```

**优点:** FTS5 带 BM25 排序、external content 不重复数据、
          经 `fts5_expression()` 转义 FTS5 语法。

**缺点:**
- 只显示消息一行 — 匹配**周围没有上下文**
- **没有 `highlight()`/`snippet()`** — 看不出匹配在消息里的哪个位置
- **没有过滤** — 不能按 `from:`、`after:`、`before:`、`dir:` 搜索
- **结果上限 50** — 硬编码,没有分页
- **没有按联系人分组** — 结果是一个平铺列表,看不出来自哪段对话
- **没有 jump-to-conversation** — search 缓冲里按 Enter 写进状态,
  而不是带你进对话
- 结果是 `Vec<String>`(丢了 jid、timestamp、stanza_id)

#### 2. `Ctrl+F` — 对活动缓冲的内存搜索(2026-12-14 实现)

```
App.search_matches → rebuild_search_matches()
                  → for msg in messages: msg.to_lowercase().contains(&q)
                  → scroll_to_match()
```

**优点:** 即时、REVERSED 高亮、标题里的 `🔍  pos/N` 计数器、
          与缓冲集成(滚动)。

**缺点:**
- 每条消息都 `to_lowercase()` — O(n) 且整行复制
- **没有 debounce** — 每个按键都重算(大缓冲上可能发抽)
- **没有 regex**
- **只搜打开的缓冲** — 不搜其他对话

---

## 从别人那里偷师什么

| 客户端 | 特性 | 采纳? | 理由 |
|---|---|---|---|
| **Telegram Desktop** | 服务端搜索、按 token 的结果缓存 | ✅ | 缓存 10-20 个查询 — 便宜且有用 |
| **Telegram Desktop** | 过滤器 `from:`、`tags:`、pinned | ✅ | from: 走 JOIN(不是 FTS5!),after/before 走 timestamp |
| **Telegram Desktop** | 结果按会话分组 | ✅ | `jid → hits` 分组 |
| **Fluux Messenger** | FTS5 + MAM fallback、「Go to Message」 | ✅ | Enter → jump;MAM fallback — 在 Phase 3 |
| **Broll** (ratatui TUI) | Debounce 150ms、三个面板 | ✅ | 100ms debounce、一个面板(不是三个 — TUI 不是橡皮) |
| **fesTerm** | Coalesced refresh(100ms 静默、250ms 上限)、ASCII 就地 | ✅ | 无分配的 ASCII 快速路径 |
| **WeeChat** | `/history` + `Ctrl+R`、search signal、highlight | ✅ | 搜索信号 — 我们已经有了 |
| **Poezzio** | `/server-search`(MAM)、Ctrl+F | 🟡 | MAM 搜索 — Phase 3 |
| **Element** | 经 IndexedDB 的 E2EE 搜索 | ❌ | 我们的情形更简单(没有 E2EE 索引) |
| **mcabber** | 对 hbuf 的 `strstr()` | ❌ | 原始,FTS5 已经让我们领先 |

---

## 关键技术限制(来自研究)

### FTS5 不会 equality 过滤

由 SQLite 代码(`fts5_main.c`)和文章「4.9s to 3ms」
(anovikau.com, 2026-11)证实:

```sql
-- 慢:对每个 equality 全量走一遍 FTS 索引:
SELECT * FROM messages_fts WHERE messages_fts MATCH ? AND jid_remote = ?

-- 快:与普通表 JOIN(存在 jid_remote 上的索引):
SELECT m.* FROM messages m
JOIN messages_fts f ON f.rowid = m.id
WHERE messages_fts MATCH ? AND m.jid_remote = ?
```

**结论:** `from:` 过滤器只走与 `messages.jid_remote` 的 JOIN,
          索引 `idx_messages_jid_remote` 已经存在。

### highlight() — 标记解析

```sql
SELECT highlight(messages_fts, 0, '\x01', '\x02') FROM messages_fts WHERE ...
```

- `\x01`/`\x02` — 控制字符,保证不存在于消息文本里
- 在 Rust 里:`text.split('\x01')` → 偶数下标 = 普通文本,
  奇数 = 匹配
- 备选:`<mark>`(可能出现在消息里)、`⥽`/`⥾`(宽字符,解析更麻烦)

### external content — 我们已经在正确使用

我们的模式:
```sql
CREATE VIRTUAL TABLE messages_fts USING fts5(
    body, content='messages', content_rowid='id'
);
```
— 这是**正确的** external content 模式。Storage 不重复。

### ASCII 快速路径

对纯 ASCII 查询(技术对话里约 90% 的搜索都是):
- `to_ascii_lowercase()` 代替 `to_lowercase()` — 零分配、就地字节操作
- `haystack.as_bytes().windows(needle.len()).any(|w| w.eq_ignore_ascii_case(...))`
- 避开 UTF-8 处理和 `String` 分配

---

## Phase 1 —「统一搜索」(评估 ~18h)

### 1.1. FTS5:`highlight()` — 结果里的匹配高亮

**文件:** `src/history.rs`、`src/xmpp.rs`、`src/tui.rs`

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
- 返回带 `highlighted: Option<Vec<(usize, usize)>>` 字段的
  `Vec<HistoryMessage>`(body 内匹配的字节区间)

**`src/xmpp.rs`:**
- 用 `SearchResultItem` 取代 `Vec<String>`:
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
- search 缓冲的 `make_message_line`:解析 `highlight_ranges` →
  带样式的 `Span`
- 命中片段 — `chat_search_highlight()`(REVERSED),其余 — 普通
  body_style

**测试:**
- `test_search_highlight_marks_matches` — body_hl 在匹配周围含
  `\x01`
- `test_search_highlight_parses_to_spans` — `\x01`...`\x02`
  变成带 highlight 的 `Span`

### 1.2. 结果周围的上下文

**文件:** `src/history.rs`、`src/tui.rs`

**`src/history.rs`:**
- `search_with_context(query, limit, context_lines=3)`:
  - 主 FTS5 查询(同 1.1)
  - 对每个找到的 `id`:
    ```sql
    SELECT body, timestamp, direction FROM messages
    WHERE jid_remote = ? AND jid_local = ?
      AND timestamp BETWEEN ? AND ?
    ORDER BY timestamp
    LIMIT ?  -- context_lines * 2 + 1
    ```
  - 返回 `Vec<SearchResultWithContext>`:
    ```rust
    struct SearchResultWithContext {
        item: SearchResultItem,
        context_before: Vec<(String, i64, Direction)>,
        context_after: Vec<(String, i64, Direction)>,
    }
    ```

**`src/tui.rs`:**
- 在 search 缓冲里:结果 = 标题 `── jid (timestamp) ──` +
  context_before + 匹配(highlight)+ context_after
- 上下文用 `Modifier::DIM` 样式,匹配用普通样式 + highlight
- 上下文缩进 `┊ `,以作视觉区分

**测试:**
- `test_search_context_returns_surrounding_lines`
- `test_search_context_at_buffer_edges`

### 1.3. 过滤器:`from:`、`after:`、`before:`、`dir:`

**文件:** `src/history.rs`、`src/tui.rs`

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
- 在 `search_buffer_for` / `/search` 处理器里解析过滤器
- 在 search 缓冲标题里显示活动过滤器(`Search: привет [from:alice]`)

**测试:**
- `test_search_filter_from` — 只在指定 JID 里搜
- `test_search_filter_after` — 只在日期之后
- `test_search_filter_combined` — 过滤器组合
- `test_search_filter_parse` — `from:alice@example.org привет` →
  正确的 `SearchFilter`

### 1.4. Jump-to-conversation

**文件:** `src/tui.rs`

- 在 search 缓冲的结果上按 Enter(当 `focus == FocusTarget::Search`):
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

- 选择结果:search 缓冲里对 items 的 `Up`/`Down` 导航
- Enter → jump

### 1.5. 按联系人分组

**文件:** `src/tui.rs`

- 在 `search_buffer_for()` 里:
  - 按 `jid_remote` 分组 `SearchResultItem`
  - 构造组标题:`── alice@example.org (8) ──`
  - 组内 — 时间顺序(新到旧)

**显示:**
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

- 上下文 — 灰/暗(DIM),匹配 — REVERSED
- 上下文行带缩进 `┊ `

### 1.6. Ctrl+F 的 debounce

**文件:** `src/tui.rs`

- `App` 里的字段:
  ```rust
  search_pending: bool,
  search_last_edit: Option<Instant>,
  ```
- 不再对每个 `KeyCode::Char` 调 `rebuild_search_matches()`:
  - `search_last_edit = Some(now); search_pending = true;`
- 在事件循环末尾(`event::poll` 之前):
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
- Esc/退出搜索时 — 重置 `search_pending`

### 1.7. ASCII 快速路径

**文件:** `src/tui.rs`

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

- 在 `rebuild_search_matches()` 里使用:
  ```rust
  if contains_ascii_ignore_case(msg, &q) || contains_ascii_ignore_case(&line_text(msg), &q) {
      self.search_matches.push(i);
  }
  ```
- 非 ASCII 查询 — 走旧的 `to_lowercase()` 路径

### 1.8. 最近 N 个查询的缓存

**文件:** `src/history.rs`

- `HashMap<String, Vec<SearchResultItem>>` — 20 个查询的缓存(FIFO)
- 键:`"{query}|{from}|{after}|{before}|{dir}"`
- 重复查询 — 从缓存给(零 I/O)
- 失效:向数据库写入新消息时(但对搜索这是稀事 — 缓存活几分钟)

---

## Phase 2 —「上下文与导航」(~12h)

### 2.1. 所选结果的上下文预览

- 选中结果时(Tab/方向键)— 显示 5 行上下文
- 就地(像 Phase 1.2)— 不要独立面板
- 或底部 overlay(如果高度允许)

### 2.2. 搜索查询历史

- 把最近 50 个查询存进 `~/.local/state/xmpp-tui/search_history.json`
- `/recent` — 显示最近查询
- search 缓冲里 `Alt+↑` — 填入上一个查询

### 2.3. 结果里的 `jid_remote` 计数器

- 在节标题里显示每个联系人的命中数
- `── alice@example.org (8) ──`

### 2.4. 改进的 Ctrl+F 导航

- `Ctrl+N` / `Ctrl+P` — 下一个 / 上一个匹配(作为
  Enter/Shift+Enter 的替代)
- `Alt+W` — 只搜整词(word boundary)

---

## Phase 3 —「进阶」(~8h,路线图)

### 3.1. Regex 搜索(Ctrl+F)
- 搜索模式里 `Ctrl+R` — 切换 regex
- `regex` crate(已经经 `tui-textarea-2` 传递依赖进来)

### 3.2. 大小写开关
- `Alt+C` — 切换区分大小写

### 3.3. FTS5 `optimize` 与维护
- 定期 `INSERT INTO messages_fts(messages_fts) VALUES('optimize')`
- 启动时自动执行,如果索引超过 7 天没被优化过
- CREATE TABLE 里加 `automerge=1`

### 3.4. 前缀索引
- FTS5 选项里的 `prefix='2,3'` — 加速前缀查询(`мат*`)

### 3.5. MAM fallback
- `/search --server <query>` — 经 MAM(XEP-0313)带 RSM
  的搜索
- 结果在本地补下载并建索引
- 受 Poezzio `/server-search` 启发

### 3.6. 结果导出
- `/search --export file.txt <query>`

---

## 按文件评估(Phase 1)

| 文件 | 改动内容 | 行数 |
|---|---|---|
| `src/history.rs` | `search()` → `search_with_highlight()`、`search_with_context()`、`parse_search_query()`、`SearchFilter`、缓存 | ~150 |
| `src/xmpp.rs` | `SearchResultItem`、`XmppEvent::SearchResult { items }`、`search_history_lines()` → `search_result_items()` | ~80 |
| `src/tui.rs` | jump-to-conversation、分组、debounce、ASCII 快速路径、highlight 渲染 | ~200 |
| `src/theme.rs` |(可选)`chat_search_highlight()` 已有 — 什么都不需要 | 0 |
| `docs/design/OPTIONS.zh-CN.md` |(可选)如果为 debounce 加配置 | ~10 |
| **合计** | | **~430** |

---

## 风险与开放问题

1. **`search_with_context()` 的性能**:
   - N 个结果 × 1 个额外查询 = 2N 次数据库查询
   - N=50 时是 50 个额外查询 — 可接受(SQLite 在本地 fs 上)
   - N=200 时可能变得明显(200ms+)
   - **缓解:** 上下文查询批量化(一个
     `WHERE jid IN (...) AND timestamp BETWEEN ...`)

2. **highlight() 标记的解析**:
   - `\x01`/`\x02` — 不出现在 XMPP 消息里(XML 不允许控制字符)
   - 但万一 body 里有 JSON/二进制?可能性小,但保持监视

3. **Jump-to-conversation 的精确性**:
   - 按 `timestamp` 找可能找错消息(同一秒的两条消息)
   - **缓解:** 用 `stanza_id` 做精确匹配

4. **缓存与新鲜度**:
   - 新消息每隔几秒就来
   - 10-20 个查询的缓存活几分钟 — 行
   - 手动失效(新消息)时可以清掉缓存

---

## 相关文档

- [`TUI_IMPROVEMENTS.zh-CN.md`](TUI_IMPROVEMENTS.zh-CN.md) — §3(Search
  UI)、§6(Ctrl+F)— 原始需求
- [`CLIENT.zh-CN.md`](CLIENT.zh-CN.md) — §5(MAM/历史)、§17.8(搜索架构)—
  上下文
- `research/docs/tui-reference-clients.md`(俄文原文)—
  WeeChat/Poezzio/mcabber — 参考 TUI
- `research/analysis/search-architecture-analysis.md`(俄文原文)—
  对标杆产品搜索的深度分析
