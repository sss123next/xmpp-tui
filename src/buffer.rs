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
    /// Список PEP-букмарков (XEP-0402).
    Bookmarks,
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
    /// Смещение окна в **строках экрана** внутри строкового окна.
    ///
    /// `scroll` отмеряется строками буфера, а панель показывает строки
    /// переноса: сообщение в четыре строки на шаге прокрутки улетает из окна
    /// целиком. `cut` — сколько строк экрана отсекается снизу окна, то есть
    /// ход назад с точностью до строки терминала. Держится в пределах строки,
    /// которая нижняя в окне (`cut < строк(last)`), поэтому `scroll` остаётся
    /// честным для счётчика непрочитанного и заголовка, а `cut` лишь
    /// дополняет его до шага в одну строку экрана.
    pub cut: usize,
    /// Самая старая Unix-метка среди сообщений, пришедших из MAM (backfill).
    /// Используется как `end` в повторном MAM-запросе для пагинации «ещё
    /// раньше». None, если MAM-сообщений в буфере нет.
    pub oldest_stamp: Option<i64>,
    /// Курсор пагинации архива: `(timestamp, id)` самой старой строки,
    /// которую клиент уже видел в выдаче SQLite. Следующая страница
    /// читается строго до него (`History::before_cursor`), поэтому счёт
    /// не зависит от того, сколько служебных строк стоит в буфере.
    /// Сбрасывается вместе со строками (`clear_lines`).
    pub archive_cursor: Option<(i64, i64)>,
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
            cut: 0,
            oldest_stamp: None,
            archive_cursor: None,
            max_lines: MAX_BUFFER_LINES,
        }
    }

    /// Изменить лимит строк. Если текущее число строк больше нового лимита,
    /// самые старые сообщения отрезаются.
    pub fn set_max_lines(&mut self, n: usize) {
        let old = self.max_lines;
        self.max_lines = n;
        if n < old && self.messages.len() > n {
            self.drain_head(self.messages.len() - n);
            self.scroll = self.scroll.min(self.messages.len());
        }
    }

    /// Списать `n` самых старых строк, сохраняя параллельность `stamps`.
    ///
    /// `stamps` отстаёт от `messages`: системные строки (`[MAM] …`, `/whois`,
    /// ошибки) пишутся напрямую в `messages` минуя `push_stamped`, так что
    /// слепой `stamps.drain(..n)` выходит за границу и роняет процесс.
    fn drain_head(&mut self, n: usize) {
        let n = n.min(self.messages.len());
        self.messages.drain(..n);
        self.stamps.drain(..n.min(self.stamps.len()));
    }

    /// Дописать `None` в `stamps` до длины `messages`, чтобы индексы снова
    /// сошлись (вызывать перед вставкой, когда хвост мог нарасти строками
    /// без метки).
    fn align_stamps(&mut self) {
        while self.stamps.len() < self.messages.len() {
            self.stamps.push(None);
        }
    }

    /// Сбросить хвост, если буфер переполнен строками без метки.
    pub fn trim_to_max(&mut self) {
        if self.messages.len() > self.max_lines {
            self.drain_head(self.messages.len() - self.max_lines);
            self.clamp_scroll();
        }
    }

    /// Сдвинуть курсор пагинации архива на самую старую строку страницы.
    ///
    /// Курсор ходит только в сторону старого: страница могла прийти и из
    /// окна по минутам (`load_history_since`), и по `OFFSET`, и по самому
    /// курсору, а порядок этих вызовов никто не гарантирует. Ход назад
    /// означал бы, что часть архива покажется дважды.
    pub fn advance_archive_cursor(&mut self, oldest: Option<(i64, i64)>) {
        if let Some(pos) = oldest {
            if self.archive_cursor.is_none_or(|cur| pos < cur) {
                self.archive_cursor = Some(pos);
            }
        }
    }

    /// Системная строка, не приходящая из сети (уведомление команды, ошибка,
    /// служебный статус MAM). Не имеет метки времени и не участвует в дедупе
    /// архива, но обязана подчиняться `max_lines`.
    pub fn push_notice<S: Into<String>>(&mut self, line: S) {
        self.align_stamps();
        self.messages.push(line.into());
        self.stamps.push(None);
        self.trim_to_max();
    }

    /// Добавить сообщение в буфер.
    ///
    /// Непрочитанные считаются те строки, что не попали в окно: когда буфер
    /// отскроллирован от нового конца (`scroll` или досрочный `cut` внутри
    /// последней строки), приходящее снизу не видно, и оно должно попасть в
    /// счётчик — иначе «новых сообщений» не видно ровно в тот момент, когда
    /// человек листает историю.
    pub fn push(&mut self, line: String) {
        self.push_stamped(line, None);
    }

    /// Добавить сообщение с меткой времени (None = живое, Some(ts) = MAM).
    pub fn push_stamped(&mut self, line: String, stamp: Option<i64>) {
        self.align_stamps();
        self.stamps.push(stamp);
        self.messages.push(line);
        if self.messages.len() > self.max_lines {
            self.drain_head(self.messages.len() - self.max_lines);
            self.clamp_scroll();
        }
        if self.scrolled_back() {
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
    /// Оверфловом управляет caller (батчевый загрузчик делает один drain
    /// с головы после цикла).
    pub fn prepend_stamped(&mut self, line: String, stamp: Option<i64>) {
        self.align_stamps();
        self.stamps.insert(0, stamp);
        self.messages.insert(0, line);
        self.clamp_scroll();
    }

    /// Вставить сообщение с меткой на заданную позицию (по индексу сообщения).
    /// Используется для MAM-сообщений, когда точная позиция уже вычислена.
    /// Если `stamps` короче `messages` (рассинхрон — legacy или тесты),
    /// подравнивает `stamps` до длины `messages`.
    pub fn insert_at(&mut self, pos: usize, line: String, stamp: Option<i64>) {
        let pos = pos.min(self.messages.len());
        // Выравниваем stamps, если он отстаёт от messages.
        self.align_stamps();
        // Освобождаем место с головы ДО вставки, иначе drain после вставки
        // снёс бы только что положенное сообщение вместе с excess'ом (когда
        // вставка в начало — позиция 0 попадает в зону drain'а).
        let drained = if self.messages.len() >= self.max_lines {
            let excess = self.messages.len() + 1 - self.max_lines;
            self.drain_head(excess);
            excess
        } else {
            0
        };
        // Корректируем позицию: drain убрал drained элементов с головы.
        let pos = pos.saturating_sub(drained).min(self.messages.len());
        self.stamps.insert(pos, stamp);
        self.messages.insert(pos, line);
        self.clamp_scroll();
    }

    /// Найти позицию для вставки сообщения с заданной меткой, чтобы сохранить
    /// хронологический порядок. Все сообщения с `ts` <= `stamp` считаются
    /// старше. Строки без метки времени — уведомления и прочие in-band-строки
    /// — собственной хронологии не имеют и держатся хвоста: архивный ряд
    /// вставляется ПЕРЕД хвостовым блоком немаркированных строк. Раньше любое
    /// `None` просто пропускалось сканом, и строка, пришедшая для времени
    /// новее всех датированных, вставлялась после уведомлений — уведомление
    /// оказывалось прибитым к середине истории.
    /// Возвращает индекс, по которому надо вставить (0 = самое старое).
    pub fn find_insert_pos(&self, stamp: i64) -> usize {
        // Сканируем от начала (самые старые) — нашли first с timestamp > stamp.
        // Не выходим за границы stamps (может быть короче messages при
        // рассинхроне — legacy буферы без меток).
        let limit = self.stamps.len().min(self.messages.len());
        // Хвост без меток — то, что не пускаем выше архива.
        let mut tail = limit;
        while tail > 0 && self.stamps[tail - 1].is_none() {
            tail -= 1;
        }
        for i in 0..tail {
            if let Some(ts) = self.stamps[i] {
                if ts > stamp {
                    return i;
                }
            }
        }
        // Все датированные сообщения старше или равны — встаём перед
        // безметковым хвостом (живые сообщения и служебные строки пишутся без
        // stamps и держат низ экрана). Если хвост пуст — в самый конец.
        tail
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
        self.set_scroll_pos(scroll, 0);
    }

    /// Смещение окна строкой `scroll` и строками экрана `cut` под ним.
    ///
    /// Точный ход на строку терминала делает `scroll_chat` (см. `cut`); сюда
    /// приходят прыжки, у которых якорь — строка буфера: переход к результату
    /// поиска, `PageUp`/`PageDown`, `Home`. `cut` при этом обнуляется — окно
    /// встаёт ровно на границу сообщения.
    pub fn set_scroll_pos(&mut self, scroll: usize, cut: usize) {
        // Значение выше `len - 1` не имеет смысла: отсчёт идёт от нового
        // конца, и окно, отмеренное дальше первой строки, уезжает в пустоту
        // (`visible_window` даёт пустой диапазон — чат пустой там, где
        // сообщения есть). Клиент зовёт этот метод из колёсика мыши и из
        // поиска, где арифметика своя, поэтому порог режем здесь.
        self.scroll = scroll.min(self.messages.len().saturating_sub(1));
        self.cut = cut;
        if self.scroll == 0 && self.cut == 0 {
            self.unread = 0;
        }
    }

    /// Окно оторвано от нового конца (строкой или недобором внутри строки).
    pub fn scrolled_back(&self) -> bool {
        self.scroll > 0 || self.cut > 0
    }

    /// Поджать scroll под текущую длину буфера.
    /// Нужно после prepend'а или insert'а, когда messages.len() вырос,
    /// но scroll остался прежним и может указывать в никуда.
    pub fn clamp_scroll(&mut self) {
        self.scroll = self.scroll.min(self.messages.len().saturating_sub(1));
    }

    /// Прокрутить в самый низ (к новым сообщениям).
    pub fn scroll_to_bottom(&mut self) {
        self.set_scroll(0);
    }

    /// Прокрутить в самый верх строкового окна (к началу буфера).
    ///
    /// Точное начало *экрана* (чтобы панель была полна) считает
    /// `app::scroll::scroll_chat_top`: ему нужна геометрия переноса, которой
    /// у буфера нет.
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
        self.cut = 0;
        self.unread = 0;
        self.archive_cursor = None;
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
        self.buffers
            .iter()
            .position(|b| b.jid.as_deref() == Some(jid))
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
        if n <= 1 {
            return;
        }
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
        if n <= 1 {
            return;
        }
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
        if matches!(
            kind,
            BufferKind::Status | BufferKind::Roster | BufferKind::Debug
        ) {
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
                buf.align_stamps();
                if buf.messages.len() >= buf.max_lines {
                    let excess = buf.messages.len() + 1 - buf.max_lines;
                    buf.drain_head(excess);
                }
                let pos = pos.min(buf.messages.len());
                buf.stamps.insert(pos, None);
                buf.messages.insert(pos, line);
                buf.clamp_scroll();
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
        assert_eq!(
            def.len(),
            BufferManager::new().len(),
            "`Default` обязан совпадать с `new`"
        );
        assert!(
            !def.is_empty(),
            "менеджер пуст не бывает: `new` сеет Status и Roster"
        );
    }

    #[test]
    fn test_add_buffer() {
        let mut bm = BufferManager::new();
        let idx = bm.add(
            BufferKind::Chat,
            Some("user@example.org".into()),
            "user@example.org".into(),
        );
        assert_eq!(idx, 2);
        assert_eq!(bm.len(), 3);
        assert_eq!(bm.buffers[idx].jid.as_deref(), Some("user@example.org"));
    }

    #[test]
    fn test_find_by_jid() {
        let mut bm = BufferManager::new();
        bm.add(
            BufferKind::Chat,
            Some("alice@example.org".into()),
            "alice".into(),
        );
        bm.add(
            BufferKind::Chat,
            Some("bob@example.org".into()),
            "bob".into(),
        );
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
        assert_eq!(
            bm.buffers[again].kind,
            BufferKind::Muc,
            "чат не понижает комнату: tab bar потерял бы `#`"
        );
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
        let chat = bm.add(
            BufferKind::Chat,
            Some("buddy@test.org".into()),
            "buddy".into(),
        );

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
        let mut buf = Buffer::new(
            0,
            BufferKind::Chat,
            Some("test@test.org".into()),
            "Test".into(),
        );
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
        assert_eq!(
            bm.total_unread(),
            1,
            "открытый буфер в общий счётчик не идёт"
        );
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
        assert_eq!(
            bm.buffers[chat].unread, 1,
            "фоновый буфер: одна строка — одна единица"
        );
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
        assert_eq!(
            bm.total_unread(),
            7,
            "общий счётчик в строке состояния тоже не удваивается"
        );
    }

    /// Потолок строк на буфер: без него MUC с оживлённым трафиком или
    /// MAM-докачка за неделю отсутствия растут до конца жизни процесса.
    #[test]
    fn test_buffer_history_is_capped_and_scroll_stays_valid() {
        let mut buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        for i in 0..MAX_BUFFER_LINES + 250 {
            buf.push(format!("line {i}"));
        }
        assert_eq!(
            buf.messages.len(),
            MAX_BUFFER_LINES,
            "память буфера конечна"
        );
        assert_eq!(
            buf.messages.first().unwrap(),
            "line 250",
            "режется голова, не хвост"
        );
        assert_eq!(
            buf.messages.last().unwrap(),
            &format!("line {}", MAX_BUFFER_LINES + 249)
        );

        buf.scroll = MAX_BUFFER_LINES * 3;
        buf.push("ещё".into());
        assert!(
            buf.scroll <= buf.messages.len(),
            "scroll за начало рисует пустой чат"
        );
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
        assert_eq!(
            buf.visible_window(4),
            (0, 0),
            "за начало — пусто, без паники"
        );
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
        assert_eq!(
            bm.buffers[chat].unread, 1,
            "окно ещё не дошло до нового конца"
        );

        bm.buffers[chat].set_scroll(0);
        assert_eq!(
            bm.buffers[chat].unread, 0,
            "окно на новом конце — читать нечего"
        );
    }

    // ===================================================================
    // find_insert_pos — граничные случаи
    // ===================================================================

    #[test]
    fn test_find_insert_pos_duplicate_stamps() {
        let mut buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        // stamps: [10, 10, 20, 20]
        for &ts in &[10i64, 10, 20, 20] {
            let pos = buf.find_insert_pos(ts);
            buf.insert_at(pos, format!("msg {ts}"), Some(ts));
        }
        assert_eq!(
            buf.stamps.iter().filter_map(|s| *s).collect::<Vec<_>>(),
            vec![10, 10, 20, 20]
        );
        // Вставка 15 — между последним 10 и первым 20
        let pos = buf.find_insert_pos(15);
        assert_eq!(pos, 2, "15 must land at index 2 (after both 10s)");
        buf.insert_at(pos, "msg 15".into(), Some(15));
        assert_eq!(
            buf.stamps.iter().filter_map(|s| *s).collect::<Vec<_>>(),
            vec![10, 10, 15, 20, 20]
        );
    }

    #[test]
    fn test_find_insert_pos_none_at_front() {
        let mut buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        // Живое сообщение без stamp — оно должно быть в конце (самое новое)
        buf.push("live".into());
        assert_eq!(buf.stamps, vec![None]);
        // MAM с любым ts вставляется ПЕРЕД живым
        assert_eq!(buf.find_insert_pos(99999), 0);
        assert_eq!(buf.find_insert_pos(0), 0);
        assert_eq!(buf.find_insert_pos(-99999), 0);
    }

    #[test]
    fn test_find_insert_pos_extreme_values() {
        let mut buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        // i64::MIN — на место самого старого
        let pos = buf.find_insert_pos(i64::MIN);
        buf.insert_at(pos, "min".into(), Some(i64::MIN));
        assert_eq!(buf.stamps[0], Some(i64::MIN));
        // i64::MAX — в самый конец среди штампованных
        let pos = buf.find_insert_pos(i64::MAX);
        buf.insert_at(pos, "max".into(), Some(i64::MAX));
        assert_eq!(*buf.stamps.last().unwrap(), Some(i64::MAX));
    }

    #[test]
    fn test_find_insert_pos_stamps_shorter_than_messages() {
        let mut buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        // Рассинхрон: messages длиннее stamps (старый буфер без меток)
        buf.messages.push("legacy".into());
        buf.messages.push("live".into());
        // stamps = [] (пусто), messages = 2
        // find_insert_pos не должен паниковать при limit = stamps.len().min(messages.len()) = 0
        let pos = buf.find_insert_pos(100);
        assert_eq!(pos, 0, "empty stamps → insert at 0");
    }

    // ===================================================================
    // insert_at — границы
    // ===================================================================

    #[test]
    fn test_insert_at_boundary_positions() {
        let mut buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        buf.push("a".into());
        buf.push("b".into()); // stamps = [None, None]
                              // pos = 0 (перед всеми)
        buf.insert_at(0, "front".into(), Some(1));
        assert_eq!(buf.messages[0], "front");
        assert_eq!(buf.stamps[0], Some(1));
        // pos = len (в конец)
        buf.insert_at(buf.messages.len(), "end".into(), Some(2));
        assert_eq!(*buf.messages.last().unwrap(), "end");
        assert_eq!(*buf.stamps.last().unwrap(), Some(2));
        // pos > len — эквивалент push (должен быть len, не паниковать)
        buf.insert_at(9999, "far".into(), Some(3));
        assert_eq!(*buf.messages.last().unwrap(), "far");
    }

    // ===================================================================
    // prepend_stamped — пачки и порядок
    // ===================================================================

    #[test]
    fn test_prepend_stamped_bulk_order() {
        let mut buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        buf.set_max_lines(100);
        // prepend 50 сообщений с возрастающими timestamp
        for i in 0..50 {
            buf.prepend_stamped(format!("pre {i}"), Some(i));
        }
        // После prepend: самое новое (i=49) — на позиции 0
        assert_eq!(buf.messages[0], "pre 49");
        assert_eq!(buf.stamps[0], Some(49));
        assert_eq!(*buf.messages.last().unwrap(), "pre 0");
        assert_eq!(*buf.stamps.last().unwrap(), Some(0));
        // Хронология убывающая — prepend кладёт в обратном порядке
        for i in 1..50 {
            let prev_ts = buf.stamps[i - 1].unwrap();
            let curr_ts = buf.stamps[i].unwrap();
            assert!(
                prev_ts >= curr_ts,
                "prepend gives descending order: {} < {} at idx {}",
                prev_ts,
                curr_ts,
                i
            );
        }
    }

    #[test]
    fn test_prepend_overflow_preserves_newest() {
        let mut buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        buf.set_max_lines(10);
        // prepend_stamped не управляет оверфловом — все 25 вставляются.
        for i in 0..25 {
            buf.prepend_stamped(format!("pre {i}"), Some(i));
        }
        assert_eq!(buf.messages.len(), 25);
        // Порядок: последний prepend (24) на позиции 0
        assert_eq!(buf.messages[0], "pre 24");
        assert_eq!(*buf.messages.last().unwrap(), "pre 0");
    }

    // ===================================================================
    // set_max_lines — порезка существующего буфера
    // ===================================================================

    #[test]
    fn test_set_max_lines_shrinks_buffer() {
        let mut buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        for i in 0..50 {
            buf.push(format!("line {i}"));
        }
        assert_eq!(buf.messages.len(), 50);
        // Уменьшаем до 10 — должны остаться последние 10
        buf.set_max_lines(10);
        assert_eq!(buf.messages.len(), 10);
        assert_eq!(buf.messages[0], "line 40");
        assert_eq!(*buf.messages.last().unwrap(), "line 49");
    }

    #[test]
    fn test_set_max_lines_expand() {
        let mut buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        buf.set_max_lines(10);
        for i in 0..10 {
            buf.push(format!("line {i}"));
        }
        // Расширение не должно резать
        buf.set_max_lines(100);
        assert_eq!(buf.messages.len(), 10);
    }

    // ===================================================================
    // clear_lines + переиспользование
    // ===================================================================

    #[test]
    fn test_clear_lines_reset() {
        let mut buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        buf.push("a".into());
        buf.push("b".into());
        buf.stamps = vec![Some(1), Some(2)];
        buf.scroll = 3;
        buf.unread = 5;

        buf.clear_lines();
        assert!(buf.messages.is_empty());
        assert!(buf.stamps.is_empty());
        assert_eq!(buf.scroll, 0);
        assert_eq!(buf.unread, 0);

        // После clear можно снова использовать
        buf.push("new".into());
        assert_eq!(buf.messages.len(), 1);
        assert_eq!(buf.messages[0], "new");
    }

    // ===================================================================
    // Смешанные операции: push + prepend + insert_at
    // ===================================================================

    #[test]
    fn test_mixed_push_prepend_insert_at() {
        let mut buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        buf.set_max_lines(20);

        // 1. Push 5 живых
        for i in 0..5 {
            buf.push(format!("live {i}"));
        }
        assert_eq!(buf.messages.len(), 5);

        // 2. Prepend 5 MAM-старых
        for i in 0..5 {
            buf.prepend_stamped(format!("mam_old {i}"), Some(100 + i));
        }
        // После prepend: mam_old 4, mam_old 3, ..., mam_old 0, live 0, live 1, ..., live 4
        assert_eq!(buf.messages.len(), 10);
        assert!(
            buf.messages[0].contains("mam_old 4"),
            "newest prepend at front"
        );
        assert!(
            buf.messages[5].contains("live 0"),
            "live after all prepends"
        );

        // 3. InsertAt MAM-свежих между mam_old и live
        // mam_old имеют stamp 100-104, живые — None
        // find_insert_pos(105) найдёт первую None (live 0) на позиции 5
        let pos = buf.find_insert_pos(105);
        assert_eq!(pos, 5);
        buf.insert_at(pos, "mam_new 0".into(), Some(105));
        assert_eq!(buf.messages.len(), 11);
        assert_eq!(buf.messages[5], "mam_new 0");

        // 4. InsertAt ещё одного в начало
        buf.insert_at(0, "very_old".into(), Some(50));
        assert_eq!(buf.messages[0], "very_old");

        // 5. Scroll не сломался после всех вставок
        buf.clamp_scroll();
        assert!(buf.scroll <= buf.messages.len());
    }

    // ===================================================================
    // overflow со смешанными stamp
    // ===================================================================

    #[test]
    fn test_max_lines_mixed_overflow() {
        let mut buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        buf.set_max_lines(10);

        // Push 8 живых (заполняем почти под завязку)
        for i in 0..8 {
            buf.push(format!("live {i}"));
        }
        assert_eq!(buf.messages.len(), 8);

        // InsertAt 5 MAM с timestamp 100-104.
        // find_insert_pos идёт с начала, находит None (живые) и вставляет перед ним.
        // Каждый MAM вставляется в позицию 0..i, перед живыми.
        // После 5 вставок: messages = [mam_0..4, live_0..7] = 13 > max_lines=10
        // overflow drain(..3): уносятся первые 3 (mam_0, mam_1, mam_2)
        // Итого: [mam_3, mam_4, live_0..7] = 10 шт.
        let mut expected: Vec<String> = (3..5).map(|i| format!("mam {i}")).collect();
        expected.extend((0..8).map(|i| format!("live {i}")));
        expected.drain(..3); // overflow отрезает 3 — получаем 10

        for i in 0..5 {
            let pos = buf.find_insert_pos(100 + i);
            buf.insert_at(pos, format!("mam {i}"), Some(100 + i));
        }
        assert_eq!(buf.messages.len(), 10);

        // Первые 3 MAM (0,1,2) drain'улись — они вставлялись первыми и оказались
        // в голове вектора. MAM 3,4 и все живые выжили.
        assert!(
            !buf.messages.iter().any(|m| m.contains("mam 0")),
            "mam 0 drained (at front)"
        );
        assert!(
            !buf.messages.iter().any(|m| m.contains("mam 1")),
            "mam 1 drained"
        );
        assert!(
            !buf.messages.iter().any(|m| m.contains("mam 2")),
            "mam 2 drained"
        );
        assert!(
            buf.messages.iter().any(|m| m.contains("mam 3")),
            "mam 3 survives"
        );
        assert!(
            buf.messages.iter().any(|m| m.contains("mam 4")),
            "mam 4 survives"
        );
        // Все live выжили — они в хвосте, drain режет голову
        for i in 0..8 {
            assert!(
                buf.messages
                    .iter()
                    .any(|m| m.contains(&format!("live {i}"))),
                "live {i} survives (in tail)"
            );
        }
    }

    // ===================================================================
    // Превышение max_lines через prepend_stamped после push
    // ===================================================================

    #[test]
    fn test_prepend_after_push_overflow() {
        let mut buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        buf.set_max_lines(5);

        // Push 3
        for i in 0..3 {
            buf.push(format!("live {i}"));
        }
        // Prepend 4 — prepend_stamped не управляет оверфловом, все 7 выживают
        for i in 0..4 {
            buf.prepend_stamped(format!("pre {i}"), Some(i));
        }
        assert_eq!(buf.messages.len(), 7);
        // Все сообщения на месте
        assert!(buf.messages.iter().any(|m| m.contains("pre 3")));
        assert!(buf.messages.iter().any(|m| m.contains("live 2")));
    }

    // ===================================================================
    // find_insert_pos — граничные случаи (из tests.rs)
    // ===================================================================

    #[test]
    fn test_find_insert_pos_empty_buffer() {
        let buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        assert_eq!(buf.messages.len(), 0);
        assert_eq!(buf.stamps.len(), 0);
        assert_eq!(buf.find_insert_pos(100), 0);
    }

    #[test]
    fn test_find_insert_pos_single_element() {
        let mut buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        buf.push_stamped("first".into(), Some(100));
        assert_eq!(buf.messages.len(), 1);
        assert_eq!(buf.find_insert_pos(50), 0);
        assert_eq!(buf.find_insert_pos(100), 1);
        assert_eq!(buf.find_insert_pos(150), 1);
    }

    #[test]
    fn test_find_insert_pos_all_none_stamps() {
        let mut buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        buf.push("live1".into());
        buf.push("live2".into());
        assert_eq!(buf.find_insert_pos(999), 0);
        assert_eq!(buf.find_insert_pos(0), 0);
    }

    #[test]
    fn test_find_insert_pos_mixed_stamps() {
        let mut buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        buf.push_stamped("old".into(), Some(100));
        buf.push_stamped("mid".into(), Some(200));
        buf.push("live".into());
        assert_eq!(buf.find_insert_pos(50), 0);
        assert_eq!(buf.find_insert_pos(100), 1);
        assert_eq!(buf.find_insert_pos(150), 1);
        assert_eq!(buf.find_insert_pos(200), 2);
        assert_eq!(buf.find_insert_pos(999), 2);
    }

    #[test]
    fn test_insert_at_with_shorter_stamps() {
        let mut buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        buf.messages.push("A".into());
        buf.messages.push("B".into());
        buf.messages.push("C".into());
        buf.stamps.push(Some(100));

        let pos = buf.find_insert_pos(50);
        assert_eq!(pos, 0);
        buf.insert_at(pos, "Z".into(), Some(50));
        assert_eq!(buf.messages.len(), 4);
        assert_eq!(buf.messages[0], "Z");
        assert_eq!(buf.stamps[0], Some(50));

        let pos2 = buf.find_insert_pos(999);
        assert_eq!(pos2, 2);
        buf.insert_at(pos2, "Y".into(), Some(999));
        assert_eq!(buf.messages.len(), 5);
        assert_eq!(buf.messages[2], "Y");
        assert_eq!(buf.stamps[2], Some(999));
        for i in 3..buf.messages.len() {
            assert!(buf.stamps[i].is_none(), "stamp at {i} must be None, got {:?}", buf.stamps[i]);
        }
    }

    #[test]
    fn test_find_insert_pos_after_all_none() {
        let mut buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        buf.push("first".into());
        buf.push("second".into());

        assert_eq!(buf.find_insert_pos(0), 0);
        assert_eq!(buf.find_insert_pos(i64::MAX), 0);

        buf.insert_at(0, "stamped".into(), Some(500));
        assert_eq!(buf.messages[0], "stamped");
        assert_eq!(buf.find_insert_pos(1000), 1);
    }

    // ===================================================================
    // max_lines + drain (из tests.rs)
    // ===================================================================

    #[test]
    fn test_max_lines_overflow_with_mam_inserts() {
        let mut buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        buf.set_max_lines(10);

        for ts in 0i64..20 {
            buf.insert_at(buf.find_insert_pos(ts), format!("mam {ts}"), Some(ts));
        }
        assert_eq!(buf.messages.len(), 10, "max_lines=10 → 10 messages");
        let stamps: Vec<i64> = buf.stamps.iter().filter_map(|s| *s).collect();
        assert_eq!(*stamps.first().unwrap(), 10, "first stamp = 10");
        assert_eq!(*stamps.last().unwrap(), 19, "last stamp = 19");
        assert!(buf.messages[0].contains("mam 10"), "first msg = 'mam 10': {}", buf.messages[0]);
    }

    #[test]
    fn test_max_lines_interleaved_push_and_insert() {
        let mut buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        buf.set_max_lines(20);

        for i in 0..15 {
            buf.push(format!("live {}", i));
            buf.insert_at(
                buf.find_insert_pos(i as i64 * 10),
                format!("mam {}", i),
                Some(i as i64 * 10),
            );
        }
        assert_eq!(buf.messages.len(), 20, "max_lines=20 → 20 survived");

        let last_some = buf.stamps.iter().rposition(|s| s.is_some());
        if let Some(idx) = last_some {
            for j in (idx + 1)..buf.messages.len() {
                assert!(
                    buf.stamps[j].is_none(),
                    "after last Some stamp must be None at {j}, got {:?}",
                    buf.stamps[j]
                );
            }
        }
    }

    #[test]
    fn test_max_lines_prepend_overflow() {
        let mut buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        buf.set_max_lines(5);
        // prepend_stamped не управляет оверфловом — все 10 вставляются.
        for i in 0..10 {
            buf.prepend_stamped(format!("pre {i}"), Some(i as i64));
        }
        assert_eq!(buf.messages.len(), 10);
        assert!(buf.messages.iter().any(|m| m.contains("pre 9")), "pre 9 must survive: {:?}", buf.messages);
        assert!(buf.messages.iter().any(|m| m.contains("pre 0")), "pre 0 must survive: {:?}", buf.messages);
    }
}
