//! Чистая стейт-машина для MAM (XEP-0313) архива.
//!
//! `MamEngine` управляет RSM-пагинацией, чанкованием временных диапазонов
//! и расширением окна истории. Сообщения не хранит — они приходят как
//! отдельные `XmppEvent::Message`/`OwnMessage`/`RoomMessage` напрямую
//! в App. Engine только решает, какие XMPP-команды отправить дальше.
//!
//! # Смена направления
//!
//! - Forward  (`rsm_after`): `<after>cursor</after>` — следующая страница.
//! - Backward (`rsm_before`): `<before/>` (пустая = последняя страница)
//!   или `<before>cursor</before>` (страница перед курсором).
//!
//! `MamWalker` сам выбирает направление, исключая ошибки вроде той,
//! когда backward-пагинация слала `<after>` вместо `<before>`.

use std::collections::{HashMap, HashSet};

use crate::buffer::BufferKind;
use crate::xmpp::XmppCommand;
use xmpp_parsers::jid::Jid;

// ---------------------------------------------------------------------------
// Публичные типы
// ---------------------------------------------------------------------------

/// Конфигурация MAM-движка (из `[ui]` секции конфига + жёстко заданное).
#[derive(Debug, Clone)]
pub struct MamConfig {
    /// RSM page size (обычно 50).
    pub page_size: u32,
    /// Порог для автозаполнения пробелов в днях (0 = отключено).
    pub gap_fill_days: u64,
    /// Шаг forward-fill в днях: диапазон разбивается на сегменты этого размера.
    pub gap_fill_step_days: u64,
    /// Минимум сообщений при расширении окна (0 = отключено).
    pub min_messages: u32,
    /// Максимум раундов расширения.
    pub max_expand_rounds: u32,
}

impl Default for MamConfig {
    fn default() -> Self {
        Self {
            page_size: 50,
            gap_fill_days: 0,
            gap_fill_step_days: 1,
            min_messages: 0,
            max_expand_rounds: 5,
        }
    }
}

/// Команда от пользователя (или автоматический триггер).
#[derive(Debug, Clone)]
pub enum MamUserCmd {
    /// `/mam history [jid]` — загрузить `page_size` последних сообщений.
    /// `until` = `oldest_stamp` (непустой буфер) или `None` (пустой).
    Latest {
        jid: Jid,
        until: Option<i64>,
        groupchat: bool,
    },
    /// `/mam history --all` — полная синхронизация через backward RSM.
    SyncAll { jid: Jid, groupchat: bool },
    /// `/mam more` — страница старше `from`.
    Older {
        jid: Jid,
        from: i64,
        groupchat: bool,
    },
    /// `/mam fillgaps` (или авто-fill при активации) — догрузка пробела
    /// временными сегментами от `now` до `oldest`.
    FillGaps {
        jid: Jid,
        oldest: i64,
        now: i64,
        groupchat: bool,
    },
    /// `/mam fillgaps --all` — backward RSM для пустого буфера.
    FillGapsAll { jid: Jid, groupchat: bool },
    /// Скролл-триггерное расширение окна истории.
    Expand {
        jid: Jid,
        newest: i64,
        oldest: i64,
        groupchat: bool,
    },
    /// Продолжить расширение: новое окно от `(next_newest, next_oldest)`.
    ExpandNext {
        jid: Jid,
        start: i64,
        end: i64,
        groupchat: bool,
    },
}

/// Событие от engine обратно в App.
#[derive(Debug)]
pub enum MamEvent {
    /// Промежуточный статус (показать в статус-буфере).
    Progress { jid: String, message: String },
    /// Сессия полностью завершена.
    Complete { jid: String, message: String },
    /// Сервер подтвердил пустоту интервала: сегмент был запрошен целиком
    /// (`fin complete='true'`) и на него не пришло ни одной станции. App
    /// заносит метку в базу и ставит в ленту строку-диапазон.
    ///
    /// Только подтверждённая пустота: ошибка транспорта и таймаут сюда не
    /// приезжают никогда — «не ответили» не значит «там ничего нет», а цена
    /// ложной метки выше цены одного лишнего запроса.
    GapConfirmed { jid: String, from: i64, to: i64 },
    /// Сессия началась — App может запомнить длину буфера как базу для prepend.
    SessionStarted { jid: String },
    /// Сессия закончена — App может сбросить prepend-состояние.
    SessionDone { jid: String },
    /// Расширение: App проверил длину буфера и решил продолжить.
    /// Содержит команду для следующего окна.
    ContinueExpand {
        jid: String,
        command: Box<XmppCommand>,
    },
}

/// Результат обработки: события для App + XMPP-команды на отправку.
#[derive(Debug, Default)]
pub struct MamResult {
    pub events: Vec<MamEvent>,
    pub commands: Vec<XmppCommand>,
    /// Начало обхода, который надо перепоручить соединению (П.20): страница
    /// обязана уходить сразу за `<fin/>`, а не тогда, когда GUI-петля
    /// соизволит проснуться от `poll(idle_ms)` и разгрести очередь событий.
    /// `Some` значит «первый `RequestMam` из `commands` — первая страница
    /// этого плана», и App обязан отправить его как
    /// [`XmppCommand::StartMamWalk`].
    ///
    /// Копия плана остаётся в сессии: движок считает тот же ход в тени (ему
    /// по-прежнему нужны сегмент, исходы и строки прогресса), а команды,
    /// которые он выдаёт позже соединения, соединение отбрасывает как дубли по
    /// курсору.
    pub(crate) arm: Option<Box<MamWalker>>,
}

impl MamResult {
    fn with_event(event: MamEvent) -> Self {
        Self {
            events: vec![event],
            commands: vec![],
            arm: None,
        }
    }
    fn with_cmd(cmd: XmppCommand) -> Self {
        Self {
            events: vec![],
            commands: vec![cmd],
            arm: None,
        }
    }
    fn event_and_cmd(event: MamEvent, cmd: XmppCommand) -> Self {
        Self {
            events: vec![event],
            commands: vec![cmd],
            arm: None,
        }
    }
    /// То же начало обхода, что уходит в сессию, но одним планом больше — тем,
    /// который поедет вести провод.
    fn arming(walker: MamWalker, event: MamEvent, cmd: XmppCommand) -> Self {
        Self {
            events: vec![event],
            commands: vec![cmd],
            arm: Some(Box::new(walker)),
        }
    }
    /// Продолжение того же обхода новым планом (`ExpandNext`: новое окно к уже
    /// идущей сессии). События нет — сессия начата не сейчас.
    fn arming_cmd(walker: MamWalker, cmd: XmppCommand) -> Self {
        Self {
            events: vec![],
            commands: vec![cmd],
            arm: Some(Box::new(walker)),
        }
    }
    /// Поставить событие первым, если оно есть. Нужно для подтверждения
    /// пустоты: `on_finished` возвращается из нескольких веток, а доказана
    /// пустота ещё до разбора курсоров — не привязывать же её к одной ветке.
    fn with_leading(mut self, event: Option<MamEvent>) -> Self {
        if let Some(event) = event {
            self.events.insert(0, event);
        }
        self
    }
}

// ---------------------------------------------------------------------------
// Внутренние типы
// ---------------------------------------------------------------------------

/// Один временной сегмент для forward-fill.
///
/// `pub` (поля остаются `pub(crate)`): тип переезжает обратно в приложение
/// внутри `XmppEvent::MamWalkStepped` — провод обязан сказать движку, страницы
/// какого сегмента только что доиграла.
#[derive(Debug, Clone)]
pub struct TimeSegment {
    pub(crate) start: i64,
    pub(crate) end: i64,
    pub(crate) no_with_filter: bool,
}

/// Ход по одному RSM-курзору, без временных границ внутри.
#[derive(Debug, Clone)]
struct RsmWalk {
    /// Текущий курсор (`<before/>`).
    cursor: Option<String>,
    /// Потолок диапазона: у `Latest` это `until`, у остальных — `None`.
    end: Option<i64>,
}

/// Механический ответ обхода на `<fin complete='false'/>`. Политика
/// («`Latest` — одна страница», «архив пройден», статус в ленту) остаётся у
/// [`MamEngine`]: автомат её не знает и знать не должен.
#[derive(Debug)]
pub(crate) enum WalkStep {
    /// Страница неполная и курсор ушёл вперёд — продолжить тем же запросом.
    Page(Box<XmppCommand>),
    /// Сервер повторил курсор (XEP-0059 §2.3): продолжение было бы вечным
    /// циклом по одной и той же странице.
    Stuck { cursor: String },
    /// Курсора нет (ни `<after/>`, ни `<first/>`) — продолжать нечем.
    Done,
}

/// Шаг, который проводной автомат уже сделал по пришедшему `<fin/>`.
///
/// Плоский брат [`WalkStep`]: он пересекает границу канала, а значит не может
/// везти `XmppCommand` — запрос уже ушёл на провод, вторично его отправлять
/// нечем.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireStep {
    /// Следующая страница того же обхода ушла на провод.
    Page,
    /// Ушёл следующий сегмент времени (нумерация прогресса — у провода).
    Segment,
    /// Сервер повторил курсор — соединение сняло обход.
    Stuck,
    /// Продолжения не было: курсор кончился или план исчерпан.
    Done,
}

/// Что провод сделал с `<fin/>` и чем он после этого стал.
///
/// Родился потому, что до Ш25 ход считали два автомата: этот же — на проводе,
/// и его копию (`MamSession::walker`) — движок в приложении. Результат
/// совпадал лишь потому, что оба получали одни и те же `<fin/>` в одном порядке
/// из одного неограниченного канала, а команды движка при живом обходе
/// глушились по ключу (`App::mam_wire_commands`). Совпадение по совпадению —
/// отвратительная опора: теперь движок принимает шаг провода и его автомат, а
/// сам не шагает вовсе, пока обход жив.
#[derive(Debug, Clone)]
pub struct WireReport {
    pub(crate) step: WireStep,
    /// Сегмент, страницу которого сервер только что доиграл (`None` — обход без
    /// time-range). Нужен движку как доказательство пустоты именно этого
    /// интервала: собственный автомат движка к этому моменту уже шагнул бы
    /// вперёд и показал следующий сегмент.
    pub(crate) finished: Option<TimeSegment>,
    /// Автомат в том состоянии, в котором он остался на проводе.
    pub(crate) walker: Box<MamWalker>,
    /// Строка о новом сегменте — её ждёт лента, а не журнал.
    pub(crate) progress: Option<String>,
}

/// Механика обхода архива: RSM-курсор, очередь сегментов времени и защита от
/// заевшего курсора.
///
/// Автомат намеренно не знает ни о буфере, ни о ленте, ни о реестре покрытия:
/// его переход — чистая функция от плана и пришедших `<fin/>`. Именно поэтому
/// один и тот же автомат способен вести провод и в `MamEngine`, и в XMPP-задаче
/// (П.20): страница обязана уходить сразу за `<fin/>`, а не тогда, когда GUI
/// соизволит проснуться от `poll(idle_ms)` и разгрести очередь событий.
///
/// `pub` (а не `pub(crate)`): план переезжает на провод внутри
/// [`XmppCommand::StartMamWalk`]. Поля при этом остаются приватными — снаружи
/// обхода не видно, только `next_page` с `next_segment`.
#[derive(Debug, Clone)]
pub struct MamWalker {
    /// Размер страницы, с которым обход начался (переносится в каждую
    /// продолженную страницу — конфиг за время обхода может измениться).
    page_size: u32,
    groupchat: bool,
    /// `Some` для режимов, ходящих по одному курсору (`Latest`, `SyncAll`,
    /// `FillGapsAll`); `None` для обхода сегментами и для одностраничных.
    rsm: Option<RsmWalk>,
    /// Очередь сегментов времени (`FillGaps`, `Expanding`). При отправке
    /// сегмент удаляется из начала.
    pending_segments: Vec<TimeSegment>,
    /// Сегмент, который запрашивается сейчас: по нему продолжается RSM-ход
    /// внутри сегмента и по нему же движок доказывает пустоту интервала.
    current_segment: Option<TimeSegment>,
    /// Сколько сегментов уже отправлено — нумерация в строке прогресса.
    completed_segments: usize,
    /// Курсор, по которому запрос уже уходил. Нужен, чтобы оборвать пагинацию,
    /// когда сервер отвечает тем же значением: иначе одна и та же страница
    /// вызывалась бы бесконечно.
    last_cursor: Option<String>,
}

impl MamWalker {
    /// Обход одним RSM-курсором вниз до `end` (`None` — до начала архива).
    fn rsm_walk(page_size: u32, groupchat: bool, end: Option<i64>) -> Self {
        Self {
            page_size,
            groupchat,
            rsm: Some(RsmWalk {
                cursor: Some(String::new()),
                end,
            }),
            pending_segments: vec![],
            current_segment: None,
            completed_segments: 0,
            last_cursor: None,
        }
    }

    /// Обход сегментами: `first` уходит сразу, `rest` ждут своей очереди.
    fn segments(
        page_size: u32,
        groupchat: bool,
        first: TimeSegment,
        rest: Vec<TimeSegment>,
    ) -> Self {
        Self {
            page_size,
            groupchat,
            rsm: None,
            pending_segments: rest,
            current_segment: Some(first),
            completed_segments: 0,
            last_cursor: None,
        }
    }

    /// Обход из одной страницы: продолжать нечем по построению (`Older`).
    fn single(page_size: u32, groupchat: bool) -> Self {
        Self {
            page_size,
            groupchat,
            rsm: None,
            pending_segments: vec![],
            current_segment: None,
            completed_segments: 0,
            last_cursor: None,
        }
    }

    /// Сегмент, идущий сейчас — нужен движку как доказательство пустоты
    /// интервала над ответом страницы, а XMPP-задаче — как поле `finished` в
    /// [`WireReport`] (его надо снять ДО шага: после шага автомат покажет уже
    /// следующий сегмент).
    pub(crate) fn current_segment(&self) -> Option<TimeSegment> {
        self.current_segment.clone()
    }

    fn has_pending_segments(&self) -> bool {
        !self.pending_segments.is_empty()
    }

    /// ExpandNext: дописать окно расширения и сделать его текущим. Счётчик
    /// отправленных сегментов не трогается — нумерация прогресса продолжается.
    fn push_segment(&mut self, current: TimeSegment, rest: Vec<TimeSegment>) {
        self.pending_segments.extend(rest);
        self.current_segment = Some(current);
    }

    /// Чем ответить на `<fin complete='false'/>`: курсор продолжения и запрос
    /// следующей страницы.
    ///
    /// Ход только backward: «вперёд» здесь не завязано — по сегментам времени
    /// шагает `FillGaps`, а внутри сегмента страницы всегда идут назад.
    pub(crate) fn next_page(
        &mut self,
        target: &Jid,
        rsm_after: Option<String>,
        rsm_first: Option<String>,
    ) -> WalkStep {
        // Курсор продолжения. Сервер вольнее в времени, чем в форме: на
        // range-запрос без RSM он вправе ответить страницей «сверху» и выдать
        // только `<first/>` — тогда остаток сегмента лежит НИЖЕ самого старого
        // id страницы, и продолжим backward-страницами внутри того же
        // time-range. Иначе (историческое поведение) сервер упрётся в «нет
        // курсора», сессия умрёт на середине сегмента, а обход дыры
        // рассыплется.
        let mut cont_before = false;
        let cursor = if self.rsm.is_some() {
            rsm_first.clone().or_else(|| rsm_after.clone())
        } else if rsm_after.is_some() {
            rsm_after.clone()
        } else {
            cont_before = rsm_first.is_some();
            rsm_first.clone()
        };

        let Some(cursor_val) = cursor else {
            return WalkStep::Done;
        };

        // XEP-0059 (§2.2–2.3) не обещает смены курсора: на самом старом (или
        // самом новом) uid сервер вправе отвечать тем же значением. Повторный
        // запрос по нему — тот же набор станций и та же страница навсегда.
        if self.last_cursor.as_deref() == Some(cursor_val.as_str()) {
            return WalkStep::Stuck {
                cursor: cursor_val,
            };
        }
        self.last_cursor = Some(cursor_val.clone());

        // A: один курсор на весь обход (Latest, SyncAll, FillGapsAll)
        if let Some(ref mut rsm) = self.rsm {
            rsm.cursor = Some(cursor_val.clone());
            return WalkStep::Page(Box::new(XmppCommand::RequestMam {
                to: target.clone(),
                max: self.page_size,
                start: None,
                end: rsm.end,
                groupchat: self.groupchat,
                no_with_filter: false,
                rsm_before: Some(cursor_val),
                rsm_after: None,
            }));
        }

        // B: time-range сегмент (FillGaps, Expand)
        if let Some(seg) = self.current_segment.clone() {
            let (rsm_before, rsm_after) = if cont_before {
                (Some(cursor_val.clone()), None)
            } else {
                (None, Some(cursor_val.clone()))
            };
            return WalkStep::Page(Box::new(XmppCommand::RequestMam {
                to: target.clone(),
                max: self.page_size,
                start: Some(seg.start),
                end: Some(seg.end),
                groupchat: self.groupchat,
                no_with_filter: seg.no_with_filter,
                rsm_before,
                rsm_after,
            }));
        }

        WalkStep::Done
    }

    /// Чем ответить на `<fin complete='true'/>`: следующим сегментом очереди,
    /// если он есть. Строка прогресса готовится здесь — тот, кто ведёт провод,
    /// обязан уметь объяснить пользователю, сколько осталось.
    pub(crate) fn next_segment(&mut self, target: &Jid) -> Option<(XmppCommand, String)> {
        if !self.has_pending_segments() {
            return None;
        }
        let seg = self.pending_segments.remove(0);
        self.completed_segments += 1;
        self.current_segment = Some(seg.clone());
        let current = self.completed_segments;
        let remaining = self.pending_segments.len();
        let msg = if remaining > 0 {
            format!(
                "→ Сегмент {current} [{} – {}], осталось {remaining}",
                fmt_ts(seg.start),
                fmt_ts(seg.end),
            )
        } else {
            format!(
                "→ Сегмент {current} [{} – {}], последний",
                fmt_ts(seg.start),
                fmt_ts(seg.end),
            )
        };
        let cmd = time_range_cmd(
            target,
            self.page_size,
            seg.start,
            seg.end,
            self.groupchat,
            seg.no_with_filter,
        );
        Some((cmd, msg))
    }
}

/// Режим сессии.
#[derive(Debug, Clone, PartialEq)]
enum MamMode {
    Latest { until: Option<i64> },
    SyncAll,
    Older { from: i64 },
    FillGaps { oldest: i64, now: i64 },
    FillGapsAll,
    Expanding,
}

/// Сессия для одного JID. Политика и учёт; механика хода — в `walker`.
#[derive(Debug)]
struct MamSession {
    mode: MamMode,
    /// Механика обхода: RSM-курсор, очередь сегментов, защита от заевшего
    /// курсора. Тот же автомат поедет в XMPP-задачу (П.20).
    walker: MamWalker,
    /// Счётчик раундов расширения.
    expand_rounds: u32,
    /// Пришли ли сообщения в fill-gap раунде.
    fill_got_msgs: bool,
    /// Архив полностью исчерпан.
    exhausted: bool,
    /// Сервер помечал эту выкладку нестабильной (`<fin stable='false'/>`,
    /// XEP-0313 §4.2). Пройденным такой архив не считается: см. `finish_session`.
    unstable: bool,
    /// Шаг, который по этому `<fin/>` уже сделало соединение (Ш25). Приезжает
    /// из XMPP-задачи `adopt_wire`'ом перед самим `MamFinished` и расходуется
    /// одним `on_finished`: движок принимает ход провода и его автомат вместо
    /// того, чтобы считать тот же шаг вторым автоматом.
    wire: Option<WireReport>,
}

// ---------------------------------------------------------------------------
// MamEngine
// ---------------------------------------------------------------------------

/// Чистая стейт-машина MAM.
#[derive(Debug)]
pub struct MamEngine {
    config: MamConfig,
    sessions: HashMap<String, MamSession>,
    /// JID'ы, для которых сервер подтвердил, что архив исчерпан.
    /// Хранится отдельно от сессий, потому что сессия удаляется при финише,
    /// а флаг exhausted должен жить до получения нового сообщения для этого JID.
    exhausted_jids: HashSet<String>,
    /// Штампы `(min, max)` станций доигравшейся страницы MAM по JID.
    /// Страница, вернувшая строки, доказывает пустоту интервала над своей
    /// самой свежей строкой вплоть до потолка запроса; на `on_finished`
    /// это превращается в запись реестра `query`.
    page_spans: HashMap<String, (i64, i64)>,
    /// Доказательство по сегменту целиком — см. [`SegEvidence`]. Нужен одним
    /// фактом: «из этого сегмента уже брали данные». Без него пустое
    /// продолжение неполной страницы выглядит как пустой сегмент, и дырой
    /// метится всё окно сегмента (в зелёном прогоне П.21 так родились девять
    /// ложных меток на 95-суточные окна, откуда успели взять по 50 станзов).
    seg_evidence: HashMap<String, SegEvidence>,
    /// Интервалы, о которых сервер уже спросили и он ответил: объединённые
    /// `(старт, конец]`. Активационное заполнение пустот обязано спрашивать
    /// только то, что ещё не спрашивали, иначе мёртвая дыра переопрашивается
    /// при каждой смене вкладки.
    query: HashMap<String, Vec<(i64, i64)>>,
    /// Подмножество `query`: интервалы, где сервер подтвердил пустоту — те самые
    /// дыры, что лежат метками в `mam_gaps`. В отличие от `query` они запрещают
    /// переотпрос сегмента; интервал, откуда пришли данные, переспрашивать можно
    /// (страница могла упереться в `max` и оставить строки неотданными).
    empty: HashMap<String, Vec<(i64, i64)>>,
}

/// Что движок знает об одном сегменте: его границы (сегмент опознаётся по ним,
/// поэтому отдельного сброса «начался новый сегмент» нет — пришли другие
/// границы, доказательство начинается заново) и штампы всех пришедших на него
/// страниц (`None`, пока ни одной станции).
#[derive(Debug, Clone)]
struct SegEvidence {
    seg: (i64, i64),
    span: Option<(i64, i64)>,
}

impl MamEngine {
    pub fn new(config: MamConfig) -> Self {
        Self {
            config,
            sessions: HashMap::new(),
            exhausted_jids: HashSet::new(),
            page_spans: HashMap::new(),
            seg_evidence: HashMap::new(),
            query: HashMap::new(),
            empty: HashMap::new(),
        }
    }

    // ---- Публичное API ----------------------------------------------------

    /// Обработать пользовательскую команду.
    pub fn handle_command(&mut self, cmd: MamUserCmd) -> MamResult {
        let jid_key = cmd.jid().to_bare().to_string();
        // Новый запрос — новая страница: собранные под старую сессию штампы
        // не должны переезжать в доказательство следующей.
        self.page_spans.remove(&jid_key);
        self.seg_evidence.remove(&jid_key);

        match cmd {
            MamUserCmd::Latest {
                jid,
                until,
                groupchat,
            } => {
                let sess = MamSession {
                    mode: MamMode::Latest { until },
                    walker: MamWalker::rsm_walk(self.config.page_size, groupchat, until),
                    expand_rounds: 0,
                    fill_got_msgs: false,
                    exhausted: false,
                    unstable: false,
                    wire: None,
                };
                // Первая страница — тот же backward-ход с пустым `<before/>`
                // (= «последняя страница до `until`»), что и у продолжений.
                let cmd = XmppCommand::RequestMam {
                    to: jid.clone(),
                    max: self.config.page_size,
                    start: None,
                    end: until,
                    groupchat,
                    no_with_filter: false,
                    rsm_before: Some(String::new()),
                    rsm_after: None,
                };
                self.sessions.insert(jid_key.clone(), sess);
                MamResult::event_and_cmd(MamEvent::SessionStarted { jid: jid_key }, cmd)
            }

            MamUserCmd::SyncAll { jid, groupchat } => {
                let walker = MamWalker::rsm_walk(self.config.page_size, groupchat, None);
                let sess = MamSession {
                    mode: MamMode::SyncAll,
                    walker: walker.clone(),
                    expand_rounds: 0,
                    fill_got_msgs: false,
                    exhausted: false,
                    unstable: false,
                    wire: None,
                };
                let cmd = initial_backward(&jid, self.config.page_size, groupchat, false);
                self.sessions.insert(jid_key.clone(), sess);
                MamResult::arming(walker, MamEvent::SessionStarted { jid: jid_key }, cmd)
            }

            MamUserCmd::Older {
                jid,
                from,
                groupchat,
            } => {
                let sess = MamSession {
                    mode: MamMode::Older { from },
                    // Одна страница до `from`: продолжать механически нечем,
                    // обход заведён как одностраничный.
                    walker: MamWalker::single(self.config.page_size, groupchat),
                    expand_rounds: 0,
                    fill_got_msgs: false,
                    exhausted: false,
                    unstable: false,
                    wire: None,
                };
                let cmd = XmppCommand::RequestMam {
                    to: jid.clone(),
                    max: self.config.page_size,
                    start: None,
                    end: Some(from),
                    groupchat,
                    no_with_filter: false,
                    // Курсор обратного хода обязателен: без `<before/>` запрос
                    // остаётся прямым, а прямой запрос с одним лишь `end` сервер
                    // вправе начать с САМОГО НАЧАЛА архива — Prosody так и делает
                    // (замер 2026-12-23 на комнате с историей 2019→2026: `/mam
                    // more` вместо вчерашних страниц принёс 50 станций 2019 года,
                    // а затем зациклился на `end`, равном самой ранней загруженной
                    // метке). Пустой `<before/>` = «последняя страница до `end`»
                    // (XEP-0059 §2.5) — тем же ходит `Latest`, и именно так
                    // `Latest` получает свежие страницы с обоих серверов стенда.
                    rsm_before: Some(String::new()),
                    rsm_after: None,
                };
                self.sessions.insert(jid_key.clone(), sess);
                MamResult::event_and_cmd(
                    MamEvent::Progress {
                        jid: jid_key,
                        message: "→ Запрашиваю более старые сообщения…".into(),
                    },
                    cmd,
                )
            }

            MamUserCmd::FillGaps {
                jid,
                oldest,
                now,
                groupchat,
            } => {
                // `with`-фильтр нужен всем сегментам, кроме комнатных: без
                // фильтра сервер отдаёт ВЕСЬ архив за интервал, и ответ
                // раскладывается по чужим буферам (замер 2026-12-23 на
                // ejabberd — `/mam fillgaps` в личном чате принёс реплики
                // контакта, которого в разговоре не было). Комнате фильтр не
                // нужен: она и есть цель запроса, а с фильтром часть сегментов
                // отвечает пусто.
                let (first_segment, remaining) =
                    build_segments(now, oldest, self.config.gap_fill_step_days, groupchat);
                // Все сегменты в pending; первый отправляем сразу
                let mut all: Vec<TimeSegment> = Vec::new();
                if let Some(seg) = first_segment {
                    all.push(seg);
                }
                all.extend(remaining);
                // Сегменты, про которые сервер уже сказал «пусто», не
                // переотпрашиваются: метка в ленте затем и ставится, чтобы
                // мёртвый интервал не всплывал при каждом `/mam fillgaps`.
                // Сегменты, откуда приходили данные, переспрашиваются свободно
                // — `is_gap_marked` знает только о подтверждённой пустоте.
                // `--force` снимает реестр до вызова — и обход идёт целиком.
                let covered = all
                    .iter()
                    .filter(|s| self.is_gap_marked(&jid_key, s.start, s.end))
                    .count();
                all.retain(|s| !self.is_gap_marked(&jid_key, s.start, s.end));
                if all.is_empty() {
                    return MamResult::with_event(MamEvent::Complete {
                        jid: jid_key,
                        message: if covered > 0 {
                            format!(
                                "ℹ Сервер уже подтверждал пустоту этого интервала ({covered} сегм.) — спрашивать нечего; --force переспросит."
                            )
                        } else {
                            "ℹ Пробел не найден.".into()
                        },
                    });
                }
                let first = all.remove(0);
                let walker =
                    MamWalker::segments(self.config.page_size, groupchat, first.clone(), all);
                let sess = MamSession {
                    mode: MamMode::FillGaps { oldest, now },
                    walker: walker.clone(),
                    expand_rounds: 0,
                    fill_got_msgs: false,
                    exhausted: false,
                    unstable: false,
                    wire: None,
                };
                self.sessions.insert(jid_key.clone(), sess);
                let cmd = time_range_cmd(
                    &jid,
                    self.config.page_size,
                    first.start,
                    first.end,
                    groupchat,
                    groupchat,
                );
                MamResult::arming(walker, MamEvent::SessionStarted { jid: jid_key }, cmd)
            }

            MamUserCmd::FillGapsAll { jid, groupchat } => {
                let walker = MamWalker::rsm_walk(self.config.page_size, groupchat, None);
                let sess = MamSession {
                    mode: MamMode::FillGapsAll,
                    walker: walker.clone(),
                    expand_rounds: 0,
                    fill_got_msgs: false,
                    exhausted: false,
                    unstable: false,
                    wire: None,
                };
                let cmd = initial_backward(&jid, self.config.page_size, groupchat, false);
                self.sessions.insert(jid_key.clone(), sess);
                MamResult::arming(walker, MamEvent::SessionStarted { jid: jid_key }, cmd)
            }

            MamUserCmd::Expand {
                jid,
                newest,
                oldest,
                groupchat,
            } => {
                let (first_segment, remaining) =
                    build_segments_desc(newest, oldest, self.config.gap_fill_step_days);
                // Все сегменты в pending; первый отправляем сразу
                let mut all: Vec<TimeSegment> = Vec::new();
                if let Some(seg) = first_segment {
                    all.push(seg);
                }
                all.extend(remaining);
                if all.is_empty() {
                    return MamResult::with_event(MamEvent::Complete {
                        jid: jid_key,
                        message: "ℹ Диапазон пуст.".into(),
                    });
                }
                let first = all.remove(0);
                let walker =
                    MamWalker::segments(self.config.page_size, groupchat, first.clone(), all);
                let sess = MamSession {
                    mode: MamMode::Expanding,
                    walker: walker.clone(),
                    expand_rounds: 0,
                    fill_got_msgs: false,
                    exhausted: false,
                    unstable: false,
                    wire: None,
                };
                self.sessions.insert(jid_key.clone(), sess);
                let cmd =
                    time_range_cmd(&jid, self.config.page_size, first.start, first.end, groupchat, false);
                MamResult::arming(walker, MamEvent::SessionStarted { jid: jid_key }, cmd)
            }

            MamUserCmd::ExpandNext {
                jid,
                start,
                end,
                groupchat,
            } => {
                // Продолжение расширения: добавляем сегменты и отправляем первый
                let (first_segment, remaining) =
                    build_segments_desc(start, end, self.config.gap_fill_step_days);
                let (cmd, walker) = match first_segment {
                    Some(seg) => {
                        // `page_size` вынесен до `entry`: замыканию
                        // `or_insert_with` нужен `self.config`, а `entry` уже
                        // держит изменяемое заимствование `self.sessions`.
                        let page_size = self.config.page_size;
                        let sess =
                            self.sessions
                                .entry(jid_key.clone())
                                .or_insert_with(|| MamSession {
                                    mode: MamMode::Expanding,
                                    walker: MamWalker::single(page_size, groupchat),
                                    expand_rounds: 0,
                                    fill_got_msgs: false,
                                    exhausted: false,
                                    unstable: false,
                                    wire: None,
                                });
                        sess.expand_rounds += 1;
                        sess.walker.push_segment(seg.clone(), remaining);
                        // Новое окно того же обхода едет на провод тем же
                        // планом: соединение заменит автомат, а счётчик
                        // отправленных страниц останется у него.
                        let cmd = time_range_cmd(
                            &jid,
                            self.config.page_size,
                            seg.start,
                            seg.end,
                            groupchat,
                            false,
                        );
                        (cmd, sess.walker.clone())
                    }
                    None => {
                        return MamResult::with_event(MamEvent::Complete {
                            jid: jid_key,
                            message: "ℹ Диапазон пуст.".into(),
                        })
                    }
                };
                MamResult::arming_cmd(walker, cmd)
            }
        }
    }

    /// Обработать `MamFinished`. `buf_msg_count` — текущее количество
    /// сообщений в буфере (нужно для expand-решения).
    pub fn on_finished(
        &mut self,
        target: &Jid,
        complete: bool,
        rsm_after: Option<String>,
        rsm_first: Option<String>,
        buf_msg_count: usize,
    ) -> MamResult {
        let key = target.to_bare().to_string();

        // Отчёт провода снимается ДО доказательства пустоты: движку нужен
        // сегмент, страницы которого только что доиграла, а его собственный
        // автомат к этому моменту шагнул бы дальше и показал следующий.
        let wire = self.sessions.get_mut(&key).and_then(|s| s.wire.take());

        // Пришедшая страница — ответ сервера про интервал над её самой свежей
        // строкой: там больше нет сообщений (выдача идёт от новых к старым,
        // потолок задан запросом). Пустая страница сегмента доказывает пустоту
        // самого сегмента. Доказательство заносится в реестр `query` ДО
        // разбора курсоров: ветки ниже возвращаются на середине, а доказано
        // уже всё, что страница видела.
        let info = self
            .sessions
            .get(&key)
            .filter(|sess| !sess.unstable)
            .map(|sess| {
                (
                    sess.mode.clone(),
                    wire
                        .as_ref()
                        .and_then(|r| r.finished.clone())
                        .or_else(|| sess.walker.current_segment()),
                )
            });
        let span = self.page_spans.remove(&key);
        let (claim, empty) = match (info, span) {
            (Some((MamMode::Latest { until: Some(u) }, _)), Some((_, mx))) => (Some((mx, u)), None),
            (Some((MamMode::Latest { until: None }, _)), Some((_, mx))) => {
                (Some((mx, now_ts())), None)
            }
            (Some((MamMode::Older { from }, _)), Some((_, mx))) => (Some((mx, from)), None),
            (Some((MamMode::FillGaps { .. }, Some(sg))), span)
            | (Some((MamMode::Expanding, Some(sg))), span) => {
                // Доказательство сегмента пополняется до разбора: неполная
                // страница с данными — тоже данные, и именно она запрещает
                // объявлять пустое продолжение пустотой всего окна.
                let had_data = self.took_from_segment(&key, sg.start, sg.end, span);
                match span {
                    Some((_, mx)) => (Some((mx, sg.end)), None),
                    // Ни одной станции на весь сегмент, а сегмент пройден до конца:
                    // это дыра, а не недоспрос. Только здесь метка и законна — у
                    // `Latest` нижней границы нет (просили «последние N», а не
                    // промежуток), поэтому пустой ответ на него пустотой архива не
                    // объявляет.
                    None if complete && !had_data => {
                        (Some((sg.start, sg.end)), Some((sg.start, sg.end)))
                    }
                    // Пустое продолжение неполной страницы: сервер назвал эту
                    // страницу полной, но из сегмента уже брали данные — значит
                    // курсор продолжения был мёртвый, а не архив кончился. Дыру на
                    // окно сегмента такое не подтверждает: метка запретила бы
                    // переспрашивать живой интервал до самого `--force`.
                    None if complete => {
                        tracing::warn!(
                            "MAM {key}: пустое продолжение неполной страницы — сегмент [{} – {}] дочитан не до конца, пустота не подтверждена",
                            fmt_ts(sg.start),
                            fmt_ts(sg.end)
                        );
                        (None, None)
                    }
                    None => (None, None),
                }
            }
            _ => (None, None),
        };
        if let Some(iv) = claim {
            self.record_queried(&key, iv);
        }
        if let Some(iv) = empty {
            self.record_empty(&key, iv);
        }
        let mut gap_event =
            empty.map(|(from, to)| MamEvent::GapConfirmed { jid: key.clone(), from, to });

        let Some(sess) = self.sessions.get_mut(&key) else {
            return MamResult::default();
        };

        // Шаг 0 (Ш25): обход ведёт соединение — механику решил провод, и его
        // слово последнее. Движок принимает автомат, оставшийся на проводе, и
        // выдаёт только политику: продолжения не просит (провод уже попросил),
        // строку о новом сегменте берёт его же, а «курсор заел» и «курсор
        // кончился» превращает в те же вердикты, что выдал бы сам. До этого
        // шага здесь считал второй автомат, и команда его глушилась по ключу.
        if let Some(report) = wire {
            sess.walker = *report.walker;
            match report.step {
                WireStep::Page => return MamResult::default().with_leading(gap_event),
                WireStep::Segment => {
                    let progress =
                        report
                            .progress
                            .map(|message| MamEvent::Progress {
                                jid: key.clone(),
                                message,
                            });
                    return MamResult::default()
                        .with_leading(progress)
                        .with_leading(gap_event);
                }
                WireStep::Stuck => {
                    tracing::warn!(
                        "MAM {key}: сервер повторил курсор на проводе — пагинация остановлена"
                    );
                    return self
                        .finish_session(&key, Ending::CursorStuck)
                        .with_leading(gap_event);
                }
                // Курсор кончился, а страница неполная — тот же исход, что у
                // собственного `WalkStep::Done` на шаге 1.
                WireStep::Done if !complete => {
                    return self
                        .finish_session(&key, Ending::NoCursor)
                        .with_leading(gap_event)
                }
                // План исчерпан честно (`complete='true'`): дальше обычный
                // путь — expand-политика и финализация.
                WireStep::Done => {}
            }
        }

        // Шаг 1: RSM-продолжение (неполная страница)
        if !complete {
            // Latest: только одна страница. Даже если сервер говорит, что
            // страниц больше, не продолжаем — пользователь хочет последние
            // N сообщений, а не весь архив.
            if matches!(sess.mode, MamMode::Latest { .. }) {
                return self.finish_session(&key, Ending::PageEnough);
            }

            // Механику хода (выбор курсора, ход по сегментам, защита от заевшего
            // курсора) ведёт `MamWalker` — тот же автомат, что ведёт провод из
            // XMPP-задачи (П.20). Здесь остаётся политика и формулировка конца:
            // ветки ниже решают, каким исходом закончить сессию.
            match sess.walker.next_page(target, rsm_after, rsm_first) {
                WalkStep::Page(cmd) => return MamResult::with_cmd(*cmd),
                WalkStep::Stuck { cursor } => {
                    tracing::warn!(
                        "MAM {key}: сервер повторил курсор {cursor:?} — пагинация остановлена"
                    );
                    return self.finish_session(&key, Ending::CursorStuck);
                }
                // Сервер сказал «неполная страница», но не дал курсора
                // (нет <after> и нет <first>) — продолжить нечем. Считаем
                // архив исчерпанным, не показываем «прервана».
                WalkStep::Done => return self.finish_session(&key, Ending::NoCursor),
            }
        }

        // Шаг 2: сегмент завершён (complete:true) → следующий сегмент
        if complete {
            if let Some((cmd, message)) = sess.walker.next_segment(target) {
                return MamResult::event_and_cmd(
                    MamEvent::Progress {
                        jid: key.clone(),
                        message,
                    },
                    cmd,
                )
                .with_leading(gap_event.take());
            }
        }

        // Шаг 3: Expand — если не хватает сообщений, сигнализируем App
        if sess.mode == MamMode::Expanding
            && self.config.min_messages > 0
            && sess.expand_rounds < self.config.max_expand_rounds
            && buf_msg_count < self.config.min_messages as usize
        {
            // App должен позвать ExpandNext с новым окном.
            // Возвращаем событие, но команду не шлём — App сам решит.
            return MamResult::with_event(
                MamEvent::Progress {
                    jid: key.clone(),
                    message: format!("⚠ В буфере только {buf_msg_count} сообщений из {} — нужен ещё один раунд расширения.", self.config.min_messages),
                }
            )
            .with_leading(gap_event.take());
        }

        // Шаг 4: финализация. До сюда доходит только `complete='true'`: все
        // ветки шага 1 возвращают раньше.
        self.finish_session(&key, Ending::Complete)
            .with_leading(gap_event)
    }

    /// Сервер отверг запрос (условия — RFC 6120 §8.3.3): снять сессию, не объявляя архив
    /// загруженным.
    ///
    /// `on_finished(complete: true)` здесь не годится: он ставит `exhausted`,
    /// а это «дошли до начала архива» — после `service-unavailable` флаг
    /// запретил бы любую повторную попытку, а пользователю показали бы
    /// «✓ Архив загружен» там, где не пришло ни одной станции.
    pub fn fail_session(&mut self, target: &Jid, reason: &str) -> MamResult {
        let key = target.to_bare().to_string();
        self.page_spans.remove(&key);
        if self.sessions.remove(&key).is_none() {
            return MamResult::default();
        }
        let mut result = MamResult::default();
        result.events.push(MamEvent::Complete {
            jid: key.clone(),
            message: format!("⚠ Архив недоступен: {reason}"),
        });
        result.events.push(MamEvent::SessionDone { jid: key });
        result
    }

    /// Провод сообщил, каким шагом он ответил на `<fin/>` (Ш25). Приложение
    /// зовёт это по `XmppEvent::MamWalkStepped`, который XMPP-задача шлёт
    /// непосредственно перед `MamFinished`, — значит к моменту `on_finished`
    /// отчёт уже лежит в сессии и порядок событий не важнее порядка каналов.
    ///
    /// `false` — сессии нет: обход идёт без движка (начальная выгрузка комнаты
    /// при `/join` её не заводит). Отчёт выбрасывается — заводить сессию ради
    /// него нечем, шагать по ней всё равно некому.
    pub fn adopt_wire(&mut self, target: &Jid, report: WireReport) -> bool {
        let key = target.to_bare().to_string();
        match self.sessions.get_mut(&key) {
            Some(sess) => {
                sess.wire = Some(report);
                true
            }
            None => {
                tracing::debug!("MAM {key}: шаг провода принят без движка — сессии нет");
                false
            }
        }
    }

    /// Сервер пометил выкладку нестабильной (`<fin stable='false'/>`,
    /// XEP-0313 §4.2). Отдельное событие, а не аргумент `on_finished`: флаг
    /// относится ко всей сессии, а `<fin/>` в ней бывает несколько (каждый
    /// сегмент и каждая страница), и достаточно одного нестабильного.
    ///
    /// Молча: решение «не считать архив пройденным» принимает
    /// [`Self::finish_session`], а пользователь видит это в итоговой строке —
    /// предупреждение на каждый сегмент только шумело бы в ленте.
    pub fn mark_unstable(&mut self, target: &Jid) {
        if let Some(sess) = self.sessions.get_mut(&target.to_bare().to_string()) {
            sess.unstable = true;
        }
    }

    /// Пришло сообщение для JID — отметить (нужно для fill_got_msgs).
    /// `ts` — штамп станции архива (для строк, приехавших не из MAM-страницы,
    /// — `None`): по нему собирается доказательство пустоты интервала,
    /// которое `on_finished` заносит в реестр `query`.
    pub fn note_message_arrived(&mut self, jid: &str, ts: Option<i64>) {
        if let Some(ts) = ts {
            self.page_spans
                .entry(jid.to_string())
                .and_modify(|(mn, mx)| {
                    *mn = (*mn).min(ts);
                    *mx = (*mx).max(ts);
                })
                .or_insert((ts, ts));
        }
        if let Some(sess) = self.sessions.get_mut(jid) {
            if matches!(sess.mode, MamMode::FillGaps { .. } | MamMode::FillGapsAll) {
                sess.fill_got_msgs = true;
            }
        }
    }

    /// Отметить страницу сегмента и ответить, были ли в нём данные ДО неё.
    ///
    /// Сегмент опознаётся по собственным границам: пришёл другой — доказательство
    /// начинается заново, отдельного «сегмент закончился» не нужно. Без этого
    /// движок судит о сегменте по его последней странице, а пустое продолжение
    /// неполной страницы для такого суда неотличимо от пустого архива.
    fn took_from_segment(
        &mut self,
        jid: &str,
        start: i64,
        end: i64,
        span: Option<(i64, i64)>,
    ) -> bool {
        let seg = (start, end);
        match self.seg_evidence.get_mut(jid) {
            Some(ev) if ev.seg == seg => {
                let had = ev.span.is_some();
                if let Some((mn, mx)) = span {
                    match ev.span {
                        Some((a, b)) => ev.span = Some((a.min(mn), b.max(mx))),
                        None => ev.span = Some((mn, mx)),
                    }
                }
                had
            }
            other => {
                match other {
                    Some(ev) => *ev = SegEvidence { seg, span },
                    None => {
                        self.seg_evidence
                            .insert(jid.to_string(), SegEvidence { seg, span });
                    }
                }
                false
            }
        }
    }

    /// Спрошен ли уже у сервера интервал `(from, to]` целиком: по нему
    /// приходил ответ и пустота подтверждена.
    pub fn is_covered(&self, jid: &str, from: i64, to: i64) -> bool {
        Self::covers(&self.query, jid, from, to)
    }

    /// Подтвердил ли сервер, что в интервале `(from, to]` брать нечего. Только
    /// такая метка запрещает переотпрос сегмента в `/mam fillgaps`: интервал,
    /// откуда пришли данные, переспрашивать можно — страница могла упереться в
    /// `max` и оставить строки неотданными.
    pub fn is_gap_marked(&self, jid: &str, from: i64, to: i64) -> bool {
        Self::covers(&self.empty, jid, from, to)
    }

    fn covers(
        map: &HashMap<String, Vec<(i64, i64)>>,
        jid: &str,
        from: i64,
        to: i64,
    ) -> bool {
        map.get(jid)
            .is_some_and(|ivs| ivs.iter().any(|(s, e)| *s <= from && *e >= to))
    }

    /// Засеять реестр покрытия разговора — постоянными пустотами из
    /// `History::all_mam_gaps` при старте и остатками базы после `--force`.
    ///
    /// Заменяет, а не дополняет: база — источник правды, а дописка сверху
    /// оставила бы в памяти интервалы, которые человек только что велел
    /// переспросить и которые из базы уже сняты.
    pub fn set_coverage(&mut self, jid: &str, ranges: Vec<(i64, i64)>) {
        self.query.remove(jid);
        self.empty.remove(jid);
        for iv in ranges {
            self.record_queried(jid, iv);
            self.record_empty(jid, iv);
        }
    }

    /// Занести пройденный интервал в реестр покрытия, склеивая пересекающиеся и
    /// смежные: `(a, b]` и `(b, c]` — это один пройденный `(a, c]`.
    fn record_queried(&mut self, jid: &str, iv: (i64, i64)) {
        Self::merge_interval(self.query.entry(jid.to_string()).or_default(), iv);
    }

    /// Занести подтверждённую пустоту — она же метка дыры в ленте и в `mam_gaps`.
    fn record_empty(&mut self, jid: &str, iv: (i64, i64)) {
        Self::merge_interval(self.empty.entry(jid.to_string()).or_default(), iv);
    }

    fn merge_interval(list: &mut Vec<(i64, i64)>, iv: (i64, i64)) {
        if iv.0 >= iv.1 {
            return;
        }
        list.push(iv);
        list.sort_unstable();
        let mut merged: Vec<(i64, i64)> = Vec::with_capacity(list.len());
        for cur in list.drain(..) {
            match merged.last_mut() {
                // `(a, b]` + `(b, c]`: касание границ — это непрерывный путь.
                Some(last) if cur.0 <= last.1 => last.1 = last.1.max(cur.1),
                _ => merged.push(cur),
            }
        }
        *list = merged;
    }

    /// Есть ли активная сессия для JID?
    pub fn has_session(&self, jid: &str) -> bool {
        self.sessions.contains_key(jid)
    }

    /// Исчерпан ли архив для JID?
    pub fn is_exhausted(&self, jid: &str) -> bool {
        self.exhausted_jids.contains(jid) || self.sessions.get(jid).is_some_and(|s| s.exhausted)
    }

    /// Сбросить флаг исчерпания (при получении нового сообщения от сервера).
    pub fn clear_exhausted(&mut self, jid: &str) {
        self.exhausted_jids.remove(jid);
    }

    /// Есть ли активная fill-gap сессия для JID?
    pub fn is_filling(&self, jid: &str) -> bool {
        self.sessions
            .get(jid)
            .is_some_and(|s| matches!(s.mode, MamMode::FillGaps { .. } | MamMode::FillGapsAll))
    }

    /// Есть ли активная expand-сессия для JID?
    pub fn is_expanding(&self, jid: &str) -> bool {
        self.sessions
            .get(jid)
            .is_some_and(|s| s.mode == MamMode::Expanding)
    }

    /// Сбросить всё состояние engine для JID: сессию + exhausted.
    /// Нужно при `/close`, чтобы при повторном открытии слался свежий Latest.
    pub fn clear_jid_state(&mut self, jid: &str) {
        let bare = jid
            .parse::<Jid>()
            .map(|j| j.to_bare().to_string())
            .unwrap_or_else(|_| jid.to_string());
        self.sessions.remove(&bare);
        self.exhausted_jids.remove(&bare);
    }

    /// Обновить min_messages в конфиге (вызывается после создания App).
    pub fn set_min_messages(&mut self, val: u32) {
        self.config.min_messages = val;
    }

    /// Перенести `[account.mam]` в живой движок — единственная дорога, по которой
    /// пользовательские регуляторы до него доходят.
    ///
    /// `App::new` о `[account.mam]` не знает ничего (ему отдаётся только
    /// `UiConfig`, из него — `history_gap_fill_*`), поэтому движок строится с
    /// дефолтным `page_size`, а сюда приходит уже собранная пара. `max_stanzas`
    /// — размер страницы RSM, которой ходит и `Latest`, и `SyncAll`, и
    /// `Expand`; `0` означает «без лимита» (так обещано в примере конфига) и
    /// специальной обработки не получает: `mam_query_xml` при `max = 0` не шлёт
    /// `<set/>` вовсе, курсора сервер не вернёт, и выгрузка кончится одной
    /// страницей — ровно то, что обещано, а не тихая подмена дефолтом.
    pub fn apply_user_config(&mut self, max_stanzas: u32, min_messages: u32) {
        self.config.page_size = max_stanzas;
        self.config.min_messages = min_messages;
    }

    /// Доступ к конфигу (только чтение).
    pub fn config(&self) -> &MamConfig {
        &self.config
    }
}

// ---- Внутренние методы ---------------------------------------------------

/// Чем закончилась выгрузка. Статус в ленте и флаг «архив пройден» — разные
/// следствия одного события, поэтому и задаются одним смыслом, а не булевой
/// переживкой: `<fin complete='false'/>` без курсора штатен для ленты
/// («продолжать нечем»), но архива до начала не касается.
enum Ending {
    /// `<fin complete='true'/>` — сервер отдал всё запрошенное (XEP-0313 §4.2).
    Complete,
    /// Страница неполная, но курсора нет (ни `<after/>`, ни `<first/>`):
    /// продолжить нечем, а значит с точки зрения ленты это последняя страница.
    NoCursor,
    /// Сервер повторил курсор — пагинация встала на месте (XEP-0059 §2.3).
    CursorStuck,
    /// `Latest`: за одной страницей и приходили.
    PageEnough,
}

impl MamEngine {
    fn finish_session(&mut self, key: &str, ending: Ending) -> MamResult {
        let mut result = MamResult::default();

        let base = match ending {
            Ending::Complete | Ending::PageEnough | Ending::NoCursor => {
                "✓ Архив загружен.".to_string()
            }
            Ending::CursorStuck => "→ Загрузка архива прервана.".to_string(),
        };

        if let Some(sess) = self.sessions.remove(key) {
            let msg = if sess.unstable {
                // Не «галочка», а предупреждение: сервер сам сказал, что
                // результаты могут измениться (XEP-0313 §4.2).
                "⚠ Архив загружен, но сервер помечает результаты нестабильными — \
                 при следующем открытии сверим заново."
                    .to_string()
            } else {
                base
            };
            let walked = match sess.mode {
                // `Older` — одна страница до `end`: страница полна не значит
                // «архив кончился», он мог кончиться только на границе окна.
                MamMode::Older { .. } => false,
                // XEP-0313 §4.2: `complete='true'` означает, что дальнейшая
                // пагинация запрошенным данным не нужна. Для полной
                // синхронизации запрошены все данные — значит архив и вправду
                // пройден. Без этого атрибута курс мы где-то посредине, а
                // `exhausted` заморозил бы синхронизацию до `/mam reset`.
                MamMode::SyncAll => matches!(ending, Ending::Complete),
                // Остальные окна (`Latest`, `Expand`, `FillGaps*`) — попытка
                // на этот интервал исчерпана: повторяем её только по явной
                // команде либо когда сервер сам сказал, что данных больше нет.
                _ => true,
            };
            // Нестабильную выкладку надо переспросить (§4.2), а `exhausted`
            // ровно это и запрещает — до `/mam reset` или перезапуска.
            if walked && !sess.unstable {
                self.exhausted_jids.insert(key.to_string());
            }

            result.events.push(MamEvent::Complete {
                jid: key.to_string(),
                message: msg,
            });
            result.events.push(MamEvent::SessionDone {
                jid: key.to_string(),
            });
        }
        result
    }
}

// ---- Вспомогательные функции ---------------------------------------------

impl MamUserCmd {
    fn jid(&self) -> &Jid {
        match self {
            MamUserCmd::Latest { jid, .. } => jid,
            MamUserCmd::SyncAll { jid, .. } => jid,
            MamUserCmd::Older { jid, .. } => jid,
            MamUserCmd::FillGaps { jid, .. } => jid,
            MamUserCmd::FillGapsAll { jid, .. } => jid,
            MamUserCmd::Expand { jid, .. } => jid,
            MamUserCmd::ExpandNext { jid, .. } => jid,
        }
    }
}

/// Потолок числа сегментов одного обхода (`FillGaps`/`Expand`). Суточный шаг
/// на дыре в год — это 365 последовательных запросов: активация вкладки или
/// жест прокрутки не должны стоить года переписки с сервером. Когда диапазон
/// шире `30 × шаг`, шаг расширяется до потолка; содержимое плотных сегментов
/// от этого не теряется — внутри сегмента продолжает работать RSM-пагинация.
const MAX_WALK_SEGMENTS: i64 = 30;

/// Реальный шаг сегментации: настроенный, но не мельче потолка сегментов.
/// `span` — положительная ширина диапазона.
fn walk_step(step_days: u64, span: i64) -> i64 {
    let base = (step_days.max(1) as i64) * 86_400;
    base.max(span.saturating_add(MAX_WALK_SEGMENTS - 1) / MAX_WALK_SEGMENTS)
}

/// Собрать сегменты от `end` вниз к `start_end` (для forward-fill).
fn build_segments(
    end: i64,
    start_end: i64,
    step_days: u64,
    no_with_filter: bool,
) -> (Option<TimeSegment>, Vec<TimeSegment>) {
    if end <= start_end {
        return (None, vec![]);
    }
    let step = walk_step(step_days, end - start_end);
    let mut cur = end;
    let mut first = None;
    let mut remaining = vec![];
    while cur > start_end {
        let seg_start = (cur - step).max(start_end);
        let seg = TimeSegment {
            start: seg_start,
            end: cur,
            no_with_filter,
        };
        if first.is_none() {
            first = Some(seg);
        } else {
            remaining.push(seg);
        }
        cur = seg_start;
    }
    (first, remaining)
}

/// Собрать сегменты от `start` вверх к `end` (для expand).
fn build_segments_desc(
    start: i64,
    end: i64,
    step_days: u64,
) -> (Option<TimeSegment>, Vec<TimeSegment>) {
    if start >= end {
        return (None, vec![]);
    }
    let step = walk_step(step_days, end - start);
    let mut cur = start;
    let mut first = None;
    let mut remaining = vec![];
    while cur < end {
        let seg_end = (cur + step).min(end);
        let seg = TimeSegment {
            start: cur,
            end: seg_end,
            no_with_filter: false,
        };
        if first.is_none() {
            first = Some(seg);
        } else {
            remaining.push(seg);
        }
        cur = seg_end;
    }
    (first, remaining)
}

/// Создать XMPP-команду для начального backward-запроса (`<before/>`).
fn initial_backward(to: &Jid, max: u32, groupchat: bool, no_with_filter: bool) -> XmppCommand {
    XmppCommand::RequestMam {
        to: to.clone(),
        max,
        start: None,
        end: None,
        groupchat,
        no_with_filter,
        rsm_before: Some(String::new()),
        rsm_after: None,
    }
}

/// Текущий unix-таймстамп — потолок запроса, когда пользователь его не назвал.
fn now_ts() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

/// Полное форматирование unix-таймстампа для прогресс-сообщения.
fn fmt_ts(ts: i64) -> String {
    use time::OffsetDateTime;
    OffsetDateTime::from_unix_timestamp(ts)
        .map(|dt| {
            let local = dt.to_offset(crate::xmpp::util::display_offset());
            format!(
                "{}-{:02}-{:02} {:02}:{:02}",
                local.year(),
                local.month() as u8,
                local.day(),
                local.hour(),
                local.minute(),
            )
        })
        .unwrap_or_else(|_| ts.to_string())
}

/// Создать XMPP-команду для time-range запроса.
fn time_range_cmd(
    to: &Jid,
    max: u32,
    start: i64,
    end: i64,
    groupchat: bool,
    no_with_filter: bool,
) -> XmppCommand {
    XmppCommand::RequestMam {
        to: to.clone(),
        max,
        start: Some(start),
        end: Some(end),
        groupchat,
        no_with_filter,
        // Окно сегмента спрашивается backward-ходом: пустой `<before/>` = «последняя
        // страница до `end`» (XEP-0059 §2.5). Range-запрос без RSM выглядит
        // нейтральным, но началом он не управляет: Prosody отвечает страницей с
        // САМОГО ДРЕВНЕГО конца окна (замер 26-12-2026: окно в 263 станза вернуло
        // 50 древнейших, `<first/>` = древнейший id), остаток лежит ВЫШЕ, а
        // продолжение `<before>` по `<first/>` уходит за `start` и возвращается
        // пустым с `complete='true'` — автомат читает это как «дочитали». Тем же
        // ходом живут `Latest` и `Older`, и тот же замер закрывает окно целиком:
        // 263 станза семью backward-страницами, без дублей.
        rsm_before: Some(String::new()),
        rsm_after: None,
    }
}

// ---------------------------------------------------------------------------
// Контекст команды архива
// ---------------------------------------------------------------------------

/// Куда идёт команда архива: в один разговор или во все сразу.
///
/// `All` несёт список целей, а не остаётся пустым маркером: глобальный режим
/// обязан послать **по одному запросу на цель** (каждый со своим `with`),
/// поэтому список целей — часть решения о контексте, а не забота вызывающего
/// кода. «Всем сразу без `with`» — это ровно та ошибка, из-за которой
/// `/mam fillgaps` в одном чате тянул архив по всем контактам.
#[derive(Debug, Clone, PartialEq)]
pub enum MamScope {
    /// Один разговор: выбрана его вкладка или адрес пришёл аргументом.
    One(Jid),
    /// Все контакты и комнаты — специальной вкладке (Status, Hotlist,
    /// незнакомцы…) адрес брать неоткуда.
    All(Vec<Jid>),
}

impl MamScope {
    /// Цели, которым уйдёт запрос.
    pub fn targets(&self) -> Vec<Jid> {
        match self {
            MamScope::One(jid) => vec![jid.clone()],
            MamScope::All(jids) => jids.clone(),
        }
    }
}

/// Почему контекст не определился.
#[derive(Debug, Clone, PartialEq)]
pub enum MamScopeError {
    /// Ни активной вкладки с адресом, ни аргумента.
    NoTarget,
    /// Аргумент не адрес и не набирается ни в одной подсказке.
    Unknown(String),
}

impl MamScopeError {
    /// Готовая строка в ленту: отказ обязан называть, чего не хватило, —
    /// молчаливый «ничего не произошло» человек читает как «команда сломалась».
    pub fn message(&self) -> String {
        match self {
            MamScopeError::NoTarget => "ℹ Архив: нет адреса — откройте вкладку \
                                        контакта или передайте JID (/mam fillgaps <jid>)."
                .to_string(),
            MamScopeError::Unknown(arg) => format!(
                "ℹ Архив: '{arg}' не похоже на адрес и не находится среди контактов и комнат."
            ),
        }
    }
}

/// Кандидаты глобального режима: контакты и комнаты одним списком, контакты
/// вперёд, дубли (комната есть и в ростере, и в закладках) — один раз.
fn known_targets(contacts: &[String], rooms: &[String]) -> Vec<Jid> {
    let mut out: Vec<Jid> = Vec::new();
    for raw in contacts.iter().chain(rooms.iter()) {
        let Ok(jid) = raw.parse::<Jid>() else {
            continue;
        };
        if !out.iter().any(|seen| seen.to_bare() == jid.to_bare()) {
            out.push(jid);
        }
    }
    out
}

/// Список, по которому подбирается аргумент: контакты и комнаты вместе —
/// комната не хуже контакта, и `/mam history dev` обязан найти и комнату.
/// Он же список Tab-подсказки (`completion`): Tab и разбор команды обязаны
/// предлагать одно и то же, иначе дополнение обещает невыполнимое.
pub(crate) fn candidate_list(contacts: &[String], rooms: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in contacts.iter().chain(rooms.iter()) {
        if !out.iter().any(|seen| seen == raw) {
            out.push(raw.clone());
        }
    }
    out
}

/// Разобрать аргумент команды архива: точный адрес или fzf-подсказка по
/// контактам **и** конференциям.
///
/// Полный адрес принимается как есть, даже если его нет в ростере: ростер —
/// подсказка, а не белый список, и историю можно просить у того, с кем
/// разговор был давно. Аргумент без `@` набирается сначала по узлу адреса
/// (localpart): `peer` найдёт `peer@localhost`, а `dev` найдёт и контакт, и
/// комнату `dev@conf` — контакты впереди, порядок списка предсказуем. Если узел
/// не угадан, смотрим на адрес целиком, но берём только единственное
/// совпадение: под `localhost` живёт сколько угодно контактов, и первый по
/// оценке был бы ровно тем «рандомом», против которого этот разбор.
pub fn resolve_jid_arg(arg: &str, contacts: &[String], rooms: &[String]) -> Result<Jid, MamScopeError> {
    let arg = arg.trim();
    if arg.is_empty() {
        return Err(MamScopeError::NoTarget);
    }
    if arg.contains('@') {
        if let Ok(jid) = arg.parse::<Jid>() {
            return Ok(jid);
        }
    }
    let candidates = candidate_list(contacts, rooms);
    // Точное совпадение бьёт подсказку: адрес из таблицы или скопированный из
    // лога не должен «улучшиться» до чужого разговора с похожим узлом.
    if let Some(exact) = candidates
        .iter()
        .find(|c| c.eq_ignore_ascii_case(arg))
        .or_else(|| {
            candidates.iter().find(|c| {
                c.parse::<Jid>()
                    .ok()
                    .and_then(|j| j.node().map(|n| n.eq_ignore_ascii_case(arg)))
                    .unwrap_or(false)
            })
        })
    {
        return exact
            .parse::<Jid>()
            .map_err(|_| MamScopeError::Unknown(arg.to_string()));
    }
    let by_node = crate::fuzzy::rank_by(&candidates, arg, |c| match c.split_once('@') {
        Some((node, _)) => node,
        None => c.as_str(),
    });
    if let Some(first) = by_node.first() {
        return first
            .parse::<Jid>()
            .map_err(|_| MamScopeError::Unknown(arg.to_string()));
    }
    // Узел не угадан — пробуем адрес целиком: `conference` обязано найти
    // `dev@conference.localhost`. Берём ровно одно совпадение: под одним доменом
    // живёт сколько угодно контактов, и первый по оценке был бы ровно тем
    // «рандомом», против которого этот разбор.
    let by_domain = crate::fuzzy::rank_by(&candidates, arg, |c| c.as_str());
    match by_domain.as_slice() {
        [only] => only
            .parse::<Jid>()
            .map_err(|_| MamScopeError::Unknown(arg.to_string())),
        _ => Err(MamScopeError::Unknown(arg.to_string())),
    }
}

/// Глобальный режим по требованию: `/mam history --all` просит архив у всех
/// целей из любой вкладки — в том из клада контакта, где контекст сам по себе
/// сузил бы запрос до одного разговора.
pub fn mam_all_targets(contacts: &[String], rooms: &[String]) -> Result<MamScope, MamScopeError> {
    let targets = known_targets(contacts, rooms);
    if targets.is_empty() {
        return Err(MamScopeError::NoTarget);
    }
    Ok(MamScope::All(targets))
}

/// Контекст команды архива: одна вкладка — один разговор, специальная вкладка
/// — все контакты и комнаты, аргумент перебивает и то и другое.
///
/// Развязка чистая нарочно: решение «кого просить» не должно зависеть от
/// того, успел ли человек переключить вкладку, пока летел ответ архива.
pub fn mam_scope(
    active_kind: BufferKind,
    active_jid: Option<&str>,
    arg: &str,
    contacts: &[String],
    rooms: &[String],
) -> Result<MamScope, MamScopeError> {
    let arg = arg.trim();
    if !arg.is_empty() {
        return resolve_jid_arg(arg, contacts, rooms).map(MamScope::One);
    }
    match active_kind {
        BufferKind::Chat | BufferKind::Muc => {
            let raw = active_jid.ok_or(MamScopeError::NoTarget)?;
            raw.parse::<Jid>()
                .map(MamScope::One)
                .map_err(|_| MamScopeError::NoTarget)
        }
        BufferKind::Hotlist
        | BufferKind::Status
        | BufferKind::Debug
        | BufferKind::Search
        | BufferKind::Bookmarks
        | BufferKind::Strangers => {
            let targets = known_targets(contacts, rooms);
            if targets.is_empty() {
                return Err(MamScopeError::NoTarget);
            }
            Ok(MamScope::All(targets))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_jid(s: &str) -> Jid {
        s.parse().unwrap()
    }

    #[test]
    fn test_latest_creates_backward_cmd() {
        let mut eng = MamEngine::new(MamConfig::default());
        let jid = make_jid("bob@example.org");
        let result = eng.handle_command(MamUserCmd::Latest {
            jid: jid.clone(),
            until: None,
            groupchat: false,
        });
        assert_eq!(result.commands.len(), 1);
        let cmd = &result.commands[0];
        if let XmppCommand::RequestMam {
            to,
            max,
            start,
            end,
            rsm_before,
            rsm_after,
            ..
        } = cmd
        {
            assert_eq!(to.to_string(), "bob@example.org");
            assert_eq!(*max, 50);
            assert!(start.is_none());
            assert!(end.is_none());
            // Backward: rsm_before = "" (последняя страница)
            assert_eq!(
                rsm_before.as_deref(),
                Some(""),
                "Latest должен быть backward (rsm_before=\"\")"
            );
            assert!(rsm_after.is_none());
        } else {
            panic!("expected RequestMam");
        }
        assert!(result
            .events
            .iter()
            .any(|e| matches!(e, MamEvent::SessionStarted { .. })));
    }

    #[test]
    fn test_syncall_creates_backward_cmd() {
        let mut eng = MamEngine::new(MamConfig::default());
        let jid = make_jid("bob@example.org");
        let result = eng.handle_command(MamUserCmd::SyncAll {
            jid: jid.clone(),
            groupchat: false,
        });
        assert_eq!(result.commands.len(), 1);
        let cmd = &result.commands[0];
        if let XmppCommand::RequestMam {
            rsm_before,
            rsm_after,
            ..
        } = cmd
        {
            assert_eq!(
                rsm_before.as_deref(),
                Some(""),
                "SyncAll должен слать <before/>"
            );
            assert!(rsm_after.is_none());
        } else {
            panic!("expected RequestMam");
        }
    }

    #[test]
    fn test_fillgaps_splits_range() {        let mut eng = MamEngine::new(MamConfig {
            gap_fill_step_days: 1,
            ..Default::default()
        });
        let jid = make_jid("bob@example.org");
        let now = 1_800_000_000i64;
        let oldest = 1_700_000_000i64; // ~11.6 days
        let result = eng.handle_command(MamUserCmd::FillGaps {
            jid: jid.clone(),
            oldest,
            now,
            groupchat: false,
        });
        assert_eq!(result.commands.len(), 1, "должен быть 1 первый сегмент");
        // Проверяем, что сессия создана с pending_segments
        let key = jid.to_bare().to_string();
        let sess = eng.sessions.get(&key).expect("сессия должна существовать");
        assert!(
            !sess.walker.pending_segments.is_empty(),
            "должны быть отложенные сегменты"
        );
    }

    #[test]
    fn test_on_finished_continues_rsm() {
        let mut eng = MamEngine::new(MamConfig::default());
        let jid = make_jid("bob@example.org");
        eng.handle_command(MamUserCmd::SyncAll {
            jid: jid.clone(),
            groupchat: false,
        });

        // Симулируем MamFinished с cursor
        let result = eng.on_finished(&jid, false, Some("cursor-123".into()), None, 0);
        assert_eq!(result.commands.len(), 1, "должен быть RSM-продолжение");
        if let Some(XmppCommand::RequestMam {
            rsm_before,
            rsm_after,
            ..
        }) = result.commands.first()
        {
            assert_eq!(
                rsm_before.as_deref(),
                Some("cursor-123"),
                "backward: rsm_before должен быть cursor"
            );
            assert!(rsm_after.is_none());
        } else {
            panic!("expected RequestMam");
        }
    }

    /// `[account.mam] max_stanzas` обязан доезжать до движка: размер страницы,
    /// по которой ходит `MamEngine`, — это он и есть, а не захардкоженные 50, о
    /// которых человек в конфиге ничего не просил. До фикса значение читалось
    /// ровно в одном месте (комнатный запрос на коннекте), и с `max_stanzas =
    /// 1000` пагинация продолжала ходить по 50, а `/mam status` рапортовал
    /// «page size: 50».
    #[test]
    fn test_the_engine_pages_at_the_configured_max_stanzas() {
        let mut eng = MamEngine::new(MamConfig::default());
        assert_eq!(eng.config().page_size, 50, "дефолт движка");
        eng.apply_user_config(250, 7);
        assert_eq!(eng.config().page_size, 250, "max_stanzas → page_size");
        assert_eq!(
            eng.config().min_messages, 7,
            "min_messages доезжает тем же вызовом — два регулятора, одна дорога"
        );
        // 0 = «unlimited», как обещано в xmpp-tui.example.toml: `<set/>` тогда
        // не уходит вовсе (`mam_query_xml` пишет его только при max > 0),
        // курсора сервер не даст — движок отдаёт одну страницу всем.
        eng.apply_user_config(0, 0);
        assert_eq!(eng.config().page_size, 0, "0 не подменяется дефолтом");
    }

    #[test]
    fn test_on_finished_completes_session() {
        let mut eng = MamEngine::new(MamConfig::default());
        let jid = make_jid("bob@example.org");
        eng.handle_command(MamUserCmd::SyncAll {
            jid: jid.clone(),
            groupchat: false,
        });

        let key = jid.to_bare().to_string();
        assert!(eng.sessions.contains_key(&key));

        // complete=true без cursor — завершаем
        let result = eng.on_finished(&jid, true, None, None, 0);
        assert!(result
            .events
            .iter()
            .any(|e| matches!(e, MamEvent::Complete { .. })));
        assert!(result
            .events
            .iter()
            .any(|e| matches!(e, MamEvent::SessionDone { .. })));
        // Сессия должна быть удалена
        assert!(!eng.sessions.contains_key(&key));
    }

    // --- контекст команды архива (П.5) ---

    fn contacts() -> Vec<String> {
        vec!["peer@localhost".into(), "dev@host".into()]
    }

    fn rooms() -> Vec<String> {
        vec![
            "dev@conf.example".into(),
            "bots@conference.localhost".into(),
        ]
    }

    /// Выбрана вкладка контакта — просить архив надо у него одного: ровно это
    /// и сломано было в живом прогоне (см. `docs/PLAN-2026-12-22.md`, П.5).
    #[test]
    fn test_команды_mam_работают_по_выбранному_контакту() {
        let scope = mam_scope(
            BufferKind::Chat,
            Some("peer@localhost"),
            "",
            &contacts(),
            &rooms(),
        );
        assert_eq!(
            scope,
            Ok(MamScope::One(make_jid("peer@localhost"))),
            "вкладка контакта — один разговор, а не список всех"
        );

        let room = mam_scope(
            BufferKind::Muc,
            Some("bots@conference.localhost"),
            "",
            &contacts(),
            &rooms(),
        );
        assert_eq!(
            room,
            Ok(MamScope::One(make_jid("bots@conference.localhost"))),
            "комната — тоже один разговор"
        );
    }

    /// Специальной вкладке адрес брать неоткуда, поэтому она работает глобально
    /// — но списком целей, а не «одним запросом без `with`».
    #[test]
    fn test_без_выбранного_контакта_режим_глобальный() {
        for kind in [BufferKind::Status, BufferKind::Hotlist, BufferKind::Strangers] {
            let scope = mam_scope(kind, None, "", &contacts(), &rooms())
                .unwrap_or_else(|e| panic!("{kind:?}: {}", e.message()));
            let MamScope::All(targets) = &scope else {
                panic!("{kind:?} без адреса обязана давать All, получено {scope:?}");
            };
            assert_eq!(
                targets.iter().map(|j| j.to_string()).collect::<Vec<_>>(),
                vec![
                    "peer@localhost",
                    "dev@host",
                    "dev@conf.example",
                    "bots@conference.localhost"
                ],
                "глобально = контакты + комнаты, по одному запросу на цель"
            );
        }
        // `--all` из клада контакта — тот же список: флаг выключает контекст.
        let forced = mam_all_targets(&contacts(), &rooms()).expect("--all обязан найти цели");
        assert_eq!(
            forced.targets(),
            mam_scope(BufferKind::Status, None, "", &contacts(), &rooms())
                .expect("глобальный режим")
                .targets(),
            "`--all` и служебная вкладка — один и тот же список целей"
        );
        assert!(
            mam_all_targets(&[], &[]).is_err(),
            "просить не у кого — это отказ, а не пустой запрос"
        );
    }

    #[test]
    fn test_аргумент_jid_перебивает_выбранную_вкладку() {
        let scope = mam_scope(
            BufferKind::Chat,
            Some("peer@localhost"),
            "alice@example.org",
            &contacts(),
            &rooms(),
        );
        assert_eq!(
            scope,
            Ok(MamScope::One(make_jid("alice@example.org"))),
            "аргумент важнее активной вкладки"
        );

        let scope = mam_scope(
            BufferKind::Status,
            None,
            "peer@localhost",
            &contacts(),
            &rooms(),
        );
        assert_eq!(
            scope,
            Ok(MamScope::One(make_jid("peer@localhost"))),
            "адрес, названный из Status, — один разговор, а не все сразу"
        );
    }

    /// Подбор смотрит в контакты и в комнаты одними руками: `/mam history conf`
    /// обязан найти комнату, а `/mam history dev` — не потеряться между двумя
    /// списками.
    #[test]
    fn test_адрес_резолвится_по_подсказке_между_контактами_и_комнатами() {
        let resolve = |arg: &str| {
            resolve_jid_arg(arg, &contacts(), &rooms())
                .ok()
                .map(|j| j.to_string())
        };
        assert_eq!(
            resolve("dev").as_deref(),
            Some("dev@host"),
            "узлы совпали — контакты впереди, порядок списка предсказуем"
        );
        assert_eq!(
            resolve("bots").as_deref(),
            Some("bots@conference.localhost"),
            "комната находится по узлу так же, как контакт"
        );
        assert_eq!(
            resolve("conference").as_deref(),
            Some("bots@conference.localhost"),
            "подсказка по домену комнаты тоже работает"
        );
    }

    /// Отказ обязан называть, чего не хватило: молчание человек читает как
    /// «команда сработала, просто ничего не приехало».
    #[test]
    fn test_неизвестный_jid_из_аргумента_не_молчит() {
        let err = resolve_jid_arg("zzz", &contacts(), &rooms()).unwrap_err();
        assert_eq!(err, MamScopeError::Unknown("zzz".into()));
        assert!(
            err.message().contains("zzz"),
            "отказ называет, что именно не нашлось: {}",
            err.message()
        );

        assert_eq!(
            resolve_jid_arg("localhost", &contacts(), &rooms()).unwrap_err(),
            MamScopeError::Unknown("localhost".into()),
            "домен без узла — не адрес: иначе он обнулил бы весь подбор"
        );

        assert_eq!(
            mam_scope(BufferKind::Chat, None, "", &contacts(), &rooms()).unwrap_err(),
            MamScopeError::NoTarget,
            "вкладка без адреса и без аргумента"
        );
        assert_eq!(
            mam_scope(BufferKind::Status, None, "", &[], &[]).unwrap_err(),
            MamScopeError::NoTarget,
            "глобально просить не у кого — это отказ, а не пустой запрос"
        );
    }
}

#[cfg(test)]
/// Новый ход (Ш25): пока обход ведёт соединение, механику решает провод, а
/// движок принимает его отчёт. Автомат здесь гоняется ровно теми же вызовами,
/// что и `step_mam_walk`, — иначе тест проверял бы не тот код, что на проводе.
mod tests_провода {
    use super::*;

    fn target() -> Jid {
        "bob@example.org".parse().unwrap()
    }

    fn строки(events: &[MamEvent]) -> Vec<String> {
        events
            .iter()
            .filter_map(|e| match e {
                MamEvent::Progress { message, .. }
                | MamEvent::Complete { message, .. } => Some(message.clone()),
                _ => None,
            })
            .collect()
    }

    /// Обход, поставленный на провод, и его автомат — тот самый, что уехал бы
    /// в `XmppCommand::StartMamWalk`.
    fn armed(cmd: MamUserCmd) -> (MamEngine, Jid, MamWalker) {
        let jid = cmd.jid().clone();
        let mut eng = MamEngine::new(MamConfig {
            page_size: 50,
            gap_fill_step_days: 1,
            ..Default::default()
        });
        let result = eng.handle_command(cmd);
        let walker = *result
            .arm
            .unwrap_or_else(|| panic!("режим обязан ставить план на провод"));
        (eng, jid, walker)
    }

    #[test]
    fn движок_не_просит_страницу_поверх_провода() {
        let (mut eng, jid, mut walker) = armed(MamUserCmd::SyncAll {
            jid: target(),
            groupchat: false,
        });
        // Провод ответил на `<fin complete='false'/>` и уже попросил страницу.
        assert!(matches!(
            walker.next_page(&jid, Some("uid-9".into()), None),
            WalkStep::Page(_)
        ));
        let report = WireReport {
            step: WireStep::Page,
            finished: None,
            walker: Box::new(walker.clone()),
            progress: None,
        };
        assert!(eng.adopt_wire(&jid, report), "сессия обязана принять отчёт");

        let result = eng.on_finished(&jid, false, Some("uid-9".into()), None, 0);
        assert!(
            result.commands.is_empty(),
            "движок попросил ту же страницу вторым автоматом: {:?}",
            result.commands
        );
        assert!(
            result.events.is_empty(),
            "движок добавил событий, которых провод не приносил: {:?}",
            строки(&result.events)
        );
        assert!(
            eng.has_session("bob@example.org"),
            "обход жив — снимать сессию нечем"
        );
    }

    #[test]
    fn засевший_на_проводе_курсор_кончает_сессию_словом_движка() {
        let (mut eng, jid, mut walker) = armed(MamUserCmd::SyncAll {
            jid: target(),
            groupchat: false,
        });
        let _ = walker.next_page(&jid, Some("uid-9".into()), None);
        // Тот же курсор второй раз — автомат на проводе обязан встать.
        assert!(matches!(
            walker.next_page(&jid, Some("uid-9".into()), None),
            WalkStep::Stuck { .. }
        ));
        eng.adopt_wire(&jid, WireReport {
            step: WireStep::Stuck,
            finished: None,
            walker: Box::new(walker.clone()),
            progress: None,
        });

        let result = eng.on_finished(&jid, false, Some("uid-9".into()), None, 0);
        assert!(
            result.commands.is_empty(),
            "заевший курсор не имеет продолжения: {:?}",
            result.commands
        );
        assert!(
            строки(&result.events)
                .iter()
                .any(|s| s.contains("прервана")),
            "вердикт не «прервана»: {:?}",
            строки(&result.events)
        );
        assert!(
            !eng.has_session("bob@example.org"),
            "соединение сняло обход — сессия не должна пережить его"
        );
    }

    #[test]
    fn провод_без_курсора_кончает_без_второй_страницы() {
        let (mut eng, jid, walker) = armed(MamUserCmd::SyncAll {
            jid: target(),
            groupchat: false,
        });
        eng.adopt_wire(&jid, WireReport {
            step: WireStep::Done,
            finished: None,
            walker: Box::new(walker.clone()),
            progress: None,
        });

        let result = eng.on_finished(&jid, false, None, None, 0);
        assert!(
            result.commands.is_empty(),
            "просить страницу не у кого: {:?}",
            result.commands
        );
        assert!(
            строки(&result.events)
                .iter()
                .any(|s| s.contains("Архив загружен")),
            "страница без курсора — последняя, а не оборванная: {:?}",
            строки(&result.events)
        );
        assert!(!eng.has_session("bob@example.org"));
    }

    #[test]
    fn строку_о_сегменте_движок_несёт_проволочную_а_не_свою() {
        let now = now_ts();
        let (mut eng, jid, mut walker) = armed(MamUserCmd::FillGaps {
            jid: target(),
            oldest: now - 5 * 86400,
            now,
            groupchat: false,
        });
        let finished = walker
            .current_segment()
            .expect("первый сегмент уже на проводе");
        let (_, message) = walker
            .next_segment(&jid)
            .expect("пятидневная дыра при шаге в сутки — не один сегмент");
        let started = walker
            .current_segment()
            .expect("шаг обязан сделать следующий сегмент текущим");
        assert_ne!(
            (finished.start, finished.end),
            (started.start, started.end),
            "тест бессильный: сегменты совпали, различать строки нечем"
        );
        eng.adopt_wire(&jid, WireReport {
            step: WireStep::Segment,
            finished: Some(finished.clone()),
            walker: Box::new(walker.clone()),
            progress: Some(message),
        });

        let result = eng.on_finished(&jid, true, None, None, 0);
        assert!(
            result.commands.is_empty(),
            "второй сегмент ушёл бы на провод дважды: {:?}",
            result.commands
        );
        let texts = строки(&result.events);
        assert_eq!(
            texts.len(),
            1,
            "строка о сегменте одна, и она с провода: {texts:?}"
        );
        assert!(
            texts[0].starts_with("→ Сегмент 1 "),
            "нумерация уехала с проводного счётчика: {texts:?}"
        );
        assert!(
            texts[0].contains(&format!(" [{} – {}]", fmt_ts(started.start), fmt_ts(started.end))),
            "строка обязана называть границы сегмента, который провод только что начал: {texts:?}"
        );
        assert!(
            !texts[0].contains(&format!(" [{} – {}]", fmt_ts(finished.start), fmt_ts(finished.end))),
            "в ленту уехала строка о доигравшем сегменте — движок пересчитал ход сам: {texts:?}"
        );
    }

    /// Пустой полный ответ сегмента доказывает пустоту того интервала, чья
    /// страница доиграла, — а не того, на который автомат уже поставил
    /// следующий запрос. Проверка двухраундовая: пока движок принял автомат
    /// провода, его `current_segment()` совпадает с проволочным `finished`, и
    /// одной страницы мало. Расхождение видно на второй — там движок, не
    /// принявший проводный автомат, застревает на первом сегменте и записывает
    /// ту же дыру дважды.
    #[test]
    fn пустоту_доказывает_проволочный_сегмент_а_не_следующий() {
        fn gap_of(result: &MamResult) -> Option<(i64, i64)> {
            result.events.iter().find_map(|e| match e {
                MamEvent::GapConfirmed { from, to, .. } => Some((*from, *to)),
                _ => None,
            })
        }
        let now = now_ts();
        let (mut eng, jid, mut walker) = armed(MamUserCmd::FillGaps {
            jid: target(),
            oldest: now - 5 * 86400,
            now,
            groupchat: false,
        });
        // Раунд 1: страница первого сегмента пустая и полная — провод тут же
        // ставит на обход второй.
        let seg1 = walker
            .current_segment()
            .expect("первый сегмент уже на проводе");
        let (_, msg) = walker.next_segment(&jid).expect("впереди ещё сегменты");
        eng.adopt_wire(&jid, WireReport {
            step: WireStep::Segment,
            finished: Some(seg1.clone()),
            walker: Box::new(walker.clone()),
            progress: Some(msg),
        });
        let gap1 = gap_of(&eng.on_finished(&jid, true, None, None, 0))
            .expect("пустой полный ответ сегмента обязан подтвердить дыру");
        assert_eq!(
            gap1,
            (seg1.start, seg1.end),
            "первая дыра записана мимо спрошенного интервала"
        );

        // Раунд 2: пустой ответ второго сегмента — дыра обязана лечь над ним.
        let seg2 = walker
            .current_segment()
            .expect("второй сегмент на проводе");
        assert_ne!(
            (seg1.start, seg1.end),
            (seg2.start, seg2.end),
            "тест бессильный: сегменты совпали"
        );
        let (_, msg) = walker.next_segment(&jid).expect("впереди ещё сегменты");
        eng.adopt_wire(&jid, WireReport {
            step: WireStep::Segment,
            finished: Some(seg2.clone()),
            walker: Box::new(walker.clone()),
            progress: Some(msg),
        });
        let gap2 = gap_of(&eng.on_finished(&jid, true, None, None, 0))
            .expect("второй пустой сегмент обязан подтвердить вторую дыру");
        assert_eq!(
            gap2,
            (seg2.start, seg2.end),
            "дыра легла на уже пройденный интервал: пустым объявлен сегмент, \
             страницу по этому запросу не видели"
        );
    }

    #[test]
    fn отчёт_без_сессии_не_заводит_сессию() {
        // Начальная выгрузка комнаты при `/join` идёт мимо движка: проводу всё
        // равно, есть ли слушатель, а движок не обязан притворяться им.
        let mut eng = MamEngine::new(MamConfig::default());
        let report = WireReport {
            step: WireStep::Page,
            finished: None,
            walker: Box::new(MamWalker::rsm_walk(50, false, None)),
            progress: None,
        };
        assert!(!eng.adopt_wire(&target(), report));
        assert!(!eng.has_session("bob@example.org"));
    }
}
