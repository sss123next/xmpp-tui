//! Система буферов — Tab bar, unread/hotlist, навигация.
//!
//! Вдохновлено weechat: каждый буфер — это чат/канал/специальное окно.
//! Tab bar отображает их в верхней строке с unread-счётчиками.

/// Сколько строк держит один буфер в памяти.
///
/// История на диске (SQLite) растёт по своим правилам, а `Vec` рантайма обязан
/// быть конечным: без потолка оживлённая MUC-комната или MAM-докачка за неделю
/// отсутствия утаскивают процесс в своп и в конец в OOM. Отрезанное от головы не
/// пропало: строки лежат в истории и достаются `/search` — его результаты
/// приходят в отдельный search-буфер. Обратно в этот буфер их не вернуть:
/// `/history` не реализован (README), а `History::recent` не зовёт никто.
pub const MAX_BUFFER_LINES: usize = 2000;

/// Минимальный лимит строк в буфере. Используется как нижняя граница для
/// `UiConfig::max_buffer_lines` — чтобы конфиг не мог случайно выставить 0 и
/// потерять все сообщения.
const MIN_BUFFER_LINES: usize = 100;

/// Тип буфера.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BufferKind {
    /// Обычный чат 1-на-1.
    Chat,
    /// MUC-комната.
    Muc,
    /// Специальный буфер «Roster». Сам список контактов рисует боковая панель
    /// (`App::roster` в `src/tui.rs`), в буфер не пишет никто: вкладка есть,
    /// строк в ней нет.
    Roster,
    /// Специальный буфер: системные сообщения (статус, ошибки).
    Status,
    /// Специальный буфер под отладочный вывод станций. Ни один код его не
    /// заводит — `/rawxml` не реализован, поэтому иконка `⚙` и skip-фильтр
    /// таб-бара недостижимы: это место под команду, а не сама команда.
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
    /// Unix-метки сообщений в том же порядке, что messages.
    /// `None` — живое сообщение (без stamp), `Some(ts)` — MAM/Carbon.
    pub stamps: Vec<Option<i64>>,
    /// Количество непрочитанных (с момента последнего фокуса).
    pub unread: usize,
    /// Смещение скролла (0 = низ, т.е. последние сообщения).
    pub scroll: usize,
    /// Самая старая Unix-метка среди сообщений, пришедших из MAM (backfill).
    /// Используется как `end` в повторном MAM-запросе для пагинации «ещё
    /// раньше». None, если MAM-сообщений в буфере нет.
    pub oldest_stamp: Option<i64>,
    /// Максимум строк в буфере (из конфига, по умолч. 2000).
    pub max_lines: usize,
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
            stamps: Vec::new(),
            unread: 0,
            scroll: 0,
            oldest_stamp: None,
            max_lines: MAX_BUFFER_LINES,
        }
    }

    /// Изменить лимит строк. Если текущее число строк больше нового лимита,
    /// самые старые сообщения отрезаются.
    pub fn set_max_lines(&mut self, n: usize) {
        let old = self.max_lines;
        self.max_lines = n;
        if n < old && self.messages.len() > n {
            let excess = self.messages.len() - n;
            self.messages.drain(..excess);
            self.stamps.drain(..excess);
            self.scroll = self.scroll.min(self.messages.len());
        }
    }

    /// Добавить сообщение в буфер.
    ///
    /// Непрочитанные считаются те строки, что не попали в окно: когда буфер
    /// отскроллирован от нового конца (`scroll > 0`), приходящее снизу не
    /// видно, и оно должно попасть в счётчик — иначе «новых сообщений» не
    /// видно ровно в тот момент, когда человек листает историю.
    pub fn push(&mut self, line: String) {
        self.push_stamped(line, None);
    }

    /// Добавить сообщение с меткой времени (None = живое, Some(ts) = MAM).
    pub fn push_stamped(&mut self, line: String, stamp: Option<i64>) {
        while self.stamps.len() < self.messages.len() {
            self.stamps.push(None);
        }
        self.stamps.push(stamp);
        self.messages.push(line);
        if self.messages.len() > self.max_lines {
            let excess = self.messages.len() - self.max_lines;
            self.messages.drain(..excess);
            self.stamps.drain(..excess);
            // `scroll` — расстояние от нового конца, поэтому порезка головы его
            // не меняет; но выпустить окно за оставшийся начало нельзя.
            self.scroll = self.scroll.min(self.messages.len());
        }
        if self.scroll > 0 {
            self.unread += 1;
        }
    }

    /// Вставить строку в начало буфера (для MAM-пагинации «ещё раньше»).
    /// Не меняет `unread` и `scroll`: подгружаются старые строки, а не новые.
    /// Если буфер переполнен, отрезается от самого старого края (начала).
    pub fn prepend(&mut self, line: String) {
        self.prepend_stamped(line, None);
    }

    /// Вставить строку с меткой в начало.
    pub fn prepend_stamped(&mut self, line: String, stamp: Option<i64>) {
        self.stamps.insert(0, stamp);
        self.messages.insert(0, line);
        if self.messages.len() > self.max_lines {
            // После prepend самые новые — в начале, старые — в конце.
            // truncate оставляет первые max_lines (новые), отрезая хвост (старые).
            self.messages.truncate(self.max_lines);
            self.stamps.truncate(self.max_lines);
            // Новый конец не сдвинулся, scroll не меняется.
        }
    }

    /// Вставить сообщение с меткой на заданную позицию (по индексу сообщения).
    /// Используется для MAM-сообщений, когда точная позиция уже вычислена.
    /// Если `stamps` короче `messages` (рассинхрон — legacy или тесты),
    /// подравнивает `stamps` до длины `messages`.
    pub fn insert_at(&mut self, pos: usize, line: String, stamp: Option<i64>) {
        let pos = pos.min(self.messages.len());
        // Выравниваем stamps, если он отстаёт от messages (старые буферы без
        // stamp-меток, тесты). Иначе stamps.insert(pos) паникует при pos > len.
        while self.stamps.len() < self.messages.len() {
            self.stamps.push(None);
        }
        self.stamps.insert(pos, stamp);
        self.messages.insert(pos, line);
        if self.messages.len() > self.max_lines {
            let excess = self.messages.len() - self.max_lines;
            self.messages.drain(..excess);
            self.stamps.drain(..excess);
        }
    }

    /// Найти позицию для вставки сообщения с заданной меткой, чтобы сохранить
    /// хронологический порядок. Все сообщения с `ts` <= `stamp` считаются
    /// старше. Сообщения с `None` (живые) считаются новее любых MAM.
    /// Возвращает индекс, по которому надо вставить (0 = самое старое).
    pub fn find_insert_pos(&self, stamp: i64) -> usize {
        // Сканируем от начала (самые старые) — нашли first с timestamp > stamp.
        // Не выходим за границы stamps (может быть короче messages при
        // рассинхроне — legacy буферы без меток).
        let limit = self.stamps.len().min(self.messages.len());
        for i in 0..limit {
            match self.stamps[i] {
                // Живое сообщение — оно новее любого MAM, вставляем перед ним.
                None => return i,
                Some(ts) if ts > stamp => return i,
                _ => {}
            }
        }
        // Все штампованные сообщения старше или равны — вставляем перед
        // первым не-штампованным (системные строки вроде «→ Target set…»,
        // которые пишутся напрямую в messages без stamps). Если таких нет —
        // в самый конец.
        self.stamps.len()
    }

    /// Установить смещение окна.
    ///
    /// `unread` — это строки **ниже** окна (`push`), поэтому у окна, дошедшего
    /// до нового конца, непрочитанного быть не может: вниз от прежнего положения
    /// `scroll` не прыгают, и по дороге к концу все засчитанные строки уже
    /// стояли на экране. Раньше это правило знало только `focus`, и вкладка,
    /// на которую человек вернулся колесом мыши, продолжала носить бейдж
    /// реплик, которые он как раз дочитал, — а `Alt+N` в режиме «только с
    /// unread» звал обратно в буфер, где читать нечего.
    pub fn set_scroll(&mut self, scroll: usize) {
        self.scroll = scroll;
        if scroll == 0 {
            self.unread = 0;
        }
    }

    /// Поджать scroll под текущую длину буфера.
    /// Нужно после prepend'а или insert'а, когда messages.len() вырос,
    /// но scroll остался прежним и может указывать в никуда.
    pub fn clamp_scroll(&mut self) {
        if self.scroll > self.messages.len() {
            self.scroll = self.messages.len();
        }
    }

    /// Прокрутить в самый низ (к новым сообщениям).
    pub fn scroll_to_bottom(&mut self) {
        self.set_scroll(0);
    }

    /// Прокрутить в самый верх (к началу буфера).
    pub fn scroll_to_top(&mut self) {
        let top = self.messages.len().saturating_sub(1);
        self.set_scroll(top);
    }

    /// Выбросить все строки буфера.
    ///
    /// `scroll` и `unread` вычислены по этим строкам, поэтому уходят вместе с
    /// ними: окно, отмеренное от несуществующего конца, рисует пустой экран
    /// там, где только что появились результаты, а счётчик зовёт на строки,
    /// которых больше нет. Разводить эти три поля по разным местам — значит
    /// чинить одно и ломать другое: до этого `/clear` сбрасывал всё, `/search` —
    /// только строки с окном, а путь через управляющий сокет не сбрасывал ничего.
    pub fn clear_lines(&mut self) {
        self.messages.clear();
        self.stamps.clear();
        self.scroll = 0;
        self.unread = 0;
    }

    /// Окно видимых сообщений `[start, end)` при текущем `scroll`.
    ///
    /// Единственный источник правды для рендера чата и хит-теста мыши: две
    /// копии этой арифметики означают клик не в то сообщение и «пустой чат»
    /// там, где сообщения ещё есть.
    pub fn visible_window(&self, height: usize) -> (usize, usize) {
        let end = self.messages.len().saturating_sub(self.scroll);
        (end.saturating_sub(height), end)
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
    /// Лимит строк для новых буферов (может быть изменён после создания).
    pub max_lines: usize,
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
            max_lines: MAX_BUFFER_LINES,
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
        let mut buf = Buffer::new(id, kind, jid, title);
        buf.max_lines = self.max_lines;
        self.buffers.push(buf);
        idx
    }

    /// Установить лимит строк для всех существующих и новых буферов.
    pub fn set_max_lines(&mut self, n: usize) {
        let n = n.max(MIN_BUFFER_LINES);
        self.max_lines = n;
        for buf in &mut self.buffers {
            buf.set_max_lines(n);
        }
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

    /// Получить общее количество unread во всех буферах, кроме активного.
    ///
    /// Активный не считается: его строки перед глазами, а те, что ушли за
    /// верх окна, видны счётчиком на самой вкладке.
    pub fn total_unread(&self) -> usize {
        self.buffers
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != self.active)
            .map(|(_, b)| b.unread)
            .sum()
    }

    /// Удалить буфер по индексу. Status, Roster и Debug не удаляются.
    /// Возвращает true, если буфер был удалён, false если удаление запрещено.
    pub fn remove(&mut self, idx: usize) -> bool {
        if idx >= self.buffers.len() {
            return false;
        }
        // Запрещаем удаление системных буферов
        let kind = self.buffers[idx].kind;
        if matches!(kind, BufferKind::Status | BufferKind::Roster | BufferKind::Debug) {
            return false;
        }
        self.buffers.remove(idx);
        // Корректируем active
        if self.active >= self.buffers.len() {
            self.active = self.buffers.len().saturating_sub(1);
        } else if idx < self.active {
            self.active -= 1;
        }
        true
    }

    /// Добавить сообщение в буфер по индексу. Если буфер не активен — увеличивает unread.
    pub fn push_message(&mut self, idx: usize, line: String) {
        if let Some(buf) = self.buffers.get_mut(idx) {
            // Через `Buffer::push`: только там и потолок длины, и счётчик для
            // отскроллированного окна. Запись прямо в `messages` миновала оба.
            //
            // Единица принадлежит строке, а не владельцу: `push` уже посчитал
            // её, если она пришла ниже окна. Фоновый буфер, в котором остались
            // `scroll`, весь лежит ниже окна, поэтому менеджер добавляет
            // единицу только когда `push` не добавил — иначе такая комната
            // получала «2 новых» на одну реплику.
            let counted_by_push = buf.scroll > 0;
            buf.push(line);
            if idx != self.active && !counted_by_push {
                buf.unread += 1;
            }
        }
    }

    /// Вставить сообщение в начало буфера (MAM-пагинация). Не увеличивает unread.
    pub fn prepend_message(&mut self, idx: usize, line: String) {
        if let Some(buf) = self.buffers.get_mut(idx) {
            buf.prepend(line);
        }
    }

    /// Вставить сообщение на указанную позицию от начала буфера (MAM-пагинация).
    /// Позиция считается от начала буфера; `0` — перед всеми существующими.
    /// Используется для поддержания хронологического порядка при вставке
    /// архивированных сообщений, которые приходят oldest-first по одному:
    /// каждое следующее ставится следом за предыдущим.
    pub fn prepend_message_at(&mut self, idx: usize, line: String, pos: usize) {
        if let Some(buf) = self.buffers.get_mut(idx) {
            if pos >= buf.messages.len() {
                buf.push_stamped(line, None);
            } else {
                buf.stamps.insert(pos, None);
                buf.messages.insert(pos, line);
            }
            if buf.messages.len() > buf.max_lines {
                let excess = buf.messages.len() - buf.max_lines;
                buf.messages.drain(..excess);
                buf.stamps.drain(..excess);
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
    fn test_visible_window() {
        let mut buf = Buffer::new(0, BufferKind::Chat, Some("test@test.org".into()), "Test".into());
        buf.push("line 1".into());
        buf.push("line 2".into());
        buf.push("line 3".into());
        buf.push("line 4".into());

        let w = buf.visible_window(2);
        let visible = &buf.messages[w.0..w.1];
        assert_eq!(visible.len(), 2);
        assert_eq!(visible[0], "line 3");
        assert_eq!(visible[1], "line 4");

        // Со скроллом
        buf.scroll = 2;
        let w = buf.visible_window(2);
        let visible = &buf.messages[w.0..w.1];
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

    /// Буфер открыт, но окно отскроллировано от нового конца — пришедшие
    /// строки в окне не видны, значит они непрочитанные. `push_message` писал
    /// в `messages` напрямую, минуя `Buffer::push`, и это правило в приложении
    /// не работало никогда: счётчик «новых, пока листаешь» не появлялся.
    #[test]
    fn test_push_message_marks_unread_while_scrolled_back() {
        let mut bm = BufferManager::new();
        let chat = bm.get_or_create_chat("a@t.org");
        bm.activate(chat);
        for i in 0..10 {
            bm.push_message(chat, format!("l{i}"));
        }
        assert_eq!(bm.buffers[chat].unread, 0, "на новом конце всё прочитано");
        bm.buffers[chat].scroll = 4;
        bm.push_message(chat, "пришло, пока смотрели историю".into());
        assert_eq!(bm.buffers[chat].unread, 1, "строки ниже окна не видны");
    }

    /// Общий счётчик в строке состояния не должен считать то, что и так
    /// открыто перед глазами (doc-комментарий обещал это всегда, код — нет).
    #[test]
    fn test_total_unread_excludes_the_active_buffer() {
        let mut bm = BufferManager::new();
        let chat = bm.get_or_create_chat("a@t.org");
        bm.activate(chat);
        bm.push_message(chat, "l0".into());
        bm.buffers[chat].scroll = 1;
        bm.push_message(chat, "l1".into());
        assert_eq!(bm.buffers[chat].unread, 1, "на вкладке видно");
        bm.push_message(1, "в ростер".into());
        assert_eq!(bm.total_unread(), 1, "открытый буфер в общий счётчик не идёт");
    }

    /// Одна приходящая строка — одна единица unread. Счётчик имеют два
    /// владельца (`Buffer::push` для строк ниже окна и `push_message` для
    /// фонового буфера), и для комнаты, которую отскроллили и не вернули,
    /// срабатывают оба: вкладка показывала «2 новых» на одну реплику.
    #[test]
    fn test_a_background_line_bumps_unread_exactly_once() {
        let mut bm = BufferManager::new();
        let chat = bm.get_or_create_chat("a@t.org");
        // Активен Status (индекс 0), чат работает в фоне.
        bm.push_message(chat, "первая".into());
        assert_eq!(bm.buffers[chat].unread, 1, "фоновый буфер: одна строка — одна единица");
        for i in 0..5 {
            bm.push_message(chat, format!("l{i}"));
        }
        assert_eq!(bm.buffers[chat].unread, 6, "и дальше по одной за строку");

        // Листаем историю комнаты и уходим на другой буфер: scroll остаётся.
        bm.buffers[chat].scroll = 3;
        bm.push_message(chat, "пришло в фоне".into());
        assert_eq!(
            bm.buffers[chat].unread, 7,
            "строка ниже окна уже посчитана — вторая единица неоткуда взяться"
        );
        assert_eq!(bm.total_unread(), 7, "общий счётчик в строке состояния тоже не удваивается");
    }

    /// Потолок строк на буфер: без него MUC с оживлённым трафиком или
    /// MAM-докачка за неделю отсутствия растут до конца жизни процесса.
    #[test]
    fn test_buffer_history_is_capped_and_scroll_stays_valid() {
        let mut buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        for i in 0..MAX_BUFFER_LINES + 250 {
            buf.push(format!("line {i}"));
        }
        assert_eq!(buf.messages.len(), MAX_BUFFER_LINES, "память буфера конечна");
        assert_eq!(buf.messages.first().unwrap(), "line 250", "режется голова, не хвост");
        assert_eq!(buf.messages.last().unwrap(), &format!("line {}", MAX_BUFFER_LINES + 249));

        buf.scroll = MAX_BUFFER_LINES * 3;
        buf.push("ещё".into());
        assert!(buf.scroll <= buf.messages.len(), "scroll за начало рисует пустой чат");
    }

    /// Окно — одна функция для рендера и хит-теста мыши; две копии арифметики
    /// означали бы клик не в то сообщение.
    #[test]
    fn test_visible_window_agrees_with_lines_and_clamps() {
        let mut buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        for i in 0..10 {
            buf.push(format!("l{i}"));
        }
        assert_eq!(buf.visible_window(4), (6, 10));
        buf.scroll = 99;
        assert_eq!(buf.visible_window(4), (0, 0), "за начало — пусто, без паники");
    }

    /// `unread` определён как «строки ниже окна», и `set_scroll` — единственная
    /// дверь, которая знает вторую половину правила: окно дошло до нового конца,
    /// считать больше нечего. Промежуточное положение гасить счётчик не имеет
    /// права — снизу ещё остались невидимые строки.
    #[test]
    fn test_reaching_the_new_end_consumes_the_unread_lines() {
        let mut bm = BufferManager::new();
        let chat = bm.get_or_create_chat("c@example.org");
        bm.activate(chat);
        for i in 0..20 {
            bm.push_message(chat, format!("l{i}"));
        }
        bm.buffers[chat].set_scroll(4);
        bm.push_message(chat, "below the window".into());
        assert_eq!(bm.buffers[chat].unread, 1, "строка осталась ниже окна");

        bm.buffers[chat].set_scroll(2);
        assert_eq!(bm.buffers[chat].unread, 1, "окно ещё не дошло до нового конца");

        bm.buffers[chat].set_scroll(0);
        assert_eq!(bm.buffers[chat].unread, 0, "окно на новом конце — читать нечего");
    }
}
