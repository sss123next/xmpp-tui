//! SQLite история сообщений с FTS5 (полнотекстовый поиск).
//!
//! Схема:
//! - `messages` — основная таблица
//! - `messages_fts` — виртуальная FTS5-таблица для полнотекстового поиска
//! - Триггеры для автоматической синхронизации FTS

use rusqlite::{Connection, params};
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------
// Типы
// ---------------------------------------------------------------------------

/// Направление сообщения.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Incoming,
    Outgoing,
}

/// Сообщение из истории.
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
}

/// Stream Management state (XEP-0198).
#[derive(Debug, Clone)]
pub struct SmState {
    pub account: String,
    pub previd: String,
    pub h: u32,
    pub acked_to: u32,
    pub resumed: bool,
    pub updated_at: i64,
}

/// Хранилище истории.
#[derive(Debug)]
pub struct History {
    conn: Connection,
}

impl History {
    /// Открыть или создать БД истории в стандартной директории.
    pub fn open() -> Result<Self, Box<dyn std::error::Error>> {
        let dir = config_dir();
        std::fs::create_dir_all(&dir)?;
        Self::open_at(&dir)
    }

    /// Открыть или создать БД истории в указанной директории.
    pub fn open_at(dir: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join("history.db");

        let conn = Connection::open(&path)?;
        // WAL — лучше конкурентность (писатель не блокирует читателей)
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;")?;

        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS messages (
                id          INTEGER PRIMARY KEY AUTOINCREMENT,
                jid_local   TEXT NOT NULL,
                jid_remote  TEXT NOT NULL,
                body        TEXT NOT NULL,
                direction   TEXT NOT NULL CHECK(direction IN ('in', 'out')),
                timestamp   INTEGER NOT NULL,
                stanza_id   TEXT,
                mam_id      TEXT
            );

            CREATE INDEX IF NOT EXISTS idx_messages_jid_remote
                ON messages(jid_remote, timestamp);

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

            CREATE TABLE IF NOT EXISTS stream_state (
                account    TEXT PRIMARY KEY,
                previd     TEXT NOT NULL,
                h          INTEGER NOT NULL,
                acked_to   INTEGER NOT NULL DEFAULT 0,
                resumed    INTEGER NOT NULL DEFAULT 0,
                updated_at INTEGER NOT NULL
            );"
        )?;

        Ok(Self { conn })
    }

    /// Вставить сообщение в историю.
    pub fn insert(
        &self,
        jid_local: &str,
        jid_remote: &str,
        body: &str,
        direction: Direction,
        timestamp: i64,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = match direction {
            Direction::Incoming => "in",
            Direction::Outgoing => "out",
        };
        self.conn.execute(
            "INSERT INTO messages (jid_local, jid_remote, body, direction, timestamp)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![jid_local, jid_remote, body, dir, timestamp],
        )?;
        Ok(())
    }

    /// Сохранить stanza_id для MAM-дедупликации.
    pub fn set_stanza_id(
        &self,
        id: i64,
        stanza_id: &str,
    ) -> Result<(), Box<dyn std::error::Error>> {
        self.conn.execute(
            "UPDATE messages SET stanza_id = ?1 WHERE id = ?2",
            params![stanza_id, id],
        )?;
        Ok(())
    }

    /// Сохранить mam_id.
    pub fn set_mam_id(
        &self,
        id: i64,
        mam_id: &str,
    ) -> Result<(), Box<dyn std::error::Error>> {
        self.conn.execute(
            "UPDATE messages SET mam_id = ?1 WHERE id = ?2",
            params![mam_id, id],
        )?;
        Ok(())
    }

    /// Поиск по FTS5.
    pub fn search(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<Vec<HistoryMessage>, Box<dyn std::error::Error>> {
        let limit = limit as i64;
        let mut stmt = self.conn.prepare(
            "SELECT m.id, m.jid_local, m.jid_remote, m.body, m.direction,
                    m.timestamp, m.stanza_id, m.mam_id
             FROM messages_fts f
             JOIN messages m ON f.rowid = m.id
             WHERE messages_fts MATCH ?1
             ORDER BY m.timestamp DESC
             LIMIT ?2"
        )?;

        let rows = stmt.query_map(params![query, limit], |row| {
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
            })
        })?;

        let mut results = Vec::new();
        for row in rows {
            results.push(row?);
        }
        Ok(results)
    }

    /// Последние N сообщений с указанным контактом.
    pub fn recent(
        &self,
        jid_remote: &str,
        limit: usize,
    ) -> Result<Vec<HistoryMessage>, Box<dyn std::error::Error>> {
        let limit = limit as i64;
        let mut stmt = self.conn.prepare(
            "SELECT id, jid_local, jid_remote, body, direction,
                    timestamp, stanza_id, mam_id
             FROM messages
             WHERE jid_remote = ?1
             ORDER BY timestamp DESC
             LIMIT ?2"
        )?;

        let rows = stmt.query_map(params![jid_remote, limit], |row| {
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
            })
        })?;

        let mut results = Vec::new();
        for row in rows {
            results.push(row?);
        }
        Ok(results)
    }

    /// Получить сообщение по ID.
    pub fn get_by_id(&self, id: i64) -> Result<Option<HistoryMessage>, Box<dyn std::error::Error>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, jid_local, jid_remote, body, direction,
                    timestamp, stanza_id, mam_id
             FROM messages WHERE id = ?1"
        )?;

        let mut rows = stmt.query_map(params![id], |row| {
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
            })
        })?;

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
    pub fn load_sm_state(&self, account: &str) -> Result<Option<SmState>, Box<dyn std::error::Error>> {
        let mut stmt = self.conn.prepare(
            "SELECT account, previd, h, acked_to, resumed, updated_at
             FROM stream_state WHERE account = ?1"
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

    /// Удалить SM state для аккаунта (при чистом отключении).
    pub fn delete_sm_state(&self, account: &str) -> Result<(), Box<dyn std::error::Error>> {
        self.conn.execute(
            "DELETE FROM stream_state WHERE account = ?1",
            params![account],
        )?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Пути
// ---------------------------------------------------------------------------

/// Директория конфига xmpp-tui (~/.config/xmpp-tui).
fn config_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_CONFIG_HOME") {
        PathBuf::from(dir).join("xmpp-tui")
    } else if let Ok(home) = std::env::var("HOME") {
        PathBuf::from(home).join(".config/xmpp-tui")
    } else {
        PathBuf::from(".config/xmpp-tui")
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};
    use tempfile::TempDir;

    /// Создать History в temp dir.
    fn open_test_db(prefix: &str) -> (History, TempDir) {
        let dir = TempDir::with_prefix(format!("xmpp-tui-history-{prefix}-")).unwrap();
        let path = dir.path().to_path_buf();
        let history = History::open_at(&path).expect("open test history");
        (history, dir)
    }

    #[test]
    fn test_insert_and_recent() {
        let (history, _dir) = open_test_db("insert_recent");

        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64;
        history.insert("me@test", "friend@test", "hello!", Direction::Incoming, now).unwrap();
        history.insert("me@test", "friend@test", "how are you?", Direction::Outgoing, now + 1).unwrap();
        history.insert("me@test", "other@test", "different conversation", Direction::Incoming, now + 2).unwrap();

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

        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64;
        history.insert("me@t", "them@t", "incoming", Direction::Incoming, now).unwrap();
        history.insert("me@t", "them@t", "outgoing", Direction::Outgoing, now + 1).unwrap();

        let msgs = history.recent("them@t", 10).unwrap();
        assert_eq!(msgs.len(), 2);
        assert_eq!(msgs[0].direction, Direction::Outgoing);
        assert_eq!(msgs[1].direction, Direction::Incoming);
    }

    #[test]
    fn test_search_fts() {
        let (history, _dir) = open_test_db("search_fts");

        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64;
        history.insert("me@t", "alice@t", "Hello, how are you?", Direction::Incoming, now).unwrap();
        history.insert("me@t", "bob@t", "I'm fine, thanks!", Direction::Outgoing, now + 1).unwrap();
        history.insert("me@t", "alice@t", "Meeting at 3pm tomorrow", Direction::Incoming, now + 2).unwrap();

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
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64;
        history.insert("me@t", "x@t", "nothing relevant", Direction::Incoming, now).unwrap();

        let results = history.search("zzzzz_nonexistent", 10).unwrap();
        assert!(results.is_empty());
    }

    #[test]
    fn test_recent_limit() {
        let (history, _dir) = open_test_db("recent_limit");
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64;

        for i in 0..10 {
            history.insert("me@t", "friend@t", &format!("msg {i}"), Direction::Incoming, now + i).unwrap();
        }

        let msgs = history.recent("friend@t", 3).unwrap();
        assert_eq!(msgs.len(), 3);
        // Most recent first
        assert!(msgs[0].body.contains("msg 9"));
    }

    #[test]
    fn test_stanza_id() {
        let (history, _dir) = open_test_db("stanza_id");
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs() as i64;

        history.insert("me@t", "them@t", "test", Direction::Incoming, now).unwrap();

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
}
