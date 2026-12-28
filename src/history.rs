//! SQLite история сообщений с FTS5 (полнотекстовый поиск).
//!
//! Схема:
//! - `messages` — основная таблица
//! - `messages_fts` — виртуальная FTS5-таблица для полнотекстового поиска
//! - Триггеры для автоматической синхронизации FTS
//! - `message_ids` — идентификаторы станз (XEP-0359) поверх `messages`: один
//!   message ↔ несколько id, потому что одна и та же станза приходит к клиенту
//!   несколькими дорогами и каждая копия несёт свой набор id
//! - `mam_gaps` — интервалы архива, на которые сервер ответил пустотой: чтобы
//!   мёртвая дыра не выпрашивалась заново после каждого перезапуска
//!
//! Дедупликация — по `message_ids`: MAM выкладывает архив заново на каждое
//! переподключение, carbon-копия дублирует сообщение с чужого ресурса, а без
//! ключа всё это умножается в строках (`test_replay_is_idempotent`).

use rusqlite::{params, Connection};
use std::path::Path;

/// Фильтры для поиска, извлекаемые из строки запроса.
#[derive(Debug, Clone, Default)]
pub struct SearchFilter {
    /// `from:alice@example.org` — JID отправителя/получателя.
    pub from_jid: Option<String>,
    /// `after:2026-12-01` — Unix-метка «не раньше».
    pub after: Option<i64>,
    /// `before:2026-12-14` — Unix-метка «не позже».
    pub before: Option<i64>,
    /// `dir:in` / `dir:out` — направление.
    pub direction: Option<String>,
}

/// Разобрать строку запроса на текст для FTS5 MATCH и фильтры.
///
/// Пример: `from:alice@example.org after:2026-12-01 привет`
/// → текст "привет", фильтр from_jid = "alice@example.org", after = 1704067200.
///
/// Голый адрес контакта (`/search alice@example.org привет`) — тот же
/// `from:`; подробности в [`jid_hint`].
pub fn parse_search_query(input: &str) -> (String, SearchFilter) {
    let mut filter = SearchFilter::default();
    let mut terms: Vec<String> = Vec::new();

    for token in input.split_whitespace() {
        if let Some(jid) = token.strip_prefix("from:") {
            // Булос: фильтр сопоставляется с ключом разговора, а он голый
            // (см. `search_peer`).
            filter.from_jid = Some(crate::xmpp::util::bare_key(jid));
        } else if let Some(date) = token.strip_prefix("after:") {
            filter.after = parse_date_to_ts(date);
        } else if let Some(date) = token.strip_prefix("before:") {
            filter.before = parse_date_to_ts(date);
        } else if let Some(dir) = token.strip_prefix("dir:") {
            let dir_lower = dir.to_lowercase();
            if dir_lower == "in" || dir_lower == "out" {
                filter.direction = Some(dir_lower);
            }
        } else if let Some(peer) = jid_hint(token) {
            if peer.eq_ignore_ascii_case("myself") {
                filter.direction = Some("out".to_string());
            } else {
                filter.from_jid = Some(peer.to_string());
            }
        } else {
            terms.push(token.to_string());
        }
    }

    let text = terms.join(" ");
    (text, filter)
}

/// Голый токен запроса, который надо читать как **адрес контакта**, а не как
/// слово для полнотекстового поиска.
///
/// Разбор знает только `from:`/`after:`/`before:`/`dir:`, а человек печатает
/// `/search stranger@localhost p30beta`. Без этого адрес уехал бы в `MATCH`,
/// где ищется **тело** сообщения, — и человек получил бы «ничего не найдено»
/// о переписке, которая у него перед глазами. Тот же адрес в `from:` работает
/// правильно; значит `/search stranger@localhost http` и
/// `/search from:stranger@localhost http` — два разных ответа, что и выглядело
/// как «поиск внутри контакта не работает» (Ш30).
///
/// Берётся любой токен с `@` (в том числе с `@` в начале — отвыкать от
/// упоминаний не просим); ресурс в хвосте (`alice@сервер/Тел`) отбрасывается:
/// в базе разговор лежит по булосу. Правило намеренно грубое — «слово с `@`
/// есть адрес, остальное слово»: домен без `@` (`example.org`) остаётся
/// обычным словом, а кириллица в адресе не запрещена — IDN-домены существуют,
/// и `иван@яндекс.ру` человек пишет как адрес. `myself` — тоже адрес: «только
/// мои реплики», разворачивается в `dir:out` (колонка `jid_local` одна на все
/// разговоры и фильтром не покрыта). Ника формой `@ник` разбор не понимает:
/// ника в базе нет — есть подпись комнатной реплики (`sender_nick`), и «Алиса»
/// из двух комнат — две разные подписи, обещать фильтр по имени нечестно.
pub(crate) fn jid_hint(token: &str) -> Option<&str> {
    let t = token.strip_prefix('@').unwrap_or(token);
    let bare = t.split('/').next().unwrap_or(t);
    if bare.contains('@') {
        return Some(bare);
    }
    if bare.eq_ignore_ascii_case("myself") {
        return Some("myself");
    }
    None
}

/// Парсинг даты `YYYY-MM-DD` в Unix-метку (начало дня по UTC).
fn parse_date_to_ts(date: &str) -> Option<i64> {
    use time::Date;
    let fmt = time::format_description::parse_borrowed::<2>("[year]-[month]-[day]").ok()?;
    Some(
        Date::parse(date, &fmt)
            .ok()?
            .with_time(time::Time::MIDNIGHT)
            .assume_utc()
            .unix_timestamp(),
    )
}

// ---------------------------------------------------------------------------
// Типы
// ---------------------------------------------------------------------------

/// Направление сообщения.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Incoming,
    Outgoing,
}

/// Происхождение идентификатора станзы — все три ключа равноправны для
/// дедупликации, но пишутся в разные колонки и по-разному переживают пересылку.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdKind {
    /// `@id` самой станзы. Единственный ключ, который есть у моего исходящего
    /// сообщения до того, как его промаркировал сервер, — и он же доезжает до
    /// архива и до carbon-копии, потому что те пересылают станзу как есть.
    Origin,
    /// `<stanza-id xmlns='urn:xmpp:sid:0'/>` (XEP-0359).
    Stanza,
    /// Id записи внутри архива: `@id` обёртки `<result>` (XEP-0313 §4.2 — обязанный
    /// UID) и `<stanza-id xmlns='urn:xmpp:sid:0'/>` рядом с `<forwarded/>`
    /// (XEP-0359); существует только у MAM-копии.
    Result,
}

impl IdKind {
    fn as_str(self) -> &'static str {
        match self {
            IdKind::Origin => "origin",
            IdKind::Stanza => "stanza",
            IdKind::Result => "result",
        }
    }
}

/// Идентификатор станзы для дедупликации.
#[derive(Debug, Clone)]
pub struct MessageId<'a> {
    pub value: &'a str,
    pub kind: IdKind,
}

impl<'a> MessageId<'a> {
    pub fn new(value: &'a str, kind: IdKind) -> Self {
        Self { value, kind }
    }
}

/// Результат поиска с контекстом: несколько строк до и после совпадения.
#[derive(Debug, Clone)]
pub struct ContextLine {
    pub body: String,
    pub timestamp: i64,
    pub direction: Direction,
}

/// Результат поиска по FTS5 с highlight-маркерами для подсветки.
///
/// Поле `body_hl` содержит текст тела с вставленными управляющими символами
/// `\x01` (начало совпадения) и `\x02` (конец совпадения) от SQLite-функции
/// `highlight()`. В XMPP-сообщениях эти символы не встречаются (XML не
/// допускает управляющие символы), так что парсинг безопасен.
#[derive(Debug, Clone)]
pub struct SearchResultItem {
    pub id: i64,
    pub jid_local: String,
    pub jid_remote: String,
    /// Чистое тело сообщения (без маркеров).
    pub body: String,
    /// Тело с маркерами `\x01`/`\x02` от FTS5 highlight().
    pub body_hl: String,
    pub direction: Direction,
    pub timestamp: i64,
    pub stanza_id: Option<String>,
    pub mam_id: Option<String>,
    /// Предварительно отформатированные строки контекста до совпадения.
    pub context_before: Vec<String>,
    /// Предварительно отформатированные строки контекста после совпадения.
    pub context_after: Vec<String>,
}

/// Автор станции — чем она подписана в ленте и чем её можно различить позже.
///
/// Ник и полный адрес живут отдельно и друг из друга не выводятся. Для
/// комнаты `jid` = `комната/ник`, а ключ разговора в базе — голый адрес
/// комнаты: без отдельной колонки ник теряется безвозвратно, и архив
/// подписывает реплику Алисы адресом комнаты, тогда как живая лента подписала
/// её `Alice`. В личной переписке `nick` — `None`: ресурс (`peer/mobile`)
/// именем не является, а настоящий ник знает ростер, куда история не
/// заглядывает.
#[derive(Debug, Clone, Default)]
pub struct Author {
    /// Полный `from` станции, как его принёс сервер (с ресурсом).
    pub jid: Option<String>,
    /// Ник участника комнаты.
    pub nick: Option<String>,
}

impl Author {
    /// Автор неизвестен: станции без `from` и собственные исходящие, адрес
    /// которых рисует сервер.
    pub const UNKNOWN: Author = Author { jid: None, nick: None };

    pub fn new(jid: impl Into<String>, nick: Option<&str>) -> Author {
        Author {
            jid: Some(jid.into()),
            nick: nick.map(|n| n.to_string()),
        }
    }
}

// ---------------------------------------------------------------------------
// HistoryStore trait — тестируемость через реализацию
// ---------------------------------------------------------------------------

/// Хранилище истории сообщений.
///
/// Все методы принимают `&self`; конкретные реализации используют внутреннюю
/// мутабельность (Mutex / SQLite).
pub trait HistoryStore: std::fmt::Debug + Send {
    /// Вставить сообщение, пропустив уже известную станзу (дедупликация).
    /// Возвращает `Some(row_id)` для новой строки, `None` — дубликат.
    fn insert_with_ids(
        &self,
        jid_local: &str,
        jid_remote: &str,
        body: &str,
        direction: Direction,
        timestamp: i64,
        ids: &[MessageId<'_>],
    ) -> Result<Option<i64>, Box<dyn std::error::Error>>;

    /// То же, но с известным автором станции — ником и полным адресом. Без
    /// них комнатная реплика теряет подписанта: ключ разговора — голый адрес
    /// комнаты, ника в нём не остаётся. [`Self::insert_with_ids`] — частный
    /// случай с [`Author::UNKNOWN`].
    #[allow(clippy::too_many_arguments)]
    // Аргументов восемь вместе с `&self` — тот самый случай, для которого
    // DEVELOPMENT.md §2.4 обещает `#[allow]`: координата строки (аккаунт,
    // разговор, текст, направление, дата, идентификаторы) не сжимается, а
    // подписант к ней добавился.
    fn insert_with_ids_and_author(
        &self,
        jid_local: &str,
        jid_remote: &str,
        body: &str,
        direction: Direction,
        timestamp: i64,
        ids: &[MessageId<'_>],
        author: &Author,
    ) -> Result<Option<i64>, Box<dyn std::error::Error>>;

    /// Самый свежий timestamp в истории (нижняя граница MAM-докачки).
    fn last_timestamp(&self) -> Result<Option<i64>, Box<dyn std::error::Error>>;

    /// Количество строк в истории (для тестов и отладки).
    fn count(&self) -> Result<i64, Box<dyn std::error::Error>>;

    /// Сообщения с контактом с пагинацией (limit + offset).
    fn recent_with_offset(
        &self,
        jid_remote: &str,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<HistoryMessage>, Box<dyn std::error::Error>>;

    /// Сообщения с контактом от `since` (timestamp) до новейших.
    fn recent_since(
        &self,
        jid_remote: &str,
        since: i64,
        limit: usize,
    ) -> Result<Vec<HistoryMessage>, Box<dyn std::error::Error>>;

    /// Знает ли история станзу с таким идентификатором?
    fn knows_id(&self, sid: &str) -> Result<bool, Box<dyn std::error::Error>>;

    /// Поиск по FTS5 с контекстом (N строк до/после совпадения).
    fn search_with_context(
        &self,
        query: &str,
        limit: usize,
        context_lines: usize,
        filter: &SearchFilter,
    ) -> Result<Vec<SearchResultItem>, Box<dyn std::error::Error>>;

    /// Удалить все сообщения для контакта (jid_remote).
    fn delete_thread(&self, jid_remote: &str) -> Result<(), Box<dyn std::error::Error>>;

    /// Получить сохранённый отпечаток TLS-сертификата (TOFU).
    fn get_tls_pin(&self, host: &str) -> Result<Option<String>, Box<dyn std::error::Error>>;

    /// Сохранить отпечаток TLS-сертификата (TOFU).
    fn set_tls_pin(&self, host: &str, fingerprint: &str) -> Result<(), Box<dyn std::error::Error>>;

    /// Сохранить runtime-состояние приложения (статус, настроение).
    fn save_app_state(&self, key: &str, value: &str) -> Result<(), Box<dyn std::error::Error>>;

    /// Загрузить runtime-состояние приложения.
    fn load_app_state(&self, key: &str) -> Result<Option<String>, Box<dyn std::error::Error>>;
}

/// Результат поиска с контекстными строками вокруг совпадения.
#[derive(Debug, Clone)]
pub struct SearchResultWithContext {
    /// Совпавшее сообщение.
    pub item: SearchResultItem,
    /// Строки до совпадения (хронологический порядок).
    pub context_before: Vec<ContextLine>,
    /// Строки после совпадения.
    pub context_after: Vec<ContextLine>,
}
#[derive(Debug, Clone)]
pub struct HistoryMessage {
    pub id: i64,
    pub jid_local: String,
    pub jid_remote: String,
    pub body: String,
    pub direction: Direction,
    pub timestamp: i64,
    pub stanza_id: Option<String>,
    pub mam_id: Option<String>,
    /// Полный `from` автора. `None` у строк, написанных до появления колонки,
    /// и у станций, пришедших без `from`.
    pub sender_jid: Option<String>,
    /// Ник участника комнаты; в личной переписке `None` — ресурс ником не
    /// является.
    pub sender_nick: Option<String>,
}

impl HistoryMessage {
    /// Чем подписать входящую строку ленты: ником автора, когда он известен,
    /// и адресом собеседника когда нет. Для комнаты это разница между «реплику
    /// сказал адрес комнаты» и «реплику сказала Алиса». Исходящие рисует
    /// вызывающий — там автор всегда мы сами.
    pub fn sender_label(&self) -> &str {
        self.sender_nick.as_deref().unwrap_or(&self.jid_remote)
    }
}

/// Разбор строки выборки из `messages`. Колонки во всех пагинационных
/// запросах одни и те же, поэтому и разбор один: четыре копии порядка
/// колонок рано или поздно разъезжаются, а тихая подмена `direction` или
/// `stanza_id` в истории — это испорченные данные, а не упавший процесс.
fn history_message_from_row(row: &rusqlite::Row) -> rusqlite::Result<HistoryMessage> {
    Ok(HistoryMessage {
        id: row.get(0)?,
        jid_local: row.get(1)?,
        jid_remote: row.get(2)?,
        body: row.get(3)?,
        direction: match row.get::<_, String>(4)?.as_str() {
            "out" => Direction::Outgoing,
            _ => Direction::Incoming,
        },
        timestamp: row.get(5)?,
        stanza_id: row.get(6)?,
        mam_id: row.get(7)?,
        sender_jid: row.get(8)?,
        sender_nick: row.get(9)?,
    })
}

/// Захватить общий `Mutex<History>`, не делая вид, что отравленного замка
/// не бывает.
///
/// `lock().ok()` превращает панику другого потока в «истории нет»:
/// загрузчик получает пустой список, человек видит пустой чат, а в журнале
/// ни слова о том, что умер писатель. Отказ остаётся отказом (состояние
/// базы после чужой паники нам неизвестно), но он хотя бы слышен.
pub fn lock_history(
    history: &std::sync::Arc<std::sync::Mutex<History>>,
) -> Option<std::sync::MutexGuard<'_, History>> {
    match history.lock() {
        Ok(guard) => Some(guard),
        Err(_) => {
            tracing::error!(
                "история: мьютекс отравлен паникой другого потока — операция пропущена"
            );
            None
        }
    }
}

/// Stream Management state (XEP-0198).
///
/// **Вызывающих нет, и появиться они не могут на текущей библиотеке.**
/// `tokio-xmpp 6` держит своё `SmState` и `resume_info()` как `pub(super)`:
/// наружу отдаётся только `Event::Online { resumed: bool }`, а `<resume/>` —
/// nonza, которую `Client::send_stanza` не отправляет в принципе. То есть
/// клиенту нечем ни записать `previd`, ни вернуть его после рестарта.
///
/// Хранилище оставлено как заготовка (и описано в DEVELOPMENT.md §2.5): когда
/// библиотека откроет состояние — или когда вместо resume встанет более
/// простой XEP-0313 с границей по последней сохранённой строке, что и делает
/// сейчас `xmpp.rs::mam_start` — вызывающие появятся вместе с тестами ниже.
#[derive(Debug, Clone)]
pub struct SmState {
    pub account: String,
    pub previd: String,
    pub h: u32,
    pub acked_to: u32,
    pub resumed: bool,
    pub updated_at: i64,
}

/// Текст пользователя → выражение `MATCH`: каждое слово — фраза в кавычках
/// с суффиксом `*` для префиксного поиска (FTS5), слова объединяются И.
/// Префиксный поиск нужен, чтобы `http` находило и `https`: FTS5
/// по умолчанию ищет точное совпадение токена, а URL токенизируются
/// раздельно — `https://` даёт токен `https`, а не `http`.
///
/// Синтаксис FTS5: `"токен"*` — фраза из одного токена с префиксом.
/// Кавычки защищают от интерпретации как column filter (`https : //...`),
/// а `*` снаружи разрешает префиксное совпадение.
fn fts5_expression(query: &str) -> Option<String> {
    let words: Vec<String> = query
        .split_whitespace()
        .filter(|w| !w.is_empty())
        .map(|word| format!("\"{}\"*", word.replace('"', "\"\"")))
        .collect();
    if words.is_empty() {
        return None;
    }
    Some(words.join(" "))
}

/// Хранилище истории.
#[derive(Debug)]
pub struct History {
    conn: Connection,
}

/// Сузить права файла базы до 0600 — и не превращать отказ в ошибку открытия.
///
/// Права ставятся явно, а не через umask: база могла быть заведена прежней
/// версией клиента (0644 при обычной umask 022) или копией с другого места,
/// и тогда plaintext всей переписки вместе с таблицей `tls_pins` читается
/// всеми до конца жизни файла. Отсутствие файла — не повод шуметь: `-wal` и
/// `-shm` существуют, только пока в базу пишут.
fn tighten_private_db(path: &Path) {
    match crate::secret::tighten_private(path) {
        Ok(true) => tracing::warn!(
            "{path:?}: права были не 0600 — сузил; в этой базе лежат тела всех \
             сообщений и отпечатки сертификатов (tls_pins)"
        ),
        Ok(false) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => tracing::warn!("не смог проверить права {path:?}: {e}"),
    }
}

impl History {
    /// Открыть или создать БД истории **этого аккаунта** —
    /// `<XDG_CONFIG_HOME>/xmpp-tui/<jid>/history.db`.
    ///
    /// Раздельные базы на аккаунт нужны потому, что выборки фильтруются по
    /// `jid_remote`: контакт или комната у двух аккаунтов общие, и в общей
    /// базе второй клиент показывал бы переписку первого, включая исходящие.
    ///
    /// Прежняя общая база не переносится и не удаляется: если она есть, а
    /// своей ещё нет, в журнал ложится `WARN` с обоими путями — история
    /// «начинается с нуля» не должна выглядеть как её потеря.
    pub fn open_for(jid: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let dir = crate::paths::history_dir(jid)
            .ok_or("ни $XDG_CONFIG_HOME, ни $HOME не заданы — истории негде жить")?;
        let fresh = !dir.join("history.db").exists();
        let history = Self::open_at(&dir)?;
        if fresh {
            if let Some(legacy) = crate::paths::legacy_history_db() {
                if legacy.exists() {
                    tracing::warn!(
                        "История аккаунта {jid} начинается с нуля: новая база в {:?}, \
                         прежняя общая база {:?} осталась нетронутой и больше не открывается",
                        dir.join("history.db"),
                        legacy
                    );
                }
            }
        }
        Ok(history)
    }

    /// Открыть или создать БД истории в указанной директории.
    pub fn open_at(dir: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        if crate::secret::private_dir(dir)? {
            tracing::warn!(
                "каталог истории {dir:?} был доступен шире 0700 — сузил; \
                 по именам подкаталогов виден список собеседников"
            );
        }
        let path = dir.join("history.db");

        let conn = Connection::open(&path)?;
        // До первой же записи: SQLite заводит файл под umask, а чинить
        // распоясание постфактум — значит оставить переписку читаемой до
        // первого открытия этим клиентом (то есть до следующего запуска).
        tighten_private_db(&path);
        // WAL — лучше конкурентность (писатель не блокирует читателей)
        // cache_size — лимит страниц в кеше (−500 = ~2 МБ на странице 4096,
        // минус значит «страниц», а не «байт»). По дефолту SQLite резервирует
        // 2000 страниц (~8 МБ), что для истории чата — перебор.
        conn.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA cache_size=-500;",
        )?;

        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS messages (
                id          INTEGER PRIMARY KEY AUTOINCREMENT,
                jid_local   TEXT NOT NULL,
                jid_remote  TEXT NOT NULL,
                body        TEXT NOT NULL,
                direction   TEXT NOT NULL CHECK(direction IN ('in', 'out')),
                timestamp   INTEGER NOT NULL,
                stanza_id   TEXT,
                mam_id      TEXT,
                -- Автор станции: полный `from` и ник участника комнаты. В
                -- ключ разговора (`jid_remote`) ник не попадает — там голый
                -- адрес комнаты, — так что без этих колонок подписант реплики
                -- теряется безвозвратно.
                sender_jid  TEXT,
                sender_nick TEXT
            );

            CREATE INDEX IF NOT EXISTS idx_messages_jid_remote
                ON messages(jid_remote, timestamp);

            -- Идентификаторы станз: один message -> несколько id. Ключ
            -- дедупликации, а не колонка messages.stanza_id: MAM-копия несёт
            -- result-id, живая доставка — stanza-id, и сопоставить их можно
            -- только по перечню, а не по первому попавшемуся.
            CREATE TABLE IF NOT EXISTS message_ids (
                sid        TEXT PRIMARY KEY,
                kind       TEXT NOT NULL CHECK(kind IN ('origin', 'stanza', 'result')),
                message_id INTEGER NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_message_ids_message
                ON message_ids(message_id);

            -- FTS5 (external content table)
            CREATE VIRTUAL TABLE IF NOT EXISTS messages_fts USING fts5(
                body,
                content=messages,
                content_rowid=id
            );

            -- Триггеры синхронизации FTS
            CREATE TRIGGER IF NOT EXISTS messages_ai AFTER INSERT ON messages BEGIN
                INSERT INTO messages_fts(rowid, body) VALUES (new.id, new.body);
            END;

            CREATE TRIGGER IF NOT EXISTS messages_ad AFTER DELETE ON messages BEGIN
                INSERT INTO messages_fts(messages_fts, rowid, body)
                VALUES('delete', old.id, old.body);
            END;

            CREATE TRIGGER IF NOT EXISTS messages_au AFTER UPDATE ON messages BEGIN
                INSERT INTO messages_fts(messages_fts, rowid, body)
                VALUES('delete', old.id, old.body);
                INSERT INTO messages_fts(rowid, body) VALUES (new.id, new.body);
            END;

            -- Stream Management (XEP-0198). Таблица есть, строк в ней не было и
            -- нет: previd наружу не отдаётся — tokio-xmpp 6 держит SmState и
            -- resume_info() как pub(super), а событие отдаёт только
            -- Event::Online { resumed }. Оффлайн-окно закрывается через MAM
            -- (xmpp.rs::mam_start), а не через resume.
            CREATE TABLE IF NOT EXISTS stream_state (
                account    TEXT PRIMARY KEY,
                previd     TEXT NOT NULL,
                h          INTEGER NOT NULL,
                acked_to   INTEGER NOT NULL DEFAULT 0,
                resumed    INTEGER NOT NULL DEFAULT 0,
                updated_at INTEGER NOT NULL
            );

            -- TLS certificate pinning (TOFU). Хранит отпечатки сертификатов
            -- серверов, запомненные при первом подключении.
            CREATE TABLE IF NOT EXISTS tls_pins (
                host        TEXT PRIMARY KEY,
                fingerprint TEXT NOT NULL,
                updated_at  INTEGER NOT NULL
            );

            -- Состояние приложения: статус, настроение.
            -- Позволяет сохранять runtime-состояние (status show/text, mood)
            -- между сессиями, чтобы восстановить при следующем запуске.
            CREATE TABLE IF NOT EXISTS app_state (
                key         TEXT PRIMARY KEY,
                value       TEXT NOT NULL,
                updated_at  INTEGER NOT NULL
            );

            -- Пустоты, о которых сервер ответил сам: интервалы архива, на
            -- которые MAM вернул ни одной станции. Отдельная таблица, а не
            -- строка в `messages` — метка описывает ОТСУТСТВИЕ строк, и
            -- вставить её в переписку значит соврать читателю, будто что-то
            -- было сказано. Реестр покрытия в `MamEngine` живёт в памяти и
            -- умирает вместе с процессом, поэтому мёртвый интервал после
            -- перезапуска спрашивался заново; эти строки — его постоянная
            -- часть. Создаются в общем батче, а не миграцией: `IF NOT EXISTS`
            -- догоняет и старые базы, а `PRAGMA user_version` трогать нельзя —
            -- он вновь включил бы `migrate_dedup`, которая на свежих данных
            -- съедает законные повторы одного текста
            -- (`test_insert_without_ids_never_dedups`).
            CREATE TABLE IF NOT EXISTS mam_gaps (
                jid          TEXT NOT NULL,
                from_ts      INTEGER NOT NULL,
                to_ts        INTEGER NOT NULL,
                confirmed_at INTEGER NOT NULL,
                PRIMARY KEY (jid, from_ts, to_ts)
            );

            CREATE INDEX IF NOT EXISTS idx_mam_gaps_jid
                ON mam_gaps(jid, from_ts);",
        )?;

        migrate_dedup(&conn)?;

        // Спутники WAL создаются первой записью — схема и миграции выше уже
        // писали, так что `-wal`/`-shm` здесь существуют. Их отсутствие —
        // штатный случай (read-only ФС, `journal_mode` не поднялся), а не
        // ошибка: при следующем открытии они попадут под проверку снова.
        for sidecar in ["history.db-wal", "history.db-shm"] {
            tighten_private_db(&dir.join(sidecar));
        }

        Ok(Self { conn })
    }

    /// Вставить сообщение в историю без идентификаторов — то есть без
    /// дедупликации: одинаковые строки будут лежать сколько их вставили.
    pub fn insert(
        &self,
        jid_local: &str,
        jid_remote: &str,
        body: &str,
        direction: Direction,
        timestamp: i64,
    ) -> Result<(), Box<dyn std::error::Error>> {
        self.insert_with_ids(jid_local, jid_remote, body, direction, timestamp, &[])
            .map(|_| ())
    }

    /// Вставить сообщение, пропустив уже известную станзу, — без автора
    /// ([`Author::UNKNOWN`]); правила дедупликации там же, где у
    /// [`Self::insert_with_ids_and_author`].
    pub fn insert_with_ids(
        &self,
        jid_local: &str,
        jid_remote: &str,
        body: &str,
        direction: Direction,
        timestamp: i64,
        ids: &[MessageId<'_>],
    ) -> Result<Option<i64>, Box<dyn std::error::Error>> {
        self.insert_with_ids_and_author(
            jid_local,
            jid_remote,
            body,
            direction,
            timestamp,
            ids,
            &Author::UNKNOWN,
        )
    }

    /// Вставить сообщение, пропустив уже известную станзу и запомнив её
    /// автора.
    ///
    /// Возвращает `None`, если станза числится за другой строкой: та же станза
    /// пришла второй дорогой — MAM-выкладка следом за живой доставкой,
    /// carbon-копия сообщения с чужого ресурса, повторная выкладка архива после
    /// reconnect. Проверка и вставка сидят в одной транзакции, иначе две дороги,
    /// пришедшие одновременно, успели бы записать по строке.
    ///
    /// Исключение — `origin`-id, выданный самим клиентом: он не обязан быть
    /// уникальным между запусками, так что по нему повтор признаётся только
    /// вместе с совпадением содержимого — того же разговора и того же текста,
    /// но НЕ того же направления: комната возвращает автору его же станцию
    /// (XEP-0045 §7.4) и её архивная копия тоже авторствована комнатой.
    /// Совпавшую копию не выбрасываем молча, а привязываем её серверные id к
    /// уже лежащей строке.
    ///
    /// Пустой `ids` дедуплицировать нечем — вставка всегда условно «первая».
    #[allow(clippy::too_many_arguments)]
    // Лимит аргументов снят по тому же основанию, что и у одноимённого метода
    // трейта, — см. комментарий там.
    pub fn insert_with_ids_and_author(
        &self,
        jid_local: &str,
        jid_remote: &str,
        body: &str,
        direction: Direction,
        timestamp: i64,
        ids: &[MessageId<'_>],
        author: &Author,
    ) -> Result<Option<i64>, Box<dyn std::error::Error>> {
        let dir = match direction {
            Direction::Incoming => "in",
            Direction::Outgoing => "out",
        };
        // Кап F7 на границе базы: `from` станции и OCC-ник диктует отправитель,
        // а колонки `sender_jid`/`sender_nick` читаются лентой при загрузке
        // истории — минуя кап на приёме. Здесь кап ловит и тех, кто пишет в
        // базу мимо TUI (выкладка из архива). Внутри капа `cap_inbound` не
        // копирует.
        let author_jid = author
            .jid
            .as_ref()
            .map(|jid| crate::scrub::cap_inbound(jid, crate::scrub::MAX_INBOUND_FIELD));
        let author_nick = author
            .nick
            .as_ref()
            .map(|nick| crate::scrub::cap_inbound(nick, crate::scrub::MAX_INBOUND_FIELD));
        // В колонки — по одному id каждого сорта: `stanza_id` то, чем станзу
        // видел отправитель (`@id` или `<stanza-id>`), `mam_id` — id записи
        // внутри архива. Полный перечень живёт в `message_ids`.
        let stanza_id = ids
            .iter()
            .find(|m| m.kind != IdKind::Result)
            .map(|m| m.value);
        let mam_id = ids
            .iter()
            .find(|m| m.kind == IdKind::Result)
            .map(|m| m.value);

        let tx = self.conn.unchecked_transaction()?;
        // Совпадение по `sid` — ещё не «та же станза». `result`/`stanza` выдал
        // сервер, они надёжны; `origin` выдаёт клиент, а клиент, нумерующий их
        // счётчиком без токена процесса, после перезапуска раздаёт прежние
        // номера новым сообщениям. Поэтому по `origin`-id признаём повтор
        // только когда совпало и содержимое: два разных текста с одним
        // `origin`-id — это две станции, и молча выбросить вторую означает
        // потерять сообщение навсегда (так и терялись самые свежие).
        //
        // `direction` в перечень признаков НЕ входит, и это не упущение: у
        // одной станции он честно бывает разным на двух дорогах. Комната
        // обязана вернуть сообщение автору (XEP-0045 §7.4), автор архивной
        // копии — тоже комната, так что при отправке станция легла
        // `out`, а её же реплика приходит `in`. Сверять направление значило
        // бы объявлять нашу собственную реплику другой станцией: на каждое
        // своё сообщение в комнате росла вторая строка, а при загрузке
        // истории она ещё и подписывалась адресом комнаты вместо ника.
        let mut echo = None;
        for id in ids {
            let seen: Option<i64> = tx
                .query_row(
                    "SELECT message_id FROM message_ids WHERE sid = ?1",
                    params![id.value],
                    |row| row.get(0),
                )
                .ok();
            let Some(row_id) = seen else { continue };
            if id.kind != IdKind::Origin {
                // Копия той же станции, подтверждённая серверным id. Строку не
                // плодим, но идентификаторы этой станции дописываем к найденной
                // строке — как в `origin`-ветке ниже. Раньше отсюда шли прямо
                // на откат транзакции, и `result` (ключ записи в архиве) не
                // попадал в базу никогда: станция опознаётся по `stanza`-id, а
                // ключ архива выбрасывался вместе с транзакцией. Живой прогон
                // `p4-muc-ejabberd-arch` (2026-12-24): строка вечно стояла с
                // `ids=origin,stanza`, хотя ejabberd выдал её из mod_mam_archive.
                attach_ids(&tx, row_id, ids)?;
                tx.commit()?;
                return Ok(None);
            }
            let same: bool = tx
                .query_row(
                    "SELECT 1 FROM messages
                     WHERE id = ?1 AND jid_local = ?2 AND jid_remote = ?3
                       AND body = ?4",
                    params![row_id, jid_local, jid_remote, body],
                    |_| Ok(()),
                )
                .is_ok();
            if same {
                echo = Some(row_id);
            } else {
                tracing::warn!(
                    "history: id {:?} выдан второй станции (строка {row_id} \
                     занята другим содержимым) — пишем отдельной строкой",
                    id.value
                );
            }
        }
        if let Some(row_id) = echo {
            // Копия той же станции: строку не плодим, но пришедшие id дописываем
            // к ней. Иначе база так и не узнает про выкладку, и MAM будет
            // приносить это сообщение на каждом запуске — id архива тем и
            // полезен, что живёт в строке.
            attach_ids(&tx, row_id, ids)?;
            tx.commit()?;
            return Ok(None);
        }

        tx.execute(
            "INSERT INTO messages (jid_local, jid_remote, body, direction, timestamp,
                                   stanza_id, mam_id, sender_jid, sender_nick)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                jid_local,
                jid_remote,
                body,
                dir,
                timestamp,
                stanza_id,
                mam_id,
                author_jid.as_deref(),
                author_nick.as_deref()
            ],
        )?;
        let row_id = tx.last_insert_rowid();
        for id in ids {
            put_id(&tx, id.value, id.kind, row_id)?;
        }
        tx.commit()?;
        Ok(Some(row_id))
    }

    /// Самый свежий `timestamp` в истории — нижняя граница MAM-докачки
    /// (`xmpp.rs::mam_start`). `None` на пустой базе: тогда окно берётся по
    /// умолчанию, а не «весь архив с начала времён».
    pub fn last_timestamp(&self) -> Result<Option<i64>, Box<dyn std::error::Error>> {
        let ts = self
            .conn
            .query_row("SELECT MAX(timestamp) FROM messages", params![], |row| {
                row.get::<_, Option<i64>>(0)
            })?;
        Ok(ts)
    }

    /// Всего строк в истории (для тестов и отладки).
    pub fn count(&self) -> Result<i64, Box<dyn std::error::Error>> {
        let n = self
            .conn
            .query_row("SELECT COUNT(*) FROM messages", params![], |row| row.get(0))?;
        Ok(n)
    }

    /// Дописать `stanza_id` уже сохранённой строке (идентификатор иногда
    /// доезжает позже станзы). Держится в согласии с `message_ids`, иначе
    /// колонка и дедуп-ключ начнут врать друг другу.
    ///
    /// Вызывающих из клиента нет: идентификаторы пишутся в момент вставки
    /// (`store_message` → `insert_with_ids`), а станза с новым id для уже
    /// сохранённой строки — это как раз та копия, которую `insert_with_ids`
    /// отбраковывает как дубликат. Держим как API хранилища.
    pub fn set_stanza_id(
        &self,
        id: i64,
        stanza_id: &str,
    ) -> Result<(), Box<dyn std::error::Error>> {
        self.conn.execute(
            "UPDATE messages SET stanza_id = ?1 WHERE id = ?2",
            params![stanza_id, id],
        )?;
        self.register_id(stanza_id, IdKind::Stanza, id)
    }

    /// Дописать `mam_id` (id записи в архиве) уже сохранённой строке.
    /// Вызывающих нет — по той же причине, что у [`Self::set_stanza_id`].
    pub fn set_mam_id(&self, id: i64, mam_id: &str) -> Result<(), Box<dyn std::error::Error>> {
        self.conn.execute(
            "UPDATE messages SET mam_id = ?1 WHERE id = ?2",
            params![mam_id, id],
        )?;
        self.register_id(mam_id, IdKind::Result, id)
    }

    /// Знает ли история станзу с таким идентификатором? Из клиента не
    /// вызывается: `insert_with_ids` проверяет те же ключи сам — им, а не этим
    /// методом, нужен запрос внутри транзакции.
    pub fn knows_id(&self, sid: &str) -> Result<bool, Box<dyn std::error::Error>> {
        let found: Option<i64> = self
            .conn
            .query_row(
                "SELECT message_id FROM message_ids WHERE sid = ?1",
                params![sid],
                |row| row.get(0),
            )
            .ok();
        Ok(found.is_some())
    }

    fn register_id(
        &self,
        sid: &str,
        kind: IdKind,
        message_id: i64,
    ) -> Result<(), Box<dyn std::error::Error>> {
        put_id(&self.conn, sid, kind, message_id)
    }

    /// Поиск по FTS5.
    pub fn search(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<HistoryMessage>, Box<dyn std::error::Error>> {
        let limit = limit as i64;
        // MATCH ждёт выражение FTS5, а не текст пользователя: URL, кавычка,
        // «NOT» или висячее «AND» иначе разбираются как синтаксис запроса.
        let expression = match fts5_expression(query) {
            Some(expression) => expression,
            // Ни одного слова — нет и выборки (пустое MATCH для FTS5 — ошибка).
            None => return Ok(Vec::new()),
        };
        let mut stmt = self.conn.prepare(
            "SELECT m.id, m.jid_local, m.jid_remote, m.body, m.direction,
                    m.timestamp, m.stanza_id, m.mam_id, m.sender_jid, m.sender_nick
             FROM messages_fts f
             JOIN messages m ON f.rowid = m.id
             WHERE messages_fts MATCH ?1
             ORDER BY m.timestamp DESC
             LIMIT ?2",
        )?;

        let rows = stmt.query_map(params![expression, limit], history_message_from_row)?;

        let mut results = Vec::new();
        for row in rows {
            results.push(row?);
        }
        Ok(results)
    }

    /// Поиск по FTS5 с highlight() — возвращает структурированные результаты
    /// с маркерами совпадений (`\x01`/`\x02`) в `body_hl`.
    pub fn search_with_highlight(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SearchResultItem>, Box<dyn std::error::Error>> {
        self.search_with_highlight_filtered(query, limit, &SearchFilter::default())
    }

    fn search_with_highlight_filtered(
        &self,
        query: &str,
        limit: usize,
        filter: &SearchFilter,
    ) -> Result<Vec<SearchResultItem>, Box<dyn std::error::Error>> {
        let limit = limit as i64;
        let expression = match fts5_expression(query) {
            Some(expression) => expression,
            None => return Ok(Vec::new()),
        };
        let mut stmt = self.conn.prepare(
            "SELECT m.id, m.jid_local, m.jid_remote,
                    highlight(messages_fts, 0, '\x01', '\x02') AS body_hl,
                    m.direction, m.timestamp, m.stanza_id, m.mam_id
             FROM messages_fts f
             JOIN messages m ON f.rowid = m.id
             WHERE messages_fts MATCH ?1
               AND (
                   ?2 IS NULL
                   OR m.jid_remote = ?2
                   -- Живые станции писались в jid_remote с ресурсом до того,
                   -- как ключ разговора нормализовался в булос; старые базы
                   -- смешаны, и `/search` обязан видеть обе формы. Равенство
                   -- префикса вместо LIKE: в JID встречаются `_` и `%`.
                   OR substr(m.jid_remote, 1, length(?2) + 1) = ?2 || '/'
               )
               AND (?3 IS NULL OR m.timestamp >= ?3)
               AND (?4 IS NULL OR m.timestamp <= ?4)
               AND (?5 IS NULL OR m.direction = ?5)
             ORDER BY m.timestamp DESC
             LIMIT ?6",
        )?;

        let rows = stmt.query_map(
            params![
                expression,
                filter.from_jid,
                filter.after,
                filter.before,
                filter.direction,
                limit
            ],
            |row| {
                let body_hl: String = row.get::<_, String>(3)?;
                let body = body_hl.replace(['\x01', '\x02'], "");
                Ok(SearchResultItem {
                    id: row.get(0)?,
                    jid_local: row.get(1)?,
                    jid_remote: row.get(2)?,
                    body_hl,
                    body,
                    direction: match row.get::<_, String>(4)?.as_str() {
                        "out" => Direction::Outgoing,
                        _ => Direction::Incoming,
                    },
                    timestamp: row.get(5)?,
                    stanza_id: row.get(6)?,
                    mam_id: row.get(7)?,
                    context_before: vec![],
                    context_after: vec![],
                })
            },
        )?;

        let mut results = Vec::new();
        for row in rows {
            results.push(row?);
        }
        Ok(results)
    }

    /// Поиск **внутри одного контакта**: `jid` уходит параметром в `WHERE`, а
    /// слова — в `MATCH`. Иначе адрес искался бы в теле чужих сообщений
    /// (FTS5-таблица построена только по `body`), и `/search stranger@localhost
    /// слово` отвечало бы «ничего не найдено» о переписке, которая у человека
    /// перед глазами (Ш30). Пустые `query` — «покажи, что у контакта вообще
    /// есть»: пустой `MATCH` для FTS5 запрещён, поэтому там обычная выборка.
    pub fn search_peer(
        &self,
        jid: &str,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SearchResultItem>, Box<dyn std::error::Error>> {
        let q = query.trim();
        // Ключ разговора — булос: живые строки исторически писались с ресурсом
        // (см. `t_поиск_по_контакту_не_теряет_строки_с_ресурсом`).
        let jid = crate::xmpp::util::bare_key(jid);
        if !q.is_empty() {
            let filter = SearchFilter {
                from_jid: Some(jid.to_string()),
                ..Default::default()
            };
            return self.search_with_context(q, limit, 3, &filter);
        }
        let mut stmt = self.conn.prepare(
            "SELECT m.id, m.jid_local, m.jid_remote, m.body AS body_hl, m.direction,
                    m.timestamp, m.stanza_id, m.mam_id
             FROM messages m
             WHERE m.jid_remote = ?1
                OR substr(m.jid_remote, 1, length(?1) + 1) = ?1 || '/'
             ORDER BY m.timestamp DESC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![jid.to_string(), limit as i64], |row| {
            let body: String = row.get(3)?;
            Ok(SearchResultItem {
                id: row.get(0)?,
                jid_local: row.get(1)?,
                jid_remote: row.get(2)?,
                body_hl: body.clone(),
                body,
                direction: match row.get::<_, String>(4)?.as_str() {
                    "out" => Direction::Outgoing,
                    _ => Direction::Incoming,
                },
                timestamp: row.get(5)?,
                stanza_id: row.get(6)?,
                mam_id: row.get(7)?,
                context_before: vec![],
                context_after: vec![],
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Поиск с контекстом — N строк до и после каждого совпадения.
    ///
    /// Контекстные строки записываются в `SearchResultItem.context_before`
    /// и `context_after` в виде уже отформатированного текста для TUI.
    pub fn search_with_context(
        &self,
        query: &str,
        limit: usize,
        context_lines: usize,
        filter: &SearchFilter,
    ) -> Result<Vec<SearchResultItem>, Box<dyn std::error::Error>> {
        let mut items = self.search_with_highlight_filtered(query, limit, filter)?;
        if items.is_empty() {
            return Ok(items);
        }
        let ctx = context_lines as i64;

        let mut before_stmt = self.conn.prepare(
            "SELECT body, timestamp, direction FROM messages
             WHERE jid_remote = ?1 AND jid_local = ?2
               AND timestamp < ?3
             ORDER BY timestamp DESC
             LIMIT ?4",
        )?;
        let mut after_stmt = self.conn.prepare(
            "SELECT body, timestamp, direction FROM messages
             WHERE jid_remote = ?1 AND jid_local = ?2
               AND timestamp > ?3
             ORDER BY timestamp ASC
             LIMIT ?4",
        )?;

        for item in &mut items {
            // Контекст до (обратный хронологический, разворачиваем)
            let before_rows: Vec<(String, i64, Direction)> = before_stmt
                .query_map(
                    params![item.jid_remote, item.jid_local, item.timestamp, ctx],
                    |row| {
                        let dir = match row.get::<_, String>(2)?.as_str() {
                            "out" => Direction::Outgoing,
                            _ => Direction::Incoming,
                        };
                        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?, dir))
                    },
                )?
                .collect::<Result<Vec<_>, _>>()?;

            item.context_before = before_rows
                .into_iter()
                .rev()
                .map(|(body, ts, dir)| {
                    let arrow = match dir {
                        Direction::Outgoing => "←",
                        Direction::Incoming => "→",
                    };
                    // Формат: "┊ {arrow} [{HH:MM}] body"
                    let hhmm = crate::xmpp::util::format_ts(ts);
                    format!("┊ {arrow} [{hhmm}] {body}")
                })
                .collect();

            // Контекст после
            let after_rows: Vec<(String, i64, Direction)> = after_stmt
                .query_map(
                    params![item.jid_remote, item.jid_local, item.timestamp, ctx],
                    |row| {
                        let dir = match row.get::<_, String>(2)?.as_str() {
                            "out" => Direction::Outgoing,
                            _ => Direction::Incoming,
                        };
                        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?, dir))
                    },
                )?
                .collect::<Result<Vec<_>, _>>()?;

            item.context_after = after_rows
                .iter()
                .map(|(body, ts, dir)| {
                    let arrow = match dir {
                        Direction::Outgoing => "←",
                        Direction::Incoming => "→",
                    };
                    let hhmm = crate::xmpp::util::format_ts(*ts);
                    format!("┊ {arrow} [{hhmm}] {body}")
                })
                .collect();
        }
        Ok(items)
    }

    /// Последние N сообщений с указанным контактом.
    pub fn recent(
        &self,
        jid_remote: &str,
        limit: usize,
    ) -> Result<Vec<HistoryMessage>, Box<dyn std::error::Error>> {
        self.recent_with_offset(jid_remote, limit, 0)
    }

    /// Сообщения с указанным контактом с пагинацией (limit + offset).
    ///
    /// `offset` — сколько последних строк пропустить (0 = без пропуска).
    /// Используется для `/more`: история читается пачками от нового конца
    /// вглубь архива.
    pub fn recent_with_offset(
        &self,
        jid_remote: &str,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<HistoryMessage>, Box<dyn std::error::Error>> {
        let limit = limit as i64;
        let offset = offset as i64;
        let mut stmt = self.conn.prepare(
            "SELECT id, jid_local, jid_remote, body, direction,
                    timestamp, stanza_id, mam_id, sender_jid, sender_nick
             FROM messages
             WHERE jid_remote = ?1
             ORDER BY timestamp DESC
             LIMIT ?2 OFFSET ?3",
        )?;

        let rows = stmt.query_map(params![jid_remote, limit, offset], history_message_from_row)?;

        let mut results = Vec::new();
        for row in rows {
            results.push(row?);
        }
        Ok(results)
    }

    /// Сообщения с указанным контактом от `since` (Unix timestamp) до
    /// новейшего, максимум `limit` штук. Используется для автоподгрузки
    /// истории при активации буфера (history_auto_load_minutes).
    pub fn recent_since(
        &self,
        jid_remote: &str,
        since: i64,
        limit: usize,
    ) -> Result<Vec<HistoryMessage>, Box<dyn std::error::Error>> {
        let limit = limit as i64;
        let mut stmt = self.conn.prepare(
            "SELECT id, jid_local, jid_remote, body, direction,
                    timestamp, stanza_id, mam_id, sender_jid, sender_nick
             FROM messages
             WHERE jid_remote = ?1 AND timestamp >= ?2
             ORDER BY timestamp DESC
             LIMIT ?3",
        )?;

        let rows = stmt.query_map(params![jid_remote, since, limit], history_message_from_row)?;

        let mut results = Vec::new();
        for row in rows {
            results.push(row?);
        }
        Ok(results)
    }

    /// Хвост ленты: самые свежие `limit` сообщений строже `after`, в порядке,
    /// обратном `before_cursor` — по возрастанию, готовые встать в конец
    /// буфера. Так догружают то, что осталось за нижним краем, когда лента
    /// упёрлась в [`Buffer::reader_cap`](crate::buffer::Buffer::reader_cap).
    pub fn tail_after(
        &self,
        jid_remote: &str,
        after: i64,
        limit: usize,
    ) -> Result<Vec<HistoryMessage>, Box<dyn std::error::Error>> {
        let limit = limit as i64;
        let mut stmt = self.conn.prepare(
            "SELECT id, jid_local, jid_remote, body, direction,
                    timestamp, stanza_id, mam_id, sender_jid, sender_nick
             FROM messages
             WHERE jid_remote = ?1 AND timestamp > ?2
             ORDER BY timestamp DESC, id DESC
             LIMIT ?3",
        )?;

        let rows = stmt.query_map(params![jid_remote, after, limit], history_message_from_row)?;

        let mut results = Vec::new();
        for row in rows {
            results.push(row?);
        }
        results.reverse();
        Ok(results)
    }

    /// Штамп самой свежей записи ленты. Нужен ленте, чтобы понять, чем
    /// кончается её собственная копия истории: база живёт в другом слое, и
    /// буфер не знает, до какой строки она докачана.
    pub fn newest_stamp(
        &self,
        jid_remote: &str,
    ) -> Result<Option<i64>, Box<dyn std::error::Error>> {
        let stamp: Option<i64> = self.conn.query_row(
            "SELECT timestamp FROM messages
             WHERE jid_remote = ?1 ORDER BY timestamp DESC, id DESC LIMIT 1",
            params![jid_remote],
            |row| row.get(0),
        )?;
        Ok(stamp)
    }

    /// Страница истории перед курсором `(timestamp, id)` — чтение архива
    /// вверх, к более старым сообщениям. `None` курсор = самая свежая страница.
    ///
    /// Курсор составной и держит `id`, а не `OFFSET`: смещение в строках
    /// базы никак не связано с числом строк буфера (эхо отправителя,
    /// служебные строки и MAM-реплеи в буфере есть, а в этой выборке их
    /// нет), поэтому `OFFSET` проглатывал ровно столько строк архива,
    /// сколько служебных строк накопилось в окне. Порядок же по одному
    /// `timestamp` не стабилен: строки, попавшие в ту же секунду, что
    /// граница, при `timestamp < ?` не вернулись бы никогда.
    pub fn before_cursor(
        &self,
        jid_remote: &str,
        cursor: Option<(i64, i64)>,
        limit: usize,
    ) -> Result<Vec<HistoryMessage>, Box<dyn std::error::Error>> {
        let (before_ts, before_id) = cursor.unwrap_or((i64::MAX, i64::MAX));
        let mut stmt = self.conn.prepare(
            "SELECT id, jid_local, jid_remote, body, direction,
                    timestamp, stanza_id, mam_id, sender_jid, sender_nick
             FROM messages
             WHERE jid_remote = ?1
               AND (timestamp < ?2 OR (timestamp = ?2 AND id < ?3))
             ORDER BY timestamp DESC, id DESC
             LIMIT ?4",
        )?;

        let rows = stmt.query_map(
            params![jid_remote, before_ts, before_id, limit as i64],
            history_message_from_row,
        )?;

        let mut results = Vec::new();
        for row in rows {
            results.push(row?);
        }
        Ok(results)
    }

    /// Получить сообщение по ID. Точечных обращений у клиента нет: TUI читает
    /// историю срезами — `recent` и `search`.
    pub fn get_by_id(&self, id: i64) -> Result<Option<HistoryMessage>, Box<dyn std::error::Error>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, jid_local, jid_remote, body, direction,
                    timestamp, stanza_id, mam_id, sender_jid, sender_nick
             FROM messages WHERE id = ?1",
        )?;

        let mut rows = stmt.query_map(params![id], history_message_from_row)?;

        match rows.next() {
            Some(row) => Ok(Some(row?)),
            None => Ok(None),
        }
    }

    /// Сохранить SM state для аккаунта (upsert).
    pub fn save_sm_state(&self, state: &SmState) -> Result<(), Box<dyn std::error::Error>> {
        self.conn.execute(
            "INSERT INTO stream_state (account, previd, h, acked_to, resumed, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(account) DO UPDATE SET
                previd = excluded.previd,
                h = excluded.h,
                acked_to = excluded.acked_to,
                resumed = excluded.resumed,
                updated_at = excluded.updated_at",
            params![
                state.account,
                state.previd,
                state.h,
                state.acked_to,
                state.resumed as i32,
                state.updated_at,
            ],
        )?;
        Ok(())
    }

    /// Загрузить SM state для аккаунта.
    pub fn load_sm_state(
        &self,
        account: &str,
    ) -> Result<Option<SmState>, Box<dyn std::error::Error>> {
        let mut stmt = self.conn.prepare(
            "SELECT account, previd, h, acked_to, resumed, updated_at
             FROM stream_state WHERE account = ?1",
        )?;

        let mut rows = stmt.query_map(params![account], |row| {
            Ok(SmState {
                account: row.get(0)?,
                previd: row.get(1)?,
                h: row.get::<_, i64>(2)? as u32,
                acked_to: row.get::<_, i64>(3)? as u32,
                resumed: row.get::<_, i32>(4)? != 0,
                updated_at: row.get(5)?,
            })
        })?;

        match rows.next() {
            Some(row) => Ok(Some(row?)),
            None => Ok(None),
        }
    }

    /// Сохранить runtime-состояние приложения (статус, настроение).
    ///
    /// Ключи: `status_show`, `status_text`, `mood`, `mood_text`.
    /// Значение — текстовое; для show используются строки "chat", "away",
    /// "dnd", "xa".
    pub fn save_app_state(&self, key: &str, value: &str) -> Result<(), Box<dyn std::error::Error>> {
        use std::time::{SystemTime, UNIX_EPOCH};
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        self.conn.execute(
            "INSERT INTO app_state (key, value, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET value = ?2, updated_at = ?3",
            params![key, value, now],
        )?;
        Ok(())
    }

    /// Загрузить runtime-состояние приложения.
    pub fn load_app_state(&self, key: &str) -> Result<Option<String>, Box<dyn std::error::Error>> {
        let mut stmt = self
            .conn
            .prepare("SELECT value FROM app_state WHERE key = ?1")?;
        match stmt.query_row(params![key], |row| row.get(0)) {
            Ok(val) => Ok(Some(val)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Удалить SM state для аккаунта (при чистом отключении).
    pub fn delete_sm_state(&self, account: &str) -> Result<(), Box<dyn std::error::Error>> {
        self.conn.execute(
            "DELETE FROM stream_state WHERE account = ?1",
            params![account],
        )?;
        Ok(())
    }

    // -----------------------------------------------------------------------
    // Пустоты архива (MAM)
    // -----------------------------------------------------------------------

    /// Запомнить, что сервер подтвердил пустоту интервала `[from_ts, to_ts]`
    /// в архиве `jid` — ни одной станции на весь запрошенный диапазон.
    ///
    /// Соседние и перекрывающиеся диапазоны сливаются при записи: обход дыры
    /// идёт сегментами по сутки, и без слияния сутки молчания оставили бы
    /// столько же меток, сколько сегментов, — то есть «нет данных» над каждой
    /// стрелкой прогресса вместо одной над всей пустотой.
    pub fn record_mam_gap(
        &self,
        jid: &str,
        from_ts: i64,
        to_ts: i64,
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Пустой и вывернутый диапазон — не дыра, а шум: сервер вправе ответить
        // пустотой на сегмент нулевой длины на границе «сейчас».
        if to_ts <= from_ts {
            return Ok(());
        }
        let mut ranges = self.stored_mam_gaps(jid)?;
        ranges.push((from_ts, to_ts));
        ranges.sort_unstable();
        let mut merged: Vec<(i64, i64)> = Vec::with_capacity(ranges.len());
        for (start, end) in ranges {
            match merged.last_mut() {
                Some(last) if start <= last.1 => last.1 = last.1.max(end),
                _ => merged.push((start, end)),
            }
        }
        let now = {
            use std::time::{SystemTime, UNIX_EPOCH};
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs() as i64
        };
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM mam_gaps WHERE jid = ?1", params![jid])?;
        {
            let mut probe = tx.prepare(
                "SELECT EXISTS(
                     SELECT 1 FROM messages
                      WHERE jid_remote = ?1 AND timestamp > ?2 AND timestamp < ?3)",
            )?;
            let mut stmt = tx.prepare(
                "INSERT INTO mam_gaps (jid, from_ts, to_ts, confirmed_at) VALUES (?1, ?2, ?3, ?4)",
            )?;
            for (start, end) in &merged {
                // Заодно и ревизия прежних меток: внутри интервала есть строка —
                // значит, «пусто» устарело, и врать про него второй запуск нечем.
                let has_rows: bool = probe.query_row(params![jid, start, end], |row| row.get(0))?;
                if has_rows {
                    continue;
                }
                stmt.execute(params![jid, start, end, now])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Подтверждённые пустоты одного разговора, хронологически.
    ///
    /// Пустота отдаётся только пока она пустота: интервал, внутрь которого
    /// легла хоть одна строка, из ответа исключается. Проверка при чтении, а не
    /// при вставке сообщений, потому что станций в разговор приходит на порядки
    /// больше, чем меток, и платить `DELETE` за каждое сообщение — платить
    /// за редкость, которая проверяется одним индексным поиском здесь.
    pub fn mam_gaps(&self, jid: &str) -> Result<Vec<(i64, i64)>, Box<dyn std::error::Error>> {
        let mut stmt = self.conn.prepare(
            "SELECT from_ts, to_ts FROM mam_gaps g
              WHERE g.jid = ?1
                AND NOT EXISTS (
                    SELECT 1 FROM messages m
                     WHERE m.jid_remote = g.jid
                       AND m.timestamp > g.from_ts AND m.timestamp < g.to_ts)
              ORDER BY g.from_ts",
        )?;
        let rows = stmt.query_map(params![jid], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.filter_map(Result::ok).collect())
    }

    /// Все подтверждённые пустоты всех разговоров — одним запросом, чтобы
    /// засеять реестр покрытия `MamEngine` на старте: сервер уже ответил на
    /// эти интервалы, и выпрашивать ответ повторно после перезапуска — ровно
    /// та нагрузка, ради которой метки и заводятся. Пустые интервалы
    /// отсеиваются тем же `NOT EXISTS`, что и в [`Self::mam_gaps`].
    pub fn all_mam_gaps(&self) -> Result<Vec<(String, i64, i64)>, Box<dyn std::error::Error>> {
        let mut stmt = self.conn.prepare(
            "SELECT jid, from_ts, to_ts FROM mam_gaps g
              WHERE NOT EXISTS (
                    SELECT 1 FROM messages m
                     WHERE m.jid_remote = g.jid
                       AND m.timestamp > g.from_ts AND m.timestamp < g.to_ts)
              ORDER BY g.jid, g.from_ts",
        )?;
        let rows = stmt.query_map(params![], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        Ok(rows.filter_map(Result::ok).collect())
    }

    /// Сырые строки таблицы разговора — без проверки на пустоту. Нужны
    /// слиянию в [`Self::record_mam_gap`]: геометрию интервалов надо видеть
    /// целиком, иначе просроченная метка разорвёт новое множество на куски.
    fn stored_mam_gaps(&self, jid: &str) -> Result<Vec<(i64, i64)>, Box<dyn std::error::Error>> {
        let mut stmt = self
            .conn
            .prepare("SELECT from_ts, to_ts FROM mam_gaps WHERE jid = ?1 ORDER BY from_ts")?;
        let rows = stmt.query_map(params![jid], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.filter_map(Result::ok).collect())
    }

    /// Забыть пустоты, пересекающиеся с `[from_ts, to_ts]`, — и вернуть их
    /// число.
    ///
    /// Повод один: `--force`, где человек явно просит переспросить. Остальные
    /// метки разговора остаются на месте: снятие «всего сразу» обнулило бы
    /// ответы сервера прошлых запусков и вернуло бы всю нагрузку целиком.
    pub fn drop_mam_gaps_in(
        &self,
        jid: &str,
        from_ts: i64,
        to_ts: i64,
    ) -> Result<usize, Box<dyn std::error::Error>> {
        let removed = self.conn.execute(
            "DELETE FROM mam_gaps WHERE jid = ?1 AND from_ts < ?2 AND to_ts > ?3",
            params![jid, to_ts, from_ts],
        )?;
        Ok(removed)
    }

    /// Удалить все сообщения для контакта (jid_remote).
    /// Вызывается при `/roster remove <jid>` для зачистки локальной истории.
    pub fn delete_thread(&self, jid_remote: &str) -> Result<(), Box<dyn std::error::Error>> {
        // FTS триггер `messages_ad` автоматически удаляет строки из fts.
        self.conn.execute(
            "DELETE FROM message_ids WHERE message_id IN (
                SELECT id FROM messages WHERE jid_remote = ?1
            )",
            params![jid_remote],
        )?;
        self.conn.execute(
            "DELETE FROM messages WHERE jid_remote = ?1",
            params![jid_remote],
        )?;
        tracing::info!("Deleted history for {jid_remote}");
        Ok(())
    }

    /// Получить сохранённый отпечаток TLS-сертификата для хоста (TOFU).
    pub fn get_tls_pin(&self, host: &str) -> Result<Option<String>, Box<dyn std::error::Error>> {
        let mut stmt = self
            .conn
            .prepare("SELECT fingerprint FROM tls_pins WHERE host = ?1")?;
        match stmt.query_row(params![host], |row| row.get(0)) {
            Ok(pin) => Ok(Some(pin)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Сохранить отпечаток TLS-сертификата для хоста (TOFU).
    /// Если отпечаток уже есть — обновляет.
    pub fn set_tls_pin(
        &self,
        host: &str,
        fingerprint: &str,
    ) -> Result<(), Box<dyn std::error::Error>> {
        use std::time::{SystemTime, UNIX_EPOCH};
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs() as i64;
        self.conn.execute(
            "INSERT INTO tls_pins (host, fingerprint, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(host) DO UPDATE SET fingerprint = ?2, updated_at = ?3",
            params![host, fingerprint, now],
        )?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// HistoryStore impl — делегирование существующим методам
// ---------------------------------------------------------------------------

impl HistoryStore for History {
    fn insert_with_ids(
        &self,
        jid_local: &str,
        jid_remote: &str,
        body: &str,
        direction: Direction,
        timestamp: i64,
        ids: &[MessageId<'_>],
    ) -> Result<Option<i64>, Box<dyn std::error::Error>> {
        self.insert_with_ids(jid_local, jid_remote, body, direction, timestamp, ids)
    }

    fn insert_with_ids_and_author(
        &self,
        jid_local: &str,
        jid_remote: &str,
        body: &str,
        direction: Direction,
        timestamp: i64,
        ids: &[MessageId<'_>],
        author: &Author,
    ) -> Result<Option<i64>, Box<dyn std::error::Error>> {
        self.insert_with_ids_and_author(
            jid_local,
            jid_remote,
            body,
            direction,
            timestamp,
            ids,
            author,
        )
    }

    fn last_timestamp(&self) -> Result<Option<i64>, Box<dyn std::error::Error>> {
        self.last_timestamp()
    }

    fn count(&self) -> Result<i64, Box<dyn std::error::Error>> {
        self.count()
    }

    fn recent_with_offset(
        &self,
        jid_remote: &str,
        limit: usize,
        offset: usize,
    ) -> Result<Vec<HistoryMessage>, Box<dyn std::error::Error>> {
        self.recent_with_offset(jid_remote, limit, offset)
    }

    fn recent_since(
        &self,
        jid_remote: &str,
        since: i64,
        limit: usize,
    ) -> Result<Vec<HistoryMessage>, Box<dyn std::error::Error>> {
        self.recent_since(jid_remote, since, limit)
    }

    fn knows_id(&self, sid: &str) -> Result<bool, Box<dyn std::error::Error>> {
        self.knows_id(sid)
    }

    fn search_with_context(
        &self,
        query: &str,
        limit: usize,
        context_lines: usize,
        filter: &SearchFilter,
    ) -> Result<Vec<SearchResultItem>, Box<dyn std::error::Error>> {
        self.search_with_context(query, limit, context_lines, filter)
    }

    fn delete_thread(&self, jid_remote: &str) -> Result<(), Box<dyn std::error::Error>> {
        self.delete_thread(jid_remote)
    }

    fn get_tls_pin(&self, host: &str) -> Result<Option<String>, Box<dyn std::error::Error>> {
        self.get_tls_pin(host)
    }

    fn set_tls_pin(&self, host: &str, fingerprint: &str) -> Result<(), Box<dyn std::error::Error>> {
        self.set_tls_pin(host, fingerprint)
    }

    fn save_app_state(&self, key: &str, value: &str) -> Result<(), Box<dyn std::error::Error>> {
        self.save_app_state(key, value)
    }

    fn load_app_state(&self, key: &str) -> Result<Option<String>, Box<dyn std::error::Error>> {
        self.load_app_state(key)
    }
}

// ---------------------------------------------------------------------------
// Миграция схемы
// ---------------------------------------------------------------------------

/// Зарегистрировать идентификатор станзы, привязав его к строке.
///
/// Одно число законно принадлежит сразу двум сортам: ejabberd выдаёт комнатное
/// клеймо XEP-0359 (`<stanza-id by=room>`) тем же номером, что и ключ записи
/// архива, — `mod_mam` пишет в обе метки один счётчик. А `message_ids.sid` —
/// PRIMARY KEY, то есть на строку с таким ключом приходится одна запись, и
/// занимает её тот, кто пришёл первым: живая комнатная реплика приходит раньше
/// архивной выкладки и регистрирует число как `stanza`. Обычным
/// `INSERT OR IGNORE` `result` при этом молча выбрасывался навсегда — а именно
/// `result` есть единственный след того, что станза лежала в архиве (живой
/// прогон `p4-muc-ejabberd-arch`, 2026-12-24: строка вечно стояла с
/// `ids=origin,stanza`, хотя ejabberd выдал её из `mod_mam_archive`). Поэтому
/// для `result` сорт ещё и апгрейдим: привязка (sid → строка) не меняется, а
/// дедупликация смотрит только на `sid` — `kind` информационный.
fn put_id(
    conn: &rusqlite::Connection,
    sid: &str,
    kind: IdKind,
    message_id: i64,
) -> Result<(), Box<dyn std::error::Error>> {
    conn.execute(
        "INSERT OR IGNORE INTO message_ids (sid, kind, message_id) VALUES (?1, ?2, ?3)",
        params![sid, kind.as_str(), message_id],
    )?;
    if kind == IdKind::Result {
        conn.execute(
            "UPDATE message_ids SET kind = 'result'
             WHERE sid = ?1 AND message_id = ?2 AND kind = 'stanza'",
            params![sid, message_id],
        )?;
    }
    Ok(())
}

/// Дописать к уже сохранённой строке идентификаторы той же станции.
///
/// Копия станции — не повод выбрасывать её id: `result` есть единственный след
/// того, что станза лежала в архиве, а `message_ids` к тому же кормит дедуп
/// следующих выкладок. Колонки `stanza_id`/`mam_id` держим в согласии с
/// таблицей id (см. `set_stanza_id`): заполняем пустую, прежний id не
/// перебиваем — `INSERT OR IGNORE` к чужому `sid` строку не перепривязывает.
fn attach_ids(
    tx: &rusqlite::Transaction<'_>,
    row_id: i64,
    ids: &[MessageId<'_>],
) -> Result<(), Box<dyn std::error::Error>> {
    for id in ids {
        put_id(tx, id.value, id.kind, row_id)?;
    }
    // Те же правила, что при вставке: в `stanza_id` — первый id не из архива,
    // в `mam_id` — id записи архива.
    if let Some(value) = ids.iter().find(|m| m.kind != IdKind::Result).map(|m| m.value) {
        tx.execute(
            "UPDATE messages SET stanza_id = ?1 WHERE id = ?2 AND stanza_id IS NULL",
            params![value, row_id],
        )?;
    }
    if let Some(value) = ids.iter().find(|m| m.kind == IdKind::Result).map(|m| m.value) {
        tx.execute(
            "UPDATE messages SET mam_id = ?1 WHERE id = ?2 AND mam_id IS NULL",
            params![value, row_id],
        )?;
    }
    Ok(())
}

/// Версия схемы в `PRAGMA user_version`. Ноль значится и за старыми базами
/// (с данными), и за свежесозданными (без данных): ни одна версия программы
/// отметку не выставляла. Различает их число строк.
const SCHEMA_VERSION: i64 = 4;

/// Разовая правка схемы поверх баз, написанных до дедупликации.
///
/// 1. Сворачивает уже накопившиеся полные дубликаты: те же собеседники, тот же
///    текст, то же направление и та же секунда — это одна станза, переписанная
///    повторной выкладкой архива (MAM запрашивается на каждое `Online`, так что
///    за месяц таких копий набирается столько же, сколько переподключений).
///    Различить два одинаковых текста в одну секунду в одну сторону нельзя, но
///    цена ошибки — одна строка, а цена молчания — кратная история.
/// 2. Переносит `stanza_id`/`mam_id` из колонок в `message_ids`, чтобы строки
///    прошлых версий тоже переставали дублироваться.
/// 3. Вычищает висячие `message_ids` — ссылки на несуществующие строки. Столбец
///    без внешнего ключа, а `insert_with_ids` по любому найденному `sid`
///    отвечает «уже есть»: с висячим id серверная станза навсегда молча
///    исчезала, не доходя до базы.
///
/// «Разовая» — не фигура речи, а `PRAGMA user_version`. Правка нужна базам,
/// которые писались ДО дедупликации, и только при первом открытии. Без порога
/// она гонялась на каждом запуске и по новым базам, где повторная выкладка
/// уже невозможна — `insert_with_ids` отсекает её на входе. Значит, единственный
/// достижимый исход такой гонки — удалить законный повтор одного текста в одну
/// секунду: строк без идентификаторов защищать нечем, а «ок», отправленное
/// дважды, нормальный диалог (`test_insert_without_ids_never_dedups`). Свежая
/// база получает отметку, ещё не увидев ни строки, старая — ровно однажды.
fn migrate_dedup(conn: &Connection) -> Result<(), Box<dyn std::error::Error>> {
    let version: i64 = conn.query_row("PRAGMA user_version", params![], |row| row.get(0))?;
    if version >= SCHEMA_VERSION {
        return Ok(());
    }
    let rows: i64 = conn.query_row("SELECT COUNT(*) FROM messages", params![], |row| row.get(0))?;
    if rows > 0 {
        let dupes: i64 = conn.query_row(
            "SELECT COUNT(*) FROM (
                SELECT 1 FROM messages
                GROUP BY jid_local, jid_remote, direction, body, timestamp
                HAVING COUNT(*) > 1)",
            params![],
            |row| row.get(0),
        )?;
        if dupes > 0 {
            let removed = conn.execute(
                "DELETE FROM messages
                 WHERE id NOT IN (
                     SELECT MIN(id) FROM messages
                     GROUP BY jid_local, jid_remote, direction, body, timestamp)",
                params![],
            )?;
            tracing::info!("history: свёрнуто {removed} дубликатов сообщений");
        }

        conn.execute(
            "INSERT OR IGNORE INTO message_ids (sid, kind, message_id)
             SELECT stanza_id, 'stanza', id FROM messages WHERE stanza_id IS NOT NULL",
            params![],
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO message_ids (sid, kind, message_id)
             SELECT mam_id, 'result', id FROM messages WHERE mam_id IS NOT NULL",
            params![],
        )?;
    }
    // `message_ids` без внешнего ключа (см. схему): удалённое сообщение оставляет
    // после себя висячий `sid`, а `store_message` по любому найденному `sid`
    // отвечает «уже есть» и молча выбрасывает станзу навсегда. Собираем такие
    // осколки — реплика, чей id совпал с удалённым, пропала бы без следа.
    let dangling = conn.execute(
        "DELETE FROM message_ids
         WHERE message_id NOT IN (SELECT id FROM messages)",
        params![],
    )?;
    if dangling > 0 {
        tracing::info!("history: убрано {dangling} висячих идентификаторов станз");
    }
    // `PRAGMA` не принимает параметров, а значение — константа программы, не
    // пользовательский ввод, так что интерполяция здесь безопасна.
    conn.execute_batch(&format!("PRAGMA user_version = {SCHEMA_VERSION};"))?;
    Ok(())
}

// ---------------------------------------------------------------------------
// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scrub::MAX_INBOUND_FIELD;
    use crate::test_harness::*;
    use std::time::{SystemTime, UNIX_EPOCH};
    use tempfile::TempDir;

    /// Создать History в temp dir.
    fn open_test_db(prefix: &str) -> (History, TempDir) {
        let dir = TempDir::with_prefix(format!("xmpp-tui-history-{prefix}-")).unwrap();
        let path = dir.path().to_path_buf();
        let history = History::open_at(&path).expect("open test history");
        (history, dir)
    }

    /// SQLite до 3.54.0 отдаёт неинициализированную память кэша страниц, если
    /// рядом с базой лежит `-wal` с другим размером страницы (CVE-2026-119375,
    /// RUSTSEC-2026-0459). Наш клиент ходит в WAL всегда, а файл базы с
    /// соседями может оказаться написанным не нами, поэтому `bundled` обязан
    /// тянуть исправленную версию — тест не даёт графу зависимостей тихо
    /// откатиться на 3.49.1.
    #[test]
    fn test_встроенный_sqlite_не_старше_исправленной_версии() {
        // 3.54.0 = 3*1000000 + 54*1000 + 0
        let number = rusqlite::version_number();
        assert!(
            number >= 3_054_000,
            "встроенный SQLite {} старее 3.54.0: CVE-2026-119375 (утечка \
             неинициализированной памяти через -wal чужого размера страницы)",
            rusqlite::version()
        );
    }

    /// В базе истории лежат тела всех сообщений и таблица `tls_pins`, а
    /// SQLite заводит файл под umask — при обычной 022 это 0644, то есть
    /// переписка всего дома. Права обязан ставить сам клиент.
    #[cfg(unix)]
    #[test]
    fn test_open_at_creates_the_database_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::with_prefix("xmpp-tui-perms-new-").unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        let target = dir.path().join("_acct");

        let _history = History::open_at(&target).expect("open test history");

        let mode = std::fs::metadata(target.join("history.db"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "база создана под umask — читаема всеми");
    }

    /// База, заведённая прежней версией клиента под umask 022, сузится при
    /// открытии: иначе 0644 переживает обновления клиента бесконечно.
    #[cfg(unix)]
    #[test]
    fn test_open_at_tightens_a_loose_database() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::with_prefix("xmpp-tui-perms-old-").unwrap();
        let target = dir.path().join("_acct");
        let db = target.join("history.db");
        drop(History::open_at(&target).expect("первое открытие"));
        std::fs::set_permissions(&db, std::fs::Permissions::from_mode(0o644)).unwrap();

        let _history = History::open_at(&target).expect("повторное открытие");

        let mode = std::fs::metadata(&db).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "права базы не починены при открытии");
    }

    /// `-wal` и `-shm` — те же данные в другом виде: WAL хранит незаписанные
    /// страницы, пустой файл спутника законен, и оба создаются под umask.
    #[cfg(unix)]
    #[test]
    fn test_open_at_tightens_the_wal_sidecars() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::with_prefix("xmpp-tui-perms-wal-").unwrap();
        let target = dir.path().join("_acct");
        drop(History::open_at(&target).expect("первое открытие"));
        let wal = target.join("history.db-wal");
        std::fs::write(&wal, []).unwrap();
        std::fs::set_permissions(&wal, std::fs::Permissions::from_mode(0o644)).unwrap();

        let _history = History::open_at(&target).expect("повторное открытие");

        let mode = std::fs::metadata(&wal).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "WAL-спутник остался доступен всем");
    }

    /// Каталог аккаунта: по именам подкаталогов виден список собеседников,
    /// а 0755 открывает ещё и путь к файлам внутри.
    #[cfg(unix)]
    #[test]
    fn test_open_at_tightens_a_world_readable_account_directory() {
        use std::os::unix::fs::PermissionsExt;
        let dir = TempDir::with_prefix("xmpp-tui-perms-dir-").unwrap();
        let target = dir.path().join("_acct");
        std::fs::create_dir(&target).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).unwrap();

        let _history = History::open_at(&target).expect("open test history");

        let mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700, "каталог аккаунта остался обзорным");
    }

    /// Комнатная реплика подписана ником, личная — адресом. Ключ разговора
    /// (`jid_remote`) для комнаты — адрес комнаты, и ник в нём не сохраняется
    /// вообще: без отдельной колонки лента архива подписывает реплику Алисы
    /// адресом комнаты, а живая в это же время подписана `Alice`.
    #[test]
    fn test_история_хранит_ник_и_полный_адрес_автора() {
        let (history, _dir) = open_test_db("author");
        history
            .insert_with_ids_and_author(
                "me@test",
                "bots@conference.localhost",
                "раз",
                Direction::Incoming,
                1_000,
                &[],
                &Author::new("bots@conference.localhost/Alice", Some("Alice")),
            )
            .unwrap();
        // Личная переписка: ресурс — часть адреса, но не ник (ник в личной
        // переписке знает ростер, а до SQLite он не доходит).
        history
            .insert_with_ids_and_author(
                "me@test",
                "peer@test",
                "два",
                Direction::Incoming,
                1_001,
                &[],
                &Author::new("peer@test/mobile", None),
            )
            .unwrap();

        let room = history.recent("bots@conference.localhost", 10).unwrap();
        assert_eq!(
            room[0].sender_nick.as_deref(),
            Some("Alice"),
            "ник — то, чем подписана живая реплика; без него архив комнаты \
             подписывается адресом комнаты и не совпадает с живой строкой при дедупе"
        );
        assert_eq!(
            room[0].sender_jid.as_deref(),
            Some("bots@conference.localhost/Alice"),
            "полный адрес автора нужен и после смены ника: `Alice` сегодня — это \
             вчерашняя `Alice_2`, различить их нечем без адреса"
        );

        let personal = history.recent("peer@test", 10).unwrap();
        assert_eq!(personal[0].sender_jid.as_deref(), Some("peer@test/mobile"));
        assert_eq!(
            personal[0].sender_nick, None,
            "выдумывать ник из ресурса нельзя: `mobile` — устройство, а не имя"
        );
    }

    /// Гигантские `<from/>` и ник участника диктует отправитель, а колонки
    /// читает лента при загрузке истории — минуя кап на приёме (F7).
    #[test]
    fn test_гигантский_автор_ложится_в_базу_капанным() {
        let (history, _dir) = open_test_db("author_cap");
        history
            .insert_with_ids_and_author(
                "me@test",
                "room@conference.localhost",
                "раз",
                Direction::Incoming,
                1_000,
                &[],
                &Author {
                    jid: Some(format!("{}@localhost", "j".repeat(MAX_INBOUND_FIELD * 2))),
                    nick: Some("N".repeat(MAX_INBOUND_FIELD * 3)),
                },
            )
            .unwrap();
        let rows = history.recent("room@conference.localhost", 10).unwrap();
        let nick = rows[0].sender_nick.clone().unwrap_or_default();
        let jid = rows[0].sender_jid.clone().unwrap_or_default();
        assert!(
            nick.len() <= MAX_INBOUND_FIELD && jid.len() <= MAX_INBOUND_FIELD,
            "в колонки легли ник в {} и адрес в {} байт",
            nick.len(),
            jid.len()
        );
    }

    #[test]
    fn test_insert_and_recent() {
        let (history, _dir) = open_test_db("insert_recent");

        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        history
            .insert("me@test", "friend@test", "hello!", Direction::Incoming, now)
            .unwrap();
        history
            .insert(
                "me@test",
                "friend@test",
                "how are you?",
                Direction::Outgoing,
                now + 1,
            )
            .unwrap();
        history
            .insert(
                "me@test",
                "other@test",
                "different conversation",
                Direction::Incoming,
                now + 2,
            )
            .unwrap();

        // recent для friend
        let msgs = history.recent("friend@test", 10).unwrap();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].body, "how are you?");
        assert_eq!(msgs[1].body, "hello!");

        // recent для other
        let msgs = history.recent("other@test", 10).unwrap();
        assert_eq!(msgs.len(), 1);
    }

    #[test]
    fn test_insert_direction() {
        let (history, _dir) = open_test_db("direction");

        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        history
            .insert("me@t", "them@t", "incoming", Direction::Incoming, now)
            .unwrap();
        history
            .insert("me@t", "them@t", "outgoing", Direction::Outgoing, now + 1)
            .unwrap();

        let msgs = history.recent("them@t", 10).unwrap();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].direction, Direction::Outgoing);
        assert_eq!(msgs[1].direction, Direction::Incoming);
    }

    #[test]
    fn test_search_fts() {
        let (history, _dir) = open_test_db("search_fts");

        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        history
            .insert(
                "me@t",
                "alice@t",
                "Hello, how are you?",
                Direction::Incoming,
                now,
            )
            .unwrap();
        history
            .insert(
                "me@t",
                "bob@t",
                "I'm fine, thanks!",
                Direction::Outgoing,
                now + 1,
            )
            .unwrap();
        history
            .insert(
                "me@t",
                "alice@t",
                "Meeting at 3pm tomorrow",
                Direction::Incoming,
                now + 2,
            )
            .unwrap();

        // FTS5 search
        let results = history.search("hello", 10).unwrap();
        assert!(!results.is_empty(), "should find 'hello'");
        assert!(results.iter().any(|m| m.body.contains("Hello")));

        let results = history.search("meeting", 10).unwrap();
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].body, "Meeting at 3pm tomorrow");
    }

    #[test]
    fn test_search_no_results() {
        let (history, _dir) = open_test_db("search_none");
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        history
            .insert("me@t", "x@t", "nothing relevant", Direction::Incoming, now)
            .unwrap();

        let results = history.search("zzzzz_nonexistent", 10).unwrap();
        assert!(results.is_empty());
    }

    /// `/search` получает текст от пользователя, а `MATCH` — это отдельный
    /// синтаксис: `"`, `NOT`, висячее `AND`, дефис. Раньше туда подставляли
    /// сырую строку, и половина живых запросов (`NOT`, `a AND`, `"привет"`,
    /// URL с кавычками) превращалась в ошибку SQLite: в чате появлялось
    /// `⚠ Search error`, вместо результатов или честного «ничего не найдено».
    #[test]
    fn test_search_survives_fts5_syntax_characters() {
        let (history, _dir) = open_test_db("search_syntax");
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        history
            .insert(
                "me@t",
                "x@t",
                "смотри https://example.org/a?b=1&c=2",
                Direction::Incoming,
                now,
            )
            .unwrap();
        history
            .insert(
                "me@t",
                "x@t",
                "сказал \"привет\" и ушёл",
                Direction::Incoming,
                now + 1,
            )
            .unwrap();

        for query in [
            "https://example.org/a?b=1&c=2",
            "\"привет\"",
            "NOT",
            "привет AND",
            "example OR",
            "-привет",
        ] {
            let found = history
                .search(query, 10)
                .unwrap_or_else(|e| panic!("запрос {query:?} обязан работать, а вернул: {e}"));
            assert!(
                found.len() <= 2,
                "запрос {query:?} не должен возвращать всю базу"
            );
        }

        // И при этом поиск остаётся по содержимому, а не «всё подряд».
        let found = history
            .search("example org", 10)
            .expect("AND по двум словам");
        assert_eq!(found.len(), 1, "оба слова только в первой строке");
        assert!(found[0].body.contains("https://example.org"));
        let found = history.search("привет ушёл", 10).expect("AND по кириллице");
        assert_eq!(found.len(), 1, "оба слова только во второй строке");
    }

    /// Пустой запрос — не «выбрать всю базу».
    #[test]
    fn test_search_empty_query_returns_nothing() {
        let (history, _dir) = open_test_db("search_empty");
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        history
            .insert("me@t", "x@t", "что-то", Direction::Incoming, now)
            .unwrap();
        assert!(history.search("", 10).unwrap().is_empty());
        assert!(history.search("   ", 10).unwrap().is_empty());
    }

    #[test]
    fn test_recent_limit() {
        let (history, _dir) = open_test_db("recent_limit");
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;

        for i in 0..10 {
            history
                .insert(
                    "me@t",
                    "friend@t",
                    &format!("msg {i}"),
                    Direction::Incoming,
                    now + i,
                )
                .unwrap();
        }

        let msgs = history.recent("friend@t", 3).unwrap();
        assert_eq!(msgs.len(), 3);
        // Most recent first
        assert!(msgs[0].body.contains("msg 9"));
    }

    #[test]
    fn test_stanza_id() {
        let (history, _dir) = open_test_db("stanza_id");
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;

        history
            .insert("me@t", "them@t", "test", Direction::Incoming, now)
            .unwrap();

        // get last inserted id
        let msgs = history.recent("them@t", 1).unwrap();
        let id = msgs[0].id;

        history.set_stanza_id(id, "stanza-123").unwrap();
        let msg = history.get_by_id(id).unwrap().unwrap();
        assert_eq!(msg.stanza_id.as_deref(), Some("stanza-123"));
    }

    #[test]
    fn test_empty_db() {
        let (history, _dir) = open_test_db("empty");
        let msgs = history.recent("nobody@t", 10).unwrap();
        assert!(msgs.is_empty());

        let results = history.search("anything", 10).unwrap();
        assert!(results.is_empty());
    }

    // -----------------------------------------------------------------------
    // Дедупликация по идентификаторам станз
    // -----------------------------------------------------------------------

    /// Живая доставка и MAM-выкладка одной и той же станции дают одну строку.
    #[test]
    fn test_replay_is_idempotent() {
        let (history, _dir) = open_test_db("replay");
        let now = 1_700_000_000;

        let live = [MessageId::new("S-1", IdKind::Stanza)];
        assert_eq!(
            history
                .insert_with_ids("me@t", "them@t", "hello", Direction::Incoming, now, &live)
                .unwrap(),
            Some(1),
            "первая доставка обязана записать строку"
        );

        // Архив присылает ту же станзу с тем же <stanza-id> плюс свой result-id.
        let archived = [
            MessageId::new("S-1", IdKind::Stanza),
            MessageId::new("R-9", IdKind::Result),
        ];
        assert_eq!(
            history
                .insert_with_ids(
                    "me@t",
                    "them@t",
                    "hello",
                    Direction::Incoming,
                    now,
                    &archived
                )
                .unwrap(),
            None,
            "переподключение не должно плодить строки"
        );
        assert_eq!(history.count().unwrap(), 1);
    }

    /// Порядок прихода не важен: архив мог опередить живую доставку.
    #[test]
    fn test_dedup_works_in_either_order() {
        let (history, _dir) = open_test_db("dedup_order");
        let now = 1_700_000_000;

        let archived = [
            MessageId::new("S-2", IdKind::Stanza),
            MessageId::new("R-8", IdKind::Result),
        ];
        let first = history
            .insert_with_ids("me@t", "them@t", "hi", Direction::Incoming, now, &archived)
            .unwrap();
        assert!(first.is_some());

        let row = history.get_by_id(first.unwrap()).unwrap().unwrap();
        assert_eq!(row.stanza_id.as_deref(), Some("S-2"));
        assert_eq!(
            row.mam_id.as_deref(),
            Some("R-8"),
            "result-id едет в свою колонку"
        );

        let live = [MessageId::new("S-2", IdKind::Stanza)];
        assert!(history
            .insert_with_ids("me@t", "them@t", "hi", Direction::Incoming, now, &live)
            .unwrap()
            .is_none());
        assert_eq!(history.count().unwrap(), 1);
    }

    /// ejabberd выдаёт комнатное клеймо XEP-0359 (`<stanza-id by=room>`) тем же
    /// числом, что и ключ записи архива: одна строка `sid` законно принадлежит
    /// двум сортам, а `sid` — PRIMARY KEY. Живая реплика комнаты занимает ключ
    /// сортом `stanza` раньше выкладки — `result` при этом обязан выжить
    /// (апгрейдом сорта), иначе строка навсегда останется без единственного
    /// следа архива (живой прогон `p4-muc-ejabberd-arch`, 2026-12-24).
    #[test]
    fn test_комнатное_клеймо_равное_ключу_архива_не_съедает_result() {
        let (history, _dir) = open_test_db("stamp_eq_key");
        let now = 1_700_000_000;

        // Отправляем свою фразу: на исходе известен только наш `@id`.
        let sent = [MessageId::new("xtui-7", IdKind::Origin)];
        let row_id = history
            .insert_with_ids(
                "me@t",
                "room@conference.t",
                "выкладка",
                Direction::Outgoing,
                now,
                &sent,
            )
            .unwrap()
            .expect("исходящая строка пишется");

        // Комнатная реплика (XEP-0045 §7.4): тот же `@id` плюс клеймо комнаты,
        // численно равное будущему ключу архива.
        let echo = [
            MessageId::new("xtui-7", IdKind::Origin),
            MessageId::new("1798", IdKind::Stanza),
        ];
        assert!(history
            .insert_with_ids(
                "me@t",
                "room@conference.t",
                "выкладка",
                Direction::Incoming,
                now,
                &echo,
            )
            .unwrap()
            .is_none());

        // `/mam fillgaps`: та же станция под обёрткой `<result>`, `@id`
        // обёртки — то же число 1798.
        let archived = [
            MessageId::new("1798", IdKind::Result),
            MessageId::new("xtui-7", IdKind::Origin),
        ];
        assert!(history
            .insert_with_ids(
                "me@t",
                "room@conference.t",
                "выкладка",
                Direction::Incoming,
                now + 12,
                &archived,
            )
            .unwrap()
            .is_none());
        assert_eq!(history.count().unwrap(), 1, "одна станция — одна строка");

        let kind: String = history
            .conn
            .query_row(
                "SELECT kind FROM message_ids WHERE sid = '1798'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            kind, "result",
            "выкладка обязана оставить сорт result, даже если ключ уже \
             занят комнатным клеймом той же строки"
        );
        let row = history.get_by_id(row_id).unwrap().unwrap();
        assert_eq!(
            row.mam_id.as_deref(),
            Some("1798"),
            "колонка mam_id живёт в согласии с message_ids"
        );
    }

    /// Исходящее сообщение опознаётся в архиве по `@id`, который мы поставили
    /// сами: серверного stanza-id у строки в момент отправки ещё нет.
    #[test]
    fn test_origin_id_matches_archived_copy() {
        let (history, _dir) = open_test_db("origin");
        let now = 1_700_000_000;

        let sent = [MessageId::new("xtui-42", IdKind::Origin)];
        assert!(history
            .insert_with_ids(
                "me@t",
                "them@t",
                "written here",
                Direction::Outgoing,
                now,
                &sent
            )
            .unwrap()
            .is_some());

        let archived = [
            MessageId::new("xtui-42", IdKind::Origin),
            MessageId::new("R-1", IdKind::Result),
        ];
        assert!(
            history
                .insert_with_ids(
                    "me@t",
                    "them@t",
                    "written here",
                    Direction::Outgoing,
                    now,
                    &archived
                )
                .unwrap()
                .is_none(),
            "архивная копия собственного сообщения не должна удваивать его"
        );
        assert_eq!(history.count().unwrap(), 1);
    }

    /// Комната обязана вернуть сообщение самому автору (XEP-0045 §7.4), а
    /// архив комнаты помнит его автором комнату же. Обе дороги пишут станцию
    /// ВХОДЯЩЕЙ, тогда как при отправке она легла ИСХОДЯЩЕЙ. Прежний предикат
    /// повтора сверял и `direction`, считая расхождение признаком другой
    /// станции, — и своя реплика в конференции ложилась второй строкой:
    /// «⟨me⟩ текст» рядом с «⟨bots@conference…⟩ текст».
    #[test]
    fn комнатная_реплика_своего_сообщения_не_плодит_вторую_строку() {
        let (history, _dir) = open_test_db("muc-echo");
        let now = 1_700_000_000;

        let sent = [MessageId::new("xtui-7", IdKind::Origin)];
        let row = history
            .insert_with_ids(
                "me@t",
                "bots@conference.t",
                "привет всем",
                Direction::Outgoing,
                now,
                &sent,
            )
            .unwrap()
            .expect("исходящее сообщение обязано быть записано");

        // Та же станция, возвращённая комнатой: автор — комната, id наш.
        let echoed = [
            MessageId::new("xtui-7", IdKind::Origin),
            MessageId::new("R-31", IdKind::Result),
        ];
        assert!(
            history
                .insert_with_ids(
                    "me@t",
                    "bots@conference.t",
                    "привет всем",
                    Direction::Incoming,
                    now + 1,
                    &echoed,
                )
                .unwrap()
                .is_none(),
            "реплика той же станции не обязана удваиваться из-за направления"
        );
        assert_eq!(
            history.count().unwrap(),
            1,
            "на одно сообщение в комнате обязана остаться одна строка"
        );
        let kept = history
            .get_by_id(row)
            .unwrap()
            .expect("первая строка обязана остаться");
        assert_eq!(
            kept.direction,
            Direction::Outgoing,
            "у моей станции направление обязано остаться исходящим"
        );
        assert!(
            history.knows_id("R-31").unwrap(),
            "id архивной записи обязан привязаться к уже лежащей строке"
        );
    }

    /// Страховка от обратного: направление перестало быть признаком станции,
    /// но признаки «разный `sid`» и «разный разговор» никуда не делись. Тот же
    /// текст, посланный другой станцией в другую сторону, обязан остаться
    /// двумя строками — иначе «ок» собеседника стер бы мой «ок».
    #[test]
    fn тот_же_текст_другой_станции_не_сливается_с_моим() {
        let (history, _dir) = open_test_db("no-overcollapse");
        history
            .insert_with_ids(
                "me@t",
                "bots@conference.t",
                "ок",
                Direction::Outgoing,
                1_000,
                &[MessageId::new("xtui-1", IdKind::Origin)],
            )
            .unwrap();
        assert!(
            history
                .insert_with_ids(
                    "me@t",
                    "bots@conference.t",
                    "ок",
                    Direction::Incoming,
                    1_060,
                    &[MessageId::new("S-77", IdKind::Stanza)],
                )
                .unwrap()
                .is_some(),
            "чужое «ок» — отдельная станция, каким бы ни было направление"
        );
        assert_eq!(history.count().unwrap(), 2, "обе реплики на месте");
    }

    /// Разные идентификаторы — разные сообщения, даже если текст совпадает.
    #[test]
    fn test_different_ids_are_different_messages() {
        let (history, _dir) = open_test_db("different_ids");
        let now = 1_700_000_000;

        for sid in ["A", "B"] {
            let ids = [MessageId::new(sid, IdKind::Stanza)];
            assert!(history
                .insert_with_ids("me@t", "them@t", "ok", Direction::Incoming, now, &ids)
                .unwrap()
                .is_some());
        }
        // Два «ок» подряд — законное сообщение, а не дубликат.
        assert_eq!(history.count().unwrap(), 2);
    }

    /// Без идентификаторов дедуплицировать нечем — поведение как раньше.
    #[test]
    fn test_insert_without_ids_never_dedups() {
        let (history, _dir) = open_test_db("no_ids");
        let now = 1_700_000_000;

        history
            .insert("me@t", "them@t", "ping", Direction::Incoming, now)
            .unwrap();
        history
            .insert("me@t", "them@t", "ping", Direction::Incoming, now)
            .unwrap();
        assert_eq!(history.count().unwrap(), 2);
    }

    /// Ключ переживает перезапуск: иначе каждое открытие программы = новый дубль.
    #[test]
    fn test_ids_survive_reopen() {
        let (history, dir) = open_test_db("reopen");
        let ids = [MessageId::new("S-7", IdKind::Stanza)];
        history
            .insert_with_ids(
                "me@t",
                "them@t",
                "before restart",
                Direction::Incoming,
                1,
                &ids,
            )
            .unwrap();
        drop(history);

        let reopened = History::open_at(dir.path()).expect("reopen history");
        assert!(reopened.knows_id("S-7").unwrap());
        assert!(reopened
            .insert_with_ids(
                "me@t",
                "them@t",
                "before restart",
                Direction::Incoming,
                1,
                &ids
            )
            .unwrap()
            .is_none());
        assert_eq!(reopened.count().unwrap(), 1);
    }

    /// База, записанная нынешним кодом, размечена `PRAGMA user_version` и
    /// правку не проходит. Чтобы проверить саму правку, базу приходится
    /// откатать к виду версии до дедупликации: пустой перечень идентификаторов
    /// и неотмеченная версия.
    fn rewind_to_legacy(dir: &Path) {
        let conn = Connection::open(dir.join("history.db")).expect("legacy conn");
        conn.execute_batch("DELETE FROM message_ids; PRAGMA user_version = 0;")
            .expect("rewind to legacy");
    }

    /// Клиент выдавал исходящим `msg-0, msg-1, …` счётчиком, который
    /// обнуляется при каждом запуске. После перезапуска те же номера
    /// доставались новым сообщениям, а занятый `sid` означал «такая станция
    /// уже есть» — и свежее сообщение молча не записывалось.
    #[test]
    fn test_reused_origin_id_does_not_swallow_another_message() {
        let (history, _dir) = open_test_db("reused_id");
        history
            .insert_with_ids(
                "me@test",
                "bob@test",
                "вчера",
                Direction::Outgoing,
                1_000,
                &[MessageId::new("msg-0", IdKind::Origin)],
            )
            .unwrap();
        // Перезапуск: счётчик снова с нуля, `msg-0` выдан другой станции.
        let today = history
            .insert_with_ids(
                "me@test",
                "bob@test",
                "свежее",
                Direction::Outgoing,
                2_000,
                &[MessageId::new("msg-0", IdKind::Origin)],
            )
            .unwrap();
        assert!(
            today.is_some(),
            "станция с другим содержимым — не повтор: по чужому id её нельзя выбрасывать"
        );
        assert_eq!(history.count().unwrap(), 2, "обе записи на месте");
    }

    /// Совпало и содержимое — это копия той же станции: строку не плодим, но
    /// серверные id дописываем, иначе база так и не узнает про выкладку и MAM
    /// будет приносить то же сообщение на каждом запуске.
    #[test]
    fn test_archive_copy_of_our_own_message_attaches_the_server_ids() {
        let (history, _dir) = open_test_db("attach_ids");
        history
            .insert_with_ids(
                "me@test",
                "bob@test",
                "привет",
                Direction::Outgoing,
                1_000,
                &[MessageId::new("msg-0", IdKind::Origin)],
            )
            .unwrap();
        let copy = history
            .insert_with_ids(
                "me@test",
                "bob@test",
                "привет",
                Direction::Outgoing,
                1_002,
                &[
                    MessageId::new("uid-9", IdKind::Result),
                    MessageId::new("msg-0", IdKind::Origin),
                ],
            )
            .unwrap();
        assert!(copy.is_none(), "повтор той же станции не плодит строку");
        assert_eq!(history.count().unwrap(), 1);
        assert!(
            history.knows_id("uid-9").unwrap(),
            "id архива обязан привязаться к строке, а не быть выброшенным вместе со станцией"
        );
    }

    /// Комната вернула мою же станцию, и опознаём мы её по `stanza`-id, а не по
    /// `origin`. Ветка «совпало серверное клеймо» обязана дописать и `result`:
    /// раньше она уходила прямо на откат транзакции, и ключ архивной записи
    /// терялся — в `p4-muc-ejabberd-arch` (2026-12-24, ejabberd 26.09) строка
    /// вечно стояла с `ids=origin,stanza`, хотя mod_mam_archive выдал её с
    /// ключом.
    #[test]
    fn test_room_echo_matched_by_stanza_id_still_gets_the_result_id() {
        let (history, _dir) = open_test_db("attach_ids_stanza");
        history
            .insert_with_ids(
                "me@test",
                "room@conference.test",
                "выкладка из архива комнаты",
                Direction::Outgoing,
                1_000,
                &[
                    MessageId::new("xtui-1-6", IdKind::Origin),
                    MessageId::new("room-uid-1", IdKind::Stanza),
                ],
            )
            .unwrap();
        let copy = history
            .insert_with_ids(
                // Направление другое, и это нормально: комната обязана вернуть
                // автору его же станцию (XEP-0045 §7.4).
                "me@test",
                "room@conference.test",
                "выкладка из архива комнаты",
                Direction::Incoming,
                1_000,
                &[
                    MessageId::new("mam-42", IdKind::Result),
                    MessageId::new("room-uid-1", IdKind::Stanza),
                ],
            )
            .unwrap();
        assert!(copy.is_none(), "комнатная копия — та же станция");
        assert_eq!(history.count().unwrap(), 1, "строка не удвоена");
        assert!(
            history.knows_id("mam-42").unwrap(),
            "`result` обязан привязаться к строке и на копии, опознанной по `stanza`-id"
        );
    }

    /// Базу, написанную до дедупликации, миграция сворачивает сама.
    #[test]
    fn test_migration_collapses_exact_duplicates() {
        let (history, dir) = open_test_db("migration_dupes");
        // Три одинаковых вставки без id — ровно то, что оставляла повторная
        // выкладка архива в старых версиях.
        for _ in 0..3 {
            history
                .insert("me@t", "them@t", "old replay", Direction::Incoming, 777)
                .unwrap();
        }
        assert_eq!(history.count().unwrap(), 3);
        drop(history);
        rewind_to_legacy(dir.path());

        let migrated = History::open_at(dir.path()).expect("reopen migrated");
        assert_eq!(migrated.count().unwrap(), 1, "дубликаты должны схлопнуться");
    }

    /// Миграция не трогает разные сообщения, похожие до буквы.
    #[test]
    fn test_migration_keeps_distinct_messages() {
        let (history, dir) = open_test_db("migration_keeps");
        history
            .insert("me@t", "them@t", "ok", Direction::Incoming, 100)
            .unwrap();
        history
            .insert("me@t", "them@t", "ok", Direction::Incoming, 101)
            .unwrap();
        history
            .insert("me@t", "other@t", "ok", Direction::Incoming, 100)
            .unwrap();
        drop(history);
        rewind_to_legacy(dir.path());

        let migrated = History::open_at(dir.path()).expect("reopen migrated");
        assert_eq!(migrated.count().unwrap(), 3);
    }

    #[test]
    fn test_last_timestamp() {
        let (history, _dir) = open_test_db("last_ts");
        assert_eq!(
            history.last_timestamp().unwrap(),
            None,
            "на пустой базе — None"
        );

        history
            .insert("me@t", "them@t", "old", Direction::Incoming, 100)
            .unwrap();
        history
            .insert("me@t", "them@t", "new", Direction::Incoming, 300)
            .unwrap();
        assert_eq!(history.last_timestamp().unwrap(), Some(300));
    }

    // -----------------------------------------------------------------------
    // Stream Management state (хранилище; вызывающих нет — см. SmState)
    // -----------------------------------------------------------------------

    #[test]
    fn test_sm_state_roundtrip_and_upsert() {
        let (history, _dir) = open_test_db("sm_state");
        let state = SmState {
            account: "me@example.org".into(),
            previd: "prev-1".into(),
            h: 41,
            acked_to: 40,
            resumed: false,
            updated_at: 1_700_000_000,
        };

        assert!(history.load_sm_state("me@example.org").unwrap().is_none());
        history.save_sm_state(&state).unwrap();

        let loaded = history.load_sm_state("me@example.org").unwrap().unwrap();
        assert_eq!(loaded.previd, "prev-1");
        assert_eq!(loaded.h, 41);
        assert!(!loaded.resumed);

        // Upsert по account, а не вторая строка на тот же аккаунт.
        history
            .save_sm_state(&SmState {
                previd: "prev-2".into(),
                h: 42,
                resumed: true,
                ..state
            })
            .unwrap();
        let again = history.load_sm_state("me@example.org").unwrap().unwrap();
        assert_eq!(again.previd, "prev-2");
        assert_eq!(again.h, 42);
        assert!(again.resumed);
    }

    #[test]
    fn test_sm_state_scoped_per_account() {
        let (history, _dir) = open_test_db("sm_state_scope");
        history
            .save_sm_state(&SmState {
                account: "one@example.org".into(),
                previd: "p1".into(),
                h: 1,
                acked_to: 0,
                resumed: false,
                updated_at: 1,
            })
            .unwrap();

        assert!(history.load_sm_state("two@example.org").unwrap().is_none());
    }

    #[test]
    fn test_delete_sm_state() {
        let (history, _dir) = open_test_db("sm_state_delete");
        history
            .save_sm_state(&SmState {
                account: "me@example.org".into(),
                previd: "p".into(),
                h: 3,
                acked_to: 3,
                resumed: false,
                updated_at: 1,
            })
            .unwrap();

        history.delete_sm_state("me@example.org").unwrap();
        assert!(history.load_sm_state("me@example.org").unwrap().is_none());
        // Повторный удаление — не ошибка: чистое отключение может случиться дважды.
        history.delete_sm_state("me@example.org").unwrap();
    }

    /// Пустой `XDG_CONFIG_HOME` = отсутствующий (XDG Base Directory). Иначе
    /// путь истории делал `create_dir_all("xmpp-tui")`: база молча заводилась
    /// в директории запуска, а прежняя история «исчезала».
    #[test]
    fn test_history_root_ignores_an_empty_xdg_config_home() {
        let _env = crate::EnvGuard::lock();
        let saved_xdg = std::env::var("XDG_CONFIG_HOME").ok();
        let saved_home = std::env::var("HOME").ok();
        std::env::set_var("XDG_CONFIG_HOME", "");
        std::env::set_var("HOME", "/home/tester");

        assert_eq!(
            crate::paths::shared_config_root().unwrap(),
            std::path::PathBuf::from("/home/tester/.config/xmpp-tui"),
            "пустой XDG_CONFIG_HOME не обязан делать путь относительным"
        );

        if let Some(v) = saved_xdg {
            std::env::set_var("XDG_CONFIG_HOME", v);
        } else {
            std::env::remove_var("XDG_CONFIG_HOME");
        }
        if let Some(v) = saved_home {
            std::env::set_var("HOME", v);
        } else {
            std::env::remove_var("HOME");
        }
    }

    /// Повтор одного текста в одну секунду — законное сообщение: у строк без
    /// идентификаторов ключа дедупликации нет, и «ок», отправленное дважды,
    /// живёт двумя строками (см. `test_insert_without_ids_never_dedups`).
    /// Схлопка без порога версии схемы съедала такой повтор при следующем
    /// запуске — то есть молча удаляла историю из базы, написанной уже после
    /// дедупликации, где настоящая повторная выкладка невозможна по построению.
    #[test]
    fn test_identical_repeats_survive_a_restart() {
        let (history, dir) = open_test_db("repeat_survives");
        history
            .insert("me@t", "them@t", "ок", Direction::Incoming, 777)
            .unwrap();
        history
            .insert("me@t", "them@t", "ок", Direction::Incoming, 777)
            .unwrap();
        assert_eq!(history.count().unwrap(), 2);
        drop(history);

        let reopened = History::open_at(dir.path()).expect("reopen");
        assert_eq!(
            reopened.count().unwrap(),
            2,
            "законный повтор не обязан исчезать с перезапуском"
        );
    }

    /// Миграция обязана быть **разовой**: старая база схлопывается при первом
    /// открытии, а всё, что написано после, остаётся как есть.
    #[test]
    fn test_legacy_migration_runs_once_and_never_again() {
        let (history, dir) = open_test_db("migration_once");
        for _ in 0..3 {
            history
                .insert("me@t", "them@t", "old replay", Direction::Incoming, 777)
                .unwrap();
        }
        drop(history);
        rewind_to_legacy(dir.path());

        let migrated = History::open_at(dir.path()).expect("reopen migrated");
        assert_eq!(
            migrated.count().unwrap(),
            1,
            "старая база обязана схлопнуться"
        );
        migrated
            .insert("me@t", "them@t", "ок", Direction::Incoming, 999)
            .unwrap();
        migrated
            .insert("me@t", "them@t", "ок", Direction::Incoming, 999)
            .unwrap();
        drop(migrated);

        let again = History::open_at(dir.path()).expect("reopen after migration");
        assert_eq!(again.count().unwrap(), 3, "правка больше не повторяется");
    }

    // -----------------------------------------------------------------------
    // search_with_highlight
    // -----------------------------------------------------------------------

    #[test]
    fn test_search_highlight_returns_markers() {
        let (history, _dir) = open_test_db("hl_markers");
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        history
            .insert(
                "me@t",
                "them@t",
                "hello world search test",
                Direction::Incoming,
                now,
            )
            .unwrap();

        let items = history.search_with_highlight("search", 10).unwrap();
        assert_eq!(items.len(), 1);
        // body_hl содержит \x01 вокруг совпадения
        assert!(
            items[0].body_hl.contains('\x01'),
            "должен быть открывающий маркер"
        );
        assert!(
            items[0].body_hl.contains('\x02'),
            "должен быть закрывающий маркер"
        );
        assert!(
            items[0].body_hl.contains("search"),
            "тело содержит искомый текст"
        );
        // Чистое тело без маркеров
        assert!(!items[0].body.contains('\x01'), "clean body без маркеров");
        assert!(!items[0].body.contains('\x02'), "clean body без маркеров");
        assert_eq!(
            items[0].body, "hello world search test",
            "body не изменилось"
        );
    }

    #[test]
    fn test_search_highlight_multiple_matches() {
        let (history, _dir) = open_test_db("hl_multi");
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        history
            .insert(
                "me@t",
                "them@t",
                "test this test and that test",
                Direction::Incoming,
                now,
            )
            .unwrap();

        let items = history.search_with_highlight("test", 10).unwrap();
        assert_eq!(items.len(), 1);
        // Три вхождения test → три пары \x01/\x02
        let opens = items[0].body_hl.matches('\x01').count();
        let closes = items[0].body_hl.matches('\x02').count();
        assert_eq!(opens, 3, "три совпадения — три открывающих маркера");
        assert_eq!(closes, 3, "три совпадения — три закрывающих маркера");
    }

    // -----------------------------------------------------------------------
    // search_with_context
    // -----------------------------------------------------------------------

    #[test]
    fn test_search_context_returns_surrounding_lines() {
        let (history, _dir) = open_test_db("ctx_around");
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        // Пишем 5 сообщений в один диалог; матч — третье
        history
            .insert("me@t", "them@t", "first", Direction::Incoming, now)
            .unwrap();
        history
            .insert("me@t", "them@t", "second", Direction::Outgoing, now + 1)
            .unwrap();
        history
            .insert(
                "me@t",
                "them@t",
                "TARGET match",
                Direction::Incoming,
                now + 2,
            )
            .unwrap();
        history
            .insert("me@t", "them@t", "fourth", Direction::Outgoing, now + 3)
            .unwrap();
        history
            .insert("me@t", "them@t", "fifth", Direction::Incoming, now + 4)
            .unwrap();

        let items = history
            .search_with_context("TARGET", 10, 5, &SearchFilter::default())
            .unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].context_before.len(), 2, "два сообщения до матча");
        assert_eq!(items[0].context_after.len(), 2, "два сообщения после матча");

        // Проверяем содержимое контекста (префикс ┊, хронологический порядок)
        assert!(
            items[0].context_before[0].contains("first"),
            "самый старый контекст до: first"
        );
        assert!(
            items[0].context_before[1].contains("second"),
            "сразу перед матчем: second"
        );
        assert!(
            items[0].context_after[0].contains("fourth"),
            "сразу после матча: fourth"
        );
        assert!(
            items[0].context_after[1].contains("fifth"),
            "самый новый контекст после: fifth"
        );
    }

    #[test]
    fn test_search_context_at_buffer_edges() {
        let (history, _dir) = open_test_db("ctx_edge");
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        // Матч — первое сообщение (нет контекста до)
        history
            .insert("me@t", "them@t", "MATCH here", Direction::Incoming, now)
            .unwrap();
        history
            .insert("me@t", "them@t", "after", Direction::Outgoing, now + 1)
            .unwrap();

        let items = history
            .search_with_context("MATCH", 10, 5, &SearchFilter::default())
            .unwrap();
        assert_eq!(items.len(), 1);
        assert!(
            items[0].context_before.is_empty(),
            "нет сообщений до — пустой before"
        );
        assert_eq!(items[0].context_after.len(), 1, "одно сообщение после");
    }

    // -----------------------------------------------------------------------
    // parse_search_query
    // -----------------------------------------------------------------------

    #[test]
    fn test_parse_search_query_from() {
        let (text, filter) = parse_search_query("from:alice@example.org привет");
        assert_eq!(text, "привет");
        assert_eq!(filter.from_jid.as_deref(), Some("alice@example.org"));
        assert!(filter.after.is_none());
        assert!(filter.before.is_none());
        assert!(filter.direction.is_none());
    }

    #[test]
    fn test_parse_search_query_after_before() {
        let (text, filter) = parse_search_query(
            "from:bob@test after:2026-12-01 before:2026-12-14 dir:out test query",
        );
        assert_eq!(text, "test query");
        assert_eq!(filter.from_jid.as_deref(), Some("bob@test"));
        assert!(filter.after.is_some(), "after должен распарситься");
        assert!(filter.before.is_some(), "before должен распарситься");
        assert_eq!(filter.direction.as_deref(), Some("out"));
    }

    #[test]
    fn test_parse_search_query_no_filters() {
        let (text, filter) = parse_search_query("hello world");
        assert_eq!(text, "hello world");
        assert!(filter.from_jid.is_none());
        assert!(filter.direction.is_none());
    }

    #[test]
    fn test_parse_search_query_only_filters() {
        let (text, filter) = parse_search_query("from:someone dir:in");
        assert!(text.is_empty(), "только фильтры, текст пустой");
        assert_eq!(filter.from_jid.as_deref(), Some("someone"));
        assert_eq!(filter.direction.as_deref(), Some("in"));
    }

    /// Голый адрес контакта — фильтр, а не слово для поиска по телу.
    ///
    /// До Ш30 `/search stranger@localhost p30beta` означало «найди в ТЕЛАХ
    /// строку `stranger@localhost` И строку `p30beta`»: ответ — «ничего не
    /// найдено» о переписке, которая у человека перед глазами, тогда как
    /// `from:stranger@localhost p30beta` работал исправно. Две записи одного
    /// запроса не имели права отвечать по-разному.
    #[test]
    fn test_parse_search_query_bare_peer_jid_is_the_filter() {
        let (text, filter) = parse_search_query("stranger@localhost p30beta");
        assert_eq!(text, "p30beta", "адрес не должен уезжать в MATCH");
        assert_eq!(filter.from_jid.as_deref(), Some("stranger@localhost"));

        // Ресурс относится к устройству, разговор лежит по булосу.
        let (text, filter) = parse_search_query("alice@host/Тел слово");
        assert_eq!(text, "слово");
        assert_eq!(filter.from_jid.as_deref(), Some("alice@host"));

        // Домен без `@` — обычное слово: `/search example.org` ищет
        // упоминание домена в текстах, а не контакт.
        let (text, filter) = parse_search_query("example.org почта");
        assert_eq!(text, "example.org почта");
        assert!(filter.from_jid.is_none());
    }

    /// `myself` — «только мои реплики». Колонка `jid_local` одна на все
    /// разговоры (аккаунт в клиенте один), поэтому контактом это не выразить;
    /// смысл живёт в направлении.
    #[test]
    fn test_parse_search_query_myself_means_own_messages() {
        let (text, filter) = parse_search_query("myself договор");
        assert_eq!(text, "договор");
        assert_eq!(filter.direction.as_deref(), Some("out"));
        assert!(filter.from_jid.is_none(), "myself — не контакт");
    }

    // -----------------------------------------------------------------------
    // search_with_context + filter
    // -----------------------------------------------------------------------

    #[test]
    fn test_search_filter_from_filters_by_jid() {
        let (history, _dir) = open_test_db("filter_from");
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        history
            .insert(
                "me@t",
                "alice@t",
                "hello from alice",
                Direction::Incoming,
                now,
            )
            .unwrap();
        history
            .insert(
                "me@t",
                "bob@t",
                "hello from bob",
                Direction::Incoming,
                now + 1,
            )
            .unwrap();

        let filter = SearchFilter {
            from_jid: Some("alice@t".into()),
            ..Default::default()
        };
        let items = history
            .search_with_context("hello", 10, 1, &filter)
            .unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].jid_remote, "alice@t");
    }

    /// Поиск внутри контакта: адрес идёт параметром в `WHERE`, а слова — в
    /// `MATCH`. Пустые слова — отдельная ветка: пустой `MATCH` FTS5 запрещён,
    /// и общий путь ответил бы «ничего не найдено» о живом разговоре, куда
    /// человек пришёл именно за содержимым (`/search stranger@localhost`).
    #[test]
    fn test_search_peer_searches_inside_one_conversation() {
        let (history, _dir) = open_test_db("search_peer");
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        history
            .insert("me@t", "alice@t", "hello from alice", Direction::Incoming, now)
            .unwrap();
        history
            .insert("me@t", "bob@t", "hello from bob", Direction::Incoming, now + 1)
            .unwrap();

        let items = history.search_peer("alice@t", "hello", 10).unwrap();
        assert_eq!(items.len(), 1, "чужая переписка не в выдаче");
        assert_eq!(items[0].jid_remote, "alice@t");

        let everything = history.search_peer("alice@t", "", 10).unwrap();
        assert_eq!(everything.len(), 1, "пустой запрос = всё, что есть у контакта");
        assert_eq!(everything[0].body, "hello from alice");
        assert!(
            history.search_peer("carol@t", "", 10).unwrap().is_empty(),
            "у неизвестного контакта брать нечего"
        );
    }

    /// Живые станции пишутся в `jid_remote` **с ресурсом**, а архивные (MAM) —
    /// булосом. `/search alice@t слово` фильтрует по голому адресу — и живые
    /// строки разговора молча выпадали из выдачи (жалоба «не ищет keyword в
    /// истории с jid»). Обе формы записи обязаны находиться по обеим формам
    /// адреса.
    #[test]
    fn t_поиск_по_контакту_не_теряет_строки_с_ресурсом() {
        let (history, _dir) = open_test_db("search_res");
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        history
            .insert("me@t", "alice@t/Phone", "p30word live", Direction::Incoming, now)
            .unwrap();
        history
            .insert("me@t", "alice@t", "p30word mam", Direction::Incoming, now + 1)
            .unwrap();
        for query_jid in ["alice@t", "alice@t/Phone"] {
            let hit = history.search_peer(query_jid, "p30word", 10).unwrap();
            let bodies: Vec<&str> = hit.iter().map(|i| i.body.as_str()).collect();
            assert!(
                bodies.contains(&"p30word live"),
                "{query_jid}: живая строка с ресурсом потеряна из /search"
            );
            assert!(
                bodies.contains(&"p30word mam"),
                "{query_jid}: архивная строка потеряна из /search"
            );
            let all = history.search_peer(query_jid, "", 10).unwrap();
            assert_eq!(all.len(), 2, "{query_jid}: пустой запрос обязан видеть обе формы");
        }
        assert!(
            history.search_peer("bob@t", "", 10).unwrap().is_empty(),
            "чужой контакт не подмешивается"
        );
    }

    #[test]
    fn test_search_filter_dir_in() {
        let (history, _dir) = open_test_db("filter_dir");
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        history
            .insert("me@t", "them@t", "incoming msg", Direction::Incoming, now)
            .unwrap();
        history
            .insert(
                "me@t",
                "them@t",
                "outgoing msg",
                Direction::Outgoing,
                now + 1,
            )
            .unwrap();

        let filter = SearchFilter {
            direction: Some("in".into()),
            ..Default::default()
        };
        let items = history.search_with_context("msg", 10, 1, &filter).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].direction, Direction::Incoming);
    }

    #[test]
    fn test_search_filter_combined() {
        let (history, _dir) = open_test_db("filter_combined");
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        history
            .insert(
                "me@t",
                "alice@t",
                "meeting at noon",
                Direction::Incoming,
                now,
            )
            .unwrap();
        history
            .insert(
                "me@t",
                "alice@t",
                "meeting at 3pm",
                Direction::Outgoing,
                now + 2,
            )
            .unwrap();
        history
            .insert(
                "me@t",
                "bob@t",
                "meeting tomorrow",
                Direction::Incoming,
                now + 1,
            )
            .unwrap();

        let filter = SearchFilter {
            from_jid: Some("alice@t".into()),
            direction: Some("in".into()),
            ..Default::default()
        };
        let items = history
            .search_with_context("meeting", 10, 1, &filter)
            .unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].jid_remote, "alice@t");
        assert_eq!(items[0].direction, Direction::Incoming);
    }

    #[test]
    fn test_history_empty() {
        let app = make_app();
        assert!(app.input_history.is_empty());
        assert!(app.history_pos.is_none());
    }



    #[test]
    fn test_push_history() {
        let mut app = make_app();
        app.push_history("hello");
        assert_eq!(app.input_history.len(), 1);
        assert_eq!(app.input_history[0], "hello");
        assert!(app.history_pos.is_none());
    }



    #[test]
    fn test_push_history_dedup() {
        let mut app = make_app();
        app.push_history("hello");
        app.push_history("hello");
        assert_eq!(app.input_history.len(), 1, "duplicate should be skipped");
    }



    #[test]
    fn test_history_previous_empty() {
        let mut app = make_app();
        app.history_previous(); // не падает на пустой истории
        assert!(app.history_pos.is_none());
    }



    #[test]
    fn test_history_previous_recall() {
        let mut app = make_app();
        app.push_history("first msg");
        app.push_history("second msg");

        // first recall → last item
        app.history_previous();
        assert_eq!(app.history_pos, Some(1));
        assert_eq!(app.input.lines().join("\n"), "second msg");
    }



    #[test]
    fn test_history_cycle() {
        let mut app = make_app();
        app.push_history("msg1");
        app.push_history("msg2");
        app.push_history("msg3");

        // Up: msg3
        app.history_previous();
        assert_eq!(app.input.lines().join("\n"), "msg3");
        // Up: msg2
        app.history_previous();
        assert_eq!(app.input.lines().join("\n"), "msg2");
        // Down: msg3
        app.history_next();
        assert_eq!(app.input.lines().join("\n"), "msg3");
        // Down: new input (empty)
        app.history_next();
        assert!(app.input.lines().join("\n").is_empty());
        assert!(app.history_pos.is_none());
    }

    #[test]
    fn test_up_arrow_parks_the_unsent_draft_and_down_brings_it_back() {
        let mut app = make_app();
        app.push_history("первое");
        app.push_history("второе");
        app.input.set_lines(vec!["черновик".to_string()], (0, 8));

        app.history_previous();
        assert_eq!(app.input.lines().join("\n"), "второе");
        app.history_next();
        assert_eq!(
            app.input.lines().join("\n"),
            "черновик",
            "стрелка вниз за конец истории обязана вернуть неотправленный черновик"
        );
        assert!(app.history_pos.is_none(), "вернулись к свежему вводу");
    }

    #[test]
    fn test_a_draft_walked_over_the_whole_history_comes_back_unchanged() {
        let mut app = make_app();
        for i in 1..=3 {
            app.push_history(&format!("msg{i}"));
        }
        app.input.set_lines(vec!["не отправлено".to_string()], (0, 12));

        // Up до упора: история короче, чем стрелок
        for _ in 0..5 {
            app.history_previous();
        }
        assert_eq!(app.input.lines().join("\n"), "msg1");
        for _ in 0..5 {
            app.history_next();
        }
        assert_eq!(
            app.input.lines().join("\n"),
            "не отправлено",
            "черновик не должен стереться по дороге"
        );
    }

    #[test]
    fn test_a_restored_draft_can_be_replaced_by_a_new_one() {
        let mut app = make_app();
        app.push_history("старое");
        app.input.set_lines(vec!["первый черновик".to_string()], (0, 15));
        app.history_previous();
        app.history_next();
        assert_eq!(app.input.lines().join("\n"), "первый черновик");

        // Исправили черновик — следующая прогулка обязана прятать уже его
        app.input.set_lines(vec!["второй черновик".to_string()], (0, 15));
        app.history_previous();
        app.history_next();
        assert_eq!(
            app.input.lines().join("\n"),
            "второй черновик",
            "припаркованный черновик обязан обновляться, а не жить вечно"
        );
    }

    #[test]
    fn test_a_multiline_draft_survives_the_history_trip() {
        let mut app = make_app();
        app.push_history("сообщение");
        // Shift+Enter заводит многострочный ввод — черновик бывает и таким
        app.input
            .set_lines(vec!["первая строка".to_string(), "вторая".to_string()], (1, 6));

        app.history_previous();
        assert_eq!(app.input.lines().join("\n"), "сообщение");
        app.history_next();
        assert_eq!(
            app.input.lines().join("\n"),
            "первая строка\nвторая",
            "многострочный черновик обязан вернуться целиком"
        );
    }

    #[test]
    fn test_sending_forgets_the_parked_draft() {
        let mut app = make_app();
        app.push_history("первое");
        app.input.set_lines(vec!["черновик".to_string()], (0, 8));
        app.history_previous();
        assert_eq!(app.history_draft, "черновик");

        // Черновик ушёл на сервер — с этого момента он не черновик
        app.push_history("черновик");
        assert!(
            app.history_draft.is_empty(),
            "отправленный черновик не должен ждать стрелки вниз: {:?}",
            app.history_draft
        );
    }

    #[test]
    fn test_typing_after_a_send_starts_a_fresh_history_walk() {
        let mut app = make_app();
        app.push_history("a");
        app.push_history("b");
        app.push_history("c");
        app.history_previous(); // вспомнили "c", history_pos = Some(2)
        app.push_history("c"); // та же строка: в историю не попала, но отправлена
        app.input.clear();
        app.input.set_lines(vec!["привет".to_string()], (0, 6));

        app.history_previous();
        assert_eq!(
            app.input.lines().join("\n"),
            "c",
            "после отправки стрелка вверх обязана начать новую прогулку, а не листать старую"
        );
        app.history_next();
        assert_eq!(app.input.lines().join("\n"), "привет");
    }



    /// Стрелка вверх подставила прошлое сообщение, человек начал править его
    /// как обычный текст — с этого момента прогулка по истории кончилась. Пока
    /// `history_pos` об этом не знает, стрелка вниз считается ушедшей «за
    /// конец» и припаркованным черновиком затирает ровно те символы, что
    /// человек напечатал своими руками.
    #[test]
    fn test_editing_a_recalled_message_ends_the_history_walk() {
        let mut app = make_app();
        app.push_history("первое");
        app.push_history("второе");
        app.input.set_lines(vec!["черновик".to_string()], (0, 8));
        app.history_previous();
        assert_eq!(app.input.lines().join("\n"), "второе");

        // Ровно тот путь, которым в поле попадает нажатие: textarea + on_typed
        let _ = app.input.insert_str(" !!");
        let (cmd_tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        app.on_typed(&cmd_tx);

        assert!(
            app.history_pos.is_none(),
            "правка подставленного обязана закрыть прогулку, а не оставить \
             history_pos в её середине: {:?}",
            app.history_pos
        );
        assert!(
            app.history_draft.is_empty(),
            "старый черновик больше не должен ждать стрелку вниз: {:?}",
            app.history_draft
        );

        app.history_next();
        assert_eq!(
            app.input.lines().join("\n"),
            "второе !!",
            "стрелка вниз не вправе затирать то, что человек дописал поверх \
             подставленного сообщения"
        );

        // Следующая стрелка вверх обязана начать новую прогулку, припарковав
        // уже отредактированную строку, а не тот черновик, что был до первой.
        app.history_previous();
        assert_eq!(app.history_draft, "второе !!");
        assert_eq!(app.input.lines().join("\n"), "второе");
    }

    /// Движение каретки — не правка. Стрелки влево/вправо тоже доходят до
    /// `on_typed`, и если закрывать прогулку на любом нажатии, то после
    /// безобидного движения кареткой стрелка вниз уже не вернула бы
    /// припаркованный черновик, а прогулка началась бы заново с того же
    /// подставленного сообщения.
    #[test]
    fn test_moving_the_caret_inside_a_recalled_message_keeps_the_history_walk() {
        use crossterm::event::{KeyCode, KeyModifiers};

        let mut app = make_app();
        app.push_history("первое");
        app.push_history("второе");
        app.input.set_lines(vec!["черновик".to_string()], (0, 8));
        app.history_previous();
        assert_eq!(app.input.lines().join("\n"), "второе");

        app.input.input(press(KeyCode::Left, KeyModifiers::NONE));
        let (cmd_tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        app.on_typed(&cmd_tx);

        assert_eq!(
            app.history_pos,
            Some(1),
            "нажатие, не изменившее текст, не вправе закрывать прогулку"
        );
        app.history_next();
        assert_eq!(
            app.input.lines().join("\n"),
            "черновик",
            "черновик обязан вернуться и после движения каретки"
        );
    }

    /// Esc — общепринятая кнопка «отменить». Прогулку по истории отменяет
    /// ровно она: подставленное чужое сообщение должно уступить место тому
    /// черновику, который человек писал до первой стрелки вверх. Возврат
    /// обязан быть и одноразовым: второй Esc уже нечего отдавать, и он
    /// освобождается под своё обычное дело (переключение фокуса на ростер).
    #[test]
    fn test_escape_gives_the_parked_draft_back_and_ends_the_walk() {
        let mut app = make_app();
        app.push_history("первое");
        app.push_history("второе");
        app.input.set_lines(vec!["черновик".to_string()], (0, 8));
        app.history_previous();
        app.history_previous();
        assert_eq!(app.history_pos, Some(0));
        assert_eq!(app.input.lines().join("\n"), "первое");

        assert!(
            app.cancel_history_walk(),
            "Esc обязан застать открытую прогулку и взять её на себя"
        );
        assert!(
            app.history_pos.is_none(),
            "отменённая прогулка не должна оставаться посередине истории"
        );
        assert_eq!(
            app.input.lines().join("\n"),
            "черновик",
            "Esc обязан вернуть то, что человек писал до первой стрелки вверх"
        );
        assert!(
            app.history_draft.is_empty(),
            "отданный черновик не может быть отдан второй раз: {:?}",
            app.history_draft
        );

        assert!(
            !app.cancel_history_walk(),
            "второй Esc нечего возвращать — он освобождается под переключение фокуса"
        );
        assert_eq!(
            app.input.lines().join("\n"),
            "черновик",
            "повторная отмена не имеет права трогать поле ввода"
        );
    }

    #[test]
    fn test_history_max_capacity() {        let mut app = make_app();
        for i in 0..60 {
            app.push_history(&format!("msg{i}"));
        }
        assert_eq!(app.input_history.len(), 50, "should cap at 50");
        assert_eq!(app.input_history[0], "msg10", "oldest should be msg10");
        assert_eq!(app.input_history[49], "msg59", "newest should be msg59");
    }



    #[test]
    fn test_history_navigation_drops_tab_cycle() {
        let mut app = make_app();
        app.push_history("/theme dark");
        app.input.set_lines(vec!["/the".to_string()], (0, 4));
        app.handle_tab(false);
        assert!(
            app.completion_popup.is_none(),
            "кандидат один (/theme) — подставлен сразу, без попапа"
        );
        assert_eq!(app.input.lines(), ["/theme"]);

        app.history_previous();
        assert_eq!(
            app.input.lines(),
            ["/theme dark"],
            "вызвана строка из истории"
        );
        // После навигации по истории попап должен быть закрыт
        assert!(app.completion_popup.is_none(), "попап закрыт");
        // Tab на строке из истории не должен её портить: если попап и
        // открывается, то с валидными кандидатами (напр. /theme dark → dark).
        app.handle_tab(false);
        if let Some(popup) = &app.completion_popup {
            let filtered = popup.filtered();
            assert!(!filtered.is_empty(), "если попап открыт — есть кандидаты");
            assert!(filtered.contains(&"dark".to_string()),
                "dark должен быть среди кандидатов: {filtered:?}");
        }
    }

    // -----------------------------------------------------------------
    // Пустоты архива (П.4)
    // -----------------------------------------------------------------

    /// Метка описывает ОТСУТСТВУЮЩИЕ строки, поэтому соседние диапазоны
    /// обязаны сливаться: обход дыры идёт сегментами по сутки, и без слияния
    /// сутки молчания оставили бы тридцать «нет данных» вместо одной.
    #[test]
    fn test_метки_пустоты_склеиваются_и_лежат_по_разговорам() {
        let (h, _d) = open_test_db("gaps");
        h.record_mam_gap("a@b", 100, 200).unwrap();
        // Пересекающийся — расширение прежнего, а не вторая запись.
        h.record_mam_gap("a@b", 150, 300).unwrap();
        // Касание границы — тот же непрерывный путь.
        h.record_mam_gap("a@b", 300, 400).unwrap();
        // Другой разговор при своих метках.
        h.record_mam_gap("c@d", 10, 20).unwrap();
        assert_eq!(h.mam_gaps("a@b").unwrap(), [(100, 400)]);
        assert_eq!(h.mam_gaps("c@d").unwrap(), [(10, 20)]);
        assert!(
            h.mam_gaps("неведомый@тут").unwrap().is_empty(),
            "разговора без меток не выдумываем"
        );

        // Пустой и вывернутый диапазон — не дыра, а шум на границе «сейчас»:
        // такая метка запретила бы вопросы, которых никогда не было.
        h.record_mam_gap("a@b", 200, 200).unwrap();
        h.record_mam_gap("a@b", 300, 100).unwrap();
        assert_eq!(h.mam_gaps("a@b").unwrap(), [(100, 400)]);

        let mut all = h.all_mam_gaps().unwrap();
        all.sort();
        assert_eq!(
            all,
            vec![("a@b".to_string(), 100, 400), ("c@d".to_string(), 10, 20)],
            "после перезапуска реестр покрытия засеивается именно этим списком"
        );
    }

    /// Метка — слово сервера, а не догма: приехавшая в помеченный интервал
    /// строка доказывает, что слово было неверно. Снимается она на ЧТЕНИИ —
    /// писать при каждой вставке означало бы гонять проверка по таблице, где
    /// строк на три порядка больше, чем меток.
    #[test]
    fn test_метка_пустоты_исчезает_когда_в_неё_приехали_данные() {
        let (h, _d) = open_test_db("gap-stale");
        h.record_mam_gap("a@b", 100, 200).unwrap();
        h.record_mam_gap("c@d", 100, 200).unwrap();

        h.insert("me@test", "a@b", "опоздавшая", Direction::Incoming, 150)
            .unwrap();
        assert!(
            h.mam_gaps("a@b").unwrap().is_empty(),
            "данные внутри метки — возражение против неё"
        );
        assert_eq!(
            h.mam_gaps("c@d").unwrap(),
            [(100, 200)],
            "чужой разговор при этом не тронут"
        );

        // Границы — не «внутри»: метка отвечает за промежуток МЕЖДУ
        // подтверждённым краем и строкой, а не за сам край.
        h.record_mam_gap("e@f", 100, 200).unwrap();
        h.insert("me@test", "e@f", "ровно на границе", Direction::Incoming, 200)
            .unwrap();
        assert_eq!(
            h.mam_gaps("e@f").unwrap(),
            [(100, 200)],
            "строка на границе пустоту не отменяет"
        );

        // И запись новой метки туда, где данные уже есть, бессмысленна:
        // сервeр бы ответил пустотой, а возразить ему нечем.
        h.record_mam_gap("a@b", 100, 200).unwrap();
        assert!(
            h.stored_mam_gaps("a@b").unwrap().is_empty(),
            "метка поверх известных данных не записывается"
        );
    }

    /// `--force` снимает метки только в затронутом интервале; сами метки —
    /// часть базы, а не памяти: иначе после каждого перезапуска клиент честно
    /// переопрашивал бы ровно то, что уже выспросил.
    #[test]
    fn test_снятие_меток_по_диапазону_и_переживание_перезапуска() {
        let (h, dir) = open_test_db("gap-force");
        h.record_mam_gap("a@b", 100, 200).unwrap();
        h.record_mam_gap("a@b", 300, 400).unwrap();
        h.record_mam_gap("c@d", 100, 200).unwrap();

        assert_eq!(h.drop_mam_gaps_in("a@b", 150, 250).unwrap(), 1);
        assert_eq!(h.mam_gaps("a@b").unwrap(), [(300, 400)]);
        assert_eq!(
            h.mam_gaps("c@d").unwrap(),
            [(100, 200)],
            "переспрос одного разговора не амнезирует остальные"
        );

        drop(h);
        let reopened = History::open_at(dir.path()).unwrap();
        assert_eq!(
            reopened.mam_gaps("a@b").unwrap(),
            [(300, 400)],
            "снятая метка не должна вернуться из базы"
        );
        assert_eq!(
            reopened.mam_gaps("c@d").unwrap(),
            [(100, 200)],
            "а неснятая обязана пережить перезапуск"
        );
    }
}
