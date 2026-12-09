//! Система буферов — Tab bar, unread/hotlist, навигация.
//!
//! Вдохновлено weechat: каждый буфер — это чат/канал/специальное окно.
//! Tab bar отображает их в верхней строке с unread-счётчиками.

/// Тип буфера.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BufferKind {
    /// Обычный чат 1-на-1.
    Chat,
    /// MUC-комната.
    Muc,
    /// Специальный буфер: список контактов/ростер.
    Roster,
    /// Специальный буфер: системные сообщения (статус, ошибки).
    Status,
    /// Специальный буфер: отладка (/rawxml).
    Debug,
    /// Результаты поиска (/search).
    Search,
}

/// Один буфер — чат/канал/спец-окно.
#[derive(Debug, Clone)]
pub struct Buffer {
    /// Уникальный идентификатор.
    pub id: usize,
    /// Тип буфера.
    pub kind: BufferKind,
    /// JID (для Chat/Muc) или пусто для специальных.
    pub jid: Option<String>,
    /// Отображаемый заголовок.
    pub title: String,
    /// Сообщения в буфере.
    pub messages: Vec<String>,
    /// Количество непрочитанных (с момента последнего фокуса).
    pub unread: usize,
    /// Смещение скролла (0 = низ, т.е. последние сообщения).
    pub scroll: usize,
}

impl Buffer {
    /// Создать новый буфер.
    pub fn new(id: usize, kind: BufferKind, jid: Option<String>, title: String) -> Self {
        Self {
            id,
            kind,
            jid,
            title,
            messages: Vec::new(),
            unread: 0,
            scroll: 0,
        }
    }

    /// Добавить сообщение в буфер.
    pub fn push(&mut self, line: String) {
        self.messages.push(line);
        // Если скролл не в самом низу — увеличиваем unread
        if self.scroll > 0 {
            self.unread += 1;
        }
    }

    /// Вычислить видимые строки для заданной высоты.
    pub fn visible_lines(&self, height: usize) -> &[String] {
        let len = self.messages.len();
        if len == 0 {
            return &[];
        }
        let end = len.saturating_sub(self.scroll);
        let start = end.saturating_sub(height);
        &self.messages[start..end]
    }

    /// Сбросить unread при фокусе.
    pub fn focus(&mut self) {
        self.unread = 0;
    }
}

/// Менеджер буферов — владеет всеми буферами, управляет активным.
#[derive(Debug, Clone)]
pub struct BufferManager {
    /// Все буферы.
    pub buffers: Vec<Buffer>,
    /// Индекс активного буфера.
    pub active: usize,
    /// Счётчик для генерации id.
    next_id: usize,
}

impl Default for BufferManager {
    fn default() -> Self {
        Self::new()
    }
}

impl BufferManager {
    /// Создать менеджер со стандартными буферами: Status и Roster.
    pub fn new() -> Self {
        let mut bm = Self {
            buffers: Vec::new(),
            active: 0,
            next_id: 0,
        };
        // Статус-буфер (системные сообщения)
        bm.add(BufferKind::Status, None, "Status".into());
        // Ростер
        bm.add(BufferKind::Roster, None, "Roster".into());
        bm
    }

    /// Добавить новый буфер, вернуть его индекс.
    pub fn add(&mut self, kind: BufferKind, jid: Option<String>, title: String) -> usize {
        let id = self.next_id;
        self.next_id += 1;
        let idx = self.buffers.len();
        self.buffers.push(Buffer::new(id, kind, jid, title));
        idx
    }

    /// Найти буфер по JID.
    pub fn find_by_jid(&self, jid: &str) -> Option<usize> {
        self.buffers.iter().position(|b| b.jid.as_deref() == Some(jid))
    }

    /// Найти или создать буфер для JID.
    pub fn get_or_create_chat(&mut self, jid: &str) -> usize {
        self.get_or_create(BufferKind::Chat, jid)
    }

    /// Найти или создать буфер MUC-комнаты. Если буфер уже был создан как чат
    /// (`/target room@conference` раньше `/join`), он повышается до `Muc`:
    /// groupchat-трафик из JID — более достоверный признак комнаты.
    pub fn get_or_create_muc(&mut self, room: &str) -> usize {
        self.get_or_create(BufferKind::Muc, room)
    }

    fn get_or_create(&mut self, kind: BufferKind, jid: &str) -> usize {
        if let Some(idx) = self.find_by_jid(jid) {
            if kind == BufferKind::Muc {
                // Понижение вида «Muc → Chat» не делается намеренно: чат не
                // порождает groupchat, а комната порождает.
                self.buffers[idx].kind = BufferKind::Muc;
            }
            idx
        } else {
            let title = jid.to_string();
            self.add(kind, Some(jid.to_string()), title)
        }
    }

    /// Получить активный буфер (mut).
    pub fn active_mut(&mut self) -> &mut Buffer {
        &mut self.buffers[self.active]
    }

    /// Получить активный буфер (ref).
    pub fn active(&self) -> &Buffer {
        &self.buffers[self.active]
    }

    /// Всего буферов.
    pub fn len(&self) -> usize {
        self.buffers.len()
    }

    /// Ни одного буфера. На практике пусто не бывает: `new` сеет Status и
    /// Roster, а буферы отсюда не удаляются.
    pub fn is_empty(&self) -> bool {
        self.buffers.is_empty()
    }

    /// Переключиться на следующий буфер (с unread, если skip_read=true).
    pub fn next(&mut self, skip_read: bool) {
        let n = self.buffers.len();
        if n <= 1 { return; }
        for i in 1..n {
            let idx = (self.active + i) % n;
            if !skip_read || self.buffers[idx].unread > 0 {
                self.activate(idx);
                return;
            }
        }
    }

    /// Переключиться на предыдущий буфер.
    pub fn prev(&mut self, skip_read: bool) {
        let n = self.buffers.len();
        if n <= 1 { return; }
        for i in 1..n {
            let idx = (self.active + n - i) % n;
            if !skip_read || self.buffers[idx].unread > 0 {
                self.activate(idx);
                return;
            }
        }
    }

    /// Активировать буфер по индексу.
    pub fn activate(&mut self, idx: usize) {
        if idx < self.buffers.len() {
            // Сброс unread у старого активного не делаем — это делается при активации нового
            self.active = idx;
            self.buffers[idx].focus();
        }
    }

    /// Получить общее количество unread во всех буферах (кроме активного).
    pub fn total_unread(&self) -> usize {
        self.buffers.iter().map(|b| b.unread).sum()
    }

    /// Добавить сообщение в буфер по индексу. Если буфер не активен — увеличивает unread.
    pub fn push_message(&mut self, idx: usize, line: String) {
        if let Some(buf) = self.buffers.get_mut(idx) {
            let is_active = idx == self.active;
            buf.messages.push(line);
            if !is_active {
                buf.unread += 1;
            }
        }
    }

    /// Итератор по буферам для отрисовки tab bar.
    pub fn tab_items(&self) -> impl Iterator<Item = &Buffer> {
        self.buffers.iter()
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_buffer_creation() {
        let bm = BufferManager::new();
        assert_eq!(bm.len(), 2); // Status + Roster
        assert_eq!(bm.active, 0);
    }

    #[test]
    fn test_default_matches_new_and_is_not_empty() {
        let def = BufferManager::default();
        assert_eq!(def.len(), BufferManager::new().len(), "`Default` обязан совпадать с `new`");
        assert!(!def.is_empty(), "менеджер пуст не бывает: `new` сеет Status и Roster");
    }

    #[test]
    fn test_add_buffer() {
        let mut bm = BufferManager::new();
        let idx = bm.add(BufferKind::Chat, Some("user@example.org".into()), "user@example.org".into());
        assert_eq!(idx, 2);
        assert_eq!(bm.len(), 3);
        assert_eq!(bm.buffers[idx].jid.as_deref(), Some("user@example.org"));
    }

    #[test]
    fn test_find_by_jid() {
        let mut bm = BufferManager::new();
        bm.add(BufferKind::Chat, Some("alice@example.org".into()), "alice".into());
        bm.add(BufferKind::Chat, Some("bob@example.org".into()), "bob".into());
        assert!(bm.find_by_jid("alice@example.org").is_some());
        assert!(bm.find_by_jid("bob@example.org").is_some());
        assert!(bm.find_by_jid("carol@example.org").is_none());
    }

    #[test]
    fn test_get_or_create_chat() {
        let mut bm = BufferManager::new();
        let idx1 = bm.get_or_create_chat("new@example.org");
        let idx2 = bm.get_or_create_chat("new@example.org");
        assert_eq!(idx1, idx2, "should return same index for same jid");
        assert_eq!(bm.len(), 3);
    }

    #[test]
    fn test_get_or_create_muc_upgrades_chat_buffer() {
        let mut bm = BufferManager::new();
        let chat = bm.get_or_create_chat("room@conf.test");
        assert_eq!(bm.buffers[chat].kind, BufferKind::Chat);
        let muc = bm.get_or_create_muc("room@conf.test");
        assert_eq!(chat, muc, "буфер комнаты не должен дублироваться");
        assert_eq!(bm.buffers[muc].kind, BufferKind::Muc);
        assert_eq!(bm.len(), 3);
    }

    #[test]
    fn test_get_or_create_chat_does_not_downgrade_muc() {
        let mut bm = BufferManager::new();
        let muc = bm.get_or_create_muc("room@conf.test");
        let again = bm.get_or_create_chat("room@conf.test");
        assert_eq!(muc, again);
        assert_eq!(bm.buffers[again].kind, BufferKind::Muc,
                   "чат не понижает комнату: tab bar потерял бы `#`");
    }

    #[test]
    fn test_active_buffer() {
        let mut bm = BufferManager::new();
        assert_eq!(bm.active, 0); // Status

        bm.activate(1); // Roster
        assert_eq!(bm.active, 1);
    }

    #[test]
    fn test_unread() {
        let mut bm = BufferManager::new();
        let chat = bm.add(BufferKind::Chat, Some("buddy@test.org".into()), "buddy".into());

        // Сообщение в активный буфер (Status — индекс 0) — unread не увеличивается
        bm.push_message(0, "status message".into());
        assert_eq!(bm.buffers[0].unread, 0);

        // Сообщение в неактивный чат — unread увеличивается
        bm.push_message(chat, "hello!".into());
        assert_eq!(bm.buffers[chat].unread, 1);

        // Переключаемся на чат — unread сбрасывается
        bm.activate(chat);
        assert_eq!(bm.buffers[chat].unread, 0);
    }

    #[test]
    fn test_next_prev() {
        let mut bm = BufferManager::new();
        bm.add(BufferKind::Chat, Some("a@test.org".into()), "a".into());
        bm.add(BufferKind::Chat, Some("b@test.org".into()), "b".into());

        let active = bm.active;
        bm.next(false);
        assert_ne!(bm.active, active, "next should change buffer");

        bm.prev(false);
        assert_eq!(bm.active, active, "prev should return to original");
    }

    #[test]
    fn test_next_prev_with_two_buffers() {
        let mut bm = BufferManager::new();
        // Status + Roster по умолчанию = 2 буфера
        let active = bm.active;
        bm.next(false);
        assert_ne!(bm.active, active, "next should switch buffer when >1 exist");
        bm.prev(false);
        assert_eq!(bm.active, active, "prev should return to original");
    }

    #[test]
    fn test_visible_lines() {
        let mut buf = Buffer::new(0, BufferKind::Chat, Some("test@test.org".into()), "Test".into());
        buf.push("line 1".into());
        buf.push("line 2".into());
        buf.push("line 3".into());
        buf.push("line 4".into());

        let visible = buf.visible_lines(2);
        assert_eq!(visible.len(), 2);
        assert_eq!(visible[0], "line 3");
        assert_eq!(visible[1], "line 4");

        // Со скроллом
        buf.scroll = 2;
        let visible = buf.visible_lines(2);
        assert_eq!(visible.len(), 2);
        assert_eq!(visible[0], "line 1");
        assert_eq!(visible[1], "line 2");
    }

    #[test]
    fn test_total_unread() {
        let mut bm = BufferManager::new();
        let a = bm.add(BufferKind::Chat, Some("a@t.org".into()), "a".into());
        let b = bm.add(BufferKind::Chat, Some("b@t.org".into()), "b".into());
        bm.push_message(a, "msg".into());
        bm.push_message(b, "msg".into());
        assert_eq!(bm.total_unread(), 2);
    }

    #[test]
    fn test_push_message_to_active_no_unread() {
        let mut bm = BufferManager::new();
        // Status is active
        bm.push_message(0, "test".into());
        assert_eq!(bm.buffers[0].unread, 0);
    }

    #[test]
    fn test_focus_resets_unread() {
        let mut bm = BufferManager::new();
        let chat = bm.add(BufferKind::Chat, Some("x@t.org".into()), "x".into());
        bm.push_message(chat, "msg".into());
        assert_eq!(bm.buffers[chat].unread, 1);
        bm.activate(chat);
        assert_eq!(bm.buffers[chat].unread, 0);
    }
}
