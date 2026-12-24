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

/// Во сколько раз буфер вправе разрастись сверх `max_lines`, пока читатель
/// смотрит назад.
///
/// `max_lines` — потолок ленты, которую смотрят снизу: там прирост идёт одним
/// краем и резать голову безопасно. Ушедшему в архив нужны обе стороны ленты —
/// сверху догружает страницы загрузчик, снизу прибывает живое сообщение. Резать
/// такому читателю на `max_lines` любой край значит отнимать у него то экран
/// (голова — это ровно те строки, что он читает: панель теряет строки и ход
/// вверх замирает), то доступ к самым свежим строкам (`End` после этого ведёт в
/// середину архива). Поэтому назад разрешён жёсткий потолок, а обычный лимит
/// возвращается, как только окно снова прижато к новым строкам.
const BACKREAD_GROWTH: usize = 4;

/// Начало строки-маркера пустоты в ленте — `· · · 12:03 → 14:57 · нет данных`.
///
/// Маркер описывает ОТСУТСТВИЕ станций, то есть не является ничьим сообщением,
/// и держится в ленте только затем, чтобы человек видел: промежуток между
/// строками сервер уже назвал пустым, а не клиент его потерял. Больше строки
/// ленты так не начинается ни у кого: реплики — с `[` (метка времени),
/// служебные — с символа статуса (`ℹ`, `→`, `✓`, `⚠`, `!`). Значит, по этому
/// началу маркер находится и снимается без разбора текста.
pub const GAP_MARKER_PREFIX: &str = "· · · ";

/// Тип буфера.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BufferKind {
    /// Обычный чат 1-на-1.
    Chat,
    /// MUC-комната.
    Muc,
    /// Список непрочитанного. Строки вкладке не принадлежат: их пересобирает
    /// [`BufferManager::refresh_hotlist`] из `unread` остальных буферов.
    /// Собственного непрочитанного у неё нет никогда — список, который считает
    /// себя самого, позвал бы читать самого себя.
    Hotlist,
    /// Специальный буфер: системные сообщения (статус, ошибки).
    Status,
    /// Специальный буфер под журнал сырых станций (`/rawxml`). Заводится
    /// вместе с менеджером и, как Status с Hotlist, не отдаётся на `/close`.
    /// Строки в него кладёт [`crate::xmpp::XmppEvent::StanzaLogged`], и
    /// непрочитанным они не считаются: поток станций забил бы и счётчик
    /// вкладки, и hotlist за пару секунд.
    Debug,
    /// Результаты поиска (/search).
    Search,
    /// Список PEP-букмарков (XEP-0402).
    Bookmarks,
    /// Список собеседников вне ростера (см. `crate::strangers`). Заводится не
    /// вместе с менеджером, а с первой припаркованной репликой, и закрывается,
    /// когда список пуст: пустая вкладка, которой нельзя воспользоваться, — это
    /// шум в таб-баре, а человек просил, чтобы «пустой — не видно». Строки, как
    /// у hotlist, пересобираются целиком ([`BufferManager::refresh_strangers`]),
    /// а непрочитанным считается число собеседников, а не строк: десять реплик
    /// одного спамера — это один незнакомец.
    Strangers,
}

impl BufferKind {
    /// Символ типа. Одна таблица на таб-бар ([`crate::ui::tab_label`]) и на
    /// строки hotlist: две копии означают, что иконка в списке и на вкладке
    /// разойдётся при первой же правке одной из них.
    ///
    /// Глиф обязан тратить у эмулятора ровно ту ширину, которую считаем мы, —
    /// лишняя ячейка сдвигает вперёд всю строку таббара, а колонка у правого
    /// края остаётся с символом ПРОШЛОГО кадра (дифф туда не приезжает). Это и
    /// есть «съеденный хвост» вкладок. `☰` (U+2630) мы считаем одиночным, а
    /// tmux тратит на него две ячейки; `≡` (U+2261) согласован — замер
    /// `src/bin/width-probe.rs`, договор `src/width_contract_tests.rs`.
    pub fn icon(self) -> &'static str {
        match self {
            BufferKind::Chat => "",
            BufferKind::Muc => "#",
            BufferKind::Hotlist => "≡",
            BufferKind::Status => "ℹ",
            BufferKind::Debug => "⚙",
            BufferKind::Search => "🔍",
            BufferKind::Bookmarks => "📑",
            // ASCII: гарантированно одна ячейка у любого эмулятора (договор
            // `src/width_contract_tests.rs`), а среди глифов вкладок `?` ещё и
            // читается как «откуда это».
            BufferKind::Strangers => "?",
        }
    }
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
    /// Поколение содержимого: любой сдвиг или замена строк на существующих
    /// индексах его увеличивает. Кэш высот чата ([`crate::App::height_cache`])
    /// ключует строки им — записи протухают сами, без чистки: дописывание в
    /// хвост под новым индексом остаётся валидным, а вставка в середину
    /// обесценивает всё окно одним числом.
    pub gen: u64,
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
            gen: 0,
        }
    }

    /// Потолок строк применительно к тому, где сейчас читатель.
    ///
    /// См. [`BACKREAD_GROWTH`]: у отскролленного назад лента может быть длиннее
    /// `max_lines`; как только окно вернулось к новым строкам, потолок снова
    /// `max_lines` и раздутая назад лента тут же сжимается со стороны головы.
    pub fn reader_cap(&self) -> usize {
        if self.scrolled_back() {
            self.max_lines.saturating_mul(BACKREAD_GROWTH)
        } else {
            self.max_lines
        }
    }

    /// Самый свежий штамп ленты (`None`, если датированных строк нет). Метки
    /// идут в хронологическом порядке, живые сообщения без метки — просто
    /// дырки в нём.
    pub fn newest_stamp(&self) -> Option<i64> {
        self.stamps.iter().rev().find_map(|s| *s)
    }

    /// Границы самой большой пустоты между соседними датированными строками
    /// загруженного окна: `(нижняя, верхняя)` — то есть сообщения могли бы
    /// стоять строго между ними. `None`, если пустоты длиннее `threshold`
    /// секунд нет или датированных строк меньше двух.
    ///
    /// Строки без метки (живые, служебные) в разборе не участвуют: они
    /// приезжают в реальном времени и пустоту над архивом не образуют.
    pub fn window_hole(&self, threshold: i64) -> Option<(i64, i64)> {
        let mut prev: Option<i64> = None;
        let mut best: Option<(i64, i64)> = None; // (низ пустоты, верх пустоты)
        let mut best_gap = threshold.max(0);
        for ts in self.stamps.iter().flatten().copied() {
            if let Some(p) = prev {
                // Метки хронологичны; нулевые дельты (несколько сообщений
                // в одну секунду) пустотой не считаются.
                let delta = ts.saturating_sub(p);
                if delta > best_gap {
                    best = Some((p, ts));
                    best_gap = delta;
                }
            }
            prev = Some(ts);
        }
        best
    }

    /// Изменить лимит строк. Если текущее число строк больше нового лимита,
    /// самые старые сообщения отрезаются.
    pub fn set_max_lines(&mut self, n: usize) {
        let old = self.max_lines;
        self.max_lines = n;
        let cap = self.reader_cap();
        if n < old && self.messages.len() > cap {
            self.drain_head(self.messages.len() - cap);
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
        self.gen += 1;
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
    ///
    /// Какой край резать, решает [`Buffer::trim_far_edge_to_max`]: отдельной
    /// логики здесь быть не должно, иначе служебная строка начнёт подъедать то,
    /// что читатель держит на экране.
    pub fn trim_to_max(&mut self) {
        self.trim_far_edge_to_max();
    }

    /// Срезать избыток с того края, который дальше от читателя. Возвращает
    /// число срезанных строк.
    ///
    /// `trim_to_max` режет голову. Это правильно, когда ленту смотрят снизу:
    /// дальний край там — самые старые строки. Но загрузчик истории вызывается,
    /// когда окно уже прижато к верхнему краю, и там голова — это ровно то,
    /// что человек читает. Срезая её, клиент замораживал `len`, следом
    /// замирало `end = len - scroll` и ход вверх останавливался: буфер на
    /// лимите превращался в тупик, где верхняя строка ленты перебирает
    /// прибывающие страницы, до которых окно не доезжает никогда.
    ///
    /// Отскролленному назад читателю режется хвост — самые новые строки.
    /// `scroll` отмеряется от нового конца, поэтому снятые снизу `n` строк
    /// возвращаются окну вычитанием `n`: картина читателя не двигается. Дно при
    /// этом — [`Buffer::reader_cap`], а не `max_lines`: на `max_lines`
    /// начиналась погоня, где каждое прибывшее сообщение прибавляло `scroll`
    /// (окно-то отсчитывается от нового конца) и тут же срезало строку сверху,
    /// `scroll` упирался в `len - 1` и клампился, а панель из десятка строк
    /// съеживалась до одной — с застывшим ходом вверх. Вглубь архива буферу
    /// разрешено расти, поэтому читаемое остаётся целым, а прокрутка — идущей.
    ///
    /// Пока хвост цел, `End` приводит к самой свежей строке разговора. За
    /// жёстким потолком срезанный хвост не потерян — станции лежат в
    /// SQLite-истории, — но на экран их вернёт `/history` (свежая выкладка MAM)
    /// либо `/search`, а не `End`: тот лишь опускает окно к последним строкам
    /// буфера, каких в нём уже нет.
    pub fn trim_far_edge_to_max(&mut self) -> usize {
        let excess = self.messages.len().saturating_sub(self.reader_cap());
        if excess == 0 {
            return 0;
        }
        if !self.scrolled_back() {
            self.drain_head(excess);
            self.clamp_scroll();
            return excess;
        }
        let kept = self.messages.len() - excess;
        self.messages.truncate(kept);
        self.stamps.truncate(self.stamps.len().min(kept));
        self.scroll = self.scroll.saturating_sub(excess).min(kept.saturating_sub(1));
        // Непрочитанное — это всегда хвостовые строки (`push` снизу), так что
        // снятый хвост уносит и его: иначе бейдж зовёт на строки, которых уже
        // нет в буфере.
        self.unread = self.unread.saturating_sub(excess);
        excess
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

    /// Вернуть окну строку, снятую снизу прибывшим сообщением.
    ///
    /// `scroll` отмеряется строками буфера от НОВОГО КОНЦА (`end = len -
    /// scroll`), поэтому строка, дописанная под окном, утаскивает окно на
    /// строку вниз сама — без всякого скролла со стороны читателя. Отскроллен-
    /// ному назад надо прибавить ровно столько, сколько под окном легло;
    /// прижатому вниз прибавлять нечего — он обязан идти за лентой.
    /// Без этого любое приходящее сообщение (реплика, уведомление, статус
    /// MAM) сдвигал читаемую страницу на строку.
    fn keep_view_in_place(&mut self) {
        if self.scrolled_back() {
            self.scroll += 1;
        }
    }

    /// Системная строка, не приходящая из сети (уведомление команды, ошибка,
    /// служебный статус MAM). Не имеет метки времени и не участвует в дедупе
    /// архива, но обязана подчиняться `max_lines`.
    pub fn push_notice<S: Into<String>>(&mut self, line: S) {
        self.align_stamps();
        self.messages.push(line.into());
        self.stamps.push(None);
        self.keep_view_in_place();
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
    ///
    /// Окно остаётся где было: [`Buffer::keep_view_in_place`] возвращает ему
    /// строку, снятую снизу прибывшим сообщением.
    pub fn push_stamped(&mut self, line: String, stamp: Option<i64>) {
        self.align_stamps();
        self.stamps.push(stamp);
        self.messages.push(line);
        self.keep_view_in_place();
        self.trim_far_edge_to_max();
        // `scroll` никогда не должен оставаться за началом ленты: пустое окно
        // ломает и рендер, и hit-тест мыши. Раньше это следовало из обрезки
        // головы; теперь обрезки может и не быть (назад буфер растёт), поэтому
        // ограничение проверяется здесь всегда.
        self.clamp_scroll();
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
        self.gen += 1;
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
        self.stamps.insert(pos, stamp);
        self.messages.insert(pos, line);
        self.gen += 1;
        // Избыток уходит в дальний от читателя край. Раньше место освобождали
        // drain'ом головы ДО вставки: ниже окна всё уезжало на строку вверх, а
        // сама вставка прилетала в зону drain'а (позиция 0 оказывалась отрезана
        // вместе с избытком).
        self.trim_far_edge_to_max();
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

    /// Снять все строки-маркеры пустоты ([`GAP_MARKER_PREFIX`]) и вернуть их
    /// число. Так перерисовка меток не оставляет старых: диапазон мог
    /// расшириться, слившись с соседним, или умереть вместе с меткой в базе, а
    /// строка в ленте обязана уйти вместе с ним.
    pub fn strip_gap_markers(&mut self) -> usize {
        let mut removed = 0usize;
        let mut i = 0usize;
        while i < self.messages.len() {
            if self.messages[i].starts_with(GAP_MARKER_PREFIX) {
                self.messages.remove(i);
                // `stamps` сознательно отстаёт от `messages` (служебные строки
                // пишутся без метки), поэтому снимаем только по факту.
                if i < self.stamps.len() {
                    self.stamps.remove(i);
                }
                removed += 1;
            } else {
                i += 1;
            }
        }
        if removed > 0 {
            self.gen += 1;
            self.clamp_scroll();
        }
        removed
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
        self.gen += 1;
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

/// Строка hotlist-вкладки, когда непрочитанного нет. Пустая вкладка на этот
/// вопрос отвечает хуже всего: непонятно, пустая она или сломанная.
const HOTLIST_EMPTY: &str = "ℹ непрочитанного нет";

/// Первая строка отладочной вкладки. Пустая вкладка `⚙` никomu не подсказала
/// бы, что журнал нужно ещё включить, — а молча пустой экран выглядит как
/// сломанный экран.
const DEBUG_HINT: &str = "ℹ журнал станций выключен — включите /rawxml on";

/// Одна строка hotlist: `{иконка}{заголовок} ({unread}) · {последняя строка}`.
///
/// Последняя строка — за предсказуемостью: счётчик на самой вкладке говорит
/// «сколько», но вкладки с unread влезают не все (`tab_window` режет строку
/// вкладки), а «что там» по числу не угадать. Перенос длинного хвоста делает
/// окно чата, поэтому здесь он не режется.
fn hotlist_entry(buf: &Buffer) -> String {
    match buf.messages.last() {
        Some(last) if !last.is_empty() => format!(
            "{}{} ({}) · {}",
            buf.kind.icon(),
            buf.title,
            buf.unread,
            last
        ),
        _ => format!("{}{} ({})", buf.kind.icon(), buf.title, buf.unread),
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
    /// Куда ведёт каждая строка hotlist-вкладки — `Buffer::id`, а не индекс:
    /// вкладки справа от удалённой уезжают на шаг, а идентификатор нет.
    /// Заполняет [`BufferManager::refresh_hotlist`], вместе с её строками.
    pub hotlist_targets: Vec<usize>,
    /// Куда ведёт каждая строка вкладки незнакомцев — голый JID собеседника, а
    /// не индекс буфера: буфера-чата ещё нет, он заведётся по Enter.
    /// Заполняет [`BufferManager::refresh_strangers`], вместе с её строками.
    pub strangers_targets: Vec<String>,
}

impl Default for BufferManager {
    fn default() -> Self {
        Self::new()
    }
}

impl BufferManager {
    /// Создать менеджер со стандартными буферами: Status и Hotlist.
    pub fn new() -> Self {
        let mut bm = Self {
            buffers: Vec::new(),
            active: 0,
            next_id: 0,
            max_lines: MAX_BUFFER_LINES,
            hotlist_targets: Vec::new(),
            strangers_targets: Vec::new(),
        };
        // Статус-буфер (системные сообщения)
        bm.add(BufferKind::Status, None, "Status".into());
        // Список непрочитанного
        bm.add(BufferKind::Hotlist, None, "Hotlist".into());
        // Журнал сырых станций заводится сразу, а не по `/rawxml`: `remove`
        // всё равно её не отдаёт, значит «создать по команде» дало бы вкладку,
        // которую нельзя закрыть; а пустая вкладка с подсказкой заметнее
        // команды, о которой никто не знает.
        let debug = bm.add(BufferKind::Debug, None, "Debug".into());
        bm.buffers[debug].push_notice(DEBUG_HINT);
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
        self.refresh_hotlist();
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

    /// Индекс активного буфера. Ответ на команду, которую пользователь набрал
    /// в конкретном чате, обязан прийти туда же, а не только в Журнал.
    pub fn active_index(&self) -> usize {
        self.active
    }

    /// Всего буферов.
    pub fn len(&self) -> usize {
        self.buffers.len()
    }

    /// Ни одного буфера. На практике пусто не бывает: `new` сеет Status и
    /// Hotlist, а буферы отсюда не удаляются.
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
            self.refresh_hotlist();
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

    /// Удалить буфер по индексу. Status, Hotlist и Debug не удаляются.
    /// Возвращает true, если буфер был удалён, false если удаление запрещено.
    pub fn remove(&mut self, idx: usize) -> bool {
        if idx >= self.buffers.len() {
            return false;
        }
        // Запрещаем удаление системных буферов
        let kind = self.buffers[idx].kind;
        if matches!(
            kind,
            BufferKind::Status | BufferKind::Hotlist | BufferKind::Debug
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
        self.refresh_hotlist();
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
        self.refresh_hotlist();
    }

    /// Вставить сообщение в начало буфера (MAM-пагинация). Не увеличивает unread.
    pub fn prepend_message(&mut self, idx: usize, line: String) {
        if let Some(buf) = self.buffers.get_mut(idx) {
            buf.prepend(line);
        }
        self.refresh_hotlist();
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
                buf.gen += 1;
                buf.clamp_scroll();
            }
        }
        // Хвостовая вставка (`pos >= len`) идёт через `push_stamped`, а тот
        // считает непрочитанное ниже окна — значит список может измениться и
        // здесь, а не только в `push_message`.
        self.refresh_hotlist();
    }

    /// Пересобрать hotlist-вкладку из текущего `unread`.
    ///
    /// Строки производные, поэтому не дописываются, а пишутся заново:
    /// дописываемый список показывал бы прочитанное в середине и непрочитанное
    /// в хвосте, притворяясь журналом. Пересбор живёт здесь, а не в рендере,
    /// потому что `ui` принимает `App` неизменяемым, а строки обязаны жить в
    /// том же буфере, где уже работают перенос, прокрутка и хит-тест мыши.
    ///
    /// Вызывается на всякой мутации менеджера, способной изменить `unread`
    /// или состав вкладок; прямые правки `Buffer` (`set_scroll`, `clear_lines`)
    /// менеджера не спрашивают, поэтому на них страховка — вызов перед рендером
    /// в основном цикле.
    ///
    /// Пересборка пропускается, если начало вкладки уже равно нужным строкам.
    /// Страховка вызывается на каждый кадр, а `clear_lines` обнуляет прокрутку:
    /// без проверки список нельзя было бы прочитать, когда непрочитанного больше,
    /// чем строк на экран. Хвост длиннее списка не мешает — это строки команд,
    /// напечатанных, пока вкладка открыта; они живут до ближайшей пересборки, а
    /// указатели (`hotlist_targets`) от них не съезжают: съедет начало, и
    /// пересборка вернёт его на место вместе с указателями.
    pub fn refresh_hotlist(&mut self) {
        let Some(hot) = self.buffers.iter().position(|b| b.kind == BufferKind::Hotlist) else {
            return;
        };
        // Саму вкладку не перечисляем: непрочитанного у неё нет по построению,
        // но полагаться на «нет по построению» в её же содержимом — способ
        // получить список, который показывает себя самого.
        let mut listed: Vec<usize> = (0..self.buffers.len())
            .filter(|&i| i != hot)
            // Вкладка незнакомцев сама считает непросмотренных собеседников и
            // стоит в таб-баре с этим числом; строка о ней в списке
            // непрочитанного — ярлык на ярлык.
            .filter(|&i| self.buffers[i].kind != BufferKind::Strangers)
            .filter(|&i| self.buffers[i].unread > 0)
            .collect();
        // Порядок — по убыванию непрочитанного: на вопрос «куда бежать» счётчик
        // отвечает лучше порядка открытия вкладок. При равных счётчиках порядок
        // совпадает с таб-баром, чтобы список не переставлялся без причины.
        listed.sort_by(|&a, &b| {
            self.buffers[b]
                .unread
                .cmp(&self.buffers[a].unread)
                .then(a.cmp(&b))
        });
        let lines: Vec<String> = if listed.is_empty() {
            vec![HOTLIST_EMPTY.to_string()]
        } else {
            listed
                .iter()
                .map(|&i| hotlist_entry(&self.buffers[i]))
                .collect()
        };
        self.hotlist_targets = listed.iter().map(|&i| self.buffers[i].id).collect();
        if self.buffers[hot].messages.starts_with(&lines) {
            return;
        }
        let buf = &mut self.buffers[hot];
        // `clear_lines` уносит и `unread`: строки были, а окно со счётчиком
        // отмеряются по строкам.
        buf.clear_lines();
        for line in lines {
            buf.push_notice(line);
        }
    }

    /// Пересборка вкладки незнакомцев: строки списка и адреса, на которые они
    /// ведут (`targets` — голые JID, параллельно строкам).
    ///
    /// Пустой `lines` закрывает вкладку: пустой ярлык в таб-баре человек просил
    /// не показывать, а такой буфер `remove` отдаёт (он не Status/Hotlist/Debug),
    /// значит индексы правее уедут на шаг ровно как при обычном `/close`.
    ///
    /// Счётчик вкладки — число непросмотренных собеседников, а не строк: десять
    /// реплик одного спамера остаются одним незнакомцем. На активной вкладке
    /// счётчик нулевой — её как раз смотрят.
    pub fn refresh_strangers(&mut self, lines: Vec<String>, targets: Vec<String>) {
        let Some(idx) = self
            .buffers
            .iter()
            .position(|b| b.kind == BufferKind::Strangers)
        else {
            // Ни строки, ни вкладки: заводить ярлык «пусто» незачем.
            self.strangers_targets = targets;
            return;
        };
        if lines.is_empty() {
            self.strangers_targets = Vec::new();
            self.remove(idx);
            return;
        }
        self.strangers_targets = targets;
        if self.buffers[idx].messages == lines {
            return;
        }
        let active = self.active == idx;
        let count = self.strangers_targets.len();
        let buf = &mut self.buffers[idx];
        buf.clear_lines();
        for line in lines {
            buf.push_notice(line);
        }
        // `clear_lines` обнулил `unread` — выставляем его заново, но только для
        // неактивной вкладки: на открытой человек эти строки видит.
        buf.unread = usize::from(!active) * count;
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
        assert_eq!(bm.len(), 3); // Status + Hotlist + Debug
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
            "менеджер пуст не бывает: `new` сеет Status, Hotlist и Debug"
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
        assert_eq!(idx, 3);
        assert_eq!(bm.len(), 4);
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
        assert_eq!(bm.len(), 4);
    }

    #[test]
    fn test_get_or_create_muc_upgrades_chat_buffer() {
        let mut bm = BufferManager::new();
        let chat = bm.get_or_create_chat("room@conf.test");
        assert_eq!(bm.buffers[chat].kind, BufferKind::Chat);
        let muc = bm.get_or_create_muc("room@conf.test");
        assert_eq!(chat, muc, "буфер комнаты не должен дублироваться");
        assert_eq!(bm.buffers[muc].kind, BufferKind::Muc);
        assert_eq!(bm.len(), 4);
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

        bm.activate(1); // Hotlist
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
        // Status + Hotlist + Debug по умолчанию = 3 буфера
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

    /// Вкладка списка непрочитанного обязана показывать, где что лежит.
    /// Раньше в неё не писал никто: счётчик жил на самих вкладках, а вкладка
    /// оставалась пустой при любом количестве непрочитанного — то есть список
    /// «где читать» не отвечал ни на один вопрос.
    #[test]
    fn test_hotlist_tab_lists_the_buffers_with_unread() {
        let mut bm = BufferManager::new();
        let alice = bm.get_or_create_chat("alice@example.org");
        let room = bm.get_or_create_muc("room@conf.test");
        bm.push_message(alice, "привет".into());
        bm.push_message(room, "первая".into());
        bm.push_message(room, "вторая".into());

        let hot = bm
            .buffers
            .iter()
            .position(|b| b.kind == BufferKind::Hotlist)
            .expect("вкладка списка непрочитанного есть всегда");
        let lines = bm.buffers[hot].messages.join("\n");
        assert!(
            lines.contains("alice@example.org"),
            "чата с unread нет в списке:\n{lines}"
        );
        assert!(
            lines.contains("room@conf.test"),
            "комнаты с unread нет в списке:\n{lines}"
        );
    }

    /// Строки hotlist. Хелпер, а не `bm.buffers[1]`: номер вкладки у неё ровно
    /// один до первой созданной беседы, после чего держаться на нём глупо.
    fn hot_lines(bm: &BufferManager) -> Vec<String> {
        let hot = bm
            .buffers
            .iter()
            .position(|b| b.kind == BufferKind::Hotlist)
            .expect("вкладка списка непрочитанного есть всегда");
        bm.buffers[hot].messages.clone()
    }

    /// Вкладка не должна быть пустой никогда: при нулевом непрочитанном она
    /// отвечает на вопрос прямо, а не молчанием, из-за которого список не
    /// отличить от сломанного.
    #[test]
    fn test_hotlist_says_so_when_there_is_nothing_to_read() {
        let bm = BufferManager::new();
        assert_eq!(
            hot_lines(&bm),
            vec![HOTLIST_EMPTY.to_string()],
            "пустой список обязан быть подписан"
        );
    }

    /// Число и последний хвост — заголовок строки. Одна «галочка» на вкладке
    /// не отвечает, о чём непрочитанное, а порядок вкладок не отвечает, где
    /// лежит самое громкое.
    #[test]
    fn test_hotlist_row_names_the_count_and_the_last_line() {
        let mut bm = BufferManager::new();
        let alice = bm.get_or_create_chat("alice@example.org");
        bm.push_message(alice, "первая".into());
        bm.push_message(alice, "вторая".into());
        let lines = hot_lines(&bm);
        assert_eq!(lines.len(), 1, "у списка одна строка на буфер: {lines:?}");
        assert!(
            lines[0].starts_with(BufferKind::Chat.icon()),
            "иконка типа обязана совпадать с таб-баром: {:?}",
            lines[0]
        );
        assert!(
            lines[0].contains("(2)"),
            "счётчика непрочитанного в строке нет: {:?}",
            lines[0]
        );
        assert!(
            lines[0].ends_with("вторая"),
            "последней реплики в строке нет: {:?}",
            lines[0]
        );
    }

    /// Порядок — по убыванию счётчика. Вкладка отвечает на вопрос «куда бежать»,
    /// а порядок открытия вкладок на него не отвечает.
    #[test]
    fn test_hotlist_puts_the_noisiest_buffer_first() {
        let mut bm = BufferManager::new();
        let quiet = bm.get_or_create_chat("quiet@t.org");
        let loud = bm.get_or_create_chat("loud@t.org");
        bm.push_message(quiet, "раз".into());
        for i in 0..3 {
            bm.push_message(loud, format!("л{i}"));
        }
        let lines = hot_lines(&bm);
        assert_eq!(lines.len(), 2, "в списке оба буфера: {lines:?}");
        assert!(
            lines[0].contains("loud@t.org"),
            "громкий буфер должен быть первым: {lines:?}"
        );
        assert!(
            lines[1].contains("quiet@t.org"),
            "тихий — вторым: {lines:?}"
        );
    }

    /// Прочитали — вышли из списка. Иначе список показал бы буфер, который
    /// человек держит открытым, и позвал бы читать то, что уже читается.
    #[test]
    fn test_reading_a_buffer_takes_it_out_of_the_hotlist() {
        let mut bm = BufferManager::new();
        let alice = bm.get_or_create_chat("alice@t.org");
        bm.push_message(alice, "привет".into());
        assert_eq!(hot_lines(&bm).len(), 1);
        bm.activate(alice);
        assert_eq!(
            hot_lines(&bm),
            vec![HOTLIST_EMPTY.to_string()],
            "прочитанный буфер остался в списке"
        );
    }

    /// Список не перечисляет самого себя, даже если счётчик на нём вздулся по
    /// чужой халатности: строка «≡Hotlist (3)» позвала бы читать список.
    #[test]
    fn test_hotlist_never_lists_itself() {
        let mut bm = BufferManager::new();
        let hot = bm
            .buffers
            .iter()
            .position(|b| b.kind == BufferKind::Hotlist)
            .unwrap();
        bm.buffers[hot].unread = 3;
        bm.refresh_hotlist();
        let lines = hot_lines(&bm);
        assert_eq!(lines, vec![HOTLIST_EMPTY.to_string()], "{lines:?}");
    }

    /// Указатели строк живут по `Buffer::id`: удаление вкладки левее сдвигает
    /// индексы всего, что правее, и переход по индексу повёл бы не туда.
    #[test]
    fn test_hotlist_targets_survive_removing_a_tab_to_the_left() {
        let mut bm = BufferManager::new();
        let doomed = bm.get_or_create_chat("doomed@t.org");
        let a = bm.get_or_create_chat("a@t.org");
        let b = bm.get_or_create_chat("b@t.org");
        let (id_a, id_b) = (bm.buffers[a].id, bm.buffers[b].id);
        bm.push_message(a, "а".into());
        bm.push_message(b, "б".into());
        bm.remove(doomed);
        assert_eq!(
            bm.hotlist_targets,
            vec![id_a, id_b],
            "указатели строк уехали вместе с индексами"
        );
    }

    /// `/close` разговора обязан убрать и его строку. Счётчик непрочитанного
    /// закрытого буфера не обнуляет никто — осиротевшая строка звала бы читать
    /// вкладку, которой больше нет, и вела бы в несуществующий индекс.
    #[test]
    fn test_closing_a_listed_buffer_takes_its_row_out_of_the_hotlist() {
        let mut bm = BufferManager::new();
        let doomed = bm.get_or_create_chat("doomed@t.org");
        let kept = bm.get_or_create_chat("kept@t.org");
        let id_kept = bm.buffers[kept].id;
        bm.push_message(doomed, "ухожу".into());
        bm.push_message(kept, "остаюсь".into());
        assert_eq!(hot_lines(&bm).len(), 2, "в списке оба буфера");

        bm.remove(doomed);
        let lines = hot_lines(&bm);
        assert_eq!(lines.len(), 1, "строка закрытого буфера осталась: {lines:?}");
        assert!(lines[0].contains("kept@t.org"), "{lines:?}");
        assert_eq!(
            bm.hotlist_targets,
            vec![id_kept],
            "указатель строки пережил закрытие соседа"
        );
    }

    /// Холостой вызов не имеет права трогать вкладку: страховка зовётся перед
    /// каждым кадром, а `clear_lines` обнуляет прокрутку — без этой проверки
    /// список нельзя было бы прочитать, когда он длиннее экрана.
    #[test]
    fn test_hotlist_refresh_keeps_the_scroll_of_an_unchanged_list() {
        let mut bm = BufferManager::new();
        for n in 0..4 {
            let chat = bm.get_or_create_chat(&format!("c{n}@t.org"));
            bm.push_message(chat, "реплика".into());
        }
        let hot = bm
            .buffers
            .iter()
            .position(|b| b.kind == BufferKind::Hotlist)
            .unwrap();
        bm.buffers[hot].scroll = 2;
        bm.refresh_hotlist();
        assert_eq!(bm.buffers[hot].scroll, 2, "прокрутка списка сброшена");
    }

    /// `/clear` стирает строки мимо менеджера. Страховка перед кадром обязана
    /// вернуть список: пустая вкладка при живом непрочитанном — это ровно та
    /// поломка, из-за которой её и делали.
    #[test]
    fn test_hotlist_comes_back_after_the_tab_was_cleared() {
        let mut bm = BufferManager::new();
        let alice = bm.get_or_create_chat("alice@t.org");
        bm.push_message(alice, "привет".into());
        let hot = bm
            .buffers
            .iter()
            .position(|b| b.kind == BufferKind::Hotlist)
            .unwrap();
        bm.buffers[hot].clear_lines();
        assert!(hot_lines(&bm).is_empty(), "строки не стёрлись");
        bm.refresh_hotlist();
        let lines = hot_lines(&bm);
        assert_eq!(lines.len(), 1, "список не восстановился: {lines:?}");
        assert!(lines[0].contains("alice@t.org"), "{lines:?}");
    }

    /// Иконка типа — одна таблица на таб-бар и на список. Две копии означали бы,
    /// что символ на вкладке и символ в строке списка разъедутся при первой же
    /// правке одного из них. У `Chat` личного знака нет намеренно: обычный чат в
    /// таб-баре подписан одним заголовком, и в списке он не должен выглядеть
    /// особенным. Тогда остальные не делят знак между собой.
    #[test]
    fn test_buffer_kind_icons_do_not_collide() {
        let kinds = [
            BufferKind::Chat,
            BufferKind::Muc,
            BufferKind::Hotlist,
            BufferKind::Status,
            BufferKind::Debug,
            BufferKind::Search,
            BufferKind::Bookmarks,
        ];
        assert_eq!(BufferKind::Chat.icon(), "", "обычному чату знак не положен");
        let marked: Vec<(BufferKind, &str)> = kinds
            .iter()
            .map(|k| (*k, k.icon()))
            .filter(|(_, icon)| !icon.is_empty())
            .collect();
        assert_eq!(
            marked.len(),
            kinds.len() - 1,
            "знак есть у всех типов, кроме чата"
        );
        for (i, (a, icon_a)) in marked.iter().enumerate() {
            for (b, icon_b) in &marked[i + 1..] {
                assert_ne!(*icon_a, *icon_b, "{a:?} и {b:?} делят иконку");
            }
        }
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
        let other = bm.get_or_create_chat("b@t.org");
        bm.activate(chat);
        bm.push_message(chat, "l0".into());
        bm.buffers[chat].scroll = 1;
        bm.push_message(chat, "l1".into());
        assert_eq!(bm.buffers[chat].unread, 1, "на вкладке видно");
        assert_eq!(
            bm.total_unread(),
            0,
            "единственное непрочитанное открыто перед глазами"
        );
        bm.push_message(other, "в фоне".into());
        assert_eq!(
            bm.total_unread(),
            1,
            "в общий счётчик идёт только фоновый буфер"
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

    /// Буфер на потолке — не тупик для чтения истории. При подгрузке очередной
    /// страницы режется дальний от читателя край (самые новые строки), а не
    /// голова: `len` остаётся на потолке, `scroll` отмеряется от нового конца,
    /// поэтому снятые снизу строки возвращаются окну вычитанием того же числа —
    /// картина читателя не двигается, а в историю можно уходить глубоко.
    #[test]
    fn test_a_full_buffer_backfilled_from_the_archive_slides_the_window() {
        let mut buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        buf.set_max_lines(12);
        for i in 0..12 {
            buf.push_stamped(format!("m{i:03}"), Some(1_000 + i as i64));
        }
        // Читатель ушёл вверх: окно — самые старые строки буфера. С этого
        // момента ленте разрешено расти до reader_cap, чем и пользуемся, чтобы
        // застать её именно на пределе.
        buf.set_scroll_pos(8, 0);
        let cap = buf.reader_cap();
        for i in 12..cap {
            buf.push_stamped(format!("m{i:03}"), Some(1_000 + i as i64));
        }
        buf.set_scroll_pos(cap - 4, 0);
        let shown: Vec<String> = {
            let (s, e) = buf.visible_window(4);
            buf.messages[s..e].to_vec()
        };
        assert_eq!(shown, vec!["m000", "m001", "m002", "m003"]);

        // Пришла страница архива из 5 строк: батч prepend'ов + слинг буфера.
        for i in (0..5).rev() {
            buf.prepend_stamped(format!("old{i}"), Some(900 + i as i64));
        }
        let dropped = buf.trim_far_edge_to_max();

        assert_eq!(dropped, 5, "срезан ровно избыток, пришедший со страницы");
        assert_eq!(buf.messages.len(), cap, "буфер не раздут сверх потолка");
        assert_eq!(
            buf.stamps.len(),
            buf.messages.len(),
            "метки не рассинхронизированы со строками"
        );
        let after: Vec<String> = {
            let (s, e) = buf.visible_window(4);
            buf.messages[s..e].to_vec()
        };
        assert_eq!(
            after, shown,
            "подгрузка утащила то, что читатель уже видит: {shown:?} -> {after:?}"
        );
        assert!(
            !buf.messages.iter().any(|l| l == &format!("m{:03}", cap - 1)),
            "срезан именно новый хвост, а не голова: {:?}",
            buf.messages
        );
        assert!(
            buf.messages.iter().any(|l| l == "m000"),
            "строки, которые читатель читает, обязаны остаться: {:?}",
            buf.messages
        );
        assert!(
            buf.messages.iter().any(|l| l == "old0"),
            "вся страница на месте (вставка в голову): {:?}",
            buf.messages
        );
    }

    /// Читателю, прижатому к новому концу, дальний край — как раз голова:
    /// резать хвост значит украсть у него самые свежие строки. Здесь old
    /// поведение (срезать старых) остаётся правильным.
    #[test]
    fn test_a_reader_pinned_to_the_bottom_still_loses_the_oldest() {
        let mut buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        buf.set_max_lines(12);
        for i in 0..12 {
            buf.push_stamped(format!("m{i:02}"), Some(1_000 + i as i64));
        }
        for i in (0..5).rev() {
            buf.prepend_stamped(format!("old{i}"), Some(900 + i as i64));
        }
        buf.trim_far_edge_to_max();
        assert_eq!(buf.messages.len(), 12);
        assert!(
            buf.messages.iter().any(|l| l == "m11"),
            "низ ленты цел: {:?}",
            buf.messages
        );
        assert!(
            !buf.messages.iter().any(|l| l == "old0"),
            "ушёл дальний край — самое старое, что только что пришло: {:?}",
            buf.messages
        );
    }

    /// Backfill из MAM в забитый буфер не имеет права сдвигать строки под
    /// ногами: раньше место освобождалось drain'ом с головы ДО вставки, из-за
    /// чего всё, что лежало ниже окна, уезжало на одну строку вверх, а сама
    /// вставка прилетала в зону drain'а.
    #[test]
    fn test_backfill_into_a_full_buffer_leaves_the_view_alone() {
        let mut buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        buf.set_max_lines(6);
        for i in 0..6 {
            buf.push_stamped(format!("m{i:02}"), Some(1_000 + i as i64));
        }
        buf.set_scroll_pos(4, 0);
        // Лента доводится до потолка читателя, ушедшего назад: только на нём
        // вставка сверху становится тесной и буфер вообще вынужден резать.
        let cap = buf.reader_cap();
        for i in 6..cap {
            buf.push_stamped(format!("m{i:02}"), Some(1_000 + i as i64));
        }
        buf.set_scroll_pos(cap - 2, 0);
        let shown: Vec<String> = {
            let (s, e) = buf.visible_window(2);
            buf.messages[s..e].to_vec()
        };
        assert_eq!(shown, vec!["m00", "m01"]);

        let pos = buf.find_insert_pos(999);
        assert_eq!(pos, 0, "самое старое сообщение идёт в голову");
        buf.insert_at(pos, "old".into(), Some(999));

        assert_eq!(buf.messages.len(), cap, "потолок соблюдён");
        assert_eq!(buf.stamps.len(), buf.messages.len());
        assert_eq!(buf.stamps[0], Some(999), "метка встала рядом со своей строкой");
        let after: Vec<String> = {
            let (s, e) = buf.visible_window(2);
            buf.messages[s..e].to_vec()
        };
        assert_eq!(
            after, shown,
            "окно не сдвинулось от вставки выше него: {shown:?} -> {after:?}"
        );
        assert!(
            !buf.messages.iter().any(|l| l == &format!("m{:02}", cap - 1)),
            "избыток ушёл в хвост: {:?}",
            buf.messages
        );
    }

    /// Строки, срезанные с хвоста, не могут оставить после себя непрочитанное,
    /// которого в буфере уже нет: бейдж зовёт на строки, которых нет.
    #[test]
    fn test_dropping_the_newest_tail_also_drops_its_unread() {
        let mut buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        buf.set_max_lines(6);
        for i in 0..4 {
            buf.push_stamped(format!("m{i:02}"), Some(1_000 + i as i64));
        }
        buf.set_scroll_pos(2, 0);
        let shown: Vec<String> = {
            let (s, e) = buf.visible_window(2);
            buf.messages[s..e].to_vec()
        };
        assert_eq!(shown, vec!["m00", "m01"]);
        // Живые реплики приходят снизу, пока читатель в истории: они и есть
        // то непрочитанное, которое влезает в буфер последним. Доводим ленту до
        // потолка читателя — дальше резать уже приходится.
        let cap = buf.reader_cap();
        for i in 4..cap {
            buf.push_stamped(format!("m{i:02}"), Some(1_000 + i as i64));
        }
        let arrived = cap - 4;
        assert_eq!(buf.unread, arrived, "непрочитанное засчитано");
        assert_eq!(buf.messages.len(), cap, "до потолка резки нет");

        // Страница архива размером со всё непрочитанное: место под неё
        // освобождается с хвоста, и вместе с хвостом уходит счётчик.
        for i in (0..arrived).rev() {
            buf.prepend_stamped(format!("old{i:02}"), Some(900 + i as i64));
        }
        buf.trim_far_edge_to_max();

        assert_eq!(buf.messages.len(), cap, "потолок соблюдён");
        assert_eq!(buf.stamps.len(), buf.messages.len());
        assert_eq!(buf.unread, 0, "счётчик не врет по строкам, которых нет: {:?}", buf.messages);
        let after: Vec<String> = {
            let (s, e) = buf.visible_window(2);
            buf.messages[s..e].to_vec()
        };
        assert_eq!(after, shown, "окно не сдвинулось: {shown:?} -> {after:?}");
    }

    /// Приходящее снизу не имеет права двигать страницу читателя.
    ///
    /// `scroll` отмеряется строками буфера от НОВОГО КОНЦА, поэтому одна
    /// строка, легшая под окно, сама по себе утаскивает окно на строку вниз.
    /// Чтобы картина осталась картиной, окну надо вернуть снятое — прибавить
    /// `scroll`. Без этого каждое новое сообщение в оживлённой комнате
    /// сдвигало прочитываемый текст на строку, и читать историю во время
    /// тряпки было нельзя.
    #[test]
    fn test_a_line_arriving_below_the_window_leaves_the_page_alone() {
        let mut buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        for i in 0..10 {
            buf.push_stamped(format!("m{i}"), Some(1_000 + i as i64));
        }
        buf.set_scroll_pos(4, 0);
        let shown: Vec<String> = {
            let (s, e) = buf.visible_window(3);
            buf.messages[s..e].to_vec()
        };
        assert_eq!(shown, vec!["m3", "m4", "m5"]);

        buf.push_stamped("live".into(), None);

        let after: Vec<String> = {
            let (s, e) = buf.visible_window(3);
            buf.messages[s..e].to_vec()
        };
        assert_eq!(
            after, shown,
            "пришедшее сообщение сдвинуло страницу: {shown:?} -> {after:?}"
        );
        assert_eq!(buf.messages.len(), 11, "строка в буфере");
        assert_eq!(buf.unread, 1, "и она же засчитана в непрочитанное");
    }

    /// Тот же инвариант для служебной строки: «✓ Архив загружен.» — не
    /// чужое сообщение, но окно она двигала ровно так же.
    #[test]
    fn test_a_notice_line_does_not_move_the_page_either() {
        let mut buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        for i in 0..8 {
            buf.push_stamped(format!("m{i}"), Some(1_000 + i as i64));
        }
        buf.set_scroll_pos(3, 0);
        let shown: Vec<String> = {
            let (s, e) = buf.visible_window(3);
            buf.messages[s..e].to_vec()
        };
        assert_eq!(shown, vec!["m2", "m3", "m4"]);

        buf.push_notice("✓ Архив загружен.");

        let after: Vec<String> = {
            let (s, e) = buf.visible_window(3);
            buf.messages[s..e].to_vec()
        };
        assert_eq!(
            after, shown,
            "служебная строка сдвинула страницу: {shown:?} -> {after:?}"
        );
        assert_eq!(buf.unread, 0, "служебная строка не притворяется чужим сообщением");
    }

    /// Обратно: читатель прижат к новому концу — возвращать ему нечего, и
    /// страница обязана идти за лентой.
    #[test]
    fn test_a_reader_at_the_bottom_still_follows_the_feed() {
        let mut buf = Buffer::new(0, BufferKind::Chat, None, "t".into());
        for i in 0..5 {
            buf.push_stamped(format!("m{i}"), Some(1_000 + i as i64));
        }
        assert!(!buf.scrolled_back(), "читатель внизу");

        buf.push("live".into());

        assert_eq!(buf.scroll, 0, "вниз некуда отмерять");
        let shown: Vec<String> = {
            let (s, e) = buf.visible_window(3);
            buf.messages[s..e].to_vec()
        };
        assert_eq!(shown, vec!["m3", "m4", "live"], "лента ведёт читателя за собой");
    }

    /// Вкладка `⚙` обязана существовать с самого запуска: `remove` её всё
    /// равно не отдаёт, а вкладка, которую нельзя ни открыть, ни закрыть, —
    /// это мёртвая иконка в таб-баре, а не отладочный инструмент.
    #[test]
    fn test_the_debug_tab_is_seeded_and_tells_how_to_fill_it() {
        let bm = BufferManager::new();
        let debug = bm
            .buffers
            .iter()
            .find(|b| b.kind == BufferKind::Debug)
            .expect("вкладка отладки обязана быть создана вместе с менеджером");
        assert_eq!(debug.title, "Debug");
        assert!(
            debug.messages.iter().any(|l| l.contains("/rawxml")),
            "пустая вкладка обязана подсказать команду: {:?}",
            debug.messages
        );
    }

    /// Строки журнала — технический шум: они не должны ни плодить
    /// непрочитанное, ни попадать в список непрочитанного, иначе включённый
    /// `/rawxml` забьёт hotlist станциями за пару секунд.
    #[test]
    fn test_a_stanza_line_neither_counts_as_unread_nor_reaches_the_hotlist() {
        let mut bm = BufferManager::new();
        let debug = bm
            .buffers
            .iter()
            .position(|b| b.kind == BufferKind::Debug)
            .expect("вкладка отладки обязана быть создана вместе с менеджером");
        // Активен другой буфер — иначе unread не считается по определению.
        bm.activate(0);
        bm.buffers[debug].push_notice("← <iq type='get' id='p1'/>");
        assert_eq!(bm.buffers[debug].unread, 0, "техническая строка не сообщение");
        let hot = bm
            .buffers
            .iter()
            .position(|b| b.kind == BufferKind::Hotlist)
            .expect("горячий список обязан быть создан вместе с менеджером");
        assert!(
            !bm.buffers[hot].messages.iter().any(|l| l.contains("Debug")),
            "журнал станций не должен просить прочитать себя: {:?}",
            bm.buffers[hot].messages
        );
    }
}
